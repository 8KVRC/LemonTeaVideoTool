//! タイルごとに NVENC（HEVC）で符号化して、1 本のタイル付きの HEVC につなぐ（本体の中で。資料: docs/HIGH_RES_16K_32K.md 6.8）。
//!
//! 16K などの NVENC の上限（8192）を超える大きさの書き出しで、出力の 1 フレーム（合成器の CUDA と共有した画像、または本体のメモリの
//! YUV）をタイルに分けて CUDA のフレーム（NV12 / P010）に写し、タイルごとのエンコーダー（FFmpeg の `hevc_nvenc`。スレッドを分ける）
//! に渡す。出てきたタイルのパケットは `hevc_tiles::Merger` で 1 本の HEVC のフレームにつなぎ、NUT の形で `out`（ffmpeg.exe の
//! 標準入力。ffmpeg.exe は `-c:v copy` で音声と一緒に入れ物に入れる）へ書く。
//!
//! - 合成器の画像から写すときは CPU を通らない（CUDA の `cuMemcpy2DAsync`。配列 → エンコーダーのフレーム）。
//! - つなぐための条件（`hevc_tiles` の 6.6）: タイルを全部同じ設定で符号化し、シーンの切り替わりでの I フレームの挿入と
//!   B フレームの数の自動の調整を切る（`no-scenecut` = 1、`b_adapt` = 0）。ビットレートの指定はタイルの数で割る。
//! - 将来の複数 GPU: タイルごとに CUDA の装置を決められる（`TileEncodeSpec::devices`）。入力は `TileInput` ごと（GPU ごとの担当の
//!   範囲）に分けて、別のスレッドから渡せる。

use crate::gpu_share::{self, SharedImage};
use crate::hevc_tiles::{self, Merger, TileParams};
use crate::{MediaError, Result};
use ffmpeg_next as ff;
use ff::ffi;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_void};
use std::io::Write;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

fn err(s: impl Into<String>) -> MediaError {
    MediaError::Other(s.into())
}

/// FFmpeg のエラーの番号を文にする
fn av_err(what: &str, r: i32) -> MediaError {
    let mut buf = [0 as std::ffi::c_char; 256];
    // SAFETY: 長さを渡した入れ物に書かせる
    unsafe { ffi::av_strerror(r, buf.as_mut_ptr(), buf.len()) };
    let msg = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
    err(tf!("{what} に失敗しました ({r} {msg})"))
}

/// タイルに分けた符号化の指定
#[derive(Clone, Debug)]
pub struct TileEncodeSpec {
    /// 全体の大きさ
    pub width: u32,
    pub height: u32,
    /// タイルの並び（列, 行）。タイルの大きさは均等（全体を割り切れること）
    pub cols: u32,
    pub rows: u32,
    /// 10 ビット（P010・main10）
    pub deep: bool,
    /// フレームレート（分子, 分母）
    pub fps: (i32, i32),
    /// エンコーダー（`hevc_nvenc`）の設定（名前, 値）。ffmpeg の引数から映像のものだけを取り出したもの（`-b:v` は `b`）
    pub options: Vec<(String, String)>,
    /// タイルごとの CUDA の装置の番号（行の順。タイルの数だけ）
    pub devices: Vec<i32>,
    /// 色の情報（FFmpeg の名前: 色域・伝達特性・行列。例 "bt709"）。VUI に書く
    pub color: Option<(String, String, String)>,
    /// HDR（PQ）のマスタリングの情報。つないだ HEVC の IDR などの前に SEI として入れ、入れ物の情報にも書く
    pub hdr: Option<lemonteavideo_core::HdrMastering>,
    /// ffmpeg.exe に渡さず、このアプリの中で MKV に書くとき（`ffmpeg_can_mux` でない大きさ）。`out` は使わない
    pub file: Option<FileOut>,
}

/// このアプリの中で書く MKV
#[derive(Clone, Debug)]
pub struct FileOut {
    pub output: std::path::PathBuf,
    /// 音声・チャプター・メタデータを写す元のファイル（映像のトラックは使わない）。最初のフレームを渡すまでに書き終えておく
    pub aux: std::path::PathBuf,
    /// 音声を写さない
    pub no_audio: bool,
}

/// `w` x `h` の映像を ffmpeg.exe が `-c copy` で扱えるか。FFmpeg の 1 枚の上限（幅 x 高さ がおよそ 2 億 6800 万画素）を超える絵
/// （32K: 32768x16384）は、SPS を読めずに大きさが 0 になり、入れ物に書けない
pub fn ffmpeg_can_mux(w: u32, h: u32) -> bool {
    // `av_image_check_size` と同じ計算（FFmpeg の関数は、超えるたびに標準エラーへ書く）
    w > 0 && h > 0 && (8 * w as u64 + 1024) * (h as u64 + 128) < i32::MAX as u64
}

impl TileEncodeSpec {
    fn tile_size(&self) -> (u32, u32) {
        (self.width / self.cols, self.height / self.rows)
    }

    /// タイル `k`（行の順）の位置
    fn tile_origin(&self, k: usize) -> (u32, u32) {
        let (tw, th) = self.tile_size();
        ((k as u32 % self.cols) * tw, (k as u32 / self.cols) * th)
    }
}

/// 設定の名前の種類（ffmpeg の引数を、映像のエンコーダーの分とそれ以外に分けるとき）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    /// そのエンコーダーだけの設定（`-preset`・`-cq` など）
    Private,
    /// 符号化の共通の設定で、映像に効くもの（`-g`・`-bf`・`-b` など。音声にも効くものがある）
    Common,
    /// どちらでもない（入れ物・音声などの設定）
    Other,
}

/// 名前 `name` が、エンコーダー `codec` のどの種類の設定か
pub fn option_kind(codec: &str, name: &str) -> OptionKind {
    crate::init();
    let (Ok(cn), Ok(n)) = (CString::new(codec), CString::new(name)) else { return OptionKind::Other };
    // SAFETY: エンコーダーの固有の設定の種類（priv_class）と、AVCodecContext の設定の種類から名前を探すだけ
    unsafe {
        let c = ffi::avcodec_find_encoder_by_name(cn.as_ptr());
        if c.is_null() {
            return OptionKind::Other;
        }
        let pc = (*c).priv_class;
        if !pc.is_null() {
            let mut cls = pc;
            if !ffi::av_opt_find(&mut cls as *mut *const ffi::AVClass as *mut c_void, n.as_ptr(), std::ptr::null(), 0, ffi::AV_OPT_SEARCH_FAKE_OBJ).is_null() {
                return OptionKind::Private;
            }
        }
        let mut cls = ffi::avcodec_get_class();
        let o = ffi::av_opt_find(&mut cls as *mut *const ffi::AVClass as *mut c_void, n.as_ptr(), std::ptr::null(), ffi::AV_OPT_FLAG_VIDEO_PARAM | ffi::AV_OPT_FLAG_ENCODING_PARAM, ffi::AV_OPT_SEARCH_FAKE_OBJ);
        if o.is_null() { OptionKind::Other } else { OptionKind::Common }
    }
}

/// FFmpeg の色の名前を値にする（分からなければ None）
fn color_values(c: &(String, String, String)) -> Option<(ffi::AVColorPrimaries, ffi::AVColorTransferCharacteristic, ffi::AVColorSpace)> {
    let (p, t, m) = (CString::new(c.0.as_str()).ok()?, CString::new(c.1.as_str()).ok()?, CString::new(c.2.as_str()).ok()?);
    // SAFETY: 名前から値を探すだけ。範囲の外（負）は None
    unsafe {
        let (p, t, m) = (ffi::av_color_primaries_from_name(p.as_ptr()), ffi::av_color_transfer_from_name(t.as_ptr()), ffi::av_color_space_from_name(m.as_ptr()));
        if p < 0 || t < 0 || m < 0 {
            return None;
        }
        Some((std::mem::transmute::<i32, ffi::AVColorPrimaries>(p), std::mem::transmute::<i32, ffi::AVColorTransferCharacteristic>(t), std::mem::transmute::<i32, ffi::AVColorSpace>(m)))
    }
}

/// ビットレートの値（`60M`・`8000k`・`1.5e6`）を数にする
fn parse_rate(v: &str) -> Option<f64> {
    let v = v.trim();
    let (num, mul) = match v.chars().last()? {
        'k' | 'K' => (&v[..v.len() - 1], 1e3),
        'm' | 'M' => (&v[..v.len() - 1], 1e6),
        'g' | 'G' => (&v[..v.len() - 1], 1e9),
        _ => (v, 1.0),
    };
    num.parse::<f64>().ok().map(|x| x * mul)
}

/// 符号化の設定に、つなぐための決まりを足す（ビットレートはタイルの数で割る）
fn tile_options(spec: &TileEncodeSpec) -> Vec<(String, String)> {
    let n = (spec.cols * spec.rows) as f64;
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in &spec.options {
        let v = match k.as_str() {
            "b" | "maxrate" | "bufsize" | "minrate" => parse_rate(v).filter(|x| *x > 0.0).map(|x| format!("{}", (x / n).round() as i64)).unwrap_or_else(|| v.clone()),
            _ => v.clone(),
        };
        // 装置はフレームの装置で決まる。形式はこちらで決める
        if matches!(k.as_str(), "gpu" | "pix_fmt") {
            continue;
        }
        out.retain(|(a, _)| a != k);
        out.push((k.clone(), v));
    }
    // フレームの種類・POC・参照の組をタイルでそろえる（6.6）
    for (k, v) in [("no-scenecut", "1"), ("b_adapt", "0")] {
        out.retain(|(a, _)| a != k);
        out.push((k.into(), v.into()));
    }
    // できたパケットをすぐ受け取る（指定があればそのまま）。既定では、FFmpeg が入口の数（先読み・B フレームの分より多い）まで
    // フレームを抱えたままにするので、大きなタイルでは GPU のメモリが何 GB も余計に要る。出る映像は同じ（6.14）
    if !out.iter().any(|(k, _)| k == "delay") {
        out.push(("delay".into(), "0".into()));
    }
    out
}

/// 送り先へ渡すフレーム（AVFrame。エンコーダーのスレッドが解放する）
struct SendFrame(*mut ffi::AVFrame);
// SAFETY: AVFrame（CUDA のメモリの参照）をスレッドの間で渡すだけ。渡したあとは送った側は触らない
unsafe impl Send for SendFrame {}

impl Drop for SendFrame {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: av_frame_alloc で作ったもの
            unsafe { ffi::av_frame_free(&mut self.0) };
        }
    }
}

/// タイルの符号化したパケット
struct TilePacket {
    tile: usize,
    data: Vec<u8>,
    pts: i64,
    dts: i64,
    key: bool,
}

/// AVBufferRef（装置・フレームの置き場）の参照
struct BufRef(*mut ffi::AVBufferRef);
// SAFETY: FFmpeg の参照の数は原子的に数える
unsafe impl Send for BufRef {}
unsafe impl Sync for BufRef {}
impl Drop for BufRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: av_buffer_ref などで取った参照
            unsafe { ffi::av_buffer_unref(&mut self.0) };
        }
    }
}

/// 1 枚のタイルの入口（フレームの置き場と、エンコーダーのスレッドへの送り口）
struct TileSlot {
    origin: (u32, u32),
    size: (u32, u32),
    device: i32,
    frames: BufRef,
    tx: SyncSender<SendFrame>,
}

/// GPU ごとの担当の範囲の入口（その範囲のタイルの全部）。`push_*` は 1 フレームずつ、全部の入口に同じ順で渡す
pub struct TileInput {
    slots: Vec<TileSlot>,
    deep: bool,
    /// 担当の範囲（全体の中の位置と大きさ）
    pub rect: (u32, u32, u32, u32),
    next_pts: i64,
    /// 本体のメモリから渡すときの、色差を交互に並べた（10 ビットは 6 ビット左へずらした）作業用の入れ物
    host_uv: Vec<u8>,
    host_y: Vec<u8>,
    failed: Arc<Mutex<Option<String>>>,
}

/// タイルに分けた符号化（エンコーダーのスレッドと、つなぎ合わせて書くスレッド）
pub struct TileEncoder {
    spec: TileEncodeSpec,
    workers: Vec<JoinHandle<()>>,
    muxer: Option<JoinHandle<Result<TileEncodeReport>>>,
    /// まだ取り出していない入口（タイルごと。`input` で範囲ごとにまとめる）
    pending: Vec<Option<TileSlot>>,
    failed: Arc<Mutex<Option<String>>>,
}

/// 符号化の結果
#[derive(Clone, Debug, Default)]
pub struct TileEncodeReport {
    pub frames: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

fn dict(opts: &[(String, String)]) -> Result<*mut ffi::AVDictionary> {
    let mut d: *mut ffi::AVDictionary = std::ptr::null_mut();
    for (k, v) in opts {
        let (Ok(k), Ok(v)) = (CString::new(k.as_str()), CString::new(v.as_str())) else {
            // SAFETY: ここまでに作った辞書を捨てる
            unsafe { ffi::av_dict_free(&mut d) };
            return Err(err(tr!("エンコーダーの設定に使えない文字があります")));
        };
        // SAFETY: 辞書に写す
        unsafe { ffi::av_dict_set(&mut d, k.as_ptr(), v.as_ptr(), 0) };
    }
    Ok(d)
}

/// CUDA の装置（FFmpeg。primary context）を作る
fn cuda_device(index: i32) -> Result<BufRef> {
    crate::init();
    let mut dev: *mut ffi::AVBufferRef = std::ptr::null_mut();
    let name = CString::new(index.to_string()).unwrap();
    let mut opts: *mut ffi::AVDictionary = std::ptr::null_mut();
    // SAFETY: CUDA の装置を作る（共有の画像を取り込む context と同じ primary context）
    let r = unsafe {
        ffi::av_dict_set(&mut opts, c"primary_ctx".as_ptr(), c"1".as_ptr(), 0);
        let r = ffi::av_hwdevice_ctx_create(&mut dev, ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA, name.as_ptr(), opts, 0);
        ffi::av_dict_free(&mut opts);
        r
    };
    if r < 0 || dev.is_null() {
        return Err(av_err(&tf!("CUDA の装置 {index} を開く"), r));
    }
    Ok(BufRef(dev))
}

/// エンコーダーを開く（タイル 1 枚）。開いた AVCodecContext とフレームの置き場
fn open_encoder(spec: &TileEncodeSpec, dev: &BufRef, opts: &[(String, String)]) -> Result<(*mut ffi::AVCodecContext, BufRef)> {
    let (tw, th) = spec.tile_size();
    let sw = if spec.deep { ffi::AVPixelFormat::AV_PIX_FMT_P010LE } else { ffi::AVPixelFormat::AV_PIX_FMT_NV12 };
    // SAFETY: FFmpeg の API で、フレームの置き場とエンコーダーを作る。失敗したら作ったものを解放する
    unsafe {
        let fr = ffi::av_hwframe_ctx_alloc(dev.0);
        if fr.is_null() {
            return Err(err(tr!("CUDA のフレームの置き場を作れません")));
        }
        let frames = BufRef(fr);
        let fc = &mut *((*fr).data as *mut ffi::AVHWFramesContext);
        fc.format = ffi::AVPixelFormat::AV_PIX_FMT_CUDA;
        fc.sw_format = sw;
        fc.width = tw as i32;
        fc.height = th as i32;
        let r = ffi::av_hwframe_ctx_init(fr);
        if r < 0 {
            return Err(av_err(tr!("CUDA のフレームの置き場の準備"), r));
        }
        let codec = ffi::avcodec_find_encoder_by_name(c"hevc_nvenc".as_ptr());
        if codec.is_null() {
            return Err(err(tr!("hevc_nvenc がありません")));
        }
        let mut d = dict(opts)?;
        let mut ctx = ffi::avcodec_alloc_context3(codec);
        if ctx.is_null() {
            ffi::av_dict_free(&mut d);
            return Err(err(tr!("エンコーダーを作れません")));
        }
        let c = &mut *ctx;
        c.width = tw as i32;
        c.height = th as i32;
        c.time_base = ffi::AVRational { num: spec.fps.1, den: spec.fps.0 };
        c.framerate = ffi::AVRational { num: spec.fps.0, den: spec.fps.1 };
        c.pix_fmt = ffi::AVPixelFormat::AV_PIX_FMT_CUDA;
        c.sw_pix_fmt = sw;
        c.hw_frames_ctx = ffi::av_buffer_ref(fr);
        c.sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
        c.color_range = ffi::AVColorRange::AVCOL_RANGE_MPEG;
        if let Some((p, t, m)) = spec.color.as_ref().and_then(color_values) {
            c.color_primaries = p;
            c.color_trc = t;
            c.colorspace = m;
        }
        let r = ffi::avcodec_open2(ctx, codec, &mut d);
        // 使われなかった設定（名前の違い・このエンコーダーにないもの）
        let mut unused = Vec::new();
        let mut e: *const ffi::AVDictionaryEntry = std::ptr::null();
        loop {
            e = ffi::av_dict_get(d, c"".as_ptr(), e, ffi::AV_DICT_IGNORE_SUFFIX);
            if e.is_null() {
                break;
            }
            unused.push(CStr::from_ptr((*e).key).to_string_lossy().into_owned());
        }
        ffi::av_dict_free(&mut d);
        if r < 0 {
            ffi::avcodec_free_context(&mut ctx);
            return Err(av_err(tr!("hevc_nvenc を開く"), r));
        }
        if !unused.is_empty() {
            ffi::avcodec_free_context(&mut ctx);
            return Err(err(tf!("hevc_nvenc にない設定です: {}", unused.join(", "))));
        }
        Ok((ctx, frames))
    }
}

/// エンコーダーの AVCodecContext（スレッドへ渡す）
struct EncCtx(*mut ffi::AVCodecContext);
// SAFETY: 1 つのスレッドだけが使う
unsafe impl Send for EncCtx {}
impl Drop for EncCtx {
    fn drop(&mut self) {
        // SAFETY: avcodec_alloc_context3 で作ったもの
        unsafe { ffi::avcodec_free_context(&mut self.0) };
    }
}

/// エンコーダーのスレッド: フレームを受け取って符号化し、パケットを `out` へ。送り口が閉じたら残りを出して終わる
fn encode_loop(tile: usize, ctx: EncCtx, rx: Receiver<SendFrame>, out: SyncSender<TilePacket>, failed: Arc<Mutex<Option<String>>>) {
    let run = || -> Result<()> {
        // SAFETY: このスレッドだけがエンコーダーを使う
        unsafe {
            let mut pkt = ffi::av_packet_alloc();
            if pkt.is_null() {
                return Err(err(tr!("パケットを作れません")));
            }
            let drain = |pkt: *mut ffi::AVPacket| -> Result<bool> {
                loop {
                    let r = ffi::avcodec_receive_packet(ctx.0, pkt);
                    if r == ffi::AVERROR(ffi::EAGAIN) {
                        return Ok(false);
                    }
                    if r == ffi::AVERROR_EOF {
                        return Ok(true);
                    }
                    if r < 0 {
                        return Err(av_err(&tf!("タイル {tile} の符号化"), r));
                    }
                    let p = &*pkt;
                    let data = std::slice::from_raw_parts(p.data, p.size as usize).to_vec();
                    let tp = TilePacket { tile, data, pts: p.pts, dts: p.dts, key: p.flags & ffi::AV_PKT_FLAG_KEY as i32 != 0 };
                    ffi::av_packet_unref(pkt);
                    if out.send(tp).is_err() {
                        return Err(err(tr!("つなぎ合わせのスレッドが終わっています")));
                    }
                }
            };
            let r = (|| -> Result<()> {
                for f in rx.iter() {
                    loop {
                        let r = ffi::avcodec_send_frame(ctx.0, f.0);
                        if r == ffi::AVERROR(ffi::EAGAIN) {
                            // 入口が詰まっている: 出たパケットを先に取り出す
                            if drain(pkt)? {
                                return Err(err(tr!("エンコーダーが先に終わりました")));
                            }
                            std::thread::sleep(std::time::Duration::from_millis(1));
                            continue;
                        }
                        if r < 0 {
                            return Err(av_err(&tf!("タイル {tile} へのフレームの送り"), r));
                        }
                        break;
                    }
                    drop(f);
                    drain(pkt)?;
                }
                // 残りを出す
                let r = ffi::avcodec_send_frame(ctx.0, std::ptr::null());
                if r < 0 && r != ffi::AVERROR_EOF {
                    return Err(av_err(&tf!("タイル {tile} の終わり"), r));
                }
                while !drain(pkt)? {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                Ok(())
            })();
            ffi::av_packet_free(&mut pkt);
            r
        }
    };
    if let Err(e) = run() {
        failed.lock().unwrap().get_or_insert_with(|| format!("{e}"));
    }
}

impl TileEncoder {
    /// エンコーダーを開いて、スレッドを始める。`out` には NUT の形で 1 本の HEVC を書く（ffmpeg.exe の標準入力など）
    pub fn start(spec: TileEncodeSpec, out: Box<dyn Write + Send>) -> Result<TileEncoder> {
        let n = (spec.cols * spec.rows) as usize;
        if n == 0 || spec.devices.len() != n {
            return Err(err(tr!("タイルの数と装置の数が合いません")));
        }
        let (tw, th) = spec.tile_size();
        if spec.width % (spec.cols * 2) != 0 || spec.height % (spec.rows * 2) != 0 {
            return Err(err(tf!("{}x{} は {}x{} のタイルに均等に分けられません", spec.width, spec.height, spec.cols, spec.rows)));
        }
        // 右・下の端でないタイルは CTB（NVENC の HEVC は 32）の倍数（`Merger` の条件）
        if (spec.cols > 1 && tw % 32 != 0) || (spec.rows > 1 && th % 32 != 0) {
            return Err(err(tf!("タイル ({tw}x{th}) の幅・高さが 32 の倍数ではないので、1 本につなげません")));
        }
        if gpu_share::cuda().is_none() {
            return Err(err(tr!("CUDA がありません")));
        }
        let opts = tile_options(&spec);
        let failed = Arc::new(Mutex::new(None));
        // 装置ごとに 1 つ
        let mut devs: Vec<(i32, BufRef)> = Vec::new();
        let (ptx, prx) = sync_channel::<TilePacket>(n * 8);
        let mut workers = Vec::new();
        let mut pending = Vec::new();
        for k in 0..n {
            let d = spec.devices[k];
            if !devs.iter().any(|(i, _)| *i == d) {
                devs.push((d, cuda_device(d)?));
            }
            let dev = &devs.iter().find(|(i, _)| *i == d).unwrap().1;
            let (ctx, frames) = open_encoder(&spec, dev, &opts)?;
            let ctx = EncCtx(ctx);
            // 先に送れるのは 2 フレームまで（GPU のメモリを抑える。エンコーダーの中にも先読みの分がある）
            let (tx, rx) = sync_channel::<SendFrame>(2);
            let (out, f) = (ptx.clone(), failed.clone());
            workers.push(std::thread::Builder::new().name(format!("nvenc-tile-{k}")).spawn(move || encode_loop(k, ctx, rx, out, f)).map_err(|e| err(tf!("スレッドを作れません: {e}")))?);
            pending.push(Some(TileSlot { origin: spec.tile_origin(k), size: (tw, th), device: d, frames, tx }));
        }
        drop(ptx);
        let (spec2, f2) = (spec.clone(), failed.clone());
        let muxer = std::thread::Builder::new()
            .name("nvenc-merge".into())
            .spawn(move || {
                // 受け口（`prx`）を捨てる前に理由を残す（先に捨てると、エンコーダーのスレッドの「送れない」が先に残る）
                let r = merge_loop(&spec2, &prx, out);
                if let Err(e) = &r {
                    f2.lock().unwrap().get_or_insert_with(|| format!("{e}"));
                }
                drop(prx);
                r
            })
            .map_err(|e| err(tf!("スレッドを作れません: {e}")))?;
        Ok(TileEncoder { spec, workers, muxer: Some(muxer), pending, failed })
    }

    /// 範囲 `rect`（全体の中の x, y, 幅, 高さ）の中のタイルの入口。タイルはどれか 1 つの入口にだけ入る
    pub fn input(&mut self, rect: (u32, u32, u32, u32)) -> Result<TileInput> {
        let (x, y, w, h) = rect;
        let mut slots = Vec::new();
        for s in self.pending.iter_mut() {
            let inside = s.as_ref().is_some_and(|t| t.origin.0 >= x && t.origin.1 >= y && t.origin.0 + t.size.0 <= x + w && t.origin.1 + t.size.1 <= y + h);
            if inside {
                slots.push(s.take().unwrap());
            }
        }
        if slots.is_empty() {
            return Err(err(tf!("範囲 {w}x{h}+{x}+{y} にタイルがありません")));
        }
        Ok(TileInput { slots, deep: self.spec.deep, rect, next_pts: 0, host_uv: Vec::new(), host_y: Vec::new(), failed: self.failed.clone() })
    }

    /// 全体を 1 つの入口にする（GPU が 1 つのとき）
    pub fn input_all(&mut self) -> Result<TileInput> {
        self.input((0, 0, self.spec.width, self.spec.height))
    }

    /// どこかのスレッドで失敗していれば、その理由
    pub fn failure(&self) -> Option<String> {
        self.failed.lock().unwrap().clone()
    }

    /// 終わる（入口は先に捨てておくこと）。残りを符号化してつなぎ、書き終えるまで待つ
    pub fn finish(mut self) -> Result<TileEncodeReport> {
        self.pending.clear();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        let r = self.muxer.take().unwrap().join().map_err(|_| err(tr!("つなぎ合わせのスレッドが異常終了しました")))?;
        // つなぎ合わせ・書き込みの失敗を先に（エンコーダーの側は、その結果で送れなくなっただけのことが多い）
        let r = r?;
        if let Some(f) = self.failed.lock().unwrap().clone() {
            return Err(err(f));
        }
        Ok(r)
    }
}

impl Drop for TileEncoder {
    fn drop(&mut self) {
        self.pending.clear();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        if let Some(m) = self.muxer.take() {
            let _ = m.join();
        }
    }
}

impl TileInput {
    fn check_failed(&self) -> Result<()> {
        match self.failed.lock().unwrap().clone() {
            Some(f) => Err(err(f)),
            None => Ok(()),
        }
    }

    /// タイルのフレームを 1 枚ずつ取り、`copy(slot, frame)` で中身を写してから（CUDA の既定の stream を待ってから）送る
    fn push_with(&mut self, mut copy: impl FnMut(&TileSlot, *mut ffi::AVFrame) -> Result<()>) -> Result<()> {
        self.check_failed()?;
        let c = gpu_share::cuda().ok_or_else(|| err(tr!("CUDA がありません")))?;
        let pts = self.next_pts;
        self.next_pts += 1;
        let mut frames: Vec<(usize, SendFrame)> = Vec::with_capacity(self.slots.len());
        // 装置ごとに写して、その装置の stream を待つ
        let mut devices: Vec<i32> = self.slots.iter().map(|s| s.device).collect();
        devices.sort_unstable();
        devices.dedup();
        for d in devices {
            let ctx = gpu_share::primary_context(c, d)?;
            gpu_share::with_context(c, ctx, || {
                for (i, s) in self.slots.iter().enumerate().filter(|(_, s)| s.device == d) {
                    // SAFETY: フレームの置き場から 1 枚取る（失敗したら解放する）
                    let f = SendFrame(unsafe { ffi::av_frame_alloc() });
                    if f.0.is_null() {
                        return Err(err(tr!("フレームを作れません")));
                    }
                    let r = unsafe { ffi::av_hwframe_get_buffer(s.frames.0, f.0, 0) };
                    if r < 0 {
                        return Err(av_err(tr!("CUDA のフレームを取る"), r));
                    }
                    unsafe { (*f.0).pts = pts };
                    copy(s, f.0)?;
                    frames.push((i, f));
                }
                // SAFETY: 既定の stream（写しを積んだもの）の完了を待つ
                let r = unsafe { (c.stream_sync)(std::ptr::null_mut()) };
                if r != 0 {
                    return Err(gpu_share::cu_err(c, "cuStreamSynchronize", r));
                }
                Ok(())
            })?;
        }
        frames.sort_by_key(|(i, _)| *i);
        for (i, f) in frames {
            if self.slots[i].tx.send(f).is_err() {
                self.check_failed()?;
                return Err(err(tr!("エンコーダーのスレッドが終わっています")));
            }
        }
        Ok(())
    }

    /// CUDA と共有した画像（NV12 / P010 の並び。全体の中の `origin` から画像の大きさの範囲。担当の範囲を含むこと）を、タイルに分けて送る。
    /// 写し終えてから返る（呼ぶ側は、画像への GPU の書き込みが終わってから呼ぶこと）
    pub fn push_shared(&mut self, img: &dyn SharedImage, origin: (u32, u32)) -> Result<()> {
        let (x, y, rw, rh) = self.rect;
        let (iw, ih) = img.size();
        let pl = img.planes();
        if x < origin.0 || y < origin.1 || x + rw > origin.0 + iw || y + rh > origin.1 + ih || origin.0 % 2 != 0 || origin.1 % 2 != 0 {
            return Err(err(tf!("共有の画像 ({iw}x{ih}+{}+{}) が担当の範囲 ({rw}x{rh}+{x}+{y}) を含んでいません", origin.0, origin.1)));
        }
        if img.deep() != self.deep || (pl[0].width, pl[0].height) != (iw, ih) || (pl[1].width, pl[1].height) != (iw / 2, ih / 2) {
            return Err(err(tf!("共有の画像の形式が違います ({iw}x{ih})")));
        }
        let (rx, ry) = origin;
        let c = gpu_share::cuda().ok_or_else(|| err(tr!("CUDA がありません")))?;
        let bpp = if self.deep { 2 } else { 1 };
        // 画像は 1 つの装置のもの（範囲のタイルは全部その装置）
        let mut arr_of: Vec<(i32, [usize; 2])> = Vec::new();
        for s in &self.slots {
            if !arr_of.iter().any(|(d, _)| *d == s.device) {
                // 取り込みの失敗は、共有の経路そのものが使えないので以後使わない（`gpu_share::broken`）。エンコーダーの側の失敗
                // （メモリが足りないなど）では止めない
                let ctx = gpu_share::primary_context(c, s.device)?;
                arr_of.push((s.device, gpu_share::import(c, img, ctx).map_err(gpu_share::broken)?));
            }
        }
        self.push_with(|s, f| {
            let arr = arr_of.iter().find(|(d, _)| *d == s.device).unwrap().1;
            let (x0, y0) = ((s.origin.0 - rx) as usize, (s.origin.1 - ry) as usize);
            let (tw, th) = (s.size.0 as usize, s.size.1 as usize);
            for (pi, sy, rows) in [(0usize, y0, th), (1, y0 / 2, th / 2)] {
                // SAFETY: フレームの data は CUdeviceptr
                let (dst, pitch) = unsafe { ((*f).data[pi] as u64, (*f).linesize[pi] as usize) };
                let m = gpu_share::Memcpy2d {
                    src_x: x0 * bpp,
                    src_y: sy,
                    src_type: gpu_share::CU_MEMORYTYPE_ARRAY,
                    src_array: arr[pi],
                    dst_type: gpu_share::CU_MEMORYTYPE_DEVICE,
                    dst_dev: dst,
                    dst_pitch: pitch,
                    width: tw * bpp,
                    height: rows,
                    ..Default::default()
                };
                // SAFETY: 写し元は取り込んだ共有の画像（範囲は上で確かめた）、写し先は置き場から取ったフレーム
                let r = unsafe { (c.memcpy2d)(&m, std::ptr::null_mut()) };
                if r != 0 {
                    return Err(gpu_share::cu_err(c, "cuMemcpy2DAsync", r));
                }
            }
            Ok(())
        })
    }

    /// 本体のメモリの YUV（planar の 4:2:0、8 ビットか、10 ビットはリトルエンディアンの 16 ビットに 0〜1023。全体の中の `area`
    /// = x, y, 幅, 高さ の範囲。担当の範囲を含むこと）を、タイルに分けて送る
    pub fn push_host(&mut self, yuv: &[u8], area: (u32, u32, u32, u32)) -> Result<()> {
        let (ax, ay, aw, ah) = area;
        let (rx, ry, rw, rh) = self.rect;
        if rx < ax || ry < ay || rx + rw > ax + aw || ry + rh > ay + ah || (rx - ax) % 2 != 0 || (ry - ay) % 2 != 0 {
            return Err(err(tf!("YUV ({aw}x{ah}+{ax}+{ay}) が担当の範囲 ({rw}x{rh}+{rx}+{ry}) を含んでいません")));
        }
        let (fw, fh) = (aw as usize, ah as usize);
        let b = if self.deep { 2 } else { 1 };
        let (fcw, fch) = (fw / 2, fh / 2);
        if yuv.len() != (fw * fh + 2 * fcw * fch) * b {
            return Err(err(tf!("YUV の大きさが違います ({} バイト / {fw}x{fh})", yuv.len())));
        }
        let (yp, rest) = yuv.split_at(fw * fh * b);
        let (up, vp) = rest.split_at(fcw * fch * b);
        // 担当の範囲だけを、Y と交互に並べた色差（NV12 / P010）にする。10 ビットは 16 ビットの上位へずらす
        let (w, h) = (rw as usize, rh as usize);
        let (cw, ch) = (w / 2, h / 2);
        let (ox, oy) = ((rx - ax) as usize, (ry - ay) as usize);
        let mut uv = std::mem::take(&mut self.host_uv);
        uv.resize(cw * ch * 2 * b, 0);
        let mut yb = std::mem::take(&mut self.host_y);
        yb.resize(w * h * b, 0);
        {
            let sh = |s: &[u8]| (u16::from_le_bytes([s[0], s[1]]) << if b == 2 { 6 } else { 0 }).to_le_bytes();
            rows_par(&mut uv, cw * 2 * b, |row, d| {
                let at = ((oy / 2 + row) * fcw + ox / 2) * b;
                let (u, v) = (&up[at..at + cw * b], &vp[at..at + cw * b]);
                for i in 0..cw {
                    if b == 1 {
                        d[2 * i] = u[i];
                        d[2 * i + 1] = v[i];
                    } else {
                        d[4 * i..4 * i + 2].copy_from_slice(&sh(&u[2 * i..2 * i + 2]));
                        d[4 * i + 2..4 * i + 4].copy_from_slice(&sh(&v[2 * i..2 * i + 2]));
                    }
                }
            });
            rows_par(&mut yb, w * b, |row, d| {
                let at = ((oy + row) * fw + ox) * b;
                let s = &yp[at..at + w * b];
                if b == 1 {
                    d.copy_from_slice(s);
                } else {
                    for i in 0..w {
                        d[2 * i..2 * i + 2].copy_from_slice(&sh(&s[2 * i..2 * i + 2]));
                    }
                }
            });
        }
        let ysrc: &[u8] = &yb;
        let c = gpu_share::cuda().ok_or_else(|| err(tr!("CUDA がありません")))?;
        let r = self.push_with(|s, f| {
            let (x0, y0) = ((s.origin.0 - rx) as usize, (s.origin.1 - ry) as usize);
            let (tw, th) = (s.size.0 as usize, s.size.1 as usize);
            for (pi, src, pitch, sy, rows) in [(0usize, ysrc, w * b, y0, th), (1, uv.as_slice(), cw * 2 * b, y0 / 2, th / 2)] {
                // SAFETY: フレームの data は CUdeviceptr
                let (dst, dpitch) = unsafe { ((*f).data[pi] as u64, (*f).linesize[pi] as usize) };
                let m = gpu_share::Memcpy2d {
                    src_x: x0 * b,
                    src_y: sy,
                    src_type: gpu_share::CU_MEMORYTYPE_HOST,
                    src_host: src.as_ptr() as usize,
                    src_pitch: pitch,
                    dst_type: gpu_share::CU_MEMORYTYPE_DEVICE,
                    dst_dev: dst,
                    dst_pitch: dpitch,
                    width: tw * b,
                    height: rows,
                    ..Default::default()
                };
                // SAFETY: 写し元は本体のメモリ（範囲は大きさを確かめた）、写し先は置き場から取ったフレーム。写し終えるまで待つ
                let r = unsafe { (c.memcpy2d)(&m, std::ptr::null_mut()) };
                if r != 0 {
                    return Err(gpu_share::cu_err(c, "cuMemcpy2DAsync", r));
                }
            }
            Ok(())
        });
        self.host_uv = uv;
        self.host_y = yb;
        r
    }
}

/// `buf` を `row` バイトの行に分けて、行ごとに `f(行の番号, 行)` をスレッドで分けて呼ぶ
fn rows_par(buf: &mut [u8], row: usize, f: impl Fn(usize, &mut [u8]) + Sync) {
    if row == 0 {
        return;
    }
    let n = buf.len() / row;
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get()).clamp(1, 16);
    let per = n.div_ceil(threads).max(1);
    std::thread::scope(|sc| {
        for (k, chunk) in buf.chunks_mut(per * row).enumerate() {
            let f = &f;
            sc.spawn(move || {
                for (i, r) in chunk.chunks_mut(row).enumerate() {
                    f(k * per + i, r);
                }
            });
        }
    });
}

// ---------------------------------------------------------------------------
// つなぎ合わせと NUT への書き込み
// ---------------------------------------------------------------------------

/// NUT の書き込み先（AVIOContext の opaque）
struct Sink {
    out: Box<dyn Write + Send>,
    bytes: u64,
    error: Option<std::io::Error>,
}

unsafe extern "C" fn write_cb(opaque: *mut c_void, buf: *const u8, size: i32) -> i32 {
    // SAFETY: opaque は `Sink`（書き込みの間は生きている）、buf は size バイト
    let s = unsafe { &mut *(opaque as *mut Sink) };
    let data = unsafe { std::slice::from_raw_parts(buf, size.max(0) as usize) };
    match s.out.write_all(data) {
        Ok(()) => {
            s.bytes += data.len() as u64;
            size
        }
        Err(e) => {
            s.error.get_or_insert(e);
            ffi::AVERROR(ffi::EIO)
        }
    }
}

/// つないだ映像の codecpar を埋める（大きさ・色・extradata = つないだ VPS・SPS・PPS の Annex B）
///
/// # Safety
/// `cp` は作ったばかりのストリームのもの（extradata は空）
unsafe fn video_params(cp: &mut ffi::AVCodecParameters, spec: &TileEncodeSpec, m: &Merger) -> Result<()> {
    // SAFETY: extradata は av_mallocz で余白を付けて取り、長さの分だけ写す。codecpar が解放する
    unsafe {
        cp.codec_type = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
        cp.codec_id = ffi::AVCodecID::AV_CODEC_ID_HEVC;
        cp.width = m.width as i32;
        cp.height = m.height as i32;
        cp.format = if spec.deep { ffi::AVPixelFormat::AV_PIX_FMT_YUV420P10LE } else { ffi::AVPixelFormat::AV_PIX_FMT_YUV420P } as i32;
        cp.color_range = ffi::AVColorRange::AVCOL_RANGE_MPEG;
        cp.sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
        if let Some((p, t, mm)) = spec.color.as_ref().and_then(color_values) {
            cp.color_primaries = p;
            cp.color_trc = t;
            cp.color_space = mm;
        }
        if let Some(h) = &spec.hdr {
            crate::probe::set_hdr_mastering(cp, h)?;
        }
        // extradata: つないだ VPS・SPS・PPS（Annex B）
        let mut ed = Vec::new();
        for p in m.vps_nal.iter().chain([&m.sps_nal, &m.pps_nal]) {
            ed.extend_from_slice(&[0, 0, 0, 1]);
            ed.extend_from_slice(p);
        }
        cp.extradata = ffi::av_mallocz(ed.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
        if cp.extradata.is_null() {
            return Err(err(tr!("メモリが足りません")));
        }
        std::ptr::copy_nonoverlapping(ed.as_ptr(), cp.extradata, ed.len());
        cp.extradata_size = ed.len() as i32;
    }
    Ok(())
}

/// NUT の書き込み（1 本の映像）
struct NutWriter {
    oc: *mut ffi::AVFormatContext,
    sink: *mut Sink,
    tb: ffi::AVRational,
}

impl NutWriter {
    fn new(spec: &TileEncodeSpec, m: &Merger, out: Box<dyn Write + Send>) -> Result<NutWriter> {
        let sink = Box::into_raw(Box::new(Sink { out, bytes: 0, error: None }));
        // SAFETY: FFmpeg の API で、自前の書き込み先の NUT を作る。失敗したら作ったものを解放する
        unsafe {
            let mut oc: *mut ffi::AVFormatContext = std::ptr::null_mut();
            let r = ffi::avformat_alloc_output_context2(&mut oc, std::ptr::null(), c"nut".as_ptr(), std::ptr::null());
            if r < 0 || oc.is_null() {
                drop(Box::from_raw(sink));
                return Err(av_err(tr!("NUT の準備"), r));
            }
            let mut w = NutWriter { oc, sink, tb: ffi::AVRational { num: spec.fps.1, den: spec.fps.0 } };
            const BUF: usize = 1 << 20;
            let buf = ffi::av_malloc(BUF) as *mut u8;
            let pb = ffi::avio_alloc_context(buf, BUF as i32, 1, sink as *mut c_void, None, Some(write_cb), None);
            if pb.is_null() {
                ffi::av_free(buf as *mut c_void);
                return Err(err(tr!("書き込み先を作れません")));
            }
            (*oc).pb = pb;
            (*oc).flags |= ffi::AVFMT_FLAG_CUSTOM_IO as i32;
            let st = ffi::avformat_new_stream(oc, std::ptr::null());
            if st.is_null() {
                return Err(err(tr!("映像のストリームを作れません")));
            }
            (*st).time_base = w.tb;
            (*st).avg_frame_rate = ffi::AVRational { num: spec.fps.0, den: spec.fps.1 };
            (*st).r_frame_rate = (*st).avg_frame_rate;
            video_params(&mut *(*st).codecpar, spec, m)?;
            let r = ffi::avformat_write_header(oc, std::ptr::null_mut());
            if r < 0 {
                return Err(w.io_err().unwrap_or_else(|| av_err(tr!("NUT のヘッダー"), r)));
            }
            w.tb = (*st).time_base;
            Ok(w)
        }
    }

    fn io_err(&mut self) -> Option<MediaError> {
        // SAFETY: sink は自分が持つ
        unsafe { (*self.sink).error.take().map(|e| err(tf!("ffmpeg へ書き込めません: {e}"))) }
    }

    fn write(&mut self, data: &[u8], pts: i64, dts: i64, key: bool, in_tb: ffi::AVRational) -> Result<()> {
        // SAFETY: パケットを作って書く（中身は FFmpeg の入れ物に写す）
        unsafe {
            let mut p = ffi::av_packet_alloc();
            let r = ffi::av_new_packet(p, data.len() as i32);
            if r < 0 {
                ffi::av_packet_free(&mut p);
                return Err(av_err(tr!("パケットを作る"), r));
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), (*p).data, data.len());
            (*p).pts = ffi::av_rescale_q(pts, in_tb, self.tb);
            (*p).dts = ffi::av_rescale_q(dts, in_tb, self.tb);
            (*p).duration = ffi::av_rescale_q(1, in_tb, self.tb);
            (*p).stream_index = 0;
            if key {
                (*p).flags |= ffi::AV_PKT_FLAG_KEY as i32;
            }
            let r = ffi::av_write_frame(self.oc, p);
            ffi::av_packet_free(&mut p);
            if r < 0 {
                return Err(self.io_err().unwrap_or_else(|| av_err(tr!("NUT への書き込み"), r)));
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Result<u64> {
        // SAFETY: 書き終えて、書き込み先を空にする
        unsafe {
            let r = ffi::av_write_trailer(self.oc);
            ffi::avio_flush((*self.oc).pb);
            if r < 0 {
                return Err(self.io_err().unwrap_or_else(|| av_err(tr!("NUT の終わり"), r)));
            }
            if let Some(e) = self.io_err() {
                return Err(e);
            }
            let _ = (*self.sink).out.flush();
            Ok((*self.sink).bytes)
        }
    }
}

impl Drop for NutWriter {
    fn drop(&mut self) {
        // SAFETY: 作ったものを逆の順に解放する（書き込み先は自前なので avio_context_free）
        unsafe {
            if !self.oc.is_null() {
                let mut pb = (*self.oc).pb;
                if !pb.is_null() {
                    ffi::av_freep(&mut (*pb).buffer as *mut *mut u8 as *mut c_void);
                    ffi::avio_context_free(&mut pb);
                    (*self.oc).pb = std::ptr::null_mut();
                }
                ffi::avformat_free_context(self.oc);
                self.oc = std::ptr::null_mut();
            }
            if !self.sink.is_null() {
                drop(Box::from_raw(self.sink));
                self.sink = std::ptr::null_mut();
            }
        }
    }
}

/// つないだ映像の書き込み先
enum Writer {
    Nut(NutWriter),
    File(Box<FileWriter>),
}

impl Writer {
    fn write(&mut self, data: &[u8], pts: i64, dts: i64, key: bool, in_tb: ffi::AVRational) -> Result<()> {
        match self {
            Writer::Nut(w) => w.write(data, pts, dts, key, in_tb),
            Writer::File(w) => w.write(data, pts, dts, key, in_tb),
        }
    }

    fn finish(self) -> Result<u64> {
        match self {
            Writer::Nut(w) => w.finish(),
            Writer::File(w) => w.finish(),
        }
    }
}

/// このアプリの中での MKV の書き込み: つないだ映像と、`FileOut::aux` の音声・チャプター・メタデータ
struct FileWriter {
    out: ff::format::context::Output,
    aux: ff::format::context::Input,
    /// aux のストリーム → 出力のストリーム（写さないものは None）
    map: Vec<Option<usize>>,
    aux_tb: Vec<ff::Rational>,
    out_tb: Vec<ff::Rational>,
    /// 読んだがまだ書いていない音声のパケット
    next: Option<ff::Packet>,
    path: std::path::PathBuf,
}

impl FileWriter {
    fn new(spec: &TileEncodeSpec, m: &Merger, file: &FileOut) -> Result<FileWriter> {
        crate::init();
        let aux = ff::format::input(&file.aux)?;
        let mut o = ff::format::output_as(&file.output, "matroska")?;
        let fps = ff::Rational::new(spec.fps.0, spec.fps.1);
        {
            let mut os = o.add_stream(ff::encoder::find(ff::codec::Id::None))?;
            os.set_time_base(fps.invert());
            // MKV の DefaultDuration。FFmpeg はこの大きさの SPS を読めないので、書いておかないと読むときにフレームレートが分からない
            os.set_avg_frame_rate(fps);
            os.set_rate(fps);
            // SAFETY: 作ったばかりのストリームの codecpar を埋める（extradata は av_mallocz で取り、codecpar が解放する）
            unsafe { video_params(&mut *(*os.as_mut_ptr()).codecpar, spec, m)? };
            if let Some(v) = aux.streams().find(|s| s.parameters().medium() == ff::media::Type::Video) {
                os.set_metadata(v.metadata().to_owned());
            }
        }
        let mut map = vec![None; aux.nb_streams() as usize];
        for st in aux.streams() {
            let kind = st.parameters().medium();
            if !(kind == ff::media::Type::Subtitle || (kind == ff::media::Type::Audio && !file.no_audio)) {
                continue;
            }
            let mut os = o.add_stream(ff::encoder::find(ff::codec::Id::None))?;
            os.set_parameters(st.parameters());
            // SAFETY: 出力のストリームの項目を書く
            unsafe {
                (*(*os.as_mut_ptr()).codecpar).codec_tag = 0;
                (*os.as_mut_ptr()).disposition = (*st.as_ptr()).disposition;
            }
            os.set_time_base(st.time_base());
            os.set_metadata(st.metadata().to_owned());
            map[st.index()] = Some(os.index());
        }
        for c in aux.chapters() {
            o.add_chapter(c.id(), c.time_base(), c.start(), c.end(), c.metadata().get("title").unwrap_or(""))?;
        }
        o.set_metadata(aux.metadata().to_owned());
        o.write_header()?;
        let aux_tb = aux.streams().map(|s| s.time_base()).collect();
        let out_tb = o.streams().map(|s| s.time_base()).collect();
        Ok(FileWriter { out: o, aux, map, aux_tb, out_tb, next: None, path: file.output.clone() })
    }

    /// 時刻（秒）`until` までの音声を書く（None なら最後まで）
    fn others(&mut self, until: Option<f64>) -> Result<()> {
        loop {
            let mut p = match self.next.take() {
                Some(p) => p,
                None => {
                    let mut p = ff::Packet::empty();
                    match p.read(&mut self.aux) {
                        Ok(()) => p,
                        Err(ff::Error::Eof) => return Ok(()),
                        Err(e) => return Err(e.into()),
                    }
                }
            };
            let si = p.stream();
            let Some(oi) = self.map.get(si).copied().flatten() else { continue };
            let t = p.dts().or(p.pts()).unwrap_or(0) as f64 * f64::from(self.aux_tb[si]);
            if until.is_some_and(|u| t > u) {
                self.next = Some(p);
                return Ok(());
            }
            p.rescale_ts(self.aux_tb[si], self.out_tb[oi]);
            p.set_stream(oi);
            p.set_position(-1);
            p.write_interleaved(&mut self.out)?;
        }
    }

    fn write(&mut self, data: &[u8], pts: i64, dts: i64, key: bool, in_tb: ffi::AVRational) -> Result<()> {
        let tb = ff::Rational::from(in_tb);
        self.others(Some(dts as f64 * f64::from(tb)))?;
        let mut p = ff::Packet::copy(data);
        p.set_pts(Some(pts));
        p.set_dts(Some(dts));
        p.set_duration(1);
        if key {
            p.set_flags(ff::packet::Flags::KEY);
        }
        p.rescale_ts(tb, self.out_tb[0]);
        p.set_stream(0);
        p.write_interleaved(&mut self.out)?;
        Ok(())
    }

    fn finish(mut self) -> Result<u64> {
        self.others(None)?;
        self.out.write_trailer()?;
        let path = self.path.clone();
        drop(self);
        Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
    }
}

/// HDR のマスタリングの情報の SEI の NAL（開始コードなし）: マスタリングのディスプレイ（137）と、分かっていれば MaxCLL / MaxFALL（144）
fn hdr_sei(h: &lemonteavideo_core::HdrMastering) -> Vec<u8> {
    let mut r = vec![(hevc_tiles::NAL_SEI_PREFIX << 1) as u8, 1, 137, 24];
    // 原色（G・B・R）と白の xy は 0.00002 単位、明るさは 0.0001 nits 単位
    for v in h.primaries.xy().iter().flatten() {
        r.extend(((v / 0.00002).round() as u16).to_be_bytes());
    }
    for v in [h.max_nits.clamp(1.0, 10000.0), h.min_nits.clamp(0.0, 1000.0)] {
        r.extend(((v * 10000.0).round() as u32).to_be_bytes());
    }
    if h.max_cll > 0 || h.max_fall > 0 {
        r.extend([144, 4]);
        for v in [h.max_cll, h.max_fall] {
            r.extend((v.min(65535) as u16).to_be_bytes());
        }
    }
    r.push(0x80);
    hevc_tiles::escape(&r)
}

/// 1 フレームの NAL の並びから、HDR のマスタリングの情報の SEI を読む（`hdr_sei` の逆。ほかの作り手のものも読める。なければ None）
pub(crate) fn parse_hdr_sei<'a>(nals: impl IntoIterator<Item = &'a [u8]>) -> Option<lemonteavideo_core::HdrMastering> {
    use lemonteavideo_core::{HdrMastering, MasteringPrimaries};
    let mut out: Option<HdrMastering> = None;
    let mut light = None;
    for nal in nals.into_iter().filter(|n| n.len() > 2 && hevc_tiles::nal_type(n) == hevc_tiles::NAL_SEI_PREFIX) {
        let r = hevc_tiles::unescape(nal);
        let mut d = &r[2..];
        // 種類と長さは、255 が続く間は足していく。終わりは 0x80
        let num = |d: &mut &[u8]| -> Option<usize> {
            let mut v = 0;
            loop {
                let (b, rest) = d.split_first()?;
                *d = rest;
                v += *b as usize;
                if *b != 255 {
                    return Some(v);
                }
            }
        };
        while d.len() > 2 {
            let (Some(kind), Some(size)) = (num(&mut d), num(&mut d)) else { break };
            let Some((p, rest)) = d.split_at_checked(size) else { break };
            d = rest;
            let u16_at = |i: usize| u16::from_be_bytes([p[i], p[i + 1]]);
            let nits = |i: usize| u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]]) as f64 / 10000.0;
            match (kind, size) {
                (137, 24) => {
                    let primaries = MasteringPrimaries::nearest([u16_at(0) as f64 * 0.00002, u16_at(2) as f64 * 0.00002]);
                    out = Some(HdrMastering { primaries, max_nits: nits(16), min_nits: nits(20), max_cll: 0, max_fall: 0 });
                }
                (144, 4) => light = Some((u16_at(0) as u32, u16_at(2) as u32)),
                _ => {}
            }
        }
    }
    let mut h = out?;
    if let Some(l) = light {
        (h.max_cll, h.max_fall) = l;
    }
    Some(h)
}

/// つなぎ合わせのスレッド: タイルごとのパケットを順にためて、全部のタイルがそろったフレームから 1 本につないで書く
fn merge_loop(spec: &TileEncodeSpec, rx: &Receiver<TilePacket>, out: Box<dyn Write + Send>) -> Result<TileEncodeReport> {
    let n = (spec.cols * spec.rows) as usize;
    let in_tb = ffi::AVRational { num: spec.fps.1, den: spec.fps.0 };
    let mut queues: Vec<VecDeque<TilePacket>> = (0..n).map(|_| VecDeque::new()).collect();
    let mut merger: Option<Merger> = None;
    let mut writer: Option<Writer> = None;
    let mut out = Some(out);
    let mut report = TileEncodeReport::default();
    let mut flush = |queues: &mut Vec<VecDeque<TilePacket>>, merger: &mut Option<Merger>, writer: &mut Option<Writer>, report: &mut TileEncodeReport| -> Result<()> {
        while queues.iter().all(|q| !q.is_empty()) {
            let pk: Vec<TilePacket> = queues.iter_mut().map(|q| q.pop_front().unwrap()).collect();
            for p in &pk[1..] {
                if p.pts != pk[0].pts || p.dts != pk[0].dts {
                    return Err(err(tf!("タイル {} のフレームの時刻 ({}) が最初のタイル ({}) とそろっていません", p.tile, p.pts, pk[0].pts)));
                }
            }
            let nals: Vec<Vec<&[u8]>> = pk.iter().map(|p| hevc_tiles::split_annexb(&p.data)).collect();
            if merger.is_none() {
                let params = nals
                    .iter()
                    .enumerate()
                    .map(|(k, v)| TileParams::from_nals(v.iter().copied()).ok_or_else(|| err(tf!("タイル {k} の最初のパケットに SPS・PPS がありません"))))
                    .collect::<Result<Vec<_>>>()?;
                let m = Merger::new(spec.cols, spec.rows, &params)?;
                report.warnings = m.warnings.clone();
                *writer = Some(match &spec.file {
                    Some(f) => Writer::File(Box::new(FileWriter::new(spec, &m, f)?)),
                    None => Writer::Nut(NutWriter::new(spec, &m, out.take().unwrap())?),
                });
                *merger = Some(m);
            }
            let mut merged = merger.as_ref().unwrap().merge_au(&nals)?;
            // HDR のマスタリングの情報: キーフレームごとに、最初のスライスの前（パラメーターセットのあと）
            if let Some(h) = spec.hdr.as_ref().filter(|_| pk[0].key) {
                let at = merged.iter().position(|n| hevc_tiles::nal_type(n) < 32).unwrap_or(merged.len());
                merged.insert(at, hdr_sei(h));
            }
            let mut data = Vec::with_capacity(pk.iter().map(|p| p.data.len()).sum::<usize>() + 64);
            for nal in &merged {
                data.extend_from_slice(&[0, 0, 0, 1]);
                data.extend_from_slice(nal);
            }
            writer.as_mut().unwrap().write(&data, pk[0].pts, pk[0].dts, pk[0].key, in_tb)?;
            report.frames += 1;
        }
        Ok(())
    };
    for p in rx.iter() {
        let t = p.tile;
        queues[t].push_back(p);
        flush(&mut queues, &mut merger, &mut writer, &mut report)?;
    }
    flush(&mut queues, &mut merger, &mut writer, &mut report)?;
    if queues.iter().any(|q| !q.is_empty()) {
        report.warnings.push(tr!("タイルのフレームの数がそろいませんでした。短いものに合わせました").into());
    }
    match writer {
        Some(w) => report.bytes = w.finish()?,
        None => return Err(err(tr!("符号化したフレームがありません"))),
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 枚の大きさの上限の計算が FFmpeg の関数と同じ
    #[test]
    fn picture_limit_matches_ffmpeg() {
        for (w, h) in [(16, 16), (0, 16), (16384, 8192), (16384, 16128), (16384, 16129), (16384, 16384), (32768, 8000), (32768, 8064), (32768, 8192), (32768, 16384), (65535, 3900), (65535, 4100)] {
            // SAFETY: 大きさを調べるだけ
            let ff = unsafe { ffi::av_image_check_size(w, h, 0, std::ptr::null_mut()) >= 0 };
            assert_eq!(ffmpeg_can_mux(w, h), ff, "{w}x{h}");
        }
    }

    #[test]
    fn rates_are_split_by_tiles() {
        let spec = TileEncodeSpec {
            width: 16384,
            height: 12288,
            cols: 2,
            rows: 2,
            deep: false,
            fps: (30, 1),
            options: vec![("b".into(), "60M".into()), ("preset".into(), "p4".into()), ("maxrate".into(), "8000k".into()), ("gpu".into(), "1".into()), ("no-scenecut".into(), "0".into())],
            devices: vec![0; 4],
            color: None,
            hdr: None,
            file: None,
        };
        let o = tile_options(&spec);
        let get = |k: &str| o.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        assert_eq!(get("b").as_deref(), Some("15000000"));
        assert_eq!(get("maxrate").as_deref(), Some("2000000"));
        assert_eq!(get("preset").as_deref(), Some("p4"));
        assert_eq!(get("gpu"), None);
        assert_eq!(get("no-scenecut").as_deref(), Some("1"));
        assert_eq!(get("b_adapt").as_deref(), Some("0"));
        assert_eq!(get("delay").as_deref(), Some("0"));
        let keep = TileEncodeSpec { options: vec![("delay".into(), "3".into())], ..spec.clone() };
        assert_eq!(tile_options(&keep).iter().filter(|(k, _)| k == "delay").map(|(_, v)| v.as_str()).collect::<Vec<_>>(), ["3"]);
        assert_eq!(parse_rate("1.5e6"), Some(1.5e6));
    }

    /// 規格の値どおりの並びになる（Display P3・1000 nits・0.0001 nits）
    #[test]
    fn hdr_sei_layout() {
        let mut h = lemonteavideo_core::HdrMastering::auto(1000.0);
        let n = crate::hevc_tiles::unescape(&hdr_sei(&h));
        assert_eq!(&n[..4], [0x4e, 1, 137, 24]);
        let w: Vec<u16> = n[4..20].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        assert_eq!(w, [13250, 34500, 7500, 3000, 34000, 16000, 15635, 16450]);
        assert_eq!((&n[20..24], &n[24..28], &n[28..]), (&10_000_000u32.to_be_bytes()[..], &1u32.to_be_bytes()[..], &[0x80u8][..]));
        (h.max_cll, h.max_fall) = (1000, 400);
        assert_eq!(crate::hevc_tiles::unescape(&hdr_sei(&h))[28..], [144, 4, 0x03, 0xe8, 0x01, 0x90, 0x80]);
        // 読み戻すと同じ。途中で切れたもの・ほかの NAL では None（止まらない）
        let sei = hdr_sei(&h);
        assert_eq!(parse_hdr_sei([&[0x26u8, 1, 0][..], &sei]), Some(h));
        for n in 0..28 {
            assert_eq!(parse_hdr_sei([&sei[..n.min(sei.len())]]), None, "{n}");
        }
    }

    #[test]
    fn nvenc_options_are_known() {
        if option_kind("hevc_nvenc", "preset") != OptionKind::Private {
            eprintln!("hevc_nvenc がないので飛ばす");
            return;
        }
        for k in ["preset", "tune", "multipass", "delay", "cq", "rc-lookahead", "no-scenecut", "b_adapt", "profile", "split_encode_mode", "gpu"] {
            assert_eq!(option_kind("hevc_nvenc", k), OptionKind::Private, "{k}");
        }
        for k in ["g", "bf", "b", "threads"] {
            assert_eq!(option_kind("hevc_nvenc", k), OptionKind::Common, "{k}");
        }
        for k in ["c", "movflags", "metadata", "ar"] {
            assert_eq!(option_kind("hevc_nvenc", k), OptionKind::Other, "{k}");
        }
        assert!(color_values(&("bt709".into(), "bt709".into(), "bt709".into())).is_some());
        assert!(color_values(&("bt2020".into(), "arib-std-b67".into(), "bt2020nc".into())).is_some());
    }
}

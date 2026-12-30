//! 映像デコーダー（RGBA 出力・指定サイズに縮小）。
//!
//! 現状はソフトウェアデコード（プロキシ前提）。8K 元素材のハードウェアデコード（d3d11va / cuda）は
//! 書き出し・単一表示向けに後で追加する。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::path::Path;

/// 出力ピクセル形式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutFormat {
    /// RGBA8（表示用）
    Rgba,
    /// YUV 4:2:0 planar 8bit（書き出し用。Y, U, V の順に余白なしで詰める）
    Yuv420p,
    /// YUV 4:2:2 planar 8bit（書き出し用。色差は横だけ半分）
    Yuv422p,
    /// YUV 4:4:4 planar 8bit（書き出し用。色差も全画素）
    Yuv444p,
    /// RGBA 16bit（リトルエンディアン。10 ビット以上の素材を CPU で合成するとき）
    Rgba64,
    /// YUV 4:2:0 / 4:2:2 / 4:4:4 planar 10bit（リトルエンディアンの 16 ビットに 0〜1023。10 ビットの書き出し・GPU 合成用）
    Yuv420p10,
    Yuv422p10,
    Yuv444p10,
}

impl OutFormat {
    /// 色差の面の間引き（横, 縦）。4:2:0 は (2, 2)、4:2:2 は (2, 1)、4:4:4 と RGBA は (1, 1)
    pub fn chroma_div(self) -> (usize, usize) {
        match self {
            OutFormat::Yuv420p | OutFormat::Yuv420p10 => (2, 2),
            OutFormat::Yuv422p | OutFormat::Yuv422p10 => (2, 1),
            OutFormat::Yuv444p | OutFormat::Yuv444p10 | OutFormat::Rgba | OutFormat::Rgba64 => (1, 1),
        }
    }

    /// 10 ビット以上（1 つの値が 2 バイト）か
    pub fn is_deep(self) -> bool {
        matches!(self, OutFormat::Rgba64 | OutFormat::Yuv420p10 | OutFormat::Yuv422p10 | OutFormat::Yuv444p10)
    }

    /// 1 つの値のバイト数
    pub fn sample_bytes(self) -> usize {
        if self.is_deep() { 2 } else { 1 }
    }

    /// RGBA（8 / 16 ビット）か
    pub fn is_rgba(self) -> bool {
        matches!(self, OutFormat::Rgba | OutFormat::Rgba64)
    }

    /// 同じ並びの 10 ビット（16 ビット）の形式（`deep` が false ならそのまま）
    pub fn with_depth(self, deep: bool) -> OutFormat {
        match (self, deep) {
            (OutFormat::Rgba | OutFormat::Rgba64, true) => OutFormat::Rgba64,
            (OutFormat::Yuv420p | OutFormat::Yuv420p10, true) => OutFormat::Yuv420p10,
            (OutFormat::Yuv422p | OutFormat::Yuv422p10, true) => OutFormat::Yuv422p10,
            (OutFormat::Yuv444p | OutFormat::Yuv444p10, true) => OutFormat::Yuv444p10,
            (OutFormat::Rgba | OutFormat::Rgba64, false) => OutFormat::Rgba,
            (OutFormat::Yuv420p | OutFormat::Yuv420p10, false) => OutFormat::Yuv420p,
            (OutFormat::Yuv422p | OutFormat::Yuv422p10, false) => OutFormat::Yuv422p,
            (OutFormat::Yuv444p | OutFormat::Yuv444p10, false) => OutFormat::Yuv444p,
        }
    }

    /// FFmpeg の画素形式の名前
    pub fn ff_name(self) -> &'static str {
        match self {
            OutFormat::Rgba => "rgba",
            OutFormat::Yuv420p => "yuv420p",
            OutFormat::Yuv422p => "yuv422p",
            OutFormat::Yuv444p => "yuv444p",
            OutFormat::Rgba64 => "rgba64le",
            OutFormat::Yuv420p10 => "yuv420p10le",
            OutFormat::Yuv422p10 => "yuv422p10le",
            OutFormat::Yuv444p10 => "yuv444p10le",
        }
    }

    pub(crate) fn pixel(self) -> ff::format::Pixel {
        match self {
            OutFormat::Rgba => ff::format::Pixel::RGBA,
            OutFormat::Yuv420p => ff::format::Pixel::YUV420P,
            OutFormat::Yuv422p => ff::format::Pixel::YUV422P,
            OutFormat::Yuv444p => ff::format::Pixel::YUV444P,
            OutFormat::Rgba64 => ff::format::Pixel::RGBA64LE,
            OutFormat::Yuv420p10 => ff::format::Pixel::YUV420P10LE,
            OutFormat::Yuv422p10 => ff::format::Pixel::YUV422P10LE,
            OutFormat::Yuv444p10 => ff::format::Pixel::YUV444P10LE,
        }
    }

    /// 1 フレームのバイト数（余白なし）
    pub fn frame_bytes(self, w: u32, h: u32) -> usize {
        let (w, h) = (w as usize, h as usize);
        let n = if self.is_rgba() {
            w * h * 4
        } else {
            let (dx, dy) = self.chroma_div();
            w * h + 2 * (w / dx) * (h / dy)
        };
        n * self.sample_bytes()
    }
}

/// 素材の映像が 10 ビット以上か（画素形式の 1 つ目の成分の深さ）
pub fn source_is_deep(path: &Path) -> bool {
    source_is_deep_stream(path, None)
}

/// `source_is_deep` の、映像トラック `stream`（None なら素材の映像トラック。`source_fx::lookup_stream`）のもの
pub fn source_is_deep_stream(path: &Path, stream: Option<u32>) -> bool {
    init();
    let Ok(ictx) = ff::format::input(path) else { return false };
    let Some(st) = pick_video(&ictx, crate::source_fx::lookup_stream(path, stream).and_then(|f| f.video_stream)) else { return false };
    is_deep(stream_pixel(&ictx, &st))
}

/// 映像トラックの画素の形式。FFmpeg が絵を読めない大きさの HEVC（32K）では、SPS から調べたもの（`tiles::hevc_picture_of_input`）
fn stream_pixel(ictx: &ff::format::context::Input, st: &ff::format::stream::Stream) -> ff::format::Pixel {
    let params = st.parameters();
    // SAFETY: codecpar の形式を読むだけ（FFmpeg が入れた AVPixelFormat の値）
    let pf = unsafe { ff::format::Pixel::from(std::mem::transmute::<i32, ff::ffi::AVPixelFormat>((*params.as_ptr()).format)) };
    if pf != ff::format::Pixel::None {
        return pf;
    }
    crate::tiles::hevc_picture_of_input(ictx).and_then(|(_, _, name)| name.parse().ok()).unwrap_or(pf)
}

/// 10 ビット以上の形式か（1 つ目の成分の深さ）
fn is_deep(pf: ff::format::Pixel) -> bool {
    // SAFETY: FFmpeg の静的な表を読むだけ
    pf.descriptor().is_some_and(|d| unsafe { (*d.as_ptr()).comp[0].depth > 8 })
}

/// RGB の形式か
fn is_rgb(pf: ff::format::Pixel) -> bool {
    // SAFETY: FFmpeg の静的な表を読むだけ
    pf.descriptor().is_some_and(|d| unsafe { (*d.as_ptr()).flags & ff::ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0 })
}

/// YUV ⇔ RGB の変換行列（RGBA で読むときに使う）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Matrix {
    #[default]
    Bt709,
    Bt601,
    Bt2020,
}

impl Matrix {
    pub fn of(cs: lemonteavideo_core::ColorSpace) -> Self {
        use lemonteavideo_core::ColorSpace::*;
        match cs {
            Bt709 => Matrix::Bt709,
            Bt601 => Matrix::Bt601,
            Bt2020 | Bt2020Pq | Bt2020Hlg => Matrix::Bt2020,
        }
    }

    /// 写真などの静止画の行列。絵に書かれているもの（`space` は `AVColorSpace` の番号）で、印がなければ、JPEG・WebP などの規格の BT.601
    pub(crate) fn of_photo(space: i32) -> Matrix {
        match space {
            1 => Matrix::Bt709,
            9 | 10 => Matrix::Bt2020,
            _ => Matrix::Bt601,
        }
    }

    pub(crate) fn sws(self) -> i32 {
        (match self {
            Matrix::Bt709 => ff::ffi::SWS_CS_ITU709,
            Matrix::Bt601 => ff::ffi::SWS_CS_ITU601,
            Matrix::Bt2020 => ff::ffi::SWS_CS_BT2020,
        }) as i32
    }

    pub(crate) fn filter_name(self) -> &'static str {
        match self {
            Matrix::Bt709 => "bt709",
            Matrix::Bt601 => "bt601",
            Matrix::Bt2020 => "bt2020",
        }
    }
}

pub struct RgbaFrame {
    /// メディア内の時刻（秒）
    pub pts_secs: f64,
    pub width: u32,
    pub height: u32,
    pub format: OutFormat,
    /// 行間に余白なし（GPU の上のフレーム（`gpu`）なら空）
    pub data: Vec<u8>,
    /// GPU の上のフレーム（`gpu_share`。CPU を通さずに合成へ渡すとき）。このとき `data` は空で、`format` は論理の形式
    /// （Yuv420p / Yuv420p10。中身の並びは NV12 / P010）
    pub gpu: Option<crate::gpu_share::GpuFrame>,
}

impl RgbaFrame {
    /// 中身の大きさ（先読みの量の勘定用。GPU の上のフレームは、CPU に置いたときの大きさとみなす）
    pub fn bytes(&self) -> usize {
        if self.gpu.is_some() { self.format.frame_bytes(self.width, self.height) } else { self.data.len() }
    }
}

pub type Frame = RgbaFrame;

thread_local! {
    /// `open_gpu_shared` で開いている間の、共有の経路の指定（`open_tiled` が読む）
    static SHARE: std::cell::RefCell<Option<crate::gpu_share::Share>> = const { std::cell::RefCell::new(None) };
    /// `with_gpu_tiles` の間の、GPU で読むタイルの数（`open_tiled` が読む）
    static GPU_TILES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// `f` の間に開くタイルの素材は、はじめの `n` 枚だけを GPU で読み、残りを CPU で読む（None なら全部を GPU で試す。
/// GPU のメモリが全部のタイルには足りないとき。`vram::DecodePolicy`）
pub fn with_gpu_tiles<R>(n: Option<usize>, f: impl FnOnce() -> R) -> R {
    let prev = GPU_TILES.replace(n);
    let r = f();
    GPU_TILES.set(prev);
    r
}

/// 映像トラックを選ぶ: `want`（ファイルの中のストリームの番号）が映像ならそれ、ほかはいちばん良いもの
pub fn pick_video(ictx: &ff::format::context::Input, want: Option<u32>) -> Option<ff::format::stream::Stream<'_>> {
    want.and_then(|i| ictx.stream(i as usize)).filter(crate::probe::is_video_track).or_else(|| {
        // 縮小版の入った JPEG は、1 枚目が写真
        if ictx.format().name() == "jpeg_mpf" {
            return ictx.streams().find(crate::probe::is_video_track);
        }
        let best = ictx.streams().best(ff::media::Type::Video)?;
        // カバーの画像より、映像トラックを先に
        if crate::probe::is_cover(&best) { ictx.streams().find(crate::probe::is_video_track).or(Some(best)) } else { Some(best) }
    })
}

/// シークが目標の後ろに着いたとき、手前に広げてやり直す上限（秒。1, 2, 4, 8, 16 秒手前）
const MAX_SEEK_BACK: f64 = 16.0;

/// メディア内の時刻 `secs`（コンテナの開始 `origin` からの秒）の手前にシークする。`secs` が 0 以下で `to_start` なら頭から読む:
/// MPEG-PS・TS は時刻で頭にシークしても最初のキーフレームの後ろに着くことがあるので、バイトの位置 0 に戻す
/// （バイトでシークできない形式は時刻で）。頭から読むことにしたら true。
/// 時刻の飛びを詰めるファイル（`tmap`）は、詰めた時刻 `secs` の手前のキーフレームのバイトの位置にシークする
pub(crate) fn seek_input(ictx: &mut ff::format::context::Input, secs: f64, origin: f64, to_start: bool, tmap: Option<&crate::timemap::TimeMap>) -> Result<bool> {
    crate::tiles::fill_size(ictx);
    if let Some(m) = tmap {
        let (pos, key) = m.seek_point(secs);
        // SAFETY: Input が有効な AVFormatContext を保持している間だけ触る
        let r = unsafe { ff::ffi::av_seek_frame(ictx.as_mut_ptr(), -1, pos, ff::ffi::AVSEEK_FLAG_BYTE as i32) };
        if r < 0 {
            return Err(ff::Error::from(r).into());
        }
        return Ok(key.is_none() || pos == 0);
    }
    if to_start && secs <= 0.0 {
        // SAFETY: Input が有効な AVFormatContext を保持している間だけ触る
        let byte_ok = unsafe {
            let ctx = ictx.as_mut_ptr();
            let flags = (*(*ctx).iformat).flags;
            flags & ff::ffi::AVFMT_TS_DISCONT as i32 != 0 && flags & ff::ffi::AVFMT_NO_BYTE_SEEK as i32 == 0 && ff::ffi::av_seek_frame(ctx, -1, 0, ff::ffi::AVSEEK_FLAG_BYTE as i32) >= 0
        };
        if !byte_ok {
            let ts = (origin * ff::ffi::AV_TIME_BASE as f64) as i64;
            ictx.seek(ts, ..ts)?;
        }
        return Ok(true);
    }
    let ts = ((secs.max(0.0) + origin) * ff::ffi::AV_TIME_BASE as f64) as i64;
    ictx.seek(ts, ..ts)?;
    Ok(false)
}

pub struct VideoDecoder {
    hw: Option<crate::hw::HwPipe>,
    /// 素材に透過がある
    has_alpha: bool,
    /// 素材の形式（経路が対応していなかったとき、その形式だけ以後は CPU で読むための鍵）
    stream_kind: crate::hw::StreamKind,
    /// FFmpeg が GPU での準備に失敗してソフトウェアのデコードに切り替えた（経路がこの形式に対応していない）
    hw_unsupported: bool,
    /// `hw` の経路で読めないときに、次に試す経路
    kinds_left: Vec<crate::hw::HwKind>,
    /// ファイルに書かれた範囲がフルレンジか（QTGMC の経路で使う。ふつうの経路はフレームの印で決める）
    stream_full: bool,
    tb_raw: ff::Rational,
    ictx: ff::format::context::Input,
    idx: usize,
    dec: ff::decoder::Video,
    scaler: Option<Sws>,
    out_w: u32,
    out_h: u32,
    tb: f64,
    start_offset: f64,
    skip_until: Option<f64>,
    /// シークした目標の時刻（シークの後、最初のフレームを確かめるまで）と、目標からどれだけ手前にシークしたか・先頭から読み直したか。
    /// MPEG-PS・TS は時刻でのシークが目標の後ろに着くことがある（`next_frame_inner` で手前からやり直す）
    seek_req: Option<f64>,
    seek_back: f64,
    seek_from_start: bool,
    /// MPEG-PS の時刻の飛びを詰めるとき（`timemap`）
    tmap: Option<std::sync::Arc<crate::timemap::TimeMap>>,
    frame_dur: f64,
    eof_sent: bool,
    /// 続けて読んでいるとき、GPU からコマを取り出している間に、次のパケットを先にデコーダーへ送るか（`overlap`）と、
    /// シークのあともう 1 枚返したか
    overlap: bool,
    running: bool,
    /// 重ねて読んだ枚数（確認用）
    pub overlapped: u64,
    /// 先に送ったときの失敗（次のコマを読むときに返す）と、デコーダーがまだ受け取れなかったパケット
    fed_error: Option<MediaError>,
    unsent: Option<ff::Packet>,
    frame: ff::frame::Video,
    /// シークの目標より前に始まるので飛ばしたコマの、最後のものと、その時刻。次のコマが目標より後ろなら、目標の時刻に見えているのは
    /// こちら（画面の録画・スライドのように、1 枚が長く続くところ）
    held: Option<(ff::frame::Video, f64)>,
    /// `held` を先に返したので、その次に返すコマ
    after: Option<(ff::frame::Video, f64)>,
    /// 最後にデコードしたコマの時刻（時刻の付いていないコマは、この次とする）と、フィルタに入れたコマの時刻（元の単位）
    seen_t: Option<f64>,
    raw_pts: Option<i64>,
    /// タイルに分けた写真（iPhone の HEIC など）を 1 枚に組んだものと、もう返したか
    grid: Option<ff::frame::Video>,
    grid_done: bool,
    rgba: ff::frame::Video,
    matrix: Matrix,
    /// YUV の静止画の行列（`Matrix::of_photo`）。動画の色はタイムラインの色空間のものとみなすが、写真をそうすると色が変わるので、
    /// `set_matrix` でも変えない
    photo: Option<Matrix>,
    /// ファイルの色の印のとおりの行列（印がなければ、大きさから決めたもの。`use_own_matrix`）
    own: Matrix,
    fmt: OutFormat,
    /// 縮小を速さ優先（バイキュービック）にする。表示用（RGBA と GPU 合成用の YUV）
    fast_scale: bool,
    /// CPU で開き直すときの情報（ファイル、収める大きさ、拡大するか）
    reopen: (std::path::PathBuf, u32, u32, Fit),
    /// 最後に返したフレームの時刻（CPU で開き直したときに続きから読む）
    last_t: Option<f64>,
    /// 開いてから読んだか（開いたばかりなら、壊れやすい .ts でもシークで開き直さない）
    used: bool,
    /// シークで開き直した回数（確認用）
    pub reopens: u32,
    /// GPU で処理したフレームの数（確認用）
    pub hw_frames: u64,
    /// 素材の映像の処理（`source_fx`。開いたときに引いたもの。開き直すときも同じものを使う）
    fx: Option<lemonteavideo_core::SourceFx>,
    /// 解除・クロップなどのフィルタの文字列（なければ None）と、フィルタ（最初のフレームで作る）・
    /// フィルタに入れる前のフレーム・フィルタから全部出したか
    chain: Option<String>,
    pipe: Option<crate::source_fx::FilterPipe>,
    /// 次に読むときに、FFmpeg が作るスレッド（フィルタのグラフ・GPU の経路の縮小・変換）を読むスレッドと同じ集合に載せる
    /// （`cpu::with_new_threads_placed`。開いたとき・フィルタを作り直すシークのあと。載せ分けをするときだけ効く）
    place_threads: bool,
    /// インターレース解除 高品質を QTGMC（利用者の VapourSynth）で読むとき: ファイルの代わりに vspipe の y4m から読む（`vapoursynth`）
    vs: Option<crate::vapoursynth::VsSource>,
    raw: ff::frame::Video,
    pipe_done: bool,
    rate_raw: ff::Rational,
    /// タイルの素材（`tiles`）を 1 枚として読むとき: タイルごとのデコーダー。このときこのデコーダー自身の
    /// ファイル・デコーダーは使わない（大きさ・フレームレートだけを持つ入れ物）
    tiles: Option<Box<crate::tiles::TileSet>>,
    /// アルファマットのあるプロキシを RGBA で読むとき: マットのファイルのデコーダー（`matte`。このデコーダー自身は色を読む）
    matte: Option<crate::matte::Matte>,
    /// 1 本の HEVC の中のタイル 1 枚を読むとき: パケットからタイルの分を切り出すもの（`hevc_tiles::TileExtract`）と、その番号・作ったパケットのデータ
    extract: Option<(Box<crate::hevc_tiles::TileExtract>, usize)>,
    xbuf: Vec<u8>,
    extract_warned: bool,
    /// GPU で開いたときの、GPU のメモリの見込みの分（`vram::DecodePolicy`。閉じると見込みから外れる）
    lease: Option<crate::vram::Lease>,
    /// CUDA のフレームのまま返す（`gpu_share`。共有の経路で開いたタイルのデコーダー）
    gpu_out: bool,
    /// 渡すときに直す絵の向き（`out_w` x `out_h` は、直す前の大きさ）
    turn: lemonteavideo_core::source::Turn,
    /// 出す大きさの元（処理したあとの大きさ。画素の縦横比を正方形にし、向きを直したもの）
    pub width: u32,
    pub height: u32,
    /// 出すフレームレート（処理したあと）
    pub fps: f64,
}

// SAFETY: VideoDecoder は内部の FFmpeg コンテキスト（AVFormatContext / AVCodecContext / SwsContext）を
// 単独で所有しており、外部と共有しない。FFmpeg のコンテキストは同時に複数スレッドから触らなければ
// スレッド間で移動してよい。&self 経由の共有アクセスは提供しない（Sync は実装しない）。
unsafe impl Send for VideoDecoder {}

#[cfg(test)]
fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    fit_ex(w, h, max_w, max_h, false)
}

/// `max_w` x `max_h` に収まる最大サイズ（`upscale` が false なら拡大しない）。偶数に丸める。
pub fn fit_ex(w: u32, h: u32, max_w: u32, max_h: u32, upscale: bool) -> (u32, u32) {
    if !upscale && w <= max_w && h <= max_h {
        return (w, h);
    }
    let s = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    // 偶数に丸める。枠との差が 2 画素に満たなければ枠いっぱいに (852x480 に収めた 16:9 は高さ 479.25 で、478 にすると下に黒い線が残る)
    let even = |v: f64, most: u32| if most as f64 - v < 2.0 { (most / 2 * 2).max(2) } else { (v as u32 / 2 * 2).max(2) };
    let size = |s: f64| (even(w as f64 * s, max_w), even(h as f64 * s, max_h));
    let (mut s, mut o) = (s, size(s));
    // 拡大した大きさが FFmpeg の 1 枚の上限を超えるとき（32K のタイムラインの小さい素材）は、収まる大きさまでの拡大にする
    // （残りは合成が拡大する）
    while s > 1.0 && !crate::tile_encode::ffmpeg_can_mux(o.0, o.1) {
        s = (s * 0.98).max(1.0);
        o = size(s);
    }
    o
}

/// 出す大きさの決め方
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// 縦横比を保って収める（true なら小さい素材は広げる。`fit_ex`）
    Inside(bool),
    /// 指定の大きさちょうど（タイル。縦横比を保つと、大きさの違うタイルを小さくしたときに 2 画素ほどずれて、つなげなくなる）
    Exact,
}

impl VideoDecoder {
    /// `max_w` x `max_h` に収まるよう縮小して出力する。
    pub fn open(path: &Path, max_w: u32, max_h: u32) -> Result<Self> {
        Self::open_with(path, max_w, max_h, OutFormat::Rgba, false)
    }

    /// 出力形式と拡大の可否を指定して開く。
    pub fn open_with(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool) -> Result<Self> {
        Self::open_full(path, max_w, max_h, fmt, upscale, false)
    }

    /// ハードウェアデコード（設定の経路: CUDA・D3D12VA・Vulkan。`hw::path`）を試みて開く。使えない場合はソフトウェアで開く。
    pub fn open_hw(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool) -> Result<Self> {
        Self::open_full(path, max_w, max_h, fmt, upscale, true)
    }

    /// 映像トラック `stream`（ファイルの中のストリームの番号。None なら素材の映像トラック）を開く。処理は
    /// `source_fx::lookup_stream`（タイムラインに一緒に置いた別の映像トラック）。`try_hw` ならハードウェアデコードを試す
    pub fn open_stream(path: &Path, stream: Option<u32>, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, try_hw: bool) -> Result<Self> {
        let kinds = if try_hw { crate::hw::kinds_to_try() } else { Vec::new() };
        Self::open_inner(path, max_w, max_h, fmt, upscale, &kinds, crate::source_fx::lookup_stream(path, stream).as_ref())
    }

    /// 指定した GPU の経路を順に試して開く（設定によらない。使えなければソフトウェア）。使えるかの確かめ用
    pub fn open_kinds(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, kinds: &[crate::hw::HwKind]) -> Result<Self> {
        Self::open_inner(path, max_w, max_h, fmt, upscale, kinds, crate::source_fx::lookup(path).as_ref())
    }

    /// 映像の処理を指定して CPU で開く（登録した処理（`source_fx::lookup`）は使わない。None なら処理しない）。
    /// 確認画面で、決める前の処理を比べて見せるとき用
    pub fn open_fx(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, fx: Option<&lemonteavideo_core::SourceFx>) -> Result<Self> {
        Self::open_inner(path, max_w, max_h, fmt, upscale, &[], Some(fx.unwrap_or(&lemonteavideo_core::SourceFx::default())))
    }

    /// GPU で合成するとき用に開く: 色の変換は GPU で行うので YUV のまま読む。
    /// 素材が 4:4:4 なら `Yuv444p`、4:2:2 なら `Yuv422p`、透過付き（アルファを YUV では渡せない。アルファマットのあるプロキシも）なら
    /// `Rgba`、それ以外は `Yuv420p`。
    /// 縮小は表示用と同じバイキュービック。読んだ形式はフレームの `format` で分かる
    pub fn open_gpu(path: &Path, max_w: u32, max_h: u32, upscale: bool, try_hw: bool) -> Result<Self> {
        Self::open_gpu_ex(path, max_w, max_h, upscale, try_hw, false)
    }

    /// `open_gpu` の、`deep` なら 10 ビット以上の素材を 10 ビット（透過付きは RGBA 16 ビット）のまま読むもの
    pub fn open_gpu_ex(path: &Path, max_w: u32, max_h: u32, upscale: bool, try_hw: bool, deep: bool) -> Result<Self> {
        Self::open_gpu_stream(path, None, max_w, max_h, upscale, try_hw, deep)
    }

    /// `open_gpu_ex` の、映像トラック `stream`（None なら素材の映像トラック。`open_stream`）を開くもの
    pub fn open_gpu_stream(path: &Path, stream: Option<u32>, max_w: u32, max_h: u32, upscale: bool, try_hw: bool, deep: bool) -> Result<Self> {
        Self::open_gpu_shared(path, stream, max_w, max_h, upscale, try_hw, deep, None)
    }

    /// `open_gpu_stream` の、合成器の共有の画像の置き場 `sink` を渡すもの。タイルの素材（4:2:0）を CUDA で読むときは、
    /// タイルを CPU に移さずに `sink` の画像に組んで返す（`gpu_share`。フレームの `gpu` が `GpuFrame::Shared`）
    #[allow(clippy::too_many_arguments)]
    pub fn open_gpu_shared(path: &Path, stream: Option<u32>, max_w: u32, max_h: u32, upscale: bool, try_hw: bool, deep: bool, sink: Option<std::sync::Arc<dyn crate::gpu_share::SharedSink>>) -> Result<Self> {
        let fx = crate::source_fx::lookup_stream(path, stream);
        let (alpha, src444, src422, src_deep) = {
            init();
            let ictx = crate::open_input(path)?;
            let st = pick_video(&ictx, fx.as_ref().and_then(|f| f.video_stream)).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
            let pf = stream_pixel(&ictx, &st);
            let d = pf.descriptor();
            let yuv = |cw: u8, ch: u8| d.is_some_and(|d| d.nb_components() >= 3 && d.log2_chroma_w() == cw && d.log2_chroma_h() == ch);
            let src_deep = is_deep(pf);
            (d.is_some_and(|d| d.nb_components() == 4 || d.nb_components() == 2) || crate::matte::file_of(&ictx, path).is_some(), yuv(0, 0), yuv(1, 0), src_deep)
        };
        let fmt = if alpha {
            OutFormat::Rgba
        } else if src444 {
            OutFormat::Yuv444p
        } else if src422 {
            OutFormat::Yuv422p
        } else {
            OutFormat::Yuv420p
        };
        let kinds = if try_hw { crate::hw::kinds_to_try() } else { Vec::new() };
        // NVIDIA で読む 10 ビットの 4:2:0 は、8 ビットのタイムラインでも 10 ビットのまま合成に渡す（GPU の上で 8 ビットにすると
        // 端数を捨てるだけなので、少し暗く、緑に寄る。合成のあとで丸める）
        let keep = fmt == OutFormat::Yuv420p && kinds.first() == Some(&crate::hw::HwKind::Cuda);
        let fmt = fmt.with_depth(src_deep && (deep || keep));
        let share = sink.filter(|_| matches!(fmt, OutFormat::Yuv420p | OutFormat::Yuv420p10)).and_then(crate::gpu_share::Share::new);
        let prev = SHARE.with(|s| s.replace(share));
        let r = Self::open_inner(path, max_w, max_h, fmt, upscale, &kinds, fx.as_ref());
        SHARE.with(|s| s.replace(prev));
        let mut d = r?;
        d.fast_scale = true;
        Ok(d)
    }

    /// GPU のメモリの見込みの分を持たせる（このデコーダーを閉じるまで見込みに入れておく）
    pub fn set_lease(&mut self, l: crate::vram::Lease) {
        self.lease = Some(l);
    }

    /// ハードウェアデコードが有効か
    pub fn is_hw(&self) -> bool {
        match &self.tiles {
            Some(t) => t.hw_kinds().iter().all(|k| k.is_some()),
            None => self.hw.is_some(),
        }
    }

    /// GPU で読んでいる数と、全部の数（タイルの素材ならタイルの数、ほかは 1）
    pub fn gpu_tiles(&self) -> (usize, usize) {
        match &self.tiles {
            Some(t) => {
                let k = t.hw_kinds();
                (k.iter().flatten().count(), k.len())
            }
            None => (usize::from(self.hw.is_some()), 1),
        }
    }

    /// 使っている GPU の経路（CPU なら None）
    pub fn hw_kind(&self) -> Option<crate::hw::HwKind> {
        match &self.tiles {
            Some(t) => t.hw_kinds()[0],
            None => self.hw.as_ref().map(|h| h.kind()),
        }
    }

    /// 使っている経路と GPU の表示（「D3D12VA (NVIDIA GeForce RTX 5090)」。CPU なら「CPU」）
    pub fn hw_label(&self) -> String {
        if let Some(t) = &self.tiles {
            return tf!("{} × {} 本 ({})", t.labels[0], t.labels.len(), t.layout.label());
        }
        match &self.hw {
            Some(h) => match h.gpu_name() {
                Some(n) => format!("{} ({n})", h.kind().label()),
                None => tf!("{} (GPU の名前は不明)", h.kind().label()),
            },
            None => "CPU".to_string(),
        }
    }

    fn open_full(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, try_hw: bool) -> Result<Self> {
        let kinds = if try_hw { crate::hw::kinds_to_try() } else { Vec::new() };
        Self::open_inner(path, max_w, max_h, fmt, upscale, &kinds, crate::source_fx::lookup(path).as_ref())
    }

    fn open_inner(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, kinds: &[crate::hw::HwKind], fx: Option<&lemonteavideo_core::SourceFx>) -> Result<Self> {
        // タイルの素材（映像トラックを選んでいないとき）は、タイルを 1 枚につないで読む
        if let Some(layout) = crate::tiles::for_open(path, fx) {
            return Self::open_tiled(path, layout, max_w, max_h, fmt, upscale, kinds, None);
        }
        // 1 本の HEVC の中のタイル（NVDEC の上限を超える 16K など）は、読みながらタイルに戻して別々に読む
        if let Some(layout) = crate::tiles::hevc_for_open(path, fx) {
            return Self::open_tiled(path, layout, max_w, max_h, fmt, upscale, kinds, None);
        }
        // 共有の経路で開いているとき、大きい 1 本の素材（8K など）は 1 枚のタイルとして読み、絵を GPU の上のまま渡す。
        // CUDA で読めなければ、ふつうに開く
        if !upscale && kinds.contains(&crate::hw::HwKind::Cuda) && SHARE.with(|s| s.borrow().is_some()) {
            if let Some(layout) = crate::tiles::whole(path, fx, (max_w, max_h)) {
                if let Ok(d) = Self::open_tiled(path, layout, max_w, max_h, fmt, upscale, &[crate::hw::HwKind::Cuda], None) {
                    if d.tiles.as_ref().is_some_and(|t| t.share.is_some()) {
                        return Ok(d);
                    }
                }
            }
        }
        let mut d = Self::open_single(path, max_w, max_h, fmt, Fit::Inside(upscale), kinds, fx, None)?;
        // アルファマットのあるプロキシ: RGBA で読むなら、マットも同じ大きさで開いて重ねる（どちらも GPU でデコードできる）
        if let Some(matte) = crate::matte::file_of(&d.ictx, path) {
            d.has_alpha = true;
            if fmt.is_rgba() {
                let fx = lemonteavideo_core::SourceFx::default();
                let (w, h) = d.out_size();
                let mut m = Self::open_single(&matte, w, h, OutFormat::Yuv420p, Fit::Exact, kinds, Some(&fx), None)?;
                m.fast_scale = true;
                d.matte = Some(crate::matte::Matte::new(m));
            }
        }
        Ok(d)
    }

    /// 映像トラック 1 本を開く（タイルとしては読まない）。`extract` = 1 本の HEVC の中のタイルの番号（そのタイルだけを読む）
    #[allow(clippy::too_many_arguments)]
    fn open_single(path: &Path, max_w: u32, max_h: u32, fmt: OutFormat, fit: Fit, kinds: &[crate::hw::HwKind], fx: Option<&lemonteavideo_core::SourceFx>, extract: Option<usize>) -> Result<Self> {
        init();
        let ictx = crate::open_input(path)?;
        // 映像トラック: 素材に選んだもの（`SourceFx::video_stream`）か、いちばん良いもの
        let st = pick_video(&ictx, fx.and_then(|f| f.video_stream)).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
        let idx = st.index();
        let tb = st.time_base();
        let tbf = tb.numerator() as f64 / tb.denominator() as f64;
        // 時刻の原点はコンテナ全体の開始時刻（映像ストリーム自身の開始ではない）。
        // RTSP 録画などは映像が音声より遅れて始まる（start_time=2.099 など）ため、
        // 映像側の開始を 0 とみなすと音声と 2 秒ずれる。
        let start_offset = crate::container_origin(&ictx);
        let tmap = crate::timemap::for_input(&ictx);
        let rate = st.avg_frame_rate();
        let real = crate::probe::frame_rate_of(&st).unwrap_or(lemonteavideo_core::Rational::integer(30));
        // 平均の書かれていない入れ物 (WMV) では、`real` から
        let fps = crate::rational(rate).map_or(Some(real.as_f64()).filter(|f| (1.0..=480.0).contains(f)).unwrap_or(30.0), |r| r.as_f64());
        let params = st.parameters();
        // 1 本の HEVC の中のタイル: extradata（hvcC）をタイルのものにして、タイルの大きさで開く
        let extract = match extract {
            Some(k) => {
                // SAFETY: codecpar は入力が開いている間だけ読む
                let ed = unsafe {
                    let cp = &*params.as_ptr();
                    if cp.extradata.is_null() { Vec::new() } else { std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec() }
                };
                Some((Box::new(crate::hevc_tiles::TileExtract::new(&ed, k)?), k))
            }
            None => None,
        };
        let (w, h) = match &extract {
            Some((x, _)) => (x.rect.width, x.rect.height),
            None => unsafe { ((*params.as_ptr()).width as u32, (*params.as_ptr()).height as u32) },
        };
        // タイルに分けた写真（iPhone の HEIC など）は、1 枚に組んでから渡す
        let grid = crate::still::grid_of(&ictx).filter(|_| crate::probe::is_image(ictx.format().name(), path));
        let (w, h) = grid.as_ref().map_or((w, h), |g| g.size());
        let grid = grid.map(|g| crate::still::decode_grid(&mut crate::open_input(path)?, &g)).transpose()?;
        // 素材の映像の処理: 出す大きさ（画素の縦横比を正方形に）・フレームレートと、解除・クロップのフィルタ
        let fx = fx.filter(|f| !f.is_identity()).cloned();
        let turn = fx.as_ref().map(|f| f.turn).unwrap_or_default();
        // 4:2:2 の絵は、横に倒すと渡せる形式がない（色差が縦だけ半分になる）ので、4:4:4 で読む
        let fmt = if turn.sideways() && fmt.chroma_div() == (2, 1) { OutFormat::Yuv444p.with_depth(fmt.is_deep()) } else { fmt };
        let rate_raw = ff::Rational::new(real.num() as i32, real.den() as i32);
        let shape = lemonteavideo_core::source::StreamShape {
            width: w,
            height: h,
            frame_rate: real,
        };
        let file_scan = unsafe {
            match (*params.as_ptr()).field_order as i32 {
                2 | 4 => Some(lemonteavideo_core::Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Tff))),
                3 | 5 => Some(lemonteavideo_core::Scan::Interlaced(Some(lemonteavideo_core::FieldOrder::Bff))),
                _ => None,
            }
        };
        let mut chain = fx.as_ref().and_then(|f| crate::source_fx::lavfi_chain(f, shape, file_scan));
        // 高品質を QTGMC で読む（この PC に VapourSynth と QTGMC があるとき。解除のあとのクロップもスクリプトで）
        // 選んだ映像トラックを読み、時刻はほかの経路と同じ原点（コンテナの開始）にする。時刻の飛びを詰めるファイル（`tmap`）は
        // QTGMC では詰められないので bwdif で読む
        let vs = fx.as_ref().filter(|_| tmap.is_none()).and_then(|f| {
            let c = f.crop_in(shape);
            let crop = (f.crop.is_some() && !c.is_full(f.pre_crop(shape).width, f.pre_crop(shape).height)).then_some((c.x, c.y, c.width, c.height));
            let fps = f.output(shape).frame_rate.as_f64();
            let (origin, frames) = crate::vapoursynth::timing(&ictx, &st, fps);
            crate::vapoursynth::source_for(path, idx, stream_pixel(&ictx, &st), f, crate::source_fx::field_order(f, file_scan), crop, fps, origin, frames)
        });
        if vs.is_some() {
            chain = None;
        }
        let (w, h, fps) = match &fx {
            Some(f) => {
                let o = f.output(shape);
                (o.width, o.height, o.frame_rate.as_f64())
            }
            None => (w, h, fps),
        };
        // フィルタを掛けるときは CPU でデコードする（フィルタは CPU のフレームに掛ける）。QTGMC で読むときは
        // このデコーダーを使わないので、GPU のデコーダーも付けない（付けると vspipe の失敗が GPU の失敗とされていた）
        let kinds = if chain.is_some() || vs.is_some() || grid.is_some() { &[][..] } else { kinds };
        let (out_w, out_h) = match fit {
            Fit::Inside(up) => fit_ex(w, h, max_w, max_h, up),
            Fit::Exact => (max_w, max_h),
        };
        // 絵の向き: 元の向きのまま読んで縮め、渡すときに回す（`turn`）
        let (out_w, out_h) = turn.size((out_w, out_h));
        // 透過付きの映像（ProRes 4444 / VP9 アルファなど）を RGBA で読むときは、アルファを保てない
        // ハードウェアデコードを使わない
        // （32K の HEVC は、FFmpeg が絵の形を読めないので、SPS から調べたもの）
        let pixel = stream_pixel(&ictx, &st);
        // SAFETY: codecpar の色の印を読むだけ
        let own = Matrix::of(unsafe { crate::probe::color_space_of(params.as_ptr()).unwrap_or_else(|| crate::codecs::untagged((*params.as_ptr()).width.max(0) as u32, (*params.as_ptr()).height.max(0) as u32)) });
        let has_alpha = pixel.descriptor().is_some_and(|d| d.nb_components() == 4 || d.nb_components() == 2);
        // 素材の形式: 4:4:4（I444 など。CUDA なら GPU 上でも 4:4:4 のまま扱う）・4:2:0 の 8〜10 ビット（D3D12VA・Vulkan で扱える）
        let src = unsafe {
            let d = ff::ffi::av_pix_fmt_desc_get(pixel.into());
            if d.is_null() {
                crate::hw::SrcInfo { yuv444: false, yuv420: false }
            } else {
                let d = &*d;
                let yuv = d.nb_components >= 3 && (d.flags & ff::ffi::AV_PIX_FMT_FLAG_RGB as u64) == 0;
                crate::hw::SrcInfo { yuv444: yuv && d.log2_chroma_w == 0 && d.log2_chroma_h == 0, yuv420: yuv && d.log2_chroma_w == 1 && d.log2_chroma_h == 1 && d.comp[0].depth <= 10 }
            }
        };
        // SAFETY: codecpar のコーデックと形式を読むだけ
        let stream_kind = unsafe {
            let p = &*params.as_ptr();
            crate::hw::StreamKind { codec: p.codec_id as i32, format: ff::ffi::AVPixelFormat::from(pixel) as i32, large: w > 4096 || h > 4096 }
        };
        let mut ctx = ff::codec::context::Context::from_parameters(params)?;
        if let Some((x, _)) = &extract {
            // SAFETY: 開く前のコーデックの文脈の extradata と大きさを置き換える（extradata は av_malloc で取り、文脈が解放する）
            unsafe {
                let c = &mut *ctx.as_mut_ptr();
                if !c.extradata.is_null() {
                    ff::ffi::av_free(c.extradata as *mut _);
                }
                c.extradata = ff::ffi::av_mallocz(x.hvcc.len() + ff::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
                if c.extradata.is_null() {
                    return Err(MediaError::Other(tr!("メモリが足りません").into()));
                }
                std::ptr::copy_nonoverlapping(x.hvcc.as_ptr(), c.extradata, x.hvcc.len());
                c.extradata_size = x.hvcc.len() as i32;
                c.width = w as i32;
                c.height = h as i32;
                c.coded_width = 0;
                c.coded_height = 0;
            }
        }
        // 透過付きを RGBA で読むときはハードウェアデコードを使わない。経路は順に試し、最初に付けられたものを使う
        // 対応していないと分かった形式は、その経路を飛ばす（`hw::mark_unsupported`）
        let hw = if has_alpha && fmt.is_rgba() {
            None
        } else {
            let mut got = None;
            for &k in kinds.iter().filter(|&&k| !crate::hw::is_unsupported(k, stream_kind)) {
                match crate::hw::HwPipe::attach(k, &mut ctx, out_w, out_h, fmt, src) {
                    Ok(h) => got = Some(h),
                    Err(crate::hw::NoHw::Unfit) => continue,
                    Err(crate::hw::NoHw::Full) => eprintln!("GPU のメモリーが足りないので、CPU で読みます ({})", path.display()),
                }
                break;
            }
            got
        };
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_DECODE").is_some() {
            eprintln!("デコード: {} {}x{} → {out_w}x{out_h} {fmt:?} (開いている GPU のデコーダー {} 個)", hw.as_ref().map(|h| h.kind().label()).unwrap_or("CPU"), w, h, crate::hw::live_count());
        }
        if hw.is_none() {
            // スレッドの数（`cpu::decode_threads`。既定は FFmpeg の自動、環境変数で変えて測れる）
            ctx.set_threading(ff::threading::Config { kind: ff::threading::Type::Frame, count: crate::cpu::decode_threads() });
        }
        // CPU デコードのフレームスレッドは開いたときに作られる。呼び出し元のスレッドと同じコアの集合に載せる（`cpu`。載せ分けをするときだけ）
        let dec = if hw.is_none() { crate::cpu::with_new_threads_placed(|| ctx.decoder().video())? } else { ctx.decoder().open_as(hw.as_ref().map(|h| h.codec()))?.video()? };
        let (w, h) = if fx.is_some() || grid.is_some() { (w, h) } else { (dec.width(), dec.height()) };
        // SAFETY: 開いているストリームの codecpar を読むだけ
        let stream_full = ictx.stream(idx).is_some_and(|s| unsafe { (*s.parameters().as_ptr()).color_range == ff::ffi::AVColorRange::AVCOL_RANGE_JPEG });
        // YUV の静止画（JPEG・WebP など。PNG など RGB のものは行列を使わない）
        let photo = ictx
            .stream(idx)
            .filter(|s| crate::probe::is_image(ictx.format().name(), path) && !is_rgb(stream_pixel(&ictx, s)))
            // SAFETY: 開いているストリームの codecpar を読むだけ
            .map(|s| Matrix::of_photo(unsafe { (*s.parameters().as_ptr()).color_space as i32 }));
        Ok(VideoDecoder {
            kinds_left: hw.as_ref().and_then(|h| kinds.iter().position(|k| *k == h.kind())).map_or(Vec::new(), |i| kinds[i + 1..].to_vec()),
            hw,
            has_alpha,
            stream_kind,
            hw_unsupported: false,
            stream_full,
            tb_raw: tb,
            ictx,
            idx,
            dec,
            scaler: None,
            out_w,
            out_h,
            tb: tbf,
            start_offset,
            skip_until: None,
            seek_req: None,
            seek_back: 0.0,
            seek_from_start: false,
            tmap,
            frame_dur: 1.0 / fps,
            eof_sent: false,
            overlap: overlap_enabled(),
            running: false,
            overlapped: 0,
            fed_error: None,
            unsent: None,
            frame: ff::frame::Video::empty(),
            held: None,
            after: None,
            seen_t: None,
            raw_pts: None,
            grid,
            grid_done: false,
            rgba: ff::frame::Video::empty(),
            matrix: photo.unwrap_or_default(),
            photo,
            own,
            fmt,
            fast_scale: fmt.is_rgba(),
            reopen: (path.to_path_buf(), max_w, max_h, fit),
            place_threads: true,
            last_t: None,
            used: false,
            reopens: 0,
            hw_frames: 0,
            fx,
            chain,
            pipe: None,
            vs,
            raw: ff::frame::Video::empty(),
            pipe_done: false,
            rate_raw,
            tiles: None,
            matte: None,
            extract,
            xbuf: Vec::new(),
            extract_warned: false,
            lease: None,
            gpu_out: false,
            width: w,
            height: h,
            fps,
            turn,
        })
    }

    /// タイルの素材の一部（`rect`: 全体の中の x, y, 幅, 高さ。タイルの境目にそろった範囲）だけを、縮めずに読む。`sink` の GPU で
    /// デコードして、その GPU の上で組んだ画像（`GpuFrame::Shared`、範囲の大きさ）で返す。複数 GPU の書き出しで、GPU ごとに担当の
    /// 帯のタイルだけをその GPU で読むとき（資料 6.8）。共有の経路で組めなければエラー（`with_gpu_tiles` で数を決めたときは、
    /// 残りのタイルを CPU で読んで GPU へ送る）
    pub fn open_gpu_region(path: &Path, rect: (u32, u32, u32, u32), deep: bool, sink: std::sync::Arc<dyn crate::gpu_share::SharedSink>) -> Result<Self> {
        init();
        let layout = crate::tiles::source_layout(path).ok_or_else(|| MediaError::Other(tr!("タイルの素材ではありません").into()))?;
        let (sub, orig) = layout.region(rect).ok_or_else(|| MediaError::Other(tf!("範囲 {}x{}+{}+{} がタイルの境目にそろっていません", rect.2, rect.3, rect.0, rect.1)))?;
        let src_deep = {
            let ictx = crate::open_input(path)?;
            let st = pick_video(&ictx, Some(sub.first().stream_index)).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
            is_deep(stream_pixel(&ictx, &st))
        };
        if deep && !src_deep {
            // 8 ビットの素材を 10 ビットで書き出すときは、組んだ画像をそのまま渡せない（合成して 10 ビットにする）
            return Err(MediaError::Other(tr!("8 ビットの素材なので、10 ビットの書き出しでは帯ごとに読みません").into()));
        }
        let fmt = OutFormat::Yuv420p.with_depth(deep);
        let share = crate::gpu_share::Share::new(sink).ok_or_else(|| MediaError::Other(tr!("この GPU では CUDA と共有できません").into()))?;
        let prev = SHARE.with(|s| s.replace(Some(share)));
        let r = Self::open_tiled(path, sub, rect.2, rect.3, fmt, false, &[crate::hw::HwKind::Cuda], Some(&orig));
        SHARE.with(|s| s.replace(prev));
        let mut d = r?;
        d.fast_scale = true;
        if d.tiles.as_ref().is_none_or(|t| t.share.is_none()) {
            return Err(MediaError::Other(tr!("タイルを GPU の上で組めません (CUDA でデコードできないタイルがあります)").into()));
        }
        Ok(d)
    }

    /// タイルの素材を 1 枚として開く: タイルごとに、全体を `max_w` x `max_h` に収めたときの大きさで開く。
    /// タイル `i` は `tiles::gpu_for_tile` の GPU で読む（指定がなければ既定の GPU。NVDEC が 2 基ならドライバーが振り分ける）。
    /// `orig`: 一部のタイルだけを開くとき（`open_gpu_region`）の、それぞれの元の並びの中の番号（1 本の HEVC からの切り出しに使う）
    #[allow(clippy::too_many_arguments)]
    fn open_tiled(path: &Path, layout: crate::tiles::TileLayout, max_w: u32, max_h: u32, fmt: OutFormat, upscale: bool, kinds: &[crate::hw::HwKind], orig: Option<&[usize]>) -> Result<Self> {
        let (out_w, out_h) = fit_ex(layout.width, layout.height, max_w, max_h, upscale);
        let sizes = layout.tile_out_sizes(out_w, out_h);
        // GPU で読むタイルの数（GPU のメモリが全部のタイルには足りないとき。`with_gpu_tiles`）。残りは CPU で読む
        let limit = GPU_TILES.get();
        // 共有の経路（`gpu_share`）: CUDA で読み、共有する GPU の primary context でデコードする（別の GPU に振ったタイルは今までの経路）
        let share = SHARE.with(|s| s.borrow().clone()).filter(|_| kinds.contains(&crate::hw::HwKind::Cuda));
        let mut decs = Vec::with_capacity(layout.tiles.len());
        let mut shared_tiles = 0;
        for (i, (t, &(tw, th))) in layout.tiles.iter().zip(&sizes).enumerate() {
            let fx = lemonteavideo_core::SourceFx { video_stream: Some(t.stream_index), ..Default::default() };
            let oi = orig.map_or(i, |o| o[i]);
            let ex = layout.extract.then_some(oi);
            // 一部だけを開くときは、共有する GPU で読む（`LEMONTEAVIDEO_TILE_GPUS` は使わない）
            let gpu = if orig.is_some() { None } else { crate::tiles::gpu_for_tile(oi) };
            let on_gpu = limit.is_none_or(|n| i < n);
            let kinds: &[crate::hw::HwKind] = if on_gpu { kinds } else { &[] };
            // 共有の経路は CUDA だけで試す（装置の番号は CUDA のもの。DirectX 12・Vulkan の並びとは違うので、渡すと別の GPU になる）
            let shared = match share.as_ref().filter(|s| on_gpu && gpu.is_none_or(|g| g as i32 == s.device)) {
                Some(s) => {
                    let cuda = [crate::hw::HwKind::Cuda];
                    let mut d = crate::hw::with_device(Some(s.device as u32), || crate::hw::with_primary_context(|| Self::open_single(path, tw, th, fmt, Fit::Exact, &cuda, Some(&fx), ex)))?;
                    d.gpu_out = d.hw_kind() == Some(crate::hw::HwKind::Cuda);
                    d.gpu_out.then_some(d)
                }
                None => None,
            };
            let d = match shared {
                Some(d) => d,
                None => crate::hw::with_device(gpu, || Self::open_single(path, tw, th, fmt, Fit::Exact, kinds, Some(&fx), ex))?,
            };
            shared_tiles += usize::from(d.gpu_out);
            decs.push(d);
        }
        // 共有の経路で読めるタイルがあれば GPU の上で組む（ほかの経路で読んだタイルはそこへ送る）。1 枚もなければ CPU でつなぐ。
        // ただし GPU で読む数を決めて開いたときは、1 枚もなくても GPU の上で組む（CPU でつないで送り直すより速い）
        let share = share.filter(|_| shared_tiles > 0 || limit.is_some());
        // 入れ物: ファイルは開くが読まない（CPU のデコーダー。大きさ・フレームレートを全体のものにする）
        let mut shell = Self::open_single(path, 64, 64, fmt, Fit::Inside(false), &[], None, None)?;
        let (jw, jh) = crate::tiles::TileLayout::joined_size(&sizes, &layout);
        shell.out_w = jw;
        shell.out_h = jh;
        shell.width = layout.width;
        shell.height = layout.height;
        // 1 本の HEVC の中のタイルで、入れ物にフレームレートがなく FFmpeg も絵を読めない（32K など）と、時刻の目盛り（1/1000）が
        // フレームレートになる。パケットの時刻から見積もった値にそろえる（フレームの長さを使う先読み・時刻の合わせ方のため）
        if layout.extract && !(1.0..=240.0).contains(&decs[0].fps) {
            if let Some(r) = crate::tiles::rate_from_packets(path, layout.first().stream_index as usize) {
                for d in &mut decs {
                    d.fps = r.as_f64();
                    d.frame_dur = 1.0 / r.as_f64();
                }
            }
        }
        shell.fps = decs[0].fps;
        shell.frame_dur = decs[0].frame_dur;
        shell.fast_scale = decs[0].fast_scale;
        if std::env::var_os("LEMONTEAVIDEO_DEBUG_DECODE").is_some() {
            eprintln!("タイル: {} → {jw}x{jh}、{}", layout.label(), decs.iter().map(|d| d.hw_label()).collect::<Vec<_>>().join(" / "));
        }
        let mut set = crate::tiles::TileSet::new(layout, decs);
        set.share = share;
        set.host_ok = limit.is_some();
        shell.tiles = Some(Box::new(set));
        Ok(shell)
    }

    /// タイルの素材（16K・32K など）の小さい絵を、時刻 `times`（秒）の分だけ作る（サムネイル用）。`times` と同じ順・同じ数で返す
    /// （読めなかった時刻は None、終わりを少し越えた時刻は最後のフレーム）。タイルの素材でなければ None。
    ///
    /// 1 枚として開くと全部のタイルのデコーダーを同時に開くことになり（32K で 18〜27 GB）、プレビューと GPU のメモリを取り合って
    /// 両方が CPU に落ちる。ここではタイルを 1 枚ずつ開いて全部の時刻を読み、最後につなぐ（使うのはタイル 1 枚分）。
    /// プロセスの中で同時に 1 つだけ動く。GPU のメモリの空きがタイル 1 枚分もないとき、そのタイルは CPU で読む
    pub fn tiled_stills(path: &Path, max_w: u32, max_h: u32, matrix: Matrix, times: &[f64]) -> Option<Vec<Option<RgbaFrame>>> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let fx = crate::source_fx::lookup(path);
        let layout = crate::tiles::for_open(path, fx.as_ref()).or_else(|| crate::tiles::hevc_for_open(path, fx.as_ref()))?;
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let (out_w, out_h) = fit_ex(layout.width, layout.height, max_w, max_h, false);
        let sizes = layout.tile_out_sizes(out_w, out_h);
        // 前から順に読む（近ければシークしないで済む）
        let mut order: Vec<usize> = (0..times.len()).collect();
        order.sort_by(|a, b| times[*a].total_cmp(&times[*b]));
        let mut got: Vec<Vec<RgbaFrame>> = times.iter().map(|_| Vec::with_capacity(layout.tiles.len())).collect();
        let mut rate = None;
        for (i, (t, &(tw, th))) in layout.tiles.iter().zip(&sizes).enumerate() {
            let need = crate::vram::decoder_bytes(t.width, t.height) + (1 << 30);
            let kinds = if crate::vram::query(None).is_some_and(|v| v.free() >= need) { crate::hw::kinds_to_try() } else { Vec::new() };
            let one = lemonteavideo_core::SourceFx { video_stream: Some(t.stream_index), ..Default::default() };
            let Ok(mut d) = Self::open_single(path, tw, th, OutFormat::Rgba, Fit::Exact, &kinds, Some(&one), layout.extract.then_some(i)) else { return Some(times.iter().map(|_| None).collect()) };
            d.set_matrix(matrix);
            // フレームレートの分からない 32K の HEVC（`open_tiled` と同じ）
            if layout.extract && !(1.0..=240.0).contains(&d.fps) {
                if let Some(r) = *rate.get_or_insert_with(|| crate::tiles::rate_from_packets(path, t.stream_index as usize)) {
                    d.fps = r.as_f64();
                    d.frame_dur = 1.0 / r.as_f64();
                }
            }
            let mut last: Option<RgbaFrame> = None;
            for &k in &order {
                let f = d.still_at(times[k].max(0.0), last.take());
                // 前のタイルまでそろっているときだけ足す（どれかのタイルで読めなければ、その時刻は作らない）
                if let Some(f) = f {
                    if got[k].len() == i {
                        got[k].push(RgbaFrame { pts_secs: f.pts_secs, width: f.width, height: f.height, format: f.format, data: f.data.clone(), gpu: None });
                    }
                    last = Some(f);
                }
            }
        }
        Some(
            got.into_iter()
                .map(|f| {
                    let pts = f.first()?.pts_secs;
                    (f.len() == layout.tiles.len()).then(|| crate::tiles::stitch(&layout, f, pts).ok()).flatten()
                })
                .collect(),
        )
    }

    /// 時刻 `t` のフレーム。`last` = 最後に読んだフレーム（少し先ならシークせずに読み進める）。終わりを少し（1 秒まで）越えていたら最後のフレーム
    fn still_at(&mut self, t: f64, last: Option<RgbaFrame>) -> Option<RgbaFrame> {
        let half = self.frame_dur * 0.5;
        let mut last = last.filter(|f| t >= f.pts_secs - half && t - f.pts_secs < 1.0);
        if last.as_ref().is_some_and(|f| t < f.pts_secs + half) {
            return last;
        }
        if last.is_none() {
            self.seek(t).ok()?;
        }
        while let Ok(Some(f)) = self.next_frame() {
            let hit = f.pts_secs + half >= t;
            last = Some(f);
            if hit {
                return last;
            }
        }
        if last.is_none() && t > 0.0 {
            self.seek((t - 1.0).max(0.0)).ok()?;
            while let Ok(Some(f)) = self.next_frame() {
                last = Some(f);
            }
        }
        last
    }

    /// 1 フレームの長さ（秒）
    pub(crate) fn frame_dur(&self) -> f64 {
        self.frame_dur
    }

    /// キーフレームの時刻 (`cut::keyframes`) をそのままシークの目標に使えるファイル。時刻を詰めて読むもの・シークのたびに開き直すもの・
    /// ほかのプログラムで読むもの（QTGMC）は None
    pub(crate) fn key_file(&self) -> Option<std::path::PathBuf> {
        let p = &self.reopen.0;
        (self.tmap.is_none() && self.vs.is_none() && !crate::fragile::is_fragile(p) && !crate::fragile::unseekable(p)).then(|| p.clone())
    }

    /// タイルの素材を 1 枚として読んでいるなら、その並び
    pub fn tile_layout(&self) -> Option<&crate::tiles::TileLayout> {
        self.tiles.as_ref().map(|t| &t.layout)
    }

    /// RGBA で読むときの変換行列を指定する（最初のフレームを読む前に呼ぶ。既定は BT.709）
    /// 静止画では、絵の行列のまま（`photo`）
    pub fn use_own_matrix(&mut self) {
        self.set_matrix(self.own);
    }

    pub fn set_matrix(&mut self, m: Matrix) {
        let m = self.photo.unwrap_or(m);
        if let Some(t) = self.tiles.as_mut() {
            for d in &mut t.decs {
                d.set_matrix(m);
            }
        }
        self.matrix = m;
        if let Some(hw) = self.hw.as_mut() {
            hw.matrix = m;
        }
        self.scaler = None;
    }

    pub fn output_size(&self) -> (u32, u32) {
        self.turn.size((self.out_w, self.out_h))
    }

    /// `secs` に移動する。次の `next_frame` は `secs` を含むフレームから返す。
    /// 素材に透過があるか（YUV で読むと透過は消える）
    /// 渡すフレームの形式（向きを直すときは、頼んだものと違うことがある）
    pub fn out_format(&self) -> OutFormat {
        self.fmt
    }

    pub fn has_alpha(&self) -> bool {
        self.has_alpha
    }

    /// 出力の大きさ
    pub fn out_size(&self) -> (u32, u32) {
        self.output_size()
    }

    pub fn seek(&mut self, secs: f64) -> Result<()> {
        if let Some(t) = self.tiles.as_mut() {
            return t.seek(secs.max(0.0));
        }
        // 壊れやすい .ts は、シークのたびにファイルとデコーダーを開き直す（激しいシークでデコーダーの状態が崩れ、
        // 映像が出なくなることがある。`fragile`）。GPU でデコードしていたら同じ方式で
        if self.used && (crate::fragile::is_fragile(&self.reopen.0) || crate::fragile::unseekable(&self.reopen.0)) {
            let (path, w, h, fit) = self.reopen.clone();
            let kinds: Vec<crate::hw::HwKind> = self.hw_kind().into_iter().collect();
            let mut d = self.reopen_with(&path, w, h, fit, &kinds, self.fx.as_ref())?;
            d.matrix = self.matrix;
            if let Some(hw) = d.hw.as_mut() {
                hw.matrix = self.matrix;
            }
            d.fast_scale = self.fast_scale;
            d.hw_frames = self.hw_frames;
            d.reopens = self.reopens + 1;
            // 同じ経路で開き直したので、GPU のメモリの見込みの分も引き継ぐ
            d.lease = self.lease.take();
            *self = d;
        }
        self.seek_at(secs.max(0.0), 0.0)?;
        if let Some(m) = self.matte.as_mut() {
            m.seek(secs.max(0.0))?;
        }
        Ok(())
    }

    /// `secs` の手前のキーフレームへ飛び、そのコマから返す（`secs` までデコードしない）。再生に追いつけないときに
    pub fn seek_near(&mut self, secs: f64) -> Result<()> {
        self.seek(secs)?;
        if self.tiles.is_none() && self.vs.is_none() {
            (self.skip_until, self.seek_req) = (None, None);
        }
        Ok(())
    }

    /// 目標 `secs` の `back` 秒手前にシークする（手前が素材の頭より前なら頭から）
    fn seek_at(&mut self, secs: f64, back: f64) -> Result<()> {
        if let Some(vs) = self.vs.as_mut() {
            vs.seek(secs);
            self.seek_req = None;
            self.skip_until = Some(secs.max(0.0));
            return Ok(());
        }
        // シークできない形式は、開き直したばかり（`seek`）なので頭から読み進める
        self.seek_from_start = if crate::fragile::unseekable(&self.reopen.0) { true } else { seek_input(&mut self.ictx, secs - back, self.start_offset, back > 0.0, self.tmap.as_deref())? };
        self.seek_req = Some(secs);
        self.seek_back = back;
        self.dec.flush();
        self.eof_sent = false;
        (self.held, self.after, self.seen_t, self.raw_pts) = (None, None, None, None);
        (self.running, self.fed_error, self.unsent) = (false, None, None);
        self.grid_done = false;
        // フィルタの中に残ったフレームを捨てる（次のフレームで作り直す）
        self.pipe = None;
        self.place_threads |= self.chain.is_some();
        self.pipe_done = false;
        self.skip_until = Some(secs.max(0.0));
        Ok(())
    }

    /// 次のフレームを返す。終端なら None。
    /// GPU でのデコード・縮小に失敗したら、その素材を CPU（ソフトウェアデコード）で開き直して続きから読む
    pub fn next_frame(&mut self) -> Result<Option<RgbaFrame>> {
        if let Some(t) = self.tiles.as_mut() {
            let f = t.next_frame()?;
            // GPU でデコードしたタイルの数
            if f.is_some() {
                self.hw_frames += t.hw_kinds().iter().filter(|k| k.is_some()).count() as u64;
            }
            return Ok(f);
        }
        self.used = true;
        // フィルタのグラフのスレッドは作ったとき、その中の縮小・変換のスレッドは最初のフレームで作られるので、1 枚目を読む前後で比べる
        let f = if std::mem::take(&mut self.place_threads) { crate::cpu::with_new_threads_placed(|| self.next_frame_or_reopen())? } else { self.next_frame_or_reopen()? };
        let Some(mut f) = f else { return Ok(None) };
        if let Some(m) = self.matte.as_mut() {
            m.apply(&mut f)?;
        }
        Ok(Some(f))
    }

    /// 開き直す（1 本の HEVC の中のタイルなら同じタイルを）
    fn reopen_with(&self, path: &Path, w: u32, h: u32, fit: Fit, kinds: &[crate::hw::HwKind], fx: Option<&lemonteavideo_core::SourceFx>) -> Result<Self> {
        match &self.extract {
            Some((_, k)) => Self::open_single(path, w, h, self.fmt, fit, kinds, fx, Some(*k)),
            None => match fit {
                Fit::Inside(up) => Self::open_inner(path, w, h, self.fmt, up, kinds, fx),
                Fit::Exact => Self::open_single(path, w, h, self.fmt, fit, kinds, fx, None),
            },
        }
    }

    fn next_frame_or_reopen(&mut self) -> Result<Option<RgbaFrame>> {
        match self.next_frame_inner() {
            // QTGMC で 1 フレームも読めなかった（この素材の形式を扱えない・プラグインの不具合など）: このあとは bwdif で読む。
            // 途中まで読めてからの失敗は、途中で絵が変わらないようにエラーのまま
            Err(e) if self.vs.is_some() && self.last_t.is_none() => {
                eprintln!("QTGMC で読めないので、bwdif で読みます ({}): {e}", self.reopen.0.display());
                crate::vapoursynth::give_up(&self.reopen.0);
                let at = self.skip_until.unwrap_or(0.0);
                let (path, w, h, fit) = self.reopen.clone();
                let mut d = self.reopen_with(&path, w, h, fit, &[], self.fx.as_ref())?;
                d.set_matrix(self.matrix);
                d.fast_scale = self.fast_scale;
                d.seek(at)?;
                *self = d;
                self.next_frame_inner()
            }
            // QTGMC（vspipe）の失敗は GPU の失敗ではない（GPU の経路を止めない）。ファイルを読めなくなったとき（外付けのドライブ・
            // ネットワークが切れたなど）も同じ: 開き直しても読めず、GPU の失敗と数えると、ほかの素材まで CPU で読むようになる
            Err(e) if self.hw.is_some() && self.vs.is_none() && crate::read_error(&self.ictx).is_none() => {
                let k = self.hw_kind().unwrap();
                let kind = k.label();
                // AV1 の GPU 用のデコーダー（FFmpeg の av1）はソフトウェアに切り替えられず、GPU が対応していないと最初からエラーになる
                let av1 = self.dec.id() == ff::codec::Id::AV1 && self.hw_frames == 0;
                // Vulkan がこの形式に対応していないだけなら、次の経路（Radeon の自動では DirectX 12）を試す。ほかは CPU で
                let next = if (self.hw_unsupported || av1) && k == crate::hw::HwKind::Vulkan { std::mem::take(&mut self.kinds_left) } else { Vec::new() };
                eprintln!("{kind} でのデコードに失敗したので、{} で開き直します ({}): {e}", next.first().map_or("CPU", |n| n.label()), self.reopen.0.display());
                if self.hw_unsupported || av1 {
                    // 経路がこの形式に対応していないだけ: 経路は止めず、この形式だけ以後は CPU で読む。
                    // ほかにも GPU のデコーダーを開いているときは、GPU のメモリが足りなかっただけのことがあるので覚えない（今回だけ CPU で読む）
                    if crate::hw::live_count() <= 1 && crate::hw::mark_unsupported(k, self.stream_kind) {
                        eprintln!("{kind} はこの形式 ({}) に対応していないので、このあと開くこの形式の素材には使いません", self.dec.id().name());
                    }
                } else if crate::hw::mark_runtime_failure(k) {
                    eprintln!("{kind} は、このあと開く素材には使いません");
                }
                let (path, w, h, fit) = self.reopen.clone();
                let mut d = self.reopen_with(&path, w, h, fit, &next, Some(self.fx.as_ref().unwrap_or(&lemonteavideo_core::SourceFx::default())))?;
                // 次の GPU の経路にも (RGB にする行列は、GPU の処理の側が持つ)
                d.set_matrix(self.matrix);
                d.fast_scale = self.fast_scale;
                d.hw_frames = self.hw_frames;
                // 続き（最後に返したフレームの次）から
                let at = self.skip_until.or(self.last_t.map(|t| t + self.frame_dur)).unwrap_or(0.0);
                d.seek(at)?;
                *self = d;
                // 次の経路でも読めなければ、また開き直す（経路は減っていくので、最後は CPU）
                if next.is_empty() { self.next_frame_inner() } else { self.next_frame_or_reopen() }
            }
            r => r,
        }
    }

    /// デコードしたフレームを `frame`（`raw` なら、フィルタに入れる前の `raw`）に取り出す。まだなければ false
    fn receive(&mut self, raw: bool) -> bool {
        if let Some(g) = &self.grid {
            // 組んだ写真 1 枚だけ（タイルのパケットは読まない）
            self.eof_sent = true;
            if std::mem::replace(&mut self.grid_done, true) {
                return false;
            }
            let f = g.clone();
            if raw { self.raw = f } else { self.frame = f }
            return true;
        }
        self.dec.receive_frame(if raw { &mut self.raw } else { &mut self.frame }).is_ok()
    }

    /// フィルタを通したフレームを 1 つ `frame` に取り出す（時刻の単位を返す）。足りなければデコードして入れる。
    /// パケットが要るとき・終わりまで出したときは None
    fn pull_filtered(&mut self) -> Result<Option<f64>> {
        loop {
            if let Some(p) = self.pipe.as_mut() {
                if p.pull(&mut self.frame) {
                    return Ok(Some(p.out_tb));
                }
            }
            if self.pipe_done {
                return Ok(None);
            }
            if self.receive(true) {
                if self.pipe.is_none() {
                    let chain = self.chain.clone().unwrap_or_default();
                    self.pipe = Some(crate::source_fx::FilterPipe::new(self.raw.width(), self.raw.height(), self.raw.format(), self.tb_raw, self.rate_raw, &self.raw, &chain)?);
                }
                // 時刻の付いていないコマ（B フレームのある AVI の最後のコマなど）は、前のコマの次
                let pts = self.raw.timestamp().or(self.raw.pts()).or_else(|| self.raw_pts.map(|p| p + (self.frame_dur / self.tb).round().max(1.0) as i64));
                self.raw_pts = pts;
                self.raw.set_pts(pts);
                self.pipe.as_mut().unwrap().push(&self.raw)?;
                continue;
            }
            if self.eof_sent {
                if let Some(p) = self.pipe.as_mut() {
                    p.finish()?;
                }
                self.pipe_done = true;
                continue;
            }
            return Ok(None);
        }
    }

    fn next_frame_inner(&mut self) -> Result<Option<RgbaFrame>> {
        if self.vs.is_some() {
            return self.next_frame_vs();
        }
        if let Some((f, t)) = self.after.take() {
            self.frame = f;
            return self.give(t);
        }
        loop {
            let got = if self.chain.is_some() {
                self.pull_filtered()?.map(|tb| (tb, self.frame.pts().or(self.frame.timestamp())))
            } else if self.receive(false) {
                Some((self.tb, self.frame.timestamp().or(self.frame.pts())))
            } else {
                None
            };
            if let Some((tb, pts)) = got {
                let t = match (pts, self.seen_t) {
                    (Some(p), _) => p as f64 * tb - self.start_offset,
                    // 時刻の付いていないコマ（B フレームのある AVI の最後のコマなど）は、前のコマの次
                    (None, Some(t)) => t + self.frame_dur,
                    (None, None) => self.skip_until.unwrap_or(0.0),
                };
                self.seen_t = Some(t);
                // シークの後の最初のフレームが目標より後ろ: MPEG-PS・TS は時刻でのシークが目標の手前のキーフレームに着くとは限らず
                // （索引がなく、着いた所から次のキーフレームまでデコードできない）、長い GOP では数秒後ろになる。
                // そのままだと止めた位置の絵が出ない（プレビューは目標より後ろのフレームを出さない）ので、手前に広げてシークし直す
                if let Some(target) = self.seek_req.take() {
                    if t > target + crate::cursor::eps(self.frame_dur) && self.seek_wider(target)? {
                        continue;
                    }
                }
                if let Some(s) = self.skip_until {
                    if t + self.frame_dur - crate::cursor::eps(self.frame_dur) < s {
                        // 入れ物は使い回す（前に取っておいたものは捨てる）
                        let spare = self.held.take().map_or_else(ff::frame::Video::empty, |h| h.0);
                        self.held = Some((std::mem::replace(&mut self.frame, spare), t));
                        continue;
                    }
                    self.skip_until = None;
                    if let Some((f, before)) = self.held.take().filter(|_| t > s + crate::cursor::eps(self.frame_dur)) {
                        self.after = Some((std::mem::replace(&mut self.frame, f), t));
                        return self.give(before);
                    }
                }
                return self.give(t);
            }
            if self.eof_sent {
                // 1 コマも出ないまま終わりまで来た（索引のない TS・PS で、最後のキーフレームより後ろに着いた）: 手前からやり直す
                if let Some(target) = self.seek_req.take() {
                    if self.seek_wider(target)? {
                        continue;
                    }
                }
                self.skip_until = None;
                // 目標より後ろにコマがない: 最後のコマ
                if let Some((f, t)) = self.held.take() {
                    self.frame = f;
                    return self.give(t);
                }
                return Ok(None);
            }
            if let Some(e) = self.fed_error.take() {
                return Err(e);
            }
            self.split().0.feed()?;
        }
    }

    /// デコーダーへ送る側と、GPU のコマを取り出す側（とそのコマ・時刻の単位・書く先）に分ける（同時に動かせる）
    fn split(&mut self) -> (Feed<'_>, Option<&mut crate::hw::HwPipe>, &ff::frame::Video, ff::Rational, &mut ff::frame::Video) {
        let feed = Feed {
            ictx: &mut self.ictx,
            dec: &mut self.dec,
            idx: self.idx,
            tmap: self.tmap.as_deref(),
            tb: self.tb_raw,
            start: self.start_offset,
            extract: self.extract.as_mut(),
            xbuf: &mut self.xbuf,
            warned: &mut self.extract_warned,
            path: &self.reopen.0,
            eof_sent: &mut self.eof_sent,
            unsent: &mut self.unsent,
        };
        (feed, self.hw.as_mut(), &self.frame, self.tb_raw, &mut self.rgba)
    }

    /// GPU の上のコマ `self.frame` を、縮めて取り出したもの（渡す形の中身）
    /// 続けて読んでいるときは、その間に次のコマのデコードを始める: 1 枚ずつ交互にすると、取り出している間デコーダーが休む
    /// （8K の 8 ビットを 4K で読むとき、138 → 158 fps。RTX 5090）。シークの直後の 1 枚は、早く出したいので今までどおり
    fn fetch(&mut self) -> Result<Vec<u8>> {
        let (big, in_reach) = (self.out_w as u64 * self.out_h as u64 >= 1280 * 720, !crate::hw::is_lean(self.frame.width(), self.frame.height()));
        let both = self.overlap && self.running && big && in_reach && !self.eof_sent && self.fed_error.is_none() && self.hw.as_ref().is_some_and(|h| h.is_ready());
        let (fmt, w, h, turn) = (self.fmt, self.out_w, self.out_h, self.turn);
        let (mut feed, hw, frame, tb, out) = self.split();
        let hw = hw.ok_or_else(|| MediaError::Other("hw".into()))?;
        let mut work = move || {
            if let Some(data) = hw.take_pinned(frame, tb)? {
                return Ok(crate::turn::apply(data, fmt, w, h, turn));
            }
            hw.process(frame, tb, out)?;
            Ok(crate::turn::apply(copy_planes(out, fmt, w, h), fmt, w, h, turn))
        };
        if !both {
            return work();
        }
        let (got, fed) = std::thread::scope(|s| {
            let job = s.spawn(work);
            let fed = feed.feed();
            (job.join().unwrap_or_else(|p| std::panic::resume_unwind(p)), fed)
        });
        self.fed_error = fed.err();
        self.overlapped += 1;
        got
    }

    /// シークが目標 `target` より後ろに着いたとき、もっと手前からやり直す（まだ広げられるときだけ。やり直したら true）
    fn seek_wider(&mut self, target: f64) -> Result<bool> {
        if self.seek_from_start || self.seek_back >= MAX_SEEK_BACK {
            return Ok(false);
        }
        let back = if self.seek_back <= 0.0 { 1.0 } else { self.seek_back * 2.0 };
        self.seek_at(target, back)?;
        Ok(true)
    }

    /// デコードしたコマ `self.frame`（時刻 `t`）を、渡す形にして返す
    fn give(&mut self, t: f64) -> Result<Option<RgbaFrame>> {
        match self.convert(t) {
            Ok(f) => {
                self.last_t = Some(t);
                self.running = true;
                Ok(Some(f))
            }
            Err(e) => {
                // CPU で開き直したら、このフレームから読み直す（シークの直後でも前の位置に戻らないように）
                self.skip_until = Some(t.max(0.0));
                Err(e)
            }
        }
    }

    /// 映像の終わりの時刻（入れ物に長さが書いてあれば）。最後の 1 枚が長く続く動画（スライド・画面の録画・GIF）の、絵の終わり
    pub(crate) fn picture_end(&self) -> Option<f64> {
        if self.tmap.is_some() || self.vs.is_some() {
            return None;
        }
        let st = self.ictx.stream(self.idx)?;
        // SAFETY: 開いている入力のストリームの項目を読むだけ
        let (start, len) = unsafe { ((*st.as_ptr()).start_time, (*st.as_ptr()).duration) };
        if len > 0 {
            return Some((start.max(0) + len) as f64 * self.tb - self.start_offset);
        }
        // ストリームの長さがなければ、映像だけのファイルに限って、全体の長さ
        let alone = self.ictx.streams().all(|s| s.parameters().medium() == ff::media::Type::Video);
        (alone && self.ictx.duration() > 0).then(|| self.ictx.duration() as f64 / ff::ffi::AV_TIME_BASE as f64)
    }

    /// QTGMC（vspipe の y4m）から次のフレーム
    fn next_frame_vs(&mut self) -> Result<Option<RgbaFrame>> {
        loop {
            let vs = self.vs.as_mut().unwrap();
            let Some(n) = vs.read(&mut self.frame)? else { return Ok(None) };
            let t = vs.time_of(n);
            // y4m にはフルレンジの印がないので、元のファイルのものを付ける
            if self.stream_full {
                self.frame.set_color_range(ff::color::Range::JPEG);
            }
            if let Some(s) = self.skip_until {
                if t + self.frame_dur - crate::cursor::eps(self.frame_dur) < s {
                    continue;
                }
                self.skip_until = None;
            }
            self.convert_sw()?;
            self.last_t = Some(t);
            return Ok(Some(self.copy_out(t)));
        }
    }

    /// QTGMC（VapourSynth）で読んでいるか
    pub fn uses_qtgmc(&self) -> bool {
        self.vs.is_some()
    }

    fn convert(&mut self, t: f64) -> Result<RgbaFrame> {
        if let Some(hw) = self.hw.as_mut() {
            if hw.is_hw_frame(&self.frame) {
                // 共有の経路: CUDA のフレーム（NV12 / P010。大きさは出力の大きさ）のまま返す
                if self.gpu_out {
                    if let Some(f) = hw.process_gpu(&self.frame, self.tb_raw)? {
                        self.hw_frames += 1;
                        return Ok(RgbaFrame { pts_secs: t, width: f.width(), height: f.height(), format: self.fmt, data: Vec::new(), gpu: Some(crate::gpu_share::GpuFrame::Cuda(f)) });
                    }
                    // CUDA のフレームのまま扱えない形式（4:4:4 など）: この素材は今までの経路で
                    self.gpu_out = false;
                }
                let data = self.fetch()?;
                self.hw_frames += 1;
                return Ok(self.framed(t, data));
            }
            // 経路は付けられたが、FFmpeg が GPU での準備に失敗してソフトウェアでデコードしている
            // （その GPU で Vulkan のビデオデコードが使えないときなど）。GPU 向けの設定（スレッド 1 本）のままだと
            // CPU で開いたときよりずっと遅いので、失敗として CPU で開き直す（`next_frame`）
            self.hw_unsupported = true;
            return Err(MediaError::Other(tf!("{} でデコードされていません (FFmpeg がソフトウェアのデコードに切り替えました)", hw.kind().label())));
        }
        self.convert_sw()?;
        Ok(self.copy_out(t))
    }

    fn convert_sw(&mut self) -> Result<()> {
        let f = &self.frame;
        // フルレンジの素材 (MJPEG・縦撮りの配信の録画・監視カメラなど) はフルレンジとして読む。出すのは RGB か、リミテッドの YUV
        // (GPU の合成・書き出しの高速経路は、YUV をリミテッドとして扱う) で、どちらでも同じ明るさになる (A101)
        // RGB の素材を YUV で出すときは、合成器が RGB に戻すのと同じ行列（タイムラインの色空間）のリミテッドにする
        // （swscale の既定は BT.601 で、色相がずれる）
        let rgb_to_yuv = (is_rgb(f.format()) || f.format() == ff::format::Pixel::PAL8) && !self.fmt.is_rgba();
        let full = is_full_range(f) && !rgb_to_yuv;
        let need_new = self.scaler.as_ref().is_none_or(|s| s.src != (f.format(), f.width(), f.height()) || s.full != full);
        if need_new {
            // 表示用は速さと画質の釣り合い（大きく縮小しても細部が甘くなりにくいバイキュービック）、書き出しは画質優先
            let flags = if self.fast_scale { ff::software::scaling::Flags::BICUBIC } else { ff::software::scaling::Flags::LANCZOS };
            // RGB への変換はタイムラインの色空間の行列に合わせる（swscale の既定は BT.601 で、合成結果を YUV に戻したときに色がずれる）
            let matrix = (self.fmt.is_rgba() || rgb_to_yuv).then_some(self.matrix);
            // 写真（WebP・AVIF など）の色差は、印がなければ JPEG と同じ「真ん中」
            // SAFETY: フレームの項目を読むだけ
            let center = self.photo.is_some() && unsafe { (*f.as_ptr()).chroma_location } != ff::ffi::AVChromaLocation::AVCHROMA_LOC_LEFT;
            self.scaler = Some(Sws::new_at((f.format(), f.width(), f.height()), (self.fmt.pixel(), self.out_w, self.out_h), flags, full, matrix, center)?);
        }
        self.scaler.as_mut().unwrap().run(f, &mut self.rgba)?;
        Ok(())
    }

    fn copy_out(&self, t: f64) -> RgbaFrame {
        let (fmt, w, h) = (self.fmt, self.out_w, self.out_h);
        self.framed(t, crate::turn::apply(copy_planes(&self.rgba, fmt, w, h), fmt, w, h, self.turn))
    }

    /// 渡す形（`data` は、向きを直したもの）
    fn framed(&self, t: f64, data: Vec<u8>) -> RgbaFrame {
        let (width, height) = self.output_size();
        RgbaFrame { pts_secs: t, width, height, format: self.fmt, data, gpu: None }
    }
}

/// フレームの面を、すき間なく並べたもの（`RgbaFrame::data` の形）
pub(crate) fn copy_planes(f: &ff::frame::Video, fmt: OutFormat, w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    // (plane, 行バイト数, 行数)
    let b = fmt.sample_bytes();
    let planes: Vec<(usize, usize, usize)> = if fmt.is_rgba() {
        vec![(0, w * 4 * b, h)]
    } else {
        let (dx, dy) = fmt.chroma_div();
        vec![(0, w * b, h), (1, w / dx * b, h / dy), (2, w / dx * b, h / dy)]
    };
    let total: usize = planes.iter().map(|p| p.1 * p.2).sum();
    let mut data = Vec::with_capacity(total);
    for (pi, row, rows) in planes {
        let stride = f.stride(pi);
        let src = f.data(pi);
        for y in 0..rows {
            data.extend_from_slice(&src[y * stride..y * stride + row]);
        }
    }
    data
}

/// `LEMONTEAVIDEO_DECODE_OVERLAP=0` なら、GPU からの取り出しと次のデコードを重ねない（比べるとき）
fn overlap_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LEMONTEAVIDEO_DECODE_OVERLAP").map_or(true, |v| v != "0"))
}

/// ファイルから読んでデコーダーへ送るのに要るもの（`VideoDecoder::split`）
struct Feed<'a> {
    ictx: &'a mut ff::format::context::Input,
    dec: &'a mut ff::decoder::Video,
    idx: usize,
    tmap: Option<&'a crate::timemap::TimeMap>,
    tb: ff::Rational,
    start: f64,
    extract: Option<&'a mut (Box<crate::hevc_tiles::TileExtract>, usize)>,
    xbuf: &'a mut Vec<u8>,
    warned: &'a mut bool,
    path: &'a Path,
    eof_sent: &'a mut bool,
    unsent: &'a mut Option<ff::Packet>,
}

impl Feed<'_> {
    /// 次のパケットを読む。もうなければ None
    fn read(&mut self) -> Option<ff::Packet> {
        for (s, mut packet) in self.ictx.packets() {
            if s.index() != self.idx {
                continue;
            }
            if let Some(m) = self.tmap {
                m.adjust(&mut packet, self.tb, self.start);
            }
            // 1 本の HEVC の中のタイル: タイルの分だけのパケットにする
            // 切り出せないパケット（壊れたもの）は、壊れたパケットと同じく捨てて続ける（GPU の失敗とはしない）
            if let Some((x, k)) = self.extract.as_deref_mut() {
                if let Err(e) = x.packet(packet.data().unwrap_or(&[]), self.xbuf) {
                    if !std::mem::replace(self.warned, true) {
                        eprintln!("タイル {k} の切り出しに失敗したパケットを捨てます ({}): {e}", self.path.display());
                    }
                    continue;
                }
                let mut p = ff::Packet::copy(self.xbuf);
                p.set_pts(packet.pts());
                p.set_dts(packet.dts());
                p.set_duration(packet.duration());
                p.set_flags(packet.flags());
                packet = p;
            }
            return Some(packet);
        }
        None
    }

    /// パケットを 1 つデコーダーへ送る。もうなければ、終わりの印を送る
    fn feed(&mut self) -> Result<()> {
        let Some(packet) = self.unsent.take().or_else(|| self.read()) else {
            if let Some(e) = crate::read_error(self.ictx) {
                return Err(e);
            }
            self.dec.send_eof()?;
            *self.eof_sent = true;
            return Ok(());
        };
        match self.dec.send_packet(&packet) {
            // 壊れたパケット（放送の録画の頭・受信の乱れ）は捨てて続ける
            Ok(()) | Err(ff::Error::InvalidData) => Ok(()),
            // 先に送ったとき: 前のパケットから出るコマがまだ残っている。それを取り出してから送り直す
            Err(ff::Error::Other { errno }) if errno == ff::ffi::EAGAIN => {
                *self.unsent = Some(packet);
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// 読んだフレーム（YUV の 8 / 10 ビット、RGBA の 8 / 16 ビット）を、`max_w` x `max_h` に収まる大きさ（縮小だけ。縦横は偶数）の
/// RGBA 8 ビットにする。YUV はデコーダーの YUV の出力と同じリミテッドレンジとして、`matrix` で RGB にする（RGBA で読むときと同じ色）。
/// マルチカメラのタイルが、プレビューの合成のデコードしたフレームを使うとき（`lemonteavideo_render::tap`）。変換の準備は使い回す
#[derive(Default)]
pub struct ToRgba {
    scaler: Option<((ff::format::Pixel, u32, u32, u32, u32, Matrix), Sws)>,
}

impl ToRgba {
    pub fn convert(&mut self, f: &RgbaFrame, max_w: u32, max_h: u32, matrix: Matrix) -> Result<RgbaFrame> {
        if f.gpu.is_some() || f.width == 0 || f.height == 0 {
            return Err(MediaError::Other(tr!("CPU の上にないフレームです").into()));
        }
        let (w, h) = (f.width, f.height);
        let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
        let ow = (((w as f64 * k).round() as u32) & !1).max(2);
        let oh = (((h as f64 * k).round() as u32) & !1).max(2);
        let pix = f.format.pixel();
        let key = (pix, w, h, ow, oh, matrix);
        if self.scaler.as_ref().is_none_or(|(k, _)| *k != key) {
            let sc = Sws::new((pix, w, h), (ff::format::Pixel::RGBA, ow, oh), ff::software::scaling::Flags::BICUBIC, false, (!f.format.is_rgba()).then_some(matrix))?;
            self.scaler = Some((key, sc));
        }
        // 余白なしの並びを、FFmpeg のフレーム (行の余白あり) に写す
        let b = f.format.sample_bytes();
        let (wu, hu) = (w as usize, h as usize);
        let planes: Vec<(usize, usize)> = if f.format.is_rgba() {
            vec![(wu * 4 * b, hu)]
        } else {
            let (dx, dy) = f.format.chroma_div();
            vec![(wu * b, hu), (wu / dx * b, hu / dy), (wu / dx * b, hu / dy)]
        };
        if planes.iter().map(|p| p.0 * p.1).sum::<usize>() != f.data.len() {
            return Err(MediaError::Other(tr!("フレームの大きさが合いません").into()));
        }
        let mut src = ff::frame::Video::new(pix, w, h);
        let mut off = 0;
        for (pi, (row, rows)) in planes.into_iter().enumerate() {
            let stride = src.stride(pi);
            let d = src.data_mut(pi);
            for y in 0..rows {
                d[y * stride..y * stride + row].copy_from_slice(&f.data[off..off + row]);
                off += row;
            }
        }
        let mut dst = ff::frame::Video::empty();
        self.scaler.as_mut().unwrap().1.run(&src, &mut dst)?;
        let row = ow as usize * 4;
        let stride = dst.stride(0);
        let mut data = Vec::with_capacity(row * oh as usize);
        for y in 0..oh as usize {
            data.extend_from_slice(&dst.data(0)[y * stride..y * stride + row]);
        }
        Ok(RgbaFrame { pts_secs: f.pts_secs, width: ow, height: oh, format: OutFormat::Rgba, data, gpu: None })
    }
}

/// フレームの YUV がフルレンジ（黒 0・白 255）か: フレームの印（`color_range`。10 ビット・AV1・VP9 はこれだけ）か、フルレンジの形式
/// （yuvj。8 ビットの H.264・HEVC・MJPEG）。白黒の形式は、リミテッドの印がなければフルレンジ（FFmpeg と同じ扱い）。RGB は false。
/// GPU の上のフレームは形式からは分からないので、印だけで決める
pub(crate) fn is_full_range(f: &ff::frame::Video) -> bool {
    use ff::format::Pixel::*;
    let r = f.color_range();
    if matches!(f.format(), YUVJ420P | YUVJ422P | YUVJ444P | YUVJ440P | YUVJ411P) {
        return true;
    }
    // SAFETY: 形式の説明（静的なもの）を読むだけ
    let (rgb, gray) = unsafe {
        let d = ff::ffi::av_pix_fmt_desc_get((*f.as_ptr()).format.into_pix_fmt());
        if d.is_null() {
            (false, false)
        } else {
            let hw = (*d).flags & ff::ffi::AV_PIX_FMT_FLAG_HWACCEL as u64 != 0;
            ((*d).flags & (ff::ffi::AV_PIX_FMT_FLAG_RGB | ff::ffi::AV_PIX_FMT_FLAG_PAL) as u64 != 0, !hw && (*d).nb_components <= 2)
        }
    };
    if rgb {
        return false;
    }
    if gray { r != ff::color::Range::MPEG } else { r == ff::color::Range::JPEG }
}

/// フィルターのグラフに伝える、フレームの YUV の行列。swscale の知らないもの（ICtCp など）は「指定なし」
/// （伝えるとグラフを作れない。値は変えずに読む）
pub(crate) fn graph_color_space(f: &ff::frame::Video) -> ff::ffi::AVColorSpace {
    use ff::ffi::AVColorSpace::*;
    // SAFETY: フレームの項目を読むだけ
    let c = unsafe { (*f.as_ptr()).colorspace };
    if matches!(c, AVCOL_SPC_BT709 | AVCOL_SPC_FCC | AVCOL_SPC_BT470BG | AVCOL_SPC_SMPTE170M | AVCOL_SPC_SMPTE240M | AVCOL_SPC_BT2020_NCL | AVCOL_SPC_BT2020_CL) { c } else { AVCOL_SPC_UNSPECIFIED }
}

/// `AVFrame::format`（整数）を画素の形式にする
trait IntoPixFmt {
    fn into_pix_fmt(self) -> ff::ffi::AVPixelFormat;
}

impl IntoPixFmt for i32 {
    fn into_pix_fmt(self) -> ff::ffi::AVPixelFormat {
        // SAFETY: FFmpeg が入れた値（AVPixelFormat の値か AV_PIX_FMT_NONE）
        unsafe { std::mem::transmute::<i32, ff::ffi::AVPixelFormat>(self) }
    }
}

/// swscale の変換。`software::scaling::Context` は作るときに範囲（フルレンジか）を決められず、作ったあとに変えても YUV → YUV では
/// 効かない（大きさが同じときの近道が選ばれたまま・10 ビットでは範囲の変換を作り直さない）ので、作る前に決めるための入れ物
pub(crate) struct Sws {
    ptr: *mut ff::ffi::SwsContext,
    src: (ff::format::Pixel, u32, u32),
    dst: (ff::format::Pixel, u32, u32),
    full: bool,
    /// フルレンジのまま変換し、あとでリミテッドに直す（`full_range::to_limited`。GPU の経路と同じ値になる）。値のバイト数
    limit: Option<usize>,
    /// 分けるスレッドの数（1 = 分けない）と、16 ビット・float の RGB にしたあとに掛ける数（`exact_rgb`）
    threads: usize,
    pub(crate) gains: crate::exact_rgb::Gains,
}

// SAFETY: 中身は、この構造体だけが持つ文脈。使うのは 1 度に 1 つのスレッドから
unsafe impl Send for Sws {}

impl Sws {
    /// `full`: 入力がフルレンジ。出力は RGB か、リミテッドの YUV（8 ビットか 10 ビットで Y・U・V が別の面）。`matrix`: RGB に出すとき・RGB から YUV にするときの行列（None なら swscale の既定）
    pub(crate) fn new(src: (ff::format::Pixel, u32, u32), dst: (ff::format::Pixel, u32, u32), flags: ff::software::scaling::Flags, full: bool, matrix: Option<Matrix>) -> Result<Sws> {
        Self::new_at(src, dst, flags, full, matrix, false)
    }

    /// `new` の、色差の位置も決めるもの。`center`: 写真と同じ「真ん中」（false なら、動画の「左の画素」）
    pub(crate) fn new_at(src: (ff::format::Pixel, u32, u32), dst: (ff::format::Pixel, u32, u32), flags: ff::software::scaling::Flags, full: bool, matrix: Option<Matrix>, center: bool) -> Result<Sws> {
        let mut s = Self::plain_at(src, dst, flags, full, matrix, center)?;
        if matches!(dst.0, ff::format::Pixel::RGBA64LE | ff::format::Pixel::GBRAPF32LE) {
            s.gains = crate::exact_rgb::gains(src.0, dst.0, full, matrix, (src.1, src.2) != (dst.1, dst.2));
        }
        Ok(s)
    }

    /// `new` の、掛ける数（`gains`）を決める前のもの
    pub(crate) fn plain(src: (ff::format::Pixel, u32, u32), dst: (ff::format::Pixel, u32, u32), flags: ff::software::scaling::Flags, full: bool, matrix: Option<Matrix>) -> Result<Sws> {
        Self::plain_at(src, dst, flags, full, matrix, false)
    }

    fn plain_at(src: (ff::format::Pixel, u32, u32), dst: (ff::format::Pixel, u32, u32), flags: ff::software::scaling::Flags, full: bool, matrix: Option<Matrix>, center: bool) -> Result<Sws> {
        // SAFETY: 作った文脈はこの構造体が単独で持ち、落とすときに解放する
        unsafe {
            let ptr = ff::ffi::sws_alloc_context();
            if ptr.is_null() {
                return Err(MediaError::Other(tr!("メモリが足りません").into()));
            }
            let limit = (full && matrix.is_none()).then(|| if dst.0.descriptor().is_some_and(|d| d.as_ptr().as_ref().is_some_and(|d| d.comp[0].depth > 8)) { 2 } else { 1 });
            // 正確な計算は重いので、スレッドを分ける
            let exact = is_rgb(dst.0) && !is_rgb(src.0);
            let threads = if exact { crate::exact_rgb::threads(dst.1, dst.2) } else { 1 };
            let s = Sws { ptr, src, dst, full, limit, threads, gains: Default::default() };
            let (sf, df): (ff::ffi::AVPixelFormat, ff::ffi::AVPixelFormat) = (src.0.into(), dst.0.into());
            // フルレンジの YUV は正しく丸める（既定の速い丸めでは、灰色の色差が 1 ずれるものがある）
            let flags = if limit.is_some() { flags | ff::software::scaling::Flags::ACCURATE_RND } else { flags };
            let flags = if exact { flags | crate::exact_rgb::FLAGS } else { flags };
            (*ptr).threads = threads as i32;
            if exact && !center && !matches!(src.0, ff::format::Pixel::YUVJ420P | ff::format::Pixel::YUVJ422P) {
                // 色差の位置は、動画の規格の「左の画素、2 行の間」（GPU の合成と同じ）。swscale の既定は、JPEG と同じ「真ん中」
                let (sw, sh) = src.0.descriptor().map_or((0, 0), |d| (d.log2_chroma_w(), d.log2_chroma_h()));
                if sw == 1 {
                    (*ptr).src_h_chr_pos = 0;
                }
                if sh == 1 {
                    (*ptr).src_v_chr_pos = 128;
                }
            }
            (*ptr).flags = flags.bits() as _;
            (*ptr).src_format = sf as i32;
            (*ptr).src_w = src.1 as i32;
            (*ptr).src_h = src.2 as i32;
            (*ptr).dst_format = df as i32;
            (*ptr).dst_w = dst.1 as i32;
            (*ptr).dst_h = dst.2 as i32;
            (*ptr).src_range = i32::from(full);
            (*ptr).dst_range = i32::from(limit.is_some());
            let init = || ff::ffi::sws_init_context(ptr, std::ptr::null_mut(), std::ptr::null_mut());
            let r = if threads == 1 { init() } else { crate::cpu::with_new_threads_placed(init) };
            if r < 0 {
                return Err(ff::Error::from(r).into());
            }
            if let Some(m) = matrix {
                let coef = ff::ffi::sws_getCoefficients(m.sws());
                ff::ffi::sws_setColorspaceDetails(ptr, coef, i32::from(full), coef, i32::from(is_rgb(dst.0)), 0, 1 << 16, 1 << 16);
            }
            Ok(s)
        }
    }

    pub(crate) fn run(&mut self, input: &ff::frame::Video, out: &mut ff::frame::Video) -> Result<()> {
        if (input.format(), input.width(), input.height()) != self.src {
            return Err(ff::Error::InputChanged.into());
        }
        if (out.format(), out.width(), out.height()) != self.dst {
            *out = ff::frame::Video::new(self.dst.0, self.dst.1, self.dst.2);
        }
        // SAFETY: 入力・出力とも、文脈を作ったときの形式・大きさのフレーム
        unsafe {
            if self.threads == 1 {
                let (i, o) = (&*input.as_ptr(), &mut *out.as_mut_ptr());
                ff::ffi::sws_scale(self.ptr, i.data.as_ptr() as *const *const _, i.linesize.as_ptr(), 0, self.src.2 as i32, o.data.as_ptr(), o.linesize.as_ptr());
            } else {
                // スレッドを分けて動くのは、こちらだけ
                let r = ff::ffi::sws_scale_frame(self.ptr, out.as_mut_ptr(), input.as_ptr());
                if r < 0 {
                    return Err(ff::Error::from(r).into());
                }
            }
        }
        if let Some(bytes) = self.limit {
            crate::full_range::to_limited(out, bytes, crate::cpu::filter_threads())?;
        }
        crate::exact_rgb::widen(out, self.gains, crate::cpu::convert_threads())?;
        Ok(())
    }
}

impl Drop for Sws {
    fn drop(&mut self) {
        // SAFETY: `new` で作った文脈
        unsafe { ff::ffi::sws_freeContext(self.ptr) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RGB の素材を YUV で読んでも、合成器が戻すのと同じ行列（タイムラインの色空間）になる（BT.601 にならない）
    #[test]
    fn rgb_source_uses_timeline_matrix() {
        crate::init();
        let ff = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin/ffmpeg.exe");
        if !ff.is_file() {
            return;
        }
        let p = std::env::temp_dir().join(format!("ltv_rgb_matrix_{}.avi", std::process::id()));
        let ok = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=red:s=64x64:r=10:d=0.2,format=bgr24", "-c:v", "rawvideo", "-pix_fmt", "bgr24"]).arg(&p).status().unwrap();
        assert!(ok.success());
        // 赤 (254, 0, 0) の Y・Cb・Cr（リミテッド）
        for (m, want) in [(Matrix::Bt709, [63, 102, 240]), (Matrix::Bt601, [82, 90, 240]), (Matrix::Bt2020, [73, 97, 240])] {
            let mut d = VideoDecoder::open_with(&p, 64, 64, OutFormat::Yuv420p, false).unwrap();
            d.set_matrix(m);
            let f = d.next_frame().unwrap().unwrap();
            let got = [f.data[0] as i32, f.data[64 * 64] as i32, f.data[64 * 64 + 32 * 32] as i32];
            assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() <= 2), "{m:?}: {got:?} / {want:?}");
        }
        let _ = std::fs::remove_file(&p);
    }

    /// 写真 (JPEG・WebP・AVIF) は、タイムラインの色空間が何でも、元の色のまま (PNG と同じ色)。JPEG・WebP は規格で BT.601 の色で、
    /// タイムラインの BT.709 として読むと、赤が明るく、緑が暗くなっていた
    #[test]
    fn photos_keep_their_colors() {
        let Some(ff) = ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_photo_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bars: [[u8; 3]; 5] = [[220, 40, 50], [30, 170, 60], [40, 60, 200], [230, 180, 150], [128; 3]];
        let mut src = "color=c=black:size=640x360:rate=1:duration=1,format=gbrp".to_string();
        for (i, c) in bars.iter().enumerate() {
            src += &format!(",drawbox=x={}:w=128:h=360:color=0x{:02x}{:02x}{:02x}:t=fill", i * 128, c[0], c[1], c[2]);
        }
        let exact = "flags=accurate_rnd+full_chroma_int+full_chroma_inp";
        let jpeg = format!("scale={exact}:out_color_matrix=bt601:out_range=pc,format=yuvj420p");
        let avif = |m: &str, tag: &str| format!("scale={exact}:out_color_matrix={m}:out_range=tv,format=yuv420p,setparams=range=tv:colorspace={tag}");
        let list: [(&str, String, &[&str]); 6] = [
            ("a.png", "format=rgb24".into(), &[]),
            ("a.jpg", jpeg.clone(), &["-q:v", "1", "-qmin", "1"]),
            ("a.webp", "format=rgb24".into(), &["-c:v", "libwebp", "-quality", "100"]),
            ("lossy.webp", format!("scale={exact}:out_color_matrix=bt601:out_range=tv,format=yuv420p"), &["-c:v", "libwebp", "-quality", "100"]),
            ("a709.avif", avif("bt709", "bt709"), &["-c:v", "libaom-av1", "-crf", "8", "-still-picture", "1"]),
            ("a601.avif", avif("bt601", "smpte170m"), &["-c:v", "libaom-av1", "-crf", "8", "-still-picture", "1"]),
        ];
        let mut tried = Vec::new();
        for (name, vf, enc) in list {
            let p = dir.join(name);
            let ok = std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-frames:v", "1", "-vf", &vf]).args(enc).arg(&p).stderr(std::process::Stdio::null()).status().unwrap();
            if !ok.success() {
                assert!(enc.contains(&"libaom-av1"), "{name} を作れません");
                continue;
            }
            for m in [None, Some(Matrix::Bt709), Some(Matrix::Bt601), Some(Matrix::Bt2020)] {
                let mut d = VideoDecoder::open(&p, 640, 360).unwrap();
                if let Some(m) = m {
                    d.set_matrix(m);
                }
                let f = d.next_frame().unwrap().unwrap();
                for (i, c) in bars.iter().enumerate() {
                    let o = (180 * 640 + i * 128 + 64) * 4;
                    assert!(f.data[o..o + 3].iter().zip(c).all(|(a, b)| a.abs_diff(*b) <= 4), "{name} {m:?}: 帯 {i} が {:?} (元は {c:?})", &f.data[o..o + 3]);
                }
            }
            tried.push(name);
        }
        println!("確かめた形式: {tried:?}");
        assert!(tried.len() >= 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// プレビューの合成が読んだ YUV のフレーム (8 ビット、リミテッドレンジ) を `ToRgba` でタイルの大きさの RGBA にすると、
    /// デコーダーがその大きさの RGBA で読んだものとほぼ同じ色・大きさ (マルチカメラのタイルが使う。`lemonteavideo_render::tap`)
    #[test]
    fn to_rgba_matches_decoder_rgba() {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/Proxies/cam1_Proxy.mov");
        if !p.exists() {
            return;
        }
        for m in [Matrix::Bt709, Matrix::Bt601] {
            let mut yuv = VideoDecoder::open_with(&p, 640, 360, OutFormat::Yuv420p, false).unwrap();
            let mut rgba = VideoDecoder::open(&p, 320, 180).unwrap();
            rgba.set_matrix(m);
            yuv.seek(2.0).unwrap();
            rgba.seek(2.0).unwrap();
            let a = yuv.next_frame().unwrap().unwrap();
            let b = rgba.next_frame().unwrap().unwrap();
            assert_eq!(a.pts_secs, b.pts_secs);
            let c = ToRgba::default().convert(&a, 320, 180, m).unwrap();
            assert_eq!((c.width, c.height, c.format), (b.width, b.height, OutFormat::Rgba));
            let n = c.data.len() as f64;
            let mean = c.data.iter().zip(&b.data).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / n;
            // 違いは 4:2:0 の色差を縮める順番 (デコーダーは素材から 1 回、こちらは 640x360 から) だけ
            assert!(mean < 2.0, "{m:?}: mean {mean}");
        }
    }

    /// フルレンジ (yuvj) の素材は、RGBA に読む経路でもフルレンジとして読む。YUV で読む経路 (書き出しの高速経路・GPU の合成) と
    /// 同じ明るさになる (A101)
    #[test]
    fn full_range_source_matches_yuv_path() {
        let Some(ff) = ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_full_range_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mj = dir.join("gray.avi");
        let st = std::process::Command::new(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=0x404040:size=64x64:rate=10:duration=0.5", "-pix_fmt", "yuvj420p", "-c:v", "mjpeg", "-q:v", "2"])
            .arg(&mj)
            .status()
            .unwrap();
        assert!(st.success());
        let mut d = VideoDecoder::open(&mj, 64, 64).unwrap();
        let f = d.next_frame().unwrap().unwrap();
        let c = (32 * 64 + 32) * 4;
        let rgb = &f.data[c..c + 3];
        // 0x40 = 64。リミテッドとして読むと (64 - 16) × 255 / 219 ≈ 56 に暗くなる
        assert!(rgb.iter().all(|&v| (v as i32 - 64).abs() <= 3), "{rgb:?}");
        // YUV の経路: リミテッドの Y = 16 + 64 × 219 / 255 ≈ 71
        let mut y = VideoDecoder::open_with(&mj, 64, 64, OutFormat::Yuv420p, false).unwrap();
        let fy = y.next_frame().unwrap().unwrap();
        let yv = fy.data[32 * 64 + 32] as i32;
        assert!((yv - 71).abs() <= 3, "{yv}");
        drop((d, y));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GPU からの取り出しと次のデコードを重ねて読んでも、1 枚ずつ交互に読むのと同じ絵・同じ時刻で、同じ所で終わる
    /// （B フレーム・まとめて何枚も出てくる並び・10 ビット・フルレンジ、頭からと途中へのシークのあと）
    #[test]
    fn overlapped_reading_gives_the_same_frames() {
        let Some(ff) = ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_overlap_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let list: [(&str, &str, &str, &[&str]); 4] = [
            ("h264_b.mp4", "tv", "yuv420p", &["h264_nvenc", "-bf", "3", "-g", "20", "-qp", "24"]),
            ("hevc10_b.mkv", "tv", "p010le", &["hevc_nvenc", "-bf", "3", "-g", "24", "-qp", "24"]),
            ("hevc8_pc.mp4", "pc", "yuv420p", &["hevc_nvenc", "-bf", "0", "-qp", "24"]),
            ("vp9.webm", "tv", "yuv420p", &["libvpx-vp9", "-cpu-used", "8", "-deadline", "realtime", "-row-mt", "1", "-auto-alt-ref", "1", "-lag-in-frames", "12", "-b:v", "4M"]),
        ];
        let mut checked = 0;
        for (name, range, px, enc) in list {
            let p = dir.join(name);
            let ok = std::process::Command::new(&ff)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=1"])
                .args(["-vf", &format!("scale=out_range={range},format={px}"), "-color_range", range, "-c:v"])
                .args(enc)
                .arg(&p)
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                continue; // このエンコーダーのない PC
            }
            for kind in [crate::hw::HwKind::Cuda, crate::hw::HwKind::D3d12, crate::hw::HwKind::Vulkan] {
                let open = |overlap: bool| {
                    let mut d = VideoDecoder::open_inner(&p, 1280, 720, OutFormat::Yuv420p, false, &[kind], None).unwrap();
                    d.overlap = overlap;
                    d
                };
                if open(false).hw_kind() != Some(kind) {
                    continue;
                }
                for from in [None, Some(0.5)] {
                    let (mut a, mut b) = (open(false), open(true));
                    if let Some(t) = from {
                        a.seek(t).unwrap();
                        b.seek(t).unwrap();
                    }
                    let mut n = 0;
                    loop {
                        let (x, y) = (a.next_frame().unwrap(), b.next_frame().unwrap());
                        assert_eq!(x.as_ref().map(|f| f.pts_secs), y.as_ref().map(|f| f.pts_secs), "{name} {kind:?} {from:?} {n} 枚目");
                        let (Some(x), Some(y)) = (x, y) else { break };
                        assert!(x.data == y.data, "{name} {kind:?} {from:?}: {n} 枚目の絵が違う");
                        n += 1;
                    }
                    assert_eq!(n, if from.is_none() { 30 } else { 15 }, "{name} {kind:?} {from:?}");
                    if a.hw_kind() == Some(kind) && b.hw_kind() == Some(kind) {
                        assert_eq!(a.overlapped, 0);
                        assert!(b.overlapped as usize >= n - 6, "{name} {kind:?} {from:?}: 重ねたのは {} / {n}", b.overlapped);
                        checked += 1;
                    }
                }
            }
        }
        eprintln!("重ねて読んだ組み合わせ {checked}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 10 ビット・AV1 などのフルレンジ（形式には出ず、フレームの印だけ）も、GPU のどの経路・CPU・フィルターを通す経路でも、
    /// RGB で読んでも YUV（リミテッド）で読んでも、元と同じ明るさ・色になる。リミテッドの素材は今までどおり
    #[test]
    fn full_range_by_flag_all_paths() {
        let Some(ff) = ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_full_flag_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 縦の帯 5 本: 黒・暗い灰・明るい灰・白・青
        let bars: [[u8; 3]; 5] = [[0; 3], [64; 3], [160; 3], [255; 3], [32, 64, 192]];
        let mut src = "color=c=black:size=640x360:rate=30:duration=0.4".to_string();
        for (i, c) in bars.iter().enumerate() {
            src += &format!(",drawbox=x={}:w=128:h=360:color=0x{:02x}{:02x}{:02x}:t=fill", i * 128, c[0], c[1], c[2]);
        }
        src += ",format=rgb24";
        // (名前, 範囲, 形式, エンコーダー)
        let list: [(&str, &str, &str, &[&str]); 10] = [
            ("mjpeg.avi", "pc", "yuvj420p", &["mjpeg", "-q:v", "1"]),
            ("ffv1_8.mkv", "pc", "yuv420p", &["ffv1"]),
            ("ffv1_10.mkv", "pc", "yuv420p10le", &["ffv1"]),
            ("ffv1_gray.mkv", "pc", "gray", &["ffv1"]),
            ("ffv1_422_10.mkv", "pc", "yuv422p10le", &["ffv1"]),
            ("ffv1_tv10.mkv", "tv", "yuv420p10le", &["ffv1"]),
            ("hevc8.mp4", "pc", "yuv420p", &["hevc_nvenc", "-qp", "4"]),
            ("hevc10.mp4", "pc", "p010le", &["hevc_nvenc", "-qp", "4"]),
            ("hevc444.mp4", "pc", "yuv444p", &["hevc_nvenc", "-qp", "4"]),
            ("hevc_tv10.mp4", "tv", "p010le", &["hevc_nvenc", "-qp", "4"]),
        ];
        let mut tried = Vec::new();
        for (name, range, pix, enc) in list {
            let p = dir.join(name);
            let matrix = if name == "mjpeg.avi" { "bt601" } else { "bt709" };
            let ok = std::process::Command::new(&ff)
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &src, "-vf", &format!("scale=out_range={range}:out_color_matrix={matrix},format={pix}"), "-color_range", range, "-c:v"])
                .args(enc)
                .arg(&p)
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success();
            if !ok {
                assert!(enc[0] == "hevc_nvenc", "{name} を作れません");
                continue; // NVENC のない PC
            }
            let m = if matrix == "bt601" { Matrix::Bt601 } else { Matrix::Bt709 };
            for kind in [None, Some(crate::hw::HwKind::Cuda), Some(crate::hw::HwKind::D3d12), Some(crate::hw::HwKind::Vulkan)] {
                for out in [OutFormat::Rgba, OutFormat::Rgba.with_depth(true), OutFormat::Yuv420p, OutFormat::Yuv420p.with_depth(true), OutFormat::Yuv444p] {
                    for (w, h) in [(640, 360), (320, 180)] {
                        // インターレース解除とクロップ (フィルターを通す経路) は CPU だけ
                        for crop in [false, true] {
                            if (crop && (kind.is_some() || h != 360)) || (h != 360 && out != OutFormat::Yuv420p) {
                                continue;
                            }
                            let fx = crop.then(|| lemonteavideo_core::SourceFx { crop: Some(lemonteavideo_core::source::Crop { x: 0, y: 20, width: 640, height: 320 }), deinterlace: lemonteavideo_core::source::Deinterlace::Quality, ..Default::default() });
                            let kinds: Vec<_> = kind.into_iter().collect();
                            let Ok(mut d) = VideoDecoder::open_inner(&p, w, h, out, false, &kinds, fx.as_ref()) else { continue };
                            d.set_matrix(m);
                            if d.hw_kind() != kind {
                                continue; // この PC・この形式では使えない経路
                            }
                            let f = d.next_frame().unwrap().unwrap();
                            if d.hw_kind() != kind {
                                continue; // 開いてから CPU に替わった
                            }
                            tried.push((name, kind));
                            let ctx = format!("{name} {kind:?} {out:?} {w}x{h} クロップ {crop}");
                            let r = if out == OutFormat::Rgba { f } else { ToRgba::default().convert(&f, w, h, m).unwrap() };
                            // 白黒の素材は青の帯を比べない
                            for (i, c) in bars.iter().enumerate().take(if pix == "gray" { 4 } else { 5 }) {
                                let o = (r.height as usize / 2 * r.width as usize + (i * 2 + 1) * r.width as usize / 10) * 4;
                                let got = &r.data[o..o + 3];
                                // 作ったファイルの灰色の色差が 127 (1 ずれ) のものがあり、RGB では 2 ずれる。それに丸めの分
                                assert!(got.iter().zip(c).all(|(a, b)| a.abs_diff(*b) <= 3), "{ctx}: 帯 {i} が {got:?} (元は {c:?})");
                            }
                        }
                    }
                }
            }
        }
        tried.dedup();
        println!("確かめた経路: {tried:?}");
        assert!(tried.iter().any(|t| t.0 == "ffv1_10.mkv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 32K のタイムラインの小さい素材: 拡大した大きさが FFmpeg の 1 枚の上限に収まる
    #[test]
    fn fit_stays_under_the_picture_limit() {
        for (w, h) in [(480, 270), (3840, 2160), (7680, 4320), (1080, 1920)] {
            let (a, b) = fit_ex(w, h, 32768, 16384, true);
            assert!(crate::tile_encode::ffmpeg_can_mux(a, b), "{w}x{h} → {a}x{b}");
            assert!(a >= w && b >= h && a <= 32768 && b <= 16384, "{w}x{h} → {a}x{b}");
            assert!((a as f64 / b as f64 / (w as f64 / h as f64) - 1.0).abs() < 1e-2, "{w}x{h} → {a}x{b}");
        }
        assert_eq!(fit_ex(1920, 1080, 16384, 8192, true), (14562, 8192));
        // 枠との差が 2 画素に満たなければ、枠いっぱいに (端に黒い線を残さない)
        assert_eq!([(7680, 4320, 852, 480), (7680, 4320, 426, 240), (1080, 1920, 480, 852), (7680, 4320, 1280, 720)].map(|(w, h, a, b)| fit_ex(w, h, a, b, false)), [(852, 480), (426, 240), (480, 852), (1280, 720)]);
        assert_eq!(fit_ex(3440, 1440, 1720, 1080, false), (1720, 720));
    }

    #[test]
    fn fit_keeps_aspect() {
        assert_eq!(super::fit(7680, 4320, 640, 640), (640, 360));
        assert_eq!(super::fit(640, 360, 1920, 1080), (640, 360));
    }

    fn ffmpeg_exe() -> Option<std::path::PathBuf> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin/ffmpeg.exe");
        p.is_file().then_some(p)
    }

    /// QTGMC の経路（vspipe の y4m。ここでは ffmpeg.exe で代わりに出す）のフレームの時刻が、映像がコンテナの開始より
    /// 遅れて始まるファイルでも、ふつうの経路と同じになる（A7）
    #[test]
    fn qtgmc_path_keeps_container_origin() {
        let Some(ff) = ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_vs_origin_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("late_video.ts");
        // 音声は 0 から、映像は 0.3 秒遅れて始まる .ts
        let st = std::process::Command::new(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-itsoffset", "0.3", "-f", "lavfi", "-i", "testsrc2=size=160x120:rate=25:duration=1.5,format=yuv420p", "-map", "1:v", "-map", "0:a", "-c:v", "mpeg2video", "-c:a", "mp2"])
            .arg(&ts)
            .status()
            .unwrap();
        assert!(st.success());
        let mut normal = VideoDecoder::open(&ts, 160, 120).unwrap();
        let t_normal = normal.next_frame().unwrap().unwrap().pts_secs;
        assert!(t_normal > 0.2, "映像の開始がずれていない: {t_normal}");
        // 同じファイルを QTGMC の経路で読む（スクリプトの代わりに ffmpeg.exe が y4m を出す）
        let mut d = VideoDecoder::open(&ts, 160, 120).unwrap();
        let fps = 25.0;
        let (origin, frames) = {
            let st = d.ictx.stream(d.idx).unwrap();
            crate::vapoursynth::timing(&d.ictx, &st, fps)
        };
        let args: Vec<String> = [ff.to_string_lossy().as_ref(), "-hide_banner", "-loglevel", "error", "-i", ts.to_string_lossy().as_ref(), "-map", "0:v:0", "-f", "yuv4mpegpipe", "-"].iter().map(|s| s.to_string()).collect();
        d.vs = Some(crate::vapoursynth::VsSource { vspipe: Default::default(), script: Default::default(), fps, origin, frames, reader: None, next: 0, test_cmd: Some(args) });
        let t_vs = d.next_frame().unwrap().unwrap().pts_secs;
        let _ = std::fs::remove_dir_all(&dir);
        assert!((t_vs - t_normal).abs() < 0.5 / fps, "QTGMC の経路の時刻 {t_vs} がふつうの経路 {t_normal} と違う");
    }

    /// 経路が対応していない形式は、その形式だけ CPU で読む（経路は止めない。RX 7900 XTX の D3D12VA で MPEG-2 を開いたあと、
    /// HEVC まで CPU で読んでいた）
    #[test]
    fn unsupported_format_skips_only_that_format() {
        crate::init();
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.is_file() {
            return;
        }
        let kinds = crate::hw::kinds_to_try();
        let Ok(d) = VideoDecoder::open_kinds(&p, 320, 180, OutFormat::Rgba, false, &kinds) else { return };
        let Some(kind) = d.hw_kind() else { return };
        let sk = d.stream_kind;
        assert!(crate::hw::mark_unsupported(kind, sk));
        let again = VideoDecoder::open_kinds(&p, 320, 180, OutFormat::Rgba, false, &[kind]).unwrap();
        let skipped = again.hw_kind();
        let other = crate::hw::StreamKind { codec: sk.codec + 1, ..sk };
        let still_tried = crate::hw::kinds_to_try().contains(&kind);
        crate::hw::forget_unsupported(kind, sk);
        assert_eq!(skipped, None, "対応していない形式なのに {} で開いた", kind.label());
        assert!(!crate::hw::is_unsupported(kind, other));
        assert!(still_tried, "{} が経路ごと止められた", kind.label());
        let back = VideoDecoder::open_kinds(&p, 320, 180, OutFormat::Rgba, false, &[kind]).unwrap();
        assert_eq!(back.hw_kind(), Some(kind));
    }

    /// AV1 は、既定のデコーダー (libdav1d) が GPU に対応していなくても、GPU 用のデコーダーで開いて読む（CPU で読んだのと同じ絵）。
    /// AV1 を読めない GPU では、形式だけを覚えて CPU で読む（経路は止めない）
    #[test]
    fn av1_uses_gpu_decoder() {
        crate::init();
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin/ffmpeg.exe");
        // この PC で動く経路だけ (GPU のない PC では、経路の候補はあっても装置を作れない)
        let kinds: Vec<_> = crate::hw::kinds_to_try().into_iter().filter(|k| crate::hw::probe(*k, false).is_ok()).collect();
        if !ff.is_file() || kinds.is_empty() {
            lemonteavideo_core::testsupport::skip_optional("GPU のデコード");
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_av1_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.mp4");
        let st = std::process::Command::new(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30:duration=1,format=yuv420p", "-c:v", "libsvtav1", "-preset", "10"])
            .arg(&p)
            .status()
            .unwrap();
        assert!(st.success());
        let read = |kinds: &[crate::hw::HwKind]| {
            let mut d = VideoDecoder::open_kinds(&p, 640, 360, OutFormat::Rgba, false, kinds).unwrap();
            let v: Vec<RgbaFrame> = std::iter::from_fn(|| d.next_frame().unwrap()).collect();
            (d.hw_kind(), v)
        };
        let cpu = read(&[]).1;
        for k in kinds {
            let opened = VideoDecoder::open_kinds(&p, 640, 360, OutFormat::Rgba, false, &[k]).unwrap().hw_kind();
            assert_eq!(opened, Some(k), "{} で AV1 を開いていない", k.label());
            let (kind, v) = read(&[k]);
            eprintln!("AV1: {} → {}", k.label(), kind.map(|k| k.label()).unwrap_or("CPU"));
            assert_eq!(v.len(), cpu.len());
            for (a, b) in v.iter().zip(&cpu) {
                assert!((a.pts_secs - b.pts_secs).abs() < 1e-3);
                let d: u64 = a.data.iter().zip(&b.data).map(|(x, y)| x.abs_diff(*y) as u64).sum();
                assert!(d as f64 / (a.data.len() as f64) < 6.0, "{}: {}", k.label(), d as f64 / a.data.len() as f64);
            }
            assert!(crate::hw::kinds_to_try().contains(&k), "{} が経路ごと止められた", k.label());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// QTGMC（vspipe）の失敗で、GPU の経路をこのプロセスで止めない（A46）。1 フレームも読めなければ、ふつうの読み方に替える
    #[test]
    fn qtgmc_failure_is_not_gpu_failure() {
        crate::init();
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        if !p.is_file() {
            return;
        }
        let kinds = crate::hw::kinds_to_try();
        let Ok(mut d) = VideoDecoder::open_kinds(&p, 320, 180, OutFormat::Rgba, false, &kinds) else { return };
        let Some(kind) = d.hw_kind() else { return };
        let quiet: Vec<String> = ["cmd", "/c", "rem"].iter().map(|s| s.to_string()).collect();
        d.vs = Some(crate::vapoursynth::VsSource { vspipe: Default::default(), script: Default::default(), fps: 60.0, origin: 0.0, frames: None, reader: None, next: 0, test_cmd: Some(quiet) });
        assert!(d.next_frame().unwrap().is_some() && d.vs.is_none());
        assert!(crate::hw::kinds_to_try().contains(&kind), "{} が GPU の失敗とされた", kind.label());
    }
}

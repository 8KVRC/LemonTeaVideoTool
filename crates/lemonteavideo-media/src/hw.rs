//! ハードウェアデコードと GPU での縮小。経路は 3 つ:
//! - CUDA（NVIDIA。NVDEC + scale_cuda）: 4:2:0 / 4:4:4。GPU の上で出力の形式（yuv420p / yuv444p）にもする。縮小は Lanczos
//! - D3D12VA（+ `d3d12_read`）: Radeon・Intel・NVIDIA。4:2:0（8・10 ビット）だけ。縮小は自前の計算シェーダーで、Lanczos
//!   （FFmpeg の scale_d3d12 = ドライバーの縮小は、Radeon で絵がたまに帯の形に壊れる）
//! - Vulkan（+ scale_vulkan）: 4:2:0（8・10 ビット）だけ。縮小は双線形（scale_vulkan で選べるのは双線形と最近傍だけ）を、
//!   半分ずつ重ねる。GPU の映像の専用回路で読める形式だけ（`on_video_engine`）
//!
//! どの経路も 8K のフレームを CPU に移さず、GPU の上で出力の大きさまで縮小してから取り出す。
//! D3D12VA・Vulkan は縮小した形式（nv12 / p010）のまま取り出し、出力の形式への変換は CPU（小さくしたあとなので軽い）。
//! 4:4:4 は D3D12VA・Vulkan では GPU で扱えない（D3D12VA は GPU でデコードしない、Vulkan は縮小・取り出しで失敗する）ので、次の経路へ回す。
//!
//! 使う経路は全機能共通の設定（設定ファイルの "decode_path"）: 自動（CUDA → D3D12VA → Vulkan の順に、装置を作れた経路）・
//! 各経路だけ・CPU。CPU へ戻すのは 3 段: (1) `probe` で試験用の小さな動画を各経路でデコードし、使えない経路は環境設定で選べなくする
//! （自動でも飛ばす） (2) 素材を開くときに装置を作れない・その形式を扱えないときは次の経路（最後は CPU） (3) 再生中に失敗したら
//! その素材を CPU で開き直す（`VideoDecoder`）。
//!
//! どの GPU で動いたかは `HwPipe::gpu_name` / `gpu_name`（D3D12VA・Vulkan は FFmpeg が装置を作るときの記録から、
//! CUDA はドライバーに問い合わせて）。GPU が 2 枚ある PC の確かめ用に、環境変数 `LEMONTEAVIDEO_DECODE_DEVICE`
//! （GPU の番号。D3D12VA は DXGI のアダプター、Vulkan・CUDA はそれぞれの装置の番号）で使う GPU を選べる。

use crate::{MediaError, Result};
use ff::ffi;
use ffmpeg_next as ff;
use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// デコードの経路の設定
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum DecodePath {
    #[default]
    Auto,
    Cuda,
    D3d12,
    Vulkan,
    Cpu,
}

impl DecodePath {
    pub const ALL: [DecodePath; 5] = [DecodePath::Auto, DecodePath::Cuda, DecodePath::D3d12, DecodePath::Vulkan, DecodePath::Cpu];

    pub fn as_str(self) -> &'static str {
        match self {
            DecodePath::Auto => "auto",
            DecodePath::Cuda => "cuda",
            DecodePath::D3d12 => "d3d12va",
            DecodePath::Vulkan => "vulkan",
            DecodePath::Cpu => "cpu",
        }
    }

    pub fn from_str(s: &str) -> DecodePath {
        DecodePath::ALL.into_iter().find(|p| p.as_str() == s).unwrap_or_default()
    }

    /// 画面に出す名前
    pub fn label(self) -> &'static str {
        match self {
            DecodePath::Auto => tr!("自動"),
            DecodePath::Cuda => "CUDA",
            DecodePath::D3d12 => "DirectX 12",
            DecodePath::Vulkan => "Vulkan",
            DecodePath::Cpu => "CPU",
        }
    }

    /// 試す順の GPU の経路（CPU なら空）
    pub fn order(self) -> &'static [HwKind] {
        match self {
            // どの会社の GPU でも同じ順。1.0.1〜1.1.0 では、Radeon だけ Vulkan が先だった: RX 7900 XTX で、ドライバーの縮小を使う D3D12VA の絵が、
            // たまに帯の形に壊れた（1 万 4 千枚に 24〜36 枚）ので、自前の縮小（`d3d12_read`）を同じ GPU で確かめるまでのこと。
            // 確かめた結果（2026-12-26・12-31）: 2 万枚あまりで 1 枚も壊れず、NVIDIA・Intel と 1 ビットも違わない（ただし 12-26 は、ドライバーの縮小でも
            // 壊れなかった）。Vulkan は、8K を 4 本同時に読むと半分の速さ（2 つある映像の回路を 1 つしか使わないとみられる）で、縮め方も双線形
            DecodePath::Auto => &[HwKind::Cuda, HwKind::D3d12, HwKind::Vulkan],
            DecodePath::Cuda => &[HwKind::Cuda],
            DecodePath::D3d12 => &[HwKind::D3d12],
            DecodePath::Vulkan => &[HwKind::Vulkan],
            DecodePath::Cpu => &[],
        }
    }

    /// GPU の経路そのもの（自動・CPU なら None）
    pub fn kind(self) -> Option<HwKind> {
        match self {
            DecodePath::Cuda => Some(HwKind::Cuda),
            DecodePath::D3d12 => Some(HwKind::D3d12),
            DecodePath::Vulkan => Some(HwKind::Vulkan),
            _ => None,
        }
    }
}

/// GPU の経路
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HwKind {
    Cuda,
    D3d12,
    Vulkan,
}

impl HwKind {
    pub const ALL: [HwKind; 3] = [HwKind::Cuda, HwKind::D3d12, HwKind::Vulkan];

    pub fn label(self) -> &'static str {
        match self {
            HwKind::Cuda => "CUDA",
            HwKind::D3d12 => "DirectX 12",
            HwKind::Vulkan => "Vulkan",
        }
    }

    fn device_type(self) -> ffi::AVHWDeviceType {
        match self {
            HwKind::Cuda => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
            HwKind::D3d12 => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D12VA,
            HwKind::Vulkan => ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_VULKAN,
        }
    }

    /// デコーダーが出す GPU の上のフレームの形式
    fn pix_fmt(self) -> ffi::AVPixelFormat {
        match self {
            HwKind::Cuda => ffi::AVPixelFormat::AV_PIX_FMT_CUDA,
            HwKind::D3d12 => ffi::AVPixelFormat::AV_PIX_FMT_D3D12,
            HwKind::Vulkan => ffi::AVPixelFormat::AV_PIX_FMT_VULKAN,
        }
    }
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

static PATH: AtomicU8 = AtomicU8::new(UNSET);
const UNSET: u8 = u8::MAX;

/// 今の設定。最初に呼ばれたときに設定ファイル（全機能共通）の "decode_path" を読む。
/// 環境変数 LEMONTEAVIDEO_DECODE_PATH（auto / cuda / d3d12va / vulkan / cpu）があればそれを使う（確認用。設定ファイルは変えない）
pub fn path() -> DecodePath {
    if !lemonteavideo_core::edition::GPU {
        return DecodePath::Cpu;
    }
    let v = PATH.load(Ordering::Relaxed);
    if v != UNSET {
        return DecodePath::ALL[v as usize % 5];
    }
    let p = saved_path();
    let _ = PATH.compare_exchange(UNSET, p as u8, Ordering::Relaxed, Ordering::Relaxed);
    DecodePath::ALL[PATH.load(Ordering::Relaxed) as usize % 5]
}

/// 設定を変える（環境設定を変えたとき。保存は呼ぶ側で）。次に開く素材から効く
pub fn set_path(p: DecodePath) {
    PATH.store(p as u8, Ordering::Relaxed);
}

/// 設定ファイルに保存してある設定（なければ自動）
pub fn saved_path() -> DecodePath {
    if let Ok(v) = std::env::var("LEMONTEAVIDEO_DECODE_PATH") {
        return DecodePath::from_str(&v);
    }
    crate::ffmpeg_exe::read_setting("decode_path").and_then(|v| v.as_str().map(DecodePath::from_str)).unwrap_or_default()
}

/// 試すときに使う経路（`probe` で使えないと分かった経路は飛ばす）
pub(crate) fn kinds_to_try() -> Vec<HwKind> {
    let probed = PROBED.lock().unwrap();
    let failed = RUNTIME_FAILED.lock().unwrap();
    let p = path();
    let integrated = p == DecodePath::Auto && INTEGRATED.load(Ordering::Relaxed);
    p.order()
        .iter()
        .copied()
        .filter(|k| !matches!(probed.get(k), Some(Err(_))) && !failed.contains(k) && !(integrated && matches!(k, HwKind::D3d12 | HwKind::Vulkan)))
        .collect()
}

/// 設定や PC のために GPU でデコードしない（どの素材も CPU で読む）なら、その理由。素材によるときは None
pub fn why_cpu() -> Option<&'static str> {
    // NVIDIA の GPU がない PC では、CUDA は試す経路に残っていても使えない
    if kinds_to_try().iter().any(|k| *k != HwKind::Cuda || cuda_name(0).is_some()) {
        return None;
    }
    Some(match path() {
        DecodePath::Cpu => tr!("環境設定の「映像のデコード」が CPU のため"),
        DecodePath::Auto if INTEGRATED.load(Ordering::Relaxed) => tr!("内蔵 GPU で合成しているため (環境設定の「映像のデコード」で DirectX 12 か Vulkan を選ぶと GPU で読みます)"),
        _ => tr!("この PC で使える GPU のデコーダーがないため"),
    })
}

/// 合成（画面の描画）に使う GPU が内蔵 GPU か。内蔵 GPU なら、自動では D3D12VA・Vulkan を使わず CPU で読む
/// （UHD 630 で、D3D12VA で 8K を何本も読みながら同じ GPU で合成すると、空のフレームが出たあと GPU ごと使えなくなり、
/// 画面の描画も止まって落ちた。D3D12VA でも CPU より速くない（8K を 4 本同時に: D3D12VA 23.1 秒、CPU 20.5 秒））。
/// 環境設定で D3D12VA・Vulkan を選んだときはそのまま使う
static INTEGRATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 合成に使う GPU が内蔵 GPU かを知らせる（`lemonteavideo_render::gpu::Gpu` を作るときに呼ぶ）
pub fn set_integrated_gpu(on: bool) {
    INTEGRATED.store(on, Ordering::Relaxed);
}

/// Vulkan で描くと、ドライバーの中で強制終了する GPU か: Intel の第 9 世代の内蔵 GPU（HD Graphics 5xx・6xx、UHD Graphics 6xx、Iris の同じ番号）の
/// Windows のドライバー。UHD 630（ドライバー 31.0.101.2140）で、合成の準備の途中で落ちた（DirectX 12 では問題ない）。
/// この世代は Vulkan でのデコードにも対応していないので、環境設定では選べない。ほかの PC の設定を写したときなどのための守り
pub fn vulkan_crashes(vendor: u32, name: &str) -> bool {
    cfg!(windows) && vendor == 0x8086 && is_gen9(name)
}

/// Intel の第 9 世代の内蔵 GPU（第 6〜10 世代の CPU のもの）の名前か。次の世代からは、UHD Graphics 7xx・数字のない名前・Arc
fn is_gen9(name: &str) -> bool {
    let Some((_, no)) = name.split_once("Graphics ") else { return false };
    let no: String = no.trim_start_matches('P').chars().take_while(|c| c.is_ascii_digit()).collect();
    no.len() == 3 && (no.starts_with('5') || no.starts_with('6'))
}

/// 合成に使う GPU（名前, ベンダーの番号, 装置の番号）。GPU が 2 つ以上ある PC で、D3D12VA・Vulkan のデコードを同じ GPU で開くため
static RENDER_GPU: Mutex<Option<(String, u32, u32)>> = Mutex::new(None);

/// 合成に使う GPU が内蔵 GPU か（`set_integrated_gpu` で知らされたもの。知らされていなければ false）
pub fn integrated_gpu() -> bool {
    INTEGRATED.load(Ordering::Relaxed)
}

/// 合成に使う GPU を知らせる（内蔵 GPU かも。`set_integrated_gpu`）。知らせないと、D3D12VA は最初の GPU（内蔵のことが多い）で開かれ、
/// 単体の GPU で合成しているのに内蔵 GPU で読んでしまう
pub fn set_render_gpu(name: &str, vendor: u32, device: u32, integrated: bool) {
    *RENDER_GPU.lock().unwrap() = Some((name.to_string(), vendor, device));
    set_integrated_gpu(integrated);
}

/// 合成に使う GPU の名前（知らせていなければ None）
pub fn render_gpu_name() -> Option<String> {
    RENDER_GPU.lock().unwrap().as_ref().map(|g| g.0.clone())
}

/// 合成に使う GPU を、FFmpeg に渡す装置の指定にする: D3D12VA は DXGI の番号、Vulkan は名前
fn render_gpu_device(kind: HwKind) -> Option<String> {
    let (name, vendor, device) = RENDER_GPU.lock().unwrap().clone()?;
    match kind {
        HwKind::D3d12 => crate::vram::dxgi_index(vendor, device).map(|i| i.to_string()),
        HwKind::Vulkan => Some(name).filter(|n| !n.trim().is_empty() && !n.starts_with(|c: char| c.is_ascii_digit())),
        HwKind::Cuda => None,
    }
}

/// 読んでいる途中で失敗した経路（空のフレーム・FFmpeg のエラーなど）。このプロセスでは、以後に開く素材にこの経路を使わない。
/// UHD 630 の D3D12VA で、複数の素材を同時に読むと空のフレームやエラーが繰り返し出て、そのあと GPU ごと使えなくなった
/// （画面の描画・合成の装置も止まる）ので、1 度目で止める
static RUNTIME_FAILED: std::sync::LazyLock<Mutex<std::collections::HashSet<HwKind>>> = std::sync::LazyLock::new(|| Mutex::new(Default::default()));

/// 読んでいる途中でこの経路が失敗したことを覚える（初めてなら true）
pub(crate) fn mark_runtime_failure(kind: HwKind) -> bool {
    RUNTIME_FAILED.lock().unwrap().insert(kind)
}

/// 素材の形式（コーデック・画素の形式・4096 を超える大きさか）。経路がその形式に対応していないことを覚えるときの鍵
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct StreamKind {
    pub codec: i32,
    pub format: i32,
    pub large: bool,
}

/// 経路が対応していなかった形式（FFmpeg が GPU での準備に失敗してソフトウェアのデコードに切り替えたもの）。
/// RX 7900 XTX の D3D12VA は MPEG-2 を読めない。経路ごと止めると、そのあとの HEVC なども CPU で読むことになるので、
/// 経路ごとではなく、その形式だけ以後は CPU で読む
static UNSUPPORTED: std::sync::LazyLock<Mutex<std::collections::HashSet<(HwKind, StreamKind)>>> = std::sync::LazyLock::new(|| Mutex::new(Default::default()));

/// この経路がこの形式に対応していなかったことを覚える（初めてなら true）
pub(crate) fn mark_unsupported(kind: HwKind, s: StreamKind) -> bool {
    UNSUPPORTED.lock().unwrap().insert((kind, s))
}

/// 覚えた「対応していない」を消す（試験用）
#[cfg(test)]
pub(crate) fn forget_unsupported(kind: HwKind, s: StreamKind) {
    UNSUPPORTED.lock().unwrap().remove(&(kind, s));
}

/// この経路がこの形式に対応していないと分かっているか
pub(crate) fn is_unsupported(kind: HwKind, s: StreamKind) -> bool {
    UNSUPPORTED.lock().unwrap().contains(&(kind, s))
}

// ---------------------------------------------------------------------------
// 使えるかの確かめ（試験用の小さな動画を同梱の ffmpeg で作ってデコードする）
// ---------------------------------------------------------------------------

static PROBED: std::sync::LazyLock<Mutex<HashMap<HwKind, std::result::Result<(), String>>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 試験用の動画（HEVC か H.264、4:2:0 8 ビット、1280x720 の 4 フレーム。%LOCALAPPDATA%\lemonteavideo\decode_test.mp4）。
/// なければ ffmpeg.exe（ソフトウェアのエンコーダー）で作る
pub fn test_clip() -> std::result::Result<PathBuf, String> {
    let dir = lemonteavideo_core::dirs::local().ok_or(tr!("LOCALAPPDATA がありません"))?.join("lemonteavideo");
    let p = dir.join("decode_test.mp4");
    if p.exists() {
        return Ok(p);
    }
    let _ = std::fs::create_dir_all(&dir);
    let ffmpeg = crate::ffmpeg_exe::find();
    let tmp = dir.join("decode_test.tmp.mp4");
    let mut last = String::new();
    // ソフトウェアのエンコーダーを順に（GPL 版の ffmpeg なら x265、同梱の ffmpeg は OpenH264、最後に kvazaar）
    for enc in ["libx265", "libopenh264", "libkvazaar"] {
        let mut cmd = std::process::Command::new(&ffmpeg);
        crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30", "-frames:v", "4", "-c:v", enc, "-pix_fmt", "yuv420p"]).arg(&tmp);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        match cmd.output() {
            Ok(o) if o.status.success() && tmp.exists() => {
                std::fs::rename(&tmp, &p).map_err(|e| e.to_string())?;
                return Ok(p);
            }
            Ok(o) => last = String::from_utf8_lossy(&o.stderr).trim().to_string(),
            Err(e) => last = format!("{}: {e}", ffmpeg.display()),
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err(tf!("試験用の動画を作れません: {last}"))
}

/// その経路で、試験用の動画を実際にデコードして縮小できるか（結果は覚えておく。`force` なら試し直す）
pub fn probe(kind: HwKind, force: bool) -> std::result::Result<(), String> {
    if !force {
        if let Some(r) = PROBED.lock().unwrap().get(&kind) {
            return r.clone();
        }
    }
    // 試験用の動画を作れないのは GPU のせいではないので、「使えない」とは覚えない
    let clip = test_clip()?;
    let r = (|| {
        let mut d = crate::video::VideoDecoder::open_kinds(&clip, 320, 180, crate::video::OutFormat::Yuv420p, false, &[kind]).map_err(|e| e.to_string())?;
        if d.hw_kind() != Some(kind) {
            let avoided = crashes(ffi::AVCodecID::AV_CODEC_ID_H264, kind, gpu_name(kind).as_deref());
            return Err(if avoided { tr!("この GPU では、絵が壊れたり止まったりするので使いません") } else { tr!("装置を作れません") }.to_string());
        }
        let mut n = 0;
        while let Some(f) = d.next_frame().map_err(|e| e.to_string())? {
            if (f.width, f.height) != (320, 180) {
                return Err(tf!("縮小できません ({}x{})", f.width, f.height));
            }
            n += 1;
        }
        if d.hw_frames == 0 || d.hw_kind() != Some(kind) {
            return Err(tr!("GPU でデコードできません").to_string());
        }
        if n == 0 {
            return Err(tr!("フレームを読めません").to_string());
        }
        // 3 本を同時に開いて交互に読む（マルチカメラと同じ使い方。UHD 630 の D3D12VA は 1 本なら読めるが、
        // 同時に読むと空のフレームやエラーが出た）。空のフレーム・エラーで CPU に開き直したら使えないとみなす
        let mut ds = Vec::new();
        for _ in 0..3 {
            ds.push(crate::video::VideoDecoder::open_kinds(&clip, 320, 180, crate::video::OutFormat::Rgba, false, &[kind]).map_err(|e| e.to_string())?);
        }
        let mut live = ds.len();
        while live > 0 {
            live = 0;
            for d in &mut ds {
                if d.next_frame().map_err(|e| e.to_string())?.is_some() {
                    live += 1;
                }
            }
        }
        if ds.iter().any(|d| d.hw_kind() != Some(kind)) {
            return Err(tr!("3 本を同時に読むと GPU でデコードできません").to_string());
        }
        Ok(())
    })();
    PROBED.lock().unwrap().insert(kind, r.clone());
    r
}

/// 確かめた結果（まだなら None）
pub fn probed(kind: HwKind) -> Option<std::result::Result<(), String>> {
    PROBED.lock().unwrap().get(&kind).cloned()
}

// ---------------------------------------------------------------------------
// CUDA の縮小（scale_cuda）の準備
// ---------------------------------------------------------------------------

/// scale_cuda の中身は、GPU のドライバーがその PC 向けに翻訳してから使う。結果は %APPDATA%\NVIDIA\ComputeCache に残るが、
/// 初めて使うとき（と、ドライバーの更新などで結果が使えないとき）は 7 秒ほどかかり（RTX 5090 の PC で測った値）、その間は
/// 再生しても映像が出なかった。起動したときに裏で済ませ（`warm_up_cuda`）、済む前のプレビューは CPU で縮める（`with_quick_start`）
mod scaler {
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, PartialEq)]
    enum State {
        /// 裏での準備を始めていない（コマンドラインなど。今までどおり、使うときに翻訳される）
        Idle,
        Working(Instant),
        Done,
    }
    static STATE: Mutex<State> = Mutex::new(State::Idle);
    static CV: Condvar = Condvar::new();
    /// プレビューが準備を待つ長さ（始めてから）。翻訳の結果が残っていれば、この間に終わる
    const PATIENCE: Duration = Duration::from_millis(500);

    /// 準備を始める。もう始めていれば None。戻り値を捨てると（途中で失敗しても）終わったことになる
    pub fn begin() -> Option<Working> {
        let mut s = STATE.lock().unwrap();
        if *s != State::Idle {
            return None;
        }
        *s = State::Working(Instant::now());
        Some(Working)
    }

    pub struct Working;

    impl Drop for Working {
        fn drop(&mut self) {
            *STATE.lock().unwrap() = State::Done;
            CV.notify_all();
        }
    }

    /// 裏での準備の途中か
    pub fn working() -> bool {
        matches!(*STATE.lock().unwrap(), State::Working(_))
    }

    /// 裏での準備の途中なら終わるまで待つ。`quick` なら少しだけ待つ。終わっていれば（始めていないときも）true
    pub fn wait(quick: bool) -> bool {
        let mut s = STATE.lock().unwrap();
        while let State::Working(t) = *s {
            if !quick {
                s = CV.wait(s).unwrap();
                continue;
            }
            let left = PATIENCE.saturating_sub(t.elapsed());
            if left.is_zero() {
                return false;
            }
            s = CV.wait_timeout(s, left).unwrap().0;
        }
        true
    }
}

/// CUDA の縮小の準備を裏で始める（アプリの起動のとき。設定と画面の GPU を知らせたあと）。CUDA を使わない設定・PC では何もしない
pub fn warm_up_cuda() {
    if kinds_to_try().first() != Some(&HwKind::Cuda) {
        return;
    }
    let Some(w) = scaler::begin() else { return };
    // スレッドを作れなければ w はここで捨てられ、「終わった」になる（使うときに翻訳される）
    let _ = std::thread::Builder::new().name("cuda warm up".into()).spawn(move || {
        let _w = w;
        let t = std::time::Instant::now();
        match load_cuda_scaler() {
            Ok(true) if t.elapsed().as_secs() >= 1 => eprintln!("CUDA の縮小の準備: {:.1} 秒", t.elapsed().as_secs_f64()),
            Ok(_) => {}
            Err(e) => eprintln!("CUDA の縮小の準備に失敗しました (使うときにもう一度試します): {e}"),
        }
    });
}

/// 小さなフレームの入れ物で scale_cuda のグラフを作る（作るときに翻訳・読み込みが行われる）。CUDA がなければ false
fn load_cuda_scaler() -> Result<bool> {
    crate::init();
    // SAFETY: 作った装置・フレームの入れ物は、どの道でも最後に参照を外す。グラフは自分の参照を持つ
    unsafe {
        // 翻訳している間は、その context を使う処理がすべて待たされる。デコーダーと共用の context では行わない（初めて使う PC で、
        // 準備の 7 秒ほどの間、プレビューが動かなかった）。翻訳の結果はドライバーが残すので、共用の context ではすぐに読み込める
        let Some((mut dev, gpu)) = create_device(HwKind::Cuda, true) else { return Ok(false) };
        let mut fc = ffi::av_hwframe_ctx_alloc(dev);
        let mut r = Err(MediaError::Other("av_hwframe_ctx_alloc".into()));
        if !fc.is_null() {
            let c = (*fc).data as *mut ffi::AVHWFramesContext;
            (*c).format = HwKind::Cuda.pix_fmt();
            (*c).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*c).width = 640;
            (*c).height = 360;
            let e = ffi::av_hwframe_ctx_init(fc);
            r = if e < 0 {
                Err(MediaError::Other(format!("av_hwframe_ctx_init: {e}")))
            } else {
                let mut f = ff::frame::Video::empty();
                (*f.as_mut_ptr()).format = HwKind::Cuda.pix_fmt() as i32;
                (*f.as_mut_ptr()).width = 640;
                (*f.as_mut_ptr()).height = 360;
                (*f.as_mut_ptr()).hw_frames_ctx = ffi::av_buffer_ref(fc);
                LIVE.fetch_add(1, Ordering::Relaxed); // HwPipe の Drop で減る
                let out = crate::video::OutFormat::Yuv420p;
                let mut p = HwPipe { kind: HwKind::Cuda, codec: ptr::null(), device: ffi::av_buffer_ref(dev), graph: None, wide: None, direct: None, staging: Default::default(), no_direct: true, gains: Default::default(), gpu_graph: None, out_w: 320, out_h: 180, out, full: false, csp: ffi::AVColorSpace::AVCOL_SPC_UNSPECIFIED, keep444: false, matrix: Default::default(), processed: 0, gpu, quick: false, stopgap: false, #[cfg(all(windows, not(ltv_legacy)))] own: Default::default() };
                p.build_graph_as(&f, ff::Rational(1, 30), false).map(|_| true)
            };
            ffi::av_buffer_unref(&mut fc);
        }
        ffi::av_buffer_unref(&mut dev);
        r
    }
}

/// `f` の間にこのスレッドで開くデコーダーは、CUDA の縮小の準備（`warm_up_cuda`）が済む前なら、その間だけ CPU で縮めて
/// すぐに絵を出す（プレビュー用。書き出しは、途中で縮め方が変わらないように準備を待つ）
pub fn with_quick_start<T>(f: impl FnOnce() -> T) -> T {
    let prev = QUICK.with(|q| q.replace(true));
    let r = f();
    QUICK.with(|q| q.set(prev));
    r
}

/// このスレッドで開くデコーダーは、ずっと `with_quick_start` と同じにする（プレビューの合成のスレッド）
pub fn quick_start_thread() {
    QUICK.with(|q| q.set(true));
}

// ---------------------------------------------------------------------------
// デコーダーに付ける GPU の処理
// ---------------------------------------------------------------------------

/// 素材の形式（どの経路で扱えるかの判断に使う）
#[derive(Clone, Copy, Debug)]
pub struct SrcInfo {
    /// 4:4:4（I444 など）
    pub yuv444: bool,
    /// 4:2:0（8〜10 ビット）
    pub yuv420: bool,
}

pub struct HwPipe {
    kind: HwKind,
    /// 開くデコーダー（`hw_decoder`）
    codec: *const ffi::AVCodec,
    device: *mut ffi::AVBufferRef,
    graph: Option<ff::filter::Graph>,
    /// グラフから出てくる 16 ビットのフレームを、8 ビットに丸めて渡す（`crate::narrow`）。Some は、そのフレームの入れ物
    wide: Option<ff::frame::Video>,
    /// `take_pinned` の、GPU の上だけで縮小・形式の変換をするグラフと、できる形式・受ける page-locked のメモリー
    direct: Option<(ff::filter::Graph, ff::format::Pixel)>,
    staging: crate::gpu_share::Staging,
    /// この素材・出力では `take_pinned` を使えない
    no_direct: bool,
    /// 16 ビットの RGBA で取り出したあとに掛ける数（`exact_rgb`）
    gains: crate::exact_rgb::Gains,
    /// 共有の経路（`process_gpu`）の、GPU の上だけで縮小・形式の変換をするグラフ（CPU へは取り出さない）
    gpu_graph: Option<ff::filter::Graph>,
    out_w: u32,
    out_h: u32,
    out: crate::video::OutFormat,
    /// 素材がフルレンジ（`video::is_full_range`。グラフを作ったときのもの。途中で変わったら作り直す）
    full: bool,
    /// 素材の YUV の行列（同じく、グラフを作ったときのもの。`video::graph_color_space`）
    csp: ffi::AVColorSpace,
    /// 途中の色差を 4:4:4 で扱う（CUDA で、素材が 4:4:4 か、出力が 4:4:4・4:2:2 のとき。4:2:0 にすると色差の解像度が落ちる）
    keep444: bool,
    pub matrix: crate::video::Matrix,
    /// GPU で処理した枚数（試験用の失敗に使う）
    processed: u64,
    /// 使っている GPU の名前（分からなければ None）
    gpu: Option<String>,
    /// CUDA の縮小の準備が済む前は CPU で縮める（`with_quick_start`）
    quick: bool,
    /// 今のグラフは、準備が済むまでの、CPU で縮めるもの
    stopgap: bool,
    /// D3D12VA のフレームの取り出し（`process_d3d12`）
    #[cfg(all(windows, not(ltv_legacy)))]
    own: OwnRead,
}

/// D3D12VA のフレームの取り出しに使うもの
#[cfg(all(windows, not(ltv_legacy)))]
struct OwnRead {
    way: crate::d3d12_read::Way,
    reader: Option<crate::d3d12_read::Reader>,
    /// 取り出した NV12 / P010 の絵（使い回す）
    taken: ff::frame::Video,
}

#[cfg(all(windows, not(ltv_legacy)))]
impl Default for OwnRead {
    fn default() -> Self {
        OwnRead { way: crate::d3d12_read::way(), reader: None, taken: ff::frame::Video::empty() }
    }
}

// ---------------------------------------------------------------------------
// どの GPU で動いたか
// ---------------------------------------------------------------------------

thread_local! {
    /// このスレッドで FFmpeg の記録を集めている間だけ Some
    static CAPTURE: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// 経路ごとに、最後に装置を作った GPU の名前
static GPU_NAMES: Mutex<Option<HashMap<HwKind, String>>> = Mutex::new(None);

/// FFmpeg の記録を受け取る（集めている間だけ行にして取っておき、いつもどおり既定の出力にも渡す）
#[cfg(all(windows, not(ltv_legacy)))]
unsafe extern "C" fn log_hook(avcl: *mut std::ffi::c_void, level: std::ffi::c_int, fmt: *const std::ffi::c_char, vl: ffi::va_list) {
    if level <= ffi::AV_LOG_VERBOSE {
        let _ = CAPTURE.try_with(|c| {
            if let Ok(mut c) = c.try_borrow_mut() {
                if let Some(v) = c.as_mut() {
                    let mut buf = [0 as std::ffi::c_char; 1024];
                    let mut prefix = 1;
                    // Windows の va_list はポインターなので、ここで読んでも既定の出力に同じものを渡せる
                    if unsafe { ffi::av_log_format_line2(avcl, level, fmt, vl, buf.as_mut_ptr(), buf.len() as std::ffi::c_int, &mut prefix) } >= 0 {
                        v.push(unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().trim().to_string());
                    }
                }
            }
        });
    }
    unsafe { ffi::av_log_default_callback(avcl, level, fmt, vl) };
}

thread_local! {
    /// このスレッドで作る装置の GPU の番号（`with_device`。`LEMONTEAVIDEO_DECODE_DEVICE` より優先）
    static DEVICE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    /// このスレッドで作る CUDA の装置を、その GPU の primary context にする（`with_primary_context`）
    static PRIMARY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// このスレッドで開くデコーダーは、CUDA の縮小の準備を待たない（`with_quick_start`）
    static QUICK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f` の間にこのスレッドで開く CUDA のデコーダーを、GPU の primary context で動かす（`gpu_share`: 共有の画像を取り込んだ
/// context と同じにして、タイルのフレームから直接写せるようにする）
pub(crate) fn with_primary_context<T>(f: impl FnOnce() -> T) -> T {
    let prev = PRIMARY.with(|p| p.replace(true));
    let r = f();
    PRIMARY.with(|p| p.set(prev));
    r
}

/// `f` の間にこのスレッドで開くデコーダーを、`index` 番の GPU で開く（None なら変えない）。タイルを GPU ごとに割り当てるとき用
pub fn with_device<T>(index: Option<u32>, f: impl FnOnce() -> T) -> T {
    let prev = DEVICE.with(|d| d.replace(index.or(d.get())));
    let r = f();
    DEVICE.with(|d| d.set(prev));
    r
}

/// Vulkan で、GPU とメモリの間を写すとき、メモリを GPU から直に見えるようにする（host import）のをやめるか。None なら FFmpeg の決めたとおり
/// （NVIDIA はやめる。ほかの GPU は使う）。測って比べるための切り替えで、環境変数 LEMONTEAVIDEO_VULKAN_IMPORT（1 = 使う、0 = やめる）だけ。
///
/// Windows の Radeon では、これがとても遅いという報告がある（FFmpeg の PR 24816。1920x1080 を送る測定で、108 → 525 fps。もう 1 つの原因の
/// VK_KHR_maintenance11 は、FFmpeg の側でないと止められない）。RX 7900 XTX で、Vulkan で 8K を 4 本読む速さが DirectX 12 の半分だったことと
/// 関係があるかは分からない（小さく縮めてから取り出すので、写す量は少ない）。同じ PR には、大きな絵では逆に遅くなるという測定（Mesa）もあるので、
/// 本物の Radeon で測るまでは変えない（scripts/radeon_test）
fn vulkan_avoid_import() -> Option<bool> {
    match std::env::var("LEMONTEAVIDEO_VULKAN_IMPORT").ok()?.trim() {
        "0" => Some(true),
        "1" => Some(false),
        _ => None,
    }
}

/// 装置を作る（`with_device` の番号か、`LEMONTEAVIDEO_DECODE_DEVICE` があればその番号の GPU）。作れたら装置と GPU の名前。
/// `alone` なら、CUDA の context をデコーダーと共用しない
unsafe fn create_device(kind: HwKind, alone: bool) -> Option<(*mut ffi::AVBufferRef, Option<String>)> {
    #[cfg(all(windows, not(ltv_legacy)))]
    {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| unsafe { ffi::av_log_set_callback(Some(log_hook)) });
    }
    let device = DEVICE
        .with(|d| d.get())
        .map(|i| i.to_string())
        .or_else(|| std::env::var("LEMONTEAVIDEO_DECODE_DEVICE").ok())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| render_gpu_device(kind))
        .and_then(|s| std::ffi::CString::new(s.trim()).ok());
    let mut dev: *mut ffi::AVBufferRef = ptr::null_mut();
    let must = PRIMARY.with(|p| p.get());
    CAPTURE.with(|c| *c.borrow_mut() = Some(Vec::new()));
    // CUDA は、どのデコーダーも GPU の primary context（FFmpeg の CUDA の装置の "primary_ctx"）で動かす。デコーダーごとに context を
    // 作ると、それだけで GPU のメモリを 0.3 GB ずつ使い、カメラの多いマルチカメラで足りなくなる
    // ほかの部品が先に別の待ち方で使い始めていて使えないときだけ、自分用の context で
    for primary in if kind == HwKind::Cuda && (must || !(own_context() || alone)) { &[true, false][..] } else { &[false] } {
        let mut opts: *mut ffi::AVDictionary = ptr::null_mut();
        if *primary {
            unsafe { ffi::av_dict_set(&mut opts, c"primary_ctx".as_ptr(), c"1".as_ptr(), 0) };
        }
        if let Some(avoid) = (kind == HwKind::Vulkan).then(vulkan_avoid_import).flatten() {
            unsafe { ffi::av_dict_set(&mut opts, c"avoid_host_import".as_ptr(), if avoid { c"1" } else { c"0" }.as_ptr(), 0) };
        }
        let r = unsafe { ffi::av_hwdevice_ctx_create(&mut dev, kind.device_type(), device.as_ref().map_or(ptr::null(), |d| d.as_ptr()), opts, 0) };
        unsafe { ffi::av_dict_free(&mut opts) };
        if r < 0 {
            dev = ptr::null_mut();
        }
        if !dev.is_null() || must {
            break;
        }
    }
    let lines = CAPTURE.with(|c| c.borrow_mut().take()).unwrap_or_default();
    if dev.is_null() {
        return None;
    }
    WORKED.fetch_or(1 << kind as u8, Ordering::Relaxed);
    let name = match kind {
        HwKind::Cuda => cuda_name(device.as_ref().and_then(|d| d.to_str().ok()?.parse().ok()).unwrap_or(0)),
        _ => parse_gpu_name(&lines),
    };
    if let Some(n) = &name {
        GPU_NAMES.lock().unwrap().get_or_insert_with(HashMap::new).insert(kind, n.clone());
    }
    Some((dev, name))
}

/// `LEMONTEAVIDEO_CUDA_CONTEXT=own` なら、CUDA のデコーダーごとに context を作る（比べるとき）
fn own_context() -> bool {
    std::env::var("LEMONTEAVIDEO_CUDA_CONTEXT").is_ok_and(|v| v == "own")
}

/// 一度でも装置を作れた経路（`HwKind` の番号のビット）
static WORKED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// GPU の経路を付けられなかった理由（`HwPipe::attach`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoHw {
    /// この素材を扱えない・この PC にない経路。次の経路を試す
    Unfit,
    /// GPU のメモリが足りない。どの経路も同じメモリを使うので、CPU で読む
    /// （FFmpeg の D3D12VA は、準備の途中でメモリが足りなくなると、片付けで落ちる。`ff_d3d12va_decode_uninit`）
    Full,
}

/// GPU のメモリに、`w` x `h` のデコーダーをもう 1 本開く空きがあるか（調べられなければ、あるとみなす）
fn has_room(w: i32, h: i32) -> bool {
    crate::vram::query(None).is_none_or(|v| v.free() >= crate::vram::decoder_bytes(w.max(0) as u32, h.max(0) as u32) / 2 + (256 << 20))
}

/// FFmpeg の記録から GPU の名前を読む:
/// D3D12VA は「Using device 10de:2b85 (NVIDIA GeForce RTX 5090).」、Vulkan は「Device 0 selected: NVIDIA GeForce RTX 5090 (discrete) (0x2b85)」
fn parse_gpu_name(lines: &[String]) -> Option<String> {
    for l in lines {
        if let Some(i) = l.find("Using device ") {
            let rest = &l[i + "Using device ".len()..];
            if let (Some(a), Some(b)) = (rest.find('('), rest.rfind(')')) {
                if a < b {
                    return Some(rest[a + 1..b].to_string());
                }
            }
        }
        if let Some(i) = l.find(" selected: ") {
            let rest = &l[i + " selected: ".len()..];
            let end = rest.rfind(" (0x").unwrap_or(rest.len());
            return Some(rest[..end].trim().to_string());
        }
    }
    None
}

/// CUDA の `index` 番の GPU の名前（ドライバーの nvcuda.dll に問い合わせる）
#[cfg(windows)]
fn cuda_name(index: i32) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    type CuInit = unsafe extern "system" fn(u32) -> i32;
    type CuDeviceGet = unsafe extern "system" fn(*mut i32, i32) -> i32;
    type CuDeviceGetName = unsafe extern "system" fn(*mut std::ffi::c_char, i32, i32) -> i32;
    unsafe {
        let h = crate::dll_search::load_system("nvcuda.dll");
        if h.is_null() {
            return None;
        }
        let init: CuInit = std::mem::transmute(GetProcAddress(h, c"cuInit".as_ptr() as *const u8)?);
        let get: CuDeviceGet = std::mem::transmute(GetProcAddress(h, c"cuDeviceGet".as_ptr() as *const u8)?);
        let name: CuDeviceGetName = std::mem::transmute(GetProcAddress(h, c"cuDeviceGetName".as_ptr() as *const u8)?);
        if init(0) != 0 {
            return None;
        }
        let mut d = 0;
        if get(&mut d, index) != 0 {
            return None;
        }
        let mut buf = [0 as std::ffi::c_char; 256];
        if name(buf.as_mut_ptr(), buf.len() as i32, d) != 0 {
            return None;
        }
        Some(std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned())
    }
}

#[cfg(not(windows))]
fn cuda_name(_index: i32) -> Option<String> {
    None
}

/// その経路で最後に装置を作った GPU の名前（まだ作っていない・分からなければ None）
pub fn gpu_name(kind: HwKind) -> Option<String> {
    GPU_NAMES.lock().unwrap().as_ref()?.get(&kind).cloned()
}

/// 開いている GPU のデコーダーの数（確認用。`LEMONTEAVIDEO_DEBUG_DECODE` で表示する）
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// 開いている GPU のデコーダーの数
pub fn live_count() -> usize {
    LIVE.load(Ordering::Relaxed)
}

impl Drop for HwPipe {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        self.graph = None;
        self.gpu_graph = None;
        self.direct = None;
        unsafe { ffi::av_buffer_unref(&mut self.device) };
    }
}

/// 経路 `kind` で、GPU の映像の専用回路で読む形式か。FFmpeg の Vulkan には、専用回路のない形式（FFV1・ProRes など）を GPU の計算
/// （シェーダー）で読むものもあり、CPU よりずっと遅いうえに GPU を占有し続ける（RTX 5090 で 640x360 の FFV1 が 1 秒に 24 フレーム、
/// CPU なら 300。4 本並べて途中で止めたら、GPU が応答しなくなって画面が映らなくなった。2026-12-25）ので使わない
fn on_video_engine(id: ffi::AVCodecID, kind: HwKind) -> bool {
    use ffi::AVCodecID::{AV_CODEC_ID_AV1, AV_CODEC_ID_H264, AV_CODEC_ID_HEVC, AV_CODEC_ID_VP9};
    kind != HwKind::Vulkan || matches!(id, AV_CODEC_ID_H264 | AV_CODEC_ID_HEVC | AV_CODEC_ID_AV1 | AV_CODEC_ID_VP9)
}

/// 読もうとすると、落ちる・止まる・絵が壊れる組み合わせか（CPU で読む）。Windows の Intel の GPU で:
/// - Vulkan で AV1（UHD 770、ドライバー 32.0.101.7095。ffmpeg だけで読んでも落ちる。DirectX 12 では読める）
/// - 第 9 世代の内蔵 GPU の DirectX 12（UHD 630、ドライバー 31.0.101.2140。8K を 2 本同時に読むと、6 回のうちに、
///   空の絵・違う絵・落ちる・止まる、が出た。CPU で読むほうが 2 倍近く速くもある。ドライバーの更新はもうない）
pub(crate) fn crashes(id: ffi::AVCodecID, kind: HwKind, gpu: Option<&str>) -> bool {
    let Some(gpu) = gpu.filter(|g| cfg!(windows) && g.contains("Intel")) else { return false };
    match kind {
        HwKind::Vulkan => id == ffi::AVCodecID::AV_CODEC_ID_AV1,
        HwKind::D3d12 => is_gen9(gpu),
        HwKind::Cuda => false,
    }
}

/// コーデック `id` のデコーダーのうち、経路 `kind` に対応しているもの
fn hw_decoder(id: ffi::AVCodecID, kind: HwKind) -> Option<*const ffi::AVCodec> {
    if !on_video_engine(id, kind) {
        return None;
    }
    // SAFETY: FFmpeg に登録されているコーデックの一覧を読むだけ
    unsafe {
        let mut it = ptr::null_mut();
        loop {
            let c = ffi::av_codec_iterate(&mut it);
            if c.is_null() {
                return None;
            }
            if (*c).id != id || ffi::av_codec_is_decoder(c) == 0 {
                continue;
            }
            for i in 0.. {
                let cfg = ffi::avcodec_get_hw_config(c, i);
                if cfg.is_null() {
                    break;
                }
                if (*cfg).device_type == kind.device_type() && ((*cfg).methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32) != 0 {
                    return Some(c);
                }
            }
        }
    }
}

/// CUDA の縮小のフィルタ（Lanczos）`iw` x `ih` → `w` x `h`。scale_cuda は一度に縮められる倍率に上限がある（フィルタの幅 256。
/// 8192 → 192 は通り、160 は断られる）。超えるとき（32K のタイルをサムネイルにするなど）は、先に出力の 8 倍まで縮めてから縮める
pub fn cuda_scale(iw: u32, ih: u32, w: u32, h: u32, format: &str) -> String {
    const MAX: u32 = 42;
    let one = |w: u32, h: u32| format!("scale_cuda=w={w}:h={h}:interp_algo=lanczos:format={format}");
    let (mut w1, mut h1) = (w.max(1), h.max(1));
    let mut s = one(w, h);
    while iw > w1 * MAX || ih > h1 * MAX {
        (w1, h1) = ((w1 * 8).next_multiple_of(2).min(iw), (h1 * 8).next_multiple_of(2).min(ih));
        s = format!("{},{s}", one(w1, h1));
    }
    s
}

/// Vulkan で、GPU の上に作る絵の大きさの刻み（横, 縦）。NVIDIA のドライバーは、映像の回路でも使える絵をこの倍数に切り上げて作り、
/// `scale_vulkan` は切り上げた大きさを絵の大きさとみなす。倍数でない大きさに縮めると、絵が少し引き伸ばされて、右と下の端が切れる
/// （1920x1080 なら、縦に 0.7 % 伸びて、下の 8 行がなくなる）
const VULKAN_GRID: (u32, u32) = (64, 16);

/// Vulkan の縮小のフィルタ（双線形）`from` → `to` と、できる大きさ（`to` 以上の、`VULKAN_GRID` の倍数。残りは、取り出してから CPU で合わせる）。
/// 同じ大きさなら、フィルタはいらない（空）。
/// 双線形は 1 点につき元の 2 x 2 画素しか見ないので、一度に半分より小さくすると間の画素を飛ばし、細かい模様がちらつく。半分ずつ重ねて縮める
fn vulkan_scale(from: (u32, u32), to: (u32, u32)) -> (Vec<String>, (u32, u32)) {
    if from == to {
        return (Vec::new(), to);
    }
    let (w, h) = (to.0.next_multiple_of(VULKAN_GRID.0), to.1.next_multiple_of(VULKAN_GRID.1));
    let (mut cw, mut ch) = from;
    let mut steps = Vec::new();
    while cw > w * 2 || ch > h * 2 {
        let half = |c: u32, to: u32, grid: u32| if c > to * 2 { (c / 2).next_multiple_of(grid) } else { to };
        (cw, ch) = (half(cw, w, VULKAN_GRID.0), half(ch, h, VULKAN_GRID.1));
        steps.push((cw, ch));
    }
    if steps.last() != Some(&(w, h)) {
        steps.push((w, h));
    }
    (steps.iter().map(|(w, h)| format!("scale_vulkan=w={w}:h={h}:scaler=bilinear,")).collect(), (w, h))
}

/// デコーダーの画像を余分に持たない大きさか（`lean`）
pub(crate) fn is_lean(w: u32, h: u32) -> bool {
    lean::applies(w as _, h as _)
}

/// 8K より大きいフレーム（16K・32K のタイル）を NVDEC で読むときの、GPU のメモリの節約（docs/HIGH_RES_16K_32K.md の 6.14）。
/// FFmpeg は、参照に要る枚数（+ 2 枚）のほかに、いつも 3 枚余分にデコーダーの画像を確保する。8192x8192 のタイル 8 枚では 2 GB を超える。
/// `hw_frames_ctx` を自分で用意すると余分は付かないが、そのままだと、デコード中のフレームにも（使わない）CUDA のメモリが
/// 割り当てられるので、`get_buffer2` で中身のない入れ物を渡す（FFmpeg の中の、既定のときの仮の置き場と同じ形）。
/// 8K までの素材と、用意できなかったときは、FFmpeg の既定のまま
mod lean {
    use super::ffi;
    use std::os::raw::{c_int, c_void};

    /// 自分で用意した置き場の印（`AVHWFramesContext::user_opaque`。アドレスだけを使う）
    static MARK: u8 = 0;

    fn mark() -> *mut c_void {
        &raw const MARK as *mut c_void
    }

    /// 既定の余分を省く大きさか（8K = 7680x4320 より画素が多い）
    pub(super) fn applies(w: c_int, h: c_int) -> bool {
        w as i64 * h as i64 > 7680 * 4320
    }

    pub(super) unsafe extern "C" fn get_format(ctx: *mut ffi::AVCodecContext, fmts: *const ffi::AVPixelFormat) -> ffi::AVPixelFormat {
        const CUDA: ffi::AVPixelFormat = ffi::AVPixelFormat::AV_PIX_FMT_CUDA;
        // SAFETY: FFmpeg が渡すコンテキストと、NONE で終わる形式の一覧。作った置き場は、使わないなら解放し、使うなら FFmpeg へ渡す
        unsafe {
            let mut p = fmts;
            while *p != ffi::AVPixelFormat::AV_PIX_FMT_NONE && *p != CUDA {
                p = p.add(1);
            }
            if *p == CUDA && applies((*ctx).coded_width, (*ctx).coded_height) && !(*ctx).hw_device_ctx.is_null() {
                let mut fr: *mut ffi::AVBufferRef = std::ptr::null_mut();
                if ffi::avcodec_get_hw_frames_parameters(ctx, (*ctx).hw_device_ctx, CUDA, &mut fr) >= 0 {
                    let fc = (*fr).data as *mut ffi::AVHWFramesContext;
                    // 枚数はデコーダーの画像の数に使われる。置き場の側では先に確保しない
                    let n = std::mem::replace(&mut (*fc).initial_pool_size, 0);
                    (*fc).user_opaque = mark();
                    if ffi::av_hwframe_ctx_init(fr) >= 0 {
                        (*fc).initial_pool_size = n;
                        ffi::av_buffer_unref(&mut (*ctx).hw_frames_ctx);
                        (*ctx).hw_frames_ctx = fr;
                        return CUDA;
                    }
                    ffi::av_buffer_unref(&mut fr);
                }
            }
            ffi::avcodec_default_get_format(ctx, fmts)
        }
    }

    pub(super) unsafe extern "C" fn get_buffer(ctx: *mut ffi::AVCodecContext, f: *mut ffi::AVFrame, flags: c_int) -> c_int {
        // SAFETY: FFmpeg が渡すコンテキストと、中身を入れる前のフレーム。失敗したときのフレームは FFmpeg が片付ける
        unsafe {
            let fr = (*ctx).hw_frames_ctx;
            if (*f).format != ffi::AVPixelFormat::AV_PIX_FMT_CUDA as c_int || fr.is_null() || (*((*fr).data as *mut ffi::AVHWFramesContext)).user_opaque != mark() {
                return ffi::avcodec_default_get_buffer2(ctx, f, flags);
            }
            let fc = (*fr).data as *mut ffi::AVHWFramesContext;
            (*f).hw_frames_ctx = ffi::av_buffer_ref(fr);
            (*f).buf[0] = ffi::av_buffer_alloc(1);
            if (*f).hw_frames_ctx.is_null() || (*f).buf[0].is_null() {
                return ffi::AVERROR(ffi::ENOMEM);
            }
            (*f).extended_data = (*f).data.as_mut_ptr();
            // 行の長さは、デコードのあとで入る（0 でない面だけに入るので、面の数だけ仮の値を入れておく）
            for i in 0..ffi::av_pix_fmt_count_planes((*fc).sw_format).max(0) as usize {
                (*f).linesize[i] = (*fc).width;
            }
            0
        }
    }
}

/// HEVC・VP9・AV1 の GPU のデコーダーが読める、いちばん小さい縦横（画素。HEVC は 144、ほかは 128）。
/// RTX 5090 では、CUDA・DirectX 12・Vulkan のどれも、高さ 120 を断った
pub const SMALLEST: u32 = 144;

impl HwPipe {
    /// その経路の装置を作り、デコーダーのコンテキスト（open 前）に設定する。
    /// 付けられなければ、その理由（`NoHw`）
    pub fn attach(kind: HwKind, ctx: &mut ff::codec::context::Context, out_w: u32, out_h: u32, out: crate::video::OutFormat, src: SrcInfo) -> std::result::Result<HwPipe, NoHw> {
        if kind != HwKind::Cuda && !src.yuv420 {
            return Err(NoHw::Unfit);
        }
        // SAFETY: 開く前のコーデックの文脈の、大きさを読むだけ
        let (w, h) = unsafe { ((*ctx.as_ptr()).width, (*ctx.as_ptr()).height) };
        // 幅か高さが奇数のもの（VP9・AV1 の画面の録画など）は、CPU で読む（CUDA の 4:4:4 を除く）。CUDA は、右端の 1 列と下端の 1 行が壊れる。
        // DirectX 12 は NV12・P010 を作れず、失敗すると GPU の失敗とみなされて、ほかの素材にも使われなくなる。Vulkan は NVIDIA では正しく読めるが、
        // ほかの GPU では確かめていない
        if (w % 2 != 0 || h % 2 != 0) && !(kind == HwKind::Cuda && src.yuv444) {
            return Err(NoHw::Unfit);
        }
        // とても小さいものも、CPU で読む。デコーダーが断ると「この形式は読めない」と覚えて、ほかの素材にも使われなくなる
        // SAFETY: 開く前のコーデックの文脈の、種類を読むだけ
        let id = unsafe { (*ctx.as_ptr()).codec_id };
        let narrow = (1..SMALLEST as i32).contains(&w.min(h));
        if narrow && matches!(id, ffi::AVCodecID::AV_CODEC_ID_HEVC | ffi::AVCodecID::AV_CODEC_ID_VP9 | ffi::AVCodecID::AV_CODEC_ID_AV1) {
            return Err(NoHw::Unfit);
        }
        if kind != HwKind::Cuda && !has_room(w, h) {
            return Err(NoHw::Full);
        }
        unsafe {
            // その経路に対応しているデコーダーを探す（AV1 は、既定の libdav1d が GPU に対応していないので、FFmpeg 自身の av1 を使う）
            let codec = hw_decoder(id, kind).ok_or(NoHw::Unfit)?;
            // 前に作った装置の名前で分かれば、装置を作らずに断る（作るのに 1 秒近くかかる）
            if crashes(id, kind, gpu_name(kind).as_deref()) {
                return Err(NoHw::Unfit);
            }
            // 前に作れた装置を作れないのは、GPU のメモリが足りないとき
            let (mut dev, gpu) = create_device(kind, false).ok_or(if WORKED.load(Ordering::Relaxed) & (1 << kind as u8) != 0 { NoHw::Full } else { NoHw::Unfit })?;
            if crashes(id, kind, gpu.as_deref()) {
                ffi::av_buffer_unref(&mut dev);
                return Err(NoHw::Unfit);
            }
            (*ctx.as_mut_ptr()).hw_device_ctx = ffi::av_buffer_ref(dev);
            if kind == HwKind::Cuda {
                (*ctx.as_mut_ptr()).get_format = Some(lean::get_format);
                (*ctx.as_mut_ptr()).get_buffer2 = Some(lean::get_buffer);
            }
            let keep444 = kind == HwKind::Cuda && (src.yuv444 || matches!(out.with_depth(false), crate::video::OutFormat::Yuv444p | crate::video::OutFormat::Yuv422p));
            LIVE.fetch_add(1, Ordering::Relaxed);
            Ok(HwPipe { kind, codec, device: dev, graph: None, wide: None, direct: None, staging: Default::default(), no_direct: false, gains: Default::default(), gpu_graph: None, out_w, out_h, out, full: false, csp: ffi::AVColorSpace::AVCOL_SPC_UNSPECIFIED, keep444, matrix: Default::default(), processed: 0, gpu, quick: QUICK.with(|q| q.get()) && !PRIMARY.with(|p| p.get()), stopgap: false, #[cfg(all(windows, not(ltv_legacy)))] own: Default::default() })
        }
    }

    pub fn kind(&self) -> HwKind {
        self.kind
    }

    /// デコーダーを開くときに使うもの（既定のデコーダーとは違うことがある。AV1）
    pub fn codec(&self) -> ff::Codec {
        // SAFETY: `hw_decoder` が返した、FFmpeg の中にずっとある登録
        unsafe { ff::Codec::wrap(self.codec as *mut _) }
    }

    /// 使っている GPU の名前（分からなければ None）
    pub fn gpu_name(&self) -> Option<&str> {
        self.gpu.as_deref()
    }

    /// このフレームが GPU の上のもの（この経路で処理するもの）か
    pub fn is_hw_frame(&self, f: &ff::frame::Video) -> bool {
        unsafe { (*f.as_ptr()).format == self.kind.pix_fmt() as i32 }
    }

    /// フィルタのグラフを作り、フレーム（GPU の上のものか、取り出した CPU のもの）を受ける buffer ソース "in" と buffersink "out" を置く。
    /// グラフと、フレームの中身の形式（nv12 / p010 など）を返す
    fn new_graph(&self, f: &ff::frame::Video, tb: ff::Rational) -> Result<(ff::filter::Graph, String)> {
        let mut g = ff::filter::Graph::new();
        // スレッドの数（`cpu::filter_threads`）。グラフは素材 1 本ごとにあり、既定の自動（論理数 + 1）では層の数だけ増える
        // RGB にするときは、正確な計算が重いので多めに（`exact_rgb`）
        let n = crate::cpu::filter_threads();
        crate::cpu::set_graph_threads(&mut g, if self.out.is_rgba() { crate::exact_rgb::threads(self.out_w, self.out_h).max(n) } else { n });
        // buffer ソースは「確保 → hw_frames_ctx を含むパラメーター設定 → 初期化」の順で作る必要がある
        // （Graph::add は確保と同時に初期化するため、HW 形式では失敗する）
        let sw_format = unsafe {
            let filt = ffi::avfilter_get_by_name(c"buffer".as_ptr());
            if filt.is_null() {
                return Err(MediaError::Other(tr!("buffer フィルターがありません").into()));
            }
            let src = ffi::avfilter_graph_alloc_filter(g.as_mut_ptr(), filt, c"in".as_ptr());
            if src.is_null() {
                return Err(MediaError::Other(tr!("avfilter_graph_alloc_filter 失敗").into()));
            }
            let par = ffi::av_buffersrc_parameters_alloc();
            if par.is_null() {
                return Err(MediaError::Other(tr!("av_buffersrc_parameters_alloc 失敗").into()));
            }
            let hw = self.is_hw_frame(f);
            (*par).format = (*f.as_ptr()).format;
            (*par).width = f.width() as i32;
            (*par).height = f.height() as i32;
            (*par).time_base = ffi::AVRational { num: tb.numerator(), den: tb.denominator().max(1) };
            (*par).sample_aspect_ratio = ffi::AVRational { num: 1, den: 1 };
            (*par).hw_frames_ctx = (*f.as_ptr()).hw_frames_ctx;
            // 範囲と行列も伝える: 伝えないと、形式を変える scale が、行列の印の付いたフレーム (BT.709) を「指定なし」の出力に合わせて
            // BT.601 の YUV に変えてしまう (10 ビットの CUDA・D3D12VA・Vulkan で色がずれていた)
            if self.full {
                (*par).color_range = ffi::AVColorRange::AVCOL_RANGE_JPEG;
            }
            (*par).color_space = self.csp;
            let r = ffi::av_buffersrc_parameters_set(src, par);
            ffi::av_free(par as *mut _);
            if r < 0 {
                return Err(MediaError::Other(tf!("av_buffersrc_parameters_set 失敗 ({r})")));
            }
            let r = ffi::avfilter_init_str(src, ptr::null());
            if r < 0 {
                return Err(MediaError::Other(tf!("buffer 初期化失敗 ({r})")));
            }
            // GPU の上のフレームなら、その中身の形式（nv12 / p010 など）
            let fc = (*f.as_ptr()).hw_frames_ctx;
            if hw && fc.is_null() {
                return Err(MediaError::Other(tr!("hw_frames_ctx がありません").into()));
            }
            let name = ffi::av_get_pix_fmt_name(if hw { (*((*fc).data as *const ffi::AVHWFramesContext)).sw_format } else { ff::format::Pixel::into(f.format()) });
            if name.is_null() {
                return Err(MediaError::Other(tr!("フレームの形式が分かりません").into()));
            }
            std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned()
        };
        g.add(&ff::filter::find("buffersink").ok_or_else(|| MediaError::Other(tr!("buffersink がありません").into()))?, "out", "").map_err(|e| MediaError::Other(format!("buffersink: {e}")))?;
        Ok((g, sw_format))
    }

    /// フレームの範囲（フルレンジか）・行列が、グラフを作ったときと違えば作り直させる
    fn check_color(&mut self, f: &ff::frame::Video) {
        let (full, csp) = (crate::video::is_full_range(f), crate::video::graph_color_space(f));
        if full != self.full || csp != self.csp {
            self.full = full;
            self.csp = csp;
            self.graph = None;
            self.gpu_graph = None;
            self.direct = None;
        }
    }

    fn build_graph(&mut self, f: &ff::frame::Video, tb: ff::Rational) -> Result<()> {
        let stopgap = self.kind == HwKind::Cuda && !scaler::wait(self.quick);
        self.build_graph_as(f, tb, stopgap)
    }

    /// `stopgap`: CUDA のフレームを、縮めずに取り出して CPU で縮める
    fn build_graph_as(&mut self, f: &ff::frame::Video, tb: ff::Rational, stopgap: bool) -> Result<()> {
        let hw = self.is_hw_frame(f);
        let (mut g, sw_format) = self.new_graph(f, tb)?;
        let tail = if self.out.is_rgba() {
            // RGB への変換行列は色空間に合わせる（ソフトウェア経路・合成後の YUV 変換と揃える）
            format!("scale=in_color_matrix={}:in_range={}:out_range=pc:flags={},format={}", self.matrix.filter_name(), if self.full { "pc" } else { "tv" }, crate::exact_rgb::FILTER_FLAGS, self.out.ff_name())
        } else {
            // フルレンジの素材は、フルレンジのまま取り出してから直す（`process`）
            format!("format={}", self.out.ff_name())
        };
        let (w, h) = (self.out_w, self.out_h);
        // GPU の上の NV12・P010 は幅と高さが偶数でないと作れないので、奇数なら 1 つ大きくして、取り出してから合わせる
        let (shrink, (ew, eh)) = if hw && self.kind == HwKind::Vulkan { vulkan_scale((f.width(), f.height()), (w, h)) } else { (Vec::new(), (w.next_multiple_of(2), h.next_multiple_of(2))) };
        let fix = if (ew, eh) == (w, h) { String::new() } else { format!("scale=w={w}:h={h},") };
        // 縮めて取り出したあとの形式（RGB にするフィルターに入る形式）
        let before = if hw && self.kind == HwKind::Cuda { self.cuda_format(&sw_format) } else { sw_format.as_str() };
        // 16 ビットの入れ物から 8 ビットへは、フィルターでなく `narrow` で（swscale より速い）
        let narrow = (fix.is_empty() || self.kind == HwKind::Cuda) && crate::narrow::can(before, self.out);
        self.wide = narrow.then(ff::frame::Video::empty);
        let tail = if narrow { format!("format={before}") } else { tail };
        let spec = match self.kind {
            // 自前で縮小して取り出したあと（`process_d3d12`）
            _ if !hw => format!("{fix}{tail}"),
            HwKind::Cuda if stopgap => format!("hwdownload,format={sw_format},scale=w={w}:h={h}:flags=bicubic,format={before},{tail}"),
            HwKind::Cuda => format!("{},hwdownload,format={before},{tail}", cuda_scale(f.width(), f.height(), w, h, before)),
            // 形式は変えずに縮小して取り出し、出力の形式へは CPU で（縮小したあとなので軽い）。D3D12VA は、比べるときだけここを通る
            // （1.0.0 と同じ読み方。普段は `process_d3d12`）
            HwKind::D3d12 => format!("scale_d3d12=w={ew}:h={eh},hwdownload,format={sw_format},{fix}{tail}"),
            HwKind::Vulkan => format!("{}hwdownload,format={sw_format},{fix}{tail}", shrink.concat()),
        };
        g.output("in", 0)?.input("out", 0)?.parse(&spec).map_err(|e| MediaError::Other(format!("parse({spec}): {e}")))?;
        g.validate().map_err(|e| MediaError::Other(format!("validate: {e}")))?;
        self.graph = Some(g);
        self.stopgap = stopgap;
        self.gains = match before.parse() {
            Ok(px) if self.out == crate::video::OutFormat::Rgba64 => crate::exact_rgb::gains(px, self.out.pixel(), self.full, Some(self.matrix), false),
            _ => Default::default(),
        };
        Ok(())
    }

    /// 共有の経路（`gpu_share`）: GPU の上のフレームを、CPU へ取り出さずに出力の大きさ・形式（NV12、10 ビットは P010）の
    /// CUDA のフレームにする。大きさも形式も同じならデコーダーのフレームをそのまま（参照を取る）、違えば scale_cuda
    /// （今までの経路と同じ Lanczos）で。CUDA でない・4:2:0 でない素材は None（今までの経路で扱う）
    pub(crate) fn process_gpu(&mut self, f: &ff::frame::Video, tb: ff::Rational) -> Result<Option<crate::gpu_share::CudaFrame>> {
        if self.kind != HwKind::Cuda || self.keep444 || self.out.is_rgba() {
            return Ok(None);
        }
        self.check_color(f);
        // フルレンジの素材はリミテッドにして渡す（合成はリミテッドとして扱う）。GPU の上でできない 10 ビットは今までの経路で
        if self.full && (self.out.is_deep() || !has_colorspace_cuda()) {
            return Ok(None);
        }
        // 試験用: 今までの経路と同じく LEMONTEAVIDEO_HW_FAIL_AT=n で n 枚目を失敗にする
        static FAIL_AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        self.processed += 1;
        if *FAIL_AT.get_or_init(|| std::env::var("LEMONTEAVIDEO_HW_FAIL_AT").ok().and_then(|v| v.parse().ok())) == Some(self.processed) {
            return Err(MediaError::Other(tr!("試験用の失敗 (LEMONTEAVIDEO_HW_FAIL_AT)").into()));
        }
        let deep = self.out.is_deep();
        let sw = unsafe {
            let fc = (*f.as_ptr()).hw_frames_ctx;
            if fc.is_null() {
                return Ok(None);
            }
            (*((*fc).data as *const ffi::AVHWFramesContext)).sw_format
        };
        let same_format = matches!((sw, deep), (ffi::AVPixelFormat::AV_PIX_FMT_NV12, false) | (ffi::AVPixelFormat::AV_PIX_FMT_P010LE, true));
        let same = same_format && f.width() == self.out_w && f.height() == self.out_h;
        if same && !self.full {
            return Ok(crate::gpu_share::CudaFrame::new(f));
        }
        // デコーダーが 4:2:0 の形式でなければ（4:4:4 など）扱わない
        if !matches!(sw, ffi::AVPixelFormat::AV_PIX_FMT_NV12 | ffi::AVPixelFormat::AV_PIX_FMT_P010LE | ffi::AVPixelFormat::AV_PIX_FMT_P016LE) {
            return Ok(None);
        }
        if self.gpu_graph.is_none() {
            scaler::wait(false);
            let (mut g, _) = self.new_graph(f, tb)?;
            let scale = cuda_scale(f.width(), f.height(), self.out_w, self.out_h, if deep { "p010le" } else { "nv12" });
            let spec = match (self.full, same) {
                (false, _) => scale,
                (true, true) => "colorspace_cuda=range=tv".into(),
                (true, false) => format!("{scale},colorspace_cuda=range=tv"),
            };
            g.output("in", 0)?.input("out", 0)?.parse(&spec).map_err(|e| MediaError::Other(format!("parse({spec}): {e}")))?;
            g.validate().map_err(|e| MediaError::Other(format!("validate: {e}")))?;
            self.gpu_graph = Some(g);
        }
        let g = self.gpu_graph.as_mut().unwrap();
        g.get("in").unwrap().source().add(f).map_err(|e| MediaError::Other(format!("source.add: {e}")))?;
        let mut out = ff::frame::Video::empty();
        g.get("out").unwrap().sink().frame(&mut out).map_err(|e| MediaError::Other(format!("sink.frame: {e}")))?;
        Ok(crate::gpu_share::CudaFrame::new(&out))
    }

    /// 空に見える RGB のフレームが、本当に緑一色の絵か（RGB だけでは「YUV が全部 0」と見分けられない）。縮小する前のフレームを
    /// 取り出して、色差が 0 でなく、変換しても同じ緑になるなら本物
    fn really_green(&self, f: &ff::frame::Video) -> bool {
        if !self.out.is_rgba() {
            return false; // YUV のままなら色差が全部 0 の本物の絵はない
        }
        let mut sw = ff::frame::Video::empty();
        // SAFETY: f は GPU の上のフレーム。sw は空のフレームで、形式と大きさは FFmpeg が決める
        if unsafe { ffi::av_hwframe_transfer_data(sw.as_mut_ptr(), f.as_ptr(), 0) } < 0 || sw.planes() < 2 {
            return false;
        }
        if sw.data(1).iter().take(sw.stride(1)).all(|v| *v == 0) {
            return false;
        }
        let mut small = ff::frame::Video::new(self.out.pixel(), 64, 64);
        let Ok(mut s) = crate::video::Sws::new((sw.format(), sw.width(), sw.height()), (self.out.pixel(), 64, 64), ff::software::scaling::Flags::POINT, self.full, Some(self.matrix)) else { return false };
        s.run(&sw, &mut small).is_ok() && is_blank(&small, self.out, self.full)
    }

    /// D3D12VA のフレームを、自前で縮小して取り出す（`d3d12_read`）。続き（形式・奇数の大きさ）は CPU のフィルターで
    #[cfg(all(windows, not(ltv_legacy)))]
    fn process_d3d12(&mut self, f: &ff::frame::Video, tb: ff::Rational, out: &mut ff::frame::Video) -> Result<()> {
        let own = &mut self.own;
        if own.reader.is_none() {
            own.reader = Some(crate::d3d12_read::Reader::new(f)?);
        }
        own.reader.as_mut().unwrap().take(f, self.out_w.next_multiple_of(2), self.out_h.next_multiple_of(2), &mut own.taken)?;
        // 空の絵は、形式を変える前に見分ける
        if crate::d3d12_read::is_empty(&own.taken) {
            return Err(MediaError::Other(tr!("GPU から取り出したフレームが空です (中身が全部 0)").into()));
        }
        // 時刻・色の印などを引き継ぐ。入れ物は使い回すので、前のコマの付加情報（回転・HDR・VR・字幕）は先に消す
        // （`av_frame_copy_props` は足すだけなので、残すとコマごとに増え続け、読み進めるほど遅くなる）
        // SAFETY: どちらも生きているフレーム
        let e = unsafe {
            let t = own.taken.as_mut_ptr();
            ffi::av_frame_side_data_free(&mut (*t).side_data, &mut (*t).nb_side_data);
            ffi::av_frame_copy_props(t, f.as_ptr())
        };
        if e < 0 {
            return Err(ff::Error::from(e).into());
        }
        let taken = std::mem::replace(&mut own.taken, ff::frame::Video::empty());
        if self.graph.is_none() {
            self.build_graph(&taken, tb)?;
        }
        let done = self.run(&taken, out);
        self.own.taken = taken;
        done
    }

    /// CUDA の上で縮小したあとの形式。素材か出力が 4:4:4 なら 4:4:4 のまま扱う（`sw_format` は素材の形式）
    /// 10 ビットで読むときは途中も 16 ビット（p010 / yuv444p16）。10 ビットの素材を 8 ビットで読むときも同じ: GPU の上で 8 ビットに
    /// すると端数を捨てるだけなので（少し暗く、緑に寄る）、取り出してから CPU で丸める
    fn cuda_format(&self, sw_format: &str) -> &'static str {
        let deep_src = ["p010", "p016", "p10", "p12", "p16"].iter().any(|k| sw_format.contains(k));
        match (self.keep444, self.out.is_deep() || deep_src) {
            (true, false) => "yuv444p",
            (false, false) => "yuv420p",
            (true, true) => "yuv444p16le",
            (false, true) => "p010le",
        }
    }

    /// CUDA のフレームを縮小して page-locked のメモリーで受け、渡す形の中身（Y・U・V を並べたもの）にする
    /// `hwdownload` は普通のメモリーに写すので、ドライバーの中でもう一度写すことになって遅く、受けたあとの写しも 1 回多い
    /// この方法で扱えないもの（RGB・フルレンジ・ほかの形式への変換が要るもの・準備ができる前の 1 枚目）は None（`process` で）
    pub(crate) fn take_pinned(&mut self, f: &ff::frame::Video, tb: ff::Rational) -> Result<Option<Vec<u8>>> {
        static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // 比べるときと、`process` の試験用の失敗を使うとき
        let off = *OFF.get_or_init(|| ["LEMONTEAVIDEO_HW_FAIL_AT", "LEMONTEAVIDEO_HW_BLANK_AT", "LEMONTEAVIDEO_NO_PINNED"].iter().any(|k| std::env::var_os(k).is_some()));
        if self.kind != HwKind::Cuda || off || self.no_direct || self.out.is_rgba() || !self.is_hw_frame(f) {
            return Ok(None);
        }
        self.check_color(f);
        let (w, h) = (self.out_w, self.out_h);
        let Some(c) = crate::gpu_share::cuda().filter(|_| !self.full && self.is_ready() && w % 2 == 0 && h % 2 == 0) else { return Ok(None) };
        if self.direct.is_none() {
            let (mut g, sw_format) = self.new_graph(f, tb)?;
            let mid = self.cuda_format(&sw_format);
            let px: Option<ff::format::Pixel> = mid.parse().ok();
            let Some(px) = px.filter(|_| mid == self.out.ff_name() || crate::narrow::can(mid, self.out) || (mid, self.out) == ("p010le", crate::video::OutFormat::Yuv420p10)) else {
                self.no_direct = true;
                return Ok(None);
            };
            let spec = cuda_scale(f.width(), f.height(), w, h, mid);
            g.output("in", 0)?.input("out", 0)?.parse(&spec).map_err(|e| MediaError::Other(format!("parse({spec}): {e}")))?;
            g.validate().map_err(|e| MediaError::Other(format!("validate: {e}")))?;
            self.direct = Some((g, px));
        }
        let (g, px) = self.direct.as_mut().unwrap();
        let mut on_gpu = ff::frame::Video::empty();
        run_graph(g, f, &mut on_gpu)?;
        let mut host = ff::frame::Video::empty();
        // SAFETY: 装置の context で確保した page-locked のメモリーを、フレームの入れ物として渡す。フレームはこの関数の中だけで使い、
        // メモリーは `staging` が持ち続ける（入れ物の片付けでは何もしない）
        unsafe {
            unsafe extern "C" fn keep(_: *mut std::ffi::c_void, _: *mut u8) {}
            const ALIGN: i32 = 64;
            let px = ffi::AVPixelFormat::from(*px);
            let n = ffi::av_image_get_buffer_size(px, w as i32, h as i32, ALIGN);
            let ctx = crate::gpu_share::device_context(self.device);
            if n <= 0 || ctx.is_null() {
                self.no_direct = true;
                return Ok(None);
            }
            let staging = &mut self.staging;
            let Ok(p) = crate::gpu_share::with_context(c, ctx, || Ok(staging.get(c, ctx, n as usize)?.as_mut_ptr())) else {
                self.no_direct = true;
                return Ok(None);
            };
            let a = host.as_mut_ptr();
            ((*a).format, (*a).width, (*a).height) = (px as i32, w as i32, h as i32);
            ffi::av_image_fill_arrays((*a).data.as_mut_ptr(), (*a).linesize.as_mut_ptr(), p, px, w as i32, h as i32, ALIGN);
            (*a).extended_data = (*a).data.as_mut_ptr();
            (*a).buf[0] = ffi::av_buffer_create(p, n as usize, Some(keep), ptr::null_mut(), 0);
            if (*a).buf[0].is_null() {
                return Ok(None);
            }
            let r = ffi::av_hwframe_transfer_data(a, on_gpu.as_ptr(), 0);
            if r < 0 {
                return Err(ff::Error::from(r).into());
            }
        }
        let data = crate::narrow::to_vec(&host, self.out.is_deep(), crate::cpu::filter_threads()).unwrap_or_else(|| crate::video::copy_planes(&host, self.out, w, h));
        // 空のまま取り出されたかもしれないもの（`is_blank`）は、今までの経路で確かめる
        let step = (data.len() / 256).max(1);
        if data.iter().step_by(step).all(|b| *b == 0) {
            return Ok(None);
        }
        self.processed += 1;
        Ok(Some(data))
    }

    /// 取り出しの準備（グラフ）ができているか。`process` を別のスレッドで呼ぶのは、できてから（準備のスレッドの載せ先を決めるため）
    pub(crate) fn is_ready(&self) -> bool {
        self.graph.is_some() && !self.stopgap
    }

    /// フレーム `f` をグラフに通して、出力の形式にしたものを `out` に
    fn run(&mut self, f: &ff::frame::Video, out: &mut ff::frame::Video) -> Result<()> {
        let g = self.graph.as_mut().unwrap();
        let Some(wide) = self.wide.as_mut() else { return run_graph(g, f, out) };
        run_graph(g, f, wide)?;
        if !crate::narrow::to_8bit(wide, out, crate::cpu::filter_threads())? {
            return Err(MediaError::Other(format!("narrow({:?})", wide.format())));
        }
        Ok(())
    }

    /// GPU 上のフレームを縮小してシステムメモリへ取り出す
    pub fn process(&mut self, f: &ff::frame::Video, tb: ff::Rational, out: &mut ff::frame::Video) -> Result<()> {
        // 試験用: 環境変数 LEMONTEAVIDEO_HW_FAIL_AT=n で、この素材を GPU で処理する n 枚目を失敗にする（CPU で開き直す確認）
        static FAIL_AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        self.processed += 1;
        let n = self.processed;
        if *FAIL_AT.get_or_init(|| std::env::var("LEMONTEAVIDEO_HW_FAIL_AT").ok().and_then(|v| v.parse().ok())) == Some(n) {
            return Err(MediaError::Other(tr!("試験用の失敗 (LEMONTEAVIDEO_HW_FAIL_AT)").into()));
        }
        self.check_color(f);
        if self.stopgap && !scaler::working() {
            self.graph = None; // 準備が済んだので GPU の縮小に替える
        }
        #[cfg(all(windows, not(ltv_legacy)))]
        let own = self.kind == HwKind::D3d12 && self.own.way == crate::d3d12_read::Way::Own;
        #[cfg(any(not(windows), ltv_legacy))]
        let own = false;
        if own {
            #[cfg(all(windows, not(ltv_legacy)))]
            self.process_d3d12(f, tb, out)?;
        } else {
            if self.graph.is_none() {
                self.build_graph(f, tb)?;
            }
            self.run(f, out)?;
        }
        crate::exact_rgb::widen(out, self.gains, crate::cpu::convert_threads())?;
        if self.full && !self.out.is_rgba() {
            // フルレンジの素材の YUV はリミテッドにする（YUV のまま渡す先は、どれもリミテッドとして扱う）。縮小したあと CPU で:
            // GPU の上の colorspace_cuda は 8 ビットだけで、端数を切り捨てるので灰色の色差が 1 ずれる
            crate::full_range::to_limited(out, self.out.sample_bytes(), crate::cpu::filter_threads()).map_err(|e| MediaError::Other(tf!("範囲の変換: {e}")))?;
        }
        // 試験用: 環境変数 LEMONTEAVIDEO_HW_BLANK_AT=n で、n 枚目を「GPU から空のまま取り出された」ことにする
        // （YUV が全部 0 のフレームを出力の形式に変換したものに置き換える。空のフレームに気づいて CPU で開き直す確認）
        static BLANK_AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        if *BLANK_AT.get_or_init(|| std::env::var("LEMONTEAVIDEO_HW_BLANK_AT").ok().and_then(|v| v.parse().ok())) == Some(n) {
            fill_blank(out, self.out, self.matrix, self.full);
        }
        if is_blank(out, self.out, self.full) && !self.really_green(f) {
            return Err(MediaError::Other(tr!("GPU から取り出したフレームが空です (中身が全部 0)").into()));
        }
        Ok(())
    }
}

/// フレーム `f` をグラフ `g` に通して、結果を `out` に
fn run_graph(g: &mut ff::filter::Graph, f: &ff::frame::Video, out: &mut ff::frame::Video) -> Result<()> {
    g.get("in").unwrap().source().add(f).map_err(|e| MediaError::Other(format!("source.add: {e}")))?;
    g.get("out").unwrap().sink().frame(out).map_err(|e| MediaError::Other(format!("sink.frame: {e}")))
}

/// この FFmpeg に colorspace_cuda（GPU の上での範囲の変換。8 ビットだけ）があるか
fn has_colorspace_cuda() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| ff::filter::find("colorspace_cuda").is_some())
}

/// YUV（nv12）が全部 0 のフレームを、出力の形式に変換したもので `f` を埋める（試験用。変換は CPU の経路と同じ swscale）
fn fill_blank(f: &mut ff::frame::Video, out: crate::video::OutFormat, matrix: crate::video::Matrix, full: bool) {
    let (w, h) = (f.width(), f.height());
    let mut src = ff::frame::Video::new(ff::format::Pixel::NV12, w, h);
    for i in 0..2 {
        src.data_mut(i).fill(0);
    }
    let matrix = out.is_rgba().then_some(matrix);
    let Ok(mut s) = crate::video::Sws::new((ff::format::Pixel::NV12, w, h), (out.pixel(), w, h), ff::software::scaling::Flags::POINT, full, matrix) else { return };
    let _ = s.run(&src, f);
}

/// GPU から取り出したフレームが空（GPU の上の画像が全部 0 のまま）か。
/// UHD 630 の D3D12VA で、縮小（scale_d3d12）したフレームが、たまに中身のないまま取り出された（Y・U・V が全部 0。
/// 合成すると暗い緑一色になる）。本物の映像では色差が全部 0 にはならない（リミテッドレンジなら 16〜240）ので、
/// 画面全体から 64 か所を見て、全部が「YUV が全部 0」から変換した値なら空とみなす。`full` はフルレンジの素材（リミテッドに
/// 変換してあるので、色差の 0 は 16 (10 ビットなら 64) になっている）。10 ビットから 8 ビットの 4:4:4 への変換では、0 が 1 になることがある
fn is_blank(f: &ff::frame::Video, out: crate::video::OutFormat, full: bool) -> bool {
    let (w, h) = (f.width() as usize, f.height() as usize);
    if w < 8 || h < 8 {
        return false;
    }
    let pts = (0..8).flat_map(|j| (0..8).map(move |i| ((2 * i + 1) * w / 16, (2 * j + 1) * h / 16)));
    // 値は 8 ビットなら 1 バイト、10 ビット以上なら 2 バイト（リトルエンディアン）
    let b = out.sample_bytes();
    let at = |d: &[u8], i: usize| -> u32 { if b == 1 { d[i] as u32 } else { u16::from_le_bytes([d[i], d[i + 1]]) as u32 } };
    if out.is_rgba() {
        // YUV が全部 0 → RGB は赤と青が 0、緑だけが一定の値になる
        let (d, s) = (f.data(0), f.stride(0));
        let mut g0 = None;
        pts.into_iter().all(|(x, y)| {
            let i = y * s + x * 4 * b;
            let (r, g, bl) = (at(d, i), at(d, i + b), at(d, i + 2 * b));
            r == 0 && bl == 0 && g > 0 && *g0.get_or_insert(g) == g
        })
    } else {
        let zero = match (full, b) {
            (false, 1) => 1,
            (false, _) => 4,
            (true, 1) => 17,
            (true, _) => 68,
        };
        let (dx, dy) = out.chroma_div();
        let (u, us, v, vs) = (f.data(1), f.stride(1), f.data(2), f.stride(2));
        pts.into_iter().all(|(x, y)| at(u, (y / dy) * us + x / dx * b) <= zero && at(v, (y / dy) * vs + x / dx * b) <= zero)
    }
}

// SAFETY: デバイスとフィルターグラフ・取り出しの道具（`own`）は HwPipe が単独所有し、同時アクセスしない
unsafe impl Send for HwPipe {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(all(windows, not(ltv_legacy)))]
    fn vulkan_is_avoided_on_old_intel() {
        for name in ["Intel(R) UHD Graphics 630", "Intel(R) HD Graphics 530", "Intel(R) HD Graphics P630", "Intel(R) Iris(R) Plus Graphics 655"] {
            assert!(vulkan_crashes(0x8086, name), "{name}");
        }
        for name in ["Intel(R) UHD Graphics 770", "Intel(R) UHD Graphics", "Intel(R) Iris(R) Xe Graphics", "Intel(R) Arc(TM) A580 Graphics", "Intel(R) Arc(TM) Graphics", "Intel(R) HD Graphics 4600"] {
            assert!(!vulkan_crashes(0x8086, name), "{name}");
        }
        assert!(!vulkan_crashes(0x1002, "AMD Radeon(TM) Graphics 610"));
    }

    /// CUDA の縮小の準備の途中: プレビューはすぐに CPU で縮めた絵を出し（GPU で縮めた絵とほぼ同じ）、準備が済んだら GPU に替わる。
    /// 書き出しは準備を待つ
    #[test]
    fn preview_does_not_wait_for_cuda_scaler() {
        use crate::video::{OutFormat, VideoDecoder};
        let Ok(clip) = test_clip() else { return };
        let read = |out: OutFormat| -> Option<Vec<Vec<u8>>> {
            let mut d = VideoDecoder::open_kinds(&clip, 320, 180, out, false, &[HwKind::Cuda]).ok()?;
            let mut v = Vec::new();
            while let Some(f) = d.next_frame().unwrap() {
                v.push(f.data);
            }
            (d.hw_kind() == Some(HwKind::Cuda)).then_some(v)
        };
        let outs = [OutFormat::Rgba, OutFormat::Yuv420p, OutFormat::Yuv444p];
        let Some(gpu) = outs.iter().map(|o| read(*o)).collect::<Option<Vec<_>>>() else { return };
        let work = scaler::begin().expect("ほかの試験は準備を始めない");
        let t = std::time::Instant::now();
        let quick: Vec<_> = outs.iter().map(|o| with_quick_start(|| read(*o)).unwrap()).collect();
        assert!(scaler::working());
        for ((o, a), b) in outs.iter().zip(&gpu).zip(&quick) {
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                assert_eq!(a.len(), b.len());
                let d = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>() as f64 / a.len() as f64;
                assert!(d < 3.0, "{o:?}: 差の平均 {d}");
            }
        }
        assert_ne!(gpu, quick, "CPU で縮めていない");
        // 途中で準備が済んだら、次のフレームから GPU の縮小に替わる
        let mut d = with_quick_start(|| VideoDecoder::open_kinds(&clip, 320, 180, OutFormat::Yuv420p, false, &[HwKind::Cuda])).unwrap();
        assert_eq!(d.next_frame().unwrap().unwrap().data, quick[1][0]);
        std::thread::scope(|s| {
            let export = s.spawn(|| (read(OutFormat::Yuv420p).unwrap(), t.elapsed()));
            std::thread::sleep(std::time::Duration::from_millis(300));
            let done = t.elapsed();
            drop(work);
            let (v, at) = export.join().unwrap();
            assert!(at >= done, "書き出しが準備を待たなかった");
            assert_eq!(v, gpu[1]);
        });
        assert_eq!(d.next_frame().unwrap().unwrap().data, gpu[1][1]);
    }

    /// CUDA の縮小の準備は、デコーダーと共用の context で行わない（行うと、初めて使う PC で、準備の間プレビューが動かない）
    #[test]
    fn cuda_warm_up_has_its_own_context() {
        crate::init();
        // 装置の context（FFmpeg の `AVCUDADeviceContext` の最初の項目）
        let context = |alone: bool| unsafe {
            let (mut dev, _) = create_device(HwKind::Cuda, alone)?;
            let c = *((*((*dev).data as *mut ffi::AVHWDeviceContext)).hwctx as *const *const std::ffi::c_void);
            ffi::av_buffer_unref(&mut dev);
            Some(c)
        };
        // 共用のものを 1 つ開いたままにして比べる（閉じたあとに同じ番地が使われないように）
        let Some((mut held, _)) = (unsafe { create_device(HwKind::Cuda, false) }) else { return };
        let (shared, alone) = (context(false).unwrap(), context(true).unwrap());
        unsafe { ffi::av_buffer_unref(&mut held) };
        if !own_context() {
            assert_eq!(context(false).unwrap(), shared);
        }
        assert_ne!(alone, shared);
    }

    /// D3D12VA の自前の縮小: 同じ大きさなら CPU でデコードした絵と 1 ビットも違わず、縮めた絵は CPU の縮小（Lanczos）とほぼ同じ。10 ビット・
    /// フルレンジ・奇数の大きさでも。何本同時に読んでも、いつも同じ絵になる
    #[cfg(all(windows, not(ltv_legacy)))]
    #[test]
    fn d3d12_scales_like_the_cpu() {
        use crate::video::{OutFormat, VideoDecoder};
        let Some(ff) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_d3d12_scale_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let whole = "testsrc2=s=1280x720:r=30:d=0.5";
        let full = "testsrc2=s=1280x720:r=30:d=0.5,scale=out_range=pc,format=yuv420p";
        let read = |p: &std::path::Path, w: u32, h: u32, out: OutFormat, kinds: &[HwKind]| -> Option<Vec<Vec<u8>>> {
            let mut d = VideoDecoder::open_kinds(p, w, h, out, false, kinds).ok()?;
            let mut v = Vec::new();
            while let Some(f) = d.next_frame().unwrap() {
                v.push(f.data);
            }
            (d.hw_kind() == kinds.first().copied()).then_some(v)
        };
        let mut tried = 0;
        for (name, pix, src, range, own) in [("nv12", "yuv420p", whole, "tv", OutFormat::Yuv420p), ("p010", "p010le", whole, "tv", OutFormat::Yuv420p10), ("full", "yuv420p", full, "pc", OutFormat::Yuv420p)] {
            let p = dir.join(format!("{name}.mp4"));
            let args = ["-v", "error", "-y", "-f", "lavfi", "-i", src, "-pix_fmt", pix, "-c:v", "hevc_nvenc", "-color_range", range];
            if !std::process::Command::new(&ff).args(args).arg(&p).stderr(std::process::Stdio::null()).status().unwrap().success() {
                continue; // NVENC のない PC
            }
            for (w, h) in [(1280, 720), (640, 360), (426, 240), (321, 181), (160, 90)] {
                for out in [OutFormat::Yuv420p, OutFormat::Yuv420p10, OutFormat::Yuv444p, OutFormat::Rgba] {
                    // 試験が長くならないように、素材と違う形式は一部の大きさだけ
                    if out != own && ![640, 321].contains(&w) {
                        continue;
                    }
                    let Some(gpu) = read(&p, w, h, out, &[HwKind::D3d12]) else { continue };
                    let cpu = read(&p, w, h, out, &[]).unwrap();
                    assert_eq!((gpu.len(), cpu.len()), (15, 15));
                    let deep = out.is_deep();
                    let v = |d: &[u8]| -> Vec<i32> { if deep { d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]) as i32).collect() } else { d.iter().map(|v| *v as i32).collect() } };
                    let (mut sum, mut worst, mut n) = (0u64, 0, 0u64);
                    for (a, b) in gpu.iter().zip(&cpu) {
                        assert_eq!(a.len(), b.len());
                        for (a, b) in v(a).into_iter().zip(v(b)) {
                            let d = a.abs_diff(b);
                            (sum, worst, n) = (sum + d as u64, worst.max(d), n + 1);
                        }
                    }
                    let mean = sum as f64 / n as f64 / if deep { 4.0 } else { 1.0 };
                    // 要約: どの GPU で試しても同じになる
                    let sum = gpu.iter().flatten().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
                    println!("{name} {w}x{h} {out:?}: 差の平均 {mean:.3} 最大 {worst} 要約 {sum:016x}");
                    if (w, out) == (1280, own) && name != "full" {
                        assert_eq!(worst, 0, "{name}: 同じ大きさなのに違う");
                    }
                    // 4:4:4・RGB は、色差を 4:2:0 のまま縮めてから広げるので、色の境目で CPU と違う（色が大きく狂っていないかだけを見る）
                    let limit = if out.chroma_div() == (2, 2) { 0.5 } else { 5.0 };
                    assert!(mean < limit, "{name} {w}x{h} {out:?}: {mean}");
                    tried += 1;
                }
            }
            // 4 本を同時に
            let Some(one) = read(&p, 640, 360, own, &[HwKind::D3d12]) else { continue };
            std::thread::scope(|s| {
                let all: Vec<_> = (0..4).map(|_| s.spawn(|| (0..3).all(|_| read(&p, 640, 360, own, &[HwKind::D3d12]).as_ref() == Some(&one)))).collect();
                assert!(all.into_iter().all(|t| t.join().unwrap()), "{name}: 同時に読むと違う絵になる");
            });
        }
        println!("比べた組: {tried} ({:?})", gpu_name(HwKind::D3d12));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Intel の GPU の Vulkan では、AV1 を読まない（FFmpeg の中で落ちる）。ほかの GPU・形式・経路はそのまま
    #[test]
    fn av1_is_kept_off_intel_vulkan() {
        use ffi::AVCodecID::{AV_CODEC_ID_AV1 as AV1, AV_CODEC_ID_HEVC as HEVC};
        let intel = Some("Intel(R) UHD Graphics 770 (integrated)");
        assert_eq!(crashes(AV1, HwKind::Vulkan, intel), cfg!(windows));
        for (id, kind, gpu) in [(HEVC, HwKind::Vulkan, intel), (AV1, HwKind::D3d12, intel), (AV1, HwKind::Vulkan, Some("AMD Radeon RX 7900 XTX (discrete)")), (AV1, HwKind::Vulkan, None)] {
            assert!(!crashes(id, kind, gpu), "{kind:?} {gpu:?}");
        }
    }

    /// Vulkan の縮小は、一度に半分より小さくしない（双線形で元の画素を飛ばさないように）。どの段も、決まった刻みの大きさに（`VULKAN_GRID`）
    #[test]
    fn vulkan_scales_by_halves() {
        let sizes = |from, to| -> Vec<(u32, u32)> {
            let (steps, last) = vulkan_scale(from, to);
            let v: Vec<(u32, u32)> = steps.iter().map(|s| s.strip_prefix("scale_vulkan=w=").unwrap().strip_suffix(":scaler=bilinear,").unwrap().split_once(":h=").map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap()).collect();
            assert_eq!(v.last().copied().unwrap_or(from), last);
            v
        };
        assert_eq!(sizes((7680, 4320), (3840, 2160)), [(3840, 2160)]);
        assert_eq!(sizes((7680, 4320), (960, 540)), [(3840, 2160), (1920, 1088), (960, 544)]);
        assert_eq!(sizes((7680, 4320), (1280, 720)), [(3840, 2160), (1920, 1088), (1280, 720)]);
        assert_eq!(sizes((1920, 1080), (1920, 1080)), []);
        assert_eq!(sizes((640, 360), (1280, 720)), [(1280, 720)]);
        for (from, to) in [((7680, 4320), (122, 70)), ((3840, 1600), (2, 2)), ((8192, 256), (128, 254)), ((1920, 1080), (1919, 1079)), ((854, 480), (853, 479))] {
            let s = sizes(from, to);
            let steps = std::iter::once(from).chain(s.iter().copied()).zip(&s);
            assert!(steps.clone().all(|(a, b)| a.0 <= b.0 * 2 + 128 && a.1 <= b.1 * 2 + 32 && b.0 % 64 == 0 && b.1 % 16 == 0), "{s:?}");
            let last = s.last().unwrap();
            assert!(last.0 >= to.0 && last.0 < to.0 + 64 && last.1 >= to.1 && last.1 < to.1 + 16, "{s:?}");
        }
    }

    /// D3D12VA の縮小: HDR（PQ・HLG）でも SDR でも、いろいろな色の四角の値が変わらない（NVIDIA は BT.2020 の印があると全部 0 になっていた）
    #[cfg(all(windows, not(ltv_legacy)))]
    #[test]
    fn d3d12_keeps_hdr_values() {
        use crate::video::{OutFormat, VideoDecoder};
        let Some(ff) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return };
        crate::init();
        let dir = std::env::temp_dir().join(format!("ltv_d3d12_hdr_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 80x80 の四角を 16 x 8 個（Y 8 段 x U 4 段 x V 4 段）。10 ビットの値
        let color = |i: usize| [[64u16, 150, 300, 450, 600, 750, 850, 940][i / 16], [64, 300, 512, 960][i / 4 % 4], [64, 300, 512, 960][i % 4]];
        let (w, h) = (1280usize, 640usize);
        let at = |x: usize, y: usize| color(y / 80 * 16 + x / 80);
        let mut data: Vec<u8> = (0..w * h).flat_map(|i| (at(i % w, i / w)[0] << 6).to_le_bytes()).collect();
        data.extend((0..w * h / 4).flat_map(|i| at(i % (w / 2) * 2, i / (w / 2) * 2)[1..].iter().flat_map(|v| (v << 6).to_le_bytes()).collect::<Vec<u8>>()));
        std::fs::write(dir.join("p.yuv"), data.repeat(3)).unwrap();
        for (name, trc, prim, space) in [
            ("pq", "smpte2084", "bt2020", "bt2020nc"),
            ("hlg", "arib-std-b67", "bt2020", "bt2020nc"),
            ("wide", "bt2020-10", "bt2020", "bt2020nc"),
            ("sdr", "bt709", "bt709", "bt709"),
        ] {
            let p = dir.join(format!("{name}.mp4"));
            let tag = format!("setparams=range=tv:color_primaries={prim}:color_trc={trc}:colorspace={space}");
            let args = ["-v", "error", "-y", "-f", "rawvideo", "-pixel_format", "p010le", "-video_size", "1280x640", "-framerate", "30", "-i"];
            let ok = std::process::Command::new(&ff).args(args).arg(dir.join("p.yuv")).args(["-vf", &tag, "-c:v", "hevc_nvenc", "-tune", "lossless", "-pix_fmt", "p010le"]).arg(&p).stderr(std::process::Stdio::null()).status().unwrap().success();
            if !ok {
                continue; // NVENC のない PC
            }
            let Ok(mut d) = VideoDecoder::open_kinds(&p, 640, 320, OutFormat::Yuv420p10, false, &[HwKind::D3d12]) else { continue };
            for n in 0..3 {
                let f = d.next_frame().unwrap().unwrap();
                if n == 0 && d.hw_kind().is_none() {
                    break; // D3D12VA のない PC
                }
                let v = |i: usize| u16::from_le_bytes([f.data[i * 2], f.data[i * 2 + 1]]) as i32;
                for i in 0..128 {
                    let (x, y) = (i % 16 * 40 + 20, i / 16 * 40 + 20);
                    let c = y / 2 * 320 + x / 2;
                    let got = [v(y * 640 + x), v(640 * 320 + c), v(640 * 320 * 5 / 4 + c)];
                    assert!(got.iter().zip(color(i)).all(|(a, b)| (a - b as i32).abs() <= 1), "{name} {n}: {:?} → {got:?}", color(i));
                }
            }
            assert_eq!(d.hw_kind(), Some(HwKind::D3d12), "{name}");
            println!("{name}: D3D12VA の値は元のまま");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Intel の第 9 世代の内蔵 GPU では、DirectX 12 で読まない
    #[test]
    fn gen9_intel_gpus_do_not_decode_with_directx() {
        let hevc = ffi::AVCodecID::AV_CODEC_ID_HEVC;
        let bad = |kind, gpu| crashes(hevc, kind, Some(gpu));
        assert_eq!(bad(HwKind::D3d12, "Intel(R) UHD Graphics 630"), cfg!(windows));
        assert!(!bad(HwKind::D3d12, "Intel(R) UHD Graphics 770") && !bad(HwKind::D3d12, "Intel(R) Arc(TM) A380 Graphics"));
        assert!(!bad(HwKind::D3d12, "AMD Radeon RX 6600 XT") && !bad(HwKind::D3d12, "NVIDIA GeForce GTX 660") && !bad(HwKind::Vulkan, "Intel(R) UHD Graphics 630") && !crashes(hevc, HwKind::D3d12, None));
    }

    /// Vulkan で読むのは、GPU の映像の専用回路で読める形式だけ（FFV1 などを GPU の計算で読まない）
    #[test]
    fn vulkan_only_uses_the_video_engine() {
        use ffi::AVCodecID::*;
        crate::init();
        for id in [AV_CODEC_ID_FFV1, AV_CODEC_ID_PRORES, AV_CODEC_ID_DPX, AV_CODEC_ID_MPEG4] {
            assert!(hw_decoder(id, HwKind::Vulkan).is_none(), "{id:?}");
        }
        // この ffmpeg に入っている経路か（DirectX 12 は Windows だけ。Homebrew のものには CUDA も Vulkan もない）
        let built = |k: HwKind| {
            let mut t = ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE;
            loop {
                // SAFETY: 種類の一覧をたどるだけ
                t = unsafe { ffi::av_hwdevice_iterate_types(t) };
                if t == ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_NONE || t == k.device_type() {
                    return t == k.device_type();
                }
            }
        };
        assert!(cfg!(not(windows)) || HwKind::ALL.into_iter().all(built));
        assert!(!built(HwKind::Vulkan) || hw_decoder(AV_CODEC_ID_HEVC, HwKind::Vulkan).is_some() && hw_decoder(AV_CODEC_ID_H264, HwKind::Vulkan).is_some());
        for kind in [HwKind::Cuda, HwKind::D3d12] {
            assert!(hw_decoder(AV_CODEC_ID_FFV1, kind).is_none() && hw_decoder(AV_CODEC_ID_HEVC, kind).is_some() == built(kind));
        }
    }

    /// 自動では CUDA → D3D12VA → Vulkan の順。確かめで使えないと分かった経路は飛ばす。CPU は GPU を使わない
    #[test]
    fn order_skips_failed_probe() {
        assert_eq!(DecodePath::Auto.order(), &[HwKind::Cuda, HwKind::D3d12, HwKind::Vulkan]);
        assert!(DecodePath::Cpu.order().is_empty());
        for p in DecodePath::ALL {
            assert_eq!(DecodePath::from_str(p.as_str()), p);
        }
        let saved = PROBED.lock().unwrap().clone();
        let before = path();
        set_path(DecodePath::Auto);
        PROBED.lock().unwrap().insert(HwKind::Cuda, Err("試験".into()));
        PROBED.lock().unwrap().insert(HwKind::D3d12, Ok(()));
        assert_eq!(kinds_to_try(), vec![HwKind::D3d12, HwKind::Vulkan]);
        // 合成の GPU が内蔵 GPU なら、自動では D3D12VA・Vulkan を飛ばす
        set_integrated_gpu(true);
        assert_eq!(kinds_to_try(), vec![]);
        set_integrated_gpu(false);
        // 読んでいる途中で失敗した経路も、以後は飛ばす
        assert!(mark_runtime_failure(HwKind::D3d12));
        assert!(!mark_runtime_failure(HwKind::D3d12));
        assert_eq!(kinds_to_try(), vec![HwKind::Vulkan]);
        RUNTIME_FAILED.lock().unwrap().remove(&HwKind::D3d12);
        // 対応していない形式は、その形式だけ飛ばす (経路は止めない)
        let mpeg2 = StreamKind { codec: 2, format: 0, large: false };
        let hevc = StreamKind { codec: 173, format: 0, large: false };
        assert!(mark_unsupported(HwKind::D3d12, mpeg2));
        assert!(!mark_unsupported(HwKind::D3d12, mpeg2));
        assert!(is_unsupported(HwKind::D3d12, mpeg2));
        assert!(!is_unsupported(HwKind::D3d12, hevc));
        assert!(!is_unsupported(HwKind::Vulkan, mpeg2));
        assert_eq!(kinds_to_try(), vec![HwKind::D3d12, HwKind::Vulkan]);
        forget_unsupported(HwKind::D3d12, mpeg2);
        set_path(DecodePath::Cuda);
        assert!(kinds_to_try().is_empty());
        *PROBED.lock().unwrap() = saved;
        set_path(before);
    }
}

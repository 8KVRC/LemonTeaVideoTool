//! プロキシ作成（外部 ffmpeg.exe を呼ぶ）。
//!
//! - 映像: H.265。長辺を 426 / 640 / 854 / 1280 に縮小する（環境設定の解像度 240 / 360 / 480 / 720。短辺は縦横比に合わせて偶数に。
//!   拡大はしない）。スクラブの応答のため GOP は 0.5 秒。8 ビット 4:2:0
//! - 音声: 全部のトラックを同じ並びで残す。環境設定の「圧縮」(既定) / 「ロスレス」と元の形式で決める（`audio_plan`）
//! - 透過付きの素材: 透明（アルファマット）も H.265 で、隣の `<名前>_Proxy.alpha.mkv` に作る（`matte`。`AlphaSrc`）
//! - コンテナ: Matroska（`Proxies/<名前>_Proxy.mkv`）。作ったときの設定をタグ `TAG` に書く（`read_tag`）。
//!   以前の `.mov`・`.mp4` のプロキシはそのまま使う（作り直さない。`io::find_conventional_proxy`）
//! - 同時に複数作るとき（`create_many`）は、GPU に 1 本ずつ割り振る（`encoder_slots`）。同時に作る数は GPU 1 台につき 1 本で、
//!   デコーダー（NVDEC・VCN・メディアエンジン）を複数持つ GPU だけその数まで増やす（`decoder_count`。8K などの重い素材では
//!   エンコードよりデコードが詰まるため）。NVIDIA は NVENC、Intel は QSV、AMD は AMF で作る（内蔵 GPU も使う）。GPU が無ければ CPU で 1 本ずつ。
//!   その GPU で作れなかったものは、CPU でデコードし直す → CPU のエンコーダーで作り直す
//! - 作るものよりデコーダーが多いとき（素材が 1 本だけなど）は、1 本の素材をキーフレームで区切った区間に分けて、余ったデコーダーで
//!   同時に作り、無劣化でつなぐ（`create_split`。同じ種類のエンコーダーどうしで。複数の GPU にまたがってよい）。
//!   作ったものの映像のフレームの数と長さが元と合わなければ、分けずに作り直す
//! - GPU でデコードできないとき（GPU が対応していない形式・内蔵 GPU など）は CPU でデコードする。CPU もデコーダー 1 基として数え、
//!   CPU でデコードする作成（CPU のエンコーダーで作るものも）は全体で同時に 1 本まで（`with_cpu_decode`。ほかの GPU は GPU で
//!   デコードできるものを続けて作る）。GPU がまったく無いときも CPU で 1 本ずつ

use lemonteavideo_core::Rational;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

/// 環境設定（全機能共通の設定ファイル）の項目名: 解像度（"240" / "360" / "480" / "720"）
pub const SETTING_RESOLUTION: &str = "proxy_resolution";
/// 環境設定の項目名: 音声（"compressed" / "lossless"）
pub const SETTING_AUDIO: &str = "proxy_audio";
/// 環境設定の項目名: 素材の隣に書けないときは別のフォルダに作るか（真偽。既定はオン）と、そのフォルダ（空なら `default_spare_dir`）
pub const SETTING_SPARE: &str = "proxy_spare";
pub const SETTING_SPARE_DIR: &str = "proxy_spare_dir";
/// 作ったときの設定を書くタグ（Matroska のタグ）
pub const TAG: &str = "LEMONTEAVIDEO_PROXY";
/// 焼き込んだ素材の映像の処理の印（`SourceFx::signature`。処理があるときだけ書く）を書くタグ
pub const FX_TAG: &str = "LEMONTEAVIDEO_PROXY_FX";

/// プロキシの映像の形式 (画面に出す名前)
pub const CODEC: &str = if lemonteavideo_core::edition::LEGACY { "MPEG-2" } else { "H.265/HEVC" };

/// プロキシの解像度（短辺の目安。実際は長辺を決め、短辺は縦横比に合わせる）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyResolution {
    /// 古い Windows 向けの版の既定 (docs/LEGACY.md)
    #[cfg_attr(ltv_legacy, default)]
    R240,
    #[cfg_attr(not(ltv_legacy), default)]
    R360,
    R480,
    R720,
}

impl ProxyResolution {
    pub const ALL: [ProxyResolution; 4] = [ProxyResolution::R240, ProxyResolution::R360, ProxyResolution::R480, ProxyResolution::R720];

    /// 長辺の画素数
    pub fn long_side(self) -> u32 {
        match self {
            ProxyResolution::R240 => 426,
            ProxyResolution::R360 => 640,
            ProxyResolution::R480 => 854,
            ProxyResolution::R720 => 1280,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ProxyResolution::R240 => "240",
            ProxyResolution::R360 => "360",
            ProxyResolution::R480 => "480",
            ProxyResolution::R720 => "720",
        }
    }

    /// 知らない値は既定（360）
    pub fn from_str(s: &str) -> ProxyResolution {
        Self::ALL.into_iter().find(|r| r.as_str() == s.trim()).unwrap_or_default()
    }
}

/// プロキシの音声
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyAudio {
    /// 非可逆圧縮の音声はそのまま写し、非圧縮・可逆圧縮は Opus 192 kbps に
    #[default]
    Compressed,
    /// 非圧縮・可逆圧縮は同じビット深度・サンプリングレートの FLAC（float なら WavPack）に。非可逆圧縮の音声はそのまま写す
    Lossless,
}

impl ProxyAudio {
    pub const ALL: [ProxyAudio; 2] = [ProxyAudio::Compressed, ProxyAudio::Lossless];

    pub fn as_str(self) -> &'static str {
        match self {
            ProxyAudio::Compressed => "compressed",
            ProxyAudio::Lossless => "lossless",
        }
    }

    /// 知らない値は既定（圧縮）
    pub fn from_str(s: &str) -> ProxyAudio {
        Self::ALL.into_iter().find(|r| r.as_str() == s.trim()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProxySettings {
    pub resolution: ProxyResolution,
    pub audio: ProxyAudio,
    /// 画質（NVENC の -cq。ほかのエンコーダーはこれに合わせる）
    pub cq: u32,
    /// GOP 秒数（キーフレーム間隔）。短いほどシークが速い
    pub gop_secs: f64,
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings { resolution: ProxyResolution::default(), audio: ProxyAudio::default(), cq: 30, gop_secs: 0.5 }
    }
}

impl ProxySettings {
    /// 環境設定（全機能共通の設定ファイル）の解像度・音声で。コマンドライン版・AI 操作も同じ設定で作る
    pub fn load() -> ProxySettings {
        let get = |k: &str| crate::ffmpeg_exe::read_setting(k).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        ProxySettings { resolution: ProxyResolution::from_str(&get(SETTING_RESOLUTION)), audio: ProxyAudio::from_str(&get(SETTING_AUDIO)), ..Default::default() }
    }

    /// プロキシのファイルに書く設定（`TAG` の値）
    pub fn tag(&self) -> String {
        format!("resolution={};audio={}", self.resolution.as_str(), self.audio.as_str())
    }
}

/// 素材の隣に書けないときにプロキシを作るフォルダの既定（`%LOCALAPPDATA%\lemonteavideo\proxies`）
pub fn default_spare_dir() -> Option<PathBuf> {
    lemonteavideo_core::dirs::local().map(|d| d.join("lemonteavideo").join("proxies"))
}

/// 素材の隣に書けないときにプロキシを作るフォルダを決める（`on` が false なら作らない。`dir` が空なら既定のフォルダ）
pub fn use_spare_dir(on: bool, dir: &str) {
    let dir = if dir.trim().is_empty() { default_spare_dir() } else { Some(PathBuf::from(dir.trim())) };
    lemonteavideo_core::io::set_spare_proxy_dir(dir.filter(|_| on));
}

/// 環境設定（全機能共通の設定ファイル）のとおりに `use_spare_dir`。プロキシを作る・探すアプリの始めに 1 回呼ぶ
pub fn load_spare_dir() {
    let on = crate::ffmpeg_exe::read_setting(SETTING_SPARE).and_then(|v| v.as_bool()).unwrap_or(true);
    let dir = crate::ffmpeg_exe::read_setting(SETTING_SPARE_DIR).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    use_spare_dir(on, &dir);
}

/// プロキシの解像度: 長辺を `long_side` に縮小し、短辺は縦横比に合わせる（縦長の素材も長辺で決める）。
/// とても細長い素材（32:9 など）は、短辺が `hw::SMALLEST` を下回らない大きさにする（それより小さい H.265 は、GPU で読めない）。
/// どちらも偶数に丸める。元より大きくはしない
pub fn proxy_size(w: u32, h: u32, long_side: u32) -> (u32, u32) {
    let mut s = long_side as f64 / w.max(h).max(1) as f64;
    // 4:3 の素材が多い版では、短辺も名前 (240 など) を超えない大きさにする (640x480 → 320x240。長辺だけで決めると 426x320)
    if lemonteavideo_core::edition::LEGACY {
        s = s.min((long_side as f64 * 9.0 / 32.0).round() * 2.0 / w.min(h).max(1) as f64);
    }
    let s = s.max(crate::hw::SMALLEST as f64 / w.min(h).max(1) as f64).min(1.0);
    let even = |x: u32| {
        let v = ((x as f64 * s / 2.0).round() as u32) * 2;
        v.min(x / 2 * 2).max(2)
    };
    (even(w), even(h))
}

/// ffmpeg の libkvazaar は幅・高さが 8 の倍数でないと開けない（854x480 など）。
/// Kvazaar で作るプロキシだけ、いちばん近い 8 の倍数にする（縦横比のずれは 0.5% ほどまで。プロキシは元の大きさに伸ばして使う）
pub fn kvazaar_size((w, h): (u32, u32)) -> (u32, u32) {
    let r8 = |x: u32| (((x + 4) / 8) * 8).max(8);
    (r8(w), r8(h))
}

/// このエンコーダーで作るプロキシの大きさ（`proxy_size`。Kvazaar なら 8 の倍数に）
fn proxy_size_for(w: u32, h: u32, long_side: u32, backend: &Backend, cpu: CpuEncoder) -> (u32, u32) {
    let sz = proxy_size(w, h, long_side);
    if matches!(backend, Backend::Cpu) && cpu == CpuEncoder::Kvazaar { kvazaar_size(sz) } else { sz }
}

// ---------------------------------------------------------------------------
// 音声
// ---------------------------------------------------------------------------

/// 元の音声トラックの形式
#[derive(Debug, Clone, PartialEq)]
pub struct SrcAudio {
    /// FFmpeg のコーデック名（pcm_s24le・flac・aac など）
    pub codec: String,
    /// 浮動小数点のサンプル
    pub float: bool,
    /// ビット深度（整数のとき。24 ビットの PCM は 24）
    pub bits: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioKind {
    Uncompressed,
    Lossless,
    Lossy,
}

/// コーデック名から: 非圧縮（PCM。A-law・μ-law は除く）・可逆圧縮・非可逆圧縮（ほか全部）
pub fn audio_kind(codec: &str) -> AudioKind {
    const LOSSLESS: &[&str] = &["flac", "alac", "wavpack", "tta", "mlp", "truehd", "ape", "mp4als", "shorten", "tak", "s302m"];
    if codec.starts_with("pcm_") && !matches!(codec, "pcm_alaw" | "pcm_mulaw" | "pcm_vidc") {
        AudioKind::Uncompressed
    } else if LOSSLESS.contains(&codec) {
        AudioKind::Lossless
    } else {
        AudioKind::Lossy
    }
}

/// 音声トラックをどうするか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioPlan {
    /// そのまま写す（-c:a copy）
    Copy,
    /// Opus 192 kbps（この ffmpeg に libopus がなければ AAC 192 kbps）
    Opus,
    /// FLAC（最高圧縮）。`bits` は元のビット深度（16 以下は 16 ビット、24 以下は 24 ビット、それより上は 32 ビット）
    Flac { bits: u32 },
    /// WavPack（float のまま。速い設定）
    WavPack,
    /// AAC 192 kbps（ほかで作れなかったときの代わり）
    Aac,
}

impl AudioPlan {
    /// 作れなかったときの代わり（写せない形式・Opus にできないチャンネル数など）
    fn fallback(self, mode: ProxyAudio) -> AudioPlan {
        match (self, mode) {
            (AudioPlan::Copy, ProxyAudio::Lossless) => AudioPlan::Flac { bits: 24 },
            (AudioPlan::Copy | AudioPlan::Opus, _) => AudioPlan::Aac,
            (p, _) => p,
        }
    }
}

/// 元の音声トラックと設定から、どうするかを決める
pub fn audio_plan(a: &SrcAudio, mode: ProxyAudio) -> AudioPlan {
    if audio_kind(&a.codec) == AudioKind::Lossy {
        return AudioPlan::Copy;
    }
    match mode {
        ProxyAudio::Compressed => AudioPlan::Opus,
        ProxyAudio::Lossless if a.float => AudioPlan::WavPack,
        ProxyAudio::Lossless => AudioPlan::Flac { bits: a.bits },
    }
}

/// 出力の `j` 本目の音声の ffmpeg の引数
fn audio_args(j: usize, plan: AudioPlan, libopus: bool) -> Vec<String> {
    let k = |o: &str| format!("-{o}:a:{j}");
    match plan {
        AudioPlan::Copy => vec![k("c"), "copy".into()],
        AudioPlan::Opus if libopus => vec![k("c"), "libopus".into(), k("b"), "192k".into()],
        AudioPlan::Opus | AudioPlan::Aac => vec![k("c"), "aac".into(), k("b"), "192k".into()],
        AudioPlan::Flac { bits } => {
            // FLAC のビット深度は元の bits_per_raw_sample を ffmpeg が引き継ぐ（24 ビットの PCM → s32 で 24 ビットの FLAC）。
            // 32 ビットの FLAC は ffmpeg では試験的な扱い
            let mut a = vec![k("c"), "flac".into(), k("compression_level"), "12".into(), k("sample_fmt"), if bits <= 16 { "s16" } else { "s32" }.into()];
            if bits > 24 {
                a.extend([k("strict"), "experimental".into()]);
            }
            a
        }
        // 圧縮のレベルを上げるととても遅くなる（21 分のステレオで 0: 1.6 秒、1: 2.4 秒、3: 17 秒、5: 47 秒。大きさは 0.3% も変わらない）
        AudioPlan::WavPack => vec![k("c"), "wavpack".into(), k("compression_level"), "0".into()],
    }
}

/// 元のファイルの音声トラック（並びは `-map 0:a` と同じ）の形式。デコーダーを開いて、サンプルの形式・ビット深度を読む
pub fn source_audio(path: &Path) -> crate::Result<Vec<SrcAudio>> {
    use ffmpeg_next as ff;
    crate::init();
    let ictx = ff::format::input(path)?;
    let mut out = Vec::new();
    for st in ictx.streams() {
        if st.parameters().medium() != ff::media::Type::Audio {
            continue;
        }
        let ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
        let codec = ctx.id().name().to_string();
        let (float, bits) = match ctx.decoder().audio() {
            Ok(dec) => {
                let fmt = dec.format();
                let float = matches!(fmt, ff::format::Sample::F32(_) | ff::format::Sample::F64(_));
                // SAFETY: 開いたデコーダーの AVCodecContext を読むだけ
                let raw = unsafe { (*dec.as_ptr()).bits_per_raw_sample }.max(0) as u32;
                (float, if raw > 0 { raw } else { (fmt.bytes() * 8) as u32 })
            }
            // デコーダーがない形式（そのまま写すことになる）
            Err(_) => (false, 24),
        };
        out.push(SrcAudio { codec, float, bits });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// エンコーダーと GPU
// ---------------------------------------------------------------------------

/// 映像のエンコーダーの種類と、使う GPU
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// NVIDIA NVENC（`gpu` は CUDA の GPU の番号）
    /// `steps`: 前の世代の NVENC が対応していない所を、何段外したか（P7 → P5 → B フレームなし。`presets::stepped`）
    Nvenc { gpu: u32, steps: usize },
    /// Intel QSV（`adapter` は D3D11 のアダプターの番号。None はドライバーに任せる）
    Qsv { adapter: Option<u32>, integrated: bool },
    /// AMD AMF
    Amf { adapter: Option<u32>, integrated: bool },
    /// CPU（libx265 → libkvazaar → MPEG-4 の、この ffmpeg にあるもの）
    Cpu,
}

impl Backend {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Backend::Nvenc { .. } => "NVENC",
            Backend::Qsv { .. } => "QSV",
            Backend::Amf { .. } => "AMF",
            Backend::Cpu => "CPU",
        }
    }

    /// GPU でデコードしてみるか。内蔵 GPU は CPU でデコードする（内蔵 GPU で 8K を何本もデコードすると不安定だった。`hw::integrated_gpu` と同じ考え）
    fn hw_decode(&self) -> bool {
        match self {
            Backend::Nvenc { .. } => true,
            Backend::Qsv { adapter, integrated } | Backend::Amf { adapter, integrated } => adapter.is_some() && !integrated,
            Backend::Cpu => false,
        }
    }

    /// 入力の前に置く、GPU の装置の指定
    fn device_args(&self) -> Vec<String> {
        match self {
            Backend::Qsv { adapter: Some(n), .. } => ["-init_hw_device".into(), format!("d3d11va=dx:{n}"), "-init_hw_device".into(), "qsv=qs@dx".into(), "-filter_hw_device".into(), "qs".into()].into(),
            Backend::Amf { adapter: Some(n), .. } => ["-init_hw_device".into(), format!("d3d11va=dx:{n}"), "-filter_hw_device".into(), "dx".into()].into(),
            _ => Vec::new(),
        }
    }

    /// GPU でデコードする指定（入力の前）
    fn decode_args(&self) -> Vec<String> {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        match self {
            Backend::Nvenc { gpu, .. } => v(&["-hwaccel", "cuda", "-hwaccel_device", &gpu.to_string(), "-hwaccel_output_format", "cuda"]),
            Backend::Qsv { adapter: Some(_), .. } | Backend::Amf { adapter: Some(_), .. } => v(&["-hwaccel", "d3d11va", "-hwaccel_device", "dx"]),
            _ => Vec::new(),
        }
    }

    /// CPU で縮小したあと、エンコーダーに渡す前のフィルター（指定したアダプターの GPU へ送る）
    fn upload_filter(&self) -> &'static str {
        match self {
            Backend::Qsv { adapter: Some(_), .. } => "format=nv12,hwupload=extra_hw_frames=16",
            Backend::Amf { adapter: Some(_), .. } => "format=nv12,hwupload",
            _ => "format=yuv420p",
        }
    }

    /// 映像のエンコーダーの引数（-g まで）
    fn encoder_args(&self, cq: u32, gop: u32, cpu: CpuEncoder) -> Vec<String> {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let q = cq.to_string();
        let mut a = match self {
            // 書き出しの基本の設定 (master。docs/PLAN.md) から。プロキシは小さく作りたいので固定 QP ではなく画質の目標 (-cq) の VBR
            Backend::Nvenc { gpu, steps } => crate::presets::stepped(v(&[
                "-c:v", "hevc_nvenc", "-gpu", &gpu.to_string(), "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", &q, "-b:v", "0", "-multipass", "fullres",
                "-rc-lookahead", &gop.min(29).to_string(), "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2",
            ]), *steps),
            Backend::Qsv { .. } => v(&["-c:v", "hevc_qsv", "-preset", "medium", "-global_quality", &q]),
            Backend::Amf { .. } => v(&["-c:v", "hevc_amf", "-usage", "transcoding", "-quality", "balanced", "-rc", "cqp", "-qp_i", &q, "-qp_p", &q]),
            // x265 / Kvazaar は NVENC の CQ より少し低めで同じくらいの画質。
            // Kvazaar の period は B-GOP（preset の既定は 16）の倍数でないと開けないので、B-GOP を使わない（gop=0）
            Backend::Cpu => match cpu {
                CpuEncoder::X265 => v(&["-c:v", "libx265", "-preset", "fast", "-crf", &cq.saturating_sub(2).to_string(), "-x265-params", "log-level=error"]),
                CpuEncoder::Kvazaar => v(&["-c:v", "libkvazaar", "-kvazaar-params", &format!("preset=veryfast,qp={},gop=0,period={gop}", cq.saturating_sub(2))]),
                // H.264 は H.265 より少し低めの CRF で同じくらいの画質
                CpuEncoder::X264 => v(&["-c:v", "libx264", "-preset", "veryfast", "-crf", &cq.saturating_sub(5).to_string()]),
                CpuEncoder::Mpeg4 => v(&["-c:v", "mpeg4", "-q:v", "5"]),
                // H.262。B フレームなし (シークが速く、古い CPU で軽い)。-strict -2 は、決まりにないフレームレート (15 FPS など) のため
                CpuEncoder::Mpeg2 => v(&["-c:v", "mpeg2video", "-q:v", "5", "-bf", "0", "-strict", "-2"]),
            },
        };
        a.extend(["-g".into(), gop.to_string()]);
        a
    }
}

/// CPU の映像のエンコーダー（H.265 を優先。同梱の LGPL 版の ffmpeg には x265 がなく Kvazaar がある）。
/// H.265 で作れないときの最後の手段として H.264（x264）、それもなければ MPEG-4（どの ffmpeg にもある）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuEncoder {
    X265,
    Kvazaar,
    X264,
    Mpeg4,
    /// 古い Windows 向けの版で、いつも使う
    Mpeg2,
}

impl CpuEncoder {
    /// 試す順（一覧にあるもの。最後は必ず MPEG-4）
    fn candidates(list: &str) -> Vec<CpuEncoder> {
        if lemonteavideo_core::edition::LEGACY {
            return vec![CpuEncoder::Mpeg2];
        }
        let has = |n: &str| list.lines().any(|l| l.split_whitespace().nth(1) == Some(n));
        let mut v: Vec<CpuEncoder> = [(CpuEncoder::X265, "libx265"), (CpuEncoder::Kvazaar, "libkvazaar"), (CpuEncoder::X264, "libx264")].into_iter().filter(|(_, n)| has(n)).map(|x| x.0).collect();
        v.push(CpuEncoder::Mpeg4);
        v
    }
}

/// この ffmpeg.exe にあるエンコーダー（`-encoders` の一覧から）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoders {
    pub cpu: CpuEncoder,
    pub libopus: bool,
    pub nvenc: bool,
    pub qsv: bool,
    pub amf: bool,
}

impl Encoders {
    fn from_list(list: &str) -> Encoders {
        let has = |n: &str| list.lines().any(|l| l.split_whitespace().nth(1) == Some(n));
        let cpu = CpuEncoder::candidates(list)[0];
        Encoders { cpu, libopus: has("libopus"), nvenc: has("hevc_nvenc"), qsv: has("hevc_qsv"), amf: has("hevc_amf") }
    }
}

fn command(ffmpeg: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.stdin(std::process::Stdio::null());
    crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// ffmpeg を実行して (成功したか, 標準出力 + 標準エラー出力)
fn ffmpeg_output(ffmpeg: &Path, args: &[String]) -> (bool, String) {
    match command(ffmpeg).args(args).output() {
        Ok(o) => (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))),
        Err(_) => (false, String::new()),
    }
}

/// この ffmpeg.exe にあるエンコーダー（ffmpeg.exe ごとに 1 回だけ調べて覚える）。
/// CPU のエンコーダーは、一覧にあっても実際に符号化できるかを確かめ、x265 → Kvazaar → x264 → MPEG-4 の順に最初に使えるもの
/// （同梱の LGPL 版の Kvazaar は、`ffmpeg_exe::KVAZAAR_SAFE_ENV` なしでは i9-14900K で 1 フレームでも落ちる）
pub fn encoders(ffmpeg: &Path) -> Encoders {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Encoders>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(e) = cache.lock().unwrap().get(ffmpeg) {
        return *e;
    }
    let (_, list) = ffmpeg_output(ffmpeg, &["-hide_banner".into(), "-encoders".into()]);
    let mut e = Encoders::from_list(&list);
    e.cpu = CpuEncoder::candidates(&list).into_iter().find(|c| *c == CpuEncoder::Mpeg4 || encoder_works_with(ffmpeg, &Backend::Cpu, *c)).unwrap_or(CpuEncoder::Mpeg4);
    cache.lock().unwrap().insert(ffmpeg.to_path_buf(), e);
    e
}

/// 同時に 1 本ずつプロキシを作る場所（エンコーダーと GPU）
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub backend: Backend,
    /// GPU の名前（CPU なら空）
    pub gpu: String,
    /// その GPU の中での番号（0 から。デコーダーが 2 つなら 0〜1）
    pub engine: u32,
}

impl Slot {
    /// 「NVENC 1 (NVIDIA GeForce RTX 5090)」など
    pub fn label(&self) -> String {
        if self.gpu.is_empty() { self.backend.kind_label().to_string() } else { format!("{} {} ({})", self.backend.kind_label(), self.engine + 1, self.gpu) }
    }
}

/// GPU の名前から、デコーダー（NVIDIA は NVDEC、AMD は VCN、Intel はメディアエンジン）の数。
/// プロキシを同時に作る数はこれで決める（GPU 1 台につき 1 本、デコーダーを複数持つ GPU だけその数）。
/// 表にない GPU・ノート PC 向けの GPU（名前に「Laptop」）・分からない GPU は 1。`vendor` は PCI のベンダー ID（0x10de NVIDIA・0x1002 AMD・0x8086 Intel）
pub fn decoder_count(vendor: u16, name: &str) -> u32 {
    let n = name.to_ascii_uppercase();
    if n.contains("LAPTOP") || (n.contains("MAX-Q") && !n.contains("RTX PRO 6000")) {
        return 1;
    }
    match vendor {
        0x10de => {
            // NVIDIA の公表の表（Video Encode and Decode GPU Support Matrix）と製品ページの NVDEC の数。2 以上のものだけ。
            // 長い名前を先に（"RTX PRO 4500 BLACKWELL SERVER" を "RTX PRO 4500" より、"RTX 4000 SFF ADA" を、"L40" を "L4" より先に）
            const TABLE: &[(&str, u32)] = &[
                ("RTX PRO 6000", 4),
                ("RTX PRO 5000", 3),
                // サーバー版は 3、ワークステーション版は 2（製品ページ「2x 6th Gen」）
                ("RTX PRO 4500 BLACKWELL SERVER", 3),
                ("RTX PRO 4500", 2),
                ("RTX PRO 4000", 2),
                ("RTX 5090", 2),
                ("RTX 5080", 2),
                ("RTX 6000 ADA", 3),
                ("RTX 5000 ADA", 2),
                ("RTX 4500 ADA", 2),
                ("RTX 4000 SFF ADA", 2),
                ("RTX 4000 ADA", 2),
                ("RTX A6000", 2),
                ("RTX A5500", 2),
                ("RTX A5000", 2),
                ("QUADRO RTX 5000", 2),
                ("QUADRO RTX 4000", 2),
                ("L40", 3),
                ("L4", 4),
                ("A40", 2),
                ("A16", 2),
                ("A10", 2),
                ("A2", 2),
                ("T4", 2),
            ];
            TABLE.iter().find(|(k, _)| has_words(&n, k)).map(|x| x.1).unwrap_or(1)
        }
        // 外付けの Arc（A / B シリーズ）はメディアエンジンが 2 つ
        0x8086 if discrete_arc(&n) => 2,
        // RX 7900 系・Radeon PRO W7800 / W7900 は VCN が 2 つ
        0x1002 if n.contains("7900") || n.contains("W7800") => 2,
        _ => 1,
    }
}

/// `upper` に `key` が単語として入っているか（"L4" は "L40S" に、"A2" は "A2000" に当てはまらない）
fn has_words(upper: &str, key: &str) -> bool {
    let b = upper.as_bytes();
    upper.match_indices(key).any(|(i, _)| {
        let before = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        let j = i + key.len();
        let after = j >= b.len() || !b[j].is_ascii_alphanumeric() || (key == "L40" && b[j] == b'S');
        before && after
    })
}

/// D3D11 のアダプター（ffmpeg が使える GPU）
#[derive(Debug, Clone, PartialEq)]
pub struct Adapter {
    pub index: u32,
    /// PCI のベンダー ID（0x10de NVIDIA・0x1002 AMD・0x8086 Intel）
    pub vendor: u16,
    pub device: u16,
    pub name: String,
}

impl Adapter {
    /// 内蔵 GPU らしいか（名前から。Intel は Arc の A / B シリーズ以外、AMD は RX・PRO 以外）
    pub fn integrated(&self) -> bool {
        let n = self.name.to_ascii_uppercase();
        match self.vendor {
            0x8086 => !discrete_arc(&n),
            // 「RX Vega 11 Graphics」は Ryzen の内蔵（単体は「RX Vega 56」）
            0x1002 => (!n.contains("RX") && !n.contains("PRO")) || (n.contains("VEGA") && n.trim_end().ends_with("GRAPHICS")),
            _ => false,
        }
    }

    /// その GPU のデコーダーの数（`decoder_count`。分からなければ 1）
    pub fn decoders(&self) -> u32 {
        decoder_count(self.vendor, &self.name)
    }
}

/// 外付けの Intel Arc（「Arc(TM) A770」「Arc B580」「Arc(TM) Pro B60」など。内蔵の「Arc(TM) Graphics」「Arc(TM) 140V」「Arc B390」は違う）
fn discrete_arc(upper: &str) -> bool {
    let Some(i) = upper.find("ARC") else { return false };
    upper[i..].split(|c: char| c == ' ' || c == ')').any(|w| {
        let b = w.as_bytes();
        let digits = b.iter().skip(1).take_while(|c| c.is_ascii_digit()).count();
        (2..=3).contains(&digits) && (b[0] == b'A' || b[0] == b'B') && !(b[0] == b'B' && digits == 3 && b[1] == b'3')
    })
}

/// 「Using device 8086:4680 (Intel(R) UHD Graphics 770).」から (ベンダー, デバイス, 名前)
fn parse_d3d11_device(log: &str) -> Option<(u16, u16, String)> {
    let l = log.lines().find_map(|l| l.split_once("Using device ").map(|x| x.1))?;
    let (ids, rest) = l.split_once(' ')?;
    let (v, d) = ids.split_once(':')?;
    let name = rest.trim().trim_end_matches('.').trim_start_matches('(').trim_end_matches(')').to_string();
    Some((u16::from_str_radix(v, 16).ok()?, u16::from_str_radix(d, 16).ok()?, name))
}

/// 「[ GPU #0 - < NVIDIA GeForce RTX 5090 > has Compute SM 12.0 ]」から (番号, 名前)
fn parse_nvenc_gpus(log: &str) -> Vec<(u32, String)> {
    log.lines()
        .filter_map(|l| {
            let r = l.split_once("GPU #")?.1;
            let (num, rest) = r.split_once(' ')?;
            let name = rest.split_once('<')?.1.split_once('>')?.0.trim().to_string();
            Some((num.parse().ok()?, name))
        })
        .collect()
}

/// D3D11 のアダプターの一覧（ffmpeg で 1 つずつ装置を作ってみる。同じ GPU が 2 度出ること（仮想ディスプレイなど）があるので、同じものは 1 つに）
pub fn d3d11_adapters(ffmpeg: &Path) -> Vec<Adapter> {
    let mut out: Vec<Adapter> = Vec::new();
    for i in 0..8u32 {
        let args: Vec<String> =
            ["-hide_banner", "-v", "verbose", "-init_hw_device", &format!("d3d11va=dx:{i}"), "-f", "lavfi", "-i", "nullsrc=s=64x64", "-frames:v", "1", "-f", "null", "-"].iter().map(|s| s.to_string()).collect();
        let (ok, log) = ffmpeg_output(ffmpeg, &args);
        if !ok {
            break;
        }
        let Some((vendor, device, name)) = parse_d3d11_device(&log) else { break };
        if !out.iter().any(|a| a.vendor == vendor && a.device == device && a.name == name) {
            out.push(Adapter { index: i, vendor, device, name });
        }
    }
    out
}

/// `backend` で、小さな映像を実際に符号化できるか（エンコーダーがない・その GPU がない・ドライバーが古いなど）
pub fn encoder_works(ffmpeg: &Path, backend: &Backend) -> bool {
    encoder_works_with(ffmpeg, backend, encoders(ffmpeg).cpu)
}

fn encoder_works_with(ffmpeg: &Path, backend: &Backend, cpu: CpuEncoder) -> bool {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error"].iter().map(|s| s.to_string()).collect();
    a.extend(backend.device_args());
    a.extend(["-f", "lavfi", "-i", "color=c=black:s=640x360:r=30", "-frames:v", "2", "-vf", backend.upload_filter()].iter().map(|s| s.to_string()));
    a.extend(backend.encoder_args(30, 15, cpu));
    a.extend(["-an", "-f", "null", "-"].iter().map(|s| s.to_string()));
    ffmpeg_output(ffmpeg, &a).0
}

/// 使える GPU とエンコーダーを調べて、同時に作る場所の一覧にする（ffmpeg.exe ごとに 1 回だけ調べて覚える。数秒かかる）。
/// GPU 1 台につき 1 本、デコーダーを複数持つ GPU だけその数（`decoder_count`）。
/// 並びは割り振る順: NVENC → 外付けの QSV・AMF → 内蔵 GPU。GPU のエンコーダーが無ければ CPU を 1 つ。
///
/// 確認用の環境変数: `LEMONTEAVIDEO_PROXY_ENCODER`（使う種類をコンマ区切りで。nvenc,qsv,amf,cpu）、
/// `LEMONTEAVIDEO_PROXY_JOBS`（同時に作る数の上限）
pub fn encoder_slots(ffmpeg: &Path) -> Vec<Slot> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Vec<Slot>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let found = {
        let hit = cache.lock().unwrap().get(ffmpeg).cloned();
        match hit {
            Some(s) => s,
            None => {
                let s = detect_slots(ffmpeg);
                cache.lock().unwrap().insert(ffmpeg.to_path_buf(), s.clone());
                s
            }
        }
    };
    let only = std::env::var("LEMONTEAVIDEO_PROXY_ENCODER").ok().map(|v| v.to_ascii_lowercase());
    let jobs = std::env::var("LEMONTEAVIDEO_PROXY_JOBS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n > 0);
    filter_slots(found, only.as_deref(), jobs)
}

fn filter_slots(mut slots: Vec<Slot>, only: Option<&str>, jobs: Option<usize>) -> Vec<Slot> {
    let cpu = Slot { backend: Backend::Cpu, gpu: String::new(), engine: 0 };
    if let Some(only) = only {
        let want: Vec<&str> = only.split(',').map(str::trim).collect();
        slots.retain(|s| want.contains(&s.backend.kind_label().to_ascii_lowercase().as_str()));
        if want.contains(&"cpu") {
            slots.push(cpu.clone());
        }
    }
    if slots.is_empty() {
        slots.push(cpu);
    }
    if let Some(n) = jobs {
        slots.truncate(n);
    }
    slots
}

fn detect_slots(ffmpeg: &Path) -> Vec<Slot> {
    let enc = encoders(ffmpeg);
    let mut out = Vec::new();
    // NVIDIA: CUDA の番号で GPU を選ぶ。NVDEC の数だけ同時に（ふつうは 1）
    if enc.nvenc {
        let args: Vec<String> = ["-hide_banner", "-v", "verbose", "-f", "lavfi", "-i", "color=c=black:s=256x256:r=30", "-frames:v", "1", "-c:v", "hevc_nvenc", "-gpu", "list", "-f", "null", "-"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (_, log) = ffmpeg_output(ffmpeg, &args);
        for (gpu, name) in parse_nvenc_gpus(&log) {
            let Some(b) = (0..3).map(|steps| Backend::Nvenc { gpu, steps }).find(|b| encoder_works(ffmpeg, b)) else { continue };
            for e in 0..decoder_count(0x10de, &name) {
                out.push(Slot { backend: b.clone(), gpu: name.clone(), engine: e });
            }
        }
    }
    // Intel・AMD: D3D11 のアダプターごと。指定したアダプターで作れなければ、その種類の最初の 1 つだけはドライバーに任せて試す
    if enc.qsv || enc.amf {
        let mut later = Vec::new();
        let mut unbound_tried = (false, false);
        for a in d3d11_adapters(ffmpeg) {
            let integrated = a.integrated();
            let (bound, unbound, tried) = match a.vendor {
                0x8086 if enc.qsv => (Backend::Qsv { adapter: Some(a.index), integrated }, Backend::Qsv { adapter: None, integrated }, &mut unbound_tried.0),
                0x1002 if enc.amf => (Backend::Amf { adapter: Some(a.index), integrated }, Backend::Amf { adapter: None, integrated }, &mut unbound_tried.1),
                _ => continue,
            };
            let b = if encoder_works(ffmpeg, &bound) {
                Some(bound)
            } else if !*tried {
                *tried = true;
                encoder_works(ffmpeg, &unbound).then_some(unbound)
            } else {
                None
            };
            if let Some(b) = b {
                let slots = (0..a.decoders()).map(|e| Slot { backend: b.clone(), gpu: a.name.clone(), engine: e });
                if integrated { later.extend(slots) } else { out.extend(slots) }
            }
        }
        out.extend(later);
    }
    out
}

// ---------------------------------------------------------------------------
// 作る
// ---------------------------------------------------------------------------

/// 透過付きの素材の形式。色（アルファを掛けたもの）とアルファマットに分ける方法を決める（`matte`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaSrc {
    /// YUV とアルファ（ProRes 4444 など）
    Yuv,
    /// RGB・白黒とアルファ（PNG・アニメーションなど）
    Rgb,
}

impl AlphaSrc {
    /// 素材の映像の形式から（透過付きでなければ None）
    pub fn of(v: &lemonteavideo_core::VideoInfo) -> Option<AlphaSrc> {
        v.alpha.map(|_| if v.pix_fmt.contains("yuva") { AlphaSrc::Yuv } else { AlphaSrc::Rgb })
    }

    /// 映像のフィルタ（入口は `input`、出口は色が `[v]`・マットが `[m]`）。色はアルファを掛けてから縮める（透明な所に隠れている
    /// 色を縁ににじませない）。RGB の素材は、読むときの行列（BT.709）で YUV にする
    fn filter(self, input: &str, pre: &str, scale: &str, tail: &str) -> String {
        let (fmt, matrix) = match self {
            AlphaSrc::Yuv => ("yuva444p", ""),
            AlphaSrc::Rgb => ("gbrap", ":out_color_matrix=bt709:out_range=tv"),
        };
        let (scale, sar) = scale.split_once(',').map_or((scale, String::new()), |(s, r)| (s, format!(",{r}")));
        format!("[{input}]{pre}format={fmt},premultiply=inplace=1,split[pc][pm];[pc]{scale}{matrix}{sar},{tail}[v];[pm]alphaextract,{scale}{sar},{tail}[m]")
    }
}

/// ffmpeg に渡す引数（ffmpeg.exe 自体は含まない）。進捗は `-progress pipe:1` で標準出力に出る。
/// `hw_decode` なら GPU でデコードする（NVENC なら縮小も GPU の上で。8K のフレームを CPU に移さない）。
/// `audio` は元の音声トラックごと（並びは同じ）。`alpha` なら透過付きの素材で、
/// アルファマットも `output` の隣（`io::alpha_matte_path`）に作る（CPU でデコードする）
#[allow(clippy::too_many_arguments)]
pub fn build_args(
    input: &Path,
    output: &Path,
    s: &ProxySettings,
    backend: &Backend,
    hw_decode: bool,
    src_size: (u32, u32),
    fps: Option<Rational>,
    audio: &[AudioPlan],
    enc: &Encoders,
    pre: Option<&str>,
    alpha: Option<AlphaSrc>,
) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-y", "-nostats", "-progress", "pipe:1"].iter().map(|s| s.to_string()).collect();
    a.extend(backend.device_args());
    // 絵の向き（`SourceFx::turn`）は、縮めたあとに直す（`src_size` は、回す前の大きさ）
    let turn = crate::source_fx::lookup(input).and_then(|f| crate::turn::filter(f.turn));
    let tail = turn.map_or_else(|| backend.upload_filter().to_string(), |t| format!("{t},{}", backend.upload_filter()));
    // 素材の映像の処理（インターレース解除・クロップ。`source_fx`）を先に掛けるときは CPU でデコードする
    // 幅か高さが奇数のものも（GPU は偶数に切り上げて渡し、右と下の端に黒い線が 1 本足される）
    let even = src_size.0 % 2 == 0 && src_size.1 % 2 == 0;
    let hw_decode = hw_decode && backend.hw_decode() && pre.is_none() && alpha.is_none() && even;
    if hw_decode {
        a.extend(backend.decode_args());
    }
    // 1 本の HEVC の中のタイル（16K など。NVDEC の 1 枚の上限 8192 を超える）: このアプリがタイルに切り出して、タイルごとの映像の
    // ストリームを NUT で標準入力へ渡す（`merged_tiles`・`hevc_tiles::split_to_writer`）。ffmpeg はタイルごとに NVDEC で読み
    // （GPU の NVDEC が 2 基ならドライバーが振り分ける）、音声は元のファイル（2 番目の入力）から
    let merged = merged_tiles(input, pre);
    if merged.is_some() {
        // ffmpeg は入力ごとに始まりの時刻を 0 にそろえるので、元のファイルで映像が音声より遅れて始まる分を足す
        let late = video_lead(input);
        if late > 0.0005 {
            a.extend(["-itsoffset".into(), format!("{late:.6}")]);
        }
        a.extend(["-f".into(), "nut".into(), "-i".into(), "-".into()]);
    }
    let main = main_video(input);
    // (タイルの素材では、このファイルからは音声だけを使う)
    a.extend(main.iter().filter(|_| merged.is_none()).flat_map(|m| m.flags.input_args(m.stream)));
    // 回転の情報（スマートフォンの縦撮りなど）で ffmpeg に絵を回させない: このアプリは元素材を回さずに読むので、向きと大きさをそろえる
    a.push("-noautorotate".into());
    // 向きを直して作るときは、元のメタデータを外す（残すと、ほかのソフトがもう一度回して見せる）
    if turn.is_some() {
        a.extend(["-display_rotation", "0"].map(String::from));
    }
    a.extend(["-i".into(), input.to_string_lossy().into_owned()]);
    // タイルの素材（`tiles`。16K を 2x2 に分けたものなど）: タイルごとに縮めてから 1 枚につなぐ（NVENC なら縮小は GPU の上で）
    let tiles = if pre.is_none() { merged.clone().or_else(|| crate::tiles::for_open(input, crate::source_fx::lookup(input).as_ref())) } else { None };
    if let Some(l) = &tiles {
        let (pw, ph) = proxy_size_for(l.width, l.height, s.resolution.long_side(), backend, enc.cpu);
        let audio_in = if merged.is_some() { "1:a?" } else { "0:a?" };
        a.extend(["-filter_complex".into(), tile_filter(l, pw, ph, hw_decode && matches!(backend, Backend::Nvenc { .. }), backend.upload_filter()), "-map".into(), "[v]".into(), "-map".into(), audio_in.into()]);
    }
    // 映像トラック: 素材に選んだもの（`SourceFx::video_stream`）か、主な映像（`video::pick_video`。ファイルの 1 本目とは限らない）
    let vmap = main.map(|m| format!("0:{}", m.stream)).unwrap_or_else(|| "0:v:0".into());
    // RGB の素材は、読むときの行列（BT.709）で YUV にする（決めないと BT.601 で計算され、色がずれる）
    let matrix = if main.is_some_and(|m| m.rgb) { crate::codecs::rgb_to_yuv(lemonteavideo_core::ColorSpace::Bt709) } else { String::new() };
    let alpha = alpha.filter(|_| tiles.is_none());
    if tiles.is_none() && alpha.is_none() {
        a.extend(["-map".into(), vmap.clone(), "-map".into(), "0:a?".into()]);
    }
    let (pw, ph) = proxy_size_for(src_size.0, src_size.1, s.resolution.long_side(), backend, enc.cpu);
    let vf = if hw_decode && matches!(backend, Backend::Nvenc { .. }) {
        let scale = crate::hw::cuda_scale(src_size.0, src_size.1, pw, ph, "yuv420p");
        turn.map_or(scale.clone(), |t| format!("{scale},hwdownload,format=yuv420p,{t}"))
    } else {
        // 画素の縦横比は、処理したあとの大きさ（`src_size`）に伸ばして正方形にする
        // （処理したときは、縮小のあと画素を正方形と書く。scale は表示の縦横比を保とうとして画素の縦横比を書き換えるため）
        let (pre, sar) = match pre {
            Some("") => (String::new(), ",setsar=1"),
            Some(p) => (format!("{p},"), ",setsar=1"),
            None => (String::new(), ""),
        };
        if let Some(k) = alpha {
            let fc = k.filter(&vmap, &pre, &format!("scale=w={pw}:h={ph}:flags=lanczos{sar}"), &tail);
            a.extend(["-filter_complex", &fc, "-map", "[v]", "-map", "0:a?"].map(String::from));
            a.extend(["-metadata".into(), format!("{}={}", crate::matte::ALPHA_TAG, crate::matte::ALPHA_KIND)]);
        }
        format!("{pre}scale=w={pw}:h={ph}:flags=lanczos{matrix}{sar},{tail}")
    };
    if tiles.is_none() && alpha.is_none() {
        a.extend(["-vf".into(), vf]);
    }
    // 映像の書き方（色とアルファマットで同じ）。
    // 処理でフレームレートが変わるときは、出すフレームレートを決めて書く（フィルタの時刻のままだと半端なフレームレートになる）
    let mut video = Vec::new();
    if let (Some(_), Some(f)) = (pre, fps) {
        video.extend(["-fps_mode".into(), "cfr".into(), "-r".into(), format!("{}/{}", f.num(), f.den())]);
    }
    let gop = fps.map(|f| (f.as_f64() * s.gop_secs).round().max(1.0) as u32).unwrap_or(30);
    video.extend(backend.encoder_args(s.cq, gop, enc.cpu));
    a.extend(video.iter().cloned());
    for (j, p) in audio.iter().enumerate() {
        a.extend(audio_args(j, *p, enc.libopus));
    }
    a.extend(["-metadata".into(), format!("{TAG}={}", s.tag())]);
    if let Some(sig) = fx_of_input(input) {
        a.extend(["-metadata".into(), format!("{FX_TAG}={sig}")]);
    }
    a.push(output.to_string_lossy().into_owned());
    if alpha.is_some() {
        a.extend(["-map".into(), "[m]".into()]);
        a.extend(video);
        a.push(lemonteavideo_core::io::alpha_matte_path(output).to_string_lossy().into_owned());
    }
    a
}

/// プロキシにする映像: ストリームの番号・画素が RGB か・コンテナに書かれた見せ方
#[derive(Clone, Copy)]
struct MainVideo {
    stream: usize,
    rgb: bool,
    flags: crate::probe::PictureFlags,
}

fn main_video(input: &Path) -> Option<MainVideo> {
    crate::init();
    let want = crate::source_fx::lookup(input).and_then(|f| f.video_stream);
    let ictx = ffmpeg_next::format::input(input).ok()?;
    let stream = crate::video::pick_video(&ictx, want)?.index();
    let rgb = crate::probe::probe(input).ok().and_then(|i| i.video).is_some_and(|v| crate::probe::is_rgb(&v.pix_fmt));
    Some(MainVideo { stream, rgb, flags: crate::probe::picture_flags(input, stream).unwrap_or_default() })
}

/// 映像の始まりが、ファイル全体の始まり（ふつうは音声の始まり）よりどれだけ遅いか（秒。分からなければ 0）
fn video_lead(path: &Path) -> f64 {
    use ffmpeg_next as ff;
    crate::init();
    let Ok(ictx) = ff::format::input(path) else { return 0.0 };
    let Some(st) = ictx.streams().best(ff::media::Type::Video) else { return 0.0 };
    if st.start_time() == ff::ffi::AV_NOPTS_VALUE {
        return 0.0;
    }
    let tb = st.time_base();
    (st.start_time() as f64 * tb.numerator() as f64 / tb.denominator() as f64 - crate::container_origin(&ictx)).max(0.0)
}

/// できたファイルを置き場所へ移す。ほかのソフトが前のプロキシを読んでいて置き換えられないことがあるので、少し待って何度か試し、
/// だめなら作ったもの（`tmp`）を残さない
fn put_in_place(tmp: &Path, out: &Path) -> std::result::Result<(), String> {
    let mut last = None;
    for k in 0..5 {
        if k > 0 {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        match std::fs::rename(tmp, out) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    let _ = std::fs::remove_file(tmp);
    Err(tf!("{}: 置き換えられません: {}", out.display(), last.unwrap()))
}

/// 1 本の HEVC の中のタイル（`tiles::hevc_for_open`。16K など）として作るときの並び（ストリームの番号は、標準入力に渡す NUT の中の
/// 順 = タイルの並び）。素材の映像の処理（`pre`）を焼き込むとき・タイルでないときは None
pub fn merged_tiles(input: &Path, pre: Option<&str>) -> Option<crate::tiles::TileLayout> {
    if pre.is_some() {
        return None;
    }
    let mut l = crate::tiles::hevc_for_open(input, crate::source_fx::lookup(input).as_ref())?;
    for (i, t) in l.tiles.iter_mut().enumerate() {
        t.stream_index = i as u32;
    }
    Some(l)
}

/// タイルの素材のプロキシの映像のフィルタ（出口は `[v]`）: タイルごとに `pw` x `ph` に収めた大きさへ縮め、xstack で 1 枚にする。
/// `cuda` なら縮小は GPU の上（scale_cuda）で、縮めたものだけを CPU に移す。`tail` はつないだあと（エンコーダーへ渡す形）
pub fn tile_filter(l: &crate::tiles::TileLayout, pw: u32, ph: u32, cuda: bool, tail: &str) -> String {
    let sizes = l.tile_out_sizes(pw, ph);
    let mut fc = String::new();
    let mut pos = Vec::new();
    for (i, (t, &(w, h))) in l.tiles.iter().zip(&sizes).enumerate() {
        let sc = if cuda { format!("{},hwdownload,format=yuv420p", crate::hw::cuda_scale(t.width, t.height, w, h, "yuv420p")) } else { format!("scale=w={w}:h={h}:flags=lanczos,format=yuv420p") };
        fc.push_str(&format!("[0:{}]{sc},setsar=1[t{i}];", t.stream_index));
        let x: u32 = l.tiles.iter().zip(&sizes).filter(|(o, _)| o.row == 0 && o.col < t.col).map(|(_, s)| s.0).sum();
        let y: u32 = l.tiles.iter().zip(&sizes).filter(|(o, _)| o.col == 0 && o.row < t.row).map(|(_, s)| s.1).sum();
        pos.push(format!("{x}_{y}"));
    }
    for i in 0..l.tiles.len() {
        fc.push_str(&format!("[t{i}]"));
    }
    let tail = if cuda { "format=yuv420p" } else { tail };
    fc.push_str(&format!("xstack=inputs={}:layout={},{tail}[v]", l.tiles.len(), pos.join("|")));
    fc
}

/// プロキシ作成の結果
#[derive(Debug, Clone, PartialEq)]
pub enum Created {
    /// 作成した
    Made(PathBuf),
    /// 既にあったので作らなかった（以前の .mov・.mp4 のプロキシも）
    Existing(PathBuf),
}

/// 素材に登録してある映像の処理の印
fn fx_of_input(input: &Path) -> Option<String> {
    crate::source_fx::lookup(input).and_then(|f| f.signature())
}

/// 今の映像の処理で作ってあるプロキシ（処理のないものは規約の場所を探す）。透過付きの素材で、透明の情報（アルファマット）のない
/// 前からのプロキシは、ないものとして作り直す
fn existing(input: &Path) -> Option<PathBuf> {
    let p = match fx_of_input(input) {
        None => lemonteavideo_core::io::find_conventional_proxy(input),
        sig => Some(lemonteavideo_core::io::proxy_output_path(input, sig.as_deref())).filter(|p| p.is_file()).or_else(|| lemonteavideo_core::io::find_spare_proxy(input, sig.as_deref())),
    }?;
    (!crate::matte::has_alpha(input) || crate::matte::has_alpha(&p)).then_some(p)
}

/// 素材 `info` のプロキシ `proxy` の、透明の情報の持ち方（`ProxyRef::alpha`。透過付きでない素材は、調べずに None）
pub fn carries_alpha(info: Option<&lemonteavideo_core::MediaInfo>, proxy: &Path) -> Option<lemonteavideo_core::ProxyAlpha> {
    info?.video.as_ref()?.alpha.as_ref()?;
    crate::matte::alpha_of_proxy(proxy)
}

/// やり直しても同じ失敗になる理由。別のエンコーダーで作り直さない
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hopeless {
    /// ドライブの空きがない
    Full,
    /// 書き込めない
    Denied,
}

impl Hopeless {
    fn text(self) -> &'static str {
        match self {
            Hopeless::Full => tr!("ドライブの空きが足りないので、プロキシを作れませんでした"),
            Hopeless::Denied => tr!("プロキシを書き込めません (書き込みが許可されていないフォルダです)"),
        }
    }
}

fn hopeless(err: &str) -> Option<Hopeless> {
    if err.contains("No space left on device") {
        return Some(Hopeless::Full);
    }
    let denied = |l: &str| l.contains("Error opening output") && (l.contains("Permission denied") || l.contains("Read-only file system"));
    err.lines().any(denied).then_some(Hopeless::Denied)
}

/// フォルダ `dir`（なければ作る）にファイルを書けるか
fn check_writable(dir: &Path) -> std::io::Result<()> {
    // 同じフォルダを同時に試しても取り合わないように、名前は毎回変える（消している途中のファイルと同じ名前では作れない）
    static N: AtomicUsize = AtomicUsize::new(0);
    let had = dir.is_dir();
    std::fs::create_dir_all(dir)?;
    let test = dir.join(format!("write-test-{}-{}.tmp", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let r = std::fs::File::create(&test).map(|_| ());
    let _ = std::fs::remove_file(&test);
    if r.is_err() && !had {
        let _ = std::fs::remove_dir(dir);
    }
    r
}

/// プロキシを作る場所: 素材の隣の `Proxies`（`io::proxy_output_path`）。そこに書けなければ（読み取り専用のカード・許可のない共有フォルダなど。
/// `skip_beside` なら試さない）、環境設定で決めたフォルダ（`io::spare_proxy_path`）
fn output_place(input: &Path, skip_beside: bool) -> std::result::Result<PathBuf, String> {
    let fx = fx_of_input(input);
    let beside = lemonteavideo_core::io::proxy_output_path(input, fx.as_deref());
    let mut why = String::new();
    if !skip_beside {
        match check_writable(beside.parent().unwrap()) {
            Ok(()) => return Ok(beside),
            Err(e) => why = format!("{}: {} ({e})", beside.display(), Hopeless::Denied.text()),
        }
    }
    let Some(spare) = lemonteavideo_core::io::spare_proxy_path(input, fx.as_deref()) else { return Err(why) };
    check_writable(spare.parent().unwrap()).map_err(|e| format!("{}: {} ({e})", spare.display(), Hopeless::Denied.text()))?;
    Ok(spare)
}

/// `out` を作る途中のファイルの名前。動画編集を 2 つ開いて同じ素材のプロキシを同時に作っても、同じファイルに書かないように、
/// このプロセスだけの名前にする
fn work_file(out: &Path, what: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    out.with_extension(format!("{}-{}.{what}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// `out` の今の中身の目印（大きさと更新時刻）
fn stamp(out: &Path) -> Option<(u64, std::time::SystemTime)> {
    std::fs::metadata(out).ok().map(|m| (m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)))
}

/// できた `tmp` を `out` に置く。作っている間に、ほかのプロセスが同じプロキシを置いていて (`before` と違う)、置き換えられないときは、それを使う
fn put_or_use(tmp: &Path, out: &Path, before: Option<(u64, std::time::SystemTime)>) -> std::result::Result<(), String> {
    put_in_place(tmp, out).or_else(|e| if stamp(out).is_some_and(|s| Some(s) != before) { Ok(()) } else { Err(e) })
}

/// `out` に作っている間の印。同じ中身・同じ名前の素材が 2 つの書けないフォルダにあると、どちらも `io::spare_proxy_path` の同じ場所になるので、
/// 途中のファイルを取り合わないように、ほかのスレッドが作り終わるまで待つ
struct Making(PathBuf);

static MAKING: (Mutex<Vec<PathBuf>>, std::sync::Condvar) = (Mutex::new(Vec::new()), std::sync::Condvar::new());

impl Making {
    /// (印, 待っている間にほかのスレッドが作ったか)
    fn begin(out: &Path) -> (Making, bool) {
        let mut v = MAKING.0.lock().unwrap();
        let mut waited = false;
        while v.iter().any(|p| p == out) {
            waited = true;
            v = MAKING.1.wait(v).unwrap();
        }
        v.push(out.to_path_buf());
        (Making(out.to_path_buf()), waited && out.is_file())
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        MAKING.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| *p != self.0);
        MAKING.1.notify_all();
    }
}

/// 規約の場所（`<元ファイルのフォルダ>/Proxies/<名前>_Proxy.mkv`。書けなければ環境設定のフォルダ。`output_place`）に、`backend` でプロキシを作る。
/// 既にあれば（以前の .mov・.mp4 も）、`force` でなければ作らない。`force` でも .mkv を作るだけで、以前のものは消さない。
/// `progress` には 0〜1 の進み具合を渡す。作れなければ、CPU でデコードし直す → CPU のエンコーダー → 音声を代わりの形式に、の順に試す
pub fn create_on(ffmpeg: &Path, input: &Path, s: &ProxySettings, force: bool, backend: &Backend, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<Created, String> {
    if !force {
        if let Some(p) = existing(input) {
            return Ok(Created::Existing(p));
        }
    }
    let out = output_place(input, false)?;
    let (making, made) = Making::begin(&out);
    if made {
        return Ok(Created::Existing(out));
    }
    let r = create_at(ffmpeg, input, &out, s, backend, cancel, progress);
    drop(making);
    // 素材のドライブの空きが足りないときも、環境設定のフォルダに作る
    match r {
        Err(e) if hopeless(&e) == Some(Hopeless::Full) => create_spare(ffmpeg, input, s, &out, backend, cancel, progress, e),
        r => r.map(|_| Created::Made(out)).map_err(|e| told(&e, input)),
    }
}

/// `first` のドライブの空きが足りなかったもの（`err`）を、環境設定のフォルダに作る。そこも同じドライブなら作らない
#[allow(clippy::too_many_arguments)]
fn create_spare(ffmpeg: &Path, input: &Path, s: &ProxySettings, first: &Path, backend: &Backend, cancel: &AtomicBool, progress: &mut dyn FnMut(f64), err: String) -> std::result::Result<Created, String> {
    let drive = crate::folders::volume;
    match output_place(input, true) {
        Ok(out) if drive(&out) != drive(first) => {
            let (_making, made) = Making::begin(&out);
            if made {
                return Ok(Created::Existing(out));
            }
            create_at(ffmpeg, input, &out, s, backend, cancel, progress).map(|_| Created::Made(out.clone())).map_err(|e| told(&e, input))
        }
        _ => Err(told(&err, first)),
    }
}

/// 作れなかった理由を、分かるものは短い言葉に
fn told(err: &str, file: &Path) -> String {
    hopeless(err).map_or_else(|| err.to_string(), |w| format!("{}: {}", file.display(), w.text()))
}

/// `create_on` の、`out` に作る所。失敗は ffmpeg の書いたまま（`hopeless` で見分ける）
fn create_at(ffmpeg: &Path, input: &Path, out: &Path, s: &ProxySettings, backend: &Backend, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<(), String> {
    let info = crate::probe::probe(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let v = info.video.as_ref().ok_or_else(|| tf!("{}: 映像がありません", input.display()))?;
    // 素材の映像の処理（登録したもの）を焼き込む: 処理したあとの大きさ・フレームレートで作る
    // 映像トラックを選んだだけのとき（絵は変えない）は、処理なしと同じに作る
    // 向きを直すだけなら、ほかは処理なしと同じに（GPU のデコードも使う）。回すのは縮めたあと（`build_args`）
    let fx = crate::source_fx::lookup(input).map(|f| f.unturned()).filter(|f| f.changes_picture());
    let shape = crate::source_fx::shape_of(v);
    // 画素の縦横比だけのときは空の文字列（CPU でデコードし、画素を正方形と書く）
    let pre = fx.as_ref().map(|f| crate::source_fx::lavfi_chain(f, shape, v.scan).unwrap_or_default());
    let (size, rate) = match &fx {
        Some(f) => {
            let o = f.output(shape);
            ((o.width, o.height), o.frame_rate)
        }
        None => ((v.width, v.height), v.frame_rate),
    };
    let alpha = AlphaSrc::of(v);
    let total = info.duration.as_f64().max(0.001);
    let src_audio = source_audio(input).unwrap_or_else(|_| info.audio.iter().map(|a| SrcAudio { codec: a.codec.clone(), float: false, bits: 24 }).collect());
    let plans: Vec<AudioPlan> = src_audio.iter().map(|a| audio_plan(a, s.audio)).collect();
    let fallback: Vec<AudioPlan> = plans.iter().map(|p| p.fallback(s.audio)).collect();
    let enc = encoders(ffmpeg);
    let stamp_of_matte = stamp(&lemonteavideo_core::io::alpha_matte_path(out));
    let (tmp, before) = (work_file(out, "partial.mkv"), stamp(out));
    // (エンコーダー, GPU でデコード, 音声の扱い)
    let mut attempts: Vec<(Backend, bool, &[AudioPlan])> = Vec::new();
    if backend.hw_decode() {
        attempts.push((backend.clone(), true, &plans));
    }
    attempts.push((backend.clone(), false, &plans));
    if *backend != Backend::Cpu {
        attempts.push((Backend::Cpu, false, &plans));
    }
    if fallback != plans {
        attempts.push((Backend::Cpu, false, &fallback));
    }
    let mut last_err = String::new();
    for (b, hw, audio) in attempts {
        // 透過付きの素材は、GPU でデコードすると透明がなくなる
        if hw && (pre.is_some() || alpha.is_some()) {
            continue;
        }
        let args = build_args(input, &tmp, s, &b, hw, size, Some(rate), audio, &enc, pre.as_deref(), alpha);
        let merged = merged_tiles(input, pre.as_deref()).is_some();
        progress(0.0);
        // GPU でデコードするときだけ裏の仕事として E コアなどに載せる（CPU だけで作ると 8K で 8.7 → 15 秒と遅くなりすぎる）。
        // CPU でデコードするものは全体で 1 本ずつ（待っている間に中止されたら始めない）
        let r = with_cpu_decode(hw, || {
            if cancel.load(Ordering::Relaxed) {
                return Err(tr!("中止しました").to_string());
            }
            if merged {
                // タイルに切り出して標準入力へ（切り出しの失敗はプロキシの失敗。途中で終わった短いプロキシを残さない）
                let src = input.to_path_buf();
                let feed: Feeder = Box::new(move |stdin, cancel| crate::hevc_tiles::split_to_writer(&src, stdin, cancel).map(|_| ()).map_err(|e| e.to_string()));
                return run_on_fed(ffmpeg, &args, total, hw.then_some(crate::cpu::Work::Background), cancel, progress, Some(feed));
            }
            run_on(ffmpeg, &args, total, hw.then_some(crate::cpu::Work::Background), cancel, progress)
        });
        // 音声だけのプロキシを「できた」にしない（絵が 1 コマも出なくても、ffmpeg は成功で終わる）
        let r = r.and_then(|_| if crate::probe::has_picture(&tmp) { Ok(()) } else { Err(tr!("映像を作れませんでした (エンコーダーが何も書きませんでした)").to_string()) });
        match r {
            Ok(()) => {
                // アルファマットを先に置く（色のファイルだけがあると、透明にできないため）
                if alpha.is_some() {
                    let matte = lemonteavideo_core::io::alpha_matte_path;
                    if let Err(e) = put_or_use(&matte(&tmp), &matte(out), stamp_of_matte) {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(e);
                    }
                }
                return put_or_use(&tmp, out, before);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                if alpha.is_some() {
                    let _ = std::fs::remove_file(lemonteavideo_core::io::alpha_matte_path(&tmp));
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(tr!("中止しました").into());
                }
                if hopeless(&e).is_some() {
                    return Err(e);
                }
                last_err = e;
            }
        }
    }
    Err(last_err)
}

/// CPU でデコードする作成を、全体で同時に 1 本までにする（`hw_decode` が false なら順番を待ってから `f`、true ならすぐ `f`）。
/// CPU のデコーダー（とエンコーダー）は 1 本でもコアを使い切るので、何本も同時に動かしても速くならず、8K ではメモリも足りなくなる
fn with_cpu_decode<T>(hw_decode: bool, f: impl FnOnce() -> T) -> T {
    static GATE: Mutex<()> = Mutex::new(());
    if hw_decode {
        return f();
    }
    let _g = GATE.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

// ---------------------------------------------------------------------------
// 1 本を区間に分けて作る
// ---------------------------------------------------------------------------

/// 1 本の素材を区切る位置（秒）。`n` 等分の位置以前で最も近いキーフレーム。0 と終わりの近く（`min_len` 秒未満の区間ができる所）と
/// 重なるものは使わない。キーフレームから読み始めた区間は、通して読んだものと同じ絵になる（OBS の 8K の録画で全フレーム一致を確かめた）
pub fn split_points(kfs: &[f64], total: f64, n: usize, min_len: f64) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for k in 1..n {
        let t = crate::cut::keyframe_at_or_before(kfs, total * k as f64 / n as f64);
        let prev = out.last().copied().unwrap_or(0.0);
        if t >= prev + min_len && t <= total - min_len {
            out.push(t);
        }
    }
    out
}

/// 映像トラックのフレームの数と長さ（秒）を、パケットを数えて調べる（プロキシなど小さいファイル用）
fn count_video(path: &Path) -> Option<(i64, f64)> {
    use ffmpeg_next as ff;
    crate::init();
    let mut ictx = ff::format::input(path).ok()?;
    let st = ictx.streams().best(ff::media::Type::Video)?;
    let (idx, tb) = (st.index(), st.time_base());
    let tbf = tb.numerator() as f64 / tb.denominator() as f64;
    let (mut n, mut lo, mut hi) = (0i64, i64::MAX, i64::MIN);
    for (s, p) in ictx.packets() {
        if s.index() != idx {
            continue;
        }
        n += 1;
        if let Some(pts) = p.pts() {
            lo = lo.min(pts);
            hi = hi.max(pts + p.duration().max(0));
        }
    }
    Some((n, if hi > lo { (hi - lo) as f64 * tbf } else { 0.0 }))
}

/// 映像のフレームの時刻（秒、昇順）。`tail` なら、終わりの 1 秒ほど（その前のキーフレームから）だけを読む（元の大きい録画用）
fn video_times(path: &Path, tail: bool) -> Option<Vec<f64>> {
    use ffmpeg_next as ff;
    crate::init();
    let mut ictx = ff::format::input(path).ok()?;
    let st = ictx.streams().best(ff::media::Type::Video)?;
    let (idx, tb) = (st.index(), st.time_base());
    let tbf = tb.numerator() as f64 / tb.denominator() as f64;
    if tail {
        let end = (crate::container_origin(&ictx) * ff::ffi::AV_TIME_BASE as f64) as i64 + ictx.duration() - ff::ffi::AV_TIME_BASE as i64;
        ictx.seek(end, ..end + 1).ok()?;
    }
    let mut v: Vec<f64> = ictx.packets().filter(|(s, _)| s.index() == idx).filter_map(|(_, p)| p.pts()).map(|t| t as f64 * tbf).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    Some(v)
}

/// 区間をつないだプロキシ `out` が、元の録画と時刻で合っているか: 最後のフレームが元と同じ時刻で、つなぎ目 `cuts`（秒）で
/// フレームが抜けも重なりもしていない。録画を止めたときの最後のフレームだけが遅れているものは、ファイルに書かれた長さが実際と違う
fn times_match(input: &Path, out: &Path, cuts: &[f64], lead: f64, fps: f64) -> bool {
    let (Some(src), Some(px)) = (video_times(input, true), video_times(out, false)) else { return false };
    let (Some(src_last), Some(px_first), Some(px_last)) = (src.last(), px.first(), px.last()) else { return false };
    let src_first = lead + source_origin(input);
    let half = 0.5 / fps;
    let joint = |c: &f64| {
        let i = px.partition_point(|t| *t < c - half);
        i > 0 && i < px.len() && (px[i] - px[i - 1] - 1.0 / fps).abs() < half
    };
    // コマの抜けた録画では、1 つ目の区間が区切りを通り越して読むので、つなぎ目のあとに余分なコマが重なる（同じ時刻に何枚も並ぶ）
    let apart = px.windows(2).all(|w| w[1] - w[0] > half);
    apart && ((src_last - src_first) - (px_last - px_first)).abs() < half && cuts.iter().all(joint)
}

/// ファイル全体の始まりの時刻（秒）
fn source_origin(path: &Path) -> f64 {
    crate::init();
    ffmpeg_next::format::input(path).map(|i| crate::container_origin(&i)).unwrap_or(0.0)
}

/// 元の素材の映像のフレームの数と長さ（秒）。コンテナに数が書いてあればそれ（MOV・MP4）、なければ長さ x フレームレート
fn source_video_frames(path: &Path, fps: f64) -> Option<(i64, f64)> {
    use ffmpeg_next as ff;
    crate::init();
    let ictx = ff::format::input(path).ok()?;
    let st = ictx.streams().best(ff::media::Type::Video)?;
    let tb = st.time_base();
    let dur = if st.duration() > 0 { st.duration() as f64 * tb.numerator() as f64 / tb.denominator() as f64 } else { ictx.duration() as f64 / ff::ffi::AV_TIME_BASE as f64 };
    let n = if st.frames() > 0 { st.frames() } else { (dur * fps).round() as i64 };
    Some((n, dur))
}

/// 区間ごとに作るときの映像だけの引数: `build_args` の引数に、読み始めの位置（キーフレーム）・フレームの数を足し、音声を外す。
/// 2 番目からの区間は元の時刻のまま書く（`-copyts -start_at_zero`。区間の中で時刻を 0 から付け直すと、つないだときに
/// Matroska の 1 ミリ秒の丸めで、1 本で作ったものと 1 ミリ秒ずれるフレームが出た）
fn segment_args(base: Vec<String>, start: f64, frames: Option<i64>) -> Vec<String> {
    let mut a: Vec<String> = Vec::with_capacity(base.len() + 6);
    let mut it = base.into_iter().peekable();
    while let Some(x) = it.next() {
        if x == "-map" && it.peek().map(String::as_str) == Some("0:a?") {
            it.next();
            continue;
        }
        if x == "-i" && start > 0.0 {
            a.extend(["-copyts".into(), "-start_at_zero".into(), "-ss".into(), format!("{start:.6}")]);
        }
        if it.peek().is_none() {
            // 出力の名前の前
            a.push("-an".into());
            if let Some(n) = frames {
                a.extend(["-frames:v".into(), n.to_string()]);
            }
        }
        a.push(x);
    }
    a
}

/// concat の一覧の 1 件（パスの ' は '\'' に）。`duration` は次の区間の始まりまでの長さ（区間は元の時刻のまま書いてあるので、
/// これを書かないと concat が区間の長さを「終わりの時刻」と取り違え、3 つ目からの時刻がずれる）
fn concat_entry(p: &Path, duration: Option<f64>) -> String {
    // 相対のパスは concat が一覧のファイルのフォルダから読むので、絶対のパスにする
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut e = format!("file '{}'\n", p.to_string_lossy().replace('\'', "'\\''"));
    if let Some(d) = duration {
        e.push_str(&format!("duration {d:.6}\n"));
    }
    e
}

/// ファイルの始まりの時刻（秒。コンテナの start_time）
fn file_start(path: &Path) -> Option<f64> {
    use ffmpeg_next as ff;
    crate::init();
    let ictx = ff::format::input(path).ok()?;
    // SAFETY: 開いた AVFormatContext の値を読むだけ
    let t = unsafe { (*ictx.as_ptr()).start_time };
    Some(if t == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { t as f64 / ff::ffi::AV_TIME_BASE as f64 })
}

/// 1 本の素材を、キーフレームで区切った区間に分けて、`backends`（同じ種類のエンコーダー。複数の GPU にまたがってよい）で同時に作る。
/// デコーダーが余っているとき（素材が 1 本だけなど）に速くなる（RTX 5090 の NVDEC 2 基で 8K のデコードが約 2.3 倍）。
/// 区間の映像を作って無劣化でつなぎ、音声は別に 1 本で作って重ねる。作ったものの映像のフレームの数と長さが元と合わなければ
/// 捨てて、分けずに作り直す。分けられないもの（GPU でデコードしない・素材の処理を登録した・タイルの素材・短い・キーフレームの
/// 位置が分からない形式）・`backends` が 1 つだけのときは、分けずに `create_on` で作る。
/// 進み具合は、かかる時間に合わせて、区間を同時に作る所が 0〜97%、つなぐ所が 97〜99%、確かめる所が 99〜100%。
/// 確認用の環境変数 `LEMONTEAVIDEO_PROXY_SPLIT=0` で分けない
pub fn create_split(ffmpeg: &Path, input: &Path, s: &ProxySettings, force: bool, backends: &[Backend], cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<Created, String> {
    let first = backends.first().cloned().unwrap_or(Backend::Cpu);
    if !force {
        if let Some(p) = existing(input) {
            return Ok(Created::Existing(p));
        }
    }
    let off = std::env::var("LEMONTEAVIDEO_PROXY_SPLIT").map(|v| v.trim() == "0").unwrap_or(false);
    if backends.len() >= 2 && !off {
        match try_split(ffmpeg, input, s, backends, cancel, progress) {
            Ok(Some(c)) => return Ok(c),
            Ok(None) => {}
            Err(e) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(tr!("中止しました").into());
                }
                match hopeless(&e) {
                    Some(Hopeless::Full) => return create_spare(ffmpeg, input, s, &lemonteavideo_core::io::conventional_proxy_path(input), &first, cancel, progress, e),
                    Some(Hopeless::Denied) => return Err(told(&e, input)),
                    None => {}
                }
                eprintln!("プロキシを区間に分けて作れませんでした。分けずに作ります: {e}");
            }
        }
    }
    create_on(ffmpeg, input, s, force, &first, cancel, progress)
}

/// `targets`（秒）それぞれの位置以前で最も近いキーフレームの時刻を、シークして最初に読める映像のパケットから調べる（0 を含めて昇順）。
/// シークの先がキーフレームでなければ使わない
fn keyframes_by_seek(path: &Path, targets: &[f64]) -> Vec<f64> {
    use ffmpeg_next as ff;
    crate::init();
    let mut out = vec![0.0];
    let Ok(mut ictx) = ff::format::input(path) else { return out };
    let Some(st) = ictx.streams().best(ff::media::Type::Video) else { return out };
    let (idx, tb) = (st.index(), st.time_base());
    let tbf = tb.numerator() as f64 / tb.denominator() as f64;
    // SAFETY: 開いた AVFormatContext の値を読むだけ
    let origin = unsafe { (*ictx.as_ptr()).start_time };
    let origin = if origin == ff::ffi::AV_NOPTS_VALUE { 0 } else { origin };
    for &t in targets {
        let ts = origin + (t * ff::ffi::AV_TIME_BASE as f64) as i64;
        if ictx.seek(ts, ..ts + 1).is_err() {
            continue;
        }
        let first = ictx.packets().find(|(s, _)| s.index() == idx).map(|(_, p)| (p.is_key(), p.pts()));
        if let Some((true, Some(pts))) = first {
            out.push(pts as f64 * tbf - origin as f64 / ff::ffi::AV_TIME_BASE as f64);
        }
    }
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup();
    out
}

/// 区切る位置 `cuts`（秒）を、そこのキーフレームの実際の表示の時刻に合わせる。索引から求めた時刻は、1 ミリ秒に丸めて記録した録画で
/// 1 ミリ秒ずれることがあり、遅いほうにずれると、後ろの区間の最初のフレームが抜ける
fn snap_cuts(path: &Path, cuts: Vec<f64>, fps: f64) -> Vec<f64> {
    let targets: Vec<f64> = cuts.iter().map(|c| c + 0.5 / fps).collect();
    let real = keyframes_by_seek(path, &targets);
    cuts.into_iter().map(|c| real.iter().copied().find(|k| (k - c).abs() < 0.5 / fps).unwrap_or(c)).collect()
}

/// この ffmpeg.exe に scale_cuda（NVENC で GPU でデコードしたまま縮める）があるか（ffmpeg.exe ごとに 1 回だけ調べて覚える）
fn has_scale_cuda(ffmpeg: &Path) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(b) = cache.lock().unwrap().get(ffmpeg) {
        return *b;
    }
    let (_, list) = ffmpeg_output(ffmpeg, &["-hide_banner".into(), "-filters".into()]);
    let b = list.lines().any(|l| l.split_whitespace().nth(1) == Some("scale_cuda"));
    cache.lock().unwrap().insert(ffmpeg.to_path_buf(), b);
    b
}

/// `create_split` の分けて作る所。分けられないものは Ok(None)
fn try_split(ffmpeg: &Path, input: &Path, s: &ProxySettings, backends: &[Backend], cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<Option<Created>, String> {
    if !backends.iter().all(Backend::hw_decode) || crate::source_fx::lookup(input).is_some() || crate::tiles::for_open(input, None).is_some() || crate::tiles::hevc_layout(input).is_some() {
        return Ok(None);
    }
    // GPU でデコードできない ffmpeg.exe（NVENC で scale_cuda が無い）では、区間ごとに CPU でデコードしても速くならない
    if matches!(backends[0], Backend::Nvenc { .. }) && !has_scale_cuda(ffmpeg) {
        return Ok(None);
    }
    let info = crate::probe::probe(input).map_err(|e| e.to_string())?;
    let Some(v) = info.video.as_ref() else { return Ok(None) };
    let rate = v.frame_rate;
    let fps = rate.as_f64();
    // コマ落ちのある録画（可変フレームレート）は、区間のフレームの数を長さから決められない
    // 透過付きの素材は CPU でデコードするので、分けない
    if fps <= 0.0 || v.vfr_suspected || v.alpha.is_some() {
        return Ok(None);
    }
    let Some((src_frames, src_dur)) = source_video_frames(input, fps) else { return Ok(None) };
    let mut kfs = crate::cut::keyframes(input).unwrap_or_default();
    if kfs.len() < 2 {
        // Matroska は開いただけでは索引（Cues）を読まないので、区切りたい位置へシークして、そこのキーフレームを見る
        kfs = keyframes_by_seek(input, &(1..backends.len()).map(|k| src_dur * k as f64 / backends.len() as f64).collect::<Vec<_>>());
    }
    // 区間は 1 本あたり少なくとも 5 秒（短いと読み始めの手間で速くならない）
    let cuts = split_points(&kfs, src_dur, backends.len(), 5.0);
    if cuts.is_empty() {
        return Ok(None);
    }
    let cuts = snap_cuts(input, cuts, fps);
    // 映像が音声より遅れて始まる録画（OBS の MOV など）: 最初の区間の映像は `lead` から始まる。0 から数えると、遅れの分だけ
    // フレームが多くなって元と合わず、いつも作り直しになっていた
    let lead = video_lead(input);
    let mut bounds = vec![0.0];
    bounds.extend(&cuts);
    bounds.push(lead + src_dur);
    let nseg = bounds.len() - 1;
    // j 番目の区間の映像の長さ（秒）
    let seg_len = |j: usize| bounds[j + 1] - if j == 0 { lead } else { bounds[j] };

    let out = output_place(input, false)?;
    let (_making, made) = Making::begin(&out);
    if made {
        return Ok(Some(Created::Existing(out)));
    }
    let (tmp, before) = (work_file(&out, "partial.mkv"), stamp(&out));
    let parts: Vec<PathBuf> = (0..nseg).map(|j| work_file(&out, &format!("part{j}.mkv"))).collect();
    let audio_tmp = work_file(&out, "partaudio.mkv");
    let list = work_file(&out, "parts.txt");
    let cleanup = || {
        for p in parts.iter().chain([&audio_tmp, &list]) {
            let _ = std::fs::remove_file(p);
        }
    };

    let enc = encoders(ffmpeg);
    let src_audio = source_audio(input).unwrap_or_else(|_| info.audio.iter().map(|a| SrcAudio { codec: a.codec.clone(), float: false, bits: 24 }).collect());
    let plans: Vec<AudioPlan> = src_audio.iter().map(|a| audio_plan(a, s.audio)).collect();
    let fallback: Vec<AudioPlan> = plans.iter().map(|p| p.fallback(s.audio)).collect();

    // 区間ごとの映像（j 番目の区間を backends[j % 数] で）と、音声（CPU で 1 本）を同時に作る
    let (tx, rx) = std::sync::mpsc::channel::<(usize, f64)>();
    let weights: Vec<f64> = (0..nseg).map(|j| seg_len(j) / src_dur).collect();
    let result: std::result::Result<(), String> = std::thread::scope(|sc| {
        let mut handles = Vec::new();
        for j in 0..nseg {
            let tx = tx.clone();
            let b = backends[j % backends.len()].clone();
            let (start, len) = (bounds[j], seg_len(j).max(0.001));
            let frames = (j + 1 < nseg).then(|| (len * fps).round() as i64);
            let base = build_args(input, &parts[j], s, &b, true, (v.width, v.height), Some(rate), &[], &enc, None, None);
            let args = segment_args(base, start, frames);
            // 進み具合: `-copyts` でも、ffmpeg の out_time は区間の最初のフレームからの長さ
            handles.push(sc.spawn(move || run_on(ffmpeg, &args, len, Some(crate::cpu::Work::Background), cancel, &mut |f| {
                let _ = tx.send((j, f));
            })));
        }
        let audio = (!plans.is_empty()).then(|| {
            let (plans, fallback, audio_tmp) = (&plans, &fallback, &audio_tmp);
            sc.spawn(move || {
                let mut last = String::new();
                for p in [plans, fallback] {
                    let mut a: Vec<String> = ["-hide_banner", "-y", "-nostats", "-progress", "pipe:1", "-discard:v", "all", "-i"].iter().map(|s| s.to_string()).collect();
                    a.extend([input.to_string_lossy().into_owned(), "-map".into(), "0:a".into(), "-vn".into()]);
                    for (j, pl) in p.iter().enumerate() {
                        a.extend(audio_args(j, *pl, enc.libopus));
                    }
                    a.push(audio_tmp.to_string_lossy().into_owned());
                    match run_on(ffmpeg, &a, src_dur, Some(crate::cpu::Work::Background), cancel, &mut |_| {}) {
                        Ok(()) => return Ok(()),
                        Err(e) => last = e,
                    }
                    if cancel.load(Ordering::Relaxed) || fallback == plans {
                        break;
                    }
                }
                Err(last)
            })
        });
        drop(tx);
        let mut fr = vec![0.0; nseg];
        progress(0.0);
        for (j, f) in rx {
            fr[j] = f;
            // 作る所は 97% まで（つなぐ・確かめる所はそのまま写す・読むだけで、すぐ終わる）
            progress(0.97 * fr.iter().zip(&weights).map(|(a, w)| a * w).sum::<f64>());
        }
        for h in handles {
            h.join().map_err(|_| tr!("区間の作成が止まりました").to_string())??;
        }
        if let Some(h) = audio {
            h.join().map_err(|_| tr!("音声の作成が止まりました").to_string())??;
        }
        Ok(())
    });
    if let Err(e) = result {
        cleanup();
        return Err(e);
    }

    // 区間をつなぎ、音声を重ねる（どちらもそのまま写す）
    let r = (|| {
        let starts: Vec<f64> = parts.iter().map(|p| file_start(p).ok_or_else(|| tf!("{}: 読めません", p.display()))).collect::<std::result::Result<_, String>>()?;
        let body: String = parts.iter().enumerate().map(|(j, p)| concat_entry(p, starts.get(j + 1).map(|n| n - starts[j]))).collect();
        std::fs::write(&list, body).map_err(|e| format!("{}: {e}", list.display()))?;
        let mut a: Vec<String> = ["-hide_banner", "-y", "-nostats", "-progress", "pipe:1", "-copyts"].iter().map(|s| s.to_string()).collect();
        // 映像・音声の始まりの遅れを保つ: concat は最初の区間の始まりを 0 にするので、その分を足す。`-copyts` がないと、
        // ffmpeg が入力ごとに始まりを 0 にそろえ、遅れて始まる音声が早く鳴る
        a.extend(["-itsoffset".into(), format!("{:.6}", starts[0])]);
        a.extend(["-f", "concat", "-safe", "0", "-i"].map(String::from));
        a.push(list.to_string_lossy().into_owned());
        if !plans.is_empty() {
            a.extend(["-i".into(), audio_tmp.to_string_lossy().into_owned(), "-map".into(), "0:v".into(), "-map".into(), "1:a".into()]);
        } else {
            a.extend(["-map".into(), "0:v".into()]);
        }
        a.extend(["-c".into(), "copy".into(), "-metadata".into(), format!("{TAG}={}", s.tag()), tmp.to_string_lossy().into_owned()]);
        // つなぐ所は 97% から（確かめる分を少し残す）
        let mut joined = 0.0f64;
        progress(0.97);
        run(ffmpeg, &a, lead + src_dur, cancel, &mut |f| {
            joined = joined.max(f);
            progress(0.97 + 0.02 * joined);
        })?;
        progress(0.99);
        // 映像のフレームの数と長さが元と同じか（長さは半フレームまで）。ファイルに書かれた値と違えば、実際のフレームの時刻で比べる
        let (n, d) = count_video(&tmp).ok_or(tr!("作ったプロキシを読めません"))?;
        if (n != src_frames || (d - src_dur).abs() > 0.5 / fps) && !times_match(input, &tmp, &cuts, lead, fps) {
            return Err(tf!("区間をつないだプロキシが元と合いません (フレーム {n} / {src_frames}、長さ {d:.4} / {src_dur:.4} 秒)"));
        }
        put_or_use(&tmp, &out, before)
    })();
    cleanup();
    match r {
        Ok(()) => {
            progress(1.0);
            Ok(Some(Created::Made(out)))
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// 1 つだけ作る（使える最初のエンコーダーで）
pub fn create(ffmpeg: &Path, input: &Path, s: &ProxySettings, force: bool, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<Created, String> {
    let slot = encoder_slots(ffmpeg).into_iter().next().map(|s| s.backend).unwrap_or(Backend::Cpu);
    create_on(ffmpeg, input, s, force, &slot, cancel, progress)
}

/// `create_many` の知らせ
#[derive(Debug, Clone)]
pub enum Event {
    /// 使うエンコーダー（最初に 1 度）
    Slots(Vec<Slot>),
    /// `item` 番目を `slot` 番目で作り始めた
    Start { item: usize, slot: usize },
    /// 進み具合（0〜1。別のやり方で作り直すときは 0 から）
    Progress { item: usize, frac: f64 },
    Done { item: usize, result: std::result::Result<Created, String> },
}

/// 複数のプロキシを、使えるエンコーダー（`encoder_slots`）に割り振って同時に作る。終わるまで戻らない。
/// 空いたエンコーダーが次のものを取る。`on` は別のスレッドから呼ばれる。
/// 同じファイルが 2 回以上あるとき（同じ素材を何度も読み込んだとき）は 1 回だけ作り、できたものをどれにも知らせる
pub fn create_many(ffmpeg: &Path, inputs: &[PathBuf], s: &ProxySettings, force: bool, cancel: &AtomicBool, on: &(dyn Fn(Event) + Sync)) {
    // 作る場所ごとの、`inputs` の番号
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, p) in inputs.iter().enumerate() {
        let out = lemonteavideo_core::io::proxy_output_path(p, fx_of_input(p).as_deref()).to_string_lossy().replace('/', "\\").to_lowercase();
        match groups.iter_mut().find(|g| g.0 == out) {
            Some(g) => g.1.push(i),
            None => groups.push((out, vec![i])),
        }
    }
    let unique: Vec<PathBuf> = groups.iter().map(|g| inputs[g.1[0]].clone()).collect();
    create_unique(ffmpeg, &unique, s, force, cancel, &|e| match e {
        Event::Slots(v) => on(Event::Slots(v)),
        Event::Start { item, slot } => on(Event::Start { item: groups[item].1[0], slot }),
        Event::Progress { item, frac } => on(Event::Progress { item: groups[item].1[0], frac }),
        Event::Done { item, result } => {
            for (k, &i) in groups[item].1.iter().enumerate() {
                let r = result.clone();
                on(Event::Done { item: i, result: if k == 0 { r } else { r.map(|c| match c { Created::Made(p) | Created::Existing(p) => Created::Existing(p) }) } });
            }
        }
    });
}

/// `create_many` の、作る場所がどれも違うとき
fn create_unique(ffmpeg: &Path, inputs: &[PathBuf], s: &ProxySettings, force: bool, cancel: &AtomicBool, on: &(dyn Fn(Event) + Sync)) {
    let mut slots = encoder_slots(ffmpeg);
    // 作るものよりエンコーダーが多いとき: 余った分を、同じ種類の GPU のものどうしで 1 本ずつに分け合い（違う種類の GPU では符号化の設定の値が違い、
    // つないだ後の区間が崩れる）、区間に分けて作る（`create_split`）
    if !inputs.is_empty() && inputs.len() < slots.len() {
        let n = inputs.len();
        let groups: Vec<Vec<usize>> = (0..n)
            .map(|i| {
                let g: Vec<usize> = (0..slots.len()).filter(|k| k % n == i).collect();
                let first = slots[g[0]].clone();
                let same = |s: &Slot| s.backend == first.backend || (std::mem::discriminant(&s.backend) == std::mem::discriminant(&first.backend) && !s.gpu.is_empty() && s.gpu == first.gpu);
                g.into_iter().filter(|k| same(&slots[*k])).collect()
            })
            .collect();
        on(Event::Slots(slots.clone()));
        std::thread::scope(|sc| {
            for (i, g) in groups.iter().enumerate() {
                let backends: Vec<Backend> = g.iter().map(|k| slots[*k].backend.clone()).collect();
                let slot = g[0];
                let input = &inputs[i];
                sc.spawn(move || {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    on(Event::Start { item: i, slot });
                    let r = create_split(ffmpeg, input, s, force, &backends, cancel, &mut |f| on(Event::Progress { item: i, frac: f }));
                    on(Event::Done { item: i, result: r });
                });
            }
        });
        return;
    }
    slots.truncate(inputs.len().max(1));
    on(Event::Slots(slots.clone()));
    let next = AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for (si, slot) in slots.iter().enumerate() {
            let next = &next;
            sc.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(input) = inputs.get(i) else { break };
                    on(Event::Start { item: i, slot: si });
                    let r = create_on(ffmpeg, input, s, force, &slot.backend, cancel, &mut |f| on(Event::Progress { item: i, frac: f }));
                    on(Event::Done { item: i, result: r });
                }
            });
        }
    });
}

/// プロキシを作ったときの設定（`TAG`。このアプリで作った .mkv だけ。読めなければ None）
pub fn read_tag(path: &Path) -> Option<String> {
    crate::init();
    let ictx = ffmpeg_next::format::input(path).ok()?;
    let v = ictx.metadata().get(TAG).map(String::from);
    v
}

/// プロキシに焼き込んである映像の処理の印（`FX_TAG`。なければ None = 処理なし）
pub fn read_fx(path: &Path) -> Option<String> {
    crate::init();
    let ictx = ffmpeg_next::format::input(path).ok()?;
    let v = ictx.metadata().get(FX_TAG).map(String::from);
    v
}

/// ffmpeg を実行し、`-progress pipe:1` の出力から進み具合（0〜1、`total` 秒に対して）を渡す。`cancel` で止める
pub fn run(ffmpeg: &Path, args: &[String], total: f64, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<(), String> {
    run_on(ffmpeg, args, total, None, cancel, progress)
}

/// `run` に、ffmpeg を載せるコアの集合（`cpu::Work`。None = 指定しない）を付けたもの。プロキシの作成は裏の仕事
pub fn run_on(ffmpeg: &Path, args: &[String], total: f64, work: Option<crate::cpu::Work>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> std::result::Result<(), String> {
    run_on_fed(ffmpeg, args, total, work, cancel, progress, None)
}

/// ffmpeg を実行し、標準出力 (`pipe:1`) を `read` に渡す。`read` が先に終われば ffmpeg も終わらせ、どちらかの失敗を返す
pub fn run_piped(ffmpeg: &Path, args: &[String], cancel: &AtomicBool, read: &mut dyn FnMut(std::process::ChildStdout) -> std::result::Result<(), String>) -> std::result::Result<(), String> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| tf!("ffmpeg を起動できません ({}): {e}", ffmpeg.display()))?;
    crate::child::tie(&child);
    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    // 元のファイルのドライブが応答しなくなると、ffmpeg から何も来ずに待ち続けるので、中止されたら別のスレッドから止める
    let stdout = child.stdout.take().unwrap();
    let (held, done) = (Mutex::new(&mut child), AtomicBool::new(false));
    let r = std::thread::scope(|s| {
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let w = s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) {
                    let _ = held.lock().unwrap().kill();
                    return;
                }
                std::thread::park_timeout(std::time::Duration::from_millis(100));
            }
        });
        let end = Done(&done);
        let r = read(stdout);
        drop(end);
        w.thread().unpark();
        r
    });
    if r.is_err() {
        // もう読まない (すでに終わっていれば、何も起きない)
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if cancel.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    let tail = err.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    match r {
        Err(e) if tail.is_empty() => Err(e),
        Err(e) => Err(format!("{e}\n{tail}")),
        Ok(()) if !status.success() => Err(tf!("ffmpeg が失敗しました ({status}): {}", tail)),
        Ok(()) => read_failure(&err).map_or(Ok(()), |l| Err(tf!("素材を最後まで読めませんでした: {l}"))),
    }
}

/// ffmpeg の標準入力へ書く仕事（別のスレッドで動かす。中止の印を渡す）
pub type Feeder = Box<dyn FnOnce(std::process::ChildStdin, &AtomicBool) -> std::result::Result<(), String> + Send>;

/// `run_on` の、`feed` があれば ffmpeg の標準入力へ書くもの（書く側が失敗したら、ffmpeg が成功しても失敗にする）
pub fn run_on_fed(ffmpeg: &Path, args: &[String], total: f64, work: Option<crate::cpu::Work>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64), feed: Option<Feeder>) -> std::result::Result<(), String> {
    use std::io::{BufRead, BufReader, Read};
    let mut cmd = std::process::Command::new(ffmpeg);
    let stdin = if feed.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() };
    cmd.args(args).stdin(stdin).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| tf!("ffmpeg を起動できません ({}): {e}", ffmpeg.display()))?;
    crate::child::tie(&child);
    if let Some(w) = work {
        crate::cpu::place_child(&child, w);
    }
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    // 書く側の中止の印（中止のときと、ffmpeg が先に終わったとき）
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let feeder = match (feed, child.stdin.take()) {
        (Some(f), Some(stdin)) => {
            let st = stop.clone();
            Some(std::thread::spawn(move || f(stdin, &st)))
        }
        _ => None,
    };
    // はじめのうちは音声だけが先に進み、映像が始まると前の時刻に戻ることがあるので、いちばん進んだ所を出す
    let mut most = 0.0f64;
    for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            break;
        }
        if let Some(v) = line.strip_prefix("out_time_us=") {
            if let Ok(us) = v.trim().parse::<i64>() {
                most = most.max(((us as f64 / 1e6) / total).clamp(0.0, 1.0));
                progress(most);
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        stop.store(true, Ordering::Relaxed);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    stop.store(true, Ordering::Relaxed);
    let fed = feeder.map(|h| h.join().unwrap_or_else(|_| Err(tr!("標準入力へ書くスレッドが異常終了しました").into())));
    let err = err_thread.join().unwrap_or_default();
    if cancel.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    if !status.success() {
        return Err(tf!("ffmpeg が失敗しました ({status}): {}", err.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")));
    }
    // 素材の途中で読めなくなっても（ドライブが外れた・不良セクターなど）、ffmpeg は書けた所までで成功として終わる。
    // 壊れた録画（中身の誤り: Invalid data）は読める所までで作れるように、読み取りの失敗だけを失敗にする
    if let Some(l) = read_failure(&err) {
        return Err(tf!("素材を最後まで読めませんでした: {l}"));
    }
    if let Some(Err(e)) = fed {
        return Err(tf!("ffmpeg へ渡す映像を作れません: {e}"));
    }
    Ok(())
}

/// ffmpeg の知らせのうち、素材の読み取りの失敗の行
fn read_failure(stderr: &str) -> Option<&str> {
    stderr.lines().find(|l| l.contains("Error during demuxing") && !l.contains("Invalid data found")).map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 途中で読めなくなったのは失敗、壊れた録画の終わりは失敗にしない
    #[test]
    fn read_failure_lines() {
        assert!(read_failure("x\n[in#0/mov @ 0] Error during demuxing: Permission denied\n").is_some());
        assert!(read_failure("[in#0/mov @ 0] Error during demuxing: Invalid data found when processing input\n").is_none());
        assert!(read_failure("").is_none());
    }

    /// 同梱の ffmpeg の Kvazaar で、プロキシと同じ引数（gop=15）で実際に符号化できる
    /// （環境変数なしでは AVX2 版の 4×4 の変換で落ち、gop=0 なしでは period が 16 の倍数でなくて開けなかった）
    #[test]
    fn bundled_kvazaar_encodes() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !p.exists() {
            return;
        }
        let (_, list) = ffmpeg_output(&p, &["-hide_banner".into(), "-encoders".into()]);
        if !list.contains(" libkvazaar ") {
            return;
        }
        assert!(encoder_works_with(&p, &Backend::Cpu, CpuEncoder::Kvazaar));
    }

    #[test]
    fn hopeless_errors() {
        assert_eq!(hopeless("av_interleaved_write_frame(): No space left on device"), Some(Hopeless::Full));
        assert_eq!(hopeless("[out#0/matroska @ 0] Error opening output x.mkv: Permission denied"), Some(Hopeless::Denied));
        assert!(hopeless("[in#0 @ 0] Error opening input: Permission denied").is_none());
        assert!(hopeless("[hevc_nvenc @ 0] OpenEncodeSessionEx failed: out of memory").is_none());
    }

    /// 音声を読むファイル: 既定はプロキシ、from_original なら元素材、ない方は使わない
    #[test]
    fn pick_audio_file_prefers_proxy() {
        let pick = |have: &[&str], orig: bool| pick_audio_file("o.mov", None, Some("p.mov"), None, orig, |x| have.contains(&x));
        assert_eq!(pick(&["o.mov", "p.mov"], false), PathBuf::from("p.mov"));
        assert_eq!(pick(&["o.mov", "p.mov"], true), PathBuf::from("o.mov"));
        assert_eq!(pick(&["o.mov"], false), PathBuf::from("o.mov"));
        assert_eq!(pick(&["p.mov"], true), PathBuf::from("p.mov"));
        // 音声を指定して、元素材の並びが分からない（同じか確かめられない）なら元素材
        assert_eq!(pick_audio_file("o.mov", None, Some("p.mov"), Some(2), false, |_| true), PathBuf::from("o.mov"));
    }

    #[test]
    fn finds_proxy_beside() {
        let dir = std::env::temp_dir().join(format!("ltv_proxy_beside_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Proxies")).unwrap();
        let src = dir.join("rec 1.mov");
        assert_eq!(find_proxy_beside(&src), None);
        std::fs::write(dir.join("Proxies").join("rec 1_Proxy.mp4"), b"x").unwrap();
        assert_eq!(find_proxy_beside(&src), Some(dir.join("Proxies").join("rec 1_Proxy.mp4")));
        assert_eq!(find_proxy_beside(&dir.join("Proxies").join("rec 1_Proxy.mp4")), None);
        // 今作る .mkv があれば .mkv
        std::fs::write(dir.join("Proxies").join("rec 1_Proxy.mkv"), b"x").unwrap();
        assert_eq!(find_proxy_beside(&src), Some(dir.join("Proxies").join("rec 1_Proxy.mkv")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 区切る位置: n 等分の位置以前のキーフレーム。短すぎる区間はできない
    #[test]
    fn split_points_pick_keyframes() {
        let kfs = [0.0, 4.166667, 8.333333, 12.5, 16.666667];
        assert_eq!(split_points(&kfs, 20.0, 2, 5.0), vec![8.333333]);
        assert_eq!(split_points(&kfs, 20.0, 3, 5.0), vec![12.5]);
        assert_eq!(split_points(&kfs, 20.0, 3, 2.0), vec![4.166667, 12.5]);
        // キーフレームが最初だけ・短い・分からない
        assert!(split_points(&[0.0], 60.0, 2, 5.0).is_empty());
        assert!(split_points(&kfs, 8.0, 2, 5.0).is_empty());
        assert!(split_points(&[], 60.0, 2, 5.0).is_empty());
    }

    /// 区間の引数: 2 番目からは元の時刻のまま・キーフレームから読む。音声を外し、フレームの数を出力の前に
    #[test]
    fn segment_args_shape() {
        let base: Vec<String> = ["-y", "-hwaccel", "cuda", "-i", "in.mov", "-map", "0:v:0", "-map", "0:a?", "-c:v", "hevc_nvenc", "out.mkv"].iter().map(|s| s.to_string()).collect();
        let a = segment_args(base.clone(), 4.166667, Some(250));
        assert_eq!(a, ["-y", "-hwaccel", "cuda", "-copyts", "-start_at_zero", "-ss", "4.166667", "-i", "in.mov", "-map", "0:v:0", "-c:v", "hevc_nvenc", "-an", "-frames:v", "250", "out.mkv"]);
        let a = segment_args(base, 0.0, None);
        assert!(!a.contains(&"-ss".to_string()) && !a.contains(&"-copyts".to_string()) && !a.contains(&"0:a?".to_string()));
        assert_eq!(&a[a.len() - 2..], ["-an", "out.mkv"]);
    }

    #[test]
    fn concat_entries() {
        let (p, q) = if cfg!(windows) { (r"C:\a\it's_Proxy.part0.mkv", r"C:\a\it'\''s_Proxy.part0.mkv") } else { ("/a/it's_Proxy.part0.mkv", r"/a/it'\''s_Proxy.part0.mkv") };
        assert_eq!(concat_entry(Path::new(p), Some(4.167)), format!("file '{q}'\nduration 4.167000\n"));
        let rel = concat_entry(Path::new("b.mkv"), None);
        assert!(rel.starts_with("file '") && rel.ends_with("b.mkv'\n") && Path::new(&rel[6..rel.len() - 2]).is_absolute(), "{rel}");
    }

    /// 区切る位置が 1 ミリ秒ずれていても、キーフレームの実際の時刻に合わせる
    #[test]
    fn cuts_snap_to_real_keyframes() {
        let Some(src) = lemonteavideo_core::testsupport::testmedia("cam1.mov") else { return };
        let kf = *keyframes_by_seek(&src, &[10.0]).last().unwrap();
        assert!(kf > 1.0, "{kf}");
        for d in [-0.001, 0.0, 0.001] {
            assert!((snap_cuts(&src, vec![kf + d], 60.0)[0] - kf).abs() < 1e-6, "{d}");
        }
        // 近くにキーフレームがなければそのまま
        assert_eq!(snap_cuts(&src, vec![kf + 0.1], 60.0), vec![kf + 0.1]);
    }

    /// 8K の素材を NVENC 2 本で区間に分けて作ると、映像のフレームの数・長さ・各フレームの時刻と、音声の時刻が 1 本で作ったものと同じ。
    /// 映像が遅れて始まるもの（OBS の MOV など）・音声が遅れて始まるもの・最後のフレームだけが 2 フレーム遅れているものも
    /// （NVENC が無い環境では飛ばす。素材は一時フォルダに写して、その横の Proxies に作る）
    #[test]
    fn split_matches_single_on_nvenc() {
        let b = Backend::Nvenc { gpu: 0, steps: 0 };
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        let Some(ff) = std::iter::once(repo).chain(crate::ffmpeg_exe::candidates()).filter(|f| f.exists()).find(|f| has_scale_cuda(f) && encoder_works(f, &b)) else {
            eprintln!("NVENC・scale_cuda が無いので飛ばします");
            return;
        };
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testmedia/cam1.mov");
        let dir = std::env::temp_dir().join(format!("ltv_proxy_split_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = ProxySettings::default();
        let never = AtomicBool::new(false);
        // (映像の遅れ, 音声の遅れ, 映像の時刻の書き換え)
        let last_late = "setts=pts=PTS+if(gte(PTS*TB\\,19.975)\\,2*DURATION\\,0)";
        for (k, (late_v, late_a, bsf)) in [("0", "0", "null"), ("0.25", "0", "null"), ("0", "0.25", "null"), ("0", "0", last_late)].into_iter().enumerate() {
            let (one, two) = (dir.join(format!("a{k}")).join("cam1.mov"), dir.join(format!("b{k}")).join("cam1.mov"));
            std::fs::create_dir_all(one.parent().unwrap()).unwrap();
            std::fs::create_dir_all(two.parent().unwrap()).unwrap();
            let f = src.to_str().unwrap();
            let args = ["-v", "error", "-itsoffset", late_v, "-i", f, "-itsoffset", late_a, "-i", f, "-map", "0:v:0", "-map", "1:a:0", "-c", "copy", "-bsf:v", bsf, one.to_str().unwrap()];
            assert!(std::process::Command::new(&ff).args(args).status().unwrap().success());
            std::fs::copy(&one, &two).unwrap();
            let single = match create_on(&ff, &one, &s, true, &b, &never, &mut |_| {}).unwrap() {
                Created::Made(p) => p,
                x => panic!("{x:?}"),
            };
            let mut seen = Vec::new();
            let split = match try_split(&ff, &two, &s, &[b.clone(), b.clone()], &never, &mut |f| seen.push(f)).unwrap() {
                Some(Created::Made(p)) => p,
                x => panic!("区間に分けて作れませんでした: {x:?}"),
            };
            // 進み具合は戻らず、両方の区間を作り終えて 97%、つないで 99%、確かめて 100%
            assert!(seen.windows(2).all(|w| w[0] <= w[1]) && *seen.last().unwrap() == 1.0, "{seen:?}");
            assert!(seen.contains(&0.97) && seen.contains(&0.99) && seen.iter().any(|f| *f > 0.8 && *f < 0.97), "{seen:?}");
            let times = |p: &Path, kind| {
                use ffmpeg_next as ff;
                crate::init();
                let mut ictx = ff::format::input(p).unwrap();
                let idx = ictx.streams().best(kind).unwrap().index();
                let mut v: Vec<i64> = ictx.packets().filter(|(s, _)| s.index() == idx).filter_map(|(_, p)| p.pts()).collect();
                v.sort();
                v
            };
            let video = ffmpeg_next::media::Type::Video;
            let (ta, tb) = (times(&single, video), times(&split, video));
            assert_eq!(ta.len(), 1200);
            assert!(ta.len() == tb.len() && ta.iter().zip(&tb).all(|(a, b)| (a - b).abs() <= 1), "映像の時刻: {:?} {:?}", &ta[..3], &tb[..3]);
            if k == 0 {
                assert_eq!(ta, tb);
            }
            let audio = ffmpeg_next::media::Type::Audio;
            let (ta, tb) = (times(&single, audio), times(&split, audio));
            assert!(ta.len() == tb.len() && ta.iter().zip(&tb).all(|(a, b)| (a - b).abs() <= 1), "音声の時刻: {:?} {:?}", &ta[..3], &tb[..3]);
            assert_eq!(count_video(&single).unwrap().0, count_video(&split).unwrap().0);
            // 最後が遅れたものは、ファイルに書かれた長さでは合わない（実際の時刻で比べて、作り直さない）
            let written = source_video_frames(&two, 60.0).unwrap().1;
            assert_eq!((count_video(&split).unwrap().1 - written).abs() > 0.5 / 60.0, k == 3, "{written}");
            // つなぎ目でフレームが抜けていれば見つける
            let v = video_times(&split, false).unwrap();
            assert!(times_match(&two, &split, &[v[600]], video_lead(&two), 60.0));
            assert!(!times_match(&two, &split, &[v[600]], video_lead(&two) + 0.1, 60.0));
            // 途中のファイルは消えている
            let left: Vec<_> = std::fs::read_dir(split.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            assert_eq!(left, vec!["cam1_Proxy.mkv".to_string()]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes() {
        // 240 = 長辺 426 (16:9 なら 426x240)
        assert_eq!(proxy_size(7680, 4320, ProxyResolution::R240.long_side()), (426, 240));
        assert_eq!(proxy_size(2160, 3840, ProxyResolution::R240.long_side()), (240, 426));
        // 32:9 など: 短辺は 144 まで
        assert_eq!(proxy_size(3840, 1080, ProxyResolution::R240.long_side()), (512, 144));
        assert_eq!(proxy_size(1080, 5760, ProxyResolution::R360.long_side()), (144, 768));
        assert_eq!(proxy_size(1000, 100, ProxyResolution::R360.long_side()), (1000, 100));
        // 360 = 長辺 640
        assert_eq!(proxy_size(7680, 4320, 640), (640, 360));
        assert_eq!(proxy_size(1080, 1920, 640), (360, 640));
        assert_eq!(proxy_size(1440, 1080, 640), (640, 480));
        // 480 = 長辺 854、720 = 長辺 1280
        assert_eq!(proxy_size(1920, 1080, 854), (854, 480));
        assert_eq!(proxy_size(3840, 2160, 1280), (1280, 720));
        assert_eq!(proxy_size(2160, 3840, 1280), (720, 1280));
        // 超横長: 長辺で決める
        assert_eq!(proxy_size(3840, 1080, 640), (640, 180));
        // 拡大しない（奇数は偶数に）
        assert_eq!(proxy_size(320, 240, 640), (320, 240));
        assert_eq!(proxy_size(321, 241, 640), (320, 240));
        // Kvazaar は 8 の倍数に
        assert_eq!(kvazaar_size((854, 480)), (856, 480));
        assert_eq!(kvazaar_size((640, 360)), (640, 360));
        assert_eq!(kvazaar_size((640, 180)), (640, 184));
        assert_eq!(kvazaar_size((2, 2)), (8, 8));
    }

    #[test]
    fn settings_strings() {
        for r in ProxyResolution::ALL {
            assert_eq!(ProxyResolution::from_str(r.as_str()), r);
        }
        for a in ProxyAudio::ALL {
            assert_eq!(ProxyAudio::from_str(a.as_str()), a);
        }
        assert_eq!(ProxyResolution::from_str(""), ProxyResolution::R360);
        assert_eq!(ProxyAudio::from_str("x"), ProxyAudio::Compressed);
        assert_eq!(ProxySettings::default().tag(), "resolution=360;audio=compressed");
    }

    #[test]
    fn audio_plans() {
        let a = |codec: &str, float: bool, bits: u32| SrcAudio { codec: codec.into(), float, bits };
        use AudioPlan::*;
        use ProxyAudio::*;
        // 非可逆圧縮はどちらでもそのまま
        assert_eq!(audio_plan(&a("aac", true, 32), Compressed), Copy);
        assert_eq!(audio_plan(&a("aac", true, 32), Lossless), Copy);
        assert_eq!(audio_plan(&a("pcm_mulaw", false, 16), Lossless), Copy);
        // 非圧縮・可逆圧縮: 圧縮なら Opus
        assert_eq!(audio_plan(&a("pcm_s24le", false, 24), Compressed), Opus);
        assert_eq!(audio_plan(&a("flac", false, 16), Compressed), Opus);
        // ロスレス: 整数は FLAC（同じビット深度）、float は WavPack
        assert_eq!(audio_plan(&a("pcm_s16le", false, 16), Lossless), Flac { bits: 16 });
        assert_eq!(audio_plan(&a("pcm_s24le", false, 24), Lossless), Flac { bits: 24 });
        assert_eq!(audio_plan(&a("alac", false, 24), Lossless), Flac { bits: 24 });
        assert_eq!(audio_plan(&a("pcm_f32le", true, 32), Lossless), WavPack);
        assert_eq!(audio_plan(&a("wavpack", true, 32), Lossless), WavPack);
        // 代わり
        assert_eq!(Copy.fallback(Compressed), Aac);
        assert_eq!(Copy.fallback(Lossless), Flac { bits: 24 });
        assert_eq!(Opus.fallback(Compressed), Aac);
        assert_eq!(WavPack.fallback(Lossless), WavPack);
    }

    #[test]
    fn audio_arguments() {
        assert_eq!(audio_args(1, AudioPlan::Copy, true), ["-c:a:1", "copy"]);
        assert_eq!(audio_args(0, AudioPlan::Opus, true), ["-c:a:0", "libopus", "-b:a:0", "192k"]);
        assert_eq!(audio_args(0, AudioPlan::Opus, false), ["-c:a:0", "aac", "-b:a:0", "192k"]);
        assert_eq!(audio_args(2, AudioPlan::Flac { bits: 16 }, true), ["-c:a:2", "flac", "-compression_level:a:2", "12", "-sample_fmt:a:2", "s16"]);
        assert_eq!(audio_args(0, AudioPlan::Flac { bits: 24 }, true), ["-c:a:0", "flac", "-compression_level:a:0", "12", "-sample_fmt:a:0", "s32"]);
        assert!(audio_args(0, AudioPlan::Flac { bits: 32 }, true).ends_with(&["-strict:a:0".to_string(), "experimental".to_string()]));
        assert_eq!(audio_args(0, AudioPlan::WavPack, true), ["-c:a:0", "wavpack", "-compression_level:a:0", "0"]);
    }

    fn enc() -> Encoders {
        Encoders { cpu: CpuEncoder::Kvazaar, libopus: true, nvenc: true, qsv: true, amf: true }
    }

    #[test]
    fn args_nvenc() {
        let s = ProxySettings::default();
        let a = build_args(Path::new("in.mov"), Path::new("out.mkv"), &s, &Backend::Nvenc { gpu: 1, steps: 0 }, true, (7680, 4320), Some(Rational::integer(60)), &[AudioPlan::Opus, AudioPlan::Copy], &enc(), None, None);
        let after = |k: &str| a[a.iter().position(|x| x == k).unwrap() + 1].clone();
        assert_eq!(after("-g"), "30");
        assert_eq!(after("-gpu"), "1");
        assert_eq!(after("-hwaccel_device"), "1");
        assert_eq!(after("-c:v"), "hevc_nvenc");
        // 前の世代の NVENC: P7 → P5 → B フレームなし
        let old = |steps| Backend::Nvenc { gpu: 1, steps }.encoder_args(26, 15, CpuEncoder::Kvazaar).join(" ");
        assert!(old(0).contains("-preset p7") && old(1).contains("-preset p5") && old(1).contains("-temporal-aq 1 -bf 2"), "{}", old(1));
        assert!(old(2).contains("-preset p5") && old(2).ends_with("-temporal-aq 0 -bf 0 -g 15"), "{}", old(2));
        assert!(a.iter().any(|x| x.starts_with("scale_cuda=w=640:h=360")));
        assert_eq!(after("-c:a:0"), "libopus");
        assert_eq!(after("-c:a:1"), "copy");
        assert_eq!(after("-metadata"), "LEMONTEAVIDEO_PROXY=resolution=360;audio=compressed");
        assert_eq!(a.last().unwrap(), "out.mkv");
        // 縦撮りの回転の情報で絵を回さない (入力の前に置く)
        assert!(a.iter().position(|x| x == "-noautorotate").unwrap() < a.iter().rposition(|x| x == "-i").unwrap());
        // CPU でデコードするときは CPU で縮小
        let a = build_args(Path::new("in.mov"), Path::new("out.mkv"), &ProxySettings { resolution: ProxyResolution::R720, ..s }, &Backend::Nvenc { gpu: 0, steps: 0 }, false, (1080, 1920), None, &[], &enc(), None, None);
        assert!(!a.contains(&"-hwaccel".to_string()));
        assert!(a.iter().any(|x| x == "scale=w=720:h=1280:flags=lanczos,format=yuv420p"));
        // 幅か高さが奇数のものも CPU で読む
        for (size, gpu) in [((1280, 720), true), ((1281, 720), false), ((1280, 721), false)] {
            let a = build_args(Path::new("in.webm"), Path::new("out.mkv"), &ProxySettings::default(), &Backend::Nvenc { gpu: 0, steps: 0 }, true, size, None, &[], &enc(), None, None);
            assert_eq!(a.contains(&"-hwaccel".to_string()), gpu, "{size:?}");
        }
    }

    #[test]
    fn args_qsv_amf_cpu() {
        let s = ProxySettings { resolution: ProxyResolution::R480, ..Default::default() };
        let fps = Some(Rational::new(60000, 1001));
        // 外付けの Intel: そのアダプターでデコードし、縮小して QSV へ送る
        let q = build_args(Path::new("i"), Path::new("o"), &s, &Backend::Qsv { adapter: Some(2), integrated: false }, true, (3840, 2160), fps, &[], &enc(), None, None);
        assert!(q.windows(2).any(|w| w[0] == "-init_hw_device" && w[1] == "d3d11va=dx:2"));
        assert!(q.windows(2).any(|w| w[0] == "-hwaccel" && w[1] == "d3d11va"));
        assert!(q.iter().any(|x| x == "scale=w=854:h=480:flags=lanczos,format=nv12,hwupload=extra_hw_frames=16"));
        assert!(q.windows(2).any(|w| w[0] == "-c:v" && w[1] == "hevc_qsv"));
        assert!(q.windows(2).any(|w| w[0] == "-g" && w[1] == "30"));
        // 内蔵 GPU は CPU でデコード
        let q = build_args(Path::new("i"), Path::new("o"), &s, &Backend::Qsv { adapter: Some(1), integrated: true }, true, (3840, 2160), fps, &[], &enc(), None, None);
        assert!(!q.contains(&"-hwaccel".to_string()));
        let m = build_args(Path::new("i"), Path::new("o"), &s, &Backend::Amf { adapter: Some(0), integrated: false }, true, (3840, 2160), fps, &[], &enc(), None, None);
        assert!(m.iter().any(|x| x.ends_with("format=nv12,hwupload")));
        assert!(m.windows(2).any(|w| w[0] == "-c:v" && w[1] == "hevc_amf"));
        // ドライバーに任せるときは装置を指定しない
        let m = build_args(Path::new("i"), Path::new("o"), &s, &Backend::Amf { adapter: None, integrated: false }, true, (3840, 2160), fps, &[], &enc(), None, None);
        assert!(!m.contains(&"-init_hw_device".to_string()) && !m.contains(&"-hwaccel".to_string()));
        let c = build_args(Path::new("i"), Path::new("o"), &s, &Backend::Cpu, true, (3840, 2160), fps, &[], &enc(), None, None);
        assert!(c.windows(2).any(|w| w[0] == "-c:v" && w[1] == "libkvazaar"));
        // B-GOP を使わない（period が 16 の倍数でなくても開ける）
        assert!(c.iter().any(|x| x.contains("gop=0,period=")));
        assert!(!c.contains(&"-hwaccel".to_string()));
    }

    #[test]
    fn parse_logs() {
        assert_eq!(parse_d3d11_device("[D3D11VA @ 0000] Using device 8086:4680 (Intel(R) UHD Graphics 770).\n"), Some((0x8086, 0x4680, "Intel(R) UHD Graphics 770".into())));
        assert_eq!(parse_d3d11_device("[D3D11VA @ 0] Using device 10de:2b85 (NVIDIA GeForce RTX 5090).\n"), Some((0x10de, 0x2b85, "NVIDIA GeForce RTX 5090".into())));
        assert_eq!(parse_d3d11_device("nothing"), None);
        let log = "[hevc_nvenc @ 0] [ GPU #0 - < NVIDIA GeForce RTX 5090 > has Compute SM 12.0 ]\n[hevc_nvenc @ 0] [ GPU #1 - < NVIDIA RTX PRO 6000 Blackwell > has Compute SM 12.0 ]\n";
        assert_eq!(parse_nvenc_gpus(log), vec![(0, "NVIDIA GeForce RTX 5090".into()), (1, "NVIDIA RTX PRO 6000 Blackwell".into())]);
    }

    #[test]
    fn decoders_and_integrated() {
        let nv = |name: &str| decoder_count(0x10de, name);
        // デコーダーが 2 つ以上の GPU だけ増やす
        assert_eq!(nv("NVIDIA GeForce RTX 5090"), 2);
        assert_eq!(nv("NVIDIA GeForce RTX 5080"), 2);
        assert_eq!(nv("NVIDIA RTX PRO 6000 Blackwell Workstation Edition"), 4);
        assert_eq!(nv("NVIDIA RTX PRO 6000 Blackwell Max-Q Workstation Edition"), 4);
        assert_eq!(nv("NVIDIA RTX PRO 5000 Blackwell"), 3);
        assert_eq!(nv("NVIDIA RTX PRO 4000 Blackwell"), 2);
        assert_eq!(nv("NVIDIA RTX PRO 4500 Blackwell"), 2);
        assert_eq!(nv("NVIDIA RTX PRO 4500 Blackwell Server Edition"), 3);
        assert_eq!(nv("NVIDIA RTX 2000 Ada Generation"), 1);
        assert_eq!(nv("NVIDIA RTX 6000 Ada Generation"), 3);
        assert_eq!(nv("NVIDIA RTX 4000 SFF Ada Generation"), 2);
        assert_eq!(nv("NVIDIA RTX A6000"), 2);
        assert_eq!(nv("NVIDIA L40S"), 3);
        assert_eq!(nv("NVIDIA L40"), 3);
        assert_eq!(nv("NVIDIA L4"), 4);
        assert_eq!(nv("Tesla T4"), 2);
        assert_eq!(nv("NVIDIA A10"), 2);
        // NVENC は 2 つでも NVDEC が 1 つなら 1
        assert_eq!(nv("NVIDIA GeForce RTX 5070 Ti"), 1);
        assert_eq!(nv("NVIDIA GeForce RTX 4090"), 1);
        assert_eq!(nv("NVIDIA GeForce RTX 4080 SUPER"), 1);
        assert_eq!(nv("NVIDIA GeForce RTX 4070 Ti SUPER"), 1);
        assert_eq!(nv("NVIDIA GeForce RTX 5070"), 1);
        // 分からない・ノート PC 向け・似た名前は 1
        assert_eq!(nv("NVIDIA GeForce GTX 1080"), 1);
        assert_eq!(nv("NVIDIA GeForce RTX 5090 Laptop GPU"), 1);
        assert_eq!(nv("NVIDIA RTX A2000"), 1);
        assert_eq!(nv("NVIDIA RTX A1000 6GB"), 1);
        assert_eq!(nv("Some Future GPU"), 1);
        assert_eq!(nv(""), 1);
        assert_eq!(decoder_count(0x8086, "Intel(R) Arc(TM) A770 Graphics"), 2);
        assert_eq!(decoder_count(0x8086, "Intel(R) UHD Graphics 770"), 1);
        assert_eq!(decoder_count(0x1002, "AMD Radeon RX 9070 XT"), 1);
        assert_eq!(decoder_count(0x1234, "RTX 5090"), 1);
        let ad = |vendor: u16, name: &str| Adapter { index: 0, vendor, device: 0, name: name.into() };
        assert!(ad(0x8086, "Intel(R) UHD Graphics 770").integrated());
        assert!(ad(0x8086, "Intel(R) Arc(TM) Graphics").integrated());
        assert!(ad(0x8086, "Intel(R) Arc(TM) 140V GPU (16GB)").integrated());
        assert!(!ad(0x8086, "Intel(R) Arc(TM) A770 Graphics").integrated());
        assert_eq!(ad(0x8086, "Intel(R) Arc(TM) B580 Graphics").decoders(), 2);
        assert!(!ad(0x8086, "Intel(R) Arc(TM) Pro B60 Graphics").integrated());
        assert!(!ad(0x8086, "Intel(R) Arc(TM) Pro A60M Graphics").integrated());
        assert!(ad(0x8086, "Intel(R) Arc(TM) B390 GPU").integrated());
        assert!(ad(0x1002, "AMD Radeon(TM) RX Vega 11 Graphics").integrated());
        assert!(!ad(0x1002, "Radeon RX Vega 56").integrated());
        assert!(!ad(0x1002, "AMD Radeon PRO W7800").integrated());
        assert!(ad(0x1002, "AMD Radeon(TM) Graphics").integrated());
        assert!(ad(0x1002, "AMD Radeon 780M Graphics").integrated());
        assert!(!ad(0x1002, "AMD Radeon RX 7900 XTX").integrated());
        assert_eq!(ad(0x1002, "AMD Radeon RX 7900 XTX").decoders(), 2);
        assert_eq!(ad(0x1002, "AMD Radeon RX 7600").decoders(), 1);
    }

    #[test]
    fn cpu_decode_one_at_a_time() {
        use std::sync::atomic::AtomicI32;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        // CPU でデコードするものは重ならない
        let (now, most) = (AtomicI32::new(0), AtomicI32::new(0));
        std::thread::scope(|sc| {
            for _ in 0..4 {
                sc.spawn(|| {
                    with_cpu_decode(false, || {
                        most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(30));
                        now.fetch_sub(1, Ordering::SeqCst);
                    })
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
        // GPU でデコードするものは、その間も動く。ほかの試験も同じ順番を待つので、時間に頼らず、動いている所どうしで待ち合わせる
        let ((inside, started), (done, ran)) = (channel(), channel());
        std::thread::scope(|sc| {
            sc.spawn(move || {
                started.recv().unwrap();
                with_cpu_decode(true, || done.send(()).unwrap());
            });
            with_cpu_decode(false, || {
                inside.send(()).unwrap();
                ran.recv_timeout(Duration::from_secs(20)).expect("CPU で読んでいる間、GPU で読むものが待たされている");
            });
        });
    }

    #[test]
    fn slot_filter() {
        let nv = |e| Slot { backend: Backend::Nvenc { gpu: 0, steps: 0 }, gpu: "G".into(), engine: e };
        let q = Slot { backend: Backend::Qsv { adapter: Some(1), integrated: true }, gpu: "I".into(), engine: 0 };
        let all = vec![nv(0), nv(1), q.clone()];
        assert_eq!(filter_slots(all.clone(), None, None).len(), 3);
        assert_eq!(filter_slots(all.clone(), None, Some(2)), vec![nv(0), nv(1)]);
        assert_eq!(filter_slots(all.clone(), Some("qsv"), None), vec![q.clone()]);
        assert_eq!(filter_slots(all.clone(), Some("cpu"), None)[0].backend, Backend::Cpu);
        assert_eq!(filter_slots(Vec::new(), None, None)[0].backend, Backend::Cpu);
        assert_eq!(nv(2).label(), "NVENC 3 (G)");
        assert_eq!(filter_slots(Vec::new(), None, None)[0].label(), "CPU");
    }

    #[test]
    fn encoder_list() {
        let list = " V....D libkvazaar           libkvazaar H.265 / HEVC (codec hevc)\n V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)\n A....D libopus              libopus Opus (codec opus)\n";
        let e = Encoders::from_list(list);
        assert_eq!(e.cpu, CpuEncoder::Kvazaar);
        assert!(e.libopus && e.nvenc && !e.qsv && !e.amf);
        assert_eq!(Encoders::from_list("").cpu, CpuEncoder::Mpeg4);
        // 試す順: x265 → Kvazaar → x264 → MPEG-4（一覧にあるものだけ）
        let all = " V....D libx264 x\n V....D libkvazaar x\n V....D libx265 x\n";
        assert_eq!(CpuEncoder::candidates(all), vec![CpuEncoder::X265, CpuEncoder::Kvazaar, CpuEncoder::X264, CpuEncoder::Mpeg4]);
        assert_eq!(CpuEncoder::candidates(" V....D libx264 x\n"), vec![CpuEncoder::X264, CpuEncoder::Mpeg4]);
        let a = Backend::Cpu.encoder_args(30, 15, CpuEncoder::X264);
        assert_eq!(&a[..2], ["-c:v", "libx264"]);
    }

    /// GPL 版の ffmpeg（C:\ffmpeg\bin、あるときだけ）: x265 がなければ x264 で、H.264 のプロキシを作れる
    #[test]
    fn x264_last_resort() {
        let ff = Path::new("C:/ffmpeg/bin/ffmpeg.exe");
        if !ff.exists() || !encoder_works_with(ff, &Backend::Cpu, CpuEncoder::X264) {
            return;
        }
        let a = Backend::Cpu.encoder_args(30, 15, CpuEncoder::X264);
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=1", "-vf", "format=yuv420p"].iter().map(|s| s.to_string()).collect();
        args.extend(a);
        args.extend(["-f", "null", "-"].iter().map(|s| s.to_string()));
        assert!(ffmpeg_output(ff, &args).0);
    }

    /// 同じフォルダに同時に作り始めても、書けないことにならない（試したファイルは残らない）。フォルダを作れない所は書けない
    #[test]
    fn checks_the_folder_from_many_threads() {
        let dir = std::env::temp_dir().join(format!("ltv_proxy_write_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out = dir.join("Proxies");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..200).for_each(|_| check_writable(&out).unwrap()));
            }
        });
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
        std::fs::write(dir.join("file"), b"").unwrap();
        assert!(check_writable(&dir.join("file")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 実際に作る（同梱の ffmpeg.exe があるときだけ）: 音声 3 本（24 ビット PCM・AAC・float PCM）の動画から、
    /// 圧縮 / ロスレスで作り、映像の大きさ・音声の形式・トラック数・タグを確かめる。CPU と、見つかった最初の GPU のエンコーダーで
    #[test]
    fn creates_real_proxies() {
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_proxy_real_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mov");
        let args: Vec<String> = [
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30000/1001:d=2",
            "-f", "lavfi", "-i", "sine=f=440:r=96000:d=2",
            "-f", "lavfi", "-i", "sine=f=660:r=48000:d=2",
            "-f", "lavfi", "-i", "sine=f=880:r=44100:d=2",
            "-map", "0", "-map", "1", "-map", "2", "-map", "3",
            "-c:v", "mpeg4", "-q:v", "3",
            "-c:a:0", "pcm_s24le", "-c:a:1", "aac", "-c:a:2", "pcm_f32le",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([src.to_string_lossy().into_owned()])
        .collect();
        assert!(ffmpeg_output(&ff, &args).0, "素材を作れない");
        let src_audio = source_audio(&src).unwrap();
        assert_eq!(src_audio.iter().map(|a| (a.codec.as_str(), a.float, a.bits)).collect::<Vec<_>>(), vec![("pcm_s24le", false, 24), ("aac", true, 32), ("pcm_f32le", true, 32)]);
        let mut backends = vec![Backend::Cpu];
        if let Some(s) = encoder_slots(&ff).into_iter().find(|s| s.backend != Backend::Cpu) {
            eprintln!("GPU: {}", s.label());
            backends.push(s.backend);
        }
        let cancel = AtomicBool::new(false);
        for b in &backends {
            for (res, audio) in [(ProxyResolution::R480, ProxyAudio::Compressed), (ProxyResolution::R360, ProxyAudio::Lossless), (ProxyResolution::R240, ProxyAudio::Compressed)] {
                let s = ProxySettings { resolution: res, audio, ..Default::default() };
                let r = create_on(&ff, &src, &s, true, b, &cancel, &mut |_| {}).unwrap();
                let Created::Made(p) = r else { panic!("{r:?}") };
                assert_eq!(p, dir.join("Proxies").join("src_Proxy.mkv"));
                let info = crate::probe::probe(&p).unwrap();
                let v = info.video.as_ref().unwrap();
                assert_eq!((v.width, v.height), proxy_size_for(1280, 720, res.long_side(), b, encoders(&ff).cpu));
                assert_eq!(v.frame_rate, Rational::new(30000, 1001));
                let orig = crate::probe::probe(&src).unwrap();
                assert!(crate::proxy_check::check(&orig, &info).iter().all(|i| i.severity != crate::proxy_check::Severity::Error), "{:?}", crate::proxy_check::check(&orig, &info));
                let got: Vec<(String, u32)> = info.audio.iter().map(|a| (a.codec.clone(), a.sample_rate)).collect();
                let want: Vec<(&str, u32)> = match audio {
                    ProxyAudio::Compressed => vec![("opus", 48000), ("aac", 48000), ("opus", 48000)],
                    ProxyAudio::Lossless => vec![("flac", 96000), ("aac", 48000), ("wavpack", 44100)],
                };
                assert_eq!(got.iter().map(|(c, r)| (c.as_str(), *r)).collect::<Vec<_>>(), want, "{b:?}");
                if audio == ProxyAudio::Lossless {
                    let pa = source_audio(&p).unwrap();
                    assert_eq!((pa[0].float, pa[0].bits), (false, 24));
                    assert!(pa[2].float);
                }
                assert_eq!(read_tag(&p), Some(s.tag()));
                // 既にあれば作らない
                assert_eq!(create_on(&ff, &src, &s, false, b, &cancel, &mut |_| {}).unwrap(), Created::Existing(p));
            }
        }
        // 以前の .mov のプロキシしかなければ、それを使う（作り直さない）
        std::fs::remove_file(dir.join("Proxies").join("src_Proxy.mkv")).unwrap();
        std::fs::write(dir.join("Proxies").join("src_Proxy.mov"), b"x").unwrap();
        assert_eq!(create(&ff, &src, &ProxySettings::default(), false, &cancel, &mut |_| {}).unwrap(), Created::Existing(dir.join("Proxies").join("src_Proxy.mov")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 同時に作る: 3 つの素材を、使えるエンコーダーに割り振って全部作る
    /// 透過付きの素材（YUV とアルファ・RGB とアルファ）: 色とアルファマットを別のファイル（`_Proxy.mkv` と `_Proxy.alpha.mkv`）に
    /// 作り、読むと元と同じ透明の絵になる。GPU で読んでも CPU で読んでも同じで、シークしても色とマットの時刻がずれない。透明の情報のない前からの
    /// プロキシがあれば作り直す
    #[test]
    fn alpha_sources_get_a_matte() {
        use crate::video::{OutFormat, RgbaFrame, VideoDecoder};
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_proxy_alpha_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 透明な所に色（testsrc2）が隠れていて、縁が半透明の丸が 1 フレームに 16 画素ずつ動く
        let make = |name: &str, enc: &[&str]| {
            let src = dir.join(name);
            let mask = "color=black:s=1280x720:r=30:d=2,format=gray,geq=lum='clip((220-hypot(X-300-N*16,Y-360))*4,0,255)'";
            let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=2", "-f", "lavfi", "-i", mask].map(String::from).to_vec();
            args.extend(["-f", "lavfi", "-i", "sine=d=2", "-filter_complex", "[0:v]format=gbrp[a];[a][1:v]alphamerge,format=rgba[v]", "-map", "[v]", "-map", "2:a", "-c:a", "pcm_s16le"].map(String::from));
            args.extend(enc.iter().map(|s| s.to_string()));
            args.push(src.to_string_lossy().into_owned());
            let (ok, log) = ffmpeg_output(&ff, &args);
            assert!(ok, "素材を作れない: {log}");
            src
        };
        let srcs = [make("yuva.mov", &["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"]), make("rgba.mov", &["-c:v", "qtrle", "-pix_fmt", "argb"])];
        // 緑の上に重ねた色の差と、アルファの差の平均
        let diff = |a: &RgbaFrame, b: &RgbaFrame| {
            assert_eq!((a.width, a.height, a.format), (b.width, b.height, b.format));
            let over = |p: &[u8], c: usize| (p[c] as f64 * p[3] as f64 + [32.0, 160.0, 64.0][c] * (255.0 - p[3] as f64)) / 255.0;
            let (mut color, mut alpha) = (0.0, 0.0);
            for (p, q) in a.data.chunks(4).zip(b.data.chunks(4)) {
                color += (0..3).map(|c| (over(p, c) - over(q, c)).abs()).sum::<f64>() / 3.0;
                alpha += (p[3] as f64 - q[3] as f64).abs();
            }
            let n = (a.width * a.height) as f64;
            (color / n, alpha / n)
        };
        let mut backends = vec![Backend::Cpu];
        backends.extend(encoder_slots(&ff).into_iter().map(|s| s.backend).find(|b| *b != Backend::Cpu));
        let cancel = AtomicBool::new(false);
        let s = ProxySettings::default();
        for src in &srcs {
            let orig = crate::probe::probe(src).unwrap();
            assert!(orig.video.as_ref().unwrap().alpha.is_some());
            // 前からの、透明の情報のないプロキシ
            let old = lemonteavideo_core::io::conventional_proxy_path(src);
            std::fs::create_dir_all(old.parent().unwrap()).unwrap();
            assert!(ffmpeg_output(&ff, &["-y", "-i", &src.to_string_lossy(), "-s", "640x360", "-c:v", "mpeg4", "-pix_fmt", "yuv420p", &old.to_string_lossy()].map(String::from)).0);
            assert_eq!(carries_alpha(Some(&orig), &old), None);
            for (k, b) in backends.iter().enumerate() {
                // 1 つめは前からのものを作り直す（`force` でなくても）
                let Created::Made(p) = create_on(&ff, src, &s, k > 0, b, &cancel, &mut |_| {}).unwrap() else { panic!("作り直していない") };
                assert_eq!(create_on(&ff, src, &s, false, b, &cancel, &mut |_| {}).unwrap(), Created::Existing(p.clone()));
                assert_eq!(carries_alpha(Some(&orig), &p), Some(lemonteavideo_core::ProxyAlpha::Matte));
                let matte = p.with_file_name(format!("{}_Proxy.alpha.mkv", src.file_stem().unwrap().to_string_lossy()));
                let mi = crate::probe::probe(&matte).unwrap();
                assert!(mi.audio.is_empty() && mi.video.unwrap().alpha.is_none());
                // 途中のファイルを残さない
                assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("partial")).count(), 0);
                let info = crate::probe::probe(&p).unwrap();
                assert!(lemonteavideo_core::io::proxy_mismatch(&orig, &info).is_empty(), "{:?}", lemonteavideo_core::io::proxy_mismatch(&orig, &info));
                assert_eq!(info.audio.iter().map(|a| a.stream_index).collect::<Vec<_>>(), orig.audio.iter().map(|a| a.stream_index).collect::<Vec<_>>());
                let (w, h) = info.video.map(|v| (v.width, v.height)).unwrap();
                let mut o = VideoDecoder::open_with(src, w, h, OutFormat::Rgba, false).unwrap();
                for hw in [false, true] {
                    let mut d = VideoDecoder::open_gpu(&p, w, h, false, hw).unwrap();
                    assert!(d.has_alpha());
                    for t in [0.0, 1.5, 0.7] {
                        o.seek(t).unwrap();
                        d.seek(t).unwrap();
                        for _ in 0..4 {
                            let (a, b2) = (o.next_frame().unwrap().unwrap(), d.next_frame().unwrap().unwrap());
                            assert!((a.pts_secs - b2.pts_secs).abs() < 0.002, "{} {}", a.pts_secs, b2.pts_secs);
                            let (c, al) = diff(&a, &b2);
                            eprintln!("{} {} {} t={:.3}: 色 {c:.2} アルファ {al:.2}", src.file_name().unwrap().to_string_lossy(), b.kind_label(), d.hw_label(), a.pts_secs);
                            // 1 フレームずれるとアルファの差は 3 を超える
                            assert!(c < 1.5 && al < 0.8, "色 {c} アルファ {al}");
                        }
                    }
                }
                // YUV で読む高速経路は、透過付きだと分かる
                assert!(VideoDecoder::open_with(&p, w, h, OutFormat::Yuv420p, false).unwrap().has_alpha());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_many() {
        let ff = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !ff.exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_proxy_many_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let srcs: Vec<PathBuf> = (0..3).map(|i| dir.join(format!("c{i}.mov"))).collect();
        for s in &srcs {
            let a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x480:r=25:d=1", "-c:v", "mpeg4"].iter().map(|x| x.to_string()).chain([s.to_string_lossy().into_owned()]).collect();
            assert!(ffmpeg_output(&ff, &a).0);
        }
        // 同じファイルが 2 回あっても、同時に同じ場所へ書かずに 1 回だけ作る
        let twice = [srcs[0].clone(), srcs[0].clone()];
        let events = Mutex::new(Vec::new());
        create_many(&ff, &twice, &ProxySettings::default(), true, &AtomicBool::new(false), &|e| events.lock().unwrap().push(e));
        let made: Vec<_> = events.into_inner().unwrap().into_iter().filter_map(|e| if let Event::Done { item, result } = e { Some((item, result.unwrap())) } else { None }).collect();
        let p0 = lemonteavideo_core::io::conventional_proxy_path(&srcs[0]);
        assert_eq!(made, vec![(0, Created::Made(p0.clone())), (1, Created::Existing(p0.clone()))]);
        // 映像の処理を焼き込んだものは別のファイルになり、処理のないものはそのまま残る。印はファイルから読める
        let before = std::fs::read(&p0).unwrap();
        let fx = lemonteavideo_core::SourceFx { crop: Some(lemonteavideo_core::Crop::centered(640, 480, 320, 240)), ..Default::default() };
        let mut project = lemonteavideo_core::Project::new("t", Default::default());
        let mut m: lemonteavideo_core::Media = serde_json::from_value(serde_json::json!({ "id": "m1", "path": srcs[0].to_string_lossy().replace('\\', "/") })).unwrap();
        m.fx = Some(fx.clone());
        project.media.push(m);
        let table = std::sync::Arc::new(crate::source_fx::Table::of(&project));
        let make = || crate::source_fx::scoped(Some(&table), || create(&ff, &srcs[0], &ProxySettings::default(), false, &AtomicBool::new(false), &mut |_| {}).unwrap());
        let made = make();
        let Created::Made(pf) = made else { panic!("{made:?}") };
        assert_eq!(pf, lemonteavideo_core::io::proxy_output_path(&srcs[0], fx.signature().as_deref()));
        assert_eq!((read_fx(&pf), read_fx(&p0)), (fx.signature(), None));
        assert_eq!(crate::probe::probe(&pf).unwrap().video.map(|v| (v.width, v.height)), Some((320, 240)));
        assert_eq!(make(), Created::Existing(pf));
        assert_eq!(std::fs::read(&p0).unwrap(), before);
        std::fs::remove_file(&p0).unwrap();
        let events = Mutex::new(Vec::new());
        create_many(&ff, &srcs, &ProxySettings::default(), false, &AtomicBool::new(false), &|e| events.lock().unwrap().push(e));
        let ev = events.into_inner().unwrap();
        let Some(Event::Slots(slots)) = ev.first() else { panic!() };
        eprintln!("{:?}", slots.iter().map(Slot::label).collect::<Vec<_>>());
        assert!(!slots.is_empty() && slots.len() <= 3);
        let done: Vec<usize> = ev.iter().filter_map(|e| if let Event::Done { item, result: Ok(Created::Made(_)) } = e { Some(*item) } else { None }).collect();
        assert_eq!(done.len(), 3, "{ev:?}");
        for s in &srcs {
            let info = crate::probe::probe(&lemonteavideo_core::io::conventional_proxy_path(s)).unwrap();
            assert_eq!(info.video.map(|v| (v.width, v.height)), Some((640, 480)));
            assert!(info.audio.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 途中のファイルの名前は、作るたびに違う（ほかのプロセスと同じファイルに書かない）。置き換えられないときは、ほかのプロセスが
    /// 作っている間に置いたものを使い、前からあったものなら失敗にする
    #[cfg(windows)]
    #[test]
    fn two_makers_do_not_share_work_files() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("ltv-two-makers-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let out = d.join("a_Proxy.mkv");
        let (x, y) = (work_file(&out, "partial.mkv"), work_file(&out, "partial.mkv"));
        assert!(x != y && x.parent() == out.parent() && x.to_string_lossy().contains(&std::process::id().to_string()));
        let before = stamp(&out);
        std::fs::write(&x, b"mine").unwrap();
        std::fs::write(&out, b"theirs").unwrap();
        let open = std::fs::OpenOptions::new().read(true).share_mode(3).open(&out).unwrap();
        assert!(put_or_use(&x, &out, before).is_ok() && !x.exists());
        std::fs::write(&y, b"mine").unwrap();
        assert!(put_or_use(&y, &out, stamp(&out)).is_err());
        drop(open);
        assert_eq!(std::fs::read(&out).unwrap(), b"theirs");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// つなぎ目のあとに同じ時刻のコマが重なっているものは、時刻が合っているとしない
    #[test]
    fn stacked_frames_after_a_joint_are_found() {
        let ff = crate::builder::find_ffmpeg();
        let d = std::env::temp_dir().join(format!("ltv-stacked-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let make = |vf: &str, name: &str| {
            let p = d.join(name);
            let a = ["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=64x36:r=30:d=2", "-vf", vf, "-fps_mode", "passthrough", "-c:v", "ffv1"];
            std::process::Command::new(&ff).args(a).arg(&p).status().is_ok_and(|s| s.success()).then_some(p)
        };
        let Some(plain) = make("null", "plain.mkv") else { return };
        let stacked = make("setpts='if(between(N,30,33),30,N)/30/TB'", "stacked.mkv").unwrap();
        assert!(times_match(&plain, &plain, &[1.0], 0.0, 30.0));
        assert!(!times_match(&plain, &stacked, &[1.0], 0.0, 30.0));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// ffmpeg から何も来なくても、中止するとすぐに戻る
    #[test]
    fn a_silent_pipe_can_be_cancelled() {
        use std::io::Read;
        let cancel = AtomicBool::new(false);
        let args: Vec<String> = "-v error -re -f lavfi -i color=s=16x16:r=0.01 -f rawvideo pipe:1".split(' ').map(String::from).collect();
        let began = std::time::Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(700));
                cancel.store(true, Ordering::Relaxed);
            });
            run_piped(&crate::builder::find_ffmpeg(), &args, &cancel, &mut |mut out| {
                let mut b = vec![0u8; 1 << 20];
                out.read_exact(&mut b).map_err(|e| e.to_string())
            })
        });
        assert!(r.is_err() && began.elapsed().as_secs() < 10, "{r:?} {:?}", began.elapsed());
    }
}

/// 音声を読むファイル（波形・文字起こし）。
///
/// - `from_original` なら、元素材があれば元素材
/// - そうでなければプロキシ（軽い）。音声を指定するとき（音声が複数ある素材）は、プロキシに元素材と同じ並びの音声があるときだけ
/// - プロキシを使えなければ元素材。元素材がなければ、並びが違ってもプロキシ
///
/// どちらもなければ元素材のパスを返す（読むと失敗する）。`exists` はファイルがあるか（画面は覚えておく版を渡す）
pub fn audio_source(m: &lemonteavideo_core::Media, stream: Option<u32>, from_original: bool, exists: impl Fn(&str) -> bool) -> PathBuf {
    let orig_audio = m.info.as_ref().map(|i| i.audio.iter().map(|a| a.stream_index).collect::<Vec<_>>());
    pick_audio_file(&m.path, orig_audio.as_deref(), m.proxy.as_ref().map(|px| px.path.as_str()), stream, from_original, exists)
}

/// `audio_source` の中身（プロジェクトの外のファイルにも使う）。`orig_audio` は元素材の音声ストリームの番号の並び（分からなければ None）
pub fn pick_audio_file(orig: &str, orig_audio: Option<&[u32]>, proxy: Option<&str>, stream: Option<u32>, from_original: bool, exists: impl Fn(&str) -> bool) -> PathBuf {
    let orig_ok = exists(orig);
    if from_original && orig_ok {
        return PathBuf::from(orig);
    }
    let Some(px) = proxy.filter(|px| exists(px)) else { return PathBuf::from(orig) };
    let same = match stream {
        None => true,
        Some(_) => orig_audio.is_some_and(|oa| proxy_audio(Path::new(px)).is_some_and(|pa| pa == oa)),
    };
    PathBuf::from(if same || !orig_ok { px } else { orig })
}

/// 素材ファイルの隣の `Proxies` にあるプロキシ（`<名前>_Proxy.mkv`、なければ以前の `.mov`・`.mp4`）。素材がプロキシそのものなら None
pub fn find_proxy_beside(media_path: &Path) -> Option<PathBuf> {
    if lemonteavideo_core::io::looks_like_proxy_file(media_path) {
        return None;
    }
    lemonteavideo_core::io::find_conventional_proxy(media_path)
}

/// プロキシの音声ストリームの番号の並び（ファイルごとに 1 回だけ調べて覚える。読めなければ None）
pub fn proxy_audio(path: &Path) -> Option<Vec<u32>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Vec<u32>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(path) {
        return v.clone();
    }
    let v = crate::probe::probe(path).ok().map(|i| i.audio.iter().map(|a| a.stream_index).collect());
    cache.lock().unwrap().insert(path.to_path_buf(), v.clone());
    v
}

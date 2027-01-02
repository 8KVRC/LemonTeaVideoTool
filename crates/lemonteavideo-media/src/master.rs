//! 書き出しの master の「種類」: H.265/HEVC（これまでどおり。はじめはこれ）・ProRes・FFV1。
//!
//! - ProRes は、種類ごとに画素の形式が決まっている（422 の 4 種は 4:2:2、4444 の 2 種は 4:4:4。どれも 10 ビット）。MOV に入れる
//! - FFV1 は劣化のない形式で、色差とビット深度は書き出しの設定のまま。MKV に入れる
//! - 透過を動画の中に持てるのは、ProRes 4444・4444 XQ と FFV1
//!
//! ProRes と FFV1 には、GPU (Vulkan) で作るエンコーダーもある。使えないときは CPU で作る

use lemonteavideo_core::{AlphaMode, BitDepth, Chroma};

/// master の種類
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum Kind {
    /// 主な形式が H.264 の版 (古い Windows 向け。docs/LEGACY.md) の、はじめのもの
    #[cfg(ltv_legacy)]
    #[default]
    H264,
    #[cfg_attr(not(ltv_legacy), default)]
    Hevc,
    Prores,
    Ffv1,
}

impl Kind {
    pub const ALL: [Kind; if cfg!(ltv_legacy) { 4 } else { 3 }] = [
        #[cfg(ltv_legacy)]
        Kind::H264,
        Kind::Hevc,
        Kind::Prores,
        Kind::Ffv1,
    ];

    pub fn label(self) -> &'static str {
        match self {
            #[cfg(ltv_legacy)]
            Kind::H264 => "H.264/AVC",
            Kind::Hevc => "H.265/HEVC",
            Kind::Prores => "ProRes",
            Kind::Ffv1 => "FFV1",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            #[cfg(ltv_legacy)]
            Kind::H264 => tr!("画質と大きさのつり合いがよい形式です。動画サイトへの投稿にも、保存にも使えます"),
            #[cfg(ltv_legacy)]
            Kind::Hevc => tr!("同じ画質なら H.264 より小さくなりますが、CPU だけで作るので、とても時間がかかります"),
            #[cfg(not(ltv_legacy))]
            Kind::Hevc => tr!("画質と大きさのつり合いがよい形式です。動画サイトへの投稿にも、保存にも使えます"),
            Kind::Prores => tr!("ほかの編集ソフトへ渡すときによく使われる形式です。編集が軽い代わりに、ファイルは大きくなります"),
            Kind::Ffv1 => tr!("まったく劣化しない形式です。長く残す保存用に。ファイルはとても大きくなり、再生できるソフトは限られます"),
        }
    }
}

/// ProRes の種類（ビットレートの低い順）
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum Prores {
    Proxy,
    Lt,
    Standard,
    #[default]
    Hq,
    P4444,
    P4444Xq,
}

impl Prores {
    pub const ALL: [Prores; 6] = [Prores::Proxy, Prores::Lt, Prores::Standard, Prores::Hq, Prores::P4444, Prores::P4444Xq];

    pub fn label(self) -> &'static str {
        match self {
            Prores::Proxy => "ProRes 422 Proxy",
            Prores::Lt => "ProRes 422 LT",
            Prores::Standard => "ProRes 422",
            Prores::Hq => "ProRes 422 HQ",
            Prores::P4444 => "ProRes 4444",
            Prores::P4444Xq => "ProRes 4444 XQ",
        }
    }

    /// ffmpeg の `-profile:v`
    fn profile(self) -> &'static str {
        ["0", "1", "2", "3", "4", "5"][self as usize]
    }

    /// 4:4:4 で、透過も持てる種類か
    pub fn is_444(self) -> bool {
        matches!(self, Prores::P4444 | Prores::P4444Xq)
    }

    /// 公開されている目安のビットレート（Mbps。1920x1080、30 fps のとき。透過を除く）
    fn mbps(self) -> f64 {
        [45.0, 102.0, 147.0, 220.0, 330.0, 500.0][self as usize]
    }

    /// 大きさ `size`・1 秒 `fps` コマのときの、ビットレートの目安（Mbps）
    pub fn estimate(self, size: (u32, u32), fps: f64) -> f64 {
        self.mbps() * (size.0 as f64 * size.1 as f64) / (1920.0 * 1080.0) * fps / 30.0
    }
}

/// エンコーダーを動かす所（ProRes・FFV1）
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum Place {
    /// GPU で作れれば GPU、作れなければ CPU
    #[default]
    Auto,
    Cpu,
}

impl Place {
    pub const ALL: [Place; 2] = [Place::Auto, Place::Cpu];

    pub fn label(self) -> &'static str {
        match self {
            Place::Auto => tr!("自動 (GPU で作れれば GPU)"),
            Place::Cpu => "CPU",
        }
    }
}

/// 透過（何も置いていない所・半透明の所）の書き出し方
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub enum Alpha {
    /// 黒い背景に重ねる（これまでどおり）
    #[default]
    Black,
    /// 動画の中に透過を入れる
    Inside,
    /// 透過を、黒い背景に白いシルエットの動画（`名前.alpha.mov`）として別に出す。本体は、透過を掛ける前の色のまま（合わせたときに、
    /// 半透明の縁が黒ずまない）
    Matte,
    /// 同じく別に出す。本体は、黒い背景に重ねた絵（`Black` と同じで、本体だけでも見られる）
    MatteOnBlack,
}

impl Alpha {
    pub const ALL: [Alpha; 4] = [Alpha::Black, Alpha::Inside, Alpha::Matte, Alpha::MatteOnBlack];

    /// 書き出しのキュー・コマンドライン・MCP での名前
    pub fn id(self) -> &'static str {
        ["black", "inside", "matte", "matte-on-black"][self as usize]
    }

    /// 名前から
    pub fn by_id(name: &str) -> Result<Alpha, String> {
        Alpha::ALL.into_iter().find(|a| a.id() == name).ok_or_else(|| format!("透過の書き出し方は {} のどれかです: {name}", Alpha::ALL.map(|a| a.id()).join(" / ")))
    }

    /// 透過を別の動画（アルファマット）に出すか
    pub fn is_matte(self) -> bool {
        matches!(self, Alpha::MatteOnBlack | Alpha::Matte)
    }
}

/// アルファマットと組の本体の、色の持ち方のメタデータ（動画のコメント）。読み込んで組にするときに、マットの方式を決めるため
const FILL: [(Alpha, AlphaMode, &str); 2] =
    [(Alpha::MatteOnBlack, AlphaMode::Premultiplied, "LEMONTEAVIDEO_ALPHA=premultiplied"), (Alpha::Matte, AlphaMode::Straight, "LEMONTEAVIDEO_ALPHA=straight")];

/// 本体に書くコメント（アルファマットも出すときだけ）
pub fn fill_note(a: Alpha) -> Option<&'static str> {
    FILL.iter().find(|f| f.0 == a).map(|f| f.2)
}

/// 動画のコメント `comment` に書いてある、色の持ち方
pub fn fill_of(comment: &str) -> Option<AlphaMode> {
    FILL.iter().find(|f| comment.contains(f.2)).map(|f| f.1)
}

/// 透過も渡すときの、生フレームの形式（yuv444p10le → yuva444p10le）
pub fn with_alpha(pix_fmt: &str) -> String {
    pix_fmt.strip_prefix("yuv").map_or(pix_fmt.into(), |r| format!("yuva{r}"))
}

/// 引数 `args` の映像の形式で、透過 `alpha` を書き出せない理由（書き出せるなら None）
pub fn refuse_alpha(args: &[String], alpha: Alpha) -> Option<String> {
    let inside = encoder(args).is_some_and(|e| e.starts_with("ffv1") || e == "libvpx-vp9" || e == "libvpx" || fixed_colors(args).is_some_and(|(c, _)| c == Chroma::Yuv444));
    match alpha {
        Alpha::Inside if !inside => Some(tr!("動画の中に透過を入れられるのは、ProRes 4444・4444 XQ・FFV1・VP9 (libvpx-vp9)・VP8 (libvpx) だけです").into()),
        a if a.is_matte() && encoder(args).is_none() => Some(tr!("この形式では、アルファマットを書き出せません").into()),
        _ => None,
    }
}

/// master の種類と設定
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default)]
pub struct Master {
    pub kind: Kind,
    pub prores: Prores,
    pub place: Place,
}

impl Master {
    /// コマンドライン・MCP での名前と、その種類
    const IDS: [(&'static str, Kind, Prores); if cfg!(ltv_legacy) { 9 } else { 8 }] = [
        #[cfg(ltv_legacy)]
        ("h264", Kind::H264, Prores::Hq),
        ("hevc", Kind::Hevc, Prores::Hq),
        ("prores-proxy", Kind::Prores, Prores::Proxy),
        ("prores-lt", Kind::Prores, Prores::Lt),
        ("prores-422", Kind::Prores, Prores::Standard),
        ("prores-hq", Kind::Prores, Prores::Hq),
        ("prores-4444", Kind::Prores, Prores::P4444),
        ("prores-4444xq", Kind::Prores, Prores::P4444Xq),
        ("ffv1", Kind::Ffv1, Prores::Hq),
    ];

    /// 名前から（`prores` だけなら 422 HQ）
    pub fn by_id(name: &str) -> Result<Master, String> {
        let name = name.to_ascii_lowercase();
        let name = if name == "prores" { "prores-hq" } else { &name };
        Self::IDS.iter().find(|i| i.0 == name).map(|i| Master { kind: i.1, prores: i.2, ..Default::default() }).ok_or_else(|| {
            format!("master の形式は {} のどれかです: {name}", Self::IDS.map(|i| i.0).join(" / "))
        })
    }

    pub fn id(self) -> &'static str {
        Self::IDS.iter().find(|i| i.1 == self.kind && (self.kind != Kind::Prores || i.2 == self.prores)).map_or("hevc", |i| i.0)
    }

    /// 一覧・「まとめ」に出す名前
    pub fn label(self) -> &'static str {
        if self.kind == Kind::Prores { self.prores.label() } else { self.kind.label() }
    }

    pub fn extension(self) -> &'static str {
        if self.kind == Kind::Ffv1 { "mkv" } else { "mov" }
    }

    /// 画素の形式が決まっている種類なら、その色差とビット深度
    pub fn pixels(self) -> Option<(Chroma, BitDepth)> {
        (self.kind == Kind::Prores).then(|| (if self.prores.is_444() { Chroma::Yuv444 } else { Chroma::Yuv422 }, BitDepth::Ten))
    }

    /// 選べる透過の書き出し方
    pub fn alphas(self) -> &'static [Alpha] {
        match self.kind {
            Kind::Ffv1 => &[Alpha::Black, Alpha::Inside],
            Kind::Prores if self.prores.is_444() => &[Alpha::Black, Alpha::Inside],
            _ => &[Alpha::Black, Alpha::Matte, Alpha::MatteOnBlack],
        }
    }

    /// master の引数 `args` (映像のあとに `-c:a` か `-an` が続く) の映像を、この種類のものに替える。`alpha` は透過を中に入れるか
    pub fn apply(self, args: &[String], alpha: bool) -> Vec<String> {
        if self.kind == Kind::default() {
            return args.to_vec();
        }
        let sound = args.iter().position(|a| a == "-c:a" || a == "-an").unwrap_or(args.len());
        [self.video_args(alpha), args[sound..].to_vec()].concat()
    }

    /// 映像のエンコーダーの引数（はじめの種類は、プリセットのまま使うので空）
    fn video_args(self, alpha: bool) -> Vec<String> {
        // この版の H.265 は、CPU の Kvazaar で。画質は、本体の master と同じくらい
        #[cfg(ltv_legacy)]
        if self.kind == Kind::Hevc {
            return [crate::presets::kvazaar_args(14), ["-tag:v", "hvc1"].map(String::from).to_vec()].concat();
        }
        let gpu = self.place == Place::Auto && lemonteavideo_core::edition::GPU;
        let mut a: Vec<&str> = if gpu { UPLOAD.to_vec() } else { Vec::new() };
        match self.kind {
            #[cfg(ltv_legacy)]
            Kind::H264 => {}
            Kind::Hevc => {}
            Kind::Prores => {
                a.extend(["-c:v", if gpu { "prores_ks_vulkan" } else { "prores_ks" }, "-profile:v", self.prores.profile(), "-alpha_bits", if alpha { "16" } else { "0" }]);
            }
            // どのフレームも 1 枚で読める (-g 1)。CRC で、壊れた所が分かる
            Kind::Ffv1 if gpu => a.extend(["-c:v", "ffv1_vulkan", "-g", "1", "-slicecrc", "1"]),
            Kind::Ffv1 => a.extend(["-c:v", "ffv1", "-level", "3", "-coder", "range_tab", "-context", "1", "-g", "1", "-slices", "24", "-slicecrc", "1"]),
        }
        a.into_iter().map(String::from).collect()
    }
}

/// 本体のメモリの絵を、GPU (Vulkan) のエンコーダーへ渡す引数
const UPLOAD: [&str; 6] = ["-init_hw_device", "vulkan=vk", "-filter_hw_device", "vk", "-vf", "hwupload"];
/// GPU のエンコーダーと、同じ形式を CPU で作るもの
const PAIRS: [(&str, &str); 2] = [("prores_ks_vulkan", "prores_ks"), ("ffv1_vulkan", "ffv1")];

fn encoder(args: &[String]) -> Option<&str> {
    args.windows(2).rev().find(|w| w[0] == "-c:v").map(|w| w[1].as_str())
}

/// 引数 `args` の映像の形式で決まっている、色差とビット深度（ProRes）。種類 (`-profile`) を書いていなければ、ffmpeg が渡した絵に
/// 合わせて種類を選ぶので、決まらない
pub fn fixed_colors(args: &[String]) -> Option<(Chroma, BitDepth)> {
    encoder(args).filter(|e| e.starts_with("prores"))?;
    let c = match args.windows(2).find(|w| w[0].starts_with("-profile")).map(|w| w[1].as_str())? {
        "4" | "5" | "4444" | "4444xq" => Chroma::Yuv444,
        "0" | "1" | "2" | "3" | "proxy" | "lt" | "standard" | "hq" => Chroma::Yuv422,
        _ => return None,
    };
    Some((c, BitDepth::Ten))
}

/// GPU のエンコーダーの引数を、同じ形式の CPU のものに直す
fn to_cpu(args: &[String]) -> Vec<String> {
    let mut a: Vec<String> = args.to_vec();
    if let Some(i) = a.windows(UPLOAD.len()).position(|w| w.iter().zip(UPLOAD).all(|(x, y)| x == y)) {
        a.drain(i..i + UPLOAD.len());
    }
    let Some(i) = a.windows(2).position(|w| w[0] == "-c:v") else { return a };
    let Some((_, cpu)) = PAIRS.iter().find(|p| p.0 == a[i + 1]) else { return a };
    if *cpu == "ffv1" {
        let sound = a[i..].iter().position(|x| x == "-c:a" || x == "-an").map_or(a.len(), |n| i + n);
        a.splice(i..sound, Master { kind: Kind::Ffv1, place: Place::Cpu, ..Default::default() }.video_args(false));
    } else {
        a[i + 1] = (*cpu).into();
    }
    a
}

/// 引数 `args` の映像が、`fit` で直すことのあるもの（GPU で作る ProRes・FFV1 と、CPU で作る FFV1）か
pub fn needs_fit(args: &[String]) -> bool {
    encoder(args).is_some_and(|e| e == "ffv1" || PAIRS.iter().any(|p| p.0 == e))
}

/// 引数 `args` を、大きさ `size`・形式 `pix_fmt` の絵を作れるものに直す（知らせることがあれば、その説明も）
///
/// - GPU で作れなければ CPU に（GPU の FFV1 が作れるのは、4:2:0 では縦横とも 128 の倍数の大きさだけ、など。1 枚作ってみて決める）
/// - CPU の FFV1 は、大きさに合った数に区切る
pub fn fit(ffmpeg: &std::path::Path, args: &[String], size: (u32, u32), pix_fmt: &str) -> (Vec<String>, Option<String>) {
    let (mut a, note) = usable(ffmpeg, args, size, pix_fmt);
    if encoder(&a) == Some("ffv1") {
        let n = slices(size).to_string();
        match a.iter().position(|x| x == "-slices") {
            // 自分で書いた数は、そのまま使う
            Some(i) if a.get(i + 1).is_some_and(|v| v == "24") => a[i + 1] = n,
            // 任せると、16K では読めないファイルになる
            None if n != "24" => {
                if let Some(i) = a.windows(2).position(|w| w[0] == "-c:v") {
                    a.splice(i + 2..i + 2, ["-slices".to_string(), n]);
                }
            }
            _ => {}
        }
    }
    (a, note)
}

/// FFV1 (CPU) を区切って同時に作る数（横 x 縦は 6x4・8x6・12x8）。1 つの区切りの画素の数には上限がある（ffmpeg の ffv1enc:
/// 画素 x (ビット深度 + 1) x 面の数が 8 << 24 まで。10 ビットの透過つきまで収まるように決める）
fn slices(size: (u32, u32)) -> u32 {
    let all = size.0 as u64 * size.1 as u64 * 11 * 4;
    [24, 48].into_iter().find(|n| all / *n as u64 <= 8 << 24).unwrap_or(96)
}

/// 1 枚作ってみる ffmpeg に使わせる、メモリの上限（バイト）。
///
/// 新しいドライバーの Intel の GPU では、ProRes のシェーダーの準備が終わらず、絵の大きさに関係なく、ふくらみ続ける
/// （UHD 770、ドライバー 32.0.101.7095。2 秒で 4 GB、8 分で 235 GB になり、PC 全体が固まりかけた。FFV1 では起きない）。
/// ffmpeg は 0 番の GPU を使うので、NVIDIA などの GPU もある PC でも、画面を Intel の GPU で出していれば起きる。
/// ふつうに使う量は、RTX 5090 の ProRes で、1920x1080 が 1.4 GB、4K が 2.4 GB、8K が 5〜7 GB、16K が 8〜12 GB（4:2:2 10 ビット〜透過つきの 4:4:4 12 ビット）。FFV1 は 16K で 4 GB
fn trial_memory(size: (u32, u32)) -> u64 {
    (4 << 30) + size.0 as u64 * size.1 as u64 * 200
}

fn usable(ffmpeg: &std::path::Path, args: &[String], size: (u32, u32), pix_fmt: &str) -> (Vec<String>, Option<String>) {
    /// 1 枚作ってみるのを待つ長さ（はじめはシェーダーの準備に、遅い PC で数秒かかる）
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);
    /// 作れなかったことは、しばらくで忘れる（GPU のメモリが、そのときだけ足りなかったのかもしれない）
    const FORGET: std::time::Duration = std::time::Duration::from_secs(300);
    static SEEN: std::sync::Mutex<Vec<(String, bool, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    let Some(e) = encoder(args).filter(|e| PAIRS.iter().any(|p| p.0 == *e)) else { return (args.to_vec(), None) };
    let works = |size: (u32, u32)| {
        let picture = format!("color=gray:s={}x{}:r=5:d=0.2,format={pix_fmt}", size.0, size.1);
        let key = format!("{e} {picture} {}", ffmpeg.display());
        let known = SEEN.lock().unwrap().iter().rev().find(|s| s.0 == key && (s.1 || s.2.elapsed() < FORGET)).map(|s| s.1);
        known.unwrap_or_else(|| {
            let mut c = std::process::Command::new(ffmpeg);
            crate::vapoursynth::no_window(&mut c).args(["-v", "error", "-f", "lavfi", "-i", &picture]).args(UPLOAD).args(["-c:v", e, "-f", "null", "-"]);
            let r = crate::child::succeeds_within(&mut c, trial_memory(size), PATIENCE);
            let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
            match &r {
                Err(why) => eprintln!("{e} で {}x{} ({pix_fmt}) を 1 枚作ってみて、作れなかった: {why}", size.0, size.1),
                // 上限までの余裕は、GPU の会社で違うかもしれない（確かめ用）
                Ok(used) if std::env::var_os("LEMONTEAVIDEO_PROFILE").is_some() => eprintln!("{e} で {}x{} ({pix_fmt}) を 1 枚作ってみて、作れた。メモリ {:.1} GB (上限 {:.1} GB)", size.0, size.1, gb(*used), gb(trial_memory(size))),
                Ok(_) => {}
            }
            SEEN.lock().unwrap().push((key, r.is_ok(), std::time::Instant::now()));
            r.is_ok()
        })
    };
    // 大きな ProRes は、先に小さな絵で。そこで駄目なドライバーなら、大きな絵の上限（8K なら 10 GB ほど）までふくらませずに済む。
    // 1920x1080 くらいまでは上限がほとんど同じなので、しない（1 回に 0.6 秒ほどかかる）
    let big = e.starts_with("prores") && size.0 as u64 * size.1 as u64 > 1920 * 1200;
    if (!big || works((512, 256))) && works(size) { (args.to_vec(), None) } else { (to_cpu(args), Some(tf!("GPU のエンコーダー ({e}) では作れなかったので、CPU で作りました"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 名前と種類が行き来でき、はじめは H.265 (MOV)。FFV1 だけ MKV
    #[test]
    fn names_and_containers() {
        assert_eq!((Master::default().id(), Master::default().extension()), ("hevc", "mov"));
        for (id, kind, _) in Master::IDS {
            let m = Master::by_id(id).unwrap();
            assert_eq!((m.id(), m.kind, m.extension()), (id, kind, if id == "ffv1" { "mkv" } else { "mov" }));
        }
        assert_eq!(Master::by_id("ProRes").unwrap().prores, Prores::Hq);
        assert!(Master::by_id("h264").unwrap_err().contains("prores-4444xq"));
    }

    /// 映像の引数だけを替え、音声はそのまま。GPU の引数は、同じ種類の CPU のものに直せる
    #[test]
    fn arguments_keep_the_sound() {
        let base = crate::presets::build(crate::presets::find("master").unwrap(), None, Some("pcm_s24le"));
        assert_eq!(Master::default().apply(&base, false), base);
        for id in ["prores-lt", "prores-4444xq", "ffv1"] {
            let (gpu, alpha) = (Master::by_id(id).unwrap(), id != "prores-lt");
            let cpu = Master { place: Place::Cpu, ..gpu };
            let (a, b) = (gpu.apply(&base, alpha), cpu.apply(&base, alpha));
            assert!(a.ends_with(&["-c:a".into(), "pcm_s24le".into()]) && !a.contains(&"hevc_nvenc".to_string()), "{a:?}");
            assert_eq!(to_cpu(&a), b, "{id}");
            assert_eq!(fixed_colors(&a), gpu.pixels());
        }
        assert_eq!(fixed_colors(&base), None);
        // 自分で書いた引数で、種類を決めていないとき (ffmpeg に任せる)
        assert_eq!(fixed_colors(&crate::presets::split_args("-c:v prores_ks -c:a pcm_s16le")), None);
    }

    /// FFV1 は、大きさに合った数に区切る。自分で書いた数は変えない
    #[test]
    fn ffv1_slices_follow_the_size() {
        let of = |a: &str, size| fit(std::path::Path::new("ffmpeg"), &crate::presets::split_args(a), size, "yuv422p10le").0.join(" ");
        for (size, n) in [((640, 360), 24), ((7680, 4320), 24), ((12288, 6912), 48), ((15360, 8640), 48), ((16384, 16000), 96)] {
            assert_eq!(slices(size), n, "{size:?}");
            assert_eq!(of("-c:v ffv1 -slices 24 -an", size), format!("-c:v ffv1 -slices {n} -an"));
        }
        assert_eq!(of("-c:v ffv1 -slices 12 -an", (15360, 8640)), "-c:v ffv1 -slices 12 -an");
        assert_eq!((of("-c:v ffv1 -an", (7680, 4320)), of("-c:v ffv1 -an", (15360, 8640))), ("-c:v ffv1 -an".into(), "-c:v ffv1 -slices 48 -an".into()));
        assert!(needs_fit(&crate::presets::split_args("-c:v ffv1")) && !needs_fit(&crate::presets::split_args("-c:v prores_ks")));
    }

    /// 透過を中に持てるのは 4444 と FFV1 だけ。ほかはアルファマット。ビットレートの目安は大きさとコマの数に比例する
    #[test]
    fn alpha_and_estimates() {
        let of = |id| Master::by_id(id).unwrap();
        assert!(["prores-4444", "prores-4444xq", "ffv1"].iter().all(|i| of(i).alphas().contains(&Alpha::Inside)));
        assert!(["hevc", "prores-hq", "prores-proxy"].iter().all(|i| of(i).alphas() == [Alpha::Black, Alpha::Matte, Alpha::MatteOnBlack]));
        // 選べる書き出し方は、引数から見ても書き出せるもの
        let base = crate::presets::build(crate::presets::find("master").unwrap(), None, None);
        for m in Master::IDS.map(|i| of(i.0)) {
            for a in Alpha::ALL {
                assert_eq!(Alpha::by_id(a.id()), Ok(a));
                let args = m.apply(&base, a == Alpha::Inside);
                if m.alphas().contains(&a) || a != Alpha::Inside {
                    assert_eq!(refuse_alpha(&args, a), None, "{} {a:?}", m.id());
                } else {
                    assert!(refuse_alpha(&args, a).is_some(), "{} {a:?}", m.id());
                }
            }
        }
        assert!(refuse_alpha(&crate::presets::split_args("-vn -c:a pcm_s16le"), Alpha::MatteOnBlack).is_some() && Alpha::by_id("x").is_err());
        assert_eq!([Alpha::Black, Alpha::Inside, Alpha::MatteOnBlack, Alpha::Matte].map(|a| fill_note(a).and_then(fill_of)), [None, None, Some(AlphaMode::Premultiplied), Some(AlphaMode::Straight)]);
        assert_eq!((with_alpha("yuv444p10le").as_str(), with_alpha("yuv420p").as_str()), ("yuva444p10le", "yuva420p"));
        assert_eq!((Prores::Hq.estimate((1920, 1080), 30.0), Prores::Hq.estimate((7680, 4320), 60.0)), (220.0, 7040.0));
    }
}

//! エンコードプリセット（docs/PLAN.md のコマンドがベース。いずれも音楽用途の音質重視）と、この PC で使えるエンコーダーの選び方。
//! 動画編集の書き出し（render の `presets`）と「変換」で使う。

use crate::codecs::Codec;
use crate::formats::Combo;
use lemonteavideo_core::edition;

pub struct Preset {
    pub id: &'static str,
    pub description: &'static str,
    pub extension: &'static str,
    pub args: &'static [&'static str],
    /// `-split_encode_mode` を受け付けるか（hevc_nvenc / av1_nvenc）
    pub split_encode: bool,
    /// 解像度を指定しないときの大きさ（None ならタイムラインの大きさ）
    pub default_size: Option<(u32, u32)>,
    /// 書き出せるいちばん大きい枠（16:9 の横長。None は上限なし）。legacy は、古い機器でも再生できるように 2K まで
    pub max_size: Option<(u32, u32)>,
    /// コンテナと映像と音声の組み合わせを選べるもの (web・legacy) の、今の組み合わせ (`variant`)
    pub combo: Option<Combo>,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "master",
        #[cfg(ltv_legacy)]
        description: nt!("マスター品質 (H.264・H.265・ProRes・FFV1 と、圧縮しない音声)。動画サイトへの投稿用やローカル保存用"),
        #[cfg(not(ltv_legacy))]
        description: nt!("マスター品質 (H.265/HEVC・ProRes・FFV1 と、圧縮しない音声)。動画サイトへの投稿用やローカル保存用"),
        extension: "mov",
        #[cfg(ltv_legacy)]
        args: &["-c:v", "h264_nvenc", "-profile:v", "high", "-rc", "constqp", "-qp", "14", "-bf", "2", "-c:a", "pcm_s16le"],
        #[cfg(not(ltv_legacy))]
        args: &[
            // 基本の設定 (docs/PLAN.md)。固定 QP (constqp) の画質は -qp で決める (-cq は VBR の目標の画質で、constqp では効かない)
            "-c:v", "hevc_nvenc", "-preset", "p7", "-tune", "hq", "-rc", "constqp", "-qp", "14", "-multipass", "fullres", "-rc-lookahead", "29",
            "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "pcm_s16le",
        ],
        split_encode: true,
        default_size: None,
        max_size: None,
        combo: None,
    },
    Preset {
        id: "legacy",
        description: LEGACY_DESC,
        extension: "mp4",
        args: &[
            // 基本の設定から。配る形式なので大きさを抑える VBR (画質の目標 -cq)
            "-c:v", "h264_nvenc", "-profile:v", "high", "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", "21", "-b:v", "0", "-multipass", "fullres",
            "-rc-lookahead", "29", "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "aac", "-b:a", "320k", "-aac_coder", "twoloop",
            "-movflags", "+faststart",
        ],
        split_encode: false,
        default_size: Some((1920, 1080)),
        max_size: Some((1920, 1080)),
        combo: Some(Combo::Mp4),
    },
    Preset {
        id: "web",
        description: WEB_DESC,
        extension: "webm",
        args: &[
            // 基本の設定から。ビットレートを節約する用途なので VBR (画質の目標 -cq。固定 QP だと 3 倍ほど大きくなる)
            "-c:v", "av1_nvenc", "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", "35", "-b:v", "0", "-multipass", "fullres", "-rc-lookahead", "29",
            "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "libopus", "-b:a", "192k",
        ],
        split_encode: true,
        default_size: None,
        max_size: None,
        combo: Some(Combo::Webm),
    },
    Preset {
        id: "draft",
        #[cfg(ltv_legacy)]
        description: nt!("確認用の下書き (H.264 + AAC、240)"),
        #[cfg(not(ltv_legacy))]
        description: nt!("確認用の下書き (H.265/HEVC 高速 + AAC、720)"),
        extension: "mp4",
        // 基本の設定から。速さ優先 (p4・先読みや 2 パスなし)
        #[cfg(ltv_legacy)]
        args: &["-c:v", "h264_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "28", "-b:v", "0", "-bf", "2", "-c:a", "aac", "-b:a", "192k"],
        #[cfg(not(ltv_legacy))]
        args: &["-c:v", "hevc_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "28", "-b:v", "0", "-bf", "2", "-c:a", "aac", "-b:a", "192k"],
        split_encode: true,
        default_size: Some(if edition::LEGACY { (426, 240) } else { (1280, 720) }),
        max_size: None,
        combo: None,
    },
    Preset {
        id: "wav",
        description: nt!("WAV (音声のみ)。映像は書き出さない。4 GB を超えるときは RF64 で書く"),
        extension: "wav",
        // 映像なし (-vn)。音声の深度は書き出しの画面で選ぶ (master と同じ PCM の選択肢)
        args: &["-vn", "-c:a", "pcm_s16le"],
        split_encode: false,
        default_size: None,
        max_size: None,
        combo: None,
    },
];

const LEGACY_DESC: &str = nt!("古い機器向け。画質が落ちる可能性が高いです");

/// legacy の、MP4 のほかの形式 (`variant`)。設定は「変換」の「どこでも再生」と同じ (`codecs::CpuJob`・`formats::audio_args`)
static LEGACY_OLD: [Preset; 3] = [
    Preset {
        id: "legacy",
        description: LEGACY_DESC,
        extension: "webm",
        args: &["-c:v", "libvpx", "-crf", "8", "-b:v", "200M", "-deadline", "good", "-cpu-used", crate::codecs::VP8_SPEED, "-g", "250", "-c:a", "libvorbis", "-q:a", "9"],
        split_encode: false,
        default_size: Some((1920, 1080)),
        max_size: Some((1920, 1080)),
        combo: Some(Combo::Vp8),
    },
    Preset {
        id: "legacy",
        description: LEGACY_DESC,
        extension: "avi",
        args: &[
            "-c:v", "mpeg4", "-b:v", "4854k", "-maxrate", "4854k", "-bufsize", "3145k", "-qmin", "3", "-g", "250", "-mbd", "rd", "-trellis", "1",
            "-tag:v", "XVID", "-c:a", "libmp3lame", "-b:a", "320k",
        ],
        split_encode: false,
        default_size: Some((854, 480)),
        max_size: Some((854, 480)),
        combo: Some(Combo::Avi),
    },
    Preset {
        id: "legacy",
        description: LEGACY_DESC,
        extension: "mpg",
        args: &[
            "-c:v", "mpeg1video", "-b:v", "1856k", "-maxrate", "1856k", "-bufsize", "327680", "-qmin", "3", "-bf", "2", "-g", "15", "-mbd", "rd",
            "-trellis", "1", "-c:a", "mp2", "-b:a", "384k", "-f", "mpeg",
        ],
        split_encode: false,
        default_size: Some((426, 240)),
        max_size: Some((426, 240)),
        combo: Some(Combo::Mpg),
    },
];

const WEB_DESC: &str = nt!("Web サイト掲載用。画質を保って小さく");

/// web の VP9 (`variant`)。AV1 を GPU で作れない古い PC 向け。画質は、web の AV1 と同じ見た目になる値 (`Combo::quality`)。
/// 2 つ目は、CPU だけで作るもの (コマンドライン・MCP の `vp9-cpu`。画面では、エンコーダーの欄で選ぶ)
static WEB_VP9: [Preset; 2] = [
    Preset {
        id: "web",
        description: WEB_DESC,
        extension: "webm",
        args: &["-c:v", "vp9_qsv", "-preset", "veryslow", "-q:v", "51", "-qsv_params", "QPI=52:QPP=70:QPB=70", "-g", "250", "-c:a", "libopus", "-b:a", "192k"],
        split_encode: false,
        default_size: None,
        max_size: None,
        combo: Some(Combo::Vp9),
    },
    Preset {
        id: "web",
        description: WEB_DESC,
        extension: "webm",
        args: &[
            "-c:v", "libvpx-vp9", "-crf", "25", "-b:v", "0", "-deadline", "good", "-cpu-used", "4", "-row-mt", "1", "-tile-columns", "4", "-g", "250",
            "-c:a", "libopus", "-b:a", "192k",
        ],
        split_encode: false,
        default_size: None,
        max_size: None,
        combo: Some(Combo::Vp9),
    },
];

/// web の VP8 (`variant`)。CPU だけの古い PC 向け。画質は、web の VP9 と同じ見た目になる値 (`Combo::quality`)
static WEB_VP8: [Preset; 1] = [Preset {
    id: "web",
    description: WEB_DESC,
    extension: "webm",
    args: &[
        "-c:v", "libvpx", "-crf", "18", "-b:v", "200M", "-deadline", "good", "-cpu-used", crate::codecs::VP8_SPEED, "-g", "250", "-c:a", "libopus", "-b:a", "192k",
    ],
    split_encode: false,
    default_size: None,
    max_size: None,
    combo: Some(Combo::WebVp8),
}];

/// プリセット `p` の、はじめに選ぶ組み合わせ。CPU だけで作る版の web は、VP9 の 8 倍ほど速く作れる VP8
pub fn usual(p: &'static Preset) -> &'static Preset {
    if edition::LEGACY { variant(p, Combo::WebVp8) } else { p }
}

/// web の VP9 を CPU だけで作るものの名前 (`variant_by_name`)
const VP9_CPU: &str = "vp9-cpu";

/// プリセット `p` で選べる組み合わせ (web・legacy だけ。書き出しの画面の「種類」)
pub fn combos(p: &Preset) -> &'static [Combo] {
    match p.combo {
        Some(Combo::Webm | Combo::Vp9 | Combo::WebVp8) => &Combo::WEB,
        Some(_) => &Combo::LEGACY,
        None => &[],
    }
}

/// プリセット `p` の、組み合わせ `c` のもの (その組み合わせがないプリセットなら `p` のまま)
pub fn variant(p: &'static Preset, c: Combo) -> &'static Preset {
    if !combos(p).contains(&c) {
        return p;
    }
    PRESETS.iter().chain(&LEGACY_OLD).chain(&WEB_VP9).chain(&WEB_VP8).find(|x| x.id == p.id && x.combo == Some(c)).unwrap_or(p)
}

/// `variant` の、組み合わせを名前 (`vp8`・`mp4`・`avi`・`mpg`・`webm`・`vp9`・`vp9-cpu`) で選ぶもの (コマンドライン・MCP)
pub fn variant_by_name(p: &'static Preset, name: &str) -> Result<&'static Preset, String> {
    let all = combos(p);
    if all.contains(&Combo::Vp9) && name.eq_ignore_ascii_case(VP9_CPU) {
        return Ok(&WEB_VP9[1]);
    }
    match all.iter().find(|c| c.id().eq_ignore_ascii_case(name)) {
        Some(c) => Ok(variant(p, *c)),
        None if all.is_empty() => Err(format!("プリセット {} では、形式を選べません (legacy は vp8 / mp4 / avi / mpg、web は webm / vp9 / vp8 / vp9-cpu)", p.id)),
        None => {
            let cpu = all.contains(&Combo::Vp9).then_some(VP9_CPU);
            Err(format!("プリセット {} の形式は {} のどれかです: {name}", p.id, all.iter().map(|c| c.id()).chain(cpu).collect::<Vec<_>>().join(" / ")))
        }
    }
}

/// legacy の、MP4 のほかのもの (VP8・AVI・MPG) の組み合わせ。CPU だけで作る。AVI・MPG は、昔の機器に合わせて大きさ・コマの数が決まっている
pub fn old_combo(p: &Preset) -> Option<Combo> {
    p.combo.filter(|c| *c != Combo::Mp4 && Combo::LEGACY.contains(c))
}

/// CPU だけで作り、引数はプリセットのままのもの (legacy の MP4 のほかと、web の VP8)
pub fn cpu_only(p: &Preset) -> bool {
    old_combo(p).is_some() || p.combo == Some(Combo::WebVp8)
}

/// MOV / MP4 の H.265 に `hvc1` の印を付ける（ffmpeg の既定の `hev1` は、iPhone・Mac の標準の再生ソフトが開かない）。
/// 印の指定がもうあれば変えない
pub fn tag_hevc(args: &mut Vec<String>, output: &std::path::Path) {
    let mp4 = crate::container::output_format(output, args).is_some_and(|f| matches!(f.as_str(), "mov" | "mp4" | "ipod" | "3gp" | "3g2"));
    let hevc = args.windows(2).any(|w| w[0] == "-c:v" && (w[1].contains("hevc") || w[1].contains("265") || w[1].contains("kvazaar")));
    let tagged = args.iter().any(|a| matches!(a.as_str(), "-vtag" | "-tag") || a.starts_with("-tag:v"));
    if mp4 && hevc && !tagged {
        args.extend(["-tag:v", "hvc1"].map(String::from));
    }
}

/// 音声だけのプリセットか (映像を書き出さない。`-vn`)
pub fn is_audio_only(p: &Preset) -> bool {
    p.args.contains(&"-vn")
}

/// 引数が音声だけの書き出しか (`-vn` があり、映像のエンコーダーの指定がない)
pub fn args_audio_only(args: &[String]) -> bool {
    args.iter().any(|a| a == "-vn") && !args.iter().any(|a| a == "-c:v" || a == "-vcodec" || a == "-codec:v")
}

/// 引数が音声なしの書き出しか (`-an`。音声だけの書き出しの引数は除く)
pub fn args_no_audio(args: &[String]) -> bool {
    args.iter().any(|a| a == "-an") && !args_audio_only(args)
}

/// 書き出しの引数を音声なしにする (書き出しの画面の「音声なし」): 音声のエンコーダーとその設定を外して `-an` を付ける。
/// `-an` は音声のエンコーダーのあった所に入れる (`ensure_encoder` は `-c:a` か `-an` から後ろを、映像のエンコーダーの設定ではないものとして残す)。
/// 音声だけの書き出しの引数は変えない
pub fn drop_audio(args: &mut Vec<String>) {
    if args_audio_only(args) {
        return;
    }
    let mut at = args.iter().position(|a| a == "-an");
    let mut i = 0;
    while i < args.len() {
        let key = args[i].strip_prefix('-').unwrap_or("");
        let codec = matches!(key, "c:a" | "acodec" | "codec:a");
        // 値を取る音声の設定 (`-b:a`・`-filter:a` のように音声を指すものと、音声だけのもの)
        let audio = codec
            || matches!(key, "ar" | "ac" | "af" | "ab" | "aq" | "sample_fmt" | "channel_layout" | "ch_layout")
            || key.split_once(':').is_some_and(|(k, sp)| k != "map" && (sp == "a" || sp.starts_with("a:")))
            || crate::coreaudio_aac::is_aac_at_option(&args[i])
            || key == "aac_coder";
        if audio && i + 1 < args.len() {
            if codec && at.is_none() {
                at = Some(i);
            }
            args.drain(i..i + 2);
            at = at.map(|p| if p > i { p - 2 } else { p });
        } else {
            i += 1;
        }
    }
    args.retain(|a| a != "-an");
    let at = at.unwrap_or(args.len()).min(args.len());
    args.insert(at, "-an".to_string());
}

/// WAV の大きさの上限 (RIFF の長さは 32 ビット)。これを超えるときは RF64 で書く
pub const WAV_RIFF_LIMIT: u64 = u32::MAX as u64;

/// WAV のデータの大きさ (バイト) の見積もりから、FFmpeg の wav の `-rf64` の値を決める。
/// 上限 `limit` を超える見込みなら `always` (はじめから RF64)、それ以下なら `auto` (見積もりが外れて超えたときだけ、書き終えたところで RF64 にする)
pub fn wav_rf64_mode(data_bytes: u64, limit: u64) -> &'static str {
    // 見出し (RIFF・fmt・data・ds64 の場所の JUNK など) の分の余裕
    if data_bytes.saturating_add(1024) > limit { "always" } else { "auto" }
}

/// 音声のエンコーダーの名前から、PCM の 1 サンプルのバイト数 (PCM でなければ None)
pub fn pcm_bytes(codec: &str) -> Option<u64> {
    let c = codec.strip_prefix("pcm_")?;
    let bits: u64 = c.trim_start_matches(|ch: char| ch.is_ascii_alphabetic()).trim_end_matches(|ch: char| ch.is_ascii_alphabetic()).parse().ok()?;
    Some(bits / 8)
}

/// 書き出しの大きさの呼び名の枠（`class`: 720 なら 1280x720 など、16:9 の横長）を、タイムライン（`seq`）の縦横比に合わせた大きさにする。
/// 縦長のタイムラインでは枠を縦にし（720 なら 720x1280）、枠に収まるタイムラインの縦横比の大きさ（偶数）にする。
/// 16:9 の枠のまま書き出すと、縦長・4:3 などのタイムラインでは素材と文字・位置の大きさの基準がずれていた
pub fn fit_to_timeline(class: (u32, u32), seq: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = (seq.0.max(1) as f64, seq.1.max(1) as f64);
    let (bw, bh) = if seq.1 > seq.0 { (class.0.min(class.1), class.0.max(class.1)) } else { (class.0.max(class.1), class.0.min(class.1)) };
    let k = (bw as f64 / sw).min(bh as f64 / sh);
    let even = |v: f64| (((v + 1e-6).round() as u32) / 2 * 2).max(2);
    (even(sw * k), even(sh * k))
}

/// 書き出す大きさ (`size`) がタイムライン (`seq`) より大きいか (幅か高さのどちらかが大きい)。
/// 大きくして書き出すことはしない (書き出しの画面では選べない。コマンドライン版・MCP では断る)
pub fn larger_than_timeline(size: (u32, u32), seq: (u32, u32)) -> bool {
    size.0 > seq.0 || size.1 > seq.1
}

/// 指定した大きさがタイムラインより大きければ断る理由。指定がない (プリセットの既定の) ときは、大きければタイムラインの大きさにする
pub fn limit_to_timeline(size: Option<(u32, u32)>, seq: (u32, u32), explicit: bool) -> Result<Option<(u32, u32)>, String> {
    match size {
        Some(s) if larger_than_timeline(s, seq) => {
            if explicit {
                Err(tf!("解像度 {}x{} はタイムライン ({}x{}) より大きいので書き出せません。timeline か、タイムライン以下の解像度を指定してください", s.0, s.1, seq.0, seq.1))
            } else {
                Ok(None)
            }
        }
        s => Ok(s),
    }
}

/// コマンドライン・MCP の、書き出す大きさの指定を読む。呼び名 (4k・720 など) とプリセットの既定は、その枠にタイムライン (`seq`) の縦横比で
/// 収めた大きさ (`fit_to_timeline`。縦長のタイムラインなら縦の枠)。WxH で指定した大きさはそのまま (縦横比が違えば帯を付けて収める)。
/// None はタイムラインの大きさ。`p` が None のとき (エンコーダーを自分で指定したとき) は、プリセットの既定も上限も使わない
pub fn parse_size(p: Option<&Preset>, text: Option<&str>, seq: (u32, u32)) -> Result<Option<(u32, u32)>, String> {
    let mut named = None;
    let mut class = |c: (u32, u32)| {
        named = Some(c);
        Some(fit_to_timeline(c, seq))
    };
    let size = match text.map(str::to_ascii_lowercase).as_deref() {
        None => p.and_then(|p| p.default_size).and_then(&mut class),
        Some("timeline") => None,
        Some("240" | "240p") => class((426, 240)),
        Some("360" | "360p") => class((640, 360)),
        Some("480" | "480p" | "sd") => class((854, 480)),
        Some("720" | "720p" | "hd") => class((1280, 720)),
        Some("fhd" | "1080p" | "2k") => class((1920, 1080)),
        Some("2.5k" | "qhd" | "1440p") => class((2560, 1440)),
        Some("4k" | "uhd" | "2160p") => class((3840, 2160)),
        Some("8k" | "4320p") => class((7680, 4320)),
        Some(x) => {
            let wh = x.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            Some(wh.ok_or("解像度は 8k / 4k / 2.5k / fhd / 720 / 480 / 360 / 240 / timeline か、3840x2160 の形で指定してください")?)
        }
    };
    // タイムラインより大きい解像度は断る (プリセットの既定ならタイムラインの大きさにする)
    let size = limit_to_timeline(size, seq, text.is_some())?;
    // プリセットの上限 (legacy は 2K、AVI は 480、MPG は 240)
    let Some(p) = p else { return Ok(size) };
    if let Some(e) = max_error(p, size.unwrap_or(seq)) {
        return Err(e);
    }
    // 昔の機器で再生できる大きさ (16 の倍数など) に
    Ok(match (old_combo(p), named, size) {
        (None, ..) => size,
        (Some(o), None, Some(s)) => Some(o.size(Some((s.0.max(s.1), s.0.min(s.1))), s)),
        (Some(o), c, _) => Some(o.size(c, seq)),
    })
}

/// 大きさ `size` が、プリセット `p` の上限を超えるか（縦長なら枠も縦）
pub fn over_max(p: &Preset, size: (u32, u32)) -> bool {
    p.max_size.is_some_and(|m| crate::sites::fit_size(m, size.0, size.1).1)
}

/// `over_max` なら、断る理由（コマンドライン版・MCP。画面では選べない）
pub fn max_error(p: &Preset, size: (u32, u32)) -> Option<String> {
    let (w, h) = p.max_size.filter(|_| over_max(p, size))?;
    let name = old_combo(p).map_or_else(|| p.id.to_string(), |c| format!("{} ({})", p.id, c.id()));
    Some(format!("{name} は {w}x{h} までです (古い機器でも再生できるように。指定した大きさは {}x{})。大きさを指定しなければ、上限に合わせて縮めます。もっと大きく書き出すなら master か web を使ってください", size.0, size.1))
}

pub fn find(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// 映像のエンコーダーの種類。プリセットの映像の部分（`-c:a` より前）をこれに合わせて差し替える
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Backend {
    /// NVIDIA（計画書のコマンドそのまま）
    Nvenc,
    /// AMD（AMF）
    Amf,
    /// Intel（Quick Sync Video）
    Qsv,
    /// CPU（AV1 は SVT-AV1。H.264 / H.265 は x264 / x265 を含む ffmpeg の場合のみ）
    Cpu,
    /// CPU の libaom-av1（AV1 のプリセットだけ。非常に遅いが圧縮効率が高い）
    CpuAom,
}

impl Backend {
    pub const ALL: [Backend; 5] = [Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu, Backend::CpuAom];

    pub fn label(self) -> &'static str {
        match self {
            Backend::Nvenc => "NVIDIA (NVENC)",
            Backend::Amf => "AMD (AMF)",
            Backend::Qsv => "Intel (QSV)",
            Backend::Cpu | Backend::CpuAom => "CPU",
        }
    }
}

/// コーデックを作れるエンコーダーの種類（試す順）。VP9 を作れる GPU は Intel だけ、libaom-av1 は AV1 だけ
pub fn backends_for(codec: &str) -> &'static [Backend] {
    if !edition::GPU {
        // (SVT-AV1 は 64 ビットだけなので、AV1 は libaom で作る)
        return if codec == "av1" { &[Backend::CpuAom] } else { &[Backend::Cpu] };
    }
    match codec {
        "av1" => &Backend::ALL,
        "vp9" => &[Backend::Qsv, Backend::Cpu],
        _ => &[Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu],
    }
}

/// プリセット `p` で選べるエンコーダーの種類
pub fn backends(p: &Preset) -> Vec<Backend> {
    if is_audio_only(p) {
        // 映像のエンコーダーは使わない (どれを選んでいても同じ)
        return vec![Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu];
    }
    if cpu_only(p) {
        return vec![Backend::Cpu];
    }
    backends_for(codec_of(p)).to_vec()
}

/// 画面に出すエンコーダーの名前（「CPU (libaom-av1) (非常に遅い)」など）
pub fn backend_label(p: &Preset, b: Backend) -> String {
    let slow = if b == Backend::CpuAom { tr!(" (非常に遅い)") } else { "" };
    let spare = Some(codec_of(p)).filter(|c| b == Backend::Cpu && !cpu_only(p) && SPARE.lock().unwrap().contains(c)).and_then(spare_encoder);
    format!("{} ({}){slow}", b.label(), spare.unwrap_or_else(|| encoder_name(p, b)))
}

/// プリセットの映像のエンコーダー (NVENC)
fn video_of(p: &Preset) -> &'static str {
    p.args.iter().position(|a| *a == "-c:v").map(|i| p.args[i + 1]).unwrap_or("")
}

/// プリセットの映像コーデック
fn codec_of(p: &Preset) -> &'static str {
    let v = video_of(p);
    if v.starts_with("h264") {
        "h264"
    } else if v.starts_with("av1") {
        "av1"
    } else if v.contains("vp9") {
        "vp9"
    } else {
        "hevc"
    }
}

/// VP9 の、libvpx の画質の値 (CRF。0〜63) を、QSV の QP (0〜255) にする。同じ録画で、見た目 (VMAF) が同じになる値
/// (録画 3 本の 2K で、CRF 15・20・25 と QP 34・52・70 の差が、どれも 0.4 まで)
fn vp9_qp(crf: u32) -> u32 {
    (crf as f64 * 3.6 - 20.0).round().clamp(1.0, 255.0) as u32
}

/// VP9 の引数の画質 (CRF)。QSV のものは QP から戻す
fn vp9_crf<'a>(args: impl Iterator<Item = &'a str> + Clone) -> u32 {
    let of = |key: &str| args.clone().skip_while(|a| *a != key).nth(1);
    let qp = || of("-qsv_params")?.split(':').find_map(|x| x.strip_prefix("QPP="))?.parse::<f64>().ok();
    of("-crf").and_then(|v| v.parse().ok()).or_else(|| Some(((qp()? + 20.0) / 3.6).round() as u32)).unwrap_or(25)
}

/// QSV で作る VP9 の引数。`crf` は libvpx の目盛り。
/// - VP9 では、ほかの形式で使う画質の指定 (ICQ。`-global_quality`) が効かない: エラーも出ずに、どの値でも 0.5 Mbps ほどの、ひどい画質になる
/// - 固定 QP の `-q:v` は、ffmpeg が 51 までに切り詰めるので (VP9 の目盛りは 255 まで)、大きなファイルになる。そのため QP を QSV に直接渡す
///   (`-qsv_params`)。渡せない ffmpeg では、`-q:v 51` だけにする (`step_down`)
fn vp9_qsv_args(crf: u32) -> Vec<String> {
    let p = vp9_qp(crf);
    let i = (p * 3 / 4).max(1);
    ["-c:v", "vp9_qsv", "-preset", "veryslow", "-q:v", "51", "-qsv_params", &format!("QPI={i}:QPP={p}:QPB={p}"), "-g", "250"].map(String::from).to_vec()
}

/// QSV で作る VP9 に、色の情報 (行列と範囲) を書き足す。QSV は映像の中に書かない (不明になる) ので、入れ物 (WebM) に正しく書いてあっても、
/// 再生ソフトや ffmpeg が BT.601 と見なして、赤がピンクに寄ることがある。色は、引数の `-colorspace`・`-color_range` に合わせる (なければ BT.709)。
/// ほかのエンコーダーと、もう `-bsf` があるもの (入力の側のものは数えない) は変えない
pub fn tag_vp9(args: &mut Vec<String>) {
    let of = |keys: &[&str]| args.windows(2).rev().find(|w| keys.contains(&w[0].as_str())).map(|w| w[1].clone());
    let Some(at) = args.windows(2).position(|w| w[0] == "-c:v" && w[1] == "vp9_qsv") else { return };
    let output = args.iter().rposition(|a| a == "-i").unwrap_or(0);
    if args[output..].iter().any(|a| a.starts_with("-bsf")) {
        return;
    }
    let space = match of(&["-colorspace", "-colorspace:v"]).as_deref() {
        Some("bt2020nc" | "bt2020c" | "bt2020_ncl" | "bt2020_cl") => "bt2020",
        Some("smpte170m") => "smpte170",
        Some("bt470bg") => "bt601",
        Some("smpte240m") => "smpte240",
        _ => "bt709",
    };
    let range = if matches!(of(&["-color_range", "-color_range:v"]).as_deref(), Some("pc" | "jpeg" | "full" | "2")) { "pc" } else { "tv" };
    args.splice(at + 2..at + 2, ["-bsf:v".to_string(), format!("vp9_metadata=color_space={space}:color_range={range}")]);
}

/// プリセットの画質（NVENC の -cq の値。固定 QP のものは -qp の値、VP9 は CRF の値）
fn cq_of(p: &Preset) -> u32 {
    if codec_of(p) == "vp9" {
        return vp9_crf(p.args.iter().copied());
    }
    p.args.iter().position(|a| *a == "-cq" || *a == "-qp").and_then(|i| p.args[i + 1].parse().ok()).unwrap_or(23)
}

/// `backend` で使う映像エンコーダーの名前（この ffmpeg で使えるかは `available` で確かめる）
pub fn encoder_name(p: &Preset, backend: Backend) -> &'static str {
    if cpu_only(p) {
        return video_of(p);
    }
    encoder_name_for(codec_of(p), backend)
}

/// SVT-AV1 のない版 (64 ビットだけなので) では、CPU の AV1 をいつも libaom で作る
fn cpu_av1(codec: &str, backend: Backend) -> Backend {
    if edition::LEGACY && codec == "av1" && backend == Backend::Cpu { Backend::CpuAom } else { backend }
}

pub fn encoder_name_for(codec: &str, backend: Backend) -> &'static str {
    let backend = cpu_av1(codec, backend);
    match (codec, backend) {
        ("h264", Backend::Nvenc) => "h264_nvenc",
        ("hevc", Backend::Nvenc) => "hevc_nvenc",
        ("av1", Backend::Nvenc) => "av1_nvenc",
        ("h264", Backend::Amf) => "h264_amf",
        ("hevc", Backend::Amf) => "hevc_amf",
        ("av1", Backend::Amf) => "av1_amf",
        ("h264", Backend::Qsv) => "h264_qsv",
        ("hevc", Backend::Qsv) => "hevc_qsv",
        ("av1", Backend::Qsv) => "av1_qsv",
        ("vp9", Backend::Cpu | Backend::CpuAom) => "libvpx-vp9",
        ("vp9", _) => "vp9_qsv",
        ("h264", Backend::Cpu) => "libx264",
        ("hevc", Backend::Cpu) => "libx265",
        (_, Backend::CpuAom) => "libaom-av1",
        _ => "libsvtav1",
    }
}

/// NVENC 以外の映像の引数。画質は NVENC の -cq と同程度になるように合わせた目安
fn video_args(p: &Preset, backend: Backend) -> Vec<String> {
    video_args_for(codec_of(p), cq_of(p), backend)
}

/// コーデック（h264 / hevc / av1 / vp9）と NVENC の -cq 相当の画質（VP9 は CRF）から、そのエンコーダーの映像の引数を作る
pub fn video_args_for(codec: &str, cq: u32, backend: Backend) -> Vec<String> {
    let backend = cpu_av1(codec, backend);
    let enc = encoder_name_for(codec, backend);
    match enc {
        "vp9_qsv" => return vp9_qsv_args(cq),
        "libvpx-vp9" => return crate::codecs::vp9_args(cq, None),
        _ => {}
    }
    let av1 = codec == "av1";
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    match backend {
        // 基本の設定 (master。docs/PLAN.md) から。HEVC は master と同じ固定 QP (-qp)、H.264・AV1 は legacy・web と同じ VBR (-cq)
        Backend::Nvenc => {
            let q = cq.to_string();
            let mut v = s(&["-c:v", enc, "-preset", "p7", "-tune", "hq"]);
            let rc: &[&str] = if codec == "hevc" { &["-rc", "constqp", "-qp", &q] } else { &["-rc", "vbr", "-cq", &q, "-b:v", "0"] };
            v.extend(s(rc));
            v.extend(s(&["-multipass", "fullres", "-rc-lookahead", "29", "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2"]));
            v
        }
        // AMF: 画質の段階はいちばん上（受け付けない環境では quality に下げる。`step_down`）、固定 QP（AV1 は 0〜255 の目盛りなので 4 倍）
        Backend::Amf => {
            let q = (if av1 { (cq * 4).min(255) } else { cq }).to_string();
            let mut v = s(&["-c:v", enc, "-quality", "high_quality", "-rc", "cqp", "-qp_i", &q, "-qp_p", &q]);
            if !av1 {
                v.extend(s(&["-qp_b", &q]));
            }
            // H.264 は、何も言わないと Main になる（NVENC・QSV は High。同じ画質なら High の方が小さい）
            if codec == "h264" {
                v.extend(s(&["-profile:v", "high"]));
            }
            v
        }
        // QSV: ICQ（global_quality。どのコーデックも 1〜51 の目盛り）。AV1 の -cq は 0〜63 の目盛りなので 51 / 63 倍
        Backend::Qsv => {
            let q = (if av1 { (cq * 51 + 31) / 63 } else { cq }).clamp(1, 51).to_string();
            s(&["-c:v", enc, "-preset", "veryslow", "-global_quality", &q])
        }
        // x264 / x265 の CRF は NVENC の CQ より少し低めで同じくらいの画質
        Backend::Cpu => match codec {
            "h264" => s(&["-c:v", enc, "-preset", "slow", "-crf", &cq.saturating_sub(3).to_string()]),
            "hevc" => s(&["-c:v", enc, "-preset", "slow", "-crf", &cq.saturating_sub(2).to_string()]),
            _ => s(&["-c:v", enc, "-preset", "6", "-crf", &cq.to_string()]),
        },
        Backend::CpuAom => aom_args(cq),
    }
}

/// 映像の引数の画質を、NVENC の -cq の目盛りに直す（`video_args_for` の逆。差し替えた先のエンコーダーに、同じ画質を渡すため）。
/// 分からなければ 23
fn cq_from(args: &[String]) -> u32 {
    quality_of(args).unwrap_or(23)
}

/// `cq_from` の、画質で決めていないもの（ビットレートなど）は None
fn quality_of(args: &[String]) -> Option<u32> {
    let of = |k: &str| args.windows(2).rev().find(|w| w[0] == k).and_then(|w| w[1].parse::<f64>().ok()).filter(|q| *q >= 0.0);
    let enc = args.windows(2).find(|w| w[0] == "-c:v").map_or("", |w| w[1].as_str());
    let own = match enc {
        "av1_amf" => of("-qp_p").or_else(|| of("-qp_i")).map(|q| q / 4.0),
        "av1_qsv" => of("-global_quality").map(|q| q * 63.0 / 51.0),
        "libx264" => of("-crf").map(|q| q + 3.0),
        "libx265" => of("-crf").map(|q| q + 2.0),
        "libsvtav1" | "libaom-av1" => of("-crf"),
        e if e.ends_with("_amf") => of("-qp_p").or_else(|| of("-qp_i")),
        e if e.ends_with("_qsv") => of("-global_quality"),
        _ => None,
    };
    // AV1 の固定 QP は、NVENC・rav1e・Vulkan では 0〜255 の目盛り
    let qp = || of("-qp").map(|q| if matches!(enc, "av1_nvenc" | "librav1e" | "av1_vulkan") { q / 4.0 } else { q });
    // -cq 0 は「自動」 (はじめの値)。画質を決めたことにはならない
    own.or_else(|| of("-cq").filter(|q| *q > 0.0)).or_else(qp).map(|q| (q.round() as u32).min(if enc.contains("av1") { 63 } else { 51 }))
}

/// 映像の引数で、画質でなくビットレートを決めてあれば: (平均, 上限, バッファー)
fn rate_of(args: &[String]) -> Option<(String, Option<String>, Option<String>)> {
    let of = |k: &[&str]| args.windows(2).rev().find(|w| k.contains(&w[0].as_str())).map(|w| w[1].clone());
    let some = |v: &String| v.trim_start_matches(['0', '.']).starts_with(|c: char| c.is_ascii_digit());
    // libvpx・libaom の -crf などは、-b:v があっても画質で決める
    if quality_of(args).is_some() || of(&["-crf", "-global_quality", "-qsv_params", "-q:v", "-qscale:v"]).is_some() {
        return None;
    }
    let mean = of(&["-b:v", "-vb", "-b"]).filter(some)?;
    Some((mean, of(&["-maxrate", "-maxrate:v"]).filter(some), of(&["-bufsize", "-bufsize:v"]).filter(some)))
}

/// 画質で決めた引数に、上限のビットレートも書いてあれば: (上限, バッファー)
fn cap_of(args: &[String]) -> Option<(String, Option<String>)> {
    if rate_of(args).is_some() {
        return None;
    }
    let of = |k: &[&str]| args.windows(2).rev().find(|w| k.contains(&w[0].as_str())).map(|w| w[1].clone()).filter(|v| bits(v).is_some_and(|b| b > 0.0));
    // libaom・libvpx は、-crf と一緒に書いた -b:v が上限
    let soft = args.windows(2).any(|w| w[0] == "-c:v" && matches!(w[1].as_str(), "libaom-av1" | "libvpx-vp9"));
    let max = of(&["-maxrate", "-maxrate:v"]).or_else(|| of(&["-b:v", "-vb", "-b"]).filter(|_| soft))?;
    Some((max, of(&["-bufsize", "-bufsize:v"])))
}

/// ffmpeg のビットレートの書き方（"8M"・"800k"・"5000000"）→ ビット毎秒
fn bits(v: &str) -> Option<f64> {
    let n = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let k = match v[n..].chars().next().map(|c| c.to_ascii_lowercase()) {
        None => 1.0,
        Some('k') => 1e3,
        Some('m') => 1e6,
        Some('g') => 1e9,
        _ => return None,
    };
    v[..n].parse::<f64>().ok().map(|x| x * k)
}

/// 画質で決めた引数 `v` に、上限のビットレートを付ける。画質と上限を一緒に守れないものは、上限の少し下（その大きさの映像に十分なビットレートの
/// 2 倍まで）の、平均のビットレートで
fn with_cap(v: Vec<String>, (max, buf): &(String, Option<String>), (w, h): (u32, u32)) -> Vec<String> {
    let mut a = v;
    // 固定 QP では、上限が効かない
    if let Some(i) = a.windows(2).position(|x| x == ["-rc", "constqp"]).filter(|_| a[1].ends_with("_nvenc"))
        && let Some(q) = a.iter().position(|x| x == "-qp").and_then(|i| a.get(i + 1)).cloned()
    {
        a.splice(i..i + 4, ["-rc", "vbr", "-cq", &q, "-b:v", "0"].map(String::from));
    }
    match a[1].clone().as_str() {
        "libaom-av1" | "libvpx-vp9" => match a.iter().position(|x| x == "-b:v") {
            Some(i) => a[i + 1].clone_from(max),
            None => a.extend(["-b:v".to_string(), max.clone()]),
        },
        e if e.ends_with("_nvenc") || matches!(e, "libx264" | "libx265" | "libsvtav1") => {
            // SVT-AV1 は、100 Mbps までしか受け取らない
            let big = e == "libsvtav1" && bits(max).is_some_and(|b| b > 100e6);
            a.extend(["-maxrate".to_string(), if big { "100M".into() } else { max.clone() }]);
            a.extend(buf.iter().filter(|_| !big).flat_map(|b| ["-bufsize".to_string(), b.clone()]));
        }
        e => {
            let most = crate::sites::enough_bps(w, h, 60.0) as f64 * 2.0;
            let mean = format!("{}k", ((bits(max).unwrap_or(0.0) * 0.75).min(most) / 1000.0).round().max(1.0));
            a = rate_args(e, &(mean, Some(max.clone()), buf.clone()));
        }
    }
    a
}

/// 平均のビットレートで作る、映像の引数
fn rate_args(enc: &str, (mean, max, buf): &(String, Option<String>, Option<String>)) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let mut a = s(&["-c:v", enc]);
    a.extend(match enc {
        e if e.ends_with("_qsv") => s(&["-preset", "veryslow"]),
        e if e.ends_with("_amf") => s(&["-quality", "high_quality", "-rc", "vbr_peak"]),
        e if e.ends_with("_nvenc") => s(&["-preset", "p7", "-tune", "hq", "-rc", "vbr", "-multipass", "fullres"]),
        "libx264" | "libx265" => s(&["-preset", "slow"]),
        "libsvtav1" => s(&["-preset", "6"]),
        "libaom-av1" => s(&["-cpu-used", "6", "-row-mt", "1"]),
        "libvpx-vp9" => s(&["-deadline", "good", "-cpu-used", "2", "-row-mt", "1"]),
        _ => Vec::new(),
    });
    // SVT-AV1 は、100 Mbps までしか受け取らない
    let mean = if enc == "libsvtav1" && bits(mean).is_some_and(|b| b > 100e6) { "100M" } else { mean };
    a.extend(s(&["-b:v", mean]));
    // 上限を、画質で決めるときだけ受け取るもの・受け取らないものには渡さない
    if !matches!(enc, "libsvtav1" | "libaom-av1" | "libkvazaar") {
        for (k, v) in [("-maxrate", max), ("-bufsize", buf)] {
            a.extend(v.iter().flat_map(|v| s(&[k, v])));
        }
    }
    a
}

/// 映像の引数を、画質がほとんど変わらない範囲で速い設定にする（「変換」。書き出しは画質を優先した設定のまま）。
/// NVENC の p5・先読みだけは、p7・2 パスと大きさも SSIM もほぼ同じで 3 倍速い（8K の録画を 4K の H.265 に。236 と 235 MB、SSIM 0.991 どうし）
pub fn faster(args: &mut Vec<String>) {
    if let Some(i) = args.iter().position(|a| a == "-multipass") {
        args.drain(i..(i + 2).min(args.len()));
    }
    let enc = args.windows(2).find(|w| w[0] == "-c:v").map(|w| w[1].clone()).unwrap_or_default();
    for (key, from, to) in [("-preset", "p7", "p5"), ("-rc-lookahead", "29", "20"), ("-quality", "high_quality", "quality"), ("-preset", "veryslow", "medium"), ("-preset", "slow", "medium"), ("-preset", "6", "8")] {
        // SVT-AV1 の数字の段階だけは、ほかのエンコーダーと意味が違う
        if from == "6" && enc != "libsvtav1" {
            continue;
        }
        if let Some(i) = args.windows(2).position(|w| w[0] == key && w[1] == from) {
            args[i + 1] = to.into();
        }
    }
}

/// libaom-av1 の映像の引数（ユーザーの指定の例が基）。-crf と -b:v を両方指定すると「制約付きの画質一定」（CQ）で、
/// 画質は -crf で決め、ビットレートは -b:v を上限に抑える（-maxrate・-bufsize も同じ値）。
/// 例の -pass 2（1 パス目がないと失敗する）・-y（書き出し側で付ける）・-threads 8（libaom が決める）は付けない。
/// 2 パスは後で入れる（1 パス目にも合成を通す必要がある）
fn aom_args(cq: u32) -> Vec<String> {
    [
        "-c:v", "libaom-av1", "-crf", &cq.to_string(), "-b:v", "20M", "-maxrate", "20M", "-bufsize", "20M", "-cpu-used", "6",
        "-tile-columns", "2", "-row-mt", "1", "-auto-alt-ref", "1", "-lag-in-frames", "25", "-arnr-max-frames", "7", "-arnr-strength", "4",
        "-aom-params", "enable-tpl-model=1",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect()
}

/// GPU の名前から NVENC (エンコーダーの回路) の数。分割エンコードで分けられるのは、この数まで（最大 4）
/// (ffmpeg の split_encode_mode: 2 は NVENC が 2 つ以上、3 は 3 つ以上、4 は 4 つ以上のとき。足りなければドライバーが黙って減らすので、
/// 実際に符号化しても使えるかは分からない)。分割エンコードは Ada (RTX 40) 以降だけなので、それより前は 1 として扱う。
/// 知らない名前は None
pub fn nvenc_engines(gpu_name: &str) -> Option<u32> {
    let n = gpu_name.to_ascii_uppercase();
    // 詳しい名前を先に (「RTX 5070 TI」は「RTX 5070」より先)
    const TABLE: &[(&str, u32)] = &[
        ("RTX PRO 6000", 4),
        ("RTX 5090 LAPTOP", 2),
        ("RTX 5090", 3),
        ("RTX 5080 LAPTOP", 2),
        ("RTX 5080", 2),
        ("RTX 5070 TI", 2),
        ("RTX 5070", 1),
        ("RTX 5060", 1),
        ("RTX 5050", 1),
        ("RTX 6000 ADA", 3),
        ("RTX 5000 ADA", 2),
        ("RTX 4500 ADA", 2),
        ("RTX 4000 ADA", 1),
        ("L40", 3),
        ("RTX 4090", 2),
        ("RTX 4080", 2),
        ("RTX 4070 TI", 2),
        ("RTX 4070", 1),
        ("RTX 4060", 1),
        ("RTX 4050", 1),
        ("RTX 30", 1),
        ("RTX 20", 1),
        ("GTX", 1),
    ];
    TABLE.iter().find(|(k, _)| n.contains(k)).map(|(_, v)| *v)
}

/// この PC の NVIDIA の GPU の名前 (nvidia-smi で 1 枚目。なければ None)
pub fn nvidia_gpu_name() -> Option<String> {
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args(["--query-gpu=name", "--format=csv,noheader"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let o = cmd.output().ok().filter(|o| o.status.success())?;
    String::from_utf8_lossy(&o.stdout).lines().next().map(|l| l.trim().to_string()).filter(|l| !l.is_empty())
}

/// プリセットの引数を組み立てる。`split` は NVENC の分割エンコード数（2〜4、RTX 4070 Ti 以上）。
/// 動画サイト投稿など、ビットレート効率より速度を優先するとき用。
pub fn build(p: &Preset, split: Option<u32>, audio_codec: Option<&str>) -> Vec<String> {
    build_with(p, Backend::Nvenc, split, audio_codec, &[])
}

/// エンコーダーの種類・音声コーデック（`-c:a` の値）・音声の追加引数（`-b:a 128k` など）を指定して組み立てる
pub fn build_with(p: &Preset, backend: Backend, split: Option<u32>, audio_codec: Option<&str>, audio_extra: &[&str]) -> Vec<String> {
    let all: Vec<String> = p.args.iter().map(|s| s.to_string()).collect();
    let ca = all.iter().position(|x| x == "-c:a").unwrap_or(all.len());
    let (video, rest) = all.split_at(ca);
    let mut a: Vec<String> = if backend == Backend::Nvenc || is_audio_only(p) || cpu_only(p) { video.to_vec() } else { video_args(p, backend) };
    a.extend(rest.iter().cloned());
    if let Some(ac) = audio_codec {
        if let Some(i) = a.iter().position(|x| x == "-c:a") {
            a[i + 1] = ac.to_string();
        }
    }
    // `-aac_coder` は FFmpeg の AAC (aac) だけのオプション。CoreAudio AAC (aac_at) などには効かないので外す
    // （CoreAudio AAC は付けても付けなくても出力が同じになることを確かめた）
    if !a.windows(2).any(|w| w[0] == "-c:a" && w[1] == "aac") {
        if let Some(i) = a.iter().position(|x| x == "-aac_coder").filter(|i| i + 1 < a.len()) {
            a.drain(i..i + 2);
        }
    }
    // 音声の追加引数は同じ名前のものを置き換える
    for kv in audio_extra.chunks(2) {
        if let [k, v] = kv {
            match a.iter().position(|x| x == k) {
                Some(i) => a[i + 1] = v.to_string(),
                None => a.extend([k.to_string(), v.to_string()]),
            }
        }
    }
    // CoreAudio AAC の VBR はビットレートを使わない（品質の値 -q:a で決める）ので、プリセットの -b:a を外す
    if a.windows(2).any(|w| w[0] == "-aac_at_mode" && w[1] == "vbr") {
        if let Some(i) = a.iter().position(|x| x == "-b:a").filter(|i| i + 1 < a.len()) {
            a.drain(i..i + 2);
        }
    }
    if let (true, Some(n), Backend::Nvenc) = (p.split_encode, split, backend) {
        a.extend(["-split_encode_mode".to_string(), n.clamp(2, 4).to_string()]);
    }
    a
}

/// 64-bit float の PCM のコーデックか
pub fn is_f64_pcm(codec: &str) -> bool {
    matches!(codec, "pcm_f64le" | "pcm_f64be")
}

/// 64-bit float の PCM で書き出せるか: 音声の内部処理が 32-bit float のタイムラインでは出さない (32-bit の音を 64-bit に入れても細かくならない)。
/// 64-bit float のタイムラインと、ビットパーフェクト (素材が 64-bit float のときだけ、素材のまま) で選べる
pub fn f64_audio_ok(processing: lemonteavideo_core::AudioProcessing) -> bool {
    processing != lemonteavideo_core::AudioProcessing::Float32
}

/// 音声の選択肢のうち、このタイムラインの音声の内部処理で選べるもの（`f64_audio_ok`）
pub fn audio_options_for(p: &Preset, processing: lemonteavideo_core::AudioProcessing) -> Vec<(&'static str, &'static str, &'static [&'static str])> {
    audio_options(p).into_iter().filter(|o| f64_audio_ok(processing) || !is_f64_pcm(o.1)).collect()
}

/// 音声の選択肢: (表示名, -c:a の値, 追加引数)。最初が既定
pub fn audio_options(p: &Preset) -> Vec<(&'static str, &'static str, &'static [&'static str])> {
    let ca = p.args.iter().position(|a| *a == "-c:a").map(|i| p.args[i + 1]).unwrap_or("");
    match ca {
        "pcm_s16le" => vec![
            ("PCM 16-bit", "pcm_s16le", &[][..]),
            ("PCM 24-bit", "pcm_s24le", &[][..]),
            ("PCM 32-bit float", "pcm_f32le", &[][..]),
            ("PCM 64-bit float", "pcm_f64le", &[][..]),
        ],
        "libopus" => vec![("Opus 192kbps", "libopus", &["-b:a", "192k"][..]), (tr!("Opus 128kbps (サイズ優先)"), "libopus", &["-b:a", "128k"][..])],
        // CoreAudio AAC が使える PC ではそちらを優先（既定）。使えなければ FFmpeg の AAC (twoloop)
        "aac" if p.id == "legacy" => {
            let ff = ("FFmpeg AAC 320kbps (twoloop)", "aac", &["-b:a", "320k", "-aac_coder", "twoloop"][..]);
            // CoreAudio AAC のモード・ビットレート・品質は書き出しの画面で別に選ぶ（ここは既定の 320kbps 固定）
            if crate::coreaudio_aac::available() { vec![("CoreAudio AAC", "aac_at", &["-b:a", "320k"][..]), ff] } else { vec![ff] }
        }
        "aac" => vec![("AAC", "aac", &[][..])],
        "libmp3lame" => vec![("MP3 320kbps", "libmp3lame", &[][..])],
        "mp2" => vec![("MP2 384kbps", "mp2", &[][..])],
        "libvorbis" => vec![("Vorbis", "libvorbis", &[][..])],
        _ => vec![(ca, ca, &[][..])],
    }
}

/// AMF・QSV で使う GPU の指定（ffmpeg の引数の先頭に置く）。その会社の GPU が 2 つ以上あるか、最初のアダプターでないときだけ。
/// 何も指定しないと最初のアダプター（内蔵 GPU のことが多い）で符号化され、単体の GPU だけが対応する形式を「使えない」としていた。
/// 単体の GPU → 内蔵 GPU の順に、実際に 1 フレーム符号化できたものを使う。ffmpeg.exe とエンコーダーごとに 1 回だけ調べて覚える
pub fn device_args(ffmpeg: &std::path::Path, enc: &str) -> Vec<String> {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;
    static ADAPTERS: Mutex<Option<HashMap<PathBuf, Vec<crate::proxy::Adapter>>>> = Mutex::new(None);
    static FOUND: Mutex<Option<HashMap<(PathBuf, String), Vec<String>>>> = Mutex::new(None);
    let vendor = match enc.rsplit_once('_') {
        Some((_, "amf")) => 0x1002u16,
        Some((_, "qsv")) => 0x8086,
        _ => return Vec::new(),
    };
    let key = (ffmpeg.to_path_buf(), enc.to_string());
    if let Some(a) = FOUND.lock().unwrap().get_or_insert_default().get(&key) {
        return a.clone();
    }
    let adapters = ADAPTERS.lock().unwrap().get_or_insert_default().entry(ffmpeg.to_path_buf()).or_insert_with(|| crate::proxy::d3d11_adapters(ffmpeg)).clone();
    let found = adapter_order(&adapters, vendor).into_iter().map(|i| adapter_args(vendor, i)).find(|dev| one_frame_works(ffmpeg, dev, enc)).unwrap_or_default();
    FOUND.lock().unwrap().get_or_insert_default().insert(key, found.clone());
    found
}

/// `vendor` の GPU を試す順（アダプターの番号。単体の GPU が先）。1 つだけで、それが最初のアダプターなら空（指定しなくても使われる）
fn adapter_order(adapters: &[crate::proxy::Adapter], vendor: u16) -> Vec<u32> {
    let mut v: Vec<_> = adapters.iter().filter(|a| a.vendor == vendor).collect();
    if v.len() == 1 && v[0].index == 0 {
        return Vec::new();
    }
    v.sort_by_key(|a| a.integrated());
    v.into_iter().map(|a| a.index).collect()
}

/// アダプター `index` で符号化する指定（プロキシの作成と同じ。QSV は D3D11 の装置から作る）
fn adapter_args(vendor: u16, index: u32) -> Vec<String> {
    let mut a = vec!["-init_hw_device".to_string(), format!("d3d11va=dx:{index}")];
    if vendor == 0x8086 {
        a.extend(["-init_hw_device".to_string(), "qsv=qs@dx".to_string()]);
    }
    a
}

/// ffmpeg の引数 `args` のエンコーダーに合わせて、使う GPU の指定を先頭に足す（`device_args`。装置の指定が既にあればそのまま）
pub fn add_device_args(ffmpeg: &std::path::Path, args: &mut Vec<String>) {
    if args.iter().any(|a| a == "-init_hw_device") {
        return;
    }
    let Some(enc) = args.windows(2).find(|w| w[0] == "-c:v" || w[0] == "-vcodec" || w[0] == "-codec:v").map(|w| w[1].clone()) else { return };
    args.splice(0..0, device_args(ffmpeg, &enc));
}

/// `enc` で小さな映像を 1 フレーム符号化できるか（`dev` は GPU の指定）
fn one_frame_works(ffmpeg: &std::path::Path, dev: &[String], enc: &str) -> bool {
    let mut cmd = std::process::Command::new(ffmpeg);
    crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    cmd.args(dev)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=black:s=320x240:r=30:d=0.2", "-frames:v", "1", "-c:v", enc, "-f", "null", "-"])
        // 標準入力を渡さない（MCP では AI との通信のパイプなので、ffmpeg が要求の頭を読んでしまう）
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.status().is_ok_and(|s| s.success())
}

/// コーデック `codec` の、同梱の ffmpeg (LGPL 版) にも入っている CPU のエンコーダー（x264・x265 がないときの代わり。`ensure_encoder`）
fn spare_encoder(codec: &str) -> Option<&'static str> {
    match codec {
        "h264" => Some("libopenh264"),
        "hevc" => Some("libkvazaar"),
        _ => None,
    }
}

/// `available` で、x264・x265 の代わりに使うと分かったコーデック
static SPARE: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// この PC と ffmpeg で使えるエンコーダーの種類（実際に 1 フレームだけ符号化して確かめる。数秒かかる）。
/// CPU は、x264・x265 がなくても、代わりのエンコーダー (`spare_encoder`) で書き出せれば使えるとみなす
pub fn available(ffmpeg: &std::path::Path, p: &Preset) -> Vec<Backend> {
    if is_audio_only(p) {
        return backends(p);
    }
    backends(p)
        .into_iter()
        .filter(|b| {
            let enc = encoder_name(p, *b);
            if one_frame_works(ffmpeg, &device_args(ffmpeg, enc), enc) {
                return true;
            }
            let spare = Some(codec_of(p)).filter(|_| *b == Backend::Cpu && !cpu_only(p)).and_then(|c| Some((c, spare_encoder(c)?)));
            let Some((codec, _)) = spare.filter(|(_, e)| one_frame_works(ffmpeg, &[], e)) else { return false };
            let mut v = SPARE.lock().unwrap();
            if !v.contains(&codec) {
                v.push(codec);
            }
            true
        })
        .collect()
}

/// 試しに符号化した結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tried {
    Works,
    /// 頼んだ大きさ（`from`。自分で書いたフィルターなどがあれば、それを通したあと）では作れず、エラーも出さずに、`to` にする
    Resized { from: (u32, u32), to: (u32, u32) },
    Fails,
}

/// できた大きさも見るか。Radeon RX 7000 の AV1 は、幅が 64、高さが 16 の倍数でないと、画素を足した大きさになる（1920x1080 → 1920x1082）。
/// ffmpeg はそれを知らせず、入れ物には頼んだ大きさを書く。ほかの会社の GPU の AV1 も、同じように見ておく
fn size_can_change(args: &[String], w: u32, h: u32) -> bool {
    // 自分で書いたフィルターや大きさの先は、作ってみないと分からない
    let own = args.iter().any(|a| matches!(a.as_str(), "-vf" | "-filter:v" | "-s" | "-s:v"));
    (own || w % 64 != 0 || h % 16 != 0) && args.windows(2).any(|a| a[0] == "-c:v" && a[1].starts_with("av1_"))
}

/// `w` x `h` を頼んで、できた大きさが、エンコーダーが画素を足したものか（64 x 16 の倍数にする分より少ない）
fn padded((rw, rh): (u32, u32), w: u32, h: u32) -> bool {
    (rw, rh) != (w, h) && (w..w + 64).contains(&rw) && (h..h + 16).contains(&rh)
}

/// 映像のファイル（Matroska）の中身の、絵の大きさ。入れ物に書いてある大きさではなく、映像のデータから
fn coded_size(data: Vec<u8>) -> Option<(u32, u32)> {
    use ffmpeg_next as ff;
    crate::init();
    let io = ff::format::context::StreamIo::from_read_seek(std::io::Cursor::new(data)).ok()?;
    let ictx = ff::format::input_from_stream(io, Some("a.mkv"), None).ok()?;
    let p = ictx.streams().best(ff::media::Type::Video)?.parameters();
    // SAFETY: `p` が生きている間に読む
    let (w, h) = unsafe { ((*p.as_ptr()).width, (*p.as_ptr()).height) };
    (w > 0 && h > 0).then_some((w as u32, h as u32))
}

/// 映像のファイル（Matroska）の入れ物に書いてある、絵の大きさ（ffmpeg が、エンコーダーに頼んだ大きさ）
fn written_size(data: &[u8]) -> Option<(u32, u32)> {
    // PixelWidth (B0) と PixelHeight (BA) が、続けて書いてある
    let num = |at: usize, id: u8| -> Option<(u32, usize)> {
        let n = (*data.get(at + 1)? as usize).checked_sub(0x80).filter(|n| (1..=4).contains(n) && data[at] == id)?;
        let v = data.get(at + 2..at + 2 + n)?.iter().fold(0u32, |v, b| v << 8 | *b as u32);
        Some((v, at + 2 + n))
    };
    (0..data.len().min(1 << 16)).find_map(|i| {
        let (w, next) = num(i, 0xb0)?;
        let (h, _) = num(next, 0xba)?;
        (w > 0 && h > 0).then_some((w, h))
    })
}

/// 引数 `args`（`-c:v` から）の GPU の AV1 のエンコーダーが、`w` x `h` を頼むと違う大きさで作るなら: (頼んだ大きさ, できる大きさ)。
/// 選んだエンコーダーをそのまま使う「変換」のカスタムで、始める前に確かめる
pub fn wrong_size(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32) -> Option<((u32, u32), (u32, u32))> {
    if !size_can_change(args, w, h) {
        return None;
    }
    if let Tried::Resized { from, to } = try_encoder(ffmpeg, args, w, h, "yuv420p") { Some((from, to)) } else { None }
}

/// 映像のエンコーダーの引数 `args`（音声などを含んでよい）で、`w` x `h` の 2 フレームを実際に符号化できるか
/// （エンコーダーがない・その GPU がない・その大きさや 4:4:4 に対応しない・違う大きさになるなどを、書き出しの前に確かめる）
pub fn encoder_works(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> bool {
    try_encoder(ffmpeg, args, w, h, pix_fmt) == Tried::Works
}

fn try_encoder(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> Tried {
    // マルチパスの印は、書き出すときに 1 回目と 2 回目に分ける (ここでは 1 回で試す)
    // CoreAudio AAC だけの指定（-aac_at_mode など）は、aac_at のない ffmpeg では知らないオプションで失敗するので外す
    let mut args = crate::passes::strip(args);
    let mut i = 0;
    while i < args.len() {
        // 映像の入力側のオプション（HDR のマスタリングの情報。書き出しは映像の入力の前へ移す）も、ここでは出力側に置けないので外す
        let input_side = matches!(args[i].as_str(), "-mastering_display" | "-content_light");
        if (crate::coreaudio_aac::is_aac_at_option(&args[i]) || input_side) && i + 1 < args.len() {
            args.drain(i..i + 2);
        } else {
            i += 1;
        }
    }
    let args = &args[..];
    let mut dev = args.to_vec();
    add_device_args(ffmpeg, &mut dev);
    dev.truncate(dev.len() - args.len());
    // 符号化できれば、`to` の形にしたもの
    let run = |to: &str| {
        let mut cmd = std::process::Command::new(ffmpeg);
        crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
        cmd.args(&dev)
            .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &format!("color=c=black:s={w}x{h}:r=30"), "-frames:v", "2", "-pix_fmt", pix_fmt])
            .args(args)
            .args(["-an", "-f", to, "-"])
            // 標準入力を渡さない（MCP では AI との通信のパイプなので、ffmpeg が要求の頭を読んでしまう）
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.output().ok().filter(|o| o.status.success()).map(|o| o.stdout)
    };
    if size_can_change(args, w, h)
        && let Some(data) = run("matroska")
    {
        #[cfg(test)]
        let data = tests::lie(args, data);
        // 入れ物に書いた大きさ（頼んだもの）と、映像のデータの大きさを比べる
        let from = written_size(&data).unwrap_or((w, h));
        if let Some(to) = coded_size(data) {
            return if padded(to, from.0, from.1) { Tried::Resized { from, to } } else { Tried::Works };
        }
    }
    if run("null").is_some() { Tried::Works } else { Tried::Fails }
}

/// GPU が対応していないかもしれない所を、1 段だけ外した引数。もう外すものがなければ None
/// - AMF: 画質の段階を 1 つ下げる（high_quality → quality）。high_quality は新しい段階なので、古い ffmpeg は名前を知らず、
///   GPU やドライバーによっては断られることがある
/// - QSV の VP9: QP を直接渡すのをやめる（`-qsv_params` のない古い ffmpeg など。画質は高く、大きめになる。`vp9_qsv_args`）
/// - NVENC: いちばん上の段階（p7・p6）を p5 に（p7 は、新しい世代の NVENC 向け）
/// - NVENC の H.265: それでも駄目なら、B フレームと時間方向の適応量子化を外す（はじめの GTX 1650 など、前の世代の NVENC を積んだものは、
///   H.265 では対応していなくて、頼むと開けない。外さないと、GPU で作れるのに CPU の遅い作り方になる）
fn step_down(args: &[String]) -> Option<Vec<String>> {
    let mut a = args.to_vec();
    if let Some(i) = args.windows(2).position(|w| w[0] == "-quality" && w[1] == "high_quality") {
        a[i + 1] = "quality".into();
        return Some(a);
    }
    if let Some(i) = args.windows(2).position(|w| w[0] == "-qsv_params").filter(|_| args.iter().any(|x| x == "vp9_qsv")) {
        a.drain(i..i + 2);
        return Some(a);
    }
    if let Some(i) = args.windows(2).position(|w| w[0] == "-preset" && matches!(w[1].as_str(), "p7" | "p6")).filter(|_| args.iter().any(|x| x.ends_with("_nvenc"))) {
        a[i + 1] = "p5".into();
        return Some(a);
    }
    if !args.iter().any(|x| x == "hevc_nvenc") {
        return None;
    }
    for (k, off) in [("-bf", "0"), ("-bf:v", "0"), ("-temporal-aq", "0"), ("-temporal_aq", "0")] {
        for i in 0..a.len().saturating_sub(1) {
            if a[i] == k {
                a[i + 1] = off.into();
            }
        }
    }
    // B フレームを参照に使う指定も
    while let Some(i) = a.windows(2).position(|w| w[0] == "-b_ref_mode" && w[1] != "disabled") {
        a[i + 1] = "disabled".into();
    }
    (a != args).then_some(a)
}

/// `works` で符号化できる引数と、外した段の数。そのままで駄目なら、GPU が対応していないかもしれない所を、1 段ずつ外して試す（`step_down`）
pub fn working_steps(args: Vec<String>, works: impl Fn(&[String]) -> bool) -> Option<(Vec<String>, usize)> {
    std::iter::successors(Some(args), |a| step_down(a)).zip(0..).find(|(a, _)| works(a))
}

/// `working_steps` の引数だけ
pub fn working_args(args: Vec<String>, works: impl Fn(&[String]) -> bool) -> Option<Vec<String>> {
    working_steps(args, works).map(|x| x.0)
}

/// `n` 段外した引数
pub fn stepped(args: Vec<String>, n: usize) -> Vec<String> {
    (0..n).fold(args, |a, _| step_down(&a).unwrap_or(a))
}

/// Kvazaar で、画質 `cq` (NVENC の -qp・-cq と同じくらい) にする引数
pub fn kvazaar_args(cq: u32) -> Vec<String> {
    vec!["-c:v".into(), "libkvazaar".into(), "-kvazaar-params".into(), format!("preset=medium,qp={}", cq.saturating_sub(2))]
}

/// Kvazaar に渡す前に、大きさを変えるフィルターを足した引数と、その大きさ。Kvazaar は幅と高さが 8 の倍数でないと開けないので、
/// いちばん近い大きさにする（`up` が false なら、大きくはしない: 動画サイトの上限）。要らなければ None
pub fn kvazaar_fit(args: &[String], w: u32, h: u32, up: bool) -> Option<(Vec<String>, (u32, u32))> {
    if !args.iter().any(|a| a == "libkvazaar") || (w % 8 == 0 && h % 8 == 0) {
        return None;
    }
    let (fw, fh) = if up { crate::proxy::kvazaar_size((w, h)) } else { ((w / 8 * 8).max(8), (h / 8 * 8).max(8)) };
    let scale = format!("scale=w={fw}:h={fh}:flags=lanczos");
    let mut a = args.to_vec();
    match a.iter().position(|x| x == "-vf" || x == "-filter:v").filter(|i| i + 1 < a.len()) {
        Some(i) => a[i + 1] = format!("{},{scale}", a[i + 1]),
        None => drop(a.splice(0..0, ["-vf".to_string(), scale])),
    }
    Some((a, (fw, fh)))
}

/// Kvazaar に渡す前に、自分で書いた大きさの指定（`-vf`・`-s`）の先も 8 の倍数にする（`kvazaar_fit` は、頼んだ大きさだけを見る）。
/// 大きさが変わるかもしれないなら true（フィルターの先の大きさは、頼んだ大きさ `w` x `h` から考える）
fn kvazaar_own_size(a: &mut [String], w: u32, h: u32) -> bool {
    let sized = a.iter().any(|x| x == "-s" || x == "-s:v");
    let mut cut = !sized && (w % 8 != 0 || h % 8 != 0);
    for i in 0..a.len().saturating_sub(1) {
        if matches!(a[i].as_str(), "-vf" | "-filter:v") {
            a[i + 1] += ",scale=w=trunc(iw/8)*8:h=trunc(ih/8)*8:flags=lanczos";
        } else if let ("-s" | "-s:v", Some((Ok(w), Ok(h)))) = (a[i].as_str(), a[i + 1].split_once('x').map(|(w, h)| (w.parse::<u32>(), h.parse::<u32>()))) {
            cut |= w % 8 != 0 || h % 8 != 0;
            a[i + 1] = format!("{}x{}", (w / 8 * 8).max(8), (h / 8 * 8).max(8));
        }
    }
    cut
}

/// 書き出しの前に、引数の映像のエンコーダーが使えるか確かめ、使えなければ同じコーデックの使えるエンコーダー
/// （Intel QSV → AMD AMF → NVIDIA NVENC → CPU の順）に差し替える。差し替えたときは、そのことを知らせる文も返す。
/// プリセットは NVENC を前提にしているので、NVIDIA 以外の PC で既定のまま書き出せるように
/// （画面で選んだエンコーダーが確かめる前に使われたとき、コマンドライン版で既定のプリセットを使ったときなど）
pub fn ensure_encoder(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> (Vec<String>, Option<String>) {
    ensure_encoder_tiled(ffmpeg, args, w, h, pix_fmt, &|_, _, _| None)
}

/// `ensure_encoder` の、タイルに分けて書く大きさ (`grid`。引数・幅・高さから、横と縦のタイルの数) では、タイルの大きさで確かめるもの
pub fn ensure_encoder_tiled(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str, grid: &dyn Fn(&[String], u32, u32) -> Option<(u32, u32)>) -> (Vec<String>, Option<String>) {
    let Some(enc) = args.iter().position(|a| a == "-c:v").and_then(|i| args.get(i + 1)).cloned() else { return (args.to_vec(), None) };
    // 古い Windows 向けの版の master の H.265: Kvazaar が開ける大きさに合わせる（選んだとおりのエンコーダーなので、知らせない）
    let sized = args.iter().any(|x| matches!(x.as_str(), "-vf" | "-filter:v" | "-s" | "-s:v"));
    let fitted = if edition::LEGACY && !sized { kvazaar_fit(args, w, h, true) } else { None };
    let args = fitted.as_ref().map_or(args, |f| &f.0[..]);
    // OS のエンコーダー (WMV・VC-1) は、大きさとコマの数も合わせて確かめる (`own_video::works`)
    if Codec::from_encoder(&enc).and_then(Codec::os_encoder).is_some_and(|k| k.encoder() == enc) {
        return (args.to_vec(), None);
    }
    // 違う大きさになるエンコーダーと、その大きさ
    let resized = std::cell::Cell::new(None);
    // GPU のエンコーダーの上限を超える大きさはタイルに分けて書く（`export_tile_grid`）ので、タイルの大きさで確かめる
    let encoder_works = |ffmpeg: &std::path::Path, a: &[String], w: u32, h: u32, pix_fmt: &str| {
        let (tw, th) = grid(a, w, h).map_or((w, h), |(c, r)| (w / c, h / r));
        let r = try_encoder(ffmpeg, a, tw, th, pix_fmt);
        if let (Tried::Resized { from, to }, Some(i)) = (r, a.iter().position(|x| x == "-c:v")) {
            resized.set(Some((a[i + 1].clone(), from, to)));
        }
        r == Tried::Works
    };
    if let Some(a) = working_args(args.to_vec(), |a| encoder_works(ffmpeg, a, w, h, pix_fmt)) {
        return (a, None);
    }
    let family = if enc.contains("264") {
        "h264"
    } else if enc.contains("265") || enc.contains("hevc") || enc.contains("kvazaar") {
        "hevc"
    } else if enc.contains("av1") {
        "av1"
    } else if enc.contains("vp9") {
        "vp9"
    } else {
        return (args.to_vec(), Some(tf!("映像のエンコーダー {enc} を使えません")));
    };
    let cq = if family == "vp9" { vp9_crf(args.iter().map(|a| a.as_str())) } else { cq_from(args) };
    // 画質でなく、ビットレートで決めてあれば、差し替えても同じビットレートに
    let (rate, cap) = (rate_of(args), cap_of(args));
    // 映像の部分（-c:v から。-c:a か -an までは、書き始めも）では、エンコーダーによらない指定（フィルター・大きさ・コマの速さ・キーフレームの間隔）
    // だけを残す。GPU の上で動くフィルターは、ほかのエンコーダーに渡せない。音声などの部分（-c:a か -an から。custom のコンテナの -f も含む）は、
    // NVENC だけの分割エンコードの指定のほかを、全部残す
    let on_gpu = |f: &str| ["hwupload", "hwmap", "hwdownload", "_cuda", "_npp", "_qsv", "_amf", "_vulkan", "_d3d1", "_vaapi", "_opencl"].iter().any(|k| f.contains(k));
    let mut own: Vec<[String; 2]> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    let mut sound = false;
    let mut i = 0;
    while i < args.len() {
        let (a, next) = (args[i].as_str(), args.get(i + 1));
        sound = match a {
            "-c:a" | "-an" => true,
            "-c:v" => false,
            _ => sound,
        };
        if a == "-split_encode_mode" {
            i += 1;
        } else if sound {
            rest.push(a.into());
        } else if let (Some(v), "-vf" | "-filter:v" | "-s" | "-s:v" | "-r" | "-r:v" | "-g" | "-g:v" | "-force_key_frames" | "-force_key_frames:v" | "-pix_fmt" | "-pix_fmt:v" | "-tag:v" | "-movflags" | "-metadata" | "-f") = (next, a) {
            own.extend((!on_gpu(v) && !["cuda", "qsv", "amf", "vulkan", "d3d11", "d3d12"].contains(&v.as_str())).then(|| [a.into(), v.clone()]));
            i += 1;
        }
        i += 1;
    }
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let order = [Backend::Qsv, Backend::Amf, Backend::Nvenc, Backend::Cpu].into_iter().filter(|b| backends_for(family).contains(b));
    let mut cands: Vec<Vec<String>> = order.map(|b| video_args_for(family, cq, b)).collect();
    // 同梱の ffmpeg（LGPL 版）には x264 / x265 がないので、ほかの CPU のエンコーダーも
    let kbps = ((w as u64 * h as u64 * 4) / 1000).max(2000);
    // 古い Windows 向けの版の master は、ここで OpenH264 になる (QP で決められない)。480 で 8 Mbps
    let kbps = if edition::LEGACY && cq <= 16 { kbps.max(w as u64 * h as u64 / 50) } else { kbps };
    match family {
        "h264" => cands.push(s(&["-c:v", "libopenh264", "-profile:v", "high", "-b:v", &format!("{kbps}k"), "-maxrate", &format!("{}k", kbps * 2)])),
        "hevc" => cands.push(kvazaar_args(cq)),
        "vp9" => {}
        _ => cands.push(s(&["-c:v", "libaom-av1", "-cpu-used", "6", "-row-mt", "1", "-crf", &cq.to_string(), "-b:v", "0"])),
    }
    // CPU のエンコーダーを選んであれば、CPU のものから（GPU を避けたいのかもしれない）。ビット深度・色差が足りないものと、とても遅い libaom は、あと
    let gpu = |e: &str| ["_nvenc", "_amf", "_qsv", "_vulkan", "_vaapi", "_d3d12va", "_mf"].iter().any(|s| e.ends_with(s));
    if !gpu(&enc) {
        cands.sort_by_key(|v| gpu(&v[1]) || v[1] == "libaom-av1" || !keeps_depth(ffmpeg, &v[1], pix_fmt) || !keeps_chroma(ffmpeg, &v[1], pix_fmt));
    }
    for v in cands {
        if v[1] == enc {
            continue;
        }
        let mut a = match (&rate, &cap) {
            (Some(r), _) => rate_args(&v[1], r),
            (_, Some(c)) => with_cap(v.clone(), c, (w, h)),
            _ => v.clone(),
        };
        // H.264 は、何も言わないと、効率の低いプロファイルになるものがある
        if matches!(v[1].as_str(), "h264_amf" | "libopenh264") && !a.iter().any(|x| x == "-profile:v") {
            a.extend(s(&["-profile:v", "high"]));
        }
        // Kvazaar は -g を読まない（B-GOP の倍数でないと開けないので、使わない）
        if let ("libkvazaar", Some(g)) = (v[1].as_str(), own.iter().rev().find(|o| o[0].starts_with("-g")).and_then(|o| o[1].parse::<u32>().ok()).filter(|g| *g > 0)) {
            let period = format!("gop=0,period={g}");
            match a.iter().position(|x| x == "-kvazaar-params") {
                Some(i) => a[i + 1] = format!("{},{period}", a[i + 1]),
                None => a.extend(["-kvazaar-params".to_string(), period]),
            }
        }
        for o in &own {
            // 差し替える先が、もう同じ指定をしているものは足さない
            if !a.windows(2).any(|w| w == o) {
                a.extend(o.iter().cloned());
            }
        }
        a.extend(rest.iter().cloned());
        // 自分で書いた大きさがあれば、その先を合わせる（頼んだ大きさに直すと、小さくした絵を引き伸ばしてしまう）
        let sized = a.iter().any(|x| matches!(x.as_str(), "-vf" | "-filter:v" | "-s" | "-s:v"));
        let fitted = if sized { None } else { kvazaar_fit(&a, w, h, true) };
        let cut = sized && v[1] == "libkvazaar" && kvazaar_own_size(&mut a, w, h);
        let name = match &fitted {
            Some((_, s)) => format!("{} ({}x{})", v[1], s.0, s.1),
            None if cut => format!("{} ({})", v[1], tr!("幅と高さは、8 の倍数に切り詰めます")),
            None => v[1].clone(),
        };
        if let Some(a) = working_args(fitted.map_or(a, |f| f.0), |a| encoder_works(ffmpeg, a, w, h, pix_fmt)) {
            let note = match resized.take() {
                Some((e, (w, h), (rw, rh))) => tf!("この PC の {e} は、{w}x{h} の動画を {rw}x{rh} にしてしまうので、{} で書き出しました", name),
                None => tf!("映像のエンコーダー {enc} がこの PC では使えないので、{} で書き出しました", name),
            };
            // GPU のエンコーダーと x264 がないのが当たり前の版では、知らせない
            return (a, Some(note).filter(|_| edition::GPU || !(enc.ends_with("_nvenc") || enc.ends_with("_qsv") || enc == "libx264")));
        }
    }
    (args.to_vec(), Some(tf!("映像のエンコーダー {enc} も、同じ形式のほかのエンコーダーも使えません")))
}

/// エンコーダーが `pix_fmt`（yuv420p / yuv422p / yuv444p）と同じ色差の間引きの形式を受け取れるか（`-h encoder=` の対応形式から）。
/// 受け取れないと ffmpeg は対応する形式へ黙って変える（4:2:2 → 4:2:0 など）。対応形式が分からなければ true
pub fn keeps_chroma(ffmpeg: &std::path::Path, enc: &str, pix_fmt: &str) -> bool {
    let want = lemonteavideo_core::Chroma::from_pix_fmt(pix_fmt);
    if want == lemonteavideo_core::Chroma::Yuv420 {
        return true;
    }
    let Some(line) = encoder_formats(ffmpeg, enc) else { return true };
    plain_formats(&line).is_empty() || formats_have_chroma(&line, want)
}

/// エンコーダーが `pix_fmt`（yuv420p10le など）と同じ色差の間引きの 10 ビット以上の形式を受け取れるか。8 ビットの形式なら確かめない。
/// 受け取れないと ffmpeg は 8 ビットへ黙って変える。対応形式が分からなければ true
pub fn keeps_depth(ffmpeg: &std::path::Path, enc: &str, pix_fmt: &str) -> bool {
    if lemonteavideo_core::BitDepth::from_pix_fmt(pix_fmt) == lemonteavideo_core::BitDepth::Eight {
        return true;
    }
    let Some(line) = encoder_formats(ffmpeg, enc) else { return true };
    // 色差が違っても (4:2:0 のタイムラインを ProRes の 4:2:2 で書くなど)、10 ビット以上の形式があれば、ffmpeg はそれを選ぶ
    let all = plain_formats(&line);
    all.is_empty() || all.into_iter().any(|f| lemonteavideo_core::BitDepth::from_pix_fmt(f) != lemonteavideo_core::BitDepth::Eight)
}

/// `-h encoder=` の「Supported pixel formats: ...」の行（分からなければ None）
fn encoder_formats(ffmpeg: &std::path::Path, enc: &str) -> Option<String> {
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-h", &format!("encoder={enc}")]).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&o.stdout);
    text.lines().find(|l| l.contains("Supported pixel formats:")).map(String::from)
}

/// GPU の上のフレームの形式（cuda・d3d11・qsv など）。色差・深さが分からないので数えない（これだけを受け取る Vulkan などの
/// エンコーダーには、渡した形式のまま GPU へ送る。送れない形式は失敗するので、黙って変わることはない）
const HW_FORMATS: [&str; 9] = ["cuda", "cuarray", "d3d11", "d3d12", "dxva2_vld", "qsv", "amf", "vaapi", "vulkan"];

/// 「Supported pixel formats: ...」の行の、書いた映像の色差と深さが分かる形式。RGB の形式は、YUV も受け取るエンコーダー（AMF など）では
/// 中で 4:2:0 などにして書くだけなので数えない（RGB だけを受け取るものは、そのまま書くので数える）
fn plain_formats(line: &str) -> Vec<&str> {
    let all: Vec<&str> = line.split(':').nth(1).unwrap_or("").split_whitespace().filter(|f| !HW_FORMATS.contains(f)).collect();
    let yuv: Vec<&str> = all.iter().copied().filter(|f| !crate::probe::is_rgb(f) && !f.starts_with("gray") && !f.starts_with("mono")).collect();
    if yuv.is_empty() { all } else { yuv }
}

/// 「Supported pixel formats: ...」の行に、色差が `chroma` で 10 ビット以上の形式があるか
#[cfg(test)]
fn formats_have_depth(line: &str, chroma: lemonteavideo_core::Chroma) -> bool {
    plain_formats(line).into_iter().any(|f| lemonteavideo_core::Chroma::from_pix_fmt(f) == chroma && lemonteavideo_core::BitDepth::from_pix_fmt(f) == lemonteavideo_core::BitDepth::Ten)
}

/// `-h encoder=` の「Supported pixel formats: ...」の行に、`want` の色差の形式があるか
fn formats_have_chroma(line: &str, want: lemonteavideo_core::Chroma) -> bool {
    plain_formats(line).into_iter().any(|f| lemonteavideo_core::Chroma::from_pix_fmt(f) == want)
}

/// 引数の文字列を分ける（空白区切り。"..." と '...' で空白を含められる）
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                has = true;
            }
            None if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            None => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 引数の一覧を 1 行の文字列に（空白を含むものは "..." で囲む）
pub fn join_args(a: &[String]) -> String {
    a.iter().map(|x| if x.is_empty() || x.contains(char::is_whitespace) { format!("\"{x}\"") } else { x.clone() }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    /// web の VP9: QSV か CPU。画質は web の AV1 と同じ見た目になる値で、VP9 の QSV に効かない指定 (ICQ) は使わない
    #[test]
    fn web_has_vp9_for_older_pcs() {
        use super::*;
        let own = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let web = find("web").unwrap();
        let (vp9, cpu) = (variant(web, Combo::Vp9), variant_by_name(web, "vp9-cpu").unwrap());
        assert_eq!((combos(web), combos(vp9), vp9.id, vp9.extension, cpu.extension, vp9.combo), (&Combo::WEB[..], &Combo::WEB[..], "web", "webm", "webm", Some(Combo::Vp9)));
        // はじめは AV1 のまま
        assert!(Combo::WEB[0] == Combo::Webm && web.args.contains(&"av1_nvenc") && std::ptr::eq(variant(vp9, Combo::Webm), web));
        assert!(std::ptr::eq(variant_by_name(web, "VP9").unwrap(), vp9) && std::ptr::eq(variant_by_name(web, "webm").unwrap(), web));
        assert!(variant_by_name(web, "mp4").is_err_and(|e| e.contains("webm / vp9 / vp8 / vp9-cpu")) && variant_by_name(find("legacy").unwrap(), "vp9-cpu").is_err());
        assert_eq!((backends(vp9), backends(web).len()), (vec![Backend::Qsv, Backend::Cpu], 5));
        assert_eq!([Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu].map(|b| encoder_name(vp9, b)), ["vp9_qsv", "vp9_qsv", "vp9_qsv", "libvpx-vp9"]);
        // 書いてある引数と、画質の値から作る引数が同じ
        let q = Combo::Vp9.quality(crate::codecs::Quality::Standard);
        for (p, b) in [(vp9, Backend::Qsv), (cpu, Backend::Cpu)] {
            let want = [video_args_for("vp9", q, b), own(&["-c:a", "libopus", "-b:a", "192k"])].concat();
            assert_eq!((own(p.args), build_with(vp9, b, Some(2), Some("libopus"), &["-b:a", "192k"])), (want.clone(), want));
        }
        assert!(!build(vp9, None, None).iter().any(|a| a == "-global_quality"));
        // libvpx の値と QSV の値の行き来 (エンコーダーを替えるとき)
        assert_eq!([15, 20, 25, 63].map(vp9_qp), [34, 52, 70, 207]);
        for crf in 6..=63 {
            for a in [vp9_qsv_args(crf), crate::codecs::vp9_args(crf, None)] {
                assert_eq!(vp9_crf(a.iter().map(|x| x.as_str())), crf, "{a:?}");
            }
        }
        // QP を直接渡せない ffmpeg では、その指定だけを外す
        assert_eq!(step_down(&vp9_qsv_args(25)), Some(own(&["-c:v", "vp9_qsv", "-preset", "veryslow", "-q:v", "51", "-g", "250"])));
        assert_eq!(step_down(&crate::codecs::vp9_args(25, None)), None);
    }

    /// QSV で作れないとき (その GPU がない・8192 を超える大きさなど) は、同じ画質で CPU に。音声などの引数はそのまま
    #[test]
    fn vp9_falls_back_to_cpu() {
        use super::*;
        let ff = crate::builder::find_ffmpeg();
        if !one_frame_works(&ff, &[], "libvpx-vp9") {
            return;
        }
        let vp9 = variant(find("web").unwrap(), Combo::Vp9);
        let (a, note) = ensure_encoder(&ff, &build(vp9, None, None), 8704, 256, "yuv420p");
        assert_eq!(a, [crate::codecs::vp9_args(25, None), ["-c:a", "libopus", "-b:a", "192k"].map(String::from).to_vec()].concat());
        assert!(note.is_some_and(|n| n.contains("vp9_qsv") && n.contains("libvpx-vp9")));
        // CPU を選んだときは、そのまま
        let cpu = variant_by_name(vp9, "vp9-cpu").unwrap();
        assert_eq!(ensure_encoder(&ff, &build(cpu, None, None), 640, 360, "yuv420p"), (cpu.args.iter().map(|x| x.to_string()).collect(), None));
    }

    /// QSV の VP9 は、映像の中に色の情報を書かないので、書き足す。ほかのエンコーダーと、自分で `-bsf` を付けたものは変えない
    #[test]
    fn vp9_by_qsv_says_its_colors() {
        use super::*;
        let tagged = |s: &str| {
            let mut a = split_args(s);
            tag_vp9(&mut a);
            let first = a.clone();
            tag_vp9(&mut a);
            assert_eq!(a, first, "2 回目は変えない");
            join_args(&a)
        };
        for (matrix, range, want) in [("bt709", "tv", "bt709:color_range=tv"), ("bt2020nc", "tv", "bt2020:color_range=tv"), ("smpte170m", "pc", "smpte170:color_range=pc"), ("bt470bg", "tv", "bt601:color_range=tv")] {
            assert_eq!(tagged(&format!("-c:v vp9_qsv -q:v 51 -colorspace {matrix} -color_range {range}")), format!("-c:v vp9_qsv -bsf:v vp9_metadata=color_space={want} -q:v 51 -colorspace {matrix} -color_range {range}"));
        }
        assert_eq!(tagged("-c:v vp9_qsv -g 250"), "-c:v vp9_qsv -bsf:v vp9_metadata=color_space=bt709:color_range=tv -g 250");
        // 入力の側の -bsf (立体のメタデータを外す。`probe::PictureFlags::input_args`) があっても
        let input = "-bsf:0 filter_units=remove_types=6 -i in.mkv";
        assert_eq!(tagged(&format!("{input} -c:v vp9_qsv -g 250")), format!("{input} -c:v vp9_qsv -bsf:v vp9_metadata=color_space=bt709:color_range=tv -g 250"));
        for same in ["-c:v libvpx-vp9 -crf 25", "-c:v av1_qsv -g 250", "-c:v vp9_qsv -bsf:v null", "-bsf:v null -c:v vp9_qsv", "-i in.mkv -bsf:v null -c:v vp9_qsv", "-vn -c:a libopus"] {
            assert_eq!(tagged(same), same);
        }
    }

    /// legacy の VP8・AVI・MPG: 設定が「変換」と同じ。CPU だけで、大きさは昔の機器で再生できる範囲に
    #[test]
    fn legacy_has_older_formats() {
        use super::*;
        use crate::codecs::{CpuJob, Quality};
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let legacy = find("legacy").unwrap();
        assert_eq!((combos(legacy), combos(find("web").unwrap()), combos(find("master").unwrap())), (&Combo::LEGACY[..], &Combo::WEB[..], &[][..]));
        assert!(std::ptr::eq(variant(legacy, Combo::Mp4), legacy) && std::ptr::eq(variant(legacy, Combo::Webm), legacy) && old_combo(legacy).is_none());
        let rate = lemonteavideo_core::Rational::integer(30);
        for (c, ext, size, sound) in [(Combo::Vp8, "webm", (1920, 1080), "-c:a libvorbis -q:a 9"), (Combo::Avi, "avi", (720, 400), "-c:a libmp3lame -b:a 320k"), (Combo::Mpg, "mpg", (352, 198), "-c:a mp2 -b:a 384k -f mpeg")] {
            let p = variant(legacy, c);
            assert_eq!((p.id, p.extension, old_combo(p), backends(p)), ("legacy", ext, Some(c), vec![Backend::Cpu]));
            let job = CpuJob { codec: c.codec(), ext, size, rate, seconds: 1.0, cq: c.codec().quality(Quality::Standard), player: c == Combo::Avi, cap: None };
            let want = [job.args(false).unwrap(), s(&sound.split(' ').collect::<Vec<_>>())].concat();
            for b in Backend::ALL {
                assert_eq!(build_with(p, b, Some(2), Some(audio_options(p)[0].1), audio_options(p)[0].2), want, "{ext}");
            }
            assert_eq!(encoder_name(p, Backend::Nvenc), job.args(false).unwrap()[1]);
        }
        // 名前で選ぶ
        assert_eq!((variant_by_name(legacy, "AVI").unwrap().extension, variant_by_name(find("web").unwrap(), "webm").unwrap().id), ("avi", "web"));
        assert!(variant_by_name(legacy, "webm").is_err_and(|e| e.contains("mp4 / avi / mpg")) && variant_by_name(find("master").unwrap(), "avi").is_err());
        // 大きさ
        let (avi, mpg, vp8) = (variant(legacy, Combo::Avi), variant(legacy, Combo::Mpg), variant(legacy, Combo::Vp8));
        let size = |p, text, seq| parse_size(Some(p), text, seq);
        let k8 = (7680, 4320);
        assert_eq!((size(vp8, None, k8), size(vp8, Some("480"), k8), size(vp8, None, (1080, 1920)), size(vp8, None, (1280, 720))), (Ok(Some((1920, 1080))), Ok(Some((854, 480))), Ok(Some((1080, 1920))), Ok(Some((1280, 720)))));
        assert!(size(vp8, Some("4k"), k8).is_err_and(|e| e.contains("legacy (vp8)")) && variant_by_name(legacy, "VP8").unwrap().extension == "webm");
        assert_eq!((size(avi, None, k8), size(avi, Some("360"), k8), size(avi, Some("240"), k8)), (Ok(Some((720, 400))), Ok(Some((624, 352))), Ok(Some((400, 224)))));
        assert_eq!((size(mpg, None, k8), size(mpg, None, (1440, 1080)), size(avi, None, (1440, 1080))), (Ok(Some((352, 198))), Ok(Some((320, 240))), Ok(Some((640, 480)))));
        assert_eq!((size(avi, None, (1080, 1920)), size(avi, None, (640, 360)), size(avi, Some("timeline"), (640, 360)), size(avi, Some("640x480"), k8)), (Ok(Some((400, 720))), Ok(Some((624, 352))), Ok(Some((624, 352))), Ok(Some((640, 480)))));
        assert_eq!(size(avi, Some("400x720"), (1080, 1920)), Ok(Some((400, 720))));
        assert!(size(avi, Some("720"), k8).is_err() && size(mpg, Some("480"), k8).is_err() && size(avi, Some("timeline"), k8).is_err() && size(avi, Some("huge"), k8).is_err());
        // ほかのプリセット・エンコーダーを自分で指定したとき
        assert_eq!((size(legacy, None, k8), size(legacy, Some("480"), k8), parse_size(None, None, k8), parse_size(None, Some("2.5k"), k8)), (Ok(Some((1920, 1080))), Ok(Some((852, 480))), Ok(None), Ok(Some((2560, 1440)))));
        assert!(size(legacy, Some("4k"), k8).is_err() && parse_size(None, Some("4k"), k8).is_ok());
    }

    /// web の VP8: CPU だけで作り、設定は「変換」の「小さくして保存」と同じ
    #[test]
    fn web_has_vp8() {
        use super::*;
        use crate::codecs::{CpuJob, Quality};
        let web = find("web").unwrap();
        let p = variant(web, Combo::WebVp8);
        assert!(cpu_only(p) && old_combo(p).is_none() && combos(p) == &Combo::WEB[..] && std::ptr::eq(variant_by_name(web, "vp8").unwrap(), p) && std::ptr::eq(variant(p, Combo::Webm), web));
        assert_eq!((p.extension, backends(p), encoder_name(p, Backend::Nvenc), backend_label(p, Backend::Cpu).as_str()), ("webm", vec![Backend::Cpu], "libvpx", "CPU (libvpx)"));
        let job = CpuJob { codec: Combo::WebVp8.codec(), ext: "webm", size: (640, 480), rate: lemonteavideo_core::Rational::integer(30), seconds: 1.0, cq: Combo::WebVp8.quality(Quality::Standard), player: false, cap: None };
        for b in Backend::ALL {
            assert_eq!(build_with(p, b, None, None, &[]).join(" "), format!("{} -c:a libopus -b:a 192k", job.args(false).unwrap().join(" ")));
        }
    }

    /// 「音声なし」: 音声のエンコーダーと設定だけを外し、`-an` を音声のエンコーダーのあった所に入れる
    #[test]
    fn drop_audio_keeps_the_rest() {
        use super::*;
        let drop = |s: &str| {
            let mut a = split_args(s);
            drop_audio(&mut a);
            join_args(&a)
        };
        for p in PRESETS {
            for (_, ac, extra) in audio_options(p) {
                let mut a = build_with(p, Backend::Nvenc, None, Some(ac), extra);
                let before = a.clone();
                drop_audio(&mut a);
                if is_audio_only(p) {
                    assert_eq!(a, before, "音声だけの形式は変えない");
                    assert!(!args_no_audio(&a));
                    continue;
                }
                assert!(args_no_audio(&a), "{a:?}");
                let ca = before.iter().position(|x| x == "-c:a").unwrap();
                assert_eq!(a[..ca], before[..ca], "映像の設定はそのまま");
                assert_eq!(a[ca], "-an");
                assert!(!a.iter().any(|x| x.ends_with(":a") || x.starts_with("-aac")), "{a:?}");
                assert_eq!(a.iter().any(|x| x == "-movflags"), before.iter().any(|x| x == "-movflags"));
            }
        }
        assert_eq!(drop("-c:v libx265 -b:v 5M -c:a aac_at -b:a 320k -aac_at_mode cbr -ar 48000 -af volume=2 -f mov"), "-c:v libx265 -b:v 5M -an -f mov");
        assert_eq!(drop("-c:a aac -b:a 128k -c:v libx265 -map 1:a -metadata:s:a:0 title=x"), "-an -c:v libx265 -map 1:a -metadata:s:a:0 title=x");
        assert_eq!(drop("-c:v libx265 -q:a 0 -an"), "-c:v libx265 -an");
        assert_eq!(drop("-c:v libx265"), "-c:v libx265 -an");
        assert_eq!(drop("-vn -c:a pcm_s16le"), "-vn -c:a pcm_s16le");
    }

    #[test]
    fn nvenc_engine_table() {
        use super::nvenc_engines;
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 5090"), Some(3));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 5070 Ti"), Some(2));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 5070"), Some(1));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 4070 Ti SUPER"), Some(2));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 4060 Laptop GPU"), Some(1));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 5090 Laptop GPU"), Some(2));
        assert_eq!(nvenc_engines("NVIDIA RTX 6000 Ada Generation"), Some(3));
        assert_eq!(nvenc_engines("NVIDIA GeForce RTX 3090"), Some(1));
        assert_eq!(nvenc_engines("Tesla T4"), None);
    }

    use super::*;

    #[test]
    fn split_and_audio_override() {
        let a = build(find("master").unwrap(), Some(3), Some("pcm_s24le"));
        assert!(a.windows(2).any(|w| w == ["-split_encode_mode", "3"]));
        assert!(a.windows(2).any(|w| w == ["-c:a", "pcm_s24le"]));
        let l = build(find("legacy").unwrap(), Some(3), None);
        assert!(!l.contains(&"-split_encode_mode".to_string()));
    }

    /// CoreAudio AAC の設定を音声の追加引数で渡す。既定は前と同じ引数、VBR ではプリセットの -b:a を外す
    #[test]
    fn coreaudio_settings_args() {
        use crate::coreaudio_aac::{Mode, Settings};
        let l = find("legacy").unwrap();
        let args = |s: Settings| {
            let extra = s.to_args();
            let extra: Vec<&str> = extra.iter().map(|x| x.as_str()).collect();
            build_with(l, Backend::Nvenc, None, Some("aac_at"), &extra)
        };
        let d = args(Settings::default());
        assert_eq!(d, build_with(l, Backend::Nvenc, None, Some("aac_at"), &["-b:a", "320k"]));
        let v = args(Settings { mode: Mode::Vbr, vbr_q: 2, ..Settings::default() });
        assert!(!v.iter().any(|x| x == "-b:a") && v.windows(2).any(|w| w == ["-q:a", "2"]), "{v:?}");
        assert_eq!(Settings::from_args(&v, None).unwrap().mode, Mode::Vbr);
        let c = args(Settings { mode: Mode::Cvbr, bitrate: 192_000, quality: 1, ..Settings::default() });
        assert_eq!(c.iter().filter(|x| *x == "-b:a").count(), 1);
        assert_eq!(Settings::from_args(&c, None).unwrap(), Settings { mode: Mode::Cvbr, bitrate: 192_000, quality: 1, vbr_q: 0 });
    }

    /// -aac_coder は FFmpeg の AAC (aac) にだけ付ける（CoreAudio AAC (aac_at) には効かない）
    #[test]
    fn aac_coder_only_for_ffmpeg_aac() {
        let l = find("legacy").unwrap();
        let has = |a: &[String]| a.iter().any(|x| x == "-aac_coder");
        for b in [Backend::Nvenc, Backend::Cpu] {
            let at = build_with(l, b, None, Some("aac_at"), &["-b:a", "320k"]);
            assert!(at.windows(2).any(|w| w == ["-c:a", "aac_at"]) && !has(&at), "{at:?}");
            let ff = build_with(l, b, None, Some("aac"), &["-b:a", "320k", "-aac_coder", "twoloop"]);
            assert!(ff.windows(2).any(|w| w == ["-aac_coder", "twoloop"]), "{ff:?}");
        }
        // 音声コーデックだけ指定（コマンドライン版の --audio-codec）
        assert!(build(l, None, Some("aac")).windows(2).any(|w| w == ["-aac_coder", "twoloop"]));
        assert!(!has(&build(l, None, Some("pcm_s16le"))));
        // 画面の選択肢どおり
        for (_, ac, extra) in audio_options(l) {
            let a = build_with(l, Backend::Nvenc, None, Some(ac), extra);
            assert_eq!(has(&a), ac == "aac", "{ac}: {a:?}");
        }
    }

    #[test]
    fn backends() {
        let m = find("master").unwrap();
        let a = build_with(m, Backend::Amf, Some(3), Some("pcm_s24le"), &[]);
        assert_eq!(&a[..2], ["-c:v", "hevc_amf"]);
        assert!(a.windows(2).any(|w| w == ["-c:a", "pcm_s24le"]));
        assert!(!a.contains(&"-split_encode_mode".to_string()), "分割エンコードは NVENC だけ");
        let w = build_with(find("web").unwrap(), Backend::Cpu, None, None, &["-b:a", "128k"]);
        assert_eq!(&w[..2], ["-c:v", "libsvtav1"]);
        assert!(w.windows(2).any(|x| x == ["-b:a", "128k"]));
        assert!(!w.windows(2).any(|x| x == ["-b:a", "192k"]));
        // 音声以降（movflags など）は残る
        let l = build_with(find("legacy").unwrap(), Backend::Qsv, None, None, &[]);
        assert!(l.contains(&"+faststart".to_string()));
    }

    /// web の CPU (libaom-av1): 例の引数（-pass 2・-y・-threads は付けない）と、AV1 以外のプリセットでは選べないこと
    #[test]
    fn libaom_for_av1_only() {
        let web = find("web").unwrap();
        assert!(super::backends(web).contains(&Backend::CpuAom));
        for id in ["master", "legacy", "draft"] {
            assert!(!super::backends(find(id).unwrap()).contains(&Backend::CpuAom), "{id}");
        }
        assert_eq!(backend_label(web, Backend::CpuAom), "CPU (libaom-av1) (非常に遅い)");
        assert_eq!(backend_label(web, Backend::Cpu), "CPU (libsvtav1)");
        let a = build_with(web, Backend::CpuAom, Some(3), None, &[]);
        let want = "-c:v libaom-av1 -crf 35 -b:v 20M -maxrate 20M -bufsize 20M -cpu-used 6 -tile-columns 2 -row-mt 1 -auto-alt-ref 1 \
                    -lag-in-frames 25 -arnr-max-frames 7 -arnr-strength 4 -aom-params enable-tpl-model=1 -c:a libopus -b:a 192k";
        assert_eq!(a.join(" "), want);
    }

    /// WAV (音声のみ): 映像の引数を作らない (どのエンコーダーを選んでいても)、音声は master と同じ PCM の選択肢
    #[test]
    fn wav_audio_only() {
        let w = find("wav").unwrap();
        assert!(is_audio_only(w) && !is_audio_only(find("master").unwrap()));
        for b in super::backends(w) {
            let a = build_with(w, b, Some(3), Some("pcm_s24le"), &[]);
            assert_eq!(a, ["-vn", "-c:a", "pcm_s24le"], "{b:?}");
            assert!(args_audio_only(&a));
        }
        let labels: Vec<_> = audio_options(w).iter().map(|o| o.1).collect();
        assert_eq!(labels, ["pcm_s16le", "pcm_s24le", "pcm_f32le", "pcm_f64le"]);
        // 32-bit float のタイムラインでは 64-bit float を出さない
        let f32_labels: Vec<_> = audio_options_for(w, lemonteavideo_core::AudioProcessing::Float32).iter().map(|o| o.1).collect();
        assert_eq!(f32_labels, ["pcm_s16le", "pcm_s24le", "pcm_f32le"]);
        assert_eq!(audio_options_for(w, lemonteavideo_core::AudioProcessing::Float64).len(), 4);
        assert!(!args_audio_only(&build(find("master").unwrap(), None, None)));
        assert!(!args_audio_only(&split_args("-vn -c:v libx264 -c:a pcm_s16le")));
    }

    /// RF64 にする境目 (見出しの余裕を含めて 4 GB を超える見込みなら always、ほかは auto)
    #[test]
    fn rf64_threshold() {
        assert_eq!(wav_rf64_mode(1000, WAV_RIFF_LIMIT), "auto");
        assert_eq!(wav_rf64_mode(WAV_RIFF_LIMIT - 1024, WAV_RIFF_LIMIT), "auto");
        assert_eq!(wav_rf64_mode(WAV_RIFF_LIMIT - 1023, WAV_RIFF_LIMIT), "always");
        assert_eq!(wav_rf64_mode(6_000_000_000, WAV_RIFF_LIMIT), "always");
        assert_eq!(pcm_bytes("pcm_s16le"), Some(2));
        assert_eq!(pcm_bytes("pcm_s24le"), Some(3));
        assert_eq!(pcm_bytes("pcm_f32le"), Some(4));
        assert_eq!(pcm_bytes("pcm_f64le"), Some(8));
        assert_eq!(pcm_bytes("pcm_u8"), Some(1));
        assert_eq!(pcm_bytes("flac"), None);
    }

    #[test]
    fn split_join() {
        let v = split_args("-c:v hevc_nvenc -metadata title=\"a b\" -x ''");
        assert_eq!(v, ["-c:v", "hevc_nvenc", "-metadata", "title=a b", "-x", ""]);
        assert_eq!(split_args(&join_args(&v)), v);
    }

    /// AMF・QSV もいちばん上の画質の段階。AMF が受け付けないときだけ 1 つ下げる
    #[test]
    fn amf_and_qsv_use_the_top_quality_step() {
        for id in ["master", "legacy", "web"] {
            let p = find(id).unwrap();
            let amf = build_with(p, Backend::Amf, None, None, &[]);
            assert!(amf.windows(2).any(|w| w == ["-quality", "high_quality"]), "{id}: {amf:?}");
            // H.264 は High で (NVENC・QSV は、何も言わなくても High)
            assert_eq!(amf.windows(2).filter(|w| *w == ["-profile:v", "high"]).count(), (id == "legacy") as usize, "{id}: {amf:?}");
            let qsv = build_with(p, Backend::Qsv, None, None, &[]);
            assert!(qsv.windows(2).any(|w| w == ["-preset", "veryslow"]), "{id}: {qsv:?}");

            assert_eq!(working_args(amf.clone(), |_| true).unwrap(), amf);
            let old = working_args(amf.clone(), |a| !a.contains(&"high_quality".to_string())).unwrap();
            assert!(old.windows(2).any(|w| w == ["-quality", "quality"]), "{id}: {old:?}");
            assert_eq!(old.len(), amf.len());
            assert!(working_args(amf, |_| false).is_none());
            assert!(working_args(qsv, |_| false).is_none());
        }
    }

    /// GPU の AV1 のエンコーダーが、頼んだ大きさと違う大きさで作ったら（Radeon RX 7000 の 1080）、使わずに、別のもので正しい大きさにする
    #[test]
    fn av1_of_another_size_is_not_used() {
        let ff = crate::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        let a = |s: &str| split_args(s);
        assert!(size_can_change(&a("-c:v av1_amf"), 1920, 1080) && size_can_change(&a("-c:v av1_nvenc"), 1080, 1920));
        assert!(!size_can_change(&a("-c:v av1_amf"), 3840, 2160) && !size_can_change(&a("-c:v hevc_amf"), 1920, 1080) && !size_can_change(&a("-c:v libsvtav1"), 1920, 1080));
        // できた大きさを、映像のデータから読む: 入れ物に 1080 と書いてあっても、データが 1082 なら 1082 (Radeon RX 7000 で作ったものと同じ形)
        let o = std::process::Command::new(&ff).args(["-v", "error", "-f", "lavfi", "-i", "color=s=1920x1082:r=30", "-frames:v", "2", "-c:v", "libsvtav1", "-preset", "12", "-f", "matroska", "-"]).output().unwrap();
        assert_eq!(coded_size(o.stdout.clone()), Some((1920, 1082)));
        let mut lie = o.stdout;
        let at = lie.windows(4).position(|x| x == [0xba, 0x82, 0x04, 0x3a]).expect("PixelHeight");
        lie[at + 3] = 0x38;
        assert_eq!((written_size(&lie), coded_size(lie)), (Some((1920, 1080)), Some((1920, 1082))));
        assert_eq!((written_size(&[]), written_size(&[0xb0, 0x82, 1])), (None, None));
        assert_eq!((coded_size(Vec::new()), coded_size(vec![0; 64])), (None, None));
        // エンコーダーが足した分だけを見る。自分で書いたフィルターで大きさを変えたものは、そのまま
        assert!(padded((1920, 1082), 1920, 1080) && padded((1920, 1088), 1920, 1080) && padded((1088, 1920), 1080, 1920));
        assert!([(1920, 1080), (1280, 720), (3840, 2160), (1080, 1920), (1984, 1080), (1920, 1096)].iter().all(|s| !padded(*s, 1920, 1080)));
        let Some(enc) = ["av1_nvenc", "av1_qsv", "av1_amf"].into_iter().find(|e| one_frame_works(&ff, &device_args(&ff, e), e)) else {
            return lemonteavideo_core::testsupport::skip_optional("AV1 を作れる GPU");
        };
        // 足した大きさになる GPU のまね: 下に 2 行足してから渡して、入れ物には足す前の大きさを書く
        let odd = a(&format!("-vf pad=1920:1082 -c:v {enc} -cq 30 -an"));
        LIAR.with_borrow_mut(|l| *l = enc.into());
        let wrong = Tried::Resized { from: (1920, 1080), to: (1920, 1082) };
        assert_eq!(try_encoder(&ff, &odd, 1920, 1080, "yuv420p"), wrong);
        // 自分で小さくした先が 1080 でも、見つける
        assert_eq!(try_encoder(&ff, &a(&format!("-vf scale=1920:1080,pad=1920:1082 -c:v {enc}")), 3840, 2160, "yuv420p"), wrong);
        let (args, note) = ensure_encoder(&ff, &odd, 1920, 1080, "yuv420p");
        assert!(args[1] != enc && encoder_works(&ff, &args, 1920, 1080, "yuv420p"), "{args:?}");
        assert!(note.as_ref().is_some_and(|n| n.contains("1920x1080") && n.contains("1920x1082") && n.contains(enc)), "{note:?}");
        // 画質と、自分で書いたフィルターは、差し替えても同じ
        assert!(cq_from(&args) == 30 && args.windows(2).any(|a| a == ["-vf", "pad=1920:1082"]), "{args:?}");
        LIAR.with_borrow_mut(String::clear);
        // 頼んだとおりの大きさなら、フィルターで何にしても、そのまま
        for f in ["scale=1280:720", "pad=1920:1082", "scale=1600:900"] {
            let small = a(&format!("-vf {f} -c:v {enc} -cq 30 -an"));
            assert_eq!(ensure_encoder(&ff, &small, 1920, 1080, "yuv420p"), (small.clone(), None), "{f}");
        }
        let plain = a(&format!("-c:v {enc}"));
        assert_eq!(wrong_size(&ff, &plain, 1920, 1080), None);
        LIAR.with_borrow_mut(|l| *l = enc.into());
        assert_eq!(wrong_size(&ff, &plain, 1920, 1082), Some(((1920, 1080), (1920, 1082))));
        LIAR.with_borrow_mut(String::clear);
    }

    thread_local! {
        /// この名前のエンコーダーで作ったものは、入れ物に書いた高さを 2 だけ小さくする（Radeon RX 7000 のまね）
        static LIAR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }

    pub(super) fn lie(args: &[String], mut data: Vec<u8>) -> Vec<u8> {
        let enc = LIAR.with_borrow(String::clone);
        if !enc.is_empty()
            && args.contains(&enc)
            && let Some(at) = data.windows(2).position(|x| x == [0xba, 0x82])
        {
            data[at + 3] -= 2;
        }
        data
    }

    /// エンコーダーを差し替えても、画質は同じ（どの会社の GPU の引数からでも。QSV の AV1 は、目盛りが粗いので 1 までずれる）
    #[test]
    fn quality_survives_another_encoder() {
        for codec in ["h264", "hevc", "av1"] {
            for b in [Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu, Backend::CpuAom] {
                for cq in 5..=51 {
                    let args = video_args_for(codec, cq, b);
                    assert!(cq_from(&args).abs_diff(cq) <= (args[1] == "av1_qsv") as u32, "{codec} {b:?} {cq}: {args:?} → {}", cq_from(&args));
                }
            }
        }
        let a = |s: &str| split_args(s);
        assert_eq!([cq_from(&a("-c:v av1_nvenc -b:v 5M")), cq_from(&a("-c:v h264_nvenc -cq 20.6")), cq_from(&a("-c:v hevc_vaapi -qp 19"))], [23, 21, 19]);
        // AV1 の固定 QP は 0〜255 の目盛り。範囲の外の値は、目盛りの中に収める
        assert_eq!(["-c:v av1_nvenc -rc constqp -qp 100", "-c:v librav1e -qp 255", "-c:v av1_amf -qp_p 400", "-c:v hevc_nvenc -qp 90"].map(|s| cq_from(&a(s))), [25, 63, 63, 51]);
        // ビットレートで決めたものは、ビットレートのまま
        let rate = |s: &str| rate_of(&a(s)).map(|r| (r.0, r.1.unwrap_or_default(), r.2.unwrap_or_default()));
        assert_eq!(rate("-c:v av1_amf -rc vbr_peak -b:v 8M -maxrate 12M"), Some(("8M".into(), "12M".into(), String::new())));
        assert_eq!(["-c:v hevc_nvenc -cq 20 -b:v 0", "-c:v libaom-av1 -crf 30 -b:v 4M", "-c:v av1_nvenc", "-c:v h264_nvenc -b:v 0k"].map(rate), [None, None, None, None]);
        // -cq 0 は「自動」
        assert_eq!((rate("-c:v hevc_nvenc -rc vbr -cq 0 -b:v 6M").map(|r| r.0), cq_from(&a("-c:v hevc_nvenc -cq 0"))), (Some("6M".into()), 23));
        let ff = crate::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        // この PC で使えない会社のエンコーダーから。web の AV1 (画質 35) が、前は 23 になっていた
        for enc in ["av1_amf", "av1_qsv", "av1_nvenc"].into_iter().filter(|e| !one_frame_works(&ff, &device_args(&ff, e), e)) {
            let b = if enc == "av1_amf" { Backend::Amf } else if enc == "av1_qsv" { Backend::Qsv } else { Backend::Nvenc };
            let mut args = a("-vf hflip -r 24");
            args.extend(video_args_for("av1", 35, b));
            args.extend(a("-c:a libopus"));
            let (got, note) = ensure_encoder(&ff, &args, 640, 368, "yuv420p");
            assert!(note.is_some() && got[1] != enc && cq_from(&got) == 35, "{enc}: {got:?}");
            assert!(got.ends_with(&a("-vf hflip -r 24 -c:a libopus")), "{got:?}");
        }
        // ビットレートとキーフレームの間隔も。画質の指定は付かない
        if let Some(enc) = ["av1_amf", "av1_qsv", "hevc_amf", "h264_amf"].into_iter().find(|e| !one_frame_works(&ff, &device_args(&ff, e), e)) {
            let (got, note) = ensure_encoder(&ff, &a(&format!("-c:v {enc} -b:v 3M -maxrate 5M -bufsize 6M -g 48 -force_key_frames 0,1 -an")), 640, 368, "yuv420p");
            assert!(note.is_some() && got[1] != enc && rate_of(&got).is_some_and(|r| r.0 == "3M") && !got.iter().any(|x| x == "-crf" || x == "-cq"), "{got:?}");
            assert!(got.ends_with(&a("-g 48 -force_key_frames 0,1 -an")), "{got:?}");
        }
        for enc in ["hevc_nvenc", "av1_nvenc", "h264_nvenc", "hevc_qsv", "h264_qsv", "av1_qsv", "vp9_qsv", "hevc_amf", "h264_amf", "av1_amf", "libsvtav1", "libaom-av1", "libkvazaar", "libvpx-vp9", "libopenh264"] {
            let r = rate_args(enc, &("2M".into(), Some("3M".into()), Some("4M".into())));
            if one_frame_works(&ff, &device_args(&ff, enc), enc) {
                assert!(encoder_works(&ff, &r, 640, 368, "yuv420p"), "{r:?}");
            }
        }
        // 画質と上限の両方: 上限を守れるものには付け、守れないものは、上限の少し下のビットレートで
        assert_eq!([bits("8M"), bits("800k"), bits("5000000"), bits("1.5m"), bits("x")], [Some(8e6), Some(8e5), Some(5e6), Some(1.5e6), None]);
        let cap = cap_of(&a("-c:v hevc_nvenc -rc vbr -cq 19 -b:v 0 -maxrate 50M -bufsize 100M")).unwrap();
        assert_eq!(cap, ("50M".to_string(), Some("100M".to_string())));
        assert_eq!((cap_of(&a("-c:v libaom-av1 -crf 30 -b:v 4M")).unwrap().0, cap_of(&a("-c:v av1_nvenc -cq 30 -b:v 0")), cap_of(&a("-c:v av1_nvenc -b:v 4M -maxrate 5M"))), ("4M".into(), None, None));
        let has = |v: &[String], x: [&str; 2]| v.windows(2).any(|w| w == x);
        for (enc, b) in [("av1_nvenc", Backend::Nvenc), ("libsvtav1", Backend::Cpu), ("libaom-av1", Backend::CpuAom), ("av1_qsv", Backend::Qsv), ("av1_amf", Backend::Amf)] {
            let v = with_cap(video_args_for("av1", 30, b), &cap, (3840, 2160));
            assert!(v[1] == enc && (has(&v, ["-maxrate", "50M"]) || has(&v, ["-b:v", "50M"])) && has(&v, ["-b:v", "37500k"]) == matches!(b, Backend::Qsv | Backend::Amf), "{v:?}");
        }
        // 固定 QP の H.265 は、上限の効く形に。ゆとりのある上限なら、その大きさに十分なビットレートで。SVT-AV1 の上限は 100M まで
        let v = with_cap(video_args_for("hevc", 20, Backend::Nvenc), &cap, (3840, 2160));
        assert!(has(&v, ["-rc", "vbr"]) && has(&v, ["-cq", "20"]) && has(&v, ["-b:v", "0"]) && has(&v, ["-maxrate", "50M"]) && !v.iter().any(|x| x == "-qp"), "{v:?}");
        let v = with_cap(video_args_for("h264", 21, Backend::Amf), &("60M".into(), None), (1920, 1080));
        assert!(has(&v, ["-b:v", "24883k"]) && has(&v, ["-maxrate", "60M"]), "{v:?}");
        let v = with_cap(video_args_for("av1", 24, Backend::Cpu), &("150M".into(), Some("300M".into())), (7680, 4320));
        assert!(has(&v, ["-maxrate", "100M"]) && has(&v, ["-crf", "24"]) && !v.iter().any(|x| x == "-bufsize"), "{v:?}");
        assert!(has(&rate_args("libsvtav1", &("150M".into(), None, None)), ["-b:v", "100M"]) && has(&rate_args("hevc_nvenc", &("150M".into(), None, None)), ["-b:v", "150M"]));
        // 音声の指定を先に書いても、エンコーダーだけが替わる。CPU を選んであれば、CPU のもので（同梱の ffmpeg には x264・x265 がない）
        let (got, note) = ensure_encoder(&ff, &a("-c:a aac -b:a 192k -ar 48000 -c:v libx264 -crf 20 -preset slow -g 30"), 640, 368, "yuv420p");
        if note.is_some() {
            assert!(got[1] == "libopenh264" && has(&got, ["-profile:v", "high"]) && got.ends_with(&a("-g 30 -c:a aac -b:a 192k -ar 48000")) && got.iter().filter(|x| *x == "-c:v").count() == 1, "{got:?}");
        }
        let (got, note) = ensure_encoder(&ff, &a("-an -c:v libx265 -crf 20 -g 15"), 640, 368, "yuv420p");
        if note.is_some() {
            assert!(got[1] == "libkvazaar" && got.iter().any(|x| x.ends_with(",gop=0,period=15")) && got.ends_with(&a("-g 15 -an")), "{got:?}");
            // 4:4:4 を受け取れないので、GPU があれば GPU で。音声を先に書いても、コンテナの指定は残る
            let (got, _) = ensure_encoder(&ff, &a("-c:a aac -c:v libx265 -crf 20 -pix_fmt yuv444p -movflags +faststart -f mp4"), 640, 368, "yuv444p");
            let any = ["hevc_nvenc", "hevc_qsv", "hevc_amf"].iter().any(|e| encoder_works(&ff, &a(&format!("-c:v {e} -pix_fmt yuv444p")), 640, 368, "yuv444p") && keeps_chroma(&ff, e, "yuv444p"));
            assert!((got[1] != "libkvazaar") == any && got.ends_with(&a("-pix_fmt yuv444p -movflags +faststart -f mp4 -c:a aac")), "{got:?}");
        }
        // CPU の H.265 (Kvazaar) は、8 の倍数の大きさしか受け取れない。自分で書いた大きさも合わせる
        for own in ["-vf scale=1000:562", "-s 1000x562"].into_iter().filter(|_| lemonteavideo_core::testsupport::codec_or_skip("libkvazaar")) {
            let mut args = a("-c:v libkvazaar -kvazaar-params preset=ultrafast,qp=30");
            args.extend(a(own));
            assert!(!encoder_works(&ff, &args, 640, 368, "yuv420p"), "{own}: そのままで使えるなら、合わせなくてよい");
            assert_eq!(kvazaar_own_size(&mut args, 640, 368), own.starts_with("-s"));
            assert!(encoder_works(&ff, &args, 640, 368, "yuv420p"), "{args:?}");
        }
        // 頼んだ大きさが 8 の倍数でなくても、自分で書いた大きさの先だけを合わせる（引き伸ばさない）
        if !one_frame_works(&ff, &device_args(&ff, "hevc_amf"), "hevc_amf") && one_frame_works(&ff, &[], "libkvazaar") {
            for (own, want) in [("-s 640x362", "640x360"), ("-vf scale=640:360", "scale=640:360,scale=w=trunc(iw/8)*8:h=trunc(ih/8)*8:flags=lanczos")] {
                let mut args = a("-c:v libkvazaar -b:v 2M");
                args.extend(a(own));
                assert!(kvazaar_own_size(&mut args, 1366, 768) && args.last().unwrap() == want && encoder_works(&ff, &args, 1366, 768, "yuv420p"), "{args:?}");
            }
        }
        // GPU の上で動くフィルターは残さない
        if !one_frame_works(&ff, &device_args(&ff, "av1_amf"), "av1_amf") {
            let (got, _) = ensure_encoder(&ff, &a("-vf hwupload,scale_vulkan=640:368 -c:v av1_amf -an"), 640, 368, "yuv420p");
            assert!(!got.contains(&"-vf".to_string()), "{got:?}");
        }
    }

    /// 使えないエンコーダーを指定したら、同じコーデックの使えるエンコーダーに差し替える（ffmpeg が見つからなければ飛ばす）
    #[test]
    fn falls_back_to_working_encoder() {
        let ff = crate::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        let args = split_args("-c:v h264_nonexistent -cq 23 -c:a aac -b:a 192k -split_encode_mode 2");
        assert!(!encoder_works(&ff, &args, 640, 360, "yuv420p"));
        let (a, note) = ensure_encoder(&ff, &args, 640, 360, "yuv420p");
        let enc = a[a.iter().position(|x| x == "-c:v").unwrap() + 1].clone();
        eprintln!("{enc}: {note:?}");
        assert_ne!(enc, "h264_nonexistent");
        assert!(enc.contains("264"), "{enc}");
        assert!(note.is_some());
        assert!(encoder_works(&ff, &a, 640, 360, "yuv420p"));
        // 音声の指定は残り、NVENC だけの分割エンコードの指定は除く
        assert!(a.windows(2).any(|w| w[0] == "-b:a" && w[1] == "192k"));
        assert!(!a.contains(&"-split_encode_mode".to_string()));
    }

    /// 色差の形式に対応するエンコーダーか（ffmpeg の -h encoder= の対応形式の行から）
    #[test]
    fn chroma_support() {
        use lemonteavideo_core::Chroma::*;
        let kvazaar = "    Supported pixel formats: yuv420p";
        assert!(formats_have_chroma(kvazaar, Yuv420));
        assert!(plain_formats("    Supported pixel formats: vulkan").is_empty());
        assert!(!formats_have_chroma(kvazaar, Yuv422));
        assert!(!formats_have_chroma(kvazaar, Yuv444));
        // NVENC は 4:2:2 を nv16 などで受け取る。GPU の上の形式（cuda など）は数えない
        let nvenc = "    Supported pixel formats: yuv420p nv12 p010le yuv444p p012le nv24 p016le nv16 p210le bgr0 cuda d3d11";
        assert!(formats_have_chroma(nvenc, Yuv422) && formats_have_chroma(nvenc, Yuv444));
        let qsv = "    Supported pixel formats: nv12 p010le qsv bgra";
        assert!(!formats_have_chroma(qsv, Yuv422));
        // 4:2:0 は確かめない（どのエンコーダーも受け取る）
        let ff = crate::builder::find_ffmpeg();
        assert!(keeps_chroma(&ff, "libkvazaar", "yuv420p"));
    }

    /// 10 ビットの形式に対応するエンコーダーか
    #[test]
    fn depth_support() {
        use lemonteavideo_core::Chroma::*;
        let nvenc = "    Supported pixel formats: yuv420p nv12 p010le yuv444p p016le yuv444p16le nv16 p210le bgr0 cuda d3d11";
        assert!(formats_have_depth(nvenc, Yuv420) && formats_have_depth(nvenc, Yuv422) && formats_have_depth(nvenc, Yuv444));
        let x264_8 = "    Supported pixel formats: yuv420p yuvj420p yuv422p yuvj422p yuv444p yuvj444p nv12 nv16 nv21";
        assert!(!formats_have_depth(x264_8, Yuv420));
        let qsv = "    Supported pixel formats: nv12 p010le qsv bgra";
        assert!(formats_have_depth(qsv, Yuv420) && !formats_have_depth(qsv, Yuv422));
        // 8 ビットは確かめない
        let ff = crate::builder::find_ffmpeg();
        assert!(keeps_depth(&ff, "libkvazaar", "yuv420p"));
    }

    /// RGB の入力を受け取るだけのエンコーダー (AMF) を、4:4:4 を保てるとみなさない。RGB のまま書くものは保てる
    #[test]
    fn rgb_input_does_not_mean_full_chroma() {
        use lemonteavideo_core::Chroma::*;
        let amf = "    Supported pixel formats: nv12 yuv420p d3d11 dxva2_vld p010le amf bgr0 rgb0 bgra argb rgba x2bgr10le rgbaf16le";
        assert!(formats_have_chroma(amf, Yuv420) && !formats_have_chroma(amf, Yuv422) && !formats_have_chroma(amf, Yuv444));
        assert!(formats_have_depth(amf, Yuv420) && !formats_have_depth(amf, Yuv444));
        let nvenc = "    Supported pixel formats: yuv420p nv12 p010le yuv444p p016le yuv444p16le bgr0 bgra rgb0 rgba x2rgb10le gbrp cuda d3d11";
        assert!(formats_have_chroma(nvenc, Yuv444) && formats_have_depth(nvenc, Yuv444));
        assert!(formats_have_chroma("    Supported pixel formats: rgb24 argb rgb555be pal8 gray", Yuv444));
    }

    /// NVENC が開けないときは、古い世代の GPU にない機能を外して試す: いちばん上の段階（p7）、H.265 の B フレームの順に
    #[test]
    fn nvenc_steps_down_to_what_the_gpu_can_do() {
        let a = split_args("-c:v hevc_nvenc -preset p5 -bf 2 -b_ref_mode middle -temporal-aq 1 -spatial-aq 1 -cq 18 -c:a aac");
        let used = working_args(a.clone(), |x| !x.windows(2).any(|w| w[0] == "-bf" && w[1] != "0")).unwrap();
        assert_eq!(join_args(&used), "-c:v hevc_nvenc -preset p5 -bf 0 -b_ref_mode disabled -temporal-aq 0 -spatial-aq 1 -cq 18 -c:a aac");
        assert_eq!(working_args(a.clone(), |_| true), Some(a));
        assert_eq!(step_down(&split_args("-c:v h264_nvenc -bf 2")), None);
        assert_eq!(step_down(&split_args("-c:v hevc_nvenc -cq 18")), None);
        // p7 だけが断られるなら、B フレームは残す
        let hevc = video_args_for("hevc", 14, Backend::Nvenc);
        let (used, steps) = working_steps(hevc, |x| !x.iter().any(|a| a == "p7")).unwrap();
        assert!(steps == 1 && join_args(&used).contains("-preset p5 ") && join_args(&used).ends_with("-temporal-aq 1 -bf 2"), "{used:?}");
        // どちらも断られるもの。H.264 の B フレームはそのまま
        let low = |x: &[String]| !x.iter().any(|a| a == "p7") && (x[1] == "h264_nvenc" || !x.windows(2).any(|w| w[0] == "-bf" && w[1] != "0"));
        for (codec, want, n) in [("hevc", "-preset p5 -tune hq -rc constqp -qp 14 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 0 -bf 0", 2), ("h264", "-preset p5 -tune hq -rc vbr -cq 14 -b:v 0 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2", 1)] {
            let a = video_args_for(codec, 14, Backend::Nvenc);
            let (used, steps) = working_steps(a.clone(), low).unwrap();
            assert_eq!((join_args(&used), steps, stepped(a.clone(), steps)), (format!("-c:v {codec}_nvenc {want}"), n, used));
            assert_eq!(working_steps(a, |_| false), None);
        }
    }

    /// Kvazaar は、幅と高さが 8 の倍数でない大きさでも、近い大きさにして書ける
    #[test]
    fn kvazaar_writes_any_size() {
        let a = split_args("-c:v libkvazaar -kvazaar-params preset=medium,qp=20");
        assert_eq!(kvazaar_fit(&a, 1920, 1080, true), None);
        assert_eq!(kvazaar_fit(&a, 1280, 720, true), None);
        assert_eq!((kvazaar_fit(&a, 854, 480, true).unwrap().1, kvazaar_fit(&a, 720, 900, false).unwrap().1), ((856, 480), (720, 896)));
        let b = split_args("-vf hue=s=0 -c:v libkvazaar");
        assert_eq!(join_args(&kvazaar_fit(&b, 854, 480, true).unwrap().0), "-vf hue=s=0,scale=w=856:h=480:flags=lanczos -c:v libkvazaar");
        let ff = crate::builder::find_ffmpeg();
        if encoder_formats(&ff, "libkvazaar").is_none() {
            return;
        }
        assert!(!encoder_works(&ff, &a, 366, 200, "yuv420p"));
        assert!(encoder_works(&ff, &kvazaar_fit(&a, 366, 200, true).unwrap().0, 366, 200, "yuv420p"));
    }
}

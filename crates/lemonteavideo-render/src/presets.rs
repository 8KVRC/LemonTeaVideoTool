//! エンコードプリセット（docs/PLAN.md のコマンドがベース。いずれも音楽用途の音質重視）。

pub struct Preset {
    pub id: &'static str,
    pub description: &'static str,
    pub extension: &'static str,
    pub args: &'static [&'static str],
    /// `-split_encode_mode` を受け付けるか（hevc_nvenc / av1_nvenc）
    pub split_encode: bool,
    /// 解像度を指定しないときの大きさ（None ならタイムラインの大きさ）
    pub default_size: Option<(u32, u32)>,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "master",
        description: nt!("マスター品質 MOV (H.265/HEVC + PCM)。動画サイトへの投稿用やローカル保存用"),
        extension: "mov",
        args: &[
            // 基本の設定 (docs/PLAN.md)。固定 QP (constqp) の画質は -qp で決める (-cq は VBR の目標の画質で、constqp では効かない)
            "-c:v", "hevc_nvenc", "-preset", "p7", "-tune", "hq", "-rc", "constqp", "-qp", "14", "-multipass", "fullres", "-rc-lookahead", "29",
            "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "pcm_s16le",
        ],
        split_encode: true,
        default_size: None,
    },
    Preset {
        id: "legacy",
        description: nt!("レガシーな MP4 (H.264/AVC + AAC)。古い環境でも再生できる"),
        extension: "mp4",
        args: &[
            // 基本の設定から。配る形式なので大きさを抑える VBR (画質の目標 -cq)
            "-c:v", "h264_nvenc", "-profile:v", "high", "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", "21", "-b:v", "0", "-multipass", "fullres",
            "-rc-lookahead", "29", "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "aac", "-b:a", "320k", "-aac_coder", "twoloop",
            "-movflags", "+faststart",
        ],
        split_encode: false,
        default_size: None,
    },
    Preset {
        id: "web",
        description: nt!("Web サイト掲載用 WebM (AV1 + Opus 192kbps)"),
        extension: "webm",
        args: &[
            // 基本の設定から。ビットレートを節約する用途なので VBR (画質の目標 -cq。固定 QP だと 3 倍ほど大きくなる)
            "-c:v", "av1_nvenc", "-preset", "p7", "-tune", "hq", "-rc", "vbr", "-cq", "35", "-b:v", "0", "-multipass", "fullres", "-rc-lookahead", "29",
            "-spatial-aq", "1", "-temporal-aq", "1", "-bf", "2", "-c:a", "libopus", "-b:a", "192k",
        ],
        split_encode: true,
        default_size: None,
    },
    Preset {
        id: "draft",
        description: nt!("確認用の下書き (H.265/HEVC 高速 + AAC、720)"),
        extension: "mp4",
        // 基本の設定から。速さ優先 (p4・先読みや 2 パスなし)
        args: &["-c:v", "hevc_nvenc", "-preset", "p4", "-rc", "vbr", "-cq", "28", "-b:v", "0", "-bf", "2", "-c:a", "aac", "-b:a", "192k"],
        split_encode: true,
        default_size: Some((1280, 720)),
    },
    Preset {
        id: "wav",
        description: nt!("WAV (音声のみ)。映像は書き出さない。4 GB を超えるときは RF64 で書く"),
        extension: "wav",
        // 映像なし (-vn)。音声の深度は書き出しの画面で選ぶ (master と同じ PCM の選択肢)
        args: &["-vn", "-c:a", "pcm_s16le"],
        split_encode: false,
        default_size: None,
    },
];

/// MOV / MP4 の H.265 に `hvc1` の印を付ける（ffmpeg の既定の `hev1` は、iPhone・Mac の標準の再生ソフトが開かない）。
/// 印の指定がもうあれば変えない
pub fn tag_hevc(args: &mut Vec<String>, output: &std::path::Path) {
    let mp4 = lemonteavideo_media::container::output_format(output, args).is_some_and(|f| matches!(f.as_str(), "mov" | "mp4" | "ipod" | "3gp" | "3g2"));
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
            || lemonteavideo_media::coreaudio_aac::is_aac_at_option(&args[i])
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

/// プリセット `p` で選べるエンコーダーの種類（libaom-av1 は AV1 のプリセットだけ）
pub fn backends(p: &Preset) -> Vec<Backend> {
    if is_audio_only(p) {
        // 映像のエンコーダーは使わない (どれを選んでいても同じ)
        return vec![Backend::Nvenc, Backend::Amf, Backend::Qsv, Backend::Cpu];
    }
    Backend::ALL.into_iter().filter(|b| *b != Backend::CpuAom || codec_of(p) == "av1").collect()
}

/// 画面に出すエンコーダーの名前（「CPU (libaom-av1) (非常に遅い)」など）
pub fn backend_label(p: &Preset, b: Backend) -> String {
    let slow = if b == Backend::CpuAom { tr!(" (非常に遅い)") } else { "" };
    format!("{} ({}){slow}", b.label(), encoder_name(p, b))
}

/// プリセットの映像コーデック
fn codec_of(p: &Preset) -> &'static str {
    let v = p.args.iter().position(|a| *a == "-c:v").map(|i| p.args[i + 1]).unwrap_or("");
    if v.starts_with("h264") {
        "h264"
    } else if v.starts_with("av1") {
        "av1"
    } else {
        "hevc"
    }
}

/// プリセットの画質（NVENC の -cq の値。固定 QP のものは -qp の値）
fn cq_of(p: &Preset) -> u32 {
    p.args.iter().position(|a| *a == "-cq" || *a == "-qp").and_then(|i| p.args[i + 1].parse().ok()).unwrap_or(23)
}

/// `backend` で使う映像エンコーダーの名前（この ffmpeg で使えるかは `available` で確かめる）
pub fn encoder_name(p: &Preset, backend: Backend) -> &'static str {
    encoder_name_for(codec_of(p), backend)
}

pub(crate) fn encoder_name_for(codec: &str, backend: Backend) -> &'static str {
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

/// コーデック（h264 / hevc / av1）と NVENC の -cq 相当の画質から、そのエンコーダーの映像の引数を作る
pub(crate) fn video_args_for(codec: &str, cq: u32, backend: Backend) -> Vec<String> {
    let enc = encoder_name_for(codec, backend);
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
    let mut a: Vec<String> = if backend == Backend::Nvenc || is_audio_only(p) { video.to_vec() } else { video_args(p, backend) };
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
            if lemonteavideo_media::coreaudio_aac::available() { vec![("CoreAudio AAC", "aac_at", &["-b:a", "320k"][..]), ff] } else { vec![ff] }
        }
        "aac" => vec![("AAC", "aac", &[][..])],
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
    static ADAPTERS: Mutex<Option<HashMap<PathBuf, Vec<lemonteavideo_media::proxy::Adapter>>>> = Mutex::new(None);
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
    let adapters = ADAPTERS.lock().unwrap().get_or_insert_default().entry(ffmpeg.to_path_buf()).or_insert_with(|| lemonteavideo_media::proxy::d3d11_adapters(ffmpeg)).clone();
    let found = adapter_order(&adapters, vendor).into_iter().map(|i| adapter_args(vendor, i)).find(|dev| one_frame_works(ffmpeg, dev, enc)).unwrap_or_default();
    FOUND.lock().unwrap().get_or_insert_default().insert(key, found.clone());
    found
}

/// `vendor` の GPU を試す順（アダプターの番号。単体の GPU が先）。1 つだけで、それが最初のアダプターなら空（指定しなくても使われる）
fn adapter_order(adapters: &[lemonteavideo_media::proxy::Adapter], vendor: u16) -> Vec<u32> {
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
    lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    cmd.args(dev)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=c=black:s=320x240:r=30:d=0.2", "-frames:v", "1", "-c:v", enc, "-f", "null", "-"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.status().is_ok_and(|s| s.success())
}

/// この PC と ffmpeg で使えるエンコーダーの種類（実際に 1 フレームだけ符号化して確かめる。数秒かかる）
pub fn available(ffmpeg: &std::path::Path, p: &Preset) -> Vec<Backend> {
    if is_audio_only(p) {
        return backends(p);
    }
    backends(p)
        .into_iter()
        .filter(|b| {
            let enc = encoder_name(p, *b);
            one_frame_works(ffmpeg, &device_args(ffmpeg, enc), enc)
        })
        .collect()
}

/// 映像のエンコーダーの引数 `args`（音声などを含んでよい）で、`w` x `h` の 2 フレームを実際に符号化できるか
/// （エンコーダーがない・その GPU がない・その大きさや 4:4:4 に対応しないなどを、書き出しの前に確かめる）
pub fn encoder_works(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> bool {
    // CoreAudio AAC だけの指定（-aac_at_mode など）は、aac_at のない ffmpeg では知らないオプションで失敗するので外す
    let mut args = args.to_vec();
    let mut i = 0;
    while i < args.len() {
        // 映像の入力側のオプション（HDR のマスタリングの情報。書き出しは映像の入力の前へ移す）も、ここでは出力側に置けないので外す
        let input_side = matches!(args[i].as_str(), "-mastering_display" | "-content_light");
        if (lemonteavideo_media::coreaudio_aac::is_aac_at_option(&args[i]) || input_side) && i + 1 < args.len() {
            args.drain(i..i + 2);
        } else {
            i += 1;
        }
    }
    let args = &args[..];
    let mut dev = args.to_vec();
    add_device_args(ffmpeg, &mut dev);
    dev.truncate(dev.len() - args.len());
    let mut cmd = std::process::Command::new(ffmpeg);
    lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    cmd.args(&dev)
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", &format!("color=c=black:s={w}x{h}:r=30"), "-frames:v", "2", "-pix_fmt", pix_fmt])
        .args(args)
        .args(["-an", "-f", "null", "-"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd.status().is_ok_and(|s| s.success())
}

/// AMF の画質の段階を 1 つ下げた引数（high_quality → quality）。high_quality は新しい段階なので、
/// 古い ffmpeg は名前を知らず、GPU やドライバーによっては断られることがある。下げるものがなければ None
fn step_down(args: &[String]) -> Option<Vec<String>> {
    let i = args.windows(2).position(|w| w[0] == "-quality" && w[1] == "high_quality")?;
    let mut a = args.to_vec();
    a[i + 1] = "quality".into();
    Some(a)
}

/// `works` で符号化できる引数。そのままで駄目なら、画質の段階を下げて試す（`step_down`）
pub(crate) fn working_args(args: Vec<String>, works: impl Fn(&[String]) -> bool) -> Option<Vec<String>> {
    if works(&args) {
        return Some(args);
    }
    step_down(&args).filter(|a| works(a))
}

/// 書き出しの前に、引数の映像のエンコーダーが使えるか確かめ、使えなければ同じコーデックの使えるエンコーダー
/// （Intel QSV → AMD AMF → NVIDIA NVENC → CPU の順）に差し替える。差し替えたときは、そのことを知らせる文も返す。
/// プリセットは NVENC を前提にしているので、NVIDIA 以外の PC で既定のまま書き出せるように
/// （画面で選んだエンコーダーが確かめる前に使われたとき、コマンドライン版で既定のプリセットを使ったときなど）
pub fn ensure_encoder(ffmpeg: &std::path::Path, args: &[String], w: u32, h: u32, pix_fmt: &str) -> (Vec<String>, Option<String>) {
    let Some(enc) = args.iter().position(|a| a == "-c:v").and_then(|i| args.get(i + 1)).cloned() else { return (args.to_vec(), None) };
    // GPU のエンコーダーの上限を超える大きさはタイルに分けて書く（`export_tile_grid`）ので、タイルの大きさで確かめる
    let encoder_works = |ffmpeg: &std::path::Path, a: &[String], w: u32, h: u32, pix_fmt: &str| {
        let (tw, th) = crate::export_tile_grid(a, w, h).map_or((w, h), |(c, r)| (w / c, h / r));
        encoder_works(ffmpeg, a, tw, th, pix_fmt)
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
    } else {
        return (args.to_vec(), Some(tf!("映像のエンコーダー {enc} を使えません")));
    };
    let cq = args.iter().position(|a| a == "-cq" || a == "-qp").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(23);
    // 音声などの部分（-c:a か -an から後ろ。custom のコンテナの -f も含む。NVENC だけの分割エンコードの指定は除く）
    let ca = args.iter().position(|a| a == "-c:a" || a == "-an").unwrap_or(args.len());
    let mut rest: Vec<String> = args[ca..].to_vec();
    if let Some(i) = rest.iter().position(|a| a == "-split_encode_mode") {
        rest.drain(i..(i + 2).min(rest.len()));
    }
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let mut cands: Vec<Vec<String>> = [Backend::Qsv, Backend::Amf, Backend::Nvenc, Backend::Cpu].iter().map(|b| video_args_for(family, cq, *b)).collect();
    // 同梱の ffmpeg（LGPL 版）には x264 / x265 がないので、ほかの CPU のエンコーダーも
    let kbps = ((w as u64 * h as u64 * 4) / 1000).max(2000);
    match family {
        "h264" => cands.push(s(&["-c:v", "libopenh264", "-b:v", &format!("{kbps}k"), "-maxrate", &format!("{}k", kbps * 2)])),
        "hevc" => cands.push(s(&["-c:v", "libkvazaar", "-kvazaar-params", &format!("preset=medium,qp={}", cq.saturating_sub(2))])),
        _ => cands.push(s(&["-c:v", "libaom-av1", "-cpu-used", "6", "-row-mt", "1", "-crf", &cq.to_string(), "-b:v", "0"])),
    }
    for v in cands {
        if v[1] == enc {
            continue;
        }
        let mut a = v.clone();
        a.extend(rest.iter().cloned());
        if let Some(a) = working_args(a, |a| encoder_works(ffmpeg, a, w, h, pix_fmt)) {
            let note = tf!("映像のエンコーダー {enc} がこの PC では使えないので、{} で書き出しました", v[1]);
            return (a, Some(note));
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
    formats_have_chroma(&line, want)
}

/// エンコーダーが `pix_fmt`（yuv420p10le など）と同じ色差の間引きの 10 ビット以上の形式を受け取れるか。8 ビットの形式なら確かめない。
/// 受け取れないと ffmpeg は 8 ビットへ黙って変える。対応形式が分からなければ true
pub fn keeps_depth(ffmpeg: &std::path::Path, enc: &str, pix_fmt: &str) -> bool {
    if lemonteavideo_core::BitDepth::from_pix_fmt(pix_fmt) == lemonteavideo_core::BitDepth::Eight {
        return true;
    }
    let Some(line) = encoder_formats(ffmpeg, enc) else { return true };
    formats_have_depth(&line, lemonteavideo_core::Chroma::from_pix_fmt(pix_fmt))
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

/// GPU の上のフレームの形式（cuda・d3d11・qsv など）。色差・深さが分からないので数えない
const HW_FORMATS: [&str; 9] = ["cuda", "cuarray", "d3d11", "d3d12", "dxva2_vld", "qsv", "amf", "vaapi", "vulkan"];

/// 「Supported pixel formats: ...」の行に、色差が `chroma` で 10 ビット以上の形式があるか
fn formats_have_depth(line: &str, chroma: lemonteavideo_core::Chroma) -> bool {
    line.split(':')
        .nth(1)
        .unwrap_or("")
        .split_whitespace()
        .filter(|f| !HW_FORMATS.contains(f))
        .any(|f| lemonteavideo_core::Chroma::from_pix_fmt(f) == chroma && lemonteavideo_core::BitDepth::from_pix_fmt(f) == lemonteavideo_core::BitDepth::Ten)
}

/// `-h encoder=` の「Supported pixel formats: ...」の行に、`want` の色差の形式があるか
fn formats_have_chroma(line: &str, want: lemonteavideo_core::Chroma) -> bool {
    line.split(':').nth(1).unwrap_or("").split_whitespace().filter(|f| !HW_FORMATS.contains(f)).any(|f| lemonteavideo_core::Chroma::from_pix_fmt(f) == want)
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
        use lemonteavideo_media::coreaudio_aac::{Mode, Settings};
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

    /// 使えないエンコーダーを指定したら、同じコーデックの使えるエンコーダーに差し替える（ffmpeg が見つからなければ飛ばす）
    #[test]
    fn falls_back_to_working_encoder() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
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
        assert!(!formats_have_chroma(kvazaar, Yuv422));
        assert!(!formats_have_chroma(kvazaar, Yuv444));
        // NVENC は 4:2:2 を nv16 などで受け取る。GPU の上の形式（cuda など）は数えない
        let nvenc = "    Supported pixel formats: yuv420p nv12 p010le yuv444p p012le nv24 p016le nv16 p210le bgr0 cuda d3d11";
        assert!(formats_have_chroma(nvenc, Yuv422) && formats_have_chroma(nvenc, Yuv444));
        let qsv = "    Supported pixel formats: nv12 p010le qsv bgra";
        assert!(!formats_have_chroma(qsv, Yuv422));
        // 4:2:0 は確かめない（どのエンコーダーも受け取る）
        let ff = lemonteavideo_media::builder::find_ffmpeg();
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
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        assert!(keeps_depth(&ff, "libkvazaar", "yuv420p"));
    }

}

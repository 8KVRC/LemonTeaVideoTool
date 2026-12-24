//! 書き出しの形式「custom」: 同梱の ffmpeg が持つコンテナ（muxer）と映像・音声のエンコーダーから自由に選ぶ。
//!
//! - 一覧は実行時に ffmpeg から取る（`-muxers`・`-h muxer=`・`-encoders`）。コンテナは、映像を入れられ（既定の映像
//!   コーデックがある）、拡張子があり、装置でないものだけ（書き出しは必ず映像を送るため）
//! - CoreAudio AAC は ffmpeg の `-encoders` に出ない（Windows では CoreAudio の DLL で先に符号化する）ので、使える PC では
//!   `aac_at` として音声の一覧に足す
//! - 組み合わせが合うかは、実際に ffmpeg で 2 フレームを一時ファイルに書き出して確かめる（`check`）
//! - 引数は `-c:v 映像 [映像の引数] (-c:a 音声 [音声の引数] | -an) [-strict experimental] -f コンテナ`。
//!   解像度・色差・ビット深度・色情報・チャプターは、ほかの形式と同じくアプリが付ける

use crate::presets::{self, Backend};
use std::path::Path;
use std::process::{Command, Stdio};

/// 書き出せるコンテナ（ffmpeg の muxer）
#[derive(Clone, Debug, PartialEq)]
pub struct Muxer {
    /// `-f` の名前（matroska など）
    pub name: String,
    pub long_name: String,
    /// 拡張子（最初が既定）
    pub extensions: Vec<String>,
}

impl Muxer {
    pub fn ext(&self) -> &str {
        self.extensions.first().map(|s| s.as_str()).unwrap_or("")
    }
}

/// エンコーダー（ffmpeg の encoder）
#[derive(Clone, Debug, PartialEq)]
pub struct Encoder {
    pub name: String,
    pub long_name: String,
    /// 試験的なエンコーダー（`-strict experimental` が要る）
    pub experimental: bool,
}

/// この ffmpeg で選べるもの
#[derive(Clone, Debug, Default)]
pub struct Caps {
    pub muxers: Vec<Muxer>,
    pub video: Vec<Encoder>,
    pub audio: Vec<Encoder>,
}

impl Caps {
    pub fn muxer(&self, name: &str) -> Option<&Muxer> {
        self.muxers.iter().find(|m| m.name == name)
    }

    pub fn experimental(&self, enc: &str) -> bool {
        self.video.iter().chain(&self.audio).any(|e| e.name == enc && e.experimental)
    }
}

/// 初期のコンテナ
pub const DEFAULT_MUXER: &str = "matroska";
pub const DEFAULT_EXT: &str = "mkv";
/// CoreAudio AAC（ffmpeg の一覧にはない。書き出しの側で CoreAudio の DLL で符号化する）
pub const COREAUDIO_AAC: &str = "aac_at";

fn ffmpeg_cmd(ffmpeg: &Path) -> Command {
    let mut cmd = Command::new(ffmpeg);
    cmd.stdin(Stdio::null());
    lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn stdout_of(ffmpeg: &Path, args: &[&str]) -> String {
    ffmpeg_cmd(ffmpeg).args(args).stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// この ffmpeg で選べるコンテナとエンコーダーを調べる（muxer ごとに `-h muxer=` を並行して呼ぶ。数秒かかる）
pub fn list(ffmpeg: &Path) -> Caps {
    let names = parse_muxers(&stdout_of(ffmpeg, &["-hide_banner", "-muxers"]));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let found = std::sync::Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 16);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((name, long)) = names.get(i) else { break };
                if let Some(ext) = parse_muxer_help(&stdout_of(ffmpeg, &["-hide_banner", "-h", &format!("muxer={name}")])) {
                    found.lock().unwrap().push(Muxer { name: name.clone(), long_name: long.clone(), extensions: ext });
                }
            });
        }
    });
    let mut muxers = found.into_inner().unwrap();
    muxers.sort_by(|a, b| a.name.cmp(&b.name));
    let (video, mut audio) = parse_encoders(&stdout_of(ffmpeg, &["-hide_banner", "-encoders"]));
    if lemonteavideo_media::coreaudio_aac::available() {
        let at = audio.iter().position(|e| e.name == "aac").map(|i| i + 1).unwrap_or(0);
        audio.insert(at, Encoder { name: COREAUDIO_AAC.into(), long_name: "CoreAudio AAC".into(), experimental: false });
    }
    Caps { muxers, video, audio }
}

/// `-muxers` の出力から、書き出せる（E）・装置でない（d なし）ものの (名前, 説明)
fn parse_muxers(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut body = false;
    for l in text.lines() {
        if l.trim_start().starts_with("---") {
            body = true;
            continue;
        }
        if !body {
            continue;
        }
        let t = l.trim_start();
        let Some((flags, rest)) = t.split_once(char::is_whitespace) else { continue };
        if !flags.contains('E') || flags.contains('d') {
            continue;
        }
        let rest = rest.trim_start();
        let (name, long) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        // 「mov,mp4,...」のように 1 行に複数の名前があれば、それぞれ
        for n in name.split(',') {
            out.push((n.to_string(), long.trim().to_string()));
        }
    }
    out
}

/// `-h muxer=` の出力から拡張子。映像を入れられない（既定の映像コーデックがない）・拡張子がないものは None
fn parse_muxer_help(text: &str) -> Option<Vec<String>> {
    let field = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim().trim_end_matches('.').to_string()));
    let video = field("Default video codec:")?;
    if video.is_empty() || video == "none" {
        return None;
    }
    let ext: Vec<String> = field("Common extensions:")?.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    (!ext.is_empty()).then_some(ext)
}

/// `-encoders` の出力から (映像, 音声) のエンコーダー
fn parse_encoders(text: &str) -> (Vec<Encoder>, Vec<Encoder>) {
    let (mut v, mut a) = (Vec::new(), Vec::new());
    let mut body = false;
    for l in text.lines() {
        if l.trim_start().starts_with("------") {
            body = true;
            continue;
        }
        if !body {
            continue;
        }
        let t = l.trim_start();
        let Some((flags, rest)) = t.split_once(char::is_whitespace) else { continue };
        if flags.len() != 6 {
            continue;
        }
        let rest = rest.trim_start();
        let (name, long) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let e = Encoder { name: name.to_string(), long_name: long.trim().to_string(), experimental: flags.as_bytes()[3] == b'X' };
        match flags.as_bytes()[0] {
            b'V' => v.push(e),
            b'A' => a.push(e),
            _ => {}
        }
    }
    (v, a)
}

/// 初期の映像のエンコーダー: AV1 の使えるエンコーダーのうち最初のもの（ハードウェア NVENC → AMF → QSV → CPU (SVT-AV1) の順。
/// `avail` は AV1 のプリセット (web) で使えると確かめたもの）。どれも使えなければ SVT-AV1
pub fn default_video(avail_av1: &[Backend]) -> &'static str {
    let web = presets::find("web").expect("web のプリセット");
    avail_av1.iter().find(|b| **b != Backend::CpuAom).map(|b| presets::encoder_name(web, *b)).unwrap_or("libsvtav1")
}

/// エンコーダーの名前から (コーデック, 種類)。プリセットで使うエンコーダー（NVENC・AMF・QSV・x264・x265・SVT-AV1・libaom-av1）だけ
fn known_video(enc: &str) -> Option<(&'static str, Backend)> {
    for codec in ["h264", "hevc", "av1"] {
        for b in Backend::ALL {
            if b == Backend::CpuAom && codec != "av1" {
                continue;
            }
            if presets::encoder_name_for(codec, b) == enc {
                return Some((codec, b));
            }
        }
    }
    None
}

/// 映像の推奨の引数（`-c:v` の後ろ）。プリセットで使うエンコーダーは画質を決める引数（NVENC の -cq・-qp と同じくらいの画質。
/// H.264 は legacy と同じ 21、HEVC は master と同じ 14、AV1 は 24）。それ以外は空（エンコーダーの既定）
pub fn recommended_video_args(enc: &str) -> String {
    let Some((codec, b)) = known_video(enc) else { return String::new() };
    let cq = match codec {
        "h264" => 21,
        "hevc" => 14,
        _ => 24,
    };
    let a = presets::video_args_for(codec, cq, b);
    presets::join_args(&a[2.min(a.len())..])
}

/// 音声の推奨の引数（`-c:a` の後ろ）。非可逆の主な形式だけビットレートを決める。それ以外は空（エンコーダーの既定）
pub fn recommended_audio_args(enc: &str) -> &'static str {
    match enc {
        "aac" => "-b:a 320k -aac_coder twoloop",
        "aac_mf" | "libmp3lame" => "-b:a 320k",
        "libopus" | "opus" => "-b:a 192k",
        "libvorbis" | "vorbis" => "-q:a 8",
        "ac3" | "eac3" => "-b:a 640k",
        _ => "",
    }
}

/// 「PCM (タイムラインに合わせる)」のコーデック: 音声の内部処理の型のまま（32-bit float → pcm_f32le、64-bit float → pcm_f64le）。
/// ビットパーフェクトは書き出しの側で素材と同じ深度の PCM にする（ここでは 24 ビット）
pub fn timeline_pcm(p: lemonteavideo_core::AudioProcessing) -> &'static str {
    match p {
        lemonteavideo_core::AudioProcessing::Float32 => "pcm_f32le",
        lemonteavideo_core::AudioProcessing::Float64 => "pcm_f64le",
        lemonteavideo_core::AudioProcessing::BitPerfect => "pcm_s24le",
    }
}

/// 音声の選び方
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Audio {
    /// PCM（タイムラインの音声の内部処理に合わせた形式。`timeline_pcm`）
    TimelinePcm,
    /// エンコーダーを指定（`-c:a`）
    Encoder(String),
}

/// custom の ffmpeg の引数を組み立てる。`audio` は (エンコーダー, 引数)。None なら音声なし。`experimental` は `-strict experimental` を付けるか
pub fn build(muxer: &str, video: &str, video_args: &[String], audio: Option<(&str, &[String])>, experimental: bool) -> Vec<String> {
    let mut a = vec!["-c:v".to_string(), video.to_string()];
    a.extend(video_args.iter().cloned());
    match audio {
        Some((enc, args)) => {
            a.extend(["-c:a".to_string(), enc.to_string()]);
            a.extend(args.iter().cloned());
        }
        None => a.push("-an".to_string()),
    }
    if experimental && !a.iter().any(|x| x == "-strict" || x == "-strict:v" || x == "-strict:a") {
        a.extend(["-strict".to_string(), "experimental".to_string()]);
    }
    a.extend(["-f".to_string(), muxer.to_string()]);
    a
}

/// 組み合わせを実際に確かめる: `args`（`build` の結果）で、`w` x `h`・`pix_fmt` の映像 2 フレームと、`rate` Hz・`channels` ch の
/// 無音を一時ファイル（拡張子 `ext`）に書き出せるか。書き出せなければ ffmpeg のエラーの最後の行
/// CoreAudio AAC は ffmpeg が知らないので、コンテナに入るかだけ FFmpeg の AAC で確かめる（同じ AAC のビットストリーム）
pub fn check(ffmpeg: &Path, args: &[String], ext: &str, w: u32, h: u32, pix_fmt: &str, rate: u32, channels: u32) -> Result<(), String> {
    let mut args = args.to_vec();
    if let Some(i) = args.windows(2).position(|x| x[0] == "-c:a" && x[1] == COREAUDIO_AAC) {
        args[i + 1] = "aac".into();
        let mut j = 0;
        while j < args.len() {
            if (lemonteavideo_media::coreaudio_aac::is_aac_at_option(&args[j]) || args[j] == "-q:a") && j + 1 < args.len() {
                args.drain(j..j + 2);
            } else {
                j += 1;
            }
        }
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lemonteavideo-check-{}-{n}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let out = dir.join(format!("check.{}", if ext.is_empty() { "bin" } else { ext }));
    let layout = match channels {
        1 => "mono".to_string(),
        2 => "stereo".to_string(),
        n => format!("{n}c"),
    };
    // GPU のエンコーダーの上限を超える大きさはタイルに分けて書く（`export_tile_grid`）ので、タイルの大きさで確かめる
    let (w, h) = crate::export_tile_grid(&args, w, h).map_or((w, h), |(c, r)| (w / c, h / r));
    let mut dev = args.clone();
    crate::presets::add_device_args(ffmpeg, &mut dev);
    dev.truncate(dev.len() - args.len());
    let r = ffmpeg_cmd(ffmpeg)
        .args(&dev)
        .args(["-hide_banner", "-y", "-loglevel", "error", "-f", "lavfi", "-i", &format!("color=c=gray:s={w}x{h}:r=30")])
        .args(["-f", "lavfi", "-t", "0.1", "-i", &format!("anullsrc=r={rate}:cl={layout}")])
        .args(["-map", "0:v", "-map", "1:a", "-frames:v", "2", "-pix_fmt", pix_fmt])
        .args(&args)
        .arg(&out)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();
    let _ = std::fs::remove_dir_all(&dir);
    match r {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr);
            // 最後の「Error opening output files」などより、原因を書いた行を先に
            let lines: Vec<&str> = e.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with("Svt[")).collect();
            let cause = lines.iter().find(|l| !l.starts_with("Error opening output") && !l.starts_with("Conversion failed")).or(lines.last()).copied().unwrap_or("");
            Err(if cause.is_empty() { tf!("ffmpeg が失敗しました ({})", o.status) } else { strip_context(cause).to_string() })
        }
        Err(e) => Err(tf!("ffmpeg を起動できません: {e}")),
    }
}

/// ffmpeg のログの行の頭の「[webm @ 000001cd...] 」を外す
fn strip_context(l: &str) -> &str {
    match (l.starts_with('['), l.find("] ")) {
        (true, Some(i)) => &l[i + 2..],
        _ => l,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_lists() {
        let m = "Formats:\n D.. = Demuxing supported\n .E. = Muxing supported\n ..d = Is a device\n ---\n  E  3g2             3GP2 (3GPP2 file format)\n D   aa              Audible AA\n  E  matroska        Matroska\n DEd dshow           DirectShow capture\n  E  mov,mp4         QuickTime\n";
        let names: Vec<String> = parse_muxers(m).into_iter().map(|x| x.0).collect();
        assert_eq!(names, ["3g2", "matroska", "mov", "mp4"]);
        let mkv = "Muxer matroska [Matroska]:\n    Common extensions: mkv.\n    Mime type: video/x-matroska.\n    Default video codec: mpeg4.\n    Default audio codec: vorbis.\n";
        assert_eq!(parse_muxer_help(mkv), Some(vec!["mkv".to_string()]));
        let wav = "Muxer wav [WAV]:\n    Common extensions: wav.\n    Default audio codec: pcm_s16le.\n";
        assert_eq!(parse_muxer_help(wav), None, "映像を入れられない");
        let null = "Muxer null [raw null video]:\n    Default video codec: wrapped_avframe.\n";
        assert_eq!(parse_muxer_help(null), None, "拡張子がない");
        let img = "    Common extensions: bmp,dpx,png.\n    Default video codec: mjpeg.\n";
        assert_eq!(parse_muxer_help(img).unwrap(), ["bmp", "dpx", "png"]);
        let e = "Encoders:\n V..... = Video\n ------\n V....D libaom-av1           libaom AV1 (codec av1)\n A..X.D opus                 Opus\n A....D pcm_f32le            PCM 32-bit\n S..... ass                  ASS\n";
        let (v, a) = parse_encoders(e);
        assert_eq!(v.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["libaom-av1"]);
        assert_eq!(a.iter().map(|x| (x.name.as_str(), x.experimental)).collect::<Vec<_>>(), [("opus", true), ("pcm_f32le", false)]);
    }

    #[test]
    fn build_args() {
        let v = presets::split_args("-preset 6 -crf 24");
        let pcm: Vec<String> = vec![];
        let a = build("matroska", "libsvtav1", &v, Some(("pcm_f32le", &pcm)), false);
        assert_eq!(a.join(" "), "-c:v libsvtav1 -preset 6 -crf 24 -c:a pcm_f32le -f matroska");
        let a = build("mp4", "libopenh264", &[], None, true);
        assert_eq!(a.join(" "), "-c:v libopenh264 -an -strict experimental -f mp4");
        // 手で -strict を書いていれば足さない
        let a = build("ogg", "libtheora", &[], Some(("opus", &presets::split_args("-strict -2"))), true);
        assert_eq!(a.iter().filter(|x| *x == "-strict").count(), 1);
    }

    #[test]
    fn defaults() {
        assert_eq!(default_video(&[Backend::Nvenc, Backend::Cpu]), "av1_nvenc");
        assert_eq!(default_video(&[Backend::Qsv, Backend::Cpu, Backend::CpuAom]), "av1_qsv");
        assert_eq!(default_video(&[Backend::Cpu, Backend::CpuAom]), "libsvtav1");
        assert_eq!(default_video(&[]), "libsvtav1");
        assert_eq!(recommended_video_args("av1_nvenc"), "-preset p7 -tune hq -rc vbr -cq 24 -b:v 0 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2");
        assert_eq!(recommended_video_args("libsvtav1"), "-preset 6 -crf 24");
        assert_eq!(recommended_video_args("hevc_nvenc"), "-preset p7 -tune hq -rc constqp -qp 14 -multipass fullres -rc-lookahead 29 -spatial-aq 1 -temporal-aq 1 -bf 2");
        assert!(recommended_video_args("libaom-av1").starts_with("-crf 24 "));
        assert_eq!(recommended_video_args("ffv1"), "");
        assert_eq!(timeline_pcm(lemonteavideo_core::AudioProcessing::Float32), "pcm_f32le");
        assert_eq!(timeline_pcm(lemonteavideo_core::AudioProcessing::Float64), "pcm_f64le");
    }

    /// 同梱の ffmpeg で: 一覧に初期選択（matroska・AV1・PCM）があり、組み合わせの確認が ffmpeg の動きどおり（ffmpeg がなければ飛ばす）
    #[test]
    fn list_and_check_with_ffmpeg() {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        let caps = list(&ff);
        let mkv = caps.muxer("matroska").expect("matroska");
        assert_eq!(mkv.ext(), "mkv");
        assert!(caps.muxer("mp4").is_some() && caps.muxer("mov").is_some() && caps.muxer("webm").is_some());
        assert!(caps.muxer("wav").is_none(), "映像を入れられないコンテナは出さない");
        assert!(caps.video.iter().any(|e| e.name == "libsvtav1") && caps.video.iter().any(|e| e.name == "ffv1"));
        assert!(caps.audio.iter().any(|e| e.name == "pcm_f32le") && caps.audio.iter().any(|e| e.name == "flac"));
        assert!(caps.audio.iter().any(|e| e.name == "opus" && e.experimental));
        let none: Vec<String> = vec![];
        let ok = build("matroska", "libsvtav1", &presets::split_args(&recommended_video_args("libsvtav1")), Some(("pcm_f32le", &none)), false);
        assert_eq!(check(&ff, &ok, "mkv", 320, 240, "yuv420p10le", 48000, 2), Ok(()));
        // WebM に PCM は入らない（ffmpeg の理由の行を返す）
        let bad = build("webm", "libsvtav1", &none, Some(("pcm_s16le", &none)), false);
        let e = check(&ff, &bad, "webm", 320, 240, "yuv420p", 48000, 2).unwrap_err();
        assert!(e.contains("WebM") && !e.starts_with('['), "{e}");
        // MOV に AV1 は入らない
        let bad = build("mov", "libsvtav1", &none, Some(("pcm_s16le", &none)), false);
        assert!(check(&ff, &bad, "mov", 320, 240, "yuv420p", 48000, 2).unwrap_err().contains("av1"));
        // この ffmpeg では MP4 に PCM が入る（ffmpeg の実際の動きで判定する）
        let pcm_mp4 = build("mp4", "libsvtav1", &none, Some(("pcm_f32le", &none)), false);
        eprintln!("mp4 + pcm_f32le: {:?}", check(&ff, &pcm_mp4, "mp4", 320, 240, "yuv420p", 48000, 2));
        // 音声なし
        let an = build("mp4", "libsvtav1", &none, None, false);
        assert_eq!(check(&ff, &an, "mp4", 320, 240, "yuv420p", 48000, 2), Ok(()));
        // 存在しないエンコーダー
        let x = build("matroska", "no_such_encoder", &none, None, false);
        assert!(check(&ff, &x, "mkv", 320, 240, "yuv420p", 48000, 2).unwrap_err().contains("no_such_encoder"));
        // CoreAudio AAC は FFmpeg の AAC で確かめる（MP4 に入る）
        let at = build("mp4", "libsvtav1", &none, Some((COREAUDIO_AAC, &presets::split_args("-aac_at_mode vbr -q:a 2"))), false);
        assert_eq!(check(&ff, &at, "mp4", 320, 240, "yuv420p", 48000, 2), Ok(()));
    }
    /// custom の引数で実際に書き出す: 初期選択 (MKV・この PC で使える AV1・PCM 32-bit float)、MP4・SVT-AV1・Opus、
    /// WebM・SVT-AV1・音声なし。出力の映像・音声のコーデックを確かめる（ffmpeg がなければ飛ばす）
    #[test]
    fn export_custom_combinations() {
        use lemonteavideo_core::command::Command;
        use lemonteavideo_core::{Project, Rational};
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        if !ff.exists() {
            return;
        }
        let st = lemonteavideo_core::SequenceSettings { width: 320, height: 180, frame_rate: Rational::integer(30), ..Default::default() };
        let mut ed = lemonteavideo_core::Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let text = lemonteavideo_core::ClipSource::Text { text: "custom".into(), style: Default::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::new(1, 2), link: None }).unwrap();
        let web = presets::find("web").unwrap();
        let av1 = default_video(&presets::available(&ff, web));
        let none: Vec<String> = vec![];
        let opus = presets::split_args(recommended_audio_args("libopus"));
        let pcm = timeline_pcm(lemonteavideo_core::AudioProcessing::Float32);
        let cases: [(&str, &str, &str, Option<(&str, &[String])>, Option<&str>); 3] = [
            ("matroska", "mkv", av1, Some((pcm, &none)), Some("pcm_f32le")),
            ("mp4", "mp4", "libsvtav1", Some(("libopus", &opus)), Some("opus")),
            ("webm", "webm", "libsvtav1", None, None),
        ];
        for (muxer, ext, venc, audio, want_audio) in cases {
            let args = build(muxer, venc, &presets::split_args(&recommended_video_args(venc)), audio, false);
            assert_eq!(check(&ff, &args, ext, 320, 180, "yuv420p", 48000, 2), Ok(()), "{args:?}");
            let out = std::env::temp_dir().join(format!("lemonteavideo-test-custom-{}.{ext}", std::process::id()));
            let spec = crate::ExportSpec {
                timeline_id: s.clone(),
                output: out.clone(),
                ffmpeg: ff.clone(),
                encoder_args: args.clone(),
                range: None,
                size: None,
                use_proxy: false,
                decode: lemonteavideo_media::vram::DecodeMode::Cpu,
                cancel: None,
                chroma: None,
                bit_depth: None,
                chapters: true,
                gpu: None,
                frame_rate: None,
            };
            let r = crate::export(&ed.project, &spec, |_| {}).unwrap();
            let info = lemonteavideo_media::probe::probe(&out).unwrap();
            eprintln!("{muxer} {venc}: {:?} {:?} {:?}", info.video.as_ref().map(|v| &v.codec), info.audio.iter().map(|a| &a.codec).collect::<Vec<_>>(), r.encoder_note);
            assert_eq!(info.video.unwrap().codec, "av1", "{args:?}");
            assert_eq!(info.audio.first().map(|a| a.codec.as_str()), want_audio, "{args:?}");
            let _ = std::fs::remove_file(&out);
        }
    }
}

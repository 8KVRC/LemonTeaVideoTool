//! ffmpeg のエンコーダーの一覧と、標準の引数。動画編集の書き出しの「custom」(render の `custom`) と「変換」のカスタムで使う。

use crate::codecs::{Codec, CpuJob, Quality};
use crate::formats::AudioFormat;
use crate::presets::{self, Backend};
use lemonteavideo_core::Rational;
use std::path::Path;
use std::process::{Command, Stdio};

/// CoreAudio AAC（ffmpeg の一覧にはない。書き出しの側で CoreAudio の DLL で符号化する）
pub const COREAUDIO_AAC: &str = "aac_at";

/// エンコーダー（ffmpeg の encoder）
#[derive(Clone, Debug, PartialEq)]
pub struct Encoder {
    pub name: String,
    pub long_name: String,
    /// 試験的なエンコーダー（`-strict experimental` が要る）
    pub experimental: bool,
}

pub fn ffmpeg_cmd(ffmpeg: &Path) -> Command {
    let mut cmd = Command::new(ffmpeg);
    cmd.stdin(Stdio::null());
    crate::ffmpeg_exe::avoid_kvazaar_crash(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

pub fn stdout_of(ffmpeg: &Path, args: &[&str]) -> String {
    ffmpeg_cmd(ffmpeg).args(args).stderr(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// `-encoders` の出力から (映像, 音声) のエンコーダー
pub fn parse_encoders(text: &str) -> (Vec<Encoder>, Vec<Encoder>) {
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
    if lemonteavideo_core::edition::LEGACY {
        return "libopenh264";
    }
    let web = presets::find("web").expect("web のプリセット");
    avail_av1.iter().find(|b| **b != Backend::CpuAom).map(|b| presets::encoder_name(web, *b)).unwrap_or("libsvtav1")
}

/// エンコーダーの名前から (コーデック, 種類)。プリセットで使うエンコーダー（NVENC・AMF・QSV・x264・x265・SVT-AV1・libaom-av1・libvpx-vp9）だけ
fn known_video(enc: &str) -> Option<(&'static str, Backend)> {
    ["h264", "hevc", "av1", "vp9"].into_iter().flat_map(|c| presets::backends_for(c).iter().map(move |b| (c, *b))).find(|(c, b)| presets::encoder_name_for(c, *b) == enc)
}

/// 映像の推奨の引数（`-c:v` の後ろ）。プリセットで使うエンコーダーは画質を決める引数（NVENC の -cq・-qp と同じくらいの画質。
/// H.264 は legacy と同じ 21、HEVC は master と同じ 14、AV1 は 24、VP9 は「変換」のカスタムと同じ）。それ以外は空（エンコーダーの既定）
pub fn recommended_video_args(enc: &str) -> String {
    let Some((codec, b)) = known_video(enc) else { return String::new() };
    let cq = match codec {
        "h264" => 21,
        "hevc" => 14,
        "vp9" => Codec::Vp9.quality(Quality::Standard),
        _ => 24,
    };
    let a = presets::video_args_for(codec, cq, b);
    presets::join_args(&a[2.min(a.len())..])
}

/// 映像の形式 `c` を選んだときのエンコーダー。GPU で作れる形式は、`avail` (その形式のプリセット `preset_of` で使えると確かめたもの。まだなら None) から
pub fn encoder_for(c: Codec, avail: Option<&[Backend]>) -> String {
    let Some(p) = preset_of(c) else {
        return standard(c, "", (640, 360), Rational::integer(30)).map(|a| a[1].clone()).unwrap_or_default();
    };
    if lemonteavideo_core::edition::LEGACY {
        // GPU も SVT-AV1 もない版
        return match c {
            Codec::Av1 => "libaom-av1",
            Codec::Hevc => "libkvazaar",
            _ => "libopenh264",
        }
        .into();
    }
    match avail.map(|a| a.iter().find(|b| **b != Backend::CpuAom)) {
        None => presets::encoder_name(p, Backend::Nvenc),
        Some(Some(b)) => presets::encoder_name(p, *b),
        // GPU も x264・x265 もない: 同梱の ffmpeg にあるもの
        Some(None) => match c {
            Codec::H264 => "libopenh264",
            Codec::Hevc => "libkvazaar",
            _ => "libsvtav1",
        },
    }
    .to_string()
}

/// GPU で作れる形式の、プリセット (使えるエンコーダーを調べたもの)
pub fn preset_of(c: Codec) -> Option<&'static presets::Preset> {
    presets::find(match c {
        Codec::H264 => "legacy",
        Codec::Hevc => "master",
        Codec::Av1 => "web",
        _ => return None,
    })
}

/// GPU で作らない形式の、標準の画質の引数 (「変換」のカスタムと同じ。`-c:v` から)
fn standard(c: Codec, ext: &str, size: (u32, u32), rate: Rational) -> Option<Vec<String>> {
    CpuJob { codec: c, ext, size, rate, seconds: 0.0, cq: c.quality(Quality::Standard), player: false, cap: None }.args(false)
}

/// `recommended_video_args` に、大きさ `size` と 1 秒のコマの数 `rate` でも決まるもの (古い形式の最大ビットレート、画質を固定できないエンコーダーの
/// ビットレート) を足したもの。`ext` は出力の拡張子
pub fn video_args_for(enc: &str, ext: &str, size: (u32, u32), rate: Rational) -> String {
    let kbps = crate::sites::enough_bps(size.0, size.1, rate.as_f64()) / 1000;
    match enc {
        "libopenh264" => return format!("-profile:v high -b:v {}k -maxrate {}k", kbps * 17 / 10, kbps * 34 / 10),
        // 幅と高さが 8 の倍数でないと開けないので、いちばん近い大きさにするフィルターも付ける（`presets::kvazaar_fit` と同じ）
        "libkvazaar" => {
            let (w, h) = crate::proxy::kvazaar_size(size);
            let fit = if (w, h) == size { String::new() } else { format!(" -vf scale=w={w}:h={h}:flags=lanczos") };
            return format!("-b:v {kbps}k{fit}");
        }
        _ => {}
    }
    match Codec::from_encoder(enc).filter(|c| c.on_cpu()).and_then(|c| standard(c, ext, size, rate)) {
        Some(mut a) if a[1] == enc => {
            // コマの数は、書き出しの側で付ける
            if let Some(i) = a.iter().position(|x| x == "-r") {
                a.drain(i..i + 2);
            }
            presets::join_args(&a[2..])
        }
        _ => recommended_video_args(enc),
    }
}

/// 音声の形式 `f` を選んだときのエンコーダー (AAC は、CoreAudio AAC が使えればそちら)
pub fn sound_encoder(f: AudioFormat) -> &'static str {
    match f {
        AudioFormat::Opus => "libopus",
        AudioFormat::Aac if crate::coreaudio_aac::available() => COREAUDIO_AAC,
        AudioFormat::Aac => "aac",
        AudioFormat::Flac => "flac",
        AudioFormat::Wav => "pcm_s16le",
        AudioFormat::Vorbis => "libvorbis",
        AudioFormat::Wma => "wmav2",
        AudioFormat::Mp3 => "libmp3lame",
        AudioFormat::Mp2 => "mp2",
    }
}

/// 音声の推奨の引数（`-c:a` の後ろ）。非可逆の主な形式だけビットレートを決める。それ以外は空（エンコーダーの既定）
/// 音声・映像のエンコーダー `enc` が作るコーデックの名前（`libmp3lame` → `mp3`。同梱の FFmpeg にないものは名前から）
pub fn codec_of(enc: &str) -> String {
    crate::init();
    match ffmpeg_next::encoder::find_by_name(enc) {
        Some(c) => c.id().name().to_string(),
        None if enc.contains("aac") => "aac".into(),
        None => enc.trim_start_matches("lib").split('_').next().unwrap_or(enc).into(),
    }
}

pub fn recommended_audio_args(enc: &str) -> &'static str {
    match enc {
        "aac" => "-b:a 320k -aac_coder twoloop",
        "aac_mf" | "libmp3lame" | "wmav2" => "-b:a 320k",
        "mp2" => "-b:a 384k",
        "libopus" | "opus" => "-b:a 192k",
        // 44.1・48 kHz のステレオで 320 kbps の設定と同じ
        "libvorbis" | "vorbis" => "-q:a 9",
        "flac" => "-compression_level 12",
        "ac3" | "eac3" => "-b:a 640k",
        _ => "",
    }
}

/// この ffmpeg の (映像, 音声) のエンコーダー
pub fn list(ffmpeg: &Path) -> (Vec<Encoder>, Vec<Encoder>) {
    parse_encoders(&stdout_of(ffmpeg, &["-hide_banner", "-encoders"]))
}

impl Encoder {
    /// 一覧の表示（試験的なものは印を付ける）
    pub fn label(&self) -> String {
        format!("{}  {}{}", self.name, self.long_name, if self.experimental { tr!(" (試験的)") } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kvazaar は、幅と高さが 8 の倍数のものだけを受け取る
    #[test]
    fn kvazaar_gets_a_size_it_can_open() {
        let a = |w, h| video_args_for("libkvazaar", "mp4", (w, h), Rational::integer(30));
        assert!(a(854, 480).ends_with("k -vf scale=w=856:h=480:flags=lanczos") && a(426, 240).contains("scale=w=424:h=240"), "{}", a(854, 480));
        assert!(!a(640, 480).contains("-vf") && !a(1920, 1080).is_empty());
    }
}

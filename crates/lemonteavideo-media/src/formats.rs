//! 「変換」と、動画編集の書き出しで共通の、形式の一覧と音声の引数: コンテナ (`VIDEO_FORMATS`)・音声の形式 (`AudioFormat`)・
//! コンテナと映像と音声の決まった組み合わせ (`Combo`。「小さくして保存」「どこでも再生」と、書き出しの web・legacy)。
//! 映像の形式は `codecs`。どちらか片方だけを変えない。

use crate::codecs::{self, Codec, Quality};
use crate::cut::StreamInfo;
use lemonteavideo_core::Rational;

/// 形式の分け方（会社名は使わない）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Common,
    Open,
    Legacy,
}

impl Group {
    /// 表示の順
    pub const ORDER: [Group; 3] = [Group::Open, Group::Common, Group::Legacy];

    pub fn label(self) -> &'static str {
        match self {
            Group::Common => tr!("大手規格"),
            Group::Open => tr!("オープン"),
            Group::Legacy => tr!("レガシー"),
        }
    }

    /// 映像・音声のコーデックの一覧での見出し (レガシーのものは、品質の注意も)
    pub fn codec_label(self) -> &'static str {
        if self == Group::Legacy { tr!("レガシー (品質が落ちる可能性が高いです)") } else { self.label() }
    }
}

/// MKV に入る字幕
const MKV_SUBTITLES: &[&str] = &["subrip", "srt", "ass", "ssa", "webvtt", "text", "dvd_subtitle", "dvb_subtitle", "hdmv_pgs_subtitle", "hdmv_text_subtitle", "arib_caption"];

/// 動画の出力の形式
pub struct VideoFormat {
    pub label: &'static str,
    pub ext: &'static str,
    pub group: Group,
    pub desc: &'static str,
    /// 入れてよいコーデック（None は何でも）
    pub video: Option<&'static [&'static str]>,
    pub audio: Option<&'static [&'static str]>,
    pub subtitle: Option<&'static [&'static str]>,
    /// 入れられない音声を変換するときの形式
    pub audio_to: AudioFormat,
}

impl VideoFormat {
    /// 音声 `codec` をそのまま入れられるか（MKV は PCM だけ、入らないものがある: Blu-ray・DVD の PCM など）
    pub fn takes_audio(&self, codec: &str) -> bool {
        if self.ext == "mkv" && codec.starts_with("pcm_") {
            return WAV_PCM.contains(&codec) || ["pcm_s16be", "pcm_s24be", "pcm_s32be"].contains(&codec);
        }
        allowed(self.audio, codec)
    }

    /// 映像の形式 `c` を入れられるか
    pub fn takes_video(&self, c: Codec) -> bool {
        allowed(self.video, c.id())
    }

    /// 選んだ映像を入れられないときに、代わりにするもの: 入れられる最初の形式 (WebM は AV1、WMV は WMV、AVI は H.263、MPG は H.262)
    pub fn usual_video(&self) -> Option<Codec> {
        [Codec::Hevc, Codec::H264, Codec::Av1, Codec::Wmv, Codec::H263, Codec::H262].into_iter().find(|c| self.takes_video(*c))
    }

    /// 字幕 `codec` をそのまま入れられるか
    pub fn takes_subtitle(&self, codec: &str) -> bool {
        if self.ext == "mkv" { MKV_SUBTITLES.contains(&codec) } else { allowed(self.subtitle, codec) }
    }
}

pub const VIDEO_FORMATS: &[VideoFormat] = &[
    VideoFormat {
        label: "MP4",
        ext: "mp4",
        group: Group::Common,
        desc: nt!("普及した国際規格。動画サイトへの投稿やスマートフォンに"),
        video: Some(&["h264", "hevc", "av1", "mpeg4", "vp9", "vvc"]),
        audio: Some(&["aac", "mp3", "ac3", "eac3", "opus", "flac", "alac"]),
        subtitle: Some(&["mov_text"]),
        audio_to: AudioFormat::Aac,
    },
    VideoFormat {
        label: "MOV",
        ext: "mov",
        group: Group::Common,
        desc: nt!("編集ソフトでよく使う形式。PCM (無圧縮) の音声も入れられる"),
        video: Some(&["h264", "hevc", "prores", "mjpeg", "mpeg4", "h263", "h261", "svq1", "svq3", "cinepak", "dnxhd", "qtrle", "png"]),
        audio: Some(&["aac", "alac", "mp3", "ac3", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_s16be", "pcm_s24be", "pcm_s32be", "pcm_f32be"]),
        subtitle: Some(&["mov_text"]),
        audio_to: AudioFormat::Aac,
    },
    VideoFormat {
        label: "MKV",
        ext: "mkv",
        group: Group::Open,
        desc: nt!("ほぼ何でも入れられる形式。複数の音声や字幕をまとめて保存するのに"),
        video: None,
        audio: None,
        subtitle: None,
        audio_to: AudioFormat::Flac,
    },
    VideoFormat {
        label: "WebM",
        ext: "webm",
        group: Group::Open,
        desc: nt!("Web ページに載せる形式。映像は VP8 / VP9 / AV1、音声は Opus / Vorbis"),
        video: Some(&["vp8", "vp9", "av1"]),
        audio: Some(&["opus", "vorbis"]),
        subtitle: Some(&["webvtt"]),
        audio_to: AudioFormat::Opus,
    },
    VideoFormat {
        label: "WMV",
        ext: "wmv",
        group: Group::Legacy,
        desc: nt!("古い Windows のソフト向け。映像は WMV / VC-1 だけ"),
        video: Some(&["wmv1", "wmv2", "wmv3", "vc1"]),
        audio: Some(&["wmav1", "wmav2", "wmapro"]),
        subtitle: Some(&[]),
        audio_to: AudioFormat::Wma,
    },
    VideoFormat {
        label: "MPG",
        ext: "mpg",
        group: Group::Legacy,
        desc: nt!("DVD などで使われた形式。映像は H.262/MPEG-2 と MPEG-1、音声は MP2 / MP3 / AC-3 だけ"),
        video: Some(&["mpeg2video", "mpeg1video"]),
        audio: Some(&["mp2", "mp3", "ac3"]),
        subtitle: Some(&[]),
        audio_to: AudioFormat::Mp2,
    },
    VideoFormat {
        label: "AVI",
        ext: "avi",
        group: Group::Legacy,
        desc: nt!("古いソフト向け。H.263 以前の時代に使われていた"),
        video: Some(&["mpeg4", "msmpeg4v2", "msmpeg4v3", "h263", "h261", "cinepak", "mjpeg", "rawvideo", "huffyuv"]),
        audio: Some(&["mp3", "pcm_s16le", "ac3", "mp2"]),
        subtitle: Some(&[]),
        audio_to: AudioFormat::Mp3,
    },
];

/// 音声の出力の形式（コマンドはユーザー指定のもの）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    Opus,
    Aac,
    Flac,
    Wav,
    Vorbis,
    Wma,
    Mp3,
    Mp2,
}

impl AudioFormat {
    /// 表示の順（グループの中もこの順）
    pub const ALL: [AudioFormat; 8] = [AudioFormat::Flac, AudioFormat::Opus, AudioFormat::Wav, AudioFormat::Aac, AudioFormat::Vorbis, AudioFormat::Wma, AudioFormat::Mp3, AudioFormat::Mp2];

    pub fn label(self) -> &'static str {
        match self {
            AudioFormat::Opus => "Opus",
            AudioFormat::Aac => "AAC (.m4a)",
            AudioFormat::Flac => "FLAC",
            AudioFormat::Wav => "WAV",
            AudioFormat::Vorbis => "Vorbis (.ogg)",
            AudioFormat::Wma => "WMA",
            AudioFormat::Mp3 => "MP3",
            AudioFormat::Mp2 => "MP2",
        }
    }

    /// 動画のコンテナに入れるときの表示名（拡張子を付けない）
    pub fn name(self) -> &'static str {
        match self {
            AudioFormat::Aac => "AAC",
            AudioFormat::Vorbis => "Vorbis",
            f => f.label(),
        }
    }

    /// 変換したあとのコーデック（ffprobe の名前。コンテナに入れられるかを調べるのに使う）
    pub fn codec(self) -> &'static str {
        match self {
            AudioFormat::Opus => "opus",
            AudioFormat::Aac => "aac",
            AudioFormat::Flac => "flac",
            AudioFormat::Wav => "pcm_s16le",
            AudioFormat::Vorbis => "vorbis",
            AudioFormat::Wma => "wmav2",
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Mp2 => "mp2",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            AudioFormat::Opus => "opus",
            AudioFormat::Aac => "m4a",
            AudioFormat::Flac => "flac",
            AudioFormat::Wav => "wav",
            AudioFormat::Vorbis => "ogg",
            AudioFormat::Wma => "wma",
            AudioFormat::Mp3 => "mp3",
            AudioFormat::Mp2 => "mp2",
        }
    }

    pub fn group(self) -> Group {
        match self {
            AudioFormat::Vorbis | AudioFormat::Wma | AudioFormat::Mp3 | AudioFormat::Mp2 => Group::Legacy,
            AudioFormat::Opus | AudioFormat::Flac => Group::Open,
            _ => Group::Common,
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            AudioFormat::Opus => tr!("非可逆。同じ大きさなら一番きれい。保存用のおすすめ"),
            AudioFormat::Aac => tr!("非可逆。古いソフトやスマートフォンでも再生できる"),
            AudioFormat::Flac => tr!("可逆 (無劣化)。保存用のおすすめ"),
            AudioFormat::Wav => tr!("可逆 (無劣化・無圧縮)。どのソフトでも読める。編集の中間データに。ビット数は元の音声に合わせる (分からない・非可逆の音声は 16-Bit)"),
            AudioFormat::Vorbis => tr!("非可逆。WebM や OGG で使われる、Opus の前の形式"),
            AudioFormat::Wma => tr!("非可逆。古い Windows のソフト向け"),
            AudioFormat::Mp3 => tr!("非可逆。古い機器との互換性向け"),
            AudioFormat::Mp2 => tr!("非可逆。MPG で使われる、MP3 の前の形式"),
        }
    }
}

/// AAC のエンコーダー（CoreAudio AAC が使えれば優先）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AacEncoder {
    CoreAudio,
    Fdk,
    Ffmpeg,
}

impl AacEncoder {
    pub fn label(self) -> &'static str {
        match self {
            AacEncoder::CoreAudio => "CoreAudio AAC 320kbps",
            AacEncoder::Fdk => tr!("libfdk_aac (最高ビットレート)"),
            AacEncoder::Ffmpeg => "FFmpeg AAC 320kbps (twoloop)",
        }
    }

    /// 音声 `s` に使うもの: CoreAudio AAC は 2 チャンネルまで（それより多いとステレオに混ぜられる）なので、3 チャンネルからは FFmpeg の AAC
    pub fn for_stream(self, s: &StreamInfo) -> AacEncoder {
        if self == AacEncoder::CoreAudio && s.channels > 2 { AacEncoder::Ffmpeg } else { self }
    }

    /// 音声 `s` を変換するときの表示名（チャンネルが多いときは、その数に合わせたビットレート）
    pub fn label_for(self, s: &StreamInfo) -> String {
        match self.for_stream(s) {
            AacEncoder::Ffmpeg if s.channels > 2 => format!("FFmpeg AAC {}kbps ({}ch)", 160 * s.channels, s.channels),
            e => e.label().to_string(),
        }
    }
}

/// AAC を作る引数
pub fn aac_args(enc: AacEncoder, out_index: usize, channels: u32, rate: u32) -> Vec<String> {
    let s = |v: &str| v.to_string();
    let a = format!("-c:a:{out_index}");
    let b = format!("-b:a:{out_index}");
    match enc {
        // 実際の符号化は exec（CoreAudioToolbox.dll）。モノラルなどで 320k が使えなければ近い値になる
        AacEncoder::CoreAudio => vec![a, s("aac_at"), b, s("320k")],
        AacEncoder::Fdk => {
            // 上限は「サンプリング周波数の 6 倍 × チャンネル数」。48kHz ステレオ 576k、44.1kHz ステレオは切りの良い 512k
            let ch = channels.max(1) as u64;
            let br = match rate {
                48000 => 288_000 * ch,
                44100 => 256_000 * ch,
                r => (6 * r as u64 * ch) / 8000 * 8000,
            };
            vec![a, s("libfdk_aac"), b, format!("{}k", br / 1000), s("-cutoff"), s("20000")]
        }
        // ffmpeg の AAC はモノラルの上限が 288k。3 チャンネルからは 1 チャンネル 160k
        AacEncoder::Ffmpeg => vec![a, s("aac"), b, if channels == 1 { s("288k") } else { format!("{}k", 160 * channels.max(2)) }, s("-aac_coder"), s("twoloop")],
    }
}

/// WAV にそのまま入る PCM
pub const WAV_PCM: &[&str] = &["pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_f64le", "pcm_alaw", "pcm_mulaw"];

/// WAV にするときのコーデック: 元の音声のビット数に合わせる（PCM はそのまま、FLAC などはビット数で。分からない・非可逆なら 16-Bit）
pub fn wav_codec(s: &StreamInfo) -> &'static str {
    if s.codec.starts_with("pcm_") {
        let le = s.codec.strip_suffix("be").map(|c| format!("{c}le")).unwrap_or_else(|| s.codec.clone());
        if let Some(c) = WAV_PCM.iter().find(|c| **c == le) {
            return c;
        }
    }
    match s.bits {
        17..=24 => "pcm_s24le",
        25..=32 => "pcm_s32le",
        _ => "pcm_s16le",
    }
}

/// WAV のコーデックの表示（「WAV (24-Bit)」など）
pub fn wav_label(codec: &str) -> String {
    let b = match codec {
        "pcm_u8" => "8-Bit",
        "pcm_s24le" => "24-Bit",
        "pcm_s32le" => "32-Bit",
        "pcm_f32le" => tr!("32-Bit 浮動小数点"),
        "pcm_f64le" => tr!("64-Bit 浮動小数点"),
        "pcm_alaw" => "A-law",
        "pcm_mulaw" => "μ-law",
        _ => "16-Bit",
    };
    format!("WAV ({b})")
}

/// Opus・Vorbis で決まっている、3 チャンネルからの並びにする。同じ数でも並びが違うもの（DVD などの AC-3 の 5.1 は、後ろの 2 つが横）は、
/// そのままでは Opus が作れず、Vorbis は音の出る場所が入れ替わることがある
pub const LAYOUTS: &str = "aformat=channel_layouts=7.1|6.1|5.1|5.0|quad|3.0|stereo";

/// 生の PCM・AVI・MOV の PCM のように、音声の時刻を書く所がない入れ物では、遅れて始まる分と途中の抜けを無音で埋める (埋めないと、その分だけ音が早く鳴る)
pub const FILL: &str = "aresample=async=1:first_pts=0";

/// サンプリング周波数 `rate` が使えない形式（使えるかは `ok`）のとき、近い系列（44.1 か 48 kHz）にする引数
pub fn rate_args(out_index: usize, rate: u32, ok: impl Fn(u32) -> bool) -> Vec<String> {
    if rate == 0 || ok(rate) { vec![] } else { vec![format!("-ar:a:{out_index}"), if rate % 11025 == 0 { "44100" } else { "48000" }.to_string()] }
}

/// 3 チャンネルからを、ステレオに混ぜる引数
pub fn stereo_args(out_index: usize, channels: u32) -> Vec<String> {
    if channels > 2 { vec![format!("-ac:a:{out_index}"), "2".to_string()] } else { vec![] }
}

/// 音声の形式の引数（ストリーム `out_index` に対して。WAV は元の音声 `s` のビット数に合わせる）
pub fn audio_args(f: AudioFormat, aac: AacEncoder, out_index: usize, src: &StreamInfo) -> Vec<String> {
    let (channels, rate, wav) = (src.channels, src.sample_rate, wav_codec(src));
    let c = format!("-c:a:{out_index}");
    let b = format!("-b:a:{out_index}");
    let s = |v: &str| v.to_string();
    let layout = if channels > 2 { vec![format!("-filter:a:{out_index}"), s(LAYOUTS)] } else { vec![] };
    match f {
        AudioFormat::Opus => [vec![c, s("libopus"), b, s("192k")], layout].concat(),
        AudioFormat::Aac => aac_args(aac.for_stream(src), out_index, channels, rate),
        AudioFormat::Flac => vec![c, s("flac"), s("-compression_level"), s("12")],
        AudioFormat::Wav => vec![c, wav.to_string()],
        // 品質 9 は、44.1・48 kHz のステレオで 320 kbps の設定と同じ。ビットレートで決める形は、ほかの周波数・チャンネルの数では作れないことがある
        // (192 kHz より上は作れない)
        AudioFormat::Vorbis => [vec![c, s("libvorbis"), format!("-q:a:{out_index}"), s("9")], rate_args(out_index, rate, |r| r <= 192_000), layout].concat(),
        // 作れるのは、48 kHz のステレオまで
        AudioFormat::Wma => [vec![c, s("wmav2"), b, s("320k")], rate_args(out_index, rate, |r| r <= 48000), stereo_args(out_index, channels)].concat(),
        AudioFormat::Mp3 => [vec![c, s("libmp3lame"), b, s("320k")], rate_args(out_index, rate, |r| r <= 48000)].concat(),
        // 書けるいちばん上のビットレート。サンプリング周波数は、MPEG-1 で使える 3 つに (低いものは MPEG-2 の音声になり、古い機器が再生できない)
        AudioFormat::Mp2 => [vec![c, s("mp2"), b, s(if channels == 1 { "192k" } else { "384k" })], rate_args(out_index, rate, |r| [32000, 44100, 48000].contains(&r))].concat(),
    }
}

/// コンテナ `ext` に入れるときの `audio_args`。AVI には音声の時刻を書く所がなく、頭から続けて鳴るので、抜けを埋めて、MP3・MP2 のエンコーダーが
/// 頭に足す分 (1105・481 サンプル) を先に削っておく (削らないと、音がその分だけ遅れる)
pub fn audio_args_in(ext: &str, f: AudioFormat, aac: AacEncoder, out_index: usize, src: &StreamInfo) -> Vec<String> {
    let mut a = audio_args(f, aac, out_index, src);
    if ext == "avi" {
        let asked = a.iter().position(|x| x.starts_with("-ar:a")).and_then(|i| a[i + 1].parse().ok());
        let rate = asked.unwrap_or(if src.sample_rate == 0 { 48000 } else { src.sample_rate });
        let extra = match f {
            AudioFormat::Mp3 => 1105,
            AudioFormat::Mp2 => 481,
            _ => 0,
        };
        let cut = if extra > 0 { format!(",atrim=start={:.6}", extra as f64 / rate as f64) } else { String::new() };
        a.extend([format!("-filter:a:{out_index}"), format!("{FILL}{cut}")]);
    } else if ext == "mov" && f == AudioFormat::Wav {
        a.extend([format!("-filter:a:{out_index}"), FILL.to_string()]);
    } else if ext == "mp4" && f == AudioFormat::Mp3 && (1..16000).contains(&src.sample_rate) {
        // MP4 に入れられる MP3 は 16 kHz から
        a.extend([format!("-ar:a:{out_index}"), "16000".to_string()]);
    }
    a
}

/// Vorbis を、`kbps` までで作る引数（`audio_args` は品質で決めるので、大きさに上限がない）。この形で低くできるのは 44.1・48 kHz のステレオまでで、
/// 1 チャンネルの上限は 240 kbps
pub fn vorbis_within(out_index: usize, src: &StreamInfo, kbps: u32) -> Vec<String> {
    let k = format!("{}k", if src.channels == 1 { kbps.min(192) } else { kbps });
    let a = vec![format!("-c:a:{out_index}"), "libvorbis".to_string(), format!("-b:a:{out_index}"), k.clone(), format!("-maxrate:a:{out_index}"), k];
    [a, rate_args(out_index, src.sample_rate, |r| [44100, 48000].contains(&r)), stereo_args(out_index, src.channels)].concat()
}

/// `audio_args` で作る音声の、だいたいのビットレート（kbps。圧縮しない・可逆のものは、元の音声で決まる）
pub fn usual_kbps(f: AudioFormat, channels: u32) -> f64 {
    match f {
        AudioFormat::Opus => 192.0,
        AudioFormat::Aac if channels > 2 => 160.0 * channels as f64,
        AudioFormat::Mp2 => if channels == 1 { 192.0 } else { 384.0 },
        // ライブの録画で、モノラル 132、ステレオ 271、5.1 は 653、7.1 は 1032
        AudioFormat::Vorbis => 130.0 * channels.max(1) as f64,
        _ => 320.0,
    }
}

/// コンテナ `ext` に映像 `video` を書くときの、ffmpeg の引数: MP4・MOV は目次を先頭に。MPG は、映像に合わせて MPEG-1 か MPEG-2 の形で
/// (拡張子から決まる既定は、いつも MPEG-1)。AVI は、音声の頭が 0 秒より前から始まるときに、映像まで後ろへずらさない (空のコマが入る)
pub fn muxer_args(ext: &str, video: &str) -> &'static [&'static str] {
    match ext {
        "mp4" | "mov" => &["-movflags", "+faststart"],
        "mpg" if video == "mpeg1video" => &["-f", "mpeg"],
        "mpg" => &["-f", "vob"],
        "avi" => &["-avoid_negative_ts", "disabled"],
        _ => &[],
    }
}

pub fn allowed(list: Option<&[&str]>, codec: &str) -> bool {
    list.is_none_or(|l| l.contains(&codec))
}

/// コンテナと映像と音声の、決まった組み合わせ。「変換」の「小さくして保存 (web)」「どこでも再生 (legacy)」と、書き出しの web・legacy で選ぶ
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Combo {
    /// WebM の AV1 と Opus。将来、AV2 を使いやすい環境になったら、AV2 のものを足す
    Webm,
    /// WebM の VP9 と Opus。AV1 を GPU で作れない古い PC 向け (QSV か CPU で作る)
    Vp9,
    /// WebM の VP8 と Opus。CPU だけの古い PC 向け (この版だけ。web の、はじめの値)
    WebVp8,
    /// WebM の VP8 と Vorbis (WebM の最初の組み合わせ)。H.264 の入っていない環境や、昔の Web ブラウザー向け。CPU で作る
    Vp8,
    /// MP4 の H.264 (High プロファイル) と AAC
    Mp4,
    /// AVI の MPEG-4 Part 2 と MP3
    Avi,
    /// MPG の MPEG-1 と MP2
    Mpg,
}

impl Combo {
    /// web で選べるもの
    pub const WEB: [Combo; 3] = [Combo::Webm, Combo::Vp9, Combo::WebVp8];
    /// legacy で選べるもの (新しいものから。はじめの値は MP4)
    pub const LEGACY: [Combo; 4] = [Combo::Vp8, Combo::Mp4, Combo::Avi, Combo::Mpg];

    /// 設定ファイル・コマンドラインでの名前 (コンテナの拡張子。同じ拡張子の 2 つ目は、映像の形式の名前)
    pub fn id(self) -> &'static str {
        match self {
            Combo::Webm => "webm",
            Combo::Vp9 => "vp9",
            // (web と legacy は、別々に選ぶので、同じ名前でよい)
            Combo::WebVp8 | Combo::Vp8 => "vp8",
            Combo::Mp4 => "mp4",
            Combo::Avi => "avi",
            Combo::Mpg => "mpg",
        }
    }

    /// 出力の拡張子
    pub fn ext(self) -> &'static str {
        if matches!(self, Combo::Vp9 | Combo::WebVp8 | Combo::Vp8) { "webm" } else { self.id() }
    }

    /// 画面に出す名前。年は、規格が決まったとき (2005 年は、H.264 の High プロファイル)。並べたときにそろうように、先頭に書く
    pub fn label(self) -> &'static str {
        match self {
            Combo::Webm => tr!("2018 年～: WebM (AV1 + Opus)"),
            Combo::Vp9 => tr!("2013 年～: WebM (VP9 + Opus)"),
            Combo::WebVp8 => tr!("2012 年～: WebM (VP8 + Opus)"),
            Combo::Vp8 => tr!("2008 年～: WebM (VP8 + Vorbis)"),
            Combo::Mp4 => tr!("2005 年～: MP4 (H.264 + AAC)"),
            Combo::Avi => tr!("1999 年～: AVI (MPEG-4 Part 2 + MP3)"),
            Combo::Mpg => tr!("1993 年～: MPG (MPEG-1 + MP2)"),
        }
    }

    /// 選べる、いちばん大きい解像度の、呼び名の枠 (16:9 の横長)。実際の大きさは `frame` にも収める
    pub fn most(self) -> Option<(u32, u32)> {
        match self {
            Combo::Webm | Combo::Vp9 | Combo::WebVp8 => None,
            Combo::Vp8 | Combo::Mp4 => Some((1920, 1080)),
            Combo::Avi => Some((854, 480)),
            Combo::Mpg => Some((426, 240)),
        }
    }

    /// 昔の機器でも再生できる、大きさの枠。
    /// AVI は、DivX 対応の DVD プレーヤーなどで決められていた範囲 (720x480 の 30 fps。2000 年ごろの PC でも、このくらいまで)。
    /// MPG は、MPEG-1 で、どの機器でも再生できると決められている範囲 (1990 年代の機器やソフトは、ここまでしか再生できないものが多い)
    pub fn frame(self) -> Option<(u32, u32)> {
        match self {
            Combo::Webm | Combo::Vp9 | Combo::WebVp8 | Combo::Vp8 | Combo::Mp4 => None,
            Combo::Avi => Some((720, 480)),
            Combo::Mpg => Some((352, 240)),
        }
    }

    /// 選んだ解像度の枠 `class` (None は選んでいない) を、昔の機器の枠に収めたもの (枠の決まりがなければ `class` のまま)
    pub fn class(self, class: Option<(u32, u32)>) -> Option<(u32, u32)> {
        match (self.frame(), class) {
            (Some(f), c) => Some(c.map_or(f, |c| (c.0.min(f.0), c.1.min(f.1)))),
            (None, c) => c,
        }
    }

    /// `source` の縦横比のまま、枠 `class` に収めた、できあがりの大きさ (大きくはしない)
    pub fn size(self, class: Option<(u32, u32)>, source: (u32, u32)) -> (u32, u32) {
        let codec = self.codec();
        let size = codec.fit(self.class(class).or(self.most()).unwrap_or((7680, 4320)), source);
        if self == Combo::Avi { codecs::sixteens(size, source) } else { size }
    }

    /// 1 秒のコマの数 `rate` を、上限までにする (割り切れる数で減らす)
    pub fn rate(self, rate: Rational) -> Rational {
        let most = self.most_fps();
        let r = most.map_or(rate, |m| codecs::evenly(rate, m.as_f64() + 0.01));
        self.codec().rate_up_to(r, most)
    }

    /// 選べる、いちばん多い 1 秒のコマの数 (`frame` と同じ理由)
    pub fn most_fps(self) -> Option<Rational> {
        self.frame().map(|_| Rational::integer(30))
    }

    /// `source` の大きさのままでは、上限を超えるか
    pub fn over(self, source: (u32, u32)) -> bool {
        match (self, self.frame()) {
            (_, Some(f)) => codecs::fit(f, source, 2) != codecs::even(source),
            (p, None) => matches!(p, Combo::Vp8 | Combo::Mp4) && codecs::over_legacy(source),
        }
    }

    /// 画質の値 (`codec` の目盛り)。web の VP9 は、web の AV1 と同じ見た目 (VMAF) になる値 (カスタムの VP9 の「標準」は、もっときれい)。
    /// 録画 3 本の 2K の平均: AV1 が 96.7・95.8・93.0、VP9 (QSV) が 96.6・95.7・93.3
    pub fn quality(self, q: Quality) -> u32 {
        match (self, q) {
            (Combo::Vp9, Quality::Fine) => 19,
            (Combo::Vp9, Quality::Standard) => 25,
            (Combo::Vp9, Quality::Small) => 35,
            // VP9 の値と、見た目 (VMAF) が同じになる値 (録画 3 本の 2K の平均)
            (Combo::WebVp8, Quality::Fine) => 12,
            (Combo::WebVp8, Quality::Standard) => 18,
            (Combo::WebVp8, Quality::Small) => 35,
            _ => self.codec().quality(q),
        }
    }

    pub fn codec(self) -> Codec {
        match self {
            Combo::Webm => Codec::Av1,
            Combo::Vp9 => Codec::Vp9,
            Combo::WebVp8 | Combo::Vp8 => Codec::Vp8,
            Combo::Mp4 => Codec::H264,
            Combo::Avi => Codec::Mpeg4,
            Combo::Mpg => Codec::Mpeg1,
        }
    }

    /// 音声の形式と、作り直さずに入れてよいもの
    pub fn sound(self) -> (AudioFormat, &'static [&'static str]) {
        match self {
            Combo::Webm | Combo::Vp9 | Combo::WebVp8 => (AudioFormat::Opus, &["opus", "vorbis"]),
            Combo::Vp8 => (AudioFormat::Vorbis, &["vorbis"]),
            Combo::Mp4 => (AudioFormat::Aac, &["aac", "mp3"]),
            Combo::Avi => (AudioFormat::Mp3, &["mp3"]),
            Combo::Mpg => (AudioFormat::Mp2, &["mp2"]),
        }
    }

    /// 選んだときに、横に出す説明
    pub fn hint(self) -> Option<&'static str> {
        match self {
            Combo::Avi => Some(tr!("2000 年ごろの機器でも再生できるように、480 の 30 fps までにします")),
            Combo::Mpg => Some(tr!("1990 年代の機器でも再生できるように、240 の 30 fps までにします")),
            Combo::Vp9 => Some(tr!("AV1 を GPU で作れない古い PC 向けです。同じくらいの画質で、AV1 より 1〜3 割ほど大きくなります")),
            Combo::Vp8 => Some(tr!("H.264 の入っていない環境や、昔の Web ブラウザー向けです。同じくらいの画質で、H.264 より 3〜7 割ほど大きくなります")),
            Combo::WebVp8 => Some(tr!("CPU だけの古い PC でも、VP9 の 8 倍ほど速く作れます。同じくらいの画質で、大きさは VP9 の 2 倍ほどになります")),
            Combo::Mp4 | Combo::Webm => None,
        }
    }

    /// 上限より大きい解像度を選べない理由
    pub fn size_reason(self) -> &'static str {
        match self {
            Combo::Avi => tr!("AVI は、2000 年ごろの機器でも再生できるように 480 までです"),
            Combo::Mpg => tr!("MPG は、1990 年代の機器でも再生できるように 240 までです"),
            Combo::Mp4 | Combo::Webm | Combo::Vp9 | Combo::WebVp8 | Combo::Vp8 => tr!("legacy は、古い機器でも再生できるように 2K までです"),
        }
    }

    /// 上限より多いコマの数を選べない理由
    pub fn fps_reason(self) -> &'static str {
        match self {
            Combo::Avi => tr!("AVI は、2000 年ごろの機器でも再生できるように 30 fps までです"),
            _ => tr!("MPG は、1990 年代の機器でも再生できるように 30 fps までです"),
        }
    }
}

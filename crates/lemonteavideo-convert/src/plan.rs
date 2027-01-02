//! 変換の計画: 出力の形式・ストリームごとの扱い（そのままコピー / 変換 / 外す）・ffmpeg の引数・出力の名前。
//!
//! 形式に入れてよいコーデックはここで一覧を持つ（ffmpeg の可否に任せない。ffmpeg は H.265 + PCM を AVI にも入れてしまうが、
//! 再生できるソフトはほぼない）。出力はコンテナ・映像・音声をそれぞれ選ぶ（`Target`）。映像を変換する設定はまだ決めていないので、入れられない映像は断る。
//! AAC は CoreAudio AAC が使えればそれを優先する（引数は Mac 版の ffmpeg と同じ `-c:a aac_at`。実行は `exec` が受け持つ）。

use lemonteavideo_media::cut::{StreamInfo, StreamKind};
// 形式の一覧と音声の引数は、動画編集の書き出しと共通
pub use lemonteavideo_media::formats::{AacEncoder, AudioFormat, FILL, Group, VIDEO_FORMATS, audio_args, audio_args_in, muxer_args, usual_kbps, vorbis_within, wav_codec, wav_label};
use lemonteavideo_media::formats::{WAV_PCM, allowed};
use std::path::{Path, PathBuf};

/// ストリームの扱い
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Copy,
    /// 変換（変換後の形式の表示名）
    Convert(String),
    /// 外す（理由）
    Drop(String),
    /// 入れられないので、このファイルは変換できない（理由）
    Refuse(String),
}

impl Action {
    pub fn label(&self) -> String {
        match self {
            Action::Copy => tr!("そのままコピー").into(),
            Action::Convert(to) => tf!("変換 → {to}"),
            Action::Drop(why) => tf!("外す ({why})"),
            Action::Refuse(why) => why.clone(),
        }
    }
}

/// 動画のコンテナに入れる音声の扱い
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    /// そのまま（コンテナに入れられないものだけ、そのコンテナの `audio_to` に変換）
    Keep,
    /// 全部この形式に変換する
    Convert(AudioFormat),
    /// 入れない
    Remove,
    /// カスタムで、ffmpeg のエンコーダーと引数を自分で決めたもの (「libopus -b:a 192k」)
    Raw(&'static str),
}

/// 使い回す文字列 (選んだエンコーダーの名前と引数。設定を写しやすい形で持つため)
pub fn intern(s: &str) -> &'static str {
    static ALL: std::sync::Mutex<std::collections::BTreeSet<&'static str>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut all = ALL.lock().unwrap();
    if let Some(x) = all.get(s) {
        return x;
    }
    let x: &'static str = Box::leak(s.to_string().into_boxed_str());
    all.insert(x);
    x
}

/// その音声の形式をそのコンテナに入れられるか
pub fn audio_fits(format: usize, af: AudioFormat) -> bool {
    allowed(VIDEO_FORMATS[format].audio, af.codec())
}

/// 何を作るか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// 動画のコンテナ（`VIDEO_FORMATS` の番号）。video が false なら映像を入れない
    Video { format: usize, video: bool, audio: AudioMode },
    /// 音声の形式（動画からは音声だけ取り出して変換）
    Audio(AudioFormat),
    /// 自分で決めたエンコーダーと引数で（「libmp3lame -b:a 128k」）。拡張子はエンコーダーの作る形式で決める
    AudioRaw(&'static str),
    /// 音声をそのまま取り出す（変換しない。拡張子は元のコーデックで決める）
    AudioCopy,
    /// 何も作らない（音声だけのファイルで「音声を入れない」など）
    Nothing,
}


/// 変換しないで取り出すときの拡張子（元のコーデックで決める）
pub fn copy_ext(codec: &str) -> &'static str {
    match codec {
        "aac" | "alac" => "m4a",
        "opus" => "opus",
        "mp3" => "mp3",
        "mp2" => "mp2",
        "flac" => "flac",
        "vorbis" => "ogg",
        "ac3" => "ac3",
        "eac3" => "eac3",
        "wmav1" | "wmav2" | "wmapro" => "wma",
        c if c.starts_with("pcm_") => "wav",
        _ => "mka",
    }
}

/// 1 つの出力ファイルの計画
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// 出力の拡張子
    pub ext: String,
    /// 名前に付け足す文字（音声を複数取り出すときの「 (音声 2)」など）
    pub suffix: String,
    /// ffmpeg の引数（入力・出力のファイル名は `{入力}` / `{出力}`）
    pub args: Vec<String>,
}

/// 1 つの入力ファイルの計画
#[derive(Debug, Clone, PartialEq)]
pub struct FilePlan {
    pub streams: Vec<(StreamInfo, Action)>,
    pub outputs: Vec<Output>,
    /// 変換できない理由（あれば outputs は空）
    pub refused: Option<String>,
}

pub const IN: &str = "{入力}";
pub const OUT: &str = "{出力}";
/// 日本語以外の画面での `IN`・`OUT` の書き方（どの言語でも、どちらの書き方も受け付ける）
const IN_EN: &str = "{input}";
const OUT_EN: &str = "{output}";

/// 画面に出す形（日本語以外では `{input}` / `{output}`）
pub fn shown(s: &str) -> String {
    if lemonteavideo_i18n::lang().is_ja() { s.to_string() } else { s.replace(IN, IN_EN).replace(OUT, OUT_EN) }
}

/// 書かれた引数の `{input}` / `{output}` を `IN` / `OUT` にそろえる
pub fn normalize(s: &str) -> String {
    s.replace(IN_EN, IN).replace(OUT_EN, OUT)
}

fn head() -> Vec<String> {
    ["-hide_banner", "-y", "-i", IN].map(String::from).to_vec()
}

/// 計画を立てる。`keep[i]` が false のストリームは外す（ユーザーの指定）
pub fn plan(streams: &[StreamInfo], keep: &[bool], target: Target, aac: AacEncoder) -> FilePlan {
    let kept = |i: usize| keep.get(i).copied().unwrap_or(true);
    let has_video = streams.iter().any(|s| s.kind == StreamKind::Video);
    let mut out = FilePlan { streams: Vec::new(), outputs: Vec::new(), refused: None };
    match target {
        Target::Video { format: fi, video, audio } if has_video => {
            let f = &VIDEO_FORMATS[fi];
            // 入れる音声の形式: WAV はコンテナに入れられるビット数に（AVI は 16-Bit だけ）
            let wav_in = |s: &StreamInfo| Some(wav_codec(s)).filter(|c| allowed(f.audio, c)).unwrap_or("pcm_s16le");
            let conv_name = |af: AudioFormat, s: &StreamInfo| match af {
                AudioFormat::Aac => aac.label_for(s),
                AudioFormat::Wav => wav_label(wav_in(s)),
                _ => af.name().to_string(),
            };
            let mut args = head();
            let mut maps = Vec::new();
            let mut codecs = Vec::new();
            let (mut a_out, mut s_out) = (0usize, 0usize);
            for (i, s) in streams.iter().enumerate() {
                let act = if !kept(i) {
                    Action::Drop(tr!("指定").into())
                } else {
                    match s.kind {
                        StreamKind::Video if !video => Action::Drop(tr!("映像を入れない").into()),
                        StreamKind::Video if allowed(f.video, &s.codec) => Action::Copy,
                        StreamKind::Video => Action::Refuse(tf!("映像 ({}) は {} に入れられません。ほかのコンテナか、映像を作り直す「小さくして保存」などを選んでください", s.codec, f.label)),
                        StreamKind::Audio => match audio {
                            AudioMode::Remove => Action::Drop(tr!("音声を入れない").into()),
                            // iPhone の空間オーディオなど: 写すことはできるが、変換できない
                            _ if s.unreadable && !(audio == AudioMode::Keep && f.takes_audio(&s.codec)) => Action::Drop(tr!("読めない形式の音声").into()),
                            AudioMode::Raw(r) => Action::Convert(r.split(' ').next().unwrap_or(r).into()),
                            AudioMode::Convert(af) if allowed(f.audio, af.codec()) => Action::Convert(conv_name(af, s)),
                            AudioMode::Convert(af) => Action::Refuse(tf!("{} は {} に入れられません", af.name(), f.label)),
                            AudioMode::Keep if f.takes_audio(&s.codec) => Action::Copy,
                            AudioMode::Keep => Action::Convert(conv_name(f.audio_to, s)),
                        },
                        StreamKind::Subtitle if f.takes_subtitle(&s.codec) => Action::Copy,
                        // MP4 の字幕 (mov_text) は MKV にそのままでは入らないので、中身が同じ SRT に
                        StreamKind::Subtitle if f.ext == "mkv" && s.codec == "mov_text" => Action::Convert("SRT".into()),
                        StreamKind::Subtitle => Action::Drop(tf!("{} に入れられない字幕", f.label)),
                        StreamKind::Data => Action::Drop(tr!("データ").into()),
                        StreamKind::Other if f.video.is_none() => Action::Copy,
                        // MP4・MOV に入るのはカバー画像だけ（MKV の添付のフォントなどは入れられない）
                        StreamKind::Other if (f.ext == "mp4" || f.ext == "mov") && ["mjpeg", "png", "bmp"].contains(&s.codec.as_str()) => Action::Copy,
                        StreamKind::Other => Action::Drop(tr!("カバー画像・添付ファイルなど").into()),
                    }
                };
                match &act {
                    Action::Copy | Action::Convert(_) => {
                        // MKV・TS の HEVC をそのまま入れると hev1 の印になり、再生できない機器がある（印だけの違い。中身は同じ）
                        if s.kind == StreamKind::Video && s.codec == "hevc" && (f.ext == "mp4" || f.ext == "mov") {
                            codecs.extend([format!("-tag:{}", maps.len() / 2), "hvc1".to_string()]);
                        }
                        // 圧縮していない映像は、MKV では AVI と同じ形で入れる (既定では断られる)
                        if s.kind == StreamKind::Video && s.codec == "rawvideo" && f.ext == "mkv" {
                            codecs.extend(["-allow_raw_vfw", "1"].map(String::from));
                        }
                        maps.extend(["-map".to_string(), format!("0:{}", s.index)]);
                        if s.kind == StreamKind::Audio {
                            if let AudioMode::Raw(r) = audio {
                                let r = split_args(r);
                                codecs.extend([format!("-c:a:{a_out}"), r[0].clone()]);
                                // 引数は、音声の全部に効く
                                let own = r.clone();
                                codecs.extend(r.into_iter().skip(1).filter(|_| a_out == 0));
                                // いつものエンコーダーなら、並び・周波数・隙間の埋め方は、標準と同じに (自分で書いたものは、そちらを)
                                let known = match own[0].as_str() {
                                    "libopus" => Some(AudioFormat::Opus),
                                    "libvorbis" => Some(AudioFormat::Vorbis),
                                    "libmp3lame" => Some(AudioFormat::Mp3),
                                    "mp2" | "libtwolame" => Some(AudioFormat::Mp2),
                                    "wmav2" => Some(AudioFormat::Wma),
                                    _ => None,
                                };
                                if let Some(k) = known {
                                    let std = audio_args_in(f.ext, k, aac, a_out, s);
                                    for p in std.chunks(2).filter(|p| ["-ar:a", "-ac:a", "-filter:a"].iter().any(|x| p[0].starts_with(x))) {
                                        let base = &p[0][..p[0].find(":a").unwrap()];
                                        let mine = own.iter().any(|a| a == base || a.starts_with(&format!("{base}:")) || base == "-filter" && a == "-af");
                                        codecs.extend(p.iter().filter(|_| !mine).cloned());
                                    }
                                }
                            } else if matches!(act, Action::Convert(_)) {
                                let to = if let AudioMode::Convert(af) = audio { af } else { f.audio_to };
                                let mut s2 = s.clone();
                                if to == AudioFormat::Wav {
                                    // コンテナに入れられないビット数なら 16-Bit に
                                    s2.codec = wav_in(s).to_string();
                                }
                                codecs.extend(audio_args_in(f.ext, to, aac, a_out, &s2));
                            } else if f.ext == "avi" && s.codec == "pcm_s16le" {
                                // 中身は変えずに、抜けだけを埋める
                                codecs.extend(audio_args_in(f.ext, AudioFormat::Wav, aac, a_out, s));
                            }
                            a_out += 1;
                        }
                        if s.kind == StreamKind::Subtitle {
                            if matches!(act, Action::Convert(_)) {
                                codecs.extend([format!("-c:s:{s_out}"), "srt".to_string()]);
                            }
                            s_out += 1;
                        }
                    }
                    Action::Refuse(why) => out.refused = Some(why.clone()),
                    Action::Drop(_) => {}
                }
                out.streams.push((s.clone(), act));
            }
            if out.refused.is_none() {
                if maps.is_empty() {
                    out.refused = Some(tr!("出力するストリームがありません").into());
                } else {
                    args.extend(maps);
                    args.extend(["-c", "copy"].map(String::from));
                    args.extend(codecs);
                    let picture = out.streams.iter().find(|(s, a)| s.kind == StreamKind::Video && *a == Action::Copy).map_or("", |(s, _)| s.codec.as_str());
                    args.extend(muxer_args(f.ext, picture).iter().map(|a| a.to_string()));
                    args.push(OUT.into());
                    out.outputs.push(Output { ext: f.ext.into(), suffix: String::new(), args });
                }
            }
        }
        Target::Nothing => {
            out.streams = streams.iter().map(|s| (s.clone(), Action::Drop(tr!("入れない").into()))).collect();
            out.refused = Some(tr!("出力するものがありません").into());
        }
        // 音声の形式（音声のファイル、または動画から音声だけ）: 残す音声ごとに 1 つのファイル
        _ => {
            let audio: Vec<(usize, &StreamInfo)> = streams.iter().enumerate().filter(|(_, s)| s.kind == StreamKind::Audio).collect();
            let n_kept = audio.iter().filter(|(i, _)| kept(*i)).count();
            let mut k = 0;
            for (i, s) in streams.iter().enumerate() {
                let act = match s.kind {
                    StreamKind::Audio if kept(i) && s.unreadable && target != Target::AudioCopy => Action::Drop(tr!("読めない形式の音声").into()),
                    StreamKind::Audio if kept(i) => {
                        k += 1;
                        let (ext, codec_args, act) = match target {
                            // WAV に入らない PCM（Blu-ray・ビッグエンディアンなど）は、中身を変えずに WAV の並びにする
                            Target::AudioCopy if s.codec.starts_with("pcm_") && !WAV_PCM.contains(&s.codec.as_str()) => {
                                let c = wav_codec(s);
                                ("wav".to_string(), vec!["-c:a".to_string(), c.to_string()], Action::Convert(wav_label(c)))
                            }
                            Target::AudioCopy => (copy_ext(&s.codec).to_string(), vec!["-c:a".to_string(), "copy".to_string()], Action::Copy),
                            Target::AudioRaw(r) => {
                                let mut a = split_args(r);
                                let enc = if a.is_empty() { "flac".to_string() } else { a.remove(0) };
                                let ext = copy_ext(&lemonteavideo_media::encoders::codec_of(&enc)).to_string();
                                a.splice(0..0, ["-c:a".to_string(), enc.clone()]);
                                (ext, a, Action::Convert(enc))
                            }
                            Target::Audio(af) => (
                                af.ext().to_string(),
                                {
                                    let mut a = audio_args(af, aac, 0, s);
                                    // 動画から取り出すとき: 時刻を書く所がない形式では、途中の抜けを無音で埋める (詰まると、そこから先が動画とずれる)
                                    if streams.iter().any(|s| s.kind == StreamKind::Video) && matches!(af, AudioFormat::Wav | AudioFormat::Flac | AudioFormat::Mp3 | AudioFormat::Mp2) {
                                        a.extend(["-filter:a:0", "aresample=async=1"].map(String::from));
                                    }
                                    a
                                },
                                Action::Convert(match af {
                                    AudioFormat::Aac => aac.label_for(s),
                                    AudioFormat::Wav => wav_label(wav_codec(s)),
                                    _ => af.name().into(),
                                }),
                            ),
                            Target::Video { .. } | Target::Nothing => unreachable!(),
                        };
                        let mut args = head();
                        args.extend(["-map".to_string(), format!("0:{}", s.index), "-vn".to_string(), "-sn".to_string(), "-dn".to_string()]);
                        args.extend(codec_args);
                        args.push(OUT.into());
                        let suffix = if n_kept > 1 { tf!(" (音声 {k})") } else { String::new() };
                        out.outputs.push(Output { ext, suffix, args });
                        act
                    }
                    StreamKind::Audio => Action::Drop(tr!("指定").into()),
                    _ => Action::Drop(tr!("音声だけ").into()),
                };
                out.streams.push((s.clone(), act));
            }
            if out.outputs.is_empty() {
                out.refused = Some(if audio.is_empty() { tr!("音声がありません").into() } else { tr!("残す音声がありません").into() });
            }
        }
    }
    if out.refused.is_some() {
        out.outputs.clear();
    }
    out
}

/// 出力のファイル名: 保存先（None なら入力と同じフォルダ）に、入力と同じ名前（拡張子だけ変える）。
/// 同じ名前があれば上書きせず「 (2)」などを付ける
pub fn output_path(input: &Path, out_dir: Option<&Path>, suffix: &str, ext: &str, taken: &[PathBuf]) -> PathBuf {
    let dir = out_dir.unwrap_or_else(|| input.parent().unwrap_or(Path::new(".")));
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    // Windows のファイル名は大文字と小文字を区別しない（まだ作っていない Clip.mp4 と clip.mp4 を別の名前にすると、あとの方が上書きする）
    let key = |p: &Path| p.to_string_lossy().to_lowercase();
    let ok = |p: &Path| !p.exists() && key(p) != key(input) && !taken.iter().any(|t| key(t) == key(p));
    let first = dir.join(format!("{stem}{suffix}.{ext}"));
    if ok(&first) {
        return first;
    }
    (2..).map(|n| dir.join(format!("{stem}{suffix} ({n}).{ext}"))).find(|p| ok(p)).unwrap()
}

/// `{入力}` / `{出力}` を実際のファイル名にする
pub fn fill(args: &[String], input: &Path, output: &Path) -> Vec<String> {
    let mut v: Vec<String> = args.iter().map(|a| a.replace(IN, &input.to_string_lossy()).replace(OUT, &output.to_string_lossy())).collect();
    // WAV は 4 GB を超えると大きさを書けないので、超えたときだけ RF64 にする（ffmpeg の既定は超えても普通の WAV で、壊れたファイルになる）
    if output.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) && !v.iter().any(|a| a == "-rf64") {
        if let Some(i) = args.iter().rposition(|a| a.contains(OUT)) {
            v.splice(i..i, ["-rf64", "auto"].map(String::from));
        }
    }
    v
}

/// 直接入力の引数から、出力の拡張子を読む（`{出力}.mkv` のように書く）
pub fn custom_ext(args: &[String]) -> Option<String> {
    let a = args.iter().rev().find(|a| a.contains(OUT))?;
    let rest = &a[a.find(OUT)? + OUT.len()..];
    rest.strip_prefix('.').filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric())).map(|e| e.to_ascii_lowercase())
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
    use super::*;
    use lemonteavideo_media::formats::{LAYOUTS, aac_args};

    /// WAV の出力には、4 GB を超えたら RF64 にする指定を付ける（ほかの形式・自分で書いたときは付けない）
    #[test]
    fn wav_output_gets_rf64() {
        let f = |args: &[&str], out: &str| fill(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>(), Path::new("in.mov"), Path::new(out));
        assert_eq!(f(&["-i", IN, "-c:a", "pcm_s16le", OUT], "a.WAV"), ["-i", "in.mov", "-c:a", "pcm_s16le", "-rf64", "auto", "a.WAV"]);
        assert_eq!(f(&["-i", IN, OUT], "a.flac"), ["-i", "in.mov", "a.flac"]);
        assert_eq!(f(&["-i", IN, "-rf64", "never", OUT], "a.wav"), ["-i", "in.mov", "-rf64", "never", "a.wav"]);
    }

    fn st(index: usize, kind: StreamKind, codec: &str) -> StreamInfo {
        StreamInfo { index, kind, codec: codec.into(), detail: String::new(), channels: if kind == StreamKind::Audio { 2 } else { 0 }, sample_rate: if kind == StreamKind::Audio { 48000 } else { 0 }, ..Default::default() }
    }

    #[test]
    fn wav_follows_source() {
        let mut flac24 = st(1, StreamKind::Audio, "flac");
        flac24.bits = 24;
        assert_eq!(wav_codec(&flac24), "pcm_s24le");
        assert_eq!(wav_codec(&st(1, StreamKind::Audio, "pcm_f32be")), "pcm_f32le");
        assert_eq!(wav_codec(&st(1, StreamKind::Audio, "aac")), "pcm_s16le");
        let p = plan(&[flac24.clone()], &[], Target::Audio(AudioFormat::Wav), AacEncoder::Ffmpeg);
        assert!(p.outputs[0].args.windows(2).any(|w| w == ["-c:a:0", "pcm_s24le"]));
        assert_eq!(p.streams[0].1, Action::Convert("WAV (24-Bit)".into()));
        // MOV には 24-Bit のまま、AVI は 16-Bit だけ
        let s = [st(0, StreamKind::Video, "mjpeg"), flac24];
        let mov = plan(&s, &[], Target::Video { format: 1, video: true, audio: AudioMode::Convert(AudioFormat::Wav) }, AacEncoder::Ffmpeg);
        assert!(mov.outputs[0].args.windows(2).any(|w| w == ["-c:a:0", "pcm_s24le"]));
        let avi = plan(&s, &[], Target::Video { format: VIDEO_FORMATS.iter().position(|f| f.ext == "avi").unwrap(), video: true, audio: AudioMode::Convert(AudioFormat::Wav) }, AacEncoder::Ffmpeg);
        assert!(avi.outputs[0].args.windows(2).any(|w| w == ["-c:a:0", "pcm_s16le"]), "{:?}", avi.outputs);
    }

    #[test]
    fn hevc_pcm_into_mp4_converts_audio() {
        let s = [st(0, StreamKind::Video, "hevc"), st(1, StreamKind::Audio, "pcm_s16le")];
        let p = plan(&s, &[], Target::Video { format: 0, video: true, audio: AudioMode::Keep }, AacEncoder::CoreAudio);
        assert_eq!(p.refused, None);
        assert_eq!(p.streams[0].1, Action::Copy);
        assert!(matches!(p.streams[1].1, Action::Convert(_)));
        let a = &p.outputs[0].args;
        assert!(a.windows(2).any(|w| w == ["-c:a:0", "aac_at"]), "{a:?}");
        assert!(a.windows(2).any(|w| w == ["-c", "copy"]));
        // そのまま入れる HEVC には hvc1 の印 (MP4・MOV だけ)
        assert!(a.windows(2).any(|w| w == ["-tag:0", "hvc1"]), "{a:?}");
        let mkv = plan(&s, &[], Target::Video { format: 2, video: true, audio: AudioMode::Keep }, AacEncoder::CoreAudio);
        assert!(!mkv.outputs[0].args.iter().any(|x| x == "hvc1"));
        assert_eq!(p.outputs[0].ext, "mp4");
    }

    /// 形式ごとの、作れないチャンネルの数・サンプリング周波数の扱い
    #[test]
    fn sound_that_needs_care() {
        let a = |f, channels, sample_rate| audio_args(f, AacEncoder::Ffmpeg, 1, &StreamInfo { channels, sample_rate, ..Default::default() }).join(" ");
        assert_eq!(a(AudioFormat::Vorbis, 2, 96000), "-c:a:1 libvorbis -q:a:1 9");
        assert_eq!(a(AudioFormat::Vorbis, 6, 48000), format!("-c:a:1 libvorbis -q:a:1 9 -filter:a:1 {LAYOUTS}"));
        assert_eq!(a(AudioFormat::Opus, 6, 48000), format!("-c:a:1 libopus -b:a:1 192k -filter:a:1 {LAYOUTS}"));
        assert_eq!([192000, 352800, 384000].map(|r| a(AudioFormat::Vorbis, 2, r)), ["", " -ar:a:1 44100", " -ar:a:1 48000"].map(|r| format!("-c:a:1 libvorbis -q:a:1 9{r}")));
        assert_eq!((a(AudioFormat::Wma, 2, 44100), a(AudioFormat::Wma, 6, 176400)), ("-c:a:1 wmav2 -b:a:1 320k".into(), "-c:a:1 wmav2 -b:a:1 320k -ar:a:1 44100 -ac:a:1 2".into()));
        let w = |channels, sample_rate| vorbis_within(0, &StreamInfo { channels, sample_rate, ..Default::default() }, 256).join(" ");
        assert_eq!((w(1, 48000), w(6, 96000)), ("-c:a:0 libvorbis -b:a:0 192k -maxrate:a:0 192k".into(), "-c:a:0 libvorbis -b:a:0 256k -maxrate:a:0 256k -ar:a:0 48000 -ac:a:0 2".into()));
        // AVI: 抜けを埋めて、エンコーダーが足す分を削る
        let i = |f, sample_rate| audio_args_in("avi", f, AacEncoder::Ffmpeg, 0, &StreamInfo { channels: 2, sample_rate, codec: "pcm_s16le".into(), ..Default::default() }).join(" ");
        assert_eq!(i(AudioFormat::Mp3, 96000), format!("-c:a:0 libmp3lame -b:a:0 320k -ar:a:0 48000 -filter:a:0 {FILL},atrim=start=0.023021"));
        assert_eq!((i(AudioFormat::Mp2, 44100), i(AudioFormat::Wav, 48000)), (format!("-c:a:0 mp2 -b:a:0 384k -filter:a:0 {FILL},atrim=start=0.010907"), format!("-c:a:0 pcm_s16le -filter:a:0 {FILL}")));
        let s = [st(0, StreamKind::Video, "h263"), st(1, StreamKind::Audio, "pcm_s16le")];
        let p = plan(&s, &[], Target::Video { format: VIDEO_FORMATS.iter().position(|f| f.ext == "avi").unwrap(), video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg);
        assert!(p.streams[1].1 == Action::Copy && p.outputs[0].args.join(" ").ends_with(&format!("-c copy -c:a:0 pcm_s16le -filter:a:0 {FILL} -avoid_negative_ts disabled {OUT}")), "{:?}", p.outputs);
        // Vorbis が入るのは、WebM と MKV だけ
        let into: Vec<&str> = VIDEO_FORMATS.iter().filter(|f| allowed(f.audio, AudioFormat::Vorbis.codec())).map(|f| f.ext).collect();
        assert_eq!(into, ["mkv", "webm"]);
        let s = [st(0, StreamKind::Audio, "aac")];
        let p = plan(&s, &[], Target::Audio(AudioFormat::Vorbis), AacEncoder::Ffmpeg);
        assert!(p.outputs[0].ext == "ogg" && p.streams[0].1 == Action::Convert("Vorbis".into()), "{p:?}");
    }

    #[test]
    fn refuses_unsupported_video() {
        let s = [st(0, StreamKind::Video, "hevc"), st(1, StreamKind::Audio, "pcm_s16le")];
        for fi in [3, 4, 5] {
            let p = plan(&s, &[], Target::Video { format: fi, video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg);
            assert!(p.refused.is_some(), "{}", VIDEO_FORMATS[fi].label);
            assert!(p.outputs.is_empty());
        }
        // MKV は何でも入る
        let p = plan(&s, &[], Target::Video { format: 2, video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg);
        assert!(p.streams.iter().all(|x| x.1 == Action::Copy));
    }

    #[test]
    fn container_video_audio_choices() {
        let s = [st(0, StreamKind::Video, "h264"), st(1, StreamKind::Audio, "aac"), st(2, StreamKind::Audio, "pcm_s16le")];
        let mp4 = |video, audio| plan(&s, &[], Target::Video { format: 0, video, audio }, AacEncoder::Ffmpeg);
        // 音声を全部 Opus に (入れられる AAC も変換する)
        let p = mp4(true, AudioMode::Convert(AudioFormat::Opus));
        assert!(matches!(p.streams[1].1, Action::Convert(_)) && matches!(p.streams[2].1, Action::Convert(_)));
        let a = &p.outputs[0].args;
        assert!(a.windows(2).any(|w| w == ["-c:a:0", "libopus"]) && a.windows(2).any(|w| w == ["-c:a:1", "libopus"]), "{a:?}");
        // WAV は MP4 に入れられない
        assert!(!audio_fits(0, AudioFormat::Wav) && audio_fits(1, AudioFormat::Wav));
        assert!(mp4(true, AudioMode::Convert(AudioFormat::Wav)).refused.is_some());
        // 音声を入れない
        let p = mp4(true, AudioMode::Remove);
        assert_eq!(p.outputs[0].args.iter().filter(|x| *x == "-map").count(), 1);
        // 映像を入れない (MP4 に音声だけ)
        let p = mp4(false, AudioMode::Keep);
        assert_eq!(p.streams[0].1, Action::Drop("映像を入れない".into()));
        assert_eq!(p.outputs[0].ext, "mp4");
        // どちらも入れないなら作れない
        assert!(mp4(false, AudioMode::Remove).refused.is_some());
        assert!(plan(&s, &[], Target::Nothing, AacEncoder::Ffmpeg).refused.is_some());
    }

    #[test]
    fn audio_targets() {
        let s = [st(0, StreamKind::Video, "h264"), st(1, StreamKind::Audio, "aac"), st(2, StreamKind::Audio, "opus")];
        let p = plan(&s, &[], Target::AudioCopy, AacEncoder::Ffmpeg);
        assert_eq!(p.outputs.len(), 2);
        assert_eq!((p.outputs[0].ext.as_str(), p.outputs[1].ext.as_str()), ("m4a", "opus"));
        assert_eq!(p.outputs[1].suffix, " (音声 2)");
        let p = plan(&s, &[true, true, false], Target::Audio(AudioFormat::Flac), AacEncoder::Ffmpeg);
        assert_eq!(p.outputs.len(), 1);
        assert!(p.outputs[0].args.windows(2).any(|w| w == ["-compression_level", "12"]));
        let fdk = aac_args(AacEncoder::Fdk, 0, 2, 44100);
        assert!(fdk.windows(2).any(|w| w == ["-b:a:0", "512k"]));
        assert!(aac_args(AacEncoder::Fdk, 0, 2, 48000).windows(2).any(|w| w == ["-b:a:0", "576k"]));
        assert!(aac_args(AacEncoder::Ffmpeg, 0, 1, 48000).windows(2).any(|w| w == ["-b:a:0", "288k"]));
    }

    /// 入れられないものは変換するか外す: MKV の mov_text と Blu-ray の PCM、MP4 のフォントの添付、WAV の Blu-ray の PCM。多チャンネルの AAC は FFmpeg で
    #[test]
    fn unsupported_streams_are_not_copied() {
        let mkv = |s: &[StreamInfo]| plan(s, &[], Target::Video { format: 2, video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg);
        let p = mkv(&[st(0, StreamKind::Video, "h264"), st(1, StreamKind::Audio, "pcm_bluray"), st(2, StreamKind::Audio, "pcm_s24le"), st(3, StreamKind::Subtitle, "ass"), st(4, StreamKind::Subtitle, "mov_text"), st(5, StreamKind::Other, "ttf")]);
        assert_eq!(p.streams.iter().map(|x| x.1.clone()).collect::<Vec<_>>(), [Action::Copy, Action::Convert("FLAC".into()), Action::Copy, Action::Copy, Action::Convert("SRT".into()), Action::Copy]);
        let a = &p.outputs[0].args;
        assert!(a.windows(2).any(|w| w == ["-c:a:0", "flac"]) && a.windows(2).any(|w| w == ["-c:s:1", "srt"]), "{a:?}");
        let p = plan(&[st(0, StreamKind::Video, "h264"), st(1, StreamKind::Other, "ttf"), st(2, StreamKind::Other, "png")], &[], Target::Video { format: 0, video: true, audio: AudioMode::Keep }, AacEncoder::Ffmpeg);
        assert!(matches!(p.streams[1].1, Action::Drop(_)) && p.streams[2].1 == Action::Copy);
        let mut blu = st(1, StreamKind::Audio, "pcm_bluray");
        blu.bits = 24;
        let p = plan(&[blu, st(2, StreamKind::Audio, "pcm_s16le")], &[], Target::AudioCopy, AacEncoder::Ffmpeg);
        assert_eq!((p.streams[0].1.clone(), p.streams[1].1.clone()), (Action::Convert("WAV (24-Bit)".into()), Action::Copy));
        assert!(p.outputs[0].ext == "wav" && p.outputs[0].args.windows(2).any(|w| w == ["-c:a", "pcm_s24le"]));
        let mut s51 = st(1, StreamKind::Audio, "dts");
        s51.channels = 6;
        let p = plan(&[st(0, StreamKind::Video, "h264"), s51, st(2, StreamKind::Audio, "dts")], &[], Target::Video { format: 0, video: true, audio: AudioMode::Keep }, AacEncoder::CoreAudio);
        assert_eq!(p.streams[1].1, Action::Convert("FFmpeg AAC 960kbps (6ch)".into()));
        let a = &p.outputs[0].args;
        assert!(a.windows(2).any(|w| w == ["-c:a:0", "aac"]) && a.windows(2).any(|w| w == ["-b:a:0", "960k"]) && a.windows(2).any(|w| w == ["-c:a:1", "aac_at"]), "{a:?}");
    }

    #[test]
    fn names_do_not_overwrite() {
        let dir = std::env::temp_dir().join(format!("ltv-conv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("a.mov");
        std::fs::write(&input, b"x").unwrap();
        std::fs::write(dir.join("a.mp4"), b"x").unwrap();
        assert_eq!(output_path(&input, None, "", "mp4", &[]), dir.join("a (2).mp4"));
        assert_eq!(output_path(&input, None, "", "mov", &[]), dir.join("a (2).mov"));
        assert_eq!(output_path(&input, None, "", "mkv", &[dir.join("a.mkv")]), dir.join("a (2).mkv"));
        // 大文字と小文字だけが違う名前も同じとみなす
        assert_eq!(output_path(&dir.join("B.mov"), None, "", "mkv", &[dir.join("b.mkv")]), dir.join("B (2).mkv"));
        // 保存先を指定したとき: そのフォルダに作る (入力と同じ名前でも、元のファイルとは別)
        let other = dir.join("out");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(output_path(&input, Some(&other), "", "mov", &[]), other.join("a.mov"));
        std::fs::write(other.join("a.mp4"), b"x").unwrap();
        assert_eq!(output_path(&input, Some(&other), "", "mp4", &[]), other.join("a (2).mp4"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(custom_ext(&["-i".into(), IN.into(), format!("{OUT}.MKV")]), Some("mkv".into()));
    }
}

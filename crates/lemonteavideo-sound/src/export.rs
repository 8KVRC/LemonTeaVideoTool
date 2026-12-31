//! 書き出し。マスターとトラックごとの音（パラ）を、選んだ形式でまとめて作る。1 つのトラックを、クリップごとのファイルに分けることもできる（`each`）。曲を鳴らすのは 1 回だけで、形式ごとのエンコーダーに同時に渡す。
//!
//! 決まり（ユーザーの指示。`docs/DAW.md` の 10）:
//! - 非可逆の形式は、ビットレートを選ばせない（Opus 510 kbps と、小さいもの用の 192 kbps・CoreAudio と FFmpeg の AAC 320 kbps・
//!   FDK-AAC はサンプリングレートの 6 倍 x チャンネル数・MP3 320 kbps）。FFmpeg で作るものの `-cutoff` は 20000
//! - 深さを下げるときは、ここで TPDF ディザーを掛けて整数にしてから、エンコーダーに渡す

use crate::Result;
use crate::bank::Bank;
use crate::render::{Span, Target, render};
use crate::src::Resampler;
use crate::tags::{self, Cover, Tags};
use lemonteavideo_media::coreaudio_aac as ca;
use lemonteavideo_media::encoders::{ffmpeg_cmd, stdout_of};
use lemonteavideo_media::formats::{AacEncoder, aac_args};
use lemonteavideo_media::wav_file::WavFile;
use lemonteavideo_song::model::{Source, TrackKind};
use lemonteavideo_song::Song;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Wav,
    Aiff,
    Wavpack,
    Flac,
    Opus,
    Aac,
    Mp3,
}

/// サンプルの深さ
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    Int16,
    Int24,
    Int32,
    Float32,
    Float64,
}

/// AAC のエンコーダー
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Aac {
    CoreAudio,
    Fdk,
    Ffmpeg,
}

impl Depth {
    pub fn label(self) -> &'static str {
        match self {
            Depth::Int16 => "16-bit int",
            Depth::Int24 => "24-bit int",
            Depth::Int32 => "32-bit int",
            Depth::Float32 => "32-bit float",
            Depth::Float64 => "64-bit float",
        }
    }

    pub fn bytes(self) -> u64 {
        match self {
            Depth::Int16 => 2,
            Depth::Int24 => 3,
            Depth::Int32 | Depth::Float32 => 4,
            Depth::Float64 => 8,
        }
    }

    /// ffmpeg の生の入力の形式と、PCM のコーデックの名前（`le` か `be` を付ける前）
    fn raw(self) -> &'static str {
        match self {
            Depth::Int16 => "s16",
            Depth::Int24 => "s24",
            Depth::Int32 => "s32",
            Depth::Float32 => "f32",
            Depth::Float64 => "f64",
        }
    }
}

impl Aac {
    pub const ALL: [Aac; 3] = [Aac::CoreAudio, Aac::Fdk, Aac::Ffmpeg];

    pub fn label(self) -> &'static str {
        match self {
            Aac::CoreAudio => "CoreAudio AAC",
            Aac::Fdk => "FDK-AAC",
            Aac::Ffmpeg => "FFmpeg Native AAC",
        }
    }
}

impl Format {
    pub const ALL: [Format; 7] = [Format::Wav, Format::Aiff, Format::Wavpack, Format::Flac, Format::Opus, Format::Aac, Format::Mp3];
    /// パラで使える形式
    pub const LOSSLESS: [Format; 4] = [Format::Wav, Format::Aiff, Format::Wavpack, Format::Flac];

    pub fn label(self) -> &'static str {
        match self {
            Format::Wav => "WAV",
            Format::Aiff => "AIFF",
            Format::Wavpack => "WavPack",
            Format::Flac => "FLAC",
            Format::Opus => "Opus",
            Format::Aac => "AAC",
            Format::Mp3 => "MP3",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Aiff => "aiff",
            Format::Wavpack => "wv",
            Format::Flac => "flac",
            Format::Opus => "opus",
            Format::Aac => "m4a",
            Format::Mp3 => "mp3",
        }
    }

    pub fn lossless(self) -> bool {
        Format::LOSSLESS.contains(&self)
    }

    /// 選べる深さ（はじめのものが先）
    pub fn depths(self, aac: Option<Aac>) -> &'static [Depth] {
        use Depth::*;
        match self {
            // ミックスの内部と同じ値のまま残せて、0 dB を超えた所も切れない
            Format::Wav => &[Float32, Int24, Int16, Int32, Float64],
            Format::Aiff => &[Int24, Int16, Int32, Float32, Float64],
            Format::Wavpack => &[Float32, Int16, Int24, Int32],
            Format::Flac => &[Int24, Int16],
            Format::Opus => &[Float32, Int16],
            // 古い機器のためにわざわざ選ぶ形式なので、その時代の 16 ビットをはじめに
            Format::Aac if aac == Some(Aac::Fdk) => &[Int16],
            Format::Aac => &[Int16, Float32],
            Format::Mp3 => &[Int16, Int24],
        }
    }

    /// 選べるサンプリングレート
    pub fn rates(self) -> &'static [u32] {
        match self {
            Format::Opus => &[48000],
            Format::Aac => &[44100, 48000, 88200, 96000],
            Format::Mp3 => &[44100, 48000],
            _ => &[44100, 48000, 88200, 96000, 176400, 192000],
        }
    }

    /// 決めていないときのサンプリングレート（`song` は曲のもの）
    pub fn usual_rate(self, song: u32) -> u32 {
        match self {
            Format::Opus => 48000,
            Format::Aac if song == 44100 => 44100,
            Format::Aac => 48000,
            Format::Mp3 => 44100,
            _ => song,
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Aiff => "aiff",
            Format::Wavpack => "wv",
            Format::Flac => "flac",
            Format::Opus => "opus",
            Format::Aac => "ipod",
            Format::Mp3 => "mp3",
        }
    }
}

/// 1 つの形式の決め方。書いていないものは、はじめの値
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Output {
    pub format: Format,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<Depth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// AAC のエンコーダー（なければ、使えるものから CoreAudio・FDK・FFmpeg の順）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<Aac>,
    /// Opus を小さく（192 kbps）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub small: bool,
    /// ディザー（なければ自動: 深さを下げるときに掛け、もうその深さに乗っている音には掛けない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dither: Option<bool>,
    /// WAV に、曲の情報を入れない（音だけにする）。ほかの形式には、いつも入れる
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bare: bool,
    /// モノラルにする（左右の平均。可逆の形式だけ）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mono: bool,
}

impl Output {
    pub fn new(format: Format) -> Output {
        Output { format, depth: None, sample_rate: None, encoder: None, small: false, dither: None, bare: false, mono: false }
    }

    fn channels(&self) -> u16 {
        if self.mono && self.format.lossless() { 1 } else { 2 }
    }

    /// 曲の情報を入れるか
    pub fn tagged(&self) -> bool {
        self.format != Format::Wav || !self.bare
    }

    pub fn depth(&self) -> Depth {
        let all = self.format.depths(self.encoder);
        self.depth.filter(|d| all.contains(d)).unwrap_or(all[0])
    }

    pub fn rate(&self, song: u32) -> u32 {
        self.sample_rate.filter(|r| self.format.rates().contains(r) || self.format.lossless() && *r == song).unwrap_or(self.format.usual_rate(song))
    }

    /// 決まっているビットレート（kbps。可逆なら None）
    pub fn kbps(&self, song: u32) -> Option<u32> {
        Some(match self.format {
            Format::Opus if self.small => 192,
            Format::Opus => 510,
            Format::Aac if self.encoder == Some(Aac::Fdk) => fdk_kbps(self.rate(song), 2),
            Format::Aac | Format::Mp3 => 320,
            _ => return None,
        })
    }

    /// できる大きさのだいたいの見込み（バイト。可逆圧縮は、圧縮する前の大きさ）
    pub fn bytes(&self, song: u32, secs: f64) -> u64 {
        match self.kbps(song) {
            Some(k) => (secs * k as f64 * 125.0) as u64,
            None => (secs * self.rate(song) as f64) as u64 * self.channels() as u64 * self.depth().bytes(),
        }
    }

    /// 同じ拡張子のものが並ぶときに、名前に付ける見分け。`full` なら、深さとサンプリングレートも
    fn tag(&self, full: bool) -> String {
        let deep = || format!("{}{}", self.depth().label().replace(" int", ""), self.sample_rate.map(|r| format!(" {}kHz", r as f64 / 1000.0)).unwrap_or_default());
        let kind = match self.format {
            Format::Opus => if self.small { "192kbps" } else { "510kbps" }.to_string(),
            Format::Aac => self.encoder.unwrap_or(Aac::Ffmpeg).label().replace(" AAC", "").replace("FFmpeg Native", "FFmpeg"),
            _ => return deep(),
        };
        if full { format!("{kind} {}", deep()) } else { kind }
    }
}

/// FDK-AAC のビットレート（上限のサンプリングレートの 6 倍 x チャンネル数。44.1 kHz は、切りのよい 1 チャンネル 256 kbps）
pub fn fdk_kbps(rate: u32, channels: u32) -> u32 {
    aac_args(AacEncoder::Fdk, 0, channels, rate).windows(2).find(|w| w[0].starts_with("-b:a")).and_then(|w| w[1].trim_end_matches('k').parse().ok()).unwrap_or(0)
}

/// 使える AAC のエンコーダー（CoreAudio は、この PC にあるとき。FDK は、使う ffmpeg に入っているとき）
pub fn aac_encoders(ffmpeg: &Path) -> Vec<Aac> {
    let mut v = Vec::new();
    if ca::available() {
        v.push(Aac::CoreAudio);
    }
    if stdout_of(ffmpeg, &["-hide_banner", "-encoders"]).split_whitespace().any(|w| w == "libfdk_aac") {
        v.push(Aac::Fdk);
    }
    v.push(Aac::Ffmpeg);
    v
}

/// 作るファイルの 1 つ
#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub target: Target,
    pub output: Output,
    pub path: PathBuf,
}

pub struct Job<'a> {
    pub song: &'a Arc<Song>,
    pub bank: &'a Bank,
    pub ffmpeg: &'a Path,
    pub span: Span,
    pub files: Vec<File>,
    /// ファイルに書く曲の情報（`tags::of`）と、ジャケットの画像。パラには、曲名にトラックの名前を添えて、画像は入れない
    pub tags: Tags,
    pub cover: Option<PathBuf>,
}

/// マスターを測ったもの
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loudness {
    /// 全体のラウドネス（LUFS）と、その幅（LU）
    pub lufs: Option<f64>,
    pub range: Option<f64>,
    /// 一番大きい所（dBFS）と、サンプルの間の山まで見たもの（dBTP）
    pub peak: f64,
    pub true_peak: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub files: Vec<Written>,
    pub loudness: Loudness,
    /// 余韻の途中で終わった（最後の所の音がまだ大きい）
    pub cut_off: bool,
    /// クリップごとの書き出しで、決めた大きさまで上げられなかった数（いちばん大きい所が -1 dB を超えるので）
    pub limited: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    pub path: PathBuf,
    pub bytes: u64,
    /// 0 dB を超えて切れたサンプルの数
    pub clipped: u64,
}

type Block = Arc<[Vec<f64>; 2]>;

/// 渡す 1 回分の長さ
const CHUNK: usize = 8192;

/// この曲で使っている素材と、音色のファイル。別の書き方（割り当てたドライブとネットワークの場所など）でも、同じファイルなら分かる
pub struct Used(std::collections::HashSet<String>);

impl Used {
    pub fn of(song: &Song) -> Used {
        let sounds = song.tracks.iter().filter_map(|t| if let Source::File { path, .. } = &t.source { Some(path) } else { None });
        Used(song.media.iter().map(|m| &m.path).chain(sounds).flat_map(|p| { let p = Path::new(p); [Some(Self::key(p)), std::fs::canonicalize(p).ok().map(|p| Self::key(&p))] }).flatten().collect())
    }

    fn key(p: &Path) -> String {
        p.to_string_lossy().replace('/', "\\").to_lowercase()
    }

    pub fn has(&self, p: &Path) -> bool {
        self.0.contains(&Self::key(p)) || std::fs::canonicalize(p).is_ok_and(|p| self.0.contains(&Self::key(&p)))
    }
}

/// この曲で使っている素材か、音色のファイルか
pub fn in_use(song: &Song, p: &Path) -> bool {
    Used::of(song).has(p)
}

/// 決めていない AAC のエンコーダーを、使える中でいちばんよいものに
pub fn choose_encoder(list: &mut [Output], ffmpeg: &Path) {
    if list.iter().any(|o| o.format == Format::Aac && o.encoder.is_none()) {
        let best = aac_encoders(ffmpeg).first().copied();
        list.iter_mut().filter(|o| o.format == Format::Aac && o.encoder.is_none()).for_each(|o| o.encoder = best);
    }
}

/// パラにする曲: ソロを外す。書き出すトラック（`picked`）のミュートも外し、`dry` ならエフェクトも通さない
pub fn for_stems(song: &Song, picked: &[String], dry: bool) -> Song {
    let mut song = song.clone();
    for t in &mut song.tracks {
        let t = Arc::make_mut(t);
        t.channel.solo = false;
        t.channel.mute &= !picked.contains(&t.id);
        if dry {
            // クリップをまるごと編集するもの（ARA2）は、エフェクトではなく、クリップの中身
            t.channel.inserts.retain(|i| i.ara);
        }
    }
    song
}

/// パラにするトラックの、はじめの選び方（鳴っているもの）
pub fn stem_tracks(song: &Song) -> Vec<String> {
    song.tracks.iter().filter(|t| !t.channel.mute && !t.channel.cue && (t.kind == TrackKind::Bus || !t.clips.is_empty())).map(|t| t.id.clone()).collect()
}

/// できたファイルを、まとめて本当の名前にする。1 つでもできなければ、前からあったファイルも、全部元のまま
fn settle(list: &[(PathBuf, PathBuf)]) -> Result<()> {
    let mut done: Vec<(&PathBuf, Option<PathBuf>)> = Vec::new();
    let mut fail = None;
    for (tmp, to) in list {
        let old = to.exists().then(|| part(to, ".old.part"));
        let r = match &old {
            Some(o) => std::fs::rename(to, o),
            None => Ok(()),
        }
        .and_then(|_| {
            std::fs::rename(tmp, to).inspect_err(|_| {
                if let Some(o) = &old {
                    let _ = std::fs::rename(o, to);
                }
            })
        });
        match r {
            Ok(()) => done.push((to, old)),
            Err(e) => {
                fail = Some(format!("{}: {e}", to.display()));
                break;
            }
        }
    }
    for (to, old) in done {
        match (&fail, old) {
            (Some(_), Some(o)) => drop(std::fs::rename(o, to)),
            (Some(_), None) => drop(std::fs::remove_file(to)),
            (None, Some(o)) => drop(std::fs::remove_file(o)),
            (None, None) => {}
        }
    }
    match fail {
        Some(e) => {
            list.iter().for_each(|(tmp, _)| drop(std::fs::remove_file(tmp)));
            Err(e)
        }
        None => Ok(()),
    }
}

/// 書き出す。途中で失敗した・中止したら、作りかけのファイルは残さず、前からあったファイルは元のまま
pub fn run(job: &Job, stop: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Report> {
    let rate = job.song.settings.sample_rate;
    let mut files = job.files.clone();
    let mut outs: Vec<Output> = files.iter().map(|f| f.output.clone()).collect();
    choose_encoder(&mut outs, job.ffmpeg);
    files.iter_mut().zip(outs).for_each(|(f, o)| f.output = o);
    let used = Used::of(job.song);
    if let Some(f) = files.iter().find(|f| used.has(&f.path)) {
        return Err(tf!("{} は、この曲で使っている素材です。別の名前か、別のフォルダにしてください", f.path.display()));
    }
    for f in &files {
        if f.output.format == Format::Aiff && f.output.bytes(rate, job.span.len as f64 / rate as f64) > u32::MAX as u64 - (1 << 20) {
            return Err(tr!("AIFF は 4 GB までのファイルしか作れません。WAV (4 GB を超えると RF64 になります) か WavPack を選んでください").into());
        }
    }
    let cover = job.cover.as_deref().filter(|_| files.iter().any(|f| f.target == Target::Master && f.output.tagged())).map(|p| Cover::new(job.ffmpeg, p)).transpose()?;
    // 音ごとに 1 度だけ作る。マスターは、測るためにいつも作る
    let mut targets = vec![Target::Master];
    for f in &files {
        if !targets.contains(&f.target) {
            targets.push(f.target.clone());
        }
    }
    // どれか 1 つでも失敗したら、全部止める
    let fail: Mutex<Option<String>> = Mutex::new(None);
    let quit = AtomicBool::new(false);
    std::thread::scope(|s| {
        let mut to: Vec<Vec<std::sync::mpsc::SyncSender<Block>>> = vec![Vec::new(); targets.len()];
        let mut writers = Vec::new();
        for f in &files {
            let (tx, rx) = sync_channel::<Block>(16);
            to[targets.iter().position(|t| *t == f.target).unwrap()].push(tx);
            let (fail, quit, cover) = (&fail, &quit, cover.as_ref());
            writers.push(s.spawn(move || {
                let mut tags = job.tags.clone();
                if let Target::Track(id) = &f.target
                    && let (Some(x), Some(n)) = (tags.iter_mut().find(|x| x.0 == "title"), job.song.track(id).map(|t| t.name.trim()).filter(|n| !n.is_empty()))
                {
                    x.1 = format!("{} - {n}", x.1);
                }
                let put = Put { rate, ffmpeg: job.ffmpeg, tags, cover: cover.filter(|_| f.target == Target::Master), len: job.span.len };
                let r = write(&f.path, &f.output, &put, rx, quit);
                if let Err(e) = &r {
                    fail.lock().unwrap().get_or_insert(e.clone());
                    quit.store(true, Ordering::Relaxed);
                }
                r
            }));
        }
        let (tx, rx) = sync_channel::<Block>(16);
        to[0].push(tx);
        let meter = s.spawn(move || measure(rx, rate));
        let mut held: Vec<[Vec<f64>; 2]> = vec![[Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)]; targets.len()];
        let send = |i: usize, held: &mut [Vec<f64>; 2]| -> Result<()> {
            if held[0].is_empty() {
                return Ok(());
            }
            let b: Block = Arc::new(std::mem::replace(held, [Vec::with_capacity(CHUNK), Vec::with_capacity(CHUNK)]));
            to[i].iter().try_for_each(|t| t.send(b.clone()).map_err(|_| String::new()))
        };
        let made = render(job.song, job.bank, job.span, &targets, stop, &mut |p| progress(p * 0.97), &mut |i, [l, r]| {
            held[i][0].extend_from_slice(l);
            held[i][1].extend_from_slice(r);
            if quit.load(Ordering::Relaxed) {
                return Err(String::new());
            }
            if held[i][0].len() >= CHUNK { send(i, &mut held[i]) } else { Ok(()) }
        })
        .and_then(|_| held.iter_mut().enumerate().try_for_each(|(i, h)| send(i, h)));
        if made.is_err() {
            quit.store(true, Ordering::Relaxed);
        }
        drop(to);
        let made_files: Vec<Result<Written>> = writers.into_iter().map(|w| w.join().unwrap_or_else(|_| Err(tr!("書き出しの途中で問題が起きました").into()))).collect();
        let (loudness, end) = meter.join().unwrap_or_default();
        let error = made.err().filter(|e| !e.is_empty()).or_else(|| fail.lock().unwrap().take()).or_else(|| made_files.iter().find_map(|f| f.as_ref().err().cloned()));
        if let Some(e) = error {
            // できあがっていたものも消す（一部だけが残らないように）
            for f in made_files.iter().flatten() {
                let _ = std::fs::remove_file(part(&f.path, ".part"));
            }
            return Err(e);
        }
        let made: Vec<Written> = made_files.into_iter().flatten().collect();
        settle(&made.iter().map(|f| (part(&f.path, ".part"), f.path.clone())).collect::<Vec<_>>())?;
        progress(1.0);
        Ok(Report { files: made, loudness, cut_off: end > 1e-3 && job.song.settings.tail > 0.0, limited: 0 })
    })
}

/// クリップごとの書き出し。1 つのトラックを、エフェクトも掛けて鳴らして、クリップごとのファイルに分ける
pub struct Each<'a> {
    pub song: &'a Arc<Song>,
    pub bank: &'a Bank,
    pub ffmpeg: &'a Path,
    pub track: String,
    pub output: Output,
    pub folder: PathBuf,
    /// エフェクトを掛けたあとの音量を、この大きさ（LUFS）にそろえる
    pub lufs: Option<f64>,
}

/// クリップごとの範囲
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub path: PathBuf,
    pub span: Span,
    /// 前後に足す、本当の無音（隣のクリップか曲の頭に掛かって、トラックの音から取れない分）
    pub lead: u64,
    pub trail: u64,
}

impl Piece {
    pub fn len(&self) -> u64 {
        self.lead + self.span.len + self.trail
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// トラックのクリップを、並びの順に。ファイルの名前は、クリップの名前（なければ素材の名前）で、重なれば番号を付ける。
/// 範囲には、前後に足す無音（`AudioClip::pad`）も入る。ミュートしたクリップは除く
pub fn pieces(song: &Song, track: &str, folder: &Path, format: Format) -> Vec<Piece> {
    let (map, rate) = (song.map(), song.settings.sample_rate as f64);
    let Some(t) = song.track(track) else { return Vec::new() };
    let mut clips: Vec<_> = t.clips.iter().filter(|c| !c.mute).filter_map(|c| Some((c, c.as_audio()?))).collect();
    clips.sort_by_key(|c| c.0.at);
    let spans: Vec<(i64, i64)> = clips.iter().map(|c| crate::ara::range(c.0, &map, rate)).collect();
    let mut used = std::collections::HashSet::new();
    let mut before = 0i64;
    clips
        .into_iter()
        .enumerate()
        .map(|(i, (c, a))| {
            let source = || song.media.iter().find(|m| m.id == a.media).map(|m| Path::new(m.name()).file_stem().unwrap_or_default().to_string_lossy().into_owned()).unwrap_or_default();
            let base = file_name(&if c.name.trim().is_empty() { source() } else { c.name.clone() });
            let mut n = base.clone();
            let mut k = 2;
            while !used.insert(n.to_lowercase()) {
                n = format!("{base} {k}");
                k += 1;
            }
            let (from, to) = spans[i];
            let pad = a.pad.map(|p| (p * rate).round() as i64);
            // 前のクリップの終わりから、次のクリップの始まりまでの間だけ（エフェクトの余韻も、その分は入る）
            let head = pad[0].min((from - before).max(0)).min(from.max(0));
            let tail = pad[1].min(spans.get(i + 1).map_or(i64::MAX, |n| (n.0 - to).max(0)));
            before = before.max(to);
            let from = from - head;
            let cut = (-from).max(0);
            let len = (to + tail - from - cut).max(0) as u64;
            Piece { path: folder.join(format!("{n}.{}", format.ext())), span: Span { from: from.max(0) as u64, len }, lead: (pad[0] - head) as u64, trail: (pad[1] - tail) as u64 }
        })
        .filter(|p| p.span.len > 0)
        .collect()
}

/// `each` の、クリップごとに音を受け取るもの
type Hand<'a> = dyn FnMut(usize, [&[f64]; 2]) -> Result<()> + 'a;

/// トラックを 1 回鳴らして、クリップごとに分けて `hand` に渡す（クリップが重なる所は、両方に）
fn deal(song: &Arc<Song>, bank: &Bank, track: &str, list: &[Piece], stop: &AtomicBool, progress: &mut dyn FnMut(f64), hand: &mut Hand) -> Result<()> {
    let (Some(from), Some(end)) = (list.iter().map(|p| p.span.from).min(), list.iter().map(|p| p.span.from + p.span.len).max()) else { return Ok(()) };
    let mut at = from;
    let mut first = 0;
    render(song, bank, Span { from, len: end - from }, &[Target::Track(track.into())], stop, progress, &mut |_, [l, r]| {
        let next = at + l.len() as u64;
        while first < list.len() && list[first].span.from + list[first].span.len <= at {
            first += 1;
        }
        for (i, p) in list.iter().enumerate().skip(first).take_while(|(_, p)| p.span.from < next) {
            let (a, b) = (p.span.from.max(at), (p.span.from + p.span.len).min(next));
            if a < b {
                let (a, b) = ((a - at) as usize, (b - at) as usize);
                hand(i, [&l[a..b], &r[a..b]])?;
            }
        }
        at = next;
        Ok(())
    })
}

/// クリップごとに書き出す。途中で失敗した・中止したら、作りかけのファイルは残さず、前からあったファイルは元のまま
pub fn each(job: &Each, stop: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Report> {
    use crate::clips::Meter;
    let rate = job.song.settings.sample_rate;
    let list = pieces(job.song, &job.track, &job.folder, job.output.format);
    if list.is_empty() {
        return Err(tr!("このトラックには、書き出す音声のクリップがありません").into());
    }
    let used = Used::of(job.song);
    if let Some(p) = list.iter().find(|p| used.has(&p.path)) {
        return Err(tf!("{} は、この曲で使っている素材です。別の名前か、別のフォルダにしてください", p.path.display()));
    }
    if job.output.format == Format::Aiff && list.iter().any(|p| job.output.bytes(rate, p.len() as f64 / rate as f64) > u32::MAX as u64 - (1 << 20)) {
        return Err(tr!("AIFF は 4 GB までのファイルしか作れません。WAV (4 GB を超えると RF64 になります) か WavPack を選んでください").into());
    }
    // ほかのトラックは鳴らさない（使えないプラグインがあっても、関係ない）
    let mut song = for_stems(job.song, std::slice::from_ref(&job.track), false);
    for t in song.tracks.iter_mut().filter(|t| t.id != job.track).map(Arc::make_mut) {
        t.clips.clear();
        t.channel.inserts.clear();
        t.source = Source::default();
    }
    Arc::make_mut(&mut song.master).inserts.clear();
    let song = Arc::new(song);
    // エフェクトのあとの大きさは、鳴らしてみないと分からないので、先に 1 回鳴らして測る
    let two = job.lufs.is_some();
    let mut gains = vec![(0.0, false); list.len()];
    if let Some(lufs) = job.lufs {
        let mut meters: Vec<Option<Meter>> = list.iter().map(|_| None).collect();
        let mut got = vec![0u64; list.len()];
        deal(&song, job.bank, &job.track, &list, stop, &mut |p| progress(p * 0.5), &mut |i, x| {
            let m = meters[i].get_or_insert_with(|| Meter::new(job.output.channels() as u32, rate));
            if job.output.channels() == 1 {
                m.feed(&[&x[0].iter().zip(x[1]).map(|(a, b)| (a + b) * 0.5).collect::<Vec<_>>()]);
            } else {
                m.feed(&x);
            }
            got[i] += x[0].len() as u64;
            if got[i] >= list[i].span.len && let Some(mut m) = meters[i].take() {
                gains[i] = m.gain(lufs);
            }
            Ok(())
        })?;
    }
    let (fail, quit) = (Mutex::new(None::<String>), AtomicBool::new(false));
    std::thread::scope(|s| {
        type Writing<'s> = std::thread::ScopedJoinHandle<'s, Result<Written>>;
        let mut open: Vec<Option<std::sync::mpsc::SyncSender<Block>>> = list.iter().map(|_| None).collect();
        let mut got = vec![0u64; list.len()];
        let mut writing: Vec<(usize, Writing)> = Vec::new();
        let mut files: Vec<Result<Written>> = Vec::new();
        let silence = |t: &std::sync::mpsc::SyncSender<Block>, n: u64| {
            for k in (0..n).step_by(CHUNK) {
                let z = vec![0.0; (n - k).min(CHUNK as u64) as usize];
                let _ = t.send(Arc::new([z.clone(), z]));
            }
        };
        let wait = |w: Writing| w.join().unwrap_or_else(|_| Err(tr!("書き出しの途中で問題が起きました").into()));
        let made = deal(&song, job.bank, &job.track, &list, stop, &mut |p| progress(if two { 0.5 + p * 0.48 } else { p * 0.98 }), &mut |i, x| {
            if quit.load(Ordering::Relaxed) {
                return Err(String::new());
            }
            if open[i].is_none() {
                // 渡し終えたものが 8 個たまったら、書き終わるのを待つ（まだ渡している途中のものは、待つと進まなくなる）
                while writing.iter().filter(|w| open[w.0].is_none()).count() >= 8 {
                    let k = writing.iter().position(|w| open[w.0].is_none()).unwrap_or(0);
                    files.push(wait(writing.remove(k).1));
                }
                let (tx, rx) = sync_channel::<Block>(16);
                let (p, o, fail, quit) = (&list[i], &job.output, &fail, &quit);
                let put = Put { rate, ffmpeg: job.ffmpeg, tags: Tags::new(), cover: None, len: p.len() };
                writing.push((i, s.spawn(move || {
                    let r = write(&p.path, o, &put, rx, quit);
                    if let Err(e) = &r {
                        fail.lock().unwrap().get_or_insert(e.clone());
                        quit.store(true, Ordering::Relaxed);
                    }
                    r
                })));
                silence(&tx, p.lead);
                open[i] = Some(tx);
            }
            let k = 10f64.powf(gains[i].0 / 20.0);
            let block: Block = Arc::new(x.map(|c| if k == 1.0 { c.to_vec() } else { c.iter().map(|v| v * k).collect() }));
            let sent = open[i].as_ref().is_some_and(|t| t.send(block).is_ok());
            got[i] += x[0].len() as u64;
            if got[i] >= list[i].span.len && let Some(t) = open[i].take() {
                silence(&t, list[i].trail);
            }
            if sent { Ok(()) } else { Err(String::new()) }
        });
        if made.is_err() {
            quit.store(true, Ordering::Relaxed);
        }
        drop(open);
        files.extend(writing.into_iter().map(|w| wait(w.1)));
        let error = made.err().filter(|e| !e.is_empty()).or_else(|| fail.lock().unwrap().take()).or_else(|| files.iter().find_map(|f| f.as_ref().err().cloned()));
        if let Some(e) = error {
            for f in files.iter().flatten() {
                let _ = std::fs::remove_file(part(&f.path, ".part"));
            }
            return Err(e);
        }
        let files: Vec<Written> = files.into_iter().flatten().collect();
        settle(&files.iter().map(|f| (part(&f.path, ".part"), f.path.clone())).collect::<Vec<_>>())?;
        progress(1.0);
        Ok(Report { files, limited: gains.iter().filter(|g| g.1).count(), ..Default::default() })
    })
}

/// 測る。もう 1 つは、最後の 20 ミリ秒の大きさ
fn measure(rx: Receiver<Block>, rate: u32) -> (Loudness, f64) {
    use ebur128::Mode;
    let mut m = ebur128::EbuR128::new(2, rate, Mode::I | Mode::LRA | Mode::TRUE_PEAK | Mode::SAMPLE_PEAK).ok();
    let mut last: std::collections::VecDeque<f64> = Default::default();
    let keep = rate as usize / 50;
    for b in rx {
        if let Some(m) = &mut m {
            m.add_frames_planar_f64(&[&b[0], &b[1]]).ok();
        }
        last.extend(b[0].iter().zip(&b[1]).map(|(a, b)| a.abs().max(b.abs())));
        while last.len() > keep {
            last.pop_front();
        }
    }
    let Some(m) = m else { return Default::default() };
    let db = |v: f64| if v > 0.0 { 20.0 * v.log10() } else { f64::NEG_INFINITY };
    let top = |f: &dyn Fn(u32) -> f64| db(f(0).max(f(1)));
    let l = Loudness {
        lufs: m.loudness_global().ok().filter(|v| v.is_finite()),
        range: m.loudness_range().ok().filter(|v| v.is_finite()),
        peak: top(&|c| m.sample_peak(c).unwrap_or(0.0)),
        true_peak: top(&|c| m.true_peak(c).unwrap_or(0.0)),
    };
    (l, last.iter().fold(0.0, |a: f64, b| a.max(*b)))
}

/// 整数・float の並びにする
struct Pack {
    depth: Depth,
    dither: Option<bool>,
    rng: u64,
    clipped: u64,
}

impl Pack {
    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    /// `x` はチャンネルごとの音
    fn put(&mut self, x: &[&[f64]], out: &mut Vec<u8>) {
        let bits = match self.depth {
            Depth::Int16 => 16,
            Depth::Int24 => 24,
            Depth::Int32 => 32,
            Depth::Float32 => {
                (0..x[0].len()).for_each(|i| x.iter().for_each(|c| out.extend((c[i] as f32).to_le_bytes())));
                return;
            }
            Depth::Float64 => {
                (0..x[0].len()).for_each(|i| x.iter().for_each(|c| out.extend(c[i].to_le_bytes())));
                return;
            }
        };
        let full = 2f64.powi(bits - 1);
        // 自動: この深さの目盛りに全部乗っている所（無音や、もとからその深さの音）には掛けない
        let on = self.dither.unwrap_or_else(|| bits <= 24 && x.iter().any(|c| c.iter().any(|v| { let s = v * full; s != s.round() })));
        let n = bits as usize / 8;
        for i in 0..x[0].len() {
            for c in x {
                let mut s = c[i] * full;
                if on {
                    s += self.random() - self.random();
                }
                let r = s.round();
                let k = r.clamp(-full, full - 1.0);
                // 1.0 ちょうどは、切れたうちに数えない
                self.clipped += (r > full || r < -full) as u64;
                out.extend_from_slice(&(k as i32).to_le_bytes()[..n]);
            }
        }
    }
}

/// 音の渡し先
enum Sink {
    Wav(WavFile),
    /// ffmpeg か、CoreAudio に渡すファイル
    Raw(Box<dyn Write>),
}

impl Sink {
    fn write(&mut self, d: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::Wav(w) => w.write(d),
            Sink::Raw(w) => w.write_all(d),
        }
    }

    /// `tail` は、WAV の最後に足すチャンク
    fn finish(self, tail: &[u8]) -> std::io::Result<()> {
        match self {
            Sink::Wav(w) => w.finish_with(tail).map(|_| ()),
            Sink::Raw(mut w) => w.flush(),
        }
    }
}

/// 途中でやめたときに止めて、作りかけを消す
struct Undo {
    child: Option<Child>,
    files: Vec<PathBuf>,
}

impl Drop for Undo {
    fn drop(&mut self) {
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
        }
        for f in &self.files {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// 作っている間の名前
fn part(p: &Path, add: &str) -> PathBuf {
    let mut n = p.file_name().unwrap_or_default().to_os_string();
    n.push(add);
    p.with_file_name(n)
}

/// 1 つのファイルに書くときの、形式のほかのこと
struct Put<'a> {
    /// 届く音のサンプリングレートと、長さ（サンプル）
    rate: u32,
    len: u64,
    ffmpeg: &'a Path,
    tags: Tags,
    cover: Option<&'a Cover>,
}

fn write(path: &Path, o: &Output, job: &Put, rx: Receiver<Block>, quit: &AtomicBool) -> Result<Written> {
    let (more, tags) = tags::args(o.format, &job.tags, job.cover);
    let wrap = if o.tagged() { tags::wrap(o.format, &job.tags, job.cover)? } else { Default::default() };
    let song = job.rate;
    let (rate, depth, channels) = (o.rate(song), o.depth(), o.channels());
    let encoder = o.encoder.unwrap_or(Aac::Ffmpeg);
    let core = o.format == Format::Aac && encoder == Aac::CoreAudio;
    let tmp = part(path, ".part");
    let raw = part(path, ".pcm.part");
    let adts = part(path, ".aac.part");
    let mut undo = Undo { child: None, files: vec![tmp.clone()] };
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let mut pack = Pack { depth, dither: o.dither, rng: 0x2545_f491_4f6c_dd1d ^ path.as_os_str().len() as u64, clipped: 0 };
    let mut errors = None;
    let mut to = if o.format == Format::Wav {
        // 曲の情報の書き方を決められるように、ffmpeg を通さない（4 GB を超えたら RF64）
        let _ = std::fs::remove_file(&tmp);
        Sink::Wav(WavFile::create(&tmp, rate, channels, depth.bytes() as u16 * 8, matches!(depth, Depth::Float32 | Depth::Float64)).map_err(|e| io(&tmp, e))?)
    } else if core {
        undo.files.extend([raw.clone(), adts.clone()]);
        Sink::Raw(Box::new(std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&raw).map_err(|e| io(&raw, e))?)))
    } else {
        let mut c = ffmpeg_cmd(job.ffmpeg);
        c.args(["-hide_banner", "-nostats", "-v", "error", "-y", "-f", &format!("{}le", depth.raw()), "-ar", &rate.to_string(), "-ac", &channels.to_string(), "-i", "pipe:0"]);
        c.args(&more).args(encode_args(o, song)).args(&tags).args(mux_args(o.format)).arg(&tmp);
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| tf!("ffmpeg を起動できません: {e}"))?;
        lemonteavideo_media::child::tie(&child);
        let mut e = child.stderr.take().unwrap();
        errors = Some(std::thread::spawn(move || {
            let mut s = Vec::new();
            let _ = e.read_to_end(&mut s);
            String::from_utf8_lossy(&s).into_owned()
        }));
        let w = child.stdin.take().unwrap();
        undo.child = Some(child);
        Sink::Raw(Box::new(w))
    };
    let mut rs = (rate != song).then(|| Resampler::new(song, rate));
    let mut bytes = Vec::new();
    let mut made = [Vec::new(), Vec::new()];
    let mut broken = None;
    let mut mid = Vec::new();
    let mut put = |x: [&[f64]; 2], to: &mut Sink| {
        bytes.clear();
        if channels == 1 {
            mid.clear();
            mid.extend(x[0].iter().zip(x[1]).map(|(a, b)| (a + b) * 0.5));
            pack.put(&[&mid], &mut bytes);
            return to.write(&bytes);
        }
        let x = &x[..];
        if core && depth == Depth::Int16 {
            // CoreAudio には 32-bit float で渡す。先に 16 ビットの目盛りに乗せておく
            pack.put(x, &mut bytes);
            let v: Vec<u8> = bytes.chunks_exact(2).flat_map(|b| (i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).to_le_bytes()).collect();
            to.write(&v)
        } else {
            pack.put(x, &mut bytes);
            to.write(&bytes)
        }
    };
    let mut got = 0u64;
    for b in rx {
        got += b[0].len() as u64;
        let r = match &mut rs {
            Some(rs) => {
                made.iter_mut().for_each(Vec::clear);
                rs.push([&b[0], &b[1]], &mut made);
                put([&made[0], &made[1]], &mut to)
            }
            None => put([&b[0], &b[1]], &mut to),
        };
        if let Err(e) = r {
            broken = Some(e.to_string());
            break;
        }
    }
    // 最後まで届かなかった（中止・ほかの失敗）
    if broken.is_none() && got < job.len {
        return Err(if quit.load(Ordering::Relaxed) { String::new() } else { tr!("中止しました").into() });
    }
    if let (None, Some(rs)) = (&broken, &mut rs) {
        made.iter_mut().for_each(Vec::clear);
        rs.finish(&mut made);
        broken = put([&made[0], &made[1]], &mut to).err().map(|e| e.to_string());
    }
    if broken.is_none() {
        broken = to.finish(&wrap.tail).err().map(|e| e.to_string());
    } else {
        drop(to);
    }
    if core {
        if let Some(e) = broken {
            return Err(format!("{}: {e}", raw.display()));
        }
        let args: Vec<String> = aac_args(AacEncoder::CoreAudio, 0, 2, rate);
        let e = ca::encode_f32_file(&raw, rate, 2, &ca::Settings::from_args(&args, Some(0))?, &adts, Some(quit))?;
        let mut c = ffmpeg_cmd(job.ffmpeg);
        c.args(["-hide_banner", "-nostats", "-v", "error", "-y", "-itsoffset", &format!("-{:.9}", e.priming as f64 / rate as f64), "-f", "aac", "-i"]).arg(&adts);
        c.args(&more).args(["-c:a", "copy", "-movie_timescale", &rate.to_string()]).args(&tags).args(mux_args(o.format)).arg(&tmp);
        let out = c.output().map_err(|e| tf!("ffmpeg を起動できません: {e}"))?;
        if !out.status.success() {
            return Err(tf!("{} を作れませんでした: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()));
        }
        ca::trim_mp4_audio(&tmp, e.samples).map_err(|e| tf!("音声の長さの調整: {e}"))?;
    } else if let Some(c) = &mut undo.child {
        let status = c.wait().map_err(|e| e.to_string())?;
        undo.child = None;
        let text = errors.and_then(|e| e.join().ok()).unwrap_or_default();
        if !status.success() || broken.is_some() {
            return Err(tf!("{} を作れませんでした: {}", path.display(), if text.trim().is_empty() { broken.unwrap_or_default() } else { text.trim().to_string() }));
        }
        let other = part(path, ".tag.part");
        undo.files.push(other.clone());
        wrap.attach(o.format, &tmp, &other).map_err(|e| io(&tmp, e))?;
    } else if let Some(e) = broken {
        return Err(format!("{}: {e}", path.display()));
    }
    // 本当の名前には、全部ができてから変える
    undo.files.retain(|p| *p != tmp);
    let bytes = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    Ok(Written { path: path.to_path_buf(), bytes, clipped: pack.clipped })
}

/// エンコーダーの引数（CoreAudio と、自前で書く WAV のほか）
pub fn encode_args(o: &Output, song: u32) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    let (rate, depth) = (o.rate(song), o.depth());
    match o.format {
        Format::Wav => vec![],
        Format::Aiff => s(&["-c:a", &format!("pcm_{}be", depth.raw())]),
        Format::Flac => [s(&["-c:a", "flac", "-compression_level", "12"]), match depth { Depth::Int16 => s(&["-sample_fmt", "s16"]), _ => s(&["-sample_fmt", "s32", "-bits_per_raw_sample", "24"]) }].concat(),
        Format::Wavpack => [
            s(&["-c:a", "wavpack", "-compression_level", "2", "-sample_fmt"]),
            match depth {
                Depth::Int16 => s(&["s16p"]),
                Depth::Int24 => s(&["s32p", "-bits_per_raw_sample", "24"]),
                Depth::Int32 => s(&["s32p"]),
                _ => s(&["fltp"]),
            },
        ]
        .concat(),
        // 510 kbps は、1 パケットに入る上限（いつも同じ大きさ）。小さい方は、音に合わせて配る
        Format::Opus => [s(&["-c:a", "libopus", "-b:a", if o.small { "192k" } else { "510k" }, "-vbr", if o.small { "on" } else { "off" }, "-application", "audio", "-cutoff", "20000", "-sample_fmt"]), s(&[if depth == Depth::Int16 { "s16" } else { "flt" }])].concat(),
        Format::Aac => {
            let fdk = o.encoder == Some(Aac::Fdk);
            let mut a = aac_args(if fdk { AacEncoder::Fdk } else { AacEncoder::Ffmpeg }, 0, 2, rate);
            if !a.iter().any(|x| x == "-cutoff") {
                a.extend(s(&["-cutoff", "20000"]));
            }
            a
        }
        Format::Mp3 => s(&["-c:a", "libmp3lame", "-b:a", "320k", "-cutoff", "20000", "-sample_fmt", if depth == Depth::Int16 { "s16p" } else { "s32p" }]),
    }
}

fn mux_args(f: Format) -> Vec<String> {
    let extra: &[&str] = match f {
        Format::Aac => &["-movflags", "+faststart"],
        _ => &[],
    };
    extra.iter().copied().chain(["-f", f.muxer()]).map(String::from).collect()
}

/// ファイルの名前に使えない文字を置き換える
pub fn file_name(s: &str) -> String {
    let v: String = s.trim().chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let v = v.trim_end_matches(['.', ' ']).to_string();
    if v.is_empty() { tr!("名前のない曲").into() } else { v }
}

/// まとめて作るときの名前: `folder/base.拡張子`。同じ拡張子が並ぶものには、見分けを付ける
pub fn names(folder: &Path, base: &str, list: &[Output]) -> Vec<PathBuf> {
    let base = file_name(base);
    let mut used: Vec<String> = Vec::new();
    list.iter()
        .map(|o| {
            let twins: Vec<&Output> = list.iter().filter(|x| x.format == o.format).collect();
            let full = twins.iter().filter(|x| x.tag(false) == o.tag(false)).count() > 1;
            let stem = if twins.len() > 1 { format!("{base} ({})", o.tag(full)) } else { base.clone() };
            let mut n = format!("{stem}.{}", o.format.ext());
            let mut k = 2;
            while used.iter().any(|u| u.eq_ignore_ascii_case(&n)) {
                n = format!("{stem} {k}.{}", o.format.ext());
                k += 1;
            }
            used.push(n.clone());
            folder.join(n)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pcm::Pcm;
    use crate::planes;
    use lemonteavideo_media::ffmpeg_exe;
    use lemonteavideo_song::model::Processing;

    fn planes(p: &Pcm) -> Vec<Vec<f64>> {
        planes!(&p.data, d => d.iter().map(|c| c.iter().map(|v| *v as f64).collect()).collect())
    }

    /// 全部の形式を 1 回で作って、読み戻した音・長さ・ビットレートを確かめる
    #[test]
    fn every_format_comes_back_right() {
        let ffmpeg = ffmpeg_exe::bundled().or_else(|| option_env!("FFMPEG_DIR").map(|d| Path::new(d).join("bin").join(ffmpeg_exe::EXE))).filter(|p| p.is_file()).unwrap_or_else(ffmpeg_exe::find);
        let dir = std::env::temp_dir().join(format!("ltv-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = crate::render::tests::small();
        let song = e.song();
        let bank = Bank::new(48000, Processing::Float32, None);
        let stop = AtomicBool::new(false);
        let span = Span { from: 0, len: 96000 };
        let want = crate::render::collect(song, &bank, span, &[Target::Master, Target::Track(song.tracks[1].id.clone())], &stop).unwrap();
        let aac = aac_encoders(&ffmpeg);
        let mut list: Vec<Output> = Vec::new();
        for f in Format::ALL {
            for enc in if f == Format::Aac { aac.iter().map(|a| Some(*a)).collect() } else { vec![None] } {
                for d in f.depths(enc) {
                    list.push(Output { depth: Some(*d), encoder: enc, ..Output::new(f) });
                }
            }
        }
        list.push(Output { small: true, ..Output::new(Format::Opus) });
        list.push(Output { sample_rate: Some(96000), encoder: Some(Aac::Ffmpeg), ..Output::new(Format::Aac) });
        list.push(Output { sample_rate: Some(48000), ..Output::new(Format::Mp3) });
        list.push(Output { sample_rate: Some(44100), depth: Some(Depth::Float64), ..Output::new(Format::Wav) });
        let paths = names(&dir, "曲/の:名前", &list);
        assert!(paths.iter().collect::<std::collections::HashSet<_>>().len() == paths.len() && paths[0].file_name().unwrap().to_string_lossy().starts_with("曲_の_名前 ("));
        let mut files: Vec<File> = list.iter().zip(&paths).map(|(o, p)| File { target: Target::Master, output: o.clone(), path: p.clone() }).collect();
        // パラも一緒に
        files.push(File { target: Target::Track(song.tracks[1].id.clone()), output: Output { depth: Some(Depth::Float32), ..Output::new(Format::Wavpack) }, path: dir.join("stem.wv") });
        let job = Job { song, bank: &bank, ffmpeg: &ffmpeg, span, files, tags: vec![("title".into(), "題名".into()), ("artist".into(), "名前".into())], cover: None };
        let r = run(&job, &stop, &mut |_| {}).unwrap();
        assert!(r.loudness.lufs.unwrap() < -5.0 && r.loudness.peak < 0.0 && r.loudness.true_peak >= r.loudness.peak - 0.1, "{:?}", r.loudness);
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".part")));
        for (f, w) in job.files.iter().zip(&r.files) {
            let name = f.path.file_name().unwrap().to_string_lossy().into_owned();
            let o = &f.output;
            let info = lemonteavideo_media::probe::probe(&f.path).unwrap();
            let a = &info.audio[0];
            assert_eq!((a.sample_rate, a.channels), (o.rate(48000), 2), "{name}");
            let x = planes(&Pcm::load::<f64>(&f.path, None, 2, 48000, &stop, &mut |_| {}).unwrap());
            let want = &want[(f.target != Target::Master) as usize];
            let same = o.format.lossless() && o.rate(48000) == 48000;
            let mut worst = 0f64;
            let (mut noise, mut power) = (0f64, 0f64);
            for c in 0..2 {
                for i in 0..90000 {
                    let d = x[c].get(i).copied().unwrap_or(0.0) - want[c][i];
                    worst = worst.max(d.abs());
                    noise += d * d;
                    power += want[c][i] * want[c][i];
                }
            }
            let snr = 10.0 * (power / noise.max(1e-30)).log10();
            if same {
                let step = match o.depth() { Depth::Int16 => 1.6 / 32768.0, Depth::Int24 => 1.6 / 8388608.0, Depth::Int32 => 1e-9, _ => 0.0 };
                assert!(worst <= step, "{name}: {worst:e}");
                assert!(x[0].len() <= 96000);
            } else {
                // 位置が合っていなければ、とても小さくなる
                assert!(snr > if o.format == Format::Wav { 30.0 } else { 14.0 }, "{name}: {snr:.1} dB");
            }
            // ビットレート（2 秒）
            if let Some(k) = o.kbps(48000) {
                let got = w.bytes as f64 * 8.0 / 2.0 / 1000.0;
                assert!((got / k as f64 - 1.0).abs() < 0.12 || o.small || o.format == Format::Aac, "{name}: {got:.0} kbps");
                println!("{name}: {got:.0} kbps, SNR {snr:.1} dB");
            }
        }
        // 中止したら、何も残らない
        let two = dir.join("x");
        std::fs::create_dir_all(&two).unwrap();
        let files = vec![File { target: Target::Master, output: Output::new(Format::Flac), path: two.join("a.flac") }, File { target: Target::Master, output: Output { encoder: Some(aac[0]), ..Output::new(Format::Aac) }, path: two.join("a.m4a") }];
        let r = run(&Job { files, ..job }, &stop, &mut |p| if p > 0.3 { stop.store(true, Ordering::Relaxed) });
        assert_eq!(r, Err(tr!("中止しました").into()));
        assert_eq!(std::fs::read_dir(&two).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// クリップごとの書き出し: 名前・長さ・位置が合い、エフェクトを掛けなければ、もとの音と 1 ビットも変わらない（両端の短いフェードのほか）
    #[test]
    fn each_clip_becomes_its_own_file() {
        use crate::clips::{Meter, Want, study};
        use lemonteavideo_song::model::{Fx, Insert, Media};
        use lemonteavideo_song::{Editor, Op, place};
        let ffmpeg = ffmpeg_exe::bundled().or_else(|| option_env!("FFMPEG_DIR").map(|d| Path::new(d).join("bin").join(ffmpeg_exe::EXE))).filter(|p| p.is_file()).unwrap_or_else(ffmpeg_exe::find);
        let dir = std::env::temp_dir().join(format!("ltv-each-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let go = AtomicBool::new(false);
        // 24-bit・モノラル・48 kHz の、大きさの違う 3 つの「声」。2 つ目は、前の無音が足りない
        let shapes: [&[(f64, f64)]; 3] = [&[(0.9, 0.0004), (1.2, 0.3), (0.8, 0.0004)], &[(0.1, 0.0004), (0.9, 0.05), (0.9, 0.0004)], &[(0.5, 0.0004), (2.0, 0.15), (0.6, 0.0004)]];
        let mut list = Vec::new();
        for (i, s) in shapes.iter().enumerate() {
            let p = dir.join("in").join(format!("EMOTION100_{:03}.wav", i + 1));
            let mut w = WavFile::create(&p, 48000, 1, 24, false).unwrap();
            let x = crate::clips::tests::sound(s, 48000);
            w.write(&x.iter().flat_map(|v| ((*v as f64 * 8388608.0).round() as i32).to_le_bytes()[..3].to_vec()).collect::<Vec<_>>()).unwrap();
            w.finish_with(&[]).unwrap();
            let cut = study(&p, 1, 48000, Want { around: Some([0.3, 0.3]), lufs: None }, &go).unwrap();
            assert!(!cut.silent && !cut.limited);
            list.push((place::Sound { name: format!("EMOTION100_{:03}", i + 1), media: Media { path: p.to_string_lossy().into_owned(), secs: x.len() as f64 / 48000.0, rate: 48000, channels: 1, ..Default::default() } }, cut.cut));
        }
        let cuts: Vec<_> = list.iter().map(|l| l.1).collect();
        let mut e = Editor::new(Song::default());
        // 前に別のトラックがあっても、混ざらない
        let (ops, track) = place::row(e.song(), "文", list, 0, 0.5).unwrap();
        e.apply_all(ops).unwrap();
        let bank = Bank::new(48000, Processing::Float32, None);
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let read = |p: &Path, ch: u32| planes(&Pcm::load::<f64>(p, None, ch, 48000, &go, &mut |_| {}).unwrap());
        for (format, depth) in [(Format::Wav, Depth::Int24), (Format::Flac, Depth::Int24)] {
            let job = Each { song: e.song(), bank: &bank, ffmpeg: &ffmpeg, track: track.clone(), output: Output { depth: Some(depth), bare: true, mono: true, dither: Some(false), ..Output::new(format) }, folder: out.clone(), lufs: None };
            let r = each(&job, &go, &mut |_| {}).unwrap();
            assert_eq!(r.files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), (1..4).map(|i| format!("EMOTION100_{i:03}.{}", format.ext())).collect::<Vec<_>>());
            for (i, (f, c)) in r.files.iter().zip(&cuts).enumerate() {
                let info = lemonteavideo_media::probe::probe(&f.path).unwrap();
                assert_eq!((info.audio[0].channels, info.audio[0].sample_rate), (1, 48000));
                let (x, src) = (read(&f.path, 1), read(&dir.join("in").join(format!("EMOTION100_{:03}.wav", i + 1)), 1));
                let n = |s: f64| (s * 48000.0).round() as usize;
                let (pad, from, len) = (n(c.pad[0]), n(c.from), n(c.secs));
                assert!(x[0].len().abs_diff(pad + len + n(c.pad[1])) <= 1, "{} {pad} {len}", x[0].len());
                assert!(x[0].iter().take(pad).chain(x[0].iter().skip(pad + len + 1)).all(|v| *v == 0.0));
                // 曲の中の位置は拍の細かさで決まるので、1 サンプルまではずれる（クリップの中では、ずっと同じだけ）
                assert!((from.max(1) - 1..from + 2).any(|from| (250..len - 250).all(|k| x[0][pad + k] == src[0][from + k])), "{i}");
                // 声の前後は、どれも 0.3 秒
                let h = crate::clips::tests::listen(&x[0].iter().map(|v| *v as f32).collect::<Vec<f32>>(), 48000);
                let (a, b) = h.voice.unwrap();
                assert!((a - 0.3).abs() < 0.021 && (x[0].len() as f64 / 48000.0 - b - 0.3).abs() < 0.021, "{i}: {a} {b}");
            }
        }
        // 長いクリップに、短いものがいくつも重なっていても、最後まで進む（一度に開いておくファイルの数より多くても）
        let m = e.song().media[2].id.clone();
        let part = |name: String, at: i64, secs: f64| lemonteavideo_song::Clip { name, ..lemonteavideo_song::Clip::audio(at, lemonteavideo_song::AudioClip::new(&m, 0.0, secs)) };
        let clips = (0..24).map(|i| part(format!("短い {i}"), 1000 + i * 100, 0.2)).chain([part("長い".into(), 0, 3.0)]).map(std::sync::Arc::new).collect();
        let o = e.apply(Op::AddTrack { track: lemonteavideo_song::Track { kind: lemonteavideo_song::model::TrackKind::Audio, clips, ..Default::default() }, index: None }).unwrap();
        let many = dir.join("many");
        std::fs::create_dir_all(&many).unwrap();
        for lufs in [None, Some(-23.0)] {
            let r = each(&Each { song: e.song(), bank: &bank, ffmpeg: &ffmpeg, track: o.created[0].clone(), output: Output { mono: true, bare: true, ..Output::new(Format::Flac) }, folder: many.clone(), lufs }, &go, &mut |_| {}).unwrap();
            assert_eq!((r.files.len(), std::fs::read_dir(&many).unwrap().count()), (25, 25));
        }
        e.undo();
        // 遅れのあるエフェクトを掛けて、音量もそろえる: 位置はずれず、どれも同じ大きさになる
        e.apply(Op::SetInserts { track: track.clone(), inserts: vec![Insert { id: 0, on: true, ara: false, fx: Fx::Builtin { kind: "limiter".into(), values: [("ceiling".to_string(), -12.0)].into() } }] }).unwrap();
        let job = Each { song: e.song(), bank: &bank, ffmpeg: &ffmpeg, track: track.clone(), output: Output { depth: Some(Depth::Float32), bare: true, ..Output::new(Format::Wav) }, folder: out.clone(), lufs: Some(-23.0) };
        let mut seen = Vec::new();
        let r = each(&job, &go, &mut |p| seen.push(p)).unwrap();
        assert!(seen.windows(2).all(|w| w[0] <= w[1]) && seen.last() == Some(&1.0) && r.limited == 0);
        for (i, f) in r.files.iter().enumerate() {
            let x = read(&f.path, 2);
            assert!(x.len() == 2 && x[0] == x[1]);
            let mut m = Meter::new(2, 48000);
            m.feed(&[&x[0], &x[1]]);
            assert!(m.gain(-23.0).0.abs() < 0.06, "{i}: {:?}", m.gain(-23.0));
            let a = x[0].iter().position(|v| v.abs() > 0.02).unwrap() as f64 / 48000.0;
            assert!((a - 0.3).abs() < 0.021, "{i}: {a}");
        }
        // 素材のフォルダには書けない。中止したら、前のファイルはそのまま
        let same = Each { folder: dir.join("in"), ..job };
        assert!(each(&same, &go, &mut |_| {}).unwrap_err().contains("EMOTION100_001"));
        let before: Vec<_> = r.files.iter().map(|f| std::fs::read(&f.path).unwrap()).collect();
        let job = Each { folder: out.clone(), lufs: None, ..same };
        assert_eq!(each(&job, &go, &mut |p| if p > 0.5 { go.store(true, Ordering::Relaxed) }), Err(tr!("中止しました").into()));
        assert!(r.files.iter().zip(&before).all(|(f, b)| std::fs::read(&f.path).unwrap() == *b));
        assert!(std::fs::read_dir(&out).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".part")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// フォルダの音声を全部並べて、クリップごとに書き出す速さを測る:
    /// `LTV_EACH_IN`（素材のフォルダ）・`LTV_EACH_OUT`（空のフォルダ）を渡して `cargo test -p lemonteavideo-sound a_whole_folder -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_whole_folder() {
        use crate::clips::{Want, study};
        use lemonteavideo_song::model::{Fx, Insert, Media};
        use lemonteavideo_song::{Editor, Op, place};
        use rayon::prelude::*;
        let (Some(from), Some(out)) = (std::env::var_os("LTV_EACH_IN"), std::env::var_os("LTV_EACH_OUT")) else { return };
        let ffmpeg = ffmpeg_exe::bundled().or_else(|| option_env!("FFMPEG_DIR").map(|d| Path::new(d).join("bin").join(ffmpeg_exe::EXE))).filter(|p| p.is_file()).unwrap_or_else(ffmpeg_exe::find);
        let mut files: Vec<PathBuf> = std::fs::read_dir(from).unwrap().flatten().map(|e| e.path()).collect();
        files.sort_by(|a, b| place::natural(&a.to_string_lossy(), &b.to_string_lossy()));
        let go = AtomicBool::new(false);
        let t = std::time::Instant::now();
        let want = Want { around: Some([0.3, 0.3]), lufs: Some(-23.0) };
        let list: Vec<_> = files.par_iter().map(|p| {
            let i = lemonteavideo_media::probe::probe(p).unwrap();
            let s = study(p, i.audio[0].channels, i.audio[0].sample_rate, want, &go).unwrap();
            (place::Sound { name: p.file_stem().unwrap().to_string_lossy().into(), media: Media { path: p.to_string_lossy().into(), secs: i.duration.as_f64(), rate: i.audio[0].sample_rate, channels: i.audio[0].channels, ..Default::default() } }, s.cut)
        }).collect();
        println!("調べる: {} 個 {:.2} 秒", list.len(), t.elapsed().as_secs_f64());
        let mut e = Editor::new(Song::default());
        let (mut ops, track) = place::row(e.song(), "文", list, 0, 0.5).unwrap();
        ops.push(Op::SetInserts { track: track.clone(), inserts: ["eq", "compressor", "limiter"].map(|k| Insert { id: 0, on: true, ara: false, fx: Fx::Builtin { kind: k.into(), values: Default::default() } }).to_vec() });
        e.apply_all(ops).unwrap();
        for (format, lufs) in [(Format::Wav, None), (Format::Wav, Some(-23.0)), (Format::Flac, None)] {
            let bank = Bank::new(48000, Processing::Float32, None);
            let t = std::time::Instant::now();
            let r = each(&Each { song: e.song(), bank: &bank, ffmpeg: &ffmpeg, track: track.clone(), output: Output { depth: Some(Depth::Int24), bare: true, mono: true, ..Output::new(format) }, folder: out.clone().into(), lufs }, &go, &mut |_| {}).unwrap();
            println!("書き出す: {} 個 {format:?} 音量 {lufs:?} {:.2} 秒、{:.1} MB、上げきれない {} 個", r.files.len(), t.elapsed().as_secs_f64(), r.files.iter().map(|f| f.bytes).sum::<u64>() as f64 / 1048576.0, r.limited);
        }
    }

    /// 1 つでも置き換えられなければ、前のファイルは全部そのまま残る。素材のファイルには書かない
    #[cfg(windows)]
    #[test]
    fn old_files_survive_a_failure() {
        use std::os::windows::fs::OpenOptionsExt;
        let ffmpeg = ffmpeg_exe::bundled().or_else(|| option_env!("FFMPEG_DIR").map(|d| Path::new(d).join("bin").join(ffmpeg_exe::EXE))).filter(|p| p.is_file()).unwrap_or_else(ffmpeg_exe::find);
        let dir = std::env::temp_dir().join(format!("ltv-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let e = crate::render::tests::small();
        let bank = Bank::new(48000, Processing::Float32, None);
        let go = AtomicBool::new(false);
        let (a, b) = (dir.join("a.wav"), dir.join("a.flac"));
        let files = vec![File { target: Target::Master, output: Output::new(Format::Wav), path: a.clone() }, File { target: Target::Master, output: Output::new(Format::Flac), path: b.clone() }];
        let job = |song| Job { song, bank: &bank, ffmpeg: &ffmpeg, span: Span { from: 0, len: 24000 }, files: files.clone(), tags: vec![], cover: None };
        for f in [&a, &b] {
            std::fs::write(f, "前のもの").unwrap();
        }
        // ほかのソフトが開いている間（読むことだけを許す開き方）
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&b).unwrap();
        assert!(run(&job(e.song()), &go, &mut |_| {}).is_err());
        drop(held);
        let list = || { let mut v: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect(); v.sort(); v };
        assert_eq!((std::fs::read_to_string(&a).unwrap(), std::fs::read_to_string(&b).unwrap(), list()), ("前のもの".into(), "前のもの".into(), vec!["a.flac".to_string(), "a.wav".into()]));
        run(&job(e.song()), &go, &mut |_| {}).unwrap();
        assert!(std::fs::metadata(&a).unwrap().len() > 1000 && list().len() == 2);
        // 素材と同じファイル
        let mut song = (**e.song()).clone();
        song.media.push(Arc::new(lemonteavideo_song::Media { id: "m9".into(), path: a.to_string_lossy().to_uppercase(), ..Default::default() }));
        let before = std::fs::read(&a).unwrap();
        assert!(run(&job(&Arc::new(song)), &go, &mut |_| {}).unwrap_err().contains("a.wav"));
        assert!(std::fs::read(&a).unwrap() == before);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 「エフェクトなし」のパラでも、クリップをまるごと編集するプラグイン（ARA2）は残す
    #[test]
    fn dry_stems_keep_the_edits_of_clips() {
        use lemonteavideo_song::model::{Fx, Insert, TrackKind};
        let plug = |id: u32, ara: bool| Insert { id, on: true, ara, fx: Fx::Plugin(Arc::new(lemonteavideo_core::PluginEffect::new("vst3:0", "p"))) };
        let mut s = Song::default();
        let mut t = lemonteavideo_song::Track { id: "t1".into(), kind: TrackKind::Audio, ..Default::default() };
        t.channel.inserts = vec![plug(1, true), plug(2, false)];
        s.tracks.push(Arc::new(t));
        let n = |dry: bool| for_stems(&s, &["t1".into()], dry).tracks[0].channel.inserts.iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!((n(false), n(true)), (vec![1, 2], vec![1]));
    }

    #[test]
    fn the_fixed_rules() {
        let args = |o: &Output, song: u32| encode_args(o, song).join(" ");
        let aac = |e: Aac, r: u32| Output { encoder: Some(e), sample_rate: Some(r), ..Output::new(Format::Aac) };
        assert_eq!([(48000, 576), (44100, 512), (96000, 1152)].map(|(r, _)| (r, fdk_kbps(r, 2))), [(48000, 576), (44100, 512), (96000, 1152)]);
        assert_eq!(args(&aac(Aac::Fdk, 48000), 48000), "-c:a:0 libfdk_aac -b:a:0 576k -cutoff 20000");
        assert_eq!(args(&aac(Aac::Ffmpeg, 48000), 48000), "-c:a:0 aac -b:a:0 320k -aac_coder twoloop -cutoff 20000");
        assert!(args(&Output::new(Format::Opus), 96000).starts_with("-c:a libopus -b:a 510k -vbr off"));
        assert!(args(&Output { small: true, ..Output::new(Format::Opus) }, 96000).contains("-b:a 192k"));
        for f in [Format::Opus, Format::Aac, Format::Mp3] {
            assert!(args(&Output { encoder: Some(Aac::Ffmpeg), ..Output::new(f) }, 48000).contains("-cutoff 20000"));
        }
        // はじめの値: Opus は 48 kHz だけ、AAC は 48 kHz（44.1 kHz の曲はそのまま）・16 ビット、MP3 は 44.1 kHz・16 ビット
        let usual = |f: Format, song: u32| (Output::new(f).rate(song), Output::new(f).depth());
        assert_eq!([usual(Format::Opus, 96000), usual(Format::Aac, 96000), usual(Format::Aac, 44100), usual(Format::Mp3, 96000), usual(Format::Flac, 96000)], [(48000, Depth::Float32), (48000, Depth::Int16), (44100, Depth::Int16), (44100, Depth::Int16), (96000, Depth::Int24)]);
        assert_eq!(Output { sample_rate: Some(96000), ..Output::new(Format::Opus) }.rate(96000), 48000);
        assert_eq!(aac(Aac::Fdk, 48000).depth(), Depth::Int16);
        assert_eq!(Output { depth: Some(Depth::Float32), ..aac(Aac::Fdk, 48000) }.depth(), Depth::Int16);
    }
}

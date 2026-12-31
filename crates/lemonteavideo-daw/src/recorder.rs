//! 録音: 入力から受け取った音を、そのままのビットでファイル（WAV・AIFF・WavPack・FLAC）に書く。
//!
//! 機器のスレッドは受け取るだけにして、書くのは別のスレッド（ディスクが少し待たせても、音は抜けない）。

use lemonteavideo_media::sound_file::{Kind, Shape, SoundFile};
use lemonteavideo_playback::input::{Format, Info, Input, Packet, Want};
use lemonteavideo_playback::speaker::{self, Clock, Sound, Speaker};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 入力の大きさ（チャンネルごと）
#[derive(Default)]
pub struct Meter {
    /// 前に読んでからの、いちばん大きい所（f32 のビット列）
    peaks: Vec<AtomicU32>,
    /// いちばん上の値まで振り切れたサンプルの数
    clips: AtomicU64,
}

impl Meter {
    fn new(channels: u16) -> Meter {
        Meter { peaks: (0..channels).map(|_| AtomicU32::new(0)).collect(), clips: AtomicU64::new(0) }
    }

    /// `count` は、振り切れた数も数えるか（録り始める前の分は数えない）
    fn feed(&self, f: Format, data: &[u8], count: bool) {
        let mut top = [0f32; 32];
        let n = (f.channels as usize).min(top.len());
        let mut clips = 0;
        for frame in data.chunks_exact(f.block()) {
            for (t, s) in top[..n].iter_mut().zip(frame.chunks_exact(f.bits as usize / 8)) {
                let v = value(f, s).abs();
                clips += (v >= full(f)) as u64;
                *t = t.max(v);
            }
        }
        for (p, t) in self.peaks.iter().zip(top) {
            p.fetch_max(t.to_bits(), Ordering::Relaxed);
        }
        if clips > 0 && count {
            self.clips.fetch_add(clips, Ordering::Relaxed);
        }
    }

    /// 前に読んでからの、いちばん大きい所（1 が 0 dB）
    pub fn take(&self) -> Vec<f32> {
        self.peaks.iter().map(|p| f32::from_bits(p.swap(0, Ordering::Relaxed))).collect()
    }

    pub fn clips(&self) -> u64 {
        self.clips.load(Ordering::Relaxed)
    }
}

/// 1 サンプルを -1〜1 に
pub fn value(f: Format, s: &[u8]) -> f32 {
    match (f.bits, f.float) {
        (32, true) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        (32, _) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2147483648.0,
        (24, _) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8388608.0,
        _ => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
    }
}

/// 振り切れたとみなす値（整数は、正の側のいちばん上）
fn full(f: Format) -> f32 {
    if f.float { 1.0 } else { 1.0 - 1.0 / (1u64 << (f.bits.min(24) - 1)) as f32 }
}

/// 1 つのチャンネルだけを抜き出す
fn pick(f: Format, channel: u16, data: &[u8], out: &mut Vec<u8>) {
    let w = f.bits as usize / 8;
    out.clear();
    for frame in data.chunks_exact(f.block()) {
        out.extend_from_slice(&frame[channel as usize * w..][..w]);
    }
}

/// 音の大きさだけを見る（録音を始める前の画面に）。ほかのアプリの邪魔をしないように、いつも共有モード
pub struct Watch {
    input: Input,
    pub meter: Arc<Meter>,
}

impl Watch {
    pub fn open(device: &str) -> Result<Watch, String> {
        let slot: Arc<Mutex<Option<(Format, Arc<Meter>)>>> = Default::default();
        let s = slot.clone();
        let input = Input::open(device, Want::Shared, Box::new(move |p| {
            if let Ok(g) = s.try_lock()
                && let Some((f, m)) = &*g
            {
                m.feed(*f, p.data, true);
            }
        }))?;
        let f = input.info.format;
        let meter = Arc::new(Meter::new(f.channels));
        *slot.lock().unwrap() = Some((f, meter.clone()));
        Ok(Watch { input, meter })
    }

    pub fn lost(&self) -> bool {
        self.input.lost()
    }
}

/// ファイルの頭にそろえる所が、いつ鳴ったかを答えるもの
pub trait Timer: Send {
    /// 鳴った時刻（100 ナノ秒。入力の `Packet::at` と同じ時計）。分かるまで None
    fn zero(&self) -> Option<i64>;
    /// 今の見方での `zero`（途切れて遅れた分は除く）。はじめのものとの差は、出力の機器の時計のずれ
    fn late(&self) -> Option<i64>;
}

impl Timer for Clock {
    fn zero(&self) -> Option<i64> {
        Clock::zero(self)
    }

    fn late(&self) -> Option<i64> {
        Clock::steady(self)
    }
}

/// 決めた時刻（伴奏がなくて、開始までの秒数を数えるとき）
struct At(i64);

impl Timer for At {
    fn zero(&self) -> Option<i64> {
        Some(self.0)
    }

    fn late(&self) -> Option<i64> {
        Some(self.0)
    }
}

/// 録音と一緒に流す伴奏
pub struct With {
    /// 出力の機器のサンプリングレートにしたもの
    pub sound: Sound,
    /// 出力の機器（空なら Windows の既定）
    pub output: String,
    pub volume: f32,
    /// 録り始める所（伴奏の秒）。0 より後なら、少し前から流し始める。ファイルの頭は、いつも伴奏の頭
    pub from: f64,
    /// 機器の時計に出てこない遅れ（秒。伴奏が鳴ってから、歌がファイルに届くまでの分。`measure` で測る）
    pub delay: f64,
}

/// 途中から録るときに、手前から流す長さ（秒）
pub const BEFORE: f64 = 3.0;

/// 伴奏と一緒に録ったときの、そろい具合
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    /// 終わりの所の、歌と伴奏のずれ（秒。入力と出力の機器の時計の速さの違い。正なら、歌が遅れる）
    pub drift: f64,
    /// 伴奏が途切れた回数
    pub breaks: u64,
    /// 伴奏の時刻が分からず、頭をそろえられなかった
    pub lost: bool,
}

/// 録り終えたファイル
#[derive(Clone, Debug)]
pub struct Done {
    pub path: PathBuf,
    /// ファイルの形式
    pub format: Format,
    /// 32-bit で届いた音の、中身が 24-bit だった
    pub narrow: bool,
    pub frames: u64,
    /// 音が抜けた回数
    pub gaps: u64,
    pub clips: u64,
    /// 伴奏と一緒に録ったとき
    pub fit: Option<Fit>,
    /// 途中で止まった理由
    pub error: Option<String>,
}

impl Done {
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / self.format.rate as f64
    }
}

/// 録音中
pub struct Recorder {
    input: Option<Input>,
    speaker: Option<Speaker>,
    writer: Option<std::thread::JoinHandle<Written>>,
    frames: Arc<AtomicU64>,
    /// 音のビット深度（自動では、中身を見て 24-bit にすることがある）
    bits: Arc<AtomicU32>,
    pub meter: Arc<Meter>,
    pub info: Info,
    kind: Kind,
    /// 書く音の形式（1 つのチャンネルだけを録るときは、1 チャンネル）
    format: Format,
    pub path: PathBuf,
    /// 開始までの秒数（0 なら、すぐに始める）
    count: f64,
    /// 始まる所: 伴奏があれば伴奏の秒、なければ時刻（100 ナノ秒）
    begin: f64,
}

/// 書いたファイルとそれぞれのフレーム数、書けなくなったわけ、伴奏とのそろい具合
type Written = (Vec<(PathBuf, u64)>, Option<String>, Option<Fit>);

/// 受け取った音（データ, はじめのフレームの時刻, 前と続いていない）
type Piece = (Vec<u8>, i64, bool);

fn piece(p: &Packet, f: Format) -> Piece {
    // 時刻を答えない機器では、受け取った時刻から、長さの分を引く
    let at = if p.at > 0 { p.at as i64 } else { speaker::now() - (p.data.len() / f.block()) as i64 * 10_000_000 / f.rate as i64 };
    (p.data.to_vec(), at, p.gap)
}

fn shape(f: Format) -> Shape {
    Shape { rate: f.rate, channels: f.channels, bits: f.bits, float: f.float }
}

/// `f` の音を録ったファイルの形式（FLAC は 24-bit まで）
pub fn file_format(kind: Kind, f: Format) -> Format {
    let (bits, float) = kind.depth(f.bits, f.float);
    Format { bits, float, ..f }
}

impl Recorder {
    /// `path` に録り始める。`only` は、そのチャンネルだけを 1 チャンネルのファイルにする。`with` があれば、伴奏を流しながら録って、
    /// ファイルの頭を伴奏の頭にそろえる（伴奏の終わりで、自動で終わる）。`count` は、始めるまでに数える秒数。機器は先に開いておいて、
    /// 数え終わった所をファイルの頭にする（伴奏があれば、数え終わってから流す）
    pub fn start(device: &str, want: Want, only: Option<u16>, kind: Kind, path: &Path, with: Option<With>, count: f64) -> Result<Recorder, String> {
        // 伴奏がなければ、呼ばれた時（ボタンを押した時）から数える
        let at = speaker::now() + (count * 1e7).round() as i64;
        let mut begin = at as f64;
        let mut r = Recorder::open(device, want, only, kind, path, |format| {
            let Some(w) = with else {
                return Ok((None, (count > 0.0).then(|| Guide { plain: true, ..Guide::new(Box::new(At(at)), 0.0, u64::MAX / 2) })));
            };
            let from = if w.from > 0.0 { w.from - BEFORE } else { 0.0 }.max(0.0) - 0.4;
            begin = from.max(0.0);
            let len = (w.sound.len() as f64 / w.sound.rate as f64 * format.rate as f64).round() as u64;
            let frame = |t: f64| (t * w.sound.rate as f64).round() as i64;
            let t = Instant::now();
            let s = Speaker::start_after(&w.output, w.sound.clone(), frame(from - count), frame(from), w.volume)?;
            // 入力は、出力を開いている間も届いている（ASIO のドライバーには、開くのに何秒もかかるものがある）
            let g = Guide { patience: 3.0 + t.elapsed().as_secs_f64() + s.settles(), quiet: (begin * format.rate as f64).round() as u64, ..Guide::new(Box::new(s.clock()), w.delay, len) };
            Ok((Some(s), Some(g)))
        })?;
        (r.count, r.begin) = (count, begin);
        Ok(r)
    }

    /// 始まるまでの残り（秒）。数えていないか、もう始まっていれば None
    pub fn left(&self) -> Option<f64> {
        let left = match &self.speaker {
            // 伴奏の位置が分かるまで（0.3 秒ほど）は、決めた秒数のまま
            Some(s) => s.secs().map_or(self.count, |t| self.begin - t),
            None => (self.begin - speaker::now() as f64) / 1e7,
        };
        (self.count > 0.0 && left > 0.0).then(|| left.min(self.count))
    }

    /// 曲を流しながら録る。`timer` が答える時刻が、ファイルの頭になる（止めるまで続く）。`delay` は機器の遅れ（秒）、`wait` は、その時刻まで待つ長さ（秒）
    #[allow(clippy::too_many_arguments)]
    pub fn start_song(device: &str, want: Want, only: Option<u16>, kind: Kind, path: &Path, timer: Box<dyn Timer>, delay: f64, wait: f64) -> Result<Recorder, String> {
        Recorder::open(device, want, only, kind, path, |_| Ok((None, Some(Guide { patience: wait, ..Guide::new(timer, delay, u64::MAX / 2) }))))
    }

    fn open(device: &str, want: Want, only: Option<u16>, kind: Kind, path: &Path, along: impl FnOnce(Format) -> Result<(Option<Speaker>, Option<Guide>), String>) -> Result<Recorder, String> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| tf!("{} を作れません: {e}", d.display()))?;
        }
        let (tx, rx) = channel();
        let slot: Arc<std::sync::OnceLock<Format>> = Arc::default();
        let of = slot.clone();
        // 形式が分かる前に届いた分（開いた直後のわずかな間）は使わない
        let input = Input::open(device, want, Box::new(move |p| if let Some(f) = of.get() { _ = tx.send(piece(&p, *f)) }))?;
        let info = input.info.clone();
        let _ = slot.set(info.format);
        let only = only.filter(|c| *c < info.format.channels);
        let format = Format { channels: if only.is_some() { 1 } else { info.format.channels }, ..info.format };
        let (kind, path) = &place(kind, path, format);
        let (kind, path) = (*kind, path.as_path());
        let file = SoundFile::create(kind, path, shape(format)).map_err(|e| tf!("{} に書けません: {e}", path.display()))?;
        let (frames, bits, meter) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU32::new(format.bits as u32)), Arc::new(Meter::new(info.format.channels)));
        // 入力が動き始めてから、伴奏を流す
        let (speaker, guide) = match along(format) {
            Ok(x) => x,
            Err(e) => {
                // 書いているものを閉じてから消す（圧縮する形式は、閉じるまで消せない）
                let _ = file.discard();
                return Err(e);
            }
        };
        let w = Writer { file: Some(file), guide, kind, path: path.to_path_buf(), rx, held: Default::default(), input: info.format, format, only, look: matches!(want, Want::Auto | Want::Top) && format.bits == 32 && !format.float, meter: meter.clone(), frames: frames.clone(), bits: bits.clone() };
        let writer = std::thread::Builder::new().name("recorder".into()).spawn(move || w.write());
        Ok(Recorder { input: Some(input), speaker, writer: Some(writer.map_err(|e| e.to_string())?), frames, bits, meter, info, kind, format, path: path.to_path_buf(), count: 0.0, begin: 0.0 })
    }

    /// ファイルの形式
    pub fn format(&self) -> Format {
        file_format(self.kind, Format { bits: self.bits.load(Ordering::Relaxed) as u16, ..self.format })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// 書いたフレーム数
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.format.rate as f64
    }

    pub fn gaps(&self) -> u64 {
        self.input.as_ref().map_or(0, |i| i.gaps())
    }

    /// 続けられなくなった（機器が外された・書けなくなった）か、伴奏の終わりまで録った
    pub fn over(&self) -> bool {
        self.input.as_ref().is_some_and(|i| i.lost()) || self.speaker.as_ref().is_some_and(|s| s.lost()) || self.writer.as_ref().is_some_and(|w| w.is_finished())
    }

    /// 流している伴奏
    pub fn speaker(&self) -> Option<&Speaker> {
        self.speaker.as_ref()
    }

    /// 止めて、ファイルを閉じる（長い AIFF は、いくつかに分かれる）
    pub fn stop(mut self) -> Vec<Done> {
        self.close()
    }

    fn close(&mut self) -> Vec<Done> {
        let (gaps, lost) = (self.gaps(), self.input.as_ref().is_some_and(|i| i.lost()));
        if let Some(s) = &self.speaker {
            s.set_volume(0.0);
        }
        // 機器を止めると送り手がいなくなり、書くスレッドは、残りを書いてからファイルを閉じる
        self.input = None;
        let (files, error, fit) = match self.writer.take().map(|w| w.join()) {
            Some(Ok(r)) => r,
            _ => (vec![(self.path.clone(), self.frames())], Some(tr!("音声のスレッドが止まりました").into()), None),
        };
        let quiet = self.speaker.as_ref().is_some_and(|s| s.lost());
        let breaks = self.speaker.take().map_or(0, |s| s.breaks());
        let fit = fit.map(|f| Fit { breaks, ..f });
        let error = error.or_else(|| lost.then(|| tr!("入力デバイスが使えなくなったため、そこまでで止めました").into())).or_else(|| quiet.then(|| tr!("伴奏の出力先が使えなくなったため、そこまでで止めました").into()));
        let narrow = self.format.bits == 32 && self.bits.load(Ordering::Relaxed) == 24;
        let one = |(i, (path, frames)): (usize, (PathBuf, u64))| {
            // 抜けなどの知らせは、はじめのファイルにだけ
            let (gaps, clips, fit, error) = if i == 0 { (gaps, self.meter.clips(), fit, error.clone()) } else { (0, 0, None, None) };
            Done { path, format: self.format(), narrow, frames, gaps, clips, fit, error }
        };
        files.into_iter().enumerate().map(one).collect()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.writer.is_some() {
            self.close();
        }
    }
}

/// 録り始めのボタンを押す前と、止めるボタンを押したあとの、ファイルに残しておく長さ（秒）。押すのと同時に読み始めても、頭が切れない
pub const MARGIN: f64 = 0.2;

/// 音の大きさの並び: (フレーム数, その間のいちばん大きい所)
pub type Levels = Vec<(u32, f32)>;

/// 続けて録っている 1 本へ、音を渡すところ
struct Lane {
    id: u64,
    tx: Sender<Piece>,
    /// 止めるボタンを押したあと、あと何フレーム渡すか
    left: Option<usize>,
    levels: Arc<Mutex<Levels>>,
    gaps: Arc<AtomicU64>,
}

/// 開いたままの入力から、録っているものへ音を分ける
#[derive(Default)]
struct Lanes {
    /// 少し前の音（押す前の分に使う）と、そのフレーム数
    before: std::collections::VecDeque<(Piece, u32, f32)>,
    held: usize,
    list: Vec<Lane>,
}

impl Lanes {
    /// 届いた音（`n` フレーム、いちばん大きい所が `top`）を渡す。`keep` は、覚えておく長さ（フレーム）
    fn push(&mut self, p: Piece, n: u32, top: f32, keep: usize) {
        self.list.retain_mut(|l| {
            if l.tx.send(p.clone()).is_err() {
                return false;
            }
            l.gaps.fetch_add(p.2 as u64, Ordering::Relaxed);
            l.levels.lock().unwrap().push((n, top));
            l.left.as_mut().is_none_or(|k| {
                *k = k.saturating_sub(n as usize);
                *k > 0
            })
        });
        self.held += n as usize;
        self.before.push_back((p, n, top));
        while self.before.front().is_some_and(|f| self.held - f.1 as usize >= keep) {
            self.held -= self.before.pop_front().unwrap().1 as usize;
        }
    }
}

/// 続けて何本も録る（文章を順に読む収録）。機器は開いたままにして、ファイルだけを替えるので、押してから待つことがない
pub struct Session {
    input: Option<Input>,
    lanes: Arc<Mutex<Lanes>>,
    pub meter: Arc<Meter>,
    pub info: Info,
    kind: Kind,
    /// 書く音の形式（1 つのチャンネルだけを録るときは、1 チャンネル）
    format: Format,
    only: Option<u16>,
    look: bool,
    next: u64,
}

/// `only` のチャンネル（なければ全部）の、いちばん大きい所
fn loudest(f: Format, only: Option<u16>, data: &[u8]) -> f32 {
    let w = f.bits as usize / 8;
    match only {
        Some(c) => data.chunks_exact(f.block()).fold(0.0, |m, x| m.max(value(f, &x[c as usize * w..][..w]).abs())),
        None => data.chunks_exact(w).fold(0.0, |m, s| m.max(value(f, s).abs())),
    }
}

impl Session {
    pub fn open(device: &str, want: Want, only: Option<u16>, kind: Kind) -> Result<Session, String> {
        let lanes: Arc<Mutex<Lanes>> = Arc::default();
        let slot: Arc<std::sync::OnceLock<(Format, Option<u16>, Arc<Meter>)>> = Arc::default();
        let (of, to) = (slot.clone(), lanes.clone());
        let input = Input::open(device, want, Box::new(move |p| {
            let Some((f, only, meter)) = of.get() else { return };
            meter.feed(*f, p.data, true);
            let n = (p.data.len() / f.block()) as u32;
            to.lock().unwrap().push(piece(&p, *f), n, loudest(*f, *only, p.data), (MARGIN * f.rate as f64) as usize);
        }))?;
        let info = input.info.clone();
        let only = only.filter(|c| *c < info.format.channels);
        let meter = Arc::new(Meter::new(info.format.channels));
        let _ = slot.set((info.format, only, meter.clone()));
        Ok(Session { input: Some(input), lanes, meter, only, kind: kind.fit(info.format.float), format: Format { channels: if only.is_some() { 1 } else { info.format.channels }, ..info.format }, look: matches!(want, Want::Auto | Want::Top) && info.format.bits == 32 && !info.format.float, next: 0, info })
    }

    /// 機器が使えなくなった
    pub fn lost(&self) -> bool {
        self.input.as_ref().is_some_and(|i| i.lost())
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// `path` に録り始める（`lead` 秒前の音から。`MARGIN` まで）。すぐに戻る。書けないときは、`Take::over` になる
    pub fn begin(&mut self, path: &Path, lead: f64) -> Result<Take, String> {
        self.next += 1;
        let (tx, rx) = channel();
        let (levels, gaps): (Arc<Mutex<Levels>>, Arc<AtomicU64>) = Default::default();
        {
            let mut l = self.lanes.lock().unwrap();
            let (want, mut sum) = ((lead * self.format.rate as f64) as usize, 0);
            let from = l.before.iter().rposition(|b| { sum += b.1 as usize; sum > want }).map_or(0, |i| i + 1);
            for (p, n, top) in l.before.iter().skip(from) {
                let _ = tx.send(p.clone());
                levels.lock().unwrap().push((*n, *top));
            }
            l.list.push(Lane { id: self.next, tx, left: None, levels: levels.clone(), gaps: gaps.clone() });
        }
        let (bits, meter) = (Arc::new(AtomicU32::new(self.format.bits as u32)), Arc::new(Meter::new(self.info.format.channels)));
        let mut w = Writer { file: None, guide: None, kind: self.kind, path: path.to_path_buf(), rx, held: Default::default(), input: self.info.format, format: self.format, only: self.only, look: self.look, meter: meter.clone(), frames: Arc::default(), bits: bits.clone() };
        let writer = std::thread::Builder::new().name("recorder".into()).spawn(move || {
            let made = w.path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| SoundFile::create(w.kind, &w.path, shape(w.format)));
            match made {
                Ok(f) => {
                    w.file = Some(f);
                    w.write()
                }
                Err(e) => (vec![(w.path.clone(), 0)], Some(tf!("{} に書けません: {e}", w.path.display())), None),
            }
        });
        Ok(Take { id: self.next, lanes: self.lanes.clone(), writer: writer.map_err(|e| e.to_string())?, bits, meter, levels, gaps, kind: self.kind, format: self.format, path: path.to_path_buf() })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.input = None;
        // まだ録っているものは、ここで終わりにする（送り手がいなくなると、ファイルを閉じる）
        self.lanes.lock().unwrap().list.clear();
    }
}

/// `Session` で録っている 1 本
pub struct Take {
    id: u64,
    lanes: Arc<Mutex<Lanes>>,
    writer: std::thread::JoinHandle<Written>,
    bits: Arc<AtomicU32>,
    meter: Arc<Meter>,
    levels: Arc<Mutex<Levels>>,
    gaps: Arc<AtomicU64>,
    kind: Kind,
    format: Format,
    path: PathBuf,
}

impl Take {
    /// これまでの音の大きさ
    pub fn levels(&self) -> Levels {
        self.levels.lock().unwrap().clone()
    }

    /// 届いた長さ（秒。`MARGIN` の分も入る）
    pub fn seconds(&self) -> f64 {
        self.levels.lock().unwrap().iter().map(|l| l.0 as u64).sum::<u64>() as f64 / self.format.rate as f64
    }

    /// 書けなくなった
    pub fn over(&self) -> bool {
        self.writer.is_finished()
    }

    /// 止める（`MARGIN` の分だけ、あとの音も入れる）。すぐに戻る。続けて、裏で `finish` を呼ぶ
    pub fn end(&self) {
        let more = (MARGIN * self.format.rate as f64) as usize;
        self.lanes.lock().unwrap().list.iter_mut().filter(|l| l.id == self.id).for_each(|l| l.left = Some(more));
    }

    fn cut(&self) {
        self.lanes.lock().unwrap().list.retain(|l| l.id != self.id);
    }

    /// 書き終わるのを待つ
    pub fn finish(self) -> (Done, Levels) {
        let from = Instant::now();
        while self.lanes.lock().unwrap().list.iter().any(|l| l.id == self.id) {
            // 機器が止まって、残りが届かないとき
            if from.elapsed().as_secs_f64() > MARGIN + 0.8 {
                self.cut();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let (files, error, _) = self.writer.join().unwrap_or_else(|_| (vec![(self.path.clone(), 0)], Some(tr!("音声のスレッドが止まりました").into()), None));
        let bits = self.bits.load(Ordering::Relaxed) as u16;
        let (path, frames) = files.into_iter().next().unwrap_or((self.path, 0));
        let format = file_format(self.kind, Format { bits, ..self.format });
        let levels = std::mem::take(&mut *self.levels.lock().unwrap());
        (Done { path, format, narrow: self.format.bits == 32 && bits == 24, frames, gaps: self.gaps.load(Ordering::Relaxed), clips: self.meter.clips(), fit: None, error }, levels)
    }

    /// やめて、ファイルも残さない（裏で呼ぶ）
    pub fn cancel(self) {
        self.cut();
        let path = self.path.clone();
        let _ = self.writer.join();
        let _ = std::fs::remove_file(path);
    }
}

/// 32-bit で届いた音の、中身のビット深度。下の 8 ビットがいつも 0 なら 24-bit。音が全部 0 の間は、まだ分からない
fn content(data: &[u8]) -> Option<u16> {
    let mut any = false;
    for s in data.chunks_exact(4) {
        if s[0] != 0 {
            return Some(32);
        }
        any |= s[1] | s[2] | s[3] != 0;
    }
    any.then_some(24)
}

/// 32-bit の上の 24-bit を、3 バイトに詰める
fn narrow(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    for s in data.chunks_exact(4) {
        out.extend_from_slice(&s[1..]);
    }
}

/// ファイルの頭を、伴奏の頭にそろえる
struct Guide {
    clock: Box<dyn Timer>,
    /// 伴奏の時刻が分かるのを待つ長さ（秒）
    patience: f64,
    /// 時計に出てこない遅れ（100 ナノ秒）
    delay: i64,
    /// ファイルの長さ（フレーム。伴奏と同じ）と、これまでに渡した分
    len: u64,
    out: u64,
    /// 受け取ったフレーム数（抜けた所に入れた無音も含む）
    got: u64,
    /// 入力の 0 フレーム目の時刻の見積もり: はじめの分と、決めた値と、新しい方のいくつか
    first: Vec<i64>,
    start: Option<i64>,
    recent: std::collections::VecDeque<i64>,
    /// 伴奏の頭が、入力の何フレーム目か（分かったら）
    skip: Option<i64>,
    /// 位置が決まるまで取っておく音
    held: Vec<u8>,
    /// ファイルの頭に、まだ入れていない無音（フレーム。伴奏の途中から録ったとき）
    pad: u64,
    lost: bool,
    /// 伴奏はなく、決めた時刻から録るだけ（そろい具合は知らせない）
    plain: bool,
    /// ファイルのここ（フレーム）までは無音にする（伴奏の途中から録るときの、流し始めるまで。数えている間の音を残さない）
    quiet: u64,
}

/// 入力の頭の時刻を決めるのに使う数
const FIRST: usize = 12;

impl Guide {
    fn new(clock: Box<dyn Timer>, delay: f64, len: u64) -> Guide {
        Guide { clock, patience: 3.0, delay: (delay * 1e7).round() as i64, len, out: 0, got: 0, first: Vec::new(), start: None, recent: Default::default(), skip: None, held: Vec::new(), pad: 0, lost: false, plain: false, quiet: 0 }
    }

    fn middle(v: impl IntoIterator<Item = i64>) -> i64 {
        let mut v: Vec<i64> = v.into_iter().collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    }

    /// 受け取った音から、ファイルに書く分を作る（位置が決まるまでは、取っておいて空を返す）。`block` は 1 フレームのバイト数
    fn feed(&mut self, mut data: Vec<u8>, at: i64, gap: bool, rate: u32, block: usize) -> Vec<u8> {
        let z = at - (self.got as f64 / rate as f64 * 1e7).round() as i64;
        match self.start {
            None => {
                self.first.push(z);
                if self.first.len() >= FIRST {
                    self.start = Some(Self::middle(self.first.iter().copied()));
                }
            }
            Some(_) => {
                // 音が抜けたら、その長さの無音を入れて、後ろがずれないようにする
                let late = z - self.recent.back().copied().unwrap_or(z);
                if gap && late > 10_000 {
                    let n = ((late as f64 / 1e7 * rate as f64).round() as u64).min(self.len);
                    let mut v = vec![0u8; n as usize * block];
                    v.append(&mut data);
                    data = v;
                }
            }
        }
        let z = if gap { self.recent.back().copied().unwrap_or(z) } else { z };
        self.recent.push_back(z);
        if self.recent.len() > 25 {
            self.recent.pop_front();
        }
        self.got += (data.len() / block) as u64;
        if self.skip.is_none() {
            self.held.append(&mut data);
            match (self.start, self.clock.zero()) {
                (Some(s), Some(z)) => self.skip = Some(((z + self.delay - s) as f64 / 1e7 * rate as f64).round() as i64),
                // 出力の機器が時刻を答えない: そろえずに、そのまま書く
                _ if self.got as f64 > rate as f64 * self.patience => (self.skip, self.lost) = (Some(0), true),
                _ => return vec![],
            }
        }
        if !self.held.is_empty() {
            self.held.append(&mut data);
            data = std::mem::take(&mut self.held);
        }
        // 伴奏の頭より前は捨てる。伴奏の途中から始めたなら、その前は無音にする
        let skip = self.skip.unwrap_or(0);
        if skip < 0 {
            (self.pad, self.skip, self.held) = (skip.unsigned_abs(), Some(0), data);
            return vec![];
        }
        let n = (skip as usize).min(data.len() / block);
        data.drain(..n * block);
        self.skip = Some(skip - n as i64);
        self.cut(data, block)
    }

    /// 伴奏の長さを超える分を切り、流し始める前を無音にする
    fn cut(&mut self, mut data: Vec<u8>, block: usize) -> Vec<u8> {
        let n = ((data.len() / block) as u64).min(self.len - self.out);
        data.truncate(n as usize * block);
        data[..self.quiet.saturating_sub(self.out).min(n) as usize * block].fill(0);
        self.out += n;
        data
    }

    /// ファイルの頭に入れる無音（長いことがあるので、1 秒ずつ）
    fn silence(&mut self, rate: u32, block: usize) -> Option<Vec<u8>> {
        let n = self.pad.min(rate as u64);
        self.pad -= n;
        (n > 0).then(|| self.cut(vec![0; n as usize * block], block))
    }

    /// 送り手がいなくなったあとの、取っておいた残り
    fn rest(&mut self, block: usize) -> Vec<u8> {
        self.lost |= self.skip.is_none();
        let d = std::mem::take(&mut self.held);
        self.cut(d, block)
    }

    fn full(&self) -> bool {
        self.out >= self.len
    }

    fn fit(&self) -> Fit {
        // 時計の速さの違い: 入力の頭の見積もりの動きと、出力の頭の見積もりの動きの差
        let moved = |a: Option<i64>, b: Option<i64>| a.zip(b).map_or(0, |(a, b)| b - a);
        let input = moved(self.start, (!self.recent.is_empty()).then(|| Self::middle(self.recent.iter().copied())));
        let output = moved(self.clock.zero(), self.clock.late());
        Fit { drift: if self.lost { 0.0 } else { (output - input) as f64 / 1e7 }, breaks: 0, lost: self.lost }
    }
}

/// 受け取った音をファイルに書く
struct Writer {
    /// 作り直せなかったときだけ None
    file: Option<SoundFile>,
    guide: Option<Guide>,
    kind: Kind,
    path: PathBuf,
    rx: Receiver<Piece>,
    /// 中身のビット深度を見ている間に、取っておいた音
    held: std::collections::VecDeque<Piece>,
    /// 届く音の形式
    input: Format,
    /// 書く音の形式
    format: Format,
    only: Option<u16>,
    /// 32-bit と答える機器の、中身を見る（自動と、機器の上限のとき）
    look: bool,
    meter: Arc<Meter>,
    frames: Arc<AtomicU64>,
    bits: Arc<AtomicU32>,
}

impl Writer {
    fn file(&mut self) -> std::io::Result<&mut SoundFile> {
        self.file.as_mut().ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }

    /// 機器から届く、次の音（書くチャンネルだけ）
    fn take(&mut self) -> Option<Piece> {
        let (d, at, gap) = self.rx.recv().ok()?;
        // 録り始める前の振り切れは、数えない
        self.meter.feed(self.input, &d, self.guide.as_ref().is_none_or(|g| g.clock.zero().is_none_or(|z| at >= z + g.delay + (g.quiet as f64 / self.input.rate as f64 * 1e7) as i64)));
        // 中身を調べている間にも、伴奏の時刻は決めておく（あとでは分からなくなることがある）
        if let Some(g) = self.guide.as_ref().filter(|g| g.skip.is_none()) {
            let _ = g.clock.zero();
        }
        let Some(c) = self.only else { return Some((d, at, gap)) };
        let mut one = Vec::with_capacity(d.len() / self.input.channels as usize);
        pick(self.input, c, &d, &mut one);
        Some((one, at, gap))
    }

    /// 次に書く音（伴奏と一緒なら、頭をそろえたもの）。送り手がいなくなったか、伴奏の終わりまで来たら None
    fn next(&mut self) -> Option<Vec<u8>> {
        // 届くときのビット深度で（自動で 24-bit に詰めるのは、このあと）
        let block = self.format.channels as usize * self.input.bits as usize / 8;
        loop {
            if let Some(g) = &mut self.guide {
                if g.full() {
                    return None;
                }
                if let Some(d) = g.silence(self.input.rate, block) {
                    return Some(d);
                }
            }
            let Some((d, at, gap)) = self.held.pop_front().or_else(|| self.take()) else {
                return self.guide.as_mut().map(|g| g.rest(block)).filter(|d| !d.is_empty());
            };
            let Some(g) = &mut self.guide else { return Some(d) };
            let d = g.feed(d, at, gap, self.input.rate, block);
            if !d.is_empty() {
                return Some(d);
            }
        }
    }

    /// はじめの 0.5 秒（音が全部 0 なら 10 秒まで）を見て、中身が 24-bit なら、ファイルを 24-bit で作り直す
    fn look(&mut self) -> std::io::Result<()> {
        let half = self.format.rate as usize / 2 * self.format.block();
        let (mut seen, mut found) = (0, None);
        while found != Some(32) && (seen < half || found.is_none() && seen < half * 20) {
            let Some(p) = self.take() else { break };
            found = match (found, content(&p.0)) {
                (Some(32), _) | (_, Some(32)) => Some(32),
                (a, b) => a.or(b),
            };
            seen += p.0.len();
            self.held.push_back(p);
            if self.guide.is_none() {
                self.frames.store((seen / self.format.block()) as u64, Ordering::Relaxed);
            }
        }
        if found == Some(24) {
            self.format.bits = 24;
            if let Some(f) = self.file.take() {
                f.discard()?;
            }
            self.file = Some(SoundFile::create(self.kind, &self.path, shape(self.format))?);
            self.bits.store(24, Ordering::Relaxed);
        }
        Ok(())
    }

    /// 送り手がいなくなるまで書いて、ファイルを閉じる
    fn write(mut self) -> Written {
        let r = self.run();
        // 途中でだめになっても、そこまでは読めるファイルにする。わけは、ファイルを閉じるときの方が詳しいことがある
        let (files, end) = self.file.take().map_or_else(|| (vec![(self.path.clone(), 0)], Ok(())), SoundFile::finish);
        (files, end.and(r).err().map(|e| tf!("書き込めなくなりました: {e}")), self.guide.as_ref().filter(|g| !g.plain).map(Guide::fit))
    }

    /// 送り手がいなくなるまで書く
    fn run(&mut self) -> std::io::Result<()> {
        if self.look {
            self.look()?;
        }
        let (mut last, mut out) = (Instant::now(), Vec::new());
        while let Some(d) = self.next() {
            if self.look && self.format.bits == 24 {
                narrow(&d, &mut out);
                self.file()?.write(&out)?;
            } else {
                self.file()?.write(&d)?;
            }
            let n = self.file()?.frames();
            self.frames.store(n, Ordering::Relaxed);
            if last.elapsed() > Duration::from_secs(1) {
                self.file()?.sync()?;
                last = Instant::now();
            }
        }
        Ok(())
    }
}

/// 録音のファイルの名前（同じ名前があれば番号を付ける）
pub fn new_path(dir: &Path, stamp: &str, kind: Kind) -> PathBuf {
    free(dir, &tf!("録音 {}", stamp), kind)
}

/// 開いた形式が、その種類に入らないとき（排他モードで開けなくて、32-bit float になったなど）は、入る種類と、その名前に替える
fn place(kind: Kind, path: &Path, f: Format) -> (Kind, PathBuf) {
    match kind.fit(f.float) {
        k if k == kind => (kind, path.to_path_buf()),
        k => (k, free(path.parent().unwrap_or(Path::new("")), &path.file_stem().unwrap_or_default().to_string_lossy(), k)),
    }
}

/// まだない名前
fn free(dir: &Path, base: &str, kind: Kind) -> PathBuf {
    let ext = kind.ext();
    (1..).map(|i| dir.join(if i == 1 { format!("{base}.{ext}") } else { format!("{base} ({i}).{ext}") })).find(|p| !p.exists()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_and_channels_are_read_from_the_bytes() {
        let f = Format { rate: 48000, channels: 2, bits: 24, float: false };
        let mut d = Vec::new();
        for (l, r) in [(0i32, 100i32), (4194304, -8388608), (-2097152, 8388607)] {
            d.extend_from_slice(&l.to_le_bytes()[..3]);
            d.extend_from_slice(&r.to_le_bytes()[..3]);
        }
        let m = Meter::new(2);
        m.feed(f, &d, true);
        assert_eq!((m.take(), m.clips()), (vec![0.5, 1.0], 2));
        assert_eq!(m.take(), vec![0.0, 0.0]);
        let mut one = Vec::new();
        pick(f, 1, &d, &mut one);
        assert_eq!(one, [100, 0, 0, 0, 0, 0x80, 0xff, 0xff, 0x7f]);
        let g = Format { bits: 16, channels: 1, ..f };
        let m = Meter::new(1);
        m.feed(g, &[0, 0x80, 0xff, 0x7f, 0, 0], true);
        assert_eq!((m.take(), m.clips()), (vec![1.0], 2));
        let h = Format { bits: 32, float: true, channels: 1, ..f };
        m.feed(h, &0.25f32.to_le_bytes(), true);
        assert_eq!(m.take(), vec![0.25]);
    }

    /// 決まった音を書かせて、読み直す
    fn record(dir: &Path, kind: Kind, input: Format, only: Option<u16>, look: bool, packets: Vec<Vec<u8>>) -> (Format, u32, Vec<Vec<f32>>) {
        let p = new_path(dir, "2026-12-29 10-00-00", kind);
        let format = Format { channels: if only.is_some() { 1 } else { input.channels }, ..input };
        let (tx, rx) = channel();
        let file = SoundFile::create(kind, &p, shape(format)).unwrap();
        packets.into_iter().for_each(|d| tx.send((d, 0, false)).unwrap());
        drop(tx);
        let mut w = Writer { file: Some(file), guide: None, kind, path: p.clone(), rx, held: Default::default(), input, format, only, look, meter: Arc::new(Meter::new(input.channels)), frames: Default::default(), bits: Default::default() };
        w.run().unwrap();
        let (n, format) = (w.frames.load(Ordering::Relaxed), w.format);
        let (files, r) = w.file.take().unwrap().finish();
        r.unwrap();
        assert_eq!(files, [(p.clone(), n)]);
        let (rate, a) = lemonteavideo_media::audio::decode_file(&p, None).unwrap();
        assert_eq!(a[0].len() as u64, n);
        assert_ne!(new_path(dir, "2026-12-29 10-00-00", kind), p);
        (format, rate, a)
    }

    fn writes_as(dir: &Path, kind: Kind) {
        let f = Format { rate: 96000, channels: 2, bits: 24, float: false };
        let (g, rate, a) = record(dir, kind, f, Some(1), false, (0..100u8).map(|i| [i, 0, 0, 0, i, 0].repeat(480)).collect());
        assert_eq!((g, rate, a.len(), a[0].len()), (Format { channels: 1, ..f }, 96000, 1, 48000));
        assert!((0..100).all(|i| a[0][i * 480] == (i * 256) as f32 / 8388608.0));

        // 32-bit と答える機器の、中身が 24-bit の音: はじめに無音が続いても、24-bit のファイルになる
        let f = Format { bits: 32, ..f };
        let quiet = || std::iter::repeat_n(vec![0u8; 8 * 4800], 30);
        let loud = |low: u8| (0..40u8).map(move |i| [low, 0, i, 0, low, 0, 0, i].repeat(4800));
        let (g, _, a) = record(dir, kind, f, None, true, quiet().chain(loud(0)).collect());
        assert_eq!((g.bits, a.len(), a[0].len()), (24, 2, 70 * 4800));
        assert!((0..40).all(|i| a[0][(30 + i) * 4800] == (i * 256) as f32 / 8388608.0 && a[1][(30 + i) * 4800] == (i * 65536) as f32 / 8388608.0));
        // 下の 8 ビットにも値があれば、32-bit のまま。手動のときも、選んだとおり
        assert_eq!(record(dir, kind, f, None, true, loud(1).collect()).0.bits, 32);
        assert_eq!(record(dir, kind, f, None, false, loud(0).collect()).0.bits, 32);
        // 音が全部 0 なら、機器の答えのまま
        assert_eq!(record(dir, kind, f, None, true, quiet().collect()).0.bits, 32);
    }

    #[test]
    fn writes_what_it_gets_until_the_end() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::thread::scope(|s| Kind::ALL.into_iter().for_each(|k| _ = s.spawn({ let dir = &dir; move || writes_as(dir, k) })));
        std::fs::remove_dir_all(&dir).unwrap();
        // 画面に出す、できるファイルの形式
        let f = Format { rate: 48000, channels: 2, bits: 32, float: true };
        assert_eq!(file_format(Kind::Flac, f), Format { bits: 24, float: false, ..f });
        assert_eq!(file_format(Kind::Wavpack, f), f);
    }

    /// 続けて録る: どれも、押す少し前から、止めた少し後まで入る。前のものを止めてすぐに次を始めても、どちらも欠けない
    #[test]
    fn takes_in_a_row_share_one_input() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-row-{}", std::process::id()));
        let f = Format { rate: 48000, channels: 1, bits: 16, float: false };
        let lanes: Arc<Mutex<Lanes>> = Arc::default();
        let mut s = Session { input: None, lanes: lanes.clone(), meter: Arc::new(Meter::new(1)), info: Info { format: f, exclusive: true, note: None }, kind: Kind::Wav, format: f, only: None, look: false, next: 0 };
        // 入力の `n` フレーム目の値が `n % 30000`。1 回に 10 ミリ秒ずつ届く
        let mut at = 0usize;
        let mut feed = |n: usize| {
            for _ in 0..n {
                let d: Vec<u8> = (at..at + 480).flat_map(|i| ((i % 30000) as i16).to_le_bytes()).collect();
                lanes.lock().unwrap().push((d, 0, at == 160 * 480), 480, at as f32 / 1e6, 9600);
                at += 480;
            }
        };
        feed(100);
        let a = s.begin(&dir.join("a.wav"), MARGIN).unwrap();
        feed(50);
        a.end();
        let b = s.begin(&dir.join("b.wav"), MARGIN).unwrap();
        feed(60);
        let c = s.begin(&dir.join("c.wav"), 0.055).unwrap();
        b.end();
        feed(5);
        assert_eq!((b.seconds(), c.seconds()), (0.85, 0.1));
        c.cancel();
        // 機器が止まって、残りが届かなくても、終わる
        let see = |(d, levels): (Done, Levels), from: usize, len: usize| {
            let (_, x) = lemonteavideo_media::audio::decode_file(&d.path, None).unwrap();
            assert_eq!((d.frames as usize, x[0].len(), levels.iter().map(|l| l.0 as usize).sum::<usize>(), d.error), (len, len, len, None));
            assert!(x[0].iter().enumerate().all(|(i, v)| *v == ((from + i) % 30000) as f32 / 32768.0), "{}", d.path.display());
            assert_eq!(levels[0].1, from as f32 / 1e6);
            (d.gaps, d.clips, d.format)
        };
        assert_eq!(see(a.finish(), 80 * 480, 90 * 480), (1, 0, f));
        assert_eq!(see(b.finish(), 130 * 480, 85 * 480), (1, 0, f));
        assert!(!dir.join("c.wav").exists());
        // 書けない所なら、すぐに分かる
        std::fs::write(dir.join("d.wav"), "もうある").unwrap();
        let d = s.begin(&dir.join("d.wav"), MARGIN).unwrap();
        let from = Instant::now();
        while !d.over() && from.elapsed().as_secs() < 5 {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(d.over());
        let d = d.finish().0;
        assert!(d.frames == 0 && d.error.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 開始までの秒数を数えると、数え終わった所がファイルの頭になる。その前の音も、その前の振り切れも、残らない
    #[test]
    fn counting_down_starts_the_file_right_there() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-count-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Format { rate: 48000, channels: 1, bits: 16, float: false };
        // 入力の 0 フレーム目は 5 秒。`n` フレーム目の値が `n % 30000`。はじめの 1 秒には、振り切れた音も
        let run = |at: i64, packets: usize| {
            let p = free(&dir, "count", Kind::Wav);
            let (tx, rx) = channel();
            for k in 0..packets {
                let mut d: Vec<u8> = (k * 480..(k + 1) * 480).flat_map(|i| ((i % 30000) as i16).to_le_bytes()).collect();
                if k < 100 {
                    d[..2].copy_from_slice(&i16::MIN.to_le_bytes());
                }
                tx.send((d, 50_000_000 + k as i64 * 100_000 + [0, 900, -700, 300][k % 4], false)).unwrap();
            }
            drop(tx);
            let file = SoundFile::create(Kind::Wav, &p, shape(f)).unwrap();
            let guide = Guide { plain: true, ..Guide::new(Box::new(At(at)), 0.0, u64::MAX / 2) };
            let mut w = Writer { file: Some(file), guide: Some(guide), kind: Kind::Wav, path: p.clone(), rx, held: Default::default(), input: f, format: f, only: None, look: false, meter: Arc::new(Meter::new(1)), frames: Default::default(), bits: Default::default() };
            w.run().unwrap();
            w.file.take().unwrap().finish().1.unwrap();
            (lemonteavideo_media::audio::decode_file(&p, None).map(|x| x.1[0].iter().map(|v| (v * 32768.0) as i32).collect::<Vec<_>>()).unwrap_or_default(), w.meter.clips())
        };
        // 3 秒数えてから、2 秒録った
        let (v, clips) = run(80_000_000, 500);
        assert!((v.len() as i32 - 96000).abs() <= 5 && (v[0] - 144000 % 30000).abs() <= 5 && v[1] == v[0] + 1, "{} {}", v.len(), v[0]);
        assert_eq!(clips, 0);
        // 数えている間にやめた: 何も書かない
        assert_eq!(run(80_000_000, 200), (vec![], 0));
        // 機器を開くのに時間がかかって、過ぎていた: その分は無音にして、頭をずらさない
        let (v, clips) = run(45_000_000, 200);
        assert!((v.len() as i32 - 120000).abs() <= 5 && v[..23990].iter().all(|x| *x == 0) && clips > 90, "{} {clips}", v.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 開始までの秒数を数えてから、本当に録る（仮想オーディオデバイス）: 長さは、数え終わってからの分。数えている間にやめると、何も入らない
    #[test]
    #[ignore]
    fn counts_down_through_a_virtual_cable() {
        let Some(d) = lemonteavideo_playback::input::list_devices().into_iter().find(|d| d.name.contains("CABLE Output")) else { return println!("CABLE Output がない") };
        let dir = std::env::temp_dir().join(format!("lemonteavideo-count2-{}", std::process::id()));
        for (kind, count, hold) in [(Kind::Wav, 1.5, 3.0), (Kind::Flac, 1.0, 2.0), (Kind::Wav, 2.0, 1.0)] {
            let p = free(&dir, "count", kind);
            let t = Instant::now();
            let r = Recorder::start(&d.id, Want::Auto, None, kind, &p, None, count).unwrap();
            let left = r.left();
            println!("開くのに {:.2} 秒、残り {left:?}", t.elapsed().as_secs_f64());
            assert!(left.is_some_and(|l| (l + t.elapsed().as_secs_f64() - count).abs() < 0.05));
            std::thread::sleep(Duration::from_secs_f64(hold - t.elapsed().as_secs_f64()));
            assert_eq!(r.left().is_some(), hold < count);
            let x = r.stop().remove(0);
            println!("{count} 秒数えて {hold} 秒で止めた: {} / {:.3} 秒 / そろい具合 {:?}", x.format.label(), x.seconds(), x.fit);
            assert!(x.fit.is_none() && x.error.is_none() && (x.seconds() - (hold - count).max(0.0)).abs() < 0.06);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 開いてみたら 32-bit float だったときは、FLAC をやめて WavPack にする。前からあるファイルは上書きしない
    #[test]
    fn a_float_input_never_goes_into_flac() {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = Format { rate: 48000, channels: 2, bits: 32, float: true };
        let p = dir.join("歌 1.2.flac");
        assert_eq!(place(Kind::Flac, &p, Format { bits: 24, float: false, ..f }), (Kind::Flac, p.clone()));
        assert_eq!(place(Kind::Wav, &p, f), (Kind::Wav, p.clone()));
        assert_eq!(place(Kind::Flac, &p, f), (Kind::Wavpack, dir.join("歌 1.2.wv")));
        std::fs::write(dir.join("歌 1.2.wv"), b"x").unwrap();
        assert_eq!(place(Kind::Flac, &p, f), (Kind::Wavpack, dir.join("歌 1.2 (2).wv")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 伴奏の頭が、入力の何フレーム目に来ても、ファイルの頭にそろう
    #[test]
    fn the_file_starts_where_the_backing_starts() {
        let (rate, block) = (48000u32, 2usize);
        // 入力: `n` フレーム目の値が `n % 30000`。0 フレーム目の時刻は 5 秒。10 ms ごとに届き、時刻は少しばらつく
        let run = |zero: i64, delay: f64, len: u64, lose: Option<usize>| {
            let mut g = Guide::new(Box::new(Clock::fixed(zero, zero)), delay, len);
            let mut out: Vec<i16> = Vec::new();
            let mut n = 0usize;
            for k in 0..400usize {
                if g.full() { break; }
                if lose == Some(k) { n += 960; }
                let d: Vec<u8> = (n..n + 480).flat_map(|i| ((i % 30000) as i16).to_le_bytes()).collect();
                let at = 50_000_000 + (n as f64 / rate as f64 * 1e7) as i64 + [0, 900, -700, 300][k % 4];
                let mut d = g.feed(d, at, lose == Some(k), rate, block);
                while let Some(s) = g.silence(rate, block) {
                    d.extend(s);
                }
                out.extend(d.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                n += 480;
            }
            (out, g)
        };
        // 伴奏が 5.25 秒の時刻に始まった: 入力の 12000 フレーム目から
        let (v, g) = run(52_500_000, 0.0, 96000, None);
        assert_eq!((v.len(), g.full(), g.fit().lost), (96000, true, false));
        assert!((v[0] as i32 - 12000).abs() <= 5 && v[1] == v[0] + 1, "{}", v[0]);
        assert!(g.fit().drift.abs() < 2e-4, "{:?}", g.fit());
        // 時計に出てこない遅れが 20 ms あれば、その分だけ後ろから
        assert!((run(52_500_000, 0.02, 96000, None).0[0] as i32 - 12960).abs() <= 5);
        // 伴奏の途中から録った（伴奏の頭は、入力を始める 1 秒前）: 前の 1 秒は無音
        let (v, _) = run(40_000_000, 0.0, 96000, None);
        assert!(v[..47990].iter().all(|x| *x == 0) && (v[60000] as i32 - 12000).abs() <= 5, "{}", v[60000]);
        // 流し始めるまでの音は残さない（伴奏の頭は、入力を始める 1 秒前。伴奏の 1.5 秒の所から流した）
        let mut g = Guide { quiet: 72000, ..Guide::new(Box::new(Clock::fixed(40_000_000, 40_000_000)), 0.0, 96000) };
        let mut v = Vec::new();
        for k in 0..200i64 {
            v.extend(g.feed(vec![7; 960], 50_000_000 + k * 100_000, false, rate, block));
            while let Some(s) = g.silence(rate, block) {
                v.extend(s);
            }
        }
        assert!(v.len() == 96000 * 2 && v[..72000 * 2].iter().all(|x| *x == 0) && v[72000 * 2..].iter().all(|x| *x == 7));
        // 途中で 20 ms 抜けても、後ろがずれない
        let (v, _) = run(50_000_000, 0.0, 96000, Some(50));
        assert!((v[20000] as i32 - 20000).abs() <= 5 && (v[70000] as i32 - 70000 % 30000).abs() <= 50, "{} {}", v[20000], v[70000]);
        assert!(v[24010..24900].iter().all(|x| *x == 0));
        // 出力の時刻が分からないときは、そろえずに録る
        let (v, g) = run(i64::MIN, 0.0, 500_000, None);
        assert!(g.fit().lost && v[0] == 0 && v[100] == 100);
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-daw -- --ignored --nocapture lines_up_through`）: 仮想オーディオデバイス
    /// （CABLE Input → CABLE Output）で、遅れを測ってから、伴奏を流しながら録って、できたファイルが伴奏とそろっているかを調べる
    #[test]
    #[ignore]
    fn lines_up_through_a_virtual_cable() {
        use lemonteavideo_playback::{input, output};
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.contains(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(input::list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        let m = crate::delay::measure(&from, Want::Auto, &to, 0.5, &Default::default());
        println!("測った遅れ: {m:?}");
        let delay = m.unwrap().secs;
        // 伴奏: 14 秒の、くり返しのない雑音（高い音は弱めて）
        let rate = speaker::rate(&to).unwrap();
        let (mut s, mut y) = (7u32, 0.0f32);
        let x: Vec<f32> = (0..rate * 14).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); y += (((s >> 8) as f32 / (1 << 24) as f32 - 0.5) - y) * 0.3; y * 0.5 }).collect();
        let dir = std::env::temp_dir().join(format!("lemonteavideo-cable-{}", std::process::id()));
        for (n, (at, kind, count)) in [(0.0, Kind::Wav, 0.0), (0.0, Kind::Flac, 2.0), (7.0, Kind::Wav, 3.0)].into_iter().enumerate() {
            let p = dir.join(format!("{n}.{}", kind.ext()));
            let with = With { sound: Sound { rate, data: Arc::new([x.clone(), x.clone()]) }, output: to.clone(), volume: 0.5, from: at, delay };
            let r = Recorder::start(&from, Want::Auto, Some(0), kind, &p, Some(with), count).unwrap();
            println!("残り {:?}", r.left());
            let t = Instant::now();
            while !r.over() && t.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(20));
            }
            let d = r.stop().remove(0);
            let (fr, a) = lemonteavideo_media::audio::decode_file(&d.path, None).unwrap();
            assert_eq!(fr, rate, "この確かめは、入力と出力が同じサンプリングレートのとき");
            // いくつかの所で、伴奏と重なる位置を探す
            let find = |c: usize| -> (i64, f32) {
                let w = &x[c..c + 4800];
                (-4800i64..4800).map(|k| { let v = &a[0][(c as i64 + k) as usize..][..4800]; let (p, e) = v.iter().zip(w).fold((0f32, 1e-9f32), |m, (u, w)| (m.0 + u * w, m.1 + u * u)); (k, p / (e * w.iter().map(|v| v * v).sum::<f32>()).sqrt()) }).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap()
            };
            let places: Vec<usize> = [0.3, 5.0, 9.0, 13.0].iter().filter(|s| **s >= at - 2.0).map(|s| (s * rate as f64) as usize).collect();
            let list: Vec<String> = places.iter().map(|c| { let (k, r) = find(*c); format!("{:.1} 秒 {:+.2} ms ({r:.2})", *c as f64 / rate as f64, k as f64 / rate as f64 * 1000.0) }).collect();
            println!("{at} 秒から ({count} 秒数えて) {} {}: 長さの差 {} フレーム / ずれ {} / {:?} 抜け {}", kind.label(), d.format.label(), a[0].len() as i64 - x.len() as i64, list.join(", "), d.fit.unwrap(), d.gaps);
            if at > 0.0 {
                // 流し始めるまで（数えている間も）は無音
                assert!(a[0][..((at - BEFORE - 0.4) * rate as f64) as usize].iter().all(|v| *v == 0.0));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 録る前の試し（`Backing::play`）: 仮想オーディオデバイス（CABLE Input）に流して、時刻が進み、終わりまで行き、機器のサンプリングレートに合わせて読み直す
    #[test]
    #[ignore]
    fn the_backing_can_be_tried_through_a_virtual_cable() {
        use crate::takes::Backing;
        use lemonteavideo_playback::output;
        let Some(d) = output::list_devices().into_iter().find(|d| d.name.contains("CABLE Input")) else { return println!("CABLE Input がない") };
        let path = std::env::temp_dir().join(format!("ltv-trial-{}.wav", std::process::id()));
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&path, 44100, 1, 16, false).unwrap();
        w.write(&(0..44100 * 3).flat_map(|i| (((i as f64 * 0.05).sin() * 3000.0) as i16).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        w.finish().unwrap();
        let sound = lemonteavideo_playback::speaker::Sound { rate: 11025, data: Arc::new([vec![0.0; 10], vec![0.0; 10]]) };
        let (s, fresh) = Backing::play(&path, &d.id, sound, 1.0, 0.5).unwrap();
        let b = fresh.expect("読み直す");
        assert!(b.sound.rate == s.rate && (b.secs() - 3.0).abs() < 0.01);
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let t = s.secs().unwrap();
        println!("1 秒後: {t:.3} 秒の所");
        assert!((1.7..2.1).contains(&t) && !s.done() && !s.lost());
        std::thread::sleep(std::time::Duration::from_millis(1600));
        assert!(s.done());
        drop(s);
        let (s, fresh) = Backing::play(&path, &d.id, b.sound.clone(), -0.1, 0.5).unwrap();
        assert!(fresh.is_none() && !s.done());
        drop(s);
        std::fs::remove_file(&path).unwrap();
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-daw -- --ignored --nocapture silent_backing`）: 出力の機器ごとに、無音の伴奏を 6 秒流しながら、
    /// 既定の入力（環境変数 `LTV_IN` で名前の一部を選べる）で録って、時計の様子を出す。録ったものは、中を見ずに消す
    #[test]
    #[ignore]
    fn silent_backing_on_each_output() {
        use lemonteavideo_playback::{input, output};
        let want = std::env::var("LTV_IN").unwrap_or_default();
        let from = input::list_devices().into_iter().find(|d| !want.is_empty() && d.name.contains(&want)).unwrap_or(output::DeviceInfo { id: String::new(), name: "既定".into() });
        println!("入力: {}", from.name);
        let dir = std::env::temp_dir().join(format!("lemonteavideo-silent-{}", std::process::id()));
        for d in output::list_devices() {
            let rate = match speaker::rate(&d.id) { Ok(r) => r, Err(e) => { println!("{}: {e}", d.name); continue } };
            let x = vec![0f32; rate as usize * 6];
            let p = dir.join("a.wav");
            let t = Instant::now();
            let with = With { sound: Sound { rate, data: Arc::new([x.clone(), x]) }, output: d.id.clone(), volume: 1.0, from: 0.0, delay: 0.0 };
            match Recorder::start(&from.id, Want::Auto, None, Kind::Wav, &p, Some(with), 0.0) {
                Err(e) => println!("{}: {e}", d.name),
                Ok(r) => {
                    let open = t.elapsed().as_millis();
                    while !r.over() && t.elapsed() < Duration::from_secs(9) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let k = r.stop().remove(0);
                    let f = k.fit.unwrap();
                    println!("{}: {} / 長さの差 {} フレーム / 時計の差 {:+.2} ms / 途切れ {} / 抜け {} / そろえられた {} / 開くのに {open} ms / {:?}", d.name, k.format.label(), k.frames as i64 - k.format.rate as i64 * 6, f.drift * 1000.0, f.breaks, k.gaps, !f.lost, k.error);
                }
            }
            let _ = std::fs::remove_file(&p);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-daw -- --ignored --nocapture input_each_device`）:
    /// 入力デバイスごとに、受け付ける形式を出し、0.5 秒ずつ受け取ってみて、最後に 1 秒だけファイルに録る（読み直したら消す）
    #[test]
    #[ignore]
    fn input_each_device() {
        use lemonteavideo_playback::input;
        println!("既定: {:?}", input::default_device_name());
        // 仮想オーディオデバイスなどに決めてあれば、それだけ（使っている人の機器を開かない）
        let only = std::env::var("LEMONTEAVIDEO_AUDIO_DEVICE").unwrap_or_default();
        for d in input::list_devices().into_iter().filter(|d| d.name.contains(&only)) {
            println!("== {}", d.name);
            let t = Instant::now();
            match input::support(&d.id) {
                Ok(s) => {
                    println!("  調べるのに {:.0} ms / 共有 {} / 断られた理由 {:?}", t.elapsed().as_secs_f64() * 1000.0, s.shared.label(), s.refused);
                    println!("  {}", s.list.iter().map(|f| f.label()).collect::<Vec<_>>().join("\n  "));
                }
                Err(e) => println!("  {e}"),
            }
            for want in [Want::Auto, Want::Top, Want::Shared] {
                let n = Arc::new(AtomicU64::new(0));
                let m = n.clone();
                let t = Instant::now();
                match Input::open(&d.id, want, Box::new(move |p| _ = m.fetch_add(p.data.len() as u64, Ordering::Relaxed))) {
                    Ok(i) => {
                        let ms = t.elapsed().as_secs_f64() * 1000.0;
                        std::thread::sleep(Duration::from_millis(500));
                        println!("  {want:?} → {} / 排他 {} {:?} / 開くのに {ms:.0} ms / 0.5 秒で {} フレーム / 抜け {} / 止まった {}", i.info.format.label(), i.info.exclusive, i.info.note, n.load(Ordering::Relaxed) / i.info.format.block() as u64, i.gaps(), i.lost());
                    }
                    Err(e) => println!("  {want:?}: {e}"),
                }
            }
            // ファイルに 1 秒だけ録って、読み直してから消す。32-bit float で開いたときは、FLAC ではなく WavPack になる
            for want in [Want::Auto, Want::Shared] {
                let p = new_path(&std::env::temp_dir(), "lemonteavideo test", Kind::Flac);
                match Recorder::start(&d.id, want, None, Kind::Flac, &p, None, 0.0) {
                    Ok(r) => {
                        std::thread::sleep(Duration::from_millis(1000));
                        let x = r.stop().remove(0);
                        let a = lemonteavideo_media::audio::decode_file(&x.path, None).map(|(rate, a)| (rate, a.len(), a[0].len()));
                        println!("  {want:?} のファイル → {} / {} / {} フレーム / 抜け {} / {:?} / 読み直し {a:?}", x.path.file_name().unwrap().display(), x.format.label(), x.frames, x.gaps, x.error);
                        assert_eq!(Kind::of_ext(&x.path.extension().unwrap().to_string_lossy()), Some(if x.format.float { Kind::Wavpack } else { Kind::Flac }));
                        std::fs::remove_file(&x.path).unwrap();
                    }
                    Err(e) => println!("  {want:?} のファイル: {e}"),
                }
            }
        }
    }
}

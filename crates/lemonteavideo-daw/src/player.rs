//! 聞くための再生。作るスレッド（エンジン）→ 輪の形のバッファー → 機器のコールバック、の順に音が流れる。
//!
//! - 少し先まで作って溜めておくので、重い曲でも途切れにくい。溜める長さは `Ahead`
//! - 機器には「マスター x 聞く音量 + 自分だけの音」を渡す。マスターの音量も、書き出しも、聞く音量では変わらない
//! - 曲の差し替え・再生・移動は、コマンドとして作るスレッドに送る（画面は待たない）

use crate::recorder::Timer;
use crate::second::{self, Second};
use lemonteavideo_media::clock::Fine;
use lemonteavideo_playback::output::{self, Output, OutputMode, OutputSettings, Preference};
use lemonteavideo_playback::speaker::{Clock, Speaker};
use lemonteavideo_song::Song;
use lemonteavideo_song::model::Processing;
use lemonteavideo_sound::bank::{Bank, Guard};
use lemonteavideo_sound::engine::{Engine, Lag, Meter, Out};
use lemonteavideo_sound::event::Kind;
use lemonteavideo_sound::sampler::tables::{PHASES, Table};
use lemonteavideo_sound::pcm::Pcm;
use lemonteavideo_sound::sing::{Hold, Holding};
use lemonteavideo_sound::src::Resampler;
use lemonteavideo_sound::team::Team;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::*};
use std::sync::mpsc::{Receiver, SendError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// 先に作って溜める長さ
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Ahead {
    /// 途切れにくい（重い曲を聞くとき）
    Stable,
    #[default]
    Normal,
    /// 鍵盤を弾くとき・録音するとき
    Quick,
}

impl Ahead {
    pub const ALL: [Ahead; 3] = [Ahead::Stable, Ahead::Normal, Ahead::Quick];

    pub fn label(self) -> &'static str {
        match self {
            Ahead::Stable => tr!("安定"),
            Ahead::Normal => tr!("標準"),
            Ahead::Quick => tr!("低遅延"),
        }
    }

    pub fn ms(self) -> f64 {
        match self {
            Ahead::Stable => 160.0,
            Ahead::Normal => 50.0,
            Ahead::Quick => 12.0,
        }
    }

    /// MIDI キーボードなどで弾いている間の長さ。流しているだけのときより短くして、弾いてから聞こえるまでを早くする
    fn live_ms(self) -> f64 {
        match self {
            Ahead::Stable => 50.0,
            Ahead::Normal => 20.0,
            Ahead::Quick => 12.0,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Ahead::Stable => "stable",
            Ahead::Normal => "normal",
            Ahead::Quick => "quick",
        }
    }
}

/// 1 フレーム = マスターの左右と、自分だけの音の左右
const LANES: usize = 4;
/// 1 回に作る長さ
const STEP: usize = 256;

/// 作るスレッドと、機器のコールバックの間
pub struct Link {
    pub rate: u32,
    ring: Box<[AtomicU32]>,
    /// 読んだ・書いたフレームの数
    pub head: AtomicU64,
    pub tail: AtomicU64,
    /// ここまでは捨てる（移ったとき・止めたとき）
    pub skip: AtomicU64,
    /// 前のコールバックの時刻（`started` からのナノ秒）と、そのときの読み始め
    stamp: AtomicU64,
    from: AtomicU64,
    started: Instant,
    /// 機器に渡したフレームの数（足りずに無音にした分も）と、前のコールバックの頭での、読んだ数との差
    out: AtomicU64,
    slip: AtomicI64,
    /// 足りなかった回数（再生中だけ数える）
    short: AtomicU64,
    busy: AtomicBool,
    /// 止まっていても、弾いて鳴らしている（足りなかった回数を数える）
    live: AtomicBool,
    /// 少し溜まるまで、鳴らさずに待つ（鳴らし始め・移ったとき。溜まる前に鳴らすと、すぐに途切れる）
    hold: AtomicBool,
    /// 機器が 1 回に取りに来る長さ（このところの最大）
    ask: AtomicU64,
    /// 渡した音が聞こえるまで（`Player::latency_frames`）
    late: AtomicU32,
    /// そのうち、出力のプラグイン・ASIO のドライバーが自分で言う分（もう 1 つの出力を合わせるのに使う）
    told: AtomicU32,
    /// 今、溜めておく長さ（ミリ秒。`Maker::room`）
    room: AtomicU32,
    volume: AtomicU32,
    /// 音を作るスレッド。機器が取ったら、すぐに起こす
    maker: OnceLock<Thread>,
}

const FRAMES: usize = 1 << 16;

impl Link {
    pub fn new(rate: u32, volume: f32) -> Link {
        Link { rate, ring: (0..FRAMES * LANES).map(|_| AtomicU32::new(0)).collect(), head: 0.into(), tail: 0.into(), skip: 0.into(), stamp: 0.into(), from: 0.into(), started: Instant::now(), maker: OnceLock::new(), out: 0.into(), slip: 0.into(), short: 0.into(), busy: false.into(), live: false.into(), hold: false.into(), ask: 0.into(), late: 0.into(), told: 0.into(), room: (Ahead::Normal.ms() as f32).to_bits().into(), volume: volume.to_bits().into() }
    }

    /// 溜めておく長さ。機器が 1 回に取りに来る分より短いと、毎回足りなくなる（バッファの大きな ASIO のドライバーなど）
    fn want(&self) -> u64 {
        let ms = f32::from_bits(self.room.load(Relaxed)) as f64;
        ((ms / 1000.0 * self.rate as f64) as u64).max(self.ask.load(Relaxed) + STEP as u64 / 2)
    }

    fn waiting(&self) -> u64 {
        self.tail.load(Relaxed).saturating_sub(self.head.load(Acquire).max(self.skip.load(Relaxed)))
    }

    pub fn push(&self, x: [&[f64]; LANES]) {
        let t = self.tail.load(Relaxed);
        for i in 0..x[0].len() {
            let k = (t as usize + i) % FRAMES * LANES;
            for (c, x) in x.iter().enumerate() {
                self.ring[k + c].store((x[i] as f32).to_bits(), Relaxed);
            }
        }
        self.tail.store(t + x[0].len() as u64, Release);
    }

    /// 溜めてある音の、小数の位置のマスターの左右（`cue` なら、自分だけの音も混ぜる）
    pub fn read(&self, at: f64, t: &Table, cue: bool) -> [f32; 2] {
        let i = at.floor();
        let f = (at - i) * PHASES as f64;
        let (p, f) = (f as usize, f.fract() as f32);
        let (a, b) = (t.row(p), t.row((p + 1).min(PHASES)));
        let first = i as i64 - (t.taps as i64 / 2 - 1);
        let mut out = [0f32; 2];
        for k in 0..t.taps {
            let n = first + k as i64;
            if n >= 0 {
                let w = a[k] + (b[k] - a[k]) * f;
                let o = n as usize % FRAMES * LANES;
                let v = |c: usize| f32::from_bits(self.ring[o + c].load(Relaxed));
                for (c, out) in out.iter_mut().enumerate() {
                    *out += w * if cue { v(c) + v(c + 2) } else { v(c) };
                }
            }
        }
        out
    }

    /// 機器の代わりに、読んだ所を進める（試験用）
    #[cfg(test)]
    pub fn at(&self, head: u64) {
        self.from.store(head, Relaxed);
        self.head.store(head + self.rate as u64 / 10, Release);
        self.stamp.store(self.started.elapsed().as_nanos() as u64, Release);
    }

    /// 今、耳に届いているフレームの番号
    pub fn heard(&self) -> f64 {
        self.given() - self.late.load(Relaxed) as f64
    }

    /// もう 1 つの出力が追いかける所（共有モードと排他モードの遅れは、2 つの機器でほとんど同じなので、引かない）
    pub fn follow(&self) -> f64 {
        self.given() - self.told.load(Relaxed) as f64
    }

    /// 機器に渡し終えたフレームの番号（渡す間も、時計で進める）
    fn given(&self) -> f64 {
        // 時刻を読んだあとにコールバックが来ると、印の方が新しいことがある
        let stamp = self.stamp.load(Acquire);
        let past = (self.started.elapsed().as_nanos() as u64).saturating_sub(stamp);
        let n = self.head.load(Relaxed) as f64;
        (self.from.load(Relaxed) as f64 + past as f64 * 1e-9 * self.rate as f64).min(n)
    }
}

/// 機器の側: 取り出して、音量を掛けて混ぜる
struct Reader {
    link: Arc<Link>,
    vol: f32,
    /// 音が飛ぶ所の段を、なめらかに消していく分
    step: [f32; 2],
    last: [f32; 2],
    /// 取りに来た回数と、1 回の長さの最大（今の `KEEP` の間と、その前の間）、今の間が始まった時刻
    times: u32,
    most: [u64; 2],
    since: Instant,
}

/// 機器がまとめて取りに来たことを、覚えておく長さ
const KEEP: Duration = Duration::from_secs(30);

impl Reader {
    fn new(link: Arc<Link>) -> Reader {
        Reader { vol: f32::from_bits(link.volume.load(Relaxed)), link, step: [0.0; 2], last: [0.0; 2], times: 0, most: [0; 2], since: Instant::now() }
    }

    fn fill(&mut self, buf: &mut [f32], channels: usize) {
        let l = &self.link;
        let n = buf.len() / channels.max(1);
        let mut head = l.head.load(Relaxed);
        let skip = l.skip.load(Acquire);
        let mut jumped = skip > head;
        head = head.max(skip);
        let hold = l.hold.load(Acquire);
        let have = if hold { 0 } else { l.tail.load(Acquire).saturating_sub(head).min(n as u64) as usize };
        // いつもは 10 ms 分ずつでも、ときどき 2 回分をまとめて取りに来る機器がある。しばらく覚えておいて、その分も溜めてもらう
        // （溜める長さが短いと、そのたびに途切れる）。開いてすぐは、機器のバッファ全部を取りに来ることがあるので、覚えない。
        // 一度だけとても長く取りに来ても、しばらく遅れが大きいままにならないように、覚えるのは 50 ms 分まで
        self.times = self.times.saturating_add(1);
        if self.since.elapsed() > KEEP {
            (self.most, self.since) = ([0, self.most[0]], Instant::now());
        }
        if self.times > 3 {
            self.most[0] = self.most[0].max((n as u64).min(l.rate as u64 / 20));
        }
        l.ask.store(self.most[0].max(self.most[1]).max(n as u64), Relaxed);
        l.from.store(head, Relaxed);
        l.stamp.store(l.started.elapsed().as_nanos() as u64, Release);
        let given = l.out.load(Relaxed);
        l.slip.store(given as i64 - head as i64, Relaxed);
        let to = f32::from_bits(l.volume.load(Relaxed));
        let (glide, fall) = (200.0 / l.rate as f32, 1.0 - 400.0 / l.rate as f32);
        for i in 0..n {
            let mut out = [0f32; 2];
            if i < have {
                let k = (head as usize + i) % FRAMES * LANES;
                let v = |c: usize| Some(f32::from_bits(l.ring[k + c].load(Relaxed))).filter(|v| v.is_finite()).unwrap_or(0.0);
                self.vol += (to - self.vol) * glide;
                out = [v(0) * self.vol + v(2), v(1) * self.vol + v(3)];
            }
            // 飛んだ所・足りなくなった所
            if jumped || i == have {
                self.step = [self.last[0] - out[0], self.last[1] - out[1]];
                jumped = false;
            }
            for c in 0..2 {
                out[c] += self.step[c];
                self.step[c] *= fall;
            }
            self.last = out;
            let f = &mut buf[i * channels..(i + 1) * channels];
            if channels == 1 {
                f[0] = (out[0] + out[1]) * 0.5;
            } else {
                f.fill(0.0);
                f[..2].copy_from_slice(&out);
            }
        }
        if have < n && !hold && (l.busy.load(Relaxed) || l.live.load(Relaxed)) {
            l.short.fetch_add(1, Relaxed);
        }
        l.out.store(given + n as u64, Relaxed);
        l.head.store(head + have as u64, Release);
        // 取った分を、すぐに作ってもらう。時間で見に来るのを待つと、溜める長さが短いときに、次に取りに来るまでに間に合わない
        // ことがある（機器は 10 ms 分などをまとめて取る）。まだ足りているとき・作るのを休んでいる間は、起こさない
        if (hold || have > 0 && l.waiting() < l.want().max(STEP as u64)) && let Some(t) = l.maker.get() {
            t.unpark();
        }
    }
}

/// 書いた音の、曲の中での位置
#[derive(Clone, Copy)]
struct Mark {
    frame: u64,
    pos: f64,
    /// 1 フレームごとの進み（止まっていれば 0）
    step: f64,
}

/// ほかのスレッド（MIDI の機器）から、音を作るスレッドへ直接渡す。画面の描き直しを待つと、遅れるので
#[derive(Clone)]
pub struct Hands(Line);

/// 音を作るスレッドへの命令。送ったら、すぐに起こす
#[derive(Clone)]
struct Line {
    tx: Sender<Cmd>,
    maker: Thread,
}

impl Line {
    fn send(&self, c: Cmd) -> Result<(), SendError<Cmd>> {
        self.tx.send(c)?;
        self.maker.unpark();
        Ok(())
    }
}

impl Hands {
    pub fn play(&self, track: &str, k: Kind) {
        self.0.send(Cmd::Live(track.into(), k)).ok();
    }
}

/// 録音のための流し方。位置は、曲の頭からのサンプル
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Roll {
    /// 流し始める所（曲の頭より前なら負。その間は、カウントの音だけ）
    pub from: i64,
    /// 録り始める所
    pub at: i64,
    /// `at` より前から、曲も流す
    pub song: bool,
    /// カウントの音（位置, 小節の頭か）。`at` より前のもの
    pub clicks: Vec<(i64, bool)>,
}

/// 録り始めるまでの、カウント
struct Lead {
    /// 次に作る所
    at: i64,
    /// 曲を流し始める所と、録り始める所
    start: i64,
    until: i64,
    clicks: VecDeque<(i64, bool)>,
    /// 鳴っている音: (経過, 高さ, 大きさ)
    on: Vec<(i64, f64, f64)>,
}

/// 曲の `at` サンプル目が鳴った時刻を答える時計（録音の頭をそろえるのに使う）
pub struct SongClock {
    clock: Clock,
    link: Arc<Link>,
    shared: Arc<Shared>,
    at: f64,
    /// 機器に渡した音の、何フレーム目か（渡したあとで決まる）
    found: std::sync::OnceLock<f64>,
}

impl SongClock {
    fn frame(&self) -> Option<f64> {
        if let Some(f) = self.found.get() {
            return Some(*f);
        }
        let f = {
            let m = self.shared.marks.lock().unwrap();
            let k = m.iter().find(|m| m.step > 0.0)?;
            k.frame as f64 + (self.at - k.pos) / k.step
        };
        // まだ渡していなければ、途中で途切れてずれるかもしれないので、待つ
        if (self.link.head.load(Acquire) as f64) <= f {
            return None;
        }
        Some(*self.found.get_or_init(|| f + self.link.slip.load(Relaxed) as f64))
    }

    fn at(&self, zero: Option<i64>) -> Option<i64> {
        Some(zero? + (self.frame()? / self.link.rate as f64 * 1e7).round() as i64)
    }
}

impl Timer for SongClock {
    fn zero(&self) -> Option<i64> {
        self.at(self.clock.zero())
    }

    fn late(&self) -> Option<i64> {
        self.at(self.clock.steady())
    }
}

enum Cmd {
    Bank(Bank),
    /// 曲と、別の曲を開いたのか
    Song(Arc<Song>, bool),
    Link(Arc<Link>),
    Play(bool, Option<i64>),
    Roll(Roll),
    Seek(i64),
    Place(i64),
    Cycle(Option<(i64, i64)>),
    Send(String, Kind),
    /// MIDI の鍵盤などで弾いたもの（`Send` と同じように鳴らして、しばらくの間、溜める長さを短くする）
    Live(String, Kind),
    /// 歌の 1 音を、この高さで鳴らし続ける（None なら離す）
    Hold(Option<(Arc<Hold>, f64)>),
    /// 素材の範囲（秒）を、そのまま鳴らす（None なら止める）
    Listen(Option<(Arc<Pcm>, f64, f64)>),
    Ahead(Ahead),
}

/// そのまま聞いている素材。位置はサンプル
struct Heard {
    pcm: Arc<Pcm>,
    at: i64,
    to: i64,
    /// 鳴り始めと終わりを、なめらかにする
    level: f64,
    off: bool,
}

/// 作るスレッドが、画面に見せるもの
#[derive(Default)]
struct Shared {
    marks: Mutex<VecDeque<Mark>>,
    playing: AtomicBool,
    /// 弾いて録っている間（溜める長さを、短いままにする）
    taking: AtomicBool,
    /// 作るのに掛かった時間の割合（1000 分の 1）
    load: AtomicU32,
    info: Mutex<Info>,
    /// そのまま聞いている素材: 始めたフレームと、素材の秒（始まり・終わり）
    heard: Mutex<Option<(u64, f64, f64)>>,
}

#[derive(Clone, Default)]
pub struct Info {
    pub meters: HashMap<String, Arc<Meter>>,
    pub lags: Vec<Lag>,
    /// 全体の遅れ（サンプル）
    pub latency: u32,
    /// エフェクトの下げ幅（トラック, エフェクトの番号, dB）
    pub reductions: Vec<(String, u32, f64)>,
}

pub struct Player {
    tx: Line,
    /// 次の `set_song` は、別の曲
    fresh: bool,
    /// 音源を全部作り直した回数（別の曲を開いた・サンプリングレートなどを変えた）
    renewed: u64,
    shared: Arc<Shared>,
    link: Arc<Link>,
    output: Option<Output>,
    /// 録音の間だけ使う、鳴った時刻の分かる出力
    timed: Option<Speaker>,
    /// その機器の名前
    timed_name: String,
    silent: Option<Arc<AtomicBool>>,
    bank: Bank,
    _guard: Guard,
    gm: Option<PathBuf>,
    volume: f32,
    ahead: Ahead,
    song: Arc<Song>,
    /// 音を出さない（自己テスト）
    mute: bool,
    settings: OutputSettings,
    /// わざと閉じている（機器の遅れを測っている間）
    shut: bool,
    /// 機器がないときに、最後に探した時刻
    looked: Instant,
    /// マスターの音を、もう 1 つの機器にも流す
    pub second: Second,
    /// 本体の窓（プラグインの画面を、その上に置く）
    pub window: usize,
}

impl Player {
    pub fn new(song: &Arc<Song>, gm: Option<PathBuf>, volume: f32, ahead: Ahead, mute: bool) -> Player {
        let (tx, rx) = channel();
        let shared: Arc<Shared> = Arc::default();
        let bank = Bank::new(song.settings.sample_rate, song.settings.audio_processing, gm.clone());
        bank.sync(song);
        let link = Arc::new(Link::new(song.settings.sample_rate, volume));
        let (s, b, l, first) = (shared.clone(), bank.clone(), link.clone(), song.clone());
        let maker = std::thread::Builder::new().name("sound-engine".into()).spawn(move || work(rx, s, b, l, first, ahead)).expect("thread");
        let tx = Line { tx, maker: maker.thread().clone() };
        let guard = bank.guard();
        let second = Second::new(if mute { Default::default() } else { second::Set::load() }, link.clone());
        let mut p = Player { tx, fresh: false, renewed: 0, shared, link, output: None, timed: None, timed_name: String::new(), silent: None, bank, _guard: guard, gm, volume, ahead, song: song.clone(), mute, settings: OutputSettings::load(), shut: false, looked: Instant::now(), second, window: 0 };
        p.open();
        p
    }

    /// 機器を離す（同じ機器を、ほかの形で開くとき）。`open` で戻す
    pub fn close(&mut self) {
        (self.output, self.timed, self.shut) = (None, None, true);
    }

    /// `close` で閉じたままか
    pub fn closed(&self) -> bool {
        self.shut
    }

    /// 機器を開く（選び直したとき・使えなくなったときも）
    pub fn open(&mut self) {
        (self.output, self.timed, self.shut) = (None, None, false);
        if let Some(s) = self.silent.take() {
            s.store(true, Relaxed);
        }
        let slot: Arc<Mutex<Option<Arc<Link>>>> = Arc::default();
        let volume = self.volume;
        let make = {
            let slot = slot.clone();
            move |rate: u32, channels: usize| -> output::Callback {
                let l = Arc::new(Link::new(rate, volume));
                *slot.lock().unwrap() = Some(l.clone());
                let mut r = Reader::new(l);
                Box::new(move |buf: &mut [f32]| r.fill(buf, channels))
            }
        };
        self.settings = OutputSettings::load();
        if !self.mute {
            let pref = Preference { rate: Some(self.song.settings.sample_rate), ..Default::default() };
            self.output = output::open(&self.settings, &pref, &make);
        }
        let link = match slot.lock().unwrap().take().filter(|_| self.output.is_some()) {
            Some(l) => l,
            None => {
                // 音の出る機器がない: 時計だけで進める
                let l = Arc::new(Link::new(self.song.settings.sample_rate, volume));
                let stop = Arc::new(AtomicBool::new(false));
                self.silent = Some(stop.clone());
                let mut r = Reader::new(l.clone());
                std::thread::Builder::new().name("silent-output".into()).spawn(move || {
                    // 本物の機器に渡すスレッドと同じように（CPU が混んでいるとき、ここが遅れると、途切れた回数が正しく数えられない）
                    lemonteavideo_media::cpu::pro_audio();
                    let (t, mut done) = (Instant::now(), 0u64);
                    let mut buf = Vec::new();
                    while !stop.load(Relaxed) {
                        let want = (t.elapsed().as_secs_f64() * r.link.rate as f64) as u64;
                        buf.resize((want - done).min(8192) as usize * 2, 0.0);
                        r.fill(&mut buf, 2);
                        done = want;
                        std::thread::sleep(Duration::from_millis(5));
                    }
                })
                .ok();
                l
            }
        };
        self.link = link.clone();
        self.second.follow(link.clone());
        self.tx.send(Cmd::Link(link)).ok();
    }

    /// 設定を変えたので開き直す（録音の間なら、終わってから。`close_timed` が、そのときの設定で開く）
    pub fn reopen(&mut self) {
        if self.timed.is_none() {
            self.open();
        }
    }

    /// 録音の間の出力に替える: 同じ機器を、鳴った時刻の分かる形（共有モードか、出力のプラグイン・ASIO）で開き直す。
    /// プラグインや ASIO で開けなければ、いつもの再生（`output::open`）と同じように、既定の機器の共有モードで流す（戻りは、その知らせ）
    pub fn open_timed(&mut self) -> Result<Option<String>, String> {
        if self.mute {
            return Err(tr!("音の出る機器がありません").into());
        }
        self.timed_name = self.output.take().map(|o| o.device_name).or_else(lemonteavideo_playback::output::default_device_name).unwrap_or_default();
        if let Some(s) = self.silent.take() {
            s.store(true, Relaxed);
        }
        let (rate, volume) = (self.song.settings.sample_rate, self.volume);
        let start = |device: &str| {
            let slot: Arc<Mutex<Option<Arc<Link>>>> = Arc::default();
            let put = slot.clone();
            let r = Speaker::live(device, rate, move |rate, channels| {
                let l = Arc::new(Link::new(rate, volume));
                *put.lock().unwrap() = Some(l.clone());
                let mut r = Reader::new(l);
                Box::new(move |buf: &mut [f32]| r.fill(buf, channels))
            });
            match (r, slot.lock().unwrap().take()) {
                (Ok(s), Some(l)) => Ok((s, l)),
                (r, _) => Err(r.err().unwrap_or_else(|| tr!("音声のスレッドが止まりました").into())),
            }
        };
        let mut note = None;
        let r = start(&self.device()).or_else(|e| {
            note = Some(match self.settings.mode {
                OutputMode::Asio => tf!("ASIO で開けなかったため、共有モードで鳴らしています: {e}"),
                OutputMode::Plugin => tf!("プラグインの出力で開けなかったため、共有モードで鳴らしています: {e}"),
                _ => return Err(e),
            });
            self.timed_name = output::default_device_name().unwrap_or_default();
            start("")
        });
        match r {
            Ok((s, l)) => {
                (self.timed, self.link) = (Some(s), l.clone());
                self.second.follow(l.clone());
                self.tx.send(Cmd::Link(l)).ok();
                Ok(note)
            }
            Err(e) => {
                self.open();
                Err(e)
            }
        }
    }

    /// 録音が終わったので、いつもの出力に戻す
    pub fn close_timed(&mut self) {
        if self.timed.is_some() {
            self.open();
        }
    }

    /// 録音の間に使う出力の機器（空なら Windows の既定）
    pub fn device(&self) -> String {
        self.settings.device.clone()
    }

    /// 録音の間の出力が使えなくなった
    pub fn timed_lost(&self) -> bool {
        self.timed.as_ref().is_some_and(Speaker::lost)
    }

    /// 録音の間に、音が途切れた回数
    pub fn breaks(&self) -> u64 {
        self.dropouts() + self.timed.as_ref().map_or(0, Speaker::breaks)
    }

    /// 曲の `at` サンプル目が鳴った時刻を答える時計（`open_timed` のあと、`roll` の前に作る）
    pub fn clock(&self, at: i64) -> Option<SongClock> {
        Some(SongClock { clock: self.timed.as_ref()?.clock(), link: self.link.clone(), shared: self.shared.clone(), at: at as f64, found: Default::default() })
    }

    /// 録音のために流す
    pub fn roll(&self, r: Roll) {
        self.shared.playing.store(true, Relaxed);
        self.tx.send(Cmd::Roll(r)).ok();
    }

    /// 機器が使えなくなっていたら開き直す（ときどき呼ぶ）。開き直したら true。動画編集で変えた設定に合わせるのは、窓が前に出ている（`front`）ときだけ
    /// （動画編集が、選んだばかりの ASIO のドライバーを開くところに、割り込まないように。1 つのアプリでしか使えないドライバーが多い）
    pub fn recover(&mut self, front: bool) -> bool {
        // 録音の間は、録音の方で見る
        if self.timed.is_some() || self.shut {
            return false;
        }
        if !self.mute {
            self.second.tick();
        }
        let changed = front && !self.mute && self.settings != OutputSettings::load();
        // 機器が 1 つもなければ、つながるのを待つ
        let back = !self.mute && self.output.is_none() && self.looked.elapsed() > Duration::from_secs(3) && {
            self.looked = Instant::now();
            !output::list_devices().is_empty()
        };
        let lost = changed || back || self.output.as_ref().is_some_and(Output::lost);
        if lost {
            self.open();
        }
        lost && self.output.is_some()
    }

    pub fn output(&self) -> Option<&Output> {
        self.output.as_ref()
    }

    /// 今鳴っている機器の名前と形式（録音の間の出力も）。音の出る機器がなければ None
    pub fn sounding(&self) -> Option<String> {
        let timed = || self.timed.as_ref().map(|s| format!("{} / {}", self.timed_name, lemonteavideo_playback::output::rate_label(s.rate)));
        self.output.as_ref().map(|o| format!("{} / {}", o.device_name, o.format)).or_else(timed)
    }

    /// 別の曲を開く（前の曲の音源や、手で動かした値を引き継がない）
    pub fn open_song(&mut self, song: &Arc<Song>) {
        self.fresh = true;
        self.renewed += 1;
        self.set_song(song);
    }

    pub fn renewed(&self) -> u64 {
        self.renewed
    }

    /// 曲を渡す（変わるたびに）
    pub fn set_song(&mut self, song: &Arc<Song>) {
        let (a, b) = (&self.song.settings, &song.settings);
        let other = a.sample_rate != b.sample_rate || a.audio_processing != b.audio_processing;
        let rate = a.sample_rate != b.sample_rate;
        self.song = song.clone();
        if other {
            self.renewed += 1;
            self.bank = Bank::new(b.sample_rate, b.audio_processing, self.gm.clone());
            self._guard = self.bank.guard();
            self.tx.send(Cmd::Bank(self.bank.clone())).ok();
        }
        self.bank.sync(song);
        if let Some(r) = self.bank.rack() {
            r.set_main(self.window);
        }
        self.tx.send(Cmd::Song(song.clone(), std::mem::take(&mut self.fresh))).ok();
        if rate && self.settings.mode.follows_rate() {
            self.open();
        }
    }

    pub fn bank(&self) -> &Bank {
        &self.bank
    }

    pub fn set_gm(&mut self, gm: Option<PathBuf>) {
        self.gm = gm.clone();
        self.bank.set_gm(gm);
        self.tx.send(Cmd::Song(self.song.clone(), false)).ok();
    }

    /// `from` は、始める所（サンプル。None なら今の所から）
    pub fn play(&self, on: bool, from: Option<i64>) {
        self.shared.playing.store(on, Relaxed);
        self.tx.send(Cmd::Play(on, from)).ok();
    }

    pub fn playing(&self) -> bool {
        self.shared.playing.load(Relaxed)
    }

    pub fn seek(&self, pos: i64) {
        self.tx.send(Cmd::Seek(pos)).ok();
    }

    /// 弾いて録っている間: 休んでいても、弾いてから聞こえるまでを短いままにする
    pub fn keep_short(&self, on: bool) {
        self.shared.taking.store(on, Relaxed);
    }

    /// 止まっている間に、位置だけを移す（鳴っている音は、そのまま）
    pub fn place(&self, pos: i64) {
        self.tx.send(Cmd::Place(pos)).ok();
    }

    pub fn cycle(&self, c: Option<(i64, i64)>) {
        self.tx.send(Cmd::Cycle(c)).ok();
    }

    pub fn hands(&self) -> Hands {
        Hands(self.tx.clone())
    }

    /// 画面の鍵盤などから、今すぐ鳴らす
    pub fn send(&self, track: &str, k: Kind) {
        self.tx.send(Cmd::Send(track.into(), k)).ok();
    }

    /// 歌の 1 音を、高さ `key` で鳴らし続ける（自分にだけ聞こえる）。None で離す
    pub fn hold(&self, h: Option<(Arc<Hold>, f64)>) {
        self.tx.send(Cmd::Hold(h)).ok();
    }

    /// 素材の範囲（秒）を、そのまま聞く（自分にだけ聞こえる）。None で止める
    pub fn listen(&self, h: Option<(Arc<Pcm>, f64, f64)>) {
        // 音を作る側が受け取るまでの間も、頭で待っていることにする（すぐにもう一度押しても、止められるように）
        *self.shared.heard.lock().unwrap() = h.as_ref().map(|(_, a, b)| (u64::MAX, *a, *b));
        self.tx.send(Cmd::Listen(h)).ok();
    }

    /// 今聞こえている、素材の秒
    pub fn listening(&self) -> Option<f64> {
        let (from, a, b) = (*self.shared.heard.lock().unwrap())?;
        let t = a + (self.heard() - from as f64).max(0.0) / self.link.rate as f64;
        (t < b).then_some(t)
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// 聞く音量（倍率）
    pub fn set_volume(&mut self, v: f32) {
        self.volume = v;
        self.link.volume.store(v.to_bits(), Relaxed);
    }

    pub fn set_ahead(&mut self, a: Ahead) {
        self.ahead = a;
        self.tx.send(Cmd::Ahead(a)).ok();
    }

    /// 今聞こえている所（曲の頭からのサンプル）。まだ作り始めていなければ None
    pub fn position(&self) -> Option<f64> {
        let at = self.heard();
        let m = self.shared.marks.lock().unwrap();
        let i = m.partition_point(|m| m.frame as f64 <= at);
        let k = m.get(i.max(1) - 1)?;
        Some(k.pos + (at - k.frame as f64).max(0.0) * k.step)
    }

    /// 作るのに掛かっている時間の割合（1 = 間に合うぎりぎり）
    pub fn load(&self) -> f32 {
        self.shared.load.load(Relaxed) as f32 / 1000.0
    }

    /// 音が足りなくなった回数
    pub fn dropouts(&self) -> u64 {
        self.link.short.load(Relaxed)
    }

    pub fn info(&self) -> Info {
        self.shared.info.lock().unwrap().clone()
    }

    /// 先に作って溜める長さ（ミリ秒）
    pub fn ahead_ms(&self) -> f64 {
        self.link.want() as f64 / self.link.rate as f64 * 1000.0
    }

    /// 今、耳に届いているフレームの番号
    fn heard(&self) -> f64 {
        // （出力の遅れは、途中で変わることもあるので、聞かれるたびに）
        self.link.late.store(self.latency_frames(), Relaxed);
        self.link.told.store(self.output.as_ref().map(Output::latency_frames).or(self.timed.as_ref().map(Speaker::latency_frames)).unwrap_or(0), Relaxed);
        self.link.heard()
    }

    /// 渡した音が聞こえるまで（フレーム）。録音の間の共有モードでは 0（録った音の位置は、機器の時計で合わせる）
    fn latency_frames(&self) -> u32 {
        self.output.as_ref().map(Output::delay_frames).or(self.timed.as_ref().map(Speaker::latency_frames)).unwrap_or(0)
    }

    /// 溜めている分と機器の遅れを合わせた、弾いてから聞こえるまでの長さ（ミリ秒）の目安
    pub fn output_ms(&self) -> f64 {
        let told = self.latency_frames();
        // （録音の間の共有モードは、60 ms を溜める）
        let device = if told == 0 && self.timed.is_some() { 60.0 } else { told as f64 / self.link.rate as f64 * 1000.0 };
        self.ahead_ms() + device
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(s) = &self.silent {
            s.store(true, Relaxed);
        }
    }
}

fn work(rx: Receiver<Cmd>, shared: Arc<Shared>, bank: Bank, link: Arc<Link>, song: Arc<Song>, ahead: Ahead) {
    use lemonteavideo_media::cpu::{Priority, allowed_count, set_priority, this_thread};
    let cores = allowed_count();
    // 映像の読み込み（スライサーの 8K の動画など）が CPU を使い切っても、音が途切れないように。CPU が 1 つだけなら、作るのが間に合わない重い曲で、
    // 画面まで止まらないように控えめに
    let p = if cores > 1 { Priority::Audio } else { Priority::High };
    let first = move || set_priority(this_thread(), p);
    first();
    let mut m = Maker::new(shared, bank, link, song, ahead);
    // このスレッドと合わせて、CPU の数より 1 つ少ない数まで（画面の分を残す）
    m.team(Team::new(cores.saturating_sub(2).min(11), first));
    m.run(rx)
}

/// 作るスレッドの中身
struct Maker {
    shared: Arc<Shared>,
    bank: Bank,
    link: Arc<Link>,
    song: Arc<Song>,
    ahead: Ahead,
    engine: Engine,
    team: Option<Arc<Team>>,
    seen: u64,
    /// 曲のサンプリングレート → 機器の
    convert: Option<[Resampler; 2]>,
    buf: [Vec<f64>; LANES],
    /// 鳴らし続けている歌の音（離して、消えていく途中のものも）
    holds: Vec<Holding>,
    heard: Vec<Heard>,
    /// 録り始めるまでの間
    lead: Option<Lead>,
    /// 音が出ていないまま作った長さ（秒）。止まっていて静かなら、作るのを休む
    quiet: f64,
    told: Instant,
    /// 最後に弾いた時刻と、弾いている間に足りなくなったので増やした長さ（ミリ秒）、足りなくなった回数の、前に見たもの
    played: Option<Instant>,
    more: f64,
    shorts: u64,
    /// 最後に足りなくなった（か、増やした長さを減らした）時刻
    calm: Instant,
    /// 音を作っている間は、短い待ちを細かく
    fine: Option<Fine>,
    /// 休まずに作り続けている: いつからか、と、前に少し空けた時刻
    behind: Option<[Instant; 2]>,
}

/// 弾くのをやめてから、溜める長さを戻すまで（秒）
const LIVE: f32 = 10.0;
/// 弾かなくなって、これだけたつごとに（秒）、増やした長さを少し減らす
const CALM: f32 = 20.0;

impl Maker {
    fn new(shared: Arc<Shared>, bank: Bank, link: Arc<Link>, song: Arc<Song>, ahead: Ahead) -> Maker {
        let engine = Engine::new(bank.rate() as f64, bank.processing());
        let mut m = Maker { shared, bank, link, song, ahead, engine, team: None, seen: 0, convert: None, buf: std::array::from_fn(|_| vec![0.0; STEP]), holds: Vec::new(), heard: Vec::new(), lead: None, quiet: 0.0, told: Instant::now(), played: None, more: 0.0, shorts: 0, calm: Instant::now(), fine: None, behind: None };
        m.refresh();
        m.relink();
        m
    }

    /// トラックを同時に計算するスレッドの組
    fn team(&mut self, t: Team) {
        let t = Arc::new(t);
        self.engine.set_team(t.clone());
        self.team = Some(t);
    }

    /// 曲・音源を渡し直す
    fn refresh(&mut self) {
        self.seen = self.bank.version();
        let old = self.engine.map().clone();
        self.engine.set_song(&self.song, &self.bank.view(&self.song));
        let new = self.engine.map();
        if old != *new {
            // テンポが変わると、同じ拍のサンプルの位置も変わる: 先に作って溜めた分の目印も直す
            let rate = self.engine.rate();
            self.shared.marks.lock().unwrap().iter_mut().for_each(|m| m.pos = new.secs(old.tick(m.pos / rate)) * rate);
        }
        let mut i = self.shared.info.lock().unwrap();
        (i.meters, i.lags, i.latency) = (self.engine.meters().clone(), self.engine.lags(), self.engine.latency());
        self.quiet = 0.0;
    }

    fn relink(&mut self) {
        self.link.maker.set(std::thread::current()).ok();
        let (a, b) = (self.engine.rate() as u32, self.link.rate);
        self.convert = (a != b).then(|| [Resampler::quick(a, b), Resampler::quick(a, b)]);
        self.shared.marks.lock().unwrap().clear();
        self.link.busy.store(self.engine.playing(), Relaxed);
    }

    /// 今すぐ鳴らす
    fn strike(&mut self, track: &str, k: Kind) {
        self.engine.send(track, k);
        // 止まっているときは、溜めた無音を待たずに鳴らす（短ければ、そのまま。続けて弾いたときと、早さが変わらないように）
        if !self.engine.playing() && self.quiet > 0.2 {
            let have = self.link.waiting();
            if have > self.link.rate as u64 / 40 {
                self.flush();
            } else if have < self.link.ask.load(Relaxed) {
                // 作るのを休んでいた: 機器が 1 回に取りに来る分が溜まるまで待つ（すぐに溜まる）
                self.link.hold.store(true, Release);
            }
        }
        self.quiet = 0.0;
    }

    /// 弾いている間か（弾いて録っている間は、休んでいても）
    fn live(&self) -> bool {
        self.shared.taking.load(Relaxed) || self.played.is_some_and(|t| t.elapsed().as_secs_f32() < LIVE)
    }

    /// 今、溜めておく長さ（ミリ秒）
    fn room(&mut self) -> f64 {
        let live = self.live();
        let short = self.link.short.load(Relaxed);
        // 短くしたせいで足りなくなったら、少しずつ長くする。弾いていない間に、また短く（弾いている間に戻すと、そのたびに途切れる）
        if live {
            self.calm = Instant::now();
            if short > self.shorts {
                self.more = (self.more + 8.0).min(self.ahead.ms() - self.ahead.live_ms());
            }
        } else if self.more > 0.0 && self.calm.elapsed().as_secs_f32() > CALM {
            (self.more, self.calm) = ((self.more - 4.0).max(0.0), Instant::now());
        }
        self.shorts = short;
        if live { (self.ahead.live_ms() + self.more).min(self.ahead.ms()) } else { self.ahead.ms() }
    }

    /// 溜めた音を捨てて、すぐ次の音に移る
    fn flush(&mut self) {
        self.link.hold.store(true, Release);
        self.link.skip.store(self.link.tail.load(Relaxed), Release);
        self.quiet = 0.0;
    }

    /// 今聞こえている、曲の位置
    fn heard(&self) -> Option<i64> {
        let at = self.link.heard();
        let m = self.shared.marks.lock().unwrap();
        let k = m.get(m.partition_point(|m| m.frame as f64 <= at).max(1) - 1)?;
        Some((k.pos + (at - k.frame as f64).max(0.0) * k.step).round() as i64)
    }

    fn command(&mut self, c: Cmd) {
        match c {
            Cmd::Bank(b) => {
                let (pos, on) = (self.engine.pos() as f64 / self.engine.rate(), self.engine.playing());
                self.engine = Engine::new(b.rate() as f64, b.processing());
                if let Some(t) = &self.team {
                    self.engine.set_team(t.clone());
                }
                self.engine.seek((pos * b.rate() as f64).round() as i64);
                self.engine.play(on);
                self.bank = b;
                self.relink();
            }
            Cmd::Song(s, fresh) => {
                if fresh {
                    self.engine.forget();
                }
                self.song = s;
                self.refresh();
            }
            Cmd::Link(l) => {
                self.link = l;
                self.relink();
            }
            Cmd::Play(on, from) => {
                // 止めたら、聞こえていた所に止まる
                let at = from.or_else(|| if on { None } else { self.heard() });
                self.lead = None;
                if !on {
                    self.engine.play(false);
                }
                if let Some(p) = at {
                    self.engine.seek(p.max(0));
                }
                self.engine.play(on);
                self.link.busy.store(on, Relaxed);
                self.flush();
            }
            Cmd::Roll(r) => {
                self.engine.play(false);
                let start = if r.song { r.from.clamp(0, r.at) } else { r.at };
                // 曲は、1 回に作る長さの切れ目で始める（始まりの前を、その分だけ長くする）
                let wait = start - r.from.min(start);
                let from = start - (wait + STEP as i64 - 1) / STEP as i64 * STEP as i64;
                // メトロノームが鳴っていれば、曲を流している間のカウントは、そちらに任せる
                let own = self.song.cue.click.on;
                self.lead = Some(Lead { at: from, start, until: r.at, clicks: r.clicks.into_iter().filter(|c| !(own && c.0 >= start)).collect(), on: Vec::new() });
                self.engine.seek(start);
                self.engine.play(from == start);
                self.link.busy.store(true, Relaxed);
                self.flush();
            }
            Cmd::Seek(p) => {
                self.engine.seek(p.max(0));
                self.flush();
            }
            Cmd::Place(p) => {
                self.engine.place(p.max(0));
                // 休んでいても、新しい位置を知らせる（静かにしていたことは、忘れない。次に鳴らすとき、溜めた無音を捨てて、すぐ鳴らせるように）
                self.quiet = self.quiet.min(2.0);
            }
            Cmd::Cycle(c) => self.engine.set_cycle(c),
            Cmd::Send(t, k) => self.strike(&t, k),
            Cmd::Live(t, k) => {
                self.played = Some(Instant::now());
                self.strike(&t, k);
            }
            Cmd::Hold(h) => {
                let same = h.as_ref().and_then(|(h, _)| self.holds.iter().rposition(|x| x.same(h)));
                for (i, x) in self.holds.iter_mut().enumerate() {
                    if Some(i) != same {
                        x.stop();
                    }
                }
                let Some((hold, key)) = h else { return };
                match same {
                    Some(i) => self.holds[i].set(key),
                    None => self.holds.push(Holding::new(hold, key)),
                }
                if !self.engine.playing() && self.quiet > 0.2 {
                    self.flush();
                }
                self.quiet = 0.0;
            }
            Cmd::Listen(h) => {
                self.heard.iter_mut().for_each(|h| h.off = true);
                let Some((pcm, a, b)) = h else {
                    // 鳴らし始めるのと入れ違いになっても、鳴っていることにしない
                    *self.shared.heard.lock().unwrap() = None;
                    return;
                };
                let at = |s: f64| (s * pcm.rate as f64).round() as i64;
                let h = Heard { at: at(a), to: at(b), pcm, level: 0.0, off: false };
                if !self.engine.playing() && self.quiet > 0.2 {
                    self.flush();
                }
                self.quiet = 0.0;
                *self.shared.heard.lock().unwrap() = Some((self.link.tail.load(Relaxed), a, b));
                self.heard.push(h);
            }
            Cmd::Ahead(a) => (self.ahead, self.more) = (a, 0.0),
        }
    }

    fn make(&mut self) {
        let t = Instant::now();
        if self.lead.as_ref().is_some_and(|l| l.at == l.start) && !self.engine.playing() {
            self.engine.play(true);
        }
        // 曲の頭より前か、曲を流さないカウントの間
        let waiting = !self.engine.playing() && self.lead.is_some();
        let pos = if waiting { self.lead.as_ref().map_or(0, |l| l.at) } else { self.engine.pos() };
        let [a, b, c, d] = &mut self.buf;
        self.engine.process(Out { master: [a, b], cue: [c, d] });
        if !self.holds.is_empty() {
            let mut x = [0f64; STEP];
            self.holds.retain_mut(|h| h.add(&mut x));
            for b in &mut self.buf[2..] {
                b.iter_mut().zip(&x).for_each(|(b, x)| *b += x);
            }
        }
        self.listen();
        self.count(pos, waiting);
        let loud = self.buf.iter().any(|x| x.iter().any(|v| v.abs() > 1e-7));
        let step = if self.engine.playing() || waiting { self.engine.rate() / self.link.rate as f64 } else { 0.0 };
        // サンプリングレートを変えるときは、先の分が届くまで作れない
        let held = self.convert.as_ref().map_or(0, |c| c[0].wait());
        {
            // 今聞こえている所から（渡したあと、出力の遅れの分だけ待って聞こえる）
            let heard = self.link.from.load(Relaxed).saturating_sub(self.link.late.load(Relaxed) as u64);
            let mut m = self.shared.marks.lock().unwrap();
            while m.len() > 2 && m[1].frame < heard {
                m.pop_front();
            }
            m.push_back(Mark { frame: self.link.tail.load(Relaxed), pos: pos as f64 - if step > 0.0 { self.engine.latency() as f64 + held as f64 } else { 0.0 }, step });
        }
        match &mut self.convert {
            None => self.link.push(std::array::from_fn(|c| &self.buf[c][..])),
            Some([m, q]) => {
                let (mut x, mut y) = ([vec![], vec![]], [vec![], vec![]]);
                m.push([&self.buf[0], &self.buf[1]], &mut x);
                q.push([&self.buf[2], &self.buf[3]], &mut y);
                self.link.push([&x[0], &x[1], &y[0], &y[1]]);
            }
        }
        self.let_go();
        let secs = STEP as f64 / self.engine.rate();
        self.quiet = if loud || self.engine.playing() || waiting { 0.0 } else { self.quiet + secs };
        let used = (t.elapsed().as_secs_f64() / secs * 1000.0) as u32;
        // 上がるときはすぐ、下がるときはゆっくり
        let old = self.shared.load.load(Relaxed);
        self.shared.load.store(used.max((old * 63 + used) / 64), Relaxed);
    }

    /// 鳴らし始めは、機器が何回か取りに来る分が溜まってから（取りに来る長さは変わることがあるので、作ったときだけでなく、待つ間も見る）
    fn let_go(&self) {
        let l = &self.link;
        if l.hold.load(Relaxed) {
            let ask = l.ask.load(Relaxed);
            let enough = if l.busy.load(Relaxed) {
                (l.rate as u64 * 3 / 100).max(ask * 3 / 2)
            } else if l.live.load(Relaxed) {
                ask + STEP as u64 / 2
            } else {
                STEP as u64
            };
            if l.waiting() >= enough.min(l.want()) {
                l.hold.store(false, Release);
            }
        }
    }

    /// 聞いている素材を、自分だけの音に足す
    fn listen(&mut self) {
        let mut x = [[0f64; STEP]; 2];
        self.heard.retain_mut(|h| {
            for (c, x) in x.iter_mut().enumerate() {
                h.pcm.read(c, h.at, x);
            }
            for i in 0..STEP {
                let to = if h.off || h.at + i as i64 >= h.to { 0.0 } else { 1.0 };
                h.level += (to - h.level) * 0.01;
                self.buf[2][i] += x[0][i] * h.level;
                self.buf[3][i] += x[1][i] * h.level;
            }
            h.at += STEP as i64;
            (!h.off && h.at < h.to) || h.level > 1e-4
        });
    }

    /// カウントの音を、自分だけの音に足す（曲と同じだけ遅らせる）
    fn count(&mut self, pos: i64, waiting: bool) {
        let Some(l) = &mut self.lead else { return };
        let (rate, late) = (self.engine.rate(), self.engine.latency() as i64);
        let gain = 10f64.powf(self.song.cue.click.gain_db / 20.0);
        while let Some((at, head)) = l.clicks.front().copied().filter(|c| c.0 < pos + STEP as i64) {
            l.clicks.pop_front();
            l.on.push((pos - at - late, if head { 1760.0 } else { 1175.0 }, if head { 1.0 } else { 0.7 } * gain));
        }
        for (age, hz, g) in &mut l.on {
            for i in 0..STEP {
                if *age >= 0 {
                    let s = *age as f64 / rate;
                    let v = (std::f64::consts::TAU * *hz * s).sin() * (-s * 90.0).exp() * *g * 0.8;
                    self.buf[2][i] += v;
                    self.buf[3][i] += v;
                }
                *age += 1;
            }
        }
        l.on.retain(|x| x.0 < (rate * 0.12) as i64);
        if waiting {
            l.at += STEP as i64;
        }
        if pos >= l.until && l.clicks.is_empty() && l.on.is_empty() {
            self.lead = None;
        }
    }

    /// 足りなければ、1 回分を作る。足りていれば、次に見るまでの長さ（ミリ秒）
    fn turn(&mut self) -> Option<u64> {
        let room = self.room() as f32;
        self.link.room.store(room.to_bits(), Relaxed);
        // 止まっていて、しばらく静かなら作らない（プラグインの画面が開いていれば、画面の鍵盤や試しの音が鳴るように、続ける）
        let rest = self.quiet > 3.0 && self.heard.is_empty() && !self.bank.rack().is_some_and(|r| r.any_open());
        if rest != self.fine.is_none() {
            self.fine = (!rest).then(Fine::new);
        }
        self.link.live.store(!rest && self.live(), Relaxed);
        self.let_go();
        let (want, have) = (self.link.want(), self.link.waiting());
        if have < want.max(STEP as u64) && !rest {
            self.make();
            return None;
        }
        Some(if rest { 20 } else { ((have - want.min(have)) as f64 / self.link.rate as f64 * 1000.0).clamp(1.0, 10.0) as u64 })
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        lemonteavideo_media::cpu::place_thread_once(lemonteavideo_media::cpu::Work::Foreground);
        loop {
            loop {
                match rx.try_recv() {
                    Ok(c) => self.command(c),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(_) => return,
                }
            }
            if self.bank.version() != self.seen {
                self.refresh();
            }
            if self.told.elapsed() > Duration::from_millis(33) {
                self.told = Instant::now();
                let r: Vec<(String, u32, f64)> = self.song.tracks.iter().map(|t| (t.id.as_str(), &t.channel)).chain([("master", &*self.song.master)]).flat_map(|(id, c)| c.inserts.iter().filter(|i| i.on).map(move |i| (id, i.id))).filter_map(|(t, i)| Some((t.to_string(), i, self.engine.reduction(t, i)?))).collect();
                self.shared.info.lock().unwrap().reductions = r;
            }
            let Some(ms) = self.turn() else {
                // 重すぎて追いつかない曲: 使える CPU が少ないと（絞られている・2 つ開いているなど）画面まで止まるので、ときどき少しだけ空ける
                let now = Instant::now();
                let [since, last] = self.behind.get_or_insert([now; 2]);
                if now - *since > Duration::from_millis(500) && now - *last > Duration::from_millis(30) {
                    std::thread::sleep(Duration::from_millis(1));
                    *last = Instant::now();
                }
                continue;
            };
            self.behind = None;
            // 機器が取ったとき・命令が来たときは、すぐに起こされる
            std::thread::park_timeout(Duration::from_millis(ms));
        }
    }
}

/// 音声の内部処理の説明
pub fn processing_tip(p: Processing) -> &'static str {
    match p {
        Processing::Float32 => tr!("トラック・エフェクト・バス・マスターの間を流れる音を 32-bit float で持ちます (はじめの値)。軽く動きます"),
        Processing::Float64 => tr!("トラック・エフェクト・バス・マスターの間を流れる音を 64-bit float で持ちます。64-bit float の素材もそのままの精度で読み、64-bit float の WAV と AIFF に書き出せます。メモリと CPU を多く使います"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::model::{Click, Cue, Source, Track};
    use lemonteavideo_song::{Clip, Editor, Note, Op, TICKS};

    fn wait(f: impl Fn() -> bool, what: &str) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn plays_seeks_and_stops() {
        let mut e = Editor::new(Song::default());
        let t = Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, clips: vec![Arc::new(Clip::notes(0, TICKS * 400, vec![Note::new(0, TICKS * 400, 60, 100)]))], ..Default::default() };
        let id = e.apply(Op::AddTrack { track: t, index: None }).unwrap().created[0].clone();
        e.apply(Op::SetCue { cue: Cue { click: Click { on: true, ..Default::default() }, ..Default::default() } }).unwrap();
        let mut p = Player::new(e.song(), None, 0.5, Ahead::Normal, true);
        assert!(!p.playing());
        p.play(true, Some(48000));
        wait(|| p.position().is_some_and(|x| x > 48000.0 + 9600.0), "進む");
        let peak = || p.info().meters.get(&id).map_or(0.0, |m| m.take()[0]);
        wait(|| peak() > 0.01, "鳴る");
        // 進む速さは、時計と合う
        let (a, t0) = (p.position().unwrap(), Instant::now());
        std::thread::sleep(Duration::from_millis(400));
        let (b, dt) = (p.position().unwrap(), t0.elapsed().as_secs_f64());
        assert!(((b - a) / 48000.0 - dt).abs() < 0.05, "{} {dt}", (b - a) / 48000.0);
        p.seek(480_000);
        wait(|| p.position().is_some_and(|x| (480_000.0..520_000.0).contains(&x)), "移る");
        p.play(false, None);
        std::thread::sleep(Duration::from_millis(100));
        let a = p.position().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(p.position().unwrap() == a && a >= 480_000.0, "止まった所にいる: {a}");
        // サンプリングレートと内部処理を変えても、続けて使える
        let mut s = (**e.song()).clone();
        (s.settings.sample_rate, s.settings.audio_processing) = (96000, Processing::Float64);
        p.set_song(&Arc::new(s));
        p.play(true, Some(0));
        p.info().meters.values().for_each(|m| { m.take(); });
        wait(|| p.info().meters.get(&id).map_or(0.0, |m| m.take()[0]) > 0.01, "鳴る (96 kHz・64-bit)");
        assert_eq!(p.bank().rate(), 96000);
    }

    /// 1 回に取りに来る分が、溜めておく長さより長い機器（バッファの大きな ASIO のドライバーなど）でも、途切れない
    #[test]
    fn keeps_up_with_a_large_buffer() {
        let song: Arc<Song> = Arc::default();
        let l = Arc::new(Link::new(48000, 0.5));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, song.settings.audio_processing, None), l.clone(), song, Ahead::Quick);
        m.command(Cmd::Play(true, Some(0)));
        // 機器の代わりに、4096 フレームずつ取りに来る。その間に、作る側は「足りている」と言うまで作る
        let (mut r, mut b) = (Reader::new(l.clone()), vec![0.0; 8192]);
        for _ in 0..40 {
            while m.turn().is_none() {}
            r.fill(&mut b, 2);
        }
        // （はじめの 1 回は、取りに来る長さが、まだ分からない）
        assert!(l.short.load(Relaxed) <= 1, "{} 回", l.short.load(Relaxed));
        assert!((4096..4800).contains(&l.want()), "{}", l.want());
    }

    /// ときどき 2 回分をまとめて取りに来る機器でも、途切れるのは、はじめの 1 回だけ。来なくなったら、また短くする
    #[test]
    fn a_device_that_takes_two_at_once_breaks_only_once() {
        let song: Arc<Song> = Arc::default();
        let l = Arc::new(Link::new(48000, 0.5));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, song.settings.audio_processing, None), l.clone(), song, Ahead::Quick);
        let (mut r, mut b) = (Reader::new(l.clone()), vec![0.0; 2112]);
        let mut take = |r: &mut Reader, m: &mut Maker, n: usize| {
            while m.turn().is_none() {}
            r.fill(&mut b[..n * 2], 2);
            l.want()
        };
        // 開いてすぐの、バッファ全部
        take(&mut r, &mut m, 1056);
        m.command(Cmd::Play(true, Some(0)));
        for _ in 0..20 {
            take(&mut r, &mut m, 480);
        }
        assert_eq!((l.want(), l.short.load(Relaxed)), (608, 0));
        for i in 0..100 {
            take(&mut r, &mut m, if i % 7 == 0 { 960 } else { 480 });
        }
        assert_eq!((l.want(), l.short.load(Relaxed)), (1088, 1));
        // 覚えておくのは、`KEEP` から、その 2 倍まで
        r.since -= KEEP + Duration::from_secs(1);
        assert_eq!(take(&mut r, &mut m, 480), 1088);
        r.since -= KEEP + Duration::from_secs(1);
        assert_eq!(take(&mut r, &mut m, 480), 608);
        // とても長く取りに来ても、覚えるのは 50 ms 分まで
        r.fill(&mut vec![0.0; 9600 * 2], 2);
        assert_eq!(l.want(), 9728);
        assert_eq!(take(&mut r, &mut m, 480), 2528);
    }

    /// MIDI で弾いている間だけ、溜める長さを短くする。足りなくなったら、止まっていても長くする
    #[test]
    fn playing_by_hand_is_quick_but_not_broken() {
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let l = Arc::new(Link::new(48000, 0.5));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, e.song().settings.audio_processing, None), l.clone(), e.song().clone(), Ahead::Normal);
        let (mut r, mut b) = (Reader::new(l.clone()), vec![0.0; 960]);
        let mut run = |m: &mut Maker, n: usize, slow: bool| {
            for i in 0..n {
                // 作る側が、ときどき遅れる
                for _ in 0..if slow && i % 5 == 0 { 5 } else { 1 } {
                    r.fill(&mut b, 2);
                }
                while m.turn().is_none() {}
            }
        };
        // 画面の鍵盤では、前の長さのまま
        m.command(Cmd::Send(t.clone(), Kind::press(u32::MAX, 60, 0.8)));
        run(&mut m, 20, true);
        assert_eq!((l.want(), l.short.load(Relaxed)), (2400, 0));
        m.command(Cmd::Live(t.clone(), Kind::press(u32::MAX - 1, 64, 0.8)));
        run(&mut m, 20, false);
        assert_eq!((l.want(), l.short.load(Relaxed)), (960, 0));
        run(&mut m, 40, true);
        assert!(l.short.load(Relaxed) > 0 && l.want() > 1500, "{} {}", l.short.load(Relaxed), l.want());
        // 増やすのは、もとの長さまで。弾いている間は減らさず、弾かなくなってしばらくしたら、少しずつ戻す
        run(&mut m, 200, true);
        assert_eq!((l.want(), m.more), (2400, 30.0));
        m.calm -= Duration::from_secs(CALM as u64 + 1);
        m.turn();
        m.played = Some(Instant::now() - Duration::from_secs(LIVE as u64 + 1));
        m.turn();
        assert_eq!(m.more, 30.0);
        m.calm -= Duration::from_secs(CALM as u64 + 1);
        m.turn();
        assert_eq!(m.more, 26.0);
    }

    /// 機器が取ったとき・命令を送ったときは、作る側を、時間を待たずに起こす
    #[test]
    fn taking_wakes_the_maker() {
        let l = Arc::new(Link::new(48000, 0.5));
        let mut r = Reader::new(l.clone());
        let (tx, rx) = channel();
        // 起こされるまで待ち、待った長さを返す
        let doze = {
            let l = l.clone();
            std::thread::spawn(move || {
                l.maker.set(std::thread::current()).ok();
                let mut out = Vec::new();
                for _ in 0..3 {
                    let t = Instant::now();
                    tx.send(()).unwrap();
                    std::thread::park_timeout(Duration::from_secs(20));
                    out.push(t.elapsed().as_secs_f64());
                }
                out
            })
        };
        let mut b = vec![0.0; 960];
        // 溜まる前（`hold`）と、溜めた音を取ったとき
        rx.recv().unwrap();
        l.hold.store(true, Release);
        r.fill(&mut b, 2);
        rx.recv().unwrap();
        l.hold.store(false, Release);
        l.push([&[0.5; 480][..]; LANES]);
        r.fill(&mut b, 2);
        // 何も溜まっていなければ（休んでいる間）、起こさない。命令なら起こす
        rx.recv().unwrap();
        r.fill(&mut b, 2);
        std::thread::sleep(Duration::from_millis(100));
        let (tx, _rx) = channel();
        Line { tx, maker: doze.thread().clone() }.send(Cmd::Cycle(None)).unwrap();
        let v = doze.join().unwrap();
        assert!(v.iter().all(|t| *t < 10.0) && v[2] > 0.05, "{v:?}");
    }

    /// 休んでいる間（20 ms おきに見るだけ）でも、命令を送れば、すぐに動く。新しい出力にも、起こす相手が伝わる
    #[test]
    fn a_command_wakes_the_maker() {
        let (tx, rx) = channel();
        let t = std::thread::spawn(move || {
            let song: Arc<Song> = Arc::default();
            let mut m = Maker::new(Arc::default(), Bank::new(48000, song.settings.audio_processing, None), Arc::new(Link::new(48000, 0.5)), song, Ahead::Normal);
            m.quiet = 10.0;
            m.run(rx);
        });
        let line = Line { tx, maker: t.thread().clone() };
        // 動いたすぐあとに次を送るので、時間だけで見ていれば、毎回 20 ms かかる。混んだ仮想マシンでは、起こしてもしばらく動けないことがあるので、
        // 20 回を 1 組として、すぐに動いた組が 1 つ出るまで試す
        let quick = |_| (0..20).filter(|_| {
            let (l, t) = (Arc::new(Link::new(48000, 0.5)), Instant::now());
            line.send(Cmd::Link(l.clone())).unwrap();
            while l.maker.get().is_none() {
                assert!(t.elapsed() < Duration::from_secs(5), "伝わらない");
                std::thread::yield_now();
            }
            t.elapsed() < Duration::from_millis(10)
        }).count() >= 5;
        assert!((0..15).any(quick), "どの組も、すぐに動かない");
        drop(line);
        t.join().unwrap();
    }

    /// 休んでいたところから弾き始めても、足りなくなったことにしない
    #[test]
    fn the_first_note_after_a_rest_is_whole() {
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let l = Arc::new(Link::new(48000, 0.5));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, e.song().settings.audio_processing, None), l.clone(), e.song().clone(), Ahead::Normal);
        let (mut r, mut b) = (Reader::new(l.clone()), vec![0.0; 960]);
        for round in 0..4u32 {
            m.quiet = 10.0;
            for _ in 0..12 {
                m.turn();
                r.fill(&mut b, 2);
            }
            assert!(l.waiting() == 0 && b.iter().all(|v| *v == 0.0), "休んでいる");
            m.command(Cmd::Live(t.clone(), Kind::press(u32::MAX - round, 64, 0.8)));
            // 作り始めたところで、機器が取りに来る
            m.turn();
            r.fill(&mut b, 2);
            while m.turn().is_none() {}
            r.fill(&mut b, 2);
            assert!(b.iter().any(|v| v.abs() > 0.01), "{round}: すぐに鳴る");
            m.command(Cmd::Live(t.clone(), Kind::Off { note: u32::MAX - round, key: 64 }));
            for _ in 0..40 {
                while m.turn().is_none() {}
                r.fill(&mut b, 2);
            }
        }
        assert_eq!((l.short.load(Relaxed), m.more), (0, 0.0));
    }

    /// 取りに来る長さが、溜めている途中で短くなっても、鳴り始める
    #[test]
    fn starts_even_if_the_device_changes_its_mind() {
        let song: Arc<Song> = Arc::default();
        let l = Arc::new(Link::new(48000, 0.5));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, song.settings.audio_processing, None), l.clone(), song, Ahead::Quick);
        m.command(Cmd::Play(true, Some(0)));
        for ask in [960, 1024, 4096] {
            for n in 0..20 {
                l.ask.store(ask, Relaxed);
                m.command(Cmd::Seek(0));
                assert!(l.hold.load(Relaxed));
                (0..n).for_each(|_| _ = m.turn());
                l.ask.store(ask / 2, Relaxed);
                while m.turn().is_none() {}
                assert!(!l.hold.load(Relaxed), "{ask} {n}");
            }
        }
    }

    /// ASIO で開けなければ、録音の間も、既定の機器で流して、わけを知らせる
    #[cfg(windows)]
    #[test]
    fn recording_does_not_need_the_driver() {
        let mut p = Player::new(&Arc::default(), None, 0.5, Ahead::Normal, true);
        (p.mute, p.settings) = (false, OutputSettings { mode: OutputMode::Asio, device: "asio:fake:init=0".into() });
        match p.open_timed() {
            Ok(w) => assert!(w.is_some_and(|w| w.contains("ASIO")) && p.timed.is_some()),
            // 音の出る機器が 1 つもない PC
            Err(_) => assert!(output::list_devices().is_empty()),
        }
    }

    /// 出力の遅れの分だけ前の所が、今聞こえている所
    #[test]
    fn the_position_waits_for_the_output() {
        let mut p = Player::new(&Arc::default(), None, 0.5, Ahead::Normal, true);
        p.silent.take().unwrap().store(true, Relaxed);
        let l = Arc::new(Link::new(48000, 0.5));
        l.late.store(9600, Relaxed);
        p.link = l.clone();
        p.tx.send(Cmd::Link(l.clone())).unwrap();
        let (over, l2) = (Arc::new(AtomicBool::new(false)), l.clone());
        let o = over.clone();
        let device = std::thread::spawn(move || {
            let (mut r, t0, mut b, mut n) = (Reader::new(l2), Instant::now(), vec![0.0; 960], 0);
            while !o.load(Relaxed) {
                std::thread::sleep((t0 + Duration::from_millis(n * 10)).saturating_duration_since(Instant::now()));
                r.fill(&mut b, 2);
                n += 1;
            }
        });
        p.play(true, Some(0));
        std::thread::sleep(Duration::from_millis(900));
        // 止めた所は、渡した所より、遅れの分だけ手前（曲の頭は、流し始めの番号の所）
        let (given, begin) = (l.head.load(Relaxed), p.shared.marks.lock().unwrap().iter().find(|m| m.step > 0.0).map(|m| m.frame as f64 - m.pos).unwrap());
        p.play(false, None);
        wait(|| p.shared.marks.lock().unwrap().back().is_some_and(|m| m.step == 0.0), "止まる");
        let at = p.shared.marks.lock().unwrap().back().unwrap().pos + begin;
        over.store(true, Relaxed);
        device.join().unwrap();
        assert!((5000.0..11_000.0).contains(&(given as f64 - at)), "{}", given as f64 - at);
    }

    /// つかんだ歌の音は、自分にだけ聞こえて、離すと止まる
    #[test]
    fn a_held_note_is_heard_only_by_me() {
        use lemonteavideo_sound::sing::Study;
        let x: Vec<f32> = (0..48000).map(|i| { let p = i as f64 / 48000.0 * 220.0 * std::f64::consts::TAU; (1..12).map(|h| (p * h as f64).cos() / h as f64).sum::<f64>() as f32 * 0.1 }).collect();
        let s = Study::new(&x, 48000, &AtomicBool::new(false)).unwrap();
        let hold = Arc::new(Hold::new(&s, &[x], &s.split()[0]).unwrap());
        let song: Arc<Song> = Arc::default();
        let bank = Bank::new(48000, Processing::Float32, None);
        let link = Arc::new(Link::new(48000, 1.0));
        let mut m = Maker::new(Arc::default(), bank, link, song, Ahead::Normal);
        let peak = |m: &mut Maker, n: usize| {
            let mut p = [0f64; 2];
            for _ in 0..n {
                m.make();
                for (i, p) in p.iter_mut().enumerate() {
                    *p = m.buf[i * 2].iter().fold(*p, |a, v| a.max(v.abs()));
                }
            }
            p
        };
        m.command(Cmd::Hold(Some((hold.clone(), 60.0))));
        let p = peak(&mut m, 100);
        assert!(p[0] == 0.0 && p[1] > 0.1, "{p:?}");
        m.command(Cmd::Hold(Some((hold, 64.0))));
        assert_eq!(m.holds.len(), 1);
        m.command(Cmd::Hold(None));
        peak(&mut m, 40);
        assert!(m.holds.is_empty() && peak(&mut m, 5) == [0.0; 2]);
    }

    /// 素材をそのまま聞く: 決めた範囲だけが、自分にだけ聞こえる
    #[test]
    fn a_part_of_the_material_can_be_heard_as_it_is() {
        let x: Vec<f32> = (0..48000).map(|i| if (12000..24000).contains(&i) { 0.5 } else { 0.0 }).collect();
        let link = Arc::new(Link::new(48000, 1.0));
        let shared: Arc<Shared> = Arc::default();
        let mut m = Maker::new(shared.clone(), Bank::new(48000, Processing::Float32, None), link, Arc::default(), Ahead::Normal);
        let pcm = Arc::new(Pcm::new(48000, vec![x]));
        m.command(Cmd::Listen(Some((pcm.clone(), 0.2, 0.3))));
        assert_eq!(*shared.heard.lock().unwrap(), Some((0, 0.2, 0.3)));
        let mut out = Vec::new();
        for _ in 0..40 {
            m.make();
            assert!(m.buf[0].iter().all(|v| *v == 0.0) && m.buf[2] == m.buf[3]);
            out.extend_from_slice(&m.buf[2]);
        }
        // 0.25 秒から音のある素材を、0.2 秒から 0.3 秒まで
        assert!(out[..2400].iter().all(|v| *v == 0.0) && out[2600..4700].iter().all(|v| (*v - 0.5).abs() < 0.01), "{:?}", &out[2600..2610]);
        assert!(out[4800 + 1400..].iter().all(|v| v.abs() < 1e-3) && m.heard.is_empty());
        m.command(Cmd::Listen(Some((pcm, 0.3, 0.5))));
        m.make();
        assert!(shared.heard.lock().unwrap().is_some());
        m.command(Cmd::Listen(None));
        assert!(shared.heard.lock().unwrap().is_none());
        (0..6).for_each(|_| m.make());
        assert!(m.heard.is_empty());
    }

    /// 録音のための流し方: カウントのあと、決めた所からぴったり始まって、鳴った時刻が分かる
    #[test]
    fn counting_in_starts_the_song_on_time() {
        // 1 秒目に、頭だけ鳴る音
        let mut e = Editor::new(Song::default());
        let t = Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, clips: vec![Arc::new(Clip::notes(0, TICKS * 40, vec![Note::new(TICKS * 2, TICKS * 8, 69, 127)]))], ..Default::default() };
        e.apply(Op::AddTrack { track: t, index: None }).unwrap();
        for (rate, roll) in [(48000, Roll { from: -24100, at: 48000, song: true, clicks: vec![(-24000, true), (0, true)] }), (48000, Roll { from: 24000, at: 48000, song: false, clicks: vec![(24000, false)] }), (96000, Roll { from: 20000, at: 48000, song: true, clicks: vec![] })] {
            let link = Arc::new(Link::new(rate, 1.0));
            let shared: Arc<Shared> = Arc::default();
            let mut m = Maker::new(shared.clone(), Bank::new(48000, Processing::Float32, None), link.clone(), e.song().clone(), Ahead::Normal);
            let mut r = Reader::new(link.clone());
            let clock = SongClock { clock: Clock::fixed(5_000_000, 5_000_000), link: link.clone(), shared: shared.clone(), at: roll.at as f64, found: Default::default() };
            let (mut heard, mut b) = (Vec::new(), vec![0f32; 480 * 2]);
            // 流す前にも、機器は音を取りに来る（無音のまま進む）
            for _ in 0..3 {
                r.fill(&mut b, 2);
                heard.extend(b.chunks(2).map(|c| c[0]));
            }
            let clicks = roll.clicks.len();
            m.command(Cmd::Roll(roll.clone()));
            while heard.len() < rate as usize * 3 {
                while link.waiting() < rate as u64 / 20 {
                    m.make();
                }
                r.fill(&mut b, 2);
                heard.extend(b.chunks(2).map(|c| c[0]));
            }
            let zero = clock.zero().unwrap();
            let at = ((zero - 5_000_000) as f64 / 1e7 * rate as f64).round() as usize;
            // その時刻の前は静かで、すぐあとに音が始まる（カウントの音を除いて）
            let top = |a: usize, b: usize| heard[a..b].iter().fold(0f32, |m, v| m.max(v.abs()));
            let k = rate as usize / 1000;
            assert!(top(at - 40 * k, at - k / 2) < 0.002, "{roll:?} {rate}: 前 {}", top(at - 40 * k, at - k / 2));
            assert!(top(at, at + 12 * k) > 0.05, "{roll:?} {rate}: 後 {}", top(at, at + 12 * k));
            assert_eq!(heard[..at - 40 * k].windows(k * 30).step_by(k * 30).filter(|w| w.iter().any(|v| v.abs() > 0.2)).count() >= clicks, true, "カウント {clicks}");
        }
    }

    /// 鳴らし始め: 重い曲でも、少し溜まってから鳴り始めて、頭に穴が開かない
    #[test]
    fn playing_starts_without_a_hole() {
        let mut e = Editor::new(Song::default());
        let t = Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, clips: vec![Arc::new(Clip::notes(0, TICKS * 40, vec![Note::new(0, TICKS * 40, 69, 127)]))], ..Default::default() };
        e.apply(Op::AddTrack { track: t, index: None }).unwrap();
        let link = Arc::new(Link::new(48000, 1.0));
        let mut m = Maker::new(Arc::default(), Bank::new(48000, Processing::Float32, None), link.clone(), e.song().clone(), Ahead::Normal);
        let mut r = Reader::new(link.clone());
        let mut b = vec![0f32; 480 * 2];
        r.fill(&mut b, 2);
        m.command(Cmd::Play(true, Some(0)));
        // 機器が 1 回取りに来る間に、半分しか作れない
        let mut heard = Vec::new();
        for _ in 0..40 {
            m.make();
            r.fill(&mut b, 2);
            heard.extend(b.chunks(2).map(|c| c[0]));
            if heard.iter().any(|v| *v != 0.0) {
                (0..3).for_each(|_| m.make());
            }
        }
        let first = heard.iter().position(|v| *v != 0.0).unwrap();
        let hole = heard[first + 100..].windows(40).any(|w| w.iter().all(|v| v.abs() < 1e-6));
        assert!(!hole && link.short.load(Relaxed) == 0 && first < 4800, "{first} {}", link.short.load(Relaxed));
    }

    /// 機器が取り出す所: 音量は自分だけの音に掛からない。飛ぶ所に段がない
    #[test]
    fn the_reader_mixes_and_smooths() {
        let l = Arc::new(Link::new(48000, 0.5));
        let mut r = Reader::new(l.clone());
        let on = |m: f64, c: f64, n: usize| l.push([&vec![m; n], &vec![m; n], &vec![c; n], &vec![c; n]]);
        on(0.8, 0.1, 4096);
        let mut b = vec![0f32; 4096 * 2];
        r.fill(&mut b, 2);
        assert!((b[8000] - 0.5).abs() < 1e-3, "{}", b[8000]);
        on(0.8, 0.1, 4096);
        l.skip.store(l.tail.load(Relaxed), Relaxed);
        on(-0.8, 0.0, 4096);
        r.fill(&mut b, 2);
        assert!((b[8000] + 0.4).abs() < 1e-3 && b.chunks(2).map(|c| c[0]).collect::<Vec<_>>().windows(2).all(|w| (w[1] - w[0]).abs() < 0.02), "{}", b[8000]);
        // 足りなければ、なめらかに無音へ
        l.busy.store(true, Relaxed);
        r.fill(&mut b, 2);
        assert!(b[0] < -0.3 && b[8000].abs() < 1e-3 && l.short.load(Relaxed) == 1);
    }
}

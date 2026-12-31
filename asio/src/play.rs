// SPDX-License-Identifier: GPL-3.0-only
//! 鳴らす。ドライバーからの呼び出しの中では、溜めてある音を取り出して形式を変え、次の分を頼む合図をするだけにする (待つことのあることをしない)。
//!
//! スレッド:
//! - 始めのスレッド (`play`): ドライバーを扱う。窓へのことづけも済ませる
//! - `read_in`: 標準入力から来る音を溜める
//! - `write_out`: 標準出力に書く (次の分を頼む・変わったことを知らせる)
//! - `watch`: ドライバーが返ってこなくなったら、このプログラムを終わらせる
//!
//! 終わり方: ドライバーは、必ず止めてから離す。設定画面を開いたままなら閉じる。返ってこないドライバーだけは、見張り (`watch`) が、できるだけのことをして終わらせる
//!
//! 遅れは変えない: 音が間に合わなかった所は無音で鳴らし、あとから届いた分は鳴らさない (`ring`)。何度も間に合わないときだけ、前もってもらう分を増やす

use crate::driver::{Driver, Signal, Trouble};
use crate::proto::{self, Mode, Options, Order};
use crate::ring::Ring;
use crate::sample::Format;
use crate::window::{Event, WAKE, boost, close_windows, raise, stay_fast, wait, windows};
use std::cell::UnsafeCell;
use std::fmt::Write as _;
use std::io::{self, BufReader, Write as _};
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

/// 溜めておく所 (192 kHz の 2 チャンネルで 1.3 秒。384 kHz の 8 チャンネルで 0.17 秒)
static RING: LazyLock<Ring> = LazyLock::new(|| Ring::new(1 << 19));
/// 鳴らしている間の、ドライバーのバッファ
static LIVE: AtomicPtr<Live> = AtomicPtr::new(std::ptr::null_mut());
/// ドライバーからの呼び出しの中にいる数
static INSIDE: AtomicU32 = AtomicU32::new(0);
/// 本体に頼んだ分の合計 (フレーム)
static ASKED: AtomicU64 = AtomicU64::new(0);
/// 間に合わなかった回数
static GAPS: AtomicU64 = AtomicU64::new(0);
/// バッファの切り替えの回数と、最後の時刻 (`now`)
static TURNS: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
/// ドライバーからの知らせ (shim.cpp の NOTICE_)
static NOTICES: AtomicU32 = AtomicU32::new(0);
static OVERLOADS: AtomicU64 = AtomicU64::new(0);
/// 今のチャンネルの数
static CHANNELS: AtomicU32 = AtomicU32::new(2);
/// 本体に言われたこと
static START: AtomicBool = AtomicBool::new(false);
static PANEL: AtomicBool = AtomicBool::new(false);
/// 終わるように言われた時刻 (0 は、まだ)
static QUIT: AtomicU64 = AtomicU64::new(0);
/// ドライバーの関数の中にいるなら、入った時刻
static BUSY: AtomicU64 = AtomicU64::new(0);
/// 設定画面を開く関数の中にいるか (閉じるまで返ってこないドライバーがある)
static IN_PANEL: AtomicBool = AtomicBool::new(false);
/// 鳴らしているドライバー (始めのスレッドが返ってこないときに、最後の手段として止める)
static SOUNDING: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
/// これから標準出力に書くもの
static LINES: Mutex<String> = Mutex::new(String::new());
static DONE: AtomicBool = AtomicBool::new(false);
/// `write_out` を起こす
static ASK: LazyLock<Event> = LazyLock::new(Event::new);

const RESET: u32 = 1;
const RATE: u32 = 2;
const LATENCY: u32 = 4;
const OVERLOAD: u32 = 8;

/// 前もってもらう長さの上限 (秒)
const AHEAD_MAX: f64 = 0.1;
/// 終わるように言われてから・ドライバーの関数に入ってから、返ってこないとみなすまで (ミリ秒)
const PATIENCE: (u64, u64) = (6_000, 15_000);

/// 始めてからの時刻 (ミリ秒。1 から)
fn now() -> u64 {
    static T0: LazyLock<Instant> = LazyLock::new(Instant::now);
    T0.elapsed().as_millis() as u64 + 1
}

/// 本体に知らせる
fn say(line: impl std::fmt::Display) {
    let _ = writeln!(LINES.lock().unwrap(), "{line}");
    ASK.set();
}

// ---------------------------------------------------------------- ドライバーからの呼び出し

struct Live {
    frames: usize,
    channels: usize,
    /// 出力ごとの、2 つ 1 組のバッファと形式
    outs: Vec<([*mut u8; 2], Format)>,
    sound: UnsafeCell<Vec<f32>>,
    signal: Option<Signal>,
    /// 切り替えの回数
    turns: AtomicU32,
}

impl Live {
    fn turn(&self, half: usize) {
        // 先に、次の分を頼む (本体は、頼まれた時刻から、鳴る時刻を求める)
        ASKED.fetch_add(self.frames as u64, Release);
        ASK.set();
        // SAFETY: 中にいるのは、いつも 1 つだけ (`drv_on_buffer`)
        let sound = unsafe { &mut *self.sound.get() };
        let ready = RING.pop(sound);
        // 始めに 2 つのバッファを続けて満たすドライバーでは、2 つ目は間に合わない (まだ何も鳴っていないので、途切れではない)
        if self.turns.fetch_add(1, Relaxed) >= 2 && ready < sound.len() {
            GAPS.fetch_add(1, Relaxed);
        }
        for (ch, (halves, format)) in self.outs.iter().enumerate() {
            // SAFETY: ドライバーのバッファは、frames 個のサンプルの大きさがある
            let out = unsafe { std::slice::from_raw_parts_mut(halves[half], self.frames * format.bytes) };
            format.write(sound, self.channels, ch, out);
        }
        if let Some(s) = &self.signal {
            // SAFETY: ドライバーは生きている (呼び出しの中)
            unsafe { s.ready() };
        }
        LAST.store(now(), Relaxed);
        TURNS.fetch_add(1, Release);
    }
}

/// バッファが切り替わった。`index` の側に、次の音を書く
#[unsafe(no_mangle)]
extern "C" fn drv_on_buffer(index: i32) {
    // 前の呼び出しが返る前に、別のスレッドから呼ばれたら、書かない (決まりでは、起こらない)
    if INSIDE.compare_exchange(0, 1, SeqCst, SeqCst).is_err() {
        return;
    }
    // SAFETY: INSIDE が 0 に戻るまで、片付けない (`Running` の `drop`)
    if let Some(l) = unsafe { LIVE.load(SeqCst).as_ref() } {
        l.turn(index as usize & 1);
    }
    INSIDE.store(0, SeqCst);
}

#[unsafe(no_mangle)]
extern "C" fn drv_on_notice(kind: i32) {
    if kind as u32 == OVERLOAD {
        OVERLOADS.fetch_add(1, Relaxed);
    } else {
        NOTICES.fetch_or(kind as u32, Release);
    }
    WAKE.set();
}

// ---------------------------------------------------------------- 鳴らしているもの

struct Running {
    driver: Driver,
    rate: u32,
    channels: u32,
    first: u32,
    frames: u32,
    /// 前もってもらっておく分 (フレーム)
    ahead: u32,
    /// ドライバーの勧める、バッファの大きさ
    preferred: i32,
    format: Format,
    on: bool,
}

/// ドライバーの関数の中にいる間、`watch` に見張ってもらう
fn busy<T>(f: impl FnOnce() -> T) -> T {
    BUSY.store(now(), Release);
    let r = f();
    BUSY.store(0, Release);
    r
}

/// ドライバーを読み込んで、サンプリングレートを合わせる
fn load(o: &Options, window: HWND) -> Result<Driver, Trouble> {
    let mut d = Driver::load(&o.driver, window)?;
    for &want in &o.rates {
        if d.rate() == Some(want) {
            break;
        }
        if d.can_rate(want) && d.set_rate(want) {
            // 変えたと答えても、読み込み直すまで、前のレートで動くドライバーがある
            drop(d);
            d = Driver::load(&o.driver, window)?;
            if d.rate() == Some(want) || d.set_rate(want) && d.rate() == Some(want) {
                break;
            }
        }
    }
    Ok(d)
}

impl Running {
    /// `ahead` は、今もらっておく分 (はじめは 0)。`had` は、前に開いたときのレートと、勧められたバッファの大きさ
    fn open(o: &mut Options, window: HWND, ahead: u32, had: Option<(u32, i32)>) -> Result<Running, Trouble> {
        let driver = load(o, window)?;
        let all = driver.outputs()?;
        let channels = o.channels.min(all);
        let first = o.first.min(all - channels);
        let rate = driver.rate().ok_or_else(|| Trouble("rate", String::new()))?;
        let sizes = driver.buffer_sizes()?;
        // 勧める大きさが変わった: 使っている人が、ドライバーの設定画面で変えた。本体で選んだ大きさより、あとから選んだものなので、そちらを使う
        // (レートが変わると、勧める大きさも変わるドライバーがあるので、同じレートのときだけ)
        if o.buffer != 0 && had.is_some_and(|(r, n)| r == rate && n != sizes.2) {
            o.buffer = 0;
            say("follow");
        }
        let mut frames = proto::pick_buffer(o.buffer, sizes);
        let make = |n: i32| if n > 0 { driver.create_buffers(first, channels, n as u32) } else { Err(Trouble("buffers", format!("{sizes:?}"))) };
        // 選んだ大きさで作れなければ、勧められたもので
        let halves = make(frames).or_else(|e| {
            frames = proto::pick_buffer(0, sizes);
            make(frames).map_err(|_| e)
        })?;
        let frames = frames as u32;
        let outs = halves.into_iter().enumerate().map(|(i, h)| Ok((h, driver.output(first + i as u32).1?))).collect::<Result<Vec<_>, Trouble>>();
        let outs = outs.inspect_err(|_| driver.dispose_buffers())?;
        for (h, f) in &outs {
            for p in h {
                // SAFETY: ドライバーのバッファは、frames 個のサンプルの大きさがある
                unsafe { p.write_bytes(0, frames as usize * f.bytes) };
            }
        }
        let format = outs[0].1;
        let least = ((o.ahead / 1000.0 * rate as f64 / frames as f64).ceil() as u32).max(1) * frames;
        let sound = UnsafeCell::new(vec![0.0; (frames * channels) as usize]);
        let live = Live { frames: frames as usize, channels: channels as usize, outs, sound, signal: driver.ready().then(|| driver.signal()), turns: 0.into() };
        LIVE.store(Box::into_raw(Box::new(live)), SeqCst);
        Ok(Running { driver, rate, channels, first, frames, ahead: ahead.max(least), preferred: sizes.2, format, on: false })
    }

    fn start(&mut self) -> Result<(), Trouble> {
        LAST.store(now(), Release);
        self.driver.start()?;
        self.on = true;
        SOUNDING.store(self.driver.raw(), Release);
        Ok(())
    }

    /// 作り直す。サンプリングレートか出力の数、使うビット数が変わったら、本体に開き直してもらう
    fn again(self, o: &mut Options, window: HWND) -> Result<Running, Trouble> {
        let (rate, channels, ahead, had, bits) = (self.rate, self.channels, self.ahead, (self.rate, self.preferred), (self.format.bits, self.format.float));
        drop(self);
        let mut r = Running::open(o, window, ahead, Some(had))?;
        // (録音の伴奏は、ビット数が変わっただけなら、止めずに続ける)
        if (r.rate, r.channels) != (rate, channels) || !o.steady && (r.format.bits, r.format.float) != bits {
            return Err(Trouble("changed", r.rate.to_string()));
        }
        ASKED.fetch_add((r.ahead - ahead) as u64, Release);
        r.start()?;
        Ok(r)
    }

    /// 本体が音を作ってから、聞こえるまで (フレーム)
    fn latency(&self) -> u32 {
        // (遅れを言わないドライバーは、2 つのバッファの分とみなす)
        self.ahead + self.driver.delay().filter(|d| *d > 0).unwrap_or(self.frames * 2)
    }

    fn describe(&self) -> String {
        let f = self.format;
        format!("open rate={} channels={} first={} buffer={} bits={} bytes={} float={} latency={}", self.rate, self.channels, self.first, self.frames, f.bits, f.bytes, f.float as u8, self.latency())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        SOUNDING.store(std::ptr::null_mut(), Release);
        if self.on {
            self.driver.stop();
        }
        let old = LIVE.swap(std::ptr::null_mut(), SeqCst);
        // (中にいるまま片付けると、使っている途中のものがなくなる。返ってこなければ、`watch` が終わらせる)
        while INSIDE.load(SeqCst) != 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.driver.dispose_buffers();
        if !old.is_null() {
            // SAFETY: LIVE から外したあとで、誰も中にいない
            drop(unsafe { Box::from_raw(old) });
        }
    }
}

/// ドライバーのことを、本体に知らせる文にする
pub fn facts(d: &Driver) -> Result<String, Trouble> {
    let (n, sizes) = (d.outputs()?, d.buffer_sizes()?);
    let mut t = format!("driver {}\noutputs {n}\n", d.name());
    for i in 0..n.min(256) {
        let _ = writeln!(t, "output {i} {}", d.output(i).0);
    }
    let _ = write!(t, "buffers {} {} {} {}", sizes.0, sizes.1, sizes.2, sizes.3);
    Ok(t)
}

/// ドライバーの設定画面を開く。画面がないらしいなら false (戻り値は当てにならないので、窓が出たかも見る)
fn open_panel(d: &Driver) -> bool {
    let (begin, seen) = (Instant::now(), raise());
    IN_PANEL.store(true, Release);
    let there = d.panel();
    IN_PANEL.store(false, Release);
    while !there && !seen.load(Relaxed) && begin.elapsed() < Duration::from_secs(1) {
        wait(50);
    }
    there || seen.load(Relaxed)
}

fn quit() -> bool {
    QUIT.load(Acquire) != 0
}

/// 終わるように言われるまで鳴らす。鳴らしているものは `slot` に入れておく (`run` が、終わったわけを伝えてから片付ける)
fn play(o: &Options, window: HWND, slot: &mut Option<Running>) -> Result<(), Trouble> {
    let o = &mut o.clone();
    let r = slot.insert(busy(|| Running::open(o, window, 0, None))?);
    CHANNELS.store(r.channels, Release);
    // はじめは無音を溜めておく。切り替えのたびに、同じだけ頼む
    RING.push(&vec![0.0; (r.ahead * r.channels) as usize]);
    say(facts(&r.driver)?);
    say(r.describe());
    while !START.load(Acquire) {
        if quit() {
            return Ok(());
        }
        wait(100);
    }
    busy(|| r.start())?;
    say("started");

    let (mut gaps, mut overloads) = (0, 0);
    // 間に合わなかった時刻 (続けて間に合わなかったものは、まとめて 1 回)
    let mut short: Vec<Instant> = Vec::new();
    // 作り直したときの切り替えの回数・止まったので作り直したか
    let (mut base, mut tried) = (TURNS.load(Acquire), false);
    let mut speed = Some(Speed::new());
    // 作り直しを頼まれた時刻 (作り直すたびに頼んでくるドライバーでは、きりがない)
    let mut resets: Vec<Instant> = Vec::new();
    while !quit() {
        wait(100);
        let r = slot.as_mut().expect("鳴らしているもの");
        if PANEL.swap(false, Acquire) {
            if !open_panel(&r.driver) {
                say("nopanel");
            }
            // 画面を出している間に止まっていた分は数えない
            LAST.store(now(), Release);
            speed = Some(Speed::new());
            continue;
        }
        let notices = NOTICES.swap(0, Acquire);
        if notices & RATE != 0
            && let Some(rate) = r.driver.rate().filter(|x| *x != r.rate)
        {
            return Err(Trouble("changed", rate.to_string()));
        }
        // 音を頼まれなくなった (機器を外した・ほかのプログラムが設定を変えた): 1 回だけ、作り直してみる
        let (turns, block) = (TURNS.load(Acquire) - base, r.frames as f64 / r.rate as f64);
        let stalled = now().saturating_sub(LAST.load(Acquire)) > if turns == 0 { 4_000 } else { 1_000 + (block * 8_000.0) as u64 };
        if stalled && tried {
            return Err(Trouble("stalled", String::new()));
        }
        if turns as f64 * block > 5.0 {
            tried = false;
        }
        resets.retain(|t| t.elapsed() < Duration::from_secs(10));
        if notices & RESET != 0 && resets.len() < 5 || stalled {
            resets.push(Instant::now());
            tried |= stalled;
            let old = slot.take().expect("鳴らしているもの");
            let r = slot.insert(busy(|| old.again(o, window))?);
            base = TURNS.load(Acquire);
            speed = Some(Speed::new());
            say(facts(&r.driver)?);
            say(r.describe());
            continue;
        }
        if notices & LATENCY != 0 {
            say(format!("latency {}", r.latency()));
        }
        let n = OVERLOADS.load(Relaxed);
        if n != overloads {
            overloads = n;
            say(format!("overload {n}"));
        }
        let n = GAPS.load(Relaxed);
        if n != gaps {
            gaps = n;
            say(format!("gaps {n}"));
            if short.last().is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
                short.retain(|t| t.elapsed() < Duration::from_secs(10));
                if !short.is_empty() && !o.steady && (r.ahead + r.frames) as f64 <= AHEAD_MAX * r.rate as f64 {
                    r.ahead += r.frames;
                    say(format!("latency {}", r.latency()));
                    ASKED.fetch_add(r.frames as u64, Release);
                    ASK.set();
                }
                short.push(Instant::now());
            }
        }
        if let Some(real) = speed.as_mut().and_then(|s| s.measure(r.frames)) {
            speed = None;
            if (real / r.rate as f64 - 1.0).abs() > 0.02 {
                say(format!("speed {real:.0}"));
            }
        }
    }
    Ok(())
}

/// ドライバーの出力・バッファの大きさ・サンプリングレート
fn info(o: &Options, window: HWND) -> Result<(), Trouble> {
    let d = busy(|| Driver::load(&o.driver, window))?;
    if !quit() {
        busy(|| {
            say(facts(&d)?);
            let rates: Vec<String> = [32000, 44100, 48000, 88200, 96000, 176400, 192000, 352800, 384000].into_iter().filter(|r| d.can_rate(*r)).map(|r| r.to_string()).collect();
            say(format!("rates {}", rates.join(" ")));
            if let Some(r) = d.rate() {
                say(format!("rate {r}"));
            }
            Ok(())
        })?;
    }
    busy(|| drop(d));
    say("end");
    Ok(())
}

/// ドライバーの設定画面を開いて、閉じるまで待つ
fn panel(o: &Options, window: HWND) -> Result<(), Trouble> {
    let d = busy(|| Driver::load(&o.driver, window))?;
    let mut last = Instant::now();
    if !quit() && !open_panel(&d) {
        return Err(Trouble("nopanel", String::new()));
    }
    // 開いたらすぐ返ってくるドライバーでは、窓がなくなるまで (別のプログラムの窓を開くドライバーでは、待たない)
    while !quit() && last.elapsed() < Duration::from_secs(2) {
        wait(100);
        if !windows().is_empty() {
            last = Instant::now();
        }
    }
    busy(|| drop(d));
    say("end");
    Ok(())
}

/// 本当の速さを測る。始めの 1 秒 (溜めるための遅れがある) を除いた 3 秒で (大きなバッファでは、誤差が 1% ほどになるまで長く)
struct Speed {
    begin: Instant,
    base: Option<(Instant, u64)>,
}

impl Speed {
    fn new() -> Speed {
        Speed { begin: Instant::now(), base: None }
    }

    fn measure(&mut self, frames: u32) -> Option<f64> {
        let turns = TURNS.load(Acquire);
        match self.base {
            None if self.begin.elapsed() > Duration::from_secs(1) => self.base = Some((Instant::now(), turns)),
            Some((t, n)) if t.elapsed() > Duration::from_secs(3) && turns - n >= 100 => return Some((turns - n) as f64 * frames as f64 / t.elapsed().as_secs_f64()),
            _ => {}
        }
        None
    }
}

// ---------------------------------------------------------------- ほかのスレッド

/// `side` は、鳴らすのではないとき (終わるように言われるのだけを待つ)
fn read_in(side: bool) {
    boost();
    let mut from = BufReader::with_capacity(1 << 16, io::stdin().lock());
    let (mut bytes, mut sound) = (Vec::new(), Vec::new());
    loop {
        match proto::read(&mut from, &mut bytes, &mut sound) {
            // 頼んでいない分まで来た・チャンネルの数が合わないのは、決まりを守らない相手
            Ok(Some(Order::Sound)) => {
                if sound.len() % CHANNELS.load(Acquire) as usize != 0 || !RING.push(&sound) {
                    say("error args sound");
                    QUIT.store(now(), Release);
                }
            }
            Ok(Some(Order::Start)) => START.store(true, Release),
            // (開いている間に、もう一度頼まれたら、閉じたあとでまた開かないように、捨てる)
            Ok(Some(Order::Panel)) => PANEL.store(!IN_PANEL.load(Acquire), Release),
            Ok(None) if side => return,
            // 本体がなくなった (閉じた・落ちた) ときも、ドライバーを止めてから終わる
            Ok(Some(Order::Quit) | None) | Err(_) => QUIT.store(now(), Release),
        }
        WAKE.set();
        if QUIT.load(Relaxed) != 0 {
            return;
        }
    }
}

fn write_out() {
    boost();
    let mut to = io::stdout().lock();
    let (mut text, mut asked) = (String::new(), 0);
    loop {
        ASK.wait();
        let last = DONE.load(Acquire);
        text.clear();
        std::mem::swap(&mut text, &mut LINES.lock().unwrap());
        let n = ASKED.load(Acquire);
        if n > asked {
            let _ = writeln!(text, "need {}", n - asked);
            asked = n;
        }
        if to.write_all(text.as_bytes()).and_then(|_| to.flush()).is_err() || last {
            return;
        }
    }
}

fn watch() {
    loop {
        std::thread::sleep(Duration::from_millis(200));
        // 設定画面を開いたまま、終わるように言われた: 閉じて、始めのスレッドに戻ってきてもらう
        if quit() && IN_PANEL.load(Acquire) {
            close_windows();
        }
        let over = |since: u64, limit: u64| since != 0 && now().saturating_sub(since) > limit;
        let hung = over(BUSY.load(Acquire), PATIENCE.1);
        if !hung && !over(QUIT.load(Acquire), PATIENCE.0) {
            continue;
        }
        if hung {
            say("error hung");
        }
        // 鳴らしたまま消えるより、別のスレッドからでも止める
        let d = SOUNDING.swap(std::ptr::null_mut(), AcqRel) as usize;
        if d != 0 {
            // SAFETY: 片付けるときは、先に SOUNDING を空にする
            std::thread::spawn(move || unsafe { Driver::stop_raw(d as _) });
        }
        std::thread::sleep(Duration::from_millis(if d != 0 { 1_000 } else { 200 }));
        // SAFETY: このプログラムを終わらせるだけ (ドライバーの片付けは、待っても返ってこない)
        unsafe { TerminateProcess(GetCurrentProcess(), 3) };
    }
}

/// 終わるまで動かす。戻りは、プログラムの終わりの番号
pub fn run(o: &Options, window: HWND) -> i32 {
    now();
    LazyLock::force(&ASK);
    let side = o.mode != Mode::Play;
    if !side {
        stay_fast();
        LazyLock::force(&RING);
    }
    let writer = std::thread::spawn(write_out);
    std::thread::spawn(move || read_in(side));
    std::thread::spawn(watch);
    let mut slot = None;
    let r = match o.mode {
        Mode::Info => info(o, window),
        Mode::Panel => panel(o, window),
        _ => play(o, window, &mut slot),
    };
    // 片付けで止まっても伝わるように、先に言う
    if let Err(t) = &r {
        say(format!("error {t}"));
    }
    busy(|| drop(slot));
    if !side && r.is_ok() {
        // 終わりぎわの途切れも
        say(format!("gaps {}", GAPS.load(Relaxed)));
    }
    DONE.store(true, Release);
    ASK.set();
    let _ = writer.join();
    r.is_err() as i32
}

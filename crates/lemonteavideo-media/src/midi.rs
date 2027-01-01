//! MIDI の入力（鍵盤・パッド・つまみ）。
//!
//! つながっている機器を、使わないと決めたもののほかは全部開いて、届いたものを、届いた時刻と一緒に渡す（`Hub`）。抜き差しは、裏で見て追いかける。
//! 時刻は `clock::ticks`（100 ナノ秒の単位）で、鳴っている音の位置（`lemonteavideo_playback::speaker`）と突き合わせられる。
//! 使うのは、音声編集（弾いて鳴らす・録る）と、動画編集（アングルの切り替えなど）。どの機器を使うかは、どちらでも共通の設定（`Settings`）。
//!
//! OS に頼る所は、`midi/` の下のファイルに 1 つずつ: Windows は WinMM（`winmm.rs`）、Linux は ALSA のシーケンサー（`alsa.rs`）、macOS は CoreMIDI（`coremidi.rs`）。
//! どれも `list`（つながっている機器）・`Port::open`（開く。落とすと閉じる）・`Port::alive`（開いたあとに、一度も外れていないか）だけを持ち、
//! 見回りのスレッド（`watch`）から呼ばれる。

use crate::clock::ticks as now;
use crate::ffmpeg_exe::{read_setting, write_setting};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "midi/winmm.rs"]
mod os;
#[cfg(target_os = "linux")]
#[path = "midi/alsa.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "midi/coremidi.rs"]
mod os;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[path = "midi/none.rs"]
mod os;
/// 試験用の、偽の機器（決めた時刻に、決めたものを届ける。デバッグのビルドだけ）
#[cfg(debug_assertions)]
mod fake;

/// 届いたこと
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// 押した（強さは 1〜127）
    On { key: u8, vel: u8 },
    Off { key: u8 },
    Cc { cc: u8, value: u8 },
    /// ピッチベンド（-1〜1）
    Bend(f32),
    /// 押し込み（鍵盤全体。0〜127）
    Pressure(u8),
    Program(u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Message {
    /// 届いた時刻（`clock::ticks`）
    pub at: i64,
    /// MIDI のチャンネル（0〜15）
    pub channel: u8,
    pub what: What,
}

/// 弾いた強さの読み方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Touch {
    #[default]
    Plain,
    /// 軽く弾いても、強めに（重い鍵盤・固いパッド）
    Light,
    /// 強く弾いても、弱めに
    Heavy,
    /// いつも同じ
    Fixed,
}

impl Touch {
    pub const ALL: [Touch; 4] = [Touch::Plain, Touch::Light, Touch::Heavy, Touch::Fixed];

    pub fn label(self) -> &'static str {
        match self {
            Touch::Plain => tr!("弾いたとおり"),
            Touch::Light => tr!("軽く弾いても強めに"),
            Touch::Heavy => tr!("強く弾いても弱めに"),
            Touch::Fixed => tr!("いつも同じ強さ"),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Touch::Plain => "plain",
            Touch::Light => "light",
            Touch::Heavy => "heavy",
            Touch::Fixed => "fixed",
        }
    }

    /// 弾いた強さ（1〜127）を、鳴らす強さに
    pub fn of(self, vel: u8) -> u8 {
        let curve = |k: f64| ((vel as f64 / 127.0).powf(k) * 127.0).round().clamp(1.0, 127.0) as u8;
        match self {
            Touch::Plain => vel,
            Touch::Light => curve(0.55),
            Touch::Heavy => curve(1.7),
            Touch::Fixed => 100,
        }
    }
}

/// MIDI の機器の設定（設定ファイルの "midi"。全機能共通）
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Settings {
    /// 使わない機器（書いていないものは使う。つないだら、すぐ弾けるように）
    pub off: BTreeSet<String>,
    pub touch: Touch,
}

impl Settings {
    const KEY: &str = "midi";

    pub fn load() -> Settings {
        Settings::from_json(&read_setting(Self::KEY).unwrap_or_default())
    }

    fn from_json(v: &Value) -> Settings {
        let off = v["off"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
        Settings { off, touch: Touch::ALL.into_iter().find(|t| v["touch"] == t.id()).unwrap_or_default() }
    }

    fn to_json(&self) -> Value {
        json!({"off": self.off, "touch": self.touch.id()})
    }

    /// `old` から変えた所だけを、設定ファイルに重ねて書く（もう片方のアプリで変えたものを、上書きしない）。書いたものを返す
    fn save(self, old: &Settings) -> Settings {
        let now = Settings::load().with(old, &self);
        write_setting(Self::KEY, now.to_json());
        now
    }

    /// `old` を `new` にしたのと同じ変え方をする
    fn with(mut self, old: &Settings, new: &Settings) -> Settings {
        old.off.difference(&new.off).for_each(|n| _ = self.off.remove(n));
        self.off.extend(new.off.difference(&old.off).cloned());
        if old.touch != new.touch {
            self.touch = new.touch;
        }
        self
    }
}

/// 3 バイトまでのメッセージを読む。使わないもの（時計・システムの分など）なら None
pub fn parse(at: i64, b: [u8; 3]) -> Option<Message> {
    let (kind, channel, x, y) = (b[0] & 0xf0, b[0] & 0x0f, b[1] & 127, b[2] & 127);
    let what = match kind {
        // 強さ 0 の「押した」は、離した（続けて送るために、こうする機器が多い）
        0x90 if y > 0 => What::On { key: x, vel: y },
        0x80 | 0x90 => What::Off { key: x },
        0xb0 => What::Cc { cc: x, value: y },
        0xc0 => What::Program(x),
        0xd0 => What::Pressure(x),
        0xe0 => {
            let v = (y as i32) << 7 | x as i32;
            What::Bend(if v < 8192 { (v - 8192) as f32 / 8192.0 } else { (v - 8192) as f32 / 8191.0 })
        }
        _ => return None,
    };
    Some(Message { at, channel, what })
}

/// 続いて届いたバイトの列を、1 つずつのメッセージ（3 バイト。短いものは 0 で埋める）に分ける。
/// 種類のバイトを省いた続き（ランニングステータス）・途中に挟まる時計・長いもの（システムエクスクルーシブ）にも合わせる
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn split(bytes: &[u8], mut each: impl FnMut([u8; 3])) {
    let (mut kind, mut got, mut n) = (0u8, [0u8; 3], 0usize);
    for &b in bytes {
        match b {
            // 時計など: ほかのメッセージの途中にも挟まる
            0xf8.. => {}
            // システムの分は読まない（続くデータも捨てる）
            0xf0..0xf8 => (kind, n) = (0, 0),
            0x80.. => (kind, n) = (b, 0),
            _ if kind == 0 => {}
            _ => {
                n += 1;
                got[n] = b;
                let long = if matches!(kind & 0xf0, 0xc0 | 0xd0) { 1 } else { 2 };
                if n == long {
                    each([kind, got[1], if long == 2 { got[2] } else { 0 }]);
                    n = 0;
                }
            }
        }
    }
}

/// 同じ名前の 2 つ目からは、番号を付けて分ける（「名前」「名前 (2)」）。名前のないものにも
fn number(names: Vec<String>) -> Vec<String> {
    let mut v: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        let n = if n.is_empty() { "MIDI".to_string() } else { n };
        let same = |v: &[String], n: &str| v.iter().any(|x| x == n);
        let name = if same(&v, &n) { (2..).map(|k| format!("{n} ({k})")).find(|x| !same(&v, x)).unwrap_or_default() } else { n };
        v.push(name);
    }
    v
}

/// 機器のスレッドから呼ばれるもの（時刻と、3 バイト）。待つことのあることをしない
type Sink = Arc<dyn Fn(i64, [u8; 3]) + Send + Sync>;
/// 届け先（機器の名前と、届いたこと）。機器のスレッドから呼ばれるので、すぐに返ること
pub type Told = Arc<dyn Fn(&str, Message) + Send + Sync>;

/// 機器の様子
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// 使っている（ほかのアプリに譲って、離している間も）
    On,
    /// 使わないと決めた
    Off,
    /// 開けない（わけ）。ときどき、もう一度試す
    Failed(String),
}

#[derive(Default)]
struct Shared {
    quit: AtomicBool,
    set: Mutex<Settings>,
    /// 設定ファイルを読み書きしない（試験）
    fixed: bool,
    list: Mutex<Vec<(String, State)>>,
    /// 見回りのスレッドを起こす
    wake: (Mutex<bool>, Condvar),
}

impl Shared {
    fn wake(&self) {
        *lock(&self.wake.0) = true;
        self.wake.1.notify_all();
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 開いている口（落とすと閉じる）
trait Open: Send {
    /// 開いてから、一度も外れていないか。見回りの間に抜いて差し直すと、一覧は前と同じでも、開いているものは死んでいる
    fn alive(&self) -> bool;
}

/// 開けなかったものを、もう一度試すまで
const AGAIN: Duration = Duration::from_secs(2);
/// 譲ってよくなってから、機器を離すまで（窓を少し切り替えただけでは、閉じたり開いたりしない）
const AWAY: Duration = if cfg!(test) { Duration::from_millis(40) } else { Duration::from_secs(3) };

/// つながっている機器を開いて、届いたものを渡し続ける。落とすと、全部閉じる
pub struct Hub(Arc<Shared>);

impl Hub {
    /// `set` は、設定ファイルを使わないとき（試験）の設定。`to` は届け先。`changed` は、機器の様子が変わったときに呼ばれる。
    /// `away` は、今はほかのアプリに譲ってよいか。続いたら機器を離して、また要るようになったら開く（同じ機器を 1 つのアプリからしか使えない PC があるので）。
    /// 戻ってきたときは、設定も読み直す（もう片方のアプリの環境設定で変えたものに合わせる）
    pub fn new(set: Option<Settings>, to: Told, changed: impl Fn() + Send + 'static, away: impl Fn() -> bool + Send + 'static) -> Hub {
        let s = Arc::new(Shared { fixed: set.is_some(), set: Mutex::new(set.unwrap_or_else(Settings::load)), ..Default::default() });
        let shared = s.clone();
        // （開く・閉じるのに時間のかかる機器があるので、画面とは別のスレッドで）
        let _ = std::thread::Builder::new().name("midi-hub".into()).spawn(move || watch(&shared, &to, &changed, &away));
        Hub(s)
    }

    /// つながっている機器と、その様子
    pub fn devices(&self) -> Vec<(String, State)> {
        lock(&self.0.list).clone()
    }

    pub fn settings(&self) -> Settings {
        lock(&self.0.set).clone()
    }

    /// 設定を変えて、残す
    pub fn change(&self, new: Settings) {
        let old = self.settings();
        *lock(&self.0.set) = if self.0.fixed { new } else { new.save(&old) };
        self.0.wake();
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.0.quit.store(true, Relaxed);
        self.0.wake();
    }
}

/// 開いている機器の、押したままの鍵（機器を抜いたときに、鳴りっぱなしにしない）
#[derive(Default)]
struct Held(Mutex<BTreeSet<(u8, u8)>>);

impl Held {
    fn see(&self, m: &Message) {
        match m.what {
            What::On { key, .. } => _ = lock(&self.0).insert((m.channel, key)),
            What::Off { key } => _ = lock(&self.0).remove(&(m.channel, key)),
            _ => {}
        }
    }

    /// 全部離す。ペダルと、曲げた高さも戻す
    fn release(&self, mut each: impl FnMut(Message)) {
        let at = now();
        let keys = std::mem::take(&mut *lock(&self.0));
        let channels: BTreeSet<u8> = keys.iter().map(|k| k.0).chain([0]).collect();
        keys.into_iter().for_each(|(channel, key)| each(Message { at, channel, what: What::Off { key } }));
        for channel in channels {
            each(Message { at, channel, what: What::Cc { cc: 64, value: 0 } });
            each(Message { at, channel, what: What::Bend(0.0) });
        }
    }
}

struct Opened {
    id: String,
    held: Arc<Held>,
    port: Box<dyn Open>,
}

fn watch(s: &Arc<Shared>, to: &Told, changed: &dyn Fn(), away: &dyn Fn() -> bool) {
    let mut open: Vec<Opened> = Vec::new();
    let mut failed: Vec<(String, String, Instant)> = Vec::new();
    // 譲ってよくなった時刻
    let mut since: Option<Instant> = None;
    let end = |o: Opened, to: &Told| {
        let Opened { id, held, port } = o;
        drop(port);
        held.release(|m| to(&id, m));
    };
    let sleep = |long: Duration| {
        let mut w = lock(&s.wake.0);
        if !*w {
            w = s.wake.1.wait_timeout(w, long).unwrap_or_else(PoisonError::into_inner).0;
        }
        *w = false;
    };
    while !s.quit.load(Relaxed) {
        let gone = away();
        if !gone && since.is_some() && !s.fixed {
            *lock(&s.set) = Settings::load();
        }
        since = gone.then(|| since.unwrap_or_else(Instant::now));
        if since.is_some_and(|t| t.elapsed() >= AWAY) {
            open.drain(..).for_each(|o| end(o, to));
            failed.clear();
            sleep(AWAY / 8);
            continue;
        }
        let found = list();
        let off = lock(&s.set).off.clone();
        // なくなったもの・使わないと決めたもの
        let (keep, gone): (Vec<_>, Vec<_>) = open.drain(..).partition(|o| found.contains(&o.id) && !off.contains(&o.id) && o.port.alive());
        open = keep;
        gone.into_iter().for_each(|o| end(o, to));
        failed.retain(|f| found.contains(&f.0) && !off.contains(&f.0));
        for id in found.iter().filter(|id| !off.contains(*id)) {
            if open.iter().any(|o| o.id == *id) || failed.iter().any(|f| f.0 == *id && f.2.elapsed() < AGAIN) {
                continue;
            }
            failed.retain(|f| f.0 != *id);
            let held = Arc::new(Held::default());
            let (h, t, name, set) = (held.clone(), to.clone(), id.clone(), s.clone());
            let sink: Sink = Arc::new(move |at, b| {
                if let Some(mut m) = parse(at, b) {
                    if let What::On { vel, .. } = &mut m.what {
                        *vel = lock(&set.set).touch.of(*vel);
                    }
                    h.see(&m);
                    t(&name, m);
                }
            });
            match open_port(id, sink) {
                Ok(port) => open.push(Opened { id: id.clone(), held, port }),
                Err(e) => failed.push((id.clone(), e, Instant::now())),
            }
        }
        let list: Vec<(String, State)> = found
            .into_iter()
            .map(|id| {
                let state = if off.contains(&id) { State::Off } else { failed.iter().find(|f| f.0 == id).map_or(State::On, |f| State::Failed(f.1.clone())) };
                (id, state)
            })
            .collect();
        if std::mem::replace(&mut *lock(&s.list), list.clone()) != list {
            changed();
        }
        sleep(if since.is_some() { AWAY / 8 } else { Duration::from_secs(1) });
    }
    open.into_iter().for_each(|o| end(o, to));
}

/// 自動の試験では、使っている人の機器を開かない（`output::usual` と同じ）
fn real() -> bool {
    std::env::var_os("LEMONTEAVIDEO_AUDIO_DEVICE").is_none()
}

/// つながっている機器の名前
pub fn list() -> Vec<String> {
    let v = if real() { os::list() } else { Vec::new() };
    #[cfg(debug_assertions)]
    let v = [v, fake::list()].concat();
    v
}

fn open_port(id: &str, to: Sink) -> Result<Box<dyn Open>, String> {
    #[cfg(debug_assertions)]
    if let Some(p) = fake::open(id, &to) {
        return Ok(Box::new(p));
    }
    os::Port::open(id, to).map(|p| Box::new(p) as _)
}

impl Open for os::Port {
    fn alive(&self) -> bool {
        self.alive()
    }
}

#[cfg(debug_assertions)]
pub use fake::{plug, send, unplug};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read() {
        let of = |b: [u8; 3]| parse(7, b).map(|m| (m.channel, m.what));
        assert_eq!(of([0x90, 60, 100]), Some((0, What::On { key: 60, vel: 100 })));
        assert_eq!(of([0x93, 60, 0]), Some((3, What::Off { key: 60 })));
        assert_eq!(of([0x8f, 60, 64]), Some((15, What::Off { key: 60 })));
        assert_eq!(of([0xb0, 64, 127]), Some((0, What::Cc { cc: 64, value: 127 })));
        assert_eq!(of([0xd0, 5, 0]), Some((0, What::Pressure(5))));
        assert_eq!([[0xe0, 0, 0], [0xe0, 0, 64], [0xe0, 127, 127]].map(of), [-1.0, 0.0, 1.0].map(|v| Some((0, What::Bend(v)))));
        for other in [[0xf8, 0, 0], [0xf0, 1, 2], [0xa0, 60, 5], [0x20, 1, 2]] {
            assert_eq!(of(other), None);
        }
    }

    /// 続いて届いたもの: 種類を省いた続き・途中に挟まる時計・長いもの・2 バイトのもの
    #[test]
    fn a_stream_is_cut_into_messages() {
        let cut = |b: &[u8]| {
            let mut v = Vec::new();
            split(b, |m| v.push(m));
            v
        };
        assert_eq!(cut(&[0x90, 60, 100, 62, 90, 0xf8, 0x80, 60, 0xfe, 0]), [[0x90, 60, 100], [0x90, 62, 90], [0x80, 60, 0]]);
        assert_eq!(cut(&[0xf0, 0x7e, 1, 2, 0xf7, 0xc1, 5, 6, 0xb0, 1, 2]), [[0xc1, 5, 0], [0xc1, 6, 0], [0xb0, 1, 2]]);
        assert!(cut(&[1, 2, 3, 0x90, 60]).is_empty());
    }

    #[test]
    fn names_are_told_apart() {
        let n = |v: &[&str]| number(v.iter().map(|s| s.to_string()).collect());
        assert_eq!(n(&["Keys", "Pads", "Keys", "", "Keys", ""]), ["Keys", "Pads", "Keys (2)", "MIDI", "Keys (3)", "MIDI (2)"]);
        assert_eq!(n(&["A (2)", "A", "A"]), ["A (2)", "A", "A (3)"]);
    }

    #[test]
    fn settings_are_kept() {
        let s = Settings { off: ["Pads".to_string()].into(), touch: Touch::Heavy };
        assert_eq!(Settings::from_json(&s.to_json()), s);
        assert_eq!(Settings::from_json(&Value::Null), Settings::default());
        // もう片方のアプリで変えた所は、そのまま
        let of = |off: &[&str], touch| Settings { off: off.iter().map(|n| n.to_string()).collect(), touch };
        let got = of(&["A", "B"], Touch::Light).with(&of(&["B"], Touch::Plain), &of(&["C"], Touch::Plain));
        assert_eq!(got, of(&["A", "C"], Touch::Light));
        assert_eq!(got.with(&of(&[], Touch::Plain), &of(&[], Touch::Fixed)), of(&["A", "C"], Touch::Fixed));
        for t in Touch::ALL {
            let v: Vec<u8> = (1..=127).map(|v| t.of(v)).collect();
            assert!(v.windows(2).all(|w| w[0] <= w[1]) && v[0] >= 1 && (t == Touch::Fixed || v[126] == 127), "{t:?}");
        }
    }

    /// つなぐと届き、抜くと、押したままの鍵とペダルが戻る。使わない機器は開かない
    #[test]
    fn a_device_comes_and_goes() {
        let got: Arc<Mutex<Vec<(String, u8, What)>>> = Arc::default();
        let g = got.clone();
        let away = Arc::new(AtomicBool::new(false));
        let a = away.clone();
        let hub = Hub::new(Some(Settings { off: ["test-off".to_string()].into(), touch: Touch::Fixed }), Arc::new(move |d, m| if d.starts_with("test-") { lock(&g).push((d.into(), m.channel, m.what)) }), || {}, move || a.load(Relaxed));
        let wait = |what: &str, f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed().as_secs() < 8, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let state = |name: &str| hub.devices().into_iter().find(|d| d.0 == name).map(|d| d.1);
        plug("test-keys");
        plug("test-off");
        wait("つながる", &|| state("test-keys") == Some(State::On) && state("test-off") == Some(State::Off));
        assert!(send("test-keys", [0x92, 60, 30]) && send("test-keys", [0x92, 64, 90]) && send("test-keys", [0x82, 60, 0]) && send("test-keys", [0xb2, 64, 127]));
        assert!(!send("test-off", [0x90, 60, 30]));
        let on = |key| What::On { key, vel: 100 };
        let name = "test-keys".to_string();
        assert_eq!(*lock(&got), [(name.clone(), 2, on(60)), (name.clone(), 2, on(64)), (name.clone(), 2, What::Off { key: 60 }), (name.clone(), 2, What::Cc { cc: 64, value: 127 })]);
        lock(&got).clear();
        unplug("test-keys");
        wait("抜けたと分かる", &|| state("test-keys").is_none() && lock(&got).len() >= 5);
        let v = lock(&got).clone();
        assert_eq!(v[0], (name.clone(), 2, What::Off { key: 64 }));
        assert!(v.contains(&(name.clone(), 2, What::Cc { cc: 64, value: 0 })) && v.contains(&(name, 2, What::Bend(0.0))));
        // しばらく離して、戻る
        plug("test-keys");
        wait("またつながる", &|| state("test-keys") == Some(State::On));
        lock(&got).clear();
        send("test-keys", [0x90, 5, 1]);
        away.store(true, Relaxed);
        wait("離す", &|| !send("test-keys", [0x80, 1, 1]));
        wait("押したままの鍵を離す", &|| lock(&got).iter().any(|g| g.2 == What::Off { key: 5 }));
        assert_eq!(state("test-keys"), Some(State::On));
        away.store(false, Relaxed);
        wait("戻る", &|| send("test-keys", [0x80, 1, 1]));
        unplug("test-keys");
        // 見回りの間に、抜いて差し直した
        plug("test-keys");
        wait("つながる", &|| send("test-keys", [0x90, 7, 1]));
        lock(&got).clear();
        unplug("test-keys");
        plug("test-keys");
        wait("差し直しても届く", &|| send("test-keys", [0x90, 8, 1]));
        assert!(lock(&got).iter().any(|g| g.2 == What::Off { key: 7 }));
        unplug("test-keys");
        // 使うことにすると、すぐに開く
        hub.change(Settings::default());
        wait("使う", &|| state("test-off") == Some(State::On));
        unplug("test-off");
    }

    /// OS の口を通して確かめる: 仮の機器を作って（Linux の ALSA と macOS の CoreMIDI には、その仕組みがある）、見つけて、開いて、受け取る
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_virtual_device_of_the_os() {
        const NAME: &str = "LTV test keys";
        let Some(keys) = os::keys::Keys::new(NAME) else {
            return lemonteavideo_core::testsupport::skip_optional("MIDI の仮の機器 (ALSA のシーケンサーか、CoreMIDI)");
        };
        let wait = |what: &str, f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed().as_secs() < 20, "{what}: {:?}", os::list());
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let find = || os::list().into_iter().find(|n| n.contains(NAME));
        wait("見つかる", &|| find().is_some());
        let got: Arc<Mutex<Vec<(i64, [u8; 3])>>> = Arc::default();
        let g = got.clone();
        let port = os::Port::open(&find().unwrap(), Arc::new(move |at, b| lock(&g).push((at, b)))).unwrap();
        let (from, all) = (now(), [[0x90, 60, 100], [0xb3, 64, 127], [0xe0, 5, 70], [0xc0, 7, 0], [0xd0, 90, 0], [0x82, 60, 0]]);
        keys.send(&all);
        wait("届く", &|| lock(&got).len() >= all.len());
        let v = std::mem::take(&mut *lock(&got));
        assert_eq!(v.iter().map(|m| m.1).collect::<Vec<_>>(), all);
        assert!(v.windows(2).all(|w| w[0].0 <= w[1].0) && v[0].0 >= from && v[5].0 <= now(), "{from} {v:?}");
        // 閉じたら、もう届かない。抜いたら、一覧から消える
        drop(port);
        keys.send(&all[..1]);
        std::thread::sleep(Duration::from_millis(100));
        assert!(lock(&got).is_empty());
        assert_eq!(os::Port::open("ない機器", Arc::new(|_, _| {})).err().as_deref(), Some(tr!("つながっていません")));
        drop(keys);
        wait("消える", &|| find().is_none());
    }
}

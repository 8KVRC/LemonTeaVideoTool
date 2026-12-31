//! 音声編集のための、プラグインの実体（CLAP・VST3 の音源とエフェクト）。
//!
//! 動画編集で使うもの（`clap::ClapAudio`・`vst3::Vst3Audio` と `window`）と違い、**画面と音の処理は同じ実体**: 画面で選んだ音が、そのまま鳴る。
//! - 作る・壊す・状態・画面は「メインのスレッド」（`desk`）、処理は音を作るスレッド。処理の側は鍵（`Live::dsp`）で守る。
//!   聞くときは、鍵が取れなければ待たずに、その回だけ素通しにする（音を止めない）。書き出しでは待つ
//! - 曲との対応は `Rack`: 曲にあるプラグインを `want` で伝えると、裏で作り、状態を入れ、なくなったものを片付ける。
//!   画面で変えた状態は `drain` で受け取って、曲に書き戻す
//! - 曲に保存するのは、状態（`Saved::state`）と、そのあとに入れる値（`Saved::params`。AI や、こちらの画面で決めたもの）

pub mod ara;
mod clap;
mod desk;
#[cfg(windows)]
mod pane;
#[cfg(not(windows))]
#[path = "pane_none.rs"]
mod pane;
mod vst3;
mod wires;

pub use pane::Shot;
pub use wires::Sample;

use crate::{Format, PluginInfo, Result, b64};
use lemonteavideo_core::PluginEffect;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use wires::Wires;

/// 曲の中の、プラグインを載せる所
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    /// トラックの ID（マスターは "master"）
    pub track: String,
    /// インサートの番号（None は、トラックの音源）
    pub insert: Option<u32>,
}

/// 曲に保存する設定
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    /// 状態（base64）
    pub state: Option<String>,
    /// 状態のあとに入れる値（プラグインの値の番号 → 値）
    pub params: BTreeMap<String, f64>,
}

impl Saved {
    fn of(e: &PluginEffect) -> Saved {
        Saved { state: e.state.clone(), params: e.params.clone() }
    }

    fn same(&self, e: &PluginEffect) -> bool {
        self.state == e.state && self.params == e.params
    }
}

/// プラグインの画面で変わって、曲に書き戻すもの
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub key: Key,
    pub saved: Saved,
    /// プラグインが、変わったと知らせたか。知らせのないものは、画面を閉じるとき・保存の前に見つけた違い
    pub told: bool,
}

/// 処理する所の、曲の中での位置と、その所のテンポ・拍子
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// 曲の頭からのサンプル
    pub pos: i64,
    pub playing: bool,
    pub bpm: f64,
    /// 曲の頭からの拍と、今の小節の頭（4 分音符 = 1）
    pub beat: f64,
    pub bar: f64,
    /// 小節の番号（はじめが 0）
    pub bar_no: i32,
    pub meter: (u16, u16),
    /// くり返す範囲（拍・秒）
    pub cycle: Option<(f64, f64)>,
    pub cycle_secs: Option<(f64, f64)>,
}

/// 処理の途中の出来事。`at` は、今作っている長さの中の位置（サンプル）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Happening {
    pub at: u32,
    pub what: What,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// `note` は、止めるときに指す番号。`cents` は高さのずれ
    On { note: i32, key: u8, vel: f32, cents: f32 },
    Off { note: i32, key: u8 },
    /// コントロールチェンジ（0〜1）
    Cc { cc: u8, value: f32 },
    /// ピッチベンド（-1〜1）
    Bend(f32),
    Pressure(f32),
    /// 値（プラグインの単位。VST3 は 0〜1）
    Param { id: u32, value: f64 },
}

/// 音のスレッドと、メインのスレッドの間でやり取りするもの
#[derive(Default)]
struct Bus {
    /// 処理に渡す値
    edits: Mutex<Vec<(u32, f64)>>,
    /// 処理の側で動いた値（画面のつまみに映す）
    moved: Mutex<HashMap<u32, f64>>,
    latency: AtomicU32,
    /// 処理を呼んだ回数
    ran: AtomicU64,
    /// オートメーションで動かしている値と、その時刻（プラグインが同じ値を返してきても、触ったことにしない）
    driven: Mutex<HashMap<u32, Instant>>,
    /// オートメーションで動かしている値の、動かしていないときの値（曲に書き戻すのは、こちら）
    base: Mutex<HashMap<u32, f64>>,
    /// 設定を入れ直した回数（動かしている値も戻るので、音の側が送り直す）
    turn: AtomicU64,
}

impl Bus {
    /// 処理に渡す値を取り出す（ほかのスレッドが入れている途中なら、次の回に）
    fn take_edits(&self) -> Vec<(u32, f64)> {
        self.edits.try_lock().map(|mut e| std::mem::take(&mut *e)).unwrap_or_default()
    }
}

/// 音の処理の側（形式ごと）
trait Dsp: Send {
    /// 入力と出力のバッファー
    fn wires(&mut self) -> (&mut Wires, &mut Wires);
    /// `n` サンプルを処理する。できなければ false（音は、そのまま通す）
    fn run(&mut self, n: usize, events: &mut dyn Iterator<Item = Happening>, at: &Place) -> bool;
    /// 止める・有効にし直す（メインのスレッドから）
    fn pause(&mut self);
    /// できたか
    fn resume(&mut self) -> bool;
    /// 止めて、有効にし直す（メインのスレッドから）。できたか
    fn restart(&mut self) -> bool {
        self.pause();
        self.resume()
    }
    /// 処理していない間の、値のやり取り（メインのスレッドから）
    fn flush(&mut self);
    /// 残った音を捨てる（音のスレッドから）。それだけでは足りなければ false
    fn reset(&mut self) -> bool;
    fn latency(&self) -> u32;
}

/// プラグインからの知らせ
struct News {
    /// 状態が変わった
    touched: bool,
    restart: bool,
    /// つまみをつかんでいる
    held: bool,
    /// 処理していない間でも、値のやり取りをしたい
    flush: bool,
    /// 画面を開きたい
    open: bool,
    /// 画面で変わった値
    values: Vec<(u32, f64)>,
}

enum Body {
    Clap(Arc<clap::Share>),
    Vst3(Arc<vst3::Share>),
}

thread_local! {
    /// 音のスレッドの役をしている間
    static AUDIO: Cell<bool> = const { Cell::new(false) };
}

/// 音のスレッドとして呼ぶ
fn audio<T>(f: impl FnOnce() -> T) -> T {
    let before = AUDIO.replace(true);
    let r = f();
    AUDIO.set(before);
    r
}

pub(crate) fn on_audio() -> bool {
    AUDIO.get()
}

pub(crate) fn on_main() -> bool {
    desk::here()
}

pub(crate) use desk::poke;

/// メインのスレッドだけが使うもの
#[derive(Default)]
struct Side {
    /// 曲にある設定（今の実体は、これと同じか、このあとで触ったもの）
    known: Saved,
    /// 作ったばかりの状態（状態のない設定に戻すとき）
    fresh: Option<Vec<u8>>,
    /// 最後に触った時刻（まだ曲に書き戻していない）
    touched: Option<Instant>,
    /// 処理を呼んだ回数と、それが増えた時刻
    ran: Option<(u64, Instant)>,
    /// 画面を開いた（知らせずに状態を変えるものがあるので、保存の前と、閉じるときに確かめる）
    seen: bool,
    /// 窓の場所
    place: Option<(i32, i32)>,
    /// 状態を読み取れないと知らせた（くり返さないように）
    mute: bool,
}

/// プラグインの実体
pub struct Live {
    /// 実体ごとの番号（窓の持ち主を見分ける）
    id: u64,
    pub info: PluginInfo,
    key: Key,
    rack: Weak<Inner>,
    // 落とす順: 処理を止めてから、実体を壊す
    dsp: Mutex<Box<dyn Dsp>>,
    body: Body,
    bus: Arc<Bus>,
    offline: bool,
    rate: f64,
    frames: usize,
    /// 値の今（番号 → 値）
    values: Mutex<HashMap<u32, f64>>,
    /// 値の文字（調べたもの）
    texts: Mutex<HashMap<(u32, u64), Option<String>>>,
    open: AtomicBool,
    side: Mutex<Side>,
    /// ARA2 の文書とのつながり（実体より後に落とす）
    ara: Option<ara::Bound>,
}

/// ARA2 専用のプラグインを、ふつうのエフェクトとして使おうとしたとき
pub fn only_ara() -> &'static str {
    tr!("このプラグインは ARA2 専用です。音声のトラックで、クリップをまるごと編集するときだけ使えます")
}

/// 触り終わってから、曲に書き戻すまで
const CALM: Duration = Duration::from_millis(400);
/// これだけ処理が呼ばれなければ、止まっているとみなす
const IDLE: Duration = Duration::from_millis(60);

impl Live {
    /// `lane` があれば、ARA2 のプラグインとして、その段を受け持つ
    fn create(rack: &Arc<Inner>, key: &Key, lane: Option<u32>, e: &PluginEffect) -> Result<Arc<Live>> {
        let info = crate::registry::loadable(&e.id)?;
        if lane.is_none() && info.ara_only() {
            return Err(only_ara().into());
        }
        let id = e.id.split_once(':').map_or("", |x| x.1);
        let (rate, frames) = (rack.rate as f64, rack.frames);
        let bus = Arc::new(Bus::default());
        let mut bound = None;
        let no = || tr!("このプラグインは ARA2 に対応していません").to_string();
        let (body, dsp): (Body, Box<dyn Dsp>) = match info.format {
            Format::Clap => {
                let i = Arc::new(clap::Share(crate::clap::Instance::make(&info.path, id, true)?));
                if let Some(l) = lane {
                    let f = ara::Factory::clap(&i.0).ok_or_else(no)?;
                    bound = Some(ara::Bound::clap(&i.0, rack.doc(&e.id, f)?, l)?);
                }
                let d = clap::ClapDsp::new(i.clone(), bus.clone(), rate, frames, rack.offline, rack.wide)?;
                (Body::Clap(i), Box::new(d))
            }
            Format::Vst3 => {
                // つなぐのは、初期化のすぐあと（ほかの何よりも先）
                let i = Arc::new(vst3::Share(crate::vst3::instance_with(&info.bundle, id, &mut |component| {
                    if let Some(l) = lane {
                        let f = ara::Factory::vst3(component).ok_or_else(no)?;
                        bound = Some(ara::Bound::vst3(component, rack.doc(&e.id, f)?, l)?);
                    }
                    Ok(())
                })?));
                let d = vst3::Vst3Dsp::new(i.clone(), bus.clone(), rate, frames, rack.offline, rack.wide)?;
                (Body::Vst3(i), Box::new(d))
            }
            _ => return Err(tr!("音声編集では使えない形式です").into()),
        };
        bus.latency.store(dsp.latency(), Ordering::Release);
        ALIVE.fetch_add(1, Ordering::AcqRel);
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let l = Arc::new(Live { id: NEXT.fetch_add(1, Ordering::Relaxed), info, key: key.clone(), rack: Arc::downgrade(rack), dsp: Mutex::new(dsp), body, bus, offline: rack.offline, rate, frames, values: Default::default(), texts: Default::default(), open: AtomicBool::new(false), side: Default::default(), ara: bound });
        let fresh = l.save();
        l.side.lock().unwrap().fresh = fresh;
        l.apply(Saved::of(e));
        // 入れた値で遅れが変わるものもあるので、使い始める前に落ち着かせる（書き出しでは、途中で動かし直さない）
        for _ in 0..4 {
            l.pump();
            l.reflect();
            if !l.news().restart {
                break;
            }
            l.restart();
        }
        l.read_values();
        l.side.lock().unwrap().touched = None;
        if let Some(b) = &l.ara {
            b.doc.attach(&l);
        }
        Ok(l)
    }

    /// 処理を止めている間に `f` をする
    fn paused(&self, f: impl FnOnce()) {
        let mut d = self.dsp.lock().unwrap();
        d.pause();
        f();
        let on = d.resume();
        self.late(d.latency());
        drop(d);
        self.awake(on);
    }

    /// 利用者に知らせる（書き出しでは、これがあると断る）
    fn trouble(&self, text: String) {
        if let Some(r) = self.rack.upgrade() {
            r.errors.lock().unwrap().push(text);
            (r.bell)();
        }
    }

    fn awake(&self, on: bool) {
        if !on {
            self.trouble(tf!("プラグイン「{}」を、有効にし直せませんでした。音が変わっているか、鳴っていません", self.info.name));
        }
    }

    /// 処理の側で動いた値を、画面の側に渡す（画面が開いていなくても。遅れが変わった知らせなどを、値で受け取って動くものがある）
    fn reflect(&self) {
        let moved = std::mem::take(&mut *self.bus.moved.lock().unwrap());
        if let Body::Vst3(v) = &self.body {
            moved.iter().for_each(|(id, x)| v.0.set_controller_value(*id, *x));
        }
    }

    fn save(&self) -> Option<Vec<u8>> {
        match &self.body {
            Body::Clap(c) => c.0.save_state(),
            Body::Vst3(v) => v.0.save_state(),
        }
    }

    fn load(&self, data: &[u8]) {
        // 状態を入れている間は、処理を止めておく
        let mut d = self.dsp.lock().unwrap();
        let ok = match &self.body {
            Body::Clap(c) => c.0.load_state(data),
            Body::Vst3(v) => v.0.load_state(data),
        };
        // オートメーションで動かしている値も、入れた状態の値に戻る（処理が動き出すと、また動くので、今のうちに読む）
        {
            let mut b = self.bus.base.lock().unwrap();
            b.iter_mut().for_each(|(id, v)| *v = self.get(*id).unwrap_or(*v));
        }
        // 状態で遅れが変わることがある（先読みの長さ・線形位相など）
        let on = d.restart();
        self.late(d.latency());
        drop(d);
        self.awake(on);
        // 「できない」と答えても、実は入っているものがある
        if !ok && self.save().as_deref() != Some(data) {
            self.trouble(tf!("プラグイン「{}」が、保存してある設定を読み込めませんでした", self.info.name));
        }
    }

    fn get(&self, id: u32) -> Option<f64> {
        match &self.body {
            Body::Clap(c) => c.0.get_value(id),
            Body::Vst3(v) => v.0.get_value(id),
        }
    }

    fn set(&self, id: u32, v: f64) {
        if let Body::Vst3(i) = &self.body {
            i.0.set_controller_value(id, v);
        }
        self.bus.edits.lock().unwrap().push((id, v));
        self.values.lock().unwrap().insert(id, v);
    }

    fn read_values(&self) {
        let mut m: HashMap<u32, f64> = self.info.params.iter().filter(|p| !p.hidden).filter_map(|p| p.key.parse().ok()).filter_map(|id| Some((id, self.get(id)?))).collect();
        // オートメーションで動かしているものは、動かしていないときの値を
        for (id, v) in self.bus.base.lock().unwrap().iter() {
            m.entry(*id).and_modify(|x| *x = *v);
        }
        *self.values.lock().unwrap() = m;
    }

    /// 遅れを知らせる（変わったら、エンジンが読み直す）
    fn late(&self, n: u32) {
        if self.bus.latency.swap(n, Ordering::AcqRel) != n
            && let Some(r) = self.rack.upgrade()
        {
            r.changed();
        }
    }

    fn restart(&self) {
        let mut d = self.dsp.lock().unwrap();
        let on = d.restart();
        self.late(d.latency());
        drop(d);
        self.awake(on);
    }

    /// 曲の設定に合わせる（取り消し・AI の操作・こちらの画面のつまみ）
    fn apply(&self, new: Saved) {
        let old = std::mem::replace(&mut self.side.lock().unwrap().known, new.clone());
        if old == new {
            return;
        }
        let set = |only: &BTreeMap<String, f64>| {
            for (k, v) in &new.params {
                if only.get(k) != Some(v)
                    && let Ok(id) = k.parse()
                {
                    self.set(id, *v);
                    self.bus.base.lock().unwrap().entry(id).and_modify(|b| *b = *v);
                }
            }
        };
        if old.state == new.state && old.params.keys().all(|k| new.params.contains_key(k)) {
            set(&old.params);
            self.bus.turn.fetch_add(1, Ordering::AcqRel);
            return;
        }
        let fresh = self.side.lock().unwrap().fresh.clone();
        match new.state.as_deref().and_then(b64::decode).or(fresh) {
            Some(s) => self.load(&s),
            // 状態のないプラグイン: 書いてない値は、はじめの値
            None => {
                for p in self.info.params.iter().filter(|p| old.params.contains_key(&p.key) && !new.params.contains_key(&p.key)) {
                    if let Ok(id) = p.key.parse() {
                        self.set(id, p.default);
                        self.bus.base.lock().unwrap().entry(id).and_modify(|b| *b = p.default);
                    }
                }
            }
        }
        set(&BTreeMap::new());
        // 入れた値が届いてから読む
        self.pump();
        self.read_values();
        self.bus.turn.fetch_add(1, Ordering::AcqRel);
        // 入れた状態が元の知らせは、触ったことにしない（遅れが変わった知らせは、捨てない）
        if self.news().restart {
            self.restart();
        }
        self.side.lock().unwrap().touched = None;
    }

    /// 知らせを受け取る
    fn news(&self) -> News {
        match &self.body {
            Body::Clap(c) => c.news(),
            Body::Vst3(v) => v.news(),
        }
    }

    /// 今の状態を、曲に書き戻すものとして出す。変わっていなければ何もしない
    fn capture(&self) {
        // 重なる所のために足した実体は、はじめの実体と同じ設定（曲には書き戻さない）
        if self.ara.as_ref().is_some_and(|a| a.lane > 0) {
            return;
        }
        let has = {
            let s = self.side.lock().unwrap();
            s.known.state.is_some() || s.fresh.is_some()
        };
        let base = self.bus.base.lock().unwrap().clone();
        let new = match self.save() {
            // オートメーションで動いている途中の値は、曲に入れない（読み込んだあとで、動かしていないときの値に直す）
            Some(s) => Saved { state: Some(b64::encode(&s)), params: base.iter().map(|(id, v)| (id.to_string(), *v)).collect() },
            // 読み取りに失敗しただけなので、前の状態を消さない
            None if has => {
                let mut s = self.side.lock().unwrap();
                s.touched = None;
                if !std::mem::replace(&mut s.mute, true) {
                    drop(s);
                    self.trouble(tf!("プラグイン「{}」の今の設定を、読み取れませんでした。画面で変えたところは、曲に保存されません", self.info.name));
                }
                return;
            }
            // 状態のないプラグインは、値で覚える
            None => Saved { state: None, params: self.info.params.iter().filter(|p| !p.hidden).filter_map(|p| { let id = p.key.parse().ok()?; Some((p.key.clone(), base.get(&id).copied().or_else(|| self.get(id)).filter(|v| *v != p.default)?)) }).collect() },
        };
        self.read_values();
        let told = {
            let mut s = self.side.lock().unwrap();
            let told = s.touched.take().is_some();
            s.mute = false;
            let known = s.known.state.clone().or_else(|| s.fresh.as_deref().map(b64::encode));
            if new == s.known || new.state.is_some() && new.state == known && new.params.is_empty() {
                return;
            }
            s.known = new.clone();
            told
        };
        if let Some(r) = self.rack.upgrade() {
            r.out.lock().unwrap().push(Change { key: self.key.clone(), saved: new, told });
            (r.bell)();
        }
    }

    /// 触ったかもしれないなら、書き戻す（保存の前・画面を閉じるとき）
    fn settle(&self) {
        let look = {
            let s = self.side.lock().unwrap();
            s.touched.is_some() || s.seen
        };
        if look {
            self.pump();
            self.side.lock().unwrap().seen = pane::is_open(self);
            self.capture();
        }
    }

    /// 処理が動いていなければ、画面で変えた値を処理に渡す
    fn pump(&self) {
        if !self.bus.edits.lock().unwrap().is_empty() || self.wants_flush() {
            self.dsp.lock().unwrap().flush();
        }
    }

    fn wants_flush(&self) -> bool {
        match &self.body {
            Body::Clap(c) => c.0.shared.flush.load(Ordering::Acquire),
            Body::Vst3(v) => !v.0.edits().queue.is_empty(),
        }
    }

    /// 定期に（メインのスレッドで）
    fn tick(self: &Arc<Self>) {
        if let Body::Clap(c) = &self.body {
            c.0.on_main_thread();
            c.0.run_timers();
        }
        if self.offline {
            return self.reflect();
        }
        let news = self.news();
        let now = Instant::now();
        let mut touched = news.touched;
        for (id, v) in &news.values {
            if self.bus.driven.lock().unwrap().get(id).is_some_and(|t| now - *t < Duration::from_secs(1)) {
                continue;
            }
            // 読むだけの値（メーターなど）の動きは、触ったことにしない
            touched |= self.values.lock().unwrap().get_mut(id).map(|x| *x = *v).is_some();
            self.bus.base.lock().unwrap().entry(*id).and_modify(|b| *b = *v);
        }
        if news.restart {
            self.restart();
        }
        let ran = self.bus.ran.load(Ordering::Acquire);
        let (idle, calm) = {
            let mut s = self.side.lock().unwrap();
            if touched || news.held && s.touched.is_some() {
                s.touched = Some(now);
            }
            let r = s.ran.get_or_insert((ran, now));
            if r.0 != ran {
                *r = (ran, now);
            }
            (now - r.1 > IDLE, s.touched.is_some_and(|t| now - t > CALM))
        };
        if idle && (news.flush || !self.bus.edits.lock().unwrap().is_empty()) {
            self.pump();
        }
        self.reflect();
        pane::tick(self);
        if news.open {
            self.show(&self.info.name);
        }
        if calm {
            self.pump();
            self.capture();
        }
    }

    fn show(self: &Arc<Self>, title: &str) {
        let (main, quiet) = self.rack.upgrade().map_or((0, false), |r| (r.main.load(Ordering::Acquire), r.quiet.load(Ordering::Acquire)));
        match pane::open(self, title, main, quiet) {
            Ok(()) => {
                self.side.lock().unwrap().seen = true;
                self.open.store(true, Ordering::Release);
                if let (Some(b), Some(r)) = (&self.ara, self.rack.upgrade()) {
                    b.doc.select(self, &r.selection.lock().unwrap().clone());
                }
            }
            Err(e) => {
                if let Some(r) = self.rack.upgrade() {
                    r.errors.lock().unwrap().push(format!("{}: {e}", self.info.name));
                    (r.bell)();
                }
            }
        }
    }

    fn close(&self) {
        // 閉じる前の最後の変化（知らせのないものも）
        self.settle();
        pane::close(self);
        self.side.lock().unwrap().seen = false;
        self.open.store(false, Ordering::Release);
        if let Some(r) = self.rack.upgrade() {
            (r.bell)();
        }
    }
}

/// 片付いていない実体の数
static ALIVE: AtomicUsize = AtomicUsize::new(0);

impl Drop for Live {
    fn drop(&mut self) {
        pane::close(self);
        // 実体そのものは、このあとすぐ（メインのスレッドで）落ちる
        desk::post(|| _ = ALIVE.fetch_sub(1, Ordering::AcqRel));
    }
}

/// アプリの終わりに呼ぶ。プラグインを使ったことがあれば、全部を片付けて（`wait` より長くは待たない）、すぐにプロセスを終える。
/// ふつうに終わると、読み込んだ DLL の後始末が動いて、そこで落ちるプラグインがある（もう保存も済んでいるので、動かさない）
pub fn quit(code: i32, wait: Duration) {
    if !desk::started() {
        return;
    }
    unmark();
    for r in racks() {
        let gone = std::mem::take(&mut *r.slots.lock().unwrap());
        drop(gone);
        ara::drop_docs(std::mem::take(&mut *r.docs.lock().unwrap()).into_values().collect());
    }
    let t = Instant::now();
    while ALIVE.load(Ordering::Acquire) > 0 && t.elapsed() < wait {
        std::thread::sleep(Duration::from_millis(5));
    }
    #[cfg(windows)]
    // SAFETY: 自分のプロセスを終えるだけ
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        use std::io::Write;
        let _ = std::io::stdout().flush();
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        // SAFETY: 後始末（atexit に登録されたもの。DLL のものも）を動かさずに、自分のプロセスを終えるだけ
        unsafe { libc::_exit(code) }
    }
}

/// 使う側の持つ手。最後の手を放すと、メインのスレッドで片付ける
pub struct Unit(ManuallyDrop<Arc<Live>>);

impl Clone for Unit {
    fn clone(&self) -> Unit {
        Unit(self.0.clone())
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        // SAFETY: このあと、使わない
        let l = unsafe { ManuallyDrop::take(&mut self.0) };
        if let Some(l) = Arc::into_inner(l)
            && !desk::here()
        {
            desk::post(move || drop(l));
        }
    }
}

impl Unit {
    /// 実体ごとの番号（作り直すと変わる）
    pub fn id(&self) -> u64 {
        self.0.id
    }

    pub fn info(&self) -> &PluginInfo {
        &self.0.info
    }

    /// 遅れ（サンプル）
    pub fn latency(&self) -> u32 {
        self.0.bus.latency.load(Ordering::Acquire)
    }

    /// 値の今（プラグインの単位）
    pub fn value(&self, id: u32) -> Option<f64> {
        self.0.values.lock().unwrap().get(&id).copied()
    }

    /// 値 `id` を、オートメーションで動かし始める（動かしていないときの値を、覚えておく）
    pub fn hold(&self, id: u32) {
        let now = self.value(id);
        if let Some(v) = now {
            self.0.bus.base.lock().unwrap().entry(id).or_insert(v);
        }
    }

    /// `ids` のほかの値を動かすのをやめる。戻す値を返す
    pub fn release(&self, ids: &[u32]) -> Vec<(u32, f64)> {
        let mut b = self.0.bus.base.lock().unwrap();
        let gone: Vec<(u32, f64)> = b.iter().filter(|x| !ids.contains(x.0)).map(|(id, v)| (*id, *v)).collect();
        gone.iter().for_each(|x| _ = b.remove(&x.0));
        gone
    }

    /// 設定を入れ直した回数（変わったら、動かしている値を送り直す）
    pub fn turn(&self) -> u64 {
        self.0.bus.turn.load(Ordering::Acquire)
    }

    /// 値 `v` の、プラグインの付ける文字。まだ聞いていなければ None（頼んでおく）
    pub fn text(&self, id: u32, v: f64) -> Option<String> {
        let mut t = self.0.texts.lock().unwrap();
        if let Some(s) = t.get(&(id, v.to_bits())) {
            return s.clone();
        }
        if t.len() > 4000 {
            t.clear();
        }
        t.insert((id, v.to_bits()), None);
        let l = Arc::downgrade(&self.0);
        desk::post(move || {
            let Some(l) = l.upgrade() else { return };
            let s = match &l.body {
                Body::Clap(c) => c.0.value_text(id, v),
                Body::Vst3(i) => i.0.value_text(id, v),
            };
            l.texts.lock().unwrap().insert((id, v.to_bits()), s);
        });
        None
    }

    /// 値の文字をまとめて（聞き終わるまで待つ）
    pub fn texts(&self, list: Vec<(u32, f64)>) -> Vec<Option<String>> {
        let (n, l) = (list.len(), Arc::downgrade(&self.0));
        desk::ask(Duration::from_secs(20), move || {
            let l = l.upgrade()?;
            Some(list.iter().map(|(id, v)| match &l.body {
                Body::Clap(c) => c.0.value_text(*id, *v),
                Body::Vst3(i) => i.0.value_text(*id, *v),
            }).collect())
        })
        .flatten()
        .unwrap_or_else(|| vec![None; n])
    }

    /// 文字（「-6 dB」など）を値に直す（プラグインが読めるものだけ。聞き終わるまで待つ）
    pub fn parse(&self, id: u32, text: &str) -> Option<f64> {
        let (l, text) = (Arc::downgrade(&self.0), text.to_string());
        desk::ask(Duration::from_secs(20), move || match &l.upgrade()?.body {
            Body::Clap(c) => c.0.value_of(id, &text),
            Body::Vst3(i) => i.0.value_of(id, &text),
        })?
    }

    pub fn is_open(&self) -> bool {
        self.0.open.load(Ordering::Acquire)
    }

    /// 開いている画面を撮る
    pub fn shot(&self) -> Option<Shot> {
        let l = Arc::downgrade(&self.0);
        desk::ask(Duration::from_secs(10), move || pane::shot(&*l.upgrade()?))?
    }

    /// 音を処理する。`fresh` なら入力を渡さず、できた音を `io` に足す（音源）。できなければ false で、`io` はそのまま
    pub fn run<S: Sample>(&self, io: [&mut [S]; 2], fresh: bool, events: &[Happening], at: &Place) -> bool {
        let l = &*self.0;
        l.bus.ran.fetch_add(1, Ordering::AcqRel);
        let mut d = match l.dsp.try_lock() {
            Ok(d) => d,
            Err(_) if l.offline => l.dsp.lock().unwrap(),
            Err(_) => return false,
        };
        if events.iter().any(|e| matches!(e.what, What::Param { .. }))
            && let Ok(mut m) = l.bus.driven.try_lock()
        {
            let now = Instant::now();
            m.extend(events.iter().filter_map(|e| if let What::Param { id, .. } = e.what { Some((id, now)) } else { None }));
        }
        let [left, right] = io;
        let (n, mut a, mut next, mut place) = (left.len(), 0, 0, *at);
        while a < n {
            let b = (a + l.frames).min(n);
            let (x, y) = (&mut left[a..b], &mut right[a..b]);
            let ins = d.wires().0;
            if fresh {
                ins.clear(b - a);
            } else {
                ins.put([&*x, &*y]);
            }
            // 最後の回には、残りの全部を
            let end = if b == n { events.len() } else { next + events[next..].partition_point(|e| (e.at as usize) < b) };
            let mut part = events[next..end].iter().map(|e| Happening { at: (e.at as usize).clamp(a, b - 1) as u32 - a as u32, ..*e });
            next = end;
            if !audio(|| d.run(b - a, &mut part, &place)) {
                return false;
            }
            d.wires().1.take([x, y], fresh);
            place.step((b - a) as f64, l.rate);
            a = b;
        }
        true
    }

    /// 残った音を捨てる（音のスレッドから）
    pub fn reset(&self) {
        let l = &self.0;
        let done = match l.dsp.try_lock() {
            Ok(mut d) => audio(|| d.reset()),
            Err(_) => false,
        };
        if !done {
            let w = Arc::downgrade(l);
            let again = move || {
                if let Some(l) = w.upgrade() {
                    l.restart();
                }
            };
            if l.offline {
                desk::ask(Duration::from_secs(20), again);
            } else {
                desk::post(again);
            }
        }
    }
}

impl Place {
    /// `n` サンプル進める
    fn step(&mut self, n: f64, rate: f64) {
        if self.playing {
            self.pos += n as i64;
            self.beat += n / rate * self.bpm / 60.0;
        }
    }
}

// ---------------------------------------------------------------------------
// 曲との対応
// ---------------------------------------------------------------------------

/// 用意の様子
#[derive(Clone)]
pub enum Phase {
    Loading,
    Ready(Unit),
    Failed(String),
}

struct Held {
    id: String,
    /// ARA2 のプラグインとして使う
    ara: bool,
    want: Saved,
    phase: Phase,
    /// 頼んだ番号（古い頼みの結果を入れないように）
    turn: u64,
    /// 最後に見た、プラグインの一覧の版
    seen: u64,
    /// できたら画面を開く
    open: Option<String>,
}

struct Inner {
    rate: u32,
    frames: usize,
    wide: bool,
    offline: bool,
    /// (場所, ARA2 で鳴らす段。ふつうは 0)
    slots: Mutex<BTreeMap<(Key, u32), Held>>,
    /// ARA2: プラグインの ID ごとの、曲の中身と文書
    scores: Mutex<HashMap<String, Arc<ara::Score>>>,
    /// 編集を曲に書き戻した（次に渡された曲が、前に渡されたものと同じでも、合わせ直す。書き戻してすぐ取り消したときなど）
    stale: AtomicBool,
    docs: Mutex<BTreeMap<String, Arc<ara::Doc>>>,
    asks: Arc<Mutex<Vec<ara::Ask>>>,
    selection: Mutex<ara::Selection>,
    out: Mutex<Vec<Change>>,
    errors: Mutex<Vec<String>>,
    bell: Box<dyn Fn() + Send + Sync>,
    version: AtomicU64,
    /// 本体の窓
    main: AtomicUsize,
    /// 画面を、見えない所に開く
    quiet: AtomicBool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        ara::drop_docs(std::mem::take(&mut *self.docs.lock().unwrap()).into_values().collect());
    }
}

impl Inner {
    /// プラグイン `id` の、ARA2 の文書（なければ、今の曲で作る）
    fn doc(self: &Arc<Self>, id: &str, f: ara::Factory) -> Result<Arc<ara::Doc>> {
        if let Some(d) = self.docs.lock().unwrap().get(id) {
            return Ok(d.clone());
        }
        let score = self.scores.lock().unwrap().get(id).cloned().unwrap_or_default();
        let w = Arc::downgrade(self);
        let d = ara::Doc::new(f, &score.name, self.asks.clone(), move || {
            if let Some(r) = w.upgrade() {
                (r.bell)();
            }
        })?;
        d.sync(&score);
        self.docs.lock().unwrap().insert(id.into(), d.clone());
        Ok(d)
    }

    /// 文書を、今の曲に合わせる（使わなくなったものは片付ける）
    fn sync(&self) {
        let docs = self.docs.lock().unwrap().clone();
        for (id, d) in docs {
            // 合わせるのは長くかかることがあるので、鍵は先に放す
            let score = self.scores.lock().unwrap().get(&id).cloned();
            match score {
                Some(s) => {
                    if d.sync(&s) {
                        self.show_selection();
                    }
                }
                None => {
                    d.clear();
                    self.docs.lock().unwrap().remove(&id);
                }
            }
        }
        self.changed();
    }

    /// 選んでいるクリップを、開いている画面に伝える
    fn show_selection(&self) {
        let s = self.selection.lock().unwrap().clone();
        for l in self.lives().into_iter().filter(|l| l.open.load(Ordering::Acquire)) {
            if let Some(b) = l.ara.as_ref().filter(|b| b.doc.holds(&l, &s)) {
                b.doc.select(&l, &s);
            }
        }
    }

    fn changed(&self) {
        self.version.fetch_add(1, Ordering::AcqRel);
        (self.bell)();
    }

    fn lives(&self) -> Vec<Arc<Live>> {
        self.slots.lock().unwrap().values().filter_map(|h| if let Phase::Ready(u) = &h.phase { Some(Arc::clone(&u.0)) } else { None }).collect()
    }
}

/// 読み込んでいる間だけ置いておくファイル（中身はプラグインの ID）と、置いた時刻。残っていれば、前は読み込みの途中で落ちた
static GUARD: Mutex<Option<(PathBuf, Option<Instant>)>> = Mutex::new(None);

/// 読み込んでいる間、`file` の名前にプロセスの番号を付けたファイルを置くようにする。前に読み込みの途中で落ちていれば、そのプラグインの ID を返して、
/// ファイルを消す（今動いているほかのウィンドウのものは、落ちたのではない）
pub fn guard(file: &Path) -> Option<String> {
    let (dir, stem, ext) = (file.parent()?, file.file_stem()?.to_str()?, file.extension()?.to_str()?);
    *GUARD.lock().unwrap() = Some((dir.join(format!("{stem}_{}.{ext}", std::process::id())), None));
    for p in std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == ext)) {
        let Some(n) = p.file_stem().and_then(|s| s.to_str()?.strip_prefix(stem)?.strip_prefix('_')?.parse::<u32>().ok()) else { continue };
        if n != std::process::id() && running(n) {
            continue;
        }
        let id = std::fs::read_to_string(&p).ok().filter(|s| !s.is_empty());
        let _ = std::fs::remove_file(&p);
        // ほかにもあれば、次に起動したときに
        if id.is_some() {
            return id;
        }
    }
    None
}

/// プロセス `pid` が、このソフトの、今動いているウィンドウか
#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    // SAFETY: 開いたものは閉じる。書き込む先は、渡した長さまで
    let name = unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let (mut code, mut buf, mut n) = (0u32, [0u16; 1024], 1024u32);
        let on = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32 && QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        if !on {
            return false;
        }
        String::from_utf16_lossy(&buf[..n as usize])
    };
    // 番号は、終わったあとで、ほかのソフトに使われることがある
    std::env::current_exe().is_ok_and(|e| e.file_name().map(|n| n.to_ascii_lowercase()) == Path::new(&name).file_name().map(|n| n.to_ascii_lowercase()))
}

#[cfg(not(windows))]
fn running(pid: u32) -> bool {
    // SAFETY: シグナル 0 は、あるかどうかを調べるだけで、何も送らない（0 と負の番号は、プロセスのまとまりを指すので除く）
    let alive = libc::pid_t::try_from(pid).is_ok_and(|p| p > 0 && unsafe { libc::kill(p, 0) } == 0);
    // 番号は、終わったあとで、ほかのソフトに使われることがある
    alive && program(pid).is_none_or(|p| std::env::current_exe().is_ok_and(|e| e.file_name() == p.file_name()))
}

/// プロセスの実行ファイル（調べられなければ None）
#[cfg(target_os = "linux")]
fn program(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(target_os = "macos")]
fn program(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut b = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: b は、渡した長さまで書き込める
    let n = unsafe { libc::proc_pidpath(pid as libc::c_int, b.as_mut_ptr().cast(), b.len() as u32) };
    b.truncate(usize::try_from(n).ok().filter(|n| *n > 0)?);
    Some(std::ffi::OsString::from_vec(b).into())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn program(_pid: u32) -> Option<PathBuf> {
    None
}

fn marked<T>(id: &str, f: impl FnOnce() -> T) -> T {
    let put = |t: Option<Instant>| GUARD.lock().unwrap().as_mut().map(|g| { g.1 = t; g.0.clone() });
    if let Some(p) = put(Some(Instant::now())) {
        let _ = p.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(p, id);
    }
    let r = f();
    if let Some(p) = put(None) {
        let _ = std::fs::remove_file(p);
    }
    r
}

/// 読み込んでいる間に、ふつうに閉じた（落ちたのではない）。長く返ってこないものは、残しておいて、次に起動したときに聞く
fn unmark() {
    if let Some((p, Some(t))) = &*GUARD.lock().unwrap()
        && t.elapsed() < Duration::from_secs(60)
    {
        let _ = std::fs::remove_file(p);
    }
}

static RACKS: Mutex<Vec<Weak<Inner>>> = Mutex::new(Vec::new());

fn racks() -> Vec<Arc<Inner>> {
    let mut r = RACKS.lock().unwrap();
    r.retain(|r| r.strong_count() > 0);
    r.iter().filter_map(Weak::upgrade).collect()
}

/// 定期に（メインのスレッドで）
fn tick() {
    for r in racks() {
        r.lives().iter().for_each(Live::tick);
        let docs: Vec<_> = r.docs.lock().unwrap().values().cloned().collect();
        docs.iter().for_each(|d| d.tick(r.offline));
        pane::stack(r.main.load(Ordering::Acquire));
    }
}

/// 急ぎの呼び出し（メインのスレッドで。プラグインがメニューを出している間も）
fn urgent() {
    for l in racks().iter().flat_map(|r| r.lives()) {
        if let Body::Clap(c) = &l.body {
            c.0.on_main_thread();
        }
    }
}

/// 曲のプラグインの置き場（サンプリングレートと内部処理の組につき 1 つ。書き出しでは、別のものを作る）
pub struct Rack(Arc<Inner>);

impl Rack {
    /// `frames` は、1 回の処理の長さの上限。`wide` は 64-bit float の曲。`bell` は、何かが変わるたびに呼ぶ
    pub fn new(rate: u32, frames: usize, wide: bool, offline: bool, bell: impl Fn() + Send + Sync + 'static) -> Rack {
        let r = Arc::new(Inner { rate, frames, wide, offline, slots: Default::default(), scores: Default::default(), stale: AtomicBool::new(false), docs: Default::default(), asks: Default::default(), selection: Default::default(), out: Default::default(), errors: Default::default(), bell: Box::new(bell), version: AtomicU64::new(1), main: AtomicUsize::new(0), quiet: AtomicBool::new(false) });
        RACKS.lock().unwrap().push(Arc::downgrade(&r));
        Rack(r)
    }

    /// 本体の窓（プラグインの窓を、その上に置く）
    pub fn set_main(&self, hwnd: usize) {
        self.0.main.store(hwnd, Ordering::Release);
    }

    /// 画面を、見えない所に開くようにする（画像を撮る・試験）
    pub fn set_quiet(&self, on: bool) {
        self.0.quiet.store(on, Ordering::Release);
    }

    /// 曲にあるプラグインの全部を伝える（変わるたびに）
    pub fn want(&self, list: &[(Key, &PluginEffect)]) {
        self.want_with(list, HashMap::new());
    }

    /// `want` に、ARA2 のプラグイン（ID ごと）に渡す曲の中身を付けたもの。中身にあるトラックのものだけが、ARA2 で動く
    pub fn want_with(&self, list: &[(Key, &PluginEffect)], scores: HashMap<String, ara::Score>) {
        static TURN: AtomicU64 = AtomicU64::new(1);
        // クリップが重なる分だけ、鳴らす段を足す
        let lanes = |k: &Key, id: &str| scores.get(id).filter(|s| s.seqs.iter().any(|q| q.key == *k)).map(|s| s.clips.iter().filter(|c| c.track == *k).filter_map(|c| c.lane).max().unwrap_or(0));
        let list: Vec<((Key, u32), &PluginEffect, bool)> = list.iter().flat_map(|(k, e)| { let n = lanes(k, &e.id); (0..=n.unwrap_or(0)).map(move |l| ((k.clone(), l), *e, n.is_some())) }).collect();
        {
            let mut old = self.0.scores.lock().unwrap();
            let same = !self.0.stale.swap(false, Ordering::AcqRel) && old.len() == scores.len() && scores.iter().all(|(k, s)| old.get(k).is_some_and(|o| **o == *s));
            if !same {
                *old = scores.into_iter().map(|(k, s)| (k, Arc::new(s))).collect();
                drop(old);
                let r = Arc::downgrade(&self.0);
                desk::post(move || {
                    if let Some(r) = r.upgrade() {
                        r.sync();
                    }
                });
            }
        }
        let now = crate::registry::generation();
        let mut s = self.0.slots.lock().unwrap();
        let mut gone: Vec<Held> = Vec::new();
        let keys: std::collections::HashSet<&(Key, u32)> = list.iter().map(|l| &l.0).collect();
        let old: Vec<(Key, u32)> = s.keys().filter(|k| !keys.contains(k)).cloned().collect();
        gone.extend(old.iter().filter_map(|k| s.remove(k)));
        for (k, e, ara) in &list {
            if let Some(h) = s.get_mut(k).filter(|h| h.id == e.id && h.ara == *ara) {
                // 一覧が変わった（信頼した・調べ直した・使わないようにした）: 使えなかったものはやり直し、使えなくなったものはやめる
                let again = h.seen != now && (matches!(h.phase, Phase::Failed(_)) || crate::registry::loadable(&e.id).is_err());
                h.seen = now;
                if !again {
                    if !h.want.same(e) {
                        h.want = Saved::of(e);
                        if let Phase::Ready(u) = &h.phase {
                            let (l, new) = (Arc::downgrade(&u.0), h.want.clone());
                            desk::post(move || {
                                if let Some(l) = l.upgrade() {
                                    l.apply(new);
                                }
                            });
                        }
                    }
                    continue;
                }
            }
            let turn = TURN.fetch_add(1, Ordering::Relaxed);
            let open = s.get(k).and_then(|h| h.open.clone());
            gone.extend(s.insert(k.clone(), Held { id: e.id.clone(), ara: *ara, want: Saved::of(e), phase: Phase::Loading, turn, seen: now, open }));
            let (r, k, e, lane) = (Arc::downgrade(&self.0), k.clone(), (*e).clone(), ara.then_some(k.1));
            desk::post(move || {
                let Some(r) = r.upgrade() else { return };
                // 待っている間に、なくなったか、設定が変わった
                let ours = |h: &&mut Held| h.turn == turn;
                let Some(e) = r.slots.lock().unwrap().get_mut(&k).filter(ours).map(|h| PluginEffect { state: h.want.state.clone(), params: h.want.params.clone(), ..e }) else { return };
                let made = marked(&e.id, || Live::create(&r, &k.0, lane, &e));
                let mut open = None;
                if let Some(h) = r.slots.lock().unwrap().get_mut(&k).filter(ours) {
                    let new = h.want.clone();
                    h.phase = match made {
                        Ok(l) => {
                            open = Some((l.clone(), h.open.take(), new));
                            Phase::Ready(Unit(ManuallyDrop::new(l)))
                        }
                        Err(e) => Phase::Failed(e),
                    };
                }
                if let Some((l, title, new)) = open {
                    l.apply(new);
                    if let Some(t) = title {
                        l.show(&t);
                    }
                }
                r.changed();
            });
        }
        drop(s);
        // 片付けは、鍵を放してから
        drop(gone);
    }

    /// 用意できた実体
    pub fn unit(&self, k: &Key, id: &str) -> Option<Unit> {
        match &self.0.slots.lock().unwrap().get(&(k.clone(), 0)).filter(|h| h.id == id)?.phase {
            Phase::Ready(u) => Some(u.clone()),
            _ => None,
        }
    }

    pub fn phase(&self, k: &Key) -> Option<Phase> {
        self.0.slots.lock().unwrap().get(&(k.clone(), 0)).map(|h| h.phase.clone())
    }

    /// 用意しているものの数
    pub fn loading(&self) -> usize {
        self.0.slots.lock().unwrap().values().filter(|h| matches!(h.phase, Phase::Loading)).count()
    }

    /// 使えなかったもの（場所, プラグインの ID, 理由）
    pub fn failed(&self) -> Vec<(Key, String, String)> {
        self.0.slots.lock().unwrap().iter().filter_map(|(k, h)| if let Phase::Failed(e) = &h.phase { Some((k.0.clone(), h.id.clone(), e.clone())) } else { None }).collect()
    }

    /// できあがる・遅れが変わるたびに増える
    pub fn version(&self) -> u64 {
        self.0.version.load(Ordering::Acquire)
    }

    /// 全部の用意が終わるのを待つ（書き出しの前）
    pub fn wait(&self, stop: &AtomicBool) {
        let (mut t, mut left) = (Instant::now(), self.loading());
        while left > 0 && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(5));
            let n = self.loading();
            if n != left {
                (t, left) = (Instant::now(), n);
            }
            // 1 つのために待つ長さの上限（大きな音源は、読み込みに 1 分かかることがある）
            if t.elapsed() > Duration::from_secs(180) {
                self.0.slots.lock().unwrap().values_mut().filter(|h| matches!(h.phase, Phase::Loading)).for_each(|h| (h.phase, h.turn) = (Phase::Failed(tr!("応答がありません").into()), 0));
                return;
            }
        }
    }

    /// 画面を開く（開いていれば前に出す）。まだ用意しているなら、できてから
    pub fn open(&self, k: &Key, title: &str) {
        let mut s = self.0.slots.lock().unwrap();
        let Some(h) = s.get_mut(&(k.clone(), 0)) else { return };
        match &h.phase {
            Phase::Ready(u) => {
                let (l, title) = (Arc::downgrade(&u.0), title.to_string());
                desk::post(move || {
                    if let Some(l) = l.upgrade() {
                        l.show(&title);
                    }
                });
            }
            Phase::Loading => h.open = Some(title.into()),
            Phase::Failed(_) => {}
        }
    }

    pub fn close(&self, k: &Key) {
        if let Some(Phase::Ready(u)) = self.phase(k) {
            desk::post(move || u.0.close());
        }
    }

    /// 画面の開いているものがあるか
    pub fn any_open(&self) -> bool {
        self.0.slots.lock().unwrap().values().any(|h| matches!(&h.phase, Phase::Ready(u) if u.is_open()))
    }

    /// 用意できているものの全部
    pub fn units(&self) -> Vec<Unit> {
        self.0.slots.lock().unwrap().values().filter_map(|h| if let Phase::Ready(u) = &h.phase { Some(u.clone()) } else { None }).collect()
    }

    /// 画面で変わって、曲に書き戻す設定
    pub fn drain(&self) -> Vec<Change> {
        let v = std::mem::take(&mut *self.0.out.lock().unwrap());
        // 曲と同じものとして覚える（書き戻したあとの `want` で、入れ直さないように）
        let mut s = self.0.slots.lock().unwrap();
        for c in &v {
            if let Some(h) = s.get_mut(&(c.key.clone(), 0)) {
                h.want = c.saved.clone();
            }
        }
        v
    }

    /// 触っている途中のものも、今すぐ全部書き戻す（保存・書き出しの前）。`wait` より長くは待たない
    pub fn settle(&self, wait: Duration) -> Vec<Change> {
        let r = self.0.clone();
        if r.slots.lock().unwrap().values().any(|h| matches!(h.phase, Phase::Ready(_))) {
            desk::ask(wait, move || {
                r.lives().iter().for_each(|l| l.settle());
                let docs: Vec<_> = r.docs.lock().unwrap().values().cloned().collect();
                docs.iter().for_each(|d| d.settle());
            });
        }
        self.drain()
    }

    // --- ARA2 ---

    /// トラックの ARA2 のプラグイン `id` の、鳴らす実体（段の順）と、鳴らせるようになったクリップの段。全部の用意ができるまでは None
    pub fn ara(&self, k: &Key, id: &str) -> Option<(Vec<Unit>, Arc<HashMap<String, u32>>)> {
        let units: Vec<Option<Unit>> = self.0.slots.lock().unwrap().range((k.clone(), 0)..=(k.clone(), u32::MAX)).filter(|(_, h)| h.id == id && h.ara).map(|(_, h)| if let Phase::Ready(u) = &h.phase { Some(u.clone()) } else { None }).collect();
        let units: Vec<Unit> = units.into_iter().collect::<Option<_>>()?;
        let d = self.0.docs.lock().unwrap().get(id).cloned()?;
        (!units.is_empty()).then(|| (units, d.placed(k)))
    }

    /// ARA2 のプラグインの画面で変わって、曲に書き戻すもの
    pub fn drain_ara(&self) -> Vec<ara::AraNews> {
        let v: Vec<ara::AraNews> = self.docs().iter().flat_map(|d| d.drain()).collect();
        if !v.is_empty() {
            self.0.stale.store(true, Ordering::Release);
        }
        v
    }

    fn docs(&self) -> Vec<Arc<ara::Doc>> {
        self.0.docs.lock().unwrap().values().cloned().collect()
    }

    /// プラグインの画面からの、再生などの頼み
    pub fn asks(&self) -> Vec<ara::Ask> {
        std::mem::take(&mut *self.0.asks.lock().unwrap())
    }

    /// 調べている素材の名前と、割合
    pub fn studying(&self) -> Option<(String, f32)> {
        self.docs().iter().find_map(|d| d.busy())
    }

    /// 選んでいるクリップを、開いている画面に伝える
    pub fn select(&self, s: ara::Selection) {
        if *self.0.selection.lock().unwrap() == s {
            return;
        }
        *self.0.selection.lock().unwrap() = s;
        if self.0.docs.lock().unwrap().is_empty() {
            return;
        }
        let r = Arc::downgrade(&self.0);
        desk::post(move || {
            if let Some(r) = r.upgrade() {
                r.show_selection();
            }
        });
    }

    /// クリップの音符を、プラグインから読む（まだ調べていなければ None）
    pub fn notes(&self, clip: &str) -> Option<Vec<ara::AraNote>> {
        let (docs, clip) = (self.docs(), clip.to_string());
        desk::ask(Duration::from_secs(20), move || docs.iter().find_map(|d| d.notes(&clip)))?
    }

    /// 頼んだことが、全部終わるのを待つ（書き出しの前。`stop` で、待つのをやめる）
    pub fn calm(&self, stop: &AtomicBool) {
        if desk::here() {
            return;
        }
        let done = Arc::new(AtomicBool::new(false));
        let (d, t) = (done.clone(), Instant::now());
        desk::post(move || d.store(true, Ordering::Release));
        while !done.load(Ordering::Acquire) && !stop.load(Ordering::Relaxed) && t.elapsed() < Duration::from_secs(600) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 長さを変えたクリップも、プラグイン `id` に渡せるか（用意ができるまでは None）
    pub fn stretches(&self, id: &str) -> Option<bool> {
        self.0.docs.lock().unwrap().get(id).map(|d| d.stretches)
    }

    /// 画面を開けなかったなどの知らせ
    pub fn errors(&self) -> Vec<String> {
        let mut v = std::mem::take(&mut *self.0.errors.lock().unwrap());
        v.extend(self.docs().iter().flat_map(|d| d.problems()));
        v
    }
}

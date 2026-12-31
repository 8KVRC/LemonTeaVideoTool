//! 外部のプラグイン（CLAP・VST3）を、エンジンのエフェクトと音源として使う。実体は `lemonteavideo_plugin::live`。

use crate::Float;
use crate::event::{Event, Instrument, Kind};
use crate::fx::{Ctx, Effect};
use lemonteavideo_plugin::live::{Happening, Key, Place, Unit, What};
use lemonteavideo_song::model::{Fx, Source};
use lemonteavideo_song::{Song, TICKS, Tick};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub use lemonteavideo_core::PluginEffect;
pub use lemonteavideo_plugin::live::{self, Phase, Rack, Saved};

/// エンジンの音の型を、プラグインの側の決まりで使う
#[repr(transparent)]
#[derive(Clone, Copy)]
struct Wire<S>(S);

impl<S: Float> live::Sample for Wire<S> {
    fn wide(self) -> f64 {
        self.0.to_f64()
    }
    fn narrow(v: f64) -> Self {
        Wire(S::from_f64(v))
    }
}

fn wires<S: Float>([l, r]: [&mut [S]; 2]) -> [&mut [Wire<S>]; 2] {
    // SAFETY: `Wire` は、中身と同じ形
    [l, r].map(|s| unsafe { &mut *(s as *mut [S] as *mut [Wire<S>]) })
}

/// マスターの ID
const MASTER: &str = lemonteavideo_song::edit::MASTER;

/// トラック `track` の音源（`insert` が None）か、インサートの場所
pub fn key(track: &str, insert: Option<u32>) -> Key {
    Key { track: track.into(), insert }
}

/// 曲にあるプラグインの全部
pub fn all(song: &Song) -> Vec<(Key, &PluginEffect)> {
    let mut v = Vec::new();
    for t in &song.tracks {
        if let Source::Plugin { plugin } = &t.source {
            v.push((key(&t.id, None), &**plugin));
        }
    }
    let strips = song.tracks.iter().map(|t| (t.id.as_str(), &t.channel)).chain([(MASTER, &*song.master)]);
    for (id, c) in strips {
        v.extend(c.inserts.iter().filter_map(|i| if let Fx::Plugin(p) = &i.fx { Some((key(id, Some(i.id)), &**p)) } else { None }));
    }
    v
}

/// 鳴らすのに要るものだけ（切ってあるエフェクト・鳴らないトラックのものは除く）
pub fn heard(song: &Song) -> Vec<(Key, &PluginEffect)> {
    let on = song.audible();
    let used = |k: &Key| {
        let c = if k.track == MASTER { &song.master } else { &song.track(&k.track).expect("曲のトラック").channel };
        (k.track == MASTER || on.contains(&k.track)) && k.insert.is_none_or(|i| c.inserts.iter().any(|x| x.id == i && x.on))
    };
    all(song).into_iter().filter(|x| used(&x.0)).collect()
}

/// 曲の `key` のプラグインの設定を、`s` に替える編集
pub fn replace(song: &Song, key: &Key, s: &Saved) -> Option<lemonteavideo_song::Op> {
    use lemonteavideo_song::Op;
    let new = |p: &PluginEffect| Arc::new(PluginEffect { state: s.state.clone(), params: s.params.clone(), ..p.clone() });
    match key.insert {
        None => {
            let t = song.track(&key.track)?;
            let Source::Plugin { plugin } = &t.source else { return None };
            Some(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(Source::Plugin { plugin: new(plugin) }), fixed: None, index: None })
        }
        Some(id) => {
            let c = if key.track == MASTER { &song.master } else { &song.track(&key.track)?.channel };
            let mut inserts = c.inserts.clone();
            let i = inserts.iter_mut().find(|i| i.id == id)?;
            let Fx::Plugin(p) = &i.fx else { return None };
            i.fx = Fx::Plugin(new(p));
            Some(Op::SetInserts { track: key.track.clone(), inserts })
        }
    }
}

/// 曲の中での位置（テンポ・拍子・小節・くり返し）
fn place(c: &Ctx) -> Place {
    let quarter = |t: f64| t / TICKS as f64;
    let secs = c.pos as f64 / c.rate;
    let t = c.map.tick(secs);
    let whole = t.floor() as Tick;
    let m = c.map.meter(whole);
    let cycle = c.cycle.map(|(a, b)| (a as f64 / c.rate, b as f64 / c.rate));
    Place {
        pos: c.pos,
        playing: c.playing,
        bpm: c.map.bpm(t),
        beat: quarter(t),
        bar: quarter(c.map.bar_of(whole).0 as f64),
        bar_no: c.map.bar_beat(whole).0 as i32,
        meter: (m.num as u16, m.den as u16),
        cycle: cycle.map(|(a, b)| (quarter(c.map.tick(a)), quarter(c.map.tick(b)))),
        cycle_secs: cycle,
    }
}

/// オートメーションで動かしている値: 番号 → 最後に送った値
#[derive(Default)]
struct Moved {
    last: BTreeMap<u32, f64>,
    /// 最後に見た、設定を入れ直した回数
    turn: u64,
}

impl Moved {
    /// 送る値を足す（前と同じなら送らない）
    fn set(&mut self, unit: &Unit, id: u32, value: f64, to: &mut Vec<Happening>) {
        // 設定を入れ直すと、動かしている値も戻るので、送り直す
        let turn = unit.turn();
        if std::mem::replace(&mut self.turn, turn) != turn {
            self.last.values_mut().for_each(|v| *v = f64::NAN);
        }
        let m = self.last.entry(id).or_insert_with(|| {
            unit.hold(id);
            f64::NAN
        });
        if *m != value {
            *m = value;
            to.push(Happening { at: 0, what: What::Param { id, value } });
        }
    }

    /// `ids` のほかの値を、動かしていないときの値に戻す
    fn keep(&mut self, unit: &Unit, ids: &[u32], to: &mut Vec<Happening>) {
        self.last.retain(|id, _| ids.contains(id));
        to.extend(unit.release(ids).into_iter().map(|(id, value)| Happening { at: 0, what: What::Param { id, value } }));
    }
}

pub struct PlugFx {
    unit: Unit,
    next: Vec<Happening>,
    moved: Moved,
}

impl PlugFx {
    pub fn new(unit: Unit) -> PlugFx {
        PlugFx { unit, next: Vec::new(), moved: Moved::default() }
    }
}

impl<S: Float> Effect<S> for PlugFx {
    fn process(&mut self, io: [&mut [S]; 2], ctx: &Ctx) {
        // 動かし直している間は、そのまま通る。値は、次の回に送る
        if self.unit.run(wires(io), false, &self.next, &place(ctx)) {
            self.next.clear();
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        self.moved.set(&self.unit, i, v, &mut self.next);
    }

    fn lanes(&mut self, ids: &[u32]) {
        self.moved.keep(&self.unit, ids, &mut self.next);
    }

    fn latency(&self) -> u32 {
        self.unit.latency()
    }

    fn reset(&mut self) {
        self.unit.reset();
    }

    fn tag(&self) -> u64 {
        self.unit.id()
    }
}

/// クリップをまるごと読んで鳴らすプラグイン（ARA2）
pub struct Ara {
    /// インサートの番号
    pub insert: u32,
    /// 鳴らす実体（段の順）と、クリップの段
    pub units: Vec<Unit>,
    pub clips: Arc<HashMap<String, u32>>,
}

/// `Ara` を、エンジンで鳴らす。段ごとの音に、クリップの音量とフェード（`level`）を掛けて足す
pub struct AraVoice<S> {
    ara: Ara,
    buf: [Vec<S>; 2],
}

impl<S: Float> AraVoice<S> {
    pub fn new(ara: Ara) -> AraVoice<S> {
        AraVoice { ara, buf: [Vec::new(), Vec::new()] }
    }

    /// エフェクトの番号と、遅れ
    pub fn lag(&self) -> (u32, u32) {
        (self.ara.insert, self.ara.units.first().map_or(0, Unit::latency))
    }

    pub fn reset(&mut self) {
        self.ara.units.iter().for_each(Unit::reset);
    }

    /// `level` は、段と、作っている長さの中の位置 → 音量（鳴らない所は 0）。`busy` は、その段に鳴るものがあるか
    pub fn run(&mut self, [l, r]: [&mut [S]; 2], ctx: &Ctx, busy: &dyn Fn(u32) -> bool, level: &dyn Fn(u32, usize) -> f64) {
        let n = l.len();
        for (k, u) in self.ara.units.iter().enumerate() {
            let k = k as u32;
            // 0 段目は、止まっている間も、鳴るものがなくても動かす（画面での試しの音）
            if k > 0 && !(ctx.playing && busy(k)) {
                continue;
            }
            self.buf.iter_mut().for_each(|b| { b.clear(); b.resize(n, S::ZERO) });
            let [a, b] = &mut self.buf;
            // クリップを出し入れしている間は、処理が止まっている。音は先に作って溜めてあるので、少しだけ待つ
            let mut left = 8;
            while !u.run(wires([&mut a[..], &mut b[..]]), true, &[], &place(ctx)) {
                left -= 1;
                if left == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            for (to, from) in [(&mut *l, &*a), (&mut *r, &*b)] {
                for i in 0..n {
                    let g = if ctx.playing { level(k, i) } else { 1.0 };
                    if g != 0.0 {
                        to[i] += S::from_f64(crate::pcm::real(from[i]).to_f64() * g);
                    }
                }
            }
        }
    }
}

pub struct PlugInst {
    unit: Unit,
    list: Vec<Happening>,
    /// 前の回に渡せなかったもの（動かし直している間）
    left: Vec<Happening>,
    place: Option<Place>,
    moved: Moved,
    /// 音が出ていない長さ（サンプル）
    still: usize,
}

impl PlugInst {
    pub fn new(unit: Unit) -> PlugInst {
        PlugInst { unit, list: Vec::new(), left: Vec::new(), place: None, moved: Moved::default(), still: usize::MAX / 2 }
    }
}

/// コントロールチェンジの、はじめの値
fn rest(cc: u8) -> f32 {
    match cc {
        7 => 100.0 / 127.0,
        11 => 1.0,
        // 真ん中がはじめのもの: 左右・音色のつまみ
        8 | 10 | 70..=79 => 0.5,
        _ => 0.0,
    }
}

impl<S: Float> Instrument<S> for PlugInst {
    fn place(&mut self, ctx: &Ctx) {
        self.place = Some(place(ctx));
    }

    fn process(&mut self, events: &[Event], out: [&mut [S]; 2]) {
        self.list.clear();
        self.list.append(&mut self.left);
        // （プラグインの音の番号は、負だと「番号なし」）
        let id = |note: u32| (note & 0x7fff_ffff) as i32;
        for e in events {
            let what = match e.kind {
                Kind::On { note, key, vel, cents, .. } => What::On { note: id(note), key, vel, cents },
                Kind::Off { note, key } => What::Off { note: id(note), key },
                Kind::Cc { cc, value } => What::Cc { cc, value },
                Kind::Bend(v) => What::Bend(v),
                Kind::Pressure(v) => What::Pressure(v),
                Kind::Param { key, value } => {
                    self.moved.set(&self.unit, key, value, &mut self.list);
                    continue;
                }
                Kind::Rest(id) => match Kind::of(id, 0.0) {
                    Kind::Bend(_) => What::Bend(0.0),
                    Kind::Pressure(_) => What::Pressure(0.0),
                    Kind::Cc { cc, .. } => What::Cc { cc, value: rest(cc) },
                    _ => continue,
                },
                Kind::Hush(_) => continue,
            };
            self.list.push(Happening { at: e.at, what });
        }
        // 値（いつも頭）を、音符より先に。同じ時刻のものの順は変えない
        self.list.sort_by_key(|e| e.at);
        let Some(p) = self.place else { return };
        let n = out[0].len();
        let [l, r] = out;
        if !self.unit.run(wires([&mut *l, &mut *r]), true, &self.list, &p) {
            // 音符を止めるのを忘れないように、次の回の頭で渡す
            self.left.extend(self.list.iter().map(|e| Happening { at: 0, ..*e }));
            self.left.truncate(4096);
            return;
        }
        // 数でない値を 1 つでも流すと、そのあとの全部が無音になる
        l.iter_mut().chain(r.iter_mut()).for_each(|v| *v = crate::pcm::real(*v));
        let loud = l.iter().chain(r.iter()).any(|v| v.to_f64().abs() > 1e-6);
        self.still = if loud { 0 } else { self.still.saturating_add(n) };
    }

    fn lanes(&mut self, ids: &[u32]) {
        self.moved.keep(&self.unit, ids, &mut self.left);
    }

    fn reset(&mut self) {
        self.left.clear();
        self.unit.reset();
    }

    fn latency(&self) -> u32 {
        self.unit.latency()
    }

    fn active(&self) -> bool {
        self.still < 48000
    }

    fn tag(&self) -> u64 {
        self.unit.id()
    }
}

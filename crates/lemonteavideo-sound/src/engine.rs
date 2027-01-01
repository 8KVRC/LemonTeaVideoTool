//! エンジン: 曲から、音をブロックごとに作る。
//!
//! - **つなぎ方**: トラック（音源・音声）→ インサート → 音量・左右 → 出力先（バスかマスター）と、センド。前の段が全部できてから次の段を計算し、
//!   同じ段のものは同時に計算する（聞くときは `Team`、書き出しなどでは rayon）
//! - **遅れの補正**: 音源とエフェクトの遅れを足していき、音が集まる所で、早く届いた方を遅らせてそろえる。全体の遅れは `latency`
//! - **自分だけの音**（`Out::cue`）: `cue` のトラックとメトロノーム。マスターには入らない
//! - 曲の差し替え（`set_song`）は、鳴らしながらできる。音源・エフェクトの実体は、同じものならそのまま使う
//! - ファイルを読む・プラグインを作るなど、時間のかかることは `Parts` の側で済ませておく（まだなら、その音は出ないまま進む）

use crate::Float;
use crate::event::{Event, HAND, Instrument, Kind};
use crate::ftz::Flush;
use crate::fx::{Ctx, Effect, Param, Smooth, db, pole};
use crate::pcm::Pcm;
use crate::team::Team;
use crate::{ara, plug, synth};
use lemonteavideo_song::edit::MIN_DB;
use lemonteavideo_song::model::{Channel, Fx, Insert, Lane, Processing, Shape, Source, Track, TrackKind, gain_at, value_at};
use lemonteavideo_song::{Clip, Song, TICKS, Tick, TimeMap};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// 1 回に作る長さの上限（サンプル）。聞かずに作るときは、長い方が速い（トラックごとに分けて計算する手間が減る）
pub const BLOCK: usize = 4096;
/// オートメーションの計算の細かさ
const CONTROL: usize = 64;

/// 音源・エフェクト・波形を用意する側
pub trait Parts<S: Float>: Sync {
    /// トラックの音源（まだ用意できていなければ None）
    fn instrument(&self, track: &Track, rate: f64) -> Option<Box<dyn Instrument<S>>>;
    /// エフェクト。`owner` はトラックの ID（マスターは "master"）
    fn effect(&self, owner: &str, insert: &Insert, rate: f64) -> Option<Box<dyn Effect<S>>>;
    /// トラックの音源（`insert` が None）か、エフェクトの、今の実体の番号（外部のプラグイン。ほかは 0）
    fn tag(&self, _owner: &str, _insert: Option<u32>) -> u64 {
        0
    }
    /// スライサーの切り方や音量が変わっていたら、鳴らしたまま音色を差し替える（まだできていなければ、何もしない）
    fn swap(&self, _track: &Track, _i: &mut dyn Instrument<S>) {}
    /// 音声のクリップの波形（エンジンのサンプリングレート）と、クリップの頭に当たる位置（サンプル。端数も）
    fn audio(&self, clip: &Clip) -> Option<(Arc<Pcm>, f64)>;
    /// クリップをまるごと読んで鳴らすプラグイン（ARA2）。用意ができていなければ None（クリップは、そのまま鳴らす）
    fn ara(&self, _track: &Track) -> Option<plug::Ara> {
        None
    }
}

/// 音の大きさ（画面のメーター。読むと 0 に戻る）
#[derive(Debug, Default)]
pub struct Meter {
    peak: [AtomicU32; 2],
}

impl Meter {
    fn add(&self, ch: usize, v: f64) {
        let v = v as f32;
        let _ = self.peak[ch].try_update(Ordering::Relaxed, Ordering::Relaxed, |o| (f32::from_bits(o) < v).then_some(v.to_bits()));
    }

    /// 前に読んでからの、一番大きい値（左, 右）
    pub fn take(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.peak[c].swap(0, Ordering::Relaxed)))
    }
}

/// ステレオの作業場
#[derive(Clone, Debug)]
struct Buf<S>([Vec<S>; 2]);

impl<S: Float> Buf<S> {
    fn new() -> Buf<S> {
        Buf([vec![S::ZERO; BLOCK], vec![S::ZERO; BLOCK]])
    }

    fn clear(&mut self, n: usize) {
        self.0.iter_mut().for_each(|c| c[..n].fill(S::ZERO));
    }

    fn part(&mut self, a: usize, b: usize) -> [&mut [S]; 2] {
        let [l, r] = &mut self.0;
        [&mut l[a..b], &mut r[a..b]]
    }
}

/// 決まった長さだけ遅らせる
#[derive(Debug, Default)]
struct Delay<S> {
    d: [Vec<S>; 2],
    at: usize,
}

impl<S: Float> Delay<S> {
    fn resize(&mut self, n: usize) {
        if self.d[0].len() != n {
            *self = Delay { d: [vec![S::ZERO; n], vec![S::ZERO; n]], at: 0 };
        }
    }

    fn clear(&mut self) {
        self.d.iter_mut().for_each(|d| d.fill(S::ZERO));
    }

    /// `src` を `gain` 倍してから遅らせ、`out` に足す（`gain` は `from` から `to` へ動く。音と一緒に遅れるので、動きの時刻もそろう）
    fn add(&mut self, src: &Buf<S>, out: &mut Buf<S>, n: usize, from: f64, to: f64) {
        let len = self.d[0].len();
        let step = (to - from) / n as f64;
        for c in 0..2 {
            let (s, o, d) = (&src.0[c][..n], &mut out.0[c][..n], &mut self.d[c]);
            if len == 0 {
                for i in 0..n {
                    o[i] += S::from_f64(s[i].to_f64() * (from + step * i as f64));
                }
                continue;
            }
            let mut at = self.at;
            for i in 0..n {
                let v = std::mem::replace(&mut d[at], S::from_f64(s[i].to_f64() * (from + step * i as f64)));
                o[i] += v;
                at = if at + 1 == len { 0 } else { at + 1 };
            }
        }
        if len > 0 {
            self.at = (self.at + n) % len;
        }
    }
}

/// オートメーションの相手
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Gain,
    Pan,
    Mute,
    Send(usize),
    /// インサートの番目と、値の番号
    Fx(usize, u32),
    Source(u32),
}

/// オートメーションの値の読み方: 音量（フェーダー）・つまみ・そのまま（範囲）
#[derive(Clone, Copy)]
enum Read {
    Gain,
    Knob(&'static Param),
    Plain(f64, f64),
}

impl Read {
    fn at(self, points: &[lemonteavideo_song::Point], t: f64) -> Option<f64> {
        match self {
            Read::Gain => gain_at(points, t).map(|v| v.clamp(MIN_DB, 24.0)),
            Read::Knob(p) => p.at(points, t),
            Read::Plain(lo, hi) => value_at(points, t).map(|v| v.clamp(lo, hi)),
        }
    }
}

struct Slot<S> {
    /// 作った元（同じなら使い回す）
    insert: Insert,
    fx: Box<dyn Effect<S>>,
    latency: u32,
}

/// ミキサーの 1 列: インサート → 音量・左右
struct Strip<S> {
    owner: String,
    slots: Vec<Slot<S>>,
    /// オートメーションと、値の読み方
    lanes: Vec<(Target, Lane, Read)>,
    gain: [Smooth; 2],
    /// 音量のつまみの前から送る音（ミュート・ソロで止める）
    open: Smooth,
    channel: Channel,
    /// 鳴らすか（ミュート・ソロ）
    on: bool,
    width: Smooth,
    meter: Arc<Meter>,
    fresh: bool,
}

impl<S: Float> Strip<S> {
    fn new(owner: &str) -> Strip<S> {
        Strip { owner: owner.into(), slots: Vec::new(), lanes: Vec::new(), gain: [Smooth::default(); 2], open: Smooth { now: 1.0, to: 1.0 }, channel: Channel::default(), on: true, width: Smooth { now: 1.0, to: 1.0 }, meter: Arc::default(), fresh: true }
    }

    /// `source` は、音源のつまみ（内蔵のシンセ）
    /// クリップをまるごと読むプラグイン（`Insert::ara`）は、ここでは鳴らさない（`Node::ara`）
    fn set(&mut self, c: &Channel, lanes: &[Lane], source: &'static [Param], on: bool, parts: &dyn Parts<S>, rate: f64) {
        let mut old: Vec<Slot<S>> = std::mem::take(&mut self.slots);
        // オートメーションで動かしていたエフェクトは、決めた値に戻してから（まだ動かすものは、次のブロックでまた動く）
        let moved: Vec<u32> = self.lanes.iter().filter_map(|l| if let Target::Fx(i, _) = l.0 { old.get(i).map(|s| s.insert.id) } else { None }).collect();
        for i in c.inserts.iter().filter(|i| i.on && !i.ara) {
            // 値だけが変わったものは、実体はそのままで値を送る
            let same = |s: &Slot<S>| {
                s.insert.id == i.id
                    && match (&s.insert.fx, &i.fx) {
                        (Fx::Builtin { kind: a, .. }, Fx::Builtin { kind: b, .. }) => a == b,
                        (Fx::Plugin(a), Fx::Plugin(b)) => a.id == b.id && s.fx.tag() == parts.tag(&self.owner, Some(i.id)),
                        _ => false,
                    }
            };
            let slot = match old.iter().position(same) {
                Some(k) => {
                    let mut s = old.swap_remove(k);
                    if s.insert != *i || moved.contains(&i.id) {
                        if let (Fx::Builtin { kind, values }, Some(k)) = (&i.fx, builtin(&i.fx)) {
                            debug_assert_eq!(k.id, kind);
                            for (n, p) in k.params.iter().enumerate() {
                                s.fx.set(n as u32, values.get(p.key).copied().unwrap_or(p.default).clamp(p.lo, p.hi));
                            }
                        }
                        s.insert = i.clone();
                    }
                    Some(s)
                }
                None => parts.effect(&self.owner, i, rate).map(|fx| Slot { insert: i.clone(), fx, latency: 0 }),
            };
            self.slots.extend(slot);
        }
        self.slots.iter_mut().for_each(|s| s.latency = s.fx.latency());
        self.lanes = lanes.iter().filter(|l| l.on && !l.points.is_empty()).filter_map(|l| self.target(&l.param).map(|t| (t, l.clone(), self.read(t, source)))).collect();
        for (i, s) in self.slots.iter_mut().enumerate() {
            let ids: Vec<u32> = self.lanes.iter().filter_map(|l| if let Target::Fx(k, id) = l.0 { (k == i).then_some(id) } else { None }).collect();
            s.fx.lanes(&ids);
        }
        (self.channel, self.on) = (c.clone(), on);
    }

    fn target(&self, p: &str) -> Option<Target> {
        Some(match p.split(':').collect::<Vec<_>>()[..] {
            ["gain"] => Target::Gain,
            ["pan"] => Target::Pan,
            ["mute"] => Target::Mute,
            ["send", i] => Target::Send(i.parse().ok()?),
            ["source", k] => Target::Source(k.parse().ok()?),
            ["fx", id, key] => {
                let id: u32 = id.parse().ok()?;
                let i = self.slots.iter().position(|s| s.insert.id == id)?;
                let n = match builtin(&self.slots[i].insert.fx) {
                    Some(k) => k.index(key)?,
                    None => key.parse().ok()?,
                };
                Target::Fx(i, n)
            }
            _ => return None,
        })
    }

    /// オートメーションの値の読み方（つまみと同じ目盛り・範囲）
    fn read(&self, t: Target, source: &'static [Param]) -> Read {
        let knob = |p: Option<&'static Param>| p.map_or(Read::Plain(f64::MIN, f64::MAX), Read::Knob);
        match t {
            Target::Gain | Target::Send(_) => Read::Gain,
            Target::Pan => Read::Plain(-100.0, 100.0),
            Target::Mute => Read::Plain(0.0, 1.0),
            Target::Fx(i, k) => knob(self.slots.get(i).and_then(|s| builtin(&s.insert.fx)?.params.get(k as usize))),
            Target::Source(k) => knob(source.get(k as usize)),
        }
    }

    fn latency(&self) -> u32 {
        self.slots.iter().map(|s| s.latency).sum()
    }

    fn lane(&self, t: Target, at: f64) -> Option<f64> {
        self.lanes.iter().find(|l| l.0 == t).and_then(|l| l.2.at(&l.1.points, at))
    }

    /// 音を止めているか（ミュート・ソロ・ミュートのオートメーション）
    fn off(&self, at: f64) -> bool {
        !self.on || self.lane(Target::Mute, at).is_some_and(|v| v >= 0.5)
    }

    /// 値を送るインサートのオートメーションがあるか
    fn moves(&self) -> bool {
        self.lanes.iter().any(|l| matches!(l.0, Target::Fx(..)))
    }

    /// 左右の音量（音の出ない所は 0）
    fn gains(&self, at: f64) -> [f64; 2] {
        let g = self.lane(Target::Gain, at).unwrap_or(self.channel.gain_db);
        if self.off(at) || g <= MIN_DB {
            return [0.0; 2];
        }
        let p = (self.lane(Target::Pan, at).unwrap_or(self.channel.pan) / 100.0).clamp(-1.0, 1.0);
        let g = db(g) * if self.channel.invert { -1.0 } else { 1.0 };
        pan(p).map(|v| v * g)
    }

    /// `buf` の `n` サンプルを通す。`pre` には、音量のつまみの前の音を写す。`post` と `tick` は、出ていく音の、曲の中の位置（全部の遅れを
    /// 引いたもの）と、その拍・1 サンプルごとの進み。途中のエフェクトには、そこから後ろの遅れの分だけ、先の時刻の音が届いている
    fn run(&mut self, buf: &mut Buf<S>, pre: Option<&mut Buf<S>>, n: usize, ctx: &Ctx, post: i64, tick: (f64, f64)) {
        let step = if self.moves() { CONTROL } else { n };
        // 数でない値が 1 つでもエフェクトに入ると、中に残って、そのあとが全部無音になる
        if !self.slots.is_empty() && broken(buf, n) {
            buf.0.iter_mut().for_each(|c| c[..n].iter_mut().for_each(|v| *v = crate::pcm::real(*v)));
        }
        let mut a = 0;
        while a < n {
            let b = (a + step).min(n);
            if step < n || self.moves() {
                for i in 0..self.lanes.len() {
                    if let (Target::Fx(s, k), l, r) = &self.lanes[i]
                        && let ahead = self.slots[*s..].iter().map(|s| s.latency as f64).sum::<f64>()
                        && let Some(v) = r.at(&l.points, tick.0 + tick.1 * (a as f64 + ahead))
                    {
                        self.slots[*s].fx.set(*k, v);
                    }
                }
            }
            let mut ahead: i64 = self.slots.iter().map(|s| s.latency as i64).sum();
            for s in &mut self.slots {
                s.fx.process(buf.part(a, b), &Ctx { pos: post + ahead + a as i64, ..*ctx });
                ahead -= s.latency as i64;
            }
            a = b;
        }
        if !self.slots.is_empty() && broken(buf, n) {
            buf.clear(n);
            self.slots.iter_mut().for_each(|s| s.fx.reset());
        }
        if let Some(p) = pre {
            self.open.to = if self.off(tick.0) { 0.0 } else { 1.0 };
            if self.fresh {
                self.open.jump();
            }
            let [l, r] = &mut p.0;
            if self.open.now == self.open.to {
                let g = self.open.to;
                for (to, from) in [(l, &buf.0[0]), (r, &buf.0[1])] {
                    if g == 1.0 { to[..n].copy_from_slice(&from[..n]) } else { to[..n].fill(S::ZERO) }
                }
            } else {
                let k = pole(3.0, ctx.rate);
                for i in 0..n {
                    let g = self.open.next(k);
                    (l[i], r[i]) = (S::from_f64(buf.0[0][i].to_f64() * g), S::from_f64(buf.0[1][i].to_f64() * g));
                }
                if (self.open.now - self.open.to).abs() < 1e-7 {
                    self.open.now = self.open.to;
                }
            }
        }
        // 広がり
        self.width.to = self.channel.width;
        if self.width.to != 1.0 || (self.width.now - 1.0).abs() > 1e-6 {
            let [l, r] = &mut buf.0;
            for i in 0..n {
                let w = self.width.next(0.002);
                let (a, b) = (l[i].to_f64(), r[i].to_f64());
                let (m, s) = ((a + b) * 0.5, (a - b) * 0.5 * w);
                (l[i], r[i]) = (S::from_f64(m + s), S::from_f64(m - s));
            }
        }
        // 音量: 区切りごとに計算して、なめらかに追いかける
        let k = pole(3.0, ctx.rate);
        for a in (0..n).step_by(CONTROL) {
            let g = self.gains(tick.0 + tick.1 * a as f64);
            let b = (a + CONTROL).min(n);
            for c in 0..2 {
                self.gain[c].to = g[c];
                if self.fresh {
                    self.gain[c].jump();
                }
                let still = self.gain[c].now == g[c];
                let mut top = 0f64;
                for v in &mut buf.0[c][a..b] {
                    let x = v.to_f64() * if still { g[c] } else { self.gain[c].next(k) };
                    *v = S::from_f64(x);
                    top = top.max(x.abs());
                }
                if (self.gain[c].now - g[c]).abs() < 1e-7 {
                    self.gain[c].now = g[c];
                }
                self.meter.add(c, top);
            }
            self.fresh = false;
        }
    }

    fn reset(&mut self) {
        self.slots.iter_mut().for_each(|s| s.fx.reset());
        self.fresh = true;
        self.width.jump();
    }
}

/// 数でない値（NaN・無限大）が混ざっているか
fn broken<S: Float>(b: &Buf<S>, n: usize) -> bool {
    b.0.iter().any(|c| {
        let mut s = [0f64; 8];
        let mut it = c[..n].chunks_exact(8);
        for x in &mut it {
            s.iter_mut().zip(x).for_each(|(s, v)| *s += v.to_f64() * 0.0);
        }
        s.iter().sum::<f64>() != 0.0 || it.remainder().iter().any(|v| !v.to_f64().is_finite())
    })
}

fn builtin(f: &Fx) -> Option<&'static crate::fx::Kind> {
    if let Fx::Builtin { kind, .. } = f { crate::fx::kind(kind) } else { None }
}

/// 左右のつまみ（-1〜1）→ 左右の音量。真ん中で 1（ステレオのまま）、端では片側だけ
fn pan(p: f64) -> [f64; 2] {
    [if p > 0.0 { (p * std::f64::consts::FRAC_PI_2).cos() } else { 1.0 }, if p < 0.0 { (-p * std::f64::consts::FRAC_PI_2).cos() } else { 1.0 }]
}

/// 集まってくる音の 1 本
struct Edge<S> {
    from: usize,
    /// 音量のつまみの前から
    pre: bool,
    /// センドの番目
    send: Option<usize>,
    last: Option<f64>,
    delay: Delay<S>,
}

/// 鳴らす音声
#[derive(Clone)]
struct Part {
    from: i64,
    to: i64,
    /// 鳴らす波形（プラグインが鳴らすクリップでは None）
    pcm: Option<Arc<Pcm>>,
    /// プラグインが鳴らす段
    lane: u32,
    /// `from` に当たる、波形の中の位置
    at: i64,
    gain: f64,
    fade_in: i64,
    fade_out: i64,
}

impl Part {
    /// 曲の頭から `t` サンプルの所の音量
    fn level(&self, t: i64) -> f64 {
        let mut g = self.gain;
        // 等しい大きさでつながる曲線
        if t - self.from < self.fade_in {
            g *= ((t - self.from) as f64 / self.fade_in as f64 * std::f64::consts::FRAC_PI_2).sin();
        }
        if self.to - t <= self.fade_out {
            g *= ((self.to - t) as f64 / self.fade_out as f64 * std::f64::consts::FRAC_PI_2).sin();
        }
        g
    }
}

/// 鳴らす音符の範囲（途中から始めるとき・止めるとき）
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    from: i64,
    /// 離す所と、音が終わる所（離したあとも最後まで鳴らすスライスは、離す所より後）
    off: i64,
    to: i64,
    note: u32,
    key: u8,
    vel: f32,
    cents: f32,
}

/// トラックから出ていく音（後の段が読む）
struct Tap<S> {
    out: Buf<S>,
    /// 音量のつまみの前
    pre: Buf<S>,
    /// センドごとの音量（倍率）
    sends: Vec<f64>,
}

impl<S: Float> Tap<S> {
    fn new() -> Tap<S> {
        Tap { out: Buf::new(), pre: Buf::new(), sends: Vec::new() }
    }
}

struct Node<S> {
    track: Arc<Track>,
    inst: Option<Box<dyn Instrument<S>>>,
    /// `inst` を作った音源
    made: Option<Source>,
    events: Vec<(i64, Kind)>,
    spans: Vec<Span>,
    next: usize,
    /// 鳴らしている音（番号と鍵。離していないもの）
    held: Vec<(u32, u8)>,
    /// 手で鳴らした、離しても最後まで鳴るかもしれない音（スライサーだけ）
    rang: Vec<u32>,
    /// 次のブロックの頭で送るもの
    now: Vec<Kind>,
    /// 途中から鳴らす、曲の音符（`now` のあとに送る）
    begin: Vec<Kind>,
    /// 曲から送った、効き続ける値（番号, 値）
    sent: Vec<(u8, Kind)>,
    list: Vec<Event>,
    parts: Vec<Part>,
    /// クリップをまるごと読んで鳴らすプラグイン
    ara: Option<plug::AraVoice<S>>,
    strip: Strip<S>,
    edges: Vec<Edge<S>>,
    /// 入ってくる音・出ていく音の、曲の時刻からの遅れ
    lag_in: u32,
    lag_out: u32,
    level: usize,
}

impl<S: Float> Node<S> {
    fn new(t: &Arc<Track>) -> Node<S> {
        Node { track: t.clone(), inst: None, made: None, events: Vec::new(), spans: Vec::new(), next: 0, held: Vec::new(), rang: Vec::new(), now: Vec::new(), begin: Vec::new(), sent: Vec::new(), list: Vec::new(), parts: Vec::new(), ara: None, strip: Strip::new(&t.id), edges: Vec::new(), lag_in: 0, lag_out: 0, level: 0 }
    }

    /// 音源とその前の遅れ
    fn own_lag(&self) -> u32 {
        self.source_lag() + self.strip.latency()
    }

    /// 音源（か、クリップを鳴らすプラグイン）の遅れ
    fn source_lag(&self) -> u32 {
        self.inst.as_ref().map_or(0, |i| i.latency()) + self.ara.as_ref().map_or(0, |a| a.lag().1)
    }

    /// 曲の音を止める（ペダルで残る音も）。手で鳴らしている音は、そのまま
    fn release(&mut self) {
        self.begin.clear();
        let now = &mut self.now;
        self.held.retain(|&(note, key)| note >= HAND || { now.push(Kind::Off { note, key }); false });
        // 最後まで鳴らす長いスライスが、止めたあとも鳴り続けないように
        if self.track.slicer().is_some() {
            self.now.push(Kind::Hush(None));
        }
        if let Some(i) = self.sent.iter().position(|s| s.0 == PEDAL) {
            self.sent.swap_remove(i);
            self.now.push(Kind::Rest(PEDAL));
        }
    }

    /// 手で鳴らして、もう離した音を止める（最後まで鳴る長いスライス）
    fn hush_hand(&mut self) {
        let (held, now) = (&self.held, &mut self.now);
        self.rang.retain(|n| held.iter().any(|h| h.0 == *n) || { now.push(Kind::Hush(Some(*n))); false });
    }

    /// 効き続ける値を、`next` の手前のものにそろえる。そこまでに送る所のないものは、はじめの値に戻す
    fn settle(&mut self) {
        let mut want: Vec<(u8, Kind)> = Vec::new();
        for (_, k) in &self.events[..self.next] {
            if let Some(id) = k.control() {
                put(&mut want, id, *k);
            }
        }
        self.now.extend(self.sent.iter().filter(|s| !want.iter().any(|w| w.0 == s.0)).map(|s| Kind::Rest(s.0)));
        self.now.extend(want.iter().filter(|w| !self.sent.contains(w)).map(|w| w.1));
        self.sent = want;
    }

    /// 曲の時刻 `pos` から鳴らし始める準備（途中の音符と、そこまでに動いたコントロールの値も）
    fn start(&mut self, pos: i64, rate: f64) {
        self.next = self.events.partition_point(|e| e.0 < pos);
        self.settle();
        self.begin.clear();
        for s in self.spans.iter().filter(|s| s.from < pos && pos < s.to) {
            let secs = |n: i64| (n as f64 / rate) as f32;
            self.begin.push(Kind::On { note: s.note, key: s.key, vel: s.vel, cents: s.cents, long: secs(s.off - s.from), past: secs(pos - s.from) });
            if pos >= s.off {
                self.begin.push(Kind::Off { note: s.note, key: s.key });
            }
        }
    }

    fn run(&mut self, done: &[Tap<S>], tap: &mut Tap<S>, n: usize, ctx: &Ctx, map: &TimeMap) {
        let _flush = Flush::new();
        tap.out.clear(n);
        for e in &mut self.edges {
            let f = &done[e.from];
            let g = e.send.map_or(1.0, |i| f.sends.get(i).copied().unwrap_or(0.0));
            let from = e.last.replace(g).unwrap_or(g);
            e.delay.add(if e.pre { &f.pre } else { &f.out }, &mut tap.out, n, from, g);
        }
        // プラグインが遅れて鳴らすなら、ほかのクリップも同じだけ遅らせる
        let pos = ctx.pos - self.ara.as_ref().map_or(0, |a| a.lag().1 as i64);
        let near = |p: &&Part| p.from < pos + n as i64 && p.to > pos;
        if ctx.playing {
            for p in self.parts.iter().filter(near) {
                add_part(p, pos, n, &mut tap.out);
            }
        }
        if let Some(a) = &mut self.ara {
            let list: Vec<&Part> = self.parts.iter().filter(|p| p.pcm.is_none()).filter(near).collect();
            // 段の中では、クリップは重ならない
            let of = |lane: u32, t: i64| list.iter().find(|p| p.lane == lane && p.from <= t && t < p.to);
            a.run(tap.out.part(0, n), ctx, &|lane| list.iter().any(|p| p.lane == lane), &|lane, i| of(lane, pos + i as i64).map_or(0.0, |p| p.level(pos + i as i64)));
        }
        // 音源
        self.list.clear();
        self.list.extend(self.now.drain(..).chain(self.begin.drain(..)).map(|kind| Event { at: 0, kind }));
        if ctx.playing {
            while let Some((t, k)) = self.events.get(self.next).filter(|e| e.0 < ctx.pos + n as i64) {
                self.list.push(Event { at: (*t - ctx.pos).max(0) as u32, kind: *k });
                if let Some(id) = k.control() {
                    put(&mut self.sent, id, *k);
                }
                self.next += 1;
            }
        }
        for e in &self.list {
            match e.kind {
                Kind::On { note, key, .. } => {
                    self.held.push((note, key));
                    if note >= HAND && self.track.slicer().is_some() {
                        self.rang.truncate(63);
                        self.rang.insert(0, note);
                    }
                }
                Kind::Off { note, key } => self.held.retain(|h| *h != (note, key)),
                _ => {}
            }
        }
        if let Some(i) = &mut self.inst {
            for l in &self.strip.lanes {
                if let (Target::Source(k), l, r) = l
                    && let Some(value) = r.at(&l.points, map.tick(ctx.pos as f64 / ctx.rate))
                {
                    self.list.insert(0, Event { at: 0, kind: Kind::Param { key: *k, value } });
                }
            }
            i.place(ctx);
            i.process(&self.list, tap.out.part(0, n));
        }
        // インサートと音量は、遅れて届いた音の時刻で
        let at = |pos: i64| map.tick(pos as f64 / ctx.rate);
        let p = ctx.pos - self.lag_out as i64;
        let (a, b) = (at(p), at(p + n as i64));
        self.strip.run(&mut tap.out, Some(&mut tap.pre), n, ctx, p, (a, (b - a) / n as f64));
        tap.sends.clear();
        tap.sends.extend(self.track.channel.sends.iter().enumerate().map(|(i, s)| db(self.strip.lane(Target::Send(i), a).unwrap_or(s.gain_db))));
    }
}

/// ペダル（CC64）
const PEDAL: u8 = 64;

/// 番号の値を入れ替える（なければ足す）
fn put(v: &mut Vec<(u8, Kind)>, id: u8, k: Kind) {
    match v.iter_mut().find(|s| s.0 == id) {
        Some(s) => s.1 = k,
        None => v.push((id, k)),
    }
}

fn add_part<S: Float>(p: &Part, pos: i64, n: usize, out: &mut Buf<S>) {
    let Some(pcm) = &p.pcm else { return };
    let (a, b) = (p.from.max(pos), p.to.min(pos + n as i64));
    let mut tmp = [S::ZERO; BLOCK];
    let len = (b - a) as usize;
    for c in 0..2 {
        pcm.read(c, p.at + (a - p.from), &mut tmp[..len]);
        let o = &mut out.0[c][(a - pos) as usize..][..len];
        for i in 0..len {
            o[i] += S::from_f64(tmp[i].to_f64() * p.level(a + i as i64));
        }
    }
}

/// メトロノーム
#[derive(Default)]
struct Clicks {
    /// 鳴っている音: (経過, 高さ, 大きさ)
    on: Vec<(i64, f64, f64)>,
}

impl Clicks {
    fn run<S: Float>(&mut self, song: &Song, map: &TimeMap, pos: i64, n: usize, rate: f64, playing: bool, out: &mut Buf<S>) {
        let c = &song.cue.click;
        if playing && c.on {
            // このブロックに入る拍
            let mut t = map.tick(pos as f64 / rate).ceil() as Tick;
            let end = map.tick((pos + n as i64) as f64 / rate);
            loop {
                let beat = (map.meter(t).beat_len() / c.divide.max(1) as Tick).max(TICKS / 32);
                let (bar, _) = map.bar_of(t);
                let next = bar + (t - bar + beat - 1).div_euclid(beat) * beat;
                // 小節の途中で終わる拍は、次の小節の頭に置き換える
                let (head, _) = map.bar_of(next);
                let (next, bar) = if head > bar { (head, head) } else { (next, bar) };
                if next as f64 >= end {
                    break;
                }
                let at = (map.secs(next as f64) * rate).round() as i64 - pos;
                let whole = (next - bar) % map.meter(next).beat_len() == 0;
                let (hz, g) = if next == bar && c.accent { (1760.0, 1.0) } else if whole { (1175.0, 0.7) } else { (880.0, 0.35) };
                self.on.push((-at.max(0), hz, g * db(c.gain_db)));
                t = next + 1;
            }
        }
        for (age, hz, g) in &mut self.on {
            for i in 0..n {
                if *age >= 0 {
                    let s = *age as f64 / rate;
                    let v = (2.0 * std::f64::consts::PI * *hz * s).sin() * (-s * 90.0).exp() * *g * 0.8;
                    out.0[0][i] += S::from_f64(v);
                    out.0[1][i] += S::from_f64(v);
                }
                *age += 1;
            }
        }
        let long = (rate * 0.12) as i64;
        self.on.retain(|x| x.0 < long);
    }
}

/// 作った音の置き場所
pub struct Out<'a, O> {
    /// マスター
    pub master: [&'a mut [O]; 2],
    /// 自分だけに聞こえる音
    pub cue: [&'a mut [O]; 2],
}

/// 取り出す音
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What<'a> {
    Master,
    Cue,
    /// トラック・バス（音量・左右のあと）
    Track(&'a str),
}

/// 遅れの内訳（画面の「遅延」）
#[derive(Clone, Debug, PartialEq)]
pub struct Lag {
    /// トラックの ID（マスターは "master"）
    pub track: String,
    /// 音源の遅れ・エフェクトごとの遅れ（番号, サンプル）・ここまでの合計
    pub source: u32,
    pub inserts: Vec<(u32, u32)>,
    pub total: u32,
}

/// エンジンの中身（音を `S` の型で持つ）
pub struct Core<S> {
    rate: f64,
    song: Arc<Song>,
    map: Arc<TimeMap>,
    nodes: Vec<Node<S>>,
    taps: Vec<Tap<S>>,
    levels: Vec<(usize, usize)>,
    /// 段ごとの重さ（`Team::zip`）と、同時に計算するスレッドの組（なければ rayon）
    costs: Vec<f64>,
    team: Option<Arc<Team>>,
    master: Strip<S>,
    master_edges: Vec<Edge<S>>,
    cue_edges: Vec<Edge<S>>,
    mix: Buf<S>,
    cue: Buf<S>,
    click: Clicks,
    click_buf: Buf<S>,
    click_delay: Delay<S>,
    pos: i64,
    playing: bool,
    cycle: Option<(i64, i64)>,
    lag: u32,
    meters: HashMap<String, Arc<Meter>>,
    /// 今の線の番号が指す、トラックの ID
    names: Vec<String>,
    /// 基準の高さ（A4 = 440 Hz からのずれ。セント）
    tune: f32,
}

impl<S: Float> Core<S> {
    fn new(rate: f64) -> Core<S> {
        Core {
            rate,
            song: Arc::new(Song::default()),
            map: Arc::default(),
            nodes: Vec::new(),
            taps: Vec::new(),
            levels: Vec::new(),
            costs: Vec::new(),
            team: None,
            master: Strip::new("master"),
            master_edges: Vec::new(),
            cue_edges: Vec::new(),
            mix: Buf::new(),
            cue: Buf::new(),
            click: Clicks::default(),
            click_buf: Buf::new(),
            click_delay: Delay::default(),
            pos: 0,
            playing: false,
            cycle: None,
            lag: 0,
            meters: HashMap::new(),
            names: Vec::new(),
            tune: 0.0,
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    pub fn map(&self) -> &Arc<TimeMap> {
        &self.map
    }

    /// 次に作る所（曲の頭からのサンプル）
    pub fn pos(&self) -> i64 {
        self.pos
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// 全体の遅れ（作った音は、`pos` より、これだけ前の時刻の音）
    pub fn latency(&self) -> u32 {
        self.lag
    }

    /// トラックの ID（マスターは "master"）ごとのメーター
    pub fn meters(&self) -> &HashMap<String, Arc<Meter>> {
        &self.meters
    }

    pub fn lags(&self) -> Vec<Lag> {
        let of = |s: &Strip<S>, source: u32, total: u32| Lag { track: s.owner.clone(), source, inserts: s.slots.iter().map(|x| (x.insert.id, x.latency)).collect(), total };
        let mut v: Vec<Lag> = self
            .song
            .tracks
            .iter()
            .filter_map(|t| self.nodes.iter().find(|n| n.track.id == t.id))
            .map(|n| {
                let mut l = of(&n.strip, n.inst.as_ref().map_or(0, |i| i.latency()), n.lag_out);
                l.inserts.splice(0..0, n.ara.as_ref().map(|a| a.lag()));
                l
            })
            .collect();
        v.push(of(&self.master, 0, self.lag));
        v
    }

    /// エフェクトの下げ幅（dB）: (トラック, エフェクトの番号)
    pub fn reduction(&self, track: &str, insert: u32) -> Option<f64> {
        let s = if track == "master" { &self.master } else { &self.nodes.iter().find(|n| n.track.id == track)?.strip };
        s.slots.iter().find(|x| x.insert.id == insert)?.fx.reduction()
    }

    /// 曲を差し替える。音源などの用意ができたときも、同じ曲で呼ぶ
    pub fn set_song(&mut self, song: &Arc<Song>, parts: &dyn Parts<S>) {
        let map = Arc::new(song.map());
        let mut retimed = map != self.map;
        if retimed && self.pos > 0 {
            // テンポが変わっても、曲の同じ拍から続ける
            self.pos = (map.secs(self.map.tick(self.pos as f64 / self.rate)) * self.rate).round() as i64;
        }
        let tune = (1200.0 * (song.settings.tuning / 440.0).log2()) as f32;
        retimed |= tune != self.tune;
        self.tune = tune;
        let heard = song.audible();
        let mut old: HashMap<String, Node<S>> = self.nodes.drain(..).map(|n| (n.track.id.clone(), n)).collect();
        // 段の順に並べる（送り先は、必ず後の段）
        let order = levels(song);
        let mut nodes: Vec<Node<S>> = Vec::with_capacity(order.len());
        self.levels.clear();
        for (i, level) in &order {
            let t = &song.tracks[*i];
            // （別の曲の、同じ番号の違う種類のトラックを、使い回さない。前の曲の音符や歌が鳴る）
            let (mut n, mut fresh) = match old.remove(&t.id).filter(|n| n.track.kind == t.kind) {
                Some(n) => (n, false),
                None => (Node::new(t), true),
            };
            n.level = *level;
            // 内蔵の音源のつまみだけが変わったときは、鳴らしたまま値を送る
            if let (Some(Source::Synth { preset: a, values: v }), Source::Synth { preset: b, values: w }) = (&n.made, &t.source)
                && a == b
                && v != w
                && n.inst.is_some()
            {
                n.now.extend(synth::changes(a, v, w).into_iter().map(|(key, value)| Kind::Param { key, value }));
                n.made = Some(t.source.clone());
            }
            // 外部のプラグインは、設定が変わっても同じ実体（設定は、実体の側に入る）
            if let (Some(Source::Plugin { plugin: a }), Source::Plugin { plugin: b }) = (&n.made, &t.source) {
                let same = a.id == b.id && n.inst.as_ref().is_some_and(|i| i.tag() == parts.tag(&t.id, None));
                n.made = same.then(|| t.source.clone());
            }
            // スライサーは、直しても鳴らしたまま（できるまでは、前の音で）
            if let (Some(Source::Slicer { .. }), Source::Slicer { .. }, Some(i)) = (&n.made, &t.source, &mut n.inst) {
                parts.swap(t, &mut **i);
                n.made = Some(t.source.clone());
            }
            if t.kind == TrackKind::Notes && n.made.as_ref() != Some(&t.source) {
                // 音源が変わった: 新しいものができるまで、前のものは止める
                (n.inst, n.made) = (None, None);
                n.held.clear();
                n.rang.clear();
                n.sent.clear();
                if let Some(i) = parts.instrument(t, self.rate) {
                    (n.inst, n.made) = (Some(i), Some(t.source.clone()));
                    fresh = true;
                }
            }
            // スライサーは、音の高さをそろえるか・いつまで鳴るかが、切り分け方で変わる
            let same = !retimed && n.track.clips.len() == t.clips.len() && n.track.clips.iter().zip(&t.clips).all(|(a, b)| Arc::ptr_eq(a, b)) && (t.slicer().is_none() || n.track.source == t.source);
            if t.kind == TrackKind::Notes && (!same || fresh) {
                (n.events, n.spans) = events(t, &map, self.rate, if t.is_drums() { 0.0 } else { tune });
                if self.playing {
                    n.next = n.events.partition_point(|e| e.0 < self.pos);
                    if fresh {
                        n.start(self.pos, self.rate);
                    } else {
                        // なくなった・短くなった・高さの変わった音を止める
                        let alive = |end: fn(&Span) -> i64| -> HashSet<(u32, u8)> { n.spans.iter().filter(|s| s.from < self.pos && self.pos <= end(s)).map(|s| (s.note, s.key)).collect() };
                        let (held, heard) = (alive(|s| s.off), alive(|s| s.to));
                        n.now.extend(n.held.iter().filter(|h| h.0 < HAND && !held.contains(h)).map(|(note, key)| Kind::Off { note: *note, key: *key }));
                        n.begin.retain(|k| matches!(k, Kind::On { note, key, .. } | Kind::Off { note, key } if heard.contains(&(*note, *key))));
                        n.settle();
                    }
                }
            }
            if t.kind == TrackKind::Audio {
                let a = parts.ara(t);
                n.parts = audio(t, &map, self.rate, parts, a.as_ref());
                n.ara = a.map(plug::AraVoice::new);
            }
            n.track = t.clone();
            let knobs = |s: &Strip<S>| s.lanes.iter().filter_map(|l| if let Target::Source(k) = l.0 { Some(k) } else { None }).collect::<Vec<u32>>();
            let before = knobs(&n.strip);
            let own: &'static [Param] = if let Source::Synth { preset, .. } = &t.source { crate::synth::params(preset) } else { &[] };
            n.strip.set(&t.channel, &t.lanes, own, heard.contains(&t.id), parts, self.rate);
            // オートメーションをやめた、音源のつまみ
            if let Source::Synth { preset, values } = &t.source {
                let now = knobs(&n.strip);
                n.now.extend(before.iter().filter(|k| !now.contains(k)).filter_map(|k| Some(Kind::Param { key: *k, value: synth::value(preset, values, *k)? })));
            }
            let now = knobs(&n.strip);
            if let Some(i) = &mut n.inst {
                i.lanes(&now);
            }
            let k = nodes.len();
            match self.levels.last_mut().filter(|_| nodes.last().is_some_and(|p| p.level == *level)) {
                Some(l) => l.1 = k + 1,
                None => self.levels.push((k, k + 1)),
            }
            nodes.push(n);
        }
        self.costs.resize(self.levels.len(), f64::INFINITY);
        self.master.set(&song.master, &song.master_lanes, &[], !song.master.mute, parts, self.rate);
        self.connect(song, nodes);
        self.meters = self.nodes.iter().map(|n| (n.track.id.clone(), n.strip.meter.clone())).chain([("master".to_string(), self.master.meter.clone())]).collect();
        (self.song, self.map) = (song.clone(), map);
    }

    /// 線をつなぎ直して、遅れを合わせる
    fn connect(&mut self, song: &Song, mut nodes: Vec<Node<S>>) {
        let index: HashMap<String, usize> = nodes.iter().enumerate().map(|(i, n)| (n.track.id.clone(), i)).collect();
        // 前の線の、遅らせる分に残った音を引き継ぐ
        let mut lines: HashMap<(String, String, Option<usize>), (Delay<S>, Option<f64>)> = HashMap::new();
        let mut keep = |to: &str, edges: &mut Vec<Edge<S>>, names: &dyn Fn(usize) -> Option<String>| {
            for e in edges.drain(..) {
                if let Some(f) = names(e.from) {
                    lines.insert((f, to.to_string(), e.send), (e.delay, e.last));
                }
            }
        };
        let before = std::mem::take(&mut self.names);
        let name = |i: usize| before.get(i).cloned();
        for n in &mut nodes {
            let id = n.track.id.clone();
            keep(&id, &mut n.edges, &name);
        }
        keep("master", &mut self.master_edges, &name);
        keep("cue", &mut self.cue_edges, &name);
        let mut edge = |from: usize, to: &str, pre: bool, send: Option<usize>, id: &str| {
            let (delay, last) = lines.remove(&(id.to_string(), to.to_string(), send)).unwrap_or_default();
            Edge { from, pre, send, last, delay }
        };
        for t in &song.tracks {
            let Some(&i) = index.get(&t.id) else { continue };
            let c = &t.channel;
            if c.cue {
                self.cue_edges.push(edge(i, "cue", false, None, &t.id));
            } else if let Some(&k) = c.output.as_ref().and_then(|o| index.get(o)) {
                let to = nodes[k].track.id.clone();
                nodes[k].edges.push(edge(i, &to, false, None, &t.id));
            } else {
                self.master_edges.push(edge(i, "master", false, None, &t.id));
            }
            // 自分だけの音は、センドからもマスターへ行かない
            for (s, x) in c.sends.iter().enumerate().filter(|(_, x)| x.on && !c.cue) {
                if let Some(&k) = index.get(&x.to) {
                    nodes[k].edges.push(edge(i, &x.to, x.pre, Some(s), &t.id));
                }
            }
        }
        // 段の順に、遅れを足していく
        for i in 0..nodes.len() {
            let most = nodes[i].edges.iter().map(|e| nodes[e.from].lag_out).max().unwrap_or(0);
            nodes[i].lag_in = most;
            nodes[i].lag_out = most + nodes[i].own_lag();
            let lags: Vec<u32> = nodes[i].edges.iter().map(|e| nodes[e.from].lag_out).collect();
            for (e, l) in nodes[i].edges.iter_mut().zip(lags) {
                e.delay.resize((most - l) as usize);
            }
        }
        let most = self.master_edges.iter().chain(&self.cue_edges).map(|e| nodes[e.from].lag_out).max().unwrap_or(0);
        for e in &mut self.master_edges {
            e.delay.resize((most - nodes[e.from].lag_out) as usize);
        }
        self.lag = most + self.master.latency();
        for e in &mut self.cue_edges {
            e.delay.resize((self.lag - nodes[e.from].lag_out) as usize);
        }
        self.click_delay.resize(self.lag as usize);
        self.names = nodes.iter().map(|n| n.track.id.clone()).collect();
        self.taps.resize_with(nodes.len(), Tap::new);
        self.nodes = nodes;
    }

    /// くり返す範囲（サンプル）
    pub fn set_cycle(&mut self, c: Option<(i64, i64)>) {
        self.cycle = c.filter(|c| c.1 > c.0);
    }

    /// 移る。鳴っている曲の音と、手で鳴らしてもう離した音を止める
    pub fn seek(&mut self, pos: i64) {
        self.jump(pos);
        self.nodes.iter_mut().for_each(Node::hush_hand);
    }

    /// 止まっている間に、位置だけを移す（鳴っている音は、そのまま。オートメーションの値は、移った先のもの）
    pub fn place(&mut self, pos: i64) {
        if !self.playing {
            self.pos = pos;
        }
    }

    /// くり返しの頭に戻るときの `seek`。手で鳴らした音は、そのまま
    fn jump(&mut self, pos: i64) {
        self.pos = pos;
        for n in &mut self.nodes {
            n.release();
            if self.playing {
                n.start(pos, self.rate);
            }
        }
    }

    pub fn play(&mut self, on: bool) {
        if on == self.playing {
            return;
        }
        self.playing = on;
        for n in &mut self.nodes {
            if on {
                n.start(self.pos, self.rate);
            } else {
                n.release();
                n.hush_hand();
            }
        }
    }

    /// 中に残った音を全部捨てる（書き出しの始め）
    pub fn reset(&mut self) {
        for n in &mut self.nodes {
            n.held.clear();
            n.rang.clear();
            n.now.clear();
            n.begin.clear();
            n.sent.clear();
            if let Some(i) = &mut n.inst {
                i.reset();
            }
            if let Some(a) = &mut n.ara {
                a.reset();
            }
            n.strip.reset();
            n.edges.iter_mut().for_each(|e| (e.last, _) = (None, e.delay.clear()));
        }
        self.master.reset();
        self.master_edges.iter_mut().chain(&mut self.cue_edges).for_each(|e| e.delay.clear());
        self.click_delay.clear();
        self.click.on.clear();
        if self.playing {
            let (pos, rate) = (self.pos, self.rate);
            self.nodes.iter_mut().for_each(|n| n.start(pos, rate));
        }
    }

    /// 鍵盤などから、今すぐ鳴らす（次のブロックの頭で）
    pub fn send(&mut self, track: &str, k: Kind) {
        let Some(n) = self.nodes.iter_mut().find(|n| n.track.id == track) else { return };
        let k = match k {
            Kind::On { note, key, vel, cents, long, past } => {
                // 止まっている間は、曲の途中の値（下げた表情・曲げた高さなど）を引きずらない
                if !self.playing {
                    n.now.extend(n.sent.drain(..).map(|s| Kind::Rest(s.0)));
                }
                Kind::On { note, key, vel, cents: cents + if n.track.is_drums() { 0.0 } else { self.tune }, long, past }
            }
            // 手で動かした値をやめる: 曲で決まっている値があれば、それに
            Kind::Rest(id) => n.sent.iter().find(|s| s.0 == id).map_or(k, |s| s.1),
            k => {
                // 止まっている間に動かした値は、上の片付けで戻さない
                if let Some(id) = k.control().filter(|_| !self.playing) {
                    n.sent.retain(|s| s.0 != id);
                }
                k
            }
        };
        n.now.push(k);
    }

    /// 取り出す（`block` のすぐあとに。`out` はそのときの長さまで）。ないトラックなら false
    pub fn read<O: Float>(&self, what: What, out: [&mut [O]; 2]) -> bool {
        let b = match what {
            What::Master => &self.mix,
            What::Cue => &self.cue,
            What::Track(id) => match self.names.iter().position(|n| n == id) {
                Some(i) => &self.taps[i].out,
                None => return false,
            },
        };
        for (o, b) in out.into_iter().zip(&b.0) {
            o.iter_mut().zip(b).for_each(|(o, b)| *o = O::from_f64(b.to_f64()));
        }
        true
    }

    /// 音を作って `out` に入れる（長さは `out` の長さ）
    pub fn process<O: Float>(&mut self, out: Out<O>) {
        let n = out.master[0].len();
        let Out { master: [ml, mr], cue: [cl, cr] } = out;
        let mut at = 0;
        while at < n {
            let mut m = (n - at).min(BLOCK);
            if let Some((a, b)) = self.cycle.filter(|_| self.playing) {
                if self.pos >= b {
                    self.jump(a + (self.pos - b) % (b - a));
                }
                m = m.min((b - self.pos).max(1) as usize);
            }
            self.block(m);
            let to = at..at + m;
            self.read(What::Master, [&mut ml[to.clone()], &mut mr[to.clone()]]);
            self.read(What::Cue, [&mut cl[to.clone()], &mut cr[to]]);
            at += m;
        }
    }

    /// 続きを `n` サンプル（`BLOCK` まで）作る。くり返しの範囲は見ない
    pub fn block(&mut self, n: usize) {
        let map = self.map.clone();
        let tick = map.tick(self.pos as f64 / self.rate);
        let ctx = Ctx { rate: self.rate, pos: self.pos, bpm: map.bpm(tick), playing: self.playing, map: &map, cycle: self.cycle };
        for (&(a, b), cost) in self.levels.iter().zip(&mut self.costs) {
            let (done, rest) = self.taps.split_at_mut(a);
            let (level, taps) = (&mut self.nodes[a..b], &mut rest[..b - a]);
            let run = |x: &mut Node<S>, t: &mut Tap<S>| x.run(done, t, n, &ctx, &map);
            match &self.team {
                _ if level.len() < 2 => level.iter_mut().zip(taps).for_each(|(x, t)| run(x, t)),
                Some(team) => team.zip(cost, n as f64 / self.rate, level, taps, run),
                None => level.par_iter_mut().zip(taps).for_each(|(x, t)| run(x, t)),
            }
        }
        let _flush = Flush::new();
        self.mix.clear(n);
        for e in &mut self.master_edges {
            e.delay.add(&self.taps[e.from].out, &mut self.mix, n, 1.0, 1.0);
        }
        let p = self.pos - self.lag as i64;
        let (a, b) = (map.tick(p as f64 / self.rate), map.tick((p + n as i64) as f64 / self.rate));
        self.master.run(&mut self.mix, None, n, &ctx, p, (a, (b - a) / n as f64));
        self.cue.clear(n);
        for e in &mut self.cue_edges {
            e.delay.add(&self.taps[e.from].out, &mut self.cue, n, 1.0, 1.0);
        }
        self.click_buf.clear(n);
        self.click.run(&self.song, &map, self.pos, n, self.rate, self.playing, &mut self.click_buf);
        self.click_delay.add(&self.click_buf, &mut self.cue, n, 1.0, 1.0);
        let g = db(self.song.cue.gain_db);
        self.cue.0.iter_mut().for_each(|c| c[..n].iter_mut().for_each(|v| *v = S::from_f64(v.to_f64() * g)));
        if self.playing {
            self.pos += n as i64;
        }
    }
}

/// エンジン。音を持つ型は、曲の設定の「音声の内部処理」で決まる
pub enum Engine {
    F32(Box<Core<f32>>),
    F64(Box<Core<f64>>),
}

macro_rules! each {
    ($me:expr, $e:ident => $b:expr) => {
        match $me {
            Engine::F32($e) => $b,
            Engine::F64($e) => $b,
        }
    };
}

impl Engine {
    pub fn new(rate: f64, p: Processing) -> Engine {
        match p {
            Processing::Float32 => Engine::F32(Box::new(Core::new(rate))),
            Processing::Float64 => Engine::F64(Box::new(Core::new(rate))),
        }
    }

    pub fn processing(&self) -> Processing {
        if matches!(self, Engine::F32(_)) { Processing::Float32 } else { Processing::Float64 }
    }

    pub fn set_song<P: Parts<f32> + Parts<f64>>(&mut self, song: &Arc<Song>, parts: &P) {
        each!(self, e => e.set_song(song, parts))
    }

    /// 聞くときの、同時に計算するスレッドの組
    pub fn set_team(&mut self, team: Arc<Team>) {
        each!(self, e => e.team = Some(team))
    }

    /// 別の曲を開く前に: 前の曲のトラックの音源・残った音・手で動かした値を、全部捨てる（すぐあとに `set_song` をする）
    pub fn forget(&mut self) {
        each!(self, e => e.nodes.clear())
    }

    pub fn rate(&self) -> f64 {
        each!(self, e => e.rate())
    }

    pub fn map(&self) -> &Arc<TimeMap> {
        each!(self, e => e.map())
    }

    pub fn pos(&self) -> i64 {
        each!(self, e => e.pos())
    }

    pub fn playing(&self) -> bool {
        each!(self, e => e.playing())
    }

    pub fn latency(&self) -> u32 {
        each!(self, e => e.latency())
    }

    pub fn meters(&self) -> &HashMap<String, Arc<Meter>> {
        each!(self, e => e.meters())
    }

    pub fn lags(&self) -> Vec<Lag> {
        each!(self, e => e.lags())
    }

    pub fn reduction(&self, track: &str, insert: u32) -> Option<f64> {
        each!(self, e => e.reduction(track, insert))
    }

    pub fn set_cycle(&mut self, c: Option<(i64, i64)>) {
        each!(self, e => e.set_cycle(c))
    }

    pub fn seek(&mut self, pos: i64) {
        each!(self, e => e.seek(pos))
    }

    pub fn place(&mut self, pos: i64) {
        each!(self, e => e.place(pos))
    }

    pub fn play(&mut self, on: bool) {
        each!(self, e => e.play(on))
    }

    pub fn reset(&mut self) {
        each!(self, e => e.reset())
    }

    pub fn send(&mut self, track: &str, k: Kind) {
        each!(self, e => e.send(track, k))
    }

    pub fn block(&mut self, n: usize) {
        each!(self, e => e.block(n))
    }

    pub fn read<O: Float>(&self, what: What, out: [&mut [O]; 2]) -> bool {
        each!(self, e => e.read(what, out))
    }

    pub fn process<O: Float>(&mut self, out: Out<O>) {
        each!(self, e => e.process(out))
    }
}

/// トラックの番号と段（送り先のバスは、送り元より後の段）
fn levels(song: &Song) -> Vec<(usize, usize)> {
    let index: HashMap<&str, usize> = song.tracks.iter().enumerate().map(|(i, t)| (t.id.as_str(), i)).collect();
    let mut level = vec![0usize; song.tracks.len()];
    // 輪はないので（編集で断っている）、トラックの数だけくり返せば決まる
    for _ in 0..song.tracks.len() {
        let mut moved = false;
        for (i, t) in song.tracks.iter().enumerate() {
            let c = &t.channel;
            for to in c.output.iter().chain(c.sends.iter().filter(|s| s.on).map(|s| &s.to)).filter(|_| !c.cue) {
                if let Some(&k) = index.get(to.as_str()).filter(|k| **k != i && level[**k] <= level[i]) {
                    level[k] = level[i] + 1;
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
    let mut v: Vec<(usize, usize)> = level.into_iter().enumerate().collect();
    v.sort_by_key(|x| x.1);
    v
}

/// クリップの音符を、曲の頭からのサンプルの順のイベントに（`tune` は、全部の音に足すセント）
fn events(t: &Track, map: &TimeMap, rate: f64, tune: f32) -> (Vec<(i64, Kind)>, Vec<Span>) {
    let at = |tick: Tick| (map.secs(tick as f64) * rate).round() as i64;
    let mut v: Vec<(i64, u8, Kind)> = Vec::new();
    let mut spans = Vec::new();
    let slicer = t.slicer();
    for c in t.clips.iter().filter(|c| !c.mute) {
        let Some(n) = c.as_notes() else { continue };
        let head = c.id.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
        for (a, len, x) in n.played() {
            let (from, to) = (at(c.at + a), at(c.at + a + len));
            // 編集しても、同じ音符は同じ番号（鳴っている音を止められるように）
            let note = (head ^ x.id.wrapping_mul(0x9e37_79b1) ^ (a.div_euclid(n.cycle.unwrap_or(i64::MAX).max(1)) as u32).wrapping_mul(0x85eb_ca77)) & (HAND - 1);
            let to = to.max(from + 1);
            let (vel, cents) = (x.vel as f32 / 127.0, x.cents + tune);
            let long = (to - from) as f64 / rate;
            v.push((from, 2, Kind::On { note, key: x.key, vel, cents, long: long as f32, past: 0.0 }));
            v.push((to, 0, Kind::Off { note, key: x.key }));
            // 離したあとも、最後まで鳴らすスライス
            let last = slicer.filter(|p| p.whole).and_then(|p| p.at(x.key).map(|s| p.runs(s, x.key, long)).reduce(f64::max)).map_or(to, |s| to.max(from + (s * rate).round() as i64));
            spans.push(Span { from, off: to, to: last, note, key: x.key, vel, cents });
        }
        for (name, p) in &n.controls {
            let make = |x: f64| -> Option<Kind> {
                Some(match name.as_str() {
                    "bend" => Kind::Bend(x.clamp(-24.0, 24.0) as f32),
                    "pressure" => Kind::Pressure((x / 127.0).clamp(0.0, 1.0) as f32),
                    s => {
                        let cc: u8 = s.strip_prefix("cc")?.parse().ok().filter(|c| *c < 128)?;
                        // 左右のつまみは、64 がちょうど真ん中
                        let of = if cc == 10 || cc == 8 { 128.0 } else { 127.0 };
                        Kind::Cc { cc, value: (x / of).clamp(0.0, 1.0) as f32 }
                    }
                })
            };
            let cycle = n.cycle.filter(|k| *k > 0 && *k < n.len);
            for r in 0..cycle.map_or(1, |k| (n.len + k - 1) / k) {
                let base = r * cycle.unwrap_or(0);
                let end = cycle.unwrap_or(n.len).min(n.len - base);
                for (i, a) in p.iter().enumerate().filter(|(_, a)| a.at < end) {
                    v.extend(make(a.value).map(|k| (at(c.at + base + a.at.max(0)), 1, k)));
                    let Some(b) = p.get(i + 1).filter(|b| a.shape != Shape::Hold && b.value != a.value) else { continue };
                    let mut x = a.at + TICKS / 64;
                    while x < b.at.min(end) {
                        v.extend(value_at(p, x as f64).and_then(&make).map(|k| (at(c.at + base + x), 1, k)));
                        x += TICKS / 64;
                    }
                }
            }
        }
    }
    v.sort_by_key(|e| (e.0, e.1));
    (v.into_iter().map(|e| (e.0, e.2)).collect(), spans)
}

/// 音声のクリップを、鳴らす範囲に。重なる所は、互いにフェードして入れ替える
fn audio<S: Float>(t: &Track, map: &TimeMap, rate: f64, parts: &dyn Parts<S>, plugin: Option<&plug::Ara>) -> Vec<Part> {
    let mut v: Vec<Part> = Vec::new();
    for c in t.clips.iter().filter(|c| !c.mute) {
        let Some(a) = c.as_audio() else { continue };
        let lane = plugin.and_then(|p| p.clips.get(&c.id).copied());
        let (pcm, start) = match lane {
            Some(_) => (None, 0.0),
            None => match parts.audio(c) {
                Some((p, s)) => (Some(p), s),
                None => continue,
            },
        };
        let (from, to) = ara::range(c, map, rate);
        // 波形の位置は、曲の位置とのずれだけを丸める（分けたクリップのつなぎ目で、1 サンプルずれないように）
        let start = from + (start - map.secs(c.at as f64) * rate).round() as i64;
        let fade = |s: f64| ((s * rate).round() as i64).clamp(0, to - from);
        v.push(Part { from, to, pcm, lane: lane.unwrap_or(0), at: start, gain: db(a.gain_db), fade_in: fade(a.fade_in), fade_out: fade(a.fade_out) });
    }
    v.sort_by_key(|p| p.from);
    for i in 1..v.len() {
        let over = v[i - 1].to - v[i].from;
        if over > 0 && v[i].to > v[i - 1].to {
            v[i - 1].fade_out = v[i - 1].fade_out.max(over);
            v[i].fade_in = v[i].fade_in.max(over);
        }
    }
    v
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fx::create;
    use lemonteavideo_song::model::{AudioClip, Click, Media, Point, Send as Sending};
    use lemonteavideo_song::{Editor, Note, Op, Tempo};

    pub(crate) const RATE: f64 = 48000.0;

    /// 押している間、鍵の番号 / 100 の高さの直流を出す音源（`lag` だけ遅れる）。ペダル・ベンド（足す）・セント（1 につき 0.0001）も効く
    struct Dc {
        on: Vec<(u32, u8, f64, bool)>,
        line: std::collections::VecDeque<f64>,
        lag: usize,
        pedal: bool,
        bend: f64,
    }

    impl Dc {
        fn event(&mut self, k: Kind) {
            match k {
                Kind::On { note, key, cents, .. } => self.on.push((note, key, key as f64 / 100.0 + cents as f64 / 10000.0, true)),
                Kind::Off { note, key } => {
                    self.on.iter_mut().filter(|o| (o.0, o.1) == (note, key)).for_each(|o| o.3 = false);
                }
                Kind::Cc { cc: 64, value } => self.pedal = value >= 0.5,
                Kind::Bend(x) => self.bend = x as f64,
                Kind::Rest(64) => self.pedal = false,
                Kind::Rest(_) => self.bend = 0.0,
                _ => {}
            }
            let pedal = self.pedal;
            self.on.retain(|o| o.3 || pedal);
        }
    }

    impl<S: Float> Instrument<S> for Dc {
        fn process(&mut self, events: &[Event], out: [&mut [S]; 2]) {
            let [l, r] = out;
            for i in 0..l.len() {
                for e in events.iter().filter(|e| e.at as usize == i) {
                    self.event(e.kind);
                }
                self.line.push_back(self.on.iter().map(|o| o.2 + self.bend).sum());
                let v = if self.line.len() > self.lag { self.line.pop_front().unwrap() } else { 0.0 };
                l[i] += S::from_f64(v);
                r[i] += S::from_f64(v);
            }
        }
        fn reset(&mut self) {
            self.on.clear();
            self.line.clear();
        }
        fn latency(&self) -> u32 {
            self.lag as u32
        }
        fn active(&self) -> bool {
            !self.on.is_empty()
        }
    }

    /// 遅れるだけのエフェクト
    struct Late(Vec<[f64; 2]>, usize);
    impl<S: Float> Effect<S> for Late {
        fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
            let [l, r] = io;
            for i in 0..l.len() {
                let o = std::mem::replace(&mut self.0[self.1], [l[i].to_f64(), r[i].to_f64()]);
                (l[i], r[i]) = (S::from_f64(o[0]), S::from_f64(o[1]));
                self.1 = (self.1 + 1) % self.0.len();
            }
        }
        fn set(&mut self, _: u32, _: f64) {}
        fn latency(&self) -> u32 {
            self.0.len() as u32
        }
        fn reset(&mut self) {
            self.0.fill([0.0; 2]);
        }
    }

    /// 値を、そのまま音量にするエフェクト（なめらかにしない）
    struct Step(f64);
    impl<S: Float> Effect<S> for Step {
        fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
            io.into_iter().flatten().for_each(|v| *v = S::from_f64(v.to_f64() * self.0));
        }
        fn set(&mut self, _: u32, v: f64) {
            self.0 = v;
        }
        fn reset(&mut self) {}
    }

    pub(crate) struct Test;
    impl<S: Float> Parts<S> for Test {
        fn instrument(&self, t: &Track, _: f64) -> Option<Box<dyn Instrument<S>>> {
            let lag = t.name.parse().unwrap_or(0);
            Some(Box::new(Dc { on: vec![], line: Default::default(), lag, pedal: false, bend: 0.0 }))
        }
        fn effect(&self, _: &str, i: &Insert, rate: f64) -> Option<Box<dyn Effect<S>>> {
            match &i.fx {
                Fx::Builtin { kind, values } if kind == "late" => Some(Box::new(Late(vec![[0.0; 2]; values["n"] as usize], 0))),
                Fx::Builtin { kind, .. } if kind == "step" => Some(Box::new(Step(1.0))),
                Fx::Builtin { kind, values } => create(kind, values, rate),
                _ => None,
            }
        }
        fn audio(&self, c: &Clip) -> Option<(Arc<Pcm>, f64)> {
            let a = c.as_audio()?;
            // 素材: 1 秒ごとに 0.1 ずつ上がる階段
            let d: Vec<f64> = (0..480_000).map(|i| (i / 48000) as f64 * 0.1 + 0.1).collect();
            Some((Arc::new(Pcm::new(48000, vec![d])), a.from * RATE))
        }
    }

    pub(crate) fn track(name: &str, notes: &[(f64, f64, u8)]) -> Track {
        let list = notes.iter().map(|(a, l, k)| Note::new((a * 7680.0) as i64, (l * 7680.0) as i64, *k, 100)).collect();
        Track { name: name.into(), clips: vec![Arc::new(Clip::notes(0, 1_000_000, list))], ..Default::default() }
    }

    pub(crate) fn song(tracks: Vec<Track>) -> (Editor, Vec<String>) {
        let mut e = Editor::new(Song::default());
        let ids = tracks.into_iter().map(|t| e.apply(Op::AddTrack { track: t, index: None }).unwrap().created[0].clone()).collect();
        (e, ids)
    }

    /// 秒で始まりと終わりを決めて作る（マスターの左と右, 自分だけの音の左）。ブロックの長さは、ばらばらに
    fn play(e: &mut Engine, secs: f64) -> [Vec<f64>; 3] {
        let n = (secs * RATE) as usize;
        let mut v = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
        let mut r2 = vec![0.0; n];
        let mut at = 0;
        for k in [100usize, 512, 37, 1300, 64].iter().cycle() {
            let b = (at + k).min(n);
            let [l, r, c] = &mut v;
            e.process(Out { master: [&mut l[at..b], &mut r[at..b]], cue: [&mut c[at..b], &mut r2[at..b]] });
            at = b;
            if at == n {
                return v;
            }
        }
        v
    }

    fn engine(e: &Editor) -> Engine {
        let mut x = Engine::new(RATE, Processing::Float64);
        x.set_song(e.song(), &Test);
        x.reset();
        x.play(true);
        x
    }

    fn at(v: &[f64], secs: f64) -> f64 {
        v[(secs * RATE).round() as usize]
    }

    /// 遅れの違う道を通っても、音は 1 サンプルもずれない
    #[test]
    fn different_paths_arrive_together() {
        let (mut e, id) = song(vec![track("0", &[(0.5, 0.5, 10)]), track("700", &[(0.5, 0.5, 20)]), track("0", &[(0.5, 0.5, 40)]), Track { kind: TrackKind::Bus, ..Default::default() }, Track { kind: TrackKind::Bus, ..Default::default() }]);
        let late = |n: f64| Insert { id: 0, on: true, ara: false, fx: Fx::Builtin { kind: "late".into(), values: [("n".to_string(), n)].into() } };
        e.apply_all(vec![
            Op::SetInserts { track: id[0].clone(), inserts: vec![late(123.0)] },
            Op::SetChannel { track: id[2].clone(), change: lemonteavideo_song::edit::ChannelChange { output: Some(Some(id[3].clone())), ..Default::default() } },
            Op::SetInserts { track: id[3].clone(), inserts: vec![late(1000.0)] },
            // 1 番目からも、別のバスへ半分送る
            Op::SetSends { track: id[0].clone(), sends: vec![Sending { to: id[4].clone(), gain_db: -6.0205999, pre: false, on: true }] },
            Op::SetInserts { track: "master".into(), inserts: vec![late(50.0)] },
        ])
        .unwrap();
        let mut x = engine(&e);
        assert_eq!(x.latency(), 1050);
        let v = play(&mut x, 1.2);
        let edge: Vec<usize> = (1..v[0].len()).filter(|i| (v[0][*i] - v[0][i - 1]).abs() > 1e-9).collect();
        assert_eq!(edge, [24000 + 1050, 48000 + 1050], "どの音も同時に始まって終わる");
        assert!((at(&v[0], 0.7) - (0.10 + 0.05 + 0.20 + 0.40)).abs() < 1e-6, "{}", at(&v[0], 0.7));
        assert_eq!(x.lags().iter().map(|l| (l.source, l.total)).collect::<Vec<_>>(), [(0, 123), (700, 700), (0, 0), (0, 1000), (0, 123), (0, 1050)]);
    }

    /// スレッドの組で作っても、1 サンプルも変わらない
    #[test]
    fn a_team_makes_the_same_sound() {
        let (e, _) = song((0..9).map(|i| track(&i.to_string(), &[(0.0, 0.3, 48 + i * 3), (0.25, 0.5, 52 + i * 3), (0.9, 0.2, 60)])).collect());
        for p in [Processing::Float32, Processing::Float64] {
            let make = |team: Option<Team>| {
                let mut x = Engine::new(RATE, p);
                x.set_song(e.song(), &Test);
                if let Some(t) = team {
                    x.set_team(Arc::new(t));
                }
                x.play(true);
                play(&mut x, 1.5)
            };
            let plain = make(None);
            assert!(plain[0].iter().any(|v| v.abs() > 0.01));
            assert!(plain == make(Some(Team::eager(3))) && plain == make(Some(Team::new(3, || ()))) && plain == make(Some(Team::new(0, || ()))));
        }
    }

    /// 遅れのある音源やエフェクトが前後にあっても、エフェクトの値とセンドの量は、鳴っている音の時刻で動く
    #[test]
    fn lanes_wait_for_late_sounds() {
        let (mut e, id) = song(vec![track("700", &[(0.0, 9.0, 50)]), Track { kind: TrackKind::Bus, ..Default::default() }]);
        let fx = |id: u32, kind: &str, n: f64| Insert { id, on: true, ara: false, fx: Fx::Builtin { kind: kind.into(), values: [("n".to_string(), n)].into() } };
        let hold = |s: f64, v: f64| Point { shape: lemonteavideo_song::model::Shape::Hold, ..Point::new((s * 7680.0) as i64, v) };
        let lane = |param: &str, points: Vec<Point>| Op::SetLane { track: id[0].clone(), param: param.into(), points, on: true };
        e.apply_all(vec![
            Op::SetInserts { track: id[0].clone(), inserts: vec![fx(1, "late", 300.0), fx(2, "step", 0.0), fx(3, "late", 1000.0), fx(4, "step", 0.0), fx(5, "late", 200.0)] },
            lane("fx:2:0", vec![hold(0.0, 1.0), hold(0.5, 0.5)]),
            lane("fx:4:0", vec![hold(0.0, 1.0), hold(1.0, 0.2)]),
        ])
        .unwrap();
        let mut x = engine(&e);
        assert_eq!(x.latency(), 2200);
        let v = play(&mut x, 1.3);
        let edge: Vec<usize> = (2300..v[0].len()).filter(|i| (v[0][*i] - v[0][i - 1]).abs() > 1e-9).collect();
        // 値は 64 サンプルごとに変わる
        assert!(edge.len() == 2 && edge[0].abs_diff(24000 + 2200) <= 64 && edge[1].abs_diff(48000 + 2200) <= 64, "{edge:?}");
        assert!([(0.4, 0.5), (0.8, 0.25), (1.2, 0.05)].iter().all(|(t, w)| (at(&v[0], *t) - w).abs() < 1e-9));
        // センド: 0.5 秒で切る（1 回に作る長さの中では、なめらかに動く）
        e.apply_all(vec![
            lane("fx:2:0", vec![]),
            lane("fx:4:0", vec![]),
            Op::SetSends { track: id[0].clone(), sends: vec![Sending { to: id[1].clone(), gain_db: 0.0, pre: false, on: true }] },
            Op::SetInserts { track: id[1].clone(), inserts: vec![] },
        ])
        .unwrap();
        e.apply(lane("send:0", vec![hold(0.0, 0.0), hold(0.5, -200.0)])).unwrap();
        let mut x = engine(&e);
        let v = play(&mut x, 1.0);
        let end = (2300..v[0].len()).find(|i| v[0][*i] < 0.75).unwrap();
        assert!(end.abs_diff(24000 + 2200) <= 1300, "{end}");
    }

    #[test]
    fn mixer_settings_are_heard() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 9.0, 50)]), track("0", &[(0.0, 9.0, 25)]), track("0", &[(0.0, 9.0, 10)])]);
        let ch = |i: usize, v: serde_json::Value| -> Op { let mut m = v; m["op"] = "set_channel".into(); m["track"] = id[i].clone().into(); serde_json::from_value(m).unwrap() };
        let mut x = engine(&e);
        assert!((at(&play(&mut x, 0.2)[0], 0.1) - 0.85).abs() < 1e-9);
        e.apply_all(vec![ch(0, serde_json::json!({ "gain_db": -20.0 })), ch(1, serde_json::json!({ "pan": 100.0 })), ch(2, serde_json::json!({ "mute": true }))]).unwrap();
        x.set_song(e.song(), &Test);
        let v = play(&mut x, 0.2);
        // なめらかに変わって（急な段がない）、決めた値になる
        assert!(v[0].windows(2).all(|w| (w[1] - w[0]).abs() < 0.01));
        assert!((v[0][9000] - 0.05).abs() < 1e-6 && (v[1][9000] - 0.30).abs() < 1e-6, "{} {}", v[0][9000], v[1][9000]);
        // ソロ
        e.apply(ch(1, serde_json::json!({ "solo": true }))).unwrap();
        x.set_song(e.song(), &Test);
        assert!((play(&mut x, 0.2)[1][9000] - 0.25).abs() < 1e-6);
        // 自分だけの音: マスターには出ない。ソロの間も聞こえる
        e.apply(ch(2, serde_json::json!({ "mute": false, "cue": true }))).unwrap();
        x.set_song(e.song(), &Test);
        x.meters()["master"].take();
        let v = play(&mut x, 0.2);
        assert!((v[1][9000] - 0.25).abs() < 1e-6 && (v[2][9000] - 0.1).abs() < 1e-6, "{} {}", v[1][9000], v[2][9000]);
        let m = x.meters()["master"].take();
        assert!((m[1] - 0.25).abs() < 1e-3 && x.meters()["master"].take() == [0.0; 2]);
    }

    #[test]
    fn automation_and_loops() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 9.0, 100)])]);
        // 1 秒（2 拍）で -40 dB から 0 dB へ
        e.apply(Op::SetLane { track: id[0].clone(), param: "gain".into(), points: vec![Point::new(0, -40.0), Point::new(7680, 0.0)], on: true }).unwrap();
        let mut x = engine(&e);
        let v = play(&mut x, 1.5);
        // 真ん中では、フェーダーが半分の所
        let half = lemonteavideo_song::model::place_db((lemonteavideo_song::model::db_place(-40.0) + lemonteavideo_song::model::db_place(0.0)) / 2.0);
        assert!((crate::fx::to_db(at(&v[0], 0.5)) - half).abs() < 0.3 && (at(&v[0], 1.2) - 1.0).abs() < 1e-6);
        // 0.25〜0.5 秒をくり返す: ちょうどの所で戻る
        let (e, _) = song(vec![track("0", &[(0.25, 0.1, 30), (0.45, 1.0, 60)])]);
        let mut x = engine(&e);
        x.set_cycle(Some((12000, 24000)));
        let v = play(&mut x, 1.1);
        for k in 0..3 {
            let t = 0.25 * k as f64;
            assert_eq!([0.26, 0.34, 0.36, 0.46, 0.49].map(|s| at(&v[0], s + t)), [0.3, 0.3, 0.0, 0.6, 0.6], "{k} 回目");
        }
        assert_eq!(x.pos(), 12000 + (52800 - 12000) % 12000);
    }

    #[test]
    fn edits_while_playing_never_leave_a_note_on() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 1.0, 10), (0.2, 5.0, 20)])]);
        let clip = e.song().tracks[0].clips[0].id.clone();
        let mut x = engine(&e);
        assert!((at(&play(&mut x, 0.5)[0], 0.4) - 0.3).abs() < 1e-9);
        // 鳴っている音を消す・テンポを変える
        e.apply(Op::EditNotes { clip: clip.clone(), add: vec![], set: vec![], remove: vec![2] }).unwrap();
        x.set_song(e.song(), &Test);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.1).abs() < 1e-9);
        // テンポを変えても、曲の同じ拍から続く（0.6 秒 = 1.2 拍 → 0.3 秒。音は 2 拍 = 0.5 秒まで）
        e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm: 240.0, ramp: false }] }).unwrap();
        x.set_song(e.song(), &Test);
        assert_eq!(x.pos(), 14400);
        let v = play(&mut x, 0.3);
        assert!((at(&v[0], 0.05) - 0.1).abs() < 1e-9 && (at(&v[0], 0.19) - 0.1).abs() < 1e-9 && at(&v[0], 0.21).abs() < 1e-9);
        // 途中から始めても、長い音は鳴る。止めると消える
        x.seek(4800);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.1);
        x.play(false);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
        let p = x.pos();
        play(&mut x, 0.1);
        assert_eq!(x.pos(), p, "止まっている間は進まない");
        // 鍵盤から
        x.send(&id[0], Kind::press(HAND + 1, 77, 1.0));
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.77);
    }

    /// 弾いて録るときのように、流しながら手で鳴らしている音は、曲を直しても、くり返しで戻っても、移っても切れない
    #[test]
    fn played_keys_outlive_edits_and_loops() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 0.2, 10)])]);
        let clip = e.song().tracks[0].clips[0].id.clone();
        let mut x = engine(&e);
        x.set_cycle(Some((0, 24000)));
        let (a, b) = (HAND + 5, HAND + 6);
        x.send(&id[0], Kind::press(a, 40, 1.0));
        x.send(&id[0], Kind::press(b, 20, 1.0));
        assert!((at(&play(&mut x, 0.3)[0], 0.25) - 0.6).abs() < 1e-9);
        // 1 つ離して、それが音符になる
        x.send(&id[0], Kind::Off { note: b, key: 20 });
        e.apply(Op::EditNotes { clip, add: vec![Note { id: 9, ..Note::new(0, TICKS / 4, 20, 127) }], set: vec![], remove: vec![] }).unwrap();
        x.set_song(e.song(), &Test);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.4).abs() < 1e-9);
        // 頭に戻っても（0.05 秒は、曲の音も一緒に）
        let v = play(&mut x, 0.4);
        assert!((at(&v[0], 0.15) - 0.7).abs() < 1e-9 && (at(&v[0], 0.38) - 0.4).abs() < 1e-9, "{} {}", at(&v[0], 0.15), at(&v[0], 0.38));
        x.seek(12000);
        x.play(false);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.4).abs() < 1e-9);
        x.send(&id[0], Kind::Off { note: a, key: 40 });
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
    }

    /// 別の曲の、同じ番号の違う種類のトラックに、前の曲の音符は残らない
    #[test]
    fn another_song_does_not_keep_old_notes() {
        let (e, id) = song(vec![track("0", &[(0.0, 4.0, 30)])]);
        let mut x = engine(&e);
        assert!((at(&play(&mut x, 0.2)[0], 0.1) - 0.3).abs() < 1e-9);
        let mut other = Song::clone(e.song());
        let t = Arc::make_mut(&mut other.tracks[0]);
        (t.kind, t.clips) = (TrackKind::Bus, vec![]);
        assert_eq!(t.id, id[0]);
        x.set_song(&Arc::new(other), &Test);
        assert_eq!(at(&play(&mut x, 0.2)[0], 0.1), 0.0);
        // 手で動かした値も、別の曲を開けば残らない
        x.set_song(e.song(), &Test);
        x.play(false);
        x.send(&id[0], Kind::Bend(1.0));
        play(&mut x, 0.05);
        x.forget();
        x.set_song(e.song(), &Test);
        x.send(&id[0], Kind::press(HAND + 1, 30, 1.0));
        assert!((at(&play(&mut x, 0.2)[0], 0.1) - 0.3).abs() < 1e-9);
    }

    /// 止まっている間に位置だけを移しても、手で鳴らしている音は続く。オートメーションの値は、移った先のもの
    #[test]
    fn placing_keeps_what_is_ringing() {
        let (mut e, id) = song(vec![track("0", &[])]);
        let hold = |at: i64, value: f64| Point { at, value, shape: Shape::Hold };
        e.apply(Op::SetLane { track: id[0].clone(), param: "gain".into(), points: vec![hold(0, 0.0), hold(TICKS * 2, -20.0)], on: true }).unwrap();
        let mut x = engine(&e);
        x.play(false);
        x.send(&id[0], Kind::press(HAND + 1, 50, 1.0));
        assert!((at(&play(&mut x, 0.1)[0], 0.09) - 0.5).abs() < 1e-6);
        x.place(48000);
        assert!((at(&play(&mut x, 0.1)[0], 0.09) - 0.05).abs() < 1e-6 && x.pos() == 48000);
        // 流している間は、何もしない
        x.play(true);
        x.place(0);
        assert_eq!(x.pos(), 48000);
    }

    /// 途中から鳴らしても、音は 1 つずつ。鳴っている間に高さを変えた音も、止まる
    #[test]
    fn notes_sound_once_and_always_end() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 4.0, 10)])]);
        let clip = e.song().tracks[0].clips[0].id.clone();
        let mut x = Engine::new(RATE, Processing::Float64);
        x.set_song(e.song(), &Test);
        x.reset();
        // 画面の「再生」と同じ順: 始めてから移る
        x.seek(48000);
        x.play(true);
        x.seek(96000);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.1).abs() < 1e-9);
        // 始めた直後（まだ 1 度も作っていない間）に消した音符は、鳴らない
        x.seek(24000);
        let before = e.song().clone();
        e.apply(Op::SetNotes { clip: clip.clone(), list: vec![], keep_made: false }).unwrap();
        x.set_song(e.song(), &Test);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
        x.set_song(&before, &Test);
        x.seek(24000);
        play(&mut x, 0.1);
        // 高さを変える: 前の高さの音は、その場で止まる
        e.undo();
        e.apply(Op::EditNotes { clip, add: vec![], set: vec![lemonteavideo_song::edit::NoteChange { id: 1, key: Some(30), ..Default::default() }], remove: vec![] }).unwrap();
        x.set_song(e.song(), &Test);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
        x.seek(24000);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.3).abs() < 1e-9);
        let _ = id;
    }

    /// ペダルとベンドは、止める・移る・消すときに、その場所の値に戻る
    #[test]
    fn pedals_and_bends_do_not_linger() {
        let (mut e, _) = song(vec![track("0", &[(0.0, 0.25, 10), (1.0, 0.5, 20)])]);
        let clip = e.song().tracks[0].clips[0].id.clone();
        let hold = |at: f64, value: f64| Point { at: (at * 7680.0) as i64, value, shape: Shape::Hold };
        e.apply(Op::SetControl { clip: clip.clone(), control: "cc64".into(), points: vec![hold(0.1, 127.0)] }).unwrap();
        e.apply(Op::SetControl { clip: clip.clone(), control: "bend".into(), points: vec![hold(1.1, 1.0)] }).unwrap();
        let mut x = engine(&e);
        let v = play(&mut x, 1.3);
        assert!((at(&v[0], 0.5) - 0.1).abs() < 1e-6 && (at(&v[0], 1.05) - 0.3).abs() < 1e-6 && (at(&v[0], 1.2) - 2.3).abs() < 1e-6, "{} {} {}", at(&v[0], 0.5), at(&v[0], 1.05), at(&v[0], 1.2));
        // 止めると、ペダルで残っていた音も止まる
        x.play(false);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
        // 頭から: ベンドは 0 から。ペダルも、まだ踏んでいない
        x.play(true);
        x.seek(0);
        assert!((at(&play(&mut x, 0.2)[0], 0.05) - 0.1).abs() < 1e-6);
        // 鳴らしながら、値の動きを消す
        x.seek((1.15 * RATE) as i64);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 1.2).abs() < 1e-6);
        e.apply(Op::SetControl { clip, control: "bend".into(), points: vec![] }).unwrap();
        x.set_song(e.song(), &Test);
        assert!((at(&play(&mut x, 0.1)[0], 0.05) - 0.2).abs() < 1e-6);
    }

    /// 自分だけの音は、センドを付けてもマスターへ出ない。ミュート・ソロは、音量のつまみの前から送る音にも効く
    #[test]
    fn sends_obey_the_track() {
        let (mut e, id) = song(vec![track("0", &[(0.0, 9.0, 10)]), track("0", &[(0.0, 9.0, 40)]), Track { kind: TrackKind::Bus, ..Default::default() }]);
        e.apply(Op::SetSends { track: id[0].clone(), sends: vec![Sending { to: id[2].clone(), gain_db: 0.0, pre: true, on: true }] }).unwrap();
        let mut x = engine(&e);
        let mut hear = |e: &mut Editor, i: usize, c: lemonteavideo_song::edit::ChannelChange| {
            e.apply(Op::SetChannel { track: id[i].clone(), change: c }).unwrap();
            x.set_song(e.song(), &Test);
            let v = play(&mut x, 0.2);
            [0, 2].map(|k| (at(&v[k], 0.19) * 1e4).round() / 1e4)
        };
        let c = lemonteavideo_song::edit::ChannelChange::default;
        assert_eq!(hear(&mut e, 0, c()), [0.6, 0.0]);
        assert_eq!(hear(&mut e, 0, lemonteavideo_song::edit::ChannelChange { mute: Some(true), ..c() }), [0.4, 0.0]);
        assert_eq!(hear(&mut e, 0, lemonteavideo_song::edit::ChannelChange { mute: Some(false), cue: Some(true), ..c() }), [0.4, 0.1]);
        assert_eq!(hear(&mut e, 0, lemonteavideo_song::edit::ChannelChange { cue: Some(false), ..c() }), [0.6, 0.0]);
        assert_eq!(hear(&mut e, 1, lemonteavideo_song::edit::ChannelChange { solo: Some(true), ..c() }), [0.4, 0.0]);
    }

    /// 基準の高さを変えると、ドラムのほかの音の高さが変わる
    #[test]
    fn tuning_moves_every_note() {
        let (mut e, _) = song(vec![track("0", &[(0.0, 9.0, 0)])]);
        let mut x = engine(&e);
        assert_eq!(at(&play(&mut x, 0.1)[0], 0.05), 0.0);
        e.apply(Op::SetSong { name: None, sample_rate: None, audio_processing: None, end: None, tail: None, tuning: Some(442.0) }).unwrap();
        x.set_song(e.song(), &Test);
        x.seek(4800);
        let cents = at(&play(&mut x, 0.1)[0], 0.05) * 10000.0;
        assert!((cents - 7.85).abs() < 0.01, "{cents}");
    }

    /// 数でない値が入っても、その所だけが無音になって、あとは元に戻る。オートメーションは、つまみの範囲まで
    #[test]
    fn broken_values_do_not_silence_the_rest() {
        struct Bad;
        impl Parts<f64> for Bad {
            fn instrument(&self, t: &Track, r: f64) -> Option<Box<dyn Instrument<f64>>> {
                Test.instrument(t, r)
            }
            fn effect(&self, o: &str, i: &Insert, r: f64) -> Option<Box<dyn Effect<f64>>> {
                Test.effect(o, i, r)
            }
            fn audio(&self, _: &Clip) -> Option<(Arc<Pcm>, f64)> {
                Some((Arc::new(Pcm::new(48000, vec![(0..96000).map(|i| if i == 24000 { f64::NAN } else { 0.1 }).collect::<Vec<f64>>()])), 0.0))
            }
        }
        let (mut e, id) = song(vec![Track { kind: TrackKind::Audio, ..Default::default() }]);
        let m = e.apply(Op::AddMedia { media: Media { path: "x".into(), ..Default::default() } }).unwrap().created[0].clone();
        e.apply(Op::AddClips { track: id[0].clone(), clips: vec![Clip::audio(0, AudioClip::new(&m, 0.0, 2.0))] }).unwrap();
        e.apply(Op::SetInserts { track: id[0].clone(), inserts: vec![Insert { id: 1, on: true, ara: false, fx: Fx::Builtin { kind: "eq".into(), values: [("lo_db".to_string(), 0.01)].into() } }] }).unwrap();
        e.apply(Op::SetLane { track: id[0].clone(), param: "gain".into(), points: vec![Point::new(0, 900.0)], on: true }).unwrap();
        let mut x = Core::<f64>::new(RATE);
        x.set_song(e.song(), &Bad);
        x.play(true);
        let n = 72000;
        let (mut l, mut r, mut a, mut b) = (vec![0f64; n], vec![0f64; n], vec![0f64; n], vec![0f64; n]);
        x.process(Out { master: [&mut l, &mut r], cue: [&mut a, &mut b] });
        assert!(l.iter().all(|v| v.is_finite()) && (l[71000] / 0.1 / db(24.0) - 1.0).abs() < 0.01, "{}", l[71000]);
    }

    /// クリップを分けても、波形のつなぎ目はずれない（割り切れないテンポ）
    #[test]
    fn split_clips_join_without_a_gap() {
        struct Ramp;
        impl Parts<f64> for Ramp {
            fn instrument(&self, _: &Track, _: f64) -> Option<Box<dyn Instrument<f64>>> {
                None
            }
            fn effect(&self, _: &str, _: &Insert, _: f64) -> Option<Box<dyn Effect<f64>>> {
                None
            }
            fn audio(&self, c: &Clip) -> Option<(Arc<Pcm>, f64)> {
                Some((Arc::new(Pcm::new(48000, vec![(0..2_000_000).map(|i| i as f64).collect::<Vec<f64>>()])), c.as_audio()?.from * RATE))
            }
        }
        for bpm in [130.0, 140.0, 174.0, 93.7] {
            let (mut e, id) = song(vec![Track { kind: TrackKind::Audio, ..Default::default() }]);
            let m = e.apply(Op::AddMedia { media: Media { path: "x".into(), ..Default::default() } }).unwrap().created[0].clone();
            e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm, ramp: false }] }).unwrap();
            let mut last = e.apply(Op::AddClips { track: id[0].clone(), clips: vec![Clip::audio(TICKS, AudioClip::new(&m, 0.3, 30.0))] }).unwrap().created[0].clone();
            for k in 2..12 {
                last = e.apply(Op::SplitClips { ids: vec![last], at: TICKS * 4 * k + 7 * k }).unwrap().created[0].clone();
            }
            let mut x = Core::<f64>::new(RATE);
            x.set_song(e.song(), &Ramp);
            x.play(true);
            let n = 900_000;
            let (mut l, mut r, mut a, mut b) = (vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]);
            x.process(Out { master: [&mut l, &mut r], cue: [&mut a, &mut b] });
            let from = l.iter().position(|v| *v > 0.0).unwrap();
            assert!(l[from..].windows(2).all(|w| w[1] - w[0] == 1.0), "{bpm}");
        }
    }

    #[test]
    fn sounds_of_files_cross_over() {
        let (mut e, id) = song(vec![Track { kind: TrackKind::Audio, ..Default::default() }]);
        let m = e.apply(Op::AddMedia { media: Media { path: "x".into(), ..Default::default() } }).unwrap().created[0].clone();
        let clip = |at: f64, from: f64, secs: f64| Clip::audio((at * 7680.0) as i64, AudioClip::new(&m, from, secs));
        e.apply(Op::AddClips { track: id[0].clone(), clips: vec![clip(1.0, 2.0, 1.0), clip(1.8, 4.0, 1.0)] }).unwrap();
        let mut x = engine(&e);
        let v = play(&mut x, 3.0);
        // 素材の 2 秒の所（0.3）・重なりの真ん中は、同じ大きさで混ざる・4 秒の所（0.5）
        let h = std::f64::consts::FRAC_1_SQRT_2;
        assert!((at(&v[0], 0.9)).abs() < 1e-9 && (at(&v[0], 1.4) - 0.3).abs() < 1e-6 && (at(&v[0], 1.9) - (0.3 + 0.5) * h).abs() < 1e-3 && (at(&v[0], 2.5) - 0.5).abs() < 1e-6 && at(&v[0], 2.81).abs() < 1e-9);
    }

    #[test]
    fn the_metronome_is_only_for_me() {
        let (mut e, _) = song(vec![]);
        let mut cue = e.song().cue.clone();
        cue.click = Click { on: true, gain_db: 0.0, divide: 2, ..Default::default() };
        e.apply(Op::SetCue { cue }).unwrap();
        let mut x = engine(&e);
        let v = play(&mut x, 2.4);
        assert!(v[0].iter().all(|s| *s == 0.0));
        let loud: Vec<f64> = (0..9).map(|k| { let a = (k as f64 * 0.25 * RATE) as usize; v[2][a..a + 1000].iter().fold(0.0, |m: f64, s| m.max(s.abs())) }).collect();
        assert!((0..9).all(|k| loud[k] > 0.1) && loud[0] > loud[2] && loud[2] > loud[1] && (loud[8] - loud[0]).abs() < 0.02, "{loud:?}");
        // 拍の間は鳴らない
        assert!(v[2][8000..11990].iter().all(|s| s.abs() < 1e-3));
    }
}

//! サンプラーのボイス（1 つの波形を、音程・音量・フィルターを動かしながら鳴らす）と、音源としての入口。

use super::tables::{PHASES, Table, pick};
use super::{Curve, Env, FilterKind, From, Inst, Lfo, LoopMode, Mod, PAD, STEP, Sample, To, Trigger, secs};
use crate::Float;
use crate::event::{Event, HAND, Instrument, Kind};
use lemonteavideo_song::slicer::SLACK;
use std::f64::consts::PI;
use std::sync::Arc;

/// 同時に鳴らす数の上限
const VOICES: usize = 256;
/// 消えたとみなす大きさ（-100 dB）
const SILENT: f64 = 1e-5;
/// 離した音が消えるまでの、いちばん短い時間（秒）
const SOFT: f32 = 0.008;
/// 再生を止めたときに、鳴り続けるはずの音が消えるまで（秒）
const HUSH: f32 = 0.03;

/// 演奏で変わる値
#[derive(Clone, Debug)]
struct Hands {
    cc: [f32; 128],
    bend: f32,
    pressure: f32,
}

impl Hands {
    fn new() -> Hands {
        let mut cc = [0.0; 128];
        // 音量・表情はいっぱい、左右は真ん中（音量はトラックのつまみで決める）
        (cc[7], cc[11], cc[10], cc[8]) = (1.0, 1.0, 0.5, 0.5);
        Hands { cc, bend: 0.0, pressure: 0.0 }
    }

    /// 音色の決めた、はじめの値で
    fn of(inst: &Inst) -> Hands {
        let mut h = Hands::new();
        inst.first_cc.iter().for_each(|(n, v)| h.cc[*n as usize & 127] = *v);
        h
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Delay,
    Attack,
    Hold,
    Decay,
    Release,
    Done,
}

/// 動きの今の値
#[derive(Clone, Copy, Debug)]
struct Ramp {
    env: Env,
    stage: Stage,
    /// 今の段に入ってからの時間（秒）
    t: f32,
    level: f64,
    /// 音量（dB で下がる）か、まっすぐ動く値か
    loud: bool,
    fall_db: f32,
    from: f64,
}

impl Ramp {
    fn new(env: Env, key: f32, loud: bool, fall_db: f32) -> Ramp {
        let k = |r: f32| if r == 1.0 { 1.0 } else { r.powf(key - 60.0) };
        let env = Env { hold: env.hold * k(env.key_hold), decay: env.decay * k(env.key_decay), ..env };
        let mut r = Ramp { env, stage: Stage::Delay, t: 0.0, level: 0.0, loud, fall_db, from: 0.0 };
        r.step(0.0);
        r
    }

    fn release(&mut self) {
        if !matches!(self.stage, Stage::Release | Stage::Done) {
            (self.stage, self.t, self.from) = (Stage::Release, 0.0, self.level);
            // 決まりの値 (0 秒に近い) のままだと、大きい音が 1 度に切れて「プチッ」と鳴る
            if self.loud {
                self.env.release = self.env.release.max(SOFT);
            }
        }
    }

    /// 今の大きさから、`secs` 秒で消す（もう離したあとでも）
    fn choke(&mut self, secs: f32) {
        if self.stage != Stage::Done {
            let left = if self.stage == Stage::Release { self.env.release - self.t } else { f32::MAX };
            if left > secs {
                (self.stage, self.t, self.from, self.env.release) = (Stage::Release, 0.0, self.level, secs);
            }
        }
    }

    /// `dt` 秒進める
    fn step(&mut self, dt: f32) {
        self.t += dt;
        loop {
            let e = &self.env;
            match self.stage {
                Stage::Delay => {
                    if self.t < e.delay {
                        self.level = 0.0;
                        return;
                    }
                    (self.t, self.stage) = (self.t - e.delay, Stage::Attack);
                }
                Stage::Attack => {
                    if self.t < e.attack {
                        self.level = (self.t / e.attack) as f64;
                        return;
                    }
                    (self.t, self.stage, self.level) = (self.t - e.attack, Stage::Hold, 1.0);
                }
                Stage::Hold => {
                    if self.t < e.hold {
                        return;
                    }
                    (self.t, self.stage) = (self.t - e.hold, Stage::Decay);
                }
                Stage::Decay => {
                    let s = e.sustain as f64;
                    let down = if e.decay > 0.0 { (self.t / e.decay) as f64 } else { f64::MAX };
                    let v = if self.loud { db(-(self.fall_db as f64) * down.min(1e3)) } else { 1.0 - down };
                    self.level = v.max(s);
                    if self.loud && self.level < SILENT {
                        self.stage = Stage::Done;
                    }
                    return;
                }
                Stage::Release => {
                    let down = if e.release > 0.0 { (self.t / e.release) as f64 } else { f64::MAX };
                    self.level = if self.loud { self.from * db(-(self.fall_db as f64) * down.min(1e3)) } else { (self.from - down.min(1.0)).max(0.0) };
                    if self.level < SILENT {
                        (self.level, self.stage) = (0.0, Stage::Done);
                    }
                    return;
                }
                Stage::Done => {
                    self.level = 0.0;
                    return;
                }
            }
        }
    }
}

fn db(v: f64) -> f64 {
    10f64.powf(v / 20.0)
}

/// 三角波の LFO（-1〜1）
fn wave(l: &Lfo, t: f32) -> f64 {
    if t < l.delay {
        return 0.0;
    }
    let t = t - l.delay;
    let depth = if l.fade > 0.0 { (t / l.fade).min(1.0) } else { 1.0 };
    let p = (t * l.hz + 0.25).fract();
    ((if p < 0.5 { p * 4.0 - 1.0 } else { 3.0 - p * 4.0 }) * depth) as f64
}

/// 2 次のフィルター（TPT の状態変数型。動かしても乱れない）
#[derive(Clone, Copy, Debug, Default)]
struct Filter {
    s: [[f64; 2]; 2],
    a: [f64; 3],
    k: f64,
    gain: f64,
}

impl Filter {
    fn set(&mut self, hz: f64, res_db: f64, rate: f64, level: bool) {
        // 0 dB で、とがりのない形
        let q = db(res_db.clamp(0.0, 40.0) - 3.0103).max(0.5);
        let g = (PI * (hz / rate).clamp(1e-5, 0.49)).tan();
        self.k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + self.k));
        self.a = [a1, g * a1, g * g * a1];
        // とがらせた分、全体を下げる
        self.gain = if level && q > std::f64::consts::FRAC_1_SQRT_2 { (std::f64::consts::FRAC_1_SQRT_2 / q).sqrt() } else { 1.0 };
    }

    fn run(&mut self, c: usize, v: f64, kind: FilterKind) -> f64 {
        let s = &mut self.s[c];
        let v3 = v - s[1];
        let v1 = self.a[0] * s[0] + self.a[1] * v3;
        let v2 = s[1] + self.a[1] * s[0] + self.a[2] * v3;
        s[0] = 2.0 * v1 - s[0];
        s[1] = 2.0 * v2 - s[1];
        self.gain
            * match kind {
                FilterKind::Low => v2,
                FilterKind::Band => self.k * v1,
                FilterKind::High => v - self.k * v1 - v2,
                FilterKind::Notch => v - self.k * v1,
            }
    }
}

struct Voice {
    inst: Arc<Inst>,
    zone: usize,
    sample: Arc<Sample>,
    note: u32,
    key: u8,
    vel: f32,
    cents: f32,
    /// 重なりでの音量（強さ・鍵の端の入れ替え）
    mix: f64,
    pos: f64,
    ratio: f64,
    table: &'static Table,
    amp: Ramp,
    env: Ramp,
    /// 重ねたフィルター（`Zone::poles` の数だけ使う）と、くじでずらす高さ（セント）
    filter: [Filter; 3],
    cutoff: f64,
    /// 鳴り始めるまでの残り（サンプル）
    wait: usize,
    /// 計算の区切りまでの残りと、時間（秒。足していくので、長い音でもずれないように 64 ビットで）
    left: usize,
    t: f64,
    /// 音符の長さ（秒。スライサーのものだけ。ほかは無限大）
    long: f32,
    /// 左右の音量（今と、次の区切りまでの動き）
    gain: [f64; 2],
    slope: [f64; 2],
    looping: bool,
    /// 1 度くり返したか（くり返しの頭より前を、終わりの側から読む）
    wrapped: bool,
    held: bool,
    /// ペダルで残っている
    pedal: bool,
    /// 今、ペダルを踏んでいる
    foot: bool,
    /// 音符の終わりの間際に、ペダルを踏んでいたので、頭へ戻った
    over: bool,
    off_by: u32,
    age: u64,
    done: bool,
    /// 押したときの鍵と強さで決まった分
    still: Moved,
}

/// 演奏の値から、動かす量を足し合わせる
#[derive(Clone, Copy)]
struct Moved {
    amp: f64,
    pitch: f64,
    cutoff: f64,
    attenuation: f64,
    pan: f64,
    vibrato: f64,
    lfo_cutoff: f64,
    lfo_gain: f64,
    resonance: f64,
    env_cutoff: f64,
    env_pitch: f64,
    /// 押したときに決まるもの
    times: [[f32; 5]; 2],
    start: f64,
}

impl Default for Moved {
    fn default() -> Moved {
        Moved { amp: 1.0, pitch: 0.0, cutoff: 0.0, attenuation: 0.0, pan: 0.0, vibrato: 0.0, lfo_cutoff: 0.0, lfo_gain: 0.0, resonance: 0.0, env_cutoff: 0.0, env_pitch: 0.0, times: [[0.0; 5]; 2], start: 0.0 }
    }
}

/// 端で少しずつ入れ替えるときの音量（`x` は 0〜127）
fn cross([a, b, c, d]: [u8; 4], x: f64) -> f64 {
    let up = if b > a { ((x - a as f64) / (b - a) as f64).clamp(0.0, 1.0) } else { 1.0 };
    let down = if d > c { ((d as f64 - x) / (d - c) as f64).clamp(0.0, 1.0) } else { 1.0 };
    (up * down).sqrt()
}

fn curve(x: f64, c: Curve) -> f64 {
    let concave = |x: f64| if x >= 1.0 { 1.0 } else { (-(40.0 / 96.0) * (1.0 - x).log10()).clamp(0.0, 1.0) };
    match c {
        Curve::Linear => x,
        Curve::Concave => concave(x),
        Curve::Convex => 1.0 - concave(1.0 - x),
        Curve::Switch => (x >= 0.5) as u8 as f64,
    }
}

/// `m` に、`mods` の分を足す
fn moved(mut m: Moved, mods: &[Mod], h: &Hands, vel: f32, key: u8) -> Moved {
    let raw = |f: From| match f {
        From::Vel => vel as f64,
        From::Key => key as f64 / 127.0,
        From::Cc(n) => h.cc[n as usize & 127] as f64,
        From::Bend => h.bend.clamp(-1.0, 1.0) as f64 * 0.5 + 0.5,
        From::Pressure => h.pressure as f64,
        From::One => 1.0,
    };
    let bent = |f: From, c: Curve, flip: bool, both: bool| {
        let r = if flip { 1.0 - raw(f) } else { raw(f) };
        if both {
            let s = r * 2.0 - 1.0;
            s.signum() * curve(s.abs(), c)
        } else {
            curve(r, c)
        }
    };
    for x in mods {
        let by = if x.by.from == From::One { 1.0 } else { bent(x.by.from, x.by.curve, x.by.flip, x.by.both) };
        let v = bent(x.from, x.curve, x.flip, x.both) * by * x.amount as f64;
        match x.to {
            To::Pitch => m.pitch += v,
            To::Cutoff => m.cutoff += v,
            To::Attenuation => m.attenuation += v,
            To::Pan => m.pan += v,
            To::VibratoDepth => m.vibrato += v,
            To::LfoCutoff => m.lfo_cutoff += v,
            To::LfoGain => m.lfo_gain += v,
            To::Resonance => m.resonance += v,
            To::EnvCutoff => m.env_cutoff += v,
            To::EnvPitch => m.env_pitch += v,
            To::Time(a, b) => m.times[a as usize & 1][b as usize % 5] += v as f32,
            To::Start => m.start += v,
            To::Amp => m.amp *= v,
        }
    }
    m
}

impl Voice {
    /// 音符の途中から鳴らす: 始めの `secs` 秒を飛ばす
    fn skip(&mut self, secs: f64, rate: f64) {
        let z = &self.inst.zones[self.zone];
        let (ls, le) = (z.loop_start as f64, z.loop_end as f64);
        self.t = secs;
        self.pos = (self.pos + secs * rate * self.ratio).round();
        if self.looping && self.pos >= le {
            (self.pos, self.wrapped) = (ls + (self.pos - ls) % (le - ls), true);
        }
        self.done = self.pos >= z.end as f64;
    }

    /// 次の `STEP` サンプルの、音程・音量・フィルター。`first` なら、音量をすぐその値に
    fn control(&mut self, h: &Hands, rate: f64, first: bool) {
        let inst = self.inst.clone();
        let z = &inst.zones[self.zone];
        let mut m = moved(self.still, &z.mods, h, self.vel, self.key);
        // ピッチベンド
        m.pitch += h.bend as f64 * if h.bend >= 0.0 { inst.bend.0 } else { inst.bend.1 } as f64;
        let dt = STEP as f32 / rate as f32;
        let (vib, lfo) = (wave(&z.vibrato, self.t as f32), wave(&z.lfo, self.t as f32));
        let env = if z.env_convex && self.env.stage == Stage::Attack { curve(self.env.level, Curve::Convex) } else { self.env.level };
        let cents = (self.key as f64 - z.root as f64) * z.track as f64 + z.tune as f64 + self.cents as f64 + m.pitch + env * (z.env_pitch as f64 + m.env_pitch) + vib * (z.vibrato_depth as f64 + m.vibrato) + lfo * z.lfo_pitch as f64;
        self.ratio = (self.sample.rate / rate * 2f64.powf(cents / 1200.0)).clamp(1e-4, 256.0);
        self.table = pick(self.ratio);
        if let Some(c) = z.cutoff {
            let by = m.cutoff + env * (z.env_cutoff as f64 + m.env_cutoff) + lfo * (z.lfo_cutoff as f64 + m.lfo_cutoff) + (self.key as f64 - 60.0) * z.cutoff_track as f64;
            let hz = (c as f64 * 2f64.powf((by + self.cutoff) / 1200.0)).clamp(10.0, rate * 0.49);
            // とがりは、最初の 1 つだけに
            for (i, f) in self.filter[..z.poles.clamp(1, 3) as usize].iter_mut().enumerate() {
                f.set(hz, if i == 0 { z.resonance as f64 + m.resonance } else { 0.0 }, rate, z.level_peak);
            }
        }
        self.amp.step(if first { 0.0 } else { dt });
        self.env.step(if first { 0.0 } else { dt });
        self.t += if first { 0.0 } else { STEP as f64 / rate };
        self.foot = h.cc[64] >= 0.5;
        // 音符の終わりと一緒にペダルを上げた: 頭へ戻った分は、鳴らさない
        if self.over && !self.foot {
            if self.t < self.long as f64 + 2.0 * SLACK {
                self.amp.choke(5e-4);
            }
            self.over = false;
        }
        // 区切りの終わりでの音量へ、まっすぐ動かす
        let mut end = self.amp;
        end.step(dt);
        let swap: f64 = z.cc_fade.iter().map(|(n, f)| cross(*f, h.cc[*n as usize & 127] as f64 * 127.0)).product();
        let k = self.mix * swap * m.amp * db(-(z.attenuation as f64 + m.attenuation).max(-24.0) + lfo * (z.lfo_gain as f64 + m.lfo_gain) + inst.gain_db as f64);
        let p = (z.pan as f64 + m.pan).clamp(-1.0, 1.0);
        let sides = if self.sample.data.len() > 1 || z.plain {
            [(1.0 - p).min(1.0), (1.0 + p).min(1.0)]
        } else {
            let a = (p + 1.0) * PI / 4.0;
            [a.cos(), a.sin()]
        };
        for c in 0..2 {
            let to = end.level * k * sides[c];
            if first {
                self.gain[c] = self.amp.level * k * sides[c];
            }
            self.slope[c] = (to - self.gain[c]) / STEP as f64;
        }
        if self.amp.stage == Stage::Done {
            self.done = true;
        }
    }

    /// 位置 `i`（くり返しの前後もつないで）の値
    fn at(&self, d: &[f32], i: i64, ls: i64, le: i64) -> f32 {
        let mut i = i;
        if self.looping {
            let n = le - ls;
            if i >= le {
                i = ls + (i - le) % n;
            } else if i < ls && self.wrapped {
                i = le - 1 - (ls - 1 - i) % n;
            }
        }
        d.get((i + PAD as i64).max(0) as usize).copied().unwrap_or(0.0)
    }

    fn render<S: Float>(&mut self, out: &mut [&mut [S]; 2], from: usize, n: usize, h: &Hands, rate: f64) {
        let skip = self.wait.min(n);
        self.wait -= skip;
        let (from, n) = (from + skip, n - skip);
        let sample = self.sample.clone();
        let (ls, le, end, filters, kind) = {
            let z = &self.inst.zones[self.zone];
            (z.loop_start as i64, z.loop_end as i64, z.end as f64, if z.cutoff.is_some() { z.poles.clamp(1, 3) as usize } else { 0 }, z.filter)
        };
        let stereo = sample.data.len() > 1;
        let plain = self.inst.zones[self.zone].plain;
        for i in from..from + n {
            if self.left == 0 {
                self.control(h, rate, false);
                self.left = STEP;
                if self.done {
                    return;
                }
            }
            self.left -= 1;
            let whole = self.pos.floor();
            let ip = whole as i64;
            let ph = (self.pos - whole) * PHASES as f64;
            let row = ph as usize;
            let f = (ph - row as f64) as f32;
            let taps = self.table.taps;
            let half = taps as i64 / 2;
            let (a, b) = (self.table.row(row), self.table.row(row + 1));
            let near = self.looping && (ip + half >= le || self.wrapped && ip - half < ls);
            let read = |d: &[f32]| -> f32 {
                let s0 = ip - half + 1;
                if near || s0 + (PAD as i64) < 0 || (s0 + PAD as i64) as usize + taps > d.len() {
                    (0..taps).map(|k| self.at(d, s0 + k as i64, ls, le) * (a[k] + (b[k] - a[k]) * f)).sum()
                } else {
                    let s = &d[(s0 + PAD as i64) as usize..][..taps];
                    let mut acc = [0f32; 8];
                    for ((s, a), b) in s.chunks_exact(8).zip(a.chunks_exact(8)).zip(b.chunks_exact(8)) {
                        for k in 0..8 {
                            acc[k] += s[k] * (a[k] + (b[k] - a[k]) * f);
                        }
                    }
                    acc.iter().sum()
                }
            };
            let mut v = [0f64; 2];
            if plain && self.ratio == 1.0 && ph == 0.0 {
                v[0] = self.at(&sample.data[0], ip, ls, le) as f64;
                v[1] = if stereo { self.at(&sample.data[1], ip, ls, le) as f64 } else { v[0] };
            } else {
                v[0] = read(&sample.data[0]) as f64;
                v[1] = if stereo { read(&sample.data[1]) as f64 } else { v[0] };
            }
            for f in &mut self.filter[..filters] {
                v[0] = f.run(0, v[0], kind);
                v[1] = if stereo { f.run(1, v[1], kind) } else { v[0] };
            }
            for c in 0..2 {
                out[c][i] += S::from_f64(v[c] * self.gain[c]);
                self.gain[c] += self.slope[c];
            }
            self.pos += self.ratio;
            if self.looping {
                if self.pos >= le as f64 && !self.pedal && !self.foot && self.t > self.long as f64 - SLACK {
                    // 音符がちょうど終わる: 頭には戻らず、このまま終わりへ（ペダルで続くなら、くり返す）
                    self.looping = false;
                } else if self.pos >= le as f64 {
                    self.over = (self.t - self.long as f64).abs() < SLACK;
                    let len = (le - ls) as f64;
                    self.pos = ls as f64 + (self.pos - le as f64) % len;
                    self.wrapped = true;
                }
            } else if self.pos >= end + (self.table.taps / 2) as f64 {
                self.done = true;
                return;
            }
        }
    }
}

/// サンプラーの音源
pub struct Sampler {
    inst: Arc<Inst>,
    rate: f64,
    voices: Vec<Voice>,
    hands: Hands,
    counts: Vec<u32>,
    /// 最後に押した、音の切り替えの鍵
    switch: Option<u8>,
    /// 押している鍵
    down: [bool; 128],
    rng: u64,
    age: u64,
    /// 音色の番号（鳴らしながら差し替えるもの。ほかは 0）
    tag: u64,
}

impl Sampler {
    pub fn new(inst: Arc<Inst>, rate: f64) -> Sampler {
        let (n, switch, hands) = (inst.zones.len(), inst.first_switch, Hands::of(&inst));
        Sampler { inst, rate, voices: Vec::with_capacity(VOICES), hands, counts: vec![0; n], switch, down: [false; 128], rng: 0x9e37_79b9_7f4a_7c15, age: 0, tag: 0 }
    }

    pub fn tagged(inst: Arc<Inst>, rate: f64, tag: u64) -> Sampler {
        Sampler { tag, ..Sampler::new(inst, rate) }
    }

    pub fn inst(&self) -> &Arc<Inst> {
        &self.inst
    }

    fn random(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    /// `held` は、離したときの音で、押していた長さ（秒）。`long`・`past` は `Kind::On` のもの
    fn start(&mut self, note: u32, key: u8, vel: f32, cents: f32, held: Option<f32>, (long, past): (f32, f32)) {
        let release = held.is_some();
        let inst = self.inst.clone();
        if !release
            && let Some((a, b)) = inst.switches
            && (a..=b).contains(&key)
        {
            self.switch = Some(key);
        }
        let v = (vel * 127.0).round().clamp(1.0, 127.0) as u8;
        let luck = self.random();
        let sounding = self.voices.iter().any(|v| v.held && !v.done);
        for &i in inst.at(key) {
            let z = &inst.zones[i as usize];
            let ok = (z.vels.0..=z.vels.1).contains(&v)
                && match z.trigger {
                    Trigger::Attack => !release,
                    Trigger::Release => release,
                    Trigger::First => !release && !sounding,
                    Trigger::Legato => !release && sounding,
                }
                && z.chance.0 <= luck
                && (luck < z.chance.1 || z.chance.1 >= 1.0)
                && z.switch.is_none_or(|(a, b)| self.switch.is_some_and(|s| (a..=b).contains(&s)))
                && z.down.is_none_or(|k| self.down[k as usize & 127])
                && z.up.is_none_or(|k| !self.down[k as usize & 127])
                && z.cc.iter().all(|(n, lo, hi)| (*lo..=*hi).contains(&((self.hands.cc[*n as usize & 127] * 127.0).round() as u8)))
                && {
                    // この鍵での速さで、波形のどこまで進む長さか
                    let far = long as f64 * 2f64.powf(((key as f64 - z.root as f64) * z.track as f64 + z.tune as f64) / 1200.0);
                    z.long.0 < far as f32 && far as f32 <= z.long.1
                };
            if !ok || z.end <= z.start || z.sample.data.is_empty() {
                continue;
            }
            let c = &mut self.counts[i as usize];
            *c += 1;
            if z.turns > 1 && (*c - 1) % z.turns != z.turn.saturating_sub(1) % z.turns {
                continue;
            }
            // 同じ番号の音を止める（ハイハットなど）
            if z.group != 0 {
                let hit = |o: &Voice| [z.group].iter().chain(&z.also.0).any(|g| o.off_by == *g || o.inst.zones[o.zone].also.1.contains(g));
                for o in self.voices.iter_mut().filter(|o| o.age != self.age + 1 && hit(o)) {
                    match o.inst.zones[o.zone].off_secs {
                        Some(s) => o.amp.choke(s.max(SOFT)),
                        None => o.amp.release(),
                    }
                    o.held = false;
                }
            }
            let looped = matches!(z.looped, LoopMode::Forward | LoopMode::Sustain) && z.loop_end > z.loop_start && z.loop_end <= z.sample.len;
            let fade = |f: Option<[u8; 4]>, x: u8| f.map_or(1.0, |f| cross(f, x as f64));
            // 鳴らすたびに、少しずつ変える
            let [dp, dv, dc] = z.random;
            let mut dice = |w: f32| if w != 0.0 { self.random() * w } else { 0.0 };
            let (pitch, louder, cut) = (dice(dp * 2.0) - dp, dice(dv), dice(dc * 2.0) - dc);
            let own = z.vel_gain.as_ref().map_or(1.0, |g| g[v as usize] as f64) * db(((key as f32 - z.key_gain.1) * z.key_gain.0 + louder - z.fade_held * held.unwrap_or(0.0)) as f64);
            let still = moved(Moved::default(), &z.still, &self.hands, vel, key);
            let (mut amp, mut env) = (z.amp, z.env);
            if let Some(t) = &z.times {
                let m = moved(still, &z.mods, &self.hands, vel, key);
                for (e, (base, add)) in [&mut amp, &mut env].into_iter().zip(t.iter().zip(&m.times)) {
                    let at = |i: usize| secs(base[i] + add[i]);
                    (e.delay, e.attack, e.hold, e.decay, e.release) = (at(0), at(1), at(2), at(3), at(4));
                }
            }
            if z.looped == LoopMode::OneShot {
                amp.release = amp.release.max(0.0);
            }
            let past = if z.plain { past } else { 0.0 };
            if past > 0.0 {
                // 途中から始めるので、頭の「プチッ」を消す
                amp.attack = amp.attack.max(0.003);
            }
            let mut voice = Voice {
                zone: i as usize,
                sample: z.sample.clone(),
                note,
                key,
                vel,
                cents: cents + pitch,
                mix: own * fade(z.vel_fade, v) * fade(z.key_fade, key),
                pos: (z.start as f64 + still.start.floor()).clamp(0.0, z.end as f64),
                ratio: 1.0,
                table: pick(1.0),
                amp: Ramp::new(amp, key as f32, true, z.fall_db),
                env: Ramp::new(env, key as f32, false, 0.0),
                filter: Default::default(),
                cutoff: cut as f64,
                wait: (z.wait as f64 * self.rate).round().clamp(0.0, 1e8) as usize,
                left: STEP,
                t: 0.0,
                long: if z.plain { long } else { f32::INFINITY },
                gain: [0.0; 2],
                slope: [0.0; 2],
                // 離したときの音をくり返すと、止めるきっかけがなくなる
                looping: looped && !release,
                wrapped: false,
                held: !release,
                pedal: false,
                foot: false,
                over: false,
                off_by: if z.off_by != 0 { z.off_by } else { z.group },
                age: self.age + 1,
                done: false,
                still,
                inst: inst.clone(),
            };
            voice.control(&self.hands, self.rate, true);
            if past > 0.0 {
                voice.skip(past as f64, self.rate);
                if voice.done {
                    continue;
                }
            }
            if self.voices.len() >= VOICES {
                // 一番小さい音を消して空ける
                let k = (0..self.voices.len()).min_by(|a, b| {
                    let v = |i: usize| self.voices[i].amp.level * if self.voices[i].held { 10.0 } else { 1.0 };
                    v(*a).total_cmp(&v(*b))
                });
                if let Some(k) = k {
                    self.voices.swap_remove(k);
                }
            }
            self.voices.push(voice);
        }
        self.age += 1;
    }

    fn stop(&mut self, note: u32, key: u8) {
        self.down[key as usize & 127] = false;
        let pedal = self.hands.cc[64] >= 0.5;
        let mut last = None;
        for v in self.voices.iter_mut().filter(|v| v.note == note && v.key == key && v.held && !v.pedal) {
            last = Some((v.vel, v.t as f32, v.cents));
            if pedal {
                v.pedal = true;
            } else {
                let_go(v);
            }
        }
        if let Some((v, t, cents)) = last.filter(|_| !pedal) {
            self.after(note, key, v, t, cents);
        }
    }

    /// 離したときの音（鍵盤の戻る音など）
    fn after(&mut self, note: u32, key: u8, vel: f32, held: f32, cents: f32) {
        if self.inst.zones.iter().any(|z| z.trigger == Trigger::Release) {
            self.start(note, key, vel, cents, Some(held), (f32::INFINITY, 0.0));
        }
    }

    /// ペダルを上げた: 残していた音を離す
    fn lift(&mut self) {
        let mut list: Vec<(u32, u8, f32, f32, f32)> = Vec::new();
        for v in self.voices.iter_mut().filter(|v| v.pedal) {
            if !list.iter().any(|l| (l.0, l.1) == (v.note, v.key)) {
                list.push((v.note, v.key, v.vel, v.t as f32, v.cents));
            }
            let_go(v);
        }
        list.into_iter().for_each(|(n, k, v, t, c)| self.after(n, k, v, t, c));
    }

    fn event(&mut self, k: Kind) {
        match k {
            Kind::On { note, key, vel, cents, long, past } => {
                self.down[key as usize & 127] = true;
                self.start(note, key.min(127), vel.clamp(0.0, 1.0), cents, None, (long, past));
            }
            Kind::Off { note, key } => self.stop(note, key),
            Kind::Cc { cc, value } => {
                let up = cc == 64 && self.hands.cc[64] >= 0.5 && value < 0.5;
                self.hands.cc[cc as usize & 127] = value;
                if up {
                    self.lift();
                }
                if cc == 120 {
                    self.voices.clear();
                }
                if cc == 123 {
                    self.voices.iter_mut().for_each(let_go);
                }
            }
            Kind::Bend(v) => self.hands.bend = v.clamp(-24.0, 24.0),
            Kind::Pressure(v) => self.hands.pressure = v,
            Kind::Rest(id) => self.event(Kind::of(id, Hands::of(&self.inst).cc.get(id as usize).copied().unwrap_or(0.0))),
            Kind::Param { .. } => {}
            Kind::Hush(n) => self.voices.iter_mut().filter(|v| n.map_or(v.note < HAND, |n| v.note == n)).for_each(|v| v.amp.choke(HUSH)),
        }
    }
}

fn let_go(v: &mut Voice) {
    (v.held, v.pedal) = (false, false);
    let z = &v.inst.zones[v.zone];
    if z.looped == LoopMode::OneShot {
        return;
    }
    // 鳴り始める前に離したら、鳴らさない
    if v.wait > 0 {
        (v.done, v.wait) = (true, usize::MAX);
    }
    if z.looped == LoopMode::Sustain {
        v.looping = false;
    }
    v.amp.release();
    v.env.release();
}

impl<S: Float> Instrument<S> for Sampler {
    fn process(&mut self, events: &[Event], mut out: [&mut [S]; 2]) {
        let n = out[0].len();
        let mut at = 0;
        let mut i = 0;
        while at < n || i < events.len() {
            while i < events.len() && events[i].at as usize <= at {
                self.event(events[i].kind);
                i += 1;
            }
            let to = events.get(i).map_or(n, |e| (e.at as usize).min(n));
            if at >= n {
                // ブロックの終わりちょうどのもの
                if i >= events.len() {
                    break;
                }
                self.event(events[i].kind);
                i += 1;
                continue;
            }
            for v in &mut self.voices {
                v.render(&mut out, at, to - at, &self.hands, self.rate);
            }
            self.voices.retain(|v| !v.done);
            at = to;
        }
    }

    fn reset(&mut self) {
        self.voices.clear();
        self.hands = Hands::of(&self.inst);
        self.down = [false; 128];
        self.counts.fill(0);
        self.switch = self.inst.first_switch;
        self.rng = 0x9e37_79b9_7f4a_7c15;
        self.age = 0;
    }

    fn active(&self) -> bool {
        !self.voices.is_empty()
    }

    fn tag(&self) -> u64 {
        self.tag
    }

    fn swap(&mut self, inst: Arc<Inst>, tag: u64) {
        self.counts = vec![0; inst.zones.len()];
        (self.inst, self.tag) = (inst, tag);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::{By, Zone};
    use super::*;

    pub(crate) const RATE: f64 = 48000.0;

    /// 音の高さ（Hz。ゼロを上向きに横切る間隔から）と、大きさ（実効値）
    pub(crate) fn pitch(x: &[f64]) -> (f64, f64) {
        let rms = (x.iter().map(|v| v * v).sum::<f64>() / x.len().max(1) as f64).sqrt();
        let z: Vec<f64> = (1..x.len()).filter(|i| x[i - 1] < 0.0 && x[*i] >= 0.0).map(|i| i as f64 - x[i] / (x[i] - x[i - 1])).collect();
        let hz = if z.len() > 1 { (z.len() - 1) as f64 / (z[z.len() - 1] - z[0]) * RATE } else { 0.0 };
        (hz, rms)
    }

    pub(crate) fn play(s: &mut dyn Instrument<f64>, events: &[(f64, Kind)], secs: f64) -> [Vec<f64>; 2] {
        let n = (secs * RATE) as usize;
        let mut out = [vec![0.0; n], vec![0.0; n]];
        for a in (0..n).step_by(512) {
            let b = (a + 512).min(n);
            let ev: Vec<Event> = events.iter().filter_map(|(t, k)| { let i = (t * RATE) as usize; (a..b).contains(&i).then(|| Event { at: (i - a) as u32, kind: *k }) }).collect();
            let [l, r] = &mut out;
            s.process(&ev, [&mut l[a..b], &mut r[a..b]]);
        }
        out
    }

    pub(crate) fn on(key: u8, vel: f32) -> Kind {
        Kind::press(key as u32, key, vel)
    }
    pub(crate) fn off(key: u8) -> Kind {
        Kind::Off { note: key as u32, key }
    }

    /// 440 Hz のちょうど 100 周期（44.1 kHz ではなく、割り切れる 44 kHz で）
    fn sine() -> Arc<Sample> {
        let d: Vec<f32> = (0..10_000).map(|i| (2.0 * PI * i as f64 / 100.0).sin() as f32 * 0.5).collect();
        Arc::new(Sample::new("sine", 44000.0, vec![d]))
    }

    #[test]
    fn keys_play_in_tune_and_loops_are_seamless() {
        let z = Zone { root: 69.0, looped: LoopMode::Forward, loop_start: 150, loop_end: 250, amp: Env { release: 0.1, ..Default::default() }, ..Zone::new(sine()) };
        let inst = Arc::new(Inst::new("t", vec![z]));
        for key in [33, 57, 69, 76, 93, 105] {
            let mut s = Sampler::new(inst.clone(), RATE);
            let out = play(&mut s, &[(0.0, on(key, 1.0)), (1.0, off(key))], 1.6);
            let (hz, rms) = pitch(&out[0][4800..43200]);
            let want = 440.0 * 2f64.powf((key as f64 - 69.0) / 12.0);
            assert!((1200.0 * (hz / want).log2()).abs() < 0.2, "{key}: {hz} Hz");
            // 真ん中は、左右とも -3 dB
            assert!((rms - 0.25).abs() < 0.004, "{key}: {rms}");
            // きれいな正弦波のまま（となりとの差が、理屈の上の最大を超えない）
            let step = out[0][4800..43200].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
            assert!(step < 0.3536 * 2.0 * PI * want / RATE * 1.02, "{key}: {step}");
            assert!(out[0][(1.25 * RATE) as usize..].iter().all(|v| v.abs() < 1e-3) && !Instrument::<f64>::active(&s), "{key}: 離したら消える");
        }
    }

    #[test]
    fn velocity_pedal_bend_and_groups() {
        let v2 = Mod { from: From::Vel, curve: Curve::Concave, flip: true, both: false, by: By::ONE, to: To::Attenuation, amount: 96.0 };
        let base = Zone { root: 69.0, looped: LoopMode::Forward, loop_start: 100, loop_end: 200, amp: Env { release: 0.05, ..Default::default() }, mods: vec![v2], ..Zone::new(sine()) };
        let inst = Arc::new(Inst::new("t", vec![Zone { group: 1, keys: (60, 70), ..base.clone() }, Zone { keys: (71, 80), ..base }]));
        let run = |ev: &[(f64, Kind)]| play(&mut Sampler::new(inst.clone(), RATE), ev, 1.0)[0].clone();
        // 強さの 2 乗
        let (a, b) = (pitch(&run(&[(0.0, on(69, 1.0))])[9600..]).1, pitch(&run(&[(0.0, on(69, 0.5))])[9600..]).1);
        assert!((a / b - 4.0).abs() < 0.1, "{a} {b}");
        // ペダルを踏んでいる間は残り、上げたら消える
        let p = run(&[(0.0, Kind::Cc { cc: 64, value: 1.0 }), (0.0, on(69, 1.0)), (0.1, off(69)), (0.6, Kind::Cc { cc: 64, value: 0.0 })]);
        assert!(pitch(&p[24000..28000]).1 > 0.2 && pitch(&p[36000..]).1 < 0.001);
        // ベンドは半音 2 つ
        let hz = pitch(&run(&[(0.0, on(69, 1.0)), (0.0, Kind::Bend(1.0))])[9600..]).0;
        assert!((hz - 493.88).abs() < 0.2, "{hz}");
        // 同じ番号の音は、後から鳴った方だけ
        let g = run(&[(0.0, on(69, 1.0)), (0.3, on(62, 1.0))]);
        let hz = pitch(&g[24000..]).0;
        assert!((hz - 293.66).abs() < 0.5, "{hz}");
        // 範囲の外の鍵は鳴らない
        assert!(run(&[(0.0, on(50, 1.0))]).iter().all(|v| *v == 0.0));
    }

    /// 離したあとが 0 秒の音色でも、離した瞬間・止め合う瞬間に、音が 1 度に切れない。大きく曲げた高さと、はじめの値への戻し方も
    #[test]
    fn letting_go_never_clicks() {
        let d: Vec<f32> = (0..48000).map(|i| (2.0 * PI * i as f64 * 200.0 / 48000.0).sin() as f32).collect();
        let mut z = Zone { root: 60.0, group: 1, looped: LoopMode::Forward, loop_start: 2400, loop_end: 45600, ..Zone::new(Arc::new(Sample::new("s", 48000.0, vec![d]))) };
        z.amp.release = 0.0;
        let run = |z: &Zone, ev: &[(f64, Kind)]| play(&mut Sampler::new(Arc::new(Inst::new("t", vec![z.clone()])), RATE), ev, 1.0)[0].clone();
        // 200 Hz の音の、1 サンプルでの動きは、いちばん大きくて 0.0262 x 音量
        let jump = |x: &[f64]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        let base = jump(&run(&z, &[(0.0, on(60, 1.0))])[..20000]);
        for t in [0.30125, 0.3021, 0.3037] {
            let x = run(&z, &[(0.0, on(60, 1.0)), (t, off(60))]);
            assert!(jump(&x[2400..]) < base * 3.0 && x[24000..].iter().all(|v| *v == 0.0), "{t} {} {base}", jump(&x[2400..]));
            // 離したあと、まだ長く残っている音を、同じ組の別の音が止める
            let mut long = z.clone();
            (long.amp.release, long.keys) = (5.0, (60, 60));
            let quiet = Zone { keys: (62, 62), attenuation: 90.0, ..z.clone() };
            let x = play(&mut Sampler::new(Arc::new(Inst::new("t", vec![long, quiet])), RATE), &[(0.0, on(60, 1.0)), (0.1, off(60)), (t, on(62, 1.0))], 1.0)[0].clone();
            assert!(jump(&x[2400..]) < base * 3.0 && x[24000..].iter().all(|v| v.abs() < 1e-4), "{t} {}", jump(&x[2400..]));
        }
        let hz = |ev: &[(f64, Kind)]| pitch(&run(&z, ev)[24000..]).0;
        assert!((hz(&[(0.0, on(60, 1.0)), (0.0, Kind::Bend(6.0))]) - 400.0).abs() < 0.5);
        assert!((hz(&[(0.0, on(60, 1.0)), (0.0, Kind::Bend(6.0)), (0.1, Kind::Rest(Kind::Bend(0.0).control().unwrap()))]) - 200.0).abs() < 0.3);
        let faint = pitch(&run(&z, &[(0.0, Kind::Cc { cc: 11, value: 0.0 }), (0.0, on(60, 1.0)), (0.2, Kind::Rest(11))])[24000..]).1;
        assert!((faint - pitch(&run(&z, &[(0.0, on(60, 1.0))])[24000..]).1).abs() < 1e-6);
    }

    /// 高い音へ動かしても、折り返しの音が出ない
    #[test]
    fn high_notes_do_not_alias() {
        // 12 kHz の音を 1 オクターブ上（24 kHz = 端）より上へ。出てはいけない
        let d: Vec<f32> = (0..48000).map(|i| (2.0 * PI * i as f64 / 4.0).sin() as f32).collect();
        let z = Zone { root: 60.0, ..Zone::new(Arc::new(Sample::new("hi", 48000.0, vec![d]))) };
        let out = play(&mut Sampler::new(Arc::new(Inst::new("t", vec![z])), RATE), &[(0.0, on(76, 1.0))], 0.3);
        let rms = pitch(&out[0][2400..12000]).1;
        assert!(rms < 0.01, "{rms}");
    }
}

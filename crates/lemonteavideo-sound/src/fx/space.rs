//! 響きと、くり返し: ディレイ・リバーブ・コーラス。

use super::filter::Biquad;
use super::{Ctx, Effect, NOTE_LEN, Smooth};
use crate::Float;
use std::f64::consts::PI;

/// 輪の形のバッファー
struct Line {
    d: Vec<f64>,
    at: usize,
}

impl Line {
    fn new(n: usize) -> Line {
        Line { d: vec![0.0; n.max(4)], at: 0 }
    }

    fn push(&mut self, v: f64) {
        self.at = if self.at + 1 >= self.d.len() { 0 } else { self.at + 1 };
        self.d[self.at] = v;
    }

    /// `n` サンプル前（0 は今入れたもの）
    fn back(&self, n: usize) -> f64 {
        let l = self.d.len();
        self.d[(self.at + l - n.min(l - 1)) % l]
    }

    /// 小数の位置（なめらかに）
    fn at(&self, n: f64) -> f64 {
        let i = n.max(0.0).floor();
        let f = n.max(0.0) - i;
        let i = i as usize;
        let (a, b, c, d) = (self.back(i.saturating_sub(1)), self.back(i), self.back(i + 1), self.back(i + 2));
        // 3 次のエルミート
        let (m0, m1) = ((c - a) * 0.5, (d - b) * 0.5);
        let k = b - c;
        b + f * (m0 + f * (-3.0 * k - 2.0 * m0 - m1 + f * (2.0 * k + m0 + m1)))
    }

    fn clear(&mut self) {
        self.d.fill(0.0);
    }
}

/// ディレイ
pub struct Delay {
    rate: f64,
    v: [f64; 7],
    lines: [Line; 2],
    len: Smooth,
    lo: Biquad,
    hi: Biquad,
}

impl Delay {
    pub fn new(rate: f64) -> Delay {
        // 一番長い: 全音符 + 遅いテンポ（10 秒まで）
        let n = (rate * 10.0) as usize;
        Delay { rate, v: [0.0; 7], lines: [Line::new(n), Line::new(n)], len: Smooth::default(), lo: Biquad::default(), hi: Biquad::default() }
    }
}

impl<S: Float> Effect<S> for Delay {
    fn process(&mut self, io: [&mut [S]; 2], ctx: &Ctx) {
        let [note, ms, feedback, _, _, cross, mix] = self.v;
        let secs = match note.round() as usize {
            0 => ms / 1000.0,
            n => NOTE_LEN[n.min(NOTE_LEN.len() - 1)] * 60.0 / ctx.bpm.max(1.0),
        };
        self.len.to = (secs * self.rate).clamp(1.0, self.lines[0].d.len() as f64 - 4.0);
        if self.len.now == 0.0 {
            self.len.jump();
        }
        let (fb, wet) = (feedback / 100.0, mix / 100.0);
        // 元の音は、半分までは下げない
        let dry = (2.0 - 2.0 * wet).min(1.0);
        let wet = (2.0 * wet).min(1.0);
        let [l, r] = io;
        for i in 0..l.len() {
            // 長さを変えたときは、音程を少し変えながら追いかける
            let n = self.len.next(0.0005) - 1.0;
            let (x, y) = (l[i].to_f64(), r[i].to_f64());
            let (a, b) = (self.lines[0].at(n), self.lines[1].at(n));
            let (a, b) = (self.hi.run(0, self.lo.run(0, a)), self.hi.run(1, self.lo.run(1, b)));
            if cross >= 0.5 {
                self.lines[0].push((x + y) * 0.5 + b * fb);
                self.lines[1].push(a * if fb > 0.0 { fb.max(0.2) } else { 0.0 });
            } else {
                self.lines[0].push(x + a * fb);
                self.lines[1].push(y + b * fb);
            }
            l[i] = S::from_f64(x * dry + a * wet);
            r[i] = S::from_f64(y * dry + b * wet);
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
        match i {
            3 => self.lo.high_pass(v, 0.707, self.rate),
            4 => self.hi.low_pass(v.min(self.rate * 0.48), 0.707, self.rate),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(Line::clear);
        self.len.now = 0.0;
        self.lo.reset();
        self.hi.reset();
    }
}

const LINES: usize = 8;
/// 線ごとの長さ（ミリ秒。互いに割り切れない）
const LENGTHS: [f64; LINES] = [29.7, 34.3, 37.9, 41.1, 47.3, 53.9, 59.3, 67.1];
const DIFFUSE: [f64; 4] = [4.77, 3.59, 12.73, 9.31];

/// リバーブ: 音を細かく散らしてから、8 本の線を互いに混ぜながら回す
pub struct Reverb {
    rate: f64,
    v: [f64; 7],
    pre: Line,
    spread: [[Line; 4]; 2],
    lines: [Line; LINES],
    /// 高い音の消え方
    low: [f64; LINES],
    phase: f64,
    cut: Biquad,
    /// 線ごとの戻す量・長さ
    gain: [f64; LINES],
    len: [f64; LINES],
    damp: f64,
}

impl Reverb {
    pub fn new(rate: f64) -> Reverb {
        let line = |ms: f64| Line::new((ms * rate / 1000.0) as usize + 8);
        Reverb {
            rate,
            v: [1.8, 60.0, 15.0, 6000.0, 180.0, 100.0, 25.0],
            pre: line(210.0),
            spread: [DIFFUSE.map(line), DIFFUSE.map(|m| line(m * 1.13))],
            lines: LENGTHS.map(|m| line(m * 2.2)),
            low: [0.0; LINES],
            phase: 0.0,
            cut: Biquad::default(),
            gain: [0.0; LINES],
            len: [1.0; LINES],
            damp: 0.5,
        }
    }

    fn update(&mut self) {
        let size = 0.4 + self.v[1] / 100.0 * 1.6;
        for i in 0..LINES {
            self.len[i] = LENGTHS[i] * size * self.rate / 1000.0;
            // 決めた時間で 60 dB 下がるように
            self.gain[i] = 10f64.powf(-3.0 * self.len[i] / (self.v[0].max(0.05) * self.rate));
        }
        self.damp = (-2.0 * PI * self.v[3].min(self.rate * 0.45) / self.rate).exp();
        self.cut.high_pass(self.v[4], 0.707, self.rate);
    }
}

impl<S: Float> Effect<S> for Reverb {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let wet = self.v[6] / 100.0;
        let dry = (2.0 - 2.0 * wet).min(1.0);
        let wet = (2.0 * wet).min(1.0);
        let width = self.v[5] / 100.0;
        let pre = (self.v[2] * self.rate / 1000.0) as usize;
        let [l, r] = io;
        for i in 0..l.len() {
            let (dl, dr) = (l[i].to_f64(), r[i].to_f64());
            let x = [self.cut.run(0, dl), self.cut.run(1, dr)];
            // 前置きの遅れは、真ん中と左右の差を 1 本ずつ持たず、足した音で
            self.pre.push((x[0] + x[1]) * 0.5);
            let m = self.pre.back(pre);
            let mut side = [m + (x[0] - x[1]) * 0.25, m - (x[0] - x[1]) * 0.25];
            for (c, s) in side.iter_mut().enumerate() {
                for (k, a) in self.spread[c].iter_mut().enumerate() {
                    let n = a.d.len() - 4;
                    let d = a.back(n - 1);
                    let g = if k < 2 { 0.75 } else { 0.625 };
                    let v = *s - g * d;
                    a.push(v);
                    *s = d + g * v;
                }
            }
            self.phase = (self.phase + 0.55 / self.rate).fract();
            let mut o = [0f64; LINES];
            for k in 0..LINES {
                // ゆっくり揺らして、金属のような響きを消す
                let w = (2.0 * PI * (self.phase + k as f64 / LINES as f64)).sin() * 6.0;
                let v = self.lines[k].at(self.len[k] - 1.0 + w + 6.0);
                self.low[k] = v + (self.low[k] - v) * self.damp;
                o[k] = self.low[k] * self.gain[k];
            }
            // 全部を等しく混ぜる（ハウスホルダー）
            let sum = o.iter().sum::<f64>() * 2.0 / LINES as f64;
            for k in 0..LINES {
                self.lines[k].push(o[k] - sum + side[k & 1] * if k & 2 == 0 { 0.5 } else { -0.5 });
            }
            let a = o[0] - o[2] + o[4] - o[6];
            let b = o[1] - o[3] + o[5] - o[7];
            let (mid, dif) = ((a + b) * 0.5, (a - b) * 0.5 * width);
            l[i] = S::from_f64(dl * dry + (mid + dif) * wet);
            r[i] = S::from_f64(dr * dry + (mid - dif) * wet);
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
        self.update();
    }

    fn reset(&mut self) {
        self.pre.clear();
        self.spread.iter_mut().flatten().chain(&mut self.lines).for_each(Line::clear);
        self.low = [0.0; LINES];
        self.phase = 0.0;
        self.cut.reset();
    }
}

/// コーラス（短くして、くせを強くすればフランジャー）
pub struct Chorus {
    rate: f64,
    v: [f64; 5],
    lines: [Line; 2],
    phase: f64,
}

impl Chorus {
    pub fn new(rate: f64) -> Chorus {
        let n = (rate * 0.08) as usize;
        Chorus { rate, v: [0.0; 5], lines: [Line::new(n), Line::new(n)], phase: 0.0 }
    }
}

impl<S: Float> Effect<S> for Chorus {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [hz, depth, ms, feedback, mix] = self.v;
        let (fb, wet) = (feedback / 100.0, mix / 100.0);
        let base = ms * self.rate / 1000.0;
        let deep = base * depth / 100.0 * 0.9;
        for i in 0..io[0].len() {
            self.phase = (self.phase + hz / self.rate).fract();
            for c in 0..2 {
                // 左右と、2 つの声で、揺れをずらす
                let tap = |o: f64| self.lines[c].at(base + (2.0 * PI * (self.phase + o + c as f64 * 0.25)).sin() * deep);
                let v = (tap(0.0) + tap(0.5)) * 0.707;
                let x = io[c][i].to_f64();
                self.lines[c].push(x + v * fb * 0.7);
                io[c][i] = S::from_f64(x * (1.0 - wet * 0.5) + v * wet);
            }
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(Line::clear);
        self.phase = 0.0;
    }
}

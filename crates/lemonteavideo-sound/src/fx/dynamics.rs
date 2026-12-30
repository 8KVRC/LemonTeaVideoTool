//! 音の大きさを見て音量を変えるもの。

use super::filter::Biquad;
use super::{Ctx, Effect, db, mul, pole, to_db};
use crate::Float;

/// コンプレッサー
pub struct Comp {
    rate: f64,
    v: [f64; 8],
    side: Biquad,
    /// 今の下げ幅（dB）
    env: f64,
    k: [f64; 2],
}

impl Comp {
    pub fn new(rate: f64) -> Comp {
        Comp { rate, v: [0.0; 8], side: Biquad::default(), env: 0.0, k: [1.0; 2] }
    }
}

/// 大きさ `x`（dB）のときの下げ幅（dB。0 以下）
pub fn curve(x: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let over = x - threshold;
    let s = 1.0 / ratio.max(1.0) - 1.0;
    if over * 2.0 <= -knee {
        0.0
    } else if over * 2.0 < knee {
        s * (over + knee / 2.0).powi(2) / (2.0 * knee)
    } else {
        s * over
    }
}

impl<S: Float> Effect<S> for Comp {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [t, r, _, _, knee, makeup, cut, mix] = self.v;
        let [l, rr] = io;
        let (up, wet) = (db(makeup), mix / 100.0);
        for i in 0..l.len() {
            let (mut a, mut b) = (l[i].to_f64(), rr[i].to_f64());
            if cut >= 10.0 {
                (a, b) = (self.side.run(0, a), self.side.run(1, b));
            }
            let want = curve(to_db(a.abs().max(b.abs())), t, r, knee);
            // 下げるときは速く、戻すときはゆっくり
            self.env += (want - self.env) * if want < self.env { self.k[0] } else { self.k[1] };
            let g = db(self.env) * up * wet + (1.0 - wet);
            mul(&mut l[i], g);
            mul(&mut rr[i], g);
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
        self.k = [pole(self.v[2], self.rate), pole(self.v[3], self.rate)];
        if i == 6 && v >= 10.0 {
            self.side.high_pass(v, 0.707, self.rate);
        }
    }

    fn reset(&mut self) {
        self.env = 0.0;
        self.side.reset();
    }

    fn reduction(&self) -> Option<f64> {
        Some(self.env)
    }
}

/// サンプルの間の山を見る、4 倍の補間（12 点 x 3）
const TP: usize = 12;

fn peak_table() -> [[f64; TP]; 3] {
    let mut t = [[0.0; TP]; 3];
    for (p, row) in t.iter_mut().enumerate() {
        let f = (p + 1) as f64 / 4.0;
        let mut sum = 0.0;
        for (i, v) in row.iter_mut().enumerate() {
            let x = i as f64 - (TP as f64 / 2.0 - 1.0) - f;
            let w = 0.5 + 0.5 * (std::f64::consts::PI * x / (TP as f64 / 2.0)).cos();
            *v = (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) * w;
            sum += *v;
        }
        row.iter_mut().for_each(|v| *v /= sum);
    }
    t
}

/// リミッター: 先読みして、上限を 1 度も超えない（サンプルの間の山も見る）
pub struct Limiter {
    rate: f64,
    v: [f64; 3],
    look: usize,
    delay: [Vec<f64>; 2],
    /// これからの下げ幅（先読みの長さの中の最小を取るため）
    want: Vec<f64>,
    /// 平均するための、最小の列
    low: Vec<f64>,
    sum: f64,
    at: usize,
    held: f64,
    table: [[f64; TP]; 3],
    now: f64,
}

impl Limiter {
    pub fn new(rate: f64) -> Limiter {
        // 1.5 ミリ秒の先読みと、山を見る分
        let look = (rate * 0.0015).round() as usize;
        let n = look + TP;
        Limiter { rate, v: [0.0; 3], look, delay: [vec![0.0; n * 2], vec![0.0; n * 2]], want: vec![1.0; look], low: vec![1.0; look], sum: look as f64, at: 0, held: 1.0, table: peak_table(), now: 1.0 }
    }
}

impl<S: Float> Effect<S> for Limiter {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let (up, top) = (db(self.v[0]), db(self.v[1]));
        let back = pole(self.v[2], self.rate);
        let n = self.delay[0].len();
        let look = self.look;
        for i in 0..io[0].len() {
            let at = self.at % n;
            let mut peak = 0f64;
            for c in 0..2 {
                self.delay[c][at] = io[c][i].to_f64() * up;
                // `TP / 2` 前の所の、サンプルとその間の山
                let d = &self.delay[c];
                let s = |k: usize| d[(at + n * 2 - (TP - 1) + k) % n];
                peak = peak.max(s(TP / 2 - 1).abs()).max(s(TP / 2).abs());
                for row in &self.table {
                    peak = peak.max((0..TP).map(|k| s(k) * row[k]).sum::<f64>().abs());
                }
            }
            let g = if peak > top { top / peak } else { 1.0 };
            let w = self.at % look;
            self.want[w] = g;
            // 先読みの中で一番低い所へ。戻るときはゆっくり
            let low = self.want.iter().copied().fold(1.0, f64::min);
            self.held = if low < self.held { low } else { self.held + (low - self.held) * back };
            // 平均して、なめらかに下げ始める
            self.sum += self.held - self.low[w];
            self.low[w] = self.held;
            self.now = (self.sum / look as f64).min(1.0);
            let out = (self.at + n * 2 - (look - 1) - TP / 2) % n;
            for c in 0..2 {
                io[c][i] = S::from_f64((self.delay[c][out] * self.now).clamp(-top, top));
            }
            self.at += 1;
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
    }

    fn latency(&self) -> u32 {
        (self.look - 1 + TP / 2) as u32
    }

    fn reset(&mut self) {
        self.delay.iter_mut().for_each(|d| d.fill(0.0));
        self.want.fill(1.0);
        self.low.fill(1.0);
        (self.sum, self.held, self.now, self.at) = (self.look as f64, 1.0, 1.0, 0);
    }

    fn reduction(&self) -> Option<f64> {
        Some(to_db(self.now))
    }
}

/// ノイズゲート
pub struct Gate {
    rate: f64,
    v: [f64; 5],
    level: f64,
    left: f64,
    open: bool,
    gain: f64,
}

impl Gate {
    pub fn new(rate: f64) -> Gate {
        Gate { rate, v: [0.0; 5], level: 0.0, left: 0.0, open: false, gain: 0.0 }
    }
}

impl<S: Float> Effect<S> for Gate {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [t, range, attack, hold, release] = self.v;
        let (up, down, fall) = (pole(attack, self.rate), pole(release, self.rate), pole(10.0, self.rate));
        let (open, close, floor) = (db(t), db(t - 4.0), db(range));
        let [l, r] = io;
        for i in 0..l.len() {
            let x = l[i].to_f64().abs().max(r[i].to_f64().abs());
            self.level = if x > self.level { x } else { self.level + (x - self.level) * fall };
            if self.level >= open {
                (self.open, self.left) = (true, hold * self.rate / 1000.0);
            } else if self.level < close {
                self.left -= 1.0;
                self.open &= self.left > 0.0;
            }
            let to = if self.open { 1.0 } else { floor };
            self.gain += (to - self.gain) * if to > self.gain { up } else { down };
            mul(&mut l[i], self.gain);
            mul(&mut r[i], self.gain);
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
    }

    fn reset(&mut self) {
        (self.level, self.left, self.open, self.gain) = (0.0, 0.0, false, db(self.v[1]));
    }

    fn reduction(&self) -> Option<f64> {
        Some(to_db(self.gain))
    }
}

/// ディエッサー: 刺さる高さの大きさを見て、その高さだけを下げる
pub struct DeEsser {
    rate: f64,
    v: [f64; 3],
    band: Biquad,
    cut: Biquad,
    env: f64,
    count: u32,
}

impl DeEsser {
    pub fn new(rate: f64) -> DeEsser {
        DeEsser { rate, v: [6500.0, -30.0, 9.0], band: Biquad::default(), cut: Biquad::default(), env: 0.0, count: 0 }
    }
}

impl<S: Float> Effect<S> for DeEsser {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [hz, t, most] = self.v;
        let (up, down) = (pole(0.5, self.rate), pole(60.0, self.rate));
        let [l, r] = io;
        for i in 0..l.len() {
            let (x, y) = (l[i].to_f64(), r[i].to_f64());
            let (a, b) = (self.band.run(0, x), self.band.run(1, y));
            let want = -(to_db(a.abs().max(b.abs())) - t).clamp(0.0, most);
            self.env += (want - self.env) * if want < self.env { up } else { down };
            if self.count % 16 == 0 {
                self.cut.shelf(true, hz * 0.8, self.env, self.rate);
            }
            self.count = self.count.wrapping_add(1);
            l[i] = S::from_f64(self.cut.run(0, x));
            r[i] = S::from_f64(self.cut.run(1, y));
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
        self.band.band_pass(self.v[0], 0.9, self.rate);
    }

    fn reset(&mut self) {
        (self.env, self.count) = (0.0, 0);
        self.band.reset();
        self.cut.reset();
    }

    fn reduction(&self) -> Option<f64> {
        Some(self.env)
    }
}

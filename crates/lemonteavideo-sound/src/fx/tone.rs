//! 歪みと、左右の広がり。

use super::filter::Biquad;
use super::{Ctx, Effect, Smooth, db};
use crate::Float;

/// 歪み（4 倍に細かくして掛けて、折り返しの音を減らす）
pub struct Drive {
    rate: f64,
    v: [f64; 5],
    up: [Biquad; 2],
    down: [Biquad; 2],
    tone: Biquad,
    /// 真空管の、直流を取る分
    dc: [[f64; 2]; 2],
}

impl Drive {
    pub fn new(rate: f64) -> Drive {
        let mut f = [Biquad::default(); 2];
        f[0].low_pass(rate * 0.45, 0.541_196, rate * 4.0);
        f[1].low_pass(rate * 0.45, 1.306_563, rate * 4.0);
        Drive { rate, v: [0.0; 5], up: f, down: f, tone: Biquad::default(), dc: [[0.0; 2]; 2] }
    }
}

impl<S: Float> Effect<S> for Drive {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [shape, drive, _, level, mix] = self.v;
        let (g, out, wet) = (db(drive), db(level), mix / 100.0);
        // 小さい音の大きさが変わりすぎないように、強くした分を少し戻す
        let back = 1.0 / g.powf(0.6);
        // 直流を取るフィルター（15 Hz。4 倍に細かくした所で掛ける）
        let hold = (-std::f64::consts::TAU * 15.0 / (self.rate * 4.0)).exp();
        for (c, x) in io.into_iter().enumerate() {
            for v in x.iter_mut() {
                let mut y = 0.0;
                for k in 0..4 {
                    let u = if k == 0 { v.to_f64() * 4.0 } else { 0.0 };
                    let u = self.up[0].run(c, u);
                    let u = self.up[1].run(c, u) * g;
                    let s = match shape.round() as u32 {
                        0 => u.tanh(),
                        1 => {
                            // 上と下で違う形に（偶数次の倍音）
                            let s = (u + 0.25).tanh() - 0.25f64.tanh();
                            let d = &mut self.dc[c];
                            let o = s - d[0] + hold * d[1];
                            *d = [s, o];
                            o
                        }
                        _ => u.clamp(-1.0, 1.0),
                    };
                    let s = self.down[0].run(c, s);
                    y = self.down[1].run(c, s);
                }
                let y = self.tone.run(c, y) * back.max(0.05) * out;
                *v = S::from_f64(y * wet + v.to_f64() * (1.0 - wet));
            }
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize) {
            *x = v;
        }
        if i == 2 {
            self.tone.low_pass(v.min(self.rate * 0.48), 0.707, self.rate);
        }
    }

    fn reset(&mut self) {
        self.up.iter_mut().chain(&mut self.down).for_each(Biquad::reset);
        self.tone.reset();
        self.dc = [[0.0; 2]; 2];
    }
}

/// ステレオの広がり
pub struct Width {
    rate: f64,
    width: Smooth,
    mono: f64,
    /// 差の音の、低い所を切る
    cut: Biquad,
}

impl Width {
    pub fn new(rate: f64) -> Width {
        Width { rate, width: Smooth::default(), mono: 0.0, cut: Biquad::default() }
    }
}

impl<S: Float> Effect<S> for Width {
    fn process(&mut self, io: [&mut [S]; 2], _: &Ctx) {
        let [l, r] = io;
        for i in 0..l.len() {
            let w = self.width.next(0.002);
            let (a, b) = (l[i].to_f64(), r[i].to_f64());
            let (m, mut s) = ((a + b) * 0.5, (a - b) * 0.5);
            if self.mono >= 10.0 {
                s = self.cut.run(0, s);
            }
            (l[i], r[i]) = (S::from_f64(m + s * w), S::from_f64(m - s * w));
        }
    }

    fn set(&mut self, i: u32, v: f64) {
        match i {
            0 => self.width.to = v / 100.0,
            _ => {
                self.mono = v;
                if v >= 10.0 {
                    self.cut.high_pass(v, 0.707, self.rate);
                }
            }
        }
    }

    fn reset(&mut self) {
        self.width.jump();
        self.cut.reset();
    }
}

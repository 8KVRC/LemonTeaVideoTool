//! フィルターとイコライザー。

use super::{Ctx, Effect};
use crate::Float;
use std::f64::consts::PI;

/// 2 次のフィルター（ステレオ）
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [[f64; 2]; 2],
    on: bool,
}

impl Default for Biquad {
    fn default() -> Self {
        Biquad { b: [1.0, 0.0, 0.0], a: [0.0; 2], z: [[0.0; 2]; 2], on: false }
    }
}

impl Biquad {
    fn put(&mut self, b: [f64; 3], a: [f64; 3]) {
        (self.b, self.a, self.on) = (b.map(|v| v / a[0]), [a[1] / a[0], a[2] / a[0]], true);
    }

    pub fn off(&mut self) {
        *self = Biquad::default();
    }

    pub fn reset(&mut self) {
        self.z = [[0.0; 2]; 2];
    }

    /// 角度と、その sin・cos・幅
    fn w(hz: f64, q: f64, rate: f64) -> (f64, f64, f64) {
        let w = 2.0 * PI * (hz / rate).clamp(1e-6, 0.4999);
        (w.cos(), w.sin(), w.sin() / (2.0 * q.max(0.01)))
    }

    pub fn low_pass(&mut self, hz: f64, q: f64, rate: f64) {
        let (c, _, al) = Self::w(hz, q, rate);
        self.put([(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al]);
    }

    pub fn high_pass(&mut self, hz: f64, q: f64, rate: f64) {
        let (c, _, al) = Self::w(hz, q, rate);
        self.put([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al]);
    }

    pub fn band_pass(&mut self, hz: f64, q: f64, rate: f64) {
        let (c, _, al) = Self::w(hz, q, rate);
        self.put([al, 0.0, -al], [1.0 + al, -2.0 * c, 1.0 - al]);
    }

    pub fn peak(&mut self, hz: f64, q: f64, db: f64, rate: f64) {
        let (c, _, al) = Self::w(hz, q, rate);
        let a = 10f64.powf(db / 40.0);
        self.put([1.0 + al * a, -2.0 * c, 1.0 - al * a], [1.0 + al / a, -2.0 * c, 1.0 - al / a]);
    }

    pub fn shelf(&mut self, high: bool, hz: f64, db: f64, rate: f64) {
        let (c, s, _) = Self::w(hz, 1.0, rate);
        let a = 10f64.powf(db / 40.0);
        let t = s * std::f64::consts::FRAC_1_SQRT_2 * 2.0 * a.sqrt();
        let c = if high { -c } else { c };
        let k = if high { -1.0 } else { 1.0 };
        self.put(
            [a * ((a + 1.0) - (a - 1.0) * c + t), k * 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - t)],
            [(a + 1.0) + (a - 1.0) * c + t, -k * 2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - t],
        );
    }

    #[inline]
    pub fn run(&mut self, ch: usize, x: f64) -> f64 {
        let z = &mut self.z[ch];
        let y = self.b[0] * x + z[0];
        z[0] = self.b[1] * x - self.a[0] * y + z[1];
        z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    pub fn process<S: Float>(&mut self, io: &mut [&mut [S]; 2]) {
        if self.on {
            for (c, x) in io.iter_mut().enumerate() {
                x.iter_mut().for_each(|v| *v = S::from_f64(self.run(c, v.to_f64())));
            }
        }
    }

    /// `hz` での音量の変わり方（dB。画面の線を描くとき）
    pub fn response(&self, hz: f64, rate: f64) -> f64 {
        if !self.on {
            return 0.0;
        }
        let w = 2.0 * PI * hz / rate;
        let mag = |c0: f64, c1: f64, c2: f64| ((c0 + c1 * w.cos() + c2 * (2.0 * w).cos()).powi(2) + (c1 * w.sin() + c2 * (2.0 * w).sin()).powi(2)).sqrt();
        20.0 * (mag(self.b[0], self.b[1], self.b[2]) / mag(1.0, self.a[0], self.a[1]).max(1e-12)).max(1e-12).log10()
    }
}

/// イコライザー
pub struct Eq {
    rate: f64,
    v: [f64; 15],
    dirty: bool,
    /// 低い音を切る（2 段）・低域・中域 3 つ・高域・高い音を切る（2 段）
    f: [Biquad; 9],
}

impl Eq {
    pub fn new(rate: f64) -> Eq {
        Eq { rate, v: [0.0; 15], dirty: true, f: [Biquad::default(); 9] }
    }

    fn update(&mut self) {
        self.dirty = false;
        for (i, f) in filters(&self.v, self.rate).into_iter().enumerate() {
            // 中に残った音は、そのまま続ける
            let z = self.f[i].z;
            self.f[i] = f;
            if self.f[i].on {
                self.f[i].z = z;
            }
        }
    }
}

/// 値の並び（`KINDS` の順）から作る、フィルターの列
pub fn filters(v: &[f64], rate: f64) -> [Biquad; 9] {
    let mut f = [Biquad::default(); 9];
    if v[0] >= 10.0 {
        // 4 次のバターワース
        f[0].high_pass(v[0], 0.541_196, rate);
        f[1].high_pass(v[0], 1.306_563, rate);
    }
    if v[2] != 0.0 {
        f[2].shelf(false, v[1], v[2], rate);
    }
    for k in 0..3 {
        if v[4 + k * 3] != 0.0 {
            f[3 + k].peak(v[3 + k * 3], v[5 + k * 3], v[4 + k * 3], rate);
        }
    }
    if v[13] != 0.0 {
        f[6].shelf(true, v[12], v[13], rate);
    }
    if v[14] < 21900.0 && v[14] < rate * 0.49 {
        f[7].low_pass(v[14], 0.541_196, rate);
        f[8].low_pass(v[14], 1.306_563, rate);
    }
    f
}

impl<S: Float> Effect<S> for Eq {
    fn process(&mut self, mut io: [&mut [S]; 2], _: &Ctx) {
        if self.dirty {
            self.update();
        }
        self.f.iter_mut().for_each(|f| f.process(&mut io));
    }

    fn set(&mut self, i: u32, v: f64) {
        if let Some(x) = self.v.get_mut(i as usize).filter(|x| **x != v) {
            *x = v;
            self.dirty = true;
        }
    }

    fn reset(&mut self) {
        self.f.iter_mut().for_each(Biquad::reset);
    }
}

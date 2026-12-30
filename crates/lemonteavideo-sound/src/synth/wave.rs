//! 発振器の波形。高さごとに、出せる倍音だけを入れた表を用意して、折り返しの音を出さない。

use rustfft::{FftPlanner, num_complex::Complex};
use std::sync::LazyLock;

const SIZE: usize = 4096;
/// まとめて読む数
pub const LOT: usize = 16;
/// 倍音の数の上限（48 kHz で 18 Hz まで、上の端まで出せる）
const TOP: f64 = 1300.0;

pub struct Table {
    /// 入っている倍音の数
    partials: usize,
    saw: Vec<f32>,
    triangle: Vec<f32>,
}

static TABLES: LazyLock<Vec<Table>> = LazyLock::new(|| {
    let mut n: Vec<usize> = Vec::new();
    let mut x = 1.0f64;
    while x < TOP {
        if n.last() != Some(&(x as usize)) {
            n.push(x as usize);
        }
        // 3 分の 1 オクターブごと
        x *= 2f64.powf(1.0 / 3.0);
    }
    let fft = FftPlanner::<f64>::new().plan_fft_inverse(SIZE);
    let make = |amp: &dyn Fn(usize) -> f64, n: usize| -> Vec<f32> {
        // sin の和: 負の周波数は共役
        let mut v = vec![Complex::new(0.0, 0.0); SIZE];
        for k in 1..=n {
            let a = amp(k) / 2.0;
            v[k] = Complex::new(0.0, -a);
            v[SIZE - k] = Complex::new(0.0, a);
        }
        fft.process(&mut v);
        let at = |i: i64| v[i.rem_euclid(SIZE as i64) as usize].re as f32;
        (-1..SIZE as i64 + 2).map(at).collect()
    };
    let pi = std::f64::consts::PI;
    n.into_iter()
        .map(|p| Table {
            partials: p,
            saw: make(&|k| -2.0 / (pi * k as f64), p),
            triangle: make(&|k| if k % 2 == 1 { 8.0 / (pi * k as f64).powi(2) * if k % 4 == 1 { 1.0 } else { -1.0 } } else { 0.0 }, p),
        })
        .collect()
});

/// サイン波（倍音がないので、高さによらず 1 つ）
static SINE: LazyLock<Vec<f64>> = LazyLock::new(|| (-1..SIZE as i64 + 2).map(|i| (i as f64 / SIZE as f64 * 2.0 * std::f64::consts::PI).sin()).collect());

/// 高さ（1 サンプルごとの進み。1 で 1 周）に合う表
pub fn pick(step: f64) -> &'static Table {
    let t = &*TABLES;
    let most = (0.5 / step.max(1e-9)) as usize;
    let i = t.partition_point(|x| x.partials <= most);
    &t[i.max(1) - 1]
}

/// 表の、位相 `phase`（1 で 1 周。どんな値でもよい）の所を、まとめて読んで `k` 倍して足す。同じ形の計算をそろえて、まとめて進むように
#[inline(always)]
fn read<T: Copy + Into<f64>>(t: &[T], phase: &[f64; LOT], k: f64, out: &mut [f64; LOT]) {
    let t: &[T; SIZE + 3] = t.try_into().unwrap();
    let (mut at, mut f) = ([0i32; LOT], [0.0; LOT]);
    for j in 0..LOT {
        let x = (phase[j] - phase[j].floor()) * SIZE as f64;
        at[j] = x as i32;
        f[j] = x - at[j] as f64;
    }
    let (mut a, mut b, mut c, mut d) = ([0.0; LOT], [0.0; LOT], [0.0; LOT], [0.0; LOT]);
    for j in 0..LOT {
        // 丸めで、ちょうど 1 周になることがある（0 と同じ所）
        let i = at[j] as usize & (SIZE - 1);
        (a[j], b[j], c[j], d[j]) = (t[i].into(), t[i + 1].into(), t[i + 2].into(), t[i + 3].into());
    }
    for j in 0..LOT {
        let (a, b, c, d, f) = (a[j], b[j], c[j], d[j], f[j]);
        out[j] += k * (b + 0.5 * f * (c - a + f * (2.0 * a - 5.0 * b + 4.0 * c - d + f * (3.0 * (b - c) + d - a))));
    }
}

impl Table {
    /// 波形（0 サイン・1 三角・2 のこぎり・3 四角）を、`LOT` 個の位相で、まとめて。`width` は、四角の片側の幅（0〜1）
    #[inline(always)]
    pub fn fill(&self, wave: u8, phase: &[f64; LOT], width: f64) -> [f64; LOT] {
        let mut o = [0.0; LOT];
        match wave {
            0 => read(&SINE, phase, 1.0, &mut o),
            1 => read(&self.triangle, phase, 1.0, &mut o),
            2 => read(&self.saw, phase, 1.0, &mut o),
            _ => {
                read(&self.saw, &phase.map(|p| p - width), 1.0, &mut o);
                read(&self.saw, phase, -1.0, &mut o);
            }
        }
        o
    }

    #[cfg(test)]
    fn at(&self, wave: u8, phase: f64, width: f64) -> f64 {
        self.fill(wave, &[phase; LOT], width)[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_and_no_aliasing() {
        let t = pick(1.0 / 1200.0);
        assert!((t.at(2, 0.25, 0.5) + 0.5).abs() < 0.01 && (t.at(2, 0.75, 0.5) - 0.5).abs() < 0.01);
        assert!((t.at(1, 0.25, 0.5) - 1.0).abs() < 0.01 && t.at(1, 0.5, 0.5).abs() < 1e-3);
        assert!((t.at(3, 0.25, 0.5) - 1.0).abs() < 0.02 && (t.at(3, 0.75, 0.5) + 1.0).abs() < 0.02, "{}", t.at(3, 0.25, 0.5));
        assert!((t.at(3, 0.05, 0.1) - 1.8).abs() < 0.1 && (t.at(3, 0.6, 0.1) + 0.2).abs() < 0.05);
        // サインは、表でも本物とほとんど同じ。負の位相・1 周を超えた位相も
        for i in -50..150 {
            let p = i as f64 / 37.0;
            assert!((t.at(0, p, 0.5) - (p * 2.0 * std::f64::consts::PI).sin()).abs() < 1e-9, "{p}");
        }
        // 高い音（48 kHz の 5 kHz）: 倍音でない所には、ほとんど何もない
        let step = 5000.0 / 48000.0;
        let t = pick(step);
        assert_eq!(t.partials, 4);
        let x: Vec<f64> = (0..48000).map(|i| t.at(2, step * i as f64, 0.5)).collect();
        let level = |hz: f64| {
            let (mut a, mut b) = (0.0, 0.0);
            for (i, v) in x.iter().enumerate() {
                let p = 2.0 * std::f64::consts::PI * hz * i as f64 / 48000.0;
                a += v * p.cos();
                b += v * p.sin();
            }
            20.0 * ((a * a + b * b).sqrt() / 24000.0).log10()
        };
        assert!(level(5000.0) > -4.0 && level(20000.0) > -17.0);
        // 折り返したら出る所（25 kHz → 23 kHz など）
        assert!([23000.0, 18000.0, 13000.0, 8000.0, 3000.0].iter().all(|f| level(*f) < -80.0), "{:?}", [23000.0, 18000.0, 13000.0].map(level));
    }
}

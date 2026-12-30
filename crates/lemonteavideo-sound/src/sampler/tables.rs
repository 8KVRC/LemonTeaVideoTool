//! 補間の表（窓を掛けた sinc）。

use std::sync::LazyLock;

/// 点の間の分け方
pub const PHASES: usize = 512;
/// 1 回に使う点の数の上限（高い所を落とすほど、長い窓が要る）
pub const MAX_TAPS: usize = 64;

/// 高い所を落とす割合ごとの表（1 = そのまま。速く読むほど、小さいもの）
pub struct Table {
    /// 上の端（もとのサンプリングレートの半分に対する割合）
    pub cut: f64,
    /// 1 回に使う点の数（8 の倍数）
    pub taps: usize,
    rows: Vec<f32>,
}

impl Table {
    /// `c` より上（もとのサンプリングレートの半分に対する割合）を落とす、`taps` 点の表
    pub fn new(cut: f64, c: f64, taps: usize) -> Table {
        let half = taps as f64 / 2.0;
        let rows = (0..=PHASES)
            .flat_map(|p| {
                let f = p as f64 / PHASES as f64;
                let mut r = vec![0f64; taps];
                for (i, v) in r.iter_mut().enumerate() {
                    let x = i as f64 - (half - 1.0) - f;
                    let s = if x.abs() < 1e-12 { c } else { (std::f64::consts::PI * x * c).sin() / (std::f64::consts::PI * x) };
                    // カイザー窓
                    let w = (1.0 - (x / half).powi(2)).max(0.0);
                    *v = s * bessel(8.0 * w.sqrt()) / bessel(8.0);
                }
                let sum: f64 = r.iter().sum();
                r.into_iter().map(move |v| (v / sum) as f32).collect::<Vec<_>>()
            })
            .collect();
        Table { cut, taps, rows }
    }

    /// 分け方 `p` の重み
    pub fn row(&self, p: usize) -> &[f32] {
        &self.rows[p * self.taps..][..self.taps]
    }
}

pub static TABLES: LazyLock<Vec<Table>> = LazyLock::new(|| [1.0, 0.8, 0.64, 0.5, 0.4, 0.32, 0.25, 0.18, 0.125].into_iter().map(make).collect());

fn make(cut: f64) -> Table {
    // 端のすぐ下まで残す
    let c = if cut >= 1.0 { 0.97 } else { cut * 0.95 };
    Table::new(cut, c, ((24.0 / cut / 8.0).ceil() as usize * 8).min(MAX_TAPS))
}

fn bessel(x: f64) -> f64 {
    let (mut s, mut t, mut k) = (1.0, 1.0, 1.0);
    while t > s * 1e-14 {
        t *= (x / (2.0 * k)).powi(2);
        s += t;
        k += 1.0;
    }
    s
}

/// 位置 `at` の値（範囲の外は 0）
pub fn read<T: crate::Float>(x: &[T], at: f64, t: &Table) -> f64 {
    let i = at.floor();
    let f = (at - i) * PHASES as f64;
    let (p, f) = (f as usize, f.fract() as f32);
    let (a, b) = (t.row(p), t.row((p + 1).min(PHASES)));
    let first = i as i64 - (t.taps as i64 / 2 - 1);
    let mut s = 0f64;
    for k in 0..t.taps {
        let n = first + k as i64;
        if n >= 0 && let Some(v) = x.get(n as usize) {
            s += v.to_f64() * (a[k] + (b[k] - a[k]) * f) as f64;
        }
    }
    s
}

/// 1 サンプル進むごとに `ratio` だけ読み進むときの表
pub fn pick(ratio: f64) -> &'static Table {
    let t = &*TABLES;
    t.iter().find(|x| x.cut * ratio <= 1.0).unwrap_or(&t[t.len() - 1])
}

//! 歌の高さを、5 ms ごとに調べる。
//!
//! 1. 少しずつずらした自分自身と比べて、よく合うずれ（= 周期）の候補を、確からしさと一緒にいくつか残す（YIN の仲間）
//! 2. 候補をつないで、急に飛ばない、いちばん確からしい道を選ぶ（Viterbi）。声のない所は、高さなし

use crate::{Float, Result};
use rayon::prelude::*;
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::atomic::{AtomicBool, Ordering};

type C = Complex<f64>;

/// 調べる間隔（秒）
pub const STEP: f64 = 0.005;
/// 調べる高さの範囲（Hz）
const LOW: f64 = 55.0;
const HIGH: f64 = 1500.0;
/// 1 か所に残す候補の数
const KEEP: usize = 6;

/// 5 ms ごとの高さと大きさ
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Curve {
    /// 高さ（MIDI の番号。小数はセント）。声のない所は NaN
    pub pitch: Vec<f32>,
    /// 大きさ（dB）
    pub loud: Vec<f32>,
}

pub fn hz_to_note(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

pub fn note_to_hz(n: f64) -> f64 {
    440.0 * ((n - 69.0) / 12.0).exp2()
}

impl Curve {
    /// 秒の所の高さ（間は、となりと直線で。声がなければ None）
    pub fn at(&self, secs: f64) -> Option<f64> {
        let x = secs / STEP;
        let i = x.floor().max(0.0) as usize;
        let (a, b) = (*self.pitch.get(i)? as f64, self.pitch.get(i + 1).copied().unwrap_or(f32::NAN) as f64);
        match (a.is_nan(), b.is_nan()) {
            (true, true) => None,
            (true, false) => Some(b),
            (false, true) => Some(a),
            _ => Some(a + (b - a) * (x - i as f64).clamp(0.0, 1.0)),
        }
    }

    pub fn len(&self) -> usize {
        self.pitch.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pitch.is_empty()
    }
}

/// 高い所を落として、`k` 分の 1 に間引く
fn thin(x: &[f64], k: usize) -> Vec<f64> {
    if k == 1 {
        return x.to_vec();
    }
    let half = 12 * k as i64;
    let w: Vec<f64> = (-half..=half)
        .map(|i| {
            let t = i as f64 / k as f64;
            let s = if i == 0 { 1.0 } else { (std::f64::consts::PI * t * 0.9).sin() / (std::f64::consts::PI * t * 0.9) };
            s * (0.5 + 0.5 * (std::f64::consts::PI * i as f64 / (half + 1) as f64).cos())
        })
        .collect();
    let sum: f64 = w.iter().sum();
    (0..x.len() / k)
        .into_par_iter()
        .with_min_len(1024)
        .map(|i| {
            let c = (i * k) as i64;
            w.iter().enumerate().map(|(j, w)| x.get((c + j as i64 - half) as usize).map_or(0.0, |v| v * w)).sum::<f64>() / sum
        })
        .collect()
}

/// 候補: (高さ, 確からしさ)
type Pick = (f64, f64);

/// 確からしさの重み: 「どこまで合えば周期とみなすか」の境を、0.01〜1.0 の間で動かしたときの割合（Beta(2, 11) の形）
fn weights() -> [f64; 100] {
    let mut w = std::array::from_fn(|i| {
        let x = (i as f64 + 1.0) / 100.0;
        x * (1.0 - x).powi(10)
    });
    let sum: f64 = w.iter().sum();
    w.iter_mut().for_each(|v| *v /= sum);
    w
}

/// 1 か所を調べる。`x` は `at` を真ん中にした窓
struct Look {
    rate: f64,
    /// 比べる長さと、いちばん長いずれ
    win: usize,
    far: usize,
    n: usize,
    weights: [f64; 100],
}

impl Look {
    fn picks(&self, x: &[f64], center: usize, fft: &dyn Fft<f64>, inv: &dyn Fft<f64>, buf: &mut [Vec<C>; 2], scratch: &mut [C]) -> Vec<Pick> {
        let start = center as i64 - (self.win + self.far / 3) as i64 / 2;
        let get = |i: usize| x.get((start + i as i64) as usize).copied().unwrap_or(0.0);
        let [a, b] = buf;
        for i in 0..self.n {
            a[i] = C::new(if i < self.win { get(i) } else { 0.0 }, 0.0);
            b[i] = C::new(if i < self.win + self.far { get(i) } else { 0.0 }, 0.0);
        }
        // ずれごとの大きさ（窓の中の 2 乗の和）
        let sq: Vec<f64> = b[..self.win + self.far].iter().map(|v| v.re * v.re).collect();
        let first: f64 = sq[..self.win].iter().sum();
        if first < 1e-9 * self.win as f64 {
            return Vec::new();
        }
        fft.process_with_scratch(a, scratch);
        fft.process_with_scratch(b, scratch);
        for (a, b) in a.iter_mut().zip(b.iter()) {
            *a = a.conj() * b;
        }
        inv.process_with_scratch(a, scratch);
        // 違いの大きさを、それより短いずれの平均で割る（1 が「合わない」、0 が「ぴったり」）
        let mut d = vec![1.0; self.far];
        let (mut energy, mut sum) = (first, 0.0);
        for t in 1..self.far {
            energy += sq[self.win + t - 1] - sq[t - 1];
            let v = (first + energy - 2.0 * a[t].re / self.n as f64).max(0.0);
            sum += v;
            d[t] = if sum > 0.0 { v * t as f64 / sum } else { 1.0 };
        }
        let near = (self.rate / HIGH).floor().max(2.0) as usize;
        let mut dips: Vec<(f64, f64)> = Vec::new();
        for t in near..self.far - 1 {
            if d[t] < 0.6 && d[t] <= d[t - 1] && d[t] < d[t + 1] {
                // 3 点を通る放物線の底
                let (l, m, r) = (d[t - 1], d[t], d[t + 1]);
                let q = l - 2.0 * m + r;
                let s = if q > 1e-12 { (0.5 * (l - r) / q).clamp(-0.5, 0.5) } else { 0.0 };
                dips.push((t as f64 + s, (m - 0.25 * (l - r) * s).max(0.0)));
            }
        }
        let mut p = vec![0.0; dips.len()];
        for (i, w) in self.weights.iter().enumerate() {
            // この境を下回る、いちばん短いもの
            if let Some(k) = dips.iter().position(|x| x.1 < (i + 1) as f64 / 100.0) {
                p[k] += w;
            }
        }
        let mut v: Vec<Pick> = dips.iter().zip(p).map(|(x, p)| (hz_to_note(self.rate / x.0), p + 1e-4)).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(KEEP);
        v
    }
}

/// 高さと大きさを調べる（`x` は 1 つのチャンネル）
pub fn track<T: Float>(x: &[T], rate: u32, stop: &AtomicBool) -> Result<Curve> {
    let k = (rate as usize / 20000).max(1);
    let full: Vec<f64> = x.iter().map(|v| v.to_f64()).collect();
    let y = thin(&full, k);
    let r = rate as f64 / k as f64;
    let far = (r / LOW).ceil() as usize + 2;
    let win = (r * 0.025) as usize;
    let look = Look { rate: r, win, far, n: (win + far).next_power_of_two(), weights: weights() };
    let mut planner = FftPlanner::<f64>::new();
    let (fft, inv) = (planner.plan_fft_forward(look.n), planner.plan_fft_inverse(look.n));
    let count = (x.len() as f64 / rate as f64 / STEP).ceil() as usize;
    let picks: Vec<Vec<Pick>> = (0..count)
        .into_par_iter()
        .with_min_len(64)
        .map_init(
            || ([vec![C::default(); look.n], vec![C::default(); look.n]], vec![C::default(); fft.get_inplace_scratch_len().max(inv.get_inplace_scratch_len())]),
            |(buf, scratch), i| if stop.load(Ordering::Relaxed) { Vec::new() } else { look.picks(&y, (i as f64 * STEP * r).round() as usize, &*fft, &*inv, buf, scratch) },
        )
        .collect();
    if stop.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    // 大きさ: 20 ms の窓
    let half = (rate as f64 * 0.01) as usize;
    let loud: Vec<f32> = (0..count)
        .map(|i| {
            let c = (i as f64 * STEP * rate as f64) as usize;
            let s = &full[c.saturating_sub(half).min(full.len())..(c + half).min(full.len())];
            (10.0 * (s.iter().map(|v| v * v).sum::<f64>() / s.len().max(1) as f64 + 1e-12).log10()) as f32
        })
        .collect();
    let top = loud.iter().copied().fold(-120.0, f32::max);
    let quiet = (top - 50.0).max(-70.0);
    Ok(Curve { pitch: path(&picks, &loud, quiet), loud })
}

/// いちばん確からしい道
fn path(picks: &[Vec<Pick>], loud: &[f32], quiet: f32) -> Vec<f32> {
    // 声の有る無しを替える重さ
    const SWITCH: f64 = 6.0;
    let none = |i: usize| {
        let sum: f64 = picks[i].iter().map(|p| p.1).sum();
        if loud[i] < quiet { 0.0 } else { -(1.0 - sum).clamp(0.02, 1.0).ln() }
    };
    let cost = |i: usize, p: &Pick| -p.1.min(1.0).ln() + if loud[i] < quiet { 30.0 } else { 0.0 };
    let jump = |a: f64, b: f64| (((a - b).abs() - 0.25).max(0.0) * 1.6).min(12.0);
    // 状態: 0 = 声なし、1.. = 候補
    let mut best: Vec<f64> = vec![0.0];
    let mut from: Vec<Vec<u8>> = Vec::with_capacity(picks.len());
    let empty = Vec::new();
    for i in 0..picks.len() {
        let old = if i == 0 { &empty } else { &picks[i - 1] };
        let mut now = Vec::with_capacity(picks[i].len() + 1);
        let mut back = Vec::with_capacity(picks[i].len() + 1);
        let least = |f: &dyn Fn(usize) -> f64| (0..best.len()).map(|k| (best[k] + f(k), k)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let (c, k) = least(&|k| if k == 0 { 0.0 } else { SWITCH });
        now.push(c + none(i));
        back.push(k as u8);
        for p in &picks[i] {
            let (c, k) = least(&|k| if k == 0 { SWITCH } else { jump(old[k - 1].0, p.0) });
            now.push(c + cost(i, p));
            back.push(k as u8);
        }
        let low = now.iter().copied().fold(f64::MAX, f64::min);
        now.iter_mut().for_each(|v| *v -= low);
        best = now;
        from.push(back);
    }
    let mut k = (0..best.len()).min_by(|a, b| best[*a].total_cmp(&best[*b])).unwrap_or(0);
    let mut out = vec![f32::NAN; picks.len()];
    for i in (0..picks.len()).rev() {
        if k > 0 {
            out[i] = picks[i][k - 1].0 as f32;
        }
        k = from[i][k] as usize;
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f64::consts::PI;

    pub const GO: AtomicBool = AtomicBool::new(false);

    /// 歌の代わり: 高さ `note(秒)`（None なら子音の雑音）と、大きさ `gain(秒)`。倍音を口の形（3 つの山）で強める
    pub fn sing(rate: u32, secs: f64, note: impl Fn(f64) -> Option<f64>, gain: impl Fn(f64) -> f64) -> Vec<f32> {
        let mut phase = 0.0;
        let (mut seed, mut hiss) = (1u32, 0.0);
        (0..(secs * rate as f64) as usize)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let v = match note(t) {
                    Some(n) => {
                        let f = note_to_hz(n);
                        phase += f / rate as f64;
                        (1..=40).take_while(|h| *h as f64 * f < rate as f64 * 0.45).map(|h| {
                            let hz = h as f64 * f;
                            let form: f64 = [(700.0, 130.0, 1.0), (1200.0, 180.0, 0.6), (2700.0, 300.0, 0.35)].iter().map(|(c, w, g): &(f64, f64, f64)| g / (1.0 + ((hz - c) / w).powi(2))).sum();
                            (2.0 * PI * phase * h as f64).cos() * (0.06 + form) / (h as f64).sqrt()
                        }).sum::<f64>() * 0.12
                    }
                    None => {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        let w = seed as f64 / u32::MAX as f64 - 0.5;
                        let o = w - hiss;
                        hiss = w;
                        o * 0.12
                    }
                };
                (v * gain(t)) as f32
            })
            .collect()
    }

    #[test]
    fn follows_the_pitch_of_a_voice() {
        // 低い声から高い声まで。揺れと、すべり上がりも
        for (rate, base) in [(48000, 45.0), (44100, 57.3), (96000, 69.0), (48000, 81.6)] {
            let note = |t: f64| Some(base + if t < 1.0 { 0.0 } else { 0.6 * (2.0 * PI * 5.5 * t).sin() } + if t > 2.0 { ((t - 2.0) * 8.0).min(4.0) } else { 0.0 });
            let x = sing(rate, 3.0, note, |_| 1.0);
            let c = track(&x, rate, &GO).unwrap();
            assert_eq!(c.len(), 600);
            let mut worst: f64 = 0.0;
            for i in 8..590 {
                let want = note(i as f64 * STEP).unwrap();
                let e = (c.pitch[i] as f64 - want).abs();
                assert!(e < 0.35, "{rate} {base} {i}: {} {want}", c.pitch[i]);
                worst = worst.max(if (10..190).contains(&i) { e } else { 0.0 });
            }
            assert!(worst < 0.03, "{rate} {base}: まっすぐな所のずれ {worst}");
        }
    }

    #[test]
    fn noise_and_silence_have_no_pitch() {
        let note = |t: f64| if (0.5..1.0).contains(&t) || t > 1.3 { Some(64.0) } else { None };
        let x = sing(48000, 1.8, note, |t| if t < 0.3 { 0.0 } else { 1.0 });
        let c = track(&x, 48000, &GO).unwrap();
        let voiced = |a: f64, b: f64| c.pitch[(a / STEP) as usize..(b / STEP) as usize].iter().filter(|p| !p.is_nan()).count() as f64 * STEP / (b - a);
        assert_eq!(voiced(0.0, 0.28), 0.0);
        assert!(voiced(0.32, 0.47) < 0.1, "{}", voiced(0.32, 0.47));
        assert!(voiced(0.53, 0.97) > 0.99 && voiced(1.33, 1.75) > 0.99);
        assert!(voiced(1.03, 1.27) < 0.1);
        assert!((c.at(0.75).unwrap() - 64.0).abs() < 0.02);
        assert!(c.at(0.1).is_none());
    }
}

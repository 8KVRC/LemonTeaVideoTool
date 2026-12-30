//! 長さと高さを別々に変える（曲・打楽器）。テープのように、読む速さだけを変えるものも。
//!
//! 短く切って周波数に分け、山ごとに位相をそろえてつなぎ直す（フェーズボコーダー）。左右の位相の関係は崩さない。
//! 打つ音の前後は、もとの速さのまま写して、アタックをぼかさない。

use crate::{Float, Result};
use crate::sampler::tables::{pick, read};
use rayon::prelude::*;
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

type C = Complex<f64>;

/// 出力の位置（サンプル）→ 入力の位置（サンプル）。必ず前へ進む
pub type Map<'a> = &'a (dyn Fn(f64) -> f64 + Sync);

fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect()
}

/// `x`（1 つか 2 つのチャンネル）の、`at` を真ん中にした `n` サンプル。1 つ目を実部、2 つ目を虚部に
fn frame<T: Float>(x: &[Vec<T>], at: f64, win: &[f64], fft: &dyn Fft<f64>, scratch: &mut [C]) -> Vec<C> {
    let n = win.len();
    let a = at.round() as i64 - n as i64 / 2;
    let get = |c: usize, i: i64| if i >= 0 { x.get(c).and_then(|d| d.get(i as usize)).map_or(0.0, |v| v.to_f64()) } else { 0.0 };
    // 真ん中を頭に回して、位相を真ん中の値で数える
    let mut v: Vec<C> = (0..n).map(|k| { let i = (k + n / 2) % n; C::new(get(0, a + i as i64) * win[i], get(1, a + i as i64) * win[i]) }).collect();
    fft.process_with_scratch(&mut v, scratch);
    v
}

/// まとめて変換したものから、左右に分ける
fn split(v: &[C], k: usize) -> [C; 2] {
    let n = v.len();
    let (a, b) = (v[k], v[(n - k) % n].conj());
    [(a + b) * 0.5, (a - b) * C::new(0.0, -0.5)]
}

fn unit(c: C) -> C {
    let n = c.norm();
    if n > 1e-30 { c / n } else { C::new(1.0, 0.0) }
}

/// `map` のとおりに長さを変える。`n` は、1 度に見る長さ（2 の累乗。長いほど和音に、短いほど打つ音に向く）。
/// `onsets` は、崩したくない打つ音の位置（入力のサンプル）
pub fn warp<T: Float, O: Float>(x: &[Vec<T>], len: usize, map: Map, n: usize, onsets: &[usize], stop: &AtomicBool) -> Result<Vec<Vec<O>>> {
    let ch = x.len().clamp(1, 2);
    let hop = n / 8;
    let win = hann(n);
    let mut planner = FftPlanner::<f64>::new();
    let (fft, inv) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(n));
    let path = Path::new(map, len, onsets, n as f64 * 0.4);
    let frames = len / hop + 9;
    let mut out = vec![vec![0f64; len + 2 * n]; ch];
    let half = n / 2;
    // 前のコマの、できあがり（山の位相を引き継ぐ）
    let mut before: Vec<[C; 2]> = Vec::new();
    // Hann の 2 乗を 8 つ重ねると 3
    let scale = 1.0 / (3.0 * n as f64);
    let mut fresh = true;
    const BATCH: usize = 64;
    for first in (0..frames).step_by(BATCH) {
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        let list: Vec<(f64, bool)> = (first..(first + BATCH).min(frames)).map(|k| path.at((k as f64 - 4.0) * hop as f64, hop as f64)).collect();
        let seen: Vec<(Vec<C>, Vec<C>)> = list
            .par_iter()
            .map_init(|| vec![C::default(); fft.get_inplace_scratch_len()], |s, (at, _)| (frame(x, *at, &win, &*fft, s), frame(x, *at - hop as f64, &win, &*fft, s)))
            .collect();
        let mut made: Vec<Vec<C>> = Vec::with_capacity(list.len());
        for ((now, back), (_, reset)) in seen.into_iter().zip(&list) {
            let cur: Vec<[C; 2]> = (0..=half).map(|k| split(&now, k)).collect();
            let turned: Vec<[C; 2]> = if fresh || *reset {
                fresh = false;
                cur
            } else {
                let e: Vec<f64> = cur.iter().map(|c| c[0].norm_sqr() + c[1].norm_sqr()).collect();
                let peak = |k: usize| (k.saturating_sub(2)..=(k + 2).min(half)).all(|j| e[j] < e[k] || j == k || (e[j] == e[k] && j > k));
                let peaks: Vec<usize> = (0..=half).filter(|k| e[*k] > 0.0 && peak(*k)).collect();
                let mut y = cur;
                let mut a = 0;
                for (i, &p) in peaks.iter().enumerate() {
                    // となりの山との谷まで、同じだけ回す
                    let b = peaks.get(i + 1).map_or(half + 1, |q| (p..=*q).min_by(|a, b| e[*a].total_cmp(&e[*b])).unwrap_or(p).max(p + 1));
                    let old = split(&back, p);
                    let r = unit(before[p][0] * old[0].conj() + before[p][1] * old[1].conj());
                    y[a..b].iter_mut().for_each(|c| *c = [c[0] * r, c[1] * r]);
                    a = b;
                }
                y
            };
            let mut v = vec![C::default(); n];
            for (k, c) in turned.iter().enumerate() {
                let i = C::new(0.0, 1.0);
                v[k] = c[0] + c[1] * i;
                if k > 0 && k < half {
                    v[n - k] = c[0].conj() + c[1].conj() * i;
                }
            }
            made.push(v);
            before = turned;
        }
        made.par_iter_mut().for_each_init(|| vec![C::default(); inv.get_inplace_scratch_len()], |s, v| inv.process_with_scratch(v, s));
        for (j, v) in made.iter().enumerate() {
            // 出力の位置: 真ん中が (first + j - 4) * hop。前に n サンプルの余白
            let a = (first + j) * hop + n - 4 * hop - half;
            for (c, o) in out.iter_mut().enumerate() {
                for i in 0..n {
                    let s = v[(i + half) % n];
                    if let Some(o) = o.get_mut(a + i) {
                        *o += if c == 0 { s.re } else { s.im } * win[i] * scale;
                    }
                }
            }
        }
    }
    Ok(out.into_iter().map(|o| o[n..n + len].iter().map(|v| O::from_f64(*v)).collect()).collect())
}

/// 打つ音の前後を、もとの速さにした道のり
struct Path<'a> {
    map: Map<'a>,
    /// 打つ音ごとの (出力の位置, 入力の位置, 前の幅, 後ろの幅)
    keep: Vec<(f64, f64, f64, f64)>,
}

impl<'a> Path<'a> {
    fn new(map: Map<'a>, len: usize, onsets: &[usize], width: f64) -> Path<'a> {
        let end = map(len as f64);
        let find = |x: f64| {
            let (mut a, mut b) = (0.0, len as f64);
            for _ in 0..60 {
                let m = (a + b) / 2.0;
                if map(m) < x { a = m } else { b = m }
            }
            (a + b) / 2.0
        };
        let at: Vec<(f64, f64)> = onsets.iter().map(|o| *o as f64).filter(|o| (map(0.0)..end).contains(o)).map(|o| (find(o), o)).collect();
        let keep = (0..at.len())
            .map(|i| {
                // 近い 2 つの間では、間の長さの短い方で幅を決める
                let gap = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).min(b.1 - a.1) * 0.45;
                let l = if i > 0 { gap(at[i - 1], at[i]) } else { width };
                let r = if i + 1 < at.len() { gap(at[i], at[i + 1]) } else { width };
                (at[i].0, at[i].1, l.clamp(0.0, width), r.clamp(0.0, width))
            })
            .collect();
        Path { map, keep }
    }

    /// 出力の位置 → 入力の位置と、ここで位相をもとに戻すか（打つ音の区間に入った最初のコマ）
    fn at(&self, t: f64, hop: f64) -> (f64, bool) {
        let i = self.keep.partition_point(|k| k.0 - k.2 <= t);
        let err = |k: &(f64, f64, f64, f64), side: f64| k.1 + side - (self.map)(k.0 + side);
        let left = i.checked_sub(1).map(|i| &self.keep[i]);
        if let Some(k) = left.filter(|k| t <= k.0 + k.3) {
            return (k.1 + t - k.0, t - hop < k.0 - k.2);
        }
        let right = self.keep.get(i);
        // 区間の間: 決められた道のりに、両端のずれを少しずつ混ぜる
        let (a, ea) = left.map_or((0.0, 0.0), |k| (k.0 + k.3, err(k, k.3)));
        let (b, eb) = right.map_or((a + 1e18, ea), |k| (k.0 - k.2, err(k, -k.2)));
        let f = if left.is_none() { 1.0 } else { ((t - a) / (b - a).max(1e-9)).clamp(0.0, 1.0) };
        let e = if left.is_none() && right.is_none() { 0.0 } else if right.is_none() { ea } else { ea + (eb - ea) * f };
        ((self.map)(t) + e, false)
    }
}

/// 読む速さを変える（高さも一緒に変わる）
pub fn tape<T: Float, O: Float>(x: &[Vec<T>], len: usize, map: Map) -> Vec<Vec<O>> {
    x.iter()
        .map(|d| {
            let mut o = vec![O::ZERO; len];
            o.par_chunks_mut(4096).enumerate().for_each(|(k, o)| {
                let a = k * 4096;
                let t = pick((map((a + 4096) as f64) - map(a as f64)).abs() / 4096.0);
                o.iter_mut().enumerate().for_each(|(i, v)| *v = O::from_f64(read(d, map((a + i) as f64), t)));
            });
            o
        })
        .collect()
}

/// 長さを `map` のとおりに、高さを `semis` 半音だけ変える
pub fn stretch<T: Float, O: Float>(x: &[Vec<T>], len: usize, map: Map, semis: f64, n: usize, onsets: &[usize], stop: &AtomicBool) -> Result<Vec<Vec<O>>> {
    let p = 2f64.powf(semis / 12.0);
    if semis == 0.0 {
        return warp(x, len, map, n, onsets, stop);
    }
    // 高さの分だけ余計に伸ばして、速く読む
    let long = (len as f64 * p).ceil() as usize + 64;
    let v: Vec<Vec<f64>> = warp(x, long, &|t| map(t / p), n, onsets, stop)?;
    Ok(tape(&v, len, &|t| t * p))
}

/// 打つ音の始まり（サンプル）。`strength` が大きいほど、はっきりした音だけ（1 が標準）
pub fn onsets<T: Float>(x: &[Vec<T>], rate: u32, strength: f64) -> Vec<usize> {
    let (n, hop) = (1024usize, 256usize);
    let Some(len) = x.first().map(Vec::len).filter(|l| *l > n) else { return Vec::new() };
    let win = hann(n);
    let fft: Arc<dyn Fft<f64>> = FftPlanner::<f64>::new().plan_fft_forward(n);
    let mags: Vec<Vec<f32>> = (0..len / hop)
        .into_par_iter()
        .map_init(|| vec![C::default(); fft.get_inplace_scratch_len()], |s, k| {
            let v = frame(x, (k * hop) as f64, &win, &*fft, s);
            (1..n / 2).map(|k| { let c = split(&v, k); (1.0 + 20.0 * (c[0].norm() + c[1].norm()) / 256.0).ln() as f32 }).collect()
        })
        .collect();
    let flux: Vec<f64> = (0..mags.len()).map(|k| if k < 2 { 0.0 } else { mags[k].iter().zip(&mags[k - 2]).map(|(a, b)| (a - b).max(0.0) as f64).sum::<f64>() / n as f64 * 2.0 }).collect();
    let mut found = Vec::new();
    let mut last = -1e9;
    for k in 2..flux.len() {
        let around = &flux[k.saturating_sub(24)..(k + 24).min(flux.len())];
        let mean = around.iter().sum::<f64>() / around.len() as f64;
        let top = flux[k.saturating_sub(3)..(k + 4).min(flux.len())].iter().fold(0.0, |m: f64, v| m.max(*v));
        if flux[k] >= top && flux[k] > (mean * 1.8 + 0.06) * strength && (k as f64 * hop as f64 - last) > rate as f64 * 0.045 {
            // いちばん急に大きくなる所
            let a = (k * hop).saturating_sub(n);
            let e = |i: usize| -> f64 { x.iter().map(|d| d[i.min(len)..(i + 64).min(len)].iter().map(|v| v.to_f64().powi(2)).sum::<f64>()).sum() };
            let e: Vec<f64> = (0..n * 3 / 2 / 32).map(|i| e(a + i * 32)).collect();
            let rise = |i: usize| (e[i + 2] + 1e-9).ln() - (e[i] + 1e-9).ln() + (e[i + 2] - e[i]) * 0.05;
            let i = (0..e.len() - 2).max_by(|p, q| rise(*p).total_cmp(&rise(*q))).unwrap_or(0);
            let at = a + (i + 2) * 32;
            last = (k * hop) as f64;
            if found.last().is_none_or(|l| at > *l + (rate / 50) as usize) {
                found.push(at);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const RATE: f64 = 48000.0;
    const GO: AtomicBool = AtomicBool::new(false);

    fn level(x: &[f32], hz: f64) -> (f64, f64) {
        let (mut a, mut b) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let p = 2.0 * PI * hz * i as f64 / RATE;
            let w = 1.0 - (2.0 * PI * i as f64 / x.len() as f64).cos();
            a += *v as f64 * p.cos() * w;
            b += *v as f64 * p.sin() * w;
        }
        ((a * a + b * b).sqrt() / x.len() as f64 * 2.0, a.atan2(b))
    }

    #[test]
    fn length_and_pitch_change_on_their_own() {
        // 和音。右は 90 度ずれ
        let tone = |hz: [f64; 3], ph: f64| (0..96000).map(|i| hz.iter().map(|h| (2.0 * PI * h * i as f64 / RATE + ph).sin() * 0.2).sum::<f64>() as f32).collect::<Vec<f32>>();
        let hz = [220.0, 277.18, 1318.5];
        let x = vec![tone(hz, 0.0), tone(hz, PI / 2.0)];
        for (ratio, semis) in [(1.5, 0.0), (0.7, 0.0), (1.0, 7.0), (1.3, -5.0)] {
            let len = (96000.0 * ratio) as usize;
            let y: Vec<Vec<f32>> = stretch(&x, len, &|t| t / ratio, semis, 4096, &[], &GO).unwrap();
            assert_eq!(y[0].len(), len);
            let mid = |c: usize| &y[c][len / 4..len * 3 / 4];
            for h in hz {
                let h = h * 2f64.powf(semis / 12.0);
                let ((a, p), (b, q)) = (level(mid(0), h), level(mid(1), h));
                assert!((a - 0.2).abs() < 0.03 && (b - 0.2).abs() < 0.03, "{ratio} {semis} {h}: {a:.3} {b:.3}");
                let d = (q - p - PI / 2.0 + 3.0 * PI).rem_euclid(2.0 * PI) - PI;
                assert!(d.abs() < 0.2, "左右のずれ {ratio} {semis} {h}: {d:.2}");
            }
        }
    }

    #[test]
    fn hits_stay_sharp() {
        // 0.25 秒ごとの打つ音（急に始まって消える）
        let mut x = vec![0f32; 96000];
        let hits: Vec<usize> = (0..7).map(|k| 6000 + k * 12000).collect();
        let mut s = 1u32;
        for h in &hits {
            for i in 0..4000 {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                x[h + i] += (s as f32 / u32::MAX as f32 - 0.5) * (-(i as f32) / 700.0).exp();
            }
        }
        let x = vec![x];
        let on = onsets(&x, 48000, 1.0);
        assert_eq!(on.len(), hits.len(), "{on:?}");
        assert!(on.iter().zip(&hits).all(|(a, b)| a.abs_diff(*b) < 100), "{on:?}");
        let ratio = 1.4;
        let len = (96000.0 * ratio) as usize;
        let y: Vec<Vec<f32>> = warp(&x, len, &|t| t / ratio, 1024, &on, &GO).unwrap();
        for h in &hits {
            let at = (*h as f64 * ratio) as usize;
            let e = |a: usize, b: usize| (y[0][a..b].iter().map(|v| (v * v) as f64).sum::<f64>() / (b - a) as f64).sqrt();
            // 始まる前は静かで、始まりから大きい
            assert!(e(at - 700, at - 150) < 0.1 * e(at, at + 300), "{h}: {} {}", e(at - 700, at - 150), e(at, at + 300));
        }
        // テープ: 高さも変わる
        let tone: Vec<f32> = (0..48000).map(|i| (2.0 * PI * 1000.0 * i as f64 / RATE).sin() as f32 * 0.5).collect();
        let y: Vec<Vec<f32>> = tape(&[tone], 24000, &|t| t * 2.0);
        assert!((level(&y[0][4000..20000], 2000.0).0 - 0.5).abs() < 0.01);
    }
}

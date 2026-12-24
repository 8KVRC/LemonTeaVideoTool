//! 映像の変化量（フレーム間の明るさの差）と、それを使ったアングルどうしの 1 フレーム単位の位置合わせ。
//!
//! 音声での同期はおおむね合うが、最後は映像で合わせたい（説明パネルの ON / OFF のような、
//! 全カメラに同時に映る 1 フレームの切り替わり）。フレームごとの変化量を並べると切り替わりが
//! 鋭い山になるので、山の位置が重なるずらし量を探す。

use crate::Result;
use crate::video::VideoDecoder;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// 縮小して比べる大きさ（細部やノイズより、画面の大きな変化を見る）
const W: u32 = 64;
const H: u32 = 36;

/// 映像の変化量: (素材内の時刻, 前のフレームとの明るさの差の平均 0〜1)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub samples: Vec<(f64, f32)>,
}

impl Changes {
    /// 時刻 `t` を含むフレームの変化量（範囲外は 0）
    pub fn at(&self, t: f64) -> f32 {
        let i = self.samples.partition_point(|s| s.0 <= t);
        if i == 0 || i > self.samples.len() {
            return 0.0;
        }
        // 最後のフレームより 0.1 秒以上後は範囲外
        let (st, v) = self.samples[i - 1];
        if i == self.samples.len() && t - st > 0.1 { 0.0 } else { v }
    }

    /// [t0, t1) の最大の変化量
    pub fn max_in(&self, t0: f64, t1: f64) -> f32 {
        let a = self.samples.partition_point(|s| s.0 < t0).saturating_sub(1);
        let b = self.samples.partition_point(|s| s.0 < t1);
        self.samples[a.min(b)..b].iter().filter(|s| s.0 + 0.05 > t0).map(|s| s.1).fold(0.0, f32::max)
    }
}

/// 素材の [from, to) 秒の映像の変化量を求める
pub fn frame_changes(path: &Path, from: f64, to: f64, cancel: &AtomicBool) -> Result<Changes> {
    // 裏の解析: 前面の計算（合成・プレビューのデコード）と別のコアに載せる（載せ分けをするときだけ。`cpu`）
    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
    let mut dec = VideoDecoder::open(path, W, H)?;
    dec.seek(from.max(0.0))?;
    let mut prev: Option<Vec<f32>> = None;
    let mut samples = Vec::new();
    while let Some(f) = dec.next_frame()? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if f.pts_secs >= to {
            break;
        }
        // 明るさ（RGBA → Y の近似）
        let g: Vec<f32> = f.data.chunks_exact(4).map(|p| (p[0] as f32 * 0.2126 + p[1] as f32 * 0.7152 + p[2] as f32 * 0.0722) / 255.0).collect();
        let d = match &prev {
            Some(p) if p.len() == g.len() => p.iter().zip(&g).map(|(a, b)| (a - b).abs()).sum::<f32>() / g.len() as f32,
            _ => 0.0,
        };
        samples.push((f.pts_secs, d));
        prev = Some(g);
    }
    Ok(Changes { samples })
}

/// 位置合わせの結果
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    /// 対象のアングルを何秒早めればよいか（同期位置から引く量）
    pub shift: f64,
    /// 一致度（0〜1。山がはっきり重なるほど高い）
    pub score: f64,
}

/// 基準 `reference` と対象 `target`（どちらもネスト内の時刻 → 変化量）を、[t0, t1) の範囲で比べ、
/// 対象を `-max_shift`〜`+max_shift` 秒ずらしたときに最もよく重なるずらし量を返す。
/// 刻みは `step` 秒（フレームより細かくしておき、結果は呼び出し側でフレームにそろえる）。
pub fn best_shift(reference: impl Fn(f64) -> f32, target: impl Fn(f64) -> f32, t0: f64, t1: f64, max_shift: f64, step: f64) -> Option<Match> {
    let n = ((t1 - t0) / step).floor() as usize;
    let m = (max_shift / step).round() as i64;
    if n < 10 || m < 1 {
        return None;
    }
    // 山を強調する（小さな揺れより切り替わりを重く）
    let prep = |v: Vec<f32>| -> Vec<f32> {
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let mut v: Vec<f32> = v.into_iter().map(|x| (x - mean).max(0.0).powi(2)).collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in &mut v {
                *x /= norm;
            }
        }
        v
    };
    let r = prep((0..n).map(|k| reference(t0 + k as f64 * step)).collect());
    // 対象はずらす分だけ広く取る
    let tl: Vec<f32> = (0..n + 2 * m as usize).map(|k| target(t0 + (k as i64 - m) as f64 * step)).collect();
    if r.iter().all(|x| *x == 0.0) {
        return None;
    }
    let mut best = (f32::MIN, 0i64);
    let mut scores = Vec::with_capacity(2 * m as usize + 1);
    for lag in -m..=m {
        let s = &tl[(lag + m) as usize..(lag + m) as usize + n];
        let mean = s.iter().sum::<f32>() / n as f32;
        let mut dot = 0.0f32;
        let mut ss = 0.0f32;
        for (a, b) in r.iter().zip(s) {
            let b = (b - mean).max(0.0).powi(2);
            dot += a * b;
            ss += b * b;
        }
        let c = if ss > 0.0 { dot / ss.sqrt() } else { 0.0 };
        scores.push(c);
        if c > best.0 {
            best = (c, lag);
        }
    }
    // 同じ高さの山が続く（フレームの長さぶん）ときはその中央
    let top = best.0;
    let lags: Vec<i64> = (-m..=m).filter(|l| scores[(l + m) as usize] >= top - 1e-6).collect();
    let lag = lags.iter().sum::<i64>() as f64 / lags.len() as f64;
    Some(Match { shift: lag * step, score: top.max(0.0) as f64 })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 60fps のフレームの並び。`events` の時刻のフレームで大きく変わる
    fn changes(events: &[f64], offset: f64) -> Changes {
        let mut s = Vec::new();
        for k in 0..600 {
            let t = k as f64 / 60.0;
            let ev = events.iter().any(|e| (e - offset - t).abs() < 0.5 / 60.0);
            s.push((t, if ev { 0.5 } else { 0.01 + (k % 7) as f32 * 0.001 }));
        }
        Changes { samples: s }
    }

    #[test]
    fn finds_frame_shift() {
        let events = [2.0, 3.5, 7.25];
        let r = changes(&events, 0.0);
        // 対象は 5 フレーム遅れて映っている
        let t = changes(&events, -5.0 / 60.0);
        let m = best_shift(|x| r.at(x), |x| t.at(x), 0.5, 9.0, 0.5, 0.001).unwrap();
        assert!((m.shift - 5.0 / 60.0).abs() < 0.5 / 60.0, "{m:?}");
        assert!(m.score > 0.8, "{m:?}");
        // 変化のない区間では見つからない（一致度が低い）か None
        let flat = Changes { samples: (0..600).map(|k| (k as f64 / 60.0, 0.01)).collect() };
        assert!(best_shift(|x| flat.at(x), |x| t.at(x), 0.5, 9.0, 0.5, 0.001).is_none_or(|m| m.score < 0.5));
    }
}

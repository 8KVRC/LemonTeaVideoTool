//! 音声波形によるマルチカメラ自動同期。
//!
//! 長時間（数時間）・多数カメラでもメモリを食わないよう 2 段階で推定する。
//! 1. 粗推定: 全体の音量エンベロープ（既定 200Hz）同士の相互相関 → 数 ms 精度
//! 2. 精密化: 粗推定位置の周辺だけ短い区間（数十秒）の波形を相互相関 → サンプル精度
//!
//! オフセットの定義: `offset` = 基準(A)の時間軸で、対象(B)の 0 秒が置かれる時刻（秒）。
//! B が A より 1.2 秒遅れて録画開始したなら +1.2。

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod timestamp;

use rustfft::{FftPlanner, num_complex::Complex32};

/// 任意のサンプルレートの音声を逐次受け取り、RMS エンベロープを作る。
pub struct EnvelopeBuilder {
    hop: f64,
    acc: f64,
    count: f64,
    next_boundary: f64,
    pos: f64,
    out: Vec<f32>,
}

impl EnvelopeBuilder {
    pub fn new(input_rate: u32, env_rate: u32) -> Self {
        let hop = input_rate as f64 / env_rate as f64;
        EnvelopeBuilder { hop, acc: 0.0, count: 0.0, next_boundary: hop, pos: 0.0, out: Vec::new() }
    }

    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            self.acc += (s as f64) * (s as f64);
            self.count += 1.0;
            self.pos += 1.0;
            if self.pos >= self.next_boundary {
                self.out.push((self.acc / self.count.max(1.0)).sqrt() as f32);
                self.acc = 0.0;
                self.count = 0.0;
                self.next_boundary += self.hop;
            }
        }
    }

    pub fn finish(self) -> Vec<f32> {
        self.out
    }
}

/// エンベロープを相関向けに整形する: 対数圧縮 → 立ち上がり強調（差分の正部分と元の値の合成）→ 平均除去
fn condition_envelope(env: &[f32]) -> Vec<f32> {
    let logs: Vec<f32> = env.iter().map(|&v| (1.0 + 1000.0 * v).ln()).collect();
    let mut out: Vec<f32> = logs
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let d = if i > 0 { (v - logs[i - 1]).max(0.0) } else { 0.0 };
            v + 4.0 * d
        })
        .collect();
    let mean = out.iter().sum::<f32>() / out.len().max(1) as f32;
    out.iter_mut().for_each(|v| *v -= mean);
    out
}

/// FFT による相互相関。`r[L] = Σ a[n+L]·b[n]` を返す。
/// 戻り値の添字 i は lag = i - (b.len() - 1)（範囲: -(len_b-1) ..= len_a-1）。
pub fn xcorr(a: &[f32], b: &[f32]) -> Vec<f32> {
    if a.is_empty() || b.is_empty() {
        return vec![];
    }
    let need = a.len() + b.len() - 1;
    let n = need.next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut fa: Vec<Complex32> = (0..n).map(|i| Complex32::new(*a.get(i).unwrap_or(&0.0), 0.0)).collect();
    let mut fb: Vec<Complex32> = (0..n).map(|i| Complex32::new(*b.get(i).unwrap_or(&0.0), 0.0)).collect();
    fwd.process(&mut fa);
    fwd.process(&mut fb);
    for (x, y) in fa.iter_mut().zip(&fb) {
        *x *= y.conj();
    }
    inv.process(&mut fa);
    let scale = 1.0 / n as f32;
    // fa[k] = r[k] (k>=0), fa[n-k] = r[-k]
    let lb = b.len() as isize;
    (-(lb - 1)..a.len() as isize)
        .map(|lag| {
            let idx = if lag >= 0 { lag as usize } else { (n as isize + lag) as usize };
            fa[idx].re * scale
        })
        .collect()
}

/// 放物線補間でピークのサブサンプル位置を求める
fn parabolic(y_m1: f32, y0: f32, y_p1: f32) -> f64 {
    let denom = (y_m1 - 2.0 * y0 + y_p1) as f64;
    if denom.abs() < 1e-12 {
        0.0
    } else {
        (0.5 * (y_m1 - y_p1) as f64 / denom).clamp(-0.5, 0.5)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoarseResult {
    pub offset_secs: f64,
    /// 0〜1。推定位置で重ねたときのエンベロープの相関係数。0.5 未満は要確認。
    pub confidence: f32,
}

/// `a[n+lag]` と `b[n]` の重なり区間の相関係数
fn pearson_at_lag(a: &[f32], b: &[f32], lag: isize) -> f32 {
    let start_b = (-lag).max(0) as usize;
    let end_b = (b.len() as isize).min(a.len() as isize - lag).max(0) as usize;
    if end_b <= start_b + 1 {
        return 0.0;
    }
    let xs = &b[start_b..end_b];
    let ys = &a[(start_b as isize + lag) as usize..(end_b as isize + lag) as usize];
    let n = xs.len() as f64;
    let mx = xs.iter().map(|&v| v as f64).sum::<f64>() / n;
    let my = ys.iter().map(|&v| v as f64).sum::<f64>() / n;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for (&x, &y) in xs.iter().zip(ys) {
        let (dx, dy) = (x as f64 - mx, y as f64 - my);
        sxy += dx * dy;
        sxx += dx * dx;
        syy += dy * dy;
    }
    if sxx <= 0.0 || syy <= 0.0 { 0.0 } else { (sxy / (sxx * syy).sqrt()) as f32 }
}

/// エンベロープ同士の粗推定。`min_overlap_secs` 未満の重なりしか生まないラグは無視する。
pub fn coarse_offset(env_a: &[f32], env_b: &[f32], env_rate: u32, min_overlap_secs: f64) -> Option<CoarseResult> {
    let a = condition_envelope(env_a);
    let b = condition_envelope(env_b);
    let r = xcorr(&a, &b);
    if r.is_empty() {
        return None;
    }
    let lb = b.len() as isize;
    let min_ov = (min_overlap_secs * env_rate as f64) as isize;
    // 重なり長で正規化（端のラグが不利にならないように）
    let norm: Vec<f32> = r
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let lag = i as isize - (lb - 1);
            let ov = (a.len() as isize).min(lag + lb) - lag.max(0);
            if ov < min_ov.max(1) { f32::NEG_INFINITY } else { v / (ov as f32).sqrt() }
        })
        .collect();
    let (best_i, &best) = norm.iter().enumerate().max_by(|x, y| x.1.total_cmp(y.1))?;
    if !best.is_finite() {
        return None;
    }
    let confidence = pearson_at_lag(&a, &b, best_i as isize - (lb - 1)).max(0.0);
    let frac = if best_i > 0 && best_i + 1 < norm.len() && norm[best_i - 1].is_finite() && norm[best_i + 1].is_finite() {
        parabolic(norm[best_i - 1], best, norm[best_i + 1])
    } else {
        0.0
    };
    let lag = best_i as f64 - (lb - 1) as f64 + frac;
    Some(CoarseResult { offset_secs: lag / env_rate as f64, confidence })
}

/// 精密化。
/// - `a_win`: A の区間（A の時間軸で `a_start_secs` から始まる）
/// - `b_win`: B の区間（B の時間軸で `b_start_secs` から始まる）
/// - `coarse`: 粗推定オフセット。`search_secs` の範囲内だけ探索する。
///
/// 戻り値は精密なオフセット（秒）。区間が重ならない場合などは None。
pub fn refine_offset(
    a_win: &[f32],
    a_start_secs: f64,
    b_win: &[f32],
    b_start_secs: f64,
    sr: u32,
    coarse: f64,
    search_secs: f64,
) -> Option<f64> {
    let r = xcorr(a_win, b_win);
    if r.is_empty() {
        return None;
    }
    let lb = b_win.len() as isize;
    let srf = sr as f64;
    // offset = a_start + lag/sr - b_start  →  lag = (offset - a_start + b_start) * sr
    let center = ((coarse - a_start_secs + b_start_secs) * srf).round() as isize;
    let span = (search_secs * srf).ceil() as isize;
    let mut best: Option<(usize, f32)> = None;
    for lag in center - span..=center + span {
        let i = lag + lb - 1;
        if i < 0 || i as usize >= r.len() {
            continue;
        }
        let v = r[i as usize];
        if best.map(|(_, bv)| v > bv).unwrap_or(true) {
            best = Some((i as usize, v));
        }
    }
    let (bi, bv) = best?;
    let frac = if bi > 0 && bi + 1 < r.len() { parabolic(r[bi - 1], bv, r[bi + 1]) } else { 0.0 };
    let lag = bi as f64 - (lb - 1) as f64 + frac;
    Some(a_start_secs + lag / srf - b_start_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 決定的な疑似乱数ノイズ（振幅がゆっくり変化する）
    fn signal(len: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let w = ((s >> 33) as f32 / (1u64 << 31) as f32) - 0.5;
            let env = 0.2 + 0.8 * ((i as f32 * 0.00031).sin() * (i as f32 * 0.000057).sin()).abs();
            out.push(w * env);
        }
        out
    }

    #[test]
    fn xcorr_lag_convention() {
        let a = vec![0.0, 0.0, 1.0, 0.0];
        let b = vec![1.0, 0.0];
        let r = xcorr(&a, &b);
        let (i, _) = r.iter().enumerate().max_by(|x, y| x.1.total_cmp(y.1)).unwrap();
        assert_eq!(i as isize - (b.len() as isize - 1), 2);
    }

    #[test]
    fn two_stage_recovers_offset() {
        let sr = 8000u32;
        let master = signal(sr as usize * 60, 1);
        let noise = signal(sr as usize * 60, 99);
        // B は master の 3.217 秒目から録画開始、40 秒間。独立ノイズを少し加える
        let off_samples = (3.217 * sr as f64) as usize;
        let b: Vec<f32> = master[off_samples..off_samples + sr as usize * 40]
            .iter()
            .zip(&noise)
            .map(|(x, n)| x + 0.2 * n)
            .collect();
        let env_rate = 200;
        let mut ea = EnvelopeBuilder::new(sr, env_rate);
        ea.push(&master);
        let mut eb = EnvelopeBuilder::new(sr, env_rate);
        eb.push(&b);
        let c = coarse_offset(&ea.finish(), &eb.finish(), env_rate, 5.0).unwrap();
        assert!((c.offset_secs - 3.217).abs() < 0.02, "coarse {c:?}");
        assert!(c.confidence > 0.5, "{c:?}");
        // 無関係な信号同士は信頼度が低い
        let mut eu = EnvelopeBuilder::new(sr, env_rate);
        eu.push(&signal(sr as usize * 40, 12345)[..]);
        let mut ea2 = EnvelopeBuilder::new(sr, env_rate);
        ea2.push(&master);
        let u = coarse_offset(&ea2.finish(), &eu.finish(), env_rate, 5.0).unwrap();
        assert!(u.confidence < c.confidence, "unrelated {u:?} vs {c:?}");

        // 精密化: B の 10〜20 秒、A はそれに対応する範囲 ±0.1 秒
        let b_win = &b[sr as usize * 10..sr as usize * 20];
        let a_start = 10.0 + c.offset_secs - 0.1;
        let a0 = (a_start * sr as f64) as usize;
        let a_win = &master[a0..a0 + sr as usize * 10 + 1600];
        let f = refine_offset(a_win, a0 as f64 / sr as f64, b_win, 10.0, sr, c.offset_secs, 0.05).unwrap();
        assert!((f - off_samples as f64 / sr as f64).abs() < 0.5 / sr as f64, "fine {f}");
    }

    #[test]
    fn negative_offset() {
        // B が A より先に録画開始している（offset が負）
        let sr = 4000u32;
        let master = signal(sr as usize * 50, 5);
        let a = &master[sr as usize * 7..];
        let b = &master[..sr as usize * 30];
        let env_rate = 200;
        let mut ea = EnvelopeBuilder::new(sr, env_rate);
        ea.push(a);
        let mut eb = EnvelopeBuilder::new(sr, env_rate);
        eb.push(b);
        let c = coarse_offset(&ea.finish(), &eb.finish(), env_rate, 5.0).unwrap();
        assert!((c.offset_secs + 7.0).abs() < 0.02, "{c:?}");
    }
}

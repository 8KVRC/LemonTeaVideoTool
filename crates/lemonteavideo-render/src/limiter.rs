//! ピークを超えないようにするリミッター（インターリーブ。1〜8ch。既定はステレオ）。
//!
//! 書き出しは先読みあり（`LOOKAHEAD`。音が `lookahead` サンプル遅れて出るので、呼ぶ側で詰める）、
//! プレビューは先読みなし（遅れない。音の立ち上がりでは瞬時に下げる）。
//!
//! 先読みの区間で必要な下げ幅の最小値を取り、それを先読みの長さで平均してから、戻りをゆっくりにする。
//! 平均する値はどれもその位置の必要な下げ幅以下なので、出力がピークを超えることはない。
//! 下げ幅は全チャンネルで共通（一番大きいチャンネルに合わせる。チャンネルごとに下げると定位が崩れる）。
//!
//! 抑えるのはトゥルーピーク（dBTP）: サンプルの値だけでなく、サンプルの間の山を 4 倍のオーバーサンプリング（BS.1770 と同じ考え。
//! 窓を掛けた sinc の 12 タップ × 3 位相）で見積もって下げる。メーター（`loudness::TruePeakMeter`）と同じ基準にするため。
//! 見積もりに後ろの `TP_HALF` サンプルが要るので、その分だけ中で遅らせる（出す長さ・位置は前と同じ。呼ぶ側は何もしなくてよい。
//! プレビュー（先読みなし）では `TP_HALF` サンプル = 48kHz で 0.125ms 遅れ、シークの直後のその分は無音）。

use lemonteavideo_media::sample::Sample;
use std::collections::VecDeque;

/// 書き出しで使う先読み（サンプル数。48kHz で 5ms）
pub const LOOKAHEAD: usize = 240;

/// 扱えるチャンネル数の上限
pub const MAX_CHANNELS: usize = 8;

/// サンプルの間の山の見積もりに使う、片側のサンプル数（区間 (m, m+1) の見積もりに m-5〜m+6 を使う）。
/// その場で処理する（`process_in_place`・`process_mono_in_place`）ときは、出る音がこのサンプル数だけ遅れる
pub const TP_HALF: usize = 6;
const TP_TAPS: usize = 2 * TP_HALF;
/// 4 倍のオーバーサンプリングの間の 3 点（1/4・2/4・3/4）
const TP_PHASES: usize = 3;

/// 補間のフィルタ（位相ごとに、m-5〜m+6 のサンプルに掛ける係数。窓はハン窓を広げたもの、係数の和は 1）
fn tp_filter() -> &'static [[f64; TP_TAPS]; TP_PHASES] {
    static F: std::sync::OnceLock<[[f64; TP_TAPS]; TP_PHASES]> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let mut f = [[0.0; TP_TAPS]; TP_PHASES];
        for (p, row) in f.iter_mut().enumerate() {
            let frac = (p + 1) as f64 / 4.0;
            for (j, c) in row.iter_mut().enumerate() {
                // サンプル m + k（k = j - (TP_HALF - 1)）から位置 m + frac までの距離
                let t = (j as f64 - (TP_HALF - 1) as f64) - frac;
                let sinc = if t == 0.0 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
                let w = 0.5 + 0.5 * (std::f64::consts::PI * t / (TP_HALF as f64 + 0.5)).cos();
                *c = sinc * w;
            }
            let sum: f64 = row.iter().sum();
            row.iter_mut().for_each(|c| *c /= sum);
        }
        f
    })
}

/// `S` は内部処理の型（f32 / f64）。下げ幅の計算もその型で行う
#[derive(Clone)]
pub struct Limiter<S: Sample = f32> {
    /// 超えないようにする振幅（1.0 = 0 dBFS）
    threshold: S,
    lookahead: usize,
    channels: usize,
    /// 戻りの速さ（1 サンプルで残りの差のこの割合だけ戻す）
    release: S,
    /// 遅らせている入力（インターリーブ）
    delay: VecDeque<S>,
    /// 先読みの区間の必要な下げ幅（番号, 値）。値が増える順の単調キュー
    mins: VecDeque<(u64, S)>,
    /// 先読みの最小値の、直近 lookahead 個の合計と中身
    avg: VecDeque<S>,
    avg_sum: f64,
    /// 入力の番号
    n: u64,
    gain: S,
    /// トゥルーピークの見積もりの入力（直近 TP_TAPS フレーム、インターリーブ）
    tp_hist: VecDeque<S>,
    /// ひとつ前に見積もった区間（中央のフレームの前の区間）の山
    tp_prev: f64,
    /// トゥルーピークで抑えるか（false ならサンプルの値だけを見る。遅れない。`sample_peak`）
    tp: bool,
}

impl<S: Sample> Limiter<S> {
    /// ステレオのリミッター
    pub fn new(peak_db: f64, rate: u32, lookahead: usize) -> Self {
        Self::with_channels(peak_db, rate, lookahead, 2)
    }

    /// `channels` チャンネル（1〜8）のリミッター
    pub fn with_channels(peak_db: f64, rate: u32, lookahead: usize, channels: usize) -> Self {
        let channels = channels.clamp(1, MAX_CHANNELS);
        Limiter {
            threshold: S::from_f64(10f64.powf(peak_db / 20.0)),
            lookahead,
            channels,
            release: S::from_f64(1.0 - (-1.0 / (0.08 * rate as f64)).exp()),
            delay: VecDeque::new(),
            mins: VecDeque::new(),
            avg: VecDeque::new(),
            avg_sum: 0.0,
            n: 0,
            gain: S::ONE,
            tp_hist: Self::tp_start(channels),
            tp_prev: 0.0,
            tp: true,
        }
    }

    /// サンプルの値だけで抑える（サンプルの間の山は見ない。その場で処理しても遅れない）。
    /// 高速編集のプレビューの割れ防止など、メーターと合わせる必要のない所で使う
    pub fn sample_peak(mut self) -> Self {
        self.tp = false;
        self.tp_hist.clear();
        self
    }

    /// 見積もりの入力の初め: 最初のフレームの前は無音として（そうすれば最初のフレームから順に、長さを変えずに出せる）
    fn tp_start(channels: usize) -> VecDeque<S> {
        std::iter::repeat_n(S::ZERO, (TP_HALF - 1) * channels).collect()
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// 続いていない音を渡す前に（シークしたときなど）
    pub fn reset(&mut self) {
        self.delay.clear();
        self.mins.clear();
        self.avg.clear();
        self.avg_sum = 0.0;
        self.n = 0;
        self.gain = S::ONE;
        self.tp_hist = if self.tp { Self::tp_start(self.channels) } else { VecDeque::new() };
        self.tp_prev = 0.0;
    }

    /// 1 サンプル（全チャンネル、`x` の長さは channels）を入れて、`TP_HALF + lookahead` サンプル前のものを `y` に出す
    /// （まだ溜まっていなければ false）
    fn push(&mut self, x: &[S], y: &mut [S]) -> bool {
        if !self.tp {
            let mut peak = S::ZERO;
            for v in x {
                peak = peak.max(v.abs());
            }
            let need = if peak > self.threshold { self.threshold / peak } else { S::ONE };
            return self.push_need(x, need, y);
        }
        let ch = self.channels;
        self.tp_hist.extend(x.iter().copied());
        if self.tp_hist.len() < TP_TAPS * ch {
            return false;
        }
        // 中央のフレーム c（TP_HALF - 1 番目）と、区間 (c, c+1) の山
        let f = tp_filter();
        let c = TP_HALF - 1;
        let mut frame = [S::ZERO; MAX_CHANNELS];
        let mut sample_peak = 0.0f64;
        let mut inter = 0.0f64;
        for k in 0..ch {
            let v = self.tp_hist[c * ch + k];
            frame[k] = v;
            sample_peak = sample_peak.max(v.to_f64().abs());
            for row in f {
                let mut acc = 0.0;
                for (j, w) in row.iter().enumerate() {
                    acc += self.tp_hist[j * ch + k].to_f64() * w;
                }
                inter = inter.max(acc.abs());
            }
        }
        for _ in 0..ch {
            self.tp_hist.pop_front();
        }
        // このフレームに掛ける下げ幅は、前後の区間の山も見る（ゲインはゆっくり変わるので、区間の両端を下げれば間の山も下がる）
        let peak = sample_peak.max(inter).max(self.tp_prev);
        self.tp_prev = inter;
        let peak = S::from_f64(peak);
        let need = if peak > self.threshold { self.threshold / peak } else { S::ONE };
        self.push_need(&frame[..ch], need, y)
    }

    /// 下げ幅の決まった 1 フレームを入れて、`lookahead` フレーム前のものを `y` に出す
    fn push_need(&mut self, x: &[S], need: S, y: &mut [S]) -> bool {
        while self.mins.back().is_some_and(|&(_, v)| v >= need) {
            self.mins.pop_back();
        }
        self.mins.push_back((self.n, need));
        self.delay.extend(x.iter().copied());
        self.n += 1;
        if self.delay.len() <= self.lookahead * self.channels {
            return false;
        }
        // 出すのは番号 n - 1 - lookahead。先読みの区間はそこから n - 1 まで
        let out_idx = self.n - 1 - self.lookahead as u64;
        while self.mins.front().is_some_and(|&(i, _)| i < out_idx) {
            self.mins.pop_front();
        }
        let h = self.mins.front().map(|m| m.1).unwrap_or(S::ONE);
        self.avg.push_back(h);
        self.avg_sum += h.to_f64();
        if self.avg.len() > self.lookahead.max(1) {
            self.avg_sum -= self.avg.pop_front().unwrap().to_f64();
        }
        // 持っている分（最大 lookahead 個）の平均。どれも区間に出す位置を含むので、出す位置の必要な下げ幅以下
        let target = S::from_f64(self.avg_sum / self.avg.len() as f64);
        self.gain = if target < self.gain { target } else { self.gain + (target - self.gain) * self.release };
        let g = self.gain;
        let t = self.threshold;
        let lo = S::ZERO - t;
        for o in y.iter_mut().take(self.channels) {
            *o = (self.delay.pop_front().unwrap() * g).clamp(lo, t);
        }
        true
    }

    /// その場で処理する（先読みなしのとき。プレビュー用）
    pub fn process_in_place(&mut self, buf: &mut [S]) {
        debug_assert_eq!(self.lookahead, 0);
        let ch = self.channels;
        let mut x = [S::ZERO; MAX_CHANNELS];
        for f in buf.chunks_exact_mut(ch) {
            x[..ch].copy_from_slice(f);
            if !self.push(&x[..ch], f) {
                // 見積もりの遅れ（シークの直後の TP_HALF サンプル）は無音
                f.iter_mut().for_each(|v| *v = S::ZERO);
            }
        }
    }

    /// モノラルの音をその場で処理する（先読みなしのとき。プレビュー用。全チャンネルに同じ音を入れたものとして下げる）
    pub fn process_mono_in_place(&mut self, buf: &mut [S]) {
        debug_assert_eq!(self.lookahead, 0);
        let ch = self.channels;
        let mut y = [S::ZERO; MAX_CHANNELS];
        for v in buf.iter_mut() {
            let x = [*v; MAX_CHANNELS];
            *v = if self.push(&x[..ch], &mut y[..ch]) { y[0] } else { S::ZERO };
        }
    }

    /// 入れて、出てきた分を `out` に足す（先読みの分だけ遅れる）
    pub fn process(&mut self, input: &[S], out: &mut Vec<S>) {
        let ch = self.channels;
        let mut y = [S::ZERO; MAX_CHANNELS];
        for f in input.chunks_exact(ch) {
            if self.push(f, &mut y[..ch]) {
                out.extend_from_slice(&y[..ch]);
            }
        }
    }

    /// 残りを出す（最後に）
    pub fn flush(&mut self, out: &mut Vec<S>) {
        let ch = self.channels;
        let z = [S::ZERO; MAX_CHANNELS];
        let mut y = [S::ZERO; MAX_CHANNELS];
        for _ in 0..self.lookahead + if self.tp { TP_HALF } else { 0 } {
            if self.push(&z[..ch], &mut y[..ch]) {
                out.extend_from_slice(&y[..ch]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(amp: f32, n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| {
            let v = (i as f32 / 48000.0 * 440.0 * std::f32::consts::TAU).sin() * amp;
            [v, v]
        })
        .collect()
    }

    #[test]
    fn never_exceeds_and_keeps_length() {
        for la in [0, LOOKAHEAD] {
            let mut x = sine(0.3, 48000);
            // 途中で大きくなる
            for v in &mut x[40000..60000] {
                *v *= 4.0;
            }
            let mut l = Limiter::new(-1.0, 48000, la);
            let mut out = Vec::new();
            for c in x.chunks(1000) {
                l.process(c, &mut out);
            }
            l.flush(&mut out);
            assert_eq!(out.len(), x.len());
            let th = 10f32.powf(-1.0 / 20.0);
            assert!(out.iter().all(|v| v.abs() <= th + 1e-6));
            // 小さいところは変えない（遅れがないことも確かめる）
            assert!((out[2000] - x[2000]).abs() < 1e-6);
        }
    }

    #[test]
    fn mono_in_place_never_exceeds() {
        let mut x: Vec<f32> = sine(1.5, 4800).chunks(2).map(|f| f[0]).collect();
        let small = x[10] / 1.5 * 0.3;
        let mut l = Limiter::new(-1.0, 48000, 0);
        l.process_mono_in_place(&mut x);
        let th = 10f32.powf(-1.0 / 20.0);
        assert!(x.iter().all(|v| v.abs() <= th + 1e-6));
        // 小さい音は変えない（その場で処理すると、見積もりの分 TP_HALF サンプル遅れ、最初はその分だけ無音）
        let mut y = vec![small; 100];
        let mut l = Limiter::new(-1.0, 48000, 0);
        l.process_mono_in_place(&mut y);
        assert!(y[..TP_HALF].iter().all(|v| *v == 0.0));
        assert!(y[TP_HALF..].iter().all(|v| (*v - small).abs() < 1e-7));
    }

    /// サンプルの間の山（トゥルーピーク）も抑える: 48 kHz で fs/4 の正弦波を位相 45° で取ると、サンプルは振幅の 0.707 倍
    /// （-3 dB）にしかならないが、トゥルーピークは振幅そのもの。-1 dB に抑えると、メーター（`TruePeakMeter`）でも -1 dBTP を超えない（A65）
    #[test]
    fn limits_true_peak() {
        let n = 48000;
        let x: Vec<f32> = (0..n).flat_map(|i| {
            let v = (std::f64::consts::FRAC_PI_2 * i as f64 + std::f64::consts::FRAC_PI_4).sin() as f32;
            [v, v * 0.5]
        }).collect();
        let th = 10f64.powf(-1.0 / 20.0);
        assert!(x.iter().all(|v| (v.abs() as f64) < th), "サンプルの値は閾値より小さい");
        for la in [0, LOOKAHEAD] {
            let mut l = Limiter::new(-1.0, 48000, la);
            let mut out = Vec::new();
            for c in x.chunks(960) {
                l.process(c, &mut out);
            }
            l.flush(&mut out);
            assert_eq!(out.len(), x.len());
            let mut m = crate::loudness::TruePeakMeter::new(2, 48000).unwrap();
            let mut tp = [0.0f32; 2];
            let mut worst = 0.0f32;
            // 下げ始め（先読みなしの最初）を除いて測る
            for c in out[2 * 4800..].chunks(2 * 4800) {
                m.push(c, &mut tp);
                worst = worst.max(tp[0]).max(tp[1]);
            }
            let db = 20.0 * (worst as f64).log10();
            assert!(db <= -0.9, "先読み {la}: {db:.2} dBTP");
            // 下げすぎない（閾値の近くまでは出す）
            assert!(db > -1.6, "先読み {la}: {db:.2} dBTP");
        }
    }

    #[test]
    fn lookahead_lowers_before_the_peak() {
        let mut x = vec![0.5f32; 2000];
        x[1000] = 2.0;
        x[1001] = 2.0;
        let mut l = Limiter::new(0.0, 48000, 16);
        let mut out = Vec::new();
        l.process(&x, &mut out);
        l.flush(&mut out);
        // 先読みがあるので、ピークの手前から下がり始める（急に段差にならない）
        assert!(out[990] < 0.5 && out[990] > 0.25);
        assert!(out[1000].abs() <= 1.0 + 1e-6);
    }
}

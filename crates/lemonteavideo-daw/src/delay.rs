//! 機器の遅れを測る: 出力から短い音を流してマイクで拾い、時計から予想した位置との差を調べる。
//!
//! 出力も入力も、時刻を答えてくれる（`playback::speaker`・`input`）が、その先の分（ワイヤレスのイヤホン・機器の中の処理など）は入っていない。
//! 1 回測っておけば、同じ機器の組では、伴奏と一緒に録った歌の位置がぴったり合う。

use lemonteavideo_playback::input::{Format, Input, Want};
use lemonteavideo_playback::speaker::{self, Sound, Speaker};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 流す音の数と、間隔（秒）。はじめの音までの長さも同じ
const COUNT: usize = 8;
const EVERY: f64 = 0.42;
/// 1 つの音の長さ（秒）
const LONG: f64 = 0.04;
/// 探す範囲（予想した位置から、秒）
const RANGE: (f64, f64) = (-0.03, 0.34);

/// 測った結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    /// 時計から予想した位置より、これだけ遅れて届いた（秒）
    pub secs: f64,
    /// はっきり拾えた数
    pub heard: usize,
}

/// 低い方から高い方へ滑る、短い音（部屋の雑音の中でも、位置がはっきり分かる）
fn chirp(rate: u32) -> Vec<f32> {
    let n = (LONG * rate as f64) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let phase = std::f64::consts::TAU * (900.0 * t + (4800.0 - 900.0) * t * t / (2.0 * LONG));
            (phase.sin() * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos())) as f32
        })
        .collect()
}

/// `x` の中の、`at`（予想した位置。フレーム）の近くの音を探して、遅れをまとめる
fn find(x: &[f32], rate: u32, at: &[f64]) -> Option<Measured> {
    // 高いサンプリングレートでは、間引いて速く
    let k = (rate / 40000).max(1) as usize;
    let small: Vec<f32> = if k > 1 { x.chunks(k).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect() } else { x.to_vec() };
    let (r, x) = (rate as f64 / k as f64, small);
    let t = chirp(r as u32);
    let power: f32 = t.iter().map(|v| v * v).sum();
    let mut lags: Vec<f64> = Vec::new();
    for p in at {
        let p = p / k as f64;
        let (a, b) = (((p + RANGE.0 * r).max(0.0)) as usize, ((p + RANGE.1 * r).max(0.0)) as usize);
        let (mut best, mut pos) = (0f32, 0usize);
        for n in a..b.min(x.len().saturating_sub(t.len())) {
            let w = &x[n..n + t.len()];
            let (mut c, mut e) = (0f32, 1e-12f32);
            for (u, v) in w.iter().zip(&t) {
                c += u * v;
                e += u * u;
            }
            // 位相が逆でもよい
            let c = c.abs() / (e * power).sqrt();
            if c > best {
                (best, pos) = (c, n);
            }
        }
        if best > 0.35 {
            lags.push((pos as f64 - p) / r);
        }
    }
    lags.sort_by(f64::total_cmp);
    let mid = *lags.get(lags.len() / 2)?;
    let near: Vec<f64> = lags.iter().copied().filter(|l| (l - mid).abs() < 0.002).collect();
    (near.len() >= COUNT * 5 / 8).then(|| Measured { secs: near.iter().sum::<f64>() / near.len() as f64, heard: near.len() })
}

/// 流して、拾って、測る（4 秒ほど）
pub fn measure(input: &str, want: Want, output: &str, volume: f32, stop: &AtomicBool) -> Result<Measured, String> {
    let rate = speaker::rate(output)?;
    let gap = (EVERY * rate as f64) as usize;
    let mut x = vec![0f32; gap * (COUNT + 1)];
    let c = chirp(rate);
    for i in 1..=COUNT {
        x[i * gap..i * gap + c.len()].copy_from_slice(&c);
    }
    /// 受け取った音（チャンネルごと）と、頭の時刻の見積もり
    #[derive(Default)]
    struct Got {
        x: Vec<Vec<f32>>,
        start: Vec<i64>,
    }
    let (got, slot): (Arc<Mutex<Got>>, Arc<OnceLock<Format>>) = Default::default();
    let (g, f) = (got.clone(), slot.clone());
    let i = Input::open(
        input,
        want,
        Box::new(move |p| {
            let Some(f) = f.get() else { return };
            let mut g = g.lock().unwrap();
            let ch = f.channels as usize;
            g.x.resize(ch, Vec::new());
            let n = g.x[0].len();
            let at = if p.at > 0 { p.at as i64 } else { speaker::now() - (p.data.len() / f.block()) as i64 * 10_000_000 / f.rate as i64 };
            g.start.push(at - (n as f64 / f.rate as f64 * 1e7) as i64);
            let w = f.bits as usize / 8;
            for frame in p.data.chunks_exact(f.block()) {
                for (c, s) in frame.chunks_exact(w).enumerate() {
                    g.x[c].push(crate::recorder::value(*f, s));
                }
            }
        }),
    )?;
    let format = i.info.format;
    let _ = slot.set(format);
    std::thread::sleep(Duration::from_millis(250));
    let s = Speaker::start(output, Sound { rate, data: Arc::new([x.clone(), x]) }, 0, volume)?;
    let (t, long) = (Instant::now(), EVERY * (COUNT + 1) as f64 + 0.5);
    while t.elapsed().as_secs_f64() < long {
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        if s.lost() || i.lost() {
            return Err(tr!("機器が使えなくなりました").into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let zero = s.clock().zero().ok_or_else(|| tr!("この出力先は、鳴らした時刻を答えないため、測れません").to_string())?;
    drop(s);
    drop(i);
    let g = got.lock().unwrap();
    let mut z = g.start.clone();
    z.sort_unstable();
    let start = z.get(z.len() / 2).copied().ok_or_else(|| tr!("入力から音が届きませんでした").to_string())?;
    let at: Vec<f64> = (1..=COUNT).map(|i| ((zero - start) as f64 / 1e7 + (i * gap) as f64 / rate as f64) * format.rate as f64).collect();
    // いちばんよく拾えたチャンネルで
    g.x.iter().filter_map(|x| find(x, format.rate, &at)).max_by_key(|m| m.heard).ok_or_else(|| tr!("鳴らした音を、マイクで拾えませんでした。ヘッドホンをマイクに近付けて、伴奏の音量を上げてください").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_is_found_in_a_noisy_room() {
        for (rate, late) in [(48000u32, 0.0237), (192000, 0.151), (44100, -0.004)] {
            let c = chirp(rate);
            let at: Vec<f64> = (1..=COUNT).map(|i| i as f64 * EVERY * rate as f64).collect();
            let mut s = 1u32;
            let mut x: Vec<f32> = (0..(rate as f64 * EVERY * (COUNT + 2) as f64) as usize).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); ((s >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.02 }).collect();
            for (i, p) in at.iter().enumerate() {
                // 1 つは、大きな物音で隠れる
                let gain = if i == 3 { 0.0 } else { 0.03 };
                let n = (p + late * rate as f64).round() as usize;
                c.iter().enumerate().for_each(|(k, v)| x[n + k] -= v * gain);
            }
            let m = find(&x, rate, &at).unwrap();
            assert!((m.secs - late).abs() < 0.0003 && m.heard >= 7, "{rate}: {m:?}");
        }
        // 何も拾えなければ、測れなかったと分かる
        let at: Vec<f64> = (1..=COUNT).map(|i| i as f64 * EVERY * 48000.0).collect();
        let mut s = 9u32;
        let x: Vec<f32> = (0..48000 * 5).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f32 / (1 << 24) as f32 - 0.5 }).collect();
        assert_eq!(find(&x, 48000, &at), None);
    }
}

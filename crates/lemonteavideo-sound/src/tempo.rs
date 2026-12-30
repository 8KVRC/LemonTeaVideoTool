//! テンポ（BPM）と拍の位置を、音声から調べる。
//!
//! 1. 音が急に大きくなる所（低い音から高い音まで）を、5 ms ごとの線にする
//! 2. 線が自分自身とよく重なるずれから、だいたいのテンポを選ぶ（人が拍と感じる 70〜180 を少し優先する）
//! 3. 曲の全体で合う、細かいテンポと位置を決める

use crate::{Float, Result};
use rayon::prelude::*;
use rustfft::{FftPlanner, num_complex::Complex};
use std::sync::atomic::{AtomicBool, Ordering};

/// 線の細かさ（1 秒の数）
const FINE: f64 = 200.0;
const SLOW: f64 = 55.0;
const FAST: f64 = 215.0;
/// 頭に足す無音（線の数）。ファイルの頭ちょうどの音も、急に大きくなった所と分かるように
const LEAD: usize = 20;

/// 調べた結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    pub bpm: f64,
    /// 最初の拍（秒）
    pub first: f64,
    /// 最初の小節の頭と思われる拍（秒。4 拍子として）
    pub bar: f64,
    /// 確かさ（0〜1）。0.5 より小さければ、当てにならない
    pub sure: f64,
}

/// 音が急に大きくなる度合いの線: (全体, 低い音だけ)
fn onsets<T: Float>(x: &[Vec<T>], rate: u32, stop: &AtomicBool) -> Result<[Vec<f64>; 2]> {
    let len = x.first().map_or(0, Vec::len);
    let hop = rate as f64 / FINE;
    let n = (rate as f64 * 0.032).log2().round().exp2() as usize;
    let win: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos()).collect();
    let fft = FftPlanner::<f64>::new().plan_fft_forward(n);
    let frames = (len as f64 / hop) as usize + LEAD;
    // 高さの帯（低い方ほど狭く）ごとの大きさ
    let edges: Vec<usize> = (0..=24).map(|i| ((40.0 * 400f64.powf(i as f64 / 24.0)) / rate as f64 * n as f64).round() as usize).map(|k| k.clamp(1, n / 2)).collect();
    let bands: Vec<[f32; 24]> = (0..frames)
        .into_par_iter()
        .with_min_len(64)
        .map_init(
            || (vec![Complex::default(); n], vec![Complex::default(); fft.get_inplace_scratch_len()]),
            |(buf, scratch), f| {
                let mut out = [0f32; 24];
                if stop.load(Ordering::Relaxed) {
                    return out;
                }
                let a = ((f as f64 - LEAD as f64) * hop) as i64 - n as i64 / 2;
                for (i, b) in buf.iter_mut().enumerate() {
                    let k = a + i as i64;
                    let v = if k >= 0 { x.iter().map(|d| d.get(k as usize).map_or(0.0, |v| v.to_f64())).sum::<f64>() / x.len() as f64 } else { 0.0 };
                    *b = Complex::new(v * win[i], 0.0);
                }
                fft.process_with_scratch(buf, scratch);
                for (o, w) in out.iter_mut().zip(edges.windows(2)) {
                    let e: f64 = buf[w[0]..w[1].max(w[0] + 1)].iter().map(|c| c.norm_sqr()).sum();
                    *o = (1.0 + 300.0 * e.sqrt() / n as f64).ln() as f32;
                }
                out
            },
        )
        .collect();
    if stop.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    let mut all = vec![0.0; frames];
    let mut low = vec![0.0; frames];
    for f in 2..frames {
        for (b, (now, old)) in bands[f].iter().zip(&bands[f - 2]).enumerate() {
            let d = (now - old).max(0.0) as f64;
            all[f] += d;
            if b < 6 {
                low[f] += d;
            }
        }
    }
    // ゆっくりした大きさの違いを取り除く
    let flat = |v: &[f64]| -> Vec<f64> {
        let half = (FINE * 0.4) as usize;
        let mut sum = vec![0.0; v.len() + 1];
        for (i, x) in v.iter().enumerate() {
            sum[i + 1] = sum[i] + x;
        }
        (0..v.len())
            .map(|i| {
                let (a, b) = (i.saturating_sub(half), (i + half + 1).min(v.len()));
                (v[i] - (sum[b] - sum[a]) / (b - a) as f64).max(0.0)
            })
            .collect()
    };
    // 1 か所だけ飛び抜けて大きい所（無音から始まる所など）に、引きずられないように
    let cap = |mut v: Vec<f64>| -> Vec<f64> {
        let mut s = v.clone();
        s.sort_by(f64::total_cmp);
        let top = s.get(s.len() * 985 / 1000).copied().unwrap_or(0.0);
        v.iter_mut().for_each(|x| *x = x.min(top));
        v
    };
    Ok([cap(flat(&all)), cap(flat(&low))])
}

fn at(v: &[f64], x: f64) -> f64 {
    if x < 0.0 {
        return 0.0;
    }
    let i = x as usize;
    let (a, b) = (v.get(i).copied().unwrap_or(0.0), v.get(i + 1).copied().unwrap_or(0.0));
    a + (b - a) * x.fract()
}

/// 拍の速さ `hz` で回したときの、そろい具合（拍・裏拍・その半分）
fn turn(v: &[f64], hz: f64) -> f64 {
    [(1.0, 1.0), (2.0, 0.6), (4.0, 0.3)]
        .iter()
        .map(|(k, w)| {
            let step = Complex::from_polar(1.0, -std::f64::consts::TAU * hz * k / FINE);
            let (mut p, mut s) = (Complex::new(1.0, 0.0), Complex::new(0.0, 0.0));
            for (i, x) in v.iter().enumerate() {
                s += p * x;
                p *= step;
                if i % 1024 == 1023 {
                    p /= p.norm();
                }
            }
            s.norm() * w
        })
        .sum()
}

/// `rough` の近くで、曲の全体に合う細かいテンポ（前後 2.5% を、長さに見合った細かさで調べる）
fn fine(v: &[f64], rough: f64, secs: f64) -> f64 {
    let step = 60.0 / secs / 6.0;
    let n = (rough * 0.025 / step).ceil() as i64;
    let list: Vec<(f64, f64)> = (-n..=n).into_par_iter().map(|i| { let b = rough + i as f64 * step; (b, turn(v, b / 60.0)) }).collect();
    let i = (0..list.len()).max_by(|a, b| list[*a].1.total_cmp(&list[*b].1)).unwrap_or(0);
    let mut bpm = list[i].0;
    if i > 0 && i + 1 < list.len() {
        let (l, m, r) = (list[i - 1].1, list[i].1, list[i + 1].1);
        let q = l - 2.0 * m + r;
        if q < 0.0 {
            bpm += (0.5 * (l - r) / q).clamp(-0.5, 0.5) * step;
        }
    }
    // 打ち込みの曲は、ほとんどが切りのよい数
    let near = (step * 0.6).clamp(0.02, 0.25);
    if (bpm - bpm.round()).abs() < near {
        bpm.round()
    } else if (bpm * 2.0 - (bpm * 2.0).round()).abs() < near {
        (bpm * 2.0).round() / 2.0
    } else {
        (bpm * 100.0).round() / 100.0
    }
}

/// 位置 `p` から `t` ごとの所の、大きさの平均
fn place_level(v: &[f64], p: f64, t: f64) -> f64 {
    let (mut s, mut n, mut x) = (0.0, 0.0, p);
    while x < v.len() as f64 {
        s += at(v, x).max(at(v, x - 1.0)).max(at(v, x + 1.0));
        n += 1.0;
        x += t;
    }
    s / f64::max(n, 1.0)
}

/// 拍の間隔 `t` の、いちばんよく合う位置と、拍の上・拍の間での大きさ
fn place(v: &[f64], t: f64) -> (f64, f64, f64) {
    let sharp = |p: f64| place_level(v, p, t);
    let phase = (0..(t * 2.0) as usize).map(|i| i as f64 / 2.0).max_by(|a, b| sharp(*a).total_cmp(&sharp(*b))).unwrap_or(0.0);
    (phase, sharp(phase), (0..8).map(|i| sharp((phase + t * (i as f64 + 0.5) / 8.0) % t)).sum::<f64>() / 8.0)
}

/// 調べる。拍のない音（短すぎる・無音）なら None
pub fn detect<T: Float>(x: &[Vec<T>], rate: u32, stop: &AtomicBool) -> Result<Option<Beat>> {
    let [v, low] = onsets(x, rate, stop)?;
    let sum: f64 = v.iter().sum();
    if v.len() < (FINE * 4.0) as usize || sum < 1e-6 {
        return Ok(None);
    }
    let mean = sum / v.len() as f64;
    // だいたいのテンポ
    let far = (60.0 / SLOW * FINE * 4.0) as usize + 2;
    let auto: Vec<f64> = (0..far.min(v.len() / 2)).into_par_iter().map(|k| v[k..].iter().zip(&v).map(|(a, b)| (a - mean) * (b - mean)).sum::<f64>() / (v.len() - k) as f64).collect();
    let score = |bpm: f64| {
        let t = 60.0 / bpm * FINE;
        let s = at(&auto, t) + 0.7 * at(&auto, t * 2.0) + 0.5 * at(&auto, t * 4.0);
        // 半分・倍のどちらかで迷ったときのための好み
        s * (-0.5 * ((bpm / 120.0).log2() / 0.75).powi(2)).exp()
    };
    // 山を、高い方から何本か（と、その倍・半分など）残して、細かく調べてから選ぶ
    let grid: Vec<(f64, f64)> = (0..=((FAST - SLOW) * 4.0) as usize).map(|i| SLOW + i as f64 / 4.0).map(|b| (b, score(b))).collect();
    let mut tops: Vec<(f64, f64)> = (1..grid.len() - 1).filter(|i| grid[*i].1 > grid[i - 1].1 && grid[*i].1 >= grid[i + 1].1).map(|i| grid[i]).collect();
    tops.sort_by(|a, b| b.1.total_cmp(&a.1));
    tops.truncate(5);
    let mut list: Vec<f64> = tops.iter().map(|t| t.0).collect();
    for b in tops.iter().take(2).map(|t| t.0) {
        list.extend([2.0, 0.5, 1.5, 2.0 / 3.0].map(|k| b * k).into_iter().filter(|b| (SLOW..=FAST).contains(b)));
    }
    let mut kept: Vec<f64> = Vec::new();
    for b in list {
        if kept.iter().all(|k| (k / b).ln().abs() > 0.015) {
            kept.push(b);
        }
    }
    let secs = v.len() as f64 / FINE;
    let best = kept
        .into_iter()
        .map(|b| {
            let bpm = fine(&v, b, secs);
            let (phase, on, off) = place(&v, 60.0 / bpm * FINE);
            let clear = (on - off) / (on + off + 1e-12);
            (clear * (-0.5 * ((bpm / 120.0).log2() / 1.1).powi(2)).exp(), bpm, phase, clear)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0));
    if stop.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    let Some((_, bpm, phase, clear)) = best else { return Ok(None) };
    // 拍の真ん中が、拍と同じくらい強ければ（バスドラムとスネアが交互など）、本当は倍の速さ
    let (mut bpm, mut phase) = (bpm, phase);
    let half = 30.0 / bpm * FINE;
    let mean_at = |p: f64| place_level(&v, p, half * 2.0);
    if bpm * 2.0 <= 190.0 && mean_at((phase + half) % (half * 2.0)) > mean_at(phase) * 0.8 {
        bpm = fine(&v, bpm * 2.0, secs);
        phase = place(&v, 60.0 / bpm * FINE).0;
    }
    let t = 60.0 / bpm * FINE;
    // 音が始まってからの、最初の拍
    let loud = v.iter().copied().fold(0.0, f64::max) * 0.15;
    let begin = v.iter().position(|x| *x > loud).unwrap_or(0) as f64;
    let mut first = phase;
    while first + t * 0.4 < begin {
        first += t;
    }
    // 小節の頭: 低い音（バスドラムやベース）が大きい拍。同じくらいなら、音の始まりに近い方
    let weight = |j: usize| {
        let (mut s, mut k, mut x) = (0.0, 0.0, first + j as f64 * t);
        while x < low.len() as f64 {
            s += at(&low, x).max(at(&low, x - 1.0)).max(at(&low, x + 1.0));
            k += 1.0;
            x += t * 4.0;
        }
        s / f64::max(k, 1.0) * if j == 0 { 1.15 } else { 1.0 }
    };
    let head = (0..4).max_by(|a, b| weight(*a).total_cmp(&weight(*b))).unwrap_or(0);
    let secs_of = |x: f64| (((x - LEAD as f64) / FINE).max(0.0) * 1000.0).round() / 1000.0;
    // 短い音では、たまたま合って見えることがある（16 拍くらいあれば、当てになる）
    let long = ((v.len() as f64 - first) / t / 16.0).min(1.0);
    Ok(Some(Beat { bpm, first: secs_of(first), bar: secs_of(first + head as f64 * t), sure: ((clear - 0.4) / 0.3).clamp(0.0, 1.0) * long }))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Span, Target, collect};
    use lemonteavideo_song::model::Processing;
    use lemonteavideo_song::theory::PROGRESSIONS;
    use lemonteavideo_song::{Editor, Op, Song, Tempo, TICKS, Tonality, backing};
    use std::sync::Arc;

    const GO: AtomicBool = AtomicBool::new(false);

    /// 内蔵の音源だけで伴奏を作って鳴らす。頭に無音 `gap` 秒
    fn song(style: &str, bpm: f64, gap: f64) -> Vec<Vec<f32>> {
        let mut e = Editor::new(Song::default());
        e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm, ramp: false }] }).unwrap();
        let end = TICKS * 4 * 12;
        let s = e.song().clone();
        e.apply(Op::SetChords { chords: backing::lay_chords(&s, &PROGRESSIONS[5].chords(Tonality::default()), 0, end), from: None, to: None }).unwrap();
        let s = e.song().clone();
        e.apply_all(backing::ops(&s, backing::style(style).unwrap(), &[backing::Role::Drums, backing::Role::Bass, backing::Role::Chords], 0, end, 0)).unwrap();
        // GM の音色のファイルに頼らないように
        for (t, p) in e.song().clone().tracks.iter().zip(["drums", "wide_bass", "soft_lead"]) {
            e.apply(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(lemonteavideo_song::Source::Synth { preset: p.into(), values: Default::default() }), fixed: None, index: None }).unwrap();
        }
        let b = crate::bank::Bank::new(48000, Processing::Float32, None);
        let s: Arc<Song> = e.song().clone();
        let v = collect(&s, &b, Span::of(&s, None), &[Target::Master], &GO).unwrap().remove(0);
        v.into_iter().map(|d| std::iter::repeat_n(0.0f32, (gap * 48000.0) as usize).chain(d.into_iter().map(|v| v as f32)).collect()).collect()
    }

    #[test]
    fn finds_the_tempo_and_the_beat() {
        for (style, bpm, gap) in [("pop", 128.0, 0.0), ("dance", 140.0, 0.37), ("rock", 172.0, 1.1), ("ballad", 72.0, 0.2), ("city", 98.5, 0.0), ("pop", 113.27, 0.5)] {
            let r = detect(&song(style, bpm, gap), 48000, &GO).unwrap().unwrap();
            // ゆっくりした曲は、倍に数えることがある（人によっても違う。画面で倍・半分にできる）
            let k = if bpm < 80.0 && r.bpm > 100.0 { 2.0 } else { 1.0 };
            assert!((r.bpm - bpm * k).abs() < 0.06, "{style} {bpm}: {r:?}");
            let t = 60.0 / r.bpm;
            let off = (r.first - gap) / t;
            assert!((off - off.round()).abs() * t < 0.025, "{style} {bpm} {gap}: 拍の位置 {r:?}");
            assert!(r.sure > 0.5, "{style} {bpm}: {r:?}");
        }
    }

    #[test]
    fn sounds_without_a_beat_are_not_sure() {
        assert_eq!(detect(&[vec![0f32; 480000]], 48000, &GO).unwrap(), None);
        assert_eq!(detect(&[vec![0.1f32; 4800]], 48000, &GO).unwrap(), None);
        // 雑音
        let mut s = 1u32;
        let x: Vec<f32> = (0..480000).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); s as f32 / u32::MAX as f32 - 0.5 }).collect();
        let r = detect(&[x], 48000, &GO).unwrap();
        assert!(r.is_none_or(|b| b.sure < 0.4), "{r:?}");
    }
}

//! 歌（1 音ずつに分けた音声）が、伴奏のどこから始まるのが自然かを探す。
//!
//! 歌と伴奏を別々に渡されると、頭がそろっていないことがある。歌をずらしながら、次の 2 つを比べる。
//!
//! - 出だし: 歌の音の始まりは、伴奏の拍や刻みと重なりやすい（細かい位置が決まる。ただし、拍 1 つ分ずれた所も、同じくらい合う）
//! - 高さ: 歌の音は、そのとき伴奏で鳴っている音と重なりやすく、その半音隣には長くとどまらない（どの拍かが決まる）
//!
//! 8 分音符 1 つ分の違いは、数字では僅差になることがあるので、候補をいくつか返して、最後は耳で選べるようにする。

use crate::bank::Bank;
use crate::listen::{self, Tones};
use crate::{Float, Result};
use lemonteavideo_song::model::Voice;
use lemonteavideo_song::sing::sung;
use lemonteavideo_song::{Clip, Song};
use rayon::prelude::*;
use rustfft::{FftPlanner, num_complex::Complex};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 調べる刻み（秒）
const STEP: f64 = 0.01;

/// 歌の 1 音: 始まり・終わり（秒）・高さ（MIDI の番号）
pub type Sung = (f64, f64, f64);

/// 歌を置く位置の候補
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    /// 今の位置から、歌を動かす秒（負なら早める）
    pub shift: f64,
    /// 合い方（ほかの位置の平均からの離れ方。大きいほどよい）
    pub fit: f64,
}

fn window<T: Float>(x: &[Vec<T>], from: i64, n: usize) -> Vec<Complex<f32>> {
    (0..n)
        .map(|i| {
            let k = from + i as i64;
            let v = if k >= 0 { x.iter().map(|c| c.get(k as usize).map_or(0.0, |v| v.to_f64())).sum::<f64>() / x.len() as f64 } else { 0.0 };
            Complex::new((v * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos())) as f32, 0.0)
        })
        .collect()
}

/// 伴奏の、10 ms ごとの音の出始めの強さ（まわり 1 秒の平均からの差）
fn onsets<T: Float>(x: &[Vec<T>], rate: u32, stop: &AtomicBool) -> Option<Vec<f64>> {
    let frames = (x.first()?.len() as f64 / rate as f64 / STEP) as usize;
    let hop = rate as f64 * STEP;
    // 出始め: 3 つの帯域の、大きくなった分
    let n = (rate as f64 * 0.043).log2().round().exp2() as usize;
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n);
    let hz = rate as f64 / n as f64;
    let bands = [(40.0, 160.0), (160.0, 2000.0), (2000.0, 9000.0)].map(|(a, b): (f64, f64)| ((a / hz).ceil() as usize, ((b / hz) as usize).min(n / 2)));
    let loud: Vec<Vec<f32>> = (0..frames)
        .into_par_iter()
        .map(|i| {
            if stop.load(Ordering::Relaxed) {
                return vec![];
            }
            let mut b = window(x, (i as f64 * hop) as i64 - n as i64 / 2, n);
            fft.process(&mut b);
            b[..n / 2].iter().map(|c| (1.0 + 300.0 * c.norm() * 1024.0 / n as f32).ln()).collect()
        })
        .collect();
    if stop.load(Ordering::Relaxed) || frames < 100 {
        return None;
    }
    let mut onset = vec![0f64; frames];
    for (a, b) in bands {
        let up: Vec<f64> = (0..frames).map(|i| if i == 0 { 0.0 } else { (a..b).map(|k| (loud[i][k] - loud[i - 1][k]).max(0.0) as f64).sum() }).collect();
        let mean = up.iter().sum::<f64>() / frames as f64 + 1e-9;
        onset.iter_mut().zip(&up).for_each(|(o, u)| *o += (u / mean).min(6.0));
    }
    // まわり 1 秒の平均からの差に
    let mut sum = vec![0.0; frames + 1];
    for (i, v) in onset.iter().enumerate() {
        sum[i + 1] = sum[i] + v;
    }
    Some((0..frames).map(|i| { let (a, b) = (i.saturating_sub(50), (i + 51).min(frames)); onset[i] - (sum[b] - sum[a]) / (b - a) as f64 }).collect())
}

/// 平均 0・ばらつき 1 に
fn even(v: &mut [f64]) {
    let n = v.len().max(1) as f64;
    let m = v.iter().sum::<f64>() / n;
    let s = (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt().max(1e-12);
    v.iter_mut().for_each(|x| *x = (*x - m) / s);
}

/// 曲の中の歌のクリップを、前後 `range` 秒まで動かして、ほかのトラックの音に合う位置を探す（時刻の順）
pub fn find(song: &Arc<Song>, bank: &Bank, clip: &Clip, range: f64, stop: &AtomicBool) -> Result<Vec<Place>> {
    let map = song.map();
    let a = clip.as_audio().ok_or_else(|| tr!("音声のクリップを選んでください").to_string())?;
    let voice = match &a.voice {
        Some(v) => v.clone(),
        // まだ 1 音ずつに分けていなければ、ここで調べる（曲は変えない）
        None => loop {
            if stop.load(Ordering::Relaxed) {
                return Err(tr!("中止しました").into());
            }
            match bank.view(song).study(clip) {
                Some(r) => break Arc::new(Voice { notes: r?.split(), ..Default::default() }.within(a.from, a.from + a.secs)),
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        },
    };
    let v: Vec<Sung> = sung(clip, &map, &voice).into_iter().map(|(a, b, p)| (map.secs(a as f64), map.secs(b as f64), p)).collect();
    let end = song.end(&map).max(clip.end(&map));
    let x = listen::others(song, bank, (0, end), Some(&clip.id), true, stop)?.ok_or_else(|| tr!("伴奏の音がありません").to_string())?;
    places(&v, &x, bank.rate(), range, stop)
}

/// 歌 `sung` を前後 `range` 秒まで動かして、伴奏 `x`（同じ 0 秒から）に合う位置の候補（時刻の順）。
/// 同じくらい合うなら、今の位置に近い方の点を高くする
pub fn places<T: Float>(sung: &[Sung], x: &[Vec<T>], rate: u32, range: f64, stop: &AtomicBool) -> Result<Vec<Place>> {
    if sung.len() < 5 {
        return Err(tr!("歌の音が少なすぎて、位置を調べられません").into());
    }
    let onset = onsets(x, rate, stop);
    let tones = Tones::of(x, rate, (0.0, x.first().map_or(0.0, |c| c.len() as f64 / rate as f64)), &|t| t, stop)?;
    let Some(onset) = onset else { return Err(tr!("伴奏の音がありません").into()) };
    let n = (range / STEP).round() as i64;
    let mut end = f64::MIN;
    // 休みのあとの音と、長い音の始まりは、はっきりしている
    let notes: Vec<(f64, f64, i32, f64)> = sung
        .iter()
        .map(|(a, b, p)| {
            let w = ((b - a) / 0.2).clamp(0.3, 1.0) * if a - end > 0.15 { 1.5 } else { 1.0 };
            end = *b;
            (*a, *b, p.round() as i32, w)
        })
        .collect();
    let start = |s: f64| {
        let k = s / STEP;
        let (i, f) = (k.floor(), k - k.floor());
        let at = |i: f64| if i >= 0.0 { onset.get(i as usize).copied() } else { None };
        // 伴奏の外に出た音は、合わなかったのと同じ（0 点）
        at(i).zip(at(i + 1.0)).map_or(0.0, |(a, b)| a * (1.0 - f) + b * f)
    };
    let score: Vec<(f64, f64)> = (-n..=n)
        .into_par_iter()
        .map(|k| {
            let lag = k as f64 * STEP;
            let (mut o, mut c) = (0.0, 0.0);
            for (a, b, p, w) in &notes {
                o += start(a + lag) * w;
                // 高さは、長い音ほど当てになる
                if b - a >= 0.12 && let Some(h) = tones.at(a + lag + (b - a) * 0.1, b + lag) {
                    let at = |k: i32| h[k.rem_euclid(12) as usize];
                    let (own, side) = (at(*p), at(p - 1).max(at(p + 1)));
                    c += (b - a).min(0.6) * (own - side) / (own + side + 0.02);
                }
            }
            (o, c)
        })
        .collect();
    let (mut o, mut c): (Vec<f64>, Vec<f64>) = score.into_iter().unzip();
    even(&mut o);
    even(&mut c);
    let total: Vec<f64> = o.iter().zip(&c).enumerate().map(|(i, (o, c))| o * 0.6 + c - ((i as i64 - n) as f64 / n as f64 * 3.0).powi(2) / 4.0).collect();
    let mut top: Vec<usize> = (1..total.len() - 1).filter(|i| total[*i] >= total[i - 1] && total[*i] > total[i + 1]).collect();
    top.sort_by(|a, b| total[*b].total_cmp(&total[*a]));
    let mut out: Vec<Place> = Vec::new();
    for i in top {
        // 山の本当の位置
        let (a, b, d) = (total[i - 1], total[i], total[i + 1]);
        let e = if a - 2.0 * b + d < -1e-12 { 0.5 * (a - d) / (a - 2.0 * b + d) } else { 0.0 };
        let shift = ((i as i64 - n) as f64 + e.clamp(-0.5, 0.5)) * STEP;
        if out.iter().all(|p| (p.shift - shift).abs() > 0.06) {
            out.push(Place { shift, fit: b });
        }
    }
    out.sort_by(|a, b| a.shift.total_cmp(&b.shift));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{Span, Target, collect};
    use lemonteavideo_song::model::{Processing, Source};
    use lemonteavideo_song::{Editor, Op, TICKS, Tempo, backing};

    const GO: AtomicBool = AtomicBool::new(false);

    /// 伴奏を作って鳴らし、それに合う歌の並び（少し遅れて、揺れる）を `late` 秒ずらして、正しい位置が何番目の候補かを調べる
    fn rank(style: &str, bpm: f64, chords: &str, late: f64, seed: u32) -> (usize, f64) {
        let mut e = Editor::new(Song::default());
        e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm, ramp: false }] }).unwrap();
        let end = TICKS * 4 * 16;
        let s = e.song().clone();
        let list = backing::parse_chords(chords).unwrap();
        e.apply(Op::SetChords { chords: backing::lay_chords(&s, &list, 0, end), from: None, to: None }).unwrap();
        let s = e.song().clone();
        e.apply_all(backing::ops(&s, backing::style(style).unwrap(), &backing::Role::ALL, 0, end, seed as u64)).unwrap();
        for t in e.song().clone().tracks.iter() {
            let p = if t.is_drums() { "drums" } else if t.name.contains("ベース") { "bass" } else { "e_piano" };
            e.apply(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(Source::Synth { preset: p.into(), values: Default::default() }), fixed: None, index: None }).unwrap();
        }
        let s = e.song().clone();
        let x = collect(&s, &Bank::new(48000, Processing::Float32, None), Span::of(&s, None), &[Target::Master], &GO).unwrap().remove(0);
        let map = s.map();
        let mut r = seed;
        let mut rnd = || { r = r.wrapping_mul(1664525).wrapping_add(1013904223); (r >> 8) as f64 / (1u64 << 24) as f64 };
        let (mut v, mut t, mut k): (Vec<Sung>, i64, i32) = (Vec::new(), TICKS * 4, 64);
        while t < end - TICKS * 4 {
            // 8 分音符が中心で、ときどき長い音と休み。長い音は、ほとんどがコードの音
            let len = [TICKS / 2, TICKS / 2, TICKS / 2, TICKS, TICKS, TICKS * 2][(rnd() * 6.0) as usize];
            let chord = s.chord_at(t).unwrap().pcs();
            k += (rnd() * 7.0) as i32 - 3;
            k = k.clamp(58, 74);
            if len > TICKS / 2 || rnd() < 0.5 {
                k = (k - 4..=k + 4).filter(|k| chord.contains(&(k.rem_euclid(12) as u8))).min_by_key(|x| (x - k).abs()).unwrap_or(k);
            }
            let (a, b) = (map.secs(t as f64), map.secs((t + len) as f64));
            v.push((a + 0.02 + (rnd() - 0.5) * 0.05 + late, b - 0.03 + late, k as f64 + (rnd() - 0.5) * 0.5));
            t += len;
            if rnd() < 0.12 {
                t += TICKS;
            }
        }
        let mut p = places(&v, &x, 48000, 6.0, &GO).unwrap();
        p.sort_by(|a, b| b.fit.total_cmp(&a.fit));
        let i = p.iter().position(|p| (p.shift + late).abs() < 0.07).unwrap_or(99);
        (i + 1, p.get(i).map_or(9.0, |p| p.shift + late))
    }

    #[test]
    fn the_right_place_is_near_the_top() {
        let list = [("pop", 128.0, "F G Em Am", 1.46), ("rock", 148.0, "Am F C G", -0.62), ("ballad", 76.0, "C G/B Am Em F C Dm G", 2.2), ("city", 104.0, "FM7 G7 Em7 Am7", -1.9)];
        let got: Vec<(usize, f64)> = list.into_par_iter().map(|(s, b, c, l)| rank(s, b, c, l, 5)).collect();
        println!("正しい位置の順位と、ずれ (秒): {got:?}");
        // 作った 40 曲では、3 番目までに 88%、8 番目までに全部が入る
        assert!(got.iter().all(|g| g.0 <= 8) && got.iter().filter(|g| g.0 <= 3).count() >= 3, "{got:?}");
        assert!(got.iter().all(|g| g.1.abs() < 0.05), "{got:?}");
    }

    #[test]
    fn too_little_to_compare_is_an_error() {
        assert!(places(&[(0.0, 1.0, 60.0)], &[vec![0f32; 48000]], 48000, 1.0, &GO).is_err());
        assert!(places(&[(0.0, 0.1, 60.0); 9], &[vec![0f32; 100]], 48000, 1.0, &GO).is_err());
    }
}

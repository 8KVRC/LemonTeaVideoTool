//! 高さの線を、1 音ずつに分ける。

use super::pitch::{Curve, STEP};
use lemonteavideo_song::model::VoiceNote;

/// 1 つに分けるごとの重さ（大きいほど、細かく分けない）
const PART: f64 = 3.0;
/// 1 音の最短（5 ms の数）
const SHORT: usize = 12;

/// なめらかにした線（`sigma` は 5 ms の数。端は折り返す）
pub(crate) fn smooth(x: &[f64], sigma: f64) -> Vec<f64> {
    let half = (sigma * 3.0).ceil() as i64;
    let w: Vec<f64> = (-half..=half).map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp()).collect();
    let n = x.len() as i64;
    (0..n)
        .map(|i| {
            let (mut s, mut t) = (0.0, 0.0);
            for (k, w) in w.iter().enumerate() {
                let mut j = i + k as i64 - half;
                if j < 0 {
                    j = -j;
                }
                if j >= n {
                    j = 2 * (n - 1) - j;
                }
                if (0..n).contains(&j) {
                    s += x[j as usize] * w;
                    t += w;
                }
            }
            s / t
        })
        .collect()
}

pub(crate) fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    (v[(v.len() - 1) / 2] + v[v.len() / 2]) / 2.0
}

/// 声の続く所（5 ms の番号の範囲）。短い途切れはつなぎ、短すぎる声は捨てる
pub fn runs(c: &Curve) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < c.pitch.len() {
        if c.pitch[i].is_nan() {
            i += 1;
            continue;
        }
        let a = i;
        while i < c.pitch.len() && !c.pitch[i].is_nan() {
            i += 1;
        }
        match out.last_mut() {
            Some(l) if a - l.1 <= 4 && (c.pitch[a] - c.pitch[l.1 - 1]).abs() < 1.5 => l.1 = i,
            _ => out.push((a, i)),
        }
    }
    out.retain(|r| r.1 - r.0 >= 8);
    out
}

/// 声の続く所の高さ（途切れは、前後から直線で）
pub(crate) fn line(c: &Curve, a: usize, b: usize) -> Vec<f64> {
    let mut v: Vec<f64> = c.pitch[a..b].iter().map(|p| *p as f64).collect();
    let mut i = 0;
    while i < v.len() {
        if v[i].is_nan() {
            let s = i;
            while i < v.len() && v[i].is_nan() {
                i += 1;
            }
            let (l, r) = (if s > 0 { v[s - 1] } else { v[i.min(v.len() - 1)] }, if i < v.len() { v[i] } else { v[s - 1] });
            let n = (i - s + 1) as f64;
            (s..i).for_each(|k| v[k] = l + (r - l) * (k - s + 1) as f64 / n);
        } else {
            i += 1;
        }
    }
    v
}

/// 大きさがいったん下がる所（同じ高さの音を、言い直した所）
fn dips(loud: &[f64]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for i in 1..loud.len().saturating_sub(1) {
        if loud[i] > loud[i - 1] || loud[i] >= loud[i + 1] {
            continue;
        }
        let top = |r: std::ops::Range<usize>| loud[r].iter().copied().fold(f64::MIN, f64::max);
        let (l, r) = (top(i.saturating_sub(30)..i), top(i + 1..(i + 31).min(loud.len())));
        if l.min(r) - loud[i] > 7.0 && out.last().is_none_or(|k| i - k >= SHORT) {
            out.push(i);
        }
    }
    out
}

/// 平らな音の並びに分ける（境の番号。両端を含む）
fn cut(p: &[f64]) -> Vec<usize> {
    let n = p.len();
    if n < SHORT * 2 {
        return vec![0, n];
    }
    let (mut s, mut q) = (vec![0.0; n + 1], vec![0.0; n + 1]);
    for i in 0..n {
        s[i + 1] = s[i] + p[i];
        q[i + 1] = q[i] + p[i] * p[i];
    }
    let cost = |a: usize, b: usize| (q[b] - q[a] - (s[b] - s[a]).powi(2) / (b - a) as f64).max(0.0) + PART;
    let mut best = vec![f64::MAX; n + 1];
    let mut from = vec![0; n + 1];
    best[0] = 0.0;
    for b in SHORT..=n {
        // 長い音は 6 秒まで見る（それより長い所は、そこで区切る）
        for a in b.saturating_sub(1200)..=b - SHORT {
            if best[a] < f64::MAX {
                let c = best[a] + cost(a, b);
                if c < best[b] {
                    (best[b], from[b]) = (c, a);
                }
            }
        }
    }
    let mut out = vec![n];
    let mut b = n;
    while b > 0 {
        b = from[b];
        out.push(b);
    }
    out.reverse();
    out
}

/// 音の移り変わりだけの短い区切りを、となりの音に入れる
fn tidy(p: &[f64], cuts: Vec<usize>) -> Vec<usize> {
    let mut v = cuts;
    let mean = |a: usize, b: usize| p[a..b].iter().sum::<f64>() / (b - a) as f64;
    let mut i = 0;
    while v.len() > 2 && i + 1 < v.len() {
        let (a, b) = (v[i], v[i + 1]);
        let len = b - a;
        let slope = (p[b - 1] - p[a]).abs() / (len as f64 * STEP);
        // 0.16 秒より短くて、1 秒に 6 半音より速く動き続けている所は、すべり上がり・すべり下がり
        if len < 32 && slope > 6.0 {
            let to_next = i + 2 < v.len();
            let to_prev = i > 0;
            // 動いていく先が後ろの音なら後ろへ
            let next = to_next && (!to_prev || (mean(v[i + 1], v[i + 2]) - p[b - 1]).abs() <= (mean(v[i - 1], v[i]) - p[a]).abs() + 0.5);
            v.remove(if next { i + 1 } else { i });
            i = i.saturating_sub(1);
            continue;
        }
        i += 1;
    }
    // 半音の半分も違わないとなりは、同じ音の、ゆっくりした流れ
    let mut i = 1;
    while i + 1 < v.len() {
        if (mean(v[i - 1], v[i]) - mean(v[i], v[i + 1])).abs() < 0.45 {
            v.remove(i);
        } else {
            i += 1;
        }
    }
    v
}

/// 1 音ずつに分ける。`from`〜`to` は素材の秒で、子音は次の音に付ける
pub fn split(c: &Curve) -> Vec<VoiceNote> {
    let runs = runs(c);
    let loud: Vec<f64> = c.loud.iter().map(|v| *v as f64).collect();
    let top = loud.iter().copied().fold(-120.0, f64::max);
    let mut out: Vec<VoiceNote> = Vec::new();
    // 声の続く所ごとの、前後の子音も入れた範囲
    let mut areas: Vec<(usize, usize)> = Vec::new();
    for (k, &(a, b)) in runs.iter().enumerate() {
        let level = loud[a..b].iter().copied().fold(-120.0, f64::max);
        let floor = (level - 38.0).max(top - 55.0);
        // 前の声との間で、いちばん静かな所より後ろだけ
        let prev = if k > 0 { runs[k - 1].1 } else { 0 };
        let low = (prev..a).min_by(|x, y| loud[*x].total_cmp(&loud[*y])).unwrap_or(a);
        let mut s = a;
        while s > low && a - s < 50 && loud[s - 1] > floor {
            s -= 1;
        }
        let next = runs.get(k + 1).map_or(loud.len(), |r| r.0);
        let low = (b..next).min_by(|x, y| loud[*x].total_cmp(&loud[*y])).unwrap_or(b);
        let mut e = b;
        while e < low.max(b) && e - b < 40 && loud[e] > floor {
            e += 1;
        }
        areas.push((s, e));
    }
    for (&(a, b), &(s, e)) in runs.iter().zip(&areas) {
        let p = line(c, a, b);
        let flat = smooth(&p, 8.0);
        let quiet = smooth(&loud[a..b], 2.0);
        // 言い直した所で必ず区切り、その間を平らな音に分ける
        let mut hard = vec![0];
        hard.extend(dips(&quiet).into_iter().filter(|d| *d >= SHORT && *d + SHORT <= p.len()));
        hard.push(p.len());
        let mut cuts = vec![0];
        for w in hard.windows(2) {
            let part = &flat[w[0]..w[1]];
            let v = tidy(part, cut(part));
            cuts.extend(v[1..].iter().map(|x| x + w[0]));
        }
        for (i, w) in cuts.windows(2).enumerate() {
            let (x, y) = (w[0], w[1]);
            // 移り変わりを除いた、真ん中の高さ
            let edge = (y - x) / 6;
            let found = median(&mut p[x + edge..y - edge].to_vec());
            let from = if i == 0 { s } else { a + x };
            let to = if i + 2 == cuts.len() { e } else { a + y };
            let found = (found * 1000.0).round() / 1000.0;
            out.push(VoiceNote { id: 0, from: secs(from), to: secs(to), found, pitch: found, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false });
        }
    }
    for i in 1..out.len() {
        let end = out[i - 1].to;
        if out[i].from < end {
            out[i].from = end;
        }
    }
    for (i, n) in out.iter_mut().enumerate() {
        n.id = i as u32 + 1;
    }
    out
}

fn secs(i: usize) -> f64 {
    (i as f64 * STEP * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sing::pitch::{tests::{GO, sing}, track};
    use std::f64::consts::PI;

    /// (始まり, 終わり, 高さ) の並びを、間は子音か無音で歌う
    fn song(list: &[(f64, f64, f64)], secs: f64, extra: impl Fn(f64) -> f64, hiss: impl Fn(f64) -> f64) -> Vec<f32> {
        let find = |t: f64| list.iter().find(|n| (n.0..n.1).contains(&t));
        sing(48000, secs, |t| find(t).map(|n| n.2 + extra(t)), |t| if find(t).is_some() { 1.0 } else { hiss(t) })
    }

    fn check(x: &[f32], want: &[(f64, f64, f64)], tol: f64) -> Vec<VoiceNote> {
        let v = split(&track(x, 48000, &GO).unwrap());
        assert_eq!(v.len(), want.len(), "{:#?}", v.iter().map(|n| (n.from, n.to, n.found)).collect::<Vec<_>>());
        for (n, w) in v.iter().zip(want) {
            assert!((n.found - w.2).abs() < 0.2 && (n.from - w.0).abs() < tol && (n.to - w.1).abs() < tol, "{:?} {w:?}", (n.from, n.to, n.found));
        }
        v
    }

    #[test]
    fn connected_and_separate_notes_are_found() {
        // なめらかにつながった音、半音だけ違う音、間の空いた音
        let list = [(0.2, 0.6, 60.0), (0.6, 0.9, 62.0), (0.9, 1.4, 63.0), (1.7, 2.1, 63.0), (2.1, 2.3, 67.0), (2.3, 3.0, 65.0)];
        check(&song(&list, 3.2, |_| 0.0, |_| 0.0), &list, 0.03);
    }

    #[test]
    fn vibrato_and_drift_do_not_split_a_note() {
        let list = [(0.1, 1.6, 64.0), (1.6, 3.0, 66.0)];
        let wave = |t: f64| (2.0 * PI * 5.6 * t).sin() * 0.55 + (2.0 * PI * 0.5 * t).sin() * 0.2;
        check(&song(&list, 3.1, wave, |_| 0.0), &list, 0.06);
    }

    #[test]
    fn consonants_go_with_the_next_note() {
        // 0.12 秒の子音のあとに声。その前は無音
        let list = [(0.3, 0.8, 60.0), (1.12, 1.6, 60.0)];
        let x = song(&list, 1.8, |_| 0.0, |t| if (1.0..1.12).contains(&t) { 0.7 } else { 0.0 });
        let v = split(&track(&x, 48000, &GO).unwrap());
        assert_eq!(v.len(), 2);
        assert!((v[1].from - 1.0).abs() < 0.03 && (v[0].to - 0.8).abs() < 0.03, "{:?}", v.iter().map(|n| (n.from, n.to)).collect::<Vec<_>>());
    }

    #[test]
    fn repeated_notes_are_split_where_the_voice_gets_quiet() {
        let x = sing(48000, 1.6, |_| Some(62.0), |t| 1.0 - 0.75 * (-((t - 0.8) / 0.03).powi(2)).exp());
        let v = split(&track(&x, 48000, &GO).unwrap());
        assert_eq!(v.len(), 2, "{:?}", v.iter().map(|n| (n.from, n.to, n.found)).collect::<Vec<_>>());
        assert!((v[0].to - 0.8).abs() < 0.03);
    }

    #[test]
    fn a_scoop_belongs_to_the_note_it_reaches() {
        // 0.1 秒かけて 3 半音すべり上がる
        let note = |t: f64| if (0.2..1.2).contains(&t) { Some(65.0 - (1.0 - ((t - 0.2) / 0.1).min(1.0)) * 3.0) } else { None };
        let x = sing(48000, 1.4, note, |t| if note(t).is_some() { 1.0 } else { 0.0 });
        let v = split(&track(&x, 48000, &GO).unwrap());
        assert_eq!(v.len(), 1, "{:?}", v.iter().map(|n| (n.from, n.to, n.found)).collect::<Vec<_>>());
        assert!((v[0].found - 65.0).abs() < 0.08);
    }
}

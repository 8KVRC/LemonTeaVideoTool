//! ハモリの並びを決める: 主旋律の 1 音ずつに、調・コード・（分かれば）伴奏で実際に鳴っている音に合う高さを選ぶ。
//!
//! 3 度上などを機械的に付けると、主旋律がコードの外の音を伸ばしている所で、伴奏の音の半音隣に長くとどまって濁る
//! （ラ♭のコードの上のシ♭に、3 度上のレを付ける、など）。次のものを足し合わせて、全体でいちばん自然な並びを選ぶ（動的計画法）。
//!
//! - 決めた幅（3 度など）に近く、主旋律とよく響く
//! - 調の音で、長い音ほど、コードの音・伴奏で鳴っている音
//! - 主旋律と一緒に動く（主旋律が同じ音を続けている間は、ハモリも動かない。大きく跳ばない）

use crate::sing::Part;
use crate::theory::{Chord, Scale, Tonality};

/// ハモリを付ける 1 つの音
#[derive(Clone, Debug)]
pub struct Tone {
    /// 主旋律の高さ
    pub note: u8,
    /// 長さと、前の音からの休み（秒）
    pub len: f64,
    pub rest: f64,
    pub key: Tonality,
    /// 鳴っている間のコードと、長さの割合
    pub chords: Vec<(Chord, f64)>,
    /// 伴奏で鳴っている、12 の音の強さ（ド から。合計 1）
    pub heard: Option<[f64; 12]>,
}

/// 決めた音
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pick {
    pub note: u8,
    /// 伴奏とのぶつかり方（0〜1）。短い音は 0
    pub harsh: f64,
}

/// 高さ `k` の、伴奏とのぶつかり方（0〜1）。短い音は 0
pub fn harsh(t: &Tone, k: i32) -> f64 {
    if t.len < 0.14 {
        return 0.0;
    }
    // 音を聞いて調べたなら、コードの聞き取りより、そちらを信じる
    match &t.heard {
        Some(h) => ((clash(h, k) - 0.1) / 0.4).clamp(0.0, 1.0),
        None => t.chords.iter().map(|(c, w)| if off(c, k) >= 0.7 { *w } else { 0.0 }).sum(),
    }
}

/// 幅の数え方。5 つの音の音階などは、もとの長調・短調で
fn nominal(t: &Tone, part: Part) -> i32 {
    let key = if t.key.scale.steps().len() == 7 { t.key } else { Tonality::new(t.key.tonic, if t.key.scale.is_minor() { Scale::Minor } else { Scale::Major }) };
    key.step(key.nearest(t.note), part.steps()) as i32
}

/// 半音隣の音が、その音より強く鳴っている度合い（−1〜1）
fn clash(h: &[f64; 12], k: i32) -> f64 {
    let at = |k: i32| h[k.rem_euclid(12) as usize];
    let (own, side) = (at(k), at(k - 1).max(at(k + 1)));
    (side - own) / (side + own + 0.02)
}

/// 音 `k` の、コードとのぶつかり方（0 = コードの音）
fn off(c: &Chord, k: i32) -> f64 {
    let has = |k: i32| c.has(k.rem_euclid(12) as u8);
    if has(k) {
        0.0
    } else if has(k - 1) {
        1.0
    } else if has(k + 1) {
        0.75
    } else {
        0.42
    }
}

/// その音だけを見たときの、不自然さ
fn own(t: &Tone, k: i32, first: i32) -> f64 {
    let long = (t.len / 0.2).clamp(0.35, 2.0);
    let gap = (k - t.note as i32).abs();
    let blend = match gap % 12 {
        3 | 4 => 0.0,
        5 => 0.2,
        7..=9 => 0.3,
        0 => 0.9,
        6 => 1.2,
        2 | 10 => 1.8,
        _ => 3.0,
    };
    let inside: f64 = t.chords.iter().filter(|(c, _)| c.has(k as u8)).map(|c| c.1).sum();
    let out = if t.key.has(k as u8) { 0.0 } else if inside > 0.5 { 0.3 } else { 2.2 };
    let chord: f64 = t.chords.iter().map(|(c, w)| off(c, k) * w).sum();
    // 伴奏の音が分かっていれば、コードの聞き取りより、そちらを重く見る。ぶつかる音は強く避けて、鳴っている音は少しだけ選びやすく
    // （鳴っている音ばかりを選ぶと、3 度が減って、響きが薄くなる）
    let fit = t.heard.as_ref().map_or(chord * 2.2, |h| {
        let c = clash(h, k) - 0.1;
        chord * 0.8 + c * if c > 0.0 { 3.0 } else { 0.5 }
    });
    (k - first).abs() as f64 * 0.5 + blend + out + long * fit
}

/// 前の音からの、動き方の不自然さ
fn go(a: &Tone, j: i32, b: &Tone, k: i32) -> f64 {
    let (dm, dk) = (b.note as i32 - a.note as i32, k - j);
    let c = if dm == 0 {
        // コードが変わったら、動いてもよい
        let same = a.chords.last().map(|c| c.0) == b.chords.first().map(|c| c.0);
        if dk == 0 { 0.0 } else if same { 0.9 } else { 0.35 }
    } else {
        let against = if dm * dk < 0 { 0.5 } else { 0.0 };
        against + (dk - dm).abs() as f64 * 0.08 + (dk.abs() - dm.abs().max(5)).max(0) as f64 * 0.25
    };
    // 休みのあとは、つながりが弱い
    c * if b.rest > 0.3 { 0.4 } else { 1.0 }
}

/// 主旋律の並びに付ける、ハモリの並び
pub fn line(v: &[Tone], part: Part) -> Vec<Pick> {
    if v.is_empty() {
        return vec![];
    }
    // 選べる幅（半音）
    let (lo, hi) = match part {
        Part::OctaveUp => (12, 12),
        Part::OctaveDown => (-12, -12),
        Part::FifthUp => (4, 9),
        Part::ThirdUp => (3, 9),
        Part::ThirdDown => (-9, -3),
        Part::FourthDown => (-9, -3),
        Part::SixthDown => (-12, -6),
    };
    let n = (hi - lo + 1) as usize;
    let key = |t: &Tone, i: usize| t.note as i32 + lo + i as i32;
    let own: Vec<Vec<f64>> = v
        .iter()
        .map(|t| {
            let first = nominal(t, part);
            (0..n).map(|i| key(t, i)).map(|k| if n == 1 { 0.0 } else if (0..128).contains(&k) { own(t, k, first) } else { 1e6 }).collect()
        })
        .collect();
    let mut score = own[0].clone();
    let mut back: Vec<Vec<usize>> = Vec::with_capacity(v.len());
    for (i, w) in v.windows(2).enumerate() {
        let best: Vec<(f64, usize)> = (0..n).map(|k| (0..n).map(|j| (score[j] + go(&w[0], key(&w[0], j), &w[1], key(&w[1], k)), j)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap()).collect();
        score = best.iter().zip(&own[i + 1]).map(|(b, o)| b.0 + o).collect();
        back.push(best.into_iter().map(|b| b.1).collect());
    }
    let mut at = (0..n).min_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
    let mut out = vec![0; v.len()];
    for i in (0..v.len()).rev() {
        out[i] = at;
        if i > 0 {
            at = back[i - 1][at];
        }
    }
    v.iter()
        .zip(out)
        .map(|(t, i)| {
            let k = key(t, i).clamp(0, 127);
            Pick { note: k as u8, harsh: harsh(t, k) }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tones(key: Tonality, v: &[(u8, f64, &str)]) -> Vec<Tone> {
        v.iter().map(|(n, len, c)| Tone { note: *n, len: *len, rest: 0.0, key, chords: Chord::parse(c).map(|c| (c, 1.0)).into_iter().collect(), heard: None }).collect()
    }

    fn of(key: Tonality, part: Part, v: &[(u8, f64, &str)]) -> Vec<u8> {
        line(&tones(key, v), part).iter().map(|p| p.note).collect()
    }

    #[test]
    fn chord_tones_get_the_next_chord_tone() {
        let c = Tonality::new(0, Scale::Major);
        assert_eq!(of(c, Part::ThirdUp, &[(64, 0.4, "C"), (67, 0.4, "C"), (72, 0.4, "C")]), [67, 72, 76]);
        assert_eq!(of(c, Part::ThirdDown, &[(64, 0.4, "C"), (67, 0.4, "C"), (72, 0.4, "C")]), [60, 64, 67]);
        assert_eq!(of(c, Part::OctaveDown, &[(64, 0.4, "C"), (61, 0.4, "C")]), [52, 49]);
        // 通り過ぎる短い音は、一緒に動く
        assert_eq!(of(c, Part::ThirdUp, &[(60, 0.3, "C"), (62, 0.1, "C"), (64, 0.3, "C")]), [64, 65, 67]);
        // コードがなければ、調の 3 度
        assert_eq!(of(c, Part::ThirdUp, &[(60, 0.3, ""), (62, 0.3, ""), (64, 0.3, "")]), [64, 65, 67]);
        // 二次ドミナントでは、調の外でも、コードの音
        assert_eq!(of(c, Part::ThirdUp, &[(64, 0.4, "E7")]), [68]);
    }

    #[test]
    fn a_long_note_outside_the_chord_does_not_clash() {
        let e = Tonality::new(3, Scale::Major);
        // ラ♭のコードの上でシ♭を伸ばす: 3 度上のレは、ミ♭の半音下で濁る → ミ♭。下も、ラ♭の半音下のソにはしない
        assert_eq!(of(e, Part::ThirdUp, &[(70, 0.4, "Ab")]), [75]);
        let down = of(e, Part::ThirdDown, &[(70, 0.4, "Ab")])[0];
        assert!([63, 65].contains(&down), "{down}");
        // ラ♭M7 なら、ソはコードの音
        assert_eq!(of(e, Part::ThirdDown, &[(70, 0.4, "AbM7")]), [67]);
        // コードの聞き取りが違っていても、伴奏で鳴っている音に従う
        let mut t = tones(e, &[(70, 0.4, "Bb")]);
        assert_eq!(line(&t, Part::ThirdUp)[0].note, 74);
        let mut h = [0.0; 12];
        (h[8], h[0], h[3], h[7]) = (0.4, 0.25, 0.3, 0.05);
        t[0].heard = Some(h);
        let p = line(&t, Part::ThirdUp)[0];
        assert!(p.note == 75 && p.harsh == 0.0, "{p:?}");
    }

    #[test]
    fn repeated_notes_stay() {
        let c = Tonality::new(0, Scale::Major);
        let v = of(c, Part::ThirdUp, &[(67, 0.2, "C"), (67, 0.2, "C"), (67, 0.1, "C"), (69, 0.1, "C"), (67, 0.3, "C")]);
        assert!(v[0] == v[1] && v[1] == v[2] && v[2] == v[4], "{v:?}");
    }
}

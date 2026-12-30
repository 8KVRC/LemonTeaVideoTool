//! 歌の 1 音ずつの高さから、本来歌おうとした音を推定する。
//!
//! 人の歌の高さは、半音の間で揺れる（30〜40 セント外れることも珍しくない）ので、近い半音に丸めるだけだと、隣の音になりやすい。
//! 次の 3 つを合わせて、全体でいちばん自然な並びを選ぶ（動的計画法）。
//!
//! - 調の音と、鳴っているコードの音になりやすい
//! - 歌い手の高さのずれ（全体に低い、など）は、急には変わらない
//! - 長い音ほど、聞こえた高さが当てになる

use crate::model::{Clip, Song, Voice};
use crate::theory::{Chord, Tonality};

/// 1 つの音
#[derive(Clone, Copy, Debug)]
pub struct Sung {
    /// 聞こえる高さ（MIDI の番号。小数はセント）
    pub pitch: f64,
    /// 長さと、前の音からの休み（秒）
    pub len: f64,
    pub rest: f64,
    pub key: Tonality,
    pub chord: Option<Chord>,
    /// 人が決めた高さ（いちばん近い半音のまま）
    pub fixed: bool,
}

/// ずれの刻み（半音）
const STEP: f64 = 0.1;
const SPAN: i32 = 5;
/// 調にもコードにもない音の、選びにくさ
const OUT: f64 = 4.0;
/// 候補の音の数
const NOTES: usize = 4;

/// 推定した音
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub note: u8,
    /// 自信（0〜1）。ほかの音だったとしても同じくらい自然なら、0 に近い
    pub sure: f64,
}

/// それぞれの、本来の音
pub fn aims(v: &[Sung]) -> Vec<Aim> {
    const D: usize = (SPAN * 2 + 1) as usize;
    type Row = [[f64; D]; NOTES];
    let drift = |d: usize| (d as i32 - SPAN) as f64 * STEP;
    let note = |s: &Sung, k: usize| s.pitch.floor() - 1.0 + k as f64;
    // その音・そのずれだったときの、不自然さ
    let own = |s: &Sung| -> Row {
        std::array::from_fn(|k| {
            let n = note(s, k);
            if !(0.0..=127.0).contains(&n) {
                return [1e9; D];
            }
            if s.fixed {
                return [if n == s.pitch.round() { 0.0 } else { 1e9 }; D];
            }
            let wide = (0.24f64.powi(2) + (0.03 / s.len.max(0.03)).powi(2)).sqrt();
            // 調にない音は、コードの音のとき (二次ドミナントなど) を除いて、めったに歌わない
            let mut c = if s.key.has(n as u8) { 0.0 } else if s.chord.is_some_and(|c| c.has(n as u8)) { 1.0 } else { OUT };
            if let Some(x) = s.chord {
                if x.has(n as u8) {
                    c -= 0.6;
                } else if s.len > 0.3 && n > 0.0 && x.has(n as u8 - 1) {
                    // コードの音の半音上に、長くとどまることは少ない
                    c += 0.6;
                }
            }
            std::array::from_fn(|d| c + ((s.pitch - n - drift(d)) / wide).powi(2) / 2.0 + (drift(d) / 0.4).powi(2) / 2.0)
        })
    };
    // 隣の音へ移るときの、いちばん自然な続き方。`a` は前の音、`b` は後の音（どちら向きにも使う）
    let step = |from: &Row, a: &Sung, b: &Sung, rest: f64| -> Row {
        // ずれは、休みのあとだと変わりやすい
        let loose = 0.07 + 0.1 * rest.clamp(0.0, 2.0);
        // ずれの変わり方だけを先に済ませる
        let slid: Row = std::array::from_fn(|k| std::array::from_fn(|d| (0..D).map(|e| from[k][e] + ((drift(d) - drift(e)) / loose).powi(2) / 2.0).fold(f64::MAX, f64::min)));
        // 大きく跳ぶ音は、少しだけ選びにくく
        std::array::from_fn(|k| std::array::from_fn(|d| (0..NOTES).map(|j| slid[j][d] + (note(b, k) - note(a, j)).abs() * 0.035).fold(f64::MAX, f64::min)))
    };
    let add = |a: &Row, b: &Row| -> Row { std::array::from_fn(|k| std::array::from_fn(|d| a[k][d] + b[k][d])) };
    let n = v.len();
    if n == 0 {
        return vec![];
    }
    let own: Vec<Row> = v.iter().map(own).collect();
    // 頭からと、終わりからの、いちばん自然な続き方の点。2 つを足すと、「その音だったとき」の曲全体の点になる
    let mut head: Vec<Row> = vec![own[0]];
    for i in 1..n {
        let r = add(&step(&head[i - 1], &v[i - 1], &v[i], v[i].rest), &own[i]);
        head.push(r);
    }
    let mut tail: Vec<Row> = vec![[[0.0; D]; NOTES]; n];
    for i in (0..n - 1).rev() {
        tail[i] = step(&add(&tail[i + 1], &own[i + 1]), &v[i + 1], &v[i], v[i + 1].rest);
    }
    (0..n)
        .map(|i| {
            let all = add(&head[i], &tail[i]);
            let mut c: Vec<(f64, usize)> = all.iter().enumerate().map(|(k, r)| (r.iter().copied().fold(f64::MAX, f64::min), k)).collect();
            c.sort_by(|a, b| a.0.total_cmp(&b.0));
            Aim { note: note(&v[i], c[0].1).clamp(0.0, 127.0) as u8, sure: 1.0 - (-(c[1].0 - c[0].0)).exp() }
        })
        .collect()
}

/// クリップの歌の、1 音ずつの本来の音（`voice.notes` と同じ並び。クリップ全体の高さの変更も含めた、鳴る高さで）
pub fn of_clip(song: &Song, clip: &Clip, voice: &Voice) -> Vec<Aim> {
    let Some(a) = clip.as_audio() else { return vec![] };
    let map = song.map();
    let mut end = f64::MIN;
    let v: Vec<Sung> = voice
        .notes
        .iter()
        .map(|n| {
            let t = a.tick_of(clip.at, &map, (n.start() + n.end()) / 2.0).max(0.0) as i64;
            let rest = (n.from - end).max(0.0);
            end = n.to;
            Sung { pitch: n.pitch + a.pitch, len: (n.to - n.from) * n.scale, rest, key: song.key_at(t), chord: song.chord_at(t), fixed: (n.pitch - n.found).abs() > 0.02 && (n.pitch + a.pitch - (n.pitch + a.pitch).round()).abs() < 0.08 }
        })
        .collect();
    aims(&v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::Scale;

    /// 決まった並びの乱数（およそ正規分布）
    struct Dice(u32);
    impl Dice {
        fn next(&mut self) -> f64 {
            (0..12).map(|_| { self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223); (self.0 >> 8) as f64 / (1 << 24) as f64 }).sum::<f64>() - 6.0
        }
    }

    /// 外れた歌を作って、(近い半音に丸めたとき, 推定したとき) の当たる割合
    fn hits(spread: f64, drift: f64, chords: bool) -> (f64, f64) {
        let key = Tonality::new(3, Scale::Major);
        let mut r = Dice(7);
        let list: Vec<Chord> = ["Ab", "Bb", "Gm", "Cm"].iter().map(|c| Chord::parse(c).unwrap()).collect();
        let (mut truth, mut v) = (Vec::new(), Vec::new());
        let mut k = 65u8;
        let mut off = drift;
        for i in 0..400 {
            let chord = list[i / 8 % 4];
            k = key.step(key.nearest(k), [0, 1, -1, 2, -2, 1, -1, 0, 3, -3][(r.next().abs() * 7.0) as usize % 10]).clamp(58, 77);
            // 拍の頭では、コードの音になりやすい
            if i % 4 == 0 { k = chord.nearest(k); }
            off += r.next() * 0.03 - (off - drift) * 0.05;
            let len = 0.12 + (r.next().abs() * 0.15).min(0.6);
            truth.push(k);
            v.push(Sung { pitch: k as f64 + off + r.next() * spread, len, rest: if i % 16 == 0 { 0.5 } else { 0.0 }, key, chord: chords.then_some(chord), fixed: false });
        }
        let a = aims(&v);
        let rate = |f: &dyn Fn(usize) -> bool| (0..v.len()).filter(|i| f(*i)).count() as f64 / v.len() as f64;
        let sure: Vec<usize> = (0..v.len()).filter(|i| a[*i].sure > 0.8).collect();
        let good = sure.iter().filter(|i| a[**i].note == truth[**i]).count() as f64 / sure.len().max(1) as f64;
        println!("  自信のある音 {:.0}%、そのうち当たり {good:.3}", 100.0 * sure.len() as f64 / v.len() as f64);
        assert!(good > 0.93, "{good}");
        (rate(&|i| v[i].pitch.round() as u8 == truth[i]), rate(&|i| a[i].note == truth[i]))
    }

    #[test]
    fn the_note_meant_is_found_from_unsteady_singing() {
        for (spread, drift, chords, want) in [(0.1, 0.0, false, 0.995), (0.25, -0.25, false, 0.97), (0.25, -0.25, true, 0.97), (0.35, 0.3, true, 0.87)] {
            let (near, found) = hits(spread, drift, chords);
            println!("外れ {spread} 全体のずれ {drift} コード {chords}: 丸めるだけ {near:.3} → 推定 {found:.3}");
            assert!(found >= want && found >= near, "{near} {found}");
        }
    }

    #[test]
    fn notes_set_by_hand_are_kept() {
        let key = Tonality::new(0, Scale::Major);
        let s = |pitch, fixed| Sung { pitch, len: 0.4, rest: 0.0, key, chord: None, fixed };
        // ハ長調にない音でも、人が決めたものは変えない
        assert_eq!(aims(&[s(60.0, false), s(61.0, true), s(62.4, false)]).iter().map(|a| a.note).collect::<Vec<_>>(), [60, 61, 62]);
        // ちょうど真ん中の音は、自信がない
        assert!(aims(&[s(64.5, false)])[0].sure < 0.6 && aims(&[s(64.02, false)])[0].sure > 0.9, "{:?} {:?}", aims(&[s(64.5, false)]), aims(&[s(64.02, false)]));
        assert!(aims(&[]).is_empty());
    }
}

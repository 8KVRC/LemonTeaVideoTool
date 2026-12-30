//! ドラムのマス目: 行の並びと、よくあるパターン・はね・ばらつき・小節の写し。音は鳴らさず、音符の並びだけを作る。

use crate::backing::{self, Style};
use crate::edit::NoteChange;
use crate::{Note, TICKS, Tick, TimeMap};

/// いつも出す行（上から）
pub const KIT: [u8; 11] = [49, 51, 46, 42, 50, 47, 43, 39, 37, 38, 36];

/// GM のドラムの行の並び（上から）: 小物・シンバル・ハイハット・タム・スネアの仲間・キック
const ORDER: [u8; 47] = [
    81, 80, 79, 78, 77, 76, 75, 74, 73, 72, 71, 70, 69, 68, 67, 66, 65, 64, 63, 62, 61, 60, 58, 56, 54, // 小物
    52, 55, 57, 49, 53, 59, 51, // シンバル
    46, 44, 42, // ハイハット
    50, 48, 47, 45, 43, 41, // タム
    39, 37, 40, 38, 35, 36,
];

/// 上から何番目に置くか。GM にない鍵は、いちばん上に高い順
fn rank(key: u8) -> usize {
    ORDER.iter().position(|k| *k == key).map_or(255 - key as usize, |i| 256 + i)
}

/// マス目の行（上から）: いつも出すもの・使っている鍵・足したもの
pub fn rows(used: impl IntoIterator<Item = u8>, more: &[u8]) -> Vec<u8> {
    let mut v: Vec<u8> = KIT.iter().copied().chain(used).chain(more.iter().copied()).collect();
    v.sort_by_key(|k| rank(*k));
    v.dedup();
    v
}

/// 足せる行（まだ出ていない、GM のドラム。上から）
pub fn others(rows: &[u8]) -> Vec<u8> {
    ORDER.iter().rev().copied().filter(|k| !rows.contains(k)).collect()
}

/// 時刻 `t` の音が入るマスの頭。少し早い音・はねて遅れた音も、もとのマスに入れる
pub fn cell(map: &TimeMap, t: Tick, step: Tick) -> Tick {
    let near = t.max(0) + step * 3 / 10;
    let (a, b) = map.bar_of(t.max(0));
    // 小節の頭より少し早い音は、次の小節の頭のマス
    if near >= b { b } else { a + (near - a).max(0) / step.max(1) * step.max(1) }
}

/// 曲の感じ `s` のドラムのパターンを、`[from, to)` の小節に（曲の頭からの時刻）。`energy` は 0 = 静か・1 = ふつう・2 = 盛り上がる。
/// `fill` なら、最後の小節の終わりの 2 拍を、おかずにする
pub fn pattern(map: &TimeMap, s: &Style, energy: usize, from: Tick, to: Tick, fill: bool, seed: u64) -> Vec<Note> {
    let mut v: Vec<Note> = backing::beat(map, s, energy.min(2), from, to, fill, seed).into_iter().filter(|n| (from..to).contains(&n.at)).collect();
    v.sort_by_key(|n| (n.at, n.key));
    v
}

/// はね方をそろえる: 8 分（`eighth`）か 16 分の裏を、`amount`（0 = まっすぐ、1 = 3 連符）だけ遅らせる。前にはねさせたものは、もとの位置から数え直す。
/// 16 分のマスから離れた音（32 分の連打など）は動かさない。`base` はクリップの頭
pub fn swing(map: &TimeMap, base: Tick, notes: &[Note], eighth: bool, amount: f64) -> Vec<NoteChange> {
    let step = TICKS / 4;
    let amount = amount.clamp(0.0, 1.0);
    let of = |n: &Note| (cell(map, base + n.at, step), n.key);
    let mut count = std::collections::HashMap::new();
    notes.iter().for_each(|n| *count.entry(of(n)).or_insert(0) += 1);
    notes
        .iter()
        .filter_map(|n| {
            let (c, _) = of(n);
            let i = (c - map.bar_of(c).0) / step;
            // 表のマスは、ばらつきの分だけ。裏のマスは、はねている分も
            let far = base + n.at - c;
            if count[&of(n)] > 1 || far > if i % 2 == 0 && i % 4 != 2 { step / 8 } else { step * 3 / 4 } {
                return None;
            }
            let late = match (eighth, i % 4) {
                (true, 2) => step as f64 * 2.0 / 3.0,
                (true, 3) | (false, 1 | 3) => step as f64 / 3.0,
                _ => 0.0,
            };
            Some(NoteChange { id: n.id, at: Some((c + (late * amount).round() as Tick - base).max(0)), ..Default::default() })
        })
        .collect()
}

/// 人が叩いたように、時刻と強さを少しだけばらつかせる（`seed` が同じなら、同じ結果）
pub fn loosen(notes: &[Note], seed: u64) -> Vec<NoteChange> {
    let mut w = backing::Wobble::new(seed);
    notes
        .iter()
        .map(|n| {
            let (t, v) = (w.next() + w.next(), w.next() * 9.0);
            NoteChange { id: n.id, at: Some((n.at + (t * 0.5 * TICKS as f64 / 60.0) as Tick).max(0)), vel: Some((n.vel as f64 + v).round().clamp(1.0, 127.0) as u8), ..Default::default() }
        })
        .collect()
}

/// `bar` の入っている小節を、その後ろから `[.., end)` の終わりまで写す。返すのは（消す音符, 足す音符）。どちらも、クリップの頭 `base` からの時刻
pub fn copy_bar(map: &TimeMap, base: Tick, end: Tick, notes: &[Note], bar: Tick) -> (Vec<u32>, Vec<Note>) {
    let (a, b) = map.bar_of(bar);
    // 小節の頭より少し早い音も、その小節のもの
    let early = TICKS / 24;
    let of = |n: &Note| base + n.at + early;
    let src: Vec<&Note> = notes.iter().filter(|n| (a..b).contains(&of(n))).collect();
    let gone = notes.iter().filter(|n| of(n) >= b).map(|n| n.id).collect();
    let mut add = Vec::new();
    let mut at = b;
    while at < end {
        let next = map.bar_of(at).1;
        add.extend(src.iter().map(|n| Note { id: 0, at: n.at + at - a, ..(*n).clone() }).filter(|n| base + n.at < end.min(next)));
        at = next;
    }
    (gone, add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{Meter, Tempo};

    fn map() -> TimeMap {
        TimeMap::new(&[Tempo { at: 0, bpm: 120.0, ramp: false }], &[Meter { bar: 0, num: 4, den: 4 }, Meter { bar: 2, num: 3, den: 4 }])
    }

    #[test]
    fn rows_keep_the_usual_order() {
        // キックがいちばん下、足した小物は上、GM にない鍵はいちばん上
        let v = rows([36, 38, 44, 20], &[70]);
        assert_eq!(v, [20, 70, 49, 51, 46, 44, 42, 50, 47, 43, 39, 37, 38, 36]);
        assert_eq!(rows([], &[]), KIT);
        assert!(!others(&v).contains(&70) && others(&v).contains(&56) && others(&KIT).len() == 47 - 11);
        let mut all = ORDER.to_vec();
        all.sort_unstable();
        assert_eq!(all, (35..=81).collect::<Vec<u8>>());
    }

    #[test]
    fn early_and_late_hits_stay_in_their_cell() {
        let (m, s) = (map(), TICKS / 4);
        for (t, want) in [(0, 0), (s - 100, s), (s + 320, s), (s * 2 - 1, s * 2), (TICKS * 4 - 60, TICKS * 4), (TICKS * 4 + 10, TICKS * 4), (s / 2, 0)] {
            assert_eq!(cell(&m, t, s), want, "{t}");
        }
    }

    #[test]
    fn patterns_fill_only_their_bars() {
        let m = map();
        let s = backing::style("pop").unwrap();
        let v = pattern(&m, s, 1, TICKS * 4, TICKS * 11, true, 3);
        assert!(v.iter().all(|n| (TICKS * 4..TICKS * 11).contains(&n.at)) && v.iter().any(|n| n.key == 36));
        // 最後の 2 拍は、おかず（スネアが増える）
        let snares = |a: i64, b: i64| v.iter().filter(|n| n.key == 38 && (TICKS * a..TICKS * b).contains(&n.at)).count();
        assert!(snares(9, 11) > snares(5, 7), "{} {}", snares(9, 11), snares(5, 7));
        assert_eq!(pattern(&m, s, 1, TICKS * 4, TICKS * 11, true, 3), v);
        assert!(pattern(&m, s, 9, 0, TICKS * 4, false, 1).len() > 8);
    }

    #[test]
    fn swing_moves_only_the_back_beats() {
        let (m, s) = (map(), TICKS / 4);
        // 16 分がずっと続くハイハット（少しばらついている）
        let v: Vec<Note> = (0..16).map(|i| Note { id: i + 1, ..Note::new(s * i as Tick + if i % 3 == 0 { -40 } else { 15 }, 100, 42, 90) }).collect();
        let at = |v: &[Note], eighth: bool, a: f64| swing(&m, 0, v, eighth, a).iter().map(|c| c.at.unwrap()).collect::<Vec<_>>();
        assert_eq!(at(&v, false, 0.0), (0..16).map(|i| s * i).collect::<Vec<_>>());
        assert_eq!(at(&v, false, 1.0), (0..16).map(|i| s * i + if i % 2 == 1 { s / 3 } else { 0 }).collect::<Vec<_>>());
        let eight = at(&v, true, 1.0);
        assert_eq!(eight, (0..16).map(|i| s * i + [0, 0, s * 2 / 3, s / 3][i as usize % 4]).collect::<Vec<_>>());
        // はねたものを、もう一度はねさせても動かず、まっすぐに戻せる
        for (list, eighth) in [(at(&v, false, 1.0), false), (eight, true)] {
            let w: Vec<Note> = v.iter().zip(&list).map(|(n, at)| Note { at: *at, ..n.clone() }).collect();
            assert_eq!(at(&w, eighth, 1.0), list);
            assert_eq!(at(&w, eighth, 0.0), (0..16).map(|i| s * i).collect::<Vec<_>>());
        }
        // 32 分の連打は、動かさない
        let roll: Vec<Note> = (0..8).map(|i| Note { id: i + 1, ..Note::new(s / 2 * i as Tick, 60, 38, 90) }).collect();
        assert!(swing(&m, 0, &roll, false, 1.0).is_empty());
    }

    #[test]
    fn loose_hits_stay_close() {
        let v: Vec<Note> = (0..64).map(|i| Note { id: i + 1, ..Note::new(960 * i as Tick, 100, 42, 90) }).collect();
        let c = loosen(&v, 5);
        assert!(c.iter().zip(&v).all(|(c, n)| (c.at.unwrap() - n.at).abs() <= TICKS / 60 && (c.vel.unwrap() as i32 - 90).abs() <= 9));
        assert!(c.iter().zip(&v).filter(|(c, n)| c.at.unwrap() != n.at).count() > 40);
        assert_eq!(c.iter().map(|c| c.at).collect::<Vec<_>>(), loosen(&v, 5).iter().map(|c| c.at).collect::<Vec<_>>());
    }

    /// 1 小節目を、最後まで写す（途中で拍子が短くなった小節では、入る分だけ）
    #[test]
    fn a_bar_is_copied_to_the_end() {
        let m = map();
        let n = |id: u32, at: Tick, key: u8| Note { id, ..Note::new(at, 100, key, 90) };
        let base = 0;
        let v = [n(1, 0, 36), n(2, TICKS * 3 + 480, 38), n(3, TICKS * 5, 42), n(4, TICKS * 4 - 20, 49)];
        let (gone, add) = copy_bar(&m, base, TICKS * 11, &v, 100);
        // 2 小節目の頭より少し早いシンバルは、2 小節目のもの
        assert_eq!(gone, [3, 4]);
        assert_eq!(add.iter().map(|n| (n.at, n.key)).collect::<Vec<_>>(), [(TICKS * 4, 36), (TICKS * 7 + 480, 38), (TICKS * 8, 36)]);
    }
}

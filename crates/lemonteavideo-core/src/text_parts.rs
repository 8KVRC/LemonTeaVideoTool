//! 文字の要素（`TextStyle::parts`。色だけを変えた字のまとまり）の計算: 重なりの整理・文字を変えたときのずらし・字の出し入れ・
//! 一部だけを描くときの切り出し。離れた字も 1 つの要素にでき、色のキーフレーム（`Param::TextPart`）は要素ごとに打つ。
//! 字の番号は文字全体の中の番号（0 から。改行も 1 文字。Unicode の符号位置で数える）

use crate::project::TextPart;

/// 空いている番号（1 から）
pub fn free_id(parts: &[TextPart]) -> u16 {
    (1..=u16::MAX).find(|i| parts.iter().all(|p| p.id != *i)).unwrap_or(u16::MAX)
}

/// 要素を整える: 番号のないもの・重なる番号に空いている番号を付け、範囲を文字の長さ `len` に収めて前から順に並べ、
/// 1 つの字は 1 つの要素だけにする（重なる所は後ろの要素が勝つ）。下線は先に書いた 1 つの要素だけ。字のない要素も残す
pub fn normalize(parts: &mut [TextPart], len: usize) {
    for i in 0..parts.len() {
        if parts[i].id == 0 || parts[..i].iter().any(|p| p.id == parts[i].id) {
            parts[i].id = 0;
            parts[i].id = free_id(parts);
        }
    }
    let mut lined = false;
    for p in parts.iter_mut() {
        p.underline &= !lined;
        lined |= p.underline;
    }
    // 1 文字ずつ、どの要素かを決めてから、続く所をまとめる
    let mut of: Vec<usize> = vec![usize::MAX; len];
    for (i, p) in parts.iter().enumerate() {
        for [a, b] in &p.ranges {
            if a < b && *a < len {
                of[*a..(*b).min(len)].fill(i);
            }
        }
    }
    for (i, p) in parts.iter_mut().enumerate() {
        p.ranges = runs(&of, i);
    }
}

/// `of` の中の、`i` が続く所
fn runs(of: &[usize], i: usize) -> Vec<[usize; 2]> {
    let mut out: Vec<[usize; 2]> = Vec::new();
    for (k, _) in of.iter().enumerate().filter(|(_, v)| **v == i) {
        match out.last_mut() {
            Some(r) if r[1] == k => r[1] = k + 1,
            _ => out.push([k, k + 1]),
        }
    }
    out
}

/// 文字を `old` から `new` に変えたときの要素。前と後ろの同じ所は元の要素のまま、間で変わった所は、
/// 打ち足した字なら前の字の要素に、置き換えた字なら置き換えた所の頭の字の要素に入れる（ワープロと同じ）。
/// 前後に同じ所が 1 文字もなければ別の文字とみなし、字のない要素にする（要素の色・キーフレームは残る）
pub fn follow(parts: &[TextPart], old: &str, new: &str) -> Vec<TextPart> {
    let mut out = parts.to_vec();
    if parts.is_empty() || old == new {
        return out;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - head;
    let tail = a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    // 変わった所: 元の head..cut が、新しい head..put になった
    let (cut, put) = (a.len() - tail, b.len() - tail);
    for p in &mut out {
        if head + tail == 0 {
            p.ranges.clear();
            continue;
        }
        for [start, end] in &mut p.ranges {
            *start = if *start >= cut {
                // 文字の頭に打ち足した字は、次の字の要素に
                if cut == 0 && *start == 0 { 0 } else { *start - cut + put }
            } else if *start <= head {
                *start
            } else {
                put
            };
            *end = if *end >= cut {
                *end - cut + put
            } else if *end <= head {
                *end
            } else {
                put
            };
        }
    }
    normalize(&mut out, b.len());
    out
}

/// `start`〜`end` の字を要素 `id` に入れる（ほかの要素からは抜く）。`id` が None ならどの要素からも抜く（文字の色に戻る）
pub fn assign(parts: &mut [TextPart], start: usize, end: usize, id: Option<u16>) {
    if start >= end {
        return;
    }
    for p in parts.iter_mut() {
        p.ranges = p.ranges.iter().flat_map(|[a, b]| [[*a, (*b).min(start)], [(*a).max(end), *b]]).filter(|[a, b]| a < b).collect();
        if Some(p.id) == id {
            p.ranges.push([start, end]);
            p.ranges.sort();
            // 隣り合う範囲はつなげる
            let mut joined: Vec<[usize; 2]> = Vec::with_capacity(p.ranges.len());
            for r in p.ranges.drain(..) {
                match joined.last_mut() {
                    Some(l) if l[1] >= r[0] => l[1] = l[1].max(r[1]),
                    _ => joined.push(r),
                }
            }
            p.ranges = joined;
        }
    }
}

/// `start`〜`end` の字だけの新しい要素を作り、その番号を返す
pub fn add(parts: &mut Vec<TextPart>, start: usize, end: usize, color: String) -> u16 {
    let id = free_id(parts);
    parts.push(TextPart { id, color, ..Default::default() });
    assign(parts, start, end, Some(id));
    id
}

/// `i` 番目の字の要素（どの要素でもなければ None）
pub fn part_at(parts: &[TextPart], i: usize) -> Option<&TextPart> {
    parts.iter().rev().find(|p| p.ranges.iter().any(|[a, b]| *a <= i && i < *b))
}

/// `start` 番目から `len` 文字だけを描くときの要素（範囲はその中の番号）
pub fn slice(parts: &[TextPart], start: usize, len: usize) -> Vec<TextPart> {
    let cut = |r: &[usize; 2]| (r[0] < start + len && r[1] > start).then(|| [r[0].max(start) - start, r[1].min(start + len) - start]);
    parts.iter().map(|p| TextPart { ranges: p.ranges.iter().filter_map(cut).collect(), ..p.clone() }).collect()
}

/// 要素の字を並べた見出し（離れた所は空白で区切る。改行は空白に）
pub fn sample(part: &TextPart, text: &str) -> String {
    let chars: Vec<char> = text.chars().map(|c| if c == '\n' { ' ' } else { c }).collect();
    let pieces: Vec<String> = part.ranges.iter().filter_map(|[a, b]| chars.get(*a..(*b).min(chars.len()))).map(|c| c.iter().collect()).collect();
    pieces.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(id: u16, ranges: &[[usize; 2]]) -> TextPart {
        TextPart { id, color: format!("c{id}"), ranges: ranges.to_vec(), ..Default::default() }
    }

    /// 1 文字ずつの要素の番号（どの要素でもない字は `.`）
    fn show(parts: &[TextPart], text: &str) -> String {
        (0..text.chars().count()).map(|i| part_at(parts, i).map_or(".".into(), |p| p.id.to_string())).collect()
    }

    #[test]
    fn overlaps_are_flattened() {
        let mut v = vec![part(1, &[[0, 6], [7, 7]]), part(2, &[[2, 4], [30, 40]]), part(3, &[[5, 99]])];
        normalize(&mut v, 8);
        assert_eq!(v, [part(1, &[[0, 2], [4, 5]]), part(2, &[[2, 4]]), part(3, &[[5, 8]])]);
        // 同じ要素の中の重なり・逆順・隣り合いは 1 つに。字のない要素は残す
        let mut v = vec![part(4, &[[3, 5], [0, 1], [4, 6], [1, 2]]), part(9, &[])];
        normalize(&mut v, 9);
        assert_eq!(v, [part(4, &[[0, 2], [3, 6]]), part(9, &[])]);
    }

    /// 番号のない要素・重なる番号には空いている番号を付け、下線は 1 つの要素だけにする
    #[test]
    fn ids_and_the_underline_are_unique() {
        let line = |id| TextPart { id, underline: true, ..Default::default() };
        let mut v = vec![line(0), line(2), line(2), line(1), line(0)];
        normalize(&mut v, 3);
        assert_eq!(v.iter().map(|p| p.id).collect::<Vec<_>>(), [3, 2, 4, 1, 5]);
        assert_eq!(v.iter().map(|p| p.underline).collect::<Vec<_>>(), [true, false, false, false, false]);
    }

    #[test]
    fn parts_follow_edits() {
        let old = "aaBBBcc";
        let v = vec![part(1, &[[2, 5]]), part(2, &[[5, 7]])];
        let t = |new: &str| show(&follow(&v, old, new), new);
        assert_eq!(show(&v, old), "..11122");
        // 間・終わりに打ち足した字は前の字の要素
        assert_eq!(t("aaBBQBcc"), "..111122");
        assert_eq!(t("aaBBBQcc"), "..111122");
        assert_eq!(t("aaBBBccQ"), "..111222");
        assert_eq!(t("aaQBBBcc"), "...11122");
        // 消す
        assert_eq!(t("aaBcc"), "..122");
        assert_eq!(t("aacc"), "..22");
        assert_eq!(t("aa"), "..");
        // 置き換え: 置き換えた所の頭の字の要素
        assert_eq!(t("aaQQcc"), "..1122");
        assert_eq!(t("aaBBQQQQc"), "..1111112");
        assert_eq!(t("aQQQQQBcc"), "......122");
        // 別の文字にした: 字はなくなるが、要素（色）は残る
        assert_eq!(t("QQQ"), "...");
        assert_eq!(follow(&v, old, "QQQ"), [part(1, &[]), part(2, &[])]);
        assert_eq!(t(""), "");
        // 頭に要素があるとき、頭に打ち足した字も同じ要素
        assert_eq!(show(&follow(&[part(1, &[[0, 2]])], "ab", "Qab"), "Qab"), "111");
        // 離れた所にある要素も、それぞれずれる
        assert_eq!(show(&follow(&[part(1, &[[0, 1], [3, 4]]), part(2, &[[1, 3]])], "/ab/", "/aXXb/"), "/aXXb/"), "122221");
    }

    #[test]
    fn chars_move_between_parts() {
        let text = "0123456789";
        let mut v = Vec::new();
        assert_eq!(add(&mut v, 2, 8, "a".into()), 1);
        assert_eq!(show(&v, text), "..111111..");
        assert_eq!(add(&mut v, 4, 6, "b".into()), 2);
        assert_eq!(show(&v, text), "..112211..");
        // 離れた字も同じ要素に
        assign(&mut v, 9, 10, Some(2));
        assert_eq!(show(&v, text), "..112211.2");
        assert_eq!(v[1].ranges, [[4, 6], [9, 10]]);
        // 戻すと 1 つの範囲につながる
        assign(&mut v, 4, 6, Some(1));
        assert_eq!((v[0].ranges.clone(), v[1].ranges.clone()), (vec![[2, 8]], vec![[9, 10]]));
        assign(&mut v, 0, 3, None);
        assign(&mut v, 5, 6, None);
        assign(&mut v, 3, 3, Some(2));
        assert_eq!(show(&v, text), "...11.11.2");
        assign(&mut v, 0, 10, None);
        assert_eq!(show(&v, text), "..........");
        // 消した番号は、次に作る要素に使う
        v.remove(0);
        assert_eq!(add(&mut v, 0, 1, "c".into()), 1);
    }

    #[test]
    fn slices_and_samples() {
        let v = vec![part(1, &[[0, 3], [8, 9]]), TextPart { underline: true, ..part(2, &[[5, 8]]) }];
        assert_eq!(slice(&v, 2, 4), [part(1, &[[0, 1]]), TextPart { underline: true, ..part(2, &[[3, 4]]) }]);
        assert!(slice(&v, 3, 2).iter().all(|p| p.ranges.is_empty()), "字はなくても下線の色は要るので、要素は残す");
        assert_eq!(sample(&v[0], "abc\ndefgh"), "abc h");
        assert_eq!(sample(&v[1], "ab\nd\nef\nh"), "ef ");
        assert_eq!(sample(&part(1, &[[2, 99]]), "あいうえ"), "うえ");
        assert_eq!(sample(&part(1, &[[7, 9]]), "あい"), "");
    }
}

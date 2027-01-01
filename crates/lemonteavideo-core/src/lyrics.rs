//! 歌詞の合わせ込み: 貼り付けた歌詞（改行で行に分けたもの）を文字起こしの行と文字の単位で突き合わせ、歌詞の行ごとの時刻を決める。
//!
//! 1. 文字をそろえる（全角の英数字 → 半角、大文字 → 小文字、カタカナ → ひらがな、小さい仮名 → 大きい仮名。記号・空白は使わない）
//! 2. 文字起こしの各行の文字に、行の時間を文字数で等分した時刻を割り当てる
//! 3. 歌詞の文字の並びと文字起こしの文字の並びを、編集距離で並べる（誤認識・抜け・余分な認識を許す。文字起こしの頭と終わりの余りは数えない。
//!    漢字 ⇔ かなの書き分け・歌詞の前後のしゃべりにも耐えるよう、文字起こしの余分な文字は安くする）
//! 4. 歌詞の行の中で同じ文字に当たった割合が `Options::min_score` 以上なら、その文字の時刻から行の始まり・終わりを決める
//!    （行の頭・終わりの当たらなかった文字は、その行の速さで延ばす）。当たらなかった行は、前後の行のあいだに補って置く。
//!    アルファベットなどは、関係のない話の中にも同じ文字が多いので、まとまって当たった所だけを数える（`solid`）
//! 5. 行が重ならないようにし、次の行までの隙間が短ければ次の行まで出しておく

use crate::script::{is_han, is_hangul, is_kana};
use serde::Serialize;

/// 文字起こしの 1 行（タイムラインの時刻。秒）
#[derive(Clone, Debug, PartialEq)]
pub struct Recognized {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// 時刻を決めた歌詞の 1 行（タイムラインの時刻。秒）
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LyricLine {
    pub start: f64,
    pub end: f64,
    /// 貼り付けた歌詞の行（前後の空白を除く）
    pub text: String,
    /// 行の文字のうち、文字起こしと同じ文字に当たった割合（0〜1）
    pub score: f64,
    /// 文字起こしに当たらず、前後の行から補って置いた行
    pub estimated: bool,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// 行の文字のうちこの割合以上が当たれば、文字起こしの時刻を使う（下回れば前後から補う）
    pub min_score: f64,
    /// 次の行までの隙間がこの秒数以下なら、次の行の始まりまで出しておく
    pub hold_gap: f64,
    /// 1 行の短さの下限（秒。次の行の始まりは越えない）
    pub min_duration: f64,
}

impl Default for Options {
    fn default() -> Self {
        Options { min_score: 0.3, hold_gap: 1.0, min_duration: 0.4 }
    }
}

/// 並べる表の大きさの上限（歌詞の文字数 × 文字起こしの文字数）
const MAX_CELLS: usize = 400_000_000;

/// 比べるための文字（そろえた文字。記号・空白は None）
pub fn normalize_char(c: char) -> Option<char> {
    let mut c = c;
    // 全角の英数字・記号 → 半角
    if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
        c = char::from_u32(c as u32 - 0xFEE0)?;
    }
    // カタカナ → ひらがな（ヴ・ヵ・ヶも）
    if ('\u{30A1}'..='\u{30F6}').contains(&c) {
        c = char::from_u32(c as u32 - 0x60)?;
    }
    // 小さい仮名 → 大きい仮名（「っ」「つ」の書き分け・聞き分けを同じに）
    c = match c {
        'ぁ' => 'あ',
        'ぃ' => 'い',
        'ぅ' => 'う',
        'ぇ' => 'え',
        'ぉ' => 'お',
        'っ' => 'つ',
        'ゃ' => 'や',
        'ゅ' => 'ゆ',
        'ょ' => 'よ',
        'ゎ' => 'わ',
        'ゕ' => 'か',
        'ゖ' => 'け',
        _ => c,
    };
    if !c.is_alphanumeric() {
        return None;
    }
    c.to_lowercase().next()
}

/// 文字列をそろえた文字の並びにする
pub fn normalize(s: &str) -> Vec<char> {
    s.chars().filter_map(normalize_char).collect()
}

/// 貼り付けた歌詞を行に分ける（空の行・比べる文字のない行は除く）
pub fn split_lines(lyrics: &str) -> Vec<String> {
    lyrics.lines().map(|l| l.trim().to_string()).filter(|l| !normalize(l).is_empty()).collect()
}

// 並べ方の重み: 同じ文字 0、違う文字 2、歌詞の文字が抜けた 2、文字起こしの余分な文字 1
const SUB: u32 = 2;
const DEL: u32 = 2;
const INS: u32 = 1;

/// 歌詞の各文字が当たった文字起こしの文字（番号と、同じ文字か）。文字起こしの頭と終わりの余りは数えない（semi-global）
fn align_chars(a: &[char], b: &[char]) -> Result<Vec<Option<(usize, bool)>>, String> {
    let (n, m) = (a.len(), b.len());
    if n == 0 {
        return Ok(Vec::new());
    }
    if (n + 1).saturating_mul(m + 1) > MAX_CELLS {
        return Err(tr!("歌詞か文字起こしが長すぎます。範囲を狭めてください (1 曲ずつなど)").into());
    }
    // 0 = 斜め（当たった）、1 = 上（歌詞の文字が抜けた）、2 = 左（文字起こしの余分な文字）
    let w = m + 1;
    let mut back = vec![0u8; (n + 1) * w];
    let mut prev: Vec<u32> = vec![0; w]; // 文字起こしの頭の余りは数えない
    let mut cur: Vec<u32> = vec![0; w];
    for i in 1..=n {
        cur[0] = i as u32 * DEL;
        back[i * w] = 1;
        for j in 1..=m {
            let diag = prev[j - 1] + if a[i - 1] == b[j - 1] { 0 } else { SUB };
            let up = prev[j] + DEL;
            let left = cur[j - 1] + INS;
            let (v, d) = if diag <= up && diag <= left { (diag, 0) } else if up <= left { (up, 1) } else { (left, 2) };
            cur[j] = v;
            back[i * w + j] = d;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    // 文字起こしの終わりの余りも数えない
    let mut j = (0..=m).min_by_key(|&j| (prev[j], std::cmp::Reverse(j))).unwrap_or(0);
    let mut i = n;
    let mut out = vec![None; n];
    while i > 0 {
        match back[i * w + j] {
            0 if j > 0 => {
                out[i - 1] = Some((j - 1, a[i - 1] == b[j - 1]));
                i -= 1;
                j -= 1;
            }
            2 if j > 0 => j -= 1,
            _ => i -= 1,
        }
    }
    Ok(out)
}

/// アルファベットなどが続けて当たったとき、たまたまではないとみる文字数
const RUN: usize = 4;

/// 行の文字 `line` の当たり方 `hit` から、確かに同じ所だけを選ぶ: (行の中の番号, 文字起こしの文字の番号)。
/// アルファベットなど、少ない種類の文字で書く言葉では、関係のない話の中にも同じ文字が多く、英語ではほとんどの行が `min_score` を超える。
/// そこで、行の 6 割以上が、行と同じくらいの長さの所（3 割と 2 文字まで長くてよい。「I'm gonna」と「I am going to」など）にまとまって
/// 当たっていなければ、`RUN` 文字以上続けて当たった所だけにする（かな・漢字・ハングルは 1 文字でもよい）
fn solid(line: &[char], hit: &[Option<(usize, bool)>]) -> Vec<(usize, usize)> {
    let wide = |c: &char| is_kana(*c) || is_han(*c) || is_hangul(*c);
    let all: Vec<(usize, usize)> = hit.iter().enumerate().filter_map(|(p, h)| h.filter(|h| h.1).map(|h| (p, h.0))).collect();
    let span = all.first().zip(all.last()).map_or(0, |(a, b)| b.1 - a.1 + 1);
    if all.len() * 10 >= line.len() * 6 && span * 10 <= line.len() * 13 + 20 {
        return all;
    }
    // 行でも文字起こしでも隣り合う当たりを、ひとまとまりに
    all.chunk_by(|a, b| b.0 == a.0 + 1 && b.1 == a.1 + 1).filter(|r| r.len() >= RUN || r.iter().any(|h| wide(&line[h.0]))).flatten().copied().collect()
}

/// 歌詞 `lyrics`（改行で行に分けた全文）を文字起こしの行 `rec` に合わせて、行ごとの時刻を決める
pub fn align(lyrics: &str, rec: &[Recognized], opt: &Options) -> Result<Vec<LyricLine>, String> {
    let lines = split_lines(lyrics);
    if lines.is_empty() {
        return Err(tr!("歌詞を入れてください (1 行ずつ改行で分けて貼り付け)").into());
    }
    // 文字起こしの文字と時刻（行の時間を文字数で等分）
    let mut rec: Vec<&Recognized> = rec.iter().filter(|r| r.end > r.start && r.start.is_finite() && r.end.is_finite()).collect();
    rec.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut b: Vec<char> = Vec::new();
    let mut bt: Vec<(f64, f64)> = Vec::new();
    for r in &rec {
        let cs = normalize(&r.text);
        let k = cs.len() as f64;
        for (i, c) in cs.into_iter().enumerate() {
            let d = r.end - r.start;
            b.push(c);
            bt.push((r.start + d * i as f64 / k, r.start + d * (i as f64 + 1.0) / k));
        }
    }
    if b.is_empty() {
        return Err(tr!("合わせる文字起こしがありません (先に歌の範囲を「歌や BGM 付きの声も文字起こしする」で文字起こししてください)").into());
    }
    // 歌詞の文字と行
    let norm: Vec<Vec<char>> = lines.iter().map(|l| normalize(l)).collect();
    let a: Vec<char> = norm.iter().flatten().copied().collect();
    let hit = align_chars(&a, &b)?;
    // 行ごとに時刻を決める
    let mut out: Vec<LyricLine> = Vec::with_capacity(lines.len());
    // 当たった行の、最初・最後に同じ文字に当たった時刻と、その前・後の延ばした文字数
    let mut core: Vec<(f64, f64, usize, usize)> = Vec::with_capacity(lines.len());
    let mut pos = 0;
    for (li, text) in lines.iter().enumerate() {
        let len = norm[li].len();
        let h = &hit[pos..pos + len];
        pos += len;
        let exact = solid(&norm[li], h);
        let score = exact.len() as f64 / len as f64;
        let mut line = LyricLine { start: 0.0, end: 0.0, text: text.clone(), score, estimated: true };
        let mut c = (0.0, 0.0, 0, 0);
        if score >= opt.min_score && !exact.is_empty() {
            let (p1, j1) = exact[0];
            let (p2, j2) = *exact.last().unwrap();
            let (t1, t2) = (bt[j1].0, bt[j2].1);
            // 当たった文字の速さで、行の頭・終わりの当たらなかった文字の分を延ばす
            let rate = (t2 - t1) / (p2 - p1 + 1) as f64;
            line.start = (t1 - p1 as f64 * rate).max(0.0);
            line.end = t2 + (len - 1 - p2) as f64 * rate;
            line.estimated = false;
            c = (t1, t2, p1, len - 1 - p2);
        }
        out.push(line);
        core.push(c);
    }
    if out.iter().all(|l| l.estimated) {
        return Err(tr!("歌詞と文字起こしが合いませんでした (歌の範囲を「歌や BGM 付きの声も文字起こしする」で文字起こししたか、範囲が合っているかを確かめてください)").into());
    }
    // 当たった行どうしが重ならないように: 前の行の最後に当たった文字〜後の行の最初に当たった文字のあいだを、延ばした文字数で分ける
    let mut last: Option<usize> = None;
    for i in 0..out.len() {
        if out[i].estimated {
            continue;
        }
        if let Some(k) = last {
            if out[i].start < out[k].end {
                let (lo, hi) = (core[k].1, core[i].0);
                let (sk, pi) = (core[k].3, core[i].2);
                let b = if hi <= lo { hi } else if sk + pi == 0 { lo } else { lo + (hi - lo) * sk as f64 / (sk + pi) as f64 };
                out[k].end = b.max(out[k].start);
                out[i].start = b.max(out[k].end);
                out[i].end = out[i].end.max(out[i].start + opt.min_duration);
            }
        }
        last = Some(i);
    }
    // 1 文字あたりのふつうの長さ（当たった行の中央値）
    let mut rates: Vec<f64> = out.iter().zip(&norm).filter(|(l, _)| !l.estimated).map(|(l, n)| (l.end - l.start) / n.len() as f64).filter(|r| *r > 0.0).collect();
    rates.sort_by(f64::total_cmp);
    let rate = rates.get(rates.len() / 2).copied().unwrap_or(0.25).clamp(0.05, 2.0);
    // 当たらなかった行を補う: 前後の当たった行のあいだ。隙間が足りれば前の行のすぐあとにふつうの速さで、足りなければ隙間に文字数で割り振る。
    // いちばん前の行より前は後ろから、いちばん後ろの行より後は前から、ふつうの速さで
    let mut i = 0;
    while i < out.len() {
        if !out[i].estimated {
            i += 1;
            continue;
        }
        let j = (i..out.len()).find(|&k| !out[k].estimated).unwrap_or(out.len());
        let lens: Vec<f64> = (i..j).map(|k| norm[k].len() as f64).collect();
        let need: f64 = lens.iter().sum::<f64>() * rate;
        let prev_end = if i > 0 { Some(out[i - 1].end) } else { None };
        let next_start = out.get(j).map(|l| l.start);
        let (mut t, k) = match (prev_end, next_start) {
            (Some(a), Some(b)) if b - a >= need => (a, 1.0),
            (Some(a), Some(b)) => (a, (b - a).max(0.0) / need),
            (Some(a), None) => (a, 1.0),
            (None, Some(b)) => ((b - need).max(0.0), if b >= need { 1.0 } else { b / need }),
            (None, None) => (0.0, 1.0),
        };
        for (n, len) in (i..j).zip(&lens) {
            out[n].start = t;
            t += len * rate * k;
            out[n].end = t;
        }
        i = j;
    }
    // 次の行までの隙間が短ければつなげる・短すぎる行は延ばす（次の行の始まりは越えない）
    for i in 0..out.len() {
        let next = out.get(i + 1).map(|l| l.start);
        let l = &mut out[i];
        if let Some(ns) = next {
            if ns - l.end <= opt.hold_gap {
                l.end = l.end.max(ns);
            }
            l.end = l.end.max(l.start + opt.min_duration).min(ns.max(l.start));
        } else {
            l.end = l.end.max(l.start + opt.min_duration);
        }
    }
    Ok(out)
}

/// 歌詞の行を SRT にする
pub fn to_srt(lines: &[LyricLine]) -> String {
    let ts = |t: f64| {
        let ms = (t.max(0.0) * 1000.0).round() as u64;
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let mut s = String::new();
    for (i, l) in lines.iter().filter(|l| l.end > l.start).enumerate() {
        s += &format!("{}\n{} --> {}\n{}\n\n", i + 1, ts(l.start), ts(l.end), l.text);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(start: f64, end: f64, text: &str) -> Recognized {
        Recognized { start, end, text: text.into() }
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize("ＡＢＣ　カタカナ、ちょっと！"), "abcかたかなちよつと".chars().collect::<Vec<_>>());
        assert_eq!(normalize("Visual Studio 2026で"), "visualstudio2026で".chars().collect::<Vec<_>>());
        assert!(split_lines("\n  \n「」\nあ\n").len() == 1);
    }

    /// 文字起こしの試験の音声（こんにちは〜 / Visual Studio 2026〜 / 今日は晴れて〜。参照の SRT と同じ時刻）を、
    /// 誤認識・抜け・余分なしゃべりのある文字起こしにして、歌詞（改行の位置が違う・ひらがなの書き分け）を合わせる
    #[test]
    fn aligns_with_recognition_errors() {
        let rec = vec![
            r(0.0, 0.28, "えー"),                                              // 余分なしゃべり
            r(0.28, 3.76, "こんにちは。これは文字お越しの動作テストです。"),   // 「起こし」→「お越し」
            r(3.76, 10.46, "ビジュアルスタジオ2026で作り直したプログラムが正しく動くかを確かめています"),
            r(10.46, 14.82, "今日は晴れていて、とても気持ちのいい一日です。"), // 「良い」→「いい」、「1日」→「一日」
            r(15.5, 17.0, "ありがとうございました"),                          // 歌詞にない
        ];
        let lyrics = "こんにちは\nこれは文字起こしの動作テストです\n\nVisual Studio 2026で作り直したプログラムが\n正しく動くかを確かめています\n今日は晴れていて\nとても気持ちの良い1日です\n";
        let out = align(lyrics, &rec, &Options::default()).unwrap();
        assert_eq!(out.len(), 6);
        assert_eq!(out[0].text, "こんにちは");
        // 「こんにちは」は 0.28 秒から（頭の「えー」は使わない）、行の境は文字の位置で分かれる
        assert!((out[0].start - 0.28).abs() < 0.05, "{out:?}");
        let per = 3.48 / 22.0; // 「こんにちは。これは文字お越しの動作テストです。」の 1 文字
        assert!((out[1].start - (0.28 + 5.0 * per)).abs() < 0.05, "{out:?}");
        // 英語の行は文字起こしがカタカナでも、後ろの文字で 3.76 秒の行に当たる（頭は延ばして補う）
        assert!(!out[2].estimated && out[2].start > 3.0 && out[2].start < 4.5, "{out:?}");
        assert!(!out[3].estimated && out[3].start > 6.0 && out[3].end <= 10.5 + 1e-9, "{out:?}");
        assert!((out[4].start - 10.46).abs() < 0.1, "{out:?}");
        assert!(out[5].start > 11.5 && out[5].end < 15.0, "{out:?}");
        // 重ならない・順に並ぶ
        for w in out.windows(2) {
            assert!(w[0].end <= w[1].start + 1e-9 && w[0].start < w[1].start, "{out:?}");
        }
        assert!(out.iter().all(|l| l.score > 0.3));
    }

    /// 文字起こしに出なかった行（聞き取れなかった行・間奏のあとの行）は、前後の行のあいだに補う
    #[test]
    fn fills_unrecognized_lines() {
        let rec = vec![r(10.0, 12.0, "赤い花が咲いた"), r(20.0, 22.0, "白い雲が流れる")];
        let lyrics = "赤い花が咲いた\n風が吹く\n空が泣く\n白い雲が流れた\n青い海";
        let out = align(lyrics, &rec, &Options::default()).unwrap();
        assert_eq!(out.len(), 5);
        assert!(!out[0].estimated && (out[0].start - 10.0).abs() < 0.5, "{out:?}");
        assert!(out[1].estimated && out[2].estimated && !out[3].estimated && out[4].estimated, "{out:?}");
        // 補った行は前の行のあと・次の行の前
        assert!(out[1].start >= out[0].start && out[2].end <= out[3].start + 1e-9, "{out:?}");
        assert!((out[3].start - 20.0).abs() < 0.6, "{out:?}");
        assert!(out[4].start >= out[3].end - 1e-9);
        for w in out.windows(2) {
            assert!(w[0].end <= w[1].start + 1e-9, "{out:?}");
        }
        // SRT
        let srt = to_srt(&out);
        assert!(srt.starts_with("1\n00:00:"), "{srt}");
        assert_eq!(srt.matches(" --> ").count(), 5);
    }

    /// 英語の歌詞: 聞き間違い・改行の違いがあっても合い、聞き取れなかった行は、曲の前の話に当てずに補う
    #[test]
    fn english_lyrics() {
        let rec = vec![
            r(0.0, 5.0, "Thank you so much for coming tonight, we are really happy to see all of you here."),
            r(5.0, 9.0, "Before the next song, I would like to introduce the members of the band."),
            // 1 行目は聞き取れなかった
            r(24.0, 28.0, "Walking down an empty road along."),
            r(28.0, 35.0, "I could hear the ocean calling me. Every star shine just for you."),
            r(36.0, 40.0, "Because I love you more than words."),
        ];
        let lyrics = "The sun goes down behind the hills\nWalking down the empty road alone\nI can hear the ocean calling me\nEvery star is shining just for you\n'Cause I love you more than words\n";
        let out = align(lyrics, &rec, &Options::default()).unwrap();
        assert!(out[0].estimated && out[0].start > 15.0 && out[0].end <= 24.5, "聞き取れなかった行は、次の行のすぐ前: {out:?}");
        assert!(out[1..].iter().all(|l| !l.estimated && l.score > 0.6), "{out:?}");
        for (l, t) in out[1..].iter().zip([24.0, 28.0, 31.6, 36.3]) {
            assert!((l.start - t).abs() < 0.6, "{t}: {out:?}");
        }
        // 関係のない英語の文だけなら、合わない
        assert!(align("Hold my hand and never let me go\nNothing in the world can stop us now", &rec[..2], &Options::default()).is_err());
        // 短い行・1 語だけ聞き間違えた行・英語の混ざる日本語の行も、間奏をはさんで合う
        for (rec, lyrics) in [
            (["Oh!", "Go", "So cool"], "Oh\nGo!\nSo good"),
            (["Don't go", "I knew you", "Say my name"], "Don't let go\nI need you\nSave my name"),
            (["Babe、愛", "My life、君へ", "So cool、最高"], "Baby 愛\nMy love 君へ\nSo good 最高"),
            (["I am going to be", "I do not want to go", "It is over"], "I'm gonna be\nI don't wanna go\nIt's over"),
        ] {
            let rec: Vec<Recognized> = rec.iter().enumerate().map(|(i, t)| r(10.0 + 30.0 * i as f64, 13.0 + 30.0 * i as f64, t)).collect();
            let out = align(lyrics, &rec, &Options::default()).unwrap();
            assert!(out.iter().zip(&rec).all(|(l, r)| !l.estimated && (l.start - r.start).abs() < 1.5), "{out:?}");
        }
    }

    /// ハングル・漢字は、1 文字ずつでも数える
    #[test]
    fn korean_and_chinese_lyrics() {
        let rec = vec![r(10.0, 13.0, "바다가 부르는 소리가 들려요"), r(13.0, 16.0, "모든 별이 너를 위해 빛난다")];
        let out = align("바다가 부르는 소리가 들려와\n모든 별이 너를 위해 빛나고", &rec, &Options::default()).unwrap();
        assert!(out.iter().all(|l| !l.estimated && l.score > 0.8) && (out[1].start - 13.0).abs() < 0.3, "{out:?}");
        // 繁体字の歌詞と、簡体字の文字起こし
        let rec = vec![r(3.0, 6.0, "我们说过的话还在耳边"), r(6.0, 9.0, "这个夜晚为什么这么长")];
        let out = align("我們說過的話還在耳邊\n這個夜晚為什麼這麼長", &rec, &Options::default()).unwrap();
        assert!(out.iter().all(|l| !l.estimated), "{out:?}");
    }

    #[test]
    fn errors() {
        assert!(align("", &[r(0.0, 1.0, "a")], &Options::default()).is_err());
        assert!(align("あいう", &[], &Options::default()).is_err());
        assert!(align("あいう", &[r(0.0, 1.0, "xyz")], &Options::default()).is_err());
    }
}

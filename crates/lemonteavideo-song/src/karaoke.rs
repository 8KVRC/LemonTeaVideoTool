//! カラオケ表示: 歌詞の付いた音符を、画面に 1 行ずつ出せる形にする。
//!
//! - 休みの長さと文字の数で、行に分ける
//! - 「ー」のほか、歌声合成ソフトで音をのばす記号（`-`・`+`・`ー`）は、前の文字の続きにする
//! - 英語などの、間を空けて書く言葉は、単語の間を空ける

use crate::model::{Body, Song, Track};
use crate::time::Tick;

/// 1 つの音（重なりはない。`text` が空なら、前の文字をのばしている）
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub at: Tick,
    pub end: Tick,
    pub key: u8,
    pub text: String,
}

/// 1 行
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub notes: Vec<Note>,
}

impl Line {
    pub fn at(&self) -> Tick {
        self.notes.first().map_or(0, |n| n.at)
    }

    pub fn end(&self) -> Tick {
        self.notes.last().map_or(0, |n| n.end)
    }

    /// 歌詞の文字と、その文字を歌う始まり・終わり（のばす音は前の文字に含める）
    pub fn words(&self) -> Vec<(String, Tick, Tick)> {
        let mut v: Vec<(String, Tick, Tick)> = Vec::new();
        for n in &self.notes {
            match v.last_mut() {
                Some(x) if n.text.is_empty() => x.2 = n.end,
                _ => v.push((n.text.clone(), n.at, n.end)),
            }
        }
        v
    }

    pub fn text(&self) -> String {
        self.notes.iter().map(|n| n.text.as_str()).collect::<String>().trim().to_string()
    }

    /// `t` までに歌った文字の幅の割合を出すための、(歌い終えた文字の数, 今の文字の中の割合)
    pub fn sung(&self, t: f64) -> (usize, f64) {
        let w = self.words();
        let i = w.iter().take_while(|w| w.2 as f64 <= t).count();
        let part = w.get(i).map_or(0.0, |w| ((t - w.1 as f64) / (w.2 - w.1).max(1) as f64).clamp(0.0, 1.0));
        (i, part)
    }
}

/// 行の頭に置かない文字（前の文字と一緒に読むもの）
const TAIL: &str = "ーっッんンゃゅょャュョぁぃぅぇぉァィゥェォ、。,.!?！？";

/// 1 行の文字の数の目安（全角は 1、半角とタイ文字は 0.5。タイ文字の、上下に付く記号は数えない）
const LONG: f64 = 16.0;

fn width(s: &str) -> f64 {
    let one = |c: char| match c {
        c if crate::score::no_width(c) => 0.0,
        '\0'..='\u{7f}' | '\u{0e00}'..='\u{0e7f}' => 0.5,
        _ => 1.0,
    };
    s.chars().map(one).sum()
}

/// 歌詞が付いた音符のあるトラック（多い順）
pub fn tracks(song: &Song) -> Vec<&Track> {
    let count = |t: &Track| t.clips.iter().filter_map(|c| c.as_notes()).flat_map(|n| n.list.iter()).filter(|n| n.lyric.is_some()).count();
    let mut v: Vec<(usize, &Track)> = song.tracks.iter().map(|t| (count(t), t.as_ref())).filter(|x| x.0 > 0).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.into_iter().map(|x| x.1).collect()
}

/// トラックの音符を、時刻の順に、重ならないように並べる。同じ時刻の音（和音）は、いちばん高い音だけ
fn flat(track: &Track) -> Vec<Note> {
    let mut v: Vec<Note> = Vec::new();
    for c in track.clips.iter().filter(|c| !c.mute) {
        let Body::Notes(n) = &c.body else { continue };
        for (at, len, x) in n.played().filter(|x| !x.2.mute) {
            v.push(Note { at: c.at + at, end: c.at + at + len, key: x.key, text: x.lyric.as_deref().unwrap_or("").trim().to_string() });
        }
    }
    v.sort_by_key(|n| (n.at, std::cmp::Reverse((!n.text.is_empty(), n.key))));
    v.dedup_by_key(|n| n.at);
    for i in 1..v.len() {
        let at = v[i].at;
        v[i - 1].end = v[i - 1].end.min(at);
    }
    v
}

/// トラックの歌詞を行に分ける（歌詞が 1 つもなければ、音程だけの行になる）
pub fn lines(song: &Song, track: &Track) -> Vec<Line> {
    let map = song.map();
    let secs = |a: Tick, b: Tick| map.secs(b as f64) - map.secs(a as f64);
    let mut out: Vec<Line> = Vec::new();
    let mut now: Vec<Note> = Vec::new();
    let mut size = 0.0;
    let mut space = false;
    for mut n in flat(track) {
        // のばす記号（「ー」は、そのまま歌詞に出す）
        let hold = matches!(n.text.as_str(), "" | "-" | "+" | "+~" | "+-");
        let rest = now.last().map_or(f64::MAX, |p| secs(p.end, n.at));
        // 長い休み。行が長くなってきたら、短い休みでも
        let new = rest > 0.7 || (rest > 0.2 && size >= LONG * 0.6) || (rest > 0.02 && size >= LONG) || size >= LONG * 1.5;
        let tail = rest < 1.0 && n.text.chars().next().is_some_and(|c| TAIL.contains(c));
        if new && !now.is_empty() && !tail && !(hold && rest < 0.05) {
            out.push(Line { notes: std::mem::take(&mut now) });
            (size, space) = (0.0, false);
        }
        if hold {
            n.text.clear();
        } else {
            // 「hel-」のように続く語のほかは、英字の間を空ける
            let joined = n.text.ends_with('-') && n.text.len() > 1;
            let latin = n.text.chars().next().is_some_and(|c| c.is_alphabetic() && (c as u32) < 0x250);
            if joined {
                n.text.pop();
            }
            let end = n.text.chars().last().is_some_and(|c| (c as u32) < 0x250);
            if space && latin {
                n.text.insert(0, ' ');
            }
            space = end && !joined;
            size += width(&n.text);
        }
        now.push(n);
    }
    if !now.is_empty() {
        out.push(Line { notes: now });
    }
    out
}

/// 時刻 `t` に出す行の番号。行と行の間では、次の行（先に見えるように）。最後の行が終わったあとは None
pub fn line_at(lines: &[Line], t: f64) -> Option<usize> {
    let i = lines.partition_point(|l| l.end() as f64 <= t);
    (i < lines.len()).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Clip, Editor, Note as N, Op, TICKS};
    use std::sync::Arc;

    /// 行の長さの目安。タイ文字の上下に付く記号は数えないので、タイ語の行も、英語と同じくらいの長さで分かれる
    #[test]
    fn line_length_counts_what_takes_space() {
        assert_eq!((width("あい"), width("love"), width("")), (2.0, 2.0, 0.0));
        assert_eq!((width("น้ำตา"), width("ที่นี่")), (2.0, 1.0));
    }

    fn song(list: &[(f64, f64, u8, &str)]) -> (Song, Track) {
        let t = |b: f64| (b * TICKS as f64) as Tick;
        let v = list.iter().map(|(a, l, k, w)| N { lyric: (!w.is_empty()).then(|| Arc::from(*w)), ..N::new(t(*a), t(*l), *k, 100) }).collect();
        let mut e = Editor::new(Song::default());
        e.apply(Op::AddTrack { track: Track { name: "歌".into(), clips: vec![Arc::new(Clip::notes(TICKS * 4, TICKS * 64, v))], ..Default::default() }, index: None }).unwrap();
        let s = e.song().as_ref().clone();
        let t = s.tracks[0].as_ref().clone();
        (s, t)
    }

    #[test]
    fn rests_and_length_split_the_words_into_lines() {
        // 120 BPM。1 拍 = 0.5 秒
        let (s, t) = song(&[(0.0, 1.0, 60, "さ"), (1.0, 1.0, 62, "く"), (2.0, 1.5, 64, "ら"), (3.5, 0.5, 62, "-"), (8.0, 1.0, 67, "さ"), (9.0, 1.0, 65, "く"), (10.0, 2.0, 64, "ら")]);
        let v = lines(&s, &t);
        assert_eq!(v.iter().map(Line::text).collect::<Vec<_>>(), ["さくら", "さくら"]);
        assert_eq!((v[0].at(), v[0].end()), (TICKS * 4, TICKS * 8));
        // のばした分は、前の文字
        let w = v[0].words();
        assert_eq!((w.len(), w[2].0.as_str(), w[2].2), (3, "ら", TICKS * 8));
        assert_eq!(v[0].sung(TICKS as f64 * 4.5), (0, 0.5));
        assert_eq!(v[0].sung(TICKS as f64 * 7.0), (2, 0.5));
        assert_eq!(v[0].sung(TICKS as f64 * 9.0), (3, 0.0));
        // 行の間では、次の行を先に出す
        assert_eq!([0.0, 5.0, 9.0, 13.0, 20.0].map(|b| line_at(&v, b * TICKS as f64)), [Some(0), Some(0), Some(1), Some(1), None]);
        assert_eq!(tracks(&s).len(), 1);
        // 「ー」や「ん」から始まる行は作らない
        let (s, t) = song(&[(0.0, 4.0, 60, "さくらがさいたらはるですよ"), (4.5, 1.0, 62, "ー"), (6.0, 1.0, 62, "は")]);
        assert_eq!(lines(&s, &t).iter().map(Line::text).collect::<Vec<_>>(), ["さくらがさいたらはるですよー", "は"]);
        // 休みがなくても、長すぎる行は分ける
        let long: Vec<(f64, f64, u8, &str)> = (0..60).map(|i| (i as f64 * 0.5, 0.5, 60, "あ")).collect();
        let (s, t) = song(&long);
        let v = lines(&s, &t);
        assert!(v.len() >= 3 && v.iter().all(|l| l.text().chars().count() <= 24), "{:?}", v.iter().map(Line::text).collect::<Vec<_>>());
        assert_eq!(v.iter().map(|l| l.notes.len()).sum::<usize>(), 60);
    }

    #[test]
    fn words_with_letters_are_spaced_and_chords_keep_one_note() {
        let (s, t) = song(&[(0.0, 1.0, 60, "hel-"), (1.0, 1.0, 62, "lo"), (2.0, 1.0, 64, "my"), (3.0, 1.0, 65, "friend"), (3.0, 1.0, 53, ""), (4.0, 1.0, 65, "+"), (5.0, 1.0, 65, "と")]);
        let v = lines(&s, &t);
        assert_eq!(v[0].text(), "hello my friendと");
        assert_eq!(v[0].notes.iter().filter(|n| n.at == TICKS * 7).map(|n| n.key).collect::<Vec<_>>(), [65]);
        assert_eq!(v[0].words().iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["hel", "lo", " my", " friend", "と"]);
    }
}

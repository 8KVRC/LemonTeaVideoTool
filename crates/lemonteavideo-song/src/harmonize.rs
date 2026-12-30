//! メロディーに合うコードを付ける。
//!
//! 調の中のコードと、よく使う変化のコードを候補にして、「メロディーの音がコードに入っているか」と「コードのつながりの自然さ」の合計が
//! いちばん大きくなる並びを、頭から順に調べて選ぶ（動的計画法）。

use crate::edit::{MASTER, Op};
use crate::model::{Body, ChordAt, KeyAt, Song};
use crate::sing::sung;
use crate::theory::{Chord, Tonality, detect_key};
use crate::time::{TICKS, Tick, TimeMap};

/// 1 小節にいくつ付けるか
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pace {
    #[default]
    Bar,
    Half,
}

/// トラックのメロディー（時刻, 終わり, 高さ）。音符のクリップと、1 音ずつに分けた歌のクリップ
pub fn melody(song: &Song, track: &str) -> Vec<(Tick, Tick, u8)> {
    let map = song.map();
    let mut v = Vec::new();
    let Some(t) = song.track(track).filter(|t| !t.is_drums() && t.id != MASTER) else { return v };
    for c in t.clips.iter().filter(|c| !c.mute) {
        match &c.body {
            Body::Notes(n) => v.extend(n.played().filter(|x| !x.2.mute).map(|(at, len, x)| (c.at + at, c.at + at + len, x.key))),
            Body::Audio(a) => v.extend(a.voice.iter().flat_map(|x| sung(c, &map, x)).map(|n| (n.0, n.1, n.2.round().clamp(0.0, 127.0) as u8))),
        }
    }
    v.sort_unstable();
    v
}

/// 調の主音から数えた、根音の位置（度数）ごとの、使われやすさ
fn prior(key: Tonality, c: Chord) -> f64 {
    let d = (c.root as i32 - key.tonic as i32).rem_euclid(12);
    let minor = key.scale.is_minor();
    let t = if minor { [0.5, -0.7, -0.5, 0.35, -0.8, 0.35, -0.8, 0.2, 0.42, -0.6, 0.38, -0.8] } else { [0.55, -0.8, 0.25, -0.5, 0.12, 0.45, -0.8, 0.45, -0.4, 0.42, -0.25, -0.7] };
    // 調にない音が入るほど、使いにくく
    let out = c.pcs().iter().filter(|p| !key.has(60 + **p)).count() as f64;
    // 短調の V は、長三和音がふつう
    let lead = minor && d == 7 && out == 1.0;
    t[d as usize] - if lead { 0.0 } else { out * 0.7 }
}

/// 前のコードからのつながり。`bar` は、小節の頭で変わる所
fn step(key: Tonality, a: Chord, b: Chord, bar: bool) -> f64 {
    if a == b {
        // 小節の途中では、変えない方が自然なことが多い
        return if bar { -0.3 } else { 0.35 };
    }
    if a.root == b.root {
        return -0.3;
    }
    let at = |c: Chord| (c.root as i32 - key.tonic as i32).rem_euclid(12);
    let move_ = (b.root as i32 - a.root as i32).rem_euclid(12);
    let mut s: f64 = match move_ {
        // 完全 4 度上（V → I など）・2 度上・3 度下
        5 => 0.4,
        2 => 0.2,
        8 | 9 => 0.22,
        7 => 0.15,
        10 | 11 => 0.05,
        6 => -0.4,
        _ => 0.0,
    };
    match (at(a), at(b)) {
        (7, 0) => s += 0.25,
        (5, 7) => s += 0.2,
        (7, 5) => s -= 0.2,
        _ => {}
    }
    s
}

/// 調の中のコードと、よく使う変化のコード
fn candidates(key: Tonality) -> Vec<Chord> {
    let mut v = key.diatonic(false);
    let add = |v: &mut Vec<Chord>, up: i32, kind: &str| {
        let c = Chord::parse(&format!("C{kind}")).unwrap().transpose(key.tonic as i32 + up);
        if !v.contains(&c) {
            v.push(c);
        }
    };
    if key.scale.is_minor() {
        add(&mut v, 7, "");
    } else {
        // 四度のマイナー・六度へ向かう III7・二度へ向かう VI7・五度へ向かう II7
        for (up, kind) in [(5, "m"), (4, "7"), (9, "7"), (2, "7")] {
            add(&mut v, up, kind);
        }
    }
    v
}

/// `from`〜`to` に、`pace` ごとのコードを付ける。`notes` は始まりの順。`seventh` なら、調の中のコードを 7 の付いたものにする
pub fn chords(map: &TimeMap, key: Tonality, notes: &[(Tick, Tick, u8)], from: Tick, to: Tick, pace: Pace, seventh: bool) -> Vec<ChordAt> {
    let mut cells: Vec<(Tick, Tick)> = Vec::new();
    let mut bar = map.bar_beat(from).0;
    while map.bar_start(bar) < to {
        let (a, b) = (map.bar_start(bar), map.bar_start(bar + 1));
        let beat = map.meter(a).beat_len();
        let half = a + (b - a) / beat / 2 * beat;
        let list = if pace == Pace::Half && half > a && half < b { vec![(a, half), (half, b)] } else { vec![(a, b)] };
        cells.extend(list.into_iter().map(|(a, b)| (a.max(from), b.min(to))).filter(|c| c.1 > c.0));
        bar += 1;
    }
    let all = candidates(key);
    // 所ごとに、鳴っている音
    let mut gone = 0;
    let heard: Vec<Vec<(Tick, Tick, u8)>> = cells
        .iter()
        .map(|(a, b)| {
            gone += notes[gone..].iter().take_while(|n| n.1 <= *a).count();
            notes[gone..].iter().take_while(|n| n.0 < *b).filter(|n| n.1 > *a).copied().collect()
        })
        .collect();
    let fit = |c: Chord, i: usize| -> f64 {
        let pcs = c.pcs();
        let (a, b) = cells[i];
        let beat = map.meter(a).beat_len();
        heard[i]
            .iter()
            .map(|n| {
                let long = (n.1.min(b) - n.0.max(a)) as f64 / TICKS as f64;
                // 拍の頭・コードの始まりで鳴る音ほど、よく聞こえる
                let on = if n.0 <= a { 1.6 } else if (n.0 - a) % beat == 0 { 1.2 } else { 0.8 };
                let pc = n.2 % 12;
                let hit = match pcs.iter().position(|p| *p == pc) {
                    Some(0) => 1.0,
                    Some(1) => 1.0,
                    Some(2) => 0.9,
                    Some(_) => 0.6,
                    // コードの音の半音上に長くいると、ぶつかって聞こえる
                    None if pcs.contains(&((pc + 11) % 12)) => -1.1,
                    None => -0.45,
                };
                long.min(2.0) * on * hit
            })
            .sum::<f64>()
            * 0.7
    };
    let n = all.len();
    let mut score = vec![vec![f64::MIN; n]; cells.len()];
    let mut back = vec![vec![0usize; n]; cells.len()];
    let home = |c: Chord| c.root == key.tonic;
    for (i, cell) in cells.iter().enumerate() {
        for (j, c) in all.iter().enumerate() {
            let mut own = fit(*c, i) + prior(key, *c);
            if i == 0 && home(*c) {
                own += 0.25;
            }
            if i + 1 == cells.len() && home(*c) {
                own += 0.9;
            }
            if i == 0 {
                score[0][j] = own;
                continue;
            }
            for (k, p) in all.iter().enumerate() {
                let s = score[i - 1][k] + step(key, *p, *c, map.bar_of(cell.0).0 == cell.0) + own;
                if s > score[i][j] {
                    (score[i][j], back[i][j]) = (s, k);
                }
            }
        }
    }
    let Some(last) = score.last() else { return vec![] };
    let mut j = (0..n).max_by(|a, b| last[*a].total_cmp(&last[*b])).unwrap_or(0);
    let mut out = vec![0; cells.len()];
    for i in (0..cells.len()).rev() {
        out[i] = j;
        j = back[i][j];
    }
    let rich = key.diatonic(true);
    let mut v: Vec<ChordAt> = Vec::new();
    for ((a, b), j) in cells.into_iter().zip(out) {
        let mut c = all[j];
        if seventh && let Some(r) = rich.iter().find(|r| r.root == c.root && key.diatonic(false).contains(&c)) {
            c = *r;
        }
        match v.last_mut() {
            Some(x) if x.chord == c && map.bar_of(x.at).0 == map.bar_of(a).0 => x.len = b - x.at,
            _ => v.push(ChordAt { at: a, len: b - a, chord: c }),
        }
    }
    v
}

/// トラックのメロディーから、コードの行を作るコマンド。曲の調にない音が多ければ、メロディーから調も決め直す
pub fn ops(song: &Song, track: &str, range: Option<(Tick, Tick)>, pace: Pace, seventh: bool) -> crate::Result<Vec<Op>> {
    let map = song.map();
    let m = melody(song, track);
    let (Some(first), Some(end)) = (m.first(), m.iter().map(|n| n.1).max()) else { return Err(tr!("このトラックに、メロディーの音がありません").into()) };
    let (from, to) = range.unwrap_or((map.bar_of(first.0).0, map.bar_of((end - 1).max(0)).1));
    let inside: Vec<_> = m.into_iter().filter(|n| n.0 < to && n.1 > from).collect();
    if inside.is_empty() {
        return Err(tr!("このトラックに、メロディーの音がありません").into());
    }
    let mut ops = Vec::new();
    let mut key = song.key_at(from);
    let w: Vec<(u8, f64)> = inside.iter().map(|n| (n.2, (n.1 - n.0) as f64)).collect();
    let sum = |only: &dyn Fn(u8) -> bool| w.iter().filter(|n| only(n.0)).map(|n| n.1).sum::<f64>();
    if song.keys.len() <= 1
        && sum(&|k| !key.has(k)) > sum(&|_| true) * 0.04
        && let Some(k) = detect_key(&w).filter(|k| *k != key)
    {
        key = k;
        ops.push(Op::SetKeys { keys: vec![KeyAt { at: 0, key }] });
    }
    // 途中で調が変わる曲は、調ごとに分けて付ける
    let at = |t: Tick| if ops.is_empty() { song.key_at(t) } else { key };
    let mut cuts = vec![from];
    for t in song.keys.iter().map(|k| k.at).filter(|t| *t > from && *t < to) {
        if at(t) != at(*cuts.last().unwrap()) {
            cuts.push(t);
        }
    }
    cuts.push(to);
    let list = cuts.windows(2).flat_map(|w| {
        let part: Vec<_> = inside.iter().filter(|n| n.0 < w[1] && n.1 > w[0]).copied().collect();
        chords(&map, at(w[0]), &part, w[0], w[1], pace, seventh)
    });
    let chords = list.collect();
    ops.push(Op::SetChords { chords, from: Some(from), to: Some(to) });
    Ok(ops)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Clip, Editor, Note, Track, theory::parse_note};
    use std::sync::Arc;

    /// 「C4:1 D4:2」のような並びから
    fn song(text: &str) -> (Song, String) {
        let mut at = 0;
        let mut v = Vec::new();
        for w in text.split_whitespace() {
            let (k, l) = w.split_once(':').unwrap();
            let len = (l.parse::<f64>().unwrap() * TICKS as f64) as Tick;
            if let Some(k) = parse_note(k) {
                v.push(Note::new(at, len, k, 100));
            }
            at += len;
        }
        let mut e = Editor::new(Song::default());
        e.apply(Op::AddTrack { track: Track { name: "m".into(), clips: vec![Arc::new(Clip::notes(0, at, v))], ..Default::default() }, index: None }).unwrap();
        let s = e.song().as_ref().clone();
        let id = s.tracks[0].id.clone();
        (s, id)
    }

    fn names(text: &str, pace: Pace) -> (String, Vec<String>) {
        let (s, id) = song(text);
        let mut e = Editor::new(s.clone());
        e.apply_all(ops(&s, &id, None, pace, false).unwrap()).unwrap();
        (e.song().key_at(0).label(), e.song().chords.iter().map(|c| c.chord.name(false)).collect())
    }

    #[test]
    fn well_known_tunes_get_their_usual_chords() {
        // きらきら星
        let star = "C4:1 C4:1 G4:1 G4:1 A4:1 A4:1 G4:2 F4:1 F4:1 E4:1 E4:1 D4:1 D4:1 C4:2";
        let (key, c) = names(star, Pace::Half);
        assert!(key.starts_with('C'), "{key}");
        assert_eq!(c.first().map(String::as_str), Some("C"));
        assert_eq!(c.last().map(String::as_str), Some("C"));
        assert!(c.contains(&"F".into()) && c.contains(&"G".into()), "{c:?}");
        // 調が違っても、同じように
        let up: String = star.split(' ').map(|w| { let (k, l) = w.split_once(':').unwrap(); format!("{}:{l} ", crate::theory::note_name(parse_note(k).unwrap() + 2, false, 4)) }).collect();
        assert_eq!(names(&up, Pace::Half).1.iter().map(|x| Chord::parse(x).unwrap().transpose(-2).name(false)).collect::<Vec<_>>(), c);
        // 短調は、短調のまま終わる
        let (key, c) = names("A4:1 C5:1 E5:2 D5:1 F5:1 A5:2 G#5:1 B5:1 E5:2 A4:4", Pace::Bar);
        assert!(key.starts_with('A'), "{key}");
        assert_eq!(c, ["Am", "Dm", "E", "Am"]);
    }

    #[test]
    fn chords_fill_the_range_without_gaps() {
        let (s, id) = song("C4:4 R:4 E4:4 G4:3 C5:1");
        let v = ops(&s, &id, None, Pace::Bar, true).unwrap();
        let Some(Op::SetChords { chords, .. }) = v.last() else { panic!() };
        assert_eq!((chords[0].at, chords.last().map(|c| c.at + c.len)), (0, Some(TICKS * 16)));
        assert!(chords.windows(2).all(|w| w[0].at + w[0].len == w[1].at));
        assert!(ops(&Song::default(), "t1", None, Pace::Bar, false).is_err());
    }

    #[test]
    fn chords_follow_a_change_of_key() {
        let tune = "C4:1 E4:1 G4:2 F4:1 A4:1 C5:2 G4:1 B4:1 D5:2 C5:4";
        let up: String = tune.split(' ').map(|w| { let (k, l) = w.split_once(':').unwrap(); format!(" {}:{l}", crate::theory::note_name(parse_note(k).unwrap() + 2, false, 4)) }).collect();
        let (mut s, id) = song(&format!("{tune}{up}"));
        let key = |t| crate::Tonality::new(t, crate::Scale::Major);
        s.keys = vec![KeyAt { at: 0, key: key(0) }, KeyAt { at: TICKS * 16, key: key(2) }];
        let v = ops(&s, &id, None, Pace::Bar, false).unwrap();
        let Some(Op::SetChords { chords, .. }) = v.last() else { panic!() };
        assert_eq!(chords.iter().map(|c| c.chord.name(false)).collect::<Vec<_>>(), ["C", "F", "G", "C", "D", "G", "A", "D"]);
        assert!(chords.windows(2).all(|w| w[0].at + w[0].len == w[1].at) && chords.last().unwrap().at == TICKS * 28);
    }
}

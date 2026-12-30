//! 音声のファイルを、トラックに並べる（読み込み）。何本でも 1 つの操作になり、1 回の取り消しで戻る。

use crate::model::{AudioClip, Clip, Media, Song, Track, TrackKind};
use crate::time::Tick;
use crate::{Editor, Op, Result};
use std::cmp::Ordering;
use std::sync::Arc;

/// 調べた音声のファイル
#[derive(Clone, Debug)]
pub struct Sound {
    /// トラックの名前
    pub name: String,
    pub media: Media,
}

/// 並べるコマンドと、できるものの ID（トラック, クリップ）。1 本目は `track`（あれば）に、あとは 1 つずつ新しいトラックに置く。
/// `index` は、新しいトラックを入れる所（None なら最後）。コマンドは、必ず `song` に続けて、まとめて実行する
pub fn ops(song: &Song, list: Vec<Sound>, track: Option<&str>, index: Option<usize>, at: Tick) -> Result<(Vec<Op>, Vec<(String, String)>)> {
    let mut e = Editor::new(song.clone());
    let (mut ops, mut made) = (Vec::new(), Vec::new());
    let mut track = track.filter(|t| song.track(t).is_some_and(|t| t.kind == TrackKind::Audio));
    let mut index = index;
    for s in list {
        let secs = s.media.secs;
        let same = |m: &Media| m.path == s.media.path || m.path.eq_ignore_ascii_case(&s.media.path);
        let seen = e.song().media.iter().find(|m| same(m)).map(|m| m.id.clone());
        let mut run = |e: &mut Editor, op: Op| -> Result<Vec<String>> {
            let r = e.apply(op.clone())?;
            ops.push(op);
            Ok(r.created)
        };
        let media = match seen {
            Some(id) => id,
            None => run(&mut e, Op::AddMedia { media: s.media })?.pop().unwrap_or_default(),
        };
        let clip = Clip::audio(at, AudioClip::new(&media, 0.0, secs));
        made.push(match track.take() {
            Some(t) => (t.to_string(), run(&mut e, Op::AddClips { track: t.into(), clips: vec![clip] })?.pop().unwrap_or_default()),
            None => {
                let name = fresh(e.song(), &s.name);
                let v = run(&mut e, Op::AddTrack { track: Track { name, kind: TrackKind::Audio, clips: vec![Arc::new(clip)], ..Default::default() }, index })?;
                index = index.map(|i| i + 1);
                (v.first().cloned().unwrap_or_default(), v.get(1).cloned().unwrap_or_default())
            }
        });
    }
    Ok((ops, made))
}

/// 1 本の、使う所（素材の中の秒）と音量
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub from: f64,
    pub secs: f64,
    pub gain_db: f64,
    /// 両端のフェード（秒）
    pub fade: f64,
    /// クリップごとに書き出すときに、前後に足す無音（秒）
    pub pad: [f64; 2],
}

impl Cut {
    pub fn whole(secs: f64) -> Cut {
        Cut { from: 0.0, secs, gain_db: 0.0, fade: 0.0, pad: [0.0; 2] }
    }
}

/// 音声のファイルを、1 つの新しいトラックに順に並べるコマンドと、できるトラックの ID。間は `gap` 秒（前後に足す無音の外側に）。
/// クリップの名前は、ファイルの名前。コマンドは、必ず `song` に続けて、まとめて実行する
pub fn row(song: &Song, name: &str, list: Vec<(Sound, Cut)>, at: Tick, gap: f64) -> Result<(Vec<Op>, String)> {
    let mut e = Editor::new(song.clone());
    let (mut ops, mut clips) = (Vec::new(), Vec::new());
    let map = song.map();
    let mut t = map.secs(at as f64);
    for (s, c) in list {
        let same = |m: &Media| m.path == s.media.path || m.path.eq_ignore_ascii_case(&s.media.path);
        let seen = e.song().media.iter().find(|m| same(m)).map(|m| m.id.clone());
        let media = match seen {
            Some(id) => id,
            None => {
                let op = Op::AddMedia { media: s.media };
                let id = e.apply(op.clone())?.created.pop().unwrap_or_default();
                ops.push(op);
                id
            }
        };
        t += c.pad[0];
        let a = AudioClip { gain_db: c.gain_db, fade_in: c.fade, fade_out: c.fade, pad: c.pad, ..AudioClip::new(&media, c.from, c.secs) };
        clips.push(Arc::new(Clip { name: s.name, ..Clip::audio(map.tick(t).round() as Tick, a) }));
        t += c.secs + c.pad[1] + gap;
    }
    let op = Op::AddTrack { track: Track { name: fresh(song, name), kind: TrackKind::Audio, clips, ..Default::default() }, index: None };
    let id = e.apply(op.clone())?.created.into_iter().next().unwrap_or_default();
    ops.push(op);
    Ok((ops, id))
}

/// ほかのトラックと重ならない名前（重なるなら、番号を付ける）
pub fn fresh(song: &Song, base: &str) -> String {
    let taken = |n: &str| song.tracks.iter().any(|t| t.name == n);
    if !taken(base) {
        return base.into();
    }
    (2..).map(|k| format!("{base} {k}")).find(|n| !taken(n)).unwrap_or_default()
}

/// 名前の順（数字は、数の大きさで: 2 の次が 10）
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    let number = |i: &mut std::iter::Peekable<std::str::Chars>| {
        let mut v = 0u128;
        while let Some(d) = i.peek().and_then(|c| c.to_digit(10)) {
            v = v.saturating_mul(10).saturating_add(d as u128);
            i.next();
        }
        v
    };
    loop {
        let o = match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => number(&mut x).cmp(&number(&mut y)),
            (Some(p), Some(q)) => {
                (x.next(), y.next());
                p.to_lowercase().cmp(q.to_lowercase())
            }
        };
        if o != Ordering::Equal {
            return o;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_files_are_one_step() {
        let mut e = Editor::new(Song::default());
        let first = e.apply(Op::AddTrack { track: Track { name: "歌".into(), kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let one = |n: &str| Sound { name: n.into(), media: Media { path: format!("C:/x/{n}.wav"), secs: 3.0, ..Default::default() } };
        let (o, made) = ops(e.song(), vec![one("歌"), one("ギター"), one("ギター"), one("ベース")], Some(&first), Some(1), 960).unwrap();
        let before = e.song().clone();
        e.apply_all(o).unwrap();
        let s = e.song();
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["歌", "ギター", "ギター 2", "ベース"]);
        // 同じファイルの素材は 1 つ
        assert_eq!((s.media.len(), made.len()), (3, 4));
        assert!(made.iter().all(|(t, c)| s.find_clip(c).is_some_and(|(i, _)| s.tracks[i].id == *t) && s.clip(c).unwrap().at == 960));
        e.undo();
        assert!(*e.song() == before);
    }

    #[test]
    fn a_row_keeps_the_order_and_the_gaps() {
        let mut e = Editor::new(Song::default());
        let one = |n: &str, c: Cut| (Sound { name: n.into(), media: Media { path: format!("C:/x/{n}.wav"), secs: 3.0, ..Default::default() } }, c);
        let cut = Cut { from: 0.5, secs: 2.0, gain_db: -3.0, fade: 0.005, pad: [0.1, 0.25] };
        let before = e.song().clone();
        let (o, id) = row(e.song(), "文", vec![one("001", cut), one("002", Cut::whole(3.0)), one("001", cut)], 0, 0.5).unwrap();
        e.apply_all(o).unwrap();
        let s = e.song();
        let t = s.track(&id).unwrap();
        let at: Vec<f64> = t.clips.iter().map(|c| (s.map().secs(c.at as f64) * 1000.0).round() / 1000.0).collect();
        assert_eq!((at, s.media.len()), (vec![0.1, 2.85, 6.45], 2));
        assert_eq!(t.clips.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["001", "002", "001"]);
        let a = t.clips[0].as_audio().unwrap();
        assert_eq!((a.from, a.secs, a.gain_db, a.fade_in, a.fade_out, a.pad), (0.5, 2.0, -3.0, 0.005, 0.005, [0.1, 0.25]));
        // 保存して開いても同じ
        let text = serde_json::to_string(&**s).unwrap();
        assert!(serde_json::from_str::<Song>(&text).unwrap() == **s && text.matches("\"pad\"").count() == 2);
        e.undo();
        assert!(*e.song() == before);
    }

    #[test]
    fn names_are_in_a_natural_order() {
        let mut v = vec!["track10", "Track 2", "track9", "01 ドラム", "1 ベース", "track", "02 歌"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["01 ドラム", "1 ベース", "02 歌", "track", "Track 2", "track9", "track10"]);
    }
}

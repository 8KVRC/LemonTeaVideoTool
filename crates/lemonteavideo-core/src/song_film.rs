//! 作曲プロジェクト（音声編集の `.ltvsong`）のスライサーの映像を、グループとして持つ所。
//!
//! 並び（トラックとクリップ）は、曲の側（`lemonteavideo_song::film`）で作って渡す。曲を直して作り直したときは、同じ音符のクリップの、
//! エフェクト・色・位置など、動画編集で足したものを引き継ぐ。

use crate::command::CommandError;
use crate::effects::{EffectKind, VideoEffect};
use crate::project::{Clip, ClipSource, Project, Sequence, SequenceKind, SequenceSettings, Track, TrackKind};
use crate::time::Rational;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

/// グループが、どの曲のものか（`Sequence::extra`。値は `{ "media": 曲の素材の ID }`）
pub const GROUP: &str = "song_film";
/// 曲のどのトラックのものか（`Track::extra`。値は曲のトラックの ID。曲の音のトラックは "audio"）
pub const TRACK: &str = "song_track";
/// もとの音符（`Clip::extra`。曲の側が決めた、重ならない値）
pub const NOTE: &str = "slice";
/// 作ったときの見た目（`Clip::extra`。値は `[x, y, 拡大, 左右の入れ替え]`）。あとから手で変えたかどうかを見分ける
const LOOK: &str = "slice_look";
const AUDIO: &str = "audio";

impl Project {
    /// 曲の素材 `media_id` の、映像のグループ
    pub fn song_film(&self, media_id: &str) -> Option<&Sequence> {
        self.sequences.iter().find(|s| s.kind == SequenceKind::Group && s.extra.get(GROUP).and_then(|g| g.get("media")).and_then(Value::as_str) == Some(media_id))
    }
}

/// 左右を入れ替えるエフェクトか
fn is_flip(e: &VideoEffect) -> bool {
    e.kind == EffectKind::Transform3d && !e.off && e.get("rot_y") == 180.0 && e.get("rot_x") == 0.0
}

/// 作ったままの見た目
fn look(c: &Clip) -> Value {
    let t = c.transform.as_ref();
    json!([t.map_or(0.0, |t| t.x), t.map_or(0.0, |t| t.y), t.map_or(1.0, |t| t.scale), c.effects.iter().any(is_flip)])
}

/// 作り直した `new` に、前の `old` で手で変えたものを引き継ぐ
fn keep(old: &Clip, new: Clip) -> Clip {
    let was = old.extra.get(LOOK).cloned().unwrap_or(Value::Null);
    let now = look(old);
    let mut c = old.clone();
    (c.source, c.start, c.source_in, c.duration) = (new.source, new.start, new.source_in, new.duration);
    (c.speed, c.freeze, c.reverse) = (new.speed, new.freeze, new.reverse);
    // 位置と拡大は、触っていなければ新しいものに
    if (0..3).all(|i| was.get(i) == now.get(i)) {
        c.transform = new.transform;
    }
    // 左右の入れ替えは、外してあれば外したまま
    let removed = was.get(3) == Some(&json!(true)) && now.get(3) == Some(&json!(false));
    let want = new.effects.iter().any(is_flip) && !removed;
    match (c.effects.iter().position(is_flip), want) {
        (Some(i), false) if was.get(3) == Some(&json!(true)) => drop(c.effects.remove(i)),
        (None, true) => {
            let mut e = VideoEffect::new(EffectKind::Transform3d, c.effects.iter().map(|e| e.id).max().unwrap_or(0) + 1);
            e.set("rot_y", 180.0);
            c.effects.insert(0, e);
        }
        _ => {}
    }
    c.extra.insert(LOOK.into(), if removed { json!([now[0], now[1], now[2], true]) } else { new.extra.get(LOOK).cloned().unwrap_or(Value::Null) });
    if let Some(n) = new.extra.get(NOTE) {
        c.extra.insert(NOTE.into(), n.clone());
    }
    c
}

/// 重なりのない所にだけ、`list` を足す
fn fill(t: &mut Track, list: Vec<Clip>) {
    let own = std::mem::take(&mut t.clips);
    let free = |c: &Clip| own.iter().all(|o| o.end() <= c.start || c.end() <= o.start);
    t.clips = list.into_iter().filter(free).collect();
    t.clips.extend(own);
    t.clips.sort_by_key(|c| c.start);
}

/// グループを作る（もうあれば、中身を入れ替える）。`tracks` の ID は付け直す。グループの ID を返す
pub(crate) fn set(p: &mut Project, media_id: &str, name: &str, settings: Option<&SequenceSettings>, tracks: &[Track]) -> Result<String, CommandError> {
    let m = p.media(media_id).ok_or_else(|| CommandError::NotFound(tf!("素材 {}", media_id)))?;
    let long = m.info.as_ref().map(|i| i.duration).filter(|d| *d > Rational::ZERO).ok_or_else(|| CommandError::Invalid(tf!("{id} の情報がありません", id = media_id)))?;
    for c in tracks.iter().flat_map(|t| &t.clips) {
        let ok = matches!(&c.source, ClipSource::Media { media_id, .. } if p.media(media_id).is_some());
        if !ok || c.duration <= Rational::ZERO || c.start.is_negative() || c.source_in.is_negative() || c.speed <= Rational::ZERO {
            return Err(CommandError::Invalid(tr!("クリップの位置か長さが正しくありません").into()));
        }
    }
    let found = p.song_film(media_id).map(|s| s.id.clone());
    let id = match found {
        Some(id) => id,
        None => {
            let id = p.alloc_id("s");
            let settings = settings.cloned().unwrap_or_else(|| p.settings.clone());
            let mut extra = Map::new();
            extra.insert(GROUP.into(), json!({ "media": media_id }));
            p.sequences.push(Sequence { id: id.clone(), name: name.into(), kind: SequenceKind::Group, settings, tracks: vec![], legacy_angles: vec![], markers: vec![], extra });
            id
        }
    };
    let Some(at) = p.sequences.iter().position(|s| s.id == id) else { return Err(CommandError::NotFound(id)) };
    let mut old = std::mem::take(&mut p.sequences[at].tracks);
    let of = |t: &Track| t.extra.get(TRACK).and_then(Value::as_str).map(str::to_string);
    // 曲の映像のトラックがあった所
    let place = old.iter().position(|t| t.kind == TrackKind::Video && of(t).is_some()).unwrap_or(0);
    let mut new: Vec<Track> = Vec::new();
    for t in tracks {
        let key = of(t);
        let mut own = match key.as_ref().and_then(|k| old.iter().position(|o| o.kind == TrackKind::Video && of(o).as_ref() == Some(k))) {
            Some(i) => old.remove(i),
            None => {
                let mut o = Track::new(p.alloc_id("t"), TrackKind::Video, t.name.clone());
                o.extra = t.extra.clone();
                o
            }
        };
        let (mut before, other): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut own.clips).into_iter().partition(|c| c.extra.contains_key(NOTE));
        own.clips = other;
        let mut index: HashMap<String, usize> = before.iter().enumerate().map(|(i, c)| (c.extra[NOTE].to_string(), i)).collect();
        let list = t
            .clips
            .iter()
            .map(|c| {
                let mut c = c.clone();
                let l = look(&c);
                c.extra.insert(LOOK.into(), l);
                match c.extra.get(NOTE).and_then(|n| index.remove(&n.to_string())) {
                    Some(i) => keep(&std::mem::replace(&mut before[i], c.clone()), c),
                    None => {
                        c.id = p.alloc_id("c");
                        c
                    }
                }
            })
            .collect();
        fill(&mut own, list);
        new.push(own);
    }
    // なくなった曲のトラックは、手で置いたものだけを残す
    for t in old.iter_mut().filter(|t| t.kind == TrackKind::Video && of(t).is_some()) {
        t.clips.retain(|c| !c.extra.contains_key(NOTE));
    }
    old.retain(|t| t.kind != TrackKind::Video || of(t).is_none() || !t.clips.is_empty());
    let place = place.min(old.len());
    old.splice(place..place, new);
    // 曲の音
    let whole = |c: &Clip| c.start == Rational::ZERO && c.source_in == Rational::ZERO && c.speed == Rational::ONE;
    let is_song = |c: &Clip| matches!(&c.source, ClipSource::Media { media_id: m, .. } if m == media_id);
    let silent = found_none(&old, media_id);
    match old.iter_mut().find(|t| of(t).as_deref() == Some(AUDIO)) {
        Some(t) => {
            // 頭から終わりまで置いたままなら、曲の新しい長さに
            if let [c] = &mut t.clips[..]
                && is_song(c)
                && whole(c)
            {
                c.duration = long;
            }
        }
        None if silent => {
            let mut t = Track::new(p.alloc_id("t"), TrackKind::Audio, TrackKind::Audio.default_name(1));
            t.extra.insert(TRACK.into(), json!(AUDIO));
            t.clips.push(Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: media_id.into(), stream_index: None }, Rational::ZERO, Rational::ZERO, long));
            old.push(t);
        }
        None => {}
    }
    p.sequences[at].tracks = old;
    Ok(id)
}

/// 曲の音が、まだどこにも置いていないか（手でほかのトラックへ移したものは、足さない）
fn found_none(tracks: &[Track], media_id: &str) -> bool {
    !tracks.iter().flat_map(|t| &t.clips).any(|c| matches!(&c.source, ClipSource::Media { media_id: m, .. } if m == media_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Command, Editor};
    use crate::project::{Media, MediaInfo, Transform};

    fn sec(v: f64) -> Rational {
        Rational::from_seconds_f64(v, 1000)
    }

    fn clip(note: i64, start: f64, len: f64, flip: bool) -> Clip {
        let mut c = Clip::new("x".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, sec(start), sec(note as f64), sec(len));
        c.transform = Some(Transform { x: 0.0, y: 0.0, scale: 1.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        c.extra.insert(NOTE.into(), json!(["c1", note, 0, 0]));
        if flip {
            let mut e = VideoEffect::new(EffectKind::Transform3d, 1);
            e.set("rot_y", 180.0);
            c.effects.push(e);
        }
        c
    }

    fn track(id: &str, clips: Vec<Clip>) -> Track {
        let mut t = Track::new("y".into(), TrackKind::Video, "スライス");
        t.extra.insert(TRACK.into(), json!(id));
        t.clips = clips;
        t
    }

    fn project() -> Editor {
        let mut p = Project::new("p", Default::default());
        for (id, path) in [("m1", "曲.wv"), ("m2", "a.mp4")] {
            let info: MediaInfo = serde_json::from_value(json!({ "duration": "10" })).unwrap();
            p.media.push(Media { info: Some(info), ..serde_json::from_value(json!({ "id": id, "path": path })).unwrap() });
        }
        p.next_id = 10;
        Editor::new(p)
    }

    fn go(e: &mut Editor, tracks: Vec<Track>) -> String {
        e.apply(Command::SetSongFilm { media_id: "m1".into(), name: "曲 の映像".into(), settings: None, tracks }).unwrap().created[0].clone()
    }

    #[test]
    fn a_song_gets_one_group_with_its_sound() {
        let mut e = project();
        let id = go(&mut e, vec![track("t1", vec![clip(1, 0.0, 0.5, false), clip(2, 0.5, 0.5, true)])]);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!((s.kind, s.name.as_str(), s.tracks.len()), (SequenceKind::Group, "曲 の映像", 2));
        assert_eq!((s.tracks[1].kind, s.tracks[1].clips[0].duration), (TrackKind::Audio, Rational::integer(10)));
        let ids: std::collections::HashSet<&String> = s.tracks.iter().flat_map(|t| std::iter::once(&t.id).chain(t.clips.iter().map(|c| &c.id))).collect();
        assert_eq!(ids.len(), 5);
        assert_eq!(e.project.song_film("m1").map(|s| &s.id), Some(&id));
        // もう 1 度作っても増えない。取り消せる
        assert_eq!(go(&mut e, vec![track("t1", vec![clip(1, 0.0, 0.5, false)])]), id);
        assert_eq!((e.project.sequences.iter().filter(|s| s.kind == SequenceKind::Group).count(), e.project.sequence(&id).unwrap().tracks[0].clips.len()), (1, 1));
        e.undo();
        assert_eq!(e.project.sequence(&id).unwrap().tracks[0].clips.len(), 2);
        // 素材のないクリップは断る
        let mut bad = clip(1, 0.0, 0.5, false);
        bad.source = ClipSource::Media { media_id: "zz".into(), stream_index: None };
        assert!(e.apply(Command::SetSongFilm { media_id: "m1".into(), name: String::new(), settings: None, tracks: vec![track("t1", vec![bad])] }).is_err());
    }

    #[test]
    fn edits_made_in_the_video_editor_are_kept() {
        let mut e = project();
        let id = go(&mut e, vec![track("t1", vec![clip(1, 0.0, 0.5, false), clip(2, 0.5, 0.5, true), clip(3, 1.0, 0.5, false), clip(4, 1.5, 0.5, true)])]);
        {
            let s = e.project.sequence_mut(&id).unwrap();
            let c = &mut s.tracks[0].clips;
            // 1 つ目に色のエフェクト、2 つ目は左右の入れ替えを外す、3 つ目は大きさを変える
            c[0].effects.push(VideoEffect::new(EffectKind::Invert, 7));
            c[1].effects.clear();
            c[2].transform.as_mut().unwrap().scale = 3.0;
            // 自分で足したトラックと、後ろに置いたクリップ
            let mut own = Clip::new("own".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, sec(3.0), Rational::ZERO, sec(1.0));
            own.gain_db = -3.0;
            c.push(own);
            s.tracks.push(Track::new("mine".into(), TrackKind::Video, "文字"));
        }
        let before: Vec<String> = e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.id.clone()).collect();
        // 曲を直した: 2 番と 3 番がずれ、左右が入れ替わり、4 番が消えて 5 番が増えた。もう 1 つのトラックも
        let list = vec![clip(1, 0.0, 0.4, true), clip(2, 0.4, 0.6, true), clip(3, 1.2, 0.3, true), clip(5, 2.0, 0.5, false), clip(6, 2.8, 0.5, false)];
        assert_eq!(go(&mut e, vec![track("t1", list), track("t2", vec![clip(9, 0.0, 1.0, false)])]), id);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!(s.tracks.iter().map(|t| (t.kind, t.name.as_str())).collect::<Vec<_>>(), [(TrackKind::Video, "スライス"), (TrackKind::Video, "スライス"), (TrackKind::Audio, "Audio 1"), (TrackKind::Video, "文字")]);
        let c = &s.tracks[0].clips;
        // 自分で置いたクリップに重なるもの（6 番）は、入れない
        assert_eq!(c.iter().map(|c| c.start.as_f64()).collect::<Vec<_>>(), [0.0, 0.4, 1.2, 2.0, 3.0]);
        assert_eq!([&c[0].id, &c[1].id, &c[2].id, &c[4].id], [&before[0], &before[1], &before[2], &before[4]]);
        assert_eq!(c[0].effects.iter().map(|e| (e.kind, e.id)).collect::<Vec<_>>(), [(EffectKind::Transform3d, 8), (EffectKind::Invert, 7)]);
        assert!(c[1].effects.is_empty() && c[2].effects.len() == 1);
        assert_eq!((c[1].transform.as_ref().unwrap().scale, c[2].transform.as_ref().unwrap().scale), (1.5, 3.0));
        assert_eq!((c[1].duration.as_f64(), c[4].gain_db), (0.6, -3.0));
        // 映像がなくなったら、自分で置いたものだけが残る
        go(&mut e, vec![]);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!(s.tracks.iter().map(|t| t.clips.len()).collect::<Vec<_>>(), [1, 1, 0]);
        // 保存して開いても、同じ曲のグループだと分かる
        let p: Project = serde_json::from_str(&serde_json::to_string(&e.project).unwrap()).unwrap();
        assert_eq!(p.song_film("m1").map(|s| s.id.clone()), Some(id));
    }
}

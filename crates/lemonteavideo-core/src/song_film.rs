//! 作曲プロジェクト（音声編集の `.ltvsong`）のスライサーの映像を、グループとして持つ所。
//!
//! 並び（トラックとクリップ）は、曲の側（`lemonteavideo_song::film`）で作って渡す。曲を直して作り直したときは、
//! - 曲の側で変わっていない音符は、動画編集で直したもの（分割・トリム・移動・速さ・消したことも）を、そのまま残す
//! - 変わった音符は、動いた分だけずらして、エフェクト・色・位置などは引き継ぐ
//!
//! 見分けるために、前に曲から作ったときの値を、トラックに残しておく（`MADE`）。

use crate::command::CommandError;
use crate::effects::{EffectKind, VideoEffect};
use crate::project::{Clip, ClipSource, Project, Sequence, SequenceKind, SequenceSettings, Track, TrackKind, Transform};
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};

/// グループが、どの曲のものか（`Sequence::extra`。値は `{ "media": 曲の素材の ID, "files": 曲の側の動画の場所 → 素材の ID }`）。
/// 曲の素材（`Media::extra`）には、グループを作ったことがあれば true（消したグループを、読み込み直すたびに作り直さないように）
pub const GROUP: &str = "song_film";
/// 曲のどのトラックのものか（`Track::extra`。値は曲のトラックの ID。曲の音のトラックは "audio"）
pub const TRACK: &str = "song_track";
/// もとの音符（`Clip::extra`。曲の側が決めた、重ならない値）
pub const NOTE: &str = "slice";
/// 作ったときの見た目（`Clip::extra`。値は `[x, y, 拡大, 左右の入れ替え]`）。あとから手で変えたかどうかを見分ける
pub const LOOK: &str = "slice_look";
/// 前に曲から作ったときの値（`Track::extra`。値は、音符 → `Made`。曲の音のトラックでは、曲の長さ）
const MADE: &str = "song_made";
/// 曲の側で鳴らしていなかった（ミュートなど）ので、隠した（`Track::extra`）
const SILENT: &str = "song_silent";
const AUDIO: &str = "audio";

/// 曲から作ったときの、クリップの置き方: 始まり・素材の中の始まり・長さ・速さ・静止・逆再生・素材
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Made(Rational, Rational, Rational, Rational, bool, bool, String);

impl Made {
    fn of(c: &Clip) -> Made {
        Made(c.start, c.source_in, c.duration, c.speed, c.freeze, c.reverse, media(c).unwrap_or_default().into())
    }

    fn end(&self) -> Rational {
        self.0 + self.2
    }
}

fn media(c: &Clip) -> Option<&str> {
    if let ClipSource::Media { media_id, .. } = &c.source { Some(media_id) } else { None }
}

/// 曲の素材 `media_id` の、映像のグループか
fn shows(s: &Sequence, media_id: &str) -> bool {
    s.kind == SequenceKind::Group && s.extra.get(GROUP).and_then(|g| g.get("media")).and_then(Value::as_str) == Some(media_id)
}

impl Project {
    /// 曲の素材 `media_id` の、映像のグループ（複製したものも）
    pub fn song_films<'a>(&'a self, media_id: &'a str) -> impl Iterator<Item = &'a Sequence> {
        self.sequences.iter().filter(move |s| shows(s, media_id))
    }

    pub fn song_film(&self, media_id: &str) -> Option<&Sequence> {
        self.sequences.iter().find(|s| shows(s, media_id))
    }

    /// 曲の素材 `media_id` の映像のグループを作ったことがあって、今はない（利用者が消した）
    pub fn song_film_removed(&self, media_id: &str) -> bool {
        self.media(media_id).is_some_and(|m| m.extra.get(GROUP) == Some(&json!(true))) && self.song_film(media_id).is_none()
    }
}

/// グループ `s` の、曲の側の動画の場所 → 素材の ID（前に作ったとき）
pub fn files(s: &Sequence) -> BTreeMap<String, String> {
    s.extra.get(GROUP).and_then(|g| serde_json::from_value(g.get("files")?.clone()).ok()).unwrap_or_default()
}

/// 写したクリップを、もとの音符から切り離す（貼り付け・静止画。作り直したときに、もとのクリップと取り違えないように）
pub(crate) fn cut_loose(c: &mut Clip) {
    c.extra.remove(NOTE);
    c.extra.remove(LOOK);
}

/// 解像度に合わせて配置を `k` 倍したとき、作ったときの見た目も合わせる（手で変えたものと取り違えないように）
pub(crate) fn resized(c: &mut Clip, k: f64) {
    if let Some(Value::Array(v)) = c.extra.get_mut(LOOK) {
        for x in v.iter_mut().take(3) {
            *x = json!(x.as_f64().unwrap_or(0.0) * k);
        }
    }
}

/// 左右を入れ替えるエフェクトか
fn is_flip(e: &VideoEffect) -> bool {
    e.kind == EffectKind::Transform3d && !e.off && e.get("rot_y") == 180.0 && e.get("rot_x") == 0.0
}

/// 今の見た目
fn look(c: &Clip) -> ([f64; 3], bool) {
    let t = c.transform.as_ref();
    ([t.map_or(0.0, |t| t.x), t.map_or(0.0, |t| t.y), t.map_or(1.0, |t| t.scale)], c.effects.iter().any(is_flip))
}

/// 新しい見た目にする。手で変えた位置・拡大と、外した左右の入れ替えは、そのまま
fn restyle(c: &mut Clip, new: &Clip) {
    let ((now, flipped), (to, flip)) = (look(c), look(new));
    let was = c.extra.get(LOOK).and_then(Value::as_array).cloned().unwrap_or_default();
    let place = |i: usize| was.get(i).and_then(Value::as_f64);
    let had = was.get(3) == Some(&json!(true));
    if (0..3).all(|i| place(i).is_some_and(|w| (w - now[i]).abs() < 1e-6 * w.abs().max(1.0))) && now != to {
        let t = c.transform.get_or_insert(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        (t.x, t.y, t.scale) = (to[0], to[1], to[2]);
        // 解像度を変える前の値は、もう使えない
        c.layout_base = None;
    }
    // 位置と拡大を手で変えていても、次からは新しい値と比べる（変えたことは、値の違いで分かる）
    let removed = had && !flipped;
    match (c.effects.iter().position(is_flip), flip && !removed) {
        (Some(i), false) if had => drop(c.effects.remove(i)),
        (None, true) => {
            let mut e = VideoEffect::new(EffectKind::Transform3d, c.effects.iter().map(|e| e.id).max().unwrap_or(0) + 1);
            e.set("rot_y", 180.0);
            c.effects.insert(0, e);
        }
        _ => {}
    }
    c.extra.insert(LOOK.into(), json!([to[0], to[1], to[2], flip || removed]));
}

/// 曲の側で `was` から `new` に変わった音符のクリップ（分けてあれば、いくつも）を、付いていかせる
fn follow(mut list: Vec<Clip>, was: &Made, new: &Made, made: &Clip) -> Vec<Clip> {
    if was == new {
        return list;
    }
    list.sort_by_key(|c| c.start);
    // 速さ・向き・素材が変わったら、置き方は作り直す（いちばん前のものの、エフェクトなどを引き継ぐ）
    if (was.3, was.4, was.5, &was.6) != (new.3, new.4, new.5, &new.6) || new.5 && was.2 != new.2 {
        list.truncate(1);
        for c in &mut list {
            c.shift_keyframes(new.1 - c.source_in);
            (c.source, c.start, c.source_in, c.duration) = (made.source.clone(), new.0, new.1, new.2);
            (c.speed, c.freeze, c.reverse) = (new.3, new.4, new.5);
        }
        return list;
    }
    let (by, into) = (new.0 - was.0, new.1 - was.1);
    for c in &mut list {
        // 終わりまであるものは、新しい終わりまで。音符の外へ動かしたものは、ずらすだけ
        let (last, outside) = (c.end() == was.end(), c.start >= was.end() || c.end() <= was.0);
        c.start = c.start + by;
        c.source_in = c.source_in + into;
        c.shift_keyframes(into);
        if last || !outside && c.end() > new.end() {
            c.duration = new.end() - c.start;
        }
    }
    list.retain(|c| c.duration > Rational::ZERO && !c.start.is_negative() && !c.source_in.is_negative());
    list
}

/// `list` を、空いている所に置く（先に置いたものを優先。頭が空いていれば、次のものの手前まで）
fn place(clips: &mut Vec<Clip>, list: Vec<Clip>) {
    for mut c in list {
        if clips.iter().any(|o| o.start <= c.start && c.start < o.end()) {
            continue;
        }
        if let Some(n) = clips.iter().filter(|o| o.start > c.start && o.start < c.end()).map(|o| o.start).min() {
            c.duration = n - c.start;
        }
        clips.push(c);
    }
    clips.sort_by_key(|c| c.start);
}

/// 曲のトラック 1 つ分の映像を、今のトラック `own` に合わせる
fn renew(own: &mut Track, t: &Track, id: &mut dyn FnMut() -> String) {
    let was: BTreeMap<String, Made> = own.extra.get(MADE).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    let (made, hand): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut own.clips).into_iter().partition(|c| c.extra.contains_key(NOTE));
    let mut old: HashMap<String, Vec<Clip>> = HashMap::new();
    for c in made {
        old.entry(c.extra[NOTE].to_string()).or_default().push(c);
    }
    let mut now: BTreeMap<String, Made> = BTreeMap::new();
    // 変わっていないもの・変わったもの・新しいもの
    let (mut same, mut moved, mut fresh) = (Vec::new(), Vec::new(), Vec::new());
    for c in &t.clips {
        let Some(key) = c.extra.get(NOTE).map(Value::to_string) else { continue };
        let mut mine = old.remove(&key).unwrap_or_default();
        let before = was.get(&key);
        // 動画が見つからない: 前のまま
        if media(c) == Some("") {
            now.extend(before.cloned().map(|b| (key, b)));
            same.extend(mine);
            continue;
        }
        let new = Made::of(c);
        match before {
            // 消してあれば、消したまま
            Some(_) if mine.is_empty() => {}
            Some(b) => {
                mine = follow(mine, b, &new, c);
                mine.iter_mut().for_each(|m| restyle(m, c));
                if *b == new { same.extend(mine) } else { moved.extend(mine) }
            }
            None => {
                let mut c = c.clone();
                c.id = id();
                let ([x, y, scale], flip) = look(&c);
                c.extra.insert(LOOK.into(), json!([x, y, scale, flip]));
                fresh.push(c);
            }
        }
        now.insert(key, new);
    }
    own.clips = hand;
    for list in [same, moved, fresh] {
        place(&mut own.clips, list);
    }
    own.extra.insert(MADE.into(), serde_json::to_value(now).unwrap_or_default());
}

/// 曲の側で鳴らしているかを写す。変わったときだけ（手で隠した・出したものは、そのまま）
fn hide(own: &mut Track, silent: bool) {
    let was = own.extra.get(SILENT) == Some(&json!(true));
    if was != silent {
        own.muted = silent;
        if silent { drop(own.extra.insert(SILENT.into(), json!(true))) } else { drop(own.extra.remove(SILENT)) }
    }
}

/// グループの中身を、曲から作った `tracks` に合わせる。`timeline_id` がなければ、新しく作る。グループの ID を返す。
/// `tracks` の ID は付け直す。`Track::muted` は、曲の側で鳴らしていないもの。素材の ID が空のクリップは、動画が見つからないもの
pub(crate) fn set(p: &mut Project, media_id: &str, timeline_id: Option<&str>, name: &str, settings: Option<&SequenceSettings>, files: &BTreeMap<String, String>, tracks: &[Track]) -> Result<String, CommandError> {
    let m = p.media(media_id).ok_or_else(|| CommandError::NotFound(tf!("素材 {}", media_id)))?;
    let long = m.info.as_ref().map(|i| i.duration).filter(|d| *d > Rational::ZERO).ok_or_else(|| CommandError::Invalid(tf!("{id} の情報がありません", id = media_id)))?;
    for c in tracks.iter().flat_map(|t| &t.clips) {
        let ok = media(c).is_some_and(|m| m.is_empty() || p.media(m).is_some());
        if !ok || c.duration <= Rational::ZERO || c.start.is_negative() || c.source_in.is_negative() || c.speed <= Rational::ZERO {
            return Err(CommandError::Invalid(tr!("クリップの位置か長さが正しくありません").into()));
        }
    }
    let id = match timeline_id {
        Some(id) if p.song_films(media_id).any(|s| s.id == id) => id.to_string(),
        Some(id) => return Err(CommandError::NotFound(id.into())),
        None => {
            let id = p.alloc_id("s");
            let settings = settings.cloned().unwrap_or_else(|| p.settings.clone());
            p.sequences.push(Sequence { id: id.clone(), name: name.into(), kind: SequenceKind::Group, settings, tracks: vec![], legacy_angles: vec![], markers: vec![], extra: Map::new() });
            if let Some(m) = p.media.iter_mut().find(|m| m.id == media_id) {
                m.extra.insert(GROUP.into(), json!(true));
            }
            id
        }
    };
    let Some(at) = p.sequences.iter().position(|s| s.id == id) else { return Err(CommandError::NotFound(id)) };
    p.sequences[at].extra.insert(GROUP.into(), json!({ "media": media_id, "files": files }));
    let cuts = crate::command::cut_transitions(&p.sequences[at]);
    let mut old = std::mem::take(&mut p.sequences[at].tracks);
    let of = |t: &Track| t.extra.get(TRACK).and_then(Value::as_str).map(str::to_string);
    let film = |t: &Track| t.kind == TrackKind::Video && of(t).is_some();
    // 曲の映像のトラックがあった所
    let first = old.iter().position(film).unwrap_or(0);
    let mut new: Vec<Track> = Vec::new();
    for t in tracks {
        let mut own = match old.iter().position(|o| film(o) && of(o) == of(t)) {
            Some(i) => old.remove(i),
            // 鳴らしていないトラックは、前からあるものだけ
            None if t.muted => continue,
            None => {
                let mut o = Track::new(p.alloc_id("t"), TrackKind::Video, t.name.clone());
                o.extra = t.extra.clone();
                o
            }
        };
        // ロックしたトラックは、そのまま
        if !own.locked {
            renew(&mut own, t, &mut || p.alloc_id("c"));
            hide(&mut own, t.muted);
        }
        new.push(own);
    }
    // なくなった曲のトラックは、手で置いたものだけを残す
    let mut gone: Vec<String> = Vec::new();
    for t in old.iter_mut().filter(|t| film(t) && !t.locked) {
        t.clips.retain(|c| !c.extra.contains_key(NOTE));
        if t.clips.is_empty() {
            gone.push(t.id.clone());
        }
    }
    old.retain(|t| !gone.contains(&t.id));
    let first = first.min(old.len());
    old.splice(first..first, new);
    for t in &mut old {
        t.matte.take_if(|m| gone.contains(&m.track_id));
    }
    // 曲の音
    let is_song = |c: &Clip| media(c) == Some(media_id);
    match old.iter_mut().find(|t| of(t).as_deref() == Some(AUDIO)) {
        Some(t) => {
            // 作ったときのまま、頭から終わりまで置いてあれば、曲の新しい長さに
            let was: Option<Rational> = t.extra.get(MADE).and_then(|v| serde_json::from_value(v.clone()).ok());
            if let ([c], Some(was)) = (&mut t.clips[..], was)
                && !t.locked
                && is_song(c)
                && (c.start, c.source_in, c.speed, c.duration) == (Rational::ZERO, Rational::ZERO, Rational::ONE, was)
            {
                c.duration = long;
                t.extra.insert(MADE.into(), json!(long));
            }
        }
        // 足すのは、グループを作るときだけ（消してあれば、消したまま）
        None if timeline_id.is_none() => {
            let mut t = Track::new(p.alloc_id("t"), TrackKind::Audio, TrackKind::Audio.default_name(1));
            t.extra.insert(TRACK.into(), json!(AUDIO));
            t.extra.insert(MADE.into(), json!(long));
            t.clips.push(Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: media_id.into(), stream_index: None }, Rational::ZERO, Rational::ZERO, long));
            old.push(t);
        }
        None => {}
    }
    p.sequences[at].tracks = old;
    crate::command::drop_broken_cuts(&mut p.sequences[at], &cuts);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Command, Editor, LayoutAdjust};
    use crate::project::{Media, MediaInfo};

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

    fn command(e: &Editor, tracks: Vec<Track>) -> Command {
        Command::SetSongFilm { media_id: "m1".into(), timeline_id: e.project.song_film("m1").map(|s| s.id.clone()), name: "曲 の映像".into(), settings: None, files: Default::default(), tracks }
    }

    fn go(e: &mut Editor, tracks: Vec<Track>) -> String {
        let c = command(e, tracks);
        e.apply(c).unwrap().created[0].clone()
    }

    /// (音符の番号, 始まり, 素材の中の始まり, 長さ) の並び
    fn times(e: &Editor, id: &str, i: usize) -> Vec<(i64, f64, f64, f64)> {
        e.project.sequence(id).unwrap().tracks[i].clips.iter().map(|c| (c.extra.get(NOTE).map_or(0, |n| n[1].as_i64().unwrap()), c.start.as_f64(), c.source_in.as_f64(), c.duration.as_f64())).collect()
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
        let c = command(&e, vec![track("t1", vec![bad])]);
        assert!(e.apply(c).is_err());
    }

    #[test]
    fn looks_made_in_the_video_editor_are_kept() {
        let mut e = project();
        let id = go(&mut e, vec![track("t1", vec![clip(1, 0.0, 0.5, false), clip(2, 0.5, 0.5, true), clip(3, 1.0, 0.5, false), clip(4, 1.5, 0.5, true)])]);
        {
            let s = e.project.sequence_mut(&id).unwrap();
            let c = &mut s.tracks[0].clips;
            // 1 つ目に色のエフェクトと不透明度、2 つ目は左右の入れ替えを外す、3 つ目は大きさを変える
            c[0].effects.push(VideoEffect::new(EffectKind::Invert, 7));
            c[0].transform.as_mut().unwrap().opacity = 0.5;
            c[1].effects.clear();
            c[2].transform.as_mut().unwrap().scale = 3.0;
            // 自分で足したトラックと、後ろに置いたクリップ
            let mut own = Clip::new("own".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, sec(3.0), Rational::ZERO, sec(1.0));
            own.gain_db = -3.0;
            c.push(own);
            s.tracks.push(Track::new("mine".into(), TrackKind::Video, "文字"));
        }
        let before: Vec<String> = e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.id.clone()).collect();
        // 曲を直した: 2 番と 3 番がずれ、左右が入れ替わり、4 番が消えて 5 番が増えた。画面の分け方も変わって、小さくなった
        let mut list = vec![clip(1, 0.0, 0.4, true), clip(2, 0.4, 0.6, true), clip(3, 1.2, 0.3, true), clip(5, 2.0, 0.5, false), clip(6, 2.8, 0.5, false), clip(7, 3.5, 0.2, false)];
        list.iter_mut().for_each(|c| c.transform.as_mut().unwrap().scale = 0.75);
        assert_eq!(go(&mut e, vec![track("t1", list), track("t2", vec![clip(9, 0.0, 1.0, false)])]), id);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!(s.tracks.iter().map(|t| (t.kind, t.name.as_str())).collect::<Vec<_>>(), [(TrackKind::Video, "スライス"), (TrackKind::Video, "スライス"), (TrackKind::Audio, "Audio 1"), (TrackKind::Video, "文字")]);
        let c = &s.tracks[0].clips;
        // 自分で置いたクリップに重なるもの: 頭が空いていれば手前まで（6 番）、なければ入れない（7 番）
        assert_eq!(times(&e, &id, 0).iter().map(|c| (c.0, c.1, c.3)).collect::<Vec<_>>(), [(1, 0.0, 0.4), (2, 0.4, 0.6), (3, 1.2, 0.3), (5, 2.0, 0.5), (6, 2.8, 0.2), (0, 3.0, 1.0)]);
        assert_eq!([&c[0].id, &c[1].id, &c[2].id, &c[5].id], [&before[0], &before[1], &before[2], &before[4]]);
        assert_eq!(c[0].effects.iter().map(|e| (e.kind, e.id)).collect::<Vec<_>>(), [(EffectKind::Transform3d, 8), (EffectKind::Invert, 7)]);
        assert!(c[1].effects.is_empty() && c[2].effects.len() == 1);
        let look = |c: &Clip| c.transform.as_ref().map(|t| (t.scale, t.opacity)).unwrap();
        assert_eq!((look(&c[0]), look(&c[1]), look(&c[2]), c[5].gain_db), ((0.75, 0.5), (0.75, 1.0), (3.0, 1.0), -3.0));
        // 外した左右の入れ替えは、入れ替わらない番になったあとも、外したまま。手で変えた大きさも
        for flip in [false, true] {
            go(&mut e, vec![track("t1", vec![clip(2, 0.4, 0.6, flip), clip(3, 1.2, 0.3, false)])]);
            let c = &e.project.sequence(&id).unwrap().tracks[0].clips;
            assert!(c[0].effects.is_empty() && look(&c[0]).0 == 1.5 && look(&c[1]).0 == 3.0, "{flip}");
        }
        // 映像がなくなったら、自分で置いたものだけが残る
        go(&mut e, vec![]);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!(s.tracks.iter().map(|t| t.clips.len()).collect::<Vec<_>>(), [1, 1, 0]);
        // 保存して開いても、同じ曲のグループだと分かる
        let p: Project = serde_json::from_str(&serde_json::to_string(&e.project).unwrap()).unwrap();
        assert_eq!(p.song_film("m1").map(|s| s.id.clone()), Some(id));
    }

    /// 曲の側で変わっていない音符は、分けた・縮めた・ずらした・消したまま。詰めた映像と音も、そのまま
    #[test]
    fn untouched_notes_stay_as_they_were_edited() {
        let mut e = project();
        let list = || vec![clip(1, 0.0, 1.0, false), clip(2, 1.0, 1.0, false), clip(3, 2.0, 1.0, false), clip(4, 3.0, 1.0, false)];
        let id = go(&mut e, vec![track("t1", list())]);
        let ids: Vec<String> = e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.id.clone()).collect();
        let b = e.apply(Command::SplitClip { timeline_id: id.clone(), clip_id: ids[0].clone(), at: sec(0.4) }).unwrap().created[0].clone();
        e.project.sequence_mut(&id).unwrap().tracks[0].clips[1].effects.push(VideoEffect::new(EffectKind::Invert, 3));
        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: ids[1].clone(), start: None, source_in: Some(sec(2.25)), duration: Some(sec(0.5)) }).unwrap();
        // 3 番を消して、曲の音も一緒に詰める
        let mut a = e.project.sequence(&id).unwrap().tracks[1].clips[0].id.clone();
        let mut mid = String::new();
        for at in [2.0, 3.0] {
            mid = std::mem::replace(&mut a, String::new());
            a = e.apply(Command::SplitClip { timeline_id: id.clone(), clip_id: mid.clone(), at: sec(at) }).unwrap().created[0].clone();
        }
        e.apply(Command::RippleDelete { timeline_id: id.clone(), clip_ids: vec![ids[2].clone(), mid] }).unwrap();
        let before = e.project.sequence(&id).unwrap().clone();
        go(&mut e, vec![track("t1", list())]);
        let s = e.project.sequence(&id).unwrap();
        assert_eq!(s.tracks.iter().map(|t| &t.clips).collect::<Vec<_>>(), before.tracks.iter().map(|t| &t.clips).collect::<Vec<_>>());
        // 1 番の音符を 0.1 秒遅らせて短くし、中身の始まりも変えた: 分けた 2 つが付いていき、終わりは新しい終わりに
        let mut new = list();
        (new[0].start, new[0].duration, new[0].source_in) = (sec(0.1), sec(0.8), sec(1.5));
        go(&mut e, vec![track("t1", new)]);
        let t = times(&e, &id, 0);
        assert_eq!(t[..3], [(1, 0.1, 1.5, 0.4), (1, 0.5, 1.9, 0.4), (2, 1.0, 2.25, 0.5)], "{t:?}");
        let c = &e.project.sequence(&id).unwrap().tracks[0].clips[1];
        assert!(c.id == b && c.effects.len() == 1 && !t.iter().any(|x| x.0 == 3));
        // 速さが変わったら、前のもの 1 つにまとめて置き直す
        let mut new = list();
        new[0].speed = Rational::integer(2);
        go(&mut e, vec![track("t1", new)]);
        assert_eq!(times(&e, &id, 0)[..2], [(1, 0.0, 1.0, 1.0), (2, 1.0, 2.25, 0.5)]);
        // 音のトラックを消したら、戻さない
        let a = e.project.sequence(&id).unwrap().tracks[1].id.clone();
        e.apply(Command::RemoveTrack { timeline_id: id.clone(), track_id: a }).unwrap();
        go(&mut e, vec![track("t1", list())]);
        assert_eq!(e.project.sequence(&id).unwrap().tracks.len(), 1);
    }

    /// 音符の素材の所が変わったら、キーフレームも一緒にずらす。曲が長くなったら、置いたままの音も伸ばす（縮めてあれば、そのまま）
    #[test]
    fn keyframes_and_the_sound_follow_the_song() {
        let mut e = project();
        let id = go(&mut e, vec![track("t1", vec![clip(1, 0.0, 1.0, false)])]);
        let keys = vec![crate::Keyframe::new(sec(1.0), 1.0), crate::Keyframe::new(sec(2.0), 0.0)];
        e.project.sequence_mut(&id).unwrap().tracks[0].clips[0].keyframes.insert(crate::keyframe::Param::Opacity, keys);
        let mut c = clip(1, 0.0, 1.0, false);
        c.source_in = sec(6.0);
        go(&mut e, vec![track("t1", vec![c.clone()])]);
        let at = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips[0].keyframes[&crate::keyframe::Param::Opacity].iter().map(|k| k.time.as_f64()).collect::<Vec<_>>();
        assert_eq!(at(&e), [6.0, 7.0]);
        let long = |e: &mut Editor, v: i64| e.project.media.iter_mut().find(|m| m.id == "m1").unwrap().info.as_mut().unwrap().duration = Rational::integer(v);
        let sound = |e: &Editor| e.project.sequence(&id).unwrap().tracks[1].clips[0].duration.as_f64();
        long(&mut e, 12);
        go(&mut e, vec![track("t1", vec![c.clone()])]);
        assert_eq!(sound(&e), 12.0);
        e.project.sequence_mut(&id).unwrap().tracks[1].clips[0].duration = sec(5.0);
        long(&mut e, 14);
        go(&mut e, vec![track("t1", vec![c])]);
        assert_eq!(sound(&e), 5.0);
    }

    /// ロックしたトラックは変えない。なくしたトラックを指すマットは外す。貼った写し・静止画は、もとの音符とは別のもの
    #[test]
    fn locks_mattes_and_copies_are_respected() {
        let mut e = project();
        let two = |n: f64| vec![track("t1", vec![clip(1, n, 1.0, false)]), track("t2", vec![clip(2, n, 1.0, false)])];
        let id = go(&mut e, two(0.0));
        let ids: Vec<String> = e.project.sequence(&id).unwrap().tracks.iter().map(|t| t.id.clone()).collect();
        {
            let s = e.project.sequence_mut(&id).unwrap();
            s.tracks[0].locked = true;
            s.tracks[1].matte = Some(crate::TrackMatte { track_id: ids[0].clone(), mode: crate::MatteMode::Alpha });
        }
        go(&mut e, two(0.5));
        assert_eq!((times(&e, &id, 0)[0].1, times(&e, &id, 1)[0].1), (0.0, 0.5));
        e.project.sequence_mut(&id).unwrap().tracks[0].locked = false;
        go(&mut e, two(0.5)[1..].to_vec());
        let s = e.project.sequence(&id).unwrap();
        assert!(s.tracks.len() == 2 && s.tracks[0].matte.is_none() && s.tracks[0].id == ids[1]);
        // 写しと静止画
        let c = s.tracks[0].clips[0].clone();
        e.apply(Command::PasteClips { timeline_id: id.clone(), at: sec(4.0), clips: vec![crate::command::PastedClip { kind: TrackKind::Video, track: 0, clip: Clip { start: Rational::ZERO, ..c.clone() }, color_group: None }] }).unwrap();
        e.apply(Command::InsertFreezeFrame { timeline_id: id.clone(), clip_id: c.id.clone(), at: sec(1.0), duration: sec(1.0), placement: crate::command::FreezePlacement::Insert }).unwrap();
        let before = times(&e, &id, 0);
        assert_eq!(before.iter().map(|c| c.0).collect::<Vec<_>>(), [2, 0, 2, 0], "{before:?}");
        go(&mut e, two(0.5)[1..].to_vec());
        assert_eq!(times(&e, &id, 0), before);
    }

    /// グループの解像度を変えて、配置を合わせたあとでも、手で変えたものと取り違えない
    #[test]
    fn a_resized_group_still_follows() {
        let mut e = project();
        let id = go(&mut e, vec![track("t1", vec![clip(1, 0.0, 1.0, false), clip(2, 1.0, 1.0, false)])]);
        e.project.sequence_mut(&id).unwrap().tracks[0].clips[1].transform.as_mut().unwrap().scale = 2.0;
        let set = e.project.sequence(&id).unwrap().settings.clone();
        let half = SequenceSettings { width: set.width / 2, height: set.height / 2, ..set };
        e.apply(Command::SetTimelineSettings { timeline_id: id.clone(), settings: half, adjust: Some(LayoutAdjust::Fit) }).unwrap();
        let mut new = vec![clip(1, 0.0, 1.0, false), clip(2, 1.0, 1.0, false)];
        new.iter_mut().for_each(|c| c.transform.as_mut().unwrap().scale = 0.3);
        go(&mut e, vec![track("t1", new)]);
        let c = &e.project.sequence(&id).unwrap().tracks[0].clips;
        assert_eq!((c[0].transform.as_ref().unwrap().scale, c[0].layout_base.is_none(), c[1].transform.as_ref().unwrap().scale), (0.3, true, 1.0));
    }
}

//! スライサーで鳴らした音符から、映像の並びを作る。
//!
//! - `reels`: トラックごとの、場面の並び（時刻は秒）
//! - `plan`: 動画編集のプロジェクトに、映像のグループを作る（今の曲に合わせる）コマンド

use crate::model::{Song, Track, TrackKind, value_at};
use crate::slicer::{After, Long, Screen, Slicer};
use crate::time::TimeMap;
use lemonteavideo_core as core;
use lemonteavideo_core::Rational;
use lemonteavideo_core::song_film::{NOTE, TRACK};
use lemonteavideo_core::effects::{EffectKind, VideoEffect};
use lemonteavideo_core::project::{ClipSource, Sequence, SequenceSettings, Transform};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};

/// 1 曲に並べる場面の数の上限（くり返しの多い曲で、タイムラインが重くなりすぎないように）
pub const MOST: usize = 20_000;

/// 場面: 1 つの音符で映すもの
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    /// もとの音符: クリップ・音符の番号・何回目のくり返しか
    pub clip: String,
    pub note: u32,
    pub round: u32,
    pub slice: u32,
    pub media: String,
    /// 曲の中の、始まり・動きが止まる所・消える所（秒）
    pub start: f64,
    pub stop: f64,
    pub end: f64,
    /// 素材の中の始まりと長さ（秒）
    pub from: f64,
    pub secs: f64,
    pub speed: f64,
    pub reverse: bool,
    /// スライスの終わりまで来たら、頭に戻る（でなければ、最後のコマで止まる）
    pub repeat: bool,
    /// 左右を入れ替える
    pub flip: bool,
}

/// トラック 1 つ分の映像
#[derive(Clone, Debug, PartialEq)]
pub struct Reel {
    pub track: String,
    pub name: String,
    pub shots: Vec<Shot>,
}

/// オートメーションで、トラックがミュートになる所（秒）と、その時刻（拍）にミュートかどうか
fn muted<'a>(t: &'a Track, map: &TimeMap) -> (Vec<f64>, impl Fn(f64) -> bool + 'a) {
    let points = t.lanes.iter().find(|l| l.param == "mute" && l.on).map_or(&[][..], |l| &l.points);
    let off = |v: f64| v >= 0.5;
    let from = (0..points.len()).filter(|i| off(points[*i].value) && (*i == 0 || !off(points[i - 1].value))).map(|i| map.secs(points[i].at as f64)).collect();
    (from, move |at| value_at(points, at).is_some_and(off))
}

fn shots(song: &Song, map: &TimeMap, t: &Track, p: &Slicer) -> Vec<Shot> {
    let mut v: Vec<(f64, u8, Shot)> = Vec::new();
    let (_, silent) = muted(t, map);
    for c in t.clips.iter().filter(|c| !c.mute) {
        let Some(n) = c.as_notes() else { continue };
        for (at, len, x) in n.played() {
            if v.len() >= MOST {
                break;
            }
            if silent((c.at + at) as f64) {
                continue;
            }
            // 同じ鍵にいくつもあれば、映像のある、上のもの
            let Some(s) = p.at(x.key).find(|s| song.slice_media(s).is_some_and(|m| m.video.is_some())) else { continue };
            let (start, off) = (map.secs((c.at + at) as f64), map.secs((c.at + at + len) as f64));
            let speed = p.speed(s, x.key);
            let stop = start + p.runs(s, x.key, (off - start).max(1e-3));
            // 音を伸ばしている間は、最後のコマのまま
            let end = if p.long == Long::Hold { stop.max(off) } else { stop };
            let round = at.div_euclid(n.cycle.filter(|c| *c > 0).unwrap_or(i64::MAX)) as u32;
            v.push((start, x.key, Shot { clip: c.id.clone(), note: x.id, round, slice: s.id, media: s.media.clone(), start, stop, end, from: s.from, secs: s.secs, speed, reverse: s.reverse, repeat: p.long == Long::Repeat, flip: false }));
        }
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    v.into_iter().map(|x| x.2).collect()
}

/// 映像の出るスライサーのトラックか
pub fn shows(song: &Song, t: &Track) -> bool {
    t.kind == TrackKind::Notes && t.slicer().is_some_and(|p| p.film.on && p.slices.iter().any(|s| song.slice_media(s).is_some_and(|m| m.video.is_some())))
}

/// 映像の出るスライサーのトラックが、曲にあるか
pub fn any(song: &Song) -> bool {
    song.tracks.iter().any(|t| shows(song, t))
}

/// 鳴っているトラックごとの、場面の並び。重なった所は、新しい音の方を出す。
/// 書き出しに入らないもの（ミュート・自分だけに流すトラック）は、映さない
pub fn reels(song: &Song) -> Vec<Reel> {
    all(song).into_iter().filter(|r| r.1).map(|r| r.0).collect()
}

/// 映像のあるスライサーのトラックの全部（曲のトラックの順）と、映すものか
fn all(song: &Song) -> Vec<(Reel, bool)> {
    let map = song.map();
    let on = song.audible();
    let last = map.secs(song.end(&map) as f64);
    let video = |p: &Slicer| p.slices.iter().any(|s| song.slice_media(s).is_some_and(|m| m.video.is_some()));
    let mut list: Vec<(Reel, &Slicer, Vec<f64>, bool)> = song
        .tracks
        .iter()
        .filter_map(|t| {
            let p = t.slicer().filter(|p| t.kind == TrackKind::Notes && video(p))?;
            let shown = on.contains(&t.id) && !t.channel.cue && p.film.on;
            Some((Reel { track: t.id.clone(), name: t.name.clone(), shots: shots(song, &map, t, p) }, p.as_ref(), muted(t, &map).0, shown))
        })
        .filter(|r| !r.0.shots.is_empty())
        .collect();
    for (r, p, off, _) in &mut list {
        for i in 0..r.shots.len() {
            let next = r.shots.get(i + 1).map(|n| n.start);
            let s = &mut r.shots[i];
            if p.film.after == After::Keep {
                s.end = next.unwrap_or(last).max(s.end);
            }
            for n in next.iter().chain(off.iter().find(|o| **o > s.start)) {
                s.end = s.end.min(*n);
            }
        }
    }
    if song.settings.screen == Screen::Newest {
        // 上に重ねるトラックの場面は、下のトラックで新しい音が鳴ったら、そこまで
        for i in 0..list.len() {
            let (low, up) = list.split_at_mut(i + 1);
            if !low[i].3 {
                continue;
            }
            let news: Vec<f64> = low[i].0.shots.iter().map(|s| s.start).collect();
            for s in up.iter_mut().filter(|r| r.3).flat_map(|r| &mut r.0.shots) {
                if let Some(n) = news.get(news.partition_point(|n| *n <= s.start)) {
                    s.end = s.end.min(*n);
                }
            }
        }
    }
    for (r, p, ..) in &mut list {
        r.shots.retain(|s| s.end - s.start > 1e-6);
        if p.film.flip {
            r.shots.iter_mut().enumerate().for_each(|(i, s)| s.flip = i % 2 == 1);
        }
    }
    list.into_iter().filter(|r| !r.0.shots.is_empty()).map(|r| (r.0, r.3)).collect()
}

/// 場面を、タイムラインのコマに合わせて切ったもの
#[derive(Clone, Copy, Debug, PartialEq)]
struct Part {
    /// 始まりと終わりのコマ
    a: i64,
    b: i64,
    /// 素材の中の始まり（秒。`Clip::source_in`）
    from: f64,
    freeze: bool,
    /// 音符の何番目の部分か（`song_film::NOTE`）: k 回目の動く所は 2k、そのうしろのつなぎのコマは 2k + 3、終わりの止まった絵は 1。
    /// つなぎのコマは、テンポで出たり消えたりするので、並びの順では、隣の回と取り違える
    id: usize,
}

impl Shot {
    /// もとの音符の名前（`song_film::NOTE`）。`part` は `Part::id`
    fn mark(&self, part: usize) -> serde_json::Value {
        json!([self.clip, self.note, self.round, part])
    }

    fn parts(&self, fps: f64) -> Vec<Part> {
        // 曲の頭より前から鳴る音符は、頭から映す
        let (f0, f1) = (((self.start * fps).round() as i64).max(0), (self.end * fps).round() as i64);
        if f1 <= f0 {
            return Vec::new();
        }
        let once = (self.secs / self.speed).max(1e-4);
        let stop = self.stop.min(self.end);
        // `s` より前に始まらない、はじめのコマ
        let frame = |s: f64| (s * fps - 1e-6).ceil() as i64;
        let mut v: Vec<Part> = Vec::new();
        let mut last = self.from;
        let mut at = f0;
        for k in 0.. {
            let s = self.start + k as f64 * once;
            if at >= f1 || k > 0 && (!self.repeat || s >= stop - 1e-6) {
                break;
            }
            let mut b = frame((s + once).min(stop)).clamp(at, f1);
            if k == 0 {
                b = b.max(at + 1);
            }
            if b <= at {
                continue;
            }
            // 1 コマごとに進む、素材の秒
            let step = self.speed / fps;
            let into = ((at as f64 / fps - s) * self.speed).clamp(0.0, self.secs);
            // スライスの外のコマ（次の場面など）が、終わりに一瞬見えないように
            while b > at + 1 && into + (b - 1 - at) as f64 * step >= self.secs - 1e-4 {
                b -= 1;
            }
            let n = (b - at) as f64;
            let from = if self.reverse { (self.from + self.secs - into - n * step).max(self.from) } else { self.from + into };
            last = if self.reverse { from } else { from + (n - 1.0) * step };
            v.push(Part { a: at, b, from, freeze: false, id: 2 * k });
            at = b;
            // くり返しの継ぎ目に空いたコマは、今の最後のコマで埋める
            let next = if self.repeat { frame(self.start + (k + 1) as f64 * once).min(f1) } else { at };
            if next > at && self.start + (k + 1) as f64 * once < stop - 1e-6 {
                v.push(Part { a: at, b: next, from: last, freeze: true, id: 2 * k + 3 });
                at = next;
            }
        }
        if at < f1 {
            v.push(Part { a: at, b: f1, from: last, freeze: true, id: 1 });
        }
        v
    }
}

/// 素材の、動画編集での ID と、絵の大きさ
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub id: String,
    pub width: u32,
    pub height: u32,
}

/// 画面を `n` 個に分けたときの、`i` 番目の真ん中（画面の真ん中から、画面の大きさの割合で）と大きさの割合
pub fn cell(n: usize, i: usize) -> [f64; 4] {
    let cols = (1..=n).find(|c| c * c >= n).unwrap_or(1);
    let rows = n.div_ceil(cols);
    let (r, c) = (i / cols, i % cols);
    // 余った最後の段は、真ん中に寄せる
    let row = if r + 1 == rows { n - r * cols } else { cols };
    [(c as f64 + 0.5 - row as f64 / 2.0) / cols as f64, (r as f64 + 0.5) / rows as f64 - 0.5, 1.0 / cols as f64, 1.0 / rows as f64]
}

/// 1 つのトラックの並びを、動画編集のトラックに。`area` は、画面の中の場所（`cell`）、`canvas` は、画面の広さと、位置・拡大に掛ける倍率
/// （`song_film::canvas`）。動画が見つからないもの（`picture` が None）は、素材の ID を空にする
fn track(r: &Reel, area: [f64; 4], canvas: (u32, u32, f64), rate: Rational, picture: &dyn Fn(&str) -> Option<Picture>, id: &mut dyn FnMut(&str) -> String) -> core::Track {
    let (w, h, k) = (canvas.0 as f64 * canvas.2, canvas.1 as f64 * canvas.2, rate.as_f64());
    let [x, y, cw, ch] = area;
    let mut t = core::Track::new(id("t"), core::TrackKind::Video, r.name.clone());
    t.extra.insert(TRACK.into(), json!(r.track));
    let none = Picture { id: String::new(), width: 0, height: 0 };
    for s in &r.shots {
        let p = picture(&s.media).unwrap_or_else(|| none.clone());
        let scale = if p.width == 0 || p.height == 0 { 1.0 } else { (w * cw / p.width as f64).min(h * ch / p.height as f64) };
        for part in s.parts(k) {
            let start = Rational::from_frames(part.a, rate);
            let source = ClipSource::Media { media_id: p.id.clone(), stream_index: None };
            let mut c = core::Clip::new(id("c"), source, start, Rational::from_seconds_on_grid(part.from, rate), Rational::from_frames(part.b, rate) - start);
            (c.freeze, c.reverse) = (part.freeze, s.reverse && !part.freeze);
            if s.speed != 1.0 && !part.freeze {
                c.speed = Rational::from_seconds_f64(s.speed, 10_000);
            }
            if scale != 1.0 || x != 0.0 || y != 0.0 {
                c.transform = Some(Transform { x: x * w, y: y * h, scale, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
            }
            if s.flip {
                let mut e = VideoEffect::new(EffectKind::Transform3d, 1);
                e.set("rot_y", 180.0);
                c.effects.push(e);
            }
            c.extra.insert(NOTE.into(), s.mark(part.id));
            t.clips.push(c);
        }
    }
    t
}

/// 動画編集の素材を、ファイルの場所から探すもの。区切りの書き方と、大文字・小文字の違いは見ない
struct Shelf<'a> {
    p: &'a core::Project,
    by: HashMap<String, &'a core::Media>,
}

impl<'a> Shelf<'a> {
    fn new(p: &'a core::Project) -> Shelf<'a> {
        // 同じファイルがいくつもあれば、先にあるもの
        Shelf { p, by: p.media.iter().rev().map(|m| (Shelf::form(&m.path), m)).collect() }
    }

    fn form(path: &str) -> String {
        let s = std::path::absolute(path).map_or_else(|_| path.into(), |p| p.to_string_lossy().into_owned());
        if core::io::CASELESS { s.to_ascii_lowercase() } else { s }
    }

    /// 曲の側の動画 `path` に当たる素材。前に作ったときの対応 `known` があれば、それ（動画編集の側で、つなぎ直した・別のファイルに替えたものも、
    /// そのまま使う）
    fn find(&self, known: &BTreeMap<String, String>, path: &str) -> Option<&'a core::Media> {
        known.get(path).and_then(|id| self.p.media(id)).or_else(|| self.by.get(&Shelf::form(path)).copied())
    }
}

/// トラック `r` の映像を、グループ `g` に合わせるか（`on` は、曲の側で映しているか。`g` がなければ、これから作る）
fn taken(r: &Reel, on: bool, g: Option<&Sequence>) -> bool {
    g.map_or(on, |g| core::song_film::takes(g, &r.track, on))
}

/// `list` の場面で使う、曲の素材（使う順に、1 つずつ）
fn used<'a>(song: &'a Song, list: impl Iterator<Item = &'a Reel>) -> Vec<&'a crate::model::Media> {
    let mut seen: HashSet<&str> = HashSet::new();
    list.flat_map(|r| &r.shots).filter(|s| seen.insert(&s.media)).filter_map(|s| song.media(&s.media)).map(|m| m.as_ref()).collect()
}

/// 曲の素材 `media_id` の映像に使う動画のうち、動画編集のプロジェクト `p` に、まだないもの
pub fn needs(song: &Song, p: &core::Project, media_id: &str) -> Vec<String> {
    let (list, shelf) = (all(song), Shelf::new(p));
    let mut groups: Vec<Option<&Sequence>> = p.song_films(media_id).map(Some).collect();
    if groups.is_empty() {
        groups.push(None);
    }
    let mut out: Vec<String> = Vec::new();
    for g in groups {
        let known = g.map(core::song_film::files).unwrap_or_default();
        for m in used(song, list.iter().filter(|r| taken(&r.0, r.1, g)).map(|r| &r.0)) {
            if shelf.find(&known, &m.path).is_none() && !out.contains(&m.path) {
                out.push(m.path.clone());
            }
        }
    }
    out
}

/// 動画編集のプロジェクトに、曲の映像のグループを作る（合わせる）仕事
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// 1 回で実行するコマンド（複製したグループがあれば、それも）。映すものがなく、前に作ったグループもなければ空
    pub commands: Vec<core::Command>,
    /// もうあるグループを、合わせる
    pub again: bool,
    /// 見つからない動画の名前（そのクリップは、前のまま）
    pub lost: Vec<String>,
    /// ロックしてあるので、合わせないトラックの数
    pub locked: usize,
}

/// 新しく作るグループの設定。タイムライン全体の音声のエフェクトと、優先する音声ファイルは、外のタイムラインのもの。
/// VR の空間には、平らな 1 枚の画面として置く
fn inner(s: &SequenceSettings) -> SequenceSettings {
    SequenceSettings { audio_plugins: Vec::new(), audio_priority: None, vr: Default::default(), ..s.clone() }
}

/// 曲の素材 `media_id` の、映像のグループを作る（もうあれば、今の曲に合わせる）。動画のファイルは、先に素材に足しておく。
/// `settings` は、新しく作るときに写すタイムラインの設定
pub fn plan(song: &Song, p: &core::Project, media_id: &str, name: &str, settings: &SequenceSettings) -> Plan {
    let list = all(song);
    let shown = list.iter().filter(|r| r.1).count();
    let split = song.settings.screen == Screen::Split;
    let shelf = Shelf::new(p);
    let mut out = Plan::default();
    let mut make = |group: Option<&Sequence>| {
        let settings = group.map_or_else(|| inner(settings), |s| s.settings.clone());
        let canvas = group.map_or((settings.width, settings.height, 1.0), core::song_film::canvas);
        let known = group.map(core::song_film::files).unwrap_or_default();
        let mut files: BTreeMap<String, String> = BTreeMap::new();
        // 曲の素材の ID → 絵
        let mut pictures: HashMap<&str, Picture> = HashMap::new();
        for m in used(song, list.iter().map(|r| &r.0)) {
            if let Some(x) = shelf.find(&known, &m.path) {
                files.insert(m.path.clone(), x.id.clone());
                pictures.extend(x.stream_out(None).map(|v| (m.id.as_str(), Picture { id: x.id.clone(), width: v.width, height: v.height })));
            }
        }
        // 知らせるのは、映すものと、もうグループにあるものだけ
        for m in used(song, list.iter().filter(|r| taken(&r.0, r.1, group)).map(|r| &r.0)) {
            if !files.contains_key(&m.path) && !out.lost.iter().any(|l| l == m.name()) {
                out.lost.push(m.name().into());
            }
        }
        let picture = |m: &str| pictures.get(m).cloned();
        let mut i = 0;
        let mut tracks: Vec<core::Track> = Vec::new();
        for (r, on) in &list {
            let mut t = track(r, if split && *on { cell(shown, i) } else { [0.0, 0.0, 1.0, 1.0] }, canvas, settings.frame_rate, &picture, &mut |k| k.into());
            t.muted = !on;
            i += *on as usize;
            if t.name.is_empty() {
                t.name = core::TrackKind::Video.next_default_name(&tracks);
            }
            tracks.push(t);
        }
        // 前からないものは、動画の見つかったトラックだけを作る
        if group.is_none() {
            tracks.iter_mut().for_each(|t| t.clips.retain(|c| !matches!(&c.source, ClipSource::Media { media_id, .. } if media_id.is_empty())));
            tracks.retain(|t| !t.muted && !t.clips.is_empty());
        }
        if let Some(g) = group {
            out.locked += g.tracks.iter().filter(|t| t.locked && t.extra.contains_key(TRACK)).count();
        }
        if group.is_some() || !tracks.is_empty() {
            out.commands.push(core::Command::SetSongFilm { media_id: media_id.into(), timeline_id: group.map(|g| g.id.clone()), name: name.into(), settings: group.is_none().then_some(settings), files, tracks });
        }
    };
    let groups: Vec<&Sequence> = p.song_films(media_id).collect();
    if groups.is_empty() { make(None) } else { groups.iter().for_each(|g| make(Some(g))) }
    out.again = !groups.is_empty();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Clip, Media, Note, NotesClip, Source, Stretch};
    use crate::slicer::{FIRST, Film, Video};
    use crate::time::TICKS;
    use std::sync::Arc;

    const HALF: i64 = TICKS / 2;

    /// 120 BPM（1 拍 = 0.5 秒）。素材は 10 秒の動画
    fn song(tracks: Vec<(Slicer, Vec<Note>)>) -> Song {
        let mut s = Song { tempo: vec![crate::Tempo { at: 0, bpm: 120.0, ramp: false }], ..Default::default() };
        s.media.push(Arc::new(Media { id: "m1".into(), path: "a.mp4".into(), secs: 10.0, video: Some(Video { width: 1280, height: 720, rate: Rational::integer(30) }), ..Default::default() }));
        for (i, (p, list)) in tracks.into_iter().enumerate() {
            s.tracks.push(Arc::new(Track { id: format!("t{i}"), source: p.into_source(), clips: vec![Arc::new(Clip { id: format!("c{i}"), ..Clip::notes(0, TICKS * 8, list) })], ..Default::default() }));
        }
        s
    }

    fn kit() -> Slicer {
        Slicer::spread("m1", &[(1.0, 0.25), (2.0, 1.0)], FIRST)
    }

    fn times(r: &Reel) -> Vec<(u32, f64, f64, f64)> {
        r.shots.iter().map(|s| (s.slice, s.start, s.stop, s.end)).collect()
    }

    #[test]
    fn notes_become_shots() {
        let list = vec![Note::new(0, TICKS, FIRST, 100), Note::new(TICKS, HALF, FIRST + 1, 100), Note::new(TICKS * 4, TICKS, FIRST, 100), Note::new(TICKS * 4, TICKS, FIRST + 1, 100), Note::new(0, 10, 90, 100)];
        // 次の音まで残す・消す。和音は、いちばん高い鍵。どの鍵でもない音符は映さない
        let s = song(vec![(kit(), list.clone())]);
        assert_eq!(times(&reels(&s)[0]), [(1, 0.0, 0.25, 0.5), (2, 0.5, 0.75, 2.0), (2, 2.0, 2.5, 4.0)]);
        let clear = Slicer { film: Film { after: After::Clear, flip: true, ..Default::default() }, ..kit() };
        let r = reels(&song(vec![(clear.clone(), list.clone())]));
        assert_eq!(times(&r[0]), [(1, 0.0, 0.25, 0.25), (2, 0.5, 0.75, 0.75), (2, 2.0, 2.5, 2.5)]);
        assert_eq!(r[0].shots.iter().map(|s| s.flip).collect::<Vec<_>>(), [false, true, false]);
        // 最後まで鳴らす・くり返す・伸ばす
        let one = |p: Slicer| times(&reels(&song(vec![(p, vec![Note::new(0, HALF, FIRST + 1, 100), Note::new(TICKS * 4, TICKS, FIRST, 100)])]))[0]);
        assert_eq!(one(Slicer { whole: true, ..clear.clone() }), [(2, 0.0, 1.0, 1.0), (1, 2.0, 2.25, 2.25)]);
        assert_eq!(one(Slicer { long: Long::Repeat, ..clear.clone() }), [(2, 0.0, 0.25, 0.25), (1, 2.0, 2.5, 2.5)]);
        assert_eq!(one(Slicer { long: Long::Repeat, whole: true, ..clear.clone() }), [(2, 0.0, 1.0, 1.0), (1, 2.0, 2.5, 2.5)]);
        assert_eq!(one(Slicer { long: Long::Hold, ..clear.clone() }), [(2, 0.0, 0.25, 0.25), (1, 2.0, 2.25, 2.5)]);
        // 1 回分とほとんど同じ長さの音符（拍からの丸め）では、余計にくり返さない
        let near = |more: f64| Slicer { long: Long::Repeat, whole: true, ..kit() }.runs(&kit().slices[0], FIRST, 0.5 + more);
        assert_eq!([-0.001, 0.0, 0.001, 0.01].map(near), [0.5, 0.5, 0.5, 0.75]);
        let cut = |more: f64| Slicer { long: Long::Repeat, ..kit() }.runs(&kit().slices[0], FIRST, 0.5 + more);
        assert_eq!([-0.125, 0.0, 0.004, 0.125].map(cut), [0.375, 0.5, 0.5, 0.625]);
        // 自分だけに流すトラックと、オートメーションでミュートにした所は、映さない
        let mut m = s.clone();
        Arc::make_mut(&mut m.tracks[0]).channel.cue = true;
        assert!(any(&m) && reels(&m).is_empty());
        let mut m = s.clone();
        let hold = |at, value| crate::Point { at, value, shape: crate::Shape::Hold };
        Arc::make_mut(&mut m.tracks[0]).lanes = vec![crate::Lane { param: "mute".into(), on: true, points: vec![hold(0, 0.0), hold(TICKS * 3 / 2, 1.0), hold(TICKS * 6, 0.0)] }];
        assert_eq!(times(&reels(&m)[0]), [(1, 0.0, 0.25, 0.5), (2, 0.5, 0.75, 0.75)]);
        // 映さない・ミュート・音声だけの素材
        assert!(reels(&song(vec![(Slicer { film: Film { on: false, ..Default::default() }, ..kit() }, list.clone())])).is_empty());
        let mut m = s.clone();
        Arc::make_mut(&mut m.tracks[0]).channel.mute = true;
        assert!(any(&m) && reels(&m).is_empty());
        let mut m = s.clone();
        Arc::make_mut(&mut m.media[0]).video = None;
        assert!(!any(&m) && reels(&m).is_empty());
    }

    /// くり返すスライスの、何回目かの名前は、テンポを変えても同じ（回の間に、つなぎのコマが入っても・なくなっても）
    #[test]
    fn repeats_keep_their_names_at_any_tempo() {
        let p = Slicer { long: Long::Repeat, ..Slicer::spread("m1", &[(1.0, 0.25)], FIRST) };
        let mut gaps = 0;
        for bpm in 100..160 {
            let mut s = song(vec![(p.clone(), vec![Note::new(TICKS * 3, TICKS * 3, FIRST, 100), Note::new(TICKS * 7, TICKS, FIRST, 100)])]);
            s.tempo[0].bpm = bpm as f64;
            let x = &reels(&s)[0].shots[0];
            let v = x.parts(60.0);
            let ids: std::collections::HashSet<usize> = v.iter().map(|p| p.id).collect();
            assert_eq!(ids.len(), v.len(), "{bpm}");
            for p in &v {
                // その部分の始まりが、何回目の、どこか
                let k = ((p.a as f64 + 0.5) / 60.0 - x.start) / 0.25;
                match p.id {
                    1 => assert!(p.freeze && p.b == v.last().unwrap().b, "{bpm} {p:?}"),
                    i if i % 2 == 0 => assert!(!p.freeze && k as usize == i / 2, "{bpm} {p:?} {k}"),
                    _ => gaps += (p.freeze && p.b == p.a + 1) as usize,
                }
            }
        }
        assert!(gaps > 20, "{gaps}");
    }

    #[test]
    fn the_newest_sound_is_on_top_or_the_screen_is_split() {
        let low = Slicer { film: Film { after: After::Clear, ..Default::default() }, whole: true, ..kit() };
        let mut s = song(vec![(low, vec![Note::new(HALF, HALF, FIRST, 100)]), (kit(), vec![Note::new(0, HALF, FIRST + 1, 100), Note::new(TICKS * 2, HALF, FIRST, 100)])]);
        // 上のトラックの 1 つ目は、下のトラックの音が鳴った所まで
        let r = reels(&s);
        assert_eq!((times(&r[0]), times(&r[1])), (vec![(1, 0.25, 0.5, 0.5)], vec![(2, 0.0, 0.25, 0.25), (1, 1.0, 1.25, 4.0)]));
        s.settings.screen = Screen::Split;
        let r = reels(&s);
        assert_eq!((times(&r[0]), times(&r[1])), (vec![(1, 0.25, 0.5, 0.5)], vec![(2, 0.0, 0.25, 1.0), (1, 1.0, 1.25, 4.0)]));
        assert_eq!([cell(1, 0), cell(2, 0), cell(2, 1)], [[0.0, 0.0, 1.0, 1.0], [-0.25, 0.0, 0.5, 1.0], [0.25, 0.0, 0.5, 1.0]]);
        assert_eq!([cell(3, 1), cell(3, 2), cell(4, 3)], [[0.25, -0.25, 0.5, 0.5], [0.0, 0.25, 0.5, 0.5], [0.25, 0.25, 0.5, 0.5]]);
    }

    fn made(s: &Song, fps: i64) -> Vec<core::Track> {
        let mut n = 0;
        let set = SequenceSettings { width: 1920, height: 1080, frame_rate: Rational::integer(fps), ..Default::default() };
        let mut id = |k: &str| {
            n += 1;
            format!("{k}{n}")
        };
        reels(s).iter().map(|r| track(r, [0.0, 0.0, 1.0, 1.0], (set.width, set.height, 1.0), set.frame_rate, &|m| (m == "m1").then(|| Picture { id: "x1".into(), width: 1280, height: 720 }), &mut id)).collect()
    }

    /// クリップは隙間なく並び、スライスの外のコマは 1 つも映さない
    #[test]
    fn clips_never_show_a_frame_outside_the_slice() {
        for (long, whole, reverse, stretch, fps) in [(Long::Stop, false, false, Stretch::Voice, 30), (Long::Repeat, true, false, Stretch::Voice, 60), (Long::Repeat, false, true, Stretch::Tape, 24), (Long::Hold, false, true, Stretch::Voice, 30), (Long::Stop, true, false, Stretch::Tape, 60)] {
            let mut p = Slicer { long, whole, stretch, ..Slicer::spread("m1", &[(1.013, 0.137), (2.0, 0.75), (3.3, 0.4)], FIRST) };
            p.slices.iter_mut().for_each(|s| s.reverse = reverse);
            p.slices[2].keys = [60, 84];
            let mut x = 7u32;
            let mut at = 0;
            let mut list = Vec::new();
            for i in 0..60u8 {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                list.push(Note::new(at, 200 + (x >> 20) as i64 * 2, if i % 3 == 2 { 60 + i % 25 } else { FIRST + i % 3 }, 100));
                at += 150 + (x >> 8 & 0xfff) as i64;
            }
            let mut s = song(vec![(p.clone(), list)]);
            let n = s.tracks[0].clips[0].as_notes().unwrap().clone();
            s.tracks[0] = Arc::new(Track { clips: vec![Arc::new(Clip { id: "c0".into(), ..Clip::notes(0, at + 4000, n.list.to_vec()) })], ..s.tracks[0].as_ref().clone() });
            let q = made(&s, fps);
            let (clips, f) = (&q[0].clips, 1.0 / fps as f64);
            assert!(clips.len() > 60, "{}", clips.len());
            assert!(clips.windows(2).all(|c| c[0].end() == c[1].start), "{long:?}");
            for c in clips {
                let slice = p.slices.iter().find(|s| (s.from - 1e-3..s.end()).contains(&c.source_in.as_f64())).unwrap_or_else(|| panic!("{c:?}"));
                let frames = c.duration.to_frames_round(Rational::integer(fps));
                for k in 0..frames {
                    let t = c.media_time_f64(c.start.as_f64() + k as f64 * f, f);
                    assert!(t > slice.from - 1e-5 && t < slice.end() + 1e-5, "{long:?} {reverse} {t} {slice:?} {k}/{frames} {c:?}");
                }
            }
        }
    }

    /// 曲の頭より前から始まる音符があっても、曲の頭から映す
    #[test]
    fn notes_before_the_song_are_shown_from_its_head() {
        let mut s = song(vec![(kit(), vec![Note::new(0, TICKS * 2, FIRST + 1, 100), Note::new(TICKS * 2, TICKS, FIRST, 100)])]);
        Arc::make_mut(&mut Arc::make_mut(&mut s.tracks[0]).clips[0]).at = -TICKS;
        let c = made(&s, 60)[0].clips.clone();
        assert_eq!(c.iter().map(|c| (c.start.as_f64(), c.source_in.as_f64(), c.duration.as_f64())).collect::<Vec<_>>()[..2], [(0.0, 2.5, 0.5), (0.5, 1.0, 0.25)]);
    }

    #[test]
    fn the_timeline_keeps_the_notes_and_the_look() {
        let p = Slicer { film: Film { flip: true, ..Default::default() }, ..kit() };
        let mut s = song(vec![(p, vec![Note::new(0, HALF, FIRST, 100), Note::new(TICKS, HALF, FIRST + 1, 100)])]);
        let c = Arc::make_mut(&mut Arc::make_mut(&mut s.tracks[0]).clips[0]);
        c.body = crate::Body::Notes(NotesClip { cycle: Some(TICKS * 2), ..c.as_notes().unwrap().clone() });
        let q = made(&s, 60);
        let t = &q[0];
        assert_eq!((t.kind, t.clips[0].transform.as_ref().unwrap().scale), (core::TrackKind::Video, 1.5));
        // 1 つ目は 0.25 秒動いて、次の音まで静止。2 つ目は左右が逆
        let list: Vec<(f64, f64, bool, bool)> = t.clips[..4].iter().map(|c| (c.start.as_f64(), c.duration.as_f64(), c.freeze, !c.effects.is_empty())).collect();
        assert_eq!(list, [(0.0, 0.25, false, false), (0.25, 0.25, true, false), (0.5, 0.25, false, true), (0.75, 0.25, true, true)]);
        // くり返しの 2 回目も、もとの音符が分かる
        let id = s.tracks[0].clips[0].as_notes().unwrap().list[0].id;
        assert_eq!((t.clips[0].extra[NOTE].clone(), t.clips[5].extra[NOTE].clone()), (json!(["c0", id, 0, 0]), json!(["c0", id, 1, 1])));
        assert_eq!(t.clips.last().unwrap().end().as_f64(), 4.0);
        // 動画編集のプロジェクトとして、保存して開ける
        let v = serde_json::to_string(&q).unwrap();
        assert_eq!(serde_json::from_str::<Vec<core::Track>>(&v).unwrap(), q);
        assert!(matches!(s.tracks[0].source, Source::Slicer { .. }));
    }

    fn info(v: serde_json::Value) -> Option<core::MediaInfo> {
        Some(serde_json::from_value(v).unwrap())
    }

    fn media(id: &str, path: &str, i: Option<core::MediaInfo>) -> core::Media {
        core::Media { info: i, ..serde_json::from_value(json!({ "id": id, "path": path })).unwrap() }
    }

    fn film(w: u32, h: u32) -> Option<core::MediaInfo> {
        info(json!({ "duration": "10", "video": { "stream_index": 0, "codec": "h264", "width": w, "height": h, "frame_rate": "30", "pix_fmt": "yuv420p" } }))
    }

    /// 曲（m7）だけのプロジェクト
    fn project() -> core::Project {
        let mut p = core::Project::new("p", SequenceSettings { width: 1920, height: 1080, ..Default::default() });
        p.media.push(media("m7", "曲.wv", info(json!({ "duration": "4" }))));
        p.next_id = 20;
        p
    }

    fn run(e: &mut core::Editor, s: &Song) -> Plan {
        let set = e.project.settings.clone();
        let p = plan(s, &e.project, "m7", "曲", &set);
        for c in &p.commands {
            e.apply(c.clone()).unwrap();
        }
        p
    }

    /// 動画編集のプロジェクトに、グループとして入る。音符を動かして作り直すと、同じクリップが動く。トラックを鳴らさなければ、隠れるだけ
    #[test]
    fn a_group_is_made_in_the_video_project() {
        let mut s = song(vec![(kit(), vec![Note::new(0, HALF, FIRST, 100), Note::new(TICKS, HALF, FIRST + 1, 100)])]);
        let mut e = core::Editor::new(project());
        // 動画が、まだ素材になければ、作るものがない
        assert_eq!(run(&mut e, &s), Plan { lost: vec!["a.mp4".into()], ..Default::default() });
        assert_eq!(needs(&s, &e.project, "m7"), ["a.mp4"]);
        e.project.media.push(media("m8", if core::io::CASELESS { "A.MP4" } else { "a.mp4" }, film(1280, 720)));
        assert!(needs(&s, &e.project, "m7").is_empty());
        let p = run(&mut e, &s);
        assert_eq!((p.commands.len(), p.again, p.lost.len(), p.locked), (1, false, 0, 0));
        let id = e.project.song_film("m7").unwrap().id.clone();
        let clips = |e: &core::Editor| e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        let a = clips(&e);
        assert_eq!((a.len(), a[0].transform.as_ref().unwrap().scale, a[2].start.as_f64()), (4, 1.5, 0.5));
        assert!(matches!(&a[0].source, ClipSource::Media { media_id, .. } if media_id == "m8"));
        let n = Arc::make_mut(&mut Arc::make_mut(&mut s.tracks[0]).clips[0]);
        if let crate::Body::Notes(n) = &mut n.body {
            let mut list = n.list.to_vec();
            list[1].at = TICKS * 2;
            n.set(list);
        }
        assert!(run(&mut e, &s).again);
        let b = clips(&e);
        assert_eq!((b.len(), &b[2].id, b[2].start.as_f64()), (4, &a[2].id, 1.0));
        // ミュートにしたら隠れ、外すと、そのまま戻る
        let muted = |e: &core::Editor| e.project.sequence(&id).unwrap().tracks[0].muted;
        for on in [true, false] {
            Arc::make_mut(&mut s.tracks[0]).channel.mute = on;
            run(&mut e, &s);
            assert_eq!((muted(&e), clips(&e)), (on, b.clone()));
        }
        // 自分で隠したものは、曲を直しても出さない
        e.project.sequence_mut(&id).unwrap().tracks[0].muted = true;
        run(&mut e, &s);
        assert!(muted(&e));
        // 曲からトラックをなくすと、消える。グループを消したことは、覚えている
        s.tracks.clear();
        run(&mut e, &s);
        assert!(e.project.sequence(&id).unwrap().tracks.iter().all(|t| t.kind == core::TrackKind::Audio));
        assert!(!e.project.song_film_removed("m7"));
        e.apply(core::Command::DeleteTimeline { timeline_id: id }).unwrap();
        assert!(e.project.song_film_removed("m7"));
    }

    /// 動画をつなぎ直した・別のファイルに替えたあとも、同じ素材を使う。見つからない動画のクリップは、前のまま残す。区切りの書き方は問わない
    #[test]
    fn films_are_found_again() {
        let mut s = song(vec![(kit(), vec![Note::new(0, HALF, FIRST, 100), Note::new(TICKS, HALF, FIRST + 1, 100)])]);
        Arc::make_mut(&mut s.media[0]).path = "C:/v/a.mp4".into();
        let mut e = core::Editor::new(project());
        // Windows のほかでは、どちらも `/` にして持っている（`core::io::from_windows_path`）
        e.project.media.push(media("m8", if cfg!(windows) { r"C:\v\a.mp4" } else { "C:/v/a.mp4" }, film(1280, 720)));
        run(&mut e, &s);
        let id = e.project.song_film("m7").unwrap().id.clone();
        let of = |e: &core::Editor| e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| (c.source.clone(), c.transform.as_ref().map(|t| t.scale))).collect::<Vec<_>>();
        let a = of(&e);
        assert_eq!((a.len(), a[0].1), (4, Some(1.5)));
        // 高画質版に替えた
        let m = e.project.media.iter_mut().find(|m| m.id == "m8").unwrap();
        (m.path, m.info) = (r"D:\new\big.mp4".into(), film(3840, 2160));
        assert!(needs(&s, &e.project, "m7").is_empty());
        assert!(run(&mut e, &s).lost.is_empty());
        let b = of(&e);
        assert_eq!((b.iter().map(|x| &x.0).eq(a.iter().map(|x| &x.0)), b[0].1), (true, Some(0.5)));
        // 素材ごとなくなった
        e.project.media.retain(|m| m.id != "m8");
        assert_eq!(run(&mut e, &s).lost, ["a.mp4"]);
        assert_eq!(of(&e), b);
    }

    /// 映さないトラックの動画は、なくても知らせない。グループの縦横比を変えて埋めたら、曲を合わせても、新しい音符も、埋めたまま
    #[test]
    fn hidden_tracks_do_not_ask_for_their_film() {
        let mut s = song(vec![(kit(), vec![Note::new(0, HALF, FIRST, 100)]), (Slicer::spread("m2", &[(1.0, 0.25)], FIRST), vec![Note::new(0, HALF, FIRST, 100)])]);
        s.media.push(Arc::new(Media { id: "m2".into(), path: "b.mp4".into(), ..s.media[0].as_ref().clone() }));
        Arc::make_mut(&mut s.tracks[1]).channel.mute = true;
        let mut e = core::Editor::new(project());
        e.project.media.push(media("m8", "a.mp4", film(1280, 720)));
        assert!(needs(&s, &e.project, "m7").is_empty());
        assert_eq!(run(&mut e, &s).lost, [""; 0]);
        // 鳴らせば、要る
        Arc::make_mut(&mut s.tracks[1]).channel.mute = false;
        assert_eq!((needs(&s, &e.project, "m7"), run(&mut e, &s).lost), (vec!["b.mp4".to_string()], vec!["b.mp4".to_string()]));
        // 全部隠れている曲では、何も作らず、何も言わない
        s.tracks.iter_mut().for_each(|t| Arc::make_mut(t).channel.mute = true);
        let mut e = core::Editor::new(project());
        assert_eq!(run(&mut e, &s), Plan::default());

        Arc::make_mut(&mut s.tracks[0]).channel.mute = false;
        e.project.media.push(media("m8", "a.mp4", film(1280, 720)));
        run(&mut e, &s);
        let id = e.project.song_film("m7").unwrap().id.clone();
        let scale = |e: &core::Editor| e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.transform.as_ref().unwrap().scale).collect::<Vec<_>>();
        let set = |e: &mut core::Editor, width: u32, height: u32| {
            let old = e.project.sequence(&id).unwrap().settings.clone();
            e.apply(core::Command::SetTimelineSettings { timeline_id: id.clone(), settings: SequenceSettings { width, height, ..old }, adjust: Some(core::command::LayoutAdjust::Fill) }).unwrap();
        };
        set(&mut e, 1080, 1920);
        let n = Arc::make_mut(&mut Arc::make_mut(&mut s.tracks[0]).clips[0]);
        if let crate::Body::Notes(n) = &mut n.body {
            n.set(vec![Note::new(0, HALF, FIRST, 100), Note { id: 9, ..Note::new(TICKS * 2, HALF, FIRST, 100) }]);
        }
        run(&mut e, &s);
        let v = scale(&e);
        assert!(v.len() == 4 && v.iter().all(|k| (k - 1.5 * 1920.0 / 1080.0).abs() < 1e-5), "{v:?}");
        set(&mut e, 1920, 1080);
        run(&mut e, &s);
        assert!(scale(&e).iter().all(|k| (k - 1.5).abs() < 1e-5), "{:?}", scale(&e));
    }

    /// VR のタイムラインから作っても、中は平らな画面。タイムライン全体のエフェクトは写さない。複製したグループも、一緒に合わせる
    #[test]
    fn the_inside_is_a_flat_picture() {
        let mut s = song(vec![(kit(), vec![Note::new(0, HALF, FIRST, 100)]), (kit(), vec![Note::new(TICKS, HALF, FIRST, 100)])]);
        s.settings.screen = Screen::Split;
        let mut e = core::Editor::new(project());
        e.project.media.push(media("m8", "a.mp4", film(1280, 720)));
        let set = SequenceSettings { width: 1280, height: 720, vr: core::vr::Vr::Full, audio_priority: Some("m7".into()), ..Default::default() };
        let p = plan(&s, &e.project, "m7", "曲", &set);
        let core::Command::SetSongFilm { settings: Some(x), tracks, .. } = &p.commands[0] else { panic!() };
        assert_eq!((x.vr.is_vr(), x.audio_priority.is_none(), x.width), (false, true, 1280));
        // 名前のないトラックにも、名前を付ける
        assert_eq!(tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Video 1", "Video 2"]);
        run(&mut e, &s);
        let id = e.project.song_film("m7").unwrap().id.clone();
        e.apply(core::Command::DuplicateTimeline { timeline_id: id, name: "写し".into() }).unwrap();
        s.settings.screen = Screen::Newest;
        assert_eq!(run(&mut e, &s).commands.len(), 2);
        assert!(e.project.song_films("m7").count() == 2 && e.project.song_films("m7").all(|g| g.tracks[0].clips[0].transform.as_ref().unwrap().scale == 1.5));
    }
}

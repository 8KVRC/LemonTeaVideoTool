//! 作曲プロジェクト（音声編集の `.ltvsong`）のスライサーの映像を、グループとして持つ所。
//!
//! 並び（トラックとクリップ）は、曲の側（`lemonteavideo_song::film`）で作って渡す。曲を直して合わせ直すときは、前に曲から作ったときの置き方
//! （`Made`）と、新しい置き方を、音符ごとに比べる:
//! - 置き方の変わっていない音符は、動画編集で直したもの（分割・トリム・移動・速さ・消したことも）を、そのまま残す
//! - 変わった音符は、曲の音とそろう所へ動かす。手でずらした分・縮めた分・伸ばした分と、エフェクト・色・位置は残す
//! - 曲の時刻と、グループの中の時刻の対応は、置いてある曲の音のクリップから読む（`Clock`）。間を詰めた・足したグループでも、音とそろう
//! - 重なった所は、あとから始まる音符の方を出す（曲の映し方と同じ）。手で置いたものは動かさない

use crate::command::{CommandError, LayoutAdjust, cut_transitions, drop_broken_cuts, same_aspect, same_aspect_ratio, set_range};
use crate::effects::{EffectKind, VideoEffect};
use crate::project::{Clip, ClipSource, Project, Sequence, SequenceKind, SequenceSettings, Track, TrackKind, Transform};
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// グループが、どの曲のものか（`Sequence::extra`。中身は `Group`）。
/// 曲の素材（`Media::extra`）には、グループを作ったことがあれば true（消したグループを、読み込み直すたびに作り直さないように）
pub const GROUP: &str = "song_film";
/// 曲のどのトラックのものか（`Track::extra`。値は曲のトラックの ID。曲の音のトラックは "audio"）
pub const TRACK: &str = "song_track";
/// もとの音符（`Clip::extra`。曲の側が決めた、重ならない値の並び。終わりの 1 つは、同じ音符の何番目の部分か）
pub const NOTE: &str = "slice";
/// 作ったときの見た目（`Clip::extra`。値は `[x, y, 拡大, 左右の入れ替え]`）。あとから手で変えたかどうかを見分ける
pub const LOOK: &str = "slice_look";
/// 前に合わせたときの、曲の長さ（曲の音のトラックの `Track::extra`）
const MADE: &str = "song_made";
/// 曲の側で鳴らしていなかった（ミュートなど）ので、隠した（`Track::extra`）
const SILENT: &str = "song_silent";
const AUDIO: &str = "audio";
const ZERO: Rational = Rational::ZERO;

/// `Sequence::extra` の `GROUP`
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct Group {
    /// 曲の素材の ID
    media: String,
    /// 曲の側の動画の場所 → 素材の ID
    files: BTreeMap<String, String>,
    /// 映像のトラックを作ったことのある、曲のトラック（前に合わせたときの、曲の順）。グループにもうなければ、手で消したもの
    tracks: Vec<String>,
    /// 音符 → 前に曲から作ったときの置き方
    made: BTreeMap<String, Made>,
    /// ほかのものに隠れて、まだ置いていない音符（同じ形。空いたら置く）
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    hidden: BTreeMap<String, Made>,
    /// 曲の側の見た目（`Transform`）を作る広さと、それに掛ける倍率。グループの解像度を変えたときだけ（`resized_group`）
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<(u32, u32, f64)>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// 曲から作ったときの、クリップの置き方（時刻は、曲の時刻）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(from = "Row", into = "Row")]
struct Made {
    /// 曲のトラック
    track: String,
    at: Rational,
    /// 素材の中の始まり
    from: Rational,
    long: Rational,
    speed: Rational,
    freeze: bool,
    reverse: bool,
    media: String,
}

type Row = (String, Rational, Rational, Rational, Rational, bool, bool, String);

impl From<Row> for Made {
    fn from((track, at, from, long, speed, freeze, reverse, media): Row) -> Made {
        Made { track, at, from, long, speed, freeze, reverse, media }
    }
}

impl From<Made> for Row {
    fn from(m: Made) -> Row {
        (m.track, m.at, m.from, m.long, m.speed, m.freeze, m.reverse, m.media)
    }
}

impl Made {
    fn of(track: &str, c: &Clip) -> Made {
        Made { track: track.into(), at: c.start, from: c.source_in, long: c.duration, speed: c.speed, freeze: c.freeze, reverse: c.reverse, media: media(c).unwrap_or_default().into() }
    }

    fn end(&self) -> Rational {
        self.at + self.long
    }

    /// 中身の進み方が同じか
    fn runs_like(&self, o: &Made) -> bool {
        (self.speed, self.freeze, self.reverse, &self.media) == (o.speed, o.freeze, o.reverse, &o.media)
    }
}

fn media(c: &Clip) -> Option<&str> {
    if let ClipSource::Media { media_id, .. } = &c.source { Some(media_id) } else { None }
}

/// もとの音符の名前（`Group::made` の鍵）
fn name(c: &Clip) -> Option<String> {
    c.extra.get(NOTE).map(Value::to_string)
}

/// 曲のどのトラックのものか
fn owner(t: &Track) -> Option<&str> {
    t.extra.get(TRACK).and_then(Value::as_str)
}

/// 曲の映像のトラックか
fn film(t: &Track) -> bool {
    t.kind == TrackKind::Video && owner(t).is_some()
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

fn field<T: serde::de::DeserializeOwned>(s: &Sequence, key: &str) -> Option<T> {
    serde_json::from_value(s.extra.get(GROUP)?.get(key)?.clone()).ok()
}

/// グループ `s` の、曲の側の動画の場所 → 素材の ID（前に作ったとき）
pub fn files(s: &Sequence) -> BTreeMap<String, String> {
    field(s, "files").unwrap_or_default()
}

/// グループ `s` で、曲の側の見た目（位置・拡大）を作る広さと、それに掛ける倍率
pub fn canvas(s: &Sequence) -> (u32, u32, f64) {
    field(s, "size").filter(|z: &(u32, u32, f64)| z.0 > 0 && z.1 > 0 && z.2 > 0.0).unwrap_or((s.settings.width, s.settings.height, 1.0))
}

/// グループ `s` に、曲のトラック `track` の映像を合わせるか。`shown` は、曲の側で映しているか（映していないものは、前からあるときだけ。
/// 手で消したものは、戻さない）
pub fn takes(s: &Sequence, track: &str, shown: bool) -> bool {
    s.tracks.iter().any(|t| film(t) && owner(t) == Some(track)) || shown && !field::<Vec<String>>(s, "tracks").is_some_and(|v| v.iter().any(|t| t == track))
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

/// グループ `s` の解像度が `from` から `to` に変わった（`mode` は配置の合わせ方。None は合わせない）。曲の側の見た目は、変える前の広さで作って、
/// 配置と同じ倍率を掛ける（曲を合わせても大きさが変わらず、新しい音符も、前からあるものと同じ大きさ・場所に出る）
pub(crate) fn resized_group(s: &mut Sequence, from: (u32, u32), to: (u32, u32), mode: Option<LayoutAdjust>) {
    let old = field(s, "size");
    let Some(g) = s.extra.get_mut(GROUP).and_then(Value::as_object_mut) else { return };
    let (w, h, was): (u32, u32, f64) = old.unwrap_or((from.0, from.1, 1.0));
    let k = match mode {
        None => was,
        Some(m) if same_aspect(from, to) => same_aspect_ratio(m, (w, h), from, to, was),
        Some(m) => m.ratio((w, h), to),
    };
    if (w, h) == to && k == 1.0 { drop(g.shift_remove("size")) } else { drop(g.insert("size".into(), json!([w, h, k]))) }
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
    let had = was.get(3) == Some(&json!(true));
    if (0..3).all(|i| was.get(i).and_then(Value::as_f64).is_some_and(|w| near(i, w, now[i]))) && (0..3).any(|i| !near(i, now[i], to[i])) {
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

/// 頭を `to` まで縮める
fn cut_head(c: &mut Clip, to: Rational) {
    let from = if c.freeze || c.reverse { c.source_in } else { c.source_in + (to - c.start) * c.speed };
    let long = c.end() - to;
    set_range(c, to, from, long);
}

/// 終わりを `to` まで縮める
fn cut_end(c: &mut Clip, to: Rational) {
    let from = if c.reverse && !c.freeze { c.source_in + (c.end() - to) * c.speed } else { c.source_in };
    let start = c.start;
    set_range(c, start, from, to - start);
}

/// 見た目の `i` 番目（x・y・拡大）が同じか。解像度に合わせて直したときの、丸めの誤差は見ない
fn near(i: usize, a: f64, b: f64) -> bool {
    (a - b).abs() <= [2e-3, 2e-3, 2e-6][i] + 1e-6 * a.abs().max(b.abs())
}

/// 曲から作った `made` に、置き方のほかに手を加えてあるか（エフェクト・色・位置・トランジションなど）
fn touched(c: &Clip, made: &Clip) -> bool {
    let was = c.extra.get(LOOK).and_then(Value::as_array).cloned().unwrap_or_default();
    let (now, _) = look(c);
    let placed = (0..3).all(|i| was.get(i).and_then(Value::as_f64).is_some_and(|w| near(i, w, now[i])));
    let turned = c.transform.as_ref().is_some_and(|t| (t.rotation_deg, t.opacity) != (0.0, 1.0) || t.has_aspect());
    let rest = |c: &Clip| Clip {
        id: String::new(),
        source: made.source.clone(),
        start: ZERO,
        source_in: ZERO,
        duration: ZERO,
        speed: Rational::ONE,
        freeze: false,
        reverse: false,
        transform: None,
        layout_base: None,
        link: None,
        extra: Map::new(),
        effects: c.effects.iter().filter(|e| !is_flip(e)).cloned().collect(),
        ..c.clone()
    };
    !placed || turned || rest(c) != rest(made)
}

/// 曲の時刻の `lo` から `hi` まで（None は、どこまでも）が、グループの中では `by` だけあとに鳴る
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    lo: Option<Rational>,
    hi: Option<Rational>,
    by: Rational,
    /// うしろに続きがあれば、音の切れ目（`hi` は、抜いたあとの空きの分だけ、先になることがある）
    cut: Option<Rational>,
}

/// 曲の時刻と、グループの中の時刻の対応。グループに置いてある、曲の音のクリップから読む（なければ、同じ時刻）
struct Clock {
    /// 曲の時刻の順。間が空いていれば、そこは、グループから抜いてある
    spans: Vec<Span>,
    /// 曲の音が置いてあるか
    sound: bool,
}

/// 音符から作ったクリップの、今の置き方
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seat {
    /// 音符の頭から、クリップの頭まで（曲の時刻で）
    rel: Rational,
    /// 曲の音の、どこに合わせてあるか
    span: Span,
    /// 曲の音から、手でずらした分
    off: Rational,
}

impl Clock {
    fn of(tracks: &[Track], media_id: &str) -> Clock {
        let song = |c: &&Clip| media(c) == Some(media_id) && c.speed == Rational::ONE && !c.reverse && !c.freeze;
        let list = || tracks.iter().filter(|t| t.kind == TrackKind::Audio && t.clips.iter().any(|c| song(&c)));
        let mut v: Vec<(Rational, Rational, Rational)> = list().find(|t| owner(t) == Some(AUDIO)).or_else(|| list().next()).into_iter().flat_map(|t| &t.clips).filter(song).map(|c| (c.source_in, c.source_in + c.duration, c.start - c.source_in)).collect();
        v.sort();
        let mut spans: Vec<Span> = Vec::new();
        let sound = !v.is_empty();
        for (lo, hi, by) in v {
            let Some(p) = spans.last_mut() else {
                spans.push(Span { lo: None, hi: Some(hi), by, cut: None });
                continue;
            };
            let end = p.hi.unwrap_or(lo);
            // 同じ所が 2 度鳴るなら、先のもの
            if hi <= end {
                continue;
            }
            let lo = lo.max(end);
            // 続き・音だけを消した所
            if p.by == by {
                p.hi = Some(hi);
                continue;
            }
            // 抜いた所に、まだ空きがあれば、そこまで
            let room = lo + by - end - p.by;
            if room > ZERO {
                p.hi = Some(lo.min(end + room));
            }
            p.cut = Some(end);
            spans.push(Span { lo: Some(lo), hi: Some(hi), by, cut: None });
        }
        match spans.last_mut() {
            Some(p) => p.hi = None,
            None => spans.push(Span { lo: None, hi: None, by: ZERO, cut: None }),
        }
        Clock { spans, sound }
    }

    /// 曲の時刻 `t` のある所（抜いてある所は、その手前のもの）
    fn at(&self, t: Rational) -> Span {
        self.spans[self.spans.partition_point(|s| s.lo.is_none_or(|lo| lo <= t)).max(1) - 1]
    }

    /// 曲の時刻の `a` から `b` までにかかる所
    fn over(&self, a: Rational, b: Rational) -> impl Iterator<Item = &Span> {
        let first = self.spans.partition_point(|s| s.hi.is_some_and(|hi| hi <= a));
        self.spans[first..].iter().take_while(move |s| s.lo.is_none_or(|lo| lo < b))
    }

    /// 音符 `was` から作ったクリップ `c` の、今の置き方。手で動かした・分けた上に、中身からも分からなければ None
    fn seat(&self, c: &Clip, was: &Made) -> Option<Seat> {
        let (a, b) = (was.at, was.end());
        // 中身の進み方が作ったときのままなら、中身から、音符のどこかが分かる
        let inner = (!c.freeze && !was.freeze && (c.speed, c.reverse) == (was.speed, was.reverse)).then(|| {
            let into = (c.source_in - was.from) / was.speed;
            if c.reverse { b - into - c.duration } else { a + into }
        });
        // 曲の音とそろっているもの: 中身か、頭か終わりが合う（別の所のずれで、たまたま合うものは、あと回し）
        let at = |s: &Span| c.start - s.by;
        let starts = |s: &&Span| s.lo.is_none_or(|lo| lo <= at(s)) && s.hi.is_none_or(|hi| at(s) < hi);
        let ends = |s: &&Span| s.lo.is_none_or(|lo| lo < c.end() - s.by) && s.hi.is_none_or(|hi| c.end() - s.by <= hi);
        let inside = |s: &&Span| inner == Some(at(s));
        let found = self.over(a, b).find(|s| inside(s) && starts(s)).or_else(|| self.over(a, b).find(inside)).or_else(|| self.over(a, b).find(|s| at(s) == a && starts(s) || c.end() - s.by == b && ends(s)));
        if let Some(s) = found {
            return Some(Seat { rel: at(s) - a, span: *s, off: ZERO });
        }
        let t = if c.duration == was.long { a } else { inner.filter(|t| *t < b && a < *t + c.duration)? };
        let span = self.at(t);
        Some(Seat { rel: t - a, span, off: c.start - t - span.by })
    }

    /// `seat` で分からないとき（分けた、止まった絵など）の、置き方の見当。`near` は、まわりの音符の、手でずらした分
    fn guess(&self, c: &Clip, was: &Made, near: Rational) -> Seat {
        let a = was.at;
        for s in self.over(a, was.end()) {
            let t = c.start - s.by - near;
            if a < t && t < was.end() && s.lo.is_none_or(|lo| lo <= t) && s.hi.is_none_or(|hi| t < hi) {
                return Seat { rel: t - a, span: *s, off: near };
            }
        }
        let span = self.at(a);
        Seat { rel: ZERO, span, off: c.start - span.by - a }
    }

    /// 曲の時刻で置いたクリップを、グループの中の時刻に直す（`off` は、曲の音からずらす分）。詰めた・足した所をまたぐものは、そこで分け、
    /// 抜いてある所の分はなくなる
    fn put(&self, c: &Clip, off: Rational, id: &mut dyn FnMut() -> String) -> Vec<Clip> {
        let (a, b) = (c.start, c.end());
        let mut v: Vec<Clip> = Vec::new();
        for s in self.over(a, b) {
            let mut x = c.clone();
            if let Some(hi) = s.hi.filter(|hi| *hi < b) {
                cut_end(&mut x, hi);
            }
            if let Some(lo) = s.lo.filter(|lo| *lo > a) {
                cut_head(&mut x, lo);
            }
            x.start = x.start + s.by + off;
            if x.end() <= ZERO {
                continue;
            }
            if x.start < ZERO {
                cut_head(&mut x, ZERO);
            }
            v.push(x);
        }
        let n = v.len();
        for (i, x) in v.iter_mut().enumerate() {
            if i > 0 {
                (x.id, x.link) = (id(), None);
                (x.transition_in, x.audio_transition_in) = (None, None);
            }
            if i + 1 < n {
                (x.transition_out, x.audio_transition_out) = (None, None);
            }
        }
        v
    }
}

/// クリップ `c` を、音符 `new` の頭から `long` だけに置き直す（時刻は、曲の時刻。エフェクトなどは、そのまま）
fn whole(mut c: Clip, new: &Made, made: &Clip, long: Rational) -> Clip {
    let from = if new.reverse && !new.freeze { new.from + (new.long - long) * new.speed } else { new.from };
    c.shift_keyframes(from - c.source_in);
    c.source.clone_from(&made.source);
    (c.speed, c.freeze, c.reverse) = (new.speed, new.freeze, new.reverse);
    (c.start, c.source_in, c.duration) = (new.at, from, long);
    c
}

/// 曲の側で `was` から `new` に変わった音符のクリップ（分けてあれば、いくつも。どのトラックにあるかと一緒に）を、付いていかせる。
/// `near` は、置き方の分からないものに使う、まわりの音符の、手でずらした分
fn follow(mut list: Vec<(usize, Clip)>, was: &Made, new: &Made, made: &Clip, clock: &Clock, near: Rational, id: &mut dyn FnMut() -> String) -> Vec<(usize, Clip)> {
    list.sort_by_key(|c| c.1.start);
    let seat = |c: &Clip| clock.seat(c, was).unwrap_or_else(|| clock.guess(c, was, near));
    // 曲の時刻で置いた `c` を、グループの中へ。抜いてある所に入ったら、出さない（手を加えたものは、なくさないように、前と同じずれのまま）
    let hidden = std::cell::Cell::new(false);
    let mut put = |(t, mut c): (usize, Clip), s: Seat| -> Vec<(usize, Clip)> {
        let mut v = clock.put(&c, s.off, id);
        if v.is_empty() {
            c.start = c.start + s.span.by + s.off;
            if touched(&c, made) && c.end() > ZERO {
                if c.start < ZERO {
                    cut_head(&mut c, ZERO);
                }
                v.push(c);
            } else {
                hidden.set(true);
            }
        }
        v.into_iter().map(|c| (t, c)).collect()
    };
    let Some(first) = list.first().map(|(t, c)| (*t, c.clone(), seat(c))) else { return list };
    // 速さ・向き・素材が変わった: いちばん前のものの、エフェクトなどを引き継ぐ
    if !was.runs_like(new) {
        let (t, c, s) = first;
        return put((t, whole(c, new, made, new.long)), s);
    }
    let mut out = Vec::new();
    for (t, mut c) in list {
        let s = seat(&c);
        // 今の終わり（曲の時刻で）と、音符の終わりより、どれだけ先まであるか
        let end = c.end() - s.span.by - s.off;
        let tail = end - was.end();
        // 間を詰めた・足した所で分かれた端は、手で縮めたものではない: 新しい音符の、そこにある分まで。その向こうにも音符がかかっていたのなら、
        // 向こうの分は別のクリップ（なければ、手で消したもの）。抜いた所に隠れていただけなら、音符の端まで（`put` が分ける）
        let split = |x: Option<Rational>, t: Rational| x.filter(|x| s.off == ZERO && *x == t);
        let plain = new.at + s.rel;
        let a = match split(s.span.lo, was.at + s.rel).filter(|_| s.rel > ZERO) {
            Some(lo) if clock.over(was.at, lo).any(|x| *x != s.span && x.cut.is_none_or(|c| was.at < c)) => lo.max(new.at),
            Some(_) => new.at,
            None => plain,
        };
        let b = if tail >= ZERO {
            // 終わりまであるもの・伸ばしたものは、新しい終わりに、伸ばした分を足した所まで
            new.end() + tail
        } else if let Some(hi) = split(s.span.cut, end) {
            if clock.over(hi, was.end()).any(|x| *x != s.span) { hi.min(new.end()) } else { new.end() }
        } else {
            (plain + c.duration).min(new.end())
        };
        if a >= b {
            continue;
        }
        let into = new.from - was.from;
        let from = if c.freeze {
            c.source_in + into
        } else if c.reverse {
            c.source_in + into + (new.end() - b - (was.end() - end)) * c.speed
        } else {
            c.source_in + into + (a - plain) * c.speed
        };
        let from = from.max(ZERO);
        // キーフレームは、映っているものの同じ所に残す
        c.shift_keyframes(from - c.source_in - if c.freeze { ZERO } else { (a - plain) * c.speed });
        (c.start, c.source_in, c.duration) = (a, from, b - a);
        out.extend(put((t, c), s));
    }
    // 音符が短くなって、全部が外に出たら、いちばん前のものを、頭から
    if out.is_empty() && !hidden.get() {
        let (t, c, s) = first;
        let (long, speed) = (c.duration.min(new.long), c.speed);
        out = put((t, Clip { speed, ..whole(c, new, made, long) }), s);
    }
    out
}

/// 手で置いたもの `hand` と、曲のもの `film`（優先する順の番号と一緒に）を、重ならないように並べる。曲のものどうしは、あとから始まる方を出す
/// （同じ所から始まるなら、番号の小さい方）。`hand` は動かさず、その向こうに残りがあれば、続きを出す
fn settle(mut hand: Vec<Clip>, film: Vec<(u8, Clip)>, id: &mut dyn FnMut() -> String) -> Vec<Clip> {
    hand.sort_by_key(|c| c.start);
    let mut wait: BTreeMap<(Rational, u8, usize), Clip> = film.into_iter().enumerate().map(|(i, (rank, c))| ((c.start, rank, i), c)).collect();
    let mut row: Vec<Clip> = Vec::new();
    while let Some(((start, rank, i), mut c)) = wait.pop_first() {
        if let Some(p) = row.last_mut().filter(|p| p.end() > start) {
            if p.start == start {
                // 先のもののあとに残りがあれば、そこから
                if p.end() < c.end() {
                    let to = p.end();
                    cut_head(&mut c, to);
                    wait.insert((to, rank, i), c);
                }
                continue;
            }
            cut_end(p, start);
        }
        row.push(c);
    }
    let mut out = Vec::with_capacity(row.len() + hand.len());
    for mut c in row {
        let first = hand.partition_point(|h| h.end() <= c.start);
        let end = c.end();
        let mut fresh = false;
        let mut rest = true;
        for h in hand[first..].iter().take_while(|h| h.start < end) {
            if c.start < h.start {
                let mut x = c.clone();
                cut_end(&mut x, h.start);
                if h.end() < end {
                    (x.transition_out, x.audio_transition_out) = (None, None);
                }
                out.push(x);
                fresh = true;
            }
            rest = h.end() < end;
            if !rest {
                break;
            }
            cut_head(&mut c, h.end());
            if std::mem::take(&mut fresh) {
                (c.id, c.link) = (id(), None);
                (c.transition_in, c.audio_transition_in) = (None, None);
            }
        }
        if rest {
            out.push(c);
        }
    }
    out.append(&mut hand);
    out.sort_by_key(|c| c.start);
    out
}

/// 前に作ったときの音符 `old` と、今の曲の音符 `new` を組にする。返すのは、`new` ごとの、前の名前。
/// 同じ時刻に同じ中身のあるものが先（曲でクリップを分けた・つないだときは、音は同じでも、名前が変わる）、残りは名前の同じもの
fn pair<'a>(old: &'a BTreeMap<String, Made>, new: &[(String, Made, &Clip)]) -> Vec<Option<&'a str>> {
    let at: HashMap<(&str, Rational), (&str, &Made)> = old.iter().map(|(k, m)| ((m.track.as_str(), m.at), (k.as_str(), m))).collect();
    let mut used: HashSet<&str> = HashSet::new();
    let mut out: Vec<Option<&str>> = Vec::with_capacity(new.len());
    for (_, n, _) in new {
        // 動画が見つからないもの（素材の ID が空）は、素材を見ない
        let same = |m: &Made| m.from == n.from && (m.runs_like(n) || n.media.is_empty() && m.runs_like(&Made { media: m.media.clone(), ..n.clone() }));
        out.push(at.get(&(n.track.as_str(), n.at)).filter(|x| same(x.1) && used.insert(x.0)).map(|x| x.0));
    }
    for ((k, ..), o) in new.iter().zip(&mut out).filter(|x| x.1.is_none()) {
        *o = old.get_key_value(k).map(|x| x.0.as_str()).filter(|k| used.insert(k));
    }
    out
}

/// まわりの音符の、手でずらした分（曲の時刻の順）。`t` の近くの 4 つのうち 2 つ以上が同じだけずれていれば、それ。
/// 曲の音がなければ、いちばん近いもの
fn drift(near: &[(Rational, Rational)], t: Rational, sound: bool) -> Rational {
    let i = near.partition_point(|n| n.0 < t);
    let v = &near[i.saturating_sub(2)..(i + 2).min(near.len())];
    let alike = |o: Rational| v.iter().filter(|n| n.1 == o).count();
    let one = i.checked_sub(1).or(Some(i)).and_then(|i| near.get(i)).map(|n| n.1);
    match v.iter().map(|n| n.1).max_by_key(|o| (alike(*o), Some(*o) == one)) {
        Some(o) if alike(o) > 1 => o,
        _ if !sound => one.unwrap_or(ZERO),
        _ => ZERO,
    }
}

/// 曲の映像のトラックの中身を、今の曲から作った `plan` に合わせる。曲のクリップは、どのトラックへ移してあっても、付いていかせる。
/// 返すのは、ほかのものに隠れて置けなかったものの数
fn renew(tracks: &mut [Track], g: &mut Group, media_id: &str, plan: &[Track], id: &mut dyn FnMut() -> String) -> usize {
    let clock = Clock::of(tracks, media_id);
    let (made, hidden) = (std::mem::take(&mut g.made), std::mem::take(&mut g.hidden));
    // 曲から作ったクリップを、音符ごとに取り出す。ロックしたトラックにあるものは、そのまま
    let mut fixed: HashSet<String> = HashSet::new();
    for t in tracks.iter().filter(|t| t.kind == TrackKind::Video && t.locked) {
        fixed.extend(t.clips.iter().filter_map(name).filter(|k| made.contains_key(k)));
    }
    let mut own: HashMap<String, Vec<(usize, Clip)>> = HashMap::new();
    for (i, t) in tracks.iter_mut().enumerate().filter(|(_, t)| t.kind == TrackKind::Video && !t.locked) {
        for c in std::mem::take(&mut t.clips) {
            match name(&c).filter(|k| made.contains_key(k) && !fixed.contains(k)) {
                Some(k) => own.entry(k).or_default().push((i, c)),
                None => t.clips.push(c),
            }
        }
    }
    let home: HashMap<String, usize> = tracks.iter().enumerate().filter(|(_, t)| film(t) && !t.locked).filter_map(|(i, t)| Some((owner(t)?.to_string(), i))).collect();
    let list: Vec<(String, Made, &Clip)> = plan.iter().flat_map(|t| t.clips.iter().filter_map(|c| Some((name(c)?, Made::of(owner(t).unwrap_or_default(), c), c)))).collect();
    let olds = pair(&made, &list);
    // 同じ音符の部分どうし（動く所・止まった絵）を見る名前
    let note = |c: &Clip| c.extra.get(NOTE).and_then(Value::as_array).map(|v| Value::from(v[..v.len().saturating_sub(1)].to_vec()).to_string()).unwrap_or_default();
    // 音符 → 前からあって、残っているクリップがあるか
    let mut alive: HashMap<String, bool> = HashMap::new();
    // 曲のトラック → 音符の時刻と、手でずらした分
    let mut near: HashMap<&str, Vec<(Rational, Rational)>> = HashMap::new();
    for ((_, new, c), old) in list.iter().zip(&olds) {
        let Some(old) = old else { continue };
        let clips = own.get(*old);
        let live = alive.entry(note(c)).or_default();
        let seen = std::mem::replace(live, *live || clips.is_some() || fixed.contains(*old));
        if let Some(s) = clips.filter(|_| !seen).and_then(|v| v.iter().map(|x| &x.1).min_by_key(|c| c.start)).and_then(|c| clock.seat(c, &made[*old])) {
            near.entry(&new.track).or_default().push((new.at, s.off));
        }
    }
    near.values_mut().for_each(|v| v.sort());
    let off = |new: &Made| near.get(new.track.as_str()).map_or(ZERO, |v| drift(v, new.at, clock.sound));

    let mut rows: Vec<Vec<(u8, Clip)>> = tracks.iter().map(|_| Vec::new()).collect();
    // 前に置けなかったもの（曲の側で変わっていなければ、空いている所にだけ置く。ほかのものは切らない）
    let mut late = rows.clone();
    // 置けたら、記録するもの
    let mut wait: Vec<(String, Made)> = Vec::new();
    // 動かす前のもの（動かした先で、ほかのものに全部隠れたときのため）
    let mut kept: Vec<(usize, Clip, usize)> = Vec::new();
    for (n, ((key, new, clip), old)) in list.iter().zip(&olds).enumerate() {
        let lost = new.media.is_empty();
        let Some(old) = old else {
            if fixed.contains(key) || lost {
                continue;
            }
            if alive.get(&note(clip)) == Some(&false) {
                // 同じ音符の、ほかの部分が全部消してある: これも、消したことにする
                g.made.insert(key.clone(), new.clone());
            } else if let Some(i) = home.get(&new.track) {
                let mut c = (*clip).clone();
                let ([x, y, scale], flip) = look(&c);
                c.extra.insert(LOOK.into(), json!([x, y, scale, flip]));
                let mut v = clock.put(&c, off(new), id);
                if let Some(c) = v.first_mut() {
                    c.id = id();
                }
                let to = if hidden.get(key) == Some(new) { &mut late } else { &mut rows };
                to[*i].extend(v.into_iter().map(|c| (2, c)));
                wait.push((key.clone(), new.clone()));
            }
            continue;
        };
        let was = &made[*old];
        if fixed.contains(*old) {
            g.made.insert(old.to_string(), was.clone());
            continue;
        }
        // 動画が見つからなければ、前のまま
        let now = if lost { was.clone() } else { new.clone() };
        // 消してあれば、消したまま
        let Some(mine) = own.remove(*old) else {
            g.made.insert(key.clone(), now);
            continue;
        };
        let same = lost || was == new;
        kept.extend(mine.first().filter(|_| !same).map(|(i, c)| (*i, c.clone(), n)));
        for (mut i, mut c) in if same { mine } else { follow(mine, was, new, clip, &clock, off(new), id) } {
            if !lost {
                restyle(&mut c, clip);
            }
            c.extra.insert(NOTE.into(), clip.extra[NOTE].clone());
            // 曲で、別のトラックへ移した音符
            if was.track != new.track && home.get(&was.track) == Some(&i) {
                i = home.get(&new.track).copied().unwrap_or(i);
            }
            rows[i].push((!same as u8, c));
        }
        wait.push((key.clone(), now));
    }
    let arrange = |tracks: &mut [Track], rows: &mut [Vec<(u8, Clip)>], id: &mut dyn FnMut() -> String| -> HashSet<String> {
        for (t, row) in tracks.iter_mut().zip(rows).filter(|(t, row)| t.kind == TrackKind::Video && !t.locked && !row.is_empty()) {
            t.clips = settle(std::mem::take(&mut t.clips), std::mem::take(row), id);
        }
        tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| &t.clips).filter_map(name).collect()
    };
    let mut shown = arrange(tracks, &mut rows, id);
    // 手でずらした先で、ほかのものに全部隠れたものは、新しい音符と同じ所へ戻す
    for (i, c, n) in kept {
        let (key, new, clip) = &list[n];
        if !shown.contains(key) {
            let mut c = whole(c, new, clip, new.long);
            restyle(&mut c, clip);
            c.extra.insert(NOTE.into(), clip.extra[NOTE].clone());
            rows[i].extend(clock.put(&c, off(new), id).into_iter().map(|c| (2, c)));
        }
    }
    for (row, late) in rows.iter_mut().zip(late) {
        row.extend(late);
    }
    if rows.iter().any(|r| !r.is_empty()) {
        shown = arrange(tracks, &mut rows, id);
    }
    let (there, left): (Vec<_>, Vec<_>) = wait.into_iter().partition(|(k, _)| shown.contains(k));
    let left = {
        g.made.extend(there);
        g.hidden.extend(left);
        g.hidden.len()
    };
    // なくなった音符も、ロックしたトラックにあるうちは
    for k in fixed {
        if let Some(m) = made.get(&k) {
            g.made.entry(k).or_insert_with(|| m.clone());
        }
    }
    left
}

/// 曲の側で鳴らしているかを写す。変わったときだけ（手で隠した・出したものは、そのまま）
fn hide(own: &mut Track, silent: bool) {
    let was = own.extra.get(SILENT) == Some(&json!(true));
    if was != silent {
        own.muted = silent;
        if silent { drop(own.extra.insert(SILENT.into(), json!(true))) } else { drop(own.extra.remove(SILENT)) }
    }
}

/// 曲でトラックの順を変えたら、グループのトラックも同じ順に（変えていなければ、手で並べ替えた順のまま）。間のほかのトラックは動かさない
fn reorder(tracks: &mut [Track], was: &[String], now: &[&str]) {
    let place = |t: &Track| Some((was.iter().position(|x| Some(x.as_str()) == owner(t))?, now.iter().position(|x| Some(*x) == owner(t))?));
    let mut list: Vec<(usize, usize, usize)> = tracks.iter().enumerate().filter(|(_, t)| film(t) && !t.locked).filter_map(|(i, t)| place(t).map(|p| (p.0, p.1, i))).collect();
    list.sort();
    if list.is_sorted_by_key(|x| x.1) {
        return;
    }
    let mut slots: Vec<usize> = list.iter().map(|x| x.2).collect();
    slots.sort();
    list.sort_by_key(|x| x.1);
    let new: Vec<Track> = list.iter().map(|x| tracks[x.2].clone()).collect();
    for (i, t) in slots.into_iter().zip(new) {
        tracks[i] = t;
    }
}

/// グループの中身を、曲から作った `plan` に合わせる。`timeline_id` がなければ、新しく作る。グループの ID を返す。
/// `plan` の ID は付け直す。`Track::muted` は、曲の側で鳴らしていないもの。素材の ID が空のクリップは、動画が見つからないもの
pub(crate) fn set(p: &mut Project, media_id: &str, timeline_id: Option<&str>, name: &str, settings: Option<&SequenceSettings>, files: &BTreeMap<String, String>, plan: &[Track]) -> Result<String, CommandError> {
    let m = p.media(media_id).ok_or_else(|| CommandError::NotFound(tf!("素材 {}", media_id)))?;
    let long = m.info.as_ref().map(|i| i.duration).filter(|d| *d > ZERO).ok_or_else(|| CommandError::Invalid(tf!("{id} の情報がありません", id = media_id)))?;
    for c in plan.iter().flat_map(|t| &t.clips) {
        let ok = media(c).is_some_and(|m| m.is_empty() || p.media(m).is_some());
        if !ok || c.duration <= ZERO || c.start.is_negative() || c.source_in.is_negative() || c.speed <= ZERO {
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
    let s = &mut p.sequences[at];
    let cuts = cut_transitions(s);
    let mut g: Group = s.extra.remove(GROUP).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    (g.media, g.files) = (media_id.into(), files.clone());
    let mut tracks = std::mem::take(&mut s.tracks);

    let names: Vec<&str> = plan.iter().filter_map(owner).collect();
    reorder(&mut tracks, &g.tracks, &names);
    // 曲の順で、手前のトラックのすぐ上に足していく
    let mut last: Option<usize> = None;
    for t in plan {
        let Some(o) = owner(t) else { continue };
        if let Some(i) = tracks.iter().position(|x| film(x) && owner(x) == Some(o)) {
            if !tracks[i].locked {
                hide(&mut tracks[i], t.muted);
            }
            last = Some(i);
        } else if !t.muted && !g.tracks.iter().any(|x| x == o) {
            // 鳴らしていないトラックは作らない。前に作ったのに、もうなければ、手で消したもの
            let mut new = Track::new(p.alloc_id("t"), TrackKind::Video, t.name.clone());
            new.extra = t.extra.clone();
            let i = last.map_or_else(|| tracks.iter().position(film).unwrap_or(0), |i| i + 1);
            tracks.insert(i, new);
            last = Some(i);
        }
    }
    let there: HashSet<String> = tracks.iter().filter(|t| film(t)).filter_map(|t| owner(t).map(str::to_string)).collect();
    g.tracks = names.iter().filter(|o| there.contains(**o) || g.tracks.iter().any(|x| x == *o)).map(|o| o.to_string()).collect();

    // 置けなかったものは、まわりが決まってから、もう 1 度（置けなくなるまで。2 度合わせても、同じになるように）
    let mut left = usize::MAX;
    for _ in 0..8 {
        let n = renew(&mut tracks, &mut g, media_id, plan, &mut || p.alloc_id("c"));
        if n == 0 || n == left {
            break;
        }
        left = n;
    }

    // なくなった曲のトラックは、手で置いたものが残っていなければ、消す
    let gone: Vec<String> = tracks.iter().filter(|t| film(t) && !t.locked && t.clips.is_empty() && !names.contains(&owner(t).unwrap_or_default())).map(|t| t.id.clone()).collect();
    tracks.retain(|t| !gone.contains(&t.id));
    for t in &mut tracks {
        t.matte.take_if(|m| gone.contains(&m.track_id));
    }
    // 曲の音
    match tracks.iter_mut().find(|t| owner(t) == Some(AUDIO)) {
        Some(t) => {
            // 作ったときのまま、頭から終わりまで置いてあれば、曲の新しい長さに
            let was: Option<Rational> = t.extra.get(MADE).and_then(|v| serde_json::from_value(v.clone()).ok());
            if let ([c], Some(was)) = (&mut t.clips[..], was)
                && !t.locked
                && media(c) == Some(media_id)
                && (c.start, c.source_in, c.speed, c.duration) == (ZERO, ZERO, Rational::ONE, was)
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
            t.clips.push(Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: media_id.into(), stream_index: None }, ZERO, ZERO, long));
            tracks.push(t);
        }
        None => {}
    }
    let s = &mut p.sequences[at];
    s.tracks = tracks;
    s.extra.insert(GROUP.into(), serde_json::to_value(g).unwrap_or_default());
    drop_broken_cuts(s, &cuts);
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

    // ---- 曲のまね: 音符の並びから、曲の側（`film.rs`）と同じ形の置き方を作る -----------------------------------------

    const FPS: i64 = 60;

    /// 音符: 番号・拍・長さ（拍）・スライス
    type Note = (i64, f64, f64, i64);

    /// 音符ごとに、動く所（0.4 秒まで）と、次の音までの止まった絵
    fn plan(clip: &str, notes: &[Note], bpm: f64) -> Vec<Clip> {
        let mut v = notes.to_vec();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v.dedup_by(|a, b| a.1 == b.1);
        let frame = |beat: f64| (beat * 60.0 / bpm * FPS as f64).round() as i64;
        let mut out: Vec<Clip> = Vec::new();
        for (i, n) in v.iter().enumerate() {
            let (a, end) = (frame(n.1), v.get(i + 1).map_or(FPS * 40, |x| frame(x.1)));
            let b = end.min(frame(n.1 + n.2)).min(a + 24).max(a + 1);
            if a >= end {
                continue;
            }
            for (k, (x, y)) in [(a, b), (b, end)].into_iter().enumerate().filter(|(_, r)| r.0 < r.1) {
                let at = |f: i64| Rational::new(f, FPS);
                let from = Rational::integer(n.3) + if k == 1 { at(b - a - 1) } else { ZERO };
                let mut c = Clip::new("x".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, at(x), from, at(y - x));
                c.freeze = k == 1;
                c.extra.insert(NOTE.into(), json!([clip, n.0, 0, k]));
                out.push(c);
            }
        }
        out
    }

    /// 60 秒の曲のプロジェクト
    fn long_project() -> Editor {
        let mut e = project();
        e.project.media.iter_mut().for_each(|m| m.info.as_mut().unwrap().duration = Rational::integer(60));
        e
    }

    /// (音符の名前, 始まり, 素材の中の始まり, 長さ, 静止) の並び
    type Row = (String, Rational, Rational, Rational, bool);

    fn rows(c: &[Clip]) -> Vec<Row> {
        c.iter().map(|c| (name(c).unwrap_or_default(), c.start, c.source_in, c.duration, c.freeze)).collect()
    }

    fn film_rows(e: &Editor, id: &str) -> Vec<Row> {
        rows(&e.project.sequence(id).unwrap().tracks[0].clips)
    }

    /// 曲の音の置き方のとおりに、`plan` を置いたもの（手で置いたもの `hand` の分は空ける）
    fn expected(e: &Editor, id: &str, plan: &[Clip]) -> Vec<Row> {
        let t = &e.project.sequence(id).unwrap().tracks;
        let clock = Clock::of(t, "m1");
        let hand: Vec<Clip> = t[0].clips.iter().filter(|c| name(c).is_none()).cloned().collect();
        let v = plan.iter().flat_map(|c| clock.put(c, ZERO, &mut || "n".into())).map(|c| (0, c)).collect();
        rows(&settle(hand, v, &mut || "n".into()))
    }

    fn sane(e: &Editor, what: &str) {
        for t in e.project.sequences.iter().flat_map(|s| &s.tracks) {
            assert!(t.clips.windows(2).all(|w| w[0].end() <= w[1].start), "{what}: 重なり {:?}", rows(&t.clips));
            assert!(t.clips.iter().all(|c| c.duration > ZERO && !c.start.is_negative() && !c.source_in.is_negative()), "{what}: {:?}", rows(&t.clips));
        }
        let ids: Vec<&String> = e.project.sequences.iter().flat_map(|s| &s.tracks).flat_map(|t| std::iter::once(&t.id).chain(t.clips.iter().map(|c| &c.id))).collect();
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "{what}: ID の重なり");
    }

    fn eight() -> Vec<Note> {
        (0..8).map(|i| (i + 1, i as f64, 0.5, i % 3)).collect()
    }

    /// 間に静止画を入れた・消して詰めたグループでも、テンポや音符を変えると、曲の音とそろった所へ動く。後ろのものは消えない
    #[test]
    fn a_closed_up_or_stretched_group_stays_with_the_sound() {
        let mut e = long_project();
        let go = |e: &mut Editor, v: Vec<Clip>| go(e, vec![track("t1", v)]);
        let id = go(&mut e, plan("c", &eight(), 120.0));
        // 1.25 秒に 1 秒の静止画（音も分かれる）
        let at = |e: &Editor, t: f64| e.project.sequence(&id).unwrap().tracks[0].clips.iter().find(|c| c.start <= sec(t) && sec(t) < c.end()).unwrap().id.clone();
        let c = at(&e, 1.25);
        e.apply(Command::InsertFreezeFrame { timeline_id: id.clone(), clip_id: c, at: sec(1.25), duration: sec(1.0), placement: crate::command::FreezePlacement::Insert }).unwrap();
        for bpm in [130.0, 95.0, 120.0, 180.0, 60.0, 120.0] {
            let p = plan("c", &eight(), bpm);
            go(&mut e, p.clone());
            sane(&e, "静止画");
            assert_eq!(film_rows(&e, &id), expected(&e, &id, &p), "{bpm}");
        }
        // 音符 1 つを少し前へ・足す・消す
        let mut n = eight();
        n[5].1 -= 0.25;
        n.push((9, 6.5, 0.5, 1));
        n.remove(1);
        let p = plan("c", &n, 120.0);
        go(&mut e, p.clone());
        assert_eq!(film_rows(&e, &id), expected(&e, &id, &p));
        // 3.5 秒から 4.5 秒を、映像も音も抜いて詰める
        let mut cut = Vec::new();
        for (i, t) in [(0, 3.5), (0, 4.5), (1, 3.5), (1, 4.5)] {
            let list = e.project.sequence(&id).unwrap().tracks[i].clips.clone();
            if let Some(c) = list.iter().find(|c| c.start < sec(t) && sec(t) < c.end()) {
                e.apply(Command::SplitClip { timeline_id: id.clone(), clip_id: c.id.clone(), at: sec(t) }).unwrap();
            }
        }
        for t in &e.project.sequence(&id).unwrap().tracks {
            cut.extend(t.clips.iter().filter(|c| sec(3.5) <= c.start && c.end() <= sec(4.5)).map(|c| c.id.clone()));
        }
        e.apply(Command::RippleDelete { timeline_id: id.clone(), clip_ids: cut }).unwrap();
        assert_eq!(film_rows(&e, &id), expected(&e, &id, &p), "抜いたところ");
        for bpm in [126.0, 118.0, 150.0] {
            let p = plan("c", &n, bpm);
            go(&mut e, p.clone());
            sane(&e, "抜いた");
            // まるごと抜いた音符は、消したもの
            let left: HashSet<String> = film_rows(&e, &id).into_iter().map(|r| r.0).collect();
            let want: Vec<Row> = expected(&e, &id, &p).into_iter().filter(|r| left.contains(&r.0)).collect();
            assert_eq!(film_rows(&e, &id), want, "{bpm}");
        }
    }

    /// 音は詰めずに、映像だけを後ろへずらしたグループ。ずらした分は、音符が動いても、新しい音符にも残る
    #[test]
    fn a_shifted_picture_keeps_its_shift() {
        let mut e = long_project();
        let id = go(&mut e, vec![track("t1", plan("c", &eight(), 120.0))]);
        let ids: Vec<String> = e.project.sequence(&id).unwrap().tracks[0].clips.iter().filter(|c| c.start >= sec(1.5)).map(|c| c.id.clone()).collect();
        e.apply(Command::MoveClips { timeline_id: id.clone(), clip_ids: ids, marker_ids: vec![], offset: sec(1.0) }).unwrap();
        let mut n = eight();
        n.push((9, 5.5, 0.25, 1));
        let p = plan("c", &n, 100.0);
        go(&mut e, vec![track("t1", p.clone())]);
        sane(&e, "ずらした");
        let want: Vec<Row> = rows(&p).into_iter().map(|r| if r.1 >= Rational::new(9, 5) { (r.0, r.1 + sec(1.0), r.2, r.3, r.4) } else { r }).collect();
        assert_eq!(film_rows(&e, &id), want);
    }

    /// 伸ばしたもの・スローにしたもの・境目を動かしたものは、曲の頭に 1 小節足しても、伸ばしたまま
    #[test]
    fn stretched_clips_stay_stretched() {
        let mut e = long_project();
        let id = go(&mut e, vec![track("t1", plan("c", &eight(), 120.0))]);
        let c = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        let v = c(&e);
        // 1 番: 止まった絵を消して、半分の速さで次の音まで。2 番: 境目を 0.1 秒あとへ。3 番: 頭と終わりを縮める
        e.apply(Command::DeleteClip { timeline_id: id.clone(), clip_id: v[1].id.clone() }).unwrap();
        e.apply(Command::SetClipSpeed { timeline_id: id.clone(), clip_ids: vec![v[0].id.clone()], speed: Rational::new(1, 2), change_pitch: false, ripple: false, keep_duration: false, linked: false }).unwrap();
        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: v[3].id.clone(), start: Some(sec(0.85)), source_in: None, duration: Some(sec(0.15)) }).unwrap();
        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: v[2].id.clone(), start: None, source_in: None, duration: Some(sec(0.35)) }).unwrap();
        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: v[4].id.clone(), start: Some(sec(1.05)), source_in: Some(v[4].source_in + sec(0.05)), duration: Some(sec(0.1)) }).unwrap();
        let before = c(&e);
        let n: Vec<Note> = eight().into_iter().map(|n| (n.0, n.1 + 4.0, n.2, n.3)).collect();
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        sane(&e, "伸ばした");
        // 最後の絵は、曲の終わりまで
        let last = before.len() - 1;
        assert_eq!(rows(&c(&e))[..last], rows(&before).into_iter().map(|r| (r.0, r.1 + sec(2.0), r.2, r.3, r.4)).collect::<Vec<_>>()[..last]);
        assert!(c(&e).iter().zip(&before).all(|(a, b)| a.id == b.id && a.speed == b.speed));
        // 次の音が近づいたら、重なる分だけ、前のものを切る
        let mut n = n;
        n[1].1 -= 0.25;
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        sane(&e, "近づいた");
        let v = film_rows(&e, &id);
        assert_eq!((v[0].3, v[1].1), (Rational::new(23, 60), Rational::new(143, 60)));
    }

    /// 別の曲のトラック・手で足したトラックへ移したクリップも、なくならずに、付いていく。曲で、別のトラックへ移した音符も
    #[test]
    fn clips_moved_to_other_tracks_are_not_lost() {
        let mut e = long_project();
        let two = |bpm: f64| vec![track("t1", plan("a", &eight()[..4], bpm)), track("t2", plan("b", &[(1, 6.0, 0.5, 1)], bpm))];
        let id = go(&mut e, two(120.0));
        let tid: Vec<String> = e.project.sequence(&id).unwrap().tracks.iter().map(|t| t.id.clone()).collect();
        let own = e.apply(Command::AddTrack { timeline_id: id.clone(), kind: TrackKind::Video, name: "上".into() }).unwrap().created[0].clone();
        let c = e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        let mv = |e: &mut Editor, clip: &Clip, to: &str| e.apply(Command::MoveClip { timeline_id: id.clone(), clip_id: clip.id.clone(), start: clip.start, track_id: Some(to.into()) }).unwrap();
        mv(&mut e, &c[0], &tid[1]);
        mv(&mut e, &c[2], &own);
        let at = |e: &Editor| {
            let mut v: Vec<(String, String, Rational)> = e.project.sequence(&id).unwrap().tracks.iter().flat_map(|t| t.clips.iter().filter(|c| name(c).is_some() && !c.freeze).map(|c| (c.id.clone(), t.id.clone(), c.start))).collect();
            v.sort();
            v
        };
        let before = at(&e);
        go(&mut e, two(120.0));
        assert_eq!(at(&e), before);
        go(&mut e, two(60.0));
        sane(&e, "移した");
        assert_eq!(at(&e), before.iter().map(|x| (x.0.clone(), x.1.clone(), x.2 * Rational::integer(2))).collect::<Vec<_>>());
        // 曲で、1 つ目のトラックのクリップを 2 つ目へ
        go(&mut e, vec![track("t1", vec![]), track("t2", plan("a", &eight()[..4], 60.0))]);
        sane(&e, "曲で移した");
        let s = e.project.sequence(&id).unwrap();
        assert_eq!((s.tracks[0].clips.len(), s.tracks[1].clips.len()), (0, 7));
        assert!(s.tracks[1].clips.iter().any(|x| x.id == c[1].id) && s.tracks.iter().find(|t| t.id == own).unwrap().clips[0].id == c[2].id);
    }

    /// 消したトラックは戻さない。間のトラックと、手で並べ替えた順は、そのまま。曲で順を変えたら、合わせる
    #[test]
    fn removed_and_arranged_tracks_stay() {
        let mut e = long_project();
        let t = |k: &str| track(k, plan(k, &[(1, 0.0, 0.5, 0)], 120.0));
        let id = go(&mut e, vec![t("a"), t("b")]);
        let order = |e: &Editor| e.project.sequence(&id).unwrap().tracks.iter().map(|t| owner(t).unwrap_or("-").to_string()).collect::<Vec<_>>().join(" ");
        let s = e.project.sequence_mut(&id).unwrap();
        s.tracks.insert(1, Track::new("mine".into(), TrackKind::Video, "間"));
        go(&mut e, vec![t("a"), t("b")]);
        assert_eq!(order(&e), "a - b audio");
        // 曲で増えたトラックは、曲の順の所に
        go(&mut e, vec![t("0"), t("a"), t("x"), t("b"), t("z")]);
        assert_eq!(order(&e), "0 a x - b z audio");
        let of = |e: &Editor, k: &str| e.project.sequence(&id).unwrap().tracks.iter().find(|t| owner(t) == Some(k)).unwrap().id.clone();
        let x = of(&e, "x");
        e.apply(Command::RemoveTrack { timeline_id: id.clone(), track_id: x }).unwrap();
        e.project.sequence_mut(&id).unwrap().tracks.swap(0, 1);
        go(&mut e, vec![t("0"), t("a"), t("x"), t("b"), t("z")]);
        assert_eq!(order(&e), "a 0 - b z audio");
        // 曲で順を変えた・1 つ減った
        go(&mut e, vec![t("z"), t("b"), t("x"), t("0")]);
        assert_eq!(order(&e), "z - b 0 audio");
        // 曲から 1 度なくなれば、忘れる
        go(&mut e, vec![t("z")]);
        go(&mut e, vec![t("z"), t("x")]);
        assert_eq!(order(&e), "z x - audio");
        assert!(takes(e.project.sequence(&id).unwrap(), "x", false) && takes(e.project.sequence(&id).unwrap(), "new", true) && !takes(e.project.sequence(&id).unwrap(), "new", false));
    }

    /// 新しい音符: 手で置いたものに隠れて置けなければ、あとで空いたときに出す。映像を消した音符の、止まった絵だけが出てこない
    #[test]
    fn new_notes_wait_for_room() {
        let mut e = long_project();
        let id = go(&mut e, vec![track("t1", plan("c", &[(1, 0.0, 0.5, 0), (2, 0.5, 0.5, 1)], 120.0))]);
        let own = Clip::new("own".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, sec(20.0), ZERO, sec(19.9));
        e.project.sequence_mut(&id).unwrap().tracks[0].clips.retain(|c| c.start < sec(20.0) && !c.freeze);
        e.project.sequence_mut(&id).unwrap().tracks[0].clips.push(own);
        let n = [(1, 0.0, 0.5, 0), (2, 0.5, 0.5, 1), (3, 50.0, 0.5, 2)];
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        let has = |e: &Editor, n: i64| film_rows(e, &id).iter().filter(|r| r.0.starts_with(&format!("[\"c\",{n},"))).count();
        assert_eq!((has(&e, 2), has(&e, 3)), (1, 1), "{:?}", film_rows(&e, &id));
        // 20 秒からのものをどけると、25 秒の音符の動く所が出る
        e.project.sequence_mut(&id).unwrap().tracks[0].clips.retain(|c| c.id != "own");
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        assert_eq!(has(&e, 3), 2, "{:?}", film_rows(&e, &id));
        // 1 番の映像を消して、曲で 2 番を消す: 1 番の止まった絵は出さない
        let c = e.project.sequence(&id).unwrap().tracks[0].clips[0].id.clone();
        e.apply(Command::DeleteClip { timeline_id: id.clone(), clip_id: c }).unwrap();
        go(&mut e, vec![track("t1", plan("c", &[n[0], n[2]], 120.0))]);
        assert_eq!((has(&e, 1), has(&e, 2), has(&e, 3)), (0, 0, 2));
    }

    /// 曲でクリップを分けた・つないで、音符の名前が変わっても、同じ所の手直しは残る
    #[test]
    fn renamed_notes_keep_their_edits() {
        let mut e = long_project();
        let n = eight();
        let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        let v = e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        e.apply(Command::DeleteClip { timeline_id: id.clone(), clip_id: v[10].id.clone() }).unwrap();
        e.project.sequence_mut(&id).unwrap().tracks[0].clips[12].effects.push(VideoEffect::new(EffectKind::Invert, 3));
        let before = e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        // 後ろの半分は新しいクリップで、番号も振り直し
        let mut p = plan("c", &n, 120.0);
        for c in p.iter_mut().filter(|c| c.start >= sec(2.0)) {
            let old = c.extra[NOTE].as_array().unwrap().clone();
            c.extra.insert(NOTE.into(), json!(["d", 20 - old[1].as_i64().unwrap(), 0, old[3]]));
        }
        go(&mut e, vec![track("t1", p.clone())]);
        let now = &e.project.sequence(&id).unwrap().tracks[0].clips;
        let strip = |c: &[Clip]| c.iter().map(|c| Clip { extra: Map::new(), ..c.clone() }).collect::<Vec<_>>();
        assert_eq!(strip(now), strip(&before));
        assert!(now.iter().all(|c| p.iter().any(|x| name(x) == name(c))));
    }

    /// 縦横比を変えて「画面を埋める」にしたグループは、曲を合わせても埋めたまま。新しい音符も。元の縦横比に戻せば、元の大きさ
    #[test]
    fn filled_groups_stay_filled() {
        let mut e = long_project();
        // 曲の側と同じく、グループの広さに収める
        let look = |e: &Editor, n: &[i64]| {
            let (w, h, k) = e.project.song_film("m1").map_or((e.project.settings.width, e.project.settings.height, 1.0), canvas);
            let v = n.iter().map(|n| {
                let mut c = clip(*n, *n as f64, 1.0, false);
                let t = c.transform.as_mut().unwrap();
                (t.x, t.scale) = (-(w as f64) / 4.0 * k, (w as f64 / 1280.0).min(h as f64 / 720.0) * k);
                c
            });
            vec![track("t1", v.collect())]
        };
        let p = look(&e, &[1, 2]);
        let id = go(&mut e, p);
        let set = |e: &mut Editor, w: u32, h: u32, m: Option<LayoutAdjust>| {
            let s = e.project.sequence(&id).unwrap().settings.clone();
            e.apply(Command::SetTimelineSettings { timeline_id: id.clone(), settings: SequenceSettings { width: w, height: h, ..s }, adjust: m }).unwrap();
        };
        let (w, h) = { let s = &e.project.sequence(&id).unwrap().settings; (s.width, s.height) };
        let at = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.transform.as_ref().map(|t| (t.x, t.scale)).unwrap()).collect::<Vec<_>>();
        let home = at(&e)[0];
        set(&mut e, h, w, Some(LayoutAdjust::Fill));
        let filled = at(&e);
        assert!(filled[0].1 > home.1 * 1.7);
        let p = look(&e, &[1, 2, 3]);
        go(&mut e, p);
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-6;
        assert!(at(&e).len() == 3 && at(&e).iter().all(|x| near(*x, filled[0])), "{:?} {filled:?}", at(&e));
        set(&mut e, h / 2, w / 2, Some(LayoutAdjust::Fill));
        set(&mut e, w, h, Some(LayoutAdjust::Fill));
        let p = look(&e, &[1, 2, 3, 4]);
        go(&mut e, p);
        // 前からあるものは元の値そのもの。途中で足したものも同じ
        assert!(at(&e)[..2].iter().all(|x| *x == home) && at(&e).iter().all(|x| near(*x, home)), "{:?} {home:?}", at(&e));
        assert_eq!(canvas(e.project.sequence(&id).unwrap()), (w, h, 1.0));
        // 合わせないで変えたら、大きさはそのまま
        set(&mut e, w / 2, h / 2, None);
        let p = look(&e, &[1, 2, 3, 4, 5]);
        go(&mut e, p);
        assert!(at(&e).len() == 5 && at(&e).iter().all(|x| near(*x, home)), "{:?}", at(&e));
    }

    /// 逆再生の音符: 長さが変わっても、縮めても、頭に映るものは同じ
    #[test]
    fn backward_notes_keep_their_picture() {
        let back = |at: f64, long: f64| {
            let mut c = clip(1, at, long, false);
            // 2 秒のスライスの、終わりから
            (c.reverse, c.source_in) = (true, sec(3.0 - long));
            vec![track("t1", vec![c])]
        };
        let mut e = long_project();
        let id = go(&mut e, back(0.0, 1.0));
        let at = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| (c.start.as_f64(), c.source_in.as_f64(), c.duration.as_f64())).collect::<Vec<_>>();
        go(&mut e, back(0.5, 1.5));
        assert_eq!(at(&e), [(0.5, 1.5, 1.5)]);
        // 真ん中で分けて、終わりを縮める: 前半は 2.25〜3.0、後半は 1.75〜2.25
        let c = e.project.sequence(&id).unwrap().tracks[0].clips[0].id.clone();
        let d = e.apply(Command::SplitClip { timeline_id: id.clone(), clip_id: c, at: sec(1.25) }).unwrap().created[0].clone();
        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: d, start: None, source_in: Some(sec(1.75)), duration: Some(sec(0.5)) }).unwrap();
        assert_eq!(at(&e), [(0.5, 2.25, 0.75), (1.25, 1.75, 0.5)]);
        go(&mut e, back(1.0, 2.0));
        assert_eq!(at(&e), [(1.0, 2.25, 0.75), (1.75, 1.75, 0.5)]);
        go(&mut e, back(1.0, 1.0));
        assert_eq!(at(&e), [(1.0, 2.25, 0.75), (1.75, 2.0, 0.25)]);
    }

    /// 乱数で、編集と曲の変更をくり返す: 曲が同じなら何も変わらない・重ならない・2 度合わせても同じ・手を加えていなければ、作り直したものと同じ
    #[test]
    fn random_edits_and_songs_stay_sane() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) % n
        };
        // もっと探すときは、回数を LTV_FUZZ に
        for round in 0..std::env::var("LTV_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(400) {
            let mut e = long_project();
            let mut notes: Vec<Note> = (0..3 + rnd(10) as i64).map(|i| (i + 1, rnd(32) as f64 / 2.0, 0.25 + rnd(8) as f64 / 4.0, rnd(4) as i64)).collect();
            let mut bpm = 60.0 + rnd(140) as f64;
            let id = go(&mut e, vec![track("t1", plan("c", &notes, bpm))]);
            // 0: 編集しない、1: 音と一緒に、間を足す・抜くだけ、2: 何でも
            let kind = round % 3;
            for step in 0..3 {
                for _ in 0..if kind == 0 { 0 } else { 1 + rnd(4) } {
                    let s = e.project.sequence(&id).unwrap().clone();
                    let Some(c) = s.tracks[0].clips.get(rnd(s.tracks[0].clips.len().max(1) as u64) as usize).cloned() else { break };
                    let inside = c.start + c.duration * Rational::new(rnd(4) as i64, 4);
                    let t = || id.clone();
                    // 静止画の長さは、抜いた長さとちょうど打ち消し合わないように（音の切れ目が見えなくなる）。断られるものは、そのまま
                    _ = match if kind == 1 { rnd(2) } else { rnd(9) } {
                        0 => e.apply(Command::InsertFreezeFrame { timeline_id: t(), clip_id: c.id, at: inside, duration: Rational::new(1 + 7 * rnd(90) as i64, 7 * FPS), placement: crate::command::FreezePlacement::Insert }),
                        1 => {
                            // `inside` から少しの間を、映像も音も抜く（音符が丸ごと消えるほどは、抜かない）
                            let to = inside + (c.end() - inside) * Rational::new(1 + rnd(3) as i64, 4);
                            for i in [0, 1] {
                                for x in [inside, to] {
                                    let hit = e.project.sequence(&id).unwrap().tracks[i].clips.iter().find(|c| c.start < x && x < c.end()).map(|c| c.id.clone());
                                    if let Some(h) = hit {
                                        e.apply(Command::SplitClip { timeline_id: t(), clip_id: h, at: x }).unwrap();
                                    }
                                }
                            }
                            let cut = e.project.sequence(&id).unwrap().tracks.iter().flat_map(|t| &t.clips).filter(|c| inside <= c.start && c.end() <= to).map(|c| c.id.clone()).collect();
                            if inside > c.start { e.apply(Command::RippleDelete { timeline_id: t(), clip_ids: cut }) } else { Ok(Default::default()) }
                        }
                        2 => e.apply(Command::DeleteClip { timeline_id: t(), clip_id: c.id }),
                        3 => e.apply(Command::SplitClip { timeline_id: t(), clip_id: c.id, at: inside }),
                        4 => e.apply(Command::MoveClip { timeline_id: t(), clip_id: c.id, start: (c.start + Rational::new(rnd(120) as i64 - 60, FPS)).max(ZERO), track_id: None }),
                        5 => e.apply(Command::TrimClip { timeline_id: t(), clip_id: c.id.clone(), start: Some(inside), source_in: Some(c.local_time(inside)), duration: Some(c.end() - inside) }),
                        6 => e.apply(Command::TrimClip { timeline_id: t(), clip_id: c.id, start: None, source_in: None, duration: Some(c.duration * Rational::new(1 + rnd(8) as i64, 4)) }),
                        7 => e.apply(Command::SetClipSpeed { timeline_id: t(), clip_ids: vec![c.id], speed: Rational::new(1 + rnd(6) as i64, 4), change_pitch: false, ripple: rnd(2) == 0, keep_duration: false, linked: false }),
                        _ => e.apply(Command::TrimClip { timeline_id: t(), clip_id: c.id, start: None, source_in: Some((c.source_in + Rational::new(rnd(20) as i64 - 10, FPS)).max(ZERO)), duration: None }),
                    };
                }
                let what = format!("{round}-{step} ({kind})");
                sane(&e, &what);
                let before = e.project.sequence(&id).unwrap().clone();
                go(&mut e, vec![track("t1", plan("c", &notes, bpm))]);
                let clips = |s: &Sequence| s.tracks.iter().map(|t| t.clips.clone()).collect::<Vec<_>>();
                let now: Vec<Clip> = clips(e.project.sequence(&id).unwrap()).concat();
                assert!(clips(&before).concat().iter().all(|c| now.contains(c)), "{what}: 曲が同じなら、そのまま");
                // 曲を変える
                match rnd(5) {
                    0 => bpm = 60.0 + rnd(140) as f64,
                    1 => notes.iter_mut().for_each(|n| n.1 += 4.0),
                    2 => drop(notes.remove(rnd(notes.len() as u64) as usize)),
                    3 => notes.push((100 + step, rnd(32) as f64 / 2.0, 0.5, rnd(4) as i64)),
                    _ => {
                        let i = rnd(notes.len() as u64) as usize;
                        notes[i].1 = rnd(64) as f64 / 4.0;
                    }
                }
                if notes.is_empty() {
                    break;
                }
                let p = plan("c", &notes, bpm);
                go(&mut e, vec![track("t1", p.clone())]);
                sane(&e, &what);
                let f = |v: &[Row]| v.iter().map(|r| format!("{} {:.4} {:.4} {:.4} {}", r.0, r.1.as_f64(), r.2.as_f64(), r.3.as_f64(), r.4)).collect::<Vec<_>>().join("\n  ");
                if kind < 2 {
                    // 抜くために分けて、抜けなかった所は、つないで比べる
                    let joined = |v: Vec<Row>| v.into_iter().fold(Vec::<Row>::new(), |mut v, r| {
                        match v.last_mut() {
                            Some(l) if l.0 == r.0 && l.1 + l.3 == r.1 && (r.4 || l.2 + l.3 == r.2) => l.3 = l.3 + r.3,
                            _ => v.push(r),
                        }
                        v
                    });
                    let (now, want) = (joined(film_rows(&e, &id)), joined(expected(&e, &id, &p)));
                    let sp = |s: &Sequence| Clock::of(&s.tracks, "m1").spans.iter().map(|s| format!("{:?}..{:?} {:+}", s.lo.map(|x| x.as_f64()), s.hi.map(|x| x.as_f64()), s.by.as_f64())).collect::<Vec<_>>();
                    assert!(now == want, "{what}: 作り直したものと同じ\n前\n  {}\n今\n  {}\n正\n  {}\n音 {:?}", f(&rows(&before.tracks[0].clips)), f(&now), f(&want), sp(&before));
                }
                let once = clips(e.project.sequence(&id).unwrap());
                go(&mut e, vec![track("t1", p)]);
                let twice = clips(e.project.sequence(&id).unwrap());
                assert!(twice == once, "{what}: 2 度目\n前\n  {}\n1 度目\n  {}\n2 度目\n  {}", f(&rows(&before.tracks[0].clips)), f(&rows(&once[0])), f(&rows(&twice[0])));
            }
        }
    }

    /// 乱数で: トラックがいくつもあり、クリップをほかのトラックへ移す・ロックする・消す・曲の音を分けて動かす・グループを複製する・
    /// フレームレートを変えるのも混ぜる。ロックしたトラックは変わらず、曲が同じなら、前からあるものは変わらない
    #[test]
    fn random_moves_between_tracks_stay_sane() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) % n
        };
        for round in 0..std::env::var("LTV_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(300) {
            let mut e = long_project();
            let mut notes: Vec<Vec<Note>> = (0..2 + rnd(2)).map(|_| (0..2 + rnd(6) as i64).map(|i| (i + 1, rnd(24) as f64 / 2.0, 0.25 + rnd(6) as f64 / 4.0, rnd(4) as i64)).collect()).collect();
            let (mut bpm, mut quiet) = (60.0 + rnd(140) as f64, 99);
            let make = |notes: &[Vec<Note>], bpm: f64, quiet: usize| -> Vec<Track> {
                notes.iter().enumerate().map(|(i, n)| Track { muted: i == quiet, ..track(&format!("t{i}"), plan(&format!("c{i}"), n, bpm)) }).collect()
            };
            let id = go(&mut e, make(&notes, bpm, quiet));
            for step in 0..4 {
                for _ in 0..1 + rnd(5) {
                    let s = e.project.sequence(&id).unwrap().clone();
                    if s.tracks.is_empty() {
                        break;
                    }
                    let t = &s.tracks[rnd(s.tracks.len() as u64) as usize];
                    let to = s.tracks[rnd(s.tracks.len() as u64) as usize].id.clone();
                    let c = t.clips.get(rnd(t.clips.len().max(1) as u64) as usize).cloned();
                    let timeline_id = id.clone();
                    // 断られるものは、そのまま
                    _ = match (rnd(12), c) {
                        (0 | 1, Some(c)) => e.apply(Command::MoveClip { timeline_id, clip_id: c.id, start: (c.start + Rational::new(rnd(60) as i64 - 30, FPS)).max(ZERO), track_id: Some(to) }),
                        (2, Some(c)) => e.apply(Command::MoveClip { timeline_id, clip_id: c.id, start: c.start, track_id: Some(to) }),
                        (3, Some(c)) => e.apply(Command::DeleteClip { timeline_id, clip_id: c.id }),
                        (4, Some(c)) => e.apply(Command::SplitClip { timeline_id, at: c.start + c.duration * Rational::new(1 + rnd(3) as i64, 4), clip_id: c.id }),
                        (5, Some(c)) => e.apply(Command::InsertFreezeFrame { timeline_id, at: c.start + c.duration * Rational::new(rnd(4) as i64, 4), clip_id: c.id, duration: Rational::new(1 + rnd(50) as i64, FPS), placement: if rnd(2) == 0 { crate::command::FreezePlacement::Insert } else { crate::command::FreezePlacement::Above } }),
                        (6, Some(c)) => e.apply(Command::RippleDelete { timeline_id, clip_ids: vec![c.id] }),
                        (7, _) => e.apply(Command::SetTrackLock { timeline_id, track_id: to, locked: !t.locked }),
                        (8, _) if rnd(4) == 0 => e.apply(Command::RemoveTrack { timeline_id, track_id: to }),
                        (9, _) if rnd(4) == 0 => e.apply(Command::AddTrack { timeline_id, kind: TrackKind::Video, name: "手".into() }),
                        (10, _) if rnd(4) == 0 => {
                            let settings = SequenceSettings { frame_rate: Rational::integer(24 + rnd(40) as i64), ..s.settings.clone() };
                            e.apply(Command::SetTimelineSettings { timeline_id, settings, adjust: None })
                        }
                        (11, _) if rnd(6) == 0 => e.apply(Command::DuplicateTimeline { timeline_id, name: "写し".into() }),
                        _ => Ok(Default::default()),
                    };
                }
                let what = format!("{round}-{step}");
                sane(&e, &what);
                let sync = |e: &mut Editor, v: &[Track]| {
                    let groups: Vec<String> = e.project.song_films("m1").map(|s| s.id.clone()).collect();
                    for g in groups {
                        e.apply(Command::SetSongFilm { media_id: "m1".into(), timeline_id: Some(g), name: "x".into(), settings: None, files: Default::default(), tracks: v.to_vec() }).unwrap();
                    }
                };
                let all = |e: &Editor| e.project.sequences.iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips).cloned().collect::<Vec<Clip>>();
                let locked = |e: &Editor| e.project.sequences.iter().flat_map(|s| &s.tracks).filter(|t| t.locked).cloned().collect::<Vec<Track>>();
                let (before, fixed) = (all(&e), locked(&e));
                // ロックしている間に曲が変わった分は、外したあとに合わせる
                let song: HashMap<String, Made> = make(&notes, bpm, quiet).iter().flat_map(|t| t.clips.iter().map(|c| (name(c).unwrap(), Made::of(owner(t).unwrap(), c))).collect::<Vec<_>>()).collect();
                let late = e.project.song_films("m1").any(|s| serde_json::from_value::<Group>(s.extra[GROUP].clone()).unwrap().made.iter().any(|(k, m)| song.get(k) != Some(m)));
                sync(&mut e, &make(&notes, bpm, quiet));
                sane(&e, &what);
                assert_eq!(locked(&e), fixed, "{what}: ロックしたトラック");
                let now = all(&e);
                let lost: Vec<_> = before.iter().filter(|c| !now.contains(c)).map(|c| rows(std::slice::from_ref(c))).collect();
                assert!(late || lost.is_empty(), "{what}: 曲が同じなら、そのまま {lost:?}");
                match rnd(5) {
                    0 => bpm = 60.0 + rnd(140) as f64,
                    1 => quiet = rnd(4) as usize,
                    2 => {
                        // 曲で、音符を別のトラックへ移す
                        let (a, b) = (rnd(notes.len() as u64) as usize, rnd(notes.len() as u64) as usize);
                        if a != b && notes[a].len() > 1 {
                            let n = notes[a].pop().unwrap();
                            notes[b].push((200 + step as i64 * 10 + round % 10, n.1, n.2, n.3));
                        }
                    }
                    3 => notes.iter_mut().flatten().for_each(|n| n.1 += 1.0),
                    _ => {
                        let i = rnd(notes.len() as u64) as usize;
                        notes[i].push((100 + step as i64, rnd(24) as f64 / 2.0, 0.5, rnd(4) as i64));
                    }
                }
                let v = make(&notes, bpm, quiet);
                sync(&mut e, &v);
                sane(&e, &what);
                assert_eq!(locked(&e), fixed, "{what}: ロックしたトラック");
                let once = e.project.sequences.clone();
                sync(&mut e, &v);
                assert!(e.project.sequences == once, "{what}: 2 度目");
                // 保存して開いても、同じに続く
                let p: Project = serde_json::from_str(&serde_json::to_string(&e.project).unwrap()).unwrap();
                assert!(p.sequences == once, "{what}: 保存");
            }
        }
    }

    /// 音符がとても多くても、待たせない
    #[test]
    fn a_long_song_is_quick() {
        let mut e = long_project();
        let n: Vec<Note> = (0..15_000).map(|i| (i + 1, i as f64 / 8.0, 0.0625, i % 4)).collect();
        e.project.media.iter_mut().for_each(|m| m.info.as_mut().unwrap().duration = Rational::integer(1200));
        let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        let t = std::time::Instant::now();
        go(&mut e, vec![track("t1", plan("c", &n, 121.0))]);
        assert!(film_rows(&e, &id).len() > 29_990);
        assert!(t.elapsed().as_secs_f64() < 20.0, "{:?}", t.elapsed());
        eprintln!("3 万のクリップを合わせる: {:?}", t.elapsed());
    }
}

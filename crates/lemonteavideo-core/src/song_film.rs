//! 作曲プロジェクト（音声編集の `.ltvsong`）のスライサーの映像を、グループとして持つ所。
//!
//! 並び（トラックとクリップ）は、曲の側（`lemonteavideo_song::film`）で作って渡す。曲を直して合わせ直すときは、前に曲から作ったときの置き方
//! （`Made`）と、新しい置き方を、音符ごとに比べる:
//! - 置き方の変わっていない音符は、動画編集で直したもの（分割・トリム・移動・速さ・消したことも）を、そのまま残す
//! - 変わった音符は、曲の音とそろう所へ動かす。手でずらした分・縮めた分・伸ばした分と、エフェクト・色・位置は残す。接していた境目は、接したまま
//! - 曲の時刻と、グループの中の時刻の対応は、置いてある曲の音のクリップから読む（`Clock`）。間を詰めた・足したグループでも、音とそろう
//! - 重なった所は、あとから始まる音符の方を出す（曲の映し方と同じ）。手で置いたものは動かさない
//! - 前からある音符に新しくできた部分（次の音までの、止まった絵など）は、その音符の続き: 見た目・トラックを写して、空いている所にだけ置く

use crate::command::{CommandError, LayoutAdjust, same_aspect, same_aspect_ratio, set_range};
use crate::effects::{EffectKind, VideoEffect};
use crate::project::{Clip, ClipSource, Project, Sequence, SequenceKind, SequenceSettings, Track, TrackKind, Transform};
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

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
/// ほんの少しの間
const TINY: Rational = Rational::new_const(1, 1_000_000);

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
    made: Book,
    /// `made` のうち、手で消したもの
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    gone: BTreeSet<String>,
    /// 抜いた所にある・ほかのものに隠れているので、まだ置いていない音符（同じ形。出せるようになったら置く）
    #[serde(skip_serializing_if = "Book::is_empty")]
    hidden: Book,
    /// 曲の側の見た目（`Transform`）を作る広さと、それに掛ける倍率。グループの解像度を変えたときだけ（`resized_group`）
    #[serde(skip_serializing_if = "Option::is_none")]
    size: Option<(u32, u32, f64)>,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

/// 音符（`NOTE` の値の文字）→ その置き方
type Notes = BTreeMap<String, Made>;

/// `Notes` を、保存する形にしたもの: 曲のトラックごとに、音符 → 「始まり 素材の中の始まり 長さ 速さ 静止 (f)・逆再生 (r)・どちらでもない (-) 素材」。
/// 音符は何万にもなるので、短い文字にする
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(from = "BTreeMap<String, BTreeMap<String, String>>", into = "BTreeMap<String, BTreeMap<String, String>>")]
struct Book(Notes);

impl From<BTreeMap<String, BTreeMap<String, String>>> for Book {
    fn from(v: BTreeMap<String, BTreeMap<String, String>>) -> Book {
        // 読めないものは、曲から作ったものではないとみなす（手で置いたものと同じく、触らない）
        Book(v.into_iter().flat_map(|(track, list)| list.into_iter().filter_map(move |(k, v)| Some((k, Made::read(&track, &v)?)))).collect())
    }
}

impl From<Book> for BTreeMap<String, BTreeMap<String, String>> {
    fn from(b: Book) -> Self {
        let mut v: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (k, m) in b.0 {
            let text = m.text();
            v.entry(m.track).or_default().insert(k, text);
        }
        v
    }
}

impl Book {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 曲から作ったときの、クリップの置き方（時刻は、曲の時刻）
#[derive(Clone, Debug, PartialEq)]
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

impl Made {
    fn of(track: &str, c: &Clip) -> Made {
        Made { track: track.into(), at: c.start, from: c.source_in, long: c.duration, speed: c.speed, freeze: c.freeze, reverse: c.reverse, media: media(c).unwrap_or_default().into() }
    }

    fn text(&self) -> String {
        format!("{} {} {} {} {} {}", self.at, self.from, self.long, self.speed, if self.freeze { "f" } else if self.reverse { "r" } else { "-" }, self.media)
    }

    fn read(track: &str, s: &str) -> Option<Made> {
        let v: Vec<&str> = s.splitn(6, ' ').collect();
        let n = |i: usize| v.get(i)?.parse::<Rational>().ok();
        let (long, speed) = (n(2)?, n(3)?);
        (long > ZERO && speed > ZERO).then_some(Made { track: track.into(), at: n(0)?, from: n(1)?, long, speed, freeze: *v.get(4)? == "f", reverse: *v.get(4)? == "r", media: v.get(5)?.to_string() })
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

/// 同じ音符の部分どうし（動く所・止まった絵）で同じ名前: `name` から、終わりの 1 つ（何番目の部分か）を除いたもの
fn stem(name: &str) -> &str {
    &name[..name.rfind(',').unwrap_or(0)]
}

fn base(c: &Clip) -> Option<String> {
    name(c).map(|k| stem(&k).to_string())
}

/// 音符の何番目の部分か
fn part(c: &Clip) -> u64 {
    c.extra.get(NOTE).and_then(Value::as_array).and_then(|v| v.last()?.as_u64()).unwrap_or(0)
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

/// 頭を `to` にする（縮める・伸ばす）。伸ばすのは、素材の頭まで
fn cut_head(c: &mut Clip, to: Rational) {
    let still = c.freeze || c.reverse;
    let to = if still { to } else { to.max(c.start - c.source_in / c.speed) };
    let from = if still { c.source_in } else { c.source_in + (to - c.start) * c.speed };
    let long = c.end() - to;
    set_range(c, to, from, long);
}

/// 終わりを `to` にする（縮める・伸ばす）。逆再生を伸ばすのは、素材の頭まで
fn cut_end(c: &mut Clip, to: Rational) {
    let back = c.reverse && !c.freeze;
    let to = if back { to.min(c.end() + c.source_in / c.speed) } else { to };
    let from = if back { c.source_in + (c.end() - to) * c.speed } else { c.source_in };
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
    /// うしろに別の所が続くなら、音の切れ目（`hi` は、抜いたあとの空きの分だけ、先になることがある）
    cut: Option<Rational>,
}

/// 曲の時刻と、グループの中の時刻の対応。グループに置いてある、曲の音のクリップから読む（なければ、同じ時刻）
struct Clock {
    /// 曲の時刻の順。間が空いていれば、そこは、グループから抜いてある
    spans: Vec<Span>,
    /// グループの中の時刻の順: (始まり, `spans` の番号)
    order: Vec<(Rational, usize)>,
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
        // グループの中の始まり・終わり・ずれ
        let mut clips: Vec<[Rational; 3]> = list().find(|t| owner(t) == Some(AUDIO)).or_else(|| list().next()).into_iter().flat_map(|t| &t.clips).filter(song).map(|c| [c.start, c.end(), c.start - c.source_in]).collect();
        clips.sort();
        // 続いているもの・間の音だけを消したものは、1 つに
        let mut runs: Vec<[Rational; 3]> = Vec::new();
        for c in clips {
            match runs.last_mut().filter(|p| p[2] == c[2]) {
                Some(p) => p[1] = p[1].max(c[1]),
                None => runs.push(c),
            }
        }
        // 同じ所が 2 度鳴るなら、長く続いている方（サビを写して頭にも置いた、など）
        let mut long: Vec<usize> = (0..runs.len()).collect();
        long.sort_by_key(|i| runs[*i][0] - runs[*i][1]);
        let mut list: Vec<(Rational, Rational, Rational)> = Vec::new();
        for [start, end, by] in long.into_iter().map(|i| runs[i]) {
            let mut left = vec![(start - by, end - by)];
            for (lo, hi, _) in &list {
                left = left.into_iter().flat_map(|(a, b)| [(a, b.min(*lo)), (a.max(*hi), b)]).filter(|(a, b)| a < b).collect();
            }
            list.extend(left.into_iter().map(|(a, b)| (a, b, by)));
        }
        list.sort();
        let mut spans: Vec<Span> = Vec::new();
        for (i, (lo, hi, by)) in list.iter().copied().enumerate() {
            // グループの中で、すぐ前とうしろにある曲の音まで、空いている分は、音が続いているとみなす
            let next = runs.iter().map(|r| r[0]).filter(|s| *s >= hi + by).min();
            let end = next.map(|n| n - by);
            let after = list.get(i + 1).map(|x| x.0);
            let first = i == 0;
            spans.push(Span {
                lo: Some(if first { runs.iter().map(|r| r[1]).filter(|e| *e <= lo + by).max().unwrap_or(ZERO) - by } else { lo }),
                hi: match (end, after) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                },
                by,
                cut: (next.is_some() || after.is_some()).then_some(hi),
            });
        }
        let sound = !spans.is_empty();
        if !sound {
            spans.push(Span { lo: None, hi: None, by: ZERO, cut: None });
        }
        let mut order: Vec<(Rational, usize)> = spans.iter().enumerate().map(|(i, s)| (s.lo.map_or(ZERO, |lo| lo + s.by), i)).collect();
        order.sort();
        Clock { spans, order, sound }
    }

    /// 曲の時刻の `a` から `b` までにかかる所。`off` だけずらしてある映像では、切れ目も `off` だけ前になる
    fn over(&self, a: Rational, b: Rational, off: Rational) -> impl Iterator<Item = &Span> {
        let first = self.spans.partition_point(|s| s.hi.is_some_and(|hi| hi - off <= a));
        self.spans[first..].iter().take_while(move |s| s.lo.is_none_or(|lo| lo - off < b))
    }

    /// グループの中の時刻 `g` に鳴っている所（なければ、その手前の）
    fn under(&self, g: Rational) -> Span {
        self.spans[self.order[self.order.partition_point(|x| x.0 <= g).max(1) - 1].1]
    }

    /// グループの中の時刻 `g` で終わるものの、曲の時刻
    fn back(&self, g: Rational, off: Rational) -> Rational {
        let s = &self.spans[self.order[self.order.partition_point(|x| x.0 < g).max(1) - 1].1];
        s.hi.map_or(g - s.by, |hi| hi.min(g - s.by)) - off
    }

    /// 曲の時刻の `a` から `b` までのものが、グループの中で始まる時刻。全部が、抜いた所にあれば None
    fn first(&self, a: Rational, b: Rational, off: Rational) -> Option<Rational> {
        self.over(a, b, off).next().map(|s| s.lo.map_or(a, |lo| a.max(lo - off)) + s.by + off)
    }

    /// 同じく、終わる時刻
    fn last(&self, a: Rational, b: Rational, off: Rational) -> Option<Rational> {
        self.over(a, b, off).last().map(|s| s.hi.map_or(b, |hi| b.min(hi - off)) + s.by + off)
    }

    /// 曲の時刻の `a` から `b` までのもの（`off` だけずらした映像）が、少しでも、グループにあるはずか
    fn heard(&self, a: Rational, b: Rational, off: Rational) -> bool {
        self.over(a, b, off).any(|s| s.cut.is_none_or(|c| a < c - off))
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
        let all = || self.over(a, b, ZERO);
        let found = all().find(|s| inside(s) && starts(s)).or_else(|| all().find(inside)).or_else(|| all().find(|s| at(s) == a && starts(s) || c.end() - s.by == b && ends(s)));
        if let Some(s) = found {
            return Some(Seat { rel: at(s) - a, span: *s, off: ZERO });
        }
        // 手でずらしたもの: 今ある所で鳴っている音からのずれ
        let t = if c.duration == was.long { a } else { inner.filter(|t| *t < b && a < *t + c.duration)? };
        let span = self.under(c.start);
        Some(Seat { rel: t - a, span, off: c.start - t - span.by })
    }

    /// `seat` で分からないとき（分けた、止まった絵など）の、置き方の見当。`near` は、まわりの音符の、手でずらした分
    fn guess(&self, c: &Clip, was: &Made, near: Rational) -> Seat {
        let (a, span) = (was.at, self.under(c.start));
        let t = c.start - span.by - near;
        // 音符にかかっていれば端だけを動かしたもの、外にあれば全体を動かしたもの
        if t < was.end() && a < t + c.duration { Seat { rel: t - a, span, off: near } } else { Seat { rel: ZERO, span, off: c.start - span.by - a } }
    }

    /// 曲の時刻で置いたクリップを、グループの中の時刻に直す（`off` は、曲の音からずらす分）。詰めた・足した所をまたぐものは、そこで分け、
    /// 抜いてある所の分はなくなる
    fn put(&self, c: &Clip, off: Rational, id: &mut dyn FnMut() -> String) -> Vec<Clip> {
        let (a, b) = (c.start, c.end());
        let mut v: Vec<Clip> = Vec::new();
        for s in self.over(a, b, off) {
            let mut x = c.clone();
            if let Some(hi) = s.hi.map(|hi| hi - off).filter(|hi| *hi < b) {
                cut_end(&mut x, hi);
            }
            if let Some(lo) = s.lo.map(|lo| lo - off).filter(|lo| *lo > a) {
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

/// クリップ `c` を、音符 `new` の全体に置き直す（時刻は、曲の時刻。エフェクトなどは、そのまま）
fn whole(mut c: Clip, new: &Made, made: &Clip) -> Clip {
    c.shift_keyframes(new.from - c.source_in);
    c.source.clone_from(&made.source);
    (c.speed, c.freeze, c.reverse) = (new.speed, new.freeze, new.reverse);
    (c.start, c.source_in, c.duration) = (new.at, new.from, new.long);
    c
}

/// 接しているうしろのもの
enum Next {
    /// ない
    Gap,
    /// 手で置いたもの
    Hand,
    /// 同じ音符の続き（手で分けたもの）。新しい始まり（グループの中の時刻）。映らなくなったら None
    Same(Option<Rational>),
    /// 別の音符・部分のもの。新しい始まり（グループの中の時刻）。なくなったら None
    Other(Option<Rational>),
}

/// クリップの終わりの決め方
#[derive(PartialEq)]
enum Tail {
    /// 音符の終わりより、これだけ先（0 なら、ちょうど）
    Over(Rational),
    /// 音の切れ目まで（曲の時刻）
    Cut(Rational),
    /// 手で縮めてある。長さがそのままなら、ここまで（曲の時刻）
    Short(Rational),
}

/// 曲から作ったクリップ 1 つの、行き先（時刻は、曲の時刻）
struct Move {
    /// 今あるトラック
    track: usize,
    clip: Clip,
    seat: Seat,
    start: Rational,
    /// 頭を、手で縮めた分（伸ばしたなら負）
    head: Rational,
    tail: Tail,
}

impl Move {
    /// `was` から作ったクリップ `c` を、`new` に合わせる
    fn of(track: usize, c: Clip, was: &Made, new: &Made, clock: &Clock, near: Rational) -> Move {
        let seat = clock.seat(&c, was).unwrap_or_else(|| clock.guess(&c, was, near));
        let (span, off) = (seat.span, seat.off);
        // 今の終わり（曲の時刻で）
        let end = c.end() - span.by - off;
        // 間を詰めた・足した所で分かれた端は、手で縮めたものではない: 新しい音符の、そこにある分まで。その向こうにも音符がかかっていたのなら、
        // 向こうの分は別のクリップ（なければ、手で消したもの）。抜いた所に隠れていただけなら、音符の端まで（`put` が分ける）
        let split = |x: Option<Rational>, t: Rational| x.map(|x| x - off).filter(|x| *x == t);
        let (start, head) = match split(span.lo, was.at + seat.rel).filter(|_| seat.rel > ZERO) {
            Some(lo) if clock.over(was.at, lo, off).any(|x| *x != span && x.cut.is_none_or(|c| was.at < c - off)) => (lo.max(new.at), ZERO),
            Some(_) => (new.at, ZERO),
            None => (new.at + seat.rel, seat.rel),
        };
        let tail = if end >= was.end() {
            Tail::Over(end - was.end())
        } else if let Some(hi) = split(span.cut, end) {
            if clock.over(hi, was.end(), off).any(|x| *x != span) { Tail::Cut(hi.min(new.end())) } else { Tail::Over(ZERO) }
        } else {
            Tail::Short(new.at + seat.rel + c.duration)
        };
        Move { track, clip: c, seat, start, head, tail }
    }

    /// 終わり（曲の時刻）
    fn end(&self, new: &Made, clock: &Clock, next: &Next) -> Rational {
        // 接していたもの: `Some(None)` は、なくなった・前へ移った
        let after = |g: Rational| Some(clock.back(g, self.seat.off)).filter(|t| *t > self.start);
        let next = match next {
            Next::Gap | Next::Same(None) => None,
            Next::Hand => Some(after(self.clip.end())),
            Next::Same(Some(g)) if !matches!(self.tail, Tail::Cut(_)) => return clock.back(*g, self.seat.off),
            Next::Same(g) | Next::Other(g) => Some(g.and_then(after)),
        };
        match (&self.tail, next) {
            (Tail::Cut(t), _) => *t,
            // 伸ばして、別のものに接していたら、接したまま
            (Tail::Over(d), Some(Some(t))) if *d > ZERO => t,
            (Tail::Over(d), _) => new.end() + *d,
            // 縮めて接していたら（境目を動かしたもの）、接したまま。相手がなくなったら、音符の終わりまで
            (Tail::Short(_), Some(t)) => t.unwrap_or(new.end()).min(new.end()),
            (Tail::Short(t), None) => (*t).min(new.end()),
        }
    }

    /// 音符は変わっていないもの: 接していたうしろのものが動いた・なくなったときだけ、終わりを `end`（曲の時刻）に合わせる
    fn reach(self, end: Rational, next: &Next) -> Clip {
        let moved = match (&self.tail, next) {
            (Tail::Over(d), Next::Other(Some(g))) => *d > ZERO && *g != self.clip.end(),
            (Tail::Short(_), Next::Other(g)) => *g != Some(self.clip.end()),
            _ => false,
        };
        let to = end + self.seat.span.by + self.seat.off;
        let mut c = self.clip;
        if moved && to > c.start {
            cut_end(&mut c, to);
        }
        c
    }

    /// 終わりを `end` にして、グループの中へ。抜いてある所に入って見えなくなったら空（手を加えたものは、なくさないように、前と同じずれのまま）
    fn go(self, was: &Made, new: &Made, made: &Clip, clock: &Clock, mut end: Rational, id: &mut dyn FnMut() -> String) -> Vec<Clip> {
        let Move { clip: mut c, seat, mut start, .. } = self;
        let before = c.end() - seat.span.by - seat.off;
        let (into, plain) = (new.from - was.from, new.at + seat.rel);
        let from = if c.freeze {
            c.source_in + into
        } else if c.reverse {
            c.source_in + into + (new.end() - end - (was.end() - before)) * c.speed
        } else {
            c.source_in + into + (start - plain) * c.speed
        };
        // 素材の頭より前は、映せない
        if from < ZERO && c.reverse && !c.freeze {
            end = end + from / c.speed;
        } else if from < ZERO && !c.freeze {
            start = start - from / c.speed;
        }
        let from = from.max(ZERO);
        if start >= end {
            return Vec::new();
        }
        // キーフレームは、映っているものの同じ所に残す
        c.shift_keyframes(from - c.source_in - if c.freeze { ZERO } else { (start - plain) * c.speed });
        (c.start, c.source_in, c.duration) = (start, from, end - start);
        let mut v = clock.put(&c, seat.off, id);
        if v.is_empty() && touched(&c, made) {
            c.start = c.start + seat.span.by + seat.off;
            if c.start < ZERO && c.end() > ZERO {
                cut_head(&mut c, ZERO);
            }
            v.extend(Some(c).filter(|c| c.end() > ZERO));
        }
        v
    }
}

/// 前のものに接しているクリップの、すき間のふさぎ方（`heal`）
struct Touch {
    /// 縮めてある頭の、もとの始まり（グループの中の時刻）。伸ばしてあるものは None（前のものまで、いくらでも伸ばす）
    low: Option<Rational>,
    /// 曲では、前の音符から、すき間なく続いているか
    flow: bool,
    /// 接していた音符（`flow` でないとき）
    note: Option<String>,
}

/// 接していた所に、すき間ができていたら（隣で覆ってあった、手で消した音符が間に来た・相手がなくなった）、つなぐ
#[derive(Default)]
struct Seams {
    /// 前のものに接していたもの（クリップの ID）
    heads: HashMap<String, Touch>,
    /// うしろのものに接していて、曲でも続いているもの（クリップの ID）
    tails: HashSet<String>,
    /// 前が空いていたもの（クリップの ID）。空いたままにする
    loose: HashSet<String>,
    /// トラックごとの、手で消して黒いままにしてある音符の、新しい所。黒いままにする
    bare: Vec<Vec<(Rational, Rational)>>,
}

impl Seams {
    /// `track` 番目のトラックのクリップをつなぐ: 縮めてあった頭を戻し、足りなければ、前の音符を伸ばす
    fn heal(&self, track: usize, clips: &mut [Clip], made: &Notes) {
        for i in 0..clips.len() {
            let (a, b) = clips.split_at_mut(i);
            let (mut p, c) = (a.last_mut(), &mut b[0]);
            let end = p.as_ref().map(|p| p.end());
            if end.is_some_and(|e| e >= c.start) || self.loose.contains(&c.id) {
                continue;
            }
            let t = self.heads.get(&c.id);
            let dark = self.bare[track].iter().any(|r| r.0 < c.start && end.is_none_or(|e| e < r.1));
            let low = t.and_then(|t| match t.low {
                Some(low) => Some(low.max(end.unwrap_or(ZERO))),
                None => end.filter(|_| !dark),
            });
            if let Some(to) = low.filter(|to| *to < c.start) {
                cut_head(c, to);
            }
            let near = |p: &Clip| name(p).is_some_and(|k| made.contains_key(&k)) && (self.tails.contains(&p.id) || t.is_some_and(|t| t.flow || base(p) == t.note));
            if let Some(p) = p.as_mut().filter(|p| !dark && p.end() < c.start && near(p)) {
                cut_end(p, c.start);
            }
        }
    }
}

/// トラックに置く、曲のクリップと、音符（の部分）の曲の時刻
struct Film {
    at: Rational,
    clip: Clip,
}

/// 手で置いたもの `hand` と、曲のもの `film` を、重ならないように並べる。曲のものどうしは、あとから始まる方を出す（音符の続きの部分は、
/// あとの音符の上には出さない。手で順を入れ替えてあって、先の方に残りがあれば、そのあとに続ける）。`hand` は動かさず、その向こうに残りが
/// あれば、続きを出す
fn settle(mut hand: Vec<Clip>, film: Vec<Film>, id: &mut dyn FnMut() -> String) -> Vec<Clip> {
    hand.sort_by_key(|c| c.start);
    let mut wait: BTreeMap<(Rational, Rational, usize), Clip> = film.into_iter().enumerate().map(|(i, f)| ((f.clip.start, f.at, i), f.clip)).collect();
    let mut row: Vec<(Rational, usize, Clip)> = Vec::new();
    while let Some(((start, at, i), mut c)) = wait.pop_first() {
        if let Some((was, k, p)) = row.last_mut().filter(|p| p.2.end() > start) {
            let (end, to) = (c.end(), p.end());
            // 曲では、`p` の方があとの音符か
            let later = *was > at;
            if p.start == start || later && part(&c) > 0 {
                // 先のもののあとに残りがあれば、そこから
                if to < end {
                    cut_head(&mut c, to);
                    wait.insert((to, at, i), c);
                }
                continue;
            }
            if later && end < to {
                let mut rest = p.clone();
                cut_head(&mut rest, end);
                (rest.id, rest.link, rest.transition_in, rest.audio_transition_in) = (id(), None, None, None);
                (p.transition_out, p.audio_transition_out) = (None, None);
                wait.insert((end, *was, *k), rest);
            }
            cut_end(p, start);
        }
        row.push((at, i, c));
    }
    let mut out = Vec::with_capacity(row.len() + hand.len());
    for mut c in row.into_iter().map(|f| f.2) {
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
/// 名前の同じものが先。名前の変わったもの（曲でクリップを分けた・つないだ・くり返しを広げた）は、トラックごとの残りどうしの並びが同じなら、
/// その順に（1 つ 2 つだけで、時刻も音符の番号も違うなら、消して別のものを足したとみなす）。違えば、同じ時刻に同じ中身のあるもの
fn pair<'a>(old: &'a Notes, new: &[(String, Made, &Clip)]) -> Vec<Option<&'a str>> {
    let mut out: Vec<Option<&str>> = new.iter().map(|(k, ..)| old.get_key_value(k).map(|x| x.0.as_str())).collect();
    // 同じ音符がどちらにもあるものは、部分が増えた・減っただけ
    let (was, now): (HashSet<&str>, HashSet<&str>) = (old.keys().map(|k| stem(k)).collect(), new.iter().map(|x| stem(&x.0)).collect());
    let mut left: HashMap<&str, (Vec<(&str, &Made)>, Vec<usize>)> = HashMap::new();
    for (k, m) in old.iter().filter(|(k, _)| !now.contains(stem(k))) {
        left.entry(&m.track).or_default().0.push((k, m));
    }
    for i in (0..new.len()).filter(|i| !was.contains(stem(&new[*i].0))) {
        left.entry(&new[i].1.track).or_default().1.push(i);
    }
    for (mut a, mut b) in left.into_values().filter(|(a, b)| !a.is_empty() && !b.is_empty()) {
        // 素材の中の始まりは、コマに合わせた丸めの分だけ違うことがある。動画が見つからないもの（素材の ID が空）は、素材を見ない
        let like = |m: &Made, n: &Made| (m.from - n.from).as_f64().abs() < 0.05 && (m.speed, m.freeze, m.reverse) == (n.speed, n.freeze, n.reverse) && (m.media == n.media || n.media.is_empty());
        a.sort_by_key(|x| x.1.at);
        b.sort_by_key(|i| new[*i].1.at);
        // 音符の番号から後ろ
        let number = |k: &str| k.rmatch_indices(',').nth(2).map_or(String::new(), |x| k[x.0..].to_string());
        let sure = |a: &[(&str, &Made)], b: &[usize]| {
            let same = |f: &dyn Fn(&(&str, &Made), &(String, Made, &Clip)) -> bool| a.iter().zip(b).all(|(x, i)| f(x, &new[*i]));
            b.iter().filter(|i| part(new[**i].2) == 0).count() > 2 || same(&|x, n| x.1.at == n.1.at) || same(&|x, n| number(x.0) == number(&n.0))
        };
        if a.len() == b.len() && a.iter().zip(&b).all(|(x, i)| like(x.1, &new[*i].1)) && sure(&a, &b) {
            for ((k, _), i) in a.into_iter().zip(b) {
                out[i] = Some(k);
            }
            continue;
        }
        let at: HashMap<Rational, (&str, &Made)> = a.into_iter().map(|(k, m)| (m.at, (k, m))).collect();
        for i in b {
            out[i] = at.get(&new[i].1.at).filter(|x| like(x.1, &new[i].1)).map(|x| x.0);
        }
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

/// 切れ目（接している 2 つのクリップの間）にかかっているトランジション: うしろのクリップの ID → 前のクリップの ID と、音符
struct Joints(HashMap<String, (String, Option<String>)>);

impl Joints {
    fn of(tracks: &[Track]) -> Joints {
        let cut = |w: &[Clip]| w[0].end() == w[1].start && (w[1].transition_in.is_some() || w[1].audio_transition_in.is_some());
        Joints(tracks.iter().flat_map(|t| t.clips.windows(2)).filter(|w| cut(w)).map(|w| (w[1].id.clone(), (w[0].id.clone(), base(&w[0])))).collect())
    }

    /// 前のものが離れた・別の音符に替わったトランジションを外す（そのままだと、頭のフェードインに変わってしまう）。同じ音符の、別の部分に
    /// 替わっただけ（止まった絵ができた・なくなった）なら、残す
    fn keep(&self, tracks: &mut [Track]) {
        for t in tracks {
            for i in 0..t.clips.len() {
                let Some((id, note)) = self.0.get(&t.clips[i].id) else { continue };
                let still = i.checked_sub(1).map(|k| &t.clips[k]).is_some_and(|p| p.end() == t.clips[i].start && (p.id == *id || note.is_some() && base(p) == *note));
                if !still {
                    (t.clips[i].transition_in, t.clips[i].audio_transition_in) = (None, None);
                }
            }
        }
    }
}

/// 曲の映像のトラックの中身を、今の曲から作った `plan` に合わせる。曲のクリップは、どのトラックへ移してあっても、付いていかせる。
fn renew(tracks: &mut [Track], g: &mut Group, media_id: &str, plan: &[Track], id: &mut dyn FnMut() -> String) {
    let clock = Clock::of(tracks, media_id);
    let (made, gone, hidden) = (std::mem::take(&mut g.made.0), std::mem::take(&mut g.gone), std::mem::take(&mut g.hidden.0));
    // トラックごとの、何かが映っている所
    let busy: Vec<Vec<(Rational, Rational)>> = tracks.iter().map(|t| {
        let mut v: Vec<(Rational, Rational)> = Vec::new();
        for c in &t.clips {
            match v.last_mut().filter(|l| l.1 >= c.start) {
                Some(l) => l.1 = l.1.max(c.end()),
                None => v.push((c.start, c.end())),
            }
        }
        v
    }).collect();
    // 曲から作ったクリップを、音符ごとに取り出す。ロックしたトラックにあるものは、そのまま
    let mut fixed: HashSet<String> = HashSet::new();
    for t in tracks.iter().filter(|t| t.kind == TrackKind::Video && t.locked) {
        fixed.extend(t.clips.iter().filter_map(name).filter(|k| made.contains_key(k)));
    }
    let mut own: HashMap<String, Vec<(usize, Clip)>> = HashMap::new();
    // 手で置いたものの、始まりと終わり（トラックと時刻）
    let (mut begins, mut ends): (HashSet<(usize, Rational)>, HashSet<(usize, Rational)>) = Default::default();
    for (i, t) in tracks.iter_mut().enumerate().filter(|(_, t)| t.kind == TrackKind::Video && !t.locked) {
        for c in std::mem::take(&mut t.clips) {
            match name(&c).filter(|k| made.contains_key(k) && !fixed.contains(k)) {
                Some(k) => own.entry(k).or_default().push((i, c)),
                None => {
                    begins.insert((i, c.start));
                    ends.insert((i, c.end()));
                    t.clips.push(c);
                }
            }
        }
    }
    let home: HashMap<String, usize> = tracks.iter().enumerate().filter(|(_, t)| film(t) && !t.locked).filter_map(|(i, t)| Some((owner(t)?.to_string(), i))).collect();
    let list: Vec<(String, Made, &Clip)> = plan.iter().flat_map(|t| t.clips.iter().filter_map(|c| Some((name(c)?, Made::of(owner(t).unwrap_or_default(), c), c)))).collect();
    let mut olds = pair(&made, &list);
    // 曲のトラック → 音符の時刻と、手でずらした分（音符ごとに 1 つ）
    let mut near: HashMap<&str, Vec<(Rational, Rational)>> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    for ((_, new, c), old) in list.iter().zip(&olds) {
        let Some((old, clips)) = old.and_then(|o| Some((o, own.get(o)?))) else { continue };
        if seen.insert(base(c).unwrap_or_default())
            && let Some(s) = clips.iter().map(|x| &x.1).min_by_key(|c| c.start).and_then(|c| clock.seat(c, &made[old]))
        {
            near.entry(&new.track).or_default().push((new.at, s.off));
        }
    }
    near.values_mut().for_each(|v| v.sort());
    let off = |new: &Made| near.get(new.track.as_str()).map_or(ZERO, |v| drift(v, new.at, clock.sound));
    // 音符 → 前からあって、残っているクリップがあるか
    let mut alive: HashMap<String, bool> = HashMap::new();
    for ((_, new, c), slot) in list.iter().zip(&mut olds) {
        let Some(old) = *slot else { continue };
        let there = own.contains_key(old) || fixed.contains(old);
        let was = &made[old];
        if !there && !gone.contains(old) && !clock.heard(was.at, was.end(), off(new)) {
            // 音と一緒に抜いてある所にあった: 手で消したのではなく、まだ置いていないもの
            *slot = None;
            continue;
        }
        *alive.entry(base(c).unwrap_or_default()).or_default() |= there;
    }

    // 行き先。動画が見つからないものは、前のまま
    let mut goal: Vec<&Made> = list.iter().zip(&olds).map(|((_, new, _), old)| old.filter(|_| new.media.is_empty()).map_or(new, |o| &made[o])).collect();
    let mut moves: Vec<Vec<Move>> = Vec::with_capacity(list.len());
    for (new, old) in goal.iter().zip(&olds) {
        let mut mine = old.and_then(|o| own.remove(o)).unwrap_or_default();
        mine.sort_by_key(|c| c.1.start);
        moves.push(old.map_or_else(Vec::new, |o| mine.into_iter().map(|(i, c)| Move::of(i, c, &made[o], new, &clock, off(new))).collect()));
    }
    // うしろに、曲からなくなったものも（接していた境目と、同じ音符のほかの部分に写す見た目に使う）
    let mut rest: Vec<(String, Vec<(usize, Clip)>)> = own.into_iter().collect();
    rest.sort_by(|a, b| a.0.cmp(&b.0));
    for (k, v) in rest {
        let was = &made[&k];
        moves.push(v.into_iter().map(|(i, c)| Move::of(i, c, was, was, &clock, ZERO)).collect());
        goal.push(was);
    }
    let edges = |f: fn(&Clip) -> Rational| -> HashMap<(usize, Rational), (usize, usize)> { moves.iter().enumerate().flat_map(|(n, v)| v.iter().enumerate().map(move |(k, m)| ((m.track, f(&m.clip)), (n, k)))).collect() };
    let (heads, tails) = (edges(|c| c.start), edges(Clip::end));
    let mut seams = Seams { bare: tracks.iter().map(|_| Vec::new()).collect(), ..Default::default() };
    for (i, t) in tracks.iter().enumerate() {
        seams.loose.extend(t.clips.iter().filter(|c| !tails.contains_key(&(i, c.start)) && !ends.contains(&(i, c.start))).map(|c| c.id.clone()));
    }
    for (n, old) in olds.iter().enumerate().filter(|(n, o)| moves[*n].is_empty() && o.is_some_and(|o| !fixed.contains(o))) {
        let (Some(was), new) = (old.map(|o| &made[o]), goal[n]) else { continue };
        let range = |m: &Made| Some((clock.first(m.at, m.end(), off(new))?, clock.last(m.at, m.end(), off(new))?));
        if let (Some(i), Some((a, b)), Some(now)) = (home.get(&new.track), range(was), range(new))
            && busy[*i].get(busy[*i].partition_point(|x| x.1 < b)).is_none_or(|x| x.0 > a)
        {
            seams.bare[*i].push(now);
        }
    }
    let flows = |n: usize| n > 0 && n < list.len() && goal[n - 1].track == goal[n].track && goal[n - 1].end() == goal[n].at;
    let mut attach: Vec<(usize, usize, Rational)> = Vec::new();
    for (n, k, m) in moves.iter().enumerate().flat_map(|(n, v)| v.iter().enumerate().map(move |(k, m)| (n, k, m))) {
        let (new, off, edge) = (goal[n], m.seat.off, (m.track, m.clip.start));
        let natural = Tail::Over(ZERO);
        let before = tails.get(&edge).map(|x| (x.0, &moves[x.0][x.1]));
        seams.tails.extend(before.filter(|(i, _)| *i != n && flows(i + 1)).map(|(_, p)| p.clip.id.clone()));
        if before.is_none() && !ends.contains(&edge) {
            seams.loose.insert(m.clip.id.clone());
        }
        if n >= list.len() {
            continue;
        }
        let edited = before.is_some_and(|(_, p)| m.head != ZERO || p.tail != natural && !matches!(p.tail, Tail::Cut(_)));
        // 手で分けたものの続きも
        let flow = before.is_some_and(|(i, _)| if i == n { edited } else { flows(n) });
        if !edited && !flow && !(m.head > ZERO && ends.contains(&edge)) {
            continue;
        }
        // 頭の映る所
        let Some(s) = clock.over(m.start, new.end().max(m.start + TINY), off).next() else { continue };
        let low = s.lo.map_or(new.at, |lo| new.at.max(lo - off)) + s.by + off;
        let note = before.filter(|_| !flow).and_then(|(i, _)| base(list.get(i)?.2));
        if m.head >= ZERO || flow {
            seams.heads.insert(m.clip.id.clone(), Touch { low: Some(low).filter(|_| m.head >= ZERO), flow, note });
        }
        // 間の音符を消して、そこまで頭を伸ばしてあるものは、消した所のすぐ前の新しい終わりから
        if let Some((i, p)) = before.filter(|(i, p)| m.head < ZERO && p.tail == natural && goal[*i].track == new.track)
            && let Some(j) = (i + 1..n).find(|j| olds[*j].is_some() && moves[*j].is_empty())
            && let Some(g) = clock.last(goal[j - 1].at, goal[j - 1].end(), p.seat.off)
        {
            attach.push((n, k, g - off - clock.under(g).by));
        }
    }
    for (n, k, start) in attach {
        moves[n][k].start = start;
    }
    // 端が接しているものどうしは、始まりを先に決めておく: 音符と、その何番目 → グループの中の新しい始まり
    let starts: Vec<Vec<Option<Rational>>> = moves
        .iter()
        .enumerate()
        .map(|(n, v)| {
            let (new, was) = (goal[n], olds.get(n).copied().flatten().map(|o| &made[o]));
            v.iter().enumerate().map(|(k, m)| {
                let (was, end) = (was?, m.end(new, &clock, &Next::Gap));
                if was == new {
                    Some(m.clip.start)
                } else if was.runs_like(new) && m.start < end {
                    clock.first(m.start, end, m.seat.off)
                } else if k == 0 {
                    // 中身の進み方が変わった・音符が短くなって外に出た: いちばん前のものだけを、音符の全体に
                    clock.first(new.at, new.end(), m.seat.off)
                } else {
                    None
                }
            }).collect()
        })
        .collect();

    let mut rows: Vec<Vec<Film>> = tracks.iter().map(|_| Vec::new()).collect();
    // 空いている所にだけ置くもの（前に置けなかったもの・前からある音符の続き）
    let mut late: Vec<Vec<Film>> = tracks.iter().map(|_| Vec::new()).collect();
    // 置けたら、記録するもの
    let mut wait: Vec<(String, Made)> = Vec::new();
    // 動かす前のもの（動かした先で、ほかのものに全部隠れたときのため）
    let mut kept: Vec<(usize, Clip, usize)> = Vec::new();
    // 音符 → 置いたもののうち、いちばんうしろのもの（トラック・クリップ・ずれ）。なければ、なくなった部分
    let mut last: HashMap<String, (usize, Clip, Rational)> = moves[list.len()..].iter().flatten().filter_map(|m| Some((base(&m.clip)?, (m.track, m.clip.clone(), m.seat.off)))).collect();
    for (n, moves) in moves.into_iter().take(list.len()).enumerate() {
        let ((key, _, clip), new) = (&list[n], goal[n]);
        let Some(old) = olds[n] else { continue };
        let was = &made[old];
        if fixed.contains(old) {
            g.made.0.insert(old.to_string(), was.clone());
            continue;
        }
        let Some(first) = moves.first() else {
            // 消してあれば、消したまま
            g.gone.insert(key.clone());
            g.made.0.insert(key.clone(), new.clone());
            continue;
        };
        // 終わり（曲の時刻）と、接しているうしろのもの
        let mut tails: Vec<(Rational, Next)> = Vec::new();
        for m in moves.iter().rev() {
            let edge = (m.track, m.clip.end());
            let next = match heads.get(&edge) {
                Some((i, k)) if *i == n => Next::Same(starts[n][*k].filter(|_| tails.get(moves.len() - 1 - k).is_some_and(|t| moves[*k].start < t.0))),
                // 曲で、この音符より前へ移ったものは、もう、うしろのものではない
                Some((i, k)) => Next::Other(starts[*i][*k].filter(|_| !(goal[*i].at < new.at && olds[*i].is_some_and(|o| made[o].at > was.at)))),
                None if begins.contains(&edge) => Next::Hand,
                None => Next::Gap,
            };
            tails.push((m.end(new, &clock, &next), next));
        }
        let tails = tails.into_iter().rev();
        let mut shift = moves.last().map_or(ZERO, |m| m.seat.off);
        let tail = moves.last().is_some_and(|m| seams.tails.contains(&m.clip.id));
        let mut v: Vec<(usize, Clip)> = Vec::new();
        if was == new {
            v.extend(moves.into_iter().zip(tails).map(|(m, (end, next))| (m.track, m.reach(end, &next))));
        } else {
            let (track, c, seat) = (first.track, first.clip.clone(), first.seat);
            kept.push((track, c.clone(), n));
            let same = was.runs_like(new);
            let mut lost = false;
            for (m, (end, _)) in moves.into_iter().zip(tails).filter(|_| same) {
                let track = m.track;
                lost |= m.start < end && clock.first(m.start, end, m.seat.off).is_none();
                v.extend(m.go(was, new, clip, &clock, end, id).into_iter().map(|c| (track, c)));
            }
            // 中身の進み方が変わった: いちばん前のものの、エフェクトなどを引き継ぐ。音符が短くなって全部が外に出たときも、1 つは残す
            if v.is_empty() && !lost {
                let speed = if same { c.speed } else { new.speed };
                shift = seat.off;
                v.extend(clock.put(&Clip { speed, ..whole(c, new, clip) }, seat.off, id).into_iter().map(|c| (track, c)));
            }
        }
        for (i, c) in &mut v {
            if !list[n].1.media.is_empty() {
                restyle(c, clip);
            }
            c.extra.insert(NOTE.into(), clip.extra[NOTE].clone());
            // 曲で、別のトラックへ移した音符
            if was.track != new.track && home.get(&was.track) == Some(i) {
                *i = home.get(&new.track).copied().unwrap_or(*i);
            }
        }
        if let Some((i, c)) = v.last() {
            // 分けたもののうしろがなくなったら、残ったものが、うしろに接する
            seams.tails.extend(Some(c.id.clone()).filter(|_| tail));
            last.insert(base(clip).unwrap_or_default(), (*i, c.clone(), shift));
        }
        for (i, clip) in v {
            rows[i].push(Film { at: new.at, clip });
        }
        wait.push((key.clone(), new.clone()));
    }
    // 新しいもの
    for (n, (key, new, clip)) in list.iter().enumerate().filter(|x| olds[x.0].is_none()) {
        if fixed.contains(key) || new.media.is_empty() {
            continue;
        }
        let note = base(clip).unwrap_or_default();
        if alive.get(&note) == Some(&false) {
            // 同じ音符の、ほかの部分が全部消してある: これも、消したことにする
            g.gone.insert(key.clone());
            g.made.0.insert(key.clone(), new.clone());
            continue;
        }
        let ([x, y, scale], flip) = look(clip);
        // うしろに接していた音符の続きは、これからは、続きの方が接する
        let tail = last.get(&note).is_some_and(|l| seams.tails.contains(&l.1.id)) && flows(n + 1);
        let (i, mut c, by, to) = if let Some((i, near, by)) = last.get(&note) {
            // 前からある音符の続き: 見た目・トラック・ずれは、その音符のもの。キーフレームは、終わりの値のまま
            let mut c = near.clone();
            c.shift_keyframes(new.from - c.source_in - if c.freeze { ZERO } else { c.duration * c.speed });
            c.source_in = new.from;
            c = whole(c, new, clip);
            c.trim_keyframes();
            (c.transition_in, c.transition_out, c.audio_transition_in, c.audio_transition_out, c.link) = (None, None, None, None, None);
            restyle(&mut c, clip);
            (*i, c, *by, &mut late)
        } else {
            let Some(i) = home.get(&new.track) else { continue };
            let mut c = (*clip).clone();
            c.extra.insert(LOOK.into(), json!([x, y, scale, flip]));
            // 曲では前からあったものは、あるものを切らない
            (*i, c, off(new), if hidden.get(key) == Some(new) || made.contains_key(key) { &mut late } else { &mut rows })
        };
        c.extra.insert(NOTE.into(), clip.extra[NOTE].clone());
        let mut v = clock.put(&c, by, id);
        if let Some(c) = v.first_mut() {
            c.id = id();
        }
        seams.tails.extend(v.last().filter(|_| tail).map(|c| c.id.clone()));
        to[i].extend(v.into_iter().map(|clip| Film { at: new.at, clip }));
        wait.push((key.clone(), new.clone()));
    }
    let arrange = |tracks: &mut [Track], rows: &mut [Vec<Film>], id: &mut dyn FnMut() -> String| -> HashSet<String> {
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
            let mut c = whole(c, new, clip);
            restyle(&mut c, clip);
            c.extra.insert(NOTE.into(), clip.extra[NOTE].clone());
            rows[i].extend(clock.put(&c, off(new), id).into_iter().map(|clip| Film { at: new.at, clip }));
        }
    }
    for (row, late) in rows.iter_mut().zip(late) {
        row.extend(late);
    }
    if rows.iter().any(|r| !r.is_empty()) {
        shown = arrange(tracks, &mut rows, id);
    }
    let (there, left): (Vec<_>, Vec<_>) = wait.into_iter().partition(|(k, _)| shown.contains(k));
    g.made.0.extend(there);
    g.hidden.0.extend(left);
    for (i, t) in tracks.iter_mut().enumerate().filter(|(_, t)| t.kind == TrackKind::Video && !t.locked) {
        seams.heal(i, &mut t.clips, &g.made.0);
    }
    // なくなった音符も、ロックしたトラックにあるうちは
    for k in fixed {
        if let Some(m) = made.get(&k) {
            g.made.0.entry(k).or_insert_with(|| m.clone());
        }
    }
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

/// 曲の音のトラック: 終わりまで置いてあるものを、曲の新しい長さ `long` に（分けてあれば最後のもの。うしろに別のクリップがあれば、その手前まで）
fn stretch(t: &mut Track, media_id: &str, long: Rational) {
    let was: Option<Rational> = t.extra.get(MADE).and_then(|v| serde_json::from_value(v.clone()).ok());
    if t.locked {
        return;
    }
    if let Some(was) = was.filter(|w| *w != long) {
        let next: Vec<Option<Rational>> = t.clips.iter().map(|c| t.clips.iter().map(|x| x.start).filter(|s| *s > c.start).min()).collect();
        for (c, next) in t.clips.iter_mut().zip(next) {
            if media(c) == Some(media_id) && c.speed == Rational::ONE && !c.reverse && !c.freeze && c.source_in + c.duration == was && c.source_in < long {
                let end = c.start + long - c.source_in;
                c.duration = next.map_or(end, |n| end.min(n)) - c.start;
            }
        }
    }
    t.extra.insert(MADE.into(), json!(long));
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
    let mut g: Group = s.extra.remove(GROUP).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    (g.media, g.files) = (media_id.into(), files.clone());
    let mut tracks = std::mem::take(&mut s.tracks);
    let joints = Joints::of(&tracks);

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

    // 置けなかったものなどを、まわりが決まってから、もう 1 度（変わらなくなるまで。2 度合わせても、同じになるように）
    let mut was: Vec<(Rational, Rational, Rational)> = Vec::new();
    for i in 0..8 {
        renew(&mut tracks, &mut g, media_id, plan, &mut || p.alloc_id("c"));
        if let Some(t) = tracks.iter_mut().find(|t| i == 0 && owner(t) == Some(AUDIO)) {
            stretch(t, media_id, long);
        }
        let now = tracks.iter().flat_map(|t| &t.clips).map(|c| (c.start, c.duration, c.source_in)).collect();
        if std::mem::replace(&mut was, now) == was {
            break;
        }
    }

    // なくなった曲のトラックは、手で置いたものが残っていなければ、消す
    let gone: Vec<String> = tracks.iter().filter(|t| film(t) && !t.locked && t.clips.is_empty() && !names.contains(&owner(t).unwrap_or_default())).map(|t| t.id.clone()).collect();
    tracks.retain(|t| !gone.contains(&t.id));
    for t in &mut tracks {
        t.matte.take_if(|m| gone.contains(&m.track_id));
    }
    joints.keep(&mut tracks);
    // 曲の音を足すのは、グループを作るときだけ（消してあれば、消したまま）
    if timeline_id.is_none() {
        let mut t = Track::new(p.alloc_id("t"), TrackKind::Audio, TrackKind::Audio.default_name(1));
        t.extra.insert(TRACK.into(), json!(AUDIO));
        t.extra.insert(MADE.into(), json!(long));
        t.clips.push(Clip::new(p.alloc_id("c"), ClipSource::Media { media_id: media_id.into(), stream_index: None }, ZERO, ZERO, long));
        tracks.push(t);
    }
    let s = &mut p.sequences[at];
    s.tracks = tracks;
    s.extra.insert(GROUP.into(), serde_json::to_value(g).unwrap_or_default());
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
        // うしろに止まった絵ができたら、動く所の終わりの値のまま
        let mut still = clip(1, 1.0, 0.5, false);
        (still.freeze, still.source_in) = (true, sec(6.9));
        still.extra.insert(NOTE.into(), json!(["c1", 1, 0, 1]));
        go(&mut e, vec![track("t1", vec![c.clone(), still])]);
        let v = &e.project.sequence(&id).unwrap().tracks[0].clips;
        assert_eq!((v.len(), v[1].value_at(crate::keyframe::Param::Opacity, v[1].local_time_f64(1.2)), v[1].keyframes[&crate::keyframe::Param::Opacity].len()), (2, 0.0, 1));
        go(&mut e, vec![track("t1", vec![c.clone()])]);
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
        let v = plan.iter().flat_map(|c| clock.put(c, ZERO, &mut || "n".into())).map(|clip| Film { at: clip.start, clip }).collect();
        rows(&settle(hand, v, &mut || "n".into()))
    }

    /// 読みやすくした並び
    fn short(v: &[Row]) -> String {
        v.iter().map(|r| format!("{} {:.4} {:.4} {:.4} {}", r.0, r.1.as_f64(), r.2.as_f64(), r.3.as_f64(), r.4)).collect::<Vec<_>>().join("\n  ")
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
            // まるごと抜いた所にあった音符も、外へ出たら映る
            assert_eq!(film_rows(&e, &id), expected(&e, &id, &p), "{bpm}");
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

    /// `n` 個の音符を、`gap` 拍ごとに、同じスライスで（0.4 秒までのスライス。120 BPM・0.8 拍ごとなら、すき間なく並ぶ）
    fn beats(n: i64, gap: f64, slice: impl Fn(i64) -> i64) -> Vec<Note> {
        (0..n).map(|i| (i + 1, i as f64 * gap, 4.0, slice(i))).collect()
    }

    /// 隙間なく映っている所（始まりと終わり）
    fn covered(c: &[Clip]) -> Vec<(Rational, Rational)> {
        c.iter().fold(Vec::new(), |mut v: Vec<(Rational, Rational)>, c| {
            match v.last_mut().filter(|l| l.1 == c.start) {
                Some(l) => l.1 = c.end(),
                None => v.push((c.start, c.end())),
            }
            v
        })
    }

    /// 境目を動かした・消して伸ばした映像は、テンポや音符が変わっても、黒い隙間なしに続く。前からある音符にできた止まった絵は、その音符の見た目で
    #[test]
    fn touching_clips_keep_touching() {
        let mut e = long_project();
        let n = beats(16, 0.8, |i| i % 3);
        let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        let clips = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips.clone();
        assert_eq!(clips(&e).len(), 17, "止まった絵は、最後の 1 つだけ");
        // 境目を全部 2 コマ早める（前の終わりと、次の頭を一緒に）
        let two = Rational::new(2, FPS);
        for w in clips(&e).windows(2).filter(|w| !w[1].freeze) {
            e.apply(Command::TrimClips { timeline_id: id.clone(), trims: vec![
                crate::command::ClipTrim { clip_id: w[0].id.clone(), start: None, source_in: None, duration: Some(w[1].start - two - e.project.sequence(&id).unwrap().tracks[0].clips.iter().find(|c| c.id == w[0].id).unwrap().start) },
                crate::command::ClipTrim { clip_id: w[1].id.clone(), start: Some(w[1].start - two), source_in: Some((w[1].source_in - two).max(ZERO)), duration: Some(w[1].duration + two) },
            ] }).unwrap();
        }
        // 5 番を消して、4 番を半分の速さで、そこまで伸ばす。8 番に見た目。境目にトランジション
        let v = clips(&e);
        e.apply(Command::DeleteClip { timeline_id: id.clone(), clip_id: v[4].id.clone() }).unwrap();
        e.apply(Command::SetClipSpeed { timeline_id: id.clone(), clip_ids: vec![v[3].id.clone()], speed: Rational::new(1, 2), change_pitch: false, ripple: false, keep_duration: false, linked: false }).unwrap();
        {
            let c = &mut e.project.sequence_mut(&id).unwrap().tracks[0].clips;
            c[6].effects.push(VideoEffect::new(EffectKind::Invert, 3));
            c[6].transform = Some(Transform { x: 5.0, y: 0.0, scale: 3.0, rotation_deg: 9.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
            for c in c.iter_mut().skip(1).filter(|c| !c.freeze) {
                c.transition_in = Some(crate::Transition { kind: crate::TransitionKind::CrossDissolve, duration: Rational::new(1, 10) });
            }
        }
        let joints = |e: &Editor| clips(e).iter().filter(|c| c.transition_in.is_some()).count();
        assert_eq!((covered(&clips(&e)).len(), joints(&e)), (1, 14));
        for bpm in [118.0, 120.0, 110.0, 125.0, 90.0, 119.0, 160.0, 120.0] {
            go(&mut e, vec![track("t1", plan("c", &n, bpm))]);
            sane(&e, "境目");
            assert_eq!((covered(&clips(&e)).len(), joints(&e)), (1, 14), "{bpm} {:?}", rows(&clips(&e)));
        }
        // 9 番を曲で消すと、8 番の止まった絵が、8 番の見た目で続く。10 番を半拍あとへ動かしても、9 番までと同じに続く
        let mut n = n;
        n[9].1 += 0.4;
        n.remove(8);
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        sane(&e, "消した");
        let v = clips(&e);
        let i = v.iter().position(|c| name(c).unwrap() == "[\"c\",8,0,1]").unwrap();
        assert!(v[i].effects.len() == 1 && v[i].transform == v[i - 1].transform && v[i].transition_in.is_none() && v[i].id != v[i - 1].id, "{:?}", v[i]);
        assert_eq!((covered(&v).len(), joints(&e)), (1, 12), "{}", short(&rows(&v)));
        // 見た目の付いた音符を、別のトラックの別の時刻に移してあれば、止まった絵もそこに
        let own = e.apply(Command::AddTrack { timeline_id: id.clone(), kind: TrackKind::Video, name: "上".into() }).unwrap().created[0].clone();
        let c = v[2].clone();
        e.apply(Command::MoveClip { timeline_id: id.clone(), clip_id: c.id.clone(), start: c.start + sec(0.2), track_id: Some(own.clone()) }).unwrap();
        n.remove(3);
        go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
        sane(&e, "移した");
        let t = e.project.sequence(&id).unwrap().tracks.iter().find(|t| t.id == own).unwrap().clips.clone();
        assert!(t.len() == 2 && t[1].freeze && t[0].end() == t[1].start, "{:?}", rows(&t));
    }

    /// 同じスライスのくり返す曲を、ずらしても・途中に足しても・テンポを変えても・分けてつないでも、手直しは同じ音符に付いたまま
    #[test]
    fn edits_stay_with_their_note_in_a_repeating_song() {
        for slice in [1, 2, 4] {
            for change in 0..6 {
                let mut e = long_project();
                let n = beats(24, 1.0, |i| i % slice);
                let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
                // どのクリップにも、音符の番号の印。3 番は消す
                let c = &mut e.project.sequence_mut(&id).unwrap().tracks[0].clips;
                let note = |c: &Clip| c.extra[NOTE][1].as_i64().unwrap();
                c.iter_mut().for_each(|c| c.gain_db = note(c) as f64);
                c.retain(|c| note(c) != 3);
                let mut p = match change {
                    0 => plan("c", &beats(24, 1.0, |i| i % slice).into_iter().map(|n| (n.0, n.1 + 4.0, n.2, n.3)).collect::<Vec<_>>(), 120.0),
                    1 => plan("c", &beats(24, 1.0, |i| i % slice).into_iter().map(|n| (n.0, n.1 + if n.0 > 8 { 4.0 } else { 0.0 }, n.2, n.3)).collect::<Vec<_>>(), 120.0),
                    2 => plan("c", &n, 125.0),
                    3 => plan("c", &n, 60.0),
                    _ => plan("c", &n, 120.0),
                };
                // 曲でクリップを分けた・一緒にずらした: 後ろは、新しいクリップの名前と番号
                let mut names: HashMap<i64, i64> = (1..=24).map(|i| (i, i)).collect();
                if change >= 4 {
                    names = (1..=24).map(|i| (if i > 10 { i + 100 } else { i }, i)).collect();
                    for c in p.iter_mut() {
                        let v = c.extra[NOTE].as_array().unwrap().clone();
                        if v[1].as_i64().unwrap() > 10 {
                            c.extra.insert(NOTE.into(), json!(["d", v[1].as_i64().unwrap() + 100, 0, v[3]]));
                            c.start = c.start + if change == 5 { sec(2.0) } else { ZERO };
                        }
                    }
                }
                go(&mut e, vec![track("t1", p)]);
                sane(&e, "くり返し");
                for c in &e.project.sequence(&id).unwrap().tracks[0].clips {
                    assert_eq!(c.gain_db as i64, names[&note(c)], "{slice} {change}: {:?}", rows(std::slice::from_ref(c)));
                    assert_ne!(names[&note(c)], 3, "{slice} {change}: 消したものが戻った");
                }
            }
        }
    }

    /// 曲で音符を 1 つ消して、同じスライスの別の音符を別の所に足したら、新しい音符: 消したものの手直しや、映像を消したことは引き継がない。
    /// クリップを分けて動かした（番号は同じ）・同じ時刻のものは、同じ音符
    #[test]
    fn a_removed_note_does_not_pass_on_its_edits() {
        for (what, id, beat, want) in [("別のもの", 9, 6.5, None), ("同じ時刻", 9, 2.0, Some(3.0)), ("分けて動かした", 3, 6.5, Some(3.0))] {
            for delete in [false, true] {
                let mut e = long_project();
                let n = beats(6, 1.0, |i| i % 2);
                let g = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
                let c = &mut e.project.sequence_mut(&g).unwrap().tracks[0].clips;
                c.iter_mut().for_each(|c| c.gain_db = c.extra[NOTE][1].as_i64().unwrap() as f64);
                if delete {
                    c.retain(|c| c.gain_db != 3.0);
                }
                let mut p = plan("c", &n.iter().filter(|n| n.0 != 3).copied().collect::<Vec<_>>(), 120.0);
                let at = |c: &Clip| c.start < sec(beat / 2.0);
                p.iter_mut().filter(|c| at(c)).max_by_key(|c| c.start).unwrap().duration = sec(beat / 2.0) - p.iter().filter(|c| at(c)).map(|c| c.start).max().unwrap();
                p.retain(|c| c.start < sec(beat / 2.0) || c.start >= sec(beat / 2.0 + 0.5));
                p.extend(plan(if id == 3 { "d" } else { "c" }, &[(id, beat, 4.0, 0), (99, beat + 1.0, 1.0, 1)], 120.0).into_iter().take(2));
                p.sort_by_key(|c| c.start);
                go(&mut e, vec![track("t1", p)]);
                sane(&e, what);
                let v = &e.project.sequence(&g).unwrap().tracks[0].clips;
                let hit: Vec<f64> = v.iter().filter(|c| c.start == sec(beat / 2.0)).map(|c| c.gain_db).collect();
                assert_eq!(hit, if delete && want.is_some() { vec![] } else { vec![want.unwrap_or(0.0)] }, "{what} {delete}: {}", short(&rows(v)));
            }
        }
    }

    /// 頭や途中を、映像も音も抜いて詰めたグループ: 抜いた所にあった音符も、外へ出たら映る。曲の音も、新しい終わりまで伸びる
    #[test]
    fn cut_out_notes_come_back_when_they_are_heard() {
        let cut = |e: &mut Editor, id: &str, from: f64, to: f64| {
            for i in [0, 1] {
                for t in [from, to] {
                    let hit = e.project.sequence(id).unwrap().tracks[i].clips.iter().find(|c| c.start < sec(t) && sec(t) < c.end()).map(|c| c.id.clone());
                    if let Some(c) = hit {
                        e.apply(Command::SplitClip { timeline_id: id.into(), clip_id: c, at: sec(t) }).unwrap();
                    }
                }
            }
            let ids = e.project.sequence(id).unwrap().tracks.iter().flat_map(|t| &t.clips).filter(|c| sec(from) <= c.start && c.end() <= sec(to)).map(|c| c.id.clone()).collect();
            e.apply(Command::RippleDelete { timeline_id: id.into(), clip_ids: ids }).unwrap();
        };
        let long = |e: &mut Editor, v: f64| e.project.media.iter_mut().find(|m| m.id == "m1").unwrap().info.as_mut().unwrap().duration = sec(v);
        for (from, to) in [(0.0, 8.0), (4.0, 6.0), (0.0, 0.75), (3.1, 7.3)] {
            for change in 0..5 {
                let mut e = long_project();
                let n = beats(40, 1.0, |i| i % 3);
                let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
                cut(&mut e, &id, from, to);
                let (n, bpm) = match change {
                    0 => (n, 110.0),
                    1 => (n, 100.0),
                    2 => (n.into_iter().map(|n| (n.0, n.1 + 4.0, n.2, n.3)).collect(), 120.0),
                    3 => (n, 140.0),
                    _ => (n.into_iter().map(|n| (n.0, n.1 + 1.0, n.2, n.3)).collect(), 95.0),
                };
                long(&mut e, 70.0);
                let p = plan("c", &n, bpm);
                go(&mut e, vec![track("t1", p.clone())]);
                sane(&e, "抜いた");
                assert_eq!(film_rows(&e, &id), expected(&e, &id, &p), "{from}〜{to} {change}");
                let sound = &e.project.sequence(&id).unwrap().tracks[1].clips;
                assert_eq!(sound.last().map(|c| (c.source_in + c.duration, c.end())), Some((sec(70.0), sec(70.0 - to + from))), "{from}〜{to}");
            }
        }
        // うしろに別のクリップがあれば、その手前まで。終わりを縮めてあれば、そのまま
        let mut e = long_project();
        let id = go(&mut e, vec![track("t1", plan("c", &eight(), 120.0))]);
        let t = &mut e.project.sequence_mut(&id).unwrap().tracks[1].clips;
        t.push(Clip::new("own".into(), ClipSource::Media { media_id: "m2".into(), stream_index: None }, sec(65.0), ZERO, sec(3.0)));
        let end = |e: &Editor| e.project.sequence(&id).unwrap().tracks[1].clips[0].duration;
        for (v, want) in [(70.0, 65.0), (50.0, 65.0)] {
            long(&mut e, v);
            go(&mut e, vec![track("t1", plan("c", &eight(), 120.0))]);
            assert_eq!(end(&e), sec(want), "{v}");
        }
    }

    /// 映像を全体に少しずらしたグループに、静止画を入れて・抜いて、曲を変える: どの音符も、音から同じだけずれた所に
    #[test]
    fn a_shifted_picture_follows_across_a_cut() {
        for frames in [2, -2, 7] {
            for (what, bpm) in [(0, 118.0), (0, 130.0), (1, 118.0), (1, 126.0)] {
                let mut e = long_project();
                let n: Vec<Note> = beats(20, 1.0, |i| i % 3).into_iter().map(|n| (n.0, n.1 + 1.0, n.2, n.3)).collect();
                let id = go(&mut e, vec![track("t1", plan("c", &n, 120.0))]);
                let by = Rational::new(frames, FPS);
                let ids: Vec<String> = e.project.sequence(&id).unwrap().tracks[0].clips.iter().map(|c| c.id.clone()).collect();
                e.apply(Command::MoveClips { timeline_id: id.clone(), clip_ids: ids, marker_ids: vec![], offset: by }).unwrap();
                if what == 0 {
                    let c = e.project.sequence(&id).unwrap().tracks[0].clips.iter().find(|c| c.start < sec(2.25) && sec(2.25) < c.end()).unwrap().id.clone();
                    e.apply(Command::InsertFreezeFrame { timeline_id: id.clone(), clip_id: c, at: sec(2.25), duration: sec(1.0), placement: crate::command::FreezePlacement::Insert }).unwrap();
                } else {
                    for i in [0, 1] {
                        for t in [2.1, 3.35] {
                            let hit = e.project.sequence(&id).unwrap().tracks[i].clips.iter().find(|c| c.start < sec(t) && sec(t) < c.end()).map(|c| c.id.clone());
                            if let Some(c) = hit {
                                e.apply(Command::SplitClip { timeline_id: id.clone(), clip_id: c, at: sec(t) }).unwrap();
                            }
                        }
                    }
                    let ids = e.project.sequence(&id).unwrap().tracks.iter().flat_map(|t| &t.clips).filter(|c| sec(2.1) <= c.start && c.end() <= sec(3.35)).map(|c| c.id.clone()).collect();
                    e.apply(Command::RippleDelete { timeline_id: id.clone(), clip_ids: ids }).unwrap();
                }
                let p = plan("c", &n, bpm);
                go(&mut e, vec![track("t1", p.clone())]);
                sane(&e, "ずらした");
                let t = &e.project.sequence(&id).unwrap().tracks;
                let clock = Clock::of(t, "m1");
                let hand: Vec<Clip> = t[0].clips.iter().filter(|c| name(c).is_none()).cloned().collect();
                let v = p.iter().flat_map(|c| clock.put(c, by, &mut || "n".into())).map(|clip| Film { at: clip.start, clip }).collect();
                assert_eq!(film_rows(&e, &id), rows(&settle(hand, v, &mut || "n".into())), "{frames} {what} {bpm}");
            }
        }
    }

    /// 曲の音を写して 2 か所で鳴らす・前半と後半を入れ替えたグループ: 続いている方に合わせ、曲の終わりより先へは行かない
    #[test]
    fn the_clock_reads_copied_and_swapped_sound() {
        let sound = |v: &[(f64, f64, f64)]| {
            let mut t = Track::new("a".into(), TrackKind::Audio, "音");
            t.extra.insert(TRACK.into(), json!(AUDIO));
            t.clips = v.iter().map(|(at, from, long)| Clip::new(format!("{at}"), ClipSource::Media { media_id: "m1".into(), stream_index: None }, sec(*at), sec(*from), sec(*long))).collect();
            Clock::of(&[t], "m1")
        };
        let at = |c: &Clock, t: f64| c.first(sec(t), sec(t + 0.1), ZERO).map(|g| g.as_f64());
        // サビ（4〜6 秒）を頭にも置いて、もとは 2 秒うしろへ（サビの前後で分けてある）
        let c = sound(&[(0.0, 4.0, 2.0), (2.0, 0.0, 4.0), (6.0, 4.0, 2.0), (8.0, 6.0, 2.0)]);
        assert_eq!([0.5, 4.5, 6.5, 9.0].map(|t| at(&c, t)), [Some(2.5), Some(6.5), Some(8.5), Some(11.0)]);
        // 前半と後半を入れ替えた: 後半の先は、前半の場所に入り込まない
        let c = sound(&[(0.0, 4.0, 4.0), (4.0, 0.0, 4.0)]);
        assert_eq!([0.5, 4.5, 7.9, 8.5].map(|t| at(&c, t)), [Some(4.5), Some(0.5), Some(3.9), None]);
        assert_eq!((c.back(sec(4.0), ZERO), c.back(sec(8.0), ZERO), c.under(sec(4.0)).by, c.under(sec(3.9)).by), (sec(8.0), sec(4.0), sec(4.0), sec(-4.0)));
        // 音の一部だけを消した所は、続いているのと同じ。頭を切って詰めた分は、グループにない
        let c = sound(&[(0.0, 2.0, 1.0), (2.0, 4.0, 3.0)]);
        assert_eq!([1.0, 2.5, 3.5, 4.5].map(|t| at(&c, t)), [None, Some(0.5), Some(1.5), Some(2.5)]);
        assert!(!c.heard(sec(0.5), sec(1.9), ZERO) && c.heard(sec(1.5), sec(2.1), ZERO) && !c.heard(sec(1.5), sec(2.1), sec(-0.1)));
        // 音がなければ、同じ時刻
        let c = Clock::of(&[], "m1");
        assert_eq!((at(&c, 3.0), c.back(sec(3.0), ZERO), c.sound), (Some(3.0), sec(3.0), false));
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
                    assert!(now == want, "{what}: 作り直したものと同じ\n前\n  {}\n今\n  {}\n正\n  {}\n音 {:?}", short(&rows(&before.tracks[0].clips)), short(&now), short(&want), sp(&before));
                }
                let once = clips(e.project.sequence(&id).unwrap());
                go(&mut e, vec![track("t1", p)]);
                let twice = clips(e.project.sequence(&id).unwrap());
                assert!(twice == once, "{what}: 2 度目\n前\n  {}\n1 度目\n  {}\n2 度目\n  {}", short(&rows(&before.tracks[0].clips)), short(&rows(&once[0])), short(&rows(&twice[0])));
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
                let late = e.project.song_films("m1").any(|s| serde_json::from_value::<Group>(s.extra[GROUP].clone()).unwrap().made.0.iter().any(|(k, m)| song.get(k) != Some(m)));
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
                if let Some((a, b)) = once.iter().zip(&e.project.sequences).flat_map(|(a, b)| a.tracks.iter().zip(&b.tracks)).find(|(a, b)| a != b) {
                    panic!("{what}: 2 度目 {}\n1 度目\n  {}\n2 度目\n  {}", a.id, short(&rows(&a.clips)), short(&rows(&b.clips)));
                }
                for (a, b) in once.iter().zip(&e.project.sequences) {
                    for (k, v) in a.extra.get(GROUP).and_then(Value::as_object).into_iter().flatten() {
                        assert_eq!(Some(v), b.extra[GROUP].get(k), "{what}: 2 度目 {k} {:?}", a.tracks.iter().map(|t| (owner(t), t.locked, short(&rows(&t.clips)))).collect::<Vec<_>>());
                    }
                }
                assert!(e.project.sequences == once, "{what}: 2 度目");
                // 保存して開いても、同じに続く
                let p: Project = serde_json::from_str(&serde_json::to_string(&e.project).unwrap()).unwrap();
                assert!(p.sequences == once, "{what}: 保存");
            }
        }
    }

    /// 乱数で: すき間なく続く映像の境目を動かす・消して隣を伸ばす・分ける・見た目を付けるのを混ぜて、曲を変える。
    /// 黒いすき間はできず、音とそろったまま、手直しは同じ音符に付いている
    #[test]
    fn random_rolls_never_leave_black() {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) % n
        };
        for round in 0..std::env::var("LTV_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(400) {
            let mut e = long_project();
            let mut notes: Vec<Note> = (0..3 + rnd(8) as i64).map(|i| (i + 1, 1.0 + i as f64 + rnd(4) as f64 / 4.0, 1.0, 2 + rnd(4) as i64)).collect();
            // はじめと終わりの音符は、消さずに残す（消したものが端に来ると、覆うものがない）
            notes.extend([(98, 0.0, 1.0, 3), (99, 38.0, 1.0, 2)]);
            let mut bpm = 70.0 + rnd(130) as f64;
            let id = go(&mut e, vec![track("t1", plan("c", &notes, bpm))]);
            let clips = |e: &Editor| e.project.sequence(&id).unwrap().tracks[0].clips.clone();
            let mark = |e: &mut Editor| e.project.sequence_mut(&id).unwrap().tracks[0].clips.iter_mut().for_each(|c| c.gain_db = c.extra[NOTE][1].as_i64().unwrap() as f64);
            mark(&mut e);
            for step in 0..4 {
                for _ in 0..rnd(5) {
                    let v = clips(&e);
                    if v.len() < 3 {
                        break;
                    }
                    let i = rnd(v.len() as u64 - 1) as usize;
                    let (a, b) = (&v[i], &v[i + 1]);
                    let t = || id.clone();
                    let from = |c: &Clip, start: Rational| if c.freeze { c.source_in } else { c.source_in + (start - c.start) * c.speed };
                    let trim = |e: &mut Editor, c: &Clip, start: Rational, end: Rational| {
                        let from = from(c, start);
                        e.apply(Command::TrimClip { timeline_id: id.clone(), clip_id: c.id.clone(), start: Some(start), source_in: Some(from), duration: Some(end - start) }).unwrap();
                    };
                    // 動く所だけを消して、止まった絵を残すことはしない（止まった絵は、テンポが上がるとなくなる）
                    let whole = |x: &Clip| part(x) > 0 || x.extra[NOTE][1].as_i64() < Some(98) && !v.iter().any(|c| base(c) == base(x) && part(c) > 0) || x.extra[NOTE][1].as_i64() >= Some(100);
                    match rnd(6) {
                        0 | 1 => {
                            // 境目を動かす
                            let at = b.start + Rational::new(rnd(25) as i64 - 12, FPS);
                            if a.start < at && at < b.end() && !from(b, at).is_negative() {
                                let (first, then) = if at < b.start { ((a, a.start, at), (b, at, b.end())) } else { ((b, at, b.end()), (a, a.start, at)) };
                                trim(&mut e, first.0, first.1, first.2);
                                trim(&mut e, then.0, then.1, then.2);
                            }
                        }
                        2 if whole(b) => {
                            e.apply(Command::DeleteClip { timeline_id: t(), clip_id: b.id.clone() }).unwrap();
                            trim(&mut e, a, a.start, b.end());
                        }
                        3 if whole(a) && !from(b, a.start).is_negative() => {
                            e.apply(Command::DeleteClip { timeline_id: t(), clip_id: a.id.clone() }).unwrap();
                            trim(&mut e, b, a.start, b.end());
                        }
                        4 => drop(e.apply(Command::SplitClip { timeline_id: t(), clip_id: a.id.clone(), at: a.start + a.duration * Rational::new(1 + rnd(3) as i64, 4) })),
                        _ => e.project.sequence_mut(&id).unwrap().tracks[0].clips[i].effects.push(VideoEffect::new(EffectKind::Invert, 9)),
                    }
                }
                let (what, before) = (format!("{round}-{step}"), clips(&e));
                sane(&e, &what);
                assert_eq!(covered(&before).len(), 1, "{what}: 試験の編集");
                match rnd(6) {
                    0 | 1 => bpm = 70.0 + rnd(130) as f64,
                    2 => notes.iter_mut().for_each(|n| n.1 += 1.0),
                    3 if notes.len() > 4 => drop(notes.remove(rnd(notes.len() as u64 - 2) as usize)),
                    4 => notes.insert(0, (100 + step, 1.0 + rnd(40) as f64 / 4.0, 0.5, 2 + rnd(4) as i64)),
                    _ => {
                        let i = rnd(notes.len() as u64 - 2) as usize;
                        notes[i].1 = (notes[i].1 + rnd(9) as f64 / 4.0 - 1.0).max(1.0);
                    }
                }
                let p = plan("c", &notes, bpm);
                go(&mut e, vec![track("t1", p.clone())]);
                sane(&e, &what);
                let now = clips(&e);
                let show = || format!("{what}\n前\n  {}\n今\n  {}\n曲\n  {}", short(&rows(&before)), short(&rows(&now)), short(&rows(&p)));
                // 途中の動きを見るときは、その回の番号を LTV_SHOW に
                if std::env::var("LTV_SHOW").is_ok_and(|v| v == round.to_string()) {
                    eprintln!("見る {}", show());
                }
                assert_eq!(covered(&now).len(), 1, "すき間 {}", show());
                for c in &now {
                    let note = |c: &Clip| c.extra[NOTE][1].as_i64().unwrap() as f64;
                    let n = note(c);
                    // 曲で、同じ時刻の同じ音符に替わったものは、引き継ぐ
                    let same = !p.iter().any(|x| note(x) == c.gain_db);
                    assert!(c.gain_db == n || same && !before.iter().any(|b| b.gain_db == n), "手直しの付いた音符 {:?} {} {}", rows(std::slice::from_ref(c)), c.gain_db, show());
                    let x = p.iter().find(|x| x.extra[NOTE] == c.extra[NOTE]).unwrap();
                    assert!(c.freeze || c.source_in == ZERO || c.source_in - x.source_in == c.start - x.start, "音とのずれ {:?} {}", rows(std::slice::from_ref(c)), show());
                }
                go(&mut e, vec![track("t1", p.clone())]);
                assert!(clips(&e) == now, "2 度目 {}\n2 度目\n  {}", show(), short(&rows(&clips(&e))));
                mark(&mut e);
            }
        }
    }

    /// 乱数で: 音符の映像を消して、黒いままにする。曲をどう変えても、残した音符は作り直したのと同じ所に、消した音符の所は黒いまま
    #[test]
    fn random_holes_stay_dark() {
        let mut seed = 0xA076_1D64_78BD_642Fu64;
        let mut rnd = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) % n
        };
        for round in 0..std::env::var("LTV_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(400) {
            let mut e = long_project();
            let mut notes: Vec<Note> = (0..3 + rnd(8) as i64).map(|i| (i + 1, i as f64 + rnd(4) as f64 / 4.0, 1.0, rnd(4) as i64)).collect();
            let (mut bpm, mut dark) = (60.0 + rnd(140) as f64, HashSet::new());
            let mut old = plan("c", &notes, bpm);
            let id = go(&mut e, vec![track("t1", old.clone())]);
            let note = |c: &Clip| c.extra[NOTE][1].as_i64().unwrap();
            for step in 0..4 {
                for _ in 0..rnd(3) {
                    let v = e.project.sequence(&id).unwrap().tracks[0].clips.clone();
                    let Some(n) = v.get(rnd(v.len().max(1) as u64) as usize).map(note) else { break };
                    dark.insert(n);
                    for c in v.iter().filter(|c| note(c) == n) {
                        e.apply(Command::DeleteClip { timeline_id: id.clone(), clip_id: c.id.clone() }).unwrap();
                    }
                }
                let before = film_rows(&e, &id);
                match rnd(6) {
                    0 | 1 => bpm = 60.0 + rnd(140) as f64,
                    2 => notes.iter_mut().for_each(|n| n.1 += 1.0),
                    3 if notes.len() > 2 => drop(notes.remove(rnd(notes.len() as u64) as usize)),
                    4 => notes.push((100 + step, rnd(40) as f64 / 4.0, 0.5, rnd(4) as i64)),
                    _ => {
                        let i = rnd(notes.len() as u64) as usize;
                        notes[i].1 = (notes[i].1 + rnd(9) as f64 / 4.0 - 1.0).max(0.0);
                    }
                }
                let p = plan("c", &notes, bpm);
                go(&mut e, vec![track("t1", p.clone())]);
                let now = film_rows(&e, &id);
                // 曲で、同じ時刻の同じ音符に替わったものは、消したことも引き継ぐ。曲で映らなくなったものは、消したことも忘れる
                let there = |v: &[Clip], n: i64| v.iter().any(|c| note(c) == n);
                let heir = |c: &&Clip| !there(&old, note(c)) && old.iter().any(|o| dark.contains(&note(o)) && !there(&p, note(o)) && (o.start, o.source_in, o.freeze) == (c.start, c.source_in, c.freeze));
                let heirs: Vec<i64> = p.iter().filter(heir).map(note).collect();
                dark.extend(heirs);
                dark.retain(|d| there(&p, *d));
                let want = rows(&p.iter().filter(|c| !dark.contains(&note(c))).cloned().collect::<Vec<_>>());
                assert!(now == want, "{round}-{step} 消した {dark:?}\n前\n  {}\n今\n  {}\n正\n  {}\n曲\n  {}", short(&before), short(&now), short(&want), short(&rows(&p)));
                old = p;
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

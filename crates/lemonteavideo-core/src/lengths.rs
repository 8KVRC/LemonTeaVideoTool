//! クリップの端を動かす計算と、クリップの長さを値で決める計算（`Command::SetClipDuration`）。
//!
//! 長さを決めるときは、頭と速度はそのままで終わりを動かす（素材の終わりより長くはならない）か、素材の範囲はそのままで
//! 速度を変えて合わせる（`fit`）。後ろのクリップの扱いは `LengthFollow` の 3 通り。画面の「長さを指定」は、決める前の見込みも
//! 同じ計算（`plan`）で出す。

use crate::command::{ClipTrim, SPEED_MAX, SPEED_MIN};
use crate::project::{Clip, ClipSource, Project, Sequence, SequenceKind, TrackKind};
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// クリップの頭 (`head`) か末尾を `t` へ動かすトリム。残る所の絵はタイムラインの同じ時刻のまま。
/// 逆再生のクリップは範囲の後ろから映すので、頭では素材の範囲の頭を変えず、末尾で変える
pub fn edge_trim(c: &Clip, head: bool, t: Rational) -> ClipTrim {
    let rev = c.reverse && !c.freeze;
    let (start, source_in, duration) = match (head, rev) {
        (true, false) => (Some(t), Some(c.local_time(t).max(Rational::ZERO)), c.end() - t),
        (true, true) => (Some(t), None, c.end() - t),
        (false, false) => (None, None, t - c.start),
        (false, true) => (None, Some((c.source_in + (c.end() - t) * c.speed).max(Rational::ZERO)), t - c.start),
    };
    ClipTrim { clip_id: c.id.clone(), start, source_in, duration: Some(duration) }
}

/// クリップの頭・末尾をそれぞれ `head`・`tail` だけ動かすトリム（None は動かさない）。残る所の絵はタイムラインの同じ時刻のまま
pub fn ends_trim(c: &Clip, head: Option<Rational>, tail: Option<Rational>) -> ClipTrim {
    let mut x = c.clone();
    for (h, d) in [(true, head), (false, tail)] {
        let Some(d) = d else { continue };
        let t = edge_trim(&x, h, if h { x.start } else { x.end() } + d);
        x.start = t.start.unwrap_or(x.start);
        x.source_in = t.source_in.unwrap_or(x.source_in);
        x.duration = t.duration.unwrap_or(x.duration);
    }
    ClipTrim { clip_id: x.id, start: Some(x.start), source_in: Some(x.source_in), duration: Some(x.duration) }
}

/// 長さ `len` の素材で、クリップの頭 (`head`) か末尾を伸ばせる限りの時刻
pub fn source_limit(c: &Clip, head: bool, len: Rational) -> Rational {
    match (head, c.reverse && !c.freeze) {
        (true, false) => c.timeline_time(Rational::ZERO),
        (false, false) => c.timeline_time(len),
        (true, true) => c.end() - (len - c.source_in) / c.speed,
        (false, true) => c.end() + c.source_in / c.speed,
    }
}

/// 速度を変えられるクリップか（文字・静止画・止めたフレームには時間の中身がない）
pub fn speed_applies(p: &Project, c: &Clip) -> bool {
    match &c.source {
        _ if c.freeze => false,
        ClipSource::Text { .. } => false,
        ClipSource::Media { media_id, .. } => !p.media(media_id).and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref()).is_some_and(|v| v.still),
        ClipSource::Sequence { .. } | ClipSource::Animation { .. } => true,
    }
}

/// 長さを変えたときの、後ろのクリップの扱い
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LengthFollow {
    /// 長さが変わった分だけ、同じトラックの後ろのクリップをずらす（隙間も重なりもできない）。リンクした映像と音声は一緒にずらす
    Ripple,
    /// 動かさない（短くすると隙間が空き、長くすると次のクリップの手前まで）
    Stay,
    /// 境目だけを動かす: 接している隣のクリップを削る・伸ばす。どのクリップの中身もタイムラインの同じ時刻のままなので、音声とずれない
    /// （速度を変えて合わせるときは使えない）
    Roll,
}

/// 長さの決め方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthBy {
    /// どのクリップもこの長さに
    To(Rational),
    /// どのクリップも、今の長さからこれだけ（負なら短く）
    Add(Rational),
}

impl LengthBy {
    fn of(self, now: Rational) -> Rational {
        match self {
            LengthBy::To(l) => l,
            LengthBy::Add(d) => now + d,
        }
    }
}

/// 指定した長さにならない理由
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LengthStop {
    /// 素材の終わり（境目を動かすときは頭も）
    Source,
    /// 隣のクリップ
    Neighbor,
    /// 1 フレームより短くなる
    OneFrame,
    /// 速度の限り（`SPEED_MIN`〜`SPEED_MAX`。速度を変えて合わせるとき）
    Speed,
}

/// 長さを決めるクリップ 1 つの結果
#[derive(Clone, Debug, PartialEq)]
pub struct LengthChange {
    pub clip_id: String,
    pub before: Rational,
    pub after: Rational,
    /// 指定した長さにならなかったときの理由
    pub stop: Option<LengthStop>,
    /// 速度を変えて合わせるときの (変える前, 変えたあと)。速度のないクリップ（文字・静止画など）は None
    pub speed: Option<(Rational, Rational)>,
}

/// 速度を変えるクリップ 1 つ。`start`・`source_in`・`duration` は、速度だけを変えたときの位置・素材の範囲の頭・長さ
/// （素材の範囲はそのまま。逆再生だけ、長さをフレームに丸めた分だけ範囲の頭が動く）。このあと `LengthPlan::moves` で、前後のクリップに当たる所を切る
#[derive(Clone, Debug, PartialEq)]
pub struct LengthSpeed {
    pub clip_id: String,
    pub speed: Rational,
    pub start: Rational,
    pub source_in: Rational,
    pub duration: Rational,
}

/// 長さが変わる所 1 つ（トラックのエフェクトのキーフレームを一緒にずらす）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LengthShift {
    /// 変える前の、クリップの終わりの時刻。ここから後ろがずれる
    pub at: Rational,
    /// ずれる量
    pub by: Rational,
    /// 速度を変えたクリップの頭の時刻。ここから `at` までは、中身と同じだけ縮む・伸びる（None なら、終わりを削る・伸ばす）
    pub scaled_from: Option<Rational>,
    /// 速度を変えたクリップの中身の動き方: 動かない時刻（頭。映像とずれた音声では、合わせる相手の映像の頭）と、長さの倍率
    pub scale: Option<(Rational, Rational)>,
}

/// 長さを決めたときの見込み（`plan`）
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LengthPlan {
    /// 長さを決めるクリップ（トラックの順・時刻の順）
    pub targets: Vec<LengthChange>,
    /// 選んでいるが長さを変えない音声のクリップの数（映像のクリップと終わりがそろっていないもの。速度を変えるときは頭も。
    /// カットをまたぐ 1 本の長い音声など）
    pub left: usize,
    /// ずれる映像と時間が重なっているのに、動かない音声のクリップの数（後ろの映像との位置が変わる。長い音声・BGM など。ロックしたトラックのものも）
    pub still: usize,
    /// 位置・長さ・素材の範囲が変わるクリップすべて（ずれるだけのものも）
    pub moves: Vec<ClipTrim>,
    /// 速度を変えるクリップ（`moves` より先に当てる）
    pub speeds: Vec<LengthSpeed>,
    /// ずらしたトラックの (ID, 長さが変わる所)
    pub shifts: Vec<(String, Vec<LengthShift>)>,
    /// 速度を変えると、前後のクリップの音にすべて隠れてしまう、リンクした音声のクリップ（あると変えられない）
    pub hidden: Vec<String>,
    /// 速度を変えて短くなった所のうち、後ろのリンクした組の音が前の音に当たるので、詰めきれずに隙間が残る所の数
    pub gaps: usize,
    /// タイムラインの長さ（変える前・変えたあと）
    pub total: (Rational, Rational),
}

/// クリップ（`tracks` の番号, その中の番号）
type K = (usize, usize);

/// 後ろのクリップの扱いを決めていないとき: マルチカメラのカットだけなら境目だけを動かし（音声とずれない）、ほかはずらす
pub fn default_follow(p: &Project, timeline_id: &str, clip_ids: &[String]) -> LengthFollow {
    let Some(s) = p.sequence(timeline_id) else { return LengthFollow::Ripple };
    let sel: HashSet<&str> = clip_ids.iter().map(|x| x.as_str()).collect();
    let of = |kind: TrackKind| -> Vec<&Clip> { s.tracks.iter().filter(|t| t.kind == kind).flat_map(|t| &t.clips).filter(|c| sel.contains(c.id.as_str())).collect() };
    let video = of(TrackKind::Video);
    let v = if video.is_empty() { of(TrackKind::Audio) } else { video };
    let multicam = |c: &&Clip| matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if p.sequence(timeline_id).is_some_and(|s| s.kind == SequenceKind::Multicam));
    if !v.is_empty() && v.iter().all(multicam) { LengthFollow::Roll } else { LengthFollow::Ripple }
}

/// クリップ `clip_ids` の長さを決めたときの見込み（タイムラインがなければ None）。ロックしたトラックのクリップは変えない。
///
/// - 映像のクリップがあれば映像のクリップの長さを決め、音声は映像と一緒に終わりが動くものだけ変える（なければ音声のクリップの長さを決める）:
///   終わりの時刻がそろっているものと、`linked` ならリンクした相手（終わりが少しずれているもの = J カット・L カットも、ずれを保って動かす）。
///   カットをまたぐ 1 本の長い音声は変えない
/// - `linked` なら、ずらすときにリンクした映像と音声を同じだけずらす（`clip_ids` にない相手も）
/// - 素材の終わりなどで指定した長さにできないクリップは、できる所まで（`LengthChange::stop`）
/// - `fit` なら、素材の範囲はそのままで、速度を変えて長さを合わせる（リンクした音声と、選んだ範囲の同じ音声も同じ倍率で。頭か終わりが
///   ずれているリンクした音声 = J カット・L カットは、映像と合う位置に置き、前後のクリップに当たる所は切る）。速度のないクリップ
///   （文字・静止画など）は、終わりを動かす。`LengthFollow::Roll` とは一緒に使えない
pub fn plan(p: &Project, timeline_id: &str, clip_ids: &[String], by: LengthBy, follow: LengthFollow, linked: bool, fit: bool) -> Option<LengthPlan> {
    let s = p.sequence(timeline_id)?;
    let fps = s.settings.frame_rate;
    // 値はフレームの区切りに
    let whole = |v: Rational| Rational::from_frames(v.to_frames_round(fps), fps);
    let by = match by {
        LengthBy::To(l) => LengthBy::To(whole(l).max(Rational::from_frames(1, fps))),
        LengthBy::Add(d) => LengthBy::Add(whole(d)),
    };
    let w = Work::new(p, timeline_id, clip_ids, by, linked)?;
    let mut out = match follow {
        LengthFollow::Roll if !fit => w.roll(),
        _ => w.tails(follow == LengthFollow::Ripple, fit),
    };
    let moved: HashSet<&str> = out.moves.iter().map(|m| m.clip_id.as_str()).collect();
    let starts: HashMap<&str, Rational> = out.moves.iter().map(|m| (m.clip_id.as_str(), m.start.unwrap_or_default())).collect();
    let of = |kind: TrackKind| s.tracks.iter().filter(move |t| t.kind == kind).flat_map(|t| &t.clips);
    let slid = |c: &&Clip| follow == LengthFollow::Ripple && starts.get(c.id.as_str()).is_some_and(|x| *x != c.start);
    if let Some((from, to)) = of(TrackKind::Video).filter(slid).map(|c| c.start).min().zip(of(TrackKind::Video).filter(slid).map(|c| c.end()).max()) {
        out.still = of(TrackKind::Audio).filter(|c| !moved.contains(c.id.as_str()) && c.start < to && c.end() > from).count();
    }
    out.total = totals(s, &out);
    Some(out)
}

/// クリップ `clip_ids` を全部、速度 `speed` にしたときの見込み（`Command::SetClipSpeed`。タイムラインがなければ None）。
///
/// - 素材の範囲はそのままで、長さが変わる（フレームに丸める）。`ripple` なら後ろのクリップをずらし、そうでなければ次のクリップの手前まで
/// - リンクした映像と音声がどちらも `clip_ids` にあって頭がずれていれば（J カットなど）、映像の頭は動かさずに、音声を映像と合う位置に置く
///   （前後のクリップに当たる所は切る）。後ろは、どちらのトラックも映像と同じだけずらす
/// - `linked` なら、ずらすときに、リンクした映像と音声を同じだけずらす（`clip_ids` のないトラックでも）
///
/// `LengthPlan` の `left`・`still` は数えない
pub fn speed_plan(p: &Project, timeline_id: &str, clip_ids: &[String], speed: Rational, ripple: bool, linked: bool) -> Option<LengthPlan> {
    let s = p.sequence(timeline_id)?;
    let mut out = Work::new(p, timeline_id, clip_ids, LengthBy::Add(Rational::ZERO), linked)?.speeds(speed, ripple);
    out.total = totals(s, &out);
    Some(out)
}

/// タイムラインの長さ（変える前・変えたあと）
fn totals(s: &Sequence, plan: &LengthPlan) -> (Rational, Rational) {
    let ends: HashMap<&str, Rational> = plan.moves.iter().map(|m| (m.clip_id.as_str(), m.start.unwrap_or_default() + m.duration.unwrap_or_default())).collect();
    let all = || s.tracks.iter().flat_map(|t| &t.clips);
    (all().map(|c| c.end()).max().unwrap_or_default(), all().map(|c| ends.get(c.id.as_str()).copied().unwrap_or(c.end())).max().unwrap_or_default())
}

/// 長さの変わり方。`tails`・`speeds` が決めて、`settle` が後ろのクリップと一緒に位置を決める
#[derive(Default)]
struct Grow {
    /// 変わるクリップの、終わりが動く量（頭が動かないとき）
    tail: HashMap<K, Rational>,
    /// ほかのクリップと一緒に変わるもの（リンクした音声など）→ その相手（映像など）
    with: HashMap<K, K>,
    /// 速度を変えるもの → 変えたあとの速度
    speed: HashMap<K, Rational>,
    /// 速度を変えるもののうち、頭か終わりが相手とずれているもの（J カット・L カット）→ 相手と合わせるために頭を動かす量
    loose: BTreeMap<K, Rational>,
    /// 長さを決めたクリップ → 後ろを詰めずに残す量（リンクした組が前の音に当たるとき。速度を変えるときだけ）
    slack: HashMap<K, Rational>,
}

/// `plan` の途中のもの
struct Work<'a> {
    p: &'a Project,
    fps: Rational,
    frame: Rational,
    by: LengthBy,
    linked: bool,
    /// ロックしていないトラックの (ID, クリップ（時刻の順）, 種類)
    tracks: Vec<(&'a str, Vec<&'a Clip>, TrackKind)>,
    /// 長さを決めるクリップ（トラックの順・時刻の順）
    targets: Vec<K>,
    /// 選んでいるほかのクリップ（音声）
    extra: HashSet<K>,
    /// リンクの印 → クリップ
    links: HashMap<&'a str, Vec<K>>,
}

impl<'a> Work<'a> {
    fn new(p: &'a Project, timeline_id: &str, clip_ids: &[String], by: LengthBy, linked: bool) -> Option<Self> {
        let s = p.sequence(timeline_id)?;
        let fps = s.settings.frame_rate;
        let sel: HashSet<&str> = clip_ids.iter().map(|x| x.as_str()).collect();
        let mut tracks = Vec::new();
        let (mut video, mut audio) = (Vec::new(), Vec::new());
        let mut links: HashMap<&str, Vec<K>> = HashMap::new();
        for t in s.tracks.iter().filter(|t| !t.locked) {
            let mut v: Vec<&Clip> = t.clips.iter().collect();
            v.sort_by(|a, b| a.start.cmp(&b.start));
            for (i, c) in v.iter().enumerate() {
                let k = (tracks.len(), i);
                if sel.contains(c.id.as_str()) {
                    if t.kind == TrackKind::Video { &mut video } else { &mut audio }.push(k);
                }
                if let Some(l) = &c.link {
                    links.entry(l).or_default().push(k);
                }
            }
            tracks.push((t.id.as_str(), v, t.kind));
        }
        let (targets, extra) = if video.is_empty() { (audio, HashSet::new()) } else { (video, audio.into_iter().collect()) };
        Some(Work { p, fps, frame: Rational::from_frames(1, fps), by, linked, tracks, targets, extra, links })
    }

    fn clip(&self, k: K) -> &'a Clip {
        self.tracks[k.0].1[k.1]
    }

    /// 同じトラックの次のクリップ
    fn next(&self, k: K) -> Option<K> {
        (k.1 + 1 < self.tracks[k.0].1.len()).then_some((k.0, k.1 + 1))
    }

    /// 同じトラックの前のクリップ
    fn prev(&self, k: K) -> Option<K> {
        k.1.checked_sub(1).map(|i| (k.0, i))
    }

    fn down(&self, v: Rational) -> Rational {
        Rational::from_frames(v.to_frames_floor(self.fps), self.fps)
    }

    fn up(&self, v: Rational) -> Rational {
        -self.down(-v)
    }

    fn nearest(&self, v: Rational) -> Rational {
        Rational::from_frames(v.to_frames_round(self.fps), self.fps)
    }

    /// `k` とリンクしている、ほかのトラックのクリップ
    fn partners(&self, k: K) -> impl Iterator<Item = K> + '_ {
        let l = self.clip(k).link.as_deref().and_then(|l| self.links.get(l));
        l.into_iter().flatten().copied().filter(move |x| x.0 != k.0)
    }

    /// `partners`（`linked` のときだけ）
    fn tied(&self, k: K) -> impl Iterator<Item = K> + '_ {
        self.partners(k).filter(|_| self.linked)
    }

    fn change(&self, k: K, after: Rational, stop: Option<LengthStop>) -> LengthChange {
        let c = self.clip(k);
        LengthChange { clip_id: c.id.clone(), before: c.duration, after, stop: stop.filter(|_| after != self.by.of(c.duration)), speed: None }
    }

    /// 終わりを動かす（`ripple` なら後ろのクリップをずらし、そうでなければ次のクリップの手前まで）。
    /// `fit` なら、速度のあるクリップは素材の範囲をそのままにして、速度で長さを合わせる
    ///
    /// 短くすると、後ろのリンクした組の音が前の音に当たって映像とずれるときは、当たる所までしか短くしない
    fn tails(&self, ripple: bool, fit: bool) -> LengthPlan {
        let mut keep = HashMap::new();
        for _ in 0..16 {
            let (out, short) = self.tails_once(ripple, fit, &keep);
            if short.is_empty() {
                return out;
            }
            for (k, v) in short {
                let e = keep.entry(k).or_insert(Rational::ZERO);
                *e = *e + v;
            }
        }
        self.tails_once(ripple, fit, &keep).0
    }

    /// `tails` の 1 回分。`keep` は、頼まれた長さより長く残す量。返すのは、まだ足りない量も
    fn tails_once(&self, ripple: bool, fit: bool, keep: &HashMap<K, Rational>) -> (LengthPlan, BTreeMap<K, Rational>) {
        let mut out = LengthPlan::default();
        let own: HashSet<K> = self.targets.iter().copied().collect();
        // 選んだ音声の、終わりの時刻 → クリップ
        let mut ends: BTreeMap<Rational, Vec<K>> = BTreeMap::new();
        for &k in &self.extra {
            ends.entry(self.clip(k).end()).or_default().push(k);
        }
        let mut g = Grow::default();
        for &k in &self.targets {
            let c = self.clip(k);
            let fits = fit && speed_applies(self.p, c);
            // リンクした相手の終わりがずれていても（J カット・L カット）、どちらの終わりも相手の次のクリップの中までなら一緒に動かす。
            // その先まで続くもの（最初のカットとリンクしたままの、1 本の長い音声など）は動かさない
            let before_next = |k: K, at: Rational| self.next(k).is_none_or(|n| at < self.clip(n).end());
            // 速度を変えるときは頭も同じように: どちらの頭も、相手の前のクリップの中まで
            let after_prev = |k: K, at: Rational| self.prev(k).is_none_or(|q| at > self.clip(q).start);
            let near = |x: K| {
                let o = self.clip(x);
                (o.end() == c.end() || (o.end() > c.start && c.end() > o.start && before_next(k, o.end()) && before_next(x, c.end())))
                    && (!fits || o.start == c.start || (after_prev(k, o.start) && after_prev(x, c.start)))
            };
            let mut group = vec![k];
            let even = ends.get(&c.end()).into_iter().flatten().copied().filter(|&x| !fits || self.clip(x).start == c.start);
            for x in self.tied(k).filter(|&x| near(x)).chain(even) {
                if !own.contains(&x) && !g.with.contains_key(&x) && !group.contains(&x) {
                    group.push(x);
                }
            }
            if !fits {
                // 同じトラックにリンクした相手がいくつもあるとき（途中で切った音声など）は、終わりが映像の終わりに一番近い
                // 1 つだけ。前のものの終わりは、映像の終わりとは関係のない切れ目
                let off = |x: K| {
                    let d = self.clip(x).end() - c.end();
                    (if d.is_negative() { -d } else { d }, std::cmp::Reverse(x.1))
                };
                let all = group.clone();
                group.retain(|&x| x == k || all[1..].iter().filter(|y| y.0 == x.0).all(|&y| off(x) <= off(y)));
            }
            g.with.extend(group[1..].iter().map(|&x| (x, k)));
            let want = self.by.of(c.duration).max(self.frame);
            let (mut d, mut stop) = (want - c.duration, (want != self.by.of(c.duration)).then_some(LengthStop::OneFrame));
            if let Some(v) = keep.get(&k).filter(|_| d.is_negative()) {
                (d, stop) = ((self.up(c.duration + d + *v) - c.duration).min(Rational::ZERO), Some(LengthStop::Neighbor));
            }
            // 頭も終わりも同じなら同じ長さ。速度を変えるときにずれているものは、倍率をかけた長さで、当たる所はあとで切る
            let same = |x: K| self.clip(x).start == c.start && self.clip(x).end() == c.end();
            let has_speed = |x: K| speed_applies(self.p, self.clip(x));
            for &x in &group {
                let o = self.clip(x);
                let mut limit = |room: Rational, why: LengthStop| {
                    let room = room.max(Rational::ZERO);
                    if d > room {
                        (d, stop) = (room, Some(why));
                    }
                };
                if fits {
                    if has_speed(x) {
                        limit(c.duration * o.speed / SPEED_MIN - c.duration, LengthStop::Speed);
                    }
                } else if let Some(len) = self.p.clip_source_len(o) {
                    limit(source_limit(o, false, len) - o.end(), LengthStop::Source);
                }
                if let Some(n) = self.next(x).filter(|_| !ripple && (!fits || same(x))) {
                    limit(self.clip(n).start - o.end(), LengthStop::Neighbor);
                }
                let least = self.frame.min(o.duration) - o.duration;
                if d < least && (!fits || same(x)) {
                    (d, stop) = (least, Some(LengthStop::OneFrame));
                }
            }
            // 止まった所がフレームの途中なら、その手前のフレームの区切りまで（今より短くはしない）
            if d > Rational::ZERO && stop.is_some_and(|w| w != LengthStop::OneFrame) {
                d = (self.down(c.duration + d) - c.duration).max(Rational::ZERO);
            }
            // 速くする限り（これより短くできない。今より長くはしない）
            if let Some(v) = group.iter().filter(|&&x| fits && has_speed(x)).map(|&x| self.clip(x).speed).max() {
                let least = (self.up(c.duration * v / SPEED_MAX) - c.duration).min(Rational::ZERO);
                if d < least {
                    (d, stop) = (least, Some(LengthStop::Speed));
                }
            }
            let ratio = (c.duration + d) / c.duration;
            let mut done = self.change(k, c.duration + d, stop);
            done.speed = fits.then(|| (c.speed, c.speed / ratio));
            out.targets.push(done);
            for x in group {
                let o = self.clip(x);
                g.tail.insert(x, if same(x) || !fits { d } else { o.duration * ratio - o.duration });
                if fits && ratio != Rational::ONE {
                    g.speed.insert(x, if has_speed(x) { o.speed / ratio } else { o.speed });
                    if !same(x) {
                        g.loose.insert(x, (o.start - c.start) * (ratio - Rational::ONE));
                    }
                }
            }
        }
        out.left = self.extra.iter().filter(|x| !g.with.contains_key(x)).count();
        let short = self.settle(&g, ripple, &mut out);
        (out, short)
    }

    /// 変えるクリップを全部、速度 `speed` にする（`Command::SetClipSpeed`）。リンクした映像と音声は、映像の頭を動かさずに合わせる
    fn speeds(&self, speed: Rational, ripple: bool) -> LengthPlan {
        let (mut out, mut g) = (LengthPlan::default(), Grow::default());
        let mut extra: Vec<K> = self.extra.iter().copied().collect();
        extra.sort();
        let all: Vec<K> = self.targets.iter().copied().chain(extra).collect();
        for &k in &all {
            if g.tail.contains_key(&k) {
                continue;
            }
            let c = self.clip(k);
            let ratio = c.speed / speed;
            // 終わりが動く量: 素材の中の長さが同じになる長さ（フレームに丸める。1 フレームより短くしない）。ずらさないなら次のクリップの手前まで
            let tail = |x: K| {
                let o = self.clip(x);
                let mut len = if o.speed == speed { o.duration } else { self.nearest(o.source_duration() / speed).max(self.frame) };
                if let Some(n) = self.next(x).filter(|_| !ripple) {
                    len = len.min(self.clip(n).start - o.start);
                }
                len - o.duration
            };
            let after = c.duration + tail(k);
            let mut done = self.change(k, after, (after < self.nearest(c.duration * ratio)).then_some(LengthStop::Neighbor));
            done.speed = Some((c.speed, speed));
            out.targets.push(done);
            // 一緒に合わせるもの: 同じ速度で時間が重なっている、リンクした相手（わざとずらしてあれば、中身のずれはそのまま）
            let mates = self.partners(k).filter(|x| all.contains(x) && !g.tail.contains_key(x));
            let mates: Vec<K> = mates.filter(|&x| self.clip(x).speed == c.speed && self.clip(x).start < c.end() && c.start < self.clip(x).end()).collect();
            g.tail.insert(k, tail(k));
            for x in mates {
                let o = self.clip(x);
                g.with.insert(x, k);
                if ratio != Rational::ONE && (o.start, o.end()) != (c.start, c.end()) {
                    g.tail.insert(x, o.duration * ratio - o.duration);
                    g.loose.insert(x, (o.start - c.start) * (ratio - Rational::ONE));
                } else {
                    g.tail.insert(x, tail(x));
                }
            }
        }
        g.speed = all.iter().filter(|&&k| self.clip(k).speed != speed).map(|&k| (k, speed)).collect();
        // 後ろのリンクした組の音が前の音に当たるときは、当たる所までしか詰めない（速度は頼まれたとおりなので、隙間が残る）
        for _ in 0..16 {
            let mut now = out.clone();
            let short = self.settle(&g, ripple, &mut now);
            if short.is_empty() {
                now.gaps = g.slack.len();
                return now;
            }
            for (k, v) in short {
                let e = g.slack.entry(k).or_insert(Rational::ZERO);
                *e = *e + v;
            }
        }
        self.settle(&g, ripple, &mut out);
        out
    }

    /// 変わり方 `g` から、後ろのクリップをずらす量（`ripple`）と、変わるクリップの位置・長さ・素材の範囲を決める。
    /// 返すのは、リンクした映像と音声を同じだけずらすのに足りない量（長さを決めたクリップ → これだけ短くしすぎ）
    fn settle(&self, g: &Grow, ripple: bool, out: &mut LengthPlan) -> BTreeMap<K, Rational> {
        let mut short: BTreeMap<K, Rational> = BTreeMap::new();
        let of = |m: &HashMap<K, Rational>, k: K| m.get(&k).copied().unwrap_or_default();
        // ずらす量
        let mut shift: HashMap<K, Rational> = HashMap::new();
        if ripple {
            // トラックごとの、長さを決めたクリップ（ほかと一緒に変わるものは除く）と、一緒に変わるもの: (決めたクリップ, トラック) → クリップ
            let mut leads: BTreeMap<usize, Vec<K>> = BTreeMap::new();
            for k in g.tail.keys().filter(|k| !g.with.contains_key(k)) {
                leads.entry(k.0).or_default().push(*k);
            }
            // 同じトラックにいくつもあれば、一番後ろのもの
            let mut mates: HashMap<(K, usize), K> = HashMap::new();
            for (&x, &k) in &g.with {
                let m = mates.entry((k, x.0)).or_insert(x);
                *m = (*m).max(x);
            }
            let by = |k: K| of(&g.tail, k) + of(&g.slack, k);
            let event = |x: K, k: K| {
                let c = self.clip(x);
                // 映像とずれている音声は、映像の頭を動かさずに、映像と同じ倍率で縮む・伸びる
                let scale = g.speed.get(&x).map(|v| if g.loose.contains_key(&x) { (self.clip(k).start, c.speed / *v) } else { (c.start, (c.duration + of(&g.tail, x)) / c.duration) });
                LengthShift { at: c.end(), by: by(k), scaled_from: scale.map(|_| c.start), scale }
            };
            // トラックごとの、長さが変わる所。一緒に変わるものは、合わせる相手と同じだけ後ろをずらす
            let mut events: BTreeMap<usize, Vec<LengthShift>> = leads.iter().map(|(t, v)| (*t, v.iter().map(|&k| event(k, k)).collect())).collect();
            for (&x, &k) in g.with.iter().filter(|(x, _)| leads.contains_key(&x.0)) {
                events.get_mut(&x.0).unwrap().push(event(x, k));
            }
            let sum = |v: &[LengthShift], at: Rational| v.iter().filter(|e| e.at <= at).fold(Rational::ZERO, |a, e| a + e.by);
            let plain: Vec<usize> = leads.keys().copied().filter(|t| !g.with.keys().any(|x| x.0 == *t)).collect();
            for &t in &plain {
                for (i, c) in self.tracks[t].1.iter().enumerate() {
                    shift.insert((t, i), sum(&events[&t], c.start));
                }
            }
            // ほかのトラック: 一緒に長さが変わるクリップか、ずれるクリップとリンクしたクリップがあれば、同じようにずらす
            let mut pair: HashMap<K, K> = g.with.clone();
            let mut lead: BTreeMap<usize, usize> = BTreeMap::new();
            for (x, k) in g.with.iter().filter(|(x, _)| !leads.contains_key(&x.0)) {
                let e = lead.entry(x.0).or_insert(k.0);
                *e = (*e).min(k.0);
            }
            for &t in &plain {
                for i in 0..self.tracks[t].1.len() {
                    for x in self.tied((t, i)).filter(|x| !leads.contains_key(&x.0)) {
                        pair.entry(x).or_insert((t, i));
                        if shift[&(t, i)] != Rational::ZERO {
                            lead.entry(x.0).or_insert(t);
                        }
                    }
                }
            }
            for (&t, from) in &lead {
                // 一緒に変わるものがないトラックでは、中身は縮まずに、後ろだけがずれる
                let of_lead = |&k: &K| mates.get(&(k, t)).map_or_else(|| LengthShift { scaled_from: None, scale: None, ..event(k, k) }, |&x| event(x, k));
                events.insert(t, leads[from].iter().map(of_lead).collect());
            }
            // 合わせる相手のトラックが先になる順（映像が先）
            let mut rest: Vec<usize> = events.keys().copied().filter(|t| !plain.contains(t)).collect();
            rest.sort_by_key(|&t| (self.tracks[t].2 != TrackKind::Video, t));
            for t in rest {
                let (mut end, mut late) = (Rational::ZERO, Rational::ZERO);
                for (i, c) in self.tracks[t].1.iter().enumerate() {
                    let k = (t, i);
                    let mate = pair.get(&k).copied();
                    let d = mate.and_then(|x| shift.get(&x)).copied().unwrap_or_else(|| sum(&events[&t], c.start));
                    // 映像と合わせて置くもの（当たる所はあとで切るので、後ろのクリップを押さない）
                    if g.loose.contains_key(&k) {
                        shift.insert(k, d);
                        continue;
                    }
                    // 前のクリップと重なるなら、その終わりまで
                    let want = c.start + d;
                    let at = want.max(end);
                    // リンクした相手と同じだけ動かせない: すぐ前で短くなったクリップを、足りない分だけ短くしない
                    if let Some(x) = mate.filter(|_| at > want + late) {
                        let from = self.clip(x).start;
                        let lead = leads.values().flatten().copied().filter(|&l| by(l).is_negative() && self.clip(l).end() <= from).max_by_key(|&l| (self.clip(l).end(), l));
                        if let Some(l) = lead {
                            let v = self.up(at - want - late).min(-by(l));
                            let e = short.entry(l).or_insert(v);
                            *e = (*e).max(v);
                            late = at - want;
                        }
                    }
                    shift.insert(k, at - c.start);
                    end = at + c.duration + of(&g.tail, k);
                }
            }
            out.shifts = events
                .into_iter()
                .map(|(t, mut v)| {
                    v.retain(|e| e.by != Rational::ZERO);
                    v.sort();
                    (self.tracks[t].0.to_string(), v)
                })
                .collect();
        }
        // ずらしたあとの (頭, 終わり)
        let place = |k: K| {
            let c = self.clip(k);
            let a = c.start + of(&shift, k) + g.loose.get(&k).copied().unwrap_or_default();
            (a, a + c.duration + of(&g.tail, k))
        };
        // 速度を変えたあとのクリップ（前後のクリップに当たる所を切る前）
        let changed = |k: K| {
            let mut x = self.clip(k).clone();
            let (a, b) = place(k);
            let top = x.source_end();
            (x.start, x.duration, x.speed) = (a, b - a, g.speed[&k]);
            if x.reverse && !x.freeze {
                // 逆再生は範囲の後ろから映すので、頭に映る所 (範囲の終わり) を変えずに、範囲の頭を合わせる
                x.source_in = (top - x.duration * x.speed).max(Rational::ZERO);
            }
            x
        };
        // 素材に `t` の所があるか（端を 1 フレームまで伸ばすとき。逆再生は内側にだけ動かす）
        let has = |x: &Clip, t: Rational| !x.reverse && x.local_time(t) >= Rational::ZERO && self.p.clip_source_len(x).is_none_or(|l| x.local_time(t) <= l);
        // 映像とずれている音声の端は、近いフレームの区切りに（素材が足りなければ内側の）
        let round = |(&k, &off): (&K, &Rational)| {
            let x = changed(k);
            let near = |t: Rational| Some(self.nearest(t)).filter(|&n| has(&x, n));
            let a = if off == Rational::ZERO { x.start } else { near(x.start).unwrap_or_else(|| self.up(x.start)).max(Rational::ZERO) };
            (k, (a, near(x.end()).unwrap_or_else(|| self.down(x.end()))))
        };
        let mut cut: BTreeMap<K, (Rational, Rational)> = g.loose.iter().map(round).collect();
        // 映像と合う位置のまま、前後のクリップに当たる所を切る。接していたクリップとは、丸めた分だけ離れないように
        let close = |d: Rational| d > Rational::ZERO && d <= self.frame;
        for &k in g.loose.keys() {
            let (x, c, (mut a, mut b)) = (changed(k), self.clip(k), cut[&k]);
            if let Some(q) = self.prev(k) {
                let e = cut.get(&q).copied().unwrap_or_else(|| place(q)).1;
                a = if self.clip(q).end() == c.start && close(a - e) && has(&x, e) { e } else { a.max(e) };
            }
            if let Some(n) = self.next(k) {
                let h = cut.get(&n).copied().unwrap_or_else(|| place(n)).0;
                b = if self.clip(n).start == c.end() && close(h - b) && has(&x, h) { h } else { b.min(h) };
            }
            cut.insert(k, (a, b));
        }
        out.hidden = cut.iter().filter(|(_, (a, b))| b <= a).map(|(k, _)| self.clip(*k).id.clone()).collect();
        let ids: std::collections::BTreeSet<K> = g.tail.keys().chain(shift.keys()).copied().collect();
        for k in ids {
            let c = self.clip(k);
            let (a, b) = place(k);
            if g.speed.contains_key(&k) {
                let x = changed(k);
                out.speeds.push(LengthSpeed { clip_id: x.id.clone(), speed: x.speed, start: x.start, source_in: x.source_in, duration: x.duration });
                let (ca, cb) = cut.get(&k).copied().unwrap_or((a, b));
                out.moves.push(ends_trim(&x, (ca != a).then(|| ca - a), (cb != b).then(|| cb - b)));
                continue;
            }
            let d = of(&g.tail, k);
            if d != Rational::ZERO || a != c.start {
                let mut t = ends_trim(c, None, (d != Rational::ZERO).then_some(d));
                t.start = Some(a);
                out.moves.push(t);
            }
        }
        short
    }

    /// 境目だけを動かす。選んだクリップのうち接しているものどうしの並びごとに、先頭の頭はそのままで、境目を長さの分だけ順に置く。
    /// 並びの最後の終わりは、接している次のクリップの頭と一緒に動く（次のクリップの終わりは動かない）
    fn roll(&self) -> LengthPlan {
        let mut out = LengthPlan::default();
        let own: HashSet<K> = self.targets.iter().copied().collect();
        let mut used: HashSet<K> = HashSet::new();
        // 選んだ音声の、頭・終わりの時刻 → クリップ
        let (mut heads, mut tails): (BTreeMap<Rational, Vec<K>>, BTreeMap<Rational, Vec<K>>) = Default::default();
        for &k in &self.extra {
            heads.entry(self.clip(k).start).or_default().push(k);
            tails.entry(self.clip(k).end()).or_default().push(k);
        }
        // クリップの新しい (頭, 終わり)
        let mut now: BTreeMap<K, (Rational, Rational)> = BTreeMap::new();
        let mut i = 0;
        while i < self.targets.len() {
            let mut run = vec![self.targets[i]];
            while let Some(n) = self.next(run[run.len() - 1]).filter(|n| own.contains(n) && self.clip(*n).start == self.clip(run[run.len() - 1]).end()) {
                run.push(n);
            }
            i += run.len();
            let base = self.clip(run[0]).start;
            // 境目 m（1 から）の時刻 = base + m * x + fixed[m]。x は決める長さ（足すときは足す量）
            let mut fixed = vec![Rational::ZERO];
            for &k in &run {
                let add = if matches!(self.by, LengthBy::Add(_)) { self.clip(k).duration } else { Rational::ZERO };
                fixed.push(fixed[fixed.len() - 1] + add);
            }
            // 境目と一緒に動く端: (頭の境目, 終わりの境目)。リンクした相手・選んだ音声の、同じ時刻の端も
            let mut ends: BTreeMap<K, (Option<usize>, Option<usize>)> = BTreeMap::new();
            for (n, &k) in run.iter().enumerate() {
                let m = n + 1;
                let at = self.clip(k).end();
                let right = self.next(k).filter(|&r| self.clip(r).start == at);
                ends.entry(k).or_default().1 = Some(m);
                for x in self.tied(k).filter(|&x| self.clip(x).end() == at).chain(tails.get(&at).into_iter().flatten().copied()) {
                    ends.entry(x).or_default().1 = Some(m);
                    used.insert(x);
                }
                if let Some(r) = right {
                    ends.entry(r).or_default().0 = Some(m);
                    for x in self.tied(r).filter(|&x| self.clip(x).start == at).chain(heads.get(&at).into_iter().flatten().copied()) {
                        ends.entry(x).or_default().0 = Some(m);
                        used.insert(x);
                    }
                }
            }
            // どの端も限りの内側に収まる x の範囲（フレーム）
            let (mut lo, mut hi): ((i64, LengthStop), (i64, LengthStop)) = ((i64::MIN, LengthStop::OneFrame), (i64::MAX, LengthStop::Neighbor));
            // n * x <= v（`upper`）か n * x >= v
            let mut limit = |n: i64, v: Rational, upper: bool, why: LengthStop| {
                let (n, v, upper) = if n < 0 { (-n, -v, !upper) } else { (n, v, upper) };
                if n == 0 {
                    return;
                }
                let q = v / Rational::integer(n);
                if upper {
                    let f = q.to_frames_floor(self.fps);
                    if f < hi.0 {
                        hi = (f, why);
                    }
                } else {
                    let f = -(-q).to_frames_floor(self.fps);
                    if f > lo.0 {
                        lo = (f, why);
                    }
                }
            };
            // 端の時刻 = n * x + v
            let line = |m: Option<usize>, still: Rational| m.map_or((0, still), |m| (m as i64, base + fixed[m]));
            for (&k, &(h, t)) in &ends {
                let c = self.clip(k);
                let ((hn, hv), (tn, tv)) = (line(h, c.start), line(t, c.end()));
                let why = if own.contains(&k) { LengthStop::OneFrame } else { LengthStop::Neighbor };
                limit(tn - hn, self.frame.min(c.duration) + hv - tv, false, why);
                let len = self.p.clip_source_len(c);
                if t.is_some() {
                    if let Some(len) = len {
                        limit(tn, source_limit(c, false, len) - tv, true, LengthStop::Source);
                    }
                    // 一緒に動かない次のクリップの手前まで
                    if let Some(n) = self.next(k).filter(|n| ends.get(n).is_none_or(|e| e.0.is_none())) {
                        limit(tn, self.clip(n).start - tv, true, LengthStop::Neighbor);
                    }
                }
                if h.is_some() {
                    if let Some(len) = len {
                        limit(hn, source_limit(c, true, len) - hv, false, LengthStop::Source);
                    }
                    if let Some(q) = k.1.checked_sub(1).map(|i| (k.0, i)).filter(|q| ends.get(q).is_none_or(|e| e.1.is_none())) {
                        limit(hn, self.clip(q).end() - hv, false, LengthStop::Neighbor);
                    }
                }
            }
            let want = match self.by {
                LengthBy::To(v) | LengthBy::Add(v) => v.to_frames_round(self.fps),
            };
            // どうしても収まらなければ（ばらばらの素材の並びなど）、この並びは変えない
            let (x, stop) = if lo.0 > hi.0 {
                (None, Some(hi.1))
            } else if want > hi.0 {
                (Some(hi.0), Some(hi.1))
            } else if want < lo.0 {
                (Some(lo.0), Some(lo.1))
            } else {
                (Some(want), None)
            };
            let x = x.map(|x| Rational::from_frames(x, self.fps));
            for &k in &run {
                let d = self.clip(k).duration;
                let after = match (x, self.by) {
                    (Some(x), LengthBy::To(_)) => x,
                    (Some(x), LengthBy::Add(_)) => d + x,
                    (None, _) => d,
                };
                out.targets.push(self.change(k, after, stop));
            }
            if let Some(x) = x {
                for (k, (h, t)) in ends {
                    let c = self.clip(k);
                    let at = |m: usize| base + Rational::integer(m as i64) * x + fixed[m];
                    let e = now.entry(k).or_insert((c.start, c.end()));
                    e.0 = h.map_or(e.0, at);
                    e.1 = t.map_or(e.1, at);
                }
            }
        }
        out.left = self.extra.iter().filter(|x| !used.contains(x)).count();
        for (k, (a, b)) in now {
            let c = self.clip(k);
            if (a, b) != (c.start, c.end()) {
                out.moves.push(ends_trim(c, (a != c.start).then(|| a - c.start), (b != c.end()).then(|| b - c.end())));
            }
        }
        out
    }
}

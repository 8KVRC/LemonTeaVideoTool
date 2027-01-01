//! 弾いて録ったペダル・ピッチベンド・つまみの動きを、クリップの値の動きに残す。2 段で行う。
//!
//! 1. 手の動きだけの列（`Hand`）にする（`gather`・`join`）。くり返したときは、回ごとに順に合わせる。前の回の動きは、録っている間は鳴らないので、
//!    弾いた意図が残るように:
//!    - ペダルは、どれかの回で踏んでいれば、踏んでいる。ただし、すぐに踏み直したすき間（踏み替え）は、あとの回のとおりに離す（埋まると、和音が濁る）
//!    - ベンド・押し込みは、曲げている（押している）間が、あとの回のものになる
//!    - つまみは、動かし始めてから止めるまでが、あとの回のものになる。触らなければ、前の回のまま
//!    - クリップにはじめて音符を入れるより前の回は、試しに動かしただけなので、入れない
//! 2. それを、前からの曲線に重ねる（`lay`）。前からの曲線は、録っている間も鳴っているので、聞こえたとおりに、あとから動いた方を残す。
//!    ただし、踏んでいる・曲げている間と、つまみを続けて動かしている間は、手のものだけにする
//!
//! 録った範囲（くり返しの終わり・止めた所・クリップの終わりまで）を出たら、前からの曲線の値に戻して、録っていない所は変えない。踏んだまま止めたときは、
//! 後ろに音符がなければ、最後の音の余韻を切らないように、小節の終わりまで伸ばす。
//!
//! 値は、次に送るまで、クリップの外でも効き続けるので、「前からの曲線」は、同じトラックのほかのクリップのものも合わせて見る。

use super::{LEAST, Run};
use crate::roll::LANES;
use crate::view::Cx;
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::model::{Point, Shape, Track, cut_points, value_at};
use lemonteavideo_song::{Clip, Op, Tick, TimeMap};
use std::collections::BTreeSet;

/// つまみを止めていても・ペダルを離していても、これより短ければ（秒）、ひとまとまりの動き
const PAUSE: f64 = 0.5;

/// 手で動かしたもの（数え続けた秒、クリップの中の時刻、値）
type Move = (f64, Tick, f64);

/// 手の動きだけの列: クリップの中の時刻と、値。None は、手を離れて、前からの曲線の値に戻る所
type Hand = Vec<(Tick, Option<f64>)>;

/// 動きの種類
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    /// 踏むか離すか（64 から、踏んでいる）
    Pedal,
    /// 離すと 0 に戻る（ピッチベンド・押し込み）
    Spring,
    /// 置いた所のまま
    Knob,
}

/// 種類と、触っていないときの値。音色などに割り当てて使うつまみは、はじめの値が分からないので None
fn sort(name: &str) -> (Sort, Option<f64>) {
    match name {
        "cc64" | "cc66" | "cc67" | "cc69" => (Sort::Pedal, Some(0.0)),
        "bend" | "pressure" => (Sort::Spring, Some(0.0)),
        _ => (Sort::Knob, LANES.iter().find(|l| l.0 == name).map(|l| l.4)),
    }
}

impl Run {
    /// ペダルで伸びている最後の音が、クリップの終わりで切れないように、離した小節の終わりまで伸ばす。後ろに続くクリップがあれば、その前までにして、
    /// 続きのペダルは、そのクリップに残す（`rests`）
    pub(super) fn ring(&mut self, cx: &mut Cx, map: &TimeMap) {
        let song = cx.doc.song().clone();
        let Some(track) = song.track(&self.track) else { return };
        let list = self.moves.get("cc64").map_or(&[][..], |l| l);
        let mut clips = Vec::new();
        for c in &track.clips {
            let (Some(n), Some(passes)) = (c.as_notes(), self.passes.get(&c.id)) else { continue };
            let end = c.end(map);
            // 縮めて隠した音符が、鳴り出さないように
            let hidden = n.list.iter().filter(|x| x.at >= n.len).map(|x| c.at + x.at);
            // 後ろに続くクリップ（もう重なっているものも）
            let after = || track.clips.iter().filter(|o| o.id != c.id && o.end(map) > end);
            let room = after().map(|o| o.at.max(end)).chain(hidden).min().unwrap_or(Tick::MAX);
            let mut to = end;
            for &(_, off) in passes.values() {
                let i = list.partition_point(|m| m.0 <= off);
                // （回の終わりで切った音が、次の回のものにならないように、少し手前で）
                let x = off - 1e-6;
                let up = match list[..i].last() {
                    Some(m) if m.1 >= 64.0 => list[i..].iter().find(|m| m.1 < 64.0).map_or(f64::INFINITY, |m| m.0),
                    _ => off,
                };
                let t = map.tick(self.place(x).1 + up.min(self.lin).min(self.close(x)) - x).round() as Tick;
                let (bar, next) = map.bar_of(t);
                if t > end {
                    to = to.max(if bar == t { t } else { next }.min(room));
                    // 踏んだあとに、前からの曲線が離していれば、もう鳴っていない
                    let foot = list[..i].last().filter(|m| m.0.is_finite() && self.place(m.0).0 == self.place(x).0).map_or(Tick::MIN, |m| map.tick(self.place(m.0).1).round() as Tick);
                    let said = track.clips.iter().filter(|c| !c.mute).filter_map(|c| sent(c, c.as_notes()?.controls.get("cc64")?, end)).max_by_key(|s| s.0);
                    if said.is_some_and(|(at, v)| v < 64.0 && at > foot) {
                        continue;
                    }
                    // 弾いていないクリップ（弾いたものには、そのペダルも残る）
                    for o in after().filter(|o| o.at < t && !o.mute && o.as_notes().is_some_and(|n| n.cycle.is_none()) && !self.passes.contains_key(&o.id)) {
                        let r = self.rests.entry(o.id.clone()).or_insert((end, t));
                        *r = (end.min(r.0), t.max(r.1));
                    }
                }
            }
            if to > end {
                clips.push(ClipChange { id: c.id.clone(), len: Some(to - c.at), ..Default::default() });
            }
        }
        if !clips.is_empty() {
            self.edit(cx, vec![Op::SetClips { clips }]);
        }
    }

    /// ペダルなどの動きを、音符を入れたクリップに残す
    pub(super) fn keep_moves(&mut self, cx: &mut Cx, map: &TimeMap) {
        let song = cx.doc.song().clone();
        let Some(track) = song.track(&self.track) else { return };
        let mut ops = Vec::new();
        for (name, list) in &self.moves {
            let (sort, calm) = sort(name);
            // 音色などに割り当てたつまみを、録り始める前に触っただけなら、音作りで、演奏ではない
            if calm.is_none() && list.iter().all(|m| m.0 == f64::NEG_INFINITY) {
                continue;
            }
            let old = track.clips.iter().filter(|c| !c.mute).filter_map(|c| Some((&**c, c.as_notes()?.controls.get(name)?.as_slice()))).collect();
            let moved = list.iter().filter(|m| m.0 >= self.start).map(|m| self.place(m.0).0).collect();
            let mut lay = Lay { run: self, map, track, name, sort, calm, list, moved, old, hands: Vec::new() };
            lay.hands = track.clips.iter().filter_map(|c| Some((&**c, lay.gather(c)?))).collect();
            for (c, hand) in &lay.hands {
                let points = lay.lay(c, hand);
                if points != lay.old(c) {
                    ops.push(Op::SetControl { clip: c.id.clone(), control: name.clone(), points });
                }
            }
        }
        if !ops.is_empty() {
            self.edit(cx, ops);
        }
    }
}

/// 1 つの動き（ペダルなど）を残していく途中
struct Lay<'a> {
    run: &'a Run,
    map: &'a TimeMap,
    track: &'a Track,
    name: &'a str,
    sort: Sort,
    calm: Option<f64>,
    /// 手の動き（数え続けた秒, 値。時刻の順）と、動かした回
    list: &'a [(f64, f64)],
    moved: BTreeSet<u32>,
    /// 前からの曲線・手の動きのあるクリップと、その中身
    old: Vec<(&'a Clip, &'a [Point])>,
    hands: Vec<(&'a Clip, Hand)>,
}

impl Lay<'_> {
    fn old(&self, c: &Clip) -> &[Point] {
        self.old.iter().find(|o| o.0.id == c.id).map_or(&[], |o| o.1)
    }

    /// ペダルを離している・曲げていない
    fn up(&self, v: f64) -> bool {
        if self.sort == Sort::Pedal { v < 64.0 } else { v == 0.0 }
    }

    fn tick(&self, secs: f64) -> Tick {
        self.map.tick(secs).round() as Tick
    }

    /// 曲の時刻 `t` の、`k` 回目の秒（数え続けた秒）
    fn secs(&self, k: u32, t: Tick) -> f64 {
        self.map.secs(t as f64) + k as f64 * self.run.cycle.map_or(0.0, |(a, b)| b - a)
    }

    /// 前からの曲線が、曲の `t` までに最後に送った時刻と値
    fn said(&self, t: Tick) -> Option<(Tick, f64)> {
        self.old.iter().filter_map(|(c, p)| sent(c, p, t)).max_by_key(|x| x.0)
    }

    /// `k` 回目に曲の `t` に来たとき、`x` に手で動かした値が、まだ効いているか（あとから曲の値が届いていれば、効いているのは、そちら）
    fn live(&self, k: u32, t: Tick, x: f64) -> bool {
        let r = self.run;
        let head = self.tick(r.start);
        let open = self.secs(k, head);
        match self.said(t) {
            Some((s, _)) if k == 0 || s >= head => x > self.secs(k, s).max(if k == 0 { r.flow } else { open }),
            // くり返しの頭に戻ると、曲の値に戻る。値が変わらなければ送られないので、前の回の終わりに効いていれば、手のもの（ペダルは、いつも戻る）
            s => k == 0 || x > open || {
                let e = r.cycle.and_then(|(_, b)| self.said(self.tick(b) - 1));
                let held = e.is_none_or(|(t, _)| x > if t < head { self.secs(0, t).max(r.flow) } else { self.secs(k - 1, t) });
                held && e.map(|e| e.1) == s.map(|s| s.1) && (self.name != "cc64" || e.is_none())
            },
        }
    }

    /// クリップ `c` の終わりまでに、`stop` より後ろで鳴る音符のうち、はじめのものの頭（`stop` をまたいで鳴っていれば `stop`）
    fn next(&self, stop: Tick, end: Tick) -> Option<Tick> {
        let later = self.track.clips.iter().filter(|o| !o.mute && o.at < end && o.end(self.map) > stop);
        later.filter_map(|o| Some((o.at, o.as_notes()?))).flat_map(|(at, n)| n.played().map(move |(a, len, _)| (at + a, at + a + len))).filter(|n| n.1 > stop + LEAST && n.0 < end).map(|n| n.0.max(stop)).min()
    }

    /// 録った範囲が `stop` で終わるとき、手を離れて、元の値に戻す所（None なら、戻さない）
    fn leave(&self, c: &Clip, stop: Tick, m: &Hand) -> Option<Tick> {
        let end = c.end(self.map);
        if self.sort == Sort::Knob && self.name != "cc1" {
            // 最後の音の余韻の途中で、大きさなどが変わらないように、次に鳴る音符の頭で。後ろに音符がなければ、戻さない（つまみを置いたまま、続きを録れるように）。
            // （前からの値も、はじめの値も分からなければ、戻しようがない: `lay`）
            return self.next(stop.min(end), Tick::MAX).map(|t| t.min(end));
        }
        if stop >= end || self.next(stop, end).is_some() {
            return Some(stop.min(end));
        }
        // 後ろに音符がなければ、最後の音の余韻を切らないように、小節の終わりまで（`m` と前からの曲線が、次に動く所は越えない）
        let next = self.old(c).iter().map(|p| p.at).chain(m.iter().map(|e| e.0)).map(|t| c.at + t).filter(|t| *t > stop).min();
        let bar = self.map.bar_of(stop).1;
        Some(next.map_or(bar, |t| bar.min(t - 1)).min(end).max(stop))
    }

    /// 弾いていないクリップ `c` に、前のクリップの終わりから続くペダル。足を離した所か、前からのペダルが次に動く所の前まで
    fn rest(&self, c: &Clip) -> Option<Hand> {
        let &(from, up) = self.run.rests.get(&c.id).filter(|_| self.name == "cc64")?;
        let (from, old) = ((from - c.at).max(0), self.old(c));
        let next = old.get(old.partition_point(|p| p.at <= from)).map_or(Tick::MAX, |p| p.at - 1);
        Some(vec![(from, Some(127.0)), ((up - c.at).min(next).min(c.as_notes()?.len - 1).max(from), None)])
    }

    /// クリップ `c` の、手の動きだけの列。この録りで音符を入れていなければ None
    fn gather(&self, c: &Clip) -> Option<Hand> {
        let r = self.run;
        let Some(notes) = r.passes.get(&c.id) else { return self.rest(c) };
        let first = *notes.keys().next()?;
        let passes: BTreeSet<u32> = notes.keys().chain(self.moved.range(first..)).copied().collect();
        let (last, stop) = r.place(r.lin);
        let (head, end, len) = (self.tick(r.start).max(c.at), c.end(self.map), c.as_notes()?.len);
        let mut m = Hand::new();
        for k in passes {
            // この回で録った範囲
            let stop = self.tick(r.cycle.filter(|_| k < last).map_or(stop, |x| x.1));
            let to = stop.min(end);
            if head >= to {
                continue;
            }
            let i = |t: Tick| self.list.partition_point(|m| m.0 < self.secs(k, t));
            let span = self.secs(k, 0) - self.map.secs(0.0);
            let mut hand: Vec<Move> = self.list[i(head)..i(to)].iter().map(|&(x, v)| (x, self.tick(x - span).clamp(head, to - 1) - c.at, v)).collect();
            // この回で、はじめに弾いた・動かした所
            let Some(first) = hand.first().map(|m| m.1).into_iter().chain(notes.get(&k).map(|n| n.0)).min() else { continue };
            let leave = if k < last && self.sort != Sort::Knob { Some(to) } else { self.leave(c, stop, &m) };
            // 入る前から踏んでいた・動かしていたもの。つまみは、前の回の動きがもう効いている所へは置かない（その動きの頭が、止めてある値になってしまう）
            if let Some(&(x, v)) = self.list[..i(head)].last() {
                let song = self.said(head).map(|s| s.1).or(self.calm);
                // 足も、前からの曲線も踏んでいれば、足のもの（そのあとに離したことが、残るように）
                let both = self.sort == Sort::Pedal && v >= 64.0 && song.is_some_and(|s| s >= 64.0);
                let new = self.sort != Sort::Knob || m.first().is_none_or(|e| e.0 > first);
                if both || Some(v) != song && new && self.live(k, head, x) {
                    hand.insert(0, (self.secs(k, head), head - c.at, v));
                }
            }
            m = self.join(m, hand, (to - c.at, leave.map(|t| t - c.at), len), self.old(c).is_empty());
        }
        Some(m)
    }

    /// 手の動きの列 `m` に、次の回の動き `hand` を合わせる。録った範囲の終わり・手を離れて元の値に戻す所・クリップの長さと、前からの曲線がないか
    fn join(&self, m: Hand, hand: Vec<Move>, (stop, leave, len): (Tick, Option<Tick>, Tick), bare: bool) -> Hand {
        let at = |t: Tick| m.partition_point(|e| e.0 <= t).checked_sub(1).and_then(|i| m[i].1);
        // 前の回で踏んでいる・曲げている値
        let on = |t: Tick| at(t).filter(|v| !self.up(*v));
        // `a` のあと `b` までに、前の回の動きがないか
        let clear = |a: Tick, b: Tick| m.get(m.partition_point(|e| e.0 <= a)).is_none_or(|e| e.0 > b);
        let mut out = Hand::new();
        let mut done = 0;
        let groups = split(hand, self.calm);
        for (i, g) in groups.iter().enumerate() {
            let last = i + 1 == groups.len();
            let mut pts: Vec<(Tick, f64)> = g.iter().map(|x| (x.1, x.2)).collect();
            let mut b = pts[pts.len() - 1].0;
            let mut new: Hand;
            if self.sort == Sort::Knob {
                new = pts.iter().map(|p| (p.0, Some(p.1))).collect();
                if let Some(z) = leave.map(|z| z.max(b + 1).min(len - 1)).filter(|z| last && clear(b, *z)) {
                    new.push((z, None));
                    b = z;
                }
            } else {
                let held = pts[pts.len() - 1].1 != 0.0;
                // ここより前で離しているのは、踏み替え
                let mut again = Tick::MIN;
                if self.sort == Sort::Pedal {
                    match (pts.iter().position(|p| p.1 >= 64.0), pts.iter().rposition(|p| p.1 >= 64.0)) {
                        (Some(i), Some(j)) => {
                            again = pts.get(j + 1).map_or(Tick::MAX, |p| p.0);
                            pts.drain(..i);
                        }
                        // 足を軽く乗せているだけなら、前からのペダルを変えない
                        _ if pts[0].1 != 0.0 && !bare => continue,
                        _ => {}
                    }
                }
                b = if held { leave.unwrap_or(stop).max(b + 1).min(len - 1) } else { b };
                let steps = m.iter().map(|e| e.0).filter(|t| self.sort == Sort::Pedal && *t > pts[0].0);
                let ticks: BTreeSet<Tick> = pts.iter().map(|p| p.0).chain(steps).filter(|t| *t < b).collect();
                new = Hand::new();
                for t in ticks {
                    let i = pts.partition_point(|p| p.0 <= t) - 1;
                    let v = pts[i].1;
                    let own = self.sort == Sort::Spring || v < 64.0 && t < again;
                    let v = Some(if own { v } else { on(t).map_or(v, |w| w.max(v)) });
                    // （手が動いていない所で、同じ値をもう一度送らない。間に前からの曲線が踏んだペダルを、離してしまう）
                    if pts[i].0 == t || new.last().is_none_or(|l| l.1 != v) {
                        new.push((t, v));
                    }
                }
                if held {
                    new.push((b, at(b)));
                } else {
                    // 離したまま出るなら、出る所で、元の値に
                    let free = at(b).is_none();
                    new.push((b, Some(on(b).unwrap_or(0.0))));
                    let z = stop.max(b + 1).min(len - 1);
                    if last && free && z > b && clear(b, z) {
                        new.push((z, None));
                        b = z;
                    }
                }
            }
            let j = m.partition_point(|e| e.0 < new[0].0);
            out.extend_from_slice(&m[done.min(j)..j]);
            out.append(&mut new);
            done = m.partition_point(|e| e.0 <= b);
        }
        out.extend_from_slice(&m[done..]);
        // 同じ時刻のものは、あとの方
        let mut one = Hand::with_capacity(out.len());
        for e in out {
            match one.last_mut() {
                Some(l) if l.0 == e.0 => *l = e,
                _ => one.push(e),
            }
        }
        one
    }

    /// 手の動きの列 `m` を、クリップ `c` の前からの曲線に重ねる
    fn lay(&self, c: &Clip, m: &Hand) -> Vec<Point> {
        let old = self.old(c);
        let (spring, end) = (self.sort != Sort::Knob, c.end(self.map));
        let mut out: Vec<Point> = Vec::new();
        // `old` のここから後ろは、まだ写していない。次の手までに、前からの動きが入ってよいか
        let (mut from, mut open) = (Tick::MIN, true);
        // 効いている手の時刻と値。離すのを、ほかのクリップに任せたか
        let mut mine: Option<(Tick, f64)> = None;
        let mut left = false;
        for (i, &(t, v)) in m.iter().enumerate() {
            let now = c.at + t;
            // 手のあとに、前からの曲線が動いていれば、効いているのは、そちら
            if open && mine.is_some_and(|(at, _)| self.said(now - v.is_some() as Tick).is_some_and(|s| s.0 > c.at + at)) {
                mine = None;
            }
            let free = match (v, m.get(i + 1)) {
                (Some(v), _) if spring => self.up(v),
                (Some(_), Some(&(n, Some(_)))) => self.secs(0, c.at + n) - self.secs(0, now) > PAUSE,
                _ => true,
            };
            // 重なったクリップ・すぐ後ろに続くクリップで、同じ手の値
            let near = now + (now == end - 1) as Tick;
            let on = |o: &Clip| o.id != c.id && o.at <= near && near < o.end(self.map);
            let mut others = self.hands.iter().filter(|(o, _)| on(o)).filter_map(|(o, m)| m[m.partition_point(|e| e.0 <= near - o.at).checked_sub(1)?].1);
            if spring && v.is_none_or(|v| self.up(v)) && others.any(|v| !self.up(v)) {
                // まだ踏んでいる（離すのは、そちら）
                from = if open { from } else { t + 1 };
                (open, mine, left) = (true, None, true);
                continue;
            }
            let value = match v {
                Some(v) => v,
                None if mine.is_none() => continue,
                None if !spring && others.next().is_some() => {
                    mine = None;
                    continue;
                }
                // 前からの動きが、ちょうどここにある
                None if !open && old.binary_search_by_key(&t, |p| p.at).is_ok() => {
                    (from, open, mine) = (t, true, None);
                    continue;
                }
                None => {
                    // （終わったクリップの、踏んだままのペダルは数えない）
                    let said = self.old.iter().filter(|(c, _)| !spring || now < c.end(self.map)).filter_map(|(c, p)| sent(c, p, now)).max_by_key(|x| x.0);
                    let Some(v) = said.map(|s| s.1).or(self.calm) else { continue };
                    v
                }
            };
            // 前からの値と同じで、続きもそのままなら、何も要らない
            if free && mine.is_none() && Some(value) == self.said(now).map(|s| s.1).or(self.calm) {
                continue;
            }
            if open {
                out.extend(part(old, from, t));
            }
            // （同じ値の続きは、要らない。任せた先で離しているかもしれなければ、もう一度）
            if left || out.last().is_none_or(|l| l.shape != Shape::Hold || l.value != value) {
                out.push(Point { at: t, value, shape: Shape::Hold });
            }
            (from, open, mine, left) = (t + 1, free, v.map(|v| (t, v)), false);
        }
        if open {
            out.extend(part(old, from, Tick::MAX));
        }
        out
    }
}

/// クリップ `c` の曲線 `p` が、曲の `t` までに最後に送った時刻と値。線の途中なら、送り続けている
fn sent(c: &Clip, p: &[Point], t: Tick) -> Option<(Tick, f64)> {
    let n = c.as_notes()?;
    let u = (t - c.at).min(n.len - 1);
    let one = |base: Tick, u: Tick| {
        let i = p.partition_point(|x| x.at <= u).checked_sub(1)?;
        let runs = p[i].shape != Shape::Hold && p.get(i + 1).is_some_and(|b| b.value != p[i].value);
        Some((c.at + base + if runs { u } else { p[i].at }, value_at(p, u as f64)?))
    };
    // くり返すクリップは、その回の中で（まだ送っていなければ、前の回の終わり）
    let len = n.cycle.filter(|k| (1..n.len).contains(k)).unwrap_or(n.len.max(1));
    let base = u.max(0) / len * len;
    one(base, u - base).or_else(|| one(base - len, len - 1).filter(|_| base > 0))
}

/// ひとまとまりの動きごとに分ける。触っていないときの値（`calm`。分からなければ、どこでも）で、しばらく止まった所が切れ目
fn split(hand: Vec<Move>, calm: Option<f64>) -> Vec<Vec<Move>> {
    let mut v: Vec<Vec<Move>> = Vec::new();
    for m in hand {
        let same = |l: &Move| m.0 - l.0 <= PAUSE || calm.is_some_and(|c| c != l.2);
        match v.last_mut().filter(|g| g.last().is_some_and(same)) {
            Some(g) => g.push(m),
            None => v.push(vec![m]),
        }
    }
    v
}

/// 動き `c` の、`from` から `to` の前まで。線の途中で切れる所には、点を足す（外の傾きは、元のまま）
fn part(c: &[Point], from: Tick, to: Tick) -> Vec<Point> {
    if from >= to {
        return Vec::new();
    }
    let (i, j) = (c.partition_point(|p| p.at < from), c.partition_point(|p| p.at < to));
    // `c[i - 1]` からの線を、`t` で 2 つに
    let cut = |i: usize, t: Tick| (0 < i && i < c.len() && c[i - 1].shape != Shape::Hold && c[i - 1].at < t && t < c[i].at).then(|| cut_points(&c[i - 1..=i], t));
    let head = cut(i, from).and_then(|(_, b)| b.first().map(|p| Point { at: from, ..*p }));
    let tail = cut(j, to - 1).filter(|_| to - 1 > from).and_then(|(a, _)| a.last().copied());
    let mut v: Vec<Point> = head.into_iter().chain(c[i..j].iter().copied()).chain(tail).collect();
    // 最後の点のあとは、変わらない（このあとに足す点へ、線でつながらないように）
    if let Some(p) = v.last_mut().filter(|_| j == c.len() && to < Tick::MAX) {
        p.shape = Shape::Hold;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::super::tests::run;
    use super::*;
    use crate::doc::Doc;
    use crate::midi_in::Played;
    use crate::player::{Ahead, Player};
    use lemonteavideo_media::midi::What;
    use lemonteavideo_song::{Note, Song, Source, TICKS};

    /// 拍で書いた点
    fn curve(list: &[(f64, f64)], shape: Shape) -> Vec<Point> {
        list.iter().map(|(at, value)| Point { at: (at * TICKS as f64).round() as Tick, value: *value, shape }).collect()
    }

    /// `at` 拍から `len` 拍の、前からのクリップ。`notes` 拍に短い音符がある
    fn clip(at: i64, len: i64, notes: &[i64], controls: &[(&str, Vec<Point>)]) -> Clip {
        let mut c = Clip::notes(at * TICKS, len * TICKS, notes.iter().enumerate().map(|(i, t)| Note { id: i as u32 + 1, ..Note::new(t * TICKS, TICKS / 2, 40, 90) }).collect());
        let lemonteavideo_song::Body::Notes(n) = &mut c.body else { unreachable!() };
        n.controls = controls.iter().map(|(k, p)| (k.to_string(), p.clone().into())).collect();
        c
    }

    /// `clips` のあるトラックに、`span` 秒（くり返すなら、数え続けた秒）の間だけ録る。
    /// できたクリップごとの始まり（拍）と、動き `name` の点（拍, 値）を返す。1 拍は 0.5 秒
    fn record(name: &str, clips: Vec<Clip>, cycle: Option<(f64, f64)>, span: (f64, f64), moves: &[(f64, &str, f64)], notes: &[(f64, f64)]) -> Vec<(f64, Vec<(f64, f64)>)> {
        let song = take(clips, cycle, span, moves, notes);
        let beats = |t: Tick| (t as f64 / TICKS as f64 * 1e4).round() / 1e4;
        let points = |c: &Clip| c.as_notes().unwrap().controls.get(name).map(|p| p.iter().map(|p| (beats(p.at), p.value)).collect()).unwrap_or_default();
        song.tracks[0].clips.iter().map(|c| (beats(c.at), points(c))).collect()
    }

    fn take(clips: Vec<Clip>, cycle: Option<(f64, f64)>, (start, end): (f64, f64), moves: &[(f64, &str, f64)], notes: &[(f64, f64)]) -> std::sync::Arc<Song> {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        if !clips.is_empty() {
            doc.apply(Op::AddClips { track: t.clone(), clips });
        }
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        let map = cx.doc.map();
        let time = |s: f64| (s * 1e7).round() as i64;
        let mut r = Run { track: t.clone(), start, from: start, flow: start, lin: start, seen: time(start), ..run(cycle) };
        let of = |at: f64, what: What, note: usize| Played { at: time(at), what, to: Some((t.clone(), note as u32)) };
        let mut list: Vec<Played> = moves
            .iter()
            .map(|(at, name, v)| match name.strip_prefix("cc") {
                Some(cc) => of(*at, What::Cc { cc: cc.parse().unwrap(), value: *v as u8 }, 0),
                None => of(*at, What::Bend(*v as f32), 0),
            })
            .collect();
        for (i, (a, b)) in notes.iter().enumerate() {
            let key = 60 + i as u8;
            list.extend([of(*a, What::On { key, vel: 90 }, i + 1), of(*b, What::Off { key }, i + 1)]);
        }
        list.sort_by_key(|p| p.at);
        r.follow(r.place(end).1, time(end));
        let tones = r.hear(&list);
        r.put(&mut cx, &map, tones);
        r.ring(&mut cx, &map);
        r.keep_moves(&mut cx, &map);
        cx.doc.song().clone()
    }

    /// 次の点まで変わらない、拍で書いた点
    fn hold(list: &[(f64, f64)]) -> Vec<Point> {
        curve(list, Shape::Hold)
    }

    const LOOP: Option<(f64, f64)> = Some((0.0, 4.0));
    /// クリップの、いちばん後ろの時刻（4 拍のクリップ）
    const LAST: f64 = 3.9997;

    /// 入る前から踏んでいたペダルは、クリップの頭から。0 のままのつまみは、残さない
    #[test]
    fn what_was_held_before_the_clip_counts() {
        let moves = [(0.5, "cc1", 0.0), (1.95, "cc64", 127.0), (2.5, "cc64", 0.0)];
        assert_eq!(record("cc64", vec![], None, (0.0, 4.0), &moves, &[(2.0, 2.4)]), [(4.0, vec![(0.0, 127.0), (1.0, 0.0)])]);
        assert_eq!(record("cc1", vec![], None, (0.0, 4.0), &moves, &[(2.0, 2.4)]), [(4.0, vec![])]);
        // 前からの動きが、もっと後ろにあるとき: そこまでは、足で踏んだもの
        let old = || vec![clip(8, 4, &[], &[("cc64", curve(&[(2.0, 127.0), (3.0, 0.0)], Shape::Hold))])];
        let v = record("cc64", old(), None, (2.0, 6.5), &[(3.9, "cc64", 127.0), (4.9, "cc64", 0.0)], &[(4.0, 4.2)]);
        assert_eq!(v, [(8.0, vec![(0.0, 127.0), (1.8, 0.0), (2.0, 127.0), (3.0, 0.0)])]);
    }

    /// 踏んだまま・曲げたままで終わったら、最後の音の余韻を切らないように、クリップの終わりで戻す。
    /// 止めた所より後ろに、前からの音符があれば、止めた所で
    #[test]
    fn what_is_still_held_is_let_go() {
        let moves = [(-0.1, "cc64", 127.0), (-0.1, "cc1", 0.0), (0.6, "bend", -0.5), (0.7, "cc11", 30.0), (0.8, "cc1", 90.0)];
        let of = |name: &str| record(name, vec![], None, (0.0, 1.0), &moves, &[(0.5, 0.9)]).remove(0).1;
        assert_eq!(of("cc64"), [(0.0, 127.0), (LAST, 0.0)]);
        assert_eq!(of("bend"), [(1.2, -0.5), (LAST, 0.0)]);
        assert_eq!(of("cc1"), [(1.6, 90.0), (LAST, 0.0)]);
        // はじめの値が、音源によって違うもの
        assert_eq!(of("cc11"), [(1.4, 30.0)]);
        let of = |notes: &[i64], name: &str| record(name, vec![clip(0, 16, notes, &[])], None, (0.0, 2.0), &[(1.5, name, 100.0)], &[(1.0, 1.2)]).remove(0).1;
        assert_eq!(of(&[9, 12], "cc64"), [(3.0, 100.0), (4.0, 0.0)]);
        assert_eq!(of(&[9, 12], "cc1"), [(3.0, 100.0), (4.0, 0.0)]);
        // 後ろに音符がなければ、小節の終わりまで。前からのペダルが後ろにあれば、その前まで
        assert_eq!(of(&[1, 2], "cc64"), [(3.0, 100.0), (8.0, 0.0)]);
        let old = vec![clip(0, 16, &[0], &[("cc64", hold(&[(7.0, 127.0), (9.0, 0.0)]))])];
        let v = record("cc64", old, None, (0.0, 2.5), &[(2.2, "cc64", 127.0)], &[(2.0, 2.3)]);
        assert_eq!(v, [(0.0, vec![(4.4, 127.0), (6.9997, 0.0), (7.0, 127.0), (9.0, 0.0)])]);
        // 表情・音量を下げたままなら、後ろに音符があるときだけ、はじめの値に
        let low = [(0.5, "cc11", 100.0), (0.8, "cc11", 40.0)];
        assert_eq!(record("cc11", vec![], None, (0.0, 2.5), &low, &[(0.4, 1.9)]), [(0.0, vec![(1.0, 100.0), (1.6, 40.0)])]);
        let v = record("cc11", vec![clip(32, 4, &[0], &[])], None, (0.0, 2.5), &low, &[(0.4, 1.9)]);
        assert_eq!(v[0], (0.0, vec![(1.0, 100.0), (1.6, 40.0), (LAST, 127.0)]));
        let v = record("cc11", vec![clip(0, 16, &[9, 12], &[])], LOOP, (0.0, 7.9), &[(3.5, "cc11", 40.0), (4.5, "cc11", 127.0)], &[(0.5, 0.7), (5.2, 5.4)]);
        assert_eq!(v, [(0.0, vec![(0.0, 40.0), (1.0, 127.0), (7.0, 40.0), (9.0, 127.0)])]);
        // 踏んだまま弱く終わる: 離す所で、大きくならない
        let soft = [(0.5, "cc11", 100.0), (3.0, "cc11", 40.0), (3.1, "cc64", 127.0)];
        let of = |name, notes: &[i64]| record(name, vec![clip(0, 16, notes, &[])], None, (0.0, 3.5), &soft, &[(0.4, 1.0), (2.9, 3.2)]).remove(0).1;
        assert_eq!((of("cc64", &[]), of("cc11", &[])), (vec![(6.2, 127.0), (8.0, 0.0)], vec![(1.0, 100.0), (6.0, 40.0)]));
        assert_eq!(of("cc11", &[12]), [(1.0, 100.0), (6.0, 40.0), (12.0, 127.0)]);
        // 小節の終わりの少し前で止めたら、その小節の終わりまで（続きに録る小節に、かぶらない）
        let v = record("cc64", vec![clip(0, 16, &[], &[])], None, (0.0, 3.9), &[(2.1, "cc64", 127.0)], &[(2.0, 3.5)]);
        assert_eq!(v, [(0.0, vec![(4.2, 127.0), (8.0, 0.0)])]);
    }

    /// ペダルだけで伸ばした最後の和音は、クリップの終わりで切れない
    #[test]
    fn the_last_chord_rings_until_the_pedal_is_up() {
        let moves = [(7.1, "cc64", 127.0), (11.0, "cc64", 0.0)];
        let song = |clips| take(clips, None, (0.0, 12.0), &moves, &[(6.0, 6.4), (7.0, 7.5)]);
        let ends = |s: &Song| s.tracks[0].clips.iter().map(|c| (c.at / TICKS, c.as_notes().unwrap().len / TICKS)).collect::<Vec<_>>();
        assert_eq!(ends(&song(vec![])), [(12, 12)]);
        // 後ろにクリップがあれば、その前まで
        let s = song(vec![clip(20, 4, &[], &[])]);
        assert_eq!(ends(&s), [(12, 8), (20, 4)]);
        // 続きのペダルは、後ろのクリップに
        let pedal = |i: usize| s.tracks[0].clips[i].as_notes().unwrap().controls["cc64"].iter().map(|p| (p.at as f64 / TICKS as f64, p.value)).collect::<Vec<_>>();
        assert_eq!((pedal(0), pedal(1)), (vec![(2.2, 127.0)], vec![(0.0, 127.0), (2.0, 0.0)]));
        // 縮めて隠した音符が、鳴り出さない
        let mut c = clip(0, 8, &[0, 5, 6], &[]);
        let lemonteavideo_song::Body::Notes(n) = &mut c.body else { unreachable!() };
        n.len = 4 * TICKS;
        let hidden = take(vec![c], None, (0.0, 4.0), &[(1.6, "cc64", 127.0), (3.5, "cc64", 0.0)], &[(1.5, 1.8)]);
        assert_eq!(ends(&hidden), [(0, 5)]);
        // 弾き終わってから踏んだだけなら、伸ばさない
        let late = take(vec![], None, (0.0, 12.0), &[(7.6, "cc64", 127.0), (11.0, "cc64", 0.0)], &[(6.0, 6.4), (7.0, 7.5)]);
        assert_eq!(ends(&late), [(12, 4)]);
    }

    /// 続きを録る: 前に録ったペダルが重なっている所でも、離したことが残る
    #[test]
    fn a_release_is_heard_over_old_pedals() {
        let old = vec![clip(0, 16, &[], &[("cc64", hold(&[(4.2, 127.0), (15.9, 0.0)]))])];
        let v = record("cc64", old, None, (4.0, 7.9), &[(4.1, "cc64", 127.0), (5.9, "cc64", 0.0), (6.1, "cc64", 127.0), (7.8, "cc64", 0.0)], &[(4.0, 4.5), (6.0, 6.5)]);
        // （止めた所からは、前のまま）
        assert_eq!(v, [(0.0, vec![(4.2, 127.0), (11.8, 0.0), (12.2, 127.0), (15.6, 0.0), (15.8, 127.0), (15.9, 0.0)])]);
        // 前のクリップが、踏んだまま終わっている
        let old = vec![clip(0, 4, &[], &[("cc64", hold(&[(1.0, 127.0)]))]), clip(8, 4, &[], &[])];
        let v = record("cc64", old, None, (4.0, 6.5), &[(4.1, "cc64", 127.0), (4.9, "cc64", 0.0), (5.1, "cc64", 127.0)], &[(4.2, 4.4), (5.2, 5.4)]);
        assert_eq!(v[1], (8.0, vec![(0.2, 127.0), (1.8, 0.0), (2.2, 127.0), (7.9997, 0.0)]));
        // 足も、前からの曲線も踏んでいる所から入った
        let old = || vec![clip(0, 8, &[], &[("cc64", hold(&[(0.5, 127.0)]))]), clip(8, 8, &[], &[("cc64", hold(&[(0.0, 127.0), (7.5, 0.0)]))])];
        let v = record("cc64", old(), None, (2.0, 6.5), &[(2.2, "cc64", 127.0), (4.05, "cc64", 0.0), (4.2, "cc64", 127.0), (5.9, "cc64", 0.0)], &[(2.0, 3.0), (4.0, 5.0)]);
        assert_eq!(v[1], (8.0, vec![(0.0, 127.0), (0.1, 0.0), (0.4, 127.0), (3.8, 0.0), (5.0, 127.0), (7.5, 0.0)]));
        let v = record("cc64", vec![clip(0, 16, &[], &[("cc64", hold(&[(0.5, 127.0), (15.5, 0.0)]))])], None, (4.0, 8.3), &[(3.5, "cc64", 127.0), (6.05, "cc64", 0.0), (6.2, "cc64", 127.0), (7.5, "cc64", 0.0)], &[(4.0, 5.0), (6.0, 7.0)]);
        assert_eq!(v[0].1[..4], [(0.5, 127.0), (12.1, 0.0), (12.4, 127.0), (15.0, 0.0)]);
        // 境目をまたいで踏んでいた
        let old = vec![clip(0, 8, &[], &[]), clip(8, 8, &[], &[("cc64", hold(&[(0.0, 127.0), (6.0, 0.0)]))])];
        let v = record("cc64", old, None, (0.0, 8.3), &[(3.0, "cc64", 127.0), (5.5, "cc64", 0.0)], &[(2.9, 3.3), (5.0, 5.2)]);
        assert_eq!(v[0], (0.0, vec![(6.0, 127.0)]));
        // 前のクリップで上がったままのつまみを、入る前に戻した
        let old = vec![clip(0, 4, &[], &[("cc1", hold(&[(1.0, 90.0)]))])];
        assert_eq!(record("cc1", old, None, (1.0, 5.0), &[(2.5, "cc1", 0.0)], &[(4.1, 4.4)])[1], (8.0, vec![(0.0, 0.0), (LAST, 90.0)]));
    }

    /// 前からある曲線は、動かした所だけが変わる
    #[test]
    fn old_curves_stay_outside() {
        let line = || curve(&[(0.0, 10.0), (4.0, 120.0)], Shape::Line);
        let old = || vec![clip(8, 4, &[], &[("cc1", line())])];
        // カウントの間に動かしただけ
        assert_eq!(record("cc1", old(), None, (4.0, 6.0), &[(3.5, "cc1", 40.0)], &[(4.5, 5.0)]), [(8.0, vec![(0.0, 10.0), (4.0, 120.0)])]);
        // 線の途中（2 拍目）で動かした: 前と後ろは、元の線の上
        let v = record("cc1", old(), None, (4.0, 6.0), &[(5.0, "cc1", 40.0), (5.1, "cc1", 50.0)], &[(4.5, 4.8)]).remove(0).1;
        assert_eq!(v.iter().map(|p| (p.0, p.1.round())).collect::<Vec<_>>(), [(0.0, 10.0), (1.9997, 65.0), (2.0, 40.0), (2.2, 50.0), (2.2003, 71.0), (4.0, 120.0)]);
        // 線の最後の点のあとで動かした: そこまでは、最後の値のまま
        let old = vec![clip(8, 4, &[], &[("cc1", curve(&[(0.0, 10.0), (1.0, 30.0)], Shape::Line))])];
        let v = take(old, None, (4.0, 6.0), &[(5.5, "cc1", 70.0)], &[(4.5, 4.8)]);
        let p = &v.tracks[0].clips[0].as_notes().unwrap().controls["cc1"];
        assert_eq!((value_at(p, TICKS as f64 * 0.5), value_at(p, TICKS as f64 * 2.9), value_at(p, TICKS as f64 * 3.1)), (Some(20.0), Some(30.0), Some(70.0)));
        // はじめと終わりの小節だけで踏んでも、間の小節の、前からのペダルはそのまま
        let pedals: Vec<(f64, f64)> = (0..8).flat_map(|i| [(i as f64 * 4.0 + 0.5, 127.0), (i as f64 * 4.0 + 3.5, 0.0)]).collect();
        let old = vec![clip(0, 32, &[], &[("cc64", curve(&pedals, Shape::Hold))])];
        let v = record("cc64", old, None, (0.0, 15.9), &[(0.1, "cc64", 127.0), (1.0, "cc64", 0.0), (14.5, "cc64", 127.0), (15.875, "cc64", 0.0)], &[(0.5, 0.8), (14.6, 14.8)]).remove(0).1;
        let mut want = pedals.clone();
        (want[0].0, want[15].0) = (0.2, 31.75);
        want.insert(1, (2.0, 0.0));
        assert_eq!(v, want);
        // ほかのクリップの動きが続いている所では、そこから抜けたら、その値に
        let old = vec![clip(0, 4, &[0], &[("cc1", curve(&[(1.0, 90.0)], Shape::Hold))]), clip(16, 4, &[0], &[])];
        let v = record("cc1", old, None, (4.0, 5.9), &[(4.5, "cc1", 20.0)], &[(4.2, 5.0)]);
        assert_eq!(v[1], (8.0, vec![(1.0, 20.0), (LAST, 90.0)]));
    }

    /// くり返しながら: 回ごとに重ねる
    #[test]
    fn each_pass_lies_on_the_last() {
        let go = |name: &str, end: f64, moves: &[(f64, &str, f64)], notes: &[(f64, f64)]| record(name, vec![], LOOP, (0.0, end), moves, notes).remove(0);
        // 1 回目はペダルなしで弾き、2 回目に、クリップの頭の前から踏む
        let v = go("cc64", 7.9, &[(5.9, "cc64", 127.0), (7.0, "cc64", 0.0)], &[(2.5, 2.7), (6.0, 6.2)]);
        assert_eq!(v, (4.0, vec![(0.0, 127.0), (2.0, 0.0)]));
        // 終わりの直前に、次の頭の和音と一緒に踏んだ
        let v = go("cc64", 7.9, &[(3.97, "cc64", 127.0), (5.5, "cc64", 0.0)], &[(0.5, 0.9), (3.98, 4.3)]);
        assert_eq!(v, (0.0, vec![(0.0, 127.0), (3.0, 0.0)]));
        // 1 回目の踏んだままの音は、2 回目に離しても短くならない
        let v = go("cc64", 7.9, &[(0.1, "cc64", 127.0), (1.9, "cc64", 0.0), (4.5, "cc64", 127.0), (5.0, "cc64", 0.0)], &[(0.2, 0.4), (4.6, 4.8)]);
        assert_eq!(v, (0.0, vec![(0.2, 127.0), (3.8, 0.0)]));
        // 弾き始める前の回で、つまみを試したもの
        let v = go("cc1", 5.5, &[(0.5, "cc1", 20.0), (1.0, "cc1", 90.0), (1.8, "cc1", 70.0)], &[(4.5, 4.7)]);
        assert_eq!(v, (0.0, vec![(0.0, 70.0), (LAST, 0.0)]));
        // 1 回目に弾きながら動かしたつまみは、2 回目に触らなければ、そのまま
        let v = record("cc1", vec![], Some((0.0, 2.0)), (0.0, 3.9), &[(0.1, "cc1", 10.0), (0.5, "cc1", 40.0), (0.9, "cc1", 80.0)], &[(0.0, 1.9), (2.5, 2.7)]);
        assert_eq!(v, [(0.0, vec![(0.2, 10.0), (1.0, 40.0), (1.8, 80.0), (LAST, 0.0)])]);
        // 2 回目に上げて、しばらくそのままにしてから下ろした: その間は、2 回目のもの
        let v = go("cc1", 7.9, &[(1.0, "cc1", 90.0), (3.0, "cc1", 0.0), (4.5, "cc1", 60.0), (7.5, "cc1", 0.0)], &[(0.0, 3.9), (4.6, 4.8), (7.2, 7.4)]);
        assert_eq!(v, (0.0, vec![(1.0, 60.0), (7.0, 0.0)]));
    }

    /// 弾いていない次のクリップに続くのは、ペダルだけ。前からの踏み替えは、そのまま
    #[test]
    fn the_next_clip_gets_only_the_pedal() {
        let old = || vec![clip(0, 8, &[], &[]), clip(8, 16, &[0, 1, 4, 8], &[("cc64", hold(&[(0.4, 127.0), (4.1, 0.0), (4.4, 127.0), (8.1, 0.0)]))])];
        let go = |name: &str, moves: &[(f64, &str, f64)]| record(name, old(), None, (0.0, 5.5), moves, &[(0.0, 1.0), (2.0, 3.8)]);
        let v = go("cc64", &[(2.1, "cc64", 127.0), (5.0, "cc64", 0.0)]);
        assert_eq!(v, [(0.0, vec![(4.2, 127.0)]), (8.0, vec![(0.0, 127.0), (0.3997, 0.0), (0.4, 127.0), (4.1, 0.0), (4.4, 127.0), (8.1, 0.0)])]);
        let v = go("cc11", &[(2.1, "cc64", 127.0), (3.0, "cc11", 40.0), (4.05, "cc64", 0.0)]);
        assert_eq!(v, [(0.0, vec![(6.0, 40.0), (7.9997, 127.0)]), (8.0, vec![])]);
        // 長いクリップの上に重なった、短い方で弾いた: 長い方の頭からは踏まない
        let v = record("cc64", vec![clip(0, 32, &[0, 4, 16], &[]), clip(8, 4, &[], &[])], None, (4.0, 8.0), &[(4.2, "cc64", 127.0), (7.0, "cc64", 0.0)], &[(4.0, 5.0), (5.0, 5.5)]);
        assert_eq!(v, [(0.0, vec![(12.0, 127.0), (14.0, 0.0)]), (8.0, vec![(0.4, 127.0)])]);
        // 音色などに割り当てたつまみは、はじめの値が分からないので、戻さない
        let v = record("cc21", vec![clip(8, 4, &[0], &[])], None, (0.0, 3.0), &[(1.0, "cc21", 90.0)], &[(0.5, 1.5)]);
        assert_eq!(v, [(0.0, vec![(2.0, 90.0)]), (8.0, vec![])]);
        // 境目を少し越えて押していた間に、次のクリップの前からのペダルが離している: もう鳴っていないので、踏み直さない
        let old = vec![clip(0, 4, &[], &[]), clip(4, 4, &[0, 1, 2, 3], &[("cc64", hold(&[(0.0, 127.0), (0.1, 0.0)]))])];
        let v = record("cc64", old, None, (0.0, 3.5), &[(0.2, "cc64", 127.0), (3.0, "cc64", 0.0)], &[(0.0, 2.1)]);
        assert_eq!(v[1], (4.0, vec![(0.0, 127.0), (0.1, 0.0)]));
    }

    /// 何周も重ねても、小節の頭の踏み替えのすき間は埋まらない。踏み込みを細かく送るペダルでも、前の回の踏んだままの音は切れない
    #[test]
    fn pedal_changes_survive_many_passes() {
        let ups = [(0.15, 127.0), (2.03, 0.0), (2.18, 127.0), (3.9, 0.0), (4.2, 127.0), (6.12, 0.0), (6.3, 127.0), (7.9, 0.0), (8.12, 127.0), (9.95, 0.0), (10.1, 127.0), (11.9, 0.0)];
        let notes: Vec<(f64, f64)> = (0..3).flat_map(|k| [(k as f64 * 4.0 + 0.01, k as f64 * 4.0 + 1.0), (k as f64 * 4.0 + 2.0, k as f64 * 4.0 + 3.0)]).collect();
        let v = record("cc64", vec![], LOOP, (0.0, 11.95), &ups.map(|(t, v)| (t, "cc64", v)), &notes);
        assert_eq!(v, [(0.0, vec![(0.2401, 127.0), (3.9, 0.0), (4.2, 127.0), (7.8, 0.0)])]);
        let deep = |at: f64, down: bool| (0..4).map(move |i| (at + i as f64 * 0.01, "cc64", if down { [10.0, 40.0, 90.0, 127.0][i] } else { [90.0, 40.0, 10.0, 0.0][i] }));
        let moves: Vec<_> = [(0.1, true), (1.9, false), (4.5, true), (5.0, false)].into_iter().flat_map(|(t, d)| deep(t, d)).collect();
        let v = record("cc64", vec![], LOOP, (0.0, 7.9), &moves, &[(0.2, 0.4), (4.6, 4.8)]).remove(0).1;
        assert_eq!(v.iter().map(|p| p.1).collect::<Vec<_>>(), [90.0, 127.0, 90.0, 40.0, 10.0, 0.0]);
        // 2 回目は、足を軽く乗せているだけ
        let v = record("cc64", vec![], LOOP, (0.0, 7.9), &[(0.1, "cc64", 127.0), (1.9, "cc64", 0.0), (4.2, "cc64", 20.0), (7.5, "cc64", 0.0)], &[(0.2, 0.4), (4.6, 4.8)]).remove(0).1;
        assert_eq!(v[..2], [(0.2, 127.0), (3.8, 20.0)]);
    }

    /// くり返しの外と、弾かなかった回
    #[test]
    fn a_loop_keeps_what_is_outside() {
        let old = |notes: &[i64]| vec![clip(0, 16, notes, &[])];
        // 終わりの前で踏んで、戻ってから離した: くり返しの終わり（8 拍）より後ろの音は、変えない
        let v = record("cc64", old(&[9, 12]), LOOP, (0.0, 5.0), &[(3.8, "cc64", 127.0), (4.2, "cc64", 0.0)], &[(1.0, 1.2)]);
        assert_eq!(v, [(0.0, vec![(0.0, 127.0), (0.4, 0.0), (7.6, 127.0), (8.0, 0.0)])]);
        // クリップの途中（2 拍目）から始まるくり返し。1 回目は、弾かずに踏んだだけ
        let half = Some((1.0, 4.0));
        let v = record("cc64", old(&[0, 3]), half, (1.0, 5.5), &[(2.5, "cc64", 127.0), (3.5, "cc64", 0.0)], &[(4.5, 4.7)]);
        assert_eq!(v, [(0.0, vec![])]);
        // 踏んだまま戻ってきたら、くり返しの始まりから
        let v = record("cc64", old(&[0, 3]), half, (1.0, 5.5), &[(3.5, "cc64", 127.0), (5.0, "cc64", 0.0)], &[(4.5, 4.7)]);
        assert_eq!(v, [(0.0, vec![(2.0, 127.0), (4.0, 0.0)])]);
    }

    /// 重なったクリップにまたがって踏んだペダルは、先のクリップの終わりでは切れない
    #[test]
    fn a_pedal_goes_on_across_clips() {
        let v = record("cc64", vec![clip(4, 8, &[], &[])], None, (1.0, 5.5), &[(2.05, "cc64", 127.0), (5.0, "cc64", 0.0)], &[(1.8, 2.1), (3.7, 4.1)]);
        assert_eq!(v, [(0.0, vec![(4.1, 127.0)]), (4.0, vec![(0.1, 127.0), (6.0, 0.0)])]);
        // すぐ後ろに続くクリップでも
        let v = record("cc64", vec![clip(4, 8, &[], &[])], None, (1.0, 4.0), &[(1.7, "cc64", 127.0), (3.5, "cc64", 0.0)], &[(1.6, 1.9), (2.5, 2.7)]);
        assert_eq!(v, [(0.0, vec![(3.4, 127.0)]), (4.0, vec![(0.0, 127.0), (3.0, 0.0)])]);
        // 踏んだまま、どちらのクリップにも前からの音符が残っている所で止めた
        let v = record("cc64", vec![clip(0, 8, &[7], &[]), clip(4, 8, &[2, 6], &[])], None, (1.0, 2.8), &[(1.6, "cc64", 127.0)], &[(1.5, 1.7), (2.2, 2.4)]);
        assert_eq!(v, [(0.0, vec![(3.2, 127.0), (5.6, 0.0)]), (4.0, vec![(0.0, 127.0), (1.6, 0.0)])]);
        // 重なったクリップが、その回に何も受け持たないなら、自分で戻す
        let v = record("cc64", vec![clip(4, 16, &[1, 5], &[])], Some((1.0, 4.0)), (1.0, 9.3), &[(7.8, "cc64", 127.0)], &[(2.4, 2.6), (4.6, 5.1)]);
        assert_eq!(v, [(0.0, vec![(3.6, 127.0), (4.1997, 0.0)]), (4.0, vec![])]);
        // 何周も重ねて、離すのを先のクリップに任せたあとの、踏み直し
        let moves = [(0.2, 127.0), (2.07, 0.0), (2.3, 127.0), (3.9, 0.0), (4.2, 127.0), (6.03, 0.0), (6.3, 127.0), (7.9, 0.0)].map(|(t, v)| (t, "cc64", v));
        let v = record("cc64", vec![clip(0, 4, &[], &[]), clip(4, 4, &[], &[])], LOOP, (0.0, 7.95), &moves, &[(0.0, 2.1), (2.0, 2.6), (4.0, 4.5), (6.4, 6.6)]);
        assert_eq!(v[1].1.iter().filter(|p| (0.1..3.0).contains(&p.0)).last(), Some(&(0.6, 127.0)), "{v:?}");
        // 先に録ったクリップの踏んだままの音は、あとの回で重なったクリップに離した所があっても、短くならない
        let moves = [(-0.1, "cc64", 127.0), (5.2, "cc64", 0.0), (8.4, "cc64", 127.0), (10.7, "cc64", 0.0)];
        let v = record("cc64", vec![], LOOP, (0.0, 10.8), &moves, &[(2.4, 2.6), (5.9, 6.2)]);
        assert_eq!(v, [(0.0, vec![(0.0, 127.0)]), (4.0, vec![(0.0, 127.0), (LAST, 0.0)])]);
    }

    /// くり返すクリップが送る値は、前の回から続く
    #[test]
    fn a_looped_clip_goes_on() {
        let mut c = clip(4, 12, &[], &[("cc1", curve(&[(1.0, 50.0), (2.0, 60.0)], Shape::Hold))]);
        let lemonteavideo_song::Body::Notes(n) = &mut c.body else { unreachable!() };
        n.cycle = Some(4 * TICKS);
        let p = n.controls["cc1"].clone();
        let at = |beat: i64| sent(&c, &p, beat * TICKS).map(|(t, v)| (t / TICKS, v));
        assert_eq!((at(3), at(4), at(5), at(8), at(9), at(40)), (None, None, Some((5, 50.0)), Some((6, 60.0)), Some((9, 50.0)), Some((14, 60.0))));
    }
}

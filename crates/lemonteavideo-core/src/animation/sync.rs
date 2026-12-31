//! アニメーションの解像度とフレームレートを、タイムライン設定と同期する（`Animation::timeline_id`）。
//!
//! 見た目は変えない: 絵の座標・線の太さ・文字の大きさは、どのシンボルの中も同じ倍率で直し、絵の替わる時刻は、いちばん近いフレームに割り直す。
//! 縦横比が変わるときの倍率は、ほかのクリップの配置と同じ決め方（`LayoutAdjust`）

use super::*;
use crate::command::{LayoutAdjust, same_aspect, same_aspect_ratio};
use crate::keyframe::Param;
use crate::project::{ClipSource, Project, Sequence, SequenceKind, TrackKind, Transform};
use std::collections::{HashMap, HashSet};

/// 小数を長くしない（座標・太さは 1/10000、拡大は 1/1000000 まで）
fn tidy(v: f64, k: f64) -> f64 {
    (v * k).round() / k
}

/// 配置を合わせる前の広さと、そこから今までの倍率・今の広さ（`Animation::extra`。`[幅, 高さ, 倍率, 今の幅, 今の高さ]`）。クリップの
/// `LayoutBase` と同じく、いつも元の広さからの倍率を決めるのに使う（1 段ごとに決めると、縦横比を変えて戻したときに、絵が元に戻らない）。
/// 今の広さが違えば、この項目を知らない版（1.1.0）で直したものなので、使わない
pub(super) const BASE: &str = "sync_base";

/// 画像の素材の ID → その大きさ
type Sizes = HashMap<String, [f64; 2]>;

impl Item {
    /// まわりの座標を `k` 倍にしたとき、同じ見た目になるように直す
    fn scale_space(&mut self, k: f64, sizes: &Sizes) {
        let m = |v: &mut f64| *v = tidy(*v * k, 1e4);
        // 中の座標も `k` 倍にするか（しないものは、置いたものの拡大で）
        let inner = match &mut self.shape {
            Shape::Stroke { points, size, .. } => {
                *points = Points::new(points.iter().map(|p| [p[0] as f64 * k, p[1] as f64 * k, p[2] as f64]));
                m(size);
                true
            }
            Shape::Path { d, fill, line, .. } => {
                *d = d.scaled(k as f32);
                if let Some(Paint::Gradient(g)) = fill {
                    g.from.iter_mut().chain(&mut g.to).for_each(m);
                }
                line.iter_mut().for_each(|l| m(&mut l.width));
                true
            }
            Shape::Text(t) => {
                t.style.scale_px(k);
                (t.style.x, t.style.y) = (t.style.x * k, t.style.y * k);
                true
            }
            // 大きさを書いていない画像は、画像の 1 画素が 1
            Shape::Image { media_id, width, height } => match (&width, &height, sizes.get(media_id)) {
                (None, None, None) => false,
                (None, None, Some([w, h])) => {
                    (*width, *height) = (Some(tidy(w * k, 1e4)), Some(tidy(h * k, 1e4)));
                    true
                }
                _ => {
                    width.iter_mut().chain(height).for_each(m);
                    true
                }
            },
            // 部品の中も、同じ倍率で直す
            Shape::Symbol { .. } => true,
            Shape::Input { .. } | Shape::Other { .. } => false,
        };
        if inner {
            self.origin.iter_mut().for_each(m);
            m(&mut self.x);
            m(&mut self.y);
        } else {
            self.x = tidy(self.x * k + (k - 1.0) * self.origin[0], 1e4);
            self.y = tidy(self.y * k + (k - 1.0) * self.origin[1], 1e4);
            self.scale_x = tidy(self.scale_x * k, 1e6);
            self.scale_y = tidy(self.scale_y * k, 1e6);
        }
    }
}

/// 前のフレーム → 割り直したフレーム（絵の替わり目と、シンボルの長さ。どちらも小さい順で、重ならない）
struct Frames {
    list: Vec<(u32, u32)>,
    ratio: f64,
}

impl Frames {
    fn of(s: &Symbol, ratio: f64) -> Frames {
        let mut at: Vec<u32> = s.layers.iter().flat_map(|l| &l.cels).map(|c| c.at).chain([0, s.length]).collect();
        at.sort_unstable();
        at.dedup();
        let mut next = 0;
        let list = at.into_iter().map(|a| {
            // 1 フレームより短くなる絵も、1 フレームは残す（描いたものをなくさない。後ろの空きで追い付く）
            let n = ((a as f64 * ratio).round() as u32).max(next);
            next = n.saturating_add(1);
            (a, n)
        });
        Frames { list: list.collect(), ratio }
    }

    fn at(&self, f: u32) -> u32 {
        self.list.binary_search_by_key(&f, |x| x.0).map_or((f as f64 * self.ratio).round() as u32, |i| self.list[i].1)
    }

    /// 途中のフレームも（部品の `frame`）
    fn map(&self, f: f64) -> f64 {
        let i = self.list.partition_point(|x| x.0 as f64 <= f + 1e-9);
        let v = match (i.checked_sub(1).map(|k| self.list[k]), self.list.get(i)) {
            (Some((a, m)), Some((b, n))) => m as f64 + (f - a as f64) * (n - m) as f64 / (b - a) as f64,
            (Some((a, m)), None) => m as f64 + (f - a as f64) * self.ratio,
            (None, _) => f * self.ratio,
        };
        tidy(v, 1e4)
    }
}

impl Animation {
    /// 解像度とフレームレートを合わせるタイムライン。同期しないなら None
    pub fn follows(&self) -> Option<&str> {
        self.timeline_id.as_deref().filter(|id| !id.is_empty() && self.kind.is_plain())
    }

    /// クリップとして、`s` に置いてあるか
    fn placed_in(&self, s: &Sequence) -> bool {
        s.tracks.iter().flat_map(|t| &t.clips).any(|c| matches!(&c.source, ClipSource::Animation { animation_id, .. } if *animation_id == self.id))
    }

    /// タイムライン `timeline_id` に関わるか: 同期している・置いてある（グループの中も）。まだどのタイムラインにも関わっていないもの（置く前のもの）も、
    /// ここに置くかもしれないので、関わるとみなす
    pub fn concerns(&self, p: &Project, timeline_id: &str) -> bool {
        let mut placed = p.sequences.iter().filter(|s| self.placed_in(s)).map(|s| s.id.as_str()).peekable();
        let free = self.follows().is_none() && placed.peek().is_none();
        free || self.follows() == Some(timeline_id) || placed.any(|s| s == timeline_id || crate::command::contains_sequence(p, timeline_id, s, 0))
    }

    /// 広さを変えて、絵を `k` 倍にし、真ん中に置き直す
    fn resize(&mut self, to: (u32, u32), k: f64, sizes: &Sizes) {
        let d = [(to.0 as f64 - self.width as f64 * k) / 2.0, (to.1 as f64 - self.height as f64 * k) / 2.0];
        (self.width, self.height) = to;
        for s in &mut self.symbols {
            let stage = s.id == self.root;
            // `parent` のあるものは、相手と一緒に動く
            let ids: HashSet<String> = if stage { s.items().filter_map(|i| i.id.clone()).collect() } else { HashSet::new() };
            for c in s.layers.iter_mut().flat_map(|l| &mut l.cels).filter(|c| !c.items.is_empty()) {
                for i in c.items.edit() {
                    if k != 1.0 {
                        i.scale_space(k, sizes);
                    }
                    if stage && i.parent.as_ref().is_none_or(|p| !ids.contains(p)) {
                        (i.x, i.y) = (i.x + d[0], i.y + d[1]);
                    }
                }
            }
        }
    }

    /// フレームレートを変える。絵の替わる時刻は変えずに、フレームを割り直す
    pub(super) fn retime(&mut self, rate: Rational) {
        let ratio = (rate / self.frame_rate).as_f64();
        self.frame_rate = rate;
        let maps: HashMap<String, Frames> = self.symbols.iter().map(|s| (s.id.clone(), Frames::of(s, ratio))).collect();
        for s in &mut self.symbols {
            let own = &maps[&s.id];
            s.length = own.at(s.length).clamp(1, MAX_LENGTH);
            for c in s.layers.iter_mut().flat_map(|l| &mut l.cels) {
                c.at = own.at(c.at);
                // 部品の始まりのずれ・止めておくフレームは、その部品のフレームで
                let moves = |i: &Item| matches!(&i.shape, Shape::Symbol { frame, .. } if *frame != 0.0);
                if c.items.iter().any(moves) {
                    for i in c.items.edit() {
                        if let Shape::Symbol { symbol, frame, .. } = &mut i.shape
                            && let Some(m) = maps.get(symbol)
                        {
                            *frame = m.map(*frame);
                        }
                    }
                }
            }
        }
    }
}

/// 同期するタイムラインがあれば、アニメーション `id` をそれに合わせる。`mode` は縦横比が変わるときの倍率の決め方、
/// `keep` は、置いたクリップの拡大を直さないタイムライン（配置を合わせないで解像度を変えたタイムライン。画面いっぱいのものは、いっぱいのまま）。
/// `fresh` なら、今の広さから決める（同期の相手を替えたとき）
pub(crate) fn follow(p: &mut Project, id: &str, mode: LayoutAdjust, keep: Option<&str>, fresh: bool) {
    let Some(i) = p.animations.iter().position(|a| a.id == id) else { return };
    let a = &p.animations[i];
    let Some(s) = a.follows().and_then(|t| p.sequence(t)).map(|s| &s.settings) else { return };
    let (from, to, rate) = ((a.width, a.height), (s.width.min(MAX_SIZE), s.height.min(MAX_SIZE)), s.frame_rate);
    // 正しくない値は、あとの `check` が断る
    if a.width == 0 || a.height == 0 || a.frame_rate <= Rational::ZERO {
        return;
    }
    if a.frame_rate != rate {
        p.animations[i].retime(rate);
    }
    if from == to {
        return;
    }
    let sizes: Sizes = p.animations[i].media_ids().into_iter().filter_map(|m| p.media(m)?.stream_out(None).map(|v| (m.to_string(), [v.width as f64, v.height as f64]))).collect();
    let a = &mut p.animations[i];
    let fresh = fresh || keep.is_some();
    let old = a.extra.shift_remove(BASE).and_then(|v| serde_json::from_value::<(u32, u32, f64, u32, u32)>(v).ok()).filter(|b| !fresh && b.0 > 0 && b.1 > 0 && b.2 > 0.0 && (b.3, b.4) == from);
    let (base, was) = old.map_or((from, 1.0), |b| ((b.0, b.1), b.2));
    let total = if same_aspect(from, to) { same_aspect_ratio(mode, base, from, to, was) } else { mode.ratio(base, to) };
    let k = total / was;
    a.resize(to, k, &sizes);
    if !fresh && (base, total) != (to, 1.0) {
        a.extra.insert(BASE.into(), serde_json::json!([base.0, base.1, total, to.0, to.1]));
    }
    rescale_clips(p, id, k, keep);
}

/// 縦横比が変わると、ステージの外に出た所は描かれない。同期の相手 `timeline_id` のほかのタイムライン（グループも）にも置いてあれば、
/// 前の広さのままの写しを作って、そちらのクリップに使う（そちらの見た目が変わらないように）。返すのは、写しの ID
fn split_off(p: &mut Project, id: &str, timeline_id: &str) -> Option<String> {
    let (at, s) = (p.animations.iter().position(|a| a.id == id)?, p.sequence(timeline_id)?);
    let a = &p.animations[at];
    if same_aspect((a.width, a.height), (s.settings.width, s.settings.height)) {
        return None;
    }
    let others: Vec<String> = p.sequences.iter().filter(|s| s.id != timeline_id && a.placed_in(s)).map(|s| s.id.clone()).collect();
    if others.is_empty() {
        return None;
    }
    let mut copy = a.clone();
    copy.extra.shift_remove(BASE);
    copy.name = (2..).map(|n| format!("{} ({n})", a.name)).find(|n| p.animations.iter().all(|a| a.name != *n)).unwrap_or_default();
    copy.timeline_id = Some(partner(&p.sequences, &copy));
    copy.id = p.alloc_id("an");
    for c in p.sequences.iter_mut().filter(|s| others.contains(&s.id)).flat_map(|s| &mut s.tracks).flat_map(|t| &mut t.clips) {
        if let ClipSource::Animation { animation_id, .. } = &mut c.source
            && animation_id == id
        {
            animation_id.clone_from(&copy.id);
        }
    }
    let new = copy.id.clone();
    p.animations.insert(at + 1, copy);
    Some(new)
}

/// アニメーションの中身を `k` 倍にした分だけ、置いたクリップの拡大を割って、見た目の大きさを保つ
fn rescale_clips(p: &mut Project, id: &str, k: f64, keep: Option<&str>) {
    let set = |t: &mut Option<Transform>, f: &dyn Fn(f64) -> f64| {
        let mut v = t.take().unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        v.scale = f(v.scale);
        *t = Some(v).filter(|v| (v.x, v.y, v.scale, v.rotation_deg, v.opacity) != (0.0, 0.0, 1.0, 0.0, 1.0) || v.has_aspect());
        t.as_ref().map_or(1.0, |v| v.scale)
    };
    // VR のタイムラインでは、枠に収めた大きさが 100% なので、変わらない
    for s in p.sequences.iter_mut().filter(|s| keep != Some(s.id.as_str()) && !s.settings.vr.is_vr()) {
        for c in s.tracks.iter_mut().filter(|t| t.kind == TrackKind::Video).flat_map(|t| &mut t.clips) {
            if !matches!(&c.source, ClipSource::Animation { animation_id, .. } if animation_id == id) {
                continue;
            }
            match &mut c.layout_base {
                // 配置を合わせる前の値があれば、それから決め直す（丸めた値を割っていくと、ずれがたまる）
                Some(b) => {
                    let (base, by) = (set(&mut b.transform, &|v| v / k), b.ratio / b.group_ratio);
                    set(&mut c.transform, &|_| tidy(base * by, 1e6));
                }
                None => _ = set(&mut c.transform, &|v| tidy(v / k, 1e6)),
            }
            for key in c.keyframes.get_mut(&Param::Scale).into_iter().flatten() {
                key.value = Param::Scale.limit(key.value / k);
                if let Some(h) = &mut key.handles {
                    h[1] /= k;
                    h[3] /= k;
                }
            }
        }
    }
}

/// タイムライン `timeline_id` の設定が変わった: 同期しているアニメーションを合わせる。返すのは、ほかのタイムラインのために分けた写しの ID
pub(crate) fn settings_changed(p: &mut Project, timeline_id: &str, adjust: Option<LayoutAdjust>) -> Vec<String> {
    let ids: Vec<String> = p.animations.iter().filter(|a| a.follows() == Some(timeline_id)).map(|a| a.id.clone()).collect();
    let mut copies = Vec::new();
    for id in ids {
        copies.extend(split_off(p, &id, timeline_id));
        // 配置を合わせないときは、解像度の比（比率だけを変えたなら 1 倍）で
        follow(p, &id, adjust.unwrap_or(LayoutAdjust::Frame), adjust.is_none().then_some(timeline_id), false);
    }
    copies
}

/// タイムライン `timeline_id` がなくなった: 同じ設定のタイムラインがほかにあれば、それと同期する。なければ、今の解像度とフレームレートのまま、同期をやめる
pub(crate) fn timeline_gone(p: &mut Project, timeline_id: &str) {
    let list = &p.sequences;
    for a in p.animations.iter_mut().filter(|a| a.timeline_id.as_deref() == Some(timeline_id)) {
        a.timeline_id = Some(partner(list, a));
    }
}

/// 同期する相手が決まっていないときの相手: 同じ解像度・フレームレートのタイムライン（いくつもあれば、置いてあるものを先に）。なければ空の文字（同期しない）
pub(super) fn partner(list: &[Sequence], a: &Animation) -> String {
    let same = |s: &&Sequence| s.kind == SequenceKind::Timeline && (s.settings.width, s.settings.height, s.settings.frame_rate) == (a.width, a.height, a.frame_rate);
    let of = |placed: bool| list.iter().filter(same).find(|s| !placed || a.placed_in(s));
    of(true).or_else(|| of(false)).map(|s| s.id.clone()).unwrap_or_default()
}

/// 開いたとき: 同期するかが書いていないもの（1.1.0 を作っている途中の版のもの・手で書いたもの）と、なくなったタイムラインを指しているものの相手を決める
pub(crate) fn settle(p: &mut Project) {
    let list = &p.sequences;
    for a in p.animations.iter_mut().filter(|a| a.kind.is_plain()) {
        if a.timeline_id.as_ref().is_none_or(|t| !t.is_empty() && list.iter().all(|s| s.id != *t)) {
            a.timeline_id = Some(partner(list, a));
        }
    }
}

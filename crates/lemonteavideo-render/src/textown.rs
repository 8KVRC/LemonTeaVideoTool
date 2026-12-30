//! 自作の文字の出し方・消し方（アニメーションで描いたもの。`VideoEffect::own`）を、文字のまとまり（1 文字 / 単語 / 行）ごとに掛ける。
//!
//! まとまり 1 つ分の動き（ステージに置いた `InputKind::Text` と、まわりの飾り）を、少しずつずらして全部のまとまりに掛け、飾りと字を 1 枚の絵に
//! 描く（`vector`。CPU と GPU の合成が、同じ絵を重ねる）。
//!
//! - ステージのレイヤーごとに、全部のまとまりの分を続けて描く（となりの字の後ろの飾りが、字の上に重ならないように）
//! - 字の画像は、いつもの字と同じもの（縁取り・影・一部の色・グラデーション・2 重の縁取りも）。大きく動かすときは、その大きさで描き直す
//! - ステージは、文字の大きさに合わせて伸び縮みする（`Animation::text_size` が、文字の大きさ）。飾りがステージからはみ出しても切らない

use crate::compose::{Placement, Sources, UnitPass};
use crate::text::RgbaImage;
use crate::textfx::{UnitDraw, order_of};
use anyhow::Result;
use lemonteavideo_core::Project;
use lemonteavideo_core::animation::{Animation, AnimationKind, Draw, Drawn, Group, InputKind, Item, Mat, Node, Scene, Shape, geom, moved, nodes_key, text_key};
use lemonteavideo_core::effects::{EffectKind, VideoEffect};
use lemonteavideo_core::name::Name;
use std::sync::Arc;

/// この時刻の、自作の出し方・消し方の進み（動いている途中だけ）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Phase {
    pub id: Name,
    /// 進み具合（0→1）と、退場か
    pub t: f64,
    pub out: bool,
    /// まとまりの単位（`textfx::unit_kind`）
    pub unit: u32,
    order: u32,
    seed: u32,
    /// となりのまとまりが始まるまでの間（まとまり 1 つ分の長さに対する割合）
    gap: f64,
}

/// エフェクトの値から。登場が終わって退場が始まる前（いつもの字）・自作のものでなければ None
pub fn phase(fx: &[VideoEffect]) -> Option<Phase> {
    let e = fx.iter().find(|e| !e.off && e.kind == EffectKind::TextShow)?;
    let (p, leave) = (e.get("progress") / 100.0, e.get("leave") / 100.0);
    let (t, out) = if leave > 0.0 {
        (leave.min(1.0), true)
    } else if p < 1.0 {
        (p.max(0.0), false)
    } else {
        return None;
    };
    let int = |n: &str| e.get(n).round().max(0.0) as u32;
    Some(Phase { id: e.own[out as usize]?, t, out, unit: int("unit").min(2), order: int("order"), seed: int("seed"), gap: 1.0 - (e.get("spread") / 100.0).clamp(0.0, 1.0) })
}

impl Phase {
    /// `n` 個のまとまりの、出ている割合（0 = まだない・もうない、1 = いつもの字）
    fn shown(&self, n: usize) -> Vec<f64> {
        let order = order_of(n, self.order, self.seed);
        let most = order.iter().copied().fold(0.0, f64::max);
        let at = |o: f64| (self.t * (1.0 + most * self.gap) - o * self.gap).clamp(0.0, 1.0);
        order.into_iter().map(|o| if self.out { 1.0 - at(o) } else { at(o) }).collect()
    }
}

/// 動きを描いたアニメーションと、中の画像の素材の大きさ（レイヤーに付けて合成に渡す）
#[derive(Clone, Debug, PartialEq)]
pub struct Own {
    pub anim: Animation,
    pub media: Vec<(String, (u32, u32))>,
}

impl Own {
    /// この時刻に使うもの（途中でなければ・なくなっていれば None）
    pub fn at(fx: &[VideoEffect], p: &Project) -> Option<Arc<Own>> {
        let a = p.animation(phase(fx)?.id.as_str()).filter(|a| a.kind.is_text())?;
        let size = |id: &str| p.media(id).and_then(|m| m.stream_out(None)).map(|v| (id.to_string(), (v.width, v.height)));
        Some(Arc::new(Own { anim: a.clone(), media: a.media_ids().into_iter().filter_map(size).collect() }))
    }
}

/// 文字のまとまりを描く前の値（`compose::text_unit_draws`）
pub(crate) struct Letters<'a> {
    /// 奥から順の、まとまりの置き方（文字ブロックの中心から。出力の画素）
    pub draws: &'a [UnitDraw],
    /// 下から順に、全部のまとまりを描く回（縁取り → 塗り など）と、1 回で全部を描くもの
    pub passes: &'a [UnitPass],
    pub whole: &'a UnitPass,
    /// 文字ブロックの中心と、クリップの回転
    pub base: Placement,
    /// 文字の大きさ（出力の画素。表示比率を掛けた横・縦）
    pub size: [f64; 2],
    /// 字を描き直す大きさの上限（何倍か。それより先は引き伸ばす。際限なく大きく描くとメモリが足りなくなる）
    pub most: f64,
}

/// 字の画像を用意するもの: (回, まとまり, 何倍の大きさで描くか) → 画像の名前と画像
pub(crate) type Pic<'a> = dyn FnMut(&mut Sources, &UnitPass, &UnitDraw, f64) -> Result<(String, Arc<RgbaImage>)> + 'a;

/// まとまり 1 つ
struct One<'a> {
    d: &'a UnitDraw,
    /// いつもの字の置き方（字の画像の真ん中が原点。画素 → 出力の画素）
    rest: Mat,
    /// ステージのレイヤーごとの絵（出力の画素の座標）。None なら、いつもの字
    layers: Option<Vec<Vec<Node>>>,
}

/// 使った字の画像
struct Bag<'a, 'b> {
    src: &'a mut Sources,
    pic: &'a mut Pic<'b>,
    sizes: Vec<(String, (u32, u32))>,
}

impl Bag<'_, '_> {
    /// 字の画像を置く。`m` は、画像の真ん中を原点にした、1 倍の大きさの画素 → 出力の画素
    /// `erase` なら、字の形で下の絵を消す
    fn node(&mut self, pass: &UnitPass, d: &UnitDraw, m: Mat, opacity: f32, most: f64, erase: bool) -> Result<Option<Node>> {
        let big = m[0].hypot(m[1]).max(m[2].hypot(m[3]));
        if opacity <= 0.0 || big < 1e-4 || d.text.trim().is_empty() || !m.iter().all(|v| v.is_finite()) {
            return Ok(None);
        }
        // 拡大するときは、その大きさで描き直す（1/16 オクターブ刻みに丸めて、画像を使い回す）
        let q = if big > 1.02 { 2f64.powf((big.log2() * 16.0).ceil() / 16.0).min(most) } else { 1.0 };
        let (key, img) = (self.pic)(self.src, pass, d, q)?;
        if img.w == 0 || img.h == 0 {
            return Ok(None);
        }
        let (w, h) = (img.w, img.h);
        let shape = Shape::Image { media_id: key.clone(), width: Some(w as f64 / q), height: Some(h as f64 / q) };
        let item = Drawn::Mixed(Arc::new(Item { erase, ..Item::new(shape) }), text_key(&key) ^ erase as u128);
        if self.src.lend(key.clone(), img) {
            self.sizes.push((key, (w, h)));
        }
        // 画素の境にはそろえない（いつもの字と同じ所に置く）
        Ok(Some(Node::Draw(Draw { item, m, opacity, moving: true })))
    }

    /// 並び `nodes`（出力の画素の座標）の、文字の所に字の画像を置く。`pass` は、何回目か（下の飾りは最初の回、上の飾りは最後の回だけ描く）。
    /// 薄くなっているときは、縁取りと塗りが透けて混ざらないように、最後の回に 1 枚で描く
    fn fill(&mut self, nodes: &[Node], set: &Letters, d: &UnitDraw, back: &Mat, pass: usize, alpha: f32, seen: &mut bool) -> Result<Vec<Node>> {
        let last = pass + 1 == set.passes.len();
        let mut out = Vec::new();
        for n in nodes {
            match n {
                Node::Draw(t) if matches!(t.item.shape, Shape::Input { .. }) => {
                    if !matches!(t.item.shape, Shape::Input { which: InputKind::Text }) {
                        continue;
                    }
                    *seen = true;
                    let faint = alpha * t.opacity < 0.999;
                    if !faint || last {
                        let p = if faint { set.whole } else { &set.passes[pass] };
                        out.extend(self.node(p, d, geom::mul(&t.m, back), t.opacity, set.most, t.item.erase)?);
                    }
                }
                Node::Group(g) => {
                    let mut own = false;
                    // 文字の入っていないまとまりは、下のほかの絵と同じに扱う
                    let text = has_text(&g.nodes);
                    if !text && !(if *seen { last || g.erase } else { pass == 0 }) {
                        continue;
                    }
                    let nodes = if text { self.fill(&g.nodes, set, d, back, pass, alpha * g.opacity, &mut own)? } else { g.nodes.clone() };
                    *seen |= text;
                    let mask = match &g.mask {
                        Some(m) => Some(self.mask(m, set, d, back)?),
                        None => None,
                    };
                    if !nodes.is_empty() {
                        out.push(Node::Group(Group { nodes, mask, ..g.clone() }));
                    }
                }
                // 文字より上の消しゴムは、縁取りにも塗りにも効くように、どの回でも
                Node::Draw(t) if if *seen { last || t.item.erase } else { pass == 0 } => out.push(n.clone()),
                _ => {}
            }
        }
        Ok(out)
    }

    /// 切り抜く形の中の文字（1 枚で描く）
    fn mask(&mut self, nodes: &[Node], set: &Letters, d: &UnitDraw, back: &Mat) -> Result<Vec<Node>> {
        let one = Letters { passes: std::slice::from_ref(set.whole), ..*set };
        self.fill(nodes, &one, d, back, 0, 1.0, &mut false)
    }
}

fn has_text(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Draw(d) => matches!(d.item.shape, Shape::Input { which: InputKind::Text }),
        Node::Group(g) => has_text(&g.nodes),
    })
}

/// 全部のまとまりの絵を、描く順に並べる（出力の画素の座標）。戻り値の 2 つ目は、使った字の画像の名前と大きさ
#[allow(clippy::type_complexity)]
fn lay(src: &mut Sources, own: &Own, ph: &Phase, set: &Letters, pic: &mut Pic) -> Result<(Vec<Node>, Vec<(String, (u32, u32))>)> {
    let a = &own.anim;
    let (len, em) = (a.length() as f64, a.text_size());
    let shown = ph.shown(set.draws.iter().map(|d| d.index + 1).max().unwrap_or(0));
    let k = [set.size[0] / em, set.size[1] / em];
    // ステージの座標での文字の 1 em → 字の画像の画素
    let back: Mat = [1.0 / k[0], 0.0, 0.0, 1.0 / k[1], 0.0, 0.0];
    let turn = set.base.sin.atan2(set.base.cos);
    let ones: Vec<One> = set
        .draws
        .iter()
        .filter(|d| shown[d.index] > 0.0 && d.opacity > 0.0)
        .map(|d| {
            let (sin, cos) = (turn + d.rot.to_radians()).sin_cos();
            let c = [set.base.cx + d.dx * set.base.cos - d.dy * set.base.sin, set.base.cy + d.dx * set.base.sin + d.dy * set.base.cos];
            let rest = [cos * d.sx, sin * d.sx, -sin * d.sy, cos * d.sy, c[0], c[1]];
            let stage = geom::mul(&geom::mul(&rest, &[k[0], 0.0, 0.0, k[1], 0.0, 0.0]), &[1.0, 0.0, 0.0, 1.0, -(a.width as f64) / 2.0, -(a.height as f64) / 2.0]);
            let u = shown[d.index];
            let f = if a.kind == AnimationKind::TextOut { 1.0 - u } else { u } * len;
            One { d, rest, layers: (u < 1.0).then(|| a.layers_at(f).into_iter().map(|l| moved(l, &stage)).collect()) }
        })
        .collect();
    let marks = a.text_layers();
    // いつもの字は、いちばん下の文字のレイヤーに。文字のレイヤーがなければ、いちばん上に
    let home = marks.iter().position(|m| *m).unwrap_or(marks.len());
    let mut bag = Bag { src, pic, sizes: Vec::new() };
    let mut out = Vec::new();
    for i in 0..marks.len().max(home + 1) {
        let turns = if i == home || marks.get(i) == Some(&true) { set.passes.len() } else { 1 };
        for pass in 0..turns {
            for o in &ones {
                match &o.layers {
                    None if i == home => out.extend(bag.node(if o.d.opacity < 0.999 { set.whole } else { &set.passes[pass] }, o.d, o.rest, if o.d.opacity < 0.999 && pass + 1 < turns { 0.0 } else { o.d.opacity as f32 }, set.most, false)?),
                    None => {}
                    Some(l) => {
                        let Some(nodes) = l.get(i).filter(|n| !n.is_empty()) else { continue };
                        // 1 回だけのレイヤーは、最初で最後の回
                        let one = Letters { passes: if turns == 1 { &set.passes[set.passes.len() - 1..] } else { set.passes }, ..*set };
                        let made = bag.fill(nodes, &one, o.d, &back, pass, o.d.opacity as f32, &mut false)?;
                        // 文字のアニメーション・パスの不透明度は、飾りにも
                        if o.d.opacity >= 0.999 {
                            out.extend(made);
                        } else if !made.is_empty() {
                            out.push(Node::Group(Group { nodes: made, opacity: o.d.opacity as f32, blend: Default::default(), mask: None, mask_invert: false, erase: false }));
                        }
                    }
                }
            }
        }
    }
    Ok((out, bag.sizes))
}

/// 描いた絵（出力の一部分）と、その名前。見えるものがなければ None
pub(crate) fn draw(src: &mut Sources, own: &Own, ph: &Phase, set: &Letters, pic: &mut Pic, (w, h): (u32, u32)) -> Result<Option<(String, Arc<crate::vector::Picture>)>> {
    let (nodes, mut media) = match lay(src, own, ph, set, pic) {
        Ok(v) => v,
        Err(e) => {
            src.give_back();
            return Err(e);
        }
    };
    media.extend(own.media.iter().cloned());
    let key = nodes_key(&nodes);
    let scene = Scene { width: w, height: h, nodes, key };
    let name = src.animation_key(&scene, &own.media, &geom::IDENTITY, w, h);
    let r = src.animation(&name, &scene, &media, &geom::IDENTITY, w, h);
    src.give_back();
    Ok(r?.map(|p| (name, p)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::compose::Compositor;
    use crate::timeline::TimelineView;
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::{ClipSource, Rational, SequenceSettings, TextStyle, TrackKind};
    use serde_json::{Value, json};

    const W: u32 = 960;
    const H: u32 = 540;

    pub(crate) fn animation(kind: &str, layers: Value) -> Value {
        json!({ "op": "create_animation", "name": "字", "kind": kind, "width": 400, "height": 400, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "length": 24, "layers": layers }] })
    }

    /// 字が、右から滑ってくる。後ろに赤い四角、手前の右上に緑の点
    pub(crate) fn slide() -> Value {
        json!([
            { "id": "back", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 60 60 H 340 V 340 H 60 Z", "fill": "#ff0000" }] }] },
            { "id": "text", "cels": [{ "at": 0, "tween": {}, "items": [{ "id": "t", "type": "input", "which": "text", "x": 1200, "y": 200 }] }, { "at": 24, "items": [{ "id": "t", "type": "input", "which": "text", "x": 200, "y": 200 }] }] },
            { "id": "front", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 300 20 H 380 V 100 H 300 Z", "fill": "#00ff00" }] }] }
        ])
    }

    pub(crate) fn doc(text: &str, style: TextStyle, anim: Value, set: impl Fn(&mut VideoEffect)) -> (Project, String) {
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: W, height: H, frame_rate: Rational::integer(30), ..Default::default() }));
        let id = ed.apply(serde_json::from_value(anim).unwrap()).unwrap().created[0].clone();
        let s = ed.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "v".into() }).unwrap().created[0].clone();
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: ClipSource::Text { text: text.into(), style }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        let mut e = VideoEffect::own_show(Name::new(&id), 1.0, text.chars().count(), 1);
        set(&mut e);
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c, effects: vec![e] }).unwrap();
        (ed.project, s)
    }

    fn shot(p: &Project, s: &str, t: f64) -> Vec<u8> {
        let mut out = Vec::new();
        Compositor::new(W, H, W, false, Box::new(|_| None)).render_rgba(&TimelineView::new(p, s).unwrap().frame_at(t), &mut out).unwrap();
        out
    }

    fn at(img: &[u8], x: f64, y: f64) -> [u8; 3] {
        let i = ((y as usize) * W as usize + x as usize) * 4;
        [img[i], img[i + 1], img[i + 2]]
    }

    fn style() -> TextStyle {
        TextStyle { size: 200.0, color: "#FFFFFF".into(), outline_width: 0.0, ..Default::default() }
    }

    /// 画面の中の、`f` に当てはまる画素の左右の端と数
    fn range(img: &[u8], f: impl Fn([u8; 3]) -> bool) -> (usize, usize, usize) {
        let hit = img.chunks_exact(4).enumerate().filter(|(_, p)| f([p[0], p[1], p[2]])).map(|(i, _)| i % W as usize);
        hit.fold((usize::MAX, 0, 0), |r, x| (r.0.min(x), r.1.max(x), r.2 + 1))
    }

    fn white(c: [u8; 3]) -> bool {
        c.iter().all(|v| *v > 200)
    }

    #[test]
    fn a_letter_slides_in_with_its_ornaments() {
        let (p, s) = doc("■", style(), animation("text_in", slide()), |_| {});
        // ステージの 200 が文字の大きさ（200 画素）なので、飾りはそのままの大きさで、字の真ん中のまわりに出る
        let half = shot(&p, &s, 0.5);
        assert_eq!((at(&half, 480.0, 270.0), at(&half, 480.0 + 140.0, 270.0 - 140.0)), ([255, 0, 0], [0, 255, 0]));
        let rest = shot(&p, &s, 3.0);
        assert!(at(&rest, 480.0 + 140.0, 270.0 - 140.0) == [0, 0, 0], "終わったら、飾りはない");
        let (a, b) = (range(&half, white), range(&rest, white));
        assert!(b.2 > 10_000 && a.0.abs_diff(b.0) > 300, "半分では、まだ右にいる: {a:?} {b:?}");
        // 0.75 秒: 残りは 1000 の 1/4
        let late = range(&shot(&p, &s, 0.75), white);
        assert!((late.0 as f64 - b.0 as f64 - 250.0).abs() < 1.5, "{late:?} {b:?}");
        // 始まりは何も見えず、終わりかけは、いつもの字とほぼ同じ所
        assert_eq!(range(&shot(&p, &s, 0.0), |c| c != [0, 0, 0]).2, 0);
        assert!(range(&shot(&p, &s, 0.999), white).0.abs_diff(b.0) <= 2);
        // 退場は逆に動く。消し方として描いたものは、登場で逆に
        let out = |t: f64| range(&shot(&p, &s, 10.0 - t), white);
        assert_eq!(out(0.75), late);
        let (q, s) = doc("■", style(), animation("text_out", slide()), |_| {});
        let first = range(&shot(&q, &s, 9.25), white);
        assert!((first.0 as f64 - b.0 as f64 - 750.0).abs() < 1.5 || first.2 == 0, "前から: {first:?}");
        assert_eq!(range(&shot(&q, &s, 0.75), white), first);
        assert!((range(&shot(&q, &s, 0.25), white).0 as f64 - b.0 as f64 - 250.0).abs() < 1.5);
    }

    #[test]
    fn letters_start_one_by_one() {
        let (p, s) = doc("■■■", TextStyle { size: 100.0, ..style() }, animation("text_in", json!([
            { "id": "back", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 H 400 V 400 H 0 Z", "fill": "#0000ff" }] }] },
            { "id": "text", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "x": 200, "y": 200 }] }] }
        ])), |e| e.set("spread", 0.0));
        // 重なりなし: 3 文字が 1 秒ずつ（長さは 1 + 2 x 0.3 = 1.6 秒 → 1 文字 0.533 秒）
        let count = |t: f64| range(&shot(&p, &s, t), |c| c == [0, 0, 255]).2;
        let blue = |t: f64| range(&shot(&p, &s, t), |c| c == [0, 0, 255]);
        assert!(count(0.3) > 1000 && count(0.8) > 1000 && count(1.3) > 1000);
        assert!(blue(0.3).0 < blue(0.8).0 && blue(0.8).0 < blue(1.3).0, "左から順に");
        // 後ろの青は、先に出た字の上に重ならない（字の後ろのレイヤー）
        let w = |t: f64| range(&shot(&p, &s, t), white);
        assert!(w(1.3).2 > w(0.8).2 && w(0.8).2 > w(0.3).2 && (w(1.3).0, w(1.3).1) == (w(3.0).0, w(3.0).1) && w(1.3).2.abs_diff(w(3.0).2) < 40, "{:?} {:?}", w(1.3), w(3.0));
        // 後ろから
        let (p, s) = doc("■■■", TextStyle { size: 100.0, ..style() }, animation("text_in", slide()), |e| {
            e.set("spread", 0.0);
            e.set("order", 1.0);
        });
        let red = |t: f64| range(&shot(&p, &s, t), |c| c == [255, 0, 0]);
        assert!(red(0.3).0 > red(1.3).0);
    }

    /// 切り抜き・残像・縁取りと影・大きさ
    #[test]
    fn masks_echoes_and_edges_work() {
        let wipe = json!([
            { "id": "shape", "cels": [{ "at": 0, "tween": {}, "items": [{ "id": "w", "type": "path", "d": "M 0 0 H 400 V 400 H 0 Z", "fill": "#000000", "x": -400 }] }, { "at": 24, "items": [{ "id": "w", "type": "path", "d": "M 0 0 H 400 V 400 H 0 Z", "fill": "#000000" }] }] },
            { "id": "text", "mask": "shape", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "x": 200, "y": 200 }] }] }
        ]);
        let edged = TextStyle { outline_width: 12.0, outline_color: "#FF0000".into(), ..style() };
        let (p, s) = doc("■", edged.clone(), animation("text_in", wipe), |_| {});
        let half = shot(&p, &s, 0.5);
        let rest = shot(&p, &s, 3.0);
        let mid = range(&half, |c| c != [0, 0, 0]);
        assert!(mid.1.abs_diff(480) <= 2, "左の半分だけ見える: {mid:?}");
        // 見えている所は、いつもの字と同じ絵（縁取りも）
        let mut worst = 0;
        for y in 0..H as usize {
            for x in 0..470 {
                let i = (y * W as usize + x) * 4;
                worst = (0..3).map(|k| half[i + k].abs_diff(rest[i + k])).max().unwrap().max(worst);
            }
        }
        assert!(worst <= 3, "{worst}");
        // 薄い残像: 縁取りと塗りが、まとめて薄くなる（塗りの所に縁の赤が透けない）
        let echo = json!([{ "id": "text", "opacity": 0.5, "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "x": 200, "y": 200, "scale_x": 2, "scale_y": 2 }] }] }]);
        let (p, s) = doc("■", TextStyle { size: 100.0, ..edged }, animation("text_in", echo), |_| {});
        let big = shot(&p, &s, 0.5);
        let c = at(&big, 480.0, 270.0);
        assert!(c.iter().all(|v| v.abs_diff(128) <= 3), "{c:?}");
        let (a, b) = (range(&big, |c| c[0] > 100), range(&shot(&p, &s, 3.0), |c| c[0] > 200));
        assert!(((a.1 - a.0) as f64 / (b.1 - b.0) as f64 - 2.0).abs() < 0.06, "2 倍の大きさ: {a:?} {b:?}");
    }

    /// 文字の上の消しゴムは、縁取りにも効く（縁取りの色の形が残らない）
    #[test]
    fn erasers_cut_the_outline_too() {
        let v = json!([{ "id": "text", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "x": 200, "y": 200 }, { "type": "path", "d": "M 200 0 H 400 V 400 H 200 Z", "fill": "#000000", "erase": true }] }] }]);
        let edged = TextStyle { outline_width: 12.0, outline_color: "#FF0000".into(), ..style() };
        let (p, s) = doc("■", edged.clone(), animation("text_in", v), |_| {});
        let half = shot(&p, &s, 0.5);
        let (a, b) = (range(&half, |c| c != [0, 0, 0]), range(&shot(&p, &s, 3.0), |c| c != [0, 0, 0]));
        assert!(a.0.abs_diff(b.0) <= 2 && a.1.abs_diff(480) <= 2 && b.1 > 540, "{a:?} {b:?}");
        // 文字そのものを消しゴムに: 下の絵を、縁取りも含めた字の形で消す
        let v = json!([{ "id": "text", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 H 400 V 400 H 0 Z", "fill": "#00ff00" }, { "type": "input", "which": "text", "x": 200, "y": 200, "erase": true }] }] }]);
        let (p, s) = doc("■", edged, animation("text_in", v), |_| {});
        let half = shot(&p, &s, 0.5);
        assert_eq!((at(&half, 480.0, 270.0), at(&half, 300.0, 100.0)), ([0, 0, 0], [0, 255, 0]));
    }
}

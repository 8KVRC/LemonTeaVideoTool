//! 自作のトランジションを作る部分: ひな形（丸い窓が開いて、次の映像になる）・前と次の映像を置くボタン・マスクの形を見せる色。

use super::{Draw, Here, side::head};
use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::animation::{AnimLayer, Cel, Drawn, Ease, Group, InputKind, Item, Items, Node, Paint, PathData, Rgba, Shape, Symbol, Tween};
use lemonteavideo_core::effects::BlendMode;
use std::sync::Arc;

/// マスクの形を見せる色と、濃さ
const VEIL: (Rgba, f32) = (Rgba([255, 60, 140, 255]), 0.35);

/// ひな形のステージ。いちばん上のレイヤーは、好きな絵を足す所（空）
pub fn switch(w: u32, h: u32, length: u32) -> Symbol {
    let mut layers = window(w, h, length, &[]);
    layers.push(AnimLayer { cels: vec![Cel::default()], ..AnimLayer::new("art", tr!("飾り")) });
    Symbol::new("stage", tr!("ステージ"), length, layers)
}

/// 前の映像・窓の形（次の映像のマスク。最後のフレームで、画面をすべて覆う）・次の映像の 3 つのレイヤー。`used` は、もうある名前
pub(super) fn window(w: u32, h: u32, length: u32, used: &[AnimLayer]) -> Vec<AnimLayer> {
    let id = |s: &str| (1..).map(|n| if n == 1 { s.to_string() } else { format!("{s}{n}") }).find(|s| used.iter().all(|l| l.id != *s)).unwrap_or_default();
    let video = |which| vec![Cel::new(0, vec![Item::new(Shape::Input { which })])];
    // 半径 100 の円
    let round: PathData = "M -100 0 A 100 100 0 0 1 100 0 A 100 100 0 0 1 -100 0 Z".parse().unwrap_or_default();
    let hole = |k: f64| {
        let mut i = Item::new(Shape::Path { d: round.clone(), fill: Some(Paint::Color(Rgba([0, 0, 0, 255]))), line: None, rule: Default::default() });
        (i.id, i.x, i.y) = (Some("window".into()), w as f64 / 2.0, h as f64 / 2.0);
        (i.scale_x, i.scale_y) = (k, k);
        Items::new(vec![i])
    };
    // 最後のフレームで、角まで覆う
    let full = ((w as f64).hypot(h as f64) / 2.0 / 100.0 * 1.02 * 100.0).ceil() / 100.0;
    let grow = vec![Cel { tween: Some(Tween { ease: Ease::InOut, ..Default::default() }), ..Cel::new(0, hole(0.01)) }, Cel::new(length.max(2) - 1, hole(full))];
    let (from, shape, to) = (id("from"), id("window"), id("to"));
    vec![
        AnimLayer { locked: true, cels: video(InputKind::From), ..AnimLayer::new(from, tr!("前の映像")) },
        AnimLayer { cels: grow, ..AnimLayer::new(shape.clone(), tr!("窓の形")) },
        AnimLayer { locked: true, mask: Some(shape), cels: video(InputKind::To), ..AnimLayer::new(to, tr!("次の映像")) },
    ]
}

/// マスクの形 `nodes` を、薄い 1 色で見せる
pub fn veil(nodes: Vec<Node>) -> Option<Node> {
    fn paint(nodes: Vec<Node>) -> Vec<Node> {
        nodes
            .into_iter()
            .map(|n| match n {
                Node::Draw(mut d) => {
                    let mut it = (*d.item).clone();
                    match &mut it.shape {
                        Shape::Stroke { color, .. } => *color = VEIL.0,
                        Shape::Path { fill, line, .. } => {
                            fill.iter_mut().for_each(|f| *f = Paint::Color(VEIL.0));
                            line.iter_mut().for_each(|l| l.color = VEIL.0);
                        }
                        _ => return Node::Draw(d),
                    }
                    d.item = Drawn::Mixed(Arc::new(it), 0);
                    Node::Draw(d)
                }
                Node::Group(g) => Node::Group(Group { nodes: paint(g.nodes.clone()), ..g }),
            })
            .collect()
    }
    (!nodes.is_empty()).then(|| Node::Group(Group { nodes: paint(nodes), opacity: VEIL.1, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: false }))
}

impl Draw {
    /// 自作のトランジションの説明と、映像を置くボタン
    pub(super) fn switch_settings(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        head(ui, tr!("トランジション"));
        ui.label(RichText::new(tr!("「窓の形」のレイヤーに描いた所に、次の映像が見えます。「飾り」のレイヤーには、上に重ねる絵を描けます。できたら、エフェクトの一覧の「自作のトランジション」から、クリップの切れ目へドラッグします")).small().weak());
        ui.horizontal_wrapped(|ui| {
            for (which, text) in [(InputKind::From, tr!("前の映像を置く")), (InputKind::To, tr!("次の映像を置く"))] {
                if ui.button(text).on_hover_text(tr!("今のレイヤーの絵に、映像をもう 1 枚置く。位置・大きさ・角度・薄さを変えて、動かせます")).clicked() {
                    self.put_new(doc, h, Item::new(Shape::Input { which }));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::animation::{Animation, AnimationKind, Mat, SheetKind, geom};

    fn animation(kind: AnimationKind, s: Symbol, (w, h): (u32, u32)) -> Animation {
        Animation { id: "a".into(), name: String::new(), kind, width: w, height: h, frame_rate: Animation::default_rate(), timeline_id: None, root: s.id.clone(), symbols: vec![s], extra: Default::default() }
    }

    /// 窓の半径（座標）
    fn radius(a: &Animation, f: f64) -> f64 {
        let s = a.sheets(f);
        let (m, _) = s.iter().find_map(|s| s.mask.as_ref()).unwrap();
        let Node::Draw(d) = &m.nodes[0] else { panic!() };
        let m: Mat = d.m;
        assert_eq!(geom::apply(&m, [0.0, 0.0]), [a.width as f64 / 2.0, a.height as f64 / 2.0]);
        m[0] * 100.0
    }

    #[test]
    fn the_first_shape_opens_a_round_window() {
        for size in [(1920, 1080), (1080, 1920), (2160, 1080)] {
            let a = animation(AnimationKind::Transition, switch(size.0, size.1, 24), size);
            a.check().unwrap();
            assert!(a.notes().is_empty(), "{:?}", a.notes());
            assert_eq!(a.symbols[0].layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["前の映像", "窓の形", "次の映像", "飾り"]);
            let half = (size.0 as f64).hypot(size.1 as f64) / 2.0;
            assert!(radius(&a, 0.0) < 2.0 && radius(&a, 23.0) > half && radius(&a, 24.0) > half);
            let mid = radius(&a, 11.5);
            assert!((mid - half / 2.0).abs() < half * 0.02, "真ん中で半分: {mid}");
            let v = a.sheets(12.0);
            assert!(matches!(v[0].kind, SheetKind::Input { which: InputKind::From, .. }) && matches!(v[1].kind, SheetKind::Input { which: InputKind::To, .. }) && v.len() == 2);
        }
    }

    #[test]
    fn a_mask_is_shown_in_one_color() {
        let a = animation(AnimationKind::Transition, switch(1920, 1080, 24), (1920, 1080));
        let Some(Node::Group(g)) = veil(a.layer_nodes("stage", 1, 12.0)) else { panic!() };
        let Node::Draw(d) = &g.nodes[0] else { panic!() };
        assert!(matches!(&d.item.shape, Shape::Path { fill: Some(Paint::Color(c)), .. } if *c == VEIL.0) && g.opacity == VEIL.1);
        assert!(veil(Vec::new()).is_none());
    }
}

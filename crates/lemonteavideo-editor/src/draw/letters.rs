//! 自作の文字の出し方・消し方を作る部分: ひな形（字がはずんで現れて、つぶがはじける）・文字を置くボタン・いつもの字の所を示す薄い字・「使い道」。

use super::{Draw, Here, side::head};
use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::animation::{AnimLayer, Animation, AnimationKind, Cel, Ease, Group, InputKind, Item, Items, Node, Paint, PathData, Rgba, Shape, Symbol, Tween, samples};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::effects::BlendMode;

/// ひな形のステージの広さ（正方形。文字の大きさは、この半分。文字の大きさに合わせて伸び縮みするので、数は物差し）
pub const SIZE: u32 = 800;
/// いつもの字の所を示す、薄い字の濃さ
const GUIDE: f32 = 0.14;

/// ひな形のステージ。`kind` は、出し方か消し方
pub fn letter(kind: AnimationKind, length: u32) -> Symbol {
    let mut layers = body(kind, SIZE, SIZE, length, &[]);
    layers.insert(0, AnimLayer { cels: vec![Cel::default()], ..AnimLayer::new("back", tr!("後ろの飾り")) });
    layers.push(AnimLayer { cels: drops(kind, length), ..AnimLayer::new("front", tr!("手前の飾り")) });
    Symbol::new("stage", tr!("ステージ"), length, layers)
}

fn text() -> Item {
    Item { id: Some("text".into()), ..Item::new(Shape::Input { which: InputKind::Text }) }
}

/// 文字のレイヤー: 小さく薄いところから、行き過ぎて戻りながら、いつもの大きさになる（消し方は、その逆）
fn body(kind: AnimationKind, w: u32, h: u32, length: u32, used: &[AnimLayer]) -> Vec<AnimLayer> {
    let id = (1..).map(|n| if n == 1 { "text".to_string() } else { format!("text{n}") }).find(|s| used.iter().all(|l| l.id != *s)).unwrap_or_default();
    let (x, y) = (w as f64 / 2.0, h as f64 / 2.0);
    let rest = Item { x, y, ..text() };
    let small = |turn: f64| Item { scale_x: 0.2, scale_y: 0.2, opacity: 0.0, rotation: turn, ..rest.clone() };
    let mid = (length * 7 / 10).max(1);
    let (first, ease, last) = if kind == AnimationKind::TextOut { (rest.clone(), Ease::Bezier([0.36, 0.0, 0.66, -0.56]), small(12.0)) } else { (small(-12.0), Ease::Bezier([0.34, 1.56, 0.64, 1.0]), rest.clone()) };
    let cels = vec![Cel { tween: Some(Tween { ease, ..Default::default() }), ..Cel::new(0, vec![first]) }, Cel::new(mid, vec![last])];
    vec![AnimLayer { cels, ..AnimLayer::new(id, tr!("文字")) }]
}

/// 手前の飾り: 字のまわりに、黄色と桃色のつぶがはじける
fn drops(kind: AnimationKind, length: u32) -> Vec<Cel> {
    let c = SIZE as f64 / 2.0;
    let ring = |r: f64, turn: f64| -> PathData {
        let one = |i: usize| {
            let a = (i as f64 * 60.0 + turn).to_radians();
            let (x, y) = (350.0 * a.cos(), 350.0 * a.sin());
            format!("M {:.1} {:.1} a {r} {r} 0 1 0 {} 0 a {r} {r} 0 1 0 {} 0 Z", x - r, y, 2.0 * r, -2.0 * r)
        };
        (0..6).map(one).collect::<Vec<_>>().join(" ").parse().unwrap_or_default()
    };
    let dots = |id: &str, r: f64, turn: f64, color: [u8; 3], k: f64, spin: f64, opacity: f64| Item {
        id: Some(id.into()),
        x: c,
        y: c,
        scale_x: k,
        scale_y: k,
        rotation: spin,
        opacity,
        ..Item::new(Shape::Path { d: ring(r, turn), fill: Some(Paint::Color(Rgba([color[0], color[1], color[2], 255]))), line: None, rule: Default::default() })
    };
    let all = |k: f64, spin: f64, o: f64| -> Items { vec![dots("drops1", 20.0, 0.0, [0xff, 0xc9, 0x3c], k, spin, o), dots("drops2", 12.0, 30.0, [0xff, 0x7f, 0xa8], k * 0.92, -spin, o)].into() };
    let (from, to) = if kind == AnimationKind::TextOut { (length * 45 / 100, length.max(2) - 1) } else { (length * 3 / 10, length * 9 / 10) };
    vec![Cel::default(), Cel { tween: Some(Tween { ease: Ease::Out, ..Default::default() }), ..Cel::new(from.max(1), all(0.35, 0.0, 1.0)) }, Cel::new(to.max(from + 2), all(1.0, 25.0, 0.0))]
}

/// いつもの字の所を示す、薄い字（描いている間だけ、いちばん下に敷く）
pub fn guide(a: &Animation) -> Node {
    let at = [1.0, 0.0, 0.0, 1.0, a.width as f64 / 2.0, a.height as f64 / 2.0];
    let v: Items = vec![Item::new(Shape::Input { which: InputKind::Text })].into();
    let node = Node::Draw(lemonteavideo_core::animation::Draw { item: lemonteavideo_core::animation::Drawn::Shared(v, 0), m: at, opacity: 1.0, moving: false });
    Node::Group(Group { nodes: samples(vec![node], a.width, a.height, crate::animation_ui::sample_font()), opacity: GUIDE, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: false })
}

/// 使い道の名前
pub fn kind_name(k: AnimationKind) -> &'static str {
    match k {
        AnimationKind::Animation => tr!("アニメーション"),
        AnimationKind::Transition => tr!("トランジション"),
        AnimationKind::TextIn => tr!("文字の出し方"),
        AnimationKind::TextOut => tr!("文字の消し方"),
    }
}

impl Draw {
    /// 自作の文字の出し方・消し方の説明と、文字を置くボタン
    pub(super) fn letter_settings(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        let out = h.a().kind == AnimationKind::TextOut;
        head(ui, kind_name(h.a().kind));
        let how = if out { tr!("見本の字が、1 文字分です。始めのフレームが、いつもの字です。ここから消えていく動きと、まわりの飾りを描きます (登場に使うと、逆に動きます)") } else { tr!("見本の字が、1 文字分です。終わりのフレームが、いつもの字です。そこへ現れる動きと、まわりの飾りを描きます (退場に使うと、逆に動きます)") };
        ui.label(RichText::new(how).small().weak());
        ui.label(RichText::new(tr!("できたら、エフェクトの一覧の「自作の文字の出し方・消し方」から、文字のクリップへドラッグします。1 文字ずつ、少しずつずれて動きます")).small().weak());
        if ui.button(tr!("文字を置く")).on_hover_text(tr!("今のレイヤーの絵に、文字をもう 1 つ置く。残像や影のように、重ねて動かせます")).clicked() {
            self.put_new(doc, h, text());
        }
    }

    /// 「使い道」
    pub(super) fn kind_box(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here) {
        let now = h.a().kind;
        let mut to = now;
        super::side::line(ui, tr!("使い道"), |ui| {
            egui::ComboBox::from_id_salt("animation-kind").width(150.0).selected_text(kind_name(now)).show_ui(ui, |ui| {
                for (k, tip) in [
                    (AnimationKind::Animation, tr!("クリップとして、タイムラインに置く")),
                    (AnimationKind::Transition, tr!("クリップの切れ目に掛ける。前の映像・次の映像のレイヤーがなければ、描いた絵の下に足す")),
                    (AnimationKind::TextIn, tr!("文字のクリップの登場に付ける (退場では逆に動く)。文字のレイヤーがなければ、描いた絵の下に足す")),
                    (AnimationKind::TextOut, tr!("文字のクリップの退場に付ける (登場では逆に動く)。文字のレイヤーがなければ、描いた絵の下に足す")),
                ] {
                    ui.selectable_value(&mut to, k, kind_name(k)).on_hover_text(tip);
                }
            });
        });
        if to != now {
            let c = set_kind(h, to);
            self.run(doc, c);
        }
    }
}

/// 使い道を変える。映像・文字を置く使い道で、それがどこにもなければ、描いた絵の下に足す
fn set_kind(h: &Here, kind: AnimationKind) -> Vec<Command> {
    let a = h.a();
    let mut cmds = vec![Command::SetAnimation { timeline_id: None, animation_id: a.id.clone(), name: None, kind: Some(kind), width: None, height: None, frame_rate: None, root: None }];
    let any = a.symbols.iter().flat_map(|s| &s.layers).flat_map(|l| &l.cels).any(|c| c.items.iter().any(|i| matches!(i.shape, Shape::Input { which } if kind.takes(which))));
    if let Some(s) = a.symbol(&a.root).filter(|_| kind != AnimationKind::Animation && !any) {
        let mut layers = if kind.is_text() { body(kind, a.width, a.height, s.length, &s.layers) } else { super::switch::window(a.width, a.height, s.length, &s.layers) };
        layers.extend(s.layers.iter().cloned());
        cmds.push(Command::SetSymbol { animation_id: a.id.clone(), symbol_id: Some(s.id.clone()), name: None, length: None, layers: Some(layers) });
    }
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_shape_ends_at_the_usual_letter() {
        for (kind, rest, gone) in [(AnimationKind::TextIn, 40.0, 0.0), (AnimationKind::TextOut, 0.0, 40.0)] {
            let s = letter(kind, 40);
            let a = Animation { id: "a".into(), name: String::new(), kind, width: SIZE, height: SIZE, frame_rate: Animation::default_rate(), timeline_id: None, root: s.id.clone(), symbols: vec![s], extra: Default::default() };
            a.check().unwrap();
            assert!(a.notes().is_empty(), "{:?}", a.notes());
            assert_eq!(a.text_layers(), [false, true, false]);
            let v = a.layers_at(rest);
            let Node::Draw(d) = &v[1][0] else { panic!() };
            assert!(v.iter().map(Vec::len).sum::<usize>() == 1 && d.m == [1.0, 0.0, 0.0, 1.0, 400.0, 400.0] && d.opacity == 1.0, "{kind:?} {v:?}");
            assert!(a.layers_at(gone).iter().all(Vec::is_empty), "{kind:?}");
            assert_eq!(a.layers_at(24.0)[2].len(), 2);
        }
    }
}

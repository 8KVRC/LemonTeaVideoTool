//! SVG を、アニメーションの部品（線と塗り）にして取り込む。あとから色や形を変えられ、部品ごとに動かせる。
//!
//! 不透明度・切り抜き（clip-path）・合成モードの付いたまとまりは、中の部品にして置く。取り込めないもの（フィルター・模様の塗り・埋め込みの
//! 画像など）は飛ばして、何を飛ばしたかを返す。

use lemonteavideo_core::BlendMode;
use lemonteavideo_core::animation::{AnimLayer, Cel, FillRule, Gradient, GradientKind, Item, Line, Paint, PathData, Play, Rgba, Seg, Shape, Stop, Symbol};
use resvg::tiny_skia::{Path, PathSegment, Point, Transform};
use resvg::usvg;

/// 取り込んだもの
pub struct Imported {
    /// 最初のものが SVG の全体。ほかは、その中に置いた部品
    pub symbols: Vec<Symbol>,
    /// SVG の広さ（左上が 0,0）
    pub size: (f64, f64),
    /// そのままでは取り込めなかったもの
    pub notes: Vec<String>,
}

/// `id` は取り込む部品の ID（中の部品は `id-1`・`id-2`…）
pub fn import(tree: &usvg::Tree, id: &str, name: &str) -> Imported {
    let mut im = Import { id, symbols: vec![Symbol::new(id, name, 1, Vec::new())], notes: Vec::new() };
    let layers = im.group(tree.root().children(), Transform::identity());
    im.symbols[0].layers = layers;
    Imported { symbols: im.symbols, size: (tree.size().width() as f64, tree.size().height() as f64), notes: im.notes }
}

struct Import<'a> {
    id: &'a str,
    symbols: Vec<Symbol>,
    notes: Vec<String>,
}

/// シンボル 1 つの中身: できたレイヤーと、まだレイヤーにしていないもの
#[derive(Default)]
struct Draft {
    layers: Vec<AnimLayer>,
    items: Vec<Item>,
}

impl Draft {
    fn layer(&mut self, items: Vec<Item>) -> &mut AnimLayer {
        let n = self.layers.len() + 1;
        self.layers.push(AnimLayer { cels: vec![Cel::new(0, items)], ..AnimLayer::new(format!("la{n}"), tf!("レイヤー {n}")) });
        self.layers.last_mut().expect("今足したもの")
    }

    fn flush(&mut self) {
        if !self.items.is_empty() {
            let v = std::mem::take(&mut self.items);
            self.layer(v);
        }
    }
}

fn blend(b: usvg::BlendMode) -> Option<BlendMode> {
    use usvg::BlendMode as B;
    Some(match b {
        B::Normal => BlendMode::Normal,
        B::Multiply => BlendMode::Multiply,
        B::Screen => BlendMode::Screen,
        B::Overlay => BlendMode::Overlay,
        B::Darken => BlendMode::Darken,
        B::Lighten => BlendMode::Lighten,
        B::Difference => BlendMode::Difference,
        _ => return None,
    })
}

/// 拡大・回転・反転だけの変形なら、その倍率
fn similar(t: &Transform) -> Option<f64> {
    let (a, b) = ((t.sx as f64).hypot(t.ky as f64), (t.kx as f64).hypot(t.sy as f64));
    let dot = t.sx as f64 * t.kx as f64 + t.ky as f64 * t.sy as f64;
    ((a - b).abs() < 1e-3 * a.max(b) && dot.abs() < 1e-3 * a * b).then_some(a)
}

fn path_data(p: &Path, t: &Transform) -> PathData {
    let mut out = PathData::default();
    let f = |p: Point| {
        let mut p = p;
        t.map_point(&mut p);
        [p.x, p.y]
    };
    for s in p.segments() {
        out.push(match s {
            PathSegment::MoveTo(p) => Seg::Move(f(p)),
            PathSegment::LineTo(p) => Seg::Line(f(p)),
            PathSegment::QuadTo(a, p) => Seg::Quad(f(a), f(p)),
            PathSegment::CubicTo(a, b, p) => Seg::Cubic(f(a), f(b), f(p)),
            PathSegment::Close => Seg::Close,
        });
    }
    out
}

fn color(c: usvg::Color, opacity: f32) -> Rgba {
    Rgba([c.red, c.green, c.blue, (opacity.clamp(0.0, 1.0) * 255.0).round() as u8])
}

impl Import<'_> {
    fn note(&mut self, s: &str) {
        if !self.notes.iter().any(|n| n == s) {
            self.notes.push(s.to_string());
        }
    }

    fn group(&mut self, nodes: &[usvg::Node], t: Transform) -> Vec<AnimLayer> {
        let mut d = Draft::default();
        nodes.iter().for_each(|n| self.node(n, t, &mut d));
        d.flush();
        d.layers
    }

    /// 中身を部品にして、それを置くもの。空なら None
    fn part(&mut self, nodes: &[usvg::Node], t: Transform) -> Option<Item> {
        let layers = self.group(nodes, t);
        if layers.is_empty() {
            return None;
        }
        let n = self.symbols.len();
        let id = format!("{}-{n}", self.id);
        self.symbols.push(Symbol::new(id.clone(), tf!("部品 {n}"), 1, layers));
        Some(Item::new(Shape::Symbol { symbol: id, play: Play::Loop, frame: 0.0, speed: 1.0 }))
    }

    /// `t`: 切り抜きの形の中のものに掛ける変形（ふつうは何もしない）
    fn node(&mut self, n: &usvg::Node, t: Transform, d: &mut Draft) {
        match n {
            usvg::Node::Path(p) => self.path(p, t, &mut d.items),
            // 文字は、字の形にして
            usvg::Node::Text(x) => x.flattened().children().iter().for_each(|c| self.node(c, t, d)),
            usvg::Node::Image(_) => self.note(tr!("埋め込みの画像")),
            usvg::Node::Group(g) => {
                if !g.filters().is_empty() {
                    self.note(tr!("フィルター (影・ぼかしなど)"));
                }
                let mode = blend(g.blend_mode()).unwrap_or_else(|| {
                    self.note(tr!("使えない合成モード"));
                    BlendMode::Normal
                });
                let opacity = g.opacity().get() as f64;
                if g.clip_path().is_none() && g.mask().is_none() && mode.is_normal() {
                    if opacity >= 1.0 {
                        g.children().iter().for_each(|c| self.node(c, t, d));
                    } else if let Some(mut i) = self.part(g.children(), t) {
                        i.opacity = opacity;
                        d.items.push(i);
                    }
                    return;
                }
                let Some(i) = self.part(g.children(), t) else { return };
                let shape = self.cut(g, t);
                d.flush();
                let mask = shape.map(|v| {
                    let l = d.layer(v);
                    l.name = tr!("切り抜く形").into();
                    l.id.clone()
                });
                let l = d.layer(vec![i]);
                (l.mask, l.blend, l.opacity) = (mask, mode, opacity);
            }
        }
    }

    /// まとまりを切り抜く形
    fn cut(&mut self, g: &usvg::Group, t: Transform) -> Option<Vec<Item>> {
        let at = t.pre_concat(g.abs_transform());
        if let Some(c) = g.clip_path() {
            if c.clip_path().is_some() || g.mask().is_some() {
                self.note(tr!("重ねた切り抜き (1 つ目だけを使います)"));
            }
            let own = at.pre_concat(c.transform());
            let mut v = Vec::new();
            shapes(c.root().children(), &mut |p| {
                let d = path_data(p.data(), &own.pre_concat(p.abs_transform()));
                let rule = p.fill().map_or(FillRule::NonZero, |f| rule(f.rule()));
                v.push(Item::new(Shape::Path { d, fill: Some(Paint::Color(Rgba::default())), line: None, rule }));
            });
            return Some(v);
        }
        let m = g.mask()?;
        // 明るさのマスクは、白い形だけのものなら、形で切り抜くのと同じ
        let mut plain = true;
        shapes(m.root().children(), &mut |p| {
            let white = |x: &usvg::Paint| matches!(x, usvg::Paint::Color(c) if *c == usvg::Color::white());
            plain &= m.kind() == usvg::MaskType::Alpha || (p.fill().is_none_or(|f| white(f.paint())) && p.stroke().is_none_or(|s| white(s.paint())));
        });
        if !plain {
            self.note(tr!("明るさで変わるマスク"));
            return None;
        }
        let mut d = Draft::default();
        m.root().children().iter().for_each(|n| self.node(n, at, &mut d));
        d.flush();
        let layers = d.layers;
        Some(match layers.len() {
            1 => layers[0].cels[0].items.to_vec(),
            _ => {
                let n = self.symbols.len();
                let id = format!("{}-{n}", self.id);
                self.symbols.push(Symbol::new(id.clone(), tf!("部品 {n}"), 1, layers));
                vec![Item::new(Shape::Symbol { symbol: id, play: Play::Loop, frame: 0.0, speed: 1.0 })]
            }
        })
    }

    fn path(&mut self, p: &usvg::Path, t: Transform, out: &mut Vec<Item>) {
        if !p.is_visible() {
            return;
        }
        let t = t.pre_concat(p.abs_transform());
        let fill = p.fill().and_then(|f| Some((self.paint(f.paint(), f.opacity().get(), &t)?, rule(f.rule()))));
        // 丸い端・丸い角の一様な線は、縁として（太さを変えられる）。ほかの線は、輪郭の形に直す
        let mut line = None;
        let mut outline = None;
        if let Some(s) = p.stroke() {
            let round = s.linecap() == usvg::LineCap::Round && s.linejoin() == usvg::LineJoin::Round && s.dasharray().is_none();
            match (s.paint(), similar(&t).filter(|_| round)) {
                (usvg::Paint::Color(c), Some(k)) => line = Some(Line { color: color(*c, s.opacity().get()), width: ((s.width().get() as f64 * k) * 100.0).round() / 100.0 }),
                _ => {
                    // 大きく描いても角張らないように、細かく分ける
                    let scale = 4.0 * similar(&t).unwrap_or(1.0).max(1.0) as f32;
                    let st = s.to_tiny_skia();
                    let dashed = st.dash.as_ref().and_then(|d| p.data().dash(d, scale));
                    let shape = dashed.as_ref().unwrap_or(p.data()).stroke(&st, scale);
                    outline = shape.and_then(|o| Some(Item::new(Shape::Path { d: path_data(&o, &t), fill: Some(self.paint(s.paint(), s.opacity().get(), &t)?), line: None, rule: FillRule::NonZero })));
                }
            }
        }
        let behind = p.paint_order() == usvg::PaintOrder::StrokeAndFill;
        let d = || path_data(p.data(), &t);
        let own = |fill: Option<Paint>, line: Option<Line>, rule: FillRule| (fill.is_some() || line.is_some()).then(|| Item::new(Shape::Path { d: d(), fill, line, rule }));
        let (f, r) = fill.map_or((None, FillRule::NonZero), |(f, r)| (Some(f), r));
        if behind {
            out.extend(outline.or_else(|| own(None, line, r)));
            out.extend(own(f, None, r));
        } else {
            out.extend(own(f, line, r));
            out.extend(outline);
        }
    }

    fn paint(&mut self, p: &usvg::Paint, opacity: f32, t: &Transform) -> Option<Paint> {
        let (base, kind) = match p {
            usvg::Paint::Color(c) => return Some(Paint::Color(color(*c, opacity))),
            usvg::Paint::Pattern(_) => {
                self.note(tr!("模様の塗り"));
                return None;
            }
            usvg::Paint::LinearGradient(g) => (&***g, GradientKind::Linear),
            usvg::Paint::RadialGradient(g) => (&***g, GradientKind::Radial),
        };
        if base.spread_method() != usvg::SpreadMethod::Pad {
            self.note(tr!("くり返すグラデーション"));
        }
        let m = t.pre_concat(base.transform());
        let at = |x: f32, y: f32| {
            let mut p = Point::from_xy(x, y);
            m.map_point(&mut p);
            [p.x as f64, p.y as f64]
        };
        let det = m.sx as f64 * m.sy as f64 - m.kx as f64 * m.ky as f64;
        let (from, to) = match p {
            usvg::Paint::LinearGradient(g) => {
                // 傾いた変形でも、色の変わる向きが線と直角になるように、終わりの点を求め直す
                let (from, d) = (at(g.x1(), g.y1()), [(g.x2() - g.x1()) as f64, (g.y2() - g.y1()) as f64]);
                let n = (d[0] * d[0] + d[1] * d[1]) * det;
                let v = [(m.sy as f64 * d[0] - m.ky as f64 * d[1]) / n, (m.sx as f64 * d[1] - m.kx as f64 * d[0]) / n];
                let k = v[0] * v[0] + v[1] * v[1];
                (from, [from[0] + v[0] / k, from[1] + v[1] / k])
            }
            usvg::Paint::RadialGradient(g) => {
                if similar(&m).is_none() || (g.fx() - g.cx()).hypot(g.fy() - g.cy()) > g.r().get() * 0.01 {
                    self.note(tr!("つぶれた円・中心のずれた円のグラデーション (丸いものに直しました)"));
                }
                let c = at(g.cx(), g.cy());
                (c, [c[0] + g.r().get() as f64 * det.abs().sqrt(), c[1]])
            }
            _ => return None,
        };
        let short = |v: [f64; 2]| v.map(|v| (v * 100.0).round() / 100.0);
        let stops = base.stops().iter().map(|s| Stop((s.offset().get() as f64 * 1e4).round() / 1e4, color(s.color(), s.opacity().get() * opacity))).collect();
        (from.iter().chain(&to).all(|v| v.is_finite())).then(|| Paint::Gradient(Gradient { kind, from: short(from), to: short(to), stops, extra: Default::default() }))
    }
}

fn rule(r: usvg::FillRule) -> FillRule {
    match r {
        usvg::FillRule::NonZero => FillRule::NonZero,
        usvg::FillRule::EvenOdd => FillRule::EvenOdd,
    }
}

/// 中の図形（まとまりの中も）
fn shapes(nodes: &[usvg::Node], each: &mut dyn FnMut(&usvg::Path)) {
    for n in nodes {
        match n {
            usvg::Node::Path(p) => each(p),
            usvg::Node::Group(g) => shapes(g.children(), each),
            usvg::Node::Text(t) => shapes(t.flattened().children(), each),
            usvg::Node::Image(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::Painter;
    use lemonteavideo_core::animation::Animation;
    use lemonteavideo_core::{Project, SequenceSettings};

    fn tree(body: &str) -> usvg::Tree {
        lemonteavideo_media::svg::parse(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 200 200" width="200" height="200">{body}</svg>"#).as_bytes(), None).unwrap()
    }

    /// 取り込んで描いた絵が、SVG をそのまま描いた絵とほとんど同じ
    #[track_caller]
    fn same(body: &str, notes: &[&str]) -> Imported {
        let t = tree(body);
        let im = import(&t, "pic", "絵");
        assert_eq!(im.notes, notes, "{body}");
        let a = Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 200, height: 200, frame_rate: Animation::default_rate(), timeline_id: None, root: "pic".into(), symbols: im.symbols.clone(), extra: Default::default() };
        a.check().unwrap();
        let p = Project::new("t", SequenceSettings::default());
        let k = 2.0;
        let got = Painter::new(Box::new(|_| None)).draw(&p, &a.scene(0.0), &[k, 0.0, 0.0, k, 0.0, 0.0], 400, 400, true, Some([255, 255, 255, 255])).unwrap();
        let svg = crate::svg::render(&t, 400, 400);
        let mut far = 0;
        let mut sum = 0.0;
        for (a, b) in got.data.chunks(4).zip(svg.data.chunks(4)) {
            let al = b[3] as f64 / 255.0;
            let d = (0..3).map(|c| (a[c] as f64 - (b[c] as f64 * al + 255.0 * (1.0 - al))).abs()).fold(0.0, f64::max);
            far += (d > 40.0) as u32;
            sum += d;
        }
        assert!(sum / 160000.0 < 0.6 && far < 60, "{body}: 平均 {} 大きく違う所 {far}", sum / 160000.0);
        assert!(got.data.chunks(4).filter(|c| c[..3] != [255, 255, 255]).count() > 800, "{body}: 描かれている");
        im
    }

    #[test]
    fn shapes_and_lines() {
        let im = same(r##"<rect x="20" y="30" width="80" height="60" rx="12" fill="#3366cc"/><circle cx="140" cy="120" r="40" fill="none" stroke="#c33" stroke-width="9" stroke-linecap="round" stroke-linejoin="round"/>"##, &[]);
        // 丸い線は、縁のまま（あとから太さを変えられる）
        assert!(matches!(&im.symbols[0].layers[0].cels[0].items[1].shape, Shape::Path { line: Some(l), fill: None, .. } if l.width == 9.0));
        assert_eq!((im.symbols.len(), im.size), (1, (200.0, 200.0)));
        // 角ばった線・破線・つぶれた変形・塗りの後ろの線
        same(r##"<path d="M30 40 L160 40 L100 150 Z" fill="#fc0" stroke="#024" stroke-width="12" stroke-linejoin="miter"/><path d="M20 180 H180" stroke="#080" stroke-width="8" stroke-dasharray="20 9"/>"##, &[]);
        same(r##"<g transform="translate(100 100) scale(2 0.6) rotate(30)"><rect x="-30" y="-30" width="60" height="60" fill="#8cf" stroke="#036" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/></g>"##, &[]);
        same(r##"<path d="M50 50 H150 V150 H50 Z M80 80 H120 V120 H80 Z" fill="#a4f" fill-rule="evenodd" stroke="#000" stroke-width="10" paint-order="stroke"/>"##, &[]);
    }

    #[test]
    fn gradients_groups_and_cuts() {
        same(
            r##"<defs><linearGradient id="a" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#ff0"/><stop offset="0.4" stop-color="#f0f" stop-opacity="0.5"/><stop offset="1" stop-color="#00f"/></linearGradient>
            <radialGradient id="b" gradientUnits="userSpaceOnUse" cx="60" cy="150" r="40"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#060"/></radialGradient></defs>
            <rect x="20" y="20" width="160" height="80" fill="url(#a)"/><circle cx="60" cy="150" r="40" fill="url(#b)"/>"##,
            &[],
        );
        // まとめて薄くする・切り抜く・合成モード・白いマスク
        let im = same(
            r##"<defs><clipPath id="c"><circle cx="70" cy="70" r="50"/></clipPath><mask id="m"><rect x="100" y="100" width="60" height="90" fill="#fff"/></mask></defs>
            <g opacity="0.5"><rect x="10" y="150" width="60" height="40" fill="#f00"/><rect x="40" y="150" width="60" height="40" fill="#00f"/></g>
            <g clip-path="url(#c)"><rect width="200" height="80" fill="#393"/><rect y="80" width="200" height="80" fill="#933"/></g>
            <g style="mix-blend-mode:multiply"><rect x="60" y="60" width="80" height="60" fill="#fc8"/></g>
            <g mask="url(#m)"><circle cx="150" cy="150" r="45" fill="#36f"/></g>"##,
            &[],
        );
        assert_eq!(im.symbols.len(), 5);
        assert!(im.symbols[0].layers.iter().any(|l| l.blend == BlendMode::Multiply));
        assert_eq!(im.symbols[0].layers.iter().filter(|l| l.mask.is_some()).count(), 2);
    }

    /// 取り込めないものは飛ばして、名前を返す
    #[test]
    fn left_out_things_are_named() {
        let t = tree(r##"<defs><pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse"><rect width="5" height="5"/></pattern><filter id="f"><feGaussianBlur stdDeviation="3"/></filter></defs><rect width="50" height="50" fill="url(#p)"/><rect x="60" width="50" height="50" fill="#f00" filter="url(#f)"/>"##);
        let im = import(&t, "x", "");
        assert_eq!(im.notes, ["模様の塗り", "フィルター (影・ぼかしなど)"]);
        assert_eq!(im.symbols[0].layers.iter().flat_map(|l| l.cels[0].items.iter()).count(), 1);
        // アイコンも取り込める
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon/lemontea.svg");
        let im = import(&crate::svg::load(&p).unwrap(), "icon", "");
        assert_eq!(im.notes, ["つぶれた円・中心のずれた円のグラデーション (丸いものに直しました)"]);
        assert!(im.symbols[0].layers.iter().any(|l| !l.cels[0].items.is_empty()));
    }
}

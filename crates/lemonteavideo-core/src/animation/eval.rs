//! ある時刻の絵を求める: 見えている絵を選び、補間・`parent`・入れ子の部品の動きを掛けて、描く順に並べる（`Scene`）

use super::geom::{self, Mat};
use super::*;
use std::collections::HashMap;

/// ある時刻の絵。後ろのものほど上に重なる
#[derive(Clone, Debug)]
pub struct Scene {
    /// 絵の広さ（座標の物差し。はみ出した所は表示しない）
    pub width: u32,
    pub height: u32,
    pub nodes: Vec<Node>,
    /// 中身の印（同じなら同じ絵。描いた画像を使い回すのに使う）
    pub key: u128,
}

impl PartialEq for Scene {
    fn eq(&self, o: &Scene) -> bool {
        (self.width, self.height, self.key) == (o.width, o.height, o.key)
    }
}

#[derive(Clone, Debug)]
pub enum Node {
    Draw(Draw),
    Group(Group),
}

/// 描くもの 1 つ（シンボル以外）
#[derive(Clone, Debug)]
pub struct Draw {
    pub item: Drawn,
    /// その中の座標 → アニメーションの座標
    pub m: Mat,
    pub opacity: f32,
    /// 補間で動いている途中か（文字の画像を、細かく変わる大きさごとに描き直さないようにする）
    pub moving: bool,
}

/// 別の紙に描いてから、まとめて重ねるもの
#[derive(Clone, Debug)]
pub struct Group {
    pub nodes: Vec<Node>,
    pub opacity: f32,
    pub blend: BlendMode,
    /// この形で切り抜く
    pub mask: Option<Vec<Node>>,
    pub mask_invert: bool,
    /// 重ねる代わりに、下のものを消す
    pub erase: bool,
}

/// 描くものの中身: 絵の中のもの（写さずに指す）か、補間で作ったもの
#[derive(Clone, Debug)]
pub enum Drawn {
    Shared(Items, usize),
    Mixed(Arc<Item>, u128),
}

impl Deref for Drawn {
    type Target = Item;
    fn deref(&self) -> &Item {
        match self {
            Drawn::Shared(l, i) => &l[*i],
            Drawn::Mixed(i, _) => i,
        }
    }
}

impl Ease {
    /// 進んだ割合 `t`（0〜1）→ 動きの割合
    pub fn at(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match *self {
            Ease::Linear => t,
            Ease::In => t * t,
            Ease::Out => 1.0 - (1.0 - t) * (1.0 - t),
            Ease::InOut if t < 0.5 => 2.0 * t * t,
            Ease::InOut => 1.0 - 2.0 * (1.0 - t) * (1.0 - t),
            // 端は、ぴったりその値に
            Ease::Bezier(_) if t <= 0.0 || t >= 1.0 => t,
            Ease::Bezier([x1, y1, x2, y2]) => {
                let f = |a: f64, b: f64, u: f64| 3.0 * a * u * (1.0 - u) * (1.0 - u) + 3.0 * b * u * u * (1.0 - u) + u * u * u;
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..32 {
                    let m = (lo + hi) / 2.0;
                    if f(x1, x2, m) < t { lo = m } else { hi = m }
                }
                f(y1, y2, (lo + hi) / 2.0)
            }
        }
    }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn mix_paint(a: &Paint, b: &Paint, t: f64) -> Paint {
    match (a, b) {
        (Paint::Color(a), Paint::Color(b)) => Paint::Color(a.mix(*b, t)),
        (Paint::Gradient(a), Paint::Gradient(b)) if a.kind == b.kind && a.stops.len() == b.stops.len() => Paint::Gradient(Gradient {
            kind: a.kind,
            from: std::array::from_fn(|i| lerp(a.from[i], b.from[i], t)),
            to: std::array::from_fn(|i| lerp(a.to[i], b.to[i], t)),
            stops: a.stops.iter().zip(&b.stops).map(|(a, b)| Stop(lerp(a.0, b.0, t), a.1.mix(b.1, t))).collect(),
            extra: Map::new(),
        }),
        _ => a.clone(),
    }
}

fn mix_shape(a: &Shape, b: &Shape, t: f64) -> Shape {
    match (a, b) {
        (Shape::Stroke { points: p, size, color }, Shape::Stroke { points: q, size: size_b, color: color_b }) => {
            let points = if p.len() == q.len() { Points::raw(p.iter().zip(q.iter()).map(|(a, b)| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t as f32)).collect()) } else { p.clone() };
            Shape::Stroke { points, size: lerp(*size, *size_b, t).max(0.0), color: color.mix(*color_b, t) }
        }
        (Shape::Path { d, fill, line, rule }, Shape::Path { d: d_b, fill: fill_b, line: line_b, .. }) => Shape::Path {
            d: d.mix(d_b, t as f32).unwrap_or_else(|| d.clone()),
            fill: match (fill, fill_b) {
                (Some(a), Some(b)) => Some(mix_paint(a, b, t)),
                (a, _) => a.clone(),
            },
            line: match (line, line_b) {
                (Some(a), Some(b)) => Some(Line { color: a.color.mix(b.color, t), width: lerp(a.width, b.width, t).max(0.0) }),
                (a, _) => a.clone(),
            },
            rule: *rule,
        },
        (Shape::Symbol { symbol, play, frame, speed }, Shape::Symbol { frame: frame_b, .. }) if *play != Play::Still => {
            Shape::Symbol { symbol: symbol.clone(), play: *play, frame: lerp(*frame, *frame_b, t), speed: *speed }
        }
        (Shape::Text(a), Shape::Text(b)) => {
            let mut s = (**a).clone();
            let (o, to) = (&mut s.style, &b.style);
            let color = |a: &mut String, b: &str| {
                if let (Ok(x), Ok(y)) = (a.parse::<Rgba>(), b.parse::<Rgba>()) {
                    *a = x.mix(y, t).to_string();
                }
            };
            color(&mut o.color, &to.color);
            color(&mut o.outline_color, &to.outline_color);
            for (v, w) in [(&mut o.size, to.size), (&mut o.outline_width, to.outline_width), (&mut o.x, to.x), (&mut o.y, to.y)] {
                *v = lerp(*v, w, t);
            }
            (o.size, o.outline_width) = (o.size.max(0.0), o.outline_width.max(0.0));
            Shape::Text(Box::new(s))
        }
        (Shape::Image { media_id, width, height }, Shape::Image { width: w, height: h, .. }) => {
            let m = |a: Option<f64>, b: Option<f64>| a.zip(b).map(|(a, b)| lerp(a, b, t).max(0.0)).or(a);
            Shape::Image { media_id: media_id.clone(), width: m(*width, *w), height: m(*height, *h) }
        }
        _ => a.clone(),
    }
}

/// 2 つの絵の、同じ `id` のものの間（`t` は動きの割合。0〜1 の外にもなる）
fn mix(a: &Item, b: &Item, t: f64, spin: f64) -> Item {
    Item {
        id: a.id.clone(),
        shape: mix_shape(&a.shape, &b.shape, t),
        x: lerp(a.x, b.x, t),
        y: lerp(a.y, b.y, t),
        scale_x: lerp(a.scale_x, b.scale_x, t),
        scale_y: lerp(a.scale_y, b.scale_y, t),
        rotation: lerp(a.rotation, b.rotation, t) + 360.0 * spin * t,
        origin: std::array::from_fn(|i| lerp(a.origin[i], b.origin[i], t)),
        opacity: lerp(a.opacity, b.opacity, t).clamp(0.0, 1.0),
        parent: a.parent.clone(),
        erase: a.erase,
        extra: Map::new(),
    }
}

/// 自作のトランジションの、ある時刻の絵を、映像を挟んで重ねる順に分けたもの（`Animation::sheets`。下から順）
#[derive(Clone, Debug)]
pub struct Sheet {
    pub kind: SheetKind,
    pub opacity: f32,
    pub blend: BlendMode,
    /// 切り抜く形と、その外側を残すか
    pub mask: Option<(Scene, bool)>,
}

#[derive(Clone, Debug)]
pub enum SheetKind {
    Picture(Scene),
    /// 前・次の映像。`m` は、ステージいっぱいに置いた映像を動かす変形（ステージの座標）
    Input { which: InputKind, m: Mat },
}

/// 絵の中のもの 1 つ（`Animation::parts`）
#[derive(Clone, Debug)]
pub struct Part {
    /// その中の座標 → シンボルの座標（`parent` の動きも含む）
    pub m: Mat,
    /// それだけを描く並び
    pub nodes: Vec<Node>,
}

/// 見えているもの 1 つ
struct Now<'a> {
    item: Drawn,
    moving: bool,
    layer: &'a AnimLayer,
    cel: usize,
}

impl Now<'_> {
    /// 置いたものが現れたフレーム: 前の絵にも同じ `id`・同じ部品があれば、そこから続いている
    fn since(&self) -> u32 {
        let mut i = self.cel;
        if let (Some(id), Shape::Symbol { symbol, .. }) = (&self.item.id, &self.item.shape) {
            let same = |x: &Item| x.id.as_ref() == Some(id) && matches!(&x.shape, Shape::Symbol { symbol: s, play: Play::Once, .. } if s == symbol);
            while i > 0 && self.layer.cels[i - 1].items.iter().any(same) {
                i -= 1;
            }
        }
        self.layer.cels[i].at
    }

    /// `parent` の動きを掛けた動きと、動いている途中か
    fn world(&self, by_id: &HashMap<&str, &Now>, depth: u32) -> (Mat, bool) {
        let own = self.item.matrix();
        match self.item.parent.as_deref().filter(|_| depth < MAX_DEPTH).and_then(|p| by_id.get(p)) {
            Some(p) => {
                let (w, moving) = p.world(by_id, depth + 1);
                (geom::mul(&w, &own), moving || self.moving)
            }
            None => (own, self.moving),
        }
    }
}

/// レイヤーの、フレーム `f` に見えているもの
fn now(l: &AnimLayer, f: f64) -> Vec<Now<'_>> {
    let Some(i) = l.cel_at(f) else { return Vec::new() };
    let c = &l.cels[i];
    let next = c.tween.as_ref().zip(l.cels.get(i + 1));
    let to: HashMap<&str, usize> = next.iter().flat_map(|(_, n)| n.items.iter().enumerate()).filter_map(|(j, x)| Some((x.id.as_deref()?, j))).collect();
    let one = |(k, it): (usize, &Item)| {
        let still = |c: &Cel| Now { item: Drawn::Shared(c.items.clone(), k), moving: false, layer: l, cel: i };
        let Some((tw, n)) = next else { return still(c) };
        let Some(&j) = it.id.as_deref().and_then(|id| to.get(id)) else { return still(c) };
        // 動かないものは、そのまま使う（描いた絵を使い回せる）
        if tw.spin == 0.0 && n.items[j] == *it {
            return still(c);
        }
        let t = tw.ease.at((f - c.at as f64) / (n.at - c.at).max(1) as f64);
        let mut key = Key::default();
        for v in [c.items.key(), n.items.key()] {
            key.num((v >> 64) as u64);
            key.num(v as u64);
        }
        key.num(k as u64);
        key.num(j as u64);
        key.f(t);
        key.f(tw.spin);
        Now { item: Drawn::Mixed(Arc::new(mix(it, &n.items[j], t, tw.spin)), key.done()), moving: true, layer: l, cel: i }
    };
    c.items.iter().enumerate().map(one).collect()
}

/// シンボル 1 つの中を並べるときの、外からの値
#[derive(Clone, Copy)]
struct Ctx<'a> {
    /// 外側の時間（フレーム。くり返しても戻らない）と、シンボルの中のフレーム
    t: f64,
    f: f64,
    m: Mat,
    moving: bool,
    /// 開いているシンボルと、それを置いた所
    place: Option<&'a Place<'a>>,
}

/// シンボルの入れ子
struct Place<'a> {
    s: &'a Symbol,
    up: Option<&'a Place<'a>>,
}

impl Ctx<'_> {
    /// シンボル `s` を、ここに置けるか。自分の中に自分が入った（壊れた）ものは描かない（いくつも入っていると、段ごとに何倍にもなる）
    fn can_hold(&self, s: &Symbol) -> bool {
        let mut depth = 0;
        let mut p = self.place;
        while let Some(x) = p {
            if std::ptr::eq(x.s, s) {
                return false;
            }
            (p, depth) = (x.up, depth + 1);
        }
        depth <= MAX_DEPTH
    }
}

fn symbol(a: &Animation, s: &Symbol, t: f64, m: Mat, moving: bool, up: Option<&Place>, out: &mut Vec<Node>) {
    let len = s.length.max(1) as f64;
    let f = t.rem_euclid(len);
    let own = Place { s, up };
    let cx = Ctx { t, f: if f < len { f } else { 0.0 }, m, moving, place: Some(&own) };
    // 隠したレイヤーとマスクのレイヤーのものも、`parent` の相手になる
    let shown: Vec<Vec<Now>> = s.layers.iter().map(|l| now(l, cx.f)).collect();
    let linked = shown.iter().flatten().any(|n| n.item.parent.is_some());
    let by_id: HashMap<&str, &Now> = if linked { shown.iter().flatten().filter_map(|n| Some((n.item.id.as_deref()?, n))).collect() } else { HashMap::new() };
    for i in 0..s.layers.len() {
        layer(a, s, i, &shown, &by_id, &cx, out);
    }
}

/// シンボル `s` のレイヤー `i` の絵。`shown` は、レイヤーごとの見えているもの
fn layer(a: &Animation, s: &Symbol, i: usize, shown: &[Vec<Now>], by_id: &HashMap<&str, &Now>, cx: &Ctx, out: &mut Vec<Node>) {
    let (l, own) = (&s.layers[i], &shown[i]);
    if l.hidden || own.is_empty() || l.opacity <= 0.0 || s.is_mask(&l.id) {
        return;
    }
    let mask = l.mask.as_deref().and_then(|m| s.layers.iter().position(|x| x.id == m));
    if mask.is_none() && l.opacity >= 1.0 && l.blend.is_normal() && !own.iter().any(|n| n.item.erase) {
        items(a, own, by_id, cx, out);
        return;
    }
    let list = |v: &[Now]| {
        let mut o = Vec::new();
        items(a, v, by_id, cx, &mut o);
        o
    };
    let nodes = list(own);
    if !nodes.is_empty() {
        out.push(Node::Group(Group { nodes, opacity: l.opacity as f32, blend: l.blend, mask: mask.map(|k| list(&shown[k])), mask_invert: l.mask_invert, erase: false }));
    }
}

fn items(a: &Animation, now: &[Now], by_id: &HashMap<&str, &Now>, cx: &Ctx, out: &mut Vec<Node>) {
    for n in now {
        let it: &Item = &n.item;
        if it.opacity <= 0.0 {
            continue;
        }
        let (w, moving) = n.world(by_id, 0);
        let (m, moving) = (geom::mul(&cx.m, &w), moving || cx.moving);
        let Shape::Symbol { symbol: id, play, frame, speed } = &it.shape else {
            out.push(Node::Draw(Draw { item: n.item.clone(), m, opacity: it.opacity as f32, moving }));
            continue;
        };
        let Some(s) = a.symbol(id).filter(|s| cx.can_hold(s)) else { continue };
        let t = match play {
            Play::Still => *frame,
            Play::Once => ((cx.f - n.since() as f64) * speed + frame).clamp(0.0, s.length.max(1) as f64 - 1.0),
            Play::Loop => cx.t * speed + frame,
        };
        if it.opacity >= 1.0 && !it.erase {
            symbol(a, s, t, m, moving, cx.place, out);
            continue;
        }
        let mut nodes = Vec::new();
        symbol(a, s, t, m, moving, cx.place, &mut nodes);
        if !nodes.is_empty() {
            out.push(Node::Group(Group { nodes, opacity: it.opacity as f32, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: it.erase }));
        }
    }
}

fn digest(nodes: &[Node], k: &mut Key) {
    k.num(nodes.len() as u64);
    for n in nodes {
        match n {
            Node::Draw(d) => {
                let (id, i) = match &d.item {
                    Drawn::Shared(l, i) => (l.key(), *i as u64),
                    Drawn::Mixed(_, id) => (*id, u64::MAX),
                };
                for v in [1, (id >> 64) as u64, id as u64, i, d.opacity.to_bits() as u64] {
                    k.num(v);
                }
                d.m.iter().for_each(|v| k.f(*v));
            }
            Node::Group(g) => {
                for v in [2, g.opacity.to_bits() as u64, g.blend.code() as u64, g.mask_invert as u64, g.erase as u64, g.mask.is_some() as u64] {
                    k.num(v);
                }
                digest(&g.nodes, k);
                digest(g.mask.as_deref().unwrap_or(&[]), k);
            }
        }
    }
}

/// `split` で分けたもの: 前・次の映像 1 つか、続いた絵
struct Piece {
    input: Option<(InputKind, Mat)>,
    nodes: Vec<Node>,
    opacity: f32,
    /// 映像の上に重なった消しゴム
    holes: Vec<Node>,
}

/// `nodes` を、前・次の映像の所で分ける。映像の入った部品は中を開く（部品ごとの切り抜き・混ぜ方は、映像には効かない）
fn split(nodes: Vec<Node>, opacity: f32, out: &mut Vec<Piece>) {
    let first = out.len();
    let mut run = Vec::new();
    let end = |run: &mut Vec<Node>, out: &mut Vec<Piece>| {
        // 消しゴムだけのものは、何も描かない（下の絵と映像には、もう当ててある）
        let nodes = std::mem::take(run);
        if !nodes.iter().all(erases) {
            out.push(Piece { input: None, nodes, opacity, holes: Vec::new() });
        }
    };
    for n in nodes {
        match n {
            Node::Draw(d) if matches!(d.item.shape, Shape::Input { .. }) => {
                end(&mut run, out);
                if let Shape::Input { which } = d.item.shape {
                    out.push(Piece { input: Some((which, d.m)), nodes: Vec::new(), opacity: opacity * d.opacity, holes: Vec::new() });
                }
            }
            Node::Group(g) if has_input(&g.nodes) => {
                end(&mut run, out);
                split(g.nodes, opacity * g.opacity, out);
            }
            n => {
                if erases(&n) {
                    // 同じ所（レイヤーか部品）の、下のものをすべて消す
                    for p in &mut out[first..] {
                        (if p.input.is_some() { &mut p.holes } else { &mut p.nodes }).push(n.clone());
                    }
                }
                run.push(n);
            }
        }
    }
    end(&mut run, out);
}

fn erases(n: &Node) -> bool {
    match n {
        Node::Draw(d) => d.item.erase,
        Node::Group(g) => g.erase,
    }
}

/// 消しゴムを、ふつうに描くものに（消す所の形）
fn solid(n: &Node) -> Node {
    match n {
        Node::Draw(d) => {
            let mut k = Key::default();
            k.num(3);
            digest(std::slice::from_ref(n), &mut k);
            Node::Draw(Draw { item: Drawn::Mixed(Arc::new(Item { erase: false, ..(*d.item).clone() }), k.done()), ..d.clone() })
        }
        Node::Group(g) => Node::Group(Group { erase: false, ..g.clone() }),
    }
}

/// 切り抜く形 `mask`（外側を残すか）と、消しゴム `holes` を、1 つの切り抜く形に
fn pierced(mask: Option<&(Vec<Node>, bool)>, holes: &[Node]) -> Option<(Vec<Node>, bool)> {
    if holes.is_empty() {
        return mask.cloned();
    }
    Some(match mask {
        // 形の中の、消していない所
        Some((m, false)) => (vec![Node::Group(Group { nodes: m.iter().chain(holes).cloned().collect(), opacity: 1.0, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: false })], false),
        // 形と消した所の、どちらでもない所
        m => (m.iter().flat_map(|m| m.0.iter().cloned()).chain(holes.iter().map(solid)).collect(), true),
    })
}

fn has_input(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| match n {
        Node::Draw(d) => matches!(d.item.shape, Shape::Input { .. }),
        Node::Group(g) => has_input(&g.nodes),
    })
}

/// 並びの中身の印（同じなら同じ絵）
pub fn nodes_key(nodes: &[Node]) -> u128 {
    let mut k = Key::default();
    digest(nodes, &mut k);
    k.done()
}

/// 名前の印（`Drawn::Mixed` の 2 つ目に使う）
pub fn text_key(s: &str) -> u128 {
    let mut k = Key::default();
    k.bytes(s.as_bytes());
    k.done()
}

/// `nodes` をまとめて動かす（`m` は、`nodes` の座標 → 新しい座標）
pub fn moved(mut nodes: Vec<Node>, m: &Mat) -> Vec<Node> {
    for n in &mut nodes {
        match n {
            Node::Draw(d) => d.m = geom::mul(m, &d.m),
            Node::Group(g) => {
                g.nodes = moved(std::mem::take(&mut g.nodes), m);
                g.mask = g.mask.take().map(|k| moved(k, m));
            }
        }
    }
    nodes
}

/// 前・次の映像の代わりに見本の絵（色と、「前の映像」「次の映像」の文字）を、文字の代わりに見本の字を描くようにする（作画の画面・一覧・AI に見せる絵）
/// `font` は、見本の字のフォントの指定（`TextStyle::font`。空なら既定のフォント。既定のものは日本語用で、韓国語・タイ語などの字がない）
pub fn samples(nodes: Vec<Node>, width: u32, height: u32, font: &str) -> Vec<Node> {
    if !has_input(&nodes) {
        return nodes;
    }
    let (w, h) = (width as f64, height as f64);
    let stand = |which: InputKind| -> Items {
        let (name, a, b) = match which {
            InputKind::From => (tr!("前の映像"), Rgba([0x31, 0x50, 0x7a, 255]), Rgba([0x8a, 0xb6, 0xd6, 255])),
            InputKind::To => (tr!("次の映像"), Rgba([0x7a, 0x3d, 0x5c, 255]), Rgba([0xf0, 0xb7, 0xa4, 255])),
            InputKind::Text => {
                let style = TextStyle { font: font.into(), size: w.min(h) / 2.0, color: "#2B3A67".into(), outline_width: 0.0, ..Default::default() };
                return vec![Item::new(Shape::Text(Box::new(TextShape { text: tr!("あ").into(), style })))].into();
            }
        };
        let path = |d: String, fill: Paint| Item::new(Shape::Path { d: d.parse().unwrap_or_default(), fill: Some(fill), line: None, rule: FillRule::NonZero });
        let back = Paint::Gradient(Gradient { kind: GradientKind::Linear, from: [0.0, 0.0], to: [w, h], stops: vec![Stop(0.0, a), Stop(1.0, b)], extra: Map::new() });
        let mut v = vec![path(format!("M 0 0 H {w} V {h} H 0 Z"), back)];
        for i in 0..9 {
            let k = w.min(h) / 540.0;
            // 選んだときの枠がステージの大きさになるように、はみ出さない所に
            let r = (30.0 + i as f64 * 9.0) * k;
            let (x, y) = ((w * (0.08 + i as f64 * 0.115)).clamp(r, w - r), (h * (0.2 + (i * 137 % 330) as f64 / 540.0)).clamp(r, h - r));
            v.push(path(format!("M {} {y} a {r} {r} 0 1 0 {} 0 a {r} {r} 0 1 0 {} 0 Z", x - r, 2.0 * r, -2.0 * r), Paint::Color(Rgba([255, 255, 255, 34]))));
        }
        let mut text = Item::new(Shape::Text(Box::new(TextShape { text: name.into(), style: TextStyle { font: font.into(), size: w.min(h) * 0.14, color: "#FFFFFF".into(), outline_width: 0.0, ..Default::default() } })));
        (text.x, text.y) = (w / 2.0, h / 2.0);
        v.push(text);
        v.into()
    };
    let all = [InputKind::From, InputKind::To, InputKind::Text].map(stand);
    fn swap(nodes: Vec<Node>, all: &[Items; 3]) -> Vec<Node> {
        nodes
            .into_iter()
            .flat_map(|n| match n {
                Node::Draw(d) => match d.item.shape {
                    Shape::Input { which } => {
                        let l = &all[which as usize];
                        // 薄くした映像は、見本をまとめてから薄くする
                        let nodes: Vec<Node> = (0..l.len()).map(|i| Node::Draw(Draw { item: Drawn::Shared(l.clone(), i), m: geom::mul(&d.m, &l[i].matrix()), opacity: 1.0, moving: d.moving })).collect();
                        if d.opacity >= 1.0 { nodes } else { vec![Node::Group(Group { nodes, opacity: d.opacity, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: false })] }
                    }
                    _ => vec![Node::Draw(d)],
                },
                Node::Group(mut g) => {
                    g.nodes = swap(g.nodes, all);
                    g.mask = g.mask.map(|m| swap(m, all));
                    vec![Node::Group(g)]
                }
            })
            .collect()
    }
    swap(nodes, &all)
}

impl Animation {
    /// 自作のトランジションの、フレーム `f`（0 〜 長さ。最後は、`length` に置いた絵）の絵を、映像を挟んで重ねる順に。絵だけのレイヤーが続く所は 1 枚にまとめる
    pub fn sheets(&self, f: f64) -> Vec<Sheet> {
        let Some(s) = self.symbol(&self.root) else { return Vec::new() };
        let f = f.clamp(0.0, s.length.max(1) as f64);
        let cx = Ctx { t: f, f, m: geom::IDENTITY, moving: false, place: None };
        let shown: Vec<Vec<Now>> = s.layers.iter().map(|l| now(l, f)).collect();
        let by_id: HashMap<&str, &Now> = shown.iter().flatten().filter_map(|n| Some((n.item.id.as_deref()?, n))).collect();
        let list = |v: &[Now]| {
            let mut o = Vec::new();
            items(self, v, &by_id, &cx, &mut o);
            o
        };
        let scene = |nodes: Vec<Node>| {
            let mut key = Key::default();
            digest(&nodes, &mut key);
            Scene { width: self.width, height: self.height, nodes, key: key.done() }
        };
        let mut out: Vec<Sheet> = Vec::new();
        // まとめている途中の絵
        let mut run: Vec<Node> = Vec::new();
        for (l, own) in s.layers.iter().zip(&shown) {
            if l.hidden || own.is_empty() || l.opacity <= 0.0 || s.is_mask(&l.id) {
                continue;
            }
            let nodes = list(own);
            if nodes.is_empty() {
                continue;
            }
            let mask = l.mask.as_deref().and_then(|m| s.layers.iter().position(|x| x.id == m)).map(|k| list(&shown[k]));
            if !has_input(&nodes) {
                let plain = mask.is_none() && l.opacity >= 1.0 && !own.iter().any(|n| n.item.erase);
                let own = if plain { nodes } else { vec![Node::Group(Group { nodes, opacity: l.opacity as f32, blend: BlendMode::Normal, mask, mask_invert: l.mask_invert, erase: false })] };
                if l.blend.is_normal() {
                    run.extend(own);
                    continue;
                }
                if !run.is_empty() {
                    out.push(Sheet { kind: SheetKind::Picture(scene(std::mem::take(&mut run))), opacity: 1.0, blend: BlendMode::Normal, mask: None });
                }
                out.push(Sheet { kind: SheetKind::Picture(scene(own)), opacity: 1.0, blend: l.blend, mask: None });
                continue;
            }
            if !run.is_empty() {
                out.push(Sheet { kind: SheetKind::Picture(scene(std::mem::take(&mut run))), opacity: 1.0, blend: BlendMode::Normal, mask: None });
            }
            let mask = mask.map(|m| (m, l.mask_invert));
            let mut parts = Vec::new();
            split(nodes, 1.0, &mut parts);
            for p in parts {
                let kind = match p.input {
                    Some((which, m)) => SheetKind::Input { which, m },
                    None => SheetKind::Picture(scene(p.nodes)),
                };
                let mask = pierced(mask.as_ref(), &p.holes).map(|(m, outside)| (scene(m), outside));
                out.push(Sheet { kind, opacity: p.opacity * l.opacity as f32, blend: l.blend, mask });
            }
        }
        if !run.is_empty() {
            out.push(Sheet { kind: SheetKind::Picture(scene(run)), opacity: 1.0, blend: BlendMode::Normal, mask: None });
        }
        out
    }

    /// 自作の文字の出し方・消し方の、フレーム `f`（0 〜 長さ。最後は、`length` に置いた絵）の絵を、ステージのレイヤーごとに（下から）
    pub fn layers_at(&self, f: f64) -> Vec<Vec<Node>> {
        let Some(s) = self.symbol(&self.root) else { return Vec::new() };
        let f = f.clamp(0.0, s.length.max(1) as f64);
        let cx = Ctx { t: f, f, m: geom::IDENTITY, moving: false, place: None };
        let shown: Vec<Vec<Now>> = s.layers.iter().map(|l| now(l, f)).collect();
        let by_id: HashMap<&str, &Now> = shown.iter().flatten().filter_map(|n| Some((n.item.id.as_deref()?, n))).collect();
        (0..s.layers.len())
            .map(|i| {
                let mut out = Vec::new();
                layer(self, s, i, &shown, &by_id, &cx, &mut out);
                out
            })
            .collect()
    }

    /// ステージのレイヤーごとに、文字（`InputKind::Text`）を置いているか（置いた部品の中にあるものも）
    pub fn text_layers(&self) -> Vec<bool> {
        fn has(a: &Animation, l: &AnimLayer, seen: &mut Vec<String>) -> bool {
            l.cels.iter().flat_map(|c| c.items.iter()).any(|i| match &i.shape {
                Shape::Input { which: InputKind::Text } => true,
                Shape::Symbol { symbol, .. } if !seen.contains(symbol) => {
                    seen.push(symbol.clone());
                    a.symbol(symbol).is_some_and(|s| s.layers.iter().any(|l| has(a, l, seen)))
                }
                _ => false,
            })
        }
        self.symbol(&self.root).map(|s| s.layers.iter().map(|l| has(self, l, &mut Vec::new())).collect()).unwrap_or_default()
    }

    /// 時刻 `t`（フレーム。ステージの長さを過ぎたらくり返す。続けて増える値を渡すと、中の部品のくり返しは途切れない）の絵
    pub fn scene(&self, t: f64) -> Scene {
        self.scene_of(&self.root, t)
    }

    /// シンボル `id` の絵を、描く順に並べただけのもの（`Scene::key` は求めない。描いている途中の、毎フレーム変わる絵に使う）
    pub fn nodes(&self, id: &str, t: f64) -> Vec<Node> {
        let mut nodes = Vec::new();
        if let Some(s) = self.symbol(id) {
            symbol(self, s, if t.is_finite() { t } else { 0.0 }, geom::IDENTITY, false, None, &mut nodes);
        }
        nodes
    }

    /// シンボル `id` のレイヤー `layer`（番号）の、フレーム `f` に見えている絵の中のもの 1 つずつ（並びは絵の `items` と同じ）。
    /// 画面で選ぶときに使うので、不透明度は掛けず、消しゴムの線も「描くもの」として返す
    pub fn parts(&self, id: &str, layer: usize, f: f64) -> Vec<Part> {
        let Some(s) = self.symbol(id) else { return Vec::new() };
        let shown: Vec<Vec<Now>> = s.layers.iter().map(|l| now(l, f)).collect();
        let by_id: HashMap<&str, &Now> = shown.iter().flatten().filter_map(|n| Some((n.item.id.as_deref()?, n))).collect();
        let cx = Ctx { t: f, f, m: geom::IDENTITY, moving: false, place: None };
        let one = |n: &Now| {
            let plain = Item { opacity: 1.0, erase: false, ..(*n.item).clone() };
            let plain = Now { item: Drawn::Mixed(Arc::new(plain), 0), moving: n.moving, layer: n.layer, cel: n.cel };
            let mut nodes = Vec::new();
            items(self, std::slice::from_ref(&plain), &by_id, &cx, &mut nodes);
            Part { m: n.world(&by_id, 0).0, nodes }
        };
        shown.get(layer).map(|v| v.iter().map(one).collect()).unwrap_or_default()
    }

    /// シンボル `id` のレイヤー `layer`（番号）だけの、フレーム `f` の絵。隠していても描き、不透明度・マスクは掛けない（前後の絵を透かすとき）
    pub fn layer_nodes(&self, id: &str, layer: usize, f: f64) -> Vec<Node> {
        let Some(s) = self.symbol(id) else { return Vec::new() };
        let shown: Vec<Vec<Now>> = s.layers.iter().map(|l| now(l, f)).collect();
        let Some(own) = shown.get(layer) else { return Vec::new() };
        let by_id: HashMap<&str, &Now> = shown.iter().flatten().filter_map(|n| Some((n.item.id.as_deref()?, n))).collect();
        let mut nodes = Vec::new();
        items(self, own, &by_id, &Ctx { t: f, f, m: geom::IDENTITY, moving: false, place: None }, &mut nodes);
        if own.iter().any(|n| n.item.erase) {
            nodes = vec![Node::Group(Group { nodes, opacity: 1.0, blend: BlendMode::Normal, mask: None, mask_invert: false, erase: false })];
        }
        nodes
    }

    /// シンボル `id` のレイヤー `layer`（番号）の、フレーム `f` に見えているもの。補間の途中なら、その間の形
    pub fn items_at(&self, id: &str, layer: usize, f: f64) -> Vec<Item> {
        self.symbol(id).and_then(|s| s.layers.get(layer)).map(|l| now(l, f).iter().map(|n| (*n.item).clone()).collect()).unwrap_or_default()
    }

    /// シンボル `id` だけの絵
    pub fn scene_of(&self, id: &str, t: f64) -> Scene {
        let nodes = self.nodes(id, t);
        let mut key = Key::default();
        digest(&nodes, &mut key);
        Scene { width: self.width, height: self.height, nodes, key: key.done() }
    }

    /// 素材の中の時刻 `end` で終わるクリップの、`local` に見せるフレーム。くり返しの終わりに、1 フレームに満たない端数があるときは、頭の絵に
    /// 戻らず、最後の絵のまま（フレームレートを変えると、1 回分の長さで置いたクリップでも、端数が出る）。静止画は、`end` が `local` と同じ
    pub fn clip_frame_until(&self, local: Rational, end: Rational, play: ClipPlay, snap: bool) -> f64 {
        let t = self.clip_frame(local, play, snap);
        if local >= end {
            return t;
        }
        let (len, all) = (self.length() as f64, (end * self.frame_rate).as_f64());
        let whole = ((all + 1e-6) / len).floor() * len;
        let short = play == ClipPlay::Loop && whole > 0.0 && all - whole < 1.0 - 1e-6;
        if short && t >= whole - 1e-6 && t <= all { whole - 1.0 } else { t }
    }

    /// 置いたクリップの、素材の中の時刻 `local`（秒）に見せるフレーム（`scene` に渡す値）
    pub fn clip_frame(&self, local: Rational, play: ClipPlay, snap: bool) -> f64 {
        let t = (local * self.frame_rate).as_f64();
        let t = if snap { (t + 1e-6).floor() } else { t };
        match play {
            ClipPlay::Loop => t,
            ClipPlay::Once => t.clamp(0.0, self.length() as f64 - 1.0),
        }
    }
}

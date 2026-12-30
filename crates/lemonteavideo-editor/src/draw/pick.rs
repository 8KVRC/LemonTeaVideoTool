//! 絵の中のものを選ぶ・動かす計算: 押した所にあるもの、選んだものの枠、枠のつまみでの移動・拡大・回転。

use lemonteavideo_core::Project;
use lemonteavideo_core::animation::{Item, Mat, Node, Part, Scene, Shape, geom};
use lemonteavideo_render::vector::Painter;

type P = [f64; 2];

fn scene(nodes: Vec<Node>) -> Scene {
    Scene { width: 1, height: 1, nodes, key: 0 }
}

/// `nodes` の全体に `m` を掛ける
pub fn moved(nodes: &[Node], m: &Mat) -> Vec<Node> {
    nodes
        .iter()
        .map(|n| match n {
            Node::Draw(d) => {
                let mut d = d.clone();
                d.m = geom::mul(m, &d.m);
                Node::Draw(d)
            }
            Node::Group(g) => {
                let mut o = g.clone();
                o.nodes = moved(&g.nodes, m);
                o.mask = g.mask.as_ref().map(|k| moved(k, m));
                Node::Group(o)
            }
        })
        .collect()
}

/// 点 `at` のまわり `r`（どちらもシンボルの座標）に、そのものの絵があるか。`zoom` は座標の 1 の画素の数
pub fn touches(t: &mut Painter, p: &Project, part: &Part, at: P, r: f64, zoom: f64) -> bool {
    let n = ((r * zoom * 2.0).ceil() as u32).clamp(3, 64);
    let k = n as f64 / (r * 2.0);
    let Ok(img) = t.draw(p, &scene(part.nodes.clone()), &[k, 0.0, 0.0, k, (r - at[0]) * k, (r - at[1]) * k], n, n, false, None) else { return false };
    let c = n as f64 / 2.0;
    img.data.chunks_exact(4).enumerate().any(|(i, px)| px[3] > 40 && ((i as u32 % n) as f64 + 0.5 - c).hypot((i as u32 / n) as f64 + 0.5 - c) <= c)
}

/// `nodes` の絵の範囲 [左, 上, 右, 下]。線と塗りは計算で、文字と画像は描く大きさから
pub fn bounds(t: &mut Painter, p: &Project, nodes: Vec<Node>) -> Option<[f64; 4]> {
    fn walk(nodes: &[Node], all: &mut Option<[f64; 4]>, rest: &mut Vec<Node>) {
        for n in nodes {
            match n {
                Node::Draw(d) if d.item.erase => {}
                Node::Draw(d) => match outline(&d.item, &d.m) {
                    Some(b) => *all = Some(join(*all, b)),
                    None => rest.push(n.clone()),
                },
                Node::Group(g) => walk(&g.nodes, all, rest),
            }
        }
    }
    let (mut all, mut rest) = (None, Vec::new());
    walk(&nodes, &mut all, &mut rest);
    if !rest.is_empty() {
        let s = scene(rest);
        // 細かく測り、遠くまであるものは粗く
        let b = match t.bounds_at(p, &s, 8.0).ok().flatten() {
            Some(b) if b.iter().any(|v| v.abs() > 6000.0) => t.bounds_at(p, &s, 1.0).ok().flatten(),
            b => b,
        };
        all = b.map(|b| join(all, b)).or(all);
    }
    all
}

/// 線・塗りの、`m` を掛けたあとの範囲。ほかの種類は None
fn outline(it: &Item, m: &Mat) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    // 半径 `r` の円は、変形すると楕円になる
    let (ex, ey) = (m[0].hypot(m[2]), m[1].hypot(m[3]));
    let mut put = |p: P, r: f64| {
        let q = geom::apply(m, p);
        b = Some(join(b, [q[0] - r * ex, q[1] - r * ey, q[0] + r * ex, q[1] + r * ey]));
    };
    match &it.shape {
        Shape::Stroke { points, size, .. } => {
            let v: Vec<super::stroke::Pt> = points.iter().map(|p| p.map(f64::from)).collect();
            let long = v.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).fold(0.0, f64::max);
            super::stroke::finer(&v, (long / 8.0).max(0.5)).iter().for_each(|p| put([p[0], p[1]], p[2] * size / 2.0));
        }
        Shape::Path { d, line, .. } => {
            let r = line.as_ref().map_or(0.0, |l| l.width / 2.0);
            let mut at = [0.0; 2];
            for s in &d.0 {
                let (p, n) = s.points();
                let q: Vec<P> = std::iter::once(at).chain(p[..n].iter().map(|p| p.map(f64::from))).collect();
                // 曲線は、細かく分けた点で（ド・カステリョ）
                let steps = if n > 1 { 16 } else { 1 };
                for i in 1..=steps {
                    let t = i as f64 / steps as f64;
                    let mut c = q.clone();
                    while c.len() > 1 {
                        c = c.windows(2).map(|w| [w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t]).collect();
                    }
                    if n > 0 {
                        put(c[0], r);
                    }
                }
                if n > 0 {
                    at = q[n];
                }
            }
        }
        _ => return None,
    }
    b
}

pub fn join(a: Option<[f64; 4]>, b: [f64; 4]) -> [f64; 4] {
    a.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// 選んだものの枠。1 つなら、そのものの向きに合わせた枠、いくつもならまっすぐな枠
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// 枠の座標 → シンボルの座標
    pub m: Mat,
    /// 枠の座標での範囲
    pub b: [f64; 4],
    /// 回転の中心（シンボルの座標）
    pub pivot: P,
    pub single: bool,
}

/// つまみ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Move,
    /// 四隅（横 -1 / 1、縦 -1 / 1）と、辺の真ん中（どちらかが 0。1 つだけ選んだとき）
    Size(i8, i8),
    Rotate,
    /// 回転の中心
    Pivot,
}

impl Frame {
    /// 選んだもの `sel`（並びの番号）の枠
    pub fn of(t: &mut Painter, p: &Project, items: &[Item], parts: &[Part], sel: &[usize]) -> Option<Frame> {
        if let [k] = sel {
            let (it, part) = (items.get(*k)?, parts.get(*k)?);
            if let Some(b) = geom::invert(&part.m).and_then(|i| bounds(t, p, moved(&part.nodes, &i))) {
                return Some(Frame { m: part.m, b, pivot: geom::apply(&part.m, pivot_of(it, b)), single: true });
            }
        }
        let mut all = None;
        for k in sel {
            if let Some(b) = parts.get(*k).and_then(|x| bounds(t, p, x.nodes.clone())) {
                all = Some(join(all, b));
            }
        }
        let b = all?;
        Some(Frame { m: geom::IDENTITY, b, pivot: [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0], single: false })
    }

    /// 枠の上の点（横・縦とも -1 〜 1）の、シンボルの座標
    pub fn at(&self, x: f64, y: f64) -> P {
        let b = &self.b;
        geom::apply(&self.m, [(b[0] + b[2]) / 2.0 + (b[2] - b[0]) / 2.0 * x, (b[1] + b[3]) / 2.0 + (b[3] - b[1]) / 2.0 * y])
    }

    /// 出すつまみ
    pub fn sizes(&self) -> impl Iterator<Item = (i8, i8)> {
        let single = self.single;
        [(-1, -1), (1, -1), (1, 1), (-1, 1), (0, -1), (1, 0), (0, 1), (-1, 0)].into_iter().filter(move |(x, y)| single || (*x != 0 && *y != 0))
    }
}

/// 回転の中心（そのものの中の座標）。部品と、もう決めてあるものはその所、ほかは枠の真ん中
fn pivot_of(it: &Item, b: [f64; 4]) -> P {
    if it.origin != [0.0; 2] || matches!(it.shape, Shape::Symbol { .. } | Shape::Text(_) | Shape::Image { .. }) { it.origin } else { [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0] }
}

/// 見た目を変えずに、回転の中心を `o`（そのものの中の座標）にする
pub fn with_origin(it: &Item, o: P) -> Item {
    let at = geom::apply(&it.matrix(), o);
    // 回転の中心は、動かしたあとも x + origin にある
    Item { origin: o, x: at[0] - o[0], y: at[1] - o[1], ..it.clone() }
}

/// つまみを `from` から `to`（シンボルの座標）へ動かしたときの、選んだものの新しい値。
/// `parts` は動かす前の動き、`even` は縦横を同じ割合に（四隅はふつう同じ割合で、Shift で自由に。回転は 15 度ずつ）
pub fn drag(grip: Grip, f: &Frame, items: &[Item], parts: &[Part], sel: &[usize], from: P, to: P, shift: bool) -> Vec<Item> {
    let by = [to[0] - from[0], to[1] - from[1]];
    // 親の動きを除いた座標での、シンボルの座標の動き
    let parent = |k: usize| geom::invert(&items[k].matrix()).map_or(geom::IDENTITY, |i| geom::mul(&parts[k].m, &i));
    let shifted = |k: usize, d: P| -> P {
        let Some(i) = geom::invert(&parent(k)) else { return d };
        [i[0] * d[0] + i[2] * d[1], i[1] * d[0] + i[3] * d[1]]
    };
    match grip {
        Grip::Move => {
            let by = if shift { if by[0].abs() >= by[1].abs() { [by[0], 0.0] } else { [0.0, by[1]] } } else { by };
            sel.iter().map(|k| { let d = shifted(*k, by); Item { x: items[*k].x + d[0], y: items[*k].y + d[1], ..items[*k].clone() } }).collect()
        }
        Grip::Pivot => {
            let Some(k) = sel.first().filter(|_| f.single) else { return sel.iter().map(|k| items[*k].clone()).collect() };
            let Some(o) = geom::invert(&f.m).map(|i| geom::apply(&i, to)) else { return vec![items[*k].clone()] };
            vec![with_origin(&items[*k], o)]
        }
        Grip::Rotate => {
            let a = |p: P| (p[1] - f.pivot[1]).atan2(p[0] - f.pivot[0]).to_degrees();
            let mut turn = a(to) - a(from);
            if shift {
                turn = (turn / 15.0).round() * 15.0;
            }
            if let ([k], true) = (sel, f.single) {
                let o = with_origin(&items[*k], pivot_of(&items[*k], f.b));
                // 裏返した親の中では、逆に回る
                let p = parent(*k);
                let turn = if p[0] * p[3] - p[1] * p[2] < 0.0 { -turn } else { turn };
                return vec![Item { rotation: tidy(o.rotation + turn), ..o }];
            }
            around(items, sel, &parent, f.pivot, 1.0, turn)
        }
        Grip::Size(gx, gy) => {
            // 動かない側の点と、つまみの点
            let (fix, tip) = (f.at(-gx as f64, -gy as f64), f.at(gx as f64, gy as f64));
            if let ([k], true) = (sel, f.single) {
                let Some(i) = geom::invert(&f.m) else { return vec![items[*k].clone()] };
                let l = |p: P| geom::apply(&i, p);
                let (a, t, now) = (l(fix), l(tip), l([tip[0] + by[0], tip[1] + by[1]]));
                let ratio = |j: usize, g: i8| if g == 0 || (t[j] - a[j]).abs() < 1e-9 { 1.0 } else { (now[j] - a[j]) / (t[j] - a[j]) };
                let (mut kx, mut ky) = (ratio(0, gx), ratio(1, gy));
                if gx != 0 && gy != 0 && !shift {
                    // 四隅は、対角線の上の長さで
                    let d = [t[0] - a[0], t[1] - a[1]];
                    let q = ((now[0] - a[0]) * d[0] + (now[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-12);
                    (kx, ky) = (q, q);
                }
                let o = with_origin(&items[*k], pivot_of(&items[*k], f.b));
                let mut n = Item { scale_x: keep(o.scale_x * kx), scale_y: keep(o.scale_y * ky), ..o.clone() };
                // 動かない側の点を、元の所に置いたまま
                let (was, is) = (geom::apply(&o.matrix(), a), geom::apply(&n.matrix(), a));
                (n.x, n.y) = (n.x + was[0] - is[0], n.y + was[1] - is[1]);
                return vec![n];
            }
            let d = [tip[0] - fix[0], tip[1] - fix[1]];
            let q = ((d[0] + by[0]) * d[0] + (d[1] + by[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-12);
            around(items, sel, &parent, fix, keep(q), 0.0)
        }
    }
}

/// つぶれて見えなく（元に戻せなく）ならない大きさに
fn keep(k: f64) -> f64 {
    if k.abs() < 0.01 { 0.01f64.copysign(if k == 0.0 { 1.0 } else { k }) } else { k }
}

/// 角度を -180〜180 に
fn tidy(a: f64) -> f64 {
    let a = a.rem_euclid(360.0);
    if a > 180.0 { a - 360.0 } else { a }
}

/// 点 `c`（シンボルの座標）を中心に、`k` 倍にして `turn` 度回す
fn around(items: &[Item], sel: &[usize], parent: &dyn Fn(usize) -> Mat, c: P, k: f64, turn: f64) -> Vec<Item> {
    let (sin, cos) = turn.to_radians().sin_cos();
    let l = [k * cos, k * sin, -k * sin, k * cos];
    let t: Mat = [l[0], l[1], l[2], l[3], c[0] - l[0] * c[0] - l[2] * c[1], c[1] - l[1] * c[0] - l[3] * c[1]];
    sel.iter()
        .map(|i| {
            let (it, p) = (&items[*i], parent(*i));
            let Some(back) = geom::invert(&p) else { return it.clone() };
            // 親の座標で見た動き
            let own = geom::mul(&back, &geom::mul(&t, &p));
            super::edit::with_matrix(it, &geom::mul(&own, &it.matrix()))
        })
        .collect()
}

/// 左右（`x`）か上下に裏返す。枠の真ん中を軸にする
pub fn flip(f: &Frame, items: &[Item], parts: &[Part], sel: &[usize], x: bool) -> Vec<Item> {
    let b = { let c = [f.at(-1.0, -1.0), f.at(1.0, -1.0), f.at(1.0, 1.0), f.at(-1.0, 1.0)]; c.iter().fold(None, |a, p| Some(join(a, [p[0], p[1], p[0], p[1]]))).unwrap_or_default() };
    let c = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
    let t: Mat = if x { [-1.0, 0.0, 0.0, 1.0, 2.0 * c[0], 0.0] } else { [1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * c[1]] };
    sel.iter()
        .map(|k| {
            let it = &items[*k];
            let Some(p) = geom::invert(&it.matrix()).map(|i| geom::mul(&parts[*k].m, &i)) else { return it.clone() };
            let Some(back) = geom::invert(&p) else { return it.clone() };
            super::edit::with_matrix(it, &geom::mul(&geom::mul(&back, &geom::mul(&t, &p)), &it.matrix()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::animation::{AnimLayer, Animation, Cel, Points, Rgba, Symbol};

    fn line(x: f64, y: f64) -> Item {
        Item::new(Shape::Stroke { points: Points::new([[x, y, 1.0], [x + 100.0, y, 1.0]]), size: 20.0, color: Rgba([0, 0, 0, 255]) })
    }

    struct Set {
        t: Painter,
        p: Project,
        items: Vec<Item>,
    }

    impl Set {
        fn new(items: Vec<Item>) -> Set {
            Set { t: Painter::new(Box::new(|_| None)), p: Project::new("", Default::default()), items }
        }

        fn parts(&self) -> Vec<Part> {
            let l = AnimLayer { cels: vec![Cel::new(0, self.items.clone())], ..AnimLayer::new("l", "") };
            let a = Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 100, height: 100, frame_rate: Animation::default_rate(), timeline_id: None, root: "s".into(), symbols: vec![Symbol::new("s", "", 1, vec![l])], extra: Default::default() };
            a.parts("s", 0, 0.0)
        }

        fn frame(&mut self, sel: &[usize]) -> Frame {
            let parts = self.parts();
            Frame::of(&mut self.t, &self.p, &self.items, &parts, sel).unwrap()
        }

        /// つまみを動かして、置き替える。そのあとの枠を返す
        fn drag(&mut self, sel: &[usize], g: Grip, from: P, to: P, shift: bool) -> Frame {
            let (f, parts) = (self.frame(sel), self.parts());
            let new = drag(g, &f, &self.items, &parts, sel, from, to, shift);
            sel.iter().zip(new).for_each(|(k, n)| self.items[*k] = n);
            self.frame(sel)
        }
    }

    fn near(a: P, b: P) -> bool {
        (a[0] - b[0]).hypot(a[1] - b[1]) < 0.6
    }

    #[test]
    fn points_near_the_line_hit() {
        let mut s = Set::new(vec![line(100.0, 100.0)]);
        let part = s.parts().remove(0);
        for (x, y, hit) in [(150.0, 100.0, true), (150.0, 112.0, true), (150.0, 116.0, false), (92.0, 100.0, true), (80.0, 100.0, false)] {
            assert_eq!(touches(&mut s.t, &s.p, &part, [x, y], 4.0, 2.0), hit, "({x}, {y})");
        }
    }

    #[test]
    fn one_item_scales_from_the_other_side() {
        let mut s = Set::new(vec![line(100.0, 100.0)]);
        let f = s.frame(&[0]);
        assert!(near(f.at(-1.0, -1.0), [90.0, 90.0]) && near(f.at(1.0, 1.0), [210.0, 110.0]) && f.single, "{f:?}");
        assert!(near(f.pivot, [150.0, 100.0]));
        // 右の辺だけ: 左の端はそのまま、横に 2 倍
        let g = s.drag(&[0], Grip::Size(1, 0), [210.0, 100.0], [330.0, 140.0], false);
        assert!(near(g.at(-1.0, 0.0), [90.0, 100.0]) && near(g.at(1.0, 0.0), [330.0, 100.0]) && (s.items[0].scale_y, (s.items[0].scale_x * 100.0).round()) == (1.0, 200.0), "{g:?} {:?}", s.items[0]);
        // 回す: 中心はそのまま
        let c = g.pivot;
        let g = s.drag(&[0], Grip::Rotate, [c[0] + 50.0, c[1]], [c[0], c[1] + 50.0], false);
        assert!(near(g.pivot, c) && (s.items[0].rotation - 90.0).abs() < 1e-6);
        // 回したあとも、つまみは枠の向きに付いてくる（下の端を引いて、縦に短く）
        let (fix, tip) = (g.at(-1.0, 0.0), g.at(1.0, 0.0));
        let h = s.drag(&[0], Grip::Size(1, 0), tip, [(fix[0] + tip[0]) / 2.0, (fix[1] + tip[1]) / 2.0], false);
        assert!(near(h.at(-1.0, 0.0), fix), "{h:?}");
        assert!((s.items[0].scale_x - 1.0).abs() < 0.02, "{:?}", s.items[0]);
        // 四隅は、縦横とも同じ割合
        let (fix, tip) = (h.at(-1.0, -1.0), h.at(1.0, 1.0));
        let far = [fix[0] + (tip[0] - fix[0]) * 3.0, fix[1] + (tip[1] - fix[1]) * 3.0];
        let h = s.drag(&[0], Grip::Size(1, 1), tip, far, false);
        assert!(near(h.at(-1.0, -1.0), fix) && near(h.at(1.0, 1.0), far), "{h:?}");
        assert!((s.items[0].scale_x / s.items[0].scale_y - 1.0).abs() < 0.02);
    }

    #[test]
    fn pivot_moves_without_moving_the_picture() {
        let mut s = Set::new(vec![line(100.0, 100.0)]);
        s.items[0].rotation = 20.0;
        let f = s.frame(&[0]);
        let g = s.drag(&[0], Grip::Pivot, f.pivot, f.at(-1.0, 0.0), false);
        assert!(near(g.at(-1.0, -1.0), f.at(-1.0, -1.0)) && near(g.at(1.0, 1.0), f.at(1.0, 1.0)));
        let p = f.at(-1.0, 0.0);
        assert!(near(g.pivot, p));
        // その点のまわりに回る
        let h = s.drag(&[0], Grip::Rotate, [p[0] + 10.0, p[1]], [p[0] + 10.0, p[1] + 10.0], false);
        assert!(near(h.at(-1.0, 0.0), p) && (s.items[0].rotation - 65.0).abs() < 1e-6, "{h:?} {:?}", s.items[0]);
        // Shift: 15 度ずつ
        s.drag(&[0], Grip::Rotate, [p[0] + 10.0, p[1]], [p[0] + 10.0, p[1] + 2.0], true);
        assert!((s.items[0].rotation - 80.0).abs() < 1e-6);
    }

    #[test]
    fn many_items_move_together_even_inside_a_turned_parent() {
        let mut parent = line(0.0, 0.0);
        (parent.id, parent.rotation, parent.scale_x, parent.scale_y) = (Some("p".into()), 90.0, 2.0, 2.0);
        let mut child = line(10.0, 20.0);
        child.parent = Some("p".into());
        let mut s = Set::new(vec![parent, child, line(300.0, 300.0)]);
        let f = s.frame(&[1, 2]);
        assert!(!f.single);
        let g = s.drag(&[1, 2], Grip::Move, [0.0, 0.0], [30.0, 7.0], false);
        assert!(near(g.at(-1.0, -1.0), [f.b[0] + 30.0, f.b[1] + 7.0]) && near(g.at(1.0, 1.0), [f.b[2] + 30.0, f.b[3] + 7.0]), "{f:?} → {g:?}");
        let h = s.drag(&[1, 2], Grip::Size(1, 1), [g.b[2], g.b[3]], [g.b[2] + (g.b[2] - g.b[0]), g.b[3] + (g.b[3] - g.b[1])], false);
        assert!(near([h.b[0], h.b[1]], [g.b[0], g.b[1]]) && near([h.b[2], h.b[3]], [g.b[2] * 2.0 - g.b[0], g.b[3] * 2.0 - g.b[1]]), "{g:?} → {h:?}");
        // 横だけの移動
        let i = s.drag(&[1, 2], Grip::Move, [0.0, 0.0], [30.0, 7.0], true);
        assert!(near([i.b[0], i.b[1]], [h.b[0] + 30.0, h.b[1]]));
    }

    #[test]
    fn flipping_mirrors_in_place() {
        let mut a = line(100.0, 100.0);
        a.rotation = 30.0;
        let mut s = Set::new(vec![a, line(200.0, 140.0)]);
        for x in [true, false] {
            for sel in [&[0usize][..], &[0, 1]] {
                let (f, parts) = (s.frame(sel), s.parts());
                let n = flip(&f, &s.items, &parts, sel, x);
                let ends = |s: &Set| -> Vec<P> { sel.iter().flat_map(|k| { let m = s.parts()[*k].m; let Shape::Stroke { points, .. } = &s.items[*k].shape else { unreachable!() }; points.iter().map(|p| geom::apply(&m, [p[0] as f64, p[1] as f64])).collect::<Vec<_>>() }).collect() };
                let before = ends(&s);
                let all = before.iter().fold(None, |a, p| Some(join(a, [p[0], p[1], p[0], p[1]]))).unwrap();
                sel.iter().zip(n).for_each(|(k, n)| s.items[*k] = n);
                for (a, b) in before.iter().zip(ends(&s)) {
                    let want = if x { [all[0] + all[2] - a[0], a[1]] } else { [a[0], all[1] + all[3] - a[1]] };
                    assert!(near(want, b), "{x} {sel:?}: {a:?} → {b:?} (正しくは {want:?})");
                }
            }
        }
    }
}

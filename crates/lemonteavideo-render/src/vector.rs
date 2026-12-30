//! アニメーション（`lemonteavideo_core::animation`）の絵を描く。
//!
//! 出す先の画素の大きさで、毎回はじめから描く: クリップの拡大・回転も図形の座標に掛けてから描くので、大きくしても粗くならず、にじまない。
//! CPU だけで描くので、GPU の種類で見た目が変わらない。描いた絵は 1 枚の画像として重ねる（`compose`・`gpu` とも同じ画像）。
//!
//! 1. 図形を出力の座標に直す（`lay`）: 線は「太さの変わる線分」の並び、塗りは辺の並び
//! 2. 横長の帯に分け、帯ごとに別のスレッドで、下のものから順に重ねる（`paint`）
//!
//! - 線は、線分の中心からの距離で画素の覆われる割合を求め、線分どうしは大きい方を取る（重なる所を 2 重に塗らない）
//! - 塗りは、画素の中の面積を辺ごとに足し込む

use crate::text::RgbaImage;
use anyhow::Result;
use lemonteavideo_core::TextStyle;
use lemonteavideo_core::animation::geom::{self, Mat};
use lemonteavideo_core::animation::{Draw, FillRule, Gradient, GradientKind, Node, Paint, PathData, Points, Rgba, Scene, Seg, Shape};
use rayon::prelude::*;
use std::sync::Arc;

/// 曲線を線分に分けるときの、ずれの上限（出力の画素）
const TOL: f64 = 0.08;
/// グラデーションの色の表の段の数
const STEPS: usize = 1024;
/// 1 つの帯の作業の画像の大きさの目安（バイト。CPU の近い記憶に収まるくらい）
const BAND_BYTES: usize = 512 << 10;

type P = [f64; 2];

/// 文字と画像の絵・タイムラインの色を用意するもの（`compose::Sources`）
pub(crate) trait Pictures {
    /// 文字（真ん中が文字のブロックの真ん中）と、見た目の中心のずれ
    fn text(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<(Arc<RgbaImage>, f64)>;
    /// 画像の素材を、少なくとも `need`（画素）の細かさで（元の大きさ `size` まで）
    fn image(&mut self, media_id: &str, size: (u32, u32), need: [f64; 2]) -> Result<Arc<RgbaImage>>;
    /// タイムラインの色と、16 ビットで描くか
    fn target(&self) -> (crate::hdr::Target, bool);
}

/// 出力の中の四角い範囲（画素。右と下は含まない）
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

const NOWHERE: Rect = Rect { x0: i32::MAX, y0: i32::MAX, x1: i32::MIN, y1: i32::MIN };

impl Rect {
    fn of(p: impl IntoIterator<Item = P>, grow: f64) -> Rect {
        let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for [x, y] in p {
            r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
        }
        if r[0] > r[2] || r.iter().any(|v| !v.is_finite()) {
            return NOWHERE;
        }
        Rect { x0: (r[0] - grow).floor() as i32, y0: (r[1] - grow).floor() as i32, x1: (r[2] + grow).ceil() as i32, y1: (r[3] + grow).ceil() as i32 }
    }

    fn empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn cross(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    fn join(&self, o: &Rect) -> Rect {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
}

// ---- 線 ----

/// 太さの変わる線分。長さと太さは「ペンの座標」（相似な変形なら出力の画素、つぶれた変形なら図形の中の座標）で持つ
#[derive(Clone, Debug)]
struct Stick {
    /// 始点（出力の座標）
    at: [f32; 2],
    /// 始点からの出力の画素のずれ → 線に沿った長さ・線からの距離（ペンの座標）
    along: [f32; 2],
    off: [f32; 2],
    len: f32,
    r0: f32,
    r1: f32,
    /// 始めと終わりを丸く閉じるか（1 / 0）
    round: [f32; 2],
    /// 太さを求める割合の範囲（0〜1 の外は、つなぎ目で延ばした所。細くなる向きだけ続きの太さにして、となりの線分からはみ出さない）
    span: [f32; 2],
    /// 描く範囲: 線に沿った長さの下と上・線からの距離（ペンの座標）
    lo: f32,
    hi: f32,
    reach: f32,
    /// 縁のぼかしの幅を、向きごとに求める値（つぶれた変形のとき）
    blur: [f32; 3],
    /// 描く行の範囲
    y: [i32; 2],
}

/// 線を描くときの座標
struct Pen {
    /// ペンの座標 → 出力
    m: Mat,
    /// 出力のずれ → ペンの座標のずれ
    inv: [f64; 4],
    /// 相似な変形（拡大・回転・反転だけ）で、ペンの座標は出力の画素そのもの
    same: bool,
    /// 図形の中の長さ → ペンの座標の長さ
    k: f64,
    /// ペンの座標の 1 が、出力の何画素か（大きい向き）と、出力の 1 画素が、ペンの座標でいくつか（大きい向き）
    grow: f64,
    px: f64,
}

impl Pen {
    fn new(m: &Mat) -> Option<Pen> {
        let (a, b) = (m[0].hypot(m[1]), m[2].hypot(m[3]));
        let dot = m[0] * m[2] + m[1] * m[3];
        let most = a.max(b);
        if !(most > 1e-9) || !m.iter().all(|v| v.is_finite()) {
            return None;
        }
        if (a - b).abs() < most * 1e-4 && dot.abs() < most * most * 1e-4 {
            return Some(Pen { m: geom::IDENTITY, inv: [1.0, 0.0, 0.0, 1.0], same: true, k: a, grow: 1.0, px: 1.0 });
        }
        let i = geom::invert(m)?;
        // 一番伸びる向きの倍率（特異値）
        let sv = |a: f64, b: f64, c: f64, d: f64| {
            let (e, f) = (a * a + b * b + c * c + d * d, a * d - b * c);
            ((e + (e * e - 4.0 * f * f).max(0.0).sqrt()) / 2.0).sqrt()
        };
        Some(Pen { m: *m, inv: [i[0], i[1], i[2], i[3]], same: false, k: 1.0, grow: sv(m[0], m[1], m[2], m[3]), px: sv(i[0], i[1], i[2], i[3]) })
    }
}

/// 折れ線（ペンの座標の点と、太さの半分）を線分にする。`closed` は始めと終わりがつながったもの
fn sticks(mut p: Vec<(P, f64)>, closed: bool, pen: &Pen, out: &mut Vec<Stick>) {
    let near = 0.01 * pen.px.min(1.0);
    p.dedup_by(|b, a| (b.0[0] - a.0[0]).hypot(b.0[1] - a.0[1]) < near);
    if closed && p.len() > 2 && (p[0].0[0] - p[p.len() - 1].0[0]).hypot(p[0].0[1] - p[p.len() - 1].0[1]) >= near {
        p.push(p[0]);
    }
    let closed = closed && p.len() > 2;
    let Some(&(first, r)) = p.first() else { return };
    if p.len() == 1 {
        out.push(stick(first, [1.0, 0.0], 0.0, r, r, [Some(0.0), Some(0.0)], pen));
        return;
    }
    let dir: Vec<(P, f64)> = p.windows(2).map(|w| { let d = [w[1].0[0] - w[0].0[0], w[1].0[1] - w[0].0[1]]; let l = d[0].hypot(d[1]); ([d[0] / l, d[1] / l], l) }).collect();
    let n = dir.len();
    // `a` のあとに `b` が続くつなぎ目: ゆるい曲がりは少し延ばして重ね（延ばすのは、となりの線分の長さまで）、きつい曲がりは丸くつなぐ（None）
    let joint = |a: usize, b: usize, r: f64, next: usize| {
        let (u, v) = (dir[a].0, dir[b].0);
        let turn = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]).abs();
        (turn < 0.35 && r * pen.grow * turn * turn / 8.0 < TOL * 1.6).then(|| (r * (turn / 2.0).tan() + pen.px).min(dir[next].1))
    };
    for i in 0..n {
        let (d, l) = dir[i];
        let before = if i > 0 { Some(i - 1) } else { closed.then_some(n - 1) };
        let after = if i + 1 < n { Some(i + 1) } else { closed.then_some(0) };
        let ends = [before.and_then(|b| joint(b, i, p[i].1, b)), after.and_then(|a| joint(i, a, p[i + 1].1, a))];
        out.push(stick(p[i].0, d, l, p[i].1, p[i + 1].1, ends, pen));
    }
}

/// `ends`: 始めと終わりを、丸く閉じる (None) か、まっすぐ延ばす長さ
fn stick(a: P, dir: P, len: f64, r0: f64, r1: f64, ends: [Option<f64>; 2], pen: &Pen) -> Stick {
    let ends = if len == 0.0 { [None, None] } else { ends };
    let side = [-dir[1], dir[0]];
    // 出力のずれ (dx, dy) → ペンの座標のずれ → 線に沿った長さと、線からの距離
    let [ia, ib, ic, id] = pen.inv;
    let row = |v: P| [v[0] * ia + v[1] * ib, v[0] * ic + v[1] * id];
    let (al, of) = (row(dir), row(side));
    let r = r0.max(r1);
    let reach = r + pen.px;
    let (lo, hi) = (-ends[0].unwrap_or(reach), len + ends[1].unwrap_or(reach));
    let at = geom::apply(&pen.m, a);
    let corner = |u: f64, v: f64| geom::apply(&pen.m, [a[0] + dir[0] * u + side[0] * v, a[1] + dir[1] * u + side[1] * v]);
    let b = Rect::of([corner(lo, -reach), corner(lo, reach), corner(hi, -reach), corner(hi, reach)], 0.0);
    let f = |v: P| [v[0] as f32, v[1] as f32];
    let dot = |a: P, b: P| (a[0] * b[0] + a[1] * b[1]) as f32;
    Stick {
        at: f(at),
        along: f(al),
        off: f(of),
        len: len as f32,
        r0: r0 as f32,
        r1: r1 as f32,
        round: ends.map(|e| if e.is_none() { 1.0 } else { 0.0 }),
        span: [if ends[0].is_some() && r1 > r0 { -1e6 } else { 0.0 }, if ends[1].is_some() && r1 < r0 { 1e6 } else { 1.0 }],
        lo: lo as f32,
        hi: hi as f32,
        reach: reach as f32,
        blur: [dot(of, of), dot(al, of), dot(al, al)],
        y: [b.y0, b.y1],
    }
}

/// 一次式 `c + step * i` が `lo`〜`hi` に入る `i` の範囲
fn within(c: f32, step: f32, lo: f32, hi: f32) -> (f32, f32) {
    if step.abs() < 1e-9 {
        return if c >= lo && c <= hi { (f32::MIN, f32::MAX) } else { (1.0, 0.0) };
    }
    let (a, b) = ((lo - c) / step, (hi - c) / step);
    (a.min(b), a.max(b))
}

/// 線分 1 つの、行 `y` の画素の覆われる割合を `mask` に入れる（大きい方を取る）
fn stick_row<const SAME: bool>(s: &Stick, y: i32, x0: i32, w: usize, mask: &mut Mask) {
    let (dx, dy) = (x0 as f32 + 0.5 - s.at[0], y as f32 + 0.5 - s.at[1]);
    let (al, of) = (dx * s.along[0] + dy * s.along[1], dx * s.off[0] + dy * s.off[1]);
    let (a, b) = within(of, s.off[0], -s.reach, s.reach);
    let (c, d) = within(al, s.along[0], s.lo, s.hi);
    let from = a.max(c).ceil().max(0.0);
    let to = b.min(d).floor().min(w as f32 - 1.0);
    if !(from <= to) {
        return;
    }
    let (from, to) = (from as usize, to as usize + 1);
    let row = mask.row(y, from, to);
    let inv = if s.len > 0.0 { 1.0 / s.len } else { 0.0 };
    let dr = s.r1 - s.r0;
    let edge = |from: usize, to: usize, row: &mut [f32]| {
        for (i, m) in (from..to).zip(row) {
            let f = i as f32;
            let (u, v) = (al + f * s.along[0], (of + f * s.off[0]).abs());
            let over = (-u * s.round[0]).max((u - s.len) * s.round[1]).max(0.0);
            let d = (v * v + over * over).sqrt();
            let r = s.r0 + dr * (u * inv).clamp(s.span[0], s.span[1]);
            let c = if SAME {
                (d + 0.5).min(r) - (d - 0.5).max(-r)
            } else {
                // 縁の向きに 1 画素進んだときの、ペンの座標の長さ
                let (nv, nu) = if d > 1e-6 { (v / d, over / d) } else { (1.0, 0.0) };
                let g = (nv * nv * s.blur[0] + 2.0 * nv * nu * s.blur[1].abs() + nu * nu * s.blur[2]).sqrt().max(1e-9);
                ((d + g * 0.5).min(r) - (d - g * 0.5).max(-r)) / g
            };
            *m = m.max(c.clamp(0.0, 1.0));
        }
    };
    // 中まで塗りつぶされる所は、距離を求めない
    let inside = s.r0.min(s.r1) - 0.5 * (s.reach - s.r0.max(s.r1));
    let (a, b) = within(of, s.off[0], -inside, inside);
    let (c, d) = within(al, s.along[0], 0.0, s.len);
    let (i0, i1) = (a.max(c).ceil().max(from as f32), b.min(d).floor().min(to as f32 - 1.0));
    if inside > 0.0 && i0 <= i1 {
        let (i0, i1) = (i0 as usize, i1 as usize + 1);
        edge(from, i0, &mut row[..i0 - from]);
        row[i0 - from..i1 - from].fill(1.0);
        edge(i1, to, &mut row[i1 - from..]);
    } else {
        edge(from, to, row);
    }
}

/// 3 次の曲線を分ける数。`r` は線の太さの半分（出力の画素）: 太い線は、縁のずれも小さくなるように分ける
fn pieces(p: &[P; 4], r: f64) -> usize {
    let bend = |a: P, b: P, c: P| (a[0] - 2.0 * b[0] + c[0]).hypot(a[1] - 2.0 * b[1] + c[1]);
    let mut n = (0.75 * bend(p[0], p[1], p[2]).max(bend(p[1], p[2], p[3])) / TOL).sqrt();
    if r > 2.0 {
        let v = |a: P, b: P| [b[0] - a[0], b[1] - a[1]];
        let turn = |a: P, b: P| if a == [0.0; 2] || b == [0.0; 2] { 0.0 } else { (a[0] * b[1] - a[1] * b[0]).atan2(a[0] * b[0] + a[1] * b[1]).abs() };
        let (a, b, c) = (v(p[0], p[1]), v(p[1], p[2]), v(p[2], p[3]));
        n = n.max((turn(a, b) + turn(b, c)) * (r / (8.0 * TOL)).sqrt());
    }
    (n.ceil() as usize).clamp(1, 256)
}

fn cubic(p: &[P; 4], t: f64) -> P {
    let u = 1.0 - t;
    let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    std::array::from_fn(|i| p[0][i] * k[0] + p[1][i] * k[1] + p[2][i] * k[2] + p[3][i] * k[3])
}

/// 手描きの線: 点を通るなめらかな曲線（点の間隔が違っても輪を作らない Catmull-Rom）
fn stroke(points: &Points, size: f64, m: &Mat) -> Option<Prim> {
    let pen = Pen::new(m)?;
    let place = |p: P| if pen.same { geom::apply(m, p) } else { p };
    let v: Vec<(P, f64)> = points.iter().map(|p| (place([p[0] as f64, p[1] as f64]), p[2] as f64 * size / 2.0 * pen.k)).collect();
    let at = |i: isize| v[i.clamp(0, v.len() as isize - 1) as usize].0;
    let mut line = Vec::with_capacity(v.len() * 3);
    line.push(*v.first()?);
    for i in 0..v.len() - 1 {
        let (a, b, c, d) = (at(i as isize - 1), at(i as isize), at(i as isize + 1), at(i as isize + 2));
        let gap = |u: P, v: P| (v[0] - u[0]).hypot(v[1] - u[1]).sqrt();
        let (d1, d2, d3) = (gap(a, b), gap(b, c), gap(c, d));
        let tiny = 1e-3;
        let mid = |near: P, far: P, back: P, da: f64, db: f64| -> P { std::array::from_fn(|k| (da * da * far[k] - db * db * back[k] + (2.0 * da * da + 3.0 * da * db + db * db) * near[k]) / (3.0 * da * (da + db))) };
        let c1 = if d1 > tiny && d2 > tiny { mid(b, c, a, d1, d2) } else { b };
        let c2 = if d3 > tiny && d2 > tiny { mid(c, b, d, d3, d2) } else { c };
        let q = [b, c1, c2, c];
        let (r0, r1) = (v[i].1, v[i + 1].1);
        let n = pieces(&q.map(|p| if pen.same { p } else { geom::apply(m, p) }), r0.max(r1) * pen.grow);
        line.extend((1..=n).map(|k| {
            let t = k as f64 / n as f64;
            (if k == n { c } else { cubic(&q, t) }, r0 + (r1 - r0) * t)
        }));
    }
    let mut out = Vec::with_capacity(line.len());
    sticks(line, false, &pen, &mut out);
    Prim::sticks(out, &pen)
}

/// 図形の輪郭を、折れ線にする。`each(点の並び, 閉じているか)`
fn flatten(d: &PathData, to: impl Fn(P) -> P, dev: impl Fn(P) -> P, r: f64, mut each: impl FnMut(Vec<P>, bool)) {
    let f = |p: [f32; 2]| to([p[0] as f64, p[1] as f64]);
    let mut now: Vec<P> = Vec::new();
    for s in &d.0 {
        let last = now.last().copied().unwrap_or([0.0; 2]);
        let q = match s {
            Seg::Move(p) => {
                if !now.is_empty() {
                    each(std::mem::take(&mut now), false);
                }
                now.push(f(*p));
                continue;
            }
            Seg::Close => {
                let start = now.first().copied();
                if !now.is_empty() {
                    each(std::mem::take(&mut now), true);
                }
                now.extend(start);
                continue;
            }
            Seg::Line(p) => {
                now.push(f(*p));
                continue;
            }
            Seg::Quad(c, e) => {
                let (c, e) = (f(*c), f(*e));
                let l = |a: P, b: P| [a[0] + (b[0] - a[0]) * 2.0 / 3.0, a[1] + (b[1] - a[1]) * 2.0 / 3.0];
                [last, l(last, c), l(e, c), e]
            }
            Seg::Cubic(a, b, e) => [last, f(*a), f(*b), f(*e)],
        };
        let n = pieces(&q.map(&dev), r);
        now.extend((1..=n).map(|k| if k == n { q[3] } else { cubic(&q, k as f64 / n as f64) }));
    }
    // 命令が M だけ・閉じたあとに何も続かないものは、点になる
    if now.len() > 1 || matches!(d.0.last(), Some(Seg::Move(_))) {
        each(now, false);
    }
}

/// 図形の縁（一定の太さ）
fn outline(d: &PathData, width: f64, m: &Mat) -> Option<Prim> {
    let pen = Pen::new(m)?;
    let r = width / 2.0 * pen.k;
    let mut out = Vec::new();
    let same = pen.same;
    flatten(d, |p| if same { geom::apply(m, p) } else { p }, |p| if same { p } else { geom::apply(m, p) }, r * pen.grow, |line, closed| sticks(line.into_iter().map(|p| (p, r)).collect(), closed, &pen, &mut out));
    Prim::sticks(out, &pen)
}

// ---- 塗り ----

/// 辺を画面の中に収める。左にはみ出した所は左の端の縦の線に（右側の塗りに効くので）、右と上下は切る
fn clip_edge(mut a: P, mut b: P, w: f64, h: f64, out: &mut Vec<[f32; 4]>) {
    if a[1] == b[1] || !(a[0] + a[1] + b[0] + b[1]).is_finite() {
        return;
    }
    let flip = a[1] > b[1];
    if flip {
        std::mem::swap(&mut a, &mut b);
    }
    let k = (b[0] - a[0]) / (b[1] - a[1]);
    let x = |y: f64| a[0] + (y - a[1]) * k;
    let (ya, yb) = (a[1].max(0.0), b[1].min(h));
    if ya >= yb {
        return;
    }
    let (pa, pb) = ([x(ya), ya], [if yb == b[1] { b[0] } else { x(yb) }, yb]);
    let mut push = |p: P, q: P| {
        if p[1] < q[1] {
            let e = [p[0] as f32, p[1] as f32, q[0] as f32, q[1] as f32];
            out.push(if flip { [e[2], e[3], e[0], e[1]] } else { e });
        }
    };
    // x = 0 と x = w をまたぐ所で分ける
    let mut cuts = [pa[1], pb[1], pb[1], pb[1]];
    let mut n = 1;
    if k != 0.0 {
        for edge in if k > 0.0 { [0.0, w] } else { [w, 0.0] } {
            let y = a[1] + (edge - a[0]) / k;
            if y > cuts[n - 1] && y < pb[1] {
                cuts[n] = y;
                n += 1;
            }
        }
    }
    cuts[n] = pb[1];
    for i in 0..n {
        let (y0, y1) = (cuts[i], cuts[i + 1]);
        let mid = x((y0 + y1) / 2.0);
        if mid <= 0.0 {
            push([0.0, y0], [0.0, y1]);
        } else if mid < w {
            push([x(y0).clamp(0.0, w), y0], [x(y1).clamp(0.0, w), y1]);
        }
    }
}

fn fill(d: &PathData, rule: FillRule, m: &Mat, w: u32, h: u32) -> Option<Prim> {
    let mut e = Vec::new();
    let mut lines: Vec<Vec<P>> = Vec::new();
    flatten(d, |p| geom::apply(m, p), |p| p, 0.0, |l, _| lines.push(l));
    let bb = Rect::of(lines.iter().flatten().copied(), 0.0).cross(&Rect { x0: 0, y0: 0, x1: w as i32, y1: h as i32 });
    if bb.empty() {
        return None;
    }
    for l in &lines {
        for i in 0..l.len() {
            clip_edge(l[i], l[(i + 1) % l.len()], w as f64, h as f64, &mut e);
        }
    }
    (!e.is_empty()).then_some(Prim { bb, form: Form::Fill(e, rule), ink: Ink::Solid([0.0; 4]), erase: false })
}

/// 辺 1 つの、行 `y`（`y`〜`y + 1`）の分の面積を、画素ごとの増分として足す（あとで左から足し上げると、覆われる割合になる）
fn edge_row(acc: &mut [f32], x0: f32, x1: f32, d: f32) {
    let (l, r) = if x0 < x1 { (x0, x1) } else { (x1, x0) };
    let (li, ri) = (l.floor(), r.ceil());
    let i = li as usize;
    if ri <= li + 1.0 {
        let m = 0.5 * (l + r) - li;
        acc[i] += d - d * m;
        acc[i + 1] += d * m;
        return;
    }
    // 何画素かにまたがる: 三角形・台形の面積
    let s = 1.0 / (r - l);
    let f = l - li;
    let a0 = 0.5 * s * (1.0 - f) * (1.0 - f);
    let g = r - ri + 1.0;
    let am = 0.5 * s * g * g;
    let n = ri as usize;
    acc[i] += d * a0;
    if n == i + 2 {
        acc[i + 1] += d * (1.0 - a0 - am);
    } else {
        let a1 = s * (1.5 - f);
        acc[i + 1] += d * (a1 - a0);
        for q in &mut acc[i + 2..n - 1] {
            *q += d * s;
        }
        let a2 = a1 + (n - i - 3) as f32 * s;
        acc[n - 1] += d * (1.0 - a2 - am);
    }
    acc[n] += d * am;
}

// ---- 描くもの ----

enum Form {
    Sticks(Vec<Stick>, bool),
    Fill(Vec<[f32; 4]>, FillRule),
    Image(Pic),
}

/// 塗る色（プリマルチプライド。不透明度も掛けてある）
enum Ink {
    Solid([f32; 4]),
    /// 出力の座標 → 割合の一次式と、色の表
    Linear([f64; 3], Vec<[f32; 4]>),
    /// 出力の座標 → 中心からのずれ（半径が 1）
    Radial([f64; 6], Vec<[f32; 4]>),
}

/// 画像（文字も）。`inv` は出力の座標 → 画像の座標（画素の中心が整数）
struct Pic {
    img: Arc<RgbaImage>,
    inv: Mat,
    /// 画像の 1 画素が、出力の何画素か（横・縦）と、1 画素の中で読む点の数
    size: [f32; 2],
    taps: [u32; 2],
    opacity: f32,
}

struct Prim {
    bb: Rect,
    form: Form,
    ink: Ink,
    erase: bool,
}

impl Prim {
    fn sticks(v: Vec<Stick>, pen: &Pen) -> Option<Prim> {
        if v.is_empty() {
            return None;
        }
        let bb = v.iter().fold(NOWHERE, |b, s| {
            // 横の範囲: 線に沿った長さと線からの距離の、4 つの角
            let det = s.along[0] * s.off[1] - s.along[1] * s.off[0];
            let x = |u: f32, v: f32| s.at[0] + (u * s.off[1] - v * s.along[1]) / det;
            let c = [x(s.lo, -s.reach), x(s.lo, s.reach), x(s.hi, -s.reach), x(s.hi, s.reach)];
            let (lo, hi) = (c.iter().copied().fold(f32::MAX, f32::min), c.iter().copied().fold(f32::MIN, f32::max));
            b.join(&Rect { x0: lo.floor() as i32, y0: s.y[0], x1: (hi.ceil() as i32).saturating_add(1), y1: s.y[1] })
        });
        Some(Prim { bb, form: Form::Sticks(v, pen.same), ink: Ink::Solid([0.0; 4]), erase: false })
    }
}

/// 描く順に並べたもの
enum Op {
    Prim(Prim),
    Group { ops: Vec<Op>, bb: Rect, opacity: f32, blend: u32, mask: Option<(Vec<Op>, bool)>, erase: bool },
}

impl Op {
    fn bb(&self) -> &Rect {
        match self {
            Op::Prim(p) => &p.bb,
            Op::Group { bb, .. } => bb,
        }
    }
}

fn bounds(ops: &[Op]) -> Rect {
    ops.iter().fold(NOWHERE, |b, o| b.join(o.bb()))
}

/// 色の表と、色のない所
struct Colors<'a>(&'a dyn Fn([u8; 3]) -> [f32; 3], f32);

impl Colors<'_> {
    fn one(&self, c: Rgba) -> [f32; 4] {
        let a = c.0[3] as f32 / 255.0 * self.1;
        let o = (self.0)([c.0[0], c.0[1], c.0[2]]);
        [o[0] * a, o[1] * a, o[2] * a, a]
    }

    /// 割合 0〜1 の色の表。間の色は、sRGB の値と不透明度を別々に混ぜる（Canvas と同じ）
    fn table(&self, g: &Gradient) -> Vec<[f32; 4]> {
        if g.stops.is_empty() {
            return vec![[0.0; 4]; STEPS + 1];
        }
        let mut stops: Vec<(f64, [f32; 4])> = g.stops.iter().map(|s| (s.0.clamp(0.0, 1.0), s.1.0.map(|v| v as f32))).collect();
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut k = 0;
        (0..=STEPS)
            .map(|i| {
                let t = i as f64 / STEPS as f64;
                while k + 1 < stops.len() && stops[k + 1].0 <= t {
                    k += 1;
                }
                let (a, b) = (stops[k], stops[(k + 1).min(stops.len() - 1)]);
                let f = if b.0 > a.0 { ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) as f32 } else { 0.0 };
                let c: [f32; 4] = std::array::from_fn(|q| a.1[q] + (b.1[q] - a.1[q]) * f);
                // 段が見えないように、8 ビットに丸めずに直す: 上下の 8 ビットの色の間
                let (lo, hi) = (c.map(f32::floor), c.map(f32::ceil));
                let (x, y) = ((self.0)([lo[0] as u8, lo[1] as u8, lo[2] as u8]), (self.0)([hi[0] as u8, hi[1] as u8, hi[2] as u8]));
                let al = c[3] / 255.0 * self.1;
                let v = |q: usize| (x[q] + (y[q] - x[q]) * (c[q] - lo[q])) * al;
                [v(0), v(1), v(2), al]
            })
            .collect()
    }

    fn paint(&self, p: &Paint, m: &Mat) -> Ink {
        let g = match p {
            Paint::Color(c) => return Ink::Solid(self.one(*c)),
            Paint::Gradient(g) => g,
        };
        let v = [g.to[0] - g.from[0], g.to[1] - g.from[1]];
        let long = v[0].hypot(v[1]);
        let last = || Ink::Solid(g.stops.last().map_or([0.0; 4], |s| self.one(s.1)));
        let Some(i) = geom::invert(m).filter(|_| long > 1e-9) else { return last() };
        // 出力の座標 → 図形の中の、始点からのずれ
        let i = [i[0], i[1], i[2], i[3], i[4] - g.from[0], i[5] - g.from[1]];
        match g.kind {
            GradientKind::Linear => {
                let (x, y) = (v[0] / (long * long), v[1] / (long * long));
                Ink::Linear([i[0] * x + i[1] * y, i[2] * x + i[3] * y, i[4] * x + i[5] * y], self.table(g))
            }
            GradientKind::Radial => Ink::Radial(i.map(|v| v / long), self.table(g)),
        }
    }
}

/// 文字・画像の用意した絵
type Ready = Option<(Arc<RgbaImage>, Mat)>;

/// 動いている途中の文字・画像を描く大きさ: 1/16 オクターブの刻みに丸めて、描いたものを使い回す（残りは置くときに伸び縮みさせる）
fn rung(v: f64, moving: bool) -> f64 {
    if moving { 2f64.powf((v.log2() * 16.0).round() / 16.0) } else { v }
}

/// 図形の中の座標の、横と縦の 1 が出力の何画素か
fn stretch(m: &Mat) -> [f64; 2] {
    [m[0].hypot(m[1]), m[2].hypot(m[3])]
}

/// 文字・画像を、置く大きさで用意する。戻り値の変形は、画像の画素（左上が 0,0）→ 出力
fn ready(d: &Draw, m: &Mat, sizes: &dyn Fn(&str) -> Option<(u32, u32)>, src: &mut dyn Pictures) -> Result<Ready> {
    let [sx, sy] = stretch(m);
    if !(sx > 1e-6 && sy > 1e-6) || !m.iter().all(|v| v.is_finite()) {
        return Ok(None);
    }
    let (img, k, shift) = match &d.item.shape {
        Shape::Text(t) if !t.text.trim().is_empty() && t.style.size > 0.0 => {
            // 文字は 1 字 2048 画素まで（それより先は引き伸ばす。際限なく大きく描くとメモリが足りなくなる）
            let most = 2048.0 / t.style.size;
            // 出来上がりの画素の大きさで段階を決める（アニメーションの広さに左右されない。タイムライン設定との同期で広さが変わっても、同じ絵）
            let near = |s: f64| rung(s.min(most) * t.style.size, d.moving) / t.style.size;
            let (kx, ky) = (near(sx), near(sy));
            let mut st = t.style.clone();
            st.scale_px(ky);
            (st.x, st.y) = (0.0, 0.0);
            let (img, down) = src.text(&t.text, &st, [kx / ky, 1.0])?;
            (img, [kx, ky], [t.style.x, t.style.y + down / ky])
        }
        Shape::Image { media_id, width, height } => {
            let Some(size) = sizes(media_id).filter(|s| s.0 > 0 && s.1 > 0) else { return Ok(None) };
            let (nw, nh) = (size.0 as f64, size.1 as f64);
            let (w, h) = match (width, height) {
                (Some(w), Some(h)) => (*w, *h),
                (Some(w), None) => (*w, w * nh / nw),
                (None, Some(h)) => (h * nw / nh, *h),
                (None, None) => (nw, nh),
            };
            if !(w > 0.0 && h > 0.0) {
                return Ok(None);
            }
            let img = src.image(media_id, size, [rung(w * sx, d.moving), rung(h * sy, d.moving)])?;
            let k = [img.w as f64 / w, img.h as f64 / h];
            (img, k, [0.0, 0.0])
        }
        _ => return Ok(None),
    };
    let c = geom::apply(m, shift);
    let mut p = [m[0] / k[0], m[1] / k[0], m[2] / k[1], m[3] / k[1], 0.0, 0.0];
    let half = geom::apply(&p, [img.w as f64 / 2.0, img.h as f64 / 2.0]);
    (p[4], p[5]) = (c[0] - half[0], c[1] - half[1]);
    // 止まっていて、伸び縮みも回転もないものは、画素の境にそろえる（にじまない）
    let plain = |v: f64, to: f64| (v - to).abs() < 1e-3;
    if !d.moving && plain(p[0], 1.0) && plain(p[3], 1.0) && plain(p[1], 0.0) && plain(p[2], 0.0) {
        p = [1.0, 0.0, 0.0, 1.0, p[4].round(), p[5].round()];
    }
    Ok(Some((img, p)))
}

/// 描くもの 1 つ → 出力の座標の形（塗りと縁で 2 つになることがある）
fn prims(d: &Draw, m: &Mat, ready: Ready, col: &(dyn Fn([u8; 3]) -> [f32; 3] + Sync), w: u32, h: u32) -> Vec<Prim> {
    let all = Colors(col, 1.0);
    let ink = |p: Option<Prim>, ink: Ink| p.map(|p| Prim { ink, ..p });
    let v: [Option<Prim>; 2] = match &d.item.shape {
        Shape::Stroke { points, size, color } => [ink(stroke(points, *size, m), Ink::Solid(all.one(*color))), None],
        Shape::Path { d, fill: f, line, rule } => {
            [f.as_ref().and_then(|p| ink(fill(d, *rule, m, w, h), all.paint(p, m))), line.as_ref().filter(|l| l.width > 0.0).and_then(|l| ink(outline(d, l.width, m), Ink::Solid(all.one(l.color))))]
        }
        _ => {
            let Some((img, p)) = ready else { return Vec::new() };
            let Some(i) = geom::invert(&p) else { return Vec::new() };
            let (iw, ih) = (img.w as f64, img.h as f64);
            let bb = Rect::of([[0.0, 0.0], [iw, 0.0], [0.0, ih], [iw, ih]].map(|c| geom::apply(&p, c)), 0.0);
            // 出力の 1 画素が覆う画像の画素の数だけ読んで、縮めたときのちらつきを抑える
            let n = |a: f64, b: f64| ((a.abs() + b.abs() - 1e-3).ceil() as u32).clamp(1, 16);
            let [sx, sy] = stretch(&p);
            // 画素の中心が整数になるように、半分ずらす
            let inv = [i[0], i[1], i[2], i[3], i[4] - 0.5, i[5] - 0.5];
            [Some(Prim { bb, form: Form::Image(Pic { img, inv, size: [sx as f32, sy as f32], taps: [n(i[0], i[2]), n(i[1], i[3])], opacity: 1.0 }), ink: Ink::Solid([0.0; 4]), erase: false }), None]
        }
    };
    v.into_iter().flatten().filter(|p| !p.bb.empty()).collect()
}

fn collect<'a>(nodes: &'a [Node], out: &mut Vec<&'a Draw>) {
    for n in nodes {
        match n {
            Node::Draw(d) => out.push(d),
            Node::Group(g) => {
                collect(&g.nodes, out);
                collect(g.mask.as_deref().unwrap_or(&[]), out);
            }
        }
    }
}

/// `collect` と同じ順に作った形を、重ね方の並びに組み直す
fn assemble(nodes: &[Node], prims: &mut impl Iterator<Item = Vec<Prim>>) -> Vec<Op> {
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        match n {
            Node::Draw(d) => {
                let Some(mut v) = prims.next() else { return out };
                let k = d.opacity;
                // 塗りと縁が重なるものは、まとめてから薄くする（重なりが透けないように）
                if v.len() > 1 && k < 1.0 {
                    let ops: Vec<Op> = v.into_iter().map(Op::Prim).collect();
                    out.push(Op::Group { bb: bounds(&ops), ops, opacity: k, blend: 0, mask: None, erase: d.item.erase });
                    continue;
                }
                for p in &mut v {
                    p.erase = d.item.erase;
                    let dim = |c: &mut [f32; 4]| c.iter_mut().for_each(|v| *v *= k);
                    match &mut p.ink {
                        _ if k >= 1.0 => {}
                        Ink::Solid(c) => dim(c),
                        Ink::Linear(_, t) | Ink::Radial(_, t) => t.iter_mut().for_each(dim),
                    }
                    if let Form::Image(i) = &mut p.form {
                        i.opacity = k;
                    }
                }
                out.extend(v.into_iter().map(Op::Prim));
            }
            Node::Group(g) => {
                let ops = assemble(&g.nodes, prims);
                let mask = g.mask.as_ref().map(|m| (assemble(m, prims), g.mask_invert));
                let mut bb = bounds(&ops);
                if let Some((m, false)) = &mask {
                    bb = bb.cross(&bounds(m));
                }
                if !bb.empty() {
                    out.push(Op::Group { ops, bb, opacity: g.opacity, blend: g.blend.code(), mask, erase: g.erase });
                }
            }
        }
    }
    out
}

// ---- 帯ごとに重ねる ----

/// 画素の覆われる割合（帯 1 つ分）。書いた範囲を行ごとに覚えて、その所だけを重ねて消す
#[derive(Default)]
struct Mask {
    x0: i32,
    y0: i32,
    w: usize,
    v: Vec<f32>,
    span: Vec<(usize, usize)>,
    /// 塗りの面積の増分
    acc: Vec<f32>,
}

impl Mask {
    fn start(&mut self, b: &Rect) {
        (self.x0, self.y0, self.w) = (b.x0, b.y0, (b.x1 - b.x0) as usize);
        let rows = (b.y1 - b.y0) as usize;
        if self.v.len() < self.w * rows {
            self.v.resize(self.w * rows, 0.0);
        }
        self.span.clear();
        self.span.resize(rows, (usize::MAX, 0));
    }

    /// 行 `y` の `from`〜`to`（`x0` からの番号）
    fn row(&mut self, y: i32, from: usize, to: usize) -> &mut [f32] {
        let k = (y - self.y0) as usize;
        let s = &mut self.span[k];
        *s = (s.0.min(from), s.1.max(to));
        &mut self.v[k * self.w + from..k * self.w + to]
    }

    /// 書いた行ごとに `each(行の番号, 左の端の番号, 割合)`。渡したあとで消す
    fn take(&mut self, mut each: impl FnMut(usize, usize, &[f32])) {
        for (k, (a, b)) in self.span.iter().enumerate().filter(|(_, s)| s.0 < s.1) {
            let row = &mut self.v[k * self.w + a..k * self.w + b];
            each(k, *a, row);
            row.fill(0.0);
        }
    }

    fn sticks(&mut self, v: &[Stick], same: bool, r: &Rect) {
        let (x0, w) = (r.x0, (r.x1 - r.x0) as usize);
        for s in v {
            for y in s.y[0].max(r.y0)..s.y[1].min(r.y1) {
                if same { stick_row::<true>(s, y, x0, w, self) } else { stick_row::<false>(s, y, x0, w, self) }
            }
        }
    }

    fn fill(&mut self, edges: &[[f32; 4]], rule: FillRule, r: &Rect) {
        let w = (r.x1 - r.x0) as usize;
        let rows = (r.y1 - r.y0) as usize;
        let n = w + 3;
        let mut acc = std::mem::take(&mut self.acc);
        if acc.len() < n * rows {
            acc.resize(n * rows, 0.0);
        }
        let mut span = vec![(usize::MAX, 0usize); rows];
        let (y0, y1, left) = (r.y0 as f32, r.y1 as f32, r.x0 as f32);
        for &[ax, ay, bx, by] in edges {
            let (dir, ax, ay, bx, by) = if ay < by { (1.0, ax, ay, bx, by) } else { (-1.0, bx, by, ax, ay) };
            let (ys, ye) = (ay.max(y0), by.min(y1));
            if ys >= ye {
                continue;
            }
            let k = (bx - ax) / (by - ay);
            let at = |y: f32| (ax + (y - ay) * k - left).clamp(0.0, w as f32);
            let mut x = at(ys);
            for row in (ys - y0) as usize..((ye - y0).ceil() as usize).min(rows) {
                let (t, b) = ((y0 + row as f32).max(ys), (y0 + row as f32 + 1.0).min(ye));
                let next = at(b);
                edge_row(&mut acc[row * n..(row + 1) * n], x, next, (b - t) * dir);
                let s = &mut span[row];
                *s = (s.0.min(x.min(next) as usize), s.1.max(x.max(next) as usize + 2));
                x = next;
            }
        }
        for (row, (a, b)) in span.into_iter().enumerate().filter(|(_, s)| s.0 < s.1) {
            let line = &mut acc[row * n..(row + 1) * n];
            let cover = |s: f32| match rule {
                FillRule::NonZero => s.abs().min(1.0),
                FillRule::EvenOdd => {
                    let m = s.abs() % 2.0;
                    if m > 1.0 { 2.0 - m } else { m }
                }
            };
            let end = b.min(w);
            let mut s = 0.0;
            let out = self.row(r.y0 + row as i32, a.min(end), end);
            for (o, d) in out.iter_mut().zip(&line[a.min(end)..end]) {
                s += d;
                *o = cover(s);
            }
            // 右の端の外で閉じる形: 最後の割合のまま、端まで続く
            if cover(s) > 1e-3 && end < w {
                self.row(r.y0 + row as i32, end, w).fill(cover(s));
            }
            line[a..(b + 1).min(n)].fill(0.0);
        }
        self.acc = acc;
    }
}

fn over(d: &mut [f32], s: [f32; 4], m: f32) {
    let k = 1.0 - s[3] * m;
    for (d, s) in d.iter_mut().zip(s) {
        *d = s * m + *d * k;
    }
}

/// 1 行分の割合 `m` で、色を重ねる（`erase` なら消す）
fn ink_row(dst: &mut [f32], m: &[f32], ink: &Ink, x: f64, y: f64, erase: bool) {
    if erase {
        let look = |i: usize| match ink {
            Ink::Solid(c) => c[3],
            Ink::Linear(..) | Ink::Radial(..) => pick(ink, x + i as f64, y)[3],
        };
        for (i, (d, m)) in dst.chunks_exact_mut(4).zip(m).enumerate() {
            let k = 1.0 - m * look(i);
            d.iter_mut().for_each(|v| *v *= k);
        }
        return;
    }
    match ink {
        Ink::Solid(c) => {
            for (d, m) in dst.chunks_exact_mut(4).zip(m) {
                over(d, *c, *m);
            }
        }
        _ => {
            for (i, (d, m)) in dst.chunks_exact_mut(4).zip(m).enumerate() {
                if *m > 0.0 {
                    over(d, pick(ink, x + i as f64, y), *m);
                }
            }
        }
    }
}

/// 出力の座標 (x, y) の色
#[inline(always)]
fn pick(ink: &Ink, x: f64, y: f64) -> [f32; 4] {
    let (t, table) = match ink {
        Ink::Solid(c) => return *c,
        Ink::Linear(k, t) => (k[0] * x + k[1] * y + k[2], t),
        Ink::Radial(k, t) => ((k[0] * x + k[2] * y + k[4]).hypot(k[1] * x + k[3] * y + k[5]), t),
    };
    table[(t.clamp(0.0, 1.0) * STEPS as f64 + 0.5) as usize]
}

/// 画像の画素（プリマルチプライド）
#[inline(always)]
fn texel(img: &RgbaImage, x: i64, y: i64) -> [f32; 4] {
    let i = (y.clamp(0, img.h as i64 - 1) * img.w as i64 + x.clamp(0, img.w as i64 - 1)) as usize;
    let c: [f32; 4] = if img.deep {
        let s = &img.data[i * 8..i * 8 + 8];
        std::array::from_fn(|k| u16::from_le_bytes([s[k * 2], s[k * 2 + 1]]) as f32 / 65535.0)
    } else {
        let s = &img.data[i * 4..i * 4 + 4];
        std::array::from_fn(|k| s[k] as f32 / 255.0)
    };
    [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
}

fn bilinear(img: &RgbaImage, u: f64, v: f64) -> [f32; 4] {
    let (u, v) = (u.clamp(0.0, img.w as f64 - 1.0), v.clamp(0.0, img.h as f64 - 1.0));
    let (x, y) = (u.floor(), v.floor());
    let (tx, ty) = ((u - x) as f32, (v - y) as f32);
    let (x, y) = (x as i64, y as i64);
    let row = |y: i64| {
        let (a, b) = (texel(img, x, y), if tx > 0.0 { texel(img, x + 1, y) } else { [0.0; 4] });
        std::array::from_fn::<f32, 4, _>(|k| a[k] * (1.0 - tx) + b[k] * tx)
    };
    let a = row(y);
    if ty == 0.0 {
        return a;
    }
    let b = row(y + 1);
    std::array::from_fn(|k| a[k] * (1.0 - ty) + b[k] * ty)
}

impl Pic {
    /// 出力の画素の中心 (x, y) の色と、画像に覆われる割合
    fn at(&self, x: f64, y: f64) -> ([f32; 4], f32) {
        let [u, v] = geom::apply(&self.inv, [x, y]);
        let cover = |u: f64, n: u32, k: f32| (((u + 0.5).min(n as f64 - 0.5 - u)) as f32 * k + 0.5).clamp(0.0, 1.0);
        let c = cover(u, self.img.w, self.size[0]) * cover(v, self.img.h, self.size[1]);
        if c <= 0.0 {
            return ([0.0; 4], 0.0);
        }
        let [nu, nv] = self.taps;
        if nu * nv == 1 {
            return (bilinear(&self.img, u, v), c);
        }
        // 縮めるとき: 画素の中の点の平均
        let mut s = [0.0f32; 4];
        for j in 0..nv {
            for i in 0..nu {
                let (p, q) = ((i as f64 + 0.5) / nu as f64 - 0.5, (j as f64 + 0.5) / nv as f64 - 0.5);
                let [u, v] = geom::apply(&self.inv, [x + p, y + q]);
                let t = bilinear(&self.img, u, v);
                s.iter_mut().zip(t).for_each(|(a, b)| *a += b);
            }
        }
        let n = 1.0 / (nu * nv) as f32;
        (s.map(|v| v * n), c)
    }
}

#[derive(Default)]
struct Work {
    mask: Mask,
    spare: Vec<Vec<f32>>,
}

/// `ops` を下から順に、帯 `band` の作業の画像 `dst`（プリマルチプライドの RGBA）へ重ねる。描くのは `clip` の中だけ
fn paint(ops: &[Op], band: &Rect, clip: &Rect, dst: &mut [f32], wk: &mut Work, white: f32) {
    let w = (band.x1 - band.x0) as usize;
    let line = |k: usize, a: usize, n: usize| (k * w + a) * 4..(k * w + a + n) * 4;
    for op in ops {
        let r = op.bb().cross(clip);
        if r.empty() {
            continue;
        }
        let (dx, dy) = ((r.x0 - band.x0) as usize, (r.y0 - band.y0) as usize);
        let (rw, rows) = ((r.x1 - r.x0) as usize, (r.y1 - r.y0) as usize);
        match op {
            Op::Prim(p) => {
                if let Form::Image(i) = &p.form {
                    for k in 0..rows {
                        let y = (r.y0 + k as i32) as f64 + 0.5;
                        for (q, d) in dst[line(dy + k, dx, rw)].chunks_exact_mut(4).enumerate() {
                            let (c, m) = i.at((r.x0 + q as i32) as f64 + 0.5, y);
                            let m = m * i.opacity;
                            if m <= 0.0 {
                            } else if p.erase {
                                d.iter_mut().for_each(|v| *v *= 1.0 - c[3] * m);
                            } else {
                                over(d, c, m);
                            }
                        }
                    }
                    continue;
                }
                wk.mask.start(&r);
                match &p.form {
                    Form::Sticks(v, same) => wk.mask.sticks(v, *same, &r),
                    Form::Fill(e, rule) => wk.mask.fill(e, *rule, &r),
                    Form::Image(_) => {}
                }
                wk.mask.take(|k, a, m| ink_row(&mut dst[line(dy + k, dx + a, m.len())], m, &p.ink, (r.x0 + a as i32) as f64 + 0.5, (r.y0 + k as i32) as f64 + 0.5, p.erase));
            }
            Op::Group { ops, opacity, blend, mask, erase, .. } => {
                let blank = |wk: &mut Work| {
                    let mut b = wk.spare.pop().unwrap_or_default();
                    if b.len() < dst.len() {
                        b.resize(dst.len(), 0.0);
                    }
                    (0..rows).for_each(|k| b[line(dy + k, dx, rw)].fill(0.0));
                    b
                };
                let mut own = blank(wk);
                paint(ops, band, &r, &mut own, wk, white);
                if let Some((m, invert)) = mask {
                    let mut shape = blank(wk);
                    paint(m, band, &r, &mut shape, wk, white);
                    for k in 0..rows {
                        for (d, m) in own[line(dy + k, dx, rw)].chunks_exact_mut(4).zip(shape[line(dy + k, dx, rw)].chunks_exact(4)) {
                            let k = if *invert { 1.0 - m[3] } else { m[3] };
                            d.iter_mut().for_each(|v| *v *= k);
                        }
                    }
                    wk.spare.push(shape);
                }
                for k in 0..rows {
                    for (d, s) in dst[line(dy + k, dx, rw)].chunks_exact_mut(4).zip(own[line(dy + k, dx, rw)].chunks_exact(4)) {
                        if s[3] <= 0.0 {
                            continue;
                        }
                        let s = [s[0] * opacity, s[1] * opacity, s[2] * opacity, s[3] * opacity];
                        if *erase {
                            d.iter_mut().for_each(|v| *v *= 1.0 - s[3]);
                        } else if *blend == 0 {
                            over(d, s, 1.0);
                        } else {
                            let o = lemonteavideo_core::effects::blend_px_w(*blend, [d[0], d[1], d[2], d[3]], s, white);
                            d.copy_from_slice(&o);
                        }
                    }
                }
                wk.spare.push(own);
            }
        }
    }
}

/// 描いた絵: 出力の一部分（左上の位置と画像。ストレートアルファ）
#[derive(Debug)]
pub struct Picture {
    pub x: u32,
    pub y: u32,
    pub img: Arc<RgbaImage>,
}

/// 図形を、`w` x `h` 画素の出力の座標に直して、描く順に並べる
fn lay(scene: &Scene, root: &Mat, w: u32, h: u32, sizes: &dyn Fn(&str) -> Option<(u32, u32)>, src: &mut dyn Pictures) -> Result<Vec<Op>> {
    let mut draws = Vec::new();
    collect(&scene.nodes, &mut draws);
    // 文字と画像は、覚えてあるものを使うので順に。図形はまとめて別々のスレッドで
    let jobs = draws.into_iter().map(|d| { let m = geom::mul(root, &d.m); ready(d, &m, sizes, src).map(|r| (d, m, r)) }).collect::<Result<Vec<_>>>()?;
    let target = src.target().0;
    let plain = target.sdr_passthrough();
    let col = |c: [u8; 3]| if plain { c.map(|v| v as f32 / 255.0) } else { target.srgb8_to_signal(c) };
    let made: Vec<Vec<Prim>> = jobs.into_par_iter().with_min_len(8).map(|(d, m, r)| prims(d, &m, r, &col, w, h)).collect();
    Ok(assemble(&scene.nodes, &mut made.into_iter()))
}

/// アニメーションの絵を、`w` x `h` 画素の出力に描く。`root` はアニメーションの座標 → 出力の画素。見えるものがなければ None
/// `cut`: アニメーションの広さからはみ出した所を見せない。`sizes`: 画像の素材の元の大きさ
pub(crate) fn render(scene: &Scene, root: &Mat, w: u32, h: u32, cut: bool, sizes: &dyn Fn(&str) -> Option<(u32, u32)>, src: &mut dyn Pictures) -> Result<Option<Picture>> {
    let ops = lay(scene, root, w, h, sizes, src)?;
    let (target, deep) = src.target();
    let white = target.white_signal();
    let canvas = Rect { x0: 0, y0: 0, x1: w as i32, y1: h as i32 };
    let (sw, sh) = (scene.width as f64, scene.height as f64);
    let corners = [[0.0, 0.0], [sw, 0.0], [sw, sh], [0.0, sh]].map(|p| geom::apply(root, p));
    let mut stage = PathData::default();
    stage.0.extend([Seg::Move([0.0, 0.0]), Seg::Line([sw as f32, 0.0]), Seg::Line([sw as f32, sh as f32]), Seg::Line([0.0, sh as f32]), Seg::Close]);
    let covers = !cut || geom::invert(root).is_some_and(|i| {
        [[0.0, 0.0], [w as f64, 0.0], [0.0, h as f64], [w as f64, h as f64]].into_iter().all(|c| {
            let [x, y] = geom::apply(&i, c);
            // 出力の 100 分の 1 画素くらいの誤差は見ない
            let e = 0.01 * i[0].hypot(i[1]).max(i[2].hypot(i[3]));
            x >= -e && y >= -e && x <= sw + e && y <= sh + e
        })
    });
    let frame = if covers { None } else { fill(&stage, FillRule::NonZero, root, w, h) };
    if !covers && frame.is_none() {
        return Ok(None);
    }
    let mut crop = bounds(&ops).cross(&canvas);
    if cut {
        crop = crop.cross(&Rect::of(corners, 0.0));
    }
    if crop.empty() {
        return Ok(None);
    }
    let (cw, ch) = ((crop.x1 - crop.x0) as usize, (crop.y1 - crop.y0) as usize);
    let bpp = if deep { 8 } else { 4 };
    let rows = (BAND_BYTES / (cw * 16)).clamp(8, 64);
    let mut data = vec![0u8; cw * ch * bpp];
    data.par_chunks_mut(cw * bpp * rows).enumerate().for_each_init(
        || (Work::default(), Vec::<f32>::new()),
        |(wk, buf), (i, out)| {
            let n = out.len() / (cw * bpp);
            let y0 = crop.y0 + (i * rows) as i32;
            let band = Rect { x0: crop.x0, y0, x1: crop.x1, y1: y0 + n as i32 };
            buf.clear();
            buf.resize(cw * n * 4, 0.0);
            paint(&ops, &band, &band, buf, wk, white);
            if let Some(f) = &frame {
                let r = f.bb.cross(&band);
                let mut keep = vec![0.0f32; cw * n];
                if !r.empty() {
                    wk.mask.start(&r);
                    if let Form::Fill(e, rule) = &f.form {
                        wk.mask.fill(e, *rule, &r);
                    }
                    let (dx, dy) = ((r.x0 - band.x0) as usize, (r.y0 - band.y0) as usize);
                    wk.mask.take(|k, a, m| keep[(dy + k) * cw + dx + a..][..m.len()].copy_from_slice(m));
                }
                for (d, k) in buf.chunks_exact_mut(4).zip(keep) {
                    d.iter_mut().for_each(|v| *v *= k);
                }
            }
            for (o, c) in out.chunks_exact_mut(bpp).zip(buf.chunks_exact(4)) {
                let a = c[3];
                if a <= 0.0 {
                    continue;
                }
                let k = 1.0 / a;
                let v = [c[0] * k, c[1] * k, c[2] * k, a].map(|v| v.clamp(0.0, 1.0));
                if deep {
                    for (o, v) in o.chunks_exact_mut(2).zip(v) {
                        o.copy_from_slice(&((v * 65535.0 + 0.5) as u16).to_le_bytes());
                    }
                } else {
                    for (o, v) in o.iter_mut().zip(v) {
                        *o = (v * 255.0 + 0.5) as u8;
                    }
                }
            }
        },
    );
    Ok(Some(Picture { x: crop.x0 as u32, y: crop.y0 as u32, img: Arc::new(RgbaImage { w: cw as u32, h: ch as u32, data, deep }) }))
}

/// アニメーションを 1 枚ずつ、好きな大きさで描くもの（一覧の小さな絵・AI に見せる表など。動画の合成とは別に使う）
pub struct Painter {
    src: crate::compose::Sources,
}

/// `Painter::bounds` で、負の座標のものも測れるように、ずらしておく量
const FAR: f64 = 60_000.0;

impl Painter {
    /// `resolve`: 画像の素材の ID → ファイル
    pub fn new(resolve: crate::compose::Resolver) -> Painter {
        Painter { src: crate::compose::Sources::new(false, resolve, false) }
    }

    fn sizes(p: &lemonteavideo_core::Project) -> impl Fn(&str) -> Option<(u32, u32)> + '_ {
        |id| p.media(id).and_then(|m| m.stream_out(None)).map(|v| (v.width, v.height))
    }

    /// `w` x `h` 画素の画像に描く。`m` はアニメーションの座標 → 画素、`cut` はアニメーションの広さで切るか、`back` は背景の色（None は透明）
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, p: &lemonteavideo_core::Project, scene: &Scene, m: &Mat, w: u32, h: u32, cut: bool, back: Option<[u8; 4]>) -> Result<RgbaImage> {
        self.src.begin_frame();
        let pic = render(scene, m, w, h, cut, &Self::sizes(p), &mut self.src)?;
        let mut data = back.unwrap_or([0; 4]).repeat((w * h) as usize);
        if let Some(pic) = pic {
            let n = pic.img.w as usize * 4;
            for (y, row) in pic.img.data.chunks_exact(n).enumerate() {
                let at = ((pic.y as usize + y) * w as usize + pic.x as usize) * 4;
                for (d, s) in data[at..at + n].chunks_exact_mut(4).zip(row.chunks_exact(4)) {
                    match (s[3], d[3]) {
                        (0, _) => {}
                        (255, _) | (_, 0) => d.copy_from_slice(s),
                        (a, b) => {
                            // 半透明どうし
                            let (a, b) = (a as f32 / 255.0, b as f32 / 255.0);
                            let o = a + b * (1.0 - a);
                            for k in 0..3 {
                                d[k] = ((s[k] as f32 * a + d[k] as f32 * b * (1.0 - a)) / o + 0.5) as u8;
                            }
                            d[3] = (o * 255.0 + 0.5) as u8;
                        }
                    }
                }
            }
        }
        Ok(RgbaImage { w, h, data, deep: false })
    }

    /// 動画の合成と同じように、見える所だけを描く（広さで切る）
    pub fn draw_raw(&mut self, p: &lemonteavideo_core::Project, scene: &Scene, m: &Mat, w: u32, h: u32) -> Result<Option<Picture>> {
        self.src.begin_frame();
        render(scene, m, w, h, true, &Self::sizes(p), &mut self.src)
    }

    /// 画像の素材のファイルの場所が変わった: 読んだ画像を捨てる（素材の ID ごとに持っているので、捨てないと前のファイルの絵が残る）
    pub fn files_changed(&mut self) {
        self.src.reopen();
    }

    /// 見えるものの範囲 [左, 上, 右, 下]（アニメーションの座標）。何もなければ None
    pub fn bounds(&mut self, p: &lemonteavideo_core::Project, scene: &Scene) -> Result<Option<[f64; 4]>> {
        self.bounds_at(p, scene, 1.0)
    }

    /// `bounds` を、座標の 1 を `k` に分けた細かさで（大きい `k` では、遠くまで測れない: ±60000 / k）
    pub fn bounds_at(&mut self, p: &lemonteavideo_core::Project, scene: &Scene, k: f64) -> Result<Option<[f64; 4]>> {
        self.src.begin_frame();
        let n = (FAR * 2.0) as u32;
        let b = bounds(&lay(scene, &[k, 0.0, 0.0, k, FAR, FAR], n, n, &Self::sizes(p), &mut self.src)?);
        Ok((!b.empty()).then(|| [b.x0, b.y0, b.x1, b.y1].map(|v| (v as f64 - FAR) / k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::animation::{AnimLayer, Animation, Cel, Items, Symbol};

    /// 色の 1 つもないグラデーション（手で書いた、壊れたデータ）は、何も描かないだけ
    #[test]
    fn an_empty_gradient_paints_nothing() {
        let it: lemonteavideo_core::animation::Item = serde_json::from_value(serde_json::json!({ "type": "path", "d": "M 0 0 H 8 V 8 H 0 Z", "fill": { "type": "linear", "from": [0, 0], "to": [8, 8], "stops": [] } })).unwrap();
        let l = AnimLayer { cels: vec![Cel::new(0, vec![it])], ..AnimLayer::new("l", "") };
        let a = Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 8, height: 8, frame_rate: Animation::default_rate(), timeline_id: None, root: "s".into(), symbols: vec![Symbol::new("s", "", 1, vec![l])], extra: Default::default() };
        let img = Painter::new(Box::new(|_| None)).draw(&lemonteavideo_core::Project::new("", Default::default()), &a.scene(0.0), &geom::IDENTITY, 8, 8, true, None).unwrap();
        assert!(img.data.iter().all(|v| *v == 0));
    }
    use serde_json::{Value, json};

    /// タイムライン設定と同期して、解像度とフレームレートを変えても、同じ大きさに描いた絵は同じ（文字も本物の字で）。
    /// 24 → 60 fps では、奇数のフレームで替わる絵の時刻が半フレームずれる（ちょうどのフレームがない）ので、割り切れる所で比べる
    #[test]
    fn a_synced_animation_paints_the_same() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{Project, Rational, SequenceSettings};
        let settings = |w: u32, h: u32, fps: i64| SequenceSettings { width: w, height: h, frame_rate: Rational::integer(fps), ..Default::default() };
        let mut ed = Editor::new(Project::new("", Default::default()));
        let tl = ed.apply(Command::CreateTimeline { name: "t".into(), settings: Some(settings(1920, 1080, 24)) }).unwrap().created[0].clone();
        let a: Animation = serde_json::from_str(LEMON).unwrap();
        ed.apply(Command::CreateAnimation { name: a.name, kind: None, width: Some(a.width), height: Some(a.height), frame_rate: Some(a.frame_rate), length: None, root: Some(a.root), symbols: a.symbols, timeline_id: Some(tl.clone()) }).unwrap();
        let mut painter = Painter::new(Box::new(|_| None));
        let mut paint = |p: &Project, f: f64| {
            let a = &p.animations[0];
            let k = 960.0 / a.width as f64;
            painter.draw(p, &a.scene(f), &[k, 0.0, 0.0, k, 0.0, 0.0], 960, 540, true, None).unwrap().data
        };
        let frames = [0.0, 8.0, 24.0, 30.0, 52.0, 72.0, 90.0];
        let before = frames.map(|f| paint(&ed.project, f));
        assert!(before.iter().all(|b| b.iter().any(|v| *v != 0)));
        for (w, h, fps) in [(7680, 4320, 48), (1280, 720, 24), (3840, 2160, 60), (1920, 1080, 120)] {
            ed.apply(Command::SetTimelineSettings { timeline_id: tl.clone(), settings: settings(w, h, fps), adjust: None }).unwrap();
            assert_eq!(ed.project.animations[0].width, w);
            for (f, b) in frames.iter().zip(&before).filter(|(f, _)| fps % 24 == 0 || **f % 24.0 == 0.0) {
                let a = paint(&ed.project, f * fps as f64 / 24.0);
                let (far, most) = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).fold((0, 0), |(n, m), d| (n + (d > 4) as usize, m.max(d)));
                assert!(far < a.len() / 1000, "{w}x{h} {fps} fps フレーム {f}: 違う所 {far} / {}、いちばん違う {most}", a.len());
            }
            assert!(ed.undo());
        }
    }

    const LEMON: &str = include_str!("../../lemonteavideo-core/tests/fixtures/animation/lemon.json");

    /// 文字は四角、画像は 1 色で返す
    struct Plain;
    impl Pictures for Plain {
        fn text(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<(Arc<RgbaImage>, f64)> {
            let (w, h) = ((style.size * xy[0] * text.chars().count() as f64).round() as u32, (style.size * xy[1]).round() as u32);
            Ok((Arc::new(RgbaImage { w, h, data: [255, 0, 0, 255].repeat((w * h) as usize), deep: false }), 0.0))
        }
        fn image(&mut self, _: &str, size: (u32, u32), _: [f64; 2]) -> Result<Arc<RgbaImage>> {
            Ok(Arc::new(RgbaImage { w: size.0, h: size.1, data: [0, 0, 255, 255].repeat((size.0 * size.1) as usize), deep: false }))
        }
        fn target(&self) -> (crate::hdr::Target, bool) {
            (crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709), false)
        }
    }

    /// ステージだけのアニメーション（100 x 100）
    fn stage(layers: Value) -> Animation {
        let layers: Vec<AnimLayer> = serde_json::from_value(layers).unwrap();
        Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 100, height: 100, frame_rate: lemonteavideo_core::Rational::integer(24), timeline_id: None, root: "r".into(), symbols: vec![Symbol::new("r", "", 1, layers)], extra: Default::default() }
    }

    fn one(items: Value) -> Animation {
        let mut a = stage(json!([]));
        a.symbols[0].layers.push(AnimLayer { cels: vec![Cel::new(0, serde_json::from_value::<Items>(items).unwrap())], ..AnimLayer::new("l", "") });
        a
    }

    /// 出力の全体の画像にしたもの
    fn full(p: Option<Picture>, w: u32, h: u32) -> RgbaImage {
        let mut out = RgbaImage { w, h, data: vec![0; (w * h * 4) as usize], deep: false };
        if let Some(p) = p {
            for y in 0..p.img.h {
                let (s, d) = ((y * p.img.w * 4) as usize, (((y + p.y) * w + p.x) * 4) as usize);
                let n = p.img.w as usize * 4;
                out.data[d..d + n].copy_from_slice(&p.img.data[s..s + n]);
            }
        }
        out
    }

    fn draw_at(a: &Animation, t: f64, m: Mat, w: u32, h: u32) -> RgbaImage {
        full(render(&a.scene(t), &m, w, h, true, &|_| Some((20, 10)), &mut Plain).unwrap(), w, h)
    }

    /// 縦横の割合を変えずに `w` x `h` いっぱいに
    fn draw(a: &Animation, w: u32, h: u32) -> RgbaImage {
        draw_at(a, 0.0, [w as f64 / a.width as f64, 0.0, 0.0, h as f64 / a.height as f64, 0.0, 0.0], w, h)
    }

    impl RgbaImage {
        fn px(&self, x: u32, y: u32) -> [u8; 4] {
            let i = ((y * self.w + x) * 4) as usize;
            self.data[i..i + 4].try_into().unwrap()
        }
        /// 塗られた面積（画素）
        fn area(&self) -> f64 {
            self.data.chunks(4).map(|c| c[3] as f64 / 255.0).sum()
        }
    }

    fn near(a: f64, b: f64, e: f64) {
        assert!((a - b).abs() <= e, "{a} / {b}");
    }

    #[test]
    fn strokes_cover_the_right_area() {
        let line = |size: f64, pts: Value| one(json!([{ "type": "stroke", "size": size, "color": "#000000", "points": pts }]));
        // 点は円
        let dot = draw(&line(10.0, json!([50.3, 50.7, 1])), 100, 100);
        near(dot.area(), std::f64::consts::PI * 25.0, 0.4);
        assert_eq!((dot.px(50, 50)[3], dot.px(50, 57)[3]), (255, 0));
        // まっすぐな線: 長さ x 太さ + 両端の半円。細い線も、太さの分の濃さ（太くも、消えもしない）
        for (size, turn) in [(12.0, 0.0), (3.0, 0.4), (1.0, 0.0), (0.3, 1.1), (0.05, 0.0)] {
            let (s, c) = f64::sin_cos(turn);
            let p = |r: f64| [50.0 + r * c, 50.0 + r * s];
            let (a, b) = (p(-30.0), p(30.0));
            let img = draw(&line(size, json!([a[0], a[1], 1, b[0], b[1], 1])), 100, 100);
            near(img.area(), 60.0 * size + std::f64::consts::PI * size * size / 4.0, (60.0 * size * 0.02).max(0.35));
        }
        // 太さの割合が変わる線は、台形
        let taper = draw(&line(20.0, json!([20, 50, 0, 80, 50, 1])), 100, 100);
        near(taper.area(), 60.0 * 10.0 + std::f64::consts::PI * 50.0, 6.0);
    }

    /// 太い曲がった線の中に、すき間や濃さのむらがない
    #[test]
    fn thick_curves_have_no_seams() {
        let pts: Vec<f64> = (0..24).flat_map(|i| { let a = i as f64 * 0.55; [50.0 + (8.0 + i as f64 * 1.3) * a.cos(), 50.0 + (8.0 + i as f64 * 1.3) * a.sin(), 0.6 + 0.4 * (i as f64).sin().abs()] }).collect();
        let a = one(json!([{ "type": "stroke", "size": 9, "color": "#204060", "points": pts }]));
        let k = 8.0;
        let img = draw(&a, 800, 800);
        let v = Points::new(pts.chunks(3).map(|p| [p[0], p[1], p[2]]));
        let s = stroke(&v, 9.0, &[k, 0.0, 0.0, k, 0.0, 0.0]).unwrap();
        let Form::Sticks(sticks, true) = s.form else { panic!() };
        // 線の中心から、太さの半分の少し内側までは、全部塗られている
        let mut seen = 0;
        for s in &sticks {
            // 見る画素の真ん中は、点から 0.71 画素まで離れる
            let r = s.r0.min(s.r1) - 1.3;
            for q in 0..16 {
                let (u, v) = (s.len * (q % 4) as f32 / 4.0, r * ((q / 4) as f32 / 1.5 - 1.0));
                let (x, y) = (s.at[0] + s.along[0] * u + s.off[0] * v, s.at[1] + s.along[1] * u + s.off[1] * v);
                assert_eq!(img.px(x as u32, y as u32)[3], 255, "{x} {y}");
                seen += 1;
            }
        }
        assert!(seen > 2000);
        assert!(img.data.chunks(4).all(|c| c[3] == 0 || c[..3] == [0x20, 0x40, 0x60] || c[3] < 255));
    }

    /// つぶれた変形（横だけ伸ばす・斜めに傾く）でも、線の太さは図形と一緒に伸び縮みする
    #[test]
    fn squashed_strokes_keep_their_shape() {
        let dot = json!([{ "type": "stroke", "size": 20, "color": "#000000", "points": [0, 0, 1], "x": 50, "y": 50, "scale_x": 2, "scale_y": 0.5 }]);
        let img = draw(&one(dot), 100, 100);
        near(img.area(), std::f64::consts::PI * 100.0, 1.5);
        assert_eq!([img.px(66, 50)[3], img.px(72, 50)[3], img.px(50, 53)[3], img.px(50, 57)[3]], [255, 0, 255, 0]);
        // 縦の線は太く、横の線は細くなる
        let cross = json!([{ "type": "stroke", "size": 4, "color": "#000000", "points": [-10, 0, 1, 10, 0, 1], "x": 50, "y": 50, "scale_x": 2, "scale_y": 0.5 }]);
        near(draw(&one(cross), 100, 100).area(), 40.0 * 2.0 + std::f64::consts::PI * 2.0 * 2.0, 1.5);
        // 回した部品の中を、さらに伸ばす（四角がひし形になる）
        let mut a = one(json!([{ "type": "symbol", "symbol": "s", "x": 50, "y": 50, "scale_x": 2 }]));
        a.symbols.push(Symbol::new("s", "", 1, vec![AnimLayer { cels: vec![Cel::new(0, serde_json::from_value::<Items>(json!([{ "type": "path", "d": "M -10 0 L 10 0", "line": { "color": "#000000", "width": 4 }, "rotation": 45 }])).unwrap())], ..AnimLayer::new("l", "") }]));
        near(draw(&a, 100, 100).area(), (20.0 * 4.0 + std::f64::consts::PI * 4.0) * 2.0, 3.0);
    }

    #[test]
    fn fills_cover_the_right_area() {
        let sq = |more: Value| {
            let mut v = json!({ "type": "path", "d": "M 0 0 L 30 0 L 30 20 L 0 20 Z", "fill": "#ff8000" });
            more.as_object().unwrap().iter().for_each(|(k, x)| v[k] = x.clone());
            one(json!([v]))
        };
        // 画素の途中で終わる四角の縁は、覆われる割合の濃さ
        let img = draw(&sq(json!({ "x": 10.25, "y": 10.5 })), 100, 100);
        near(img.area(), 600.0, 0.5);
        assert_eq!([img.px(10, 20), img.px(40, 20), img.px(20, 10), img.px(20, 20)].map(|p| p[3]), [191, 64, 128, 255]);
        assert_eq!(img.px(20, 20), [255, 128, 0, 255]);
        // 回しても面積は同じ
        for r in [10.0, 33.0, 45.0, 90.0, 200.0] {
            near(draw(&sq(json!({ "x": 50, "y": 50, "rotation": r, "origin": [15, 10], "scale_x": 1.5 })), 100, 100).area(), 900.0, 1.0);
        }
        // 画面からはみ出した分は切れる（左・右・上・下。ほとんど水平な辺が、左の端の外から入ってくるときも）
        for (x, y, w, h) in [(-10.0, 40.0, 20.0, 20.0), (85.0, 40.0, 15.0, 20.0), (40.0, -5.0, 30.0, 15.0), (40.0, 90.0, 30.0, 10.0), (-500.0, 0.0, 0.0, 0.0)] {
            near(draw(&sq(json!({ "x": x, "y": y })), 100, 100).area(), w * h, 0.5);
        }
        let slope = one(json!([{ "type": "path", "d": "M -900 10 L 100 60 L 100 100 L -900 100 Z", "fill": "#000000" }]));
        near(draw(&slope, 100, 100).area(), 100.0 * 100.0 - (55.0 + 60.0) / 2.0 * 100.0, 1.0);
    }

    #[test]
    fn overlapping_outlines_follow_the_rule() {
        let two = |rule: &str, flip: bool| one(json!([{ "type": "path", "rule": rule, "fill": "#000000", "d": if flip { "M 10 10 H 60 V 60 H 10 Z M 30 30 V 80 H 80 V 30 Z" } else { "M 10 10 H 60 V 60 H 10 Z M 30 30 H 80 V 80 H 30 Z" } }]));
        let (sum, lap) = (2.0 * 2500.0, 900.0);
        near(draw(&two("nonzero", false), 100, 100).area(), sum - lap, 0.5);
        near(draw(&two("evenodd", false), 100, 100).area(), sum - 2.0 * lap, 0.5);
        near(draw(&two("nonzero", true), 100, 100).area(), sum - 2.0 * lap, 0.5);
        // 丸い縁の角・閉じた図形の縁は、始めと終わりがつながる
        let ring = one(json!([{ "type": "path", "d": "M 20 20 H 80 V 80 H 20 Z", "line": { "color": "#000000", "width": 10 } }]));
        near(draw(&ring, 100, 100).area(), 60.0 * 10.0 * 4.0 - 25.0 * 4.0 + 4.0 * (std::f64::consts::PI * 25.0 / 4.0), 1.5);
    }

    #[test]
    fn gradients_follow_their_line() {
        let g = |kind: &str, from: [f64; 2], to: [f64; 2]| one(json!([{ "type": "path", "d": "M 0 0 H 100 V 100 H 0 Z", "fill": { "type": kind, "from": from, "to": to, "stops": [[0, "#000000"], [0.5, "#ff0000"], [1, "#ffffff00"]] } }]));
        let img = draw(&g("linear", [0.0, 0.0], [100.0, 0.0]), 200, 200);
        near(img.px(50, 20)[0] as f64, 255.0 * 0.505, 2.0);
        assert_eq!((img.px(0, 0)[3], img.px(99, 5)), (255, [254, 0, 0, 255]));
        near(img.px(150, 100)[3] as f64, 255.0 * 0.495, 2.0);
        near(img.px(150, 100)[1] as f64, 255.0 * 0.505, 3.0);
        let img = draw(&g("radial", [50.0, 50.0], [50.0, 90.0]), 100, 100);
        near(img.px(70, 50)[0] as f64, 254.0, 4.0);
        assert_eq!((img.px(50, 50)[0] < 12, img.px(95, 50)[3]), (true, 0));
    }

    #[test]
    fn groups_masks_and_erasers() {
        let sq = |x: f64, c: &str| json!({ "type": "path", "d": "M 0 0 H 40 V 40 H 0 Z", "fill": c, "x": x, "y": 30 });
        let cel = |items: Value| json!([{ "at": 0, "items": items }]);
        // まとめて薄くするので、重なりは透けない
        let a = stage(json!([{ "id": "a", "opacity": 0.5, "cels": cel(json!([sq(10.0, "#ff0000"), sq(30.0, "#0000ff")])) }]));
        let img = draw(&a, 100, 100);
        assert_eq!((img.px(20, 50), img.px(40, 50), img.px(60, 50)), ([255, 0, 0, 128], [0, 0, 255, 128], [0, 0, 255, 128]));
        // 塗りと縁のあるものを薄くするときも
        let mut v = sq(30.0, "#ff0000");
        (v["line"], v["opacity"]) = (json!({ "color": "#00ff00", "width": 10 }), json!(0.5));
        let img = draw(&one(json!([v])), 100, 100);
        assert_eq!((img.px(32, 50), img.px(50, 50)), ([0, 255, 0, 128], [255, 0, 0, 128]));
        // 切り抜き・逆・消しゴム・合成モード
        let cut = |invert: bool| draw(&stage(json!([{ "id": "m", "cels": cel(json!([sq(30.0, "#000000")])) }, { "id": "a", "mask": "m", "mask_invert": invert, "cels": cel(json!([sq(10.0, "#ff0000")])) }])), 100, 100);
        near(cut(false).area(), 20.0 * 40.0, 0.5);
        near(cut(true).area(), 20.0 * 40.0, 0.5);
        assert_eq!((cut(false).px(40, 50)[3], cut(false).px(20, 50)[3], cut(true).px(40, 50)[3], cut(true).px(20, 50)[3]), (255, 0, 0, 255));
        let mut e = sq(30.0, "#00000080");
        e["erase"] = json!(true);
        let img = draw(&stage(json!([{ "id": "u", "cels": cel(json!([sq(50.0, "#00ff00")])) }, { "id": "a", "cels": cel(json!([sq(10.0, "#ff0000"), e])) }])), 100, 100);
        assert_eq!((img.px(20, 50), img.px(60, 50)), ([255, 0, 0, 255], [0, 255, 0, 255]), "ほかのレイヤーは消さない");
        near(img.px(40, 50)[3] as f64, 127.0, 1.0);
        let img = draw(&stage(json!([{ "id": "u", "cels": cel(json!([sq(10.0, "#808080")])) }, { "id": "a", "blend": "multiply", "cels": cel(json!([sq(30.0, "#ff8000")])) }])), 100, 100);
        assert_eq!((img.px(20, 50), img.px(60, 50)), ([128, 128, 128, 255], [255, 128, 0, 255]));
        near(img.px(40, 50)[1] as f64, 64.0, 1.0);
    }

    /// 広さの外は見せない。クリップの拡大・回転は、図形に掛けてから描く
    #[test]
    fn the_stage_is_cut_and_moves_as_one() {
        let a = one(json!([{ "type": "path", "d": "M -50 -50 H 150 V 150 H -50 Z", "fill": "#000000" }]));
        let img = draw_at(&a, 0.0, [0.5, 0.0, 0.0, 0.5, 20.25, 30.0], 200, 200);
        near(img.area(), 2500.0, 0.5);
        assert_eq!((img.px(20, 50)[3], img.px(21, 50)[3], img.px(70, 50)[3], img.px(71, 50)[3], img.px(40, 29)[3]), (191, 255, 64, 0, 0));
        let (s, c) = 30f64.to_radians().sin_cos();
        near(draw_at(&a, 0.0, [c, s, -s, c, 90.0, 20.0], 200, 200).area(), 10000.0, 2.0);
        // 部品だけを見るときは、広さで切らない
        assert!(full(render(&a.scene(0.0), &[0.5, 0.0, 0.0, 0.5, 60.0, 60.0], 200, 200, false, &|_| None, &mut Plain).unwrap(), 200, 200).area() > 9999.0);
        // 何も見えない
        assert!(render(&a.scene(0.0), &[1.0, 0.0, 0.0, 1.0, 500.0, 0.0], 200, 200, true, &|_| None, &mut Plain).unwrap().is_none());
        assert!(render(&stage(json!([])).scene(0.0), &geom::IDENTITY, 100, 100, true, &|_| None, &mut Plain).unwrap().is_none());
    }

    #[test]
    fn text_and_images_sit_on_their_middle() {
        let a = one(json!([{ "type": "text", "text": "ab", "style": { "size": 10, "color": "#ffffff" }, "x": 50, "y": 50, "scale_x": 2 }, { "type": "image", "media_id": "m", "x": 20, "y": 80, "width": 30 }, { "type": "image", "media_id": "m", "x": 80, "y": 80, "rotation": 90 }]));
        let img = draw(&a, 200, 200);
        // 文字: 横 40・縦 10 の四角。画像: 30x15 と、立てた 10x20
        let red = img.data.chunks(4).filter(|c| c[0] > 128).count() as f64;
        let blue = |x: std::ops::Range<u32>| (0..200).flat_map(|y| x.clone().map(move |x| (x, y))).filter(|(x, y)| img.px(*x, *y)[2] > 128 && img.px(*x, *y)[3] > 128).count() as f64;
        near(red, 4.0 * 400.0, 2.0);
        near(blue(0..100), 4.0 * 450.0, 40.0);
        near(blue(100..200), 4.0 * 200.0, 20.0);
        assert_eq!((img.px(100, 100)[0], img.px(40, 160)[2], img.px(160, 160)[2], img.px(160, 178)[2]), (255, 255, 255, 255));
    }

    /// 大きく描いて縮めたものと、はじめから小さく描いたものは、ほとんど同じ（どの大きさでも同じ絵）
    #[test]
    fn same_picture_at_any_size() {
        let a: Animation = serde_json::from_str(LEMON).unwrap();
        for t in [0.0, 13.5] {
            let draw = |k: u32| draw_at(&a, t, [k as f64 / 4.0, 0.0, 0.0, k as f64 / 4.0, 0.0, 0.0], 480 * k, 270 * k);
            let (small, big) = (draw(1), draw(4));
            let (mut sum, mut far) = (0.0, 0);
            for y in 0..270 {
                for x in 0..480 {
                    for c in 0..3 {
                        let m: u32 = (0..16).map(|i| big.px(x * 4 + i % 4, y * 4 + i / 4)[c] as u32).sum();
                        let d = (m as f64 / 16.0 - small.px(x, y)[c] as f64).abs();
                        far += (d > 40.0) as u32;
                        sum += d;
                    }
                }
            }
            // 縁の重なる画素では、小さく描くと下の色が少し混ざる。それ以外は同じ
            let mean = sum / (480.0 * 270.0 * 3.0);
            assert!(mean < 0.2 && far < 60, "{t}: 平均 {mean}、大きく違う所 {far}");
        }
    }

    /// ブラウザーで描いたものと比べる（手で動かす。`ANIM_DIR` に、`b<フレーム>_<幅>.png` を置く）
    #[test]
    #[ignore]
    fn compare_with_the_browser() {
        use resvg::tiny_skia::Pixmap;
        let dir = std::path::PathBuf::from(std::env::var("ANIM_DIR").unwrap());
        let mut a: Animation = serde_json::from_str(LEMON).unwrap();
        // 文字の描き方は別のもの（フォントの字の形）なので、外して比べる
        a.symbols[0].layers.retain(|l| l.id != "title");
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            let Some((t, w)) = name.strip_prefix('b').and_then(|n| n.strip_suffix(".png")).and_then(|n| n.split_once('_')) else { continue };
            let (t, w): (f64, u32) = (t.parse().unwrap(), w.parse().unwrap());
            let h = w * 9 / 16;
            let k = w as f64 / 1920.0;
            let t0 = std::time::Instant::now();
            let img = draw_at(&a, t, [k, 0.0, 0.0, k, 0.0, 0.0], w, h);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let mut pm = Pixmap::new(w, h).unwrap();
            pm.data_mut().copy_from_slice(&img.data);
            pm.save_png(dir.join(format!("r{t}_{w}.png"))).unwrap();
            let b = Pixmap::load_png(f.path()).unwrap();
            let (mut sum, mut over, mut worst, mut at) = (0.0, 0, 0i32, (0, 0));
            // 題の文字のある所は見ない
            for y in (h * 24 / 100)..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let d = (0..3).map(|c| (img.data[i + c] as i32 - b.data()[i + c] as i32).abs()).max().unwrap();
                    sum += d as f64;
                    over += (d > 24) as u32;
                    if d > worst {
                        (worst, at) = (d, (x, y));
                    }
                }
            }
            println!("フレーム {t} 幅 {w}: 平均の差 {:.3}、24 を超える画素 {over}、最大 {worst} {at:?}、{ms:.1} ms", sum / (w as f64 * h as f64 * 0.76));
        }
    }
}

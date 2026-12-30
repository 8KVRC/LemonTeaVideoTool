//! 塗りつぶし: 見えている絵の、線で囲まれた所を、ベクターの形にする。
//!
//! 1. 絵を画像に描き、押した所と同じ色のつながりを探す。線のすき間は、通り道を細く見なして（線から `gap` より近い所は通らない）閉じる
//! 2. 塗る所を、線のきわと、角のくぼみまで戻し、線の下に少しもぐらせる（線との間に白いすき間を出さない）
//! 3. 境目をたどって、なめらかな曲線にする
//!
//! はじめに全体を粗めの画像で探し、塗る所が小さければ、そこだけを細かい画像でやり直す（拡大して描いた小さな絵も、きわまで塗れる）

use super::stroke::span;
use lemonteavideo_core::animation::{Mat, PathData, Seg};
use lemonteavideo_render::text::RgbaImage;

/// 塗れなかった理由
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Miss {
    /// 線が閉じていないので、外まで広がる
    Open,
    /// 押した所が、絵の広さの外
    Outside,
}

/// 塗る所
#[derive(Clone, Debug)]
pub struct Area {
    pub d: PathData,
    /// 絵の広さの端まで届いた（背景を塗った、または線が閉じていない）
    pub edge: bool,
    /// 塗る所の中にある、線でない点（同じ色の塗りを置き替えてよいかを見る）
    pub inside: Vec<[f64; 2]>,
}

/// 探す画像の長い辺（画素）
const LONG: f64 = 2200.0;
/// 塗る所がこれより小さければ、そこだけを細かくやり直す（画素）
const SMALL: f64 = 420.0;
/// 細かくやり直すときの、座標の 1 の画素の数の上限（短い辺が 1080 の紙で。大きな紙では、その分だけ粗く）
const FINE: f64 = 24.0;
/// 線の下にもぐらせる深さ（座標。画素にして 3 より浅くはしない）。細い線では、線の真ん中まで（向こう側にはみ出さないように）。
/// 浅いと、縮めて見たときに、線と塗りの境目に細いすじが透けて見える
const UNDER: f64 = 2.5;
/// 線の細さに関係なく、もぐらせる深さ（画素）
const LEAST: f32 = 1.2;
/// 境目の形を整えるときの、ずれの上限（画素）
const SMOOTH: f64 = 0.45;

/// 点 `at` を囲む所を探す。`area` は絵の広さ [左, 上, 右, 下]（座標）、`paper` は、その端で切れてよい紙（ステージ）か、
/// `gap` は閉じるすき間の広さの半分（座標）、`unit` は紙の大きさの倍率（短い辺が 1080 の紙で 1）、`under` は線の下にもぐらせるか（線の上に置く
/// 塗りでは、線を隠さないように、きわまで）、`draw(行列, 幅, 高さ)` は見えている絵を描くもの
pub fn find(area: [f64; 4], paper: bool, at: [f64; 2], gap: f64, unit: f64, under: bool, draw: &mut dyn FnMut(&Mat, u32, u32) -> Result<RgbaImage, String>) -> Result<Result<Area, Miss>, String> {
    let (w, h) = (area[2] - area[0], area[3] - area[1]);
    if !(w > 0.0 && h > 0.0) || at[0] < area[0] || at[1] < area[1] || at[0] >= area[2] || at[1] >= area[3] {
        return Ok(Err(Miss::Outside));
    }
    let k = LONG / w.max(h);
    // 粗い画像では、画素より細いすき間も閉じる（細かくやり直すときに、本当に開いていれば分かる）
    let mut look = |area: [f64; 4], k: f64, least: f64| -> Result<Option<Found>, String> {
        let (pw, ph) = ((((area[2] - area[0]) * k).ceil() as u32).max(1), (((area[3] - area[1]) * k).ceil() as u32).max(1));
        let img = draw(&[k, 0.0, 0.0, k, -area[0] * k, -area[1] * k], pw, ph)?;
        let seed = [((at[0] - area[0]) * k) as usize, ((at[1] - area[1]) * k) as usize];
        Ok(flood(&img, [seed[0].min(pw as usize - 1), seed[1].min(ph as usize - 1)], (gap * k).max(least) as f32, if under { (UNDER * unit * k).max(3.2) as f32 } else { 0.0 }).map(|m| Found { m, k, at: [area[0], area[1]] }))
    };
    let Some(f) = look(area, k, 0.9)? else { return Ok(Err(Miss::Outside)) };
    if f.m.edge {
        return Ok(if paper { Ok(f.area(true)) } else { Err(Miss::Open) });
    }
    let b = f.m.bounds();
    let long = (b[2] - b[0]).max(b[3] - b[1]) as f64;
    if long < SMALL {
        // 小さい所: まわりに余白を付けて、細かくやり直す。細かくすると見えてくるすき間から漏れたら、粗い方を使う
        let pad = gap + 12.0 / k + long / k * 0.1;
        let a = [f.at[0] + b[0] as f64 / k - pad, f.at[1] + b[1] as f64 / k - pad, f.at[0] + b[2] as f64 / k + pad, f.at[1] + b[3] as f64 / k + pad];
        let fine = (LONG / (a[2] - a[0]).max(a[3] - a[1])).min((FINE / unit).max(k));
        if fine > k * 1.2 {
            if let Some(g) = look(a, fine, 0.0)?.filter(|g| !g.m.edge) {
                return Ok(Ok(g.area(false)));
            }
        }
    }
    Ok(Ok(f.area(false)))
}

struct Found {
    m: Mask,
    k: f64,
    at: [f64; 2],
}

impl Found {
    fn area(&self, edge: bool) -> Area {
        Area { d: trace(&self.m, self.k, self.at), edge, inside: self.m.samples().into_iter().map(|p| [self.at[0] + p[0] / self.k, self.at[1] + p[1] / self.k]).collect() }
    }
}

/// 塗る所（画素ごと）
struct Mask {
    w: usize,
    h: usize,
    on: Vec<bool>,
    /// はじめに見つけた、線でない所だけ
    core: Vec<bool>,
    edge: bool,
}

impl Mask {
    fn bounds(&self) -> [usize; 4] {
        let mut b = [usize::MAX, usize::MAX, 0, 0];
        for (y, row) in self.on.chunks_exact(self.w).enumerate() {
            if let (Some(a), Some(z)) = (row.iter().position(|v| *v), row.iter().rposition(|v| *v)) {
                b = [b[0].min(a), b[1].min(y), b[2].max(z + 1), b[3].max(y + 1)];
            }
        }
        b
    }

    /// 塗る所の中の、まばらな点（画素の真ん中）
    fn samples(&self) -> Vec<[f64; 2]> {
        let n = self.core.iter().filter(|v| **v).count();
        let step = (n / 60).max(1);
        self.core.iter().enumerate().filter(|(_, v)| **v).step_by(step).map(|(i, _)| [(i % self.w) as f64 + 0.5, (i / self.w) as f64 + 0.5]).collect()
    }
}

/// `seed` と同じ色のつながりを探し、線のきわまで広げる
fn flood(img: &RgbaImage, seed: [usize; 2], gap: f32, under: f32) -> Option<Mask> {
    let (w, h) = (img.w as usize, img.h as usize);
    let px: Vec<[i32; 4]> = img.data.chunks_exact(4).map(|p| [p[0] as i32, p[1] as i32, p[2] as i32, p[3] as i32]).collect();
    let s = seed[1] * w + seed[0];
    let from = *px.get(s)?;
    let clear = from[3] < 100;
    let open: Vec<bool> = px.iter().map(|p| (p[3] - from[3]).abs() < 100 && (clear || (0..3).map(|k| (p[k] - from[k]).abs()).sum::<i32>() < 60)).collect();
    // 線（違う色の所）からの距離
    let far = distance(w, h, |i| !open[i]);
    // 線のすぐそばを押したときは、その所を通れる細さまで `gap` をゆるめる
    let gap = gap.max(0.0).min(far[s] - 0.6);
    let core = spread(w, h, s, |i| open[i] && far[i] > gap);
    let mut on = core.clone();
    let edge = (0..w).any(|x| core[x] || core[(h - 1) * w + x]) || (0..h).any(|y| core[y * w] || core[y * w + w - 1]);
    if gap > 0.0 {
        // 通らないと見なした、線のきわの分を戻す
        let d = distance(w, h, |i| core[i]);
        for i in 0..on.len() {
            on[i] |= open[i] && d[i] <= gap + 0.7;
        }
        // 角のくぼみ: まだ残った、小さくて外につながっていない所
        let near = gap * 3.0 + 3.0;
        let mut seen = vec![false; on.len()];
        for i in 0..on.len() {
            if on[i] || seen[i] || !open[i] || d[i] > near {
                continue;
            }
            let (mut todo, mut part, mut out) = (vec![i], Vec::new(), false);
            seen[i] = true;
            while let Some(j) = todo.pop() {
                part.push(j);
                around(w, h, j, |n| {
                    if open[n] && !on[n] && !seen[n] {
                        if d[n] > near {
                            out = true;
                        } else {
                            seen[n] = true;
                            todo.push(n);
                        }
                    }
                });
            }
            if !out {
                part.into_iter().for_each(|j| on[j] = true);
            }
        }
    }
    // 線の下へ
    let (d, over) = (distance(w, h, |i| on[i]), distance(w, h, |i| open[i] && !on[i]));
    for i in 0..on.len() {
        on[i] |= !open[i] && d[i] <= over[i].min(under).max(LEAST);
    }
    Some(Mask { w, h, on, core, edge })
}

/// 上下左右の画素
fn around(w: usize, h: usize, i: usize, mut f: impl FnMut(usize)) {
    let (x, y) = (i % w, i / w);
    if x > 0 {
        f(i - 1);
    }
    if x + 1 < w {
        f(i + 1);
    }
    if y > 0 {
        f(i - w);
    }
    if y + 1 < h {
        f(i + w);
    }
}

/// `s` からつながった `pass` の画素（横の並びごとに進む）
fn spread(w: usize, h: usize, s: usize, pass: impl Fn(usize) -> bool) -> Vec<bool> {
    let mut on = vec![false; w * h];
    let mut todo = vec![s];
    while let Some(i) = todo.pop() {
        if on[i] || !pass(i) {
            continue;
        }
        let row = i / w * w;
        let (mut a, mut b) = (i, i);
        while a > row && !on[a - 1] && pass(a - 1) {
            a -= 1;
        }
        while b + 1 < row + w && !on[b + 1] && pass(b + 1) {
            b += 1;
        }
        on[a..=b].fill(true);
        for next in [(row > 0).then(|| a - w..=b - w), (row + w < w * h).then(|| a + w..=b + w)].into_iter().flatten() {
            let mut was = false;
            for j in next {
                let now = !on[j] && pass(j);
                if now && !was {
                    todo.push(j);
                }
                was = now;
            }
        }
    }
    on
}

/// それぞれの画素から、一番近い `zero` の画素までの距離（画素。上下左右 1、斜め √2 でたどった長さ）
fn distance(w: usize, h: usize, zero: impl Fn(usize) -> bool) -> Vec<f32> {
    const S: f32 = std::f32::consts::SQRT_2;
    let mut d: Vec<f32> = (0..w * h).map(|i| if zero(i) { 0.0 } else { 1e9 }).collect();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let mut v = d[i];
            if x > 0 {
                v = v.min(d[i - 1] + 1.0);
            }
            if y > 0 {
                v = v.min(d[i - w] + 1.0);
                if x > 0 {
                    v = v.min(d[i - w - 1] + S);
                }
                if x + 1 < w {
                    v = v.min(d[i - w + 1] + S);
                }
            }
            d[i] = v;
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = y * w + x;
            let mut v = d[i];
            if x + 1 < w {
                v = v.min(d[i + 1] + 1.0);
            }
            if y + 1 < h {
                v = v.min(d[i + w] + 1.0);
                if x > 0 {
                    v = v.min(d[i + w - 1] + S);
                }
                if x + 1 < w {
                    v = v.min(d[i + w + 1] + S);
                }
            }
            d[i] = v;
        }
    }
    d
}

/// 画素の境目をたどって、なめらかな輪にする。画像の端に届いた所は、少し外まで広げる（紙の端に、塗り残しの線が出ないように）
fn trace(m: &Mask, k: f64, origin: [f64; 2]) -> PathData {
    let (w, h) = (m.w as i64, m.h as i64);
    let on = |x: i64, y: i64| x >= 0 && y >= 0 && x < w && y < h && m.on[(y * w + x) as usize];
    // 境目の辺（塗る所を右に見て進む）: 始点 → 終点。始点の順に並べて、輪をたどる
    let v = w + 1;
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            if !on(x, y) {
                continue;
            }
            let c = |x: i64, y: i64| (y * v + x) as u32;
            if !on(x, y - 1) {
                edges.push((c(x, y), c(x + 1, y)));
            }
            if !on(x + 1, y) {
                edges.push((c(x + 1, y), c(x + 1, y + 1)));
            }
            if !on(x, y + 1) {
                edges.push((c(x + 1, y + 1), c(x, y + 1)));
            }
            if !on(x - 1, y) {
                edges.push((c(x, y + 1), c(x, y)));
            }
        }
    }
    edges.sort_unstable();
    let mut used = vec![false; edges.len()];
    let mut out = PathData::default();
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let mut ring: Vec<[f64; 2]> = Vec::new();
        let mut e = start;
        loop {
            used[e] = true;
            let (a, b) = edges[e];
            let p = |c: u32| [(c as i64 % v) as f64, (c as i64 / v) as f64];
            let (a, b) = (p(a), p(b));
            ring.push([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]);
            let to = edges[e].1;
            let i = edges.partition_point(|x| x.0 < to);
            // 角で 2 つに分かれる所（斜めに接した画素）は、まだ使っていない方へ
            match (i..edges.len()).take_while(|j| edges[*j].0 == to).find(|j| !used[*j]) {
                Some(j) => e = j,
                None => break,
            }
        }
        // ごみのような小さな輪は捨てる（小さな穴は、線の下に隠れている）
        if ring.len() < 24 {
            continue;
        }
        smooth(&ring, w as f64, h as f64, k, origin, &mut out);
    }
    out
}

/// 輪を、なめらかな曲線にして足す
fn smooth(ring: &[[f64; 2]], w: f64, h: f64, k: f64, origin: [f64; 2], out: &mut PathData) {
    // 一番離れた 2 点で分けて、形の変わらない点を省く
    let far = |a: [f64; 2]| ring.iter().enumerate().max_by(|x, y| dist(*x.1, a).total_cmp(&dist(*y.1, a))).map_or(0, |x| x.0);
    let (i, j) = { let i = far(ring[0]); let j = far(ring[i]); (i.min(j), i.max(j)) };
    let line = |a: usize, b: usize| -> Vec<super::stroke::Pt> { (a..=b).map(|n| { let p = ring[n % ring.len()]; [p[0], p[1], 1.0] }).collect() };
    let mut p = super::stroke::thin(&line(i, j), SMOOTH, 0.0);
    p.pop();
    p.extend(super::stroke::thin(&line(j, i + ring.len()), SMOOTH, 0.0));
    p.pop();
    // 画像の端の点は、外へ押し出す
    let push = |v: f64, end: f64| if v < 0.8 { -12.0 } else if v > end - 0.8 { end + 12.0 } else { v };
    let mut q: Vec<[f64; 2]> = p.iter().map(|p| [push(p[0], w), push(p[1], h)]).collect();
    // 角の両わきの、近すぎる 2 つの点は 1 つに（分かれていると、角が角に見えず、長い辺までふくらむ）
    let near = |a: [f64; 2], b: [f64; 2]| dist(a, b) < 2.2;
    let mut i = 0;
    while q.len() > 3 && i < q.len() {
        let j = (i + 1) % q.len();
        if near(q[i], q[j]) {
            q[i] = [(q[i][0] + q[j][0]) / 2.0, (q[i][1] + q[j][1]) / 2.0];
            q.remove(j);
        }
        i += 1;
    }
    let n = q.len();
    if n < 3 {
        return;
    }
    // きつく曲がる点は角（曲線をそこで切る）
    let sharp: Vec<bool> = (0..n)
        .map(|i| {
            let (a, b, c) = (q[(i + n - 1) % n], q[i], q[(i + 1) % n]);
            let (u, v) = ([b[0] - a[0], b[1] - a[1]], [c[0] - b[0], c[1] - b[1]]);
            (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]).abs() > 1.1
        })
        .collect();
    let to = |p: [f64; 2]| [(origin[0] + p[0] / k) as f32, (origin[1] + p[1] / k) as f32];
    out.push(Seg::Move(to(q[0])));
    for i in 0..n {
        let (b, c) = (q[i], q[(i + 1) % n]);
        let a = if sharp[i] { b } else { q[(i + n - 1) % n] };
        let d = if sharp[(i + 1) % n] { c } else { q[(i + 2) % n] };
        let [_, c1, c2, _] = span(a, b, c, d);
        // まっすぐな所は、直線のまま
        let flat = |p: [f64; 2]| ((c[0] - b[0]) * (p[1] - b[1]) - (c[1] - b[1]) * (p[0] - b[0])).abs() < 0.02 * dist(b, c).max(1e-9);
        out.push(if flat(c1) && flat(c2) { Seg::Line(to(c)) } else { Seg::Cubic(to(c1), to(c2), to(c)) });
    }
    out.push(Seg::Close);
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::Project;
    use lemonteavideo_core::animation::{Animation, FillRule, Item, Paint, Points, Rgba, Scene, Shape, Symbol, AnimLayer, Cel};
    use lemonteavideo_render::vector::Painter;

    fn line(p: &[[f64; 3]], size: f64) -> Item {
        Item::new(Shape::Stroke { points: Points::new(p.iter().copied()), size, color: Rgba([0, 0, 0, 255]) })
    }

    /// 半径 `r` の円。`gap` は、右の所を開けておく角度
    fn ring(x: f64, y: f64, r: f64, gap: f64, size: f64) -> Item {
        let n = 48;
        line(&(0..=n).map(|i| { let a = gap / 2.0 + (std::f64::consts::TAU - gap) * i as f64 / n as f64; [x + r * a.cos(), y + r * a.sin(), 1.0] }).collect::<Vec<_>>(), size)
    }

    fn animation(items: Vec<Item>) -> Animation {
        let l = AnimLayer { cels: vec![Cel::new(0, items)], ..AnimLayer::new("l", "") };
        Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 1920, height: 1080, frame_rate: Animation::default_rate(), timeline_id: None, root: "s".into(), symbols: vec![Symbol::new("s", "", 1, vec![l])], extra: Default::default() }
    }

    fn painter() -> Painter {
        Painter::new(Box::new(|_| None))
    }

    fn fill(items: &[Item], at: [f64; 2], gap: f64) -> Result<Area, Miss> {
        let a = animation(items.to_vec());
        let (p, mut t) = (Project::new("", Default::default()), painter());
        let s = Scene { width: 1920, height: 1080, nodes: a.nodes("s", 0.0), key: 0 };
        find([0.0, 0.0, 1920.0, 1080.0], true, at, gap, 1.0, true, &mut |m, w, h| t.draw(&p, &s, m, w, h, false, None).map_err(|e| e.to_string())).unwrap()
    }

    /// 塗りだけ・線だけを、座標の 1 を `k` 画素にして描いた不透明度
    fn alpha(items: Vec<Item>, at: [f64; 2], size: f64, k: f64) -> Vec<u8> {
        let a = animation(items);
        let n = (size * k) as u32;
        let s = Scene { width: 1920, height: 1080, nodes: a.nodes("s", 0.0), key: 0 };
        painter().draw(&Project::new("", Default::default()), &s, &[k, 0.0, 0.0, k, -at[0] * k, -at[1] * k], n, n, false, None).unwrap().data.chunks_exact(4).map(|p| p[3]).collect()
    }

    fn paint(a: &Area) -> Item {
        Item::new(Shape::Path { d: a.d.clone(), fill: Some(Paint::Color(Rgba([255, 0, 0, 255]))), line: None, rule: FillRule::EvenOdd })
    }

    #[test]
    fn fills_right_up_to_the_line_without_showing_outside() {
        for (r, size) in [(300.0, 12.0), (300.0, 3.0), (40.0, 4.0), (8.0, 1.0)] {
            let o = ring(960.0, 540.0, r, 0.0, size);
            let a = fill(std::slice::from_ref(&o), [960.0, 540.0], 2.0).unwrap();
            assert!(!a.edge);
            let k = 700.0 / (r * 2.4);
            let (at, wide) = ([960.0 - r * 1.2, 540.0 - r * 1.2], r * 2.4);
            let both = alpha(vec![paint(&a), o.clone()], at, wide, k);
            let own = alpha(vec![paint(&a)], at, wide, k);
            let n = (wide * k) as usize;
            for (i, (b, f)) in both.iter().zip(&own).enumerate() {
                let (x, y) = ((i % n) as f64 / k - r * 1.2, (i / n) as f64 / k - r * 1.2);
                let d = x.hypot(y);
                if d < r {
                    assert!(*b > 240, "半径 {r} 太さ {size}: ({x:.2}, {y:.2}) に塗り残し ({b})");
                }
                // (細い線でも、はみ出すのは 0.5 まで。画素の真ん中から角までの分も見る)
                if d > r + size / 2.0 + 0.5 + 0.7 / k {
                    assert!(*f < 8, "半径 {r} 太さ {size}: ({x:.2}, {y:.2}) が線の外にはみ出した ({f})");
                }
            }
        }
    }

    #[test]
    fn gaps_are_closed_and_wide_openings_are_reported() {
        // 右に、およそ 10 の開いた所がある円
        let o = [ring(960.0, 540.0, 200.0, 0.08, 4.0)];
        let a = fill(&o, [960.0, 540.0], 8.0).unwrap();
        assert!(!a.edge, "すき間を閉じて塗る");
        // 外へ、ほとんどはみ出さない
        let own = alpha(vec![paint(&a)], [700.0, 280.0], 520.0, 1.0);
        let far = own.iter().enumerate().filter(|(i, v)| **v > 128 && ((i % 520) as f64 - 260.0).hypot((i / 520) as f64 - 260.0) > 206.0).count();
        assert!(far < 60, "{far}");
        assert!(fill(&o, [960.0, 540.0], 0.0).unwrap().edge, "閉じないと、紙の端まで広がる");
        // ステージでない所（シンボルの中）では、外へ広がるものは塗らない
        let an = animation(o.to_vec());
        let (p, mut t) = (Project::new("", Default::default()), painter());
        let s = Scene { width: 1920, height: 1080, nodes: an.nodes("s", 0.0), key: 0 };
        let mut d = |m: &Mat, w: u32, h: u32| t.draw(&p, &s, m, w, h, false, None).map_err(|e| e.to_string());
        assert_eq!(find([600.0, 200.0, 1300.0, 900.0], false, [960.0, 540.0], 0.0, 1.0, true, &mut d).unwrap().unwrap_err(), Miss::Open);
        assert_eq!(find([600.0, 200.0, 1300.0, 900.0], false, [10.0, 540.0], 0.0, 1.0, true, &mut d).unwrap().unwrap_err(), Miss::Outside);
    }

    #[test]
    fn corners_and_the_paper_edge_are_filled() {
        // 尖った三角: すき間を閉じる幅を大きくしても、角まで塗る
        let tri = line(&[[600.0, 800.0, 1.0], [600.5, 799.5, 1.0], [960.0, 200.0, 1.0], [960.5, 200.5, 1.0], [1320.0, 800.0, 1.0], [1319.5, 800.5, 1.0], [600.0, 800.0, 1.0]], 6.0);
        let a = fill(std::slice::from_ref(&tri), [960.0, 600.0], 6.0).unwrap();
        let both = alpha(vec![paint(&a), tri], [560.0, 160.0], 800.0, 1.0);
        for (x, y) in [(960, 216), (620, 794), (1300, 794), (960, 500), (700, 640), (1220, 640)] {
            assert!(both[(y - 160) * 800 + (x - 560)] > 250, "({x}, {y}) に塗り残し");
        }
        // 横いっぱいの線の下: 紙の端まで、端より外まで塗る
        let ground = line(&[[-20.0, 700.0, 1.0], [500.0, 650.0, 1.0], [1400.0, 720.0, 1.0], [1940.0, 690.0, 1.0]], 8.0);
        let a = fill(std::slice::from_ref(&ground), [960.0, 900.0], 2.0).unwrap();
        assert!(a.edge);
        let own = alpha(vec![paint(&a)], [-20.0, 0.0], 1960.0, 0.5);
        let get = |x: f64, y: f64| own[(y * 0.5) as usize * 980 + ((x + 20.0) * 0.5) as usize];
        for (x, y) in [(1.0, 1070.0), (1918.0, 1075.0), (2.0, 720.0), (1917.0, 720.0), (960.0, 1079.0)] {
            assert!(get(x, y) > 250, "({x}, {y}) に塗り残し: {}", get(x, y));
        }
        assert!(get(960.0, 600.0) < 5);
    }

    /// 小さく描いた所（細かい画像でやり直す）を縮めて見ても、線と塗りの間が透けない
    #[test]
    fn no_seam_shows_when_zoomed_out() {
        let o = ring(840.0, 570.0, 30.0, 0.0, 14.0);
        let a = fill(std::slice::from_ref(&o), [840.0, 570.0], 5.0).unwrap();
        for k in [0.4, 0.76, 1.0, 1.7] {
            let both = alpha(vec![paint(&a), o.clone()], [800.0, 530.0], 80.0, k);
            let n = (80.0 * k) as u32 as usize;
            for (i, v) in both.iter().enumerate() {
                let (x, y) = (((i % n) as f64 + 0.5) / k - 40.0, ((i / n) as f64 + 0.5) / k - 40.0);
                assert!(x.hypot(y) > 33.0 || *v >= 250, "倍率 {k}: ({x:.1}, {y:.1}) が透ける ({v})");
            }
        }
    }

    /// 紙の端まで塗った形は、端から外までまっすぐ
    #[test]
    fn filled_paper_has_square_corners() {
        let a = fill(&[ring(960.0, 540.0, 100.0, 0.0, 10.0)], [100.0, 100.0], 2.0).unwrap();
        assert!(a.edge);
        let own = alpha(vec![paint(&a)], [-40.0, -40.0], 2000.0, 0.5);
        let get = |x: f64, y: f64| own[((y + 40.0) * 0.5) as usize * 1000 + ((x + 40.0) * 0.5) as usize];
        for (x, y) in [(-2.0, -2.0), (1922.0, -2.0), (1922.0, 1082.0), (-2.0, 1082.0), (960.0, -4.0), (-4.0, 540.0)] {
            assert!(get(x, y) > 250, "({x}, {y}) が塗れていない");
        }
        for (x, y) in [(-20.0, 540.0), (960.0, -20.0), (1940.0, 540.0), (960.0, 1100.0), (480.0, -20.0)] {
            assert!(get(x, y) == 0, "({x}, {y}) までふくらんでいる");
        }
    }

    #[test]
    fn holes_stay_open() {
        // 大きな円の中の、小さな円は塗らない
        let o = [ring(960.0, 540.0, 300.0, 0.0, 8.0), ring(960.0, 540.0, 80.0, 0.0, 8.0)];
        let a = fill(&o, [960.0, 340.0], 2.0).unwrap();
        let own = alpha(vec![paint(&a)], [660.0, 240.0], 600.0, 1.0);
        assert!(own[300 * 600 + 300] == 0 && own[100 * 600 + 300] == 255);
        assert!(a.inside.len() > 20 && a.inside.iter().all(|p| { let d = (p[0] - 960.0).hypot(p[1] - 540.0); d > 84.0 && d < 296.0 }));
    }
}

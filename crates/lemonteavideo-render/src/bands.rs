//! GPU の合成を帯に分けるときの範囲の計算（32K など、1 枚の画像が GPU の上限 16384 を超えるとき。資料 HIGH_RES_16K_32K.md の 6.10）。
//!
//! 出力の一部（帯）を描くのに、段（一番上のタイムライン・グループの中）の絵のどこからどこまでを作っておけばよいかを、
//! 後ろの処理から逆にたどって求める。GPU の画像はその範囲（窓）の大きさだけ作り、位置の計算はすべて段の全体の座標で行うので、
//! 分けないで合成したときと同じ絵になる（`gpu.rs`）。
//!
//! 範囲は少し大きめに見積もる（足りないと絵が変わる。大きい分には遅くなるだけ）。

use crate::compose::Placement;
use crate::timeline::{Layer, LayerContent, TrackFrame};
use lemonteavideo_core::effects::{Pass, op, warp};

/// 画素の範囲（全体の座標）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) struct Win {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Win {
    pub(crate) fn full(w: u32, h: u32) -> Win {
        Win { x: 0, y: 0, w, h }
    }

    /// 縦横それぞれ `side` までに切り分ける（`side` は偶数）。行の順
    pub(crate) fn split(&self, side: u32) -> Vec<Win> {
        let side = side.max(2);
        let mut v = Vec::new();
        for y in (0..self.h).step_by(side as usize) {
            for x in (0..self.w).step_by(side as usize) {
                v.push(Win { x: self.x + x, y: self.y + y, w: side.min(self.w - x), h: side.min(self.h - y) });
            }
        }
        v
    }

    /// 長い辺を半分に（偶数の境目で）
    pub(crate) fn halve(&self) -> [Win; 2] {
        if self.w >= self.h {
            let k = (self.w / 2).next_multiple_of(2);
            [Win { w: k, ..*self }, Win { x: self.x + k, w: self.w - k, ..*self }]
        } else {
            let k = (self.h / 2).next_multiple_of(2);
            [Win { h: k, ..*self }, Win { y: self.y + k, h: self.h - k, ..*self }]
        }
    }

    /// GPU の画像 1 枚（1 辺 `max` まで）として扱ってよい大きさか。辺が収まっても広すぎると、途中の画像の何枚分もの GPU のメモリが
    /// 要るので、面積も 1 辺 `max` の 5/8（16384 なら 10240）の正方形までにする
    pub(crate) fn check(&self, max: u32) -> Result<(), TooWide> {
        let side = max as u64 * 5 / 8;
        if self.w > max || self.h > max || self.w as u64 * self.h as u64 > side * side { Err(TooWide(self.w, self.h)) } else { Ok(()) }
    }

    fn area(&self) -> Area {
        Area { x0: self.x as f64, y0: self.y as f64, x1: (self.x + self.w) as f64, y1: (self.y + self.h) as f64 }
    }
}

/// 帯に分けても、要る範囲が GPU の画像 1 枚に収まらない（もっと小さい帯に分けるか、CPU で合成する）
#[derive(Debug)]
pub struct TooWide(pub u32, pub u32);

impl std::fmt::Display for TooWide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", tf!("画面の広い範囲 ({}x{}) を一度に読む処理があり、GPU で分けて合成できません", self.0, self.1))
    }
}

impl std::error::Error for TooWide {}

/// 範囲（画素の境目の座標。実数）
#[derive(Clone, Copy, Debug)]
struct Area {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Area {
    fn union(self, o: Area) -> Area {
        Area { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    fn grow(self, dx: f64, dy: f64) -> Area {
        Area { x0: self.x0 - dx, y0: self.y0 - dy, x1: self.x1 + dx, y1: self.y1 + dy }
    }

    fn clip(self, w: f64, h: f64) -> Area {
        Area { x0: self.x0.clamp(0.0, w), y0: self.y0.clamp(0.0, h), x1: self.x1.clamp(0.0, w), y1: self.y1.clamp(0.0, h) }
    }

    fn corners(&self) -> [(f64, f64); 4] {
        [(self.x0, self.y0), (self.x1, self.y0), (self.x0, self.y1), (self.x1, self.y1)]
    }

    fn of(pts: impl IntoIterator<Item = (f64, f64)>) -> Area {
        let e = Area { x0: f64::INFINITY, y0: f64::INFINITY, x1: f64::NEG_INFINITY, y1: f64::NEG_INFINITY };
        pts.into_iter().fold(e, |a, (x, y)| a.union(Area { x0: x, y0: y, x1: x, y1: y }))
    }

    /// 偶数の境目まで広げた画素の範囲（全体 `w` x `h` の中。空なら None）
    fn win(self, w: u32, h: u32) -> Option<Win> {
        if !(self.x0.is_finite() && self.y0.is_finite() && self.x1.is_finite() && self.y1.is_finite()) {
            return None;
        }
        let a = self.clip(w as f64, h as f64);
        if a.x1 <= a.x0 || a.y1 <= a.y0 {
            return None;
        }
        let (x0, y0) = (a.x0.floor() as u32 & !1, a.y0.floor() as u32 & !1);
        let up = |v: f64, n: u32| (v.ceil() as u32).next_multiple_of(2).min(n);
        Some(Win { x: x0, y: y0, w: up(a.x1, w) - x0, h: up(a.y1, h) - y0 })
    }
}

/// 出力の範囲 `dst`（画面 `w` x `h` の中）に、`iw` x `ih` の画像を `p` で置いて描くとき、画像のどこを読むか。描く所がなければ None
/// `region`: 見える範囲（`Layer::region`）
pub(crate) fn source_of(p: &Placement, iw: u32, ih: u32, dst: Win, w: u32, h: u32, region: Option<[f32; 4]>) -> Option<Win> {
    if p.empty() {
        return None;
    }
    let (fw, fh) = (iw as f64, ih as f64);
    let (x0, y0, x1, y1) = p.bounds(fw, fh);
    let mut d = dst.area();
    if let Some(r) = region {
        let r = r.map(|v| v.clamp(0.0, 1.0) as f64);
        d = Area { x0: d.x0.max((r[0] * w as f64).round()), y0: d.y0.max((r[1] * h as f64).round()), x1: d.x1.min((r[2] * w as f64).round()), y1: d.y1.min((r[3] * h as f64).round()) };
    }
    d = Area { x0: d.x0.max(x0.floor()), y0: d.y0.max(y0.floor()), x1: d.x1.min(x1.ceil()), y1: d.y1.min(y1.ceil()) };
    if d.x0 >= d.x1 || d.y0 >= d.y1 {
        return None;
    }
    let sy = p.scale * p.ay;
    let a = Area::of(d.corners().map(|(x, y)| {
        let (dx, dy) = (x - p.cx, y - p.cy);
        ((dx * p.cos + dy * p.sin) / p.scale + fw / 2.0, (-dx * p.sin + dy * p.cos) / sy + fh / 2.0)
    }));
    let (_, _, fu, fv) = p.taps();
    // 双線形・バイキュービックの隣の画素と、色差の補間の分。画像の外を読む所は端の画素を延ばすので、端の 1 画素は必ず入れる
    let a = a.grow(fu + 6.0, fv + 6.0);
    let a = Area { x0: a.x0.min(fw - 2.0), y0: a.y0.min(fh - 2.0), x1: a.x1.max(2.0), y1: a.y1.max(2.0) };
    a.win(iw, ih)
}

/// 段（`w` x `h`）の範囲 `dst` を合成するのに、段の作業の画像に作っておく範囲（`dst` を含む）
pub(crate) fn level_need(frames: &[TrackFrame], dst: Win, w: u32, h: u32, unit: f64, target: crate::hdr::Target) -> Win {
    let d = dst.area();
    let mut r = d;
    for f in frames {
        for l in f.layers.iter().chain(f.matte.iter().flat_map(|(m, _)| m.iter())) {
            r = r.union(layer_need(l, d, w, h, unit, target));
        }
    }
    r.win(w, h).unwrap_or(dst)
}

/// 段（`w` x `h`）の範囲 `dst` を GPU で合成できるか: 作業の画像（中のグループも）が 1 辺 `max` の画像に収まるか
#[allow(clippy::too_many_arguments)]
pub(crate) fn fits(frames: &[TrackFrame], dst: Win, w: u32, h: u32, unit: f64, fit: (f64, f64), target: crate::hdr::Target, max: u32) -> Result<(), TooWide> {
    let win = level_need(frames, dst, w, h, unit, target);
    win.check(max)?;
    for l in frames.iter().flat_map(|f| f.layers.iter().chain(f.matte.iter().flat_map(|(m, _)| m.iter()))) {
        // VR のタイムラインの空間に置く平らな絵は、全体を作ってから貼る
        if let LayerContent::Sphere { inner, map: crate::sphere::Map::Screen { canvas, .. }, view, onto, size } = &l.content {
            if let LayerContent::Nested { frames, .. } = &**inner {
                let (iw, ih) = crate::sphere::texture(view, *onto, *canvas, *size, w, h);
                fits(frames, Win::full(iw, ih), iw, ih, iw as f64 / size.0 as f64, (iw as f64, ih as f64), target, max)?;
            }
            continue;
        }
        // VR の切り出しで写すグループは、どこを読むか決まっていないので全体を作る
        // 片目ずつ描くグループも、もう片方の目の分まで作る
        if let LayerContent::Vr { inner, .. } | LayerContent::Sphere { inner, .. } | LayerContent::Eye { inner, .. } = &l.content {
            if let LayerContent::Nested { frames, width, height } = &**inner {
                fits(frames, Win::full(*width, *height), *width, *height, 1.0, (*width as f64, *height as f64), target, max)?;
            }
        }
        if let LayerContent::Nested { frames, width, height } = &l.content {
            let n = Nested::of(l, fit, unit, w, h, *width, *height);
            if let Some(r) = source_of(&n.place, n.w, n.h, win, w, h, l.region) {
                fits(frames, r, n.w, n.h, n.unit, n.fit, target, max)?;
            }
        }
    }
    Ok(())
}

/// グループ（ネスト）の中を合成する大きさと、置く位置
pub(crate) struct Nested {
    pub w: u32,
    pub h: u32,
    pub unit: f64,
    pub fit: (f64, f64),
    pub place: Placement,
}

impl Nested {
    /// 段（`w` x `h`、収める枠 `fit`）の中のグループ（`width` x `height`）。解像度・縦横比が違う場合は画面に収まる大きさで合成する
    pub(crate) fn of(l: &Layer, fit: (f64, f64), unit: f64, w: u32, h: u32, width: u32, height: u32) -> Nested {
        let k = crate::compose::nested_scale(fit, unit, width, height, l.transform.as_ref());
        let (nw, nh) = ((((width as f64 * k) as u32) & !1).max(2), (((height as f64 * k) as u32) & !1).max(2));
        let fs = crate::compose::fit_scale(fit, nw, nh, (width, height));
        Nested { w: nw, h: nh, unit: k, fit: (width as f64 * k, height as f64 * k), place: crate::compose::placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1) }
    }
}

fn layer_need(l: &Layer, dst: Area, w: u32, h: u32, unit: f64, target: crate::hdr::Target) -> Area {
    let (fw, fh) = (w as f64, h as f64);
    let prog = crate::compose::post_program(l, w, h, unit, target);
    // 飾りのあるトランジションの次の映像: 窓のレンズ（シャボン玉）で、少し離れた所を読む
    let lens = l.reveal.iter().filter(|v| v.incoming).map(|v| crate::festive::scene(v.kind, v.p, &crate::wide::Area::of(v.view, w, h)).lens_reach() as f64).fold(0.0, f64::max);
    let dst = if lens > 0.0 { dst.grow(lens + 2.0, lens + 2.0).clip(fw, fh) } else { dst };
    let mut r = dst;
    // 万華鏡はどこでも読む。水彩は、筆の目の分だけ広く
    for v in l.reveal.iter().filter(|v| crate::stage::mixes(v.kind)) {
        let full = Area { x0: 0.0, y0: 0.0, x1: fw, y1: fh };
        r = if v.kind == lemonteavideo_core::TransitionKind::Kaleidoscope { full } else { r.union(dst.grow(w.min(h) as f64 / 120.0 + 4.0, w.min(h) as f64 / 120.0 + 4.0)) };
    }
    if let Some(o) = l.over {
        r = r.union(over_need(o, dst, w, h));
    } else if prog.is_some() {
        // エフェクトの結果は画像として置く（双線形で隣の画素も読む）。プッシュはその位置をずらす
        let d = l.push * unit;
        r = r.union(Area { x0: dst.x0 - d, x1: dst.x1 - d, ..dst }.grow(2.0, 2.0));
    }
    r = r.clip(fw, fh);
    for ps in prog.iter().flat_map(|p| p.passes.iter().rev()) {
        r = r.union(pass_need(ps, r, fw, fh)).clip(fw, fh);
    }
    r
}

/// 前の映像を形にして重ねるもの: 元の絵のどこを読むか
fn over_need(o: crate::timeline::Over, dst: Area, w: u32, h: u32) -> Area {
    use lemonteavideo_core::TransitionKind::*;
    let full = Area { x0: 0.0, y0: 0.0, x1: w as f64, y1: h as f64 };
    match o.kind {
        GlassShatter => shatter_need(o, dst, w, h),
        // 横にだけ動く（カーテンのひだは、縦にも少し）
        Curtain | Zipper => Area { y0: dst.y0, y1: dst.y1, ..full }.grow(0.0, w.min(h) as f64 / 90.0 + 4.0),
        _ => full,
    }
}

/// ガラスの破片: `dst` に掛かる破片ごとに、元の絵のどこを読むか
fn shatter_need(o: crate::timeline::Over, dst: Area, w: u32, h: u32) -> Area {
    let mut r = dst;
    let f = crate::shatter::frame(o.p, &crate::wide::Area::of(o.view, w, h));
    for s in &f.shards {
        if let Some([x0, y0, x1, y1]) = s.reads([dst.x0, dst.y0, dst.x1, dst.y1], &f) {
            r = r.union(Area { x0, y0, x1, y1 });
        }
    }
    r.grow(3.0, 3.0)
}

/// 映像のエフェクトの 1 段: 結果の範囲 `r` を作るのに読む範囲（`gpu.wgsl` の `fs_fx`・`fs_fxblur` の式から）
fn pass_need(ps: &Pass, r: Area, w: f64, h: f64) -> Area {
    let p = |i: usize| ps.p[i] as f64;
    match ps.op {
        op::SCANLINES => r.grow(1.0, p(1) + 2.0),
        op::BLUR1D => {
            let reach = p(3) * p(4);
            r.grow((p(0) * reach).abs() + 2.0, (p(1) * reach).abs() + 2.0)
        }
        // 中心へ向かう線の上（0〜p2 の割合まで）
        op::RADIAL => {
            let k = p(2);
            Area::of(r.corners().into_iter().flat_map(|(x, y)| [(x, y), (x + (p(0) - x) * k, y + (p(1) - y) * k)])).grow(2.0, 2.0)
        }
        op::EDGES | op::OUTLINE_SEED => r.grow(2.0, 2.0),
        op::OUTLINE_STEP => r.grow(p(0) + 1.0, p(0) + 1.0),
        op::WARP => warp_need(&|i| p(i), r, w, h),
        _ => r,
    }
}

fn warp_need(p: &dyn Fn(usize) -> f64, r: Area, w: f64, h: f64) -> Area {
    let kind = p(0) as f32;
    let full = Area { x0: 0.0, y0: 0.0, x1: w, y1: h };
    let a = if kind == warp::TILE {
        let mirror = p(6) >= 0.5;
        let (x0, x1) = tile_axis(r.x0, r.x1, w, p(4), p(7), mirror);
        let (y0, y1) = tile_axis(r.y0, r.y1, h, p(5), p(8), mirror);
        Area { x0, y0, x1, y1 }
    } else if kind == warp::LENS {
        let (cx, cy) = (w / 2.0, h / 2.0);
        let (mx, my) = r.corners().iter().fold((0f64, 0f64), |m, c| (m.0.max((c.0 - cx).abs()), m.1.max((c.1 - cy).abs())));
        let k = p(4).abs() * (mx * mx + my * my) / (cx * cx + cy * cy);
        r.grow(mx * k, my * k)
    } else if kind == warp::RIPPLE {
        r.grow(p(6).abs(), p(6).abs())
    } else if kind == warp::WAVE {
        r.grow(p(4).abs(), 0.0)
    } else if kind == warp::PROJECT {
        let c = r.corners().map(|(x, y)| {
            let ww = p(10) * x + p(11) * y + p(12);
            (ww > 1e-4).then(|| ((p(4) * x + p(5) * y + p(6)) / ww, (p(7) * x + p(8) * y + p(9)) / ww))
        });
        // 4 隅とも画面の手前にあれば、四角形は四角形に移る。そうでなければ全体
        if c.iter().all(|c| c.is_some()) { Area::of(c.into_iter().flatten()) } else { full }
    } else if kind == warp::MOSAIC {
        r.grow(p(4), p(4))
    } else if kind == warp::RGB_SPLIT {
        r.grow(p(4).abs(), p(5).abs())
    } else {
        full
    };
    let a = a.grow(2.0, 2.0);
    // 画面の外を反対側から読む（繰り返し）とき、外にはみ出したら全体
    if p(1) == 2.0 {
        return Area {
            x0: if a.x0 < 0.0 || a.x1 > w { 0.0 } else { a.x0 },
            x1: if a.x0 < 0.0 || a.x1 > w { w } else { a.x1 },
            y0: if a.y0 < 0.0 || a.y1 > h { 0.0 } else { a.y0 },
            y1: if a.y0 < 0.0 || a.y1 > h { h } else { a.y1 },
        };
    }
    a
}

/// 繰り返し（タイル）の 1 つの向き: 出力の `a`〜`b` が読む範囲。`n` = 繰り返す数、`off` = ずらし
fn tile_axis(a: f64, b: f64, size: f64, n: f64, off: f64, mirror: bool) -> (f64, f64) {
    let u = |x: f64| (x - size * 0.5 - off) / size * n + 0.5;
    let (u0, u1) = (u(a), u(b));
    let (c0, c1) = (u0.floor() as i64, u1.floor() as i64);
    if c1 - c0 > 1 {
        return (0.0, size);
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for c in c0..=c1 {
        let (mut f0, mut f1) = ((u0 - c as f64).max(0.0), (u1 - c as f64).min(1.0));
        if mirror && c.rem_euclid(2) == 1 {
            (f0, f1) = (1.0 - f1, 1.0 - f0);
        }
        lo = lo.min(f0);
        hi = hi.max(f1);
    }
    (lo * size, hi * size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_cover_once() {
        let v = Win { x: 100, y: 0, w: 1000, h: 700 }.split(512);
        assert_eq!(v.len(), 4);
        assert_eq!(v.iter().map(|b| b.w * b.h).sum::<u32>(), 700_000);
        assert_eq!(v[3], Win { x: 612, y: 512, w: 488, h: 188 });
    }

    #[test]
    fn source_follows_placement() {
        let p = Placement { scale: 1.0, ay: 1.0, cos: 1.0, sin: 0.0, cx: 500.0, cy: 250.0, aniso: false };
        let s = source_of(&p, 1000, 500, Win { x: 200, y: 100, w: 100, h: 100 }, 1000, 500, None).unwrap();
        assert!(s.x <= 194 && s.x >= 190 && s.x + s.w >= 306 && s.x + s.w <= 310, "{s:?}");
        // 画像の外の帯・見える範囲の外は描かない
        let off = Placement { cx: 2000.0, ..p };
        assert!(source_of(&off, 1000, 500, Win { x: 0, y: 0, w: 100, h: 100 }, 1000, 500, None).is_none());
        assert!(source_of(&p, 1000, 500, Win { x: 0, y: 0, w: 100, h: 100 }, 1000, 500, Some([0.5, 0.0, 1.0, 1.0])).is_none());
        // 90 度回すと縦横が入れ替わる
        let r = Placement { cos: 0.0, sin: 1.0, ..p };
        let s = source_of(&r, 1000, 500, Win { x: 450, y: 200, w: 100, h: 20 }, 1000, 500, None).unwrap();
        assert!(s.w < 40 && s.h > 90, "{s:?}");
    }

    #[test]
    fn mirrored_tiles_stay_near_the_seam() {
        // 折り返しの境目は、両側とも同じ端の近くを読む。折り返さないと両端
        let (a, b) = tile_axis(490.0, 510.0, 1000.0, 2.0, 250.0, true);
        assert!(b - a < 600.0, "{a} {b}");
        let (a, b) = tile_axis(740.0, 760.0, 1000.0, 2.0, 0.0, false);
        assert_eq!((a.round(), b.round()), (0.0, 1000.0));
        let (a, b) = tile_axis(740.0, 760.0, 1000.0, 2.0, 0.0, true);
        assert!(b - a < 50.0, "{a} {b}");
    }
}

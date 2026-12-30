//! 文字のアニメーション（`text_animate`）と文字のパス（`text_path`）: 文字をまとまり（1 文字 / 単語 / 行）に分け、
//! まとまりごとの位置・回転・拡大・不透明度を決める。CPU と GPU の合成が同じ計算を使う（まとまりの画像を `draw_image` で置く）。
//! 文字の色送り・グラデーション・2 重の縁取りは、文字を描くときの色・形の変え方（`paint`・`crate::text::TextPaint`）にする。

use crate::text::{LineBoxes, TextPaint, TextUnit, collapse_wipe};
use lemonteavideo_core::effects::{EffectKind, VideoEffect, hash_u};
use lemonteavideo_core::keyframe::unpack_rgba;

/// まとまりの置き方（出力の画素）
#[derive(Clone, Debug, PartialEq)]
pub struct UnitDraw {
    pub text: String,
    /// 文字ブロックの中心からのずれ（出力の画素。クリップの回転の前）
    pub dx: f64,
    pub dy: f64,
    /// 回転（度。クリップの回転を足す前）
    pub rot: f64,
    /// 横・縦の倍率（負は裏返し）
    pub sx: f64,
    pub sy: f64,
    pub opacity: f64,
    /// 奥行き（大きいほど手前。手前を後に描く）
    pub z: f64,
    /// まとまりの番号（`units` の並び）
    pub index: usize,
    /// 動きの頭の色を混ぜる割合（0〜1。動きの頭で 1、止まると 0）
    pub tint: f64,
}

/// 文字のアニメーション・パスが付いているか、出し方・消し方の途中か（そうなら、まとまりの単位）
pub fn unit_kind(fx: &[VideoEffect]) -> Option<u32> {
    let anim = fx.iter().find(|e| e.kind == EffectKind::TextAnimate);
    let path = fx.iter().any(|e| e.kind == EffectKind::TextPath);
    match anim {
        Some(a) => Some(a.get("unit").round().clamp(0.0, 2.0) as u32),
        None => crate::textown::phase(fx).map(|p| p.unit).or_else(|| crate::textshow::unit(fx)).or(path.then_some(0)),
    }
}

/// 文字の色送り・グラデーション・2 重の縁取りが付いているか（止めたものは数えない）
pub fn has_paint(fx: &[VideoEffect]) -> bool {
    fx.iter().any(|e| !e.off && matches!(e.kind, EffectKind::TextKaraoke | EffectKind::TextGradient | EffectKind::TextBorder))
}

/// 文字の色の変え方（`TextPaint`）を、文字の色送り・グラデーション・2 重の縁取りから作る。`boxes` は描く大きさの行の箱
/// （`TextRenderer::line_boxes_xy`）、`unit` は出力の画素 / タイムラインの画素（ぼかし・太さに掛ける）、`reach` は字の送りの範囲の外へ
/// 縁取り・字のはみ出しが出る幅（描く画素）。どれも付いていなければ None。
/// 色送りは行を上から順に、行の幅の割合で進む（進み 50% = 全部の行の幅の合計の半分まで）。行の中では境を行の外側（縁取り・ぼかしの幅の外）
/// から外側まで動かす（行の頭・終わりで縁取り・ぼかしの所が跳ばない）
/// `steps` は色送りを 1 文字ずつ・単語ずつ進めるときの、行ごとのまとまりの (左端, 右端)（`wipe_steps` が Some のとき。`TextRenderer::unit_spans_xy`）
pub fn paint(fx: &[VideoEffect], boxes: LineBoxes, unit: f64, reach: f64, steps: Option<&[Vec<(f64, f64)>]>) -> Option<TextPaint> {
    let find = |k: EffectKind| fx.iter().find(|e| !e.off && e.kind == k);
    let (kara, grad, border) = (find(EffectKind::TextKaraoke), find(EffectKind::TextGradient), find(EffectKind::TextBorder));
    if kara.is_none() && grad.is_none() && border.is_none() {
        return None;
    }
    let mut p = TextPaint::default();
    if let Some(k) = kara {
        let total: f64 = boxes.lines.iter().map(|(l, r, _)| (r - l).max(0.0)).sum();
        let mut pos = k.get("progress").clamp(0.0, 100.0) / 100.0 * total;
        let rev = k.get("direction") >= 0.5;
        // 1 文字ずつ・単語ずつはぼかさない（まとまりごとに一度に変わる）
        let feather = if steps.is_some() { 0.0 } else { k.get("feather").max(0.0) * unit };
        let m = feather / 2.0 + reach.max(0.0) + 1.0;
        p.wipe = boxes
            .lines
            .iter()
            .enumerate()
            .map(|(li, (l, r, _))| {
                let w = (r - l).max(0.0);
                let x = if pos >= w && w > 0.0 || pos > 0.0 && w <= 0.0 {
                    f64::INFINITY
                } else if pos <= 0.0 {
                    f64::NEG_INFINITY
                } else if let Some(sp) = steps.and_then(|s| s.get(li)) {
                    step_edge(sp, if rev { r - pos } else { l + pos }, rev)
                } else if rev {
                    (r + m) - pos / w * (w + 2.0 * m)
                } else {
                    (l - m) + pos / w * (w + 2.0 * m)
                };
                pos -= w;
                x
            })
            .collect();
        p.wipe_rev = rev;
        p.wipe_feather = feather;
        // 境が文字の外（ぼかしも含めて）なら全部 / なしにまとめる（使い回せる画像にする）
        let f = p.wipe_feather;
        for (x, (l, r, _)) in p.wipe.iter_mut().zip(&boxes.lines) {
            // 縁取り・字のはみ出し（`reach`）も塗り終わってからまとめる
            *x = collapse_wipe(*x, *l - reach.max(0.0), *r + reach.max(0.0), f, rev);
        }
        p.wipe_fill = Some(unpack_rgba(k.get("color")));
        p.wipe_edge = (k.get("edge") >= 0.5).then(|| unpack_rgba(k.get("edge_color")));
    }
    if let Some(g) = grad {
        let pair = (unpack_rgba(g.get("start_color")), unpack_rgba(g.get("end_color")));
        let target = g.get("target").round() as u32;
        p.grad_fill = (target != 1).then_some(pair);
        p.grad_edge = (target != 0).then_some(pair);
        p.grad_angle = g.get("angle");
        p.grad_lines = g.get("span") >= 0.5;
    }
    if let Some(b) = border {
        p.border = b.get("border").max(0.0) * unit;
        p.border_color = unpack_rgba(b.get("color"));
    }
    p.boxes = (kara.is_some() || grad.is_some()).then_some(boxes);
    Some(p)
}

/// 色送りを 1 文字ずつ・単語ずつ進めるか（そのときのまとまりの単位 0 / 1）
pub fn wipe_steps(fx: &[VideoEffect]) -> Option<u32> {
    let k = fx.iter().find(|e| !e.off && e.kind == EffectKind::TextKaraoke)?;
    match k.get("wipe_unit").round() as u32 {
        1 => Some(0),
        2 => Some(1),
        _ => None,
    }
}

/// 1 文字ずつ・単語ずつの色送りの境: 位置 `at` に頭が来たまとまり（右からなら尻が来たまとまり）まで塗り替える。
/// 境は塗り替えたまとまりとまだのまとまりのあいだ（全部なら +inf、まだなら -inf）
fn step_edge(spans: &[(f64, f64)], at: f64, rev: bool) -> f64 {
    let done = |s: &(f64, f64)| if rev { s.1 > at } else { s.0 < at };
    let n = spans.iter().filter(|s| done(s)).count();
    if n == 0 {
        return f64::NEG_INFINITY;
    }
    if n == spans.len() {
        return f64::INFINITY;
    }
    if rev {
        let (a, b) = (spans[spans.len() - n - 1], spans[spans.len() - n]);
        (a.1 + b.0) / 2.0
    } else {
        let (a, b) = (spans[n - 1], spans[n]);
        (a.1 + b.0) / 2.0
    }
}

/// 文字のアニメーションの動きの頭の色（「動きの頭の色を変える」がオンのとき）
pub fn tint_color(fx: &[VideoEffect]) -> Option<[u8; 4]> {
    fx.iter().find(|e| !e.off && e.kind == EffectKind::TextAnimate && e.get("tint") >= 0.5).map(|e| unpack_rgba(e.get("tint_color")))
}

/// 文字のパスで、文字の形を曲面に沿って曲げるか（`bend`）。曲げるときは 1 文字を縦の帯に分けて、帯ごとに `layout_at` で置く
pub fn bends(fx: &[VideoEffect]) -> bool {
    fx.iter().any(|e| e.kind == EffectKind::TextPath && e.get("bend") >= 0.5)
}

/// 0〜1 の乱数（まとまり `i`・種 `seed`・何番目の値か `k`）
fn rnd(seed: u32, i: usize, k: u32) -> f64 {
    hash_u(hash_u(seed ^ 0x9E37_79B9) ^ hash_u(i as u32 ^ hash_u(k))) as f64 / 4_294_967_296.0
}

fn ease(kind: u32, t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    match kind {
        1 => 1.0 - (1.0 - t).powi(3),
        2 => t * t * t,
        3 => {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
            }
        }
        4 => {
            // 行き過ぎて戻る（イーズアウト・バック）
            let (c1, c3) = (1.70158, 2.70158);
            1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
        }
        _ => t,
    }
}

/// まとまりの置き方を決める。`units` は出力の大きさの文字（`TextRenderer::units`）、`unit` は出力の画素 / タイムラインの画素
pub fn layout(units: &[TextUnit], fx: &[VideoEffect], unit: f64) -> Vec<UnitDraw> {
    let ctx = layout_ctx(units, fx, unit);
    let mut out: Vec<UnitDraw> = (0..units.len()).map(|i| ctx.place(i, 0.0)).collect();
    // 奥から順に
    out.sort_by(|a, b| a.z.total_cmp(&b.z));
    out
}

/// まとまりを 1 つずつ置く道具（文字を曲げるとき、帯ごとに `Placer::place` で置く。並べ方の下ごしらえは 1 回だけ）
pub fn placer<'a>(units: &'a [TextUnit], fx: &'a [VideoEffect], unit: f64) -> Placer<'a> {
    layout_ctx(units, fx, unit)
}

fn layout_ctx<'a>(units: &'a [TextUnit], fx: &'a [VideoEffect], unit: f64) -> Placer<'a> {
    let anim = fx.iter().find(|e| e.kind == EffectKind::TextAnimate);
    let path = fx.iter().find(|e| e.kind == EffectKind::TextPath);
    let n = units.len();
    let order = order_of(n, anim.map_or(0, |a| a.get("order").round() as u32), anim.map_or(0, |a| a.get("seed") as u32));
    let max_order = order.iter().cloned().fold(0.0, f64::max);
    Placer { units, anim, path, unit, order, max_order, spans: line_spans(units) }
}

/// `n` 個のまとまりの、動く順番（0 = 前から、1 = 後ろから、2 = 真ん中から、3 = ばらばら）
pub(crate) fn order_of(n: usize, kind: u32, seed: u32) -> Vec<f64> {
    match kind {
        1 => (0..n).map(|i| (n - 1 - i) as f64).collect(),
        2 => {
            let mid = (n as f64 - 1.0) / 2.0;
            (0..n).map(|i| (i as f64 - mid).abs().floor()).collect()
        }
        3 => {
            let mut idx: Vec<usize> = (0..n).collect();
            idx.sort_by(|a, b| rnd(seed, *a, 99).total_cmp(&rnd(seed, *b, 99)));
            let mut o = vec![0.0; n];
            for (rank, i) in idx.into_iter().enumerate() {
                o[i] = rank as f64;
            }
            o
        }
        _ => (0..n).map(|i| i as f64).collect(),
    }
}

/// 行ごとの (左端, 右端)（パスの長さ）
fn line_spans(units: &[TextUnit]) -> Vec<(f64, f64)> {
    let lines = units.iter().map(|u| u.line + 1).max().unwrap_or(0);
    (0..lines)
        .map(|line| {
            let xs: Vec<f64> = units.iter().filter(|u| u.line == line).map(|u| u.cx).collect();
            (xs.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max))
        })
        .collect()
}

pub struct Placer<'a> {
    units: &'a [TextUnit],
    anim: Option<&'a VideoEffect>,
    path: Option<&'a VideoEffect>,
    unit: f64,
    order: Vec<f64>,
    max_order: f64,
    spans: Vec<(f64, f64)>,
}

impl Placer<'_> {
    /// まとまり `i` の中の、中心から横に `ds`（出力の画素。文字の向きに沿って）ずれた所の置き方（`ds` = 0 はまとまりの中心）
    pub fn place(&self, i: usize, ds: f64) -> UnitDraw {
        let (units, anim, path, unit) = (self.units, self.anim, self.path, self.unit);
        let (order, max_order) = (&self.order, self.max_order);
        // 一番長い行の長さ（行の長さを揃える: 2 行目以降も同じ長さに広げて、同じ円・らせんに沿わせる。英語と日本語の 2 行を組にして巻くなど）
        let longest = self.spans.iter().map(|(a, b)| b - a).fold(0.0, f64::max);
        let u = &units[i];
        let mut d = UnitDraw { text: u.text.clone(), dx: u.cx + ds, dy: u.cy, rot: 0.0, sx: 1.0, sy: 1.0, opacity: 1.0, z: 0.0, index: i, tint: 0.0 };
        // パス
        if let Some(p) = path {
            let r = (p.get("radius") * unit).max(1.0);
            let track = 1.0 + p.get("tracking") / 100.0;
            let (lo, hi) = self.spans[u.line];
            let fit = if p.get("fit_lines") >= 0.5 && hi > lo { longest / (hi - lo) } else { 1.0 };
            // 文字の間隔・行を揃える倍率は文字の位置にだけ掛ける（文字の中の帯のずれ `ds` は文字の幅そのもの）
            let s = (u.cx - (lo + hi) / 2.0) * track * fit + ds;
            let a0 = p.get("angle").to_radians();
            // 1 周ごとに進む量（らせん。円柱は下へ、円柱の中は奥へ）
            let pitch = p.get("pitch") * unit;
            let turns = s / r / std::f64::consts::TAU;
            let kind = p.get("path").round() as u32;
            if kind == 2 {
                // 円柱の中: 視点は円柱の軸の上で、軸の向き（奥）を見る。文字は内側の壁に並び、上が中心を向く。
                // 1 行目の頭が視点から `distance` の所の真下で、らせんで奥へ続く。視点の進み `travel` で奥へ進む（通り過ぎた文字は描かない）
                let f = (p.get("distance") * unit).max(1.0);
                let phi = a0 - s / r;
                let depth = f + u.cy + pitch * turns - p.get("travel") * unit;
                if depth <= f * 0.05 {
                    d.opacity = 0.0;
                } else {
                    let k = f / depth;
                    d.dx = -r * k * phi.sin();
                    d.dy = r * k * phi.cos();
                    d.rot = phi.to_degrees();
                    d.sx = k;
                    d.sy = k;
                    d.z = -depth;
                    if p.get("back_dim") >= 0.5 {
                        // 遠いほど暗く
                        d.opacity *= (k * 1.5).clamp(0.15, 1.0);
                    }
                }
            } else if kind == 1 {
                // 円柱: 縦の軸の回りに巻き付ける。手前が見える側
                let phi = a0 + s / r;
                let (x, z) = (r * phi.sin(), r * phi.cos());
                let tilt = p.get("tilt").to_radians();
                let y = u.cy + pitch * turns;
                let y2 = y * tilt.cos() + z * tilt.sin();
                let z2 = -y * tilt.sin() + z * tilt.cos();
                let dist = (p.get("distance") * unit).max(r + 1.0);
                // 視点のすぐ近く・後ろに来た文字は描かない（巨大になったり裏返ったりする。円柱の中と同じ）
                let near = dist - z2 <= dist * 0.05;
                let k = dist / (dist - z2).max(dist * 0.05);
                d.dx = x * k;
                d.dy = y2 * k;
                d.sx = phi.cos() * k;
                d.sy = k * tilt.cos();
                d.z = z2;
                if p.get("back_dim") >= 0.5 && phi.cos() < 0.0 {
                    d.opacity *= 0.45;
                }
                // 描く側: 奥だけ / 手前だけ（人物などの前後に分けて重ねるとき、同じ文字のクリップを 2 つのトラックに置く）
                if near {
                    d.opacity = 0.0;
                }
                match p.get("side").round() as u32 {
                    1 if phi.cos() >= 0.0 => d.opacity = 0.0,
                    2 if phi.cos() < 0.0 => d.opacity = 0.0,
                    _ => {}
                }
            } else {
                // 円: 上を中心に時計回りに並べる。2 行目からは内側の円
                let rr = (r - (u.cy - units.first().map_or(0.0, |f| f.cy))).max(1.0);
                let th = a0 + s / rr;
                d.dx = rr * th.sin();
                d.dy = -rr * th.cos();
                d.rot = th.to_degrees();
            }
        }
        // アニメーション: 動きの頭の状態 → 止まった状態（進み 100% で全部止まる）
        if let Some(a) = anim {
            let p = a.get("progress") / 100.0;
            let gap = 1.0 - a.get("spread") / 100.0;
            let total = 1.0 + max_order * gap;
            let t = (p * total - order[i] * gap).clamp(0.0, 1.0);
            let e = ease(a.get("ease").round() as u32, t);
            let r = a.get("random") / 100.0;
            let seed = a.get("seed") as u32;
            let jit = |k: u32| 1.0 + r * (rnd(seed, i, k) * 2.0 - 1.0);
            let from = 1.0 - e;
            d.dx += a.get("move_x") * unit * jit(1) * from;
            d.dy += a.get("move_y") * unit * jit(2) * from;
            let sc = 1.0 + (a.get("scale") / 100.0 * jit(3).max(0.0) - 1.0) * from;
            // 「行き過ぎて戻る」で裏返らない・不透明度が 100% を超えないように
            let sc = sc.max(0.0);
            d.sx *= sc;
            d.sy *= sc;
            d.rot += a.get("rotation") * jit(4) * from;
            d.sy *= (a.get("flip") * jit(5) * from).to_radians().cos();
            d.opacity *= (1.0 + (a.get("opacity") / 100.0 - 1.0) * from).clamp(0.0, 1.0);
            if a.get("tint") >= 0.5 {
                d.tint = from.clamp(0.0, 1.0);
            }
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(n: usize) -> Vec<TextUnit> {
        (0..n).map(|i| TextUnit { text: format!("{i}"), cx: i as f64 * 10.0 - (n as f64 - 1.0) * 5.0, cy: 0.0, line: 0, index: i, ..Default::default() }).collect()
    }

    #[test]
    fn typing_reveals_in_order() {
        let mut a = VideoEffect::new(EffectKind::TextAnimate, 1);
        a.set("spread", 0.0);
        a.set("move_y", 0.0);
        a.set("opacity", 0.0);
        a.set("ease", 0.0);
        a.set("progress", 50.0);
        let d = layout(&units(4), &[a], 1.0);
        let ops: Vec<f64> = d.iter().map(|u| u.opacity).collect();
        assert_eq!(ops, vec![1.0, 1.0, 0.0, 0.0]);
    }

    /// 動きの頭の色: 動きの頭で 1、止まると 0 (オフなら 0)
    #[test]
    fn tint_follows_motion() {
        let mut a = VideoEffect::new(EffectKind::TextAnimate, 1);
        a.set("spread", 0.0);
        a.set("ease", 0.0);
        a.set("progress", 50.0);
        let d = layout(&units(2), &[a.clone()], 1.0);
        assert!(d.iter().all(|u| u.tint == 0.0));
        a.set("tint", 1.0);
        let d = layout(&units(2), &[a.clone()], 1.0);
        assert_eq!(d.iter().map(|u| u.tint).collect::<Vec<_>>(), vec![0.0, 1.0]);
        assert_eq!(tint_color(&[a]), Some([0xFF, 0xE0, 0x60, 0xFF]));
    }

    #[test]
    fn rest_state_at_full_progress() {
        let a = VideoEffect::new(EffectKind::TextAnimate, 1);
        let u = units(3);
        let d = layout(&u, &[a], 1.0);
        for (x, y) in d.iter().zip(&u) {
            assert!((x.dx - y.cx).abs() < 1e-9 && x.opacity == 1.0 && x.sx == 1.0);
        }
    }

    #[test]
    fn circle_and_cylinder() {
        let mut p = VideoEffect::new(EffectKind::TextPath, 1);
        p.set("radius", 100.0);
        let d = layout(&units(1), &[p.clone()], 1.0);
        // 1 文字は円の真上
        assert!(d[0].dx.abs() < 1e-9 && (d[0].dy + 100.0).abs() < 1e-9);
        p.set("path", 1.0);
        p.set("angle", 180.0);
        let d = layout(&units(1), &[p], 1.0);
        // 裏側は左右が反転して小さく
        assert!(d[0].sx < 0.0 && d[0].sx > -1.0, "{:?}", d[0]);
    }

    /// らせん（1 周の高さ）・描く側・円柱の中（視点の進み）
    #[test]
    fn helix_side_and_tunnel() {
        // 1 周（半径 100 の円周 = 628 画素）より長い 1 行: 1 周あとの文字は 1 周の高さだけ下
        let n = 80;
        let line: Vec<TextUnit> = (0..n).map(|i| TextUnit { text: "a".into(), cx: i as f64 * 15.7 - (n as f64 - 1.0) * 7.85, cy: 0.0, line: 0, index: i, ..Default::default() }).collect();
        let mut p = VideoEffect::new(EffectKind::TextPath, 1);
        p.set("radius", 100.0);
        p.set("path", 1.0);
        p.set("pitch", 120.0);
        p.set("distance", 100_000.0);
        let mut d = layout(&line, &[p.clone()], 1.0);
        d.sort_by(|a, b| a.dy.total_cmp(&b.dy));
        let span = d.last().unwrap().dy - d[0].dy;
        assert!((span - 120.0 * (n as f64 * 15.7 / (2.0 * std::f64::consts::PI * 100.0))).abs() < 25.0, "{span}");
        // 描く側: 奥だけ / 手前だけで、見える文字が分かれる（合わせると全部）
        let vis = |side: f64| {
            let mut q = p.clone();
            q.set("side", side);
            layout(&line, &[q], 1.0).iter().filter(|u| u.opacity > 0.0).count()
        };
        assert_eq!(vis(1.0) + vis(2.0), vis(0.0));
        assert!(vis(1.0) > 0 && vis(2.0) > 0);
        // 円柱の中: 視点が進むと文字が大きくなり、通り過ぎた文字は描かない。下の文字は上を中心に向ける（回転 0）
        let mut t = VideoEffect::new(EffectKind::TextPath, 1);
        t.set("path", 2.0);
        t.set("radius", 100.0);
        t.set("distance", 500.0);
        t.set("pitch", 400.0);
        let one = units(1);
        let a = layout(&one, &[t.clone()], 1.0)[0].clone();
        assert!(a.dx.abs() < 1e-9 && (a.dy - 100.0).abs() < 1e-9 && a.rot.abs() < 1e-9 && (a.sx - 1.0).abs() < 1e-9, "{a:?}");
        t.set("travel", 250.0);
        let b = layout(&one, &[t.clone()], 1.0)[0].clone();
        assert!((b.sx - 2.0).abs() < 1e-9 && (b.dy - 200.0).abs() < 1e-9, "{b:?}");
        t.set("travel", 600.0);
        assert_eq!(layout(&one, &[t], 1.0)[0].opacity, 0.0);
    }

    /// 曲げる帯の置き方: 中心の帯は曲げない置き方と同じ。円柱の横の方の文字は、文字の左右で縮み方と奥行きが違う（曲面に沿う）
    #[test]
    fn bend_strips_follow_the_surface() {
        let mut p = VideoEffect::new(EffectKind::TextPath, 1);
        p.set("radius", 100.0);
        p.set("path", 1.0);
        p.set("distance", 100_000.0);
        p.set("bend", 1.0);
        assert!(bends(&[p.clone()]));
        let one = units(1);
        let pl = placer(&one, std::slice::from_ref(&p), 1.0);
        let flat = layout(&one, std::slice::from_ref(&p), 1.0)[0].clone();
        assert_eq!(pl.place(0, 0.0), flat);
        // 正面の文字: 左右の帯は対称で、縮みはほぼ同じ
        let (l, r) = (pl.place(0, -10.0), pl.place(0, 10.0));
        assert!((l.dx + r.dx).abs() < 1e-9 && (l.sx - r.sx).abs() < 1e-9 && l.sx > 0.99, "{l:?} {r:?}");
        // 横 (60 度) の文字: 奥側の帯の方が縮み、奥にある
        p.set("angle", 60.0);
        let pl = placer(&one, std::slice::from_ref(&p), 1.0);
        let (l, r) = (pl.place(0, -10.0), pl.place(0, 10.0));
        assert!(r.sx < l.sx - 0.05 && r.z < l.z && r.dx > l.dx, "{l:?} {r:?}");
        // らせん: 帯ごとに高さが変わる（文字がらせんに沿って傾く）
        p.set("pitch", 300.0);
        let pl = placer(&one, std::slice::from_ref(&p), 1.0);
        assert!((pl.place(0, 10.0).dy - pl.place(0, -10.0).dy).abs() > 5.0);
        // 曲げないときは bends が false
        p.set("bend", 0.0);
        assert!(!bends(&[p]));
    }

    /// 行の長さを揃える: 短い 2 行目も 1 行目と同じ長さに広げ、両端の文字が 1 行目の両端と同じ向きに来る（行の間隔はそのまま）
    #[test]
    fn fit_lines_pairs_rows() {
        let mut u: Vec<TextUnit> = (0..9).map(|i| TextUnit { text: "a".into(), cx: i as f64 * 20.0 - 80.0, cy: -15.0, line: 0, index: i, ..Default::default() }).collect();
        u.extend((0..3).map(|i| TextUnit { text: "b".into(), cx: i as f64 * 20.0 - 20.0, cy: 15.0, line: 1, index: 9 + i, ..Default::default() }));
        let mut p = VideoEffect::new(EffectKind::TextPath, 1);
        p.set("radius", 100.0);
        p.set("path", 1.0);
        p.set("distance", 100_000.0);
        p.set("fit_lines", 1.0);
        let d = layout(&u, &[p.clone()], 1.0);
        let find = |t: &str, f: fn(f64, f64) -> bool| d.iter().filter(|x| x.text == t).map(|x| x.dx).reduce(|a, b| if f(a, b) { a } else { b }).unwrap();
        assert!((find("a", |a, b| a < b) - find("b", |a, b| a < b)).abs() < 0.5);
        assert!((find("a", |a, b| a > b) - find("b", |a, b| a > b)).abs() < 0.5);
        // 揃えないときは 2 行目は短いまま
        p.set("fit_lines", 0.0);
        let d = layout(&u, &[p], 1.0);
        let bmax = d.iter().filter(|x| x.text == "b").map(|x| x.dx).fold(f64::MIN, f64::max);
        assert!(bmax < 30.0, "{bmax}");
    }
}

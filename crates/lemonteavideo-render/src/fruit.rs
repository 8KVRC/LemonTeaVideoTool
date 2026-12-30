//! 果物と野菜の絵（レモン・オレンジ・りんご・ぶどう・パイナップル・桃・さくらんぼ・にんじん）。`decor` の粒の形の続きで、
//! 飾りのあるトランジション（`festive`）と、文字の出し方・消し方（`textshow`）で使う。
//!
//! どれも式で描く（画像は持たない）。GPU（`gpu.wgsl` の `fr_*`）と同じ式なので、直すときは両方を直す。
//! 座標 (u, v) は、中心が 0、大きさがおよそ -1〜1（v は下が正）。`k[3]` は白い縁取りの太さ（シールのような縁。0 = なし）。
//! `k[2]` が 0 より大きければ、縁だけを主な色で描く（`k[2]` = 太さ。レモン・りんご・桃と、丸いもの）

use crate::decor::{cone, cover, ellipse, ellipse_r, len, mix, mix3, seg, shape, smin, smooth};
use std::f32::consts::TAU;

type Px = [f32; 4];
type Rgb = [f32; 3];

const CREAM: Rgb = [1.0, 0.985, 0.90];

/// 使う側で選ぶ色（主な色、2 つ目の色）
pub(crate) mod paint {
    use super::Rgb;
    pub const LEMON: [Rgb; 2] = [[1.0, 0.90, 0.32], [1.0, 0.74, 0.16]];
    /// 輪切り（皮、実）
    pub const LEMON_CUT: [Rgb; 2] = [[1.0, 0.84, 0.20], [1.0, 0.90, 0.40]];
    pub const ORANGE: [Rgb; 2] = [[1.0, 0.70, 0.24], [0.98, 0.48, 0.10]];
    pub const ORANGE_CUT: [Rgb; 2] = [[1.0, 0.60, 0.16], [1.0, 0.66, 0.26]];
    pub const APPLE: [Rgb; 2] = [[1.0, 0.36, 0.34], [0.80, 0.10, 0.20]];
    pub const GRAPE: [Rgb; 2] = [[0.66, 0.46, 0.92], [0.36, 0.18, 0.60]];
    pub const GRAPE_RED: [Rgb; 2] = [[0.80, 0.42, 0.78], [0.50, 0.14, 0.46]];
    pub const MUSCAT: [Rgb; 2] = [[0.80, 0.92, 0.46], [0.50, 0.70, 0.22]];
    pub const PINE: [Rgb; 2] = [[1.0, 0.82, 0.32], [0.88, 0.54, 0.14]];
    pub const PEACH: [Rgb; 2] = [[1.0, 0.90, 0.84], [1.0, 0.52, 0.62]];
    pub const CHERRY: [Rgb; 2] = [[0.98, 0.30, 0.36], [0.70, 0.05, 0.18]];
    pub const CARROT: [Rgb; 2] = [[1.0, 0.66, 0.30], [0.95, 0.42, 0.12]];
    pub const LEAF: [Rgb; 2] = [super::LEAF_LIGHT, super::LEAF_DARK];
}
const LEAF_LIGHT: Rgb = [0.55, 0.82, 0.36];
const LEAF_DARK: Rgb = [0.27, 0.60, 0.27];
const STEM: Rgb = [0.52, 0.36, 0.20];

/// 上に重ねる（`o` はプリマルチプライド）
#[inline]
fn lay(o: Px, c: Rgb, a: f32) -> Px {
    let q = 1.0 - a;
    [c[0] * a + o[0] * q, c[1] * a + o[1] * q, c[2] * a + o[2] * q, a + o[3] * q]
}
#[inline]
fn dim(c: Rgb, k: f32) -> Rgb {
    c.map(|v| v * k)
}

/// 柑橘の輪切りの、房の中の深さ（正が房の中）・房の番号・房の中の横の位置（-0.5〜0.5）
pub(crate) fn wedge(u: f32, v: f32, r: f32, thin: f32) -> (f32, f32, f32) {
    let a = v.atan2(u) / TAU * 10.0 + 10.0;
    let q = a - a.floor() - 0.5;
    let spoke = r * ((0.5 - q.abs()) * TAU / 10.0).sin();
    let e = smin(smin(spoke - 0.026 * thin, 0.80 - r, 0.10), r - 0.13 * thin, 0.08);
    (e, a.floor() - 10.0 * (a.floor() / 10.0).floor(), q)
}

/// 房の実の色: 果肉のつぶ（真ん中から外へ向いた細長い粒）を、すき間なくかみ合うように並べる。中心ほど白い。
/// `fine` は 1 画素の大きさ。小さくて粒を描けないときは、なめらかな色だけにする
pub(crate) fn pulp(c: Rgb, r: f32, id: f32, q: f32, fine: f32) -> Rgb {
    // 粒の半分の幅・長さを 1 とした位置。少しゆがめて、並びをそろえすぎない
    let (x, y) = (q * r * (TAU / 10.0) / 0.022, r / 0.065);
    let (x, y) = (x + 0.30 * (y * 1.3 + id * 2.1).sin(), y + 0.22 * (q * 23.0 + id * 1.7).sin() + 0.6 * id);
    // 半分ずつずれた 2 組の並びの、近い方の粒。粒の境では、どの粒でも同じ色になる
    let row = 3.0f32.sqrt();
    let near = |ox: f32, oy: f32| {
        let (i, j) = ((0.5 * (x - ox) + 0.5).floor(), (0.5 * (y - oy) / row + 0.5).floor());
        let (dx, dy) = (x - ox - 2.0 * i, y - oy - 2.0 * row * j);
        // 外側が太いしずくの形
        (1.08 - (dx / (1.0 + 0.20 * dy)).powi(2) - dy * dy, dx, dy, i * 2.4 + j * 1.7 + ox)
    };
    let (a, b) = (near(0.0, 0.0), near(1.0, row));
    let (e, dx, dy, n) = if a.0 > b.0 { a } else { b };
    let g = smooth(0.0, 0.26, e);
    let v = 0.5 + 0.5 * (n + id * 1.3).sin();
    // 粒は鮮やかに、境目は実の色の少し明るい線
    let mut grain = mix3(mix3(c, [1.0; 3], 0.32), mix3(c, c.map(|v| v * v), 0.12 + 0.30 * v), g);
    grain = mix3(grain, [1.0; 3], 0.34 * g * smooth(0.50, 0.0, len(dx + 0.28, 0.40 * (dy - 0.15))));
    let c = mix3(mix3(c, [1.0; 3], 0.06), grain, smooth(0.026, 0.011, fine));
    mix3(c, CREAM, 0.34 * smooth(0.55, 0.05, r))
}

#[allow(clippy::too_many_arguments)]
fn citrus(u: f32, v: f32, soft: f32, fine: f32, c0: Rgb, c1: Rgb, ow: f32) -> Px {
    let r = len(u, v);
    let mut o = [0.0; 4];
    if ow > 0.0 {
        o = lay(o, [1.0; 3], cover(r - 1.0 - ow, soft));
    }
    o = lay(o, mix3(c0, dim(c0, 0.84), smooth(0.90, 1.0, r)), cover(r - 1.0, soft));
    o = lay(o, CREAM, cover(r - 0.885, soft));
    let (e, id, q) = wedge(u, v, r, 1.0);
    o = lay(o, pulp(c1, r, id, q, fine), cover(-e, soft));
    // 左上のつや
    let g = smooth(0.30, 0.0, (len(u + 0.34, v + 0.42) - 0.16).max(0.0)) * 0.28;
    lay(o, [1.0; 3], g * cover(r - 0.80, soft))
}

fn lemon(u: f32, v: f32) -> f32 {
    let d = smin(ellipse(u, v, 0.80, 0.60), len(u - 0.86, v) - 0.10, 0.34);
    smin(d, len(u + 0.85, v) - 0.075, 0.28)
}

/// 半分に切ったレモン（切り口が下、へその側が上）の輪郭
fn half_lemon(u: f32, v: f32) -> f32 {
    let d = ellipse(u, v - 0.26, 0.80, if v < 0.26 { 0.88 } else { 0.42 });
    smin(d, len(u, v + 0.66) - 0.085, 0.26)
}

fn apple(u: f32, v: f32) -> f32 {
    let x = u.abs();
    smin(len(x - 0.36, v - 0.06) - 0.56, len(x - 0.22, v - 0.36) - 0.46, 0.30)
}
/// かじった跡（負の側がなくなった所）
fn bitten(u: f32, v: f32) -> f32 {
    (len(u - 1.04, v - 0.02) - 0.34).min(len(u - 0.98, v - 0.36) - 0.24).min(len(u - 0.94, v + 0.31) - 0.22)
}

fn peach(u: f32, v: f32) -> f32 {
    // 先は、付け根から丸くすぼまる（まっすぐな円すいだと、大きくしたときに肩が角ばる）
    let h = ((-0.22 - v) / 0.63).clamp(0.0, 1.0);
    let tip = len(u, v + 0.22 + 0.63 * h) - mix(0.46, 0.02, h * h * (1.6 - 0.6 * h));
    smin(len(u, v - 0.12) - 0.76, tip, 0.56)
}
/// 桃の割れ目（負が左の半分）
fn crease(u: f32, v: f32) -> f32 {
    len(u + 2.20, v - 0.02) - 2.355
}

fn pine_body(u: f32, v: f32) -> f32 {
    ellipse(u, v - 0.32, 0.50, 0.62)
}
/// 葉の冠: いちばん近い葉までの距離と、その番号
fn crown(u: f32, v: f32) -> (f32, f32) {
    let mut m = (9.0f32, 0.0f32);
    for i in 0..7 {
        // 外の葉から順に。真ん中の葉がいちばん手前
        let n = [-3.0f32, 3.0, -2.0, 2.0, -1.0, 1.0, 0.0][i];
        let (s, c) = (n * 0.34).sin_cos();
        let l = 0.70 - 0.07 * n.abs();
        let d = cone(u, v, 0.055 * n, -0.20, s * l, -0.26 - c * l, 0.115, 0.012);
        if d < m.0.max(0.0) {
            m = (d, n);
        }
    }
    m
}

fn carrot(u: f32, v: f32) -> f32 {
    cone(u, v, 0.0, -0.13, 0.0, 0.92, 0.345, 0.045)
}
/// にんじんの葉
fn tops(u: f32, v: f32) -> f32 {
    let mut d = len(u, v + 0.52) - 0.15;
    for i in 0..5 {
        let (s, c) = ((i as f32 - 2.0) * 0.40).sin_cos();
        let l = [0.40f32, 0.50, 0.56, 0.50, 0.40][i];
        let (x, y) = (s * l, -0.40 - c * l);
        d = d.min(cone(u, v, 0.0, -0.36, x, y, 0.045, 0.075));
        // ふさふさの小さな葉
        d = d.min(len(u - x * 0.72 - c * 0.075, v + 0.40 + c * l * 0.72 - s * 0.075) - 0.060);
        d = d.min(len(u - x * 0.72 + c * 0.075, v + 0.40 + c * l * 0.72 + s * 0.075) - 0.060);
    }
    d
}

fn drop(u: f32, v: f32) -> f32 {
    smin(len(u, v - 0.30) - 0.62, cone(u, v, 0.0, 0.05, 0.0, -0.93, 0.42, 0.015), 0.22)
}

/// 花の形に切ったにんじん: 距離と、花びらの中の横の位置
fn plum(u: f32, v: f32) -> (f32, f32) {
    let r = len(u, v);
    let n = TAU / 5.0;
    let a = v.atan2(u) + TAU / 4.0;
    let q = a - (a / n).round() * n;
    let (x, y) = (r * q.cos(), r * q.sin());
    ((len(x - 0.52, y) - 0.41).min(r - 0.42), y)
}

/// 葉: 付け根が u = -1、先が u = 1
fn leaf(u: f32, v: f32) -> f32 {
    // 2 つの丸の重なり。太い所を付け根の側へ少し寄せる
    let u = if u.abs() < 1.0 { u + 0.16 * (1.0 - u * u) } else { u };
    len(u, v.abs() + 0.98) - 1.40
}
fn leaf_px(o: Px, u: f32, v: f32, soft: f32, light: Rgb, dark: Rgb) -> Px {
    let mut c = mix3(light, dark, smooth(-0.03, 0.03, v) * 0.55 + 0.25 * smooth(-1.0, 1.0, u));
    c = mix3(c, mix3(light, [1.0; 3], 0.45), 0.6 * smooth(0.045, 0.015, v.abs()) * smooth(1.0, 0.6, u));
    lay(o, c, cover(leaf(u, v), soft))
}
/// (cx, cy) を中心に回した、長さ `l` の葉の座標
fn turn(u: f32, v: f32, cx: f32, cy: f32, l: f32, cs: f32, sn: f32) -> (f32, f32) {
    let (x, y) = (u - cx, v - cy);
    ((x * cs + y * sn) / l, (-x * sn + y * cs) / l)
}

/// 形の内側が負の距離（窓に使う形だけ）
pub(crate) fn sdf(id: u32, u: f32, v: f32) -> f32 {
    match id {
        shape::LEMON => lemon(u, v),
        shape::APPLE => apple(u, v),
        shape::PEACH => peach(u, v),
        _ => len(u, v) - 1.0,
    }
}

/// 1 画素（プリマルチプライド）。GPU の `fr_px` と同じ式
pub(crate) fn px(id: u32, u: f32, v: f32, soft: f32, c0: Rgb, c1: Rgb, k: [f32; 4]) -> Px {
    let ow = k[3];
    let mut o = [0.0f32; 4];
    let white = [1.0f32; 3];
    if k[2] > 0.0 {
        // 縁だけ（中は透ける。窓の縁取りに）
        let d = sdf(id, u, v);
        return lay(o, c0, cover(d - k[2], soft) * (1.0 - cover(d + soft, soft)));
    }
    // つや（だ円の光）
    let shine = |o: Px, x: f32, y: f32, rx: f32, ry: f32, cs: f32, sn: f32, a: f32| lay(o, white, a * smooth(0.05 + soft, -0.05, ellipse_r(u, v, x, y, rx, ry, cs, sn)));
    match id {
        shape::CITRUS => citrus(u, v, soft, soft, c0, c1, ow),
        shape::LEMON if k[0] > 0.5 => {
            // 半分に切ったレモン: 皮の山と、下を向いた切り口（奥行きの分だけ縦に縮めた輪切り）
            let d = half_lemon(u, v);
            if ow > 0.0 {
                o = lay(o, white, cover(d - ow, soft));
            }
            let (x, y) = (u / 0.80, (v - 0.26) / 0.42);
            let r = len(x, y).max(0.05);
            let mut c = mix3(c0, c1, smooth(-0.70, 0.45, v + 0.55 * u));
            c = mix3(c, dim(c1, 0.90), 0.55 * smooth(0.34, 0.0, r - 1.0));
            c = mix3(c, LEAF_LIGHT, 0.6 * smooth(-0.62, -0.76, v));
            o = lay(o, c, cover(d, soft));
            o = shine(o, -0.42, -0.16, 0.085, 0.25, 0.93, 0.37, 0.75);
            o = shine(o, -0.20, -0.47, 0.045, 0.06, 1.0, 0.0, 0.6);
            let cut = citrus(x, y, soft * len(x / 0.80, y / 0.42) / r, soft / 0.58, mix3(c0, c1, 0.5), mix3(c0, CREAM, 0.14), 0.0);
            let q = 1.0 - cut[3];
            [cut[0] + o[0] * q, cut[1] + o[1] * q, cut[2] + o[2] * q, cut[3] + o[3] * q]
        }
        shape::LEMON => {
            let d = lemon(u, v);
            if ow > 0.0 {
                o = lay(o, white, cover(d - ow, soft));
            }
            let mut c = mix3(c0, c1, smooth(-0.55, 0.62, v + 0.12 * u));
            c = mix3(c, mix3(c0, white, 0.35), 0.5 * smooth(-0.16, 0.0, d) * smooth(-0.1, 0.5, v));
            c = mix3(c, LEAF_LIGHT, 0.7 * smooth(-0.78, -0.95, u));
            o = lay(o, c, cover(d, soft));
            o = shine(o, -0.26, -0.30, 0.26, 0.09, 0.97, -0.24, 0.80);
            shine(o, 0.16, -0.36, 0.06, 0.045, 1.0, 0.0, 0.65)
        }
        shape::ORANGE => {
            let d = len(u, v - 0.05) - 0.88;
            let (a, b) = turn(u, v, 0.36, -0.86, 0.36, 0.93, -0.36);
            if ow > 0.0 {
                o = lay(o, white, cover(d.min(leaf(a, b) * 0.36) - ow, soft));
            }
            let mut c = mix3(c0, c1, smooth(-0.75, 0.90, v + 0.25 * u));
            c = mix3(c, mix3(c0, white, 0.35), 0.45 * smooth(-0.20, 0.0, d) * smooth(-0.1, 0.7, v));
            o = lay(o, c, cover(d, soft));
            // へた
            let q = v + 0.70;
            let t = q.atan2(u) * 2.5;
            o = lay(o, LEAF_DARK, cover(len(u, q * 1.5) - 0.10 - 0.045 * t.cos().abs(), soft));
            o = leaf_px(o, a, b, soft / 0.36, LEAF_LIGHT, LEAF_DARK);
            o = shine(o, -0.38, -0.36, 0.22, 0.12, 0.76, -0.65, 0.72);
            shine(o, -0.60, -0.02, 0.05, 0.09, 1.0, 0.0, 0.45)
        }
        shape::APPLE => {
            let d = apple(u, v);
            let bite = if k[0] > 0.0 { bitten(u, v) } else { 9.0 };
            let stem = seg(u, v, 0.0, -0.32, 0.05, -0.62).min(seg(u, v, 0.05, -0.62, 0.15, -0.84)) - 0.042;
            let (a, b) = turn(u, v, 0.40, -0.70, 0.30, 0.94, -0.34);
            let lf = leaf(a, b) * 0.30;
            if ow > 0.0 {
                o = lay(o, white, cover(d.max(-bite).min(stem).min(lf) - ow, soft));
            }
            let body = cover(d, soft) * cover(-bite, soft);
            let mut c = mix3(c0, c1, smooth(-0.55, 0.85, v + 0.35 * u));
            // くぼみのまわりは黄色っぽく、下の縁は照り返し
            c = mix3(c, [1.0, 0.80, 0.42], 0.55 * smooth(0.42, 0.06, len(u, (v + 0.42) * 1.5)));
            c = mix3(c, mix3(c0, white, 0.30), 0.45 * smooth(-0.18, 0.0, d) * smooth(0.0, 0.7, v));
            o = lay(o, c, body);
            if k[0] > 0.0 {
                // かじった所の実
                o = lay(o, mix3(CREAM, [0.98, 0.90, 0.66], smooth(0.10, 0.0, bite)), body * smooth(0.135, 0.115, bite));
            }
            o = lay(o, STEM, cover(stem, soft));
            o = leaf_px(o, a, b, soft / 0.30, LEAF_LIGHT, LEAF_DARK);
            o = shine(o, -0.50, -0.16, 0.12, 0.23, 0.92, 0.39, 0.75);
            shine(o, -0.62, 0.22, 0.045, 0.08, 0.95, 0.31, 0.45)
        }
        shape::BERRY => {
            let mut d = len(u, v) - 0.96;
            if k[0] > 0.0 {
                // さくらんぼ: 上がくぼむ
                d = -smin(-d, len(u, v + 1.26) - 0.40, 0.22);
            }
            if ow > 0.0 {
                o = lay(o, white, cover(d - ow, soft));
            }
            let mut c = mix3(c0, c1, smooth(-0.75, 0.85, v * 0.85 + u * 0.35));
            c = mix3(c, mix3(c0, white, 0.45), 0.55 * smooth(-0.34, -0.04, d) * smooth(0.1, 0.9, (u + v) * 0.71));
            c = mix3(c, white, 0.14 * smooth(0.75, 0.0, len(u + 0.30, v + 0.35)));
            o = lay(o, c, cover(d, soft));
            o = shine(o, -0.36, -0.42, 0.24, 0.13, 0.80, -0.60, 0.88);
            shine(o, -0.62, -0.06, 0.05, 0.08, 0.95, 0.31, 0.55)
        }
        shape::LEAF => {
            if ow > 0.0 {
                o = lay(o, white, cover(leaf(u, v) - ow, soft));
            }
            leaf_px(o, u, v, soft, c0, c1)
        }
        shape::PINE => {
            let d = pine_body(u, v);
            let (cd, n) = crown(u, v);
            if ow > 0.0 {
                o = lay(o, white, cover(d.min(cd) - ow, soft));
            }
            let c = mix3(LEAF_LIGHT, LEAF_DARK, 0.18 * n.abs() + 0.35 * smooth(-0.9, -0.2, v));
            o = lay(o, mix3(dim(c, 0.80), c, smooth(0.0, -0.022, cd)), cover(cd, soft));
            // 皮のひし形
            let (a, b) = ((u + (v - 0.32) * 0.80) * 4.1, (u - (v - 0.32) * 0.80) * 4.1);
            let (p, q) = (a - a.floor() - 0.5, b - b.floor() - 0.5);
            let e = 0.5 - p.abs().max(q.abs());
            let mut c = mix3(c0, c1, smooth(-0.45, 0.60, (v - 0.32) + 0.5 * u));
            c = mix3(c, mix3(c0, white, 0.35), 0.55 * smooth(0.05, 0.40, e) * smooth(0.1, -0.35, p + q));
            // 溝の近くはやわらかい影でふっくらと。溝と点の縁は、どの大きさでもくっきり（5.25 = 模様の細かさ）
            let fine = 5.25 * soft;
            c = mix3(c, dim(c1, 0.82), 0.45 * smooth(0.24, 0.065, e));
            c = mix3(c, dim(c1, 0.60), 0.92 * cover(e - 0.065, fine));
            c = mix3(c, dim(c1, 0.68), 0.85 * cover(len(p, q) - 0.105, fine));
            o = lay(o, c, cover(d, soft));
            shine(o, -0.24, 0.06, 0.07, 0.20, 0.95, 0.31, 0.42)
        }
        shape::PEACH => {
            let d = peach(u, v);
            let cr = crease(u, v);
            // k0: 0 = 丸ごと、-1 = 左の半分、1 = 右の半分
            let half = if k[0] < 0.0 { cr } else if k[0] > 0.0 { -cr } else { -9.0 };
            let (a, b) = turn(u, v, -0.40, 0.84, 0.38, -0.94, 0.34);
            let (e, f) = turn(u, v, 0.42, 0.84, 0.38, 0.94, 0.34);
            let lf = if k[1] > 0.0 { 9.0 } else { (if k[0] > 0.0 { 9.0 } else { leaf(a, b) }).min(if k[0] < 0.0 { 9.0 } else { leaf(e, f) }) * 0.38 };
            if ow > 0.0 {
                o = lay(o, white, cover(d.max(half).min(lf) - ow, soft));
            }
            if k[1] <= 0.0 {
                if k[0] <= 0.0 {
                    o = leaf_px(o, a, b, soft / 0.38, LEAF_LIGHT, LEAF_DARK);
                }
                if k[0] >= 0.0 {
                    o = leaf_px(o, e, f, soft / 0.38, LEAF_LIGHT, LEAF_DARK);
                }
            }
            // 左上は白っぽく、右下と先は濃い桃色。割れ目の右側に影
            let mut c = mix3(c0, c1, smooth(-0.45, 1.05, u * 0.75 + v * 0.55 + 0.18));
            c = mix3(c, c1, 0.55 * smooth(-0.42, -0.86, v));
            c = mix3(c, dim(c1, 0.90), 0.55 * (smooth(-0.02, 0.01, cr) * smooth(0.20, 0.0, cr)) * smooth(0.95, 0.35, v));
            c = mix3(c, mix3(c0, white, 0.4), 0.40 * smooth(-0.16, 0.0, d) * smooth(0.0, 0.8, v));
            o = lay(o, c, cover(d.max(half), soft));
            if k[0] != 0.0 {
                // 切り口の実
                o = lay(o, mix3([1.0, 0.95, 0.80], [1.0, 0.80, 0.62], smooth(-0.075, -0.02, half)), cover(d.max(half), soft) * smooth(-0.105, -0.085, half));
            }
            if k[0] <= 0.0 { shine(o, -0.42, -0.24, 0.13, 0.20, 0.85, 0.53, 0.62) } else { o }
        }
        shape::CHERRIES => {
            let (l, r) = (len(u + 0.44, v - 0.46) - 0.37, len(u - 0.42, v - 0.56) - 0.37);
            let stem = seg(u, v, -0.44, 0.16, -0.24, -0.38).min(seg(u, v, -0.24, -0.38, 0.06, -0.84)).min(seg(u, v, 0.42, 0.26, 0.30, -0.30)).min(seg(u, v, 0.30, -0.30, 0.06, -0.84)) - 0.030;
            let (a, b) = turn(u, v, 0.40, -0.76, 0.35, 0.97, 0.24);
            if ow > 0.0 {
                o = lay(o, white, cover(l.min(r).min(stem).min(leaf(a, b) * 0.35) - ow, soft));
            }
            o = lay(o, [0.42, 0.66, 0.28], cover(stem, soft));
            o = leaf_px(o, a, b, soft / 0.35, LEAF_LIGHT, LEAF_DARK);
            for (x, y, d) in [(-0.44, 0.46, l), (0.42, 0.56, r)] {
                let (p, q) = ((u - x) / 0.37, (v - y) / 0.37);
                let mut c = mix3(c0, c1, smooth(-0.8, 0.9, q + 0.3 * p));
                c = mix3(c, mix3(c0, white, 0.4), 0.5 * smooth(0.62, 0.98, len(p, q)) * smooth(0.1, 0.9, (p + q) * 0.71));
                o = lay(o, c, cover(d, soft));
                o = lay(o, white, 0.85 * smooth(0.05 + soft, -0.05, ellipse_r(p, q, -0.36, -0.40, 0.22, 0.13, 0.80, -0.60)));
            }
            o
        }
        shape::CARROT => {
            let (d, t) = (carrot(u, v), tops(u, v));
            if ow > 0.0 {
                o = lay(o, white, cover(d.min(t) - ow, soft));
            }
            o = lay(o, mix3(LEAF_LIGHT, LEAF_DARK, smooth(-0.95, -0.35, v)), cover(t, soft));
            let mut c = mix3(c0, c1, smooth(-0.26, 0.28, u) * 0.85);
            // 横の筋
            let w = 0.345 - 0.285 * (v + 0.13);
            for (y, s, l) in [(-0.10, -1.0, 0.62), (0.08, 1.0, 0.70), (0.27, -1.0, 0.75), (0.47, 1.0, 0.8), (0.66, -1.0, 0.9)] {
                c = mix3(c, dim(c1, 0.86), 0.85 * smooth(0.024 + soft, 0.012, seg(u, v, s * w * 1.05, y, s * w * (1.0 - l), y + 0.02)));
            }
            o = lay(o, c, cover(d, soft));
            shine(o, -0.12, 0.02, 0.045, 0.17, 1.0, 0.06, 0.55)
        }
        shape::DROP => {
            let d = drop(u, v);
            let mut c = mix3(c0, c1, smooth(-0.6, 0.95, v));
            c = mix3(c, mix3(c0, white, 0.6), 0.6 * smooth(-0.22, -0.02, d) * smooth(0.1, 0.8, v));
            o = lay(o, c, 0.94 * cover(d, soft));
            shine(o, -0.22, 0.14, 0.09, 0.20, 0.96, 0.28, 0.85)
        }
        shape::PLUM => {
            // ねじり梅: 花びらの片側が一段高い
            let (d, y) = plum(u, v);
            let r = len(u, v);
            if ow > 0.0 {
                o = lay(o, white, cover(d - ow, soft));
            }
            let mut c = mix3(mix3(c0, white, 0.18), c1, smooth(-0.02, 0.02, y) * smooth(0.10, 0.20, r) * 0.80);
            c = mix3(c, mix3(c0, white, 0.30), smooth(0.20, 0.14, r));
            c = mix3(c, mix3(c0, white, 0.35), 0.5 * smooth(-0.09, 0.0, d));
            lay(o, c, cover(d, soft))
        }
        _ => o,
    }
}


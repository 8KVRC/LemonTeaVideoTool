//! 飾りの粒: 星・ハート・花びら・肉球・猫・音符・雪の結晶などの形（距離の式）と塗り。
//! 飾りのあるトランジション（`festive`）と、文字の出し方・消し方（`textshow`）で使う。
//!
//! どの形も数式で描く（画像は持たない）。1 つの粒は `Sprite` で、CPU の合成（`sprite_px`）と GPU の合成（`gpu.wgsl` の `fs_decor`）が
//! 同じ式で塗る。形の座標 (u, v) は、中心が 0、大きさがおよそ -1〜1（v は下が正）。
//! 色は SDR（sRGB）の値で決め、最後にタイムラインの色へ直す（`Tone`。HDR では SDR の白の基準に載る）。

/// 形の番号（GPU の `fs_decor` の m.x と同じ）
pub mod shape {
    /// 丸い光
    pub const GLOW: u32 = 0;
    /// 4 方向にのびる光のまたたき
    pub const SPARK: u32 = 1;
    /// 角の丸い 5 つの角の星
    pub const STAR: u32 = 2;
    pub const HEART: u32 = 3;
    /// 桜の花びら
    pub const PETAL: u32 = 4;
    /// 肉球
    pub const PAW: u32 = 5;
    /// 八分音符
    pub const NOTE: u32 = 6;
    /// つながった八分音符
    pub const NOTES: u32 = 7;
    /// 雪の結晶 (k0 = 枝の形の違い、k1 = 線の太さの倍率。0 なら 1)
    pub const SNOW: u32 = 8;
    /// シャボン玉 (k0 = 色の流れ)
    pub const BUBBLE: u32 = 9;
    /// 広がる光の輪 (k0 = 太さ)
    pub const RING: u32 = 10;
    /// 尾 (u = 0 が頭、u = -1 が端)
    pub const STREAK: u32 = 11;
    /// 猫の顔の形
    pub const CAT: u32 = 12;
    /// 猫の目・鼻・口・ひげ・耳の中 (k0 = まばたき 0〜1)
    pub const CAT_FACE: u32 = 13;
    /// 角の丸い棒 (k0 = 縦横の比、k1 = 丸み)
    pub const BAR: u32 = 14;
    /// ふわふわの雲
    pub const CLOUD: u32 = 15;
    /// ペンライト (k0 = 光る棒の太さ)
    pub const PENLIGHT: u32 = 16;
    /// 花火の 1 発 (k0 = 進み、k1 = 種、k2 = 筋の数、k3 = 筋の太さの倍率。0 なら 1)
    pub const BURST: u32 = 17;
    /// 丸
    pub const DISC: u32 = 18;
    /// 横向きに歩く猫 (k0 = 歩みの位相 (1 で一回り)、k1 = まばたき 0〜1)。主な色は縁取り。足もとは v = 0.605
    pub const CAT_WALK: u32 = 19;

    // ここから下は、果物と野菜 (`fruit`。k3 = 白い縁取りの太さ)
    /// 柑橘の輪切り。主な色は皮、2 つ目の色は実
    pub const CITRUS: u32 = 20;
    /// レモン 1 個 (両端がとがる。横向き)。k0 = 1 で、半分に切って切り口を下にしたもの
    pub const LEMON: u32 = 21;
    /// オレンジ 1 個 (へたと葉つき)
    pub const ORANGE: u32 = 22;
    /// りんご 1 個 (k0 = 1 で、右側にかじった跡)
    pub const APPLE: u32 = 23;
    /// つやのある丸い実。ぶどうの粒 (k0 = 1 で、上のくぼんだ、さくらんぼの実)
    pub const BERRY: u32 = 24;
    /// 葉 (付け根が u = -1、先が u = 1)。主な色は明るい側、2 つ目の色は暗い側
    pub const LEAF: u32 = 25;
    /// パイナップル 1 個
    pub const PINE: u32 = 26;
    /// 桃 1 個 (k0 = -1 で左の半分だけ、1 で右の半分だけ。k1 = 1 で葉なし)
    pub const PEACH: u32 = 27;
    /// 茎でつながった 2 つのさくらんぼ (葉つき)
    pub const CHERRIES: u32 = 28;
    /// にんじん 1 本 (葉が上、先が下)
    pub const CARROT: u32 = 29;
    /// 果汁のしずく (先が上)
    pub const DROP: u32 = 30;
    /// 花の形に切ったにんじん
    pub const PLUM: u32 = 31;

    /// 果物の形か（GPU では、別のパイプライン `fs_fruit` で描く）
    pub fn is_fruit(id: u32) -> bool {
        (CITRUS..=PLUM).contains(&id)
    }
}

/// 1 つの粒（位置・大きさは出力の画素）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    pub shape: u32,
    /// 中心
    pub at: [f32; 2],
    /// 画素 → 形の座標: u = m0 dx + m1 dy、v = m2 dx + m3 dy
    pub m: [f32; 4],
    /// 描く範囲 (中心からの横・縦の幅)
    pub half: [f32; 2],
    /// 主な色と 2 つ目の色 (グラデーションの下・縁など)
    pub c0: [f32; 3],
    pub c1: [f32; 3],
    pub alpha: f32,
    /// 縁のやわらかさ (形の座標。1 画素より細くしない)
    pub soft: f32,
    /// 形ごとの値
    pub k: [f32; 4],
    /// VR の絵での合わせ方
    pub fit: Fit,
}

/// 粒の、VR の絵（正距円筒）での合わせ方（`crate::wide`）。普通の動画では、どれも同じ
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// 高い所では横に広げる（見上げたときに同じ形に見える。小さな粒と窓）
    #[default]
    Squash,
    /// そのまま（画面からはみ出して広がる大きな窓とその縁取り、並んだ棒など）
    Plain,
}

/// 形の広がり (光・縁取りも含む。形の座標)
fn reach(shape_id: u32) -> [f32; 2] {
    use shape::*;
    match shape_id {
        HEART | STAR | PETAL | PAW | NOTE | NOTES | CAT => [1.35, 1.35],
        CAT_FACE => [1.75, 1.35],
        SNOW => [1.2, 1.2],
        RING | BUBBLE | DISC => [1.12, 1.12],
        BAR => [1.3, 1.3],
        CLOUD => [1.5, 1.2],
        PENLIGHT => [1.2, 1.2],
        CITRUS..=PLUM => [1.16, 1.16],
        _ => [1.0, 1.0],
    }
}

impl Sprite {
    /// 半径 `r` 画素、`rot` ラジアン（時計回り）の粒
    #[allow(clippy::too_many_arguments)]
    pub fn new(shape: u32, x: f32, y: f32, r: f32, rot: f32, c0: [f32; 3], c1: [f32; 3], alpha: f32) -> Sprite {
        Sprite::scaled(shape, x, y, r, r, rot, c0, c1, alpha)
    }

    /// 横 `rx`・縦 `ry` の大きさの違う粒 (負は裏返し)
    #[allow(clippy::too_many_arguments)]
    pub fn scaled(shape: u32, x: f32, y: f32, rx: f32, ry: f32, rot: f32, c0: [f32; 3], c1: [f32; 3], alpha: f32) -> Sprite {
        let lim = |v: f32| if v.abs() < 0.05 { 0.05f32.copysign(v) } else { v };
        let (rx, ry) = (lim(rx), lim(ry));
        let (s, c) = rot.sin_cos();
        let e = reach(shape);
        let (ex, ey) = (e[0] * rx.abs(), e[1] * ry.abs());
        let half = [(ex * c).abs() + (ey * s).abs(), (ex * s).abs() + (ey * c).abs()];
        let soft = 1.2 / rx.abs().min(ry.abs()).max(0.5);
        Sprite { shape, at: [x, y], m: [c / rx, s / rx, -s / ry, c / ry], half, c0, c1, alpha, soft, k: [0.0; 4], fit: Fit::Squash }
    }

    pub fn k(mut self, k: [f32; 4]) -> Sprite {
        self.k = k;
        self
    }

    /// 高い所でも横に広げない（`Fit::Plain`）
    pub fn plain(mut self) -> Sprite {
        self.fit = Fit::Plain;
        self
    }

    /// ぼかす (形の座標での縁の幅。手前の大きくぼけた花びらなど)
    pub fn blur(mut self, soft: f32) -> Sprite {
        let add = (soft - self.soft).max(0.0);
        self.half = [self.half[0] * (1.0 + add * 0.6), self.half[1] * (1.0 + add * 0.6)];
        self.soft = self.soft.max(soft);
        self
    }

    /// 原点のまわりに `rot` ラジアン回し、(x, y) だけ動かしたもの（文字ブロックの中心からの位置で決めた粒を、画面に置く）
    pub fn placed(&self, cos: f32, sin: f32, x: f32, y: f32) -> Sprite {
        let (ax, ay) = (self.at[0], self.at[1]);
        let m = self.m;
        let (hx, hy) = (self.half[0], self.half[1]);
        Sprite {
            at: [x + ax * cos - ay * sin, y + ax * sin + ay * cos],
            m: [m[0] * cos - m[1] * sin, m[0] * sin + m[1] * cos, m[2] * cos - m[3] * sin, m[2] * sin + m[3] * cos],
            half: if sin == 0.0 { self.half } else { [(hx * cos).abs() + (hy * sin).abs(), (hx * sin).abs() + (hy * cos).abs()] },
            ..*self
        }
    }

    /// 描く画素の範囲（x0, y0, x1, y1。画面 `w` x `h` の中。なければ None）
    pub fn bbox(&self, w: u32, h: u32) -> Option<[u32; 4]> {
        if self.alpha <= 0.002 || !(self.at[0].is_finite() && self.at[1].is_finite()) {
            return None;
        }
        let x0 = (self.at[0] - self.half[0] - 1.0).floor().max(0.0);
        let y0 = (self.at[1] - self.half[1] - 1.0).floor().max(0.0);
        let x1 = (self.at[0] + self.half[0] + 1.0).ceil().min(w as f32);
        let y1 = (self.at[1] + self.half[1] + 1.0).ceil().min(h as f32);
        (x0 < x1 && y0 < y1).then_some([x0 as u32, y0 as u32, x1 as u32, y1 as u32])
    }
}

// ---------------------------------------------------------------------------------------------
// 道具（GPU の `dc_` の付いた関数と同じ式）

/// 決まった乱数（0〜1）
pub fn rnd(a: u32, b: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B) ^ 0x2545_F491;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

#[inline]
pub fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [mix(a[0], b[0], t), mix(a[1], b[1], t), mix(a[2], b[2], t)]
}

#[inline]
pub(crate) fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// 点 (x, y) と線分 (ax, ay)-(bx, by) の距離
#[inline]
pub(crate) fn seg(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (px, py, dx, dy) = (x - ax, y - ay, bx - ax, by - ay);
    let h = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    len(px - dx * h, py - dy * h)
}

/// 太さの変わる線分 (r0 → r1)
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn cone(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, r0: f32, r1: f32) -> f32 {
    let (px, py, dx, dy) = (x - ax, y - ay, bx - ax, by - ay);
    let h = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    len(px - dx * h, py - dy * h) - mix(r0, r1, h)
}

/// だ円 (およその距離)
#[inline]
pub(crate) fn ellipse(x: f32, y: f32, rx: f32, ry: f32) -> f32 {
    let k0 = len(x / rx, y / ry);
    let k1 = len(x / (rx * rx), y / (ry * ry));
    if k1 <= 1e-6 { -rx.min(ry) } else { k0 * (k0 - 1.0) / k1 }
}

/// 回しただ円 (cs = cos、sn = sin)
#[inline]
#[allow(clippy::too_many_arguments)]
pub(crate) fn ellipse_r(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32, cs: f32, sn: f32) -> f32 {
    let (dx, dy) = (x - cx, y - cy);
    ellipse(dx * cs + dy * sn, -dx * sn + dy * cs, rx, ry)
}

/// なめらかな和
#[inline]
pub(crate) fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// 三角形
#[inline]
fn triangle(x: f32, y: f32, a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> f32 {
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let s = if area >= 0.0 { 1.0 } else { -1.0 };
    let side = |p: [f32; 2], q: [f32; 2]| s * ((q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]));
    let inside = side(a, b).min(side(b, c)).min(side(c, a));
    let d = seg(x, y, a[0], a[1], b[0], b[1]).min(seg(x, y, b[0], b[1], c[0], c[1])).min(seg(x, y, c[0], c[1], a[0], a[1]));
    if inside >= 0.0 { -d } else { d }
}

fn heart(u: f32, v: f32) -> f32 {
    // 左右対称。上の 2 つの丸と、下でつながる斜めの辺。角を少し丸める
    let (x, y) = (u.abs() * 0.64, 0.56 - v * 0.64);
    let d = if x + y > 1.0 {
        len(x - 0.25, y - 0.75) - 0.353_553_4
    } else {
        let m = 0.5 * (x + y).max(0.0);
        let a = x * x + (y - 1.0) * (y - 1.0);
        let b = (x - m) * (x - m) + (y - m) * (y - m);
        let s = if x >= y { 1.0 } else { -1.0 };
        a.min(b).sqrt() * s
    };
    (d - 0.035) / 0.64
}

fn star(u: f32, v: f32) -> f32 {
    let (k1x, k1y) = (0.809_017, -0.587_785_25);
    let (mut x, mut y) = (u.abs(), -v);
    let d = 2.0 * (k1x * x + k1y * y).max(0.0);
    (x, y) = (x - d * k1x, y - d * k1y);
    let d = 2.0 * (-k1x * x + k1y * y).max(0.0);
    (x, y) = (x + d * k1x, y - d * k1y);
    x = x.abs();
    let r = 0.86;
    y -= r;
    // 太めの星 (くぼみの浅さ 0.53)、角の丸み 0.13
    let (bx, by) = (0.53 * 0.587_785_25, 0.53 * 0.809_017 - 1.0);
    let h = ((x * bx + y * by) / (bx * bx + by * by)).clamp(0.0, r);
    let s = if y * bx - x * by >= 0.0 { 1.0 } else { -1.0 };
    len(x - bx * h, y - by * h) * s - 0.13
}

/// 桜の花びら (先が上で、切れ込みがある)
fn petal(u: f32, v: f32) -> f32 {
    let side = ellipse_r(u.abs(), v, 0.235, -0.04, 0.40, 0.92, 0.968, 0.25);
    side.min(ellipse(u, v - 0.07, 0.42, 0.85))
}

fn paw(u: f32, v: f32) -> f32 {
    let x = u.abs();
    let mut pad = ellipse(x, v - 0.34, 0.40, 0.36);
    pad = smin(pad, len(x - 0.27, v - 0.56) - 0.235, 0.18);
    let a = ellipse_r(x, v, 0.70, -0.04, 0.19, 0.265, 0.906, 0.423);
    let b = ellipse_r(x, v, 0.275, -0.50, 0.205, 0.30, 0.985, 0.174);
    pad.min(a).min(b)
}

fn cat(u: f32, v: f32) -> f32 {
    let x = u.abs();
    let head = ellipse(x, v - 0.17, 0.92, 0.72);
    let ear = triangle(x, v, [0.80, 0.02], [0.70, -0.80], [0.20, -0.40]) - 0.09;
    smin(head, ear, 0.10)
}

fn note(u: f32, v: f32) -> f32 {
    let head = ellipse_r(u, v, -0.30, 0.62, 0.36, 0.26, 0.927, -0.375);
    let stem = seg(u, v, 0.02, 0.52, 0.02, -0.82) - 0.055;
    let f1 = cone(u, v, 0.03, -0.80, 0.24, -0.46, 0.07, 0.11);
    let f2 = cone(u, v, 0.24, -0.46, 0.46, -0.18, 0.11, 0.075);
    let f3 = cone(u, v, 0.46, -0.18, 0.40, 0.14, 0.075, 0.03);
    head.min(stem).min(smin(smin(f1, f2, 0.08), f3, 0.06))
}

fn notes(u: f32, v: f32) -> f32 {
    let a = ellipse_r(u, v, -0.62, 0.62, 0.30, 0.225, 0.927, -0.375);
    let b = ellipse_r(u, v, 0.44, 0.46, 0.30, 0.225, 0.927, -0.375);
    let s1 = seg(u, v, -0.36, 0.54, -0.36, -0.56) - 0.05;
    let s2 = seg(u, v, 0.70, 0.38, 0.70, -0.74) - 0.05;
    let beam = seg(u, v, -0.36, -0.54, 0.70, -0.72) - 0.115;
    a.min(b).min(s1).min(s2).min(beam)
}

/// 雪の結晶。`t` で枝の形を変える。`g` は線の太さの倍率
fn snow(u: f32, v: f32, t: f32, g: f32) -> f32 {
    use std::f32::consts::FRAC_PI_3;
    let r = len(u, v);
    let a = v.atan2(u);
    let q = a - (a / FRAC_PI_3).round() * FRAC_PI_3;
    let (x, y) = (r * q.cos(), (r * q.sin()).abs());
    let arm = seg(x, y, 0.0, 0.0, 0.95, 0.0) - 0.034 * g;
    let l1 = 0.20 + 0.12 * t;
    let l2 = 0.30 - 0.10 * t;
    let b1 = seg(x, y, 0.34, 0.0, 0.34 + l1 * 0.5, l1 * 0.866) - 0.028 * g;
    let b2 = seg(x, y, 0.58, 0.0, 0.58 + l2 * 0.5, l2 * 0.866) - 0.026 * g;
    let b3 = seg(x, y, 0.78, 0.0, 0.85, 0.12) - 0.022 * g;
    let hex = ((x * 0.866 + y * 0.5).max(x * 0.5 + y * 0.866 - 0.02) - 0.17).abs() - 0.022 * g;
    arm.min(b1).min(b2).min(b3).min(hex)
}

fn cloud(u: f32, v: f32) -> f32 {
    let base = (len((u.abs() - 0.62).max(0.0), v - 0.38)) - 0.36;
    let a = len(u + 0.52, v - 0.10) - 0.42;
    let b = len(u - 0.05, v + 0.16) - 0.60;
    let c = len(u - 0.66, v - 0.12) - 0.38;
    smin(smin(smin(a, b, 0.12), c, 0.12), base, 0.12)
}

/// 形の内側が負の距離 (形の座標)
pub fn sdf(shape_id: u32, u: f32, v: f32, k: &[f32; 4]) -> f32 {
    use shape::*;
    match shape_id {
        STAR => star(u, v),
        HEART => heart(u, v),
        PETAL => petal(u, v),
        PAW => paw(u, v),
        NOTE => note(u, v),
        NOTES => notes(u, v),
        SNOW => snow(u, v, k[0], if k[1] > 0.0 { k[1] } else { 1.0 }),
        CAT => cat(u, v),
        CLOUD => cloud(u, v),
        LEMON | APPLE | PEACH => crate::fruit::sdf(shape_id, u, v),
        BAR => {
            // k0 = 高さ / 幅。u は幅、v は高さが 1
            let (qx, qy) = (u.abs() - (1.0 - k[1]), (v.abs() - 1.0) * k[0] + k[1]);
            len(qx.max(0.0), qy.max(0.0)) + qx.max(qy).min(0.0) - k[1]
        }
        _ => len(u, v) - 1.0,
    }
}

/// 縁のやわらかさ `soft` の中で 0 → 1
#[inline]
pub fn cover(d: f32, soft: f32) -> f32 {
    smooth(0.5, -0.5, d / soft.max(1e-4))
}

/// 薄い膜の虹色 (0〜1 でひとまわり)
#[inline]
pub fn film(t: f32) -> [f32; 3] {
    let f = |o: f32| 0.5 + 0.5 * (std::f32::consts::TAU * (t + o)).cos();
    [f(0.0), f(0.67), f(0.33)]
}

/// 歩く猫の足 1 本までの距離（`x` = 付け根、`f` = 位相）
fn cat_leg(u: f32, v: f32, x: f32, f: f32, bob: f32) -> f32 {
    let q = f - f.floor();
    // 前半は地面に付いて後ろへ、後半は持ち上げて前へ
    let k = ((q - 0.6) / 0.4).clamp(0.0, 1.0);
    let fx = if q < 0.6 { mix(0.13, -0.13, q / 0.6) } else { mix(-0.13, 0.13, k * k * (3.0 - 2.0 * k)) };
    let fy = -0.09 * (k * std::f32::consts::PI).sin();
    let (hy, ex, ey) = (-0.36 + bob, x + fx, -0.045 + fy);
    let (kx, ky) = ((x + ex) * 0.5 + 0.03, (hy + ey) * 0.5);
    let a = seg(u, v, x, hy, kx, ky) - 0.076;
    let b = seg(u, v, kx, ky, ex, ey) - 0.057;
    a.min(b).min(len((u - ex - 0.018) / 1.25, v - ey - 0.004) - 0.052)
}
fn cat_ear(a: f32, b: f32, s: f32) -> f32 {
    let (x, y) = (a * s - 0.125, b + 0.17);
    let (p, q) = (x * 0.955_336 + y * 0.295_52, -x * 0.295_52 + y * 0.955_336);
    (p.abs() * 0.92 - (q + 0.15) * 0.4).max(q - 0.035) - 0.03
}

/// 横向きに歩く猫（GPU の `dc_cat_walk` と同じ式）。体の長さを 1 とし、足もとが v = 0
fn cat_walk(u: f32, v: f32, soft: f32, line: [f32; 3], k: [f32; 4]) -> [f32; 4] {
    use std::f32::consts::TAU;
    let (u, v) = (u * 1.12, v * 0.86 - 0.52);
    let (ph, blink) = (k[0], k[1]);
    let bob = 0.018 * (ph * 2.0 * TAU).sin();
    let far = cat_leg(u, v, -0.27, ph + 0.5, bob).min(cat_leg(u, v, 0.24, ph, bob));
    let near = cat_leg(u, v, -0.33, ph, bob).min(cat_leg(u, v, 0.30, ph + 0.5, bob));
    let h = ((u + 0.3) / 0.58).clamp(0.0, 1.0);
    let body = seg(u, v, -0.30, -0.47 + bob, 0.28, -0.49 + bob) - mix(0.165, 0.15, h);
    // しっぽ
    let sw = 0.1 * (ph * TAU).sin();
    let tail = |t: f32| (-0.42 - 0.3 * t + 0.16 * t * t + sw * t * t, -0.53 + bob - 0.62 * t + 0.08 * (t * 6.0 - ph * TAU).sin() * t);
    let mut td = 9.0f32;
    for i in 0..8 {
        let (a, b) = (tail(i as f32 / 8.0), tail((i + 1) as f32 / 8.0));
        td = td.min(seg(u, v, a.0, a.1, b.0, b.1) - mix(0.05, 0.042, i as f32 / 8.0));
    }
    let (a, b) = (u - 0.52, v + 0.74 - bob * 0.6);
    let head = len(a / 1.12, b) - 0.215;
    let (e1, e2) = (cat_ear(a, b, 1.0), cat_ear(a, b, -1.0));
    let ears = e1.min(e2);
    let all = smin(smin(smin(body, near, 0.07), head, 0.05), td, 0.05).min(smin(ears, head, 0.02));
    let d = all.min(far);
    let aa = (soft * 0.55).max(0.003);
    let cover = smooth(0.03 + aa, 0.03 - aa, d);
    if cover <= 0.0 {
        return [0.0; 4];
    }
    let mut c = mix3([1.0, 0.985, 0.955], [1.0, 0.90, 0.82], smooth(-0.6, -0.1, v));
    if all > 0.0 {
        c = c.map(|v| v * 0.86);
    }
    // 背中のしま・耳の中
    if body < 0.0 && head > 0.03 {
        c = mix3(c, [1.0, 0.76, 0.50], smooth(0.35, 0.6, ((u + 0.05) * 11.0).sin()) * smooth(-0.47, -0.56, v - bob));
    }
    if head > -0.02 {
        c = mix3(c, [1.0, 0.68, 0.75], 0.95 * smooth(-0.034 + aa, -0.034 - aa, ears));
    }
    if head < 0.0 {
        for (ex, w, ck) in [(-0.045, 1.0, 0.035), (0.125, 0.92, -0.03)] {
            let e = len((a - ex) / (0.026 * w), b / (0.04 * (1.0 - blink * 0.9))) - 1.0;
            c = mix3(c, [0.27, 0.18, 0.20], smooth(0.14, -0.14, e));
            let g = len((a - ex + 0.008) / 0.009, (b + 0.014) / 0.011) - 1.0;
            c = mix3(c, [1.0; 3], smooth(0.25, -0.25, g) * (1.0 - blink));
            c = mix3(c, [1.0, 0.66, 0.70], 0.75 * smooth(1.0, 0.5, len((a - ex + ck) / 0.045, (b - 0.066) / 0.026)));
        }
        c = mix3(c, [0.96, 0.50, 0.56], smooth(0.15, -0.15, len((a - 0.045) / 0.017, (b - 0.047) / 0.012) - 1.0));
        if b > 0.062 {
            let m = (len(a - 0.026, b - 0.062) - 0.019).abs().min((len(a - 0.064, b - 0.062) - 0.019).abs());
            c = mix3(c, [0.50, 0.30, 0.32], smooth(0.0085, 0.003, m));
        }
    }
    let c = mix3(c, line, smooth(-aa, aa, d));
    [c[0] * cover, c[1] * cover, c[2] * cover, cover]
}

/// 粒の 1 画素 (プリマルチプライド)。(x, y) は画素の中心
#[inline]
pub fn sprite_px(s: &Sprite, x: f32, y: f32) -> [f32; 4] {
    if s.shape == shape::CAT_WALK {
        let (dx, dy) = (x - s.at[0], y - s.at[1]);
        return cat_walk(s.m[0] * dx + s.m[1] * dy, s.m[2] * dx + s.m[3] * dy, s.soft, s.c0, s.k).map(|v| v * s.alpha);
    }
    use shape::*;
    let (dx, dy) = (x - s.at[0], y - s.at[1]);
    let (u, v) = (s.m[0] * dx + s.m[1] * dy, s.m[2] * dx + s.m[3] * dy);
    if is_fruit(s.shape) {
        return crate::fruit::px(s.shape, u, v, s.soft, s.c0, s.c1, s.k).map(|c| c * s.alpha);
    }
    let r = len(u, v);
    let (mut c, mut a);
    match s.shape {
        GLOW => {
            let g = (1.0 - r * r).max(0.0);
            a = g * g * g;
            c = mix3(s.c1, s.c0, a);
        }
        SPARK => {
            // 細い 4 本の光と、中心の丸い光
            let (p, q) = (u.abs(), v.abs());
            let arm = |a: f32, b: f32| ((1.0 - a).max(0.0)).powi(2) * (-b * 26.0 / (1.05 - a).max(0.05)).exp();
            let body = (1.0 - (p.sqrt() + q.sqrt()) * 1.12).max(0.0);
            let core = (-r * r * 60.0).exp();
            let halo = (1.0 - r * 1.6).max(0.0).powi(3) * 0.45;
            let l = (arm(p, q) + arm(q, p)) * 0.9 + body * 1.6 + core;
            a = (l + halo).min(1.0);
            c = mix3(s.c0, [1.0; 3], (l * 0.9).min(1.0));
        }
        RING => {
            let w = s.k[0].max(0.004);
            let d = (r - 0.92).abs();
            a = (-(d / w) * (d / w)).exp() * smooth(1.1, 1.0, r);
            c = mix3(s.c1, s.c0, a);
        }
        STREAK => {
            // 頭 (u = 1) から尾 (u = -1) へ細く、うすく
            let t = (0.5 - u * 0.5).clamp(0.0, 1.0);
            let w = (mix(0.95, 0.04, t.powf(0.55)) * smooth(-0.004, 0.07, t).sqrt()).max(0.012);
            let g = (1.0 - (v / w).abs()).max(0.0);
            let fade = (1.0 - t).powf(1.6) * smooth(1.0, 0.985, u);
            a = (g * g * fade * 1.15).min(1.0);
            c = mix3(s.c0, s.c1, t.powf(0.6));
            c = mix3(c, [1.0; 3], (g.powi(6) * (1.0 - t).powi(2)).min(1.0));
        }
        BUBBLE => {
            let e = cover(r - 1.0, s.soft);
            // 縁ほど濃い膜の色。向きと時刻で流れる
            let rim = r.min(1.0).powi(5);
            let swirl = 0.16 * (u * 3.1 + s.k[0] * 5.0).sin() + 0.14 * (v * 2.7 - s.k[0] * 4.0 + u).sin();
            let f = film(r * 0.95 + swirl + s.k[0]);
            c = mix3(f, s.c0, 0.42);
            a = (0.07 + 0.62 * rim) * e;
            // 縁の細い線
            let line = smooth(0.07, 0.0, (r - 0.965).abs());
            c = mix3(c, [1.0; 3], line * 0.55);
            a = a.max(line * 0.72 * e);
            // 窓の映り込み (左上の大きな光と、右下の小さな光)
            let h1 = smooth(0.13, 0.0, ellipse_r(u, v, -0.46, -0.50, 0.30, 0.15, 0.731, -0.682).max(0.0)) * 0.9;
            let h2 = smooth(0.16, 0.0, (len(u, v) - 0.80).abs() * 1.6 + (0.55 - (u * 0.62 + v * 0.785)).max(0.0) * 1.6) * 0.55;
            let h = h1.max(h2) * e;
            c = mix3(c, [1.0; 3], h);
            a = a + (1.0 - a) * h;
        }
        PENLIGHT => {
            // 白い芯・色の付いた棒・まわりの光
            let w = s.k[0].max(0.01);
            let asp = s.m[0].hypot(s.m[1]) / s.m[2].hypot(s.m[3]).max(1e-6);
            let (px, py) = (u, v * asp);
            let top = asp * 0.84;
            let d = seg(px, py, 0.0, -top, 0.0, asp * 0.84) - w;
            let halo = (-d.max(0.0) / (w * 2.4)).exp() * smooth(1.18, 0.55, u.abs()) * smooth(1.18, 0.72, v.abs());
            let body = cover(d, s.soft.max(w * 0.4));
            let core = cover(d + w * 0.55, w * 0.8);
            c = mix3(s.c0, s.c1, core);
            a = (halo * 0.42 + body).min(1.0) * smooth(0.98, 0.30, v);
        }
        BURST => return burst(s, u, v, r),
        CAT_FACE => return cat_face(s, u, v),
        CLOUD => {
            let d = cloud(u, v);
            a = cover(d, s.soft.max(0.03));
            let shade = smooth(-0.3, 0.75, v + 0.16 * (u * 5.0).sin());
            c = mix3(s.c0, s.c1, shade);
        }
        SNOW => {
            let d = sdf(SNOW, u, v, &s.k);
            let halo = (-d.max(0.0) * 13.0).exp() * smooth(1.18, 0.8, r) * 0.42;
            let body = cover(d, s.soft);
            c = mix3(s.c1, s.c0, body.max(1.0 - r));
            a = body + (1.0 - body) * halo;
        }
        _ => {
            // 塗りつぶした形: 上下のグラデーション・つや・縁取り (k0 = 太さ、k1 = 光のにじみ、k2 = つやの強さ、k3 = 1 なら縁取りだけ)
            let d = sdf(s.shape, u, v, &s.k);
            let body = cover(d, s.soft);
            c = mix3(s.c0, s.c1, smooth(-0.9, 0.95, v));
            // つや: 左上の楕円と、内側の縁の明るさ
            let g = s.k[2];
            if g > 0.0 {
                let hl = match s.shape {
                    HEART => ellipse_r(u, v, -0.44, -0.46, 0.27, 0.15, 0.80, -0.60),
                    STAR => ellipse_r(u, v, -0.17, -0.36, 0.13, 0.24, 0.92, 0.39),
                    _ => ellipse_r(u, v, -0.3, -0.3, 0.2, 0.12, 0.8, -0.6),
                };
                let gl = smooth(0.05 + s.soft, -0.05, hl) * g;
                c = mix3(c, [1.0; 3], gl);
                let inner = smooth(-0.22, 0.0, d) * 0.28 * g;
                c = mix3(c, [1.0; 3], inner);
            }
            if s.shape == PETAL {
                // 花びらの筋と、根元の濃い色
                let vein = smooth(0.10, 0.0, (u.abs() - 0.16 * (1.0 - v)).abs()) * 0.10 + smooth(0.06, 0.0, u.abs()) * 0.12;
                c = mix3(c, s.c1, vein * smooth(-0.7, 0.4, v));
            }
            a = body;
            let plain = s.shape == BAR;
            let ow = if plain { 0.0 } else { s.k[0] };
            if ow > 0.0 {
                let o = cover(d - ow, s.soft);
                if s.k[3] > 0.0 {
                    // 縁取りだけ (中は透ける。色は c0・c1)。窓の縁と 1 画素重ねて、後ろの絵が細く見えないように
                    let one = 1.2 * s.m[0].hypot(s.m[1]).max(s.m[2].hypot(s.m[3]));
                    a = o * (1.0 - cover(d + one, one));
                } else {
                    c = mix3([1.0; 3], c, if o > 0.0 { body } else { 1.0 });
                    a = o;
                }
            }
            let gw = if plain { 0.0 } else { s.k[1] };
            if gw > 0.0 {
                let inside = if s.k[3] > 0.0 { 1.0 - body } else { 1.0 };
                let h = (-(d - ow).max(0.0) / gw).exp() * smooth(1.36, 0.80, r) * 0.62 * inside;
                let col = mix3(s.c0, [1.0; 3], 0.25);
                c = mix3(col, c, if a > 0.0 { a / (a + (1.0 - a) * h).max(1e-4) } else { 0.0 });
                a += (1.0 - a) * h;
            }
        }
    }
    a *= s.alpha;
    for k in c.iter_mut() {
        *k *= a;
    }
    [c[0], c[1], c[2], a]
}

/// 花火の 1 発: 筋ごとに、頭の光る点と、後ろに引く尾。`k0` = 進み (0〜1)、`k1` = 種、`k2` = 筋の数
fn burst(s: &Sprite, u: f32, v: f32, r: f32) -> [f32; 4] {
    use std::f32::consts::TAU;
    let (t, seed, n) = (s.k[0], s.k[1] as u32, s.k[2].max(6.0));
    let thin = if s.k[3] > 0.0 { s.k[3] } else { 1.0 };
    let mut light = 0.0f32;
    let mut white = 0.0f32;
    let mut inner = 0.0f32;
    // 外の輪・内の輪
    for ring in 0..2u32 {
        let (cnt, far) = if ring == 0 { (n, 0.93) } else { ((n * 0.6).floor(), 0.55) };
        // 重力で少し下がる
        let vy = v - 0.10 * t * t;
        let a = vy.atan2(u) / TAU + 0.5 + ring as f32 * 0.03;
        let i0 = (a * cnt).floor();
        for o in -1..=1 {
            let i = (i0 + o as f32).rem_euclid(cnt);
            let id = i as u32 + ring * 100;
            let ang = ((i + 0.5 + 0.55 * (rnd(seed + 7, id) - 0.5)) / cnt - 0.5 - ring as f32 * 0.03) * TAU;
            let (dx, dy) = (ang.cos(), ang.sin());
            let along = u * dx + vy * dy;
            let side = (-u * dy + vy * dx).abs();
            let e = 1.0 - (1.0 - t).powi(3);
            let head = far * (0.80 + 0.20 * rnd(seed + 13, id)) * e;
            let tail = head * mix(0.15, 0.72, smooth(0.0, 0.75, t));
            if along < tail - 0.03 || along > head + 0.10 {
                continue;
            }
            let q = ((along - tail) / (head - tail).max(1e-3)).clamp(0.0, 1.0);
            let w = mix(0.005, 0.0165, q) * thin;
            let tw = 0.65 + 0.35 * (t * 60.0 + rnd(seed + 17, id) * TAU).sin();
            let l = (-(side / w) * (side / w)).exp() * q * q * mix(1.0, tw, smooth(0.45, 0.8, t)) * smooth(0.028 * thin, 0.0, along - head);
            let hd = len(along - head, side);
            let h = (-(hd / (0.026 * thin)) * (hd / (0.026 * thin))).exp();
            light += l * 0.9 + h * 1.2;
            white += h + l * q * 0.35;
            if ring == 1 {
                inner = inner.max(l + h);
            }
        }
    }
    // 芯の光は小さく、数コマかけて明るくする（大きな花火でも、画面全体が急に光らないように）
    let on = smooth(0.0, 0.10, t);
    let flash = (-r * r * mix(26.0, 80.0, smooth(0.0, 0.3, t))).exp() * (1.0 - t * 4.0).max(0.0) * on;
    let halo = (1.0 - r).max(0.0).powi(2) * 0.30 * (1.0 - t).max(0.0) * on;
    let a = (light + flash + halo).min(1.0) * (1.0 - smooth(0.72, 1.0, t)) * s.alpha;
    let mut c = mix3(s.c0, s.c1, inner.min(1.0));
    c = mix3(c, [1.0; 3], (white * 0.7 + flash).min(1.0));
    [c[0] * a, c[1] * a, c[2] * a, a]
}

/// 猫の顔: 目 (まばたき)・鼻・口・ひげ・ほお・耳の中。`c0` = 線の色、`c1` = 耳とほおの色
fn cat_face(s: &Sprite, u: f32, v: f32) -> [f32; 4] {
    let x = u.abs();
    let soft = s.soft;
    let mut out = [0f32; 4];
    let mut put = |c: [f32; 3], a: f32| {
        let inv = 1.0 - a;
        out = [c[0] * a + out[0] * inv, c[1] * a + out[1] * inv, c[2] * a + out[2] * inv, a + out[3] * inv];
    };
    // 耳の中
    let ear = triangle(x, v, [0.72, -0.14], [0.665, -0.62], [0.36, -0.39]) - 0.05;
    put(s.c1, cover(ear, soft) * 0.92);
    // ほお
    let cheek = len((x - 0.60) / 1.25, v - 0.36);
    put(s.c1, smooth(0.17, 0.03, cheek) * 0.75);
    let blink = s.k[0].clamp(0.0, 1.0);
    // 目: 開いているときは縦長の丸 (光の点つき)、閉じると「^」の弧
    let open = cover(ellipse(x - 0.37, v - 0.13, 0.095, 0.125 * (1.0 - blink).max(0.08)), soft) * smooth(0.95, 0.6, blink);
    put(s.c0, open);
    // 左右の目の光（近いほうまでの距離）
    let shine = len(u - 0.34, v - 0.085).min(len(u + 0.40, v - 0.085));
    put([1.0; 3], cover(shine - 0.034, soft) * smooth(0.5, 0.2, blink) * open);
    let (ax, ay) = (x - 0.37, v - 0.20);
    let arc = (len(ax, ay) - 0.125).abs() - 0.026;
    put(s.c0, cover(arc.max(ay + 0.02), soft) * smooth(0.6, 0.95, blink));
    // 鼻と口 (ω)
    put(s.c1, cover(ellipse(x, v - 0.285, 0.055, 0.038), soft));
    let m = ((len(x - 0.083, v - 0.335) - 0.083).abs() - 0.021).max(0.335 - v);
    put(s.c0, cover(m, soft));
    // ひげ (顔の外へ)
    let w = seg(x, v, 0.80, 0.27, 1.22, 0.20).min(seg(x, v, 0.79, 0.38, 1.24, 0.41)) - 0.018;
    put(s.c0, cover(w, soft) * 0.95);
    out.map(|k| k * s.alpha)
}

/// SDR の色を、タイムラインの色の信号の値に直す（SDR の BT.709 のタイムラインでは何もしない）。GPU の `dc_tone` と同じ
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone(Option<[f32; 16]>);

impl Tone {
    pub fn of(t: crate::hdr::Target) -> Tone {
        Tone(crate::fx::from_sdr(t))
    }

    /// ストレートの色
    #[inline]
    pub fn rgb(&self, c: [f32; 3]) -> [f32; 3] {
        match &self.0 {
            None => c,
            Some(p) => crate::fx::timeline_color(crate::fx::OP_FROM_SDR, p, c),
        }
    }

    /// プリマルチプライドの色
    #[inline]
    pub fn px(&self, c: [f32; 4]) -> [f32; 4] {
        if self.0.is_none() || c[3] <= 0.0 {
            return c;
        }
        let o = self.rgb([c[0] / c[3], c[1] / c[3], c[2] / c[3]]);
        [o[0] * c[3], o[1] * c[3], o[2] * c[3], c[3]]
    }

    /// GPU に渡す値: 行列の 3 行と、伝達関数の番号（0 = 何もしない、1 = PQ、2 = HLG、3 = SDR の曲線のまま原色だけ）
    pub(crate) fn uniform(&self) -> [[f32; 4]; 3] {
        let Some(p) = &self.0 else { return [[0.0; 4]; 3] };
        let kind = if p[0] == 0.0 { 3.0 } else { p[0] };
        [[p[4], p[5], p[6], kind], [p[8], p[9], p[10], 0.0], [p[12], p[13], p[14], 0.0]]
    }
}

/// 粒を順に上に重ねる（`dst` は `w` x `h` のプリマルチプライド）。`region` は見える範囲（`Layer::region` と同じ割合）
pub fn draw(dst: &mut [f32], w: u32, h: u32, list: &[Sprite], tone: &Tone, region: Option<[f32; 4]>) {
    use rayon::prelude::*;
    let clip = region.map_or([0, 0, w, h], |r| {
        let f = |v: f32, n: u32| (v.clamp(0.0, 1.0) as f64 * n as f64).round() as u32;
        [f(r[0], w), f(r[1], h), f(r[2], w), f(r[3], h)]
    });
    let boxes: Vec<(&Sprite, [u32; 4])> = list
        .iter()
        .filter_map(|s| {
            let b = s.bbox(w, h)?;
            let b = [b[0].max(clip[0]), b[1].max(clip[1]), b[2].min(clip[2]), b[3].min(clip[3])];
            (b[0] < b[2] && b[1] < b[3]).then_some((s, b))
        })
        .collect();
    if boxes.is_empty() {
        return;
    }
    // 行の帯ごとに、掛かる粒を順に重ねる（小さな粒がたくさんあるので、粒ごとに分けるより速い）
    const ROWS: usize = 16;
    let row = w as usize * 4;
    dst.par_chunks_mut(row * ROWS).enumerate().for_each(|(i, band)| {
        let (y0, y1) = ((i * ROWS) as u32, (i * ROWS + band.len() / row) as u32);
        for (s, b) in &boxes {
            for y in b[1].max(y0)..b[3].min(y1) {
                let line = &mut band[(y - y0) as usize * row..][..row];
                for x in b[0]..b[2] {
                    let c = sprite_px(s, x as f32 + 0.5, y as f32 + 0.5);
                    if c[3] <= 0.0 {
                        continue;
                    }
                    let c = tone.px(c);
                    let d = &mut line[x as usize * 4..][..4];
                    let inv = 1.0 - c[3];
                    for k in 0..4 {
                        d[k] = c[k] + d[k] * inv;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: std::ops::RangeInclusive<u32> = 0..=shape::PLUM;

    fn one(shape: u32) -> Sprite {
        let k = match shape {
            shape::BAR => [2.0, 0.3, 0.0, 0.0],
            shape::BURST => [0.4, 3.0, 20.0, 0.0],
            shape::PENLIGHT => [0.12, 0.0, 0.0, 0.0],
            _ => [0.1, 0.1, 0.5, 0.0],
        };
        Sprite::new(shape, 40.0, 40.0, 24.0, 0.3, [1.0, 0.6, 0.8], [0.9, 0.3, 0.5], 1.0).k(k)
    }

    /// どの形も、色が正しいプリマルチプライドの値（0〜不透明度）で、何かが描かれ、描く範囲の外には何もない
    #[test]
    fn shapes_are_valid_and_bounded() {
        for id in ALL {
            let s = one(id);
            let b = s.bbox(80, 80).unwrap();
            let mut seen = 0.0f32;
            for y in 0..80u32 {
                for x in 0..80u32 {
                    let c = sprite_px(&s, x as f32 + 0.5, y as f32 + 0.5);
                    assert!(c.iter().all(|v| v.is_finite()), "{id} ({x}, {y}): {c:?}");
                    assert!((0.0..=1.0001).contains(&c[3]) && c[..3].iter().all(|v| (-1e-4..=c[3] + 1e-4).contains(v)), "{id} ({x}, {y}): {c:?}");
                    seen = seen.max(c[3]);
                    let inside = x >= b[0] && x < b[2] && y >= b[1] && y < b[3];
                    assert!(inside || c[3] < 0.02, "{id} が範囲の外 ({x}, {y}) にある: {c:?}");
                }
            }
            assert!(seen > 0.3, "{id}: {seen}");
        }
    }

    /// 半分に切ったレモン: 描く範囲に収まり、下の切り口に白いわたと実が見え、上は皮
    #[test]
    fn half_lemon_shows_its_cut() {
        let c = crate::fruit::paint::LEMON;
        let s = Sprite::new(shape::LEMON, 100.0, 100.0, 80.0, 0.0, c[0], c[1], 1.0).k([1.0, 0.0, 0.0, 0.07]);
        let b = s.bbox(200, 200).unwrap();
        let at = |x: u32, y: u32| sprite_px(&s, x as f32 + 0.5, y as f32 + 0.5);
        for (x, y) in (0..200).flat_map(|y| (0..200).map(move |x| (x, y))) {
            let (p, inside) = (at(x, y), x >= b[0] && x < b[2] && y >= b[1] && y < b[3]);
            assert!(p.iter().all(|v| (-1e-4..=1.03).contains(v)) && (inside || p[3] < 0.02), "({x}, {y}): {p:?}");
        }
        // 目で見るとき: 半分のレモンと、レモン・オレンジの輪切りを並べた絵を書き出す（LTV_LEMON_SCALE = 大きさの倍率）
        if let Some(f) = std::env::var_os("LTV_LEMON_DUMP") {
            let (l, o) = (crate::fruit::paint::LEMON_CUT, crate::fruit::paint::ORANGE_CUT);
            let z = std::env::var("LTV_LEMON_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
            let one = |shape: u32, x: f32, c: &[[f32; 3]; 2]| Sprite::new(shape, x * z, 190.0 * z, 160.0 * z, 0.0, c[0], c[1], 1.0);
            let all = [one(shape::LEMON, 180.0, &c).k([1.0, 0.0, 0.0, 0.07]), one(shape::CITRUS, 520.0, &l), one(shape::CITRUS, 860.0, &o)];
            let (w, h) = ((1040.0 * z) as u32, (380.0 * z) as u32);
            let mut px = format!("P6 {w} {h} 255\n").into_bytes();
            for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x as f32 + 0.5, y as f32 + 0.5))) {
                let c = all.iter().fold([0.65f32, 0.9, 0.8, 1.0], |b, s| {
                    let p = sprite_px(s, x, y);
                    std::array::from_fn(|k| b[k] * (1.0 - p[3]) + p[k])
                });
                px.extend(c[..3].iter().map(|v| (v * 255.0) as u8));
            }
            std::fs::write(f, px).unwrap();
        }
        // 青の強さ: わた（クリーム色） > 実 > 皮
        let (pith, pulp, rind) = (at(100, 121), at(100, 97), at(110, 70));
        assert!(pith[2] > pulp[2] + 0.1 && pulp[2] > rind[2] + 0.05, "{pith:?} {pulp:?} {rind:?}");
    }

    /// パイナップルの皮の溝は、大きく描いてもくっきり（縁が 3 画素ほどで変わる）
    #[test]
    fn pineapple_grooves_stay_sharp() {
        let c = crate::fruit::paint::PINE;
        for r in [200.0f32, 800.0, 1600.0] {
            let s = Sprite::new(shape::PINE, 0.0, 0.0, r, 0.0, c[0], c[1], 1.0);
            let line: Vec<f32> = (0..(0.7 * r) as i32).map(|i| sprite_px(&s, i as f32 - 0.35 * r, 0.32 * r + 0.4)[0]).collect();
            let step = line.windows(4).map(|w| (w[0] - w[3]).abs()).fold(0.0, f32::max);
            assert!(step > 0.20, "半径 {r}: {step}");
        }
    }

    /// 動かした粒は、動かす前の粒の同じ所と同じ色
    #[test]
    fn placed_moves_the_picture() {
        for id in ALL {
            let s = Sprite { at: [5.0, -3.0], ..one(id) };
            let (sn, cs) = 0.7f32.sin_cos();
            let t = s.placed(cs, sn, 50.0, 30.0);
            for (x, y) in [(4.0f32, 2.0f32), (-10.0, 6.0), (12.0, -9.0)] {
                let a = sprite_px(&s, x, y);
                let b = sprite_px(&t, 50.0 + x * cs - y * sn, 30.0 + x * sn + y * cs);
                assert!((0..4).all(|k| (a[k] - b[k]).abs() < 2e-3), "{id}: {a:?} {b:?}");
            }
        }
    }

    /// SDR のタイムラインでは色をそのまま使い、HDR では白が SDR の白の基準になる
    #[test]
    fn tone_puts_white_on_reference() {
        use lemonteavideo_core::ColorSpace;
        let of = |c| Tone::of(crate::hdr::Target::of(c));
        assert_eq!(of(ColorSpace::Bt709).px([0.4, 0.3, 0.2, 0.5]), [0.4, 0.3, 0.2, 0.5]);
        for c in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg] {
            let w = crate::hdr::Target::of(c).white_signal();
            let o = of(c).px([0.5, 0.5, 0.5, 0.5]);
            assert!(o[..3].iter().all(|v| (v - w * 0.5).abs() < 2e-3) && o[3] == 0.5, "{c:?}: {o:?} 白 {w}");
        }
    }
}

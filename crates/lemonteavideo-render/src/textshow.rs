//! 文字の出し方・消し方（`text_show`。core の `effects::TEXT_SHOWS`）: 星くず・流れ星・光でなぞる・ぷるん・花びら・にじみ・きらめき・
//! ネオン・水面・シャボン玉・音符・線から・グリッチ・折り紙・歩く猫・手書き・タイプライターと、果物と野菜の 8 種。タイトルや曲名の登場と退場。
//!
//! まとまり（1 文字 / 単語 / 行）ごとの置き方（`Look`）と、字の画像の変え方（`Ink`）、上と下に重ねる粒（`decor::Sprite`）を、進み具合から決める。
//! - 登場: t = 0（何もない）→ 1（いつもの字）。退場: t = 0（いつもの字）→ 1（何もない）
//! - 位置は文字ブロックの中心からの画素、`s` は文字の大きさ（画素）
//! - 字の画像を変えるのは CPU で、CPU と GPU の合成が同じ画像を使う（`compose::text_unit_draws`）。粒は `decor` の式
//! - 輪郭・粒の行き先は、描いた字の濃さから求める（`GlyphMap`。フォントの形によらず、縦書き・表示比率でも同じ）
//! - 文字だけを描き、下の映像は読まない（色拡張がオフでも使える）

use crate::fruit::paint;
use crate::decor::{Sprite, Tone, film, mix, mix3, rnd, shape, smooth};
use crate::text::RgbaImage;
use lemonteavideo_core::effects::{EffectKind, TEXT_SHOWS, VideoEffect};
use rayon::prelude::*;
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Stardust,
    ShootingStar,
    Trace,
    Jelly,
    Petals,
    Ink,
    Glint,
    Neon,
    Water,
    Bubbles,
    Notes,
    Line,
    Glitch,
    Origami,
    WalkingCat,
    Write,
    Typewriter,
    Lemon,
    Orange,
    Apple,
    Grapes,
    Pineapple,
    Peach,
    Cherries,
    Carrot,
}

/// 種類（`TEXT_SHOWS` と同じ並び）
const STYLES: [Style; 25] = [
    Style::Stardust,
    Style::ShootingStar,
    Style::Trace,
    Style::Jelly,
    Style::Petals,
    Style::Ink,
    Style::Glint,
    Style::Neon,
    Style::Water,
    Style::Bubbles,
    Style::Notes,
    Style::Line,
    Style::Glitch,
    Style::Origami,
    Style::WalkingCat,
    Style::Write,
    Style::Typewriter,
    Style::Lemon,
    Style::Orange,
    Style::Apple,
    Style::Grapes,
    Style::Pineapple,
    Style::Peach,
    Style::Cherries,
    Style::Carrot,
];

/// この時刻の出し方・消し方（動いている途中だけ。`state`）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    style: Style,
    /// 進み具合（0→1）
    t: f32,
    /// 退場か
    out: bool,
    /// 折り紙: 登場と退場の間も、紙に乗ったままにする（登場も退場も折り紙のとき）
    keep: bool,
    /// 光と粒の強さ（1 = ふつう）
    strength: f32,
    /// 飾りの色を 1 色にそろえるときの色
    color: Option<[f32; 3]>,
    seed: u32,
}

/// エフェクトの値から、この時刻の出し方・消し方。登場が終わって退場が始まる前（いつもの字）・種類が「なし」なら None
pub fn state(fx: &[VideoEffect]) -> Option<State> {
    let e = fx.iter().find(|e| !e.off && e.kind == EffectKind::TextShow)?;
    let pick = |n: &str| (e.get(n).round().max(0.0) as usize).checked_sub(1).and_then(|i| STYLES.get(i.min(TEXT_SHOWS.len() - 1)).copied());
    let keep = pick("show_in") == Some(Style::Origami) && pick("show_out") == Some(Style::Origami);
    let (p, leave) = ((e.get("progress") / 100.0) as f32, (e.get("leave") / 100.0) as f32);
    // 自作のもの（`crate::textown`）
    if e.own[(leave > 0.0) as usize].is_some() {
        return None;
    }
    let (style, t, out) = if leave > 0.0 {
        (pick("show_out")?, leave.min(1.0), true)
    } else if p < 1.0 {
        (pick("show_in")?, p.max(0.0), false)
    } else if keep {
        (Style::Origami, 1.0, false)
    } else {
        return None;
    };
    let color = (e.get("palette") >= 0.5).then(|| lemonteavideo_core::effects::rgb(e.get("color")));
    Some(State { style, t, out, keep, strength: (e.get("intensity") / 100.0).clamp(0.0, 4.0) as f32, color, seed: e.get("seed") as u32 })
}

impl Style {
    /// 果物と野菜（`crate::fruit` の絵を使う）
    fn is_fruit(self) -> bool {
        matches!(self, Style::Lemon | Style::Orange | Style::Apple | Style::Grapes | Style::Pineapple | Style::Peach | Style::Cherries | Style::Carrot)
    }
}

/// 登場・退場の途中なら、描く光や粒の形（`decor::shape`）の全部。途中でなければ空（GPU の合成が、要るシェーダーを先に作るため）。
/// 抜けは `gpu` の試験が見つける
pub fn shapes(fx: &[VideoEffect]) -> &'static [u32] {
    use shape::*;
    match state(fx).map(|s| s.style) {
        None | Some(Style::Origami) => &[],
        Some(Style::Stardust) => &[SPARK, STAR],
        Some(Style::ShootingStar) => &[STREAK, GLOW, SPARK, STAR],
        Some(Style::Trace | Style::Glint | Style::Write) => &[GLOW, SPARK],
        Some(Style::Jelly) => &[RING, STAR, DISC, HEART],
        Some(Style::Petals) => &[PETAL],
        Some(Style::Ink) => &[RING, GLOW],
        Some(Style::Neon) => &[SPARK],
        Some(Style::Water) => &[RING, BUBBLE],
        Some(Style::Bubbles) => &[BUBBLE, RING, SPARK, DISC],
        Some(Style::Notes) => &[NOTE, NOTES, STAR, HEART, RING, SPARK],
        Some(Style::Line) => &[GLOW, BAR, SPARK],
        Some(Style::Glitch | Style::Typewriter) => &[BAR],
        Some(Style::WalkingCat) => &[CAT_WALK, STAR],
        Some(Style::Lemon) => &[LEMON, DROP],
        Some(Style::Orange) => &[CITRUS, DROP],
        Some(Style::Apple) => &[APPLE, LEAF, DROP],
        Some(Style::Grapes) => &[BERRY, LEAF],
        Some(Style::Pineapple) => &[LEAF, SPARK],
        Some(Style::Peach) => &[PEACH, GLOW, PETAL],
        Some(Style::Cherries) => &[BAR, LEAF, SPARK],
        Some(Style::Carrot) => &[GLOW, DISC, LEAF],
    }
}

/// 登場・退場の途中なら、まとまりの単位。途中でなければ None（文字全体を 1 枚で描く、いつもの描き方のまま）
pub fn unit(fx: &[VideoEffect]) -> Option<u32> {
    // 手書きは、いつも 1 文字ずつ書く
    if state(fx)?.style == Style::Write {
        return Some(0);
    }
    fx.iter().find(|e| !e.off && e.kind == EffectKind::TextShow).map(|e| e.get("unit").round().clamp(0.0, 2.0) as u32)
}

/// 字の画像の変え方の番号
pub mod ink {
    pub const PLAIN: u32 = 0;
    /// ざらざらと現れる・消える （p0 = 進み、p1・p2 = 向きの重み、p3 = 縁の光の幅）
    pub const DISSOLVE: u32 = 1;
    /// 境目が通ると現れる・消える （p0 = 境の位置、p1 = 傾き、p2 = やわらかさ、p3 = 光の帯の幅、p4 = 帯の強さ、p5 = 1 なら境の後ろが消える）
    pub const SWEEP: u32 = 2;
    /// 輪郭をなぞる （p0 = 線の進み、p1 = 塗りの割合、p2 = 線の太さ、p3 = 線の濃さ、p4 = 消し始めの位置）
    pub const TRACE: u32 = 3;
    /// にじむ （p0 = 進み、p1 = 色の混ざり）
    pub const BLEED: u32 = 4;
    /// 水平の線より上だけ （p0 = 線の位置）
    pub const CLIP: u32 = 5;
    /// ゆらぐ （p0 = 横の振れ、p1 = 縦の振れ、p2 = 位相、p3 = 光の筋）
    pub const WAVE: u32 = 6;
    /// 管の光 （p0 = 縁の線の濃さ、p1 = 塗りの濃さ）
    pub const TUBE: u32 = 7;
    /// 横にずれて乱れる （p0 = 乱れ、p1 = コマの番号、p2 = 色のずれ、p3 = 文字ブロックの高さ）
    pub const GLITCH: u32 = 8;
    /// 折り紙に乗せて開く （p0 = 横の開き、p1 = 縦の開き、p2 = 紙の濃さ、p3・p4 = 紙の半分の幅と高さ）。光の色 = 紙の色
    pub const PAPER: u32 = 9;
    /// 書いた所だけ （p0 = 書いた割合、p1 = 消した割合、p2 = ぬれている長さ）
    pub const WRITE: u32 = 10;
    /// かじられる （p0 = 進み、p1 = 皮の赤さ、p2・p3 = まとまりの半分の幅と高さ、p4・p5 = まとまりの中心）。光の色 = 実の色
    pub const BITE: u32 = 11;
    /// パイナップルの皮の模様 （p0 = 模様の濃さ、p1 = 見えるひし形の割合、p2・p3 = ひし形の幅と高さ）
    pub const PINE: u32 = 12;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub kind: u32,
    pub p: [f32; 8],
    /// 光の色
    pub light: [f32; 3],
    /// 字の色を光の色へ混ぜる割合
    pub tint: f32,
    /// 虹の色を使わず、光の色だけで描く（飾りの色を選んだとき）
    pub one_color: bool,
    /// 縁取りを染める色の明るさ（光の色の何倍か）。1 より暗くすると、字と縁が同じ色の塊にならない
    pub edge: f32,
}

/// まとまりの置き方
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub dx: f32,
    pub dy: f32,
    pub rot: f32,
    pub sx: f32,
    pub sy: f32,
    pub alpha: f32,
    pub ink: Ink,
    /// まわりの光 (ぼかした字の形) の強さと色
    pub glow: f32,
    pub glow_color: [f32; 3],
}

impl Look {
    /// まわりの光の画像を作るときの濃さの倍率（管の光は濃く。光の強さが変わっても画像を使い回せるように、種類で決める）
    pub(crate) fn glow_gain(&self) -> f32 {
        if self.ink.kind == ink::TUBE { 1.35 } else { 1.0 }
    }

    fn rest() -> Look {
        Look { dx: 0.0, dy: 0.0, rot: 0.0, sx: 1.0, sy: 1.0, alpha: 1.0, ink: Ink { kind: ink::PLAIN, p: [0.0; 8], light: [1.0; 3], tint: 0.0, one_color: false, edge: 1.0 }, glow: 0.0, glow_color: [1.0; 3] }
    }
}

/// まとまりの形
pub struct Glyph<'a> {
    /// 中心（文字ブロックの中心から）と大きさ（行の向きの送り・もう一方は文字の大きさ）
    pub cx: f32,
    pub cy: f32,
    pub w: f32,
    pub h: f32,
    /// 何行目か（縦書きは全部 0）
    pub line: usize,
    pub map: &'a GlyphMap,
}

pub struct Ctx<'a> {
    pub glyphs: &'a [Glyph<'a>],
    /// 文字の大きさ・文字ブロックの幅と高さ
    pub s: f32,
    pub w: f32,
    pub h: f32,
    /// 粒の数の倍率
    many: f32,
    seed: u32,
}

/// この時刻の見せ方。`looks` はまとまりごと、`back`・`front` は文字の下と上に重ねる粒（位置は文字ブロックの中心から）
#[derive(Default)]
pub struct Show {
    pub looks: Vec<Look>,
    pub back: Vec<Sprite>,
    pub front: Vec<Sprite>,
}

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const CREAM: [f32; 3] = [1.0, 0.97, 0.84];
const GOLD: [f32; 3] = [1.0, 0.86, 0.42];
const PINK: [f32; 3] = [1.0, 0.66, 0.80];
const ROSE: [f32; 3] = [1.0, 0.40, 0.60];
const SKY: [f32; 3] = [0.60, 0.84, 1.0];
const LAV: [f32; 3] = [0.79, 0.71, 1.0];
const MINT: [f32; 3] = [0.62, 0.94, 0.82];
const PASTEL: [[f32; 3]; 6] = [PINK, GOLD, SKY, LAV, MINT, [1.0, 0.78, 0.62]];

fn span(a: f32, b: f32, x: f32) -> f32 {
    ((x - a) / (b - a)).clamp(0.0, 1.0)
}
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.70158 * t * t * t + 1.70158 * t * t
}
fn bell(t: f32) -> f32 {
    if !(0.0..=1.0).contains(&t) { 0.0 } else { (t * PI).sin().max(0.0) }
}

/// 進み具合からの見せ方。`w`・`h` は文字ブロックの幅と高さ、`s` は文字の大きさ
pub fn show(st: &State, glyphs: &[Glyph], s: f32, w: f32, h: f32) -> Show {
    let c = &Ctx { glyphs, s, w, h, many: st.strength.min(3.0), seed: st.seed.wrapping_mul(1009).wrapping_add(7) };
    let (t, out) = (st.t, st.out);
    let mut o = Show { looks: vec![Look::rest(); glyphs.len()], ..Default::default() };
    match st.style {
        Style::Stardust => stardust(t, out, c, &mut o),
        Style::ShootingStar => shooting(t, out, c, &mut o),
        Style::Trace => trace(t, out, c, &mut o),
        Style::Jelly => jelly(t, out, c, &mut o),
        Style::Petals => petals(t, out, c, &mut o),
        Style::Ink => bleed(t, out, c, &mut o),
        Style::Glint => glint(t, out, c, &mut o),
        Style::Neon => neon(t, out, c, &mut o),
        Style::Water => water(t, out, c, &mut o),
        Style::Bubbles => bubbles(t, out, c, &mut o),
        Style::Notes => notes(t, out, c, &mut o),
        Style::Line => line(t, out, c, &mut o),
        Style::Glitch => glitch(t, out, c, &mut o),
        Style::Origami => origami(t, out, st.keep, c, &mut o),
        Style::WalkingCat => walking_cat(t, out, c, &mut o),
        Style::Write => write(t, out, c, &mut o),
        Style::Typewriter => typewriter(t, out, c, &mut o),
        Style::Lemon => lemon(t, out, c, &mut o),
        Style::Orange => orange(t, out, c, &mut o),
        Style::Apple => apple(t, out, c, &mut o),
        Style::Grapes => grapes(t, out, c, &mut o),
        Style::Pineapple => pineapple(t, out, c, &mut o),
        Style::Peach => peach(t, out, c, &mut o),
        Style::Cherries => cherries(t, out, c, &mut o),
        Style::Carrot => carrot(t, out, c, &mut o),
    }
    // 果物と野菜は、字を長く染めるので、縁取りは濃い色に
    if st.style.is_fruit() {
        o.looks.iter_mut().for_each(|l| l.ink.edge = 0.58);
    }
    // 強さ: 1 より弱いと薄く、強いと光を強く（粒の数は `many`）
    let k = st.strength.min(1.0);
    for l in &mut o.looks {
        l.glow *= st.strength.min(1.6);
    }
    for p in o.back.iter_mut().chain(&mut o.front) {
        // 字の入った玉・跳ねてくる音符・せり上がる線・果物は、動きの一部なので薄くしない
        if !matches!(p.shape, shape::BUBBLE | shape::NOTE | shape::NOTES | shape::BAR | shape::CAT_WALK) && !shape::is_fruit(p.shape) {
            p.alpha *= k;
        }
    }
    // 飾りの色を 1 色に: 白に近い色ほど白く、鮮やかな色ほど選んだ色に
    if let Some(col) = st.color {
        let f = |c: [f32; 3]| mix3(col, [1.0; 3], c[0].min(c[1]).min(c[2]) * 0.92);
        for p in o.back.iter_mut().chain(&mut o.front) {
            (p.c0, p.c1) = (f(p.c0), f(p.c1));
        }
        for l in &mut o.looks {
            (l.ink.light, l.glow_color) = (f(l.ink.light), f(l.glow_color));
            l.ink.one_color = true;
        }
    }
    o
}

/// 何番目のまとまりか（0〜1）
fn order(i: usize, n: usize) -> f32 {
    if n < 2 { 0.0 } else { i as f32 / (n - 1) as f32 }
}

/// まとまり 1 つあたりの粒の数（文字の多いときは減らす。`many` は倍率）
fn per(n: usize, want: usize, most: usize, many: f32) -> usize {
    ((want.min(most / n.max(1)).max(3) as f32) * many).round() as usize
}

fn pick(g: &Glyph, k: u32) -> [f32; 2] {
    let p = &g.map.points;
    if p.is_empty() { [0.0; 2] } else { p[(rnd(k, 77) * p.len() as f32) as usize % p.len()] }
}

// 星くず: 渦を巻いて集まった星くずが字になる / 字が星くずになって舞い上がる
fn stardust(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let m = per(n, 46, 900, c.many);
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let (bx, by) = (g.cx, g.cy);
        if !out {
            let u = (t - 0.34 * q) / 0.66;
            let k = span(0.50, 0.82, u);
            let l = &mut o.looks[i];
            l.ink = Ink { kind: ink::DISSOLVE, p: [k, 0.0, -0.25, 0.30, 0.0, 0.0, 0.0, 0.0], light: CREAM, tint: 1.0 - smooth(0.62, 0.98, u), one_color: false, edge: 1.0 };
            l.alpha = if k > 0.0 { 1.0 } else { 0.0 };
            l.glow = 0.9 * bell(span(0.54, 1.0, u));
            l.glow_color = [1.0, 0.92, 0.70];
            for j in 0..m {
                let id = c.seed + (i * 131 + j) as u32;
                let v = (u - 0.26 * rnd(300, id)) / 0.56;
                if !(0.0..1.0).contains(&v) {
                    continue;
                }
                let e = ease_in_out(v);
                let p = pick(g, id);
                let a = rnd(301, id) * TAU + 2.6 * (1.0 - e);
                let r = c.s * (0.9 + 1.9 * rnd(302, id)) * (1.0 - e).powf(1.25);
                let (x, y) = (bx + p[0] + a.cos() * r * 1.25, by + p[1] + a.sin() * r * 0.80 - 0.25 * c.s * (1.0 - e) * e);
                let tw = 0.70 + 0.30 * (v * 26.0 + rnd(303, id) * TAU).sin();
                star_dust(o, id, x, y, c.s * (0.030 + 0.060 * rnd(304, id).powi(2)) * (0.65 + 0.35 * tw), smooth(0.0, 0.18, v) * (1.0 - smooth(0.90, 1.0, v)) * tw);
            }
        } else {
            let u = (t - 0.30 * q) / 0.70;
            let k = 1.0 - span(0.02, 0.50, u);
            let l = &mut o.looks[i];
            l.ink = Ink { kind: ink::DISSOLVE, p: [k, 0.25, -0.35, 0.30, 0.0, 0.0, 0.0, 0.0], light: CREAM, tint: smooth(0.0, 0.40, u) * 0.75, one_color: false, edge: 1.0 };
            l.alpha = if k > 0.0 { 1.0 } else { 0.0 };
            l.glow = 0.60 * smooth(0.0, 0.10, u) * k.powf(0.7);
            l.glow_color = [1.0, 0.92, 0.70];
            for j in 0..m {
                let id = c.seed + (i * 131 + j) as u32;
                let p = pick(g, id);
                // 右上から先にほどける
                let t0 = 0.03 + 0.36 * (0.5 - 0.35 * (p[0] / c.s) + 0.45 * (p[1] / c.s)).clamp(0.0, 1.0) + 0.06 * rnd(305, id);
                let v = (u - t0) / (0.42 + 0.14 * rnd(306, id)).min(1.0 - t0);
                if !(0.0..1.0).contains(&v) {
                    continue;
                }
                let e = v * (1.6 - 0.6 * v);
                let x = bx + p[0] + c.s * (0.95 * rnd(307, id) - 0.10) * e + c.s * 0.10 * (v * 7.0 + rnd(308, id) * TAU).sin() * v;
                let y = by + p[1] - c.s * (0.45 + 1.15 * rnd(309, id)) * e;
                let tw = 0.65 + 0.35 * (v * 30.0 + rnd(303, id) * TAU).sin();
                star_dust(o, id, x, y, c.s * (0.034 + 0.062 * rnd(304, id).powi(2)) * (0.6 + 0.4 * tw), (1.0 - v).powf(0.8) * smooth(0.0, 0.08, v) * tw);
            }
        }
    }
}

fn star_dust(o: &mut Show, id: u32, x: f32, y: f32, r: f32, a: f32) {
    let col = [CREAM, GOLD, WHITE, PINK, SKY][(rnd(310, id) * 5.0) as usize % 5];
    // 五角の星は、小さすぎると花に見えるので、少しだけ大きめに
    if rnd(311, id) < 0.88 {
        o.front.push(Sprite::new(shape::SPARK, x, y, r * 2.3, 0.0, col, col, a));
    } else {
        o.front.push(Sprite::new(shape::STAR, x, y, r * 1.4, id as f32 * 0.7, mix3(col, WHITE, 0.6), col, a).k([0.0, 0.35, 0.0, 0.0]));
    }
}

// 流れ星: 星が文字の上を流れ、通った跡に字が現れる / 通った跡から字が消えて粒が落ちる
fn shooting(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let pass = 0.62;
    let (x0, x1) = (-c.w * 0.5 - c.s * 1.3, c.w * 0.5 + c.s * 1.6);
    let a = t / pass;
    let xs = mix(x0, x1, a * 0.75 + a * a * 0.25);
    let arc = |x: f32| -> f32 { c.s * (0.10 - 0.55 * (1.0 - ((x - (x0 + x1) * 0.5) / ((x1 - x0) * 0.5)).powi(2))) };
    let n = c.glyphs.len();
    for l in o.looks.iter_mut() {
        l.ink = Ink { kind: ink::SWEEP, p: [xs - 0.10 * c.s, 0.10, 0.30 * c.s, 0.55 * c.s, 0.95, if out { 1.0 } else { 0.0 }, 0.0, 0.0], light: CREAM, tint: 0.0, one_color: false, edge: 1.0 };
    }
    for (i, g) in c.glyphs.iter().enumerate() {
        let d = (xs - g.cx) / c.s;
        let l = &mut o.looks[i];
        l.glow = 0.75 * if out { smooth(-0.9, 0.0, d) * (1.0 - smooth(0.05, 0.7, d)) } else { smooth(-0.2, 0.5, d) * (1.0 - smooth(0.6, 2.8, d)) };
        l.glow_color = [1.0, 0.92, 0.66];
        if !out {
            l.dy = -0.10 * c.s * bell(span(-0.2, 1.8, d));
        }
    }
    let m = per(n, 20, 420, c.many) * n;
    for j in 0..m as u32 {
        let id = c.seed + j;
        let f = rnd(320, id);
        let x = mix(x0, x1, f);
        // 星が通った時刻 (`xs` の逆)
        let tp = pass * ((0.5625 + f).sqrt() - 0.75) * 2.0;
        let v = (t - tp) / (0.26 + 0.20 * rnd(321, id)).min(1.0 - tp);
        if !(0.0..1.0).contains(&v) {
            continue;
        }
        let y = arc(x) + c.s * (rnd(322, id) - 0.5) * 0.35 + c.s * (0.25 + 0.75 * rnd(323, id)) * v * v + c.s * 0.18 * v;
        let tw = 0.62 + 0.38 * (v * 24.0 + rnd(324, id) * TAU).sin();
        star_dust(o, id, x - c.s * 0.35 * v * rnd(325, id), y, c.s * (0.024 + 0.052 * rnd(326, id).powi(2)), (1.0 - v) * tw * smooth(0.0, 0.05, v));
    }
    if a < 1.0 {
        let (x, y) = (xs, arc(xs));
        let ang = ((arc(xs + 1.0) - arc(xs)) / 1.0).atan();
        let al = smooth(0.0, 0.06, a) * (1.0 - smooth(0.94, 1.0, a));
        for (k, hw, c0, c1, b) in [(2.1, 0.20, SKY, LAV, 0.50), (1.7, 0.13, PINK, SKY, 0.75), (1.3, 0.075, CREAM, GOLD, 1.0)] {
            let r = c.s * k;
            o.front.push(Sprite::scaled(shape::STREAK, x - ang.cos() * r, y - ang.sin() * r, r, hw * c.s, ang, c0, c1, b * al));
        }
        o.front.push(Sprite::new(shape::GLOW, x, y, 0.75 * c.s, 0.0, CREAM, GOLD, 0.8 * al));
        o.front.push(Sprite::new(shape::SPARK, x, y, 0.72 * c.s, 0.0, CREAM, GOLD, 0.85 * al));
        o.front.push(Sprite::new(shape::STAR, x, y, 0.19 * c.s, t * 15.0, [1.0, 0.99, 0.9], [1.0, 0.86, 0.38], al).k([0.0, 0.45, 0.8, 0.0]));
    }
}

// 光でなぞる: 光の点が輪郭をなぞり、線の中に色が満ちる / 色が抜けて、線がほどける
fn trace(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let u = (t - 0.26 * q) / 0.74;
        let l = &mut o.looks[i];
        // 線の頭 (0〜1) と、消し始めの尻
        let (head, tail, fill, line);
        if !out {
            head = ease_in_out(span(0.0, 0.62, u));
            tail = 0.0;
            fill = smooth(0.52, 0.86, u);
            line = 1.0 - smooth(0.74, 1.0, u);
            l.glow = 0.55 * bell(span(0.40, 1.0, u));
        } else {
            fill = 1.0 - smooth(0.0, 0.32, u);
            line = smooth(0.0, 0.14, u);
            head = 1.0;
            tail = ease_in_out(span(0.26, 0.96, u));
            l.glow = 0.45 * bell(span(0.0, 0.55, u));
        }
        l.glow_color = [0.86, 0.90, 1.0];
        l.ink = Ink { kind: ink::TRACE, p: [head, fill, (0.013 * c.s).max(0.9), line, tail, 0.0, 0.0, 0.0], light: [0.90, 0.95, 1.0], tint: 0.0, one_color: false, edge: 1.0 };
        if u <= 0.0 && !out || u >= 1.0 && out {
            l.alpha = 0.0;
        }
        // 光の点
        let (e, on) = if out { (tail, bell(span(0.24, 0.98, u))) } else { (head, bell(span(0.0, 0.66, u))) };
        if on > 0.0 {
            for (k, lp) in g.map.loops().iter().enumerate() {
                let Some(p) = at_loop(lp, e) else { continue };
                let r = c.s * if k == 0 { 0.17 } else { 0.12 };
                let a = on.powf(0.4);
                let col = PASTEL[(i * 2 + k) % 6];
                o.front.push(Sprite::new(shape::GLOW, g.cx + p[0], g.cy + p[1], r * 0.8, 0.0, WHITE, col, 0.75 * a));
                o.front.push(Sprite::new(shape::SPARK, g.cx + p[0], g.cy + p[1], r * 1.25, 0.0, col, col, a));
                // 尾の粒
                for j in 1..6u32 {
                    let back = e - 0.018 * j as f32;
                    if back > 0.0 && !out || back > tail - 0.2 && back > 0.0 {
                        if let Some(p) = at_loop(lp, back) {
                            let id = c.seed + (i * 40 + k * 7) as u32 + j;
                            let d = c.s * 0.05 * j as f32 * 0.4;
                            o.front.push(Sprite::new(shape::GLOW, g.cx + p[0] + d * (rnd(330, id) - 0.5), g.cy + p[1] + d * (rnd(331, id) - 0.5), r * 0.32 * (1.0 - j as f32 / 7.0), 0.0, WHITE, col, 0.8 * a));
                        }
                    }
                }
            }
        }
        // 塗りが満ちるときの、小さなきらめき
        for j in 0..4u32 {
            let id = c.seed + (i * 9) as u32 + j;
            let v = (u - 0.56 - 0.22 * rnd(332, id)) / 0.22;
            if !out && (0.0..1.0).contains(&v) {
                let p = pick(g, id);
                o.front.push(Sprite::new(shape::SPARK, g.cx + p[0] * 1.15, g.cy + p[1] * 1.15, c.s * 0.16 * bell(v), 0.0, WHITE, SKY, bell(v)));
            }
        }
    }
}

fn at_loop(lp: &[([f32; 2], f32)], s: f32) -> Option<[f32; 2]> {
    let i = lp.partition_point(|p| p.1 <= s);
    if i == 0 || lp.len() < 2 {
        return lp.first().map(|p| p.0);
    }
    let (a, b) = (lp[i - 1], lp[i.min(lp.len() - 1)]);
    let k = if b.1 > a.1 { (s - a.1) / (b.1 - a.1) } else { 0.0 };
    Some([mix(a.0[0], b.0[0], k), mix(a.0[1], b.0[1], k)])
}

// ぷるん: 1 字ずつ落ちてきて、ゼリーのようにつぶれて弾む / しゃがんで跳び上がって消える
fn jelly(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let l = &mut o.looks[i];
        let foot = 0.44 * c.s;
        let (bx, by) = (g.cx, g.cy);
        let col = PASTEL[i % 6];
        if !out {
            let u = (t - 0.42 * q) / 0.58;
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            // 落ちる (0〜0.26)、つぶれて弾む
            let fall = span(0.0, 0.26, u);
            let (mut y, mut sy) = (-1.55 * c.s * (1.0 - fall * fall), 1.0 + 0.24 * fall * (1.0 - span(0.24, 0.27, u)));
            let v = u - 0.26;
            if v > 0.0 {
                let d = (-v * 6.4).exp();
                let w = v * 17.0;
                sy = 1.0 - 0.44 * d * w.cos() * smooth(0.0, 0.012, v);
                // 小さく 1 回跳ねる
                y = -0.24 * c.s * d * (w.sin()).max(0.0) * smooth(0.02, 0.10, v);
            }
            let settle = smooth(0.90, 1.0, u);
            sy = mix(sy, 1.0, settle);
            y *= 1.0 - settle;
            l.sy = sy;
            l.sx = 1.0 / sy.max(0.45).powf(0.85);
            l.dy = y + foot * (1.0 - sy);
            l.rot = 0.16 * (rnd(340, c.seed + i as u32) - 0.5) * 2.0 * (-v.max(0.0) * 7.0).exp() * (1.0 - settle) * if v > 0.0 { (v * 13.0).cos() } else { 1.0 };
            l.alpha = smooth(0.0, 0.08, u);
            // 着地のしぶき
            let r = (u - 0.25) / 0.34;
            if (0.0..1.0).contains(&r) {
                o.back.push(Sprite::scaled(shape::RING, bx, by + foot, c.s * (0.30 + 0.62 * ease_out(r)), c.s * (0.08 + 0.13 * ease_out(r)), 0.0, WHITE, col, 0.85 * (1.0 - r)).k([0.06 * (1.0 - r) + 0.02, 0.0, 0.0, 0.0]));
                for j in 0..6u32 {
                    let id = c.seed + (i * 11) as u32 + j;
                    let side = if j % 2 == 0 { 1.0 } else { -1.0 };
                    let vx = side * (0.35 + 0.55 * rnd(341, id));
                    let vy = 0.55 + 0.55 * rnd(342, id);
                    let (x, yy) = (bx + c.s * (side * 0.22 + vx * r), by + foot - c.s * (vy * r - 1.25 * r * r) * 0.8);
                    let sh = [shape::STAR, shape::DISC, shape::HEART][j as usize % 3];
                    let cc = PASTEL[(i + j as usize) % 6];
                    o.front.push(Sprite::new(sh, x, yy, c.s * (0.045 + 0.035 * rnd(343, id)) * (1.0 - r * 0.6), r * 6.0, mix3(cc, WHITE, 0.35), cc, 1.0 - r * r));
                }
            }
        } else {
            let u = (t - 0.40 * q) / 0.60;
            if u <= 0.0 {
                continue;
            }
            // しゃがむ → 跳ぶ → 消える
            let crouch = bell(span(0.0, 0.36, u));
            let jump = span(0.26, 1.0, u);
            let sy = 1.0 - 0.34 * crouch + 0.34 * bell(span(0.24, 0.85, u));
            l.sy = sy;
            l.sx = 1.0 / sy.powf(0.85);
            l.dy = foot * (1.0 - sy) - 1.25 * c.s * jump * (1.55 - 0.55 * jump);
            l.rot = 0.45 * (rnd(344, c.seed + i as u32) - 0.5) * jump;
            l.alpha = 1.0 - smooth(0.62, 0.98, u);
            let r = (u - 0.28) / 0.45;
            if (0.0..1.0).contains(&r) {
                o.back.push(Sprite::scaled(shape::RING, bx, by + foot, c.s * (0.25 + 0.50 * ease_out(r)), c.s * (0.07 + 0.10 * ease_out(r)), 0.0, WHITE, col, 0.8 * (1.0 - r)).k([0.05, 0.0, 0.0, 0.0]));
            }
        }
    }
}

// 花びら: 風に乗った花びらが集まって字になる / 字が花びらになって風に散る
fn petals(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let m = per(n, 30, 620, c.many);
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let (bx, by) = (g.cx, g.cy);
        let u = if out { (t - 0.30 * q) / 0.70 } else { (t - 0.30 * q) / 0.70 };
        let k = if out { 1.0 - span(0.02, 0.46, u) } else { span(0.46, 0.80, u) };
        let l = &mut o.looks[i];
        l.ink = Ink { kind: ink::DISSOLVE, p: [k, if out { 0.60 } else { -0.45 }, 0.10, 0.26, 1.0, 0.0, 0.0, 0.0], light: [1.0, 0.80, 0.88], tint: if out { 0.55 * smooth(0.0, 0.35, u) } else { 1.0 - smooth(0.60, 0.98, u) }, one_color: false, edge: 1.0 };
        l.alpha = if k > 0.0 { 1.0 } else { 0.0 };
        l.glow = if out { 0.0 } else { 0.55 * bell(span(0.46, 1.0, u)) };
        l.glow_color = [1.0, 0.74, 0.85];
        for j in 0..m {
            let id = c.seed + (i * 97 + j) as u32;
            let p = pick(g, id);
            let ph = rnd(350, id) * TAU;
            let (x, y, v, al, sz);
            if !out {
                v = (u - 0.24 * rnd(351, id)) / 0.60;
                if !(0.0..1.0).contains(&v) {
                    continue;
                }
                let e = ease_out(v * 0.9 + 0.1 * v * v);
                let far = 1.0 - e;
                x = bx + p[0] - c.s * (2.4 + 2.6 * rnd(352, id)) * far + 0.10 * c.s * (v * 8.0 + ph).sin() * far;
                y = by + p[1] + c.s * (rnd(353, id) - 0.62) * 2.0 * far.powf(0.8) + 0.26 * c.s * (v * 7.0 + ph).sin() * far;
                al = smooth(0.0, 0.16, v) * (1.0 - smooth(0.86, 1.0, v));
                sz = 1.0 - 0.45 * smooth(0.7, 1.0, v);
            } else {
                let t0 = 0.02 + 0.36 * (0.5 - 0.8 * p[0] / c.s).clamp(0.0, 1.0) + 0.05 * rnd(351, id);
                v = (u - t0) / (0.46 + 0.14 * rnd(354, id)).min(1.0 - t0);
                if !(0.0..1.0).contains(&v) {
                    continue;
                }
                let e = v * (0.55 + 0.45 * v);
                x = bx + p[0] + c.s * (1.5 + 2.4 * rnd(352, id)) * e;
                y = by + p[1] - c.s * (1.25 * rnd(353, id) - 0.25) * e + 0.17 * c.s * (v * 8.0 + ph).sin() * v;
                al = smooth(0.0, 0.07, v) * (1.0 - smooth(0.62, 1.0, v));
                sz = mix(0.62, 1.0, smooth(0.0, 0.25, v));
            }
            let r = c.s * (0.060 + 0.065 * rnd(355, id)) * sz;
            let flip = (v * (9.0 + 6.0 * rnd(356, id)) + ph).cos();
            let flip = (0.25 + 0.75 * flip.abs()).copysign(flip);
            let li = 0.35 + 0.65 * flip.abs();
            o.front.push(Sprite::scaled(shape::PETAL, x, y, r * flip, r, ph + v * (4.0 + 5.0 * rnd(357, id)), mix3([1.0, 0.76, 0.86], [1.0, 0.95, 0.975], li), mix3([0.95, 0.47, 0.67], [1.0, 0.67, 0.80], li), al));
        }
    }
}

// にじみ: 水彩のように色がにじんで広がり、くっきりした字になる / 水にとけるように消える
fn bleed(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let u = ((t - 0.30 * q) / 0.70).clamp(0.0, 1.0);
        let k = if out { 1.0 - u } else { u };
        let l = &mut o.looks[i];
        let tone = film(0.55 + 0.60 * q);
        l.ink = Ink { kind: ink::BLEED, p: [k, 1.0 - smooth(0.42, 0.98, k), if out { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0], light: mix3(tone, WHITE, 0.42), tint: 0.0, one_color: false, edge: 1.0 };
        l.alpha = if k <= 0.0 { 0.0 } else { 1.0 };
        l.dy = if out { -0.10 * c.s * u * u } else { 0.0 };
        // 落ちるしずく
        if !out {
            for j in 0..3u32 {
                let id = c.seed + (i * 5) as u32 + j;
                let p = pick(g, id);
                let v = (u - 0.02 - 0.10 * j as f32) / 0.30;
                if (0.0..1.0).contains(&v) {
                    let r = c.s * (0.10 + 0.30 * ease_out(v));
                    o.back.push(Sprite::new(shape::RING, g.cx + p[0], g.cy + p[1], r, 0.0, WHITE, l_tone(tone), 0.45 * (1.0 - v)).k([0.05, 0.0, 0.0, 0.0]));
                    o.back.push(Sprite::new(shape::GLOW, g.cx + p[0], g.cy + p[1], r * 1.2, 0.0, l_tone(tone), tone, 0.42 * (1.0 - v)));
                }
            }
        }
    }
}

fn l_tone(c: [f32; 3]) -> [f32; 3] {
    mix3(c, WHITE, 0.4)
}

// きらめき: 光の帯が斜めに横切り、通った所に字が現れて、角がきらっと光る
fn glint(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let slope = 0.42;
    let half = c.w * 0.5 + c.h * 0.5 * slope + 0.35 * c.s;
    let e = span(0.0, 0.74, t);
    // 通り過ぎたあとも、虹の余韻が最後の字を抜けるまで進む
    let x = mix(-half, half, e * 0.6 + ease_in_out(e) * 0.4) + 1.6 * c.s * span(0.74, 1.0, t);
    for (i, l) in o.looks.iter_mut().enumerate() {
        l.ink = Ink { kind: ink::SWEEP, p: [x, slope, 0.20 * c.s, 0.95 * c.s, smooth(0.0, 0.10, t), if out { 1.0 } else { 0.0 }, 1.0, 0.0], light: WHITE, tint: 0.0, one_color: false, edge: 1.0 };
        let d = (x - c.glyphs[i].cx) / c.s;
        l.glow = 0.60 * if out { smooth(-0.9, -0.1, d) * (1.0 - smooth(0.0, 0.6, d)) } else { smooth(-0.1, 0.5, d) * (1.0 - smooth(0.5, 2.0, d)) };
        l.glow_color = mix3(film(0.55 + 0.4 * order(i, c.glyphs.len())), WHITE, 0.45);
        if t <= 0.0 && !out {
            l.alpha = 0.0;
        }
        if !out {
            // 帯が通るときに、わずかに大きく
            let k = 1.0 + 0.07 * bell(span(-0.4, 1.3, d));
            (l.sx, l.sy) = (k, k);
        }
    }
    // 光の帯（白い字でも、通るのが見えるように）
    let on = smooth(0.0, 0.10, t) * (1.0 - smooth(0.66, 0.84, t));
    if on > 0.0 {
        let (lean, tall) = (slope.atan(), c.h * 0.5 + 0.75 * c.s);
        o.back.push(Sprite::scaled(shape::GLOW, x, 0.0, 0.55 * c.s, tall * 1.15, lean, mix3(SKY, WHITE, 0.5), LAV, 0.60 * on));
        o.front.push(Sprite::scaled(shape::GLOW, x, 0.0, 0.10 * c.s, tall, lean, WHITE, SKY, 0.85 * on));
    }
    let n = c.glyphs.len();
    let m = per(n, 5, 120, c.many);
    for (i, g) in c.glyphs.iter().enumerate() {
        for j in 0..m {
            let id = c.seed + (i * 17 + j) as u32;
            let p = pick(g, id);
            // 帯がその点を通った時刻
            let xp = g.cx + p[0] + slope * (g.cy + p[1]);
            let f = ((xp + half) / (2.0 * half)).clamp(0.0, 1.0);
            let tp = 0.74 * f + 0.05 * rnd(360, id);
            let v = (t - tp) / (0.16 + 0.10 * rnd(361, id));
            if !(0.0..1.0).contains(&v) {
                continue;
            }
            let big = if j == 0 { 0.42 } else { 0.16 + 0.12 * rnd(362, id) };
            let col = mix3(PASTEL[(i + j) % 6], WHITE, 0.35);
            let k = bell(v.powf(0.7));
            o.front.push(Sprite::new(shape::SPARK, g.cx + p[0], g.cy + p[1] - 0.12 * c.s * v, c.s * big * k, 0.3 * (v - 0.5), col, col, k));
        }
    }
}

// ネオン: 管がちかちかとともり、光が落ち着いて字になる / またたいて消える
fn neon(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for i in 0..n {
        let id = c.seed + i as u32;
        let q = rnd(370, id);
        let l = &mut o.looks[i];
        let k = if out { 1.0 - t } else { t };
        // 字ごとに決まったまたたき
        let u = span(0.04 + 0.26 * q, 0.52 + 0.16 * q, k);
        let step = (u * 7.0).floor() as u32;
        let on = if u <= 0.0 {
            0.0
        } else if u >= 1.0 {
            1.0
        } else if rnd(371 + step, id) < 0.35 + 0.55 * u {
            0.55 + 0.45 * rnd(380 + step, id)
        } else {
            0.10
        };
        let calm = smooth(0.66, 1.0, k);
        let col = [[1.0, 0.36, 0.66], [0.30, 0.82, 1.0], [0.72, 0.50, 1.0]][i % 3];
        let hum = 0.94 + 0.06 * (t * 120.0 + q * 9.0).sin();
        l.ink = Ink { kind: ink::TUBE, p: [on * (1.0 - calm), mix(0.0, 1.0, calm), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], light: mix3(col, WHITE, 0.72), tint: 0.0, one_color: false, edge: 1.0 };
        l.alpha = if on > 0.0 { 1.0 } else { 0.0 };
        l.glow = 1.35 * on * hum * (1.0 - smooth(0.70, 1.0, k));
        l.glow_color = col;
        if on > 0.5 && u < 1.0 && !out {
            let p = pick(&c.glyphs[i], id + step * 13);
            o.front.push(Sprite::new(shape::SPARK, c.glyphs[i].cx + p[0], c.glyphs[i].cy + p[1], c.s * 0.20 * rnd(390 + step, id), 0.4, mix3(col, WHITE, 0.6), col, 0.9));
        }
    }
}

// 水面: 水の中からゆらゆらと浮かび上がる / ゆらいで沈む
fn water(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let k = if out { 1.0 - t } else { t };
    for i in 0..n {
        let q = order(i, n);
        let u = span(0.12 * q, 0.88 + 0.12 * q, k);
        let l = &mut o.looks[i];
        let r = (1.0 - u).powf(1.5);
        l.ink = Ink { kind: ink::WAVE, p: [0.17 * c.s * r, 0.055 * c.s * r, t * 9.0, bell(span(0.05, 0.98, u)) * 0.75, 0.0, 0.0, 0.0, 0.0], light: [0.72, 0.93, 1.0], tint: 0.55 * (1.0 - smooth(0.35, 0.90, u)), one_color: false, edge: 1.0 };
        l.alpha = smooth(0.02, 0.55, u);
        l.dy = 0.42 * c.s * r;
        l.glow = 0.38 * bell(span(0.0, 1.0, u));
        l.glow_color = [0.45, 0.80, 1.0];
    }
    // 波紋と泡
    for j in 0..7u32 {
        let id = c.seed + j;
        let v = (k - 0.09 * j as f32) / 0.46;
        if (0.0..1.0).contains(&v) {
            let x = (rnd(400, id) - 0.5) * c.w * 0.9;
            let r = c.s * (0.35 + 1.55 * ease_out(v));
            o.back.push(Sprite::scaled(shape::RING, x, c.h * 0.5 + 0.02 * c.s, r, r * 0.20, 0.0, WHITE, SKY, 0.55 * (1.0 - v) * smooth(0.0, 0.12, v)).k([0.045, 0.0, 0.0, 0.0]));
        }
    }
    for j in 0..((4 * n) as f32 * c.many).min(120.0) as u32 {
        let id = c.seed + j;
        let v = (k - 0.60 * rnd(401, id)) / 0.36;
        if (0.0..1.0).contains(&v) {
            let x = (rnd(402, id) - 0.5) * (c.w + c.s) + 0.08 * c.s * (v * 9.0 + rnd(403, id) * TAU).sin();
            let y = c.h * 0.55 - (c.h + 0.5 * c.s) * v;
            o.front.push(Sprite::new(shape::BUBBLE, x, y, c.s * (0.025 + 0.055 * rnd(404, id)), 0.0, [0.92, 0.97, 1.0], WHITE, bell(v)).k([rnd(405, id), 0.0, 0.0, 0.0]));
        }
    }
}

// シャボン玉: 字の入った玉がふわふわ上ってきて、はじけて字になる / 玉に包まれて上っていく
fn bubbles(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let q = if n < 2 { 0.0 } else { 0.7 * order(i, n) + 0.3 * rnd(410, id) };
        let u = (t - 0.34 * q) / 0.66;
        let l = &mut o.looks[i];
        let ph = rnd(411, id);
        let (bx, by) = (g.cx, g.cy);
        // まとまりがすっぽり入る大きさ
        let r = (0.51 * g.w.hypot(g.h)).max(0.5 * c.s);
        let wob = 0.05 * (t * 34.0 + ph * 20.0).sin();
        if !out {
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            const POP: f32 = 0.70;
            let up = ease_out(span(0.0, POP * 0.96, u));
            let sway = 0.22 * c.s * (u * 9.0 + ph * TAU).sin() * (1.0 - up);
            l.dy = 2.3 * c.s * (1.0 - up);
            l.dx = sway;
            l.alpha = smooth(0.0, 0.10, u);
            let v = ((u - POP) / (1.0 - POP)).min(1.0);
            if v < 0.0 {
                let k = 0.70 + 0.02 * (u * 30.0).sin();
                (l.sx, l.sy) = (k * (1.0 + wob), k * (1.0 - wob));
                l.rot = 0.22 * (u * 7.0 + ph * TAU).sin() * (1.0 - up);
                o.front.push(Sprite::scaled(shape::BUBBLE, bx + l.dx, by + l.dy, r * (1.0 + wob), r * (1.0 - wob), 0.0, [0.92, 0.97, 1.0], WHITE, l.alpha).k([ph + t * 0.9, 0.0, 0.0, 0.0]));
            } else {
                // はじけて、ぽんと大きくなる
                let k = mix(0.70, 1.0, back(v * 1.6)) + 0.05 * (v * 20.0).sin() * (-v * 7.0).exp();
                let k = mix(k, 1.0, smooth(0.8, 1.0, v));
                (l.sx, l.sy) = (k, k);
                l.glow = 0.5 * (1.0 - v).powi(2);
                l.glow_color = SKY;
                splash(o, id, bx, by, r, v, c.s);
            }
        } else {
            if u <= 0.0 {
                continue;
            }
            let wrap = back(span(0.0, 0.24, u));
            let rise = span(0.16, 1.0, u);
            l.dy = -2.1 * c.s * rise.powf(1.5);
            l.dx = 0.26 * c.s * (rise * 7.0 + ph * TAU).sin() * rise;
            let k = mix(1.0, 0.70, wrap);
            (l.sx, l.sy) = (k * (1.0 + wob * wrap), k * (1.0 - wob * wrap));
            l.rot = 0.26 * (rise * 6.0 + ph * TAU).sin() * rise;
            let fade = 1.0 - smooth(0.70, 0.90, u);
            l.alpha = fade;
            if u < 0.86 {
                o.front.push(Sprite::scaled(shape::BUBBLE, bx + l.dx, by + l.dy, r * (1.0 + wob) * wrap.max(0.1), r * (1.0 - wob) * wrap.max(0.1), 0.0, [0.92, 0.97, 1.0], WHITE, smooth(0.0, 0.10, u) * (1.0 - smooth(0.80, 0.86, u))).k([ph + t * 0.9, 0.0, 0.0, 0.0]));
            }
            let v = (u - 0.82) / 0.18;
            if (0.0..1.0).contains(&v) {
                let (x, y) = (bx + l.dx, by + l.dy);
                splash(o, id, x, y, r, v, c.s);
            }
        }
    }
}

/// 玉がはじけた跡: 輪としずく
fn splash(o: &mut Show, id: u32, x: f32, y: f32, r: f32, v: f32, s: f32) {
    if v >= 1.0 {
        return;
    }
    o.front.push(Sprite::new(shape::RING, x, y, r * (1.0 + 0.45 * ease_out(v)), 0.0, WHITE, SKY, 0.9 * (1.0 - v).powi(2)).k([0.03 * (1.0 - v) + 0.008, 0.0, 0.0, 0.0]));
    for j in 0..10u32 {
        let k = id * 23 + j;
        let a = (j as f32 + rnd(420, k)) / 10.0 * TAU;
        let far = r * (1.0 + (0.35 + 0.50 * rnd(421, k)) * ease_out(v));
        let col = PASTEL[j as usize % 6];
        o.front.push(Sprite::new(if j % 3 == 0 { shape::SPARK } else { shape::DISC }, x + a.cos() * far, y + a.sin() * far + 0.22 * s * v * v, s * if j % 3 == 0 { 0.11 } else { 0.022 } * (1.0 - v * 0.5), 0.0, mix3(col, WHITE, 0.5), WHITE, 1.0 - v));
    }
}

// 音符: 音符がぴょんと跳ねてきて字に変わる / 字が音符になって跳ねていく
fn notes(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let kinds = [shape::NOTE, shape::NOTES, shape::STAR, shape::NOTE, shape::HEART, shape::NOTES];
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let q = order(i, n);
        let u = (t - 0.46 * q) / 0.54;
        let l = &mut o.looks[i];
        let (bx, by) = (g.cx, g.cy);
        let col = PASTEL[i % 6];
        let deep = mix3(col, ROSE, 0.12);
        let icon = |x: f32, y: f32, k: f32, rot: f32, a: f32, sq: f32| Sprite::scaled(kinds[i % 6], x, y, 0.40 * c.s * k * (1.0 + sq), 0.40 * c.s * k * (1.0 - sq), rot, mix3(col, WHITE, 0.15), deep, a).k([0.14, 0.14, 0.0, 0.0]);
        if !out {
            // 2 回跳ねて、着いた所で字になる
            const LAND: f32 = 0.56;
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            if u < LAND {
                l.alpha = 0.0;
                let v = u / LAND;
                let (hop, hi) = if v < 0.56 { (v / 0.56, 1.05) } else { ((v - 0.56) / 0.44, 0.55) };
                let y = -hi * c.s * 4.0 * hop * (1.0 - hop);
                let x = -1.7 * c.s * (1.0 - v);
                let land = (1.0 - hop.min(1.0 - hop) * 9.0).max(0.0) * 0.20;
                o.front.push(icon(bx + x, by + y + 0.10 * c.s * land * 5.0 * 0.4, smooth(0.0, 0.10, v), 0.30 * (v * 11.0).sin(), smooth(0.0, 0.06, v), land));
            } else {
                let v = ((u - LAND) / (1.0 - LAND)).min(1.0);
                let k = back(v * 1.7) + 0.06 * (v * 22.0).sin() * (-v * 6.0).exp();
                let k = mix(k, 1.0, smooth(0.8, 1.0, v));
                (l.sx, l.sy) = (k.max(0.02), k.max(0.02));
                l.rot = 0.35 * (1.0 - ease_out(v * 1.6));
                l.ink.tint = 0.9 * (1.0 - smooth(0.10, 0.85, v));
                l.ink.light = mix3(col, WHITE, 0.30);
                l.glow = 0.7 * (1.0 - v).powi(2);
                l.glow_color = col;
                if v < 0.16 {
                    o.front.push(icon(bx, by, 1.0 - v * 5.0, 0.0, 1.0 - v / 0.16, 0.0));
                }
                pop(o, id, bx, by, v, c.s, col);
            }
        } else {
            if u <= 0.0 {
                continue;
            }
            let k = 1.0 - ease_in_out(span(0.0, 0.20, u));
            (l.sx, l.sy) = (k.max(0.02), k.max(0.02));
            l.rot = -0.5 * (1.0 - k);
            l.alpha = smooth(0.0, 0.15, k);
            l.ink.tint = smooth(0.0, 0.16, u);
            l.ink.light = mix3(col, WHITE, 0.30);
            let v = (u - 0.10) / 0.90;
            if v > 0.0 && v < 1.0 {
                let y = -c.s * (3.4 * v - 1.7 * v * v) * (0.75 + 0.35 * rnd(430, id));
                let x = c.s * (0.35 + 0.65 * rnd(431, id)) * v;
                o.front.push(icon(bx + x, by + y, back(v * 5.0), 0.35 * (v * 9.0 + rnd(432, id) * 5.0).sin(), 1.0 - smooth(0.55, 1.0, v), 0.0));
            }
            pop(o, id, bx, by, (u - 0.06) / 0.5, c.s, col);
        }
    }
}

/// ぽんと変わるときの輪と粒
fn pop(o: &mut Show, id: u32, x: f32, y: f32, v: f32, s: f32, col: [f32; 3]) {
    if !(0.0..1.0).contains(&v) {
        return;
    }
    o.back.push(Sprite::new(shape::RING, x, y, s * (0.35 + 0.55 * ease_out(v)), 0.0, WHITE, col, 0.85 * (1.0 - v).powi(2)).k([0.06 * (1.0 - v) + 0.01, 0.0, 0.0, 0.0]));
    for j in 0..8u32 {
        let k = id * 19 + j;
        let a = (j as f32 + 0.6 * rnd(440, k)) / 8.0 * TAU;
        let far = s * (0.40 + (0.35 + 0.30 * rnd(441, k)) * ease_out(v));
        let c = PASTEL[(id + j) as usize % 6];
        let sh = if j % 2 == 0 { shape::STAR } else { shape::SPARK };
        o.front.push(Sprite::new(sh, x + a.cos() * far, y + a.sin() * far, s * if j % 2 == 0 { 0.055 } else { 0.13 } * (1.0 - v * 0.5), v * 4.0 + a, mix3(c, WHITE, 0.45), c, 1.0 - v * v));
    }
}

// 線から: 光る線が左右に伸び、線の中から字がせり上がる / 字が線に沈み、線が縮む。2 行以上なら行ごとに線を引く
fn line(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let k = if out { 1.0 - t } else { t };
    let ext = ease_out(span(0.0, 0.34, k));
    let gone = smooth(0.80, 1.0, k);
    let rows = c.glyphs.iter().map(|g| g.line + 1).max().unwrap_or(0);
    for row in 0..rows {
        let own = || c.glyphs.iter().enumerate().filter(move |(_, g)| g.line == row);
        // 行の左端・右端・下端
        let (a, b, y0) = own().fold((f32::MAX, f32::MIN, f32::MIN), |m, (_, g)| (m.0.min(g.cx - g.w * 0.5), m.1.max(g.cx + g.w * 0.5), m.2.max(g.cy + g.h * 0.5)));
        if a >= b {
            continue;
        }
        let (mid, y0) = ((a + b) * 0.5, y0 + 0.02 * c.s);
        let half = (b - a) * 0.5 + 0.45 * c.s;
        for (i, g) in own() {
            let q = ((g.cx - mid) / ((b - a) * 0.5).max(1.0)).abs().min(1.0);
            let u = span(0.22 + 0.22 * q, 0.62 + 0.24 * q, k);
            let l = &mut o.looks[i];
            l.dy = (y0 - g.cy + g.h * 0.5 + 0.10 * c.s) * (1.0 - back(u)) * 0.98;
            l.ink = Ink { kind: ink::CLIP, p: [y0 - l.dy, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], tint: 0.22 * (1.0 - smooth(0.2, 1.0, u)), ..Look::rest().ink };
            l.alpha = if u > 0.0 { 1.0 } else { 0.0 };
            if gone > 0.0 {
                l.ink.kind = ink::PLAIN;
            }
        }
        let a = (1.0 - gone) * smooth(0.0, 0.04, k);
        if a <= 0.0 || ext <= 0.0 {
            continue;
        }
        let w = half * ext * (1.0 + 0.10 * gone);
        let th = (0.016 * c.s).max(1.0);
        o.front.push(Sprite::scaled(shape::GLOW, mid, y0, w * 1.12, 0.26 * c.s, 0.0, [0.86, 0.88, 1.0], LAV, 0.55 * a));
        let mut bar = Sprite::scaled(shape::BAR, mid, y0, w, th, 0.0, WHITE, [0.88, 0.92, 1.0], a);
        bar.k = [th / w, th / w, 0.0, 0.0];
        bar.soft = 1.0 / w;
        o.front.push(bar);
        for side in [-1.0f32, 1.0] {
            let r = c.s * (0.34 + 0.10 * (t * 40.0).sin()) * (1.0 - 0.5 * smooth(0.34, 0.6, k)) * (1.0 - gone);
            o.front.push(Sprite::new(shape::SPARK, mid + side * w, y0, r, 0.0, CREAM, GOLD, a));
        }
        if out {
            continue;
        }
        for j in 0..((5 * n / rows) as f32 * c.many).min(120.0) as u32 {
            let id = c.seed + row as u32 * 500 + j;
            let v = (k - 0.10 - 0.56 * rnd(450, id)) / 0.24;
            if (0.0..1.0).contains(&v) {
                let x = mid + (rnd(451, id) - 0.5) * 2.0 * half * ext;
                let y = y0 - c.s * (0.10 + 0.75 * rnd(452, id)) * v;
                let col = PASTEL[j as usize % 6];
                o.front.push(Sprite::new(shape::SPARK, x, y, c.s * (0.05 + 0.10 * rnd(453, id)) * bell(v), 0.0, mix3(col, WHITE, 0.5), col, bell(v)));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 字の画像を変える

// グリッチ: 横にずれて色が割れ、四角いノイズの中から字が組み上がる
fn glitch(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let g = if out { smooth(0.0, 0.88, t) } else { 1.0 - smooth(0.12, 1.0, t) };
    // 1 秒に 16 回くらい、ぱっぱっと切り替わる
    let tick = (t * 14.0).floor();
    let id = c.seed.wrapping_add(tick as u32 * 97 + if out { 5000 } else { 0 });
    let split = c.s * (0.004 + 0.16 * g * rnd(540, id)) * smooth(0.0, 0.08, g);
    for l in &mut o.looks {
        l.ink = Ink { kind: ink::GLITCH, p: [g, id as f32 % 65536.0, split, c.h, 0.0, 0.0, 0.0, 0.0], ..Look::rest().ink };
        l.alpha = if g < 0.995 { 1.0 } else { 0.0 };
    }
    // 色の付いた四角いノイズ
    let n = ((c.w / c.s + 1.0) * (c.h / c.s + 0.4) * 4.5 * c.many).min(200.0);
    let on = smooth(0.0, 0.05, t) * (1.0 - smooth(0.95, 1.0, t));
    for i in 0..(n * g * on) as u32 {
        let k = id.wrapping_mul(31).wrapping_add(i);
        let (w, h) = (c.s * (0.10 + 0.30 * rnd(541, k)), c.s * (0.018 + 0.026 * rnd(542, k)));
        let (x, y) = ((rnd(543, k) - 0.5) * (c.w + 0.5 * c.s), (rnd(544, k) - 0.5) * (c.h + 0.3 * c.s));
        let col = [[0.10, 0.95, 1.0], [1.0, 0.16, 0.62], WHITE][if rnd(545, k) < 0.12 { 2 } else { (k % 2) as usize }];
        let mut b = Sprite::scaled(shape::BAR, x, y, w, h, 0.0, col, col, 0.85);
        b.k = [h / w, 0.02, 0.0, 0.0];
        b.soft = 0.6 / w;
        o.front.push(b);
    }
}

/// 折り紙の色
const PAPERS: [[f32; 3]; 7] = [[0.98, 0.45, 0.52], [1.0, 0.68, 0.32], [0.98, 0.80, 0.30], [0.42, 0.78, 0.53], [0.36, 0.68, 0.95], [0.66, 0.53, 0.93], [0.96, 0.55, 0.80]];

// 折り紙: たたんだ折り紙が横に、縦に開いて、字の書かれた紙になる / 同じ道をたどってたたまれる
fn origami(t: f32, out: bool, keep: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    // 紙を残さないときは、開き終わってから紙だけが薄れる（退場は逆）
    let fade = if keep { 0.0 } else { 0.14 };
    let k = if out { 1.0 - t } else { t };
    let sheet = if keep { 1.0 } else { 1.0 - smooth(1.0 - fade, 1.0, k) };
    let k = span(0.0, 1.0 - fade, k);
    for (i, g) in c.glyphs.iter().enumerate() {
        // 退場も左の字から
        let q = if out { 1.0 - order(i, n) } else { order(i, n) };
        let u = span(0.42 * q, 0.42 * q + 0.58, k);
        let (o1, o2) = (ease_in_out(span(0.24, 0.62, u)), ease_in_out(span(0.58, 1.0, u)));
        let (hw, hh) = ((g.w.max(0.8 * c.s)) * 0.5 * 0.99, (g.h.max(0.8 * c.s) * 0.5 * 0.99).min(0.62 * c.s.max(g.h)));
        let l = &mut o.looks[i];
        let side = if i % 2 == 0 { -1.0 } else { 1.0 };
        let pop = back(span(0.0, 0.26, u)).max(0.0);
        l.rot = side * (1.4 * (1.0 - ease_in_out(span(0.0, 0.42, u))) + 0.05 * sheet);
        (l.sx, l.sy) = (pop.max(0.01), pop.max(0.01));
        // たたんだ紙の真ん中が、開くにつれて全体の真ん中へ動く
        (l.dx, l.dy) = (hw * 0.5 * (1.0 - o1), hh * 0.5 * (1.0 - o2));
        l.alpha = if u > 0.0 { 1.0 } else { 0.0 };
        l.ink = Ink { kind: ink::PAPER, p: [o1, o2, sheet, hw, hh, 0.0, 0.0, 0.0], light: PAPERS[(i + c.seed as usize) % 7], ..Look::rest().ink };
    }
}

// 歩く猫: 猫が文字の上を歩き、足もとに字が出てくる / 歩いたあとの字が、ころんと落ちる。
// 行がいくつあっても、猫は 1 匹で一番上の行を歩く（下の行にも猫を出すと、上の行の字が隠れる）
fn walking_cat(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let (a, b, top) = c.glyphs.iter().fold((f32::MAX, f32::MIN, f32::MAX), |m, g| (m.0.min(g.cx - g.w * 0.5), m.1.max(g.cx + g.w * 0.5), m.2.min(g.cy)));
    if a >= b {
        return;
    }
    let top = top - 0.44 * c.s;
    let size = 1.12 * c.s;
    // 縦書き: 猫は一番上を横に歩き、字は順に出てくる
    let tall = c.glyphs.iter().all(|g| g.line == 0) && c.h > c.w.max(1.6 * c.s);
    // 猫の通り道。長い文でも字の動きが速くなりすぎないように、1 文字の動く時間を先に決め、最後の字が間に合う速さで歩く
    let (from, way) = (a - 1.15 * c.s, b - a + 2.2 * c.s);
    let dt = if out { (1.8 * c.s / way).max(0.20) } else { (1.35 * c.s / way).max(0.12) };
    let v = way.max((b - a + if out { 0.9 } else { 0.3 } * c.s) / (0.97 - dt));
    let x = from + v * t;
    for (i, g) in c.glyphs.iter().enumerate() {
        let at = if tall { mix(a - 0.4 * c.s, b - 0.5 * c.s, order(i, n)) } else { g.cx };
        let l = &mut o.looks[i];
        let press = (-((x - g.cx) / (0.31 * c.s)).powi(2)).exp() * 0.045 * c.s;
        if !out {
            let k = (t - (at - 0.36 * c.s - from) / v) / dt;
            let up = back(k * 1.1);
            l.alpha = smooth(0.0, 0.22, k);
            l.sy = up.clamp(0.4, 1.12);
            l.dy = (1.0 - up) * 0.62 * c.s + press + (1.0 - l.sy) * 0.4 * c.s;
        } else {
            let z = ((t - (at + 0.25 * c.s - from) / v) / dt).max(0.0);
            l.alpha = 1.0 - smooth(0.55, 1.0, z);
            l.rot = z * z * if i % 2 == 0 { 1.1 } else { -0.9 };
            l.dy = press + z * z * 2.6 * c.s;
        }
    }
    // 歩き始めと終わりは、ふわっと現れて消える
    let a = smooth(0.0, 0.05, t) * (1.0 - smooth(b + 0.45 * c.s, b + 1.05 * c.s, x));
    if a <= 0.0 {
        return;
    }
    // 通ったあとの小さな星
    for j in 0..(9.0 * c.many) as u32 {
        let f = t * 9.0 + j as f32 / 9.0;
        let (q, id) = (f - f.floor(), c.seed + f as u32 * 11 + j * 131);
        let (px, py) = (x - 0.62 * c.s - (1.0 * q + 0.27 * rnd(550, id)) * c.s, top + 0.09 * c.s - (0.40 * rnd(551, id) + 0.20 * q) * c.s);
        o.front.push(Sprite::new(shape::STAR, px, py, c.s * (0.05 + 0.05 * rnd(552, id)), q * 3.0, [1.0, 0.86, 0.50], [1.0, 0.70, 0.55], (1.0 - q) * smooth(0.0, 0.2, q) * a));
    }
    let blink = 1.0 - smooth(0.0, 0.035, (t - 0.45).abs());
    let mut cat = Sprite::scaled(shape::CAT_WALK, x, top - 0.52 * size + 0.03 * c.s, 1.12 * size, 0.86 * size, 0.0, [0.86, 0.42, 0.52], WHITE, a);
    cat.k = [t * v / (1.55 * size), blink, 0.0, 0.0];
    o.front.push(cat);
}

// 手書き: 光るペン先が、書き順どおりに 1 画ずつ書いていく / 書いた順に薄れる
fn write(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    // 線を引く時間と、次の線へ移る時間の合計（文字の大きさを 1 とした長さ）
    let total: f32 = c.glyphs.iter().map(|g| g.map.strokes().total).sum::<f32>().max(1e-3);
    if out {
        let mut at = 0.0;
        for (l, g) in o.looks.iter_mut().zip(c.glyphs) {
            let own = g.map.strokes().total.max(1e-3);
            l.ink = Ink { kind: ink::WRITE, p: [2.0, (t * (total + own * 0.4) - at) / own - 0.12, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], ..Look::rest().ink };
            at += own;
        }
        return;
    }
    // 最後の 1 割は、ぬれた色が落ち着く間
    let now = span(0.02, 0.90, t) * total;
    let wet = 0.16 * total;
    let mut at = 0.0;
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = g.map.strokes();
        let own = q.total.max(1e-3);
        // 書き終わったあとも、ぬれた色は乾き続ける
        let k = (now + (t - 0.90).max(0.0) / 0.10 * (wet + 0.02 * total) - at) / own;
        let l = &mut o.looks[i];
        l.ink = Ink { kind: ink::WRITE, p: [k, -1.0, wet / own, 0.0, 0.0, 0.0, 0.0, 0.0], light: GOLD, ..Look::rest().ink };
        l.alpha = if k > 0.0 { 1.0 } else { 0.0 };
        if let Some(p) = q.at(now - at).filter(|_| t < 0.90 && t > 0.02) {
            let (x, y) = (g.cx + p[0], g.cy + p[1]);
            o.front.push(Sprite::new(shape::GLOW, x, y, 0.26 * c.s, 0.0, GOLD, [1.0, 0.70, 0.40], 0.6));
            o.front.push(Sprite::new(shape::SPARK, x, y, 0.24 * c.s, 0.0, CREAM, WHITE, 0.95));
        }
        at += own;
    }
}

// タイプライター: カーソルのうしろに 1 文字ずつ打ち込む / 後ろから 1 文字ずつ消す
fn typewriter(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    if n == 0 {
        return;
    }
    // 打つ間隔には、人が打つようなむらを付ける
    let gap = |i: usize| 0.6 + 0.8 * rnd(560, c.seed + i as u32) + if i > 0 && i % 5 == 3 { 0.7 } else { 0.0 };
    let sum: f32 = (0..n).map(gap).sum();
    let mut at = 0.0;
    let mut cursor = (c.glyphs[0].cx - c.glyphs[0].w * 0.5, 0usize);
    for (i, g) in c.glyphs.iter().enumerate() {
        let l = &mut o.looks[i];
        let shown = if out {
            let left = n as f32 * (1.0 - span(0.14, 0.92, t));
            (i as f32) < left.ceil()
        } else {
            at += gap(i);
            let k = (t - 0.10 - 0.68 * at / sum) / 0.09;
            // 打った瞬間は明るく、少し沈んで戻る
            let hit = 1.0 - smooth(0.0, 1.0, k);
            l.dy = 0.04 * c.s * hit;
            (l.sx, l.sy) = (1.0 + 0.10 * hit, 1.0 + 0.10 * hit);
            l.ink = Ink { tint: 0.75 * hit, light: GOLD, ..Look::rest().ink };
            k >= 0.0
        };
        l.alpha = if shown { 1.0 } else { 0.0 };
        if shown {
            cursor = (g.cx + g.w * 0.5, i);
        }
    }
    let busy = if out { t > 0.10 } else { (0.08..0.84).contains(&t) };
    if (busy || (t * 9.0).fract() < 0.55) && (0.02..0.97).contains(&t) {
        let g = &c.glyphs[cursor.1];
        let (w, h) = (0.034 * c.s, 0.46 * c.s);
        // 縦書きのように下へ並ぶ字では、字の下に横向きの線
        let down = c.glyphs.iter().all(|v| v.line == 0) && c.h > c.w.max(1.6 * c.s);
        let (x, y, rx, ry) = if down { (g.cx, if cursor.0 > c.glyphs[0].cx - c.glyphs[0].w * 0.49 { g.cy + g.h * 0.5 } else { g.cy - g.h * 0.5 }, h, w) } else { (cursor.0 + 0.05 * c.s, g.cy, w, h) };
        let mut b = Sprite::scaled(shape::BAR, x, y, rx, ry, 0.0, [1.0, 0.86, 0.45], [1.0, 0.80, 0.40], 0.95);
        b.k = [ry / rx, 0.2, 0.0, 0.0];
        b.soft = 0.8 / rx;
        o.front.push(b);
    }
}

// ---------------------------------------------------------------------------------------------
// ここから果物と野菜（絵は `fruit`）

type Duo = [[f32; 3]; 2];

/// 果汁のしずく。`a` は進む向き（丸い側を向ける）
fn juice(x: f32, y: f32, r: f32, a: f32, c: Duo, alpha: f32) -> Sprite {
    Sprite::new(shape::DROP, x, y, r, a - PI / 2.0, c[0], c[1], alpha)
}

/// 上へはじけて落ちるしぶき（`v` = 0〜1）
#[allow(clippy::too_many_arguments)]
fn spray(o: &mut Show, id: u32, x: f32, y: f32, v: f32, s: f32, c: Duo, n: u32) {
    if !(0.0..1.0).contains(&v) {
        return;
    }
    for j in 0..n {
        let k = id * 23 + j;
        let a = -PI * (0.06 + 0.88 * (j as f32 + rnd(700, k)) / n as f32);
        let far = s * (0.22 + (0.40 + 0.45 * rnd(701, k)) * ease_out(v));
        let (dx, dy) = (a.cos() * far * 1.15, a.sin() * far * 0.95 + 0.85 * s * v * v);
        let dir = (a.sin() * (1.0 - v) + 1.7 * v).atan2(a.cos() * (1.0 - 0.5 * v));
        o.front.push(juice(x + dx, y + dy, s * (0.050 + 0.065 * rnd(702, k)) * (1.0 - 0.5 * v), dir, c, 1.0 - v * v));
    }
}

/// 葉の束（にんじん・パイナップルの頭）: 付け根 (x, y) から、上（`rot` だけ傾けて）へ扇に開く
fn tuft(o: &mut Show, x: f32, y: f32, l: f32, rot: f32, n: i32, wide: f32) {
    if l < 0.5 {
        return;
    }
    let c = paint::LEAF;
    // 外の葉から描き、真ん中をいちばん手前に
    for i in (0..=n).rev() {
        for side in if i == 0 { &[0.0f32][..] } else { &[-1.0f32, 1.0][..] } {
            let a = rot + side * i as f32 * wide - PI / 2.0;
            let len = l * (1.0 - 0.13 * i as f32);
            let (cx, cy) = (x + a.cos() * len * 0.92, y + a.sin() * len * 0.92);
            o.front.push(Sprite::scaled(shape::LEAF, cx, cy, len, len * 0.46, a, mix3(c[0], c[1], 0.12 * i as f32), c[1], 1.0));
        }
    }
}

/// 着いたあとの、ゼリーのようなゆれ（`w` = 着いてから 0〜1）。(横, 縦) の倍率
fn wobble(w: f32, k: f32) -> (f32, f32) {
    let e = k * (-w * 5.0).exp() * (w * 17.0).cos() * (1.0 - smooth(0.75, 1.0, w));
    (1.0 + e, 1.0 - 1.1 * e)
}

/// 縦に並ぶ 1 列の字（縦書き）か
fn upright(c: &Ctx) -> bool {
    c.glyphs.iter().all(|g| g.line == 0) && c.h > c.w.max(1.6 * c.s)
}

// レモン: 半分に切ったレモンが字の上を動き、横からぎゅっと絞られ、しずくが落ちて字になる / 字がしずくになって落ちる
fn lemon(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let col = paint::LEMON;
    if n == 0 {
        return;
    }
    if !out {
        const FROM: f32 = 0.10;
        const LAST: f32 = 0.50;
        const FALL: f32 = 0.12;
        let top = c.glyphs.iter().map(|g| g.cy - 0.5 * g.h).fold(f32::MAX, f32::min);
        // レモンの位置: いま絞る字の上（次の字へなめらかに移る）
        let f = ((t - FROM) / LAST).clamp(0.0, 1.0) * (n - 1) as f32;
        let i = (f as usize).min(n - 1);
        let next = &c.glyphs[(i + 1).min(n - 1)];
        let part = f - i as f32;
        let x = mix(c.glyphs[i].cx, next.cx, ease_in_out(part));
        let press = if n == 1 { bell(span(0.06, 0.20, t)) } else { (1.0 - part.min(1.0 - part) * 3.2).max(0.0) * smooth(0.06, 0.10, t) * (1.0 - smooth(FROM + LAST, FROM + LAST + 0.06, t)) };
        let (come, go) = (back(span(0.0, 0.09, t)), ease_in_out(span(FROM + LAST + 0.02, FROM + LAST + 0.16, t)));
        let y = top - 0.60 * c.s - 0.06 * c.s * (1.0 - press) - 1.3 * c.s * go;
        if come > 0.0 && go < 1.0 {
            let r = 0.60 * c.s * come;
            o.front.push(Sprite::scaled(shape::LEMON, x + 0.5 * c.s * go, y, r * (1.0 - 0.18 * press), r * (1.0 + 0.04 * press), -0.16 + 0.14 * (t * 40.0).sin() * (1.0 - press) + 0.8 * go, col[0], col[1], 1.0 - smooth(0.6, 1.0, go)).k([1.0, 0.0, 0.0, 0.07]));
        }
        for (i, g) in c.glyphs.iter().enumerate() {
            let t0 = FROM + LAST * order(i, n);
            let l = &mut o.looks[i];
            let v = (t - t0) / FALL;
            let w = ((t - t0 - FALL) / (0.97 - FROM - LAST - FALL)).min(1.0);
            if (0.0..1.0).contains(&v) {
                let y = mix(top - 0.24 * c.s, g.cy, v * v);
                o.front.push(juice(g.cx, y, c.s * (0.10 + 0.05 * v), PI / 2.0, col, smooth(0.0, 0.15, v)));
            }
            if w < 0.0 {
                l.alpha = 0.0;
                continue;
            }
            (l.sx, l.sy) = wobble(w, 0.36);
            l.dy = 0.22 * c.s * (1.0 - l.sy);
            l.alpha = smooth(0.0, 0.06, w);
            l.ink.light = [1.0, 0.88, 0.30];
            l.ink.tint = 0.95 * (1.0 - smooth(0.10, 0.80, w));
            l.glow = 0.5 * (1.0 - w).powi(2);
            l.glow_color = [1.0, 0.93, 0.55];
            spray(o, c.seed + i as u32, g.cx, g.cy + 0.10 * c.s, w / 0.62, c.s, col, 8);
        }
    } else {
        for (i, g) in c.glyphs.iter().enumerate() {
            let u = (t - 0.42 * order(i, n)) / 0.58;
            if u <= 0.0 {
                continue;
            }
            let l = &mut o.looks[i];
            // しぼんでしずくに、しずくが落ちてはじける
            let k = ease_in_out(span(0.0, 0.32, u));
            (l.sx, l.sy) = (mix(1.0, 0.30, k), mix(1.0, 0.42, k));
            l.ink.light = [1.0, 0.86, 0.26];
            l.ink.tint = smooth(0.0, 0.24, u);
            l.alpha = 1.0 - smooth(0.24, 0.34, u);
            let v = span(0.34, 0.90, u);
            let (x, y) = (g.cx, g.cy + 2.0 * c.s * v * v);
            if u > 0.20 && u < 0.90 {
                o.front.push(juice(x, y, 0.27 * c.s * smooth(0.18, 0.36, u) * (1.0 - 0.25 * v), PI / 2.0, col, 1.0 - smooth(0.84, 0.90, u)));
            }
            spray(o, c.seed + i as u32, g.cx, g.cy + 2.0 * c.s, (u - 0.84) / 0.16, 0.8 * c.s, col, 7);
        }
    }
}

// オレンジ: 輪切りが字の前を転がり、通ったあとに字が現れる / もう一度転がって、字を連れていく
fn orange(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let (cut, col) = (paint::ORANGE_CUT, paint::ORANGE);
    let tall = upright(c);
    let r = 0.60 * c.s;
    // 行ごとに 1 枚（縦書きは、列を上から下へ）
    let rows = c.glyphs.iter().map(|g| g.line + 1).max().unwrap_or(0);
    let along = |g: &Glyph| if tall { g.cy } else { g.cx };
    for row in 0..rows {
        let own = || c.glyphs.iter().enumerate().filter(move |(_, g)| g.line == row);
        let (a, b) = own().fold((f32::MAX, f32::MIN), |m, (_, g)| (m.0.min(along(g) - 0.5 * if tall { g.h } else { g.w }), m.1.max(along(g) + 0.5 * if tall { g.h } else { g.w })));
        if a >= b {
            continue;
        }
        let side = own().map(|(_, g)| if tall { g.cx } else { g.cy }).sum::<f32>() / own().count().max(1) as f32;
        let late = 0.10 * row as f32 / rows as f32;
        let (from, way) = (a - 1.1 * c.s, b - a + 2.2 * c.s);
        // 長い文でも、1 文字の動く時間は短くしすぎない
        let dt = (0.95 * c.s / way).max(0.20);
        let v = way.max((b - a + 1.0 * c.s) / (0.96 - late - dt));
        let x = from + v * (t - late).max(0.0);
        for (i, g) in own() {
            let k = (t - late - (along(g) + 0.05 * c.s - from) / v) / dt;
            let l = &mut o.looks[i];
            let id = c.seed + i as u32;
            if !out {
                if k <= 0.0 {
                    l.alpha = 0.0;
                    continue;
                }
                let w = k.min(1.0);
                let (sx, sy) = wobble(w, 0.30);
                let grow = mix(0.45, 1.0, back(w * 2.2));
                let grow = mix(grow, 1.0, smooth(0.75, 1.0, w));
                (l.sx, l.sy) = (sx * grow, sy * grow);
                l.rot = -0.65 * (1.0 - ease_out(w * 1.6));
                l.alpha = smooth(0.0, 0.10, w);
                l.ink.light = [1.0, 0.64, 0.20];
                l.ink.tint = 0.95 * (1.0 - smooth(0.12, 0.85, w));
                l.glow = 0.5 * (1.0 - w).powi(2);
                l.glow_color = [1.0, 0.78, 0.42];
                spray(o, id, g.cx, g.cy + 0.12 * c.s, w / 0.75, c.s, col, 6);
            } else if k > -0.10 {
                // 輪切りにくっついて回り、小さくなる
                let w = span(-0.10, 0.75, k);
                let (dx, dy) = (x - along(g), 0.0);
                let pull = smooth(0.10, 0.60, w);
                let (dx, dy) = (dx * pull + (w * 7.0).sin() * 0.30 * c.s * pull * (1.0 - w), dy - (w * 7.0).cos() * 0.30 * c.s * pull * (1.0 - w));
                (l.dx, l.dy) = if tall { (dy, dx) } else { (dx, dy) };
                l.rot = 5.5 * w * w;
                (l.sx, l.sy) = (mix(1.0, 0.15, w), mix(1.0, 0.15, w));
                l.alpha = 1.0 - smooth(0.70, 1.0, w);
                l.ink.light = [1.0, 0.64, 0.20];
                l.ink.tint = smooth(0.0, 0.45, w);
                spray(o, id, g.cx, g.cy, w, c.s, col, 6);
            }
        }
        let show = smooth(a - 1.1 * c.s, a - 0.5 * c.s, x) * (1.0 - smooth(b + 0.5 * c.s, b + 1.1 * c.s, x));
        if show > 0.0 {
            let (px, py) = if tall { (side, x) } else { (x, side) };
            o.front.push(Sprite::new(shape::CITRUS, px, py + 0.03 * c.s * (x / r * 3.0).sin(), r, x / r, cut[0], cut[1], show).k([0.0, 0.0, 0.0, 0.07]));
        }
    }
}

// りんご: 1 つずつ落ちてきて弾み、字に変わる / しゃくしゃくとかじられて、なくなる
fn apple(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let col = paint::APPLE;
    let bits: Duo = [[1.0, 0.98, 0.86], [1.0, 0.88, 0.58]];
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let q = order(i, n);
        let l = &mut o.looks[i];
        if !out {
            let u = (t - 0.48 * q) / 0.52;
            const LAND: f32 = 0.30;
            const TURN: f32 = 0.56;
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            if u < TURN {
                l.alpha = 0.0;
                let r = 0.50 * c.s;
                let (y, sq) = if u < LAND {
                    let v = u / LAND;
                    (-2.4 * c.s * (1.0 - v * v), -0.10 * v)
                } else {
                    let v = (u - LAND) / (TURN - LAND);
                    (-0.46 * c.s * 4.0 * v * (1.0 - v), 0.26 * (1.0 - v.min(1.0 - v) * 7.0).max(0.0))
                };
                o.front.push(Sprite::scaled(shape::APPLE, g.cx, g.cy + y + 0.4 * r * sq.max(0.0), r * (1.0 + sq), r * (1.0 - sq), 0.22 * (u * 14.0 + rnd(710, id) * 6.0).sin(), col[0], col[1], smooth(0.0, 0.06, u)).k([0.0, 0.0, 0.0, 0.07]));
            } else {
                let w = ((u - TURN) / (1.0 - TURN)).min(1.0);
                let k = mix(back(w * 1.8), 1.0, smooth(0.8, 1.0, w));
                let (sx, sy) = wobble(w, 0.20);
                (l.sx, l.sy) = ((k * sx).max(0.02), (k * sy).max(0.02));
                l.ink.light = [1.0, 0.34, 0.36];
                l.ink.tint = 0.95 * (1.0 - smooth(0.10, 0.80, w));
                l.glow = 0.6 * (1.0 - w).powi(2);
                l.glow_color = [1.0, 0.60, 0.58];
                // 葉がひらひら
                let v = w / 0.95;
                if v < 1.0 {
                    let a = paint::LEAF;
                    o.front.push(Sprite::new(shape::LEAF, g.cx + c.s * (0.16 + 0.35 * v + 0.10 * (v * 9.0).sin()), g.cy - c.s * (0.45 + 0.35 * v - 0.55 * v * v), 0.17 * c.s, v * 5.0 - 0.4, a[0], a[1], 1.0 - smooth(0.6, 1.0, v)));
                }
                spray(o, id, g.cx, g.cy, w / 0.6, c.s, col, 7);
            }
        } else {
            let u = (t - 0.40 * q) / 0.60;
            if u <= 0.0 {
                continue;
            }
            let (hw, hh) = (0.5 * g.w.max(0.6 * c.s), 0.5 * g.h);
            l.ink = Ink { kind: ink::BITE, p: [(u - 0.10).clamp(0.0, 0.90) / 0.90, smooth(0.0, 0.13, u), hw, hh, g.cx, g.cy, 0.0, 0.0], light: bits[0], ..Look::rest().ink };
            l.alpha = 1.0 - smooth(0.90, 1.0, u);
            // かじるたびに、ぴくっと動く
            for (j, b) in BITES.iter().enumerate() {
                let v = (u - 0.10 - 0.216 * j as f32) / 0.27;
                if (0.0..1.0).contains(&v) {
                    let k = (-v * 9.0).exp() * (v * 34.0).cos();
                    let l = &mut o.looks[i];
                    l.dx += -b[0] * 0.05 * c.s * k;
                    l.rot += b[0] * 0.09 * k;
                    spray(o, id * 5 + j as u32, g.cx + b[0] * hw * 0.5, g.cy + b[1] * hh * 0.5, v / 0.95, 0.8 * c.s, bits, 5);
                }
            }
        }
    }
}

/// りんごをかじる所（まとまりの中。-1〜1）
const BITES: [[f32; 2]; 4] = [[0.74, -0.60], [0.68, 0.56], [-0.40, -0.54], [-0.50, 0.60]];

// ぶどう: 粒が字の形に実って、字になる / 字が粒になって、ころころ落ちる
fn grapes(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let m = per(n, 44, 900, c.many);
    let cols = [paint::GRAPE, paint::GRAPE, paint::GRAPE_RED, paint::GRAPE, paint::MUSCAT];
    for (i, g) in c.glyphs.iter().enumerate() {
        let q = order(i, n);
        let l = &mut o.looks[i];
        let u = (t - 0.36 * q) / 0.64;
        l.ink.light = [0.62, 0.40, 0.90];
        l.glow_color = LAV;
        if !out {
            l.alpha = smooth(0.52, 0.72, u);
            l.ink.tint = 1.0 - smooth(0.66, 0.98, u);
            l.glow = 0.6 * bell(span(0.55, 1.0, u));
            let k = 1.0 + 0.08 * bell(span(0.55, 0.90, u));
            (l.sx, l.sy) = (k, k);
        } else {
            l.alpha = 1.0 - smooth(0.14, 0.30, u);
            l.ink.tint = smooth(0.0, 0.18, u);
        }
        if u <= 0.0 {
            if !out {
                l.alpha = 0.0;
            }
            continue;
        }
        // 上に小さな葉
        let lf = if out { back(span(0.0, 0.14, u)) * (1.0 - smooth(0.40, 0.60, u)) } else { back(span(0.05, 0.22, u)) * (1.0 - smooth(0.70, 0.90, u)) };
        if lf > 0.0 {
            let (a, y) = (paint::LEAF, g.cy - 0.52 * g.h - if out { 0.5 * c.s * smooth(0.30, 0.60, u) } else { 0.0 });
            for (side, r) in [(1.0f32, 0.19f32), (-1.0, 0.15)] {
                let ang = -0.45 * side + if side < 0.0 { PI } else { 0.0 } + 0.10 * (u * 17.0).sin();
                let r = r * c.s * lf.max(0.02);
                o.back.push(Sprite::new(shape::LEAF, g.cx + ang.cos() * r, y + ang.sin() * r, r, ang, a[0], a[1], 1.0));
            }
        }
        for j in 0..m {
            let id = c.seed + (i * 151 + j) as u32;
            let p = pick(g, id);
            let size = c.s * (0.062 + 0.040 * rnd(720, id));
            let col = cols[(rnd(721, id) * 5.0) as usize % 5];
            // 上から順に実る
            let high = (0.5 + p[1] / g.h.max(1.0)).clamp(0.0, 1.0);
            if !out {
                let v = u - 0.24 * high - 0.12 * rnd(722, id);
                if v <= 0.0 || u > 0.92 {
                    continue;
                }
                let k = back(v / 0.13) * (1.0 - smooth(0.60, 0.90, u));
                if k > 0.02 {
                    o.front.push(Sprite::new(shape::BERRY, g.cx + p[0], g.cy + p[1], size * k, 0.0, col[0], col[1], 1.0));
                }
            } else {
                let k = back(span(0.0, 0.16, u - 0.05 * rnd(723, id)));
                // 下の粒から落ちて、一度弾む
                let v = (u - 0.24 - 0.20 * (1.0 - high) - 0.10 * rnd(724, id)).max(0.0) / 0.46;
                if v >= 1.0 || k <= 0.02 {
                    continue;
                }
                let floor = c.s * (0.62 - p[1] / c.s + 0.10 * rnd(725, id));
                let drop = 3.4 * c.s * v * v;
                let y = if drop < floor { drop } else { let w = v - (floor / (3.4 * c.s)).sqrt(); floor - c.s * (1.5 * w - 3.8 * w * w).max(0.0) };
                let x = c.s * (rnd(726, id) - 0.5) * 1.7 * v * v;
                o.front.push(Sprite::new(shape::BERRY, g.cx + p[0] + x, g.cy + p[1] + y, size * k, 0.0, col[0], col[1], 1.0 - smooth(0.72, 1.0, v)));
            }
        }
    }
}

// パイナップル: 皮の模様の字が葉っぱを生やして弾んで出て、模様が消える / 葉が生え、ひし形ずつ消える
fn pineapple(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let u = (t - 0.44 * order(i, n)) / 0.56;
        let l = &mut o.looks[i];
        let mut gold = Ink { kind: ink::PINE, p: [0.0, 1.0, 0.185 * c.s, 0.225 * c.s, 0.0, 0.0, 0.0, 0.0], ..Look::rest().ink };
        let top = 0.5 * g.h.min(0.92 * c.s);
        if !out {
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            // 下からぽんと跳び上がって着く
            let v = span(0.0, 0.46, u);
            let hop = 0.95 * (1.0 - ease_out(v)) - 0.52 * bell(span(0.10, 1.0, v));
            l.dy = hop * c.s;
            let w = span(0.46, 1.0, u);
            let (sx, sy) = if u > 0.46 { wobble(w, 0.26) } else { (1.0 - 0.10 * bell(v), 1.0 + 0.14 * bell(v)) };
            let k = mix(0.35, 1.0, ease_out(v * 1.6));
            (l.sx, l.sy) = (sx * k, sy * k);
            l.rot = 0.26 * (v * 7.0).sin() * (1.0 - v) * if i % 2 == 0 { 1.0 } else { -1.0 };
            l.alpha = smooth(0.0, 0.05, u);
            gold.p[0] = 1.0 - smooth(0.62, 0.96, u);
            if gold.p[0] > 0.0 {
                l.ink = gold;
            }
            l.glow = 0.35 * bell(span(0.4, 0.9, u));
            l.glow_color = GOLD;
            let leaf = back(span(0.04, 0.24, u)) * (1.0 - ease_in_out(span(0.62, 0.86, u)));
            let (x, y) = (g.cx - l.rot * top, g.cy + l.dy - top * l.sy + 0.06 * c.s);
            tuft(o, x, y, 0.25 * c.s * leaf, 0.10 * (u * 21.0).sin() * (1.0 - u), 2, 0.52);
            // 着いたときの、小さな光
            let v = (u - 0.44) / 0.40;
            if (0.0..1.0).contains(&v) {
                for j in 0..4u32 {
                    let a = (j as f32 + rnd(750, id * 7 + j)) / 4.0 * TAU;
                    let far = c.s * (0.46 + 0.22 * ease_out(v));
                    o.front.push(Sprite::new(shape::SPARK, g.cx + a.cos() * far, g.cy + a.sin() * far, 0.17 * c.s * bell(v), 0.0, CREAM, GOLD, bell(v)));
                }
            }
        } else {
            if u <= 0.0 {
                continue;
            }
            let k = smooth(0.0, 0.18, u);
            gold.p[0] = k;
            gold.p[1] = 1.0 - span(0.34, 0.94, u);
            l.ink = gold;
            let (sx, sy) = wobble(span(0.0, 0.5, u), 0.10 * k);
            (l.sx, l.sy) = (sx, sy);
            l.alpha = 1.0 - smooth(0.90, 0.98, u);
            let fly = span(0.40, 0.95, u);
            let leaf = back(span(0.02, 0.20, u)) * (1.0 - smooth(0.70, 1.0, fly));
            tuft(o, g.cx + 0.25 * c.s * fly * if i % 2 == 0 { 1.0 } else { -1.0 }, g.cy - top + 0.06 * c.s - 1.3 * c.s * fly * fly, 0.25 * c.s * leaf, 0.10 * (u * 19.0).sin() + 1.8 * fly * fly * if i % 2 == 0 { 1.0 } else { -1.0 }, 2, 0.52);
        }
    }
}

// 桃: ぱかっと割れて、中から字が出てくる / 桃に包まれて、しぼんで消える
fn peach(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let col = paint::PEACH;
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let u = (t - 0.46 * order(i, n)) / 0.54;
        let l = &mut o.looks[i];
        let r = (0.46 * g.w.hypot(g.h)).max(0.56 * c.s).min(1.6 * c.s);
        let halves = |o: &mut Show, open: f32, r: f32, y: f32, alpha: f32| {
            for side in [-1.0f32, 1.0] {
                o.front.push(Sprite::new(shape::PEACH, g.cx + side * open * 0.95 * r, y + 0.35 * r * open * open, r, side * 0.95 * open, col[0], col[1], alpha).k([side, 0.0, 0.0, 0.06]));
            }
        };
        l.ink.light = [1.0, 0.72, 0.76];
        l.glow_color = [1.0, 0.90, 0.72];
        if !out {
            if u <= 0.0 {
                l.alpha = 0.0;
                continue;
            }
            const OPEN: f32 = 0.42;
            if u < OPEN {
                l.alpha = 0.0;
                let k = back(span(0.0, 0.20, u)).max(0.02);
                let shake = 0.16 * (u * 90.0).sin() * bell(span(0.20, OPEN, u));
                let sq = 0.10 * bell(span(0.30, OPEN, u));
                o.front.push(Sprite::scaled(shape::PEACH, g.cx, g.cy - 0.35 * c.s * bell(span(0.0, 0.22, u)), r * k * (1.0 + sq), r * k * (1.0 - sq), shake, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.06]));
            } else {
                let w = ((u - OPEN) / (1.0 - OPEN)).min(1.0);
                let k = mix(mix(0.30, 1.0, back(w * 1.7)), 1.0, smooth(0.8, 1.0, w));
                let (sx, sy) = wobble(w, 0.14);
                (l.sx, l.sy) = (k * sx, k * sy);
                l.dy = -0.30 * c.s * bell(span(0.0, 0.62, w));
                l.ink.tint = 0.9 * (1.0 - smooth(0.15, 0.85, w));
                l.glow = 0.9 * (1.0 - w).powi(2);
                let open = ease_out(w * 1.3);
                let a = 1.0 - smooth(0.30, 0.62, w);
                if a > 0.0 {
                    halves(o, open, r, g.cy, a);
                }
                o.back.push(Sprite::new(shape::GLOW, g.cx, g.cy, r * (1.3 + 0.7 * open), 0.0, [1.0, 0.97, 0.82], [1.0, 0.86, 0.66], 0.85 * (1.0 - smooth(0.0, 0.7, w))));
                blossoms(o, id, g.cx, g.cy, w / 0.95, c.s);
            }
        } else {
            if u <= 0.0 {
                continue;
            }
            const SHUT: f32 = 0.34;
            let k = ease_in_out(span(0.08, SHUT, u));
            (l.sx, l.sy) = (mix(1.0, 0.42, k), mix(1.0, 0.42, k));
            l.ink.tint = 0.8 * k;
            l.alpha = 1.0 - smooth(SHUT - 0.03, SHUT + 0.01, u);
            if u < SHUT {
                let open = 1.0 - ease_in_out(span(0.02, SHUT, u));
                halves(o, open, r, g.cy, smooth(0.0, 0.14, u));
            } else {
                let v = span(SHUT, 0.96, u);
                let k = (1.0 - ease_in_out(span(0.30, 1.0, v))) * (1.0 + 0.12 * bell(span(0.0, 0.30, v)));
                if k > 0.01 {
                    o.front.push(Sprite::new(shape::PEACH, g.cx + 0.10 * c.s * (v * 8.0).sin(), g.cy - 0.9 * c.s * v * v, r * k, 0.30 * (v * 11.0).sin(), col[0], col[1], 1.0 - smooth(0.85, 1.0, v)).k([0.0, 0.0, 0.0, 0.06]));
                }
                blossoms(o, id, g.cx, g.cy - 0.3 * c.s * v, v / 0.98, c.s);
            }
        }
    }
}

/// 桃の花びらが散る
fn blossoms(o: &mut Show, id: u32, x: f32, y: f32, v: f32, s: f32) {
    if !(0.0..1.0).contains(&v) {
        return;
    }
    for j in 0..9u32 {
        let k = id * 29 + j;
        let a = (j as f32 + 0.8 * rnd(730, k)) / 9.0 * TAU;
        let far = s * (0.30 + (0.40 + 0.45 * rnd(731, k)) * ease_out(v));
        let flip = (v * 8.0 + rnd(732, k) * 6.0).cos();
        let r = s * (0.055 + 0.035 * rnd(733, k)) * (1.0 - smooth(0.65, 1.0, v));
        o.front.push(Sprite::scaled(shape::PETAL, x + a.cos() * far * 1.2, y + a.sin() * far + 0.35 * s * v * v, r * (0.25 + 0.75 * flip.abs()), r, a + v * 5.0, [1.0, 0.84, 0.90], [1.0, 0.54, 0.68], 1.0));
    }
}

// さくらんぼ: 2 文字ずつ茎でつながって、揺れながら下りてくる / 茎に引かれて、揺れながら上がっていく
fn cherries(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let tall = upright(c);
    // 組: 同じ行の、となりどうしの 2 文字（縦書きは 1 文字ずつ）
    let mut pairs: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        match pairs.last_mut() {
            Some(p) if !tall && p.len() == 1 && c.glyphs[p[0]].line == c.glyphs[i].line => p.push(i),
            _ => pairs.push(vec![i]),
        }
    }
    let m = pairs.len();
    for (j, pair) in pairs.iter().enumerate() {
        let u = (t - 0.34 * order(j, m)) / 0.66;
        let head = |i: usize| c.glyphs[i].cy - 0.46 * c.glyphs[i].h.min(c.s);
        let nx = pair.iter().map(|i| c.glyphs[*i].cx).sum::<f32>() / pair.len() as f32;
        let ny = pair.iter().map(|i| head(*i)).fold(f32::MAX, f32::min) - if tall { 0.34 } else { 0.74 } * c.s;
        // 下りる量・ゆれ・茎の伸び
        let (dy, sway, stem) = if !out {
            let v = span(0.0, 0.42, u);
            let drop = 1.0 - ease_out(v) + 0.07 * (v * 9.5).sin() * (1.0 - v);
            (-3.0 * c.s * drop, 0.62 * (-3.6 * u.max(0.0)).exp() * (u * 17.0 + 0.4).cos() * (1.0 - smooth(0.78, 0.98, u)), 1.0 - ease_in_out(span(0.72, 0.92, u)))
        } else {
            let v = span(0.26, 1.0, u);
            (-3.4 * c.s * v * v, 0.40 * smooth(0.18, 0.5, u) * (u * 13.0).sin(), back(span(0.0, 0.22, u)).max(0.0))
        };
        let sway = sway * if j % 2 == 0 { 1.0 } else { -1.0 };
        let (sn, cs) = sway.sin_cos();
        let shown = if out { 1.0 - smooth(0.86, 1.0, u) } else { smooth(0.0, 0.05, u) };
        for &i in pair {
            let g = &c.glyphs[i];
            let l = &mut o.looks[i];
            if out && u <= 0.0 {
                continue;
            }
            l.alpha = shown;
            // 茎の付け根のまわりに揺れる
            let (x, y) = (g.cx - nx, g.cy - ny);
            (l.dx, l.dy) = (x * cs - y * sn - x, x * sn + y * cs - y + dy);
            l.rot = sway;
            l.ink.light = [0.96, 0.26, 0.36];
            l.ink.tint = if out { 0.9 * smooth(0.0, 0.30, u) } else { 0.95 * (1.0 - smooth(0.42, 0.88, u)) };
            if stem <= 0.01 || shown <= 0.0 {
                continue;
            }
            // 茎: 付け根から字の頭まで（登場の終わりには付け根へ縮む）
            let (hx, hy) = (g.cx - nx, head(i) - ny);
            let (ex, ey) = (hx * cs - hy * sn, hx * sn + hy * cs);
            let (ex, ey) = (ex * stem.min(1.0), ey * stem.min(1.0));
            let len = 0.5 * ex.hypot(ey);
            if len > 0.02 * c.s {
                let w = 0.022 * c.s;
                o.back.push(Sprite::scaled(shape::BAR, nx + ex * 0.5, ny + dy + ey * 0.5, w, len, (-ex).atan2(ey), [0.54, 0.76, 0.36], [0.36, 0.58, 0.26], shown).k([len / w, 0.9, 0.0, 0.0]));
            }
        }
        if stem > 0.01 && shown > 0.0 && !(out && u <= 0.0) {
            let a = paint::LEAF;
            for (ang, r) in [(-0.12f32 + sway, 0.24f32), (PI - 0.30 + sway, 0.17)] {
                let r = r * c.s * stem.min(1.15);
                o.front.push(Sprite::new(shape::LEAF, nx + ang.cos() * r, ny + dy + ang.sin() * r, r, ang, a[0], a[1], shown).k([0.0, 0.0, 0.0, 0.0]));
            }
            // 揺れが止まるころの、小さな光
            let v = (u - 0.44) / 0.30;
            if !out && (0.0..1.0).contains(&v) {
                for &i in pair {
                    let g = &c.glyphs[i];
                    o.front.push(Sprite::new(shape::SPARK, g.cx + 0.34 * c.s, g.cy - 0.30 * c.s, 0.26 * c.s * bell(v), 0.0, WHITE, PINK, bell(v)));
                }
            }
        }
    }
}

// にんじん: 葉が土から出て、すぽっと抜けて字になる / 土へもぐっていく
fn carrot(t: f32, out: bool, c: &Ctx, o: &mut Show) {
    let n = c.glyphs.len();
    let soil: Duo = [[0.62, 0.43, 0.27], [0.45, 0.29, 0.17]];
    for (i, g) in c.glyphs.iter().enumerate() {
        let id = c.seed + i as u32;
        let u = (t - 0.48 * order(i, n)) / 0.52;
        let tall = g.h.min(c.s);
        let ground = g.cy + 0.46 * tall;
        let deep = 1.06 * tall;
        let l = &mut o.looks[i];
        l.ink.light = [1.0, 0.56, 0.18];
        if u <= 0.0 {
            if !out {
                l.alpha = 0.0;
            }
            continue;
        }
        // 土の盛り上がり
        let mound = if out { smooth(0.10, 0.30, u) * (1.0 - smooth(0.78, 0.98, u)) } else { smooth(0.0, 0.10, u) * (1.0 - smooth(0.46, 0.72, u)) };
        if mound > 0.0 {
            o.back.push(Sprite::scaled(shape::GLOW, g.cx, ground, 0.62 * g.w.max(0.7 * c.s) * (0.6 + 0.4 * mound), 0.13 * c.s, 0.0, soil[0], soil[1], 0.90 * mound));
        }
        let (dy, leaf, wag, v) = if !out {
            const PULL: f32 = 0.34;
            let v = ((u - PULL) / (1.0 - PULL)).clamp(0.0, 1.0);
            let hop = deep * (1.0 - ease_out(v / 0.34)) - 0.52 * c.s * bell(v / 0.70);
            (if u < PULL { deep } else { hop }, back(span(0.0, 0.14, u)) * (1.0 - ease_in_out(span(0.45, 0.80, v))), 0.34 * (u * 75.0).sin() * bell(span(0.12, PULL, u)) + 0.20 * (v * 11.0).sin() * (1.0 - v), v)
        } else {
            let v = span(0.16, 0.56, u);
            (deep * v * v - 0.30 * c.s * bell(span(0.0, 0.30, u)), back(span(0.0, 0.14, u)) * (1.0 - smooth(0.70, 0.92, u)), 0.20 * (u * 50.0).sin() * smooth(0.5, 0.7, u) * (1.0 - smooth(0.8, 0.95, u)), v)
        };
        l.dy = dy;
        // 土より下は見えない（字の画像の中での、地面の高さ）
        if dy > -0.10 * c.s && (out || v < 0.60) {
            l.ink.kind = ink::CLIP;
            l.ink.p[0] = ground - dy;
        }
        if !out {
            let w = span(0.60, 1.0, v);
            let (sx, sy) = wobble(w, 0.22 * smooth(0.55, 0.62, v));
            (l.sx, l.sy) = if l.ink.kind == ink::CLIP { (1.0, 1.0) } else { (sx, sy) };
            l.rot = if l.ink.kind == ink::CLIP { 0.0 } else { 0.22 * ((v - 0.2) * 12.0).sin() * (1.0 - smooth(0.4, 0.95, v)) };
            l.alpha = if u < 0.34 { 0.0 } else { 1.0 };
            l.ink.tint = 0.95 * (1.0 - smooth(0.25, 0.88, v));
        } else {
            l.ink.tint = 0.95 * smooth(0.0, 0.18, u);
            l.alpha = if v >= 1.0 { 0.0 } else { 1.0 };
        }
        // 葉は、字の頭に付いて動く（地面より下へは入らない）
        let head = (g.cy - 0.5 * tall + dy).min(ground);
        let lean = l.rot * 0.5 * tall;
        tuft(o, g.cx - lean, head + 0.05 * c.s, 0.24 * c.s * leaf, wag, 1, 0.42);
        // はねる土
        let dust = if out { (u - 0.40) / 0.34 } else { (u - 0.33) / 0.42 };
        if (0.0..1.0).contains(&dust) {
            for j in 0..10u32 {
                let k = id * 31 + j;
                let a = -PI * (0.10 + 0.80 * (j as f32 + rnd(740, k)) / 10.0);
                let far = c.s * (0.30 + 0.50 * rnd(741, k)) * ease_out(dust);
                let r = c.s * (0.026 + 0.034 * rnd(742, k)) * (1.0 - 0.4 * dust);
                o.front.push(Sprite::new(shape::DISC, g.cx + a.cos() * far * 1.1, ground + a.sin() * far + 0.75 * c.s * dust * dust, r, 0.0, soil[0], soil[1], 1.0 - dust * dust));
            }
        }
    }
}

/// なめらかな雑音（0〜1）
fn vnoise(x: f32, y: f32, seed: u32) -> f32 {
    let (i, j) = (x.floor(), y.floor());
    let (fx, fy) = (x - i, y - j);
    let (u, v) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let h = |a: f32, b: f32| rnd((a as i32 + 4096) as u32 ^ (seed << 13), (b as i32 + 4096) as u32);
    mix(mix(h(i, j), h(i + 1.0, j), u), mix(h(i, j + 1.0), h(i + 1.0, j + 1.0), u), v)
}

/// 字の画像の、1 画素を変えるのに使う値（使うものだけを入れる）
#[derive(Clone, Copy, Default)]
struct Px {
    /// 文字ブロックの中心からの位置
    x: f32,
    y: f32,
    /// 雑音（0〜1）
    n: f32,
    /// ぼかした塗りの濃さ
    blur: f32,
    /// 輪郭までの距離と、輪郭の頭からの長さの割合（近くに輪郭がなければ距離が大きい）
    edge: f32,
    along: f32,
    /// 水の中の光の網の濃さ
    net: f32,
    /// にじんだ水の色と、乾く前の字の色（タイムラインの色）
    wet: [f32; 3],
    damp: [f32; 3],
}

impl Ink {
    /// 画像を `q` 倍の大きさで描いたときの値（画素の値を `q` 倍に）
    fn scaled(&self, q: f32) -> Ink {
        let mut k = *self;
        let px: &[usize] = match k.kind {
            ink::SWEEP => &[0, 2, 3],
            ink::TRACE => &[2],
            ink::GLITCH => &[2, 3],
            ink::PAPER => &[3, 4],
            ink::CLIP => &[0],
            ink::WAVE => &[0, 1],
            ink::BITE => &[2, 3, 4, 5],
            ink::PINE => &[2, 3],
            _ => &[],
        };
        px.iter().for_each(|i| k.p[*i] *= q);
        k
    }

    /// 塗りのない回（2 重の縁取り・下線の縁取りを先に描く回）に使うもの。線・にじみ・管の光は塗りの回にだけ描く
    fn under(&self) -> Ink {
        let mut k = *self;
        match k.kind {
            ink::TRACE => (k.p[3], k.p[0], k.p[4]) = (0.0, 0.0, 1.0),
            ink::TUBE => k.p[0] = 0.0,
            _ => {}
        }
        k
    }

    /// 毎コマ同じ画像になるか（開ききって、紙に乗ったままの折り紙）。同じ画像を使い回せる
    pub(crate) fn still(&self) -> bool {
        self.kind == ink::PAPER && self.p[..3].iter().all(|v| *v >= 1.0)
    }

    /// 字の画像を何分の 1 の細かさで描くか（1 = そのまま）。大きな画像を毎コマ作るもの（グリッチ・折り紙）は、8K の大きな題名でも
    /// 遅れないように、動いている間だけ粗くする。`s` は文字の大きさ、`q` は画像の細かさ
    pub(crate) fn coarse(&self, g: &Glyph, s: f32, q: f32) -> f32 {
        match self.kind {
            ink::GLITCH | ink::PAPER if !self.still() && self.extent(g, s) == Some(false) => (s * q / 480.0).round().clamp(1.0, 3.0),
            _ => 1.0,
        }
    }

    /// まとまり `g`（文字の大きさ `s`）の見え方: None = 何も見えない、Some(true) = いつもの字のまま（画像を変えなくてよい）
    fn extent(&self, g: &Glyph, s: f32) -> Option<bool> {
        let p = &self.p;
        // まとまりの画像の広がり（縁取り・影の分の余裕つき）
        let (hw, hh) = (g.w * 0.5 + 0.8 * s, g.h * 0.5 + 0.8 * s);
        let plain = self.tint <= 0.0;
        match self.kind {
            ink::PLAIN => Some(plain),
            ink::DISSOLVE if p[0] <= 0.0 => None,
            ink::DISSOLVE => Some(plain && p[0] >= 1.0),
            ink::SWEEP => {
                let near = p[0] - g.cx - p[1] * g.cy;
                let reach = hw + p[1].abs() * hh;
                // 境のやわらかさと、光の帯・虹の余韻が届く所まで
                let edge = p[2] * 0.5;
                let far = p[2].max(p[3] * 1.4).max(if p[6] > 0.5 { 1.5 * s } else { 0.0 });
                match p[5] > 0.5 {
                    true if near > reach + edge => None,
                    false if near < -reach - edge => None,
                    true => Some(plain && near < -reach - far),
                    false => Some(plain && near > reach + far),
                }
            }
            ink::BLEED if p[0] <= 0.0 => None,
            ink::BLEED => Some(plain && p[0] >= 1.0),
            ink::CLIP if g.cy - hh > p[0] => None,
            ink::CLIP => Some(plain && g.cy + hh < p[0]),
            ink::WAVE => Some(plain && p[0] == 0.0 && p[1] == 0.0 && p[3] <= 0.0),
            ink::GLITCH => Some(plain && p[0] <= 0.0),
            // 開ききって、紙も残っていない
            ink::PAPER => Some(plain && p[0] >= 1.0 && p[1] >= 1.0 && p[2] <= 0.0),
            ink::WRITE if p[0] <= 0.0 || p[1] >= 1.12 => None,
            ink::WRITE => Some(plain && p[0] >= 1.02 + p[2] && p[1] <= -0.12),
            ink::BITE if p[0] >= 1.0 => None,
            ink::BITE => Some(plain && p[0] <= 0.0 && p[1] <= 0.0),
            ink::PINE if p[1] <= 0.0 => None,
            ink::PINE => Some(plain && p[0] <= 0.0 && p[1] >= 1.0),
            _ => Some(false),
        }
    }

    /// 画像を変えられないとき（曲面に沿って曲げた文字）の、およその見える割合
    pub(crate) fn share(&self, g: &Glyph) -> f32 {
        let p = &self.p;
        match self.kind {
            ink::DISSOLVE | ink::BLEED => p[0].clamp(0.0, 1.0),
            ink::SWEEP => {
                let a = smooth(-0.5, 0.5, (p[0] - g.cx - p[1] * g.cy) / g.w.max(1.0));
                if p[5] > 0.5 { 1.0 - a } else { a }
            }
            ink::TRACE | ink::TUBE => p[1].max(p[if self.kind == ink::TUBE { 0 } else { 3 }] * 0.5).clamp(0.0, 1.0),
            ink::CLIP => smooth(-0.5, 0.5, (p[0] - g.cy) / g.h.max(1.0)),
            ink::WRITE => p[0].clamp(0.0, 1.0) * (1.0 - p[1].clamp(0.0, 1.0)),
            ink::BITE => 1.0 - p[0].clamp(0.0, 1.0),
            ink::PINE => p[1].clamp(0.0, 1.0),
            _ => 1.0,
        }
    }
}

/// 字の 1 画素を変える。`c` は元の色（プリマルチプライド。タイムラインの色）、`s` は文字の大きさ、`light` は光の色（タイムラインの色）。
/// 返すのもプリマルチプライド
#[inline]
fn ink_px(k: &Ink, c: [f32; 4], q: &Px, s: f32, light: [f32; 3], tone: &Tone) -> [f32; 4] {
    let p = &k.p;
    let tint = |c: [f32; 4], l: [f32; 3], t: f32| -> [f32; 4] { [mix(c[0], l[0] * c[3], t), mix(c[1], l[1] * c[3], t), mix(c[2], l[2] * c[3], t), c[3]] };
    let scale = |c: [f32; 4], a: f32| c.map(|v| v * a);
    // 上に重ねる（`l` はストレート）
    let over = |l: [f32; 3], a: f32, b: [f32; 4]| -> [f32; 4] { [l[0] * a + b[0] * (1.0 - a), l[1] * a + b[1] * (1.0 - a), l[2] * a + b[2] * (1.0 - a), a + b[3] * (1.0 - a)] };
    // 虹の色（SDR）。1 色にそろえるときは光の色
    let hue = |t: f32| if k.one_color { k.light } else { film(t) };
    let c = if k.tint > 0.0 { tint(c, light, k.tint) } else { c };
    match k.kind {
        ink::DISSOLVE => {
            if c[3] <= 0.0 || p[0] <= 0.0 {
                return [0.0; 4];
            }
            if p[0] >= 1.0 {
                return c;
            }
            let e = p[0] * 1.25 - q.n - 0.10;
            let a = smooth(-0.02, 0.05, e);
            let g = (1.0 - smooth(0.0, p[3], e)) * a;
            scale(tint(c, light, g), a)
        }
        ink::SWEEP => {
            let d = p[0] - (q.x + p[1] * q.y);
            let a = smooth(-p[2] * 0.5, p[2] * 0.5, d);
            let vis = if p[5] > 0.5 { 1.0 - a } else { a };
            if vis <= 0.0 {
                return [0.0; 4];
            }
            let g = (-(d / (p[3] * 0.5)).powi(2)).exp() * p[4];
            // 帯の後ろに、うすい虹の余韻
            let tail = if p[6] > 0.5 { smooth(-0.1 * s, 0.2 * s, d) * (1.0 - smooth(0.2 * s, 1.5 * s, d)) * 0.55 } else { 0.0 };
            let c2 = if tail > 0.0 { tint(c, tone.rgb(mix3(hue(q.x / (1.6 * s) + d / (1.2 * s)), [1.0; 3], 0.30)), tail) } else { c };
            scale(tint(c2, light, g.min(1.0)), vis)
        }
        ink::TRACE => {
            let body = scale(c, p[1]);
            let on = if q.along <= p[0] && q.along >= p[4] { p[3] } else { 0.0 };
            if on <= 0.0 || q.edge > p[2] * 9.0 {
                return body;
            }
            let l = smooth(p[2] + 0.8, (p[2] - 0.6).max(0.0), q.edge) * on;
            let h = (-(q.edge / (p[2] * 3.2)).powi(2)).exp() * on * 0.40;
            let a = l + (1.0 - l) * h;
            over(tone.rgb(mix3(mix3(hue(q.along * 0.9 + q.x / (4.0 * s)), k.light, 0.62), [1.0; 3], l * 0.6)), a, body)
        }
        ink::BLEED => {
            let t = p[0];
            if t >= 1.0 {
                return c;
            }
            let n = q.n;
            // 水: ぼかした濃さがしきい値を超えた所まで広がり、縁に色がたまる
            let th = mix(0.90, 0.10, smooth(0.0, 0.60, t));
            let b = q.blur * (0.74 + 0.52 * n);
            let wet = smooth(th - 0.16, th + 0.16, b) * smooth(0.0, 0.10, q.blur);
            let rim = (1.0 - ((b - th - 0.06).abs() / 0.13).min(1.0)) * 0.30;
            let a = (wet * (0.52 + 0.20 * n + rim)).min(1.0) * smooth(0.0, 0.10, t) * (1.0 - smooth(0.52, 0.98, t));
            // 字: 雑音の順に濃くなり、水の色から元の色へ乾いていく
            let dry = smooth(0.0, 0.34, t * 1.10 - 0.18 - 0.42 * n);
            let m = if dry > 0.0 && c[3] > 0.0 { scale(tint(c, q.damp, 1.0 - smooth(0.45, 0.95, t)), dry) } else { [0.0; 4] };
            let a = a * (1.0 - m[3]);
            if a <= 0.0 {
                return m;
            }
            let w = q.wet;
            [w[0] * a + m[0], w[1] * a + m[1], w[2] * a + m[2], a + m[3]]
        }
        ink::WRITE => {
            // `n` = その点が書かれる時（0〜1）。書いたばかりの所は、ぬれて光る
            let on = smooth(q.n - 0.012, q.n + 0.012, p[0]) * (1.0 - smooth(q.n - 0.12, q.n + 0.12, p[1]));
            let wet = if p[2] > 0.0 { 1.0 - smooth(0.0, p[2], p[0] - q.n) } else { 0.0 };
            scale(tint(c, light, wet), on)
        }
        ink::CLIP => scale(c, smooth(p[0] + 0.6, p[0] - 0.6, q.y)),
        ink::BITE => {
            if c[3] <= 0.0 {
                return c;
            }
            let (u, v) = ((q.x - p[4]) / p[2], (q.y - p[5]) / p[3]);
            let mut d = 9.0f32;
            for (i, b) in BITES.iter().enumerate() {
                let g = ((p[0] - 0.24 * i as f32) / 0.10).min(1.0);
                if g > 0.0 {
                    let (a, b) = (u - b[0], v - b[1]);
                    let (r, full) = ((a * a + b * b).sqrt(), 1.02 * g * (2.0 - g));
                    // 角度の計算は重いので、縁の近くだけで（なくなった所と、縁から遠い所は飛ばす）
                    if r < full * 0.91 - 0.05 {
                        return [0.0; 4];
                    }
                    if r - full > 0.26 {
                        continue;
                    }
                    // 歯の形に、縁がなみなみになる
                    let teeth = 1.0 - 0.09 * (1.0 - (b.atan2(a) * 4.0 + i as f32).cos().abs());
                    d = d.min(r - full * teeth);
                }
            }
            let e = 0.8 / p[2].min(p[3]).max(1.0);
            // 字は赤い皮、かじった縁は実の色
            let c = tint(c, tone.rgb(mix3([1.0, 0.36, 0.36], [0.86, 0.14, 0.22], smooth(-1.0, 1.0, v)).map(|v| v * p[7])), 0.94 * p[1]);
            scale(tint(c, light, smooth(0.25, 0.17, d)), smooth(-e, e, d))
        }
        ink::PINE => {
            if c[3] <= 0.0 {
                return c;
            }
            let (u, v) = (q.x / p[2], q.y / p[3]);
            let (a, b) = (u + v, u - v);
            let (i, j) = (a.floor(), b.floor());
            let (l, k) = (a - i - 0.5, b - j - 0.5);
            let e = 0.5 - l.abs().max(k.abs());
            let [c0, c1] = paint::PINE;
            let mut g = mix3(c0, c1, smooth(-0.5, 0.6, l - k + 0.2));
            g = mix3(g, [1.0, 0.94, 0.66], 0.65 * smooth(0.05, 0.36, e) * smooth(0.15, -0.45, l - k));
            g = mix3(g, c1.map(|v| v * 0.80), 0.45 * smooth(0.22, 0.062, e));
            g = mix3(g, c1.map(|v| v * 0.55), 0.95 * crate::decor::cover(e - 0.062, 1.2 * (1.0 / p[2]).hypot(1.0 / p[3])));
            let on = if p[1] >= 1.0 {
                1.0
            } else {
                // ひし形ごとに、真ん中へ縮んで消える
                let id = (i as i32 + 200) as u32 * 401 + (j as i32 + 200) as u32;
                let t = ((p[1] * 1.6 - 0.6 * rnd(545, id)) / 1.0).clamp(0.0, 1.0);
                let w = 1.6 / p[2].max(4.0);
                if t <= 0.0 { 0.0 } else { smooth(w, -w, 0.5 - e - 0.55 * t) }
            };
            scale(tint(c, tone.rgb(g.map(|v| v * p[7])), p[0]), on)
        }
        ink::WAVE => tint(c, light, q.net),
        ink::TUBE => {
            let w = tube(s);
            let l = smooth(w + 0.9, (w - 0.7).max(0.0), q.edge) * p[0];
            over(light, l, scale(c, p[1]))
        }
        _ => c,
    }
}

/// 粗い格子に置いた、なめらかに変わる値（画素ごとに計算しないため）。`d` は格子の間隔（画素）、`off` は 0 番の点の位置（間隔の割合）。
/// 行ごとに縦を混ぜておき（`row`）、画素では横だけを混ぜる（`at`）
struct Grid<const N: usize> {
    w: usize,
    h: usize,
    d: f32,
    off: f32,
    v: Vec<[f32; N]>,
    /// となりの点との混ぜ方
    mix: fn([f32; N], [f32; N], f32) -> [f32; N],
}

impl<const N: usize> Grid<N> {
    /// 画素 `p` をはさむ 2 つの点と、その割合
    #[inline]
    fn spot(&self, p: usize, n: usize) -> (usize, usize, f32) {
        let u = ((p as f32 + 0.5) / self.d - self.off).clamp(0.0, n as f32 - 1.0);
        let i = u as usize;
        (i, (i + 1).min(n - 1), u - i as f32)
    }

    fn row(&self, y: usize) -> Vec<[f32; N]> {
        let (a, b, t) = self.spot(y, self.h);
        let line = |j: usize| &self.v[j * self.w..(j + 1) * self.w];
        line(a).iter().zip(line(b)).map(|(a, b)| (self.mix)(*a, *b, t)).collect()
    }

    #[inline]
    fn at(&self, row: &[[f32; N]], x: usize) -> [f32; N] {
        let (a, b, t) = self.spot(x, self.w);
        (self.mix)(row[a], row[b], t)
    }
}

fn mix_all<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| mix(a[i], b[i], t))
}

/// 輪郭までの距離と、輪の頭からの割合を混ぜる。割合が離れている所（輪の頭と尻・別の輪との境）では、割合は近い方のもの
fn mix_edge(a: [f32; 2], b: [f32; 2], t: f32) -> [f32; 2] {
    [mix(a[0], b[0], t), if (a[1] - b[1]).abs() < 0.1 { mix(a[1], b[1], t) } else if t < 0.5 { a[1] } else { b[1] }]
}

/// ざらざら（`ink::DISSOLVE`）・にじみ（`ink::BLEED`）の雑音 [0] と、にじみの水の色 [1..4]・乾く前の字の色 [4..7]。
/// `ox`・`oy` は画像の左上の位置（文字ブロックの中心から）
fn soft_noise(k: &Ink, w: usize, h: usize, ox: f32, oy: f32, s: f32, tone: &Tone) -> Grid<7> {
    // いちばん細かい雑音のますに 5 点
    let d = (0.006 * s).max(1.0);
    let (gw, gh) = ((w as f32 / d).ceil() as usize + 2, (h as f32 / d).ceil() as usize + 2);
    let mut v = vec![[0f32; 7]; gw * gh];
    v.par_chunks_mut(gw).enumerate().for_each(|(j, row)| {
        for (i, o) in row.iter_mut().enumerate() {
            let (x, y) = (ox + i as f32 * d, oy + j as f32 * d);
            if k.kind == ink::DISSOLVE {
                o[0] = 0.62 * vnoise(x / (0.085 * s), y / (0.085 * s), 3) + 0.38 * vnoise(x / (0.030 * s), y / (0.030 * s), 5);
                continue;
            }
            let n = 0.6 * vnoise(x / (0.16 * s), y / (0.16 * s), 11) + 0.4 * vnoise(x / (0.05 * s), y / (0.05 * s), 13);
            let hue = if k.one_color { k.light } else { film(x / (3.4 * s) + 0.30 * n + 0.10) };
            let col = mix3(mix3(hue, k.light, 0.35), [1.0; 3], 0.38);
            let (a, b) = (tone.rgb(col), tone.rgb(mix3(col, [1.0; 3], 0.20)));
            *o = [n, a[0], a[1], a[2], b[0], b[1], b[2]];
        }
    });
    Grid { w: gw, h: gh, d, off: 0.0, v, mix: mix_all }
}

/// ゆらぎ（`ink::WAVE`）の、列だけで決まる値: 読む位置の縦のずれと、光の網の 2 つの波
fn wave_columns(k: &Ink, w: usize, ox: f32, s: f32) -> Vec<[f32; 3]> {
    let p = &k.p;
    (0..w)
        .map(|x| ox + x as f32 + 0.5)
        .map(|x| [p[1] * (x / (0.24 * s) + p[2] * 1.2).sin(), (x / (0.30 * s) + p[2] * 0.6).sin(), (x / (0.42 * s)).sin()])
        .collect()
}

/// 字の画像の変え方の結果（`apply`）
pub(crate) enum Inked {
    /// 何も見えない
    Nothing,
    /// いつもの画像のまま
    Same,
    Changed(RgbaImage),
}

/// まとまりの画像 `img` を、この時刻の見え方に変える。`g`・`s` は文字ブロックの座標（`img` は `q` 倍の大きさで描いたもの）、
/// `body` は塗りを描く回か（2 重の縁取りだけの回などは false）
/// `first` は、いちばん下に描く回か（折り紙は、この回に紙を描く）
pub(crate) fn apply(img: &RgbaImage, ink: &Ink, g: &Glyph, s: f32, q: f32, tone: &Tone, body: bool, first: bool) -> Inked {
    match ink.extent(g, s) {
        None => return Inked::Nothing,
        Some(true) => return Inked::Same,
        _ => {}
    }
    match ink.kind {
        ink::GLITCH => return Inked::Changed(glitched(img, &ink.scaled(q), g.cx * q, g.cy * q, s * q)),
        ink::PAPER => return Inked::Changed(folded(img, &ink.scaled(q), s * q, tone, first)),
        _ => {}
    }
    let (w, h) = (img.w as usize, img.h as usize);
    // 輪郭・ぼかしは、同じ大きさの画像のものだけ使える
    let fits = body && (g.map.w, g.map.h) == (w, h);
    let mut k = if fits { ink.scaled(q) } else { ink.under().scaled(q) };
    // 縁取りだけの回は、濃いめの色に染める
    let shade = if body { 1.0 } else { k.edge };
    k.light = k.light.map(|v| v * shade);
    if matches!(k.kind, ink::BITE | ink::PINE) {
        k.p[7] = shade;
    }
    let edge = (fits && matches!(k.kind, ink::TRACE | ink::TUBE)).then(|| g.map.edge());
    let blur = (fits && k.kind == ink::BLEED).then(|| g.map.blur());
    // 書く順は、画像の大きさが違っても（縁取りの回など）同じ割合の位置で読む
    let when = (k.kind == ink::WRITE).then(|| g.map.when());
    let (kx, ky) = (g.map.w as f32 / w as f32, g.map.h as f32 / h as f32);
    let light = tone.rgb(k.light);
    let s = s * q;
    // 画像の左上の位置（文字ブロックの中心から）
    let (ox, oy) = (g.cx * q - w as f32 * 0.5, g.cy * q - h as f32 * 0.5);
    let noise = matches!(k.kind, ink::DISSOLVE | ink::BLEED).then(|| soft_noise(&k, w, h, ox, oy, s, tone));
    let wave = (k.kind == ink::WAVE).then(|| wave_columns(&k, w, ox, s));
    // 輪郭の線と、そのにじみが届く距離
    let reach = if k.kind == ink::TRACE { k.p[2] * 9.0 } else { tube(s) + 1.0 };
    let bpp = if img.deep { 8 } else { 4 };
    // 画素（プリマルチプライド）。画像の外・何もない所は透明
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x as usize >= w || y as usize >= h {
            return [0.0; 4];
        }
        let d = &img.data[(y as usize * w + x as usize) * bpp..][..bpp];
        let v = |k: usize| if img.deep { u16::from_le_bytes([d[k * 2], d[k * 2 + 1]]) as f32 / 65535.0 } else { d[k] as f32 / 255.0 };
        let a = v(3);
        if a <= 0.0 { [0.0; 4] } else { [v(0) * a, v(1) * a, v(2) * a, a] }
    };
    let mut data = vec![0u8; w * h * bpp];
    data.par_chunks_mut(w * bpp).enumerate().for_each(|(y, row)| {
        let py = oy + y as f32 + 0.5;
        let (nrow, erow, brow) = (noise.as_ref().map(|g| g.row(y)), edge.map(|g| g.row(y)), blur.map(|g| g.row(y)));
        // ゆらぎの、行だけで決まる値: 読む位置の横のずれと、光の網の波
        let (side, net) = match k.kind {
            ink::WAVE => (k.p[0] * ((py / (0.16 * s) + k.p[2]).sin() + 0.45 * (py / (0.07 * s) - k.p[2] * 1.7).sin()), py / (0.17 * s) - k.p[2] * 0.9),
            _ => (0.0, 0.0),
        };
        for (x, d) in row.chunks_mut(bpp).enumerate() {
            let mut p = Px { x: ox + x as f32 + 0.5, y: py, edge: 1e3, ..Default::default() };
            let c = match &wave {
                Some(col) => {
                    let (u, v) = (x as f32 + side, y as f32 + col[x][0]);
                    let (i, j) = (u.floor(), v.floor());
                    let (tx, ty) = (u - i, v - j);
                    let (i, j) = (i as i32, j as i32);
                    let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
                    if a[3] + b[3] + c[3] + d[3] <= 0.0 {
                        continue;
                    }
                    if k.p[3] > 0.0 {
                        let n = (col[x][1] + (net + col[x][2]).sin()) * 0.5;
                        p.net = ((1.0 - n.abs()).powi(6) * k.p[3]).min(1.0);
                    }
                    mix_all(mix_all(a, b, tx), mix_all(c, d, tx), ty)
                }
                None => at(x as i32, y as i32),
            };
            // 字の外に描くのは、輪郭の線とにじみだけ
            if let (Some(g), Some(r)) = (edge, &erow) {
                [p.edge, p.along] = g.at(r, x);
            }
            if let (Some(g), Some(r)) = (blur, &brow) {
                [p.blur] = g.at(r, x);
            }
            if c[3] <= 0.0 && p.blur <= 0.0 && p.edge > reach {
                continue;
            }
            if let (Some(g), Some(r)) = (&noise, &nrow) {
                let v = g.at(r, x);
                (p.n, p.wet, p.damp) = (v[0], [v[1], v[2], v[3]], [v[4], v[5], v[6]]);
            }
            if let Some(m) = when {
                p.n = m.near(((x as f32 + 0.5) * kx, (y as f32 + 0.5) * ky));
            }
            let o = ink_px(&k, c, &p, s, light, tone);
            if o[3] <= 0.0 {
                continue;
            }
            for (n, v) in [o[0] / o[3], o[1] / o[3], o[2] / o[3], o[3]].into_iter().enumerate() {
                if img.deep {
                    d[n * 2..n * 2 + 2].copy_from_slice(&((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes());
                } else {
                    d[n] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    });
    Inked::Changed(RgbaImage { w: img.w, h: img.h, data, deep: img.deep })
}

/// 画像の (x, y) の色（プリマルチプライド。双線形で、外は透明）
fn texel(img: &RgbaImage, x: f32, y: f32) -> [f32; 4] {
    let (u, v) = (x - 0.5, y - 0.5);
    let (i, j) = (u.floor(), v.floor());
    let (tx, ty) = (u - i, v - j);
    let at = |x: i32, y: i32| -> [f32; 4] {
        if x < 0 || y < 0 || x >= img.w as i32 || y >= img.h as i32 {
            return [0.0; 4];
        }
        let n = (y as usize * img.w as usize + x as usize) * 4;
        let v = |k: usize| if img.deep { u16::from_le_bytes([img.data[(n + k) * 2], img.data[(n + k) * 2 + 1]]) as f32 / 65535.0 } else { img.data[n + k] as f32 / 255.0 };
        let a = v(3);
        [v(0) * a, v(1) * a, v(2) * a, a]
    };
    let (i, j) = (i as i32, j as i32);
    mix_all(mix_all(at(i, j), at(i + 1, j), tx), mix_all(at(i, j + 1), at(i + 1, j + 1), tx), ty)
}

/// 画素ごとの式（プリマルチプライドの色を返す）で、`w` x `h` の画像を作る
fn drawn(w: usize, h: usize, deep: bool, f: impl Fn(f32, f32) -> [f32; 4] + Sync) -> RgbaImage {
    let bpp = if deep { 8 } else { 4 };
    let mut data = vec![0u8; w * h * bpp];
    data.par_chunks_mut(w * bpp).enumerate().for_each(|(y, row)| {
        for (x, d) in row.chunks_mut(bpp).enumerate() {
            let o = f(x as f32 + 0.5, y as f32 + 0.5);
            if o[3] <= 0.0 {
                continue;
            }
            for (n, v) in [o[0] / o[3], o[1] / o[3], o[2] / o[3], o[3]].into_iter().enumerate() {
                if deep {
                    d[n * 2..n * 2 + 2].copy_from_slice(&((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes());
                } else {
                    d[n] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    });
    RgbaImage { w: w as u32, h: h as u32, data, deep }
}

/// グリッチ（`ink::GLITCH`）: 横の帯ごとにずらし、赤・緑・青を別々にずらす。`cx`・`cy` はまとまりの中心（文字ブロックの中心から）。
/// ずれは文字ブロック全体で同じなので、まとまりを分けて描いてもつながる。はみ出す分だけ横に広い画像を返す（中心は同じ）
fn glitched(img: &RgbaImage, k: &Ink, cx: f32, cy: f32, s: f32) -> RgbaImage {
    let (g, id, split, tall) = (k.p[0], k.p[1] as u32, k.p[2].round() as i32, k.p[3]);
    // 帯: 真ん中の高さ・半分の太さ・横のずれ（画素の単位なので、字の画素をそのまま写せる）
    let bands: Vec<(f32, f32, i32)> = (0..12)
        .filter(|i| rnd(570, id * 13 + i) < 0.8 * g)
        .map(|i| {
            let q = id * 13 + i;
            ((rnd(571, q) - 0.5) * (tall + 0.3 * s), s * (0.02 + 0.13 * rnd(572, q).powi(2)), ((rnd(573, q) - 0.5) * 2.4 * s * g).round() as i32)
        })
        .collect();
    let m = bands.iter().map(|b| b.2.abs()).max().unwrap_or(0) + split;
    let (iw, wide) = (img.w as i32, img.w as i32 + 2 * m);
    let bpp = if img.deep { 8 } else { 4 };
    let mut data = vec![0u8; wide as usize * img.h as usize * bpp];
    let (ox, oy) = (cx - wide as f32 * 0.5, cy - img.h as f32 * 0.5);
    let cell = |v: f32, n: f32| (v / (n * s) + 1000.0) as u32;
    let cut = g * 1.25 - 0.15;
    data.par_chunks_mut(wide as usize * bpp).enumerate().for_each(|(y, row)| {
        let py = oy + y as f32 + 0.5;
        let dx = bands.iter().find(|b| (py - b.0).abs() < b.1).map_or(0, |b| b.2);
        let line = if ((py / (0.0175 * s)).floor() as i32).rem_euclid(2) == 0 { 1.0 - 0.28 * g } else { 1.0 };
        let from = &img.data[y * iw as usize * bpp..][..iw as usize * bpp];
        // 横 i の、k 番目の色（0〜1）
        let at = |i: i32, k: usize| -> f32 {
            if !(0..iw).contains(&i) {
                return 0.0;
            }
            let n = i as usize * 4 + k;
            if img.deep { u16::from_le_bytes([from[n * 2], from[n * 2 + 1]]) as f32 / 65535.0 } else { from[n] as f32 / 255.0 }
        };
        let cy = cell(py, 0.13) ^ id.wrapping_mul(7919);
        let mut block = (u32::MAX, false);
        for i in -split..iw + split {
            let x = m + dx + i;
            // かたまりごとに、出たり消えたり
            let c = cell(ox + x as f32 + 0.5, 0.27);
            if c != block.0 {
                block = (c, rnd(574, cy ^ (c << 12)) < cut);
            }
            if block.1 {
                continue;
            }
            let from = [i + split, i, i - split];
            let a = from.map(|i| at(i, 3));
            let top = a[0].max(a[1]).max(a[2]);
            if top <= 0.0 {
                continue;
            }
            let d = &mut row[x as usize * bpp..][..bpp];
            for k in 0..4 {
                let v = if k == 3 { top } else { at(from[k], k) * a[k] / top * line };
                if img.deep {
                    d[k * 2..k * 2 + 2].copy_from_slice(&((v * 65535.0).round() as u16).to_le_bytes());
                } else {
                    d[k] = (v * 255.0).round() as u8;
                }
            }
        }
    });
    RgbaImage { w: wide as u32, h: img.h, data, deep: img.deep }
}

/// 折り紙（`ink::PAPER`）: 紙に乗せた字を、縦と横の折り目で折った絵。`first` の回だけ紙と影を描く（あとの回は、その上の字だけ）
fn folded(img: &RgbaImage, k: &Ink, s: f32, tone: &Tone, first: bool) -> RgbaImage {
    let [o1, o2, sheet, hw, hh, ..] = k.p;
    let (iw, ih) = (img.w as f32, img.h as f32);
    let col = tone.rgb(k.light);
    let (white, dot) = (tone.rgb([1.0, 0.985, 0.97]), tone.rgb(mix3(k.light, [1.0; 3], 0.45)));
    let (f1, f2) = (PI * (1.0 - o1), PI * (1.0 - o2));
    let ((s1, c1), (s2, c2)) = (f1.sin_cos(), f2.sin_cos());
    let persp = 0.55 / hw.max(hh);
    // 折り目のまわりに回った面: 折り目からの見た目の位置 a・折り目に沿った位置 b → 紙の上の位置
    let flap = |a: f32, b: f32, sn: f32, cs: f32| {
        let d = cs + a * persp * sn;
        let m = a / if d.abs() < 1e-3 { 1e-3 } else { d };
        (m, b * (1.0 - m * sn * persp))
    };
    // 見えている面: (紙の上の位置 u, v, 表か, 明るさ)
    let hit = |x: f32, y: f32| -> Option<(f32, f32, bool, f32)> {
        let (u, v) = (x - hw * 0.5 * (1.0 - o1), y - hh * 0.5 * (1.0 - o2));
        let wide = |u: f32, v: f32, front: bool, li: f32| {
            if o1 < 1.0 {
                let (m, w) = flap(u, v, s1, c1);
                if (0.0..=hw).contains(&m) && w.abs() <= hh {
                    return Some((m, w, (f1 < PI * 0.5) == front, li * (0.72 + 0.28 * c1.abs())));
                }
            }
            (u.abs() <= hw && v.abs() <= hh && (u <= 0.0 || o1 >= 1.0)).then_some((u, v, front, li))
        };
        if o2 < 1.0 {
            let (m, w) = flap(v, u, s2, c2);
            if (0.0..=hh).contains(&m) {
                if let Some(r) = wide(w, m, f2 < PI * 0.5, 0.70 + 0.30 * c2.abs()) {
                    return Some(r);
                }
            }
        }
        if v <= 0.0 || o2 >= 1.0 { wide(u, v, true, 1.0) } else { None }
    };
    const SUB: [(f32, f32); 4] = [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)];
    let (w, h) = (((hw * 1.7).max(iw * 0.5) * 2.0).ceil() as usize | 1, ((hh * 1.7).max(ih * 0.5) * 2.0).ceil() as usize | 1);
    // 平らに開いた紙では、紙の外にはみ出した字（縁取り・影）も描く
    let flat = o1 >= 1.0 && o2 >= 1.0;
    // 画素の真ん中が紙の上かを先に調べておき、紙のふちの画素だけを細かく調べる
    let (mx, my) = (w as f32 * 0.5, h as f32 * 0.5);
    let mut mask = vec![false; w * h];
    mask.par_chunks_mut(w).enumerate().for_each(|(y, row)| row.iter_mut().enumerate().for_each(|(x, v)| *v = hit(x as f32 + 0.5 - mx, y as f32 + 0.5 - my).is_some()));
    // 画素 (x, y) のうち、紙の占める割合
    let share = |x: i32, y: i32| -> f32 {
        let at = |x: i32, y: i32| x >= 0 && y >= 0 && x < w as i32 && y < h as i32 && mask[y as usize * w + x as usize];
        let c = at(x, y);
        if (-1..=1).all(|j| (-1..=1).all(|i| at(x + i, y + j) == c)) {
            return c as u8 as f32;
        }
        let (px, py) = (x as f32 + 0.5 - mx, y as f32 + 0.5 - my);
        SUB.iter().filter(|(i, j)| hit(px + i, py + j).is_some()).count() as f32 * 0.25
    };
    let fall = (0.07 * s).round() as i32;
    drawn(w, h, img.deep, |x, y| {
        let (i, j) = (x as i32, y as i32);
        let (x, y) = (x - mx, y - my);
        let mut o = [0.0f32; 4];
        let cov = share(i, j);
        let on = if cov > 0.0 { hit(x, y).or_else(|| SUB.iter().find_map(|(i, j)| hit(x + i, y + j))) } else { None };
        if first && sheet > 0.0 && cov < 1.0 {
            o[3] = 0.28 * share(i - fall, j - fall) * sheet;
        }
        if let Some((u, v, front, li)) = on {
            let c = if front { texel(img, u + iw * 0.5, v + ih * 0.5) } else { [0.0; 4] };
            let mut p = [0.0f32; 4];
            if first && sheet > 0.0 {
                let base = if front {
                    // 縁と折り目は少し暗く
                    let e = (1.0 - 0.10 * smooth(0.93, 1.0, (u.abs() / hw).max(v.abs() / hh))) * (1.0 - 0.08 * smooth(0.013 * s, 0.0, u.abs().min(v.abs()))) * (1.0 - 0.05 * (u / hw + v / hh));
                    col.map(|v| (v * e).min(1.0))
                } else {
                    // 紙の裏: 白地に小さな水玉
                    let n = 0.1 * s;
                    let row = (u / n).floor();
                    let f = |v: f32| v - v.floor() - 0.5;
                    let d = f(u / n).hypot(f(v / n + row * 0.5));
                    mix3(dot, white, smooth(0.16, 0.22, d))
                };
                p = [base[0] * sheet, base[1] * sheet, base[2] * sheet, sheet];
            }
            for n in 0..4 {
                p[n] = (c[n] * if n < 3 { li } else { 1.0 } + p[n] * if n < 3 { li } else { 1.0 } * (1.0 - c[3])) * cov;
            }
            o = [p[0], p[1], p[2], p[3] + o[3] * (1.0 - p[3])];
        }
        if flat && cov < 1.0 {
            let c = texel(img, x + iw * 0.5, y + ih * 0.5).map(|v| v * (1.0 - cov));
            for n in 0..4 {
                o[n] = c[n] + o[n] * (1.0 - c[3]);
            }
        }
        o
    })
}

/// 管の光（`ink::TUBE`）の、縁の線の太さ
fn tube(s: f32) -> f32 {
    (0.020 * s).max(1.0)
}

// ---------------------------------------------------------------------------------------------
// 字の形から求めるもの

/// まとまりの画像の、塗りの濃さから求めたもの（粒の行き先・輪郭・ぼかし・光）。要るものだけ、初めて使うときに計算する。
/// 大きな字では `d` 画素ごとに粗くする（文字の大きさを 200 ますくらいで見る。線やぼかしは、それよりずっと太い）
pub struct GlyphMap {
    /// 画像の大きさ
    pub(crate) w: usize,
    pub(crate) h: usize,
    /// 1 ますの大きさ（画素）と、ますの数
    d: usize,
    cw: usize,
    ch: usize,
    /// ますごとの塗りの濃さ
    cov: Vec<f32>,
    /// 文字の大きさ
    s: f32,
    /// 塗りの中の点（画像の中心から）
    points: Vec<[f32; 2]>,
    /// 輪郭の輪（画像の中心からの点と、頭からの長さの割合）。長いものから
    loops: OnceLock<Vec<Loop>>,
    /// ますごとの、輪郭までの距離（画素）と、輪郭の頭からの長さの割合
    edge: OnceLock<Grid<2>>,
    blur: OnceLock<Grid<1>>,
    /// 字（書き順を引くのに使う）と、書く順の線・ますごとの書かれる時
    text: String,
    strokes: OnceLock<Strokes>,
    when: OnceLock<When>,
}

/// 書く順の線（画像の中心からの画素）
pub(crate) struct Strokes {
    lines: Vec<crate::strokes::Line>,
    /// 線ごとの、書き始めと、書くのにかかる時間（文字の大きさを 1 とした長さ）
    spans: Vec<(f32, f32)>,
    pub(crate) total: f32,
}

impl Strokes {
    /// 書き始めてから `t` のときの、ペン先の位置（線と線の間を移るときも。書く前・書き終わったあとは None）
    fn at(&self, t: f32) -> Option<[f32; 2]> {
        if t < 0.0 || t >= self.total {
            return None;
        }
        let i = self.spans.iter().rposition(|s| t >= s.0)?;
        let (l, (t0, d)) = (&self.lines[i], self.spans[i]);
        let k = (t - t0) / d.max(1e-6);
        if k >= 1.0 {
            // 次の線の頭へ
            let (a, b) = (*l.last()?, *self.lines.get(i + 1)?.first()?);
            let e = ((t - t0 - d) / PEN_UP).clamp(0.0, 1.0);
            return Some([mix(a[0], b[0], e), mix(a[1], b[1], e)]);
        }
        let whole = line_len(l);
        let mut left = whole * k;
        for p in l.windows(2) {
            let n = (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1]);
            if left <= n {
                let e = left / n.max(1e-6);
                return Some([mix(p[0][0], p[1][0], e), mix(p[0][1], p[1][1], e)]);
            }
            left -= n;
        }
        l.last().copied()
    }
}

/// 次の線へ移る時間（文字の大きさを 1 とした長さ）
const PEN_UP: f32 = 0.30;

fn line_len(l: &[[f32; 2]]) -> f32 {
    l.windows(2).map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1])).sum()
}

/// ますごとの、書かれる時（0〜1）。線と線の境では値が跳ぶので、混ぜずに近いますを読む
struct When {
    w: usize,
    h: usize,
    d: f32,
    v: Vec<f32>,
}

impl When {
    fn near(&self, (x, y): (f32, f32)) -> f32 {
        let (u, v) = (x / self.d - 0.5, y / self.d - 0.5);
        let (i, j) = (u.floor(), v.floor());
        let at = |i: f32, j: f32| self.v[(j.max(0.0) as usize).min(self.h - 1) * self.w + (i.max(0.0) as usize).min(self.w - 1)];
        let c = [at(i, j), at(i + 1.0, j), at(i, j + 1.0), at(i + 1.0, j + 1.0)];
        let (lo, hi) = c.iter().fold((f32::MAX, f32::MIN), |m, v| (m.0.min(*v), m.1.max(*v)));
        let (tx, ty) = (u - i, v - j);
        if hi - lo > 0.04 {
            return c[(tx >= 0.5) as usize + 2 * (ty >= 0.5) as usize];
        }
        mix(mix(c[0], c[1], tx), mix(c[2], c[3], tx), ty)
    }
}

type Loop = Vec<([f32; 2], f32)>;

impl GlyphMap {
    pub(crate) fn new(text: &str, w: usize, h: usize, fill: Vec<f32>, s: f32) -> GlyphMap {
        let d = ((s / 200.0) as usize).max(1);
        let (cw, ch) = (w.div_ceil(d), h.div_ceil(d));
        let cov = if d == 1 {
            fill
        } else {
            let mut cov = vec![0f32; cw * ch];
            for (y, row) in fill.chunks(w).enumerate() {
                let o = &mut cov[y / d * cw..][..cw];
                row.chunks(d).zip(o).for_each(|(c, o)| *o += c.iter().sum::<f32>());
            }
            cov.iter_mut().for_each(|v| *v /= (d * d) as f32);
            cov
        };
        let step = ((s / 48.0) as usize / d).max(1);
        let mut points = Vec::new();
        for y in (0..ch).step_by(step) {
            for x in (0..cw).step_by(step) {
                if cov[y * cw + x] > 0.6 {
                    points.push([(x as f32 + 0.5) * d as f32 - w as f32 * 0.5, (y as f32 + 0.5) * d as f32 - h as f32 * 0.5]);
                }
            }
        }
        GlyphMap { w, h, d, cw, ch, cov, s, points, loops: OnceLock::new(), edge: OnceLock::new(), blur: OnceLock::new(), text: text.trim().to_string(), strokes: OnceLock::new(), when: OnceLock::new() }
    }

    /// 覚えておく大きさ（バイト。あとから計算する分も見込む）
    pub(crate) fn bytes(&self) -> usize {
        self.cw * self.ch * 16
    }

    /// `ink` で使うものを計算しておく（まとまりを並べて呼ぶので、この中では並べて計算しない）
    pub(crate) fn prepare(&self, ink: &Ink) {
        match ink.kind {
            ink::TRACE | ink::TUBE => _ = self.edge(),
            ink::BLEED => _ = self.blur(),
            ink::WRITE => _ = self.when(),
            _ => {}
        }
    }

    fn loops(&self) -> &[Loop] {
        self.loops.get_or_init(|| {
            let d = self.d as f32;
            let mut out: Vec<Loop> = contours(&self.cov, self.cw, self.ch)
                .into_iter()
                .filter(|l| l.len() as f32 * d > self.s * 0.12)
                .map(|l| {
                    let mut pts: Vec<[f32; 2]> = l.iter().map(|p| p.map(|v| v * d)).collect();
                    pts.push(pts[0]);
                    let len: Vec<f32> = pts.windows(2).map(|p| (p[1][0] - p[0][0]).hypot(p[1][1] - p[0][1])).collect();
                    let total = len.iter().sum::<f32>().max(1e-6);
                    let mut at = 0.0;
                    let mut v = Vec::with_capacity(pts.len());
                    for (i, p) in pts.iter().enumerate() {
                        v.push(([p[0] - self.w as f32 * 0.5, p[1] - self.h as f32 * 0.5], if i + 1 == pts.len() { 1.0 } else { at / total }));
                        at += len.get(i).copied().unwrap_or(0.0);
                    }
                    v
                })
                .collect();
            out.sort_by_key(|l| std::cmp::Reverse(l.len()));
            out
        })
    }

    fn edge(&self) -> &Grid<2> {
        self.edge.get_or_init(|| {
            let (w, h, d) = (self.cw, self.ch, self.d as f32);
            let mut v = vec![[1e3f32, 0.0]; w * h];
            // なぞる線と、そのにじみが届く所まで
            let r = (self.s * 0.075).max(3.0);
            let (ox, oy) = (self.w as f32 * 0.5, self.h as f32 * 0.5);
            for p in self.loops().iter().flat_map(|l| l.windows(2)) {
                let ((a, s0), (b, s1)) = (p[0], p[1]);
                let (ax, ay, bx, by) = (a[0] + ox, a[1] + oy, b[0] + ox, b[1] + oy);
                let (dx, dy) = (bx - ax, by - ay);
                let len2 = (dx * dx + dy * dy).max(1e-9);
                let lo = |v: f32| ((v - r) / d).floor().max(0.0) as usize;
                let hi = |v: f32, n: usize| (((v + r) / d).ceil().max(0.0) as usize).min(n);
                for y in lo(ay.min(by))..hi(ay.max(by), h) {
                    for x in lo(ax.min(bx))..hi(ax.max(bx), w) {
                        let (qx, qy) = ((x as f32 + 0.5) * d - ax, (y as f32 + 0.5) * d - ay);
                        let k = ((qx * dx + qy * dy) / len2).clamp(0.0, 1.0);
                        let e = (qx - dx * k).hypot(qy - dy * k);
                        let m = &mut v[y * w + x];
                        if e < m[0] && e <= r {
                            *m = [e, mix(s0, s1, k)];
                        }
                    }
                }
            }
            Grid { w, h, d, off: 0.5, v, mix: mix_edge }
        })
    }

    /// 書く順の線（ひらがな・カタカナ・英数字は書き順の表、ほかの字は芯の線から）
    pub(crate) fn strokes(&self) -> &Strokes {
        self.strokes.get_or_init(|| {
            let (w, h, d) = (self.cw, self.ch, self.d as f32);
            let on: Vec<bool> = self.cov.iter().map(|v| *v > 0.5).collect();
            let (mut b, mut n) = ([f32::MAX, f32::MAX, f32::MIN, f32::MIN], 0usize);
            for (i, _) in on.iter().enumerate().filter(|(_, v)| **v) {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                b = [b[0].min(x), b[1].min(y), b[2].max(x + 1.0), b[3].max(y + 1.0)];
                n += 1;
            }
            let mut one = self.text.chars();
            // 縦書きの「ー」のように、表とは向きの違う字は、芯の線から求める
            let span = |r: [f32; 4]| (r[2] - r[0], r[3] - r[1]);
            let around = |l: &[crate::strokes::Line]| l.iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |m, p| [m[0].min(p[0]), m[1].min(p[1]), m[2].max(p[0]), m[3].max(p[1])]);
            let known = one.next().filter(|_| one.next().is_none()).and_then(crate::strokes::known).filter(|l| {
                let ((tw, th), (gw, gh)) = (span(around(l)), span(b));
                !(tw > 2.0 * th && gh > 1.5 * gw || th > 2.0 * tw && gw > 1.5 * gh)
            });
            let lines: Vec<crate::strokes::Line> = if n == 0 {
                Vec::new()
            } else if let Some(l) = known {
                // 表の線の範囲を、字の見えている範囲に合わせる（線の太さの半分だけ内側に）
                let r = around(&l);
                let fit = |inset: f32| -> Vec<crate::strokes::Line> {
                    let to = |v: f32, a: f32, b: f32, lo: f32, hi: f32| if b - a < 1.0 || hi - lo < 2.0 * inset + 1.0 { (lo + hi) * 0.5 } else { lo + inset + (v - a) / (b - a) * (hi - lo - 2.0 * inset) };
                    l.iter().map(|l| l.iter().map(|p| [to(p[0], r[0], r[2], b[0], b[2]), to(p[1], r[1], r[3], b[1], b[3])]).collect()).collect()
                };
                let whole: f32 = fit(0.0).iter().map(|l| line_len(l)).sum();
                fit((n as f32 / whole.max(1.0) * 0.5).min(self.s / d * 0.12))
            } else {
                crate::strokes::auto(&on, w, h, self.s / d)
            };
            let lines: Vec<crate::strokes::Line> = lines.into_iter().map(|l| l.into_iter().map(|p| [p[0] * d - self.w as f32 * 0.5, p[1] * d - self.h as f32 * 0.5]).collect()).collect();
            let (mut spans, mut t) = (Vec::with_capacity(lines.len()), 0.0);
            for l in &lines {
                let n = 0.20 + line_len(l) / self.s;
                spans.push((t, n));
                t += n + PEN_UP;
            }
            Strokes { lines, spans, total: if t > 0.0 { t } else { 0.0 } }
        })
    }

    /// ますごとの、書かれる時（0〜1）: 一番近い線の、その点をペン先が通る時
    fn when(&self) -> &When {
        self.when.get_or_init(|| {
            let (w, h, d) = (self.cw, self.ch, self.d as f32);
            let q = self.strokes();
            let mut v = vec![(f32::MAX, 1.0f32); w * h];
            let r = self.s * 0.30;
            for (l, (t0, dur)) in q.lines.iter().zip(&q.spans) {
                let whole = line_len(l).max(1e-6);
                let mut at = 0.0;
                for p in l.windows(2) {
                    let (ax, ay) = (p[0][0] + self.w as f32 * 0.5, p[0][1] + self.h as f32 * 0.5);
                    let (dx, dy) = (p[1][0] - p[0][0], p[1][1] - p[0][1]);
                    let (len2, n) = ((dx * dx + dy * dy).max(1e-9), dx.hypot(dy));
                    let lo = |v: f32| ((v - r) / d).floor().max(0.0) as usize;
                    let hi = |v: f32, n: usize| (((v + r) / d).ceil().max(0.0) as usize).min(n);
                    for y in lo(ay.min(ay + dy))..hi(ay.max(ay + dy), h) {
                        for x in lo(ax.min(ax + dx))..hi(ax.max(ax + dx), w) {
                            let (qx, qy) = ((x as f32 + 0.5) * d - ax, (y as f32 + 0.5) * d - ay);
                            let k = ((qx * dx + qy * dy) / len2).clamp(0.0, 1.0);
                            let e = (qx - dx * k).hypot(qy - dy * k);
                            let m = &mut v[y * w + x];
                            if e < m.0 {
                                *m = (e, (t0 + dur * (at + n * k) / whole) / q.total.max(1e-6));
                            }
                        }
                    }
                    at += n;
                }
            }
            When { w, h, d, v: v.into_iter().map(|v| v.1).collect() }
        })
    }

    fn blur(&self) -> &Grid<1> {
        self.blur.get_or_init(|| {
            let v = blurred(self.cov.clone(), self.cw, self.ch, self.s * 0.055 / self.d as f32).into_iter().map(|v| [v]).collect();
            Grid { w: self.cw, h: self.ch, d: self.d as f32, off: 0.5, v, mix: mix_all }
        })
    }

    /// まわりの光の画像の 1 画素が、字の画像の何画素か（ぼけた絵なので小さく作る）
    pub(crate) fn glow_step(&self) -> f32 {
        (self.glow_cells() * self.d) as f32
    }

    /// 同じく、何ますか
    fn glow_cells(&self) -> usize {
        ((self.s / 64.0) as usize / self.d).max(1)
    }

    /// まわりの光（ぼかした字の形）の、色 `color` の画像。`gain` は濃さの倍率
    pub(crate) fn glow(&self, color: [f32; 3], gain: f32) -> RgbaImage {
        let (n, step) = (self.glow_cells() as i32, self.glow_step());
        let pad = (0.60 * self.s / step).ceil() as usize;
        let (sw, sh) = ((self.w as f32 / step).ceil() as usize + pad * 2, (self.h as f32 / step).ceil() as usize + pad * 2);
        // 光の画像の画素の左上が、どのますか（画像の中心どうしを合わせる）
        let from = |i: usize, size: usize, big: usize| (((i as f32 - size as f32 * 0.5) * step + big as f32 * 0.5) / self.d as f32).round() as i32;
        let mut a = vec![0f32; sw * sh];
        for (j, row) in a.chunks_mut(sw).enumerate() {
            let y0 = from(j, sh, self.h);
            for (i, v) in row.iter_mut().enumerate() {
                let x0 = from(i, sw, self.w);
                let mut sum = 0.0;
                for y in y0.max(0)..(y0 + n).min(self.ch as i32) {
                    for x in x0.max(0)..(x0 + n).min(self.cw as i32) {
                        sum += self.cov[y as usize * self.cw + x as usize];
                    }
                }
                *v = sum / (n * n) as f32;
            }
        }
        let a = blurred(a, sw, sh, 0.20 * self.s / step);
        let rgb = color.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        let data = a.iter().flat_map(|v| [rgb[0], rgb[1], rgb[2], ((v * gain).min(1.0) * 255.0).round() as u8]).collect();
        RgbaImage { w: sw as u32, h: sh as u32, data, deep: false }
    }
}

/// 箱形のぼかしを 3 回（ほぼガウス。半径 `r`）
fn blurred(mut m: Vec<f32>, w: usize, h: usize, r: f32) -> Vec<f32> {
    let k = (r / 1.8).round().max(1.0) as usize;
    let run = |src: &[f32], dst: &mut [f32]| {
        let n = src.len();
        let mut s: f32 = src[..=k.min(n - 1)].iter().sum();
        for i in 0..n {
            dst[i] = s / (2 * k + 1) as f32;
            if i + k + 1 < n {
                s += src[i + k + 1];
            }
            if i >= k {
                s -= src[i - k];
            }
        }
    };
    let mut t = vec![0f32; w * h];
    for _ in 0..3 {
        // 横にぼかして、縦横を入れ替えて書く → もう一度で元の向き
        for (w, h) in [(w, h), (h, w)] {
            let mut o = vec![0f32; w];
            for (y, row) in m.chunks(w).enumerate() {
                run(row, &mut o);
                o.iter().enumerate().for_each(|(x, v)| t[x * h + y] = v.max(0.0));
            }
            std::mem::swap(&mut m, &mut t);
        }
    }
    m
}

/// 濃さ 0.5 の輪郭の輪（マーチングスクエア。点は画像の画素の座標で、画素の中心が +0.5）。上の左から順
fn contours(cov: &[f32], w: usize, h: usize) -> Vec<Vec<[f32; 2]>> {
    type Edge = (usize, usize, u8);
    let at = |x: usize, y: usize| cov[y * w + x];
    // 辺 → 次の辺（塗りを同じ側に見て進む）。辺は 0 = (x, y)-(x+1, y)、1 = (x, y)-(x, y+1)
    let mut next: std::collections::BTreeMap<(usize, Edge), Edge> = Default::default();
    let key = |e: Edge| (e.0 + e.1, e);
    for y in 0..h.saturating_sub(1) {
        for x in 0..w.saturating_sub(1) {
            let v = [at(x, y), at(x + 1, y), at(x + 1, y + 1), at(x, y + 1)];
            let bits = (0..4).fold(0u8, |m, i| m | (((v[i] >= 0.5) as u8) << i));
            if bits == 0 || bits == 15 {
                continue;
            }
            let (t, r, d, l): (Edge, Edge, Edge, Edge) = ((x, y, 0), (x + 1, y, 1), (x, y + 1, 0), (x, y, 1));
            let pairs: &[(Edge, Edge)] = &match bits {
                1 => vec![(t, l)],
                2 => vec![(r, t)],
                3 => vec![(r, l)],
                4 => vec![(d, r)],
                5 => vec![(t, l), (d, r)],
                6 => vec![(d, t)],
                7 => vec![(d, l)],
                8 => vec![(l, d)],
                9 => vec![(t, d)],
                10 => vec![(r, t), (l, d)],
                11 => vec![(r, d)],
                12 => vec![(l, r)],
                13 => vec![(t, r)],
                _ => vec![(l, t)],
            };
            for (a, b) in pairs {
                next.insert(key(*a), *b);
            }
        }
    }
    let point = |e: Edge| -> [f32; 2] {
        let (x, y) = (e.0, e.1);
        let (a, b) = (at(x, y), if e.2 == 0 { at(x + 1, y) } else { at(x, y + 1) });
        let k = ((0.5 - a) / (b - a)).clamp(0.0, 1.0);
        if e.2 == 0 { [x as f32 + k + 0.5, y as f32 + 0.5] } else { [x as f32 + 0.5, y as f32 + k + 0.5] }
    };
    let mut out = Vec::new();
    while let Some((first, _)) = next.first_key_value().map(|(k, v)| (*k, *v)) {
        let mut l = Vec::new();
        let mut e = first.1;
        while let Some(n) = next.remove(&key(e)) {
            l.push(point(e));
            e = n;
        }
        if l.len() > 2 {
            out.push(l);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 四角い字（中に穴）
    fn map() -> GlyphMap {
        let (w, h) = (60, 60);
        let fill = (0..w * h).map(|i| (i % w, i / w)).map(|(x, y)| ((12..48).contains(&x) && (12..48).contains(&y) && !((24..36).contains(&x) && (24..36).contains(&y))) as u8 as f32).collect();
        GlyphMap::new("", w, h, fill, 40.0)
    }

    fn glyphs(m: &GlyphMap, n: usize) -> Vec<Glyph<'_>> {
        (0..n).map(|i| Glyph { cx: (i as f32 - (n as f32 - 1.0) * 0.5) * 40.0, cy: 0.0, w: 40.0, h: 40.0, line: 0, map: m }).collect()
    }

    fn image() -> RgbaImage {
        let m = map();
        RgbaImage { w: 60, h: 60, data: m.cov.iter().flat_map(|v| [255, 250, 240, (*v * 255.0) as u8]).collect(), deep: false }
    }

    fn st(style: Style, t: f32, out: bool) -> State {
        State { style, t, out, keep: false, strength: 1.0, color: None, seed: 0 }
    }

    /// どの種類も `TEXT_SHOWS` と同じ並びで、登場の頭・退場の終わりには何も見えず、登場の終わり・退場の頭はいつもの字
    #[test]
    fn shows_start_and_end_clean() {
        assert_eq!(STYLES.len(), TEXT_SHOWS.len());
        let m = map();
        let g = glyphs(&m, 5);
        let tone = Tone::of(crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709));
        let img = image();
        let mut bad = Vec::new();
        for s in STYLES {
            for out in [false, true] {
                for (t, seen) in [(if out { 1.0 } else { 0.0 }, false), (if out { 0.0 } else { 1.0 }, true)] {
                    let v = show(&st(s, t, out), &g, 40.0, 200.0, 40.0);
                    for (l, g) in v.looks.iter().zip(&g) {
                        let gone = l.alpha <= 0.0 || matches!(apply(&img, &l.ink, g, 40.0, 1.0, &tone, true, true), Inked::Nothing);
                        if seen {
                            if gone || !(l.dx.abs() < 0.2 && l.dy.abs() < 0.2 && l.rot.abs() < 1e-2 && (l.sx - 1.0).abs() < 0.01 && (l.sy - 1.0).abs() < 0.01 && l.alpha > 0.99) {
                                bad.push(format!("{s:?} out {out}: いつもの置き方でない {l:?}"));
                            }
                            let same = match apply(&img, &l.ink, g, 40.0, 1.0, &tone, true, true) {
                                Inked::Same => 0,
                                // 透明な所の色は比べない
                                Inked::Changed(o) => o.data.chunks(4).zip(img.data.chunks(4)).flat_map(|(a, b)| (0..4).map(|k| if k < 3 && a[3].max(b[3]) == 0 { 0 } else { a[k].abs_diff(b[k]) }).collect::<Vec<_>>()).max().unwrap(),
                                Inked::Nothing => 255,
                            };
                            if same > 3 || l.glow > 0.02 {
                                bad.push(format!("{s:?} out {out}: いつもの字との差 {same}、光 {}", l.glow));
                            }
                        } else if !gone {
                            bad.push(format!("{s:?} out {out} t {t}: 字が見えている {l:?}"));
                        }
                    }
                    let top = v.back.iter().chain(&v.front).map(|p| p.alpha).fold(0.0f32, f32::max);
                    if top >= 0.05 {
                        bad.push(format!("{s:?} out {out} t {t}: 粒が残っている {top}"));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    /// 途中のどの時刻でも、値がおかしくならず、終わった字の光が戻らない。文字がたくさんあっても粒は増えすぎない
    #[test]
    fn shows_stay_sane() {
        let m = map();
        for n in [1, 7, 60] {
            let g = glyphs(&m, n);
            for s in STYLES {
                for out in [false, true] {
                    for i in 0..=40 {
                        let v = show(&st(s, i as f32 / 40.0, out), &g, 40.0, n as f32 * 40.0, 40.0);
                        assert_eq!(v.looks.len(), n);
                        for l in &v.looks {
                            assert!([l.dx, l.dy, l.rot, l.sx, l.sy, l.alpha, l.glow].iter().all(|x| x.is_finite()) && l.sx > 0.0 && l.sy > 0.0 && (0.0..=1.0).contains(&l.alpha), "{s:?}: {l:?}");
                            assert!((0.0..1.6).contains(&l.glow), "{s:?}: {l:?}");
                        }
                        assert!(v.front.len() + v.back.len() < 1800, "{s:?} {n} 文字: {} 個", v.front.len() + v.back.len());
                        assert!(v.front.iter().chain(&v.back).all(|p| p.at.iter().chain(&p.m).all(|x| x.is_finite())), "{s:?}");
                    }
                }
            }
        }
    }

    /// 進みと退場の進みから、どちらの動きの途中かを決める。どちらでもなければ None（いつもの描き方）
    #[test]
    fn state_picks_the_running_side() {
        let mut e = VideoEffect::text_show(4, 1);
        let at = |e: &VideoEffect| state(std::slice::from_ref(e));
        assert_eq!(at(&e), None);
        e.set("progress", 30.0);
        assert_eq!(at(&e).map(|s| (s.style, s.t, s.out)), Some((Style::Petals, 0.3, false)));
        e.set("progress", 100.0);
        e.set("show_out", 12.0);
        e.set("leave", 40.0);
        assert_eq!(at(&e).map(|s| (s.style, s.t, s.out)), Some((Style::Line, 0.4, true)));
        e.set("show_out", 0.0);
        assert_eq!(at(&e), None);
        // 止めたものは効かない
        e.off = true;
        e.set("show_out", 1.0);
        assert_eq!((at(&e), unit(std::slice::from_ref(&e))), (None, None));
        // まとまりごとに描くのは、途中だけ
        e.off = false;
        e.set("unit", 2.0);
        assert_eq!(unit(std::slice::from_ref(&e)), Some(2));
        e.set("leave", 0.0);
        assert_eq!(unit(std::slice::from_ref(&e)), None);
    }

    /// 選んだ色: 光と粒が、その色と白の間の色だけになる。強さ 0 なら粒を出さない（字の動きは残る）
    #[test]
    fn colour_and_strength() {
        let m = map();
        let g = glyphs(&m, 4);
        let one = State { color: Some([0.2, 0.4, 1.0]), ..st(Style::Stardust, 0.6, false) };
        let v = show(&one, &g, 40.0, 160.0, 40.0);
        assert!(!v.front.is_empty() && v.front.iter().all(|p| p.c0[2] >= p.c0[0] && p.c0[2] >= p.c0[1]), "{:?}", v.front[0].c0);
        let v = show(&State { strength: 0.0, ..st(Style::Jelly, 0.4, false) }, &g, 40.0, 160.0, 40.0);
        assert!(v.front.iter().chain(&v.back).all(|p| p.alpha == 0.0) && v.looks.iter().any(|l| l.dy != 0.0));
    }

    /// 輪郭: 外と中の 2 つの輪。頭からの割合は 0 から 1 まで増え、輪郭の近くの画素に距離が入る
    #[test]
    fn contour_follows_the_shape() {
        let m = map();
        let l = m.loops();
        assert_eq!(l.len(), 2);
        for r in l {
            assert!(r[0].1 == 0.0 && r.last().unwrap().1 == 1.0 && r.windows(2).all(|p| p[1].1 >= p[0].1));
            assert_eq!(r[0].0, r.last().unwrap().0);
        }
        let e = &m.edge().v;
        assert!(e[30 * 60 + 12][0] < 1.0 && e[2 * 60 + 2][0] >= 1e3, "{:?}", e[30 * 60 + 12]);
        // ぼかしても合計は変わらない（端に届かなければ）
        let (a, b) = (m.cov.iter().sum::<f32>(), m.blur().v.iter().map(|v| v[0]).sum::<f32>());
        assert!((a - b).abs() / a < 0.01, "{a} {b}");
        let g = m.glow([1.0, 0.5, 0.2], 1.0);
        assert!(m.glow_step() == 1.0 && g.w > 60 && g.data[((g.h / 2 * g.w + g.w / 2) * 4 + 3) as usize] > 40);
    }

    /// 大きな字は粗いますで求めても、輪郭までの距離・ぼかし・点が、もとの大きさの画素のものとほぼ同じ
    #[test]
    fn coarse_maps_match() {
        // 1000 画素の字（丸に穴）。5 画素ごとのます
        let (w, h, s) = (1100usize, 1080usize, 1000.0f32);
        let at = |x: f32, y: f32| ((x - 560.0).hypot(y - 530.0) - 250.0).abs();
        let fill: Vec<f32> = (0..w * h).map(|i| (at((i % w) as f32 + 0.5, (i / w) as f32 + 0.5) < 120.0) as u8 as f32).collect();
        let m = GlyphMap::new("", w, h, fill, s);
        assert_eq!((m.d, m.cw, m.ch), (5, 220, 216));
        assert_eq!(m.loops().len(), 2);
        let row = m.edge().row(530);
        for x in [170usize, 200, 240, 290, 420, 450] {
            let want = (at(x as f32 + 0.5, 530.5) - 120.0).abs();
            let got = m.edge().at(&row, x)[0];
            assert!(if want > 74.0 { got > 60.0 } else { (got - want).abs() < 2.0 + 5.0 * (want < 5.0) as u8 as f32 }, "{x}: {got} / {want}");
        }
        let row = m.blur().row(530);
        assert!(m.blur().at(&row, 310)[0] > 0.95 && m.blur().at(&row, 560)[0] < 0.05 && (m.blur().at(&row, 190)[0] - 0.5).abs() < 0.1, "{:?}", m.blur().at(&row, 190));
        assert!(m.points.iter().all(|p| at(p[0] + w as f32 * 0.5, p[1] + h as f32 * 0.5) < 124.0) && m.points.len() > 500, "{}", m.points.len());
    }
}

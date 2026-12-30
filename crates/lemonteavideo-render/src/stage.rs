//! 映像そのものの形を変えるトランジション。CPU の合成（`compose.rs`）と GPU の合成（`gpu.rs`）で同じ式を使う。
//!
//! - ページめくり・カーテン・ファスナー・パズル（`TransitionKind::STAGE`）: 前の映像を形にして、次の映像の上に重ねる（ガラスと同じ `Layer::over`）。
//!   次の映像はそのまま描いてあり、その上に落ちる影は、透ける黒として一緒に描く。文字のように透明な所のある映像では、中身のある所だけに出す
//! - 万華鏡・水彩（飾りのあるトランジションの 1 つ）: 前と次の映像をそれぞれ変えて足す（`Layer::reveal`）。上に重ねる光と粒は `festive`
//!
//! 進み具合だけで決まる値は `stage` で作り（`Stage::p`）、画素ごとの式は `stage_px`・`part_px`・`mix_px`（GPU の `fs_stage`・`fs_part`・`fs_mix`）。
//! 進み 0 では前の映像とぴったり同じ、進み 1 では何も残らない（万華鏡・水彩は次の映像だけになる）。
//! 長さは `u` = 短い辺が 720 のときの 1 画素を単位にする
//!
//! 位置は「画面」の左上から。VR では画面の外側にも同じ場面が続く（`crate::wide`。`p[15]` が 0 でないとき）: ページは画面の右下の角から四方へめくれ、
//! 幕とファスナーは画面の真ん中から絵の左右の端まで開き、ピースは外側にも並ぶ。画面の中は、開き具合が画面の幅の 6 割を超えるころまで、
//! 普通の動画と同じ動き

use crate::decor::{Tone, mix, mix3, rnd, smooth};
use crate::wide::{Area, near};
use lemonteavideo_core::{TransitionKind, effects::cell_of};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// 種類の番号（GPU の `fs_stage`・`fs_mix` の m.x と同じ）
pub mod kind {
    pub const PAGE: u32 = 0;
    pub const CURTAIN: u32 = 1;
    pub const ZIPPER: u32 = 2;
    pub const PUZZLE: u32 = 3;
    pub const KALEIDO: u32 = 4;
    pub const WASH: u32 = 5;
}

/// ある時点の値。`p[0..4]` はどれも 画面の幅・高さ・`u`・進み具合、`p[15]` は VR の画面の外側で縮める度合い（`wide::near`。普通の動画では 0）、
/// `p[16..20]` は絵の全体の左・上・右・下（画面の左上から）
#[derive(Clone, Copy, Debug)]
pub struct Stage {
    pub area: Area,
    pub kind: u32,
    pub p: [f32; 20],
    /// 塗る色（SDR の値を、タイムラインの色に直したもの）
    pub paint: [[f32; 3]; 4],
}

type Px = [f32; 4];

fn len(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}
fn ease(x: f32) -> f32 {
    smooth(0.0, 1.0, x)
}
fn fract(x: f32) -> f32 {
    x - x.floor()
}
/// 上に重ねる（どちらもプリマルチプライド）
fn over(a: Px, b: Px) -> Px {
    std::array::from_fn(|k| a[k] + b[k] * (1.0 - a[3]))
}
/// 鮮やかさを変える（プリマルチプライドの色。濃さ `a` を超えない）
fn sat(c: [f32; 3], k: f32, a: f32) -> [f32; 3] {
    let l = 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    c.map(|v| (l + (v - l) * k).clamp(0.0, a))
}

/// 明るくした色 `v` を、白までに抑える（`c` = もとの色。HDR の映像の、もとから白より明るい所はそのまま）
fn cap(v: f32, n: usize, c: Px, s: &Stage) -> f32 {
    v.min(c[n].max(s.paint[3][n] * c[3]))
}

/// 前と次の映像をそれぞれ変えて足すもの（`mix_px`）か
pub fn mixes(kind: TransitionKind) -> bool {
    matches!(kind, TransitionKind::Kaleidoscope | TransitionKind::Watercolor)
}

/// 万華鏡の光の輪が、画面の角の外まで届く距離（短い辺が 1）
fn far(w: f32, h: f32) -> f32 {
    len(w, h) * 0.5 / w.min(h) + 0.12
}

/// 開き具合（真ん中からの距離）`o` を、画面の半分の幅 `c` の 6 割を超えたら速くして、画面では `end` で終わるものを `to` まで届かせる
/// （VR の画面の外側）
fn opened(o: f32, c: f32, end: f32, to: f32) -> f32 {
    let t = ((o - 0.6 * c) / (end - 0.6 * c)).clamp(0.0, 1.0);
    o + (to - end) * t * t
}

/// 進み具合 `p`（0→1）の値。`area` は、場面を動かす画面と絵の全体
pub fn stage(k: TransitionKind, p: f32, area: &Area, tone: &Tone) -> Stage {
    let (w, h) = (area.size[0] as f32, area.size[1] as f32);
    let u = w.min(h) / 720.0;
    let mut o = Stage { area: *area, kind: kind::PAGE, p: [0.0; 20], paint: [[0.0; 3]; 4] };
    o.p[..4].copy_from_slice(&[w, h, u, p]);
    let wide = area.wide;
    let all = area.bounds();
    if wide {
        o.p[15] = crate::wide::ORDER * w.min(h);
        o.p[16..].copy_from_slice(&all);
    }
    // 3 番目は、光を当てて明るくするときの上限の白（ファスナーだけは別の色）
    let mut paint = [[0.0f32; 3], [0.0; 3], [0.0; 3], [1.0; 3]];
    let v: &[f32] = match k {
        TransitionKind::PageTurn => {
            // 右下の角から左上へ。めくる向きは、だんだん真横になる
            let th = mix(0.72, 0.10, ease(p * 1.15));
            let (d1, d0) = th.sin_cos();
            let rad = mix(70.0, 150.0, smooth(0.0, 0.6, p)) * u;
            let s = mix(4.0 * u, -(w * d0 + h * d1) * 0.99 - rad * 1.4, ease(p * 0.98 + 0.01 * p));
            // VR では、画面を抜けるころから速くなって、絵の左上の端まで
            let s = if wide { s + (all[0] * d0 + all[1] * d1) * ((p - 0.62) / 0.36).clamp(0.0, 1.0).powi(2) } else { s };
            paint[0] = [0.97, 0.955, 0.93];
            // 最後の 2 つは VR で使う: めくれて重なる紙の長さ（画面を抜けたあとは、終わりに向けて巻き取られる）と、絵の端の先に出る分の濃さ
            &[d0, d1, s, rad, 0.5 * smooth(0.0, 0.06, p) * (1.0 - smooth(0.9, 1.0, p)), 0.42 * smooth(0.0, 0.05, p), 1.25 * w.max(h) * (1.0 - smooth(0.72, 0.96, p)), 1.0 - smooth(0.93, 0.985, p)]
        }
        TransitionKind::Curtain => {
            o.kind = kind::CURTAIN;
            (paint[0], paint[1]) = ([0.55, 0.36, 0.10], [1.0, 0.90, 0.55]);
            &[smooth(0.0, 0.3, p), (7.0 * (w / h) / (16.0 / 9.0)).round().max(3.0), 0.5 + 0.5 * smooth(0.25, 0.85, p), 1.0 - smooth(0.85, 1.0, p)]
        }
        TransitionKind::Zipper => {
            o.kind = kind::ZIPPER;
            paint = [[0.16, 0.17, 0.27], [0.42, 0.44, 0.50], [0.97, 0.98, 1.0], [0.60, 0.61, 0.70]];
            let wide = ease((p - 0.6) / 0.38);
            let (s, c) = (0.22 * (p * 34.0).sin() * (1.0 - wide)).sin_cos();
            &[mix(ZIP_FROM * u, h + 230.0 * u, (p / 0.7).clamp(0.0, if area.wide { 1.5 } else { 1.2 }).powf(1.15)), wide, smooth(0.0, 0.07, p), c, s, 1.0 - smooth(0.9, 1.0, p)]
        }
        TransitionKind::Puzzle => {
            o.kind = kind::PUZZLE;
            paint[0] = [1.0; 3];
            &[(w / (128.0 * u)).round().max(2.0), (h / (120.0 * u)).round().max(2.0), smooth(0.0, 0.12, p)]
        }
        TransitionKind::Kaleidoscope => {
            o.kind = kind::KALEIDO;
            let (s1, c1) = (0.5 + 1.5 * p).sin_cos();
            let (s2, c2) = (2.6 * p).sin_cos();
            let r = far(w, h);
            // VR では、画面の角を出るころから速くなって、絵の角の外まで
            let more = if wide { len(all[2] - w * 0.5, all[3] - h * 0.5).max(len(all[0] - w * 0.5, all[1] - h * 0.5)) / w.min(h) + 0.12 - r } else { 0.0 };
            let past = |a: f32, b: f32| more * ((p - a) / (b - a)).clamp(0.0, 1.0).powi(2);
            &[ease(p / 0.36) * r + past(0.22, 0.36), ease((p - 0.6) / 0.38) * r + past(0.80, 0.97), c1, s1, 1.0 / (0.3 + 0.07 * (p * 5.0).sin()), c2, s2, 0.92 + 0.2 * (p * 7.0 + 1.0).sin(), 0.26 * (p * 6.0).cos(), 0.12 * (p * 7.5).sin(), smooth(0.34, 0.6, p)]
        }
        TransitionKind::Watercolor => {
            o.kind = kind::WASH;
            paint[0] = [0.985, 0.975, 0.945];
            // 水の届いた度合い・濡れ具合・薄れ方・乾き具合・筆の目の大きさ
            &[mix(-0.2, 1.3, ((p - 0.08) / 0.70).clamp(0.0, if wide { 1.2 } else { 1.0 })), smooth(0.0, 0.16, p), 0.45 * smooth(0.04, 0.3, p), smooth(0.76, 1.0, p), (3.0 * u).max(1.0)]
        }
        _ => &[],
    };
    o.p[4..4 + v.len()].copy_from_slice(v);
    o.paint = paint.map(|c| tone.rgb(c));
    o
}

/// 前の映像を形にした 1 画素（プリマルチプライド。次の映像の上に重ねる）。(x, y) と、映像の色を読む `pick`（双線形。外は端の色）の位置は、絵の全体の
/// 画素。GPU の `fs_stage` と同じ式
#[inline]
pub fn stage_px(s: &Stage, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let [ox, oy] = s.area.at;
    let (x, y, pick) = (x - ox, y - oy, |x: f32, y: f32| pick(x + ox, y + oy));
    match s.kind {
        kind::PAGE => page(s, x, y, pick),
        kind::CURTAIN => curtain(s, x, y, pick),
        kind::ZIPPER => zipper(s, x, y, pick),
        _ => puzzle(s, x, y, pick),
    }
}

fn page(s: &Stage, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let o = page_at(s, x, y, None, &pick);
    if !s.area.around {
        return o;
    }
    // 360 度: 絵の左右の端を越えてめくれた紙が、反対側にも出る
    let turn = s.area.all[0] as f32;
    over(page_at(s, if x > s.p[0] * 0.5 { x - turn } else { x + turn }, y, Some(pick(x, y)[3]), &pick), o)
}

/// めくれる紙の 1 画素。`beyond`: 紙の端の先（めくれた裏と、その影だけ）を描くときの、下の映像の濃さ
fn page_at(s: &Stage, x: f32, y: f32, beyond: Option<f32>, pick: &impl Fn(f32, f32) -> Px) -> Px {
    let p = &s.p;
    let (w, h, u, d0, d1, rad) = (p[0], p[1], p[2], p[4], p[5], p[7]);
    // VR では、画面の右下の角で紙が 4 枚に分かれて、四方へめくれる。画面のある左上のほかは、角で折り返した位置で同じ形に
    let (tx, ty) = (p[15] > 0.0 && x > w, p[15] > 0.0 && y > h);
    let (sx, sy) = (move |a: f32| if tx { 2.0 * w - a } else { a }, move |b: f32| if ty { 2.0 * h - b } else { b });
    let (x, y, pick) = (sx(x), sy(y), |a: f32, b: f32| pick(sx(a), sy(b)));
    // 紙の左と上の端
    let (left, top) = (if tx { 2.0 * w - p[18] } else { p[16] }, if ty { 2.0 * h - p[19] } else { p[17] });
    let t = (x - w) * d0 + (y - h) * d1 - p[6];
    // 紙の中か（端は 1 画素でなめらかに）と、紙の外への距離
    let on = |a: f32, b: f32| ((a - left).min(w - a).min((b - top).min(h - b)) + 0.5).clamp(0.0, 1.0);
    let out = |a: f32, b: f32| len((left - a).max(a - w).max(0.0), (top - b).max(b - h).max(0.0));
    let edge = (rad - t + 0.5).clamp(0.0, 1.0);
    // 巻いた所: 同じ場所に、表と、上に回り込んだ裏がある。平らな所の上には、めくり終わった裏が重なる
    let f = (t / rad).clamp(0.0, 1.0).asin();
    let (qb, qf) = if t < 0.0 { (PI * rad - t, t) } else { (rad * (PI - f), rad * f) };
    let (bx, by) = (x + d0 * (qb - t), y + d1 * (qb - t));
    let (fx, fy) = (x + d0 * (qf - t), y + d1 * (qf - t));
    let (cb, cf) = (on(bx, by) * edge, on(fx, fy) * edge);
    let wide = p[15] > 0.0;
    let cb = if wide { cb * (p[10] + t + 0.5).clamp(0.0, 1.0) } else { cb } * if beyond.is_some() { p[11] } else { 1.0 };
    let out = |a: f32, b: f32| if wide { out(a, b).max(-t - p[10]) } else { out(a, b) };
    let k = (t - rad).max(0.0) / (90.0 * u);
    let mut o = if let Some(a) = beyond {
        let far = out(bx, by);
        [0.0, 0.0, 0.0, if t < 0.0 { p[9] * (1.0 - smooth(0.0, 80.0 * u, far)) } else { 0.35 * (1.0 - smooth(0.0, 60.0 * u, far)) * edge } * a * p[11]]
    } else {
        [0.0, 0.0, 0.0, p[8] * (-k * k * 1.4).exp() * pick(x, y)[3]]
    };
    if cf > 0.0 && cb < 1.0 && beyond.is_none() {
        let c = pick(fx, fy);
        let far = out(bx, by);
        let sh = if t < 0.0 { p[9] * (1.0 - smooth(0.0, 80.0 * u, far)) } else { 0.35 * (1.0 - smooth(0.0, 60.0 * u, far)) };
        let bend = f / FRAC_PI_2;
        let k = (1.0 - 0.42 * bend * bend) * (1.0 - sh) * cf;
        o = over([c[0] * k, c[1] * k, c[2] * k, c[3] * cf], o);
    }
    if cb > 0.0 {
        // 裏は紙の色に、表の絵がうっすら透ける
        let c = pick(bx, by);
        let ang = if t < 0.0 { FRAC_PI_2 + 0.12 } else { FRAC_PI_2 - f };
        let k = (0.84 + 0.2 * (ang - 0.35).cos().max(0.0).powf(1.5)).min(1.0) * cb;
        let q = |n: usize| (s.paint[0][n] * c[3] * 0.87 + c[n] * 0.13) * k;
        o = over([q(0), q(1), q(2), c[3] * cb], o);
    }
    o
}

fn curtain(s: &Stage, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let p = &s.p;
    let (w, h, u, t, gather, n) = (p[0], p[1], p[2], p[3], p[4], p[5]);
    let yy = if p[15] > 0.0 { near(y, h, p[15]).max(0.0) / h } else { y / h };
    // すそは、引かれるのが少し遅れて、ゆれる
    let e = ease(t * 1.3 - 0.06 - 0.24 * yy.powf(1.4));
    let sway = 14.0 * u * (t * 16.0 - yy * 3.0).sin() * gather * (1.0 - e) * yy;
    let half = w * 0.5 * (1.0 - e * 1.12) + sway * e.min(0.3) * 3.0;
    let right = x >= w * 0.5;
    let m = if right { w - x } else { x };
    // 幕の、画面の端から測った位置（0 が画面の端、1 が合わせ目）
    let (half, a) = if p[15] > 0.0 {
        // VR では幕が絵の端まで続く: 画面の外の幕は、合わせ目が近づくまで動かない
        let c = w * 0.5;
        let far = if right { p[18] - c } else { c - p[16] };
        let open = opened(c - half, c, 1.12 * c, 1.12 * far);
        (c - open, 1.0 - gathered(c - m, open, c, far) / c)
    } else {
        (half, (m / half.max(1.0)).clamp(0.0, 1.0))
    };
    let edge = (half - m + 0.5).clamp(0.0, 1.0);
    // 舞台: 幕の影と、だんだん入る明かり
    let d = (m - half) / (70.0 * u);
    let o = [0.0, 0.0, 0.0, (1.0 - p[6] * (1.0 - 0.55 * (-d * d).exp() * p[7])).clamp(0.0, 1.0) * pick(x, y)[3]];
    if edge <= 0.0 {
        return o;
    }
    let ph = a * n * TAU + 0.6 * (yy * 2.2 + t * 5.0).sin();
    let f = gather * (0.35 + 0.65 * e);
    let sx = (a + f * 0.42 / (n * TAU) * (2.0 * ph).sin()) * w * 0.5;
    let c = pick(if right { w - sx } else { sx }, y + 7.0 * u * f * ph.cos());
    // ひだ: 山は明るく、谷は暗い
    let v = 1.0 - (ph * 0.5).cos().abs();
    let li = (1.0 + f * (0.3 * (ph + 0.7).cos() - 0.16 - 0.26 * v * v)).max(0.0);
    let mut rgb: [f32; 3] = std::array::from_fn(|k| cap(c[k] * li, k, c, s));
    // 合わせ目の金の縁取り
    let g = (half - m) / (16.0 * u);
    if g < 1.0 && gather > 0.0 {
        let g = g.max(0.0);
        let k = 0.5 + 0.5 * (y / u * 0.55 + ph).sin();
        let gold = mix3(s.paint[0], s.paint[1], (0.35 + 0.65 * k) * (g * PI).sin().max(0.0).sqrt());
        rgb = mix3(rgb, gold.map(|v| v * c[3]), gather * smooth(0.0, 0.08, 1.0 - g));
    }
    over([rgb[0] * edge, rgb[1] * edge, rgb[2] * edge, c[3] * edge], o)
}

/// 真ん中から `open` まで開いて寄せられた布の、真ん中から `d` の所にある布の、もとの位置。画面の半分の幅 `c` までの布が縮み、開きが
/// 近づくと、絵の端 `far` までの布も縮む
fn gathered(d: f32, open: f32, c: f32, far: f32) -> f32 {
    let l = (1.6 * open).clamp(c, far.max(c));
    if d >= l { d } else { l * (d - open).max(0.0) / (l - open).max(1.0) }
}

/// ファスナーの引き手の、はじめの位置（画面の上の縁から）
const ZIP_FROM: f32 = -70.0;

/// ファスナーの開き具合（真ん中からの幅）
fn zip_open(p: &[f32; 20], y: f32) -> f32 {
    let g = ((p[4] - y) / p[1]).max(0.0);
    let (c, end) = (p[0] * 0.5, p[0] * 0.5 + 90.0 * p[2]);
    let o = mix(p[0] * (0.2 * g.powf(1.35) + 0.05 * g), end, p[5]);
    if p[15] > 0.0 { opened(o, c, end, (p[18] - c).max(c - p[16]) + 90.0 * p[2]) } else { o }
}
/// 角の丸い四角への距離（半分の大きさ `hx`・`hy`、丸み `r`）
fn round_box(x: f32, y: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let (a, b) = (x.abs() - hx + r, y.abs() - hy + r);
    len(a.max(0.0), b.max(0.0)) + a.max(b).min(0.0) - r
}

fn zipper(s: &Stage, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let p = &s.p;
    let (w, h, u, ys, show) = (p[0], p[1], p[2], p[4], p[6]);
    let metal = |t: f32| mix3(s.paint[1], s.paint[2], t.clamp(0.0, 1.0));
    // VR の画面の上の外側: 同じ所から、もう 1 つの引き手が上へ開いていく
    let (wide, y0) = (p[15] > 0.0, y);
    let y = if wide && y < ZIP_FROM * u { 2.0 * ZIP_FROM * u - y } else { y };
    let open = zip_open(p, y);
    let slope = (zip_open(p, y + 2.0 * u) - zip_open(p, y - 2.0 * u)) / (4.0 * u);
    let k = (1.0 + slope * slope).sqrt();
    let left = x < w * 0.5;
    let m = (x - w * 0.5).abs();
    // ふちからの距離（布の側が正）
    let n = (m - open) / k;
    let nu = n / u;
    let cloth = (n + 0.5).clamp(0.0, 1.0);
    let d = n.min(0.0) / (46.0 * u);
    // 中身のない（透明な）所には何も出さない
    let solid = if show > 0.0 { pick(x, y0)[3] } else { 1.0 };
    let mut o = [0.0, 0.0, 0.0, 0.5 * (-d * d).exp() * p[9] * show * solid];
    let lay = |c: [f32; 3], a: f32, o: Px| over([c[0] * a, c[1] * a, c[2] * a, a], o);
    if cloth > 0.0 {
        // 寄せられる布の幅（VR では、開くにつれて画面の外の布まで）
        let l = if wide { (1.6 * open).clamp(w * 0.5, (p[18] - w * 0.5).max(w * 0.5 - p[16]).max(w * 0.5)) } else { w * 0.5 };
        let a = ((l - m) / (l - open).max(1.0)).clamp(0.0, 1.0);
        let sh = open * a.powf(0.7);
        let c = pick(if left { x + sh } else { x - sh }, y0);
        let li = (1.0 - 0.22 * (-(nu - 26.0).max(0.0) / 26.0).exp() * show) * cloth;
        o = over([c[0] * li, c[1] * li, c[2] * li, c[3] * cloth], o);
        // 布のテープと縫い目
        if show > 0.0 && nu < 26.0 {
            let weave = 0.9 + 0.1 * ((x + y) / u * 1.4).sin() * ((x - y) / u * 1.4).sin();
            let stitch = if (nu - 20.0).abs() < 1.3 && fract(y / u * 0.09) < 0.6 { 1.0 } else { 0.0 };
            o = lay(mix3(s.paint[0].map(|v| v * weave), s.paint[3], stitch), show * (1.0 - smooth(24.5, 26.0, nu)) * cloth * solid, o);
        }
    }
    if show <= 0.0 {
        return o;
    }
    // 歯: 左右で半分ずらす。閉じた所では、かみ合う
    if (-22.0..16.0).contains(&nu) {
        let shut = if y > ys { 1.0 } else { 0.0 };
        let t = y / u * mix(k.min(1.6), 1.0, shut) / 19.0 + if left { 0.0 } else { 0.5 };
        let v = (fract(t) - 0.5) * 19.0;
        let dt = round_box(nu - 1.0 + 4.0 * shut, v, 10.5, 4.6, 3.0) * u;
        let a = (0.5 - dt).clamp(0.0, 1.0) * show * solid;
        if a > 0.0 {
            o = lay(metal(0.75 - v / 4.6 * 0.4 + 0.2 * (nu * 0.25).cos()), a, o);
        }
    }
    // 引き手
    let (a, b) = ((x - w * 0.5) / u, (y - ys) / u);
    if a.abs() < 90.0 && b > -80.0 && b < 190.0 && ys < h.max(p[19]) + 200.0 * u {
        let body = round_box(a, b - 4.0, 30.0 - 0.13 * b, 42.0, 12.0);
        let (tx, ty) = (a * p[7] + (b - 16.0) * p[8], -a * p[8] + (b - 16.0) * p[7]);
        let tab = round_box(tx, ty - 62.0, 15.0, 58.0, 9.0).max(-round_box(tx, ty - 90.0, 7.0, 20.0, 5.0));
        let on = show * solid;
        o = lay([0.0; 3], 0.4 * (1.0 - smooth(-4.0, 16.0, body.min(tab))) * on, o);
        let rim = |d: f32| 0.3 * (1.0 - smooth(1.6, 3.0, -d));
        o = lay(metal(0.72 - a * 0.011 - b * 0.003 - rim(body)), (0.5 - body * u).clamp(0.0, 1.0) * on, o);
        o = lay(metal(0.62 + 0.3 * (tx / 15.0 + 0.5).cos() - (ty - 60.0) * 0.003 - rim(tab)), (0.5 - tab * u).clamp(0.0, 1.0) * on, o);
    }
    o
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h - k * h * (1.0 - h)
}
/// ジグソーの 1 辺: 線 y = 0 から、向き `s`（+1 = y の正の側へ出る）に丸い出っぱり。返すのは y の負の側が負の距離
fn knob(x: f32, y: f32, s: f32) -> f32 {
    let d = len(x - 0.5, y - s * 0.085) - 0.105;
    if s > 0.0 { smin(y, d, 0.03) } else { -smin(-y, d, 0.03) }
}
/// 並んでいるピースの番号の範囲（左・上・右・下）。VR では画面の外側にも並ぶ
fn cells(p: &[f32; 20]) -> [i32; 4] {
    let (nx, ny) = (p[4], p[5]);
    if p[15] <= 0.0 {
        return [0, 0, nx as i32, ny as i32];
    }
    let (cw, ch) = (p[0] / nx, p[1] / ny);
    // 切り上げは、符号を逆にして
    [cell_of(p[16], cw) as i32, cell_of(p[17], ch) as i32, -cell_of(-p[18], cw) as i32, -cell_of(-p[19], ch) as i32]
}
/// ピース (i, j) の外への距離（`u`・`v` はますの左上から。ます 1 つ分が 1）。`all` は並んでいる範囲（端の辺はまっすぐ）
fn jigsaw(i: i32, j: i32, u: f32, v: f32, all: [i32; 4]) -> f32 {
    let s = |k: u32, a: i32, b: i32| if rnd(k, (a * 64 + b) as u32) < 0.5 { 1.0 } else { -1.0 };
    let bottom = if j + 1 == all[3] { v - 1.0 } else { knob(u, v - 1.0, s(300, i, j)) };
    let top = if j == all[1] { -v } else { -knob(u, v, s(300, i, j - 1)) };
    let right = if i + 1 == all[2] { u - 1.0 } else { knob(v, u - 1.0, s(301, i, j)) };
    let left = if i == all[0] { -u } else { -knob(v, u, s(301, i - 1, j)) };
    bottom.max(top).max(right.max(left))
}
/// ピースが外れ始める時刻（VR の画面の外側では、縁のものに続けてすぐに）
fn leaves(i: i32, j: i32, nx: f32, ny: f32) -> f32 {
    let at = |v: f32| if v < 0.0 { 0.12 * v / (0.12 - v) } else if v > 1.0 { 1.0 + 0.05 * (v - 1.0) / (v - 0.95) } else { v };
    0.15 + 0.5 * (at(i as f32 / nx) * 0.62 + at(j as f32 / ny) * 0.38) + 0.13 * rnd(310, (i * 64 + j) as u32)
}
/// 切れ目の暗い線と、内側の光（`d` は中が負の画素の距離を `u` で割ったもの）
fn seam(d: f32, a: f32, b: f32) -> (f32, f32) {
    (1.0 - smooth(0.4, 1.8, -d), (1.0 - smooth(1.2, 5.0, -d)) * (0.5 + 0.5 * (1.0 - a - b).clamp(-1.0, 1.0)))
}

fn puzzle(s: &Stage, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let p = &s.p;
    let (w, h, u, t, nx, ny) = (p[0], p[1], p[2], p[3], p[4], p[5]);
    let (cw, ch) = (w / nx, h / ny);
    let (i0, j0) = ((x / cw).floor() as i32, (y / ch).floor() as i32);
    let all = cells(p);
    let c = pick(x, y);
    let (mut rgb, mut sum) = ([0.0f32; 3], 0.0f32);
    for (di, dj) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
        let (i, j) = (i0 + di, j0 + dj);
        if i < all[0] || j < all[1] || i >= all[2] || j >= all[3] || t >= leaves(i, j, nx, ny) {
            continue;
        }
        let (a, b) = (x / cw - i as f32, y / ch - j as f32);
        let d = jigsaw(i, j, a, b, all) * cw.min(ch);
        // 隣との境は、両方が少し広く持つ（画面の端も欠けない）
        let k = (0.7 - d).clamp(0.0, 1.0);
        if k > 0.0 {
            let (dark, hi) = seam(d / u, a, b);
            let (dark, hi) = (1.0 - 0.6 * dark * p[6], 0.4 * hi * p[6]);
            for n in 0..3 {
                rgb[n] += (c[n] * dark * (1.0 - hi) + s.paint[0][n] * c[3] * hi) * k;
            }
            sum += k;
        }
    }
    let k = sum.min(1.0) / sum.max(1e-4);
    [rgb[0] * k, rgb[1] * k, rgb[2] * k, c[3] * sum.min(1.0)]
}

/// 外れたパズルのピース 1 つ（影か、ピース）
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub shadow: bool,
    /// 中心（絵の全体の画素）
    pub at: [f32; 2],
    /// 回る角度の余弦と正弦・大きさの倍率
    pub turn: [f32; 2],
    pub scale: f32,
    pub cell: [f32; 2],
    /// 影のぼけ（画素）
    pub soft: f32,
    pub lift: f32,
    /// 描く画素の範囲（x0, y0, x1, y1）
    pub bbox: [u32; 4],
}

/// 外れて、画面の中にあるピース（描く順。影を先に）
pub fn parts(s: &Stage) -> Vec<Part> {
    if s.kind != kind::PUZZLE {
        return Vec::new();
    }
    let (w, h, u, p, nx, ny) = (s.p[0], s.p[1], s.p[2], s.p[3], s.p[4], s.p[5]);
    let (cw, ch) = (w / nx, h / ny);
    let all = cells(&s.p);
    let mut list: Vec<(f32, i32, i32)> = (all[1]..all[3]).flat_map(|j| (all[0]..all[2]).map(move |i| (i, j))).map(|(i, j)| (leaves(i, j, nx, ny), i, j)).filter(|t| p >= t.0).collect();
    list.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    for (t0, i, j) in list {
        let id = (i * 64 + j) as u32;
        // 浮き上がってから、回りながら落ちる
        let t = (p - t0) / 0.31;
        if t >= if s.area.wide { 2.0 } else { 1.0 } {
            continue;
        }
        // VR の画面の外側のものは、絵の下の端まで落ちるように速く
        let drop = if (0..nx as i32).contains(&i) && (0..ny as i32).contains(&j) { 2.3 } else { 4.2 };
        let a = 1.0 - (t / 0.3).min(1.0);
        let lift = 1.0 - a * a * a;
        let fall = (t - 0.18).max(0.0);
        let th = (rnd(311, id) - 0.5) * 3.4 * fall + 0.12 * lift * (rnd(312, id) - 0.5);
        let scale = 1.0 + 0.16 * lift;
        let at = [(i as f32 + 0.5) * cw + (rnd(313, id) - 0.5) * 240.0 * u * fall, (j as f32 + 0.5) * ch - 26.0 * u * lift + h * drop * fall * fall];
        let at = [at[0] + s.area.at[0], at[1] + s.area.at[1]];
        let r = len(cw, ch) * 0.5 * scale * 1.22;
        for shadow in [true, false] {
            let (ox, oy, soft) = if shadow { ((10.0 * lift + 26.0 * fall) * u, (16.0 * lift + 40.0 * fall) * u, (4.0 + 17.0 * lift) * u) } else { (0.0, 0.0, 0.0) };
            let c = [at[0] + ox, at[1] + oy];
            let r = r + soft + 1.0;
            let (x0, y0) = ((c[0] - r).floor().max(0.0), (c[1] - r).floor().max(0.0));
            let (x1, y1) = ((c[0] + r).ceil().min(s.area.all[0] as f32), (c[1] + r).ceil().min(s.area.all[1] as f32));
            if x0 < x1 && y0 < y1 {
                out.push(Part { shadow, at: c, turn: [th.cos(), th.sin()], scale, cell: [i as f32, j as f32], soft, lift, bbox: [x0 as u32, y0 as u32, x1 as u32, y1 as u32] });
            }
        }
    }
    out
}

/// ピースの 1 画素（上に重ねる）。位置は絵の全体の画素。GPU の `fs_part` と同じ式
#[inline]
pub fn part_px(s: &Stage, t: &Part, x: f32, y: f32, pick: impl Fn(f32, f32) -> Px) -> Px {
    let pick = |x: f32, y: f32| pick(x + s.area.at[0], y + s.area.at[1]);
    let (w, h, u, nx, ny) = (s.p[0], s.p[1], s.p[2], s.p[4], s.p[5]);
    let (cw, ch) = (w / nx, h / ny);
    let (dx, dy) = (x - t.at[0], y - t.at[1]);
    let (qx, qy) = ((dx * t.turn[0] + dy * t.turn[1]) / t.scale, (-dx * t.turn[1] + dy * t.turn[0]) / t.scale);
    let (a, b) = (qx / cw + 0.5, qy / ch + 0.5);
    let d = jigsaw(t.cell[0] as i32, t.cell[1] as i32, a, b, cells(&s.p)) * cw.min(ch) * t.scale;
    if t.shadow {
        let k = 1.0 - smooth(-t.soft, t.soft, d);
        return if k <= 0.0 { [0.0; 4] } else { [0.0, 0.0, 0.0, 0.34 * k * pick((t.cell[0] + a) * cw, (t.cell[1] + b) * ch)[3]] };
    }
    let k = (0.5 - d).clamp(0.0, 1.0);
    if k <= 0.0 {
        return [0.0; 4];
    }
    let c = pick((t.cell[0] + a) * cw, (t.cell[1] + b) * ch);
    let (dark, hi) = seam(d / u, a, b);
    let (dark, hi) = ((1.0 - 0.4 * dark) * (1.0 + 0.1 * t.lift), 0.55 * hi);
    let q = |n: usize| (cap(c[n] * dark, n, c, s) * (1.0 - hi) + s.paint[0][n] * c[3] * hi) * k;
    [q(0), q(1), q(2), c[3] * k]
}

/// 正三角形の鏡 3 枚で折り返した位置（もとの三角形の中）と、鏡の継ぎ目への近さ
pub(crate) fn fold(x: f32, y: f32) -> ([f32; 2], f32) {
    let j = y / 0.866_025_4;
    let i = x - j * 0.5;
    let (fi, fj) = (i.floor(), j.floor());
    let (a, b) = (i - fi, j - fj);
    // 三角の格子の頂点は 3 色に塗り分けられるので、色ごとに、もとの三角形の頂点へ写す
    let corner = |i: f32, j: f32| {
        let k = (i - j).rem_euclid(3.0) * TAU / 3.0 - FRAC_PI_2;
        [k.cos() * 0.577, k.sin() * 0.577]
    };
    let (p, q, r, wp, wq, wr) = if a + b < 1.0 { (corner(fi, fj), corner(fi + 1.0, fj), corner(fi, fj + 1.0), 1.0 - a - b, a, b) } else { (corner(fi + 1.0, fj + 1.0), corner(fi, fj + 1.0), corner(fi + 1.0, fj), a + b - 1.0, 1.0 - a, 1.0 - b) };
    ([p[0] * wp + q[0] * wq + r[0] * wr, p[1] * wp + q[1] * wq + r[1] * wr], wp.min(wq).min(wr))
}
/// 鏡のように折り返す
fn mirror(v: f32, n: f32) -> f32 {
    let m = v - (v / (2.0 * n)).floor() * 2.0 * n;
    if m > n { 2.0 * n - m } else { m }
}

/// なめらかな雑音（0〜1）
pub(crate) fn noise(x: f32, y: f32, s: u32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (x - fx, y - fy);
    let (tx, ty) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let (i, j) = (fx as i32, fy as i32);
    let v = |a: i32, b: i32| rnd((i + a) as u32 ^ s.wrapping_mul(977), (j + b) as u32);
    mix(mix(v(0, 0), v(1, 0), tx), mix(v(0, 1), v(1, 1), tx), ty)
}
fn fbm(x: f32, y: f32, s: u32, n: u32) -> f32 {
    let (mut a, mut o, mut f, mut sum) = (0.5, 0.0, 1.0, 0.0);
    for i in 0..n {
        o += a * noise(x * f, y * f, s + i);
        sum += a;
        a *= 0.5;
        f *= 2.03;
    }
    o / sum
}
/// 水がその画素に届く時刻（`Stage::p[4]` と比べる）。いくつかのしずくから、むらを付けて広がる。`k` は、VR の画面の外側で縮める度合い
pub(crate) fn wash_time(w: f32, h: f32, u: f32, k: f32, x: f32, y: f32) -> f32 {
    let (a, b) = (x / u, y / u);
    let n = fbm(a / 170.0, b / 170.0, 11, 3) - 0.5;
    let fine = fbm(a / 40.0, b / 40.0, 31, 2) - 0.5;
    let (wx, wy) = (90.0 * (fbm(a / 210.0, b / 210.0, 51, 3) - 0.5), 90.0 * (fbm(a / 210.0, b / 210.0, 71, 3) - 0.5));
    let reach = 0.53 * len(w, h) / u;
    let (a, b) = if k > 0.0 { (near(x, w, k) / u, near(y, h, k) / u) } else { (a, b) };
    let mut t = 9.0f32;
    for i in 0..9u32 {
        t = t.min(0.42 * i as f32 / 9.0 + len(a + wx - rnd(400, i) * w / u, b + wy - rnd(401, i) * h / u) / reach * (0.75 + 0.5 * rnd(402, i)));
    }
    t * (1.0 + 0.8 * n) + 0.08 * n + 0.012 * fine
}
/// 絵の具で描いたように、まわりの一番なめらかな所の色にする（`st` は読む点の間隔）
fn painted(x: f32, y: f32, st: f32, pick: &impl Fn(f32, f32) -> Px) -> Px {
    let mut m = [[0.0f32; 4]; 4];
    let mut l2 = [0.0f32; 4];
    for j in -2..=2 {
        for i in -2..=2 {
            let c = pick((x + i as f32 * st).floor() + 0.5, (y + j as f32 * st).floor() + 0.5);
            let l = 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
            for (k, on) in [i <= 0 && j <= 0, i >= 0 && j <= 0, i <= 0 && j >= 0, i >= 0 && j >= 0].into_iter().enumerate() {
                if on {
                    for n in 0..4 {
                        m[k][n] += c[n] / 9.0;
                    }
                    l2[k] += l * l / 9.0;
                }
            }
        }
    }
    let (mut o, mut sum) = ([0.0f32; 4], 0.0f32);
    for k in 0..4 {
        let l = 0.3 * m[k][0] + 0.59 * m[k][1] + 0.11 * m[k][2];
        let v = (l2[k] - l * l).max(0.0) + 0.0005;
        let q = 1.0 / (v * v);
        for n in 0..4 {
            o[n] += m[k][n] * q;
        }
        sum += q;
    }
    o.map(|v| v / sum)
}

/// 前（`incoming` = false）か次の映像を変えた 1 画素（足す。プリマルチプライド）。位置は絵の全体の画素。GPU の `fs_mix` と同じ式
#[inline]
pub fn mix_px(s: &Stage, x: f32, y: f32, incoming: bool, pick: impl Fn(f32, f32) -> Px) -> Px {
    let [ox, oy] = s.area.at;
    let seam = s.area.seam(x);
    let (x, y, pick) = (x - ox, y - oy, |x: f32, y: f32| pick(x + ox, y + oy));
    let p = &s.p;
    let (w, h, u) = (p[0], p[1], p[2]);
    if s.kind == kind::KALEIDO {
        let d = w.min(h);
        let (a, b) = ((x - w * 0.5) / d, (y - h * 0.5) / d);
        let r = len(a, b);
        let (k1, k2) = (1.0 - smooth(p[4] - 0.05, p[4], r), 1.0 - smooth(p[5] - 0.05, p[5], r));
        let plain = if incoming { k2 } else { (1.0 - k1) * (1.0 - k2) };
        let k = k1 * (1.0 - k2) * if incoming { p[14] } else { 1.0 - p[14] };
        let mut o = [0.0; 4];
        if plain > 0.0 {
            o = pick(x, y).map(|v| v * plain);
        }
        if k > 0.0 {
            let (f, _) = fold((a * p[6] - b * p[7]) * p[8], (a * p[7] + b * p[6]) * p[8]);
            let (fx, fy) = (f[0] * p[9] - f[1] * p[10], f[0] * p[10] + f[1] * p[9]);
            let c = pick(mirror(w * 0.5 + (fx * p[11] + p[12]) * d, w), mirror(h * 0.5 + (fy * p[11] + p[13]) * d, h));
            // 外側の暗さは、画面の角と同じまで
            let r = if p[15] > 0.0 { r.min(far(w, h)) } else { r };
            let q = sat([c[0], c[1], c[2]], 1.3, c[3]).map(|v| v * (1.06 - 0.22 * r));
            for n in 0..3 {
                o[n] += cap(q[n], n, c, s) * k;
            }
            o[3] += c[3] * k;
        }
        return o;
    }
    // 水彩
    let (q, wet, dry) = (p[4], p[5], p[7]);
    let mut at = wash_time(w, h, u, p[15], x, y);
    if let Some((k, other)) = seam {
        // 360 度の絵の左右の端で、水の届く時刻をそろえる
        at = mix(at, wash_time(w, h, u, p[15], other - ox, y), k);
    }
    let e = q - at;
    let g = fbm(x / u / 2.6, y / u / 2.6, 90, 3) - 0.5;
    let d = fbm(x / u / 60.0, y / u / 60.0, 120, 4) - 0.5;
    let paper = s.paint[0];
    // 水だけが先に広がり、薄い色がにじむ
    let ahead = (smooth(-0.075, -0.004, e) * (0.55 + 0.6 * d)).clamp(0.0, 1.0);
    let ln = (e + 0.07) / 0.006;
    let line = 1.0 - 0.1 * (-ln * ln).exp();
    let m = smooth(0.0, 0.016, e) * (0.72 + 0.28 * smooth(0.0, 0.14, e));
    let c = pick(x, y);
    if !incoming {
        if m >= 1.0 {
            return [0.0; 4];
        }
        // 前の映像は、水でにじんで薄れていく
        let b = if wet > 0.0 { painted(x, y, p[8], &pick) } else { c };
        let pale = (p[6] + (0.5 * smooth(-0.3, -0.02, e) + 0.3 * d) * wet).clamp(0.0, 0.95);
        let k = 1.0 + 0.1 * g * wet;
        let q = |n: usize| ((cap(mix(mix(c[n], b[n], wet), paper[n] * c[3], pale) * k, n, c, s) * (1.0 - ahead) + paper[n] * c[3] * 0.6 * ahead) * line * (1.0 - m)).max(0.0);
        return [q(0), q(1), q(2), c[3] * (1.0 - 0.4 * ahead) * (1.0 - m)];
    }
    if m <= 0.0 && ahead <= 0.0 {
        return [0.0; 4];
    }
    let b = if dry < 1.0 { painted(x, y, p[8], &pick) } else { c };
    // ふちに絵の具がたまって濃くなる
    let (r1, r2) = ((e - 0.012) / 0.014, (e - 0.05) / 0.03);
    let rim = (-r1 * r1).exp() + 0.35 * (-r2 * r2).exp();
    let v = sat([b[0], b[1], b[2]], 1.18, b[3]);
    // 絵の具のむら（濃い色の所には、紙の白があまり出ない）
    let bright = 0.25 + 0.75 * (0.3 * v[0] + 0.59 * v[1] + 0.11 * v[2]);
    let v = mix3(v, paper.map(|v| v * b[3]), (0.12 + 0.3 * d).clamp(0.0, 0.5) * (1.0 - dry) * bright);
    let v = sat(v, 1.0 + 0.5 * rim, b[3]).map(|v| v * (1.0 - 0.34 * rim * (1.0 - dry)) * (1.0 + 0.13 * g));
    let q = |n: usize| b[n] * 0.4 * ahead * line * (1.0 - m) + mix(cap(v[n], n, b, s), c[n], dry) * m;
    [q(0), q(1), q(2), c[3] * (0.4 * ahead * (1.0 - m) + m)]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u32, u32); 5] = [(192, 108), (120, 120), (108, 192), (256, 72), (160, 120)];

    fn tone() -> Tone {
        Tone::of(crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709))
    }
    fn pic(x: f32, y: f32) -> Px {
        [x.max(0.0) / 400.0, y.max(0.0) / 400.0, 0.3, 1.0]
    }

    /// 試験で使う画面: 普通の動画と、VR（画面の外側も）
    fn areas() -> Vec<Area> {
        SIZES.iter().map(|(w, h)| Area::whole(*w, *h)).chain(crate::wide::tests::vr_areas()).collect()
    }

    /// 進み 0 では前の映像とぴったり同じ、進み 1 では何も残らない。途中の値は正しい範囲。VR の画面の外側でも
    #[test]
    fn starts_whole_and_leaves_nothing() {
        for k in TransitionKind::STAGE {
            for a in areas() {
                let [w, h] = a.all;
                let at = |p: f32| stage(k, p, &a, &tone());
                let (first, last, way) = (at(0.0), at(1.0), [0.2, 0.45, 0.7, 0.93].map(at));
                for y in (0..h).step_by(3) {
                    for x in (0..w).step_by(3) {
                        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                        let (c, want) = (stage_px(&first, x, y, pic), pic(x, y));
                        assert!((0..4).all(|n| (c[n] - want[n]).abs() < 0.004), "{k:?} {a:?} ({x}, {y}): {c:?} {want:?}");
                        let c = stage_px(&last, x, y, pic);
                        assert!(c[3] < 0.004, "{k:?} {a:?} ({x}, {y}): 終わりに残る {c:?}");
                        for s in &way {
                            let c = stage_px(s, x, y, pic);
                            assert!((0.0..=1.0001).contains(&c[3]) && c[..3].iter().all(|v| (-1e-4..=c[3] + 1e-3).contains(v)), "{k:?} {}: {c:?}", s.p[3]);
                        }
                    }
                }
                assert!(parts(&last).is_empty() && parts(&first).is_empty());
                // VR の画面の真ん中は、普通の動画と同じ（進みの半分まで。そのあとは、開いた所が外側へ広がるのが速くなる）
                let small = Area::whole(a.size[0], a.size[1]);
                for p in [0.1, 0.25, 0.4, 0.5].into_iter().filter(|_| a.wide) {
                    let (s, t) = (at(p), stage(k, p, &small, &tone()));
                    for (x, y) in (h * 3 / 10..h * 7 / 10).flat_map(|y| (w * 4 / 10..w * 6 / 10).map(move |x| (x as f32 + 0.5, y as f32 + 0.5))) {
                        let (x0, y0) = (x - a.at[0], y - a.at[1]);
                        if x0 < 0.3 * t.p[0] || x0 > 0.7 * t.p[0] || y0 < 0.3 * t.p[1] || y0 > 0.7 * t.p[1] {
                            continue;
                        }
                        let (c, want) = (stage_px(&s, x, y, pic), stage_px(&t, x0, y0, |x, y| pic(x + a.at[0], y + a.at[1])));
                        assert!((0..4).all(|n| (c[n] - want[n]).abs() < 0.012), "{k:?} {p} {a:?} ({x}, {y}): {c:?} 普通の動画は {want:?}");
                    }
                }
            }
        }
        assert!(parts(&stage(TransitionKind::Puzzle, 0.5, &Area::whole(1280, 720), &tone())).len() > 10);
    }

    /// 前と次の映像を足すと、いつも画面が埋まる（濃さの合計が 1）。進み 0 は前だけ、進み 1 は次だけ
    #[test]
    fn mixes_always_add_up() {
        for k in [TransitionKind::Kaleidoscope, TransitionKind::Watercolor] {
            for a in areas() {
                let [w, h] = a.all;
                for p in [0.0, 0.12, 0.35, 0.5, 0.66, 0.9, 1.0] {
                    let s = stage(k, p, &a, &tone());
                    for y in (0..h).step_by(5) {
                        for x in (0..w).step_by(5) {
                            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                            let (a, b) = (mix_px(&s, x, y, false, pic), mix_px(&s, x, y, true, pic));
                            assert!((a[3] + b[3] - 1.0).abs() < 1e-3, "{k:?} {w}x{h} {p} ({x}, {y}): {a:?} {b:?}");
                            for (p0, c) in [(0.0, a), (1.0, b)] {
                                if p == p0 {
                                    let want = pic(x, y);
                                    assert!((0..4).all(|n| (c[n] - want[n]).abs() < 0.004), "{k:?} {w}x{h} {p} ({x}, {y}): {c:?} {want:?}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

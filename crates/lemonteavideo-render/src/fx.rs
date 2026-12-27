//! 映像のエフェクトのプログラム（`lemonteavideo_core::effects::compile`）を CPU で描く。
//! GPU の `gpu.wgsl` の `fs_fx` と同じ式（段ごとに、作業の画像 `a`・`b` を読んで `out` に書く）。
//! 画像はプリマルチプライドの RGBA（f32）、画素の中心は (x + 0.5, y + 0.5)。

use lemonteavideo_core::effects::{FxProgram, OUTLINE_NONE, Pass, blend1, noise, op, warp};
use rayon::prelude::*;

/// 画像の外の読み方: 0 = 透明、1 = 端の画素を延ばす、2 = 繰り返す
#[inline(always)]
fn fetch(img: &[f32], w: i32, h: i32, x: i32, y: i32, edge: u32) -> [f32; 4] {
    let (x, y) = match edge {
        0 => {
            if x < 0 || y < 0 || x >= w || y >= h {
                return [0.0; 4];
            }
            (x, y)
        }
        2 => (x.rem_euclid(w), y.rem_euclid(h)),
        _ => (x.clamp(0, w - 1), y.clamp(0, h - 1)),
    };
    let i = (y as usize * w as usize + x as usize) * 4;
    [img[i], img[i + 1], img[i + 2], img[i + 3]]
}

/// バイリニアで読む（`x`・`y` は画素の座標。画素の中心が +0.5）
#[inline(always)]
fn sample(img: &[f32], w: i32, h: i32, x: f32, y: f32, edge: u32) -> [f32; 4] {
    let fx = x - 0.5;
    let fy = y - 0.5;
    let x0 = fx.floor();
    let y0 = fy.floor();
    let tx = fx - x0;
    let ty = fy - y0;
    let (ix, iy) = (x0 as i32, y0 as i32);
    let c00 = fetch(img, w, h, ix, iy, edge);
    let c10 = fetch(img, w, h, ix + 1, iy, edge);
    let c01 = fetch(img, w, h, ix, iy + 1, edge);
    let c11 = fetch(img, w, h, ix + 1, iy + 1, edge);
    let mut o = [0f32; 4];
    for k in 0..4 {
        let top = c00[k] + (c10[k] - c00[k]) * tx;
        let bot = c01[k] + (c11[k] - c01[k]) * tx;
        o[k] = top + (bot - top) * ty;
    }
    o
}

#[inline(always)]
fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[inline(always)]
fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// 1 画素ずつの段の色（アルファで割った色 `c` に掛ける）。`pos` は画素の中心
#[inline(always)]
fn point(o: u32, p: &[f32], c: [f32; 3], pos: [f32; 2]) -> [f32; 3] {
    let col = |i: usize| [p[i], p[i + 1], p[i + 2]];
    match o {
        op::INVERT => mix3(c, [1.0 - c[0], 1.0 - c[1], 1.0 - c[2]], p[0]),
        op::THRESHOLD => {
            let l = luma(c);
            let k = if p[1] <= 0.0 { if l >= p[0] { 1.0 } else { 0.0 } } else { smooth(p[0] - p[1] * 0.5, p[0] + p[1] * 0.5, l) };
            mix3(col(4), col(8), k)
        }
        op::POSTERIZE => {
            let n = p[0];
            c.map(|v| (v.clamp(0.0, 1.0) * n).floor().min(n - 1.0) / (n - 1.0))
        }
        op::GRADMAP => {
            let l = luma(c).clamp(0.0, 1.0);
            let g = if p[1] >= 0.5 {
                if l < 0.5 { mix3(col(4), col(8), l * 2.0) } else { mix3(col(8), col(12), (l - 0.5) * 2.0) }
            } else {
                mix3(col(4), col(12), l)
            };
            mix3(c, g, p[0])
        }
        op::FILL => mix3(c, col(4), p[0]),
        op::NOISE => {
            let s = p[1];
            let (cx, cy) = ((pos[0] / s).floor() as i32, (pos[1] / s).floor() as i32);
            let seed = p[3] as u32;
            let mono = p[2] >= 0.5;
            let mut o = c;
            for k in 0..3 {
                let n = noise(cx, cy, if mono { seed } else { seed.wrapping_add(k as u32 * 101) });
                o[k] = (c[k] + n * 2.0 * p[0]).max(0.0);
            }
            o
        }
        op::BLOCKNOISE => {
            let s = p[1];
            let seed = p[3] as u32;
            let mono = p[2] >= 0.5;
            let soft = p[4];
            let fx = pos[0] / s - 0.5;
            let fy = pos[1] / s - 0.5;
            let (i0, j0) = (fx.floor(), fy.floor());
            let (mut tx, mut ty) = (fx - i0, fy - j0);
            tx = tx * tx * (3.0 - 2.0 * tx);
            ty = ty * ty * (3.0 - 2.0 * ty);
            let (hi, hj) = ((pos[0] / s).floor() as i32, (pos[1] / s).floor() as i32);
            let (i0, j0) = (i0 as i32, j0 as i32);
            let mut o = c;
            for k in 0..3 {
                let sd = if mono { seed } else { seed.wrapping_add(k as u32 * 101) };
                let v = |i: i32, j: i32| noise(i, j, sd) + 0.5;
                let hard = v(hi, hj);
                let top = v(i0, j0) + (v(i0 + 1, j0) - v(i0, j0)) * tx;
                let bot = v(i0, j0 + 1) + (v(i0 + 1, j0 + 1) - v(i0, j0 + 1)) * tx;
                let sm = top + (bot - top) * ty;
                let n = hard + (sm - hard) * soft;
                o[k] = c[k] + (blend1(4, c[k], n) - c[k]) * p[0];
            }
            o
        }
        _ => c,
    }
}

/// 走査線: 画素の行 `y` が入る線の上の端と、線の中を縦に平均するときの数 (GPU の `fx_scan_line` と同じ)
#[inline(always)]
fn scan_line(p: &[f32], y: f32) -> (f32, i32) {
    let period = p[1];
    let n = ((y + p[3]) / period).floor();
    (n * period - p[3], (period.ceil() as i32).clamp(1, 64))
}

/// 走査線: 電子ビームの明るさ (線の中心で 1、端へなだらかに 0)。太さ (暗い所の割合) を t とすると、
/// 線の中心からの距離 (端で 1) が 1 - t の所を真ん中にして smoothstep で落とす。明るさの平均は 1 - t (GPU の `fx_scan_beam` と同じ)
#[inline(always)]
fn scan_beam(p: &[f32], y: f32) -> f32 {
    let period = p[1];
    let v = y + p[3];
    let d = ((v - (v / period).floor() * period) / period - 0.5).abs() * 2.0;
    let wb = 1.0 - p[2];
    let k = wb.min(1.0 - wb);
    if k <= 1.0e-6 {
        return if d < wb { 1.0 } else { 0.0 };
    }
    1.0 - smooth(wb - k, wb + k, d)
}

/// マスクの割合（0〜1）
#[inline(always)]
fn mask_k(p: &[f32], pos: [f32; 2]) -> f32 {
    let (dx, dy) = (pos[0] - p[1], pos[1] - p[2]);
    let (rx, ry) = (p[3], p[4]);
    let d = if rx <= 0.0 || ry <= 0.0 {
        1.0e9
    } else if p[0] < 0.5 {
        let (qx, qy) = (dx / rx, dy / ry);
        ((qx * qx + qy * qy).sqrt() - 1.0) * rx.min(ry)
    } else {
        let r = p[5] * rx.min(ry);
        let qx = dx.abs() - (rx - r);
        let qy = dy.abs() - (ry - r);
        let (mx, my) = (qx.max(0.0), qy.max(0.0));
        (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - r
    };
    let f = p[6];
    let k = if f >= 1.0 { 1.0 - smooth(-f * 0.5, f * 0.5, d) } else { (0.5 - d).clamp(0.0, 1.0) };
    if p[7] >= 0.5 { 1.0 - k } else { k }
}

/// 座標を変える段の読む位置（画素の座標）。None は透明
#[inline(always)]
fn warp_src(p: &[f32], pos: [f32; 2], w: f32, h: f32) -> Option<[f32; 2]> {
    let k = p[0];
    if k == warp::TILE {
        let (nx, ny) = (p[4], p[5]);
        let mut uu = (pos[0] - w * 0.5 - p[7]) / w * nx + 0.5;
        let mut vv = (pos[1] - h * 0.5 - p[8]) / h * ny + 0.5;
        let (cu, cv) = (uu.floor(), vv.floor());
        uu -= cu;
        vv -= cv;
        if p[6] >= 0.5 {
            if (cu as i32).rem_euclid(2) == 1 {
                uu = 1.0 - uu;
            }
            if (cv as i32).rem_euclid(2) == 1 {
                vv = 1.0 - vv;
            }
        }
        Some([uu * w, vv * h])
    } else if k == warp::LENS {
        let (cx, cy) = (w * 0.5, h * 0.5);
        let (dx, dy) = (pos[0] - cx, pos[1] - cy);
        let r2 = (dx * dx + dy * dy) / (cx * cx + cy * cy);
        let f = 1.0 + p[4] * r2;
        Some([cx + dx * f, cy + dy * f])
    } else if k == warp::RIPPLE {
        let (dx, dy) = (pos[0] - p[4], pos[1] - p[5]);
        let r = (dx * dx + dy * dy).sqrt();
        if r < 1.0e-3 {
            return Some(pos);
        }
        let fall = if p[9] > 0.0 { (1.0 - r / p[9]).clamp(0.0, 1.0) } else { 1.0 };
        let disp = p[6] * (std::f32::consts::TAU * r / p[7] - p[8]).sin() * fall;
        Some([pos[0] - dx / r * disp, pos[1] - dy / r * disp])
    } else if k == warp::WAVE {
        Some([pos[0] + p[4] * (std::f32::consts::TAU * pos[1] / p[5] + p[6]).sin(), pos[1]])
    } else if k == warp::PROJECT {
        let (x, y) = (pos[0], pos[1]);
        let ww = p[10] * x + p[11] * y + p[12];
        if ww <= 1.0e-6 {
            return None;
        }
        Some([(p[4] * x + p[5] * y + p[6]) / ww, (p[7] * x + p[8] * y + p[9]) / ww])
    } else if k == warp::MOSAIC {
        let s = p[4];
        Some([((pos[0] - w * 0.5) / s).floor() * s + s * 0.5 + w * 0.5, ((pos[1] - h * 0.5) / s).floor() * s + s * 0.5 + h * 0.5])
    } else {
        Some(pos)
    }
}

/// タイムラインの色（HDR・BT.2020）→ SDR の BT.709 の値にする段（`for_timeline`。core のエフェクトの段の番号と重ならない番号）
pub(crate) const OP_TO_SDR: u32 = 64;
/// SDR の BT.709 の値 → タイムラインの色に戻す段
pub(crate) const OP_FROM_SDR: u32 = 65;

/// タイムラインの色に合わせたプログラム: SDR の BT.709 のタイムライン以外では、エフェクトの前に絵を SDR の BT.709 の値
/// （sRGB の曲線、白 = 1.0。HDR の明るい所は 1 を超える）に直し、エフェクトのあとにタイムラインの色に戻す。
/// エフェクトの色（塗りつぶし・しきい値・グラデーションマップ・グローの色など。8 ビットの sRGB）と、1.0 を白と見る式
/// （反転・しきい値・グローの明るい所の抜き出し）は SDR の値を前提にしているので、PQ のタイムラインでは塗った白が
/// 10000 nits になる・グローがかからない、BT.2020 では赤が文字の赤より鮮やかになる、といったずれがあった。
/// 単色・文字・静止画と同じく、SDR の白は 203 nits（`crate::hdr`）
pub(crate) fn for_timeline(p: FxProgram, t: crate::hdr::Target) -> FxProgram {
    if t.sdr_passthrough() || p.passes.is_empty() {
        return p;
    }
    use lemonteavideo_media::still::Primaries;
    let pass = |op: u32, a: u8, out: u8, m: [[f64; 3]; 3]| {
        let mut q = [0f32; lemonteavideo_core::effects::PASS_VALUES];
        q[..16].copy_from_slice(&color_values(t, m));
        Pass { op, a, b: a, out, p: q }
    };
    // 作業の画像の番号を 1 つずらし、0 番の絵を 1 番に直してから元の段を描き、結果を 0 番に戻す
    let mut passes = vec![pass(OP_TO_SDR, 0, 1, crate::hdr::primaries_matrix(t.primaries, Primaries::Bt709))];
    passes.extend(p.passes.into_iter().map(|ps| Pass { a: ps.a + 1, b: ps.b + 1, out: ps.out + 1, ..ps }));
    passes.push(pass(OP_FROM_SDR, p.result + 1, 0, crate::hdr::primaries_matrix(Primaries::Bt709, t.primaries)));
    FxProgram { passes, result: 0, buffers: p.buffers.max(1) + 1 }
}

/// 色を直す段の値: 0 番 = 伝達関数（0 = SDR、1 = PQ、2 = HLG）、4 番から = 原色の行列の行（4 つおき）
fn color_values(t: crate::hdr::Target, m: [[f64; 3]; 3]) -> [f32; 16] {
    use lemonteavideo_media::still::Trc;
    let mut q = [0f32; 16];
    q[0] = match t.trc {
        Trc::Pq => 1.0,
        Trc::Hlg => 2.0,
        _ => 0.0,
    };
    for (r, row) in m.iter().enumerate() {
        for (k, v) in row.iter().enumerate() {
            q[4 + r * 4 + k] = *v as f32;
        }
    }
    q
}

/// SDR の色を `t` の色に直すときの値（`timeline_color` の `OP_FROM_SDR`）。直さなくてよければ None
pub(crate) fn from_sdr(t: crate::hdr::Target) -> Option<[f32; 16]> {
    use lemonteavideo_media::still::Primaries;
    (!t.sdr_passthrough()).then(|| color_values(t, crate::hdr::primaries_matrix(Primaries::Bt709, t.primaries)))
}

/// `OP_TO_SDR` / `OP_FROM_SDR` の 1 つの色（ストレート）。GPU の `fs_fxcolor` と同じ式
pub(crate) fn timeline_color(op: u32, p: &[f32], c: [f32; 3]) -> [f32; 3] {
    use crate::hdr::{SDR_WHITE_NITS, hlg_decode, hlg_encode, linear_to_srgb, pq_decode, pq_encode, srgb_to_linear};
    let m = |l: [f64; 3]| [0, 1, 2].map(|r| (0..3).map(|k| p[4 + r * 4 + k] as f64 * l[k]).sum::<f64>());
    let c = c.map(|v| v as f64);
    let o = if op == OP_TO_SDR {
        let lin = match p[0] as u32 {
            1 => c.map(|v| pq_decode(v) / SDR_WHITE_NITS),
            2 => hlg_decode(c).map(|v| v / SDR_WHITE_NITS),
            _ => c.map(srgb_to_linear),
        };
        m(lin).map(linear_to_srgb)
    } else {
        let lin = m(c.map(srgb_to_linear)).map(|v| v.max(0.0));
        match p[0] as u32 {
            1 => lin.map(|v| pq_encode(v * SDR_WHITE_NITS)),
            2 => hlg_encode(lin.map(|v| v * SDR_WHITE_NITS)),
            _ => lin.map(linear_to_srgb),
        }
    };
    o.map(|v| v as f32)
}

/// 縁取りの 1 段目（`op::OUTLINE_SEED`）: 上下左右の隣の画素との間に形の輪郭（不透明度がしきい値になる所）があれば、近い方への向き。
/// 隣どうしの不透明度の間をまっすぐ結んで、輪郭の位置を画素より細かく求める（線の外側がぎざぎざにならない）
fn outline_seed(p: &[f32], a: &[f32], w: i32, h: i32, x: i32, y: i32) -> [f32; 4] {
    let al = |x: i32, y: i32| fetch(a, w, h, x, y, 1)[3] * p[1];
    let c = al(x, y);
    let mut best = [OUTLINE_NONE, 0.0, 0.0, 0.0];
    let mut near = 2.0;
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let n = al(x + dx, y + dy);
        if (n >= p[0]) == (c >= p[0]) {
            continue;
        }
        let t = ((p[0] - c) / (n - c)).clamp(0.0, 1.0);
        if t < near {
            near = t;
            best = [0.0, 0.0, dx as f32 * t, dy as f32 * t];
        }
    }
    best
}

/// 縁取りの途中の段（`op::OUTLINE_STEP`）: 縦横 p0 画素離れた画素と自分の持つ輪郭の点のうち、一番近いもの
fn outline_step(p: &[f32], a: &[f32], w: i32, h: i32, x: i32, y: i32) -> [f32; 4] {
    let s = p[0] as i32;
    let mut best = [OUTLINE_NONE, 0.0, 0.0, 0.0];
    let mut near = f32::MAX;
    for j in -1..=1 {
        for i in -1..=1 {
            let (sx, sy) = (x + i * s, y + j * s);
            if sx < 0 || sy < 0 || sx >= w || sy >= h {
                continue;
            }
            let v = fetch(a, w, h, sx, sy, 1);
            if v[0] >= OUTLINE_NONE {
                continue;
            }
            let (cx, cy) = (v[0] + (i * s) as f32, v[1] + (j * s) as f32);
            let (dx, dy) = (cx + v[2], cy + v[3]);
            let d = dx * dx + dy * dy;
            if d < near {
                near = d;
                best = [cx, cy, v[2], v[3]];
            }
        }
    }
    best
}

/// 縁取りの線の濃さ（`op::OUTLINE_DRAW`）: 絵の不透明度 `al`（クリップの不透明度で割ったもの）と、輪郭の点への向き `v` から
fn outline_line(p: &[f32], al: f32, v: [f32; 4]) -> f32 {
    let d = if v[0] >= OUTLINE_NONE { 1.0e6 } else { ((v[0] + v[2]) * (v[0] + v[2]) + (v[1] + v[3]) * (v[1] + v[3])).sqrt() };
    // 形の中は負の距離（中まで塗る。半透明の所には線の色が透ける）
    let d = if al >= p[0] { -d } else { d };
    let t = ((p[2] - d) / p[3] + 0.5).clamp(0.0, 1.0);
    p[7] * if p[3] > 1.0 { t * t * (3.0 - 2.0 * t) } else { t }
}

/// 1 画素の段の結果
#[inline(always)]
fn pass_px(ps: &Pass, a: &[f32], b: &[f32], w: i32, h: i32, x: i32, y: i32) -> [f32; 4] {
    let p = &ps.p;
    let pos = [x as f32 + 0.5, y as f32 + 0.5];
    let i = (y as usize * w as usize + x as usize) * 4;
    let c = [a[i], a[i + 1], a[i + 2], a[i + 3]];
    match ps.op {
        OP_TO_SDR | OP_FROM_SDR => {
            let al = c[3];
            if al <= 0.0 {
                return c;
            }
            let o = timeline_color(ps.op, p, [c[0] / al, c[1] / al, c[2] / al]);
            [o[0] * al, o[1] * al, o[2] * al, al]
        }
        op::INVERT | op::THRESHOLD | op::POSTERIZE | op::GRADMAP | op::FILL | op::NOISE | op::BLOCKNOISE => {
            let al = c[3];
            if al <= 0.0 {
                return c;
            }
            let o = point(ps.op, p, [c[0] / al, c[1] / al, c[2] / al], pos);
            [o[0] * al, o[1] * al, o[2] * al, al]
        }
        op::MASK => {
            let k = mask_k(p, pos);
            c.map(|v| v * k)
        }
        op::BLUR1D => {
            let (dx, dy, sigma, n, step) = (p[0], p[1], p[2], p[3] as i32, p[4]);
            let uniform = p[5] >= 0.5;
            let mut acc = [0f32; 4];
            let mut ws = 0.0;
            for t in -n..=n {
                let off = t as f32 * step;
                let wt = if uniform { 1.0 } else { (-(off * off) / (2.0 * sigma * sigma)).exp() };
                let s = sample(a, w, h, pos[0] + dx * off, pos[1] + dy * off, 1);
                for k in 0..4 {
                    acc[k] += s[k] * wt;
                }
                ws += wt;
            }
            acc.map(|v| v / ws)
        }
        op::RADIAL => {
            let (vx, vy) = ((p[0] - pos[0]) * p[2], (p[1] - pos[1]) * p[2]);
            let len = (vx * vx + vy * vy).sqrt();
            let n = ((len / 1.5).ceil() as i32).clamp(1, 64);
            let mut acc = [0f32; 4];
            for t in 0..n {
                let f = t as f32 / n as f32;
                let s = sample(a, w, h, pos[0] + vx * f, pos[1] + vy * f, 1);
                for k in 0..4 {
                    acc[k] += s[k];
                }
            }
            acc.map(|v| v / n as f32)
        }
        op::BRIGHT => {
            let al = c[3];
            if al <= 0.0 {
                return [0.0; 4];
            }
            let l = luma([c[0] / al, c[1] / al, c[2] / al]);
            let k = (l - p[0]).max(0.0) / (1.0 - p[0]).max(1.0e-3);
            [c[0] * k * p[4], c[1] * k * p[5], c[2] * k * p[6], al * k]
        }
        op::COMBINE => {
            let d = [b[i], b[i + 1], b[i + 2], b[i + 3]];
            if p[0] < 0.5 {
                [c[0] + d[0] * p[1], c[1] + d[1] * p[1], c[2] + d[2] * p[1], (c[3] + d[3] * p[1]).min(1.0)]
            } else {
                [(c[0] + (c[0] - d[0]) * p[1]).max(0.0), (c[1] + (c[1] - d[1]) * p[1]).max(0.0), (c[2] + (c[2] - d[2]) * p[1]).max(0.0), c[3]]
            }
        }
        op::SCANLINES => {
            let (period, beam) = (p[1], scan_beam(p, pos[1]));
            let (top, n) = scan_line(p, pos[1]);
            let mut l = [0f32; 4];
            for k in 0..n {
                let s = sample(a, w, h, pos[0], top + (k as f32 + 0.5) * period / n as f32, 1);
                for j in 0..4 {
                    l[j] += s[j];
                }
            }
            let l = l.map(|v| v / n as f32);
            let al = l[3];
            if al <= 0.0 {
                return [0.0; 4];
            }
            let o = mix3([l[0] / al, l[1] / al, l[2] / al], [p[4], p[5], p[6]], p[0] * (1.0 - beam));
            [o[0] * al, o[1] * al, o[2] * al, al]
        }
        op::WARP => {
            let edge = p[1] as u32;
            if p[0] == warp::RGB_SPLIT {
                let r = sample(a, w, h, pos[0] + p[4], pos[1] + p[5], edge);
                let g = sample(a, w, h, pos[0], pos[1], edge);
                let bb = sample(a, w, h, pos[0] - p[4], pos[1] - p[5], edge);
                return [r[0], g[1], bb[2], r[3].max(g[3]).max(bb[3])];
            }
            match warp_src(p, pos, w as f32, h as f32) {
                Some(s) => sample(a, w, h, s[0], s[1], edge),
                None => [0.0; 4],
            }
        }
        op::OUTLINE_SEED => outline_seed(p, a, w, h, x, y),
        op::OUTLINE_STEP => outline_step(p, a, w, h, x, y),
        op::OUTLINE_DRAW => {
            let al = c[3] * p[1];
            let k = outline_line(p, al, [b[i], b[i + 1], b[i + 2], b[i + 3]]) * (1.0 - al).max(0.0);
            [c[0] + p[4] * k, c[1] + p[5] * k, c[2] + p[6] * k, c[3] + k]
        }
        op::EDGES => {
            let l = |dx: i32, dy: i32, k: usize| {
                let s = fetch(a, w, h, x + dx, y + dy, 1);
                if k == 3 { luma([s[0], s[1], s[2]]) } else { s[k] }
            };
            let mono = p[2] >= 0.5;
            let mut e = [0f32; 3];
            for (ch, ev) in e.iter_mut().enumerate() {
                let k = if mono { 3 } else { ch };
                let gx = -l(-1, -1, k) - 2.0 * l(-1, 0, k) - l(-1, 1, k) + l(1, -1, k) + 2.0 * l(1, 0, k) + l(1, 1, k);
                let gy = -l(-1, -1, k) - 2.0 * l(0, -1, k) - l(1, -1, k) + l(-1, 1, k) + 2.0 * l(0, 1, k) + l(1, 1, k);
                let v = (gx * gx + gy * gy).sqrt().clamp(0.0, 1.0);
                *ev = if p[1] >= 0.5 { 1.0 - v } else { v };
            }
            let al = c[3];
            let mut o = c;
            for k in 0..3 {
                o[k] = c[k] + (e[k] * al - c[k]) * p[0];
            }
            o
        }
        _ => c,
    }
}

/// プログラムを描く。`bufs[0]` にクリップの絵（`w` x `h`）を入れておく。結果は `bufs[prog.result]`
pub(crate) fn run(prog: &FxProgram, bufs: &mut Vec<Vec<f32>>, w: u32, h: u32) {
    let n = (w * h * 4) as usize;
    while bufs.len() < prog.buffers as usize {
        bufs.push(Vec::new());
    }
    for ps in &prog.passes {
        let mut out = std::mem::take(&mut bufs[ps.out as usize]);
        out.clear();
        out.resize(n, 0.0);
        {
            let a = &bufs[ps.a as usize];
            let b = &bufs[ps.b as usize];
            let (wi, hi) = (w as i32, h as i32);
            out.par_chunks_mut(4 * w as usize).enumerate().for_each(|(y, row)| {
                for x in 0..wi {
                    let o = pass_px(ps, a, b, wi, hi, x, y as i32);
                    row[x as usize * 4..x as usize * 4 + 4].copy_from_slice(&o);
                }
            });
        }
        bufs[ps.out as usize] = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::effects::{EffectKind, FxContext, VideoEffect, compile};

    fn ctx(w: u32, h: u32) -> FxContext {
        FxContext { w, h, unit: 1.0, frame: 0, time: 0.0, anchor: (w as f64 / 2.0, h as f64 / 2.0), opacity: 1.0 }
    }

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 4]) -> Vec<f32> {
        let f = &f;
        (0..h).flat_map(|y| (0..w).flat_map(move |x| f(x, y))).collect()
    }

    fn run1(list: &[VideoEffect], src: Vec<f32>, w: u32, h: u32) -> Vec<f32> {
        let prog = compile(list, &ctx(w, h));
        let mut bufs = vec![src];
        run(&prog, &mut bufs, w, h);
        bufs[prog.result as usize].clone()
    }

    #[test]
    fn invert_and_threshold() {
        let src = img(4, 1, |x, _| [x as f32 / 3.0 * 0.5, x as f32 / 3.0 * 0.5, x as f32 / 3.0 * 0.5, 0.5]);
        let o = run1(&[VideoEffect::new(EffectKind::Invert, 1)], src.clone(), 4, 1);
        assert!((o[0] - 0.5).abs() < 1e-6 && o[3] == 0.5);
        let o = run1(&[VideoEffect::new(EffectKind::Threshold, 1)], src, 4, 1);
        // 0, 1/3 → 黒、2/3, 1 → 白（アルファ 0.5 を掛けた値）
        assert_eq!([o[0], o[4], o[8], o[12]], [0.0, 0.0, 0.5, 0.5]);
    }

    #[test]
    fn blur_keeps_flat_and_spreads_dot() {
        let (w, h) = (31, 31);
        let flat = img(w, h, |_, _| [0.4, 0.4, 0.4, 1.0]);
        let o = run1(&[VideoEffect::new(EffectKind::Blur, 1)], flat, w, h);
        assert!(o.iter().step_by(4).all(|v| (v - 0.4).abs() < 1e-5));
        let dot = img(w, h, |x, y| if x == 15 && y == 15 { [1.0; 4] } else { [0.0; 4] });
        let o = run1(&[VideoEffect::new(EffectKind::Blur, 1)], dot, w, h);
        let sum: f32 = o.iter().skip(3).step_by(4).sum();
        assert!((sum - 1.0).abs() < 1e-3, "{sum}");
        assert!(o[(15 * w as usize + 20) * 4 + 3] > 0.0);
    }

    #[test]
    fn glow_keeps_original() {
        // しきい値より暗い絵はそのまま、明るい所は明るくなる（元の絵を足し合わせる）
        let (w, h) = (200, 20);
        let src = img(w, h, |x, _| if x < 100 { [0.2, 0.2, 0.2, 1.0] } else { [0.9, 0.9, 0.9, 1.0] });
        for k in [EffectKind::Glow, EffectKind::Sharpen, EffectKind::LightRays] {
            let o = run1(&[VideoEffect::new(k, 1)], src.clone(), w, h);
            let at = |x: usize| o[(10 * 200 + x) * 4];
            assert!((at(2) - 0.2).abs() < 0.01, "{k:?} {}", at(2));
            assert!(at(198) >= 0.89, "{k:?} {}", at(198));
        }
    }

    /// 走査線 (ブラウン管): 1 本の線の中は縦に同じ中身 (線の高さの中の絵の平均)。明るさはビームの形 (中心が明るく、端へなだらかに暗い) で、
    /// 平均の明るさは前の「暗い横線を重ねる」と同じ 1 - 太さ。横の細かさは残る
    #[test]
    fn scanlines_collapse_rows_into_beams() {
        let (w, h) = (8, 64);
        // 1 行ごとに白黒が入れ替わる横縞と、1 列ごとの縦縞
        let src = img(w, h, |x, y| {
            let v = if (y % 2 == 0) == (x % 2 == 0) { 1.0 } else { 0.0 };
            [v, v, v, 1.0]
        });
        let mut e = VideoEffect::new(EffectKind::Scanlines, 1);
        e.set("spacing", 8.0);
        e.set("thickness", 50.0);
        e.set("amount", 100.0);
        let o = run1(&[e.clone()], src, w, h);
        let at = |x: usize, y: usize| o[(y * w as usize + x) * 4];
        // 線の中心 (前の明るい帯の中心: 5 行目と 6 行目の境) の両側の行は、縦に平均した 0.5 にビームの明るさ (0.96) を掛けた同じ値。
        // 元の 1 行おきの縞は消える (前の作りでは 1 と 0 のまま)
        // 最後の線は画像の下にはみ出す (端の行を延ばして平均する) ので除く
        for line in 0..h as usize / 8 - 1 {
            let c = line * 8 + 5;
            assert!((at(0, c) - at(0, c + 1)).abs() < 1e-5 && (at(0, c) - 0.5 * 0.957).abs() < 0.01, "{line}: {} {}", at(0, c), at(0, c + 1));
            assert!((at(1, c) - at(0, c)).abs() < 1e-5, "{line}: 列で違う {} {}", at(1, c), at(0, c));
            // 前の暗い帯の中心 (線の頭から 2 行目) は暗い
            assert!(at(0, line * 8 + 2) < 0.05, "{line}: {}", at(0, line * 8 + 2));
        }
        // 平坦な絵の明るさの平均は 1 - 太さ
        let flat = run1(&[e], img(w, h, |_, _| [1.0; 4]), w, h);
        let mean: f32 = flat.iter().step_by(4).sum::<f32>() / (w * h) as f32;
        assert!((mean - 0.5).abs() < 0.03, "{mean}");
        // 横の細かさは残る: 縦縞は 1 列ごとに違う値のまま
        let src = img(w, h, |x, _| if x % 2 == 0 { [1.0; 4] } else { [0.0, 0.0, 0.0, 1.0] });
        let mut e = VideoEffect::new(EffectKind::Scanlines, 1);
        e.set("spacing", 8.0);
        let o = run1(&[e], src, w, h);
        assert!(o[(6 * w as usize) * 4] > 0.9 && o[(6 * w as usize + 1) * 4] < 0.01);
    }

    /// 緑の円（縁は 1 画素で滑らか）。`op` はクリップの不透明度
    fn discs(w: u32, h: u32, list: &[(f32, f32, f32)], op: f32) -> Vec<f32> {
        img(w, h, |x, y| {
            let a = list.iter().map(|&(cx, cy, r)| (r + 0.5 - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy)).clamp(0.0, 1.0)).fold(0.0, f32::max) * op;
            [0.0, a, 0.0, a]
        })
    }

    fn outline(vals: &[(&str, f64)]) -> VideoEffect {
        let mut e = VideoEffect::new(EffectKind::Outline, 1);
        for (n, v) in vals {
            e.set(n, *v);
        }
        e
    }

    /// 縁取り: 形の外側に、輪郭からの距離が太さまでの線が付く（離れた形・画素の途中の縁も、太い線も）。形の中はそのまま
    #[test]
    fn outline_follows_the_shape() {
        let (w, h) = (240u32, 200u32);
        let shape = [(80.3, 99.6, 30.0), (150.7, 80.2, 12.5), (120.0, 150.0, 2.0)];
        let src = discs(w, h, &shape, 1.0);
        for border in [1.5, 8.0, 41.0] {
            let o = run1(&[outline(&[("border", border)])], src.clone(), w, h);
            let mut worst = 0f32;
            for y in 0..h {
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    let d = shape.iter().map(|&(cx, cy, r)| (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) - r).fold(f32::MAX, f32::min);
                    if d < -1.0 {
                        assert_eq!(o[i..i + 4], src[i..i + 4], "形の中はそのまま");
                        continue;
                    }
                    worst = worst.max((o[i + 3] - (border as f32 + 0.5 - d).clamp(0.0, 1.0)).abs());
                    // 線は白: 赤 = 線の濃さ、緑 = 全部
                    if d > 1.0 {
                        assert!((o[i] - o[i + 3]).abs() < 1e-5 && (o[i + 1] - o[i + 3]).abs() < 1e-5);
                    }
                }
            }
            eprintln!("縁取り {border} px: 濃さの差の最大 {worst:.3}");
            assert!(worst < 0.2, "太さ {border}: {worst}");
        }
    }

    /// フェードの途中（クリップの不透明度が掛かった絵）でも形が変わらず、不透明な絵の結果にその不透明度を掛けたものと同じ
    #[test]
    fn outline_fades_with_the_clip() {
        let (w, h) = (120u32, 100u32);
        let e = outline(&[("border", 9.0), ("feather", 5.0), ("opacity", 80.0), ("color", lemonteavideo_core::keyframe::pack_rgba([255, 128, 0, 255]))]);
        let full = run1(&[e.clone()], discs(w, h, &[(60.0, 50.0, 20.0)], 1.0), w, h);
        for op in [0.7f32, 0.2, 0.01] {
            let prog = compile(&[e.clone()], &FxContext { opacity: op as f64, ..ctx(w, h) });
            let mut bufs = vec![discs(w, h, &[(60.0, 50.0, 20.0)], op)];
            run(&prog, &mut bufs, w, h);
            let max = bufs[prog.result as usize].iter().zip(&full).map(|(a, b)| (a - b * op).abs()).fold(0.0, f32::max);
            assert!(max < 1e-4, "不透明度 {op}: {max}");
        }
    }

    /// ぼかし: 太さの所で濃さが半分になり、外へなだらかに消える。画面いっぱいの絵には線が付かない
    #[test]
    fn outline_softens_and_ignores_the_screen_edge() {
        let (w, h) = (200u32, 100u32);
        let o = run1(&[outline(&[("border", 20.0), ("feather", 16.0)])], discs(w, h, &[(60.0, 50.0, 30.0)], 1.0), w, h);
        let a = |x: usize| o[(50 * w as usize + x) * 4 + 3];
        // 右の輪郭は x = 90
        assert!(a(95) > 0.999 && (a(109) + a(110) - 1.0).abs() < 0.05 && a(119) < 0.001, "{} {} {} {}", a(95), a(109), a(110), a(119));
        assert!((90..125).all(|x| a(x) >= a(x + 1)));
        let full = img(w, h, |x, _| [x as f32 / 200.0, 0.5, 0.2, 1.0]);
        assert_eq!(run1(&[outline(&[("border", 30.0)])], full.clone(), w, h), full);
        // 何も描いていない絵にも付かない
        let empty = img(w, h, |_, _| [0.0; 4]);
        assert_eq!(run1(&[outline(&[("border", 30.0)])], empty.clone(), w, h), empty);
    }

    #[test]
    fn mask_cuts_outside() {
        let (w, h) = (100, 100);
        let mut m = VideoEffect::new(EffectKind::Mask, 1);
        m.set("width", 40.0);
        m.set("height", 40.0);
        m.set("feather", 0.0);
        let o = run1(&[m], img(w, h, |_, _| [1.0; 4]), w, h);
        assert_eq!(o[(50 * 100 + 50) * 4 + 3], 1.0);
        assert_eq!(o[(5 * 100 + 5) * 4 + 3], 0.0);
    }

    #[test]
    fn tile_repeats() {
        let (w, h) = (90, 30);
        let src = img(w, h, |x, _| if x < 45 { [1.0, 0.0, 0.0, 1.0] } else { [0.0, 0.0, 1.0, 1.0] });
        let mut t = VideoEffect::new(EffectKind::Tile, 1);
        t.set("count_x", 3.0);
        t.set("count_y", 1.0);
        let o = run1(&[t], src, w, h);
        // 3 つに並ぶ: 各 30 画素の左半分が赤
        for cell in 0..3 {
            let x = cell * 30 + 5;
            assert!(o[x * 4] > 0.9, "cell {cell}");
            let x = cell * 30 + 25;
            assert!(o[x * 4 + 2] > 0.9, "cell {cell}");
        }
    }
}

//! VR の映像（正距円筒）を、普通の画面に写す（`LayerContent::Vr`。クリップの `vr`）。
//!
//! 写す先は、クリップのあるタイムラインと同じ大きさの画面（グループと同じ仕組みで、上に位置・大きさ・エフェクトなどが掛かる）。画面の点
//! ごとに見る人からの向きを求め、その向きの絵の位置をバイキュービックで読む。GPU（`gpu.wgsl` の `fs_vr`）と CPU（`draw`）は同じ式。
//! - 素材は元の大きさのまま読む: 絵の一部を広げて使うので、画面の大きさに合わせて縮めて読むと粗くなる。デコーダーは、平らに置いた同じ素材と
//!   分ける（`lemonteavideo_core::vr_key`）
//! - 元の絵のほうが細かい所（小さい画面・広い画角）は、1 画素の中の n x n か所の平均にする（`Shot::taps`）。大きく縮めるときは、1 か所ずつは
//!   周り 4 画素から読む（`COARSE`）

use lemonteavideo_core::vr::VrView;
use rayon::prelude::*;
use std::f32::consts::PI;

/// 素材を読む枠の 1 辺の上限（画素。どの GPU でも 1 枚の画像にできる大きさ）。これより大きい素材（16K など）は縮めて読む
const READ_MAX: u32 = 8192;

/// 1 画素の中で読む所が縦横これ以上（3 分の 1 より小さく縮める）なら、1 か所ずつはバイキュービックでなくバイリニアで読む。3 画素より広い範囲の
/// 平均になるので見た目は同じで、読む回数が 4 分の 1 になる（内蔵 GPU では、小さいプレビューのほうが重かった）。`gpu.wgsl` と同じ値
pub(crate) const COARSE: u32 = 3;

/// 素材（`size`。分からなければ (0, 0)）を読む枠
pub(crate) fn read_box(size: (u32, u32)) -> (u32, u32) {
    if size.0 == 0 || size.1 == 0 {
        return (READ_MAX, READ_MAX);
    }
    let k = (READ_MAX as f64 / size.0.max(size.1) as f64).min(1.0);
    (((size.0 as f64 * k).round() as u32).max(2), ((size.1 as f64 * k).round() as u32).max(2))
}

/// 1 枚を写すための値（GPU に渡す値と、CPU の計算の両方で使う）
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shot {
    /// 画面の中心と、中心から見る人までの距離（画素）
    pub center: [f32; 2],
    pub focal: f32,
    /// 画面の点を、映像の中の向きに直す行列（`VrView::turn`）
    pub turn: [[f32; 3]; 3],
    /// 使う目の絵の左上と大きさ（元の絵の画素）
    pub part: [f32; 4],
    /// 絵の横に入る方位（ラジアン）
    pub span: f32,
    /// 左右の端がつながっているか（360 度）
    pub around: bool,
    /// 1 画素の中で読む所の、縦横の数
    pub taps: u32,
}

impl Shot {
    /// `iw` x `ih` の絵を、`w` x `h` の画面に写す
    pub fn of(v: &VrView, w: u32, h: u32, iw: u32, ih: u32) -> Shot {
        let (iw, ih) = (iw as f64, ih as f64);
        let p = v.part();
        // 目の絵の境を画素にそろえる（もう片方の目の絵が混ざらないように）
        let (x0, y0) = ((p[0] * iw).round(), (p[1] * ih).round());
        let part = [x0, y0, ((p[0] + p[2]) * iw).round() - x0, ((p[1] + p[3]) * ih).round() - y0];
        let focal = v.focal(w as f64, h as f64);
        let span = v.kind.span().to_radians();
        // 画面の中心の 1 画素に、元の絵の何画素が入るか（中心がいちばん細かい）
        let dense = (part[2] / span).max(part[3] / std::f64::consts::PI) / focal;
        Shot {
            center: [w as f32 / 2.0, h as f32 / 2.0],
            focal: focal as f32,
            turn: v.turn().map(|r| r.map(|x| x as f32)),
            part: part.map(|x| x as f32),
            span: span as f32,
            around: !v.kind.half(),
            taps: ((dense - 0.05).ceil() as u32).clamp(1, 8),
        }
    }

    /// 画面の点に見える、目の絵の中の位置（画素の中心が整数）
    #[inline(always)]
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        let (rx, ry) = ((x - self.center[0]) / self.focal, (self.center[1] - y) / self.focal);
        let d = self.turn.map(|m| m[0] * rx + m[1] * ry + m[2]);
        let lon = d[0].atan2(d[2]);
        let lat = d[1].atan2((d[0] * d[0] + d[2] * d[2]).sqrt());
        ((lon / self.span + 0.5) * self.part[2] - 0.5, (0.5 - lat / PI) * self.part[3] - 0.5)
    }
}

/// バイキュービックの重み（`gpu.wgsl` の `cubic` と同じ。a = -0.6）
#[inline(always)]
pub(crate) fn cubic(x: f32) -> f32 {
    let a = x.abs();
    if a <= 1.0 {
        1.4 * a * a * a - 2.4 * a * a + 1.0
    } else if a < 2.0 {
        -0.6 * a * a * a + 3.0 * a * a - 4.8 * a + 2.4
    } else {
        0.0
    }
}

/// 画面 `dst`（`w` x `h`、プリマルチプライドの RGBA）に、横 `iw` 画素の絵を写して重ねる。`texel` は絵の画素（プリマルチプライド）
pub(crate) fn draw(dst: &mut [f32], w: u32, h: u32, iw: u32, texel: impl Fn(usize) -> [f32; 4] + Sync, s: &Shot, opacity: f32) {
    let (x0, y0, pw, ph) = (s.part[0] as i64, s.part[1] as i64, s.part[2] as i64, s.part[3] as i64);
    let get = |x: i64, y: i64| {
        let x = if s.around { x.rem_euclid(pw) } else { x.clamp(0, pw - 1) };
        texel(((y0 + y.clamp(0, ph - 1)) * iw as i64 + x0 + x) as usize)
    };
    let read = |x: f32, y: f32| -> [f32; 4] {
        let (u, v) = s.at(x, y);
        // 180 度の映像には後ろがない（端の 1 画素でなだらかに透明にする）
        let cover = if s.around { 1.0 } else { (u + 1.0).min(s.part[2] - u).clamp(0.0, 1.0) };
        if cover <= 0.0 {
            return [0.0; 4];
        }
        let (fx, fy) = (u.floor(), v.floor());
        let (tx, ty) = (u - fx, v - fy);
        if s.taps >= COARSE {
            let (i, j) = (fx as i64, fy as i64);
            let (a, b, c, d) = (get(i, j), get(i + 1, j), get(i, j + 1), get(i + 1, j + 1));
            return std::array::from_fn(|k| {
                let (top, bottom) = (a[k] + (b[k] - a[k]) * tx, c[k] + (d[k] - c[k]) * tx);
                (top + (bottom - top) * ty) * cover
            });
        }
        let (mut acc, mut sum) = ([0f32; 4], 0f32);
        for j in -1..=2i64 {
            let wy = cubic(j as f32 - ty);
            for i in -1..=2i64 {
                let g = cubic(i as f32 - tx) * wy;
                let c = get(fx as i64 + i, fy as i64 + j);
                (0..4).for_each(|k| acc[k] += c[k] * g);
                sum += g;
            }
        }
        let a = (acc[3] / sum).clamp(0.0, 1.0);
        [(acc[0] / sum).clamp(0.0, a) * cover, (acc[1] / sum).clamp(0.0, a) * cover, (acc[2] / sum).clamp(0.0, a) * cover, a * cover]
    };
    let n = s.taps;
    dst.par_chunks_mut(w as usize * 4).take(h as usize).enumerate().for_each(|(y, row)| {
        for (x, d) in row.chunks_exact_mut(4).enumerate() {
            let mut acc = [0f32; 4];
            for j in 0..n {
                for i in 0..n {
                    let c = read(x as f32 + (i as f32 + 0.5) / n as f32, y as f32 + (j as f32 + 0.5) / n as f32);
                    (0..4).for_each(|k| acc[k] += c[k]);
                }
            }
            let c = acc.map(|v| v / (n * n) as f32 * opacity);
            (0..4).for_each(|k| d[k] = c[k] + d[k] * (1.0 - c[3]));
        }
    });
}

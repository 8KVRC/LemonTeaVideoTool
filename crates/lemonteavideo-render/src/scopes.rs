//! スコープ: 波形（Y・RGB の重ね・RGB のパレード）、ベクトルスコープ、ヒストグラム、CIE 1931 の色度図（docs/COLOR_GRADING.md）。
//!
//! プレビューの合成の結果（RGBA8、プリマルチプライド）から、スコープの絵（RGBA8、ストレート。背景は透明）を作る。
//! 目盛り・文字は画面の側（egui）で描く。ここは目盛りの位置を出す関数（`vector_targets`・`cie_locus`・`level_of_nits`）も持つ。
//! 大きな絵は横 `MAX_SRC_W` 画素まで間引いて読む（8K のプレビューでも 1 回 数 ms）。

use lemonteavideo_core::ColorSpace;

/// 読む絵の横の画素の上限（それより大きい絵は間引く）
pub const MAX_SRC_W: usize = 640;

/// スコープの種類
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    /// 波形（明るさ）
    WaveY,
    /// 波形（R・G・B の重ね）
    WaveRgb,
    /// RGB のパレード
    Parade,
    /// ベクトルスコープ
    Vector,
    /// ヒストグラム
    Histogram,
    /// CIE 1931 の色度図
    Cie,
}

impl ScopeKind {
    pub const ALL: [ScopeKind; 6] = [ScopeKind::WaveY, ScopeKind::WaveRgb, ScopeKind::Parade, ScopeKind::Vector, ScopeKind::Histogram, ScopeKind::Cie];
    pub fn label(self) -> &'static str {
        match self {
            ScopeKind::WaveY => tr!("波形 (Y)"),
            ScopeKind::WaveRgb => tr!("波形 (RGB)"),
            ScopeKind::Parade => tr!("パレード"),
            ScopeKind::Vector => tr!("ベクトルスコープ"),
            ScopeKind::Histogram => tr!("ヒストグラム"),
            ScopeKind::Cie => tr!("色度図 (CIE 1931)"),
        }
    }
    /// 正方形で描くか
    pub fn square(self) -> bool {
        matches!(self, ScopeKind::Vector | ScopeKind::Cie)
    }
}

/// 読む絵（RGBA8 プリマルチプライド）を間引いて、ストレートの 0〜1 の RGB にしたもの
pub struct Sample {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<[f32; 3]>,
}

impl Sample {
    pub fn new(rgba: &[u8], w: usize, h: usize) -> Sample {
        if w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return Sample { w: 0, h: 0, rgb: Vec::new() };
        }
        let step = w.div_ceil(MAX_SRC_W).max(1);
        let (sw, sh) = (w.div_ceil(step), h.div_ceil(step));
        let mut rgb = Vec::with_capacity(sw * sh);
        for y in (0..h).step_by(step) {
            for x in (0..w).step_by(step) {
                let i = (y * w + x) * 4;
                let a = rgba[i + 3] as f32;
                let c = if a > 0.0 { [rgba[i] as f32 / a, rgba[i + 1] as f32 / a, rgba[i + 2] as f32 / a] } else { [0.0; 3] };
                rgb.push(c);
            }
        }
        Sample { w: sw, h: sh, rgb }
    }
}

/// 数を明るさに（少ない数でも見え、多い所は飽和しない）
fn glow(count: f32, k: f32) -> f32 {
    1.0 - (-count * k).exp()
}

fn put(img: &mut [u8], i: usize, c: [f32; 3]) {
    let a = c[0].max(c[1]).max(c[2]).clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    img[i * 4] = (c[0] / a * 255.0).clamp(0.0, 255.0) as u8;
    img[i * 4 + 1] = (c[1] / a * 255.0).clamp(0.0, 255.0) as u8;
    img[i * 4 + 2] = (c[2] / a * 255.0).clamp(0.0, 255.0) as u8;
    img[i * 4 + 3] = (a * 255.0) as u8;
}

/// 明るさの係数（BT.601 / BT.709 / BT.2020）
fn luma_k(cs: ColorSpace) -> [f32; 3] {
    if cs.is_bt2020() {
        [0.2627, 0.6780, 0.0593]
    } else if cs == ColorSpace::Bt601 {
        [0.299, 0.587, 0.114]
    } else {
        [0.2126, 0.7152, 0.0722]
    }
}

/// スコープの絵（`w` × `h`、RGBA8 ストレート）。`gain` は明るさの倍率（1 が標準）
pub fn render(s: &Sample, kind: ScopeKind, w: usize, h: usize, cs: ColorSpace, gain: f32) -> Vec<u8> {
    let mut img = vec![0u8; w * h * 4];
    if s.rgb.is_empty() || w < 4 || h < 4 {
        return img;
    }
    let k = luma_k(cs);
    match kind {
        ScopeKind::WaveY | ScopeKind::WaveRgb | ScopeKind::Parade => {
            let parts = if kind == ScopeKind::Parade { 3 } else { 1 };
            let chans = if kind == ScopeKind::WaveY { 1 } else { 3 };
            let pw = w / parts;
            // 列ごと・段ごとの数（色ごと）
            let mut cnt = vec![0f32; w * h * 3];
            for (i, c) in s.rgb.iter().enumerate() {
                let sx = i % s.w;
                let vals: [f32; 3] = if chans == 1 { [k[0] * c[0] + k[1] * c[1] + k[2] * c[2]; 3] } else { *c };
                for ch in 0..chans {
                    let part = if parts == 3 { ch } else { 0 };
                    let x = part * pw + (sx * pw / s.w).min(pw - 1);
                    let y = ((1.0 - vals[ch].clamp(0.0, 1.0)) * (h - 1) as f32).round() as usize;
                    cnt[(y * w + x) * 3 + ch] += 1.0;
                }
            }
            // 1 列あたりの数で明るさを揃える
            let per_col = (s.h as f32 * s.w as f32 / pw as f32).max(1.0);
            let kk = 24.0 * gain / per_col;
            let col: [[f32; 3]; 3] = [[1.0, 0.25, 0.2], [0.3, 1.0, 0.3], [0.3, 0.45, 1.0]];
            for i in 0..w * h {
                let mut c = [0f32; 3];
                if chans == 1 {
                    let v = glow(cnt[i * 3], kk);
                    c = [v * 0.75, v, v * 0.8];
                } else {
                    for ch in 0..3 {
                        let v = glow(cnt[i * 3 + ch], kk);
                        for j in 0..3 {
                            c[j] += v * col[ch][j];
                        }
                    }
                }
                put(&mut img, i, c);
            }
        }
        ScopeKind::Vector => {
            let n = w.min(h);
            let (ox, oy) = ((w - n) / 2, (h - n) / 2);
            let mut cnt = vec![0f32; w * h];
            let mut colsum = vec![[0f32; 3]; w * h];
            for c in &s.rgb {
                let [x, y] = vector_pos(*c, cs);
                let (px, py) = (ox as f32 + x * (n - 1) as f32, oy as f32 + y * (n - 1) as f32);
                if px < 0.0 || py < 0.0 || px >= w as f32 || py >= h as f32 {
                    continue;
                }
                let i = py as usize * w + px as usize;
                cnt[i] += 1.0;
                for j in 0..3 {
                    colsum[i][j] += c[j];
                }
            }
            let kk = 0.6 * gain * (n * n) as f32 / s.rgb.len().max(1) as f32 / 4.0;
            for i in 0..w * h {
                if cnt[i] > 0.0 {
                    let v = glow(cnt[i], kk);
                    // 点の色: その位置の色を明るくしたもの
                    let m = colsum[i].iter().cloned().fold(1e-6f32, f32::max);
                    let c = colsum[i].map(|x| (x / m * 0.6 + 0.4) * v);
                    put(&mut img, i, c);
                }
            }
        }
        ScopeKind::Histogram => {
            let mut bins = [[0u32; 256]; 4];
            for c in &s.rgb {
                let y = k[0] * c[0] + k[1] * c[1] + k[2] * c[2];
                for (ch, v) in [c[0], c[1], c[2], y].into_iter().enumerate() {
                    bins[ch][(v.clamp(0.0, 1.0) * 255.0).round() as usize] += 1;
                }
            }
            // 端（0 と 255）の山で全体が潰れないよう、端を除いた最大で高さを揃える
            let top = bins.iter().flat_map(|b| b[1..255].iter()).cloned().max().unwrap_or(1).max(1) as f32 / gain.max(0.1);
            let col: [[f32; 3]; 4] = [[0.9, 0.2, 0.2], [0.2, 0.85, 0.3], [0.25, 0.4, 1.0], [0.55, 0.55, 0.55]];
            for x in 0..w {
                let b = (x * 256 / w).min(255);
                let mut acc = vec![[0f32; 3]; h];
                for ch in 0..4 {
                    if bins[ch][b] == 0 {
                        continue;
                    }
                    let hh = ((bins[ch][b] as f32 / top).min(1.0) * (h - 1) as f32) as usize;
                    for (y, a) in acc.iter_mut().enumerate().take(h).skip(h - 1 - hh) {
                        let _ = y;
                        for j in 0..3 {
                            a[j] += col[ch][j] * 0.6;
                        }
                    }
                }
                for (y, a) in acc.iter().enumerate() {
                    put(&mut img, y * w + x, *a);
                }
            }
        }
        ScopeKind::Cie => {
            let n = w.min(h);
            let (ox, oy) = ((w - n) / 2, (h - n) / 2);
            let mut cnt = vec![0f32; w * h];
            let mut colsum = vec![[0f32; 3]; w * h];
            let m = to_xyz(cs);
            for c in &s.rgb {
                let lin = c.map(|v| decode(v, cs));
                let x = m[0][0] * lin[0] + m[0][1] * lin[1] + m[0][2] * lin[2];
                let y = m[1][0] * lin[0] + m[1][1] * lin[1] + m[1][2] * lin[2];
                let z = m[2][0] * lin[0] + m[2][1] * lin[1] + m[2][2] * lin[2];
                let sum = x + y + z;
                if sum <= 1e-5 {
                    continue;
                }
                let [u, v] = cie_pos([x / sum, y / sum]);
                let (px, py) = (ox as f32 + u * (n - 1) as f32, oy as f32 + v * (n - 1) as f32);
                if px < 0.0 || py < 0.0 || px >= w as f32 || py >= h as f32 {
                    continue;
                }
                let i = py as usize * w + px as usize;
                cnt[i] += 1.0;
                for j in 0..3 {
                    colsum[i][j] += c[j];
                }
            }
            let kk = 0.8 * gain * (n * n) as f32 / s.rgb.len().max(1) as f32 / 4.0;
            for i in 0..w * h {
                if cnt[i] > 0.0 {
                    let v = glow(cnt[i], kk);
                    let mx = colsum[i].iter().cloned().fold(1e-6f32, f32::max);
                    put(&mut img, i, colsum[i].map(|x| (x / mx * 0.7 + 0.3) * v));
                }
            }
        }
    }
    img
}

/// ベクトルスコープの位置（0〜1 の正方形。中心 0.5、右 = Cb +、上 = Cr +）。色差 ±0.5 が枠の 0.05〜0.95
pub fn vector_pos(c: [f32; 3], cs: ColorSpace) -> [f32; 2] {
    let k = luma_k(cs);
    let y = k[0] * c[0] + k[1] * c[1] + k[2] * c[2];
    let cb = (c[2] - y) / (2.0 * (1.0 - k[2]));
    let cr = (c[0] - y) / (2.0 * (1.0 - k[0]));
    [0.5 + cb * 0.9, 0.5 - cr * 0.9]
}

/// ベクトルスコープの 75% の色の印（名前, 位置）
pub fn vector_targets(cs: ColorSpace) -> Vec<(&'static str, [f32; 2])> {
    [("R", [0.75, 0.0, 0.0]), ("Yl", [0.75, 0.75, 0.0]), ("G", [0.0, 0.75, 0.0]), ("Cy", [0.0, 0.75, 0.75]), ("B", [0.0, 0.0, 0.75]), ("Mg", [0.75, 0.0, 0.75])].into_iter().map(|(n, c)| (n, vector_pos(c, cs))).collect()
}

/// 肌色の線の向き（ベクトルスコープの中心から、右 = 0 で反時計回りの角度。度）
pub const SKIN_LINE_DEG: f32 = 123.0;

/// 色度図の位置（0〜1 の正方形。x 0〜0.8、y 0〜0.9 を写す。上が y の大きい方）
pub fn cie_pos(xy: [f32; 2]) -> [f32; 2] {
    [0.04 + xy[0] / 0.8 * 0.92, 0.96 - xy[1] / 0.9 * 0.92]
}

/// CIE 1931（2 度）のスペクトルの軌跡（380〜700 nm、10 nm ごと。xy）
pub fn cie_locus() -> &'static [[f32; 2]] {
    &[
        [0.1741, 0.0050],
        [0.1738, 0.0049],
        [0.1733, 0.0048],
        [0.1726, 0.0048],
        [0.1714, 0.0051],
        [0.1689, 0.0069],
        [0.1644, 0.0109],
        [0.1566, 0.0177],
        [0.1440, 0.0297],
        [0.1241, 0.0578],
        [0.0913, 0.1327],
        [0.0454, 0.2950],
        [0.0082, 0.5384],
        [0.0139, 0.7502],
        [0.0743, 0.8338],
        [0.1547, 0.8059],
        [0.2296, 0.7543],
        [0.3016, 0.6923],
        [0.3731, 0.6245],
        [0.4441, 0.5547],
        [0.5125, 0.4866],
        [0.5752, 0.4242],
        [0.6270, 0.3725],
        [0.6658, 0.3340],
        [0.6915, 0.3083],
        [0.7079, 0.2920],
        [0.7190, 0.2809],
        [0.7260, 0.2740],
        [0.7300, 0.2700],
        [0.7320, 0.2680],
        [0.7334, 0.2666],
        [0.7344, 0.2656],
        [0.7347, 0.2653],
    ]
}

/// 原色の三角（BT.709 と BT.2020。名前と R・G・B の xy）
pub fn gamut_triangles() -> [(&'static str, [[f32; 2]; 3]); 3] {
    [("Rec.709", [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]]), ("P3", [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]]), ("Rec.2020", [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]])]
}

/// 信号の値 → 直線（タイムラインの曲線。SDR は 2.4 乗、PQ は nits / 10000、HLG はシーンの光）
fn decode(v: f32, cs: ColorSpace) -> f32 {
    match cs {
        ColorSpace::Bt2020Pq => (lemonteavideo_core::grade::pq_to_nits(v as f64) / 10000.0) as f32,
        ColorSpace::Bt2020Hlg => {
            let (a, b, c) = (0.17883277f32, 0.28466892f32, 0.55991073f32);
            if v <= 0.5 { v * v / 3.0 } else { (((v - c) / a).exp() + b) / 12.0 }
        }
        _ => v.max(0.0).powf(2.4),
    }
}

fn to_xyz(cs: ColorSpace) -> [[f32; 3]; 3] {
    if cs.is_bt2020() {
        [[0.636958, 0.144617, 0.168881], [0.262700, 0.677998, 0.059302], [0.0, 0.028073, 1.060985]]
    } else {
        [[0.412391, 0.357584, 0.180481], [0.212639, 0.715169, 0.072192], [0.019331, 0.119195, 0.950532]]
    }
}

/// HDR のタイムラインで、明るさ（nits）が波形のどの高さ（信号の値 0〜1）か。SDR なら None
pub fn level_of_nits(nits: f64, cs: ColorSpace) -> Option<f32> {
    match cs {
        ColorSpace::Bt2020Pq => Some(lemonteavideo_core::grade::pq_encode(nits as f32)),
        ColorSpace::Bt2020Hlg => {
            // 1000 nits のディスプレイ（システムガンマ 1.2）
            let e = (nits / 1000.0).max(0.0).powf(1.0 / 1.2);
            let v = if e <= 1.0 / 12.0 { (3.0 * e).sqrt() } else { 0.17883277 * (12.0 * e - 0.28466892).ln() + 0.55991073 };
            Some(v as f32)
        }
        _ => None,
    }
}

/// 波形の目盛り（信号の高さ 0〜1、名前）。SDR は 0〜100%、HDR は nits
pub fn wave_marks(cs: ColorSpace) -> Vec<(f32, String)> {
    match cs {
        ColorSpace::Bt2020Pq | ColorSpace::Bt2020Hlg => [0.1, 1.0, 10.0, 100.0, 203.0, 1000.0, 4000.0, 10000.0]
            .into_iter()
            .filter_map(|n| level_of_nits(n, cs).filter(|v| *v <= 1.0001).map(|v| (v, if n >= 1.0 { format!("{n:.0} nits") } else { format!("{n} nits") })))
            .collect(),
        _ => [0, 10, 25, 50, 75, 90, 100].into_iter().map(|p| (p as f32 / 100.0, format!("{p}%"))).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let c = f(x, y);
                v.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        v
    }

    fn lit(img: &[u8], w: usize, x: usize, y: usize) -> u8 {
        img[(y * w + x) * 4 + 3]
    }

    #[test]
    fn waveform_places_levels() {
        // 左半分が黒、右半分が白
        let s = Sample::new(&frame(200, 100, |x, _| if x < 100 { [0, 0, 0] } else { [255, 255, 255] }), 200, 100);
        let img = render(&s, ScopeKind::WaveY, 100, 64, ColorSpace::Bt709, 1.0);
        assert!(lit(&img, 100, 10, 63) > 200 && lit(&img, 100, 10, 0) == 0, "黒は下");
        assert!(lit(&img, 100, 90, 0) > 200 && lit(&img, 100, 90, 63) == 0, "白は上");
        // パレード: 赤い絵は R の区画だけが上
        let s = Sample::new(&frame(64, 64, |_, _| [255, 0, 0]), 64, 64);
        let img = render(&s, ScopeKind::Parade, 96, 64, ColorSpace::Bt709, 1.0);
        assert!(lit(&img, 96, 10, 0) > 200 && lit(&img, 96, 42, 63) > 200 && lit(&img, 96, 74, 63) > 200);
    }

    #[test]
    fn vectorscope_and_histogram() {
        // 灰色は中心
        let s = Sample::new(&frame(64, 64, |_, _| [128, 128, 128]), 64, 64);
        let img = render(&s, ScopeKind::Vector, 101, 101, ColorSpace::Bt709, 1.0);
        assert!(lit(&img, 101, 50, 50) > 0);
        // 赤は R の印の向き
        let s = Sample::new(&frame(64, 64, |_, _| [191, 0, 0]), 64, 64);
        let img = render(&s, ScopeKind::Vector, 101, 101, ColorSpace::Bt709, 1.0);
        let r = vector_targets(ColorSpace::Bt709)[0].1;
        let (px, py) = ((r[0] * 100.0) as usize, (r[1] * 100.0) as usize);
        let near = (px.saturating_sub(2)..px + 3).any(|x| (py.saturating_sub(2)..py + 3).any(|y| lit(&img, 101, x, y) > 0));
        assert!(near, "赤は 75% の R の印の上");
        // ヒストグラム: 中間の灰色は真ん中の列
        let s = Sample::new(&frame(64, 64, |_, _| [128, 128, 128]), 64, 64);
        let img = render(&s, ScopeKind::Histogram, 256, 50, ColorSpace::Bt709, 1.0);
        assert!(lit(&img, 256, 128, 49) > 0 && lit(&img, 256, 128, 1) > 0 && lit(&img, 256, 20, 49) == 0, "{} {} {}", lit(&img, 256, 128, 49), lit(&img, 256, 128, 1), lit(&img, 256, 20, 49));
        // 色度図: 白は D65 のあたり
        let s = Sample::new(&frame(16, 16, |_, _| [255, 255, 255]), 16, 16);
        let img = render(&s, ScopeKind::Cie, 200, 200, ColorSpace::Bt709, 1.0);
        let p = cie_pos([0.3127, 0.3290]);
        let (px, py) = ((p[0] * 199.0) as usize, (p[1] * 199.0) as usize);
        assert!((px - 1..px + 2).any(|x| (py - 1..py + 2).any(|y| lit(&img, 200, x, y) > 0)));
    }

    #[test]
    fn hdr_marks_and_big_frames() {
        let m = wave_marks(ColorSpace::Bt2020Pq);
        let w = m.iter().find(|(_, n)| n == "203 nits").unwrap().0;
        assert!((w - 0.58).abs() < 0.01, "203 nits は PQ の 0.58");
        assert_eq!(wave_marks(ColorSpace::Bt709).len(), 7);
        assert!((level_of_nits(203.0, ColorSpace::Bt2020Hlg).unwrap() - 0.75).abs() < 0.01, "HLG の 203 nits は 0.75");
        // 大きな絵は間引く
        let s = Sample::new(&vec![255u8; 3840 * 2160 * 4], 3840, 2160);
        assert!(s.w <= MAX_SRC_W && s.h * s.w == s.rgb.len());
    }
}

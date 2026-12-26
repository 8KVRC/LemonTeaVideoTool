//! 色の計算: 伝達関数（sRGB・PQ・HLG）・原色の変換・明るすぎる所の抑え方。動画編集の合成（render の `hdr`）と、「変換」で HDR の動画を SDR にするときに使う。
//!
//! HLG は BT.2100 のディスプレイの明るさ 1000 nits（システムガンマ 1.2）として、表示の明るさ ⇔ 信号を変換する（203 nits の白が信号 0.75 になる）。

use crate::still::{Primaries, Trc};
use lemonteavideo_core::grade::SDR_WHITE_NITS;

/// HLG の基準のディスプレイの明るさ（nits）
const HLG_PEAK: f64 = lemonteavideo_core::grade::HLG_PEAK_NITS;

/// sRGB の曲線 → 直線
pub fn srgb_to_linear(v: f64) -> f64 {
    let a = v.abs();
    let l = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    l.copysign(v)
}

/// 直線 → sRGB の曲線
pub fn linear_to_srgb(l: f64) -> f64 {
    let a = l.abs();
    let v = if a <= 0.0031308 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    v.copysign(l)
}

const M1: f64 = 2610.0 / 16384.0;
const M2: f64 = 2523.0 / 4096.0 * 128.0;
const C1: f64 = 3424.0 / 4096.0;
const C2: f64 = 2413.0 / 4096.0 * 32.0;
const C3: f64 = 2392.0 / 4096.0 * 32.0;

/// PQ: 明るさ（nits）→ 信号（0〜1）
pub fn pq_encode(nits: f64) -> f64 {
    let y = (nits / 10000.0).clamp(0.0, 1.0);
    let p = y.powf(M1);
    ((C1 + C2 * p) / (1.0 + C3 * p)).powf(M2)
}

/// PQ: 信号（0〜1）→ 明るさ（nits）
pub fn pq_decode(v: f64) -> f64 {
    let p = v.clamp(0.0, 1.0).powf(1.0 / M2);
    let y = ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1);
    y * 10000.0
}

const HA: f64 = 0.17883277;
const HB: f64 = 0.28466892;
const HC: f64 = 0.55991073;

fn hlg_oetf(e: f64) -> f64 {
    let e = e.max(0.0);
    if e <= 1.0 / 12.0 { (3.0 * e).sqrt() } else { HA * (12.0 * e - HB).ln() + HC }
}

fn hlg_inv_oetf(v: f64) -> f64 {
    let v = v.max(0.0);
    if v <= 0.5 { v * v / 3.0 } else { (((v - HC) / HA).exp() + HB) / 12.0 }
}

/// BT.2020 の輝度の係数
const Y2020: [f64; 3] = [0.2627, 0.6780, 0.0593];

/// HLG: 表示の明るさ（nits。BT.2020 の RGB）→ 信号（逆の OOTF と OETF）
pub fn hlg_encode(rgb: [f64; 3]) -> [f64; 3] {
    let gamma = 1.2;
    let f = rgb.map(|v| (v / HLG_PEAK).max(0.0));
    let yd = Y2020[0] * f[0] + Y2020[1] * f[1] + Y2020[2] * f[2];
    if yd <= 0.0 {
        return [0.0; 3];
    }
    let k = yd.powf((1.0 - gamma) / gamma);
    f.map(|v| hlg_oetf((v * k).min(1.0)))
}

/// HLG: 信号 → 表示の明るさ（nits。BT.2020 の RGB）
pub fn hlg_decode(v: [f64; 3]) -> [f64; 3] {
    let gamma = 1.2;
    let e = v.map(hlg_inv_oetf);
    let ys = Y2020[0] * e[0] + Y2020[1] * e[1] + Y2020[2] * e[2];
    let k = HLG_PEAK * ys.max(0.0).powf(gamma - 1.0);
    e.map(|c| c * k)
}

/// 原色の xy（赤・緑・青）。白は D65
fn xy(p: Primaries) -> [[f64; 2]; 3] {
    match p {
        Primaries::Bt709 => [[0.640, 0.330], [0.300, 0.600], [0.150, 0.060]],
        Primaries::Bt2020 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]],
        Primaries::P3 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]],
    }
}

/// 3 x 3 の行列
pub type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    let mut o = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            o[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

fn inv(m: &M3) -> M3 {
    let d = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let c = |a: usize, b: usize, e: usize, f: usize| m[a][b] * m[e][f] - m[a][f] * m[e][b];
    [
        [c(1, 1, 2, 2) / d, -c(0, 1, 2, 2) / d, c(0, 1, 1, 2) / d],
        [-c(1, 0, 2, 2) / d, c(0, 0, 2, 2) / d, -c(0, 0, 1, 2) / d],
        [c(1, 0, 2, 1) / d, -c(0, 0, 2, 1) / d, c(0, 0, 1, 1) / d],
    ]
}

/// RGB（直線）→ XYZ
fn to_xyz(p: Primaries) -> M3 {
    let x = xy(p);
    let col = |c: [f64; 2]| [c[0] / c[1], 1.0, (1.0 - c[0] - c[1]) / c[1]];
    let (r, g, b) = (col(x[0]), col(x[1]), col(x[2]));
    let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    let w = col([0.3127, 0.3290]);
    let mi = inv(&m);
    let s = [0, 1, 2].map(|i| mi[i][0] * w[0] + mi[i][1] * w[1] + mi[i][2] * w[2]);
    [0, 1, 2].map(|i| [m[i][0] * s[0], m[i][1] * s[1], m[i][2] * s[2]])
}

/// 原色 `from` → `to` の変換（直線の RGB に掛ける）
pub fn primaries_matrix(from: Primaries, to: Primaries) -> M3 {
    if from == to {
        return [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    }
    mul(&inv(&to_xyz(to)), &to_xyz(from))
}

/// 行列を色に掛ける
pub fn apply(m: &M3, c: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

/// SDR のタイムラインで、SDR の白（1.0）より明るい所をなめらかに 1 へ抑える
pub fn soft_clip(v: f64) -> f64 {
    const K: f64 = 0.8;
    if v <= K { v } else { K + (1.0 - K) * (1.0 - (-(v - K) / (1.0 - K)).exp()) }
}

/// HDR（BT.2020 の PQ・HLG）の信号の値 → SDR（BT.709）の信号の値。SDR のタイムラインに HDR の素材を置いたときと同じ色
pub fn hdr_to_sdr(src: Trc, c: [f64; 3]) -> [f64; 3] {
    let nits = if src == Trc::Hlg { hlg_decode(c) } else { c.map(pq_decode) };
    apply(&primaries_matrix(Primaries::Bt2020, Primaries::Bt709), nits.map(|v| v / SDR_WHITE_NITS)).map(|v| linear_to_srgb(soft_clip(v.max(0.0))))
}

/// `hdr_to_sdr` の 3D LUT（.cube。ffmpeg の `lut3d` で使う）
pub fn sdr_cube(src: Trc) -> String {
    const N: usize = 65;
    let mut s = format!("LUT_3D_SIZE {N}\n");
    let m = primaries_matrix(Primaries::Bt2020, Primaries::Bt709);
    let at = |i: usize| i as f64 / (N - 1) as f64;
    // 赤が先に進む並び
    for b in 0..N {
        for g in 0..N {
            for r in 0..N {
                let c = [at(r), at(g), at(b)];
                let nits = if src == Trc::Hlg { hlg_decode(c) } else { c.map(pq_decode) };
                let o = apply(&m, nits.map(|v| v / SDR_WHITE_NITS)).map(|v| linear_to_srgb(soft_clip(v.max(0.0))).clamp(0.0, 1.0));
                s.push_str(&format!("{:.6} {:.6} {:.6}\n", o[0], o[1], o[2]));
            }
        }
    }
    s
}

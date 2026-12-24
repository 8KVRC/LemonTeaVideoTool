//! 静止画・文字・単色をタイムラインの色（色空間と伝達関数）に合わせる（HDR のタイムラインのため）。
//!
//! 合成はタイムラインの信号の値（PQ・HLG・SDR の曲線がかかった値）のまま行うので、素材の色はここで信号の値に直してから重ねる。
//! - SDR の素材（sRGB の画像・文字の色など）は、白を SDR の白の基準（BT.2408 の 203 nits）に合わせて HDR に載せる
//! - HDR の素材（PQ・HLG・直線の float）は、明るさ（nits）を保って載せる。直線の float は 1.0 = SDR の白
//! - SDR のタイムライン（BT.709 / BT.601）では、SDR の素材は今までどおり何もしない。HDR の素材は SDR の白を 1.0 にして、
//!   明るすぎる所はなめらかに抑える（トーンマッピング）
//! - 原色（色域）は BT.709・BT.2020・Display P3 の間で変換する
//!
//! HLG は BT.2100 のディスプレイの明るさ 1000 nits（システムガンマ 1.2）として、表示の明るさ ⇔ 信号を変換する（203 nits の白が信号 0.75 になる）。

use lemonteavideo_core::ColorSpace;
use lemonteavideo_media::still::{Primaries, Still, Trc};

/// SDR の白の基準（nits。ITU-R BT.2408）。色の管理（core の `grade`）と同じ値
pub use lemonteavideo_core::grade::SDR_WHITE_NITS;
/// HLG の基準のディスプレイの明るさ（nits）
const HLG_PEAK: f64 = lemonteavideo_core::grade::HLG_PEAK_NITS;

/// タイムラインの色: 原色と伝達関数
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub primaries: Primaries,
    pub trc: Trc,
}

impl Target {
    pub fn of(cs: ColorSpace) -> Self {
        match cs {
            ColorSpace::Bt709 | ColorSpace::Bt601 => Target { primaries: Primaries::Bt709, trc: Trc::Sdr },
            ColorSpace::Bt2020 => Target { primaries: Primaries::Bt2020, trc: Trc::Sdr },
            ColorSpace::Bt2020Pq => Target { primaries: Primaries::Bt2020, trc: Trc::Pq },
            ColorSpace::Bt2020Hlg => Target { primaries: Primaries::Bt2020, trc: Trc::Hlg },
        }
    }

    /// HDR を理解しない外部プラグインに渡すために、タイムラインの信号の値を SDR（BT.709・sRGB の曲線・SDR の白 = 1）に直す。
    /// SDR の白より明るい所は 1 で切る（SDR のタイムラインと同じ）。SDR の BT.709 / BT.601 のタイムラインでは呼ばない（`sdr_passthrough`。A85）
    pub fn to_plugin_sdr(&self, c: [f64; 3]) -> [f64; 3] {
        let lin = match self.trc {
            Trc::Pq => c.map(|v| pq_decode(v) / SDR_WHITE_NITS),
            Trc::Hlg => hlg_decode(c).map(|v| v / SDR_WHITE_NITS),
            _ => c.map(srgb_to_linear),
        };
        apply(&primaries_matrix(self.primaries, Primaries::Bt709), lin).map(|v| linear_to_srgb(v.clamp(0.0, 1.0)))
    }

    /// `to_plugin_sdr` の逆（プラグインの結果をタイムラインの信号の値に戻す）
    pub fn from_plugin_sdr(&self, c: [f64; 3]) -> [f64; 3] {
        let lin = apply(&primaries_matrix(Primaries::Bt709, self.primaries), c.map(srgb_to_linear)).map(|v| v.max(0.0));
        match self.trc {
            Trc::Pq => lin.map(|v| pq_encode(v * SDR_WHITE_NITS)),
            Trc::Hlg => hlg_encode(lin.map(|v| v * SDR_WHITE_NITS)),
            _ => lin.map(|v| linear_to_srgb(v.min(1.0))),
        }
    }

    /// 外部プラグインに渡す色の情報（タイムラインの色のまま渡すとき。A85）
    pub fn plugin_color(&self, peak_nits: f64) -> lemonteavideo_plugin::ColorInfo {
        use lemonteavideo_plugin::ltv_abi::*;
        lemonteavideo_plugin::ColorInfo {
            primaries: if self.primaries == Primaries::Bt2020 { LTV_PRIMARIES_BT2020 } else { LTV_PRIMARIES_BT709 },
            transfer: match self.trc {
                Trc::Pq => LTV_TRANSFER_PQ,
                Trc::Hlg => LTV_TRANSFER_HLG,
                _ => LTV_TRANSFER_SDR,
            },
            sdr_white: self.white_signal(),
            peak_nits: if self.is_hdr() { peak_nits as f32 } else { 0.0 },
        }
    }

    /// SDR の白（203 nits）の信号の値（SDR は 1、PQ は約 0.58、HLG は 0.75）。合成モード・ルマのマットはこれを白として計算する（A83）
    pub fn white_signal(&self) -> f32 {
        match self.trc {
            Trc::Pq => pq_encode(SDR_WHITE_NITS) as f32,
            Trc::Hlg => hlg_encode([SDR_WHITE_NITS; 3])[1] as f32,
            _ => 1.0,
        }
    }

    /// 明るさ（ルマ）の係数（タイムラインの原色。BT.2020 は 0.2627 / 0.6780 / 0.0593、ほかは BT.709）
    pub fn luma_k(&self) -> [f32; 3] {
        match self.primaries {
            Primaries::Bt2020 => [0.2627, 0.6780, 0.0593],
            _ => [0.2126, 0.7152, 0.0722],
        }
    }

    /// 合成モード・ルマのマットに渡す値 `[白の信号の値, ルマの係数 R, G, B]`（GPU の `Uni::a`）
    pub fn blend_params(&self) -> [f32; 4] {
        let k = self.luma_k();
        [self.white_signal(), k[0], k[1], k[2]]
    }

    /// 黒い背景に重ねた色を戻すとき（`MatteMode::LumaOnBlack`）に、色の信号の値に掛けるマットのべき。録画の色は、直線の光で
    /// アルファを掛けてから信号にしたもの（OBS は sRGB を直線にして重ねる）なので、信号の値はおよそ アルファ^g 倍になっている
    /// （SDR は g = 1/2.2）。アルファで割って戻し、重ねるためにもう一度アルファを掛けると アルファ^(1 - g) 倍。
    /// PQ・HLG の g は、SDR の白より暗い範囲の近似
    pub fn on_black_power(&self) -> f32 {
        1.0 - match self.trc {
            Trc::Pq => 0.2,
            Trc::Hlg => 0.33,
            _ => 1.0 / 2.2,
        }
    }

    /// sRGB の 8 ビットの色を、このタイムラインの色の信号の値（0〜1。HDR は SDR の白の基準）に
    pub fn srgb8_to_signal(&self, c: [u8; 3]) -> [f32; 3] {
        Converter::new(Trc::Sdr, Primaries::Bt709, *self).convert(c.map(|v| v as f64 / 255.0)).map(|v| v as f32)
    }

    /// HDR のタイムライン（PQ・HLG）
    pub fn is_hdr(&self) -> bool {
        matches!(self.trc, Trc::Pq | Trc::Hlg)
    }

    /// SDR の素材（sRGB・BT.709）をそのまま使えるか（今までどおり何もしない）
    pub fn sdr_passthrough(&self) -> bool {
        *self == Target { primaries: Primaries::Bt709, trc: Trc::Sdr }
    }
}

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

type M3 = [[f64; 3]; 3];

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

fn apply(m: &M3, c: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

/// SDR のタイムラインで、SDR の白（1.0）より明るい所をなめらかに 1 へ抑える
fn soft_clip(v: f64) -> f64 {
    const K: f64 = 0.8;
    if v <= K { v } else { K + (1.0 - K) * (1.0 - (-(v - K) / (1.0 - K)).exp()) }
}

/// 素材の色をタイムラインの信号の値に変える変換（素材の伝達関数・原色と、タイムラインの色ごとに 1 つ作って使い回す）
#[derive(Debug, Clone)]
pub struct Converter {
    src: Trc,
    dst: Target,
    m: M3,
    /// 明るさの倍率（直線で。SDR の素材の白を何倍にするか。既定 1 = SDR の白の基準）
    gain: f64,
}

impl Converter {
    pub fn new(src: Trc, src_primaries: Primaries, dst: Target) -> Self {
        Converter { src, dst, m: primaries_matrix(src_primaries, dst.primaries), gain: 1.0 }
    }

    /// SDR の素材の白を `nits` にする（文字の明るさ）。HDR のタイムラインでだけ効く
    pub fn with_white_nits(mut self, nits: f64) -> Self {
        self.gain = (nits / SDR_WHITE_NITS).max(0.0);
        self
    }

    /// 何もしない変換か（SDR の素材を SDR の BT.709 のタイムラインに）
    pub fn is_identity(&self) -> bool {
        self.src == Trc::Sdr && self.dst.sdr_passthrough()
    }

    /// 素材の信号の値（ストレートの RGB）→ タイムラインの信号の値
    pub fn convert(&self, c: [f64; 3]) -> [f64; 3] {
        if self.is_identity() {
            return c;
        }
        // 素材 → 直線（1.0 = SDR の白）
        let lin = match self.src {
            Trc::Sdr => c.map(|v| srgb_to_linear(v) * self.gain),
            Trc::Linear => c.map(|v| v.max(0.0) * self.gain),
            Trc::Pq => c.map(|v| pq_decode(v) / SDR_WHITE_NITS),
            Trc::Hlg => hlg_decode(c).map(|v| v / SDR_WHITE_NITS),
        };
        // HLG の素材の色は BT.2020 として復号したので、原色の変換はそのあと
        let lin = apply(&self.m, lin).map(|v| v.max(0.0));
        match self.dst.trc {
            Trc::Pq => lin.map(|v| pq_encode(v * SDR_WHITE_NITS)),
            Trc::Hlg => hlg_encode(lin.map(|v| v * SDR_WHITE_NITS)),
            // SDR のタイムライン: 明るすぎる所を抑えて sRGB の曲線に
            Trc::Sdr | Trc::Linear => lin.map(|v| linear_to_srgb(if self.src == Trc::Sdr { v.min(1.0) } else { soft_clip(v) })),
        }
    }

    /// 8 ビットの色（sRGB）を変える
    pub fn convert_u8(&self, c: [u8; 4]) -> [u8; 4] {
        if self.is_identity() {
            return c;
        }
        let o = self.convert([c[0], c[1], c[2]].map(|v| v as f64 / 255.0));
        let q = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [q(o[0]), q(o[1]), q(o[2]), c[3]]
    }
}

/// 読んだ静止画をタイムラインの色の 16 ビットの RGBA（リトルエンディアン、ストレートアルファ）にする
pub fn still_to_rgba16(s: &Still, dst: Target) -> Vec<u8> {
    use rayon::prelude::*;
    crate::init_threads();
    let conv = Converter::new(s.trc, s.primaries, dst);
    let mut out = vec![0u8; s.data.len() * 2];
    out.par_chunks_mut(8).zip(s.data.par_chunks(4)).for_each(|(o, p)| {
        let c = conv.convert([p[0] as f64, p[1] as f64, p[2] as f64]);
        let v = [c[0], c[1], c[2], p[3] as f64];
        for k in 0..4 {
            let q = (v[k].clamp(0.0, 1.0) * 65535.0).round() as u16;
            o[k * 2..k * 2 + 2].copy_from_slice(&q.to_le_bytes());
        }
    });
    out
}

/// 8 ビットの sRGB の画像（ストレートアルファの RGBA。SVG・SDR の画像）をタイムラインの色の 16 ビットの RGBA にする
pub fn srgb8_to_rgba16(data: &[u8], dst: Target) -> Vec<u8> {
    use rayon::prelude::*;
    crate::init_threads();
    let conv = Converter::new(Trc::Sdr, Primaries::Bt709, dst);
    let mut out = vec![0u8; data.len() * 2];
    out.par_chunks_mut(8).zip(data.par_chunks(4)).for_each(|(o, p)| {
        let c = conv.convert([p[0], p[1], p[2]].map(|v| v as f64 / 255.0));
        let v = [c[0], c[1], c[2], p[3] as f64 / 255.0];
        for k in 0..4 {
            let q = (v[k].clamp(0.0, 1.0) * 65535.0).round() as u16;
            o[k * 2..k * 2 + 2].copy_from_slice(&q.to_le_bytes());
        }
    });
    out
}

/// 文字の書式の色を、タイムラインの色の 8 ビットの値にする（塗り・要素の色は `brightness` の nits、縁取り・シャドウは SDR の白の基準）
pub fn text_style(st: &lemonteavideo_core::TextStyle, dst: Target) -> lemonteavideo_core::TextStyle {
    let base = Converter::new(Trc::Sdr, Primaries::Bt709, dst);
    let fill = match st.brightness {
        Some(n) if dst.is_hdr() => base.clone().with_white_nits(n),
        _ => base.clone(),
    };
    let hex = |c: [u8; 4]| format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3]);
    let conv = |s: &str, c: &Converter, default: [u8; 4]| hex(c.convert_u8(crate::text::parse_color(s).unwrap_or(default)));
    let mut o = st.clone();
    o.color = conv(&st.color, &fill, [255, 255, 255, 255]);
    // 読めない色は、直さずに残す（文字の色のまま描く）
    for p in &mut o.parts {
        for c in std::iter::once(&mut p.color).chain(p.gradient.as_mut().map(|g| &mut g.color)) {
            if let Some(v) = crate::text::parse_color(c) {
                *c = hex(fill.convert_u8(v));
            }
        }
    }
    if !st.outline_color.is_empty() {
        o.outline_color = conv(&st.outline_color, &base, [0, 0, 0, 255]);
    }
    if let Some(sh) = &mut o.shadow {
        sh.color = conv(&sh.color, &base, [0, 0, 0, 255]);
    }
    o
}

/// 文字の色の変え方（色送り・グラデーション・2 重の縁取り）の色をタイムラインの色に（塗りの色は `text_style` の塗りと同じ明るさ、ほかは SDR の白の基準）
pub fn text_paint(p: &crate::text::TextPaint, brightness: Option<f64>, dst: Target) -> crate::text::TextPaint {
    let base = Converter::new(Trc::Sdr, Primaries::Bt709, dst);
    let fill = match brightness {
        Some(n) if dst.is_hdr() => base.clone().with_white_nits(n),
        _ => base.clone(),
    };
    let mut o = p.clone();
    o.wipe_fill = p.wipe_fill.map(|c| fill.convert_u8(c));
    o.wipe_edge = p.wipe_edge.map(|c| base.convert_u8(c));
    o.grad_fill = p.grad_fill.map(|(a, b)| (fill.convert_u8(a), fill.convert_u8(b)));
    o.grad_edge = p.grad_edge.map(|(a, b)| (base.convert_u8(a), base.convert_u8(b)));
    o.border_color = base.convert_u8(p.border_color);
    o.tint = p.tint.map(|(c, k)| (fill.convert_u8(c), k));
    // HDR の値 (PQ・HLG) は 8 ビットでは SDR の明るさの範囲の段が少ない (100〜203 nits で PQ は 20 段ほど) ので、
    // 色を混ぜる所 (グラデーション・色送りのぼかし・動きの頭の色) が段にならないよう 16 ビットで描く
    o.deep = dst.is_hdr();
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    #[test]
    fn curves() {
        // PQ: 10000 nits = 1、100 nits ≈ 0.508、203 nits ≈ 0.58
        assert!(close(pq_encode(10000.0), 1.0, 1e-9));
        assert!(close(pq_encode(100.0), 0.5081, 1e-3));
        assert!(close(pq_encode(203.0), 0.5807, 1e-3));
        for n in [0.1, 1.0, 50.0, 203.0, 1000.0, 4000.0] {
            assert!(close(pq_decode(pq_encode(n)), n, n * 1e-6 + 1e-9), "{n}");
        }
        // HLG: 203 nits の白は 0.75（BT.2408）、1000 nits の白は 1
        let w = hlg_encode([203.0; 3]);
        assert!(close(w[0], 0.75, 2e-3), "{w:?}");
        assert!(close(hlg_encode([1000.0; 3])[1], 1.0, 1e-6));
        let back = hlg_decode(hlg_encode([150.0, 80.0, 30.0]));
        assert!(close(back[0], 150.0, 0.01) && close(back[1], 80.0, 0.01) && close(back[2], 30.0, 0.01), "{back:?}");
        for v in [0.0, 0.003, 0.2, 0.5, 0.9, 1.0] {
            assert!(close(linear_to_srgb(srgb_to_linear(v)), v, 1e-9));
        }
    }

    #[test]
    fn primaries() {
        // 白は変わらない。BT.709 の赤は BT.2020 では内側（0.6274, 0.0691, 0.0164。BT.2087）
        let m = primaries_matrix(Primaries::Bt709, Primaries::Bt2020);
        let w = apply(&m, [1.0; 3]);
        assert!(w.iter().all(|v| close(*v, 1.0, 1e-6)), "{w:?}");
        let r = apply(&m, [1.0, 0.0, 0.0]);
        assert!(close(r[0], 0.6274, 1e-3) && close(r[1], 0.0691, 1e-3) && close(r[2], 0.0164, 1e-3), "{r:?}");
        let back = apply(&primaries_matrix(Primaries::Bt2020, Primaries::Bt709), r);
        assert!(close(back[0], 1.0, 1e-6) && close(back[1], 0.0, 1e-6));
    }

    #[test]
    fn sdr_into_hdr() {
        let pq = Target::of(ColorSpace::Bt2020Pq);
        let hlg = Target::of(ColorSpace::Bt2020Hlg);
        // SDR の白 → 203 nits
        let c = Converter::new(Trc::Sdr, Primaries::Bt709, pq);
        assert!(close(c.convert([1.0; 3])[0], 0.5807, 1e-3));
        assert!(close(Converter::new(Trc::Sdr, Primaries::Bt709, hlg).convert([1.0; 3])[1], 0.75, 2e-3));
        // 文字の明るさ: 白を 1000 nits に
        let c = Converter::new(Trc::Sdr, Primaries::Bt709, pq).with_white_nits(1000.0);
        assert!(close(pq_decode(c.convert([1.0; 3])[0]), 1000.0, 0.5));
        // SDR の BT.709 のタイムラインの SDR の素材は何もしない
        let c = Converter::new(Trc::Sdr, Primaries::Bt709, Target::of(ColorSpace::Bt709));
        assert!(c.is_identity());
        assert_eq!(c.convert_u8([12, 200, 255, 128]), [12, 200, 255, 128]);
        // 黒は黒
        assert_eq!(Converter::new(Trc::Sdr, Primaries::Bt709, pq).convert_u8([0, 0, 0, 255]), [0, 0, 0, 255]);
    }

    #[test]
    fn text_colors() {
        let pq = Target::of(ColorSpace::Bt2020Pq);
        let st = lemonteavideo_core::TextStyle { color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let o = text_style(&st, pq);
        // 203 nits の白（PQ 0.58 → 148）。縁取りの黒は黒
        assert_eq!(o.color, "#949494FF");
        assert_eq!(o.outline_color, "#000000FF");
        // 明るさ 1000 nits（PQ 0.75 → 192）
        let o = text_style(&lemonteavideo_core::TextStyle { brightness: Some(1000.0), ..st.clone() }, pq);
        assert_eq!(o.color, "#C0C0C0FF");
        // 要素の色も塗りと同じ明るさ。読めない色はそのまま
        let part = |c: &str| lemonteavideo_core::TextPart { color: c.into(), ..Default::default() };
        let o = text_style(&lemonteavideo_core::TextStyle { brightness: Some(1000.0), parts: vec![part("#FFFFFF"), part("nope")], ..st.clone() }, pq);
        assert_eq!((o.parts[0].color.as_str(), o.parts[1].color.as_str()), ("#C0C0C0FF", "nope"));
        let grad = lemonteavideo_core::TextPart { gradient: Some(lemonteavideo_core::TextPartGradient { color: "#FFFFFF".into(), angle: 0.0 }), ..part("#000000") };
        let o = text_style(&lemonteavideo_core::TextStyle { brightness: Some(1000.0), parts: vec![grad], ..st.clone() }, pq);
        assert_eq!((o.parts[0].color.as_str(), o.parts[0].gradient.as_ref().unwrap().color.as_str()), ("#000000FF", "#C0C0C0FF"));
        // HLG: 203 nits = 0.75
        assert_eq!(text_style(&st, Target::of(ColorSpace::Bt2020Hlg)).color, "#BFBFBFFF");
        // SDR のタイムラインでは明るさを使わない（白のまま）
        let o = text_style(&lemonteavideo_core::TextStyle { brightness: Some(1000.0), ..st }, Target::of(ColorSpace::Bt709));
        assert_eq!(o.color, "#FFFFFFFF");
    }

    #[test]
    fn hdr_into_timelines() {
        let pq = Target::of(ColorSpace::Bt2020Pq);
        // PQ の素材は PQ のタイムラインにそのまま（明るさを保つ）
        let c = Converter::new(Trc::Pq, Primaries::Bt2020, pq);
        for v in [0.1, 0.5, 0.58, 0.75, 0.9] {
            assert!(close(c.convert([v; 3])[0], v, 1e-6));
        }
        // HLG の素材の 0.75 は PQ の 203 nits
        let c = Converter::new(Trc::Hlg, Primaries::Bt2020, pq);
        assert!(close(pq_decode(c.convert([0.75; 3])[0]), 203.0, 1.5));
        // 直線の float: 1.0 = SDR の白 = 203 nits、4.0 = 812 nits
        let c = Converter::new(Trc::Linear, Primaries::Bt709, pq);
        assert!(close(pq_decode(c.convert([4.0; 3])[0]), 812.0, 1.0));
        // SDR のタイムライン: SDR の白より明るい所は 1 に抑え、白以下はほぼそのまま
        let c = Converter::new(Trc::Pq, Primaries::Bt2020, Target::of(ColorSpace::Bt709));
        let bright = c.convert([pq_encode(1000.0); 3]);
        assert!(bright[0] <= 1.0 && bright[0] > 0.98, "{bright:?}");
        let mid = c.convert([pq_encode(SDR_WHITE_NITS * 0.2); 3]);
        assert!(close(mid[0], linear_to_srgb(0.2), 1e-3), "{mid:?}");
    }
}

/// 合成（CPU と GPU）: HDR のタイムラインに SDR / HDR の静止画・単色・文字を載せる
#[cfg(test)]
mod compose_tests {
    use super::*;
    use crate::compose::Compositor;
    use crate::gpu::{Gpu, GpuCompositor};
    use crate::timeline::{Layer, LayerContent, TrackFrame};
    use std::path::PathBuf;

    fn make(name: &str, filter: &str, extra: &[&str]) -> Option<PathBuf> {
        let dir = std::env::temp_dir().join("lemonteavideo_hdr_test");
        std::fs::create_dir_all(&dir).ok()?;
        let out = dir.join(name);
        let mut args = vec!["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", filter, "-frames:v", "1"];
        args.extend_from_slice(extra);
        let o = out.to_string_lossy().to_string();
        args.push(&o);
        std::process::Command::new("ffmpeg").args(&args).status().ok()?.success().then_some(out)
    }

    fn layer(content: LayerContent) -> Layer {
        Layer { content, transform: None, weight: 1.0, clip_id: String::new(), region: None, push: 0.0, shatter: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: Default::default(), local: 0.0 }
    }

    fn track(l: Layer) -> TrackFrame {
        TrackFrame { track_id: "t".into(), layers: vec![l], matte: None }
    }

    fn still(id: &str) -> Layer {
        layer(LayerContent::Media { media_id: id.into(), time: 0.0, still: true, native: 1.0 })
    }

    /// 横 64 画素の黒 → 白（16 ビット）
    const RAMP: &str = "color=c=black:s=64x16,format=rgb48le,geq=r=X*1040:g=X*1040:b=X*1040";

    #[test]
    fn hdr_timeline_compose() {
        let pq = format!("{RAMP},setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc");
        let (Some(pq_png), Some(sdr_png), Some(white)) = (make("pq.png", &pq, &[]), make("sdr.png", &format!("{RAMP},format=rgb24"), &[]), make("white.png", "color=c=white:s=64x16,format=rgb24", &[])) else {
            eprintln!("ffmpeg がないので飛ばす");
            return;
        };
        let files = [("pq", pq_png), ("sdr", sdr_png), ("white", white)];
        let resolve = move |id: &str| files.iter().find(|f| f.0 == id).map(|f| f.1.clone());
        let (w, h) = (64, 16);
        let render = |cs: ColorSpace, frames: &[TrackFrame]| {
            let r = resolve.clone();
            let mut c = Compositor::new(w, h, w, false, Box::new(move |id: &str| r(id))).with_color(cs);
            let mut out = Vec::new();
            c.render_rgba(frames, &mut out).unwrap();
            out
        };
        let px = |o: &[u8], x: usize| o[(8 * w as usize + x) * 4];
        // PQ の画像を PQ のタイムラインに: 値はそのまま（左の黒 → 右の白）
        let a = render(ColorSpace::Bt2020Pq, &[track(still("pq"))]);
        for x in [0usize, 16, 32, 63] {
            let src = ((x * 1040) as f64 / 65535.0 * 255.0).round() as i32;
            assert!((px(&a, x) as i32 - src).abs() <= 1, "x {x}: {} / {src}", px(&a, x));
        }
        // SDR の白い画像・単色の白は 203 nits（PQ 0.58 → 148）。HLG は 0.75（191）
        let a = render(ColorSpace::Bt2020Pq, &[track(still("white"))]);
        assert!((px(&a, 10) as i32 - 148).abs() <= 1, "{}", px(&a, 10));
        let a = render(ColorSpace::Bt2020Pq, &[track(layer(LayerContent::Solid([255, 255, 255, 255])))]);
        assert!((px(&a, 10) as i32 - 148).abs() <= 1, "{}", px(&a, 10));
        let a = render(ColorSpace::Bt2020Hlg, &[track(still("white"))]);
        assert!((px(&a, 10) as i32 - 191).abs() <= 1, "{}", px(&a, 10));
        // SDR の BT.709 のタイムラインの SDR の画像は今までどおり（値はそのまま）
        let a = render(ColorSpace::Bt709, &[track(still("sdr"))]);
        assert!((px(&a, 63) as i32 - 255).abs() <= 1 && px(&a, 0) <= 1);
        // PQ の画像を SDR のタイムラインに: 1000 nits を超える右の端も 255 まで、SDR の白より暗い所は 255 未満
        let a = render(ColorSpace::Bt709, &[track(still("pq"))]);
        let at = |nits: f64| ((pq_encode(nits) * 65535.0 / 1040.0).round() as usize).min(63);
        assert!(px(&a, 63) >= 250, "{}", px(&a, 63));
        assert!(px(&a, at(100.0)) < 220, "100 nits {}", px(&a, at(100.0)));
        // GPU も同じ
        let Ok(g) = Gpu::headless() else {
            eprintln!("GPU がないので飛ばす");
            return;
        };
        let frames = vec![track(still("pq")), {
            let mut l = still("white");
            l.transform = Some(lemonteavideo_core::Transform { x: 10.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 });
            track(l)
        }];
        for cs in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg, ColorSpace::Bt709] {
            let cpu = render(cs, &frames);
            let r = resolve.clone();
            let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(move |id: &str| r(id))).unwrap().with_color(cs);
            let mut b = Vec::new();
            gc.render_rgba(&frames, &mut b).unwrap();
            let max = cpu.iter().zip(b.iter()).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap();
            assert!(max <= 2, "{cs:?}: CPU と GPU の差 {max}");
        }
    }

    /// 映像のエフェクトの色と、1.0 を白と見る式は、HDR・BT.2020 のタイムラインでも SDR の白（203 nits）を白とする（A32）:
    /// 塗りつぶしの白・反転した黒は、単色の白と同じ値になる。CPU と GPU も同じ
    #[test]
    fn effects_follow_timeline_color() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let (w, h) = (32u32, 8u32);
        let fx_layer = |c: [u8; 4], fx: Vec<VideoEffect>| {
            let mut l = layer(LayerContent::Solid(c));
            l.fx = fx;
            l
        };
        let fill = |rgb: [u8; 3]| {
            let mut e = VideoEffect::new(EffectKind::Fill, 1);
            e.set("amount", 100.0);
            e.set("color", lemonteavideo_core::keyframe::pack_rgba([rgb[0], rgb[1], rgb[2], 255]));
            e
        };
        let invert = {
            let mut e = VideoEffect::new(EffectKind::Invert, 2);
            e.set("amount", 100.0);
            e
        };
        let render = |cs: ColorSpace, frames: &[TrackFrame]| {
            let mut c = Compositor::new(w, h, w, false, Box::new(|_: &str| None)).with_color(cs);
            let mut out = Vec::new();
            c.render_rgba(frames, &mut out).unwrap();
            out
        };
        let px = |o: &[u8]| [o[(4 * w as usize + 5) * 4], o[(4 * w as usize + 5) * 4 + 1], o[(4 * w as usize + 5) * 4 + 2]];
        for cs in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg, ColorSpace::Bt2020, ColorSpace::Bt709] {
            let white = px(&render(cs, &[track(layer(LayerContent::Solid([255, 255, 255, 255])))]));
            let red = px(&render(cs, &[track(layer(LayerContent::Solid([255, 0, 0, 255])))]));
            let filled = px(&render(cs, &[track(fx_layer([30, 60, 90, 255], vec![fill([255, 255, 255])]))]));
            let inverted = px(&render(cs, &[track(fx_layer([0, 0, 0, 255], vec![invert.clone()]))]));
            let filled_red = px(&render(cs, &[track(fx_layer([30, 60, 90, 255], vec![fill([255, 0, 0])]))]));
            for k in 0..3 {
                assert!((filled[k] as i32 - white[k] as i32).abs() <= 1, "{cs:?}: 塗りつぶしの白 {filled:?} / 単色の白 {white:?}");
                assert!((inverted[k] as i32 - white[k] as i32).abs() <= 1, "{cs:?}: 反転した黒 {inverted:?} / 単色の白 {white:?}");
                assert!((filled_red[k] as i32 - red[k] as i32).abs() <= 1, "{cs:?}: 塗りつぶしの赤 {filled_red:?} / 単色の赤 {red:?}");
            }
        }
        // GPU も同じ（グロー・しきい値・グラデーションマップも混ぜて）
        let Ok(g) = Gpu::headless() else {
            eprintln!("GPU がないので飛ばす");
            return;
        };
        let mut glow = VideoEffect::new(EffectKind::Glow, 3);
        glow.set("amount", 80.0);
        let thr = VideoEffect::new(EffectKind::Threshold, 4);
        let gm = VideoEffect::new(EffectKind::GradientMap, 5);
        let frames = vec![
            track(fx_layer([200, 120, 40, 255], vec![glow, fill([10, 200, 30])])),
            track({
                let mut l = fx_layer([90, 90, 200, 255], vec![thr, gm]);
                l.transform = Some(lemonteavideo_core::Transform { x: 4.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 0.7, aspect_x: 1.0, aspect_y: 1.0 });
                l
            }),
        ];
        for cs in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg, ColorSpace::Bt2020] {
            let cpu = render(cs, &frames);
            let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(|_: &str| None)).unwrap().with_color(cs);
            let mut b = Vec::new();
            gc.render_rgba(&frames, &mut b).unwrap();
            let max = cpu.iter().zip(b.iter()).map(|(x, y)| (*x as i32 - *y as i32).abs()).max().unwrap();
            assert!(max <= 3, "{cs:?}: CPU と GPU の差 {max}");
        }
    }
}

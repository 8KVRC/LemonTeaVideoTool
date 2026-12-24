//! OpenFX の色の管理（OpenFX 1.5）で受け渡す色空間と、タイムラインの信号の値との変換。
//!
//! 色空間の名前は OpenFX の決まった一覧（`ofx-native-v1.5_aces-v1.3_ocio-v2.3`）のうち、ここで変換できるものだけを扱う
//! （BT.709・BT.2020・Display P3 の原色と、sRGB・ガンマ・直線・PQ・HLG の曲線）。
//! 直線は 1.0 = SDR の白（BT.2408 の 203 nits）。HLG は合成と同じく 1000 nits のディスプレイ（システムガンマ 1.2）として扱う。
//! タイムラインの SDR の信号は、合成と同じく sRGB の曲線として扱う。

use crate::ColorInfo;
use crate::ltv_abi::{LTV_PRIMARIES_BT2020, LTV_TRANSFER_HLG, LTV_TRANSFER_PQ};
use lemonteavideo_core::grade::{HLG_PEAK_NITS, SDR_WHITE_NITS};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prim {
    Bt709,
    Bt2020,
    P3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Srgb,
    Gamma(f64),
    Linear,
    Pq,
    Hlg,
}

/// 色空間（原色と曲線）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    prim: Prim,
    curve: Curve,
}

/// 色の管理の方式（ホストが対応するのは Core まで）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Basic,
    Core,
}

impl Style {
    pub fn label(self) -> &'static str {
        match self {
            Style::Basic => "Basic",
            Style::Core => "Core",
        }
    }
}

fn is_hdr(tl: &ColorInfo) -> bool {
    tl.transfer == LTV_TRANSFER_PQ || tl.transfer == LTV_TRANSFER_HLG
}

/// タイムラインの信号の色空間
pub fn native(tl: &ColorInfo) -> Space {
    let prim = if tl.primaries == LTV_PRIMARIES_BT2020 { Prim::Bt2020 } else { Prim::Bt709 };
    let curve = match tl.transfer {
        LTV_TRANSFER_PQ => Curve::Pq,
        LTV_TRANSFER_HLG => Curve::Hlg,
        _ => Curve::Srgb,
    };
    Space { prim, curve }
}

/// プラグインが色空間を頼まなかったときに渡す色空間の名前（タイムラインの色に近いもの）
pub fn native_name(tl: &ColorInfo, style: Style) -> &'static str {
    match style {
        Style::Basic if is_hdr(tl) => "ofx_display_hdr",
        Style::Basic => "ofx_display_sdr",
        Style::Core => match (tl.transfer, tl.primaries == LTV_PRIMARIES_BT2020) {
            (LTV_TRANSFER_PQ, _) => "rec2100_pq_display",
            (LTV_TRANSFER_HLG, _) => "rec2100_hlg_display",
            (_, true) => "rec1886_rec2020_display",
            _ => "srgb_tx",
        },
    }
}

/// 色空間の名前 → 色空間（変換できないものは None）。総称の名前（Basic）・役割の名前・素のデータは、タイムラインの色に合わせて決める
pub fn space_of(name: &str, tl: &ColorInfo) -> Option<Space> {
    let s = |prim, curve| Some(Space { prim, curve });
    use Curve::*;
    use Prim::*;
    match name {
        // 変換しない（そのままの値）
        "Raw" | "ofx_raw" | "data" => Some(native(tl)),
        "ofx_display_sdr" | "color_picking" => {
            if is_hdr(tl) {
                s(Bt709, Srgb)
            } else {
                Some(native(tl))
            }
        }
        "ofx_display_hdr" => {
            if is_hdr(tl) {
                Some(native(tl))
            } else {
                s(Bt2020, Pq)
            }
        }
        "ofx_scene_linear" | "scene_linear" => Some(Space { prim: native(tl).prim, curve: Linear }),
        "srgb_tx" | "srgb_display" | "texture_paint" | "matte_paint" => s(Bt709, Srgb),
        "g18_rec709_tx" => s(Bt709, Gamma(1.8)),
        "g22_rec709_tx" => s(Bt709, Gamma(2.2)),
        "g24_rec709_tx" | "rec1886_rec709_display" => s(Bt709, Gamma(2.4)),
        "rec1886_rec2020_display" => s(Bt2020, Gamma(2.4)),
        "displayp3_display" | "srgb_encoded_p3d65_tx" => s(P3, Srgb),
        "p3d65_display" => s(P3, Gamma(2.6)),
        "lin_rec709_srgb" => s(Bt709, Linear),
        "lin_rec2020" => s(Bt2020, Linear),
        "lin_p3d65" => s(P3, Linear),
        "rec2100_pq_display" => s(Bt2020, Pq),
        "st2084_p3d65_display" => s(P3, Pq),
        "rec2100_hlg_display" => s(Bt2020, Hlg),
        _ => None,
    }
}

/// 頼まれた色空間の一覧から、変換できる最初のもの（なければタイムラインに近いもの）を選ぶ
pub fn choose(preferred: &[String], tl: &ColorInfo, style: Style) -> (String, Space) {
    for p in preferred {
        if let Some(sp) = space_of(p, tl) {
            return (p.clone(), sp);
        }
    }
    let n = native_name(tl, style);
    (n.to_string(), space_of(n, tl).unwrap_or(native(tl)))
}

/// ある色空間 → 別の色空間の変換（RGBA の f32 の並び。アルファはそのまま）
#[derive(Clone, Debug)]
pub struct Xform {
    from: Space,
    to: Space,
    m: M3,
}

impl Xform {
    pub fn new(from: Space, to: Space) -> Self {
        Xform { from, to, m: primaries_matrix(from.prim, to.prim) }
    }

    pub fn is_identity(&self) -> bool {
        self.from == self.to
    }

    pub fn pixel(&self, c: [f64; 3]) -> [f64; 3] {
        if self.is_identity() {
            return c;
        }
        let lin = to_linear(self.from, c);
        let lin = if self.from.prim == self.to.prim { lin } else { apply(&self.m, lin) };
        from_linear(self.to, lin)
    }

    pub fn apply(&self, px: &mut [f32]) {
        if self.is_identity() {
            return;
        }
        for p in px.chunks_exact_mut(4) {
            let o = self.pixel([p[0] as f64, p[1] as f64, p[2] as f64]);
            p[0] = o[0] as f32;
            p[1] = o[1] as f32;
            p[2] = o[2] as f32;
        }
    }
}

fn to_linear(s: Space, c: [f64; 3]) -> [f64; 3] {
    match s.curve {
        Curve::Srgb => c.map(srgb_to_linear),
        Curve::Gamma(g) => c.map(|v| v.abs().powf(g).copysign(v)),
        Curve::Linear => c,
        Curve::Pq => c.map(|v| pq_decode(v) / SDR_WHITE_NITS),
        Curve::Hlg => hlg_decode(c).map(|v| v / SDR_WHITE_NITS),
    }
}

/// 直線 → 曲線。SDR の曲線は 0〜1 に切る（SDR の白より明るい所は切れる）
fn from_linear(s: Space, l: [f64; 3]) -> [f64; 3] {
    match s.curve {
        Curve::Srgb => l.map(|v| linear_to_srgb(v.clamp(0.0, 1.0))),
        Curve::Gamma(g) => l.map(|v| v.clamp(0.0, 1.0).powf(1.0 / g)),
        Curve::Linear => l,
        Curve::Pq => l.map(|v| pq_encode(v.max(0.0) * SDR_WHITE_NITS)),
        Curve::Hlg => hlg_encode(l.map(|v| v.max(0.0) * SDR_WHITE_NITS)),
    }
}

fn srgb_to_linear(v: f64) -> f64 {
    let a = v.abs();
    let l = if a <= 0.04045 { a / 12.92 } else { ((a + 0.055) / 1.055).powf(2.4) };
    l.copysign(v)
}

fn linear_to_srgb(l: f64) -> f64 {
    let a = l.abs();
    let v = if a <= 0.0031308 { a * 12.92 } else { 1.055 * a.powf(1.0 / 2.4) - 0.055 };
    v.copysign(l)
}

const M1: f64 = 2610.0 / 16384.0;
const M2: f64 = 2523.0 / 4096.0 * 128.0;
const C1: f64 = 3424.0 / 4096.0;
const C2: f64 = 2413.0 / 4096.0 * 32.0;
const C3: f64 = 2392.0 / 4096.0 * 32.0;

fn pq_encode(nits: f64) -> f64 {
    let y = (nits / 10000.0).clamp(0.0, 1.0);
    let p = y.powf(M1);
    ((C1 + C2 * p) / (1.0 + C3 * p)).powf(M2)
}

fn pq_decode(v: f64) -> f64 {
    let p = v.clamp(0.0, 1.0).powf(1.0 / M2);
    let y = ((p - C1).max(0.0) / (C2 - C3 * p)).powf(1.0 / M1);
    y * 10000.0
}

const HA: f64 = 0.17883277;
const HB: f64 = 0.28466892;
const HC: f64 = 0.55991073;
const Y2020: [f64; 3] = [0.2627, 0.6780, 0.0593];

fn hlg_oetf(e: f64) -> f64 {
    let e = e.max(0.0);
    if e <= 1.0 / 12.0 { (3.0 * e).sqrt() } else { HA * (12.0 * e - HB).ln() + HC }
}

fn hlg_inv_oetf(v: f64) -> f64 {
    let v = v.max(0.0);
    if v <= 0.5 { v * v / 3.0 } else { (((v - HC) / HA).exp() + HB) / 12.0 }
}

fn hlg_encode(rgb: [f64; 3]) -> [f64; 3] {
    let gamma = 1.2;
    let f = rgb.map(|v| (v / HLG_PEAK_NITS).max(0.0));
    let yd = Y2020[0] * f[0] + Y2020[1] * f[1] + Y2020[2] * f[2];
    if yd <= 0.0 {
        return [0.0; 3];
    }
    let k = yd.powf((1.0 - gamma) / gamma);
    f.map(|v| hlg_oetf((v * k).min(1.0)))
}

fn hlg_decode(v: [f64; 3]) -> [f64; 3] {
    let gamma = 1.2;
    let e = v.map(hlg_inv_oetf);
    let ys = Y2020[0] * e[0] + Y2020[1] * e[1] + Y2020[2] * e[2];
    let k = HLG_PEAK_NITS * ys.max(0.0).powf(gamma - 1.0);
    e.map(|c| c * k)
}

type M3 = [[f64; 3]; 3];

fn xy(p: Prim) -> [[f64; 2]; 3] {
    match p {
        Prim::Bt709 => [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06]],
        Prim::Bt2020 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046]],
        Prim::P3 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]],
    }
}

fn mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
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

/// RGB → XYZ（白は D65）
fn to_xyz(p: Prim) -> M3 {
    let q = xy(p);
    let col = |i: usize| [q[i][0] / q[i][1], 1.0, (1.0 - q[i][0] - q[i][1]) / q[i][1]];
    let (r, g, b) = (col(0), col(1), col(2));
    let m = [[r[0], g[0], b[0]], [r[1], g[1], b[1]], [r[2], g[2], b[2]]];
    let w = [0.3127 / 0.3290, 1.0, (1.0 - 0.3127 - 0.3290) / 0.3290];
    let mi = inv(&m);
    let s = [0, 1, 2].map(|i| mi[i][0] * w[0] + mi[i][1] * w[1] + mi[i][2] * w[2]);
    [0, 1, 2].map(|i| [m[i][0] * s[0], m[i][1] * s[1], m[i][2] * s[2]])
}

fn primaries_matrix(from: Prim, to: Prim) -> M3 {
    mul(&inv(&to_xyz(to)), &to_xyz(from))
}

fn apply(m: &M3, c: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pq() -> ColorInfo {
        ColorInfo { primaries: LTV_PRIMARIES_BT2020, transfer: LTV_TRANSFER_PQ, sdr_white: 0.58, peak_nits: 1000.0 }
    }

    #[test]
    fn names_and_round_trips() {
        let tl = pq();
        // PQ のタイムライン → BT.2020 の直線 → 戻す: 1000 nits の白は 1000 / 203 になって戻る
        let x = Xform::new(native(&tl), space_of("lin_rec2020", &tl).unwrap());
        let v = pq_encode(1000.0);
        let l = x.pixel([v, v, v]);
        assert!((l[0] - 1000.0 / 203.0).abs() < 1e-3, "{l:?}");
        let back = Xform::new(space_of("lin_rec2020", &tl).unwrap(), native(&tl)).pixel(l);
        assert!((back[1] - v).abs() < 1e-6);
        // 素のデータ・総称の HDR はそのまま
        assert!(Xform::new(native(&tl), space_of("ofx_raw", &tl).unwrap()).is_identity());
        assert!(Xform::new(native(&tl), space_of("ofx_display_hdr", &tl).unwrap()).is_identity());
        // SDR の総称は BT.709 の sRGB で、SDR の白で切れる
        let s = Xform::new(native(&tl), space_of("ofx_display_sdr", &tl).unwrap()).pixel([v, v, v]);
        assert!((s[0] - 1.0).abs() < 1e-9);
        // 知らない名前は飛ばして次を選ぶ
        let (n, _) = choose(&["ACEScct".into(), "rec2100_hlg_display".into()], &tl, Style::Core);
        assert_eq!(n, "rec2100_hlg_display");
        assert_eq!(choose(&[], &tl, Style::Core).0, "rec2100_pq_display");
        assert_eq!(choose(&[], &ColorInfo::default(), Style::Basic).0, "ofx_display_sdr");
        // SDR の BT.709 のタイムラインの sRGB はそのまま
        assert!(Xform::new(native(&ColorInfo::default()), space_of("srgb_tx", &ColorInfo::default()).unwrap()).is_identity());
        // 原色: BT.709 の赤は BT.2020 の中にあり、戻すと元の値
        let m = Xform::new(Space { prim: Prim::Bt709, curve: Curve::Linear }, Space { prim: Prim::Bt2020, curve: Curve::Linear });
        let r = m.pixel([1.0, 0.0, 0.0]);
        assert!((r[0] - 0.6274).abs() < 1e-3 && r[1] > 0.0 && r[2] > 0.0, "{r:?}");
        let r2 = Xform::new(Space { prim: Prim::Bt2020, curve: Curve::Linear }, Space { prim: Prim::Bt709, curve: Curve::Linear }).pixel(r);
        assert!((r2[0] - 1.0).abs() < 1e-9 && r2[1].abs() < 1e-9);
    }
}

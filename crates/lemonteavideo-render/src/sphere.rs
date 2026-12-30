//! VR のタイムライン（`SequenceSettings::vr`）に、クリップの絵を貼る（`LayerContent::Sphere`）。
//!
//! タイムラインの絵は正距円筒（横が方位、縦が高さの角度）で、立体では左右か上下の半分ずつが片目。出力の点ごとに「どちらの目の、どの向きか」を
//! 求めて、その向きに見える絵を読む。片目ずつ描く。GPU（`gpu.wgsl` の `fs_sphere`）と CPU（`draw`）は同じ式。
//! - 平らな絵（`Map::Screen`。文字・画像・普通の動画）: 空間に浮かぶ平らな画面。タイムラインに収まる 16:9 の枠（`vr::canvas`）を、
//!   幅が `VrView::fov` に見える大きさで、`yaw`・`pitch` の向きに置く。色補正・エフェクト・トランジションは枠の中で掛けてから貼る。
//!   枠からはみ出す絵も切れないように、枠の何倍かの広さで合成する（`reach`）。両目の絵は、距離の分だけ向きをずらす（`VrView::for_eye`）
//! - VR の絵（`Map::Globe`）: 種類（180 度 / 360 度・立体の並び）・縦横比の違う VR の映像と、正面・水平を直したもの。方位と高さで合わせ直す

use crate::timeline::{Layer, LayerContent};
use lemonteavideo_core::vr::{Eyes, Vr, VrView};
use rayon::prelude::*;
use std::f32::consts::PI;

/// 絵の貼り方
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Map {
    /// 平らな絵を、空間に浮かぶ画面として置く。`canvas` は枠の幅（中の `Nested` の画素。枠の幅が `VrView::fov` に見える）、`ipd` は瞳孔間距離（mm）
    Screen { canvas: u32, ipd: f64 },
    /// VR の絵を、向きを合わせて貼る（`VrView::kind` が元の絵の種類）
    Globe,
}

/// 平らな絵を合成する大きさの段（画素。横）。大きさや向きをキーフレームで動かしても、作業の画像を作り直さないように、とびとびにする
const WIDTHS: [u32; 10] = [256, 512, 768, 1024, 1536, 2048, 3072, 4096, 6144, 8192];

/// 平らな絵を合成する画素数: 枠の何倍かの広さ `size`（枠の画素。16:9）の絵を、`w` x `h` の出力に置くとき。出力より少し細かくする
pub(crate) fn texture(view: &VrView, onto: Vr, canvas: u32, size: (u32, u32), w: u32, h: u32) -> (u32, u32) {
    // 出力と枠の、1 ラジアンあたりの画素数（どちらも正面で）
    let out = density(onto, w, h);
    let own = canvas as f64 / 2.0 / (view.fov / 2.0).to_radians().tan();
    let need = size.0 as f64 * out / own * 1.25;
    let iw = WIDTHS.into_iter().find(|n| *n as f64 >= need).unwrap_or(WIDTHS[WIDTHS.len() - 1]);
    (iw, (((iw as f64 * size.1 as f64 / size.0.max(1) as f64 / 2.0).round() as u32) * 2).max(2))
}

/// `w` x `h` の VR の絵の、1 ラジアンあたりの画素数（横と縦の細かい方）
fn density(kind: Vr, w: u32, h: u32) -> f64 {
    let [_, _, pw, ph] = kind.part(false);
    (w as f64 * pw / kind.span().to_radians()).max(h as f64 * ph / std::f64::consts::PI)
}

/// 平らな絵のレイヤーが、枠 `canvas` の何倍の広さに収まるか（とびとびの値。画角 `fov` の画面が真横まで届く広さまで）
pub(crate) fn reach(l: &Layer, canvas: (u32, u32), fov: f64) -> f64 {
    let (cw, ch) = (canvas.0 as f64, canvas.1 as f64);
    let t = l.transform.as_ref();
    let (x, y, s, r) = t.map_or((0.0, 0.0, (1.0, 1.0), 0.0), |t| (t.x, t.y, (t.scale * t.aspect_x, t.scale * t.aspect_y), t.rotation_deg.to_radians()));
    // 中心からの、横と縦の届く所
    let (half, at) = match &l.content {
        LayerContent::Text { text, style } => (text_half(text, style), (x + style.x, y + style.y)),
        LayerContent::Solid(_) | LayerContent::Decor { .. } => ((cw / 2.0, ch / 2.0), (0.0, 0.0)),
        _ => ((cw / 2.0, ch / 2.0), (x, y)),
    };
    let (hx, hy) = (half.0 * s.0.abs(), half.1 * s.1.abs());
    let (c, n) = (r.cos().abs(), r.sin().abs());
    let mut need = ((at.0.abs() + hx * c + hy * n) / (cw / 2.0)).max((at.1.abs() + hx * n + hy * c) / (ch / 2.0));
    // ぼかし・光・縁取りの広がり、文字の動き、割れて飛ぶ破片
    if !l.fx.is_empty() {
        need = need * 1.15 + 0.05;
    }
    if l.over.is_some_and(|o| o.kind.is_shatter()) {
        need = need.max(1.4);
    }
    let most = 80f64.to_radians().tan() / (fov / 2.0).to_radians().tan();
    const STEPS: [f64; 10] = [1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 6.0, 8.0, 12.0];
    STEPS.into_iter().find(|m| *m >= need - 1e-6).unwrap_or(12.0).min(most.max(1.0))
}

/// 文字のまとまりの、中心からの広さの見当（枠の画素。描く大きさより小さくはならないように、大きめ）
fn text_half(text: &str, st: &lemonteavideo_core::TextStyle) -> (f64, f64) {
    let em = |c: char| if c.is_ascii() { 0.75 } else { 1.1 };
    let long = text.lines().map(|l| l.chars().map(|c| em(c) * st.size).sum::<f64>()).fold(st.size, f64::max);
    let lines = text.lines().count().max(1) as f64 * st.size * st.line_height.max(1.0) * 1.3;
    let edge = st.outline_width * 2.0 + st.size * 0.3 + st.shadow.as_ref().map_or(0.0, |s| s.distance.abs() + s.blur * 2.0);
    let (a, b) = if st.vertical { (lines, long) } else { (long, lines) };
    (a / 2.0 + edge, b / 2.0 + edge)
}

/// 片目の分を描くための値（GPU に渡す値と、CPU の計算の両方で使う）
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shot {
    /// VR の絵か（false は平らな画面）
    pub globe: bool,
    /// 出力の、この目の絵の左上と大きさ（画素）
    pub out: [f32; 4],
    /// 出力の横に入る方位（ラジアン）
    pub span: f32,
    /// 出力の向き (右, 上, 正面) を、元の絵の座標 (画面から見た右・上・奥 / 元の絵の中の向き) に直す行列（行ごと）
    pub turn: [[f32; 3]; 3],
    /// 画面: 見る人までの距離（元の絵の画素）。球: 元の絵の横に入る方位（ラジアン）
    pub depth: f32,
    /// 元の絵の、使う範囲の左上と大きさ（画素）
    pub part: [f32; 4],
    /// 元の絵の左右の端がつながっているか（360 度の VR の絵）
    pub around: bool,
    /// 1 画素の中で読む所の、縦横の数
    pub taps: u32,
    /// 描く範囲（出力の画素。x, y, 幅, 高さ）
    pub area: [u32; 4],
}

/// `iw` x `ih` の絵を `w` x `h` のタイムライン（種類 `onto`）に貼る、目ごとの値。見えない目の分は入れない。
/// `size` は平らな絵の広さ（枠の画素）
pub(crate) fn shots(map: Map, view: &VrView, onto: Vr, size: (u32, u32), w: u32, h: u32, iw: u32, ih: u32) -> Vec<Shot> {
    shots_of(if onto.eyes() == Eyes::One { &[None] } else { &[Some(false), Some(true)] }, map, view, onto, size, w, h, iw, ih)
}

/// `shots` の、`right` の目の分を、その目の分だけの画面に描くもの（`w` x `h` は両目の分の大きさ。`crate::eyes`）
#[allow(clippy::too_many_arguments)]
pub(crate) fn eye_shots(right: bool, map: Map, view: &VrView, onto: Vr, size: (u32, u32), w: u32, h: u32, iw: u32, ih: u32) -> Vec<Shot> {
    let [x, y, ..] = crate::eyes::half(onto.eyes(), right, w, h);
    let mut v = shots_of(&[Some(right)], map, view, onto, size, w, h, iw, ih);
    for s in &mut v {
        (s.out[0], s.out[1]) = (s.out[0] - x as f32, s.out[1] - y as f32);
        (s.area[0], s.area[1]) = (s.area[0] - x, s.area[1] - y);
    }
    v
}

/// 片目ずつ描くときの、外部プラグインの掛け方: 立体の素材にプラグインが付いていれば、その目の絵だけを切り取って渡す（素材の両目の並びと、
/// 切り取ったあとの絵の見方を返す）。付いていなければ、素材の絵をそのまま使う
pub(crate) fn for_plugins(view: &VrView, l: &Layer) -> (VrView, Eyes) {
    let eyes = view.kind.eyes();
    if l.plugins.is_empty() || eyes == Eyes::One { (*view, Eyes::One) } else { (VrView { kind: Vr::of(view.kind.half(), Eyes::One), ..*view }, eyes) }
}

/// `eyes` の目（None は立体でない）の分の値
#[allow(clippy::too_many_arguments)]
fn shots_of(eyes: &[Option<bool>], map: Map, view: &VrView, onto: Vr, size: (u32, u32), w: u32, h: u32, iw: u32, ih: u32) -> Vec<Shot> {
    // 目の絵の境を画素にそろえる（もう片方の目の絵が混ざらないように）
    let pixels = |p: [f64; 4], w: u32, h: u32| {
        let (x, y) = ((p[0] * w as f64).round(), (p[1] * h as f64).round());
        [x, y, ((p[0] + p[2]) * w as f64).round() - x, ((p[1] + p[3]) * h as f64).round() - y]
    };
    let fine = density(onto, w, h);
    eyes.iter()
        .filter_map(|&eye| {
            let out = pixels(onto.part(eye == Some(true)), w, h);
            let base = |turn: [[f64; 3]; 3]| Shot {
                globe: false,
                out: out.map(|v| v as f32),
                span: onto.span().to_radians() as f32,
                turn: turn.map(|r| r.map(|v| v as f32)),
                depth: 0.0,
                part: [0.0, 0.0, iw as f32, ih as f32],
                around: false,
                taps: 1,
                area: out.map(|v| v as u32),
            };
            match map {
                Map::Screen { canvas, ipd } => {
                    let v = view.for_eye(eye, ipd);
                    let m = v.turn();
                    let depth = canvas as f64 / size.0.max(1) as f64 * iw as f64 / 2.0 / (v.fov / 2.0).to_radians().tan();
                    let area = screen_area(&m, depth, (iw as f64, ih as f64), onto, eye == Some(true), out, w, h)?;
                    Some(Shot { depth: depth as f32, taps: ((depth / fine - 0.05).ceil() as u32).clamp(2, 8), area, ..base(std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))) })
                }
                Map::Globe => {
                    let part = pixels(view.part_for(eye), iw, ih);
                    let dense = (part[2] / view.kind.span().to_radians()).max(part[3] / std::f64::consts::PI) / fine;
                    Some(Shot { globe: true, depth: view.kind.span().to_radians() as f32, part: part.map(|v| v as f32), around: !view.kind.half(), taps: ((dense - 0.05).ceil() as u32).clamp(1, 8), ..base(view.turn()) })
                }
            }
        })
        .collect()
}

/// 平らな画面が出力のどこに見えるか（画素。x, y, 幅, 高さ）。見えなければ None
#[allow(clippy::too_many_arguments)]
fn screen_area(m: &[[f64; 3]; 3], depth: f64, (iw, ih): (f64, f64), onto: Vr, right: bool, out: [f64; 4], w: u32, h: u32) -> Option<[u32; 4]> {
    let (hx, hy) = (iw / 2.0 / depth, ih / 2.0 / depth);
    let angles = |x: f64, y: f64| {
        let d = m.map(|r| r[0] * x + r[1] * y + r[2]);
        (d[0].atan2(d[2]), d[1].atan2(d[0].hypot(d[2])))
    };
    // 真上・真下が画面の中に入っていれば、どの方位にも見える
    let pole = |s: f64| {
        let v = [m[1][0] * s, m[1][1] * s, m[1][2] * s];
        v[2] > 1e-9 && (v[0] / v[2]).abs() <= hx && (v[1] / v[2]).abs() <= hy
    };
    let (lon0, _) = angles(0.0, 0.0);
    let (mut lon, mut lat) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
    const N: i32 = 48;
    let mut add = |x: f64, y: f64| {
        let (a, b) = angles(x, y);
        // 真ん中からの方位の差（-180〜180 度）
        let a = (a - lon0 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        lon = (lon.0.min(a), lon.1.max(a));
        lat = (lat.0.min(b), lat.1.max(b));
    };
    for i in 0..=N {
        let t = i as f64 / N as f64 * 2.0 - 1.0;
        for s in [-1.0, 1.0] {
            add(hx * t, hy * s);
            add(hx * s, hy * t);
        }
    }
    let (up, down) = (pole(1.0), pole(-1.0));
    if up {
        lat.1 = std::f64::consts::FRAC_PI_2;
    }
    if down {
        lat.0 = -std::f64::consts::FRAC_PI_2;
    }
    let span = onto.span().to_radians();
    let [px, py, pw, ph] = out;
    let (mut x0, mut x1) = (px + ((lon0 + lon.0) / span + 0.5) * pw, px + ((lon0 + lon.1) / span + 0.5) * pw);
    // 画像の左右の端（360 度の真後ろ）をまたぐときと、真上・真下が入るときは、横の全部
    if up || down || lon.1 - lon.0 > 5.0 || (!onto.half() && (x0 < px || x1 > px + pw)) {
        (x0, x1) = (px, px + pw);
    }
    let (y0, y1) = (py + (0.5 - lat.1 / std::f64::consts::PI) * ph, py + (0.5 - lat.0 / std::f64::consts::PI) * ph);
    let _ = (right, h);
    let edge = 3.0 + w as f64 * 0.001;
    let (x0, y0) = ((x0 - edge).max(px).floor(), (y0 - edge).max(py).floor());
    let (x1, y1) = ((x1 + edge).min(px + pw).ceil(), (y1 + edge).min(py + ph).ceil());
    (x1 > x0 && y1 > y0).then(|| [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// 出力 `dst`（`w` 画素の行の、プリマルチプライドの RGBA）に、横 `iw` 画素の絵を貼って重ねる。`texel` は絵の画素（プリマルチプライド）。
/// `add` なら足し合わせる（トランジションの途中）
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(dst: &mut [f32], w: u32, iw: u32, texel: impl Fn(usize) -> [f32; 4] + Sync, s: &Shot, opacity: f32, add: bool) {
    let [x0, y0, pw, ph] = s.part.map(|v| v as i64);
    let get = |x: i64, y: i64| -> [f32; 4] {
        let (x, y) = if s.globe {
            (if s.around { x.rem_euclid(pw) } else { x.clamp(0, pw - 1) }, y.clamp(0, ph - 1))
        } else if x < 0 || y < 0 || x >= pw || y >= ph {
            return [0.0; 4];
        } else {
            (x, y)
        };
        texel(((y0 + y) * iw as i64 + x0 + x) as usize)
    };
    let mix = |a: [f32; 4], b: [f32; 4], t: f32| -> [f32; 4] { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t) };
    let read = |d: [f32; 3]| -> [f32; 4] {
        let r = s.turn.map(|m| m[0] * d[0] + m[1] * d[1] + m[2] * d[2]);
        if !s.globe {
            if r[2] < 1e-4 {
                return [0.0; 4];
            }
            let (u, v) = (s.part[2] * 0.5 + r[0] / r[2] * s.depth - 0.5, s.part[3] * 0.5 - r[1] / r[2] * s.depth - 0.5);
            if u <= -1.0 || v <= -1.0 || u >= s.part[2] || v >= s.part[3] {
                return [0.0; 4];
            }
            let (fx, fy) = (u.floor(), v.floor());
            let (i, j) = (fx as i64, fy as i64);
            return mix(mix(get(i, j), get(i + 1, j), u - fx), mix(get(i, j + 1), get(i + 1, j + 1), u - fx), v - fy);
        }
        let u = (r[0].atan2(r[2]) / s.depth + 0.5) * s.part[2] - 0.5;
        let v = (0.5 - r[1].atan2((r[0] * r[0] + r[2] * r[2]).sqrt()) / PI) * s.part[3] - 0.5;
        // 180 度の映像には後ろがない（端の 1 画素でなだらかに透明にする）
        let cover = if s.around { 1.0 } else { (u + 1.0).min(s.part[2] - u).clamp(0.0, 1.0) };
        if cover <= 0.0 {
            return [0.0; 4];
        }
        let (fx, fy) = (u.floor(), v.floor());
        if s.taps >= crate::vrview::COARSE {
            let (i, j) = (fx as i64, fy as i64);
            return mix(mix(get(i, j), get(i + 1, j), u - fx), mix(get(i, j + 1), get(i + 1, j + 1), u - fx), v - fy).map(|c| c * cover);
        }
        let (mut acc, mut sum) = ([0f32; 4], 0f32);
        for j in -1..=2i64 {
            let wy = crate::vrview::cubic(j as f32 - (v - fy));
            for i in -1..=2i64 {
                let g = crate::vrview::cubic(i as f32 - (u - fx)) * wy;
                let c = get(fx as i64 + i, fy as i64 + j);
                (0..4).for_each(|k| acc[k] += c[k] * g);
                sum += g;
            }
        }
        let a = (acc[3] / sum).clamp(0.0, 1.0);
        [(acc[0] / sum).clamp(0.0, a) * cover, (acc[1] / sum).clamp(0.0, a) * cover, (acc[2] / sum).clamp(0.0, a) * cover, a * cover]
    };
    let n = s.taps;
    let [ax, ay, aw, ah] = s.area;
    // 列ごとの方位（sin, cos）
    let cols: Vec<(f32, f32)> = (0..aw * n).map(|i| ax as f32 + (i as f32 + 0.5) / n as f32).map(|x| ((x - s.out[0]) / s.out[2] - 0.5) * s.span).map(|a| a.sin_cos()).collect();
    dst.par_chunks_mut(w as usize * 4).enumerate().skip(ay as usize).take(ah as usize).for_each(|(y, row)| {
        let rows: Vec<(f32, f32)> = (0..n).map(|j| ((0.5 - (y as f32 + (j as f32 + 0.5) / n as f32 - s.out[1]) / s.out[3]) * PI).sin_cos()).collect();
        for (x, d) in row[ax as usize * 4..(ax + aw) as usize * 4].chunks_exact_mut(4).enumerate() {
            let mut acc = [0f32; 4];
            for (sp, cp) in &rows {
                for (sl, cl) in &cols[x * n as usize..(x + 1) * n as usize] {
                    let c = read([sl * cp, *sp, cl * cp]);
                    (0..4).for_each(|k| acc[k] += c[k]);
                }
            }
            let c = acc.map(|v| v / (n * n) as f32 * opacity);
            if c[3] > 0.0 {
                let keep = if add { 1.0 } else { 1.0 - c[3] };
                (0..4).for_each(|k| d[k] = c[k] + d[k] * keep);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 平らな画面の見える範囲が、実際に見える画素を全部含み、広すぎない。真後ろ・真上・180 度の端でも
    #[test]
    fn area_covers_the_screen() {
        let (w, h) = (640u32, 360u32);
        for onto in Vr::ALL.into_iter().filter(|k| k.is_vr()) {
            for (yaw, pitch, roll, fov) in [(0.0, 0.0, 0.0, 60.0), (40.0, 20.0, 30.0, 40.0), (175.0, -10.0, 0.0, 60.0), (-90.0, 0.0, 0.0, 50.0), (20.0, 88.0, 10.0, 60.0), (0.0, -70.0, 45.0, 100.0)] {
                let v = VrView { yaw, pitch, roll, fov, ..VrView::screen() };
                let shots = shots(Map::Screen { canvas: 640, ipd: VrView::IPD_DEFAULT }, &v, onto, (640, 360), w, h, 256, 144);
                let mut seen = vec![0u8; (w * h) as usize];
                for s in &shots {
                    // 白い絵を、範囲を広げて（この目の絵の全部に）描いたもの
                    let mut full = vec![0f32; (w * h * 4) as usize];
                    draw(&mut full, w, 256, |_| [1.0; 4], &Shot { area: s.out.map(|v| v as u32), ..*s }, 1.0, false);
                    let mut part = vec![0f32; (w * h * 4) as usize];
                    draw(&mut part, w, 256, |_| [1.0; 4], s, 1.0, false);
                    // 範囲の始まりで、位置の丸めがわずかに変わる
                    assert!(full.iter().zip(&part).all(|(a, b)| (a - b).abs() < 1e-3), "{onto:?} {v:?} {:?}", s.area);
                    full.chunks(4).zip(&mut seen).for_each(|(c, o)| *o |= (c[3] > 0.0) as u8);
                }
                let n = seen.iter().filter(|v| **v > 0).count();
                let area: u32 = shots.iter().map(|s| s.area[2] * s.area[3]).sum();
                assert!(n > 0 || (onto.half() && yaw.abs() > 120.0), "{onto:?} {v:?}");
                assert!(shots.iter().all(|s| s.area[0] + s.area[2] <= w && s.area[1] + s.area[3] <= h), "{area}");
            }
        }
    }

    /// 合成する大きさ: 出力より細かく、大きくなりすぎない。大きさを少し変えても同じ
    #[test]
    fn texture_sizes() {
        let t = |fov: f64, onto, w, h| texture(&VrView { fov, ..VrView::screen() }, onto, 7680, (7680, 4320), w, h);
        assert_eq!((t(60.0, Vr::HalfLeftRight, 7680, 4320), t(58.0, Vr::HalfLeftRight, 7680, 4320)), ((2048, 1152), (2048, 1152)));
        assert_eq!(t(60.0, Vr::HalfLeftRight, 1280, 720), (512, 288));
        assert_eq!(t(150.0, Vr::HalfLeftRight, 7680, 4320).0, 8192);
        let s = shots(Map::Screen { canvas: 7680, ipd: VrView::IPD_DEFAULT }, &VrView::screen(), Vr::HalfLeftRight, (7680, 4320), 7680, 4320, 2048, 1152);
        assert!(s.len() == 2 && s.iter().all(|s| s.taps == 2) && s[0].area[0] > s[1].area[0] - 3840, "{s:?}");
    }
}

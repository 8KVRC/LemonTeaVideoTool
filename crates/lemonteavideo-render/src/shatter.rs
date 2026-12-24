//! トランジション「ガラスが割れる」の破片の形と動き。CPU の合成（`compose.rs`）と GPU の合成（`gpu.rs`）で同じものを使う。
//!
//! 打った点から放射状のひびと同心のひびで画面を割り、さらに細長い破片に割る（形の元は凸の 3〜4 角形）。
//! 割れ口は直線ではなく、位置で決まるギザギザ（`jag`）でずらす。隣り合う破片は同じ割れ口を共有するので、すき間も重なりもできない。
//! 進み具合 p（0→1）: 最初の `CRACK` の間にひびが打った点から広がり、そのあと打った点に近い破片から順に、
//! 外へはじけて回りながら落ちていく（奥へ遠ざかるので少しずつ小さくなる）。破片には前の映像が映っていて、
//! 回ると映り込みが少しずれ（屈折）、面を光の筋が流れ、縁が光る。
//! 次の映像は何もせず、破片の後ろにそのまま出ている（`timeline.rs`）。

/// ひびが広がりきるまでの割合（この後に破片が落ち始める）
pub const CRACK: f32 = 0.14;

/// 1 つの破片を描くための値（どれも出力の画素の単位）
#[derive(Clone, Copy, Debug)]
pub struct Shard {
    /// 元の位置での辺（内側が正）: d = e[0] * x + e[1] * y + e[2]。三角形の 4 つ目は常に内側
    pub edges: [[f32; 3]; 4],
    /// 出力の画素 → 元の位置: x = m[0] * X + m[1] * Y + m[4]、y = m[2] * X + m[3] * Y + m[5]
    pub inv: [f32; 6],
    /// 動かした後の範囲（x0, y0, x1, y1。出力の外も含む）
    pub bbox: [f32; 4],
    /// 明るさ（向きが変わると明るく・暗く見える）
    pub shade: f32,
    /// 不透明度（最後に消える）
    pub alpha: f32,
    /// 元の位置での中心
    pub center: [f32; 2],
    /// 光の筋の位置（中心からの距離）・幅・強さ
    pub spec: [f32; 3],
    /// 映り込みのずれ（屈折。元の位置の画素）
    pub refr: [f32; 2],
    /// ガラスの厚み（縁の青緑の帯と、面のうっすらした白さ）の強さ。割れて離れると出る
    pub rim: f32,
}

/// ある時点の割れ方
pub struct Frame {
    pub shards: Vec<Shard>,
    /// 打った点
    pub impact: [f32; 2],
    /// ひびが届いた距離（これより内側のひびが光る）
    pub crack_r: f32,
    /// ひびの線の太さ
    pub line: f32,
    /// 割れ口のギザギザの大きさと、模様の細かさ（出力の 1 画素が 1080 の画面の何画素か）
    pub jag: [f32; 2],
}

/// 放射状のひびの数
const RAYS: usize = 9;
/// 同心のひびの半径（対角線の長さに対する割合）。最後は画面の外まで
const RINGS: [f32; 4] = [0.18, 0.36, 0.6, 1.3];
/// 同心のひびを放射状のひびの間ごとに抜く割合
const RING_DROP: f32 = 0.45;
/// ガラスの縁の色（厚みのある板ガラスの断面の青緑）
pub const RIM: [f32; 3] = [0.72, 0.9, 0.86];
/// 光の筋の向き（左上から右下へ流れる）
pub const LIGHT: [f32; 2] = [0.857_492_9, -0.514_495_8];

/// 決まった乱数（0〜1）
fn rnd(a: u32, b: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B) ^ 0x2545_F491;
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    (x >> 8) as f32 / (1u32 << 24) as f32
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 三角波（-1〜1）
fn tri(x: f32) -> f32 {
    ((x - x.floor()) - 0.5).abs() * 4.0 - 1.0
}

/// 割れ口のずれ（位置だけで決まる。GPU の `jag` と同じ式）。`k` は出力の 1 画素が 1080 の画面の何画素か
#[inline]
pub fn jag(x: f32, y: f32, amp: f32, k: f32) -> f32 {
    let (x, y) = (x * k, y * k);
    // ゆるい曲がり (周期 100〜300 画素) と、小さな不規則な欠け
    amp * (0.5 * (x * 0.023 + y * 0.011).sin() + 0.32 * (x * -0.009 + y * 0.027 + 1.3).sin() + 0.06 * tri(x * 0.083 - y * 0.061 + 0.71) * tri(x * 0.031 + y * 0.047))
}

/// 辺の向きで決まる符号（向かい合う辺で逆になる。隣の破片と同じ割れ口になるように）
#[inline]
pub fn edge_sign(nx: f32, ny: f32) -> f32 {
    if nx > 0.0 || (nx == 0.0 && ny > 0.0) { 1.0 } else { -1.0 }
}

/// 三角形を、長い辺の途中の点で 2 つに割る（細長い破片を作る）
fn split_tri(t: [[f32; 2]; 3], r: f32) -> [[[f32; 2]; 3]; 2] {
    let len = |a: [f32; 2], b: [f32; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    let l = [len(t[0], t[1]), len(t[1], t[2]), len(t[2], t[0])];
    let i = if l[0] >= l[1] && l[0] >= l[2] { 0 } else if l[1] >= l[2] { 1 } else { 2 };
    let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
    let m = [a[0] + (b[0] - a[0]) * r, a[1] + (b[1] - a[1]) * r];
    [[a, m, c], [m, b, c]]
}

/// 破片の形（元の位置の頂点。3〜4 個）。`w` x `h` の画面ごとに決まった形
fn polygons(w: f32, h: f32) -> (Vec<Vec<[f32; 2]>>, [f32; 2], f32) {
    let diag = (w * w + h * h).sqrt();
    let impact = [w * 0.44, h * 0.42];
    // 放射状のひびの間隔はばらつかせる（狭い所に細長い破片ができる）
    let ang: Vec<f32> = (0..RAYS).map(|i| (i as f32 + 0.85 * (rnd(1, i as u32) - 0.5)) * std::f32::consts::TAU / RAYS as f32 + 0.3).collect();
    let vert = |k: usize, i: usize| -> [f32; 2] {
        let i = i % RAYS;
        let last = k + 1 == RINGS.len();
        let r = RINGS[k] * diag * if last { 1.0 } else { 1.0 + 0.24 * (rnd(2 + k as u32, i as u32) - 0.5) };
        [impact[0] + r * ang[i].cos(), impact[1] + r * ang[i].sin()]
    };
    let mut out = Vec::new();
    let tri_out = |t: [[f32; 2]; 3], k: usize, id: u32, out: &mut Vec<Vec<[f32; 2]>>| {
        // 外側の大きな板は、ときどき細長く割る
        if k >= 1 && rnd(40 + k as u32, id) < 0.35 {
            out.extend(split_tri(t, 0.3 + 0.4 * rnd(41, id)).map(|x| x.to_vec()));
        } else {
            out.push(t.to_vec());
        }
    };
    // 同心のひびは、放射状のひびの間ごとにランダムに抜く（抜いた所は内と外の破片がつながって 1 枚になる）。
    // 放射状のひびは直線なので、つながった破片も凸のまま。一番外（画面の外）は必ず残す
    let last = RINGS.len() - 1;
    for i in 0..RAYS {
        let kept: Vec<usize> = (0..RINGS.len()).filter(|&k| k == last || rnd(60 + k as u32, i as u32) >= RING_DROP).collect();
        out.push(vec![impact, vert(kept[0], i), vert(kept[0], i + 1)]);
        for w in kept.windows(2) {
            let (k0, k1) = (w[0], w[1]);
            let (a, b, c, d) = (vert(k0, i), vert(k0, i + 1), vert(k1, i + 1), vert(k1, i));
            let id = (k0 * RAYS + i) as u32 * 2;
            if k0 == 0 && k1 == 1 {
                out.push(vec![a, b, c, d]);
            } else if rnd(20 + k0 as u32, i as u32) < 0.5 {
                tri_out([a, b, c], k0.max(1), id, &mut out);
                tri_out([a, c, d], k0.max(1), id + 1, &mut out);
            } else {
                tri_out([a, b, d], k0.max(1), id, &mut out);
                tri_out([b, c, d], k0.max(1), id + 1, &mut out);
            }
        }
    }
    (out, impact, diag)
}

/// 進み具合 `p`（0→1）の割れ方。`w` x `h` は出力の大きさ
// 6.28 は乱数の位相に掛けるだけ。絵を変えないため TAU にしない
#[allow(clippy::approx_constant)]
pub fn frame(p: f32, w: u32, h: u32) -> Frame {
    let (wf, hf) = (w as f32, h as f32);
    let (polys, impact, diag) = polygons(wf, hf);
    let crack = 1.0 - (1.0 - (p / CRACK).clamp(0.0, 1.0)).powi(2);
    let crack_r = crack * diag * 0.75;
    let px = hf / 1080.0;
    let line = (1.6 * px).max(0.8);
    let jag_amp = 7.0 * px;
    let alpha = 1.0 - smooth(0.86, 1.0, p);
    let mut shards = Vec::with_capacity(polys.len());
    for (si, poly) in polys.iter().enumerate() {
        // 画面の外の破片は描かない（中身は透明）
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for v in poly {
            x0 = x0.min(v[0]);
            y0 = y0.min(v[1]);
            x1 = x1.max(v[0]);
            y1 = y1.max(v[1]);
        }
        if x1 <= -jag_amp || y1 <= -jag_amp || x0 >= wf + jag_amp || y0 >= hf + jag_amp {
            continue;
        }
        let n = poly.len() as f32;
        let c = [poly.iter().map(|v| v[0]).sum::<f32>() / n, poly.iter().map(|v| v[1]).sum::<f32>() / n];
        let rad = poly.iter().map(|v| ((v[0] - c[0]).powi(2) + (v[1] - c[1]).powi(2)).sqrt()).fold(1.0f32, f32::max);
        let (dx, dy) = (c[0] - impact[0], c[1] - impact[1]);
        let dl = (dx * dx + dy * dy).sqrt().max(1e-3);
        let dir = [dx / dl, dy / dl];
        let d = dl / diag;
        let s = si as u32;
        // 打った点に近いものから落ち始める
        let delay = 0.3 * (d / 0.6).min(1.0) + 0.06 * rnd(100, s);
        let tau = ((p - CRACK - delay).max(0.0)) / (1.0 - CRACK);
        // ひびが届いたら少しずれる
        let reached = ((crack_r - dl) / (0.05 * diag)).clamp(0.0, 1.0);
        let speed = (0.25 + 0.35 * rnd(101, s)) * diag * (1.2 - d.min(1.0));
        let g = 4.0 * hf;
        let off = [
            dir[0] * 0.003 * diag * reached + dir[0] * speed * tau,
            dir[1] * 0.003 * diag * reached + (dir[1] * speed - 0.15 * hf * rnd(102, s)) * tau + 0.5 * g * tau * tau,
        ];
        let th = (rnd(103, s) * 2.0 - 1.0) * 5.0 * tau;
        let phi = (2.0 + 6.0 * rnd(104, s)) * tau;
        let mut sx = phi.cos();
        if sx.abs() < 0.05 {
            sx = 0.05f32.copysign(sx);
        }
        let sc = 1.0 / (1.0 + 0.8 * tau);
        let mut shade = 1.0 + 0.22 * (phi * 1.3 + rnd(105, s) * 6.0).sin() * (tau * 4.0).min(1.0);
        if sx < 0.0 {
            shade *= 0.8;
        }
        // 光の筋: 回ると面を流れる。落ち始めてから出る
        let spec = [(phi * 1.7 + rnd(106, s) * 6.28).sin() * rad * 1.2, 0.16 * rad + 2.0 * px, 0.55 * (tau * 10.0).min(1.0)];
        // 映り込みのずれ: 傾くほど大きい
        let rk = (1.0 - sx.abs()) * 10.0 * px;
        let refr = [rk * (th + rnd(107, s) * 6.28).cos(), rk * (th + rnd(107, s) * 6.28).sin()];
        // 順方向: Y = c + off + M (X - c)、M = sc * R(th) * diag(sx, 1)
        let (cs, sn) = (th.cos(), th.sin());
        let m = [sc * cs * sx, -sc * sn, sc * sn * sx, sc * cs];
        let fwd = |v: [f32; 2]| -> [f32; 2] {
            let (u, w) = (v[0] - c[0], v[1] - c[1]);
            [c[0] + off[0] + m[0] * u + m[1] * w, c[1] + off[1] + m[2] * u + m[3] * w]
        };
        let mi = [cs / (sc * sx), sn / (sc * sx), -sn / sc, cs / sc];
        let (qx, qy) = (c[0] + off[0], c[1] + off[1]);
        let inv = [mi[0], mi[1], mi[2], mi[3], c[0] - (mi[0] * qx + mi[1] * qy), c[1] - (mi[2] * qx + mi[3] * qy)];
        // 範囲は割れ口のずれの分だけ広げる
        let grow = (jag_amp + 2.0) * sc.max(1.0);
        let (mut bx0, mut by0, mut bx1, mut by1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for v in poly {
            let q = fwd(*v);
            bx0 = bx0.min(q[0]);
            by0 = by0.min(q[1]);
            bx1 = bx1.max(q[0]);
            by1 = by1.max(q[1]);
        }
        // 辺（内側が正）。向きは面積の符号で揃える
        let area: f32 = (0..poly.len())
            .map(|i| {
                let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum();
        let sign = if area >= 0.0 { 1.0 } else { -1.0 };
        let mut edges = [[0.0, 0.0, 1e9]; 4];
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (ex, ey) = (b[0] - a[0], b[1] - a[1]);
            let l = (ex * ex + ey * ey).sqrt().max(1e-6);
            let (nx, ny) = (-ey / l * sign, ex / l * sign);
            edges[i] = [nx, ny, -(nx * a[0] + ny * a[1])];
        }
        let rim = (reached * 0.4 + tau * 12.0).min(1.0);
        shards.push(Shard { edges, inv, bbox: [bx0 - grow, by0 - grow, bx1 + grow, by1 + grow], shade, alpha, center: c, spec, refr, rim });
    }
    Frame { shards, impact, crack_r, line, jag: [jag_amp, 1.0 / px] }
}

/// 破片の 1 画素（GPU の `fs_shard` と同じ式）。`sample` は元の位置 (x, y) の色（プリマルチプライド）。
/// 返すのはプリマルチプライドの色（over で重ねる）
#[inline]
pub fn shade_px(f: &Frame, s: &Shard, px: f32, py: f32, sample: impl Fn(f32, f32) -> [f32; 4]) -> Option<[f32; 4]> {
    let x = s.inv[0] * px + s.inv[1] * py + s.inv[4];
    let y = s.inv[2] * px + s.inv[3] * py + s.inv[5];
    let j = jag(x, y, f.jag[0], f.jag[1]);
    let mut dmin = f32::MAX;
    for e in &s.edges {
        dmin = dmin.min(e[0] * x + e[1] * y + e[2] + edge_sign(e[0], e[1]) * j);
    }
    // 隣の破片と隙間ができないよう、半画素ずつ外へ広げる
    let cov = (dmin + 1.0).clamp(0.0, 1.0) * s.alpha;
    if cov <= 0.0 {
        return None;
    }
    let mut c = sample(x + s.refr[0], y + s.refr[1]);
    if c[3] <= 0.0 {
        return None;
    }
    let (ix, iy) = (x - f.impact[0], y - f.impact[1]);
    let crack = if ix * ix + iy * iy < f.crack_r * f.crack_r { (1.0 - smooth(0.0, f.line, dmin)) * 0.65 } else { 0.0 };
    let band = (x - s.center[0]) * LIGHT[0] + (y - s.center[1]) * LIGHT[1] - s.spec[0];
    let glint = (1.0 - smooth(0.0, s.spec[1], band.abs())) * s.spec[2];
    let hk = crack.max(glint);
    let white = [0.92, 0.96, 1.0];
    // 縁のガラスの厚み（線の太さの 4 倍の帯）と、面のうっすらした白さ
    let rim = (1.0 - smooth(0.0, f.line * 4.0, dmin)) * 0.7 * s.rim;
    let haze = 0.07 * s.rim;
    for k in 0..3 {
        let v = (c[k] * s.shade).min(c[3]);
        let v = v * (1.0 - haze) + c[3] * haze;
        let v = v * (1.0 - rim) + c[3] * rim * RIM[k];
        c[k] = (v * (1.0 - hk) + c[3] * hk * white[k]) * cov;
    }
    c[3] *= cov;
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 割れる前は破片が画面をすき間なく覆い、最後は何も残らない
    #[test]
    fn covers_then_vanishes() {
        let (w, h) = (320u32, 180u32);
        let one = |_: f32, _: f32| [1.0, 1.0, 1.0, 1.0];
        let f = frame(0.0, w, h);
        assert!(f.shards.len() > 20, "{}", f.shards.len());
        for y in (0..h).step_by(3) {
            for x in (0..w).step_by(3) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let a = f.shards.iter().filter_map(|s| shade_px(&f, s, px, py, one)).fold(0.0f32, |acc, c| c[3] + acc * (1.0 - c[3]));
                assert!(a > 0.999, "({x}, {y}) が覆われていない: {a}");
            }
        }
        let f = frame(1.0, w, h);
        assert!(f.shards.iter().all(|s| s.alpha <= 0.0));
        // 途中では破片が下へ動いている
        let f = frame(0.6, w, h);
        assert!(f.shards.iter().any(|s| s.bbox[1] > h as f32 * 0.5));
    }

    /// 向かい合う辺の符号は逆（隣の破片と割れ口が一致する）
    #[test]
    fn shared_edges_agree() {
        assert_eq!(edge_sign(0.6, 0.8), -edge_sign(-0.6, -0.8));
        assert_eq!(edge_sign(0.0, 1.0), -edge_sign(0.0, -1.0));
        assert!(jag(100.0, 50.0, 4.0, 1.0).abs() <= 4.0);
    }
}

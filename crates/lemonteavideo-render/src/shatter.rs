//! トランジション「ガラスが割れる」の破片の形と動き。CPU の合成（`compose.rs`）と GPU の合成（`gpu.rs`）で同じものを使う。
//!
//! 前の映像を映した 1 枚の板ガラスが、打った点から割れて手前へはじけ、回りながら落ちていく。次の映像は何もせず、
//! 後ろにそのまま出ている（`timeline.rs`）。進み具合 p（0→1）:
//!
//! 1. 〜`CRACK`: 打った所が光り、放射状のひびが画面の端まで走る。少し遅れて、放射状のひびの間をつなぐひびが入る。
//!    ひびで分かれた所ごとに映り方が少しずれ、光が面を流れる
//! 2. `BURST`〜: 打った点に近い破片から順に、手前へはじけて 3 次元に回りながら落ちる。細かい破片ときらめきが一緒に散り、
//!    破片の影が次の映像に落ちる。最後の 1 枚まで画面の外へ出てから終わる（消えるのではなく、落ちきる）
//!
//! 破片は、画面を放射状のひび → 横のひび → 細かいひびの順に直線で切り分けた凸の多角形。隣り合う破片は同じ直線を共有するので、
//! すき間も重なりもできない。割れ口は、位置だけで決まるゆらぎ（`jag`）で直線からずらす（向かい合う辺で逆にずれる）。
//!
//! VR では、画面（正面の見える範囲）の外側の映像も同じ板の続きで、ひびがそのまま伸びて割れる（`crate::wide`）。画面の中の破片は、普通の動画と
//! 同じ形・同じ動き。画面の上の破片は見ている人の頭の上を越えて飛び、ほかは落ちて、絵の下の端まで落ちきる。
//!
//! 破片の面は、遠近のある射影で画面に置く。描くときは逆に、画素から元の位置を求める（`Shard::inv`）。
//! 1 画素の色は `shade_px` で、GPU の `fs_shard` と同じ式。

use crate::decor::{mix, rnd, smooth};
use crate::wide::Area;

/// ひびが画面の端まで届く時刻
pub const CRACK: f32 = 0.15;
/// 破片がはじけ始める時刻
pub const BURST: f32 = 0.2;
/// 1 つの破片の辺の数の上限
pub const EDGES: usize = 6;
/// 光の来る向き（画面の左上）
pub const LIGHT: [f32; 2] = [-0.555, -0.832];

/// 描くものの種類（GPU の `fs_shard` と同じ番号）
pub mod kind {
    /// 破片
    pub const PIECE: u32 = 0;
    /// 破片の影
    pub const SHADOW: u32 = 1;
    /// きらめき
    pub const SPARK: u32 = 2;
}

/// 破片の 1 つの辺
#[derive(Clone, Copy, Debug)]
pub struct Edge {
    /// 画面の上での辺: L = a dx + b dy + c（dx, dy は `Shard::at` からの位置）。L / qz が元の位置での距離（内側が正）
    pub line: [f32; 3],
    /// 元の位置での距離 → 画面での距離にする倍率。符号は、割れ口のゆらぎの向き
    pub k: f32,
    /// 元の位置での内向きの法線
    pub n: [f32; 2],
    /// ひびが届いた距離（打った点から。負なら画面の端で、ひびではない）
    pub reach: f32,
    /// ガラスの厚み（割れた断面）が画面で見える幅
    pub wall: f32,
}

const NO_EDGE: Edge = Edge { line: [0.0, 0.0, 1e9], k: 1.0, n: [0.0, 0.0], reach: -1.0, wall: 0.0 };

/// 描くもの 1 つ（影・破片・きらめき）。とくに書いていなければ出力の画素の単位
#[derive(Clone, Copy, Debug)]
pub struct Shard {
    pub kind: u32,
    /// 中心の、画面の上での位置
    pub at: [f32; 2],
    /// 画面 → 元の位置: q = 1 + i4 dx + i5 dy、x = center.x + (i0 dx + i1 dy) / q、y = center.y + (i2 dx + i3 dy) / q
    pub inv: [f32; 6],
    /// 中心の、元の位置
    pub center: [f32; 2],
    pub count: u32,
    pub edges: [Edge; EDGES],
    /// 描く範囲（x0, y0, x1, y1。画面の外も含む）
    pub bbox: [f32; 4],
    /// 明るさの倍率（向きが変わると明るく・暗く見える）
    pub shade: f32,
    /// 面全体の白い映り込み
    pub gloss: f32,
    /// 不透明度（影の濃さ・きらめきの強さにも使う）
    pub alpha: f32,
    /// 離れた度合い（0 = 割れる前、1 = 離れた）
    pub loose: f32,
    /// 映っている前の映像の薄さ（離れるほど、ガラスそのものが見えてくる）
    pub clear: f32,
    /// 面を流れる光の筋の位置（中心からの距離。元の位置の画素）・幅・強さ
    pub band: [f32; 3],
    /// 映り方のずれ（元の位置の画素）
    pub refr: [f32; 2],
    /// 輪郭のやわらかさ（速い破片のぶれ・影のぼけ）
    pub ramp: f32,
    /// 割れ口のゆらぎの大きさ
    pub jag: f32,
    /// 断面が見えるときの、横の端: 面と裏の面がずれる向きに垂直な向き (x, y) と、その向きの両端の位置（`at` から）。
    /// 辺を断面の分だけ外へずらしただけでは、とがった角が長くのびるため
    pub side: [f32; 4],
}

/// GPU に渡す 1 つ分の数（`Shard::pack`。4 の倍数）
pub const STRIDE: usize = 28 + 8 * EDGES;

impl Shard {
    /// 描く画素の範囲（x0, y0, x1, y1。画面 `w` x `h` の中。なければ None）
    pub fn pixels(&self, w: u32, h: u32) -> Option<[u32; 4]> {
        let b = self.bbox;
        let (x0, y0) = (b[0].floor().max(0.0) as u32, b[1].floor().max(0.0) as u32);
        let (x1, y1) = (b[2].ceil().clamp(0.0, w as f32) as u32, b[3].ceil().clamp(0.0, h as f32) as u32);
        (x0 < x1 && y0 < y1).then_some([x0, y0, x1, y1])
    }

    /// 画面の範囲 `dst`（x0, y0, x1, y1）を描くのに読む、元の絵の範囲（描かなければ None）。帯に分けた合成で使う
    pub fn reads(&self, dst: [f64; 4], f: &Frame) -> Option<[f64; 4]> {
        let b = self.bbox.map(|v| v as f64);
        let r = [dst[0].max(b[0].floor()), dst[1].max(b[1].floor()), dst[2].min(b[2].ceil()), dst[3].min(b[3].ceil())];
        if r[0] >= r[2] || r[1] >= r[3] {
            return None;
        }
        let c = self.center.map(|v| v as f64);
        if self.kind == kind::SPARK {
            return Some([c[0] - 1.0, c[1] - 1.0, c[0] + 1.0, c[1] + 1.0]);
        }
        let (at, m) = (self.at.map(|v| v as f64), self.inv.map(|v| v as f64));
        let q = |p: (f64, f64)| 1.0 + m[4] * p.0 + m[5] * p.1;
        let mut poly: Vec<(f64, f64)> = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])].map(|(x, y)| (x - at[0], y - at[1])).to_vec();
        // 描く範囲のうち、破片の形（断面・輪郭のやわらかさ・割れ口のゆらぎの余裕つき）に入る部分
        poly = keep_side(poly, |p| q(p) - 0.02);
        let far = poly.iter().map(|p| q(*p)).fold(0.0, f64::max);
        let edges = &self.edges[..self.count as usize];
        for e in edges {
            let k = e.k.abs() as f64;
            let room = (e.wall + self.ramp) as f64 + self.jag as f64 * k * far + 1.0;
            let l = e.line.map(|v| v as f64);
            poly = keep_side(poly, |p| (l[0] * p.0 + l[1] * p.1 + l[2]) * k + room);
        }
        let mut o = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for p in poly {
            let z = q(p).max(0.02);
            let (x, y) = (c[0] + (m[0] * p.0 + m[1] * p.1) / z, c[1] + (m[2] * p.0 + m[3] * p.1) / z);
            // 断面の所は、近くの縁の内側を読む
            let out = edges.iter().map(|e| (e.line[0] as f64 * p.0 + e.line[1] as f64 * p.1 + e.line[2] as f64) / z).fold(0.0, f64::min).abs();
            o = [o[0].min(x - out), o[1].min(y - out), o[2].max(x + out), o[3].max(y + out)];
        }
        let grow = (self.refr[0].abs().max(self.refr[1].abs()) + self.jag * 2.0 + 24.0 * f.px + f.wave[1]) as f64 + 2.0;
        (o[0] <= o[2]).then_some([o[0] - grow, o[1] - grow, o[2] + grow, o[3] + grow])
    }

    /// GPU の `fs_shard` が読む並び
    pub fn pack(&self) -> [f32; STRIDE] {
        let mut o = [0.0; STRIDE];
        let i = self.inv;
        o[..28].copy_from_slice(&[
            self.at[0], self.at[1], self.center[0], self.center[1], //
            i[0], i[1], i[2], i[3], //
            i[4], i[5], self.kind as f32, self.count as f32, //
            self.shade, self.gloss, self.alpha, self.loose, //
            self.band[0], self.band[1], self.band[2], self.clear, //
            self.refr[0], self.refr[1], self.ramp, self.jag, //
            self.side[0], self.side[1], self.side[2], self.side[3], //
        ]);
        for (k, e) in self.edges.iter().enumerate() {
            o[28 + k * 8..36 + k * 8].copy_from_slice(&[e.line[0], e.line[1], e.line[2], e.k, e.n[0], e.n[1], e.reach, e.wall]);
        }
        o
    }
}

/// 凸の多角形のうち、`d` が正の側
fn keep_side(poly: Vec<(f64, f64)>, d: impl Fn((f64, f64)) -> f64) -> Vec<(f64, f64)> {
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (p, n) = (poly[i], poly[(i + 1) % poly.len()]);
        let (dp, dn) = (d(p), d(n));
        if dp >= 0.0 {
            out.push(p);
        }
        if (dp >= 0.0) != (dn >= 0.0) {
            let t = dp / (dp - dn);
            out.push((p.0 + (n.0 - p.0) * t, p.1 + (n.1 - p.1) * t));
        }
    }
    out
}

/// ある時点の割れ方
pub struct Frame {
    /// 描く順（奥から）
    pub shards: Vec<Shard>,
    /// 打った点
    pub impact: [f32; 2],
    /// 1080 の画面の 1 画素が、出力の何画素か
    pub px: f32,
    /// 画面の対角線の長さ
    pub diag: f32,
    /// 打った所の光の強さ
    pub flash: f32,
    /// 打った所から広がる波の位置（中心からの距離）と強さ
    pub wave: [f32; 2],
    /// 元の絵の大きさ
    pub size: [f32; 2],
    /// 画面の左上（絵の全体の画素。割れ口の模様は、画面の左上からの位置で決まる）
    pub off: [f32; 2],
}

/// ひび 1 本の性質
#[derive(Clone, Copy)]
struct Crack {
    /// 走り始めと、端まで届くのにかかる時間（0 なら画面の端で、ひびではない）
    lag: f32,
    time: f32,
}

const BORDER: Crack = Crack { lag: 0.0, time: 0.0 };

impl Crack {
    /// 時刻 `p` に届いている距離（対角線の長さに対する割合）
    fn reach(&self, p: f32) -> f32 {
        if self.time <= 0.0 {
            return -1.0;
        }
        let x = ((p - self.lag) / self.time).clamp(0.0, 1.0);
        if x <= 0.0 { -1.0 } else { 0.95 * (1.0 - (1.0 - x).powf(1.8)) }
    }
}

/// 割れる前の破片（凸の多角形。`e[i]` は `v[i]` から次の頂点への辺）
#[derive(Clone)]
struct Piece {
    v: Vec<[f32; 2]>,
    e: Vec<Crack>,
    /// VR: 画面の縁で切れずに、外側へ続く形（切り方は同じ）
    out: Option<Box<Piece>>,
}

impl Piece {
    /// 四角（左・上・右・下）
    fn rect([x0, y0, x1, y1]: [f32; 4], c: Crack) -> Piece {
        Piece { v: vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], e: vec![c; 4], out: None }
    }

    fn area(&self) -> f32 {
        let n = self.v.len();
        (0..n).map(|i| self.v[i][0] * self.v[(i + 1) % n][1] - self.v[(i + 1) % n][0] * self.v[i][1]).sum::<f32>().abs() * 0.5
    }

    fn center(&self) -> [f32; 2] {
        let n = self.v.len() as f32;
        [self.v.iter().map(|v| v[0]).sum::<f32>() / n, self.v.iter().map(|v| v[1]).sum::<f32>() / n]
    }

    /// 直線で切った、`n`・x + `k` が正の側（なければ None）。切り口は `c`
    fn clip(&self, n: [f32; 2], k: f32, c: Crack) -> Option<Piece> {
        let d = |v: [f32; 2]| n[0] * v[0] + n[1] * v[1] + k;
        let m = self.v.len();
        let mut o = Piece { v: Vec::with_capacity(m + 1), e: Vec::with_capacity(m + 1), out: self.out.as_ref().and_then(|p| p.clip(n, k, c)).map(Box::new) };
        for i in 0..m {
            let (a, b) = (self.v[i], self.v[(i + 1) % m]);
            let (da, db) = (d(a), d(b));
            let at = |t: f32| [mix(a[0], b[0], t), mix(a[1], b[1], t)];
            if da >= 0.0 {
                o.v.push(a);
                o.e.push(self.e[i]);
                if db < 0.0 {
                    o.v.push(at(da / (da - db)));
                    o.e.push(c);
                }
            } else if db >= 0.0 {
                o.v.push(at(da / (da - db)));
                o.e.push(self.e[i]);
            }
        }
        // 長さのない辺を除く
        let mut i = 0;
        while o.v.len() >= 3 && i < o.v.len() {
            let (a, b) = (o.v[i], o.v[(i + 1) % o.v.len()]);
            if (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 1e-3 {
                o.v.remove(i);
                o.e.remove(i);
            } else {
                i += 1;
            }
        }
        (o.v.len() >= 3).then_some(o)
    }

    /// 辺の数を上限まで減らす: 増える面積のいちばん小さい辺を、両隣の辺を延ばして消す（隣の破片と少し重なる。割れる前は同じ絵なので見えない）
    fn trim(mut self) -> Piece {
        while self.v.len() > EDGES {
            let m = self.v.len();
            let side = |i: usize| (self.v[i % m], self.v[(i + 1) % m]);
            let cross = |a: [f32; 2], b: [f32; 2]| a[0] * b[1] - a[1] * b[0];
            let best = (0..m)
                .filter_map(|i| {
                    let ((a, b), (c, d)) = (side(i + m - 1), side(i + 1));
                    let (p, q) = ([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]]);
                    let det = cross(p, q);
                    let t = cross([c[0] - a[0], c[1] - a[1]], q) / det;
                    let x = [a[0] + p[0] * t, a[1] + p[1] * t];
                    let more = cross([c[0] - b[0], c[1] - b[1]], [x[0] - b[0], x[1] - b[1]]).abs();
                    (det.abs() > 1e-6 && t >= 1.0).then_some((more, i, x))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, i, x)) = best else { break };
            // 辺 i を消し、両隣の交わる点を頂点に
            self.v[(i + 1) % m] = x;
            self.v.remove(i);
            self.e.remove(i);
        }
        self
    }

    /// 2 点を通る直線で 2 つに切る（`near` のある側が先）。小さすぎる・辺の多すぎる破片ができるなら切らない
    fn split(&self, a: [f32; 2], b: [f32; 2], near: [f32; 2], c: Crack, least: f32) -> Option<[Piece; 2]> {
        let l = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt().max(1e-6);
        let mut n = [-(b[1] - a[1]) / l, (b[0] - a[0]) / l];
        let mut k = -(n[0] * a[0] + n[1] * a[1]);
        if n[0] * near[0] + n[1] * near[1] + k < 0.0 {
            (n, k) = ([-n[0], -n[1]], -k);
        }
        let (p, q) = (self.clip(n, k, c)?, self.clip([-n[0], -n[1]], -k, c)?);
        (p.area() >= least && q.area() >= least && p.v.len() <= EDGES && q.v.len() <= EDGES).then_some([p, q])
    }
}

/// 放射状のひびの数
const RAYS: usize = 15;
/// 横のひびの、打った点からの距離（対角線の長さに対する割合）
const RINGS: [f32; 7] = [0.036, 0.082, 0.145, 0.225, 0.325, 0.45, 0.61];

/// 割れる前の破片の形と、打った点。`w` x `h` の画面ごとに決まった形
fn pieces(w: f32, h: f32) -> (Vec<Piece>, [f32; 2]) {
    let at = [w * 0.45, h * 0.43];
    let screen = Piece::rect([0.0, 0.0, w, h], BORDER);
    (cut(|i| between(&screen, at, i), at, (w * w + h * h).sqrt(), &RINGS, 0), at)
}

/// VR の画面の、割れる前の破片と、打った点・外側の破片（画面の上の縁より上のものか、も）。画面の中のひびと、破片ごとの動きは `pieces` と同じで、
/// 画面の左・右・下の縁に掛かる破片は、縁で切れずに外側へ続く。上の縁では、本物のひびで分かれる（上の破片は、見ている人の頭の上へ飛ぶ）。
/// 外側にも、同じ打った点からのひびが伸びる。`all` は絵の全体の左・上・右・下
fn wide_pieces(w: f32, h: f32, all: [f32; 4]) -> (Vec<Piece>, [f32; 2], Vec<(Piece, bool)>) {
    let at = [w * 0.45, h * 0.43];
    let diag = (w * w + h * h).sqrt();
    let [x0, y0, x1, y1] = all;
    let screen = Piece::rect([0.0, 0.0, w, h], BORDER);
    // 上の縁のひび
    let top = Crack { lag: 0.05, time: CRACK * 0.7 };
    // 放射状のひびの間ごとの、画面のすぐ外の横のひび: (向き, 打った点からの距離)
    let rim: Vec<([f32; 2], f32)> = (0..RAYS)
        .map(|i| {
            let (a, b) = (ray_dir(i), ray_dir(i + 1));
            let l = (a[0] + b[0]).hypot(a[1] + b[1]);
            let n = [(a[0] + b[0]) / l, (a[1] + b[1]) / l];
            let reach = between(&screen, at, i).map_or(0.0, |p| p.v.iter().map(|v| (v[0] - at[0]) * n[0] + (v[1] - at[1]) * n[1]).fold(0.0, f32::max));
            (n, reach + diag * (0.02 + 0.07 * rnd(30, i as u32)))
        })
        .collect();
    let rim_crack = |i: usize| Crack { lag: 0.05 + 0.02 * rnd(31, i as u32), time: CRACK * 0.7 };
    let below = Piece::rect([x0, 0.0, x1, y1], BORDER);
    let below = below.clip([0.0, 1.0], 0.0, top).unwrap_or(below);
    let below = Piece { e: below.v.iter().zip(below.v.iter().cycle().skip(1)).zip(&below.e).map(|((a, b), e)| if a[1] == 0.0 && b[1] == 0.0 { top } else { *e }).collect(), ..below };
    let list = cut(
        |i| {
            let (n, k) = rim[i];
            let mut p = between(&screen, at, i)?;
            p.out = between(&below, at, i).and_then(|q| q.clip([-n[0], -n[1]], n[0] * at[0] + n[1] * at[1] + k, rim_crack(i))).map(Box::new);
            Some(p)
        },
        at,
        diag,
        &RINGS,
        0,
    );
    // 縁に掛かる破片だけ、外側へ続く形を使う
    let list = list.into_iter().map(|p| if p.e.iter().any(|e| e.time <= 0.0) { p } else { Piece { out: None, ..p } }).collect();
    let far = far(at, all) / diag;
    let rings: Vec<f32> = (0..).map(|i| 0.45 + 0.165 * i as f32).take_while(|r| *r < far).collect();
    let low = cut(|i| between(&below, at, i).and_then(|q| q.clip(rim[i].0, -(rim[i].0[0] * at[0] + rim[i].0[1] * at[1] + rim[i].1), rim_crack(i))), at, diag, &rings, 10_000);
    let over = Piece::rect([x0, y0, x1, 0.0], BORDER);
    let over = Piece { e: over.v.iter().zip(over.v.iter().cycle().skip(1)).map(|(a, b)| if a[1] == 0.0 && b[1] == 0.0 { top } else { BORDER }).collect(), ..over };
    let over = if y0 < -1.0 { cut(|i| between(&over, at, i), at, diag, &rings, 20_000) } else { Vec::new() };
    (list, at, low.into_iter().map(|p| (p, false)).chain(over.into_iter().map(|p| (p, true))).collect())
}

/// 打った点から、絵のいちばん遠い角まで
fn far(at: [f32; 2], all: [f32; 4]) -> f32 {
    (at[0] - all[0]).max(all[2] - at[0]).hypot((at[1] - all[1]).max(all[3] - at[1]))
}

/// `i` 本目の放射状のひびの向き。間隔はばらつかせる（狭い所は細長い破片になる）
fn ray_dir(i: usize) -> [f32; 2] {
    let a = ((i % RAYS) as f32 + 0.78 * (rnd(1, (i % RAYS) as u32) - 0.5) + if i >= RAYS { RAYS as f32 } else { 0.0 }) * std::f32::consts::TAU / RAYS as f32 + 0.22;
    let (s, c) = a.sin_cos();
    [c, s]
}

/// `p` のうち、`i` 本目と次の放射状のひびの間
fn between(p: &Piece, at: [f32; 2], i: usize) -> Option<Piece> {
    let ray = |i: usize| Crack { lag: 0.022 * rnd(3, (i % RAYS) as u32), time: CRACK * (0.5 + 0.34 * rnd(2, (i % RAYS) as u32)) };
    let ([c0, s0], [c1, s1]) = (ray_dir(i), ray_dir(i + 1));
    p.clip([-s0, c0], s0 * at[0] - c0 * at[1], ray(i)).and_then(|p| p.clip([s1, -c1], c1 * at[1] - s1 * at[0], ray(i + 1)))
}

/// 放射状のひびの間 `area(i)` を、`at` からの距離 `rings`（対角線の長さ `diag` に対する割合）の横のひびなどで切り分ける。`seed` は乱数の種
/// （0 は画面の中）
fn cut(area: impl Fn(usize) -> Option<Piece>, at: [f32; 2], diag: f32, rings: &[f32], seed: u32) -> Vec<Piece> {
    let least = 0.000_16 * diag * diag;
    let mut out: Vec<Piece> = Vec::new();
    for i in 0..RAYS {
        let ([c0, s0], [c1, s1]) = (ray_dir(i), ray_dir(i + 1));
        let Some(mut rest) = area(i) else { continue };
        // 横のひび: 内側から順に切る。ところどころ抜くと、内と外がつながった長い破片になる
        let on = |k: f32, r: f32| [mix(at[0] + r * c0, at[0] + r * c1, k), mix(at[1] + r * s0, at[1] + r * s1, k)];
        let mut inner = [at, at];
        let (mut kept, mut cells) = (0, Vec::new());
        for (k, r) in rings.iter().enumerate() {
            let id = (k * RAYS + i) as u32 + seed;
            if rnd(10, id) < if seed == 0 { 0.36 } else { 0.18 } && !(k == 1 && kept == 0) {
                continue;
            }
            let r = |j: u32| if seed == 0 { r * diag * (1.0 + 0.34 * (rnd(11 + j, id) - 0.5)) } else { (r + 0.10 * (rnd(11 + j, id) - 0.5)) * diag };
            let (a, b) = (on(0.0, r(0)), on(1.0, r(1)));
            let c = Crack { lag: 0.035 + 0.03 * rnd(13, id), time: CRACK * 0.72 };
            if let Some([p, q]) = rest.split(a, b, at, c, least * 0.25) {
                cells.push((p, inner, [a, b], k));
                (rest, inner, kept) = (q, [a, b], kept + 1);
            }
        }
        let end = 0.8f32.max(rings.last().map_or(0.0, |r| r + 0.15)) * diag;
        cells.push((rest, inner, [on(0.0, end), on(1.0, end)], rings.len()));
        // 外側の広い所は、途中から枝分かれしたひびでさらに割る
        for (j, (p, a, b, k)) in cells.into_iter().enumerate() {
            let id = (i * 16 + j) as u32 + seed;
            let wide = ((b[0][0] - b[1][0]).powi(2) + (b[0][1] - b[1][1]).powi(2)).sqrt() / diag;
            let n = if k == 0 { 0 } else if seed > 0 && wide > 0.36 { (wide / 0.16) as i32 } else if wide > 0.2 { 2 } else if wide > 0.1 || rnd(20, id) < 0.3 { 1 } else { 0 };
            let mut part = vec![p];
            for m in 0..n {
                let f = |s: u32, spread: f32| (m as f32 + 1.0) / (n as f32 + 1.0) + spread * (rnd(21 + s, id * 4 + m as u32) - 0.5);
                let (u, v) = (f(0, 0.5), f(1, 0.3));
                let (s, e) = ([mix(a[0][0], a[1][0], u), mix(a[0][1], a[1][1], u)], [mix(b[0][0], b[1][0], v), mix(b[0][1], b[1][1], v)]);
                let c = Crack { lag: 0.045 + 0.03 * rnd(23, id * 4 + m as u32), time: CRACK * 0.7 };
                let last = part.pop().unwrap();
                match last.split(s, e, a[0], c, least) {
                    Some([p, q]) => part.extend([p, q]),
                    None => part.push(last),
                }
            }
            // 大きく残った所は、斜めにもう 1 回
            for q in part {
                let big = q.area() / (diag * diag);
                let m = q.v.len();
                let c = Crack { lag: 0.06 + 0.02 * rnd(24, id), time: CRACK * 0.6 };
                let (g, t) = ((rnd(25, id) * m as f32) as usize, 0.3 + 0.4 * rnd(26, id));
                let side = |g: usize, t: f32| [mix(q.v[g % m][0], q.v[(g + 1) % m][0], t), mix(q.v[g % m][1], q.v[(g + 1) % m][1], t)];
                let two = (big > 0.012 || (big > 0.005 && rnd(27, id) < 0.4)).then(|| q.split(side(g, t), side(g + 2, 1.0 - t * 0.8), q.v[g % m], c, least)).flatten();
                match two {
                    Some(t) => out.extend(t),
                    None => out.push(q),
                }
            }
        }
    }
    out
}

/// 三角波（-1〜1）
fn tri(x: f32) -> f32 {
    ((x - x.floor()) - 0.5).abs() * 4.0 - 1.0
}

/// 割れ口のゆらぎ（元の位置だけで決まる。-1〜1 くらい）。`k` は出力の 1 画素が 1080 の画面の何画素か、`r` は打った点からの距離
/// （近くでは小さい）
#[inline]
pub fn jag(x: f32, y: f32, k: f32, r: f32) -> f32 {
    let (x, y) = (x * k, y * k);
    // ゆるい曲がり（周期 100〜300 画素）と、小さな不規則な欠け
    let v = 0.5 * (x * 0.023 + y * 0.011).sin() + 0.32 * (x * -0.009 + y * 0.027 + 1.3).sin() + 0.1 * tri(x * 0.083 - y * 0.061 + 0.71) * tri(x * 0.031 + y * 0.047);
    v * (0.15 + r * k * 0.003_5).min(1.0)
}

/// 辺の向きで決まる符号（向かい合う辺で逆になる。隣の破片と同じ割れ口になるように）
#[inline]
pub fn edge_sign(nx: f32, ny: f32) -> f32 {
    if nx > 0.0 || (nx == 0.0 && ny > 0.0) { 1.0 } else { -1.0 }
}

type V3 = [f32; 3];
fn dot3(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 軸 `a`（長さ 1）のまわりに `t` ラジアン回す行列
fn turn(a: V3, t: f32) -> [V3; 3] {
    let (s, c) = t.sin_cos();
    let d = 1.0 - c;
    [
        [c + a[0] * a[0] * d, a[0] * a[1] * d - a[2] * s, a[0] * a[2] * d + a[1] * s],
        [a[1] * a[0] * d + a[2] * s, c + a[1] * a[1] * d, a[1] * a[2] * d - a[0] * s],
        [a[2] * a[0] * d - a[1] * s, a[2] * a[1] * d + a[0] * s, c + a[2] * a[2] * d],
    ]
}

/// 画面の外で待つ見る人の位置（奥行きは画面から手前へ `f`）
#[derive(Clone, Copy)]
struct Eye {
    o: [f32; 2],
    f: f32,
}

/// 破片の置き方: 中心の位置（z は手前が負）と向き
#[derive(Clone, Copy)]
struct Pose {
    c: V3,
    r: [V3; 3],
}

impl Eye {
    fn show(&self, p: V3) -> [f32; 2] {
        let s = self.f / (self.f + p[2]).max(self.f * 0.05);
        [self.o[0] + (p[0] - self.o[0]) * s, self.o[1] + (p[1] - self.o[1]) * s]
    }
}

impl Pose {
    /// 破片の面の上の点（中心からの位置）
    fn at(&self, u: f32, v: f32) -> V3 {
        let r = &self.r;
        [self.c[0] + r[0][0] * u + r[0][1] * v, self.c[1] + r[1][0] * u + r[1][1] * v, self.c[2] + r[2][0] * u + r[2][1] * v]
    }

    /// 面の向き（回す前は手前向き）と、見る人のほうへの向きの内積
    fn facing(&self, e: &Eye) -> (V3, f32) {
        let n = [-self.r[0][2], -self.r[1][2], -self.r[2][2]];
        let v = [e.o[0] - self.c[0], e.o[1] - self.c[1], -e.f - self.c[2]];
        (n, dot3(n, v) / dot3(v, v).sqrt().max(1e-6))
    }

    /// 真横を向くと面が見えなくなるので、`axis` のまわりに少し余分に回す
    fn off_edge(mut self, axis: V3, e: &Eye) -> Pose {
        for _ in 0..6 {
            if self.facing(e).1.abs() >= 0.06 {
                break;
            }
            let (a, r) = (turn(axis, 0.03), self.r);
            self.r = std::array::from_fn(|i| std::array::from_fn(|j| a[i][0] * r[0][j] + a[i][1] * r[1][j] + a[i][2] * r[2][j]));
        }
        self
    }
}

/// 描くものの、形によらない値
#[derive(Clone, Copy)]
struct Look {
    kind: u32,
    shade: f32,
    gloss: f32,
    alpha: f32,
    loose: f32,
    clear: f32,
    band: [f32; 3],
    refr: [f32; 2],
    ramp: f32,
    jag: f32,
    /// ガラスの厚み
    thick: f32,
    /// 画面の上でずらす（影）
    shift: [f32; 2],
}

/// ひびの届いた距離（対角線の長さに対する割合）`r` を、VR では絵の端 `far` まで伸ばす（画面の中では同じ）
fn spread(r: f32, far: f32) -> f32 {
    if far <= 0.0 || r <= 0.6 { r } else { 0.6 + (r - 0.6) * ((far + 0.06 - 0.6) / 0.35).max(1.0) }
}

/// 形と置き方から、描くための値を作る。真横を向いていて見えないものは None
#[allow(clippy::too_many_arguments)]
fn place(p: &Piece, c: [f32; 2], pose: &Pose, eye: &Eye, look: &Look, time: f32, diag: f32, far: f32) -> Option<Shard> {
    let (r, f) = (&pose.r, eye.f as f64);
    // 元の位置 (u, v, 1) → 画面 (X, Y, 1) W。中心の位置を原点にしてから逆にする（桁落ちしないように）
    let w0 = 1.0 + pose.c[2] as f64 / f;
    if w0 < 0.05 {
        return None;
    }
    let (px, py) = ((pose.c[0] - eye.o[0]) as f64 / w0, (pose.c[1] - eye.o[1]) as f64 / w0);
    let (g, h) = (r[2][0] as f64 / f, r[2][1] as f64 / f);
    let (a, b) = (r[0][0] as f64 - px * g, r[0][1] as f64 - px * h);
    let (d, e) = (r[1][0] as f64 - py * g, r[1][1] as f64 - py * h);
    // [a b 0; d e 0; g h w0] の逆行列（右下を 1 に揃える）
    let det = a * e - b * d;
    if det.abs() < 1e-4 {
        return None;
    }
    let k = w0 / det;
    let inv = [e * k, -b * k, -d * k, a * k, (d * h - e * g) / det, (b * g - a * h) / det];
    let at = [(eye.o[0] as f64 + px) as f32 + look.shift[0], (eye.o[1] as f64 + py) as f32 + look.shift[1]];
    // 見えている面の裏へ `thick` だけ離れた面が、画面でどちらへずれて見えるか
    let (n, face) = pose.facing(eye);
    let back = if face >= 0.0 { -look.thick } else { look.thick };
    let area: f32 = {
        let m = p.v.len();
        (0..m).map(|i| p.v[i][0] * p.v[(i + 1) % m][1] - p.v[(i + 1) % m][0] * p.v[i][1]).sum()
    };
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let m = p.v.len();
    let mut edges = [NO_EDGE; EDGES];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for i in 0..m.min(EDGES) {
        let (s, t) = (p.v[i], p.v[(i + 1) % m]);
        let (ex, ey) = (t[0] - s[0], t[1] - s[1]);
        let l = (ex * ex + ey * ey).sqrt().max(1e-6);
        let (nx, ny) = (-ey / l * sign, ex / l * sign);
        let c0 = -(nx * (s[0] - c[0]) + ny * (s[1] - c[1]));
        let line = [nx as f64 * inv[0] + ny as f64 * inv[2] + c0 as f64 * inv[4], nx as f64 * inv[1] + ny as f64 * inv[3] + c0 as f64 * inv[5]];
        let len = (line[0] * line[0] + line[1] * line[1]).sqrt().max(1e-9);
        // 断面: 辺の真ん中で、裏の面の辺が外へはみ出して見える幅
        let mid = pose.at((s[0] + t[0]) * 0.5 - c[0], (s[1] + t[1]) * 0.5 - c[1]);
        let (q, qb) = (eye.show(mid), eye.show([mid[0] + n[0] * back, mid[1] + n[1] * back, mid[2] + n[2] * back]));
        let out = -((qb[0] - q[0]) as f64 * line[0] + (qb[1] - q[1]) as f64 * line[1]) / len;
        let wall = (out.max(0.0) as f32).min(look.thick * 4.0) * look.loose;
        let reach = spread(p.e[i].reach(time), far);
        edges[i] = Edge { line: [line[0] as f32, line[1] as f32, c0], k: edge_sign(nx, ny) / len as f32, n: [nx, ny], reach: if reach > 0.0 { reach * diag } else { -1.0 }, wall };
    }
    // 描く範囲: 頂点は、割れ口のゆらぎで、両側の辺が動いた先の交点まで動く。裏の面の頂点も入れる
    let shown = |v: [f32; 2]| {
        let q = pose.at(v[0] - c[0], v[1] - c[1]);
        let to = |q: V3| { let s = eye.show(q); [s[0] + look.shift[0] - at[0], s[1] + look.shift[1] - at[1]] };
        [to(q), to([q[0] + n[0] * back, q[1] + n[1] * back, q[2] + n[2] * back])]
    };
    let [q, qb] = shown(c);
    let (ox, oy) = (qb[0] - q[0], qb[1] - q[1]);
    let ol = (ox * ox + oy * oy).sqrt();
    let across = if ol > 1e-3 { [-oy / ol, ox / ol] } else { [1.0, 0.0] };
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for i in 0..m.min(EDGES) {
        let (e, g) = (&edges[(i + m - 1) % m], &edges[i]);
        let (se, sg) = (e.k.signum(), g.k.signum());
        let det = e.n[0] * g.n[1] - e.n[1] * g.n[0];
        let det = det.abs().max(0.02).copysign(det);
        let u = [(-se * g.n[1] + sg * e.n[1]) / det * look.jag, (-sg * e.n[0] + se * g.n[0]) / det * look.jag];
        for k in [-1.0, 1.0] {
            for q in &shown([p.v[i][0] + u[0] * k, p.v[i][1] + u[1] * k])[..if look.loose > 0.0 && look.thick > 0.0 { 2 } else { 1 }] {
                (x0, y0, x1, y1) = (x0.min(q[0]), y0.min(q[1]), x1.max(q[0]), y1.max(q[1]));
                let s = q[0] * across[0] + q[1] * across[1];
                (lo, hi) = (lo.min(s), hi.max(s));
            }
        }
    }
    let pad = look.ramp * if look.kind == kind::SHADOW { 0.5 } else { 1.0 } + 2.0;
    let bbox = [at[0] + x0 - pad, at[1] + y0 - pad, at[0] + x1 + pad, at[1] + y1 + pad];
    Some(Shard {
        kind: look.kind,
        at,
        inv: inv.map(|v| v as f32),
        center: c,
        count: m.min(EDGES) as u32,
        edges,
        bbox,
        shade: look.shade,
        gloss: look.gloss,
        alpha: look.alpha,
        loose: look.loose,
        clear: look.clear,
        band: look.band,
        refr: look.refr,
        ramp: look.ramp,
        jag: look.jag,
        side: [across[0], across[1], lo, hi],
    })
}

/// 1 つの破片の動き
struct Fly {
    /// はじける時刻
    t0: f32,
    v: V3,
    axis: V3,
    spin: f32,
    /// 落ちる速さ
    g: f32,
    /// VR では、画面の下の縁（ここ）を過ぎたら速くなって、絵の下の端まで落ちきる（0 なら、普通の動画）
    floor: f32,
}

/// 打った勢いが弱まる速さ
const DRAG: f32 = 3.2;

impl Fly {
    /// 時刻 `p` の置き方と、はじけてからの時間（0 なら、まだ板の中）
    fn pose(&self, c: [f32; 2], p: f32, eye: &Eye) -> (Pose, f32) {
        let t = ((p - self.t0) / (1.0 - BURST)).max(0.0);
        // はじめに勢いよく飛び出し、すぐに弱まって落ち始める
        let s = (1.0 - (-DRAG * t).exp()) / DRAG;
        let pos = [c[0] + self.v[0] * s, c[1] + self.v[1] * s + 0.5 * self.g * t * t, self.v[2] * s];
        let pos = if self.floor > 0.0 {
            // 見える高さで測って、下の縁を過ぎた分を速める
            let (y, z) = (eye.show(pos)[1], eye.f / (eye.f + pos[2]).max(eye.f * 0.05));
            let to = sink(y, self.floor.max(c[1]), self.floor * mix(0.5, 0.001, smooth(0.55, 0.96, p)));
            [pos[0], if to > y { eye.o[1] + (to - eye.o[1]) / z } else { pos[1] }, pos[2]]
        } else {
            pos
        };
        (Pose { c: pos, r: turn(self.axis, self.spin * (0.55 * t + 1.3 * s)) }, t)
    }

    /// 終わりまでに必ず絵の上の端 `top` を越えるように、足りなければ、見ている人のほうへ速く飛ばす（VR の画面の上の破片）
    fn leave_over(mut self, c: [f32; 2], rad: f32, top: f32, eye: &Eye) -> Fly {
        for _ in 0..24 {
            let (pose, _) = self.pose(c, 0.985, eye);
            let z = eye.f / (eye.f + pose.c[2]).max(eye.f * 0.05);
            // 影のずれとぼけの分も越えるまで
            if eye.show(pose.c)[1] + rad * z * 1.5 + eye.o[1] * 0.26 < top {
                break;
            }
            self.v[2] = self.v[2] * 1.12 - 0.05 * eye.f;
        }
        self
    }

    /// 終わりまでに必ず画面の下へ出るように、足りなければ速く落とす（`c` = 割れる前の中心、`rad` = 大きさ、`h` = 画面の高さ）
    fn leave(mut self, c: [f32; 2], rad: f32, h: f32, eye: &Eye) -> Fly {
        for _ in 0..24 {
            let (pose, _) = self.pose(c, 0.985, eye);
            let z = eye.f / (eye.f + pose.c[2]).max(eye.f * 0.05);
            if eye.show(pose.c)[1] - rad * z > h {
                break;
            }
            self.g *= 1.15;
        }
        self
    }
}

/// 高さ `y` が `from` を過ぎた分を、`k` に近づくほど遠くへ
fn sink(y: f32, from: f32, k: f32) -> f32 {
    let z = y - from;
    if z <= 0.0 { y } else { from + k * z / (k - z).max(k * 0.01) }
}

/// 進み具合 `p`（0→1）の割れ方。`area` は、場面を動かす画面と絵の全体
pub fn frame(p: f32, area: &Area) -> Frame {
    let (wf, hf) = (area.size[0] as f32, area.size[1] as f32);
    let all = area.bounds();
    let (list, at, more) = if area.wide { wide_pieces(wf, hf, all) } else { let (list, at) = pieces(wf, hf); (list, at, Vec::new()) };
    let diag = (wf * wf + hf * hf).sqrt();
    let (floor, reach) = if area.wide { (hf, far(at, all) / diag) } else { (0.0, 0.0) };
    let px = wf.min(hf) / 1080.0;
    let eye = Eye { o: [wf * 0.5, hf * 0.5], f: 1.3 * hf.max(wf * 0.6) };
    let thick = 11.0 * px;
    let mut out: Vec<(f32, Shard)> = Vec::new();
    let mut shadows: Vec<Shard> = Vec::new();
    let mut sparks: Vec<Shard> = Vec::new();
    // ひびが入った板の上を、光が左上から右下へ 1 回流れる
    let sweep = mix(-0.35, 1.25, smooth(0.05, BURST + 0.12, p));
    let crack = Crack { lag: 0.07, time: CRACK * 0.75 };
    // (番号, 形, 画面の外側なら、画面の上か)
    let pieces = list.iter().enumerate().map(|(i, q)| (i as u32, q, None)).chain(more.iter().enumerate().map(|(i, (q, over))| (3000 + i as u32, q, Some(*over))));
    for (s, q, side) in pieces {
        let c = q.center();
        let rad = q.v.iter().map(|v| ((v[0] - c[0]).powi(2) + (v[1] - c[1]).powi(2)).sqrt()).fold(1.0f32, f32::max);
        let (dx, dy) = (c[0] - at[0], c[1] - at[1]);
        let dl = (dx * dx + dy * dy).sqrt().max(1e-3);
        let (dir, d) = ([dx / dl, dy / dl], dl / diag);
        let mut fly = fly(s, rad, dir, d, hf, &eye);
        if let Some(over) = side {
            fly.v[2] = -eye.f * if over { 0.55 + 0.5 * rnd(59, s) } else { 0.30 * rnd(59, s) };
            fly.g *= if over { 0.22 } else { 1.0 };
        }
        // 画面の中の動きは普通の動画と同じに決めてから、`floor` を付ける
        let fly = if side == Some(true) { fly.leave_over(c, rad, all[1], &eye) } else { Fly { floor, ..fly.leave(c, rad, hf, &eye) } };
        let (pose, t) = fly.pose(c, p, &eye);
        let pose = pose.off_edge(fly.axis, &eye);
        let (n, face) = pose.facing(&eye);
        let loose = smooth(0.0, 0.035, t);
        // ひびが届いた所から、映り方が破片ごとにずれる
        let split = smooth(0.0, 0.1, spread(crack.reach(p), reach).max(0.0) - d);
        let (tx, ty) = (rnd(50, s) * 2.0 - 1.0, rnd(51, s) * 2.0 - 1.0);
        let tilt = (1.0 - face.abs()) * loose;
        let refr = [(tx * 5.0 * split + n[0] * 26.0 * loose) * px, (ty * 5.0 * split + n[1] * 26.0 * loose) * px];
        // 光に向くと明るく、背くと暗い。割れた板の中でも、わずかな傾きの差で明るさが違う
        let lit = n[0] * LIGHT[0] + n[1] * LIGHT[1];
        let shade = 1.0 + 0.075 * tx * split * (1.0 - loose) + loose * (0.3 * lit - 0.05) - if face < 0.0 { 0.1 * loose } else { 0.0 };
        // 面全体の映り込み: 斜めから見るほど強い。光の向きにちょうど向いた瞬間に光る
        let half = [n[0] + LIGHT[0] * 0.42, n[1] + LIGHT[1] * 0.42];
        let hit = (1.0 - (half[0] * half[0] + half[1] * half[1]) * 4.5).max(0.0);
        let gloss = loose * (0.09 + 0.2 * tilt.powi(3) + 0.5 * hit * hit * (0.4 + 0.6 * rnd(52, s)));
        // 光の筋: 離れる前は画面全体を流れ、離れたあとは回るのに合わせて面を流れる
        let g = ((c[0] * -LIGHT[0] / wf + c[1] * -LIGHT[1] / hf) / (LIGHT[0].abs() + LIGHT[1].abs()) + 0.09 * tx) - sweep;
        let still = [-g * diag * 0.8, 0.05 * diag, 0.34 * split * (1.0 - loose * 2.0)];
        let roll = [(n[0] * 2.4 + n[1] * 1.7 + rnd(53, s) * 6.0).sin() * rad * 1.5, 0.2 * rad + 3.0 * px, 0.5 * (loose * 2.0 - 1.0)];
        let band = if loose < 0.5 { still } else { roll };
        // 速さ（前のコマとの差）の分だけ輪郭をぶれさせる
        let (now, was) = (eye.show(pose.c), eye.show(fly.pose(c, p - 0.004, &eye).0.c));
        let speed = ((now[0] - was[0]).powi(2) + (now[1] - was[1]).powi(2)).sqrt();
        // 見る人に近いものも、少しぼける
        let ramp = 1.0 + (speed * 0.35).min(14.0 * px) + (-pose.c[2] / eye.f - 0.3).max(0.0) * 26.0 * px;
        let clear = 0.12 * loose + 0.4 * smooth(0.08, 0.7, t);
        // 画面の縁に掛かる破片は、外側へ続く形で描く（動きは、画面の中の分だけの破片と同じ）
        let whole = q.out.as_ref().map(|p| Piece::clone(p).trim());
        let q = whole.as_ref().unwrap_or(q);
        let look = Look { kind: kind::PIECE, shade, gloss, alpha: 1.0, loose, clear, band, refr, ramp, jag: 4.8 * px, thick, shift: [0.0; 2] };
        if let Some(x) = place(q, c, &pose, &eye, &look, p, diag, reach) {
            out.push((pose.c[2], x));
        }
        if loose > 0.0 {
            // 影: 板から離れるほど遠くに、ぼけて落ちる
            let gap = (34.0 + 90.0 * smooth(0.0, 0.3, t)) * px - pose.c[2] * 0.08;
            let blur = gap * 0.6;
            let look = Look { kind: kind::SHADOW, alpha: 0.18 * loose * (1.0 - 0.7 * smooth(0.05, 0.5, t)), shift: [-LIGHT[0] * gap, -LIGHT[1] * gap], ramp: blur, jag: 0.0, thick: 0.0, ..look };
            shadows.extend(place(q, c, &pose, &eye, &look, p, diag, reach));
            // きらめき: 光に向いた瞬間に、角が光る
            let v = q.v[(rnd(54, s) * q.v.len() as f32) as usize % q.v.len()];
            let pop = smooth(0.0, 0.03, t) * (1.0 - smooth(0.03, 0.13, t)) * if rnd(58, s) < 0.45 { 1.0 } else { 0.0 };
            let tw = ((fly.spin * t * 1.1 + rnd(55, s) * 6.3).sin().max(0.0).powi(10) * loose * if rnd(56, s) < 0.75 { 1.0 } else { 0.0 }).max(pop);
            if tw > 0.02 {
                let e = eye.show(pose.at(v[0] - c[0], v[1] - c[1]));
                let r = (30.0 + 46.0 * rnd(57, s).powi(2)) * px * (0.5 + 0.5 * tw);
                sparks.push(spark(e, r, tw * 0.95, [mix(v[0], c[0], 0.1), mix(v[1], c[1], 0.1)]));
            }
        }
    }
    chips(p, &list, at, diag, px, hf, floor, &eye, &mut out, &mut sparks);
    // 奥のものから順に重ねる
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    let inside = |b: &[f32; 4]| b[2] > all[0] && b[3] > all[1] && b[0] < all[2] && b[1] < all[3];
    let mut shards: Vec<Shard> = shadows.into_iter().chain(out.into_iter().map(|x| x.1)).chain(sparks).filter(|s| inside(&s.bbox) && s.alpha > 0.003).collect();
    // ここから先は、絵の全体の画素で
    let [ox, oy] = area.at;
    if area.wide {
        // 絵の端まで飛びきらなかったわずかな破片は、終わりのコマの前に消す
        let tail = 1.0 - smooth(0.95, 0.99, p);
        shards.retain(|s| s.alpha * tail > 0.003);
        for s in &mut shards {
            s.alpha *= tail;
            s.at = [s.at[0] + ox, s.at[1] + oy];
            s.center = [s.center[0] + ox, s.center[1] + oy];
            if s.kind == kind::SPARK {
                // 透明かどうかを見る所。絵の端では、絵の中へ
                s.center = [s.center[0].clamp(1.0, area.all[0] as f32 - 1.0), s.center[1].clamp(1.0, area.all[1] as f32 - 1.0)];
            }
            s.bbox = [s.bbox[0] + ox, s.bbox[1] + oy, s.bbox[2] + ox, s.bbox[3] + oy];
        }
    }
    let flash = smooth(0.0, 0.012, p) * (-p / 0.05).exp() * 1.15;
    Frame { shards, impact: [at[0] + ox, at[1] + oy], px, diag, flash, wave: [diag * 0.95 * (p / 0.17).powf(0.8), 11.0 * px * smooth(0.0, 0.01, p) * (1.0 - smooth(0.06, 0.17, p))], size: area.all.map(|v| v as f32), off: area.at }
}

/// 破片の飛び方を決める
fn fly(s: u32, rad: f32, dir: [f32; 2], d: f32, h: f32, eye: &Eye) -> Fly {
    let near = (-d * 4.5).exp();
    // 打った点に近いものから
    let t0 = BURST + 0.17 * (d / 0.6).min(1.2) + 0.055 * rnd(60, s) * (0.3 + d * 2.0).min(1.0);
    let vr = h * (1.5 * near + 0.42) * (0.7 + 0.6 * rnd(61, s));
    let mut v = [dir[0] * vr, dir[1] * vr - h * 0.75 * near * rnd(63, s), -eye.f * (1.35 * near * (0.35 + 0.8 * rnd(64, s)) + 0.12 * rnd(65, s))];
    // ときどき、見ている人のほうへまっすぐ飛んでくる
    let hero = rad > 0.03 * h && rad < 0.14 * h && d < 0.24 && rnd(62, s) < 0.24;
    if hero {
        v = [v[0] * 0.55, v[1] * 0.55 - h * 0.5, -eye.f * (1.75 + 0.5 * rnd(64, s))];
    }
    // 内側が持ち上がる向きに、少しばらつかせて回る
    let a = [-dir[1] + 0.8 * (rnd(66, s) - 0.5), dir[0] + 0.8 * (rnd(67, s) - 0.5), 1.5 * (rnd(68, s) - 0.5)];
    let l = dot3(a, a).sqrt().max(1e-3);
    let size = (0.13 * h / rad).clamp(0.75, 1.9);
    let spin = (2.2 + 3.6 * rnd(69, s)) * (0.6 + 1.1 * near) * size * if rnd(70, s) < 0.22 { -1.0 } else { 1.0 };
    let spin = if hero { spin.signum() * (5.5 + 3.0 * rnd(69, s)) } else { spin };
    Fly { t0, v, axis: [a[0] / l, a[1] / l, a[2] / l], spin, g: h * (2.7 + 0.9 * rnd(71, s)), floor: 0.0 }
}

/// きらめき 1 つ（`from` は、元の絵のどこが透明なら出さないか）
fn spark(at: [f32; 2], r: f32, alpha: f32, from: [f32; 2]) -> Shard {
    Shard {
        kind: kind::SPARK,
        at,
        inv: [1.0 / r, 0.0, 0.0, 1.0 / r, 0.0, 0.0],
        center: from,
        count: 0,
        edges: [NO_EDGE; EDGES],
        bbox: [at[0] - r - 1.0, at[1] - r - 1.0, at[0] + r + 1.0, at[1] + r + 1.0],
        shade: 1.0,
        gloss: 0.0,
        alpha,
        loose: 1.0,
        clear: 0.0,
        band: [0.0, 1.0, 0.0],
        refr: [0.0; 2],
        ramp: 1.0,
        jag: 0.0,
        side: [0.0; 4],
    }
}

/// ひびの近くから飛び散る、細かい破片と粉
#[allow(clippy::too_many_arguments)]
fn chips(p: f32, list: &[Piece], at: [f32; 2], diag: f32, px: f32, h: f32, floor: f32, eye: &Eye, out: &mut Vec<(f32, Shard)>, sparks: &mut Vec<Shard>) {
    const CHIPS: u32 = 120;
    const DUST: u32 = 70;
    for i in 0..CHIPS + DUST {
        let s = 1000 + i;
        let dust = i >= CHIPS;
        // 出る所: 打った点に近い破片の角
        let k = (rnd(80, s).powf(1.7) * list.len() as f32) as usize % list.len();
        let q = &list[(k * 37 + i as usize * 11) % list.len()];
        let v = q.v[(rnd(81, s) * q.v.len() as f32) as usize % q.v.len()];
        let (m0, m1) = (eye.o[0] * 2.0, eye.o[1] * 2.0);
        let c = [mix(v[0], q.center()[0], 0.04).clamp(8.0 * px, m0 - 8.0 * px), mix(v[1], q.center()[1], 0.04).clamp(8.0 * px, m1 - 8.0 * px)];
        let (dx, dy) = (c[0] - at[0], c[1] - at[1]);
        let dl = (dx * dx + dy * dy).sqrt();
        let d = dl / diag;
        if d > 0.42 {
            continue;
        }
        let th = rnd(82, s) * std::f32::consts::TAU;
        let dir = if dl < 20.0 * px { [th.cos(), th.sin()] } else { [dx / dl + 0.7 * th.cos(), dy / dl + 0.7 * th.sin()] };
        let r = if dust { 3.0 } else { 5.0 + 17.0 * rnd(83, s).powi(2) } * px;
        let mut f = fly(s, r, dir, d, h, eye);
        f.t0 = BURST + 0.13 * (d / 0.6) + 0.02 * rnd(84, s);
        f.v = [f.v[0] * (1.0 + 1.4 * rnd(85, s)), f.v[1] * (1.0 + 1.1 * rnd(86, s)) - 0.35 * h * rnd(87, s), f.v[2] * (0.5 + 1.1 * rnd(88, s))];
        f.spin *= 1.6;
        let f = Fly { floor, ..f.leave(c, 2.0 * r, h, eye) };
        let (pose, t) = f.pose(c, p, eye);
        if t <= 0.0 {
            continue;
        }
        let show = smooth(0.0, 0.02, t);
        if dust {
            let tw = (0.35 + 0.65 * (t * (26.0 + 22.0 * rnd(89, s)) + rnd(90, s) * 6.3).sin().max(0.0).powi(3)) * show * (1.0 - smooth(0.35, 0.8, t));
            sparks.push(spark(eye.show(pose.c), (6.0 + 13.0 * rnd(91, s)) * px * (0.6 + 0.4 * tw), tw * 0.9, c));
            continue;
        }
        let pose = pose.off_edge(f.axis, eye);
        let a0 = rnd(92, s) * std::f32::consts::TAU;
        let tip = |k: f32, l: f32| [c[0] + r * l * (a0 + k).cos(), c[1] + r * l * (a0 + k).sin()];
        let tri = Piece { v: vec![tip(0.0, 1.35), tip(1.9 + 0.5 * rnd(93, s), 0.9), tip(3.9 + 0.7 * rnd(94, s), 0.8)], e: vec![BORDER; 3], out: None };
        let (n, _) = pose.facing(eye);
        let lit = n[0] * LIGHT[0] + n[1] * LIGHT[1];
        let hit = (f.spin * t * 1.3 + rnd(95, s) * 6.0).sin().max(0.0).powi(5);
        let (now, was) = (eye.show(pose.c), eye.show(f.pose(c, p - 0.004, eye).0.c));
        let speed = ((now[0] - was[0]).powi(2) + (now[1] - was[1]).powi(2)).sqrt();
        let look = Look { kind: kind::PIECE, shade: 1.05 + 0.4 * lit, gloss: 0.16 + 0.7 * hit, alpha: show, loose: 1.0, clear: 0.3, band: [0.0, 1.0, 0.0], refr: [0.0; 2], ramp: 1.0 + (speed * 0.2).min(3.0 * px), jag: 0.0, thick: 3.0 * px, shift: [0.0; 2] };
        if let Some(x) = place(&tri, c, &pose, eye, &look, p, diag, 0.0) {
            out.push((pose.c[2], x));
        }
    }
}

/// 塗る色（SDR の sRGB の値を、タイムラインの色に直したもの）
#[derive(Clone, Copy, Debug)]
pub struct Paint {
    /// 光・ひびの明るい側
    pub white: V3,
    /// ガラスの断面の、暗い所と明るい所（厚みのある板ガラスの青緑）
    pub deep: V3,
    pub rim: V3,
}

impl Paint {
    pub fn of(t: crate::hdr::Target) -> Paint {
        let tone = crate::decor::Tone::of(t);
        Paint { white: tone.rgb([0.95, 0.985, 1.0]), deep: tone.rgb([0.05, 0.25, 0.27]), rim: tone.rgb([0.72, 0.97, 0.92]) }
    }
}

/// 1 画素（GPU の `fs_shard` と同じ式）。`sample` は元の位置 (x, y) の色（プリマルチプライド）。返すのはプリマルチプライドの色（over で重ねる）
#[inline]
pub fn shade_px(f: &Frame, s: &Shard, paint: &Paint, px: f32, py: f32, sample: impl Fn(f32, f32) -> [f32; 4]) -> Option<[f32; 4]> {
    let (dx, dy) = (px - s.at[0], py - s.at[1]);
    if s.kind == kind::SPARK {
        // 4 方向にのびる光と、まわりのにじみ
        let (u, v) = ((dx * s.inv[0]).abs(), (dy * s.inv[3]).abs());
        let r = (u * u + v * v).sqrt();
        if r >= 1.0 {
            return None;
        }
        let fall = (1.0 - r) * (1.0 - r);
        let a = ((0.012 / (u * v * 6.0 + 0.012)) * fall + (1.0 - smooth(0.0, 0.16, r)) + 0.22 * fall * fall).min(1.0) * s.alpha * sample(s.center[0], s.center[1])[3];
        return (a > 0.0).then_some([paint.white[0] * a, paint.white[1] * a, paint.white[2] * a, a]);
    }
    let q = 1.0 + s.inv[4] * dx + s.inv[5] * dy;
    if q <= 0.02 {
        return None;
    }
    let x = s.center[0] + (s.inv[0] * dx + s.inv[1] * dy) / q;
    let y = s.center[1] + (s.inv[2] * dx + s.inv[3] * dy) / q;
    let (ix, iy) = (x - f.impact[0], y - f.impact[1]);
    let r = (ix * ix + iy * iy).sqrt();
    let shadow = s.kind == kind::SHADOW;
    // 割れ口の模様の位置
    let (gx, gy) = (x - f.off[0], y - f.off[1]);
    let j = if s.jag > 0.0 { jag(gx, gy, 1.0 / f.px, r) * s.jag } else { 0.0 };
    // 輪郭: 割れる前は隣の破片とすき間ができないよう外へ広げ、離れたら輪郭の真ん中に合わせる
    let lap = if shadow { 0.5 } else { 1.0 - 0.5 * s.loose };
    let (mut front, mut hull, mut dmin, mut near) = (f32::MAX, f32::MAX, f32::MAX, 0usize);
    let (mut light, mut dark, mut frost) = (0.0f32, 0.0f32, 0.0f32);
    // 割れ口に沿った太さのむら
    let vary = 0.5 + 0.5 * tri((gx * 0.011 - gy * 0.007) / f.px) * tri((gx * 0.004 + gy * 0.013) / f.px + 0.3);
    for (i, e) in s.edges.iter().take(s.count as usize).enumerate() {
        let k = e.k.abs();
        // 画面の端の辺は、まっすぐのまま
        let d = (e.line[0] * dx + e.line[1] * dy + e.line[2]) / q + if e.reach < 0.0 { 0.0 } else if e.k < 0.0 { -j } else { j };
        let ds = d * q * k;
        front = front.min(ds);
        hull = hull.min(ds + e.wall);
        if d < dmin {
            (dmin, near) = (d, i);
        }
        if shadow {
            continue;
        }
        // ひび: 光に向いた側は明るく、反対の側は暗く（段差に見える）。白く曇った割れ口の帯
        let vis = s.loose.max(if e.reach < 0.0 { 0.0 } else { ((e.reach - r) / (0.035 * f.diag)).clamp(0.0, 1.0) });
        if vis > 0.0 && ds < 16.0 * f.px {
            let lf = (e.line[0] * LIGHT[0] + e.line[1] * LIGHT[1]) * k;
            let line = (1.0 - smooth(0.3, (1.7 + 1.7 * vary) * f.px + 0.4, ds)) * vis;
            light = light.max(line * (0.26 - 0.6 * lf.min(0.0) + 0.14 * vary));
            dark = dark.max((1.0 - smooth(0.0, 1.5 * f.px + 0.7, ds)) * vis * (0.3 + 0.4 * lf.max(0.0)));
            frost = frost.max((1.0 - smooth(0.0, (3.0 + 12.0 * vary) * f.px, ds)) * vis * (0.2 - 0.1 * lf));
        }
    }
    let across = dx * s.side[0] + dy * s.side[1];
    hull = hull.min(across - s.side[2]).min(s.side[3] - across);
    let cover = |d: f32| (d / s.ramp + lap).clamp(0.0, 1.0);
    let cov = cover(hull) * s.alpha;
    if cov <= 0.0 {
        return None;
    }
    let clamp = |x: f32, y: f32| sample(x.clamp(0.5, f.size[0] - 0.5), y.clamp(0.5, f.size[1] - 0.5));
    if shadow {
        let c = cover(hull);
        let a = c * c * (3.0 - 2.0 * c) * s.alpha * clamp(x, y)[3];
        return (a > 0.0).then_some([0.0, 0.0, 0.0, a]);
    }
    // 縁は斜めに落ちているので、内側の絵が縁に寄って見える（色ごとに曲がり方が違う）
    let e = &s.edges[near];
    let bevel = (1.0 - smooth(0.0, (9.0 + 9.0 * s.loose) * f.px, dmin.max(0.0))) * if e.reach < 0.0 { s.loose } else { s.loose.max(((e.reach - r) / (0.035 * f.diag)).clamp(0.0, 1.0)) };
    let bend = bevel * bevel * (5.0 + 9.0 * s.loose) * f.px + (-dmin).max(0.0);
    // 打った所から広がる波
    let w = (r - f.wave[0]) / (0.05 * f.diag);
    let push = f.wave[1] * (1.0 - w * w).max(0.0) * (1.0 - s.loose) / r.max(1.0);
    let (ox, oy) = (x + s.refr[0] - ix * push, y + s.refr[1] - iy * push);
    let mut c = clamp(ox + e.n[0] * bend, oy + e.n[1] * bend);
    if bevel > 0.02 {
        c[0] = clamp(ox + e.n[0] * bend * 0.55, oy + e.n[1] * bend * 0.55)[0];
        c[2] = clamp(ox + e.n[0] * bend * 1.5, oy + e.n[1] * bend * 1.5)[2];
    }
    let a = c[3];
    if a <= 0.0 {
        return None;
    }
    // 打った所の光
    let g = r / (0.11 * f.diag);
    let flash = f.flash * (1.0 / (1.0 + g * g * g) - 0.02).max(0.0) * (1.0 - s.loose);
    // 打った点のまわりは、細かく砕けて白い
    let crush = (1.0 - smooth(0.0, 0.034 * f.diag, r)) * smooth(0.0, 0.03, f.wave[0] / f.diag) * (0.25 + 0.5 * vary);
    let along = (x - s.center[0]) * -LIGHT[0] + (y - s.center[1]) * -LIGHT[1];
    let band = (1.0 - smooth(0.0, s.band[1], (along - s.band[0]).abs())) * s.band[2];
    let sheen = (s.gloss * (1.0 - along / (s.band[1] * 5.0)).clamp(0.2, 1.8)).min(1.0);
    let veil = 1.0 - (1.0 - sheen) * (1.0 - band) * (1.0 - frost) * (1.0 - crush) * (1.0 - flash.min(1.0)) * (1.0 - light);
    let face = (cover(front) / cover(hull).max(1e-4)).min(1.0);
    // 断面: 光の向きと、割れ口の筋で明るさが変わる
    let lf = (e.line[0] * LIGHT[0] + e.line[1] * LIGHT[1]) * e.k.abs();
    let grain = 0.5 + 0.5 * tri((gx * e.n[1] - gy * e.n[0]) * 0.021 / f.px) * tri((gx * e.n[1] - gy * e.n[0]) * 0.008 / f.px + 0.4);
    let edge = (0.42 - 0.4 * lf + 0.34 * grain).clamp(0.0, 1.0);
    let keep = 1.0 - s.clear * (1.0 - veil);
    let mut o = [0.0f32; 4];
    for k in 0..3 {
        let v = (c[k] * s.shade).min(a) * (1.0 - dark);
        let v = v * keep * (1.0 - veil) + a * veil * paint.white[k];
        let side = (paint.deep[k] + (paint.rim[k] - paint.deep[k]) * edge) * a * 0.82 + c[k] * 0.18;
        o[k] = (v * face + side * (1.0 - face)) * cov;
    }
    // 薄くなった分は、後ろの映像が透ける
    let solid = keep * (1.0 - veil) + veil;
    o[3] = a * (solid * face + (1.0 - face)) * cov;
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Paint = Paint { white: [1.0; 3], deep: [0.0; 3], rim: [1.0; 3] };

    /// 割れる前は元の絵のまま画面をすき間なく覆い、最後は何も残らない
    #[test]
    fn covers_then_vanishes() {
        for (w, h) in [(320u32, 180u32), (180, 320), (240, 240)] {
            let pic = |x: f32, y: f32| [x / 400.0, y / 400.0, 0.3, 1.0];
            let f = frame(0.0, &Area::whole(w, h));
            assert!(f.shards.len() > 60, "{}", f.shards.len());
            for y in (0..h).step_by(3) {
                for x in (0..w).step_by(3) {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let o = f.shards.iter().filter_map(|s| shade_px(&f, s, &PLAIN, px, py, pic)).fold([0.0f32; 4], |o, c| std::array::from_fn(|k| c[k] + o[k] * (1.0 - c[3])));
                    let want = pic(px, py);
                    assert!((0..4).all(|k| (o[k] - want[k]).abs() < 0.002), "({x}, {y}): {o:?} {want:?}");
                }
            }
            assert!(frame(1.0, &Area::whole(w, h)).shards.is_empty(), "{w}x{h}: {}", frame(1.0, &Area::whole(w, h)).shards.len());
            // 途中では破片が下へ動いている
            assert!(frame(0.6, &Area::whole(w, h)).shards.iter().any(|s| s.kind == kind::PIECE && s.at[1] > h as f32 * 0.6));
        }
    }

    /// VR の画面の外側も: 割れる前は元の絵のまま隙間なく覆い、終わりの 1 コマには何も残らない。画面の中の破片は、普通の動画と同じ形と動き
    /// （縁に掛かるものは、外側へ続く）
    #[test]
    fn covers_then_vanishes_in_vr() {
        let pic = |x: f32, y: f32| [x.max(0.0) / 1000.0, y.max(0.0) / 1000.0, 0.3, 1.0];
        for a in crate::wide::tests::vr_areas() {
            let [w, h] = a.all;
            let lay = |f: &Frame, px: f32, py: f32| f.shards.iter().filter(|s| px >= s.bbox[0] && px <= s.bbox[2] && py >= s.bbox[1] && py <= s.bbox[3]).filter_map(|s| shade_px(f, s, &PLAIN, px, py, pic)).fold([0.0f32; 4], |o, c| std::array::from_fn(|k| c[k] + o[k] * (1.0 - c[3])));
            let f = frame(0.0, &a);
            assert!(f.shards.len() > 150, "{}", f.shards.len());
            for (px, py) in (0..h).step_by(2).flat_map(|y| (0..w).step_by(2).map(move |x| (x as f32 + 0.5, y as f32 + 0.5))) {
                let (o, want) = (lay(&f, px, py), pic(px, py));
                assert!((0..4).all(|k| (o[k] - want[k]).abs() < 0.003), "{a:?} ({px}, {py}): {o:?} {want:?}");
            }
            let end = frame(119.0 / 120.0, &a);
            let left = (0..h).flat_map(|y| (0..w).map(move |x| (x as f32 + 0.5, y as f32 + 0.5))).map(|(x, y)| lay(&end, x, y)[3]).fold(0.0, f32::max);
            assert!(left < 0.06 && frame(1.0, &a).shards.is_empty(), "{a:?}: 終わりに残る {left}");
            // 画面の中の破片: 縁に掛からないものは、位置も形も普通の動画のまま
            let small = Area::whole(a.size[0], a.size[1]);
            for p in [0.1f32, 0.3, 0.6] {
                let (f, g) = (frame(p, &a), frame(p, &small));
                let near = |u: f32, v: f32| (u - v).abs() < 0.02;
                let same = g.shards.iter().filter(|s| f.shards.iter().any(|t| t.kind == s.kind && near(t.at[0] - a.at[0], s.at[0]) && near(t.at[1] - a.at[1], s.at[1]) && (0..4).all(|k| near(t.bbox[k] - a.at[k % 2], s.bbox[k])))).count();
                assert!(same * 10 > g.shards.len() * 6, "{a:?} {p}: 同じ破片は {same} / {}", g.shards.len());
            }
        }
    }

    /// 向かい合う辺の符号は逆（隣の破片と割れ口が一致する）
    #[test]
    fn shared_edges_agree() {
        assert_eq!(edge_sign(0.6, 0.8), -edge_sign(-0.6, -0.8));
        assert_eq!(edge_sign(0.0, 1.0), -edge_sign(0.0, -1.0));
        assert!(jag(100.0, 50.0, 1.0, 500.0).abs() <= 1.0);
    }

    /// 破片の形は、画面をちょうど覆う（面積の合計が同じ）。辺の数は上限まで
    #[test]
    fn pieces_tile_the_screen() {
        for (w, h) in [(1920.0f32, 1080.0f32), (1080.0, 1920.0), (1000.0, 1000.0), (3440.0, 1440.0)] {
            let (list, _) = pieces(w, h);
            let sum: f32 = list.iter().map(|p| p.area()).sum();
            assert!((sum / (w * h) - 1.0).abs() < 1e-3, "{w}x{h}: {}", sum / (w * h));
            assert!(list.iter().all(|p| p.v.len() <= EDGES && p.v.len() == p.e.len()), "{w}x{h}");
            assert!((80..260).contains(&list.len()), "{w}x{h}: {}", list.len());
        }
    }
}

//! アニメーションの座標・線・色の値と、ファイルに書く形。
//!
//! - 手描きの線の点（`Points`）は、ファイルでは差を詰めた文字列、AI とほかの人に渡すファイルでは数の並び（どちらも読む）
//! - 図形の輪郭（`PathData`）は SVG の `d` と同じ書き方。どの命令も読み、M・L・Q・C・Z に直して持つ

use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ops::Deref;

/// 座標の上限（これより遠いと、点の刻みを保てない）
pub const LIMIT: f64 = 100_000.0;
/// 点の座標の刻み（1/100）と、太さの割合の刻み（1/1000）
const XY: f64 = 100.0;
const W: f64 = 1000.0;

/// 2 次元の変形 [a, b, c, d, e, f]（SVG・Canvas と同じ並び）: x' = a x + c y + e、y' = b x + d y + f
pub type Mat = [f64; 6];
pub const IDENTITY: Mat = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `n` を掛けてから `m` を掛ける
pub fn mul(m: &Mat, n: &Mat) -> Mat {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

pub fn apply(m: &Mat, p: [f64; 2]) -> [f64; 2] {
    [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]]
}

/// 逆の変形（つぶれていれば None）
pub fn invert(m: &Mat) -> Option<Mat> {
    let det = m[0] * m[3] - m[1] * m[2];
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

fn snap(v: f64, k: f64) -> f32 {
    ((v.clamp(-LIMIT, LIMIT) * k).round() / k) as f32
}

/// 数を短く書く（小数 2 桁まで。余分な 0 は書かない）
fn short(v: f32, out: &mut String) {
    use std::fmt::Write;
    let n = (v as f64 * XY).round() as i64;
    let (sign, n) = (if n < 0 { "-" } else { "" }, n.unsigned_abs());
    let _ = match (n / 100, n % 100) {
        (i, 0) => write!(out, "{sign}{i}"),
        (i, f) if f % 10 == 0 => write!(out, "{sign}{i}.{}", f / 10),
        (i, f) => write!(out, "{sign}{i}.{f:02}"),
    };
}

/// 手描きの線の点 [x, y, 太さの割合] の並び。座標は 0.01、太さは 0.001 の刻みに丸めて持つ（ファイルと行き来しても変わらない）
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Points(Vec<[f32; 3]>);

impl Points {
    pub fn new(v: impl IntoIterator<Item = [f64; 3]>) -> Points {
        Points(v.into_iter().map(|p| [snap(p[0], XY), snap(p[1], XY), snap(p[2].max(0.0), W)]).collect())
    }

    /// 補間の途中の点（丸めない）
    pub(super) fn raw(v: Vec<[f32; 3]>) -> Points {
        Points(v)
    }

    /// ファイルに書く形: 点ごとの x・y（1/100）・太さ（1/1000）を、前の点との差にして、1 つの数を 1 文字 6 ビットの文字で書く
    /// （ソースマップの VLQ と同じ。下の桁から 5 ビットずつ、続きがあれば 32 を足す。符号は一番下のビット）
    pub fn packed(&self) -> String {
        let mut out = String::with_capacity(self.0.len() * 7);
        let mut last = [0i64; 3];
        for p in &self.0 {
            let now = [(p[0] as f64 * XY).round() as i64, (p[1] as f64 * XY).round() as i64, (p[2] as f64 * W).round() as i64];
            for k in 0..3 {
                put_vlq(&mut out, now[k] - last[k]);
            }
            last = now;
        }
        out
    }

    pub fn unpack(s: &str) -> Option<Points> {
        let mut it = s.bytes();
        let mut out = Vec::with_capacity(s.len() / 6);
        let mut now = [0i64; 3];
        loop {
            for (k, v) in now.iter_mut().enumerate() {
                match get_vlq(&mut it) {
                    Some(d) => *v = v.checked_add(d?)?,
                    None if k == 0 => return Some(Points::new(out)),
                    None => return None,
                }
            }
            out.push([now[0] as f64 / XY, now[1] as f64 / XY, now[2] as f64 / W]);
        }
    }

    /// 読める形: x, y, 太さ, x, y, 太さ, …
    pub fn flat(&self) -> Vec<serde_json::Value> {
        self.0.iter().flat_map(|p| [(p[0], XY), (p[1], XY), (p[2], W)]).map(|(v, k)| super::num_value((v as f64 * k).round() / k)).collect()
    }
}

impl Deref for Points {
    type Target = [[f32; 3]];
    fn deref(&self) -> &[[f32; 3]] {
        &self.0
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn put_vlq(out: &mut String, v: i64) {
    let mut n = (v.unsigned_abs() << 1) | (v < 0) as u64;
    loop {
        let d = (n & 31) as usize;
        n >>= 5;
        out.push(B64[d | if n > 0 { 32 } else { 0 }] as char);
        if n == 0 {
            return;
        }
    }
}

/// 次の数。終わりなら None、読めない文字なら Some(None)
fn get_vlq(it: &mut std::str::Bytes) -> Option<Option<i64>> {
    let (mut n, mut shift) = (0u64, 0u32);
    let mut first = true;
    loop {
        let Some(b) = it.next() else { return if first { None } else { Some(None) } };
        first = false;
        let d = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Some(None),
        } as u64;
        if shift > 50 {
            return Some(None);
        }
        n |= (d & 31) << shift;
        shift += 5;
        if d & 32 == 0 {
            let v = (n >> 1) as i64;
            return Some(Some(if n & 1 == 1 { -v } else { v }));
        }
    }
}

impl Serialize for Points {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.packed())
    }
}

impl<'de> Deserialize<'de> for Points {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        /// 数か、[x, y, 太さ]
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum One {
            N(f64),
            P(Vec<f64>),
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Points;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str(tr!("points は [x, y, 太さ, x, y, 太さ, …] の数の並び"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Points, E> {
                Points::unpack(v).ok_or_else(|| E::custom(tr!("points の文字列を読めません (数の並び [x, y, 太さ, …] で書いてください)")))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Points, A::Error> {
                let (mut out, mut flat) = (Vec::new(), Vec::new());
                while let Some(x) = a.next_element::<One>()? {
                    match x {
                        One::N(v) => flat.push(v),
                        One::P(p) if p.len() == 2 => out.push([p[0], p[1], 1.0]),
                        One::P(p) if p.len() == 3 => out.push([p[0], p[1], p[2]]),
                        One::P(p) => return Err(de::Error::custom(tf!("points の 1 つの点に、数が {} 個あります ([x, y, 太さ] で書いてください)", p.len()))),
                    }
                }
                if !flat.is_empty() && (!out.is_empty() || flat.len() % 3 != 0) {
                    return Err(de::Error::custom(tf!("points の数が {} 個あります (x, y, 太さ の 3 つずつで書いてください)", flat.len())));
                }
                out.extend(flat.chunks_exact(3).map(|p| [p[0], p[1], p[2]]));
                Ok(Points::new(out))
            }
        }
        d.deserialize_any(V)
    }
}

/// 色（"#RRGGBB" か "#RRGGBBAA"。"#RGB"・"#RGBA" も読む）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba(pub [u8; 4]);

impl Default for Rgba {
    fn default() -> Self {
        Rgba([0, 0, 0, 255])
    }
}

impl std::str::FromStr for Rgba {
    type Err = ();
    fn from_str(s: &str) -> Result<Rgba, ()> {
        let h = s.trim().strip_prefix('#').ok_or(())?;
        let d: Vec<u8> = h.chars().map(|c| c.to_digit(16).map(|v| v as u8)).collect::<Option<_>>().ok_or(())?;
        let two = |i: usize| d[i] * 16 + d[i + 1];
        Ok(Rgba(match d.len() {
            3 => [d[0] * 17, d[1] * 17, d[2] * 17, 255],
            4 => [d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17],
            6 => [two(0), two(2), two(4), 255],
            8 => [two(0), two(2), two(4), two(6)],
            _ => return Err(()),
        }))
    }
}

impl std::fmt::Display for Rgba {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b, a] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")?;
        if a < 255 { write!(f, "{a:02x}") } else { Ok(()) }
    }
}

impl Rgba {
    pub fn mix(self, to: Rgba, t: f64) -> Rgba {
        Rgba(std::array::from_fn(|i| (self.0[i] as f64 + (to.0[i] as f64 - self.0[i] as f64) * t).round().clamp(0.0, 255.0) as u8))
    }
}

impl Serialize for Rgba {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(|_| de::Error::custom(tf!("色 {s} を読めません (#RRGGBB か #RRGGBBAA で書いてください)")))
    }
}

/// 図形の輪郭の 1 つの命令（座標はその図形の中の座標）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move([f32; 2]),
    Line([f32; 2]),
    /// 制御点・終点
    Quad([f32; 2], [f32; 2]),
    /// 制御点 2 つ・終点
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

impl Seg {
    pub fn points(&self) -> ([[f32; 2]; 3], usize) {
        match *self {
            Seg::Move(p) | Seg::Line(p) => ([p, p, p], 1),
            Seg::Quad(a, b) => ([a, b, b], 2),
            Seg::Cubic(a, b, c) => ([a, b, c], 3),
            Seg::Close => ([[0.0; 2]; 3], 0),
        }
    }
}

/// 図形の輪郭（SVG の `d`）。座標は 0.01 の刻み
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PathData(pub Vec<Seg>);

impl PathData {
    /// 座標を刻みに合わせて足す
    pub fn push(&mut self, s: Seg) {
        let p = |v: [f32; 2]| [snap(v[0] as f64, XY), snap(v[1] as f64, XY)];
        self.0.push(match s {
            Seg::Move(a) => Seg::Move(p(a)),
            Seg::Line(a) => Seg::Line(p(a)),
            Seg::Quad(a, b) => Seg::Quad(p(a), p(b)),
            Seg::Cubic(a, b, c) => Seg::Cubic(p(a), p(b), p(c)),
            Seg::Close => Seg::Close,
        });
    }

    /// `k` 倍の大きさ
    pub(super) fn scaled(&self, k: f32) -> PathData {
        let p = |v: [f32; 2]| [v[0] * k, v[1] * k];
        let mut out = PathData(Vec::with_capacity(self.0.len()));
        for s in &self.0 {
            out.push(match *s {
                Seg::Move(a) => Seg::Move(p(a)),
                Seg::Line(a) => Seg::Line(p(a)),
                Seg::Quad(a, b) => Seg::Quad(p(a), p(b)),
                Seg::Cubic(a, b, c) => Seg::Cubic(p(a), p(b), p(c)),
                Seg::Close => Seg::Close,
            });
        }
        out
    }

    /// 命令の並びが同じもの（円どうし・同じ図形を動かしたものなど）なら、間の形
    pub(super) fn mix(&self, to: &PathData, t: f32) -> Option<PathData> {
        if self.0.len() != to.0.len() {
            return None;
        }
        let l = |a: [f32; 2], b: [f32; 2]| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        self.0
            .iter()
            .zip(&to.0)
            .map(|(a, b)| match (a, b) {
                (Seg::Move(a), Seg::Move(b)) => Some(Seg::Move(l(*a, *b))),
                (Seg::Line(a), Seg::Line(b)) => Some(Seg::Line(l(*a, *b))),
                (Seg::Quad(a, b), Seg::Quad(c, d)) => Some(Seg::Quad(l(*a, *c), l(*b, *d))),
                (Seg::Cubic(a, b, c), Seg::Cubic(d, e, f)) => Some(Seg::Cubic(l(*a, *d), l(*b, *e), l(*c, *f))),
                (Seg::Close, Seg::Close) => Some(Seg::Close),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(PathData)
    }
}

impl std::fmt::Display for PathData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = String::with_capacity(self.0.len() * 24);
        for g in &self.0 {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push(match g {
                Seg::Move(_) => 'M',
                Seg::Line(_) => 'L',
                Seg::Quad(..) => 'Q',
                Seg::Cubic(..) => 'C',
                Seg::Close => 'Z',
            });
            let (p, n) = g.points();
            for v in p[..n].iter().flatten() {
                s.push(' ');
                short(*v, &mut s);
            }
        }
        f.write_str(&s)
    }
}

struct Lex<'a> {
    s: &'a [u8],
    i: usize,
}

impl Lex<'_> {
    fn skip(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.i += 1;
        }
    }

    /// 次も数か（前の命令の続き）
    fn more(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-' | b'.'))
    }

    fn num(&mut self) -> Option<f64> {
        self.skip();
        let from = self.i;
        let digits = |i: &mut usize, s: &[u8]| {
            let a = *i;
            while s.get(*i).is_some_and(u8::is_ascii_digit) {
                *i += 1;
            }
            *i > a
        };
        if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
            self.i += 1;
        }
        let a = digits(&mut self.i, self.s);
        let mut b = false;
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            b = digits(&mut self.i, self.s);
        }
        if !a && !b {
            return None;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let back = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !digits(&mut self.i, self.s) {
                self.i = back;
            }
        }
        std::str::from_utf8(&self.s[from..self.i]).ok()?.parse().ok().filter(|v: &f64| v.is_finite())
    }

    /// 円弧の 0 / 1（間を空けずに続けて書けるので、1 文字ずつ読む）
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }

    fn pair(&mut self, from: [f64; 2]) -> Option<[f64; 2]> {
        Some([self.num()? + from[0], self.num()? + from[1]])
    }
}

/// SVG の円弧を 3 次の曲線に直す（SVG の仕様の F.6）
fn arc(out: &mut PathData, from: [f64; 2], r: [f64; 2], turn: f64, large: bool, sweep: bool, to: [f64; 2]) {
    let (mut rx, mut ry) = (r[0].abs(), r[1].abs());
    let f = |p: [f64; 2]| [p[0] as f32, p[1] as f32];
    if rx < 1e-9 || ry < 1e-9 || from == to {
        return out.push(Seg::Line(f(to)));
    }
    let (sin, cos) = turn.to_radians().sin_cos();
    let (dx, dy) = ((from[0] - to[0]) / 2.0, (from[1] - to[1]) / 2.0);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let k = (x1 / rx).powi(2) + (y1 / ry).powi(2);
    if k > 1.0 {
        rx *= k.sqrt();
        ry *= k.sqrt();
    }
    let den = (rx * y1).powi(2) + (ry * x1).powi(2);
    let c = (((rx * ry).powi(2) - den).max(0.0) / den).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cx, cy) = (c * rx * y1 / ry, -c * ry * x1 / rx);
    let center = [cos * cx - sin * cy + (from[0] + to[0]) / 2.0, sin * cx + cos * cy + (from[1] + to[1]) / 2.0];
    let a0 = ((y1 - cy) / ry).atan2((x1 - cx) / rx);
    let mut span = ((-y1 - cy) / ry).atan2((-x1 - cx) / rx) - a0;
    let full = std::f64::consts::TAU;
    if sweep && span < 0.0 {
        span += full;
    } else if !sweep && span > 0.0 {
        span -= full;
    }
    let n = (span.abs() / (full / 4.0) - 1e-9).ceil().max(1.0);
    let step = span / n;
    let h = 4.0 / 3.0 * (step / 4.0).tan();
    let at = |a: f64, k: f64| {
        let (s, c) = a.sin_cos();
        let (x, y) = (rx * (c - k * s), ry * (s + k * c));
        [cos * x - sin * y + center[0], sin * x + cos * y + center[1]]
    };
    for i in 0..n as usize {
        let (a, b) = (a0 + step * i as f64, a0 + step * (i + 1) as f64);
        let end = if i + 1 == n as usize { to } else { at(b, 0.0) };
        out.push(Seg::Cubic(f(at(a, h)), f(at(b, -h)), f(end)));
    }
}

impl std::str::FromStr for PathData {
    type Err = String;
    fn from_str(s: &str) -> Result<PathData, String> {
        let mut lex = Lex { s: s.as_bytes(), i: 0 };
        let mut out = PathData::default();
        let bad = |lex: &Lex| {
            let at = lex.i.min(s.len());
            let at = (0..=at).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
            tf!("図形の d の {} 文字目から先を読めません: {}", s[..at].chars().count() + 1, s[at..].chars().take(16).collect::<String>())
        };
        let (mut now, mut start) = ([0.0f64; 2], [0.0f64; 2]);
        // S・T でなめらかに続ける、前の制御点
        let (mut cubic, mut quad): (Option<[f64; 2]>, Option<[f64; 2]>) = (None, None);
        let mut cmd = 0u8;
        let f = |p: [f64; 2]| [p[0] as f32, p[1] as f32];
        loop {
            lex.skip();
            let Some(c) = lex.s.get(lex.i).copied() else { return Ok(out) };
            if c.is_ascii_alphabetic() {
                lex.i += 1;
                cmd = c;
            } else if cmd == 0 || !lex.more() || matches!(cmd, b'Z' | b'z') {
                return Err(bad(&lex));
            }
            if out.0.is_empty() && !matches!(cmd, b'M' | b'm') {
                return Err(tr!("図形の d は M から始めてください").into());
            }
            // Z のあと、M を書かずに続けたとき
            if matches!(out.0.last(), Some(Seg::Close)) && !matches!(cmd, b'M' | b'm' | b'Z' | b'z') {
                out.push(Seg::Move(f(now)));
            }
            let base = if cmd.is_ascii_lowercase() { now } else { [0.0; 2] };
            let mirror = |now: [f64; 2], c: Option<[f64; 2]>| c.map_or(now, |c| [2.0 * now[0] - c[0], 2.0 * now[1] - c[1]]);
            let (mut next_cubic, mut next_quad) = (None, None);
            let mut read = || -> Option<()> {
                match cmd.to_ascii_uppercase() {
                    b'M' => {
                        now = lex.pair(base)?;
                        start = now;
                        out.push(Seg::Move(f(now)));
                        cmd = if cmd == b'm' { b'l' } else { b'L' };
                    }
                    b'L' => {
                        now = lex.pair(base)?;
                        out.push(Seg::Line(f(now)));
                    }
                    b'H' => {
                        now[0] = lex.num()? + base[0];
                        out.push(Seg::Line(f(now)));
                    }
                    b'V' => {
                        now[1] = lex.num()? + base[1];
                        out.push(Seg::Line(f(now)));
                    }
                    k @ (b'C' | b'S') => {
                        let a = if k == b'C' { lex.pair(base)? } else { mirror(now, cubic) };
                        let (b, to) = (lex.pair(base)?, lex.pair(base)?);
                        out.push(Seg::Cubic(f(a), f(b), f(to)));
                        (now, next_cubic) = (to, Some(b));
                    }
                    k @ (b'Q' | b'T') => {
                        let a = if k == b'Q' { lex.pair(base)? } else { mirror(now, quad) };
                        let to = lex.pair(base)?;
                        out.push(Seg::Quad(f(a), f(to)));
                        (now, next_quad) = (to, Some(a));
                    }
                    b'A' => {
                        let r = lex.pair([0.0; 2])?;
                        let (turn, large, sweep, to) = (lex.num()?, lex.flag()?, lex.flag()?, lex.pair(base)?);
                        arc(&mut out, now, r, turn, large, sweep, to);
                        now = to;
                    }
                    b'Z' => {
                        out.push(Seg::Close);
                        now = start;
                    }
                    _ => {
                        lex.i -= 1;
                        return None;
                    }
                }
                Some(())
            };
            if read().is_none() {
                return Err(bad(&lex));
            }
            (cubic, quad) = (next_cubic, next_quad);
        }
    }
}

impl Serialize for PathData {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PathData {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_keep_their_values_in_the_file() {
        // 大きな座標・負の座標・細かい太さ。詰めた形と読める形のどちらを通っても同じ
        let mut v = vec![[0.0, 0.0, 0.0], [-0.01, 0.01, 1.0], [99_999.99, -99_999.99, 0.123], [1.234, 5.678, 2.5]];
        let mut n = 1u32;
        for i in 0..5000 {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            v.push([(n % 777_777) as f64 / 100.0 - 1000.0, (n >> 12) as f64 / 300.0, (i % 1001) as f64 / 1000.0]);
        }
        let p = Points::new(v);
        assert_eq!(Points::unpack(&p.packed()).unwrap(), p);
        let flat = serde_json::to_string(&p.flat()).unwrap();
        assert_eq!(serde_json::from_str::<Points>(&flat).unwrap(), p);
        assert_eq!(serde_json::from_str::<Points>("[[1,2],[3,4,0.5]]").unwrap(), Points::new([[1.0, 2.0, 1.0], [3.0, 4.0, 0.5]]));
        assert_eq!(Points::unpack("").unwrap().len(), 0);
        for bad in ["\"AA\"", "\"A!A\"", "[1,2]", "[1,2,3,4]", "[[1]]", "[1,2,3,[1,2]]", "\"gggggggggggggggA\""] {
            assert!(serde_json::from_str::<Points>(bad).is_err(), "{bad}");
        }
        // 手描きらしい線は、そのまま書くより短い
        let line = Points::new((0..60).map(|i| [500.0 + i as f64 * 6.37, 300.0 + (i as f64 * 0.2).sin() * 40.0, 0.5 + (i as f64 * 0.1).sin() * 0.3]));
        assert!(line.packed().len() * 2 < serde_json::to_string(&line.flat()).unwrap().len(), "{}", line.packed().len());
    }

    #[test]
    fn colors() {
        for (s, c) in [("#fff", [255, 255, 255, 255]), ("#1234", [17, 34, 51, 68]), ("#Ff8a3d", [255, 138, 61, 255]), ("#ff8a3d80", [255, 138, 61, 128])] {
            assert_eq!(s.parse::<Rgba>(), Ok(Rgba(c)), "{s}");
        }
        for s in ["", "fff", "#ff", "#12345", "#gggggg", "red", "#ｆｆｆ"] {
            assert!(s.parse::<Rgba>().is_err(), "{s}");
        }
        assert_eq!((Rgba([255, 138, 61, 255]).to_string(), Rgba([0, 0, 0, 9]).to_string()), ("#ff8a3d".into(), "#00000009".into()));
        assert_eq!(Rgba([0, 100, 255, 0]).mix(Rgba([255, 0, 0, 255]), 0.5), Rgba([128, 50, 128, 128]));
    }

    #[test]
    fn paths_read_every_svg_command() {
        let p = |s: &str| s.parse::<PathData>().unwrap().to_string();
        assert_eq!(p("M10 20L30,40 50 60Z"), "M 10 20 L 30 40 L 50 60 Z");
        // 小文字は前の点から。M のあとの続きは線
        assert_eq!(p("m10 20 5 5h10v-5z l1 1"), "M 10 20 L 15 25 L 25 25 L 25 20 Z M 10 20 L 11 21");
        assert_eq!(p("M0 0C1 2 3 4 5 6S7 8 9 10s1 1 2 2"), "M 0 0 C 1 2 3 4 5 6 C 7 8 7 8 9 10 C 11 12 10 11 11 12");
        assert_eq!(p("M0 0Q5 5 10 0T20 0t10 0"), "M 0 0 Q 5 5 10 0 Q 15 -5 20 0 Q 25 5 30 0");
        assert_eq!(p("M.5.5-1-1e1"), "M 0.5 0.5 L -1 -10");
        assert_eq!(p("M 1.234 -0.056"), "M 1.23 -0.06");
        assert_eq!(p(""), "");
        // 円弧: 半円 2 つで円。続けて書いた 0 / 1 も読む
        let c: PathData = "M-10 0a10 10 0 01 20 0A10 10 0 0 1-10 0z".parse().unwrap();
        for s in &c.0 {
            if let Seg::Cubic(_, _, e) = s {
                assert!((e[0].hypot(e[1]) - 10.0).abs() < 0.02, "{c}");
            }
        }
        assert_eq!(c.0.len(), 6);
        assert!(c.0.iter().any(|s| matches!(s, Seg::Cubic(_, _, e) if (e[1] + 10.0).abs() < 0.02)), "上を通る: {c}");
        for bad in ["L 1 1", "M 1", "M 1 1 X", "M 1 1 L 2", "10 10", "M 0 0 A 1 1 0 2 0 5 5", "M 0 0 Z 5 5", "M 1 1 あ"] {
            assert!(bad.parse::<PathData>().is_err(), "{bad}");
        }
        // 書いたものを読み直しても同じ
        assert_eq!(c.to_string().parse::<PathData>().unwrap(), c);
    }

    #[test]
    fn matrices() {
        let m = [2.0, 0.5, -1.0, 3.0, 10.0, -4.0];
        let i = mul(&m, &invert(&m).unwrap());
        assert!(i.iter().zip(&IDENTITY).all(|(a, b)| (a - b).abs() < 1e-9), "{i:?}");
        let n = [0.0, 1.0, -1.0, 0.0, 5.0, 5.0];
        let (a, b) = (apply(&mul(&m, &n), [3.0, 7.0]), apply(&m, apply(&n, [3.0, 7.0])));
        assert!((a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
        assert_eq!(invert(&[1.0, 2.0, 2.0, 4.0, 0.0, 0.0]), None);
    }
}

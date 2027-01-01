//! 楽譜: 曲から、ページごとの「線・形・文字」の並びを作る。画面・SVG・PDF は、同じ並びを描くだけ。
//!
//! - 長さは、小節の頭から数えた拍ごとに、16 分音符のマスか 3 連符のマスの、よく合う方に寄せる（曲のデータは変えない）
//! - 1 段につき 1 声。前の音が伸びている間に次の音が始まったら、前の音はそこまでとして書く
//! - 音部記号・休符・臨時記号などは、ここで形を作る（楽譜のフォントは使わない）
//!
//! 大きさの単位は、紙の上では pt（1/72 インチ）、記号の形では「間」（五線の線と線の間 = 1）。

use crate::model::{Body, Song, Track, TrackKind};
use crate::sing::notes_clip;
use crate::theory::Tonality;
use crate::time::{TICKS, Tick, TimeMap};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    M(f32, f32),
    L(f32, f32),
    C(f32, f32, f32, f32, f32, f32),
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// 線（始まり, 終わり, 太さ）
    Line([f32; 2], [f32; 2], f32),
    /// 塗った形（重なった所は抜く: 偶奇の規則）
    Path(Vec<Seg>),
    /// 文字（`at` は、並べ方の基準の x と、文字の下の線の y）
    Text { at: [f32; 2], size: f32, align: Align, bold: bool, text: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub w: f32,
    pub h: f32,
    pub items: Vec<Item>,
}

/// 作り方
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// 書くトラック（None なら、音符のあるもの全部）
    pub tracks: Option<Vec<String>>,
    pub title: String,
    pub author: String,
    /// 紙の大きさ（pt）
    pub paper: (f32, f32),
    /// 五線の線と線の間（pt）。0 なら、段の数から決める
    pub space: f32,
    pub lyrics: bool,
    pub chords: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { tracks: None, title: String::new(), author: String::new(), paper: (595.28, 841.89), space: 0.0, lyrics: true, chords: true }
    }
}

// ---------------------------------------------------------------------------
// 記号の形
// ---------------------------------------------------------------------------

/// 太さの変わる筆の線（点ごとの x, y, 太さ）を、なめらかにつないだ形
fn ribbon(p: &[(f32, f32, f32)]) -> Vec<Seg> {
    let at = |i: i32| p[i.clamp(0, p.len() as i32 - 1) as usize];
    let mut v: Vec<(f32, f32, f32)> = Vec::new();
    for i in 0..p.len() as i32 - 1 {
        let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        for k in 0..10 {
            let t = k as f32 / 10.0;
            let f = |a: f32, b: f32, c: f32, d: f32| 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t);
            v.push((f(a.0, b.0, c.0, d.0), f(a.1, b.1, c.1, d.1), b.2 + (c.2 - b.2) * t));
        }
    }
    v.push(p[p.len() - 1]);
    let side = |s: f32| -> Vec<(f32, f32)> {
        (0..v.len())
            .map(|i| {
                let (a, b) = (v[i.saturating_sub(1)], v[(i + 1).min(v.len() - 1)]);
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l = dx.hypot(dy).max(1e-6);
                (v[i].0 - dy / l * v[i].2 / 2.0 * s, v[i].1 + dx / l * v[i].2 / 2.0 * s)
            })
            .collect()
    };
    let all: Vec<(f32, f32)> = side(1.0).into_iter().chain(side(-1.0).into_iter().rev()).collect();
    poly(&all)
}

fn poly(p: &[(f32, f32)]) -> Vec<Seg> {
    p.iter().enumerate().map(|(i, p)| if i == 0 { Seg::M(p.0, p.1) } else { Seg::L(p.0, p.1) }).chain([Seg::Z]).collect()
}

/// 傾いた楕円（中心, 半径, 傾き）
fn oval(x: f32, y: f32, rx: f32, ry: f32, turn: f32) -> Vec<Seg> {
    let (s, c) = turn.sin_cos();
    let at = |a: f32, b: f32| (x + a * rx * c - b * ry * s, y + a * rx * s + b * ry * c);
    let k = 0.5523;
    let m = at(1.0, 0.0);
    let mut v = vec![Seg::M(m.0, m.1)];
    for (a, b, e) in [((1.0, k), (k, 1.0), (0.0, 1.0)), ((-k, 1.0), (-1.0, k), (-1.0, 0.0)), ((-1.0, -k), (-k, -1.0), (0.0, -1.0)), ((k, -1.0), (1.0, -k), (1.0, 0.0))] {
        let (a, b, e) = (at(a.0, a.1), at(b.0, b.1), at(e.0, e.1));
        v.push(Seg::C(a.0, a.1, b.0, b.1, e.0, e.1));
    }
    v.push(Seg::Z);
    v
}

/// ト音記号（原点は、ト音の線の上）
fn treble() -> Vec<Vec<Seg>> {
    let body = [(0.05, 0.42, 0.1), (-0.42, 0.28, 0.2), (-0.5, -0.25, 0.22), (0.05, -0.68, 0.24), (0.78, -0.35, 0.3), (0.85, 0.45, 0.3), (0.1, 0.98, 0.18), (-0.85, 0.72, 0.28), (-1.25, -0.2, 0.36), (-0.85, -1.35, 0.32), (0.05, -2.35, 0.34), (0.55, -3.3, 0.32), (0.45, -4.2, 0.14), (0.15, -4.35, 0.1), (-0.12, -3.8, 0.16), (-0.12, -3.0, 0.14), (0.12, -1.4, 0.13), (0.42, 0.7, 0.13), (0.5, 1.75, 0.15), (0.15, 2.45, 0.14), (-0.4, 2.35, 0.12)];
    vec![ribbon(&body), oval(-0.38, 2.02, 0.34, 0.34, 0.0)]
}

/// ヘ音記号（原点は、ヘ音の線の上）
fn bass() -> Vec<Vec<Seg>> {
    vec![ribbon(&[(-0.95, 0.05, 0.12), (-1.0, -0.45, 0.14), (-0.55, -0.97, 0.18), (0.15, -0.95, 0.28), (0.68, -0.3, 0.44), (0.55, 0.75, 0.36), (-0.1, 1.75, 0.18), (-1.05, 2.45, 0.06)]), oval(-0.72, 0.0, 0.34, 0.34, 0.0), oval(1.35, -0.5, 0.17, 0.17, 0.0), oval(1.35, 0.5, 0.17, 0.17, 0.0)]
}

/// 打楽器の記号（原点は、真ん中の線）
fn beat_clef() -> Vec<Vec<Seg>> {
    [-0.45, 0.25].iter().map(|x| poly(&[(*x, -1.0), (x + 0.35, -1.0), (x + 0.35, 1.0), (*x, 1.0)])).collect()
}

/// 臨時記号（-1 = ♭、0 = ♮、1 = ♯、±2 = 重）。原点は、その音の高さ
fn sign(a: i32) -> Vec<Vec<Seg>> {
    let bar = |x: f32, y0: f32, y1: f32| poly(&[(x - 0.05, y0), (x + 0.05, y0), (x + 0.05, y1), (x - 0.05, y1)]);
    let slant = |x0: f32, x1: f32, y: f32| poly(&[(x0, y + 0.1), (x1, y - 0.16), (x1, y + 0.1), (x0, y + 0.36)]);
    match a {
        1 => vec![bar(-0.18, -1.32, 1.42), bar(0.18, -1.42, 1.32), slant(-0.48, 0.48, -0.6), slant(-0.48, 0.48, 0.4)],
        0 => vec![bar(-0.28, -1.35, 0.62), bar(0.28, -0.62, 1.35), slant(-0.3, 0.3, -0.62), slant(-0.3, 0.3, 0.4)],
        2 => vec![ribbon(&[(-0.38, -0.38, 0.2), (0.0, 0.0, 0.1), (0.38, 0.38, 0.2)]), ribbon(&[(-0.38, 0.38, 0.2), (0.0, 0.0, 0.1), (0.38, -0.38, 0.2)])],
        _ => {
            let one = |x: f32| vec![bar(x - 0.32, -1.75, 0.6), ribbon(&[(x - 0.32, -0.12, 0.08), (x + 0.02, -0.42, 0.16), (x + 0.32, -0.18, 0.24), (x + 0.12, 0.25, 0.16), (x - 0.32, 0.6, 0.06)])];
            if a == -2 { [one(-0.35), one(0.3)].concat() } else { one(0.0) }
        }
    }
}

/// 休符（`k` は旗の数。原点は真ん中の線）
fn rest(base: u8) -> Vec<Vec<Seg>> {
    let block = |y0: f32, y1: f32| poly(&[(-0.6, y0), (0.6, y0), (0.6, y1), (-0.6, y1)]);
    match base {
        0 => vec![block(-1.0, -0.5)],
        1 => vec![block(-0.5, 0.0)],
        2 => vec![vec![Seg::M(-0.3, -1.5), Seg::L(0.42, -0.6), Seg::C(0.0, -0.2, 0.05, 0.2, 0.5, 0.78), Seg::C(-0.05, 0.55, -0.35, 0.95, 0.12, 1.5), Seg::C(-0.75, 1.1, -0.65, 0.3, 0.05, 0.42), Seg::L(-0.45, -0.28), Seg::C(-0.05, -0.65, 0.0, -1.0, -0.3, -1.5), Seg::Z]],
        _ => {
            let n = base as i32 - 2;
            let top = -(n as f32 - 1.0) * 0.5 - 0.5;
            let mut v = vec![ribbon(&[(0.5, top, 0.12), (0.1, top + 0.9 + n as f32 * 0.5, 0.14)])];
            for i in 0..n {
                let (x, y) = (0.42 - i as f32 * 0.16, top + i as f32);
                v.push(oval(x - 0.72, y + 0.02, 0.22, 0.22, 0.0));
                v.push(ribbon(&[(x - 0.75, y + 0.12, 0.1), (x - 0.4, y + 0.3, 0.16), (x + 0.05, y, 0.08)]));
            }
            v
        }
    }
}

/// 旗（棒の先から。`up` は棒が上向き）
fn flag(up: bool) -> Vec<Seg> {
    let s = if up { 1.0 } else { -1.0 };
    vec![Seg::M(0.0, 0.0), Seg::C(0.08, 0.95 * s, 1.15, 1.35 * s, 0.72, 2.75 * s), Seg::C(0.95, 1.75 * s, 0.35, 1.3 * s, 0.0, 1.05 * s), Seg::Z]
}

// ---------------------------------------------------------------------------
// 音の並びを、楽譜の長さに直す
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clef {
    Treble,
    Bass,
    Drums,
}

/// 楽譜の 1 つの音符か休符（`keys` が空なら休符）
#[derive(Clone, Debug, PartialEq)]
struct Mark {
    at: Tick,
    len: Tick,
    /// 0 = 全音符・1 = 2 分・2 = 4 分・3 = 8 分…
    base: u8,
    dots: u8,
    triplet: bool,
    keys: Vec<u8>,
    /// 次の音へタイでつながる
    tie: bool,
    /// 前の音からタイでつながっている
    held: bool,
    lyric: Option<String>,
    /// 小節まるごとの休み
    whole: bool,
}

type Raw = (Tick, Tick, u8, Option<String>);

struct Staff {
    clef: Clef,
    /// 本当の高さとの違い（オクターブ。1 なら、1 オクターブ上に書いてある）
    octave: i32,
    marks: Vec<Mark>,
    lyrics: bool,
}

struct Part {
    name: String,
    staves: Vec<Staff>,
}

/// トラックの音符（曲の中の時刻で）
fn raw(song: &Song, t: &Track) -> Vec<Raw> {
    let mut v: Vec<Raw> = Vec::new();
    for c in t.clips.iter().filter(|c| !c.mute) {
        match &c.body {
            Body::Notes(n) => v.extend(n.played().filter(|x| !x.2.mute).map(|(at, len, x)| (c.at + at, c.at + at + len, x.key, x.lyric.as_deref().map(str::to_string)))),
            // 歌は、歌おうとした音で
            Body::Audio(a) => v.extend(a.voice.iter().filter_map(|x| notes_clip(song, c, x)).flat_map(|k| k.as_notes().map_or(vec![], |n| n.played().map(|(at, len, x)| (k.at + at, k.at + at + len, x.key, None)).collect()))),
        }
    }
    v.sort();
    v
}

/// 始まりと終わりを、拍ごとのマスに寄せて、1 声の並びにする
fn tidy(map: &TimeMap, v: &[Raw]) -> Vec<(Tick, Tick, Vec<u8>, Option<String>)> {
    let q = TICKS;
    // 拍（4 分音符。小節の頭から数える）の頭
    let beat = |t: Tick| {
        let a = map.bar_of(t).0;
        a + (t - a).div_euclid(q) * q
    };
    let mut hits: BTreeMap<Tick, Vec<Tick>> = BTreeMap::new();
    v.iter().for_each(|n| hits.entry(beat(n.0.max(0))).or_default().push(n.0.max(0) - beat(n.0.max(0))));
    let miss = |x: Tick, g: Tick| ((x as f64 / g as f64).round() * g as f64 - x as f64).abs();
    // 3 連符のマスに寄せる拍
    let trio: BTreeSet<Tick> = hits
        .iter()
        .filter(|(_, h)| {
            let sum = |g: Tick| h.iter().map(|x| miss(*x, g)).sum::<f64>();
            sum(q / 3) + q as f64 * 0.02 * (h.len() as f64) < sum(q / 4)
        })
        .map(|(b, _)| *b)
        .collect();
    let grid = |t: Tick| if trio.contains(&beat(t)) { q / 3 } else { q / 4 };
    let snap = |t: Tick| {
        let (a, g) = (beat(t), grid(t));
        (a + ((t - a) as f64 / g as f64).round() as Tick * g).min(map.bar_of(t).1)
    };
    let mut on: BTreeMap<Tick, (Tick, Vec<u8>, Option<String>)> = BTreeMap::new();
    for (a, b, k, l) in v {
        let (x, y) = (snap((*a).max(0)), snap(*b));
        let e = on.entry(x).or_insert((y, vec![], None));
        e.0 = e.0.max(y);
        if !e.1.contains(k) {
            e.1.push(*k);
        }
        e.2 = e.2.take().or_else(|| l.clone());
    }
    let starts: Vec<Tick> = on.keys().copied().collect();
    on.into_iter()
        .enumerate()
        .map(|(i, (at, (end, mut keys, lyric)))| {
            keys.sort_unstable();
            let next = starts.get(i + 1).copied().unwrap_or(Tick::MAX);
            // 次の音のすぐ手前まで鳴っていれば、そこまで伸ばして書く（細かい休符だらけにしない）
            let gap = next.saturating_sub(end);
            let end = if gap <= q / 4 || gap < q * 3 / 4 && (gap as f64) < (end - at) as f64 * 0.34 { next } else { end };
            (at, end.min(next).max(at + grid(at)).min(next), keys, lyric)
        })
        .collect()
}

/// 長さの形（4 分音符の 12 分の 1 で数えた長さ → 種類・付点・3 連）
fn shape(twelfth: i64) -> Option<(u8, u8, bool)> {
    Some(match twelfth {
        48 => (0, 0, false),
        36 => (1, 1, false),
        24 => (1, 0, false),
        18 => (2, 1, false),
        12 => (2, 0, false),
        9 => (3, 1, false),
        6 => (3, 0, false),
        3 => (4, 0, false),
        8 => (2, 0, true),
        4 => (3, 0, true),
        2 => (4, 0, true),
        _ => return None,
    })
}

/// 小節の中の `from`〜`to` を、書ける長さに分ける（拍の頭が見えるように。休符は、音符より細かく分ける）
fn cut(from: i64, to: i64, bar: i64, beat: i64, rest: bool) -> Vec<(i64, i64)> {
    // 3 連符の入る拍は、ほかの拍と分けて書く
    let (first, last) = ((from / 12 + 1) * 12, to / 12 * 12);
    for (odd, m) in [(from % 3 != 0, first), (to % 3 != 0, last)] {
        if odd && m > from && m < to {
            return [cut(from, m, bar, beat, rest), cut(m, to, bar, beat, rest)].concat();
        }
    }
    let mut v = Vec::new();
    let mut p = from;
    while p < to {
        let left = to - p;
        let next = (p / beat + 1) * beat;
        let ok = |d: i64| {
            if d > left || shape(d).is_none() {
                return false;
            }
            let on = p % beat == 0;
            match d {
                // 3 連は、拍の中だけ
                8 | 4 | 2 => p + d <= next && (p % 4 == 0 && (p % 12 != 0 || left < 12 && left % 3 != 0) || (p % 2 == 0 && p % 3 != 0 && d == 2)),
                _ if p % 3 != 0 => false,
                // 6/8 など: 拍 (付点 4 分) をまたがない。2 拍分だけは、付点 2 分音符に
                _ if beat == 18 => p + d <= next || (d == 36 && on && p % 36 == 0),
                // 休符は、拍をまたがない。2 分休符は、4/4 などの 1・3 拍目からだけ
                _ if rest && (!on && p + d > next || d == 18 || d == 36 || d == 24 && (p % 24 != 0 || bar % 24 != 0)) => false,
                48 | 36 | 24 => on && (d < 48 || p == 0) && (d != 24 || p % 24 == 0 || bar % 24 != 0 || left == 24 || left > 24),
                18 => on || (p % beat == beat / 2 && (p + d) % beat == 0),
                12 => on || p % beat == beat / 2,
                9 => on,
                _ => p + d <= next,
            }
        };
        let d = [48, 36, 24, 18, 12, 9, 8, 6, 4, 3, 2].into_iter().find(|d| ok(*d)).unwrap_or_else(|| (next - p).min(left));
        v.push((p, d));
        p += d;
    }
    v
}

/// 1 段の音符と休符（曲の頭から `bars` 小節）
fn marks(map: &TimeMap, v: &[Raw], bars: i64) -> Vec<Mark> {
    let list = tidy(map, v);
    let twelve = TICKS / 12;
    let mut out: Vec<Mark> = Vec::new();
    // `list` のうち、もう終わった音の数
    let mut gone = 0;
    for bar in 0..bars {
        let (a, b) = (map.bar_start(bar), map.bar_start(bar + 1));
        gone += list[gone..].iter().take_while(|n| n.1 <= a).count();
        let m = map.meter(a);
        // 6/8 などは、付点 4 分で 1 拍
        let beat = if m.den == 8 && m.num % 3 == 0 && m.num > 3 { 18 } else { (m.beat_len() / twelve).max(6) };
        let size = (b - a) / twelve;
        let inside: Vec<_> = list[gone..].iter().take_while(|n| n.0 < b).filter(|n| n.1 > a).collect();
        if inside.is_empty() {
            out.push(Mark { at: a, len: b - a, base: 0, dots: 0, triplet: false, keys: vec![], tie: false, held: false, lyric: None, whole: true });
            continue;
        }
        let mut p = 0;
        let put = |from: i64, to: i64, note: Option<&(Tick, Tick, Vec<u8>, Option<String>)>, out: &mut Vec<Mark>| {
            for (at, d) in cut(from, to, size, beat, note.is_none()) {
                let (base, dots, triplet) = shape(d).unwrap_or((4, 0, false));
                let at = a + at * twelve;
                let end = at + d * twelve;
                out.push(Mark { at, len: d * twelve, base, dots, triplet, keys: note.map(|n| n.2.clone()).unwrap_or_default(), tie: note.is_some_and(|n| end < n.1), held: note.is_some_and(|n| n.0 < at), lyric: note.filter(|n| n.0 == at).and_then(|n| n.3.clone()), whole: false });
            }
        };
        for n in inside {
            let (x, y) = (((n.0.max(a) - a) / twelve).max(p), (n.1.min(b) - a) / twelve);
            if x > p {
                put(p, x, None, &mut out);
            }
            if y > x {
                put(x, y, Some(n), &mut out);
                p = y;
            }
        }
        if p < size {
            put(p, size, None, &mut out);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 音の名前と、五線の上の位置
// ---------------------------------------------------------------------------

/// 調号の数（正 = ♯、負 = ♭）と、平行な長調の主音
fn signature(k: Tonality) -> (i32, u8) {
    let major = if k.scale.is_minor() { (k.tonic + 3) % 12 } else { k.tonic };
    ([0, -5, 2, -3, 4, -1, 6, 1, -4, 3, -2, 5][major as usize], major)
}

const NATURAL: [i32; 7] = [0, 2, 4, 5, 7, 9, 11];

/// 音の (C4 = 28 とした段の番号, 臨時記号)
fn spell(key: u8, k: Tonality) -> (i32, i32) {
    let (_, major) = signature(k);
    // 主音の文字: C Db D Eb E F F# G Ab A Bb B
    let tonic = [0, 1, 1, 2, 2, 3, 3, 4, 5, 5, 6, 6][major as usize];
    let up = (key as i32 - major as i32).rem_euclid(12);
    let letter = (tonic + [0, 0, 1, 2, 2, 3, 3, 4, 4, 5, 6, 6][up as usize]) % 7;
    let a = (key as i32 % 12 - NATURAL[letter as usize] + 18).rem_euclid(12) - 6;
    let octave = (key as i32 - a - NATURAL[letter as usize]) / 12 - 1;
    (octave * 7 + letter, a)
}

/// 調号でもう付いている臨時記号
fn given(letter: i32, count: i32) -> i32 {
    let at = [3, 0, 4, 1, 5, 2, 6].iter().position(|l| *l == letter).unwrap() as i32;
    if count > at { 1 } else if count < 0 && 6 - at < -count { -1 } else { 0 }
}

/// ドラムの音の (段の番号, バツの形か)
fn drum(key: u8) -> (i32, bool) {
    // ト音記号の段で: F4 = 31, A4 = 33, C5 = 35, E5 = 37, G5 = 39
    match key {
        35 | 36 => (31, false),
        37 => (35, true),
        38..=40 => (35, false),
        41 | 43 => (33, false),
        45 | 47 => (36, false),
        48 | 50 => (37, false),
        44 => (29, true),
        42 | 46 => (39, true),
        49 | 52 | 55 | 57 => (40, true),
        51 | 53 | 59 => (38, true),
        54 | 56 | 69 | 70 | 75..=77 => (38, true),
        _ => (34, false),
    }
}

impl Clef {
    /// 一番下の線の、段の番号
    fn low(self) -> i32 {
        if self == Clef::Bass { 18 } else { 30 }
    }
}

// ---------------------------------------------------------------------------
// 並べる
// ---------------------------------------------------------------------------

struct Pen {
    items: Vec<Item>,
    s: f32,
}

impl Pen {
    fn line(&mut self, a: (f32, f32), b: (f32, f32), w: f32) {
        self.items.push(Item::Line([a.0, a.1], [b.0, b.1], w * self.s));
    }

    /// 「間」の単位の形を、(x, y) に置く
    fn put(&mut self, at: (f32, f32), shapes: Vec<Vec<Seg>>, scale: f32) {
        let k = self.s * scale;
        let f = |x: f32, y: f32| (at.0 + x * k, at.1 + y * k);
        for v in shapes {
            let v = v
                .into_iter()
                .map(|s| match s {
                    Seg::M(x, y) => { let p = f(x, y); Seg::M(p.0, p.1) }
                    Seg::L(x, y) => { let p = f(x, y); Seg::L(p.0, p.1) }
                    Seg::C(a, b, c, d, e, g) => { let (p, q, r) = (f(a, b), f(c, d), f(e, g)); Seg::C(p.0, p.1, q.0, q.1, r.0, r.1) }
                    Seg::Z => Seg::Z,
                })
                .collect();
            self.items.push(Item::Path(v));
        }
    }

    fn text(&mut self, x: f32, y: f32, size: f32, align: Align, bold: bool, text: impl Into<String>) {
        self.items.push(Item::Text { at: [x, y], size, align, bold, text: text.into() });
    }
}

/// 幅を取らない字か（タイ文字の、上下に付く母音・声調の記号）
pub(crate) fn no_width(c: char) -> bool {
    matches!(c, '\u{0e31}' | '\u{0e34}'..='\u{0e3a}' | '\u{0e47}'..='\u{0e4e}')
}

/// 文字の幅の見込み（タイ文字は細く、上下に付く記号は幅を取らない）
fn wide(s: &str, size: f32) -> f32 {
    let one = |c: char| match c {
        c if no_width(c) => 0.0,
        '\0'..='\u{7f}' | '\u{0e00}'..='\u{0e7f}' => 0.56,
        _ => 1.0,
    };
    s.chars().map(one).sum::<f32>() * size
}

/// 長い名前を、区切りか真ん中で 2 つに
fn halves(name: &str) -> (String, Option<String>) {
    let v: Vec<char> = name.chars().collect();
    if wide(name, 1.0) < 6.5 {
        return (name.into(), None);
    }
    // タイ文字は、前の字に付く母音・記号の前と、後ろの字に付く母音の後ろでは切らない
    let free = |i: &usize| !matches!(v[*i], '\u{0e2f}'..='\u{0e3a}' | '\u{0e45}'..='\u{0e4e}') && !matches!(v[*i - 1], '\u{0e40}'..='\u{0e44}');
    let mid = (1..v.len()).filter(free).min_by_key(|i| i.abs_diff(v.len() / 2)).unwrap_or(v.len() / 2);
    let at = (1..v.len()).filter(|i| matches!(v[i - 1], ' ' | '・' | '-' | '_' | '(')).min_by_key(|i| i.abs_diff(mid)).filter(|i| i.abs_diff(mid) <= v.len() / 4 + 1).unwrap_or(mid);
    (v[..at].iter().collect::<String>().trim().into(), Some(v[at..].iter().collect::<String>().trim().into()))
}

/// パートに分けて、段と音部記号を決める
fn parts(song: &Song, map: &TimeMap, o: &Options, bars: i64) -> Vec<Part> {
    let mut out = Vec::new();
    for t in &song.tracks {
        if t.kind == TrackKind::Bus || o.tracks.as_ref().is_some_and(|v| !v.contains(&t.id)) {
            continue;
        }
        let v = raw(song, t);
        if v.is_empty() {
            continue;
        }
        // ベースのように低い音 (高い音) ばかりなら、五線に収まる所へ 1 オクターブ動かして書く（音部記号の下 (上) に 8）
        let staff = |clef, v: &[Raw]| {
            let mut k: Vec<u8> = v.iter().map(|n| n.2).collect();
            k.sort_unstable();
            let octave = match (clef, k.get(k.len() / 2)) {
                (Clef::Bass, Some(m)) if *m < 43 => 1,
                (Clef::Treble, Some(m)) if *m > 86 => -1,
                _ => 0,
            };
            let v: Vec<Raw> = v.iter().map(|n| (n.0, n.1, (n.2 as i32 + octave * 12) as u8, n.3.clone())).collect();
            Staff { clef, octave, marks: marks(map, &v, bars), lyrics: o.lyrics && v.iter().any(|n| n.3.is_some()) }
        };
        let staves = if t.is_drums() {
            vec![staff(Clef::Drums, &v)]
        } else {
            let mut k: Vec<u8> = v.iter().map(|n| n.2).collect();
            k.sort_unstable();
            let (lo, mid, hi) = (k[k.len() / 20], k[k.len() / 2], k[k.len() - 1 - k.len() / 20]);
            if lo < 55 && hi > 64 {
                // 大譜表: 中央のドで分ける
                let (a, b): (Vec<Raw>, Vec<Raw>) = v.into_iter().partition(|n| n.2 >= 60);
                vec![staff(Clef::Treble, &a), staff(Clef::Bass, &b)]
            } else {
                vec![staff(if mid < 57 { Clef::Bass } else { Clef::Treble }, &v)]
            }
        };
        out.push(Part { name: t.name.clone(), staves });
    }
    out
}

/// 小節の中の、縦にそろえる所と、そこの幅
struct Bar {
    /// (時刻, その所から次までの幅, 臨時記号の分の左の余白)
    columns: Vec<(Tick, f32, f32)>,
    width: f32,
    /// 行の途中で拍子や調が変わるときに、小節の頭に書く記号の幅（`turn` と `time` の分）
    lead: f32,
    /// 変わる前の調号の数（変わらなければ None）
    turn: Option<i32>,
    time: bool,
}

/// 楽譜にできる小節の数
const MOST_BARS: i64 = 10_000;

/// 曲を楽譜にする
pub fn pages(song: &Song, o: &Options) -> crate::Result<Vec<Page>> {
    let map = song.map();
    let last = song.tracks.iter().filter(|t| o.tracks.as_ref().is_none_or(|v| v.contains(&t.id))).flat_map(|t| raw(song, t)).map(|n| n.1).max().ok_or_else(|| tr!("楽譜にする音符がありません").to_string())?;
    let bars = map.bar_beat((last - 1).max(0)).0 + 1;
    if bars > MOST_BARS {
        return Err(tf!("曲が長すぎて、楽譜にできません ({} 小節まで)", MOST_BARS));
    }
    let parts = parts(song, &map, o, bars);
    if parts.is_empty() {
        return Err(tr!("楽譜にする音符がありません").into());
    }
    // パートが多いほど小さくして、1 ページに 2 行は入るように
    let auto = match parts.iter().map(|p| p.staves.len()).sum::<usize>() { 0..=2 => 5.0, 3..=5 => 4.4, 6..=8 => 3.7, _ => 3.3 };
    let margin = 42.0;
    // 段の中の、五線の上の線の位置（「間」の単位）
    let mut tops = Vec::new();
    let mut deep = 0.0;
    for (i, p) in parts.iter().enumerate() {
        for (k, st) in p.staves.iter().enumerate() {
            if i + k > 0 {
                deep += if k > 0 { 10.5 } else { 11.5 };
            }
            tops.push(deep);
            if st.lyrics {
                deep += 3.0;
            }
        }
    }
    deep += 4.0;
    let named = o.chords && !song.chords.is_empty();
    // いちばん上の段の、高い音や棒の上に空ける分
    let over = |v: &mut dyn Iterator<Item = &Mark>| (v.filter(|m| !m.keys.is_empty()).map(|m| reach(parts[0].staves[0].clef, m, song.key_at(m.at))).fold(0.0, f32::max) + 0.5).max(1.9);
    let above = |over: f32| over + if named { 4.6 } else { 2.6 };
    // 段が多くて 1 行が紙に入らないときは、入るまで小さくする
    let title = if o.title.is_empty() { 0.0 } else { 34.0 } + if o.author.is_empty() { 0.0 } else { 14.0 };
    let most = (o.paper.1 - margin * 2.0 - title) / (above(over(&mut parts[0].staves[0].marks.iter())) + deep + 5.0);
    if most < SMALLEST {
        return Err(tr!("トラックが多くて、1 枚の紙に入りません。トラックを減らすか、紙を縦にするか、パートごとに分けてください").into());
    }
    let o = &Options { space: if o.space > 0.0 { o.space } else { auto }.min(most), ..o.clone() };
    let s = o.space;
    let tops: Vec<f32> = tops.iter().map(|y| y * s).collect();
    let many = parts.len() > 1;
    let left = margin + if many { 58.0 } else if parts[0].staves.len() > 1 { 10.0 } else { 0.0 };
    let right = o.paper.0 - margin;
    let word = s * 2.0;

    // 小節ごとの幅
    let staves: Vec<&Staff> = parts.iter().flat_map(|p| &p.staves).collect();
    let mut by_bar: Vec<Vec<Vec<&Mark>>> = vec![vec![vec![]; staves.len()]; bars as usize];
    for (k, st) in staves.iter().enumerate() {
        for m in &st.marks {
            by_bar[map.bar_beat(m.at).0 as usize][k].push(m);
        }
    }
    let measure = |bar: i64| -> Bar {
        let end = map.bar_start(bar + 1);
        let here = &by_bar[bar as usize];
        let mut at: BTreeSet<Tick> = here.iter().flatten().filter(|m| !m.whole).map(|m| m.at).collect();
        at.insert(map.bar_start(bar));
        let at: Vec<Tick> = at.into_iter().collect();
        let key = song.key_at(at[0]);
        let sharps = signature(key).0;
        let turn = (bar > 0).then(|| signature(song.key_at(map.bar_start(bar - 1))).0).filter(|old| *old != sharps);
        let time = bar > 0 && beats(&map, bar) != beats(&map, bar - 1);
        let lead = s * (turn.map_or(0.0, |old| key_width(sharps, old) + 0.7) + if time { 2.6 } else { 0.0 });
        let mut signs: HashMap<(usize, i32), i32> = HashMap::new();
        let columns = at
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let d = (at.get(i + 1).copied().unwrap_or(end) - t) as f32 / TICKS as f32;
                let mut w = (2.0 + 1.35 * (d / 0.25).max(0.5).log2()) * s;
                let mut pad = 0.0f32;
                for (k, m) in here.iter().enumerate().flat_map(|(k, v)| v.iter().map(move |m| (k, m))).filter(|x| x.1.at == *t) {
                    if staves[k].clef != Clef::Drums {
                        let mut count = 0;
                        for (l, a) in m.keys.iter().map(|x| spell(*x, key)) {
                            // タイで届いた音には、小節が変わっても書かない
                            if m.held && signs.get(&(k, l)).copied().unwrap_or(given(l.rem_euclid(7), sharps)) != a {
                                continue;
                            }
                            count += (signs.insert((k, l), a).unwrap_or(given(l.rem_euclid(7), sharps)) != a) as i32;
                        }
                        if count > 0 {
                            pad = pad.max(s * (0.35 + 0.85 * count as f32));
                        }
                    }
                    if let Some(l) = m.lyric.as_ref().filter(|_| staves[k].lyrics) {
                        w = w.max(wide(l, word) + s * 0.7);
                    }
                }
                (*t, w, pad)
            })
            .collect::<Vec<_>>();
        let chords: f32 = if o.chords { song.chords.iter().filter(|c| c.at >= at[0] && c.at < end).map(|c| wide(&c.chord.name(false), s * 2.2) + s).sum() } else { 0.0 };
        let width = columns.iter().map(|c| c.1 + c.2).sum::<f32>().max(s * 9.0).max(chords) + s * 2.2;
        Bar { columns, width, lead, turn, time }
    };
    let all: Vec<Bar> = (0..bars).map(measure).collect();

    let mut out: Vec<Page> = Vec::new();
    let mut ties = Ties::new();
    let mut pen = Pen { items: Vec::new(), s };
    let mut y = margin;
    if !o.title.is_empty() {
        pen.text(o.paper.0 / 2.0, y + 18.0, 20.0, Align::Center, true, &o.title);
        y += 34.0;
    }
    if !o.author.is_empty() {
        pen.text(right, y + 6.0, 10.0, Align::Right, false, &o.author);
        y += 14.0;
    }
    let mut bar = 0i64;
    while bar < bars {
        let key = song.key_at(map.bar_start(bar));
        let sharps = signature(key).0;
        let time = bar == 0 || beats(&map, bar) != beats(&map, bar - 1);
        // 行の頭で調が変わって、記号がなくなるときは、前の記号を打ち消す
        let old = all[bar as usize].turn.unwrap_or(0);
        let head = s * (3.8 + key_width(sharps, old) + if time { 2.6 } else { 0.6 });
        let room = right - left - head;
        // 入るだけの小節を 1 行に
        let mut n = 0;
        let (mut sum, mut fixed) = (0.0, 0.0);
        while bar + n < bars {
            let b = &all[(bar + n) as usize];
            let lead = if n > 0 { b.lead } else { 0.0 };
            if n > 0 && sum + b.width + fixed + lead > room * 1.06 {
                break;
            }
            (sum, fixed) = (sum + b.width, fixed + lead);
            n += 1;
        }
        let stretch = if bar + n >= bars { ((room - fixed) / sum).min(1.25) } else { (room - fixed) / sum };
        // コード名などは、いちばん上の段の、高い音や棒に重ならない高さに（この行の中では、そろえる）
        let over = over(&mut by_bar[bar as usize..(bar + n) as usize].iter().flat_map(|b| &b[0]).copied());
        let above = s * above(over);
        let step = above + s * (deep + 5.0);
        if y + step > o.paper.1 - margin && !(out.is_empty() && bar == 0) {
            out.push(Page { w: o.paper.0, h: o.paper.1, items: std::mem::take(&mut pen.items) });
            y = margin;
        }
        let top = y + above;
        let width = head + sum * stretch + fixed;
        system(&mut pen, song, &map, o, &parts, &by_bar[bar as usize..(bar + n) as usize], &all[bar as usize..(bar + n) as usize], bar, bars, (left, top, width, head, stretch), &tops, time, over, &mut ties);
        y += step;
        bar += n;
    }
    out.push(Page { w: o.paper.0, h: o.paper.1, items: pen.items });
    let total = out.len();
    if total > 1 {
        for (i, p) in out.iter_mut().enumerate() {
            p.items.push(Item::Text { at: [p.w / 2.0, p.h - 22.0], size: 9.0, align: Align::Center, bold: false, text: format!("{} / {total}", i + 1) });
        }
    }
    Ok(out)
}

/// 五線の「間」の、読める限りの小ささ（pt）
const SMALLEST: f32 = 1.5;

/// タイの途中の音: (段, 高さ) → (前の音の右の端, 棒の向き)。前の行から続くものは、端が `f32::MAX`
type Ties = HashMap<(usize, u8), (f32, bool)>;

/// 小節の拍子（分子, 分母）
fn beats(map: &TimeMap, bar: i64) -> (u8, u8) {
    let m = map.meter(map.bar_start(bar));
    (m.num, m.den)
}

/// 調号の幅（「間」の単位）。記号のない調に変わるときは、前の記号（`old`）を打ち消す分
fn key_width(sharps: i32, old: i32) -> f32 {
    if sharps == 0 { old } else { sharps }.unsigned_abs() as f32 * 0.95
}

/// 調号を書く（`x` は左の端、`y0` はいちばん上の線）
fn key_signs(pen: &mut Pen, clef: Clef, x: f32, y0: f32, sharps: i32, old: i32) {
    if clef == Clef::Drums {
        return;
    }
    let (n, what) = if sharps == 0 { (old, 0) } else { (sharps, sharps.signum()) };
    // ト音記号での段。ヘ音記号では 2 段下
    let list: [i32; 7] = if n > 0 { [38, 35, 39, 36, 33, 37, 34] } else { [34, 37, 33, 36, 32, 35, 31] };
    for (i, l) in list.iter().take(n.unsigned_abs() as usize).enumerate() {
        let l = l - if clef == Clef::Bass { 14 } else { 0 };
        let at = (x + pen.s * 0.95 * i as f32, y0 + pen.s * (4.0 - (l - clef.low()) as f32 / 2.0));
        pen.put(at, sign(what), 0.95);
    }
}

/// 拍子記号を書く（`x` は真ん中）
fn time_sign(pen: &mut Pen, x: f32, y0: f32, (num, den): (u8, u8)) {
    for (n, d) in [(num, 1.93), (den, 3.93)] {
        pen.text(x, y0 + pen.s * d, pen.s * 2.75, Align::Center, true, n.to_string());
    }
}

/// 音符と棒が、いちばん上の線から、どこまで上に出るか（「間」の単位）
fn reach(clef: Clef, m: &Mark, key: Tonality) -> f32 {
    let line = |k: &u8| if clef == Clef::Drums { drum(*k).0 } else { spell(*k, key).0 };
    let (lo, hi) = m.keys.iter().map(line).fold((i32::MAX, i32::MIN), |a, l| (a.0.min(l), a.1.max(l)));
    let mid = clef.low() + 4;
    let up = clef == Clef::Drums || mid - lo > hi - mid;
    (hi - mid - 4) as f32 / 2.0 + if up && m.base > 0 { 3.6 } else { 0.7 } + if m.tie && !up { 0.7 } else { 0.0 }
}

/// 1 行（全部のパートの五線と、`n` 小節）
#[allow(clippy::too_many_arguments)]
fn system(pen: &mut Pen, song: &Song, map: &TimeMap, o: &Options, parts: &[Part], marks: &[Vec<Vec<&Mark>>], bars: &[Bar], first: i64, count: i64, (left, top, width, head, stretch): (f32, f32, f32, f32, f32), tops: &[f32], time: bool, over: f32, ties: &mut Ties) {
    let s = o.space;
    let right = left + width;
    let staves: Vec<&Staff> = parts.iter().flat_map(|p| &p.staves).collect();
    // 場面とテンポは、コード名の上
    let label = over + if o.chords && !song.chords.is_empty() { 3.2 } else { 0.3 };
    let bottom = top + tops.last().unwrap() + s * 4.0;
    let key = song.key_at(map.bar_start(first));
    let sharps = signature(key).0;
    for (st, t) in staves.iter().zip(tops) {
        let y0 = top + t;
        for l in 0..5 {
            pen.line((left, y0 + l as f32 * s), (right, y0 + l as f32 * s), 0.11);
        }
        let x = left + s * 1.8;
        match st.clef {
            Clef::Treble => pen.put((x, y0 + s * 3.0), treble(), 1.0),
            Clef::Bass => pen.put((x - s * 0.2, y0 + s), bass(), 1.0),
            Clef::Drums => pen.put((x, y0 + s * 2.0), beat_clef(), 1.0),
        }
        if st.octave != 0 {
            pen.text(x - s * 0.2, y0 + s * if st.octave > 0 { 5.4 } else { -1.4 }, s * 1.5, Align::Center, false, "8");
        }
        let old = bars[0].turn.unwrap_or(0);
        key_signs(pen, st.clef, left + s * 3.9, y0, sharps, old);
        if time {
            let x = left + s * (4.8 + if st.clef == Clef::Drums { 0.0 } else { key_width(sharps, old) });
            time_sign(pen, x, y0, beats(map, first));
        }
    }
    // 左の線と、かっこ・名前
    if staves.len() > 1 {
        pen.line((left, top + tops[0]), (left, bottom), 0.16);
    }
    let mut k = 0;
    for p in parts {
        let (a, b) = (top + tops[k], top + tops[k + p.staves.len() - 1] + s * 4.0);
        if p.staves.len() > 1 {
            let (m, x) = ((a + b) / 2.0, left - s * 0.5);
            let f = |x0: f32, y: f32, w: f32| ((x0 - left) / s, (y - m) / s, w);
            pen.put((left, m), vec![ribbon(&[f(x, a, 0.08), f(x - s * 0.7, a + (m - a) * 0.4, 0.5), f(x - s * 0.35, a + (m - a) * 0.8, 0.3), f(x - s * 1.2, m, 0.06)]), ribbon(&[f(x - s * 1.2, m, 0.06), f(x - s * 0.35, b - (b - m) * 0.8, 0.3), f(x - s * 0.7, b - (b - m) * 0.4, 0.5), f(x, b, 0.08)])], 1.0);
        }
        if parts.len() > 1 {
            // 長い名前は 2 行に
            let (name, more) = halves(&p.name);
            let size = [&name].into_iter().chain(&more).map(|n| 50.0 / wide(n, 1.0).max(1.0)).fold(s * 1.9, f32::min);
            let (x, y) = (left - s * if p.staves.len() > 1 { 2.4 } else { 1.0 }, (a + b) / 2.0 + size * 0.35);
            match more {
                None => pen.text(x, y, size, Align::Right, false, name),
                Some(m) => {
                    pen.text(x, y - size * 0.6, size, Align::Right, false, name);
                    pen.text(x, y + size * 0.6, size, Align::Right, false, m);
                }
            }
        }
        k += p.staves.len();
    }
    if first > 0 {
        pen.text(left, top - s * 1.2, s * 1.5, Align::Left, false, (first + 1).to_string());
    } else {
        // テンポ
        let (x, y) = (left + s * 0.6, top - s * label);
        pen.put((x + s * 0.5, y), vec![oval(0.0, 0.0, 0.6, 0.42, -0.35)], 0.8);
        pen.line((x + s * 0.94, y - s * 0.1), (x + s * 0.94, y - s * 2.5), 0.1);
        pen.text(x + s * 1.6, y + s * 0.3, s * 1.8, Align::Left, true, format!("= {}", (map.bpm(0.0) * 100.0).round() / 100.0));
    }

    let mut x = left + head;
    for (i, (b, m)) in bars.iter().zip(marks).enumerate() {
        let bar = first + i as i64;
        let (from, to) = (map.bar_start(bar), map.bar_start(bar + 1));
        // 行の途中で変わる、調と拍子
        if i > 0 && b.lead > 0.0 {
            let sharps = signature(song.key_at(from)).0;
            for (st, t) in staves.iter().zip(tops) {
                let mut x = x + s * 0.9;
                if let Some(old) = b.turn {
                    key_signs(pen, st.clef, x, top + t, sharps, old);
                    x += s * (key_width(sharps, old) + 0.4);
                }
                if b.time {
                    time_sign(pen, x + s * 0.5, top + t, beats(map, bar));
                }
            }
            x += b.lead;
        }
        let wide_ = b.width * stretch;
        let inner = wide_ - s * 2.2;
        let natural: f32 = b.columns.iter().map(|c| c.1 + c.2).sum();
        let mut at: Vec<(Tick, f32)> = Vec::new();
        let mut p = x + s * 1.4;
        for c in &b.columns {
            let f = inner / natural.max(1.0);
            p += c.2 * f;
            at.push((c.0, p + s * 0.6));
            p += c.1 * f;
        }
        let place = |t: Tick| {
            let i = at.partition_point(|a| a.0 <= t).max(1) - 1;
            let (a, xa) = at[i];
            let (c, xc) = at.get(i + 1).copied().unwrap_or((to, x + wide_ - s * 0.6));
            xa + (xc - xa) * (t - a) as f32 / (c - a).max(1) as f32
        };
        let key = song.key_at(from);
        for (k, st) in staves.iter().enumerate() {
            staff(pen, st, &m[k], k, key, map, (from, to), top + tops[k], &place, (x, x + wide_), ties, right);
        }
        if o.chords {
            for c in song.chords.iter().filter(|c| c.at >= from && c.at < to) {
                pen.text(place(c.at) - s * 0.5, top - s * over, s * 2.2, Align::Left, false, c.chord.name(song.key_at(c.at).flats()));
            }
        }
        for c in song.sections.iter().filter(|c| c.at >= from && c.at < to) {
            let (size, y) = (s * 1.8, top - s * label);
            let name = c.label().to_string();
            let x = if bar == 0 { place(c.at) + s * 12.0 } else { place(c.at) - s * 0.6 };
            let w = wide(&name, size) + s;
            pen.text(x + s * 0.5, y + s * 0.3, size, Align::Left, true, name);
            for (a, b) in [((x, y - s * 1.5), (x + w, y - s * 1.5)), ((x + w, y - s * 1.5), (x + w, y + s * 0.9)), ((x + w, y + s * 0.9), (x, y + s * 0.9)), ((x, y + s * 0.9), (x, y - s * 1.5))] {
                pen.line(a, b, 0.1);
            }
        }
        x += wide_;
        // 小節の線（パートごと）。曲の終わりは二重に
        let mut k = 0;
        for p in parts {
            let (a, b) = (top + tops[k], top + tops[k + p.staves.len() - 1] + s * 4.0);
            if bar + 1 == count {
                pen.line((x - s * 0.8, a), (x - s * 0.8, b), 0.16);
                pen.line((x - s * 0.22, a), (x - s * 0.22, b), 0.5);
            } else {
                pen.line((x, a), (x, b), 0.16);
            }
            k += p.staves.len();
        }
    }
}

/// 1 小節の 1 段
#[allow(clippy::too_many_arguments)]
fn staff(pen: &mut Pen, st: &Staff, marks: &[&Mark], k: usize, key: Tonality, map: &TimeMap, (from, to): (Tick, Tick), top: f32, place: &dyn Fn(Tick) -> f32, (x0, x1): (f32, f32), ties: &mut Ties, right: f32) {
    let s = pen.s;
    let low = st.clef.low();
    let y = |l: i32| top + s * 4.0 - (l - low) as f32 * s / 2.0;
    let sharps = signature(key).0;
    let mut signs: HashMap<i32, i32> = HashMap::new();
    // 連桁の組: 同じ拍の中の、旗の付く音
    let m = map.meter(from);
    let beat = if m.den == 8 && m.num % 3 == 0 && m.num > 3 { TICKS * 3 / 2 } else { m.beat_len().max(TICKS / 2) };
    // 8 分音符だけなら、2 拍をまとめる
    let wide_ok = |t: Tick| {
        let a = from + (t - from) / (beat * 2) * beat * 2;
        m.den == 4 && m.num % 2 == 0 && marks.iter().filter(|n| n.at >= a && n.at < a + beat * 2).all(|n| n.base == 3 && !n.triplet && !n.keys.is_empty() && n.dots == 0)
    };
    let mut groups: Vec<Vec<&Mark>> = Vec::new();
    for n in marks {
        let g = |t: Tick| {
            if m.den == 8 && beat < TICKS {
                // 5/8・7/8 などは、2 つずつ（奇数なら、最後だけ 3 つ）
                ((t - from) / (beat * 2)).min(m.num as Tick / 2 - 1).max(0)
            } else if wide_ok(t) {
                (t - from) / (beat * 2) * 2
            } else {
                (t - from) / beat
            }
        };
        let join = n.base >= 3 && !n.keys.is_empty() && groups.last().is_some_and(|v| v.last().is_some_and(|p| p.base >= 3 && !p.keys.is_empty() && g(p.at) == g(n.at) && p.triplet == n.triplet));
        if join { groups.last_mut().unwrap().push(n) } else { groups.push(vec![n]) }
    }
    // 3 連符の、書いた所（連桁の組の番号・時刻・x・上の端・下の端・棒が上か）
    let mut trios: Vec<(usize, Tick, f32, f32, f32, Option<bool>)> = Vec::new();
    for (no, g) in groups.iter().enumerate() {
        if g[0].keys.is_empty() {
            let n = g[0];
            let x = if n.whole { (x0 + x1) / 2.0 } else { place(n.at) };
            if n.triplet {
                trios.push((no, n.at, x, top + s * 0.7, top + s * 3.3, None));
            }
            pen.put((x, top + s * 2.0), rest(n.base), 1.0);
            if n.dots > 0 {
                pen.put((x + s * 1.1, top + s * 1.5), vec![oval(0.0, 0.0, 0.2, 0.2, 0.0)], 1.0);
            }
            continue;
        }
        // それぞれの音の (段の番号, バツか, 臨時記号)
        let heads: Vec<Vec<(i32, bool, i32, u8)>> = g
            .iter()
            .map(|n| {
                let mut v: Vec<_> = n.keys.iter().map(|x| if st.clef == Clef::Drums { let d = drum(*x); (d.0, d.1, 0, *x) } else { let p = spell(*x, key); (p.0, false, p.1, *x) }).collect();
                v.sort_unstable();
                v.dedup_by_key(|h| (h.0, h.2));
                v
            })
            .collect();
        let mid = low + 4;
        let far = heads.iter().flatten().map(|h| h.0 - mid).max_by_key(|d| d.abs()).unwrap_or(0);
        let up = st.clef == Clef::Drums || far < 0;
        // 棒の先
        let xs: Vec<f32> = g.iter().map(|n| place(n.at)).collect();
        let side = if up { 0.55 * s } else { -0.55 * s };
        let near = |h: &[(i32, bool, i32, u8)]| if up { y(h.last().unwrap().0) } else { y(h[0].0) };
        let sign_ = if up { -1.0 } else { 1.0 };
        let mut ends: Vec<f32> = heads.iter().map(|h| near(h) + sign_ * s * 3.4).collect();
        let beam = g.len() > 1;
        if beam {
            // 傾きは、はじめと終わりの音の差から、ゆるやかに
            let n = g.len() - 1;
            let slope = ((near(&heads[n]) - near(&heads[0])) * 0.5).clamp(-s * 1.2, s * 1.2) / (xs[n] - xs[0]).max(1.0);
            let line = |i: usize, c: f32| c + slope * (xs[i] - xs[0]);
            let c = (0..=n).map(|i| near(&heads[i]) + sign_ * s * 3.0 - slope * (xs[i] - xs[0])).fold(if up { f32::MAX } else { f32::MIN }, |a, b| if up { a.min(b) } else { a.max(b) });
            ends = (0..=n).map(|i| line(i, c)).collect();
        }
        for (i, n) in g.iter().enumerate() {
            let x = xs[i];
            let h = &heads[i];
            // 臨時記号
            let mut shift = 0.0;
            for (l, _, a, key_) in h.iter().rev().filter(|_| st.clef != Clef::Drums) {
                let now = *signs.get(l).unwrap_or(&given(l.rem_euclid(7), sharps));
                // タイで届いた音には書かない（同じ小節の、次の同じ音には書く）
                if now != *a && !(n.held && ties.contains_key(&(k, *key_))) {
                    pen.put((x - s * (1.25 + shift), y(*l)), sign(*a), 0.95);
                    shift += 0.85;
                    signs.insert(*l, *a);
                }
            }
            let mut before: Option<(i32, bool)> = None;
            // 付点: 同じ列に、線の間へ。ふさがっていれば、下の間へ
            let next_to = h.windows(2).any(|w| w[1].0 - w[0].0 == 1);
            let mut dots: BTreeSet<i32> = BTreeSet::new();
            if n.dots > 0 {
                for (l, ..) in h.iter().rev() {
                    let gap = l + if (l - low) % 2 == 0 { 1 } else { 0 };
                    let gap = if dots.contains(&gap) { gap - 2 } else { gap };
                    if dots.insert(gap) {
                        pen.put((x + s * if next_to && up { 2.2 } else { 1.15 }, y(gap)), vec![oval(0.0, 0.0, 0.2, 0.2, 0.0)], 1.0);
                    }
                }
            }
            let order: Vec<_> = if up { h.iter().collect() } else { h.iter().rev().collect() };
            for (l, cross, _, key_) in order {
                // 隣り合う段の音は、棒の反対側に
                let other = before.is_some_and(|(b, o)| (b - l).abs() == 1 && !o);
                before = Some((*l, other));
                let hx = x + if other { side * 2.0 } else { 0.0 };
                let hy = y(*l);
                let mut e = low - 2;
                while e >= *l {
                    pen.line((hx - s * 0.95, y(e)), (hx + s * 0.95, y(e)), 0.13);
                    e -= 2;
                }
                let mut e = low + 10;
                while e <= *l {
                    pen.line((hx - s * 0.95, y(e)), (hx + s * 0.95, y(e)), 0.13);
                    e += 2;
                }
                if *cross {
                    pen.line((hx - s * 0.45, hy - s * 0.42), (hx + s * 0.45, hy + s * 0.42), 0.15);
                    pen.line((hx - s * 0.45, hy + s * 0.42), (hx + s * 0.45, hy - s * 0.42), 0.15);
                } else {
                    let v = match n.base {
                        0 => [oval(0.0, 0.0, 0.82, 0.5, 0.0), oval(0.0, 0.0, 0.32, 0.42, -0.5)].concat(),
                        1 => [oval(0.0, 0.0, 0.64, 0.44, -0.4), oval(0.0, 0.0, 0.52, 0.2, -0.55)].concat(),
                        _ => oval(0.0, 0.0, 0.64, 0.44, -0.4),
                    };
                    pen.put((hx, hy), vec![v], 1.0);
                }
                // タイ: 前から届いたものと、次へ
                let bend = if up { 1.0 } else { -1.0 };
                let arc = |pen: &mut Pen, a: f32, b: f32| {
                    let w = (b - a) / s;
                    let d = (0.35 + w * 0.06).min(1.0) * bend;
                    pen.put((a, hy + s * 0.55 * bend), vec![ribbon(&[(0.0, 0.0, 0.05), (w * 0.25, d * 0.8, 0.16), (w * 0.5, d, 0.2), (w * 0.75, d * 0.8, 0.16), (w, 0.0, 0.05)])], 1.0);
                };
                if let Some((a, _)) = ties.remove(&(k, *key_)) {
                    let a = if a > hx { x0 - s * 0.6 } else { a };
                    arc(pen, a, hx - s * 0.4);
                }
                if n.tie {
                    ties.insert((k, *key_), (hx + s * 0.4, up));
                    // 行の終わりで切れるもの
                    if x1 >= right - 0.5 && n.at + n.len >= to {
                        arc(pen, hx + s * 0.4, right - s * 0.2);
                        ties.insert((k, *key_), (f32::MAX, up));
                    }
                }
            }
            if n.base > 0 {
                let start = if up { y(h[0].0) } else { y(h.last().unwrap().0) };
                pen.line((x + side, start), (x + side, ends[i]), 0.12);
            }
            if n.base >= 3 && !beam {
                for f in 0..n.base - 2 {
                    pen.put((x + side, ends[i] + f as f32 * s * 0.8 * -sign_), vec![flag(up)], 1.0);
                }
            }
            if let Some(l) = n.lyric.as_ref().filter(|l| st.lyrics && !matches!(l.as_str(), "-" | "+")) {
                pen.text(x, top + s * 8.2, s * 2.0, Align::Center, false, l.as_str());
            }
        }
        if beam {
            let thick = s * 0.5 * -sign_;
            for level in 0..3u8 {
                let has = |i: usize| g[i].base >= 3 + level;
                let off = level as f32 * s * 0.75 * -sign_;
                let mut i = 0;
                while i < g.len() {
                    if !has(i) {
                        i += 1;
                        continue;
                    }
                    let mut j = i;
                    while j + 1 < g.len() && has(j + 1) {
                        j += 1;
                    }
                    let at = |i: usize| (xs[i] + side, ends[i] + off);
                    let (a, b) = if i == j {
                        // 1 つだけなら、短い線（後ろの音の側へ）
                        let to = if i > 0 { i - 1 } else { i + 1 };
                        let (p, q) = (at(i), at(to));
                        let f = (s * 1.1 / (q.0 - p.0).abs()).min(1.0);
                        (p, (p.0 + (q.0 - p.0) * f, p.1 + (q.1 - p.1) * f))
                    } else {
                        (at(i), at(j))
                    };
                    pen.items.push(Item::Path(poly(&[a, b, (b.0, b.1 + thick), (a.0, a.1 + thick)])));
                    i = j + 1;
                }
            }
        }
        for (i, n) in g.iter().enumerate().filter(|(_, n)| n.triplet) {
            let (lo, hi) = (y(heads[i][0].0) + s * 0.5, y(heads[i].last().unwrap().0) - s * 0.5);
            trios.push((no, n.at, xs[i] + side, hi.min(ends[i]), lo.max(ends[i]), Some(up)));
        }
    }
    // 3 連符の「3」: 同じ拍の中のものをまとめて 1 つ。連桁でつながっていなければ、かっこも
    for v in trios.chunk_by(|a, b| (a.1 - from) / TICKS == (b.1 - from) / TICKS) {
        let up = v.iter().find_map(|t| t.5).unwrap_or(true);
        let (a, b) = (v[0].2, v[v.len() - 1].2);
        // 五線の外に
        let edge = if up { v.iter().map(|t| t.3).fold(top + s * 0.2, f32::min) } else { v.iter().map(|t| t.4).fold(top + s * 3.8, f32::max) };
        let mid = (a + b) / 2.0;
        if groups[v[0].0].len() == v.len() && v.len() > 1 {
            pen.text(mid, edge + s * if up { -0.5 } else { 1.7 }, s * 1.7, Align::Center, false, "3");
            continue;
        }
        let out = if up { -1.0 } else { 1.0 };
        let line = edge + s * 1.1 * out;
        pen.text(mid, line + s * 0.6, s * 1.7, Align::Center, false, "3");
        for (end, dir) in [(a - s * 0.7, 1.0), (b + s * 0.7, -1.0)] {
            pen.line((end, line - s * 0.5 * out), (end, line), 0.1);
            if (mid - end) * dir > s * 0.8 {
                pen.line((end, line), (mid - s * 0.7 * dir, line), 0.1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::Scale;

    fn parts_of(from: i64, to: i64) -> Vec<(i64, i64)> {
        cut(from, to, 48, 12, false)
    }

    /// 長い名前は真ん中で 2 つに。タイ語は、母音や声調の記号の前で切らない
    #[test]
    fn long_names_are_cut_between_letters() {
        assert_eq!(halves("あいうえおかきく"), ("あいうえ".into(), Some("おかきく".into())));
        assert_eq!(halves("ออร์แกน"), ("ออร์แกน".into(), None));
        let (a, b) = halves("เครื่องเป่าที่ดังที่สุดในวง");
        assert!(wide(&a, 1.0) > 3.0 && !matches!(b.unwrap().chars().next().unwrap(), '\u{0e2f}'..='\u{0e3a}' | '\u{0e45}'..='\u{0e4e}'), "{a}");
    }

    #[test]
    fn lengths_are_cut_so_that_beats_can_be_seen() {
        assert_eq!(parts_of(0, 48), [(0, 48)]);
        assert_eq!(parts_of(0, 30), [(0, 24), (24, 6)]);
        assert_eq!(parts_of(6, 18), [(6, 12)]);
        assert_eq!(parts_of(3, 12), [(3, 6), (9, 3)]);
        assert_eq!(parts_of(0, 9), [(0, 9)]);
        // 6/8: 拍 (付点 4 分) をまたぐ音は、分けてタイに
        let six = |a, b| cut(a, b, 36, 18, false);
        assert_eq!((six(0, 24), six(0, 36), six(12, 36)), (vec![(0, 18), (18, 6)], vec![(0, 36)], vec![(12, 6), (18, 18)]));
        // 休符は、拍ごとに
        assert_eq!((cut(6, 36, 36, 12, true), cut(12, 48, 48, 12, true), cut(0, 18, 48, 12, true)), (vec![(6, 6), (12, 12), (24, 12)], vec![(12, 12), (24, 24)], vec![(0, 12), (12, 6)]));
        // 3 連
        assert_eq!(parts_of(0, 4), [(0, 4)]);
        assert_eq!(parts_of(4, 12), [(4, 8)]);
        // 1 拍と 2/3 は、4 分音符と、3 連の 4 分音符
        assert_eq!((parts_of(0, 20), parts_of(8, 24), parts_of(12, 40)), (vec![(0, 12), (12, 8)], vec![(8, 4), (12, 12)], vec![(12, 24), (36, 4)]));
        // どんな所からでも、すき間なく埋まる
        for (bar, beat) in [(48, 12), (36, 12), (36, 18), (42, 6), (24, 24)] {
            for (a, b, rest) in (0..bar).flat_map(|a| (a + 1..=bar).flat_map(move |b| [(a, b, false), (a, b, true)])) {
                let v = cut(a, b, bar, beat, rest);
                assert_eq!((v[0].0, v.iter().map(|x| x.1).sum::<i64>()), (a, b - a));
                assert!(v.windows(2).all(|w| w[0].0 + w[0].1 == w[1].0));
            }
        }
    }

    #[test]
    fn notes_are_spelled_by_the_key() {
        let k = |t, s| Tonality::new(t, s);
        // C4 = 28
        assert_eq!(spell(60, k(0, Scale::Major)), (28, 0));
        assert_eq!(spell(66, k(7, Scale::Major)), (31, 1));
        assert_eq!(spell(70, k(5, Scale::Major)), (34, -1));
        assert_eq!(spell(70, k(0, Scale::Major)), (34, -1));
        // 短調の導音
        assert_eq!(spell(68, k(9, Scale::Minor)), (32, 1));
        assert_eq!(spell(61, k(2, Scale::Minor)), (28, 1));
        // 嬰ヘ長調のミ♯
        assert_eq!(spell(65, k(6, Scale::Major)), (30, 1));
        assert_eq!(spell(59, k(0, Scale::Major)), (27, 0));
        assert_eq!((given(3, 1), given(0, 1), given(6, -1), given(2, -1), given(2, -2)), (1, 0, -1, 0, -1));
    }

    use crate::model::{Clip, KeyAt, Note};
    use crate::time::Meter;
    use std::sync::Arc;

    fn song_of(notes: &[(f64, f64, u8)]) -> Song {
        let v: Vec<Note> = notes.iter().map(|(a, l, k)| Note::new(crate::beats(*a), crate::beats(*l), *k, 90)).collect();
        let end = v.iter().map(Note::end).max().unwrap();
        Song { tracks: vec![Arc::new(Track { id: "t1".into(), clips: vec![Arc::new(Clip::notes(0, end, v))], ..Default::default() })], ..Default::default() }
    }

    fn drawn(s: &Song, o: &Options) -> Vec<Page> {
        pages(s, o).unwrap()
    }

    fn texts(p: &[Page], what: &str) -> usize {
        p.iter().flat_map(|p| &p.items).filter(|i| matches!(i, Item::Text { text, .. } if text == what)).count()
    }

    /// 記号の形の数（♯・♭・♮ など。`sign` で描いたもの）
    fn signs(p: &[Page], what: i32) -> usize {
        let pat = sign(what);
        let kind = |v: &[Seg]| v.iter().map(std::mem::discriminant).collect::<Vec<_>>();
        let items: Vec<&Item> = p.iter().flat_map(|p| &p.items).collect();
        let wide = |v: &[Seg]| { let xs: Vec<f32> = v.iter().filter_map(|s| if let Seg::M(x, _) | Seg::L(x, _) = s { Some(*x) } else { None }).collect(); xs.iter().copied().fold(f32::MIN, f32::max) - xs.iter().copied().fold(f32::MAX, f32::min) };
        items.windows(pat.len()).filter(|w| {
            let v: Vec<&Vec<Seg>> = w.iter().filter_map(|i| if let Item::Path(v) = i { Some(v) } else { None }).collect();
            v.len() == pat.len() && v.iter().zip(&pat).all(|(a, b)| kind(a) == kind(b)) && {
                let k = wide(v[0]) / wide(&pat[0]);
                v.iter().zip(&pat).all(|(a, b)| (wide(a) / wide(b) / k - 1.0).abs() < 0.02)
            }
        }).count()
    }

    #[test]
    fn triplets_are_marked_even_with_rests() {
        let t = 1.0 / 3.0;
        // 3 つの 8 分・休みと裏・のばして裏・3/8 が入ったあと
        for (notes, meters, want) in [
            (vec![(0.0, t, 60), (t, t, 62), (2.0 * t, t, 64), (1.0, 3.0, 65)], vec![], 1),
            (vec![(2.0 * t, t, 60), (1.0, 1.0, 62), (2.0 + 2.0 * t, t, 60), (3.0, 1.0, 62)], vec![], 2),
            (vec![(0.0, 1.0 + 2.0 * t, 60), (1.0 + 2.0 * t, t, 62), (2.0, 2.0, 64)], vec![], 1),
            (vec![(0.0, 1.5, 60), (1.5, t, 62), (1.5 + t, t, 64), (1.5 + 2.0 * t, t, 65), (2.5, 2.0, 67)], vec![Meter { bar: 0, num: 3, den: 8 }, Meter { bar: 1, num: 4, den: 4 }], 1),
        ] {
            let mut s = song_of(&notes);
            if !meters.is_empty() {
                s.meter = meters;
            }
            assert_eq!(texts(&drawn(&s, &Options::default()), "3") - s.meter.iter().filter(|m| m.num == 3).count(), want, "{notes:?}");
        }
    }

    #[test]
    fn changes_of_key_and_meter_are_written_where_they_happen() {
        let list: Vec<(f64, f64, u8)> = (0..32).map(|i| (i as f64, 1.0, 66)).collect();
        let mut s = song_of(&list);
        let plain = drawn(&s, &Options::default());
        // ハ長調のファ♯は、小節ごとに書く
        assert_eq!((signs(&plain, 1), texts(&plain, "2"), plain.len()), (8, 0, 1));
        s.keys = vec![KeyAt::default(), KeyAt { at: TICKS * 8, key: Tonality::new(2, Scale::Major) }, KeyAt { at: TICKS * 16, key: Tonality::default() }];
        s.meter = vec![Meter { bar: 0, num: 4, den: 4 }, Meter { bar: 4, num: 2, den: 4 }];
        let p = drawn(&s, &Options::default());
        // ニ長調の 2 小節には付かず、調号の 2 つ (行の頭にも来れば、もう 2 つ)。そのあと、打ち消す 2 つ
        let sharp = signs(&p, 1);
        assert!(sharp >= 2 + 2 + 8 && (sharp - 12) % 2 == 0, "{sharp}");
        assert!(signs(&p, 0) >= 2 && texts(&p, "2") >= 1, "{} {}", signs(&p, 0), texts(&p, "2"));
        assert!(p[0].items.iter().all(|i| if let Item::Line(a, b, _) = i { a[0].max(b[0]) <= 595.28 - 41.0 } else { true }));
    }

    #[test]
    fn a_held_note_does_not_hide_the_next_sharp() {
        // ファ♯を次の小節へのばし、同じ小節でもう一度
        let s = song_of(&[(3.0, 2.0, 66), (5.0, 1.0, 66), (6.0, 2.0, 64)]);
        assert_eq!(signs(&drawn(&s, &Options::default()), 1), 2);
    }

    #[test]
    fn ties_go_on_to_the_next_line() {
        let list: Vec<(f64, f64, u8)> = (0..80).flat_map(|b| [(b as f64 * 4.0, 1.0, 60), (b as f64 * 4.0 + 1.0, 1.0, 62), (b as f64 * 4.0 + 2.0, 1.0, 64)]).chain([(0.0, 0.0, 0)]).filter(|n| n.1 > 0.0).collect();
        let arcs = |s: &Song| -> usize { drawn(s, &Options::default()).iter().flat_map(|p| &p.items).filter(|i| matches!(i, Item::Path(v) if v.len() == 83)).count() };
        let mut held = list.clone();
        held.iter_mut().filter(|n| n.2 == 64).for_each(|n| n.1 = 2.5);
        held.iter_mut().filter(|n| n.2 == 60 && n.0 > 0.0).for_each(|n| (n.0, n.1) = (n.0 + 0.5, 0.5));
        let (a, b) = (arcs(&song_of(&list)), arcs(&song_of(&held)));
        // 80 本のタイのうち、行をまたぐものは 2 つの弧に
        let lines = drawn(&song_of(&held), &Options::default()).iter().flat_map(|p| &p.items).filter(|i| matches!(i, Item::Text { align: Align::Left, bold: false, .. })).count();
        assert!(lines > 5 && b - a == 80 + lines, "{a} {b} {lines}");
    }

    #[test]
    fn many_parts_shrink_to_fit_the_paper() {
        let one = song_of(&[(0.0, 4.0, 60), (4.0, 4.0, 72)]);
        let many = |n: usize| Song { tracks: (0..n).map(|i| Arc::new(Track { id: format!("t{i}"), ..one.tracks[0].as_ref().clone() })).collect(), ..one.clone() };
        for n in [1, 8, 21, 40] {
            let o = Options { title: "曲".into(), author: "だれか".into(), space: 6.0, ..Default::default() };
            let p = drawn(&many(n), &o);
            let low = p.iter().flat_map(|p| &p.items).map(|i| match i { Item::Line(a, b, _) => a[1].max(b[1]), Item::Text { at, .. } => at[1], _ => 0.0 }).fold(0.0, f32::max);
            assert!(low < o.paper.1 - 20.0, "{n} {low}");
        }
        assert!(pages(&many(100), &Options::default()).is_err());
    }
}

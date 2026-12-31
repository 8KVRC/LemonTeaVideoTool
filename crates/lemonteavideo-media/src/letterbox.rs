//! 映像に焼き付いた帯 (レターボックス。上下・左右・四方 (額縁)・片側だけのもの) を見つけ、切り抜く範囲を決める。「変換」で使う。
//!
//! 誤って絵を削るのがいちばん困るので、「端が黒い」だけでは帯とみなさない (暗いライブの録画では、端がずっと黒いことがよくある):
//! - 動画の全体から取り出したどのコマでも、端が同じ色で平ら (`Edge::at` のいちばん小さいもの)
//! - 境目がまっすぐ: そこから絵が始まるコマがいくつもあり、しかも、端から端まで一度に始まる (`Edge::wide`)
//! - 上下・左右の片側だけの帯・黒でない帯は、もっとはっきりしているときだけ
//!
//! 読むのはキーフレームだけなので、長い動画でもすぐ終わる。端まで絵のあるコマが見つかれば、そこでやめる。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use lemonteavideo_core::source::Crop;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// 帯の太さ (ファイルに書かれた画素で。回して見せる映像では、回す前の向き)
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Bars {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

/// 見つけた帯
#[derive(Clone, PartialEq, Debug)]
pub struct Letterbox {
    pub bars: Bars,
    /// 確かめるための絵
    pub sample: Sample,
}

/// 縮めた 1 コマ (RGB、1 画素 3 バイト。回す前の向き)
#[derive(Clone, PartialEq, Default)]
pub struct Sample {
    pub width: u32,
    pub height: u32,
    pub rgb: std::sync::Arc<Vec<u8>>,
}

impl std::fmt::Debug for Sample {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.width, self.height)
    }
}

// ---------------------------------------------------------------------------
// 比率
// ---------------------------------------------------------------------------

/// よく使われる縦横比 (横長の向き。縦長は逆数) と、その呼び名。1.85・1.90・2.39 は、映画館に配るデータ (DCP) の画素数の比
/// (Flat 1998x1080・Full 2048x1080・Scope 2048x858 = 2.387)
const RATIOS: [(f64, &str); 26] = [
    (1.0, "1:1"),
    (5.0 / 4.0, "5:4"),
    (4.0 / 3.0, "4:3"),
    (1.375, "1.37:1"),
    (1.43, "1.43:1"),
    (3.0 / 2.0, "3:2"),
    (14.0 / 9.0, "14:9"),
    (16.0 / 10.0, "16:10"),
    (1.66, "1.66:1"),
    (5.0 / 3.0, "5:3"),
    (16.0 / 9.0, "16:9"),
    (1998.0 / 1080.0, "1.85:1"),
    (2048.0 / 1080.0, "1.90:1"),
    (2.0, "2:1"),
    // スマートフォンの画面 (縦に撮った画面を、黒い帯で囲んだ録画も多い)
    (18.5 / 9.0, "18.5:9"),
    (19.0 / 9.0, "19:9"),
    (19.5 / 9.0, "19.5:9"),
    (2.2, "2.20:1"),
    (20.0 / 9.0, "20:9"),
    (2.35, "2.35:1"),
    (64.0 / 27.0, "21:9"),
    (2048.0 / 858.0, "2.387:1"),
    (2.4, "2.40:1"),
    (2.55, "2.55:1"),
    (2.76, "2.76:1"),
    (32.0 / 9.0, "32:9"),
];

/// この割合まで近ければ、決まった比率に合わせる
const NEAR: f64 = 0.03;
/// この割合まで合っていれば、もう削らない (幅 1920 で 3 画素)
const SAME: f64 = 0.0015;

/// 縦横比 `r` (横 / 縦) に、ずれ `near` までで近い、決まった比率 (横長の向きの比率, 呼び名)
fn standard(r: f64, near: f64) -> Option<(f64, &'static str)> {
    let long = r.max(1.0 / r);
    let off = |v: f64| (v / long - 1.0).abs();
    RATIOS.into_iter().min_by(|a, b| off(a.0).total_cmp(&off(b.0))).filter(|x| off(x.0) <= near)
}

/// 縦横比 `r` (横 / 縦) の呼び名 (「2.387:1」「16:9」。縦長は「9:16」)
pub fn ratio_name(r: f64) -> String {
    let name = standard(r, 0.004).map_or_else(|| format!("{:.2}:1", r.max(1.0 / r)), |x| x.1.to_string());
    if r < 1.0 { name.split_once(':').map(|(a, b)| format!("{b}:{a}")).unwrap_or(name) } else { name }
}

/// 切り抜く範囲と、見せるときの縦横比 (横 / 縦)
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Trim {
    pub crop: Crop,
    pub ratio: f64,
}

/// 帯 `b` を除いた範囲。決まった比率に近ければ、絵を少しだけ削って、その比率に合わせる。`pixel` は画素の縦横比 (横 / 縦)、
/// `step` は縦の位置をそろえる数 (ふつうは 2。インターレースのまま残すなら 4)
pub fn trim(b: Bars, (w, h): (u32, u32), pixel: f64, step: u32) -> Option<Trim> {
    // 帯が残らないように、内側へそろえる
    let inner = |a: u32, z: u32, n: u32, step: u32| {
        let from = a.div_ceil(step) * step;
        let to = (n - z.min(n)) / step * step;
        (from, to.saturating_sub(from))
    };
    let ((x, cw), (y, ch)) = (inner(b.left, b.right, w, 2), inner(b.top, b.bottom, h, step));
    if cw < 16 || ch < 16 || (x, y, cw, ch) == (0, 0, w / 2 * 2, h / step * step) {
        return None;
    }
    let pixel = if pixel > 0.0 { pixel } else { 1.0 };
    let ratio = |w: u32, h: u32| w as f64 * pixel / h as f64;
    let Some((long, _)) = standard(ratio(cw, ch), NEAR) else {
        return Some(Trim { crop: Crop { x, y, width: cw, height: ch }, ratio: ratio(cw, ch) });
    };
    let want = if ratio(cw, ch) < 1.0 { 1.0 / long } else { long };
    if (ratio(cw, ch) / want - 1.0).abs() <= SAME {
        return Some(Trim { crop: Crop { x, y, width: cw, height: ch }, ratio: ratio(cw, ch) });
    }
    // 横か縦の片方だけを、左右 (上下) から同じだけ削る
    let near = |v: f64, most: u32, step: u32| ((v / step as f64).round() as u32 * step).clamp(step, most);
    let (nw, nh) = if ratio(cw, ch) > want { (near(ch as f64 * want / pixel, cw, 2), ch) } else { (cw, near(cw as f64 * pixel / want, ch, step)) };
    let (x, y) = (x + (cw - nw) / 2 / 2 * 2, y + (ch - nh) / 2 / step * step);
    Some(Trim { crop: Crop { x, y, width: nw, height: nh }, ratio: ratio(nw, nh) })
}

// ---------------------------------------------------------------------------
// 1 コマを調べる
// ---------------------------------------------------------------------------

/// 画素を 8 ビットの 3 つの値 (YUV か RGB) で読むもの
struct Pixels<'a> {
    /// 面ごとの中身・1 行のバイト数・下の行から並ぶときの、最後の行の番号 (圧縮しない RGB の AVI など)
    planes: Vec<(&'a [u8], usize, Option<usize>)>,
    /// 値ごとの (面, 1 画素のバイト数, 位置, 右へずらす数, 16 ビットか, 横・縦の間引き)
    parts: Vec<(usize, usize, usize, u32, bool, u32, u32)>,
    width: u32,
    height: u32,
    rgb: bool,
}

impl<'a> Pixels<'a> {
    /// 読めない形式 (GPU の上のコマ・パレットなど) なら None
    fn new(f: &'a ff::frame::Video) -> Option<Pixels<'a>> {
        use ff::ffi;
        // SAFETY: 形式の説明は、いつまでも残る表の中
        let d = unsafe { ffi::av_pix_fmt_desc_get(f.format().into()).as_ref()? };
        let bad = ffi::AV_PIX_FMT_FLAG_HWACCEL | ffi::AV_PIX_FMT_FLAG_PAL | ffi::AV_PIX_FMT_FLAG_BITSTREAM | ffi::AV_PIX_FMT_FLAG_BE | ffi::AV_PIX_FMT_FLAG_FLOAT | ffi::AV_PIX_FMT_FLAG_BAYER;
        if d.flags & bad as u64 != 0 {
            return None;
        }
        let rgb = d.flags & ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0;
        let n = if d.nb_components >= 3 { 3 } else { 1 };
        let mut parts = Vec::new();
        for (i, c) in d.comp[..n].iter().enumerate() {
            if c.depth < 8 || c.depth > 16 {
                return None;
            }
            let sub = if rgb || i == 0 { (0, 0) } else { (d.log2_chroma_w as u32, d.log2_chroma_h as u32) };
            parts.push((c.plane as usize, c.step as usize, c.offset as usize, c.shift as u32 + c.depth as u32 - 8, c.depth > 8, sub.0, sub.1));
        }
        let planes = (0..f.planes())
            .map(|p| {
                let rows = if rgb || p == 0 || p == 3 { f.height() } else { f.height().div_ceil(1 << d.log2_chroma_h) } as usize;
                // SAFETY: コマの面の場所と 1 行の幅を読むだけ。幅が負なら、先頭の行がいちばん後ろにあり、面の頭はその `rows - 1` 行分手前
                unsafe {
                    let (data, line) = ((*f.as_ptr()).data[p], (*f.as_ptr()).linesize[p] as isize);
                    if data.is_null() || line == 0 || rows == 0 {
                        return None;
                    }
                    let first = if line < 0 { data.offset(line * (rows as isize - 1)) } else { data };
                    Some((std::slice::from_raw_parts(first, line.unsigned_abs() * rows), line.unsigned_abs(), (line < 0).then_some(rows - 1)))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        if parts.iter().any(|p| p.0 >= planes.len()) {
            return None;
        }
        Some(Pixels { planes, parts, width: f.width(), height: f.height(), rgb })
    }

    fn one(&self, k: usize, x: u32, y: u32) -> i32 {
        let (plane, step, offset, shift, wide, sx, sy) = self.parts[k];
        let (data, stride, up) = self.planes[plane];
        let row = (y >> sy) as usize;
        let at = up.map_or(row, |last| last - row) * stride + (x >> sx) as usize * step + offset;
        let v = if wide { u16::from_le_bytes([data[at], data[at + 1]]) as u32 } else { data[at] as u32 };
        (v >> shift) as i32
    }

    fn at(&self, x: u32, y: u32) -> [i32; 3] {
        let a = self.one(0, x, y);
        if self.parts.len() < 3 { [a, 128, 128] } else { [a, self.one(1, x, y), self.one(2, x, y)] }
    }
}

/// 帯の色との差が、これを超えたら絵 (明るさ・色)
const DIFFERENT: [i32; 3] = [10, 8, 8];
/// 圧縮で、境目の内側ににじむ分の差は、ここまで
const STRONG: i32 = 32;
/// 平らな帯の中の、許す差
const FLAT: i32 = 3;
/// 圧縮のにじみの届く幅 (1 ブロックと少し)
const BLOCK: u32 = 18;

/// 1 コマの、1 つの端
#[derive(Clone, Copy, Debug, PartialEq)]
struct Edge {
    /// 端から、絵の始まる所まで (画素)
    at: u32,
    /// `at` から、ぼけた境目を除いた所まで
    full: u32,
    /// そこで一度に絵が始まる割合 (絵のある幅の中で)
    wide: f32,
    /// 途中に何か (字幕など) があっても、その先にある、まっすぐな境目
    wall: Option<u32>,
    /// 帯の色
    color: [i32; 3],
    /// 帯の中が平ら (ノイズもない)
    flat: bool,
    /// 帯の中の明るさ・色が、端から境目まで変わらない (なだらかに変わる背景は、帯ではない)
    even: bool,
}

/// 帯に沿って見た、場所ごとの絵の始まり
struct Scan {
    color: [i32; 3],
    /// 絵とみなす差
    limit: [i32; 3],
    /// 場所ごとの、絵の始まる深さ (なければ `u32::MAX`)
    first: Vec<u32>,
    /// 絵の始まる深さ (どこにもなければ None) と、境目のまっすぐさを見る深さ
    start: Option<u32>,
    wall: Option<u32>,
}

/// 1 コマの 4 つの端 (左・右・上・下)。どこも同じ色のコマなら None
fn edges(p: &Pixels) -> Option<[Edge; 4]> {
    let (w, h) = (p.width, p.height);
    // `along` は帯に沿った向き、`depth` は端からの深さ
    let read = |side: usize, along: u32, depth: u32| match side {
        0 => p.at(depth, along),
        1 => p.at(w - 1 - depth, along),
        2 => p.at(along, depth),
        _ => p.at(along, h - 1 - depth),
    };
    let size = |side: usize| if side < 2 { (h, w) } else { (w, h) };
    // 端の数本は、古い録画で信号のくずが入っていることがあり、圧縮で 1〜2 本だけ明るさの違うこともあるので見ない
    let from = |deep: u32| (deep / 500).max(2);
    // 帯に沿って、500〜1000 か所を見る
    let points = |long: u32| { let step = (long / 640).max(1); (0..long / step).map(move |i| i * step + step / 2) };
    // 境目の、ぼけ・傾きを許す幅
    let blur = |deep: u32| (deep / 540).max(1);
    let scan = |side: usize| {
        let (long, deep) = size(side);
        let from = from(deep);
        let edge: Vec<[i32; 3]> = points(long).map(|a| read(side, a, from)).collect();
        let (mut color, mut limit) = ([0; 3], DIFFERENT);
        for k in 0..3 {
            let mut v: Vec<i32> = edge.iter().map(|e| e[k]).collect();
            let mid = v.len() / 2;
            color[k] = *v.select_nth_unstable(mid).1;
            // ノイズの乗った録画では、帯の中のノイズに合わせて、絵とみなす差を広げる
            let mut off: Vec<i32> = edge.iter().map(|e| (e[k] - color[k]).abs()).collect();
            let most = off.len() * 95 / 100;
            let noise = *off.select_nth_unstable(most).1;
            limit[k] = if p.rgb { DIFFERENT[0] } else { DIFFERENT[k] };
            if noise <= 12 {
                limit[k] = limit[k].max(noise * 2 + 4);
            }
        }
        let differs = |v: [i32; 3], by: [i32; 3]| (0..3).any(|k| (v[k] - color[k]).abs() > by[k]);
        let strong = limit.map(|l| l.max(STRONG));
        let mut first: Vec<u32> = vec![u32::MAX; edge.len()];
        // 絵とみなす場所の数と、まっすぐな境目とみなす数
        let (few, many) = ((first.len() / 100).max(3), first.len() / 4);
        let blur = blur(deep) as usize;
        // 深さごとの、そこから絵の始まった場所の数 (全部と、差のはっきりしたもの)
        let (mut all, mut loud): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        let (mut maybe, mut start, mut wall) = (None::<u32>, None::<u32>, None::<u32>);
        for d in from..(deep / 2).saturating_sub(3) {
            let (mut n, mut clear) = (0, 0);
            for (i, a) in points(long).enumerate() {
                let v = read(side, a, d);
                if first[i] != u32::MAX || !differs(v, limit) {
                    continue;
                }
                // はっきりした差は 2 画素、弱い差は 4 画素続いたら絵 (ノイズは続かない)
                let next = read(side, a, d + 1);
                let sure = differs(v, strong) && differs(next, strong);
                if sure || (1..4).all(|k| differs(read(side, a, d + k), limit)) {
                    first[i] = d;
                    n += 1;
                    clear += sure as usize;
                }
            }
            all.push(n);
            loud.push(clear);
            // 近くで始まった数 (ノイズは広く散らばるので、全体では数えない)
            let near = |v: &[usize], back: usize| v.iter().rev().take(back).sum::<usize>();
            if wall.is_none() && near(&all, blur + 1) >= many {
                let k = all.len().saturating_sub(blur + 1);
                wall = (k..all.len()).find(|i| all[*i] >= few.max(many / 4)).map(|i| from + i as u32);
            }
            if maybe.is_none() && near(&all, BLOCK as usize) >= few {
                maybe = Some(d);
            }
            if let (None, Some(s)) = (start, maybe) {
                start = match wall {
                    // まっすぐな境目のすぐ外に散らばった弱い差は、圧縮のにじみ
                    Some(w) if w <= s + BLOCK && loud[..(w - from) as usize].iter().sum::<usize>() < few => Some(w),
                    Some(_) => Some(s),
                    None => (near(&loud, BLOCK as usize) >= few || d >= s + BLOCK).then_some(s),
                };
            }
            if start.is_some_and(|s| d >= s + blur as u32) && (wall.is_some() || d >= deep * 9 / 20) {
                break;
            }
        }
        Scan { color, limit, first, start, wall }
    };
    let all = [0, 1, 2, 3].map(scan);
    if all.iter().all(|s| s.start.is_none()) {
        return None;
    }
    // 絵の始まる所 (端の色が、はじめからそろっていなければ 0)
    let at = [0, 1, 2, 3].map(|i| all[i].start.map_or(size(i).1 / 2, |s| if s <= from(size(i).1) { 0 } else { s }));
    Some([0, 1, 2, 3].map(|side| {
        let Scan { color, limit, first, start, wall } = &all[side];
        let (long, deep) = size(side);
        // 絵のある幅
        let (a, z) = if side < 2 { (at[2], h - at[3]) } else { (at[0], w - at[1]) };
        let inside: Vec<u32> = points(long).filter(|x| (a..z).contains(x)).collect();
        let wide = start.map_or(0.0, |s| first.iter().filter(|f| **f <= s + blur(deep)).count() as f32 / inside.len().max(1) as f32);
        // ぼけた境目: 少し中の明るさ (帯との差) の 6 割になる所まで進める
        let level = |d: u32| inside.iter().map(|x| (0..3).map(|k| (read(side, *x, d)[k] - color[k]).abs()).max().unwrap_or(0) as i64).sum::<i64>();
        let mut full = at[side];
        if full > 0 && start.is_some() {
            let soft = (deep / 360).max(2);
            let goal = level((full + soft).min(deep / 2)) * 6 / 10;
            while full < at[side] + soft && level(full) < goal {
                full += 1;
            }
        }
        // 境目から 1 ブロックほど離れた所まで
        // 境目で一度に明るくなるなら、圧縮のにじみはもっと内側まで届く (小さい映像では、色の 1 ブロックが 16 画素分ある)。なだらかに
        // 明るくなる背景を帯と間違えないように、はっきりした境目のときだけ。細い帯でも、半分は見る
        let jump = level((at[side] + 2).min(deep / 2)) / inside.len().max(1) as i64;
        let bleed = if jump >= 3 * DIFFERENT[0] as i64 { BLOCK.min(at[side] / 2) } else { 0 };
        let end = at[side].saturating_sub((deep / 100).max(8).max(bleed));
        let (mut n, mut rough, mut even) = (0u32, 0u32, true);
        for d in (from(deep)..end).step_by((end.saturating_sub(from(deep)) / 12).max(1) as usize) {
            let mut sum = [0i32; 3];
            for x in points(long).step_by(4) {
                let v = read(side, x, d);
                n += 1;
                rough += (0..3).any(|k| (v[k] - color[k]).abs() > FLAT) as u32;
                (0..3).for_each(|k| sum[k] += v[k] - color[k]);
            }
            let here = points(long).step_by(4).count().max(1) as i32;
            even &= sum.iter().all(|s| s.abs() <= here * 5 / 2);
        }
        // ノイズに合わせて差を広げたものは、平らではない
        let flat = rough * 100 <= n && (p.rgb || *limit == DIFFERENT);
        Edge { at: at[side], full, wide: wide.min(1.0), wall: *wall, color: *color, flat, even }
    }))
}

// ---------------------------------------------------------------------------
// まとめて決める
// ---------------------------------------------------------------------------

/// 黒か、黒に近い灰色か
fn black(c: [i32; 3], rgb: bool) -> bool {
    if rgb { c.iter().all(|v| *v <= 32) } else { c[0] <= 40 && (c[1] - 128).abs() <= 6 && (c[2] - 128).abs() <= 6 }
}

/// 幅・高さ `deep` の映像で、これより細いものだけなら削らない
fn thin(deep: u32) -> u32 {
    (deep * 7 / 1000).max(4)
}

/// 調べたコマから、帯を決める (なければ None)
fn decide(frames: &[[Edge; 4]], (w, h): (u32, u32), rgb: bool) -> Option<Bars> {
    if frames.is_empty() {
        return None;
    }
    let deep = |side: usize| if side < 2 { w } else { h };
    let least = [0, 1, 2, 3].map(|s| frames.iter().map(|f| f[s].at).min().unwrap_or(0));
    let thin = |s: usize| thin(deep(s));
    // 境目がそこにあると分かるコマ (色の細かさは縦横半分なので、4 画素までは揺れる)
    let slack = |s: usize| (deep(s) / 250).max(4);
    let there = |s: usize| frames.iter().map(move |f| f[s]).filter(move |e| e.at <= least[s] + slack(s));
    let agree = |s: usize, wide: f32| there(s).filter(|e| e.wide >= wide).count();
    let share = |n: usize| n as f64 / frames.len() as f64;
    // 暗い場面では、帯の先の絵まで帯に見えるので、境目の合っているコマだけで見る
    let mostly = |s: usize, f: fn(&Edge) -> bool| there(s).filter(f).count() * 10 >= there(s).count() * 9;
    // いつも黒か、いつも同じ色か
    let dark = |s: usize| there(s).all(|e| black(e.color, rgb));
    let steady = |s: usize| {
        let c = there(s).next().map(|e| e.color).unwrap_or_default();
        dark(s) || there(s).all(|e| (0..3).all(|k| (e.color[k] - c[k]).abs() <= 4))
    };
    let few = frames.len().min(3);
    // 境目が、どのコマでも同じ所にあるか (`wide` は、まっすぐさの平均)
    let fixed = |s: usize, wide: f32| {
        let v: Vec<Edge> = there(s).filter(|e| e.at <= least[s] + 2).collect();
        frames.len() >= 8 && v.len() * 10 >= frames.len() * 9 && v.iter().map(|e| e.wide).sum::<f32>() / v.len() as f32 >= wide
    };
    let ok = |s: usize, other: usize, thin: &dyn Fn(usize) -> u32, sure: bool| {
        if least[s] < thin(s) || !steady(s) || !mostly(s, |e| e.even) {
            return false;
        }
        let pair = least[other] >= thin(other) && least[s].abs_diff(least[other]) <= (deep(s) * 12 / 1000).max(4) && steady(other);
        // 両側にあるものは、一緒に決める (片側だけ削ると、絵がかたよる)
        if pair && !mostly(other, |e| e.even) {
            return false;
        }
        if pair && dark(s) && dark(other) {
            let n = agree(s, 0.5).min(agree(other, 0.5));
            let wide = if sure { 0.25 } else { 0.4 };
            return n >= few && share(n) >= 0.12 || least[s].abs_diff(least[other]) <= 4 && fixed(s, wide) && fixed(other, wide);
        }
        // 黒でない帯は、両側が同じ色で、境目がいつもはっきりしているときだけ
        if pair {
            let n = agree(s, 0.8).min(agree(other, 0.8));
            let color = |s: usize| there(s).next().map(|e| e.color).unwrap_or_default();
            let same = (0..3).all(|k| (color(s)[k] - color(other)[k]).abs() <= 4);
            return same && n >= few && share(n) >= 0.5 && mostly(s, |e| e.flat) && mostly(other, |e| e.flat);
        }
        // 片側だけ (タスクバーの分が黒くなったゲームの録画など)。向かいにも同じ太さの帯があって、その中に字幕などがあるなら、両方残す
        let mirror = frames.iter().filter(|f| f[other].wall.is_some_and(|w| w.abs_diff(least[s]) <= slack(s) * 2)).count();
        let n = agree(s, 0.85);
        dark(s) && mostly(s, |e| e.flat) && least[s] * 10 <= deep(s) * 3 && n >= few && share(n) >= 0.2 && share(mirror) < 0.2
    };
    let judge = |thin: &dyn Fn(usize) -> u32, sure: bool| [ok(0, 1, thin, sure), ok(1, 0, thin, sure), ok(2, 3, thin, sure), ok(3, 2, thin, sure)];
    let mut cut = judge(&thin, false);
    if cut == [false; 4] {
        return None;
    }
    // どこかに帯があるなら、ほかの端にもありそうなので (額縁)、少しゆるく見る。細いものも残さない
    let more = judge(&|_| 2, true);
    (0..4).for_each(|s| cut[s] |= more[s]);
    // 境目がぼけていると、明るさで 1〜2 画素変わる。まん中の値にする
    let size = |s: usize| {
        if !cut[s] {
            return 0;
        }
        let mut v: Vec<u32> = there(s).filter(|e| e.wide >= 0.5).map(|e| e.full).collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(least[s])
    };
    let b = Bars { left: size(0), right: size(1), top: size(2), bottom: size(3) };
    // 残りが小さすぎるものは、帯ではない (黒い所に小さな絵があるだけ)
    let left = (w.saturating_sub(b.left + b.right)) as f64 * (h.saturating_sub(b.top + b.bottom)) as f64 / (w as f64 * h as f64);
    (left >= 0.2).then_some(b)
}

// ---------------------------------------------------------------------------
// 動画から取り出す
// ---------------------------------------------------------------------------

/// 動画のコマを読むもの
struct Reader {
    input: ff::format::context::Input,
    decoder: ff::decoder::Video,
    stream: usize,
    /// 1 秒の、ストリームの時刻の単位
    rate: f64,
    start: f64,
}

impl Reader {
    /// `keys` なら、キーフレームだけを読む
    fn open(path: &Path, stream: Option<u32>, keys: bool) -> Result<Reader> {
        init();
        let input = ff::format::input(path)?;
        let st = crate::video::pick_video(&input, stream).ok_or_else(|| MediaError::Other(tr!("映像ストリームがありません").into()))?;
        let (index, tb) = (st.index(), st.time_base());
        let start = if st.start_time() == ff::ffi::AV_NOPTS_VALUE { 0 } else { st.start_time() };
        let mut ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
        let kind = if keys { ff::threading::Type::Slice } else { ff::threading::Type::Frame };
        ctx.set_threading(ff::threading::Config { kind, count: crate::cpu::decode_threads() });
        let mut decoder = ctx.decoder().video()?;
        if keys {
            // SAFETY: 開いたデコーダーの設定を変えるだけ
            unsafe {
                // (渡すのはキーフレームのパケットだけなので、ほかのコマを飛ばす設定はしない。すると、フィールドごとに書かれた MPEG-2 の
                // 2 枚目のフィールドまで飛ばされて、1 行おきの縞になる)
                // 開いた GOP の頭 (前のコマがないと完全でない) も出す
                (*decoder.as_mut_ptr()).flags |= ff::ffi::AV_CODEC_FLAG_OUTPUT_CORRUPT as i32;
            }
        }
        let rate = tb.denominator() as f64 / tb.numerator().max(1) as f64;
        Ok(Reader { input, decoder, stream: index, rate, start: start as f64 / rate })
    }

    /// `at` 秒 (頭から) の手前のキーフレーム。`fresh` が、その時刻はもう見たと答えたら読まない
    fn key_at(&mut self, at: f64, fresh: &dyn Fn(i64) -> bool) -> Option<ff::frame::Video> {
        let ts = ((self.start + at) * self.rate) as i64;
        // SAFETY: 開いている入力の位置を変えるだけ
        if unsafe { ff::ffi::av_seek_frame(self.input.as_mut_ptr(), self.stream as i32, ts, ff::ffi::AVSEEK_FLAG_BACKWARD as i32) } < 0 {
            return None;
        }
        self.decoder.flush();
        let mut frame = ff::frame::Video::empty();
        let (stream, decoder) = (self.stream, &mut self.decoder);
        // キーフレームが見つからなければ、ほかの場所へ
        for (_, packet) in self.input.packets().filter(|(s, _)| s.index() == stream).take(600).filter(|(_, p)| p.is_key()) {
            if !fresh(packet.pts().or(packet.dts()).unwrap_or(0)) {
                return None;
            }
            // 1 つ渡して、終わりを知らせて押し出す
            let ok = decoder.send_packet(&packet).is_ok() && decoder.send_eof().is_ok() && decoder.receive_frame(&mut frame).is_ok();
            decoder.flush();
            if ok {
                return Some(frame);
            }
        }
        None
    }

    /// 頭から順に、`step` 秒おきのコマを `see` に渡す (`see` が false を返したら終わり。`until` になっても終わる: 大きい映像では、
    /// 次に見るコマまでのデコードだけで何分もかかることがある)。返すのは、どこまで見たか (秒。終わりまでなら無限大)
    fn every(&mut self, step: f64, until: Instant, see: &mut dyn FnMut(&ff::frame::Video) -> bool) -> f64 {
        let mut frame = ff::frame::Video::empty();
        let (stream, rate, start) = (self.stream, self.rate, self.start);
        let mut next = 0.0;
        let mut at = 0.0f64;
        let mut take = |decoder: &mut ff::decoder::Video, at: &mut f64| {
            while decoder.receive_frame(&mut frame).is_ok() {
                let t = frame.timestamp().map_or(next, |t| t as f64 / rate - start);
                *at = at.max(t);
                if t + 1e-6 >= next {
                    next = t + step;
                    if !see(&frame) {
                        return false;
                    }
                }
            }
            true
        };
        for (s, packet) in self.input.packets() {
            if s.index() == stream && self.decoder.send_packet(&packet).is_ok() && !take(&mut self.decoder, &mut at) {
                return at;
            }
            if Instant::now() > until {
                return at;
            }
        }
        if self.decoder.send_eof().is_ok() {
            take(&mut self.decoder, &mut at);
        }
        f64::INFINITY
    }
}

/// はじめに見るコマの数と、帯がありそうなときに、もっと見て確かめる数
const FIRST: usize = 16;
const MORE: usize = 80;
/// それぞれにかけてよい時間（試験では長く。混んでいる PC で、結果が変わらないように）
const SOON: Duration = Duration::from_secs(if cfg!(test) { 120 } else { 6 });

/// `path` の映像 (`stream` はファイルの中の番号) に、帯があるか調べる。`seconds` は長さ
pub fn detect(path: &Path, stream: Option<u32>, seconds: f64) -> Result<Option<Letterbox>> {
    let Seen { frames, size, rgb, best, unsure } = watch(path, stream, seconds)?;
    Ok(decide(&frames, size, rgb).filter(|_| !unsure).zip(best).map(|(bars, (_, sample))| Letterbox { bars, sample }))
}

/// 調べたコマ
#[derive(Default)]
struct Seen {
    frames: Vec<[Edge; 4]>,
    size: (u32, u32),
    rgb: bool,
    /// いちばん絵が端まであるコマと、その度合い (確かめるための絵にする)
    best: Option<(f32, Sample)>,
    /// 時間が足りず、動画の一部しか見ていない (見ていない所には、帯がないかもしれない)
    unsure: bool,
}

impl Seen {
    /// 1 コマを調べて足す
    fn add(this: &Mutex<Seen>, f: &ff::frame::Video) {
        let size = (f.width(), f.height());
        let Some(p) = Pixels::new(f) else { return };
        let Some(e) = edges(&p) else { return };
        let good: f32 = e.iter().map(|e| if e.at > 0 { e.wide } else { 1.0 }).sum();
        let better = this.lock().unwrap().best.as_ref().is_none_or(|b| good > b.0);
        let picture = if better { sample(f) } else { None };
        let mut s = this.lock().unwrap();
        // 途中で大きさの変わる映像は、はじめの大きさのものだけ
        if s.size == (0, 0) {
            (s.size, s.rgb) = (size, p.rgb);
        }
        if s.size == size {
            s.frames.push(e);
            if let Some(b) = picture {
                s.best = Some((good, b));
            }
        }
    }

    /// どの端にも帯がないと、もう分かったか
    fn none_left(&self) -> bool {
        let deep = |s: usize| if s < 2 { self.size.0 } else { self.size.1 };
        (0..4).all(|s| self.frames.iter().any(|f| f[s].at < thin(deep(s))))
    }

    fn found(&self) -> bool {
        !self.none_left() && decide(&self.frames, self.size, self.rgb).is_some()
    }

    /// 帯のきざしがあるか: いつも平らな端に、いくらかでもまっすぐな境目が見えている (暗いだけの端には、ない)
    fn hopeful(&self) -> bool {
        let deep = |s: usize| if s < 2 { self.size.0 } else { self.size.1 };
        (0..4).any(|s| {
            let least = self.frames.iter().map(|f| f[s].at).min().unwrap_or(0);
            least >= thin(deep(s)) && self.frames.iter().any(|f| f[s].at <= least + 4 && f[s].wide >= 0.25)
        })
    }
}

fn watch(path: &Path, stream: Option<u32>, seconds: f64) -> Result<Seen> {
    // 頭と終わりの少しは除く (ロゴ・暗転)
    let place = |x: f64| seconds * (0.02 + 0.96 * x);
    let seen = Mutex::new(Seen::default());
    let known: Mutex<HashSet<i64>> = Default::default();
    // 8K などは 1 コマを読むのに 0.2 秒ほどかかり、1 つのコマの中では手分けできないので、別の場所を同時に読む
    let first = Reader::open(path, stream, true)?;
    let large = first.decoder.width() as u64 * first.decoder.height() as u64 > 5_000_000;
    let hands = if large { std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4) } else { 1 };
    let mut readers: Vec<Reader> = vec![first];
    readers.extend((1..hands).filter_map(|_| Reader::open(path, stream, true).ok()));
    let mut read = |places: &[f64], done: &(dyn Fn(&Seen) -> bool + Sync)| {
        let (next, began) = (AtomicUsize::new(0), Instant::now());
        std::thread::scope(|s| {
            for r in readers.iter_mut() {
                s.spawn(|| {
                    // 裏の解析: 前面の計算と別のコアに載せる (載せ分けをするときだけ)
                    let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
                    while let Some(at) = places.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if began.elapsed() > SOON || done(&seen.lock().unwrap()) {
                            break;
                        }
                        if let Some(f) = r.key_at(*at, &|t| known.lock().unwrap().insert(t)) {
                            Seen::add(&seen, &f);
                        }
                    }
                });
            }
        });
    };
    let places: Vec<f64> = (0..FIRST).map(|i| place((i as f64 + 0.5) / FIRST as f64)).collect();
    read(&places, &|s| s.none_left());
    // キーフレームの少ない動画 (短いもの・ずっと 1 つのもの) は、間のコマも見る
    let keys = known.lock().unwrap().len();
    let more = { let s = seen.lock().unwrap(); !s.none_left() && (s.frames.len() < 3 || s.hopeful()) };
    if keys < 12 && more {
        let began = Instant::now();
        let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
        let to = Reader::open(path, stream, false)?.every((seconds / 40.0).max(0.04), began + SOON, &mut |f| {
            Seen::add(&seen, f);
            !seen.lock().unwrap().none_left()
        });
        // 散らばったキーフレームも、頭からの続きも、動画の半分に足りなければ、決めない (削るのは、確かなときだけ)
        seen.lock().unwrap().unsure = keys < 6 && to < seconds * 0.5;
    } else if seen.lock().unwrap().found() {
        // 帯がありそう: もっと細かく見て、そこに何も映らないことを確かめる。端から順でなく、全体に散らばるように (途中でやめても、かたよらない)
        let places: Vec<f64> = (0..MORE).map(|i| place((i as f64 * 0.618_033_988_749_895).fract())).collect();
        read(&places, &|s| s.none_left());
    }
    Ok(seen.into_inner().unwrap())
}

/// 確かめるための絵に縮める (長いほうを 480 まで)
fn sample(f: &ff::frame::Video) -> Option<Sample> {
    let (w, h) = (f.width(), f.height());
    let k = 480.0 / w.max(h).max(1) as f64;
    let (sw, sh) = if k < 1.0 { (((w as f64 * k) as u32).max(2), ((h as f64 * k) as u32).max(2)) } else { (w, h) };
    let mut s = ff::software::scaling::Context::get(f.format(), w, h, ff::format::Pixel::RGB24, sw, sh, ff::software::scaling::Flags::AREA).ok()?;
    let mut out = ff::frame::Video::empty();
    s.run(f, &mut out).ok()?;
    let (data, stride) = (out.data(0), out.stride(0));
    let rgb = (0..sh as usize).flat_map(|y| data[y * stride..y * stride + sw as usize * 3].iter().copied()).collect();
    Some(Sample { width: sw, height: sh, rgb: std::sync::Arc::new(rgb) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 決まった比率に合わせる: 近ければ少しだけ削り、遠ければそのまま。帯が残らないように、内側へそろえる
    #[test]
    fn trims_to_known_ratios() {
        let go = |l, r, t, b, size, pixel| {
            let t = trim(Bars { left: l, right: r, top: t, bottom: b }, size, pixel, 2).unwrap();
            ((t.crop.x, t.crop.y, t.crop.width, t.crop.height), ratio_name(t.ratio))
        };
        let hd = (1920, 1080);
        // 映画の上下の帯・4:3 の左右の帯・四方の帯 (額縁)
        assert_eq!(go(0, 0, 138, 138, hd, 1.0), ((0, 138, 1920, 804), "2.387:1".into()));
        assert_eq!(go(240, 240, 0, 0, hd, 1.0), ((240, 0, 1440, 1080), "4:3".into()));
        assert_eq!(go(240, 240, 135, 135, hd, 1.0), ((242, 136, 1436, 808), "16:9".into()));
        assert_eq!(go(420, 420, 0, 0, hd, 1.0), ((420, 0, 1080, 1080), "1:1".into()));
        assert_eq!(go(64, 64, 0, 0, hd, 1.0), ((64, 0, 1792, 1080), "1.66:1".into()));
        assert_eq!(go(656, 656, 0, 0, hd, 1.0), ((656, 0, 608, 1080), "9:16".into()));
        // もうほとんど合っているものは、削らない (7680x3216 は 2.388)
        assert_eq!(go(0, 0, 552, 552, (7680, 4320), 1.0), ((0, 552, 7680, 3216), "2.387:1".into()));
        assert_eq!(go(25, 25, 0, 0, (2048, 1080), 1.0), ((26, 0, 1996, 1080), "1.85:1".into()));
        // DCP の Scope (4096x1716) が、Full (4096x2160) の中にあるもの。2K では帯が奇数の 111 なので、内側の偶数の位置から
        assert_eq!(go(0, 0, 222, 222, (4096, 2160), 1.0), ((0, 222, 4096, 1716), "2.387:1".into()));
        assert_eq!(go(0, 0, 111, 111, (2048, 1080), 1.0), ((2, 112, 2044, 856), "2.387:1".into()));
        assert_eq!(go(50, 50, 0, 0, (4096, 2160), 1.0), ((50, 0, 3996, 2160), "1.85:1".into()));
        assert_eq!((ratio_name(4096.0 / 2160.0), ratio_name(3840.0 / 1608.0), ratio_name(1920.0 / 800.0)), ("1.90:1".into(), "2.387:1".into(), "2.40:1".into()));
        // 縦に撮ったスマートフォンの画面 (1170x2532 を高さ 1080 にすると、幅は 499)
        assert_eq!(go(710, 711, 0, 0, hd, 1.0), ((710, 0, 498, 1080), "9:19.5".into()));
        // 少しずれているもの: 左右 (上下) から同じだけ削る
        assert_eq!(go(244, 238, 4, 4, hd, 1.0), ((248, 4, 1430, 1072), "4:3".into()));
        // 下だけの帯 (タスクバーの分): 1920x1032 は 1.85:1 に近い
        assert_eq!(go(0, 0, 0, 48, hd, 1.0), ((4, 0, 1910, 1032), "1.85:1".into()));
        // どの比率からも遠いもの
        assert_eq!(go(0, 0, 230, 230, hd, 1.0), ((0, 230, 1920, 620), "3.10:1".into()));
        assert_eq!((standard(3.1, NEAR), ratio_name(0.5625), ratio_name(0.5)), (None, "9:16".into(), "1:2".into()));
        // 画素が正方形でないもの (DVD の 4:3 の中の横長)
        assert_eq!(go(0, 0, 60, 60, (720, 480), 8.0 / 9.0), ((0, 60, 720, 360), "16:9".into()));
        // インターレースのまま残すときは 4 の倍数に
        let t = trim(Bars { top: 138, bottom: 138, ..Default::default() }, hd, 1.0, 4).unwrap();
        assert_eq!((t.crop.y % 4, t.crop.height % 4), (0, 0));
        assert_eq!(trim(Bars::default(), hd, 1.0, 2), None);
    }

    /// 作った動画の帯を見つける。端が暗いだけのもの・なだらかに黒くなるもの・途中で全画面になるもの・帯の中に字のあるものは削らない
    #[test]
    fn finds_bars_and_leaves_pictures() {
        let ff = crate::builder::find_ffmpeg();
        let dir = std::env::temp_dir().join(format!("ltv-letterbox-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, args: &str| {
            let args = lemonteavideo_core::testsupport::args_here(args);
            let out = dir.join(name);
            let mut c = std::process::Command::new(&ff);
            c.stdin(std::process::Stdio::null()).args(["-v", "error", "-y"]).args(args.split(' ')).arg(&out);
            let o = c.output().unwrap();
            assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
            out
        };
        // 動く明るい絵 (帯と同じ黒も含む)。キーフレームは 0.5 秒ごと
        let picture = |w: u32, h: u32| format!("-f lavfi -i mandelbrot=s={w}x{h}:r=30:start_scale=2:end_scale=0.01");
        let h264 = "-t 8 -c:v libopenh264 -b:v 2M -g 15 -pix_fmt yuv420p";
        let mov = "-t 8 -c:v mpeg4 -q:v 4 -g 15 -pix_fmt yuv420p";
        let bars = |left, right, top, bottom| Some(Bars { left, right, top, bottom });
        let cases = [
            ("scope.mp4", format!("{} -vf pad=1280:720:0:92 {h264}", picture(1280, 536)), bars(0, 0, 92, 92)),
            ("pillar.mp4", format!("{} -vf pad=1280:720:160:0 {h264}", picture(960, 720)), bars(160, 160, 0, 0)),
            // 四方 (額縁)。上下と左右で太さが違う
            ("frame.mp4", format!("{} -vf pad=1280:720:160:90 {h264}", picture(960, 540)), bars(160, 160, 90, 90)),
            // 下だけ (タスクバーの分が黒くなったゲームの録画)
            ("taskbar.mp4", format!("{} -vf pad=1280:720:0:0 {h264}", picture(1280, 688)), bars(0, 0, 0, 32)),
            // (黒でない帯は、境目のはっきりしたコマが半分は要るので、にじまない画質で)
            ("blue.mp4", format!("{} -vf pad=1280:720:0:92:color=0x203080 {}", picture(1280, 536), h264.replace("2M", "8M")), bars(0, 0, 92, 92)),
            // キーフレームが頭の 1 つだけ・画質の低いもの
            ("one_key.avi", format!("{} -vf pad=640:360:0:46 -t 8 -c:v mpeg4 -b:v 500k -g 1000 -pix_fmt yuv420p", picture(640, 268)), bars(0, 0, 46, 46)),
            ("deep.mkv", format!("{} -vf pad=640:360:80:0 -t 3 -c:v ffv1 -g 15 -pix_fmt yuv422p10le", picture(480, 360)), bars(80, 80, 0, 0)),
            ("rgb.mkv", format!("{} -vf pad=640:360:0:46 -t 3 -c:v ffv1 -g 15 -pix_fmt gbrp", picture(640, 268)), bars(0, 0, 46, 46)),
            // 小さくて画質の低いもの (圧縮のにじみが、帯の中まで入る): 片側だけにしない
            ("small_a.mp4", "-f lavfi -i testsrc2=s=480x270:r=30 -vf pad=480:360:0:45 -t 8 -c:v libopenh264 -b:v 500k -g 15 -pix_fmt yuv420p".into(), bars(0, 0, 45, 45)),
            ("small_b.avi", format!("{} -vf pad=320:240:0:30 -t 8 -c:v mpeg4 -b:v 400k -g 15 -pix_fmt yuv420p", picture(320, 180)), bars(0, 0, 30, 30)),
            ("small_c.mpg", format!("{} -vf pad=320:240:0:30 -t 8 -c:v mpeg2video -b:v 400k -g 15 -pix_fmt yuv420p", picture(320, 180)), bars(0, 0, 30, 30)),
            // --- 削らないもの
            ("full.mp4", format!("{} {h264}", picture(1280, 720)), None),
            ("thin.mp4", format!("{} -vf pad=1280:720:0:2 {h264}", picture(1280, 716)), None),
            // 黒い画面の中を動く、丸い光 (暗いライブの録画のように、端はずっと黒い)
            ("dark.mp4", format!("-f lavfi -i nullsrc=s=640x360:r=10,geq=lum='16+200*exp(-(pow(X-320-120*sin(T),2)+pow(Y-180-40*cos(T*2),2))/1800)':cb=128:cr=128 {mov}"), None),
            // 上下が、なだらかに黒くなる背景
            ("fade.mp4", format!("-f lavfi -i nullsrc=s=640x360:r=10,geq=lum='16+150*pow(sin(PI*Y/H),3)':cb=128:cr=128 {mov}"), None),
            // はじめは全画面で、途中から帯が付くもの
            ("switch.mp4", format!("{} -vf drawbox=h=92:c=black:t=fill:enable='gte(t,3)',drawbox=y=628:h=92:c=black:t=fill:enable='gte(t,3)' {h264}", picture(1280, 720)), None),
            // 下の帯に字幕がある: 上だけを削らない
            ("subtitle.mp4", format!("{} -vf pad=1280:720:0:92,drawbox=x=400:y=660:w=60:h=26:c=white:t=fill,drawbox=x=500:y=660:w=200:h=26:c=white:t=fill {h264}", picture(1280, 536)), None),
        ];
        std::thread::scope(|s| {
            for (name, args, want) in &cases {
                let make = &make;
                s.spawn(move || {
                    let f = make(name, args);
                    let i = crate::probe::probe(&f).unwrap();
                    let t = Instant::now();
                    let got = detect(&f, None, i.duration.as_f64()).unwrap();
                    println!("{name}: {:?} {:.2} 秒", got.as_ref().map(|g| g.bars), t.elapsed().as_secs_f64());
                    let near = |a: Bars, b: Bars| [(a.left, b.left), (a.right, b.right), (a.top, b.top), (a.bottom, b.bottom)].iter().all(|(x, y)| x.abs_diff(*y) <= 2);
                    assert!(match (got.as_ref(), want) { (Some(g), Some(w)) => near(g.bars, *w), (None, None) => true, _ => false }, "{name}: {got:?} ({want:?} のはず)");
                    if let Some(g) = got {
                        let v = i.video.as_ref().unwrap();
                        assert!(g.sample.width.max(g.sample.height) == v.width.max(v.height).min(480) && g.sample.rgb.len() == (g.sample.width * g.sample.height * 3) as usize, "{name}: {:?}", g.sample);
                    }
                });
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 下の行から並ぶ、圧縮しない RGB の AVI (Windows の標準の並び) でも、帯が見つかる
    #[test]
    fn bottom_up_avi() {
        let f = std::env::temp_dir().join(format!("ltv-letterbox-up-{}.avi", std::process::id()));
        let a = "-v error -y -f lavfi -i mandelbrot=s=640x268:r=10:start_scale=2:end_scale=0.01 -vf pad=640:360:0:60 -t 2 -c:v rawvideo -pix_fmt bgr24";
        assert!(std::process::Command::new(crate::builder::find_ffmpeg()).args(a.split(' ')).arg(&f).stdin(std::process::Stdio::null()).status().unwrap().success());
        // 高さを正にすると、同じ中身が下の行から並ぶものとして読まれる (上下が逆の絵になる)
        let mut b = std::fs::read(&f).unwrap();
        let at = b.windows(4).position(|w| w == b"strf").unwrap() + 8 + 8;
        assert_eq!(i32::from_le_bytes(b[at..at + 4].try_into().unwrap()), -360);
        b[at..at + 4].copy_from_slice(&360i32.to_le_bytes());
        std::fs::write(&f, b).unwrap();
        let got = detect(&f, None, 2.0).unwrap().unwrap().bars;
        assert!(got.top.abs_diff(32) <= 2 && got.bottom.abs_diff(60) <= 2 && got.left + got.right == 0, "{got:?}");
        let _ = std::fs::remove_file(&f);
    }

    /// 実際のファイルを調べる: `LTV_LETTERBOX_FILES` (改行区切り) のもの
    #[test]
    #[ignore]
    fn real_files() {
        let list = std::env::var("LTV_LETTERBOX_FILES").unwrap_or_default();
        for f in list.lines().map(str::trim).filter(|f| !f.is_empty()) {
            let p = Path::new(f);
            let i = match crate::probe::probe(p) {
                Ok(i) => i,
                Err(e) => { println!("{f}: {e}"); continue; }
            };
            let Some(v) = i.video.as_ref() else { continue };
            let t = Instant::now();
            let r = detect(p, Some(v.stream_index), i.duration.as_f64());
            let took = t.elapsed().as_secs_f64();
            let trim = r.as_ref().ok().and_then(|r| r.as_ref()).and_then(|l| trim(l.bars, (v.width, v.height), 1.0, 2));
            // 帯とみなさなかったが、どこかの端がずっと黒かったもの
            let all = std::env::var_os("LTV_LETTERBOX_ALL").is_some();
            if let Some(s) = watch(p, Some(v.stream_index), i.duration.as_f64()).ok().filter(|s| all || r.as_ref().is_ok_and(|r| r.is_none()) && !s.none_left()) {
                let n = s.frames.len();
                let side = |k: usize| {
                    let least = s.frames.iter().map(|f| f[k].at).min().unwrap_or(0);
                    let near: Vec<f32> = s.frames.iter().filter(|f| f[k].at <= least + 4).map(|f| f[k].wide).collect();
                    format!("{least} ({} コマ、{:.2})", near.len(), near.iter().copied().fold(0.0, f32::max))
                };
                println!("      秒 惜しい: {n} コマ 左 {} 右 {} 上 {} 下 {}", side(0), side(1), side(2), side(3));
                if all {
                    for k in 0..4 {
                        println!("      秒 {}: {:?}", ["左", "右", "上", "下"][k], s.frames.iter().map(|f| (f[k].at, (f[k].wide * 100.0) as i32, f[k].wall.unwrap_or(0), f[k].color, f[k].flat, f[k].even)).collect::<Vec<_>>());
                    }
                }
            }
            println!("{took:5.2} 秒 {}x{} {:.0} 秒 {}: {:?} {:?}", v.width, v.height, i.duration.as_f64(), p.file_name().unwrap().to_string_lossy(), r.map(|r| r.map(|l| l.bars)), trim);
        }
    }

    /// 時間切れになったら、次に見るコマまでデコードし終えるのを待たずに戻る
    #[test]
    fn looking_through_stops_on_time() {
        let p = std::env::temp_dir().join(format!("ltv-every-{}.mkv", std::process::id()));
        let a = "-v error -y -f lavfi -i testsrc2=s=320x180:r=30:d=20 -c:v mpeg4 -g 600 -q:v 5";
        assert!(std::process::Command::new(crate::builder::find_ffmpeg()).args(a.split(' ')).arg(&p).status().unwrap().success());
        let mut seen = 0;
        let to = Reader::open(&p, None, false).unwrap().every(10.0, Instant::now(), &mut |_| { seen += 1; true });
        assert!(to < 2.0 && seen <= 1, "{to} {seen}");
        let to = Reader::open(&p, None, false).unwrap().every(10.0, Instant::now() + Duration::from_secs(60), &mut |_| true);
        assert_eq!(to, f64::INFINITY);
        let _ = std::fs::remove_file(&p);
    }
}

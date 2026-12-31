//! スライサーの音: 素材から切り出したスライスを、鍵ごとに音程を付けて、サンプラー（`sampler`）で鳴らせる形にする。
//!
//! - 高さを変えない鍵は、素材の音をそのまま写す（端の、ごく短い所だけをなめらかにする）
//! - 長さを変えずに高さを変えるときは、鍵ごとに 1 度だけ作っておく。テープのように変えるものは、サンプラーが鳴らしながら変える
//! - 音を伸ばすときは、声や楽器の伸びている所を探して、くり返せる形に作り直す
//!
//! まとめて切り分けるときの、切る所の探し方（`onsets`・`sounding`）も、ここ。

use crate::clips;
use crate::pcm::Pcm;
use crate::sampler::tables::{pick, read};
use crate::sampler::{Inst, LoopMode, Sample, Zone};
use crate::sing::{self, STEP, Study};
use crate::{Result, stretch};
use lemonteavideo_song::model::{Stretch, Voice, VoiceNote};
use lemonteavideo_song::slicer::{FULL, Long, SECS, SLACK, Slice, Slicer};
use rayon::prelude::*;
use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// 切り出した所の端を、なめらかにする長さ（秒）。頭と終わり
const EDGE: [f64; 2] = [0.001, 0.004];
/// 1 つのスライスで、鍵ごとの波形に使うメモリーの上限（バイト）。超えるときは、となりの鍵と同じ波形を使う
const ROOM: usize = 256 << 20;
/// 離したあと、消えるまで（秒）
const RELEASE: f32 = 0.02;

/// スライスの音の作り方。同じなら、作り直さない（鍵・音量・名前だけを変えても、同じ）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Spec {
    from: u64,
    secs: u64,
    reverse: bool,
    /// いちばん下の鍵の、もとの高さからの半音と、鍵の数。高さの変え方が None なら、もとの高さの 1 つだけ
    low: u64,
    count: u8,
    mode: Option<u8>,
    /// 高さの揺れをなくすときの、いちばん下の鍵
    flat: Option<u8>,
    hold: bool,
}

impl Spec {
    pub fn of(p: &Slicer, s: &Slice) -> Spec {
        let own = s.tuned() && p.stretch != Stretch::Tape;
        Spec {
            from: s.from.to_bits(),
            secs: s.secs.to_bits(),
            reverse: s.reverse,
            low: if own { s.semis(s.keys[0]).to_bits() } else { 0 },
            count: if own { s.keys[1] - s.keys[0] + 1 } else { 1 },
            mode: own.then_some(p.stretch as u8),
            flat: (own && p.flat && p.stretch == Stretch::Voice).then_some(s.keys[0]),
            hold: p.long == Long::Hold,
        }
    }
}

/// できあがったスライスの音
#[derive(Debug)]
pub struct Piece {
    parts: Vec<Part>,
}

/// いくつかの鍵（下の鍵からの番号）で使う波形
#[derive(Debug)]
struct Part {
    first: u8,
    last: u8,
    /// この波形の高さそのものの鍵
    center: u8,
    sample: Arc<Sample>,
    /// 音符の方が長いときの、伸ばせる形にした波形と、その中のくり返す範囲（サンプル）
    held: Option<(Arc<Sample>, (usize, usize))>,
}

impl Piece {
    /// 使っているメモリー（バイト）
    pub fn bytes(&self) -> usize {
        self.parts.iter().flat_map(|p| [Some(&p.sample), p.held.as_ref().map(|h| &h.0)]).flatten().flat_map(|s| &s.data).map(|d| d.len() * 4).sum()
    }

    /// 音を伸ばせる所が見つかったか
    pub fn holds(&self) -> bool {
        self.parts.iter().all(|p| p.held.is_some())
    }
}

/// 左右を混ぜたもの
fn mono(x: &[Vec<f32>]) -> Vec<f32> {
    match x {
        [a] => a.clone(),
        [a, b, ..] => a.iter().zip(b).map(|(a, b)| (a + b) * 0.5).collect(),
        [] => Vec::new(),
    }
}

/// 素材の `[from, from + n)`（サンプル）を読む。素材の外は無音
fn grab(pcm: &Pcm, from: i64, n: usize) -> Vec<Vec<f32>> {
    (0..pcm.channels().clamp(1, 2))
        .map(|c| {
            let mut v = vec![0f32; n];
            pcm.read(c, from, &mut v);
            v
        })
        .collect()
}

/// 切り出して、鍵ごとの音を作る
pub fn make(pcm: &Pcm, k: &Spec, stop: &AtomicBool) -> Result<Piece> {
    let rate = pcm.rate as f64;
    let n = ((f64::from_bits(k.secs) * rate).round() as usize).max(16);
    let mut x = grab(pcm, (f64::from_bits(k.from) * rate).round() as i64, n);
    if k.reverse {
        x.iter_mut().for_each(|c| c.reverse());
    }
    let study = if k.hold || k.mode.is_some() { Study::new(&mono(&x), pcm.rate, stop)? } else { Study::default() };
    let long = if k.hold { sustain(&x, &study, rate) } else { None };
    let sample = |mut y: Vec<Vec<f32>>| {
        edges(&mut y, rate);
        Arc::new(Sample::new("", rate, y))
    };
    let Some(mode) = k.mode else {
        let held = long.map(|(y, l)| (sample(y), l));
        return Ok(Piece { parts: vec![Part { first: 0, last: 0, center: 0, sample: sample(x), held }] });
    };
    // 声の高さが分からないもの（打楽器・物音・いくつもの音の和音）は、声のやり方では高さが変わらない
    let mode = if mode == Stretch::Voice as u8 && !sung(&study, &x, rate) { Stretch::Music as u8 } else { mode };
    let hits = |x: &[Vec<f32>]| if mode == Stretch::Voice as u8 { Vec::new() } else { onsets_of(x, pcm.rate, mode) };
    let longer = match long {
        Some((y, l)) => Some((Study::new(&mono(&y), pcm.rate, stop)?, hits(&y), y, l)),
        None => None,
    };
    let on = hits(&x);
    let step = spacing(x[0].len() + longer.as_ref().map_or(0, |l| l.2[0].len()), x.len(), k.count);
    let low = f64::from_bits(k.low);
    let parts = (0..k.count)
        .step_by(step)
        .collect::<Vec<u8>>()
        .into_par_iter()
        .map(|first| {
            let last = (first as usize + step - 1).min(k.count as usize - 1) as u8;
            let center = (first + last) / 2;
            let semis = low + center as f64;
            let flat = k.flat.filter(|_| mode == Stretch::Voice as u8).map(|k| k as f64 + center as f64);
            let turn = |x: &[Vec<f32>], study: &Study, on: &[usize]| match flat {
                Some(key) => level(x, study, key, stop),
                None => shift(x, study, semis, mode, on, rate, stop),
            };
            let held = match &longer {
                Some((study, on, y, l)) => {
                    let mut y = turn(y, study, on)?;
                    // 高さを変えると、くり返しの継ぎ目がずれるので、合わせ直す
                    let l = if flat.is_none() && semis == 0.0 { *l } else { seam(&mut y, *l, rate) };
                    Some((sample(y), l))
                }
                None => None,
            };
            Ok(Part { first, last, center, sample: sample(turn(&x, &study, &on)?), held })
        })
        .collect::<Result<Vec<Part>>>()?;
    Ok(Piece { parts })
}

/// 波形を作る鍵の間隔（1 = 鍵ごと）。`frames` は、鍵 1 つ分の長さ
fn spacing(frames: usize, channels: usize, count: u8) -> usize {
    (frames * channels * 4 * count as usize).div_ceil(ROOM).clamp(1, 12)
}

impl Spec {
    /// 鍵 1 つ分の長さの見込み（サンプル）
    fn frames(&self, rate: u32) -> usize {
        let n = (f64::from_bits(self.secs) * rate as f64) as usize;
        if self.hold { n * 2 + rate as usize } else { n }
    }

    /// 使うメモリーの見込み（バイト）
    pub fn weight(&self, rate: u32, channels: usize) -> u64 {
        let (n, ch) = (self.frames(rate), channels.clamp(1, 2));
        (n * ch * 4) as u64 * (self.count as usize).div_ceil(spacing(n, ch, self.count)) as u64
    }

    /// 長すぎて、となりの鍵と同じ波形を使うか（鍵によって、長さが少し変わる）
    pub fn shares(&self, rate: u32, channels: usize) -> bool {
        spacing(self.frames(rate), channels.clamp(1, 2), self.count) > 1
    }
}

/// 1 度に見る長さと、打つ音の探し方
fn window(mode: u8, rate: f64, len: usize) -> (usize, f64) {
    let (n, strength) = if mode == Stretch::Drums as u8 { (1024, 0.8) } else { (4096, 1.3) };
    // 短いスライスでは、窓も短く
    let n = if len < n * 2 { n / 2 } else { n };
    ((n as f64 * rate / 48000.0).log2().round().exp2() as usize, strength)
}

fn onsets_of(x: &[Vec<f32>], rate: u32, mode: u8) -> Vec<usize> {
    let mut on = stretch::onsets(x, rate, window(mode, rate as f64, x[0].len()).1);
    // スライスは、打つ所・言い始めで切ることが多い
    if on.first().is_none_or(|o| *o > rate as usize / 50) {
        on.insert(0, 0);
    }
    on
}

/// 長さはそのままで、`semis` 半音だけ高くする
fn shift(x: &[Vec<f32>], study: &Study, semis: f64, mode: u8, on: &[usize], rate: f64, stop: &AtomicBool) -> Result<Vec<Vec<f32>>> {
    let len = x[0].len();
    if semis == 0.0 {
        return Ok(x.to_vec());
    }
    if mode == Stretch::Voice as u8 {
        return sing::make::<f32, f32>(study, x, len, &|t| t, semis, None, stop);
    }
    stretch::stretch(x, len, &|t| t, semis, window(mode, rate, len).0, on, stop)
}

/// 声の高さの揺れをなくして、全体を鍵 `key` の高さにする
fn level(x: &[Vec<f32>], study: &Study, key: f64, stop: &AtomicBool) -> Result<Vec<Vec<f32>>> {
    let to = x[0].len() as f64 / study.rate as f64 + 1.0;
    let one = VoiceNote { id: 1, from: 0.0, to, found: key, pitch: key, shift: 0.0, scale: 1.0, drift: 0.0, vibrato: 0.0, formant: 0.0, gain_db: 0.0, mute: false };
    sing::make::<f32, f32>(study, x, x[0].len(), &|t| t, 0.0, Some(&Voice { notes: vec![one], ..Default::default() }), stop)
}

/// 声や 1 つの楽器として、高さの分かる所が十分にあるか（音の大きさで見て）
fn sung(study: &Study, x: &[Vec<f32>], rate: f64) -> bool {
    let (mut all, mut voice) = (1e-12, 0.0);
    for (i, c) in mono(x).chunks((STEP * rate).round() as usize).enumerate() {
        let e: f64 = c.iter().map(|v| (*v as f64).powi(2)).sum();
        all += e;
        if study.curve.pitch.get(i).is_some_and(|p| !p.is_nan()) {
            voice += e;
        }
    }
    voice / all > 0.35 && study.marks_in(0.0, x[0].len() as f64).is_some()
}

/// 端をなめらかに（切り口の「プチッ」を消す）
fn edges(x: &mut [Vec<f32>], rate: f64) {
    for c in x {
        let n = c.len();
        let size = |s: f64| ((s * rate) as usize).min(n / 4);
        for i in 0..size(EDGE[0]) {
            c[i] *= (0.5 - 0.5 * (PI * (i as f64 + 0.5) / size(EDGE[0]) as f64).cos()) as f32;
        }
        for i in 0..size(EDGE[1]) {
            c[n - 1 - i] *= (0.5 - 0.5 * (PI * (i as f64 + 0.5) / size(EDGE[1]) as f64).cos()) as f32;
        }
    }
}

// ---- 音を伸ばす ------------------------------------------------------------------------------------

/// 伸びている所をくり返して、音を長くしたものと、その中のくり返す範囲。伸ばせる所がなければ None
fn sustain(x: &[Vec<f32>], study: &Study, rate: f64) -> Option<(Vec<Vec<f32>>, (usize, usize))> {
    let one = mono(x);
    match study.marks_in(0.0, one.len() as f64).filter(|m| m.len() >= 6 && m[m.len() - 1] - m[0] > 0.03 * rate) {
        Some(m) if sung(study, x, rate) => sustain_voice(x, &one, &m, rate).or_else(|| sustain_any(x, &one, rate)),
        _ => sustain_any(x, &one, rate),
    }
}

/// `[a, b)` の実効値
fn rms(x: &[f32], a: f64, b: f64) -> f64 {
    let v = &x[(a.max(0.0) as usize).min(x.len())..(b.max(0.0) as usize).min(x.len())];
    (v.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt()
}

fn spread(v: &[f64]) -> f64 {
    let m = v.iter().sum::<f64>() / v.len().max(1) as f64;
    (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt()
}

/// 声: 1 周期ごとの波を、行ったり来たりしながら並べる。`m` は周期の目印
fn sustain_voice(x: &[Vec<f32>], one: &[f32], m: &[f64], rate: f64) -> Option<(Vec<Vec<f32>>, (usize, usize))> {
    // 高さと大きさの、いちばん動かない所を探す
    let loud: Vec<f64> = m.windows(2).map(|w| 20.0 * (rms(one, w[0], w[1]) + 1e-6).log10()).collect();
    let high: Vec<f64> = m.windows(2).map(|w| -12.0 * (w[1] - w[0]).max(1.0).log2()).collect();
    let top = loud.iter().copied().fold(f64::MIN, f64::max);
    let want = ((m[m.len() - 1] - m[0]) * 0.45).clamp(0.03 * rate, 0.35 * rate);
    // 1 周期の波は、目印の両側を読む。スライスの外と、端のフェードが、くり返す範囲に入らない所だけから選ぶ（1 周ごとに「プツッ」と鳴る）
    let (head, tail) = (EDGE[0] * rate, one.len() as f64 - EDGE[1] * rate - 1.0);
    let inside = |a: usize, b: usize| m[a] - (m[a + 1] - m[a]) >= head && m[b] + (m[b] - m[b - 1]) <= tail;
    let (mut i, mut j, mut best) = (0, 0, f64::MAX);
    for a in 0..m.len() - 2 {
        let Some(b) = (a + 2..m.len()).find(|b| m[*b] - m[a] >= want) else { break };
        if !inside(a, b) {
            continue;
        }
        let mean = loud[a..b].iter().sum::<f64>() / (b - a) as f64;
        let score = spread(&high[a..b]) * 2.0 + spread(&loud[a..b]) / 3.0 + (top - mean - 3.0).max(0.0) / 3.0;
        if score < best {
            (i, j, best) = (a, b, score);
        }
    }
    if best == f64::MAX {
        return None;
    }
    // 行って戻る長さを、整数のサンプルに（くり返しの継ぎ目が、ぴったり合う）
    let once = 2.0 * (m[j] - m[i]);
    let cycle = once.round().max(8.0);
    let slow = cycle / once;
    let start = m[j];
    let path: Vec<usize> = (i..j).rev().chain(i + 1..=j).collect();
    let table = pick(1.0);
    let out: Vec<Vec<f32>> = x
        .iter()
        .map(|x| {
            let mut o: Vec<f32> = x[..(start.ceil() as usize).min(x.len())].to_vec();
            let (mut p, mut cur) = (start, j);
            for next in path.iter().chain(&path) {
                let t = (m[cur] - m[*next]).abs() * slow;
                while (o.len() as f64) < p + t {
                    let s = o.len() as f64 - p;
                    let w = 0.5 + 0.5 * (PI * s / t).cos();
                    o.push((read(x, m[cur] + s, table) * w + read(x, m[*next] - t + s, table) * (1.0 - w)) as f32);
                }
                (p, cur) = (p + t, *next);
            }
            // 残りは、もとの音のまま
            let shift = 2 * cycle as usize;
            o.extend(x.iter().skip(o.len() - shift.min(o.len())));
            o
        })
        .collect();
    let a = (start + cycle).ceil() as usize;
    Some((out, (a, a + cycle as usize)))
}

/// 2 つの所の、つながりのよさ（-1〜1）: `a` の前と `b` の前の `n` サンプル
fn alike(x: &[f32], a: usize, b: usize, n: usize) -> f64 {
    let (p, q) = (&x[a - n..a], &x[b - n..b]);
    let (mut s, mut e, mut f) = (0.0, 1e-9, 1e-9);
    for (p, q) in p.iter().zip(q) {
        let (p, q) = (*p as f64, *q as f64);
        (s, e, f) = (s + p * q, e + p * p, f + q * q);
    }
    s / (e * f).sqrt()
}

/// `to` の近く（前後 `reach`）で、`a` の前といちばん似ている所
fn matching(x: &[f32], a: usize, to: usize, n: usize, reach: usize) -> usize {
    let (lo, hi) = (to.saturating_sub(reach).max(a + n).min(x.len()), (to + reach).min(x.len()));
    // 荒く探してから、細かく
    let rough = (lo..=hi).step_by(4).max_by(|p, q| alike(x, a, *p, n).total_cmp(&alike(x, a, *q, n))).unwrap_or(to);
    (rough.saturating_sub(4).max(lo)..=(rough + 4).min(hi)).max_by(|p, q| alike(x, a, *p, n).total_cmp(&alike(x, a, *q, n))).unwrap_or(rough)
}

/// `b` の前の `n` サンプルを、`a` の前の音へ、なめらかに入れ替える（`b` のあとに、`a` から続けられるように）
fn blend(x: &mut [Vec<f32>], a: usize, b: usize, n: usize) {
    let c = alike(&mono(x), a, b, n).clamp(0.0, 1.0);
    for x in x {
        for i in 0..n {
            let u = 0.5 - 0.5 * (PI * (i as f64 + 0.5) / n as f64).cos();
            // 似ていない音どうしは、混ぜると小さくなるので、その分を足す
            let g = 1.0 / ((1.0 - u).powi(2) + u * u + 2.0 * c * u * (1.0 - u)).sqrt();
            x[b - n + i] = ((x[b - n + i] as f64 * (1.0 - u) + x[a - n + i] as f64 * u) * g) as f32;
        }
    }
}

/// 声でないもの: 大きさのあまり変わらない所を、重ねながらくり返す
fn sustain_any(x: &[Vec<f32>], one: &[f32], rate: f64) -> Option<(Vec<Vec<f32>>, (usize, usize))> {
    let n = one.len();
    let long = ((n as f64 * 0.4) as usize).clamp((0.04 * rate) as usize, (0.5 * rate) as usize);
    let mix = ((0.06 * rate) as usize).min(long / 3);
    let reach = ((0.012 * rate) as usize).min(long / 4);
    let step = (0.005 * rate) as usize;
    if n < mix + long + reach + step {
        return None;
    }
    let bins: Vec<f64> = (0..n / step).map(|i| 20.0 * (rms(one, (i * step) as f64, ((i + 1) * step) as f64) + 1e-6).log10()).collect();
    let top = bins.iter().copied().fold(f64::MIN, f64::max);
    if top < -80.0 {
        return None;
    }
    let w = long / step;
    let score = |i: usize| {
        let v = &bins[i..i + w];
        spread(v) / 3.0 + (top - v.iter().sum::<f64>() / w as f64 - 6.0).max(0.0) / 3.0
    };
    let first = mix.div_ceil(step);
    let i = (first..(bins.len() + 1).saturating_sub(w + reach.div_ceil(step))).min_by(|a, b| score(*a).total_cmp(&score(*b)))?;
    let a = i * step;
    let b = matching(one, a, a + long, mix, reach);
    let mut y: Vec<Vec<f32>> = x.iter().map(|x| x[..b].to_vec()).collect();
    blend(&mut y, a, b, mix);
    // b のあとは a から。もう 1 度くり返してから、そのまま終わりへ
    let turn: Vec<Vec<f32>> = y.iter().map(|y| y[a..b].to_vec()).collect();
    for ((y, t), x) in y.iter_mut().zip(&turn).zip(x) {
        y.extend(t);
        y.extend(&x[a..]);
    }
    Some((y, (b, b + (b - a))))
}

/// 高さを変えたあとの、くり返しの継ぎ目を合わせ直す
fn seam(x: &mut [Vec<f32>], (a, b): (usize, usize), rate: f64) -> (usize, usize) {
    let mix = ((0.03 * rate) as usize).min((b - a) / 3).min(a);
    if mix < 8 {
        return (a, b);
    }
    let to = matching(&mono(x), a, b, mix, ((0.012 * rate) as usize).min((b - a) / 3));
    blend(x, a, to, mix);
    (a, to)
}

// ---- 音色にする ------------------------------------------------------------------------------------

/// スライサーの音色。`of` は、スライスの音（まだなら None。読めなかったものは `Some(None)`）。1 つでもまだなら None
pub fn inst(p: &Slicer, of: &dyn Fn(&Slice) -> Option<Option<Arc<Piece>>>) -> Option<Inst> {
    let curve: Arc<[f32; 128]> = Arc::new(std::array::from_fn(|v| (v as f32 / FULL as f32).powi(2)));
    // 作っていないものは、待たずに全部頼む
    let list: Vec<Option<Option<Arc<Piece>>>> = p.slices.iter().map(of).collect();
    let mut zones = Vec::new();
    for (s, piece) in p.slices.iter().zip(list) {
        for part in piece?.iter().flat_map(|p| &p.parts) {
            let own = s.tuned() && p.stretch != Stretch::Tape;
            // `range` は、くり返す範囲。`long` は、使う音符の長さ
            let mut add = |sample: &Arc<Sample>, range: Option<(usize, usize)>, long: (f32, f32)| {
                let mut z = Zone::new(sample.clone());
                z.keys = if own { (s.keys[0] + part.first, s.keys[0] + part.last) } else { (s.keys[0], s.keys[1]) };
                z.root = if own { (s.keys[0] + part.center) as f32 } else { s.root.unwrap_or(s.keys[0] as f64) as f32 };
                (z.plain, z.long) = (true, long);
                // 同じスライスを続けて鳴らしたら、前の音は止める（鍵盤で弾くものは、和音にもできるように止めない）
                if s.keys[0] == s.keys[1] {
                    (z.group, z.off_secs) = (s.id, Some(RELEASE / 2.0));
                }
                z.attenuation = -s.gain_db as f32;
                z.vel_gain = Some(curve.clone());
                z.amp.release = RELEASE;
                match range {
                    Some((a, b)) => {
                        (z.loop_start, z.loop_end) = (a, b);
                        z.looped = if p.whole { LoopMode::Sustain } else { LoopMode::Forward };
                        if p.whole {
                            // 離したら、くり返しをやめて、終わりまで鳴らす
                            z.amp.release = 3600.0;
                        }
                    }
                    None if p.whole => z.looped = LoopMode::OneShot,
                    None => {}
                }
                zones.push(z);
            };
            let all = (-1.0, f32::INFINITY);
            match (p.long, &part.held) {
                (Long::Repeat, _) => add(&part.sample, Some((0, part.sample.len)), all),
                (Long::Hold, Some((x, l))) => {
                    // 音符の方が長いときだけ、伸ばす。同じ長さに置いた音符は、丸めでわずかに長くても、そのまま
                    let edge = (part.sample.len as f64 / part.sample.rate + 4.0 * SLACK) as f32;
                    add(&part.sample, None, (-1.0, edge));
                    add(x, Some(*l), (edge, f32::INFINITY));
                }
                _ => add(&part.sample, None, all),
            }
        }
    }
    Some(Inst::new("", zones))
}

// ---- 切る所を探す ----------------------------------------------------------------------------------

/// 自動で切り分けるときの、分け方
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum How {
    /// 音の始まりで。細かさ（0〜1）
    Onsets(f64),
    /// 音のある所だけ。これより短い静かな所（秒）では、分けない
    Sounding(f64),
    /// 同じ長さに、いくつか
    Equal(usize),
    /// 決まった長さ（秒）ごとに
    Every(f64),
}

/// 素材の `[a, b)` 秒を切り分けたもの: (始まり, 長さ)
pub fn cut(pcm: &Pcm, how: How, a: f64, b: f64) -> Vec<(f64, f64)> {
    let join = |mut v: Vec<f64>| -> Vec<(f64, f64)> {
        v.push(b);
        v.windows(2).filter(|w| w[1] - w[0] >= SECS.0).map(|w| (w[0], (w[1] - w[0]).min(SECS.1))).collect()
    };
    match how {
        How::Onsets(fine) => {
            let mut v = onsets(pcm, a, b, fine);
            let Some(first) = v.first().copied() else { return Vec::new() };
            if first - a < 0.03 {
                // すぐに始まるなら、頭から
                v[0] = a;
            } else if top(pcm, a, first) > top(pcm, first, b) * QUIET {
                // はじめの音より前が、無音か、部屋の雑音だけなら、そこは入れない
                v.insert(0, a);
            }
            join(v)
        }
        How::Sounding(gap) => sounding(pcm, a, b, gap),
        How::Equal(n) => join((0..n).map(|i| a + (b - a) * i as f64 / n.max(1) as f64).collect()),
        How::Every(secs) => join((0..100_000).map(|i| a + secs.max(SECS.0) * i as f64).take_while(|t| *t < b - SECS.0).collect()),
    }
}

/// 後ろの音より、これだけ小さい頭（倍率。-30 dB）は、切り分けに入れない
const QUIET: f32 = 0.032;

/// 素材の `[a, b)` 秒の、いちばん大きい値（長い素材でも、メモリーに全部は置かない）
fn top(pcm: &Pcm, a: f64, b: f64) -> f32 {
    let rate = pcm.rate as f64;
    let end = ((b * rate) as i64).min(pcm.len());
    let mut at = (a * rate).round() as i64;
    let mut m = 0f32;
    while at < end {
        let n = (pcm.rate as i64 * 4).min(end - at);
        m = grab(pcm, at, n as usize).iter().flatten().fold(m, |m, v| m.max(v.abs()));
        at += n;
    }
    m
}

/// もとの高さを調べる長さの上限（秒）
const LISTEN: f64 = 12.0;

/// 素材の `[from, from + secs)` 秒の、声や楽器の高さ（鍵）。分からなければ None
pub fn pitch(pcm: &Pcm, from: f64, secs: f64) -> Option<f64> {
    let rate = pcm.rate as f64;
    let secs = secs.min(LISTEN);
    let x = grab(pcm, (from * rate).round() as i64, (secs * rate) as usize);
    let study = Study::new(&mono(&x), pcm.rate, &AtomicBool::new(false)).ok()?;
    study.middle(0.0, secs)
}

/// 素材の `[from, from + secs)` 秒の、いちばん大きい所（dB）
pub fn loud(pcm: &Pcm, from: f64, secs: f64) -> f64 {
    20.0 * (top(pcm, from, from + secs).max(1e-6) as f64).log10()
}

/// 大きさがいったん下がって、また上がる所（サンプル）。声の言い直しのような、ゆっくりした立ち上がりも見つかる
fn rises(x: &[f32], rate: f64, fine: f64) -> Vec<usize> {
    let hop = (rate * 0.005) as usize;
    let level: Vec<f64> = (0..x.len() / hop).map(|i| 20.0 * (rms(x, (i * hop) as f64, (i * hop + hop * 2) as f64) + 1e-5).log10()).collect();
    let top = level.iter().copied().fold(f64::MIN, f64::max);
    if top < -60.0 {
        return Vec::new();
    }
    // これだけ下がって、これだけ上がったら、別の音。いちばん大きい音より、これだけ小さいもの（部屋の雑音など）は、音とみなさない
    let (step, faint) = (22.0 - 18.0 * fine, 26.0 + 10.0 * fine);
    let mut out = Vec::new();
    let (mut high, mut mark, mut at) = (false, f64::MAX, 0);
    for (i, l) in level.iter().enumerate() {
        let l = l.max(top - 50.0);
        if high {
            mark = mark.max(l);
            if mark - l >= step {
                (high, mark, at) = (false, l, i);
            }
            continue;
        }
        // 静かな所の大きさは、少しずつ上がるものとして追う（無音のあとに部屋の雑音が続くなら、雑音の方から数える）
        mark += 0.2;
        if l <= mark {
            (mark, at) = (l, i);
        }
        if l - mark >= step && l > top - faint {
            // いちばん静かな所から、上がり始めた所まで進める
            let k = (at..=i).rev().find(|k| level[*k].max(top - 50.0) <= mark + 3.0).unwrap_or(at);
            out.push(k * hop);
            (high, mark) = (true, l);
        }
    }
    out
}

/// 見つけた所 `o` の近くで、音が鳴り始める所。頭を欠かさないように、少し手前の、いちばん静かなサンプルにする
fn attack(x: &[f32], o: usize, rate: f64) -> usize {
    let ms = |v: f64| (rate * v / 1000.0) as usize;
    let quiet = |a: usize, b: usize| (a..=b.min(x.len() - 1)).rev().min_by(|a, b| x[*a].abs().total_cmp(&x[*b].abs())).unwrap_or(o);
    let (a, b) = (o.saturating_sub(ms(8.0)), (o + ms(40.0)).min(x.len()));
    let top = x[o.min(b)..b].iter().fold(0f32, |m, v| m.max(v.abs()));
    // 弱い子音も欠かさないように、低めの大きさで
    match (a..b).find(|i| x[*i].abs() > top * 0.03) {
        // 前の音がまだ鳴っていれば、変わり目の近くで
        Some(i) if i < a + ms(1.0) => quiet(o.saturating_sub(ms(4.0)), o),
        Some(i) => quiet(i - ms(1.0).min(i), i),
        None => o,
    }
}

/// 音の始まる所（素材の秒。`from` は入れない）。`fine` は細かさ（0〜1。大きいほど、小さい音でも切る）
pub fn onsets(pcm: &Pcm, from: f64, to: f64, fine: f64) -> Vec<f64> {
    let fine = fine.clamp(0.0, 1.0);
    let rate = pcm.rate as f64;
    let first = (from * rate).round() as i64;
    let mut out = Vec::new();
    // 長い素材でも、メモリーに全部は置かない
    let (part, lap) = ((rate * 60.0) as i64, (rate * 0.5) as i64);
    let end = ((to * rate) as i64).min(pcm.len());
    let mut at = first;
    while at < end {
        let x = grab(pcm, at - lap, (part + 2 * lap).min(end - at + lap) as usize);
        let one = mono(&x);
        // 急に変わる所と、いったん静かになってから上がる所。近いものは、早い方だけ
        let mut list = stretch::onsets(&x, pcm.rate, 10f64.powf(0.6 - fine * 1.2));
        list.extend(rises(&one, rate, fine));
        list.sort_unstable();
        list.dedup_by(|b, a| *b - *a < (rate * 0.06) as usize);
        for o in list {
            let k = at - lap + attack(&one, o, rate) as i64;
            if o as i64 >= lap && (o as i64) < lap + part && k > first + (rate * 0.01) as i64 {
                out.push(k as f64 / rate);
            }
        }
        at += part;
    }
    out
}

/// 音のある所（素材の秒。始まり・長さ）。`gap` 秒より短い静かな所では、切らない
pub fn sounding(pcm: &Pcm, from: f64, to: f64, gap: f64) -> Vec<(f64, f64)> {
    let rate = pcm.rate as f64;
    let bin = (rate / clips::BINS) as usize;
    let first = (from * rate).round() as i64;
    let end = ((to * rate) as i64).min(pcm.len());
    let mut list: Vec<f32> = Vec::new();
    let mut at = first;
    while at < end {
        let x = grab(pcm, at, ((bin * 4096) as i64).min(end - at) as usize);
        list.extend((0..x[0].len()).step_by(bin).map(|i| x.iter().flat_map(|c| &c[i..(i + bin).min(c.len())]).fold(0f32, |m, v| m.max(v.abs()))));
        at += (bin * 4096) as i64;
    }
    let (floor, top) = clips::levels(&list);
    if top < 1e-4 {
        return Vec::new();
    }
    let (mut runs, short) = clips::runs(&list, (top * 0.02).max(floor * 2.5).min(top * 0.5));
    // 短い音（打楽器・効果音など）は、声の録音なら物音とみなすもの。はっきり聞こえる大きさなら、切り分けでは残す
    runs.extend(short.into_iter().filter(|r| list[r.0..r.1].iter().any(|v| *v > top * 0.1)));
    runs.sort_unstable();
    let mut v: Vec<(usize, usize)> = Vec::new();
    for r in runs {
        match v.last_mut() {
            Some(l) if ((r.0 - l.1) as f64) < gap * clips::BINS => l.1 = r.1,
            _ => v.push(r),
        }
    }
    // 頭と終わりを欠かさないように、少しだけ広く
    let sec = |k: usize| from + k as f64 * bin as f64 / rate;
    let list = v.into_iter().map(|(a, b)| (sec(a.saturating_sub(1)), sec(b + 3).min(to)));
    // スライスの長さの上限より続く音は、そこで分ける
    list.flat_map(|(a, b)| (0..).map(move |i| a + i as f64 * SECS.1).take_while(move |s| b - s >= SECS.0).map(move |s| (s, (b - s).min(SECS.1)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sing::pitch::{tests::sing, track};

    const RATE: u32 = 48000;
    const GO: AtomicBool = AtomicBool::new(false);

    fn pcm(x: Vec<f32>) -> Pcm {
        Pcm::new(RATE, vec![x])
    }

    fn slicer(keys: [u8; 2], root: Option<f64>, secs: f64) -> Slicer {
        let mut p = Slicer::spread("m1", &[(0.0, secs)], keys[0]);
        (p.slices[0].keys, p.slices[0].root) = (keys, root);
        p
    }

    fn made(x: &Pcm, p: &Slicer) -> Piece {
        make(x, &Spec::of(p, &p.slices[0]), &GO).unwrap()
    }

    fn high(x: &[f32], a: f64, b: f64) -> Vec<f64> {
        let c = track(x, RATE, &GO).unwrap();
        c.pitch[(a / STEP) as usize..(b / STEP) as usize].iter().map(|p| *p as f64).collect()
    }

    fn inner(p: &Part) -> &[f32] {
        &p.sample.data[0][crate::sampler::PAD..][..p.sample.len]
    }

    /// もとの高さの鍵は、端のほかは素材のまま。ほかの鍵は、長さを変えずに高さだけ変わる
    #[test]
    fn each_key_gets_its_own_pitch() {
        let x = pcm(sing(RATE, 0.6, |_| Some(57.0), |_| 1.0));
        let p = made(&x, &slicer([55, 62], Some(57.0), 0.6));
        assert_eq!(p.parts.iter().map(|p| (p.first, p.last, p.center)).collect::<Vec<_>>(), (0..8).map(|i| (i, i, i)).collect::<Vec<_>>());
        let mut same = vec![0f32; 28800];
        x.read(0, 0, &mut same);
        assert_eq!(inner(&p.parts[2])[200..28500], same[200..28500]);
        for q in &p.parts {
            assert_eq!(q.sample.len, 28800);
            for v in high(inner(q), 0.1, 0.5) {
                assert!((v - 55.0 - q.first as f64).abs() < 0.15, "{} {v}", q.first);
            }
        }
        // 高さを変えないもの・テープのものは、1 つだけ
        assert_eq!(made(&x, &slicer([40, 40], None, 0.6)).parts.len(), 1);
        assert_eq!(made(&x, &Slicer { stretch: Stretch::Tape, ..slicer([40, 60], None, 0.6) }).parts.len(), 1);
        // 鍵・もとの高さを一緒に動かしても、音量を変えても、作り直さない
        let (a, mut b) = (slicer([55, 62], Some(57.0), 0.6), slicer([57, 64], Some(59.0), 0.6));
        b.slices[0].gain_db = -3.0;
        assert_eq!(Spec::of(&a, &a.slices[0]), Spec::of(&b, &b.slices[0]));
    }

    /// 話し声のように 1 音の中で高さが動くものも、弾いた鍵の高さにぴったり合う（もとの高さの鍵も）
    #[test]
    fn a_wandering_voice_is_made_level() {
        // 上がって下がる声。真ん中の高さは、鍵の間
        let x = pcm(sing(RATE, 0.8, |t| Some(57.4 + (t * 7.0).sin() * 2.5), |t| (t * 15.0).min(1.0) * ((0.8 - t) * 12.0).min(1.0)));
        let root = pitch(&x, 0.0, 0.8);
        let cents = |p: &Slicer| -> Vec<(f64, f64)> {
            made(&x, p)
                .parts
                .iter()
                .map(|q| {
                    let v: Vec<f64> = high(inner(q), 0.08, 0.7).iter().map(|v| (v - p.slices[0].keys[0] as f64 - q.first as f64) * 100.0).collect();
                    (v.iter().sum::<f64>() / v.len() as f64, v.iter().fold(0.0, |m: f64, v| m.max(v.abs())))
                })
                .collect()
        };
        for long in [Long::Stop, Long::Hold] {
            for (mean, most) in cents(&Slicer { flat: true, long, ..slicer([55, 60], root, 0.8) }) {
                assert!(mean.abs() < 4.0 && most < 15.0, "{long:?} {mean} {most}");
            }
        }
        // 揺れを残すものは、動いたまま
        assert!(cents(&slicer([55, 60], root, 0.8)).iter().all(|c| c.1 > 150.0));
        // 声でないもの・ほかの変え方では、何も変わらない
        let k = |p: Slicer| Spec::of(&p, &p.slices[0]);
        let p = Slicer { stretch: Stretch::Music, ..slicer([55, 60], root, 0.8) };
        assert_eq!(k(Slicer { flat: true, ..p.clone() }), k(p));
    }

    /// 打楽器のように高さの分からない音も、鍵で高さが変わる
    #[test]
    fn sounds_without_a_voice_change_too() {
        let mut s = 3u32;
        let x: Vec<f32> = (0..24000)
            .map(|i| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let t = i as f64 / RATE as f64;
                ((s >> 8) as f64 / (1 << 24) as f64 - 0.5) as f32 * (-t * 14.0).exp() as f32 * 0.8
            })
            .collect();
        let p = made(&pcm(x), &slicer([48, 60], Some(48.0), 0.5));
        // 高い所の割合（となりとの差の大きさ）が、上の鍵ほど大きい
        let bright = |p: &Part| {
            let x = inner(p);
            x.windows(2).map(|w| ((w[1] - w[0]) as f64).powi(2)).sum::<f64>() / x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()
        };
        assert!(bright(&p.parts[12]) > bright(&p.parts[0]) * 0.5 && bright(&p.parts[0]) > 0.5, "{} {}", bright(&p.parts[0]), bright(&p.parts[12]));
        assert_eq!(p.parts.len(), 13);
    }

    /// くり返す範囲を何度も回しても、継ぎ目で音が跳ねず、高さも変わらない
    #[test]
    fn held_notes_go_on_without_a_seam() {
        let long = |p: &Part, secs: f64| -> Vec<f32> {
            let (x, (a, b)) = p.held.as_ref().unwrap();
            let (x, a, b) = (&x.data[0][crate::sampler::PAD..][..x.len], *a, *b);
            assert!(b > a && b <= x.len(), "{a} {b} {}", x.len());
            (0..(secs * RATE as f64) as usize).map(|i| if i < b { x[i] } else { x[a + (i - a) % (b - a)] }).collect()
        };
        // 頭に息、真ん中に声、終わりは小さくなる
        let x = pcm(sing(RATE, 0.5, |t| Some(60.0 + (t * 40.0).sin() * 0.1), |t| (t * 20.0).min(1.0) * (1.0 - (t - 0.35).max(0.0) * 6.0)));
        let p = made(&x, &Slicer { long: Long::Hold, ..slicer([57, 64], Some(60.0), 0.5) });
        assert!(p.holds());
        for q in &p.parts {
            assert_eq!(q.sample.len, 24000);
            let y = long(q, 3.0);
            for v in high(&y, 0.15, 2.9) {
                assert!((v - 57.0 - q.first as f64).abs() < 0.35, "{} {v}", q.first);
            }
            let loud: Vec<f64> = (2..29).map(|i| rms(&y, i as f64 * 4800.0, (i + 1) as f64 * 4800.0)).collect();
            let (lo, hi) = loud.iter().fold((f64::MAX, 0f64), |m, v| (m.0.min(*v), m.1.max(*v)));
            assert!(hi / lo < 1.6, "{} {loud:?}", q.first);
            // 1 サンプルの跳びは、もとの音の跳びより大きくない
            let jump = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump(&y) < jump(inner(q)) * 1.3 + 0.01, "{} {} {}", q.first, jump(&y), jump(inner(q)));
        }
        // 和音（声として調べられないもの）も
        let y: Vec<f32> = (0..24000).map(|i| [220.0, 277.18, 329.63, 415.3].iter().map(|h| (2.0 * PI * h * i as f64 / RATE as f64).sin() * 0.15).sum::<f64>() as f32).collect();
        for stretch in [Stretch::Music, Stretch::Tape] {
            let p = made(&pcm(y.clone()), &Slicer { long: Long::Hold, stretch, ..slicer([57, 59], Some(57.0), 0.5) });
            for q in &p.parts {
                let y = long(q, 2.0);
                let loud: Vec<f64> = (1..19).map(|i| rms(&y, i as f64 * 4800.0, (i + 1) as f64 * 4800.0)).collect();
                let (lo, hi) = loud.iter().fold((f64::MAX, 0f64), |m, v| (m.0.min(*v), m.1.max(*v)));
                assert!(hi / lo < 1.5, "{stretch:?} {} {loud:?}", q.first);
            }
        }
        // 声の途中で切った、短いスライスでも、端のフェードがくり返す範囲に入らない
        for (secs, hz) in [(0.12, 57.0), (0.12, 60.3), (0.2, 50.0), (0.35, 64.0), (0.5, 57.4)] {
            let x = pcm(sing(RATE, secs, |t| Some(hz + (t * 30.0).sin() * 0.2), |t| 0.7 + 0.3 * t / secs));
            for q in &made(&x, &Slicer { long: Long::Hold, ..slicer([55, 62], Some(hz), secs) }).parts {
                let y = long(q, 1.5);
                let jump = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
                assert!(jump(&y) < jump(inner(q)) * 1.5 + 0.01, "{secs} {hz} {}: {} {}", q.first, jump(&y), jump(inner(q)));
                let loud: Vec<f64> = (4..30).map(|i| rms(&y, i as f64 * 2400.0, (i + 1) as f64 * 2400.0)).collect();
                let (lo, hi) = loud.iter().fold((f64::MAX, 0f64), |m, v| (m.0.min(*v), m.1.max(*v)));
                assert!(hi / lo < 1.6, "{secs} {hz} {}: {loud:?}", q.first);
            }
        }
        // 短すぎる・音のないものは、伸ばさない
        assert!(!made(&pcm(vec![0.0; 48000]), &Slicer { long: Long::Hold, ..slicer([60, 60], None, 1.0) }).holds());
        assert!(!made(&x, &Slicer { long: Long::Hold, ..slicer([60, 60], None, 0.02) }).holds());
    }

    /// 頭の無音や部屋の雑音は入れない。短い音も、長く続く音も、落とさない
    #[test]
    fn quiet_heads_are_left_out_and_nothing_loud_is_lost() {
        let mut r = 7u32;
        let mut noise = |n: usize, g: f32| -> Vec<f32> { (0..n).map(|_| { r = r.wrapping_mul(1664525).wrapping_add(1013904223); ((r >> 8) as f32 / (1 << 24) as f32 - 0.5) * 2.0 * g }).collect() };
        let voice = |secs: f64| sing(RATE, secs, |_| Some(60.0), |t| (t * 30.0).min(1.0) * ((secs - t) * 20.0).clamp(0.0, 1.0));
        // 0.5 秒の部屋の雑音（-50 dB）のあとに、声が 2 つ
        let mut x: Vec<f32> = noise(24000, 0.003);
        x.extend(voice(0.6));
        x.extend(voice(0.7));
        let v = cut(&pcm(x.clone()), How::Onsets(0.5), 0.0, 1.8);
        assert!(v.len() == 2 && (v[0].0 - 0.5).abs() < 0.01 && (v[1].0 - 1.1).abs() < 0.03, "{v:?}");
        // 声が 1 つだけでも
        let v = cut(&pcm(x[..52800].to_vec()), How::Onsets(0.5), 0.0, 1.1);
        assert!(v.len() == 1 && (v[0].0 - 0.5).abs() < 0.01, "{v:?}");
        // 頭にも音があれば、入れる
        let mut y = sing(RATE, 0.5, |_| Some(48.0), |_| 0.3);
        y.extend(voice(0.6));
        let v = cut(&pcm(y), How::Onsets(0.8), 0.0, 1.1);
        assert!(v.len() >= 2 && v[0].0 == 0.0, "{v:?}");
        // 0.5 秒ごとの、30 ms の音
        let mut z = vec![0f32; 96000];
        (0..4).for_each(|k| noise(1440, 0.5).into_iter().enumerate().for_each(|(i, v)| z[k * 24000 + 4800 + i] = v));
        assert_eq!(sounding(&pcm(z), 0.0, 2.0, 0.1).len(), 4);
        // 上限より長く続く音は、分ける
        let p = Pcm::new(8000, vec![vec![0.2f32; 8000 * 1300]]);
        assert_eq!(sounding(&p, 0.0, 1300.0, 0.1).iter().map(|v| (v.0.round(), v.1.round())).collect::<Vec<_>>(), [(0.0, 600.0), (600.0, 600.0), (1200.0, 100.0)]);
    }

    /// 長すぎるスライスは、鍵の間で波形を分け合う。使うメモリーの見込みは、作ったものと合う
    #[test]
    fn long_slices_share_their_sound() {
        let p = |secs, keys| slicer(keys, Some(60.0), secs);
        let of = |p: &Slicer| Spec::of(p, &p.slices[0]);
        assert!(!of(&p(2.0, [36, 84])).shares(48000, 2) && of(&p(20.0, [36, 84])).shares(48000, 2) && !of(&p(600.0, [60, 60])).shares(48000, 2));
        let x = pcm(sing(RATE, 0.5, |_| Some(60.0), |_| 1.0));
        let k = p(0.5, [58, 62]);
        let (want, got) = (of(&k).weight(RATE, 1) as f64, made(&x, &k).bytes() as f64);
        assert!((got / want - 1.0).abs() < 0.05, "{want} {got}");
        assert!(of(&p(600.0, [36, 84])).weight(48000, 2) > 1 << 30);
    }

    #[test]
    fn the_whole_range_is_cut() {
        let p = pcm(vec![0.1f32; 48000 * 4]);
        assert_eq!(cut(&p, How::Equal(4), 1.0, 3.0), [(1.0, 0.5), (1.5, 0.5), (2.0, 0.5), (2.5, 0.5)]);
        assert_eq!(cut(&p, How::Every(0.75), 1.0, 3.0), [(1.0, 0.75), (1.75, 0.75), (2.5, 0.5)]);
        assert!(cut(&p, How::Onsets(0.5), 1.0, 3.0).is_empty());
        assert_eq!(cut(&p, How::Sounding(0.1), 1.0, 3.0).len(), 1);
    }

    /// 本物の素材で、切れ方を見る: `LTV_SLICE_FILE` に音声のファイル
    #[test]
    #[ignore]
    fn show_the_cuts_of_a_file() {
        let Some(f) = std::env::var_os("LTV_SLICE_FILE") else { return };
        let p = Pcm::load::<f32>(std::path::Path::new(&f), None, 2, RATE, &GO, &mut |_| {}).unwrap();
        let all = p.len() as f64 / RATE as f64;
        for fine in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let v = onsets(&p, 0.0, all, fine);
            println!("細かさ {fine}: {} 個 {:.2?}", v.len(), &v[..v.len().min(40)]);
        }
        println!("音のある所: {:.2?}", sounding(&p, 0.0, all, 0.15));
    }

    #[test]
    fn cuts_are_found_where_sounds_begin() {
        // 0.5・1.1・1.4 秒に、短い音
        let at = [0.5, 1.1, 1.4];
        let tone = |hz: &[f64]| -> Vec<f32> {
            (0..96000)
                .map(|i| {
                    let t = i as f64 / RATE as f64;
                    let wave = hz.iter().map(|h| (2.0 * PI * h * t).sin()).sum::<f64>() / hz.len() as f64;
                    at.iter().map(|a| if t >= *a { (-(t - a) * 30.0).exp() * wave * 0.7 } else { 0.0 }).sum::<f64>() as f32
                })
                .collect()
        };
        let p = pcm(tone(&(1..40).map(|k| 150.0 * k as f64 * (1.0 + k as f64 * 0.003)).collect::<Vec<_>>()));
        assert!([0.0, 1.0].iter().all(|f| onsets(&p, 0.0, 2.0, *f).len() == 3) && onsets(&pcm(tone(&[900.0])), 0.0, 2.0, 0.5).len() == 3);
        // 浅いくぼみは、細かく切るときだけ
        let soft = pcm(sing(RATE, 2.0, |_| Some(60.0), |t| if (0.95..1.05).contains(&t) { 0.4 } else { 1.0 }));
        assert_eq!((onsets(&soft, 0.1, 1.9, 0.0).len(), onsets(&soft, 0.1, 1.9, 1.0).len()), (0, 1));
        let v = onsets(&p, 0.0, 2.0, 0.5);
        assert!(v.len() == 3 && v.iter().zip(at).all(|(v, a)| *v <= a + 0.001 && *v > a - 0.002), "{v:?}");
        assert_eq!(onsets(&p, 0.8, 1.3, 0.5).len(), 1);
        let v = sounding(&p, 0.0, 2.0, 0.05);
        assert!(v.len() == 3 && v.iter().zip(at).all(|(v, a)| v.0 <= a && v.0 > a - 0.03 && v.1 > 0.1 && v.1 < 0.3), "{v:?}");
        // 間が長いときだけ分ける
        assert_eq!(sounding(&p, 0.0, 2.0, 0.3).len(), 2);
        assert!(sounding(&pcm(vec![0.0; 48000]), 0.0, 1.0, 0.1).is_empty());
        // 声: ゆっくり立ち上がる音も、言い直した所で切れる
        let say = [(0.2, 0.6), (0.65, 1.0), (1.02, 1.5)];
        let on = |t: f64| say.iter().find(|s| (s.0..s.1).contains(&t)).map(|s| ((t - s.0) * 25.0).min(1.0) * ((s.1 - t) * 14.0).min(1.0));
        let p = pcm(sing(RATE, 2.0, |_| Some(60.0), |t| on(t).unwrap_or(0.0)));
        let v = onsets(&p, 0.0, 2.0, 0.5);
        assert!(v.len() == 3 && v.iter().zip(say).all(|(v, s)| (-0.003..0.01).contains(&(v - s.0))), "{v:?}");
        let v = pitch(&pcm(sing(RATE, 1.0, |_| Some(64.3), |_| 1.0)), 0.2, 0.5).unwrap();
        assert!((v - 64.3).abs() < 0.1, "{v}");
    }
}

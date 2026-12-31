//! 変えた値のとおりに、歌を作り直す。
//!
//! 声の周期ごとの目印（`Mark`）を付けて、1 周期ぶんの短い波を、新しい間隔で並べ直す（PSOLA）。波そのものは変えないので、
//! 高さを変えても声の太さは変わらない。長さは、同じ波を続けて使うか、とばして変える。
//! 変えていない所は、元の音をそのまま写す。

use super::pitch::{Curve, STEP, note_to_hz};
use super::split::{line, runs, smooth};
use crate::sampler::tables::{pick, read};
use crate::{Float, Result};
use lemonteavideo_song::model::{Voice, VoiceNote};
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// 声のない所の、目印の間隔（秒）
const HISS: f64 = 0.004;
/// 写す所と作る所をつなぐ長さ（秒）
const JOIN: f64 = 0.003;

/// 素材を調べた結果（変えた値には関係しないので、1 度だけ作る）
#[derive(Clone, Debug, Default)]
pub struct Study {
    pub rate: u32,
    pub curve: Curve,
    /// 声の続く所ごとの、周期の目印（サンプル。小数）
    runs: Vec<Run>,
}

#[derive(Clone, Debug, Default)]
struct Run {
    /// 声の範囲（サンプル）
    from: f64,
    to: f64,
    marks: Vec<f64>,
    /// 5 ms ごとの高さ（途切れは補ったもの）と、ゆっくりした流れ
    first: usize,
    pitch: Vec<f64>,
    slow: Vec<f64>,
}

impl Run {
    fn at(&self, v: &[f64], secs: f64) -> f64 {
        let x = (secs / STEP - self.first as f64).clamp(0.0, (v.len() - 1) as f64);
        let i = (x as usize).min(v.len().saturating_sub(2));
        let b = v.get(i + 1).copied().unwrap_or(v[i]);
        v[i] + (b - v[i]) * (x - i as f64)
    }
}

impl Study {
    /// `x` は左右を混ぜた 1 つのチャンネル
    pub fn new<T: Float>(x: &[T], rate: u32, stop: &AtomicBool) -> Result<Study> {
        let curve = super::pitch::track(x, rate, stop)?;
        let r = rate as f64;
        let list = runs(&curve);
        let runs: Vec<Run> = list
            .into_par_iter()
            .map(|(a, b)| {
                let pitch = line(&curve, a, b);
                // 流れ: 揺れ（5 Hz 前後）が消えるくらいに、なめらかに
                let slow = smooth(&pitch, 16.0);
                let (from, to) = (a as f64 * STEP * r, (b as f64 * STEP * r).min(x.len() as f64));
                let mut run = Run { from, to, marks: Vec::new(), first: a, pitch, slow };
                if !stop.load(Ordering::Relaxed) {
                    run.marks = marks(x, r, &run);
                }
                run
            })
            .collect();
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        Ok(Study { rate, curve, runs })
    }

    /// 1 音ずつに分ける
    pub fn split(&self) -> Vec<VoiceNote> {
        super::split::split(&self.curve)
    }

    /// 音 `n` の、素材の秒 `s` での、変えたあとの高さ（声のない所は None）
    pub fn sounding(&self, n: &VoiceNote, s: f64) -> Option<f64> {
        let r = self.rate as f64;
        let i = self.runs.partition_point(|x| x.from / r <= s);
        let run = self.runs.get(i.checked_sub(1)?).filter(|x| s < x.to / r)?;
        Some(run.at(&run.pitch, s) + Plan::lift(n, run, s))
    }

    /// 素材の `[a, b)`（サンプル）の中で、いちばん長く声が続く所の、周期の目印
    pub(crate) fn marks_in(&self, a: f64, b: f64) -> Option<Vec<f64>> {
        self.runs.iter().map(|r| r.marks.iter().copied().filter(|m| (a..b).contains(m)).collect::<Vec<f64>>()).max_by_key(|m| m.len()).filter(|m| m.len() >= 4)
    }

    /// 素材の `[a, b)` 秒の、真ん中の高さ
    pub fn middle(&self, a: f64, b: f64) -> Option<f64> {
        let (i, j) = ((a / STEP).ceil().max(0.0) as usize, ((b / STEP) as usize).min(self.curve.len()));
        let mut v: Vec<f64> = self.curve.pitch.get(i..j)?.iter().filter(|p| !p.is_nan()).map(|p| *p as f64).collect();
        (!v.is_empty()).then(|| (super::split::median(&mut v) * 1000.0).round() / 1000.0)
    }
}

/// 周期の目印: いちばん大きな所の山から始めて、前後へ、1 周期ずつ、いちばん似ている所をたどる
fn marks<T: Float>(x: &[T], rate: f64, run: &Run) -> Vec<f64> {
    let get = |i: i64| if i >= 0 { x.get(i as usize).map_or(0.0, |v| v.to_f64()) } else { 0.0 };
    let period = |at: f64| rate / note_to_hz(run.at(&run.pitch, at / rate));
    let (a, b) = (run.from as i64, run.to as i64);
    // 上と下の、大きく振れる側
    let side = {
        let (mut up, mut down) = (0.0f64, 0.0f64);
        (a..b).for_each(|i| (up, down) = (up.max(get(i)), down.max(-get(i))));
        if up >= down { 1.0 } else { -1.0 }
    };
    let Some(top) = (a..b).max_by(|i, j| (get(*i) * side).total_cmp(&(get(*j) * side))) else { return Vec::new() };
    let step = |m: f64, dir: f64| -> Option<f64> {
        let t = period(m);
        let half = (t / 2.0).ceil() as i64;
        let c = m.round() as i64;
        let near = (m + dir * t).round() as i64;
        let reach = (t * 0.16).ceil() as i64;
        let base: Vec<f64> = (-half..=half).map(|k| get(c + k)).collect();
        let e0: f64 = base.iter().map(|v| v * v).sum::<f64>() + 1e-12;
        let score = |d: i64| {
            let (mut s, mut e) = (0.0, 1e-12);
            for (k, v) in base.iter().enumerate() {
                let w = get(near + d + k as i64 - half);
                s += v * w;
                e += w * w;
            }
            // 予想の近くを、少しだけ優先する
            s / (e0 * e).sqrt() - 0.12 * (d as f64 / t).powi(2)
        };
        let v: Vec<f64> = (-reach - 1..=reach + 1).map(score).collect();
        let i = (1..v.len() - 1).max_by(|p, q| v[*p].total_cmp(&v[*q]))?;
        let q = v[i - 1] - 2.0 * v[i] + v[i + 1];
        let f = if q < -1e-12 { (0.5 * (v[i - 1] - v[i + 1]) / q).clamp(-0.5, 0.5) } else { 0.0 };
        let n = near as f64 + (i as i64 - 1 - reach) as f64 + f + (m - c as f64);
        (n > run.from - t * 0.5 && n < run.to + t * 0.5).then_some(n)
    };
    let mut v = vec![top as f64];
    while let Some(n) = step(v[v.len() - 1], 1.0) {
        v.push(n);
    }
    let mut back = Vec::new();
    let mut m = top as f64;
    while let Some(n) = step(m, -1.0) {
        back.push(n);
        m = n;
    }
    back.reverse();
    back.extend(v);
    back
}

/// 曲げ方のもと: 音ごとの、素材の範囲 → 鳴らす範囲
struct Plan<'a> {
    notes: Vec<&'a VoiceNote>,
    /// (素材の秒, 鳴らす秒)。時刻の順
    knots: Vec<(f64, f64)>,
}

impl Plan<'_> {
    fn new<'a>(voice: Option<&'a Voice>, study: &Study) -> Plan<'a> {
        let notes: Vec<&VoiceNote> = voice.iter().flat_map(|v| &v.notes).filter(|n| n.to > n.from).collect();
        // 素材の頭から歌い出すときは、頭より前を無音として置いておく（遅らせた分が、歌の引き伸ばしにならないように）
        let head = if notes.first().is_some_and(|n| n.from < 0.05 && (n.shift != 0.0 || n.scale != 1.0)) { -100.0 } else { 0.0 };
        let mut knots: Vec<(f64, f64)> = vec![(head, head)];
        let mut push = |s: f64, o: f64| {
            let l = knots[knots.len() - 1];
            // 前へ戻らず、つぶれすぎないように
            if s > l.0 + 1e-6 {
                knots.push((s, o.max(l.1 + (s - l.0) * 0.05)));
            } else if o != l.1 {
                let k = knots.len() - 1;
                if k > 0 {
                    knots[k].1 = o.max(knots[k - 1].1 + (s - knots[k - 1].0) * 0.05);
                }
            }
        };
        for (i, n) in notes.iter().enumerate() {
            if n.shift == 0.0 && n.scale == 1.0 && notes.get(i + 1).is_none_or(|x| x.shift == 0.0 || x.from > n.to + 1e-6) && (i == 0 || notes[i - 1].to < n.from - 1e-6 || notes[i - 1].scale == 1.0) {
                push(n.from, n.from);
                push(n.to, n.to);
                continue;
            }
            let start = n.from + n.shift;
            let end = start + (n.to - n.from) * n.scale;
            push(n.from, start);
            // 頭と終わりの子音は、長さを変えない（声の所だけを伸び縮みさせる）
            let r = study.rate as f64;
            let voiced: Vec<(f64, f64)> = study.runs.iter().map(|x| (x.from / r, x.to / r)).filter(|x| x.1 > n.from && x.0 < n.to).collect();
            if let (Some(a), Some(b)) = (voiced.first(), voiced.last()) {
                let (head, tail) = ((a.0 - n.from).max(0.0), (n.to - b.1).max(0.0));
                if end - start > (head + tail) * 1.3 {
                    push(n.from + head, start + head);
                    push(n.to - tail, end - tail);
                }
            }
            push(n.to, end);
        }
        Plan { notes, knots }
    }

    /// 鳴らす秒 → 素材の秒（最後の点の先は、ずれたまま続く）
    fn source(&self, o: f64) -> f64 {
        let k = &self.knots;
        let i = k.partition_point(|x| x.1 <= o);
        if i == 0 {
            return o;
        }
        let a = k[i - 1];
        match k.get(i) {
            Some(b) => a.0 + (o - a.1) * (b.0 - a.0) / (b.1 - a.1).max(1e-9),
            None => a.0 + (o - a.1),
        }
    }

    /// 素材の秒 → 鳴らす秒
    fn sound(&self, s: f64) -> f64 {
        let k = &self.knots;
        let i = k.partition_point(|x| x.0 <= s);
        let a = k[i.max(1) - 1];
        match k.get(i) {
            Some(b) => a.1 + (s - a.0) * (b.1 - a.1) / (b.0 - a.0).max(1e-9),
            None => a.1 + (s - a.0),
        }
    }

    fn note(&self, s: f64) -> Option<&VoiceNote> {
        let i = self.notes.partition_point(|n| n.from <= s);
        self.notes.get(i.checked_sub(1)?).filter(|n| s < n.to).copied()
    }

    /// 音 `n` の、素材の高さに足す量（半音）
    fn lift(n: &VoiceNote, run: &Run, s: f64) -> f64 {
        let (p, slow) = (run.at(&run.pitch, s), run.at(&run.slow, s));
        (n.pitch - n.found) + (slow - n.found) * (n.drift - 1.0) + (p - slow) * (n.vibrato - 1.0)
    }

    /// 素材の秒の所の (高さに足す半音, 声の太さの半音)。つながった音の間は、なめらかに移る
    fn bend(&self, run: &Run, s: f64) -> (f64, f64) {
        const SOFT: f64 = 0.02;
        let one = |n: Option<&VoiceNote>| n.map_or((0.0, 0.0), |n| (Self::lift(n, run, s), n.formant));
        let here = one(self.note(s));
        let i = self.notes.partition_point(|n| n.from <= s);
        let mix = |t: f64, a: (f64, f64), b: (f64, f64)| {
            let w = t.clamp(0.0, 1.0);
            let w = w * w * (3.0 - 2.0 * w);
            (a.0 + (b.0 - a.0) * w, a.1 + (b.1 - a.1) * w)
        };
        // 境の前後 20 ms で、となりの値と混ぜる
        if let Some(n) = self.notes.get(i)
            && n.from - s < SOFT
            && i > 0
            && self.notes[i - 1].to > n.from - 1e-6
        {
            return mix(0.5 - (n.from - s) / SOFT / 2.0, here, one(Some(n)));
        }
        if i > 1
            && let n = self.notes[i - 1]
            && s - n.from < SOFT
            && self.notes[i - 2].to > n.from - 1e-6
        {
            return mix(0.5 + (s - n.from) / SOFT / 2.0, one(Some(self.notes[i - 2])), here);
        }
        here
    }

    /// 音量の倍率（音の境では、なめらかに）
    fn gain(&self, s: f64) -> f64 {
        const SOFT: f64 = 0.008;
        let one = |n: &VoiceNote| if n.mute { 0.0 } else { 10f64.powf(n.gain_db / 20.0) };
        let i = self.notes.partition_point(|n| n.from <= s);
        let mut g = 1.0;
        for n in &self.notes[i.saturating_sub(2)..(i + 1).min(self.notes.len())] {
            // 音の中にいる割合
            let w = ((s - n.from) / SOFT + 0.5).min((n.to - s) / SOFT + 0.5).clamp(0.0, 1.0);
            g += (one(n) - 1.0) * w;
        }
        g.max(0.0)
    }
}

/// 出力の一部
#[derive(Clone, Copy, Debug, PartialEq)]
enum Piece {
    /// 元の音を写す: 出力 [a, b)（サンプル）は、素材の (出力の位置 + ずれ)
    Copy { a: f64, b: f64, shift: f64 },
    /// 声を作る（声の続く所の番号）
    Voice { a: f64, b: f64, run: usize },
    /// 声のない所の長さを変える
    Hiss { a: f64, b: f64 },
}

impl Piece {
    fn range(self) -> (f64, f64) {
        match self {
            Piece::Copy { a, b, .. } | Piece::Voice { a, b, .. } | Piece::Hiss { a, b } => (a, b),
        }
    }
}

/// 作り直す。`map` は出力（サンプル）→ 音単位の編集をしたあとの時刻（サンプル）、`pitch` は全体に足す半音
pub fn make<T: Float, O: Float>(study: &Study, x: &[Vec<T>], len: usize, map: &(dyn Fn(f64) -> f64 + Sync), pitch: f64, voice: Option<&Voice>, stop: &AtomicBool) -> Result<Vec<Vec<O>>> {
    let r = study.rate as f64;
    let plan = Plan::new(voice, study);
    // 出力のサンプル → 素材の秒
    let src = |o: f64| plan.source(map(o) / r);
    // 素材の秒 → 出力のサンプル（だんだん狭める）
    let back = |s: f64| {
        let want = plan.sound(s) * r;
        let (mut a, mut b) = (0.0, len as f64);
        if map(b) <= want {
            return b;
        }
        for _ in 0..60 {
            let m = (a + b) / 2.0;
            if map(m) < want { a = m } else { b = m }
        }
        (a + b) / 2.0
    };
    // 折れ目の、出力の中の位置（時刻の順）
    let folds: Vec<f64> = plan.knots.iter().map(|k| back(k.0)).collect();
    // 出力を、声の続く所とその間に分ける
    let mut pieces: Vec<Piece> = Vec::new();
    let mut at = 0.0;
    let gap = |a: f64, b: f64, pieces: &mut Vec<Piece>| {
        // 折れ目ごとに、ただずれただけの所は写し、伸び縮みした所は作る
        let mut a = a;
        let mut cuts: Vec<f64> = folds[folds.partition_point(|k| *k <= a + 1.0)..].iter().copied().take_while(|k| *k < b - 1.0).collect();
        cuts.push(b);
        for c in cuts {
            if c - a < 0.5 {
                continue;
            }
            let (s0, s1) = (src(a + 0.01) * r, src(c - 0.01) * r);
            let even = ((s1 - s0) - (c - a - 0.02)).abs() < 1.0;
            pieces.push(if even { Piece::Copy { a, b: c, shift: (s0 - a - 0.01).round() } } else { Piece::Hiss { a, b: c } });
            a = c;
        }
    };
    for (i, run) in study.runs.iter().enumerate() {
        let (a, b) = (back(run.from / r), back(run.to / r));
        if b - a < 1.0 || run.marks.len() < 3 {
            continue;
        }
        gap(at, a, &mut pieces);
        let (s0, s1) = (src(a + 0.01) * r, src(b - 0.01) * r);
        let mid = src((a + b) / 2.0) * r;
        let straight = ((s1 - s0) - (b - a - 0.02)).abs() < 1.0 && (mid - (s0 + s1) / 2.0).abs() < 1.0;
        let same = pitch == 0.0 && plan.notes.iter().filter(|n| n.to * r > run.from && n.from * r < run.to).all(|n| n.pitch == n.found && n.drift == 1.0 && n.vibrato == 1.0 && n.formant == 0.0);
        pieces.push(if straight && same { Piece::Copy { a, b, shift: (s0 - a - 0.01).round() } } else { Piece::Voice { a, b, run: i } });
        at = b;
    }
    gap(at, len as f64, &mut pieces);
    // 続けて同じだけずれた所は、1 つに
    let mut list: Vec<Piece> = Vec::new();
    for p in pieces {
        match (list.last_mut(), p) {
            (Some(Piece::Copy { b, shift, .. }), Piece::Copy { b: c, shift: s, .. }) if *shift == s => *b = c,
            _ => list.push(p),
        }
    }
    let join = JOIN * r;
    let ch = x.len().max(1);
    let done: Vec<(usize, Vec<Vec<f64>>)> = list
        .par_iter()
        .map(|p| {
            let (a, b) = p.range();
            let first = (a - join).floor().max(0.0) as usize;
            let last = ((b + join).ceil() as usize).min(len);
            if stop.load(Ordering::Relaxed) || last <= first {
                return (first, Vec::new());
            }
            let mut out = vec![vec![0f64; last - first]; ch];
            match *p {
                Piece::Copy { shift, .. } => {
                    for (o, x) in out.iter_mut().zip(x) {
                        for (i, v) in o.iter_mut().enumerate() {
                            let k = (first + i) as f64 + shift;
                            if k >= 0.0 {
                                *v = x.get(k as usize).map_or(0.0, |v| v.to_f64());
                            }
                        }
                    }
                }
                Piece::Voice { run, .. } => voice_part(&study.runs[run], x, first, last, r, &src, &plan, pitch, &mut out),
                Piece::Hiss { .. } => hiss_part(x, first, last, r, &src, &mut out),
            }
            // となりとの間を、なめらかに入れ替える
            for o in &mut out {
                for (i, v) in o.iter_mut().enumerate() {
                    let t = (first + i) as f64;
                    let up = if a <= 0.0 { 1.0 } else { ((t - (a - join)) / (2.0 * join)).clamp(0.0, 1.0) };
                    let down = if b >= len as f64 { 1.0 } else { (((b + join) - t) / (2.0 * join)).clamp(0.0, 1.0) };
                    *v *= up.min(down);
                }
            }
            (first, out)
        })
        .collect();
    if stop.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    let mut out = vec![vec![0f64; len]; ch];
    for (first, part) in done {
        for (o, p) in out.iter_mut().zip(part) {
            for (o, v) in o[first..].iter_mut().zip(p) {
                *o += v;
            }
        }
    }
    // 音量（変えていなければ、1 サンプルも触らない）
    let loud = plan.notes.iter().any(|n| n.mute || n.gain_db != 0.0);
    Ok(out
        .into_par_iter()
        .map(|o| o.into_iter().enumerate().map(|(i, v)| O::from_f64(if loud { v * plan.gain(src(i as f64)) } else { v })).collect())
        .collect())
}

/// 1 つの短い波を置く: 素材の `m` を真ん中にした、前 `l`・後ろ `r` の波を、出力の `at` に。`speed` は波を読む速さ（声の太さ）
#[allow(clippy::too_many_arguments)]
fn grain<T: Float>(x: &[Vec<T>], out: &mut [Vec<f64>], first: usize, m: f64, l: f64, r: f64, at: f64, speed: f64, gain: f64) {
    let table = pick(speed);
    let a = (at - l / speed).ceil().max(first as f64) as usize;
    let b = (at + r / speed).floor() as usize;
    let whole = speed == 1.0 && (at - m).fract().abs() < 1e-9;
    for i in a..=b {
        let Some(k) = i.checked_sub(first).filter(|k| *k < out[0].len()) else { continue };
        let d = i as f64 - at;
        let u = if d < 0.0 { -d * speed / l } else { d * speed / r };
        let w = (0.5 + 0.5 * (std::f64::consts::PI * u.min(1.0)).cos()) * gain;
        let s = m + d * speed;
        for (o, x) in out.iter_mut().zip(x) {
            o[k] += w * if whole { if s >= 0.0 { x.get(s.round() as usize).map_or(0.0, |v| v.to_f64()) } else { 0.0 } } else { read(x, s, table) };
        }
    }
}

/// 声の所: 周期の目印ごとの波を、新しい間隔で並べる
#[allow(clippy::too_many_arguments)]
fn voice_part<T: Float>(run: &Run, x: &[Vec<T>], first: usize, last: usize, rate: f64, src: &dyn Fn(f64) -> f64, plan: &Plan, pitch: f64, out: &mut [Vec<f64>]) {
    let m = &run.marks;
    let nearest = |s: f64| {
        let i = m.partition_point(|v| *v < s).clamp(1, m.len() - 1);
        if s - m[i - 1] < m[i] - s { i - 1 } else { i }
    };
    // 目印の外側は、端の間隔のまま続ける
    let mark = |i: i64| {
        if i < 0 {
            m[0] + i as f64 * (m[1] - m[0])
        } else if i as usize >= m.len() {
            m[m.len() - 1] + (i - m.len() as i64 + 1) as f64 * (m[m.len() - 1] - m[m.len() - 2])
        } else {
            m[i as usize]
        }
    };
    // 範囲の始まりの手前から。はじめの波は、素材の目印とぴったり合わせる
    let begin = first as f64;
    let s0 = src(begin.max(0.0)) * rate;
    let k = nearest(s0.max(m[0]));
    let mut at = begin + (mark(k as i64) - s0);
    while at > begin {
        at -= mark(1) - mark(0);
    }
    while at < last as f64 + rate / 50.0 {
        let s = src(at) * rate;
        // 声の範囲の外では、いちばん端の波の続きの所を使う
        let i = if s < m[0] { -(((m[0] - s) / (m[1] - m[0])).round() as i64) } else if s > m[m.len() - 1] { m.len() as i64 - 1 + ((s - m[m.len() - 1]) / (m[m.len() - 1] - m[m.len() - 2])).round() as i64 } else { nearest(s) as i64 };
        let (a, c, b) = (mark(i - 1), mark(i), mark(i + 1));
        let (l, r) = (c - a, b - c);
        let (lift, formant) = plan.bend(run, s / rate);
        let ratio = ((lift + pitch) / 12.0).exp2();
        let speed = (formant / 12.0).exp2();
        // 間隔が変わると大きさも変わるので、戻す
        grain(x, out, first, c, l, r, at, speed, (speed / ratio).sqrt());
        // 次の波まで: 素材の周期を、高さの分だけ縮める
        let p = s.clamp(m[0], m[m.len() - 1]);
        let j = m.partition_point(|v| *v <= p).clamp(1, m.len() - 1);
        at += (m[j] - m[j - 1]) / ratio;
    }
}

/// 声のない所: 短い波を、決まった間隔で並べる
fn hiss_part<T: Float>(x: &[Vec<T>], first: usize, last: usize, rate: f64, src: &dyn Fn(f64) -> f64, out: &mut [Vec<f64>]) {
    let step = (HISS * rate).round();
    let mut at = first as f64 - step;
    let mut k = 0u32;
    while at < last as f64 + step {
        let s = (src(at.max(0.0)) * rate).round();
        // 同じ所を続けて使うと「ブー」と鳴るので、少しずつずらす
        let slip = [0.0, 0.31, -0.23, 0.12, -0.37][k as usize % 5] * step * 0.5;
        let even = (src(at.max(0.0) + step) * rate - s - step).abs() < 1.0;
        grain(x, out, first, s + if even { 0.0 } else { slip.round() }, step, step, at, 1.0, 1.0);
        at += step;
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sing::pitch::tests::{GO, sing};
    use crate::sing::pitch::track;

    const RATE: u32 = 48000;

    fn study(x: &[f32]) -> (Study, Voice) {
        let s = Study::new(x, RATE, &GO).unwrap();
        let v = Voice { notes: s.split(), ..Default::default() };
        (s, v)
    }

    fn run(s: &Study, x: &[f32], v: &Voice) -> Vec<f32> {
        make::<f32, f32>(s, &[x.to_vec()], x.len(), &|t| t, 0.0, Some(v), &GO).unwrap().remove(0)
    }

    /// 3 つの音: つながった 2 つと、子音のあとの 1 つ
    fn song() -> Vec<f32> {
        let note = |t: f64| match t {
            t if (0.2..0.7).contains(&t) => Some(60.0),
            t if (0.7..1.2).contains(&t) => Some(64.0),
            t if (1.6..2.4).contains(&t) => Some(62.0),
            _ => None,
        };
        sing(RATE, 2.6, note, |t| if note(t).is_some() { 1.0 } else if (1.5..1.6).contains(&t) { 0.6 } else { 0.0 })
    }

    #[test]
    fn nothing_changes_when_nothing_is_edited() {
        let x = song();
        let (s, mut v) = study(&x);
        assert_eq!(v.notes.len(), 3, "{:?}", v.notes.iter().map(|n| (n.from, n.to, n.found)).collect::<Vec<_>>());
        assert_eq!(run(&s, &x, &v), x);
        // 音量だけを変えたときは、ほかの音は 1 サンプルも変わらない
        v.notes[2].gain_db = -6.0;
        let y = run(&s, &x, &v);
        assert_eq!(y[..(1.45 * RATE as f64) as usize], x[..(1.45 * RATE as f64) as usize]);
        assert!((y[96000] / x[96000] - 0.50118724).abs() < 1e-4);
    }

    #[test]
    fn one_note_moves_and_the_rest_stays() {
        let x = song();
        let (s, mut v) = study(&x);
        v.notes[2].pitch += 3.0;
        let y = run(&s, &x, &v);
        // 前の音は、そのまま
        let edge = (1.45 * RATE as f64) as usize;
        assert_eq!(y[..edge], x[..edge]);
        let c = track(&y, RATE, &GO).unwrap();
        for i in 325..470 {
            assert!((c.pitch[i] as f64 - 65.0).abs() < 0.08, "{i}: {}", c.pitch[i]);
        }
        // 大きさも、だいたいそのまま
        let old = track(&x, RATE, &GO).unwrap();
        assert!((c.loud[400] - old.loud[400]).abs() < 1.5, "{} {}", c.loud[400], old.loud[400]);

        // つながった音の、後ろだけ
        let (s, mut v) = study(&x);
        v.notes[1].pitch -= 2.0;
        let c = track(&run(&s, &x, &v), RATE, &GO).unwrap();
        assert!((45..130).all(|i| (c.pitch[i] as f64 - 60.0).abs() < 0.06), "{:?}", &c.pitch[45..130]);
        assert!((150..235).all(|i| (c.pitch[i] as f64 - 62.0).abs() < 0.08), "{:?}", &c.pitch[150..235]);
    }

    /// 素材の頭から始まる音を遅らせると、頭は無音になる（声が引き伸ばされない）。早めると、頭が切れる
    #[test]
    fn a_note_at_the_very_start_can_move() {
        let note = |t: f64| (0.006..0.8).contains(&t).then_some(60.0);
        let x = sing(RATE, 2.0, note, |t| if note(t).is_some() { 1.0 } else { 0.0 });
        let (s, mut v) = study(&x);
        assert_eq!(v.notes.len(), 1);
        let loud = |y: &[f32], a: f64, b: f64| { let y = &y[(a * RATE as f64) as usize..(b * RATE as f64) as usize]; (y.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / y.len() as f64).sqrt() };
        let full = loud(&run(&s, &x, &v), 0.2, 0.6);
        v.notes[0].shift = 0.3;
        let y = run(&s, &x, &v);
        assert!(loud(&y, 0.0, 0.28) < full * 0.01 && loud(&y, 0.35, 1.0) > full * 0.8 && loud(&y, 1.15, 1.9) < full * 0.05, "{} {} {}", loud(&y, 0.0, 0.28), loud(&y, 0.35, 1.0), loud(&y, 1.15, 1.9));
        v.notes[0].shift = -0.3;
        let y = run(&s, &x, &v);
        assert!(loud(&y, 0.0, 0.4) > full * 0.8 && loud(&y, 0.55, 1.5) < full * 0.05, "{} {}", loud(&y, 0.0, 0.4), loud(&y, 0.55, 1.5));
    }

    #[test]
    fn vibrato_and_length_change() {
        let note = |t: f64| Some(64.0 + 0.5 * (2.0 * std::f64::consts::PI * 5.5 * t).sin());
        let x = sing(RATE, 2.0, note, |t| if (0.2..1.8).contains(&t) { 1.0 } else { 0.0 });
        let (s, mut v) = study(&x);
        assert_eq!(v.notes.len(), 1);
        v.notes[0].vibrato = 0.0;
        let c = track(&run(&s, &x, &v), RATE, &GO).unwrap();
        let p = &c.pitch[60..340];
        let (lo, hi) = p.iter().fold((f32::MAX, f32::MIN), |a, v| (a.0.min(*v), a.1.max(*v)));
        assert!(hi - lo < 0.22 && (p[100] - 64.0).abs() < 0.12, "{lo} {hi}");

        // 半分の長さにして、0.3 秒遅らせる
        let (s, mut v) = study(&x);
        (v.notes[0].scale, v.notes[0].shift) = (0.5, 0.3);
        let c = track(&run(&s, &x, &v), RATE, &GO).unwrap();
        let on: Vec<usize> = (0..c.len()).filter(|i| !c.pitch[*i].is_nan() && c.loud[*i] > -40.0).collect();
        assert!((on[0] as i64 - 100).abs() < 6 && (on[on.len() - 1] as i64 - 260).abs() < 8, "{} {}", on[0], on[on.len() - 1]);
        // 揺れの速さは、長さと一緒に変わる。高さは変わらない
        assert!((110..250).all(|i| (c.pitch[i] - 64.0).abs() < 0.7));
    }

    /// 本物の歌での速さの確かめ用（`LTV_VOICE=ファイル cargo test -p lemonteavideo-sound -- --ignored --nocapture real_voice`）。数だけを出す
    #[test]
    #[ignore]
    fn real_voice() {
        let p = std::path::PathBuf::from(std::env::var_os("LTV_VOICE").expect("LTV_VOICE"));
        let secs = std::env::var("LTV_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120.0f64);
        let pcm = crate::pcm::Pcm::load::<f32>(&p, None, 1, RATE, &GO, &mut |_| {}).unwrap();
        let mut x = vec![0f32; (pcm.len() as usize).min((secs * RATE as f64) as usize)];
        pcm.read(0, 0, &mut x);
        let t = std::time::Instant::now();
        let s = Study::new(&x, RATE, &GO).unwrap();
        let a = t.elapsed().as_secs_f64();
        let mut v = Voice { notes: s.split(), ..Default::default() };
        let b = t.elapsed().as_secs_f64() - a;
        let voiced = s.curve.pitch.iter().filter(|p| !p.is_nan()).count() as f64 / s.curve.len().max(1) as f64;
        // 何も変えなければ、そのまま
        assert!(run(&s, &x, &v) == x);
        v.notes.iter_mut().for_each(|n| n.pitch = n.pitch.round());
        let t = std::time::Instant::now();
        let y = run(&s, &x, &v);
        let c = t.elapsed().as_secs_f64();
        // できた音の高さが、狙いに合っているか（音ごとの真ん中）
        let z = Study::new(&y, RATE, &GO).unwrap();
        let mut off: Vec<f64> = v.notes.iter().filter(|n| n.to - n.from > 0.15).filter_map(|n| Some((z.middle(n.from + (n.to - n.from) * 0.2, n.to - (n.to - n.from) * 0.2)? - n.pitch).abs())).collect();
        off.sort_by(f64::total_cmp);
        let at = |k: f64| off.get(((off.len() as f64 - 1.0) * k) as usize).copied().unwrap_or(0.0);
        println!("長さ {:.0} 秒 / 調べる {a:.2} 秒 / 分ける {b:.2} 秒 / 作り直す {c:.2} 秒 / 声 {:.0}% / 音 {} / 高さのずれ 真ん中 {:.3}・90% {:.3}・最大 {:.3}", x.len() as f64 / RATE as f64, voiced * 100.0, v.notes.len(), at(0.5), at(0.9), at(1.0));
    }

    #[test]
    fn the_whole_clip_can_be_stretched_and_transposed() {
        let x = song();
        let s = Study::new(&x, RATE, &GO).unwrap();
        let len = (x.len() as f64 * 1.25) as usize;
        let y = make::<f32, f64>(&s, &[x.clone(), x.clone()], len, &|t| t / 1.25, -3.0, None, &GO).unwrap();
        assert_eq!((y.len(), y[0].len()), (2, len));
        assert_eq!(y[0], y[1]);
        let c = track(&y[0], RATE, &GO).unwrap();
        for (a, b, n) in [(0.3, 0.8, 57.0), (0.95, 1.45, 61.0), (2.1, 2.9, 59.0)] {
            assert!(((a / STEP) as usize..(b / STEP) as usize).all(|i| (c.pitch[i] as f64 - n).abs() < 0.1), "{n}");
        }
    }
}

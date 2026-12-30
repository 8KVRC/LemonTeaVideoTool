//! 音声（伴奏や、混ぜ終わった曲）から、コードと調（途中の転調も）を聞き取る。
//!
//! 1. 拍ごとに、鳴っている高さの山を拾う（全体の調律のずれは、山の並びから見つけて直す）
//! 2. 倍音（3 倍・5 倍など）でできた見かけの音を弱めて、12 の音と、低い音の強さにする
//! 3. コードの種類ごとの「鳴るはずの音」との合い方に、調のコードになりやすいこと・小節の頭で変わりやすいことを合わせて、
//!    曲の全体でいちばん自然な並びを選ぶ（動的計画法）

use crate::bank::Bank;
use crate::render::{Span, Target, collect};
use crate::{Float, Result};
use lemonteavideo_song::model::{KeyAt, Stretch, TrackKind};
use lemonteavideo_song::theory::{KINDS, Scale};
use lemonteavideo_song::{Chord, ChordAt, Clip, Op, Song, TICKS, Tick, TimeMap, Tonality};
use rayon::prelude::*;
use rustfft::{FftPlanner, num_complex::Complex};
use std::sync::atomic::{AtomicBool, Ordering};

/// 聞き分けるコードの種類
const LIST: [&str; 8] = ["", "m", "7", "M7", "m7", "sus4", "dim", "m7b5"];

/// 1 拍の音: 12 の音の強さ（合計 1）と、低い音だけのもの、全体の大きさ
#[derive(Clone, Copy, Default)]
struct Beat {
    all: [f64; 12],
    low: [f64; 12],
    loud: f64,
}

/// 高さの山（MIDI の番号, 強さ）
type Peak = (f64, f64);

fn peaks<T: Float>(x: &[Vec<T>], rate: u32, from: f64, to: f64, fft: &std::sync::Arc<dyn rustfft::Fft<f64>>) -> Vec<Peak> {
    let n = fft.len();
    let (a, m) = ((from * rate as f64) as i64, (((to - from) * rate as f64) as usize).clamp(16, n));
    let mut b = vec![Complex::default(); n];
    for (i, b) in b.iter_mut().enumerate().take(m) {
        let k = a + i as i64;
        let v = if k >= 0 { x.iter().map(|c| c.get(k as usize).map_or(0.0, |v| v.to_f64())).sum::<f64>() / x.len() as f64 } else { 0.0 };
        *b = Complex::new(v * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / m as f64).cos()), 0.0);
    }
    fft.process(&mut b);
    let hz = rate as f64 / n as f64;
    let (lo, hi) = ((45.0 / hz) as usize, ((2200.0 / hz) as usize).min(n / 2 - 2));
    let mag: Vec<f64> = b[..hi + 2].iter().map(|c| c.norm() / m as f64).collect();
    // まわりより高い所だけ（打楽器のような、なだらかな音を除く）
    let wide = (60.0 / hz) as usize;
    let mut sum = vec![0.0; mag.len() + 1];
    for (i, v) in mag.iter().enumerate() {
        sum[i + 1] = sum[i] + v;
    }
    (lo.max(2)..hi)
        .filter(|k| mag[*k] > mag[k - 1] && mag[*k] >= mag[k + 1])
        .filter_map(|k| {
            let (p, q) = (k.saturating_sub(wide), (k + wide + 1).min(mag.len()));
            let floor = (sum[q] - sum[p]) / (q - p) as f64;
            let v = mag[k] - floor * 1.3;
            // 山の本当の位置
            let (a, b, c) = (mag[k - 1].max(1e-12).ln(), mag[k].max(1e-12).ln(), mag[k + 1].max(1e-12).ln());
            let d = 0.5 * (a - c) / (a - 2.0 * b + c);
            (v > 1e-6).then(|| (69.0 + 12.0 * ((k as f64 + d.clamp(-0.5, 0.5)) * hz / 440.0).log2(), v))
        })
        .collect()
}

/// 倍音でできた山を弱める（低い方から）
fn thin(v: &mut [Peak]) {
    for i in 0..v.len() {
        let (k, a) = v[i];
        for (step, keep) in [(12.0, 0.45), (19.02, 0.5), (24.0, 0.3), (27.86, 0.4), (31.02, 0.25), (33.69, 0.2)] {
            for x in v[i + 1..].iter_mut().skip_while(|x| x.0 < k + step - 0.4).take_while(|x| x.0 < k + step + 0.4) {
                // オクターブ上は、同じ音なので消しすぎない
                x.1 = (x.1 - a * keep).max(x.1 * if step == 12.0 || step == 24.0 { 0.5 } else { 0.1 });
            }
        }
    }
}

/// 調律のずれ（半音より小さい分）
fn tuning(raw: &[Vec<Peak>]) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for (k, a) in raw.iter().flatten().filter(|p| p.0 > 45.0) {
        let (y, z) = (std::f64::consts::TAU * k).sin_cos();
        (s, c) = (s + y * a.sqrt(), c + z * a.sqrt());
    }
    s.atan2(c) / std::f64::consts::TAU
}

fn beat(v: &[Peak], tune: f64) -> Beat {
    let mut b = Beat::default();
    for (k, a) in v {
        let k = k - tune;
        let near = k.round();
        let w = a.sqrt() * (-0.5 * ((k - near) / 0.22).powi(2)).exp();
        let pc = (near as i64).rem_euclid(12) as usize;
        // 中くらいの高さをよく聞く
        b.all[pc] += w * (-0.5 * ((near - 60.0) / 15.0).powi(2)).exp();
        if near < 53.0 {
            b.low[pc] += w * if near < 48.0 { 1.0 } else { 0.5 };
        }
        b.loud += a * a;
    }
    for x in [&mut b.all, &mut b.low] {
        let s: f64 = x.iter().sum();
        if s > 0.0 {
            x.iter_mut().for_each(|v| *v /= s);
        }
    }
    b
}

/// 長調の主音 `t` から見た、コードの役割の強さ（平行な短調も、同じ組として扱う）
fn role(c: Chord, t: u8) -> f64 {
    let id = c.info().id;
    let (minor, dim) = (matches!(id, "m" | "m7"), matches!(id, "dim" | "m7b5"));
    match ((c.root + 12 - t) % 12, minor, dim) {
        (0, false, false) => if id == "7" { 0.3 } else { 1.0 },
        (7, false, false) => 1.0,
        (5, false, false) | (9, true, _) => 0.9,
        (2, true, _) => 0.8,
        (4, true, _) => 0.6,
        (11, _, true) | (2, _, true) => 0.4,
        // 借りてくるコード・二次ドミナント
        (5, true, _) | (4, false, false) => 0.1,
        (2 | 9, false, false) => -0.2,
        (10, false, false) | (7, true, _) => -0.2,
        (3 | 8, false, false) => -0.4,
        _ => -1.0,
    }
}

/// 拍ごとのコードから、調の並びを決める（(拍の番号, 調)）。転調は、はっきり違うときだけ
fn keys(list: &[Option<Chord>]) -> Vec<(usize, Tonality)> {
    let own = |c: &Option<Chord>, t: usize| c.map_or(0.0, |c| role(c, t as u8));
    let mut score: Vec<f64> = (0..12).map(|t| own(&list[0], t)).collect();
    let mut back: Vec<[u8; 12]> = Vec::new();
    for c in &list[1..] {
        let (best, at) = score.iter().enumerate().fold((f64::MIN, 0), |m, (i, s)| if *s > m.0 { (*s, i) } else { m });
        let mut from = [0u8; 12];
        score = (0..12)
            .map(|t| {
                let go = best - 10.0;
                from[t] = if score[t] >= go { t } else { at } as u8;
                score[t].max(go) + own(c, t)
            })
            .collect();
        back.push(from);
    }
    let mut at = (0..12).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
    let mut path = vec![0; list.len()];
    for i in (0..list.len()).rev() {
        path[i] = at;
        if i > 0 {
            at = back[i - 1][at] as usize;
        }
    }
    let mut out = Vec::new();
    let mut from = 0;
    while from < path.len() {
        let to = (from..path.len()).find(|i| path[*i] != path[from]).unwrap_or(path.len());
        let t = path[from] as u8;
        // 短調: 主和音 (vi) と、その前のドミナント (III7) が目立つ
        let (mut major, mut minor) = (0.0, 0.0);
        for c in list[from..to].iter().flatten() {
            let small = c.info().notes.contains(&3);
            match ((c.root + 12 - t) % 12, small) {
                (0, false) => major += 1.0,
                (5 | 7, false) => major += 0.5,
                (9, true) => minor += 1.0,
                (4, false) => minor += 1.5,
                _ => {}
            }
        }
        // はじめと終わりのコードは、主和音のことが多い
        for c in [list[from..to].iter().flatten().next(), list[from..to].iter().rev().flatten().next()].into_iter().flatten() {
            let n = (to - from) as f64 * 0.06;
            match (c.root + 12 - t) % 12 {
                0 => major += n,
                9 => minor += n,
                _ => {}
            }
        }
        out.push((from, if minor > major * 1.15 { Tonality::new((t + 9) % 12, Scale::Minor) } else { Tonality::new(t, Scale::Major) }));
        from = to;
    }
    out
}

/// 聞き取ったもの
#[derive(Clone, Debug, PartialEq)]
pub struct Heard {
    pub keys: Vec<KeyAt>,
    pub chords: Vec<ChordAt>,
    /// 確かさ（0〜1）: 選んだコードの音が、鳴っている音に占める割合から
    pub sure: f64,
}

/// `x` のコードを聞き取る。`secs(t)` は、曲の時刻 `t`（tick）が `x` の何秒目か。`given` がなければ、調も聞き取る
pub fn chords<T: Float>(x: &[Vec<T>], rate: u32, map: &TimeMap, range: (Tick, Tick), secs: &(dyn Fn(Tick) -> f64 + Sync), given: Option<&[KeyAt]>, stop: &AtomicBool) -> Result<Option<Heard>> {
    // 拍に分ける（4 分音符より長い拍は、半分に）
    let mut cells: Vec<(Tick, Tick, u8)> = Vec::new();
    let mut bar = map.bar_beat(range.0.max(0)).0;
    while map.bar_start(bar) < range.1 {
        let (a, b) = (map.bar_start(bar), map.bar_start(bar + 1));
        let m = map.meter(a);
        let step = if m.den == 8 && m.num % 3 == 0 && m.num > 3 { TICKS * 3 / 2 } else { m.beat_len().max(TICKS / 2).min(TICKS) };
        let n = ((b - a) / step).max(1);
        for i in 0..n {
            let (p, q) = (a + i * step, if i + 1 == n { b } else { a + (i + 1) * step });
            if q > range.0 && p < range.1 {
                // 0 = 小節の頭、1 = 小節の真ん中、2 = ほかの拍
                cells.push((p.max(range.0), q.min(range.1), if i == 0 { 0 } else if n % 2 == 0 && i == n / 2 { 1 } else { 2 }));
            }
        }
        bar += 1;
    }
    let size = (rate as f64 * 0.7).log2().ceil().exp2() as usize;
    let fft = FftPlanner::<f64>::new().plan_fft_forward(size);
    let mut raw: Vec<Vec<Peak>> = cells
        .par_iter()
        .map(|(a, b, _)| {
            if stop.load(Ordering::Relaxed) {
                return vec![];
            }
            let (p, q) = (secs(*a), secs(*b));
            // 短い拍でも、低い音の高さが分かる長さで見る
            let more = ((0.34 - (q - p)) / 2.0).max(0.0);
            peaks(x, rate, p - more * 0.4, q + more * 1.6, &fft)
        })
        .collect();
    if stop.load(Ordering::Relaxed) {
        return Err(tr!("中止しました").into());
    }
    let tune = tuning(&raw);
    raw.iter_mut().for_each(|v| thin(v));
    let beats: Vec<Beat> = raw.iter().map(|v| beat(v, tune)).collect();
    let top = beats.iter().map(|b| b.loud).fold(0.0, f64::max);
    if top <= 0.0 {
        return Ok(None);
    }
    // それぞれのコードで、鳴るはずの音の割合
    let list: Vec<(Chord, [f64; 12], [f64; 12], f64)> = (0..12u8)
        .flat_map(|root| LIST.iter().map(move |id| (root, KINDS.iter().position(|k| k.id == *id).unwrap())))
        .map(|(root, kind)| {
            let c = Chord { root, kind: kind as u8, bass: None };
            let pcs = c.pcs();
            let (mut all, mut low) = ([0.022f64; 12], [0.03f64; 12]);
            for (i, p) in pcs.iter().enumerate() {
                all[*p as usize] = [0.31, 0.29, 0.25, 0.15][i.min(3)];
                low[*p as usize] = [0.62, 0.13, 0.17, 0.1][i.min(3)];
            }
            let norm = |v: &mut [f64; 12]| { let s: f64 = v.iter().sum(); v.iter_mut().for_each(|x| *x = (*x / s).ln()) };
            norm(&mut all);
            norm(&mut low);
            // めずらしい種類は、選びにくく
            let rare = match LIST.iter().position(|id| *id == KINDS[kind].id) { Some(0 | 1) => 0.0, Some(2..=4) => 0.12, Some(5) => 0.3, _ => 0.45 };
            (c, all, low, rare)
        })
        .collect();
    let n = list.len();
    let quiet = |i: usize| beats[i].loud < top * 1e-7;
    // `keys` の調のコードになりやすいとして、いちばん自然な並び
    let best = |keys: Option<&[KeyAt]>| -> Vec<usize> {
        let key_at = |t: Tick| keys.and_then(|v| v.iter().rev().find(|k| k.at <= t).or(v.first())).map(|k| k.key);
        let own = |i: usize| -> Vec<f64> {
            if quiet(i) {
                return vec![0.0; n];
            }
            let (b, key) = (&beats[i], key_at(cells[i].0));
            let f = |x: &[f64; 12], t: &[f64; 12]| (0..12).map(|i| x[i] * t[i]).sum::<f64>();
            // 調にない音の数だけ、選びにくく
            list.iter().map(|(c, all, low, cost)| f(&b.all, all) * 3.4 + f(&b.low, low) * 1.1 - cost - key.map_or(0.0, |k| c.pcs().iter().filter(|p| !k.has(60 + **p)).count() as f64 * 0.42)).collect()
        };
        let mut score = own(0);
        let mut back: Vec<Vec<u8>> = Vec::with_capacity(beats.len());
        for (i, cell) in cells.iter().enumerate().skip(1) {
            let change = [0.55, 0.95, 1.9][cell.2 as usize];
            let (best, at) = score.iter().enumerate().fold((f64::MIN, 0), |m, (i, s)| if *s > m.0 { (*s, i) } else { m });
            let own = own(i);
            let mut from = vec![0u8; n];
            score = (0..n)
                .map(|k| {
                    let (stay, go) = (score[k], best - change);
                    from[k] = if stay >= go { k } else { at } as u8;
                    stay.max(go) + own[k]
                })
                .collect();
            back.push(from);
        }
        let mut at = (0..n).max_by(|a, b| score[*a].total_cmp(&score[*b])).unwrap_or(0);
        let mut path = vec![0; beats.len()];
        for i in (0..beats.len()).rev() {
            path[i] = at;
            if i > 0 {
                at = back[i - 1][at] as usize;
            }
        }
        path
    };
    let (keys, path) = match given.filter(|k| !k.is_empty()) {
        Some(k) => (k.to_vec(), best(Some(k))),
        None => {
            // 調を決めずに聞く → コードの役割から調を決める → その調で聞き直す（2 回で落ち着く）
            let mut path = best(None);
            let mut now: Vec<KeyAt> = Vec::new();
            for _ in 0..2 {
                let named: Vec<Option<Chord>> = path.iter().enumerate().map(|(i, k)| (!quiet(i)).then_some(list[*k].0)).collect();
                now = keys(&named)
                    .into_iter()
                    .map(|(i, key)| {
                        // 転調は、近い小節の頭に
                        let (a, b) = map.bar_of(cells[i].0);
                        KeyAt { at: if i == 0 { 0 } else if cells[i].0 - a > b - cells[i].0 { b } else { a }, key }
                    })
                    .collect();
                path = best(Some(&now));
            }
            (now, path)
        }
    };
    // 音のない所は空けて、同じコードはつなぐ
    let mut out: Vec<ChordAt> = Vec::new();
    let (mut hit, mut all) = (0.0, 0.0);
    for ((b, cell), k) in beats.iter().zip(&cells).zip(path) {
        if b.loud < top * 1e-7 {
            continue;
        }
        let chord = list[k].0;
        hit += chord.pcs().iter().map(|p| b.all[*p as usize]).sum::<f64>();
        all += 1.0;
        match out.last_mut() {
            Some(l) if l.chord == chord && l.at + l.len == cell.0 => l.len += cell.1 - cell.0,
            _ => out.push(ChordAt { at: cell.0, len: cell.1 - cell.0, chord }),
        }
    }
    // 音の数が 3〜4 の 12 なら、でたらめでも 0.3 くらいは当たる
    let sure = if all > 0.0 { ((hit / all - 0.35) / 0.35).clamp(0.0, 1.0) } else { 0.0 };
    Ok((!out.is_empty()).then_some(Heard { keys, chords: out, sure }))
}

/// 時刻ごとに鳴っている、12 の音の強さ（ハモリの音を選ぶときに使う）
pub struct Tones {
    /// はじめの時刻（曲の秒）
    from: f64,
    rows: Vec<Beat>,
    top: f64,
}

/// 調べる間隔と、1 回に見る長さ（秒）
const HOP: f64 = 0.1;
const LOOK: f64 = 0.3;

impl Tones {
    /// `x` の中の、曲の `from`〜`to` 秒を調べる。`secs(t)` は、曲の `t` 秒が `x` の何秒目か
    pub fn of<T: Float>(x: &[Vec<T>], rate: u32, (from, to): (f64, f64), secs: &(dyn Fn(f64) -> f64 + Sync), stop: &AtomicBool) -> Result<Tones> {
        let size = (rate as f64 * LOOK * 1.5).log2().ceil().exp2() as usize;
        let fft = FftPlanner::<f64>::new().plan_fft_forward(size);
        let n = ((to - from) / HOP).ceil().max(1.0) as usize;
        let mut raw: Vec<Vec<Peak>> = (0..n)
            .into_par_iter()
            .map(|i| {
                if stop.load(Ordering::Relaxed) {
                    return vec![];
                }
                let t = secs(from + (i as f64 + 0.5) * HOP);
                peaks(x, rate, t - LOOK / 2.0, t + LOOK / 2.0, &fft)
            })
            .collect();
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        let tune = tuning(&raw);
        raw.iter_mut().for_each(|v| thin(v));
        let rows: Vec<Beat> = raw.iter().map(|v| beat(v, tune)).collect();
        let top = rows.iter().map(|b| b.loud).fold(0.0, f64::max);
        Ok(Tones { from, rows, top })
    }

    /// 曲の `a`〜`b` 秒の、12 の音の強さ（合計 1）。音がなければ None
    pub fn at(&self, a: f64, b: f64) -> Option<[f64; 12]> {
        let (p, q) = (((a - self.from) / HOP).floor().max(0.0) as usize, ((b - self.from) / HOP).ceil().max(0.0) as usize);
        let mut sum = [0.0; 12];
        for r in self.rows.get(p..q.min(self.rows.len()))?.iter().filter(|r| r.loud > self.top * 1e-7) {
            sum.iter_mut().zip(r.all).for_each(|(s, v)| *s += v);
        }
        let all: f64 = sum.iter().sum();
        (all > 0.0).then(|| sum.map(|v| v / all))
    }
}

/// 歌のほかに鳴っている音（伴奏）を、曲の `a`〜`b` で調べる。鳴るものがなければ None
pub fn backing(song: &std::sync::Arc<Song>, bank: &Bank, (a, b): (Tick, Tick), stop: &AtomicBool) -> Result<Option<Tones>> {
    let Some(x) = others(song, bank, (a, b), None, false, stop)? else { return Ok(None) };
    let map = song.map();
    let (from, to) = (map.secs(a as f64), map.secs(b as f64));
    Tones::of(&x, bank.rate(), (from, to), &|t| t - from, stop).map(Some)
}

/// 歌のほかに鳴っている音を、曲の `a`〜`b` で作る（ステレオ）。鳴るものがなければ None。
/// 1 音ずつに分けた音声・`skip` のクリップのトラック・自分だけに流すものと、`drums` が偽ならドラムも除いて、
/// エフェクトを通さずに鳴らす（残響で、前の音が混ざらないように）
pub fn others(song: &std::sync::Arc<Song>, bank: &Bank, (a, b): (Tick, Tick), skip: Option<&str>, drums: bool, stop: &AtomicBool) -> Result<Option<[Vec<f64>; 2]>> {
    let map = song.map();
    let mut s = song.as_ref().clone();
    let mut any = false;
    for t in &mut s.tracks {
        let voice = t.clips.iter().any(|c| skip == Some(c.id.as_str()) || c.as_audio().is_some_and(|a| a.voice.is_some()));
        let off = t.channel.mute || t.channel.cue || voice || (t.is_drums() && !drums) || t.kind == TrackKind::Bus || !t.clips.iter().any(|c| c.at < b && c.end(&map) > a);
        any |= !off;
        let c = &mut std::sync::Arc::make_mut(t).channel;
        (c.mute, c.solo, c.output) = (off, false, None);
        c.inserts.clear();
        c.sends.clear();
    }
    if !any {
        return Ok(None);
    }
    s.master = Default::default();
    let s = std::sync::Arc::new(s);
    collect(&s, bank, Span::of(&s, Some((a, b))), &[Target::Master], stop).map(|mut v| Some(v.remove(0)))
}

/// 曲の中の音声からコードを聞き取って、調とコードの行を作るコマンドにする。`clip` がなければ、曲全体を鳴らして聞く。
/// 曲の調を決めてあれば、それに従う（はじめの設定のままなら、調も聞き取る）
pub fn ops(song: &std::sync::Arc<Song>, bank: &Bank, clip: Option<&Clip>, stop: &AtomicBool) -> Result<Option<(Vec<Op>, Heard)>> {
    let map = song.map();
    let given = (song.keys.len() > 1 || song.keys.first().is_some_and(|k| *k != KeyAt::default())).then_some(song.keys.as_slice());
    let rate = bank.rate();
    let (heard, from, to) = match clip {
        Some(c) => {
            let a = c.as_audio().ok_or_else(|| tr!("音声のクリップを選んでください").to_string())?;
            let m = song.media(&a.media).ok_or_else(|| tr!("素材がありません").to_string())?;
            let pcm = crate::pcm::Pcm::load::<f32>(std::path::Path::new(&m.path), a.stream.map(|s| s as usize), 1, rate, stop, &mut |_| {})?;
            let mut x = vec![0f32; pcm.len().max(0) as usize];
            pcm.read(0, 0, &mut x);
            let (from, to) = (c.at, c.end(&map));
            // 素材から変わった高さ（テープのように伸縮するものは、速さの分）
            let up = if a.stretch == Stretch::Tape {
                let secs = map.secs(c.end(&map) as f64) - map.secs(c.at as f64);
                (12.0 * (a.secs / secs.max(1e-6)).log2()).round() as i32
            } else {
                a.pitch.round() as i32
            };
            // 素材の高さで聞いてから、クリップの高さの変更を足す
            let back: Option<Vec<KeyAt>> = given.map(|k| k.iter().map(|k| KeyAt { at: k.at, key: Tonality::new((k.key.tonic as i32 - up).rem_euclid(12) as u8, k.key.scale) }).collect());
            let mut h = chords(&[x], rate, &map, (from, to), &|t| a.secs_of(c.at, &map, t as f64), back.as_deref(), stop)?;
            if let Some(h) = &mut h {
                h.keys.iter_mut().for_each(|k| k.key.tonic = (k.key.tonic as i32 + up).rem_euclid(12) as u8);
                h.chords.iter_mut().for_each(|c| c.chord = c.chord.transpose(up));
            }
            (h, from, to)
        }
        None => {
            let to = song.end(&map);
            let x = collect(song, bank, Span::of(song, None), &[Target::Master], stop)?.remove(0);
            (chords(&x, rate, &map, (0, to), &|t| map.secs(t as f64), given, stop)?, 0, to)
        }
    };
    let Some(h) = heard else { return Ok(None) };
    let mut ops = Vec::new();
    if given.is_none() {
        ops.push(Op::SetKeys { keys: h.keys.clone() });
    }
    ops.push(Op::SetChords { chords: h.chords.clone(), from: Some(from), to: Some(to) });
    Ok(Some((ops, h)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::model::{Processing, Source};
    use lemonteavideo_song::{Editor, Tempo, backing};
    use std::sync::Arc;

    const GO: AtomicBool = AtomicBool::new(false);

    /// 内蔵の音源で伴奏を作って鳴らし、聞き取った結果と比べる: (根の音と長短が合った割合, 種類まで合った割合, 調, 確かさ)
    fn check(style: &str, bpm: f64, chords: &str, up: i32, seed: u64) -> (f64, f64, Tonality, f64) {
        let mut e = Editor::new(Song::default());
        e.apply(Op::SetTempo { tempo: vec![Tempo { at: 0, bpm, ramp: false }] }).unwrap();
        let list: Vec<(Chord, f64)> = backing::parse_chords(chords).unwrap().into_iter().map(|(c, l)| (c.transpose(up), l)).collect();
        let end = TICKS * 4 * 16;
        let s = e.song().clone();
        e.apply(Op::SetChords { chords: backing::lay_chords(&s, &list, 0, end), from: None, to: None }).unwrap();
        let s = e.song().clone();
        e.apply_all(backing::ops(&s, backing::style(style).unwrap(), &backing::Role::ALL, 0, end, seed)).unwrap();
        for t in e.song().clone().tracks.iter() {
            let p = if t.is_drums() { "drums" } else if t.name.contains("ベース") { "wide_bass" } else { "e_piano" };
            e.apply(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(Source::Synth { preset: p.into(), values: Default::default() }), fixed: None, index: None }).unwrap();
        }
        let b = Bank::new(48000, Processing::Float32, None);
        let s: Arc<Song> = e.song().clone();
        let v = collect(&s, &b, Span::of(&s, None), &[Target::Master], &GO).unwrap().remove(0);
        let map = s.map();
        let h = super::chords(&v, 48000, &map, (0, end), &|t| map.secs(t as f64), None, &GO).unwrap().unwrap();
        let (mut root, mut same, mut n) = (0.0, 0.0, 0.0);
        for t in (0..end).step_by(TICKS as usize / 2) {
            let t = t + 100;
            let want = s.chord_at(t).unwrap();
            let got = h.chords.iter().find(|c| c.at <= t && t < c.at + c.len).map(|c| c.chord);
            let third = |c: Chord| c.info().notes.contains(&3);
            n += 1.0;
            root += got.is_some_and(|g| g.root == want.root && third(g) == third(want)) as i32 as f64;
            same += got.is_some_and(|g| g.root == want.root && g.kind == want.kind) as i32 as f64;
        }
        assert_eq!(h.keys.len(), 1, "{style}: {:?}", h.keys);
        (root / n, same / n, h.keys[0].key, h.sure)
    }

    #[test]
    fn chords_are_heard_from_a_band() {
        for (style, bpm, c, up, key) in [
            ("pop", 128.0, "F G Em Am", 0, Tonality::new(0, Scale::Major)),
            ("ballad", 72.0, "C G/B Am Em F C Dm G", 3, Tonality::new(3, Scale::Major)),
            ("rock", 160.0, "Am F C G", 2, Tonality::new(2, Scale::Major)),
            ("city", 100.0, "FM7 G7 Em7 Am7", 10, Tonality::new(10, Scale::Major)),
            ("dance", 140.0, "Am Dm E7 Am", 0, Tonality::new(9, Scale::Minor)),
        ] {
            let (root, same, k, sure) = check(style, bpm, c, up, 1);
            println!("聞き取り {style} {bpm} {c} (+{up}): 根と長短 {root:.2} / 種類も {same:.2} / 調 {} / 確かさ {sure:.2}", k.label());
            assert!(root > 0.85, "{style}: {root}");
            // 平行な長調・短調は、同じ音なので、どちらでもよい
            let major = |t: Tonality| if t.scale.is_minor() { (t.tonic + 3) % 12 } else { t.tonic };
            assert_eq!(major(k), major(key), "{style}: {}", k.label());
        }
    }

    #[test]
    fn a_key_change_is_found() {
        // ハ長調の、よくある進行を 8 小節、そのあと半音上で。途中に、借りてきたコードも
        let of = |list: &str, up: i32| -> Vec<Option<Chord>> { list.split(' ').flat_map(|c| [Some(Chord::parse(c).unwrap().transpose(up)); 2]).collect() };
        let a = "FM7 G Em7 Am7 Dm7 G C C7 F G Em Am Fm Bb C G";
        let v: Vec<Option<Chord>> = of(a, 0).into_iter().chain(of(a, 1)).collect();
        assert_eq!(keys(&v), [(0, Tonality::new(0, Scale::Major)), (32, Tonality::new(1, Scale::Major))]);
        assert_eq!(keys(&of("Am Dm E7 Am F Dm E7 Am", 0)), [(0, Tonality::new(9, Scale::Minor))]);
    }

    #[test]
    fn silence_has_no_chords() {
        let map = TimeMap::new(&[], &[]);
        assert_eq!(super::chords(&[vec![0f32; 48000]], 48000, &map, (0, TICKS * 2), &|t| map.secs(t as f64), None, &GO).unwrap(), None);
    }
}

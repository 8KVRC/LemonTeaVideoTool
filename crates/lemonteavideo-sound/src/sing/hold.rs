//! 歌の 1 音を、好きな高さで鳴らし続ける（音単位の編集で、つかんでいる間に、動かす先の高さを確かめるため）。
//!
//! 音の中の、息や子音の混じらない所（`calm`）の、1 周期ごとの短い波を、行ったり来たりしながら、鳴らしたい高さの間隔で並べる（`make` と同じやり方）。
//! 波ごとの大きさはそろえる。歌っている声のまま、伸ばし続けて聞こえる。計算は 64-bit float。

use super::make::Study;
use super::pitch::note_to_hz;
use crate::Float;
use crate::sampler::tables::{pick, read};
use lemonteavideo_song::model::VoiceNote;
use std::sync::Arc;

/// 聞こえる大きさ（実効値）。素材が小さくても、確かめられるように
const LOUD: f64 = 0.11;
/// 鳴り始めと、離したあとに消えるまで（秒）
const RISE: f64 = 0.008;
const FALL: f64 = 0.07;

/// 調べる周期の数（長い音では、真ん中の分だけ）と、使う所の、少なくとも要る数・長さ（秒）
const MOST: usize = 1200;
const LEAST: usize = 8;
const SPAN: f64 = 0.08;

/// 鳴らし続けるための、1 音の素
pub struct Hold {
    rate: f64,
    /// 素材の一部（左右を混ぜたもの）と、その中の周期の目印（サンプル）
    x: Vec<f64>,
    marks: Vec<f64>,
    /// 目印ごとの倍率（端の 2 つのほか）
    gains: Vec<f64>,
    /// 波を読む速さ（声の太さ）
    speed: f64,
    /// 波の前半の、いちばん長いもの（鳴らすサンプル）
    reach: f64,
}

impl Hold {
    /// `x` は素材の音。声の続く所がなければ None
    pub fn new<T: Float>(study: &Study, x: &[Vec<T>], n: &VoiceNote) -> Option<Hold> {
        let r = study.rate as f64;
        let mut m = study.marks_in(n.from * r, n.to * r)?;
        if m.len() > MOST {
            m = m[(m.len() - MOST) / 2..][..MOST].to_vec();
        }
        let longest = m.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
        let from = (m[0] - longest * 2.0 - 40.0).floor();
        let to = (m[m.len() - 1] + longest * 2.0 + 40.0).ceil();
        let at = |i: i64| if i >= 0 { x.iter().map(|c| c.get(i as usize).map_or(0.0, |v| v.to_f64())).sum::<f64>() / x.len().max(1) as f64 } else { 0.0 };
        let v: Vec<f64> = (from as i64..to as i64).map(at).collect();
        m.iter_mut().for_each(|m| *m -= from);
        let (a, sizes) = calm(&v, &m, r)?;
        let speed = (n.formant / 12.0).exp2();
        let marks = m[a..a + sizes.len() + 2].to_vec();
        let reach = marks.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max) / speed + 1.0;
        Some(Hold { rate: r, x: v, marks, gains: sizes.iter().map(|s| (LOUD / s).min(60.0)).collect(), speed, reach })
    }
}

/// 息や子音が混じらず、大きさの落ちていない所の、いちばん長い続き。両どなりの目印も入れた頭の番号と、間の目印ごとの波の大きさ（実効値）。
/// 声が小さすぎれば None
fn calm(x: &[f64], m: &[f64], rate: f64) -> Option<(usize, Vec<f64>)> {
    let table = pick(1.0);
    let waves: Vec<Vec<f64>> = m
        .windows(3)
        .map(|w| {
            let half = ((w[2] - w[0]) / 4.0) as i64;
            (-half..=half).map(|d| read(x, w[1] + d as f64, table)).collect()
        })
        .collect();
    let size: Vec<f64> = waves.iter().map(|w| (w.iter().map(|v| v * v).sum::<f64>() / w.len() as f64).sqrt()).collect();
    // 次の周期との似かた（1 = 同じ波）
    let like: Vec<f64> = (0..waves.len())
        .map(|i| {
            let (a, b) = (&waves[i], &waves[if i + 1 < waves.len() { i + 1 } else { i - 1 }]);
            let n = a.len().min(b.len());
            let (a, b) = (&a[(a.len() - n) / 2..][..n], &b[(b.len() - n) / 2..][..n]);
            let (s, p, q) = a.iter().zip(b).fold((0.0, 1e-18, 1e-18), |(s, p, q), (a, b)| (s + a * b, p + a * a, q + b * b));
            s / f64::sqrt(p * q)
        })
        .collect();
    let mut order = size.clone();
    order.sort_by(f64::total_cmp);
    let loud = order[(order.len() - 1) * 3 / 4];
    if loud < 1e-6 {
        return None;
    }
    // きびしい順に試す。どれも短ければ、いちばんよく似ている続き
    let longest = |need: f64| {
        let (mut best, mut a) = (0..0, 0);
        for i in 0..=size.len() {
            if i == size.len() || size[i] < loud * 0.5 || like[i] < need {
                if i - a > best.len() {
                    best = a..i;
                }
                a = i + 1;
            }
        }
        (best.len() >= LEAST && m[best.end] - m[best.start] > SPAN * rate).then_some(best)
    };
    let part = [0.95, 0.9, 0.8].into_iter().find_map(longest).unwrap_or_else(|| {
        let n = size.len().min(LEAST);
        let score = |a: usize| (a..a + n).map(|i| like[i] + (size[i] / loud).min(1.0)).sum::<f64>();
        let a = (0..=size.len() - n).max_by(|a, b| score(*a).total_cmp(&score(*b))).unwrap_or(0);
        a..a + n
    });
    // 小さすぎる波は、大きくしすぎない
    Some((part.start, size[part].iter().map(|s| s.max(loud * 0.4)).collect()))
}

/// 鳴らしている途中
pub struct Holding {
    hold: Arc<Hold>,
    key: f64,
    to: f64,
    /// 次の波を置く所（これから作るサンプルの頭から）
    next: f64,
    /// 今の波の番号（小数）と、進む向き
    pos: f64,
    dir: f64,
    on: bool,
    level: f64,
    /// もう置いた波の、これから鳴る分
    ahead: Vec<f64>,
}

impl Holding {
    /// `key` は MIDI の番号（小数も）
    pub fn new(hold: Arc<Hold>, key: f64) -> Holding {
        Holding { pos: hold.marks.len() as f64 / 2.0, next: hold.reach, hold, key, to: key, dir: 1.0, on: true, level: 0.0, ahead: Vec::new() }
    }

    pub fn same(&self, h: &Arc<Hold>) -> bool {
        Arc::ptr_eq(&self.hold, h)
    }

    /// 高さを変える
    pub fn set(&mut self, key: f64) {
        (self.to, self.on) = (key, true);
    }

    /// 離す
    pub fn stop(&mut self) {
        self.on = false;
    }

    /// `out` に足す。鳴り終わったら false
    pub fn add(&mut self, out: &mut [f64]) -> bool {
        let h = self.hold.clone();
        let m = &h.marks;
        let table = pick(h.speed);
        // 波の前半は、置く所より前にかかる。区切りをまたぐ波の前半が切れないように、その分だけ先まで置いておく
        while self.next - h.reach < out.len() as f64 {
            // 端の波は、前後の間隔が分からないので使わない
            let i = (self.pos.round() as usize).clamp(1, m.len() - 2);
            let (c, l, r) = (m[i], m[i] - m[i - 1], m[i + 1] - m[i]);
            self.key += (self.to - self.key) * 0.6;
            let period = h.rate / note_to_hz(self.key);
            let gain = h.gains[i - 1] * (h.speed * period / ((l + r) / 2.0)).sqrt();
            let (a, b) = ((self.next - l / h.speed).ceil().max(0.0) as usize, (self.next + r / h.speed).floor().max(0.0) as usize);
            if self.ahead.len() <= b {
                self.ahead.resize(b + 1, 0.0);
            }
            for (k, o) in self.ahead.iter_mut().enumerate().take(b + 1).skip(a) {
                let d = (k as f64 - self.next) * h.speed;
                let u = if d < 0.0 { -d / l } else { d / r };
                *o += (0.5 + 0.5 * (std::f64::consts::PI * u.min(1.0)).cos()) * gain * read(&h.x, c + d, table);
            }
            self.next += period;
            // 歌と同じ速さで進んで、端まで来たら戻る
            self.pos += self.dir * period * 2.0 / (l + r);
            let end = (m.len() - 2) as f64;
            if self.pos >= end {
                (self.pos, self.dir) = (end, -1.0);
            } else if self.pos <= 1.0 {
                (self.pos, self.dir) = (1.0, 1.0);
            }
        }
        let step = if self.on { 1.0 / (RISE * h.rate) } else { -1.0 / (FALL * h.rate) };
        for (i, o) in out.iter_mut().enumerate() {
            self.level = (self.level + step).clamp(0.0, 1.0);
            // 角のない立ち上がり
            let w = self.level * self.level * (3.0 - 2.0 * self.level);
            *o += self.ahead.get(i).copied().unwrap_or(0.0) * w;
        }
        self.ahead.drain(..out.len().min(self.ahead.len()));
        self.next -= out.len() as f64;
        self.on || self.level > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sing::pitch::tests::{GO, sing};
    use crate::sing::pitch::track;

    #[test]
    fn a_note_keeps_sounding_at_the_wanted_pitch() {
        let x = sing(48000, 1.0, |t| (0.1..0.7).contains(&t).then_some(60.0), |t| if (0.1..0.7).contains(&t) { 0.02 } else { 0.0 });
        let s = Study::new(&x, 48000, &GO).unwrap();
        let n = s.split().remove(0);
        let h = Arc::new(Hold::new(&s, &[x], &n).unwrap());
        let mut p = Holding::new(h.clone(), 60.0);
        assert!(p.same(&h));
        let mut out = Vec::new();
        for i in 0..400 {
            // 元の音より長く鳴らして、途中で 5 度上へ。最後に離す
            match i {
                180 => p.set(67.0),
                360 => p.stop(),
                _ => {}
            }
            let mut b = [0f64; 256];
            let alive = p.add(&mut b);
            out.extend(b.iter().map(|v| *v as f32));
            assert_eq!(alive, i < 360 + (FALL * 48000.0 / 256.0).ceil() as usize - 1 || i < 360, "{i}");
        }
        let c = track(&out, 48000, &GO).unwrap();
        for (at, want) in [(0.3, 60.0), (0.8, 60.0), (1.1, 67.0), (1.8, 67.0)] {
            assert!((c.at(at).unwrap() - want).abs() < 0.06, "{at} 秒: {:?}", c.at(at));
        }
        // 小さい素材でも、聞こえる大きさ。急に変わる所（プチッという音）がない
        let rms = |a: usize, b: usize| (out[a..b].iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / (b - a) as f64).sqrt();
        assert!((0.05..0.25).contains(&rms(20000, 40000)) && (rms(20000, 40000) / rms(60000, 80000)).ln().abs() < 0.4, "{} {}", rms(20000, 40000), rms(60000, 80000));
        assert!(out[..8].iter().all(|v| v.abs() < 1e-3) && out[out.len() - 300..].iter().all(|v| *v == 0.0));
    }

    /// 鳴らした `secs` 秒ぶん。`block` は、1 回に作るサンプルの数
    fn held(h: &Arc<Hold>, key: f64, secs: f64, block: usize) -> Vec<f64> {
        let (mut p, mut out) = (Holding::new(h.clone(), key), Vec::new());
        while (out.len() as f64) < secs * h.rate {
            let mut b = vec![0f64; block];
            p.add(&mut b);
            out.extend(b);
        }
        out.truncate((secs * h.rate) as usize);
        out
    }

    /// 1 周期ずらした自分と違う分（全体の大きさとの比。dB）
    fn noise(x: &[f64], period: f64) -> f64 {
        let table = pick(1.0);
        let (a, b) = (4800, x.len() - period as usize - 60);
        let (d, s) = (a..b).fold((0.0, 0.0), |(d, s), i| (d + (x[i] - read(x, i as f64 + period, table)).powi(2), s + x[i] * x[i]));
        10.0 * (d / s / 2.0).log10()
    }

    /// 1 回に作る長さで、音が変わらない（区切りをまたぐ波が切れると、区切りごとにノイズが乗る）
    #[test]
    fn blocks_leave_no_seams() {
        let x = sing(48000, 1.0, |t| (0.1..0.9).contains(&t).then_some(57.3), |t| if (0.1..0.9).contains(&t) { 0.2 } else { 0.0 });
        let s = Study::new(&x, 48000, &GO).unwrap();
        let h = Arc::new(Hold::new(&s, &[x], &s.split()[0]).unwrap());
        let whole = held(&h, 60.0, 1.0, 48000);
        for block in [64, 256, 1000] {
            let v = held(&h, 60.0, 1.0, block);
            assert!(v.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-6), "{block}");
        }
        let n = noise(&whole, 48000.0 / note_to_hz(60.0));
        assert!(n < -25.0, "{n}");
    }

    /// 息の混じった所と小さくなる所を避けて、同じ大きさで鳴らす
    #[test]
    fn the_calm_part_is_used() {
        let level = |t: f64| if (0.1..1.1).contains(&t) { if t < 0.4 { 0.05 } else { 0.2 } } else { 0.0 };
        let mut x = sing(48000, 1.2, |t| (0.1..1.1).contains(&t).then_some(60.0), level);
        let mut seed = 1u32;
        for v in &mut x[26400..33600] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *v += (seed >> 8) as f32 / (1 << 24) as f32 * 0.16 - 0.08;
        }
        let s = Study::new(&x, 48000, &GO).unwrap();
        let n = VoiceNote { id: 1, from: 0.1, to: 1.1, found: 60.0, pitch: 60.0, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false };
        let h = Arc::new(Hold::new(&s, &[x], &n).unwrap());
        let v = held(&h, 60.0, 1.5, 256);
        let n = noise(&v, 48000.0 / note_to_hz(60.0));
        assert!(n < -25.0, "{n}");
        let size: Vec<f64> = v[4800..].chunks_exact(960).map(|c| (c.iter().map(|v| v * v).sum::<f64>() / 960.0).sqrt()).collect();
        let (lo, hi) = size.iter().fold((f64::MAX, 0.0f64), |(l, h), v| (l.min(*v), h.max(*v)));
        assert!(hi / lo < 1.2, "{lo} {hi}");
    }

    #[test]
    fn breath_has_nothing_to_hold() {
        let x = vec![0f32; 48000];
        let s = Study::new(&x, 48000, &GO).unwrap();
        let n = VoiceNote { id: 1, from: 0.1, to: 0.5, found: 60.0, pitch: 60.0, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false };
        assert!(Hold::new(&s, &[x], &n).is_none());
    }
}

//! 歌の 1 音を、好きな高さで鳴らし続ける（音単位の編集で、つかんでいる間に、動かす先の高さを確かめるため）。
//!
//! 音の真ん中あたりの、1 周期ごとの短い波を、行ったり来たりしながら、鳴らしたい高さの間隔で並べる（`make` と同じやり方）。
//! 歌っている声のまま、伸ばし続けて聞こえる。計算は 64-bit float。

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

/// 鳴らし続けるための、1 音の素
pub struct Hold {
    rate: f64,
    /// 素材の一部（左右を混ぜたもの）と、その中の周期の目印（サンプル）
    x: Vec<f64>,
    marks: Vec<f64>,
    /// 波を読む速さ（声の太さ）
    speed: f64,
    gain: f64,
}

impl Hold {
    /// `x` は素材の音。声の続く所がなければ None
    pub fn new<T: Float>(study: &Study, x: &[Vec<T>], n: &VoiceNote) -> Option<Hold> {
        let r = study.rate as f64;
        let all = study.marks_in(n.from * r, n.to * r)?;
        // 出だしのすべり上がりと、終わりの弱い所を除く
        let cut = if all.len() >= 12 { all.len() / 4 } else { 0 };
        let m = &all[cut..all.len() - cut];
        if m.len() < 4 {
            return None;
        }
        let longest = m.windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
        let from = (m[0] - longest * 2.0 - 40.0).floor();
        let to = (m[m.len() - 1] + longest * 2.0 + 40.0).ceil();
        let at = |i: i64| if i >= 0 { x.iter().map(|c| c.get(i as usize).map_or(0.0, |v| v.to_f64())).sum::<f64>() / x.len().max(1) as f64 } else { 0.0 };
        let v: Vec<f64> = (from as i64..to as i64).map(at).collect();
        let loud = (v.iter().map(|v| v * v).sum::<f64>() / v.len().max(1) as f64).sqrt();
        if loud < 1e-6 {
            return None;
        }
        Some(Hold { rate: r, x: v, marks: m.iter().map(|m| m - from).collect(), speed: (n.formant / 12.0).exp2(), gain: (LOUD / loud).min(60.0) })
    }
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
        Holding { pos: hold.marks.len() as f64 / 2.0, hold, key, to: key, next: 0.0, dir: 1.0, on: true, level: 0.0, ahead: Vec::new() }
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
        while self.next < out.len() as f64 {
            // 端の波は、前後の間隔が分からないので使わない
            let i = (self.pos.round() as usize).clamp(1, m.len() - 2);
            let (c, l, r) = (m[i], m[i] - m[i - 1], m[i + 1] - m[i]);
            self.key += (self.to - self.key) * 0.6;
            let period = h.rate / note_to_hz(self.key);
            let gain = h.gain * (h.speed * period / ((l + r) / 2.0)).sqrt();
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

    #[test]
    fn breath_has_nothing_to_hold() {
        let x = vec![0f32; 48000];
        let s = Study::new(&x, 48000, &GO).unwrap();
        let n = VoiceNote { id: 1, from: 0.1, to: 0.5, found: 60.0, pitch: 60.0, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false };
        assert!(Hold::new(&s, &[x], &n).is_none());
    }
}

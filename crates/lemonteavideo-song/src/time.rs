//! 拍と秒の行き来。拍は、4 分音符を `TICKS` に分けた整数（`Tick`）で数える。

use serde::{Deserialize, Serialize};

/// 4 分音符の長さ。64 分音符の 3 連符も割り切れる
pub const TICKS: i64 = 3840;

/// 拍の時刻・長さ
pub type Tick = i64;

/// 拍の数（4 分音符 = 1）から
pub fn beats(v: f64) -> Tick {
    (v * TICKS as f64).round() as Tick
}

/// 拍の数（4 分音符 = 1）に
pub fn to_beats(t: Tick) -> f64 {
    t as f64 / TICKS as f64
}

/// テンポ。`ramp` なら、次のテンポまで少しずつ変わる
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Tempo {
    pub at: Tick,
    pub bpm: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ramp: bool,
}

/// 拍子。小節の番号（0 から）で置く
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meter {
    pub bar: u32,
    pub num: u8,
    pub den: u8,
}

impl Default for Meter {
    fn default() -> Self {
        Meter { bar: 0, num: 4, den: 4 }
    }
}

impl Meter {
    /// 1 小節の長さ
    pub fn bar_len(self) -> Tick {
        self.num.max(1) as Tick * self.beat_len()
    }

    /// 1 拍（分母の音符）の長さ
    pub fn beat_len(self) -> Tick {
        (4 * TICKS / self.den.max(1) as Tick).max(1)
    }
}

pub const MIN_BPM: f64 = 10.0;
pub const MAX_BPM: f64 = 999.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Seg {
    at: Tick,
    /// `at` の秒
    sec: f64,
    bpm: f64,
    /// 1 tick ごとの bpm の増え方（ramp でなければ 0）
    slope: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bars {
    meter: Meter,
    at: Tick,
}

/// テンポと拍子から作る、拍・小節・秒の対応
#[derive(Clone, Debug, PartialEq)]
pub struct TimeMap {
    segs: Vec<Seg>,
    bars: Vec<Bars>,
}

impl Default for TimeMap {
    fn default() -> Self {
        TimeMap::new(&[], &[])
    }
}

impl TimeMap {
    pub fn new(tempo: &[Tempo], meter: &[Meter]) -> TimeMap {
        let mut t: Vec<Tempo> = tempo.iter().map(|x| Tempo { at: x.at.max(0), bpm: x.bpm.clamp(MIN_BPM, MAX_BPM), ..*x }).collect();
        t.sort_by_key(|x| x.at);
        t.dedup_by(|b, a| if a.at == b.at { *a = *b; true } else { false });
        if t.first().is_none_or(|x| x.at > 0) {
            t.insert(0, Tempo { at: 0, bpm: t.first().map_or(120.0, |x| x.bpm), ramp: false });
        }
        let mut segs: Vec<Seg> = Vec::with_capacity(t.len());
        for (i, x) in t.iter().enumerate() {
            let slope = match t.get(i + 1) {
                Some(n) if x.ramp && n.at > x.at => (n.bpm - x.bpm) / (n.at - x.at) as f64,
                _ => 0.0,
            };
            let sec = segs.last().map_or(0.0, |p: &Seg| p.sec + span(p, (x.at - p.at) as f64));
            segs.push(Seg { at: x.at, sec, bpm: x.bpm, slope });
        }
        let mut m: Vec<Meter> = meter.iter().filter(|m| m.num > 0 && m.den > 0).copied().collect();
        m.sort_by_key(|x| x.bar);
        m.dedup_by(|b, a| if a.bar == b.bar { *a = *b; true } else { false });
        if m.first().is_none_or(|x| x.bar > 0) {
            m.insert(0, Meter::default());
        }
        let mut bars: Vec<Bars> = Vec::with_capacity(m.len());
        for x in m {
            let at = bars.last().map_or(0, |p: &Bars| p.at + (x.bar - p.meter.bar) as Tick * p.meter.bar_len());
            bars.push(Bars { meter: x, at });
        }
        TimeMap { segs, bars }
    }

    fn seg(&self, t: f64) -> &Seg {
        &self.segs[self.segs.partition_point(|s| s.at as f64 <= t).max(1) - 1]
    }

    /// 拍 → 秒（曲の頭より前は、頭のテンポのまま）
    pub fn secs(&self, t: f64) -> f64 {
        let s = self.seg(t);
        if t < 0.0 { t * 60.0 / (s.bpm * TICKS as f64) } else { s.sec + span(s, t - s.at as f64) }
    }

    /// 秒 → 拍
    pub fn tick(&self, sec: f64) -> f64 {
        if sec < 0.0 {
            return sec * self.segs[0].bpm * TICKS as f64 / 60.0;
        }
        let s = &self.segs[self.segs.partition_point(|s| s.sec <= sec).max(1) - 1];
        let d = (sec - s.sec) * TICKS as f64 / 60.0;
        s.at as f64 + if s.slope.abs() < 1e-15 { d * s.bpm } else { s.bpm * ((d * s.slope).exp() - 1.0) / s.slope }
    }

    pub fn bpm(&self, t: f64) -> f64 {
        let s = self.seg(t.max(0.0));
        s.bpm + s.slope * (t.max(0.0) - s.at as f64)
    }

    fn bar_seg(&self, t: Tick) -> &Bars {
        &self.bars[self.bars.partition_point(|b| b.at <= t).max(1) - 1]
    }

    pub fn meter(&self, t: Tick) -> Meter {
        self.bar_seg(t).meter
    }

    /// 小節（0 から。曲の頭より前は負）・拍（0 から）・残り
    pub fn bar_beat(&self, t: Tick) -> (i64, i64, Tick) {
        let b = self.bar_seg(t);
        let len = b.meter.bar_len();
        let d = t - b.at;
        let bar = d.div_euclid(len);
        let r = d.rem_euclid(len);
        (b.meter.bar as i64 + bar, r / b.meter.beat_len(), r % b.meter.beat_len())
    }

    /// 小節の頭
    pub fn bar_start(&self, bar: i64) -> Tick {
        let b = &self.bars[self.bars.partition_point(|b| b.meter.bar as i64 <= bar).max(1) - 1];
        (bar.saturating_sub(b.meter.bar as i64)).saturating_mul(b.meter.bar_len()).saturating_add(b.at)
    }

    /// `t` の入っている小節の頭と、次の小節の頭
    pub fn bar_of(&self, t: Tick) -> (Tick, Tick) {
        let bar = self.bar_beat(t).0;
        (self.bar_start(bar), self.bar_start(bar + 1))
    }

    /// 「小節.拍.残り」（1 から）
    pub fn label(&self, t: Tick) -> String {
        let (bar, beat, rest) = self.bar_beat(t);
        format!("{}.{}.{:03}", if bar >= 0 { bar + 1 } else { bar }, beat + 1, rest * 1000 / self.meter(t).beat_len())
    }

    /// 「小節.拍.残り」・「小節.拍」・「小節」を読む
    pub fn parse(&self, s: &str) -> Option<Tick> {
        let mut it = s.trim().split(['.', ':']).map(str::trim);
        let bar: i64 = it.next()?.parse().ok()?;
        let beat: i64 = it.next().map_or(Some(1), |x| x.parse().ok())?;
        let rest: i64 = it.next().map_or(Some(0), |x| format!("{x:0<3}").get(..3).and_then(|y| y.parse().ok()))?;
        if it.next().is_some() || bar < 1 || beat < 1 {
            return None;
        }
        let at = self.bar_start(bar - 1);
        let b = self.meter(at).beat_len();
        Some(at + (beat - 1) * b + rest * b / 1000)
    }
}

/// 区間の頭から `d` tick 進むのにかかる秒
fn span(s: &Seg, d: f64) -> f64 {
    let k = 60.0 / TICKS as f64;
    if s.slope.abs() < 1e-15 { k * d / s.bpm } else { k * ((s.bpm + s.slope * d) / s.bpm).ln() / s.slope }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_and_seconds_go_both_ways() {
        let m = TimeMap::new(&[Tempo { at: 0, bpm: 120.0, ramp: false }, Tempo { at: 4 * TICKS, bpm: 60.0, ramp: true }, Tempo { at: 8 * TICKS, bpm: 180.0, ramp: false }], &[]);
        assert_eq!((m.secs(0.0), m.secs(4.0 * TICKS as f64), m.bpm(6.0 * TICKS as f64)), (0.0, 2.0, 120.0));
        // 60 → 180 を 4 拍で: 60 / 30 x ln 3 秒
        assert!((m.secs(8.0 * TICKS as f64) - 2.0 - 2.0 * 3f64.ln()).abs() < 1e-9);
        for i in -20..200 {
            let t = i as f64 * 777.7;
            assert!((m.tick(m.secs(t)) - t).abs() < 1e-6, "{t}");
        }
    }

    #[test]
    fn bars_follow_the_meter() {
        let m = TimeMap::new(&[], &[Meter { bar: 0, num: 4, den: 4 }, Meter { bar: 2, num: 6, den: 8 }]);
        assert_eq!((m.bar_start(2), m.bar_start(3)), (8 * TICKS, 11 * TICKS));
        assert_eq!(m.bar_beat(8 * TICKS + 5 * TICKS / 2), (2, 5, 0));
        assert_eq!((m.label(5 * TICKS + TICKS / 2), m.label(0), m.label(-TICKS)), ("2.2.500".into(), "1.1.000".into(), "-1.4.000".to_string()));
        for t in [0, 5 * TICKS + 960, 9 * TICKS, 20 * TICKS] {
            assert_eq!(m.parse(&m.label(t)), Some(t), "{}", m.label(t));
        }
        assert_eq!((m.parse("3"), m.parse("2.3"), m.parse("0"), m.parse("a")), (Some(8 * TICKS), Some(6 * TICKS), None, None));
        assert_eq!(m.bar_of(9 * TICKS), (8 * TICKS, 11 * TICKS));
    }
}

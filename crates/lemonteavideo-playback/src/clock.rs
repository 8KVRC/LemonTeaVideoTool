//! 再生の時計: 機器に渡した音のサンプル数をもとに、コールバックの間も実時間でなめらかに進める。
//!
//! 機器は音をまとめて（共有モードなら 10 ミリ秒ずつ）取りに来るので、渡したサンプル数は階段のように進む。そのまま映像の時刻に使うと、
//! 画面の更新（60 Hz なら 16.7 ミリ秒ごと）とのかみ合わせで、再生を始めた時機によっては 3 コマに 1 コマが飛ぶ。

use std::sync::Mutex;
use std::time::Instant;

/// 再生中の画面の更新と音の時計の、わずかな揺れ（1 ミリ秒ほど）に負けないための余裕（秒）。`steady_frame`
pub const STEADY: f64 = 0.003;

/// 再生中に画面へ出すコマの番号。ふつうは時刻 `pos`（秒）を含むコマ。
/// 再生位置がコマの境目に重なっていると、わずかな揺れで同じコマが 2 回出てから 1 コマ飛ぶことを繰り返すので、
/// 直前に出したコマ `last` と同じになりそうで、境目まであと少し（`STEADY`）なら、続きのコマにする。
/// `range` は出してよいコマの範囲（終わりの先のコマを出さないため）
pub fn steady_frame(pos: f64, fps: f64, speed: f64, last: Option<i64>, range: std::ops::RangeInclusive<i64>) -> i64 {
    // 足す値は `frame_of`（エディター）と同じ、f64 の誤差の分
    let x = pos.max(0.0) * fps + 1e-3;
    let now = x.floor() as i64;
    let near = (STEADY * fps * speed.abs()).min(0.25);
    let part = x - x.floor();
    let next = if speed > 0.0 && part > 1.0 - near {
        now + 1
    } else if speed < 0.0 && part < near {
        now - 1
    } else {
        now
    };
    // 続きのコマをもう出していれば、戻さない。再生の始まり (直前のコマがない) も、すぐ次の揺れで飛ばないように続きのコマから
    if last.is_none_or(|l| l == now || l == next) && range.contains(&next) { next } else { now }
}

/// 続けて進む時計。コールバックのたびに、渡したサンプル数へ少しずつ合わせる（1 回ごとの到着の早い・遅いには従わない。
/// 共有モードでも、合図が 1 回抜けて次に 2 回分がまとめて来ることがある）。はじめの値はシークの世代
#[derive(Default)]
pub(crate) struct Tick(Mutex<(u64, Option<Line>)>);

/// 時刻 `at` に `pos` を通り、サンプリングレートの速さで進む線
#[derive(Clone, Copy)]
struct Line {
    at: Instant,
    pos: f64,
    /// 渡し終えたサンプル数
    end: u64,
    /// 1 回に渡すサンプル数の平均
    period: f64,
    /// 最後に答えた値（時計を戻さないため）
    shown: f64,
}

/// 1 回のコールバックで、ずれのどれだけを合わせるか
const PULL: f64 = 0.1;

impl Line {
    /// 時刻 `now` の位置。音が来なくなれば、渡した所から 1 回分先までで止まる
    fn pos_at(&self, sr: u32, now: Instant) -> f64 {
        let p = self.pos + now.saturating_duration_since(self.at).as_secs_f64() * sr as f64;
        p.min(self.end as f64 + self.period)
    }
}

impl Tick {
    /// シーク・再生の始め（世代 `generation`）: 渡したサンプル数を 0 に戻すときに呼ぶ
    pub fn reset(&self, generation: u64) {
        *self.0.lock().unwrap() = (generation, None);
    }

    /// 世代 `generation` のコールバックが `frames` を渡し、合わせて `end` になる。シークと行き違った前の世代のものは使わない
    pub fn mark(&self, generation: u64, end: u64, frames: u64, sr: u32) {
        self.mark_at(generation, end, frames, sr, Instant::now());
    }

    fn mark_at(&self, generation: u64, end: u64, frames: u64, sr: u32, at: Instant) {
        let n = frames as f64;
        let mut g = self.0.lock().unwrap();
        if generation < g.0 {
            return;
        }
        let line = if generation == g.0 { g.1 } else { None };
        *g = (generation, Some(match line {
            None => Line { at, pos: end as f64 - n, end, period: n, shown: 0.0 },
            Some(l) => {
                let period = l.period + (n - l.period) * PULL;
                // 渡した所から 1 回分手前が、いま鳴り始める所
                let (now, want) = (l.pos_at(sr, at), end as f64 - period);
                Line { at, pos: now + (want - now) * PULL, end, period, shown: l.shown }
            }
        }));
    }

    /// なめらかにした、聞こえている所のサンプル数。シークのあと最初の音を渡すまでは 0
    pub fn smooth(&self, sr: u32) -> f64 {
        self.smooth_at(sr, Instant::now())
    }

    fn smooth_at(&self, sr: u32, now: Instant) -> f64 {
        match self.0.lock().unwrap().1.as_mut() {
            Some(l) => {
                l.shown = l.pos_at(sr, now).max(l.shown);
                l.shown
            }
            None => 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const SR: u32 = 48000;

    /// 10 ミリ秒ごとのコールバックを、`deliver(k)` = (到着の遅れ (秒), 何回分をまとめて渡すか。0 なら抜ける) で動かし、60 Hz の画面で
    /// 2 秒間に出る 60 fps のコマの数と、時刻が戻らず大きくずれないかを返す。`smooth` でなければ渡したサンプル数をそのまま使う
    fn shown(phase: f64, smooth: bool, deliver: impl Fn(u64) -> (f64, u64)) -> (usize, bool) {
        let (t0, tick) = (Instant::now(), Tick::default());
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let (mut played, mut k, mut last, mut good, mut frame) = (0u64, 0u64, 0.0, true, None);
        let mut frames = std::collections::BTreeSet::new();
        for i in 0..150 {
            let now = 0.05 + phase + i as f64 / 60.0;
            loop {
                let (late, n) = deliver(k);
                let cb = 0.01 + k as f64 * 0.01 + late;
                if cb > now {
                    break;
                }
                if n > 0 {
                    tick.mark_at(1, played + 480 * n, 480 * n, SR, at(cb));
                    played += 480 * n;
                }
                k += 1;
            }
            let p = if smooth { tick.smooth_at(SR, at(now)) } else { played as f64 };
            // 本当に進んでいる時間 (最初のコールバックから) とのずれは 15 ミリ秒まで
            good &= p >= last && (!smooth || (p / SR as f64 - (now - 0.01)).abs() < 0.015);
            last = p;
            let f = if smooth { steady_frame(p / SR as f64, 60.0, 1.0, frame, 0..=i64::MAX) } else { (p / SR as f64 * 60.0 + 1e-3).floor() as i64 };
            frame = Some(f);
            if i >= 30 {
                frames.insert(f);
            }
        }
        (frames.len(), good)
    }

    #[test]
    fn every_frame_is_shown_at_any_phase() {
        let phases = || (0..60).map(|i| i as f64 / 60.0 / 60.0);
        let wobble = |k: u64| ((k as f64 * 12.9898).sin() * 43758.5453).fract() * 0.0008;
        // 階段のままだと、時機によって 3 コマに 1 コマが飛ぶ（この試験が問題をとらえていることの確かめ）
        assert!(phases().any(|p| shown(p, false, |_| (0.0, 1)).0 <= 82), "階段の時計でもコマが飛ばない");
        for p in phases() {
            let cases: [(&str, (usize, bool), usize); 4] = [
                ("そろった到着", shown(p, true, |_| (0.0, 1)), 119),
                ("0.8 ミリ秒の揺れ", shown(p, true, |k| (wobble(k), 1)), 119),
                // 合図が 1 回抜け、次に 2 回分がまとめて来る
                ("ときどき 2 回分", shown(p, true, |k| (wobble(k), [1, 0, 2][if k % 40 < 38 { 0 } else { (k % 40 - 37) as usize }])), 118),
                // いつも 2 回分ずつ続けて来る
                ("いつも 2 回ずつ", shown(p, true, |k| (if k % 2 == 0 { 0.0099 } else { 0.0 }, 1)), 116),
            ];
            for (name, (n, good), min) in cases {
                assert!(n >= min && good, "{name} ずれ {p:.4}: {n} / 120 コマ、戻らず離れない {good}");
            }
        }
    }

    /// 再生位置がどこにあっても（境目の上でも）、1 ミリ秒ほどの揺れでコマが飛ばない。止まる側・巻き戻し・ほかの速さと更新の間隔も
    #[test]
    fn steady_frame_survives_jitter_on_the_boundary() {
        let noise = |i: i64| ((i as f64 * 12.9898).sin() * 43758.5453).fract() * 0.001;
        for speed in [1.0, -1.0] {
            let mut plain_worst = 0;
            for phase in 0..50 {
                let (mut last, mut skips, mut plain, mut before) = (None, 0, 0, None);
                for i in 0..600 {
                    let t = 20.0 + speed * (i as f64 / 60.0 + phase as f64 / 50.0 / 60.0 + noise(i));
                    let f = steady_frame(t, 60.0, speed, last, 0..=i64::MAX);
                    skips += last.is_some_and(|l: i64| ((f - l) as f64 * speed) > 1.0 || (f - l) as f64 * speed < 0.0) as i32;
                    last = Some(f);
                    let p = (t * 60.0 + 1e-3).floor() as i64;
                    plain += before.is_some_and(|l: i64| (p - l).abs() > 1) as i32;
                    before = Some(p);
                }
                assert!(skips == 0, "速さ {speed} ずれ {phase}/50: {skips} 回飛んだ・戻った");
                plain_worst = plain_worst.max(plain);
            }
            assert!(plain_worst > 50, "ただの切り捨てでも飛ばない: {plain_worst}");
        }
        // 更新が速い画面・コマの長い素材でも、どのコマも 1 回ずつ順に出て、早く出るのは STEADY まで
        for (hz, fps, speed) in [(240.0, 60.0, 1.0), (60.0, 30.0, 1.0), (144.0, 24.0, 1.0), (240.0, 30.0, 0.5), (60.0, 30.0, 2.0)] {
            let mut last = None;
            for i in 0..2000 {
                let t = i as f64 / hz * speed + 0.0004;
                let f = steady_frame(t, fps, speed, last, 0..=i64::MAX);
                assert!(last.is_none_or(|l| f == l || f == l + 1), "{hz} Hz {fps} fps: {last:?} → {f}");
                assert!(f as f64 / fps - t <= STEADY * speed + 1e-4);
                last = Some(f);
            }
        }
        // 終わりの先・頭の前のコマは出さない
        assert_eq!(steady_frame(9.9999, 60.0, 1.0, Some(599), 0..=599), 599);
        assert_eq!(steady_frame(0.0001, 60.0, -1.0, Some(0), 0..=599), 0);
        // シークのあと（直前のコマが離れている）は、時刻のとおり
        assert_eq!(steady_frame(5.0166, 60.0, 1.0, Some(10), 0..=599), 300);
    }

    #[test]
    fn stops_with_the_device_and_after_seek() {
        let (t0, tick) = (Instant::now(), Tick::default());
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(tick.smooth_at(SR, t0), 0.0);
        tick.mark_at(1, 480, 480, SR, t0);
        assert_eq!(tick.smooth_at(SR, t0), 0.0);
        assert!((tick.smooth_at(SR, at(5)) - 240.0).abs() < 1e-6);
        // 次のコールバックが来なければ、渡した所の 1 回分先で止まる
        assert_eq!(tick.smooth_at(SR, at(3000)), 960.0);
        // また来始めても戻らない
        tick.mark_at(1, 960, 480, SR, at(3000));
        assert_eq!(tick.smooth_at(SR, at(3000)), 960.0);
        // シークのあとは 0 から
        tick.reset(2);
        assert_eq!(tick.smooth_at(SR, at(3001)), 0.0);
        // シークと行き違ったコールバックは使わない
        tick.mark_at(1, 1440, 480, SR, at(3002));
        assert_eq!(tick.smooth_at(SR, at(3003)), 0.0);
        tick.mark_at(2, 480, 480, SR, at(3010));
        assert!((tick.smooth_at(SR, at(3015)) - 240.0).abs() < 1e-6);
    }
}

//! 残り時間の見積もり: 今の回（マルチパスの 1 回目・2 回目、切り出し・結合など）の、最近の速さから計算する。
//!
//! 始めからの平均の速さで計算すると、回によって速さが大きく違うときに外れる（libaom-av1 の 2 回目は、1 回目の 100 倍遅いことがある）。

use std::collections::VecDeque;

/// 速さを見る長さ（秒）: 今の回にかけた時間の 4 分の 1 を、この範囲に収めたもの
const WINDOW: (f64, f64) = (20.0, 300.0);

/// 残り時間の見積もり。時刻は、始めからの秒（止めていた間を除く）
#[derive(Clone, Debug, Default)]
pub struct Eta {
    key: String,
    start: f64,
    total: f64,
    /// (時刻, 終わった量)。エンコーダーは何十フレームかをまとめて出すので、増えたときだけ覚える（待っている途中で割ると外れる）
    hist: VecDeque<(f64, f64)>,
}

impl Eta {
    /// 今の進み具合を入れる。`key` は今の回の名前で、変わったら（量が戻ったときも）数え直す
    pub fn update(&mut self, key: &str, now: f64, done: f64, total: f64) {
        self.total = total;
        match self.hist.back() {
            Some(&(t, d)) if self.key == key && now >= t && done >= d => {
                if done > d && now - t >= 0.5 {
                    self.hist.push_back((now, done));
                }
            }
            _ => {
                self.key = key.to_string();
                self.start = now;
                self.hist = [(now, done)].into();
            }
        }
        let span = ((now - self.start) * 0.25).clamp(WINDOW.0, WINDOW.1);
        while self.hist.len() > 3 && self.hist[1].0 <= now - span {
            self.hist.pop_front();
        }
    }

    /// 最近の速さ（1 秒あたりの量）。まだ分からなければ None
    pub fn rate(&self) -> Option<f64> {
        let (a, b) = (self.hist.front()?, self.hist.back()?);
        (b.0 - a.0 >= 2.0).then(|| (b.1 - a.1) / (b.0 - a.0))
    }

    /// 今の回の残り（秒）。まだ分からなければ None
    pub fn left(&self, now: f64) -> Option<f64> {
        let (a, b) = (self.hist.front()?, self.hist.back()?);
        let rest = (self.total - b.1).max(0.0) / self.rate()?;
        // 前に増えてから待っている分は引く（まとめて出す間隔まで）
        let wait = (now - b.0).clamp(0.0, (b.0 - a.0) / (self.hist.len() - 1) as f64);
        Some((rest - wait).max(0.0))
    }
}

/// だいたいの時間 (5 秒・10 秒・1 分の区切り。「3 時間 20 分」)
pub fn about(secs: f64) -> String {
    let step = if secs < 60.0 { 5.0 } else if secs < 600.0 { 10.0 } else { 60.0 };
    crate::sites::duration_label(((secs / step).ceil() * step).max(5.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 回目が速く 2 回目が 100 倍遅いマルチパス（実際にあった libaom-av1 の書き出し）でも、2 回目の残りが 1 割ほどしか外れない
    #[test]
    fn a_slow_second_pass_is_not_underestimated() {
        let (total, mut eta) = (18436.0, Eta::default());
        let mut t = 0.0;
        while t * 163.0 < total {
            eta.update("1", t, (t * 163.0f64).floor(), total);
            t += 0.1;
        }
        // 2 回目: 1.5 fps で、25 フレームずつまとめて出る
        let t0 = t;
        let done = |t: f64| ((t - t0) * 1.5 / 25.0).floor() * 25.0;
        let mut seen = 0;
        while done(t) < total * 0.98 {
            eta.update("2", t, done(t), total);
            let real = total / 1.5 - (t - t0);
            if t - t0 > 90.0 && let Some(l) = eta.left(t) {
                assert!((l / real - 1.0).abs() < 0.12 || (l - real).abs() < 40.0, "{} 秒: 見積もり {l} 実際 {real}", t - t0);
                seen += 1;
            }
            t += 0.5;
        }
        assert!(seen > 20000 && (eta.rate().unwrap() - 1.5).abs() < 0.1);
    }

    /// 途中で速さが変わると、最近の速さに合わせる。始まってすぐは、まだ出さない。回が変わったら数え直す
    #[test]
    fn follows_the_recent_speed() {
        let mut eta = Eta::default();
        eta.update("a", 0.0, 0.0, 1000.0);
        assert_eq!(eta.left(1.0), None);
        let mut done = 0.0;
        for i in 1..=600 {
            let t = i as f64 * 0.5;
            done += if t <= 60.0 { 4.0 } else { 0.5 };
            eta.update("a", t, done, 1000.0);
        }
        // 480 + 240 = 720 まで来て、いまは 1 秒に 1
        assert!((eta.left(300.0).unwrap() - 280.0).abs() < 3.0, "{:?}", eta.left(300.0));
        eta.update("b", 300.5, 0.0, 10.0);
        assert_eq!((eta.rate(), eta.left(301.0)), (None, None));
        assert_eq!((about(3.0), about(12_000.0), about(65.0)), ("5 秒".into(), "3 時間 20 分".into(), "1 分 10 秒".into()));
    }
}

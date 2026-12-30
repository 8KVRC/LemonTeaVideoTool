//! 拡大できる波形（高速編集の音声の表示・音声編集）。
//!
//! `BIN` サンプルごとの最小と最大を、チャンネルごとに持つ（粗い段も。`STEP` 個ずつまとめる）。それより拡大したときは、見えている範囲の
//! サンプルそのもの（`Detail`）を使う。読むのは裏のスレッドで、読めた所から見える（`Loader`）。
//! タイムラインの波形（`peaks`。1 秒に 100 個、最大の振幅だけ）は、長い動画のための軽いもの。

use crate::audio_reader::AudioReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// 一番細かい段の、1 つにまとめるサンプルの数
pub const BIN: usize = 64;
/// 1 つ粗い段に、いくつずつまとめるか
const STEP: usize = 8;

/// 最小と最大（±32767）
pub type Range = [i16; 2];

#[derive(Clone, Debug, Default)]
pub struct Wave {
    pub rate: u32,
    pub channels: usize,
    /// サンプルの数（チャンネルあたり）
    pub len: usize,
    /// 段ごとの、最小と最大（チャンネルのインターリーブ）
    levels: Vec<Vec<Range>>,
    /// まだ `BIN` に満たない分
    rest: Vec<f32>,
}

fn q(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

impl Wave {
    pub fn new(rate: u32, channels: usize) -> Wave {
        Wave { rate, channels: channels.max(1), len: 0, levels: vec![Vec::new()], rest: Vec::new() }
    }

    /// 全部のサンプル（インターリーブ）から
    pub fn of(rate: u32, channels: usize, data: &[f32]) -> Wave {
        let mut w = Wave::new(rate, channels);
        w.push(data);
        w.finish();
        w
    }

    /// 続きのサンプル（インターリーブ）を足す
    pub fn push(&mut self, data: &[f32]) {
        let (n, ch) = (BIN * self.channels, self.channels);
        self.len += data.len() / ch;
        let mut data = data;
        if !self.rest.is_empty() {
            let k = (n - self.rest.len()).min(data.len());
            self.rest.extend_from_slice(&data[..k]);
            data = &data[k..];
            if self.rest.len() < n {
                return;
            }
            let r = std::mem::take(&mut self.rest);
            self.add(&r);
        }
        let full = data.chunks_exact(n);
        self.rest = full.remainder().to_vec();
        for c in full {
            self.add(c);
        }
        self.roll(false);
    }

    /// 終わり（端数も入れる）
    pub fn finish(&mut self) {
        if !self.rest.is_empty() {
            let r = std::mem::take(&mut self.rest);
            self.add(&r);
        }
        self.roll(true);
    }

    fn add(&mut self, chunk: &[f32]) {
        for c in 0..self.channels {
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            for v in chunk.iter().skip(c).step_by(self.channels) {
                lo = lo.min(*v);
                hi = hi.max(*v);
            }
            self.levels[0].push(if lo <= hi { [q(lo), q(hi)] } else { [0, 0] });
        }
    }

    /// 粗い段を、そろった所まで作る（`end` なら端数も）
    fn roll(&mut self, end: bool) {
        let ch = self.channels;
        let mut l = 0;
        loop {
            let have = self.levels[l].len() / ch;
            if self.levels.len() == l + 1 {
                if have <= STEP * 4 {
                    return;
                }
                self.levels.push(Vec::new());
            }
            let (fine, coarse) = self.levels.split_at_mut(l + 1);
            let (fine, coarse) = (&fine[l], &mut coarse[0]);
            let want = if end { have.div_ceil(STEP) } else { have / STEP };
            for i in coarse.len() / ch..want {
                for c in 0..ch {
                    let r = (i * STEP..((i + 1) * STEP).min(have)).map(|k| fine[k * ch + c]).fold([i16::MAX, i16::MIN], |a, b| [a[0].min(b[0]), a[1].max(b[1])]);
                    coarse.push(r);
                }
            }
            l += 1;
        }
    }

    /// サンプル `from`〜`to` の、チャンネル `ch` の最小と最大（まだ読んでいなければ None）
    pub fn range(&self, ch: usize, from: f64, to: f64) -> Option<Range> {
        let mut l = 0;
        let mut bin = BIN;
        // まとめた 1 つが、頼まれた幅より細かい段の中で、一番粗いもの
        while l + 1 < self.levels.len() && (bin * STEP) as f64 <= (to - from) / 2.0 {
            l += 1;
            bin *= STEP;
        }
        let c = ch.min(self.channels - 1);
        let n = self.levels[l].len() / self.channels;
        let a = (from.max(0.0) / bin as f64).floor() as usize;
        let b = ((to / bin as f64).ceil() as usize).max(a + 1).min(n);
        if a >= b {
            return None;
        }
        Some((a..b).map(|i| self.levels[l][i * self.channels + c]).fold([i16::MAX, i16::MIN], |a, b| [a[0].min(b[0]), a[1].max(b[1])]))
    }

    pub fn duration(&self) -> f64 {
        self.len as f64 / self.rate.max(1) as f64
    }
}

/// 拡大したときの、見えている範囲のサンプル（インターリーブ）
#[derive(Clone, Debug, Default)]
pub struct Detail {
    /// 始まり（サンプル）
    pub from: i64,
    pub channels: usize,
    pub data: Vec<f32>,
}

impl Detail {
    pub fn frames(&self) -> i64 {
        (self.data.len() / self.channels.max(1)) as i64
    }

    pub fn covers(&self, from: i64, to: i64) -> bool {
        self.from <= from && self.from + self.frames() >= to
    }
}

/// 読み込み中のファイルの波形
pub struct Loader {
    path: PathBuf,
    stream: Option<usize>,
    rate: u32,
    channels: usize,
    pub wave: Arc<RwLock<Wave>>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
    detail: Arc<Mutex<Option<Arc<Detail>>>>,
    asking: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Loader {
    /// 読み始める。チャンネルは 2 つまで（それより多ければステレオにまとめる）。`wake` は、続きが読めるたびに呼ぶ
    pub fn start(path: &Path, stream: Option<usize>, rate: u32, channels: usize, wake: Arc<dyn Fn() + Send + Sync>) -> Loader {
        let channels = channels.clamp(1, 2);
        let l = Loader { path: path.into(), stream, rate, channels, wave: Arc::new(RwLock::new(Wave::new(rate, channels))), stop: Default::default(), done: Default::default(), error: Default::default(), detail: Default::default(), asking: Default::default(), wake };
        let (wave, stop, done, error, wake, path) = (l.wave.clone(), l.stop.clone(), l.done.clone(), l.error.clone(), l.wake.clone(), l.path.clone());
        std::thread::spawn(move || {
            let _cpu = crate::cpu::enter(crate::cpu::Work::Background);
            let run = || -> crate::Result<()> {
                let mut r = AudioReader::<f32>::open_as(&path, stream, rate, channels)?;
                let mut buf = Vec::new();
                while !stop.load(Ordering::Relaxed) && !r.ended() {
                    buf.clear();
                    r.read(rate as usize, &mut buf)?;
                    wave.write().unwrap().push(&buf);
                    wake();
                }
                Ok(())
            };
            if let Err(e) = run() {
                *error.lock().unwrap() = Some(e.to_string());
            }
            wave.write().unwrap().finish();
            done.store(true, Ordering::Release);
            wake();
        });
        l
    }

    pub fn done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// サンプル `from`〜`to` を含む細かい波形（まだなければ、裏で読み始めて None）
    pub fn detail(&self, from: i64, to: i64) -> Option<Arc<Detail>> {
        let have = self.detail.lock().unwrap().clone();
        if let Some(d) = have.filter(|d| d.covers(from.max(0), to.min(self.wave.read().unwrap().len as i64))) {
            return Some(d);
        }
        if !self.asking.swap(true, Ordering::AcqRel) {
            // 少し動かしただけ・再生で流れているだけでは読み直さないように、前後 1 秒は
            let wide = (to - from).max(self.rate as i64);
            let (a, b) = ((from - wide).max(0), to + wide);
            let (path, stream, rate, ch) = (self.path.clone(), self.stream, self.rate, self.channels);
            let (slot, asking, wake) = (self.detail.clone(), self.asking.clone(), self.wake.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let read = AudioReader::<f32>::open_as(&path, stream, rate, ch).and_then(|mut r| {
                    r.seek(a as f64 / rate as f64)?;
                    r.read((b - a) as usize, &mut data)
                });
                if read.is_ok() {
                    *slot.lock().unwrap() = Some(Arc::new(Detail { from: a, channels: ch, data }));
                }
                asking.store(false, Ordering::Release);
                wake();
            });
        }
        None
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_level_has_the_same_extremes() {
        let n = 200_003;
        let data: Vec<f32> = (0..n).flat_map(|i| { let t = i as f32 / 1000.0; [(t * 3.0).sin() * 0.5, if i == 123_456 { -0.9 } else { 0.1 }] }).collect();
        let whole = Wave::of(48000, 2, &data);
        // 少しずつ足しても同じ
        let mut w = Wave::new(48000, 2);
        for c in data.chunks(1234) {
            w.push(c);
        }
        w.finish();
        assert_eq!((w.len, w.levels.len(), &w.levels), (n, whole.levels.len(), &whole.levels));
        assert!(w.levels.len() >= 4);
        for (a, b) in [(0.0, n as f64), (100_000.0, 150_000.0), (123_400.0, 123_500.0), (123_456.0, 123_457.0)] {
            assert_eq!(w.range(1, a, b), Some([q(-0.9), q(0.1)]), "{a}〜{b}");
        }
        assert_eq!(w.range(1, 0.0, 64.0), Some([q(0.1); 2]));
        let [lo, hi] = w.range(0, 0.0, n as f64).unwrap();
        assert!(lo < -16300 && hi > 16300);
        assert_eq!(w.range(0, n as f64 + 100.0, n as f64 + 200.0), None);
    }
}

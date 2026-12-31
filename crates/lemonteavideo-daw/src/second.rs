//! もう 1 つの出力: マスターの音を、聞いている機器とは別の機器にも同時に流す
//! （配信ソフトや通話アプリへ渡す仮想オーディオデバイス・会場のスピーカーなど）。
//!
//! 1 つ目の機器のために作って溜めた音を、少し後ろから読む。2 つの機器は時計の速さがわずかに違うので、読む速さを
//! ごくわずかに（多くて 0.1%）変えて、いつまでもずれていかないようにする。

use crate::player::Link;
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_playback::output::{self, Output, OutputMode, OutputSettings, Preference};
use lemonteavideo_sound::sampler::tables::Table;
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 覚えておく設定
#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    pub on: bool,
    /// 機器の ID。空なら、まだ選んでいない
    pub device: String,
    /// 音量（倍率）。聞く音量とは別
    pub volume: f32,
    /// 自分だけの音（ガイド・メトロノーム）も流す
    pub cue: bool,
}

impl Default for Set {
    fn default() -> Self {
        Set { on: false, device: String::new(), volume: 1.0, cue: false }
    }
}

const KEY: &str = "daw_second_output";

impl Set {
    pub fn load() -> Set {
        Self::from_json(&read_setting(KEY).unwrap_or_default())
    }

    fn from_json(v: &serde_json::Value) -> Set {
        Set { on: v["on"].as_bool().unwrap_or(false), device: v["device"].as_str().unwrap_or_default().into(), volume: v["volume"].as_f64().unwrap_or(1.0).clamp(0.0, 4.0) as f32, cue: v["cue"].as_bool().unwrap_or(false) }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({"on": self.on, "device": self.device, "volume": self.volume as f64, "cue": self.cue})
    }
}

/// 読む元と、そのための補間の表
struct Source {
    link: Arc<Link>,
    table: Arc<Table>,
}

/// 画面と、機器のコールバックの間
struct Shared {
    source: Mutex<Source>,
    volume: AtomicU32,
    cue: AtomicBool,
    /// 前に画面が見てからの、いちばん大きい所（左, 右）
    peak: [AtomicU32; 2],
}

/// `from` のレートの音を `to` のレートで読むときの表。いつも通る道なので、音源のものより長くして、高い所まで残す
fn table(from: u32, to: u32) -> Arc<Table> {
    let cut = (to as f64 / from as f64).min(1.0);
    Arc::new(Table::new(cut, cut * 0.97, ((64.0 / cut / 8.0).ceil() as usize * 8).min(512)))
}

/// 前に読んでいた所より、これだけ後ろを読む（秒）。1 つ目の機器のコールバックがばらついても、まだ作っていない所を読まない
const BEHIND: f64 = 0.02;

pub struct Second {
    set: Set,
    saved: Set,
    shared: Arc<Shared>,
    output: Option<Output>,
    /// 開けなかったわけ
    pub error: Option<String>,
    tried: Instant,
}

impl Second {
    pub fn new(set: Set, link: Arc<Link>) -> Second {
        let table = table(link.rate, link.rate);
        let shared = Arc::new(Shared { source: Mutex::new(Source { link, table }), volume: set.volume.to_bits().into(), cue: set.cue.into(), peak: Default::default() });
        let mut s = Second { saved: set.clone(), set, shared, output: None, error: None, tried: Instant::now() };
        s.open();
        s
    }

    pub fn set(&self) -> &Set {
        &self.set
    }

    fn open(&mut self) {
        (self.output, self.error, self.tried) = (None, None, Instant::now());
        if !self.set.on || self.set.device.is_empty() {
            return;
        }
        // 見つからないときに、既定の機器（スピーカーかもしれない）へ勝手に流さない
        if !output::list_devices().iter().any(|d| d.id == self.set.device) {
            self.error = Some(tr!("選んだ機器が見つかりません").into());
            return;
        }
        let shared = self.shared.clone();
        let make = move |rate: u32, channels: usize| -> output::Callback {
            {
                let mut s = shared.source.lock().unwrap();
                s.table = table(s.link.rate, rate);
            }
            let mut f = Follower::new(shared.clone(), rate);
            Box::new(move |buf: &mut [f32]| f.fill(buf, channels))
        };
        // 渡した先のアプリや、ほかのアプリも同じ機器を使えるように、いつも共有モード
        self.output = output::open(&OutputSettings { mode: OutputMode::Shared, device: self.set.device.clone() }, &Preference::default(), &make);
        if self.output.is_none() {
            self.error = Some(tr!("この機器を開けませんでした").into());
        }
    }

    /// 1 つ目の機器を開き直したとき
    pub fn follow(&mut self, link: Arc<Link>) {
        let to = self.output.as_ref().map_or(link.rate, |o| o.sample_rate);
        let table = table(link.rate, to);
        *self.shared.source.lock().unwrap() = Source { link, table };
    }

    /// 設定を変える（機器か、使うかが変わったら開き直す）
    pub fn change(&mut self, set: Set) {
        let again = (set.on, &set.device) != (self.set.on, &self.set.device);
        self.shared.volume.store(set.volume.to_bits(), Relaxed);
        self.shared.cue.store(set.cue, Relaxed);
        self.set = set;
        if again {
            self.open();
        }
    }

    /// 使えなくなっていたら開き直し、変えた設定を覚える（ときどき呼ぶ）
    pub fn tick(&mut self) {
        let lost = self.output.as_ref().map_or(self.error.is_some(), Output::lost);
        if lost && self.tried.elapsed().as_secs_f32() > 3.0 {
            self.open();
        }
        if self.set != self.saved {
            self.saved = self.set.clone();
            write_setting(KEY, self.set.to_json());
        }
    }

    pub fn running(&self) -> bool {
        self.output.is_some()
    }

    /// 今の形式・知らせ（画面に出す）
    pub fn state(&self) -> Option<String> {
        self.error.clone().or_else(|| self.output.as_ref().map(|o| o.warning.clone().unwrap_or_else(|| tf!("流しています: {}", o.format))))
    }

    /// 前に見てからの、いちばん大きい所
    pub fn peak(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.shared.peak[c].swap(0, Relaxed)))
    }
}

/// 機器の側: 1 つ目の機器が今鳴らしている所を、少し後ろから追いかけて読む
struct Follower {
    shared: Arc<Shared>,
    link: Arc<Link>,
    table: Arc<Table>,
    rate: f64,
    /// 読む位置（1 つ目の機器のフレームの番号。小数）
    pos: f64,
    /// 追いかける先との差（秒。なめらかにしたもの）
    lag: f64,
    skip: u64,
    fresh: bool,
    ready: bool,
    volume: f32,
    /// 音が飛ぶ所の段を、なめらかに消していく分
    step: [f32; 2],
    last: [f32; 2],
}

impl Follower {
    fn new(shared: Arc<Shared>, rate: u32) -> Follower {
        let (link, table) = {
            let s = shared.source.lock().unwrap();
            (s.link.clone(), s.table.clone())
        };
        Follower { volume: f32::from_bits(shared.volume.load(Relaxed)), shared, link, table, rate: rate as f64, pos: 0.0, lag: 0.0, skip: 0, fresh: true, ready: false, step: [0.0; 2], last: [0.0; 2] }
    }

    fn fill(&mut self, buf: &mut [f32], channels: usize) {
        if let Ok(s) = self.shared.source.try_lock()
            && !(Arc::ptr_eq(&s.link, &self.link) && Arc::ptr_eq(&s.table, &self.table))
        {
            (self.link, self.table, self.fresh) = (s.link.clone(), s.table.clone(), true);
        }
        let heard = self.link.follow();
        self.fill_at(buf, channels, heard);
    }

    /// `heard` は、1 つ目の機器で今聞こえているフレーム
    fn fill_at(&mut self, buf: &mut [f32], channels: usize, heard: f64) {
        let l = self.link.clone();
        let rate = l.rate as f64;
        let (tail, skip) = (l.tail.load(Acquire), l.skip.load(Acquire));
        // 曲の中を移ったとき・止めたとき（ここまでを捨てた）
        self.fresh |= skip != self.skip;
        self.skip = skip;
        let aim = heard.max(skip as f64) - BEHIND * rate;
        let e = (aim - self.pos) / rate;
        let mut jumped = self.fresh || !(-0.015..0.06).contains(&e);
        if jumped {
            (self.pos, self.lag, self.fresh) = (aim, 0.0, false);
        } else {
            self.lag += (e - self.lag) * (buf.len() / channels.max(1)) as f64 / self.rate * 2.0;
        }
        // 追いつくのは、ゆっくり（音の高さの違いは、多くて 1.7 セント）
        let ratio = rate / self.rate * (1.0 + (self.lag * 0.05).clamp(-0.001, 0.001));
        let half = self.table.taps as f64 / 2.0 + 1.0;
        let to = f32::from_bits(self.shared.volume.load(Relaxed));
        let cue = self.shared.cue.load(Relaxed);
        let (glide, fall) = ((200.0 / self.rate) as f32, 1.0 - (400.0 / self.rate) as f32);
        let mut top = [0f32; 2];
        for f in buf.chunks_exact_mut(channels.max(1)) {
            // まだ作っていない所・捨てた所は、無音
            let made = self.pos + half < tail as f64;
            let ready = made && self.pos - half >= skip as f64;
            self.volume += (to - self.volume) * glide;
            let mut out = if ready { l.read(self.pos, &self.table, cue).map(|v| v * self.volume) } else { [0.0; 2] };
            if jumped || ready != self.ready {
                self.step = [self.last[0] - out[0], self.last[1] - out[1]];
                (self.ready, jumped) = (ready, false);
            }
            for c in 0..2 {
                out[c] += self.step[c];
                self.step[c] *= fall;
                top[c] = top[c].max(out[c].abs());
            }
            self.last = out;
            if made {
                self.pos += ratio;
            }
            if channels == 1 {
                f[0] = (out[0] + out[1]) * 0.5;
            } else {
                f.fill(0.0);
                f[..2].copy_from_slice(&out);
            }
        }
        for (p, t) in self.shared.peak.iter().zip(top) {
            // 正の数だけなので、ビットのままで大きさを比べられる
            p.fetch_max(t.to_bits(), Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;
    use std::sync::atomic::Ordering::Release;

    fn follower(link: &Arc<Link>, rate: u32, cue: bool) -> Follower {
        let source = Mutex::new(Source { link: link.clone(), table: table(link.rate, rate) });
        Follower::new(Arc::new(Shared { source, volume: 1f32.to_bits().into(), cue: cue.into(), peak: Default::default() }), rate)
    }

    /// 1 つ目の機器の時計が速い・遅いときに、音が切れず、同じ所を鳴らし続けるか
    #[test]
    fn follows_a_clock_that_is_a_little_different() {
        for (rate, drift) in [(48000u32, 200e-6), (44100, -200e-6), (96000, 0.0)] {
            let link = Arc::new(Link::new(48000, 1.0));
            let mut f = follower(&link, rate, false);
            let (hz, mut made) = (997.0, 0u64);
            let (mut worst, mut far) = (0f64, 0f64);
            let chunk = rate as usize / 100;
            let mut buf = vec![0f32; chunk * 2];
            let mut old = [0f64; 2];
            for k in 0..6000u64 {
                // 本当の時刻。1 つ目の機器は、少し違う速さで進む
                let head = k as f64 * 0.01 * 48000.0 * (1.0 + drift);
                // 先に 12 ms 分だけ作ってある（いちばん短い設定）
                while (made as f64) < head + 576.0 {
                    let x: Vec<f64> = (0..64).map(|i| (TAU * hz * (made + i) as f64 / 48000.0).sin() * 0.5).collect();
                    let z = vec![0.0; 64];
                    link.push([&x, &x, &z, &z]);
                    made += 64;
                }
                link.head.store(head as u64, Release);
                f.fill_at(&mut buf, 2, head);
                let y: Vec<f64> = old.into_iter().chain(buf.iter().step_by(2).map(|v| *v as f64)).collect();
                old = [y[y.len() - 2], y[y.len() - 1]];
                if k < 200 {
                    continue;
                }
                // 前の続きから、なめらかにつながっている（正弦波なら、隣どうしの関係が決まっている）
                let w = TAU * hz / rate as f64;
                worst = y.windows(3).map(|y| (y[0] + y[2] - 2.0 * w.cos() * y[1]).abs()).fold(worst, f64::max);
                far = far.max((f.pos - head - chunk as f64 * 48000.0 / rate as f64 + BEHIND * 48000.0).abs() / 48000.0);
            }
            assert!(worst < 1e-3, "{rate}: 段がある {worst}");
            assert!(far < 0.008, "{rate}: 離れた {far} 秒");
        }
    }

    #[test]
    fn plays_the_master_and_only_adds_the_private_sound_when_asked() {
        for (cue, want) in [(false, 0.25), (true, 0.5)] {
            let link = Arc::new(Link::new(48000, 0.1));
            let mut f = follower(&link, 48000, cue);
            let mut buf = vec![1f32; 960];
            f.fill_at(&mut buf, 2, 0.0);
            assert!(buf.iter().all(|v| *v == 0.0), "作る前は無音");
            let one = vec![0.25; 9600];
            link.push([&one, &one, &one, &one]);
            for k in 0..10 {
                f.fill_at(&mut buf, 2, k as f64 * 480.0);
            }
            // 聞く音量 (0.1) は掛からない
            assert!((buf[958] - want).abs() < 1e-3 && (buf[959] - want).abs() < 1e-3, "{cue}: {}", buf[958]);
        }
    }

    /// 曲の中を移ったら、前の所の残りを鳴らさずに、新しい所へ
    #[test]
    fn jumps_when_the_song_position_moves() {
        let link = Arc::new(Link::new(48000, 1.0));
        let mut f = follower(&link, 48000, false);
        let z = vec![0.0; 4800];
        link.push([&vec![0.5; 4800], &vec![0.5; 4800], &z, &z]);
        let mut buf = vec![0f32; 960];
        for k in 0..5 {
            f.fill_at(&mut buf, 2, k as f64 * 480.0);
        }
        assert!((buf[958] - 0.5).abs() < 0.01);
        // 残りを捨てて、違う音を作る
        link.skip.store(4800, Release);
        link.push([&vec![-0.5; 4800], &vec![-0.5; 4800], &z, &z]);
        let mut all = Vec::new();
        for k in 0..6 {
            f.fill_at(&mut buf, 2, 4800.0 + k as f64 * 480.0);
            all.extend(buf.iter().step_by(2).copied());
        }
        assert!((all[all.len() - 1] + 0.5).abs() < 0.01, "{}", all[all.len() - 1]);
        // 段がない
        assert!(all.windows(2).all(|w| (w[0] - w[1]).abs() < 0.02));
    }

    /// 本当の機器を開いて、無音を流す（`--ignored` を付けたときだけ）
    #[test]
    #[ignore]
    fn sends_silence_to_each_device() {
        for d in output::list_devices() {
            let link = Arc::new(Link::new(48000, 1.0));
            let mut s = Second::new(Set { on: true, device: d.id.clone(), ..Default::default() }, link.clone());
            let z = vec![0.0; 48];
            let t = Instant::now();
            let mut made = 0;
            while t.elapsed().as_secs_f64() < 0.5 {
                while made < (t.elapsed().as_secs_f64() * 48000.0) as u64 + 2400 {
                    link.push([&z, &z, &z, &z]);
                    made += 48;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            s.tick();
            println!("{} : {} / {:?}", d.name, s.running(), s.state());
            assert_eq!(s.peak(), [0.0; 2]);
        }
    }

    /// 仮想オーディオデバイス（CABLE Input → CABLE Output）を通して、途切れずに届くか（`--ignored` を付けたときだけ）
    #[test]
    #[ignore]
    fn goes_through_a_virtual_cable() {
        use lemonteavideo_playback::input::{self, Input, Want};
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.starts_with(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(input::list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        let got: Arc<Mutex<Vec<f32>>> = Arc::default();
        let g = got.clone();
        let i = Input::open(&from, Want::Shared, Box::new(move |p| g.lock().unwrap().extend(p.data.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))))).unwrap();
        let f = i.info.format;
        println!("受ける側: {}", f.label());
        assert!(f.float);
        // 1 つ目の機器の代わり: 200 ppm 速い時計
        let link = Arc::new(Link::new(48000, 0.0));
        let s = Second::new(Set { on: true, device: to, volume: 0.5, cue: false }, link.clone());
        let (t, mut made, hz) = (Instant::now(), 0u64, 997.0);
        while t.elapsed().as_secs_f64() < 4.0 {
            let head = (t.elapsed().as_secs_f64() * 48000.0 * 1.0002) as u64;
            while made < head + 2400 {
                let x: Vec<f64> = (0..48).map(|i| (TAU * hz * (made + i) as f64 / 48000.0).sin() * 0.2).collect();
                link.push([&x, &x, &vec![0.0; 48], &vec![0.0; 48]]);
                made += 48;
            }
            link.at(head);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        drop(s);
        drop(i);
        let x: Vec<f64> = got.lock().unwrap().iter().step_by(f.channels as usize).map(|v| *v as f64).collect();
        // 真ん中の 2 秒: 大きさと、正弦波からの外れ
        let y = &x[x.len() - f.rate as usize * 3..][..f.rate as usize * 2];
        let w = TAU * hz * 1.0002 / f.rate as f64;
        let top = y.iter().fold(0f64, |m, v| m.max(v.abs()));
        let off = y.windows(3).map(|y| (y[0] + y[2] - 2.0 * w.cos() * y[1]).abs()).fold(0f64, f64::max);
        println!("山 {top:.4} / 外れ {off:.6}");
        assert!((top - 0.1).abs() < 0.002, "{top}");
        assert!(off < 1e-3, "途切れ: {off}");
    }

    #[test]
    fn settings_come_back() {
        let s = Set { on: true, device: "{0.0.0}.x".into(), volume: 0.5, cue: true };
        assert_eq!(Set::from_json(&s.to_json()), s);
        assert_eq!(Set::from_json(&serde_json::Value::Null), Set::default());
    }
}

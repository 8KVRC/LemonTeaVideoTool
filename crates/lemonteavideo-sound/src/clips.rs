//! 何本もの録音（1 文ずつのファイルなど）を、まとめてそろえるための調べ: 声のある所と、音の大きさ。
//!
//! 声のある所は、10 ミリ秒ごとの大きさから決める。キーを押す音のような、声と離れた短い物音は、声に数えない（前後の無音にも残さない）。

use crate::Result;
use lemonteavideo_song::place::Cut;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// 1 秒の区切りの数
pub const BINS: f64 = 100.0;

/// 区切りの番号の範囲
pub type Run = (usize, usize);

/// `limit` より大きい所を、声と、声から離れた短い物音に分ける。`list` は 1/100 秒ごとの大きさ
pub fn runs(list: &[f32], limit: f32) -> (Vec<Run>, Vec<Run>) {
    let mut v: Vec<Run> = Vec::new();
    for (i, _) in list.iter().enumerate().filter(|(_, x)| **x >= limit) {
        match v.last_mut() {
            Some(r) if i <= r.1 + 5 => r.1 = i + 1,
            _ => v.push((i, i + 1)),
        }
    }
    let short = |i: usize| v[i].1 - v[i].0 < 7;
    let far = |i: usize| (i == 0 || v[i].0 - v[i - 1].1 >= 12) && (i + 1 == v.len() || v[i + 1].0 - v[i].1 >= 12);
    let (noise, voice): (Vec<usize>, Vec<usize>) = (0..v.len()).partition(|i| short(*i) && far(*i));
    let pick = |l: Vec<usize>| l.into_iter().map(|i| v[i]).collect();
    (pick(voice), pick(noise))
}

/// 静かな所の大きさ（小さい方から 1 割の所）と、いちばん大きい所
pub fn levels(list: &[f32]) -> (f32, f32) {
    let mut v = list.to_vec();
    v.sort_by(f32::total_cmp);
    (v.get(v.len() / 10).copied().unwrap_or(0.0), v.last().copied().unwrap_or(0.0))
}

/// 聞いて分かったこと（秒）
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    /// 声の始まりと終わり
    pub voice: Option<(f64, f64)>,
    /// 声の前と後ろの、短い物音
    pub noises: Vec<(f64, f64)>,
}

/// 音を少しずつ聞いて、声のある所を探す（長い録音でも、メモリーに全部は置かない）
struct Ear {
    rate: u32,
    frames: u64,
    list: Vec<f32>,
}

impl Ear {
    /// `x` は、チャンネルを交互に並べたもの
    fn feed(&mut self, x: &[f32], channels: usize) {
        for f in x.chunks_exact(channels) {
            let k = (self.frames as f64 / self.rate as f64 * BINS) as usize;
            if k >= self.list.len() {
                self.list.resize(k + 1, 0.0);
            }
            self.list[k] = f.iter().fold(self.list[k], |m, v| m.max(v.abs()));
            self.frames += 1;
        }
    }

    fn heard(&self) -> Heard {
        let (floor, top) = levels(&self.list);
        // 声がなければ、いちばん大きい所も静かで、静かな所との差も小さい（部屋の雑音だけの、録り損ねなど）
        if top < 1e-4 || top < 0.03 && top < floor * 4.0 {
            return Heard::default();
        }
        // 小さい子音や、息に消える語尾も声に入るように、低めに
        let (voice, noise) = runs(&self.list, (top * 0.01).max(floor * 2.5).min(top * 0.5));
        let secs = |r: &Run| (r.0 as f64 / BINS, r.1 as f64 / BINS);
        Heard { voice: voice.first().zip(voice.last()).map(|(a, b)| (secs(a).0, secs(b).1.min(self.frames as f64 / self.rate as f64))), noises: noise.iter().map(secs).collect() }
    }
}

/// 声の前後が、ちょうど `around` 秒になる切り取り方。足りない分と、物音のある所は、無音を足す
pub fn trim(h: &Heard, long: f64, around: [f64; 2]) -> Cut {
    /// 物音の余韻も入れない長さ（秒）
    const CLEAR: f64 = 0.03;
    let Some((a, b)) = h.voice else { return Cut::whole(long) };
    let head = h.noises.iter().filter(|n| n.1 <= a).map(|n| n.1 + CLEAR).fold(0.0, f64::max).min(a);
    let tail = h.noises.iter().filter(|n| n.0 >= b).map(|n| n.0 - CLEAR).fold(long, f64::min).max(b);
    let (from, to) = ((a - around[0]).max(head), (b + around[1]).min(tail));
    Cut { from, secs: to - from, gain_db: 0.0, fade: 0.005, pad: [around[0] - (a - from), around[1] - (to - b)].map(|v| if v < 1e-9 { 0.0 } else { v }) }
}

/// 音量をそろえるときに、いちばん大きい所をここまでにする（dBTP）
pub const CEILING: f64 = -1.0;

/// ラウドネスを測る
pub struct Meter {
    m: Option<ebur128::EbuR128>,
    /// 頭の 0.4 秒（チャンネルごと）
    head: Vec<Vec<f64>>,
}

impl Meter {
    pub fn new(channels: u32, rate: u32) -> Meter {
        use ebur128::Mode;
        Meter { m: ebur128::EbuR128::new(channels, rate, Mode::I | Mode::TRUE_PEAK).ok(), head: vec![Vec::new(); channels as usize] }
    }

    pub fn feed(&mut self, x: &[&[f64]]) {
        if let Some(m) = &mut self.m {
            m.add_frames_planar_f64(x).ok();
            let most = m.rate() as usize * 2 / 5;
            for (h, x) in self.head.iter_mut().zip(x) {
                h.extend(&x[..x.len().min(most - h.len())]);
            }
        }
    }

    /// 測った大きさ: ラウドネス（LUFS）と、いちばん大きい所（dBTP）。小さすぎて測れなければ None
    pub fn loud(&mut self) -> Option<(f64, f64)> {
        let m = self.m.as_mut()?;
        // 0.4 秒より短いものは、そのままでは測れないので、くり返して測る
        if m.loudness_global().is_ok_and(|v| !v.is_finite()) && !self.head[0].is_empty() {
            let x: Vec<&[f64]> = self.head.iter().map(|h| &h[..]).collect();
            for _ in 0..(m.rate() as usize).div_ceil(x[0].len()) {
                m.add_frames_planar_f64(&x).ok();
            }
        }
        let now = m.loudness_global().ok().filter(|v| v.is_finite())?;
        let top = (0..self.head.len() as u32).filter_map(|c| m.true_peak(c).ok()).fold(0.0, f64::max);
        Some((now, 20.0 * top.max(1e-9).log10()))
    }

    /// `lufs` にするための音量（dB）と、いちばん大きい所が `CEILING` を超える・小さすぎて測れないなどで、そこまでそろえられなかったか
    pub fn gain(&mut self, lufs: f64) -> (f64, bool) {
        let Some((now, top)) = self.loud() else { return (0.0, true) };
        // クリップの音量の上限も超えない
        let most = (CEILING - top).min(crate::level::MOST);
        (((lufs - now).min(most) * 100.0).floor() / 100.0, lufs - now > most + 0.05)
    }
}

/// そろえ方（None のものは、そのまま）
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Want {
    /// 声の前と後ろの、無音の長さ（秒）
    pub around: Option<[f64; 2]>,
    /// ラウドネス（LUFS）
    pub lufs: Option<f64>,
}

/// 調べた結果
#[derive(Clone, Debug, PartialEq)]
pub struct Studied {
    pub cut: Cut,
    /// 声が見つからなかった
    pub silent: bool,
    /// 音量を、決めた大きさにできなかった
    pub limited: bool,
}

/// ファイルを読んで、切り取る所と音量を決める
pub fn study(path: &Path, channels: u32, rate: u32, want: Want, stop: &AtomicBool) -> Result<Studied> {
    if want == Want::default() {
        let secs = lemonteavideo_media::probe::probe(path).map_err(|e| e.to_string())?.duration.as_f64();
        return Ok(Studied { cut: Cut::whole(secs), silent: false, limited: false });
    }
    let mut ear = Ear { rate, frames: 0, list: Vec::new() };
    read(path, channels, rate, stop, &mut |x, n| ear.feed(x, n))?;
    let (h, long) = (ear.heard(), ear.frames as f64 / rate as f64);
    let mut s = Studied { cut: want.around.map_or_else(|| Cut::whole(long), |a| trim(&h, long, a)), silent: h.voice.is_none(), limited: false };
    if let Some(l) = want.lufs.filter(|_| !s.silent) {
        let (a, b) = ((s.cut.from * rate as f64).round() as u64, ((s.cut.from + s.cut.secs) * rate as f64).round() as u64);
        let ch = if channels == 1 { 1 } else { 2 };
        let (mut m, mut at) = (Meter::new(ch as u32, rate), 0u64);
        read(path, channels, rate, stop, &mut |x, n| {
            let len = (x.len() / n) as u64;
            let (i, k) = (a.clamp(at, at + len) - at, b.clamp(at, at + len) - at);
            let part = &x[i as usize * n..k as usize * n];
            let v: Vec<Vec<f64>> = (0..n).map(|c| part.iter().skip(c).step_by(n).map(|v| *v as f64).collect()).collect();
            if k > i {
                m.feed(&v.iter().map(|v| &v[..]).collect::<Vec<_>>());
            }
            at += len;
        })?;
        (s.cut.gain_db, s.limited) = m.gain(l);
    }
    Ok(s)
}

/// ファイルを 1 秒ずつ読んで渡す（チャンネルを交互に並べたものと、その数。3 つより多いチャンネルは、ステレオにまとめる）
fn read(path: &Path, channels: u32, rate: u32, stop: &AtomicBool, f: &mut dyn FnMut(&[f32], usize)) -> Result<()> {
    let n = if channels == 1 { 1 } else { 2 };
    let mut r = lemonteavideo_media::audio_reader::AudioReader::<f32>::open_as(path, None, rate, n).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    while !r.ended() {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        buf.clear();
        r.read_some(rate as usize, &mut buf).map_err(|e| e.to_string())?;
        buf.iter_mut().filter(|v| !v.is_finite()).for_each(|v| *v = 0.0);
        f(&buf[..buf.len() / n * n], n);
    }
    r.read_error().map_or(Ok(()), |e| Err(e.to_string()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 全部を一度に聞く
    pub(crate) fn listen(x: &[f32], rate: u32) -> Heard {
        let mut e = Ear { rate, frames: 0, list: Vec::new() };
        e.feed(x, 1);
        e.heard()
    }

    /// (秒, 大きさ) の並びの音。小さい音は雑音、大きい音は 220 Hz
    pub(crate) fn sound(list: &[(f64, f64)], rate: u32) -> Vec<f32> {
        let (mut v, mut r) = (Vec::new(), 1u32);
        for (secs, amp) in list {
            for _ in 0..(secs * rate as f64).round() as usize {
                r = r.wrapping_mul(1664525).wrapping_add(1013904223);
                let x = if *amp < 0.01 { (r >> 16) as f64 / 32768.0 - 1.0 } else { (v.len() as f64 / rate as f64 * 220.0 * std::f64::consts::TAU).sin() };
                v.push((x * amp) as f32);
            }
        }
        v
    }

    #[test]
    fn silence_is_made_even() {
        let hear = |list: &[(f64, f64)]| {
            let x = sound(list, 48000);
            let long = x.len() as f64 / 48000.0;
            (listen(&x, 48000), long)
        };
        let near = |a: f64, b: f64| (a - b).abs() < 0.011;
        // 長い無音は切る
        let (h, long) = hear(&[(0.8, 0.0005), (1.5, 0.3), (1.0, 0.0005)]);
        let c = trim(&h, long, [0.3, 0.4]);
        assert!(near(c.from, 0.5) && near(c.secs, 2.2) && c.pad == [0.0; 2], "{c:?}");
        // 足りない分は、無音を足す
        let (h, long) = hear(&[(0.1, 0.0005), (1.5, 0.3), (0.25, 0.0005)]);
        let c = trim(&h, long, [0.3, 0.4]);
        assert!(c.from == 0.0 && near(c.secs, 1.85) && near(c.pad[0], 0.2) && near(c.pad[1], 0.15), "{c:?}");
        // キーを押す音は、無音の中に残さない。文の途中の間は、そのまま
        let (h, long) = hear(&[(0.15, 0.0005), (0.03, 0.05), (0.2, 0.0005), (0.8, 0.3), (0.5, 0.0005), (0.6, 0.2), (0.2, 0.0005), (0.04, 0.08), (0.1, 0.0005)]);
        assert_eq!(h.noises.len(), 2);
        let c = trim(&h, long, [0.3, 0.3]);
        assert!(c.from > 0.2 && c.from < 0.23 && near(c.from + c.secs, 2.45) && near(c.pad[0], 0.13) && near(c.pad[1], 0.13), "{c:?}");
        let total = c.pad[0] + c.secs + c.pad[1];
        assert!(near(total, 0.3 + 1.9 + 0.3), "{total}");
        // 小さい音の語尾も、声に入る
        let (h, _) = hear(&[(0.5, 0.0003), (0.8, 0.3), (0.2, 0.006), (0.5, 0.0003)]);
        assert!(near(h.voice.unwrap().1, 1.5), "{h:?}");
        // 部屋の雑音だけの録り損ねを、声と間違えない。雑音の中でも、声があれば分かる
        assert_eq!(hear(&[(2.0, 0.002)]).0, Heard::default());
        let (h, _) = hear(&[(0.5, 0.004), (1.0, 0.03), (0.5, 0.004)]);
        assert!(h.voice.is_some_and(|v| near(v.0, 0.5) && near(v.1, 1.5)), "{h:?}");
        // 間のない、ずっと大きい声も
        assert!(hear(&[(1.0, 0.2)]).0.voice.is_some());
        // 何も入っていないものは、そのまま
        let (h, long) = hear(&[(1.0, 0.0)]);
        assert_eq!(trim(&h, long, [0.3, 0.3]), Cut::whole(1.0));
    }

    #[test]
    fn loudness_is_made_even_without_clipping() {
        let measure = |x: &[f64]| { let mut m = Meter::new(1, 48000); m.feed(&[x]); m };
        let tone = |amp: f64| -> Vec<f64> { sound(&[(2.0, amp)], 48000).iter().map(|v| *v as f64).collect() };
        let (a, b) = (measure(&tone(0.05)).gain(-23.0), measure(&tone(0.2)).gain(-23.0));
        assert!((a.0 - b.0 - 12.04).abs() < 0.05 && !a.1 && !b.1, "{a:?} {b:?}");
        // 掛けると、その大きさになる
        let k = 10f64.powf(a.0 / 20.0);
        let x: Vec<f64> = tone(0.05).iter().map(|v| v * k).collect();
        assert!(measure(&x).gain(-23.0).0.abs() < 0.05);
        // 一瞬だけ大きい音があると、そこが -1 dB を超えないところまで
        let mut x = tone(0.01);
        x[48000] = 0.5;
        let (g, limited) = measure(&x).gain(-14.0);
        assert!(limited && g < 5.1, "{g}");
        assert_eq!(measure(&[0.0; 48000]).gain(-23.0), (0.0, true));
        // 0.4 秒より短くても、そろう
        let (g, limited) = measure(&tone(0.05)[..48000 / 4]).gain(-23.0);
        assert!(!limited && (g - a.0).abs() < 0.5, "{g} {a:?}");
        // どんなに小さくても、クリップの音量の上限まで
        assert_eq!(measure(&tone(0.0007)).gain(-14.0), (48.0, true));
    }
}

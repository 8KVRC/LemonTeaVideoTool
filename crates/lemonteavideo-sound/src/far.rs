//! 大きい曲のための波形: 全部をメモリーに置かずに、鳴らす所だけをファイルから読む。
//!
//! - 元のファイルが、そのまま読める WAV（曲と同じサンプリングレートの、整数か float）なら、そのファイルから読む
//! - それ以外は、1 度だけデコードして一時ファイルに置き、そこから読む（一時ファイルは、閉じると消える）
//! - 次に要る所は、別のスレッドが先に読んでおく。間に合わなければ、その場で読む
//!
//! 読める値は、`Pcm::load` で全部読んだときと同じ。どちらを使うかは `bank` が決める（曲が小さい間は、全部をメモリーに置く）。

use crate::pcm::{Data, Pcm, real};
use crate::{Float, Result};
use lemonteavideo_media::audio_reader::AudioReader;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

/// 1 度に読む長さ（フレーム。48 kHz で 2.7 秒）。ハードディスクでも、100 本を並べて読めるくらいに長く
const CHUNK: i64 = 1 << 17;
/// 1 つのファイルから読んだものを、残しておく数と時間
const KEEP: usize = 8;
const LIFE: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sample {
    S16,
    S24,
    S32,
    F32,
    F64,
}

impl Sample {
    fn bytes(self) -> usize {
        match self {
            Sample::S16 => 2,
            Sample::S24 => 3,
            Sample::S32 | Sample::F32 => 4,
            Sample::F64 => 8,
        }
    }
}

/// ファイルの中の、音の置かれ方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    rate: u32,
    start: u64,
    frames: i64,
    channels: usize,
    sample: Sample,
}

#[derive(Default)]
struct Near {
    list: Vec<(i64, Arc<Data>, Instant)>,
    /// 先に読むように頼んだもの
    asked: Vec<i64>,
}

pub struct Far {
    me: Weak<Far>,
    file: File,
    /// 開いたときの大きさと更新日時（一時ファイルなら None）
    stamp: Option<(u64, SystemTime)>,
    layout: Layout,
    /// 64-bit float で持つ
    wide: bool,
    near: Mutex<Near>,
    stale: AtomicBool,
}

impl std::fmt::Debug for Far {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Far({:?})", self.layout)
    }
}

impl Far {
    fn new(file: File, stamp: Option<(u64, SystemTime)>, layout: Layout, wide: bool) -> Arc<Far> {
        Arc::new_cyclic(|me| Far { me: me.clone(), file, stamp, layout, wide, near: Default::default(), stale: false.into() })
    }

    /// 元のファイルから、そのまま読めるなら（`channels` は、曲での数。1 か 2）
    pub fn direct(path: &Path, stream: Option<u32>, channels: usize, rate: u32, wide: bool) -> Option<Arc<Far>> {
        let mut file = File::open(path).ok()?;
        let layout = wav(&mut file)?;
        if stream.is_some_and(|s| s != 0) || layout.rate != rate || layout.channels > channels || layout.frames < CHUNK * 2 {
            return None;
        }
        let m = file.metadata().ok()?;
        let wide = wide && matches!(layout.sample, Sample::S32 | Sample::F64);
        Some(Far::new(file, Some((m.len(), m.modified().ok()?)), layout, wide))
    }

    /// デコードして、一時ファイルに置く
    pub fn spool(path: &Path, stream: Option<usize>, channels: usize, rate: u32, wide: bool, stop: &AtomicBool) -> Result<Arc<Far>> {
        let (file, frames) = if wide { spill::<f64>(path, stream, channels, rate, stop)? } else { spill::<f32>(path, stream, channels, rate, stop)? };
        Ok(Far::new(file, None, Layout { rate, start: 0, frames, channels, sample: if wide { Sample::F64 } else { Sample::F32 } }, wide))
    }

    pub fn rate(&self) -> u32 {
        self.layout.rate
    }

    pub fn len(&self) -> i64 {
        self.layout.frames
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn channels(&self) -> usize {
        self.layout.channels
    }

    /// 全部をメモリーに置いたときの大きさ（バイト）
    pub fn whole_bytes(&self) -> u64 {
        self.layout.frames as u64 * self.layout.channels as u64 * if self.wide { 8 } else { 4 }
    }

    /// 開いたあとでファイルが書き換えられたか、読めなくなった（開き直すまで、無音になる）
    pub fn stale(&self) -> bool {
        self.stale.load(Ordering::Relaxed)
    }

    /// 開いたときと同じファイルか
    fn same(&self) -> bool {
        self.stamp.is_none_or(|(len, at)| self.file.metadata().is_ok_and(|m| m.len() == len && m.modified().is_ok_and(|t| t == at)))
    }

    /// `k` 番目の区切りを、ファイルから読む
    fn load(&self, k: i64) -> Data {
        let l = &self.layout;
        let n = (l.frames - k * CHUNK).clamp(0, CHUNK) as usize;
        let size = l.channels * l.sample.bytes();
        let mut b = vec![0u8; n * size];
        if self.stale() || !self.same() || os::read_at(&self.file, &mut b, l.start + k as u64 * CHUNK as u64 * size as u64).is_err() {
            self.stale.store(true, Ordering::Relaxed);
            b.fill(0);
        }
        if self.wide { Data::F64(planes(&b, l.channels, l.sample)) } else { Data::F32(planes(&b, l.channels, l.sample)) }
    }

    fn chunk(&self, k: i64) -> Arc<Data> {
        {
            let mut n = self.near.lock().unwrap();
            if let Some(x) = n.list.iter_mut().find(|x| x.0 == k) {
                x.2 = Instant::now();
                let d = x.1.clone();
                self.ask(&mut n, k + 1);
                return d;
            }
        }
        let d = self.fetch(k);
        self.ask(&mut self.near.lock().unwrap(), k + 1);
        d
    }

    /// 読んで、残しておく
    fn fetch(&self, k: i64) -> Arc<Data> {
        let d = Arc::new(self.load(k));
        let mut n = self.near.lock().unwrap();
        n.asked.retain(|a| *a != k);
        if let Some(x) = n.list.iter().find(|x| x.0 == k) {
            return x.1.clone();
        }
        n.list.push((k, d.clone(), Instant::now()));
        while n.list.len() > KEEP {
            let old = n.list.iter().enumerate().min_by_key(|x| x.1.2).map_or(0, |x| x.0);
            n.list.swap_remove(old);
        }
        trim(&mut n);
        d
    }

    /// 先に読んでおくように頼む
    fn ask(&self, n: &mut Near, k: i64) {
        if k * CHUNK < self.layout.frames && !n.asked.contains(&k) && !n.list.iter().any(|x| x.0 == k) && ahead().send((self.me.clone(), k)).is_ok() {
            n.asked.push(k);
        }
    }

    /// `at` から鳴らすので、用意しておく（待たない）
    pub fn hint(&self, at: i64) {
        let k = at.clamp(0, (self.layout.frames - 1).max(0)) / CHUNK;
        let mut n = self.near.lock().unwrap();
        self.ask(&mut n, k);
        self.ask(&mut n, k + 1);
    }

    /// しばらく使っていないものを捨てて、ファイルが変わっていないかを見る（ときどき呼ぶ）
    pub fn rest(&self) {
        if !self.same() {
            self.stale.store(true, Ordering::Relaxed);
        }
        trim(&mut self.near.lock().unwrap());
    }

    /// 位置 `at` から、チャンネル `ch` を読む。範囲の外は無音
    pub fn read<S: Float>(&self, ch: usize, at: i64, out: &mut [S]) {
        let mut i = 0usize;
        while i < out.len() {
            let p = at + i as i64;
            if p < 0 || p >= self.layout.frames {
                let n = if p < 0 { ((-p) as usize).min(out.len() - i) } else { out.len() - i };
                out[i..i + n].fill(S::ZERO);
                i += n;
                continue;
            }
            let (k, o) = (p / CHUNK, (p % CHUNK) as usize);
            let d = self.chunk(k);
            let n = (out.len() - i).min(((self.layout.frames - k * CHUNK).min(CHUNK)) as usize - o);
            let c = ch.min(self.layout.channels - 1);
            match &*d {
                Data::F32(d) => out[i..i + n].iter_mut().zip(&d[c][o..]).for_each(|(a, b)| *a = S::from_f64(*b as f64)),
                Data::F64(d) => out[i..i + n].iter_mut().zip(&d[c][o..]).for_each(|(a, b)| *a = S::from_f64(*b)),
                Data::Far(_) => unreachable!(),
            }
            i += n;
        }
    }

    /// 頭から順に、区切りごとに渡す（残しておかない）
    pub fn each(&self, mut f: impl FnMut(&Data)) {
        (0..(self.layout.frames + CHUNK - 1) / CHUNK).for_each(|k| f(&self.load(k)));
    }

    /// 全部をメモリーに置いたもの
    pub fn whole(&self) -> Pcm {
        let n = self.layout.frames as usize;
        let ch = self.layout.channels;
        let (mut a, mut b): (Vec<Vec<f32>>, Vec<Vec<f64>>) = if self.wide { (vec![], vec![Vec::with_capacity(n); ch]) } else { (vec![Vec::with_capacity(n); ch], vec![]) };
        self.each(|d| match d {
            Data::F32(d) => a.iter_mut().zip(d).for_each(|(a, d)| a.extend_from_slice(d)),
            Data::F64(d) => b.iter_mut().zip(d).for_each(|(b, d)| b.extend_from_slice(d)),
            Data::Far(_) => unreachable!(),
        });
        Pcm { rate: self.layout.rate, data: if self.wide { Data::F64(b) } else { Data::F32(a) } }
    }
}

fn trim(n: &mut Near) {
    let now = Instant::now();
    n.list.retain(|x| now.duration_since(x.2) < LIFE);
}

/// 先に読むスレッド
fn ahead() -> &'static Sender<(Weak<Far>, i64)> {
    static TX: OnceLock<Sender<(Weak<Far>, i64)>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = channel::<(Weak<Far>, i64)>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..3 {
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("sound-reader-{i}"))
                .spawn(move || {
                    loop {
                        let Ok((far, k)) = rx.lock().unwrap().recv() else { return };
                        if let Some(f) = far.upgrade() {
                            f.fetch(k);
                        }
                    }
                })
                .ok();
        }
        tx
    })
}

/// バイトの並びを、チャンネルごとに。値は FFmpeg の変換と同じ（整数は、-1〜1 に）
fn planes<T: Float>(b: &[u8], channels: usize, sample: Sample) -> Vec<Vec<T>> {
    let w = sample.bytes();
    (0..channels)
        .map(|c| {
            let s = b.chunks_exact(w * channels).map(|f| &f[c * w..]);
            match sample {
                Sample::S16 => s.map(|s| T::from_f64(i16::from_le_bytes([s[0], s[1]]) as f64 / 32768.0)).collect(),
                Sample::S24 => s.map(|s| T::from_f64(i32::from_le_bytes([0, s[0], s[1], s[2]]) as f64 / 2147483648.0)).collect(),
                Sample::S32 => s.map(|s| T::from_f64(i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64 / 2147483648.0)).collect(),
                Sample::F32 => s.map(|s| real(T::from_f64(f32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64))).collect(),
                Sample::F64 => s.map(|s| real(T::from_f64(f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])))).collect(),
            }
        })
        .collect()
}

/// WAV（RF64 も）の頭を読む。そのまま読めない形なら None
fn wav(f: &mut File) -> Option<Layout> {
    let end = f.metadata().ok()?.len();
    let mut h = [0u8; 12];
    f.read_exact(&mut h).ok()?;
    if !matches!(&h[..4], b"RIFF" | b"RF64" | b"BW64") || &h[8..] != b"WAVE" {
        return None;
    }
    let u16s = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let (mut at, mut long, mut fmt) = (12u64, None, None);
    loop {
        let mut c = [0u8; 8];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut c).ok()?;
        let size = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        match &c[..4] {
            b"ds64" => {
                let mut b = [0u8; 16];
                f.read_exact(&mut b).ok()?;
                long = Some(u64::from_le_bytes(b[8..].try_into().ok()?));
            }
            b"fmt " => {
                let mut b = vec![0u8; (size as usize).min(64)];
                f.read_exact(&mut b).ok()?;
                if b.len() < 16 {
                    return None;
                }
                let tag = match u16s(&b, 0) {
                    0xfffe if b.len() >= 26 => u16s(&b, 24),
                    t => t,
                };
                let sample = match (tag, u16s(&b, 14)) {
                    (1, 16) => Sample::S16,
                    (1, 24) => Sample::S24,
                    (1, 32) => Sample::S32,
                    (3, 32) => Sample::F32,
                    (3, 64) => Sample::F64,
                    _ => return None,
                };
                let (channels, rate) = (u16s(&b, 2) as usize, u32::from_le_bytes([b[4], b[5], b[6], b[7]]));
                if !(1..=2).contains(&channels) || u16s(&b, 12) as usize != channels * sample.bytes() {
                    return None;
                }
                fmt = Some((rate, channels, sample));
            }
            b"data" => {
                let (rate, channels, sample) = fmt?;
                let start = at + 8;
                let size = if size == u32::MAX { long? } else { size as u64 }.min(end.saturating_sub(start));
                let frames = (size / (channels * sample.bytes()) as u64) as i64;
                return (frames > 0).then_some(Layout { rate, start, frames, channels, sample });
            }
            _ => {}
        }
        // 次のかたまりは、偶数の所から
        at += 8 + size as u64 + (size & 1) as u64;
        if size == u32::MAX || at >= end {
            return None;
        }
    }
}

/// デコードしながら、一時ファイルに書く（ファイルと、フレーム数）
fn spill<T: crate::pcm::Plane>(path: &Path, stream: Option<usize>, channels: usize, rate: u32, stop: &AtomicBool) -> Result<(File, i64)> {
    static N: AtomicU64 = AtomicU64::new(0);
    // 落ちて残っても、動画編集の起動のときに片付く名前（`temp_clean`）
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let to: PathBuf = std::env::temp_dir().join(format!("lemonteavideo-audio-{}-{nanos}-{}.f32", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let why = |e: std::io::Error| tf!("{} に書けません: {e}", to.display());
    let mut r = AudioReader::<T>::open_as(path, stream, rate, channels).map_err(|e| e.to_string())?;
    let mut w = std::io::BufWriter::with_capacity(1 << 20, os::temp(&to).map_err(why)?);
    let (mut buf, mut bytes, mut frames) = (Vec::new(), Vec::new(), 0i64);
    while !r.ended() {
        if stop.load(Ordering::Relaxed) {
            return Err(tr!("中止しました").into());
        }
        buf.clear();
        r.read_some(rate as usize, &mut buf).map_err(|e| e.to_string())?;
        bytes.clear();
        T::bytes(&buf, &mut bytes);
        w.write_all(&bytes).map_err(why)?;
        frames += (buf.len() / channels) as i64;
    }
    if let Some(e) = r.read_error() {
        return Err(e.to_string());
    }
    Ok((w.into_inner().map_err(|e| why(e.into_error()))?, frames))
}

/// OS に頼る所
mod os {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    /// `at` から、`b` がいっぱいになるまで読む（何本ものスレッドから、同時に呼べる）
    #[cfg(windows)]
    pub fn read_at(f: &File, mut b: &mut [u8], mut at: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !b.is_empty() {
            match f.seek_read(b, at)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => (b, at) = (&mut b[n..], at + n as u64),
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn read_at(f: &File, b: &mut [u8], at: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(f, b, at)
    }

    /// 閉じると消える一時ファイル
    #[cfg(windows)]
    pub fn temp(p: &Path) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        const READ_WRITE_DELETE: u32 = 0x8000_0000 | 0x4000_0000 | 0x0001_0000;
        const TEMPORARY: u32 = 0x100;
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        std::fs::OpenOptions::new().read(true).write(true).create_new(true).access_mode(READ_WRITE_DELETE).attributes(TEMPORARY).custom_flags(DELETE_ON_CLOSE).open(p)
    }

    #[cfg(unix)]
    pub fn temp(p: &Path) -> io::Result<File> {
        let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(p)?;
        std::fs::remove_file(p)?;
        Ok(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_media::wav_file::WavFile;

    fn noise(n: usize) -> Vec<f64> {
        let mut s = 5u32;
        (0..n).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); (s >> 8) as f64 / (1 << 24) as f64 * 1.9 - 0.95 }).collect()
    }

    fn file(dir: &Path, name: &str, channels: u16, bits: u16, float: bool, n: usize) -> PathBuf {
        let p = dir.join(name);
        let _ = std::fs::remove_file(&p);
        let mut w = WavFile::create(&p, 48000, channels, bits, float).unwrap();
        let b: Vec<u8> = noise(n * channels as usize).iter().flat_map(|v| match (bits, float) {
            (16, _) => ((v * 32767.0) as i16).to_le_bytes().to_vec(),
            (24, _) => ((v * 8388607.0) as i32).to_le_bytes()[..3].to_vec(),
            (32, false) => ((v * 2147483647.0) as i32).to_le_bytes().to_vec(),
            (32, true) => (*v as f32).to_le_bytes().to_vec(),
            _ => v.to_le_bytes().to_vec(),
        }).collect();
        w.write(&b).unwrap();
        w.finish().unwrap();
        p
    }

    /// 全部読んだときと、1 サンプルも違わない（区切りをまたぐ所・範囲の外も）
    #[test]
    fn far_reads_the_same_samples_as_the_whole_file() {
        let dir = std::env::temp_dir().join(format!("ltv-far-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let n = CHUNK as usize * 2 + 12345;
        let stop = AtomicBool::new(false);
        for (channels, bits, float) in [(1u16, 16u16, false), (2, 24, false), (2, 32, false), (1, 32, true), (2, 64, true)] {
            for wide in [false, true] {
                let p = file(&dir, "a.wav", channels, bits, float, n);
                let ch = channels as usize;
                let all = if wide { Pcm::load::<f64>(&p, None, ch as u32, 48000, &stop, &mut |_| {}) } else { Pcm::load::<f32>(&p, None, ch as u32, 48000, &stop, &mut |_| {}) }.unwrap();
                let far = Far::direct(&p, None, ch, 48000, wide).unwrap();
                let spool = Far::spool(&p, None, ch, 48000, wide, &stop).unwrap();
                assert_eq!((far.len(), spool.len(), all.len()), (n as i64, n as i64, n as i64));
                for far in [far, spool] {
                    for at in [-100, 0, CHUNK - 300, CHUNK * 2 - 1, n as i64 - 200, n as i64 + 5] {
                        for c in 0..2 {
                            let (mut a, mut b) = (vec![0f64; 700], vec![0f64; 700]);
                            all.read(c, at, &mut a);
                            far.read(c, at, &mut b);
                            assert!(a == b, "{bits} {float} {wide} {at} {c}");
                        }
                    }
                    let w = far.whole();
                    assert!((w.len(), w.channels(), w.bytes() as u64) == (all.len(), all.channels(), far.whole_bytes()));
                }
            }
        }
        // 使えないもの: サンプリングレートが違う・短い
        let p = file(&dir, "b.wav", 1, 16, false, 1000);
        assert!(Far::direct(&p, None, 1, 48000, false).is_none());
        let p = file(&dir, "a.wav", 1, 16, false, n);
        assert!(Far::direct(&p, None, 1, 44100, false).is_none());
        // 開いている間に書き換えられたら、違う音を鳴らさずに、知らせる
        let far = Far::direct(&p, None, 1, 48000, false).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let other = file(&dir, "c.wav", 2, 24, false, n);
        std::fs::write(&p, std::fs::read(other).unwrap()).unwrap();
        let mut x = vec![1f64; 100];
        far.read(0, CHUNK + 5, &mut x);
        assert!(x.iter().all(|v| *v == 0.0) && far.stale());
        std::fs::remove_dir_all(&dir).unwrap();
        // 一時ファイルは残らない
        let mine = format!("lemonteavideo-audio-{}-", std::process::id());
        assert!(!std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(&mine)));
    }
}

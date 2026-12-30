//! 録音の保存先: WAV・AIFF・WavPack・FLAC のファイルに、届いた音を順に足していく。
//!
//! - WAV と AIFF は自分で書き、ときどき頭の長さの欄を直す（途中で落ちても、そこまでは読める）
//! - WavPack と FLAC は ffmpeg に渡す。この exe が途中で落ちると、ffmpeg は、届いた所までのファイルにして終わる
//! - 音は 1 ビットも変えない。FLAC だけは 24-bit の整数までなので、32-bit の音は 24-bit に丸める
//! - AIFF は 4 GB までしか持てないので、超える前に、続きを次のファイルに書く

use crate::encoders::ffmpeg_cmd;
use crate::wav_file::WavFile;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};

/// ファイルの種類
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Wav,
    Aiff,
    Wavpack,
    Flac,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Wav, Kind::Aiff, Kind::Wavpack, Kind::Flac];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Wav => "WAV",
            Kind::Aiff => "AIFF",
            Kind::Wavpack => "WavPack",
            Kind::Flac => "FLAC",
        }
    }

    /// 拡張子（設定に覚えるときの名前にも使う）
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Wav => "wav",
            Kind::Aiff => "aiff",
            Kind::Wavpack => "wv",
            Kind::Flac => "flac",
        }
    }

    pub fn of_ext(e: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.ext().eq_ignore_ascii_case(e))
    }

    /// 小さくする（できあがりの大きさは、録ってみないと分からない）
    pub fn packed(self) -> bool {
        matches!(self, Kind::Wavpack | Kind::Flac)
    }

    /// `bits`・`float` の音を、どの深さで書くか
    pub fn depth(self, bits: u16, float: bool) -> (u16, bool) {
        if self == Kind::Flac && bits > 24 { (24, false) } else { (bits, float) }
    }

    /// 録音で選べるか。FLAC は整数だけの形式なので、32-bit float の音には選べない（2026-12-30 の希望。24-bit の整数に丸めて書くことは
    /// できるが、届いた音のままにはならない）
    pub fn takes(self, float: bool) -> bool {
        !(float && self == Kind::Flac)
    }

    /// `float` の音を録るときの種類: 選べないものなら、同じように小さくする WavPack（32-bit float もそのまま入る）
    pub fn fit(self, float: bool) -> Kind {
        if self.takes(float) { self } else { Kind::Wavpack }
    }

    /// 入れられるチャンネルの数
    pub fn max_channels(self) -> u16 {
        if self == Kind::Flac { 8 } else { u16::MAX }
    }
}

/// 届く音の形（隙間なく詰めた、リトルエンディアン。`bits` は 16・24（3 バイト）・32）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub float: bool,
}

impl Shape {
    fn block(self) -> usize {
        self.channels as usize * self.bits as usize / 8
    }
}

enum To {
    Wav(WavFile),
    Aiff(AiffFile),
    Pipe(Pipe),
}

pub struct SoundFile {
    kind: Kind,
    shape: Shape,
    path: PathBuf,
    to: To,
    /// 書き終えた前のファイル（AIFF を分けたとき）
    done: Vec<(PathBuf, u64)>,
    /// 今のファイルに書いたフレーム数
    now: u64,
    buf: Vec<u8>,
    limit: u64,
}

impl SoundFile {
    /// 新しく作る（同じ名前のファイルがあれば、作らずに失敗する）
    pub fn create(kind: Kind, path: &Path, shape: Shape) -> io::Result<SoundFile> {
        Self::with_limit(kind, path, shape, AIFF_LIMIT)
    }

    fn with_limit(kind: Kind, path: &Path, shape: Shape, limit: u64) -> io::Result<SoundFile> {
        if shape.channels > kind.max_channels() {
            return Err(io::Error::other(tf!("{} に入れられるのは {} チャンネルまでです", kind.label(), kind.max_channels())));
        }
        let to = match kind {
            Kind::Wav => To::Wav(WavFile::create(path, shape.rate, shape.channels, shape.bits, shape.float)?),
            Kind::Aiff => To::Aiff(AiffFile::create(path, shape)?),
            _ => To::Pipe(Pipe::create(kind, path, shape)?),
        };
        Ok(SoundFile { kind, shape, path: path.to_path_buf(), to, done: Vec::new(), now: 0, buf: Vec::new(), limit })
    }

    /// 音を足す
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let block = self.shape.block();
        let mut data = data;
        if let To::Aiff(a) = &self.to {
            let room = (self.limit.saturating_sub(a.end()) as usize) / block * block;
            if data.len() > room {
                self.put(&data[..room])?;
                self.next()?;
                data = &data[room..];
            }
        }
        self.put(data)
    }

    fn put(&mut self, data: &[u8]) -> io::Result<()> {
        match &mut self.to {
            To::Wav(w) => w.write(data)?,
            To::Aiff(a) => {
                // AIFF はビッグエンディアン
                self.buf.clear();
                data.chunks_exact(self.shape.bits as usize / 8).for_each(|s| self.buf.extend(s.iter().rev()));
                a.write(&self.buf)?;
            }
            To::Pipe(p) if self.kind.depth(self.shape.bits, self.shape.float) != (self.shape.bits, self.shape.float) => {
                self.buf.clear();
                to_24(data, self.shape.float, &mut self.buf);
                p.write(&self.buf)?;
            }
            To::Pipe(p) => p.write(data)?,
        }
        self.now += (data.len() / self.shape.block()) as u64;
        Ok(())
    }

    /// 続きを書く、次のファイルへ
    fn next(&mut self) -> io::Result<()> {
        let first = self.done.first().map_or(&self.path, |d| &d.0).clone();
        let stem = first.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let path = (self.done.len() + 2..).map(|i| first.with_file_name(format!("{stem} - {i}.{}", self.kind.ext()))).find(|p| !p.exists()).unwrap();
        let new = To::Aiff(AiffFile::create(&path, self.shape)?);
        close(std::mem::replace(&mut self.to, new))?;
        self.done.push((std::mem::replace(&mut self.path, path), std::mem::take(&mut self.now)));
        Ok(())
    }

    /// 書いたフレーム数（分けたファイルも合わせて）
    pub fn frames(&self) -> u64 {
        self.done.iter().map(|d| d.1).sum::<u64>() + self.now
    }

    /// ここまでを、落ちても読めるようにする（ときどき呼ぶ）
    pub fn sync(&mut self) -> io::Result<()> {
        match &mut self.to {
            To::Wav(w) => w.sync(),
            To::Aiff(a) => a.sync(),
            To::Pipe(p) => p.flush(),
        }
    }

    /// 終わりまで書いて閉じる。書いたファイルと、それぞれのフレーム数を返す（閉じられなかったら、その理由も）
    pub fn finish(mut self) -> (Vec<(PathBuf, u64)>, io::Result<()>) {
        let r = close(self.to);
        self.done.push((self.path, self.now));
        (self.done, r)
    }

    /// やめて、ファイルを消す
    pub fn discard(self) -> io::Result<()> {
        let path = self.path.clone();
        let _ = self.finish();
        std::fs::remove_file(path)
    }
}

fn close(to: To) -> io::Result<()> {
    match to {
        To::Wav(w) => w.finish().map(|_| ()),
        To::Aiff(a) => a.finish(),
        To::Pipe(p) => p.finish(),
    }
}

/// 32-bit の音を 24-bit に（24-bit の値から作った 32-bit float は、元の値にぴったり戻る）
fn to_24(data: &[u8], float: bool, out: &mut Vec<u8>) {
    for s in data.chunks_exact(4) {
        let b = [s[0], s[1], s[2], s[3]];
        let v = if float { (f32::from_le_bytes(b) as f64 * 8388608.0).round() as i64 } else { (i32::from_le_bytes(b) as i64 + 128) >> 8 };
        out.extend_from_slice(&(v.clamp(-8388608, 8388607) as i32).to_le_bytes()[..3]);
    }
}

/// AIFF の大きさの欄（32-bit）に、余裕を持って収まる長さ
const AIFF_LIMIT: u64 = u32::MAX as u64 - (1 << 20);

/// AIFF（float は AIFC）の書き手
struct AiffFile {
    f: BufWriter<std::fs::File>,
    /// 音のデータの始まり
    start: u64,
    len: u64,
    block: u64,
    /// `COMM` のフレーム数の欄の場所
    count: u64,
}

impl AiffFile {
    fn create(path: &Path, s: Shape) -> io::Result<AiffFile> {
        let f = OpenOptions::new().write(true).create_new(true).open(path)?;
        let mut h: Vec<u8> = b"FORM\0\0\0\0".to_vec();
        h.extend(if s.float { b"AIFC" } else { b"AIFF" });
        if s.float {
            h.extend(b"FVER\0\0\0\x04\xa2\x80\x51\x40");
        }
        let name = b"\x1532-bit floating point";
        h.extend(b"COMM");
        h.extend(if s.float { 22 + name.len() as u32 } else { 18 }.to_be_bytes());
        h.extend(s.channels.to_be_bytes());
        let count = h.len() as u64;
        h.extend([0; 4]);
        h.extend(s.bits.to_be_bytes());
        // サンプリングレートは 80-bit の拡張精度
        let e = 31 - s.rate.leading_zeros();
        h.extend((16383 + e as u16).to_be_bytes());
        h.extend(((s.rate as u64) << (63 - e)).to_be_bytes());
        if s.float {
            h.extend(b"fl32");
            h.extend(name);
        }
        h.extend(b"SSND\0\0\0\x08\0\0\0\0\0\0\0\0");
        let mut a = AiffFile { f: BufWriter::with_capacity(1 << 20, f), start: h.len() as u64, len: 0, block: s.block() as u64, count };
        a.f.write_all(&h)?;
        a.sync()?;
        Ok(a)
    }

    fn end(&self) -> u64 {
        self.start + self.len
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.f.write_all(data)?;
        self.len += data.len() as u64;
        Ok(())
    }

    fn sync(&mut self) -> io::Result<()> {
        let end = self.end();
        for (at, v) in [(4, end + self.len % 2 - 8), (self.count, self.len / self.block), (self.start - 12, self.len + 8)] {
            self.f.seek(SeekFrom::Start(at))?;
            self.f.write_all(&(v as u32).to_be_bytes())?;
        }
        self.f.seek(SeekFrom::Start(end))?;
        self.f.flush()
    }

    fn finish(mut self) -> io::Result<()> {
        if self.len % 2 == 1 {
            self.f.write_all(&[0])?;
        }
        self.sync()?;
        self.f.into_inner().map_err(|e| e.into_error())?.sync_all()
    }
}

/// ffmpeg に渡して、小さくしながら書く
struct Pipe {
    child: Child,
    to: Option<BufWriter<ChildStdin>>,
    errors: Option<std::thread::JoinHandle<String>>,
}

impl Pipe {
    fn create(kind: Kind, path: &Path, s: Shape) -> io::Result<Pipe> {
        // 先に空のファイルを作って、書ける場所か（同じ名前がないか）を確かめる
        drop(OpenOptions::new().write(true).create_new(true).open(path)?);
        let (bits, float) = kind.depth(s.bits, s.float);
        let raw = if float { "f32le" } else { ["s16le", "s24le", "s32le"][bits as usize / 8 - 2] };
        let mut c = ffmpeg_cmd(&crate::ffmpeg_exe::find());
        c.args(["-hide_banner", "-nostats", "-v", "error", "-y", "-f", raw, "-ar", &s.rate.to_string(), "-ac", &s.channels.to_string(), "-i", "pipe:0"]);
        let (codec, level, fmt) = match kind {
            Kind::Flac => ("flac", "8", if bits == 16 { "s16" } else { "s32" }),
            _ => ("wavpack", "1", if float { "fltp" } else if bits == 16 { "s16p" } else { "s32p" }),
        };
        c.args(["-c:a", codec, "-compression_level", level, "-sample_fmt", fmt]);
        if bits == 24 {
            c.args(["-bits_per_raw_sample", "24"]);
        }
        c.args(["-f", kind.ext()]).arg(path);
        // `child::tie` はしない: この exe が落ちたときも、届いた所までを書いて閉じてほしい
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| io::Error::other(tf!("ffmpeg を起動できません: {e}")))?;
        let to = child.stdin.take().map(|p| BufWriter::with_capacity(1 << 16, p));
        let errors = child.stderr.take().map(|mut e| {
            std::thread::spawn(move || {
                let mut s = Vec::new();
                let _ = e.read_to_end(&mut s);
                String::from_utf8_lossy(&s).trim().to_string()
            })
        });
        Ok(Pipe { child, to, errors })
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.to.as_mut().map_or(Ok(()), |t| t.write_all(data))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.as_mut().map_or(Ok(()), |t| t.flush())
    }

    fn finish(mut self) -> io::Result<()> {
        let r = self.flush();
        drop(self.to.take());
        let ok = self.child.wait()?.success();
        let text = self.errors.take().and_then(|e| e.join().ok()).unwrap_or_default();
        if !ok {
            return Err(io::Error::other(text));
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lemonteavideo-soundfile-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// FFmpeg で、生の音に戻す
    fn raw(p: &Path, fmt: &str) -> Vec<u8> {
        let o = ffmpeg_cmd(&crate::ffmpeg_exe::find()).args(["-v", "error", "-i"]).arg(p).args(["-f", fmt, "-"]).output().unwrap();
        assert!(o.status.success(), "{}: {}", p.display(), String::from_utf8_lossy(&o.stderr));
        o.stdout
    }

    /// 端の値も入る、でたらめな音
    fn noise(s: Shape, frames: usize) -> Vec<u8> {
        let mut x = 0x1234_5678u32;
        (0..frames * s.channels as usize)
            .flat_map(|i| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                let v = if i < 4 { [i32::MIN, i32::MAX, 0, -1][i] } else { x as i32 >> (i % 13) };
                let b = if s.float { (v as f32 / 2147483648.0).to_le_bytes() } else { v.to_le_bytes() };
                b[4 - s.bits as usize / 8..].to_vec()
            })
            .collect()
    }

    #[test]
    fn every_kind_keeps_every_bit() {
        let d = dir("bits");
        std::thread::scope(|t| {
            for kind in Kind::ALL {
                let d = &d;
                t.spawn(move || {
                    for (rate, channels, bits, float) in [(48000, 2, 24, false), (44100, 1, 16, false), (192000, 2, 32, false), (48000, 2, 32, true), (96000, 6, 24, false), (48000, 8, 16, false), (48000, 3, 24, false), (48000, 1, 24, false)] {
                        let s = Shape { rate, channels, bits, float };
                        let p = d.join(format!("{rate} {channels} {bits} {float}.{}", kind.ext()));
                        let x = noise(s, 5003);
                        let mut f = SoundFile::create(kind, &p, s).unwrap();
                        assert!(SoundFile::create(kind, &p, s).is_err(), "上書きしない");
                        for c in x.chunks(s.block() * 480) {
                            f.write(c).unwrap();
                        }
                        f.sync().unwrap();
                        assert_eq!(f.frames(), 5003);
                        let (files, r) = f.finish();
                        r.unwrap();
                        assert_eq!(files, [(p.clone(), 5003)]);
                        let (b, fl) = kind.depth(bits, float);
                        let want = if (b, fl) == (bits, float) { x } else { let mut o = Vec::new(); to_24(&x, float, &mut o); o };
                        let got = raw(&p, if fl { "f32le" } else { ["s16le", "s24le", "s32le"][b as usize / 8 - 2] });
                        assert!(got == want, "{kind:?} {s:?}: {} バイト / {} バイト、違うのは {:?} から", got.len(), want.len(), got.iter().zip(&want).position(|(a, b)| a != b));
                        let info = crate::probe::probe(&p).unwrap();
                        let a = &info.audio[0];
                        assert_eq!((a.sample_rate, a.channels as u16), (rate, channels), "{kind:?}");
                    }
                });
            }
        });
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn long_aiff_goes_on_in_the_next_file() {
        let d = dir("split");
        let s = Shape { rate: 48000, channels: 2, bits: 24, float: false };
        let p = d.join("録音.aiff");
        std::fs::write(d.join("録音 - 2.aiff"), b"x").unwrap();
        let x = noise(s, 3000);
        let mut f = SoundFile::with_limit(Kind::Aiff, &p, s, 8000).unwrap();
        for c in x.chunks(6 * 700) {
            f.write(c).unwrap();
        }
        assert_eq!(f.frames(), 3000);
        let (files, r) = f.finish();
        r.unwrap();
        // 前からあるファイルは、避ける
        assert_eq!(files.iter().map(|f| f.0.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), ["録音.aiff", "録音 - 3.aiff", "録音 - 4.aiff"]);
        assert_eq!(files.iter().map(|f| f.1).sum::<u64>(), 3000);
        assert!(files.iter().all(|f| std::fs::metadata(&f.0).unwrap().len() <= 8001));
        assert_eq!(files.iter().flat_map(|f| raw(&f.0, "s24le")).collect::<Vec<_>>(), x);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_broken_place_is_told() {
        let d = dir("bad");
        let s = Shape { rate: 48000, channels: 10, bits: 24, float: false };
        assert!(SoundFile::create(Kind::Flac, &d.join("a.flac"), s).is_err());
        assert!(!d.join("a.flac").exists());
        for kind in Kind::ALL {
            assert!(SoundFile::create(kind, &d.join("ない").join("a"), Shape { channels: 2, ..s }).is_err());
            let p = d.join(format!("b.{}", kind.ext()));
            let mut f = SoundFile::create(kind, &p, Shape { channels: 2, ..s }).unwrap();
            f.write(&[0; 600]).unwrap();
            f.discard().unwrap();
            assert!(!p.exists());
        }
        // 24-bit の値から作った float は、元に戻る。0 dB を超えた分は、端で止める
        let mut o = Vec::new();
        to_24(&[0.5f32, -1.0, 1.5, 1.0 / 8388608.0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), true, &mut o);
        assert_eq!(o, [0, 0, 0x40, 0, 0, 0x80, 0xff, 0xff, 0x7f, 1, 0, 0]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

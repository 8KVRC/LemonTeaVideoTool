//! HDD の大きなファイルを速く詰め替えるための読み書き (`remux`)。
//!
//! FFmpeg は映像を 1 コマずつ (8K で 0.5 MB ほど) 読む。何本も同時に録画した HDD (2 台の RAID 0) では、ファイルが細切れに並んでいて、
//! SSD に写すだけでも 70〜89 MB/s しか出なかった (ここでは 200〜226 MB/s)。[`BigReader`] は
//! OS のキャッシュを通さずに、続けて読む所は 16 MB ずつ、次の分を裏のスレッドで先に読む (中身を処理している間も HDD を休ませない)。
//! [`Sink`] は、元と同じ HDD に書くときに、読むのと書くのを交互にする (core の `copy`)。書いている間は、裏のスレッドも読まない ([`Gate`])。
//! 違うドライブに書くときは、裏のスレッドで書いて、読むのと書くのを重ねる。

use lemonteavideo_core::copy::{PAGE, PIECE, Pages, Writer, open_direct};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

/// 読む・書くときに持つ鍵。同じ HDD を読み書きするものどうしで同じものを使う
pub type Gate = Arc<Mutex<()>>;

/// 残しておく、読んだ所の数。映像を読んだあとに少し戻って音声を読む、のように行き来しても、読み直さないように
const WINDOWS: usize = 6;
/// 飛んだ先で最初に読む大きさ。続けて読むたびに倍にして、`PIECE` まで大きくする
const FIRST: usize = 1 << 20;
/// 読んである所の終わりからこれより近ければ、続けて読んでいるとみなす
const NEAR: u64 = 4 << 20;

/// 大きく読むファイル
pub struct BigReader {
    file: File,
    direct: bool,
    len: u64,
    cur: u64,
    windows: Vec<Window>,
    clock: u64,
    gate: Gate,
    ahead: Option<Ahead>,
}

/// 次の分を先に読むスレッド (大きく続けて読み始めたら作る)
struct Ahead {
    ask: SyncSender<(u64, Pages)>,
    got: Receiver<(u64, Pages, io::Result<usize>)>,
    /// 頼んである位置
    at: Option<u64>,
}

struct Window {
    buf: Pages,
    /// `buf` の頭の、ファイルの上の位置と、入っている大きさ
    at: u64,
    len: usize,
    /// 最後に使った順番 (古いものから入れ替える)
    used: u64,
}

impl BigReader {
    pub fn open(path: &Path, gate: Gate) -> io::Result<BigReader> {
        // キャッシュを通せないドライブ (一部のネットワークなど) では、ふつうに読む
        let (file, direct) = match open_direct(path, OpenOptions::new().read(true)) {
            Ok(f) => (f, true),
            Err(_) => (File::open(path)?, false),
        };
        let len = file.metadata()?.len();
        Ok(BigReader { file, direct, len, cur: 0, windows: Vec::new(), clock: 0, gate, ahead: None })
    }

    /// `cur` を含む所を読む。読んだ所の番号を返す
    fn fill(&mut self) -> io::Result<usize> {
        let cur = self.cur;
        // 裏で読んでいた分を受け取って残す。そこになければ (離れた所の音声などへ飛んだ)、そこを読んでから、裏の続きも読み始めておく
        let mut then = None;
        if let Some((at, buf, r)) = self.ahead.as_mut().and_then(|a| a.at.take().and_then(|_| a.got.recv().ok())) && let Ok(len) = r {
            let k = self.oldest()?;
            let old = std::mem::replace(&mut self.windows[k], Window { buf, at, len, used: self.clock }).buf;
            if cur >= at && cur < at + len as u64 {
                self.look_ahead(at + len as u64, old);
                return Ok(k);
            }
            then = Some((at + len as u64, old));
        }
        // どこかの続きなら、その倍を読む
        let end = |w: &Window| w.at + w.len as u64;
        let size = self.windows.iter().filter(|w| cur >= end(w) && cur - end(w) < NEAR).map(|w| (w.len * 2).clamp(FIRST, PIECE)).max().unwrap_or(FIRST);
        let k = self.oldest()?;
        let w = &mut self.windows[k];
        if w.buf.len() < size {
            w.buf = Pages::new(size)?;
        }
        (w.at, w.len) = (cur / PAGE as u64 * PAGE as u64, 0);
        w.len = read_full(&mut self.file, self.direct, &self.gate, &mut w.buf.bytes()[..size], w.at)?;
        if w.len == PIECE {
            then = Some((w.at + PIECE as u64, Pages::new(PIECE)?));
        }
        if let Some((at, buf)) = then {
            self.look_ahead(at, buf);
        }
        Ok(k)
    }

    /// いちばん使っていない所
    fn oldest(&mut self) -> io::Result<usize> {
        if self.windows.len() < WINDOWS {
            self.windows.push(Window { buf: Pages::new(FIRST)?, at: 0, len: 0, used: 0 });
            return Ok(self.windows.len() - 1);
        }
        Ok(self.windows.iter().enumerate().min_by_key(|(_, w)| w.used).map_or(0, |w| w.0))
    }

    /// `at` からの `PIECE` を、裏で読み始める
    fn look_ahead(&mut self, at: u64, mut buf: Pages) {
        if at >= self.len {
            return;
        }
        if buf.len() < PIECE {
            let Ok(b) = Pages::new(PIECE) else { return };
            buf = b;
        }
        if self.ahead.is_none() {
            let Ok(mut file) = self.file.try_clone() else { return };
            let (ask, asked) = sync_channel::<(u64, Pages)>(1);
            let (tell, got) = sync_channel(1);
            let (direct, gate) = (self.direct, self.gate.clone());
            // 頼む側がなくなれば終わる
            std::thread::spawn(move || {
                for (at, mut buf) in asked {
                    let r = read_full(&mut file, direct, &gate, &mut buf.bytes()[..PIECE], at);
                    if tell.send((at, buf, r)).is_err() {
                        break;
                    }
                }
            });
            self.ahead = Some(Ahead { ask, got, at: None });
        }
        if let Some(a) = self.ahead.as_mut() && a.ask.send((at, buf)).is_ok() {
            a.at = Some(at);
        }
    }
}

/// `at` から `b` いっぱいに読み、読めた大きさを返す (足りなければ終わりまで)
fn read_full(f: &mut File, direct: bool, gate: &Gate, b: &mut [u8], at: u64) -> io::Result<usize> {
    let _turn = gate.lock().unwrap_or_else(|e| e.into_inner());
    let mut len = 0;
    while len < b.len() {
        let n = read_at(f, &mut b[len..], at + len as u64)?;
        len += n;
        // 半端な大きさなら、終わりまで読んだ
        if n == 0 || (direct && n % PAGE != 0) {
            break;
        }
    }
    Ok(len)
}

fn read_at(f: &mut File, b: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(f, b, at)
    }
    #[cfg(not(windows))]
    {
        f.seek(SeekFrom::Start(at))?;
        f.read(b)
    }
}

impl Read for BigReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.cur >= self.len {
            return Ok(0);
        }
        let cur = self.cur;
        let k = match self.windows.iter().position(|w| cur >= w.at && cur < w.at + w.len as u64) {
            Some(k) => k,
            None => self.fill()?,
        };
        self.clock += 1;
        let w = &mut self.windows[k];
        w.used = self.clock;
        let off = (cur - w.at) as usize;
        // 開いたあとにファイルが短くなっていれば 0
        let n = out.len().min(w.len.saturating_sub(off));
        out[..n].copy_from_slice(&w.buf.bytes()[off..off + n]);
        self.cur += n as u64;
        Ok(n)
    }
}

impl Seek for BigReader {
    /// 位置を変えるだけ (実際に読むのは次の read のとき)
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.cur = place(to, self.cur, self.len)?;
        Ok(self.cur)
    }
}

fn place(to: SeekFrom, cur: u64, len: u64) -> io::Result<u64> {
    let t = match to {
        SeekFrom::Start(x) => x as i128,
        SeekFrom::End(d) => len as i128 + d as i128,
        SeekFrom::Current(d) => cur as i128 + d as i128,
    };
    u64::try_from(t).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, tr!("負の位置")))
}

/// 書き込み先。FFmpeg の入れ物の書き手に渡すものと、書き終えたあとに `finish` を呼ぶための写しを分けて持てる
#[derive(Clone)]
pub struct Sink(Arc<Mutex<Out>>);

struct Out {
    w: Writer,
    pos: u64,
    len: u64,
    /// 最初に起きた書き込みのエラー (FFmpeg を通ると、空きが足りないなどの理由が分からなくなる)
    error: Option<io::Error>,
}

/// 書き方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// 元と同じ HDD に: ためてから、読むのと交互に。書く大きさの見込み (小さければ、ためるメモリーも小さくする)
    Turns(u64),
    /// 元と違うドライブに: 裏のスレッドで、読むのと同時に
    Behind,
    /// すぐ書く (書いたものを、すぐ読み直すとき)
    Plain,
}

impl Sink {
    /// `gate`: 元を読むときと同じ鍵
    pub fn create(path: &Path, way: Way, gate: Gate) -> io::Result<Sink> {
        let mut w = Writer::new(if let Way::Turns(size) = way { Some(size) } else { None })?;
        w.gate = gate;
        if way == Way::Behind { w.open_behind(path)? } else { w.open(path, way != Way::Plain)? }
        Ok(Sink(Arc::new(Mutex::new(Out { w, pos: 0, len: 0, error: None }))))
    }

    /// 書き込みで起きたエラー (あれば)
    pub fn take_error(&self) -> Option<io::Error> {
        self.0.lock().unwrap().error.take()
    }

    /// 残りを書いて、ディスクまで書き終える (入れ物の書き手を捨ててから)
    pub fn finish(&self) -> io::Result<()> {
        let mut o = self.0.lock().unwrap();
        match o.error.take() {
            Some(e) => Err(e),
            None => o.w.finish(&mut |_| true),
        }
    }

    /// 書きかけのファイルを閉じる
    pub fn close(&self) {
        self.0.lock().unwrap().w.close();
    }
}

impl Out {
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        // 終わりより先に飛んでから書くときは、間を 0 で埋める
        while self.pos > self.len {
            let n = (self.pos - self.len).min(PAGE as u64) as usize;
            self.w.put(&[0; PAGE][..n], 0, &mut |_| true)?;
            self.len += n as u64;
        }
        // 書いてある所は直し、その先は続きに書く
        let (old, new) = b.split_at(((self.len - self.pos).min(b.len() as u64)) as usize);
        if !old.is_empty() {
            self.w.patch(self.pos, old)?;
        }
        self.w.put(new, 0, &mut |_| true)?;
        self.pos += b.len() as u64;
        self.len = self.len.max(self.pos);
        Ok(())
    }
}

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let mut o = self.0.lock().unwrap();
        if let Err(e) = o.write(b) {
            let copy = io::Error::new(e.kind(), e.to_string());
            o.error.get_or_insert(e);
            return Err(copy);
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Sink {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let mut o = self.0.lock().unwrap();
        o.pos = place(to, o.pos, o.len)?;
        Ok(o.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ltv-fast-io-{name}-{}", std::process::id()))
    }

    /// どこへ飛んでどれだけ読んでも、ふつうに読んだものと同じ (続けて・行き来して・終わりの前後)
    #[test]
    fn reads_the_same_bytes_anywhere() {
        let p = tmp("read");
        let data: Vec<u8> = (0..40_000_003u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        for direct in [true, false] {
            let mut r = BigReader::open(&p, Gate::default()).unwrap();
            if !direct {
                (r.file, r.direct) = (File::open(&p).unwrap(), false);
            }
            let mut buf = vec![0u8; 3_000_000];
            let mut check = |r: &mut BigReader, at: u64, n: usize| {
                r.seek(SeekFrom::Start(at)).unwrap();
                let want = &data[(at as usize).min(data.len())..(at as usize + n).min(data.len())];
                r.read_exact(&mut buf[..want.len()]).unwrap();
                assert!(buf[..want.len()] == *want, "{at} から {n} (direct {direct})");
            };
            // 前から続けて、映像と音声のように離れた所を行き来して
            for k in 0..60u64 {
                check(&mut r, k * 300_000, 300_000);
                check(&mut r, 25_000_000 + k * 1_000, 1_000);
            }
            assert!(r.windows.iter().any(|w| w.len > FIRST) && r.ahead.is_some(), "続けて読む所を大きく読んでいない");
            let mut x = 7u64;
            for _ in 0..300 {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                check(&mut r, (x >> 20) % 40_000_500, (x >> 50) as usize + 1);
            }
            assert_eq!(r.windows.len(), WINDOWS);
            // 終わり
            assert_eq!(r.seek(SeekFrom::End(-3)).unwrap(), 40_000_000);
            assert_eq!((r.read(&mut [0; 10]).unwrap(), r.read(&mut [0; 10]).unwrap()), (3, 0));
            assert!(r.seek(SeekFrom::Current(-50_000_000)).is_err());
        }
        std::fs::remove_file(&p).unwrap();
    }

    /// 戻って直す・先へ飛んで書く・またがって書くのを、ふつうのファイルと比べる
    #[test]
    fn writes_the_same_file() {
        let (p, q) = (tmp("sink"), tmp("plain"));
        for way in [Way::Plain, Way::Behind, Way::Turns(3_000_000), Way::Turns(0)] {
            let sink = Sink::create(&p, way, Gate::default()).unwrap();
            let mut f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&q).unwrap();
            let mut s = sink.clone();
            let body: Vec<u8> = (0..700_000u32).map(|i| (i % 241) as u8).collect();
            let mut both = |to: Option<SeekFrom>, b: &[u8]| {
                if let Some(to) = to {
                    assert_eq!(s.seek(to).unwrap(), f.seek(to).unwrap());
                }
                s.write_all(b).unwrap();
                f.write_all(b).unwrap();
            };
            for _ in 0..60 {
                both(None, &body);
            }
            both(Some(SeekFrom::Start(40)), b"patch");
            both(Some(SeekFrom::Current(1000)), b"again");
            both(Some(SeekFrom::End(-3)), b"across the end");
            both(Some(SeekFrom::End(9000)), b"after a hole");
            both(None, &body[..77]);
            drop(s);
            sink.finish().unwrap();
            assert!(std::fs::read(&p).unwrap() == std::fs::read(&q).unwrap(), "{way:?}");
        }
        // 書けなかった理由は、FFmpeg を通らずに受け取れる
        let sink = Sink::create(&p, Way::Plain, Gate::default()).unwrap();
        sink.close();
        assert!(sink.clone().write_all(b"x").is_err() && sink.finish().is_err());
        for x in [p, q] {
            let _ = std::fs::remove_file(x);
        }
    }
}

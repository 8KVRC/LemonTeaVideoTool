//! 大きなファイルを写すときの読み書き（「協力者に渡す」「協力依頼者に返す」と、media の `fast_io` = 無劣化カット・変換）。
//!
//! 元と書き込み先が同じ HDD にあると、ふつうの写し方では読むのと書くのが同時に進む（OS は書き込みをメモリーにためて、次を読んでいる間に
//! ディスクへ書く）。ヘッドが両方の場所を行き来するので、順に読む・書くときの半分ほどしか出ない。そこで交互の写し方（`turns`）は、`TURN` バイトを
//! 読み終えてから、その分をまとめて書く。どちらも OS のキャッシュを通さない（通すと、塊ごとにディスクまで書き終えさせても、細切れになって遅い）。
//!
//! 測った値（HDD 2 台の RAID 0。読むだけ 637 MB/s・書くだけ 497 MB/s なので、交互に使うときの上限は 279 MB/s）: ふつうの写し方は 114 MB/s。
//! 交互にすると、塊が 16 MB で 94、64 MB で 182、128 MB で 221、256 MB で 271、512 MB で 264。キャッシュを通すと 256 MB でも 178。
//! ヘッドの移動は 1 往復で 37 ms。先に全体の大きさを確保しても、読む先を書く場所にして写し直しをなくしても、速さは変わらなかった

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};

/// 1 回に続けて読む（書く）大きさ（試験では小さくして、少ない中身で何回も入れ替わるようにする）
const TURN: usize = if cfg!(test) { 64 << 10 } else { 256 << 20 };
/// 1 回に OS に頼む大きさ。進み具合を知らせ、キャンセルを確かめる間隔にもなる
pub const PIECE: usize = if cfg!(test) { 16 << 10 } else { 16 << 20 };
/// キャッシュを通さない読み書きの区切り（位置・大きさ・メモリーの場所を、セクターの大きさの倍数にする決まり）
pub const PAGE: usize = 4096;

/// 進み具合を知らせる。false が返ったらやめる
fn step(progress: &mut dyn FnMut(u64) -> bool, n: u64) -> io::Result<()> {
    if n == 0 || progress(n) { Ok(()) } else { Err(io::Error::new(io::ErrorKind::Interrupted, tr!("キャンセルしました"))) }
}

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Page([u8; PAGE]);

/// 区切りのそろったメモリー
pub struct Pages(Vec<Page>);

impl Pages {
    /// `bytes` バイト（`PAGE` の倍数に切り上げる）。取れなければ `PIECE` まで減らす
    pub fn new(bytes: usize) -> io::Result<Pages> {
        let mut n = bytes.div_ceil(PAGE).max(1);
        loop {
            let mut v = Vec::new();
            match v.try_reserve_exact(n) {
                Ok(()) => {
                    v.resize(n, Page([0; PAGE]));
                    return Ok(Pages(v));
                }
                Err(_) if n > PIECE / PAGE => n = (n / 2).max(PIECE / PAGE),
                Err(e) => return Err(io::Error::new(io::ErrorKind::OutOfMemory, e)),
            }
        }
    }

    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.0.len() * PAGE
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: Page は u8 の配列だけなので、続けて並んだバイトとして読み書きできる
        unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.0.len() * PAGE) }
    }
}

/// OS のキャッシュを通さずに開く。使えないドライブ（一部のネットワークなど）ではエラー
pub fn open_direct(path: &Path, o: &mut OpenOptions) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(0x2000_0000); // FILE_FLAG_NO_BUFFERING
    }
    o.open(path)
}

/// ディスクまで書き終える。書き終えを待つ働きのないドライブ（一部の仮想のドライブなど）では、書けていれば、待たずによしとする
fn flush(f: &File) -> io::Result<()> {
    const INVALID_FUNCTION: i32 = 1;
    const NOT_SUPPORTED: i32 = 50;
    match f.sync_all() {
        Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(INVALID_FUNCTION | NOT_SUPPORTED)) => Ok(()),
        r => r,
    }
}

/// 写す元のファイル。前から順に読む
pub struct Source {
    file: File,
    direct: bool,
    done: bool,
}

impl Source {
    /// できれば OS のキャッシュを通さない（通すと、書いている間も OS が先を読み続ける。別のドライブへ写すときも、大きく読めるので速い）
    pub fn open(path: &Path) -> io::Result<Source> {
        match open_direct(path, OpenOptions::new().read(true)) {
            // （キャッシュを通さないのは Windows だけ。ほかの OS では、終わりでなくても、頼んだより短く返ることがある）
            Ok(file) => Ok(Source { file, direct: cfg!(windows), done: false }),
            Err(_) => Ok(Source { file: File::open(path)?, direct: false, done: false }),
        }
    }

    pub fn size(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    /// 続きを読む。0 なら終わり
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        let n = self.file.read(to)?;
        // 半端な大きさなら、終わりまで読んだ（続きは位置がそろわないので、キャッシュを通さずには読めない）
        self.done = n == 0 || (self.direct && n % PAGE != 0);
        Ok(n)
    }
}

/// 裏で書くスレッド（元と違うドライブに書くとき）。書いている間も、呼ぶ側は次の分を読んでためられる
struct Behind {
    /// 書くもの: ファイルの上の位置と、中身と、その大きさ。None なら、もうない
    give: Option<SyncSender<(u64, Pages, usize)>>,
    /// 書き終えた入れ物（使い回す）か、書けなかった理由
    back: Receiver<io::Result<Pages>>,
    /// 渡していて、まだ受け取っていない入れ物の数
    busy: usize,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Behind {
    /// 渡しておく入れ物の数（ほかに、呼ぶ側がためている 1 つ）
    const SPARE: usize = 2;

    fn start(mut file: File) -> Behind {
        let (give, given) = sync_channel::<(u64, Pages, usize)>(Self::SPARE);
        let (tell, back) = sync_channel(Self::SPARE);
        let thread = std::thread::spawn(move || {
            for (at, mut buf, len) in given {
                let r = file.seek(SeekFrom::Start(at)).and_then(|_| file.write_all(&buf.bytes()[..len]));
                let failed = r.is_err();
                if tell.send(r.map(|_| buf)).is_err() || failed {
                    break;
                }
            }
        });
        Behind { give: Some(give), back, busy: 0, thread: Some(thread) }
    }

    /// `buf` の頭から `len` バイトを、ファイルの `at` に書くよう頼む。代わりの、空いた入れ物を返す
    fn swap(&mut self, at: u64, buf: Pages, len: usize) -> io::Result<Pages> {
        let size = buf.len();
        if self.give.as_ref().is_none_or(|g| g.send((at, buf, len)).is_err()) {
            // 前の分が書けずに終わっている
            return self.finish().and(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.busy += 1;
        match self.back.try_recv() {
            Ok(r) => {
                self.busy -= 1;
                r
            }
            Err(_) if self.busy < Self::SPARE => Pages::new(size),
            Err(_) => self.take(),
        }
    }

    fn take(&mut self) -> io::Result<Pages> {
        let r = self.back.recv().map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        self.busy -= 1;
        r
    }

    /// 頼んだ分を全部書き終える
    fn finish(&mut self) -> io::Result<()> {
        while self.busy > 0 {
            self.take()?;
        }
        Ok(())
    }
}

impl Drop for Behind {
    /// ファイルを閉じるまで待つ（呼ぶ側が消したり、名前を変えたりする）
    fn drop(&mut self) {
        self.give = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 前から順に書く。ファイルを 1 つずつ（`open` → `put`・`copy`・`patch` → `finish`）
pub struct Writer {
    path: PathBuf,
    file: Option<File>,
    behind: Option<Behind>,
    /// ためてから、まとめて書く（元と同じ HDD に写すときと、裏のスレッドで書くとき）。false なら読んだらすぐ書く
    turns: bool,
    /// OS のキャッシュを通さない（`turns` のときだけ）
    direct: bool,
    buf: Pages,
    /// `buf` にためた大きさ
    used: usize,
    /// 書いた大きさ（`buf` の頭の、ファイルの上の位置）
    at: u64,
    /// まだ知らせていない進み具合（交互のときは、読んだときに半分、書いたときに残りを知らせる）
    owed: u64,
    /// 交互のとき: 書き終えた所の直し（ZIP のヘッダーの CRC など）。最後にまとめて書く
    patches: Vec<(u64, Vec<u8>)>,
    /// 交互のとき: 書いている間、持っておく鍵。裏で先を読むスレッドがあれば同じ鍵を持って読み、同時に進まないようにする
    pub gate: Arc<Mutex<()>>,
}

impl Writer {
    /// `turns`: 交互に写すものの大きさ（あれば。小さければ、ためるメモリーも小さくする）
    pub fn new(turns: Option<u64>) -> io::Result<Writer> {
        let buf = Pages::new(turns.unwrap_or(0).min(TURN as u64) as usize)?;
        Ok(Writer { path: PathBuf::new(), file: None, behind: None, turns: false, direct: false, buf, used: 0, at: 0, owed: 0, patches: Vec::new(), gate: Arc::default() })
    }

    /// 新しいファイルを書き始める
    pub fn open(&mut self, path: &Path, turns: bool) -> io::Result<()> {
        self.close();
        let direct = if turns { open_direct(path, OpenOptions::new().write(true).create(true).truncate(true)).ok() } else { None };
        (self.path, self.turns, self.direct) = (path.to_path_buf(), turns, direct.is_some());
        self.file = Some(match direct {
            Some(f) => f,
            None => File::create(path)?,
        });
        Ok(())
    }

    /// 新しいファイルを、裏のスレッドで書き始める: 交互と違い、読むのと同時に進む（元と違うドライブに書くとき）
    pub fn open_behind(&mut self, path: &Path) -> io::Result<()> {
        self.open(path, true)?;
        if self.buf.len() < PIECE {
            self.buf = Pages::new(PIECE)?;
        }
        self.behind = Some(Behind::start(self.file.as_ref().ok_or(io::ErrorKind::NotFound)?.try_clone()?));
        Ok(())
    }

    /// 書きかけのファイルを閉じる（消すのは呼ぶ側で）
    pub fn close(&mut self) {
        self.behind = None;
        (self.file, self.used, self.at, self.owed) = (None, 0, 0, 0);
        self.patches.clear();
    }

    /// 続きに `b` を書く。`count`: 進み具合に数える大きさ（ZIP のヘッダーなどは 0）
    pub fn put(&mut self, mut b: &[u8], count: u64, progress: &mut dyn FnMut(u64) -> bool) -> io::Result<()> {
        if !self.turns {
            self.file.as_mut().ok_or(io::ErrorKind::NotFound)?.write_all(b)?;
            self.at += b.len() as u64;
            return step(progress, count);
        }
        self.owed += count - count / 2;
        while !b.is_empty() {
            // 書けなかったあと
            self.file.as_ref().ok_or(io::ErrorKind::NotFound)?;
            let to = &mut self.buf.bytes()[self.used..];
            let n = b.len().min(to.len());
            to[..n].copy_from_slice(&b[..n]);
            b = &b[n..];
            self.used += n;
            if self.used == self.buf.len() {
                self.write_out(progress)?;
            }
        }
        step(progress, count / 2)
    }

    /// 続きに `src` を終わりまで写し、写した大きさを返す。`seen`: 写した中身を順に見る（CRC の計算）
    pub fn copy(&mut self, src: &mut Source, seen: &mut dyn FnMut(&[u8]), progress: &mut dyn FnMut(u64) -> bool) -> io::Result<u64> {
        let mut piece = Pages::new(src.size()?.min(PIECE as u64) as usize)?;
        let mut total = 0;
        loop {
            let n = src.read(piece.bytes())?;
            if n == 0 {
                return Ok(total);
            }
            let b = &piece.bytes()[..n];
            seen(b);
            self.put(b, n as u64, progress)?;
            total += n as u64;
        }
    }

    /// 書いた所（`at` から）を直す
    pub fn patch(&mut self, at: u64, b: &[u8]) -> io::Result<()> {
        if !self.turns {
            let f = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
            f.seek(SeekFrom::Start(at))?;
            f.write_all(b)?;
            return f.seek(SeekFrom::Start(self.at)).map(|_| ());
        }
        // ディスクに書き終えた所は最後に、まだメモリーにある所はすぐ直す
        let k = (self.at.saturating_sub(at) as usize).min(b.len());
        if k > 0 {
            self.patches.push((at, b[..k].to_vec()));
        }
        let from = (at + k as u64 - self.at.min(at + k as u64)) as usize;
        self.buf.bytes()[from..from + b.len() - k].copy_from_slice(&b[k..]);
        Ok(())
    }

    /// 残りを書いて、ディスクまで書き終える
    pub fn finish(&mut self, progress: &mut dyn FnMut(u64) -> bool) -> io::Result<()> {
        let len = self.at + self.used as u64;
        self.write_out(progress)?;
        if let Some(mut b) = self.behind.take() {
            b.finish()?;
        }
        if self.direct {
            // 半端な長さと直しは、ふつうの開き方で
            self.file = None;
            self.file = Some(OpenOptions::new().write(true).open(&self.path)?);
        }
        let mut f = self.file.take().ok_or(io::ErrorKind::NotFound)?;
        if self.turns {
            f.set_len(len)?;
        }
        for (at, b) in &self.patches {
            f.seek(SeekFrom::Start(*at))?;
            f.write_all(b)?;
        }
        flush(&f)?;
        self.close();
        Ok(())
    }

    /// ためた分を書く（いっぱいになったときと、最後）
    fn write_out(&mut self, progress: &mut dyn FnMut(u64) -> bool) -> io::Result<()> {
        let file = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
        // 最後の半端は、区切りまで 0 で埋める。長さは `finish` で直す
        let end = self.used.next_multiple_of(PAGE);
        let b = &mut self.buf.bytes()[..end];
        b[self.used..].fill(0);
        if let Some(behind) = self.behind.as_mut().filter(|_| end > 0) {
            let full = std::mem::replace(&mut self.buf, Pages(Vec::new()));
            match behind.swap(self.at, full, end) {
                Ok(b) => self.buf = b,
                Err(e) => {
                    // もう書けない
                    self.close();
                    return Err(e);
                }
            }
            self.at += self.used as u64;
            self.used = 0;
            return step(progress, std::mem::take(&mut self.owed));
        }
        let _turn = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        for piece in b.chunks(PIECE) {
            file.write_all(piece)?;
            let n = self.owed.min(piece.len() as u64 / 2);
            self.owed -= n;
            step(progress, n)?;
        }
        if self.turns && !self.direct {
            // キャッシュを通すしかないドライブ: 次を読む前に、ディスクまで書き終える
            flush(file)?;
        }
        self.at += self.used as u64;
        self.used = 0;
        step(progress, std::mem::take(&mut self.owed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(name: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("lemonteavideo-copy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 % 251) as u8).collect()
    }

    const WAYS: [&str; 3] = ["すぐ", "交互", "裏で"];

    fn open(w: &mut Writer, path: &Path, way: &str) {
        if way == "裏で" { w.open_behind(path) } else { w.open(path, way == "交互") }.unwrap();
    }

    /// 塊や区切りの境目をまたぐどんな大きさでも、中身・長さが同じになり、進み具合の合計は大きさどおり
    #[test]
    fn copies_every_size() {
        let t = Tmp::new("sizes");
        let mut w = Writer::new(Some(u64::MAX)).unwrap();
        for n in [0, 1, PAGE - 1, PAGE, PAGE + 1, PIECE, PIECE + 5, TURN - 1, TURN, TURN + 1, TURN * 3, TURN * 3 + PIECE + 77] {
            let (src, want) = (t.0.join("src"), data(n));
            std::fs::write(&src, &want).unwrap();
            for way in WAYS {
                let dst = t.0.join("dst");
                let (mut sum, mut seen) = (0u64, Vec::new());
                let mut count = |k: u64| {
                    sum += k;
                    true
                };
                open(&mut w, &dst, way);
                let k = w.copy(&mut Source::open(&src).unwrap(), &mut |b| seen.extend_from_slice(b), &mut count).unwrap();
                w.finish(&mut count).unwrap();
                assert!(std::fs::read(&dst).unwrap() == want && seen == want, "{n} バイト、{way}");
                assert_eq!((k, sum), (n as u64, n as u64), "{way}");
            }
        }
    }

    /// 書いた所の直し: まだメモリーにある所・ディスクに書き終えた所・その境目
    #[test]
    fn patches_what_was_written() {
        let t = Tmp::new("patch");
        let n = TURN * 2 + 1000;
        for way in WAYS {
            let (dst, mut want) = (t.0.join("dst"), data(n));
            let mut w = Writer::new(if way == "裏で" { None } else { Some(u64::MAX) }).unwrap();
            open(&mut w, &dst, way);
            for b in want.chunks(5000) {
                w.put(b, 0, &mut |_| true).unwrap();
            }
            for at in [0, 14, TURN - 2, TURN, TURN * 2 - 3, TURN * 2, n - 4] {
                w.patch(at as u64, &[1, 2, 3, 4]).unwrap();
                want[at..at + 4].copy_from_slice(&[1, 2, 3, 4]);
            }
            w.put(b"end", 0, &mut |_| true).unwrap();
            want.extend(b"end");
            w.finish(&mut |_| true).unwrap();
            assert!(std::fs::read(&dst).unwrap() == want, "{way}");
        }
    }

    /// 裏で書けなかった理由が、呼ぶ側に伝わる。そのあとも、書こうとしてエラーになるだけ
    #[cfg(windows)]
    #[test]
    fn tells_why_it_could_not_write() {
        use std::os::windows::io::AsRawHandle;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFile(h: *mut std::ffi::c_void, low: u32, high: u32, len: u32, len_high: u32) -> i32;
        }
        let t = Tmp::new("fail");
        let dst = t.0.join("dst");
        for at in [0, PIECE * 2, PIECE * 9] {
            let mut w = Writer::new(None).unwrap();
            w.open_behind(&dst).unwrap();
            // ほかのハンドルから、その所を書けなくする
            let other = OpenOptions::new().read(true).write(true).open(&dst).unwrap();
            // SAFETY: 開いているファイルの範囲に鍵をかけるだけ（閉じると外れる）
            assert!(unsafe { LockFile(other.as_raw_handle() as _, at as u32, 0, 10, 0) } != 0);
            let body = data(PIECE * 6 + 5);
            let r = w.put(&body, 0, &mut |_| true).and_then(|_| w.put(&body, 0, &mut |_| true)).and_then(|_| w.finish(&mut |_| true));
            assert_eq!(r.as_ref().map_err(|e| e.raw_os_error()), Err(Some(33)), "{at}: {r:?}");
            assert!(w.put(b"x", 0, &mut |_| true).is_err() || w.finish(&mut |_| true).is_err());
            drop(other);
            drop(w);
            std::fs::remove_file(&dst).unwrap();
        }
    }

    /// 読んでいる間・書いている間のどちらでもやめられる
    #[test]
    fn stops_anywhere() {
        let t = Tmp::new("stop");
        let src = t.0.join("src");
        std::fs::write(&src, data(TURN * 2 + 10)).unwrap();
        let run = |limit: usize| {
            let mut n = 0;
            let mut stop = |_| {
                n += 1;
                n < limit
            };
            let mut w = Writer::new(Some(u64::MAX)).unwrap();
            w.open(&t.0.join("dst"), true).unwrap();
            let r = w.copy(&mut Source::open(&src).unwrap(), &mut |_| {}, &mut stop).and_then(|_| w.finish(&mut stop));
            (r.err().map(|e| e.kind()), n)
        };
        let (none, calls) = run(usize::MAX);
        assert!(none.is_none() && calls > 12, "{calls}");
        for limit in 1..=calls {
            assert_eq!(run(limit), (Some(io::ErrorKind::Interrupted), limit));
        }
    }
}

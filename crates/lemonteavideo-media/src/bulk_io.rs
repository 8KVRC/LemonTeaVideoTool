//! 素材を最後まで読む処理（波形・音声での同期・ラウドネスの測定・文字起こし）の読み込み口 [`open_scan`]。
//! HDD では同じドライブのファイルを順番に読む（`drive_queue`）。
//!
//! [`ReadAhead`] は大きな塊で先読みする読み込み。FFmpeg の通常の読み込みは 32KB ずつなので、
//! 複数のファイルを同時に読むと HDD のヘッドが細かく行き来する。塊ごとにドライブの順番を取って読むと、行き来が塊ごとになる。
//! 塊の大きさは読み方に合わせて変える: 前から続けて読んでいれば最大 `MAX_CHUNK` まで大きく、
//! 大きく読み飛ばすなら（映像の大きなファイルの音声だけを読むとき）使った分に合わせて小さく。

use ffmpeg_next as ff;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::drive_queue::Turn;

/// 一度に読む大きさの上限と下限
pub const MAX_CHUNK: usize = 16 << 20;
const MIN_CHUNK: usize = 256 << 10;
/// これより近い先へ飛ぶときは、シークせずに間も読む（HDD のシーク 1 回は数 MB 読むのと同じくらいかかる）
const SKIP: u64 = 256 << 10;

/// 塊を読む順番を待つ最長の時間（ファイルごとに順番を持つ処理が長く読んでいても、少しずつは進む。中止にも気づける）
const TURN_WAIT: Duration = Duration::from_secs(2);

/// 大きな塊で先読みするファイル
pub struct ReadAhead {
    path: PathBuf,
    file: File,
    len: u64,
    /// ファイルの読み出し位置（OS の）
    file_pos: u64,
    /// `buf` の先頭のファイル上の位置
    buf_pos: u64,
    buf: Vec<u8>,
    /// FFmpeg から見た位置
    cur: u64,
    /// 今の `buf` で読み出した一番先の位置（次の塊の大きさを決める）
    used_end: u64,
    /// 次に読む塊の大きさ
    chunk: usize,
    max_chunk: usize,
}

impl ReadAhead {
    /// `max_chunk`: 一度に読む大きさの上限
    pub fn open(path: &Path, max_chunk: usize) -> io::Result<ReadAhead> {
        let mut o = std::fs::OpenOptions::new();
        o.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_SEQUENTIAL_SCAN: 前から順に読むと OS に伝えて、先読みを大きくしてもらう
            o.custom_flags(0x0800_0000);
        }
        let file = o.open(path)?;
        let len = file.metadata()?.len();
        let max_chunk = max_chunk.max(1);
        Ok(ReadAhead { path: path.to_path_buf(), file, len, file_pos: 0, buf_pos: 0, buf: Vec::new(), cur: 0, used_end: 0, chunk: MIN_CHUNK.min(max_chunk), max_chunk })
    }

    /// `cur` を含むように読み込む
    fn fill(&mut self) -> io::Result<()> {
        let buf_end = self.buf_pos + self.buf.len() as u64;
        // 少し先なら、シークせずに今の位置から続けて読む
        let follows = !self.buf.is_empty() && self.cur >= buf_end && self.cur - buf_end <= SKIP && self.file_pos == buf_end;
        let from = if follows { buf_end } else { self.cur };
        if follows {
            // 続けて読んでいる: 塊を大きく
            self.chunk = (self.chunk * 2).min(self.max_chunk);
        } else if !self.buf.is_empty() {
            // 読み飛ばした: 前の塊で使った分に合わせる
            let used = self.used_end.saturating_sub(self.buf_pos) as usize;
            self.chunk = (used * 2).clamp(MIN_CHUNK.min(self.max_chunk), self.max_chunk);
        }
        if self.file_pos != from {
            self.file.seek(SeekFrom::Start(from))?;
            self.file_pos = from;
        }
        let want = (self.cur - from) as usize + self.chunk;
        // 読む間だけドライブの順番を取る（HDD。ファイルごとに順番を持っている処理がいれば、少し待ってから読む）
        let _turn = crate::drive_queue::wait_turn_for(&self.path, TURN_WAIT);
        self.buf.clear();
        self.buf.resize(want, 0);
        let mut n = 0usize;
        while n < want {
            match self.file.read(&mut self.buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.buf.clear();
                    self.file_pos = u64::MAX; // 次は必ずシークし直す
                    return Err(e);
                }
            }
        }
        self.buf.truncate(n);
        self.buf_pos = from;
        self.file_pos = from + n as u64;
        self.used_end = self.cur;
        Ok(())
    }
}

impl Read for ReadAhead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.cur >= self.len {
            return Ok(0);
        }
        let buf_end = self.buf_pos + self.buf.len() as u64;
        if self.cur < self.buf_pos || self.cur >= buf_end {
            self.fill()?;
        }
        let off = (self.cur - self.buf_pos) as usize;
        if off >= self.buf.len() {
            return Ok(0); // 開いたあとにファイルが短くなった
        }
        let n = out.len().min(self.buf.len() - off);
        out[..n].copy_from_slice(&self.buf[off..off + n]);
        self.cur += n as u64;
        self.used_end = self.used_end.max(self.cur);
        Ok(n)
    }
}

impl Seek for ReadAhead {
    /// 位置を変えるだけ（実際に読むのは次の read のとき。読み込み済みの範囲ならディスクに触らない）
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let t = match pos {
            SeekFrom::Start(x) => x as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.cur as i128 + d as i128,
        };
        if t < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, tr!("負の位置")));
        }
        self.cur = t as u64;
        Ok(self.cur)
    }
}

/// 大きな塊で先読みして開く（`ff::format::input` の代わり）
pub fn input(path: &Path) -> crate::Result<ff::format::context::Input> {
    crate::init();
    let ra = ReadAhead::open(path, MAX_CHUNK)?;
    // FFmpeg 側のバッファは小さくてよい（先読みは ReadAhead がする）
    let io = ff::format::context::StreamIo::from_read_seek_with_capacity(ra, 256 << 10)?;
    let name = path.file_name().and_then(|n| n.to_str());
    Ok(ff::format::input_from_stream(io, name, None)?)
}

/// 音声（`stream_index`。None なら既定の音声）がファイル全体のこの割合より少なければ、ファイルごとに順番に読む
const SPARSE: f64 = 0.05;

/// 素材を最後まで読む処理のために開く。返った `Turn` は読み終えるまで持つ（同じスレッドで）。
/// - 読む音声がファイルのごく一部（8K の元素材など）: ドライブの順番を待ってから、通常の読み込みで（間の映像はシークで飛ばす）
/// - ほぼ全部を読む（プロキシ・音声ファイル）: 待たずに [`ReadAhead`] で（塊ごとに順番を取る。デコードはほかの処理と同時に進む）
///
/// `keep_waiting` は順番を待っている間ときどき呼ぶ。false を返すとやめて Err（中止）
pub fn open_scan(path: &Path, stream_index: Option<usize>, keep_waiting: &mut dyn FnMut() -> bool) -> crate::Result<(ff::format::context::Input, Turn)> {
    crate::init();
    let ictx = crate::open_input(path)?;
    if crate::drive_queue::lane(path) == crate::drive_queue::Lane::Parallel {
        return Ok((ictx, Turn::none()));
    }
    if audio_share(&ictx, stream_index).is_some_and(|r| r < SPARSE) {
        let turn = crate::drive_queue::wait_turn(path, keep_waiting).ok_or_else(|| crate::MediaError::Other(tr!("中止しました").into()))?;
        return Ok((ictx, turn));
    }
    // 塊ごとに順番を取るので、ファイルとしては持たない
    drop(ictx);
    Ok((input(path)?, Turn::none()))
}

/// `AtomicBool` の中止を `keep_waiting` に
pub fn not_cancelled(cancel: &AtomicBool) -> impl FnMut() -> bool + '_ {
    move || !cancel.load(Ordering::Relaxed)
}

/// 読む音声のビットレートが、ファイル全体のどれだけか（調査用。分からなければ None）
pub fn audio_share_of(path: &Path, stream_index: Option<usize>) -> Option<f64> {
    crate::init();
    audio_share(&ff::format::input(path).ok()?, stream_index)
}

/// 読む音声のビットレートが、ファイル全体のどれだけか（分からなければ None）
fn audio_share(ictx: &ff::format::context::Input, stream_index: Option<usize>) -> Option<f64> {
    let st = match stream_index {
        Some(i) => ictx.stream(i)?,
        None => ictx.streams().best(ff::media::Type::Audio)?,
    };
    let total = ictx.bit_rate() as f64;
    // SAFETY: ストリームのパラメーターを読むだけ
    let par = unsafe { &*st.parameters().as_ptr() };
    let mut audio = par.bit_rate as f64;
    if audio <= 0.0 {
        // PCM などで書かれていないとき: サンプルレート x チャンネル数 x 量子化ビット数
        let bits = if par.bits_per_coded_sample > 0 { par.bits_per_coded_sample } else { 16 };
        audio = par.sample_rate as f64 * par.ch_layout.nb_channels as f64 * bits as f64;
    }
    (total > 0.0 && audio > 0.0).then(|| audio / total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_seeks_like_a_file() {
        let p = std::env::temp_dir().join("lemonteavideo_bulk_io_test.bin");
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        // 小さな塊で、塊をまたぐ読み・少し先への飛び・戻り・末尾からを試す
        let mut r = ReadAhead::open(&p, 1000).unwrap();
        let mut b = vec![0u8; 1500];
        let mut got = 0;
        while got < b.len() {
            got += r.read(&mut b[got..]).unwrap();
        }
        assert_eq!(&b[..], &data[..1500]);
        for &t in &[5000u64, 5100, 200, 299_990, 123_456, 10_000] {
            r.seek(SeekFrom::Start(t)).unwrap();
            let mut x = [0u8; 8];
            let n = r.read(&mut x).unwrap();
            assert!(n > 0);
            assert_eq!(&x[..n], &data[t as usize..t as usize + n]);
        }
        assert_eq!(r.seek(SeekFrom::End(0)).unwrap(), data.len() as u64);
        assert_eq!(r.read(&mut b).unwrap(), 0);
        let _ = std::fs::remove_file(&p);
    }
}

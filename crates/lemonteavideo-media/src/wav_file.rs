//! 録音と書き出しのための WAV の書き手。
//!
//! - 長さが決まっていなくても書ける。ときどき `sync` を呼ぶと、途中で落ちても、そこまでは読めるファイルになる
//! - 4 GB を超えたら RF64 にする（頭に、その分の場所を空けておく）

use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// RIFF の大きさの欄に入る上限。これを超えたら RF64
const LIMIT: u64 = u32::MAX as u64;

pub struct WavFile {
    f: BufWriter<std::fs::File>,
    /// 音のデータの始まり
    start: u64,
    /// 書いた音のバイト数
    len: u64,
    block: u64,
    /// 音のデータのあとに足した部分のバイト数
    after: u64,
    /// `fact` のフレーム数の欄の場所（float のとき）
    fact: Option<u64>,
    limit: u64,
}

impl WavFile {
    /// 新しく作る（同じ名前のファイルがあれば、作らずに失敗する）。`bits` は 16・24（3 バイト）・32・64（float だけ）
    pub fn create(path: &Path, rate: u32, channels: u16, bits: u16, float: bool) -> io::Result<WavFile> {
        let f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let block = channels * bits / 8;
        let mut h: Vec<u8> = b"RIFF\0\0\0\0WAVEJUNK\x1c\0\0\0".to_vec();
        h.extend([0; 28]);
        // 16-bit の 2 チャンネルまでは、昔からの形。ほかは、ビット数とスピーカーの組も書く形
        let wide = bits > 16 || channels > 2;
        h.extend(b"fmt ");
        h.extend(if wide { 40u32 } else { 16 }.to_le_bytes());
        h.extend(if wide { 0xfffeu16 } else { 1 }.to_le_bytes());
        h.extend(channels.to_le_bytes());
        h.extend(rate.to_le_bytes());
        h.extend((rate * block as u32).to_le_bytes());
        h.extend(block.to_le_bytes());
        h.extend(bits.to_le_bytes());
        if wide {
            let mask: u32 = match channels {
                1 => 0x4,
                2 => 0x3,
                4 => 0x33,
                6 => 0x3f,
                8 => 0x63f,
                _ => 0,
            };
            h.extend(22u16.to_le_bytes());
            h.extend(bits.to_le_bytes());
            h.extend(mask.to_le_bytes());
            h.extend(if float { 3u16 } else { 1 }.to_le_bytes());
            h.extend([0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
        }
        let fact = float.then(|| {
            h.extend(b"fact\x04\0\0\0\0\0\0\0");
            h.len() as u64 - 4
        });
        h.extend(b"data\0\0\0\0");
        let mut w = WavFile { f: BufWriter::with_capacity(1 << 20, f), start: h.len() as u64, len: 0, block: block as u64, after: 0, fact, limit: LIMIT };
        w.f.write_all(&h)?;
        w.sync()?;
        Ok(w)
    }

    /// 音を足す（隙間なく詰めた、リトルエンディアンのバイト列）
    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.f.write_all(data)?;
        self.len += data.len() as u64;
        Ok(())
    }

    /// 書いたフレーム数
    pub fn frames(&self) -> u64 {
        self.len / self.block
    }

    /// 頭の長さの欄を、今の長さに書き直す（ここまでを、落ちても読めるようにする）
    pub fn sync(&mut self) -> io::Result<()> {
        let end = self.start + self.len;
        let riff = end + self.len % 2 + self.after - 8;
        let big = riff > self.limit;
        let mut put = |at: u64, b: &[u8]| -> io::Result<()> {
            self.f.seek(SeekFrom::Start(at))?;
            self.f.write_all(b)
        };
        if big {
            // 32-bit の欄は全部 1 にして、本当の大きさを ds64 に書く
            put(0, b"RF64\xff\xff\xff\xff")?;
            let mut d = b"ds64\x1c\0\0\0".to_vec();
            for v in [riff, self.len, self.len / self.block] {
                d.extend(v.to_le_bytes());
            }
            d.extend([0; 4]);
            put(12, &d)?;
            put(self.start - 4, &[0xff; 4])?;
        } else {
            put(4, &(riff as u32).to_le_bytes())?;
            put(self.start - 4, &(self.len as u32).to_le_bytes())?;
        }
        if let Some(at) = self.fact {
            put(at, &((self.len / self.block).min(LIMIT) as u32).to_le_bytes())?;
        }
        self.f.seek(SeekFrom::Start(end))?;
        self.f.flush()
    }

    /// 終わりまで書いて閉じる。フレーム数を返す
    pub fn finish(self) -> io::Result<u64> {
        self.finish_with(&[])
    }

    /// 音のデータのあとに、チャンク（曲の情報など。偶数のバイト数）を足して閉じる
    pub fn finish_with(mut self, chunks: &[u8]) -> io::Result<u64> {
        if self.len % 2 == 1 {
            self.f.write_all(&[0])?;
        }
        self.f.write_all(chunks)?;
        self.after = chunks.len() as u64;
        self.sync()?;
        let n = self.frames();
        self.f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 フレームごとに値の分かる音を書いて、FFmpeg で読み直す
    fn round(name: &str, channels: u16, bits: u16, float: bool, limit: u64) -> (Vec<u8>, Vec<Vec<f32>>) {
        let dir = std::env::temp_dir().join(format!("lemonteavideo-wavfile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!("{name}.wav"));
        let _ = std::fs::remove_file(&p);
        let mut w = WavFile::create(&p, 48000, channels, bits, float).unwrap();
        w.limit = limit;
        assert!(WavFile::create(&p, 48000, channels, bits, float).is_err(), "上書きしない");
        for i in 0..4801i32 {
            for c in 0..channels as i32 {
                let v = (i * 3 - 7000) * (c + 1);
                match (bits, float) {
                    (16, _) => w.write(&(v as i16).to_le_bytes()).unwrap(),
                    (24, _) => w.write(&(v * 100).to_le_bytes()[..3]).unwrap(),
                    (64, _) => w.write(&(v as f64 / 32768.0).to_le_bytes()).unwrap(),
                    (_, true) => w.write(&(v as f32 / 32768.0).to_le_bytes()).unwrap(),
                    _ => w.write(&(v * 1000).to_le_bytes()).unwrap(),
                }
            }
            if i == 2000 {
                // 途中で落ちたつもりで読む
                w.sync().unwrap();
                assert_eq!(crate::audio::decode_file(&p, None).unwrap().1[0].len(), 2001, "{name}");
            }
        }
        assert_eq!(w.frames(), 4801);
        assert_eq!(w.finish_with(b"LIST\x0e\0\0\0INFOINAM\x02\0\0\0a\0").unwrap(), 4801);
        let (rate, planes) = crate::audio::decode_file(&p, None).unwrap();
        assert_eq!((rate, planes.len(), planes[0].len()), (48000, channels as usize, 4801), "{name}");
        let b = std::fs::read(&p).unwrap();
        assert_eq!(b.len() % 2, 0);
        // 全体の大きさは、足した部分も入れて
        let whole = if limit == LIMIT { u32::from_le_bytes(b[4..8].try_into().unwrap()) as u64 } else { u64::from_le_bytes(b[20..28].try_into().unwrap()) };
        assert_eq!((whole, &b[b.len() - 22..b.len() - 18]), (b.len() as u64 - 8, &b"LIST"[..]), "{name}");
        std::fs::remove_file(&p).unwrap();
        (b, planes)
    }

    #[test]
    fn written_files_read_back() {
        for (name, ch, bits, float, full) in [("s16", 2, 16, false, 32768.0), ("m24", 1, 24, false, 83886.08), ("s24", 2, 24, false, 83886.08), ("s32", 2, 32, false, 2147483.648), ("f32", 2, 32, true, 32768.0), ("f64", 2, 64, true, 32768.0), ("q24", 4, 24, false, 83886.08)] {
            for limit in [LIMIT, 5000] {
                let (b, p) = round(name, ch, bits, float, limit);
                assert_eq!(&b[..4], if limit == LIMIT { b"RIFF" } else { b"RF64" }, "{name}");
                for (c, x) in p.iter().enumerate() {
                    for (i, v) in x.iter().enumerate() {
                        let want = ((i as i32 * 3 - 7000) * (c as i32 + 1)) as f64 / full;
                        assert!((*v as f64 - want).abs() < 2e-7, "{name} ch{c} {i}: {v} {want}");
                    }
                }
            }
        }
    }
}

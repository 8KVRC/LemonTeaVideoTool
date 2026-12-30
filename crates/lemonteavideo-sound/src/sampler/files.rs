//! 音色のファイルが指す音声ファイル: WAV（くり返しと、もとの高さの記録も）は自前で、ほかは FFmpeg で読む。
//! フォルダの中と、ZIP（`.dslibrary`・`.multisample`）の中のどちらからでも。

use super::Sample;
use crate::Result;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 読んだ音声ファイル
#[derive(Debug)]
pub struct Loaded {
    pub sample: Arc<Sample>,
    /// ファイルに書いてあるくり返し（始まりと終わり。終わりは含まない）
    pub looped: Option<(usize, usize)>,
    /// ファイルに書いてある、もとの高さ（鍵。小数はセント）
    pub root: Option<f32>,
}

/// 音声ファイルの置いてある所
pub enum Place {
    Folder(PathBuf),
    Zip(Zip),
}

impl Place {
    /// 大きさ（バイト）。なければ None
    fn size(&self, name: &str) -> Option<u64> {
        match self {
            Place::Folder(d) => std::fs::metadata(join(d, name)).ok().filter(|m| m.is_file()).map(|m| m.len()),
            Place::Zip(z) => z.find(name).map(|e| e.size as u64),
        }
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        match self {
            Place::Folder(d) => {
                let p = join(d, name);
                std::fs::read(&p).map_err(|e| tf!("{} を開けません: {e}", p.display()))
            }
            Place::Zip(z) => z.read(name),
        }
    }

    /// `names` を全部読む（同じものは 1 度だけ）。読めなかったものは None で、最初の理由も返す
    pub fn load(&self, names: &[String]) -> Result<(HashMap<String, Option<Arc<Loaded>>>, Option<String>)> {
        let mut list: Vec<&String> = names.iter().collect();
        list.sort();
        list.dedup();
        // メモリーに入り切らないものは、読み始める前に断る（圧縮したものは、開くと 2〜3 倍になる）
        let guess: u64 = list.iter().filter_map(|n| Some(self.size(n)? as f64 * if n.to_ascii_lowercase().ends_with(".wav") { 1.6 } else { 3.0 })).sum::<f64>() as u64;
        let room = lemonteavideo_media::cpu::total_memory().unwrap_or(16 << 30) / 2;
        if guess > room {
            return Err(tf!("音色が大きすぎて、メモリーに入り切りません (約 {} GB)", guess >> 30));
        }
        let bad: Mutex<Option<String>> = Mutex::new(None);
        let map = list
            .par_iter()
            .map(|n| {
                let r = self.read(n).and_then(|b| read(&b, n));
                let r = r.map_err(|e| { bad.lock().unwrap().get_or_insert(e); }).ok().map(Arc::new);
                ((*n).clone(), r)
            })
            .collect();
        Ok((map, bad.into_inner().unwrap()))
    }
}

/// フォルダと、ファイルに書いてある場所（区切りは `\` でも `/` でも）
fn join(d: &Path, name: &str) -> PathBuf {
    d.join(name.replace('\\', "/"))
}

/// 音声ファイルの中身を読む
pub fn read(b: &[u8], name: &str) -> Result<Loaded> {
    if let Some(l) = wav(b, name) {
        return Ok(l);
    }
    let (rate, ch) = lemonteavideo_media::audio::decode_memory(b).map_err(|e| format!("{name}: {e}"))?;
    Ok(Loaded { sample: Arc::new(Sample::new(name, rate as f64, ch)), looped: None, root: None })
}

/// WAV（整数と float）。違う形なら None
fn wav(b: &[u8], name: &str) -> Option<Loaded> {
    let u16 = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32 = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    if !matches!(b.get(..4)?, b"RIFF" | b"RF64") || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut fmt, mut data, mut looped, mut root) = (None, None, None, None);
    let mut i = 12;
    while let (Some(id), Some(n)) = (b.get(i..i + 4), u32(i + 4)) {
        let at = i + 8;
        // 書きかけのファイルや、4 GB を超えるものでは、長さが正しくないことがある
        let n = (n as usize).min(b.len() - at);
        match id {
            b"fmt " => {
                let tag = u16(at)?;
                fmt = Some((if tag == 0xfffe { u16(at + 24)? } else { tag }, u16(at + 2)? as usize, u32(at + 4)?, u16(at + 14)?));
            }
            b"data" => data = Some(&b[at..at + n]),
            b"smpl" if n >= 36 => {
                let (note, cents) = (u32(at + 12)?, u32(at + 16)? as f64 / 4294967296.0);
                root = (note < 128).then_some(note as f32 + cents as f32);
                if u32(at + 28)? > 0 && n >= 60 {
                    // 終わりのサンプルも、くり返しに入る決まり
                    looped = Some((u32(at + 44)? as usize, u32(at + 48)? as usize + 1));
                }
            }
            _ => {}
        }
        i = at + n + (n & 1);
    }
    let ((tag, ch, rate, bits), d) = (fmt?, data?);
    let w = bits as usize / 8;
    if ch == 0 || ch > 64 || w == 0 {
        return None;
    }
    let value: fn(&[u8]) -> f32 = match (tag, bits) {
        (1, 8) => |s| (s[0] as f32 - 128.0) / 128.0,
        (1, 16) => |s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
        (1, 24) => |s| (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8388608.0,
        (1, 32) => |s| (i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f64 / 2147483648.0) as f32,
        (3, 32) => |s| f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        (3, 64) => |s| f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
        _ => return None,
    };
    let planes: Vec<Vec<f32>> = (0..ch.min(2)).map(|c| d.chunks_exact(w * ch).map(|f| crate::pcm::real(value(&f[c * w..(c + 1) * w]))).collect()).collect();
    let sample = Sample::new(name, rate as f64, planes);
    let looped = looped.filter(|(a, b)| a < b && *b <= sample.len + 1).map(|(a, b)| (a, b.min(sample.len)));
    Some(Loaded { sample: Arc::new(sample), looped, root })
}

/// 読むだけの ZIP
pub struct Zip {
    data: Vec<u8>,
    list: Vec<Entry>,
}

struct Entry {
    /// 書いてあるままの名前と、比べるための形（小文字・`/` 区切り）
    raw: String,
    name: String,
    method: usize,
    packed: usize,
    size: usize,
    at: usize,
}

fn plain(s: &str) -> String {
    s.replace('\\', "/").trim_start_matches("./").trim_start_matches('/').to_lowercase()
}

impl Zip {
    pub fn open(path: &Path) -> Result<Zip> {
        let data = std::fs::read(path).map_err(|e| tf!("{} を開けません: {e}", path.display()))?;
        Zip::new(data).ok_or_else(|| tr!("音色のファイルが壊れているか、違う形式です").into())
    }

    /// 名前の並びだけを読む（中身は読めない。何 GB もあるファイルでも、すぐに終わる）
    pub fn index(path: &Path) -> Result<Zip> {
        use std::io::{Read, Seek, SeekFrom};
        let io = |e: std::io::Error| tf!("{} を開けません: {e}", path.display());
        let bad = || tr!("音色のファイルが壊れているか、違う形式です").to_string();
        let mut f = std::fs::File::open(path).map_err(io)?;
        let len = f.metadata().map_err(io)?.len();
        let mut part = |from: u64| -> Result<Vec<u8>> {
            f.seek(SeekFrom::Start(from)).map_err(io)?;
            let mut d = Vec::new();
            f.read_to_end(&mut d).map_err(io)?;
            Ok(d)
        };
        let from = len.saturating_sub(1 << 17);
        let tail = part(from)?;
        let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(bad)?;
        let at = tail.get(end + 16..end + 20).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as u64).ok_or_else(bad)?;
        // インデックスの前は、読まずに空けておく（位置はファイルの頭から数えてあるので、引いて直す）
        let mut d = if at < from { part(at)? } else { tail.get((at - from) as usize..).ok_or_else(bad)?.to_vec() };
        let k = d.windows(4).rposition(|w| w == b"PK\x05\x06").ok_or_else(bad)?;
        d.get_mut(k + 16..k + 20).ok_or_else(bad)?.fill(0);
        Zip::new(d).ok_or_else(bad)
    }

    fn new(d: Vec<u8>) -> Option<Zip> {
        let u16 = |i: usize| Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?) as usize);
        let u32 = |i: usize| Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?) as usize);
        let from = d.len().saturating_sub(1 << 17);
        let end = from + d[from..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
        let (count, mut i) = (u16(end + 10)?, u32(end + 16)?);
        let mut list = Vec::new();
        for _ in 0..count {
            if d.get(i..i + 4)? != b"PK\x01\x02" {
                return None;
            }
            let (method, packed, size, n, extra, note, at) = (u16(i + 10)?, u32(i + 20)?, u32(i + 24)?, u16(i + 28)?, u16(i + 30)?, u16(i + 32)?, u32(i + 42)?);
            let raw = String::from_utf8_lossy(d.get(i + 46..i + 46 + n)?).into_owned();
            list.push(Entry { name: plain(&raw), raw, method, packed, size, at });
            i += 46 + n + extra + note;
        }
        Some(Zip { data: d, list })
    }

    /// 名前の並び
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|e| e.raw.as_str())
    }

    fn find(&self, name: &str) -> Option<&Entry> {
        let n = plain(name);
        self.list.iter().find(|e| e.name == n)
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let bad = || tf!("音色のファイルの中に、{name} がありません");
        let e = self.find(name).ok_or_else(bad)?;
        let d = &self.data;
        let u16 = |i: usize| Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?) as usize);
        let get = || {
            let from = e.at + 30 + u16(e.at + 26)? + u16(e.at + 28)?;
            let body = d.get(from..from.checked_add(e.packed)?)?;
            if e.method == 0 {
                return Some(body.to_vec());
            }
            let mut out = Vec::new();
            // 壊れたファイルで、際限なく大きくならないように
            flate2::read::DeflateDecoder::new(body).take((e.size as u64).min(1 << 31)).read_to_end(&mut out).ok()?;
            Some(out)
        };
        get().ok_or_else(bad)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 16 ビットの WAV（くり返しと、もとの高さ付き）
    pub(crate) fn wav16(rate: u32, x: &[Vec<f32>], looped: Option<(u32, u32)>, note: u32) -> Vec<u8> {
        let ch = x.len() as u16;
        let data: Vec<u8> = (0..x[0].len()).flat_map(|i| x.iter().flat_map(move |c| ((c[i] * 32767.0).round() as i16).to_le_bytes())).collect();
        let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        b.extend(16u32.to_le_bytes());
        [1u16, ch].iter().for_each(|v| b.extend(v.to_le_bytes()));
        [rate, rate * 2 * ch as u32].iter().for_each(|v| b.extend(v.to_le_bytes()));
        [2 * ch, 16].iter().for_each(|v| b.extend(v.to_le_bytes()));
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(&data);
        if let Some((s, e)) = looped {
            b.extend(b"smpl");
            b.extend(60u32.to_le_bytes());
            [0, 0, 0, note, 0, 0, 0, 1, 0, 0, 0, s, e, 0, 0].iter().for_each(|v: &u32| b.extend(v.to_le_bytes()));
        }
        let n = b.len() as u32 - 8;
        b[4..8].copy_from_slice(&n.to_le_bytes());
        b
    }

    /// ZIP（1 つおきに圧縮する）
    pub(crate) fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for (i, (name, body)) in files.iter().enumerate() {
            let at = out.len() as u32;
            let packed = if i % 2 == 0 {
                let mut o = Vec::new();
                flate2::read::DeflateEncoder::new(&body[..], flate2::Compression::default()).read_to_end(&mut o).unwrap();
                o
            } else {
                body.clone()
            };
            let method = if i % 2 == 0 { 8u16 } else { 0 };
            let sizes: Vec<u8> = [0u32, packed.len() as u32, body.len() as u32].iter().flat_map(|v| v.to_le_bytes()).collect();
            let n = (name.len() as u16).to_le_bytes();
            out.extend(b"PK\x03\x04\x14\0\0\0");
            out.extend(method.to_le_bytes());
            out.extend([0; 4]);
            out.extend(&sizes);
            out.extend(n);
            out.extend([0; 2]);
            out.extend(name.as_bytes());
            out.extend(&packed);
            list.extend(b"PK\x01\x02\x14\0\x14\0\0\0");
            list.extend(method.to_le_bytes());
            list.extend([0; 4]);
            list.extend(&sizes);
            list.extend(n);
            list.extend([0; 12]);
            list.extend(at.to_le_bytes());
            list.extend(name.as_bytes());
        }
        let (at, n) = (out.len() as u32, files.len() as u16);
        let size = list.len() as u32;
        out.extend(list);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend(n.to_le_bytes());
        out.extend(n.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0; 2]);
        out
    }

    #[test]
    fn sound_files_and_their_loops_are_read() {
        let x: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let w = wav16(44100, &[x.clone(), x.iter().map(|v| -v).collect()], Some((100, 899)), 64);
        let l = read(&w, "a.wav").unwrap();
        assert_eq!((l.looped, l.root, l.sample.len, l.sample.rate, l.sample.data.len()), (Some((100, 900)), Some(64.0), 1000, 44100.0, 2));
        assert!((0..1000).all(|i| (l.sample.data[0][super::super::PAD + i] - x[i]).abs() < 1e-4 && (l.sample.data[1][super::super::PAD + i] + x[i]).abs() < 1e-4));
        // ZIP の中からも、同じものが読める（名前の大文字・小文字と区切りは問わない）
        let z = Place::Zip(Zip::new(zip(&[("Samples/A.wav", w.clone()), ("b/B.WAV", w)])).unwrap());
        let (m, bad) = z.load(&["samples\\a.WAV".into(), "b/b.wav".into(), "none.wav".into()]).unwrap();
        assert!(m["samples\\a.WAV"].as_ref().is_some_and(|l| l.sample.len == 1000) && m["b/b.wav"].is_some() && m["none.wav"].is_none() && bad.unwrap().contains("none.wav"));
        // 壊れた ZIP・WAV では、落ちずに断る
        assert!(Zip::new(vec![0; 100]).is_none() && Zip::new(b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0".to_vec()).is_none());
        assert!(read(b"RIFF\0\0\0\0WAVEfmt \xff\xff\xff\xff", "x.wav").is_err());
    }
}

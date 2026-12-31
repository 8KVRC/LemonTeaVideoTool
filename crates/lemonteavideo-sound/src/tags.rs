//! 書き出すファイルに書く、曲の情報（タグ）とジャケット。
//!
//! | 形式 | 情報 | ジャケット |
//! |---|---|---|
//! | FLAC・Opus | Vorbis コメント | 画像のブロック（Opus は `METADATA_BLOCK_PICTURE` のコメント） |
//! | MP3・AIFF | ID3v2.3（MP3 は ID3v1 も） | APIC |
//! | M4A | ilst（作詞の項目はない） | covr |
//! | WAV | `LIST/INFO` と、`id3 `（ID3v2.3） | `id3 ` の APIC |
//! | WavPack | APEv2 | Cover Art (Front) |
//!
//! FLAC・Opus・M4A は ffmpeg で、ほかはここで書く（ffmpeg の ID3v2 は、コメントを独自の項目にする）。`LIST/INFO` と ID3v1 の文字は、Windows の文字コード
//! （日本語の Windows では CP932）。エクスプローラーのプロパティや昔からのソフトは、いつもそう読む（UTF-8・UTF-16・`CSET` では文字化けし、
//! `id3 ` は読まない。Windows 11 で確かめた）。CP932 にない文字は書けないので、WAV には UTF-16 の ID3v2.3 も並べて入れる

use crate::Result;
use crate::export::Format;
use lemonteavideo_media::encoders::ffmpeg_cmd;
use lemonteavideo_song::Song;
use lemonteavideo_song::model::TAGS;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

pub type Tags = Vec<(String, String)>;

/// ジャケットの一辺の上限。これより大きい画像は、縮めて JPEG にする
pub const SIDE: u32 = 3000;
/// 元のまま入れる、画像のファイルの大きさの上限
const BYTES: usize = 5 << 20;

/// 曲の情報を、`TAGS` の順に。曲名が空なら、曲の名前か `name`
pub fn of(song: &Song, name: &str) -> Tags {
    let title = [&song.name, name].into_iter().map(|n| n.trim()).find(|n| !n.is_empty()).unwrap_or_default().to_string();
    TAGS.iter().filter_map(|(k, _)| Some((k.to_string(), song.tags.get(*k).cloned().or_else(|| (*k == "title").then(|| title.clone()))?))).filter(|t| !t.1.trim().is_empty()).collect()
}

/// ffmpeg に足す引数: (入力, 出力)。音は、いつも 0 番の入力
pub fn args(f: Format, tags: &Tags, cover: Option<&Cover>) -> (Vec<String>, Vec<String>) {
    let s = |v: &[&str]| v.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    match f {
        // `wrap` で書く。ffmpeg には、タグを付けさせない
        Format::Wav => return (vec![], vec![]),
        Format::Wavpack => return (vec![], s(&["-map_metadata", "-1", "-fflags", "+bitexact"])),
        Format::Mp3 => return (vec![], s(&["-map_metadata", "-1", "-id3v2_version", "0", "-write_id3v1", "0"])),
        Format::Aiff => return (vec![], s(&["-map_metadata", "-1", "-write_id3v2", "0"])),
        Format::Flac | Format::Opus | Format::Aac => {}
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    match (f, cover) {
        (Format::Flac | Format::Aac, Some(c)) => {
            a = [s(&["-f", if c.png { "png_pipe" } else { "jpeg_pipe" }, "-i"]), vec![c.file.to_string_lossy().into_owned()]].concat();
            b = s(&["-map", "0:a", "-map", "1:v", "-c:v", "copy", "-disposition:v:0", "attached_pic", "-metadata:s:v:0", "comment=Cover (front)"]);
        }
        (Format::Opus, Some(c)) => {
            a = [s(&["-f", "ffmetadata", "-i"]), vec![c.note.to_string_lossy().into_owned()]].concat();
            b = s(&["-map", "0:a", "-map_metadata", "1"]);
        }
        _ => {}
    }
    // M4A には、作詞の項目がない
    b.extend(tags.iter().filter(|(k, v)| !v.trim().is_empty() && !(f == Format::Aac && k == "lyricist")).flat_map(|(k, v)| ["-metadata".to_string(), format!("{k}={v}")]));
    (a, b)
}

/// 音の前とあとに足すもの（ffmpeg に任せる形式では、空）
#[derive(Default)]
pub struct Wrap {
    head: Vec<u8>,
    /// WAV と AIFF では、チャンクの並び
    pub tail: Vec<u8>,
}

pub fn wrap(f: Format, tags: &Tags, cover: Option<&Cover>) -> Result<Wrap> {
    let tags: Vec<(&str, &str)> = tags.iter().map(|(k, v)| (k.as_str(), v.trim())).filter(|t| !t.1.is_empty()).collect();
    let image = cover.map(|c| std::fs::read(&c.file).map(|d| (c.png, d)).map_err(|e| format!("{}: {e}", c.file.display()))).transpose()?;
    let image = image.as_ref().map(|(p, d)| (*p, d.as_slice()));
    let (mut head, mut tail) = (vec![], vec![]);
    match f {
        Format::Wav => {
            tail = info(&tags);
            chunk(&mut tail, b"id3 ", &id3(&tags, image), u32::to_le_bytes);
        }
        Format::Aiff if !tags.is_empty() || image.is_some() => chunk(&mut tail, b"ID3 ", &id3(&tags, image), u32::to_be_bytes),
        Format::Wavpack => tail = ape(&tags, image),
        Format::Mp3 if !tags.is_empty() || image.is_some() => (head, tail) = (id3(&tags, image), id3v1(&tags).to_vec()),
        _ => {}
    }
    Ok(Wrap { head, tail })
}

impl Wrap {
    /// できたファイル `p` に足す。`other` は、頭に足すときの一時ファイルの場所
    pub fn attach(&self, f: Format, p: &Path, other: &Path) -> std::io::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        if !self.head.is_empty() {
            let mut w = std::fs::File::create(other)?;
            w.write_all(&self.head)?;
            std::io::copy(&mut std::fs::File::open(p)?, &mut w)?;
            w.write_all(&self.tail)?;
            w.sync_all()?;
            drop(w);
            return std::fs::rename(other, p);
        }
        if self.tail.is_empty() {
            return Ok(());
        }
        let mut w = std::fs::OpenOptions::new().write(true).open(p)?;
        let mut len = w.seek(SeekFrom::End(0))?;
        if f == Format::Aiff && len % 2 == 1 {
            w.write_all(&[0])?;
            len += 1;
        }
        w.write_all(&self.tail)?;
        if f == Format::Aiff {
            // 全体の大きさ（FORM）
            w.seek(SeekFrom::Start(4))?;
            w.write_all(&((len + self.tail.len() as u64 - 8) as u32).to_be_bytes())?;
        }
        Ok(())
    }
}

fn mime(png: bool) -> &'static [u8] {
    if png { b"image/png" } else { b"image/jpeg" }
}

/// Windows の文字コード（日本語の Windows では CP932）にした 1 文字。表せなければ None
#[cfg(windows)]
fn letter(c: char) -> Option<Vec<u8>> {
    unsafe extern "system" {
        fn GetACP() -> u32;
        fn WideCharToMultiByte(page: u32, flags: u32, s: *const u16, n: i32, to: *mut u8, len: i32, other: *const u8, used: *mut i32) -> i32;
    }
    // SAFETY: 長さを渡して、その中だけを読み書きさせる
    unsafe {
        let page = GetACP();
        if page == 65001 {
            return Some(c.to_string().into_bytes());
        }
        let mut w = [0u16; 2];
        let n = c.encode_utf16(&mut w).len();
        let (mut b, mut used) = ([0u8; 8], 0);
        let n = WideCharToMultiByte(page, 0, w.as_ptr(), n as i32, b.as_mut_ptr(), 8, std::ptr::null(), &mut used);
        (n > 0 && used == 0).then(|| b[..n as usize].to_vec())
    }
}
#[cfg(not(windows))]
fn letter(c: char) -> Option<Vec<u8>> {
    Some(c.to_string().into_bytes())
}

/// Windows の文字コードにした、1 文字ずつの並び。絵文字は省き、ほかの表せない文字は「?」にする。
/// 読める文字が 1 つも残らなければ、空
fn letters(s: &str) -> Vec<Vec<u8>> {
    // 見た目が同じで、CP932 にはもう片方しかない記号
    let twin = |c: char| match c {
        '〜' => '～',
        '−' => '－',
        '‖' => '∥',
        '—' => '―',
        '¢' => '￠',
        '£' => '￡',
        '¬' => '￢',
        c => c,
    };
    let picture = |c: char| matches!(c as u32, 0x1f000..=0x1faff | 0x2600..=0x27bf | 0x2b00..=0x2bff | 0xfe00..=0xfe0f | 0x200d | 0x20e3 | 0xe0000..=0xe007f);
    let mut out: Vec<Vec<u8>> = Vec::new();
    let (mut real, mut skipped) = (false, false);
    for c in s.trim().chars() {
        let b = match letter(c).or_else(|| letter(twin(c))) {
            Some(b) => {
                real |= c.is_alphanumeric();
                b
            }
            None if picture(c) => {
                skipped = true;
                continue;
            }
            None => vec![b'?'],
        };
        // 絵文字を省いた所の、2 つ続きの空白
        if std::mem::take(&mut skipped) && b == b" " && out.last().is_none_or(|l| l == b" ") {
            continue;
        }
        out.push(b);
    }
    while out.last().is_some_and(|l| l == b" ") {
        out.pop();
    }
    if real { out } else { vec![] }
}

fn ansi(s: &str) -> Vec<u8> {
    letters(s).concat()
}

fn chunk(v: &mut Vec<u8>, id: &[u8; 4], d: &[u8], size: fn(u32) -> [u8; 4]) {
    v.extend(id);
    v.extend(size(d.len() as u32));
    v.extend(d);
    if d.len() % 2 == 1 {
        v.push(0);
    }
}

/// `LIST/INFO` のチャンク
fn info(tags: &[(&str, &str)]) -> Vec<u8> {
    let mut d = b"INFO".to_vec();
    let mut put = |id: &[u8; 4], s: &str| {
        let mut t = ansi(s);
        if t.is_empty() {
            return;
        }
        t.push(0);
        chunk(&mut d, id, &t, u32::to_le_bytes);
    };
    for (k, v) in tags {
        let ids: &[&[u8; 4]] = match *k {
            "title" => &[b"INAM"],
            "artist" => &[b"IART"],
            "album" => &[b"IPRD"],
            "composer" => &[b"IMUS"],
            "lyricist" => &[b"IWRI"],
            "genre" => &[b"IGNR"],
            "date" => &[b"ICRD"],
            // どちらを読むかは、ソフトによって違う
            "track" => &[b"ITRK", b"IPRT"],
            "comment" => &[b"ICMT"],
            _ => &[],
        };
        ids.iter().for_each(|id| put(id, v));
    }
    put(b"ISFT", "LemonTea Video Tool");
    let mut out = Vec::new();
    chunk(&mut out, b"LIST", &d, u32::to_le_bytes);
    out
}

/// ID3v2.3 のタグ（文字は UTF-16）
fn id3(tags: &[(&str, &str)], image: Option<(bool, &[u8])>) -> Vec<u8> {
    let wide = |s: &str| -> Vec<u8> { [0xfeffu16].into_iter().chain(s.encode_utf16()).flat_map(u16::to_le_bytes).collect() };
    let mut d = Vec::new();
    let mut put = |id: &str, b: &[u8]| {
        d.extend(id.as_bytes());
        d.extend((b.len() as u32).to_be_bytes());
        d.extend([0, 0]);
        d.extend(b);
    };
    for (k, v) in tags {
        let id = match *k {
            "title" => "TIT2",
            "artist" => "TPE1",
            "album" => "TALB",
            "album_artist" => "TPE2",
            "composer" => "TCOM",
            "lyricist" => "TEXT",
            "genre" => "TCON",
            "track" => "TRCK",
            "date" => {
                // 年と、あれば日と月（日が先）
                let n: Vec<&str> = v.split(['-', '/', '.', ' ', '年', '月', '日']).filter(|s| !s.is_empty()).collect();
                let digits = |s: &str, a: usize| (a..=a.max(2)).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
                if let Some(y) = n.first().filter(|y| digits(y, 4)) {
                    put("TYER", &[&[1], &wide(y)[..]].concat());
                    if let [_, m, d] = n[..]
                        && digits(m, 1)
                        && digits(d, 1)
                    {
                        put("TDAT", &[&[1], &wide(&format!("{d:0>2}{m:0>2}"))[..]].concat());
                    }
                }
                continue;
            }
            "comment" => {
                put("COMM", &[&[1], &b"XXX"[..], &wide(""), &[0, 0], &wide(v)].concat());
                continue;
            }
            _ => continue,
        };
        put(id, &[&[1], &wide(v)[..]].concat());
    }
    if let Some((png, x)) = image {
        put("APIC", &[&[0], mime(png), &[0, 3, 0], x].concat());
    }
    let n = d.len() as u32;
    let mut out = b"ID3\x03\0\0".to_vec();
    // 大きさは 7 ビットずつ
    out.extend([n >> 21, n >> 14, n >> 7, n].map(|x| x as u8 & 0x7f));
    out.extend(d);
    out
}

/// 昔からの、128 バイトの ID3v1.1
fn id3v1(tags: &[(&str, &str)]) -> [u8; 128] {
    let get = |k: &str| tags.iter().find(|t| t.0 == k).map_or("", |t| t.1);
    let mut b = [0u8; 128];
    b[..3].copy_from_slice(b"TAG");
    // 入り切る所まで（文字の途中で切らない）
    let mut put = |at: usize, len: usize, s: &str| {
        let mut n = at;
        for x in letters(s) {
            if n + x.len() > at + len {
                break;
            }
            b[n..n + x.len()].copy_from_slice(&x);
            n += x.len();
        }
    };
    put(3, 30, get("title"));
    put(33, 30, get("artist"));
    put(63, 30, get("album"));
    put(93, 4, get("date"));
    put(97, 28, get("comment"));
    b[126] = get("track").split('/').next().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
    // ジャンルは番号で決まっているので、「なし」に（本当の名前は ID3v2 に）
    b[127] = 255;
    b
}

/// APEv2 のタグ
fn ape(tags: &[(&str, &str)], image: Option<(bool, &[u8])>) -> Vec<u8> {
    let (mut d, mut n) = (Vec::new(), 0u32);
    let mut put = |k: &str, kind: u32, v: &[u8]| {
        d.extend((v.len() as u32).to_le_bytes());
        d.extend(kind.to_le_bytes());
        d.extend(k.as_bytes());
        d.push(0);
        d.extend(v);
        n += 1;
    };
    for (k, v) in tags {
        let k = match *k {
            "title" => "Title",
            "artist" => "Artist",
            "album" => "Album",
            "album_artist" => "Album Artist",
            "composer" => "Composer",
            "lyricist" => "Lyricist",
            "genre" => "Genre",
            "date" => "Year",
            "track" => "Track",
            "comment" => "Comment",
            _ => continue,
        };
        put(k, 0, v.as_bytes());
    }
    if let Some((png, x)) = image {
        // 中身の前に、ファイルの名前を置く決まり
        put("Cover Art (Front)", 2, &[if png { &b"cover.png\0"[..] } else { b"cover.jpg\0" }, x].concat());
    }
    if n == 0 {
        return vec![];
    }
    let edge = |flags: u32| -> Vec<u8> { [b"APETAGEX".to_vec(), [2000, d.len() as u32 + 32, n, flags, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect()].concat() };
    [edge(0xa000_0000), d.clone(), edge(0x8000_0000)].concat()
}

/// 画像の形式と、大きさ・色の数・向き
#[derive(Clone, Copy, Debug, PartialEq)]
struct Head {
    png: bool,
    size: (u32, u32),
    /// 1 つの点のビット数
    bits: u32,
    /// Exif の向き（1 がそのまま）
    turn: u16,
}

fn head(d: &[u8]) -> Option<Head> {
    let be = |i: usize, n: usize| d.get(i..i + n).map(|b| b.iter().fold(0u32, |a, b| a << 8 | *b as u32));
    if d.starts_with(b"\x89PNG\r\n\x1a\n") && d.get(12..16) == Some(b"IHDR") {
        let (deep, kind) = (be(24, 1)?, be(25, 1)?);
        return Some(Head { png: true, size: (be(16, 4)?, be(20, 4)?), bits: deep * match kind { 2 => 3, 4 => 2, 6 => 4, _ => 1 }, turn: 1 }).filter(|h| h.size.0 > 0 && h.size.1 > 0);
    }
    if !d.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let (mut i, mut turn) = (2, 1);
    loop {
        while be(i, 1)? != 0xff {
            i += 1;
        }
        while be(i, 1)? == 0xff {
            i += 1;
        }
        let kind = be(i, 1)?;
        i += 1;
        if kind == 0 || (0xd0..=0xd8).contains(&kind) || kind == 1 {
            continue;
        }
        let len = be(i, 2)? as usize;
        match kind {
            0xc0..=0xcf if !matches!(kind, 0xc4 | 0xc8 | 0xcc) => {
                let h = Head { png: false, size: (be(i + 5, 2)?, be(i + 3, 2)?), bits: be(i + 2, 1)? * be(i + 7, 1)?, turn };
                return Some(h).filter(|h| h.size.0 > 0 && h.size.1 > 0);
            }
            0xe1 => turn = d.get(i + 2..i + len).and_then(orientation).unwrap_or(turn),
            0xd9 | 0xda => return None,
            _ => {}
        }
        i += len.max(2);
    }
}

/// Exif の、写真の向き
fn orientation(d: &[u8]) -> Option<u16> {
    let t = d.strip_prefix(b"Exif\0\0")?;
    let little = t.starts_with(b"II");
    let get = |i: usize, n: usize| t.get(i..i.checked_add(n)?).map(|b| if little { b.iter().rev().fold(0u32, |a, b| a << 8 | *b as u32) } else { b.iter().fold(0u32, |a, b| a << 8 | *b as u32) });
    let first = get(4, 4)? as usize;
    (0..get(first, 2)? as usize).map(|k| first + 2 + k * 12).find(|i| get(*i, 2) == Some(0x0112)).and_then(|i| get(i + 8, 2)).map(|v| v as u16).filter(|v| (1..=8).contains(v))
}

/// 書き出しに使える形にした、ジャケットの画像（一時ファイル。捨てると消える）
#[derive(Debug)]
pub struct Cover {
    dir: PathBuf,
    /// JPEG か PNG
    file: PathBuf,
    /// Opus に入れる形にしたもの（ffmpeg のメタデータのファイル）
    note: PathBuf,
    pub png: bool,
    pub size: (u32, u32),
    pub bytes: usize,
    /// 縮めるなどして、JPEG に作り直した
    pub remade: bool,
}

impl Drop for Cover {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Cover {
    pub fn new(ffmpeg: &Path, image: &Path) -> Result<Cover> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let d = std::fs::read(image).map_err(|e| tf!("ジャケットの画像 {} を読めません: {e}", image.display()))?;
        let dir = std::env::temp_dir().join(format!("lemonteavideo-cover-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let io = |e: std::io::Error| format!("{}: {e}", dir.display());
        std::fs::create_dir_all(&dir).map_err(io)?;
        let mut c = Cover { file: dir.join("cover.jpg"), note: dir.join("cover.txt"), dir: dir.clone(), png: false, size: (0, 0), bytes: 0, remade: false };
        // JPEG と PNG は、大きすぎなければ元のまま。CMYK と、向きを変えて見せる写真は、見えない・横向きになるプレーヤーがあるので作り直す
        let same = head(&d).filter(|h| h.size.0.max(h.size.1) <= SIDE && d.len() <= BYTES && (h.png || h.bits <= 24) && h.turn == 1);
        let (h, d) = match same {
            Some(h) => (h, d),
            None => {
                let turn = head(&d).map_or(1, |h| h.turn);
                let d = remake(ffmpeg, image, &d, turn, &dir)?;
                c.remade = true;
                (head(&d).ok_or_else(|| tf!("ジャケットの画像 {} を読めません", image.display()))?, d)
            }
        };
        (c.png, c.size, c.bytes) = (h.png, h.size, d.len());
        if h.png {
            c.file = dir.join("cover.png");
        }
        std::fs::write(&c.file, &d).map_err(io)?;
        // `=`・`;`・`#`・`\` は、ffmpeg のメタデータの書き方で特別な文字
        let text = format!(";FFMETADATA1\nMETADATA_BLOCK_PICTURE={}\n", lemonteavideo_plugin::b64::encode(&block(&h, &d)).replace('=', "\\="));
        std::fs::write(&c.note, text).map_err(io)?;
        Ok(c)
    }

    /// 画面に出す小さな絵: (幅, 高さ, RGBA)
    pub fn preview(&self, ffmpeg: &Path, max: u32) -> Result<(u32, u32, Vec<u8>)> {
        let (w, h) = fit(self.size, max);
        let out = ffmpeg_cmd(ffmpeg).args(["-hide_banner", "-v", "error", "-f", if self.png { "png_pipe" } else { "jpeg_pipe" }, "-i"]).arg(&self.file).args(["-frames:v", "1", "-vf", &format!("scale={w}:{h}:flags=area"), "-pix_fmt", "rgba", "-f", "rawvideo", "-"]).output().map_err(|e| tf!("ffmpeg を起動できません: {e}"))?;
        if out.stdout.len() != (w * h * 4) as usize {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok((w, h, out.stdout))
    }
}

/// 縦と横の割合のまま、`max` に収める（大きくはしない）
fn fit((w, h): (u32, u32), max: u32) -> (u32, u32) {
    let s = (max as f64 / w.max(h) as f64).min(1.0);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// 上限に収めた JPEG にする
fn remake(ffmpeg: &Path, image: &Path, d: &[u8], turn: u16, dir: &Path) -> Result<Vec<u8>> {
    // 連番の書き方（%03d）と間違えられない名前に写してから読む
    let ext = image.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or_else(|| "img".into());
    let (from, to) = (dir.join(format!("from.{ext}")), dir.join("made.jpg"));
    let io = |e: std::io::Error| format!("{}: {e}", dir.display());
    std::fs::write(&from, d).map_err(io)?;
    let turn = match turn {
        2 => "hflip,",
        3 => "hflip,vflip,",
        4 => "vflip,",
        5 => "transpose=0,",
        6 => "transpose=1,",
        7 => "transpose=3,",
        8 => "transpose=2,",
        _ => "",
    };
    let filter = format!("{turn}scale='min({SIDE},iw)':'min({SIDE},ih)':force_original_aspect_ratio=decrease:flags=lanczos,format=yuvj444p");
    let out = ffmpeg_cmd(ffmpeg).args(["-hide_banner", "-v", "error", "-y", "-noautorotate", "-i"]).arg(&from).args(["-frames:v", "1", "-an", "-vf", &filter, "-c:v", "mjpeg", "-q:v", "2", "-map_metadata", "-1", "-f", "mjpeg"]).arg(&to).output().map_err(|e| tf!("ffmpeg を起動できません: {e}"))?;
    let made = std::fs::read(&to).unwrap_or_default();
    let _ = (std::fs::remove_file(&from), std::fs::remove_file(&to));
    if !out.status.success() || made.is_empty() {
        return Err(tf!("ジャケットの画像 {} を読めません: {}", image.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(made)
}

/// FLAC の画像のブロックの中身（表紙）
fn block(h: &Head, d: &[u8]) -> Vec<u8> {
    let mime = mime(h.png);
    let mut v = Vec::with_capacity(d.len() + 64);
    v.extend(3u32.to_be_bytes());
    v.extend((mime.len() as u32).to_be_bytes());
    v.extend(mime);
    v.extend(0u32.to_be_bytes());
    [h.size.0, h.size.1, h.bits, 0, d.len() as u32].iter().for_each(|x| v.extend(x.to_be_bytes()));
    v.extend(d);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::Bank;
    use crate::export::{File, Job, Output, aac_encoders, run};
    use crate::render::{Span, Target};
    use lemonteavideo_media::ffmpeg_exe;
    use lemonteavideo_song::Op;
    use lemonteavideo_song::model::Processing;
    use std::sync::atomic::AtomicBool;

    fn tool() -> PathBuf {
        ffmpeg_exe::bundled().or_else(|| option_env!("FFMPEG_DIR").map(|d| Path::new(d).join("bin").join(ffmpeg_exe::EXE))).filter(|p| p.is_file()).unwrap_or_else(ffmpeg_exe::find)
    }

    fn folder(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ltv-tags-{n}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 試しの絵を作る
    fn draw(ffmpeg: &Path, to: &Path, size: &str, more: &[&str]) {
        let tmp = to.with_file_name(format!("draw.{}", to.extension().unwrap().to_string_lossy()));
        let o = ffmpeg_cmd(ffmpeg).args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s={size}"), "-frames:v", "1"]).args(more).arg(&tmp).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        std::fs::rename(&tmp, to).unwrap();
    }

    /// 全部の形式で、情報と画像を読み戻せる
    #[test]
    fn every_format_keeps_the_tags_and_the_cover() {
        let (ffmpeg, dir) = (tool(), folder("all"));
        let image = dir.join("ジャケット %03d.jpg");
        draw(&ffmpeg, &image, "640x480", &["-q:v", "3"]);
        let want = std::fs::read(&image).unwrap();
        let mut e = crate::render::tests::small();
        let text = |k: &str| match k { "date" => "2026".to_string(), "track" => "3/12".into(), "comment" => "1 行め = 「;#\\」".into(), _ => format!("{k} の「値」") };
        e.apply(Op::SetTags { tags: TAGS.iter().map(|t| (t.0.to_string(), Some(text(t.0)))).collect(), cover: Some(Some(image.to_string_lossy().into())) }).unwrap();
        let song = e.song().clone();
        let bank = Bank::new(48000, Processing::Float32, None);
        let outs: Vec<Output> = Format::ALL.into_iter().filter(|f| *f != Format::Aac).map(Output::new).chain(aac_encoders(&ffmpeg).into_iter().map(|a| Output { encoder: Some(a), ..Output::new(Format::Aac) })).collect();
        let outs: Vec<Output> = outs.into_iter().chain([Output { bare: true, ..Output::new(Format::Wav) }]).collect();
        let mut files: Vec<File> = outs.iter().enumerate().map(|(i, o)| File { target: Target::Master, output: o.clone(), path: dir.join(format!("{i}.{}", o.format.ext())) }).collect();
        files.push(File { target: Target::Track(song.tracks[0].id.clone()), output: Output::new(Format::Flac), path: dir.join("パラ.flac") });
        let job = Job { song: &song, bank: &bank, ffmpeg: &ffmpeg, span: Span { from: 0, len: 48000 }, files: files.clone(), tags: of(&song, ""), cover: Some(image.clone()) };
        run(&job, &AtomicBool::new(false), &mut |_| {}).unwrap();
        for f in &files {
            let (name, o) = (f.path.file_name().unwrap().to_string_lossy().into_owned(), &f.output);
            let read = |a: &[&str]| ffmpeg_cmd(&ffmpeg).args(["-v", "error", "-i"]).arg(&f.path).args(a).output().unwrap().stdout;
            let master = f.target == Target::Master;
            let picture = read(&["-map", "0:v?", "-c", "copy", "-f", "image2pipe", "-"]);
            assert_eq!(picture == want, master && o.tagged(), "{name}: {} バイトの画像", picture.len());
            if o.format == Format::Wav {
                // 文字コードが違うので、中のチャンクを直に見る
                let b = std::fs::read(&f.path).unwrap();
                if o.bare {
                    // 音だけ: 頭（RF64 のための場所も）と、音のデータで終わる
                    assert_eq!(b.len() as u64, 12 + 36 + 48 + 12 + 8 + 48000 * 2 * o.depth().bytes());
                    continue;
                }
                let at = b.windows(8).position(|w| w == b"INFOINAM").unwrap() + 12;
                let tail = &b[at..];
                assert!(TAGS.iter().filter(|t| t.0 != "album_artist").all(|(k, _)| tail.windows(ansi(&text(k)).len() + 1).any(|w| w == [ansi(&text(k)), vec![0]].concat())));
                let id = tail.windows(8).position(|w| &w[..4] == b"id3 ").unwrap();
                assert_eq!(&tail[id + 8..id + 13], b"ID3\x03\0");
                assert!(TAGS.iter().all(|(k, _)| { let u: Vec<u8> = text(k).encode_utf16().flat_map(u16::to_le_bytes).collect(); tail[id..].windows(u.len()).any(|w| w == u) }));
                continue;
            }
            // Opus の情報は、音のストリームの方に付く
            let list = String::from_utf8(read(&["-map_metadata", if o.format == Format::Opus { "0:s:0" } else { "0" }, "-f", "ffmetadata", "-"])).unwrap();
            // 読み戻した側の書き方（特別な文字の前に \\）を戻す
            let list = list.replace("\\=", "=").replace("\\;", ";").replace("\\#", "#").replace("\\\\", "\\").to_lowercase();
            for (k, _) in TAGS {
                // 書く所のないもの
                if matches!((o.format, k), (Format::Aac, "lyricist")) {
                    continue;
                }
                let v = if master || k != "title" { text(k) } else { format!("{} - {}", text(k), song.tracks[0].name) };
                assert!(list.contains(&v.to_lowercase()), "{name} {k}: {v}\n{list}");
            }
            if o.format == Format::Mp3 {
                let b = std::fs::read(&f.path).unwrap();
                let v1 = &b[b.len() - 128..];
                assert!(v1.starts_with(b"TAG") && v1[3..].starts_with(&ansi(&text("title"))) && v1[93..97] == *b"2026" && v1[125..] == [0, 3, 255]);
            }
        }
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".part")));
        // 画像がなくなっていたら、何も作らずに断る
        std::fs::remove_file(&image).unwrap();
        std::fs::remove_file(&files[0].path).unwrap();
        assert!(run(&job, &AtomicBool::new(false), &mut |_| {}).unwrap_err().contains("ジャケット"));
        assert!(!files[0].path.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 年月日のいろいろな書き方から、年と日付を取り出す
    #[test]
    fn dates_are_read_in_any_style() {
        let wide = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let has = |b: &[u8], id: &[u8], s: &str| b.windows(4).position(|w| w == id).is_some_and(|i| b[i + 13..].starts_with(&wide(s)));
        for (v, day) in [("2026-12-30", "3012"), ("2026/1/5", "0501"), ("2026年1月5日", "0501"), ("2026", ""), ("2026年", "")] {
            let b = id3(&[("date", v)], None);
            assert!(has(&b, b"TYER", "2026") && has(&b, b"TDAT", day) == !day.is_empty(), "{v}");
        }
        assert!(!has(&id3(&[("date", "いつか")], None), b"TYER", ""));
    }

    /// Windows のプロパティで見るためのファイルを作る（`LTV_TAGS_OUT` のフォルダに。
    /// `cargo test -p lemonteavideo-sound -- --ignored samples_for_the_explorer`）
    #[test]
    #[ignore]
    fn samples_for_the_explorer() {
        let dir = PathBuf::from(std::env::var("LTV_TAGS_OUT").unwrap());
        let ffmpeg = tool();
        let image = dir.join("cover.jpg");
        draw(&ffmpeg, &image, "600x600", &["-q:v", "3"]);
        let e = crate::render::tests::small();
        let bank = Bank::new(48000, Processing::Float32, None);
        for (i, (title, artist)) in [("夜明けの歌 ①㈱髙﨑", "歌い手"), ("絵文字 🎵 テスト ✨", "한국어と日本語"), ("波〜ダッシュ−", "Café é ñ ü"), ("🎵✨", "한국어")].into_iter().enumerate() {
            let tags: Tags = [("title", title), ("artist", artist), ("album", "はじめてのアルバム"), ("album_artist", "いろいろ"), ("composer", "作る人"), ("lyricist", "書く人"), ("genre", "ポップ"), ("date", "2026"), ("track", "3/12"), ("comment", "ひとこと")].map(|(k, v)| (k.to_string(), v.to_string())).to_vec();
            let files = Format::ALL.into_iter().map(|f| File { target: Target::Master, output: Output::new(f), path: dir.join(format!("{i}.{}", f.ext())) }).collect();
            run(&Job { song: e.song(), bank: &bank, ffmpeg: &ffmpeg, span: Span { from: 0, len: 48000 }, files, tags, cover: Some(image.clone()) }, &AtomicBool::new(false), &mut |_| {}).unwrap();
        }
    }

    /// 大きい画像・ほかの形式・横向きの写真は、JPEG に作り直す
    #[test]
    fn awkward_pictures_are_remade() {
        let (ffmpeg, dir) = (tool(), folder("odd"));
        let make = |n: &str, size: &str, more: &[&str]| { let p = dir.join(n); draw(&ffmpeg, &p, size, more); let c = Cover::new(&ffmpeg, &p).unwrap(); (c.size, c.png, c.remade) };
        assert_eq!(make("a.png", "600x500", &[]), ((600, 500), true, false));
        assert_eq!(make("b.png", "4000x2000", &[]), ((3000, 1500), false, true));
        assert_eq!(make("c.bmp", "320x240", &[]), ((320, 240), false, true));
        // 右に 90 度の写真: 縦と横が入れ替わり、上の段が右に来る
        let p = dir.join("d.jpg");
        draw(&ffmpeg, &p, "320x240", &["-vf", "drawbox=0:0:320:120:white:fill,drawbox=0:120:320:120:black:fill", "-q:v", "2"]);
        let mut d = std::fs::read(&p).unwrap();
        let exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut seg = vec![0xff, 0xe1];
        seg.extend((exif.len() as u16 + 2).to_be_bytes());
        seg.extend(exif);
        d.splice(2..2, seg);
        std::fs::write(&p, &d).unwrap();
        assert_eq!(head(&d), Some(Head { png: false, size: (320, 240), bits: 24, turn: 6 }));
        let c = Cover::new(&ffmpeg, &p).unwrap();
        assert_eq!((c.size, c.remade), ((240, 320), true));
        let (w, h, v) = c.preview(&ffmpeg, 160).unwrap();
        assert_eq!((w, h), (120, 160));
        let at = |x: u32, y: u32| v[((y * w + x) * 4) as usize];
        assert!(at(20, 80) < 40 && at(100, 80) > 215, "{} {}", at(20, 80), at(100, 80));
        // 画像でないもの・途中で切れたもの
        for bad in [&b"no"[..], &d[..40], b"\xff\xd8\xff\xe1\xff\xff", b"\x89PNG\r\n\x1a\n"] {
            assert_eq!(head(bad), None);
            std::fs::write(dir.join("x.jpg"), bad).unwrap();
            assert!(Cover::new(&ffmpeg, &dir.join("x.jpg")).is_err());
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// CP932 にない文字の扱い（ほかの文字コードの Windows では、日本語の文字も「?」になる）
    #[test]
    fn letters_outside_the_code_page_are_handled() {
        if letter('あ') != Some(vec![0x82, 0xa0]) {
            return;
        }
        let sjis = lemonteavideo_song::midi::text;
        for (from, to) in [
            ("日本語 ①㈱髙﨑 ～", "日本語 ①㈱髙﨑 ～"),
            ("曲〜名−‖", "曲～名－∥"),
            ("絵文字 🎵 テスト ✨", "絵文字 テスト"),
            ("👨‍👩‍👧家族❤️", "家族"),
            ("한국어と日本語", "???と日本語"),
            ("说明", "?明"),
        ] {
            assert_eq!(sjis(&ansi(from)), to, "{from}");
        }
        // 1 文字も表せなければ、書かない
        assert!(["🎵✨", "한국어", " ", "🎵 - 🎵"].iter().all(|s| ansi(s).is_empty()));
        // 元の文字は、ID3 の方に残る
        let v = wrap(Format::Wav, &vec![("title".into(), "🎵 한국어".into())], None).unwrap().tail;
        let wide: Vec<u8> = "🎵 한국어".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(v.windows(wide.len()).any(|w| w == wide) && !v.windows(4).any(|w| w == b"INAM") && v.len() % 2 == 0);
    }

    /// 昔からの形は、入り切る所まで。文字の途中では切らない
    #[test]
    fn short_tags_are_cut_between_letters() {
        // 「あ」は日本語の Windows、「é」は西欧の Windows で表せる（表せない所では、空になる）
        for one in ["あ", "é", "A"] {
            let long = one.repeat(40);
            let b = id3v1(&[("title", &long), ("artist", "x"), ("track", "7"), ("date", "2026-12-30")]);
            let one = ansi(one);
            let n = if one.is_empty() { 0 } else { 30 / one.len() };
            assert_eq!((&b[..3], &b[3..3 + n * one.len()], &b[93..97], b[126]), (&b"TAG"[..], &one.repeat(n)[..], &b"2026"[..], 7));
            assert!(b[3 + n * one.len()..33].iter().all(|v| *v == 0) && b[33] == b'x' && b[34] == 0);
        }
        assert_eq!(ansi("A"), b"A");
        // 日付は、年と、日・月に分かれる
        let d = id3(&[("date", "2026-12-30")], None);
        let wide = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        assert!(d.windows(8).any(|w| w == wide("2026")) && d.windows(8).any(|w| w == wide("3012")));
        assert!(ape(&[], None).is_empty());
    }

    #[test]
    fn the_title_falls_back_to_the_name() {
        let mut s = Song { name: "名前".into(), ..Default::default() };
        assert_eq!(of(&s, "ファイル"), [("title".to_string(), "名前".to_string())]);
        s.name.clear();
        assert_eq!(of(&s, "ファイル"), [("title".to_string(), "ファイル".to_string())]);
        s.tags = [("title", "曲"), ("artist", "人")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        assert_eq!(of(&s, "ファイル").iter().map(|t| t.1.as_str()).collect::<Vec<_>>(), ["曲", "人"]);
        assert_eq!((fit((1000, 500), 200), fit((100, 50), 200), fit((9000, 1), 90)), ((200, 100), (100, 50), (90, 1)));
    }
}

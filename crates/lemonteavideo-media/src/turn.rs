//! 絵の向き（`core::source::Turn`）: 写真・動画に書かれた向きを調べ、読んだあとの絵を回す。
//!
//! デコード・縮小・GPU からの取り出しは元の向きのまま（速い経路のまま）で行い、できた絵の画素の並びだけを変える。

use crate::video::OutFormat;
use ffmpeg_next::ffi;
use lemonteavideo_core::source::Turn;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// これより大きい絵は、何本かのスレッドで分けて回す（画素の数）
const SPLIT: usize = 1 << 19;

/// 1 枚の面（`w` x `h`、すき間なく並んだもの）を回して `dst` に書く
pub(crate) fn pixels<T: Copy + Send + Sync>(src: &[T], (w, h): (usize, usize), t: Turn, dst: &mut [T]) {
    let (dw, dh) = if t.sideways() { (h, w) } else { (w, h) };
    if dw == 0 || dh == 0 || src.len() < w * h || dst.len() < dw * dh {
        return;
    }
    // できた絵の (x, y) に来る、元の画素の番号
    let from = |x: isize, y: isize| {
        let (w, h) = (w as isize, h as isize);
        let x = if t.mirror { dw as isize - 1 - x } else { x };
        let (sx, sy) = match t.degrees {
            90 => (y, h - 1 - x),
            180 => (w - 1 - x, h - 1 - y),
            270 => (w - 1 - y, x),
            _ => (x, y),
        };
        sy * w + sx
    };
    let base = from(0, 0);
    let (right, down) = (from(1, 0) - base, from(0, 1) - base);
    // 小さなます目ずつ写す（横に倒すと元の絵を縦に読むので、1 行ずつではメモリーの読み直しが増えて遅い）
    const B: usize = 32;
    let band = |y0: usize, rows: &mut [T]| {
        for (k, rows) in rows.chunks_mut(dw * B).enumerate() {
            for x0 in (0..dw).step_by(B) {
                for (j, row) in rows.chunks_mut(dw).enumerate() {
                    let mut i = base + x0 as isize * right + (y0 + k * B + j) as isize * down;
                    for p in &mut row[x0..(x0 + B).min(dw)] {
                        *p = src[i as usize];
                        i += right;
                    }
                }
            }
        }
    };
    let dst = &mut dst[..dw * dh];
    let jobs = if dw * dh >= SPLIT { std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 8) } else { 1 };
    if jobs == 1 {
        return band(0, dst);
    }
    let rows = dh.div_ceil(jobs).next_multiple_of(B);
    std::thread::scope(|s| {
        for (k, part) in dst.chunks_mut(dw * rows).enumerate() {
            let band = &band;
            s.spawn(move || band(k * rows, part));
        }
    });
}

/// 渡す形の絵（`RgbaFrame::data`。`w` x `h`）を回す。4:2:2 は横に倒すと 4:4:0 になって渡せないので、横に倒す素材では使わない
pub(crate) fn apply(data: Vec<u8>, fmt: OutFormat, w: u32, h: u32, t: Turn) -> Vec<u8> {
    if t.is_none() {
        return data;
    }
    fn plane<const N: usize>(src: &[u8], size: (usize, usize), t: Turn, dst: &mut [u8]) {
        pixels(src.as_chunks::<N>().0, size, t, dst.as_chunks_mut::<N>().0);
    }
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0u8; data.len()];
    if fmt.is_rgba() {
        match fmt.is_deep() {
            true => plane::<8>(&data, (w, h), t, &mut out),
            false => plane::<4>(&data, (w, h), t, &mut out),
        }
        return out;
    }
    let ((dx, dy), b) = (fmt.chroma_div(), fmt.sample_bytes());
    let mut at = 0;
    for (w, h) in [(w, h), (w / dx, h / dy), (w / dx, h / dy)] {
        let n = w * h * b;
        let (src, dst) = (&data[at..at + n], &mut out[at..at + n]);
        if b == 2 { plane::<2>(src, (w, h), t, dst) } else { plane::<1>(src, (w, h), t, dst) }
        at += n;
    }
    out
}

/// FFmpeg のフィルター（回さないなら None）
pub(crate) fn filter(t: Turn) -> Option<&'static str> {
    Some(match (t.degrees, t.mirror) {
        (90, false) => "transpose=clock",
        (90, true) => "transpose=cclock_flip",
        (180, false) => "hflip,vflip",
        (180, true) => "vflip",
        (270, false) => "transpose=cclock",
        (270, true) => "transpose=clock_flip",
        (_, true) => "hflip",
        _ => return None,
    })
}

/// 映像の入れ物に付いている向き（スマートフォンの縦の動画など）
///
/// # Safety
/// `par` は、開いている入力のストリームのもの
pub(crate) unsafe fn of_stream(par: *const ffi::AVCodecParameters) -> Turn {
    // SAFETY: 呼ぶ側の約束どおり。付属の情報は、書かれた数だけ読む
    unsafe {
        let par = &*par;
        let list = if par.coded_side_data.is_null() { &[][..] } else { std::slice::from_raw_parts(par.coded_side_data, par.nb_coded_side_data.max(0) as usize) };
        let Some(d) = list.iter().find(|d| d.type_ == ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX && d.size >= 36) else { return Turn::NONE };
        let turn = -ffi::av_display_rotation_get(d.data.cast());
        let turn = if turn.is_finite() { ((turn / 90.0).round() as i32 * 90).rem_euclid(360) } else { 0 };
        // 行列の左上の 2 x 2（a b / c d）。ffmpeg.exe と同じ見分け方: 0・180 度では a と d の符号、90・270 度では c の符号
        let cell = |i: usize| (d.data as *const i32).add(i).read_unaligned();
        let (degrees, mirror) = match turn {
            0 => if cell(4) < 0 { (180, true) } else { (0, false) },
            180 => match (cell(0) < 0, cell(4) < 0) {
                (true, false) => (0, true),
                (false, true) => (180, true),
                _ => (180, false),
            },
            90 => (90, cell(3) > 0),
            _ => (270, cell(3) < 0),
        };
        Turn { degrees, mirror }
    }
}

/// 写真に書かれた向き（EXIF の Orientation。JPEG・PNG・WebP・TIFF）。画素は読まないので、大きな写真でもすぐ終わる
pub fn of_photo(path: &Path) -> Turn {
    let tag = std::fs::File::open(path).ok().and_then(|f| orientation(&mut BufReader::new(f)));
    let (degrees, mirror) = match tag {
        Some(2) => (0, true),
        Some(3) => (180, false),
        Some(4) => (180, true),
        Some(5) => (90, true),
        Some(6) => (90, false),
        Some(7) => (270, true),
        Some(8) => (270, false),
        _ => (0, false),
    };
    Turn { degrees, mirror }
}

/// 素材 `path` に書かれた向き（写真は EXIF、動画は入れ物のメタデータ）
pub fn of_file(path: &Path) -> Turn {
    crate::probe::probe(path).ok().and_then(|i| i.video).map_or(Turn::NONE, |v| v.turn)
}

fn bytes<const N: usize>(r: &mut impl Read) -> Option<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b).ok()?;
    Some(b)
}

/// EXIF の Orientation（1〜8）を探す
fn orientation(r: &mut (impl Read + Seek)) -> Option<u16> {
    let head: [u8; 12] = bytes(r)?;
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return in_tiff(r, 0);
    }
    if head.starts_with(&[0xff, 0xd8]) {
        // JPEG: 印ごとの塊をたどる。絵の始まり（SOS）まで
        let mut at = 2;
        loop {
            r.seek(SeekFrom::Start(at)).ok()?;
            let [mark, kind, a, b] = bytes(r)?;
            if mark != 0xff {
                return None;
            }
            match kind {
                0xff => at += 1, // 埋め草
                0x01 | 0xd0..=0xd8 => at += 2,
                0xd9 | 0xda => return None,
                0xe1 if bytes::<6>(r).as_ref() == Some(b"Exif\0\0") => return in_tiff(r, at + 10),
                _ => at += 2 + u16::from_be_bytes([a, b]).max(2) as u64,
            }
        }
    }
    if head.starts_with(b"\x89PNG") {
        // 絵（IDAT）の手前まで
        let mut at = 8;
        loop {
            r.seek(SeekFrom::Start(at)).ok()?;
            let h: [u8; 8] = bytes(r)?;
            match &h[4..] {
                b"eXIf" => return in_tiff(r, at + 8),
                b"IDAT" | b"IEND" => return None,
                _ => at += 12 + u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64,
            }
        }
    }
    if head.starts_with(b"RIFF") && &head[8..] == b"WEBP" {
        let mut at = 12;
        loop {
            r.seek(SeekFrom::Start(at)).ok()?;
            let h: [u8; 8] = bytes(r)?;
            if &h[..4] == b"EXIF" {
                // JPEG と同じ頭を付けて書くソフトもある
                let named = bytes::<6>(r).as_ref() == Some(b"Exif\0\0");
                return in_tiff(r, at + if named { 14 } else { 8 });
            }
            let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
            at += 8 + n + n % 2;
        }
    }
    None
}

/// `base` から始まる TIFF の形の情報の、最初の一覧（IFD0）から
fn in_tiff(r: &mut (impl Read + Seek), base: u64) -> Option<u16> {
    r.seek(SeekFrom::Start(base)).ok()?;
    let head: [u8; 8] = bytes(r)?;
    let big = match &head[..4] {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let u16_of = |b: [u8; 2]| if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) };
    let u32_of = |b: [u8; 4]| if big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) };
    r.seek(SeekFrom::Start(base + u32_of([head[4], head[5], head[6], head[7]]) as u64)).ok()?;
    for _ in 0..u16_of(bytes(r)?) {
        let e: [u8; 12] = bytes(r)?;
        // Orientation（0x0112）・SHORT（3）
        if u16_of([e[0], e[1]]) == 0x0112 {
            return (u16_of([e[2], e[3]]) == 3).then(|| u16_of([e[8], e[9]]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Turn; 8] = [
        Turn::NONE,
        Turn { degrees: 0, mirror: true },
        Turn { degrees: 90, mirror: false },
        Turn { degrees: 90, mirror: true },
        Turn { degrees: 180, mirror: false },
        Turn { degrees: 180, mirror: true },
        Turn { degrees: 270, mirror: false },
        Turn { degrees: 270, mirror: true },
    ];

    /// 3 x 2 の絵 (012 / 345) を、8 つの向きに
    #[test]
    fn eight_ways() {
        let want: [&[u8]; 8] = [&[0, 1, 2, 3, 4, 5], &[2, 1, 0, 5, 4, 3], &[3, 0, 4, 1, 5, 2], &[0, 3, 1, 4, 2, 5], &[5, 4, 3, 2, 1, 0], &[3, 4, 5, 0, 1, 2], &[2, 5, 1, 4, 0, 3], &[5, 2, 4, 1, 3, 0]];
        for (t, want) in ALL.into_iter().zip(want) {
            let mut out = [9; 6];
            pixels(&[0u8, 1, 2, 3, 4, 5], (3, 2), t, &mut out);
            assert_eq!(out, want, "{t:?}");
        }
    }

    /// 続けて回したもの (`Turn::turned`・`mirrored`) は、1 回ずつ回した絵と同じ
    #[test]
    fn turning_again_matches() {
        let src: Vec<u8> = (0..15).collect();
        let run = |src: &[u8], size: (u32, u32), t: Turn| {
            let mut out = vec![0; src.len()];
            pixels(src, (size.0 as usize, size.1 as usize), t, &mut out);
            (out, t.size(size))
        };
        for t in ALL {
            let (first, size) = run(&src, (5, 3), t);
            for (once, both) in [(ALL[2], t.turned(90)), (ALL[6], t.turned(-90)), (ALL[1], t.mirrored())] {
                assert_eq!(run(&first, size, once), run(&src, (5, 3), both), "{t:?} のあとに {once:?}");
            }
        }
    }

    /// 大きい絵 (分けて回す) も、FFmpeg のフィルターと同じになる
    #[test]
    fn same_as_ffmpeg() {
        use ffmpeg_next as ff;
        crate::init();
        let (w, h) = (1100u32, 902u32);
        let mut f = ff::frame::Video::new(ff::format::Pixel::YUV420P, w, h);
        for p in 0..3 {
            for (i, b) in f.data_mut(p).iter_mut().enumerate() {
                *b = (i * 7 + i / 251 + p * 31) as u8;
            }
        }
        f.set_pts(Some(0));
        let src = crate::video::copy_planes(&f, OutFormat::Yuv420p, w, h);
        for t in ALL {
            let Some(chain) = filter(t) else { continue };
            // copy: 上下の反転は、行を下から読む形の絵を返すので、ふつうの並びに
            let mut pipe = crate::source_fx::FilterPipe::new(w, h, f.format(), ff::Rational::new(1, 25), ff::Rational::new(25, 1), &f, &format!("{chain},copy")).unwrap();
            pipe.push(&f).unwrap();
            pipe.finish().unwrap();
            let mut out = ff::frame::Video::empty();
            assert!(pipe.pull(&mut out));
            let size = t.size((w, h));
            assert_eq!((out.width(), out.height()), size, "{t:?}");
            assert!(crate::video::copy_planes(&out, OutFormat::Yuv420p, size.0, size.1) == apply(src.clone(), OutFormat::Yuv420p, w, h, t), "{t:?}");
        }
    }

    /// 写真に書かれた向きを、どの入れ物からも読む
    #[test]
    fn reads_the_mark_of_photos() {
        let tiff = |o: u16, big: bool| -> Vec<u8> {
            let (u2, u4) = (|v: u16| if big { v.to_be_bytes() } else { v.to_le_bytes() }, |v: u32| if big { v.to_be_bytes() } else { v.to_le_bytes() });
            let mut v = if big { b"MM\0*".to_vec() } else { b"II*\0".to_vec() };
            v.extend(u4(8));
            v.extend(u2(2));
            for (tag, val) in [(0x010f, 1), (0x0112, o)] {
                v.extend([u2(tag), u2(3)].concat());
                v.extend(u4(1));
                v.extend([u2(val), u2(0)].concat());
            }
            v.extend(u4(0));
            v
        };
        let read = |b: Vec<u8>| orientation(&mut std::io::Cursor::new(b));
        for (o, big) in [(6, false), (8, true), (3, true), (5, false)] {
            let t = tiff(o, big);
            assert_eq!(read(t.clone()), Some(o));
            let seg = |kind: u8, body: &[u8]| [&[0xff, kind][..], &(body.len() as u16 + 2).to_be_bytes(), body].concat();
            let exif = [&b"Exif\0\0"[..], &t].concat();
            assert_eq!(read([&[0xff, 0xd8][..], &seg(0xe0, b"JFIF\0..."), &seg(0xe1, b"http://ns.adobe.com/xap/1.0/\0"), &seg(0xe1, &exif), &[0xff, 0xda]].concat()), Some(o));
            let chunk = |name: &[u8], body: &[u8]| [&(body.len() as u32).to_be_bytes()[..], name, body, &[0; 4]].concat();
            assert_eq!(read([&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &[0; 13]), &chunk(b"eXIf", &t), &chunk(b"IDAT", &[])].concat()), Some(o));
            for body in [&t, &exif] {
                let part = |name: &[u8], b: &[u8]| [name, &(b.len() as u32).to_le_bytes(), b, &vec![0; b.len() % 2]].concat();
                assert_eq!(read([&b"RIFF....WEBP"[..], &part(b"VP8 ", &[1, 2, 3]), &part(b"EXIF", body)].concat()), Some(o));
            }
        }
        // 書かれていないもの・壊れたもの
        for b in [vec![], b"GIF89a......".to_vec(), vec![0xff, 0xd8, 0xff, 0xda, 0, 2, 0, 0, 0, 0, 0, 0, 0], [&b"II*\0"[..], &[200, 0, 0, 0, 0, 0, 0, 0]].concat(), vec![0xff, 0xd8, 0xff, 0xe0, 0, 0, 1, 2, 3, 4, 5, 6]] {
            assert_eq!(read(b), None);
        }
    }
}

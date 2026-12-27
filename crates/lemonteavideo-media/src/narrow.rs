//! GPU から 16 ビットの入れ物で取り出した YUV（P010・P012・P016・yuv444p16。値は上の桁に詰まっている）を、8 ビットに丸める。
//!
//! 10 ビットの素材を 8 ビットで読むときに使う。GPU の上（scale_cuda）で 8 ビットにすると端数を捨てるだけなので、少し暗く、緑に寄る。
//! 画素ごとの同じ計算なので、swscale（内部の形式への変換と縮小の用意を通る）より速い。
//! 端数は、swscale の 10 → 8 ビットと同じように 8x8 の網の目で散らす（なだらかな色に段が出ない。端数のない値はそのまま）。

use ffmpeg_next as ff;

/// 網の目 (8x8)。0〜127 の奇数で、平均は 64（7 ビットの端数の四捨五入と同じ）。x と y のビットを交互に並べた、よく散らばる順番
const DITHER: [[u16; 8]; 8] = {
    let mut t = [[0u16; 8]; 8];
    let mut y = 0;
    while y < 8 {
        let mut x = 0;
        while x < 8 {
            let (a, b) = (x ^ y, y);
            // 下のビットほど、上の桁に
            let v = (a & 1) << 5 | (b & 1) << 4 | (a >> 1 & 1) << 3 | (b >> 1 & 1) << 2 | (a >> 2 & 1) << 1 | (b >> 2 & 1);
            t[y][x] = (v * 2 + 1) as u16;
            x += 1;
        }
        y += 1;
    }
    t
};

/// V の網の目を、U とずらす画素の数（同じ所で U と V が同時に切り上がらないように）
const V_SHIFT: usize = 3;

/// 16 ビット → 8 ビット。`d` は網の目の値
#[inline(always)]
fn px(b: [u8; 2], d: u16) -> u8 {
    (((u16::from_le_bytes(b) >> 1) + d) >> 7).min(255) as u8
}

/// 1 行（`N` 個おきに並んだ値の `at` 番目）
#[inline(always)]
fn row<const BYTES: usize>(src: &[u8], out: &mut [u8], at: usize, d: &[u16; 8]) {
    let step = BYTES / 8;
    let (s, rest) = src.as_chunks::<BYTES>();
    let (o, tail) = out.as_chunks_mut::<8>();
    for (s, o) in s.iter().zip(o.iter_mut()) {
        for i in 0..8 {
            o[i] = px([s[i * step + at * 2], s[i * step + at * 2 + 1]], d[i]);
        }
    }
    for (i, v) in tail.iter_mut().enumerate() {
        *v = px([rest[i * step + at * 2], rest[i * step + at * 2 + 1]], d[i]);
    }
}

/// フィルターの形式の名前 `from` から `to` へ、`to_8bit` でできるか
pub(crate) fn can(from: &str, to: crate::video::OutFormat) -> bool {
    use crate::video::OutFormat::*;
    matches!((from, to), ("p010le" | "p012le" | "p016le", Yuv420p) | ("yuv444p16le", Yuv444p))
}

/// 1 行を、上の桁に詰まった 16 ビットから 0〜1023 の 10 ビットに
#[inline(always)]
fn row10<const BYTES: usize>(src: &[u8], out: &mut [u8], at: usize) {
    let step = BYTES / 8;
    let v = |s: &[u8], i: usize| (u16::from_le_bytes([s[i * step + at * 2], s[i * step + at * 2 + 1]]) >> 6).to_le_bytes();
    let (s, rest) = src.as_chunks::<BYTES>();
    let (o, tail) = out.as_chunks_mut::<16>();
    for (s, o) in s.iter().zip(o.iter_mut()) {
        for i in 0..8 {
            [o[i * 2], o[i * 2 + 1]] = v(s, i);
        }
    }
    for (i, o) in tail.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        *o = v(rest, i);
    }
}

/// `src`（`can` の形式）を、同じ大きさの Y・U・V が別の面の 8 ビットにして `out` に書く。使えない形式は false
/// 大きいフレームは `threads` 本までに分ける。`out` の入れ物は使い回す
pub(crate) fn to_8bit(src: &ff::frame::Video, out: &mut ff::frame::Video, threads: usize) -> Result<bool, ff::Error> {
    use ff::format::Pixel;
    let (w, h) = (src.width(), src.height());
    let (pixel, pairs) = match src.format() {
        Pixel::P010LE | Pixel::P012LE | Pixel::P016LE => (Pixel::YUV420P, true),
        Pixel::YUV444P16LE => (Pixel::YUV444P, false),
        _ => return Ok(false),
    };
    if (out.format(), out.width(), out.height()) != (pixel, w, h) {
        *out = ff::frame::Video::new(pixel, w, h);
    }
    // SAFETY: どちらも中身のあるフレーム。out は、ほかから参照されていれば写しに替わる。時刻・色の印などを引き継ぐ前に、
    // 前のコマの付加情報を消す（`av_frame_copy_props` は足すだけ）
    unsafe {
        let o = out.as_mut_ptr();
        let r = ff::ffi::av_frame_make_writable(o);
        if r < 0 {
            return Err(ff::Error::from(r));
        }
        ff::ffi::av_frame_side_data_free(&mut (*o).side_data, &mut (*o).nb_side_data);
        let r = ff::ffi::av_frame_copy_props(o, src.as_ptr());
        if r < 0 {
            return Err(ff::Error::from(r));
        }
    }
    let planes: [(usize, usize, usize); 3] = std::array::from_fn(|p| (out.stride(p), out.plane_width(p) as usize, out.plane_height(p) as usize));
    let to: [Out; 3] = std::array::from_fn(|p| Out(out.data_mut(p).as_mut_ptr()));
    // SAFETY: `out` の 3 つの面（書ける状態にしてある）
    unsafe { fill(src, pairs, false, &to, &planes, threads) };
    Ok(true)
}

/// `src` を、すき間なく並べた Y・U・V（`RgbaFrame::data` の形）で返す。`deep` なら 10 ビット（P010 の値の並べ替えだけ。値は変えない）、
/// そうでなければ `to_8bit` と同じ 8 ビット。使えない形式・奇数の大きさは None
pub(crate) fn to_vec(src: &ff::frame::Video, deep: bool, threads: usize) -> Option<Vec<u8>> {
    use ff::format::Pixel;
    let (w, h) = (src.width() as usize, src.height() as usize);
    let pairs = match src.format() {
        Pixel::P010LE | Pixel::P012LE | Pixel::P016LE if w % 2 == 0 && h % 2 == 0 => true,
        Pixel::YUV444P16LE if !deep => false,
        _ => return None,
    };
    let (cw, ch) = if pairs { (w / 2, h / 2) } else { (w, h) };
    let b = if deep { 2 } else { 1 };
    let mut v: Vec<u8> = Vec::with_capacity((w * h + cw * ch * 2) * b);
    let p = v.as_mut_ptr();
    // SAFETY: 確保した範囲の中の 3 つの面。`fill` がすき間なく全部書いてから、長さを決める
    unsafe {
        let to = [Out(p), Out(p.add(w * h * b)), Out(p.add((w * h + cw * ch) * b))];
        fill(src, pairs, deep, &to, &[(w * b, w, h), (cw * b, cw, ch), (cw * b, cw, ch)], threads);
        v.set_len((w * h + cw * ch * 2) * b);
    }
    Some(v)
}

/// `src` を 8 ビット（`deep` なら 10 ビット）にして `to` に書く。`planes` は面ごとの (行の間隔のバイト数, 幅, 行数)、`pairs` は色差が U・V 交互の面
///
/// # Safety
/// `to` は、それぞれ `planes` の大きさの、書いてよいメモリー
unsafe fn fill(src: &ff::frame::Video, pairs: bool, deep: bool, to: &[Out; 3], planes: &[(usize, usize, usize); 3], threads: usize) {
    let (w, h) = (src.width(), src.height());
    // 横に切った帯 1 つ（`rows` は Y の行。4:2:0 なら偶数で始まる）
    let band = |y0: usize, y1: usize| {
        for (p, &(stride, pw, ph)) in planes.iter().enumerate() {
            let half = pairs && p > 0;
            let (a, b) = if half { (y0 / 2, y1.div_ceil(2).min(ph)) } else { (y0, y1.min(ph)) };
            let (from, at) = match (half, p) {
                (true, _) => (1, p - 1),
                _ => (p, 0),
            };
            let (data, sstride) = (src.data(from), src.stride(from));
            for y in a..b {
                // SAFETY: 面の中の 1 行。帯どうしは行が重ならない
                let o = unsafe { std::slice::from_raw_parts_mut(to[p].0.add(y * stride), if deep { pw * 2 } else { pw }) };
                if deep {
                    let line = &data[y * sstride..];
                    if half { row10::<32>(&line[..pw * 4], o, at) } else { row10::<16>(&line[..pw * 2], o, 0) }
                    continue;
                }
                let mut d = DITHER[y % 8];
                if p == 2 {
                    d.rotate_left(V_SHIFT);
                }
                let line = &data[y * sstride..];
                if half { row::<32>(&line[..pw * 4], o, at, &d) } else { row::<16>(&line[..pw * 2], o, 0, &d) }
            }
        }
    };
    // 1 本に 1 MB より少ないと、分ける手間の方が大きい
    let n = threads.clamp(1, (w as usize * h as usize >> 20).max(1));
    if n == 1 {
        band(0, h as usize);
    } else {
        let part = (h as usize).div_ceil(n).next_multiple_of(16);
        let band = &band;
        std::thread::scope(|s| {
            for y in (part..h as usize).step_by(part) {
                s.spawn(move || band(y, (y + part).min(h as usize)));
            }
            band(0, part.min(h as usize));
        });
    }
}

/// 書く先の面（帯ごとのスレッドに渡す）
struct Out(*mut u8);
// SAFETY: `to_8bit` の中だけで使い、スレッドごとに別の行だけを書く
unsafe impl Sync for Out {}

#[cfg(test)]
mod tests {
    use super::*;
    use ff::format::Pixel;

    /// 網の目は 1〜127 の奇数がちょうど 1 回ずつ
    #[test]
    fn every_threshold_once() {
        let mut v: Vec<u16> = DITHER.iter().flatten().copied().collect();
        v.sort();
        assert_eq!(v, (0..64).map(|i| i * 2 + 1).collect::<Vec<u16>>());
    }

    /// 端数のない値はそのまま、端数のある値は平均が元のまま。どのスレッドの数でも同じ絵で、奇数の大きさも端まで書く
    #[test]
    fn keeps_the_average() {
        for (px, w, h) in [(Pixel::P010LE, 2048u32, 1088u32), (Pixel::YUV444P16LE, 77, 35), (Pixel::P010LE, 83, 41)] {
            for v10 in if w > 100 { vec![65u16, 1022] } else { vec![64, 65, 66, 67, 500, 511, 512, 513, 939, 940, 1020, 1023] } {
                let mut f = ff::frame::Video::new(px, w, h);
                for p in 0..f.planes() {
                    // 面ごとに違う値（P010 の色差は U と V も違う値）
                    for (i, b) in f.data_mut(p).as_chunks_mut::<2>().0.iter_mut().enumerate() {
                        let add = if px == Pixel::P010LE && p == 1 { 1 + (i % 2) as u16 } else { p as u16 };
                        *b = ((v10 + add).min(1023) << 6).to_le_bytes();
                    }
                }
                let mut one = ff::frame::Video::empty();
                assert!(to_8bit(&f, &mut one, 1).unwrap());
                let mut four = ff::frame::Video::empty();
                assert!(to_8bit(&f, &mut four, 4).unwrap());
                for p in 0..3 {
                    let want = (v10 + p as u16).min(1023) as f64 / 4.0;
                    let (pw, ph) = (one.plane_width(p) as usize, one.plane_height(p) as usize);
                    let mut sum = 0u64;
                    // 網の目がちょうど収まる所の平均
                    let (aw, ah) = (pw / 8 * 8, ph / 8 * 8);
                    for y in 0..ph {
                        let (a, b) = (&one.data(p)[y * one.stride(p)..][..pw], &four.data(p)[y * four.stride(p)..][..pw]);
                        assert_eq!(a, b, "{px:?} 面 {p} 行 {y}");
                        for (x, &v) in a.iter().enumerate() {
                            assert!((v as f64 - want).abs() < 1.0, "{px:?} {w}x{h} 面 {p} ({x}, {y}): {want} → {v}");
                            if x < aw && y < ah {
                                sum += v as u64;
                            }
                        }
                    }
                    // 並べた形も同じ
                    if w % 2 == 0 && h % 2 == 0 || px == Pixel::YUV444P16LE {
                        let v = to_vec(&f, false, 3).unwrap();
                        let at: usize = (0..p).map(|q| one.plane_width(q) as usize * one.plane_height(q) as usize).sum();
                        assert!((0..ph).all(|y| v[at + y * pw..][..pw] == one.data(p)[y * one.stride(p)..][..pw]), "{px:?} 面 {p}");
                    }
                    if px == Pixel::P010LE && w % 2 == 0 && h % 2 == 0 {
                        let v = to_vec(&f, true, 3).unwrap();
                        let at: usize = (0..p).map(|q| one.plane_width(q) as usize * one.plane_height(q) as usize).sum();
                        let want = (v10 + p as u16).min(1023);
                        assert!(v.as_chunks::<2>().0[at..][..pw * ph].iter().all(|b| u16::from_le_bytes(*b) == want), "10 ビット {w}x{h} 面 {p}");
                    }
                    let mean = sum as f64 / (aw * ah) as f64;
                    assert!((mean - want.min(255.0)).abs() < 1e-9, "{px:?} {w}x{h} 面 {p}: {want} → 平均 {mean}");
                }
            }
        }
    }

    /// 使えない形式は false で、触らない
    #[test]
    fn leaves_other_formats() {
        let f = ff::frame::Video::new(Pixel::YUV420P10LE, 64, 64);
        let mut out = ff::frame::Video::empty();
        assert!(!to_8bit(&f, &mut out, 4).unwrap());
        assert_eq!(out.width(), 0);
    }
}

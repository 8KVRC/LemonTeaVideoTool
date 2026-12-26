//! フルレンジ (0〜255) の YUV をリミテッド (16〜235・16〜240) に直す。
//!
//! GPU から取り出したフレームに使う。画素ごとの同じ計算なので、swscale（内部の形式への変換と縮小の用意を通る）より速い:
//! 縦長の 8K の書き出しで、swscale では 38 → 26 fps に落ちた。端数は四捨五入（灰色の色差 128 はちょうど 128 のまま）。

use ffmpeg_next as ff;

/// 輝度 8 ビット: 16 + y × 219 / 255（四捨五入）。`(x + 1 + (x >> 8)) >> 8` は x < 65535 で x / 255 と同じ値で、16 ビットの計算だけで済む
#[inline]
fn luma8(y: u8) -> u8 {
    let x = y as u16 * 219 + 127;
    (((x + 1 + (x >> 8)) >> 8) + 16) as u8
}

/// 色差 8 ビット: 128 + (c − 128) × 224 / 255（四捨五入）= (c × 224 + 128 × 31) / 255
#[inline]
fn chroma8(c: u8) -> u8 {
    let x = c as u16 * 224 + 128 * 31 + 127;
    ((x + 1 + (x >> 8)) >> 8) as u8
}

/// 輝度 10 ビット: 64 + y × 876 / 1023（四捨五入。`(x + 1 + (x >> 10)) >> 10` は、ここで使う大きさの x で x / 1023 と同じ値）
#[inline]
fn luma10(y: u16) -> u16 {
    let x = y.min(1023) as u32 * 876 + 511;
    (((x + 1 + (x >> 10)) >> 10) + 64) as u16
}

/// 色差 10 ビット: 512 + (c − 512) × 896 / 1023（四捨五入）= (c × 896 + 512 × 127) / 1023
#[inline]
fn chroma10(c: u16) -> u16 {
    let x = c.min(1023) as u32 * 896 + 512 * 127 + 511;
    ((x + 1 + (x >> 10)) >> 10) as u16
}

fn rows8(d: &mut [u8], chroma: bool) {
    if chroma { d.iter_mut().for_each(|v| *v = chroma8(*v)) } else { d.iter_mut().for_each(|v| *v = luma8(*v)) }
}

fn rows10(d: &mut [u8], chroma: bool) {
    let f = |d: &mut [u8], g: fn(u16) -> u16| d.as_chunks_mut::<2>().0.iter_mut().for_each(|v| *v = g(u16::from_le_bytes(*v)).to_le_bytes());
    if chroma { f(d, chroma10) } else { f(d, luma10) }
}

/// Y・U・V が別の面の 8 ビットか 10 ビット（`bytes` = 1 か 2）のフレームを、その場でリミテッドに直す。
/// 大きいフレームは `threads` 本に分ける。書けないフレーム（写しを作れないとき）は Err
pub(crate) fn to_limited(f: &mut ff::frame::Video, bytes: usize, threads: usize) -> Result<(), ff::Error> {
    // SAFETY: f は中身のあるフレーム。ほかから参照されていれば写しに替わる
    let r = unsafe { ff::ffi::av_frame_make_writable(f.as_mut_ptr()) };
    if r < 0 {
        return Err(ff::Error::from(r));
    }
    let run = if bytes == 1 { rows8 } else { rows10 };
    for p in 0..3 {
        let size = f.stride(p) * f.plane_height(p) as usize;
        in_parts(&mut f.data_mut(p)[..size], threads, |d| run(d, p > 0));
    }
    f.set_color_range(ff::color::Range::MPEG);
    Ok(())
}

/// 画素ごとの同じ計算 `run` を、`threads` 本までに分けて掛ける（1 本に 1 MB より少ないと、分ける手間の方が大きい）
pub(crate) fn in_parts(d: &mut [u8], threads: usize, run: impl Fn(&mut [u8]) + Sync) {
    let n = threads.clamp(1, (d.len() >> 20).max(1));
    if n == 1 {
        return run(d);
    }
    // 1 画素の途中で切らない
    let part = d.len().div_ceil(n).next_multiple_of(64);
    let run = &run;
    std::thread::scope(|s| d.chunks_mut(part).for_each(|c| drop(s.spawn(move || run(c)))));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 全部の値が、割り算を四捨五入した値とちょうど同じ
    #[test]
    fn every_value_is_exact() {
        for v in 0..=255u8 {
            let x = v as f64;
            assert_eq!(luma8(v) as f64, (16.0 + x * 219.0 / 255.0).round(), "Y {v}");
            assert_eq!(chroma8(v) as f64, (128.0 + (x - 128.0) * 224.0 / 255.0 + 1e-9).round(), "C {v}");
        }
        for v in 0..=1023u16 {
            let x = v as f64;
            assert_eq!(luma10(v) as f64, (64.0 + x * 876.0 / 1023.0).round(), "Y10 {v}");
            assert_eq!(chroma10(v) as f64, (512.0 + (x - 512.0) * 896.0 / 1023.0).round(), "C10 {v}");
        }
        assert_eq!((luma8(0), luma8(255), chroma8(0), chroma8(128), chroma8(255)), (16, 235, 16, 128, 240));
        assert_eq!((luma10(0), luma10(1023), chroma10(0), chroma10(512), chroma10(1023)), (64, 940, 64, 512, 960));
    }

    /// 何本に分けても、フレームのどこも 1 回だけ直す
    #[test]
    fn threads_cover_every_pixel_once() {
        for (px, bytes) in [(ff::format::Pixel::YUV420P, 1), (ff::format::Pixel::YUV444P10LE, 2)] {
            let make = || {
                let mut f = ff::frame::Video::new(px, 2050, 1202);
                for p in 0..3 {
                    for (i, v) in f.data_mut(p).iter_mut().enumerate() {
                        *v = if bytes == 2 && i % 2 == 1 { (i / 7 % 4) as u8 } else { (i * 31 % 251) as u8 };
                    }
                }
                f
            };
            let (mut a, mut b) = (make(), make());
            to_limited(&mut a, bytes, 1).unwrap();
            to_limited(&mut b, bytes, 5).unwrap();
            let src = make();
            for p in 0..3 {
                assert_eq!(a.data(p), b.data(p), "{px:?} 面 {p}");
                let (w, s) = (a.plane_width(p) as usize * bytes, a.stride(p));
                for y in [0, 600, a.plane_height(p) as usize - 1] {
                    for x in (0..w).step_by(bytes) {
                        let i = y * s + x;
                        let want = match (bytes, p) {
                            (1, 0) => luma8(src.data(p)[i]) as u16,
                            (1, _) => chroma8(src.data(p)[i]) as u16,
                            (_, 0) => luma10(u16::from_le_bytes([src.data(p)[i], src.data(p)[i + 1]])),
                            _ => chroma10(u16::from_le_bytes([src.data(p)[i], src.data(p)[i + 1]])),
                        };
                        let got = if bytes == 1 { a.data(p)[i] as u16 } else { u16::from_le_bytes([a.data(p)[i], a.data(p)[i + 1]]) };
                        assert_eq!(got, want);
                    }
                }
            }
            assert_eq!(a.color_range(), ff::color::Range::MPEG);
        }
    }
}

//! 素材を RGB にするとき（swscale）の誤差をなくす部品。CPU での合成・外部プラグイン・透過付きの動画・静止画・サムネイルが通る
//! （ふつうの動画の GPU での合成は、YUV のまま送ってシェーダーで計算するので通らない）。
//!
//! - 既定の速い計算は切り捨てで、4:2:0 などの YUV → RGB が 1〜2 段暗いほうへずれる。`FLAGS` を付けると 0.5 段未満になる。
//!   同じ大きさの 4K では 1 → 30 ミリ秒と重くなるので、`threads` 本に分ける（縮めるときは、分ければ既定の計算とほぼ同じ速さ。i9-14900K の
//!   4K の CPU での合成は、12 本に分けて 5.3 → 5.7 秒（180 コマ）、10 ビットは 8.1 → 8.0 秒）
//! - 16 ビット・float の RGB に出すと、元の形式によって白が 0.4% まで低くなる（65535 ではなく 65283 など。不透明度も同じくらい欠ける）。
//!   小さな白い絵を同じ形式どうしで変換して、白が何になるかを測り（`gains`）、その分を掛け直す（`widen`）。FFmpeg が直ったら 1 倍になる

use crate::video::{Matrix, Sws};
use ff::format::Pixel;
use ff::software::scaling::Flags;
use ffmpeg_next as ff;

pub(crate) const FLAGS: Flags = Flags::ACCURATE_RND.union(Flags::FULL_CHR_H_INT).union(Flags::FULL_CHR_H_INP);
/// `FLAGS` の、フィルター（`scale`）での書き方。縮め方は、フィルターの既定の bicubic
pub(crate) const FILTER_FLAGS: &str = "bicubic+accurate_rnd+full_chroma_int+full_chroma_inp";

/// `w` x `h` に出すときのスレッドの数（小さいと、分ける手間の方が大きい）
pub(crate) fn threads(w: u32, h: u32) -> usize {
    match w as u64 * h as u64 {
        0..200_000 => 1,
        200_000..2_000_000 => crate::cpu::filter_threads(),
        _ => crate::cpu::convert_threads(),
    }
}

/// 16 ビット・float にしたあとの、RGB と不透明度に掛ける数
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Gains {
    pub rgb: f32,
    pub alpha: f32,
}

impl Default for Gains {
    fn default() -> Self {
        Gains { rgb: 1.0, alpha: 1.0 }
    }
}

/// 同じ変換（形式・範囲・行列・大きさを変えるか）で白がいくつになるかを測って、掛ける数を決める。測れない形式は 1 倍
pub(crate) fn gains(src: Pixel, dst: Pixel, full: bool, matrix: Option<Matrix>, scaled: bool) -> Gains {
    const N: u32 = 64;
    let n = if scaled { N * 3 / 4 } else { N };
    let measure = || {
        let mut out = ff::frame::Video::empty();
        Sws::plain((src, N, N), (dst, n, n), Flags::BICUBIC, full, matrix).ok()?.run(&white(src, N, full)?, &mut out).ok()?;
        let c = n as usize / 2;
        Some(match dst {
            Pixel::RGBA64LE => {
                let o = c * out.stride(0) + c * 8;
                let v = |k: usize| u16::from_le_bytes([out.data(0)[o + k * 2], out.data(0)[o + k * 2 + 1]]) as f32 / 65535.0;
                ((v(0) + v(1) + v(2)) / 3.0, v(3))
            }
            // 面の順は G・B・R・A
            Pixel::GBRAPF32LE => {
                let v = |p: usize| {
                    let o = c * out.stride(p) + c * 4;
                    f32::from_le_bytes([0, 1, 2, 3].map(|i| out.data(p)[o + i]))
                };
                ((v(0) + v(1) + v(2)) / 3.0, v(3))
            }
            _ => return None,
        })
    };
    // 大きく違うのは、白い絵の作り方が合わない形式（直さない）
    let k = |v: f32| if (0.98..1.0).contains(&v) { 1.0 / v } else { 1.0 };
    measure().map_or(Gains::default(), |(rgb, alpha)| Gains { rgb: k(rgb), alpha: k(alpha) })
}

/// 白くて不透明な絵。パレット・float などは None
fn white(px: Pixel, n: u32, full: bool) -> Option<ff::frame::Video> {
    flat(px, n, |k, depth| {
        let most = ((1u32 << depth) - 1) as u16;
        match k {
            Part::Chroma => 1 << (depth - 1),
            Part::Luma if !full => 235 << (depth - 8),
            _ => most,
        }
    })
}

/// 画素の値の種類（`flat`）
#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Luma,
    /// 白黒の形式の値（いつもフルレンジ。swscale と同じ）
    Gray,
    Chroma,
    /// RGB の 0・1・2 番目
    Rgb(usize),
    Alpha,
}

/// 全部の画素が同じ値の絵を、形式の説明（面・並び・深さ）から作る。`value` は、値の種類と深さ（ビット）から値を決める
fn flat(px: Pixel, n: u32, value: impl Fn(Part, u32) -> u16) -> Option<ff::frame::Video> {
    use ff::ffi::{AV_PIX_FMT_FLAG_ALPHA, AV_PIX_FMT_FLAG_BAYER, AV_PIX_FMT_FLAG_BITSTREAM, AV_PIX_FMT_FLAG_FLOAT, AV_PIX_FMT_FLAG_HWACCEL, AV_PIX_FMT_FLAG_PAL, AV_PIX_FMT_FLAG_RGB};
    // SAFETY: FFmpeg の静的な表を読むだけ
    let d = unsafe { ff::ffi::av_pix_fmt_desc_get(px.into()).as_ref()? };
    let has = |f| d.flags & f as u64 != 0;
    if [AV_PIX_FMT_FLAG_PAL, AV_PIX_FMT_FLAG_BITSTREAM, AV_PIX_FMT_FLAG_HWACCEL, AV_PIX_FMT_FLAG_BAYER, AV_PIX_FMT_FLAG_FLOAT].into_iter().any(has) {
        return None;
    }
    let count = d.nb_components as usize;
    let (rgb, alpha) = (has(AV_PIX_FMT_FLAG_RGB), has(AV_PIX_FMT_FLAG_ALPHA));
    let mut f = ff::frame::Video::new(px, n, n);
    // `av_write_image_line2` は、前の値に足し込む
    (0..f.planes()).for_each(|p| f.data_mut(p).fill(0));
    for c in 0..count {
        let depth = d.comp[c].depth as u32;
        let part = match c {
            _ if alpha && c + 1 == count => Part::Alpha,
            _ if rgb => Part::Rgb(c),
            0 if count <= 2 => Part::Gray,
            0 => Part::Luma,
            _ => Part::Chroma,
        };
        if !(1..=16).contains(&depth) || !rgb && depth < 8 {
            return None;
        }
        let (w, h) = if part == Part::Chroma { (n >> d.log2_chroma_w, n >> d.log2_chroma_h) } else { (n, n) };
        let line = vec![value(part, depth); w as usize];
        for y in 0..h as i32 {
            // SAFETY: f は px の n x n のフレームで、面・行・幅はその中
            unsafe {
                let p = &mut *f.as_mut_ptr();
                ff::ffi::av_write_image_line2(line.as_ptr().cast(), p.data.as_mut_ptr(), p.linesize.as_ptr(), d, 0, y, c as i32, w as i32, 2);
            }
        }
    }
    Some(f)
}

/// 16 ビットの RGBA のフレームに `g` を、その場で掛ける。大きいフレームは `threads` 本に分ける
pub(crate) fn widen(f: &mut ff::frame::Video, g: Gains, threads: usize) -> Result<(), ff::Error> {
    if g == Gains::default() || f.format() != Pixel::RGBA64LE {
        return Ok(());
    }
    // SAFETY: f は中身のあるフレーム。ほかから参照されていれば写しに替わる
    let r = unsafe { ff::ffi::av_frame_make_writable(f.as_mut_ptr()) };
    if r < 0 {
        return Err(ff::Error::from(r));
    }
    let k = |v: f32| ((v - 1.0) * 65536.0).round() as u32;
    let k = [k(g.rgb), k(g.rgb), k(g.rgb), k(g.alpha)];
    let size = f.stride(0) * f.height() as usize;
    crate::full_range::in_parts(&mut f.data_mut(0)[..size], threads, |d| {
        for p in d.as_chunks_mut::<8>().0 {
            for (v, k) in p.as_chunks_mut::<2>().0.iter_mut().zip(k) {
                let x = u16::from_le_bytes(*v) as u32;
                *v = ((x + ((x * k + 32768) >> 16)).min(65535) as u16).to_le_bytes();
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 色 `c`（YUV は 8 ビットの値、RGB は 0〜255）で塗った、不透明な絵
    fn paint(px: Pixel, n: u32, c: [f64; 3]) -> ff::frame::Video {
        let count = std::cell::Cell::new(0);
        flat(px, n, |k, depth| {
            let most = ((1u32 << depth) - 1) as f64;
            let v = match k {
                Part::Alpha => most,
                Part::Rgb(i) => c[i] / 255.0 * most,
                Part::Luma | Part::Gray => c[0] * (1u32 << (depth - 8)) as f64,
                Part::Chroma => c[count.replace(count.get() + 1) + 1] * (1u32 << (depth - 8)) as f64,
            };
            v.round() as u16
        })
        .unwrap()
    }

    /// どの形式・範囲・行列・大きさから読んでも、暗い色から白まで、計算した RGB になる（8 ビットは四捨五入の分、16 ビットはほぼ 0）。
    /// 不透明な所は、ちょうど不透明
    #[test]
    fn every_format_is_exact() {
        crate::init();
        let yuv: [[f64; 3]; 9] = [[16.0, 128.0, 128.0], [19.0, 130.0, 130.0], [24.0, 126.0, 131.0], [60.0, 140.0, 120.0], [90.0, 110.0, 150.0], [126.0, 128.0, 128.0], [180.0, 100.0, 140.0], [220.0, 135.0, 120.0], [235.0, 128.0, 128.0]];
        let rgb: [[f64; 3]; 5] = [[0.0; 3], [10.0, 8.0, 14.0], [60.0, 90.0, 40.0], [200.0, 120.0, 90.0], [255.0; 3]];
        use Pixel::*;
        let list = [
            (YUV420P, false), (YUV420P, true), (YUVJ420P, true), (NV12, false), (P010LE, false), (YUV422P, false), (YUV422P10LE, false), (YUV444P, false), (YUV420P10LE, false), (YUV420P10LE, true),
            (YUV444P12LE, false), (YUVA420P, false), (YUVA444P10LE, false), (YUVA444P12LE, false), (YUV444P16LE, false), (RGB24, false), (RGBA, false), (GBRP10LE, false), (GBRAP12LE, false), (RGB48LE, false),
        ];
        let mut worst = [(0.0f64, String::new()), (0.0, String::new())];
        for (px, full) in list {
            let is_rgb = matches!(px, RGB24 | RGBA | GBRP10LE | GBRAP12LE | RGB48LE);
            for m in [Matrix::Bt709, Matrix::Bt601, Matrix::Bt2020] {
                let (kr, kb) = match m {
                    Matrix::Bt709 => (0.2126, 0.0722),
                    Matrix::Bt601 => (0.299, 0.114),
                    Matrix::Bt2020 => (0.2627, 0.0593),
                };
                if is_rgb && m != Matrix::Bt709 {
                    continue;
                }
                for (deep, dst) in [(false, RGBA), (true, RGBA64LE)] {
                    for (n, o) in [(64, 64), (64, 48), (640, 640), (720, 512)] {
                        let mut s = Sws::new((px, n, n), (dst, o, o), Flags::LANCZOS, full, (!is_rgb).then_some(m)).unwrap();
                        let mut out = ff::frame::Video::empty();
                        for c in if is_rgb { &rgb[..] } else { &yuv[..] } {
                            // 大きいほうは、スレッドを分けることだけを確かめる
                            if n > 64 && c[0] != 60.0 {
                                continue;
                            }
                            let want = if is_rgb {
                                *c
                            } else {
                                // フルレンジの白は 255・1023 で、8 ビットの値の 4 倍ではない
                                let most = if px == YUV420P10LE { 1023.0 / 4.0 } else { 255.0 };
                                let (y, u, v) = if full { (c[0] / most, (c[1] - 128.0) / most, (c[2] - 128.0) / most) } else { ((c[0] - 16.0) / 219.0, (c[1] - 128.0) / 224.0, (c[2] - 128.0) / 224.0) };
                                let (r, b) = (y + 2.0 * (1.0 - kr) * v, y + 2.0 * (1.0 - kb) * u);
                                [r, (y - kr * r - kb * b) / (1.0 - kr - kb), b].map(|x| x.clamp(0.0, 1.0) * 255.0)
                            };
                            s.run(&paint(px, n, *c), &mut out).unwrap();
                            for (x, y) in [(0, 0), (o / 2, o / 2), (o - 1, o - 1), (o / 3, o - 1)] {
                                let at = |k: usize| {
                                    let i = y as usize * out.stride(0) + (x as usize * 4 + k) * if deep { 2 } else { 1 };
                                    if deep { u16::from_le_bytes([out.data(0)[i], out.data(0)[i + 1]]) as f64 / 257.0 } else { out.data(0)[i] as f64 }
                                };
                                let off = (0..3).map(|k| (at(k) - want[k]).abs()).fold(0.0, f64::max);
                                let what = format!("{px:?} フルレンジ {full} {m:?} → {dst:?} {n} → {o} 色 {c:?}: {:.2} {:.2} {:.2} (正しくは {want:.2?})", at(0), at(1), at(2));
                                if off > worst[deep as usize].0 {
                                    worst[deep as usize] = (off, what.clone());
                                }
                                // 8 ビットは四捨五入の分。RGB の 12 ビットからは、swscale の丸め方で 1 段違うことがある
                                assert!(off < if deep { 0.3 } else if is_rgb { 1.01 } else { 1.0 }, "{what}");
                                assert!((at(3) - 255.0).abs() < 0.01, "{what}: 不透明度 {}", at(3));
                            }
                        }
                    }
                }
            }
        }
        println!("いちばん大きいずれ: 8 ビット {:?}、16 ビット {:?}", worst[0], worst[1]);
    }

    /// 掛ける数を何本に分けても同じで、白を超えない
    #[test]
    fn widen_is_the_same_in_parts() {
        let make = || {
            let mut f = ff::frame::Video::new(Pixel::RGBA64LE, 1000, 700);
            f.data_mut(0).iter_mut().enumerate().for_each(|(i, v)| *v = (i * 37 % 256) as u8);
            f
        };
        let g = Gains { rgb: 65535.0 / 65283.0, alpha: 1.0 };
        let (mut a, mut b) = (make(), make());
        widen(&mut a, g, 1).unwrap();
        widen(&mut b, g, 5).unwrap();
        assert!(a.data(0) == b.data(0));
        let mut f = ff::frame::Video::new(Pixel::RGBA64LE, 8, 8);
        for (v, want) in [(0u16, 0u16), (32641, 32767), (65283, 65535), (65535, 65535)] {
            f.data_mut(0).as_chunks_mut::<2>().0.iter_mut().for_each(|p| *p = v.to_le_bytes());
            widen(&mut f, g, 1).unwrap();
            assert_eq!(f.data(0)[..8].as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p)).collect::<Vec<_>>(), [want, want, want, v]);
        }
    }
}

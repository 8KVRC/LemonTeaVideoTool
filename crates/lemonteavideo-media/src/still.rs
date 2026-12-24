//! 静止画を色の情報（伝達関数・原色）つきで、32-bit float の RGBA として読む（HDR の静止画のため）。
//!
//! 読める形式は同梱の FFmpeg のデコーダーによる: PNG（cICP の PQ / HLG のタグ、16 ビット）、AVIF（AV1。dav1d）、
//! JPEG XL（libjxl）、HEIF / HEIC（HEVC。FFmpeg の HEIF の読み込み）、OpenEXR（直線の float）、Radiance HDR（直線の float）、
//! TIFF・JPEG・WebP など SDR の画像。
//! 値は伝達関数のかかったまま（PQ・HLG・sRGB の信号の値。直線の形式は直線の値で 1.0 = SDR の白）で返し、
//! タイムラインの色への変換は合成の側（`lemonteavideo_render::hdr`）で行う。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::path::Path;

/// 伝達関数（ガンマ）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trc {
    /// SDR（sRGB・BT.709 など。sRGB の曲線として扱う）
    Sdr,
    /// HDR の PQ（SMPTE ST 2084）
    Pq,
    /// HDR の HLG（ARIB STD-B67）
    Hlg,
    /// 直線（OpenEXR・Radiance HDR。1.0 = SDR の白）
    Linear,
}

/// 原色（色域）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primaries {
    Bt709,
    Bt2020,
    /// Display P3（D65）
    P3,
}

/// 読んだ静止画（RGBA。ストレートアルファ。値は `trc` の信号の値）
#[derive(Debug, Clone)]
pub struct Still {
    pub width: u32,
    pub height: u32,
    /// 元の大きさ（縮める前。素材の映像の処理（クロップ・画素の縦横比）のあと）
    pub src_size: (u32, u32),
    pub data: Vec<f32>,
    pub trc: Trc,
    pub primaries: Primaries,
}

impl Still {
    /// HDR の画像か（PQ・HLG、または直線の float で 1 を超える値がある）
    pub fn is_hdr(&self) -> bool {
        match self.trc {
            Trc::Pq | Trc::Hlg => true,
            Trc::Linear => self.data.chunks(4).any(|p| p[0] > 1.0 || p[1] > 1.0 || p[2] > 1.0),
            Trc::Sdr => false,
        }
    }
}

/// FFmpeg の列挙（pixfmt.h）から: trc 16 = smpte2084、18 = arib-std-b67、8 = linear / primaries 9 = bt2020、12 = smpte432 (P3 D65)
fn trc_of(trc: i32, codec: &str) -> Trc {
    match trc {
        16 => Trc::Pq,
        18 => Trc::Hlg,
        8 => Trc::Linear,
        // タグのない直線の形式
        _ if codec == "exr" || codec == "hdr" => Trc::Linear,
        _ => Trc::Sdr,
    }
}

fn primaries_of(p: i32, trc: Trc) -> Primaries {
    match p {
        9 => Primaries::Bt2020,
        11 | 12 => Primaries::P3,
        1 => Primaries::Bt709,
        // タグがなければ、PQ・HLG は BT.2020、ほかは BT.709
        _ if matches!(trc, Trc::Pq | Trc::Hlg) => Primaries::Bt2020,
        _ => Primaries::Bt709,
    }
}

/// `max_w` x `max_h` に収まる大きさ（縦横比を保つ。拡大はしない）
fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if max_w == 0 || max_h == 0 || (w <= max_w && h <= max_h) {
        return (w.max(1), h.max(1));
    }
    let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1))
}

/// HDR かもしれない静止画の形式か（拡張子で。PNG・AVIF・HEIF・JPEG XL・OpenEXR・Radiance HDR・TIFF）
pub fn may_be_hdr(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "png" | "avif" | "heic" | "heif" | "jxl" | "exr" | "hdr" | "tif" | "tiff")
}

/// 静止画を読む（`max_w` x `max_h` に収まる大きさに縮める。0 なら元の大きさ）
pub fn decode(path: &Path, max_w: u32, max_h: u32) -> Result<Still> {
    init();
    let mut ictx = ff::format::input(path)?;
    let st = ictx.streams().best(ff::media::Type::Video).ok_or_else(|| MediaError::Other(tf!("映像がありません: {}", path.display())))?;
    let idx = st.index();
    let ctx = ff::codec::context::Context::from_parameters(st.parameters())?;
    let codec = ctx.id().name().to_string();
    let par_trc = unsafe { (*st.parameters().as_ptr()).color_trc as i32 };
    let par_pri = unsafe { (*st.parameters().as_ptr()).color_primaries as i32 };
    let mut dec = ctx.decoder().video()?;
    let mut frame = ff::frame::Video::empty();
    let mut got = false;
    for (s, packet) in ictx.packets() {
        if s.index() != idx {
            continue;
        }
        dec.send_packet(&packet)?;
        if dec.receive_frame(&mut frame).is_ok() {
            got = true;
            break;
        }
    }
    if !got {
        dec.send_eof()?;
        got = dec.receive_frame(&mut frame).is_ok();
    }
    if !got {
        return Err(MediaError::Other(tf!("画像を読めません: {}", path.display())));
    }
    // フレームの色の情報（なければストリームの情報）
    let (f_trc, f_pri, f_space, f_range) = unsafe {
        let p = frame.as_ptr();
        ((*p).color_trc as i32, (*p).color_primaries as i32, (*p).colorspace as i32, (*p).color_range as i32)
    };
    let trc = trc_of(if f_trc != 2 && f_trc != 0 { f_trc } else { par_trc }, &codec);
    let primaries = primaries_of(if f_pri != 2 && f_pri != 0 { f_pri } else { par_pri }, trc);
    // 素材の映像の処理（クロップ・画素の縦横比など。`source_fx`）
    let (mut w, mut h) = (frame.width(), frame.height());
    if let Some(fx) = crate::source_fx::lookup(path).filter(|f| !f.is_identity()) {
        let shape = lemonteavideo_core::source::StreamShape { width: w, height: h, frame_rate: lemonteavideo_core::Rational::integer(25) };
        if let Some(chain) = crate::source_fx::lavfi_chain(&fx, shape, None) {
            let mut pipe = crate::source_fx::FilterPipe::new(w, h, frame.format(), ff::Rational::new(1, 25), ff::Rational::new(25, 1), &frame, &chain)?;
            frame.set_pts(Some(0));
            pipe.push(&frame)?;
            pipe.finish()?;
            let mut out = ff::frame::Video::empty();
            if pipe.pull(&mut out) {
                frame = out;
            }
        }
        // 画素の縦横比は出す大きさで反映する
        let o = fx.output(shape);
        (w, h) = (o.width, o.height);
    }
    let (fw, fh) = (frame.width(), frame.height());
    let (ow, oh) = fit(w, h, max_w, max_h);
    // 32-bit float の面（OpenEXR・Radiance HDR）: swscale は 1 を超える値を切り詰めるので、面をそのまま読んで縮小も自分で行う
    if let Some(alpha) = match frame.format() {
        ff::format::Pixel::GBRPF32LE => Some(false),
        ff::format::Pixel::GBRAPF32LE => Some(true),
        _ => None,
    } {
        let full = read_gbrp_f32(&frame, fw, fh, alpha);
        let data = if (ow, oh) == (fw, fh) { full } else { area_scale(&full, fw, fh, ow, oh) };
        return Ok(Still { width: ow, height: oh, src_size: (w, h), data, trc, primaries });
    }
    // 1 画素ずつ並んだ 32-bit float（JPEG XL・TIFF の RGB / RGBA・灰色）も同じく面をそのまま読む
    if let Some(n) = match frame.format() {
        ff::format::Pixel::GRAYF32LE => Some(1),
        ff::format::Pixel::RGBF32LE => Some(3),
        ff::format::Pixel::RGBAF32LE => Some(4),
        _ => None,
    } {
        let full = read_packed_f32(frame.data(0), frame.stride(0), fw, fh, n);
        let data = if (ow, oh) == (fw, fh) { full } else { area_scale(&full, fw, fh, ow, oh) };
        return Ok(Still { width: ow, height: oh, src_size: (w, h), data, trc, primaries });
    }
    // 32-bit float の GBRA に
    let mut sws = ff::software::scaling::Context::get(frame.format(), fw, fh, ff::format::Pixel::GBRAPF32LE, ow, oh, ff::software::scaling::Flags::LANCZOS)?;
    let yuv = unsafe {
        // Pixel は並び順の番号の enum なので、FFmpeg の値に直してから引く
        let d = ff::ffi::av_pix_fmt_desc_get(frame.format().into());
        !d.is_null() && ((*d).flags & ff::ffi::AV_PIX_FMT_FLAG_RGB as u64) == 0 && (*d).nb_components >= 3
    };
    if yuv {
        // YUV → RGB の行列と範囲はフレームのもの（AVCOL_SPC: 1 = bt709、9 / 10 = bt2020、そのほか 601）
        let cs = match f_space {
            1 => ff::ffi::SWS_CS_ITU709,
            9 | 10 => ff::ffi::SWS_CS_BT2020,
            _ => ff::ffi::SWS_CS_ITU601,
        } as i32;
        let full = if f_range == 2 { 1 } else { 0 };
        unsafe {
            let src = ff::ffi::sws_getCoefficients(cs);
            let dst = ff::ffi::sws_getCoefficients(ff::ffi::SWS_CS_ITU709 as i32);
            ff::ffi::sws_setColorspaceDetails(sws.as_mut_ptr(), src, full, dst, 1, 0, 1 << 16, 1 << 16);
        }
    }
    let mut out = ff::frame::Video::empty();
    sws.run(&frame, &mut out)?;
    let (ow, oh) = (out.width(), out.height());
    let mut data = vec![0f32; (ow * oh * 4) as usize];
    // GBRAP の面の順: 0 = G、1 = B、2 = R、3 = A
    for (plane, ch) in [(2usize, 0usize), (0, 1), (1, 2), (3, 3)] {
        let stride = out.stride(plane);
        let src = out.data(plane);
        for y in 0..oh as usize {
            let row = &src[y * stride..y * stride + ow as usize * 4];
            for x in 0..ow as usize {
                let v = f32::from_le_bytes([row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]);
                data[(y * ow as usize + x) * 4 + ch] = if v.is_finite() { v } else { 0.0 };
            }
        }
    }
    Ok(Still { width: ow, height: oh, src_size: (w, h), data, trc, primaries })
}

/// GBRP / GBRAP の 32-bit float の面 → RGBA（アルファの面がなければ 1）
fn read_gbrp_f32(f: &ff::frame::Video, w: u32, h: u32, alpha: bool) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut data = vec![1f32; w * h * 4];
    let planes: &[(usize, usize)] = if alpha { &[(2, 0), (0, 1), (1, 2), (3, 3)] } else { &[(2, 0), (0, 1), (1, 2)] };
    for &(plane, ch) in planes {
        let stride = f.stride(plane);
        let src = f.data(plane);
        for y in 0..h {
            let row = &src[y * stride..y * stride + w * 4];
            for x in 0..w {
                let v = f32::from_le_bytes([row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]);
                data[(y * w + x) * 4 + ch] = if v.is_finite() { v } else { 0.0 };
            }
        }
    }
    data
}

/// 1 画素に `n` 個（1 = 灰色、3 = RGB、4 = RGBA）の 32-bit float が並んだ面 → RGBA
fn read_packed_f32(src: &[u8], stride: usize, w: u32, h: u32, n: usize) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut data = vec![1f32; w * h * 4];
    for y in 0..h {
        let row = &src[y * stride..y * stride + w * n * 4];
        for x in 0..w {
            for ch in 0..n.max(3) {
                let i = (x * n + if n == 1 { 0 } else { ch }) * 4;
                let v = f32::from_le_bytes([row[i], row[i + 1], row[i + 2], row[i + 3]]);
                data[(y * w + x) * 4 + ch] = if v.is_finite() { v } else { 0.0 };
            }
        }
    }
    data
}

/// 面積の平均で縮小する（RGBA の f32。色はアルファを掛けて平均する）
fn area_scale(src: &[f32], w: u32, h: u32, ow: u32, oh: u32) -> Vec<f32> {
    let (w, h, ow, oh) = (w as usize, h as usize, ow as usize, oh as usize);
    let mut out = vec![0f32; ow * oh * 4];
    let (kx, ky) = (w as f64 / ow as f64, h as f64 / oh as f64);
    for oy in 0..oh {
        let (y0, y1) = ((oy as f64 * ky) as usize, (((oy + 1) as f64 * ky).ceil() as usize).min(h).max((oy as f64 * ky) as usize + 1));
        for ox in 0..ow {
            let (x0, x1) = ((ox as f64 * kx) as usize, (((ox + 1) as f64 * kx).ceil() as usize).min(w).max((ox as f64 * kx) as usize + 1));
            let mut acc = [0f64; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = &src[(y * w + x) * 4..(y * w + x) * 4 + 4];
                    let a = p[3] as f64;
                    acc[0] += p[0] as f64 * a;
                    acc[1] += p[1] as f64 * a;
                    acc[2] += p[2] as f64 * a;
                    acc[3] += a;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f64;
            let o = &mut out[(oy * ow + ox) * 4..(oy * ow + ox) * 4 + 4];
            if acc[3] > 0.0 {
                for k in 0..3 {
                    o[k] = (acc[k] / acc[3]) as f32;
                }
            }
            o[3] = (acc[3] / n) as f32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_box() {
        assert_eq!(fit(4000, 2000, 1000, 1000), (1000, 500));
        assert_eq!(fit(400, 200, 1000, 1000), (400, 200));
        assert_eq!(fit(400, 200, 0, 0), (400, 200));
    }

    #[test]
    fn packed_float_keeps_values_over_one() {
        let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(read_packed_f32(&bytes(&[4.0, 0.5, 2.0, 9.0]), 8, 1, 2, 1), vec![4.0, 4.0, 4.0, 1.0, 2.0, 2.0, 2.0, 1.0]);
        assert_eq!(read_packed_f32(&bytes(&[4.0, 0.5, 2.0]), 12, 1, 1, 3), vec![4.0, 0.5, 2.0, 1.0]);
        assert_eq!(read_packed_f32(&bytes(&[4.0, 0.5, 2.0, 0.25]), 16, 1, 1, 4), vec![4.0, 0.5, 2.0, 0.25]);
    }

    #[test]
    fn tags() {
        assert_eq!(trc_of(16, "png"), Trc::Pq);
        assert_eq!(trc_of(18, "av1"), Trc::Hlg);
        assert_eq!(trc_of(2, "exr"), Trc::Linear);
        assert_eq!(trc_of(13, "png"), Trc::Sdr);
        assert_eq!(primaries_of(2, Trc::Pq), Primaries::Bt2020);
        assert_eq!(primaries_of(12, Trc::Sdr), Primaries::P3);
        assert_eq!(primaries_of(2, Trc::Sdr), Primaries::Bt709);
    }
}

/// 実際のファイル（ffmpeg で作る）: タグの読み取りと値の範囲
#[cfg(test)]
mod files {
    use super::*;

    fn make(name: &str, filter: &str, extra: &[&str]) -> Option<std::path::PathBuf> {
        let dir = std::env::temp_dir().join("lemonteavideo_still_test");
        std::fs::create_dir_all(&dir).ok()?;
        let out = dir.join(name);
        let mut args = vec!["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", filter, "-frames:v", "1"];
        args.extend_from_slice(extra);
        let o = out.to_string_lossy().to_string();
        args.push(&o);
        let ok = std::process::Command::new("ffmpeg").args(&args).status().ok()?.success();
        ok.then_some(out)
    }

    /// 左の黒から右の白へ（決まった値。16 ビットで 0〜65520）
    const G: &str = "color=c=black:s=64x16,format=rgb48le,geq=r=X*1040:g=X*1040:b=X*1040";

    #[test]
    fn reads_hdr_stills() {
        let pq = format!("{G},format=rgb48le,setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc");
        let hlg = format!("{G},format=yuv420p10le,setparams=color_trc=arib-std-b67:color_primaries=bt2020:colorspace=bt2020nc");
        let cases: Vec<(&str, String, Vec<&str>, Trc, Primaries)> = vec![
            ("pq.png", pq.clone(), vec![], Trc::Pq, Primaries::Bt2020),
            ("pq.jxl", pq.clone(), vec!["-c:v", "libjxl"], Trc::Pq, Primaries::Bt2020),
            ("hlg.avif", hlg, vec!["-c:v", "libaom-av1", "-still-picture", "1"], Trc::Hlg, Primaries::Bt2020),
            ("sdr.png", format!("{G},format=rgb24"), vec![], Trc::Sdr, Primaries::Bt709),
            // 直線の float: 露出 +2 段で 1 を超える値を作る
            ("lin.exr", format!("{G},format=gbrpf32le,exposure=exposure=2"), vec!["-c:v", "exr"], Trc::Linear, Primaries::Bt709),
            ("lin.hdr", format!("{G},format=gbrpf32le,exposure=exposure=2"), vec!["-c:v", "hdr"], Trc::Linear, Primaries::Bt709),
        ];
        for (name, f, extra, trc, pri) in cases {
            let Some(p) = make(name, &f, &extra) else {
                eprintln!("{name}: ffmpeg で作れません (飛ばす)");
                continue;
            };
            let s = decode(&p, 0, 0).unwrap_or_else(|e| panic!("{name}: {e}"));
            let max = s.data.chunks(4).map(|p| p[0].max(p[1]).max(p[2])).fold(0.0f32, f32::max);
            let min = s.data.chunks(4).map(|p| p[0].min(p[1]).min(p[2])).fold(1.0f32, f32::min);
            eprintln!("{name}: {:?} {:?} {}x{} min {min:.3} max {max:.3}", s.trc, s.primaries, s.width, s.height);
            assert_eq!((s.trc, s.primaries), (trc, pri), "{name}");
            assert_eq!((s.width, s.height), (64, 16));
            assert!(min < 0.05, "{name}: 黒 {min}");
            if trc == Trc::Linear {
                assert!(max > 3.0, "{name}: 1 を超える値を切り詰めない {max}");
                assert!(s.is_hdr());
            } else {
                assert!(max > 0.9 && max < 1.05, "{name}: 白 {max}");
            }
            // 縮めて読む
            let small = decode(&p, 16, 16).unwrap();
            assert_eq!((small.width, small.height), (16, 4));
        }
    }
}

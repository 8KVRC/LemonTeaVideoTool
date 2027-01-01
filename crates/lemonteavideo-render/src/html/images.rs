//! ページに入れる画像: 大きさと形式を整えて、見る人の PC と回線の負担を減らす。
//!
//! はじめは、長い辺が上限に収まるように縮める（大きくはしない）。JPEG などブラウザーがそのまま見られる形式は、縮める必要がなければ写すだけ
//! （作り直すと劣化が重なる）。ほかと、縮めるものは、非可逆の AVIF にする。1 枚ずつ、上限と形式を選べる。

use crate::hdr::{Target, still_to_rgba16};
use anyhow::{Context, Result, bail};
use lemonteavideo_core::html::{Cap, HtmlImage, ImageFormat};
use lemonteavideo_media::still::{Primaries, Still, Trc};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// 形式ごとのファイルの拡張子
fn ext(f: ImageFormat) -> &'static str {
    match f {
        ImageFormat::Auto | ImageFormat::Avif => "avif",
        ImageFormat::WebpLossless => "webp",
        ImageFormat::Jxl | ImageFormat::JxlLossless => "jxl",
    }
}

/// どう入れるか
#[derive(Clone, Debug, PartialEq)]
pub struct ImagePlan {
    /// 元のファイルをそのまま写す
    pub keep: bool,
    pub format: ImageFormat,
    /// 入れる大きさ
    pub size: (u32, u32),
    /// ファイルの拡張子
    pub ext: String,
}

/// 大きさ `size` の画像 `path` の入れ方。`cap` は全体の上限
pub fn plan(path: &Path, size: (u32, u32), set: HtmlImage, cap: Cap) -> ImagePlan {
    let own = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let most = match set.cap.unwrap_or(cap) {
        0 => u32::MAX,
        n => n,
    };
    let long = size.0.max(size.1);
    let fits = long <= most;
    // ブラウザーがそのまま見られる、もう圧縮してある形式
    let web = matches!(own.as_str(), "jpg" | "jpeg" | "jfif" | "webp" | "avif");
    if fits && web && set.format == ImageFormat::Auto {
        return ImagePlan { keep: true, format: ImageFormat::Auto, size, ext: own };
    }
    let k = if fits { 1.0 } else { most as f64 / long as f64 };
    let f = |v: u32| ((v as f64 * k).round() as u32).max(1);
    // (WebP と JPEG XL を作れない版では、本体で選んであっても AVIF に)
    let format = if set.format == ImageFormat::Auto || !lemonteavideo_core::edition::WEBP_JXL { ImageFormat::Avif } else { set.format };
    ImagePlan { keep: false, format, size: (f(size.0), f(size.1)), ext: ext(format).into() }
}

/// 画像の素材 `m` の入れ方。`cap` は全体の上限、`long` は書き出すものの長い辺（SVG は、元の大きさより大きく置いても粗くならないように、
/// この大きさまで大きく描く）
pub fn plan_media(m: &lemonteavideo_core::Media, set: HtmlImage, cap: Cap, long: u32) -> ImagePlan {
    let path = Path::new(&m.path);
    let mut size = super::image_size(m).unwrap_or((1, 1));
    let own = size.0.max(size.1).max(1);
    if crate::svg::is_svg_path(path) && own < long {
        let f = |v: u32| ((v as f64 * long as f64 / own as f64).round() as u32).max(1);
        size = (f(size.0), f(size.1));
    }
    let p = plan(path, size, set, cap);
    if p.keep && !as_it_is(m) {
        return ImagePlan { keep: false, format: ImageFormat::Avif, ext: ext(ImageFormat::Avif).into(), ..p };
    }
    p
}

/// ファイルをそのまま見せて、同じ絵になるか: クロップなどの処理がなく、向きも、ファイルに書いてあるとおり（ブラウザーは、それに従って見せる）
fn as_it_is(m: &lemonteavideo_core::Media) -> bool {
    let fx = m.source_fx().cloned().unwrap_or_default();
    let file = m.info.as_ref().and_then(|i| i.video.as_ref()).map(|v| v.turn).unwrap_or_default();
    fx.turn == file && !fx.unturned().changes_picture()
}

/// 非可逆の画質（AV1 の CRF）。絵の線がにじまない所
const CRF: &str = "18";

/// 画像 `path` を、決めたとおりに `out` へ入れる
pub fn write(ffmpeg: &Path, path: &Path, p: &ImagePlan, out: &Path) -> Result<()> {
    if p.keep {
        std::fs::copy(path, out).with_context(|| tf!("{} を写せません", path.display()))?;
        return Ok(());
    }
    let s = lemonteavideo_media::still::decode(path, p.size.0, p.size.1).with_context(|| tf!("画像を読めません: {}", path.display()))?;
    let clear = s.data.chunks_exact(4).any(|p| p[3] < 1.0);
    // ふつうの画像の値は、そのまま。HDR・広い色域の画像は、sRGB の色に直す
    let data = if s.trc == Trc::Sdr && s.primaries == Primaries::Bt709 {
        match exact(path, &s) {
            Some(d) => d.iter().flat_map(|v| [*v, *v]).collect(),
            None => s.data.iter().flat_map(|v| ((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes()).collect(),
        }
    } else {
        still_to_rgba16(&s, Target::of(lemonteavideo_core::ColorSpace::Bt709))
    };
    encode(ffmpeg, &data, (s.width, s.height), clear, p.format, out)
}

/// 8 ビットの画像を縮めずに入れるとき: 画素の値を、計算を通さずに読む（ロスレスで 1 もずれないように）
fn exact(path: &Path, s: &Still) -> Option<Vec<u8>> {
    use lemonteavideo_media::video::{OutFormat, VideoDecoder, source_is_deep_stream};
    if (s.width, s.height) != s.src_size || source_is_deep_stream(path, None) {
        return None;
    }
    let f = VideoDecoder::open_with(path, s.width, s.height, OutFormat::Rgba, false).ok()?.next_frame().ok()??;
    ((f.width, f.height) == (s.width, s.height)).then_some(f.data)
}

/// 16 ビットの RGBA（リトルエンディアン、ストレートアルファ。sRGB）を圧縮する。`clear` は、透ける所があるか
pub(super) fn encode(ffmpeg: &Path, data: &[u8], (w, h): (u32, u32), clear: bool, format: ImageFormat, out: &Path) -> Result<()> {
    // 8 ビットの画像は 8 ビットで渡す（16 ビットを経ると、ロスレスでも値が 1 ずれることがある）
    let deep = data.chunks_exact(2).any(|v| v[0] != v[1]);
    let half: Vec<u8> = if deep { Vec::new() } else { data.iter().step_by(2).copied().collect() };
    let (data, own) = if deep { (data, "rgba64le") } else { (&half[..], "rgba") };
    let mut c = Command::new(ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", own, "-video_size", &format!("{w}x{h}"), "-i", "-"]);
    let tags = "setparams=color_primaries=bt709:color_trc=iec61966-2-1";
    match format {
        ImageFormat::Auto | ImageFormat::Avif => {
            // 色のにじみが出ないように、色の細かさも間引かない
            let color = format!("scale=out_color_matrix=bt709:out_range=pc,format=yuv444p10le,{tags}:colorspace=bt709:range=pc");
            if clear {
                c.args(["-filter_complex", &format!("[0:v]split[c][a];[c]{color}[co];[a]alphaextract,format=gray10le[al]"), "-map", "[co]", "-map", "[al]"]);
            } else {
                c.args(["-vf", &color]);
            }
            c.args(["-c:v", "libaom-av1", "-still-picture", "1", "-crf", CRF, "-cpu-used", "5", "-row-mt", "1", "-frames:v", "1", "-f", "avif"]);
        }
        ImageFormat::WebpLossless => {
            c.args(["-vf", &format!("format=bgra,{tags}"), "-c:v", "libwebp", "-lossless", "1", "-quality", "100", "-compression_level", "6", "-frames:v", "1", "-f", "webp"]);
        }
        ImageFormat::Jxl | ImageFormat::JxlLossless => {
            let distance = if format == ImageFormat::JxlLossless { "0" } else { "1" };
            let pix = match (deep, clear) {
                (true, true) => "rgba64le",
                (true, false) => "rgb48le",
                (false, true) => "rgba",
                (false, false) => "rgb24",
            };
            c.args(["-vf", &format!("format={pix},{tags}"), "-c:v", "libjxl", "-distance", distance, "-effort", "7", "-frames:v", "1", "-f", "image2", "-update", "1"]);
        }
    }
    c.arg(out).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().with_context(|| tf!("FFmpeg を起動できません: {}", ffmpeg.display()))?;
    lemonteavideo_media::child::tie(&child);
    // 途中で終わったら、書くのもやめる（理由はエラーの出力に）
    let mut input = child.stdin.take().context("stdin")?;
    let mut err = child.stderr.take().context("stderr")?;
    let mut text = String::new();
    std::thread::scope(|s| {
        s.spawn(move || {
            let _ = input.write_all(data);
        });
        let _ = err.read_to_string(&mut text);
    });
    if !child.wait()?.success() {
        let _ = std::fs::remove_file(out);
        bail!(tf!("画像を作れません ({}): {}", out.file_name().unwrap_or_default().to_string_lossy(), text.trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_web_images_stay_and_others_become_light() {
        let auto = HtmlImage::default();
        let p = |name: &str, size, set| plan(Path::new(name), size, set, 2560);
        // JPEG: 収まっていればそのまま、超えていれば縮めて AVIF
        assert_eq!(p("a.JPG", (2560, 1440), auto), ImagePlan { keep: true, format: ImageFormat::Auto, size: (2560, 1440), ext: "jpg".into() });
        assert_eq!(p("a.jpg", (7680, 4320), auto), ImagePlan { keep: false, format: ImageFormat::Avif, size: (2560, 1440), ext: "avif".into() });
        // PNG・BMP: 収まっていても AVIF
        for n in ["a.png", "b.bmp"] {
            assert_eq!(p(n, (800, 3000), auto), ImagePlan { keep: false, format: ImageFormat::Avif, size: (683, 2560), ext: "avif".into() });
        }
        // 1 枚ずつ: 高い解像度のまま・ロスレス
        let own = HtmlImage { format: ImageFormat::WebpLossless, cap: Some(0) };
        assert_eq!(p("a.png", (7680, 4320), own), ImagePlan { keep: false, format: ImageFormat::WebpLossless, size: (7680, 4320), ext: "webp".into() });
        assert_eq!(p("a.jpg", (4000, 3000), HtmlImage { cap: Some(8000), ..auto }).keep, true);
        assert_eq!(p("a.jpg", (400, 300), HtmlImage { format: ImageFormat::Jxl, cap: None }).ext, "jxl");
    }
}

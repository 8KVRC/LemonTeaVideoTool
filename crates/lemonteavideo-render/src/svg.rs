//! SVG の描画（resvg）。SVG は表示する大きさで描き直すので、大きくしても粗くならない

use crate::text::RgbaImage;
use resvg::{tiny_skia, usvg};

pub use lemonteavideo_media::svg::{is_svg_path, load};

/// `w` x `h` に収まる大きさ（縦横比はそのまま）で描く。RGBA、ストレートアルファ
pub fn render(tree: &usvg::Tree, w: u32, h: u32) -> RgbaImage {
    let size = tree.size();
    let (sw, sh) = (size.width().max(1e-3), size.height().max(1e-3));
    let k = (w as f32 / sw).min(h as f32 / sh);
    let (pw, ph) = (((sw * k).round() as u32).max(1), ((sh * k).round() as u32).max(1));
    let Some(mut pix) = tiny_skia::Pixmap::new(pw, ph) else {
        return RgbaImage { w: 1, h: 1, data: vec![0; 4], deep: false };
    };
    resvg::render(tree, tiny_skia::Transform::from_scale(pw as f32 / sw, ph as f32 / sh), &mut pix.as_mut());
    // tiny-skia はプリマルチプライド → ストレートアルファに
    let mut data = pix.take();
    for p in data.chunks_mut(4) {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    RgbaImage { w: pw, h: ph, data, deep: false }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// アイコンの SVG (512x512) を大きく描いても、その大きさの画像になる（引き伸ばさない）
    #[test]
    fn renders_at_requested_size() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon/lemontea.svg");
        assert!(is_svg_path(&p));
        let t = load(&p).unwrap();
        let img = render(&t, 2000, 1500);
        assert_eq!((img.w, img.h), (1500, 1500));
        assert!(img.data.chunks(4).any(|px| px[3] == 255));
        let small = render(&t, 64, 64);
        assert_eq!((small.w, small.h), (64, 64));
    }
}

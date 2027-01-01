//! 画面のタイ文字: OS のフォントを足すこと・折り返すための空白の幅・「ำ」を含む字の絵。
//! 訳と、折り返せる所の決まりは `lemonteavideo-i18n` の `thai`

use eframe::egui;
use egui::epaint::FontColorTransferFunction;
use egui::epaint::text::{FontPriority, Fonts, GlyphBitmap, GlyphRasterizer, RasterizedGlyph, TextOptions};
use egui::{Color32, FontFamily, FontId};
use lemonteavideo_i18n::Lang;
use std::sync::Arc;

const NAME: &str = "thai";
/// 英数字（Noto Sans CJK）の小文字と、高さをそろえる倍率
const SCALE: f32 = 1.08;

/// 使えるフォントか。空のものや壊れたものを egui に渡すと、読めずにアプリごと止まる（どの言語でも起動できなくなる）
fn usable(bytes: &[u8]) -> bool {
    ttf_parser::Face::parse(bytes, 0).is_ok_and(|f| f.glyph_index('ก').is_some())
}

/// タイ文字のフォントを後ろに足す（どの言語の画面でも。言語の一覧の「ไทย」と、タイ語の名前の素材のため）。
/// 英数字と記号は今までのフォントのままなので、タイ文字だけの並びになって、声調などの記号が正しい位置に付く
pub(crate) fn add_font(fonts: &mut egui::FontDefinitions, lang: Lang) {
    if let Some(bytes) = lemonteavideo_core::dirs::thai_fonts().iter().filter_map(|p| std::fs::read(p).ok()).find(|b| usable(b)) {
        let mut data = egui::FontData::from_owned(bytes);
        data.tweak.scale = SCALE;
        fonts.font_data.insert(NAME.into(), Arc::new(data));
        fonts.families.values_mut().for_each(|f| f.push(NAME.into()));
    }
    // 折り返すために語の切れ目に入れた空白（`lemonteavideo_i18n::BREAK`）の幅をなくす
    if lang == Lang::Th {
        fonts.font_data.values_mut().for_each(|d| Arc::make_mut(d).tweak.thin_space_width = 0.0);
    }
}

/// 「ำ」を含むまとまり（「น้ำ」など）を、1 枚の絵にして渡す部品。
///
/// 「ำ」は、形づくりで上の丸と「า」の 2 つの形に分かれる。egui（0.38）は、並べた形の数で文字カーソルの位置を数えるので、そのままだと、
/// 入力欄のカーソルが「ำ」の数だけずれ、途中に打った字が違う所に入る。まとまりごとに 1 枚の絵にすれば、字の数とそろう。
/// 絵は、egui と同じ描き方（同じフォント・同じ大きさ）で作るので、ほかの字と同じに見える
/// （どの言語の画面でも付ける。タイ語の字幕などを打つのは、タイ語の画面とは限らない）
pub(crate) fn sara_am(fonts: &egui::FontDefinitions) -> Option<GlyphRasterizer> {
    let mut own = egui::FontDefinitions::empty();
    own.font_data.insert(NAME.into(), fonts.font_data.get(NAME)?.clone());
    for f in [FontFamily::Proportional, FontFamily::Monospace] {
        own.families.insert(f, vec![NAME.into()]);
    }
    // 濃さの変換は、受け取った側が掛ける
    let options = TextOptions { color_transfer_function: FontColorTransferFunction::Off, ..Default::default() };
    let draw = move |r: &egui::epaint::text::GlyphRasterizerRequest<'_>| {
        if !r.cluster.contains('ำ') {
            return None;
        }
        // 呼ばれるのは、まとまりと大きさごとに 1 回だけ
        let mut fonts = Fonts::new(options.clone(), own.clone());
        let g = fonts.with_pixels_per_point(1.0).layout_no_wrap(r.cluster.into(), FontId::new(r.font_size_px, FontFamily::Proportional), Color32::WHITE);
        let atlas = fonts.image();
        // 形ごとの、基準の線の左端からの位置と、絵の中の場所
        let parts: Vec<([i32; 2], [u16; 2], [u16; 2])> = (g.rows.first()?.glyphs.iter().filter(|g| !g.uv_rect.is_nothing()))
            .map(|g| ([(g.pos.x + g.uv_rect.offset.x).round() as i32, g.uv_rect.offset.y.round() as i32], g.uv_rect.min, g.uv_rect.max))
            .collect();
        let left = parts.iter().map(|p| p.0[0]).min()?;
        let top = parts.iter().map(|p| p.0[1]).min()?;
        let right = parts.iter().map(|p| p.0[0] + (p.2[0] - p.1[0]) as i32).max()?;
        let bottom = parts.iter().map(|p| p.0[1] + (p.2[1] - p.1[1]) as i32).max()?;
        let mut image = egui::ColorImage::filled([(right - left) as usize, (bottom - top) as usize], Color32::TRANSPARENT);
        for ([x, y], min, max) in parts {
            for v in min[1]..max[1] {
                for u in min[0]..max[0] {
                    let to = &mut image[((x - left) as usize + (u - min[0]) as usize, (y - top) as usize + (v - min[1]) as usize)];
                    let c = atlas[(u as usize, v as usize)];
                    if c.a() > to.a() {
                        *to = c;
                    }
                }
            }
        }
        Some(RasterizedGlyph { bitmap: GlyphBitmap { image, offset_px: egui::vec2(left as f32, top as f32), is_color: false }, advance_px: g.size().x })
    };
    Some(GlyphRasterizer::new("lemonteavideo_ui::thai::sara_am", draw).with_priority(FontPriority::Highest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonts() -> Option<egui::FontDefinitions> {
        if lemonteavideo_core::dirs::thai_font().is_none() {
            lemonteavideo_core::testsupport::skip_optional("タイ文字のフォント");
            return None;
        }
        Some(crate::ui_fonts(Lang::Th).expect("同梱のフォント"))
    }

    /// 空・別のもの・途中で切れたフォントは使わない（egui に渡すと、読めずに止まる）
    #[test]
    fn broken_fonts_are_not_used() {
        assert!(!usable(b"") && !usable(b"not a font") && !usable(&[0; 4096]));
        for p in lemonteavideo_core::dirs::thai_fonts() {
            let bytes = std::fs::read(p).unwrap();
            assert!(usable(&bytes), "{}", p.display());
            assert!(!usable(&bytes[..bytes.len().min(600)]), "{}", p.display());
        }
    }

    /// どの言語の画面でも、言語の一覧の名前（「한국어」「ไทย」など）が読める
    #[test]
    fn every_language_name_has_glyphs() {
        if fonts().is_none() {
            return;
        }
        for lang in Lang::ALL {
            let mut fonts = Fonts::new(TextOptions::default(), crate::ui_fonts(lang).expect("同梱のフォント"));
            let mut fonts = fonts.with_pixels_per_point(1.0);
            for name in Lang::ALL.map(Lang::native_name) {
                for id in [FontId::proportional(13.0), FontId::monospace(13.0)] {
                    assert!(fonts.has_glyphs(&id, name), "{lang:?} の画面: {name}");
                }
            }
        }
    }

    /// 長い文は、語の切れ目で折り返す（母音や声調の記号の前で切れない）。切れ目に入れた空白は、幅を取らない
    #[test]
    fn long_text_wraps_between_words() {
        use lemonteavideo_i18n::BREAK;
        let Some(d) = fonts() else { return };
        let words = ["ไฟล์", "ที่", "เลือก", "อ่าน", "ไม่", "ได้", "เพราะ", "เสียหาย", "หรือ", "อยู่", "ใน", "รูปแบบ", "ที่", "ไม่", "รองรับ"];
        let text = words.join(&BREAK.to_string());
        let mut fonts = Fonts::new(TextOptions::default(), d);
        let mut fonts = fonts.with_pixels_per_point(1.25);
        for id in [FontId::proportional(13.0), FontId::monospace(13.0)] {
            let mut wide = |s: String| fonts.layout_no_wrap(s, id.clone(), Color32::WHITE).size().x;
            let (with, without) = (wide(text.clone()), wide(words.concat()));
            // 切れ目をまたぐ字詰めがなくなる分だけは違う (Tahoma で 0.6 %。空白の幅があれば 1 割より広くなる)
            assert!((with - without).abs() < without * 0.01, "{id:?}: {with} と {without}");
            let g = fonts.layout(text.clone(), id.clone(), Color32::WHITE, 90.0);
            assert!(g.rows.len() >= 3, "{}", g.rows.len());
            let mut rest = text.chars();
            for r in &g.rows[..g.rows.len() - 1] {
                let row: String = rest.by_ref().take(r.char_count_excluding_newline().0).collect();
                assert!(row.ends_with(BREAK), "{row:?}");
            }
        }
    }

    /// 「ำ」のある文でも、字の数と並べた形の数がそろう（文字カーソルがずれない）。幅と高さは、1 枚の絵にしないときと同じ
    #[test]
    fn sara_am_counts_as_one_letter() {
        let Some(d) = fonts() else { return };
        let text = "ทำน้ำ กำลังจำ 4K";
        let look = |fonts: &mut Fonts| {
            let g = fonts.with_pixels_per_point(1.5).layout_no_wrap(text.into(), FontId::proportional(13.0), Color32::WHITE);
            (g.rows[0].glyphs.len(), g.size().x, g.mesh_bounds)
        };
        let before = look(&mut Fonts::new(TextOptions::default(), d.clone()));
        let after = look(&mut Fonts::new(TextOptions::default(), d.clone()).with_glyph_rasterizer(sara_am(&d).unwrap()));
        assert_eq!(after.0, text.chars().count());
        assert!(before.0 > after.0, "egui が直って、もとから数がそろうようになりました。`sara_am` は外せます");
        assert!((before.1 - after.1).abs() < 1.5, "{} と {}", before.1, after.1);
        for (a, b) in [(before.2.top(), after.2.top()), (before.2.bottom(), after.2.bottom()), (before.2.right(), after.2.right())] {
            assert!((a - b).abs() < 1.1, "{:?} と {:?}", before.2, after.2);
        }
    }
}

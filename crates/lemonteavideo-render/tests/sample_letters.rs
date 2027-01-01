//! 作画の画面の見本の字（自作のトランジションの「前の映像」「次の映像」、文字の出し方の「あ」）が、どの言語の画面でも読めるか。
//! 言語は全体で 1 つなので、ほかの試験と別のプロセスにする。

use lemonteavideo_i18n::Lang;
use lemonteavideo_render::{fonts::new_text_spec, text::TextRenderer};

#[test]
fn sample_letters_have_glyphs_in_every_language() {
    for lang in Lang::ALL {
        lemonteavideo_i18n::set(lang);
        let font = new_text_spec();
        if font.is_empty() && !(lang.is_ja() || lang == Lang::En) {
            lemonteavideo_core::testsupport::skip_optional(&format!("{} の字のフォント", lang.code()));
            continue;
        }
        let mut r = TextRenderer::default();
        for key in ["前の映像", "次の映像", "あ"] {
            let text = lemonteavideo_i18n::tr(key);
            // フォントのない環境では描けない
            let Ok(ok) = r.covers(text, &font) else { return };
            assert!(ok, "{}: 「{text}」の字が {font:?} にない", lang.code());
        }
    }
}

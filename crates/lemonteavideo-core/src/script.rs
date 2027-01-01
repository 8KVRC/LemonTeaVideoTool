//! 文字の種類: 字幕のフォントと折り返し・歌詞合わせ・文字起こしで、文字から言葉を見分けるのに使う。

/// ひらがな・カタカナ（長音「ー」も。「・」は中国語の人の名前にも使うので入れない）
pub fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30fa}' | '\u{30fc}'..='\u{30ff}' | '\u{ff66}'..='\u{ff9f}')
}

/// 漢字（「々」「〇」も）
pub fn is_han(c: char) -> bool {
    matches!(c, '\u{3005}'..='\u{3007}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}')
}

/// ハングル
pub fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7af}')
}

pub fn is_thai(c: char) -> bool {
    matches!(c, '\u{e00}'..='\u{e7f}')
}

/// キリル文字・ギリシャ文字（日本語のフォントでは、漢字と同じ幅の字になっている）
pub fn is_cyrillic_or_greek(c: char) -> bool {
    matches!(c, '\u{370}'..='\u{52f}' | '\u{1f00}'..='\u{1fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        let of = |t: &str| [is_kana, is_han, is_hangul, is_thai, is_cyrillic_or_greek].map(|f| t.chars().all(f));
        assert_eq!(of("ひらがなカタカナーｱｲｳ"), [true, false, false, false, false]);
        assert_eq!(of("漢字人々〇谢繁"), [false, true, false, false, false]);
        assert_eq!(of("한국어"), [false, false, true, false, false]);
        assert_eq!(of("ขอบคุณ"), [false, false, false, true, false]);
        assert_eq!(of("РусскийΕλληνικά"), [false, false, false, false, true]);
        for c in "Aé1!。、・ 　".chars() {
            assert!(![is_kana, is_han, is_hangul, is_thai, is_cyrillic_or_greek].iter().any(|f| f(c)), "{c}");
        }
    }
}

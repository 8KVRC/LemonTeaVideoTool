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

/// 句読点と閉じる括弧（行の頭に置かない）
pub fn is_closing(c: char) -> bool {
    "，。、！？；：,.!?;:）)」』”’»》〉…—·%".contains(c)
}

/// 開く括弧（行の終わりに置かない）
pub fn is_opening(c: char) -> bool {
    "（(「『“‘„«《〈".contains(c)
}

/// 空白の後ろの `c` が、前の語に付く記号か（フランス語の「Ça va ?」「« oui »」、タイ語の「มาก ๆ」）。
/// 次の字 `next` が字や数字なら、語の頭（「’Cause」「.NET」）
pub fn joins_over_space(c: char, next: Option<char>) -> bool {
    is_closing(c) && !next.is_some_and(char::is_alphanumeric) || thai_joined(' ', c)
}

/// 続く 2 字が、タイ文字の 1 つのまとまりで、間を分けられないか: `c` が前の字に付く（母音・声調などの記号と「ๆ」「ฯ」）か、`p` が後ろの字に付く（เ แ โ ใ ไ）
pub fn thai_joined(p: char, c: char) -> bool {
    matches!(c, '\u{e2f}'..='\u{e3a}' | '\u{e45}'..='\u{e4e}') || matches!(p, '\u{e40}'..='\u{e44}')
}

/// `thai_joined` と、同じしくみの文字（ラオ文字・チベット文字・ビルマ文字・クメール文字）
pub fn marks_joined(p: char, c: char) -> bool {
    let mark = matches!(c, '\u{eb0}'..='\u{ebc}' | '\u{ec6}'..='\u{ece}' | '\u{f71}'..='\u{f84}' | '\u{f8d}'..='\u{fbc}' | '\u{102b}'..='\u{103e}' | '\u{17b4}'..='\u{17d3}');
    // 後ろの字に付く母音と、次の字を下に重ねる記号
    thai_joined(p, c) || mark || matches!(p, '\u{ec0}'..='\u{ec4}' | '\u{1039}' | '\u{17d2}')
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

//! 話している言葉: 画面で選ぶ一覧、画面の言語と同じ言葉、言葉ごとの書き方の違い。
//!
//! 名前は whisper のもの（`ja`・`en`・`zh` など）。文字起こしの結果（`Transcript::language`）にもこの名前で残す。
//! 設定・コマンドライン版の `--lang`・MCP の `language` では、自動で見分けるのを `auto`（[`AUTO`]）と書く。

use lemonteavideo_i18n::Lang;

/// 自動で見分ける
pub const AUTO: &str = "auto";

/// 画面で選べる言葉（whisper の名前, その言葉での名前。訳さない）。画面の言語にあるものが先。
/// whisper はほかの言葉も文字にできる（自動で見分けるとき・`--lang`）が、アラビア文字やインドの文字は、画面と字幕の描画がまだ対応していない
pub const LANGUAGES: [(&str, &str); 14] = [
    ("ja", "日本語"),
    ("en", "English"),
    ("zh", "中文"),
    ("yue", "粵語"),
    ("ko", "한국어"),
    ("th", "ไทย"),
    ("vi", "Tiếng Việt"),
    ("id", "Bahasa Indonesia"),
    ("es", "Español"),
    ("pt", "Português"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("ru", "Русский"),
];

/// 画面の言語と同じ言葉（やさしい日本語は日本語、簡体字と繁体字はどちらも中国語）
pub fn of_screen(l: Lang) -> &'static str {
    let c = l.base().code();
    c.split('-').next().unwrap_or(c)
}

/// 言葉の名前（`en`・`en-US`・`english`。大文字でもよい）を、whisper の短い名前にする。知らない言葉は None（[`AUTO`] も）
pub fn code(name: &str) -> Option<&'static str> {
    let n = name.trim().to_ascii_lowercase();
    // whisper に渡せない文字（0）のある名前は、知らない言葉
    let find = |n: &str| if n.contains('\0') { None } else { whisper_rs::get_lang_id(n) };
    find(&n).or_else(|| find(n.split(['-', '_']).next()?)).and_then(whisper_rs::get_lang_str)
}

/// 画面に出す名前。一覧にない言葉は、whisper の英語の名前（それもなければ、もらった名前のまま）
pub fn name(code: &str) -> String {
    if let Some(l) = LANGUAGES.iter().find(|l| l.0 == code) {
        return l.1.into();
    }
    let n = self::code(code).and_then(whisper_rs::get_lang_id).and_then(whisper_rs::get_lang_str_full).unwrap_or(code);
    // whisper の名前は小文字だけ
    let mut c = n.chars();
    c.next().into_iter().flat_map(char::to_uppercase).chain(c).collect()
}

/// 語の間に空白を書く言葉か（書かない言葉では、行を語の切れ目で折り返したり、語の途中かを見分けたりできない）
pub fn spaces_words(code: &str) -> bool {
    !matches!(code, "ja" | "zh" | "yue" | "th" | "lo" | "km" | "my" | "bo")
}

/// 中国語を、画面と同じ繁体字で書くように、始めに見せる文（whisper は、何も見せないと、おもに簡体字で書く）
pub(crate) fn prompt(code: &str, screen: Lang) -> Option<&'static str> {
    (code == "zh" && screen == Lang::ZhHant).then_some("以下是普通話的句子。")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一覧の名前はどれも whisper が知っていて、重ならない。画面の言語は、どれも一覧にある（新しい画面の言語を足したときも）
    #[test]
    fn listed_languages() {
        for (c, n) in LANGUAGES {
            assert_eq!(code(c), Some(c));
            assert_eq!(name(c), n);
            assert_eq!(LANGUAGES.iter().filter(|l| l.0 == c || l.1 == n).count(), 1, "{c}");
        }
        for l in Lang::ALL {
            assert!(LANGUAGES.iter().any(|x| x.0 == of_screen(l)), "{}", l.code());
        }
        assert_eq!([Lang::Ja, Lang::JaEasy, Lang::En, Lang::ZhHans, Lang::ZhHant, Lang::Ko].map(of_screen), ["ja", "ja", "en", "zh", "zh", "ko"]);
    }

    #[test]
    fn names_are_normalized() {
        for (n, c) in [("EN", Some("en")), ("en-US", Some("en")), ("zh_TW", Some("zh")), ("japanese", Some("ja")), (" ko ", Some("ko")), (AUTO, None), ("jp", None), ("", None), ("e\0n", None)] {
            assert_eq!(code(n), c, "{n:?}");
        }
        assert_eq!([name("sv"), name("??"), name("")], ["Swedish", "??", ""]);
        assert!(spaces_words("en") && spaces_words("ko") && !spaces_words("ja") && !spaces_words("th"));
        assert!(prompt("zh", Lang::ZhHant).is_some() && prompt("zh", Lang::ZhHans).is_none() && prompt("yue", Lang::ZhHant).is_none());
    }
}

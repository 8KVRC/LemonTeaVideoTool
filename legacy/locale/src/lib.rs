//! OS の表示言語を「ja-JP」の形で返す。本家の sys-locale は Vista からの関数を使うので、2000 からある `GetUserDefaultUILanguage` で調べる。
//!
//! どのアプリも画面の言語のためにこのクレートを使うので、互換レイヤー (`legacy-compat`) も、ここから必ずリンクされるようにしている

use legacy_compat as _;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
    fn GetLocaleInfoW(locale: u32, kind: u32, out: *mut u16, len: i32) -> i32;
}

fn info(lang: u16, kind: u32) -> Option<String> {
    let mut b = [0u16; 16];
    // SAFETY: b は len 文字まで書ける
    let n = unsafe { GetLocaleInfoW(lang as u32, kind, b.as_mut_ptr(), b.len() as i32) };
    (n > 1).then(|| String::from_utf16_lossy(&b[..n as usize - 1]))
}

/// 表示言語 (「ja-JP」)。分からなければ None
pub fn get_locale() -> Option<String> {
    const ISO_639: u32 = 0x59; // LOCALE_SISO639LANGNAME
    const ISO_3166: u32 = 0x5A; // LOCALE_SISO3166CTRYNAME
    // SAFETY: 引数のない Win32 の呼び出し
    let lang = unsafe { GetUserDefaultUILanguage() };
    Some(format!("{}-{}", info(lang, ISO_639)?, info(lang, ISO_3166)?))
}

/// 本家は、好みの順に並べて返す。2000 には 1 つしかない
pub fn get_locales() -> impl Iterator<Item = String> {
    get_locale().into_iter()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_language_has_a_country() {
        let l = super::get_locale().unwrap();
        assert!(l.len() >= 5 && l.contains('-'), "{l}");
    }
}

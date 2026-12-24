//! 画面の言語。
//!
//! - 日本語の原文がそのまま鍵になる。訳は `lang/<言語>.json`（原文 → 訳）。
//! - `tr!("原文")`: 差し込みのない文。`tf!("{n} 個", 値…)`: 差し込みのある文（`format!` と同じ書き方）。
//! - `nt!("原文")`: `const` の表の中など、その場では訳せない所の印。使う所で [`tr`] に通す。
//! - 言語は [`set`] で決める。決めなければ日本語（コマンドライン版・MCP サーバー・試験は日本語のまま）。

pub use lemonteavideo_i18n_macros::tf;

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 画面の言語（並びは `lang` の表と `tf!` の番号に合わせる）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Lang {
    Ja = 0,
    En = 1,
    ZhHans = 2,
    ZhHant = 3,
    Ko = 4,
}

impl Lang {
    pub const ALL: [Lang; 5] = [Lang::Ja, Lang::En, Lang::ZhHans, Lang::ZhHant, Lang::Ko];

    /// 設定に書く名前
    pub fn code(self) -> &'static str {
        ["ja", "en", "zh-Hans", "zh-Hant", "ko"][self as usize]
    }

    /// その言語での名前（言語を選ぶ所に出す。訳さない）
    pub fn native_name(self) -> &'static str {
        ["日本語", "English", "简体中文", "繁體中文", "한국어"][self as usize]
    }

    /// 設定の名前から。知らない名前と `auto` は `None`
    pub fn from_code(code: &str) -> Option<Lang> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// OS の言語の名前（`ja-JP`・`zh-Hant-TW`・`zh-CN` など）から。5 つのどれでもなければ英語
    pub fn from_locale(name: &str) -> Lang {
        let l = name.to_ascii_lowercase().replace('_', "-");
        let mut parts = l.split('-');
        match parts.next().unwrap_or("") {
            "ja" => Lang::Ja,
            "ko" => Lang::Ko,
            "zh" => {
                let rest: Vec<&str> = parts.collect();
                let hant = rest.contains(&"hant") || (!rest.contains(&"hans") && rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo" | "cht")));
                if hant { Lang::ZhHant } else { Lang::ZhHans }
            }
            _ => Lang::En,
        }
    }

    /// OS の表示言語に合わせる
    pub fn of_system() -> Lang {
        sys_locale::get_locale().map_or(Lang::En, |l| Self::from_locale(&l))
    }

    /// 設定の値（`auto` か言語の名前）から
    pub fn from_setting(value: &str) -> Lang {
        Self::from_code(value).unwrap_or_else(Self::of_system)
    }
}

static LANG: AtomicUsize = AtomicUsize::new(0);

/// 画面の言語を決める
pub fn set(lang: Lang) {
    LANG.store(lang as usize, Ordering::Relaxed);
}

/// 今の画面の言語
pub fn lang() -> Lang {
    Lang::ALL[index()]
}

/// 今の画面の言語の番号（`tf!` が使う）
#[inline]
pub fn index() -> usize {
    LANG.load(Ordering::Relaxed)
}

const FILES: [&str; 5] = ["{}", include_str!("../lang/en.json"), include_str!("../lang/zh-Hans.json"), include_str!("../lang/zh-Hant.json"), include_str!("../lang/ko.json")];

fn table(i: usize) -> &'static HashMap<String, String> {
    static T: [OnceLock<HashMap<String, String>>; 5] = [const { OnceLock::new() }; 5];
    T[i].get_or_init(|| serde_json::from_str(FILES[i]).unwrap_or_default())
}

/// 原文を今の言語の訳にする。訳がなければ英語、英語もなければそのまま（訳したものをもう一度通しても変わらない）
pub fn tr<'a>(ja: &'a str) -> &'a str {
    match index() {
        0 => ja,
        i => table(i).get(ja).or_else(|| table(1).get(ja)).map_or(ja, |s| s.as_str()),
    }
}

/// 同じ日本語でも場所によって訳を変える文。表の鍵は `文@場所`
pub fn tr_at(ja: &'static str, key: &'static str) -> &'static str {
    if index() == 0 { ja } else { tr(key) }
}

/// 差し込みのない文を今の言語で（`&'static str`）。同じ日本語でも場所によって訳を変えるときは `tr!("表示" @ "トラック")`
#[macro_export]
macro_rules! tr {
    ($s:literal) => {{
        let s: &'static str = $crate::tr($s);
        s
    }};
    ($s:literal @ $at:literal) => {
        $crate::tr_at($s, concat!($s, "@", $at))
    };
}

/// あとで [`tr`](fn@tr) に通す原文の印（中身はそのまま）
#[macro_export]
macro_rules! nt {
    ($s:literal) => {
        $s
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_names() {
        for (n, l) in [
            ("ja-JP", Lang::Ja),
            ("ja", Lang::Ja),
            ("en-US", Lang::En),
            ("de-DE", Lang::En),
            ("", Lang::En),
            ("zh-CN", Lang::ZhHans),
            ("zh-Hans-CN", Lang::ZhHans),
            ("zh-SG", Lang::ZhHans),
            ("zh-Hans-HK", Lang::ZhHans),
            ("zh-TW", Lang::ZhHant),
            ("zh-Hant-HK", Lang::ZhHant),
            ("zh_HK", Lang::ZhHant),
            ("ko-KR", Lang::Ko),
        ] {
            assert_eq!(Lang::from_locale(n), l, "{n}");
        }
        for l in Lang::ALL {
            assert_eq!(Lang::from_code(l.code()), Some(l));
        }
        assert_eq!(Lang::from_code("auto"), None);
    }

    /// 4 つの表がどれも読めて、同じ文を持つか（訳の抜けを出す）
    #[test]
    fn tables_have_the_same_keys() {
        let t: Vec<HashMap<String, String>> = FILES[1..].iter().map(|f| serde_json::from_str(f).unwrap()).collect();
        for (i, a) in t.iter().enumerate() {
            for b in &t {
                let missing: Vec<&String> = b.keys().filter(|k| !a.contains_key(*k)).take(5).collect();
                assert!(missing.is_empty(), "{} に訳がない: {missing:?}", Lang::ALL[i + 1].code());
            }
            for (k, v) in a {
                assert_eq!(k.matches('\n').count(), v.matches('\n').count(), "{}: 改行の数が違う: {k}", Lang::ALL[i + 1].code());
                assert!(!v.chars().any(|c| matches!(c, 'ぁ'..='ゖ')) || k.contains("日本語"), "{}: 仮名が残っている: {v}", Lang::ALL[i + 1].code());
            }
        }
    }

    /// ソースの `tr!`・`tf!`・`nt!` の文がすべて訳の表にあるか（足りないものを一覧にして落ちる）
    #[test]
    fn every_text_is_translated() {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten().map(|e| e.path()) {
                if e.is_dir() {
                    walk(&e, out);
                } else if e.extension().is_some_and(|x| x == "rs") {
                    out.push(e);
                }
            }
        }
        /// 文字列リテラルの中身（`"` か `r"`・`r#"` から。文字列でなければ None）
        fn literal(s: &str) -> Option<String> {
            if let Some(r) = s.strip_prefix('r') {
                let n = r.len() - r.trim_start_matches('#').len();
                let body = r[n..].strip_prefix('"')?;
                return Some(body[..body.find(&format!("\"{}", "#".repeat(n)))?].to_string());
            }
            let mut out = String::new();
            let mut it = s.strip_prefix('"')?.chars().peekable();
            while let Some(c) = it.next() {
                match c {
                    '"' => return Some(out),
                    '\\' => match it.next()? {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '0' => out.push('\0'),
                        'u' => {
                            let hex: String = it.by_ref().skip(1).take_while(|c| *c != '}').collect();
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        }
                        '\n' => while it.next_if(|c| c.is_whitespace()).is_some() {},
                        c => out.push(c),
                    },
                    c => out.push(c),
                }
            }
            None
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        for c in std::fs::read_dir(&crates).unwrap().flatten().map(|e| e.path()) {
            let name = c.file_name().unwrap().to_string_lossy().into_owned();
            if !name.starts_with("lemonteavideo-i18n") && c.join("src").is_dir() {
                walk(&c.join("src"), &mut files);
            }
        }
        let tables: Vec<HashMap<String, String>> = FILES[1..].iter().map(|f| serde_json::from_str(f).unwrap()).collect();
        let (mut n, mut missing) = (0, std::collections::BTreeSet::new());
        for f in &files {
            let s = std::fs::read_to_string(f).unwrap().replace("\r\n", "\n");
            for m in ["tr!(", "tf!(", "nt!("] {
                for (i, _) in s.match_indices(m) {
                    let line = s[..i].rsplit('\n').next().unwrap_or("");
                    if line.trim_start().starts_with("//") || line.ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = s[i + m.len()..].trim_start();
                    if let Some(mut k) = literal(rest) {
                        if let Some(at) = rest.split_once("\" @ ").filter(|(a, _)| a[1..] == *k).and_then(|(_, b)| literal(b)) {
                            k = format!("{k}@{at}");
                        }
                        n += 1;
                        for (t, l) in tables.iter().zip(&Lang::ALL[1..]) {
                            if !t.contains_key(&k) {
                                missing.insert(format!("{}: {k:?} ({})", l.code(), f.file_name().unwrap().to_string_lossy()));
                            }
                        }
                    }
                }
            }
        }
        assert!(n > 3000, "文を見つけられません ({n})");
        assert!(missing.is_empty(), "訳の表 (lang/*.json) に足してください: {} 件\n{}", missing.len(), missing.into_iter().take(80).collect::<Vec<_>>().join("\n"));
    }
}

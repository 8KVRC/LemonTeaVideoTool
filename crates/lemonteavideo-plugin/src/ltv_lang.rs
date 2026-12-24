//! Rust の LTV プラグインを多言語にする道具（API 1.8）。std と `ltv_abi.rs` だけに依存する。プラグインが `ltv_abi.rs` と一緒に取り込む。
//!
//! 使い方:
//!
//! ```ignore
//! mod ltv_abi;
//! mod ltv_lang;
//! use ltv_lang::{tf, tr};
//!
//! // 1 行 = 1 つの文: [日本語 (原文), 英語, 簡体中国語, 繁体中国語, 韓国語]。空の訳は「訳がない」
//! static TEXTS: &[ltv_lang::Row] = &[
//!     ["強さ", "Strength", "强度", "強度", "강도"],
//!     ["{path} を開けません", "Cannot open {path}", "无法打开 {path}", "無法開啟 {path}", "{path} 파일을 열 수 없습니다"],
//! ];
//!
//! // 一覧 (ltv_plugin_list): language: ltv_lang::SOURCE, translate: Some(ltv_lang::translate)
//! // ltv_plugin_entry の中: ltv_lang::init(host, TEXTS);
//! // 動いているあいだの文 (エラー・進み具合): tr("強さ")、tf!("{path} を開けません", path = p.display())
//! ```
//!
//! 名前・説明・値の名前・選択肢・単位は、記述には日本語 (原文) を書いておけば、ホストが `translate` で訳を聞く。
#![allow(dead_code, unused_macros, unused_imports)]

use crate::ltv_abi::{cstr, ltv_host};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering};

/// 1 つの文の 5 言語（並びは `CODES`。1 つ目が原文）
pub type Row = [&'static str; 5];
/// 言語の名前（`ltv_host::language` が返すもの・`translate` に渡されるもの）
pub const CODES: [&str; 5] = ["ja", "en", "zh-Hans", "zh-Hant", "ko"];
/// 原文の言語（`ltv_plugin_list::language` に入れる）
pub const SOURCE: *const c_char = c"ja".as_ptr();

struct Entry {
    row: &'static Row,
    c: [CString; 5],
}

static HOST: AtomicPtr<ltv_host> = AtomicPtr::new(std::ptr::null_mut());
static TABLE: OnceLock<HashMap<&'static str, Entry>> = OnceLock::new();

/// `ltv_plugin_entry` で 1 回呼ぶ（ホストは DLL が読み込まれているあいだずっと有効）
pub fn init(host: *const ltv_host, rows: &'static [Row]) {
    HOST.store(host.cast_mut(), Ordering::Release);
    TABLE.get_or_init(|| rows.iter().map(|row| (row[0], Entry { row, c: row.map(|s| CString::new(s).unwrap_or_default()) })).collect());
}

fn index_of(code: &str) -> Option<usize> {
    CODES.iter().position(|c| *c == code)
}

/// 今の画面の言語の番号（`CODES` の並び。1.8 より前のホスト・ホストなしの試験では原文）
fn current() -> usize {
    let h = HOST.load(Ordering::Acquire).cast_const();
    let Some(r) = (unsafe { h.as_ref() }) else { return 0 };
    if !r.has_language() {
        return 0;
    }
    let Some(f) = r.language else { return 0 };
    let code = unsafe { cstr(f(h)) };
    // 知らない言語 (あとの版のホスト) には英語
    index_of(&code).unwrap_or(1)
}

/// ホストが記述の文の訳を聞く口（`ltv_plugin_list::translate` に入れる）
pub unsafe extern "C" fn translate(language: *const c_char, text: *const c_char) -> *const c_char {
    std::panic::catch_unwind(|| {
        let (lang, text) = unsafe { (cstr(language), cstr(text)) };
        let e = TABLE.get().and_then(|t| t.get(text.as_str()));
        match (e, index_of(&lang)) {
            (Some(e), Some(i)) if !e.row[i].is_empty() => e.c[i].as_ptr(),
            _ => std::ptr::null(),
        }
    })
    .unwrap_or(std::ptr::null())
}

/// 原文を今の画面の言語の訳にする（訳がなければ英語、英語もなければ原文）
pub fn tr(text: &'static str) -> &'static str {
    let i = current();
    let Some(e) = TABLE.get().and_then(|t| t.get(text)).filter(|_| i > 0) else { return text };
    [e.row[i], e.row[1]].into_iter().find(|s| !s.is_empty()).unwrap_or(text)
}

/// 文の `{名前}` に値を入れる（入れた値の中の { } はそのまま）
pub fn fill(text: &str, args: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(a) = rest.find('{') {
        out.push_str(&rest[..a]);
        rest = &rest[a..];
        let hit = rest.find('}').and_then(|b| args.iter().find(|(k, _)| *k == &rest[1..b]).map(|(_, v)| (b, v)));
        match hit {
            Some((b, v)) => {
                out.push_str(v);
                rest = &rest[b + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 値を入れる文を今の言語で: `tf!("{path} を開けません", path = p.display())`
macro_rules! tf {
    ($s:literal $(, $k:ident = $v:expr)* $(,)?) => {
        $crate::ltv_lang::fill($crate::ltv_lang::tr($s), &[$((stringify!($k), ($v).to_string())),*])
    };
}
pub(crate) use tf;

/// 試験用: 表の誤り（訳の抜け・`{名前}` の違い・ソース `sources` の `tr("…")`・`tf!("…")`・`c"…"` の日本語で表にないもの）を返す
pub fn problems(rows: &[Row], sources: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let names = |s: &str| {
        let mut v: Vec<String> = s.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|(n, _)| n.to_string()).collect();
        v.sort();
        v
    };
    for r in rows {
        for (i, t) in r.iter().enumerate() {
            if t.is_empty() {
                out.push(format!("{}: {} の訳がない", r[0], CODES[i]));
            } else if names(t) != names(r[0]) {
                out.push(format!("{}: {} の {{ }} の中の名前が違う", r[0], CODES[i]));
            }
        }
        if rows.iter().filter(|x| x[0] == r[0]).count() > 1 {
            out.push(format!("{}: 2 つある", r[0]));
        }
    }
    for src in sources {
        for mark in ["tr(\"", "tf!(\"", "c\""] {
            for (at, _) in src.match_indices(mark) {
                // 名前の途中 (`as_str("…")` など) は違う
                if src[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let text = src[at + mark.len()..].split('"').next().unwrap_or("");
                if text.chars().any(|c| c >= '\u{3000}') && !rows.iter().any(|r| r[0] == text) {
                    out.push(format!("{text}: 表にない"));
                }
            }
        }
    }
    out
}

//! `lemonteavideo_i18n::tf!` の中身。
//!
//! `tf!("{n} 個のクリップ", 値…)` を、今の言語に合わせた `format!` に置き換える。訳は `lemonteavideo-i18n/lang/*.json`
//! （日本語の原文 → 訳）からコンパイル時に引くので、差し込みの名前や書式の間違いはコンパイルエラーになる。
//! 訳がなければ英語、英語もなければ日本語のまま。やさしい日本語は、言い換えがなければ日本語のまま。

use proc_macro::TokenStream;
use proc_macro2::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream as Ts, TokenTree as Tt};
use std::collections::HashMap;
use std::sync::OnceLock;

/// 言語ごとの表（`lemonteavideo_i18n::Lang` の並びから日本語を除いたもの）
const FILES: [&str; 5] = [
    include_str!("../../lemonteavideo-i18n/lang/en.json"),
    include_str!("../../lemonteavideo-i18n/lang/zh-Hans.json"),
    include_str!("../../lemonteavideo-i18n/lang/zh-Hant.json"),
    include_str!("../../lemonteavideo-i18n/lang/ko.json"),
    include_str!("../../lemonteavideo-i18n/lang/ja-easy.json"),
];
/// `FILES` の、やさしい日本語の番号
const EASY: usize = 4;

fn tables() -> &'static [HashMap<String, String>; 5] {
    static T: OnceLock<[HashMap<String, String>; 5]> = OnceLock::new();
    T.get_or_init(|| FILES.map(|f| serde_json::from_str(f).expect("lang/*.json を読めません")))
}

struct Input {
    text: syn::LitStr,
    rest: Ts,
}

impl syn::parse::Parse for Input {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        Ok(Input { text: input.parse()?, rest: input.parse()? })
    }
}

fn path(parts: &[&str]) -> Vec<Tt> {
    let mut v = Vec::new();
    for p in parts {
        v.push(Tt::Punct(Punct::new(':', Spacing::Joint)));
        v.push(Tt::Punct(Punct::new(':', Spacing::Alone)));
        v.push(Tt::Ident(Ident::new(p, Span::call_site())));
    }
    v
}

/// `match ::lemonteavideo_i18n::index() { 1 => ::std::format!(訳, 値…), … , _ => ::std::format!(原文, 値…) }`
#[proc_macro]
pub fn tf(input: TokenStream) -> TokenStream {
    let Input { text, rest } = match syn::parse(input) {
        Ok(i) => i,
        Err(e) => return e.to_compile_error().into(),
    };
    let ja = text.value();
    let t = tables();
    let format = |s: &str| {
        let mut lit = Literal::string(s);
        // 文字列の中の {名前} が呼び出した所の変数を指すように
        lit.set_span(text.span());
        let mut args = Ts::from(Tt::Literal(lit));
        args.extend(rest.clone());
        let mut v = path(&["std", "format"]);
        v.push(Tt::Punct(Punct::new('!', Spacing::Alone)));
        v.push(Tt::Group(Group::new(Delimiter::Parenthesis, args)));
        v
    };
    let arm = |pat: Tt, body: Vec<Tt>| {
        let mut v = vec![pat, Tt::Punct(Punct::new('=', Spacing::Joint)), Tt::Punct(Punct::new('>', Spacing::Alone))];
        v.extend(body);
        v.push(Tt::Punct(Punct::new(',', Spacing::Alone)));
        v
    };
    let mut arms: Vec<Tt> = Vec::new();
    for (i, table) in t.iter().enumerate() {
        if let Some(s) = table.get(&ja).or_else(|| t[0].get(&ja).filter(|_| i != EASY)) {
            arms.extend(arm(Tt::Literal(Literal::usize_unsuffixed(i + 1)), format(s)));
        }
    }
    arms.extend(arm(Tt::Ident(Ident::new("_", Span::call_site())), format(&ja)));
    let mut out = vec![Tt::Ident(Ident::new("match", Span::call_site()))];
    out.extend(path(&["lemonteavideo_i18n", "index"]));
    out.push(Tt::Group(Group::new(Delimiter::Parenthesis, Ts::new())));
    out.push(Tt::Group(Group::new(Delimiter::Brace, arms.into_iter().collect())));
    // 式のどこに置いても 1 つの式になるように括る
    Ts::from(Tt::Group(Group::new(Delimiter::Brace, out.into_iter().collect()))).into()
}

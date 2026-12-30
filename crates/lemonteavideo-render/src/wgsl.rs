//! 合成のシェーダー（`gpu.wgsl`）から、1 つのパイプラインに要る宣言だけを抜き出す。
//!
//! 全体は 4,000 行あり、そのまま渡すと、使わない関数もパイプラインごとに毎回読み込んで変換することになる（1 本 25 ミリ秒ほど。100 本を超えると、
//! 作っておくだけで何秒もかかる）。また、何十種類もの絵柄を 1 つのシェーダーに入れると、古い内蔵 GPU のドライバーは、コンパイルに何秒もかかる。
//! そこで、入り口の関数から名前をたどって要るものだけを残し、`switch (KIND)` は、作る種類の枝だけにする。
//!
//! 扱う書き方は `gpu.wgsl` のものだけ: コメントは `//`、種類で分けるのは `switch (KIND) { case 1u: { ... } case 2u, 3u: { ... } default: { ... } }`
//! （枝の中に `break` を書かない）。ほかの所の `KIND` は、その番号になる

use std::collections::HashMap;

/// 一番外側の宣言 1 つ（関数・定数・型・変数）。コメントは除いてある
struct Item {
    name: String,
    text: String,
}

pub(crate) struct Source {
    items: Vec<Item>,
    index: HashMap<String, usize>,
}

const SWITCH: &str = "switch (KIND) {";

impl Source {
    /// `gpu.wgsl`
    pub(crate) fn get() -> &'static Source {
        static SRC: std::sync::OnceLock<Source> = std::sync::OnceLock::new();
        SRC.get_or_init(|| Source::parse(include_str!("gpu.wgsl")))
    }

    fn parse(src: &str) -> Source {
        let src: String = src.lines().map(|l| l.split_once("//").map_or(l, |x| x.0).trim_end()).filter(|l| !l.is_empty()).flat_map(|l| [l, "\n"]).collect();
        let mut items = Vec::new();
        let mut rest = src.trim_start();
        while !rest.is_empty() {
            // `;` か、対になる `}` まで
            let end = match rest.find([';', '{']) {
                Some(i) if rest.as_bytes()[i] == b'{' => close(rest, i) + 1,
                Some(i) => i + 1,
                None => rest.len(),
            };
            let text = rest[..end].to_string();
            let words = words(&text).collect::<Vec<_>>();
            let at = words.iter().position(|w| matches!(*w, "fn" | "struct" | "const" | "var")).expect("gpu.wgsl の宣言");
            // `var<storage, read> 名前`・`var<uniform> 名前`
            let name = words[at + 1..].iter().find(|w| !matches!(**w, "uniform" | "storage" | "read")).expect("宣言の名前").to_string();
            items.push(Item { name, text });
            // 構造体の後ろの `;` も飛ばす
            rest = rest[end..].trim_start_matches(|c: char| c.is_whitespace() || c == ';');
        }
        let index = items.iter().enumerate().map(|(i, x)| (x.name.clone(), i)).collect();
        Source { items, index }
    }

    /// 頂点シェーダー `vs` と、`entry` に要る宣言だけの WGSL。`KIND` は `kind` にする
    pub(crate) fn pick(&self, entry: &str, kind: u32) -> String {
        let mut out: Vec<Option<String>> = self.items.iter().map(|_| None).collect();
        let mut todo = vec![self.index["vs"], self.index[entry]];
        while let Some(i) = todo.pop() {
            if out[i].is_some() {
                continue;
            }
            let text = choose(&self.items[i].text, kind);
            todo.extend(words(&text).filter_map(|w| self.index.get(w)));
            out[i] = Some(text);
        }
        out.into_iter().flatten().collect::<Vec<_>>().join("\n")
    }
}

/// `open` にある `{` と対になる `}` の位置
fn close(s: &str, open: usize) -> usize {
    let mut depth = 0;
    for (i, c) in s.bytes().enumerate().skip(open) {
        match c {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    panic!("gpu.wgsl の括弧が閉じていない");
}

/// 名前（英数字と `_`。数字で始まるものは除く）
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').filter(|w| w.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_'))
}

/// `switch (KIND)` を、`kind` の枝の中身だけにする（枝の中のものも）。残りの `KIND` は数字に
fn choose(text: &str, kind: u32) -> String {
    let mut t = text.to_string();
    while let Some(at) = t.find(SWITCH) {
        let end = close(&t, at + SWITCH.len() - 1);
        let mut rest = &t[at + SWITCH.len()..end];
        let (mut hit, mut default) = (None, "{}");
        while let Some(open) = rest.find('{') {
            let (label, stop) = (rest[..open].trim(), close(rest, open));
            let body = &rest[open..=stop];
            match label.strip_prefix("case ").and_then(|l| l.strip_suffix(':')) {
                Some(l) if l.split(',').any(|n| n.trim().trim_end_matches('u').parse() == Ok(kind)) => hit = Some(body),
                Some(_) => {}
                None => default = body,
            }
            rest = &rest[stop + 1..];
        }
        t = [&t[..at], hit.unwrap_or(default), &t[end + 1..]].concat();
    }
    if !t.contains("KIND") {
        return t;
    }
    // 名前の一部（`KIND_…`）は使っていない
    t.replace("KIND", &format!("{kind}u"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_needed() {
        let s = Source::get();
        let has = |t: &str, n: &str| words(t).any(|w| w == n);
        // 飾りの粒: ハートの分だけ
        let heart = s.pick("fs_decor", 3);
        assert!(has(&heart, "fs_decor") && has(&heart, "dc_heart") && has(&heart, "vs") && has(&heart, "U"));
        for n in ["dc_star", "dc_snow", "dc_burst", "fr_lemon", "fs_fruit", "KIND", "smp", "prog"] {
            assert!(!has(&heart, n), "{n}");
        }
        // どの種類とも違う番号は default
        assert!(has(&s.pick("fs_decor", 18), "dc_sdf"));
        assert!(!has(&s.pick("fs_out", 0), "dc_smooth"));
        // 全体（162 KB）よりずっと短い
        assert!(heart.len() < 12_000, "{}", heart.len());
    }

    #[test]
    fn picks_the_branch() {
        let t = "fn f() -> u32 { switch (KIND) { case 1u, 2u: { switch (KIND) { case 2u: { return KIND; } default: { return 9u; } } } case 3u: { return a(); } default: { return b(); } } }";
        let f = |k| choose(t, k).split_whitespace().collect::<String>();
        assert_eq!(f(1), "fnf()->u32{{{return9u;}}}");
        assert_eq!(f(2), "fnf()->u32{{{return2u;}}}");
        assert_eq!(f(3), "fnf()->u32{{returna();}}");
        assert_eq!(f(7), "fnf()->u32{{returnb();}}");
    }
}

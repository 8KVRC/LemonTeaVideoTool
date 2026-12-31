//! アニメーション 1 つだけのファイル（ほかの人に渡す）: `.ltvtrans`（自作のトランジション）・`.ltvtext`（自作の文字の出し方・消し方）・
//! `.ltvanim`（ふつうのアニメーション）。
//!
//! 中身は JSON の文字だけで、プログラムは入らない（受け取ったファイルが何かを実行することはない）。線の点は、読める数の並びで書く。
//! 画像の素材を使ったものは、画像のファイルが別に要るので、出せない（SVG は線と塗りになっているので、出せる）。

use super::{Animation, AnimationKind, readable};
use serde_json::{Map, Value, json};

/// ファイルの形の版
const VERSION: u64 = 1;

/// 種類ごとの、ファイルの拡張子と、中に書く名前
pub fn extension(k: AnimationKind) -> &'static str {
    match k {
        AnimationKind::Transition => "ltvtrans",
        AnimationKind::TextIn | AnimationKind::TextOut => "ltvtext",
        AnimationKind::Animation => "ltvanim",
    }
}

fn format(k: AnimationKind) -> &'static str {
    match k {
        AnimationKind::Transition => "lemonteavideo.transition",
        AnimationKind::TextIn => "lemonteavideo.text_in",
        AnimationKind::TextOut => "lemonteavideo.text_out",
        AnimationKind::Animation => "lemonteavideo.animation",
    }
}

/// ファイルの中身を書く
pub fn to_file(a: &Animation) -> Result<String, String> {
    if !a.media_ids().is_empty() {
        return Err(tr!("画像の素材を使っているので、ファイルに出せません (線と塗りだけのものを出せます)").into());
    }
    let mut v = serde_json::to_value(a).map_err(|e| e.to_string())?;
    readable(&mut v);
    if let Some(o) = v.as_object_mut() {
        // プロジェクトの中だけの番号は書かない
        o.shift_remove("id");
        o.shift_remove("kind");
        o.shift_remove("timeline_id");
        o.shift_remove(super::sync::BASE);
        // 取り込んだ先のタイムラインと同期する
        if a.follows().is_some() {
            o.insert("sync".into(), true.into());
        }
    }
    let v = json!({ "format": format(a.kind), "version": VERSION, "app_version": crate::APP_VERSION, "animation": v });
    let mut out = String::new();
    write(&v, 0, &mut out);
    out.push('\n');
    Ok(out)
}

/// ファイルを読む。`id` は空（プロジェクトに入れるときに付ける）。`timeline_id` は、同期するものなら None（入れる側が決める）、しないものなら空の文字
pub fn from_file(text: &str) -> Result<Animation, String> {
    let bad = |e: String| tf!("アニメーションのファイルとして読めません: {e}");
    let mut v: Map<String, Value> = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| bad(e.to_string()))?;
    let name = v.get("format").and_then(Value::as_str);
    let kinds = [AnimationKind::Animation, AnimationKind::Transition, AnimationKind::TextIn, AnimationKind::TextOut];
    let kind = kinds.into_iter().find(|k| name == Some(format(*k))).ok_or_else(|| bad(tr!("形式の名前がありません").into()))?;
    if v.get("version").and_then(Value::as_u64).is_none_or(|n| n > VERSION) {
        return Err(tr!("新しい版のアプリで作ったファイルなので、読めません").into());
    }
    let mut a = v.remove("animation").filter(Value::is_object).ok_or_else(|| bad(tr!("中身がありません").into()))?;
    a["id"] = Value::from("");
    let sync = a.as_object_mut().and_then(|o| o.shift_remove("sync")).is_some_and(|v| v == true);
    let mut a: Animation = serde_json::from_value(a).map_err(|e| bad(e.to_string()))?;
    a.kind = kind;
    a.timeline_id = (kind.is_plain() && !sync).then(String::new);
    if !a.media_ids().is_empty() {
        return Err(tr!("画像の素材を使ったファイルは読めません").into());
    }
    a.check()?;
    Ok(a)
}

/// 小さなものは 1 行に、大きなものは項目ごとに改行して書く（人が読めて、行も増えすぎない）
fn write(v: &Value, depth: usize, out: &mut String) {
    const WIDE: usize = 200;
    let one = v.to_string();
    // 数だけの並び（線の点）は、長くても 1 行
    let flat = v.as_array().is_some_and(|a| a.iter().all(|x| !x.is_object() && !x.is_array()));
    if one.len() <= WIDE && depth > 0 || flat || !(v.is_object() || v.is_array()) {
        out.push_str(&one);
        return;
    }
    let pad = |d: usize| " ".repeat(d);
    let list: Vec<(Option<&String>, &Value)> = match v {
        Value::Object(o) => o.iter().map(|(k, v)| (Some(k), v)).collect(),
        Value::Array(a) => a.iter().map(|v| (None, v)).collect(),
        _ => Vec::new(),
    };
    let (open, close) = if v.is_object() { ('{', '}') } else { ('[', ']') };
    out.push(open);
    for (i, (k, v)) in list.iter().enumerate() {
        out.push_str(if i > 0 { ",\n" } else { "\n" });
        out.push_str(&pad(depth + 1));
        if let Some(k) = k {
            out.push_str(&Value::from(k.as_str()).to_string());
            out.push_str(": ");
        }
        write(v, depth + 1, out);
    }
    out.push('\n');
    out.push_str(&pad(depth));
    out.push(close);
}

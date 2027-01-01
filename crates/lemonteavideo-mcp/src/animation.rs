//! アニメーション（ベクター）のツール: 書き方の説明・データを読む・絵を表にして見る・SVG の取り込み。
//! 変えるのは `edit` の編集コマンド（`create_animation`・`set_symbol`・`set_cel` など）で行う。

use crate::ops;
use anyhow::{Context, Result, bail};
use lemonteavideo_core::animation::{Animation, AnimationKind, Shape, Symbol, readable, samples};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Project, TextStyle};
use lemonteavideo_render::text::TextRenderer;
use lemonteavideo_render::vector::Painter;
use serde_json::{Value, json};
use std::fmt::Write;

/// 書き方（`animation_guide` の答え）
const GUIDE: &str = r##"アニメーション (ベクター) の作り方

AI がデータ (JSON) だけで、線と塗りの絵と動きを作れます。画面で描いたものと同じデータなので、あとから人が直せます。
手順: 1. create_animation で作る → 2. set_symbol で部品 (体・目・口・腕・背景など) を作る → 3. ステージのレイヤーに部品を置き、set_layer の cels か set_cel で動かす → 4. view_animation で絵を見て直す (何度でも) → 5. edit の add_clip でタイムラインに置き、get_frame で確かめる。

■ 座標と時間
- 左上が 0,0、右と下が正。広さは width x height (既定 1920x1080)。数は物差しで、絵の細かさではない (8K のタイムラインに置けば 8K の細かさで描く)。
  ユーザーがあとから描き足すなら、画面で作ったものと同じになるように、置くタイムラインの解像度とフレームレート (get_timeline で分かる) を width・height・frame_rate に書く
- 同じ解像度・フレームレートのタイムラインがあれば、それと同期する (画面で作ったものも同じ。相手は timeline_id で選べる。"" で同期しない)。ユーザーがタイムライン設定の解像度・フレームレートを変えると、
  見た目と動きの速さのまま、座標・太さ・フレームの番号がその設定に合わせて直る。project_summary の大きさ・fps が書いたときと違えば、get_animation で読み直してから直す
- 時間はフレーム (既定 24 fps)。ステージの長さ (length) を過ぎるとくり返す。くり返しをつなぐには、最後の絵を at = length に置いて (表示はされない)、最初の絵と同じにする
- 部品の中は、部品の原点 (0,0) のまわりに描く。そこが回転・拡大の中心になる (腕なら肩を 0,0 に)

■ データの形
アニメーション: {id, name, width, height, frame_rate, timeline_id?: 同期しているタイムライン, root: "ステージのシンボルの id", symbols: [シンボル]}
シンボル (部品。ステージも): {id: "eye" など分かる名前, name, length: フレーム数, layers: [レイヤー]}
レイヤー (後ろに書いたものほど手前): {id, name, cels: [絵], opacity?: 0〜1, blend?: add|screen|multiply|overlay|difference|lighten|darken, mask?: "切り抜く形のレイヤーの id", mask_invert?, hidden?}
  mask に使ったレイヤーは、自分では表示されない
絵: {at: 始まるフレーム, items: [もの], tween?: {ease, spin?: 途中で回す回数}}  次の絵の at まで続く。items が空なら白紙
  tween: 次の絵の「同じ id のもの」まで、位置・大きさ・回転・不透明度・色・太さ、点の数が同じなら形も、なめらかに動かす。
  ease: "linear" | "in" (だんだん速く) | "out" (だんだん遅く) | "in_out" | [x1, y1, x2, y2] (CSS の cubic-bezier と同じ。y が 1 を超えると行き過ぎて戻る)
もの (後ろに書いたものほど手前)。どれにも付けられる項目: id, x, y, scale_x, scale_y, rotation (時計回りの度), origin: [x, y] (回転・拡大の中心。その中の座標), opacity, parent: "同じシンボルのものの id" (その動きを引き継ぐ。x, y は相手の中の座標), erase: true (描く代わりに、同じ絵の下のものを消す)
- {type: "stroke", points: [x, y, 太さの割合, x, y, 太さの割合, ...], size: 太さ, color}  手描きの線。点の間はなめらかな曲線。割合を 0.2 → 1 → 0.2 のようにすると入り抜きのある線になる。4〜10 点くらいで十分
- {type: "path", d: "SVG の path と同じ", fill?: 色かグラデーション, line?: {color, width} (丸い縁), rule?: "evenodd"}
  グラデーション: {type: "linear"|"radial", from: [x, y], to: [x, y], stops: [[0, "#ffffff"], [1, "#000000"]]}  radial は from が中心、to までが半径
- {type: "symbol", symbol: "部品の id", play?: "loop" (既定。外側の時間のまま進んでくり返す) | "once" (現れてから 1 回) | "still" (frame 番目の絵のまま), frame?: 0, speed?: 1}
- {type: "text", text: "文字", style: {size, color, outline_color, outline_width, font, ...}}  文字のクリップと同じ書式。真ん中が 0,0
- {type: "image", media_id: "m1", width?, height?}  素材に登録した画像。真ん中が 0,0
- {type: "input", which: "from"|"to"}  自作のトランジションの、前の映像・次の映像 (下の説明)。ステージいっぱいで、左上が 0,0
- {type: "input", which: "text"}  自作の文字の出し方・消し方の、文字 1 つ分 (下の説明)。真ん中が 0,0
色は "#RRGGBB" か "#RRGGBBAA"

■ edit のコマンド (symbol_id の省略はステージ)
- create_animation {name, kind?: "transition"|"text_in"|"text_out", width?, height?, frame_rate?, length?, root?, symbols?: [シンボル, ..], timeline_id?}  symbols を渡すと丸ごと作る (root の省略は最初のもの)。created: アニメーション
- set_animation {animation_id, name?, kind?: "animation"|"transition"|"text_in"|"text_out", width?, height?, frame_rate?, root?, timeline_id?: 同期するタイムライン ("" でやめる。width・height・frame_rate を変えても、やめる)} / duplicate_animation {animation_id, name} / remove_animation {animation_id} (置かれていれば断る)
- set_symbol {animation_id, symbol_id?, name?, length?, layers?}  なければ作り、あれば書いた項目だけ変える / remove_symbol {animation_id, symbol_id}
- set_layer {animation_id, symbol_id?, layer_id?, name?, cels?, opacity?, blend?, mask? ("" で外す), mask_invert?, hidden?, locked?, below? (このレイヤーのすぐ下へ。"" で一番上)} / remove_layer {animation_id, symbol_id?, layer_id}
- set_cel {animation_id, symbol_id?, layer_id, at, items?, tween? (null で外す)} / remove_cel {animation_id, symbol_id?, layer_id, at}
- edit_items {animation_id, symbol_id?, layer_id, at, set?: [{id か index (0 が一番奥), 変える項目だけ}, ..], remove?: [id か番号, ..], below?}  絵の一部だけを直す。null の項目は消す。その id がなければ足す
- 置く: add_clip {timeline_id, track_id, source: {"type": "animation", "animation_id": "an1", "play"?: "loop"|"once", "snap_frames"?: true (補間もアニメーションのフレームごとに進める)}, start, source_in: 0, duration}。長さは自由 (loop はくり返し、once は最後の絵で止まる)。拡大 1 は、座標の 1 がタイムラインの 1 画素。画面いっぱいにするなら set_clip_transform の scale = タイムラインの幅 / width
- set_clip_animation {timeline_id, clip_id, animation_id?, play?, snap_frames?}

■ きれいに見せるこつ
- 1 つのものを、部品に分けてから動かす。目・口は、形の違う絵を並べた部品にして、still と frame で差し替えるか、loop でまばたきさせる
- はねる・着地する動きは、つぶす (scale_x 1.15, scale_y 0.85) と伸ばす (0.92, 1.1) を入れ、origin を足元にする。上がるときは ease "out"、落ちるときは "in"
- 奥の景色はゆっくり、手前は速く動かすと奥行きが出る。影を 1 つ足すだけでも立体的に見える
- 縁の線は、塗りの上に stroke で、場所ごとに太さを変えて描くと手描きらしくなる
- 作ったら必ず view_animation で見る。細かい所は symbol_id で部品だけを大きく見る

■ 自作のトランジション (クリップの切れ目に掛ける)
create_animation に "kind": "transition" を付け、ステージに前の映像・次の映像 (type "input") を置く。
- ふつうは下から、前の映像 (from) → 窓の形 → 次の映像 (to。窓の形を mask にする) → 飾りの絵。映像は x・y・scale・rotation・opacity と補間でも動かせる (すべらせる・回す・縮めるなど)。2 枚以上置いてもよい
- 始め (at 0) は前の映像だけ、最後のフレーム (at = length - 1) は次の映像だけが、画面いっぱいに見えるようにする。長さは、切れ目に掛けた長さに合わせて伸び縮みする
- width・height の割合は、使うタイムラインに合わせる (違うときは、画面を埋める大きさにするので、はみ出した所は切れる)
- 付ける: set_clip_transition {timeline_id, clip_id, edge: "in", transition: {"kind": {"animation": "an1"}, "duration": 1}}。VR のタイムラインでは使えない。できあがりは get_frame で見る
- view_animation では、映像の所に見本の絵 (「前の映像」「次の映像」と書いた色の面) が出る
見本 (丸い窓):
{"op": "create_animation", "name": "丸い窓", "kind": "transition", "length": 24, "root": "stage", "symbols": [
 {"id": "stage", "name": "ステージ", "length": 24, "layers": [
  {"id": "from", "cels": [{"at": 0, "items": [{"type": "input", "which": "from"}]}]},
  {"id": "window", "cels": [
   {"at": 0, "tween": {"ease": "in_out"}, "items": [{"id": "w", "type": "path", "d": "M -100 0 A 100 100 0 0 1 100 0 A 100 100 0 0 1 -100 0 Z", "fill": "#000000", "x": 960, "y": 540, "scale_x": 0.01, "scale_y": 0.01}]},
   {"at": 23, "items": [{"id": "w", "type": "path", "d": "M -100 0 A 100 100 0 0 1 100 0 A 100 100 0 0 1 -100 0 Z", "fill": "#000000", "x": 960, "y": 540, "scale_x": 11.3, "scale_y": 11.3}]}]},
  {"id": "to", "mask": "window", "cels": [{"at": 0, "items": [{"type": "input", "which": "to"}]}]}]}]}

■ 自作の文字の出し方・消し方 (文字のクリップの登場と退場に付ける)
create_animation に "kind": "text_in" (出し方) か "text_out" (消し方) を付け、ステージの真ん中に文字 1 つ分 (type "input"、which "text") を置く。
- このアニメーションが、1 文字 (単語・行にもできる) ごとに、少しずつずれて掛かる。ステージは文字の大きさに合わせて伸び縮みし、文字の大きさはステージの短い辺の半分 (800x800 なら 400)。飾りはステージからはみ出してもよい
- text_in は、始めは見えず (opacity 0 や小さな scale)、最後は「いつもの字」(真ん中・拡大 1・回転 0・不透明度 1、飾りなし) にする。退場に使うと、逆に動く。text_out は、始めがいつもの字で、最後は見えないようにする
- 文字のレイヤーを mask で切り抜く・薄くする・文字を 2 枚以上置く (残像) のもよい。文字のレイヤーより下の絵は全部の字の後ろに、上の絵は全部の字の手前に出る
- 付ける: set_clip_effects の text_show に、own_in (登場)・own_out (退場) を書く。
  {"id": 0, "kind": "text_show", "own_in": "an1", "own_out": "an1", "values": {"show_in": 0, "show_out": 0, "in_secs": 1.5, "out_secs": 1.5, "spread": 70, "order": 0, "unit": 0}}
  in_secs・out_secs = 全部の字が動き終わるまでの秒、spread = 重なり % (0 は 1 つずつ順に、100 は一斉に)、order = 0 前から / 1 後ろから / 2 真ん中から / 3 ばらばら、unit = 0 1 文字 / 1 単語 / 2 行。できあがりは get_frame で見る
- view_animation では、文字の所に見本の字が出る
見本 (伸び上がって、黄色い点がはじける):
{"op": "create_animation", "name": "はずむ字", "kind": "text_in", "width": 800, "height": 800, "length": 24, "root": "stage", "symbols": [
 {"id": "stage", "name": "ステージ", "length": 24, "layers": [
  {"id": "text", "cels": [
   {"at": 0, "tween": {"ease": [0.34, 1.56, 0.64, 1]}, "items": [{"id": "t", "type": "input", "which": "text", "x": 400, "y": 400, "origin": [0, 200], "scale_y": 0.1, "opacity": 0}]},
   {"at": 16, "items": [{"id": "t", "type": "input", "which": "text", "x": 400, "y": 400, "origin": [0, 200]}]}]},
  {"id": "dots", "cels": [
   {"at": 0, "items": []},
   {"at": 8, "tween": {"ease": "out"}, "items": [{"id": "d", "type": "path", "d": "M -280 -240 a 20 20 0 1 0 40 0 a 20 20 0 1 0 -40 0 Z M 240 -240 a 20 20 0 1 0 40 0 a 20 20 0 1 0 -40 0 Z", "fill": "#ffc93c", "x": 400, "y": 400, "scale_x": 0.4, "scale_y": 0.4}]},
   {"at": 20, "items": [{"id": "d", "type": "path", "d": "M -280 -240 a 20 20 0 1 0 40 0 a 20 20 0 1 0 -40 0 Z M 240 -240 a 20 20 0 1 0 40 0 a 20 20 0 1 0 -40 0 Z", "fill": "#ffc93c", "x": 400, "y": 400, "opacity": 0}]}]}
 ]}]}

■ 小さな見本 (はねるボール)
{"op": "create_animation", "name": "はねるボール", "length": 24, "root": "stage", "symbols": [
 {"id": "stage", "name": "ステージ", "length": 24, "layers": [
  {"id": "ground", "cels": [{"at": 0, "items": [{"type": "path", "d": "M 0 860 H 1920 V 1080 H 0 Z", "fill": "#7cc36a"}]}]},
  {"id": "ball", "cels": [
   {"at": 0, "tween": {"ease": "out"}, "items": [{"id": "b", "type": "symbol", "symbol": "ball", "x": 960, "y": 760, "scale_x": 1.15, "scale_y": 0.85, "origin": [0, 100]}]},
   {"at": 12, "tween": {"ease": "in"}, "items": [{"id": "b", "type": "symbol", "symbol": "ball", "x": 960, "y": 300, "origin": [0, 100]}]},
   {"at": 24, "items": [{"id": "b", "type": "symbol", "symbol": "ball", "x": 960, "y": 760, "scale_x": 1.15, "scale_y": 0.85, "origin": [0, 100]}]}]}]},
 {"id": "ball", "name": "ボール", "length": 1, "layers": [{"id": "l", "cels": [{"at": 0, "items": [
  {"type": "path", "d": "M -100 0 A 100 100 0 1 1 100 0 A 100 100 0 1 1 -100 0 Z", "fill": {"type": "radial", "from": [-30, -40], "to": [80, 90], "stops": [[0, "#ffd9a0"], [1, "#f0803c"]]}},
  {"type": "stroke", "size": 12, "color": "#5a2d14", "points": [-100, 0, 1, 0, -100, 0.7, 100, 0, 1, 0, 100, 1.2, -100, 0, 1]}]}]}]}]}
"##;

pub fn guide() -> String {
    GUIDE.to_string()
}

fn find<'a>(p: &'a Project, a: &Value) -> Result<&'a Animation> {
    let list = || p.animations.iter().map(|a| format!("{} \"{}\"", a.id, a.name)).collect::<Vec<_>>().join(", ");
    match ops::opt_s(a, "animation_id") {
        Some(id) => p.animation(id).with_context(|| format!("アニメーション {id} がありません (あるもの: {})", if p.animations.is_empty() { "なし".into() } else { list() })),
        None if p.animations.len() == 1 => Ok(&p.animations[0]),
        None if p.animations.is_empty() => bail!("アニメーションがありません (edit の create_animation で作れます。書き方は animation_guide)"),
        None => bail!("animation_id を指定してください: {}", list()),
    }
}

fn symbol<'a>(an: &'a Animation, a: &Value) -> Result<&'a Symbol> {
    let id = ops::opt_s(a, "symbol_id").unwrap_or(&an.root);
    an.symbol(id).with_context(|| format!("シンボル {id} がありません (あるもの: {})", an.symbols.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", ")))
}

/// 概要の 1 行（`project_summary`）
pub fn summary(an: &Animation) -> String {
    let parts: Vec<&str> = an.symbols.iter().filter(|s| s.id != an.root).map(|s| s.id.as_str()).collect();
    format!(
        "{} \"{}\"{} {}x{} {} fps{} {} フレーム ステージ {}{}",
        an.id,
        an.name,
        match an.kind {
            AnimationKind::Animation => "",
            AnimationKind::Transition => " (トランジション)",
            AnimationKind::TextIn => " (文字の出し方)",
            AnimationKind::TextOut => " (文字の消し方)",
        },
        an.width,
        an.height,
        an.frame_rate.as_f64(),
        an.follows().map(|t| format!(" (タイムライン {t} と同期)")).unwrap_or_default(),
        an.length(),
        an.root,
        if parts.is_empty() { String::new() } else { format!(" 部品 {}", parts.join(", ")) }
    )
}

/// 1 回で返すデータの大きさの上限（文字数）。超えたら、並びだけを返す
const MAX_JSON: usize = 60_000;

/// データを読む（点は数の並びで）
pub fn get(p: &Project, a: &Value) -> Result<String> {
    let an = find(p, a)?;
    let (data, what) = match (ops::opt_s(a, "symbol_id"), ops::opt_s(a, "layer_id")) {
        (None, None) => (text(an), format!("{} \"{}\"", an.id, an.name)),
        (_, None) => {
            let s = symbol(an, a)?;
            (text(s), format!("{} のシンボル {}", an.id, s.id))
        }
        (_, Some(l)) => {
            let s = symbol(an, a)?;
            let l = s.layer(l).with_context(|| format!("レイヤー {l} がありません (あるもの: {})", s.layers.iter().map(|l| l.id.as_str()).collect::<Vec<_>>().join(", ")))?;
            let (from, to) = (a.get("from").and_then(Value::as_u64).unwrap_or(0), a.get("to").and_then(Value::as_u64).unwrap_or(u64::MAX));
            let mut l = l.clone();
            // 範囲に見えている絵（前から続いているものも）
            let first = l.cel_at(from as f64).unwrap_or(0);
            let mut i = 0;
            l.cels.retain(|c| {
                i += 1;
                i > first && c.at as u64 <= to
            });
            (text(&l), format!("{} のシンボル {} のレイヤー {}", an.id, s.id, l.id))
        }
    };
    let notes = notes(an);
    if data.len() <= MAX_JSON {
        return Ok(data + &notes);
    }
    // 手描きの多いもの: 並びだけ
    let mut t = format!("{what} のデータは大きい ({} 文字) ので、並びだけを返します。symbol_id と layer_id (と from・to のフレーム) で絞ってください。\n", data.len());
    for s in an.symbols.iter().filter(|s| ops::opt_s(a, "symbol_id").is_none_or(|id| id == s.id)) {
        writeln!(t, "シンボル {} \"{}\" {} フレーム", s.id, s.name, s.length)?;
        for l in &s.layers {
            let n: usize = l.cels.iter().map(|c| c.items.len()).sum();
            let at: Vec<String> = l.cels.iter().take(40).map(|c| c.at.to_string()).collect();
            writeln!(t, "  レイヤー {} \"{}\" 絵 {} 枚 (中のもの {n} 個) at {}{}", l.id, l.name, l.cels.len(), at.join(","), if l.cels.len() > 40 { ",…" } else { "" })?;
        }
    }
    Ok(t + &notes)
}

/// 読める形の JSON
fn text(v: &impl serde::Serialize) -> String {
    let mut v = serde_json::to_value(v).unwrap_or_default();
    readable(&mut v);
    // 同期していないときの空の文字は、見せない
    if let Some(o) = v.as_object_mut().filter(|o| o.get("timeline_id").is_some_and(|t| t == "")) {
        o.shift_remove("timeline_id");
    }
    v.to_string()
}

/// 思ったとおりに動かないかもしれない所（多いときは初めの 12 件）
pub fn notes(an: &Animation) -> String {
    let n = an.notes();
    if n.is_empty() {
        return String::new();
    }
    let more = if n.len() > 12 { format!("\n- ほか {} 件", n.len() - 12) } else { String::new() };
    format!("\n注意 (シンボル/レイヤー/at):\n- {}{more}", n[..n.len().min(12)].join("\n- "))
}

/// 編集したアニメーションの注意（`edit` の答えに付ける）。タイムライン設定を変えたときは、同期しているアニメーションの今の広さと fps・
/// 分けた写しも
pub fn edited_notes(p: &Project, cmds: &[Command], outs: &[lemonteavideo_core::command::Outcome]) -> String {
    let mut ids: Vec<String> = Vec::new();
    let mut synced = String::new();
    for (c, o) in cmds.iter().zip(outs) {
        if let Command::SetTimelineSettings { timeline_id, .. } | Command::PatchTimelineSettings { timeline_id, .. } = c {
            for a in p.animations.iter().filter(|a| a.follows() == Some(timeline_id)) {
                synced += &format!("\nアニメーション {} は {timeline_id} と同期していて、今は {}x{} {} fps です (変わったときは、座標・太さ・フレームの番号も直っています。続けて直すなら get_animation で読み直す)", a.id, a.width, a.height, a.frame_rate.as_f64());
            }
            for id in &o.created {
                synced += &format!("\nアニメーション {id} は、ほかのタイムラインでの見た目が変わらないように分けた写しです (縦横比が変わったため。そちらのクリップは、写しを使っています)");
            }
            continue;
        }
        let id = match c {
            Command::SetSymbol { animation_id, .. } | Command::SetLayer { animation_id, .. } | Command::SetCel { animation_id, .. } | Command::RemoveCel { animation_id, .. } | Command::EditItems { animation_id, .. } | Command::RemoveLayer { animation_id, .. } => animation_id.clone(),
            Command::CreateAnimation { .. } => p.animations.last().map(|a| a.id.clone()).unwrap_or_default(),
            _ => continue,
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    synced + &ids.iter().filter_map(|id| p.animation(id)).map(notes).collect::<String>()
}

/// 見るフレーム: `frames` か、`from`〜`to` を `count` 枚に分けたもの（省略は全体を 12 枚まで）
fn frames(a: &Value, length: u32) -> Result<Vec<f64>> {
    if let Some(v) = a.get("frames").and_then(Value::as_array) {
        let f: Vec<f64> = v.iter().map(|x| x.as_f64().context("frames はフレームの番号 (数) の並びです")).collect::<Result<_>>()?;
        if f.is_empty() || f.len() > 30 {
            bail!("frames は 1〜30 枚です ({} 枚)", f.len());
        }
        return Ok(f);
    }
    let from = a.get("from").and_then(Value::as_f64).unwrap_or(0.0);
    let to = a.get("to").and_then(Value::as_f64).unwrap_or(length as f64).max(from + 1.0);
    let n = a.get("count").and_then(Value::as_u64).unwrap_or(12).clamp(1, 30).min((to - from).ceil() as u64);
    Ok((0..n).map(|i| (from + (to - from) * i as f64 / n as f64).floor()).collect())
}

/// 選んだフレームを、番号を付けて 1 枚の表に並べた絵（PNG）と、その説明
pub fn view(p: &Project, a: &Value) -> Result<(String, Vec<u8>)> {
    let an = find(p, a)?;
    let s = symbol(an, a)?;
    let part = s.id != an.root;
    let list = frames(a, s.length)?;
    let files: std::collections::HashMap<String, std::path::PathBuf> = p.media.iter().map(|m| (m.id.clone(), m.path.clone().into())).collect();
    let mut painter = Painter::new(Box::new(move |id| files.get(lemonteavideo_core::plain_key(id)).cloned()));
    let mut scenes: Vec<_> = list.iter().map(|f| an.scene_of(&s.id, *f)).collect();
    // 自作のトランジションの映像の所は、見本の絵
    for s in &mut scenes {
        s.nodes = samples(std::mem::take(&mut s.nodes), an.width, an.height, &lemonteavideo_render::fonts::new_text_spec());
    }
    // 部品だけを見るときは、見えるものがどのフレームでも収まる範囲（位置が動いて見えるように、範囲は同じ）
    let area = if part {
        let mut b: Option<[f64; 4]> = None;
        for s in &scenes {
            if let Some(n) = painter.bounds(p, s)? {
                b = Some(b.map_or(n, |b| [b[0].min(n[0]), b[1].min(n[1]), b[2].max(n[2]), b[3].max(n[3])]));
            }
        }
        let Some([x0, y0, x1, y1]) = b else { bail!("シンボル {} には、見えるものがありません", s.id) };
        let pad = ((x1 - x0).max(y1 - y0) * 0.06).max(4.0);
        [x0 - pad, y0 - pad, x1 + pad, y1 + pad]
    } else {
        [0.0, 0.0, an.width as f64, an.height as f64]
    };
    let (aw, ah) = (area[2] - area[0], area[3] - area[1]);
    let n = scenes.len();
    let width = a.get("width").and_then(Value::as_u64).map(|w| w.clamp(64, 1920) as f64);
    let most = match n {
        1 => 1280.0,
        2..=4 => 640.0,
        5..=12 => 400.0,
        _ => 300.0,
    };
    let k = width.map_or((most / aw).min(most * 0.75 / ah), |w| w / aw).min(1920.0 / aw.max(ah));
    let (w, h) = (((aw * k).round() as u32).max(1), ((ah * k).round() as u32).max(1));
    let cols = (n as f64).sqrt().ceil().max((1600 / (w + 6)).min(4) as f64).min(n as f64) as u32;
    let rows = (n as u32).div_ceil(cols);
    const LABEL: u32 = 22;
    const GAP: u32 = 6;
    let (tw, th) = (cols * (w + GAP) + GAP, rows * (h + LABEL + GAP) + GAP);
    let mut sheet = [64u8, 66, 72].repeat((tw * th) as usize);
    let back = match ops::opt_s(a, "background") {
        None => [255, 255, 255, 255],
        Some(c) => lemonteavideo_render::text::parse_color(c).with_context(|| format!("background の色 {c} を読めません (#RRGGBB)"))?,
    };
    let mut put = |x: u32, y: u32, img: &lemonteavideo_render::text::RgbaImage| {
        for r in 0..img.h.min(th.saturating_sub(y)) {
            for c in 0..img.w.min(tw.saturating_sub(x)) {
                let s = &img.data[((r * img.w + c) * 4) as usize..][..4];
                let d = &mut sheet[(((y + r) * tw + x + c) * 3) as usize..][..3];
                let al = s[3] as u32;
                (0..3).for_each(|q| d[q] = ((s[q] as u32 * al + d[q] as u32 * (255 - al) + 127) / 255) as u8);
            }
        }
    };
    let mut text = TextRenderer::default();
    let style = TextStyle { size: 15.0, color: "#ffffff".into(), outline_width: 0.0, shadow: None, ..Default::default() };
    for (i, (s, f)) in scenes.iter().zip(&list).enumerate() {
        let (x, y) = (GAP + (i as u32 % cols) * (w + GAP), GAP + (i as u32 / cols) * (h + LABEL + GAP));
        if let Ok(l) = text.render(&format!("{f}"), &style) {
            put(x + 4, y + (LABEL.saturating_sub(l.h)) / 2, &l);
        }
        put(x, y + LABEL, &painter.draw(p, s, &[k, 0.0, 0.0, k, -area[0] * k, -area[1] * k], w, h, !part, Some(back))?);
    }
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, tw, th);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(&sheet)?;
    }
    let mut say = format!("{} \"{}\" の{} フレーム {} (1 枚 {w}x{h}。数字はフレームの番号)", an.id, an.name, if part { format!("シンボル {}", s.id) } else { "ステージ".into() }, list.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(", "));
    if part {
        say += &format!("。写っている範囲は、部品の座標で 左 {:.0}・上 {:.0}・右 {:.0}・下 {:.0}", area[0], area[1], area[2], area[3]);
    }
    Ok((say, png))
}

/// SVG を部品にする編集コマンドと、知らせる文。`animation_id` がなければ、新しいアニメーションにする
pub fn import_svg(p: &Project, a: &Value) -> Result<(Vec<Value>, String)> {
    let tree = match (ops::opt_s(a, "path"), ops::opt_s(a, "svg")) {
        (Some(f), None) => lemonteavideo_media::svg::load(std::path::Path::new(f)).map_err(|e| anyhow::anyhow!("{e}"))?,
        (None, Some(s)) => lemonteavideo_media::svg::parse(s.as_bytes(), None).map_err(|e| anyhow::anyhow!("SVG を読めません: {e}"))?,
        _ => bail!("path (SVG のファイル) か svg (SVG の中身の文字列) のどちらかを指定してください"),
    };
    let an = ops::opt_s(a, "animation_id").map(|_| find(p, a)).transpose()?;
    let file = ops::opt_s(a, "path").and_then(|f| std::path::Path::new(f).file_stem()).map(|s| s.to_string_lossy().into_owned());
    let name = ops::opt_s(a, "name").map(str::to_string).or(file).unwrap_or_else(|| "SVG".into());
    let used = |id: &str| an.is_some_and(|a| a.symbols.iter().any(|s| s.id == id || s.id.starts_with(&format!("{id}-"))));
    let id = match ops::opt_s(a, "symbol_id") {
        Some(id) if used(id) => bail!("シンボル {id} (か {id}-1 など) はもうあります。別の symbol_id を指定してください"),
        Some(id) => id.to_string(),
        None => (1..).map(|n| format!("svg{n}")).find(|id| !used(id)).unwrap_or_default(),
    };
    let im = lemonteavideo_render::svg_import::import(&tree, &id, &name);
    let count: usize = im.symbols.iter().flat_map(|s| &s.layers).flat_map(|l| &l.cels).flat_map(|c| c.items.iter()).filter(|i| !matches!(i.shape, Shape::Symbol { .. })).count();
    if count == 0 {
        bail!("SVG の中に、取り込める図形がありません{}", if im.notes.is_empty() { String::new() } else { format!(" ({})", im.notes.join("・")) });
    }
    let (w, h) = (im.size.0.round().max(1.0) as u32, im.size.1.round().max(1.0) as u32);
    let mut say = format!("「{name}」の図形 {count} 個を取り込みました。シンボル {id} (広さ {w}x{h}、左上が 0,0)");
    if im.symbols.len() > 1 {
        say += &format!("、中の部品 {}", im.symbols[1..].iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "));
    }
    if !im.notes.is_empty() {
        say += &format!("。取り込めなかったもの: {}", im.notes.join("・"));
    }
    let cmds = match an {
        // 中の部品から順に足す（置くものが先にないと断られる）。並びは、全体のあとに、中の部品から
        Some(a) => im.symbols[1..].iter().chain(&im.symbols[..1]).map(|s| json!({"op": "set_symbol", "animation_id": a.id, "symbol_id": s.id, "name": s.name, "length": s.length, "layers": s.layers})).collect(),
        None => vec![json!({"op": "create_animation", "name": name, "width": w, "height": h, "symbols": im.symbols, "root": id})],
    };
    Ok((cmds, say))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::command::Editor;
    use lemonteavideo_core::*;

    fn editor() -> Editor {
        Editor::new(Project::new("t", SequenceSettings::default()))
    }

    fn run(e: &mut Editor, c: Value) -> Result<String> {
        ops::edit(e, &json!({"commands": c}))
    }

    /// 説明の自作のトランジションの見本を、そのまま送れて、クリップの切れ目に付けられる
    #[test]
    fn the_transition_in_the_guide_works() {
        let sample = GUIDE.split("見本 (丸い窓):\n").nth(1).and_then(|s| s.split("\n\n").next()).unwrap();
        let mut e = editor();
        assert_eq!(run(&mut e, json!([serde_json::from_str::<Value>(sample).unwrap()])).unwrap().trim(), "1: OK 作成 an1", "注意も出ない");
        assert!(summary(&e.project.animations[0]).contains("\"丸い窓\" (トランジション) 1920x1080"));
        let tl = e.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
        let v = e.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "v".into() }).unwrap().created[0].clone();
        run(&mut e, json!([0, 4].map(|at| json!({"op": "add_clip", "timeline_id": tl, "track_id": v, "source": {"type": "text", "text": "a"}, "start": at, "source_in": 0, "duration": 4})))).unwrap();
        let c = e.project.sequence(&tl).unwrap().tracks[0].clips[1].id.clone();
        run(&mut e, json!([{"op": "set_clip_transition", "timeline_id": tl, "clip_id": c, "edge": "in", "transition": {"kind": {"animation": "an1"}, "duration": 1}}])).unwrap();
        let t = ops::get_timeline(&e.project, &json!({"timeline_id": tl})).unwrap();
        assert!(t.contains("頭:自作 an1 1.00秒"), "{t}");
        // 映像の所には見本が出る（紙の白だけではない）
        let (_, png) = view(&e.project, &json!({"frames": [0]})).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut img = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut img).unwrap();
        let mid = &img[img.len() / 2 - 300..][..3];
        assert!(mid[2] > mid[0] && mid != [255; 3], "前の映像の見本は青い: {mid:?}");
        // 使っている間は消せない
        assert!(format!("{:#}", run(&mut e, json!([{"op": "remove_animation", "animation_id": "an1"}])).unwrap_err()).contains("トランジションに使われている"));
    }

    /// 説明の文字の出し方の見本を、そのまま送れて、文字のクリップに付けられる
    #[test]
    fn the_letters_in_the_guide_work() {
        let sample = GUIDE.split("見本 (伸び上がって、黄色い点がはじける):\n").nth(1).and_then(|s| s.split("\n\n").next()).unwrap();
        let mut e = editor();
        assert_eq!(run(&mut e, json!([serde_json::from_str::<Value>(sample).unwrap()])).unwrap().trim(), "1: OK 作成 an1", "注意も出ない");
        assert!(summary(&e.project.animations[0]).contains("\"はずむ字\" (文字の出し方) 800x800"));
        let tl = e.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
        let v = e.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "v".into() }).unwrap().created[0].clone();
        run(&mut e, json!([{"op": "add_clip", "timeline_id": tl, "track_id": v, "source": {"type": "text", "text": "レモン"}, "start": 0, "source_in": 0, "duration": 6}])).unwrap();
        let c = e.project.sequence(&tl).unwrap().tracks[0].clips[0].id.clone();
        let effect = GUIDE.lines().find(|l| l.contains("\"own_in\": \"an1\"")).unwrap();
        run(&mut e, json!([{"op": "set_clip_effects", "timeline_id": tl, "clip_id": c, "effects": [serde_json::from_str::<Value>(effect).unwrap()]}])).unwrap();
        let t = ops::get_timeline(&e.project, &json!({"timeline_id": tl})).unwrap();
        assert!(t.contains("text_show (show_in=0 in_secs=1.5") && t.contains("spread=70 own_in=an1 own_out=an1") && !t.contains("palette"), "{t}");
        // 見本の字が出る
        let (_, png) = view(&e.project, &json!({"frames": [20]})).unwrap();
        let mut r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut img = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut img).unwrap();
        assert!(img.chunks_exact(3).filter(|p| p[2] as i32 > p[0] as i32 + 20).count() > 200, "見本の字は紺色");
        assert!(format!("{:#}", run(&mut e, json!([{"op": "remove_animation", "animation_id": "an1"}])).unwrap_err()).contains("文字に使われている"));
    }

    /// 説明の見本を、そのまま送れる。絵も見られる
    #[test]
    fn the_sample_in_the_guide_works() {
        let sample = GUIDE.split("■ 小さな見本").nth(1).and_then(|s| s.split_once('\n')).unwrap().1;
        let mut e = editor();
        let r = run(&mut e, json!([serde_json::from_str::<Value>(sample).unwrap()])).unwrap();
        assert_eq!(r.trim(), "1: OK 作成 an1", "注意も出ない");
        let (say, png) = view(&e.project, &json!({"count": 6})).unwrap();
        assert!(say.contains("ステージ フレーム 0, 4, 8, 12, 16, 20"), "{say}");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let (say, _) = view(&e.project, &json!({"animation_id": "an1", "symbol_id": "ball", "frames": [0]})).unwrap();
        assert!(say.contains("シンボル ball") && say.contains("左 -"), "{say}");
        let got = get(&e.project, &json!({"symbol_id": "ball"})).unwrap();
        assert!(got.contains("\"points\":[-100,0,1,0,-100,0.7,"), "{got}");
        assert!(summary(&e.project.animations[0]).contains("24 フレーム ステージ stage 部品 ball"));
        // ない種類の名前などは、どこが違うかを返す
        for (c, say) in [
            (json!({"op": "edit_items", "animation_id": "an1", "layer_id": "ball", "at": 0, "set": [{"id": "x", "type": "symbol", "symbol": "eye"}]}), "置いているシンボル eye がありません"),
            (json!({"op": "set_cel", "animation_id": "an1", "layer_id": "ball", "at": 0, "items": [{"type": "stroke", "size": 3}]}), "stroke に points がありません"),
        ] {
            let e = format!("{:#}", run(&mut e, json!([c])).unwrap_err());
            assert!(e.contains(say), "{e}");
        }
    }

    /// タイムラインと同じ設定で作ると同期する。設定を変えると、変わったことが分かる
    #[test]
    fn synced_animations_are_told() {
        let mut e = editor();
        let tl = e.apply(Command::CreateTimeline { name: "t".into(), settings: Some(SequenceSettings { width: 1920, height: 1080, frame_rate: Rational::integer(24), ..Default::default() }) }).unwrap().created[0].clone();
        run(&mut e, json!([{"op": "create_animation", "name": "丸"}, {"op": "create_animation", "name": "角", "width": 500}])).unwrap();
        let ids: Vec<String> = e.project.animations.iter().map(|a| a.id.clone()).collect();
        let line = |e: &Editor, i: usize| summary(&e.project.animations[i]);
        assert!(line(&e, 0).contains(&format!("1920x1080 24 fps (タイムライン {tl} と同期) 48 フレーム")) && !line(&e, 1).contains("同期"), "{}", line(&e, 0));
        let data = |e: &Editor, i: usize| get(&e.project, &json!({"animation_id": ids[i]})).unwrap();
        assert!(data(&e, 0).contains(&format!("\"timeline_id\":\"{tl}\"")) && !data(&e, 1).contains("timeline_id"));
        let r = run(&mut e, json!([{"op": "patch_timeline_settings", "timeline_id": tl, "settings": {"width": 3840, "height": 2160, "frame_rate": "60"}}])).unwrap();
        assert!(r.contains(&format!("アニメーション {} は {tl} と同期していて、今は 3840x2160 60 fps です", ids[0])) && !r.contains(&format!("アニメーション {} ", ids[1])), "{r}");
        // ほかのタイムラインにも置いたものを、縦横比を変えて分けたら、写しも分かる
        run(&mut e, json!([{"op": "create_timeline", "name": "u"}])).unwrap();
        let other = e.project.sequences.last().unwrap().id.clone();
        run(&mut e, json!([{"op": "add_track", "timeline_id": other, "kind": "video", "name": "V"}])).unwrap();
        let track = e.project.sequence(&other).unwrap().tracks[0].id.clone();
        run(&mut e, json!([{"op": "add_clip", "timeline_id": other, "track_id": track, "source": {"type": "animation", "animation_id": ids[0]}, "start": "0", "source_in": "0", "duration": "1"}])).unwrap();
        let r = run(&mut e, json!([{"op": "patch_timeline_settings", "timeline_id": tl, "settings": {"width": 2160, "height": 3840}, "adjust": "fill"}])).unwrap();
        let copy = e.project.animations.iter().map(|a| &a.id).find(|a| !ids.contains(a)).unwrap();
        assert!(r.contains(&format!("アニメーション {copy} は、ほかのタイムラインでの見た目が変わらないように分けた写しです")) && r.contains("2160x3840"), "{r}");
        run(&mut e, json!([{"op": "patch_timeline_settings", "timeline_id": tl, "settings": {"width": 3840, "height": 2160}, "adjust": "fill"}])).unwrap();
        run(&mut e, json!([{"op": "set_animation", "animation_id": ids[0], "timeline_id": ""}])).unwrap();
        assert!(!line(&e, 0).contains("同期") && line(&e, 0).contains("3840x2160 60 fps 120 フレーム"), "{}", line(&e, 0));
    }

    /// ページのフォルダに書き出す。設定はプロジェクトのものに重ね、前のページは断りなく置き換えない
    #[test]
    fn a_page_is_exported() {
        let mut e = editor();
        run(&mut e, json!([{"op": "create_animation", "name": "丸", "length": 12}, {"op": "set_cel", "animation_id": "an1", "layer_id": "la1", "at": 0, "items": [{"type": "path", "d": "M 0 0 L 90 90 L 0 90 Z", "fill": "#ff0000"}]}, {"op": "set_html_settings", "settings": {"limit_fps": true}}])).unwrap();
        let d = std::env::temp_dir().join(format!("ltv-mcp-html-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let say = ops::export_html(&e.project, &json!({"animation_id": "an1", "output": d, "settings": {"paper": null}})).unwrap();
        assert!(say.contains("ファイル 3 個") && say.contains("index.html"), "{say}");
        let t = std::fs::read_to_string(d.join("data.js")).unwrap();
        assert!(t.contains("\"limit\":true") && !t.contains("\"paper\""), "{t}");
        let err = |a: Value| format!("{:#}", ops::export_html(&e.project, &a).unwrap_err());
        assert!(err(json!({"animation_id": "an1", "output": d})).contains("overwrite=true"));
        ops::export_html(&e.project, &json!({"animation_id": "an1", "output": d, "overwrite": true})).unwrap();
        std::fs::write(d.join("index.html"), "x").unwrap();
        assert!(err(json!({"animation_id": "an1", "output": d, "overwrite": true})).contains("ほかのファイル"));
        assert!(err(json!({"output": d})).contains("どちらか 1 つ") && err(json!({"animation_id": "an1", "output": "page"})).contains("絶対パス"));
        assert!(err(json!({"animation_id": "an1", "output": d, "settings": {"loop": true}})).contains("loop という項目はありません"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 書き間違えた項目・動かない補間は、編集の答えで知らせる
    #[test]
    fn edits_warn_about_things_that_do_nothing() {
        let mut e = editor();
        run(&mut e, json!([{"op": "create_animation", "name": "a"}])).unwrap();
        let r = run(&mut e, json!([{"op": "set_cel", "animation_id": "an1", "layer_id": "la1", "at": 0, "tween": {}, "items": [{"type": "path", "d": "M 0 0 L 9 9 Z", "colour": "#fff"}]}])).unwrap();
        assert!(r.contains("注意") && r.contains("sy1/la1/0: 次の絵がない") && r.contains("使われない項目があります: colour"), "{r}");
        // 見えるものがない・フレームの指定の間違い
        assert!(view(&e.project, &json!({"frames": []})).is_err());
        assert!(view(&e.project, &json!({"frames": ["a"]})).is_err());
        assert!(format!("{:#}", get(&editor().project, &json!({})).unwrap_err()).contains("animation_guide"));
    }

    #[test]
    fn svg_becomes_symbols() {
        let mut e = editor();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><g opacity="0.5"><rect width="60" height="40" fill="#f00"/></g><circle cx="70" cy="25" r="20" fill="#00f"/></svg>"##;
        let (c, say) = import_svg(&e.project, &json!({"svg": svg, "name": "印"})).unwrap();
        assert!(say.contains("図形 2 個") && say.contains("100x50") && say.contains("svg1-1"), "{say}");
        run(&mut e, json!(c)).unwrap();
        let a = &e.project.animations[0];
        assert_eq!((a.name.as_str(), a.width, a.height, a.root.as_str(), a.symbols.len()), ("印", 100, 50, "svg1", 2));
        // もうあるアニメーションに足す。名前は重ならない
        let (c, _) = import_svg(&e.project, &json!({"svg": svg, "animation_id": "an1"})).unwrap();
        run(&mut e, json!(c)).unwrap();
        assert!(e.project.animations[0].symbol("svg2").is_some() && e.project.animations.len() == 1);
        assert!(import_svg(&e.project, &json!({"svg": svg, "animation_id": "an1", "symbol_id": "svg1"})).is_err());
        assert!(import_svg(&e.project, &json!({"svg": "<svg"})).is_err() && import_svg(&e.project, &json!({})).is_err());
    }

    /// まとまりが入れ子の SVG も、もうあるアニメーションに足せる（中の部品から順に送る）
    #[test]
    fn nested_groups_can_be_added() {
        let mut e = editor();
        run(&mut e, json!([{"op": "create_animation", "name": "a", "length": 10}])).unwrap();
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"><g opacity="0.5"><rect width="60" height="40" fill="#f00"/><g opacity="0.4"><circle cx="70" cy="25" r="20" fill="#00f"/><rect width="9" height="9" fill="#0f0"/></g></g><g opacity="0.7"><rect width="5" height="5" fill="#fff"/><rect width="4" height="4" fill="#000"/></g></svg>"##;
        let (c, say) = import_svg(&e.project, &json!({"svg": svg, "animation_id": "an1"})).unwrap();
        assert!(c.len() >= 4, "{say}");
        run(&mut e, json!(c)).unwrap();
        assert!(e.project.animations[0].symbol("svg1").is_some());
    }

    /// 手描きの多いデータは、並びだけを返す。レイヤーとフレームで絞れる
    #[test]
    fn big_data_is_outlined() {
        let mut e = editor();
        let line: Vec<i64> = (0..300).collect();
        let cels: Vec<Value> = (0..60).map(|i| json!({"at": i * 2, "items": [{"type": "stroke", "size": 4, "points": line}]})).collect();
        run(&mut e, json!([{"op": "create_animation", "name": "a", "length": 120}, {"op": "set_layer", "animation_id": "an1", "layer_id": "la1", "cels": cels}])).unwrap();
        let t = get(&e.project, &json!({})).unwrap();
        assert!(t.contains("並びだけ") && t.contains("レイヤー la1") && t.contains("絵 60 枚") && t.len() < 2000, "{t}");
        let t = get(&e.project, &json!({"layer_id": "la1", "from": 5, "to": 8})).unwrap();
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["cels"].as_array().unwrap().iter().map(|c| c["at"].as_u64().unwrap()).collect::<Vec<_>>(), [4, 6, 8]);
    }
}

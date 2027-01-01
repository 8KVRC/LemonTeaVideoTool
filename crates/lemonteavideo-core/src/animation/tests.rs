use super::*;
use crate::command::{Command, Editor};
use crate::project::{Clip, ClipSource, Project, SequenceSettings, TrackKind};
use serde_json::json;

const LEMON: &str = include_str!("../../tests/fixtures/animation/lemon.json");
const FRAMES: &str = include_str!("../../tests/fixtures/animation/lemon_frames.json");

fn lemon() -> Animation {
    serde_json::from_str(LEMON).unwrap()
}

fn animation(v: Value) -> Animation {
    serde_json::from_value(v).unwrap()
}

/// `symbols` だけを書いたアニメーション（ステージは "main"）
fn small(symbols: Value) -> Animation {
    animation(json!({ "id": "an1", "width": 100, "height": 100, "frame_rate": "24", "root": "main", "symbols": symbols }))
}

/// 描くものを順に（まとまりの不透明度も掛けて）
fn flat(nodes: &[Node], k: f64, out: &mut Vec<(Item, Mat, f64)>) {
    for n in nodes {
        match n {
            Node::Draw(d) => out.push(((*d.item).clone(), d.m, k * d.opacity as f64)),
            Node::Group(g) => {
                flat(&g.nodes, k * g.opacity as f64, out);
                flat(g.mask.as_deref().unwrap_or(&[]), k, out);
            }
        }
    }
}

fn draws(a: &Animation, t: f64) -> Vec<(Item, Mat, f64)> {
    let mut v = Vec::new();
    flat(&a.scene(t).nodes, 1.0, &mut v);
    v
}

fn close(a: &Mat, b: &Mat) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
}

/// 補間・入れ子・親子・くり返し: 試作（ブラウザー）の計算と、描くものの数・順・動きが同じ（ベジェの曲線は、試作の方が少し粗い）
#[test]
fn same_as_the_browser_prototype() {
    let a = lemon();
    a.check().unwrap();
    assert_eq!(a.notes(), ["main/hero/96: 次の絵がないので、補間 (tween) は動きません"]);
    let want: Map<String, Value> = serde_json::from_str(FRAMES).unwrap();
    assert!(want.len() >= 8);
    for (t, list) in &want {
        let got = draws(&a, t.parse().unwrap());
        let list = list.as_array().unwrap();
        assert_eq!(got.len(), list.len(), "フレーム {t}");
        for (i, ((it, m, k), w)) in got.iter().zip(list).enumerate() {
            let n: Vec<f64> = w.as_array().unwrap()[1..].iter().map(|v| v.as_f64().unwrap()).collect();
            assert_eq!(matches!(it.shape, Shape::Text(_)), w[0] == "text", "フレーム {t} の {i}");
            assert!(close(m, n[..6].try_into().unwrap()) && (k - n[6]).abs() < 1e-6, "フレーム {t} の {i}: {m:?} {k} / {n:?}");
        }
    }
}

#[test]
fn file_form_round_trips() {
    let a = lemon();
    // ファイル（点は詰めた文字列）と、読める形のどちらを通っても同じ
    let v = serde_json::to_value(&a).unwrap();
    assert!(v.to_string().contains("\"points\":\"") && !v.to_string().contains("\"points\":["));
    assert_eq!(animation(v.clone()), a);
    let mut r = v.clone();
    readable(&mut r);
    assert!(!r.to_string().contains("\"points\":\""));
    assert_eq!(animation(r), a);
    // どの種類も、書いたものだけをそのまま書く（既定の値は書かない。整数に小数点を付けない）
    for i in [
        json!({ "type": "stroke", "size": 6, "color": "#ff0000", "points": "AAA" }),
        json!({ "id": "e", "type": "stroke", "size": 6.5, "points": "AAA", "erase": true }),
        json!({ "type": "path", "d": "M 0 0 L 1.5 -2 Z", "fill": "#00ff0080", "line": { "color": "#000000", "width": 2 }, "rule": "evenodd", "x": 1, "y": -2.25, "scale_x": 2, "scale_y": -1, "rotation": 30, "origin": [5, 6.5], "opacity": 0.5, "parent": "p" }),
        json!({ "type": "path", "d": "M 0 0", "fill": { "type": "radial", "from": [0, 1], "to": [2, 3], "stops": [[0, "#ffffff"], [0.5, "#000000"]] } }),
        json!({ "type": "symbol", "symbol": "eye", "play": "still", "frame": 2 }),
        json!({ "type": "symbol", "symbol": "eye", "play": "once", "speed": 0.5 }),
        json!({ "type": "image", "media_id": "m1", "width": 100 }),
    ] {
        assert_eq!(serde_json::to_value(serde_json::from_value::<Item>(i.clone()).unwrap()).unwrap(), i);
    }
    for e in [json!("in_out"), json!([0.25, 1, 0.5, -1])] {
        let t: Tween = serde_json::from_value(json!({ "ease": e, "spin": -1 })).unwrap();
        assert_eq!(serde_json::to_value(t).unwrap(), json!({ "ease": e, "spin": -1 }));
    }
}

/// 知らない種類・知らない項目・この種類では使わない項目は、消さずに書き戻す
#[test]
fn unknown_things_are_kept() {
    for i in [
        json!({ "id": "v", "type": "video", "media_id": "m1", "start": 2.5, "points": [1, 2, 1], "x": 3, "later": { "a": [1] } }),
        json!({ "type": "path", "d": "M 0 0", "glow": 3, "fill": { "type": "linear", "from": [0, 0], "to": [1, 0], "stops": [[0, "#ffffff"]], "spread": "repeat" } }),
        json!({ "type": "path", "d": "M 0 0", "size": 4 }),
    ] {
        let it: Item = serde_json::from_value(i.clone()).unwrap();
        let mut back = serde_json::to_value(&it).unwrap();
        readable(&mut back);
        let mut want = i.clone();
        if i["points"].is_array() {
            want["points"] = json!(Points::new([[1.0, 2.0, 1.0]]).packed());
        }
        assert_eq!(back, want);
    }
    // 間違いは、どこが違うか分かる
    for (i, say) in [
        (json!({ "type": "stroke", "id": "a", "size": 1 }), "stroke \"a\" に points がありません"),
        (json!({ "type": "path" }), "path に d がありません"),
        (json!({ "type": "path", "d": "M 0 0", "fill": "red" }), "色 red を読めません"),
        (json!({ "type": "stroke", "size": 1, "points": [1, 2] }), "points の数が 2 個"),
    ] {
        let e = serde_json::from_value::<Item>(i).unwrap_err().to_string();
        assert!(e.contains(say), "{e}");
    }
}

fn dot(id: &str, x: f64) -> Value {
    json!({ "id": id, "type": "path", "d": "M 0 0 L 1 0 L 1 1 Z", "fill": "#ffffff", "x": x })
}

#[test]
fn cels_hold_until_the_next_one() {
    let a = small(json!([{ "id": "main", "length": 12, "layers": [{ "id": "l", "cels": [
        { "at": 2, "items": [dot("a", 10.0)] }, { "at": 4, "items": [] }, { "at": 6, "items": [dot("a", 20.0)] }
    ] }] }]));
    let x = |t: f64| draws(&a, t).first().map(|d| d.1[4]);
    assert_eq!([0.0, 1.9, 2.0, 3.99, 4.0, 5.9, 6.0, 11.9].map(x), [None, None, Some(10.0), Some(10.0), None, None, Some(20.0), Some(20.0)]);
    // ステージは、長さを過ぎたらくり返す。前へはみ出した時刻も
    assert_eq!([14.0, 13.0, -10.0, -9.5].map(x), [Some(10.0), None, Some(10.0), Some(10.0)]);
}

#[test]
fn tweens_move_things_with_the_same_id() {
    let p = |id: &str, x: f64, more: Value| {
        let mut v = json!({ "id": id, "type": "stroke", "size": 2, "color": "#000000", "points": [0, 0, 1, 10, 0, 1], "x": x });
        merge_into(&mut v, more);
        v
    };
    let a = small(json!([{ "id": "main", "length": 20, "layers": [{ "id": "l", "cels": [
        { "at": 0, "tween": { "ease": "linear", "spin": 1 }, "items": [p("a", 0.0, json!({})), p("b", 5.0, json!({}))] },
        { "at": 10, "items": [p("a", 100.0, json!({ "size": 4, "color": "#ffffff", "opacity": 0.5, "scale_x": 3, "rotation": 90, "points": [0, 0, 0, 20, 10, 1] }))] }
    ] }] }]));
    let v = draws(&a, 5.0);
    let (it, _, k) = &v[0];
    assert_eq!((it.x, it.scale_x, it.rotation, *k), (50.0, 2.0, 45.0 + 180.0, 0.75));
    let Shape::Stroke { points, size, color } = &it.shape else { panic!() };
    assert_eq!((points.to_vec(), *size, *color), (vec![[0.0, 0.0, 0.5], [15.0, 5.0, 1.0]], 3.0, Rgba([128, 128, 128, 255])));
    // 次の絵にないものは、この絵の間そのまま
    assert_eq!((v[1].0.x, v.len(), draws(&a, 10.0).len()), (5.0, 2, 1));
    // 曲線の始めと終わり・行き過ぎて戻るもの
    for e in [Ease::Linear, Ease::In, Ease::Out, Ease::InOut, Ease::Bezier([0.3, 1.6, 0.5, 1.0])] {
        assert!(e.at(0.0).abs() < 1e-6 && (e.at(1.0) - 1.0).abs() < 1e-6, "{e:?}");
    }
    assert!(Ease::Bezier([0.3, 1.6, 0.5, 1.0]).at(0.6) > 1.0 && Ease::In.at(0.5) == 0.25 && Ease::Out.at(0.5) == 0.75);
}

fn merge_into(to: &mut Value, more: Value) {
    for (k, v) in more.as_object().unwrap() {
        to[k] = v.clone();
    }
}

/// 中の部品の時間: くり返しは外側の時間のまま、1 回は現れた所から、止めたものはその絵のまま
#[test]
fn symbols_have_their_own_time() {
    let wave = json!({ "id": "w", "length": 4, "layers": [{ "id": "l", "cels": (0..4).map(|i| json!({ "at": i, "items": [dot("d", i as f64)] })).collect::<Vec<_>>() }] });
    let put = |more: Value| {
        let mut v = json!({ "id": "s", "type": "symbol", "symbol": "w" });
        merge_into(&mut v, more);
        v
    };
    let stage = |items: [Value; 2]| small(json!([{ "id": "main", "length": 6, "layers": [{ "id": "l", "cels": [{ "at": 1, "items": [items[0]] }, { "at": 3, "items": [items[1]] }] }] }, wave]));
    let row = |a: &Animation, t: &[f64]| t.iter().map(|t| draws(a, *t).first().map_or(-1.0, |d| d.1[4])).collect::<Vec<_>>();
    let t = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 7.0, 8.0];
    // ステージは 6 フレームでくり返すが、部品は 7 → 3、8 → 0 と、途切れずに進む
    assert_eq!(row(&stage([put(json!({})), put(json!({}))]), &t), [-1.0, 1.0, 2.0, 3.0, 0.0, 1.0, 3.0, 0.0]);
    // 絵が替わっても、同じ id なら続き。終わったら最後の絵のまま。ステージがくり返したら、また始めから
    assert_eq!(row(&stage([put(json!({ "play": "once" })), put(json!({ "play": "once" }))]), &t), [-1.0, 0.0, 1.0, 2.0, 3.0, 3.0, 0.0, 1.0]);
    assert_eq!(row(&stage([put(json!({ "play": "once" })), put(json!({ "play": "once", "id": "t" }))]), &t[3..5]), [0.0, 1.0]);
    assert_eq!(row(&stage([put(json!({ "play": "still", "frame": 2 })), put(json!({ "speed": 0.5, "frame": 1 }))]), &t[1..6]), [2.0, 2.0, 2.0, 3.0, 3.0]);
}

#[test]
fn masks_erasers_and_opacity_make_groups() {
    let a = small(json!([
        { "id": "main", "length": 1, "layers": [
            { "id": "shape", "cels": [{ "at": 0, "items": [dot("m", 1.0)] }] },
            { "id": "cut", "mask": "shape", "opacity": 0.5, "blend": "multiply", "cels": [{ "at": 0, "items": [dot("a", 2.0), { "id": "in", "type": "symbol", "symbol": "s", "opacity": 0.25 }] }] },
            { "id": "gone", "hidden": true, "cels": [{ "at": 0, "items": [dot("a", 3.0)] }] },
            { "id": "rub", "cels": [{ "at": 0, "items": [dot("a", 4.0), { "type": "stroke", "size": 1, "points": [0, 0, 1], "erase": true }] }] },
            { "id": "plain", "cels": [{ "at": 0, "items": [dot("a", 5.0)] }] }
        ] },
        { "id": "s", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [dot("a", 6.0), dot("b", 7.0)] }] }] }
    ]));
    a.check().unwrap();
    let n = a.scene(0.0).nodes;
    let [Node::Group(cut), Node::Group(rub), Node::Draw(plain)] = n.as_slice() else { panic!("{n:?}") };
    assert_eq!((cut.opacity, cut.blend, cut.mask.as_ref().unwrap().len(), cut.nodes.len()), (0.5, BlendMode::Multiply, 1, 2));
    let Node::Group(inner) = &cut.nodes[1] else { panic!() };
    assert_eq!((inner.opacity, inner.nodes.len()), (0.25, 2));
    assert_eq!((rub.nodes.len(), plain.m[4]), (2, 5.0));
}

/// 同じ絵なら同じ印、少しでも違えば違う印（描いた画像を使い回すのに使う）
#[test]
fn keys_tell_pictures_apart() {
    let a = lemon();
    // 中身が同じなら、読み直したものでも同じ
    assert_eq!(a.scene(3.0).key, lemon().scene(3.0).key);
    let mut keys: Vec<u128> = (0..96).map(|t| a.scene(t as f64).key).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 96, "動いている絵は、どのフレームも違う");
    // 動きのない絵は、間の時刻でも同じ
    let s = small(json!([{ "id": "main", "length": 12, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [dot("a", 1.0)] }, { "at": 6, "items": [dot("a", 2.0)] }] }] }]));
    assert_eq!(s.scene(1.0).key, s.scene(5.5).key);
    assert_ne!(s.scene(1.0).key, s.scene(6.0).key);
    let mut b = s.clone();
    b.symbols[0].layers[0].cels[0].items.edit()[0].x = 1.5;
    assert_ne!(b.scene(1.0).key, s.scene(1.0).key);
    assert_eq!(s.symbols[0].layers[0].cels[0].items[0].x, 1.0, "写しを変えても、元は変わらない");
}

#[test]
fn clip_time_to_frames() {
    let mut a = lemon();
    a.frame_rate = Rational::integer(24);
    let f = |s: Rational, p, k| a.clip_frame(s, p, k);
    assert_eq!(f(Rational::new(5, 60), ClipPlay::Loop, false), 2.0);
    assert_eq!(f(Rational::new(5, 48), ClipPlay::Loop, false), 2.5);
    assert_eq!(f(Rational::new(5, 48), ClipPlay::Loop, true), 2.0);
    assert_eq!(f(Rational::integer(100), ClipPlay::Loop, false), 2400.0);
    assert_eq!((f(Rational::integer(100), ClipPlay::Once, false), f(Rational::new(-1, 2), ClipPlay::Once, false)), (95.0, 0.0));
    assert_eq!((a.length(), a.duration()), (96, Rational::integer(4)));
}

#[test]
fn bad_data_is_refused_with_a_reason() {
    let good = lemon();
    let tries: [(&str, fn(&mut Animation)); 14] = [
        ("root のシンボル x", |a| a.root = "x".into()),
        ("大きさは 1〜", |a| a.width = 0),
        ("フレームレート", |a| a.frame_rate = Rational::ZERO),
        ("シンボルの id \"lemon\"", |a| a.symbols[2].id = "lemon".into()),
        ("置いているシンボル sun がありません", |a| a.symbols.retain(|s| s.id != "sun")),
        ("シンボル eye: 長さは", |a| a.symbols.iter_mut().find(|s| s.id == "eye").unwrap().length = 0),
        ("レイヤーの id \"sky\"", |a| a.symbols[0].layers[1].id = "sky".into()),
        ("マスクのレイヤー zz がありません", |a| a.symbols[0].layers[1].mask = Some("zz".into())),
        ("マスクのレイヤー sun がありません", |a| a.symbols[0].layers[1].mask = Some("sun".into())),
        ("at の順に並んでいない", |a| a.symbols[0].layers[1].cels.reverse()),
        ("id \"c1\" が空か、重なっています", |a| { let i = a.symbols[0].layers[2].cels[0].items.edit(); i[1].id = i[0].id.clone(); }),
        ("不透明度は 0〜1", |a| a.symbols[0].layers[1].opacity = 1.5),
        ("自分自身が入っています", |a| {
            let mut i = Item::new(Shape::Symbol { symbol: "main".into(), play: Play::Loop, frame: 0.0, speed: 1.0 });
            i.id = Some("loop".into());
            a.symbols.iter_mut().find(|s| s.id == "eye").unwrap().layers[0].cels[0].items.edit().push(i);
        }),
        ("太さ・大きさは", |a| { let i = a.symbols.iter_mut().find(|s| s.id == "arm").unwrap().layers[0].cels[0].items.edit(); if let Shape::Stroke { size, .. } = &mut i[0].shape { *size = -1.0 } }),
    ];
    for (say, f) in tries {
        let mut a = good.clone();
        f(&mut a);
        let e = a.check().unwrap_err();
        assert!(e.contains(say), "{say}: {e}");
        // 正しくないデータ（手書きのファイルなど）を描こうとしても、止まらない
        let _ = (a.scene(1.0), a.scene(95.5));
    }
    // 深すぎる入れ子
    let chain: Vec<Value> = (0..20).map(|i| json!({ "id": format!("s{i}"), "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": if i < 19 { json!([{ "type": "symbol", "symbol": format!("s{}", i + 1) }]) } else { json!([dot("a", 0.0)]) } }] }] })).collect();
    let mut a = small(json!(chain));
    a.root = "s0".into();
    assert!(a.check().unwrap_err().contains("深すぎます"));
    let _ = a.scene(0.0);
}

fn editor() -> (Editor, String) {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let id = ed.apply(Command::CreateAnimation { timeline_id: None, name: "絵".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: None, symbols: vec![] }).unwrap().created[0].clone();
    (ed, id)
}

/// AI が送る形（JSON）の命令
fn op(ed: &mut Editor, id: &str, v: Value) -> Result<Vec<String>, String> {
    let mut v = v;
    v["animation_id"] = json!(id);
    let c: Command = serde_json::from_value(v).map_err(|e| e.to_string())?;
    ed.apply(c).map(|o| o.created).map_err(|e| e.to_string())
}

#[test]
fn commands_build_and_change_an_animation() {
    let (mut ed, id) = editor();
    let a = ed.project.animation(&id).unwrap().clone();
    assert_eq!((a.width, a.height, a.frame_rate, a.root.as_str(), a.length()), (1920, 1080, Rational::integer(24), "sy1", 48));
    assert_eq!(a.symbols[0].layers[0].cels, vec![Cel::default()]);
    // 部品を作って置く。名前を付けなければ、空いている番号
    assert_eq!(op(&mut ed, &id, json!({ "op": "set_symbol", "symbol_id": "eye", "length": 10, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [dot("a", 1.0)] }] }] })).unwrap(), ["eye"]);
    assert_eq!(op(&mut ed, &id, json!({ "op": "set_symbol", "name": "口" })).unwrap(), ["sy2"]);
    assert!(op(&mut ed, &id, json!({ "op": "set_symbol", "symbol_id": "eye", "name": "目" })).unwrap().is_empty());
    // レイヤー: 一番上に足して、下へ移す
    assert_eq!(op(&mut ed, &id, json!({ "op": "set_layer", "name": "体" })).unwrap(), ["la2"]);
    assert_eq!(op(&mut ed, &id, json!({ "op": "set_layer", "layer_id": "back", "below": "la1", "cels": [{ "at": 0, "items": [dot("a", 1.0), dot("b", 2.0)] }] })).unwrap(), ["back"]);
    let layers = |ed: &Editor| ed.project.animation(&id).unwrap().symbols[0].layers.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
    assert_eq!(layers(&ed), ["back", "la1", "la2"]);
    op(&mut ed, &id, json!({ "op": "set_layer", "layer_id": "back", "below": "" })).unwrap();
    assert_eq!(layers(&ed), ["la1", "la2", "back"]);
    op(&mut ed, &id, json!({ "op": "set_layer", "layer_id": "back", "mask": "la1", "mask_invert": true, "opacity": 0.5, "blend": "screen" })).unwrap();
    // 絵: 作る・補間を付ける・外す・消す
    let cels = |ed: &Editor| ed.project.animation(&id).unwrap().symbols[0].layer("la2").unwrap().cels.clone();
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la2", "at": 12, "items": [{ "id": "e", "type": "symbol", "symbol": "eye", "x": 50 }] })).unwrap();
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la2", "at": 0, "items": [{ "id": "e", "type": "symbol", "symbol": "eye" }], "tween": { "ease": "out" } })).unwrap();
    assert_eq!(cels(&ed).iter().map(|c| (c.at, c.tween.is_some(), c.items.len())).collect::<Vec<_>>(), [(0, true, 1), (12, false, 1)]);
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la2", "at": 0, "tween": null })).unwrap();
    assert_eq!(cels(&ed)[0].tween, None);
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la2", "at": 6 })).unwrap();
    op(&mut ed, &id, json!({ "op": "remove_cel", "layer_id": "la2", "at": 6 })).unwrap();
    assert_eq!(cels(&ed).len(), 2);
    // 絵の中のもの: 書いた項目だけ変える・番号で指す・null で消す・種類を変える・足す・消す
    op(&mut ed, &id, json!({ "op": "edit_items", "layer_id": "back", "at": 30, "set": [{ "id": "a", "x": 9, "line": { "color": "#000000", "width": 3 } }, { "index": 1, "fill": null, "y": 4 }, { "id": "new", "type": "path", "d": "M 0 0" }], "below": 1 })).unwrap();
    let items = |ed: &Editor| ed.project.animation(&id).unwrap().symbols[0].layer("back").unwrap().cels[0].items.clone();
    let v = items(&ed);
    assert_eq!(v.iter().map(|i| (i.id.as_deref().unwrap(), i.x, i.y)).collect::<Vec<_>>(), [("a", 9.0, 0.0), ("new", 0.0, 0.0), ("b", 2.0, 4.0)]);
    assert!(matches!((&v[0].shape, &v[2].shape), (Shape::Path { fill: Some(_), line: Some(l), .. }, Shape::Path { fill: None, .. }) if l.width == 3.0));
    op(&mut ed, &id, json!({ "op": "edit_items", "layer_id": "back", "at": 0, "set": [{ "id": "a", "line": { "width": 5 } }, { "id": "b", "type": "stroke", "size": 2, "points": [0, 0, 1] }], "remove": [1] })).unwrap();
    let v = items(&ed);
    assert_eq!(v.len(), 2);
    assert!(matches!(&v[0].shape, Shape::Path { line: Some(l), .. } if l.width == 5.0 && l.color == Rgba([0, 0, 0, 255])));
    assert!(matches!(&v[1].shape, Shape::Stroke { .. }) && v[1].x == 0.0);
    // 断るもの。何も変わらない
    let before = ed.project.clone();
    for (v, say) in [
        (json!({ "op": "remove_symbol", "symbol_id": "eye" }), "置かれているため削除できません"),
        (json!({ "op": "remove_symbol", "symbol_id": "sy1" }), "ステージは削除できません"),
        (json!({ "op": "set_symbol", "symbol_id": "eye", "length": 0 }), "長さは 1〜"),
        (json!({ "op": "set_cel", "layer_id": "la9", "at": 0 }), "layer la9"),
        (json!({ "op": "edit_items", "layer_id": "back", "at": 0, "remove": ["zz"] }), "item zz"),
        (json!({ "op": "edit_items", "layer_id": "back", "at": 0, "set": [{ "index": 9, "x": 1 }] }), "2 個しか置いていません"),
        (json!({ "op": "edit_items", "layer_id": "back", "at": 0, "set": [{ "id": "a", "d": "X" }] }), "M から始めてください"),
        (json!({ "op": "edit_items", "layer_id": "back", "at": 0, "set": [{ "type": "image", "media_id": "m9" }] }), "media m9"),
        (json!({ "op": "set_animation", "root": "eye2" }), "root のシンボル eye2"),
        (json!({ "op": "set_layer", "layer_id": "la2", "mask": "la2" }), "マスクのレイヤー la2"),
    ] {
        let e = op(&mut ed, &id, v).unwrap_err();
        assert!(e.contains(say), "{say}: {e}");
        assert_eq!(ed.project, before, "{say}");
    }
    // マスクのレイヤーを消したら、切り抜きも外れる
    op(&mut ed, &id, json!({ "op": "remove_layer", "layer_id": "la1" })).unwrap();
    let l = ed.project.animation(&id).unwrap().symbols[0].layer("back").unwrap().clone();
    assert_eq!((l.mask, l.mask_invert), (None, false));
    // 全部戻して、全部やり直す
    let end = ed.project.clone();
    while ed.undo() {}
    assert!(ed.project.animations.is_empty());
    while ed.redo() {}
    assert_eq!(ed.project, end);
}

/// 置いたクリップ: 置く・動かし方を変える・使っているアニメーションは消せない・貼り付け・長さはいくらでも
#[test]
fn clips_of_an_animation() {
    let (mut ed, id) = editor();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let au = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let source = || ClipSource::Animation { animation_id: id.clone(), play: ClipPlay::Loop, snap_frames: false };
    let add = |ed: &mut Editor, track: &str, source: ClipSource, at: i64| ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: track.into(), source, start: Rational::integer(at), source_in: Rational::ZERO, duration: Rational::integer(2), link: None });
    let c = add(&mut ed, &v, source(), 0).unwrap().created[0].clone();
    assert!(add(&mut ed, &au, source(), 0).unwrap_err().to_string().contains("映像トラックに置いてください"));
    assert!(add(&mut ed, &v, ClipSource::Animation { animation_id: "an99".into(), play: ClipPlay::Loop, snap_frames: false }, 5).is_err());
    let clip = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks[0].clips[0].clone();
    assert_eq!(serde_json::to_value(&clip(&ed).source).unwrap(), json!({ "type": "animation", "animation_id": id }));
    assert_eq!((clip(&ed).picture_size(&ed.project), ed.project.clip_source_len(&clip(&ed)), crate::lengths::speed_applies(&ed.project, &clip(&ed))), (Some((1920, 1080)), None, true));
    let set = |v: Value| {
        let mut v = v;
        (v["op"], v["timeline_id"], v["clip_id"]) = (json!("set_clip_animation"), json!(s), json!(c));
        serde_json::from_value::<Command>(v).unwrap()
    };
    ed.apply(set(json!({ "play": "once", "snap_frames": true }))).unwrap();
    assert_eq!(serde_json::to_value(&clip(&ed).source).unwrap(), json!({ "type": "animation", "animation_id": id, "play": "once", "snap_frames": true }));
    assert!(ed.apply(set(json!({ "animation_id": "an99" }))).is_err());
    assert!(ed.apply(Command::RemoveAnimation { animation_id: id.clone() }).unwrap_err().to_string().contains("「tl」に置かれているため"));
    // 写したものは別のもの。中身は同じ
    let copy = ed.apply(Command::DuplicateAnimation { animation_id: id.clone(), name: "絵 2".into() }).unwrap().created[0].clone();
    assert_eq!(ed.project.animations.iter().map(|a| a.id.clone()).collect::<Vec<_>>(), [id.clone(), copy.clone()]);
    assert!(ed.project.animations[0].symbols[0].layers[0].cels[0].items.same(&ed.project.animations[1].symbols[0].layers[0].cels[0].items));
    ed.apply(Command::RemoveAnimation { animation_id: copy }).unwrap();
    let _: Clip = clip(&ed);
}

/// 画像に使っている素材は、「使っている素材」に入り、消せない
#[test]
fn images_keep_their_media() {
    let (mut ed, id) = editor();
    let m = ed.apply(Command::AddMedia { path: "C:/x/pic.png".into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la1", "at": 0, "items": [{ "type": "image", "media_id": m }] })).unwrap();
    assert!(ed.project.used_media_ids().contains(&m));
    let e = ed.apply(Command::RemoveMedia { media_ids: vec![m.clone()] }).unwrap_err().to_string();
    assert!(e.contains("「pic.png」は「絵」に置かれているため"), "{e}");
    op(&mut ed, &id, json!({ "op": "set_cel", "layer_id": "la1", "at": 0, "items": [] })).unwrap();
    ed.apply(Command::RemoveMedia { media_ids: vec![m] }).unwrap();
}

/// 「元に戻す」の段は、変えていない絵を写さない（手描きの多い絵でも、段ごとに何 MB も増えない）
#[test]
fn undo_steps_share_the_pictures() {
    let (mut ed, id) = editor();
    let line = |k: usize| Item::new(Shape::Stroke { points: Points::new((0..200).map(|i| [i as f64, (i * k) as f64 % 97.0, 1.0])), size: 4.0, color: Rgba::default() });
    let cels: Vec<Cel> = (0..200).map(|i| Cel::new(i, (0..20).map(|k| line(i as usize + k)).collect::<Vec<_>>())).collect();
    ed.apply(Command::SetLayer { animation_id: id.clone(), symbol_id: None, layer_id: Some("la1".into()), name: None, cels: Some(cels), opacity: None, blend: None, mask: None, mask_invert: None, hidden: None, locked: None, below: None }).unwrap();
    let whole = crate::history::Snap::new(ed.project.clone(), None);
    assert!(whole.bytes > 9_000_000, "{}", whole.bytes);
    op(&mut ed, &id, json!({ "op": "edit_items", "layer_id": "la1", "at": 7, "set": [{ "index": 3, "x": 5 }] })).unwrap();
    let next = crate::history::Snap::new(ed.project.clone(), Some(&whole));
    assert!(next.bytes < 100_000, "変えた 1 枚の分だけ: {}", next.bytes);
    assert_eq!(next.into_project(), ed.project);
}

/// プロジェクトのファイルに保存して読み直しても同じ。知らない項目も残る
#[test]
fn saved_in_the_project_file() {
    let mut p = Project::new("t", SequenceSettings::default());
    p.animations.push(Animation { timeline_id: Some(String::new()), ..lemon() });
    p.next_id = 5;
    let s = crate::io::to_string(&p);
    let (q, r) = crate::io::load_from_str(&s).unwrap();
    assert_eq!(q.animations, p.animations);
    assert!(r.kept_unknown.is_empty());
    // 新しい版が足した値: 読めない要素も、小さな項目の中の知らない項目も、書き戻す
    let mut v: Value = serde_json::from_str(&s).unwrap();
    let a = &mut v["animations"][0];
    a["future"] = json!(1);
    a["symbols"][0]["layers"][0]["blend"] = json!("dissolve");
    a["symbols"][0]["layers"][1]["cels"][0]["tween"]["bounce"] = json!(3);
    a["symbols"][0]["layers"][2]["cels"][0]["items"][0]["fill"] = json!({ "type": "conic" });
    let text = a["symbols"][0]["layers"].as_array().unwrap().iter().position(|l| l["id"] == "title").unwrap();
    a["symbols"][0]["layers"][text]["cels"][0]["items"][0]["style"]["shine"] = json!("gold");
    let (q, r) = crate::io::load_from_str(&v.to_string()).unwrap();
    assert!(!r.kept_unknown.is_empty());
    let mut back: Value = serde_json::from_str(&crate::io::to_string(&q)).unwrap();
    readable(&mut back);
    readable(&mut v);
    assert_eq!(back["animations"], v["animations"]);
}

// ---- 自作のトランジション ----

/// レモンの形の窓: 前の映像の上に、黄色の縁取りと、窓の形で切り抜いた次の映像、上にしずく
fn window() -> Animation {
    let shape = |fill: &str, at: u32| serde_json::json!([
        { "at": at, "tween": { "ease": "in" }, "items": [{ "id": "w", "type": "path", "d": "M -200 0 L 0 -150 L 200 0 L 0 150 Z", "fill": fill, "x": 960, "y": 540, "scale_x": 0.01, "scale_y": 0.01 }] },
        { "at": 48, "items": [{ "id": "w", "type": "path", "d": "M -200 0 L 0 -150 L 200 0 L 0 150 Z", "fill": fill, "x": 960, "y": 540, "scale_x": 12, "scale_y": 12 }] }
    ]);
    serde_json::from_value(serde_json::json!({
        "id": "an9", "name": "レモンの窓", "kind": "transition", "width": 1920, "height": 1080, "frame_rate": "24", "root": "s",
        "symbols": [{ "id": "s", "name": "ステージ", "length": 48, "layers": [
            { "id": "from", "name": "前の映像", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from" }] }] },
            { "id": "ring", "name": "縁取り", "cels": shape("#ffd93b", 0) },
            { "id": "tint", "name": "色", "blend": "multiply", "opacity": 0.5, "cels": [{ "at": 10, "items": [{ "type": "path", "d": "M 0 0 H 1920 V 1080 H 0 Z", "fill": "#ffeeaa" }] }] },
            { "id": "shape", "name": "窓の形", "cels": shape("#000000", 5) },
            { "id": "to", "name": "次の映像", "mask": "shape", "opacity": 0.75, "cels": [{ "at": 0, "tween": {}, "items": [{ "id": "v", "type": "input", "which": "to", "scale_x": 2, "scale_y": 2, "origin": [960, 540] }] }, { "at": 48, "items": [{ "id": "v", "type": "input", "which": "to", "origin": [960, 540] }] }] },
            { "id": "drops", "name": "しずく", "cels": [{ "at": 20, "items": [{ "type": "stroke", "points": [10, 10, 1, 50, 50, 1], "size": 5, "color": "#fff3a6" }] }] },
            { "id": "more", "name": "上の線", "cels": [{ "at": 20, "items": [{ "type": "stroke", "points": [90, 10, 1, 50, 50, 1], "size": 5, "color": "#fff3a6" }] }] }
        ] }]
    }))
    .unwrap()
}

#[test]
fn sheets_put_the_videos_between_the_pictures() {
    let a = window();
    a.check().unwrap();
    assert!(a.notes().is_empty(), "{:?}", a.notes());
    let names = |f: f64| -> Vec<String> {
        a.sheets(f)
            .iter()
            .map(|s| {
                let what = match &s.kind {
                    SheetKind::Picture(p) => format!("絵{}", p.nodes.len()),
                    SheetKind::Input { which, m } => format!("{which:?}x{:.2}", m[0]),
                };
                format!("{what} {:.2} {:?}{}", s.opacity, s.blend, if s.mask.is_some() { " 窓" } else { "" })
            })
            .collect()
    };
    assert_eq!(names(0.0), ["Fromx1.00 1.00 Normal", "絵1 1.00 Normal", "Tox2.00 0.75 Normal 窓"]);
    // 混ぜ方の違う絵は分け、ふつうの絵が続く所は 1 枚にまとめる
    assert_eq!(names(24.0), ["Fromx1.00 1.00 Normal", "絵1 1.00 Normal", "絵1 1.00 Multiply", "Tox1.50 0.75 Normal 窓", "絵2 1.00 Normal"]);
    // 終わりは、始めに戻らず、終わりの絵
    assert_eq!(names(48.0)[3], "Tox1.00 0.75 Normal 窓");
    assert_eq!(names(99.0), names(48.0));
    // 真ん中を中心に、2 倍から
    let SheetKind::Input { m, .. } = &a.sheets(0.0)[2].kind else { panic!() };
    assert_eq!(geom::apply(m, [960.0, 540.0]), [960.0, 540.0]);
}

#[test]
fn videos_inside_a_part_are_found() {
    let mut a = window();
    // 次の映像と飾りを 1 つの部品にして、薄く置く
    let part: Symbol = serde_json::from_value(serde_json::json!({ "id": "p", "name": "", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [
        { "type": "path", "d": "M 0 0 H 10 V 10 Z", "fill": "#ffffff" }, { "type": "input", "which": "to" }, { "type": "path", "d": "M 0 0 H 10 V 10 Z", "fill": "#ffffff" }] }] }] })).unwrap();
    a.symbols.push(part);
    a.symbols[0].layers[4].cels = vec![Cel::new(0, vec![serde_json::from_value::<Item>(serde_json::json!({ "type": "symbol", "symbol": "p", "x": 100, "opacity": 0.5 })).unwrap()])];
    let s = a.sheets(0.0);
    let own = &s[2..];
    assert_eq!(own.len(), 3, "{own:?}");
    assert!(own.iter().all(|s| (s.opacity - 0.375).abs() < 1e-6 && s.mask.is_some()));
    assert!(matches!(&own[1].kind, SheetKind::Input { which: InputKind::To, m } if m[4] == 100.0));
}

/// 消しゴムは、同じレイヤーの下にある映像にも効く: 消していない所だけが見える、切り抜く形になる
#[test]
fn erasers_make_holes_in_the_videos() {
    let mut a = window();
    let hole = serde_json::json!({ "type": "stroke", "points": [10, 10, 1, 500, 500, 1], "size": 50, "erase": true });
    let line = serde_json::json!({ "type": "path", "d": "M 0 0 H 10 V 10 Z", "fill": "#ffffff" });
    let set = |a: &mut Animation, l: usize, v: Vec<serde_json::Value>| a.symbols[0].layers[l].cels = vec![Cel::new(0, v.into_iter().map(|v| serde_json::from_value::<Item>(v).unwrap()).collect::<Vec<_>>())];
    // 前の映像: 絵・映像・消しゴム・絵
    set(&mut a, 0, vec![line.clone(), serde_json::json!({ "type": "input", "which": "from" }), hole.clone(), line.clone()]);
    a.check().unwrap();
    let s = a.sheets(0.0);
    let own = &s[..3];
    let n = |s: &Sheet| if let SheetKind::Picture(p) = &s.kind { p.nodes.len() } else { 0 };
    assert_eq!((n(&own[0]), n(&own[2])), (2, 2), "下の絵も消し、上の絵は残る");
    let (m, outside) = own[1].mask.as_ref().unwrap();
    assert!(*outside && matches!(&m.nodes[..], [Node::Draw(d)] if !d.item.erase), "{m:?}");
    // 切り抜きのある次の映像: 形の中の、消していない所
    set(&mut a, 4, vec![serde_json::json!({ "type": "input", "which": "to" }), hole.clone()]);
    let s = a.sheets(24.0);
    let to = s.iter().find(|s| matches!(s.kind, SheetKind::Input { which: InputKind::To, .. })).unwrap();
    let (m, outside) = to.mask.as_ref().unwrap();
    assert!(!outside && matches!(&m.nodes[..], [Node::Group(g)] if g.nodes.len() == 2), "{m:?}");
    assert!(s.iter().all(|s| !matches!(&s.kind, SheetKind::Picture(p) if p.nodes.iter().all(|n| matches!(n, Node::Draw(d) if d.item.erase)))), "消しゴムだけの絵は、作らない");
    a.symbols[0].layers[4].mask_invert = true;
    let s = a.sheets(24.0);
    let (m, outside) = s.iter().find(|s| matches!(s.kind, SheetKind::Input { which: InputKind::To, .. })).unwrap().mask.as_ref().unwrap();
    assert!(*outside && m.nodes.len() == 2);
}

/// 自分の中に自分がいくつも入った、壊れたデータを描こうとしても、固まらない
#[test]
fn a_symbol_inside_itself_is_not_drawn() {
    let a: Animation = serde_json::from_value(serde_json::json!({ "id": "x", "name": "", "width": 10, "height": 10, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [
        { "type": "symbol", "symbol": "s" }, { "type": "symbol", "symbol": "s" }, { "type": "symbol", "symbol": "s" }, { "type": "symbol", "symbol": "s" }, { "type": "path", "d": "M 0 0 H 1 V 1 Z", "fill": "#ffffff" }] }] }] }] })).unwrap();
    assert!(a.check().is_err());
    assert_eq!(a.nodes("s", 0.0).len(), 1);
}

#[test]
fn samples_stand_in_for_the_videos() {
    let a = window();
    let n = samples(a.nodes("s", 0.0), 1920, 1080, "");
    fn count(n: &[Node]) -> (usize, usize) {
        n.iter().fold((0, 0), |(i, t), n| match n {
            Node::Draw(d) => (i + matches!(d.item.shape, Shape::Input { .. }) as usize, t + matches!(d.item.shape, Shape::Text(_)) as usize),
            Node::Group(g) => { let (a, b) = count(&g.nodes); let (c, d) = g.mask.as_deref().map_or((0, 0), count); (i + a + c, t + b + d) }
        })
    }
    assert_eq!((count(&a.nodes("s", 0.0)).0, count(&n)), (2, (0, 2)), "映像 2 つの代わりに、文字の入った見本が 2 つ");
    let mut p = window();
    p.symbols[0].layers.retain(|l| l.id == "drops");
    assert_eq!(samples(p.nodes("s", 20.0), 1920, 1080, "").len(), 1, "映像がなければ、そのまま");
}

#[test]
fn one_animation_goes_through_a_file() {
    let a = window();
    let t = file::to_file(&a).unwrap();
    assert!(t.starts_with("{\n \"format\": \"lemonteavideo.transition\",\n \"version\": 1,") && !t.contains("an9") && t.contains("[10,10,1,50,50,1]"), "{t}");
    assert!(t.lines().count() < 60 && t.lines().all(|l| l.len() < 400), "{} 行", t.lines().count());
    let b = file::from_file(&t).unwrap();
    assert_eq!(b, Animation { id: String::new(), ..a.clone() });
    // ふつうのアニメーション
    let c = Animation { kind: AnimationKind::Animation, ..a.clone() };
    assert_eq!(file::from_file(&file::to_file(&c).unwrap()).unwrap().kind, AnimationKind::Animation);
    // 読めないもの・新しい版のもの・中身のおかしいものは、理由を付けて断る
    for (text, want) in [
        ("{}".to_string(), "形式の名前"),
        ("こんにちは".into(), "読めません"),
        (t.replace("\"version\": 1", "\"version\": 2"), "新しい版"),
        (t.replace("\"root\": \"s\"", "\"root\": \"x\""), "root のシンボル x"),
    ] {
        let e = file::from_file(&text).unwrap_err();
        assert!(e.contains(want), "{want}: {e}");
    }
    // 画像の素材は、ファイルが別に要るので出せない
    let mut d = a.clone();
    d.symbols[0].layers[0].cels[0].items = vec![serde_json::from_value::<Item>(serde_json::json!({ "type": "image", "media_id": "m1" })).unwrap()].into();
    assert!(file::to_file(&d).unwrap_err().contains("画像"));
}

#[test]
fn own_transitions_are_guarded() {
    use crate::command::TransitionEdge;
    use crate::project::{ClipSource, TextStyle, TrackKind, Transition, TransitionKind};
    let mut ed = Editor::new(Project::new("p", Default::default()));
    let w = window();
    let make = |kind| Command::CreateAnimation { timeline_id: None, name: w.name.clone(), kind, width: None, height: None, frame_rate: None, length: None, root: None, symbols: w.symbols.clone() };
    let own = ed.apply(make(Some(AnimationKind::Transition))).unwrap().created[0].clone();
    let plain = ed.apply(make(None)).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
    let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "v".into() }).unwrap().created[0].clone();
    let mut clips = Vec::new();
    for i in 0..2 {
        let source = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
        clips.push(ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.clone(), source, start: Rational::integer(i * 4), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone());
    }
    let set = |id: &str| Command::SetClipTransition { timeline_id: s.clone(), clip_id: clips[1].clone(), edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::Animation(crate::name::Name::new(id)), duration: Rational::integer(2) }) };
    assert!(ed.apply(set("an77")).unwrap_err().to_string().contains("an77"));
    assert!(ed.apply(set(&plain)).unwrap_err().to_string().contains("トランジションではありません"));
    ed.apply(set(&own)).unwrap();
    // 使っている間は、消せない・ふつうのアニメーションにできない
    assert!(ed.apply(Command::RemoveAnimation { animation_id: own.clone() }).is_err());
    let kind = |k| Command::SetAnimation { timeline_id: None, animation_id: own.clone(), name: None, kind: Some(k), width: None, height: None, frame_rate: None, root: None };
    assert!(ed.apply(kind(AnimationKind::Animation)).is_err());
    ed.apply(kind(AnimationKind::Transition)).unwrap();
    // 書いて読むと、同じ
    let text = crate::io::to_string(&ed.project);
    assert!(text.contains("\"animation\": \"an") || text.contains(&format!("\"kind\": {{\n")), "{text}");
    let (p, rep) = crate::io::load_from_str(&text).unwrap();
    assert!(rep.kept_unknown.is_empty(), "{:?}", rep.kept_unknown);
    let c = p.sequences[0].tracks[0].clips[1].clone();
    assert_eq!(c.transition_in.unwrap().kind.own(), Some(own.as_str()));
    assert_eq!(p.animation(&own).unwrap().kind, AnimationKind::Transition);
    assert_eq!(p.animations, ed.project.animations);
}

/// 自作の文字の出し方: 文字を置いたレイヤーが分かり、レイヤーごとに絵を取り出せる
#[test]
fn text_layers_are_found_and_evaluated() {
    let a = animation(json!({ "id": "an1", "kind": "text_in", "width": 400, "height": 400, "frame_rate": "24", "root": "s", "symbols": [
        { "id": "s", "length": 24, "layers": [
            { "id": "back", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 H 9 V 9 Z", "fill": "#ff0000" }] }] },
            { "id": "text", "opacity": 0.5, "cels": [{ "at": 6, "tween": {}, "items": [{ "id": "t", "type": "symbol", "symbol": "p", "x": 200, "y": 0 }] }, { "at": 24, "items": [{ "id": "t", "type": "symbol", "symbol": "p", "x": 200, "y": 200 }] }] },
            { "id": "front", "cels": [{ "at": 12, "items": [{ "type": "path", "d": "M 0 0 H 9 V 9 Z", "fill": "#00ff00" }] }] }] },
        { "id": "p", "length": 1, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "text", "scale_x": 2 }] }] }] }
    ] }));
    a.check().unwrap();
    assert!(a.kind.is_text() && a.kind.takes(InputKind::Text) && !a.kind.takes(InputKind::To) && a.notes().is_empty(), "{:?}", a.notes());
    assert_eq!((a.text_layers(), a.text_size()), (vec![false, true, false], 200.0));
    let count = |f: f64| a.layers_at(f).iter().map(Vec::len).collect::<Vec<_>>();
    assert_eq!((count(0.0), count(6.0), count(12.0)), (vec![1, 0, 0], vec![1, 1, 0], vec![1, 1, 1]));
    // 終わり（length に置いた絵）では、いつもの所に来る
    let last = a.layers_at(24.0);
    let Node::Group(g) = &last[1][0] else { panic!() };
    let Node::Draw(d) = &moved(g.nodes.clone(), &[2.0, 0.0, 0.0, 2.0, 10.0, 0.0])[0] else { panic!() };
    assert!(g.opacity == 0.5 && matches!(d.item.shape, Shape::Input { which: InputKind::Text }));
    assert_eq!(d.m, [4.0, 0.0, 0.0, 2.0, 410.0, 400.0]);
    // 作画の画面では、見本の字になる
    let v = samples(a.nodes("s", 23.0), 400, 400, "");
    let Node::Group(g) = &v[1] else { panic!() };
    assert!(matches!(&g.nodes[0], Node::Draw(d) if matches!(&d.item.shape, Shape::Text(t) if t.style.size == 200.0)));
    // ほかの使い道に置いた文字は、知らせる
    let b = Animation { kind: AnimationKind::Transition, ..a };
    assert!(b.notes().iter().any(|n| n.contains("text_in")), "{:?}", b.notes());
}

/// 文字に使っている自作のものは、消せない・ほかの種類に変えられない。貼り付けるときに、なくなったものは外れる
#[test]
fn own_text_shows_are_guarded() {
    use crate::command::PastedClip;
    use crate::effects::{EffectKind, VideoEffect};
    use crate::name::Name;
    use crate::project::{ClipSource, TextStyle, TrackKind};
    let mut ed = Editor::new(Project::new("t", Default::default()));
    let make = |kind| Command::CreateAnimation { timeline_id: None, name: "字".into(), kind, width: Some(400), height: Some(400), frame_rate: None, length: None, root: None, symbols: Vec::new() };
    let own = ed.apply(make(Some(AnimationKind::TextIn))).unwrap().created[0].clone();
    let plain = ed.apply(make(None)).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "v".into() }).unwrap().created[0].clone();
    let source = ClipSource::Text { text: "あい".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    let set = |id: &str| Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: vec![VideoEffect::own_show(Name::new(id), 1.0, 2, 1)] };
    assert!(ed.apply(set(&plain)).unwrap_err().to_string().contains("文字の出し方・消し方ではありません"));
    assert!(ed.apply(set("an99")).is_err());
    ed.apply(set(&own)).unwrap();
    let kind = |k| Command::SetAnimation { timeline_id: None, animation_id: own.clone(), name: None, kind: Some(k), width: None, height: None, frame_rate: None, root: None };
    assert!(ed.apply(kind(AnimationKind::Animation)).unwrap_err().to_string().contains("文字に使われている"));
    ed.apply(kind(AnimationKind::TextOut)).unwrap();
    assert!(ed.apply(Command::RemoveAnimation { animation_id: own.clone() }).unwrap_err().to_string().contains("文字に使われている"));
    // 開いたファイルから外して保存すると、戻ってこない（知らない項目として残らない）
    let (p, rep) = crate::io::load_from_str(&crate::io::to_string(&ed.project)).unwrap();
    assert!(rep.kept_unknown.is_empty());
    let mut ed2 = Editor::new(p);
    let mut fx = ed2.project.sequence(&s).unwrap().tracks[0].clips[0].effects.clone();
    assert_eq!(fx[0].own, [Some(Name::new(&own)); 2]);
    fx[0].own = [None, Some(Name::new(&own))];
    ed2.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: fx }).unwrap();
    let text = crate::io::to_string(&ed2.project);
    assert!(!text.contains("own_in") && text.contains("own_out") && !text.contains("_unknown"));
    // 写したあとで消したもの
    let clip = ed.project.sequence(&s).unwrap().tracks[0].clips[0].clone();
    ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: Vec::new() }).unwrap();
    ed.apply(Command::RemoveAnimation { animation_id: own.clone() }).unwrap();
    let paste = Command::PasteClips { timeline_id: s.clone(), at: Rational::integer(10), clips: vec![PastedClip { track: 0, kind: TrackKind::Video, clip, color_group: None }] };
    ed.apply(paste).unwrap();
    let e = &ed.project.sequence(&s).unwrap().tracks[0].clips[1].effects[0];
    assert_eq!((e.kind, e.own), (EffectKind::TextShow, [None; 2]));
}

/// 見えているもの: 点の場所（図形の点・グラデーションの端・文字と画像の角）と、長さ（線の太さ・文字の大きさ）を、ステージの座標で
fn marks(a: &Animation, t: f64, image: [f64; 2]) -> (Vec<[f64; 2]>, Vec<f64>) {
    let (mut at, mut long) = (Vec::new(), Vec::new());
    for (it, m, k) in draws(a, t) {
        let wide = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
        let mut put = |x: f64, y: f64| at.push(geom::apply(&m, [x, y]));
        long.push(k * 1000.0);
        match &it.shape {
            Shape::Stroke { points, size, .. } => {
                points.iter().for_each(|p| put(p[0] as f64, p[1] as f64));
                long.push(size * wide);
            }
            Shape::Path { d, fill, line, .. } => {
                d.0.iter().for_each(|s| { let (p, n) = s.points(); p[..n].iter().for_each(|p| put(p[0] as f64, p[1] as f64)) });
                if let Some(Paint::Gradient(g)) = fill {
                    put(g.from[0], g.from[1]);
                    put(g.to[0], g.to[1]);
                }
                long.extend(line.as_ref().map(|l| l.width * wide));
            }
            Shape::Text(t) => {
                put(0.0, 0.0);
                long.extend([t.style.size * wide, t.style.outline_width * wide]);
            }
            Shape::Image { width, height, .. } => put(width.unwrap_or(image[0]) / 2.0, height.unwrap_or(image[1]) / 2.0),
            _ => {}
        }
    }
    (at, long)
}

fn timeline(ed: &mut Editor, w: u32, h: u32, fps: i64) -> (String, String) {
    let settings = SequenceSettings { width: w, height: h, frame_rate: Rational::integer(fps), ..Default::default() };
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(settings) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    (s, v)
}

fn put_clip(ed: &mut Editor, (s, v): &(String, String), id: &str) -> String {
    let source = ClipSource::Animation { animation_id: id.into(), play: ClipPlay::Loop, snap_frames: false };
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap().created[0].clone()
}

fn resize(ed: &mut Editor, s: &str, w: u32, h: u32, fps: i64, adjust: Option<crate::command::LayoutAdjust>) {
    let settings = SequenceSettings { width: w, height: h, frame_rate: Rational::integer(fps), ..ed.project.sequence(s).unwrap().settings.clone() };
    ed.apply(Command::SetTimelineSettings { timeline_id: s.into(), settings, adjust }).unwrap();
}

/// タイムライン設定と同期: 解像度を変えると、絵は同じ見た目のまま大きくなり、フレームレートを変えると、同じ時刻に同じ絵が出る。元に戻せば、元のまま
#[test]
fn a_synced_animation_looks_the_same_in_any_settings() {
    use crate::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let tl = timeline(&mut ed, 1920, 1080, 24);
    let a = lemon();
    let id = ed.apply(Command::CreateAnimation { timeline_id: Some(tl.0.clone()), name: "絵".into(), kind: None, width: Some(1920), height: Some(1080), frame_rate: Some(Rational::integer(24)), length: None, root: Some(a.root.clone()), symbols: a.symbols.clone() }).unwrap().created[0].clone();
    // 画像と、画像に付いて動くもの（親の画像は、大きさを書いていない）
    let info: crate::MediaInfo = serde_json::from_value(json!({ "duration": "1", "video": { "stream_index": 0, "codec": "png", "width": 300, "height": 200, "frame_rate": "25", "pix_fmt": "rgba", "vfr_suspected": false, "still": true } })).unwrap();
    let m = ed.apply(Command::AddMedia { path: "C:/x/pic.png".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    op(&mut ed, &id, json!({ "op": "set_layer", "layer_id": "pic", "cels": [{ "at": 0, "items": [
        { "id": "p", "type": "image", "media_id": m, "x": 200, "y": 120, "rotation": 30, "scale_x": 0.5, "origin": [10, 20] },
        { "id": "c", "type": "path", "d": "M 0 0 L 40 10 Z", "fill": "#ff0000", "line": { "color": "#000000", "width": 3 }, "x": 15, "y": 5, "origin": [4, 4], "rotation": 45, "parent": "p" },
        { "type": "path", "d": "M 5 5 L 9 9", "x": 7, "parent": "いない" }] }] })).unwrap();
    let clip = put_clip(&mut ed, &tl, &id);
    let of = |ed: &Editor| ed.project.animation(&id).unwrap().clone();
    let transform = |ed: &Editor| ed.project.sequence(&tl.0).unwrap().tracks[0].clips[0].transform.clone();
    let start = ed.project.clone();
    assert!(of(&ed).follows() == Some(tl.0.as_str()) && transform(&ed).is_none());
    // (広さ, FPS, 合わせ方, 絵の倍率)
    for (w, h, fps, adjust, k) in [
        (3840, 2160, 24, Some(LayoutAdjust::Fill), 2.0),
        (3840, 2160, 48, None, 2.0),
        (1280, 720, 24, None, 2.0 / 3.0),
        // 縦横比を変える: 収める・そのまま（はみ出す）・埋める
        (1080, 1920, 24, Some(LayoutAdjust::Fit), 0.5625),
        (1920, 800, 24, None, 1.0),
        (1080, 1920, 24, Some(LayoutAdjust::Fill), 1920.0 / 1080.0),
    ] {
        resize(&mut ed, &tl.0, w, h, fps, adjust);
        let b = of(&ed);
        assert_eq!((b.width, b.height, b.frame_rate), (w, h, Rational::integer(fps)));
        let d = [(w as f64 - 1920.0 * k) / 2.0, (h as f64 - 1080.0 * k) / 2.0];
        for f in [0.0, 3.0, 9.5, 24.0, 41.0, 70.0, 95.0] {
            let (old, new) = (marks(&of(&Editor::new(start.clone())), f, [300.0, 200.0]), marks(&b, f * fps as f64 / 24.0, [300.0, 200.0]));
            assert_eq!((old.0.len(), old.1.len()), (new.0.len(), new.1.len()));
            let far = old.0.iter().zip(&new.0).map(|(o, n)| (o[0] * k + d[0] - n[0]).hypot(o[1] * k + d[1] - n[1])).fold(0.0, f64::max);
            assert!(far < 0.06 * k.max(1.0), "{w}x{h} {fps} フレーム {f}: {far}");
            let wide = old.1.iter().zip(&new.1).enumerate().map(|(_, (o, n))| if *o == *n { 0.0 } else { (o * k - n).abs() }).fold(0.0, f64::max);
            assert!(wide < 0.01, "{w}x{h} フレーム {f}: 太さ {wide}");
        }
        // タイムラインいっぱいのものは、いっぱいのまま
        assert!(transform(&ed).is_none(), "{:?}", transform(&ed));
        b.check().unwrap();
        assert!(ed.undo());
        assert!(ed.project == start, "1 回で元に戻る");
    }
    // 上げてから戻せば、絵の替わる所も、置いたものの大きさも、元のまま
    let times = |a: &Animation| a.symbols.iter().map(|s| (s.length, s.layers.iter().map(|l| l.cels.iter().map(|c| c.at).collect::<Vec<_>>()).collect::<Vec<_>>())).collect::<Vec<_>>();
    let was = times(&of(&ed));
    for (w, h, fps) in [(3840, 2160, 60), (7680, 4320, 30), (2560, 1440, 25)] {
        resize(&mut ed, &tl.0, w, h, fps, Some(LayoutAdjust::Fill));
        resize(&mut ed, &tl.0, 1920, 1080, 24, Some(LayoutAdjust::Fill));
        assert_eq!(times(&of(&ed)), was, "{fps}");
        assert!(transform(&ed).is_none());
    }
    assert!(ed.project.sequence(&tl.0).unwrap().find_clip(&clip).is_some());
    // 縦横比を変えて、戻しても（途中でもう 1 度変えても）、絵の大きさ・置いたものの大きさは元のまま
    let first = of(&ed);
    for (steps, adjust) in [(vec![(1080, 1920)], LayoutAdjust::Fill), (vec![(1080, 1920), (1080, 1080), (2160, 2160)], LayoutAdjust::Fill), (vec![(1920, 804), (1080, 1350)], LayoutAdjust::Fit), (vec![(1080, 1920)], LayoutAdjust::Width)] {
        for (w, h) in &steps {
            resize(&mut ed, &tl.0, *w, *h, 24, Some(adjust));
            // 途中でも、いつも元の広さから決めた大きさ
            assert!(transform(&ed).is_none(), "{:?}", transform(&ed));
        }
        resize(&mut ed, &tl.0, 1920, 1080, 24, Some(adjust));
        let b = of(&ed);
        for f in [0.0, 24.0, 70.0] {
            let (old, new) = (marks(&first, f, [300.0, 200.0]), marks(&b, f, [300.0, 200.0]));
            let far = old.0.iter().zip(&new.0).map(|(o, n)| (o[0] - n[0]).hypot(o[1] - n[1])).fold(0.0, f64::max);
            assert!(far < 0.05, "{steps:?} {adjust:?} フレーム {f}: {far}");
        }
        assert!(transform(&ed).is_none() && b.extra.is_empty(), "{:?} {:?}", transform(&ed), b.extra);
    }
}

/// 同期の相手の縦横比を変えても、ほかのタイムラインの見た目は変わらない（前の広さの写しを使う）。縦横比が同じなら、1 つのまま
#[test]
fn other_timelines_keep_their_picture_when_the_shape_changes() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let (a, b) = (timeline(&mut ed, 1920, 1080, 24), timeline(&mut ed, 1920, 1080, 24));
    let x = lemon();
    let id = ed.apply(Command::CreateAnimation { timeline_id: Some(a.0.clone()), name: "絵".into(), kind: None, width: Some(1920), height: Some(1080), frame_rate: Some(Rational::integer(24)), length: None, root: Some(x.root.clone()), symbols: x.symbols.clone() }).unwrap().created[0].clone();
    put_clip(&mut ed, &a, &id);
    put_clip(&mut ed, &b, &id);
    let source = |ed: &Editor, s: &str| { let ClipSource::Animation { animation_id, .. } = ed.project.sequence(s).unwrap().tracks[0].clips[0].source.clone() else { panic!() }; animation_id };
    resize(&mut ed, &a.0, 3840, 2160, 24, Some(crate::command::LayoutAdjust::Fill));
    assert_eq!((ed.project.animations.len(), source(&ed, &b.0)), (1, id.clone()));
    resize(&mut ed, &a.0, 1920, 1080, 24, Some(crate::command::LayoutAdjust::Fill));
    let before = ed.project.clone();
    let tall = SequenceSettings { width: 1080, height: 1920, ..before.sequence(&a.0).unwrap().settings.clone() };
    let made = ed.apply(Command::SetTimelineSettings { timeline_id: a.0.clone(), settings: tall, adjust: Some(crate::command::LayoutAdjust::Fill) }).unwrap().created;
    let copy = source(&ed, &b.0);
    // 画面と AI は、これで知らせる
    assert_eq!(made, [copy.clone()]);
    assert!(ed.project.animations.len() == 2 && copy != id && source(&ed, &a.0) == id);
    let c = ed.project.animation(&copy).unwrap();
    // 写しは、もう一方のタイムラインと同期する
    assert_eq!((c.name.as_str(), c.width, c.height, c.follows(), &c.symbols), ("絵 (2)", 1920, 1080, Some(b.0.as_str()), &before.animation(&id).unwrap().symbols));
    assert!(ed.project.sequence(&b.0).unwrap().tracks[0].clips[0].transform.is_none());
    // 1 回で戻る（ID の番号だけは、使い回さないように進んだまま）
    assert!(ed.undo());
    assert!(Project { next_id: before.next_id, ..ed.project.clone() } == before);
}

/// 途中で、合わせ始める前の広さを知らない版（1.1.0）で解像度を変えていても、そのときの大きさから続ける
#[test]
fn an_older_version_in_between_does_not_confuse_the_size() {
    use crate::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let tl = timeline(&mut ed, 1920, 1080, 24);
    let x = lemon();
    let id = ed.apply(Command::CreateAnimation { timeline_id: Some(tl.0.clone()), name: "絵".into(), kind: None, width: Some(1920), height: Some(1080), frame_rate: Some(Rational::integer(24)), length: None, root: Some(x.root.clone()), symbols: x.symbols.clone() }).unwrap().created[0].clone();
    let of = |ed: &Editor| ed.project.animation(&id).unwrap().clone();
    // 絵の横の広がり
    let width = |a: &Animation| {
        let x: Vec<f64> = marks(a, 24.0, [300.0, 200.0]).0.iter().map(|p| p[0]).collect();
        x.iter().fold(f64::MIN, |m, v| m.max(*v)) - x.iter().fold(f64::MAX, |m, v| m.min(*v))
    };
    resize(&mut ed, &tl.0, 1080, 1920, 24, Some(LayoutAdjust::Fill));
    let base = of(&ed).extra[super::sync::BASE].clone();
    let tall = width(&of(&ed));
    // 前の版: 中身も広さも 2 倍にするが、覚えてある値は、そのまま
    resize(&mut ed, &tl.0, 2160, 3840, 24, Some(LayoutAdjust::Fill));
    ed.project.animations[0].extra.insert(super::sync::BASE.into(), base);
    assert!((width(&of(&ed)) - tall * 2.0).abs() < 0.01 * tall);
    resize(&mut ed, &tl.0, 1080, 1920, 24, Some(LayoutAdjust::Fill));
    assert!((width(&of(&ed)) - tall).abs() < 0.01 * tall, "{} {tall}", width(&of(&ed)));
}

/// 正しくない値は、落ちずに断る。フレームレートを変えて端数が出ても、くり返しの頭の絵が、終わりに一瞬出ない
#[test]
fn odd_rates_are_refused_or_rounded_quietly() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let tl = timeline(&mut ed, 1920, 1080, 24);
    for bad in [json!({ "frame_rate": "0" }), json!({ "frame_rate": "-1" }), json!({ "width": 0 }), json!({ "height": 0 })] {
        let mut v = json!({ "op": "create_animation", "name": "x", "timeline_id": tl.0 });
        v.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert!(ed.apply(serde_json::from_value(v).unwrap()).is_err(), "{bad}");
    }
    let mut a = lemon();
    let len = a.length() as f64;
    for (from, to) in [((60000, 1001), (60, 1)), ((60, 1), (24, 1)), ((30, 1), (25, 1))] {
        let (from, to) = (Rational::new(from.0, from.1), Rational::new(to.0, to.1));
        a.frame_rate = from;
        let mut b = a.clone();
        let one = Rational::new(len as i64, 1) / from;
        b.retime(to);
        // 終わりの手前まで、頭の絵（0 番）には戻らない
        let last = b.clip_frame_until(one - Rational::new(1, 100_000), one, ClipPlay::Loop, false).rem_euclid(b.length() as f64);
        assert!(last > b.length() as f64 - 1.5, "{from} → {to}: {last} / {}", b.length());
    }
    // くり返しの頭で作った静止画は、頭の絵（終わりの端数ではない）
    let head = Rational::new(2 * len as i64, 1) / a.frame_rate;
    assert_eq!(a.clip_frame_until(head, head, ClipPlay::Loop, false), 2.0 * len);
    // 途中で切ったものは、そのまま
    assert_eq!(a.clip_frame_until(Rational::new(1, 2), Rational::integer(1), ClipPlay::Loop, false), a.clip_frame(Rational::new(1, 2), ClipPlay::Loop, false));
}

/// フレームを割り直しても、描いた絵はなくならず、部品の「何番目の絵で止める」は、同じ絵を指す
#[test]
fn retiming_never_loses_a_picture() {
    let cel = |at: u32| json!({ "at": at, "items": [{ "id": format!("n{at}"), "type": "path", "d": "M 0 0 L 1 1" }] });
    let mouth = |f: f64| json!({ "type": "symbol", "symbol": "mouth", "play": "still", "frame": f });
    let a = small(json!([
        { "id": "main", "length": 60, "layers": [
            { "id": "a", "cels": (0..12).map(cel).chain([cel(30), cel(60)]).collect::<Vec<_>>() },
            { "id": "b", "cels": [{ "at": 0, "items": [mouth(0.0)] }, { "at": 30, "items": [mouth(3.0)] }, { "at": 45, "items": [mouth(2.0)] }] }] },
        { "id": "mouth", "length": 5, "layers": [{ "id": "m", "cels": (0..5).map(cel).collect::<Vec<_>>() }] },
    ]));
    let shown = |a: &Animation, f: f64| draws(a, f).iter().filter_map(|d| d.0.id.clone()).collect::<Vec<_>>();
    for (from, to) in [(60, 24), (24, 60), (30, 24), (24, 25), (60, 1)] {
        let mut b = Animation { frame_rate: Rational::integer(from), ..a.clone() };
        b.retime(Rational::integer(to));
        b.check().unwrap();
        for (s, o) in b.symbols.iter().zip(&a.symbols) {
            for (l, p) in s.layers.iter().zip(&o.layers) {
                assert_eq!(l.cels.len(), p.cels.len());
                assert!(l.cels.iter().zip(&p.cels).all(|(x, y)| x.items.iter().map(|i| &i.id).eq(y.items.iter().map(|i| &i.id))));
            }
        }
        // 止めた口は、同じ形のまま
        let at = |i: usize| b.symbols[0].layers[1].cels[i].at as f64;
        assert_eq!([0, 1, 2].map(|i| shown(&b, at(i)).last().cloned().unwrap()), ["n0", "n3", "n2"], "{from} → {to}");
        // 空きのある所では、時刻も合う（1 フレームの半分まで）
        if to > 1 {
            let k = to as f64 / from as f64;
            assert!([(12, 30.0), (13, 60.0)].iter().all(|(i, f)| (b.symbols[0].layers[0].cels[*i].at as f64 - f * k).abs() <= 0.5), "{from} → {to}");
        }
    }
}

/// 同期のオンとオフ・ほかのタイムラインに置いたもの・なくなったタイムライン・書いていないファイル
#[test]
fn syncing_is_turned_on_and_off() {
    use crate::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let (big, small) = (timeline(&mut ed, 7680, 4320, 60), timeline(&mut ed, 1920, 1080, 30));
    let a = lemon();
    let id = ed.apply(Command::CreateAnimation { timeline_id: None, name: "絵".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: Some(a.root.clone()), symbols: a.symbols }).unwrap().created[0].clone();
    let of = |ed: &Editor| { let a = ed.project.animation(&id).unwrap(); (a.width, a.height, a.frame_rate.as_f64(), a.follows().map(str::to_string)) };
    assert_eq!(of(&ed), (1920, 1080, 24.0, None));
    let clips = [put_clip(&mut ed, &big, &id), put_clip(&mut ed, &small, &id)];
    let place = |ed: &mut Editor, i: usize, scale: f64| {
        let transform = Some(crate::Transform { x: 8.0, y: 0.0, scale, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        ed.apply(Command::SetClipTransform { timeline_id: [&big.0, &small.0][i].clone(), clip_id: clips[i].clone(), transform }).unwrap();
    };
    place(&mut ed, 0, 4.0);
    place(&mut ed, 1, 1.0);
    let scale = |ed: &Editor| [&big.0, &small.0].map(|s| ed.project.sequence(s).unwrap().tracks[0].clips[0].transform.as_ref().map_or(1.0, |t| t.scale));
    let set = |ed: &mut Editor, v: Value| { let mut v = v; v["op"] = json!("set_animation"); op(ed, &id, v) };
    // オンにすると、すぐに合わせる。置いたものの見た目の大きさは、どのタイムラインでも変わらない
    set(&mut ed, json!({ "timeline_id": big.0 })).unwrap();
    assert_eq!((of(&ed), scale(&ed)), ((7680, 4320, 60.0, Some(big.0.clone())), [1.0, 0.25]));
    // 同期している方を変える。もう一方のタイムラインを変えても、アニメーションは変わらない
    resize(&mut ed, &big.0, 3840, 2160, 24, Some(LayoutAdjust::Fill));
    assert_eq!((of(&ed).0, of(&ed).2, scale(&ed)), (3840, 24.0, [1.0, 0.5]));
    resize(&mut ed, &small.0, 3840, 2160, 30, Some(LayoutAdjust::Fill));
    assert_eq!((of(&ed).0, of(&ed).2, scale(&ed)), (3840, 24.0, [1.0, 1.0]));
    // 名前だけなら続ける。大きさか速さを自分で決めたら、やめる
    set(&mut ed, json!({ "name": "絵 2" })).unwrap();
    assert!(of(&ed).3.is_some());
    set(&mut ed, json!({ "frame_rate": "12" })).unwrap();
    assert_eq!(of(&ed), (3840, 2160, 12.0, None));
    resize(&mut ed, &big.0, 1920, 1080, 24, Some(LayoutAdjust::Fill));
    assert_eq!((of(&ed).0, scale(&ed)[0]), (3840, 0.5));
    assert!(set(&mut ed, json!({ "timeline_id": "s99" })).is_err());
    // 自作のトランジションには、同期がない
    set(&mut ed, json!({ "timeline_id": small.0 })).unwrap();
    assert_eq!(of(&ed).3, Some(small.0.clone()));
    let copy = ed.apply(Command::DuplicateAnimation { animation_id: id.clone(), name: "写し".into() }).unwrap().created[0].clone();
    op(&mut ed, &copy, json!({ "op": "set_animation", "kind": "transition" })).unwrap();
    assert_eq!(ed.project.animation(&copy).unwrap().timeline_id, None);
    // ふつうのアニメーションに戻すと、同期も戻る
    op(&mut ed, &copy, json!({ "op": "set_animation", "kind": "animation" })).unwrap();
    assert_eq!(ed.project.animation(&copy).unwrap().follows(), Some(small.0.as_str()));
    op(&mut ed, &copy, json!({ "op": "set_animation", "kind": "transition" })).unwrap();
    // 保存して読んでも同じ。書いていないファイルは、同じ設定のタイムラインがあれば同期する
    let text = crate::io::to_string(&ed.project);
    assert_eq!(crate::io::load_from_str(&text).unwrap().0.animations, ed.project.animations);
    let mut v: Value = serde_json::from_str(&text).unwrap();
    let list = v["animations"].as_array_mut().unwrap();
    list.iter_mut().for_each(|a| drop(a.as_object_mut().unwrap().remove("timeline_id")));
    let mut other = list[0].clone();
    (other["id"], other["width"]) = (json!("an77"), json!(500));
    list.push(other);
    let p = crate::io::load_from_str(&v.to_string()).unwrap().0;
    assert_eq!(p.animations.iter().map(|a| a.timeline_id.clone()).collect::<Vec<_>>(), [Some(small.0.clone()), None, Some(String::new())]);
    // 関わるタイムライン: 同期している・置いてある所。置く前で、同期もしていないものは、どこにも関わるかもしれない
    let a = ed.project.animation(&id).unwrap();
    let third = timeline(&mut Editor::new(ed.project.clone()), 100, 100, 10);
    assert!(a.concerns(&ed.project, &small.0) && a.concerns(&ed.project, &big.0) && !a.concerns(&ed.project, &third.0) && p.animations[2].concerns(&p, &big.0));
    // 作るときに書かなければ、同じ設定のタイムラインと同期する
    let made = |ed: &mut Editor, rate: i64, timeline_id: Option<String>| {
        let id = ed.apply(Command::CreateAnimation { timeline_id, name: "新".into(), kind: None, width: Some(3840), height: Some(2160), frame_rate: Some(Rational::integer(rate)), length: None, root: None, symbols: vec![] }).unwrap().created[0].clone();
        let to = ed.project.animation(&id).unwrap().follows().map(str::to_string);
        assert!(ed.undo());
        to
    };
    assert_eq!((made(&mut ed, 30, None), made(&mut ed, 25, None), made(&mut ed, 30, Some(String::new()))), (Some(small.0.clone()), None, None));
    // タイムラインを消すと、同じ設定のほかのタイムライン（置いてあるものを先に）と同期する。なければ、今の大きさのまま、やめる
    let (empty, twin) = (timeline(&mut ed, 3840, 2160, 30), timeline(&mut ed, 3840, 2160, 30));
    put_clip(&mut ed, &twin, &id);
    let mut last = Editor::new(ed.project.clone());
    ed.apply(Command::DeleteTimeline { timeline_id: small.0.clone() }).unwrap();
    assert_eq!((of(&ed).0, of(&ed).3), (3840, Some(twin.0.clone())));
    ed.apply(Command::DeleteTimeline { timeline_id: twin.0.clone() }).unwrap();
    assert_eq!(of(&ed).3, Some(empty.0.clone()));
    for t in [&empty, &twin, &small] {
        last.apply(Command::DeleteTimeline { timeline_id: t.0.clone() }).unwrap();
    }
    assert_eq!((of(&last).0, of(&last).3), (3840, None));
}

/// VR のタイムラインに浮かべた画面は、枠に収めた大きさが 100% なので、解像度を変えても拡大は変わらない
#[test]
fn floating_screens_keep_their_size() {
    use crate::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let tl = timeline(&mut ed, 7680, 3840, 30);
    let settings = SequenceSettings { vr: crate::vr::Vr::Full, ..ed.project.sequence(&tl.0).unwrap().settings.clone() };
    ed.apply(Command::SetTimelineSettings { timeline_id: tl.0.clone(), settings, adjust: None }).unwrap();
    let id = ed.apply(Command::CreateAnimation { timeline_id: Some(tl.0.clone()), name: "絵".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: None, symbols: vec![] }).unwrap().created[0].clone();
    put_clip(&mut ed, &tl, &id);
    for (w, adjust) in [(3840, Some(LayoutAdjust::Fill)), (1920, None), (7680, Some(LayoutAdjust::Fit))] {
        resize(&mut ed, &tl.0, w, w / 2, 30, adjust);
        assert_eq!(ed.project.animation(&id).unwrap().width, w);
        assert_eq!(ed.project.sequence(&tl.0).unwrap().tracks[0].clips[0].transform.as_ref().map_or(1.0, |t| t.scale), 1.0, "{w}");
    }
}

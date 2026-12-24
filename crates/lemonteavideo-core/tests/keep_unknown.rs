//! 新しい版で足した値・項目を、この版で開いて保存しても失わない（docs/PROJECT_FORMAT.md の規則 4。全体の点検 100・101・103・106・108）

use lemonteavideo_core::command::{Command, apply};
use lemonteavideo_core::*;
use serde_json::{Value, json};
use std::path::Path;

fn fixture(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1.0.0").join(name);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// 名前が決まっていない表（キーフレーム・プラグインの値・タイムラインごとの再生位置など）。項目を足しても「知らない項目」ではない
fn is_table(key: &str, v: &Value) -> bool {
    v.is_object() && matches!(key, "keyframes" | "values" | "params" | "text" | "effects" | "audio_mode" | "scan" | "imported_from" | "playheads")
}

/// どの要素にも知らない項目を 1 つずつ足す
fn inject(v: &mut Value, n: &mut u32) {
    match v {
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if is_table(k, x) {
                    x.as_object_mut().unwrap().values_mut().for_each(|y| inject(y, n));
                } else {
                    inject(x, n);
                }
            }
            *n += 1;
            o.insert("zz_new".into(), json!({ "n": *n }));
        }
        Value::Array(a) => a.iter_mut().for_each(|x| inject(x, n)),
        _ => {}
    }
}

/// `a` にあって `b` にない・違う `zz_new`
fn lost(a: &Value, b: Option<&Value>, at: &str, out: &mut Vec<String>) {
    match a {
        Value::Object(o) => {
            for (k, x) in o {
                let y = b.and_then(|b| b.get(k));
                if k == "zz_new" {
                    if y != Some(x) {
                        out.push(at.to_string());
                    }
                } else {
                    lost(x, y, &format!("{at}/{k}"), out);
                }
            }
        }
        Value::Array(v) => v.iter().enumerate().for_each(|(i, x)| lost(x, b.and_then(|b| b.get(i)), &format!("{at}[{i}]"), out)),
        _ => {}
    }
}

#[test]
fn unknown_fields_survive_everywhere() {
    for f in ["every_struct.ltvproj", "all_features.ltvproj", "grade_fx.ltvproj", "multicam.ltvproj"] {
        let clean = fixture(f);
        let mut v = clean.clone();
        let mut n = 0;
        inject(&mut v, &mut n);
        assert!(n > 20);
        let (p, r) = io::load_from_str(&v.to_string()).unwrap();
        assert!(r.kept_unknown.is_empty(), "{f}: {:?}", r.kept_unknown);
        let saved: Value = serde_json::from_str(&io::to_string(&p)).unwrap();
        let mut out = Vec::new();
        lost(&v, Some(&saved), "", &mut out);
        assert!(out.is_empty(), "{f}: 消えた ({} / {n}):\n{}", out.len(), out[..out.len().min(20)].join("\n"));
        assert!(!saved.to_string().contains(unknown::KEY), "{f}: 退避の跡が残った");
        // もう一度開いて保存しても同じ
        let (q, _) = io::load_from_str(&saved.to_string()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&io::to_string(&q)).unwrap(), saved, "{f}");
    }
}

fn project(clip: Value) -> Value {
    json!({
        "format": "lemonteavideo.project", "schema_version": 1, "name": "x", "next_id": 50,
        "settings": { "width": 1920, "height": 1080, "frame_rate": "30", "sample_rate": 48000, "color_extended": true, "edit_extended": true },
        "media": [{ "id": "m1", "path": "D:\\rec\\a.mov" }],
        "timelines": [{ "id": "s1", "name": "T", "kind": "timeline", "settings": { "width": 1920, "height": 1080, "frame_rate": "30", "sample_rate": 48000, "color_extended": true, "edit_extended": true },
            "tracks": [{ "id": "t1", "kind": "video", "name": "V1", "clips": [clip] }] }]
    })
}

fn clip(extra: Value) -> Value {
    let mut c = json!({ "id": "c1", "source": { "type": "media", "media_id": "m1" }, "start": "0", "source_in": "0", "duration": "10" });
    c.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    c
}

fn saved_clips(p: &Project) -> Vec<Value> {
    let v: Value = serde_json::from_str(&io::to_string(p)).unwrap();
    v["timelines"][0]["tracks"][0]["clips"].as_array().unwrap().clone()
}

/// クリップごと読めないときも、その中で先に外したエフェクト・キーフレームが元に戻る
#[test]
fn wholly_stashed_clip_comes_back_complete() {
    let c = clip(json!({
        "source": { "type": "hologram", "x": 1 },
        "effects": [{ "kind": "blur", "id": 1, "values": { "radius": 5.0 } }, { "kind": "future_fx", "id": 2, "values": { "a": 1.0 } }],
        "keyframes": { "opacity": [{ "time": "0", "value": 0.5 }], "future_param": [{ "time": "0", "value": 1.0 }] }
    }));
    let (p, r) = io::load_from_str(&project(c.clone()).to_string()).unwrap();
    assert!(!r.kept_unknown.is_empty());
    assert!(p.sequences[0].tracks[0].clips.is_empty());
    assert_eq!(saved_clips(&p), [c]);
}

/// 読めないエフェクトのキーフレームは、エフェクトを編集しても残る。番号が重なったら付け直す
#[test]
fn stashed_effect_keeps_its_keyframes() {
    let key = effects::KINDS.iter().flat_map(|k| k.values).next().unwrap().0;
    let c = clip(json!({
        "effects": [{ "kind": "future_fx", "id": 1, "values": { "a": 1.0 } }],
        "keyframes": { format!("fx1.{key}"): [{ "time": "0", "value": 1.0 }, { "time": "1", "value": 2.0 }] }
    }));
    let (mut p, _) = io::load_from_str(&project(c).to_string()).unwrap();
    assert!(p.sequences[0].tracks[0].clips[0].effects.is_empty());
    let kind = effects::KINDS.iter().find(|k| !k.text_only).unwrap().kind;
    let list = vec![effects::VideoEffect::new(kind, 1)];
    apply(&mut p, &Command::SetClipEffects { timeline_id: "s1".into(), clip_id: "c1".into(), effects: list }).unwrap();
    let c = &saved_clips(&p)[0];
    let fx = c["effects"].as_array().unwrap();
    assert_eq!(fx.len(), 2);
    let future = fx.iter().find(|e| e["kind"] == "future_fx").unwrap();
    assert_eq!(future["id"], 2, "番号の重なりを避ける");
    assert_eq!(c["keyframes"][format!("fx2.{key}")].as_array().unwrap().len(), 2);
    assert!(c["keyframes"].get(format!("fx1.{key}")).is_none());
}

/// 知らない名前の値・この版の範囲の外の値があっても、そのエフェクトのほかの値を変えられ、値は残る
#[test]
fn unknown_effect_values_do_not_block_editing() {
    let spec = effects::KINDS.iter().find(|k| !k.text_only && !k.kind.changes_color() && !k.values.is_empty()).unwrap();
    let kind = serde_json::to_value(spec.kind).unwrap();
    let name = spec.values[0].0;
    let c = clip(json!({ "effects": [{ "kind": kind, "id": 1, "values": { "future_value": 3.0, name: 1.0e9 } }] }));
    let (mut p, _) = io::load_from_str(&project(c).to_string()).unwrap();
    let mut list = p.sequences[0].tracks[0].clips[0].effects.clone();
    list[0].off = true;
    let set = |p: &mut Project, effects| apply(p, &Command::SetClipEffects { timeline_id: "s1".into(), clip_id: "c1".into(), effects });
    set(&mut p, list.clone()).unwrap();
    let e = &saved_clips(&p)[0]["effects"][0];
    assert_eq!((e["values"]["future_value"].as_f64(), e["values"][name].as_f64(), &e["off"]), (Some(3.0), Some(1.0e9), &json!(true)));
    // 新しく入れる範囲の外の値は、今までどおり断る
    list[0].values.insert(name.to_string(), 2.0e9);
    assert!(set(&mut p, list).is_err());
}

/// 何度分割しても、リンクの名前が伸びない
#[test]
fn split_links_stay_short() {
    let (mut p, _) = io::load_from_str(&project(clip(json!({ "link": "c1" }))).to_string()).unwrap();
    for i in 1..200 {
        let last = p.sequences[0].tracks[0].clips.last().unwrap().id.clone();
        apply(&mut p, &Command::SplitClip { timeline_id: "s1".into(), clip_id: last, at: Rational::new(i, 30) }).unwrap();
    }
    let clips = &p.sequences[0].tracks[0].clips;
    assert_eq!(clips.len(), 200);
    assert!(clips.iter().all(|c| c.link.as_ref().unwrap().len() <= 40));
    let names: std::collections::HashSet<_> = clips.iter().map(|c| c.link.clone()).collect();
    assert_eq!(names.len(), 200, "左右は別のリンク");
}

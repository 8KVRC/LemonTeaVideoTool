//! この版が知らない値を、消さずに持っておいて書き戻す（docs/PROJECT_FORMAT.md の規則 4。A95）。
//!
//! 新しい版で足した値（エフェクトの種類・キーフレームの名前・合成モードなど）は、古い版の型では読めない。
//! そのままではプロジェクト全体が開けないので、読む前（`quarantine`）に読めない所だけを外し、その要素の `_unknown` に退避する。
//! `_unknown` は知らない項目として要素の `extra` に入るので、編集しても残る（クリップを分けると両方に残る）。
//! 保存のとき（`restore`）に元の場所へ戻す。
//!
//! 退避の形（要素ごと。`_unknown` の中）:
//! - `fields`: 値が読めない項目 `{ 名前: 値 }`。保存のときにその項目がなければ戻す（この版で値を入れ直したら、そちらを残す）
//! - `keyframes`: 知らない名前のキーフレーム `{ 名前: [...] }`（クリップ）
//! - `nested`: 要素の中の小さな項目にある、知らない項目（`crate::nested`）
//! - `effects` / `clips` / `tracks` / `timelines` / `media` / `animations` とその中（`symbols`・`layers`・`cels`・`items`）: 読めない要素 `[[元の位置, 値], ...]`。保存のときに元の位置へ戻す

use crate::animation::{Animation, AnimLayer, Cel, Item, Symbol};
use crate::project::{Clip, Media, Project, Sequence, SequenceSettings, Track};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// 退避する所の名前（要素の知らない項目）
pub const KEY: &str = "_unknown";

fn ok<T: DeserializeOwned>(v: &Value) -> bool {
    T::deserialize(v).is_ok()
}

fn ok_map<T: DeserializeOwned>(m: &Map<String, Value>) -> bool {
    // Map を Value に包むために写す（全体が読めないときだけ通る経路）
    ok::<T>(&Value::Object(m.clone()))
}

pub(crate) fn stash<'a>(obj: &'a mut Map<String, Value>, kind: &str, empty: fn() -> Value) -> &'a mut Value {
    let u = obj.entry(KEY).or_insert_with(|| Value::Object(Map::new()));
    if !u.is_object() {
        *u = Value::Object(Map::new());
    }
    u.as_object_mut().unwrap().entry(kind).or_insert_with(empty)
}

fn stash_field(obj: &mut Map<String, Value>, k: &str, v: Value) {
    if let Some(m) = stash(obj, "fields", || Value::Object(Map::new())).as_object_mut() {
        m.insert(k.to_string(), v);
    }
}

fn stash_item(obj: &mut Map<String, Value>, kind: &str, index: usize, v: Value) {
    if let Some(a) = stash(obj, kind, || Value::Array(Vec::new())).as_array_mut() {
        a.push(Value::Array(vec![Value::from(index as u64), v]));
    }
}

/// 型 `T` として読めない項目を外して `_unknown.fields` に退避する。必ず要る項目（`required`）は外さない。
/// 外したあとで読めれば true（必ず要る項目が読めないときは false。要素ごと退避する）
fn clean_fields<T: DeserializeOwned>(obj: &mut Map<String, Value>, required: &[&str], what: &str, notes: &mut Vec<String>) -> bool {
    if ok_map::<T>(obj) {
        return true;
    }
    let base: Map<String, Value> = required.iter().filter_map(|r| obj.get(*r).map(|v| (r.to_string(), v.clone()))).collect();
    // 必ず要る項目が読めないときは、ほかの項目を 1 つずつ確かめられない（どれも読めないように見える）ので、その項目の名前だけを伝える
    if !ok_map::<T>(&base) {
        for r in required.iter().filter(|r| base.contains_key(**r)) {
            let mut t = base.clone();
            t.shift_remove(*r);
            // 読めない項目を抜くと、「その項目がない」というエラーに変わる
            if T::deserialize(&Value::Object(t)).err().is_some_and(|e| e.to_string().contains(&format!("missing field `{r}`"))) {
                notes.push(tf!("{what} の {r}"));
            }
        }
        return false;
    }
    let bad: Vec<String> = obj
        .keys()
        .filter(|k| !required.contains(&k.as_str()) && k.as_str() != KEY)
        .filter(|k| {
            let mut t = base.clone();
            t.insert((*k).clone(), obj[k.as_str()].clone());
            !ok_map::<T>(&t)
        })
        .cloned()
        .collect();
    for k in bad {
        if let Some(v) = obj.remove(&k) {
            notes.push(tf!("{what} の {k}"));
            stash_field(obj, &k, v);
        }
    }
    ok_map::<T>(obj)
}

fn label(obj: &Map<String, Value>, kind: &str) -> String {
    match obj.get("id").and_then(Value::as_str) {
        Some(id) => format!("{kind} {id}"),
        None => kind.to_string(),
    }
}

fn clean_clip(c: &mut Map<String, Value>, notes: &mut Vec<String>) -> bool {
    let what = label(c, tr!("クリップ"));
    // キーフレーム: 知らない名前・読めない列
    if let Some(Value::Object(kf)) = c.get_mut("keyframes") {
        let bad: Vec<String> = kf.iter().filter(|(k, v)| crate::keyframe::Param::from_key(k).is_none() || !ok::<Vec<crate::keyframe::Keyframe>>(v)).map(|(k, _)| k.clone()).collect();
        let mut moved = Vec::new();
        for k in bad {
            if let Some(v) = kf.remove(&k) {
                moved.push((k, v));
            }
        }
        for (k, v) in moved {
            notes.push(tf!("{what} のキーフレーム {k}"));
            if let Some(m) = stash(c, "keyframes", || Value::Object(Map::new())).as_object_mut() {
                m.insert(k, v);
            }
        }
    }
    // エフェクト: 知らない種類・読めない値
    if let Some(Value::Array(fx)) = c.get_mut("effects") {
        let mut moved = Vec::new();
        let mut i = 0;
        let mut orig = 0;
        while i < fx.len() {
            if ok::<crate::effects::VideoEffect>(&fx[i]) {
                i += 1;
            } else {
                moved.push((orig, fx.remove(i)));
            }
            orig += 1;
        }
        // 退避したエフェクトのキーフレームも一緒に (値の名前が分かるものは読めるが、エフェクトがないと編集のときに消える)
        for id in moved.iter().filter_map(|(_, v)| v.get("id").and_then(Value::as_u64)) {
            let prefix = format!("fx{id}.");
            let keys: Vec<(String, Value)> = match c.get_mut("keyframes") {
                Some(Value::Object(kf)) => {
                    let names: Vec<String> = kf.keys().filter(|k| k.starts_with(&prefix)).cloned().collect();
                    names.into_iter().filter_map(|k| kf.remove(&k).map(|v| (k, v))).collect()
                }
                _ => Vec::new(),
            };
            if !keys.is_empty() {
                if let Some(m) = stash(c, "keyframes", || Value::Object(Map::new())).as_object_mut() {
                    m.extend(keys);
                }
            }
        }
        for (i, v) in moved {
            let kind = v.get("kind").and_then(Value::as_str).unwrap_or("?").to_string();
            notes.push(tf!("{what} のエフェクト {kind}"));
            stash_item(c, "effects", i, v);
        }
    }
    clean_fields::<Clip>(c, &["id", "source", "start", "source_in", "duration"], &what, notes)
}

/// 配列 `arr_key` の要素を `clean` で直し、直せない要素は `parent` の `_unknown.<arr_key>` に退避する
fn clean_items(parent: &mut Map<String, Value>, arr_key: &str, kind: &str, notes: &mut Vec<String>, clean: impl Fn(&mut Map<String, Value>, &mut Vec<String>) -> bool) {
    let Some(Value::Array(items)) = parent.get_mut(arr_key) else { return };
    let mut moved = Vec::new();
    let mut i = 0;
    let mut orig = 0;
    while i < items.len() {
        let good = match items[i].as_object_mut() {
            Some(o) => clean(o, notes),
            None => false,
        };
        if good {
            i += 1;
        } else {
            moved.push((orig, items.remove(i)));
        }
        orig += 1;
    }
    for (i, v) in moved {
        notes.push(match v.as_object() {
            Some(o) => tf!("{} (全体)", label(o, kind)),
            None => tf!("{kind} (全体)"),
        });
        stash_item(parent, arr_key, i, v);
    }
}

/// 読む前に、この版で読めない値を外して退避する。退避したものの説明を返す（空なら何もしていない）
pub fn quarantine(v: &mut Value) -> Vec<String> {
    let notes = clean(v);
    crate::nested::keep(v);
    notes
}

fn clean(v: &mut Value) -> Vec<String> {
    let mut notes = Vec::new();
    if ok::<Project>(v) {
        return notes;
    }
    let Some(p) = v.as_object_mut() else { return notes };
    if let Some(Value::Object(st)) = p.get_mut("settings") {
        clean_fields::<SequenceSettings>(st, &["width", "height", "frame_rate", "sample_rate"], tr!("プロジェクトの設定"), &mut notes);
    }
    let arr = if p.contains_key("timelines") { "timelines" } else { "sequences" };
    clean_items(p, arr, tr!("タイムライン"), &mut notes, |s, notes| {
        let what = label(s, tr!("タイムライン"));
        if let Some(Value::Object(st)) = s.get_mut("settings") {
            clean_fields::<SequenceSettings>(st, &["width", "height", "frame_rate", "sample_rate"], &tf!("{what} の設定"), notes);
        }
        clean_items(s, "tracks", tr!("トラック"), notes, |t, notes| {
            clean_items(t, "clips", tr!("クリップ"), notes, clean_clip);
            let what = label(t, tr!("トラック"));
            clean_fields::<Track>(t, &["id", "kind"], &what, notes)
        });
        clean_fields::<Sequence>(s, &["id", "name", "kind", "settings"], &what, notes)
    });
    clean_items(p, "animations", tr!("アニメーション"), &mut notes, |a, notes| {
        clean_items(a, "symbols", tr!("シンボル"), notes, |s, notes| {
            clean_items(s, "layers", tr!("レイヤー"), notes, |l, notes| {
                clean_items(l, "cels", tr!("絵"), notes, |c, notes| {
                    clean_items(c, "items", tr!("絵の中のもの"), notes, |i, notes| {
                        let what = label(i, tr!("絵の中のもの"));
                        clean_fields::<Item>(i, &["type", "points", "size", "d", "symbol", "text", "media_id"], &what, notes)
                    });
                    clean_fields::<Cel>(c, &["at"], tr!("絵"), notes)
                });
                let what = label(l, tr!("レイヤー"));
                clean_fields::<AnimLayer>(l, &["id"], &what, notes)
            });
            let what = label(s, tr!("シンボル"));
            clean_fields::<Symbol>(s, &["id", "length"], &what, notes)
        });
        let what = label(a, tr!("アニメーション"));
        clean_fields::<Animation>(a, &["id", "width", "height", "frame_rate", "root"], &what, notes)
    });
    clean_items(p, "media", tr!("素材"), &mut notes, |m, notes| {
        let what = label(m, tr!("素材"));
        clean_fields::<Media>(m, &["id", "path"], &what, notes)
    });
    clean_fields::<Project>(p, &["format", "schema_version", "settings"], tr!("プロジェクト"), &mut notes);
    notes
}

/// 退避している間に、同じ番号のエフェクトが足されていたら、退避した方の番号とそのキーフレームの名前を付け直す
fn renumber_effects(obj: &Map<String, Value>, u: &mut Map<String, Value>) {
    let id = |v: &Value| v.get("id").and_then(Value::as_u64);
    let mut used: Vec<u64> = obj.get("effects").and_then(Value::as_array).map(|a| a.iter().filter_map(id).collect()).unwrap_or_default();
    let Some(Value::Array(items)) = u.get_mut("effects") else { return };
    let mut next = used.iter().copied().chain(items.iter().filter_map(|it| id(it.get(1)?))).max().unwrap_or(0) + 1;
    let mut renamed = Vec::new();
    for e in items.iter_mut().filter_map(|it| it.get_mut(1)) {
        let Some(old) = id(e) else { continue };
        if used.contains(&old) {
            e["id"] = Value::from(next);
            renamed.push((format!("fx{old}."), format!("fx{next}.")));
            used.push(next);
            next += 1;
        } else {
            used.push(old);
        }
    }
    if let Some(Value::Object(kf)) = u.get_mut("keyframes") {
        for (from, to) in renamed {
            let names: Vec<String> = kf.keys().filter(|k| k.starts_with(&from)).cloned().collect();
            for k in names {
                if let Some(v) = kf.remove(&k) {
                    kf.insert(format!("{to}{}", &k[from.len()..]), v);
                }
            }
        }
    }
}

/// 保存の前に、退避した値を元の場所へ戻す（`_unknown` は消す）
pub fn restore(v: &mut Value) {
    match v {
        Value::Object(obj) => {
            if let Some(Value::Object(mut u)) = obj.remove(KEY) {
                // 要素ごと読めなかったときは、読めるエフェクト・クリップなども `fields` に入っている。先に戻してから、読めない要素を元の位置へ足す
                let fields = u.shift_remove("fields").map(|f| ("fields".to_string(), f));
                if let Some((_, Value::Object(f))) = &fields {
                    let mut at = obj.clone();
                    at.extend(f.iter().filter(|(k, _)| !obj.contains_key(*k)).map(|(k, v)| (k.clone(), v.clone())));
                    renumber_effects(&at, &mut u);
                } else {
                    renumber_effects(obj, &mut u);
                }
                // 小さな項目の中のものは、要素がそろってから最後に
                let nested = u.shift_remove("nested");
                for (kind, val) in fields.into_iter().chain(u) {
                    match (kind.as_str(), val) {
                        ("fields", Value::Object(f)) => {
                            for (k, x) in f {
                                obj.entry(k).or_insert(x);
                            }
                        }
                        ("keyframes", Value::Object(f)) => {
                            let kf = obj.entry("keyframes").or_insert_with(|| Value::Object(Map::new()));
                            if let Some(kf) = kf.as_object_mut() {
                                for (k, x) in f {
                                    kf.entry(k).or_insert(x);
                                }
                            }
                        }
                        (arr_key, Value::Array(items)) => {
                            let mut items: Vec<(usize, Value)> = items
                                .into_iter()
                                .filter_map(|it| match it {
                                    Value::Array(mut a) if a.len() == 2 => {
                                        let x = a.pop().unwrap();
                                        Some((a[0].as_u64().unwrap_or(u64::MAX) as usize, x))
                                    }
                                    _ => None,
                                })
                                .collect();
                            items.sort_by_key(|(i, _)| *i);
                            let arr = obj.entry(arr_key.to_string()).or_insert_with(|| Value::Array(Vec::new()));
                            if let Some(arr) = arr.as_array_mut() {
                                for (i, x) in items {
                                    let at = i.min(arr.len());
                                    arr.insert(at, x);
                                }
                            }
                        }
                        // 形の分からないものは、そのまま残す
                        (k, x) => {
                            let u = obj.entry(KEY).or_insert_with(|| Value::Object(Map::new()));
                            if let Some(u) = u.as_object_mut() {
                                u.insert(k.to_string(), x);
                            }
                        }
                    }
                }
                if let Some(Value::Array(items)) = nested {
                    crate::nested::put_back(obj, items);
                }
            }
            for (k, x) in obj.iter_mut() {
                if k != KEY {
                    restore(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(restore),
        _ => {}
    }
}

/// 要素の `_unknown` に退避した、読めないエフェクトの数（インスペクターの表示用）
pub fn stashed_effects(extra: &Map<String, Value>) -> usize {
    extra.get(KEY).and_then(|u| u.get("effects")).and_then(Value::as_array).map_or(0, Vec::len)
}

/// 開いたときの知らせ（`quarantine` の説明から。多いときは初めの 3 件だけ挙げる）
pub fn notice(notes: &[String]) -> String {
    let mut list = notes.iter().take(3).cloned().collect::<Vec<_>>().join(tr!("・"));
    if notes.len() > 3 {
        list.push_str(&tf!(" ほか {} 件", notes.len() - 3));
    }
    tf!("この版が知らない値があります (新しい版で作ったプロジェクト)。この版では使えませんが、保存すると残ります: {list}")
}

//! 要素の中の小さな項目（色補正・変形・エフェクト・キーフレームなど）に、新しい版が足した知らない項目を残す
//! （docs/PROJECT_FORMAT.md の規則 4）。
//!
//! クリップ・トラックなどの大きな要素は、知らない項目を `extra` に持つ。中の小さな構造体には `extra` がなく、読むと知らない項目が
//! 消えるので、開くとき（`keep`）に型の項目の一覧と比べて拾い、一番近い大きな要素の `_unknown.nested` に退避する。保存のとき（`put_back`）に
//! 元の場所へ戻す（その場所がなくなっていれば捨てる）。
//!
//! 退避の形: `[[場所, 項目の名前, 値], ...]`。場所は大きな要素からの道順で、項目の名前（文字）か、並びの要素
//! （`{"id": …}`・`{"time": …}`、どちらもなければ `{"i": 番号, "n": 並びの長さ}`）

use crate::project::{Project, TextStyle};
use serde::Deserialize;
use serde::de::value::BorrowedStrDeserializer;
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, SeqAccess, Visitor};
use serde::forward_to_deserialize_any;
use serde_json::{Error, Map, Value, json};
use std::cell::RefCell;

#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Index(usize),
}

/// 見つけたもの: (その項目を持つ要素の場所, 項目の名前)
type Found = Vec<(Vec<Seg>, String)>;

/// `Value` を読みながら、構造体の項目の一覧にない名前を `found` に書き留める
struct Tracer<'a, 'de> {
    v: &'de Value,
    path: &'a RefCell<Vec<Seg>>,
    found: &'a RefCell<Found>,
}

impl<'a, 'de> Tracer<'a, 'de> {
    /// 中の要素を読む
    fn child<S: DeserializeSeed<'de>>(&self, seg: Seg, v: &'de Value, seed: S) -> Result<S::Value, Error> {
        self.path.borrow_mut().push(seg);
        let r = seed.deserialize(Tracer { v, path: self.path, found: self.found });
        self.path.borrow_mut().pop();
        r
    }
}

struct Items<'a, 'de> {
    t: Tracer<'a, 'de>,
    items: std::iter::Enumerate<std::slice::Iter<'de, Value>>,
}

impl<'de> SeqAccess<'de> for Items<'_, 'de> {
    type Error = Error;
    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, Error> {
        match self.items.next() {
            Some((i, v)) => self.t.child(Seg::Index(i), v, seed).map(Some),
            None => Ok(None),
        }
    }
}

struct Fields<'a, 'de> {
    t: Tracer<'a, 'de>,
    items: serde_json::map::Iter<'de>,
    value: Option<(&'de String, &'de Value)>,
}

impl<'de> MapAccess<'de> for Fields<'_, 'de> {
    type Error = Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Error> {
        self.value = self.items.next();
        match self.value {
            Some((k, _)) => seed.deserialize(BorrowedStrDeserializer::new(k)).map(Some),
            None => Ok(None),
        }
    }
    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        let (k, v) = self.value.take().ok_or_else(|| Error::custom(tr!("値がありません")))?;
        self.t.child(Seg::Key(k.clone()), v, seed)
    }
}

impl<'de> Deserializer<'de> for Tracer<'_, 'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Array(a) => visitor.visit_seq(Items { t: self, items: a.iter().enumerate() }),
            Value::Object(m) => visitor.visit_map(Fields { t: self, items: m.iter(), value: None }),
            v => v.deserialize_any(visitor),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(self, _name: &'static str, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        if let Value::Object(m) = self.v {
            for k in m.keys().filter(|k| !fields.contains(&k.as_str())) {
                self.found.borrow_mut().push((self.path.borrow().clone(), k.clone()));
            }
        }
        self.deserialize_any(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(self, name: &'static str, variants: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        self.v.deserialize_enum(name, variants, visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier
    }
}

/// `v` を `T` として読み、知らない項目を挙げる（読めなければ空）
fn unknown_keys<'de, T: Deserialize<'de>>(v: &'de Value) -> Found {
    let (path, found) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
    match T::deserialize(Tracer { v, path: &path, found: &found }) {
        Ok(_) => found.into_inner(),
        Err(_) => Vec::new(),
    }
}

fn step<'a>(v: &'a Value, seg: &Seg) -> Option<&'a Value> {
    match seg {
        Seg::Key(k) => v.get(k),
        Seg::Index(i) => v.get(i),
    }
}

/// 型の一覧だけでは分からない所: `type` で形が変わるクリップの中身と、自前で読むエフェクト
fn by_hand(p: &Value, out: &mut Found) {
    let key = |s: &str| Seg::Key(s.to_string());
    let tl_key = if p.get("timelines").is_some() { "timelines" } else { "sequences" };
    let items = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    for si in 0..items(p, tl_key) {
        let s = &p[tl_key][si];
        for ti in 0..items(s, "tracks") {
            let t = &s["tracks"][ti];
            for ci in 0..items(t, "clips") {
                let c = &t["clips"][ci];
                let base = vec![key(tl_key), Seg::Index(si), key("tracks"), Seg::Index(ti), key("clips"), Seg::Index(ci)];
                let mut check = |rel: Vec<Seg>, o: Option<&Map<String, Value>>, known: &[&str]| {
                    for k in o.into_iter().flat_map(|o| o.keys()).filter(|k| !known.contains(&k.as_str())) {
                        out.push((base.iter().cloned().chain(rel.iter().cloned()).collect(), k.clone()));
                    }
                };
                if let Some(src) = c.get("source").and_then(Value::as_object) {
                    let known: &[&str] = match src.get("type").and_then(Value::as_str) {
                        Some("media") => &["type", "media_id", "stream_index"],
                        Some("text") => &["type", "text", "style"],
                        Some("animation") => &["type", "animation_id", "play", "snap_frames"],
                        _ => &["type", "timeline_id", "sequence_id", "angle_id", "audio_mode"],
                    };
                    check(vec![key("source")], Some(src), known);
                }
                for i in 0..items(c, "effects") {
                    // 自作の文字の出し方・消し方は、`text_show` だけの項目（ほかの種類では読まないので、知らない項目として残す）
                    let own = if c["effects"][i]["kind"] == "text_show" { crate::effects::OWN_KEYS } else { [""; 2] };
                    check(vec![key("effects"), Seg::Index(i)], c["effects"][i].as_object(), &["kind", "id", "off", "values", own[0], own[1]]);
                }
                if let Some(st) = c.get("source").and_then(|s| s.get("style")) {
                    for (rel, k) in unknown_keys::<TextStyle>(st) {
                        out.push((base.iter().cloned().chain([key("source"), key("style")]).chain(rel).collect(), k));
                    }
                }
            }
        }
    }
}

/// 知らない項目を持てる（`extra` のある）一番近い要素までの、道順の長さ
fn holder(path: &[Seg]) -> usize {
    let is = |i: usize, names: &[&str]| matches!(path.get(i), Some(Seg::Key(k)) if names.contains(&k.as_str()));
    let at = |i: usize| matches!(path.get(i), Some(Seg::Index(_)));
    if is(0, &["settings"]) {
        1
    } else if is(0, &["media", "transcripts"]) && at(1) {
        2
    } else if is(0, &["timelines", "sequences"]) && at(1) {
        if is(2, &["settings"]) {
            3
        } else if is(2, &["tracks"]) && at(3) {
            if is(4, &["clips"]) && at(5) { 6 } else { 4 }
        } else {
            2
        }
    } else if is(0, &["animations"]) && at(1) {
        // アニメーション → シンボル → レイヤー → 絵 → 絵の中のもの。どれも `extra` を持つ
        let deep = ["symbols", "layers", "cels", "items"];
        2 + 2 * (0..deep.len()).take_while(|k| is(2 + 2 * k, &deep[*k..=*k]) && at(3 + 2 * k)).count()
    } else {
        0
    }
}

/// 読めるようになったプロジェクトの、小さな項目の中の知らない項目を退避する
pub fn keep(v: &mut Value) {
    let mut found = unknown_keys::<Project>(v);
    by_hand(v, &mut found);
    for (path, name) in found {
        let n = holder(&path);
        // 場所の道順を、並びの番号でなく id・時刻で（編集で順が変わっても戻せるように）
        let Some(top) = path[..n].iter().try_fold(&*v, step) else { continue };
        let mut at = top;
        let mut rel = Vec::new();
        for s in &path[n..] {
            let Some(next) = step(at, s) else { break };
            rel.push(match s {
                Seg::Key(k) => json!(k),
                Seg::Index(i) => match (next.get("id"), next.get("time")) {
                    // 同じ id が並ぶとき (同じプラグインを 2 つ掛けたときなど) は、その id の何番目かも
                    (Some(id), _) => match at.as_array().map_or(0, |a| a[..*i].iter().filter(|e| e.get("id") == Some(id)).count()) {
                        0 => json!({ "id": id }),
                        k => json!({ "id": id, "k": k }),
                    },
                    (_, Some(t)) => json!({ "time": t }),
                    _ => json!({ "i": i, "n": at.as_array().map_or(0, Vec::len) }),
                },
            });
            at = next;
        }
        let Some(x) = at.get(&name).cloned() else { continue };
        let mut top = &mut *v;
        for s in &path[..n] {
            top = match s {
                Seg::Key(k) => &mut top[k.as_str()],
                Seg::Index(i) => &mut top[*i],
            };
        }
        if let Some(o) = top.as_object_mut() {
            if let Some(a) = crate::unknown::stash(o, "nested", || Value::Array(Vec::new())).as_array_mut() {
                a.push(json!([rel, name, x]));
            }
        }
    }
}

fn same_time(a: &Value, b: &Value) -> bool {
    let r = |v: &Value| crate::Rational::deserialize(v).ok();
    a == b || r(a).is_some_and(|x| Some(x) == r(b))
}

/// 退避した項目を `obj`（退避していた要素）の中の元の場所へ戻す
pub fn put_back(obj: &mut Map<String, Value>, items: Vec<Value>) {
    for it in items {
        let Value::Array(it) = it else { continue };
        let [Value::Array(rel), Value::String(name), x] = &it[..] else { continue };
        let Some((Value::String(first), rest)) = rel.split_first() else { continue };
        let mut at = obj.get_mut(first);
        for s in rest {
            at = at.and_then(|v| match (s, v) {
                (Value::String(k), Value::Object(o)) => o.get_mut(k),
                (Value::Object(w), Value::Array(a)) => {
                    let len = a.len();
                    if let Some(id) = w.get("id") {
                        let k = w.get("k").and_then(Value::as_u64).unwrap_or(0) as usize;
                        a.iter_mut().filter(|e| e.get("id") == Some(id)).nth(k)
                    } else if let Some(t) = w.get("time") {
                        a.iter_mut().find(|e| e.get("time").is_some_and(|x| same_time(x, t)))
                    } else if w.get("n").and_then(Value::as_u64) == Some(len as u64) {
                        w.get("i").and_then(Value::as_u64).and_then(|i| a.get_mut(i as usize))
                    } else {
                        None
                    }
                }
                _ => None,
            });
        }
        if let Some(Value::Object(o)) = at {
            o.entry(name.clone()).or_insert_with(|| x.clone());
        }
    }
}

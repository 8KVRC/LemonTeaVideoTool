//! アニメーションの編集コマンド（`Command` の `*_animation`・`*_symbol`・`*_layer`・`*_cel`・`edit_items`）の中身

use super::*;
use crate::command::{Command, CommandError, Outcome};
use crate::project::{ClipSource, Project};

type CResult<T> = Result<T, CommandError>;

/// 絵の中のもの 1 つ: `id` か、番号（0 が一番下）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum ItemRef {
    Index(usize),
    Id(String),
}

fn nf(what: &str, id: &str) -> CommandError {
    CommandError::NotFound(format!("{what} {id}"))
}

fn bad(s: String) -> CommandError {
    CommandError::Invalid(s)
}

/// 使っていない `sy1`・`la1` のような名前
fn new_id<'a>(prefix: &str, used: impl Iterator<Item = &'a str> + Clone) -> String {
    (1..).map(|n| format!("{prefix}{n}")).find(|id| !used.clone().any(|u| u == id)).unwrap_or_default()
}

impl ItemRef {
    fn find(&self, items: &[Item]) -> CResult<usize> {
        match self {
            ItemRef::Index(i) if *i < items.len() => Ok(*i),
            ItemRef::Index(i) => Err(bad(tf!("この絵には {} 個しか置いていません (番号 {i})", items.len()))),
            ItemRef::Id(id) => items.iter().position(|x| x.id.as_deref() == Some(id)).ok_or_else(|| nf("item", id)),
        }
    }
}

/// `patch` の項目を重ねる（null は消す。項目を持つものは、その中の書いたものだけを重ねる）
fn merge(to: &mut Value, patch: &Value) {
    match (to, patch) {
        (Value::Object(o), Value::Object(p)) => {
            for (k, v) in p {
                match o.get_mut(k) {
                    _ if v.is_null() => drop(o.shift_remove(k)),
                    Some(x) => merge(x, v),
                    None => drop(o.insert(k.clone(), v.clone())),
                }
            }
        }
        (to, p) => *to = p.clone(),
    }
}

fn read_item(v: Value) -> CResult<Item> {
    serde_json::from_value(v).map_err(|e| bad(tf!("置くものを読めません: {e}")))
}

/// `Command::EditItems` の中身。番号は、どれも変える前の並びのもの
fn edit_items(items: &mut Vec<Item>, set: &[Map<String, Value>], remove: &[ItemRef], below: Option<&ItemRef>) -> CResult<()> {
    let mut gone = remove.iter().map(|r| r.find(items)).collect::<CResult<Vec<_>>>()?;
    let at = below.map(|b| b.find(items)).transpose()?.unwrap_or(items.len());
    let mut fresh = Vec::new();
    for p in set {
        let mut p = p.clone();
        let own = match (p.shift_remove("index"), p.get("id").and_then(Value::as_str)) {
            (Some(i), _) => Some(ItemRef::Index(i.as_u64().ok_or_else(|| bad(tr!("index は 0 からの番号です").into()))? as usize).find(items)?),
            (None, Some(id)) => items.iter().position(|x| x.id.as_deref() == Some(id)),
            (None, None) => None,
        };
        let p = Value::Object(p);
        let Some(k) = own else {
            fresh.push(read_item(p)?);
            continue;
        };
        // 種類を変えるときは、前の種類の項目を残さない
        let mut v = serde_json::to_value(&items[k]).map_err(|e| bad(e.to_string()))?;
        if p.get("type").is_some_and(|t| v.get("type") != Some(t)) {
            v = Value::Object(Map::new());
        }
        merge(&mut v, &p);
        items[k] = read_item(v)?;
    }
    gone.sort_unstable();
    gone.dedup();
    let at = at - gone.iter().filter(|g| **g < at).count();
    for g in gone.into_iter().rev() {
        items.remove(g);
    }
    items.splice(at..at, fresh);
    Ok(())
}

fn animation<'a>(p: &'a mut Project, id: &str) -> CResult<&'a mut Animation> {
    p.animations.iter_mut().find(|a| a.id == id).ok_or_else(|| nf("animation", id))
}

/// シンボル `id`（省略はステージ）
fn symbol<'a>(a: &'a mut Animation, id: Option<&str>) -> CResult<&'a mut Symbol> {
    let id = id.unwrap_or(&a.root).to_string();
    a.symbols.iter_mut().find(|s| s.id == id).ok_or_else(|| nf("symbol", &id))
}

fn layer<'a>(a: &'a mut Animation, sym: Option<&str>, id: &str) -> CResult<&'a mut AnimLayer> {
    symbol(a, sym)?.layers.iter_mut().find(|l| l.id == id).ok_or_else(|| nf("layer", id))
}

/// 同期する相手の `timeline_id` があるか（空は、同期しない）
fn known_timeline(p: &Project, id: &Option<String>) -> CResult<()> {
    match id.as_ref().filter(|t| !t.is_empty() && p.sequence(t).is_none()) {
        Some(t) => Err(nf("timeline", t)),
        None => Ok(()),
    }
}

/// 値があれば入れる
fn put<T: Clone>(to: &mut T, v: &Option<T>) {
    if let Some(v) = v {
        *to = v.clone();
    }
}

/// 画像の素材 `media_id` を使っているアニメーション
pub(crate) fn uses_media<'a>(p: &'a Project, media_id: &str) -> Option<&'a Animation> {
    p.animations.iter().find(|a| a.media_ids().contains(&media_id))
}

/// アニメーションのコマンドを当てる。変えたアニメーションの値が正しくなければ断る
pub(crate) fn apply(p: &mut Project, cmd: &Command, out: &mut Outcome) -> CResult<()> {
    let id = match cmd {
        Command::CreateAnimation { name, kind, width, height, frame_rate, length, root, symbols, timeline_id } => {
            let kind = kind.unwrap_or_default();
            known_timeline(p, timeline_id)?;
            let mut symbols = symbols.clone();
            if symbols.is_empty() {
                let l = AnimLayer { cels: vec![Cel::default()], ..AnimLayer::new("la1", tr!("レイヤー 1")) };
                symbols.push(Symbol::new("sy1", tr!("ステージ"), length.unwrap_or(Animation::DEFAULT_LENGTH), vec![l]));
            }
            let mut a = Animation {
                id: p.alloc_id("an"),
                name: name.clone(),
                kind,
                width: width.unwrap_or(Animation::DEFAULT_SIZE.0),
                height: height.unwrap_or(Animation::DEFAULT_SIZE.1),
                frame_rate: frame_rate.unwrap_or_else(Animation::default_rate),
                timeline_id: timeline_id.clone().filter(|_| kind.is_plain()),
                root: root.clone().unwrap_or_else(|| symbols[0].id.clone()),
                symbols,
                extra: Map::new(),
            };
            if kind.is_plain() && a.timeline_id.is_none() {
                a.timeline_id = Some(sync::partner(&p.sequences, &a));
            }
            out.created.push(a.id.clone());
            p.animations.push(a);
            out.created[0].clone()
        }
        Command::SetAnimation { animation_id, name, kind, width, height, frame_rate, root, timeline_id } => {
            known_timeline(p, timeline_id)?;
            if kind.is_some_and(|k| k != AnimationKind::Transition) {
                if let Some(s) = p.transition_users(animation_id).first() {
                    return Err(bad(tf!("「{}」のトランジションに使われているため、種類を変えられません", s.name)));
                }
            }
            if kind.is_some_and(|k| !k.is_text()) {
                if let Some(s) = p.text_users(animation_id).first() {
                    return Err(bad(tf!("「{}」の文字に使われているため、種類を変えられません", s.name)));
                }
            }
            let a = animation(p, animation_id)?;
            put(&mut a.name, name);
            put(&mut a.kind, kind);
            put(&mut a.width, width);
            put(&mut a.height, height);
            put(&mut a.frame_rate, frame_rate);
            put(&mut a.root, root);
            match timeline_id {
                Some(t) => a.timeline_id = Some(t.clone()),
                // 広さかフレームレートを自分で決めたら、同期をやめる
                None if width.is_some() || height.is_some() || frame_rate.is_some() => a.timeline_id = Some(String::new()),
                None => {}
            }
            // 自作のトランジションなどにすると、なくなる。ふつうのアニメーションに戻すと、作ったときと同じ決め方で
            let list = &p.sequences;
            if let Some(a) = p.animations.iter_mut().find(|a| a.id == *animation_id) {
                a.timeline_id = a.kind.is_plain().then(|| a.timeline_id.take().unwrap_or_else(|| sync::partner(list, a)));
            }
            animation_id.clone()
        }
        Command::DuplicateAnimation { animation_id, name } => {
            let mut a = animation(p, animation_id)?.clone();
            a.id = p.alloc_id("an");
            a.name = name.clone();
            let at = p.animations.iter().position(|x| x.id == *animation_id).map_or(p.animations.len(), |i| i + 1);
            out.created.push(a.id.clone());
            p.animations.insert(at, a);
            return Ok(());
        }
        Command::RemoveAnimation { animation_id } => {
            let i = p.animations.iter().position(|a| a.id == *animation_id).ok_or_else(|| nf("animation", animation_id))?;
            let used = |c: &crate::project::Clip| matches!(&c.source, ClipSource::Animation { animation_id: a, .. } if a == animation_id);
            if let Some(s) = p.sequences.iter().find(|s| s.tracks.iter().flat_map(|t| &t.clips).any(used)) {
                return Err(bad(tf!("「{}」に置かれているため削除できません", s.name)));
            }
            if let Some(s) = p.transition_users(animation_id).first() {
                return Err(bad(tf!("「{}」のトランジションに使われているため削除できません", s.name)));
            }
            if let Some(s) = p.text_users(animation_id).first() {
                return Err(bad(tf!("「{}」の文字に使われているため削除できません", s.name)));
            }
            p.animations.remove(i);
            return Ok(());
        }
        Command::SetSymbol { animation_id, symbol_id, name, length, layers } => {
            let a = animation(p, animation_id)?;
            let id = symbol_id.clone().unwrap_or_else(|| new_id("sy", a.symbols.iter().map(|s| s.id.as_str())));
            let s = match a.symbols.iter().position(|s| s.id == id) {
                Some(i) => &mut a.symbols[i],
                None => {
                    out.created.push(id.clone());
                    a.symbols.push(Symbol::new(id.clone(), id, 1, Vec::new()));
                    a.symbols.last_mut().expect("今足したもの")
                }
            };
            put(&mut s.name, name);
            put(&mut s.length, length);
            put(&mut s.layers, layers);
            animation_id.clone()
        }
        Command::RemoveSymbol { animation_id, symbol_id } => {
            let a = animation(p, animation_id)?;
            let i = a.symbols.iter().position(|s| s.id == *symbol_id).ok_or_else(|| nf("symbol", symbol_id))?;
            if a.root == *symbol_id {
                return Err(bad(tr!("ステージは削除できません").into()));
            }
            if let Some(u) = a.users_of(symbol_id).first() {
                return Err(bad(tf!("「{}」に置かれているため削除できません", u.name)));
            }
            a.symbols.remove(i);
            animation_id.clone()
        }
        Command::SetLayer { animation_id, symbol_id, layer_id, name, cels, opacity, blend, mask, mask_invert, hidden, locked, below } => {
            let s = symbol(animation(p, animation_id)?, symbol_id.as_deref())?;
            let id = layer_id.clone().unwrap_or_else(|| new_id("la", s.layers.iter().map(|l| l.id.as_str())));
            let at = match s.layers.iter().position(|l| l.id == id) {
                Some(i) => i,
                None => {
                    out.created.push(id.clone());
                    s.layers.push(AnimLayer::new(id.clone(), id.clone()));
                    s.layers.len() - 1
                }
            };
            let l = &mut s.layers[at];
            put(&mut l.name, name);
            put(&mut l.cels, cels);
            put(&mut l.opacity, opacity);
            put(&mut l.blend, blend);
            if let Some(m) = mask {
                l.mask = Some(m.clone()).filter(|m| !m.is_empty());
            }
            put(&mut l.mask_invert, mask_invert);
            put(&mut l.hidden, hidden);
            put(&mut l.locked, locked);
            if let Some(b) = below.as_ref().filter(|b| **b != id) {
                let l = s.layers.remove(at);
                let to = if b.is_empty() { s.layers.len() } else { s.layers.iter().position(|x| x.id == *b).ok_or_else(|| nf("layer", b))? };
                s.layers.insert(to, l);
            }
            animation_id.clone()
        }
        Command::RemoveLayer { animation_id, symbol_id, layer_id } => {
            let s = symbol(animation(p, animation_id)?, symbol_id.as_deref())?;
            let i = s.layers.iter().position(|l| l.id == *layer_id).ok_or_else(|| nf("layer", layer_id))?;
            s.layers.remove(i);
            for l in s.layers.iter_mut().filter(|l| l.mask.as_ref() == Some(layer_id)) {
                (l.mask, l.mask_invert) = (None, false);
            }
            animation_id.clone()
        }
        Command::SetCel { animation_id, symbol_id, layer_id, at, items, tween } => {
            let l = layer(animation(p, animation_id)?, symbol_id.as_deref(), layer_id)?;
            let i = match l.cels.binary_search_by_key(at, |c| c.at) {
                Ok(i) => i,
                Err(i) => {
                    l.cels.insert(i, Cel::new(*at, Vec::new()));
                    i
                }
            };
            put(&mut l.cels[i].items, items);
            put(&mut l.cels[i].tween, tween);
            animation_id.clone()
        }
        Command::RemoveCel { animation_id, symbol_id, layer_id, at } => {
            let l = layer(animation(p, animation_id)?, symbol_id.as_deref(), layer_id)?;
            let i = l.cels.iter().position(|c| c.at == *at).ok_or_else(|| nf("cel", &at.to_string()))?;
            l.cels.remove(i);
            animation_id.clone()
        }
        Command::EditItems { animation_id, symbol_id, layer_id, at, set, remove, below } => {
            let l = layer(animation(p, animation_id)?, symbol_id.as_deref(), layer_id)?;
            let i = l.cel_at(*at as f64).ok_or_else(|| bad(tf!("レイヤー {layer_id} のフレーム {at} には、まだ絵がありません (set_cel で作れます)")))?;
            edit_items(l.cels[i].items.edit(), set, remove, below.as_ref())?;
            animation_id.clone()
        }
        Command::SetClipAnimation { timeline_id, clip_id, animation_id, play, snap_frames } => {
            if let Some(a) = animation_id.as_ref().filter(|a| p.animation(a).is_none()) {
                return Err(nf("animation", a));
            }
            let s = p.sequence_mut(timeline_id).ok_or_else(|| nf("timeline", timeline_id))?;
            let c = s.tracks.iter_mut().flat_map(|t| &mut t.clips).find(|c| c.id == *clip_id).ok_or_else(|| nf("clip", clip_id))?;
            let ClipSource::Animation { animation_id: a, play: pl, snap_frames: sn } = &mut c.source else {
                return Err(bad(tf!("クリップ {clip_id} はアニメーションではありません")));
            };
            put(a, animation_id);
            put(pl, play);
            put(sn, snap_frames);
            return Ok(());
        }
        _ => return Ok(()),
    };
    if matches!(cmd, Command::CreateAnimation { .. } | Command::SetAnimation { .. }) {
        sync::follow(p, &id, crate::command::LayoutAdjust::Fit, None, true);
    }
    let a = animation(p, &id)?;
    a.check().map_err(bad)?;
    let media: Vec<String> = a.media_ids().iter().map(|m| m.to_string()).collect();
    match media.iter().find(|m| p.media(m).is_none()) {
        Some(m) => Err(nf("media", m)),
        None => Ok(()),
    }
}

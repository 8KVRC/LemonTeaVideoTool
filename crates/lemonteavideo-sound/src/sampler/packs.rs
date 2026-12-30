//! XML で書いた音色: DecentSampler（`.dspreset`、ZIP にまとめた `.dslibrary`）と、multisample（`.multisample`。中身は ZIP）。
//! 画面の飾り・リバーブなどのエフェクトは読まない（エフェクトは、トラックの方で足す）

use super::files::{Loaded, Place, Zip};
use super::{By, Curve, Env, FilterKind, From, Inst, LoopMode, Mod, Preset, Sample, To, Trigger, Zone};
use crate::Result;
use lemonteavideo_song::theory::parse_note;
use roxmltree::Node;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

fn bad() -> String {
    tr!("音色のファイルが壊れているか、違う形式です").into()
}

fn stem(p: &str) -> String {
    Path::new(p).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// ZIP の中の、プリセットのファイル（名前の順）
fn inside(z: &Zip) -> Vec<String> {
    let mut v: Vec<String> = z.names().filter(|n| { let n = n.to_lowercase(); n.ends_with(".dspreset") && !n.starts_with("__macosx/") }).map(String::from).collect();
    v.sort();
    v
}

pub fn presets(path: &Path) -> Result<Vec<Preset>> {
    let one = |i: usize, name: String| Preset { bank: 0, program: i as u16, name, drums: false };
    let z = match super::ext(path).as_str() {
        "dslibrary" => Zip::index(path)?,
        _ => return Ok(vec![one(0, stem(&path.to_string_lossy()))]),
    };
    let v: Vec<Preset> = inside(&z).iter().enumerate().map(|(i, n)| one(i, stem(n))).collect();
    if v.is_empty() { Err(bad()) } else { Ok(v) }
}

pub fn load(path: &Path, program: u16) -> Result<Arc<Inst>> {
    let name = stem(&path.to_string_lossy());
    match super::ext(path).as_str() {
        "dspreset" => {
            let b = std::fs::read(path).map_err(|e| tf!("{} を開けません: {e}", path.display()))?;
            decent(&name, &lemonteavideo_song::midi::text(&b), &Place::Folder(path.parent().unwrap_or(Path::new("")).to_path_buf()), "")
        }
        "dslibrary" => {
            let z = Zip::open(path)?;
            let list = inside(&z);
            let p = list.get(program as usize).or(list.first()).ok_or_else(bad)?.clone();
            let text = lemonteavideo_song::midi::text(&z.read(&p)?);
            let folder = p.rfind('/').map_or("", |i| &p[..=i]).to_string();
            decent(&stem(&p), &text, &Place::Zip(z), &folder)
        }
        _ => {
            let z = Zip::open(path)?;
            let text = lemonteavideo_song::midi::text(&z.read("multisample.xml")?);
            multi(&name, &text, &Place::Zip(z))
        }
    }
}

fn finish(name: &str, zones: Vec<Zone>, why: Option<String>) -> Result<Arc<Inst>> {
    if zones.is_empty() {
        return Err(why.unwrap_or_else(|| tr!("音の出る音色が入っていません").into()));
    }
    Ok(Arc::new(Inst::new(name, zones)))
}

fn number(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

/// 音の強さと、音量の関係（`track` は、強さで変わる割合。`square` なら 2 乗、違えばまっすぐ）
fn by_velocity(track: f32, square: bool) -> Arc<[f32; 128]> {
    let t = track.clamp(0.0, 1.0);
    Arc::new(std::array::from_fn(|v| {
        let x = v as f32 / 127.0;
        1.0 - t * (1.0 - if square { x * x } else { x })
    }))
}

/// 音量・左右・表情のつまみ
fn usual() -> Vec<Mod> {
    let m = |cc: u8, to: To, amount: f32, curve: Curve, flip: bool, both: bool| Mod { from: From::Cc(cc), curve, flip, both, by: By::ONE, to, amount };
    vec![m(7, To::Attenuation, 96.0, Curve::Concave, true, false), m(11, To::Attenuation, 96.0, Curve::Concave, true, false), m(10, To::Pan, 1.0, Curve::Linear, false, true)]
}

// ---------------------------------------------------------------------------
// DecentSampler
// ---------------------------------------------------------------------------

/// 画面のつまみなどが決めている値: (種類の名前, 値, 相手)
struct Set {
    what: String,
    value: f32,
    level: Level,
}

enum Level {
    All,
    Group(usize),
    Tag(String),
}

/// 音量: 「0.5」（倍率）か「-6dB」
fn volume(s: &str) -> Option<f32> {
    let t = s.trim();
    match t.strip_suffix("dB").or_else(|| t.strip_suffix("db")) {
        Some(d) => number(d).map(|d| 10f32.powf(d / 20.0)),
        None => number(t).map(|v| v.max(0.0)),
    }
}

fn note(s: &str) -> Option<i32> {
    s.trim().parse::<i32>().ok().or_else(|| parse_note(s).map(i32::from))
}

/// つまみの値 → 相手の値（`translation` の決まりで）
fn translate(b: &Node, v: f32, lo: f32, hi: f32) -> Option<f32> {
    let num = |k: &str| b.attribute(k).and_then(number);
    match b.attribute("translation").unwrap_or("linear") {
        // 真偽で書くこともある（選んだ組だけを鳴らす、など）
        "fixed_value" => match b.attribute("translationValue").map(str::trim) {
            Some("true") => Some(1.0),
            Some("false") => Some(0.0),
            _ => num("translationValue"),
        },
        "table" => {
            let t: Vec<(f32, f32)> = b.attribute("translationTable")?.split(';').filter_map(|p| p.split_once(',')).filter_map(|(a, b)| Some((number(a)?, number(b)?))).collect();
            let i = t.iter().position(|p| p.0 >= v).unwrap_or(t.len());
            Some(match (i.checked_sub(1).and_then(|k| t.get(k)), t.get(i)) {
                (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (v - a.0) / (b.0 - a.0).max(1e-9),
                (a, b) => a.or(b)?.1,
            })
        }
        _ => {
            let x = if b.attribute("translationReversed") == Some("true") { lo + hi - v } else { v };
            Some(match (num("translationOutputMin"), num("translationOutputMax")) {
                (Some(a), Some(c)) => a + (c - a) * (x - lo) / (hi - lo).max(1e-9),
                _ => x * num("factor").unwrap_or(1.0),
            })
        }
    }
}

fn binding(b: &Node, value: f32) -> Option<Set> {
    let level = match b.attribute("level")? {
        "instrument" => Level::All,
        "group" => Level::Group(b.attribute("position").or(b.attribute("groupIndex"))?.trim().parse().ok()?),
        "tag" => Level::Tag(b.attribute("identifier")?.trim().to_string()),
        _ => return None,
    };
    Some(Set { what: b.attribute("parameter")?.to_string(), value, level })
}

fn tags(n: Option<&str>) -> Vec<String> {
    n.unwrap_or("").split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

/// `folder` は、`place` の中での、プリセットのあるフォルダ
fn decent(name: &str, text: &str, place: &Place, folder: &str) -> Result<Arc<Inst>> {
    let doc = roxmltree::Document::parse(text).map_err(|_| bad())?;
    let root = doc.root_element();
    if !root.has_tag_name("DecentSampler") {
        return Err(bad());
    }
    let child = |n: Node<'_, '_>, t: &str| n.children().find(|c| c.has_tag_name(t)).map(|c| c.id());
    let node = |id| doc.get_node(id);
    let groups = child(root, "groups").and_then(node).ok_or_else(bad)?;
    let list: Vec<Node> = groups.children().filter(|g| g.has_tag_name("group")).collect();
    let file = |s: &Node| s.attribute("path").map(|p| format!("{folder}{}", p.trim()));
    let names: Vec<String> = list.iter().flat_map(|g| g.children().filter(|s| s.has_tag_name("sample"))).filter_map(|s| file(&s)).collect();
    if names.is_empty() {
        return Err(tr!("音の出る音色が入っていません").into());
    }
    let (sounds, why) = place.load(&names)?;
    // 画面のつまみは、はじめの値で相手を決めている（グループごとの音量など）
    let mut sets: Vec<Set> = Vec::new();
    for c in child(root, "ui").and_then(node).iter().flat_map(|u| u.descendants()) {
        let Some(v) = c.attribute("value").and_then(number) else { continue };
        let (lo, hi) = (c.attribute("minValue").and_then(number).unwrap_or(0.0), c.attribute("maxValue").and_then(number).unwrap_or(1.0));
        if c.has_tag_name("menu") {
            // 選んでいる項目（1 から）の分だけ
            let o = c.children().filter(|o| o.has_tag_name("option")).nth((v as usize).saturating_sub(1));
            sets.extend(o.iter().flat_map(|o| o.children()).filter(|b| b.has_tag_name("binding")).filter_map(|b| binding(&b, translate(&b, 1.0, 0.0, 1.0)?)));
        } else {
            sets.extend(c.children().filter(|b| b.has_tag_name("binding")).filter_map(|b| binding(&b, translate(&b, v, lo, hi)?)));
        }
    }
    // コントロールで、グループの音量を動かすもの
    let mut hands: Vec<(u8, bool, Set)> = Vec::new();
    for c in child(root, "midi").and_then(node).iter().flat_map(|m| m.children()).filter(|c| c.has_tag_name("cc")) {
        let Some(n) = c.attribute("number").and_then(|n| n.trim().parse::<u8>().ok()).filter(|n| *n < 128) else { continue };
        for b in c.children().filter(|b| b.has_tag_name("binding") && b.attribute("parameter") == Some("AMP_VOLUME")) {
            let end = |v: f32| translate(&b, v, 0.0, 1.0);
            if let (Some(a), Some(z)) = (end(0.0), end(1.0)) {
                // 下が 0 のもの（重ねた音の入れ替え）だけ。逆向きも
                let (top, flip) = if a <= 1e-4 { (z, false) } else { (a, true) };
                if a.min(z) <= 1e-4 && top > 0.0 {
                    hands.extend(binding(&b, top).map(|s| (n, flip, s)));
                }
            }
        }
    }
    let filter = |n: Node<'_, '_>| -> Option<(FilterKind, u8, f32, f32)> {
        let e = child(n, "effects").and_then(node)?;
        e.children().find_map(|e| {
            let (k, p) = match e.attribute("type")? {
                "lowpass" | "lowpass_1pl" => (FilterKind::Low, 1),
                "lowpass_4pl" => (FilterKind::Low, 2),
                "highpass" => (FilterKind::High, 1),
                "bandpass" => (FilterKind::Band, 1),
                "notch" => (FilterKind::Notch, 1),
                _ => return None,
            };
            // とがりは Q（0.7 で平ら）
            let q = e.attribute("resonance").and_then(number).unwrap_or(0.7).max(0.1);
            Some((k, p, e.attribute("frequency").and_then(number)?.clamp(10.0, 22000.0), (20.0 * (q / 0.7).log10()).max(0.0)))
        })
    };
    let whole = filter(root);
    // 止め合う組: ほかの音を止める印になっている言葉
    let mut ids: HashMap<String, u32> = HashMap::new();
    for g in list.iter().copied().chain([groups]).chain(list.iter().flat_map(|g| g.children())) {
        for t in tags(g.attribute("silencedByTags")) {
            let n = ids.len() as u32 + 1;
            ids.entry(t).or_insert(n);
        }
    }
    let mut zones = Vec::new();
    for (gi, g) in list.iter().enumerate() {
        let gt = tags(g.attribute("tags"));
        for s in g.children().filter(|s| s.has_tag_name("sample")) {
            let Some(l) = file(&s).and_then(|n| sounds.get(&n)?.clone()) else { continue };
            // サンプル → グループ → 全体の順に探す
            let get = |k: &str| s.attribute(k).or_else(|| g.attribute(k)).or_else(|| groups.attribute(k));
            let st: Vec<String> = tags(s.attribute("tags")).into_iter().chain(gt.iter().cloned()).collect();
            let hit = |l: &Level| match l {
                Level::All => true,
                Level::Group(n) => *n == gi,
                Level::Tag(t) => st.contains(t),
            };
            let set = |what: &str| sets.iter().rev().find(|x| x.what == what && hit(&x.level)).map(|x| x.value);
            if set("ENABLED").map_or(g.attribute("enabled") == Some("false"), |v| v < 0.5) {
                continue;
            }
            let num = |k: &str, b: &str, d: f32| set(b).or_else(|| get(k).and_then(number)).unwrap_or(d);
            let Some(mut z) = decent_zone(&s, &l, &get) else { continue };
            // 音量は、全体・グループ・サンプルを掛け合わせる（つまみが決めていれば、その値）
            let own = |n: &Node| n.attribute("volume").and_then(volume).unwrap_or(1.0);
            let level = |f: &dyn Fn(&Level) -> bool, d: f32| sets.iter().rev().find(|x| x.what == "AMP_VOLUME" && f(&x.level)).map_or(d, |x| x.value.max(0.0));
            // CC で動かす組は、CC の値が、その組の音量そのものになる
            let hand = hands.iter().any(|h| matches!(h.2.level, Level::Group(n) if n == gi));
            let gain = level(&|l| matches!(l, Level::All), own(&groups)) * if hand { 1.0 } else { level(&|l| matches!(l, Level::Group(n) if *n == gi), own(g)) } * level(&|l| matches!(l, Level::Tag(t) if st.contains(t)), 1.0) * own(&s);
            z.attenuation = if gain > 0.0 { -20.0 * gain.log10() } else { 200.0 };
            z.vel_gain = Some(by_velocity(num("ampVelTrack", "AMP_VEL_TRACK", 1.0), false));
            z.tune = (num("tuning", "", 0.0) + set("GROUP_TUNING").or_else(|| g.attribute("groupTuning").and_then(number)).unwrap_or(0.0) + set("GLOBAL_TUNING").or_else(|| groups.attribute("globalTuning").and_then(number)).unwrap_or(0.0)) * 100.0;
            z.pan = (num("pan", "PAN", 0.0) / 100.0).clamp(-1.0, 1.0);
            z.amp = Env { attack: num("attack", "ENV_ATTACK", 0.0).max(0.0), decay: num("decay", "ENV_DECAY", 0.0).max(0.0), sustain: num("sustain", "ENV_SUSTAIN", 1.0).clamp(0.0, 1.0), release: num("release", "ENV_RELEASE", 0.05).max(0.0), ..Default::default() };
            if let Some((k, p, hz, res)) = filter(*g).or(whole) {
                let hz = set("FX_FILTER_FREQUENCY").unwrap_or(hz).clamp(10.0, 22000.0);
                (z.filter, z.poles, z.resonance, z.cutoff) = (k, p, res, (hz < 21000.0 || k != FilterKind::Low).then_some(hz));
            }
            let mut own_ids = st.iter().filter_map(|t| ids.get(t)).copied();
            z.group = own_ids.next().unwrap_or(0);
            let by: Vec<u32> = tags(get("silencedByTags")).iter().filter_map(|t| ids.get(t)).copied().collect();
            z.off_by = by.first().copied().unwrap_or(u32::MAX);
            // 言葉がいくつもあるとき
            z.also = (own_ids.collect(), by.into_iter().skip(1).collect());
            z.off_secs = if get("silencingMode") == Some("normal") { None } else { Some(0.006) };
            z.mods = usual();
            z.mods.extend(hands.iter().filter(|h| hit(&h.2.level)).map(|(n, flip, s)| Mod { from: From::Cc(*n), curve: Curve::Linear, flip: *flip, both: false, by: By::ONE, to: To::Amp, amount: s.value }));
            zones.push(z);
        }
    }
    finish(name, zones, why)
}

/// サンプル 1 つの、鍵・強さ・範囲・くり返し・選び方
fn decent_zone<'a>(s: &Node, l: &Loaded, get: &dyn Fn(&str) -> Option<&'a str>) -> Option<Zone> {
    let mut z = Zone::new(l.sample.clone());
    let len = l.sample.len;
    let key = |k: &str, d: i32| get(k).and_then(note).unwrap_or(d);
    let root = get("rootNote").and_then(note);
    let (lo, hi) = (key("loNote", 0), key("hiNote", 127));
    if hi < 0 || lo > hi || lo > 127 {
        return None;
    }
    z.keys = (lo.max(0) as u8, hi.min(127) as u8);
    z.vels = (key("loVel", 0).clamp(0, 127) as u8, key("hiVel", 127).clamp(0, 127) as u8);
    z.root = root.map(|r| r as f32).or(l.root).unwrap_or(60.0);
    z.track = get("pitchKeyTrack").and_then(number).unwrap_or(1.0) * 100.0;
    let at = |k: &str| s.attribute(k).and_then(number).filter(|v| *v >= 0.0).map(|v| v as usize);
    z.start = at("start").unwrap_or(0).min(len);
    z.end = at("end").map_or(len, |e| (e + 1).min(len)).max(z.start);
    let own = l.looped.unwrap_or((0, z.end));
    (z.loop_start, z.loop_end) = (at("loopStart").unwrap_or(own.0).min(len), at("loopEnd").map_or(own.1, |e| e + 1).min(len));
    let on = match get("loopEnabled") {
        Some(v) => v == "true" || v == "1",
        None => l.looped.is_some() || s.attribute("loopStart").is_some(),
    };
    z.looped = if on { LoopMode::Forward } else { LoopMode::None };
    z.trigger = match get("trigger") {
        Some("release") => Trigger::Release,
        Some("first") => Trigger::First,
        Some("legato") => Trigger::Legato,
        _ => Trigger::Attack,
    };
    // 数を書いていなければ、同じ組の中の、いちばん大きい番号
    let most = || s.parent().into_iter().flat_map(|g| g.children()).filter_map(|x| number(x.attribute("seqPosition")?)).fold(1.0, f32::max);
    let (n, k) = (get("seqLength").and_then(number).unwrap_or_else(|| if get("seqMode").is_some_and(|m| m != "always") { most() } else { 1.0 }).clamp(1.0, 1000.0) as u32, get("seqPosition").and_then(number).unwrap_or(1.0).clamp(1.0, 1000.0) as u32);
    match get("seqMode") {
        Some("round_robin") => (z.turns, z.turn) = (n, k),
        Some("random" | "true_random") if n > 1 => z.chance = ((k - 1) as f32 / n as f32, k as f32 / n as f32),
        _ => {}
    }
    // ペダルなどを動かしたときだけ鳴る音は、鍵を押しても鳴らさない
    if s.parent().iter().flat_map(|g| g.attributes()).chain(s.attributes()).any(|a| a.name().starts_with("onLoCC") || a.name().starts_with("onHiCC")) {
        return None;
    }
    let mut limits: HashMap<u8, (u8, u8)> = HashMap::new();
    for a in s.parent().iter().flat_map(|g| g.attributes()).chain(s.attributes()) {
        let n = a.name();
        let v = number(a.value()).map(|v| v.clamp(0.0, 127.0) as u8);
        if let (Some(c), Some(v)) = (n.strip_prefix("loCC").and_then(|c| c.parse::<u8>().ok()).filter(|c| *c < 128), v) {
            limits.entry(c).or_insert((0, 127)).0 = v;
        } else if let (Some(c), Some(v)) = (n.strip_prefix("hiCC").and_then(|c| c.parse::<u8>().ok()).filter(|c| *c < 128), v) {
            limits.entry(c).or_insert((0, 127)).1 = v;
        }
    }
    z.cc = limits.into_iter().map(|(n, (a, b))| (n, a, b)).collect();
    z.cc.sort();
    z.level_peak = false;
    Some(z)
}

// ---------------------------------------------------------------------------
// multisample
// ---------------------------------------------------------------------------

fn multi(name: &str, text: &str, place: &Place) -> Result<Arc<Inst>> {
    let doc = roxmltree::Document::parse(text).map_err(|_| bad())?;
    let root = doc.root_element();
    if !root.has_tag_name("multisample") {
        return Err(bad());
    }
    // 前の版では、サンプルが group や layer の中に入っている
    let list: Vec<Node> = root.descendants().filter(|n| n.has_tag_name("sample")).collect();
    let names: Vec<String> = list.iter().filter_map(|s| s.attribute("file")).map(|f| f.trim().to_string()).collect();
    if names.is_empty() {
        return Err(tr!("音の出る音色が入っていません").into());
    }
    let (sounds, why) = place.load(&names)?;
    let mut zones: Vec<(Zone, bool)> = Vec::new();
    for s in &list {
        let Some(l) = s.attribute("file").and_then(|f| sounds.get(f.trim())?.clone()) else { continue };
        let child = |t: &str| s.children().find(|c| c.has_tag_name(t));
        let num = |n: Option<Node>, k: &str, d: f32| n.and_then(|n| n.attribute(k)).and_then(number).unwrap_or(d);
        let (key, vel, looped) = (child("key"), child("velocity"), child("loop"));
        let back = s.attribute("reverse") == Some("true");
        let sample = if back { reversed(&l.sample) } else { l.sample.clone() };
        let len = sample.len;
        let mut z = Zone::new(sample);
        let byte = |v: f32| v.clamp(0.0, 127.0) as u8;
        z.keys = (byte(num(key, "low", 0.0)), byte(num(key, "high", 127.0)));
        z.vels = (byte(num(vel, "low", 0.0)), byte(num(vel, "high", 127.0)));
        if z.keys.0 > z.keys.1 || z.vels.0 > z.vels.1 {
            continue;
        }
        z.root = num(key, "root", l.root.unwrap_or(60.0));
        (z.track, z.tune) = (num(key, "track", 1.0) * 100.0, num(key, "tune", 0.0) * 100.0);
        z.attenuation = -num(Some(*s), "gain", 0.0);
        let at = |v: f32| (v.max(0.0).round() as usize).min(len);
        // 逆から読むときは、範囲も裏返す
        let flip = |(a, b): (usize, usize)| if back { (len - b, len - a) } else { (a, b) };
        (z.start, z.end) = flip((at(num(Some(*s), "sample-start", 0.0)), at(num(Some(*s), "sample-stop", len as f32))));
        z.end = z.end.max(z.start);
        let mode = looped.and_then(|n| n.attribute("mode")).unwrap_or("off");
        (z.loop_start, z.loop_end) = flip((at(num(looped, "start", z.start as f32)), at(num(looped, "stop", z.end as f32))));
        z.looped = if mode == "off" { LoopMode::None } else { LoopMode::Forward };
        let edge = |n: Option<Node>, (a, b): (u8, u8)| {
            let (lo, hi) = (num(n, "low-fade", 0.0), num(n, "high-fade", 0.0));
            (lo > 0.0 || hi > 0.0).then(|| [a, byte(a as f32 + lo), byte(b as f32 - hi), b])
        };
        (z.key_fade, z.vel_fade) = (edge(key, z.keys), edge(vel, z.vels));
        z.vel_gain = Some(by_velocity(1.0, true));
        z.amp.release = 0.05;
        z.level_peak = false;
        z.mods = usual();
        zones.push((z, s.attribute("zone-logic") == Some("round-robin")));
    }
    // 同じ範囲の「順番に」は、並びの順に回す
    let same = |a: &Zone, b: &Zone| (a.keys, a.vels) == (b.keys, b.vels);
    let turns: Vec<(u32, u32)> = (0..zones.len())
        .map(|i| {
            if !zones[i].1 {
                return (1, 1);
            }
            let of = |r: std::ops::Range<usize>| zones[r].iter().filter(|z| z.1 && same(&z.0, &zones[i].0)).count() as u32;
            (of(0..zones.len()), of(0..i) + 1)
        })
        .collect();
    let zones = zones.into_iter().zip(turns).map(|((mut z, _), t)| { (z.turns, z.turn) = t; z }).collect();
    finish(root.attribute("name").filter(|n| !n.is_empty()).unwrap_or(name), zones, why)
}

fn reversed(s: &Sample) -> Arc<Sample> {
    let planes = s.data.iter().map(|d| d[super::PAD..super::PAD + s.len].iter().rev().copied().collect()).collect();
    Arc::new(Sample::new(&s.name, s.rate, planes))
}

#[cfg(test)]
mod tests {
    use super::super::files::tests::{wav16, zip};
    use super::super::voice::tests::{RATE, off, on, pitch, play};
    use super::*;
    use crate::event::Kind;
    use crate::sampler::Sampler;

    fn tone(hz: f64, secs: f64, looped: Option<(u32, u32)>) -> Vec<u8> {
        let x = (0..(secs * 48000.0) as usize).map(|i| (std::f64::consts::TAU * hz * i as f64 / 48000.0).sin() as f32 * 0.5).collect();
        wav16(48000, &[x], looped, 60)
    }

    fn run(i: &Arc<Inst>, ev: &[(f64, Kind)]) -> Vec<f64> {
        play(&mut Sampler::new(i.clone(), RATE), ev, 1.0)[0].clone()
    }

    fn at(x: &[f64], a: f64, b: f64) -> (f64, f64) {
        pitch(&x[(a * RATE) as usize..(b * RATE) as usize])
    }

    const DECENT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<DecentSampler minVersion="1.0.0">
  <ui width="812" height="375"><tab name="main">
    <labeled-knob label="Release" minValue="0" maxValue="4" value="0.02"><binding type="amp" level="instrument" position="0" parameter="ENV_RELEASE"/></labeled-knob>
    <labeled-knob label="Mic" minValue="0" maxValue="100" value="50"><binding type="amp" level="group" position="1" parameter="AMP_VOLUME" translation="linear" translationOutputMin="0" translationOutputMax="1"/></labeled-knob>
  </tab></ui>
  <groups volume="-6dB" ampVelTrack="0">
    <group tags="open" silencedByTags="closed">
      <sample path="Samples/low.wav" rootNote="60" loNote="60" hiNote="64" loVel="0" hiVel="127"/>
    </group>
    <group tags="closed" ampVelTrack="1">
      <sample path="Samples/mid.wav" rootNote="C5" loNote="C5" hiNote="C5" tuning="0.5"/>
    </group>
    <group seqMode="round_robin" seqLength="2">
      <sample path="Samples/low.wav" rootNote="80" loNote="80" hiNote="80" seqPosition="1"/>
      <sample path="Samples/high.wav" rootNote="80" loNote="80" hiNote="80" seqPosition="2"/>
    </group>
    <group enabled="false"><sample path="Samples/high.wav" loNote="0" hiNote="127"/></group>
    <group trigger="release"><sample path="Samples/high.wav" rootNote="62" loNote="62" hiNote="62"/></group>
    <group loCC1="64"><sample path="Samples/loop.wav" rootNote="90" loNote="90" hiNote="90"/></group>
  </groups>
  <midi><cc number="2"><binding type="amp" level="group" position="0" parameter="AMP_VOLUME" translation="linear" translationOutputMin="0" translationOutputMax="1"/></cc></midi>
</DecentSampler>"#;

    fn sounds() -> Vec<(&'static str, Vec<u8>)> {
        vec![("Samples/low.wav", tone(200.0, 1.0, None)), ("Samples/mid.wav", tone(400.0, 1.0, None)), ("Samples/high.wav", tone(800.0, 1.0, None)), ("Samples/loop.wav", tone(480.0, 0.1, Some((1000, 1999))))]
    }

    fn check_decent(i: &Arc<Inst>) {
        // 使わないグループの分は入らない
        assert_eq!(i.zones.len(), 6);
        let full = |k: u8| (0.0, on(k, 1.0));
        // 表情のコントロール 2 番は、はじめ 0 なので、上げると鳴る
        let up = (0.0, Kind::Cc { cc: 2, value: 1.0 });
        assert!(at(&run(i, &[full(60)]), 0.1, 0.9).1 < 1e-6);
        let (hz, loud) = at(&run(i, &[up, full(60)]), 0.1, 0.9);
        assert!((hz - 200.0).abs() < 0.5 && (loud - 0.25 * 0.5012).abs() < 0.002, "{hz} {loud}");
        // つまみの 50% → 音量 0.5（全体の -6 dB も）。強さにまっすぐ従う。半音の半分だけ高い
        let (hz, loud) = at(&run(i, &[(0.0, on(72, 0.5))]), 0.1, 0.9);
        assert!((hz - 400.0 * 2f64.powf(0.5 / 12.0)).abs() < 0.5 && (loud - 0.25 * 0.5012 * 0.5 * 64.0 / 127.0).abs() < 0.002, "{hz} {loud}");
        // 順番
        let x = run(i, &[full(80), (0.3, off(80)), (0.4, on(80, 1.0))]);
        assert!((at(&x, 0.05, 0.28).0 - 200.0).abs() < 1.0 && (at(&x, 0.45, 0.9).0 - 800.0).abs() < 1.0);
        // 「closed」の音が、「open」の音を止める。離したときの音
        let x = run(i, &[up, full(60), (0.3, on(72, 1.0)), (0.3, off(72))]);
        assert!(at(&x, 0.45, 0.9).1 < 1e-3);
        let x = run(i, &[up, full(62), (0.3, off(62))]);
        assert!((at(&x, 0.4, 0.9).0 - 800.0).abs() < 1.0);
        // コントロール 1 番が 64 以上のときだけ。音声ファイルのくり返しで、鳴り続ける
        assert!(at(&run(i, &[full(90)]), 0.2, 0.9).1 < 1e-6);
        assert!((at(&run(i, &[(0.0, Kind::Cc { cc: 1, value: 0.8 }), full(90)]), 0.2, 0.9).0 - 480.0).abs() < 0.5);
    }

    #[test]
    fn decent_presets_and_libraries() {
        let d = std::env::temp_dir().join(format!("ltv-decent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Samples")).unwrap();
        for (n, b) in sounds() {
            std::fs::write(d.join(n), b).unwrap();
        }
        let p = d.join("a.dspreset");
        std::fs::write(&p, DECENT).unwrap();
        check_decent(&super::super::load(&p, 0, 0).unwrap());
        // ZIP にまとめたもの: プリセットが 2 つ、フォルダの中に
        let mut list: Vec<(String, Vec<u8>)> = sounds().into_iter().map(|(n, b)| (format!("Lib/{n}"), b)).collect();
        list.push(("Lib/B two.dspreset".into(), DECENT.replace("rootNote=\"60\"", "rootNote=\"48\"").into()));
        list.push(("Lib/A one.dspreset".into(), DECENT.into()));
        let q = d.join("lib.dslibrary");
        std::fs::write(&q, zip(&list.iter().map(|(n, b)| (n.as_str(), b.clone())).collect::<Vec<_>>())).unwrap();
        let v = super::super::presets(&q).unwrap();
        assert_eq!(v.iter().map(|p| (p.program, p.name.as_str())).collect::<Vec<_>>(), [(0, "A one"), (1, "B two")]);
        check_decent(&super::super::load(&q, 0, 0).unwrap());
        assert_eq!(super::super::load(&q, 0, 1).unwrap().zones[0].root, 48.0);
        for s in ["", "<a/>", "<DecentSampler/>", "<DecentSampler><groups><group><sample path='none.wav'/></group></groups></DecentSampler>", "<DecentSampler><groups><group><sample/></group></groups></DecentSampler>"] {
            std::fs::write(&p, s).unwrap();
            assert!(super::super::load(&p, 0, 0).is_err(), "{s}");
        }
        // 途中で切れたもの・インデックスの位置がおかしいもの
        let whole = std::fs::read(&q).unwrap();
        let mut far = whole.clone();
        let n = far.len();
        far[n - 6..n - 2].fill(0xff);
        for b in [b"PK".to_vec(), whole[..whole.len() / 2].to_vec(), far, Vec::new()] {
            std::fs::write(&q, b).unwrap();
            assert!(super::super::presets(&q).is_err() && super::super::load(&q, 0, 0).is_err());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// 配られている音色でよくある書き方: 数を書かない「順番に」・真偽で書いた値・ペダルを動かしたときだけ鳴る音・サンプルに書いた止め合い・CC で決める音量
    #[test]
    fn habits_of_real_libraries() {
        let d = std::env::temp_dir().join(format!("ltv-habits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Samples")).unwrap();
        for (n, b) in sounds() {
            std::fs::write(d.join(n), b).unwrap();
        }
        let p = d.join("a.dspreset");
        let load = |ui: &str, groups: &str, midi: &str| {
            std::fs::write(&p, format!("<DecentSampler><ui><tab>{ui}</tab></ui><groups ampVelTrack=\"0\">{groups}</groups><midi>{midi}</midi></DecentSampler>")).unwrap();
            super::super::load(&p, 0, 0).unwrap()
        };
        let s = |file: &str, key: u8, more: &str| format!("<sample path=\"Samples/{file}.wav\" rootNote=\"{key}\" loNote=\"{key}\" hiNote=\"{key}\" {more}/>");
        // 3 つを順番に
        let i = load("", &format!("<group seqMode=\"round_robin\">{}{}{}</group>", s("low", 60, "seqPosition=\"1\""), s("mid", 60, "seqPosition=\"2\""), s("high", 60, "seqPosition=\"3\"")), "");
        let x = run(&i, &[(0.0, on(60, 1.0)), (0.2, off(60)), (0.3, on(60, 1.0)), (0.5, off(60)), (0.6, on(60, 1.0))]);
        assert_eq!([(0.05, 0.19), (0.38, 0.49), (0.7, 0.9)].map(|(a, b)| (at(&x, a, b).0 / 200.0).round()), [1.0, 2.0, 4.0]);
        // 選んだ組だけを鳴らす（true・false）
        let menu = |on: u8| format!("<menu value=\"{on}\"><option name=\"a\">{}{}</option><option name=\"b\">{}{}</option></menu>", bind(0, true), bind(1, false), bind(0, false), bind(1, true));
        fn bind(g: u8, on: bool) -> String {
            format!("<binding type=\"general\" level=\"group\" position=\"{g}\" parameter=\"ENABLED\" translation=\"fixed_value\" translationValue=\"{on}\"/>")
        }
        let two = format!("<group>{}</group><group>{}</group>", s("low", 60, ""), s("mid", 60, ""));
        for (k, hz) in [(1, 200.0), (2, 400.0)] {
            let i = load(&menu(k), &two, "");
            assert!(i.zones.len() == 1 && (at(&run(&i, &[(0.0, on(60, 1.0))]), 0.1, 0.9).0 - hz).abs() < 1.0, "{k}");
        }
        // ペダルの音は、鍵では鳴らない
        let i = load("", &format!("<group>{}</group><group onLoCC64=\"90\" onHiCC64=\"127\">{}</group>", s("low", 60, ""), s("high", 60, "")), "");
        assert_eq!(i.zones.len(), 1);
        // 止め合いは、サンプルに書いてあっても、言葉がいくつあっても
        let i = load("", &format!("<group>{}{}</group>", s("low", 60, "tags=\"a,hat\" silencedByTags=\"b,hat\""), s("mid", 62, "tags=\"hat\"")), "");
        let x = run(&i, &[(0.0, on(60, 1.0)), (0.3, on(62, 1.0)), (0.3, off(62))]);
        assert!(at(&x, 0.1, 0.29).1 > 0.1 && at(&x, 0.45, 0.9).1 < 1e-3);
        // 組の音量が CC のとき: CC の値が、そのまま音量になる（組に書いてある音量は、使わない）
        let i = load("", &format!("<group volume=\"0.1\">{}</group>", s("low", 60, "")), "<cc number=\"1\"><binding type=\"amp\" level=\"group\" position=\"0\" parameter=\"AMP_VOLUME\" translation=\"linear\" translationOutputMin=\"0\" translationOutputMax=\"1\"/></cc>");
        let loud = |v: f32| at(&run(&i, &[(0.0, Kind::Cc { cc: 1, value: v }), (0.0, on(60, 1.0))]), 0.1, 0.9).1;
        assert!((loud(1.0) - 0.25).abs() < 0.003 && (loud(0.5) - 0.125).abs() < 0.003, "{} {}", loud(1.0), loud(0.5));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn multisamples_are_read() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><multisample name="見本"><generator>x</generator><group name="g" color="ff0000"/>
<sample file="low.wav" gain="-6.0206" group="0" sample-start="0" sample-stop="48000" zone-logic="round-robin"><key low="60" high="60" root="60" track="1.0" tune="0.0"/><velocity low="1" high="127"/><loop mode="off" start="0" stop="48000"/></sample>
<sample file="high.wav" zone-logic="round-robin"><key low="60" high="60" root="60"/><velocity low="1" high="127"/></sample>
<sample file="loop.wav"><key low="70" high="80" root="71" tune="1"/><loop mode="loop" start="1000" stop="2000"/></sample>
<sample file="ramp.wav" reverse="true"><key low="90" high="90" root="90" track="0"/></sample></multisample>"#;
        let ramp = wav16(48000, &[(0..4800).map(|i| i as f32 / 4800.0 * 0.5).collect()], None, 60);
        let mut files = vec![("multisample.xml", xml.as_bytes().to_vec()), ("ramp.wav", ramp)];
        files.extend(sounds().into_iter().map(|(n, b)| (n.trim_start_matches("Samples/"), b)));
        let p = std::env::temp_dir().join(format!("ltv-multi-{}.multisample", std::process::id()));
        std::fs::write(&p, zip(&files)).unwrap();
        let i = super::super::load(&p, 0, 0).unwrap();
        assert_eq!((i.name.as_str(), i.zones.len()), ("見本", 4));
        let x = run(&i, &[(0.0, on(60, 1.0)), (0.3, off(60)), (0.45, on(60, 1.0))]);
        let (a, b) = (at(&x, 0.05, 0.28), at(&x, 0.5, 0.95));
        assert!((a.0 - 200.0).abs() < 1.0 && (a.1 - 0.125).abs() < 0.002 && (b.0 - 800.0).abs() < 1.0 && (b.1 - 0.25).abs() < 0.004, "{a:?} {b:?}");
        assert!((at(&run(&i, &[(0.0, on(70, 1.0))]), 0.2, 0.9).0 - 480.0).abs() < 0.5);
        // 逆から: だんだん小さくなる
        let x = run(&i, &[(0.0, on(90, 1.0))]);
        assert!(x[600] > x[2400] && x[2400] > x[4200] && x[4200] > 0.0);
        std::fs::write(&p, zip(&[("multisample.xml", b"<multisample/>".to_vec())])).unwrap();
        assert!(super::super::load(&p, 0, 0).is_err());
        std::fs::remove_file(&p).unwrap();
    }
}

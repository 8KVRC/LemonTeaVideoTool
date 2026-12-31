//! AI (MCP) から、外部のプラグイン（VST3・CLAP）を探す・足す・値を読む・値を決める道具。
//!
//! 値の文字（「-6 dB」など）は、プラグインの実体に聞く: 画面が動いていれば鳴っているもの、なければ、その場で一時的に作ったもの

use crate::ai::Work;
use crate::bank::Bank;
use crate::plug::{self, PluginEffect, Rack, Saved};
use lemonteavideo_plugin::live::{Key, Phase, Unit};
use lemonteavideo_plugin::{Kind, ParamInfo, ParamKind, PluginInfo, registry};
use lemonteavideo_song::edit::MASTER;
use lemonteavideo_song::model::{Fx, Insert, Source, Track, TrackKind};
use lemonteavideo_song::{Editor, Op, Song};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

type Result<T> = std::result::Result<T, String>;

pub const NAMES: [&str; 4] = ["find_song_plugins", "add_song_plugin", "get_song_plugin", "set_song_plugin"];

/// 1 度に返す数
const MOST: usize = 80;

pub fn tools() -> Vec<Value> {
    let t = |name: &str, about: &str, props: Value, need: &[&str]| json!({"name": name, "description": about, "inputSchema": {"type": "object", "properties": props, "required": need}});
    let track = json!({"type": "string", "description": "トラックの ID (マスターのエフェクトなら master)"});
    let insert = json!({"type": "integer", "description": "エフェクトの番号 (song_summary の #の数)。省くと、トラックの音源"});
    vec![
        t(
            "find_song_plugins",
            "曲で使える外部のプラグイン (VST3・CLAP の音源とエフェクト) を探す。名前・作者・分類 (Reverb・EQ・Synth など) の言葉で絞れる。返すのは ID・名前・作者・分類。内蔵のエフェクトと音色は song_guide の一覧。",
            json!({"query": {"type": "string"}, "kind": {"type": "string", "enum": ["effect", "instrument"]}}),
            &[],
        ),
        t(
            "add_song_plugin",
            "外部のプラグインを曲に足す。エフェクトは track_id のエフェクトの最後に、音源はそのトラックの音色にする (track_id を省くと、新しいトラックを作る)。足したあとは get_song_plugin で値の一覧を読み、set_song_plugin で決める。",
            json!({"plugin_id": {"type": "string", "description": "find_song_plugins の ID"}, "track_id": track}),
            &["plugin_id"],
        ),
        t("get_song_plugin", "曲に入れたプラグインの値の一覧を読む: 番号、名前、今の値と文字、下〜上 (と、その文字)、選択肢。値の多いものは query で絞る。", json!({"track_id": track, "insert_id": insert, "query": {"type": "string"}}), &["track_id"]),
        t(
            "set_song_plugin",
            "プラグインの値を決める。values は {\"名前か番号\": 値}。値は、get_song_plugin の範囲の数か、プラグインの付ける文字 (\"-6 dB\"・\"On\"・選択肢の名前など)。音色のプリセットなど、値の一覧にないものは、利用者にプラグインの画面で選んでもらう。",
            json!({"track_id": track, "insert_id": insert, "values": {"type": "object"}}),
            &["track_id", "values"],
        ),
    ]
}

/// ここの道具でなければ None
pub(crate) fn call(editor: &mut Editor, bank: &Bank, tool: &str, a: &Value) -> Option<Work> {
    let song = editor.song().clone();
    Some(match tool {
        "find_song_plugins" => Work::Now(find(a)),
        "add_song_plugin" => Work::Now(add(editor, a)),
        "get_song_plugin" | "set_song_plugin" => match aim(&song, a) {
            Ok((k, p)) => {
                let (bank, a, set) = (bank.clone(), a.clone(), tool == "set_song_plugin");
                Work::Later(Box::new(move |stop| {
                    let (u, _rack) = unit(&bank, &k, &p, stop)?;
                    if set { change(&song, &k, &p, &u, &a["values"]) } else { list(&u, a["query"].as_str().unwrap_or("")).map(|t| (vec![], t)) }
                }))
            }
            Err(e) => Work::Now(Err(e)),
        },
        _ => return None,
    })
}

/// 曲の全体の一覧に出す、短い形（状態は長いので出さない）
pub(crate) fn brief(p: &PluginEffect) -> String {
    format!("プラグイン「{}」 ({}){}", p.name, p.id, if p.params.is_empty() { String::new() } else { format!(" {}", json!(p.params)) })
}

fn of_kind(k: &Value) -> Result<Vec<Kind>> {
    Ok(match k.as_str() {
        None => vec![Kind::Instrument, Kind::AudioEffect],
        Some("effect") => vec![Kind::AudioEffect],
        Some("instrument") => vec![Kind::Instrument],
        Some(x) => return Err(format!("kind「{x}」はありません (effect・instrument)")),
    })
}

fn find(a: &Value) -> Result<String> {
    let words: Vec<String> = a["query"].as_str().unwrap_or("").to_lowercase().split_whitespace().map(String::from).collect();
    let cat = registry::catalog();
    let class = |p: &PluginInfo| p.details.first().map_or(String::new(), |d| d.1.clone());
    let mut v: Vec<PluginInfo> = of_kind(&a["kind"])?.into_iter().flat_map(|k| if k == Kind::AudioEffect { cat.effects(true) } else { cat.usable(k) }).collect();
    v.retain(|p| {
        let t = format!("{} {} {}", p.name, p.vendor, class(p)).to_lowercase();
        words.iter().all(|w| t.contains(w))
    });
    if v.is_empty() {
        let wait = cat.pending().len();
        let more = if wait > 0 { format!("。利用者がまだ信頼していないファイルが {wait} 個あります (音声編集の「プラグインの管理」で確かめてもらってください)") } else { String::new() };
        return Ok(format!("当てはまるプラグインはありません{more}"));
    }
    let mut s = format!("{} 個 (ID | 名前 | 種類 | 作者 | 分類)\n", v.len());
    for p in v.iter().take(MOST) {
        let _ = writeln!(s, "{} | {} | {} | {} | {}", p.id, p.name, if p.kind == Kind::Instrument { "音源" } else { "エフェクト" }, p.vendor, class(p) + if p.ara_only() { " (ARA2 専用。音声のトラックだけ)" } else if p.ara { " (ARA2)" } else { "" });
    }
    if v.len() > MOST {
        let _ = writeln!(s, "ほか {} 個。query で絞ってください", v.len() - MOST);
    }
    Ok(s)
}

fn add(editor: &mut Editor, a: &Value) -> Result<String> {
    let song = editor.song().clone();
    let id = a["plugin_id"].as_str().ok_or("plugin_id がありません")?;
    let info = registry::loadable(id)?;
    let new = Arc::new(PluginEffect::new(info.id.clone(), info.name.clone()));
    let track = a["track_id"].as_str();
    match if info.ara_only() { Kind::AudioEffect } else { info.kind } {
        Kind::AudioEffect => {
            let track = track.ok_or("エフェクトを足すトラックの track_id を渡してください (マスターなら master)")?;
            let c = channel(&song, track)?;
            let n = c.inserts.iter().map(|i| i.id).max().unwrap_or(0) + 1;
            let mut v = c.inserts.clone();
            let ara = info.ara && song.track(track).is_some_and(|t| t.kind == TrackKind::Audio) && !v.iter().any(|i| i.ara);
            if info.ara_only() && !ara {
                return Err(format!("「{}」は ARA2 専用なので、音声のトラック (ほかに ARA2 のプラグインのないもの) にだけ足せます", info.name));
            }
            v.push(Insert { id: n, on: true, ara, fx: Fx::Plugin(new) });
            editor.apply(Op::SetInserts { track: track.into(), inserts: v })?;
            Ok(format!("「{}」を {track} のエフェクト #{n} に足しました{}", info.name, if ara { "。クリップをまるごと編集するプラグイン (ARA2) です。編集は、利用者がプラグインの画面で行います (クリップをダブルクリック)" } else { "" }))
        }
        Kind::Instrument => {
            let source = Source::Plugin { plugin: new };
            let id = match track {
                Some(t) => {
                    let x = song.track(t).ok_or_else(|| format!("トラック {t} がありません"))?;
                    if x.kind != TrackKind::Notes {
                        return Err(format!("トラック {t} は、楽器のトラックではありません"));
                    }
                    editor.apply(Op::SetTrack { id: t.into(), name: None, color: None, source: Some(source), fixed: None, index: None })?;
                    t.to_string()
                }
                None => {
                    let name = lemonteavideo_song::place::fresh(&song, &info.name);
                    let o = editor.apply(Op::AddTrack { track: Track { name, kind: TrackKind::Notes, source, ..Default::default() }, index: None })?;
                    o.created.into_iter().next().unwrap_or_default()
                }
            };
            Ok(format!("トラック {id} の音色を「{}」にしました", info.name))
        }
        _ => Err(format!("「{}」は、曲では使えない種類です", info.name)),
    }
}

fn channel<'a>(song: &'a Song, track: &str) -> Result<&'a lemonteavideo_song::model::Channel> {
    if track == MASTER { Ok(&song.master) } else { song.track(track).map(|t| &t.channel).ok_or_else(|| format!("トラック {track} がありません")) }
}

/// 相手のプラグイン
fn aim(song: &Song, a: &Value) -> Result<(Key, PluginEffect)> {
    let track = a["track_id"].as_str().ok_or("track_id がありません")?;
    let insert = match &a["insert_id"] {
        Value::Null => None,
        v => Some(v.as_u64().and_then(|v| u32::try_from(v).ok()).ok_or("insert_id は、エフェクトの番号です")?),
    };
    channel(song, track)?;
    let k = plug::key(track, insert);
    let p = plug::all(song).into_iter().find(|x| x.0 == k).map(|x| x.1.clone());
    p.map(|p| (k, p)).ok_or_else(|| match insert {
        Some(i) => format!("{track} のエフェクト #{i} は、外部のプラグインではありません (内蔵のものは edit_song の set_inserts で)"),
        None => format!("{track} の音色は、外部のプラグインではありません (エフェクトなら insert_id も渡してください)"),
    })
}

/// 値を聞く実体: 鳴らしているもの。なければ、一時的に作る（返した置き場を放すと、片付く）
fn unit(bank: &Bank, k: &Key, p: &PluginEffect, stop: &AtomicBool) -> Result<(Unit, Option<Rack>)> {
    if let Some(u) = bank.rack().and_then(|r| r.unit(k, &p.id)) {
        return Ok((u, None));
    }
    let r = Rack::new(bank.rate(), 512, false, true, || {});
    r.want(&[(k.clone(), p)]);
    r.wait(stop);
    match r.phase(k) {
        Some(Phase::Ready(u)) => Ok((u, Some(r))),
        Some(Phase::Failed(e)) if e == lemonteavideo_plugin::live::only_ara() => Err("ARA2 専用のプラグインの値は、音声編集の画面につないでいて、その曲を開いているときだけ、読んだり決めたりできます".into()),
        Some(Phase::Failed(e)) => Err(e),
        _ => Err("中止しました".into()),
    }
}

/// 決められる値
fn shown(u: &Unit) -> impl Iterator<Item = (u32, &ParamInfo)> {
    u.info().params.iter().filter(|x| !x.hidden && !x.kind.is_text()).filter_map(|x| Some((x.key.parse().ok()?, x)))
}

fn num(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn list(u: &Unit, query: &str) -> Result<String> {
    let q = query.to_lowercase();
    let v: Vec<(u32, &ParamInfo)> = shown(u).filter(|(_, x)| x.name.to_lowercase().contains(&q) || x.group.to_lowercase().contains(&q)).collect();
    if v.is_empty() {
        return Ok(if query.is_empty() { "決められる値のないプラグインです (利用者に、プラグインの画面で調整してもらってください)".into() } else { format!("「{query}」を名前に含む値はありません") });
    }
    let now = |id: u32, x: &ParamInfo| u.value(id).unwrap_or(x.default);
    let texts = u.texts(v.iter().take(MOST).flat_map(|(id, x)| [(*id, now(*id, x)), (*id, x.min), (*id, x.max)]).collect());
    let mut s = format!("「{}」の値 {} 個 (番号 名前: 今の値 [下〜上])\n", u.info().name, v.len());
    for (i, (id, x)) in v.iter().take(MOST).enumerate() {
        let t = |k: usize| texts.get(i * 3 + k).cloned().flatten().filter(|t| !t.trim().is_empty()).map_or(String::new(), |t| format!(" = {}", t.trim()));
        let _ = write!(s, "{id} {}{}: {}{}", if x.group.is_empty() { String::new() } else { format!("{}/", x.group) }, x.name, num(now(*id, x)), t(0));
        let _ = if x.kind == ParamKind::Choice && !x.choices.is_empty() && x.choices.len() <= 40 { writeln!(s, " [{}]", x.choices.join("・")) } else { writeln!(s, " [{}{}〜{}{}]", num(x.min), t(1), num(x.max), t(2)) };
    }
    if v.len() > MOST {
        let _ = writeln!(s, "ほか {} 個。query で絞ってください", v.len() - MOST);
    }
    Ok(s)
}

fn change(song: &Arc<Song>, k: &Key, p: &PluginEffect, u: &Unit, values: &Value) -> Result<(Vec<Op>, String)> {
    let list = values.as_object().filter(|v| !v.is_empty()).ok_or("values は {\"名前か番号\": 値} の形です")?;
    let mut s = Saved { state: p.state.clone(), params: p.params.clone() };
    let mut done = Vec::new();
    for (name, v) in list {
        let q = name.trim().to_lowercase();
        // 番号・名前の全部・名前の一部（1 つに決まるときだけ）の順に探す
        let hit = shown(u).find(|(_, x)| x.key == q).or_else(|| shown(u).find(|(_, x)| x.name.to_lowercase() == q));
        let part: Vec<(u32, &ParamInfo)> = if hit.is_none() { shown(u).filter(|(_, x)| x.name.to_lowercase().contains(&q)).take(9).collect() } else { vec![] };
        let (id, x) = match (hit, &part[..]) {
            (Some(h), _) => h,
            (None, [one]) => *one,
            (None, []) => return Err(format!("「{name}」という値はありません (get_song_plugin で一覧を読めます)")),
            (None, many) => return Err(format!("「{name}」に当てはまる値がいくつもあります: {}", many.iter().map(|m| format!("{} {}", m.0, m.1.name)).collect::<Vec<_>>().join("・"))),
        };
        let to = match v {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { x.max } else { x.min }),
            Value::String(t) => {
                let i = x.choices.iter().position(|c| c.trim().eq_ignore_ascii_case(t.trim()));
                i.map(|i| if x.normalized { i as f64 / (x.choices.len() - 1).max(1) as f64 } else { x.min + i as f64 }).or_else(|| u.parse(id, t))
            }
            _ => None,
        };
        let to = to.filter(|v| v.is_finite()).ok_or_else(|| format!("「{}」の値 {v} を読めません (範囲は {}〜{})", x.name, num(x.min), num(x.max)))?.clamp(x.min, x.max);
        s.params.insert(x.key.clone(), to);
        done.push((id, x.name.clone(), to));
    }
    let texts = u.texts(done.iter().map(|d| (d.0, d.2)).collect());
    let op = plug::replace(song, k, &s).ok_or("プラグインがなくなりました")?;
    let lines: Vec<String> = done.iter().zip(texts).map(|((_, n, v), t)| format!("{n}: {}{}", num(*v), t.map_or(String::new(), |t| format!(" = {}", t.trim())))).collect();
    Ok((vec![op], format!("「{}」の値を変えました\n{}", u.info().name, lines.join("\n"))))
}

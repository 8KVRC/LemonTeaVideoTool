//! 歌声合成ソフトのデータを読む: Synthesizer V (`.svp`)・VOCALOID (`.vsqx`・`.vpr`)・UTAU (`.ust`)・OpenUtau (`.ustx`)。
//!
//! 受け取るのは、歌詞の付いた音符・テンポ・拍子・トラックの名前。声の種類や調声は、ソフトごとに違うので使わない。
//! 音をのばす音符の歌詞は `-` にそろえ、息や休みの音は捨てる。

use crate::Result;
use crate::limits::LAST;
use crate::midi::Imported;
use crate::model::{Clip, Note, Source, Track};
use crate::time::{Meter, TICKS, Tempo, Tick, TimeMap};
use serde_json::Value;
use std::io::Read;
use std::sync::Arc;

/// 読める拡張子
pub const EXTS: [&str; 5] = ["svp", "vsqx", "vpr", "ust", "ustx"];

pub fn read(ext: &str, data: &[u8]) -> Result<Imported> {
    let r = match ext.to_ascii_lowercase().as_str() {
        "svp" => svp(data),
        "vsqx" => vsqx(data),
        "vpr" => vpr(data),
        "ust" => ust(data),
        _ => ustx(data),
    };
    r.ok_or_else(|| tr!("歌声合成ソフトのデータとして読めませんでした").to_string())
}

/// 読んでいる途中のもの（時刻は、曲の頭からの 4 分音符の数）
#[derive(Default)]
struct Raw {
    name: String,
    tempo: Vec<(f64, f64)>,
    meter: Vec<Meter>,
    tracks: Vec<(String, Vec<(f64, f64, i64, String)>)>,
}

impl Raw {
    fn finish(mut self) -> Option<Imported> {
        self.tempo.retain(|t| (1.0..=1000.0).contains(&t.1));
        self.tempo.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.meter.retain(|m| m.num > 0 && m.den.is_power_of_two());
        let tick = |q: f64| ((q * TICKS as f64).round() as Tick).clamp(-LAST, LAST);
        let tempo: Vec<Tempo> = self.tempo.iter().map(|t| Tempo { at: tick(t.0).max(0), bpm: t.1, ramp: false }).collect();
        let map = TimeMap::new(&tempo, &self.meter);
        let make = |(name, notes): (String, Vec<(f64, f64, i64, String)>)| {
            let mut v: Vec<Note> = notes
                .into_iter()
                .filter(|n| n.1 > 0.0 && (0..=127).contains(&n.2))
                .filter_map(|(at, len, key, lyric)| Some(Note { lyric: Some(Arc::from(word(&lyric)?)), ..Note::new(tick(at), tick(len).max(1), key as u8, 100) }))
                .filter(|n| n.at >= 0)
                .collect();
            v.sort_by_key(|n| n.at);
            let start = map.bar_of(v.first()?.at).0;
            let end = v.iter().map(Note::end).max().map_or(0, |e| map.bar_of(e - 1).1);
            let c = Clip { name: name.clone(), ..Clip::notes(start, end - start, v.into_iter().map(|n| Note { at: n.at - start, ..n }).collect()) };
            Some(Track { name, source: Source::Synth { preset: "soft_lead".into(), values: Default::default() }, clips: vec![Arc::new(c)], ..Default::default() })
        };
        let tracks: Vec<Track> = std::mem::take(&mut self.tracks).into_iter().filter_map(make).collect();
        Some(Imported { name: self.name, tempo, meter: self.meter, tracks, ..Default::default() })
    }
}

/// 歌詞をそろえる。声を出さない音なら None
fn word(s: &str) -> Option<String> {
    let s = s.trim();
    // 前の音の母音を付けて書いたもの（「a か」「- さ」）は、後ろだけ
    let s = match s.split_once(' ') {
        Some((a, b)) if matches!(a, "-" | "a" | "i" | "u" | "e" | "o" | "n" | "N") && !b.trim().is_empty() => b.trim(),
        _ => s,
    };
    match s {
        "" | "R" | "r" | "rest" | "Rest" | "br" | "Br" | "BR" | "SP" | "AP" | "pau" | "sil" | "cl" | "息" | "吸" => None,
        "+" | "+~" | "+*" | "-" | "~" => Some("-".into()),
        _ => Some(s.into()),
    }
}

/// Synthesizer V: JSON。長さは、4 分音符 = 705600000
fn svp(data: &[u8]) -> Option<Imported> {
    const Q: f64 = 705_600_000.0;
    let end = data.iter().rposition(|b| *b == b'}')? + 1;
    let v: Value = serde_json::from_slice(data[..end].strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data[..end])).ok()?;
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut r = Raw::default();
    for t in list(&v["time"]["tempo"]) {
        r.tempo.push((t["position"].as_f64()? / Q, t["bpm"].as_f64()?));
    }
    for m in list(&v["time"]["meter"]) {
        r.meter.push(Meter { bar: m["index"].as_u64()? as u32, num: m["numerator"].as_u64()? as u8, den: m["denominator"].as_u64()? as u8 });
    }
    let library = list(&v["library"]);
    for t in v["tracks"].as_array()? {
        let mut notes = Vec::new();
        let mut add = |group: &Value, at: &Value| {
            let (shift, up) = (at["blickOffset"].as_f64().unwrap_or(0.0), at["pitchOffset"].as_f64().unwrap_or(0.0).round() as i64);
            for n in list(&group["notes"]) {
                if let (Some(a), Some(l), Some(k)) = (n["onset"].as_f64(), n["duration"].as_f64(), n["pitch"].as_i64()) {
                    notes.push(((a + shift) / Q, l / Q, k.saturating_add(up), n["lyrics"].as_str().unwrap_or("-").to_string()));
                }
            }
        };
        add(&t["mainGroup"], &t["mainRef"]);
        for g in list(&t["groups"]) {
            if let Some(x) = library.iter().find(|x| x["uuid"] == g["groupID"]) {
                add(x, &g);
            }
        }
        r.tracks.push((t["name"].as_str().unwrap_or_default().into(), notes));
    }
    r.finish()
}

/// VOCALOID 3・4: XML。頭の「前の小節」（ふつう 4 小節）は、曲の前なので除く
fn vsqx(data: &[u8]) -> Option<Imported> {
    let text = String::from_utf8_lossy(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data));
    let doc = roxmltree::Document::parse(&text).ok()?;
    type N<'a> = roxmltree::Node<'a, 'a>;
    fn get<'a>(n: N<'a>, names: &[&str]) -> Option<N<'a>> {
        n.children().find(|c| names.contains(&c.tag_name().name()))
    }
    fn num(n: N, names: &[&str]) -> Option<f64> {
        get(n, names)?.text()?.trim().parse().ok()
    }
    fn all<'a>(n: N<'a>, names: &'static [&'static str]) -> impl Iterator<Item = N<'a>> {
        n.children().filter(move |c| names.contains(&c.tag_name().name()))
    }
    let root = doc.root_element();
    let master = get(root, &["masterTrack"])?;
    let q = num(master, &["resolution"]).filter(|q| *q > 0.0).unwrap_or(480.0);
    let before = num(master, &["preMeasure"]).unwrap_or(0.0).max(0.0) as u32;
    let mut r = Raw::default();
    let mut meter = Vec::new();
    for m in all(master, &["timeSig"]) {
        meter.push(Meter { bar: num(m, &["posMes", "m"])? as u32, num: num(m, &["nume", "nu"])? as u8, den: num(m, &["denomi", "de"])? as u8 });
    }
    let skip = TimeMap::new(&[], &meter).bar_start(before as i64) as f64 / TICKS as f64;
    // 曲の頭より前のものは、頭に寄せる（いちばん後のものが残る）
    for m in meter {
        let bar = m.bar.saturating_sub(before);
        r.meter.retain(|x| x.bar != bar);
        r.meter.push(Meter { bar, ..m });
    }
    for t in all(master, &["tempo"]) {
        let at = (num(t, &["posTick", "t"])? / q - skip).max(0.0);
        r.tempo.retain(|x| x.0 != at);
        r.tempo.push((at, num(t, &["bpm", "v"])? / 100.0));
    }
    for t in all(root, &["vsTrack"]) {
        let mut notes = Vec::new();
        for p in all(t, &["musicalPart", "vsPart"]) {
            let at = num(p, &["posTick", "t"])?;
            for n in all(p, &["note"]) {
                let lyric = get(n, &["lyric", "y"]).and_then(|l| l.text()).unwrap_or("-");
                notes.push(((at + num(n, &["posTick", "t"])?) / q - skip, num(n, &["durTick", "dur"])? / q, num(n, &["noteNum", "n"])? as i64, lyric.to_string()));
            }
        }
        r.tracks.push((get(t, &["trackName", "name"]).and_then(|n| n.text()).unwrap_or_default().trim().into(), notes));
    }
    r.finish()
}

/// VOCALOID 5・6: ZIP の中の JSON
fn vpr(data: &[u8]) -> Option<Imported> {
    let v: Value = serde_json::from_slice(&unzip(data, "sequence.json")?).ok()?;
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut r = Raw { name: v["title"].as_str().unwrap_or_default().into(), ..Default::default() };
    let m = &v["masterTrack"];
    let global = &m["tempo"]["global"];
    if global["isEnabled"].as_bool() == Some(true) {
        r.tempo.push((0.0, global["value"].as_f64()? / 100.0));
    } else {
        r.tempo.extend(list(&m["tempo"]["events"]).iter().filter_map(|t| Some((t["pos"].as_f64()? / 480.0, t["value"].as_f64()? / 100.0))));
    }
    r.meter.extend(list(&m["timeSig"]["events"]).iter().filter_map(|t| Some(Meter { bar: t["bar"].as_u64()? as u32, num: t["numer"].as_u64()? as u8, den: t["denom"].as_u64()? as u8 })));
    for t in v["tracks"].as_array()? {
        let mut notes = Vec::new();
        for p in list(&t["parts"]) {
            let at = p["pos"].as_f64().unwrap_or(0.0);
            for n in list(&p["notes"]) {
                if let (Some(a), Some(l), Some(k)) = (n["pos"].as_f64(), n["duration"].as_f64(), n["number"].as_i64()) {
                    notes.push(((at + a) / 480.0, l / 480.0, k, n["lyric"].as_str().unwrap_or("-").to_string()));
                }
            }
        }
        r.tracks.push((t["name"].as_str().unwrap_or_default().into(), notes));
    }
    r.finish()
}

/// ZIP の中の、名前が `name` で終わるファイル
fn unzip(d: &[u8], name: &str) -> Option<Vec<u8>> {
    let u16 = |i: usize| Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32 = |i: usize| Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?) as usize);
    // 終わりの記録から、中身の一覧をたどる
    let end = d.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let (count, mut i) = (u16(end + 10)?, u32(end + 16)?);
    for _ in 0..count {
        if d.get(i..i + 4)? != b"PK\x01\x02" {
            return None;
        }
        let (method, size, n, extra, note, at) = (u16(i + 10)?, u32(i + 20)?, u16(i + 28)?, u16(i + 30)?, u16(i + 32)?, u32(i + 42)?);
        if d.get(i + 46..i + 46 + n)?.ends_with(name.as_bytes()) {
            let from = at + 30 + u16(at + 26)? + u16(at + 28)?;
            let body = d.get(from..from + size)?;
            if method == 0 {
                return Some(body.to_vec());
            }
            let mut out = Vec::new();
            // 壊れたファイルで、際限なく大きくならないように
            flate2::read::DeflateDecoder::new(body).take(1 << 29).read_to_end(&mut out).ok()?;
            return Some(out);
        }
        i += 46 + n + extra + note;
    }
    None
}

/// UTAU: 「名前=値」を並べた文字。音符が順に並び、時刻は前からの長さの合計
fn ust(data: &[u8]) -> Option<Imported> {
    let text = crate::midi::text(data);
    let mut r = Raw::default();
    let (mut at, mut name, mut notes) = (0.0, String::new(), Vec::new());
    let bpm = |v: &str| v.trim().replace(',', ".").parse::<f64>().ok();
    for part in text.split("[#").skip(1) {
        let (head, body) = part.split_once(']')?;
        let get = |k: &str| body.lines().find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('='));
        if head == "SETTING" {
            r.tempo.extend(get("Tempo").and_then(bpm).map(|b| (0.0, b)));
            name = get("ProjectName").unwrap_or_default().trim().to_string();
        } else if head.chars().all(|c| c.is_ascii_digit()) {
            let len = get("Length")?.trim().parse::<f64>().ok()? / 480.0;
            if let Some(b) = get("Tempo").and_then(bpm) {
                r.tempo.retain(|t| t.0 != at);
                r.tempo.push((at, b));
            }
            notes.push((at, len, get("NoteNum").and_then(|k| k.trim().parse().ok()).unwrap_or(60), get("Lyric").unwrap_or("R").to_string()));
            at += len;
        }
    }
    r.name = name.clone();
    r.tracks.push((name, notes));
    r.finish()
}

/// OpenUtau: YAML
fn ustx(data: &[u8]) -> Option<Imported> {
    let v = yaml::read(&String::from_utf8_lossy(data));
    let n = |v: &Value| v.as_str().and_then(|s| s.parse::<f64>().ok());
    let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let q = n(&v["resolution"]).filter(|q| *q > 0.0).unwrap_or(480.0);
    let mut r = Raw { name: s(&v["name"]), ..Default::default() };
    r.tempo.extend(list(&v["tempos"]).iter().filter_map(|t| Some((n(&t["position"])? / q, n(&t["bpm"])?))));
    if r.tempo.is_empty() {
        r.tempo.extend(n(&v["bpm"]).map(|b| (0.0, b)));
    }
    let meter = |t: &Value, bar: f64| Some(Meter { bar: bar as u32, num: n(&t["beat_per_bar"])? as u8, den: n(&t["beat_unit"])? as u8 });
    r.meter.extend(list(&v["time_signatures"]).iter().filter_map(|t| meter(t, n(&t["bar_position"])?)));
    if r.meter.is_empty() {
        r.meter.extend(meter(&v, 0.0));
    }
    let names: Vec<String> = list(&v["tracks"]).iter().map(|t| s(&t["track_name"])).collect();
    let mut tracks: Vec<(String, Vec<_>)> = names.into_iter().map(|n| (n, Vec::new())).collect();
    for p in v["voice_parts"].as_array()? {
        let (k, at) = (n(&p["track_no"]).unwrap_or(0.0) as usize, n(&p["position"]).unwrap_or(0.0));
        while tracks.len() <= k.min(999) {
            tracks.push((s(&p["name"]), Vec::new()));
        }
        for x in list(&p["notes"]) {
            if let (Some(a), Some(l), Some(t)) = (n(&x["position"]), n(&x["duration"]), n(&x["tone"])) {
                tracks[k.min(999)].1.push(((at + a) / q, l / q, t as i64, s(&x["lyric"])));
            }
        }
    }
    r.tracks = tracks;
    r.finish()
}

/// OpenUtau のファイルを読むだけの、小さな YAML。値は全部文字で返し、`{}`・`[]` で書いたものは読まない
mod yaml {
    use serde_json::{Map, Value};

    type Lines<'a> = Vec<(usize, &'a str)>;

    pub fn read(text: &str) -> Value {
        let mut v: Lines = text.trim_start_matches('\u{feff}').lines().map(|l| (l.len() - l.trim_start().len(), l.trim())).filter(|l| !l.1.is_empty() && !l.1.starts_with('#') && l.1 != "---").collect();
        let mut i = 0;
        block(&mut v, &mut i, 0)
    }

    fn block(v: &mut Lines, i: &mut usize, indent: usize) -> Value {
        if v.get(*i).is_some_and(|l| dash(l.1)) { list(v, i, indent) } else { map(v, i, indent) }
    }

    fn dash(s: &str) -> bool {
        s == "-" || s.starts_with("- ")
    }

    fn list(v: &mut Lines, i: &mut usize, indent: usize) -> Value {
        let mut out = Vec::new();
        while let Some((n, s)) = v.get(*i).copied() {
            if n != indent || !dash(s) {
                break;
            }
            let rest = s[1..].trim_start();
            if rest.is_empty() {
                *i += 1;
                let deep = v.get(*i).map_or(0, |l| l.0);
                out.push(if deep > indent { block(v, i, deep) } else { Value::Null });
            } else if key(rest).is_some() || dash(rest) {
                // 「- 名前: 値」: この行を、1 段深い行として読み直す
                let deep = n + s.len() - rest.len();
                v[*i] = (deep, rest);
                out.push(block(v, i, deep));
            } else {
                out.push(scalar(rest));
                *i += 1;
            }
        }
        Value::Array(out)
    }

    fn map(v: &mut Lines, i: &mut usize, indent: usize) -> Value {
        let mut out = Map::new();
        while let Some((n, s)) = v.get(*i).copied() {
            if n < indent || (n == indent && dash(s)) {
                break;
            }
            *i += 1;
            let Some((k, x)) = key(s).filter(|_| n == indent) else { continue };
            let next = v.get(*i).copied();
            let x = match next {
                _ if !x.is_empty() => scalar(x),
                Some((d, _)) if d > indent => block(v, i, d),
                // 一覧は、名前と同じ深さに書いてもよい
                Some((d, s)) if d == indent && dash(s) => list(v, i, d),
                _ => Value::Null,
            };
            out.insert(k.into(), x);
        }
        Value::Object(out)
    }

    /// 「名前: 値」
    fn key(s: &str) -> Option<(&str, &str)> {
        if s.starts_with(['"', '\'', '{', '[']) {
            return None;
        }
        match s.split_once(": ") {
            Some((k, v)) => Some((k, v.trim())),
            None => Some((s.strip_suffix(':')?, "")),
        }
    }

    fn scalar(s: &str) -> Value {
        if let Some(x) = s.strip_prefix('"') {
            return serde_json::from_str(s).unwrap_or_else(|_| Value::String(x.trim_end_matches('"').into()));
        }
        if let Some(x) = s.strip_prefix('\'') {
            return Value::String(x.strip_suffix('\'').unwrap_or(x).replace("''", "'"));
        }
        Value::String(s.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// (トラック, 頭から数えた 4 分音符, 長さ, 高さ, 歌詞)
    fn flat(m: &Imported) -> Vec<(String, f64, f64, u8, String)> {
        m.tracks.iter().flat_map(|t| t.clips.iter().flat_map(|c| c.as_notes().unwrap().list.iter().map(|n| (t.name.clone(), (c.at + n.at) as f64 / TICKS as f64, n.len as f64 / TICKS as f64, n.key, n.lyric.as_deref().unwrap_or("").to_string())).collect::<Vec<_>>())).collect()
    }

    fn row(t: &str, at: f64, len: f64, key: u8, w: &str) -> (String, f64, f64, u8, String) {
        (t.into(), at, len, key, w.into())
    }

    #[test]
    fn synthesizer_v() {
        let q = 705_600_000i64;
        let v = json!({
            "version": 113,
            "time": { "meter": [{ "index": 0, "numerator": 3, "denominator": 4 }], "tempo": [{ "position": 0, "bpm": 98.5 }, { "position": q * 4, "bpm": 120.0 }] },
            "library": [{ "uuid": "g1", "name": "サビ", "notes": [{ "onset": 0, "duration": q, "lyrics": "ら", "pitch": 60 }] }],
            "tracks": [{ "name": "歌", "mainGroup": { "notes": [{ "onset": q * 3, "duration": q / 2, "lyrics": "さ", "pitch": 64 }, { "onset": q * 7 / 2, "duration": q / 2, "lyrics": "-", "pitch": 65 }, { "onset": q * 4, "duration": q, "lyrics": "br", "pitch": 65 }] },
                "mainRef": { "blickOffset": 0, "pitchOffset": 0 }, "groups": [{ "groupID": "g1", "blickOffset": q * 6, "pitchOffset": 12 }] }]
        });
        // ファイルの終わりに 0 が 1 つ付く
        let mut d = v.to_string().into_bytes();
        d.push(0);
        let m = read("svp", &d).unwrap();
        assert_eq!(m.tempo.iter().map(|t| (t.at, t.bpm)).collect::<Vec<_>>(), [(0, 98.5), (TICKS * 4, 120.0)]);
        assert_eq!(m.meter, [Meter { bar: 0, num: 3, den: 4 }]);
        assert_eq!(flat(&m), [row("歌", 3.0, 0.5, 64, "さ"), row("歌", 3.5, 0.5, 65, "-"), row("歌", 6.0, 1.0, 72, "ら")]);
        assert_eq!(m.tracks[0].clips[0].at, TICKS * 3);
        assert!(read("svp", b"{}").is_err() && read("svp", b"x").is_err());
    }

    #[test]
    fn vocaloid() {
        // 4: 短い名前。頭の 1 小節は曲の前
        let x = r#"<?xml version="1.0" encoding="UTF-8" standalone="no"?><vsq4 xmlns="http://www.yamaha.co.jp/vocaloid/schema/vsq4/"><masterTrack><seqName><![CDATA[a]]></seqName><resolution>480</resolution><preMeasure>1</preMeasure><timeSig><m>0</m><nu>4</nu><de>4</de></timeSig><tempo><t>0</t><v>12000</v></tempo><tempo><t>3840</t><v>9050</v></tempo></masterTrack><vsTrack><tNo>0</tNo><name><![CDATA[初音]]></name><vsPart><t>1920</t><playTime>1920</playTime><note><t>480</t><dur>240</dur><n>69</n><v>64</v><y><![CDATA[み]]></y><p>m i</p></note></vsPart></vsTrack></vsq4>"#;
        let m = read("vsqx", x.as_bytes()).unwrap();
        assert_eq!(m.tempo.iter().map(|t| (t.at, t.bpm)).collect::<Vec<_>>(), [(0, 120.0), (TICKS * 4, 90.5)]);
        assert_eq!(flat(&m), [row("初音", 1.0, 0.5, 69, "み")]);
        // `<?xml` のすぐあとは、改行やタブでもよい (XML を読むクレートの版によっては、半角空白でないと読めない)
        for c in ["\n", "\t", "\r\n"] {
            let y = x.replacen("<?xml ", &format!("<?xml{c}"), 1);
            assert_ne!(x, y);
            assert_eq!(flat(&read("vsqx", y.as_bytes()).unwrap()), flat(&m), "{c:?}");
        }
        // 3: 長い名前
        let x = r#"<vsq3><masterTrack><resolution>480</resolution><preMeasure>4</preMeasure><timeSig><posMes>0</posMes><nume>4</nume><denomi>4</denomi></timeSig><tempo><posTick>0</posTick><bpm>10000</bpm></tempo></masterTrack><vsTrack><vsTrackNo>0</vsTrackNo><trackName>A</trackName><musicalPart><posTick>7680</posTick><note><posTick>0</posTick><durTick>480</durTick><noteNum>60</noteNum><velocity>64</velocity><lyric>あ</lyric></note></musicalPart></vsTrack></vsq3>"#;
        assert_eq!(flat(&read("vsqx", x.as_bytes()).unwrap()), [row("A", 0.0, 1.0, 60, "あ")]);
        // 5・6: ZIP に入った JSON（圧縮したものと、そのままのもの）
        let v = json!({ "title": "曲", "masterTrack": { "tempo": { "global": { "isEnabled": false, "value": 12000 }, "events": [{ "pos": 0, "value": 14025 }] }, "timeSig": { "events": [{ "bar": 0, "numer": 6, "denom": 8 }] } },
            "tracks": [{ "type": 0, "name": "V", "parts": [{ "pos": 960, "notes": [{ "lyric": "ど", "pos": 240, "duration": 480, "number": 62, "velocity": 64 }] }] }, { "type": 1, "name": "伴奏", "parts": [{ "pos": 0 }] }] });
        for deflate in [true, false] {
            let body = v.to_string().into_bytes();
            let packed = if deflate { let mut e = flate2::read::DeflateEncoder::new(&body[..], flate2::Compression::default()); let mut o = Vec::new(); e.read_to_end(&mut o).unwrap(); o } else { body.clone() };
            let name = b"Project/sequence.json";
            let le = |v: &[(usize, usize)]| v.iter().flat_map(|(x, n)| x.to_le_bytes()[..*n].to_vec()).collect::<Vec<u8>>();
            let method = if deflate { 8 } else { 0 };
            let mut z = b"PK\x03\x04".to_vec();
            z.extend(le(&[(20, 2), (0, 2), (method, 2), (0, 4), (0, 4), (packed.len(), 4), (body.len(), 4), (name.len(), 2), (0, 2)]));
            z.extend(name);
            z.extend(&packed);
            let dir = z.len();
            z.extend(b"PK\x01\x02");
            z.extend(le(&[(20, 2), (20, 2), (0, 2), (method, 2), (0, 4), (0, 4), (packed.len(), 4), (body.len(), 4), (name.len(), 2), (0, 2), (0, 2), (0, 2), (0, 2), (0, 4), (0, 4)]));
            z.extend(name);
            let size = z.len() - dir;
            z.extend(b"PK\x05\x06");
            z.extend(le(&[(0, 2), (0, 2), (1, 2), (1, 2), (size, 4), (dir, 4), (0, 2)]));
            let m = read("vpr", &z).unwrap();
            assert_eq!((m.name.as_str(), m.tempo[0].bpm, m.meter[0]), ("曲", 140.25, Meter { bar: 0, num: 6, den: 8 }));
            assert_eq!(flat(&m), [row("V", 2.5, 1.0, 62, "ど")]);
        }
    }

    #[test]
    fn utau() {
        // 「さくら」を Shift_JIS で
        let mut d = b"[#VERSION]\r\nUST Version1.2\r\n[#SETTING]\r\nTempo=120,00\r\nTracks=1\r\n[#0000]\r\nLength=480\r\nLyric=R\r\nNoteNum=60\r\n[#0001]\r\nLength=240\r\nLyric=".to_vec();
        d.extend(b"- \x82\xb3\r\nNoteNum=64\r\n[#0002]\r\nLength=960\r\nLyric=a \x82\xad\r\nNoteNum=65\r\nTempo=90\r\n[#TRACKEND]\r\n");
        let m = read("ust", &d).unwrap();
        assert_eq!(m.tempo.iter().map(|t| (t.at, t.bpm)).collect::<Vec<_>>(), [(0, 120.0), (TICKS * 3 / 2, 90.0)]);
        assert_eq!(flat(&m), [row("", 1.0, 0.5, 64, "さ"), row("", 1.5, 2.0, 65, "く")]);

        let y = "name: 試し\nresolution: 480\ntime_signatures:\n- bar_position: 0\n  beat_per_bar: 4\n  beat_unit: 4\ntempos:\n- position: 0\n  bpm: 128.5\ntracks:\n- singer: x\n  track_name: 'メ''イン'\n  mute: false\nvoice_parts:\n- duration: 1920\n  name: New Part\n  track_no: 0\n  position: 1920\n  notes:\n  - position: 480\n    duration: 480\n    tone: 60\n    lyric: a\n    pitch:\n      data:\n      - {x: -40, y: 0, shape: io}\n      snap_first: true\n    vibrato: {length: 0, period: 175}\n    phoneme_expressions: []\n  - position: 960\n    duration: 240\n    tone: 62\n    lyric: \"\\u3089\"\n  - position: 1200\n    duration: 240\n    tone: 62\n    lyric: +~\n  curves: []\nwave_parts: []\n";
        let m = read("ustx", y.as_bytes()).unwrap();
        assert_eq!((m.name.as_str(), m.tempo[0].bpm), ("試し", 128.5));
        assert_eq!(flat(&m), [row("メ'イン", 5.0, 1.0, 60, "a"), row("メ'イン", 6.0, 0.5, 62, "ら"), row("メ'イン", 6.5, 0.5, 62, "-")]);
    }
}

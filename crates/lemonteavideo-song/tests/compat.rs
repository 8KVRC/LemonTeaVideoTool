//! 公開した版 (1.1.0 以降) で保存した作曲プロジェクト (`.ltvsong`) の互換の試験。約束は動画のプロジェクトと同じ（docs/PROJECT_FORMAT.md）。
//!
//! `tests/fixtures/v<版>/` は、その版で保存した曲と、そのときの中身・名前の控え。**公開したあとは書き換えない**。
//! 新しい版を公開する直前に、その版のフォルダを足す（どの試験も、あるすべての版のフォルダを確かめる）。
//! 形式を変えてここが落ちたら、凍結したファイルを直すのではなく、古いファイルを読む変換を足す。
//!
//! - `every_struct.ltvsong`: 全部の種類のものを入れ、どの項目もはじめの値でないもの
//! - `defaults.ltvsong`: 省ける項目を全部省いたもの（はじめの値が変わらないことを確かめる）
//! - `song.ltvsong`: アプリの編集コマンドで作った、ふつうの曲
//! - `*.expanded.txt`: その版で開いた中身（`{:#?}`。省いた項目のはじめの値も入る）
//! - `catalog.json`: 選ぶ値の名前・音階・コードの音
//!
//! 内蔵のエフェクトと音色の値は、`lemonteavideo-sound` の `tests/compat.rs` が見る。
//! 今の版の凍結（公開の直前だけ）: `freeze`（ふだんは飛ばす）

#![recursion_limit = "256"]

use lemonteavideo_song::backing::{self, Role};
use lemonteavideo_song::theory::KINDS;
use lemonteavideo_song::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// 凍結した版のフォルダすべて
fn dirs() -> Vec<PathBuf> {
    let version = |p: &Path| -> Option<Vec<u32>> { p.file_name()?.to_str()?.strip_prefix('v')?.split('.').map(|x| x.parse().ok()).collect() };
    let mut v: Vec<PathBuf> = std::fs::read_dir(root()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir() && version(p).is_some()).collect();
    v.sort_by_key(|p| version(p));
    assert!(v.first().is_some_and(|p| p.ends_with("v1.1.0")), "1.1.0 の凍結したファイルがない: {v:?}");
    v
}

fn songs() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for d in dirs() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == io::EXT)).collect();
        assert!(v.len() >= 3, "凍結したファイルが足りない: {}: {v:?}", d.display());
        v.sort();
        all.extend(v);
    }
    all
}

/// `old` の項目と値が、`new` にすべて同じ形で残っているか（足した項目はよい）。違えばその場所
fn superset(old: &Value, new: &Value, at: &str, out: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                // 保存した版の番号だけは、今の版になる
                if at.is_empty() && matches!(k.as_str(), "app_version" | "min_app_version") {
                    continue;
                }
                match b.get(k) {
                    Some(w) => superset(v, w, &format!("{at}/{k}"), out),
                    None => out.push(format!("{at}/{k} がなくなった")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().for_each(|(i, (v, w))| superset(v, w, &format!("{at}[{i}]"), out)),
        (Value::Number(a), Value::Number(b)) if a.as_f64() == b.as_f64() => {}
        _ if old == new => {}
        _ => out.push(format!("{at}: {old} → {new}")),
    }
}

/// `old` の行が `new` に同じ順ですべてあるか（足した行はよい）。なければ最初に見つからなかった行
fn lines_kept(old: &str, new: &str) -> std::result::Result<(), String> {
    let mut it = new.lines();
    for (n, l) in old.lines().enumerate() {
        if !it.any(|m| m == l) {
            return Err(format!("{} 行目 {l:?}", n + 1));
        }
    }
    Ok(())
}

fn expanded(s: &Song) -> String {
    format!("{s:#?}\n")
}

/// この版が知らない項目があるか（公開した版のファイルにあってはいけない。項目を読まなくなったのに、試験が通ってしまわないように）
fn unknown(s: &Song) -> Vec<String> {
    let mut v: Vec<String> = s.rest.iter().map(|(at, m)| format!("{at}: {:?}", m.keys().collect::<Vec<_>>())).collect();
    let text = expanded(s);
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if t.starts_with("extra: ") && t != "extra: {}," && t != "extra: None," {
            v.push(lines[i..lines.len().min(i + 4)].iter().map(|l| l.trim()).collect::<Vec<_>>().join(" "));
        }
    }
    v
}

/// 公開した版の曲はどれも開け、知らない項目がなく、値を直さずに、保存し直しても項目と値が同じ形で残る
#[test]
fn songs_load_and_keep_their_fields() {
    for path in songs() {
        let name = path.display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let s = io::from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(unknown(&s).is_empty(), "{name}: この版が知らない項目がある (読まなくなった?):\n{}", unknown(&s).join("\n"));
        assert!(!s.mended, "{name}: 値が範囲の外になった");
        let saved = io::to_string(&s);
        assert_eq!(io::from_str(&saved).unwrap(), s, "{name}: 保存し直して開くと中身が変わる");
        let mut diff = Vec::new();
        superset(&serde_json::from_str(&text).unwrap(), &serde_json::from_str(&saved).unwrap(), "", &mut diff);
        assert!(diff.is_empty(), "{name}: 保存し直すと、その版の項目が変わる:\n{}", diff.join("\n"));
    }
}

/// 開いたときの中身（省いた項目のはじめの値も含む）が、その版と同じ（足した項目はよい）
#[test]
fn songs_mean_the_same() {
    for path in songs() {
        let want = std::fs::read_to_string(path.with_extension("expanded.txt")).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let got = expanded(&io::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap());
        // Windows のほかでは、Windows の絶対パスの区切りを `/` にして持つ（`core::io::from_windows_path`）
        let one = |s: String| if cfg!(windows) { s } else { s.replace("\\\\", "/") };
        let (want, got) = (one(want), one(got));
        if let Err(at) = lines_kept(&want, &got) {
            panic!("{}: 開いた中身が、保存した版と違う (はじめの値・意味が変わった?): {at}", path.display());
        }
    }
}

fn names<T: serde::Serialize>(items: impl IntoIterator<Item = T>) -> Value {
    items.into_iter().map(|v| serde_json::to_value(v).unwrap()).collect()
}

fn catalog() -> Value {
    json!({
        "ticks": TICKS,
        "track_kind": names([TrackKind::Notes, TrackKind::Audio, TrackKind::Bus]),
        "section_kind": names(SectionKind::ALL),
        "stretch": names(Stretch::ALL),
        "processing": names(Processing::ALL),
        "scale": Scale::ALL.iter().map(|s| (serde_json::to_value(s).unwrap().as_str().unwrap().to_string(), json!(s.steps()))).collect::<Map<_, _>>(),
        "chord": KINDS.iter().map(|k| (k.id.to_string(), json!(k.notes))).collect::<Map<_, _>>(),
        "tags": TAGS.iter().map(|t| t.0).collect::<Vec<_>>(),
        "style": backing::STYLES.iter().map(|s| s.id).collect::<Vec<_>>(),
        "part": names(Role::ALL),
        "slicer_long": names(slicer::Long::ALL),
        "slicer_after": names(slicer::After::ALL),
        "screen": names(slicer::Screen::ALL),
    })
}

/// 選ぶ値の名前・音階・コードが、公開した版と同じ意味で読める
#[test]
fn names_are_kept() {
    fn each<T: serde::de::DeserializeOwned + serde::Serialize>(want: &Value, name: &str) {
        for v in want[name].as_array().unwrap_or_else(|| panic!("{name}")) {
            let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name} の {v} が読めない: {e}"));
            assert_eq!(&serde_json::to_value(t).unwrap(), v, "{name} の {v} の書き方が変わった");
        }
    }
    for d in dirs() {
        let want: Value = serde_json::from_str(&std::fs::read_to_string(d.join("catalog.json")).unwrap()).unwrap();
        assert_eq!(want["ticks"], TICKS, "時刻の単位が変わった");
        each::<TrackKind>(&want, "track_kind");
        each::<SectionKind>(&want, "section_kind");
        each::<Stretch>(&want, "stretch");
        each::<Processing>(&want, "processing");
        each::<Role>(&want, "part");
        // 1.1.1 から
        if want.get("screen").is_some() {
            each::<slicer::Long>(&want, "slicer_long");
            each::<slicer::After>(&want, "slicer_after");
            each::<slicer::Screen>(&want, "screen");
        }
        for (k, notes) in want["scale"].as_object().unwrap() {
            let s: Scale = serde_json::from_value(json!(k)).unwrap_or_else(|e| panic!("音階 {k} が読めない: {e}"));
            assert_eq!((serde_json::to_value(s).unwrap(), json!(s.steps())), (json!(k), notes.clone()), "音階 {k} が変わった");
        }
        for (k, notes) in want["chord"].as_object().unwrap() {
            let c = Chord::parse(&format!("C{k}")).unwrap_or_else(|| panic!("コード C{k} が読めない"));
            assert_eq!((c.name(false), json!(c.info().notes)), (format!("C{k}"), notes.clone()), "コード C{k} が変わった");
        }
        for t in want["tags"].as_array().unwrap() {
            assert!(TAGS.iter().any(|x| t == x.0), "曲の情報の {t} がなくなった");
        }
        for s in want["style"].as_array().unwrap() {
            assert!(backing::style(s.as_str().unwrap()).is_some(), "伴奏のスタイル {s} がなくなった (作り直しができなくなる)");
        }
    }
}

// ---- 作り直し（公開の前だけ） ------------------------------------------------------------------------

/// 全部の種類のものを 1 つずつは入れ、どの項目もはじめの値でない曲
fn every_struct() -> Value {
    let plugin = |id: &str| {
        json!({
            "id": id, "name": "プラグイン", "enabled": false, "params": { "12": 0.25 }, "text": { "path": "D:\\rec\\ir.wav" },
            "keyframes": { "12": [{ "time": "1", "value": 0.0, "interp": "bezier", "handles": [0.25, 0.1, 0.75, 0.9] }] }, "state": "AAEC", "channel_mode": "pairs"
        })
    };
    let ara = json!({ "archive": "com.example.archive.1", "source": "m1:1", "name": "c9", "data": "eJwDAAAAAAE=" });
    let voice = json!({ "notes": [
        { "id": 1, "from": 0.75, "to": 1.25, "found": 60.12, "pitch": 62.0, "shift": 0.05, "scale": 1.2, "drift": 0.5, "vibrato": 0.25, "formant": -1.0, "gain_db": 2.0, "mute": true },
        { "id": 2, "from": 1.25, "to": 1.75, "found": 64.5, "pitch": 64.5 }
    ] });
    let eq = json!({ "id": 3, "on": false, "kind": "eq", "values": { "low_db": 3.0, "high_db": -2.5 } });
    let clips = json!([{
        "id": "c1", "at": 15360, "name": "A メロ", "color": "#ff8800", "mute": true, "made": { "style": "pop", "part": "chords", "seed": 7, "edited": true },
        "notes": {
            "len": 61440, "cycle": 15360, "top": 90,
            "list": [[1, 0, 1920, 60, 100], [2, 1920, 1920, 64, 80, { "lyric": "ら", "mute": true, "cents": 12.5 }]],
            "controls": { "cc1": [[0, 0.0], [1920, 64.0, "hold"], [3840, 127.0, 0.5]], "bend": [[0, -1.5]], "pressure": [[0, 10.0]] }
        }
    }]);
    json!({
        "format": "lemonteavideo.song", "schema_version": 1, "name": "全部の種類", "next_id": 50,
        "settings": { "sample_rate": 96000, "audio_processing": "float64", "end": 245760, "tail": 3.5, "tuning": 442.0, "screen": "split" },
        "tempo": [{ "at": 0, "bpm": 120.0, "ramp": true }, { "at": 30720, "bpm": 140.5 }],
        "meter": [{ "bar": 0, "num": 4, "den": 4 }, { "bar": 4, "num": 6, "den": 8 }],
        "keys": [{ "at": 0, "tonic": 9, "scale": "harmonic_minor" }, { "at": 30720, "tonic": 3, "scale": "major" }],
        "chords": [{ "at": 0, "len": 15360, "chord": "Am7/G" }, { "at": 15360, "len": 7680, "chord": "F#m7b5" }],
        "sections": [{ "at": 0, "kind": "intro" }, { "at": 15360, "kind": "chorus", "name": "ラストサビ" }],
        "markers": [{ "at": 7680, "name": "ここ" }],
        "media": [{
            "id": "m1", "path": "D:\\rec\\歌.wav", "relative_path": "歌.wav", "home_path": "E:\\歌.wav", "fingerprint": { "size": 1234, "sample_hash": "abcd" },
            "secs": 30.5, "rate": 48000, "channels": 2, "codec": "pcm_s24le", "video": { "width": 1920, "height": 1080, "rate": "60000/1001" }
        }],
        "ara": [{ "archive": "com.example.archive.1", "source": "m1:1", "name": "s1", "stamp": "0123", "data": "eJwDAAAAAAE=" }],
        "tracks": [
            { "id": "t1", "name": "ピアノ", "kind": "notes", "color": "#112233", "source": { "type": "gm", "program": 4, "bank": 8, "drums": true }, "clips": clips, "channel": {}, "part": "chords" },
            { "id": "t2", "name": "ギター", "kind": "notes", "channel": {}, "source": {
                "type": "file", "path": "D:\\rec\\guitar.sf2", "relative_path": "guitar.sf2", "home_path": "E:\\guitar.sf2", "bank": 1, "program": 27, "name": "クリーン", "drums": true, "values": { "attack": 0.5 } } },
            { "id": "t3", "name": "シンセ", "kind": "notes", "channel": {}, "source": { "type": "synth", "preset": "bell", "values": { "cutoff": 4000.0 } } },
            { "id": "t4", "name": "音源", "kind": "notes", "channel": {}, "source": { "type": "plugin", "plugin": plugin("vst3:inst") } },
            { "id": "t8", "name": "スライサー", "kind": "notes", "channel": {}, "source": { "type": "slicer", "slicer": {
                "slices": [
                    { "id": 1, "media": "m1", "from": 1.25, "secs": 0.5, "keys": [36, 36], "gain_db": -3.0, "name": "あ", "reverse": true },
                    { "id": 2, "media": "m1", "from": 2.0, "secs": 0.75, "keys": [48, 72], "root": 57.25 }
                ],
                "stretch": "tape", "flat": true, "long": "hold", "whole": true, "film": { "on": false, "flip": true, "after": "clear" }
            } } },
            {
                "id": "t5", "name": "歌", "kind": "audio", "fixed": true, "mic": { "id": "{0.0.1.00000000}.{abc}", "name": "マイク", "only": 1 },
                "clips": [{ "id": "c2", "at": 0, "audio": {
                    "media": "m1", "stream": 1, "from": 0.5, "secs": 2.0, "gain_db": -3.0, "fade_in": 0.1, "fade_out": 0.2, "pad": [0.25, 0.5], "speed": 1.25, "bpm": 128.0, "pitch": -2.0, "stretch": "voice",
                    "reverse": true, "voice": voice, "ara": ara,
                    "takes": [
                        { "media": "m1", "stream": 1, "base": 0.5, "speed": 1.25, "gain_db": 1.0, "pitch": 1.0, "voice": voice, "ara": ara },
                        { "media": "m1", "stream": 1, "base": 0.5, "speed": 1.25, "gain_db": -3.0, "pitch": -2.0, "voice": voice, "ara": ara }
                    ], "take": 1
                } }],
                "channel": {
                    "gain_db": -6.0, "pan": -30.0, "width": 0.5, "mute": true, "solo": true, "invert": true, "cue": true, "output": "t6",
                    "inserts": [{ "id": 1, "plugin": plugin("vst3:pitch"), "ara": true }, eq],
                    "sends": [{ "to": "t7", "gain_db": -12.0, "pre": true, "on": false }]
                },
                "lanes": [
                    { "param": "gain", "on": false, "points": [[0, -60.0], [3840, 0.0, "hold"], [7680, -6.0, -0.5]] },
                    { "param": "send:0", "points": [[0, -12.0]] },
                    { "param": "fx:3:low_db", "points": [[0, 1.0]] }
                ]
            },
            { "id": "t6", "name": "歌のバス", "kind": "bus", "channel": { "gain_db": 1.5 } },
            { "id": "t7", "name": "リバーブ", "kind": "bus", "channel": { "inserts": [{ "id": 1, "kind": "reverb", "values": { "mix": 100.0 } }] } }
        ],
        "master": { "gain_db": -1.0, "inserts": [{ "id": 1, "kind": "limiter", "values": { "ceiling": -1.0 } }] },
        "master_lanes": [{ "param": "gain", "points": [[0, 0.0], [3840, -60.0]] }],
        "cue": { "gain_db": -3.0, "click": { "on": true, "gain_db": -9.0, "accent": false, "count_in": 2, "divide": 3 } },
        "tags": { "title": "曲名", "artist": "アーティスト", "album": "アルバム", "album_artist": "アルバムアーティスト", "composer": "作曲", "lyricist": "作詞", "genre": "Pop", "date": "2026", "track": "1", "comment": "コメント" },
        "cover": { "path": "D:\\rec\\cover.png", "relative_path": "cover.png", "home_path": "E:\\cover.png" },
        "view": { "open": "c1" }
    })
}

/// 省ける項目を、全部省いた曲
fn defaults() -> Value {
    json!({
        "format": "lemonteavideo.song", "schema_version": 1, "next_id": 20,
        "settings": {}, "cue": { "click": {} }, "master": {},
        "tempo": [{ "at": 0, "bpm": 100.0 }], "meter": [{ "bar": 0, "num": 3, "den": 4 }], "keys": [{ "tonic": 0 }], "chords": [{ "at": 0, "len": 3840, "chord": "C" }],
        "sections": [{ "at": 0, "kind": "verse" }], "markers": [{ "at": 0 }],
        "media": [{ "id": "m1", "path": "D:\\rec\\歌.wav" }], "cover": { "path": "D:\\rec\\cover.png" }, "ara": [{ "archive": "x", "data": "AA==" }],
        "tracks": [
            { "id": "t1" },
            { "id": "t2", "source": { "type": "gm" }, "clips": [{ "id": "c1", "at": 0, "notes": { "len": 3840 }, "made": { "style": "pop", "part": "bass" } }] },
            { "id": "t3", "source": { "type": "file", "path": "D:\\rec\\guitar.sf2" } },
            { "id": "t4", "source": { "type": "synth", "preset": "bell" } },
            { "id": "t5", "source": { "type": "plugin", "plugin": { "id": "clap:inst" } } },
            { "id": "t8", "source": { "type": "slicer", "slicer": { "slices": [{ "id": 1, "media": "m1", "from": 0.0, "secs": 1.0, "keys": [36, 36] }] } } },
            {
                "id": "t6", "kind": "audio", "mic": {},
                "clips": [
                    { "id": "c2", "at": 0, "audio": { "media": "m1", "secs": 2.0, "voice": { "notes": [{ "id": 1, "from": 0.0, "to": 1.0, "found": 60.0, "pitch": 60.0 }] } } },
                    { "id": "c3", "at": 15360, "audio": { "media": "m1", "secs": 2.0, "takes": [{ "media": "m1", "base": 0.0 }, { "media": "m1", "base": 5.0 }] } }
                ],
                "channel": { "inserts": [{ "id": 1, "kind": "eq" }, { "id": 2, "plugin": { "id": "clap:fx" } }], "sends": [{ "to": "t7" }] }, "lanes": [{ "param": "gain" }]
            },
            { "id": "t7", "kind": "bus" }
        ]
    })
}

/// アプリの編集コマンドで作った、ふつうの曲（コードと伴奏・メロディーと歌詞・歌の録音・リバーブのバス）
fn ordinary() -> Song {
    let bar = 4 * TICKS;
    let mut e = Editor::new(Song { name: "ふつうの曲".into(), ..Default::default() });
    let mut go = |ops: Vec<Op>| e.apply_all(ops).unwrap();
    let lyrics = ["ど", "れ", "み", "ふぁ", "そ", "ら", "し", "ど"];
    let melody = lyrics.iter().zip([60, 62, 64, 65, 67, 69, 71, 72]).enumerate().map(|(i, (l, k))| Note { id: i as u32 + 1, lyric: Some((*l).into()), ..Note::new(i as Tick * TICKS, TICKS - 240, k, 96) });
    go(vec![
        Op::SetTempo { tempo: vec![Tempo { at: 0, bpm: 104.0, ramp: false }] },
        Op::SetKeys { keys: vec![KeyAt { at: 0, key: Tonality { tonic: 0, scale: Scale::Major } }] },
        Op::SetChords { chords: ["C", "Am7", "FM7", "G7sus4"].iter().enumerate().map(|(i, c)| ChordAt { at: i as Tick * bar, len: bar, chord: Chord::parse(c).unwrap() }).collect(), from: None, to: None },
        Op::SetSections { sections: vec![Section { at: 0, kind: SectionKind::Verse, name: String::new() }, Section { at: 2 * bar, kind: SectionKind::Chorus, name: String::new() }] },
        Op::AddMedia { media: Media { path: "D:\\rec\\歌.wav".into(), secs: 12.0, rate: 48000, channels: 1, codec: "pcm_s24le".into(), ..Default::default() } },
        Op::AddTrack { track: Track { name: "メロディー".into(), source: Source::Gm { program: 73, bank: 0, drums: false }, clips: vec![Clip::notes(0, 2 * bar, melody.collect()).into()], ..Default::default() }, index: None },
        Op::AddTrack { track: Track { name: "リバーブ".into(), kind: TrackKind::Bus, ..Default::default() }, index: None },
    ]);
    let song = e.song().clone();
    let (media, bus) = (song.media[0].id.clone(), song.tracks[1].id.clone());
    let mut go = |ops: Vec<Op>| e.apply_all(ops).unwrap();
    go(backing::ops(&song, backing::style("pop").unwrap(), &Role::ALL, 0, 4 * bar, 1));
    go(vec![
        Op::SetInserts { track: bus.clone(), inserts: vec![Insert { id: 1, on: true, fx: Fx::Builtin { kind: "reverb".into(), values: Default::default() }, ara: false }] },
        Op::AddTrack {
            track: Track {
                name: "歌".into(),
                kind: TrackKind::Audio,
                clips: vec![Clip::audio(0, AudioClip::new(&media, 0.5, 9.0)).into()],
                channel: Channel { gain_db: -3.0, sends: vec![Send { to: bus, gain_db: -12.0, pre: false, on: true }], ..Default::default() },
                ..Default::default()
            },
            index: Some(0),
        },
    ]);
    e.song().as_ref().clone()
}

/// 凍結するファイル: 名前と、中身
fn made() -> Vec<(&'static str, String)> {
    let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap() + "\n";
    let every = every_struct();
    let mut diff = Vec::new();
    let text = io::to_string(&io::from_str(&every.to_string()).unwrap());
    superset(&every, &serde_json::from_str(&text).unwrap(), "", &mut diff);
    assert!(diff.is_empty(), "書いた項目がそのまま残らない:\n{}", diff.join("\n"));
    let mut omitted = defaults();
    for k in ["app_version", "min_app_version"] {
        omitted[k] = json!(env!("CARGO_PKG_VERSION"));
    }
    let list = vec![("every_struct", text), ("defaults", pretty(&omitted)), ("song", io::to_string(&ordinary()))];
    for (name, text) in &list {
        let s = io::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!s.mended && unknown(&s).is_empty(), "{name}: 直した {}、知らない項目 {:?}", s.mended, unknown(&s));
        assert_eq!(io::from_str(&io::to_string(&s)).unwrap(), s, "{name}: 保存し直すと変わる");
    }
    list
}

/// 凍結に使う曲が、いつでも作れて、そのまま開ける（公開の直前に初めて落ちないように）
#[test]
fn songs_can_be_frozen() {
    made();
    // 曲のどの項目も、`every_struct` に書いてある（型に足した項目を、入れ忘れないように）
    fn keys(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(m) => m.iter().for_each(|(k, v)| {
                out.insert(k.clone());
                keys(v, out);
            }),
            Value::Array(a) => a.iter().for_each(|v| keys(v, out)),
            _ => {}
        }
    }
    let every = every_struct();
    let mut written = BTreeSet::new();
    keys(&every, &mut written);
    // ファイルの項目ではないもの: 保存しない・知らない項目の置き場・並びや文字で書くもの
    let other = ["rest", "mended", "uid", "extra", "body", "fx", "key", "vel", "shape", "root", "bass"];
    let text = expanded(&io::from_str(&every.to_string()).unwrap());
    let fields: BTreeSet<&str> = text.lines().filter_map(|l| l.trim().split_once(": ").map(|(k, _)| k)).filter(|k| k.chars().all(|c| c.is_ascii_lowercase() || c == '_')).collect();
    let missed: Vec<&str> = fields.into_iter().filter(|k| !written.contains(*k) && !other.contains(k)).collect();
    assert!(missed.is_empty(), "every_struct に書いていない項目: {missed:?}");
}

/// 今の版の凍結したファイルを作る（公開の直前だけ。ふだんは飛ばす）。あるファイルは上書きしない
#[test]
#[ignore]
fn freeze() {
    let out = root().join(format!("v{}", env!("CARGO_PKG_VERSION")));
    std::fs::create_dir_all(&out).unwrap();
    let write = |name: String, text: &str| {
        let path = out.join(name);
        assert!(!path.exists(), "{} はもうある (凍結したファイルは書き換えない)", path.display());
        std::fs::write(&path, text).unwrap();
    };
    for (name, text) in made() {
        write(format!("{name}.expanded.txt"), &expanded(&io::from_str(&text).unwrap()));
        write(format!("{name}.{}", io::EXT), &text);
    }
    write("catalog.json".into(), &(serde_json::to_string_pretty(&catalog()).unwrap() + "\n"));
}

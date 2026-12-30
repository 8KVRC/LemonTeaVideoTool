//! 曲に保存される、内蔵のエフェクトと音色の値が、公開した版 (1.1.0 以降) と同じ意味で使えることの試験。
//!
//! 曲には、はじめの値と違う値だけが保存されることがある。はじめの値・音色の中身・選ぶ値の順番を変えると、前の版で作った曲の音が変わる。
//! `tests/fixtures/v<版>/sounds.json` は、その版の一覧の控え（**公開したあとは書き換えない**）。
//! 今の版の凍結（公開の直前だけ）: `freeze`（ふだんは飛ばす）。曲のファイルの方は、`lemonteavideo-song` の `tests/compat.rs`

#![recursion_limit = "256"]

use lemonteavideo_sound::fx::{self, Param, Scale};
use lemonteavideo_sound::synth;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// 選ぶ値の名前を、意味を変えずに言い換えたもの（前の名前, 今の名前）
const REWORDED: &[(&str, &str)] = &[];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn param(p: &Param, value: f64) -> Value {
    let scale = match p.scale {
        Scale::Linear => json!("linear"),
        Scale::Whole => json!("whole"),
        Scale::Log => json!("log"),
        Scale::Switch => json!("switch"),
        Scale::Choice(items) => json!(items),
    };
    json!({ "key": p.key, "lo": p.lo, "hi": p.hi, "value": value, "unit": p.unit, "scale": scale })
}

fn catalog() -> Value {
    json!({
        "fx": fx::KINDS.iter().map(|k| json!({ "id": k.id, "params": k.params.iter().map(|p| param(p, p.default)).collect::<Vec<_>>() })).collect::<Vec<_>>(),
        "synth": synth::PRESETS.iter().map(|s| json!({
            "id": s.id, "drums": s.is_drums(), "params": synth::params(s.id).iter().map(|p| param(p, s.value(p.key).unwrap_or(p.default))).collect::<Vec<_>>()
        })).collect::<Vec<_>>(),
        "note_len": fx::NOTE_LEN,
    })
}

fn same(what: &str, want: &Value, now: &Value) {
    for w in want["params"].as_array().unwrap() {
        let at = format!("{what} の {}", w["key"]);
        let n = now["params"].as_array().unwrap().iter().find(|n| n["key"] == w["key"]).unwrap_or_else(|| panic!("{at} がなくなった"));
        assert_eq!(n["value"], w["value"], "{at} のはじめの値が変わった");
        assert_eq!(n["unit"], w["unit"], "{at} の単位が変わった");
        let f = |v: &Value, k: &str| v[k].as_f64().unwrap();
        assert!(f(n, "lo") <= f(w, "lo") && f(n, "hi") >= f(w, "hi"), "{at} の範囲が狭くなった");
        match (w["scale"].as_array(), n["scale"].as_array()) {
            // 選ぶ値は番号で保存するので、後ろに足すだけ
            (Some(a), Some(b)) => {
                let ok = |(a, b): (&Value, &Value)| a == b || REWORDED.iter().any(|(x, y)| a == x && b == y);
                assert!(b.len() >= a.len() && a.iter().zip(b).all(ok), "{at} の選ぶ値は、後ろに足すだけ: {a:?} → {b:?}");
            }
            // つまみの動き方が変わると、オートメーションの間の値が変わる
            _ => assert_eq!(n["scale"], w["scale"], "{at} の動き方が変わった"),
        }
    }
}

#[test]
fn effects_and_sounds_are_kept() {
    let now = catalog();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    assert!(dirs.iter().any(|d| d.ends_with("v1.1.0")), "1.1.0 の控えがない: {dirs:?}");
    for d in dirs {
        let want: Value = serde_json::from_str(&std::fs::read_to_string(d.join("sounds.json")).unwrap()).unwrap();
        for list in ["fx", "synth"] {
            for w in want[list].as_array().unwrap() {
                let n = now[list].as_array().unwrap().iter().find(|n| n["id"] == w["id"]).unwrap_or_else(|| panic!("{list} の {} がなくなった", w["id"]));
                assert_eq!(n["drums"], w["drums"]);
                same(&format!("{list} {}", w["id"]), w, n);
            }
        }
        let (a, b) = (want["note_len"].as_array().unwrap(), now["note_len"].as_array().unwrap());
        assert!(b.len() >= a.len() && a[..] == b[..a.len()], "音の長さの選択は、後ろに足すだけ");
    }
}

/// 今の版の控えを作る（公開の直前だけ。ふだんは飛ばす）。あるファイルは上書きしない
#[test]
#[ignore]
fn freeze() {
    let out = root().join(format!("v{}", env!("CARGO_PKG_VERSION")));
    std::fs::create_dir_all(&out).unwrap();
    let path = out.join("sounds.json");
    assert!(!path.exists(), "{} はもうある (凍結したファイルは書き換えない)", path.display());
    std::fs::write(path, serde_json::to_string_pretty(&catalog()).unwrap() + "\n").unwrap();
}

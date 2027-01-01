//! 公開した版 (1.0.0 以降のリリース版すべて) のプロジェクトファイルの互換の試験（docs/PROJECT_FORMAT.md の「互換の試験」）。
//!
//! `tests/fixtures/v<版>/` は、その版で保存したファイルと、そのときの既定値・選択肢・名前の控え。**公開したあとは書き換えない**。
//! 新しい版を公開する直前に、その版のフォルダを足す（どの試験も、あるすべての版のフォルダを確かめる）。
//! 形式を変えてここが落ちたら、凍結したファイルを直すのではなく、古いファイルを読む変換を足す。
//!
//! - `*.ltvproj`: その版で保存したプロジェクト
//! - `*.expanded.txt`: そのファイルをその版で開いた中身（`{:#?}`。省略した項目の既定値も入る）
//! - `catalog.json`: エフェクトの種類・値・選択肢・既定値、キーフレームの名前、文字の値の一覧
//! - `every_struct.*`・`catalog_more.json`: 上にない構造体・選ぶ値・値の範囲（あとから足した。`freeze_v1_added`）
//! - `song_film.*`: 作曲プロジェクトのスライサーの映像のグループ（1.1.1 から。`freeze_v1_added`）
//! - `*.ltvanim`・`*.ltvtrans`・`*.ltvtext`: アニメーション 1 つだけのファイル（1.1.0 から）
//!
//! 作曲プロジェクト（`.ltvsong`）の方は、`lemonteavideo-song` の `tests/compat.rs`
//!
//! 今の版の凍結（公開の直前だけ）: `freeze_v1_fixtures`・`freeze_v1_added`（ふだんは飛ばす。`LTV_FREEZE_V1_SRC` に元のプロジェクトのフォルダ）

#![recursion_limit = "256"]

use lemonteavideo_core::html::{HtmlSound, HtmlVideo, ImageFormat};
use lemonteavideo_core::animation::{Animation, AnimationKind, ClipPlay, file, Ease, FillRule, GradientKind, InputKind, Play, Shape};
use lemonteavideo_core::effects::{self, BlendMode, EffectKind, ValueKind, VideoEffect};
use lemonteavideo_core::keyframe::{Interp, Keyframe, Param};
use lemonteavideo_core::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 今の版を凍結するフォルダ
fn dir() -> PathBuf {
    root().join(format!("v{}", lemonteavideo_core::APP_VERSION))
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// 凍結した版のフォルダすべて（`v1.0.0` など）
fn dirs() -> Vec<PathBuf> {
    let version = |p: &Path| {
        let n = p.file_name()?.to_str()?.strip_prefix('v')?.split('.').map(|x| x.parse::<u32>().ok()).collect::<Option<Vec<u32>>>()?;
        (n.len() == 3).then_some(n)
    };
    let mut v: Vec<PathBuf> = std::fs::read_dir(root()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir() && version(p).is_some()).collect();
    v.sort_by_key(|p| version(p));
    assert!(v.first().is_some_and(|p| p.ends_with("v1.0.0")), "1.0.0 の凍結したファイルがない: {v:?}");
    v
}

fn fixtures() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for d in dirs() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().and_then(|s| s.to_str()) == Some("ltvproj")).collect();
        assert!(v.len() >= 3, "凍結したファイルが足りない: {}: {v:?}", d.display());
        v.sort();
        all.extend(v);
    }
    all
}

/// 控え `name` を、版ごとに
fn snapshots(name: &str) -> Vec<Value> {
    dirs().iter().map(|d| serde_json::from_str(&std::fs::read_to_string(d.join(name)).unwrap_or_else(|e| panic!("{}/{name}: {e}", d.display()))).unwrap()).collect()
}

/// 保存のたびに変わる・この試験で比べない項目
const VOLATILE: &[&str] = &["written_by", "app_version", "min_app_version"];

/// `old` の項目と値が、`new` にすべて同じ形で残っているか（足した項目はよい）。違えばその場所
fn superset(old: &Value, new: &Value, at: &str, out: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                if at.is_empty() && VOLATILE.contains(&k.as_str()) {
                    continue;
                }
                match b.get(k) {
                    Some(w) => superset(v, w, &format!("{at}/{k}"), out),
                    None => out.push(format!("{at}/{k} がなくなった")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{at} の数が {} → {}", a.len(), b.len()));
                return;
            }
            for (i, (v, w)) in a.iter().zip(b).enumerate() {
                superset(v, w, &format!("{at}[{i}]"), out);
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            if a.as_f64() != b.as_f64() {
                out.push(format!("{at}: {a} → {b}"));
            }
        }
        (a, b) => {
            if a != b {
                out.push(format!("{at}: {a} → {b}"));
            }
        }
    }
}

/// `old` の行が `new` に同じ順ですべてあるか（足した行はよい）。なければ最初に見つからなかった行
fn lines_kept(old: &str, new: &str) -> Result<(), String> {
    let mut it = new.lines();
    for (n, l) in old.lines().enumerate() {
        if !it.any(|m| m == l) {
            return Err(format!("{} 行目 {l:?}", n + 1));
        }
    }
    Ok(())
}

/// この版が知らない項目（要素の `extra`。読まずに持っているだけのもの）。1.0.0 のファイルにあってはいけない
/// （項目を読まなくなったのに、試験が通ってしまわないように）
fn unknown_fields(p: &Project) -> Vec<String> {
    // 型の項目でなく `extra` に持つ決まりのもの: プラグインで読み込んだ素材の記録と、作曲プロジェクトのスライサーの映像（`song_film`。1.1.1 から）
    const KEPT: [&str; 7] = [io::IMPORTED_FROM, song_film::GROUP, song_film::TRACK, song_film::NOTE, song_film::LOOK, "song_made", "song_silent"];
    let mut out = Vec::new();
    let mut note = |what: String, m: &Map<String, Value>| {
        let keys: Vec<&String> = m.keys().filter(|k| !KEPT.contains(&k.as_str())).collect();
        if !keys.is_empty() {
            out.push(format!("{what}: {keys:?}"));
        }
    };
    note("プロジェクト".into(), &p.extra);
    note("プロジェクトの設定".into(), &p.settings.extra);
    if let Some(h) = &p.html {
        note("HTML への書き出しの設定".into(), &h.extra);
    }
    for m in &p.media {
        note(format!("素材 {}", m.id), &m.extra);
    }
    for t in &p.transcripts {
        note(format!("文字起こし {}", t.id), &t.extra);
    }
    for a in &p.animations {
        note(format!("アニメーション {}", a.id), &a.extra);
        for s in &a.symbols {
            note(format!("シンボル {}/{}", a.id, s.id), &s.extra);
            for l in &s.layers {
                note(format!("レイヤー {}/{}/{}", a.id, s.id, l.id), &l.extra);
                for c in &l.cels {
                    note(format!("絵 {}/{}/{}/{}", a.id, s.id, l.id, c.at), &c.extra);
                    c.items.iter().for_each(|i| note(format!("置いたもの {}/{}/{}/{} {:?}", a.id, s.id, l.id, c.at, i.id), &i.extra));
                    for i in c.items.iter() {
                        if let Shape::Other { kind, fields } = &i.shape {
                            note(format!("種類 {kind}"), fields);
                        }
                    }
                }
            }
        }
    }
    for s in &p.sequences {
        note(format!("タイムライン {}", s.id), &s.extra);
        note(format!("タイムライン {} の設定", s.id), &s.settings.extra);
        for t in &s.tracks {
            note(format!("トラック {}", t.id), &t.extra);
            for c in &t.clips {
                note(format!("クリップ {}", c.id), &c.extra);
            }
        }
    }
    out
}

fn expanded(p: &Project) -> String {
    let mut p = p.clone();
    p.written_by.clear();
    p.app_version.clear();
    p.min_app_version.clear();
    format!("{p:#?}\n")
}

/// 公開した版のファイルはどれも開け、知らない値がなく、開いて保存し直しても項目と値が同じ形で残る
#[test]
fn v1_files_load_and_keep_their_fields() {
    for path in fixtures() {
        let name = path.display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let (p, r) = io::load_from_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(r.kept_unknown.is_empty(), "{name}: 知らない値として退避した: {:?}", r.kept_unknown);
        let unknown = unknown_fields(&p);
        assert!(unknown.is_empty(), "{name}: この版が知らない項目がある (読まなくなった?):\n{}", unknown.join("\n"));
        assert!(!r.newer_than_app, "{name}");
        assert_eq!(r.original_version, 1, "{name}");
        let saved = io::to_string(&p);
        let (mut p2, _) = io::load_from_str(&saved).unwrap();
        // 保存した版の印だけは、今の版になる
        (p2.written_by, p2.app_version, p2.min_app_version) = (p.written_by.clone(), p.app_version.clone(), p.min_app_version.clone());
        assert_eq!(p, p2, "{name}: 保存し直して開くと中身が変わる");
        let old: Value = serde_json::from_str(&text).unwrap();
        let mut new: Value = serde_json::from_str(&saved).unwrap();
        for k in ["written_by", "app_version", "min_app_version"] {
            new[k] = old[k].clone();
        }
        let mut diff = Vec::new();
        superset(&old, &new, "", &mut diff);
        assert!(diff.is_empty(), "{name}: 保存し直すと、その版の項目が変わる:\n{}", diff.join("\n"));
    }
}

/// 開いたときの中身（省略した項目の既定値も含む）が、その版と同じ（足した項目はよい。既定値・意味の変更は失敗）
#[test]
fn v1_files_mean_the_same() {
    for path in fixtures() {
        let snap = path.with_extension("expanded.txt");
        let want = std::fs::read_to_string(&snap).unwrap_or_else(|e| panic!("{}: {e}", snap.display()));
        let (p, _) = io::load_from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // Windows のほかでは、Windows の絶対パスの区切りを `/` にして持つ（`io::from_windows_path`）
        let one = |s: String| if cfg!(windows) { s } else { s.replace("\\\\", "/") };
        let (want, got) = (one(want), one(expanded(&p)));
        if let Err(at) = lines_kept(&want, &got) {
            panic!("{}: 開いた中身が、保存した版と違う (既定値・意味が変わった?): {at}", path.display());
        }
    }
}

/// アニメーション 1 つだけのファイルも、公開した版のものはどれも、同じ中身で開け、書き直しても項目と値が残る
#[test]
fn animation_files_are_kept() {
    let mut seen = 0;
    for path in dirs().iter().flat_map(|d| std::fs::read_dir(d).unwrap().map(|e| e.unwrap().path())) {
        if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["ltvanim", "ltvtrans", "ltvtext"].contains(&e)) {
            continue;
        }
        let name = path.display().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut a = file::from_file(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        let want = std::fs::read_to_string(path.with_extension("expanded.txt")).unwrap_or_else(|e| panic!("{name}: {e}"));
        if let Err(at) = lines_kept(&want, &format!("{a:#?}\n")) {
            panic!("{name}: 開いた中身が、保存した版と違う: {at}");
        }
        // 同期するものは、入れる側が、どのタイムラインと同期するかを決める
        if a.kind == AnimationKind::Animation && a.timeline_id.is_none() {
            a.timeline_id = Some("s1".into());
        }
        let mut diff = Vec::new();
        superset(&serde_json::from_str(&text).unwrap(), &serde_json::from_str(&file::to_file(&a).unwrap()).unwrap(), "", &mut diff);
        assert!(diff.is_empty(), "{name}: 書き直すと、その版の項目が変わる:\n{}", diff.join("\n"));
        seen += 1;
    }
    assert!(seen >= 4, "凍結したファイルが足りない: {seen}");
}

/// `every_struct` のアニメーションを、1 つずつファイルにしたもの（名前と中身）
fn animation_files(p: &Project) -> Vec<(String, String)> {
    let one = |a: &Animation| {
        // 画像の素材を使ったものはファイルにできないので、画像だけを外す
        let mut v = serde_json::to_value(a).unwrap();
        fn drop_images(v: &mut Value) {
            match v {
                Value::Object(m) => m.values_mut().for_each(drop_images),
                Value::Array(a) => {
                    a.retain(|x| x["type"] != "image");
                    a.iter_mut().for_each(drop_images);
                }
                _ => {}
            }
        }
        drop_images(&mut v);
        let a: Animation = serde_json::from_value(v).unwrap();
        (format!("{}.{}", a.id, file::extension(a.kind)), file::to_file(&a).unwrap())
    };
    p.animations.iter().map(one).collect()
}

fn kind_name(k: ValueKind) -> Value {
    match k {
        ValueKind::Num => json!("num"),
        ValueKind::Color => json!("color"),
        ValueKind::Toggle => json!("toggle"),
        ValueKind::Choice(items) => json!({ "choice": items }),
    }
}

fn enum_strings<T: serde::Serialize>(items: impl IntoIterator<Item = T>) -> Value {
    Value::Array(items.into_iter().map(|v| serde_json::to_value(v).unwrap()).collect())
}

/// 今の版の一覧（`catalog.json` と同じ形）
fn catalog() -> Value {
    use lemonteavideo_core::color::InputSpace;
    use lemonteavideo_core::source::{Deinterlace, QualityMethod};
    let kinds: Vec<Value> = effects::KINDS
        .iter()
        .map(|k| {
            let values: Map<String, Value> = k.values.iter().map(|(n, v)| (n.to_string(), json!(v))).collect();
            json!({ "kind": serde_json::to_value(k.kind).unwrap(), "key": k.key, "text_only": k.text_only, "values": values })
        })
        .collect();
    let keys: Vec<Value> = effects::KEYS.iter().map(|k| json!({ "name": k.name, "kind": kind_name(k.kind) })).collect();
    let transitions = TransitionKind::VIDEO.iter().chain(&TransitionKind::AUDIO).map(|(k, _)| *k);
    let spaces = [ColorSpace::Bt709, ColorSpace::Bt601, ColorSpace::Bt2020, ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg];
    json!({
        "effect_kinds": kinds,
        "effect_keys": keys,
        "params": Param::ALL.iter().map(|p| p.key()).collect::<Vec<_>>(),
        "interps": Interp::ALL.iter().map(|i| i.key()).collect::<Vec<_>>(),
        "enums": {
            "blend": enum_strings(BlendMode::ALL.iter().map(|(b, _)| *b)),
            "transition": enum_strings(transitions),
            "color_space": enum_strings(spaces),
            "chroma": enum_strings(Chroma::ALL),
            "bit_depth": enum_strings(BitDepth::ALL),
            "audio_processing": enum_strings(AudioProcessing::ALL),
            "audio_layout": enum_strings(AudioLayout::ALL),
            "mastering_primaries": enum_strings(MasteringPrimaries::ALL),
            "deinterlace": enum_strings(Deinterlace::ALL),
            "quality_method": enum_strings(QualityMethod::ALL),
            "input_space": enum_strings(InputSpace::ALL),
        }
    })
}

/// エフェクトの種類・値の名前・選択肢・既定値、キーフレームの名前、文字の値が、公開した版と同じ意味で読める
#[test]
fn v1_catalog_is_kept() {
    snapshots("catalog.json").iter().for_each(check_catalog);
}

fn check_catalog(want: &Value) {
    use lemonteavideo_core::color::InputSpace;
    use lemonteavideo_core::source::{Deinterlace, QualityMethod};
    let now = catalog();
    // エフェクトの種類: 名前で読め、値の名前と既定値が同じ（足した値はよい）
    for k in want["effect_kinds"].as_array().unwrap() {
        let kind: EffectKind = serde_json::from_value(k["kind"].clone()).unwrap_or_else(|e| panic!("エフェクトの種類 {}: {e}", k["kind"]));
        let spec = kind.spec();
        assert_eq!(spec.key, k["key"].as_str().unwrap());
        assert_eq!(spec.text_only, k["text_only"].as_bool().unwrap(), "{}", spec.key);
        for (n, v) in k["values"].as_object().unwrap() {
            let cur = spec.values.iter().find(|(m, _)| m == n).unwrap_or_else(|| panic!("{} の値 {n} がなくなった", spec.key));
            assert_eq!(cur.1, v.as_f64().unwrap(), "{} の {n} の既定値が変わった", spec.key);
        }
    }
    // 値の名前: 同じ型で、選択肢は後ろに足すだけ
    for k in want["effect_keys"].as_array().unwrap() {
        let name = k["name"].as_str().unwrap();
        let cur = effects::key_spec(name).unwrap_or_else(|| panic!("値の名前 {name} がなくなった"));
        match (&k["kind"], kind_name(cur.kind)) {
            (Value::Object(o), Value::Object(n)) => {
                let (a, b) = (o["choice"].as_array().unwrap(), n["choice"].as_array().unwrap());
                assert!(b.len() >= a.len() && b[..a.len()] == a[..], "{name} の選択肢は後ろに足すだけ: {a:?} → {b:?}");
            }
            (a, b) => assert_eq!(a, &b, "{name} の型が変わった"),
        }
    }
    for p in want["params"].as_array().unwrap() {
        assert!(Param::from_key(p.as_str().unwrap()).is_some(), "キーフレームの名前 {p} が読めない");
    }
    for i in want["interps"].as_array().unwrap() {
        assert!(Interp::from_key(i.as_str().unwrap()).is_some(), "キーフレームの形 {i} が読めない");
    }
    fn each<T: serde::de::DeserializeOwned + serde::Serialize>(want: &Value, name: &str) {
        for v in want["enums"][name].as_array().unwrap_or_else(|| panic!("{name}")) {
            let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name} の {v} が読めない: {e}"));
            assert_eq!(&serde_json::to_value(t).unwrap(), v, "{name} の {v} の書き方が変わった");
        }
    }
    each::<BlendMode>(want, "blend");
    each::<TransitionKind>(want, "transition");
    each::<ColorSpace>(want, "color_space");
    each::<Chroma>(want, "chroma");
    each::<BitDepth>(want, "bit_depth");
    each::<AudioProcessing>(want, "audio_processing");
    each::<AudioLayout>(want, "audio_layout");
    each::<MasteringPrimaries>(want, "mastering_primaries");
    each::<Deinterlace>(want, "deinterlace");
    each::<QualityMethod>(want, "quality_method");
    each::<InputSpace>(want, "input_space");
    // 今の一覧が作れる（作り直しの手順が壊れていない）
    assert!(now["effect_kinds"].as_array().unwrap().len() >= want["effect_kinds"].as_array().unwrap().len());
}

// ---- 作り直し（公開の前だけ） ------------------------------------------------------------------------

/// パス（path・home_path）を開発の PC によらない D:\rec\… にする（Proxies の中ならその下）
fn neutral_paths(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if matches!(k.as_str(), "path" | "home_path") {
                    if let Some(s) = x.as_str() {
                        let s = s.replace("__MEDIA__", "X:").replace('/', "\\");
                        if s.contains(":\\") {
                            let p = Path::new(&s);
                            let file = p.file_name().unwrap().to_string_lossy().to_string();
                            let proxies = p.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "Proxies");
                            *x = Value::String(if proxies { format!("D:\\rec\\Proxies\\{file}") } else { format!("D:\\rec\\{file}") });
                        }
                    }
                }
                neutral_paths(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(neutral_paths),
        _ => {}
    }
}

fn load_neutral(path: &Path) -> Project {
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    neutral_paths(&mut v);
    let (p, r) = io::load_from_str(&v.to_string()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(r.kept_unknown.is_empty(), "{}: {:?}", path.display(), r.kept_unknown);
    p
}

/// タイムラインを写す（ID は振り直す。リンクも写しの中で振り直す）
fn clone_timeline(p: &mut Project, from: &str, name: &str) -> String {
    let mut s = p.sequence(from).unwrap().clone();
    s.id = p.alloc_id("s");
    s.name = name.to_string();
    let mut links = std::collections::BTreeMap::new();
    for t in &mut s.tracks {
        t.id = p.alloc_id("t");
        for c in &mut t.clips {
            c.id = p.alloc_id("c");
            if let Some(l) = &c.link {
                let n = links.entry(l.clone()).or_insert_with(|| p.alloc_id("c")).clone();
                c.link = Some(n);
            }
        }
    }
    for m in &mut s.markers {
        m.id = p.alloc_id("k");
    }
    let id = s.id.clone();
    p.sequences.push(s);
    id
}

fn r(n: i64, d: i64) -> Rational {
    Rational::new(n, d)
}

/// 全部のエフェクト・キーフレーム・合成モード・トランジションと、タイムライン設定の組み合わせを入れたプロジェクト
fn all_features(base: &Project) -> Project {
    let mut p = base.clone();
    p.name = "全部の機能".into();
    let main = p.sequences.iter().find(|s| s.kind == SequenceKind::Timeline).expect("タイムライン").id.clone();

    // 映像・文字のクリップに全部のエフェクトと、全部のキーフレームの名前
    let fx_tl = clone_timeline(&mut p, &main, "エフェクトとキーフレーム");
    {
        let s = p.sequence_mut(&fx_tl).unwrap();
        s.settings.color_extended = true;
        s.settings.edit_extended = true;
        let video = s.tracks.iter().position(|t| t.kind == TrackKind::Video && t.clips.iter().any(|c| matches!(c.source, ClipSource::Media { .. }))).expect("映像のクリップ");
        let mut text = s.tracks[video].clips.iter().find(|c| matches!(c.source, ClipSource::Media { .. })).unwrap().clone();
        text.id = "c_text_all".into();
        text.link = None;
        text.source = ClipSource::Text { text: "全部の文字のエフェクト\n2 行目".into(), style: TextStyle::default() };
        let mut track = s.tracks[video].clone();
        track.id = "t_text_all".into();
        track.name = "文字".into();
        track.clips = vec![text];
        s.tracks.push(track);
        let last = s.tracks.len() - 1;
        let interps = Interp::ALL;
        for (ti, text_only) in [(video, false), (last, true)] {
            let c = s.tracks[ti].clips.iter_mut().find(|c| matches!(c.source, ClipSource::Media { .. } | ClipSource::Text { .. })).unwrap();
            c.effects.clear();
            for k in effects::KINDS.iter().filter(|k| k.text_only == text_only) {
                let id = effects::next_id(&c.effects);
                c.effects.push(VideoEffect::new(k.kind, id));
            }
            let t0 = c.source_in;
            let t1 = c.source_in + r(1, 2);
            let mut n = 0;
            for e in &c.effects {
                for (name, v) in e.kind.spec().values {
                    let k = effects::key_index(name).unwrap();
                    let mut a = Keyframe::new(t0, *v);
                    a.interp = interps[n % interps.len()];
                    c.keyframes.insert(Param::Fx(e.id as u16, k), vec![a, Keyframe::new(t1, *v)]);
                    n += 1;
                }
            }
            for prm in Param::ALL {
                if matches!(prm, Param::Fx(..)) {
                    continue;
                }
                let mut a = Keyframe::new(t0, 0.0);
                a.interp = interps[n % interps.len()];
                c.keyframes.insert(prm, vec![a, Keyframe::new(t1, 1.0)]);
                n += 1;
            }
        }
    }

    // 合成モードとトランジション: 映像のクリップを並べて、全部の合成モード・映像のトランジション、音声のトランジション
    let tr_tl = clone_timeline(&mut p, &main, "合成モードとトランジション");
    {
        let s = p.sequence_mut(&tr_tl).unwrap();
        let video_kinds = TransitionKind::VIDEO.map(|(k, _)| k);
        let audio_kinds = TransitionKind::AUDIO.map(|(k, _)| k);
        let vi = s.tracks.iter().position(|t| t.kind == TrackKind::Video && !t.clips.is_empty()).unwrap();
        let proto = s.tracks[vi].clips[0].clone();
        let n = video_kinds.len().max(BlendMode::ALL.len());
        let mut clips = Vec::new();
        for i in 0..n {
            let mut c = proto.clone();
            c.id = format!("c_tr{i}");
            c.link = None;
            c.start = r(i as i64, 1);
            c.duration = r(1, 1);
            c.blend = BlendMode::ALL[i % BlendMode::ALL.len()].0;
            let k = video_kinds[i % video_kinds.len()];
            c.transition_in = Some(Transition { kind: k, duration: r(1, 4) });
            c.transition_out = Some(Transition { kind: k, duration: r(1, 4) });
            let a = audio_kinds[i % audio_kinds.len()];
            c.audio_transition_in = Some(Transition { kind: a, duration: r(1, 4) });
            c.audio_transition_out = Some(Transition { kind: a, duration: r(1, 4) });
            clips.push(c);
        }
        s.tracks[vi].clips = clips;
    }

    // タイムライン設定の組み合わせ
    let spaces = [ColorSpace::Bt709, ColorSpace::Bt601, ColorSpace::Bt2020, ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg];
    for (i, layout) in AudioLayout::ALL.iter().enumerate() {
        let id = clone_timeline(&mut p, &main, &format!("設定 {}", i + 1));
        let s = p.sequence_mut(&id).unwrap();
        s.settings.color_space = spaces[i % spaces.len()];
        s.settings.chroma = Chroma::ALL[i % Chroma::ALL.len()];
        s.settings.bit_depth = BitDepth::ALL[i % BitDepth::ALL.len()];
        s.settings.audio_processing = AudioProcessing::ALL[i % AudioProcessing::ALL.len()];
        s.settings.audio_layout = *layout;
        s.settings.color_extended = i % 2 == 0;
        s.settings.edit_extended = i % 3 == 0;
        s.settings.non_drop_frame = i % 2 == 1;
        if i == 1 {
            // 16K
            s.settings.width = 15360;
            s.settings.height = 8640;
        }
        if i == 2 {
            s.settings.frame_rate = r(60000, 1001);
        }
    }
    p
}

/// 今の版の凍結したファイルを作る（公開の直前だけ。ふだんは飛ばす）。
/// `LTV_FREEZE_V1_SRC` のフォルダの compose_test.ltvproj・test.ltvproj（動画編集で保存したもの）と、
/// scripts/radeon_test/make_variants.py が作った compose_color・compose_hdr・compose_fx・layers4 を読み、
/// パスを D:\rec\… にして保存し直す。全部の機能を入れたプロジェクトも作る。あるファイルは `LTV_FREEZE_V1_FORCE=1` のときだけ上書きする
#[test]
#[ignore]
fn freeze_v1_fixtures() {
    let src = PathBuf::from(std::env::var_os("LTV_FREEZE_V1_SRC").expect("LTV_FREEZE_V1_SRC に元のプロジェクトのフォルダ"));
    let force = std::env::var_os("LTV_FREEZE_V1_FORCE").is_some();
    let out = dir();
    std::fs::create_dir_all(&out).unwrap();
    let write = |name: &str, text: &str| {
        let path = out.join(name);
        assert!(force || !path.exists(), "{} はもうある (凍結したファイルは書き換えない)", path.display());
        std::fs::write(&path, text).unwrap();
    };
    let mut projects = Vec::new();
    for (from, to) in [
        ("compose_test", "compose"),
        ("test", "multicam"),
        ("compose_color", "color"),
        ("compose_hdr", "hdr"),
        ("compose_fx", "grade_fx"),
        ("layers4", "layers4"),
    ] {
        let p = load_neutral(&src.join(format!("{from}.ltvproj")));
        projects.push((to.to_string(), p));
    }
    let fx = projects.iter().find(|(n, _)| n == "grade_fx").unwrap().1.clone();
    projects.push(("all_features".to_string(), all_features(&fx)));
    for (name, p) in &projects {
        // 一度保存して開き直したもの (開くときに整える所がある) を、もう一度保存しても同じになることを確かめてから書く
        let (q, rep) = io::load_from_str(&io::to_string(p)).unwrap();
        assert!(rep.kept_unknown.is_empty(), "{name}: {:?}", rep.kept_unknown);
        assert!(unknown_fields(&q).is_empty(), "{name}: {:?}", unknown_fields(&q));
        let text = io::to_string(&q);
        let (q2, _) = io::load_from_str(&text).unwrap();
        assert_eq!(q2, q, "{name}: 保存し直すと変わる");
        assert_eq!(io::to_string(&q2), text, "{name}: 保存し直すと変わる");
        write(&format!("{name}.ltvproj"), &text);
        write(&format!("{name}.expanded.txt"), &expanded(&q));
    }
    write("catalog.json", &(serde_json::to_string_pretty(&catalog()).unwrap() + "\n"));
}

// ---- 足した控え（構造体と、選ぶ値・範囲の残り） ------------------------------------------------------

/// 形式の構造体を 1 つずつは入れ、項目をどれも既定値でない値にしたプロジェクト
fn every_struct() -> Value {
    let handles = json!([0.25, 0.1, 0.75, 0.9]);
    let plugin = |id: &str| {
        json!({
            "id": id, "name": "プラグイン", "enabled": false, "params": { "gain": -6.0 }, "text": { "path": "D:\\rec\\ir.wav" },
            "keyframes": { "mix": [{ "time": "1", "value": 0.0, "interp": "bezier", "handles": handles }, { "time": "2", "value": 1.0, "interp": "hold" }] },
            "state": "AAEC", "channel_mode": "pairs"
        })
    };
    let wheel = json!({ "cb": 0.01, "cr": -0.02, "luma": 0.03 });
    let wheels = json!({ "lift": wheel, "gamma": wheel, "gain": wheel });
    let pts = json!([[0.0, 0.1], [0.5, 0.6], [1.0, 0.9]]);
    let curves = json!({ "luma": pts, "red": pts, "green": pts, "blue": pts });
    let node = json!({
        "label": "ノード", "mode": "parallel", "off": true, "mix": 0.5, "exposure": 0.5, "contrast": 1.2, "pivot": 0.4, "contrast_luma": true,
        "saturation": 1.3, "temperature": 0.1, "tint": -0.1, "kelvin": 500.0, "kelvin_tint": 5.0, "printer": [1.0, -1.0, 2.0],
        "offset": wheel, "wheels": wheels,
        "log": { "shadow": wheel, "midtone": wheel, "highlight": wheel, "low": 0.3, "high": 0.6 },
        "curves": curves,
        "hue_curves": { "hue_hue": pts, "hue_sat": pts, "hue_lum": pts, "lum_sat": pts, "sat_sat": pts },
        "lut": { "path": "D:\\rec\\look.cube", "strength": 0.7 },
        "qualifier": { "kind": "rgb", "ranges": [{ "on": false, "lo": 0.1, "hi": 0.6, "soft": 0.05 }, { "lo": 0.2, "hi": 0.7, "soft": 0.1 }, { "lo": 0.3, "hi": 0.8, "soft": 0.2 }], "black": 0.1, "white": 0.9, "invert": true },
        "windows": [
            { "shape": "rect", "x": 0.1, "y": 0.2, "w": 0.3, "h": 0.4, "rotation": 15.0, "softness": 0.2, "roundness": 0.3, "invert": true },
            { "shape": "polygon", "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5, "softness": 0.1, "points": [[0.0, 0.0], [0.5, 0.0], [0.5, 0.5]] }
        ],
        "input": "slog3_sgamut3", "grain": { "amount": 0.2, "size": 2.0, "color": 0.5 }, "curve_keys": [curves], "lut_keys": ["D:\\rec\\look2.cube"]
    });
    let mut color = node.clone();
    color["nodes"] = json!([node]);
    color["group"] = json!("g1");
    let settings = json!({
        "width": 1920, "height": 1080, "frame_rate": "30000/1001", "sample_rate": 96000, "color_space": "bt2020_pq", "chroma": "yuv422", "bit_depth": "10",
        "color_extended": true, "color_working": "aces_cct", "color_output": "clip", "color_hdr_peak": 600.0,
        "hdr_mastering": { "primaries": "bt2020", "max_nits": 1000.0, "min_nits": 0.01, "max_cll": 900, "max_fall": 300 },
        "color_groups": [{ "id": "g1", "name": "カメラ A", "pre": node, "post": node }],
        "edit_extended": true, "non_drop_frame": true, "loudness": { "target_lufs": -14.0, "peak_db": -1.0 }, "audio_processing": "float64", "audio_priority": "m1", "audio_layout": "5.1",
        "audio_plugins": [plugin("clap:master")], "vr": "180_lr", "vr_ipd": 58.5
    });
    let transform = json!({ "x": 10.0, "y": -20.0, "scale": 1.5, "rotation_deg": 30.0, "opacity": 0.5, "aspect_x": 0.9, "aspect_y": 0.8 });
    let hdr = json!({ "primaries": "display_p3", "max_nits": 1000.0, "min_nits": 0.005, "max_cll": 800, "max_fall": 200 });
    json!({
        "format": "lemonteavideo.project", "schema_version": 1, "name": "全部の構造体", "next_id": 100,
        "settings": settings,
        "view": { "open_timelines": ["s1"], "current": "s1", "selected_clips": ["c1"], "playheads": { "s1": "3/2", "s3": "601/60" } },
        "folders": [{ "id": "f1", "name": "素材" }, { "id": "f2", "name": "カメラ", "parent": "f1" }],
        "lut_files": [{ "path": "D:\\rec\\look.cube", "relative_path": "look.cube", "home_path": "E:\\look.cube" }],
        "collaboration": { "media": ["m1"], "plugins": ["clap:master"], "fonts": ["YuGothB.ttc"], "luts": ["D:\\rec\\look.cube"],
            "received": { "record": { "media": ["m1"], "plugins": ["clap:master"], "fonts": ["YuGothB.ttc"], "luts": ["E:\\look.cube"] }, "media": { "m1": "F:\\cam1.mov" }, "proxies": { "m1": "F:\\Proxies\\cam1_Proxy.mov" }, "luts": { "D:\\rec\\look.cube": "F:\\look.cube" } } },
        "media": [
            {
                "id": "m1", "path": "D:\\rec\\cam1.mov", "relative_path": "cam1.mov", "home_path": "E:\\cam1.mov", "folder": "f2",
                "fingerprint": { "size": 1234, "sample_hash": "abcd" },
                "info": {
                    "duration": "20",
                    "video": {
                        "stream_index": 0, "audio_streams": [1, 2], "codec": "prores", "width": 1920, "height": 1080, "frame_rate": "30000/1001", "pix_fmt": "yuva444p10le",
                        "vfr_suspected": true, "alpha": "premultiplied", "still": true, "color_space": "bt2020_hlg", "scan": { "interlaced": "tff" }, "sample_aspect": "4/3", "hdr": hdr, "vr": "360_tb", "turn": { "degrees": 90, "mirror": true }
                    },
                    "audio": [{ "stream_index": 1, "codec": "pcm_s24le", "channels": 2, "sample_rate": 48000, "title": "マイク" }],
                    "video_tracks": [{ "stream_index": 3, "codec": "hevc", "width": 1280, "height": 720, "frame_rate": "25", "pix_fmt": "yuv420p", "scan": "progressive" }]
                },
                "proxy": { "path": "D:\\rec\\Proxies\\cam1_Proxy.mov", "relative_path": "Proxies/cam1_Proxy.mov", "home_path": "E:\\Proxies\\cam1_Proxy.mov", "origin": "manual", "source_fx": "bob", "alpha": "matte" },
                "fx": {
                    "deinterlace": "bob", "field_order": "bff", "pixel_aspect": "10/11", "crop": { "x": 2, "y": 4, "width": 640, "height": 480 },
                    "plugins": [{ "id": "ltv:nr", "params": { "level": 2 }, "output": { "width": 640, "height": 480, "frame_rate": "60" } }],
                    "video_stream": 3, "one_video_track": true, "quality_method": "bwdif", "tiles": { "cols": 2, "rows": 3, "down": true }, "turn": { "degrees": 270, "mirror": true }
                },
                "imported_from": { "files": ["D:\\rec\\game.bin"] }
            }
        ],
        "animations": [{
            "id": "an1", "name": "アニメーション", "width": 1280, "height": 720, "frame_rate": "24000/1001", "timeline_id": "s3", "root": "main",
            "symbols": [
                { "id": "main", "name": "ステージ", "length": 30, "layers": [
                    { "id": "shape", "name": "窓の形", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 0 L 640 0 L 640 360 Z", "fill": "#000000" }] }] },
                    { "id": "draw", "name": "線と塗り", "opacity": 0.5, "blend": "multiply", "mask": "shape", "mask_invert": true, "hidden": true, "locked": true, "cels": [
                        { "at": 0, "tween": { "ease": "in_out", "spin": 1 }, "items": [
                            { "id": "fill", "type": "path", "d": "M 10 20 C 30 40 50 60 70 80 Q 90 100 110 120 Z", "rule": "evenodd", "line": { "color": "#112233", "width": 3 },
                              "fill": { "type": "radial", "from": [10, 20], "to": [30, 40], "stops": [[0, "#ff0000"], [1, "#0000ff80"]] } },
                            { "id": "pen", "type": "stroke", "points": "kE8oB2C0T0Ts7BwyB0TvG", "size": 12, "color": "#445566", "x": 5, "y": -5, "scale_x": 1.5, "scale_y": 0.5, "rotation": 30, "origin": [10, 20], "opacity": 0.75, "parent": "fill" },
                            { "type": "stroke", "points": "kE8oB2C0T0Ts7B", "size": 8, "erase": true }
                        ] },
                        { "at": 12, "tween": { "ease": [0.25, 0.1, 0.25, 1] }, "items": [
                            { "id": "eye", "type": "symbol", "symbol": "eye", "play": "once", "frame": 1, "speed": 2, "x": 100, "y": 50 },
                            { "id": "word", "type": "text", "text": "文字", "style": { "font": "YuGothB.ttc", "size": 90.0, "color": "#112233", "outline_color": "#445566", "outline_width": 3.0, "align": "right", "x": 0.25, "y": 0.75 } },
                            { "id": "pic", "type": "image", "media_id": "m1", "width": 320, "height": 180 }
                        ] },
                        { "at": 24, "items": [] }
                    ] }
                ] },
                { "id": "eye", "name": "目", "length": 3, "layers": [{ "id": "la1", "name": "目", "cels": [
                    { "at": 0, "tween": { "ease": "in" }, "items": [{ "id": "a", "type": "path", "d": "M 0 0 L 1.5 0 L 1.5 1 Z", "fill": { "type": "linear", "from": [0, 0.5], "to": [1.5, 0.5], "stops": [[0.25, "#ffffff"]] } }] },
                    { "at": 1, "tween": { "ease": "out" }, "items": [{ "id": "a", "type": "symbol", "symbol": "dot", "play": "still", "frame": 2 }] }
                ] }] },
                { "id": "dot", "name": "点", "length": 1 }
            ]
        }, {
            "id": "an2", "name": "自作のトランジション", "kind": "transition", "width": 1920, "height": 1080, "frame_rate": "24", "root": "stage",
            "symbols": [{ "id": "stage", "name": "ステージ", "length": 24, "layers": [
                { "id": "from", "name": "前の映像", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from" }] }] },
                { "id": "to", "name": "次の映像", "cels": [{ "at": 0, "tween": {}, "items": [{ "id": "v", "type": "input", "which": "to", "x": 1920 }] }, { "at": 24, "items": [{ "id": "v", "type": "input", "which": "to" }] }] }
            ] }]
        }, {
            "id": "an3", "name": "自作の文字の出し方", "kind": "text_in", "width": 800, "height": 800, "frame_rate": "24", "root": "stage",
            "symbols": [{ "id": "stage", "name": "ステージ", "length": 12, "layers": [
                { "id": "text", "name": "文字", "cels": [{ "at": 0, "tween": { "ease": "out" }, "items": [{ "id": "t", "type": "input", "which": "text", "x": 400, "y": 700, "opacity": 0.0 }] }, { "at": 11, "items": [{ "id": "t", "type": "input", "which": "text", "x": 400, "y": 400 }] }] }
            ] }]
        }, {
            "id": "an4", "name": "自作の文字の消し方", "kind": "text_out", "width": 800, "height": 800, "frame_rate": "24", "root": "stage",
            "symbols": [{ "id": "stage", "name": "ステージ", "length": 12, "layers": [{ "id": "text", "name": "文字", "cels": [{ "at": 0, "items": [{ "id": "t", "type": "input", "which": "text", "x": 400, "y": 400 }] }] }] }]
        }],
        "html": {
            "limit_fps": true, "repeat": false, "paper": null, "around": "#223344", "empty": "#11223380", "image_cap": 0, "images": { "m1": { "format": "webp_lossless", "cap": 7680 } },
            "video": "vp9", "video_cap": 3840, "videos": { "m1": 1920 }, "opus_kbps": 192, "sound": "lossless", "sounds": { "m1": "opus" }
        },
        "transcripts": [{
            "id": "tr1", "media_id": "m1", "stream_index": 1, "range_start": "1", "range_end": "10", "language": "ja", "model": "turbo",
            "segments": [{ "start": "1", "end": "2", "text": "こんにちは", "hidden": true }]
        }],
        "timelines": [
            { "id": "s1", "name": "グループ", "kind": "group", "settings": settings },
            { "id": "s2", "name": "マルチカメラ", "kind": "multicam", "settings": settings, "tracks": [
                { "id": "t1", "kind": "video", "name": "V1", "clips": [] },
                { "id": "t2", "kind": "audio", "name": "A1", "angle": "t1", "clips": [] }
            ] },
            {
                "id": "s3", "name": "タイムライン", "kind": "timeline", "settings": settings,
                "markers": [{ "id": "k1", "time": "3", "name": "ここ", "comment": "説明", "chapter": false, "color": "#FF0000", "duration": "2" }],
                "tracks": [
                    {
                        "id": "t3", "kind": "video", "name": "V1", "muted": true, "gain_db": -3.0, "locked": true, "matte": { "track_id": "t4", "mode": "luma_inverted" },
                        "clips": [
                            {
                                "id": "c1", "source": { "type": "media", "media_id": "m1", "stream_index": 3 }, "start": "0", "source_in": "1", "duration": "2", "speed": "2", "reverse": true, "change_pitch": true,
                                "gain_db": -6.0, "muted": true, "disabled": true, "transform": transform, "stabilize": { "smooth_secs": 1.5, "zoom": 1.1, "strength": 80.0 }, "vr": { "kind": "180_lr", "right_eye": true, "yaw": 30.0, "pitch": -10.0, "roll": 5.0, "fov": 75.0 },
                                "color": color, "chroma_key": { "color": "#00FF00", "tolerance": 0.3, "softness": 0.2, "spill": 0.4 },
                                "keyframes": { "opacity": [{ "time": "1", "value": 0.0, "interp": "bezier", "handles": handles }, { "time": "2", "value": 1.0 }] },
                                "transition_in": { "kind": "cross_dissolve", "duration": "1/2" }, "transition_out": { "kind": "dip_to_black", "duration": "1/2" },
                                "link": "c1",
                                "layout_base": { "width": 1920, "height": 1080, "transform": transform, "text": [48.0, 2.0, 0.5, 0.5], "shadow": [4.0, 5.0], "underline": [3.0, 4.0], "ratio": 1.5, "group": [1280, 720], "group_ratio": 1.25, "effects": { "1.radius": 4.0 } },
                                "effects": [{ "kind": "blur", "id": 1, "off": true, "values": {} }], "blend": "screen",
                                "video_plugins": [plugin("ofx:glow")]
                            },
                            { "id": "c2", "source": { "type": "media", "media_id": "m1" }, "start": "2", "source_in": "3", "duration": "2", "freeze": true },
                            { "id": "c3", "source": { "type": "timeline", "timeline_id": "s2", "angle_id": "t1", "audio_mode": { "angle": "t2" } }, "start": "4", "source_in": "0", "duration": "2" },
                            { "id": "c6", "source": { "type": "animation", "animation_id": "an1", "play": "once", "snap_frames": true }, "start": "6", "source_in": "1/2", "duration": "2", "transition_in": { "kind": { "animation": "an2" }, "duration": "1" } }
                        ]
                    },
                    {
                        "id": "t4", "kind": "video", "name": "V2",
                        "clips": [{
                            "id": "c4", "start": "0", "source_in": "0", "duration": "3",
                            "effects": [{ "kind": "text_show", "id": 1, "own_in": "an3", "own_out": "an4", "values": { "show_in": 0.0, "show_out": 0.0, "in_secs": 1.5, "out_secs": 1.0, "order": 2.0, "spread": 50.0 } }],
                            "keyframes": { "part2.color": [{ "time": "0", "value": 4292346111.0 }, { "time": "1", "value": 255.0 }], "part2.end_color": [{ "time": "0", "value": 255.0 }], "part2.angle": [{ "time": "0", "value": 90.0 }] },
                            "source": { "type": "text", "text": "縦書き", "style": {
                                "font": "YuGothB.ttc", "size": 90.0, "color": "#112233", "outline_color": "#445566", "outline_width": 3.0, "align": "right", "v_center": "ink", "x": 0.25, "y": 0.75,
                                "line_height": 1.5, "shadow": { "color": "#778899", "blur": 6.0, "opacity": 0.6, "distance": 8.0, "angle": 120.0 }, "brightness": 2.0, "vertical": true,
                                "parts": [{ "id": 1, "color": "#AABBCC", "ranges": [[0, 1], [2, 3]], "underline": true }, { "id": 2, "color": "#DDEEFF80", "gradient": { "color": "#102030", "angle": 45.0, "repeat": 2.5, "speed": -0.5 }, "ranges": [[1, 2]] }],
                                "underline": { "width": 4.0, "gap": 6.0 }
                            } }
                        }]
                    },
                    {
                        "id": "t5", "kind": "audio", "name": "A1", "audio_plugins": [plugin("vst3:eq")],
                        "clips": [{
                            "id": "c5", "source": { "type": "media", "media_id": "m1", "stream_index": 1 }, "start": "0", "source_in": "1", "duration": "2", "link": "c1", "loudness": { "integrated_lufs": -16.0 },
                            "audio_transition_in": { "kind": "constant_power", "duration": "1/4" }, "audio_transition_out": { "kind": "constant_gain", "duration": "1/4" },
                            "channel_map": "direct", "pan": { "x": -50.0, "y": 20.0, "center": false }, "audio_plugins": [plugin("clap:comp")]
                        }]
                    }
                ]
            }
        ]
    })
}

/// `catalog.json` にない、選ぶ値と、値の範囲・単位（`catalog_more.json` と同じ形）
fn catalog_more() -> Value {
    use lemonteavideo_core::color::{NodeMode, OutputTransform, QualifierKind, WindowShape, WorkingSpace};
    use lemonteavideo_core::source::{FieldOrder, Scan};
    json!({
        "enums": {
            "matte_mode": enum_strings([MatteMode::Alpha, MatteMode::AlphaInverted, MatteMode::Luma, MatteMode::LumaInverted, MatteMode::LumaOnBlack, MatteMode::LumaPremultiplied]),
            "text_align": enum_strings([TextAlign::Left, TextAlign::Center, TextAlign::Right]),
            "text_v_center": enum_strings([TextVCenter::Line, TextVCenter::Ink]),
            "channel_map": enum_strings([ChannelMap::Auto, ChannelMap::Direct]),
            "multicam_audio": enum_strings([MulticamAudioMode::Mixed, MulticamAudioMode::FollowVideo, MulticamAudioMode::Angle("t1".into()), MulticamAudioMode::None]),
            "sequence_kind": enum_strings([SequenceKind::Timeline, SequenceKind::Multicam, SequenceKind::Group]),
            "track_kind": enum_strings([TrackKind::Video, TrackKind::Audio]),
            "alpha": enum_strings([AlphaMode::Straight, AlphaMode::Premultiplied]),
            "proxy_origin": enum_strings([ProxyOrigin::Auto, ProxyOrigin::Manual]),
            "proxy_alpha": enum_strings([ProxyAlpha::Matte, ProxyAlpha::Embedded]),
            "plugin_channels": enum_strings([plugin::PluginChannels::Front, plugin::PluginChannels::Pairs]),
            "qualifier": enum_strings([QualifierKind::Hsl, QualifierKind::Rgb, QualifierKind::Luma]),
            "window": enum_strings([WindowShape::Ellipse, WindowShape::Rect, WindowShape::Polygon]),
            "node_mode": enum_strings([NodeMode::Serial, NodeMode::Parallel, NodeMode::Layer]),
            "working_space": enum_strings([WorkingSpace::Timeline, WorkingSpace::AcesCct]),
            "output_transform": enum_strings([OutputTransform::Filmic, OutputTransform::Clip]),
            "field_order": enum_strings([FieldOrder::Tff, FieldOrder::Bff]),
            "scan": enum_strings([Scan::Progressive, Scan::Interlaced(None), Scan::Interlaced(Some(FieldOrder::Bff))]),
            "vr": enum_strings(lemonteavideo_core::vr::Vr::ALL),
            "animation_clip_play": enum_strings([ClipPlay::Loop, ClipPlay::Once]),
            "animation_play": enum_strings([Play::Loop, Play::Once, Play::Still]),
            "animation_ease": enum_strings([Ease::Linear, Ease::In, Ease::Out, Ease::InOut]),
            "animation_fill_rule": enum_strings([FillRule::NonZero, FillRule::EvenOdd]),
            "animation_gradient": enum_strings([GradientKind::Linear, GradientKind::Radial]),
            "animation_kind": enum_strings([AnimationKind::Animation, AnimationKind::Transition, AnimationKind::TextIn, AnimationKind::TextOut]),
            "animation_input": enum_strings([InputKind::From, InputKind::To, InputKind::Text]),
            "html_image": enum_strings(ImageFormat::ALL),
            "html_video": enum_strings([HtmlVideo::Av1, HtmlVideo::Vp9]),
            "html_sound": enum_strings([HtmlSound::Opus, HtmlSound::Lossless]),
        },
        "key_ranges": effects::KEYS.iter().map(|k| json!([k.name, k.lo, k.hi, k.unit])).collect::<Vec<_>>(),
        "param_ranges": Param::ALL.iter().map(|p| json!([p.key(), p.range().0, p.range().1])).collect::<Vec<_>>(),
    })
}

/// 選ぶ値の残りが同じ名前で読み書きでき、値の範囲が狭くならず、単位が変わらない
#[test]
fn v1_catalog_more_is_kept() {
    snapshots("catalog_more.json").iter().for_each(check_catalog_more);
}

fn check_catalog_more(want: &Value) {
    use lemonteavideo_core::color::{NodeMode, OutputTransform, QualifierKind, WindowShape, WorkingSpace};
    use lemonteavideo_core::source::{FieldOrder, Scan};
    let now = catalog_more();
    fn each<T: serde::de::DeserializeOwned + serde::Serialize>(want: &Value, seen: &mut Vec<&'static str>, name: &'static str) {
        for v in want["enums"][name].as_array().unwrap_or_else(|| panic!("{name}")) {
            let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name} の {v} が読めない: {e}"));
            assert_eq!(&serde_json::to_value(t).unwrap(), v, "{name} の {v} の書き方が変わった");
        }
        seen.push(name);
    }
    let mut seen = Vec::new();
    each::<MatteMode>(want, &mut seen, "matte_mode");
    each::<TextAlign>(want, &mut seen, "text_align");
    each::<TextVCenter>(want, &mut seen, "text_v_center");
    each::<ChannelMap>(want, &mut seen, "channel_map");
    each::<MulticamAudioMode>(want, &mut seen, "multicam_audio");
    each::<SequenceKind>(want, &mut seen, "sequence_kind");
    each::<TrackKind>(want, &mut seen, "track_kind");
    each::<AlphaMode>(want, &mut seen, "alpha");
    each::<ProxyOrigin>(want, &mut seen, "proxy_origin");
    each::<ProxyAlpha>(want, &mut seen, "proxy_alpha");
    each::<plugin::PluginChannels>(want, &mut seen, "plugin_channels");
    each::<QualifierKind>(want, &mut seen, "qualifier");
    each::<WindowShape>(want, &mut seen, "window");
    each::<NodeMode>(want, &mut seen, "node_mode");
    each::<WorkingSpace>(want, &mut seen, "working_space");
    each::<OutputTransform>(want, &mut seen, "output_transform");
    each::<FieldOrder>(want, &mut seen, "field_order");
    each::<Scan>(want, &mut seen, "scan");
    // 1.0.2 で足した一覧（それより前の版の控えにはない）
    if want["enums"].get("vr").is_some() {
        each::<lemonteavideo_core::vr::Vr>(want, &mut seen, "vr");
    }
    // 1.1.0 で足した一覧
    if want["enums"].get("animation_play").is_some() {
        each::<ClipPlay>(want, &mut seen, "animation_clip_play");
        each::<Play>(want, &mut seen, "animation_play");
        each::<Ease>(want, &mut seen, "animation_ease");
        each::<FillRule>(want, &mut seen, "animation_fill_rule");
        each::<GradientKind>(want, &mut seen, "animation_gradient");
        each::<AnimationKind>(want, &mut seen, "animation_kind");
        each::<InputKind>(want, &mut seen, "animation_input");
        each::<ImageFormat>(want, &mut seen, "html_image");
        each::<HtmlVideo>(want, &mut seen, "html_video");
        each::<HtmlSound>(want, &mut seen, "html_sound");
    }
    assert_eq!(seen.len(), want["enums"].as_object().unwrap().len(), "見ていない一覧がある");
    for list in ["key_ranges", "param_ranges"] {
        for w in want[list].as_array().unwrap() {
            let n = now[list].as_array().unwrap().iter().find(|n| n[0] == w[0]).unwrap_or_else(|| panic!("{} がなくなった", w[0]));
            assert!(n[1].as_f64() <= w[1].as_f64() && n[2].as_f64() >= w[2].as_f64(), "{} の範囲が狭くなった: {w} → {n}", w[0]);
            assert_eq!(n.get(3), w.get(3), "{} の単位が変わった", w[0]);
        }
    }
}

/// 作曲プロジェクトのスライサーの映像のグループ（1.1.1 から。`core::song_film`）の見本のもとになる曲。`step` 0 = はじめ、1 = 直した曲。
/// 凍結した見本と比べるので、変えない
fn film_command(p: &Project, step: usize) -> Command {
    let sec = |v: f64| Rational::from_seconds_f64(v, 1000);
    let clip = |note: i64, media: &str, start: f64, len: f64, flip: bool| {
        let mut c = Clip::new("x".into(), ClipSource::Media { media_id: media.into(), stream_index: None }, sec(start), sec(note as f64), sec(len));
        c.transform = Some(Transform { x: 0.0, y: 0.0, scale: 1.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        c.extra.insert("slice".into(), json!(["c1", note, 0, 0]));
        if flip {
            let mut e = VideoEffect::new(EffectKind::Transform3d, 1);
            e.set("rot_y", 180.0);
            c.effects.push(e);
        }
        c
    };
    let track = |id: &str, muted: bool, clips: Vec<Clip>| {
        let mut t = Track::new("y".into(), TrackKind::Video, id);
        t.extra.insert("song_track".into(), json!(id));
        (t.clips, t.muted) = (clips, muted);
        t
    };
    let tracks = if step == 0 {
        vec![
            track("t1", false, vec![clip(1, "m2", 0.0, 0.5, false), clip(2, "m2", 0.5, 0.5, true), clip(3, "m2", 1.0, 0.5, false), clip(4, "m3", 1.5, 0.5, true)]),
            track("t2", false, vec![clip(6, "m3", 0.0, 1.0, false)]),
            track("t3", true, vec![clip(8, "m2", 1.0, 1.0, false)]),
        ]
    } else {
        // 2 番が抜いた所 (2〜3 秒) に動き、4 番が消え、5 番と 7 番 (抜いた所) が増え、2 本目のトラックを鳴らさなくした
        vec![
            track("t1", false, vec![clip(1, "m2", 0.0, 0.5, false), clip(3, "m2", 1.0, 0.5, false), clip(2, "m2", 2.25, 0.25, true), clip(7, "m3", 2.5, 0.25, false), clip(5, "m2", 3.0, 0.5, false)]),
            track("t2", true, vec![clip(6, "m3", 0.0, 1.0, false)]),
            track("t3", true, vec![clip(8, "m2", 1.0, 1.0, false)]),
        ]
    };
    // Windows のほかでは、開いたプロジェクトの中のパスの区切りが `/` になっている
    let path = |f: &str| if cfg!(windows) { f.to_string() } else { io::from_windows_path(f).unwrap() };
    let files = [(r"C:\v\a.mp4", "m2"), (r"C:\v\b.mp4", "m3")].map(|(f, m)| (path(f), m.to_string())).into();
    Command::SetSongFilm { media_id: "m1".into(), timeline_id: p.song_film("m1").map(|s| s.id.clone()), name: "曲 の映像".into(), settings: None, files, tracks }
}

/// はじめの曲から作って、手を加え、直した曲に合わせたもの
fn film() -> Project {
    let mut p = Project::new("スライサーの映像", Default::default());
    for (id, path) in [("m1", r"C:\v\曲.ltvsong"), ("m2", r"C:\v\a.mp4"), ("m3", r"C:\v\b.mp4")] {
        p.media.push(serde_json::from_value(json!({ "id": id, "path": path, "info": { "duration": "10" } })).unwrap());
    }
    p.next_id = 10;
    let mut e = Editor::new(p);
    let c = film_command(&e.project, 0);
    let id = e.apply(c).unwrap().created[0].clone();
    let t = &mut e.project.sequence_mut(&id).unwrap().tracks;
    // 1 番に色のエフェクト、2 番に不透明度、3 番を消す、2 本目のトラックの 6 番を大きく、曲の 2〜3 秒の所を抜いて詰める
    t[0].clips[0].effects.push(VideoEffect::new(EffectKind::Invert, 7));
    t[0].clips[1].transform.as_mut().unwrap().opacity = 0.5;
    t[0].clips.remove(2);
    let sound = t.iter_mut().find(|t| t.kind == TrackKind::Audio).unwrap();
    let mut rest = sound.clips[0].clone();
    sound.clips[0].duration = Rational::integer(2);
    (rest.id, rest.start, rest.source_in, rest.duration) = ("c_rest".into(), Rational::integer(2), Rational::integer(3), Rational::integer(7));
    sound.clips.push(rest);
    t[1].clips[0].transform.as_mut().unwrap().scale = 3.0;
    let c = film_command(&e.project, 1);
    e.apply(c).unwrap();
    e.project
}

/// 見本のグループを、同じ曲にもう 1 度合わせても、何も変わらない（前に作ったときの控えを、同じ意味で読めている。手を加えた所・消した所も残る）
#[test]
fn song_films_mean_the_same() {
    let list: Vec<PathBuf> = fixtures().into_iter().filter(|p| p.ends_with("song_film.ltvproj")).collect();
    let saved = list.iter().map(|p| std::fs::read_to_string(p).unwrap());
    for text in saved.chain([io::to_string(&film())]) {
        let (p, _) = io::load_from_str(&text).unwrap();
        let g = p.song_film("m1").unwrap();
        assert!(["made", "gone", "hidden", "stash", "files"].iter().all(|k| g.extra["song_film"].get(k).is_some()), "{}", g.extra["song_film"]);
        let mut e = Editor::new(p.clone());
        let c = film_command(&p, 1);
        e.apply(c).unwrap();
        assert!(e.project.sequences == p.sequences, "合わせ直すと変わる");
    }
}

/// 足した控え（`every_struct.*`・`catalog_more.json`）を作る。ふだんは飛ばす。あるファイルは `LTV_FREEZE_V1_FORCE=1` のときだけ上書きする
#[test]
#[ignore]
fn freeze_v1_added() {
    let force = std::env::var_os("LTV_FREEZE_V1_FORCE").is_some();
    std::fs::create_dir_all(dir()).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir().join(name);
        assert!(force || !path.exists(), "{} はもうある (凍結したファイルは書き換えない)", path.display());
        std::fs::write(&path, text).unwrap();
    };
    let (text, q) = every_struct_saved();
    write("every_struct.ltvproj", &text);
    write("every_struct.expanded.txt", &expanded(&q));
    write("catalog_more.json", &(serde_json::to_string_pretty(&catalog_more()).unwrap() + "\n"));
    let (film, _) = io::load_from_str(&io::to_string(&film())).unwrap();
    write("song_film.ltvproj", &io::to_string(&film));
    write("song_film.expanded.txt", &expanded(&film));
    for (name, text) in animation_files(&q) {
        write(&format!("{}.expanded.txt", name.split('.').next().unwrap()), &format!("{:#?}\n", file::from_file(&text).unwrap()));
        write(&name, &text);
    }
}

/// 凍結に使う `every_struct` が、いつでも知らない項目なしで開け、書いた項目がそのまま残る（公開の直前に初めて落ちないように）
#[test]
fn every_struct_can_be_frozen() {
    let (_, p) = every_struct_saved();
    assert_eq!(animation_files(&p).len(), 4);
    // どの項目も `every_struct` に書いてある（型に足した項目を、入れ忘れないように）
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
    let mut written = BTreeSet::new();
    keys(&every_struct(), &mut written);
    let text = expanded(&p);
    let fields: BTreeSet<&str> = text.lines().filter_map(|l| l.trim().split_once(": ").map(|(k, _)| k)).filter(|k| k.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit())).collect();
    let missed: Vec<&str> = fields.into_iter().filter(|k| !written.contains(*k) && !NOT_FIELDS.contains(k)).collect();
    assert!(missed.is_empty(), "every_struct に書いていない項目: {missed:?}");
}

/// ファイルの項目の名前ではないもの: 保存しない・知らない項目の置き場・別の名前で書く（own は own_in と own_out、sequences は timelines）・保存した版・1.0.0 より前の形
const NOT_FIELDS: &[&str] = &["anim", "app_version", "extra", "legacy_angles", "legacy_audio_off", "min_app_version", "own", "sequences", "shift", "uid", "written_by"];

fn every_struct_saved() -> (String, Project) {
    let src = every_struct();
    let (p, rep) = io::load_from_str(&src.to_string()).unwrap();
    assert!(rep.kept_unknown.is_empty(), "{:?}", rep.kept_unknown);
    assert!(unknown_fields(&p).is_empty(), "{:?}", unknown_fields(&p));
    let text = io::to_string(&p);
    let mut diff = Vec::new();
    superset(&src, &serde_json::from_str(&text).unwrap(), "", &mut diff);
    assert!(diff.is_empty(), "書いた項目がそのまま残らない:\n{}", diff.join("\n"));
    let (q, _) = io::load_from_str(&text).unwrap();
    assert_eq!(io::to_string(&q), text, "保存し直すと変わる");
    (text, q)
}

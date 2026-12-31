//! 作曲プロジェクト（`.ltvsong`）の保存と読み込み。
//!
//! 1 つの JSON。決まりは動画のプロジェクトと同じ: 知らない項目は残す・新しい版のファイルは断る・ファイルの場所は絶対と相対の両方を持ち、
//! 別の PC で開いて場所が変わったら、もとの場所（`home_path`）も残す（元の PC に戻すと、元の場所に戻る）。
//!
//! - 断るのは、「開ける一番古い版」（`min_app_version`）が、このアプリより新しいもの。保存するときは、今の版を書く。
//!   あとの版は、古い版でも意味を変えずに開けるファイルに、もっと古い版を書ける
//! - 知らない項目は、大きな型では `extra` に、小さな型（センド・テンポ・コードなど）の分は、場所ごとに `Song::rest` に入れておく

use crate::Result;
use crate::model::{Body, Song, Source};
use lemonteavideo_core::io::{from_windows_path, to_windows_path};
use lemonteavideo_core::project::{is_newer_app_version, parse_app_version};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const FORMAT: &str = "lemonteavideo.song";
pub const VERSION: u64 = 1;
pub const EXT: &str = "ltvsong";
/// ファイルについての項目（曲の中身ではない）
const HEAD: [&str; 4] = ["format", "schema_version", "app_version", "min_app_version"];

/// 知らない項目。場所（「/tracks[id="t1"]/channel/sends[to="t3"]」）→ 項目
pub type Rest = BTreeMap<String, Map<String, Value>>;

pub fn to_value(song: &Song) -> Value {
    let mut m = Map::new();
    m.insert("format".into(), json!(FORMAT));
    m.insert("schema_version".into(), json!(VERSION));
    m.insert("app_version".into(), json!(env!("CARGO_PKG_VERSION")));
    m.insert("min_app_version".into(), json!(env!("CARGO_PKG_VERSION")));
    if let Ok(Value::Object(s)) = serde_json::to_value(song) {
        m.extend(s.into_iter().filter(|(k, _)| !HEAD.contains(&k.as_str())));
    }
    let mut v = Value::Object(m);
    if !song.rest.is_empty() {
        give_back(&mut v, &mut String::new(), &song.rest);
    }
    v
}

/// 並びの中の要素の名前（並べ替えたり、間を消したりしても、同じ要素に戻せるように、ID・時刻などで）
fn names(a: &[Value]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    a.iter()
        .enumerate()
        .map(|(i, v)| {
            let name = ["id", "param", "to", "bar", "at"].iter().find_map(|k| v.get(k).map(|x| format!("[{k}={x}]"))).unwrap_or_else(|| format!("[{i}]"));
            let n = seen.entry(name.clone()).or_default();
            *n += 1;
            if *n > 1 { format!("{name}{n}") } else { name }
        })
        .collect()
}

/// 中へ 1 段入った場所で `f` を呼ぶ。種類のある項目（音源など）は、種類も場所に入れる（種類を変えたら、前の種類の項目は戻さない）
fn inside<R>(at: &mut String, name: &str, v: &Value, f: impl FnOnce(&mut String) -> R) -> R {
    let n = at.len();
    at.push_str(name);
    if let Some(t) = v.get("type").and_then(Value::as_str) {
        at.push(':');
        at.push_str(t);
    }
    let r = f(at);
    at.truncate(n);
    r
}

/// 音符・点のように、要素が項目を持たない並びか（中を見なくてよい）
fn plain(a: &[Value]) -> bool {
    !a.first().is_some_and(Value::is_object)
}

/// 読んだもの（`old`）にあって、書き戻すもの（`now`）にない項目を集める
fn lost(old: &Value, now: &Value, at: &mut String, out: &mut Rest) {
    match (old, now) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                match b.get(k) {
                    Some(w) => inside(at, &format!("/{k}"), v, |at| lost(v, w, at, out)),
                    None if v.is_null() => {}
                    None => drop(out.entry(at.clone()).or_default().insert(k.clone(), v.clone())),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if !plain(a) => {
            let find: HashMap<String, &Value> = names(b).into_iter().zip(b).collect();
            for (n, v) in names(a).into_iter().zip(a) {
                if let Some(w) = find.get(&n) {
                    inside(at, &n, v, |at| lost(v, w, at, out));
                }
            }
        }
        _ => {}
    }
}

/// `lost` で集めたものを、同じ場所に戻す（この版で書いた項目は、変えない）
fn give_back(v: &mut Value, at: &mut String, rest: &Rest) {
    match v {
        Value::Object(o) => {
            for (k, x) in rest.get(at.as_str()).into_iter().flatten() {
                if !o.contains_key(k) {
                    o.insert(k.clone(), x.clone());
                }
            }
            for (k, x) in o.iter_mut() {
                let n = at.len();
                at.push('/');
                at.push_str(k);
                step(x, at, rest);
                at.truncate(n);
            }
        }
        Value::Array(a) if !plain(a) => {
            for (name, x) in names(a).into_iter().zip(a) {
                let n = at.len();
                at.push_str(&name);
                step(x, at, rest);
                at.truncate(n);
            }
        }
        _ => {}
    }
}

fn step(x: &mut Value, at: &mut String, rest: &Rest) {
    if let Some(t) = x.get("type").and_then(Value::as_str).map(str::to_string) {
        at.push(':');
        at.push_str(&t);
    }
    give_back(x, at, rest);
}

pub fn to_string(song: &Song) -> String {
    let mut out = String::new();
    // Linux・macOS では、Windows の絶対パスの区切りを `/` にして持っている（`lemonteavideo_core::io::from_windows_path`）
    let back = cfg!(not(windows)).then(|| {
        let mut s = song.clone();
        each_path(&mut s, &mut |p, _, home| [Some(p), home.as_mut()].into_iter().flatten().for_each(|x| if let Some(w) = to_windows_path(x) { *x = w }));
        s
    });
    write(&to_value(back.as_ref().unwrap_or(song)), 0, &mut out);
    out.push('\n');
    out
}

/// 短いものは 1 行に、長いものは中を並べて書く（音符が 1 行に 1 つになる）
fn write(v: &Value, depth: usize, out: &mut String) {
    const WIDE: usize = 110;
    let flat = v.to_string();
    let deep = |v: &Value| v.is_object() || v.as_array().is_some_and(|a| a.iter().any(|x| x.is_object() || x.is_array()));
    let simple = match v {
        Value::Array(a) => !a.iter().any(deep) && flat.len() <= WIDE,
        Value::Object(o) => !o.values().any(deep) && flat.len() <= WIDE && depth > 1,
        _ => true,
    };
    if simple {
        out.push_str(&flat);
        return;
    }
    let pad = |n: usize| " ".repeat(n);
    match v {
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                out.push_str(if i == 0 { "\n" } else { ",\n" });
                out.push_str(&pad(depth + 1));
                write(x, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(depth));
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(if i == 0 { "\n" } else { ",\n" });
                out.push_str(&pad(depth + 1));
                out.push_str(&json!(k).to_string());
                out.push_str(": ");
                write(x, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&pad(depth));
            out.push('}');
        }
        _ => out.push_str(&flat),
    }
}

pub fn from_str(s: &str) -> Result<Song> {
    let v: Value = serde_json::from_str(s.trim_start_matches('\u{feff}')).map_err(|e| tf!("作曲プロジェクトのファイルではありません ({e})"))?;
    let Value::Object(mut m) = v else { return Err(tr!("作曲プロジェクトのファイルではありません").into()) };
    if m.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(tr!("作曲プロジェクトのファイルではありません").into());
    }
    let ver = m.get("schema_version").and_then(Value::as_u64).unwrap_or(1);
    let app = m.get("app_version").and_then(Value::as_str);
    let need = m.get("min_app_version").and_then(Value::as_str).filter(|s| parse_app_version(s).is_some()).or(app);
    if ver > VERSION || need.is_some_and(is_newer_app_version) {
        let app = app.unwrap_or("?");
        return Err(tf!("このファイルは、新しい版 ({app}) で保存されています。アプリを新しくしてから開いてください"));
    }
    for k in HEAD {
        m.shift_remove(k);
    }
    let old = Value::Object(m);
    let mut song = Song::deserialize(&old).map_err(|e| tf!("作曲プロジェクトを読めません: {e}"))?;
    let mut rest = Rest::new();
    if let Ok(now) = serde_json::to_value(light(&song)) {
        lost(&old, &now, &mut String::new(), &mut rest);
    }
    song.rest = Arc::new(rest);
    song.mended = crate::limits::settle(&mut song, None) | crate::limits::unloop(&mut song);
    if cfg!(not(windows)) {
        each_path(&mut song, &mut |p, _, home| [Some(p), home.as_mut()].into_iter().flatten().for_each(|x| if let Some(u) = from_windows_path(x) { *x = u }));
    }
    Ok(song)
}

/// 音符を除いた曲（知らない項目を探すためのもの。音符は、自分で持っている）
fn light(song: &Song) -> Song {
    let mut s = song.clone();
    for t in &mut s.tracks {
        for c in &mut Arc::make_mut(t).clips {
            if c.as_notes().is_some_and(|n| !n.list.is_empty())
                && let Body::Notes(n) = &mut Arc::make_mut(c).body
            {
                n.list = Arc::default();
            }
        }
    }
    s
}

/// 読み込んで、素材などの場所を今の PC に合わせる
pub fn load(path: &Path) -> Result<Song> {
    let s = std::fs::read_to_string(path).map_err(|e| tf!("{} を開けません: {e}", path.display()))?;
    let mut song = from_str(&s)?;
    if let Some(dir) = path.parent() {
        each_path(&mut song, &mut |p, rel, home| resolve(p, rel, home, dir));
    }
    if song.name.is_empty() {
        song.name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    }
    Ok(song)
}

/// 保存する。書き終えてから置き換えるので、途中で失敗しても前のファイルは壊れない
pub fn save(song: &Song, path: &Path) -> Result<()> {
    let mut s = song.clone();
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = abs.parent() {
        each_path(&mut s, &mut |p, rel, _| {
            // 開いたときから見つからないもの（素材のない PC で開いているなど）は、あるはずの場所から数える（`resolve`）。あとで見つかったかは、
            // 次に開くときに見る（つながらない NAS の素材があると、見に行くたびに、画面が何十秒も止まる）
            let near = rel.take().map(|r| if to_windows_path(&r).is_some() { PathBuf::from(r) } else { dir.join(r) });
            let at = near.as_deref().unwrap_or(Path::new(p.as_str()));
            // (絶対パスでないものと、Linux・macOS で見た Windows の場所からは、数えられない)
            let here = at.is_absolute() && (cfg!(windows) || to_windows_path(&at.to_string_lossy()).is_none());
            let r = lemonteavideo_core::io::relative_path(dir, at).filter(|_| here);
            // ドライブが違って相対にできなくても、あるはずの場所は忘れない（自動保存は、曲と別のドライブのことが多い）
            *rel = r.or(near).map(|r| r.to_string_lossy().replace('\\', "/"));
        });
    }
    write_atomic(path, to_string(&s).as_bytes()).map_err(|e| tf!("{} に保存できません: {e}", path.display()))
}

pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!("~{}-{name}", std::process::id()));
    let r = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all())).and_then(|_| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

type OnPath<'a> = &'a mut dyn FnMut(&mut String, &mut Option<String>, &mut Option<String>);

/// 曲の中の、ファイルの場所（素材と、サンプラーのファイルと、ジャケット）を順に
fn each_path(s: &mut Song, f: OnPath) {
    if let Some(p) = &mut s.cover {
        f(&mut p.path, &mut p.relative_path, &mut p.home_path);
    }
    for m in &mut s.media {
        let m = Arc::make_mut(m);
        f(&mut m.path, &mut m.relative_path, &mut m.home_path);
    }
    for t in &mut s.tracks {
        if matches!(t.source, Source::File { .. })
            && let Source::File { path, relative_path, home_path, .. } = &mut Arc::make_mut(t).source
        {
            f(path, relative_path, home_path);
        }
    }
}

/// 開いた曲の、ファイルの場所を決める。相対パスは、保存のたびに今の場所から数えるので、見つかれば持たない。
/// 見つからなければ、あるはずの場所を絶対パスで持つ（どのフォルダに保存し直しても、正しく数えられるように）
fn resolve(path: &mut String, rel: &mut Option<String>, home: &mut Option<String>, dir: &Path) {
    let near = rel.take().map(|r| lemonteavideo_core::io::joined(dir, &r));
    // 元の場所 → 保存したときの場所 → 曲のファイルからの相対
    if let Some(h) = home.clone().filter(|h| Path::new(h).exists()) {
        *path = h;
        *home = None;
    } else if !Path::new(path.as_str()).exists()
        && let Some(p) = near
    {
        let at = p.to_string_lossy().into_owned();
        if p.exists() {
            let old = std::mem::replace(path, at);
            home.get_or_insert(old);
        } else {
            *rel = Some(at);
        }
    }
}

/// 見つからないファイル
pub fn missing(s: &Song) -> Vec<String> {
    let mut v: Vec<String> = s.media.iter().map(|m| m.path.clone()).collect();
    v.extend(s.tracks.iter().filter_map(|t| if let Source::File { path, .. } = &t.source { Some(path.clone()) } else { None }));
    v.sort();
    v.dedup();
    v.retain(|p| !Path::new(p).exists());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Editor, Op};
    use crate::model::{Clip, Media, Note, Track, TrackKind};

    #[test]
    fn songs_come_back_the_same_and_find_their_files() {
        let d = std::env::temp_dir().join(format!("ltv-song-io-{}", std::process::id()));
        let (a, b) = (d.join("元"), d.join("別の PC"));
        std::fs::create_dir_all(a.join("素材")).unwrap();
        std::fs::create_dir_all(b.join("素材")).unwrap();
        let wav = a.join("素材").join("歌.wav");
        std::fs::write(&wav, "x").unwrap();
        let mut e = Editor::new(Song { name: "曲".into(), ..Default::default() });
        let notes = (0..200).map(|i| Note { lyric: (i % 3 == 0).then(|| "ら".into()), ..Note::new(i * 960, 900, 60 + (i % 12) as u8, 100) }).collect();
        e.apply_all(vec![
            Op::AddMedia { media: Media { path: wav.to_string_lossy().into_owned(), secs: 3.0, rate: 48000, ..Default::default() } },
            Op::AddTrack { track: Track { name: "メロディー".into(), clips: vec![Arc::new(Clip::notes(0, 200 * 960, notes))], ..Default::default() }, index: None },
            Op::AddTrack { track: Track { kind: TrackKind::Bus, ..Default::default() }, index: None },
        ])
        .unwrap();
        std::fs::write(a.join("素材").join("表紙.png"), "x").unwrap();
        e.apply(Op::SetTags { tags: [("artist".to_string(), Some("名前".to_string()))].into(), cover: Some(Some(a.join("素材").join("表紙.png").to_string_lossy().into())) }).unwrap();
        let f = a.join("曲.ltvsong");
        save(e.song(), &f).unwrap();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.lines().any(|l| l.trim().starts_with("[2,960,900,61,100]")), "音符は 1 行に 1 つ\n{}", text.lines().take(60).collect::<Vec<_>>().join("\n"));
        let want = e.song().as_ref().clone();
        assert_eq!(load(&f).unwrap(), want);
        let raw = from_str(&text).unwrap();
        assert_eq!((raw.media[0].relative_path.as_deref(), raw.cover.unwrap().relative_path.as_deref()), (Some("素材/歌.wav"), Some("素材/表紙.png")));
        // 別の PC: フォルダごと写して、元の場所がない
        std::fs::copy(&f, b.join("曲.ltvsong")).unwrap();
        std::fs::rename(&wav, b.join("素材").join("歌.wav")).unwrap();
        let other = load(&b.join("曲.ltvsong")).unwrap();
        assert!(other.media[0].path.contains("別の PC") && other.media[0].home_path.as_deref() == Some(want.media[0].path.as_str()), "{:?}", other.media[0]);
        assert!(missing(&other).is_empty());
        save(&other, &b.join("曲.ltvsong")).unwrap();
        // 元の PC に戻すと、元の場所に戻る
        std::fs::rename(b.join("素材").join("歌.wav"), &wav).unwrap();
        std::fs::copy(b.join("曲.ltvsong"), &f).unwrap();
        let home = load(&f).unwrap();
        assert_eq!((home.media[0].path.as_str(), home.media[0].home_path.as_deref()), (want.media[0].path.as_str(), None));
        // 違うファイル・新しい版
        assert!(from_str("{}").is_err() && from_str("x").is_err());
        assert!(from_str(&text.replace("\"schema_version\": 1", "\"schema_version\": 99")).unwrap_err().contains("新しい版"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 素材が見つからない間に保存しても、曲のファイルから見た素材の場所の記録は、消えず、ずれない
    #[test]
    fn missing_files_keep_where_they_should_be() {
        let d = std::env::temp_dir().join(format!("ltv-song-rel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let at = |dir: &str| {
            let p = d.join(dir);
            std::fs::create_dir_all(&p).unwrap();
            p.join("曲.ltvsong")
        };
        let rel = |f: &Path| from_str(&std::fs::read_to_string(f).unwrap()).unwrap().media[0].relative_path.clone().unwrap_or_default();
        let (a, wav) = (at("元"), d.join("元").join("素材").join("歌.wav"));
        let put = || {
            std::fs::create_dir_all(wav.parent().unwrap()).unwrap();
            std::fs::write(&wav, "x").unwrap();
        };
        let gone = || std::fs::remove_file(&wav).unwrap();
        put();
        let new = Song { media: vec![Arc::new(Media { id: "m1".into(), path: wav.to_string_lossy().into_owned(), ..Default::default() })], ..Default::default() };
        // この起動で足したもの: 見えなくなってから、もう 1 回保存しても
        save(&new, &a).unwrap();
        gone();
        save(&new, &a).unwrap();
        assert_eq!(rel(&a), "素材/歌.wav");
        // 開いたあとで見えなくなって、別のフォルダに 2 回保存しても
        put();
        let s = load(&a).unwrap();
        gone();
        let b = at("新しい版");
        for _ in 0..2 {
            save(&s, &b).unwrap();
            assert_eq!(rel(&b), "../元/素材/歌.wav");
        }
        // 曲のファイルだけを、素材のない所へ持っていって保存しても。そこから、さらに別のフォルダに保存しても
        let (c, e) = (at("曲だけ"), at("曲だけ/中"));
        std::fs::copy(&a, &c).unwrap();
        let s = load(&c).unwrap();
        for _ in 0..2 {
            save(&s, &e).unwrap();
            save(&s, &c).unwrap();
            assert_eq!((rel(&c).as_str(), rel(&e).as_str()), ("素材/歌.wav", "../素材/歌.wav"));
        }
        assert_eq!(missing(&s), [wav.to_string_lossy()]);
        // 自動保存（別のフォルダに書いたもの）から、素材が見えないまま戻して、元の所に保存しても
        let auto = at("自動保存");
        for s in [&s, &new] {
            save(s, &auto).unwrap();
            let to = if std::ptr::eq(s, &new) { &a } else { &c };
            save(&load(&auto).unwrap(), to).unwrap();
            assert_eq!(rel(to), "素材/歌.wav");
        }
        // ドライブが違っても忘れず（Windows）、ほかの OS の場所には、相対パスを作らない
        let media = |path: &str, rel: Option<&str>| Song { media: vec![Arc::new(Media { id: "m1".into(), path: path.into(), relative_path: rel.map(Into::into), ..Default::default() })], ..Default::default() };
        if cfg!(windows) {
            save(&media("R:\\曲\\素材\\歌.wav", Some("Q:\\work\\素材\\歌.wav")), &auto).unwrap();
            assert_eq!(rel(&auto), "Q:/work/素材/歌.wav");
            assert_eq!(load(&auto).unwrap().media[0].relative_path.as_deref(), Some("Q:\\work\\素材\\歌.wav"));
            // つながらない NAS の素材を、見に行かない（どこにもないことが決まっている番号。見に行くと 20 秒ほど待つ）
            let t = std::time::Instant::now();
            save(&media("\\\\192.0.2.1\\share\\歌.wav", Some("素材/歌.wav")), &auto).unwrap();
            assert!(t.elapsed().as_secs_f64() < 2.0 && rel(&auto) == "素材/歌.wav", "{:?}", t.elapsed());
        } else {
            for p in ["C:/素材/歌.wav", "//nas/素材/歌.wav"] {
                save(&media(p, None), &auto).unwrap();
                assert_eq!(rel(&auto), "", "{p}");
                // Windows で、相対にできずに書いた場所は、どのフォルダに保存し直しても、そのまま
                save(&media("R:/曲/歌.wav", Some(p)), &auto).unwrap();
                save(&load(&auto).unwrap(), &e).unwrap();
                assert_eq!((rel(&auto).as_str(), rel(&e).as_str()), (p, p));
            }
            save(&s, &e).unwrap();
        }
        // 開いたあとで、元の場所に素材が戻れば、次に開いて保存したときに、そこから数える
        let back = at("戻る");
        std::fs::copy(&c, &back).unwrap();
        let s = load(&back).unwrap();
        put();
        save(&s, &back).unwrap();
        assert_eq!(rel(&back), "素材/歌.wav");
        save(&load(&back).unwrap(), &back).unwrap();
        assert_eq!(rel(&back), "../元/素材/歌.wav");
        gone();
        // あとから、記録の場所に素材を置けば見つかる
        std::fs::create_dir_all(c.with_file_name("素材")).unwrap();
        std::fs::write(c.with_file_name("素材").join("歌.wav"), "x").unwrap();
        for f in [&c, &e] {
            let s = load(f).unwrap();
            assert!(missing(&s).is_empty() && s.media[0].path.contains("曲だけ") && s.media[0].home_path.as_deref() == Some(&*wav.to_string_lossy()), "{:?}", s.media[0]);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 新しい版のファイルは断る。ただし、この版で開けると書いてあれば開き、知らない項目は、どこにあっても残す
    #[test]
    fn newer_files_are_refused_or_keep_what_we_do_not_know() {
        let now = env!("CARGO_PKG_VERSION");
        let head = |app: &str, min: &str| json!({
            "format": FORMAT, "schema_version": 1, "app_version": app, "min_app_version": min, "name": "先の曲",
            "tempo": [{ "at": 0, "bpm": 120.0, "x": 1 }, { "at": 3840, "bpm": 90.0 }], "meter": [{ "bar": 0, "num": 4, "den": 4, "x": 2 }],
            "chords": [{ "at": 0, "len": 3840, "chord": "C", "x": 3 }], "sections": [{ "at": 0, "kind": "verse", "x": 4 }], "markers": [{ "at": 9, "name": "a", "x": 5 }],
            "cue": { "gain_db": 0.0, "x": 6, "click": { "on": true, "x": 7 } },
            "tracks": [
                { "id": "t1", "source": { "type": "gm", "program": 4, "x": 8 }, "x": 9, "lanes": [{ "param": "gain", "points": [[0, 0.0]], "x": 10 }],
                  "channel": { "inserts": [{ "id": 3, "kind": "eq", "x": 11 }], "sends": [{ "to": "t2", "x": 12 }, { "to": "t2", "x": 13 }] },
                  "clips": [{ "id": "c1", "at": 0, "made": { "style": "pop", "part": "bass", "x": 14 }, "notes": { "len": 100, "list": [[1, 0, 10, 60, 100, { "x": 15 }]], "x": 16 } }] },
                { "id": "t2", "kind": "bus" },
                { "id": "t3", "kind": "audio", "clips": [{ "id": "c2", "at": 0, "audio": { "media": "m1", "secs": 1.0, "voice": { "notes": [{ "id": 7, "from": 0.0, "to": 1.0, "found": 60.0, "pitch": 60.0, "x": 17 }] } } }] }
            ]
        }).to_string();
        assert!(from_str(&head("99.0.0", "99.0.0")).unwrap_err().contains("99.0.0"));
        assert!(from_str(&head("99.0.0", "?")).unwrap_err().contains("99.0.0"));
        let s = from_str(&head("99.0.0", now)).unwrap();
        fn count(v: &Value) -> Vec<i64> {
            match v {
                Value::Object(o) => o.iter().flat_map(|(k, v)| if k == "x" { vec![v.as_i64().unwrap()] } else { count(v) }).collect(),
                Value::Array(a) => a.iter().flat_map(count).collect(),
                _ => vec![],
            }
        }
        let all = |s: &Song| { let mut v = count(&serde_json::from_str(&to_string(s)).unwrap()); v.sort(); v };
        assert_eq!(all(&s), (1..=17).collect::<Vec<_>>());
        assert_eq!(from_str(&to_string(&s)).unwrap(), s);
        // 編集しても残り、消したもの・種類を変えたものの分だけがなくなる
        let mut e = Editor::new(s);
        e.apply_all(vec![
            Op::AddTrack { track: Track::default(), index: Some(0) },
            Op::SetTrack { id: "t1".into(), name: Some("前".into()), color: None, source: Some(Source::Synth { preset: "lead".into(), values: Default::default() }), fixed: None, index: None },
            Op::SetChords { chords: vec![], from: None, to: None },
        ])
        .unwrap();
        assert_eq!(all(e.song()), [1, 2, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17]);
        // いつもの曲には、何も溜まらない
        assert!(from_str(&to_string(&Song::default())).unwrap().rest.is_empty());
    }
}

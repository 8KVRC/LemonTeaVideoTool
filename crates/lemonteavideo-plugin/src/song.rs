//! 作曲プロジェクト (音声編集の `.ltvsong`) を、動画編集の素材として読む。
//!
//! 素材の読み込みのプラグインと同じしくみ（`import`）に、内蔵のものとして入る。音声編集の exe (`lemonteavideo-daw.exe`) を
//! 画面なしで動かして、マスターの音を可逆の中間ファイル（32-bit float の WavPack。64-bit float の曲は WAV）にする。
//! 曲・使っている音声ファイル・音色のファイルのどれかが変わると、中間ファイルの鍵が変わる（`changed` で分かる）。

use crate::ltv::{DETAIL_EXTENSIONS, Progress};
use crate::{PluginInfo, Result};
use lemonteavideo_core::Media;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// 中間ファイルの記録に書く ID
pub const ID: &str = "builtin:ltvsong";
pub const EXT: &str = "ltvsong";

pub fn is_song(file: &Path) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXT))
}

/// 音声編集の exe（同じフォルダのもの。試験では環境変数で）
fn exe() -> PathBuf {
    std::env::var_os("LEMONTEAVIDEO_DAW").map(PathBuf::from).unwrap_or_else(|| std::env::current_exe().unwrap_or_default().with_file_name(format!("lemonteavideo-daw{}", std::env::consts::EXE_SUFFIX)))
}

/// 一覧に出るプラグインと同じ形にしたもの。版は、音の作り方が変わったときに上げる（前の中間ファイルを使わないように）
pub fn importer() -> PluginInfo {
    serde_json::from_value(serde_json::json!({
        "id": ID, "format": crate::Format::Ltv, "kind": crate::Kind::MediaImport, "name": tr!("音声編集"), "version": "2", "path": exe(),
        "details": [[DETAIL_EXTENSIONS, EXT]],
    }))
    .expect("PluginInfo")
}

/// 音を決めるもの（曲の中身・使っている音声・音色のファイルの大きさと時刻、GM の音色の設定）
pub fn depends(file: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(file) else { return String::new() };
    // 素材の指紋は、大きなファイルの真ん中を見ない。音符の多い曲で、大きさの変わらない直しをしても気づくように、全部を混ぜる
    let all = text.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let mut out = format!("|{all:016x}");
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return out };
    let mut add = |p: &str| {
        // 曲と一緒に動かしたファイルは、曲から見た場所にある
        let abs = [PathBuf::from(p)].into_iter().chain(Path::new(p).file_name().and_then(|n| Some(file.parent()?.join(n)))).find(|p| p.is_file());
        let m = abs.and_then(|p| std::fs::metadata(p).ok());
        let t = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
        out += &format!("|{p}|{}|{t}", m.map_or(0, |m| m.len()));
    };
    for m in v["media"].as_array().into_iter().flatten() {
        add(m["path"].as_str().unwrap_or_default());
    }
    let mut gm = false;
    for t in v["tracks"].as_array().into_iter().flatten() {
        match t["source"]["type"].as_str() {
            Some("file") => add(t["source"]["path"].as_str().unwrap_or_default()),
            Some("gm") => gm = true,
            _ => {}
        }
    }
    if gm {
        // 一緒に配るもの・OS のものは、大きさだけを見る（アプリの場所が変わっても、作り直さない）
        match crate::gm::chosen(setting(crate::gm::KEY).filter(|s| s != crate::gm::OS).as_deref()) {
            Some(p) => add(&p.to_string_lossy()),
            None => {
                let p = crate::gm::chosen(setting(crate::gm::KEY).as_deref()).or_else(crate::gm::usual);
                out += &format!("|gm {}", p.and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len()));
            }
        }
    }
    out
}

/// 設定ファイルの文字の値（media に頼らないように、ここで読む）
fn setting(key: &str) -> Option<String> {
    let f = lemonteavideo_core::dirs::config()?.join("lemonteavideo").join("settings.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok()?;
    v[key].as_str().map(str::to_string)
}

/// 中間ファイルの拡張子
pub fn output_ext(file: &Path) -> &'static str {
    let v = std::fs::read_to_string(file).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).unwrap_or_default();
    // WavPack は 64-bit float を持てない
    if v["settings"]["audio_processing"] == "float64" { "wav" } else { "wv" }
}

/// 曲を鳴らして `out` に書く
pub fn render(file: &Path, out: &Path, progress: &mut dyn Progress) -> Result<()> {
    let exe = exe();
    if !exe.is_file() {
        return Err(tf!("{} が見つかりません", exe.display()));
    }
    let mut c = Command::new(&exe);
    c.arg("--render").arg(file).arg(out).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::import::no_window(&mut c);
    let mut child = c.spawn().map_err(|e| tf!("{} を起動できません: {e}", exe.display()))?;
    let lines = child.stdout.take().map(std::io::BufReader::new);
    // 読まずにおくと、注意がたくさん出たときに管がいっぱいになって、相手が止まる
    let mut errors = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut e = Vec::new();
        errors.iter_mut().for_each(|s| drop(s.read_to_end(&mut e)));
        String::from_utf8_lossy(&e).into_owned()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for l in lines.into_iter().flat_map(|l| l.lines()).map_while(std::result::Result::ok) {
            if let Some(p) = l.strip_prefix("progress ").and_then(|p| p.trim().parse::<f64>().ok()) {
                let _ = tx.send(p);
            }
        }
    });
    let status = loop {
        if progress.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(tr!("止めました").into());
        }
        if let Some(p) = rx.try_iter().last() {
            progress.report(p, tr!("曲を鳴らしています"));
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let _ = reader.join();
    if status.success() && out.is_file() {
        return Ok(());
    }
    let e = errors.join().unwrap_or_default();
    Err(e.lines().rev().find(|l| !l.trim().is_empty()).map_or_else(|| tr!("曲を音にできませんでした").to_string(), str::to_string))
}

/// 素材 `m` のもとの作曲プロジェクト（作曲プロジェクトから作った素材なら）
pub fn original(m: &Media) -> Option<PathBuf> {
    let o = m.extra.get(lemonteavideo_core::io::IMPORTED_FROM)?;
    (o.get("plugin")?.as_str()? == ID).then(|| lemonteavideo_core::io::imported_original(m)).flatten()
}

/// もとの曲（か、使っているファイル）が、素材にしたときから変わっていれば、その曲の場所と、今の鍵
pub fn changed(m: &Media) -> Option<(PathBuf, String)> {
    let file = original(m).filter(|f| f.is_file())?;
    let key = crate::import::song_key(&file)?;
    // 中間ファイルは、鍵の名前のフォルダに入っている。ほかの場所のもの（協力者から受け取った写しなど）は、記録の鍵と比べる
    let p = Path::new(&m.path);
    let now = p.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
    let kept = m.extra.get(lemonteavideo_core::io::IMPORTED_FROM).and_then(|o| o.get("key")).and_then(|k| k.as_str()).map(str::to_string);
    (kept.or(now).as_deref() != Some(key.as_str())).then_some((file, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_is_claimed_and_its_key_follows_the_files_it_uses() {
        let dir = std::env::temp_dir().join(format!("ltv-song-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (song, wav) = (dir.join("曲.ltvsong"), dir.join("歌.wav"));
        std::fs::write(&wav, b"abc").unwrap();
        std::fs::write(&song, serde_json::json!({"media": [{"id": "m1", "path": wav}], "settings": {}}).to_string()).unwrap();
        let (p, c) = crate::import::claim(&song).unwrap();
        assert_eq!((p.id.as_str(), c), (ID, crate::import::Claim::Yes));
        let key = crate::import::song_key(&song).unwrap();
        assert_eq!(crate::import::song_key(&song), Some(key.clone()));
        let mut m: Media = serde_json::from_value(serde_json::json!({"id": "m1", "path": dir.join(&key).join("曲.ltvsong.wv"), "info": {"duration": 1.0}})).unwrap_or_else(|e| panic!("{e}"));
        m.extra.insert(lemonteavideo_core::io::IMPORTED_FROM.into(), serde_json::json!({"original": song, "plugin": ID}));
        assert_eq!(changed(&m), None);
        // 使っている音声ファイルが変わると、変わったと分かる
        std::fs::write(&wav, b"abcd").unwrap();
        assert_eq!(changed(&m).map(|c| c.0), Some(song.clone()));
        assert_eq!(output_ext(&song), "wv");
        std::fs::write(&song, r#"{"settings": {"audio_processing": "float64"}}"#).unwrap();
        assert_eq!(output_ext(&song), "wav");
        // 3 MB の曲の真ん中を、大きさを変えずに直す
        let big = |mid: char| format!(r#"{{"settings": {{}}, "a": "{}{mid}{}"}}"#, "x".repeat(1_500_000), "x".repeat(1_500_000));
        std::fs::write(&song, big('y')).unwrap();
        let key = crate::import::song_key(&song);
        std::fs::write(&song, big('z')).unwrap();
        assert_ne!(crate::import::song_key(&song), key);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 協力者に渡すときは代わりの WavPack だけが入り、返ってくると、元の PC では元の作曲プロジェクトにつながる
    #[test]
    fn a_song_comes_back_from_a_collaborator() {
        use lemonteavideo_core::{Project, collab, io};
        let dir = std::env::temp_dir().join(format!("ltv-song-trip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("home");
        let song = home.join("曲.ltvsong");
        std::fs::create_dir_all(home.join("proj")).unwrap();
        std::fs::write(&song, r#"{"settings": {}}"#).unwrap();
        let key = crate::import::song_key(&song).unwrap();
        let wv = home.join("imported").join(&key).join("曲.ltvsong.wv");
        std::fs::create_dir_all(wv.parent().unwrap()).unwrap();
        std::fs::write(&wv, b"wavpack").unwrap();
        let mut p = Project::new("t", Default::default());
        let mut m: Media = serde_json::from_value(serde_json::json!({"id": "m1", "path": wv, "info": {"duration": 1.0}})).unwrap();
        m.extra.insert(io::IMPORTED_FROM.into(), serde_json::json!({"original": song, "plugin": ID, "key": key}));
        p.media.push(m);
        io::save(&mut p, &home.join("proj").join("a.ltvproj")).unwrap();

        let out = dir.join("handed");
        let b = collab::handover(&p, false);
        assert_eq!(b.files.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(), ["Media/曲.ltvsong.wv"]);
        collab::write_folder(&b, "a.ltvproj", &out, &mut |_| true).unwrap();
        // 協力者の PC には、元の曲がない: 代わりの WavPack を使い、作り直しも聞かない
        std::fs::rename(&home, dir.join("hidden")).unwrap();
        let (mut q, _) = io::load(&out.join("a.ltvproj")).unwrap();
        assert!(Path::new(&q.media[0].path).starts_with(&out) && Path::new(&q.media[0].path).is_file());
        assert_eq!((original(&q.media[0]), changed(&q.media[0])), (Some(song.clone()), None));
        io::save(&mut q, &out.join("a.ltvproj")).unwrap();
        let (q, _) = io::load(&out.join("a.ltvproj")).unwrap();
        let back = dir.join("returned");
        let b = collab::give_back(&q).unwrap();
        assert!(b.files.is_empty(), "渡された曲は、返すものに入れない");
        collab::write_folder(&b, "a.ltvproj", &back, &mut |_| true).unwrap();

        // 元の PC に戻ると、元の中間ファイルと曲に戻る
        std::fs::rename(dir.join("hidden"), &home).unwrap();
        let (r, _) = io::load(&back.join("a.ltvproj")).unwrap();
        assert_eq!(Path::new(&r.media[0].path), wv);
        assert_eq!((original(&r.media[0]), changed(&r.media[0])), (Some(song.clone()), None));
        // その間に曲を直していれば、入れ替えるかを聞ける
        std::fs::write(&song, r#"{"settings": {}, "name": "直した"}"#).unwrap();
        assert_eq!(changed(&r.media[0]).map(|c| c.0), Some(song));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

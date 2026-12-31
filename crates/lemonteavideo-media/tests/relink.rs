//! 見つからない素材に当てるファイルを調べる（`relink::check`）・命令を作る（`relink::command`）

use lemonteavideo_core::command::{Command, apply};
use lemonteavideo_core::testsupport::testmedia;
use lemonteavideo_core::*;
use lemonteavideo_media::relink::{Checked, check, command};
use std::path::{Path, PathBuf};

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Windows の絶対パスを、開いたプロジェクトの中での形に（Windows のほかでは、区切りが `/` になっている）
fn kept(p: &str) -> String {
    if cfg!(windows) { p.into() } else { io::from_windows_path(p).unwrap() }
}

fn proxy(path: &str) -> ProxyRef {
    ProxyRef { path: path.into(), relative_path: None, home_path: None, origin: ProxyOrigin::Manual, source_fx: None, alpha: None }
}

/// 命令の中のプロキシ・前のプロキシを外すか・情報を替えるか
fn parts(c: Command) -> (Option<String>, bool, bool) {
    match c {
        Command::RelinkMedia { proxy, clear_proxy, info, .. } => (proxy.map(|p| p.path), clear_proxy, info.is_some()),
        _ => panic!(),
    }
}

#[test]
fn checks_the_new_file() {
    let (Some(cam1), Some(cam2), Some(two)) = (testmedia("Proxies/cam1_Proxy.mov"), testmedia("Proxies/cam2_Proxy.mov"), testmedia("two_audio.mp4")) else { return };
    let t = Tmp(std::env::temp_dir().join(format!("lemonteavideo-media-relink-{}", std::process::id())));
    let new = t.0.join("移した先");
    std::fs::create_dir_all(new.join("Proxies")).unwrap();
    let clip = new.join("clip.mov");
    std::fs::copy(&cam1, &clip).unwrap();

    // 前は D:\rec にあった素材
    let mut p = Project::new("t", SequenceSettings::default());
    let add = Command::AddMedia { path: kept(r"D:\rec\clip.mov"), info: Some(lemonteavideo_media::probe::probe(&cam1).unwrap()), proxy: Some(proxy(&kept(r"D:\rec\Proxies\clip_Proxy.mkv"))), fingerprint: io::fingerprint(&cam1).ok() };
    apply(&mut p, &add).unwrap();
    let mut m = p.media[0].clone();

    // 中身が同じ: 情報はそのまま。プロキシは、ないうちは前の記録を残し、新しい場所にあればそれに
    let c = check(&m, &clip).unwrap();
    assert_eq!((c.same, c.matches(), c.differences.len()), (Some(true), true, 0));
    assert_eq!(parts(command(&m, &c)), (None, false, false));
    let near = new.join("Proxies").join("clip_Proxy.mkv");
    std::fs::copy(&cam2, &near).unwrap();
    assert_eq!(parts(command(&m, &c)), (Some(s(&near)), false, false));
    // 前のプロキシが今もあれば、替えない
    m.proxy = Some(proxy(&s(&cam2)));
    assert_eq!(parts(command(&m, &c)), (None, false, false));
    // 手で選んだ別の名前のプロキシも、一緒に移っていれば見つける
    let hand = new.join("手で選んだ.mov");
    std::fs::rename(&near, &hand).unwrap();
    m.proxy = Some(proxy(&kept(r"D:\rec\手で選んだ.mov")));
    assert_eq!(parts(command(&m, &c)).0, Some(s(&hand)));

    // 中身が違う（長さなどは同じ）: 確かめが要る。前のプロキシは使わない
    let c = check(&m, &cam2).unwrap();
    assert_eq!((c.same, c.matches(), c.differences.clone()), (Some(false), false, vec![]));
    assert_eq!(parts(command(&m, &Checked { path: new.join("ほか.mov"), ..c })), (None, true, true));
    // 違う所の一覧
    let c = check(&m, &two).unwrap();
    let d = c.differences.join("\n");
    for want in ["長さ: 0:00:20.00 → 0:00:05.00", "映像の大きさ: 640x360 → 1280x720", "フレームレート: 60 → 30", "音声: 1 本 → 2 本"] {
        assert!(d.contains(want), "{want} がない:\n{d}");
    }
    // 中身の記録がなければ、長さなどで決める
    m.fingerprint = None;
    assert!(check(&m, &cam2).unwrap().matches() && !check(&m, &two).unwrap().matches());

    // 種類の違うもの・ないファイル・読めないファイルは断る
    for name in ["logo.png", "master.wav"] {
        let Some(f) = testmedia(name) else { continue };
        assert!(check(&m, &f).unwrap_err().contains("種類"));
    }
    std::fs::write(new.join("text.mov"), b"not a movie").unwrap();
    assert!(check(&m, &new.join("text.mov")).is_err() && check(&m, &new.join("ない.mov")).is_err());
}

/// ないファイルを開いたとき: FFmpeg の英語の文（日本語の名前だと「Illegal byte sequence」）でなく「見つかりません」と分かる文にする。
/// あるのに読めないファイルは、今までどおり FFmpeg の理由
#[test]
fn missing_files_are_told_plainly() {
    use lemonteavideo_media::{MediaError, audio_reader::AudioReader, probe, still, video::VideoDecoder};
    let dir = std::env::temp_dir().join(format!("lemonteavideo-missing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let errors = |p: &std::path::Path| {
        [
            VideoDecoder::open(p, 64, 64).err().unwrap().to_string(),
            AudioReader::<f32>::open(p, None, 48000, 2).err().unwrap().to_string(),
            probe::probe(p).unwrap_err().to_string(),
            still::decode(p, 0, 0).err().unwrap().to_string(),
        ]
    };
    let missing = MediaError::Missing.to_string();
    for name in ["none.mov", "移した素材.mov"] {
        assert_eq!(errors(&dir.join(name)), [missing.as_str(); 4]);
    }
    let broken = dir.join("壊れた素材.mov");
    std::fs::write(&broken, "これは動画ではない").unwrap();
    assert!(errors(&broken).iter().all(|e| *e != missing && e.starts_with("FFmpeg")), "{:?}", errors(&broken));
    let _ = std::fs::remove_dir_all(&dir);
}

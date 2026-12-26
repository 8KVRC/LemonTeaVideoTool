//! 素材の隣に書けないとき、環境設定で決めたフォルダにプロキシを作る（`io::spare_proxy_path`）。
//! フォルダはプロセス全体の設定なので、ほかの試験と分ける。書けない所は、`Proxies` という名前のファイルを置いて作る

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::{Project, ProxyOrigin, ProxyRef, SequenceSettings, io};
use lemonteavideo_media::proxy::{self, Backend, Created, Event, ProxySettings};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

fn clip(ff: &Path, out: &Path, hue: u32) {
    let src = format!("testsrc2=s=320x180:r=30:d=1,hue=h={hue}");
    let st = std::process::Command::new(ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", &src, "-f", "lavfi", "-i", "sine=d=1", "-c:v", "mpeg4", "-c:a", "aac"]).arg(out).status();
    assert!(st.unwrap().success());
}

#[test]
fn made_in_the_spare_folder_when_the_media_folder_is_read_only() {
    let Some(ff) = lemonteavideo_core::testsupport::ffmpeg_exe() else { return };
    let dir = std::env::temp_dir().join(format!("ltv_proxy_spare_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let card = |n: &str| {
        let d = dir.join(n);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Proxies"), b"").unwrap();
        d.join("C0001.MP4")
    };
    let (a, b) = (card("card1"), card("card2"));
    clip(&ff, &a, 0);
    std::fs::copy(&a, &b).unwrap();
    let (s, cancel) = (ProxySettings::default(), AtomicBool::new(false));
    let make = |src: &Path| proxy::create_on(&ff, src, &s, false, &Backend::Cpu, &cancel, &mut |_| {});
    // 決めていなければ、今までどおり理由を知らせる
    io::set_spare_proxy_dir(None);
    let e = make(&a).unwrap_err();
    assert!(e.contains("書き込めません") && e.contains("card1"), "{e}");
    let spare = dir.join("spare");
    io::set_spare_proxy_dir(Some(spare.clone()));
    assert_eq!(io::find_conventional_proxy(&a), None);
    let Created::Made(p) = make(&a).unwrap() else { panic!("もうあることになった") };
    assert!(p.starts_with(&spare) && p.file_name().unwrap() == "C0001_Proxy.mkv", "{p:?}");
    assert!(p.parent().unwrap().file_name().unwrap().to_string_lossy().starts_with("C0001-"));
    assert_eq!(io::find_conventional_proxy(&a), Some(p.clone()));
    assert_eq!(make(&a), Ok(Created::Existing(p.clone())));
    // 途中のファイル・書けるか試したファイルは残らない
    assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    // 中身が同じなら、別の場所にあっても同じもの。いっしょに作っても取り合わない
    assert_eq!(io::find_conventional_proxy(&b), Some(p.clone()));
    let done = Mutex::new(Vec::new());
    proxy::create_many(&ff, &[a.clone(), b.clone()], &s, true, &cancel, &|e| {
        if let Event::Done { item, result } = e {
            done.lock().unwrap().push((item, result.unwrap()));
        }
    });
    let done = done.into_inner().unwrap();
    assert_eq!(done.len(), 2);
    assert!(done.iter().all(|d| matches!(&d.1, Created::Made(x) | Created::Existing(x) if *x == p)), "{done:?}");
    assert!(lemonteavideo_media::probe::probe(&p).unwrap().video.is_some());
    // カードを差し替えて同じパスが別の動画になったら、前のものは使わずに新しく作る
    clip(&ff, &a, 120);
    assert_eq!(io::find_conventional_proxy(&a), None);
    let Created::Made(q) = make(&a).unwrap() else { panic!("前の動画のプロキシを使った") };
    assert!(q != p && p.is_file() && q.starts_with(&spare));
    // プロジェクトに書いてあるプロキシがなくなっていても、ここから見つける
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let gone = ProxyRef { path: dir.join("nai").join("C0001_Proxy.mkv").to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None };
    ed.apply(Command::AddMedia { path: a.to_string_lossy().into_owned(), info: None, proxy: Some(gone), fingerprint: None }).unwrap();
    io::resolve_media_paths(&mut ed.project, &dir);
    assert_eq!(PathBuf::from(&ed.project.media[0].proxy.as_ref().unwrap().path), q);
    // 素材の隣に書けるようになれば隣に作り、隣のものを先に使う
    std::fs::remove_file(dir.join("card1").join("Proxies")).unwrap();
    let Created::Made(r) = proxy::create_on(&ff, &a, &s, true, &Backend::Cpu, &cancel, &mut |_| {}).unwrap() else { panic!() };
    assert_eq!(r, dir.join("card1").join("Proxies").join("C0001_Proxy.mkv"));
    assert_eq!(io::find_conventional_proxy(&a), Some(r));
    // オフにすると、作ったものがあっても探さない
    proxy::use_spare_dir(false, &spare.to_string_lossy());
    assert_eq!(io::find_conventional_proxy(&b), None);
    proxy::use_spare_dir(true, &format!(" {} ", spare.display()));
    assert_eq!(io::find_conventional_proxy(&b), Some(p));
    let _ = std::fs::remove_dir_all(&dir);
}

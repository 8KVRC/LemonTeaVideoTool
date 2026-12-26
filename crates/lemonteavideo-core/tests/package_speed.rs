//! 「協力者に渡す」の写す速さを測る（普段は流さない。リリース版で）。
//! `LTV_PACKAGE_SRC` のファイル（`;` で区切る）を `LTV_PACKAGE_DIR` に ZIP とフォルダで写し、読むのと書くのを交互にする写し方（同じ HDD 向け）と
//! ふつうの写し方の速さを出す。できたものは、その都度消す（`LTV_PACKAGE_KEEP` を指定すれば残す。中身を外の道具で確かめるとき）

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::{Project, SequenceSettings, collab};
use std::path::PathBuf;

#[test]
#[ignore]
fn package_speed() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} を指定する"));
    let dir = PathBuf::from(var("LTV_PACKAGE_DIR"));
    let ways = std::env::var("LTV_PACKAGE_WAYS").unwrap_or("zip-turns,zip,folder-turns,folder".into());
    for (k, src) in ways.split(',').zip(var("LTV_PACKAGE_SRC").split(';').cycle()) {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        ed.apply(Command::AddMedia { path: src.into(), info: None, proxy: None, fingerprint: None }).unwrap();
        let mut b = collab::handover(&ed.project, true);
        b.mark_same_hdd(&|_| k.ends_with("turns"));
        let to = dir.join(k);
        let t = std::time::Instant::now();
        if k.starts_with("zip") {
            collab::write_zip(&b, "t.ltvproj", &to, (0, 0), &mut |_| true).unwrap();
        } else {
            collab::write_folder(&b, "t.ltvproj", &to, &mut |_| true).unwrap();
        }
        let s = t.elapsed().as_secs_f64();
        println!("{k:12} {:6.1} MB/s ({:.0} MB、{s:.1} 秒)", b.total_size() as f64 / 1048576.0 / s, b.total_size() as f64 / 1048576.0);
        if std::env::var_os("LTV_PACKAGE_KEEP").is_some() {
            continue;
        }
        if to.is_dir() { std::fs::remove_dir_all(&to).unwrap() } else { std::fs::remove_file(&to).unwrap() }
    }
}

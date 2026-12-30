//! プラグインの読み込みの途中で落ちたことを、次に起動したときに見つける（`live::guard`）

use lemonteavideo_plugin::live;
use std::process::{Command, Stdio};
use std::time::Duration;

/// ほかのウィンドウの代わり（下の試験が、別のプロセスとして動かす）
#[test]
#[ignore]
fn another_window() {
    std::thread::sleep(Duration::from_secs(30));
}

/// 今動いているほかのウィンドウの目印には触らず、終わったプロセスの残した目印だけを、1 つずつ拾って消す
#[test]
fn a_crash_is_not_mistaken_for_another_window() {
    let d = std::env::temp_dir().join(format!("ltv-guard-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let file = d.join("plugin_loading.txt");
    let left = || std::fs::read_dir(&d).unwrap().count();
    let mut other = Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "another_window"]).stdout(Stdio::null()).spawn().unwrap();
    std::fs::write(d.join(format!("plugin_loading_{}.txt", other.id())), "vst3:other").unwrap();
    // 関係のないファイル
    std::fs::write(d.join("plugin_loading_x.txt"), "x").unwrap();
    let (first, kept) = (live::guard(&file), left());
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!((first, kept), (None, 2));
    assert_eq!(live::guard(&file).as_deref(), Some("vst3:other"));
    assert_eq!((live::guard(&file), left()), (None, 1));
    // 番号が、別のソフトに使われているもの（番号 4 は、いつも Windows そのもの）も、落ちたもの
    #[cfg(windows)]
    {
        std::fs::write(d.join("plugin_loading_4.txt"), "clap:a").unwrap();
        assert_eq!(live::guard(&file).as_deref(), Some("clap:a"));
    }
    std::fs::remove_dir_all(&d).unwrap();
}

//! ファイルとフォルダを、OS の画面で開く・ごみ箱へ移す。
//!
//! | | Windows | macOS | Linux |
//! |---|---|---|---|
//! | フォルダ・ページを開く | `explorer` | `open` | `xdg-open` |
//! | ファイルを選んだ状態で、入っているフォルダを開く | `explorer /select` | `open -R` | フォルダを開くだけ |
//! | ごみ箱へ移す | `SHFileOperationW` | Finder に頼む (`osascript`) | `gio trash` |
//!
//! 開けなくても、使う側は何もしない (知らせるほどのことではない)。ごみ箱へ移せないときは、**消さずに**失敗を返す。

use std::path::Path;
use std::process::Command;

#[cfg(windows)]
const OPENER: &str = "explorer";
#[cfg(target_os = "macos")]
const OPENER: &str = "open";
#[cfg(not(any(windows, target_os = "macos")))]
const OPENER: &str = "xdg-open";

/// 起動して、終わりを待たない。Linux・macOS では、終わったプロセスを受け取るスレッドを付ける (受け取らないと、終わったものが残る)
fn start(mut c: Command) {
    if let Ok(mut c) = c.spawn() {
        if !cfg!(windows) {
            std::thread::spawn(move || c.wait());
        }
    }
}

/// フォルダを開く
pub fn open_folder(dir: &Path) {
    let mut c = Command::new(OPENER);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // エクスプローラーは、引用符の外の「,」で引数を分ける (別のフォルダが開く)。Rust は空白のない引数を囲まないので、自分で囲む
        // (「\」で終わるものは、引用符が閉じなくなるので、そのまま)
        let s = dir.display().to_string();
        if s.ends_with('\\') { c.arg(dir) } else { c.raw_arg(format!("\"{s}\"")) };
    }
    #[cfg(not(windows))]
    c.arg(dir);
    start(c);
}

/// ページ (HTML など) を、いつものソフトで開く
pub fn open_file(file: &Path) {
    open_folder(file);
}

/// ファイルの入っているフォルダを開いて、そのファイルを選んだ状態にする
pub fn show_file(file: &Path) {
    let mut c = Command::new(OPENER);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 引数を引用符で囲ませない (「"/select,…"」はエクスプローラーが読めず、別のフォルダが開く)
        c.raw_arg(format!("/select,\"{}\"", file.display()));
    }
    #[cfg(target_os = "macos")]
    c.arg("-R").arg(file);
    #[cfg(not(any(windows, target_os = "macos")))]
    c.arg(file.parent().unwrap_or(file));
    start(c);
}

/// ファイルをごみ箱へ移す。移せなければ `false` (ファイルはそのまま残る)
#[cfg(windows)]
pub fn trash(file: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    // 絶対パスでないと、ごみ箱に入らずに消える
    if !file.is_absolute() || !file.is_file() {
        return false;
    }
    let from: Vec<u16> = file.as_os_str().encode_wide().chain([0, 0]).collect();
    // SAFETY: 終わりが 0 が 2 つの文字の並びを渡し、呼び終わるまで持っている。ほかの項目は 0 (使わない)
    let (r, stopped) = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        (op.wFunc, op.pFrom) = (FO_DELETE, from.as_ptr());
        // (ごみ箱のない場所では、完全に消してよいかを、OS が聞く)
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as _;
        (SHFileOperationW(&mut op), op.fAnyOperationsAborted != 0)
    };
    r == 0 && !stopped
}

#[cfg(not(windows))]
pub fn trash(file: &Path) -> bool {
    if !file.is_absolute() || !file.is_file() {
        return false;
    }
    let mut c;
    if cfg!(target_os = "macos") {
        // パスは文の中に書かずに、引数で渡す (名前の中の引用符などが、命令として読まれないように)
        c = Command::new("osascript");
        c.args(["-e", "on run argv", "-e", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "-e", "end run"]).arg(file);
    } else {
        c = Command::new("gio");
        c.args(["trash", "--"]).arg(file);
    }
    c.stdout(std::process::Stdio::null()).status().is_ok_and(|s| s.success()) && !file.exists()
}

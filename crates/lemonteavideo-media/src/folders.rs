//! ユーザーの、決まったフォルダ（ビデオ・ミュージック・ドキュメント）の場所、ドライブの空き、ファイルの名前に使う日時。
//! 設定と作業用のデータの置き場所は、`lemonteavideo_core::dirs`。

use std::path::{Path, PathBuf};

#[cfg(windows)]
fn known(id: windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: 成否にかかわらず、受け取ったバッファは CoTaskMemFree で返す
    unsafe {
        let hr = SHGetKnownFolderPath(&id, 0, std::ptr::null_mut(), &mut p);
        let r = if hr >= 0 && !p.is_null() {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            Some(PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len))))
        } else {
            None
        };
        CoTaskMemFree(p as *const _);
        r.filter(|d| !d.as_os_str().is_empty())
    }
}

/// Linux の決まり（`~/.config/user-dirs.dirs`。`xdg-user-dirs` が、使う言語の名前で作る）から読む。`key` は `XDG_VIDEOS_DIR` など
#[cfg(any(target_os = "linux", test))]
fn from_user_dirs(text: &str, key: &str, home: &Path) -> Option<PathBuf> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('='))?;
    let v = line.trim().strip_prefix('"')?.strip_suffix('"')?;
    let p = match v.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(v),
    };
    // 使わないフォルダは、ホームそのものになっている
    (p != home && p.has_root()).then_some(p)
}

/// 書いてあれば決まりの場所、なければホームの `name`（あるときだけ）
#[cfg(not(windows))]
fn in_home(_key: &str, name: &str) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    #[cfg(target_os = "linux")]
    {
        let conf = lemonteavideo_core::dirs::config().unwrap_or_else(|| home.join(".config")).join("user-dirs.dirs");
        if let Some(p) = std::fs::read_to_string(conf).ok().and_then(|t| from_user_dirs(&t, _key, &home)) {
            return Some(p);
        }
    }
    Some(home.join(name)).filter(|p| p.is_dir())
}

/// ビデオ
pub fn videos() -> Option<PathBuf> {
    #[cfg(windows)]
    return known(windows_sys::Win32::UI::Shell::FOLDERID_Videos);
    #[cfg(not(windows))]
    in_home("XDG_VIDEOS_DIR", if cfg!(target_os = "macos") { "Movies" } else { "Videos" })
}

/// ミュージック
pub fn music() -> Option<PathBuf> {
    #[cfg(windows)]
    return known(windows_sys::Win32::UI::Shell::FOLDERID_Music);
    #[cfg(not(windows))]
    in_home("XDG_MUSIC_DIR", "Music")
}

/// ドキュメント
pub fn documents() -> Option<PathBuf> {
    #[cfg(windows)]
    return known(windows_sys::Win32::UI::Shell::FOLDERID_Documents);
    #[cfg(not(windows))]
    in_home("XDG_DOCUMENTS_DIR", "Documents")
}

/// `path` のドライブの空き（バイト）。調べられなければ None
#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let w: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: w は 0 で終わる文字列、free は書き込める u64
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(w.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // 数の型が OS で違う
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // macOS の statvfs は、ブロックの数が 32 ビットで、大きなドライブ（16 TB から）では足りない
    // SAFETY: c は 0 で終わる文字列、s は書き込める statfs
    #[cfg(target_os = "macos")]
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        (libc::statfs(c.as_ptr(), &mut s) == 0).then(|| s.f_bavail as u64 * s.f_bsize as u64)
    }
    // SAFETY: c は 0 で終わる文字列、s は書き込める statvfs
    #[cfg(not(target_os = "macos"))]
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(c.as_ptr(), &mut s) == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
    }
}

/// `path` のあるドライブを見分けるもの（2 つの場所が同じドライブかを比べる）。まだないファイルは、あるフォルダまで上がって調べる
pub fn volume(path: &Path) -> Option<std::ffi::OsString> {
    let p = std::path::absolute(path).unwrap_or(path.to_path_buf());
    #[cfg(windows)]
    return p.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        p.ancestors().find_map(|d| std::fs::metadata(d).ok()).map(|m| m.dev().to_string().into())
    }
}

/// ファイルの名前に使う、今の日時（2026-12-29 18-30-05）
pub fn stamp() -> String {
    crate::clock::now().to_string().replace(':', "-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_linux_user_folders_are_read() {
        let home = Path::new("/home/a");
        let t = "# コメント\nXDG_DESKTOP_DIR=\"$HOME/デスクトップ\"\nXDG_VIDEOS_DIR=\"$HOME/ビデオ\"\nXDG_MUSIC_DIR=\"/mnt/music\"\nXDG_PICTURES_DIR=\"$HOME/\"\n";
        assert_eq!(from_user_dirs(t, "XDG_VIDEOS_DIR", home), Some("/home/a/ビデオ".into()));
        assert_eq!(from_user_dirs(t, "XDG_MUSIC_DIR", home), Some("/mnt/music".into()));
        assert_eq!(from_user_dirs(t, "XDG_PICTURES_DIR", home), None);
        assert_eq!(from_user_dirs(t, "XDG_NONE_DIR", home), None);
    }

    #[test]
    fn the_free_space_is_read() {
        let n = free_space(&std::env::temp_dir()).unwrap();
        assert!(n > 1 << 20, "{n}");
        assert_eq!(free_space(Path::new("この名前のフォルダはない/x")), None);
    }

    #[test]
    fn a_file_is_on_the_volume_of_its_folder() {
        let t = std::env::temp_dir();
        assert!(volume(&t).is_some() && volume(&t) == volume(&t.join("ないフォルダ").join("a.mov")));
    }

    #[cfg(windows)]
    #[test]
    fn the_folders_are_found() {
        assert!(super::videos().is_some() && super::music().is_some() && super::documents().is_some());
        assert_ne!(super::videos(), super::music());
    }
}

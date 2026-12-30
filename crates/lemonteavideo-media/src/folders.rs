//! ユーザーの、決まったフォルダ（ビデオ・ミュージック）の場所と、ファイルの名前に使う日時。

use std::path::PathBuf;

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

/// ビデオ
pub fn videos() -> Option<PathBuf> {
    #[cfg(windows)]
    return known(windows_sys::Win32::UI::Shell::FOLDERID_Videos);
    #[cfg(not(windows))]
    None
}

/// ミュージック
pub fn music() -> Option<PathBuf> {
    #[cfg(windows)]
    return known(windows_sys::Win32::UI::Shell::FOLDERID_Music);
    #[cfg(not(windows))]
    None
}

/// ファイルの名前に使う、今の日時（2026-12-29 18-30-05）
pub fn stamp() -> String {
    crate::crash::now().1.replace(':', "-")
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn the_folders_are_found() {
        assert!(super::videos().is_some() && super::music().is_some());
        assert_ne!(super::videos(), super::music());
    }
}

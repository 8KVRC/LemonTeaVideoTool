//! 書き出しの既定の出力先: ファイル名はタイムラインの名前、フォルダは記憶したフォルダかユーザーのビデオフォルダ。

use std::path::{Path, PathBuf};

/// タイムラインの名前をファイル名に使える形にする（使えない文字は「_」に）。空になれば None
pub fn file_stem(name: &str) -> Option<String> {
    let s: String = name.chars().map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c }).collect();
    // Windows は名前の終わりの点・空白を落とす
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() {
        return None;
    }
    // 予約された名前（CON・NUL・COM1 など）は後ろに「_」
    let head = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(head.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (head.len() == 4 && (head.starts_with("COM") || head.starts_with("LPT")) && head.as_bytes()[3].is_ascii_digit() && head.as_bytes()[3] != b'0');
    Some(if reserved { format!("{s}_") } else { s })
}

/// 名前が空のときのファイル名（前の既定: プロジェクトのファイル名、なければ「書き出し」）
pub fn fallback_stem(project: Option<&Path>) -> String {
    project.and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("書き出し").to_string())
}

/// 既定のフォルダ。記憶したフォルダがあればそれ、消えていればビデオフォルダ、
/// ビデオフォルダが取れなければ前の動き（プロジェクトのフォルダ、なければ作業フォルダ）
pub fn default_dir(remembered: Option<&Path>, videos: Option<PathBuf>, project: Option<&Path>) -> PathBuf {
    if let Some(r) = remembered.filter(|r| !r.as_os_str().is_empty() && r.is_dir()) {
        return r.to_path_buf();
    }
    if let Some(v) = videos.filter(|v| v.is_dir()) {
        return v;
    }
    project.and_then(|p| p.parent()).filter(|d| !d.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

/// 既定の出力先のパス
pub fn default_output(timeline: &str, ext: &str, dir: &Path, project: Option<&Path>) -> PathBuf {
    let stem = file_stem(timeline).unwrap_or_else(|| fallback_stem(project));
    dir.join(format!("{stem}.{ext}"))
}

/// まだないパス: `p` があれば「名前 (2).拡張子」「名前 (3).拡張子」… のうち最初のないもの
pub fn unused_path(p: &Path) -> PathBuf {
    if !p.exists() {
        return p.to_path_buf();
    }
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..10000).map(|n| p.with_file_name(format!("{stem} ({n}){ext}"))).find(|c| !c.exists()).unwrap_or_else(|| p.to_path_buf())
}

/// 書き出したフォルダを記憶するか。既定 (記憶したフォルダ、なければビデオフォルダ) から変えたときだけ記憶する。
/// 戻り値: Some(新しく記憶する値。空ならビデオフォルダに戻したので記憶を消す)、None なら変えない
pub fn remember_dir(output: &Path, remembered: Option<&Path>, videos: Option<&Path>) -> Option<String> {
    let dir = output.parent().filter(|d| !d.as_os_str().is_empty())?;
    let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let same = |a: &Path, b: &Path| a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']));
    let current = remembered.filter(|r| !r.as_os_str().is_empty() && r.is_dir());
    match (current, videos) {
        (Some(r), _) if same(r, &dir) => None,
        (_, Some(v)) if same(v, &dir) => Some(if current.is_some() { String::new() } else { return None }),
        _ => Some(dir.to_string_lossy().into_owned()),
    }
}

/// ユーザーのビデオフォルダ（既知のフォルダ FOLDERID_Videos）
#[cfg(windows)]
pub fn videos_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath};
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: 成否にかかわらず、受け取ったバッファは CoTaskMemFree で返す
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_Videos, 0, std::ptr::null_mut(), &mut p);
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

#[cfg(not(windows))]
pub fn videos_dir() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 動画サイト向けの既定の出力先: あれば番号を付けて上書きしない
    #[test]
    fn unused_path_numbers() {
        let dir = std::env::temp_dir().join(format!("ltv-unused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("名前.mov");
        assert_eq!(unused_path(&p), p);
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(unused_path(&p), dir.join("名前 (2).mov"));
        std::fs::write(dir.join("名前 (2).mov"), b"x").unwrap();
        assert_eq!(unused_path(&p), dir.join("名前 (3).mov"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stem_replaces_bad_chars() {
        assert_eq!(file_stem("本編 v2").as_deref(), Some("本編 v2"));
        assert_eq!(file_stem(r#"a\b/c:d*e?f"g<h>i|j"#).as_deref(), Some("a_b_c_d_e_f_g_h_i_j"));
        assert_eq!(file_stem("tab\there").as_deref(), Some("tab_here"));
        assert_eq!(file_stem("  末尾の点... ").as_deref(), Some("末尾の点"));
        assert_eq!(file_stem("CON").as_deref(), Some("CON_"));
        assert_eq!(file_stem("com1.mov").as_deref(), Some("com1.mov_"));
        assert_eq!(file_stem("COM0").as_deref(), Some("COM0"));
        assert_eq!(file_stem("Console").as_deref(), Some("Console"));
        assert_eq!(file_stem(""), None);
        assert_eq!(file_stem("   "), None);
        assert_eq!(file_stem(" . "), None);
    }

    #[test]
    fn output_uses_timeline_name() {
        let dir = Path::new(r"D:\out");
        assert_eq!(default_output("タイムライン 1", "mp4", dir, None), dir.join("タイムライン 1.mp4"));
        // 点を含む名前でも拡張子と取り違えない
        assert_eq!(default_output("v1.2", "mov", dir, None), dir.join("v1.2.mov"));
        // 空ならプロジェクトのファイル名、なければ「書き出し」
        assert_eq!(default_output("", "mkv", dir, Some(Path::new(r"C:\p\案件.ltvproj"))), dir.join("案件.mkv"));
        assert_eq!(default_output("", "mkv", dir, None), dir.join("書き出し.mkv"));
    }

    #[test]
    fn dir_remembered_videos_and_missing() {
        let tmp = std::env::temp_dir().join(format!("ltv-export-dest-{}", std::process::id()));
        let videos = tmp.join("Videos");
        let mine = tmp.join("mine");
        std::fs::create_dir_all(&videos).unwrap();
        std::fs::create_dir_all(&mine).unwrap();
        let project = tmp.join("proj").join("a.ltvproj");
        // 記憶なし → ビデオフォルダ
        assert_eq!(default_dir(None, Some(videos.clone()), Some(&project)), videos);
        assert_eq!(default_dir(Some(Path::new("")), Some(videos.clone()), Some(&project)), videos);
        // 記憶あり → そのフォルダ
        assert_eq!(default_dir(Some(&mine), Some(videos.clone()), Some(&project)), mine);
        // 記憶したフォルダが消えた → ビデオフォルダ
        let gone = tmp.join("gone");
        assert_eq!(default_dir(Some(&gone), Some(videos.clone()), Some(&project)), videos);
        // ビデオフォルダも取れない → 前の動き (プロジェクトのフォルダ)
        assert_eq!(default_dir(Some(&gone), None, Some(&project)), tmp.join("proj"));
        assert_eq!(default_dir(None, Some(gone.clone()), None), std::env::current_dir().unwrap());

        // 記憶するか: 既定のまま書き出したら何もしない
        assert_eq!(remember_dir(&videos.join("a.mp4"), None, Some(&videos)), None);
        // 変えたら記憶
        assert_eq!(remember_dir(&mine.join("a.mp4"), None, Some(&videos)), Some(mine.to_string_lossy().into_owned()));
        // 記憶したフォルダのままなら何もしない (大文字・小文字・末尾の区切りは区別しない)
        let upper = PathBuf::from(mine.to_string_lossy().to_uppercase() + "\\");
        assert_eq!(remember_dir(&upper.join("a.mp4"), Some(&mine), Some(&videos)), None);
        // ビデオフォルダに戻したら記憶を消す
        assert_eq!(remember_dir(&videos.join("a.mp4"), Some(&mine), Some(&videos)), Some(String::new()));
        // 記憶したフォルダが消えている → 既定はビデオフォルダなので、そこへの書き出しは何もしない
        assert_eq!(remember_dir(&videos.join("a.mp4"), Some(&gone), Some(&videos)), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(windows)]
    #[test]
    fn videos_dir_found() {
        // 既知のフォルダが取れる (ファイルは作らない)
        assert!(videos_dir().is_some_and(|d| d.is_absolute()));
    }
}

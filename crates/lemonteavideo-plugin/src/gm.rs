//! 音声編集の、GM の音色のファイル。環境設定で選んだもの → 一緒に配るもの → OS に入っているもの、の順に使う。

use std::path::PathBuf;

/// 設定の名前と、OS に入っている音色を選んだときの値
pub const KEY: &str = "daw_gm";
pub const OS: &str = "os";
/// 一緒に配るファイル（`soundfonts` の中。`scripts/fetch_gm.ps1`）
pub const FILE: &str = "MuseScore_General.sf3";

/// 設定の値から、選んだファイルを。選んでいない・なくなったときは None（`usual` を使う）
pub fn chosen(setting: Option<&str>) -> Option<PathBuf> {
    match setting? {
        OS => system(),
        p => Some(PathBuf::from(p)).filter(|p| p.is_file()),
    }
}

/// 選んでいないときに使うもの
pub fn usual() -> Option<PathBuf> {
    bundled().or_else(system)
}

/// 一緒に配るもの: exe の隣の `soundfonts`、開発のときは `deps/gm`
pub fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(4).flat_map(|d| [d.join("soundfonts").join(FILE), d.join("deps").join("gm").join(FILE)]).find(|p| p.is_file())
}

/// OS に入っているもの（Windows と macOS。どちらも DLS。Linux にはない）
pub fn system() -> Option<PathBuf> {
    let p = if cfg!(target_os = "macos") {
        PathBuf::from("/System/Library/Components/CoreAudio.component/Contents/Resources/gs_instruments.dls")
    } else {
        PathBuf::from(std::env::var_os("SystemRoot")?).join("System32").join("drivers").join("gm.dls")
    };
    Some(p).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_choice_wins_and_falls_back() {
        let f = std::env::temp_dir().join(format!("ltv-gm-{}.sf2", std::process::id()));
        std::fs::write(&f, "x").unwrap();
        assert_eq!(chosen(Some(&f.to_string_lossy())), Some(f.clone()));
        std::fs::remove_file(&f).unwrap();
        assert_eq!((chosen(Some(&f.to_string_lossy())), chosen(None)), (None, None));
        assert_eq!(chosen(Some(OS)), system());
        assert!(usual().is_none_or(|p| p.is_file()));
    }
}

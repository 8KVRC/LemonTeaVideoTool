//! 利用者ごとの、設定と作業用のデータの置き場所。OS ごとの決まりはここだけにある。
//!
//! | | Windows | Linux | macOS |
//! |---|---|---|---|
//! | `config` (設定) | `%APPDATA%` | `$XDG_CONFIG_HOME` (`~/.config`) | `~/Library/Application Support` |
//! | `local` (作業用のデータ・キャッシュ・自動保存) | `%LOCALAPPDATA%` | `$XDG_DATA_HOME` (`~/.local/share`) | `~/Library/Application Support` |
//!
//! 使う側は、この下の `lemonteavideo` フォルダに書く。`local` には、作り直せないもの (曲の自動保存・ギャラリーなど) も入るので、
//! OS がいつ消してもよいキャッシュのフォルダにはしない。macOS では 2 つが同じフォルダになるが、中のファイルとフォルダの名前は重ならない。
//!
//! 環境変数 `APPDATA`・`LOCALAPPDATA` があれば、どの OS でもそちらを使う (試験と自己テストが、利用者の設定に触らないため)。

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // 今の OS のものしか使わない (ほかの OS の決まりも、どの OS でも試験する)
enum Os {
    Windows,
    Mac,
    Other,
}

const OS: Os = if cfg!(windows) {
    Os::Windows
} else if cfg!(target_os = "macos") {
    Os::Mac
} else {
    Os::Other
};

fn base(os: Os, windows: &str, xdg: &str, under_home: &str, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let env = |k: &str| env(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(p) = env(windows) {
        return Some(p);
    }
    match os {
        Os::Windows => None,
        Os::Mac => Some(env("HOME")?.join("Library").join("Application Support")),
        // 相対のパスは使わない決まり
        Os::Other => env(xdg).filter(|p| p.has_root()).or_else(|| Some(env("HOME")?.join(under_home))),
    }
}

/// 同梱のフォント（Noto Sans CJK。日本語・韓国語・中国語の字がすべてある）のファイル名
pub const BUNDLED_FONT: &str = "NotoSansCJK-Regular.ttc";

/// 同梱のフォントのあるフォルダ: 実行ファイルと同じフォルダの `fonts`、なければリポジトリの `assets/fonts`（`cargo run`・試験）
pub fn bundled_fonts() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("fonts")));
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
    exe.into_iter().chain([repo]).find(|d| d.join(BUNDLED_FONT).is_file())
}

/// タイ文字のあるフォント（画面と楽譜）。同梱のフォントにはタイ文字がないので、OS のものを使う。
/// Windows 10 / 11 には、どの言語の版にも、画面用の Leelawadee UI が入っている（なければ Tahoma）。ほかの OS では、よく入っているもの
pub fn thai_font() -> Option<PathBuf> {
    let list: Vec<PathBuf> = match OS {
        Os::Windows => {
            let dir = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from).join("Fonts");
            ["LeelawUI.ttf", "tahoma.ttf"].map(|f| dir.join(f)).into()
        }
        Os::Mac => ["/System/Library/Fonts/ThonburiUI.ttc", "/System/Library/Fonts/Thonburi.ttc", "/System/Library/Fonts/Supplemental/Thonburi.ttc"].map(Into::into).into(),
        Os::Other => [
            "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
            "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
            "/usr/share/fonts/opentype/tlwg/Loma.otf",
            "/usr/share/fonts/truetype/tlwg/Loma.ttf",
        ]
        .map(Into::into)
        .into(),
    };
    list.into_iter().find(|p| p.is_file())
}

/// 設定の置き場所。分からなければ None (設定を保存しない)
pub fn config() -> Option<PathBuf> {
    base(OS, "APPDATA", "XDG_CONFIG_HOME", ".config", |k| std::env::var_os(k))
}

/// 作業用のデータの置き場所。分からなければ None
pub fn local() -> Option<PathBuf> {
    base(OS, "LOCALAPPDATA", "XDG_DATA_HOME", ".local/share", |k| std::env::var_os(k))
}

/// 作業用のデータの置き場所。分からなければ一時フォルダ
pub fn local_or_temp() -> PathBuf {
    local().unwrap_or_else(std::env::temp_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(os: Os, vars: &[(&str, &str)]) -> (Option<PathBuf>, Option<PathBuf>) {
        let env = |k: &str| vars.iter().find(|v| v.0 == k).map(|v| OsString::from(v.1));
        (base(os, "APPDATA", "XDG_CONFIG_HOME", ".config", env), base(os, "LOCALAPPDATA", "XDG_DATA_HOME", ".local/share", env))
    }

    #[test]
    fn each_os_has_its_own_folders() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(at(Os::Windows, &[("APPDATA", "R"), ("LOCALAPPDATA", "L"), ("HOME", "/h")]), (p("R"), p("L")));
        assert_eq!(at(Os::Windows, &[("HOME", "/h")]), (None, None));
        assert_eq!(at(Os::Other, &[("HOME", "/h")]), (p("/h/.config"), p("/h/.local/share")));
        assert_eq!(at(Os::Other, &[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c"), ("XDG_DATA_HOME", "rel")]), (p("/c"), p("/h/.local/share")));
        assert_eq!(at(Os::Mac, &[("HOME", "/h"), ("XDG_CONFIG_HOME", "/c")]), (p("/h/Library/Application Support"), p("/h/Library/Application Support")));
        assert_eq!(at(Os::Other, &[]), (None, None));
        // 試験は、どの OS でも、この 2 つで別の場所にできる
        for os in [Os::Other, Os::Mac] {
            assert_eq!(at(os, &[("HOME", "/h"), ("APPDATA", "/t/a"), ("LOCALAPPDATA", "/t/b")]), (p("/t/a"), p("/t/b")));
        }
    }
}

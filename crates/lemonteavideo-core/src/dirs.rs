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
    #[cfg(not(ltv_legacy))]
    let repo = Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts"));
    // （古い Windows 向けの版では、いつも exe の隣に置く。組んだ PC のフォルダの場所を、人に渡す exe に残さない）
    #[cfg(ltv_legacy)]
    let repo = None;
    exe.into_iter().chain(repo).find(|d| d.join(BUNDLED_FONT).is_file())
}

/// 版ごとに分けるフォルダ (`edition::DATA_PARENT`)
fn of_edition(p: Option<PathBuf>) -> Option<PathBuf> {
    match crate::edition::DATA_PARENT {
        Some(d) => p.map(|p| p.join(d)),
        None => p,
    }
}

/// Windows 2000・XP には `LOCALAPPDATA` がないので、Windows に場所を聞く (言語ごとに、フォルダの名前が違う)
#[cfg(ltv_legacy)]
fn old_local(key: &str) -> Option<OsString> {
    use std::os::windows::ffi::OsStringExt;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetFolderPathW(window: *mut std::ffi::c_void, folder: i32, token: *mut std::ffi::c_void, flags: u32, out: *mut u16) -> i32;
    }
    const LOCAL_APPDATA_CREATE: i32 = 0x1C | 0x8000;
    let mut b = [0u16; 260];
    // SAFETY: b は、この関数が書く長さ (MAX_PATH) ある
    let ok = key == "LOCALAPPDATA" && unsafe { SHGetFolderPathW(std::ptr::null_mut(), LOCAL_APPDATA_CREATE, std::ptr::null_mut(), 0, b.as_mut_ptr()) } >= 0;
    ok.then(|| OsString::from_wide(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)])).filter(|p| !p.is_empty())
}

#[cfg(not(ltv_legacy))]
fn old_local(_: &str) -> Option<OsString> {
    None
}

/// タイ文字のあるフォント（画面と楽譜）のファイル。使いたい順で、この PC にあるものだけ。同梱のフォントにはタイ文字がないので、OS のものを使う。
/// Windows 10 / 11 には、どの言語の版にも、画面用の Leelawadee UI が入っている（なければ Tahoma）。ほかの OS では、よく入っているものを名前で探す
pub fn thai_fonts() -> &'static [PathBuf] {
    static FOUND: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        let home = |p: &str| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(p));
        match OS {
            Os::Windows => {
                let dir = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), PathBuf::from).join("Fonts");
                ["LeelawUI.ttf", "tahoma.ttf"].map(|f| dir.join(f)).into_iter().filter(|p| p.is_file()).collect()
            }
            Os::Mac => {
                let dirs = ["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from).into_iter().chain(home("Library/Fonts"));
                named(dirs, &["ThonburiUI.ttc", "Thonburi.ttc", "SukhumvitSet.ttc"])
            }
            // 置き場所のフォルダの分け方は、ディストリビューションごとに違う
            Os::Other => {
                let dirs = ["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from).into_iter().chain(local().map(|d| d.join("fonts"))).chain(home(".fonts"));
                named(
                    dirs,
                    &[
                        "NotoSansThai-Regular.ttf", "NotoSansThai-Regular.otf", "NotoSansThai[wght].ttf", "NotoSansThai[wdth,wght].ttf", "NotoSansThai-VF.ttf", "NotoSansThaiUI-Regular.ttf",
                        "NotoSansThaiLooped-Regular.ttf", "Loma.otf", "Loma.ttf", "Garuda.otf", "Garuda.ttf", "Waree.otf", "Waree.ttf",
                    ],
                )
            }
        }
    })
}

/// `thai_fonts` の最初のもの
pub fn thai_font() -> Option<PathBuf> {
    thai_fonts().first().cloned()
}

/// フォルダの中（下のフォルダも。シンボリックリンクのフォルダはたどらない）から、`names` の名前のファイルを、`names` の順に
fn named(dirs: impl IntoIterator<Item = PathBuf>, names: &[&str]) -> Vec<PathBuf> {
    fn walk(d: &std::path::Path, depth: usize, names: &[&str], out: &mut Vec<(usize, PathBuf)>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() && depth < 6 => walk(&e.path(), depth + 1, names, out),
                Ok(t) if !t.is_dir() => out.extend(names.iter().position(|n| e.file_name().to_str() == Some(n)).filter(|_| e.path().is_file()).map(|i| (i, e.path()))),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    dirs.into_iter().for_each(|d| walk(&d, 0, names, &mut out));
    out.sort();
    out.into_iter().map(|f| f.1).collect()
}

/// 設定の置き場所。分からなければ None (設定を保存しない)
pub fn config() -> Option<PathBuf> {
    of_edition(base(OS, "APPDATA", "XDG_CONFIG_HOME", ".config", |k| std::env::var_os(k)))
}

/// 作業用のデータの置き場所。分からなければ None
pub fn local() -> Option<PathBuf> {
    of_edition(base(OS, "LOCALAPPDATA", "XDG_DATA_HOME", ".local/share", |k| std::env::var_os(k).or_else(|| old_local(k))))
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

    /// フォントは、下のフォルダのどこにあっても、使いたい順に見つかる（置き場所は Linux の種類ごとに違う）
    #[test]
    fn fonts_are_found_by_name_in_any_folder() {
        let root = std::env::temp_dir().join(format!("ltv-dirs-fonts-{}", std::process::id()));
        let (suse, tlwg) = (root.join("a/truetype/NotoSansThai-Regular.ttf"), root.join("b/opentype/tlwg/Loma.otf"));
        for p in [&suse, &tlwg, &root.join("b/Other.ttf")] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        let dirs = || [root.join("b"), root.join("ない"), root.join("a")];
        assert_eq!(named(dirs(), &["NotoSansThai-Regular.ttf", "Loma.otf"]), [suse.clone(), tlwg.clone()]);
        assert_eq!(named(dirs(), &["Loma.otf", "NotoSansThai-Regular.ttf"]), [tlwg, suse]);
        assert!(named(dirs(), &["None.ttf"]).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
        // この PC の並びは、あるものだけ
        assert!(thai_fonts().iter().all(|p| p.is_file()) && thai_font().as_ref() == thai_fonts().first());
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

//! 書き出し・プロキシ作成・無劣化カットに使う ffmpeg.exe の選択。
//!
//! 読み込み（デコード）は同梱の LGPL 版 FFmpeg の DLL を使う（バージョンを合わせる必要があるため差し替えない）。
//! 外部プロセスとして呼ぶ ffmpeg.exe は、利用者が別途インストールしたもの（winget の GPL 版など）も選べる。
//! GPL 版なら H.264 / H.265 の CPU エンコード（x264 / x265）も使える。
//!
//! 探す順番: 環境変数 `LEMONTEAVIDEO_FFMPEG` → 環境設定で選んだもの → 同梱 → PATH（winget のリンク含む）

use std::path::{Path, PathBuf};

/// ffmpeg の実行ファイルの名前（Windows は `ffmpeg.exe`、ほかの OS は `ffmpeg`）
pub const EXE: &str = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
/// ffprobe の実行ファイルの名前（配布物には入れない。試験で使う）
pub const PROBE_EXE: &str = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };

/// winget で入れる FFmpeg（GPL のフルビルド。PATH に ffmpeg が登録される）
pub const WINGET_ID: &str = "Gyan.FFmpeg";

/// 設定ファイル（%APPDATA%\lemonteavideo\settings.json。全機能共通）。
/// 旧名のフォルダの設定しかなければ、新しい場所に写す（古いほうは消さない）
pub fn settings_file() -> Option<PathBuf> {
    let base = lemonteavideo_core::dirs::config()?;
    let p = base.join("lemonteavideo").join("settings.json");
    if !p.exists() {
        if let Some(old) = OLD_DIR_NAMES.iter().map(|n| base.join(n).join("settings.json")).find(|o| o.exists()) {
            let _ = std::fs::create_dir_all(base.join("lemonteavideo"));
            let _ = std::fs::copy(&old, &p);
        }
    }
    Some(p)
}

/// 設定ファイルを読んでから書くまでの間、持っておく（別のスレッドで同時に書くと、片方がなくなる）
pub fn settings_lock() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// 設定ファイルの 1 つの項目を読む
pub fn read_setting(key: &str) -> Option<serde_json::Value> {
    let s = std::fs::read_to_string(settings_file()?).ok()?;
    let mut v: serde_json::Value = serde_json::from_str(&s).ok()?;
    v.get_mut(key).map(serde_json::Value::take)
}

/// 設定ファイルの 1 つの項目だけを書き換える（ほかの項目はそのまま）。ファイルが JSON の項目の集まりとして読めないときは、
/// 書き換える前に `settings.json.broken` へ写しを残す（`keep_broken`）
pub fn write_setting(key: &str, value: serde_json::Value) {
    edit_setting(key, |_| Some(value));
}

/// 設定ファイルの 1 つの項目を、今の値から作る（`f` が None なら、変えない）
pub fn edit_setting(key: &str, f: impl FnOnce(Option<serde_json::Value>) -> Option<serde_json::Value>) {
    let Some(p) = settings_file() else { return };
    let _one = settings_lock();
    let text = std::fs::read_to_string(&p).ok();
    let mut v: serde_json::Value = text.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    let Some(value) = f(v.get(key).cloned()) else { return };
    if text.as_deref().is_some_and(|s| !s.trim().is_empty() && serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).is_err()) {
        keep_broken(&p);
    }
    v[key] = value;
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let _ = write_whole(&p, &serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// 設定ファイルを、書きかけの中身がほかのプロセスに見えないように書く（隣の一時ファイルに書いてから置き換える）
pub fn write_whole(p: &Path, text: &str) -> std::io::Result<()> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = p.with_file_name(format!("{name}.{}-{}.tmp", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let r = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
        // 置き換えられない (ほかのソフトが開いているなど) ときは、今までどおり直に書く
        return std::fs::write(p, text);
    }
    r
}

/// 読めない設定ファイルの写しを `<名前>.broken` に残す（上書きする前に。前の写しは置き換える）
pub fn keep_broken(p: &Path) {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let _ = std::fs::copy(p, p.with_file_name(format!("{name}.broken")));
}

/// 以前の内部名（新しい順）。設定・キャッシュ・モデルを前の場所から引き継ぐのにだけ使う（古いフォルダは消さない）
pub const OLD_DIR_NAMES: &[&str] = &["lemonkajuvideo", "mcedit"];

/// `%LOCALAPPDATA%\<以前の内部名>\<sub>` の一覧（新しい順。読むだけ）
pub fn old_local_dirs(sub: &str) -> Vec<PathBuf> {
    let Some(base) = lemonteavideo_core::dirs::local() else { return vec![] };
    OLD_DIR_NAMES.iter().map(|n| base.join(n).join(sub)).collect()
}

/// 環境設定で選んだ ffmpeg.exe（空なら自動）
pub fn chosen() -> Option<PathBuf> {
    let s = std::fs::read_to_string(settings_file()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    let p = v.get("ffmpeg_path")?.as_str()?.trim();
    (!p.is_empty()).then(|| PathBuf::from(p))
}

/// 同梱の ffmpeg.exe（exe と同じフォルダ、開発時は deps/ffmpeg/bin）
pub fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // 試験の exe は target/debug/build/<名前>/<ハッシュ>/out にあるので、開発用のビルドでは深く探す
    let depth = if cfg!(debug_assertions) { 8 } else { 4 };
    for anc in exe.ancestors().skip(1).take(depth) {
        for cand in [anc.join(EXE), anc.join("deps").join("ffmpeg").join("bin").join(EXE)] {
            // 名前に拡張子のない OS では、同じ名前のフォルダもある
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// PATH 上の ffmpeg.exe（winget のリンクのフォルダも見る。インストール直後は PATH に入っていないことがあるため）
pub fn on_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(l) = std::env::var_os("LOCALAPPDATA").filter(|_| cfg!(windows)) {
        dirs.push(PathBuf::from(l).join("Microsoft").join("WinGet").join("Links"));
    }
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        let c = d.join(EXE);
        if c.is_file() && !out.iter().any(|o| o == &c) {
            out.push(c);
        }
    }
    out
}

/// 使う ffmpeg.exe
pub fn find() -> PathBuf {
    if let Some(p) = std::env::var_os("LEMONTEAVIDEO_FFMPEG") {
        return PathBuf::from(p);
    }
    if let Some(p) = chosen().filter(|p| p.exists()) {
        return p;
    }
    bundled().or_else(|| on_path().into_iter().next()).unwrap_or_else(|| PathBuf::from("ffmpeg"))
}

/// 選べる ffmpeg.exe の一覧（同梱 → PATH）
pub fn candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = bundled().into_iter().collect();
    for p in on_path() {
        if !v.iter().any(|x| same_file(x, &p)) {
            v.push(p);
        }
    }
    v
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// ffmpeg.exe の情報
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    /// 「n9.1」「7.1.1-full_build-www.gyan.dev」など
    pub version: String,
    /// GPL でビルドされたもの（--enable-gpl）
    pub gpl: bool,
    /// x264 / x265 が使える
    pub x264: bool,
    pub x265: bool,
    /// libfdk_aac が使える（利用者が自分で用意した ffmpeg だけ。同梱の LGPL 版には無い）
    pub fdk_aac: bool,
}

impl Info {
    pub fn label(&self) -> String {
        let mut s = format!("{} ({})", self.version, if self.gpl { "GPL" } else { "LGPL" });
        let cpu: Vec<&str> = [("x264", self.x264), ("x265", self.x265)].into_iter().filter(|x| x.1).map(|x| x.0).collect();
        if !cpu.is_empty() {
            s += &format!(" {}", cpu.join(" / "));
        }
        s
    }
}

fn output(ffmpeg: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = std::process::Command::new(ffmpeg);
    cmd.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let o = cmd.output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// ffmpeg.exe を実行してバージョンと使えるものを調べる（1 秒ほどかかる）
pub fn describe(ffmpeg: &Path) -> Option<Info> {
    let v = output(ffmpeg, &["-hide_banner", "-version"])?;
    let version = v.lines().next()?.strip_prefix("ffmpeg version ")?.split_whitespace().next()?.to_string();
    let gpl = v.contains("--enable-gpl");
    let enc = output(ffmpeg, &["-hide_banner", "-encoders"]).unwrap_or_default();
    Some(Info { version, gpl, x264: enc.contains(" libx264 "), x265: enc.contains(" libx265 "), fdk_aac: enc.contains(" libfdk_aac ") })
}

/// 同梱の ffmpeg（n9.1）の Kvazaar 2.3.2 は、AVX2 版の 4×4 の変換（この 4 つ）で必ず落ちる（i9-14900K で確認。
/// 1 フレームでも、どの preset・スレッド数でも Segmentation fault）。この 4 つだけを C の版にする Kvazaar の環境変数。
/// ほかの関数は AVX2 のままで、出力は変わらない（`cpuid=0` で全部止めると 5 倍ほど遅い）。Kvazaar を使わないときは何もしない
pub const KVAZAAR_SAFE_ENV: [(&str, &str); 4] = [
    ("KVAZAAR_OVERRIDE_fast_forward_dst_4x4", "generic"),
    ("KVAZAAR_OVERRIDE_dct_4x4", "generic"),
    ("KVAZAAR_OVERRIDE_fast_inverse_dst_4x4", "generic"),
    ("KVAZAAR_OVERRIDE_idct_4x4", "generic"),
];

/// 符号化することがある ffmpeg の起動に、`KVAZAAR_SAFE_ENV` を付ける
pub fn avoid_kvazaar_crash(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd.envs(KVAZAAR_SAFE_ENV)
}

/// winget で FFmpeg を入れるコマンド（コマンドプロンプトの画面を出して実行する。利用者が内容を見て進められるように）
pub fn winget_install() -> std::io::Result<()> {
    std::process::Command::new("cmd")
        .args(["/c", "start", &lemonteavideo_i18n::flat(tr!("FFmpeg のインストール")), "cmd", "/k", &lemonteavideo_i18n::flat(&tf!("winget install --id {WINGET_ID} -e --source winget && echo. && echo 完了しました。lemonteavideo の環境設定で「再検出」を押してください。"))])
        .spawn()
        .map(|_| ())
}

// macOS の開発では、Homebrew の GPL 版を使う
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    /// 同梱（開発時は deps/ffmpeg）の ffmpeg.exe は LGPL 版
    #[test]
    fn bundled_is_lgpl() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deps/ffmpeg/bin").join(crate::ffmpeg_exe::EXE);
        if !p.exists() {
            return;
        }
        let i = describe(&p).expect("ffmpeg -version を実行できる");
        assert!(!i.version.is_empty());
        assert!(!i.gpl, "同梱は LGPL 版: {i:?}");
        assert!(!i.x264 && !i.x265);
        assert!(i.label().contains("LGPL"));
    }
}

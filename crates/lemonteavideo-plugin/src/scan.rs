//! プラグインを探す・調べる。
//!
//! - 探す場所: 形式ごとの標準のフォルダ（`standard_dirs`）と、利用者が足したフォルダ（`registry::Config::folders`）
//! - 調べる: ファイルごとに別のプロセス（`<exe> --plugin-scan <ファイル>`。子は `child_main`）で読み込み、結果を JSON で受け取る。
//!   落ちた・固まった（`TIMEOUT`）プラグインはアプリを巻き込まない。そのファイルはエラーの印を付けて読み込まない
//! - 結果は `%LOCALAPPDATA%\lemonteavideo\plugin_cache.json`（ファイルの大きさ・更新日時が同じなら次から調べない）

use crate::{Format, PluginInfo, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 1 つのファイルを調べるのを待つ時間（大きなプラグインは読み込みに 20 秒以上かかることがある）
pub const TIMEOUT: Duration = Duration::from_secs(45);

/// 子のプロセスが結果の前に付ける印（プラグインが標準出力に何か書いても見分けられるように）
const MARK: &str = "LTV-PLUGIN-SCAN:";

/// 形式ごとに決まっているフォルダ
#[cfg(windows)]
fn system_dirs() -> Vec<(Format, PathBuf)> {
    let mut v = Vec::new();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if let Some(c) = env("CommonProgramFiles") {
        v.push((Format::Ofx, c.join("OFX").join("Plugins")));
        v.push((Format::Vst3, c.join("VST3")));
        v.push((Format::Clap, c.join("CLAP")));
    }
    if let Some(l) = env("LOCALAPPDATA") {
        v.push((Format::Vst3, l.join("Programs").join("Common").join("VST3")));
        v.push((Format::Clap, l.join("Programs").join("Common").join("CLAP")));
    }
    v
}

/// 形式ごとに決まっているフォルダ
#[cfg(not(windows))]
fn system_dirs() -> Vec<(Format, PathBuf)> {
    let mac = cfg!(target_os = "macos");
    // OpenFX の決まりでは、macOS は「;」で区切る（「:」で書かれることもある）
    let own = std::env::var_os("OFX_PLUGIN_PATH").map(|p| if mac { p.to_string_lossy().replace(';', ":").into() } else { p });
    let mut v: Vec<(Format, PathBuf)> = own.iter().flat_map(std::env::split_paths).filter(|d| !d.as_os_str().is_empty()).map(|d| (Format::Ofx, d)).collect();
    v.push((Format::Ofx, PathBuf::from(if mac { "/Library/OFX/Plugins" } else { "/usr/OFX/Plugins" })));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for (format, up, low) in [(Format::Vst3, "VST3", "vst3"), (Format::Clap, "CLAP", "clap")] {
        if mac {
            v.extend(home.iter().map(|h| h.join("Library")).chain([PathBuf::from("/Library")]).map(|l| (format, l.join("Audio/Plug-Ins").join(up))));
        } else {
            v.extend(home.iter().map(|h| (format, h.join(format!(".{low}")))));
            // lib64 は Fedora など
            v.extend(["/usr/lib", "/usr/lib64", "/usr/local/lib", "/usr/local/lib64"].map(|l| (format, Path::new(l).join(low))));
        }
    }
    v
}

/// 標準のフォルダ（形式ごと。ないフォルダも含む）
pub fn standard_dirs() -> Vec<(Format, PathBuf)> {
    let mut v = system_dirs();
    if let Some(l) = lemonteavideo_core::dirs::local() {
        v.push((Format::Ltv, l.join("lemonteavideo").join("plugins")));
    }
    if let Some(p) = std::env::var_os("CLAP_PATH") {
        for d in std::env::split_paths(&p) {
            v.push((Format::Clap, d));
        }
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("plugins"))) {
        v.push((Format::Ltv, d));
    }
    v
}

/// フォルダの中のプラグインのファイル（下のフォルダも。VST3 のフォルダの形は 1 つのファイルとして扱う）
pub fn find_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for d in dirs {
        walk(d, 0, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let is_dir = p.is_dir();
        match Format::of_path(&p) {
            // VST3 (macOS では CLAP も) は、フォルダの形でもファイルとして扱う
            Some(Format::Vst3) => out.push(p),
            Some(Format::Clap) if cfg!(target_os = "macos") => out.push(p),
            Some(_) if !is_dir => out.push(p),
            _ if is_dir => {
                // OpenFX の bundle: Contents\Win64\*.ofx (Win64 は OS で変わる)
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bundle")) {
                    let w = p.join("Contents").join(crate::dll::OFX_ARCH);
                    if let Ok(rd) = std::fs::read_dir(&w) {
                        out.extend(rd.flatten().map(|e| e.path()).filter(|q| Format::of_path(q) == Some(Format::Ofx)));
                    }
                } else {
                    walk(&p, depth + 1, out);
                }
            }
            _ => {}
        }
    }
}

/// このプロセスの中で調べる（形式は拡張子から）
pub fn inspect(path: &Path) -> Result<Vec<PluginInfo>> {
    match Format::of_path(path) {
        Some(Format::Ofx) => crate::ofx::inspect(path),
        Some(Format::Clap) => crate::clap::inspect(path),
        Some(Format::Vst3) => crate::vst3::inspect(path),
        Some(Format::Ltv) => crate::ltv::inspect(path),
        None => Err(tr!("プラグインのファイルではありません").into()),
    }
}

/// 1 つのファイルを調べた結果
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    /// 更新日時（UNIX 時刻の秒）
    pub modified: u64,
    #[serde(default)]
    pub plugins: Vec<PluginInfo>,
    /// 読み込めなかった・落ちた・応答がなかった理由（あれば使わない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 信頼していないので調べていない（利用者の確認を待つ。`trust`）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// 中身の SHA-256（信頼していないファイルだけ。確認の画面と「信頼しない」の記録に使う）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

/// ファイルの大きさと更新日時（フォルダの形のプラグインは、中の DLL）
pub fn stamp(path: &Path) -> (u64, u64) {
    let p = crate::dll::binary(path);
    let m = std::fs::metadata(&p).ok();
    let size = m.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = m.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    (size, modified)
}

/// 子のプロセスの中身: 調べて結果を標準出力に書く（`--plugin-scan <ファイル>`）。戻り値はプロセスの終了コード
pub fn child_main(path: &Path) -> i32 {
    crate::dll::guard_search();
    // 落ちたときにエラーの窓・報告で待たせない（すぐに終わって、親が「終了した」と分かる）
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode};
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    let r = std::panic::catch_unwind(|| inspect(path)).unwrap_or_else(|_| Err(tr!("調べている途中でエラーが起きました (panic)").into()));
    let (plugins, error) = match r {
        Ok(v) => (v, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    let json = serde_json::to_string(&(plugins, error)).unwrap_or_default();
    use std::io::Write;
    // プラグインが改行なしで書いた文字の続きにならないように、改行してから書く（受け取る側が先に終わっていても落ちない）
    let mut out = std::io::stdout();
    let _ = write!(out, "\n{MARK}{json}\n");
    let _ = out.flush();
    0
}

/// 別のプロセス（`exe --plugin-scan <ファイル>`）で調べる。落ちた・時間切れはエラーの印を付けて返す
pub fn inspect_out_of_process(exe: &Path, path: &Path, timeout: Duration) -> FileEntry {
    let (size, modified) = stamp(path);
    let mut e = FileEntry { path: path.to_path_buf(), size, modified, plugins: Vec::new(), error: None, pending: false, sha256: String::new() };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--plugin-scan").arg(path).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            e.error = Some(tf!("調べるプロセスを起動できません: {err}"));
            return e;
        }
    };
    // 調べるのは裏の仕事（載せ分けをするときだけ。`threads`）
    crate::threads::place_child_background(&child);
    // 標準出力は別のスレッドで 1 行ずつ読んで送る（たくさん書くプラグインで詰まらないように）。プラグインが起動した別のプロセスが
    // 標準出力を持ったまま残ると終わりが来ないので、子が終わったら少しだけ待って打ち切る（読むスレッドは置いていく）
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut r = std::io::BufReader::new(out);
        let mut b = Vec::new();
        // UTF-8 でない文字（Shift-JIS など）を書くプラグインもあるので、バイトで読む
        while matches!(r.read_until(b'\n', &mut b), Ok(n) if n > 0) {
            if tx.send(String::from_utf8_lossy(&b).trim_end().to_string()).is_err() {
                break;
            }
            b.clear();
        }
    });
    let mut lines: Vec<String> = Vec::new();
    let t0 = Instant::now();
    // 結果が届いた時刻。そのあとの片付けで固まるプラグインは、少しだけ待って止める（結果は使える）
    let mut got: Option<Instant> = None;
    let status = loop {
        while let Ok(l) = rx.try_recv() {
            if l.starts_with(MARK) {
                got.get_or_insert_with(Instant::now);
            }
            lines.push(l);
        }
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if t0.elapsed() > timeout || got.is_some_and(|t| t.elapsed() > Duration::from_secs(2)) => {
                // 自分で起動した子のプロセスだけを止める
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    let end = Instant::now() + Duration::from_millis(1500);
    while !lines.iter().any(|l| l.starts_with(MARK)) {
        let left = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(l) => lines.push(l),
            Err(_) => break,
        }
    }
    let text = lines.join("\n");
    let parsed = text.lines().find_map(|l| l.strip_prefix(MARK)).and_then(|j| serde_json::from_str::<(Vec<PluginInfo>, Option<String>)>(j).ok());
    match (status, parsed) {
        (_, Some((plugins, error))) => {
            e.plugins = plugins;
            e.error = error;
        }
        (None, None) => e.error = Some(tf!("応答がありません ({} 秒で止めました)。ライセンスの確認などの窓が出ていれば、答えてから調べ直してください", timeout.as_secs())),
        (Some(s), None) => e.error = Some(tf!("調べている途中でプラグインが終了しました (終了コード {})", s.code().map(|c| format!("{c:#x}")).unwrap_or_else(|| "?".into()))),
    }
    e
}

/// 調べた結果の一覧（保存する形）
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Cache {
    pub files: Vec<FileEntry>,
    /// 調べ方の版（`VERSION`。違えば、値の範囲・既定の読み方が変わった形式を調べ直す）
    #[serde(default)]
    pub version: u32,
}

/// 調べ方の版。1: OpenFX の範囲のない値・割合の既定値、LTV のオン / オフの範囲。2: 範囲が無限大の CLAP・LTV。3: LTV の文の訳。4: ARA2 に対応しているか・専用か（CLAP・VST3）。
/// 種類（`Kind`）・形式・値の種類を足すときも上げて、`reusable` で調べ直す（古い版は、知らない種類のファイルを飛ばして自分で調べ直し、
/// 古い番号で書くので、上げておけば新しい版に戻したときに調べ直せる）
pub const VERSION: u32 = 4;

pub fn cache_file() -> Option<PathBuf> {
    Some(lemonteavideo_core::dirs::local()?.join("lemonteavideo").join("plugin_cache.json"))
}

impl Cache {
    pub fn load() -> Cache {
        Self::read().unwrap_or_default()
    }

    /// 保存した結果（なければ・読めなければ None）
    pub fn read() -> Option<Cache> {
        cache_file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| Self::parse(&s))
    }

    /// 保存した中身から。このアプリの知らない種類・形式（後の版が書いたもの）の入ったファイルだけを飛ばす（起動したときに調べ直す）
    fn parse(s: &str) -> Option<Cache> {
        if let Ok(c) = serde_json::from_str(s) {
            return Some(c);
        }
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let files = v.get("files")?.as_array()?.iter().filter_map(|f| FileEntry::deserialize(f).ok()).collect();
        Some(Cache { files, version: v.get("version").and_then(|n| u32::deserialize(n).ok()).unwrap_or(0) })
    }

    pub fn save(&self) {
        let Some(p) = cache_file() else { return };
        crate::registry::note_save(crate::registry::write_file(&p, &serde_json::to_string_pretty(self).unwrap_or_default()));
    }

    /// ファイル `f`（今の印 `st`）の前の結果で、調べ直さずに使えるもの
    fn reusable(&self, f: &Path, st: (u64, u64)) -> Option<&FileEntry> {
        let old_way = match crate::Format::of_path(f) {
            Some(crate::Format::Ltv) => self.version < 3,
            Some(crate::Format::Ofx) => self.version < 2,
            Some(crate::Format::Clap | crate::Format::Vst3) => self.version < 4,
            None => false,
        };
        self.files.iter().find(|e| e.path == *f && (e.size, e.modified) == st && !e.pending).filter(|_| !old_way)
    }
}

/// 標準のフォルダと利用者が足したフォルダ
pub fn all_dirs(user: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = standard_dirs().into_iter().map(|d| d.1).collect();
    dirs.extend(user.iter().cloned());
    dirs
}

/// 探すファイルの全部: フォルダ `dirs`（`all_dirs`）の中と、AI が作ったプラグイン（`ai::root`）
pub fn all_files(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut v = find_files(dirs);
    if let Some(r) = crate::ai::root() {
        v.extend(crate::ai::binaries(&r));
    }
    v.sort();
    v.dedup();
    v
}

/// 信頼していないファイルの記録（調べない。中身の SHA-256 は前の記録が同じファイルなら使い回す）
pub fn pending_entry(path: &Path, previous: &Cache) -> FileEntry {
    let (size, modified) = stamp(path);
    let sha256 = previous
        .files
        .iter()
        .find(|e| e.pending && e.path == path && (e.size, e.modified) == (size, modified) && !e.sha256.is_empty())
        .map(|e| e.sha256.clone())
        .or_else(|| crate::trust::sha256_file(path))
        .unwrap_or_default();
    FileEntry { path: path.to_path_buf(), size, modified, plugins: Vec::new(), error: None, pending: true, sha256 }
}

/// ファイル `files`（`all_files`）を調べ直す。信頼していないファイル（`trust`）は調べずに `pending` の印を付ける。
/// ほかは `rescan` と同じ
#[allow(clippy::too_many_arguments)]
pub fn rescan_files(exe: &Path, files: &[PathBuf], previous: &Cache, full: bool, timeout: Duration, trust: &crate::trust::Trust, progress: &mut dyn FnMut(usize, usize, &Path), cancel: &std::sync::atomic::AtomicBool) -> Cache {
    let mut out = Cache { version: VERSION, ..Default::default() };
    for (i, f) in files.iter().enumerate() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            // まだ調べていないファイルは、前の結果のまま残す（「中止」で一覧から消えないように）
            out.files.extend(files[i..].iter().filter_map(|f| previous.files.iter().find(|e| e.path == *f).cloned()));
            break;
        }
        progress(i, files.len(), f);
        let st = stamp(f);
        if !trust.is_trusted(f, st) {
            out.files.push(pending_entry(f, previous));
            continue;
        }
        if !full && let Some(old) = previous.reusable(f, st) {
            out.files.push(old.clone());
            continue;
        }
        out.files.push(inspect_out_of_process(exe, f, timeout));
    }
    progress(files.len(), files.len(), Path::new(""));
    out
}

/// `dirs`（`all_dirs`）を探して調べ直す（信頼を確かめない。試験用。画面は `rescan_files`）。`full` なら全部、そうでなければ新しい・変わったファイルだけ（ほかは前の結果を使う）。
/// `progress(済んだ数, 全部の数, 今のファイル)` を呼ぶ。`cancel` が true になったら、そこまでの結果で終える
pub fn rescan(exe: &Path, dirs: &[PathBuf], previous: &Cache, full: bool, timeout: Duration, progress: &mut dyn FnMut(usize, usize, &Path), cancel: &std::sync::atomic::AtomicBool) -> Cache {
    let files = find_files(dirs);
    let mut out = Cache { version: VERSION, ..Default::default() };
    for (i, f) in files.iter().enumerate() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            // まだ調べていないファイルは、前の結果のまま残す（「中止」で一覧から消えないように）
            out.files.extend(files[i..].iter().filter_map(|f| previous.files.iter().find(|e| e.path == *f).cloned()));
            break;
        }
        progress(i, files.len(), f);
        let st = stamp(f);
        if !full && let Some(old) = previous.reusable(f, st) {
            out.files.push(old.clone());
            continue;
        }
        out.files.push(inspect_out_of_process(exe, f, timeout));
    }
    progress(files.len(), files.len(), Path::new(""));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 後の版が書いた知らない種類の入ったファイルだけを飛ばす（ほかの結果は使う）
    #[test]
    fn files_with_unknown_kinds_are_skipped() {
        let file = |path: &str, kind: &str| serde_json::json!({"path": path, "size": 1, "modified": 2, "plugins": [{"id": "ltv:x", "format": "ltv", "kind": kind, "name": "x", "path": path}]});
        let c = Cache::parse(&serde_json::json!({"files": [file("a", "video_effect"), file("b", "video_generator")], "version": 9}).to_string()).unwrap();
        assert_eq!(c.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), [PathBuf::from("a")]);
        assert_eq!(c.version, 9);
        assert_eq!(Cache::parse("{"), None);
    }
}

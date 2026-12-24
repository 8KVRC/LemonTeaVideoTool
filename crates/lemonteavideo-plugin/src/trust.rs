//! プラグインの信頼: 新しく見つかったプラグインのファイルは、利用者が「信頼する」と決めるまで読み込まない。
//!
//! - 信頼したファイルは、場所・大きさ・更新日時・中身の SHA-256 を覚える（`Trust::trusted`。利用者の設定 `plugins.json` の `trust`）。
//!   大きさか更新日時が変われば中身の SHA-256 で確かめ直し、違えば信頼していないファイルに戻る（入れ替えたファイルは聞き直す）
//! - 信頼していないファイルは、調べる（別のプロセスで読み込む）ことも、エフェクトに使うこともしない。プラグインの名前も分からないので、
//!   確認の画面にはファイルの名前・場所・大きさ・日時と、AI が作ったプラグインなら説明（`ai::Manifest`）を出す
//! - 信頼しないと決めたファイルは中身の SHA-256 を覚え（`declined`）、同じ中身なら聞き直さない（プラグインの画面から信頼し直せる）
//! - アプリに付いてくるもの（exe の隣の `plugins`）は信頼したものとして扱う
//! - この仕組みを入れる前から使っていたプラグイン（調べた結果にあるもの）は、最初に読んだときに信頼したことにする（`migrate`）
//! - AI (MCP) からも信頼できる。利用者は環境設定で切れる（`allow_mcp`。既定は使える）

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 信頼したときのファイルの印
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Stamp {
    pub size: u64,
    /// 更新日時（UNIX 時刻の秒）
    pub modified: u64,
    /// 中身の SHA-256（16 進の小文字）。前からのものを信頼したことにしたときは空
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

fn yes() -> bool {
    true
}

/// 信頼の設定（`registry::Config::trust`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Trust {
    /// 前から使っていたプラグインを信頼したことにした（`migrate` が済んだ）
    #[serde(default)]
    pub initialized: bool,
    /// 信頼したファイル（場所の鍵 `key` → 印）
    #[serde(default)]
    pub trusted: BTreeMap<String, Stamp>,
    /// 信頼しないと決めたファイルの中身の SHA-256
    #[serde(default)]
    pub declined: BTreeSet<String>,
    /// AI (MCP) からの操作でプラグインを信頼できる（環境設定）。「MCP からの操作を受け付ける」がオフの間は必ず false
    #[serde(default = "yes")]
    pub allow_mcp: bool,
    /// 「MCP からの操作を受け付ける」をオフにする前は `allow_mcp` がオンだった（オンに戻したら復元する。`set_mcp`）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_paused: bool,
}

impl Default for Trust {
    fn default() -> Self {
        Trust { initialized: false, trusted: BTreeMap::new(), declined: BTreeSet::new(), allow_mcp: true, mcp_paused: false }
    }
}

/// 場所の鍵（Windows のパスは大文字・小文字を区別しないので小文字にし、区切りを `\` に揃える）
pub fn key(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// 中身を確かめるファイル（VST3 のフォルダの形は中の DLL）
pub fn content_file(path: &Path) -> PathBuf {
    if path.is_dir() { crate::vst3::dll_path(path) } else { path.to_path_buf() }
}

/// ファイルの中身の SHA-256（16 進の小文字。読めなければ None）
pub fn sha256_file(path: &Path) -> Option<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut f = std::fs::File::open(content_file(path)).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `sha256_file` の、今の印 `stamp` で前に計算していればそれを使うもの（画面が毎フレーム聞くので）
fn sha256_seen(path: &Path, stamp: (u64, u64)) -> Option<String> {
    static SEEN: std::sync::Mutex<BTreeMap<String, ((u64, u64), String)>> = std::sync::Mutex::new(BTreeMap::new());
    let k = key(path);
    if let Some((_, h)) = SEEN.lock().unwrap().get(&k).filter(|(s, _)| *s == stamp) {
        return Some(h.clone());
    }
    let h = sha256_file(path)?;
    SEEN.lock().unwrap().insert(k, (stamp, h.clone()));
    Some(h)
}

/// アプリに付いてくるプラグイン（exe の隣の `plugins` の中）
pub fn bundled(path: &Path) -> bool {
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("plugins"))) else { return false };
    key(path).starts_with(&(key(&dir) + "\\"))
}

impl Trust {
    /// 利用者が選んだ「MCP からプラグインを信頼できる」（「MCP からの操作を受け付ける」がオフの間も覚えている）
    pub fn mcp_choice(&self) -> bool {
        self.allow_mcp || self.mcp_paused
    }

    /// 選んだ `choice` を入れる。MCP からの操作を受け付けない間は、効かせずに覚えておく
    pub fn set_mcp(&mut self, allow_ai: bool, choice: bool) {
        self.allow_mcp = allow_ai && choice;
        self.mcp_paused = !allow_ai && choice;
    }

    /// ファイル `path`（今の大きさと更新日時が `stamp`）を信頼しているか
    pub fn is_trusted(&self, path: &Path, stamp: (u64, u64)) -> bool {
        if bundled(path) {
            return true;
        }
        match self.trusted.get(&key(path)) {
            Some(s) if (s.size, s.modified) == stamp => true,
            // 日時だけ変わった (写し直したなど) なら中身で確かめる
            Some(s) if !s.sha256.is_empty() => sha256_seen(path, stamp).is_some_and(|h| h == s.sha256),
            _ => false,
        }
    }

    /// 今のファイルの大きさ・更新日時で信頼しているか
    pub fn is_trusted_now(&self, path: &Path) -> bool {
        self.is_trusted(path, crate::scan::stamp(path))
    }

    /// 中身 `sha256` を信頼しないと決めたか
    pub fn is_declined(&self, sha256: &str) -> bool {
        !sha256.is_empty() && self.declined.contains(sha256)
    }

    /// 信頼する（今の中身で覚える）。読めないファイルは Err
    pub fn trust(&mut self, path: &Path) -> Result<(), String> {
        let sha256 = sha256_file(path).ok_or_else(|| tf!("{} を読めません", path.display()))?;
        let (size, modified) = crate::scan::stamp(path);
        self.declined.remove(&sha256);
        self.trusted.insert(key(path), Stamp { size, modified, sha256 });
        Ok(())
    }

    /// 確認の画面で見せた中身（`expected`）のままなら信頼する。見せたあとに入れ替わっていたら信頼しない
    pub fn trust_shown(&mut self, path: &Path, expected: &str) -> Result<(), String> {
        let stamp = crate::scan::stamp(path);
        let sha256 = sha256_file(path).ok_or_else(|| tf!("{} を読めません", path.display()))?;
        if sha256 != expected {
            return Err(tf!("{}: 確認の画面を出したあとに中身が変わりました", path.display()));
        }
        self.declined.remove(&sha256);
        self.trusted.insert(key(path), Stamp { size: stamp.0, modified: stamp.1, sha256 });
        Ok(())
    }

    /// 信頼しない（信頼していたら外し、中身を覚えて聞き直さない）
    pub fn decline(&mut self, path: &Path, sha256: Option<&str>) {
        self.trusted.remove(&key(path));
        if let Some(h) = sha256.map(str::to_string).filter(|h| !h.is_empty()).or_else(|| sha256_file(path)) {
            self.declined.insert(h);
        }
    }

    /// 前から使っていたプラグイン（調べた結果にあって、読み込めたもの）を信頼したことにする。済んでいれば何もしない。
    /// 変えたら true（呼んだ側が保存する）
    pub fn migrate(&mut self, cache: &crate::scan::Cache) -> bool {
        if self.initialized {
            return false;
        }
        for f in cache.files.iter().filter(|f| !f.pending && f.error.is_none() && !f.plugins.is_empty()) {
            self.trusted.entry(key(&f.path)).or_insert(Stamp { size: f.size, modified: f.modified, sha256: String::new() });
        }
        self.initialized = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_follows_content() {
        let dir = std::env::temp_dir().join(format!("ltv_trust_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("a.ltvplugin");
        std::fs::write(&f, b"one").unwrap();
        let mut t = Trust::default();
        assert!(!t.is_trusted_now(&f));
        t.trust(&f).unwrap();
        assert!(t.is_trusted_now(&f));
        // 日時だけ違う (同じ中身) なら信頼したまま
        let st = crate::scan::stamp(&f);
        assert!(t.is_trusted(&f, (st.0, st.1 + 10)));
        // 中身が変わったら信頼していない
        std::fs::write(&f, b"two!").unwrap();
        assert!(!t.is_trusted_now(&f));
        // 信頼しない: 中身を覚える
        let h = sha256_file(&f).unwrap();
        t.decline(&f, None);
        assert!(t.is_declined(&h));
        assert!(!t.is_trusted_now(&f));
        // 信頼し直すと、信頼しないの記録は消える
        t.trust(&f).unwrap();
        assert!(!t.is_declined(&h));
        // 画面で見せた中身と違えば信頼しない
        std::fs::write(&f, b"three").unwrap();
        assert!(t.trust_shown(&f, &h).is_err());
        assert!(!t.is_trusted_now(&f));
        t.trust_shown(&f, &sha256_file(&f).unwrap()).unwrap();
        assert!(t.is_trusted_now(&f));
        // 鍵は大文字・小文字を区別しない (Windows)
        if cfg!(windows) {
            assert_eq!(key(Path::new("C:/A/B.ltvplugin")), key(Path::new("c:\\a\\b.LTVPLUGIN")));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_trusts_previous_plugins_once() {
        use crate::scan::{Cache, FileEntry};
        let info: crate::PluginInfo = serde_json::from_str(r#"{"id":"ltv:x","format":"ltv","kind":"video_effect","name":"x","path":"C:\\p\\ok.clap"}"#).unwrap();
        let ok = FileEntry { path: "C:\\p\\ok.clap".into(), size: 1, modified: 2, plugins: vec![info], error: None, pending: false, sha256: String::new() };
        let bad = FileEntry { path: "C:\\p\\bad.clap".into(), size: 1, modified: 2, plugins: vec![], error: Some("x".into()), pending: false, sha256: String::new() };
        let mut t = Trust::default();
        assert!(t.migrate(&Cache { files: vec![ok.clone(), bad.clone()], ..Default::default() }));
        assert!(t.is_trusted(&ok.path, (1, 2)));
        assert!(!t.is_trusted(&bad.path, (1, 2)));
        // 2 回目は何もしない (あとから足したものを信頼したことにしない)
        let mut t2 = t.clone();
        let later = FileEntry { path: "C:\\p\\later.clap".into(), ..ok.clone() };
        assert!(!t2.migrate(&Cache { files: vec![later.clone()], ..Default::default() }));
        assert!(!t2.is_trusted(&later.path, (1, 2)));
    }
}

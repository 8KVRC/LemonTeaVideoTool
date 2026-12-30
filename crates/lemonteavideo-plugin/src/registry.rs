//! 使えるプラグインの一覧（調べた結果 + 有効・無効）と、エフェクトの実体を作る口。
//!
//! - 一覧は調べた結果（`scan::Cache`）から作る。読むのは最初に使うとき（`catalog`）。画面で探し直したら `set_cache`
//! - 利用者の設定（足したフォルダ・無効にしたプラグイン）は `%APPDATA%\lemonteavideo\plugins.json`（`Config`）
//! - 作るときに Rust の panic は捕まえてエラーにする（プラグインの中のアクセス違反などは捕まえられない。`docs/PLUGINS.md`）

use crate::scan::Cache;
use crate::{AudioEffect, Format, Kind, PluginInfo, Result, VideoEffect};
use lemonteavideo_core::PluginEffect;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

/// 利用者の設定
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Config {
    /// 標準のほかに探すフォルダ
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// 無効にしたプラグイン（ID）
    #[serde(default)]
    pub disabled: BTreeSet<String>,
    /// プラグインごとの設定（音声の出力・書き出しのあとのプラグインの値。ID → 値）
    #[serde(default)]
    pub settings: BTreeMap<String, PluginEffect>,
    /// 書き出しのあとに実行するプラグイン（ID。並びの順に）
    #[serde(default)]
    pub post_export: Vec<String>,
    /// 信頼したプラグインのファイル・信頼しないと決めたもの・AI (MCP) から信頼できるか（`trust`）
    #[serde(default)]
    pub trust: crate::trust::Trust,
}

impl Config {
    /// プラグイン `id` の設定（なければ既定の値）
    pub fn setting(&self, id: &str) -> PluginEffect {
        self.settings.get(id).cloned().unwrap_or_else(|| PluginEffect::new(id, ""))
    }
}

pub fn config_file() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("lemonteavideo").join("plugins.json"))
}

impl Config {
    pub fn load() -> Config {
        let Some(path) = config_file() else { return Config::default() };
        Self::read(&path).unwrap_or_else(|e| {
            // 読めないファイル (壊れた・文字コードが違う・開けない) は消さずに写しを残し、信頼の移行 (`Trust::migrate`) を
            // 済んだことにする。済んでいないことにすると、調べたことのあるプラグインを聞かずに全部信頼してしまう。
            // AI からの信頼も、利用者が切っていたかもしれないので切っておく
            eprintln!("{} を読めないので、既定の設定で始めます ({e})。元のファイルは .broken に残します", path.display());
            let _ = std::fs::copy(&path, path.with_extension("json.broken"));
            let mut c = Config::default();
            c.trust.initialized = true;
            c.trust.allow_mcp = false;
            c
        })
    }

    /// 設定のファイルを読む（なければ既定の値。あるのに読めなければ Err）
    pub fn read(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(s) => Self::parse(&s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// 設定のファイルの中身から。このアプリの知らない値（後の版が書いたもの）があれば、その項目だけを飛ばす
    /// （全体を既定に戻さない。信頼は広げない側にする）。飛ばした値は、保存するときもファイルに残す（`merge_config`）
    fn parse(s: &str) -> Result<Config> {
        fn list<T: DeserializeOwned, C: FromIterator<T>>(v: &Value) -> C {
            v.as_array().into_iter().flatten().filter_map(|x| T::deserialize(x).ok()).collect()
        }
        fn map<T: DeserializeOwned>(v: &Value) -> BTreeMap<String, T> {
            v.as_object().into_iter().flatten().filter_map(|(k, x)| Some((k.clone(), T::deserialize(x).ok()?))).collect()
        }
        let err = match serde_json::from_str::<Config>(s) {
            Ok(c) => return Ok(c),
            Err(e) => e.to_string(),
        };
        let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(s) else { return Err(err) };
        let t = &v["trust"];
        Ok(Config {
            folders: list(&v["folders"]),
            disabled: list(&v["disabled"]),
            settings: map(&v["settings"]),
            post_export: list(&v["post_export"]),
            trust: crate::trust::Trust {
                initialized: t["initialized"].as_bool().unwrap_or(true),
                trusted: map(&t["trusted"]),
                declined: list(&t["declined"]),
                allow_mcp: t["allow_mcp"].as_bool().unwrap_or(false),
                mcp_paused: t["mcp_paused"].as_bool().unwrap_or(false),
            },
        })
    }
}

/// ファイルを一時ファイルから置き換えて書く（途中で止まっても、前の中身が残る）
pub(crate) fn write_file(p: &Path, text: &str) -> Result<()> {
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        tf!("{} に書けません: {e}", p.display())
    })
}

/// 保存できなかった知らせ（画面が `take_save_error` で受け取る）
static SAVE_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub(crate) fn note_save(r: Result<()>) {
    if let Err(e) = r {
        eprintln!("{e}");
        *SAVE_ERROR.lock().unwrap() = Some(e);
    }
}

/// 設定・調べた結果を保存できなかったら、その理由（一度だけ）
pub fn take_save_error() -> Option<String> {
    SAVE_ERROR.lock().unwrap().take()
}

/// 3 つの版を合わせる: `base`（前に読んだ・書いたとき）から `ours` で変えた所と、ほかのプロセスが `theirs` で変えた所の両方を残す
/// （同じ所を両方が変えていれば `ours`）。文字の配列は集まりとして合わせる
fn merge3(base: &Value, ours: &Value, theirs: &Value) -> Value {
    if ours == base {
        return theirs.clone();
    }
    if theirs == base {
        return ours.clone();
    }
    match (ours, theirs) {
        (Value::Object(o), Value::Object(t)) => {
            let get = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
            let keys: BTreeSet<&String> = o.keys().chain(t.keys()).collect();
            let v = keys.into_iter().map(|k| (k.clone(), merge3(&get(base, k), &get(ours, k), &get(theirs, k)))).filter(|(_, v)| !v.is_null()).collect();
            Value::Object(v)
        }
        (Value::Array(o), Value::Array(t)) if o.iter().chain(t).all(Value::is_string) => {
            let b = base.as_array().cloned().unwrap_or_default();
            let mut v: Vec<Value> = o.iter().filter(|x| t.contains(x) || !b.contains(x)).cloned().collect();
            v.extend(t.iter().filter(|x| !b.contains(x) && !o.contains(x)).cloned());
            Value::Array(v)
        }
        _ => ours.clone(),
    }
}

/// 設定のファイルの今の中身 `file`（なければ None）に、`base` から `ours` で変えた所だけを書き込んだもの。
/// ほかのプロセスが変えた所と、このアプリの知らない項目・値（後の版が書いたもの）は残る
fn merge_config(base: &Config, ours: &Config, file: Option<&Value>) -> Value {
    let v = |c: &Config| serde_json::to_value(c).unwrap_or_default();
    match file {
        Some(f) => merge3(&v(base), &v(ours), f),
        None => v(ours),
    }
}

/// 調べた結果を合わせる: ほかのプロセスが変えた・足したファイルの分はそちらを使う
fn merge_cache(base: &Cache, ours: Cache, theirs: &Cache) -> Cache {
    let mut out = ours;
    for t in &theirs.files {
        if base.files.iter().any(|b| b == t) {
            continue;
        }
        match out.files.iter_mut().find(|f| f.path == t.path) {
            Some(f) => *f = t.clone(),
            None => out.files.push(t.clone()),
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 使えるプラグインの一覧
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub cache: Cache,
    pub config: Config,
    /// 試験・見本で、調べずに登録したもの
    pub extra: Vec<PluginInfo>,
}

impl Catalog {
    /// 読み込めたプラグイン（エラーのファイルのものは除く）
    pub fn plugins(&self) -> impl Iterator<Item = &PluginInfo> {
        self.cache.files.iter().filter(|f| f.error.is_none()).flat_map(|f| f.plugins.iter()).chain(self.extra.iter())
    }

    pub fn find(&self, id: &str) -> Option<&PluginInfo> {
        self.plugins().find(|p| p.id == id)
    }

    pub fn enabled(&self, id: &str) -> bool {
        !self.config.disabled.contains(id)
    }

    /// プラグイン `info` のファイルを今も信頼しているか（調べずに登録したもの（試験・自己テスト）は信頼する）。
    /// 信頼したあとにファイルが入れ替わっていたら false（探し直すと確認を待つ印が付く）
    pub fn trusted_now(&self, info: &PluginInfo) -> bool {
        if self.extra.iter().any(|p| p.id == info.id && p.path == info.path) {
            return true;
        }
        match self.cache.files.iter().find(|f| f.plugins.iter().any(|p| p.id == info.id && p.path == info.path)) {
            Some(f) => self.config.trust.is_trusted_now(&f.path),
            None => false,
        }
    }

    /// 信頼していないので確認を待っているファイル（信頼しないと決めたものは除く）
    pub fn pending(&self) -> Vec<&crate::scan::FileEntry> {
        self.cache.files.iter().filter(|f| f.pending && !self.config.trust.is_declined(&f.sha256)).collect()
    }

    /// 信頼しないと決めたファイル（プラグインの画面から信頼し直せる）
    pub fn declined(&self) -> Vec<&crate::scan::FileEntry> {
        self.cache.files.iter().filter(|f| f.pending && self.config.trust.is_declined(&f.sha256)).collect()
    }

    /// `usable` のうち、今も信頼しているもの（このプロセスに読み込んでよいもの。信頼したあとに入れ替わったファイルは除く）
    pub fn loadable(&self, kind: Kind) -> Vec<PluginInfo> {
        self.usable(kind).into_iter().filter(|p| self.trusted_now(p)).collect()
    }

    /// 種類 `kind` の、有効なプラグイン（名前の順。文は画面の言語）
    pub fn usable(&self, kind: Kind) -> Vec<PluginInfo> {
        let mut v: Vec<PluginInfo> = self.plugins().filter(|p| p.kind == kind && self.enabled(&p.id)).map(|p| p.clone().localized()).collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v.dedup_by(|a, b| a.id == b.id);
        v
    }

    /// 音声編集で、エフェクトに使えるもの。`whole` なら、ARA2 専用のものも
    pub fn effects(&self, whole: bool) -> Vec<PluginInfo> {
        let mut v = self.usable(Kind::AudioEffect);
        if whole {
            v.extend(self.usable(Kind::Other).into_iter().filter(PluginInfo::ara_only));
            v.sort_by_key(|p| p.name.to_lowercase());
        }
        v
    }
}

static CATALOG: RwLock<Option<Catalog>> = RwLock::new(None);
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 読んだ・書いた時点のファイルの更新日時（調べた結果, 利用者の設定）。ほかのプロセス（MCP サーバー）が書き換えたら読み直す（`reload_if_changed`）
static SEEN: std::sync::Mutex<(Option<std::time::SystemTime>, Option<std::time::SystemTime>)> = std::sync::Mutex::new((None, None));
/// 前に読んだ・書いたときのファイルの中身（調べた結果, 利用者の設定）。書くときに、ほかのプロセスの変更と合わせる
static BASE: std::sync::Mutex<Option<(Cache, Config)>> = std::sync::Mutex::new(None);
/// 前から使っていたプラグインを信頼したことにした（まだ保存していない。`take_migrated`）
static MIGRATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mtime(p: Option<PathBuf>) -> Option<std::time::SystemTime> {
    p.and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok())
}

fn seen_now() -> (Option<std::time::SystemTime>, Option<std::time::SystemTime>) {
    (mtime(crate::scan::cache_file()), mtime(config_file()))
}

fn ensure() {
    if CATALOG.read().unwrap().is_some() {
        return;
    }
    let mut g = CATALOG.write().unwrap();
    if g.is_none() {
        *SEEN.lock().unwrap() = seen_now();
        let cache = Cache::load();
        let mut config = Config::load();
        *BASE.lock().unwrap() = Some((cache.clone(), config.clone()));
        // 信頼の仕組みを入れる前から使っていたプラグインは信頼したことにする (保存は画面が `take_migrated` で)
        if config.trust.migrate(&cache) {
            MIGRATED.store(true, std::sync::atomic::Ordering::Release);
        }
        *g = Some(Catalog { cache, config, extra: Vec::new() });
    }
}

/// 前から使っていたプラグインを信頼したことにして、まだ保存していなければ true（一度だけ）
pub fn take_migrated() -> bool {
    ensure();
    MIGRATED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

/// ほかのプロセス（MCP サーバー）が調べた結果・利用者の設定のファイルを書き換えていたら読み直す。読み直したら true
pub fn reload_if_changed() -> bool {
    ensure();
    let now = seen_now();
    let mut seen = SEEN.lock().unwrap();
    if *seen == now {
        return false;
    }
    let mut g = CATALOG.write().unwrap();
    let c = g.as_mut().unwrap();
    let mut base = BASE.lock().unwrap();
    let base = base.get_or_insert_with(Default::default);
    // 読めないとき（書いている途中など）は、前の中身のまま
    if now.0 != seen.0 && let Some(cache) = Cache::read() {
        base.0 = cache.clone();
        c.cache = cache;
    }
    if now.1 != seen.1 && let Some(mut config) = config_file().and_then(|p| Config::read(&p).ok()) {
        base.1 = config.clone();
        config.trust.migrate(&c.cache);
        c.config = config;
    }
    *seen = now;
    drop(g);
    bump();
    true
}

/// 一覧（写し）
pub fn catalog() -> Catalog {
    ensure();
    CATALOG.read().unwrap().clone().unwrap_or_default()
}

/// 画面に出す一覧（`catalog` のプラグインの文を、今の画面の言語にしたもの。保存には使わない）
pub fn catalog_shown() -> Catalog {
    let mut c = catalog();
    let files = c.cache.files.iter_mut().flat_map(|f| f.plugins.iter_mut());
    for p in files.chain(c.extra.iter_mut()).filter(|p| !p.translations.is_empty()) {
        *p = p.clone().localized();
    }
    c
}

/// 一覧が変わった回数（エフェクトの実体を作り直すため）
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

fn bump() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// 調べ直した結果にする（保存もする）
pub fn set_cache(c: Cache) {
    ensure();
    let mut seen = SEEN.lock().unwrap();
    let mut base = BASE.lock().unwrap();
    let base = base.get_or_insert_with(Default::default);
    // 調べている間に、ほかのプロセス（MCP サーバー）が書いていれば合わせる
    let c = match Cache::read() {
        Some(d) if mtime(crate::scan::cache_file()) != seen.0 => merge_cache(&base.0, c, &d),
        _ => c,
    };
    c.save();
    base.0 = c.clone();
    seen.0 = mtime(crate::scan::cache_file());
    drop(seen);
    CATALOG.write().unwrap().as_mut().unwrap().cache = c;
    bump();
}

/// 調べ直した結果にする（保存しない。自己テスト）
pub fn set_cache_unsaved(c: Cache) {
    ensure();
    CATALOG.write().unwrap().as_mut().unwrap().cache = c;
    bump();
}

/// 設定を変える（保存もする）
pub fn set_config(c: Config) {
    ensure();
    let mut seen = SEEN.lock().unwrap();
    let mut base = BASE.lock().unwrap();
    let base = base.get_or_insert_with(Default::default);
    let path = config_file();
    let file = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(Value::is_object);
    let text = serde_json::to_string_pretty(&merge_config(&base.1, &c, file.as_ref())).unwrap_or_default();
    // 文字にできない中身（JSON にできない名前のフォルダなど）なら、ファイルはそのまま
    let c = match Config::parse(&text) {
        Ok(merged) => {
            if let Some(p) = &path {
                note_save(write_file(p, &text));
            }
            merged
        }
        Err(_) => c,
    };
    base.1 = c.clone();
    seen.1 = mtime(path);
    drop(seen);
    CATALOG.write().unwrap().as_mut().unwrap().config = c;
    bump();
}

/// 設定を変える（保存しない。試験・自己テスト）
pub fn set_config_unsaved(c: Config) {
    ensure();
    CATALOG.write().unwrap().as_mut().unwrap().config = c;
    bump();
}

/// 調べずに登録する（試験・自己テスト。保存しない）
pub fn register(infos: Vec<PluginInfo>) {
    ensure();
    let mut g = CATALOG.write().unwrap();
    let c = g.as_mut().unwrap();
    for i in infos {
        c.extra.retain(|p| p.id != i.id);
        c.extra.push(i);
    }
    drop(g);
    bump();
}

/// ファイルをこのプロセスの中で調べて登録する（試験・自己テスト。保存しない）
pub fn register_file(path: &std::path::Path) -> Result<Vec<PluginInfo>> {
    let v = crate::scan::inspect(path)?;
    register(v.clone());
    Ok(v)
}

/// ID のプラグイン（文は画面の言語）
pub fn find(id: &str) -> Option<PluginInfo> {
    ensure();
    CATALOG.read().unwrap().as_ref()?.find(id).cloned().map(PluginInfo::localized)
}

/// 画面に出すエフェクトの名前（一覧にあればその名前を画面の言語で、なければ保存した名前）
pub fn name_of(e: &PluginEffect) -> String {
    find(&e.id).map(|p| p.name).filter(|n| !n.is_empty()).unwrap_or_else(|| e.name.clone())
}

/// エフェクトに使えるか（一覧にあって有効。文は画面の言語）
pub fn usable(id: &str) -> Option<PluginInfo> {
    ensure();
    let g = CATALOG.read().unwrap();
    let c = g.as_ref()?;
    c.enabled(id).then(|| c.find(id).cloned().map(PluginInfo::localized)).flatten()
}

/// `usable` で、今も信頼しているもの。このプロセスに読み込む前に使う（信頼したあとに入れ替わったファイルは理由を返す）
pub fn loadable(id: &str) -> Result<PluginInfo> {
    let info = usable(id).ok_or_else(|| tf!("プラグイン {id} がこの PC にないか、無効です"))?;
    if catalog_trusted(&info) { Ok(info) } else { Err(not_trusted(&info)) }
}

fn catalog_trusted(info: &PluginInfo) -> bool {
    ensure();
    CATALOG.read().unwrap().as_ref().is_some_and(|c| c.trusted_now(info))
}

fn not_trusted(info: &PluginInfo) -> String {
    tf!("プラグイン {} のファイル {} を信頼していません (信頼したあとに入れ替わったファイルです。プラグインの画面で探し直して、確認してください)", info.name, info.bundle.display())
}

/// ファイル `paths` を信頼する（利用者の確認の画面・MCP）。`save` なら保存する。信頼したファイルは調べ直すまで使えない（呼んだ側が調べる）
pub fn trust_files(paths: &[PathBuf], save: bool) -> Result<()> {
    let mut c = catalog().config;
    for p in paths {
        c.trust.trust(p)?;
    }
    if save { set_config(c) } else { set_config_unsaved(c) }
    Ok(())
}

/// 確認の画面で見せた中身（`sha256`）のままのファイル `path` を信頼する（入れ替わっていたらエラー）
pub fn trust_shown(path: &std::path::Path, sha256: &str, save: bool) -> Result<()> {
    let mut c = catalog().config;
    c.trust.trust_shown(path, sha256)?;
    if save { set_config(c) } else { set_config_unsaved(c) }
    Ok(())
}

/// ファイル `paths`（と、分かっていれば中身の SHA-256）を信頼しない。調べた結果も確認を待つ印にする（読み込んでいたものも次から使わない）
pub fn decline_files(paths: &[(PathBuf, String)], save: bool) {
    let cat = catalog();
    let mut c = cat.config;
    let mut cache = cat.cache;
    for (p, sha) in paths {
        c.trust.decline(p, (!sha.is_empty()).then_some(sha.as_str()));
        if let Some(f) = cache.files.iter_mut().find(|f| f.path == *p) {
            *f = crate::scan::pending_entry(p, &Cache::default());
        }
    }
    if save {
        set_config(c);
        set_cache(cache);
    } else {
        set_config_unsaved(c);
        set_cache_unsaved(cache);
    }
}

/// 調べた結果の、ファイル `paths` の分だけを入れ替える（信頼したファイルを調べたあと）。`save` なら保存する
pub fn merge_entries(entries: Vec<crate::scan::FileEntry>, save: bool) {
    let mut cache = catalog().cache;
    for e in entries {
        match cache.files.iter_mut().find(|f| f.path == e.path) {
            Some(f) => *f = e,
            None => cache.files.push(e),
        }
    }
    cache.files.sort_by(|a, b| a.path.cmp(&b.path));
    if save { set_cache(cache) } else { set_cache_unsaved(cache) }
}

fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| Err(tr!("プラグインの処理でエラーが起きました (panic)").into()))
}

fn local_id(id: &str) -> &str {
    id.split_once(':').map(|x| x.1).unwrap_or(id)
}

/// 映像のエフェクトの実体を作る
pub fn create_video(e: &PluginEffect) -> Result<Box<dyn VideoEffect>> {
    create_video_in(None, e)
}

/// 映像のエフェクトの実体を、一覧 `catalog`（None なら今の一覧）から作る。書き出しは始めたときの一覧の写しを使う
/// （書き出しの途中で画面でプラグインを無効にしても、その書き出しは変わらない）
pub fn create_video_in(catalog: Option<&Catalog>, e: &PluginEffect) -> Result<Box<dyn VideoEffect>> {
    let info = match catalog {
        Some(c) => c.enabled(&e.id).then(|| c.find(&e.id).cloned()).flatten(),
        None => usable(&e.id),
    };
    let info = info.ok_or_else(|| tf!("プラグイン {} ({}) がこの PC にないか、無効です", e.name, e.id))?;
    let trusted = match catalog {
        Some(c) => c.trusted_now(&info),
        None => catalog_trusted(&info),
    };
    if !trusted {
        return Err(not_trusted(&info));
    }
    if info.kind != Kind::VideoEffect {
        return Err(tf!("{} は映像のエフェクトではありません", info.name));
    }
    let id = local_id(&e.id).to_string();
    guard(|| match info.format {
        Format::Ofx => crate::ofx::OfxVideo::new(&info.path, &id).map(|v| Box::new(v) as Box<dyn VideoEffect>),
        Format::Ltv => crate::ltv::LtvVideo::new(&info.path, &id).map(|v| Box::new(v) as Box<dyn VideoEffect>),
        _ => Err(tr!("映像のエフェクトではない形式です").into()),
    })
}

/// 音声のエフェクトの実体を作り、保存した状態を入れる（値は処理のたびに渡す）。`offline` は書き出し
/// 音声のエフェクトの実体を作る。`layout` はミックスのチャンネルの並び: プラグインが対応していれば全部のチャンネルを渡し、
/// ステレオまでのプラグインは `PluginEffect::channel_mode` に従う（2ch ずつなら組の数だけ実体を作る）
pub fn create_audio(e: &PluginEffect, rate: u32, max_block: usize, offline: bool, layout: lemonteavideo_core::AudioLayout) -> Result<Box<dyn AudioEffect>> {
    let total = layout.channels();
    let fx = create_audio_one(e, rate, max_block, offline, layout)?;
    if total <= 2 || fx.channels() >= total || e.channel_mode != lemonteavideo_core::PluginChannels::Pairs {
        return Ok(fx);
    }
    // ステレオのレイアウトで組の数だけ作る（最初の 1 つも作り直す: 多チャンネルを頼んで断られた実体の並びに頼らない）
    let mut insts = Vec::new();
    for _ in 0..total.div_ceil(2) {
        insts.push(create_audio_one(e, rate, max_block, offline, lemonteavideo_core::AudioLayout::Stereo)?);
    }
    Ok(Box::new(crate::PairedAudio::new(insts, total)))
}

fn create_audio_one(e: &PluginEffect, rate: u32, max_block: usize, offline: bool, layout: lemonteavideo_core::AudioLayout) -> Result<Box<dyn AudioEffect>> {
    let info = usable(&e.id).ok_or_else(|| tf!("プラグイン {} ({}) がこの PC にないか、無効です", e.name, e.id))?;
    if !catalog_trusted(&info) {
        return Err(not_trusted(&info));
    }
    if info.kind != Kind::AudioEffect {
        return Err(tf!("{} は音声のエフェクトではありません", info.name));
    }
    let id = local_id(&e.id).to_string();
    guard(|| {
        let mut fx: Box<dyn AudioEffect> = match info.format {
            Format::Clap => Box::new(crate::clap::ClapAudio::new(&info.path, &id, rate, max_block, layout)?),
            Format::Vst3 => Box::new(crate::vst3::Vst3Audio::new(&info.bundle, &id, rate, max_block, offline, layout)?),
            _ => return Err(tr!("音声のエフェクトではない形式です").into()),
        };
        if let Some(s) = e.state.as_deref().and_then(crate::b64::decode) {
            fx.load_state(&s);
        }
        Ok(fx)
    })
}

/// 処理の途中の panic を捕まえて素通しにする（音を 0 にはしない）
pub fn process_audio(fx: &mut dyn AudioEffect, buf: &mut [f32], channels: usize, values: &std::collections::BTreeMap<String, f64>) -> bool {
    let copy = buf.to_vec();
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fx.process(buf, channels, values))).is_ok();
    if !ok {
        buf.copy_from_slice(&copy);
    }
    ok
}

/// 一覧に出す「この PC にない」の名前
pub fn missing_label(e: &PluginEffect) -> String {
    tf!("{} (この PC にないプラグイン)", if e.name.is_empty() { &e.id } else { &e.name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::FileEntry;

    /// 画面と MCP サーバーが別々に変えた設定・調べた結果は、両方とも残る
    #[test]
    fn concurrent_changes_are_merged() {
        let mut base = Config::default();
        base.disabled = ["a".to_string(), "b".to_string()].into();
        base.trust.trusted.insert("x".into(), Default::default());
        let mut ours = base.clone();
        ours.folders.push("C:/p".into());
        ours.disabled.remove("a");
        let mut theirs = base.clone();
        theirs.trust.trusted.insert("y".into(), Default::default());
        theirs.disabled.insert("c".into());
        let merge = |base: &Config, ours: &Config, theirs: &Config| Config::parse(&merge_config(base, ours, Some(&serde_json::to_value(theirs).unwrap())).to_string()).unwrap();
        let m = merge(&base, &ours, &theirs);
        assert_eq!(m.folders, [PathBuf::from("C:/p")]);
        assert_eq!(m.disabled, ["b".to_string(), "c".to_string()].into());
        assert_eq!(m.trust.trusted.keys().collect::<Vec<_>>(), ["x", "y"]);
        // 片方だけが変えたとき・外したとき
        assert_eq!(merge(&base, &base, &theirs), theirs);
        assert_eq!(merge(&base, &ours, &base), ours);
        theirs.trust.trusted.remove("x");
        assert!(!merge(&base, &ours, &theirs).trust.trusted.contains_key("x"));

        let f = |p: &str, pending: bool| FileEntry { path: p.into(), size: 1, modified: 1, plugins: vec![], error: None, pending, sha256: String::new() };
        let c = |v: Vec<FileEntry>| Cache { files: v, ..Default::default() };
        let base = c(vec![f("1", false), f("2", true)]);
        let ours = c(vec![f("1", true), f("2", true)]);
        let theirs = c(vec![f("1", false), f("2", false), f("3", true)]);
        assert_eq!(merge_cache(&base, ours, &theirs).files, [f("1", true), f("2", false), f("3", true)]);
    }

    /// 後の版が書いた知らない値があっても、そこだけを飛ばして読む。設定を変えて保存しても、知らないものはファイルに残る
    #[test]
    fn values_from_a_later_version_are_skipped_and_kept() {
        let text = r#"{
            "folders": ["C:/p", {"path": "D:/q", "deep": true}],
            "disabled": ["a"],
            "settings": {
                "ltv:x": {"id": "ltv:x", "params": {"gain": 1.5}},
                "ltv:y": {"id": "ltv:y", "channel_mode": "surround"}
            },
            "trust": {"initialized": true, "trusted": {"x": {"size": 1, "modified": 2}, "y": {"size": "?"}}, "allow_mcp": "ask"},
            "later": {"n": 1}
        }"#;
        assert!(serde_json::from_str::<Config>(text).is_err());
        let base = Config::parse(text).unwrap();
        assert_eq!(base.folders, [PathBuf::from("C:/p")]);
        assert_eq!(base.disabled, ["a".to_string()].into());
        assert_eq!(base.settings.keys().collect::<Vec<_>>(), ["ltv:x"]);
        // 信頼は広げない側に
        assert_eq!(base.trust.trusted.keys().collect::<Vec<_>>(), ["x"]);
        assert!(base.trust.initialized && !base.trust.allow_mcp);

        let mut ours = base.clone();
        ours.disabled.insert("b".into());
        let file: Value = serde_json::from_str(text).unwrap();
        let m = merge_config(&base, &ours, Some(&file));
        assert_eq!(m["disabled"], serde_json::json!(["a", "b"]));
        for p in ["/folders", "/settings", "/trust/allow_mcp", "/trust/trusted", "/later"] {
            assert_eq!(m.pointer(p), file.pointer(p), "{p}");
        }
        assert_eq!(Config::parse(&m.to_string()), Ok(ours));
    }

    /// 読めない設定のファイルは、ないのと区別する（読めないまま全部を信頼しない）
    #[test]
    fn unreadable_config_is_an_error() {
        let d = std::env::temp_dir().join(format!("ltv-plugcfg-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("plugins.json");
        assert_eq!(Config::read(&p), Ok(Config::default()));
        std::fs::write(&p, [b'{', 0x83, 0x7e, b'}']).unwrap();
        assert!(Config::read(&p).is_err());
        write_file(&p, "5").unwrap();
        assert!(Config::read(&p).is_err());
        write_file(&p, "{}").unwrap();
        assert!(Config::read(&p).is_ok());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

//! 素材の読み込みのプラグイン（LTV の `LTV_KIND_MEDIA_IMPORT`、API 1.3 から）で、FFmpeg で読めない形式のファイルを
//! 読み込むときに変換する。
//!
//! - 読み込むファイルの拡張子が合うプラグインの `probe` の答え（`claim`）で決める: 「読む」ならそのまま変換、
//!   「値を聞く」（1.4）なら利用者にファイルごとの値・曲を選んでもらってから変換（画面は editor の `import_ask_dialog`）、
//!   「FFmpeg で読めなければ」（1.4）なら FFmpeg で開けないときだけ値を聞いて変換する
//! - 変換したものは**中間ファイル**にして素材にする: `%LOCALAPPDATA%\lemonteavideo\imported\<鍵>\<元の名前>.mkv`（音声だけなら `.mka`。
//!   曲の一覧から選んだものは `<曲の名前>.mka`。PNG を 1 つだけ映像として add_file したもの（静止画）は `.png`）。1 曲 = 1 素材。鍵は元のファイルの中身（大きさ・先頭と末尾の 1 MiB）・
//!   プラグインの ID と版・プラグインの設定の値・ファイルごとの値・曲から作るので、同じものは作り直さない
//! - 中間ファイルの中身: プラグインが解いた映像（RGBA → FFV1）・音声（float の WAV のまま）と、プラグインが指した
//!   FFmpeg で読めるファイルの流れ（`add_file`。PSS の MPEG-2 の映像など）を、ffmpeg.exe で 1 つにまとめる（`-c copy`）
//! - 中間ファイルの隣の `<中間ファイル>.ltvimport.json` に、元のファイル・プラグイン・値・曲を残す（`origin`。作り直しに使う）
//! - FFmpeg のライブラリには依存しない（ffmpeg.exe を呼ぶだけ）

use crate::ltv::{DETAIL_EXTENSIONS, ImportItem, ImportSink, ImportSource, Progress};
use crate::ltv_abi::{LTV_IMPORT_AUDIO, LTV_IMPORT_VIDEO, LTV_PROBE_ASK, LTV_PROBE_FALLBACK, LTV_PROBE_YES};
use crate::{Format, Kind, PluginInfo, Result, song};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// 中間ファイルの隣に置く、元のファイルの記録の拡張子
pub const ORIGIN_EXT: &str = "ltvimport.json";

/// 中間ファイルの置き場所
pub fn cache_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("lemonteavideo").join("imported"))
}

/// プラグインの読む拡張子（小文字。"*" はすべて）
pub fn extensions_of(p: &PluginInfo) -> Vec<String> {
    p.details
        .iter()
        .find(|(k, _)| k == DETAIL_EXTENSIONS)
        .map(|(_, v)| v.split([';', ',', ' ']).map(|s| s.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

/// 使える素材の読み込みのプラグイン（有効なもの。名前の順）
pub fn importers() -> Vec<PluginInfo> {
    crate::registry::catalog().loadable(Kind::MediaImport).into_iter().filter(|p| p.format == Format::Ltv).collect()
}

/// 素材の読み込みのプラグインが読む拡張子の一覧（ファイルを選ぶ画面に足す。"*" は除く）
pub fn all_extensions() -> Vec<String> {
    let mut v: Vec<String> = importers().iter().flat_map(extensions_of).filter(|e| e != "*").collect();
    // 音声編集の作曲プロジェクト（内蔵。`song`）
    v.push(song::EXT.into());
    v.sort();
    v.dedup();
    v
}

fn ext_matches(p: &PluginInfo, file: &Path) -> bool {
    let e = file.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    extensions_of(p).iter().any(|x| x == "*" || *x == e)
}

fn local_id(id: &str) -> &str {
    id.split_once(':').map(|x| x.1).unwrap_or(id)
}

/// プラグインの答え（`probe`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// 読む（値は聞かない）
    Yes,
    /// 読む。ファイルごとの値・曲を利用者に聞く
    Ask,
    /// FFmpeg で読めないときだけ、値を聞いて読む
    Fallback,
}

/// ファイル `file` を読むプラグインと答え。「読む」「値を聞く」のプラグインを先に（名前の順）、なければ「FFmpeg で読めなければ」の
/// プラグイン。どれもなければ None（ふつうに FFmpeg で読む）
pub fn claim(file: &Path) -> Option<(PluginInfo, Claim)> {
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvproj")) || is_converted(file) {
        return None;
    }
    if song::is_song(file) {
        return Some((song::importer(), Claim::Yes));
    }
    let mut fallback = None;
    for p in importers().into_iter().filter(|p| ext_matches(p, file)) {
        let id = local_id(&p.id).to_string();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::ltv::probe_import(&p.path, &id, file))).unwrap_or(0);
        match r {
            LTV_PROBE_YES => return Some((p, Claim::Yes)),
            LTV_PROBE_ASK => return Some((p, Claim::Ask)),
            LTV_PROBE_FALLBACK if fallback.is_none() => fallback = Some(p),
            _ => {}
        }
    }
    fallback.map(|p| (p, Claim::Fallback))
}

/// ファイル `file` を（FFmpeg より先に）読むプラグイン（「読む」「値を聞く」のもの）
pub fn importer_for(file: &Path) -> Option<PluginInfo> {
    claim(file).filter(|(_, c)| *c != Claim::Fallback).map(|(p, _)| p)
}

/// ファイルごとの値（利用者が読み込むときに決めるもの。`PluginInfo::file_params`）
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct FileValues {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub text: BTreeMap<String, String>,
}

/// プラグインの既定のファイルごとの値
pub fn default_values(p: &PluginInfo) -> FileValues {
    let mut v = FileValues::default();
    for f in &p.file_params {
        if f.kind.is_text() {
            v.text.insert(f.key.clone(), f.default_text.clone());
        } else {
            v.params.insert(f.key.clone(), f.default);
        }
    }
    v
}

fn values_key(p: &PluginInfo) -> String {
    format!("{}#file", p.id)
}

/// 前に使ったファイルごとの値（なければ既定。プラグインの設定 `plugins.json` に残す）
pub fn last_values(p: &PluginInfo) -> FileValues {
    let mut v = default_values(p);
    if let Some(s) = crate::registry::catalog().config.settings.get(&values_key(p)) {
        for (k, x) in &s.params {
            if v.params.contains_key(k) {
                v.params.insert(k.clone(), *x);
            }
        }
        for (k, x) in &s.text {
            if v.text.contains_key(k) {
                v.text.insert(k.clone(), x.clone());
            }
        }
    }
    v
}

/// 使ったファイルごとの値を残す（次に聞くときの初めの値）
pub fn remember_values(p: &PluginInfo, v: &FileValues) {
    let mut c = crate::registry::catalog().config;
    let mut e = lemonteavideo_core::PluginEffect::new(values_key(p), p.name.clone());
    e.params = v.params.clone();
    e.text = v.text.clone();
    c.settings.insert(values_key(p), e);
    crate::registry::set_config(c);
}

/// 曲の一覧（一覧のないプラグイン・ファイルは空）
pub fn list_items(p: &PluginInfo, file: &Path, v: &FileValues) -> Result<Vec<ImportItem>> {
    let id = local_id(&p.id).to_string();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::ltv::list_import_items(&p.path, &id, file, &v.params, &v.text))).unwrap_or_else(|_| Err(tr!("プラグインの処理でエラーが起きました (panic)").into()))
}

/// プラグインに曲の一覧があるか
pub fn has_items(p: &PluginInfo) -> bool {
    p.details.iter().any(|(k, _)| k == crate::ltv::DETAIL_ITEMS)
}

/// 変換の頼み: ファイル・プラグイン・ファイルごとの値・曲（空ならファイル全体を 1 つの素材に）
#[derive(Clone, Debug)]
pub struct Request {
    pub file: PathBuf,
    pub plugin: PluginInfo,
    pub values: FileValues,
    pub items: Vec<ImportItem>,
}

impl Request {
    /// 利用者に聞かずに変換するときの頼み: 前に使った値（なければ既定）と、曲の一覧のすべて
    pub fn unattended(file: &Path, p: &PluginInfo) -> Result<Request> {
        let values = last_values(p);
        let items = if has_items(p) { list_items(p, file, &values)? } else { Vec::new() };
        Ok(Request { file: file.to_path_buf(), plugin: p.clone(), values, items })
    }
}

/// 変換の結果: 中間ファイル（曲ごと）と、変換できなかった曲の理由
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    pub files: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// 頼みどおりに変換し、中間ファイルの場所（曲ごと）を返す。曲の一覧から選んだものは、変換できない曲があってもほかの曲を続ける
/// （どれも変換できなければエラー）
pub fn run_request(r: &Request, ffmpeg: &Path, progress: &mut dyn Progress) -> Result<Done> {
    let dir = cache_dir().ok_or(tr!("中間ファイルの置き場所 (LOCALAPPDATA) が分かりません"))?;
    run_request_in(&dir, r, ffmpeg, progress)
}

/// `run_request` の置き場所 `dir` を決めたもの（試験）
pub fn run_request_in(dir: &Path, r: &Request, ffmpeg: &Path, progress: &mut dyn Progress) -> Result<Done> {
    if r.items.is_empty() {
        return Ok(Done { files: vec![convert_one(dir, &r.file, &r.plugin, &r.values, None, ffmpeg, progress)?], errors: Vec::new() });
    }
    let mut d = Done::default();
    for (k, it) in r.items.iter().enumerate() {
        progress.report(-1.0, &format!("{} ({} / {})", it.name, k + 1, r.items.len()));
        if progress.cancelled() {
            return Err(tr!("止めました").into());
        }
        match convert_one(dir, &r.file, &r.plugin, &r.values, Some(it), ffmpeg, progress) {
            Ok(p) => d.files.push(p),
            Err(e) if e.ends_with(tr!("止めました")) => return Err(e),
            Err(e) => d.errors.push(e),
        }
    }
    if d.files.is_empty() {
        return Err(d.errors.join(" / "));
    }
    Ok(d)
}

/// 中間ファイルの記録
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Origin {
    /// 元のファイル
    pub original: String,
    /// 使ったプラグインの ID（`ltv:...`）・名前・版
    pub plugin: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default)]
    pub plugin_version: String,
    /// ファイルごとの値（1.4）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<FileValues>,
    /// 曲の一覧から選んだ曲（1.4）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ImportItem>,
}

fn origin_path(converted: &Path) -> PathBuf {
    let mut s = converted.as_os_str().to_os_string();
    s.push(".");
    s.push(ORIGIN_EXT);
    PathBuf::from(s)
}

/// 中間ファイルの元のファイルと、使ったプラグイン（中間ファイルでなければ None）
pub fn origin(converted: &Path) -> Option<Origin> {
    serde_json::from_str(&std::fs::read_to_string(origin_path(converted)).ok()?).ok()
}

/// 素材の読み込みのプラグインで作った中間ファイルか
pub fn is_converted(file: &Path) -> bool {
    origin_path(file).is_file()
}

/// 進み具合を受け取らない
pub struct NoProgress;

impl Progress for NoProgress {
    fn report(&mut self, _fraction: f64, _message: &str) {}
    fn cancelled(&self) -> bool {
        false
    }
    fn add_output(&mut self, _path: &Path) {}
}

/// 読み込むファイルを、素材として使うファイル（曲ごと）にする（利用者に聞かない: コマンドライン版・MCP・自己テスト）。
/// プラグインで読むものは中間ファイルを作って（作ってあればそのまま）その場所を、プラグインで読まないものは `file` をそのまま返す。
/// 値を聞くプラグインは前に使った値（なければ既定）と曲の一覧のすべてで変換する。「FFmpeg で読めなければ」のプラグインは
/// `ffmpeg_reads(file)` が false のときだけ使う。`ffmpeg` は中間ファイルをまとめる ffmpeg.exe
pub fn prepare(file: &Path, ffmpeg: &Path, ffmpeg_reads: &dyn Fn(&Path) -> bool) -> Result<Done> {
    prepare_with(file, ffmpeg, ffmpeg_reads, None, &mut NoProgress)
}

/// `prepare` の、ファイルごとの値 `values`（None なら前に使った値）と進み具合を渡すもの
pub fn prepare_with(file: &Path, ffmpeg: &Path, ffmpeg_reads: &dyn Fn(&Path) -> bool, values: Option<&FileValues>, progress: &mut dyn Progress) -> Result<Done> {
    let plain = || Ok(Done { files: vec![file.to_path_buf()], errors: Vec::new() });
    let Some((p, c)) = claim(file) else { return plain() };
    if c == Claim::Fallback && ffmpeg_reads(file) {
        return plain();
    }
    let mut r = Request::unattended(file, &p)?;
    if let Some(v) = values {
        // 渡された値で上書き（ない項目は前に使った値）
        r.values.params.extend(v.params.iter().map(|(k, x)| (k.clone(), *x)));
        r.values.text.extend(v.text.iter().map(|(k, x)| (k.clone(), x.clone())));
        if has_items(&p) {
            r.items = list_items(&p, file, &r.values)?;
        }
    }
    run_request(&r, ffmpeg, progress)
}

/// 素材 `m` の代わりに使うと決めたファイル `file` を、素材として使うファイルにする（`prepare`。プラグインで読む形式は中間ファイル）。
/// 曲が何本もあるものは、前の中間ファイルと同じ名前の曲
pub fn prepare_for(m: &lemonteavideo_core::Media, file: &Path, ffmpeg: &Path, ffmpeg_reads: &dyn Fn(&Path) -> bool) -> Result<PathBuf> {
    prepare_for_with(m, file, ffmpeg, ffmpeg_reads, &mut NoProgress)
}

/// `prepare_for` で、`file` を変換することになりそうか（時間がかかるので、画面では別のスレッドで）
pub fn converts(file: &Path, ffmpeg_reads: &dyn Fn(&Path) -> bool) -> bool {
    claim(file).is_some_and(|(_, c)| c != Claim::Fallback || !ffmpeg_reads(file))
}

/// `prepare_for` の、進み具合を知らせて途中で止められるもの
pub fn prepare_for_with(m: &lemonteavideo_core::Media, file: &Path, ffmpeg: &Path, ffmpeg_reads: &dyn Fn(&Path) -> bool, progress: &mut dyn Progress) -> Result<PathBuf> {
    // 前に読み込んだときの記録があれば、同じプラグイン・ファイルごとの値・曲で（最後に使った値で変換すると、中身が違うことがある）
    let rec: Option<Origin> = m.extra.get(lemonteavideo_core::io::IMPORTED_FROM).and_then(|v| serde_json::from_value(v.clone()).ok());
    if let Some(o) = rec.filter(|_| !is_converted(file)) {
        let plugin = plugin_of(&o.plugin).filter(|p| p.kind == Kind::MediaImport && ext_matches(p, file));
        if let (Some(p), Some(dir)) = (plugin, cache_dir()) {
            return convert_one(&dir, file, &p, &o.values.unwrap_or_default(), o.item.as_ref(), ffmpeg, progress);
        }
    }
    let files = prepare_with(file, ffmpeg, ffmpeg_reads, None, progress)?.files;
    let name = Path::new(&m.path).file_name();
    let at = files.iter().position(|f| f.file_name() == name).unwrap_or(0);
    files.into_iter().nth(at).ok_or_else(|| tf!("{} を読めません: {e}", file.display(), e = tr!("見つかりません")))
}

/// 記録にある ID のプラグイン（内蔵のものも）
fn plugin_of(id: &str) -> Option<PluginInfo> {
    if id == song::ID { Some(song::importer()) } else { crate::registry::loadable(id).ok() }
}

/// 作曲プロジェクトの、今の中間ファイルの鍵
pub(crate) fn song_key(file: &Path) -> Option<String> {
    let p = song::importer();
    let setting = crate::registry::catalog().config.setting(&p.id);
    cache_key(&std::path::absolute(file).ok()?, &p, &setting, &FileValues::default(), None).ok()
}

/// 中間ファイルの鍵（元のファイルの中身・プラグインの ID と版・設定の値・ファイルごとの値・曲）
fn cache_key(file: &Path, p: &PluginInfo, setting: &lemonteavideo_core::PluginEffect, values: &FileValues, item: Option<&ImportItem>) -> Result<String> {
    let fp = lemonteavideo_core::io::fingerprint(file).map_err(|e| tf!("{} を読めません: {e}", file.display()))?;
    let mut h: u64 = 0xcbf29ce484222325;
    let mut s = format!("{}|{}|{}|{}|{}|{}", fp.size, fp.sample_hash, p.id, p.version, serde_json::to_string(&setting.params).unwrap_or_default(), serde_json::to_string(&setting.text).unwrap_or_default());
    // 値も曲もないときは 1.3 と同じ鍵（前に作った中間ファイルを使い続ける）
    if *values != FileValues::default() || item.is_some() {
        s += &format!("|{}|{}", serde_json::to_string(values).unwrap_or_default(), item.map(|i| i.id.as_str()).unwrap_or(""));
    }
    if p.id == song::ID {
        s += &song::depends(file);
    }
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Ok(format!("{h:016x}"))
}

/// ファイルの名前に使えない文字を置き換える
fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let t = t.trim().trim_end_matches('.').to_string();
    if t.is_empty() { "item".into() } else { t.chars().take(120).collect() }
}

/// プラグイン `p` で `file` を変換して、中間ファイルの場所を返す（値を聞かないプラグイン。前に使った値で）
pub fn convert(file: &Path, p: &PluginInfo, ffmpeg: &Path, progress: &mut dyn Progress) -> Result<PathBuf> {
    let dir = cache_dir().ok_or(tr!("中間ファイルの置き場所 (LOCALAPPDATA) が分かりません"))?;
    convert_in(&dir, file, p, ffmpeg, progress)
}

/// `convert` の置き場所 `dir` を決めたもの（試験）
pub fn convert_in(dir: &Path, file: &Path, p: &PluginInfo, ffmpeg: &Path, progress: &mut dyn Progress) -> Result<PathBuf> {
    convert_one(dir, file, p, &last_values(p), None, ffmpeg, progress)
}

/// 1 つ（ファイル全体か、曲 1 つ）を変換して、中間ファイルの場所を返す（作ってあれば作り直さない）
pub fn convert_one(dir: &Path, file: &Path, p: &PluginInfo, values: &FileValues, item: Option<&ImportItem>, ffmpeg: &Path, progress: &mut dyn Progress) -> Result<PathBuf> {
    let file = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    let setting = crate::registry::catalog().config.setting(&p.id);
    let key = cache_key(&file, p, &setting, values, item)?;
    let name = match item {
        Some(i) => safe_name(&i.name),
        None => file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "imported".into()),
    };
    // 鍵はフォルダの名前にして、ファイルの名前は元の名前（曲の名前）+ .mkv / .mka にする（素材の一覧に出る名前を読みやすく）
    let dir = dir.join(&key);
    for ext in ["mkv", "mka", "png", "wv", "wav"] {
        let c = dir.join(format!("{name}.{ext}"));
        if c.is_file() && is_converted(&c) {
            return Ok(c);
        }
    }
    static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    std::fs::create_dir_all(&dir).map_err(|e| tf!("{} を作れません: {e}", dir.display()))?;
    let work = dir.join(format!("work-{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&work).map_err(|e| tf!("{} を作れません: {e}", work.display()))?;
    let r = (|| {
        if p.id == song::ID {
            let ext = song::output_ext(&file);
            let tmp = work.join(format!("out.{ext}"));
            song::render(&file, &tmp, progress).map_err(|e| format!("{} ({}): {e}", p.name, name))?;
            let out = dir.join(format!("{name}.{ext}"));
            std::fs::rename(&tmp, &out).map_err(|e| tf!("{} を置けません: {e}", out.display()))?;
            let o = serde_json::json!({"original": file, "plugin": p.id, "plugin_name": p.name, "plugin_version": p.version, "key": key});
            let _ = std::fs::write(origin_path(&out), serde_json::to_string_pretty(&o).unwrap_or_default());
            return Ok(out);
        }
        let mut b = Builder::new(&work, ffmpeg);
        let src = ImportSource { file: &file, work_dir: &work, ffmpeg: ffmpeg.is_file().then_some(ffmpeg), file_values: &values.params, file_text: &values.text, item: item.map(|i| i.id.as_str()) };
        let id = local_id(&p.id).to_string();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::ltv::run_import(&p.path, &id, &src, &setting.params, &setting.text, &mut b, progress)))
            .unwrap_or_else(|_| Err(tr!("プラグインの処理でエラーが起きました (panic)").into()));
        run.map_err(|e| format!("{} ({}): {e}", p.name, name))?;
        progress.report(-1.0, tr!("まとめています"));
        // 静止画 (PNG を 1 つだけ add_file で渡したもの) は、まとめずに .png の中間ファイルにする (動画にしない)
        let (out, tmp) = if let Some(png) = b.still_image() {
            (dir.join(format!("{name}.png")), png)
        } else {
            let ext = if b.has_video() { "mkv" } else { "mka" };
            let tmp = work.join(format!("out.{ext}"));
            b.finish(&tmp).map_err(|e| format!("{} ({}): {e}", p.name, name))?;
            (dir.join(format!("{name}.{ext}")), tmp)
        };
        // 一時フォルダの中のものだけ動かす (プラグインが外のファイルを渡したときは写す)
        let moved = tmp.starts_with(&work) && std::fs::rename(&tmp, &out).is_ok();
        if !moved {
            std::fs::copy(&tmp, &out).map_err(|e| tf!("{} を置けません: {e}", out.display()))?;
        }
        let o = Origin {
            original: file.to_string_lossy().into_owned(),
            plugin: p.id.clone(),
            plugin_name: p.name.clone(),
            plugin_version: p.version.clone(),
            values: (*values != FileValues::default()).then(|| values.clone()),
            item: item.cloned(),
        };
        let _ = std::fs::write(origin_path(&out), serde_json::to_string_pretty(&o).unwrap_or_default());
        Ok(out)
    })();
    let _ = std::fs::remove_dir_all(&work);
    r
}

#[cfg(windows)]
pub(crate) fn no_window(c: &mut Command) {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
pub(crate) fn no_window(_c: &mut Command) {}

/// 解いた音声を float の WAV に書く（大きさは最後に書き直す）
struct WavOut {
    f: std::io::BufWriter<std::fs::File>,
    channels: u32,
    rate: u32,
    bytes: u64,
}

impl WavOut {
    fn create(path: &Path, rate: u32, channels: u32) -> Result<WavOut> {
        let f = std::fs::File::create(path).map_err(|e| tf!("{} を作れません: {e}", path.display()))?;
        let mut w = WavOut { f: std::io::BufWriter::new(f), channels, rate, bytes: 0 };
        w.header().map_err(|e| e.to_string())?;
        Ok(w)
    }

    fn header(&mut self) -> std::io::Result<()> {
        let data = self.bytes.min(u32::MAX as u64 - 64) as u32;
        let block = self.channels * 4;
        let mut h = Vec::with_capacity(58);
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&(50 + data).to_le_bytes());
        h.extend_from_slice(b"WAVEfmt ");
        h.extend_from_slice(&18u32.to_le_bytes());
        h.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
        h.extend_from_slice(&(self.channels as u16).to_le_bytes());
        h.extend_from_slice(&self.rate.to_le_bytes());
        h.extend_from_slice(&(self.rate * block).to_le_bytes());
        h.extend_from_slice(&(block as u16).to_le_bytes());
        h.extend_from_slice(&32u16.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(b"fact");
        h.extend_from_slice(&4u32.to_le_bytes());
        h.extend_from_slice(&((data / block.max(1)) as u32).to_le_bytes());
        h.extend_from_slice(b"data");
        h.extend_from_slice(&data.to_le_bytes());
        self.f.write_all(&h)
    }

    fn write(&mut self, s: &[f32]) -> Result<()> {
        if self.bytes + s.len() as u64 * 4 > u32::MAX as u64 - 1024 {
            return Err(tr!("音声が長すぎます (4 GB を超える)").into());
        }
        let mut b = Vec::with_capacity(s.len() * 4);
        for v in s {
            b.extend_from_slice(&(if v.is_finite() { *v } else { 0.0 }).to_le_bytes());
        }
        self.f.write_all(&b).map_err(|e| e.to_string())?;
        self.bytes += b.len() as u64;
        Ok(())
    }

    fn close(mut self) -> Result<()> {
        self.f.flush().map_err(|e| e.to_string())?;
        self.f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        self.header().map_err(|e| e.to_string())?;
        self.f.flush().map_err(|e| e.to_string())
    }
}

/// 解いた映像を ffmpeg.exe で FFV1 にする
struct VideoOut {
    child: Child,
    path: PathBuf,
    frame_bytes: usize,
    frames: u64,
}

impl VideoOut {
    fn close(mut self) -> Result<()> {
        drop(self.child.stdin.take());
        let out = self.child.wait_with_output().map_err(|e| e.to_string())?;
        if !out.status.success() || !self.path.is_file() {
            return Err(tf!("映像をまとめられませんでした: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        if self.frames == 0 {
            return Err(tr!("映像のフレームが 1 枚もありません").into());
        }
        Ok(())
    }
}

/// 変換の結果を受け取って中間ファイルにする（`ImportSink` のホストの側）
pub struct Builder {
    work: PathBuf,
    ffmpeg: PathBuf,
    audio: Option<WavOut>,
    video: Option<VideoOut>,
    files: Vec<(PathBuf, u32, f64)>,
}

impl Builder {
    pub fn new(work: &Path, ffmpeg: &Path) -> Builder {
        Builder { work: work.to_path_buf(), ffmpeg: ffmpeg.to_path_buf(), audio: None, video: None, files: Vec::new() }
    }

    fn video_count(&self) -> usize {
        self.video.is_some() as usize + self.files.iter().filter(|f| f.1 & LTV_IMPORT_VIDEO != 0).count()
    }

    fn audio_count(&self) -> usize {
        self.audio.is_some() as usize + self.files.iter().filter(|f| f.1 & LTV_IMPORT_AUDIO != 0).count()
    }

    pub fn has_video(&self) -> bool {
        self.video_count() > 0
    }

    /// 静止画だけか: 解いた映像・音声がなく、add_file で映像の PNG を 1 つだけ渡した
    pub fn still_image(&self) -> Option<PathBuf> {
        match self.files.as_slice() {
            [(f, s, _)] if self.video.is_none() && self.audio.is_none() && *s == LTV_IMPORT_VIDEO && f.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) => Some(f.clone()),
            _ => None,
        }
    }

    fn ffmpeg_ok(&self) -> Result<()> {
        if self.ffmpeg.as_os_str().is_empty() {
            return Err(tr!("ffmpeg.exe が見つかりません (中間ファイルをまとめるのに使う)").into());
        }
        Ok(())
    }

    /// 中間ファイル `out` を作る
    pub fn finish(mut self, out: &Path) -> Result<()> {
        let mut inputs: Vec<(PathBuf, u32, f64)> = Vec::new();
        if let Some(v) = self.video.take() {
            let p = v.path.clone();
            v.close()?;
            inputs.push((p, LTV_IMPORT_VIDEO, 0.0));
        }
        if let Some(a) = self.audio.take() {
            a.close()?;
            inputs.push((self.work.join("audio.wav"), LTV_IMPORT_AUDIO, 0.0));
        }
        inputs.append(&mut self.files);
        if inputs.is_empty() {
            return Err(tr!("プラグインが映像も音声も渡しませんでした").into());
        }
        self.ffmpeg_ok()?;
        // まずはそのまま写す。MKV に入らないものは、失わずに作り直す: 音声 (左右が分かれた PCM など) は float の PCM、
        // 映像 (圧縮していない RGB の AVI など) は FFV1
        let has = |kind: u32| inputs.iter().any(|i| i.1 & kind != 0);
        let mut errors = Vec::new();
        for (ffv1, pcm) in [(false, false), (false, true), (true, false), (true, true)] {
            if (ffv1 && !has(LTV_IMPORT_VIDEO)) || (pcm && !has(LTV_IMPORT_AUDIO)) {
                continue;
            }
            match self.mux(&inputs, out, ffv1, pcm) {
                Ok(()) => return Ok(()),
                Err(e) if !errors.contains(&e) => errors.push(e),
                Err(_) => {}
            }
        }
        Err(errors.join(" / "))
    }

    fn mux(&self, inputs: &[(PathBuf, u32, f64)], out: &Path, ffv1: bool, pcm: bool) -> Result<()> {
        let mut c = Command::new(&self.ffmpeg);
        c.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
        for (p, _, off) in inputs {
            c.args(["-fflags", "+genpts"]);
            if *off != 0.0 {
                c.args(["-itsoffset", &format!("{off:.6}")]);
            }
            c.arg("-i").arg(p);
        }
        for (i, (_, s, _)) in inputs.iter().enumerate() {
            if s & LTV_IMPORT_VIDEO != 0 {
                c.args(["-map", &format!("{i}:v:0")]);
            }
            if s & LTV_IMPORT_AUDIO != 0 {
                c.args(["-map", &format!("{i}:a:0")]);
            }
        }
        c.args(["-c", "copy"]);
        if ffv1 {
            c.args(["-c:v", "ffv1", "-level", "3"]);
        }
        if pcm {
            c.args(["-c:a", "pcm_f32le"]);
        }
        c.args(["-map_metadata", "-1", "-map_chapters", "-1"]).arg(out);
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        no_window(&mut c);
        let o = c.output().map_err(|e| tf!("ffmpeg.exe を起動できません ({}): {e}", self.ffmpeg.display()))?;
        if !o.status.success() || !out.is_file() {
            return Err(tf!("中間ファイルをまとめられませんでした: {}", String::from_utf8_lossy(&o.stderr).trim()));
        }
        Ok(())
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        // 途中で止めたとき、映像の ffmpeg.exe を残さない（自分で起動したものだけを止める）
        if let Some(v) = self.video.as_mut() {
            drop(v.child.stdin.take());
            let _ = v.child.kill();
            let _ = v.child.wait();
        }
    }
}

impl ImportSink for Builder {
    fn audio_begin(&mut self, sample_rate: u32, channels: u32) -> Result<()> {
        if self.audio_count() > 0 {
            return Err(tr!("音声は 1 本だけ渡せます").into());
        }
        self.audio = Some(WavOut::create(&self.work.join("audio.wav"), sample_rate, channels)?);
        Ok(())
    }

    fn audio_write(&mut self, interleaved: &[f32]) -> Result<()> {
        self.audio.as_mut().ok_or(tr!("audio_begin の前に audio_write が呼ばれました"))?.write(interleaved)
    }

    fn video_begin(&mut self, width: u32, height: u32, rate: (u32, u32), sar: (u32, u32)) -> Result<()> {
        if self.video_count() > 0 {
            return Err(tr!("映像は 1 本だけ渡せます").into());
        }
        self.ffmpeg_ok()?;
        let path = self.work.join("video.mkv");
        let mut c = Command::new(&self.ffmpeg);
        c.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{width}x{height}"), "-framerate", &format!("{}/{}", rate.0, rate.1), "-i", "-"])
            .args(["-vf", &format!("setsar={}/{}", sar.0, sar.1), "-c:v", "ffv1", "-level", "3", "-pix_fmt", "bgra"])
            .arg(&path);
        c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        no_window(&mut c);
        let child = c.spawn().map_err(|e| tf!("ffmpeg.exe を起動できません ({}): {e}", self.ffmpeg.display()))?;
        self.video = Some(VideoOut { child, path, frame_bytes: width as usize * height as usize * 4, frames: 0 });
        Ok(())
    }

    fn video_write(&mut self, rgba: &[u8]) -> Result<()> {
        let v = self.video.as_mut().ok_or(tr!("video_begin の前に video_write が呼ばれました"))?;
        if rgba.len() != v.frame_bytes {
            return Err(tr!("映像のフレームの大きさが合いません").into());
        }
        let stdin = v.child.stdin.as_mut().ok_or(tr!("映像の ffmpeg.exe が終わっています"))?;
        stdin.write_all(rgba).map_err(|e| tf!("映像を ffmpeg.exe に渡せません: {e}"))?;
        v.frames += 1;
        Ok(())
    }

    fn add_file(&mut self, file: &Path, streams: u32, offset: f64) -> Result<()> {
        if !file.is_file() {
            return Err(tf!("{} がありません", file.display()));
        }
        if streams & LTV_IMPORT_VIDEO != 0 && self.video_count() > 0 {
            return Err(tr!("映像は 1 本だけ渡せます").into());
        }
        if streams & LTV_IMPORT_AUDIO != 0 && self.audio_count() > 0 {
            return Err(tr!("音声は 1 本だけ渡せます").into());
        }
        self.files.push((file.to_path_buf(), streams & (LTV_IMPORT_VIDEO | LTV_IMPORT_AUDIO), offset));
        Ok(())
    }
}

/// 中間ファイルがない素材（別の PC で開いた・中間ファイルを消した）を、元のファイルから作り直す（プロジェクトを開いたとき）。
/// 元のファイルの場所は `io::resolve_media_paths` で解決したもの。作り直せた素材は場所（と大きさの記録）を新しい中間ファイルにする。
/// 戻り値は利用者に知らせる文（作り直した・作り直せなかった）
pub fn restore_missing(p: &mut lemonteavideo_core::Project, ffmpeg: &Path) -> Vec<String> {
    restore_missing_with(p, ffmpeg, &mut NoProgress, &mut |_, _, _| {})
}

/// 作り直す素材の数（`restore_missing`）
pub fn missing_count(p: &lemonteavideo_core::Project) -> usize {
    p.media.iter().filter(|m| !Path::new(&m.path).exists() && lemonteavideo_core::io::imported_original(m).is_some()).count()
}

/// `restore_missing` の、進み具合を知らせて途中で止められるもの。`each` は 1 つ始めるごとに（何個目か, 全部の数, 名前）
pub fn restore_missing_with(p: &mut lemonteavideo_core::Project, ffmpeg: &Path, progress: &mut dyn Progress, each: &mut dyn FnMut(usize, usize, &str)) -> Vec<String> {
    // 作り直すものがなければ、置き場所を調べない
    if missing_count(p) == 0 {
        return Vec::new();
    }
    match cache_dir() {
        Some(d) => restore_missing_in(&d, p, ffmpeg, progress, each),
        None => vec![tr!("中間ファイルの置き場所 (LOCALAPPDATA) が分かりません").into()],
    }
}

/// `restore_missing` の置き場所 `dir` を決めたもの（試験）
pub fn restore_missing_in(dir: &Path, p: &mut lemonteavideo_core::Project, ffmpeg: &Path, progress: &mut dyn Progress, each: &mut dyn FnMut(usize, usize, &str)) -> Vec<String> {
    let mut notes = Vec::new();
    let (count, mut done) = (missing_count(p), 0);
    for m in &mut p.media {
        if Path::new(&m.path).exists() {
            continue;
        }
        let Some(orig) = lemonteavideo_core::io::imported_original(m) else { continue };
        let mut name = orig.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if progress.cancelled() {
            notes.push(tf!("{name}: 中止したので作り直していません (開き直すと作り直します)"));
            continue;
        }
        each(done, count, &name);
        done += 1;
        if !orig.is_file() {
            notes.push(tf!("{name}: 中間ファイルも元のファイルもありません"));
            continue;
        }
        // 記録 (`imported_from`) にある、使ったプラグイン・ファイルごとの値・曲で作り直す
        let rec: Option<Origin> = m.extra.get(lemonteavideo_core::io::IMPORTED_FROM).and_then(|v| serde_json::from_value(v.clone()).ok());
        let pl = rec.as_ref().and_then(|o| plugin_of(&o.plugin)).filter(|p| p.kind == Kind::MediaImport).or_else(|| importer_for(&orig));
        let values = rec.as_ref().and_then(|o| o.values.clone()).unwrap_or_default();
        let item = rec.as_ref().and_then(|o| o.item.clone());
        if let Some(i) = &item {
            name = format!("{name} ({})", i.name);
        }
        match pl {
            None => notes.push(tf!("{name}: 読み込むプラグインがこの PC にないか、無効です (作り直せません)")),
            Some(pl) => match convert_one(dir, &orig, &pl, &values, item.as_ref(), ffmpeg, progress) {
                Ok(out) => {
                    m.path = out.to_string_lossy().into_owned();
                    m.relative_path = None;
                    m.home_path = None;
                    m.fingerprint = lemonteavideo_core::io::fingerprint(&out).ok();
                    notes.push(tf!("{name}: 中間ファイルを作り直しました ({})", pl.name));
                }
                Err(e) => notes.push(tf!("{name}: 作り直せません: {e}")),
            },
        }
    }
    notes
}

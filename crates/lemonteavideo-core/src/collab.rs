//! 協力者とのやり取り: 「協力者に渡す」と「協力依頼者に返す」で、ZIP・フォルダに入れるものを組み立てる。
//!
//! - **協力者に渡す** (`handover`): プロジェクト・プロキシのある素材はプロキシ (`Proxies/`)・
//!   プロキシのない素材は素材そのもの (`Media/`)。動画素材の本体も `Media/` に入れられる (ZIP でもフォルダでも)。
//!   色補正で使っている LUT（.cube。キーフレームのものも）は `LUTs/`。
//!   渡すプロジェクトには、入っていた素材・プラグイン・フォントの記録 (`Project::collaboration`) を付ける。
//! - **協力依頼者に返す** (`give_back`): プロジェクトと、受け取った側で足した素材 (`Added/`。プロキシは `Added/Proxies/`、LUT は `Added/LUTs/`)。
//!   足したプラグイン・フォントがあれば、その一覧を書いたテキスト (`NOTE_NAME`) を同封する。
//! - どちらも、AI が作った LTV プラグインで使っているもの (返すときは足したもの) は、DLL・説明・ソースコードを `Plugins/<名前>/` に入れる
//!   (`Bundle::add_plugin_files`。入れるものを選ぶのは画面の側 (プラグインのクレートを使う)。ソースコードのないものは入れない)。
//!   受け取った側は開いたときに信頼するかを聞かれ、信頼したものだけを使う
//! - どちらも、選んだ自作のトランジション (`.ltvtrans`)・文字の出し方と消し方 (`.ltvtext`) を `Transitions/` に入れられる (`Bundle::add_transitions`)。プロジェクトで使っているものは
//!   プロジェクトの中にあるので、入れなくても渡る。受け取った側では、開いたプロジェクトの隣の `Transitions/` のものが、エフェクトの一覧に出る
//!
//! 中の並べ方は、プロジェクトが一番上で、素材はその下のフォルダ。プロジェクトの相対パスをそこに向けるので、
//! 展開したフォルダ (またはコピーしたフォルダ) でそのまま開ける。絶対パスは元の PC のまま残すので、
//! 協力者が保存したプロジェクトを元の PC で開くと、渡した素材は元の場所 (`home_path`) に戻る (`io::resolve_media_paths`)。

use crate::copy::{Source, Writer};
use crate::project::{Collaboration, Project};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// 足したプラグイン・フォントのメモのファイル名
pub const NOTE_NAME: &str = nt!("追加したプラグインとフォント.txt");

/// 入れるファイルの種類（画面で数と大きさを分けて出す）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// プロキシ
    Proxy,
    /// 素材そのもの（プロキシのない素材、または動画素材の本体）
    Media,
    /// 受け取った側で足した素材（とそのプロキシ・LUT）
    Added,
    /// 色補正の LUT（.cube）
    Lut,
    /// AI が作った LTV プラグイン（DLL・説明・ソースコード。`Plugins/`）
    Plugin,
    /// 自作のトランジション・文字の出し方と消し方（`Transitions/`）
    Transition,
}

/// AI が作った LTV プラグインを入れるフォルダ
pub const PLUGIN_DIR: &str = "Plugins";
/// 自作のトランジション・文字の出し方と消し方を入れるフォルダ
pub const TRANSITION_DIR: &str = "Transitions";

#[derive(Debug, Clone)]
pub struct BundleFile {
    pub src: PathBuf,
    /// ZIP・フォルダの中の場所（`/` 区切り）
    pub rel: String,
    pub size: u64,
    pub kind: FileKind,
    /// 書き込み先と同じ HDD にある（`Bundle::mark_same_hdd`）。読むのと書くのを同時にせず、交互にする（`crate::copy`）
    pub same_hdd: bool,
}

/// ZIP・フォルダに入れるもの
#[derive(Debug, Clone)]
pub struct Bundle {
    pub files: Vec<BundleFile>,
    /// 入れるプロジェクト（`io::to_string` でそのまま書く。`io::save` は相対パスを作り直すので使わない）
    pub project: Project,
    /// 一緒に入れるテキスト: (中の場所, 中身)
    pub notes: Vec<(String, String)>,
    /// 入れられなかった素材（ファイルが見つからない）
    pub skipped: Vec<String>,
    /// 足したプラグイン: (ID, 名前)（返すときだけ）
    pub added_plugins: Vec<(String, String)>,
    /// 足したフォント（返すときだけ）
    pub added_fonts: Vec<String>,
    /// 入れた AI が作ったプラグインの名前
    pub ai_plugins: Vec<String>,
    /// 入れなかった AI が作ったプラグイン（理由。ソースコードがないなど）
    pub refused_plugins: Vec<String>,
    /// プロキシが今の映像の設定と合わないので、代わりに素材そのものを入れた数（渡すときだけ）
    pub stale_proxies: usize,
}

impl Bundle {
    /// 入れるファイルの大きさの合計（プロジェクトとメモを除く）
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// 書き込み先と同じ HDD にある元のファイルに印を付ける（`same` で調べる。作り始める前に呼ぶ）
    pub fn mark_same_hdd(&mut self, same: &dyn Fn(&Path) -> bool) {
        for f in &mut self.files {
            f.same_hdd = same(&f.src);
        }
    }

    /// 種類ごとの (数, 大きさ)
    pub fn count(&self, kind: FileKind) -> (usize, u64) {
        self.files.iter().filter(|f| f.kind == kind).fold((0, 0), |(n, s), f| (n + 1, s + f.size))
    }

    /// AI が作ったプラグイン `name` のファイル（(元の場所, `Plugins/` の中の場所)）を入れる。読めないファイルがあれば入れずに Err
    pub fn add_plugin_files(&mut self, name: &str, files: Vec<(PathBuf, String)>) -> Result<(), String> {
        let mut add = Vec::new();
        for (src, rel) in files {
            let size = std::fs::metadata(&src).ok().filter(|m| m.is_file()).map(|m| m.len()).ok_or_else(|| tf!("{name}: {} を読めません", src.display()))?;
            add.push(BundleFile { src, rel: format!("{PLUGIN_DIR}/{rel}"), size, kind: FileKind::Plugin, same_hdd: false });
        }
        self.files.extend(add);
        self.ai_plugins.push(name.to_string());
        Ok(())
    }

    /// 自作のトランジション・文字の出し方と消し方のファイルを入れる（前に入れたものと入れ替える。なくなったファイルは飛ばす）
    pub fn add_transitions(&mut self, files: &[PathBuf]) {
        self.files.retain(|f| f.kind != FileKind::Transition);
        let mut pl = Placer::default();
        for f in files {
            pl.place(f, TRANSITION_DIR, FileKind::Transition);
        }
        self.files.extend(pl.files);
    }
}

/// 同じ名前が重ならないように、中の場所を決めながらファイルを並べる
#[derive(Default)]
struct Placer {
    files: Vec<BundleFile>,
    used: HashSet<String>,
}

impl Placer {
    fn place(&mut self, src: &Path, dir: &str, kind: FileKind) -> Option<String> {
        let size = std::fs::metadata(src).ok().filter(|m| m.is_file())?.len();
        let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
        let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let mut k = 1;
        let rel = loop {
            let name = if k == 1 { format!("{dir}/{stem}{ext}") } else { format!("{dir}/{stem}_{k}{ext}") };
            if self.used.insert(name.to_lowercase()) {
                break name;
            }
            k += 1;
        };
        self.files.push(BundleFile { src: src.to_path_buf(), rel: rel.clone(), size, kind, same_hdd: false });
        Some(rel)
    }
}

impl Placer {
    /// 素材のプロキシを入れる。アルファマットのファイルがあれば、隣に同じ規則の名前で入れる（`io::alpha_matte_path`）
    fn place_proxy(&mut self, px: &crate::project::ProxyRef, dir: &str, kind: FileKind) -> Option<String> {
        let rel = self.place(Path::new(&px.path), dir, kind)?;
        if px.alpha == Some(crate::project::ProxyAlpha::Matte) {
            let src = crate::io::alpha_matte_path(Path::new(&px.path));
            if let Some(size) = std::fs::metadata(&src).ok().filter(|m| m.is_file()).map(|m| m.len()) {
                let rel = crate::io::alpha_matte_path(Path::new(&rel)).to_string_lossy().replace('\\', "/");
                self.used.insert(rel.to_lowercase());
                self.files.push(BundleFile { src, rel, size, kind, same_hdd: false });
            }
        }
        Some(rel)
    }
}

fn exists(p: &str) -> bool {
    Path::new(p).is_file()
}

/// 協力者に渡すものを組み立てる。
/// - プロキシのある素材: プロキシを `Proxies/` に入れる。`include_originals` なら動画素材の本体も `Media/` に入れる
/// - プロキシのない素材（音声・画像など）: 素材そのものを `Media/` に入れる（大きさの上限はない）。プロキシはあっても、
///   今の映像の設定（クロップなど）と合わないもの（`Media::proxy_ready`）も同じ（渡しても、違う絵になる）
/// - このプロジェクトも別の人から受け取ったものなら、その記録も持たせる（`Collaboration::received`）
pub fn handover(p: &Project, include_originals: bool) -> Bundle {
    let mut q = p.clone();
    let mut pl = Placer::default();
    let mut skipped = Vec::new();
    let mut stale_proxies = 0;
    let received = p.collaboration.as_ref().map(|rec| {
        let homes = |of: fn(&crate::project::Media) -> Option<&String>| p.media.iter().filter_map(|m| Some((m.id.clone(), of(m)?.clone()))).collect();
        Box::new(crate::project::Received {
            record: rec.clone(),
            media: homes(|m| m.home_path.as_ref()),
            proxies: homes(|m| m.proxy.as_ref()?.home_path.as_ref()),
            luts: p.lut_files.iter().filter_map(|l| Some((l.path.clone(), l.home_path.clone()?))).collect(),
        })
    });
    // 前の置き場所 (プロジェクトを移す前の `home_path`) は渡さない。今ある場所が、協力者の PC で「元の場所」として記録される
    for m in &mut q.media {
        if exists(&m.path) {
            m.home_path = None;
        }
        if let Some(px) = m.proxy.as_mut().filter(|px| exists(&px.path)) {
            px.home_path = None;
        }
    }
    for m in &mut q.media {
        // 元のファイルがこの PC にもなければ、ここで見えている絵と同じになるように、前の設定のプロキシも入れる
        let ready = m.proxy_ready(exists) || !exists(&m.path);
        let proxy = m.proxy.as_mut().filter(|px| exists(&px.path));
        stale_proxies += (proxy.is_some() && !ready) as usize;
        if let Some(px) = proxy.filter(|_| ready) {
            px.relative_path = pl.place_proxy(px, "Proxies", FileKind::Proxy);
            // 本体を入れないときは相対パスを消す。協力者の PC でたまたま元の相対パスに何かあっても拾わないように
            m.relative_path = if include_originals { pl.place(Path::new(&m.path), "Media", FileKind::Media) } else { None };
            // 入れるはずの本体が見つからなければ知らせる
            if include_originals && m.relative_path.is_none() {
                skipped.push(m.path.clone());
            }
            continue;
        }
        match pl.place(Path::new(&m.path), "Media", FileKind::Media) {
            Some(rel) => m.relative_path = Some(rel),
            None => skipped.push(m.path.clone()),
        }
    }
    // LUT: 使っているものを `LUTs/` に入れ、相対パスをそこへ向ける（絶対パスは元の PC のまま）
    let mut luts = Vec::new();
    q.lut_files = p
        .lut_paths()
        .into_iter()
        .map(|path| {
            let rel = pl.place(Path::new(&path), "LUTs", FileKind::Lut);
            match rel {
                Some(_) => luts.push(path.clone()),
                None => skipped.push(path.clone()),
            }
            let home = p.lut_files.iter().find(|l| l.path == path).and_then(|l| l.home_path.clone()).filter(|_| !exists(&path));
            crate::color::LutLocation { relative_path: rel, home_path: home, path }
        })
        .collect();
    q.collaboration = Some(Collaboration {
        media: p.media.iter().map(|m| m.id.clone()).collect(),
        plugins: used_plugins(p).into_keys().collect(),
        fonts: used_fonts(p).into_iter().collect(),
        luts,
        received,
    });
    Bundle { files: pl.files, project: q, notes: Vec::new(), skipped, added_plugins: Vec::new(), added_fonts: Vec::new(), ai_plugins: Vec::new(), refused_plugins: Vec::new(), stale_proxies }
}

/// 受け取った素材を別のファイルに差し替えた印（素材の `extra`。返すものには入れない）
pub const REPLACED: &str = "replaced";

/// 協力依頼者に返すものを組み立てる。渡されたときの記録がないプロジェクトはエラー。
/// - 渡された素材: 入れない（別のファイルに差し替えたものは、足した素材と同じ）。相対パスは消す（協力者の PC での場所なので。元の PC では `home_path` で元の場所に戻る）
/// - 足した素材: 素材そのものを `Added/`、プロキシがあれば `Added/Proxies/` に入れる
/// - 足したプラグイン・フォント: 一覧を `NOTE_NAME` に書く
pub fn give_back(p: &Project) -> Result<Bundle, String> {
    let rec = p.collaboration.clone().ok_or_else(|| tr!("協力依頼者から受け取ったプロジェクトではありません (「協力者に渡す」で作ったものを開いてください)").to_string())?;
    let handed: HashSet<&str> = rec.media.iter().map(|s| s.as_str()).collect();
    let mut q = p.clone();
    let mut pl = Placer::default();
    let mut skipped = Vec::new();
    for m in &mut q.media {
        // 渡された素材でも、別のファイルに差し替えたものは、足した素材と同じに入れる
        let replaced = m.extra.shift_remove(REPLACED).is_some();
        // 受け取った人も別の人から受け取っていた素材なら、その人に返すときにも入れるように、印を残す
        if replaced && rec.received.as_ref().is_some_and(|r| r.record.media.contains(&m.id)) {
            m.extra.insert(REPLACED.into(), Value::Bool(true));
        }
        if handed.contains(m.id.as_str()) && !replaced {
            if m.home_path.is_some() {
                m.relative_path = None;
            }
            if let Some(px) = m.proxy.as_mut().filter(|px| px.home_path.is_some()) {
                px.relative_path = None;
            }
            continue;
        }
        match pl.place(Path::new(&m.path), "Added", FileKind::Added) {
            Some(rel) => m.relative_path = Some(rel),
            None => skipped.push(m.path.clone()),
        }
        if let Some(px) = m.proxy.as_mut().filter(|px| exists(&px.path)) {
            px.relative_path = pl.place_proxy(px, "Added/Proxies", FileKind::Added);
        }
    }
    // LUT: 渡された LUT（元の場所が渡した記録にあるもの）は入れず、相対パスを消す。足した LUT は `Added/LUTs/` に入れる
    let handed_luts: HashSet<&str> = rec.luts.iter().map(|s| s.as_str()).collect();
    q.lut_files = p
        .lut_paths()
        .into_iter()
        .map(|path| {
            let home = p.lut_files.iter().find(|l| l.path == path).and_then(|l| l.home_path.clone());
            let handed = handed_luts.contains(path.as_str()) || home.as_deref().is_some_and(|h| handed_luts.contains(h));
            let rel = if handed {
                None
            } else {
                let r = pl.place(Path::new(&path), "Added/LUTs", FileKind::Added);
                if r.is_none() {
                    skipped.push(path.clone());
                }
                r
            };
            crate::color::LutLocation { relative_path: rel, home_path: home, path }
        })
        .collect();
    let had_plugins: HashSet<&str> = rec.plugins.iter().map(|s| s.as_str()).collect();
    let had_fonts: HashSet<&str> = rec.fonts.iter().map(|s| s.as_str()).collect();
    let added_plugins: Vec<(String, String)> = used_plugins(p).into_iter().filter(|(id, _)| !had_plugins.contains(id.as_str())).collect();
    let added_fonts: Vec<String> = used_fonts(p).into_iter().filter(|f| !had_fonts.contains(f.as_str())).collect();
    let mut notes = Vec::new();
    if !added_plugins.is_empty() || !added_fonts.is_empty() {
        notes.push((lemonteavideo_i18n::flat(lemonteavideo_i18n::tr(NOTE_NAME)).into_owned(), note_text(&added_plugins, &added_fonts)));
    }
    Ok(Bundle { files: pl.files, project: q, notes, skipped, added_plugins, added_fonts, ai_plugins: Vec::new(), refused_plugins: Vec::new(), stale_proxies: 0 })
}

/// 足したプラグイン・フォントのメモ（メモ帳で読めるように CRLF）
pub fn note_text(plugins: &[(String, String)], fonts: &[String]) -> String {
    let mut s = String::from(tr!("協力者が追加したプラグインとフォント\r\nこのプロジェクトを開く PC にも入れてください。\r\n"));
    if !plugins.is_empty() {
        s += tr!("\r\n[プラグイン]\r\n");
        for (id, name) in plugins {
            s += &if name.is_empty() { format!("- {id}\r\n") } else { format!("- {name} ({id})\r\n") };
        }
    }
    if !fonts.is_empty() {
        s += tr!("\r\n[フォント]\r\n");
        for f in fonts {
            s += &format!("- {f}\r\n");
        }
    }
    lemonteavideo_i18n::flat(&s).into_owned()
}

/// プロジェクトで使っている外部プラグイン: ID → 名前。
/// 素材・クリップ・トラック・タイムラインのどこに付いていても数えるように、JSON にして `*_plugins` の配列を探す
pub fn used_plugins(p: &Project) -> BTreeMap<String, String> {
    fn walk(v: &Value, out: &mut BTreeMap<String, String>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    if k.ends_with("_plugins") {
                        for e in x.as_array().into_iter().flatten() {
                            if let Some(id) = e.get("id").and_then(|i| i.as_str()) {
                                let name = e.get("name").and_then(|n| n.as_str()).unwrap_or_default();
                                let slot = out.entry(id.to_string()).or_default();
                                if slot.is_empty() {
                                    *slot = name.to_string();
                                }
                            }
                        }
                    }
                    walk(x, out);
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = BTreeMap::new();
    if let Ok(v) = serde_json::to_value(p) {
        walk(&v, &mut out);
    }
    out
}

/// プロジェクトで使っているフォント（文字のスタイルの `font`。空 = 既定は数えない）
pub fn used_fonts(p: &Project) -> BTreeSet<String> {
    fn walk(v: &Value, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    match x {
                        Value::String(s) if k == "font" && !s.is_empty() => {
                            out.insert(s.clone());
                        }
                        _ => walk(x, out),
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    if let Ok(v) = serde_json::to_value(p) {
        walk(&v, &mut out);
    }
    out
}

/// 作りかけの印（`write_folder` が作っている間だけ置く）。中身はコピーし終えたファイルの一覧
const COPYING_NAME: &str = ".ltv_copying";

/// 空のフォルダにコピーする（プロジェクトは `project_name` で一番上に置く）。
/// ほかのファイルがあるフォルダは断る（同じ名前の素材・プロジェクトを置き換えてしまう）。途中でやめたコピーの続き
/// （`COPYING_NAME` がある）だけは受け付け、前にコピーし終えた、元が変わっていないファイルは飛ばす
pub fn write_folder(b: &Bundle, project_name: &str, dir: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
    // 入れる素材がないとき (足した素材のない返却など) もフォルダを作る
    let io_err = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    let mark = dir.join(COPYING_NAME);
    let finished: BTreeSet<String> = match std::fs::read_to_string(&mark) {
        Ok(s) => s.lines().map(str::to_string).collect(),
        Err(_) => {
            // OS が自動で作るものは数えない (USB メモリーの一番上など)
            let own = ["desktop.ini", "thumbs.db", "system volume information", "$recycle.bin", ".ds_store", ".spotlight-v100", ".trashes", ".fseventsd", ".temporaryitems", ".documentrevisions-v100", ".apdisk", ".volumeicon.icns", ".directory", "lost+found"];
            let other = std::fs::read_dir(dir).map_err(|e| io_err(dir, e))?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| !own.contains(&n.to_lowercase().as_str()) && !n.starts_with(".Trash-") && !n.starts_with("._"));
            if let Some(n) = other {
                return Err(tf!("フォルダが空ではありません ({n} など): {}。同じ名前のファイルを置き換えないように、空のフォルダを選んでください", dir.display()));
            }
            BTreeSet::new()
        }
    };
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&mark).map_err(|e| io_err(&mark, e))?;
    let mut w = Writer::new(b.files.iter().filter(|f| f.same_hdd).map(|f| f.size).max()).map_err(|e| io_err(dir, e))?;
    for f in &b.files {
        // コピーし終えた印: 置き場所・元のファイル・大きさ・更新日時
        let stamp = std::fs::metadata(&f.src).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        let line = format!("{}\t{}\t{}\t{stamp}", f.rel, f.src.display(), f.size);
        let dst = dir.join(&f.rel);
        let err = |e: std::io::Error| format!("{}: {e}", f.src.display());
        if finished.contains(&line) && std::fs::metadata(&dst).is_ok_and(|m| m.len() == f.size) {
            if !progress(f.size) {
                return Err(tr!("キャンセルしました").into());
            }
            continue;
        }
        if let Some(d) = dst.parent() {
            std::fs::create_dir_all(d).map_err(err)?;
        }
        let tmp = dst.with_extension("copying");
        let r = (|| {
            let mut src = Source::open(&f.src)?;
            w.open(&tmp, f.same_hdd)?;
            w.copy(&mut src, &mut |_| {}, progress)?;
            w.finish(progress)?;
            // 途中で切れたものを、できたことにしない
            if std::fs::metadata(&tmp)?.len() != src.size()? {
                return Err(std::io::Error::other(tr!("途中までしか写せませんでした")));
            }
            std::fs::rename(&tmp, &dst)
        })();
        if let Err(e) = r {
            w.close();
            let _ = std::fs::remove_file(&tmp);
            return Err(if e.kind() == std::io::ErrorKind::Interrupted { tr!("キャンセルしました").into() } else { err(e) });
        }
        std::io::Write::write_all(&mut log, format!("{line}\n").as_bytes()).map_err(|e| io_err(&mark, e))?;
    }
    drop(log);
    let proj = dir.join(project_name);
    std::fs::write(&proj, crate::io::to_string(&b.project)).map_err(|e| format!("{}: {e}", proj.display()))?;
    for (rel, text) in &b.notes {
        let p = dir.join(rel);
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::remove_file(&mark).map_err(|e| io_err(&mark, e))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 無圧縮 (stored) の ZIP
// ---------------------------------------------------------------------------

/// ZIP の書き手。圧縮はしない (stored)。4 GB 以上のファイル・場所は ZIP64 にする。名前は UTF-8 (フラグ 11)
struct ZipOut<'a> {
    out: Writer,
    pos: u64,
    progress: &'a mut dyn FnMut(u64) -> bool,
    /// (名前, CRC, 大きさ, ローカルヘッダーの場所)
    entries: Vec<(Vec<u8>, u32, u64, u64)>,
    /// MS-DOS の形式の (日付, 時刻)
    dos: (u16, u16),
}

const U32_MAX: u64 = 0xFFFF_FFFF;

impl ZipOut<'_> {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.out.put(b, 0, self.progress)?;
        self.pos += b.len() as u64;
        Ok(())
    }

    /// 文字のファイルを 1 つ入れる
    fn add_text(&mut self, name: &str, text: &str) -> std::io::Result<()> {
        let at = self.header(name, text.len() as u64)?;
        self.put(text.as_bytes())?;
        self.end(name, crc32fast::hash(text.as_bytes()), text.len() as u64, at)
    }

    /// ファイルを 1 つ入れる
    fn add_file(&mut self, name: &str, src: &mut Source) -> std::io::Result<()> {
        let size = src.size()?;
        let at = self.header(name, size)?;
        let mut crc = crc32fast::Hasher::new();
        let n = self.out.copy(src, &mut |b| crc.update(b), self.progress)?;
        self.pos += n;
        if n != size {
            return Err(std::io::Error::other(tf!("{name}: 読んでいる間にファイルの大きさが変わりました")));
        }
        self.end(name, crc.finalize(), size, at)
    }

    /// ローカルヘッダーを書く（CRC は `end` で）。書いた場所を返す
    fn header(&mut self, name: &str, size: u64) -> std::io::Result<u64> {
        let offset = self.pos;
        let zip64 = size >= U32_MAX;
        let mut h = Vec::with_capacity(30 + name.len() + 20);
        h.extend(0x0403_4b50u32.to_le_bytes());
        h.extend((if zip64 { 45u16 } else { 20 }).to_le_bytes());
        h.extend(0x0800u16.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(self.dos.1.to_le_bytes());
        h.extend(self.dos.0.to_le_bytes());
        h.extend(0u32.to_le_bytes()); // CRC (あとで書く)
        let small = if zip64 { U32_MAX as u32 } else { size as u32 };
        h.extend(small.to_le_bytes());
        h.extend(small.to_le_bytes());
        h.extend((name.len() as u16).to_le_bytes());
        h.extend((if zip64 { 20u16 } else { 0 }).to_le_bytes());
        h.extend(name.as_bytes());
        if zip64 {
            h.extend(1u16.to_le_bytes());
            h.extend(16u16.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend(size.to_le_bytes());
        }
        self.put(&h)?;
        Ok(offset)
    }

    /// 中身を書き終えたファイルの CRC をヘッダー（`offset` にある）に入れる
    fn end(&mut self, name: &str, crc: u32, size: u64, offset: u64) -> std::io::Result<()> {
        self.out.patch(offset + 14, &crc.to_le_bytes())?;
        self.entries.push((name.as_bytes().to_vec(), crc, size, offset));
        Ok(())
    }

    /// 中央ディレクトリと終わりの記録を書いて、ディスクまで書き終える
    fn finish(mut self) -> std::io::Result<()> {
        let cd_off = self.pos;
        let entries = std::mem::take(&mut self.entries);
        for (name, crc, size, offset) in &entries {
            let mut extra = Vec::new();
            if *size >= U32_MAX {
                extra.extend(size.to_le_bytes());
                extra.extend(size.to_le_bytes());
            }
            if *offset >= U32_MAX {
                extra.extend(offset.to_le_bytes());
            }
            let zip64 = !extra.is_empty();
            let mut h = Vec::with_capacity(46 + name.len() + 4 + extra.len());
            h.extend(0x0201_4b50u32.to_le_bytes());
            h.extend(45u16.to_le_bytes());
            h.extend((if zip64 { 45u16 } else { 20 }).to_le_bytes());
            h.extend(0x0800u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(self.dos.1.to_le_bytes());
            h.extend(self.dos.0.to_le_bytes());
            h.extend(crc.to_le_bytes());
            let small = (*size).min(U32_MAX) as u32;
            h.extend(small.to_le_bytes());
            h.extend(small.to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend((if zip64 { 4 + extra.len() as u16 } else { 0 }).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // コメント
            h.extend(0u16.to_le_bytes()); // ディスク
            h.extend(0u16.to_le_bytes()); // 内部属性
            h.extend(0u32.to_le_bytes()); // 外部属性
            h.extend(((*offset).min(U32_MAX) as u32).to_le_bytes());
            h.extend(name);
            if zip64 {
                h.extend(1u16.to_le_bytes());
                h.extend((extra.len() as u16).to_le_bytes());
                h.extend(&extra);
            }
            self.put(&h)?;
        }
        let cd_size = self.pos - cd_off;
        let n = entries.len() as u64;
        if n >= 0xFFFF || cd_off >= U32_MAX || cd_size >= U32_MAX {
            let z64 = self.pos;
            let mut h = Vec::new();
            h.extend(0x0606_4b50u32.to_le_bytes());
            h.extend(44u64.to_le_bytes());
            h.extend(45u16.to_le_bytes());
            h.extend(45u16.to_le_bytes());
            h.extend(0u32.to_le_bytes());
            h.extend(0u32.to_le_bytes());
            h.extend(n.to_le_bytes());
            h.extend(n.to_le_bytes());
            h.extend(cd_size.to_le_bytes());
            h.extend(cd_off.to_le_bytes());
            h.extend(0x0706_4b50u32.to_le_bytes());
            h.extend(0u32.to_le_bytes());
            h.extend(z64.to_le_bytes());
            h.extend(1u32.to_le_bytes());
            self.put(&h)?;
        }
        let mut h = Vec::new();
        h.extend(0x0605_4b50u32.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend(0u16.to_le_bytes());
        h.extend((n.min(0xFFFF) as u16).to_le_bytes());
        h.extend((n.min(0xFFFF) as u16).to_le_bytes());
        h.extend((cd_size.min(U32_MAX) as u32).to_le_bytes());
        h.extend((cd_off.min(U32_MAX) as u32).to_le_bytes());
        h.extend(0u16.to_le_bytes());
        self.put(&h)?;
        self.out.finish(self.progress)
    }
}

/// 今の日時を MS-DOS の形式の (日付, 時刻) に（ZIP の中のファイルの日時。年は 1980〜2107）
pub fn dos_time(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> (u16, u16) {
    let y = year.clamp(1980, 2107) - 1980;
    ((y << 9) | ((month as u16) << 5) | day as u16, ((hour as u16) << 11) | ((minute as u16) << 5) | (second as u16 / 2))
}

/// 無圧縮 (stored) の ZIP に書く。プロジェクトとメモが一番上、素材はその下のフォルダ（`Bundle::files` の場所）。
/// `dos` は中のファイルの日時（`dos_time`）。書き終わるまでは `.zip.part` に書き、終わったら名前を変える。
/// キャンセル・失敗したときは作りかけを消す。
///
/// 返すのは、できた ZIP の場所。同じ名前の ZIP をほかのソフトが開いていて置き換えられないときは、書き始める前に断る。
/// 書いている間に開かれたときは、「名前 (2).zip」のように空いている名前で残す（大きなものを作り直さなくて済むように）
pub fn write_zip(b: &Bundle, project_name: &str, path: &Path, dos: (u16, u16), progress: &mut dyn FnMut(u64) -> bool) -> Result<PathBuf, String> {
    crate::io::replaceable(path).map_err(|e| tf!("{} を置き換えられません。ほかのソフトで開いていれば閉じるか、別の名前にしてください ({e})", path.display()))?;
    let part = path.with_extension("zip.part");
    let mut cancelled = false;
    // 元の多くが同じ HDD にあれば、読むのと書くのを交互にする
    let near: u64 = b.files.iter().filter(|f| f.same_hdd).map(|f| f.size).sum();
    let turns = near * 2 > b.total_size();
    let r = (|| -> Result<(), String> {
        let mut fail = |at: &Path, e: std::io::Error| {
            cancelled = e.kind() == std::io::ErrorKind::Interrupted;
            format!("{}: {e}", at.display())
        };
        let mut out = Writer::new(turns.then_some(b.total_size() + (1 << 20))).map_err(|e| fail(&part, e))?;
        out.open(&part, turns).map_err(|e| fail(&part, e))?;
        let mut z = ZipOut { out, pos: 0, progress, entries: Vec::new(), dos };
        z.add_text(project_name, &crate::io::to_string(&b.project)).map_err(|e| fail(&part, e))?;
        for (rel, t) in &b.notes {
            z.add_text(rel, t).map_err(|e| fail(&part, e))?;
        }
        for f in &b.files {
            Source::open(&f.src).and_then(|mut r| z.add_file(&f.rel, &mut r)).map_err(|e| fail(&f.src, e))?;
        }
        z.finish().map_err(|e| fail(&part, e))
    })();
    match r {
        Ok(()) => {
            let e = match std::fs::rename(&part, path) {
                Ok(()) => return Ok(path.to_path_buf()),
                Err(e) => e,
            };
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let other = (2..100).map(|k| path.with_file_name(format!("{stem} ({k}).zip"))).find(|q| !q.exists() && std::fs::rename(&part, q).is_ok());
            other.ok_or_else(|| {
                let _ = std::fs::remove_file(&part);
                format!("{}: {e}", path.display())
            })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(if cancelled { tr!("キャンセルしました").into() } else { e })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::{load, save};
    use crate::plugin::PluginEffect;
    use crate::project::{ClipSource, Media, ProxyOrigin, ProxyRef, SequenceSettings, TextStyle};

    fn s(p: PathBuf) -> String {
        p.to_string_lossy().into_owned()
    }

    fn media(id: &str, path: PathBuf, proxy: Option<PathBuf>) -> Media {
        Media {
            id: id.into(),
            path: s(path),
            relative_path: None,
            home_path: None,
            fingerprint: None,
            info: None,
            proxy: proxy.map(|px| ProxyRef { path: s(px), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None }),
            folder: None,
            fx: None,
            vr: None,
            extra: Default::default(),
        }
    }

    fn timeline() -> crate::project::Sequence {
        crate::project::Sequence { id: "s1".into(), name: "x".into(), kind: crate::project::SequenceKind::Timeline, settings: SequenceSettings::default(), tracks: Vec::new(), legacy_angles: Vec::new(), markers: Vec::new(), extra: Default::default() }
    }

    fn root(name: &str) -> PathBuf {
        let r = std::env::temp_dir().join(format!("lemonteavideo-collab2-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        r
    }

    /// ほかのファイルがあるフォルダには書かない。途中でやめたコピーの続きはでき、終えたものは飛ばし、変わったものは写し直す
    #[test]
    fn folder_copy_never_replaces_files() {
        let root = root("nonempty");
        std::fs::create_dir_all(root.join("sfx")).unwrap();
        std::fs::write(root.join("sfx/a.wav"), b"new-a").unwrap();
        std::fs::write(root.join("sfx/b.wav"), b"new-b").unwrap();
        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(media("m1", root.join("sfx/a.wav"), None));
        p.media.push(media("m2", root.join("sfx/b.wav"), None));
        let work = root.join("work");
        std::fs::create_dir_all(work.join("Media")).unwrap();
        std::fs::write(work.join("Media/a.wav"), b"old-a").unwrap();
        std::fs::write(work.join("a.ltvproj"), b"mine").unwrap();
        let e = write_folder(&handover(&p, false), "a.ltvproj", &work, &mut |_| true).unwrap_err();
        assert!(e.contains("空ではありません"), "{e}");
        assert_eq!((std::fs::read(work.join("Media/a.wav")).unwrap(), std::fs::read(work.join("a.ltvproj")).unwrap()), (b"old-a".to_vec(), b"mine".to_vec()));

        // 2 つ目の途中でやめる → 続き
        let out = root.join("out");
        let mut n = 0;
        let stop = &mut |_| {
            n += 1;
            n < 2
        };
        assert!(write_folder(&handover(&p, false), "a.ltvproj", &out, stop).is_err());
        assert_eq!(std::fs::read(out.join("Media/a.wav")).unwrap(), b"new-a");
        std::fs::write(root.join("sfx/a.wav"), b"NEW-A").unwrap(); // 大きさが同じでも、元が変わったら写し直す
        let f = std::fs::File::options().write(true).open(root.join("sfx/a.wav")).unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
        drop(f);
        write_folder(&handover(&p, false), "a.ltvproj", &out, &mut |_| true).unwrap();
        assert_eq!(std::fs::read(out.join("Media/a.wav")).unwrap(), b"NEW-A");
        assert_eq!(std::fs::read(out.join("Media/b.wav")).unwrap(), b"new-b");
        assert!(!out.join(COPYING_NAME).exists() && out.join("a.ltvproj").is_file());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 透過付きの素材のプロキシは、アルファマットのファイルも隣に同じ規則の名前で渡す（名前が重なって番号が付いても組のまま）。
    /// マットのファイルがなければ、プロキシは使えないことにする
    #[test]
    fn proxy_matte_goes_with_the_proxy() {
        let root = root("matte");
        let mut p = Project::new("t", SequenceSettings::default());
        for d in ["a", "b"] {
            std::fs::create_dir_all(root.join(d).join("Proxies")).unwrap();
            for f in ["logo.mov", "Proxies/logo_Proxy.mkv", "Proxies/logo_Proxy.alpha.mkv"] {
                std::fs::write(root.join(d).join(f), b"xx").unwrap();
            }
            let mut m = media(d, root.join(d).join("logo.mov"), Some(root.join(d).join("Proxies/logo_Proxy.mkv")));
            m.proxy.as_mut().unwrap().alpha = Some(crate::project::ProxyAlpha::Matte);
            p.media.push(m);
        }
        let b = handover(&p, false);
        let rels: Vec<&str> = b.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["Proxies/logo_Proxy.mkv", "Proxies/logo_Proxy.alpha.mkv", "Proxies/logo_Proxy_2.mkv", "Proxies/logo_Proxy_2.alpha.mkv"]);
        let m = &p.media[0];
        assert!(m.proxy_ready(exists));
        std::fs::remove_file(root.join("a/Proxies/logo_Proxy.alpha.mkv")).unwrap();
        assert!(!m.proxy_ready(exists));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 渡すとき: プロキシのある動画はプロキシだけ、ほかは素材そのもの。名前が重なれば番号を付ける。本体を入れるときは Media/ に
    #[test]
    fn handover_contents() {
        let root = root("contents");
        std::fs::create_dir_all(root.join("a").join("Proxies")).unwrap();
        std::fs::create_dir_all(root.join("b").join("Proxies")).unwrap();
        for f in ["a/cam.mkv", "a/Proxies/cam_Proxy.mov", "b/cam.mkv", "b/Proxies/cam_Proxy.mov", "logo.png", "big.wav"] {
            std::fs::write(root.join(f), b"xx").unwrap();
        }
        let mut p = Project::new("t", SequenceSettings::default());
        for (i, d) in ["a", "b"].iter().enumerate() {
            let mut m = media(&format!("m{i}"), root.join(d).join("cam.mkv"), Some(root.join(d).join("Proxies").join("cam_Proxy.mov")));
            m.relative_path = Some("../x".into());
            p.media.push(m);
        }
        p.media.push(media("m8", root.join("logo.png"), None));
        p.media.push(media("m9", root.join("big.wav"), None));
        p.media.push(media("m10", root.join("gone.wav"), None));

        // プロジェクトを移す前の場所 (この PC の前の場所) は渡さない
        p.media[0].home_path = Some("X:\\old\\cam.mkv".into());
        p.media[0].proxy.as_mut().unwrap().home_path = Some("X:\\old\\cam_Proxy.mov".into());
        let b = handover(&p, false);
        let rels: Vec<&str> = b.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["Proxies/cam_Proxy.mov", "Proxies/cam_Proxy_2.mov", "Media/logo.png", "Media/big.wav"]);
        assert_eq!(b.project.media[1].proxy.as_ref().unwrap().relative_path.as_deref(), Some("Proxies/cam_Proxy_2.mov"));
        assert!(b.project.media[0].relative_path.is_none(), "本体を入れないときは相対パスを消す");
        assert_eq!(b.project.media[0].path, p.media[0].path, "絶対パスは元の PC のまま");
        assert!(b.project.media[0].home_path.is_none() && b.project.media[0].proxy.as_ref().unwrap().home_path.is_none());
        assert_eq!(b.skipped, [p.media[4].path.clone()]);
        assert_eq!(b.total_size(), 8);
        assert_eq!(b.count(FileKind::Proxy), (2, 4));
        let rec = b.project.collaboration.as_ref().unwrap();
        assert_eq!(rec.media, ["m0", "m1", "m8", "m9", "m10"]);

        let b = handover(&p, true);
        let rels: Vec<&str> = b.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["Proxies/cam_Proxy.mov", "Media/cam.mkv", "Proxies/cam_Proxy_2.mov", "Media/cam_2.mkv", "Media/logo.png", "Media/big.wav"]);
        assert_eq!(b.project.media[1].relative_path.as_deref(), Some("Media/cam_2.mkv"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 使っているプラグイン・フォントを、どこに付いていても数える
    #[test]
    fn finds_plugins_and_fonts() {
        let mut p = Project::new("t", SequenceSettings::default());
        p.settings.audio_plugins.push(PluginEffect::new("clap:a", "A"));
        let mut seq = timeline();
        let mut t = crate::project::Track::new("t1".into(), crate::project::TrackKind::Video, "V1");
        let mut style = TextStyle::default();
        style.font = "YuGothB.ttc".into();
        let mut c = crate::project::Clip::new("c1".into(), ClipSource::Text { text: "x".into(), style }, crate::Rational::ZERO, crate::Rational::ZERO, crate::Rational::new(1, 1));
        c.video_plugins.push(PluginEffect::new("ofx:b", "B"));
        t.clips.push(c);
        t.audio_plugins.push(PluginEffect::new("vst3:c", ""));
        seq.tracks.push(t);
        p.sequences.push(seq);
        let pl = used_plugins(&p);
        assert_eq!(pl.keys().map(|k| k.as_str()).collect::<Vec<_>>(), ["clap:a", "ofx:b", "vst3:c"]);
        assert_eq!(pl["ofx:b"], "B");
        assert_eq!(used_fonts(&p).into_iter().collect::<Vec<_>>(), ["YuGothB.ttc"]);
    }

    /// 渡す → 協力者が展開して開き、素材・プラグイン・フォントを足して保存 → 返す → 元の PC で展開して開く
    #[test]
    fn round_trip_through_folders() {
        let root = root("trip");
        let rec = root.join("main").join("rec");
        std::fs::create_dir_all(rec.join("Proxies")).unwrap();
        std::fs::write(rec.join("cam1.mkv"), b"orig").unwrap();
        std::fs::write(rec.join("Proxies").join("cam1_Proxy.mkv"), b"proxy").unwrap();
        std::fs::write(rec.join("bgm.wav"), b"wave").unwrap();
        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(media("m1", rec.join("cam1.mkv"), Some(rec.join("Proxies").join("cam1_Proxy.mkv"))));
        p.media.push(media("m2", rec.join("bgm.wav"), None));
        p.settings.audio_plugins.push(PluginEffect::new("clap:old", "Old"));
        let main_proj = root.join("main").join("proj").join("a.ltvproj");
        std::fs::create_dir_all(main_proj.parent().unwrap()).unwrap();
        save(&mut p, &main_proj).unwrap();

        // 渡す（展開したのと同じフォルダを作る）
        let out = root.join("handover");
        write_folder(&handover(&p, false), "a.ltvproj", &out, &mut |_| true).unwrap();
        assert!(out.join("Proxies").join("cam1_Proxy.mkv").is_file());
        assert!(out.join("Media").join("bgm.wav").is_file());
        assert!(!out.join("Media").join("cam1.mkv").exists());

        // 協力者の PC: 元の PC のファイルは見えない
        std::fs::rename(root.join("main"), root.join("main-hidden")).unwrap();
        let col = out.join("a.ltvproj");
        let (mut q, _) = load(&col).unwrap();
        assert!(Path::new(&q.media[0].proxy.as_ref().unwrap().path).starts_with(&out), "プロキシは展開したフォルダの中");
        assert!(Path::new(&q.media[1].path).starts_with(&out), "プロキシのない素材は展開したフォルダの中");
        assert_eq!(q.media[0].path, s(rec.join("cam1.mkv")), "元素材は見つからず、元の場所のまま");
        // 協力者が素材・プラグイン・フォントを足す
        let col_files = root.join("collab-files");
        std::fs::create_dir_all(col_files.join("Proxies")).unwrap();
        std::fs::write(col_files.join("se.wav"), b"se").unwrap();
        std::fs::write(col_files.join("bgm.wav"), b"other bgm").unwrap();
        std::fs::write(col_files.join("Proxies").join("se_Proxy.mkv"), b"sp").unwrap();
        q.media.push(media("m3", col_files.join("se.wav"), Some(col_files.join("Proxies").join("se_Proxy.mkv"))));
        q.media.push(media("m4", col_files.join("bgm.wav"), None));
        q.settings.audio_plugins.push(PluginEffect::new("clap:new", "New"));
        let mut seq = timeline();
        let mut t = crate::project::Track::new("t1".into(), crate::project::TrackKind::Video, "V1");
        let mut style = TextStyle::default();
        style.font = "Added.ttf".into();
        t.clips.push(crate::project::Clip::new("c1".into(), ClipSource::Text { text: "x".into(), style }, crate::Rational::ZERO, crate::Rational::ZERO, crate::Rational::new(1, 1)));
        seq.tracks.push(t);
        q.sequences.push(seq);
        save(&mut q, &col).unwrap();

        // 返す
        let (q, _) = load(&col).unwrap();
        let b = give_back(&q).unwrap();
        let rels: Vec<&str> = b.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rels, ["Added/se.wav", "Added/Proxies/se_Proxy.mkv", "Added/bgm.wav"]);
        assert_eq!(b.added_plugins, [("clap:new".to_string(), "New".to_string())]);
        assert_eq!(b.added_fonts, ["Added.ttf"]);
        assert_eq!(b.notes.len(), 1);
        assert!(b.notes[0].1.contains("New (clap:new)") && b.notes[0].1.contains("Added.ttf"));
        let back = root.join("returned");
        write_folder(&b, "a.ltvproj", &back, &mut |_| true).unwrap();
        assert!(back.join(NOTE_NAME).is_file());
        std::fs::remove_dir_all(&col_files).unwrap();

        // 元の PC: 返ってきたものを別の場所に展開して開く
        std::fs::rename(root.join("main-hidden"), root.join("main")).unwrap();
        let (r, _) = load(&back.join("a.ltvproj")).unwrap();
        assert_eq!(r.media[0].path, s(rec.join("cam1.mkv")), "渡した素材は元の場所に戻る");
        assert_eq!(r.media[0].proxy.as_ref().unwrap().path, s(rec.join("Proxies").join("cam1_Proxy.mkv")));
        assert_eq!(r.media[1].path, s(rec.join("bgm.wav")));
        assert!(Path::new(&r.media[2].path).starts_with(&back) && Path::new(&r.media[2].path).is_file(), "足した素材は返ってきたフォルダの中: {}", r.media[2].path);
        assert!(Path::new(&r.media[2].proxy.as_ref().unwrap().path).starts_with(&back));
        assert_eq!(std::fs::read(&r.media[3].path).unwrap(), b"other bgm", "同じ名前でも足した素材のほう");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 作った ZIP をほかの展開のしかた (.NET) でも開け、無圧縮で、展開したフォルダでそのまま開ける
    #[cfg(windows)]
    #[test]
    fn zip_extracts_elsewhere_and_opens() {
        let root = root("zip");
        let rec = root.join("rec");
        std::fs::create_dir_all(rec.join("Proxies")).unwrap();
        std::fs::write(rec.join("cam1.mkv"), b"orig").unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(rec.join("Proxies").join("cam1_Proxy.mkv"), &big).unwrap();
        std::fs::write(rec.join("音楽.wav"), b"wave").unwrap();
        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(media("m1", rec.join("cam1.mkv"), Some(rec.join("Proxies").join("cam1_Proxy.mkv"))));
        p.media.push(media("m2", rec.join("音楽.wav"), None));
        let b = handover(&p, false);
        let zp = root.join("渡す.zip");
        let mut n = 0;
        write_zip(&b, "テスト.ltvproj", &zp, dos_time(2026, 12, 17, 15, 4, 58), &mut |k| {
            n += k;
            true
        })
        .unwrap();
        assert_eq!(n, big.len() as u64 + 4);
        assert!(!root.join("渡す.zip.part").exists());
        let bytes = std::fs::read(&zp).unwrap();
        assert_eq!(&bytes[8..10], &[0, 0], "無圧縮");

        // キャンセルすると作りかけを残さない
        let zc = root.join("cancel.zip");
        assert!(write_zip(&b, "a.ltvproj", &zc, (0, 0), &mut |_| false).is_err());
        assert!(!zc.exists() && !root.join("cancel.zip.part").exists());

        let ex = root.join("展開");
        std::fs::create_dir_all(&ex).unwrap();
        // このソフトのものではない展開 (.NET。エクスプローラーと同じく UTF-8 の印を見る) で開けるか。tar.exe は、日本語でない Windows で日本語の名前を扱えない
        let ps = Path::new(&std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let st = std::process::Command::new(ps)
            .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference = 'Stop'; Add-Type -AssemblyName System.IO.Compression.FileSystem; [IO.Compression.ZipFile]::ExtractToDirectory($env:LTV_ZIP, $env:LTV_OUT)"])
            .env("LTV_ZIP", &zp)
            .env("LTV_OUT", &ex)
            .status()
            .unwrap();
        assert!(st.success());
        assert_eq!(std::fs::read(ex.join("Proxies").join("cam1_Proxy.mkv")).unwrap(), big);
        assert_eq!(std::fs::read(ex.join("Media").join("音楽.wav")).unwrap(), b"wave");
        // 元の PC のファイルが見えない状態で開く
        std::fs::rename(&rec, root.join("rec-hidden")).unwrap();
        let (q, _) = load(&ex.join("テスト.ltvproj")).unwrap();
        assert!(Path::new(&q.media[0].proxy.as_ref().unwrap().path).starts_with(&ex));
        assert!(Path::new(&q.media[1].path).starts_with(&ex));
        assert!(q.collaboration.is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 同じ HDD の中で写すとき（読むのと書くのを交互にする）も、できるものは 1 バイトも違わない。途中でやめると作りかけを残さない
    #[test]
    fn taking_turns_makes_the_same_files() {
        let root = root("turns");
        std::fs::create_dir_all(root.join("rec")).unwrap();
        let mut p = Project::new("t", SequenceSettings::default());
        for (k, n) in [10usize, 70_000, 0, 65_536, 300_001, 5].into_iter().enumerate() {
            let f = root.join("rec").join(format!("素材{k}.wav"));
            std::fs::write(&f, (0..n).map(|i| (i * (k + 7) % 251) as u8).collect::<Vec<u8>>()).unwrap();
            p.media.push(media(&format!("m{k}"), f, None));
        }
        let mut near = handover(&p, false);
        near.notes.push(("メモ.txt".into(), "メモ".into()));
        let far = near.clone();
        near.mark_same_hdd(&|_| true);
        assert!(near.files.iter().all(|f| f.same_hdd) && far.files.iter().all(|f| !f.same_hdd));
        let dos = dos_time(2026, 12, 25, 1, 2, 3);
        let make = |b: &Bundle, name: &str| {
            let (zip, dir) = (root.join(format!("{name}.zip")), root.join(name));
            for zipped in [true, false] {
                let mut n = 0;
                let mut count = |k| {
                    n += k;
                    true
                };
                if zipped { write_zip(b, "a.ltvproj", &zip, dos, &mut count).map(|_| ()) } else { write_folder(b, "a.ltvproj", &dir, &mut count) }.unwrap();
                assert_eq!(n, b.total_size(), "{name} {zipped}");
            }
            let files: Vec<Vec<u8>> = b.files.iter().map(|f| std::fs::read(dir.join(&f.rel)).unwrap()).collect();
            (std::fs::read(&zip).unwrap(), files)
        };
        let (a, b) = (make(&near, "near"), make(&far, "far"));
        assert!(a.0 == b.0, "ZIP が違う");
        assert!(a.1 == b.1 && a.1.iter().zip(&near.files).all(|(x, f)| *x == std::fs::read(&f.src).unwrap()));
        // 一部だけが同じ HDD でも同じものができる
        let mut some = far.clone();
        some.mark_same_hdd(&|f| f.ends_with("素材4.wav"));
        assert!(some.files.iter().filter(|f| f.same_hdd).count() == 1);
        assert!(make(&some, "some") == b);
        for k in [1, 4, 9] {
            let mut n = 0;
            let mut stop = |_| {
                n += 1;
                n < k
            };
            assert_eq!(write_zip(&near, "a.ltvproj", &root.join("stop.zip"), dos, &mut stop).unwrap_err(), tr!("キャンセルしました"));
            assert!(!root.join("stop.zip").exists() && !root.join("stop.zip.part").exists());
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 本体を入れた ZIP: 中は Proxies/ と Media/ (本体)。展開したフォルダで開くと本体もプロキシも中のものを使い、
    /// 記録 (collaboration) には渡した素材として残る。返すときは本体を入れず、元の PC では元の場所に戻る
    #[cfg(windows)]
    #[test]
    fn zip_with_originals_round_trip() {
        let root = root("zip-orig");
        let rec = root.join("rec");
        std::fs::create_dir_all(rec.join("Proxies")).unwrap();
        std::fs::write(rec.join("cam1.mkv"), b"original").unwrap();
        std::fs::write(rec.join("Proxies").join("cam1_Proxy.mkv"), b"proxy").unwrap();
        std::fs::write(rec.join("bgm.wav"), b"wave").unwrap();
        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(media("m1", rec.join("cam1.mkv"), Some(rec.join("Proxies").join("cam1_Proxy.mkv"))));
        p.media.push(media("m2", rec.join("bgm.wav"), None));
        let b = handover(&p, true);
        assert_eq!(b.files.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(), ["Proxies/cam1_Proxy.mkv", "Media/cam1.mkv", "Media/bgm.wav"]);
        assert_eq!(b.total_size(), 8 + 5 + 4, "予想サイズに本体も入る");
        assert_eq!(b.count(FileKind::Media), (2, 12));
        let zp = root.join("a.zip");
        write_zip(&b, "a.ltvproj", &zp, dos_time(2026, 12, 18, 0, 0, 0), &mut |_| true).unwrap();
        let ex = root.join("ex");
        std::fs::create_dir_all(&ex).unwrap();
        let tar = Path::new(&std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join("tar.exe");
        assert!(std::process::Command::new(&tar).arg("-xf").arg(&zp).arg("-C").arg(&ex).status().unwrap().success());
        assert_eq!(std::fs::read(ex.join("Media").join("cam1.mkv")).unwrap(), b"original");

        // 協力者の PC: 元の PC のファイルは見えない
        std::fs::rename(&rec, root.join("rec-hidden")).unwrap();
        let col = ex.join("a.ltvproj");
        let (mut q, _) = load(&col).unwrap();
        assert_eq!(q.media[0].path, s(ex.join("Media").join("cam1.mkv")), "本体は展開したフォルダの中");
        assert_eq!(q.media[0].proxy.as_ref().unwrap().path, s(ex.join("Proxies").join("cam1_Proxy.mkv")));
        assert_eq!(q.media[1].path, s(ex.join("Media").join("bgm.wav")));
        assert_eq!(q.collaboration.as_ref().unwrap().media, ["m1", "m2"]);
        save(&mut q, &col).unwrap();

        // 返す: 渡された素材 (本体も) は入れない
        let (q, _) = load(&col).unwrap();
        let back = give_back(&q).unwrap();
        assert!(back.files.is_empty(), "{:?}", back.files.iter().map(|f| &f.rel).collect::<Vec<_>>());
        let out = root.join("returned");
        write_folder(&back, "a.ltvproj", &out, &mut |_| true).unwrap();

        // 元の PC: 元の場所に戻る
        std::fs::rename(root.join("rec-hidden"), &rec).unwrap();
        let (r, _) = load(&out.join("a.ltvproj")).unwrap();
        assert_eq!(r.media[0].path, s(rec.join("cam1.mkv")));
        assert_eq!(r.media[0].proxy.as_ref().unwrap().path, s(rec.join("Proxies").join("cam1_Proxy.mkv")));
        assert_eq!(r.media[1].path, s(rec.join("bgm.wav")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 4 GB を超えるファイルの ZIP64（重いので普段は流さない。`LTV_ZIP64_DIR` のフォルダに作る。確かめるのは外の道具で）
    #[test]
    #[ignore]
    fn zip64_big_file() {
        let dir = PathBuf::from(std::env::var("LTV_ZIP64_DIR").unwrap());
        let src = dir.join("big.bin");
        let f = std::fs::File::create(&src).unwrap();
        f.set_len(U32_MAX + 1000).unwrap();
        drop(f);
        let mut p = Project::new("t", SequenceSettings::default());
        p.media.push(media("m1", src, None));
        write_zip(&handover(&p, false), "a.ltvproj", &dir.join("big.zip"), dos_time(2026, 12, 17, 0, 0, 0), &mut |_| true).unwrap();
    }

    #[test]
    fn give_back_needs_record() {
        let p = Project::new("t", SequenceSettings::default());
        assert!(give_back(&p).is_err());
    }

    /// AI が作ったプラグインは `Plugins/<名前>/` に入り、フォルダ・ZIP に書ける。読めないファイルがあれば入れない
    #[test]
    fn plugin_files_go_to_plugins_dir() {
        let r = root("plugins");
        let src = r.join("src");
        std::fs::create_dir_all(src.join("source")).unwrap();
        std::fs::write(src.join("plugin.json"), "{}").unwrap();
        std::fs::write(src.join("fx.ltvplugin"), "MZ").unwrap();
        std::fs::write(src.join("source").join("lib.rs"), "//").unwrap();
        let p = Project::new("t", SequenceSettings::default());
        let mut b = handover(&p, false);
        let files = vec![(src.join("plugin.json"), "fx/plugin.json".to_string()), (src.join("fx.ltvplugin"), "fx/fx.ltvplugin".to_string()), (src.join("source").join("lib.rs"), "fx/source/lib.rs".to_string())];
        b.add_plugin_files("fx", files).unwrap();
        assert_eq!(b.ai_plugins, vec!["fx".to_string()]);
        assert_eq!(b.count(FileKind::Plugin).0, 3);
        assert!(b.add_plugin_files("gone", vec![(src.join("nothing"), "gone/x".into())]).is_err());
        assert_eq!(b.ai_plugins.len(), 1);
        let out = r.join("out");
        write_folder(&b, "a.ltvproj", &out, &mut |_| true).unwrap();
        assert!(out.join("Plugins").join("fx").join("source").join("lib.rs").is_file());
        assert!(out.join("Plugins").join("fx").join("fx.ltvplugin").is_file());
        let _ = std::fs::remove_dir_all(&r);
    }

    /// 受け取った人 (B) がさらに別の人 (C) に渡し、返ってきたものを最初の人 (A) に返しても、元の素材は元の場所に戻り、
    /// 途中の人が足した素材も入る
    #[test]
    fn relayed_projects_go_all_the_way_back() {
        let root = root("relay");
        let mv = |a: &str, b: &str| std::fs::rename(root.join(a), root.join(b)).unwrap();
        for (d, f) in [("A", "bgm.wav"), ("A", "voice.wav"), ("B", "add.wav"), ("C", "new.wav")] {
            std::fs::create_dir_all(root.join(d)).unwrap();
            std::fs::write(root.join(d).join(f), format!("{d}{f}")).unwrap();
        }
        let mut p = Project::new("x", SequenceSettings::default());
        p.media = vec![media("m1", root.join("A/bgm.wav"), None), media("m2", root.join("A/voice.wav"), None)];
        // A → B
        write_folder(&handover(&p, false), "x.ltvproj", &root.join("toB"), &mut |_| true).unwrap();
        mv("A", "A_away");
        let mut b = load(&root.join("toB/x.ltvproj")).unwrap().0;
        b.media.push(media("m3", root.join("B/add.wav"), None));
        // B → C
        write_folder(&handover(&b, false), "x.ltvproj", &root.join("toC"), &mut |_| true).unwrap();
        mv("toB", "toB_away");
        mv("B", "B_away");
        let mut c = load(&root.join("toC/x.ltvproj")).unwrap().0;
        assert!(c.media.iter().all(|m| Path::new(&m.path).starts_with(root.join("toC"))), "{:?}", c.media);
        // C は voice.wav を別のファイルに差し替える (`relink` と同じ印)
        c.media[1] = media("m2", root.join("C/new.wav"), None);
        c.media[1].extra.insert(REPLACED.into(), Value::Bool(true));
        // C → B
        write_folder(&give_back(&c).unwrap(), "x.ltvproj", &root.join("back"), &mut |_| true).unwrap();
        mv("toB_away", "toB");
        mv("B_away", "B");
        mv("toC", "toC_away");
        mv("C", "C_away");
        let b = load(&root.join("back/x.ltvproj")).unwrap().0;
        assert_eq!(b.collaboration.as_ref().unwrap().media, ["m1", "m2"], "A から受け取ったときの記録に戻る");
        assert!(b.collaboration.as_ref().unwrap().received.is_none());
        // B → A
        let bundle = give_back(&b).unwrap();
        let names: Vec<&str> = bundle.files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(names, ["Added/new.wav", "Added/add.wav"]);
        write_folder(&bundle, "x.ltvproj", &root.join("home"), &mut |_| true).unwrap();
        for d in ["toB", "B", "back"] {
            mv(d, &format!("{d}_gone"));
        }
        mv("A_away", "A");
        let a = load(&root.join("home/x.ltvproj")).unwrap().0;
        let read = |m: &Media| std::fs::read_to_string(&m.path).unwrap();
        assert_eq!(a.media.iter().map(read).collect::<Vec<_>>(), ["Abgm.wav", "Cnew.wav", "Badd.wav"]);
        assert_eq!(a.media[0].path, s(root.join("A/bgm.wav")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 今の映像の設定と合わないプロキシは渡さず、素材そのものを入れる
    #[test]
    fn stale_proxies_are_not_handed_over() {
        let root = root("stale");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("cam.mov"), b"movie").unwrap();
        std::fs::write(root.join("cam_Proxy.mov"), b"proxy").unwrap();
        let mut p = Project::new("x", SequenceSettings::default());
        p.media = vec![media("m1", root.join("cam.mov"), Some(root.join("cam_Proxy.mov")))];
        let names = |p: &Project| (handover(p, false).files.iter().map(|f| f.rel.clone()).collect::<Vec<_>>(), handover(p, false).stale_proxies);
        assert_eq!(names(&p), (vec!["Proxies/cam_Proxy.mov".to_string()], 0));
        p.media[0].fx = Some(serde_json::from_value(serde_json::json!({ "crop": { "x": 0, "y": 0, "width": 640, "height": 360 } })).unwrap());
        assert_eq!(names(&p), (vec!["Media/cam.mov".to_string()], 1));
        // 元のファイルがこの PC にもないときは、ここで見えているのと同じ、前の設定のプロキシを入れる
        std::fs::remove_file(root.join("cam.mov")).unwrap();
        assert_eq!(names(&p), (vec!["Proxies/cam_Proxy.mov".to_string()], 0));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 置き換える ZIP をほかのソフトが開いていれば、書き始める前に断る。書いている間に開かれたら、別の名前で残す
    #[cfg(windows)]
    #[test]
    fn a_zip_in_use_is_not_lost() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = root("zip_in_use");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.wav"), vec![1u8; 100_000]).unwrap();
        let mut p = Project::new("x", SequenceSettings::default());
        p.media = vec![media("m1", root.join("a.wav"), None)];
        let (b, zip) = (handover(&p, false), root.join("out.zip"));
        std::fs::write(&zip, b"old").unwrap();
        // 読み書きは許すが、消すのは許さない開き方
        let hold = || std::fs::OpenOptions::new().read(true).share_mode(3).open(&zip).unwrap();
        let held = hold();
        let mut called = false;
        assert!(write_zip(&b, "x.ltvproj", &zip, (0, 0), &mut |_| { called = true; true }).is_err());
        assert!(!called, "書き始める前に断る");
        drop(held);
        let mut held = None;
        let made = write_zip(&b, "x.ltvproj", &zip, (0, 0), &mut |_| { held.get_or_insert_with(hold); true }).unwrap();
        assert_eq!(made, root.join("out (2).zip"));
        assert!(made.is_file() && std::fs::read(&zip).unwrap() == b"old" && !root.join("out.zip.part").exists());
        drop(held);
        let _ = std::fs::remove_dir_all(&root);
    }
}

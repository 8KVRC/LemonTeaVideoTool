//! プロジェクトの既定の保存先と、自動保存・その復元。
//!
//! - 既定の保存先: `ドキュメント\LemonTea Video Tool`（「名前を付けて保存」で最初に開く場所）
//! - 自動保存: 保存していない変更があるとき、決めた間隔で `<プロジェクトのフォルダ>\Auto Save\<名前>.ltvproj` に書く。
//!   まだ保存していないプロジェクトは `ドキュメント\LemonTea Video Tool\Auto Save\無題 <日時>.ltvproj`
//! - 自動保存のファイルには、元のプロジェクトの場所と書いたソフトのプロセス番号を入れる（項目 `autosave`）
//! - 保存した・「保存せずに終了」したら消す。異常終了したときだけ残り、次に開いたときに復元できる
//! - 元のプロジェクトのファイルは自動保存では書き換えない

use crate::state::Doc;
use lemonteavideo_core::{io, Project};
use lemonteavideo_mcp::process;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// 自動保存のファイルに入れる項目の名前
const KEY: &str = "autosave";
/// 書けなかったときに、もう一度書くまでの秒
const RETRY_SECS: u64 = 20;
/// 自動保存のフォルダの名前
pub const DIR_NAME: &str = "Auto Save";

/// ドキュメントのフォルダ（ほかの場所に移していればそこ）
pub fn documents_dir() -> Option<PathBuf> {
    win::documents().or_else(|| std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("Documents")))
}

/// プロジェクトの既定の保存先（`ドキュメント\LemonTea Video Tool`）。なければ作る
pub fn project_dir() -> Option<PathBuf> {
    let d = documents_dir()?.join(lemonteavideo_ui::APP_NAME);
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

/// プロジェクト `project` の自動保存のフォルダ（まだ保存していなければ既定の保存先の中）
pub fn dir_for(project: Option<&Path>) -> Option<PathBuf> {
    match project.and_then(|p| p.parent()) {
        Some(d) => Some(d.join(DIR_NAME)),
        None => Some(documents_dir()?.join(lemonteavideo_ui::APP_NAME).join(DIR_NAME)),
    }
}

/// 自動保存のファイル（復元の候補）
#[derive(Clone, Debug)]
pub struct Entry {
    pub file: PathBuf,
    /// 元のプロジェクト（まだ保存していなかったものは None）
    pub source: Option<PathBuf>,
    /// 自動保存した日時
    pub saved: Option<SystemTime>,
    /// 元のプロジェクトは、この自動保存より後に保存してある
    pub older: bool,
}

impl Entry {
    /// 表示の名前
    pub fn name(&self) -> String {
        match &self.source {
            Some(s) => s.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => self.file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }
}

/// 自動保存のファイルの中の情報: (元のプロジェクト, 書いたプロセスの番号, そのプロセスの始まった時刻 (なければ 0))
fn read_meta(file: &Path) -> Option<(Option<PathBuf>, u32, u64)> {
    let s = std::fs::read_to_string(file).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    let m = v.get(KEY)?;
    let source = m.get("source").and_then(|s| s.as_str()).map(PathBuf::from);
    let pid = m.get("pid").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
    let started = m.get("started").and_then(|p| p.as_u64()).unwrap_or(0);
    Some((source, pid, started))
}

/// フォルダ `dirs` の中の、復元できる自動保存（いま動いている動画編集が書いているものは除く）。新しい順
pub fn list(dirs: &[PathBuf]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ltvproj")) || !seen.insert(p.clone()) {
                continue;
            }
            let Some((source, pid, started)) = read_meta(&p) else { continue };
            // Windows は番号を使い回すので、始まった時刻も同じときだけ、書いた動画編集がまだ動いているとみなす
            if pid != 0 && process::alive(pid) && (started == 0 || process::started(pid) == Some(started)) {
                continue;
            }
            let source = source.map(|s| moved_source(&s, d).unwrap_or(s));
            let saved = f.metadata().and_then(|m| m.modified()).ok();
            let older = source.as_deref().is_some_and(|s| is_older(saved, s));
            out.push(Entry { saved, file: p, source, older });
        }
    }
    out.sort_by(|a, b| b.saved.cmp(&a.saved));
    out
}

/// 自動保存 (日時 `saved`) より後に、プロジェクト `source` が保存してあるか (ファイルシステムの日時の粗さの分は見逃す)
fn is_older(saved: Option<SystemTime>, source: &Path) -> bool {
    let project = std::fs::metadata(source).and_then(|m| m.modified()).ok();
    project.zip(saved).is_some_and(|(p, s)| p.duration_since(s).is_ok_and(|d| d.as_secs() >= 2))
}

/// 自動保存のファイル `file` より後に、プロジェクト `source` が保存してあるか
pub fn is_older_than(file: &Path, source: &Path) -> bool {
    is_older(std::fs::metadata(file).and_then(|m| m.modified()).ok(), source)
}

/// 保存できたプロジェクトの、前の自動保存（落ちた・終わった動画編集が書いたもの）を消す。残しておくと、次の起動で「保存していない作業」として出て、
/// 復元して保存すると、新しい内容を古い内容で上書きしてしまう
fn forget(project: &Path) {
    let dirs: Vec<PathBuf> = dir_for(Some(project)).into_iter().chain(dir_for(None)).collect();
    let same = |a: &Path| std::path::absolute(a).ok().map(|p| p.to_string_lossy().to_lowercase());
    for e in list(&dirs).iter().filter(|e| e.older || e.source.as_deref().is_some_and(|s| is_older(e.saved.map(|t| t - std::time::Duration::from_secs(2)), s))) {
        if e.source.as_deref().is_some_and(|s| same(s) == same(project)) {
            let _ = std::fs::remove_file(&e.file);
        }
    }
}

/// 元のプロジェクト `source` がなく、自動保存のフォルダ `dir` の上に同じ名前のプロジェクトがあれば、それ
/// (ドライブ文字やフォルダの場所が変わった。自動保存はプロジェクトと一緒に動く)
fn moved_source(source: &Path, dir: &Path) -> Option<PathBuf> {
    if source.exists() {
        return None;
    }
    Some(dir.parent()?.join(source.file_name()?)).filter(|p| p.is_file())
}

/// 起動時の選択画面で探すフォルダ: 既定の保存先の Auto Save と、最近のプロジェクトのフォルダの Auto Save
pub fn search_dirs(recent: &[String]) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = dir_for(None).into_iter().collect();
    for r in recent {
        if let Some(d) = dir_for(Some(Path::new(r))) {
            if !v.contains(&d) {
                v.push(d);
            }
        }
    }
    v
}

/// プロジェクト `project` の自動保存（あれば）
pub fn find_for(project: &Path) -> Option<Entry> {
    // プロジェクトのフォルダに書けなかったときは、既定の保存先の中にある
    let dirs: Vec<PathBuf> = dir_for(Some(project)).into_iter().chain(dir_for(None)).collect();
    let same = |a: &Path| std::path::absolute(a).ok().map(|p| p.to_string_lossy().to_lowercase());
    list(&dirs).into_iter().find(|e| e.source.as_deref().is_some_and(|s| same(s) == same(project)))
}

/// 自動保存から読み込む: (プロジェクト, 元のプロジェクトの場所)。
/// 素材の相対パスは元のプロジェクトのフォルダから解決する
pub fn load(e: &Entry) -> anyhow::Result<(Project, Option<PathBuf>, io::LoadReport)> {
    let s = std::fs::read_to_string(&e.file)?;
    let (mut p, report) = io::load_from_str(&s)?;
    p.extra.remove(KEY);
    if let Some(dir) = e.source.as_deref().and_then(|s| s.parent()).or_else(|| e.file.parent()) {
        io::resolve_media_paths(&mut p, dir);
    }
    Ok((p, e.source.clone(), report))
}

/// 今の日時（ファイル名用。例: 20261209-153012）
fn stamp() -> String {
    win::local_stamp().unwrap_or_else(|| SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs().to_string()).unwrap_or_default())
}

/// 開いているプロジェクトの自動保存（毎フレーム `tick`）
#[derive(Default)]
pub struct AutoSaver {
    /// 見ているプロジェクト（Doc の番号と場所。名前を付けて保存すると場所が変わる）
    key: Option<(u64, Option<PathBuf>)>,
    /// 書いた（書く）ファイル
    file: Option<PathBuf>,
    /// 次に見るプロジェクトで使うファイル（自動保存から復元したとき、同じファイルに書き続ける）
    adopt: Option<PathBuf>,
    /// 最後に書いた編集の版
    written_rev: Option<u64>,
    /// 別のプロジェクトに替わったら消す自動保存（プロジェクトの番号, ファイル）
    leaving: Option<(u64, PathBuf)>,
    /// 保存していない変更ができた時刻
    dirty_since: Option<Instant>,
    last_write: Option<Instant>,
    job: Option<std::thread::JoinHandle<Result<(), String>>>,
    /// 保存したあとの片付け（試験で、終わるのを待つため）
    #[cfg(test)]
    sweep: Option<std::thread::JoinHandle<()>>,
    /// 書けなかったときの知らせ（1 回だけ出す）
    pub error: Option<String>,
    error_shown: bool,
    /// プロジェクトのフォルダに書けなかったので、既定の保存先 (ドキュメント) に書く
    fallback: bool,
    /// 書けなくなる前に書いてあったもの（あとで書けたら・保存したら消す）
    leftover: Vec<PathBuf>,
    /// プロジェクトのファイルの日時（変わったら、保存した）
    saved_at: Option<SystemTime>,
    /// 今の `tick` で、開いたばかり
    opened: bool,
    /// 書けなかったので、この時刻になったら (変更がなくても) もう一度書く
    retry: Option<Instant>,
    /// シャットダウンに備えて預けた編集 (Doc の番号, 編集の版, 変更があるか, 場所)
    armed: Option<(u64, u64, bool, Option<PathBuf>)>,
}

impl AutoSaver {
    /// 次に開くプロジェクトの自動保存を、このファイルに書く（自動保存から復元したとき）
    pub fn adopt(&mut self, file: PathBuf) {
        self.adopt = Some(file);
    }

    /// 書いた自動保存を消す（「保存せずに終了」など）
    pub fn discard(&mut self) {
        self.wait();
        if let Some(f) = self.file.take() {
            self.remove(f);
        }
        self.clear_leftover();
        self.written_rev = None;
    }

    fn clear_leftover(&mut self) {
        for f in std::mem::take(&mut self.leftover) {
            if self.file.as_ref() != Some(&f) {
                self.remove(f);
            }
        }
    }

    /// 別のプロジェクトに替わったら、今のプロジェクトの自動保存を消す（「保存せずに開く」など。開けなかった・やめたときは残す）
    pub fn discard_on_leave(&mut self, doc: &Doc) {
        self.wait();
        self.leaving = self.file.clone().map(|f| (doc.id, f));
    }

    fn remove(&mut self, f: PathBuf) {
        // これから使う（復元した）ファイルなら消さない
        if self.adopt.as_ref() != Some(&f) {
            let _ = std::fs::remove_file(f);
        }
    }

    fn wait(&mut self) {
        if let Some(j) = self.job.take() {
            match j.join() {
                Ok(Ok(())) => {
                    self.error_shown = false;
                    self.retry = None;
                    self.clear_leftover();
                }
                r => {
                    // 書けた印を消して、少し待ってから書き直す。次は既定の保存先へ
                    self.written_rev = None;
                    self.retry = Some(Instant::now() + std::time::Duration::from_secs(RETRY_SECS));
                    self.fallback = true;
                    self.leftover.extend(self.file.take());
                    self.set_error(match r {
                        Ok(Err(e)) => e,
                        _ => tr!("自動保存の途中で問題が起きました").into(),
                    });
                }
            }
        }
    }

    fn set_error(&mut self, e: String) {
        if !self.error_shown {
            self.error_shown = true;
            self.error = Some(e);
        }
    }

    /// 毎フレーム: 保存していない変更があり、間隔 `minutes` 分たったら書く (0 なら書かない)。
    /// 保存して変更がなくなったら、書いた自動保存を消す
    pub fn tick(&mut self, doc: &Doc, minutes: u32) {
        self.tick_secs(doc, (minutes > 0).then_some(minutes as u64 * 60));
    }

    /// `tick` の本体（間隔は秒。None なら書かない）
    fn tick_secs(&mut self, doc: &Doc, interval: Option<u64>) {
        if self.job.as_ref().is_some_and(|j| j.is_finished()) {
            self.wait();
        }
        let key = (doc.id, doc.path.clone());
        if let Some((id, f)) = self.leaving.take() {
            if id != doc.id {
                // 「保存せずに…」のとおり別のプロジェクトに替わった: 前の自動保存を消す
                self.wait();
                self.remove(f);
            } else if self.key.as_ref() == Some(&key) {
                self.leaving = Some((id, f));
            }
        }
        if self.key.as_ref() != Some(&key) {
            // 同じプロジェクトを名前を付けて保存した: 前の自動保存はもういらない
            if self.key.as_ref().is_some_and(|k| k.0 == doc.id) {
                self.discard();
            }
            self.wait();
            self.leftover.clear();
            // 開いたばかりのときの日時の変わりは、保存ではない (名前を付けて保存したときは、保存)
            self.opened = self.key.as_ref().is_none_or(|k| k.0 != doc.id);
            self.key = Some(key);
            self.file = self.adopt.take();
            self.written_rev = None;
            self.dirty_since = None;
            self.last_write = None;
            self.error_shown = false;
            self.fallback = false;
            self.retry = None;
        }
        // 保存した: 前に落ちたときなどの、古い自動保存はもういらない (読んで確かめるので、裏で)
        let at = doc.saved_at();
        if std::mem::replace(&mut self.saved_at, at) != at && !doc.editor.dirty {
            if let (Some(p), Some(_)) = (doc.path.clone().filter(|_| !std::mem::take(&mut self.opened)), at) {
                let _sweep = std::thread::spawn(move || forget(&p));
                #[cfg(test)]
                (self.sweep = Some(_sweep));
            }
        }
        self.opened = false;
        if !doc.editor.dirty {
            if self.job.is_none() {
                if let Some(f) = self.file.take() {
                    let _ = std::fs::remove_file(f);
                }
                self.clear_leftover();
            }
            self.written_rev = None;
            self.dirty_since = None;
            self.last_write = None;
            return;
        }
        let Some(interval) = interval else { return };
        if self.job.is_some() || self.written_rev == Some(doc.editor.revision) {
            return;
        }
        let since = *self.dirty_since.get_or_insert_with(Instant::now);
        let due = match self.retry {
            Some(t) => Instant::now() >= t,
            None => self.last_write.unwrap_or(since).elapsed().as_secs() >= interval,
        };
        if !due {
            return;
        }
        let Some(file) = self.target(doc) else { return };
        self.file = Some(file.clone());
        self.written_rev = Some(doc.editor.revision);
        self.last_write = Some(Instant::now());
        let (project, view) = (doc.shared(), doc.view_state());
        let source = doc.path.as_ref().map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()));
        // 書くのは別のスレッドで（大きなプロジェクト・遅いドライブで画面を止めない）
        self.job = Some(std::thread::spawn(move || write(&Project { view: Some(view), ..(*project).clone() }, source.as_deref(), &file).map_err(|e| tf!("自動保存できません: {} ({e})", file.display()))));
    }
}

impl AutoSaver {
    /// 自動保存を書くファイル (書いたことがあればそれ)
    fn target(&self, doc: &Doc) -> Option<PathBuf> {
        self.file.clone().or_else(|| {
            let dir = dir_for(doc.path.as_deref().filter(|_| !self.fallback))?;
            let name = match &doc.path {
                // 既定の保存先には、ほかのフォルダの同じ名前のプロジェクトのものもありうる
                Some(p) if self.fallback => format!("{} {}", p.file_stem()?.to_string_lossy(), stamp()),
                Some(p) => p.file_stem()?.to_string_lossy().into_owned(),
                None => tf!("無題 {}", stamp()),
            };
            let file = dir.join(format!("{name}.ltvproj"));
            // 同じプロジェクトを開いている、ほかの動画編集が書いているなら、別の名前で (互いに上書き・削除しないように)
            let taken = read_meta(&file).is_some_and(|(_, pid, started)| pid != 0 && pid != std::process::id() && process::alive(pid) && (started == 0 || process::started(pid) == Some(started)));
            Some(if taken { dir.join(format!("{name} {}.ltvproj", std::process::id())) } else { file })
        })
    }

    /// PC のシャットダウンに備えて、今の編集を預ける (`session_end`)。自動保存を切っていても、このときだけは書く
    pub fn arm_session_end(&mut self, doc: Option<&Doc>) {
        let key = doc.map(|d| (d.id, d.editor.revision, d.editor.dirty, d.path.clone()));
        if self.armed == key {
            return;
        }
        let v = doc.filter(|d| d.editor.dirty).and_then(|d| {
            let source = d.path.as_ref().map(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()));
            Some((d.shared(), source, self.target(d)?))
        });
        crate::session_end::update(v);
        self.armed = key;
    }
}

pub(crate) fn write(project: &Project, source: Option<&Path>, file: &Path) -> std::io::Result<()> {
    let mut p = project.clone();
    p.extra.insert(
        KEY.into(),
        serde_json::json!({ "source": source.map(|s| s.to_string_lossy().into_owned()), "pid": std::process::id(), "started": process::started(std::process::id()).unwrap_or(0) }),
    );
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    // 素材の相対パスは元のプロジェクトのまま（io::save と違い、自動保存のフォルダから数え直さない）
    let tmp = file.with_extension("ltvproj.tmp");
    // ディスクに書き終えてから置き換える（置き換えだけが先に記録されると、直後の停電・ブルースクリーンで、前の自動保存も失う）
    let mut f = std::fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, io::to_string(&p).as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, file)
}

/// Windows の機能（ドキュメントの場所・日時）
pub(crate) mod win {
    use std::path::PathBuf;

    #[repr(C)]
    struct Guid(u32, u16, u16, [u8; 8]);
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: *mut std::ffi::c_void, path: *mut *mut u16) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(p: *mut std::ffi::c_void);
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }

    /// ドキュメントのフォルダ（FOLDERID_Documents）
    pub fn documents() -> Option<PathBuf> {
        let id = Guid(0xFDD39AD0, 0x238F, 0x46AF, [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7]);
        let mut p: *mut u16 = std::ptr::null_mut();
        // SAFETY: 受け取った文字列は 0 終端。使い終わったら CoTaskMemFree で返す
        unsafe {
            let hr = SHGetKnownFolderPath(&id, 0, std::ptr::null_mut(), &mut p);
            let out = if hr >= 0 && !p.is_null() {
                let mut n = 0;
                while *p.add(n) != 0 {
                    n += 1;
                }
                Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, n))))
            } else {
                None
            };
            if !p.is_null() {
                CoTaskMemFree(p.cast());
            }
            out
        }
    }

    /// 今の日時（例: 20261209-153012）
    pub fn local_stamp() -> Option<String> {
        let mut t = SystemTime::default();
        // SAFETY: t は書き込める SYSTEMTIME
        unsafe { GetLocalTime(&mut t) };
        Some(format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_list_load() {
        let dir = std::env::temp_dir().join(format!("ltv-autosave-{}", std::process::id()));
        let src = dir.join("proj.ltvproj");
        let file = dir.join(DIR_NAME).join("proj.ltvproj");
        let p = Project::new("テスト", Default::default());
        write(&p, Some(&src), &file).unwrap();
        // 自分 (動いているプロセス) が書いたものは候補にしない
        assert!(list(&[dir.join(DIR_NAME)]).is_empty());
        // 終わったプロセスが書いたものとして
        let s = std::fs::read_to_string(&file).unwrap().replace(&format!("\"pid\": {}", std::process::id()), "\"pid\": 0");
        std::fs::write(&file, s).unwrap();
        let l = list(&[dir.join(DIR_NAME)]);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].source.as_deref(), Some(src.as_path()));
        assert_eq!(find_for(&src).map(|e| e.file), Some(file.clone()));
        let (q, source, _) = load(&l[0]).unwrap();
        assert!(!q.extra.contains_key(KEY));
        assert_eq!(source, Some(src.clone()));
        assert!(documents_dir().is_some());
        // 同じ番号の別のプロセス (始まった時刻が違う) は、書いた動画編集ではない
        let s = std::fs::read_to_string(&file).unwrap().replace("\"pid\": 0", &format!("\"pid\": {}", std::process::id()));
        std::fs::write(&file, &s).unwrap();
        assert!(list(&[dir.join(DIR_NAME)]).is_empty(), "自分が書いたもの");
        let started = process::started(std::process::id()).unwrap();
        std::fs::write(&file, s.replace(&started.to_string(), "12345")).unwrap();
        assert_eq!(list(&[dir.join(DIR_NAME)]).len(), 1);
        // フォルダの場所が変わった: 移した先のプロジェクトのものとして出る
        std::fs::write(&src, "{}").unwrap();
        let moved = dir.with_file_name(format!("ltv-autosave-moved-{}", std::process::id()));
        std::fs::rename(&dir, &moved).unwrap();
        let e = find_for(&moved.join("proj.ltvproj")).expect("移した先でも見つかる");
        assert_eq!(e.source, Some(moved.join("proj.ltvproj")));
        let _ = std::fs::remove_dir_all(&moved);
    }

    /// 書けなかったら、変更がなくても書き直す
    #[test]
    fn failed_autosave_is_retried() {
        let dir = std::env::temp_dir().join(format!("ltv-autosave-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 「Auto Save」がファイルなので、フォルダを作れない
        std::fs::write(dir.join(DIR_NAME), "x").unwrap();
        let mut doc = Doc::from_project(Project::new("テスト", Default::default()), Some(dir.join("proj.ltvproj")), false);
        let mut s = AutoSaver::default();
        s.tick_secs(&doc, Some(0));
        crate::timeline_ui::add_track(&mut doc, lemonteavideo_core::TrackKind::Audio).unwrap();
        s.tick_secs(&doc, Some(0));
        s.wait();
        assert!(s.error.take().is_some());
        assert!(s.written_rev.is_none() && s.retry.is_some() && s.fallback);
        // 次は既定の保存先へ (ここでは書かない)
        let t = s.target(&doc).unwrap();
        assert_eq!(t.parent(), dir_for(None).as_deref());
        s.tick_secs(&doc, Some(0));
        assert!(s.job.is_none(), "少し待ってから");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 「保存せずに開く」: 開けなかったら自動保存は残り、別のプロジェクトに替わったら消える
    #[test]
    fn discard_waits_for_the_other_project() {
        let dir = std::env::temp_dir().join(format!("ltv-autosave-leave-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut doc = Doc::from_project(Project::new("テスト", Default::default()), Some(dir.join("proj.ltvproj")), false);
        let mut s = AutoSaver::default();
        s.tick_secs(&doc, Some(0));
        crate::timeline_ui::add_track(&mut doc, lemonteavideo_core::TrackKind::Audio).unwrap();
        s.tick_secs(&doc, Some(0));
        s.wait();
        let file = s.file.clone().unwrap();
        s.discard_on_leave(&doc);
        s.tick_secs(&doc, Some(0));
        assert!(file.exists(), "開けなかったときは残す");
        let other = Doc::from_project(Project::new("別", Default::default()), Some(dir.join("other.ltvproj")), false);
        s.tick_secs(&other, Some(0));
        assert!(!file.exists(), "替わったら消す");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 編集すると Auto Save に書き、保存すると消える。名前を付けて保存したら前のものも消える
    #[test]
    fn saver_follows_doc() {
        let dir = std::env::temp_dir().join(format!("ltv-autosaver-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("proj.ltvproj");
        let mut doc = Doc::from_project(Project::new("テスト", Default::default()), Some(path.clone()), false);
        let mut s = AutoSaver::default();
        s.tick_secs(&doc, Some(0));
        assert!(s.file.is_none(), "変更がなければ書かない");
        crate::timeline_ui::add_track(&mut doc, lemonteavideo_core::TrackKind::Audio).unwrap();
        assert!(doc.editor.dirty);
        s.tick_secs(&doc, Some(0));
        s.wait();
        let file = dir.join(DIR_NAME).join("proj.ltvproj");
        assert_eq!(s.file.as_deref(), Some(file.as_path()));
        assert!(file.exists() && !path.exists(), "元のファイルは書かない");
        // 同じ版では書き直さない
        let t0 = std::fs::metadata(&file).unwrap().modified().unwrap();
        s.tick_secs(&doc, Some(0));
        assert!(s.job.is_none());
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), t0);
        // 保存すると消える
        doc.save().unwrap();
        s.tick_secs(&doc, Some(0));
        assert!(!file.exists());
        // 名前を付けて保存すると、前の名前の自動保存は消える
        crate::timeline_ui::add_track(&mut doc, lemonteavideo_core::TrackKind::Audio).unwrap();
        s.tick_secs(&doc, Some(0));
        s.wait();
        assert!(file.exists());
        let path2 = dir.join("proj2.ltvproj");
        doc.save_as(path2.clone()).unwrap();
        s.tick_secs(&doc, Some(0));
        assert!(!file.exists());
        // 裏の片付けが遅れて、このあとで作るものまで消さないように
        s.sweep.take().unwrap().join().unwrap();
        // 前に落ちた動画編集が残した、同じプロジェクトの古い自動保存: 保存すると消える。ほかのプロジェクトのものは残る
        let stale = |name: &str, source: &Path| {
            let f = dir.join(DIR_NAME).join(name);
            write(&doc.editor.project, Some(source), &f).unwrap();
            let s = std::fs::read_to_string(&f).unwrap().replace(&format!("\"pid\": {}", std::process::id()), "\"pid\": 0");
            std::fs::write(&f, s).unwrap();
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(600)).unwrap();
            f
        };
        let (old, other) = (stale("old.ltvproj", &path2), stale("other.ltvproj", &dir.join("else.ltvproj")));
        assert!(find_for(&path2).is_some_and(|e| e.older), "保存したファイルの方が新しい");
        // 開いただけでは消さない (復元するかを選べるように)
        let mut fresh = AutoSaver::default();
        fresh.tick_secs(&doc, Some(0));
        fresh.tick_secs(&doc, Some(0));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(old.exists());
        crate::timeline_ui::add_track(&mut doc, lemonteavideo_core::TrackKind::Audio).unwrap();
        fresh.tick_secs(&doc, Some(3600));
        doc.save().unwrap();
        fresh.tick_secs(&doc, Some(3600));
        let t0 = Instant::now();
        while old.exists() && t0.elapsed().as_secs() < 5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!old.exists() && other.exists());
        drop(doc);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

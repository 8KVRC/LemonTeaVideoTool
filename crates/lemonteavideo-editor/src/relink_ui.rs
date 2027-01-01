//! 見つからない素材の場所を直す（`Command::RelinkMedia`）。
//!
//! - 一覧の窓: 見つからない素材を並べ、選んだフォルダの中（下のフォルダも）から別のスレッドで探して（`lemonteavideo_core::relink::search`）、
//!   見つけたものをまとめて直す。前と中身も同じものだけ、はじめからチェックを付けておく。1 つずつファイルを選んでもよい。
//!   プロジェクトを開いたときに見つからない素材があれば出す（`App::ask_lost`）。素材の右クリックと、ファイルのメニューからも探せる
//! - ファイルを指定し直す（素材の右クリック・一覧の「選ぶ...」）: 素材 1 つに、選んだファイルを使う。前と中身の違うファイルなら、違う所を出して
//!   確かめてから決める
//!
//! どちらも 1 回の「元に戻す」で戻る。

use crate::file_check;
use crate::state::{Doc, media_name};
use eframe::egui::{self, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::relink::{self, Progress, Wanted, search};
use lemonteavideo_core::{Media, Project};
use lemonteavideo_media::relink::{Checked, check, command};
use lemonteavideo_ui::theme::Pal;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

/// 見つからない素材の ID（協力者に渡した、素材本体のない環境の素材は除く。`relink::lost`）
pub fn lost(p: &Project) -> Vec<String> {
    relink::lost(p, &|f| file_check::exists(f)).iter().map(|m| m.id.clone()).collect()
}

/// 1 つに指定したファイルが、前と違う（確かめている間）
struct Ask {
    media_id: String,
    checked: Checked,
}

/// 一覧の素材の、探した結果
enum Hit {
    NotFound,
    Found(Box<Checked>),
    /// 見つけたが使えない（理由）
    Bad(PathBuf, String),
}

struct Row {
    media_id: String,
    name: String,
    /// 一覧に入れたときの場所（変わったら、直ったものとして一覧から外す）
    path: String,
    /// 前の場所（変換して読み込んだ素材は、元のファイル）
    was: PathBuf,
    hit: Hit,
    /// 直す（チェック）
    on: bool,
}

impl Row {
    fn new(p: &Project, id: &str) -> Option<Row> {
        let m = p.media(id)?;
        Some(Row { media_id: id.to_string(), name: media_name(p, id), path: m.path.clone(), was: Wanted::of(m).path, hit: Hit::NotFound, on: false })
    }

    /// 結果の並び: 確かめが要るもの → 同じもの → 使えないもの → 見つからないもの
    fn rank(&self) -> u8 {
        match &self.hit {
            Hit::Found(c) if !c.matches() => 0,
            Hit::Found(_) => 1,
            Hit::Bad(..) => 2,
            Hit::NotFound => 3,
        }
    }
}

/// 見つからない素材の一覧の窓
struct List {
    rows: Vec<Row>,
    /// 最後に探したフォルダ（まだ探していなければ None）
    dir: Option<PathBuf>,
    /// 探している間
    job: Option<Job>,
}

struct Job {
    dir: PathBuf,
    progress: Arc<Progress>,
    done: Arc<Mutex<Option<Vec<Row>>>>,
}

impl Drop for Job {
    /// 中止した・窓を閉じた・別のフォルダを探し始めた・別のプロジェクトに替わった: 探すのをやめる
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

/// 一覧の窓で押したもの
enum Act {
    /// フォルダを選んで探す
    Search,
    /// 探すのをやめる
    Stop,
    /// チェックを付けたものを直す
    Fix,
    /// 素材 1 つのファイルを選ぶ
    Pick(String),
    Close,
}

/// 指定し直したファイルを、素材の読み込みのプラグインで変換している間
struct Convert {
    media_id: String,
    /// 長さなどが違っても、確かめずに使う（もとの曲を読み込み直すとき）
    sure: bool,
    state: Arc<Mutex<crate::ConvertState>>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    rx: std::sync::mpsc::Receiver<Result<Checked, String>>,
}

impl Drop for Convert {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct RelinkUi {
    convert: Option<Convert>,
    ask: Option<Ask>,
    list: Option<List>,
    /// 前に選んだフォルダ（次に選ぶ画面を開く所）
    last_dir: Option<PathBuf>,
}

/// 素材 `m` の代わりに `file` を使えるかを調べる（素材の読み込みのプラグインで読む形式は、変換した中間ファイルで）
fn examine(m: &Media, file: &Path) -> Result<Checked, String> {
    examine_with(m, file, &mut lemonteavideo_plugin::import::NoProgress)
}

/// `examine` の、変換の進み具合を知らせて途中で止められるもの
fn examine_with(m: &Media, file: &Path, progress: &mut dyn lemonteavideo_plugin::ltv::Progress) -> Result<Checked, String> {
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    check(m, &lemonteavideo_plugin::import::prepare_for_with(m, file, &ff, &|p: &Path| lemonteavideo_media::probe::readable(p), progress)?)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// 画面の中央に出す窓（ドラッグで動かせる）
fn window<'a>(ctx: &egui::Context, title: &'a str, id: &str) -> egui::Window<'a> {
    egui::Window::new(title).id(egui::Id::unique(id)).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center())
}

/// つなぎ直す素材のうち、作曲プロジェクトのもの（スライサーの映像も、今の曲に合わせる。`Doc::songs`）
pub fn relinked_songs(doc: &Doc, cmds: &[Command]) -> Vec<(String, bool)> {
    let song = |id: &str| doc.editor.project.media(id).is_some_and(|m| lemonteavideo_plugin::song::original(m).is_some());
    cmds.iter().filter_map(|c| if let Command::RelinkMedia { media_id, .. } = c { Some(media_id) } else { None }).filter(|id| song(id)).map(|id| (id.clone(), false)).collect()
}

impl RelinkUi {
    /// 別のプロジェクトに替わる: 探すのをやめて、窓を閉じる
    pub fn leave_project(&mut self) {
        self.convert = None;
        self.ask = None;
        self.list = None;
    }

    pub fn is_open(&self) -> bool {
        self.list.is_some()
    }

    /// 見つからない素材 `ids` の一覧の窓を出す（なければ何もしない）
    pub fn open(&mut self, doc: &Doc, ids: &[String]) {
        let rows: Vec<Row> = ids.iter().filter_map(|id| Row::new(&doc.editor.project, id)).collect();
        if !rows.is_empty() {
            self.list = Some(List { rows, dir: None, job: None });
        }
    }

    /// 選ぶ画面を開く所: 素材の前のフォルダ（今もあれば）→ 前に選んだフォルダ → プロジェクトのフォルダ
    fn start_dir(&self, doc: &Doc, id: Option<&str>) -> Option<PathBuf> {
        let was = id.and_then(|id| doc.editor.project.media(id)).and_then(|m| Path::new(&m.path).parent().map(Path::to_path_buf));
        let project = doc.path.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
        [was, self.last_dir.clone(), project].into_iter().flatten().find(|d| d.is_dir())
    }

    /// 素材 1 つのファイルを選んで直す。知らせる文を返す（違うファイルなら確かめの窓を出して None）
    pub fn pick_file(&mut self, doc: &mut Doc, id: &str) -> Option<String> {
        let mut dlg = rfd::FileDialog::new()
            .set_title(tf!("「{}」に使うファイルを選ぶ", media_name(&doc.editor.project, id)))
            .add_filter(tr!("素材"), &crate::media_extensions())
            .add_filter(tr!("すべてのファイル"), &["*"]);
        if let Some(d) = self.start_dir(doc, Some(id)) {
            dlg = dlg.set_directory(d);
        }
        let file = dlg.pick_file()?;
        self.use_file(doc, id, &file)
    }

    /// 素材 `id` のファイルを `file` にする（`pick_file` の、選んだあと）
    pub fn use_file(&mut self, doc: &mut Doc, id: &str, file: &Path) -> Option<String> {
        self.last_dir = file.parent().map(Path::to_path_buf);
        let m = doc.editor.project.media(id)?;
        // プラグインで変換する形式は時間がかかるので、別のスレッドで（終わったら `poll_convert`）
        if lemonteavideo_plugin::import::converts(file, &|p: &Path| lemonteavideo_media::probe::readable(p)) {
            let state = Arc::new(Mutex::new(crate::ConvertState { count: 1, name: file_name(file), fraction: -1.0, ..Default::default() }));
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            let (m, file, mut progress) = (m.clone(), file.to_path_buf(), crate::ConvertProgress { state: state.clone(), cancel: cancel.clone() });
            std::thread::spawn(move || drop(tx.send(examine_with(&m, &file, &mut progress))));
            self.convert = Some(Convert { media_id: id.to_string(), sure: false, state, cancel, rx });
            return None;
        }
        let r = examine(m, file);
        self.use_checked(doc, id, r)
    }

    /// もとの作曲プロジェクト `file` を、もう一度素材にして入れ替える（長さが変わっていても聞かない）
    pub fn use_song(&mut self, doc: &mut Doc, id: &str, file: &Path) -> Option<String> {
        let r = self.use_file(doc, id, file);
        if let Some(c) = &mut self.convert {
            c.sure = true;
        }
        r
    }

    pub fn converting(&self) -> bool {
        self.convert.is_some()
    }

    /// 変換しているものの画面を出し、終わっていれば使う（違うファイルなら確かめの窓へ）
    fn poll_convert(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        let Some(c) = &self.convert else { return };
        match c.rx.try_recv() {
            Ok(r) => {
                let Some(c) = self.convert.take() else { return };
                let stopped = c.cancel.load(Ordering::Relaxed);
                let r = if stopped { Err(tr!("中止しました").into()) } else { r };
                if let (true, Ok(x)) = (c.sure, &r) {
                    *msg = self.apply_one(doc, &c.media_id, x);
                    return;
                }
                if let Some(m) = self.use_checked(doc, &c.media_id, r) {
                    *msg = m;
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                crate::convert_modal(ctx, &c.state, &c.cancel, tr!("素材を変換しています"), tr!("読み込みのプラグインで変換しています"));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.convert = None,
        }
    }

    fn use_checked(&mut self, doc: &mut Doc, id: &str, r: Result<Checked, String>) -> Option<String> {
        match r {
            Err(e) => Some(e),
            Ok(c) if c.matches() => Some(self.apply_one(doc, id, &c)),
            Ok(checked) => {
                self.ask = Some(Ask { media_id: id.to_string(), checked });
                None
            }
        }
    }

    fn apply_one(&mut self, doc: &mut Doc, id: &str, c: &Checked) -> String {
        let Some(m) = doc.editor.project.media(id) else { return tr!("見つかりません").into() };
        let name = media_name(&doc.editor.project, id);
        let cmd = command(m, c);
        match doc.apply(cmd) {
            Ok(_) => {
                file_check::invalidate();
                if !c.matches() {
                    // 新しく足した素材と同じように調べる（インターレースの確かめ・プロキシの自動作成）
                    doc.imported.push(id.to_string());
                }
                if doc.editor.project.media(id).is_some_and(|m| lemonteavideo_plugin::song::original(m).is_some()) {
                    doc.songs.push((id.to_string(), false));
                }
                if let Some(s) = &mut self.list {
                    s.rows.retain(|r| r.media_id != id);
                }
                tf!("「{name}」のファイルを変えました: {}", c.path.display())
            }
            Err(e) => e,
        }
    }

    /// フォルダを選んで、素材 `ids` をまとめて探し始める
    pub fn pick_folder(&mut self, ctx: &egui::Context, doc: &Doc, ids: &[String]) {
        let mut dlg = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("素材を探すフォルダを選ぶ (下のフォルダも探します)")));
        if let Some(d) = self.start_dir(doc, ids.first().map(|s| s.as_str())) {
            dlg = dlg.set_directory(d);
        }
        if let Some(d) = dlg.pick_folder() {
            self.start(ctx, doc, ids, d);
        }
    }

    /// フォルダ `dir` の中から、素材 `ids` を探し始める
    pub fn start(&mut self, ctx: &egui::Context, doc: &Doc, ids: &[String], dir: PathBuf) {
        self.last_dir = Some(dir.clone());
        let p = &doc.editor.project;
        let rows = || ids.iter().filter_map(|id| Row::new(p, id)).collect::<Vec<Row>>();
        let (mut found, media): (Vec<Row>, Vec<Media>) = (rows(), ids.iter().filter_map(|id| p.media(id).cloned()).collect());
        let job = Job { dir: dir.clone(), progress: Arc::default(), done: Arc::default() };
        let (progress, done, ctx) = (job.progress.clone(), job.done.clone(), ctx.clone());
        std::thread::spawn(move || {
            let hits = search(&media.iter().map(Wanted::of).collect::<Vec<_>>(), &dir, &progress);
            for (r, m) in found.iter_mut().zip(&media) {
                if progress.cancelled() {
                    return;
                }
                if let Some(f) = hits.iter().find(|f| f.media_id == m.id) {
                    r.hit = match examine(m, &f.path) {
                        // 頭と終わりが同じファイルがほかにもある (無音で始まり終わる音声のステムなど): どれか決められない
                        Ok(mut c) if !f.same && c.same == Some(true) => {
                            c.same = None;
                            c.differences.push(tr!("中身のよく似たファイルがほかにもあるので、合っているか確かめてください").into());
                            Hit::Found(Box::new(c))
                        }
                        Ok(c) => Hit::Found(Box::new(c)),
                        Err(e) => Hit::Bad(f.path.clone(), e),
                    };
                    r.on = matches!(&r.hit, Hit::Found(c) if c.matches());
                }
            }
            found.sort_by_key(Row::rank);
            *done.lock().unwrap() = Some(found);
            ctx.request_repaint();
        });
        self.list = Some(List { rows: rows(), dir: None, job: Some(job) });
    }

    /// 一覧でチェックを付けたものを直す。知らせる文を返す（残りがなければ窓を閉じる）
    pub fn fix(&mut self, doc: &mut Doc) -> Option<String> {
        let rows = &mut self.list.as_mut()?.rows;
        let n = match Self::apply_rows(doc, rows) {
            Ok(n) => n,
            Err(e) => return Some(e),
        };
        if n == 0 {
            return rows.iter().find_map(|r| if let Hit::Bad(_, e) = &r.hit { Some(e.clone()) } else { None });
        }
        let left = rows.len();
        if left == 0 {
            self.list = None;
        }
        let t = tf!("{n} 個の素材のファイルの場所を直しました");
        Some(if left > 0 { t + &tf!(" (残り {} 個)", left) } else { t })
    }

    /// 一覧でチェックを付けたものを直す。直した数を返す（1 回の「元に戻す」で全部戻る）。直せたものは一覧から外す
    fn apply_rows(doc: &mut Doc, rows: &mut Vec<Row>) -> Result<usize, String> {
        // 直せないもの（使っている音声がないなど）が混ざっていても、ほかは直す
        let mut trial = doc.editor.project.clone();
        let mut cmds: Vec<Command> = Vec::new();
        let mut changed: Vec<String> = Vec::new();
        for r in rows.iter_mut().filter(|r| r.on) {
            let (Hit::Found(c), Some(m)) = (&r.hit, trial.media(&r.media_id)) else { continue };
            let cmd = command(m, c);
            let mut next = trial.clone();
            match lemonteavideo_core::command::apply(&mut next, &cmd) {
                Ok(_) => {
                    trial = next;
                    cmds.push(cmd);
                    if !c.matches() {
                        changed.push(r.media_id.clone());
                    }
                }
                Err(e) => {
                    r.hit = Hit::Bad(c.path.clone(), e.to_string());
                    r.on = false;
                }
            }
        }
        let n = cmds.len();
        if n == 0 {
            return Ok(0);
        }
        let songs = relinked_songs(doc, &cmds);
        doc.apply_batch(cmds)?;
        doc.songs.extend(songs);
        doc.imported.extend(changed);
        file_check::invalidate();
        rows.retain(|r| !r.on);
        Ok(n)
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        self.poll_convert(ctx, doc, msg);
        self.show_list(ctx, doc, msg);
        self.show_ask(ctx, doc, msg);
    }

    fn show_ask(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        let Some(a) = &self.ask else { return };
        // 確かめている間に外した素材
        if doc.editor.project.media(&a.media_id).is_none() {
            self.ask = None;
            return;
        }
        let (mut open, mut answer) = (true, None);
        window(ctx, tr!("前と違うファイルです"), "relink_ask").open(&mut open).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.label(tf!("「{}」は、素材「{}」の前のファイルと中身が違います。", file_name(&a.checked.path), media_name(&doc.editor.project, &a.media_id)));
            ui.add_space(4.0);
            for d in &a.checked.differences {
                ui.colored_label(Pal::of(ui).warn(), d);
            }
            if a.checked.differences.is_empty() {
                ui.label(tr!("長さ・映像の大きさ・音声の数などは同じです"));
            }
            ui.add_space(4.0);
            ui.label(RichText::new(tr!("タイムラインのクリップの位置と長さは変わりません")).small().weak());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("このファイルを使う")).clicked() {
                    answer = Some(true);
                }
                if ui.button(tr!("キャンセル")).clicked() {
                    answer = Some(false);
                }
            });
        });
        if (answer.is_some() || !open) && let Some(a) = self.ask.take() && answer == Some(true) {
            *msg = self.apply_one(doc, &a.media_id, &a.checked);
        }
    }

    fn show_list(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        let Some(s) = &mut self.list else { return };
        s.poll();
        // ほかの所（右クリック・MCP）で直したもの・外した素材と、元の場所に戻ったもの（外していたドライブをつないだなど）は、一覧からも外す
        s.rows.retain(|r| !file_check::found(&r.path) && doc.editor.project.media(&r.media_id).is_some_and(|m| m.path == r.path));
        if s.rows.is_empty() {
            self.list = None;
            return;
        }
        let (mut open, mut act) = (true, None);
        window(ctx, tr!("見つからない素材"), "relink_list").open(&mut open).show(ctx, |ui| act = s.ui(ui));
        match act {
            Some(Act::Search) => {
                let ids: Vec<String> = s.rows.iter().map(|r| r.media_id.clone()).collect();
                self.pick_folder(ctx, doc, &ids);
            }
            Some(Act::Stop) => s.job = None,
            Some(Act::Fix) => *msg = self.fix(doc).unwrap_or_default(),
            Some(Act::Pick(id)) => {
                if let Some(m) = self.pick_file(doc, &id) {
                    *msg = m;
                }
            }
            Some(Act::Close) => self.list = None,
            None if !open => self.list = None,
            None => {}
        }
    }

    /// 自己テスト・試験用: 探し終わっていれば、結果の数（素材, 見つかったもの, チェックの付いているもの）
    pub fn found_counts(&self) -> Option<(usize, usize, usize)> {
        let s = self.list.as_ref().filter(|s| s.job.is_none() && s.dir.is_some())?;
        Some((s.rows.len(), s.found(), s.rows.iter().filter(|r| r.on).count()))
    }
}

impl List {
    /// 探し終わっていれば、結果を一覧に入れる
    fn poll(&mut self) {
        let Some(j) = &self.job else { return };
        let ready = j.done.lock().unwrap().take();
        if let Some(rows) = ready {
            self.rows = rows;
            self.dir = Some(j.dir.clone());
            self.job = None;
        }
    }

    fn found(&self) -> usize {
        self.rows.iter().filter(|r| matches!(r.hit, Hit::Found(_))).count()
    }

    /// 窓の中身。押したものを返す
    fn ui(&mut self, ui: &mut egui::Ui) -> Option<Act> {
        ui.set_width(720.0);
        if let Some(j) = &self.job {
            ui.add(egui::Label::new(tf!("探すフォルダ: {}", j.dir.display())).truncate());
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tf!("探しています... (フォルダ {} 個・ファイル {} 個)", j.progress.folders.load(Ordering::Relaxed), j.progress.files.load(Ordering::Relaxed)));
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            return ui.button(tr!("中止")).clicked().then_some(Act::Stop);
        }
        match &self.dir {
            None => {
                ui.label(RichText::new(tf!("{} 個の素材のファイルが見つかりません", self.rows.len())).strong());
                ui.label(tr!("移した先のフォルダを選ぶと、まとめて探して直せます。名前が変わっていても、中身が同じなら見つかります"));
            }
            Some(d) => {
                ui.add(egui::Label::new(tf!("探したフォルダ: {}", d.display())).truncate());
                ui.label(RichText::new(tf!("{} 個の素材のうち、{found} 個が見つかりました", self.rows.len(), found = self.found())).strong());
            }
        }
        ui.separator();
        let mut act = None;
        let dir = self.dir.as_deref();
        egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
            for r in &mut self.rows {
                if show_row(ui, r, dir) {
                    act = Some(Act::Pick(r.media_id.clone()));
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if self.dir.is_some() {
                let n = self.rows.iter().filter(|r| r.on).count();
                if ui.add_enabled(n > 0, egui::Button::new(tf!("選んだ {n} 個を直す"))).on_hover_text(tr!("タイムラインのクリップ・同期・文字起こしはそのままです。1 回の「元に戻す」で全部戻せます")).clicked() {
                    act = Some(Act::Fix);
                }
                if ui.button(tr!("別のフォルダを探す...")).on_hover_text(tr!("この一覧に残っている素材を、別のフォルダの中から探します")).clicked() {
                    act = Some(Act::Search);
                }
            } else if ui.button(tr!("フォルダから探す...")).clicked() {
                act = Some(Act::Search);
            }
            if ui.button(tr!("閉じる")).clicked() {
                act = Some(Act::Close);
            }
        });
        if self.dir.is_none() {
            ui.label(RichText::new(tr!("このまま閉じても編集できます。あとで探すときは、ファイルのメニューか、素材の右クリックから")).small().weak());
        }
        act
    }
}

/// 一覧の 1 行: 素材の名前・前の場所。探したあと（`dir` があるとき）は、チェックと、見つけた場所（探したフォルダから）・前のファイルとの違いも。
/// 右の「選ぶ...」を押したら true
fn show_row(ui: &mut egui::Ui, r: &mut Row, dir: Option<&Path>) -> bool {
    let pal = Pal::of(ui);
    let h = ui.spacing().interact_size.y;
    let cell = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
        ui.allocate_ui_with_layout(egui::vec2(w, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(w);
            ui.set_max_width(w);
            add(ui);
        });
    };
    let mut pick = false;
    ui.horizontal(|ui| {
        cell(ui, 200.0, &mut |ui| {
            if dir.is_some() {
                ui.add_enabled(matches!(r.hit, Hit::Found(_)), egui::Checkbox::without_text(&mut r.on));
            }
            ui.add(egui::Label::new(&r.name).truncate()).on_hover_text(r.was.display().to_string());
        });
        if let Some(dir) = dir {
            let place = match &r.hit {
                Hit::Found(c) => Some(c.path.as_path()),
                Hit::Bad(p, _) => Some(p.as_path()),
                Hit::NotFound => None,
            };
            cell(ui, 260.0, &mut |ui| {
                if let Some(p) = place {
                    ui.add(egui::Label::new(p.strip_prefix(dir).unwrap_or(p).display().to_string()).truncate()).on_hover_text(p.display().to_string());
                }
            });
            cell(ui, 150.0, &mut |ui| {
                let (text, color) = match &r.hit {
                    Hit::Found(c) if c.same == Some(true) => (tr!("中身も同じ"), pal.ok()),
                    Hit::Found(c) if c.matches() => (tr!("名前と長さなどが同じ"), pal.ok()),
                    Hit::Found(_) => (tr!("中身が違います"), pal.warn()),
                    Hit::Bad(..) => (tr!("使えません"), pal.err()),
                    Hit::NotFound => (tr!("見つかりません"), pal.text_weak()),
                };
                ui.add(egui::Label::new(RichText::new(text).color(color)).truncate()).on_hover_text(text);
            });
        } else {
            cell(ui, 418.0, &mut |ui| {
                let was = r.was.display().to_string();
                ui.add(egui::Label::new(RichText::new(&was).weak()).truncate()).on_hover_text(&was);
            });
        }
        pick = ui.button(tr!("選ぶ...")).on_hover_text(tr!("この素材に使うファイルを 1 つ選ぶ")).clicked();
    });
    // 違う所・使えない理由は、次の行に
    let note = match &r.hit {
        Hit::Found(c) if !c.matches() => Some(if c.differences.is_empty() { tr!("長さ・映像の大きさ・音声の数などは同じです").to_string() } else { c.differences.join(tr!("、")) }),
        Hit::Bad(_, e) => Some(e.clone()),
        _ => None,
    };
    if let Some(t) = note {
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            ui.add(egui::Label::new(RichText::new(t).small().color(pal.warn())).wrap());
        });
    }
    pick
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{ClipSource, Rational, TrackKind, io};

    struct Tmp(PathBuf);

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 16 ビット・モノラルの WAV（`secs` 秒。値 `v` で中身を変える）
    fn wav(path: &Path, secs: u32, v: i16) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data: Vec<u8> = (0..secs * 8000).flat_map(|_| v.to_le_bytes()).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        for x in [1u16, 1] {
            b.extend_from_slice(&x.to_le_bytes());
        }
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes());
        for x in [2u16, 16] {
            b.extend_from_slice(&x.to_le_bytes());
        }
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(data.len() as u32).to_le_bytes());
        b.extend_from_slice(&data);
        std::fs::write(path, b).unwrap();
    }

    /// `old` に a.wav・b.wav・c.wav・d.wav がある状態で読み込んで a をタイムラインに置き、`new` へ移した（b は名前を変え、
    /// c は別のファイルに、d は消した）プロジェクト
    fn moved(name: &str) -> (Tmp, Doc, Vec<String>) {
        let t = Tmp(std::env::temp_dir().join(format!("lemonteavideo-relink-ui-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&t.0);
        let (old, new) = (t.0.join("old"), t.0.join("new"));
        let mut d = Doc::new_empty();
        let ids: Vec<String> = ["a", "b", "c", "d"]
            .iter()
            .enumerate()
            .map(|(k, n)| {
                let p = old.join(format!("{n}.wav"));
                wav(&p, 2, 100 * (k as i16 + 1));
                let info = lemonteavideo_media::probe::probe(&p).unwrap();
                d.apply(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: io::fingerprint(&p).ok() }).unwrap().created[0].clone()
            })
            .collect();
        let sid = d.seq_id.clone();
        let track = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: ids[0].clone(), stream_index: None };
        d.apply(Command::AddClip { timeline_id: sid, track_id: track, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
        std::fs::create_dir_all(new.join("1")).unwrap();
        std::fs::rename(old.join("a.wav"), new.join("1/a.wav")).unwrap();
        std::fs::rename(old.join("b.wav"), new.join("別の名前.wav")).unwrap();
        wav(&new.join("c.wav"), 5, 7);
        std::fs::remove_dir_all(&old).unwrap();
        (t, d, ids)
    }

    /// 画面を動かすもの
    struct Screen {
        ctx: egui::Context,
        ui: RelinkUi,
        now: f64,
        msg: String,
        texts: Vec<(String, egui::Pos2)>,
    }

    impl Screen {
        fn new() -> Screen {
            Screen { ctx: egui::Context::default(), ui: RelinkUi::default(), now: 0.0, msg: String::new(), texts: vec![] }
        }

        fn frame(&mut self, d: &mut Doc, events: Vec<egui::Event>) {
            self.now += 0.05;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
            let (ui, msg) = (&mut self.ui, &mut self.msg);
            let out = self.ctx.clone().run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(self.now), events, ..Default::default() }, |u| ui.show(u.ctx(), d, msg));
            self.texts = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)) } else { None }).collect();
            out.drop_without_applying_deltas();
        }

        fn has(&self, t: &str) -> bool {
            self.texts.iter().any(|x| x.0 == t)
        }

        fn click(&mut self, d: &mut Doc, t: &str) {
            let at = self.texts.iter().find(|x| x.0 == t).unwrap_or_else(|| panic!("「{t}」がない: {:?}", self.texts)).1;
            let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            for e in [vec![egui::Event::PointerMoved(at)], vec![press(true)], vec![press(false)], vec![]] {
                self.frame(d, e);
            }
        }

        /// 探し終わって、一覧が出るまで
        fn wait(&mut self, d: &mut Doc) -> (usize, usize, usize) {
            let t0 = std::time::Instant::now();
            loop {
                self.frame(d, vec![]);
                if let Some(c) = self.ui.found_counts() {
                    (0..3).for_each(|_| self.frame(d, vec![]));
                    return c;
                }
                assert!(t0.elapsed().as_secs() < 60, "探し終わらない");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }

    fn path(d: &Doc, id: &str) -> PathBuf {
        PathBuf::from(&d.editor.project.media(id).unwrap().path)
    }

    /// フォルダから探す: 中身が同じもの（名前が変わっていても）はチェックが付き、別のファイルは付かない。まとめて直して、
    /// 1 回で元に戻せる。残ったものは別のフォルダを探せる
    #[test]
    fn finds_and_fixes_many() {
        let (t, mut d, ids) = moved("many");
        let new = t.0.join("new");
        let before: Vec<PathBuf> = ids.iter().map(|i| path(&d, i)).collect();
        let clips = d.seq().tracks.clone();
        let mut s = Screen::new();
        s.ui.start(&s.ctx.clone(), &d, &ids, new.clone());
        assert_eq!(s.wait(&mut d), (4, 3, 2));
        assert!(s.has(&tf!("{} 個の素材のうち、{found} 個が見つかりました", 4, found = 3)), "{:?}", s.texts);
        let deep = Path::new("1").join("a.wav").display().to_string();
        for t in ["a.wav", &deep, "別の名前.wav", tr!("中身も同じ"), tr!("中身が違います"), tr!("見つかりません")] {
            assert!(s.has(t), "「{t}」がない: {:?}", s.texts);
        }
        assert!(s.has(&tf!("長さ: {} → {}", "0:00:02.00", "0:00:05.00")));
        s.click(&mut d, &tf!("選んだ {n} 個を直す", n = 2));
        assert_eq!((path(&d, &ids[0]), path(&d, &ids[1])), (new.join("1").join("a.wav"), new.join("別の名前.wav")));
        assert_eq!((path(&d, &ids[2]), path(&d, &ids[3])), (before[2].clone(), before[3].clone()));
        assert!(d.imported.is_empty());
        assert_eq!(d.seq().tracks, clips);
        assert!(s.msg.starts_with(&tf!("{n} 個の素材のファイルの場所を直しました", n = 2)) && s.msg.contains('2'), "{}", s.msg);
        // 残りの 2 つの一覧に。違うファイルも、チェックを付ければ使える
        assert_eq!(s.ui.found_counts(), Some((2, 1, 0)));
        s.ui.list.as_mut().unwrap().rows[0].on = true;
        s.frame(&mut d, vec![]);
        s.click(&mut d, &tf!("選んだ {n} 個を直す", n = 1));
        assert_eq!((path(&d, &ids[2]), d.editor.project.media(&ids[2]).unwrap().info.as_ref().unwrap().duration), (new.join("c.wav"), Rational::integer(5)));
        // 中身の違うファイルにしたものは、足した素材と同じように調べる
        assert_eq!(d.imported, ids[2..3]);
        // 1 回の「元に戻す」で、一緒に直したものが戻る
        d.undo();
        d.undo();
        assert_eq!(ids.iter().map(|i| path(&d, i)).collect::<Vec<_>>(), before);
        // 閉じる・別のプロジェクトに替わる
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        s.click(&mut d, tr!("閉じる"));
        assert!(!s.ui.is_open());
        s.ui.start(&s.ctx.clone(), &d, &ids, new);
        s.ui.leave_project();
        s.frame(&mut d, vec![]);
        assert!(s.ui.found_counts().is_none() && s.texts.is_empty());
    }

    /// 開いたときの一覧: 前の場所と「選ぶ...」。探している間に中止すると、この一覧に戻る。直ったもの（右クリックから・1 つずつ選んで）は
    /// 一覧から消え、全部直ると閉じる
    #[test]
    fn list_of_missing_media() {
        let (t, mut d, ids) = moved("list");
        let new = t.0.join("new");
        let mut s = Screen::new();
        s.ui.open(&d, &[]);
        assert!(!s.ui.is_open());
        s.ui.open(&d, &lost(&d.editor.project));
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        let was = path(&d, &ids[3]).display().to_string();
        for x in [tf!("{} 個の素材のファイルが見つかりません", 4).as_str(), "d.wav", was.as_str(), tr!("フォルダから探す..."), tr!("閉じる")] {
            assert!(s.has(x), "「{x}」がない: {:?}", s.texts);
        }
        assert_eq!(s.texts.iter().filter(|x| x.0 == tr!("選ぶ...")).count(), 4);
        // 探している間の中止: 一覧に戻る
        s.ui.start(&s.ctx.clone(), &d, &ids, new.clone());
        let job = s.ui.list.as_mut().unwrap().job.as_mut().unwrap();
        // 終わっても受け取らないように、別の入れ物に替えておく
        job.done = Arc::default();
        let progress = job.progress.clone();
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        s.click(&mut d, tr!("中止"));
        assert!(progress.cancelled() && s.ui.found_counts().is_none() && s.has(tr!("フォルダから探す...")));
        // 1 つずつ直す: 直ったものは一覧から消える。違うファイルは確かめてから
        s.ui.use_file(&mut d, &ids[0], &new.join("1").join("a.wav")).unwrap();
        (0..2).for_each(|_| s.frame(&mut d, vec![]));
        assert!(s.has(&tf!("{} 個の素材のファイルが見つかりません", 3)) && !s.has("a.wav"));
        for id in &ids[1..] {
            if s.ui.use_file(&mut d, id, &new.join("別の名前.wav")).is_none() {
                (0..3).for_each(|_| s.frame(&mut d, vec![]));
                s.click(&mut d, tr!("このファイルを使う"));
            }
        }
        s.frame(&mut d, vec![]);
        assert!(!s.ui.is_open() && lost(&d.editor.project).is_empty());
        // 外した素材と、元の場所に戻ったファイルの素材も一覧から消える
        assert!(d.undo() && d.undo());
        assert_eq!(lost(&d.editor.project), ids[2..]);
        s.ui.open(&d, &ids[2..]);
        d.apply(Command::RemoveMedia { media_ids: ids[3..].to_vec() }).unwrap();
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        assert!(s.has("c.wav") && !s.has("d.wav"), "{:?}", s.texts);
        wav(&path(&d, &ids[2]), 2, 300);
        let t0 = std::time::Instant::now();
        while s.ui.is_open() {
            assert!(t0.elapsed().as_secs() < 30, "戻った素材が一覧に残っている");
            file_check::invalidate();
            s.frame(&mut d, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// ファイルを指定し直す: 前と同じ中身ならすぐに、違えば違う所を出して確かめてから
    #[test]
    fn picks_one_file() {
        let (t, mut d, ids) = moved("one");
        let new = t.0.join("new");
        let mut s = Screen::new();
        let m = s.ui.use_file(&mut d, &ids[1], &new.join("別の名前.wav")).unwrap();
        assert!(m.contains("b.wav") && m.contains("別の名前.wav") && s.ui.ask.is_none(), "{m}");
        assert_eq!(path(&d, &ids[1]), new.join("別の名前.wav"));
        // 違うファイル: 決めるまで変えない
        let was = path(&d, &ids[2]);
        assert_eq!(s.ui.use_file(&mut d, &ids[2], &new.join("c.wav")), None);
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        assert!(s.has(&tf!("長さ: {} → {}", "0:00:02.00", "0:00:05.00")) && path(&d, &ids[2]) == was);
        s.click(&mut d, tr!("キャンセル"));
        assert!(s.ui.ask.is_none() && path(&d, &ids[2]) == was);
        assert_eq!(s.ui.use_file(&mut d, &ids[2], &new.join("c.wav")), None);
        (0..3).for_each(|_| s.frame(&mut d, vec![]));
        s.click(&mut d, tr!("このファイルを使う"));
        assert_eq!(path(&d, &ids[2]), new.join("c.wav"));
        assert!(s.ui.ask.is_none() && s.msg.contains("c.wav"), "{}", s.msg);
        // 素材にできないファイルは、理由を出して変えない
        let bad = new.join("メモ.wav");
        std::fs::write(&bad, "x").unwrap();
        assert!(s.ui.use_file(&mut d, &ids[3], &bad).is_some() && s.ui.ask.is_none());
        assert_eq!(lost(&d.editor.project), vec![ids[0].clone(), ids[3].clone()]);
    }

    /// 使っている音声のないファイルが混ざっていても、ほかの素材は直す
    #[test]
    fn one_bad_file_does_not_stop_the_rest() {
        let (t, mut d, ids) = moved("bad");
        // a は 2 本目の音声を置いていたことにする
        let m = d.editor.project.media.iter_mut().find(|m| m.id == ids[0]).unwrap();
        let i = m.info.as_mut().unwrap();
        i.audio.push(lemonteavideo_core::AudioInfo { stream_index: 1, ..i.audio[0].clone() });
        m.fingerprint = None;
        let sid = d.seq_id.clone();
        for t in &mut d.editor.project.sequence_mut(&sid).unwrap().tracks {
            for c in &mut t.clips {
                c.source = ClipSource::Media { media_id: ids[0].clone(), stream_index: Some(1) };
            }
        }
        let mut s = Screen::new();
        s.ui.start(&s.ctx.clone(), &d, &ids[..2], t.0.join("new"));
        assert_eq!(s.wait(&mut d), (2, 2, 1));
        let rows = &mut s.ui.list.as_mut().unwrap().rows;
        rows.iter_mut().for_each(|r| r.on = true);
        assert_eq!(RelinkUi::apply_rows(&mut d, rows), Ok(1));
        assert!(rows.len() == 1 && matches!(&rows[0].hit, Hit::Bad(_, e) if e.contains('2')));
        assert_eq!(path(&d, &ids[1]), t.0.join("new").join("別の名前.wav"));
    }
}

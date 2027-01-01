//! 書き出しのキューの画面（`lemonteavideo --queue`）: キューのフォルダ（`export_queue`）の一覧と、上から順の書き出し。
//! 動画編集の「キューに入れる」で送られたものも、ここでプロジェクトファイルを開いて足したものも、同じ一覧に並ぶ。
//! 終わったものは画面を閉じると履歴に移る (上の「履歴」で見る。動画編集から直接書き出したものも並ぶ)。

use crate::export_queue::{self, JobState, QueueJob};
use crate::export_ui::ExportUi;
use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_ui::theme::Pal;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 一覧に出すもの
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Queue,
    History,
}

struct Running {
    path: PathBuf,
    progress: Arc<Mutex<lemonteavideo_render::Progress>>,
    post: Arc<Mutex<Option<(String, f64)>>>,
    cancel: Arc<AtomicBool>,
    pause: Arc<export_queue::Pause>,
    result: Arc<Mutex<Option<Result<lemonteavideo_render::ExportReport, String>>>>,
    started: Instant,
    eta: Mutex<lemonteavideo_media::eta::Eta>,
}

/// 開いて足すプロジェクトの、素材の中間ファイルを作り直している途中
struct Restoring {
    path: PathBuf,
    state: Arc<Mutex<crate::ConvertState>>,
    cancel: Arc<AtomicBool>,
    rx: std::sync::mpsc::Receiver<(lemonteavideo_core::Project, Vec<String>)>,
}

pub struct QueueApp {
    restoring: Option<Restoring>,
    /// 開いている間持つロック（ほかの「キューに入れる」が、立ち上げ直さないように）
    _lock: Option<std::fs::File>,
    jobs: Vec<(PathBuf, QueueJob)>,
    listing: export_queue::Listing,
    /// 画面のサーフェスの設定に失敗したら、次のフレームで設定し直す (lemonteavideo_ui::gpu_errors)
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
    scanned: Option<Instant>,
    running: Option<Running>,
    /// 書き出しを進めているか（1 件終わるたびに次を始める）
    active: bool,
    /// キューの一覧か履歴か
    view: View,
    /// プロジェクトを開いて足すときの、書き出しの画面とそのプロジェクト
    export: ExportUi,
    doc: Option<Doc>,
    message: String,
    /// すべて終わったら PC をシャットダウンする
    shutdown_when_done: bool,
    /// シャットダウンまでの待ち (始めた時刻。「やめる」で取り消せる)
    shutdown_at: Option<Instant>,
    /// 今回「書き出しを始める」から 1 件でも書き出したか
    ran_any: bool,
    use_gpu: bool,
    /// 自己テスト: 終わったら撮って閉じる
    autotest: Option<PathBuf>,
    frames: u32,
    shot: bool,
    /// 書き出し中に閉じるときの確認
    close: lemonteavideo_ui::close_guard::CloseGuard,
}

impl QueueApp {
    pub fn new(lock: Option<std::fs::File>) -> Self {
        let prefs = crate::prefs::Prefs::load();
        // 前に開いたときに終わったもの (閉じたときに移せなかったものも) を履歴に
        export_queue::archive_finished();
        let autotest = std::env::args().skip_while(|a| a != "--autotest").nth(1).map(PathBuf::from);
        if let Some(p) = &autotest {
            crate::dialog_win::set_autotest_out(p.clone());
        }
        crate::state::NO_AUDIO.store(true, Ordering::Relaxed);
        let mut export = ExportUi::default();
        export.queue_only = true;
        export.export_dir = prefs.export_dir.clone();
        // `--queue-add プロジェクト`: そのプロジェクトを開いて足す画面にして始める (自己テストの画面の確認用)
        let add = std::env::args().skip_while(|a| a != "--queue-add").nth(1).map(PathBuf::from);
        let doc = add.and_then(|p| lemonteavideo_core::io::load(&p).ok().filter(|(pr, _)| lemonteavideo_media::large::check_project(pr).is_ok()).map(|(pr, _)| Doc::from_project(pr, Some(p), false)));
        export.open = doc.is_some();
        QueueApp {
            restoring: None,
            _lock: lock,
            jobs: Vec::new(),
            listing: Default::default(),
            surface_retry: Default::default(),
            gpu_recover: Default::default(),
            scanned: None,
            running: None,
            active: std::env::args().any(|a| a == "--queue-start"),
            // `--queue-history`: 履歴を出して始める (自己テストの画面の確認用)
            view: if std::env::args().any(|a| a == "--queue-history") { View::History } else { View::Queue },
            export,
            doc,
            message: String::new(),
            shutdown_when_done: std::env::args().any(|a| a == "--queue-shutdown"),
            shutdown_at: None,
            ran_any: false,
            use_gpu: prefs.gpu_compose,
            autotest,
            frames: 0,
            shot: false,
            close: Default::default(),
        }
    }

    fn rescan(&mut self) {
        if self.scanned.is_none_or(|t| t.elapsed().as_secs_f64() > 1.0) {
            self.listing.update(&mut self.jobs);
            self.scanned = Some(Instant::now());
        }
    }

    fn set_state(&mut self, path: &PathBuf, state: JobState, message: String) {
        if let Some((_, j)) = self.jobs.iter_mut().find(|(p, _)| p == path) {
            j.state = state;
            j.message = message;
            j.finished = if state == JobState::Waiting { String::new() } else { export_queue::now_label() };
            if let Err(e) = export_queue::write(path, j) {
                // 終わったことを残せないまま続けると、次に開いたときにまた書き出す。空きがないなど、続けても失敗しやすいので止める
                self.message = tf!("{e}。キューの書き出しを止めました");
                self.active = false;
            }
        }
    }

    /// 書き出し中のものが終わったら記録し、進めているなら次を始める
    fn step(&mut self) {
        if let Some(r) = &self.running {
            let done = r.result.lock().unwrap().take();
            if let Some(res) = done {
                let (path, cancelled, el) = (r.path.clone(), r.cancel.load(Ordering::Relaxed), r.started.elapsed().saturating_sub(r.pause.paused_for()).as_secs_f64());
                self.running = None;
                match res {
                    Ok(rep) => {
                        if let Some((_, j)) = self.jobs.iter_mut().find(|(p, _)| *p == path) {
                            j.warned = !rep.warnings.is_empty();
                        }
                        self.set_state(&path, JobState::Done, rep.summary(&self.jobs.iter().find(|(p, _)| *p == path).map(|(_, j)| j.settings.output.clone()).unwrap_or_default(), el));
                    }
                    // 閉じるために止めたものは待ちのまま残す (次にキューを開いたとき、はじめから書き出せる)
                    Err(_) if cancelled && self.close.closing() => self.active = false,
                    Err(_) if cancelled => {
                        self.set_state(&path, JobState::Cancelled, tr!("中止しました").into());
                        self.active = false;
                    }
                    Err(e) => self.set_state(&path, JobState::Failed, tf!("書き出せませんでした: {e}")),
                }
            }
        }
        if !self.active || self.running.is_some() {
            return;
        }
        let Some((path, job)) = self.jobs.iter().find(|(_, j)| j.waiting()).cloned() else {
            // 待ちがなくなって終わった: 選んでいればシャットダウンを待ち始める (止めた・中止したときは、ここに来ない)
            self.active = false;
            if self.shutdown_when_done && self.ran_any {
                self.shutdown_at = Some(Instant::now());
            }
            self.ran_any = false;
            return;
        };
        self.ran_any = true;
        let project = match lemonteavideo_core::io::load_from_str(&job.project) {
            Ok((p, _)) => p,
            Err(e) => {
                self.set_state(&path, JobState::Failed, tf!("プロジェクトを読めません: {e}"));
                return;
            }
        };
        let mut s = job.settings.clone();
        s.use_gpu = s.use_gpu && self.use_gpu;
        let post = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(export_queue::Pause::default());
        let progress = Arc::new(Mutex::new(lemonteavideo_render::Progress::default()));
        let result = Arc::new(Mutex::new(None));
        let (p2, post2, c2, pa2, r2) = (progress.clone(), post.clone(), cancel.clone(), pause.clone(), result.clone());
        let project_path = job.project_path.clone();
        std::thread::spawn(move || {
            let r = export_queue::run(&project, project_path, &s, &p2, &post2, &c2, &pa2);
            *r2.lock().unwrap() = Some(r);
        });
        self.running = Some(Running { path, progress, post, cancel, pause, result, started: Instant::now(), eta: Mutex::default() });
    }

    /// プロジェクトファイルを開いて、書き出しの画面 (キューに入れるだけ) を出す
    fn open_project(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter(tr!("プロジェクト"), &["ltvproj"]).pick_file() else { return };
        use lemonteavideo_plugin::import;
        match lemonteavideo_core::io::load(&path).map_err(|e| e.to_string()).and_then(|(p, _)| lemonteavideo_media::large::check_project(&p).map(|_| p)) {
            Ok(mut p) => {
                lemonteavideo_media::vr::read_marks(&mut p);
                if import::missing_count(&p) == 0 {
                    return self.show_opened(p, path, Vec::new());
                }
                // プラグインで読み込んだ素材の中間ファイルがない: 動画編集で開いたときと同じく、元のファイルから作り直す
                let state = Arc::new(Mutex::new(crate::ConvertState { count: import::missing_count(&p), fraction: -1.0, ..Default::default() }));
                let cancel = Arc::new(AtomicBool::new(false));
                let (tx, rx) = std::sync::mpsc::channel();
                let mut progress = crate::ConvertProgress { state: state.clone(), cancel: cancel.clone() };
                let st = state.clone();
                std::thread::spawn(move || {
                    let notes = import::restore_missing_with(&mut p, &lemonteavideo_media::ffmpeg_exe::find(), &mut progress, &mut |i, n, name| {
                        let mut s = st.lock().unwrap();
                        (s.index, s.count, s.name, s.fraction) = (i, n, name.to_string(), -1.0);
                        s.message.clear();
                    });
                    let _ = tx.send((p, notes));
                });
                self.restoring = Some(Restoring { path, state, cancel, rx });
            }
            Err(e) => self.message = tf!("プロジェクトを開けません: {e}"),
        }
    }

    fn show_opened(&mut self, p: lemonteavideo_core::Project, path: PathBuf, notes: Vec<String>) {
        self.message = notes.join("\n");
        self.doc = Some(Doc::from_project(p, Some(path), false));
        self.export.leave_project();
        self.export.open = true;
    }

    /// 中間ファイルを作り直している間の画面。終わったら書き出しの画面を出す
    fn poll_restoring(&mut self, ctx: &egui::Context) {
        let Some(r) = &self.restoring else { return };
        match r.rx.try_recv() {
            Ok((p, notes)) => {
                if let Some(r) = self.restoring.take() {
                    self.show_opened(p, r.path, notes);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                crate::convert_modal(ctx, &r.state, &r.cancel, tr!("プロジェクトを開いています"), tr!("変換して読み込んだ素材の中間ファイルがないので、元のファイルから作り直しています"));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.restoring = None;
                self.message = tr!("開けません: 素材の変換の途中でエラーが起きました").into();
            }
        }
    }

    fn list_ui(&mut self, ui: &mut egui::Ui) {
        let pal = Pal::of(ui);
        let running = self.running.as_ref().map(|r| r.path.clone());
        let mut remove = None;
        let mut again = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("queue-list").num_columns(4).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                ui.label(RichText::new(tr!("状態")).weak());
                ui.label(RichText::new(tr!("名前")).weak());
                ui.label(RichText::new(tr!("保存先")).weak());
                ui.label("");
                ui.end_row();
                for (path, j) in self.jobs.iter().filter(|(_, j)| j.in_queue()) {
                    let now = running.as_ref() == Some(path);
                    if now {
                        let r = self.running.as_ref().unwrap();
                        let p = r.progress.lock().unwrap().clone();
                        let frac = if p.total_frames > 0 { p.frame as f32 / p.total_frames as f32 } else { 0.0 };
                        let text = match r.post.lock().unwrap().clone() {
                            Some((m, _)) => m,
                            None if r.pause.is_on() => tf!("一時停止中 {:.0}%", frac * 100.0),
                            None => format!("{} {:.0}%", p.phase, frac * 100.0),
                        };
                        let bar = ui.add(egui::ProgressBar::new(frac).desired_width(150.0).text(text));
                        if p.phase.starts_with(tr!("映像")) {
                            let el = r.started.elapsed().saturating_sub(r.pause.paused_for()).as_secs_f64();
                            bar.on_hover_text(crate::export_ui::time_text(&p, &mut r.eta.lock().unwrap(), el));
                        }
                    } else {
                        let c = match j.state {
                            JobState::Done if j.warned => pal.warn(),
                            JobState::Done => pal.text_weak(),
                            JobState::Failed | JobState::Cancelled => pal.warn(),
                            JobState::Waiting | JobState::Removed => ui.visuals().text_color(),
                        };
                        ui.colored_label(c, if j.warned && j.state == JobState::Done { tr!("済み (注意あり)") } else { j.state.label() }).on_hover_text(&j.message);
                    }
                    let name = ui.label(&j.label);
                    if !j.message.is_empty() {
                        name.on_hover_text(&j.message);
                    }
                    ui.label(RichText::new(j.settings.output.display().to_string()).small().weak());
                    ui.horizontal(|ui| {
                        if now {
                            let r = self.running.as_ref().unwrap();
                            let paused = r.pause.is_on();
                            if ui.small_button(if paused { tr!("再開") } else { tr!("一時停止") }).on_hover_text(if paused { tr!("一時停止した所から書き出しを続けます") } else { tr!("この書き出しを一時停止します (キューの次の書き出しも始めません)") }).clicked() {
                                r.pause.set(!paused);
                            }
                            if ui.small_button(tr!("中止")).on_hover_text(tr!("この書き出しを止めます (キューの書き出しも止めます)")).clicked() {
                                r.cancel.store(true, Ordering::Relaxed);
                            }
                        } else {
                            if ui.small_button("✕").on_hover_text(tr!("キューの一覧から外します (履歴には残ります。履歴の ✕ で消せます)")).clicked() {
                                remove = Some(path.clone());
                            }
                            if j.state != JobState::Waiting && ui.small_button(tr!("もう一度")).on_hover_text(tr!("待ちに戻して、もう一度書き出す")).clicked() {
                                again = Some(path.clone());
                            }
                        }
                    });
                    ui.end_row();
                }
            });
            if !self.jobs.iter().any(|(_, j)| j.in_queue()) {
                ui.add_space(20.0);
                ui.label(RichText::new(tr!("キューは空です。動画編集の書き出しの画面の「キューに入れる」か、「プロジェクトを開いて足す...」で入れます")).weak());
            }
        });
        if let Some(p) = remove {
            self.to_history(&p);
        }
        if let Some(p) = again {
            self.set_state(&p, JobState::Waiting, String::new());
        }
    }

    /// キューの一覧から履歴に移す (待っていたものは「外した」にする)
    fn to_history(&mut self, path: &PathBuf) {
        if let Some((_, j)) = self.jobs.iter_mut().find(|(p, _)| p == path) {
            if j.state == JobState::Waiting {
                j.state = JobState::Removed;
                j.finished = export_queue::now_label();
            }
            j.history = true;
            if let Err(e) = export_queue::write(path, j) {
                self.message = e;
            }
        }
    }

    /// 履歴の一覧: キューで終わったもの・外したものと、動画編集から直接書き出したもの (新しい順)。
    /// 「もう一度」でキューの待ちに戻す。✕ で履歴から消す (ファイルを消す。書き出したファイルは消さない)
    fn history_ui(&mut self, ui: &mut egui::Ui) {
        let pal = Pal::of(ui);
        let mut items: Vec<&(PathBuf, QueueJob)> = self.jobs.iter().filter(|(_, j)| !j.in_queue()).collect();
        items.sort_by(|a, b| b.1.finished.cmp(&a.1.finished).then_with(|| b.0.cmp(&a.0)));
        let mut delete = None;
        let mut again = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("queue-history").num_columns(6).striped(true).spacing([14.0, 6.0]).show(ui, |ui| {
                for h in [tr!("状態"), tr!("日時"), tr!("書き出し方"), tr!("名前"), tr!("保存先"), ""] {
                    ui.label(RichText::new(h).weak());
                }
                ui.end_row();
                for (path, j) in &items {
                    let c = match j.state {
                        JobState::Failed | JobState::Cancelled => pal.warn(),
                        JobState::Done if j.warned => pal.warn(),
                        JobState::Done | JobState::Removed => pal.text_weak(),
                        JobState::Waiting => ui.visuals().text_color(),
                    };
                    ui.colored_label(c, if j.warned && j.state == JobState::Done { tr!("済み (注意あり)") } else { j.state.label() }).on_hover_text(&j.message);
                    ui.label(RichText::new(&j.finished).small());
                    ui.label(if j.direct { tr!("書き出しの画面") } else { tr!("キュー") });
                    let name = ui.label(&j.label);
                    if !j.message.is_empty() {
                        name.on_hover_text(&j.message);
                    }
                    ui.label(RichText::new(j.settings.output.display().to_string()).small().weak());
                    ui.horizontal(|ui| {
                        if ui.small_button(tr!("もう一度")).on_hover_text(tr!("同じプロジェクトの写しと設定で、キューの待ちに戻します")).clicked() {
                            again = Some(path.clone());
                        }
                        if ui.small_button("✕").on_hover_text(tr!("履歴から消します (書き出したファイルは消しません)")).clicked() {
                            delete = Some(path.clone());
                        }
                    });
                    ui.end_row();
                }
            });
            if items.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(tr!("履歴はまだありません。キューで終わったものはキューの画面を閉じると、動画編集の書き出しの画面で書き出したものは終わったときに、ここに入ります")).weak());
            }
        });
        if let Some(p) = delete {
            if let Err(e) = std::fs::remove_file(&p) {
                self.message = tf!("履歴から消せません: {e}");
            }
            self.jobs.retain(|(q, _)| *q != p);
        }
        if let Some(p) = again {
            // 一覧の履歴のものはプロジェクトの写しを持たないので、ファイルから読む
            match (export_queue::read(&p), self.jobs.iter_mut().find(|(q, _)| *q == p)) {
                (Some(full), Some((_, j))) => {
                    *j = full;
                    j.history = false;
                    j.direct = false;
                    j.warned = false;
                    // 前に書き出したあとで、同じ名前に新しいものを作っていることがある
                    if j.settings.output.exists() {
                        self.message = format!("{}: {}", j.settings.output.display(), tr!("同じ名前のファイルがあります。書き出すと上書きします"));
                    }
                    self.set_state(&p, JobState::Waiting, String::new());
                    self.view = View::Queue;
                }
                _ => self.message = tr!("履歴のファイルを読めません").into(),
            }
        }
    }
}

impl Drop for QueueApp {
    /// 閉じたら、終わったものを履歴に移す (書き出し中のものは待ちのまま残る)
    fn drop(&mut self) {
        if self.autotest.is_none() || std::env::var_os("LEMONTEAVIDEO_QUEUE_DIR").is_some() {
            export_queue::archive_finished();
        }
    }
}

impl eframe::App for QueueApp {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    /// 最小化しているときの窓の大きさを覚えない
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        lemonteavideo_ui::save_window(storage);
    }

    /// `ui` の前に毎回呼ばれる。最小化している間はこれだけが呼ばれるので、書き出しの進行とシャットダウンの待ちはここで進める
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.rescan();
        self.step();
        self.close.logic(ctx, self.running.is_some() && self.autotest.is_none());
        if self.shutdown_at.is_some_and(|t0| t0.elapsed().as_secs_f64() >= SHUTDOWN_WAIT) {
            self.shutdown_at = None;
            self.shutdown_when_done = false;
            shutdown(self.autotest.is_some());
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(if self.running.is_some() { 200 } else { 1000 }));
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.surface_retry.tick(ctx, frame);
        self.gpu_recover.tick(ctx, frame);
        self.poll_restoring(ctx);
        if self.close.dialog(ctx, tr!("書き出し中です。終了すると中止します (キューには待ちのまま残り、次に開いたときに、はじめから書き出せます)。")) {
            self.active = false;
            if let Some(r) = &self.running {
                r.cancel.store(true, Ordering::Relaxed);
            }
        }
        let waiting = self.jobs.iter().filter(|(_, j)| j.waiting()).count();
        let in_history = self.jobs.iter().filter(|(_, j)| !j.in_queue()).count();
        egui::Panel::top("queue-top").show(root, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // キューの一覧と履歴の切り替え
                ui.selectable_value(&mut self.view, View::Queue, RichText::new(tr!("キュー")).strong());
                ui.selectable_value(&mut self.view, View::History, RichText::new(tf!("履歴 ({in_history})")).strong())
                    .on_hover_text(tr!("終わったもの (キューの画面を閉じると移ります)・キューから外したもの・動画編集の書き出しの画面で書き出したもの"));
                ui.separator();
                if ui.button(tr!("プロジェクトを開いて足す...")).on_hover_text(tr!("プロジェクトファイルを開き、タイムラインと書き出しの設定を選んでキューに入れます")).clicked() {
                    self.open_project();
                }
                ui.separator();
                if !self.active {
                    if ui.add_enabled(waiting > 0, lemonteavideo_ui::theme::primary_button(ui, &tf!("書き出しを始める ({waiting} 件)"))).clicked() {
                        self.active = true;
                        self.ran_any = false;
                    }
                } else if ui.button(tr!("止める")).on_hover_text(tr!("今の書き出しが終わったら、次を始めずに止めます")).clicked() {
                    self.active = false;
                    self.ran_any = false;
                }
                // 一時停止: 今の書き出しをその場で止める (再開で続ける)
                if let Some(r) = &self.running {
                    let paused = r.pause.is_on();
                    if ui.button(if paused { tr!("再開") } else { tr!("一時停止") }).on_hover_text(if paused { tr!("一時停止した所から書き出しを続けます") } else { tr!("今の書き出しをその場で一時停止します (映像はおよそ 1 秒以内に止まります)") }).clicked() {
                        r.pause.set(!paused);
                    }
                }
                let finished = self.jobs.iter().filter(|(p, j)| j.in_queue() && j.state != JobState::Waiting && Some(p) != self.running.as_ref().map(|r| &r.path)).count();
                if ui.add_enabled(finished > 0, egui::Button::new(tr!("済んだものを履歴へ"))).on_hover_text(tr!("済み・失敗・中止のものを、今すぐ履歴に移します (閉じたときにも自動で移ります)")).clicked() {
                    export_queue::archive_finished();
                    self.scanned = None;
                }
            });
            ui.checkbox(&mut self.shutdown_when_done, tr!("すべて終わったら PC をシャットダウンする"))
                .on_hover_text(tr!("キューの書き出しがすべて終わったら、60 秒待ってから PC をシャットダウンします (待っている間に取りやめられます)。止めた・中止したときはシャットダウンしません"));
            if let Some(t0) = self.shutdown_at {
                let left = SHUTDOWN_WAIT - t0.elapsed().as_secs_f64();
                ui.horizontal(|ui| {
                    ui.colored_label(Pal::of(ui).warn(), tf!("すべて終わりました。{:.0} 秒後に PC をシャットダウンします", left.max(0.0).ceil()));
                    if ui.button(tr!("やめる")).clicked() {
                        self.shutdown_at = None;
                    }
                });
            }
            ui.label(RichText::new(tr!("入れた時点のプロジェクトと設定で、上から順に書き出します。閉じてもキューは残ります")).small().weak());
            if !self.message.is_empty() {
                ui.colored_label(Pal::of(ui).warn(), &self.message);
            }
            ui.add_space(4.0);
        });
        // プロジェクトを開いて足す: 書き出しの画面 (タイムラインを選んで「キューに入れる」)
        let mut close = false;
        if let Some(doc) = self.doc.as_mut() {
            self.export.use_gpu = self.use_gpu;
            egui::Panel::bottom("queue-add").show(root, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let name = doc.path.as_ref().and_then(|p| p.file_name()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.label(tf!("足すプロジェクト: {name} (書き出しの設定の窓で、タイムラインを選んで「キューに入れる」)"));
                    if !self.export.open && ui.button(tr!("書き出しの設定を開く")).clicked() {
                        self.export.open = true;
                    }
                    if ui.button(tr!("閉じる")).on_hover_text(tr!("このプロジェクトから足すのをやめます (キューに入れたものは残ります)")).clicked() {
                        close = true;
                    }
                });
                ui.add_space(4.0);
            });
            self.export.show(ctx, doc);
            if let Some(d) = self.export.remember.take() {
                // 保存先を変えたフォルダを覚える (動画編集の書き出しの画面と同じ設定。ほかの項目を古い値で上書きしないよう、読み直してから書く)
                self.export.export_dir = d.clone();
                let mut p = crate::prefs::Prefs::load();
                p.export_dir = d;
                p.save();
            }
            if let Some(m) = self.export.last_message.take() {
                self.message = m;
                self.scanned = None;
            }
        }
        if close {
            self.doc = None;
            self.export.open = false;
        }
        // 一覧 (上下の帯のあとに置く)
        egui::CentralPanel::default().show(root, |ui| match self.view {
            View::Queue => self.list_ui(ui),
            View::History => self.history_ui(ui),
        });
        // 自己テスト: 書き出しが終わったら撮って閉じる
        if let Some(out) = self.autotest.clone() {
            self.frames += 1;
            let idle = !self.active && self.running.is_none();
            if !self.shot && self.frames > if self.doc.is_some() { 90 } else { 5 } && (idle || self.frames > 20000) {
                self.shot = true;
                for (_, j) in &self.jobs {
                    println!("autotest: [キュー] {} {}: {}", j.state.label(), j.label, j.message);
                }
                ctx.request_screenshot(move |img| {
                    crate::save_png(&out, &img);
                    std::process::exit(0);
                });
            }
        }
    }
}

/// キューの画面を開く（`main` から）。すでに開いていれば何もしないで終わる
pub fn run() -> eframe::Result<()> {
    let lock = match std::fs::create_dir_all(export_queue::dir()).ok().and_then(|_| export_queue::open_lock().ok()) {
        Some(f) => Some(f),
        None => {
            eprintln!("キューの画面はすでに開いています");
            return Ok(());
        }
    };
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_icon(Arc::new(lemonteavideo_ui::app_icon())).with_inner_size([1100.0, 640.0]).with_title(tf!("書き出しのキュー - {}", lemonteavideo_ui::APP_TITLE)),
        ..Default::default()
    };
    let autotest = std::env::args().any(|a| a == "--autotest");
    lemonteavideo_ui::remember_window(&mut options, "queue", autotest);
    lemonteavideo_ui::wgpu_backend(&mut options);
    // この窓が落ちると、書き出し中のものも止まる
    lemonteavideo_ui::gpu_recover::enable(tr!("書き出しのキュー"), None);
    eframe::run_native(
        "lemonteavideo-queue",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::load_window(cc.storage);
            crate::install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            // 受け取り先のない GPU のエラーで落とさない (この窓が落ちると、書き出し中のものも止まる)
            #[cfg(not(ltv_legacy))]
            if let Some(rs) = &cc.wgpu_render_state {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("書き出しのキュー"));
            }
            Ok(Box::new(QueueApp::new(lock)))
        }),
    )
}

/// シャットダウンまで待つ秒数
const SHUTDOWN_WAIT: f64 = 60.0;

/// PC をシャットダウンするコマンド
#[cfg(windows)]
fn shutdown_command() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let exe = std::env::var_os("SystemRoot").map(|r| std::path::PathBuf::from(r).join("System32").join("shutdown.exe")).unwrap_or_else(|| "shutdown.exe".into());
    let mut cmd = std::process::Command::new(exe);
    // (XP の shutdown.exe の資料にあるのは「-s -t」の形だけ。今の Windows は、どちらでもよい)
    let args = if lemonteavideo_core::edition::LEGACY { ["-s", "-t", "0"] } else { ["/s", "/t", "0"] };
    cmd.args(args).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// 管理者の権限なしで頼めるもの（保存していない書類があれば、macOS はそこで止まる）
#[cfg(not(windows))]
fn shutdown_command() -> std::process::Command {
    let mut cmd;
    if cfg!(target_os = "macos") {
        cmd = std::process::Command::new("osascript");
        cmd.args(["-e", "tell application \"System Events\" to shut down"]);
    } else {
        cmd = std::process::Command::new("systemctl");
        cmd.arg("poweroff");
    }
    cmd
}

/// PC をシャットダウンする。自己テストでは実行せずに書くだけ
fn shutdown(autotest: bool) {
    if autotest || std::env::var_os("LEMONTEAVIDEO_NO_SHUTDOWN").is_some() {
        println!("autotest: [キュー] シャットダウンする (自己テストなので実行しない)");
        return;
    }
    let _ = shutdown_command().spawn();
}

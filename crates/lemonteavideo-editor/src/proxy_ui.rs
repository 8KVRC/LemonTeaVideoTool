//! プロキシの作成（アプリ内）・手動での選択・外す。
//!
//! 作成は `lemonteavideo_media::proxy::create_many`（H.265 の .mkv。解像度・音声は環境設定）を別スレッドで実行する。
//! GPU に割り振って同時に作り（GPU 1 台につき 1 本、デコーダーを複数持つ GPU だけその数。`proxy::decoder_count`）、できたものから素材にプロキシとして登録する
//! （規約の場所 `Proxies/<名前>_Proxy.mkv`。素材の隣に書けなければ、環境設定で決めたフォルダ）。

use crate::state::{Doc, media_name};
use eframe::egui::{self, RichText};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{ProxyAlpha, ProxyOrigin, ProxyRef};
use lemonteavideo_media::proxy::{Created, Event as MakeEvent, ProxySettings};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

enum Event {
    /// (素材 ID, できたプロキシと、焼き込んである映像の処理の印・透明の情報の持ち方)
    Done(String, Result<(PathBuf, Option<String>, Option<ProxyAlpha>), String>),
    Finished,
}

/// 作っている項目
#[derive(Clone, Default)]
struct Running {
    /// 使っているエンコーダー（「NVENC 1 (…)」など）
    encoder: String,
    progress: f64,
}

/// 別スレッドと共有する進み具合
#[derive(Default)]
struct Shared {
    /// 使うエンコーダー（調べ終わるまで空）
    encoders: Vec<String>,
    /// 項目ごと: 作っている途中なら Some
    running: Vec<Option<Running>>,
    /// 終わった数
    done: usize,
}

struct Job {
    /// 始めたときのプロジェクト（`Doc::id`。別のプロジェクトを開いたら、できたものを登録しない。素材 ID は 1 から順の番号なので、
    /// 別のプロジェクトの違う素材と重なる）
    doc_id: u64,
    /// (素材 ID, 表示名, 作り始めたときの元のファイル)
    items: Vec<(String, String, String)>,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Event>,
    made: usize,
    /// `made` のうち、素材の隣に書けないので環境設定のフォルダに作ったもの
    spare: usize,
    errors: Vec<String>,
}

/// プロキシを作る対象か: 動画 (静止画でない) で、元素材があり、プロキシ (のファイル) がまだないもの
/// (今の映像の処理 (インターレース解除など) と違う処理で作ったプロキシと、透過付きの素材で透明の情報のないプロキシは、
/// ないものとして作り直す)。
/// 「ファイル > プロキシをまとめて作成 (数)」の数と、実際に作るものをそろえるために共通にする
pub fn needs_proxy(m: &lemonteavideo_core::Media) -> bool {
    m.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| !v.still)
        && !m.proxy_ready(|p| crate::file_check::exists(p))
        && crate::file_check::exists(&m.path)
        // プロキシのファイルそのものを素材にしたものは、さらにプロキシを作らない
        && !lemonteavideo_core::io::looks_like_proxy_file(std::path::Path::new(&m.path))
}

#[derive(Default)]
pub struct ProxyUi {
    job: Option<Job>,
    /// 前の作成で作れなかったもの（閉じるまで一覧を出す）
    failed: Vec<String>,
}

impl ProxyUi {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 試験用: 素材 `id` のプロキシを作っている途中にする。返したものを呼ぶと、できて終わったことになる。中止を頼まれたかも返す
    #[cfg(test)]
    pub fn test_job(&mut self, doc: &Doc, id: &str, made: PathBuf) -> (impl FnOnce() + use<>, Arc<AtomicBool>) {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { doc_id: doc.id, items: vec![(id.into(), "a".into(), doc.editor.project.media(id).map(|m| m.path.clone()).unwrap_or_default())], shared: Default::default(), cancel: cancel.clone(), rx, made: 0, spare: 0, errors: Vec::new() });
        let id = id.to_string();
        let done = move || {
            tx.send(Event::Done(id, Ok((made, None, None)))).unwrap();
            tx.send(Event::Finished).unwrap();
        };
        (done, cancel)
    }

    /// 作成中なら中止する (途中のファイルは作成のスレッドが消す)
    pub fn cancel(&self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 素材 `ids` のプロキシを、あっても作り直す（同じ名前で録り直した・書き直した素材など、中身が古いとき）
    pub fn remake(&mut self, doc: &mut Doc, ids: &[String]) -> String {
        if self.job.is_some() {
            return tr!("プロキシを作成中です").into();
        }
        // 先に外す（できるまでは、元の素材で編集する。前のファイルを読んだままにしない）
        let cmds = ids.iter().filter(|id| doc.editor.project.media(id).is_some_and(|m| m.proxy.is_some())).map(|id| Command::SetProxy { media_id: id.clone(), proxy: None }).collect();
        if let Err(e) = doc.apply_batch(cmds) {
            return e;
        }
        self.begin(doc, Some(ids), true)
    }

    /// プロキシのない動画素材（`ids` が None なら全部）のプロキシを作り始める
    pub fn start(&mut self, doc: &Doc, ids: Option<&[String]>) -> String {
        self.begin(doc, ids, false)
    }

    fn begin(&mut self, doc: &Doc, ids: Option<&[String]>, again: bool) -> String {
        if self.job.as_ref().is_some_and(|j| j.doc_id != doc.id) {
            return tr!("前のプロジェクトのプロキシの作成を片付けています。少し待ってからもう一度作成してください").into();
        }
        if self.job.is_some() {
            return tr!("プロキシを作成中です").into();
        }
        let p = &doc.editor.project;
        let targets: Vec<(String, PathBuf, String)> = p
            .media
            .iter()
            .filter(|m| ids.is_none_or(|ids| ids.contains(&m.id)))
            .filter(|m| needs_proxy(m))
            .map(|m| (m.id.clone(), PathBuf::from(&m.path), media_name(p, &m.id)))
            .collect();
        if targets.is_empty() {
            return tr!("プロキシを作る素材がありません (動画で、元素材があり、プロキシがまだないもの)").into();
        }
        // 前の映像の処理で作ったプロキシがある素材は、規約の場所にあっても作り直す
        let force = again || targets.iter().any(|t| p.media(&t.0).is_some_and(|m| m.proxy.is_some()));
        let (tx, rx) = channel();
        let shared = Arc::new(Mutex::new(Shared { running: vec![None; targets.len()], ..Default::default() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let items = targets.iter().map(|t| (t.0.clone(), t.2.clone(), t.1.to_string_lossy().into_owned())).collect();
        let (sh, can) = (shared.clone(), cancel.clone());
        std::thread::spawn(move || {
            let ff = lemonteavideo_media::builder::find_ffmpeg();
            let settings = ProxySettings::load();
            let paths: Vec<PathBuf> = targets.iter().map(|t| t.1.clone()).collect();
            let tx = Mutex::new(tx);
            let slots = Mutex::new(Vec::new());
            lemonteavideo_media::proxy::create_many(&ff, &paths, &settings, force, &can, &|e| match e {
                MakeEvent::Slots(v) => {
                    sh.lock().unwrap().encoders = v.iter().map(|s| s.label()).collect();
                    *slots.lock().unwrap() = v;
                }
                MakeEvent::Start { item, slot } => {
                    let encoder = slots.lock().unwrap().get(slot).map(|s| s.label()).unwrap_or_default();
                    sh.lock().unwrap().running[item] = Some(Running { encoder, progress: 0.0 });
                }
                MakeEvent::Progress { item, frac } => {
                    if let Some(r) = sh.lock().unwrap().running[item].as_mut() {
                        r.progress = frac;
                    }
                }
                MakeEvent::Done { item, result } => {
                    {
                        let mut s = sh.lock().unwrap();
                        s.running[item] = None;
                        s.done += 1;
                    }
                    // 印はできたファイルから読む（作っている間に処理を変えたり、既にあったものを使ったりしても、中身と食い違わない）
                    let result = result.map(|(Created::Made(p) | Created::Existing(p))| {
                        let fx = lemonteavideo_media::proxy::read_fx(&p);
                        let alpha = lemonteavideo_media::matte::alpha_of_proxy(&p);
                        (p, fx, alpha)
                    });
                    let _ = tx.lock().unwrap().send(Event::Done(targets[item].0.clone(), result));
                }
            });
            let _ = tx.lock().unwrap().send(Event::Finished);
        });
        let n = self.job.insert(Job { doc_id: doc.id, items, shared, cancel, rx, made: 0, spare: 0, errors: Vec::new() }).items.len();
        tf!("{n} 個の素材のプロキシを作成します")
    }

    /// 進み具合の表示と、できたプロキシの登録
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        if !self.failed.is_empty() && self.job.is_none() {
            let mut close = false;
            egui::Window::new(tf!("作れなかったプロキシ ({})", self.failed.len())).collapsible(true).anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0]).show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    ui.set_width(420.0);
                    for e in &self.failed {
                        ui.add(egui::Label::new(RichText::new(e).small()).wrap());
                    }
                });
                ui.horizontal(|ui| {
                    close = ui.button(tr!("閉じる")).clicked();
                    ui.label(RichText::new(tr!("作れなかった素材は元素材で編集できます")).small().weak());
                });
            });
            if close {
                self.failed.clear();
            }
        }
        let Some(job) = &mut self.job else { return };
        if job.doc_id != doc.id {
            // 前のプロジェクトのもの: 止めて、片付くのを待つだけ（できたものは今のプロジェクトに登録しない）
            job.cancel.store(true, Ordering::Relaxed);
            if job.rx.try_iter().any(|e| matches!(e, Event::Finished)) {
                self.job = None;
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        let mut finished = false;
        while let Ok(ev) = job.rx.try_recv() {
            match ev {
                Event::Done(id, Ok((p, source_fx, alpha))) => {
                    let spare = lemonteavideo_core::io::spare_proxy_dir().is_some_and(|d| p.starts_with(d));
                    let alpha = alpha.filter(|_| doc.editor.project.media(&id).is_some_and(|m| m.has_alpha()));
                    let proxy = ProxyRef { path: p.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx, alpha };
                    // ユーザーの操作ではないので、履歴に載せない。書き出し中でも登録する (書き出しは、始めたときの写しで動いている)
                    let source = job.items.iter().find(|x| x.0 == id).map(|x| x.2.clone()).unwrap_or_default();
                    if !doc.editor.register_proxy(&id, &source, &proxy) {
                        if doc.editor.project.media(&id).is_some() {
                            job.errors.push(tf!("{}: 作っている間に別のファイルになったので、使いません", media_name(&doc.editor.project, &id)));
                        }
                    } else {
                        doc.sync();
                        job.made += 1;
                        job.spare += spare as usize;
                    }
                }
                Event::Done(id, Err(e)) => {
                    if !job.cancel.load(Ordering::Relaxed) {
                        job.errors.push(format!("{}: {e}", media_name(&doc.editor.project, &id)));
                    }
                }
                Event::Finished => finished = true,
            }
        }
        if finished {
            *msg = if job.errors.is_empty() {
                tf!("プロキシを {} 個作成しました", job.made)
            } else {
                // 一覧は別の窓に（素材の数だけの行を状態の行に出さない）
                tf!("プロキシを {} 個作成しました。作れなかったもの: {} 個", job.made, job.errors.len())
            };
            if let Some(d) = lemonteavideo_core::io::spare_proxy_dir().filter(|_| job.spare > 0) {
                *msg += &tf!(" (うち {n} 個は、素材の隣に書けないので次のフォルダに作りました: {dir})", n = job.spare, dir = d.display());
            }
            self.failed = std::mem::take(&mut job.errors);
            if job.cancel.load(Ordering::Relaxed) {
                *msg = tf!("プロキシの作成を中止しました ({} 個作成済み)", job.made);
            }
            self.job = None;
            return;
        }
        let n = job.items.len();
        let (encoders, running, done) = {
            let s = job.shared.lock().unwrap();
            let running: Vec<(usize, Running)> = s.running.iter().enumerate().filter_map(|(i, r)| r.clone().map(|r| (i, r))).collect();
            (s.encoders.clone(), running, s.done)
        };
        egui::Window::new(tr!("プロキシを作成")).collapsible(true).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0]).show(ctx, |ui| {
            let all = (done as f64 + running.iter().map(|r| r.1.progress).sum::<f64>()) / n as f64;
            ui.label(tf!("{done} / {n} 個 完了"));
            ui.add(egui::ProgressBar::new(all as f32).show_percentage().desired_width(360.0));
            if encoders.is_empty() && lemonteavideo_core::edition::GPU {
                ui.label(RichText::new(tr!("使える GPU のエンコーダーを調べています…")).small().weak());
            }
            for (i, r) in &running {
                ui.label(RichText::new(format!("{}  ({})", job.items.get(*i).map(|x| x.1.as_str()).unwrap_or(""), r.encoder)).small());
                ui.add(egui::ProgressBar::new(r.progress as f32).desired_width(360.0).desired_height(6.0));
            }
            ui.label(RichText::new(tr!("編集を続けられます。できたものから使われます")).small().weak());
            if !job.errors.is_empty() {
                ui.colored_label(Pal::of(ui).warn(), tf!("作れなかったもの {} 個", job.errors.len()));
            }
            if ui.button(tr!("中止")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

/// プロキシのファイルを手動で選ぶ
pub fn pick_proxy(doc: &mut Doc, media_id: &str) -> Option<String> {
    let start = doc.editor.project.media(media_id).map(|m| lemonteavideo_core::io::conventional_proxy_path(std::path::Path::new(&m.path))).and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let mut dlg = rfd::FileDialog::new().set_title(tr!("プロキシのファイルを選ぶ")).add_filter(tr!("動画"), &["mov", "mp4", "mkv", "webm", "avi", "mxf"]);
    if let Some(d) = start.filter(|d| d.exists()) {
        dlg = dlg.set_directory(d);
    }
    let p = dlg.pick_file()?;
    // 元素材と長さが大きく違うものは間違いの可能性が高い
    let src_dur = doc.editor.project.media(media_id).and_then(|m| m.info.as_ref()).map(|i| i.duration.as_f64());
    let warn = match (lemonteavideo_media::probe::probe(&p), src_dur) {
        (Ok(info), Some(d)) if (info.duration.as_f64() - d).abs() > 1.0 => tf!(" (注意: 長さが元素材と {:.1} 秒違います)", info.duration.as_f64() - d),
        (Err(e), _) => return Some(tf!("プロキシにできません: {e}")),
        (Ok(info), _) if lemonteavideo_media::large::check_media(&p, &info).is_err() => return lemonteavideo_media::large::check_media(&p, &info).err(),
        _ => String::new(),
    };
    let alpha = lemonteavideo_media::proxy::carries_alpha(doc.editor.project.media(media_id).and_then(|m| m.info.as_ref()), &p);
    let proxy = Some(ProxyRef { path: p.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Manual, source_fx: lemonteavideo_media::proxy::read_fx(&p), alpha });
    Some(match doc.apply(Command::SetProxy { media_id: media_id.to_string(), proxy }) {
        Ok(_) => tf!("プロキシを設定しました: {}{warn}", p.display()),
        Err(e) => e,
    })
}

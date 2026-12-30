//! 「協力者に渡す」と「協力依頼者に返す」の画面。入れるものは `lemonteavideo_core::collab` が決める。
//!
//! - 協力者に渡す: 既定は ZIP (無圧縮。プロジェクト・プロキシ・プロキシのない素材)。「指定フォルダにコピー」も選べる。
//!   どちらでも「プロキシがある場合でも、動画素材の本体も入れる」で、プロキシのある動画の元の素材も入れられる
//! - 協力依頼者に返す: 既定は ZIP (無圧縮。プロジェクト・足した素材・足したプラグインとフォントのメモ)。
//!   「指定フォルダにコピー」も選べる
//!
//! 作る前に、入れるものと予想サイズを出す。受け取った側は ZIP を展開して、中のプロジェクトを開く。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::Project;
use lemonteavideo_core::collab::{self, Bundle, FileKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    /// 協力者に渡す
    Handover,
    /// 協力依頼者に返す
    GiveBack,
}

impl Which {
    fn title(self) -> &'static str {
        match self {
            Which::Handover => tr!("協力者に渡す"),
            Which::GiveBack => tr!("協力依頼者に返す"),
        }
    }
}

/// 作る前の確認の窓
struct Dialog {
    which: Which,
    /// 指定フォルダにコピー（false は ZIP。無圧縮）
    to_folder: bool,
    /// 動画素材の本体も入れる（渡すときだけ。ZIP でもフォルダでも）
    originals: bool,
    /// 登録した自作のトランジション・文字の出し方も入れるか、その名前・ファイル・入れるか
    own: bool,
    list: Vec<(String, PathBuf, bool)>,
    project: Project,
    bundle: Bundle,
    /// 中のプロジェクトのファイル名
    project_name: String,
}

impl Dialog {
    fn rebuild(&mut self) {
        if self.which == Which::Handover {
            self.bundle = collab::handover(&self.project, self.originals);
            crate::plugin_trust_ui::bundle_ai_plugins(&mut self.bundle, &self.project, false);
        }
        let own: Vec<PathBuf> = self.list.iter().filter(|x| self.own && x.2).map(|x| x.1.clone()).collect();
        self.bundle.add_transitions(&own);
    }

    fn stem(&self) -> String {
        Path::new(&self.project_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

struct Job {
    which: Which,
    dest: PathBuf,
    to_folder: bool,
    total: u64,
    done: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

#[derive(Default)]
pub struct PackageUi {
    dialog: Option<Dialog>,
    job: Option<Job>,
}

impl PackageUi {
    pub fn busy(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.result.lock().unwrap().is_none())
    }

    /// 作っている途中のものを中止する
    pub fn cancel(&self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 別のプロジェクトに替わる: 前のプロジェクトの中身で作る確認の窓を閉じる（作り始めたものは写しなので続ける）
    pub fn leave_project(&mut self) {
        self.dialog = None;
    }

    /// 確認の窓を開く。開けないときは知らせる文を返す
    pub fn open(&mut self, doc: &Doc, which: Which) -> Option<String> {
        if self.busy() {
            return Some(tf!("{}のファイルを作成中です", which.title()));
        }
        let project = doc.editor.project.clone();
        let mut bundle = match which {
            Which::Handover => collab::handover(&project, false),
            Which::GiveBack => match collab::give_back(&project) {
                Ok(b) => b,
                Err(e) => return Some(e),
            },
        };
        // AI が作ったプラグインはソースコードと一緒に入れる (返すときは足したものだけ)
        crate::plugin_trust_ui::bundle_ai_plugins(&mut bundle, &project, which == Which::GiveBack);
        let project_name = doc.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr!("プロジェクト.ltvproj").into());
        let list = crate::own_tr::files().into_iter().map(|(name, file)| (name, file, true)).collect();
        self.dialog = Some(Dialog { which, to_folder: false, originals: false, own: false, list, project, bundle, project_name });
        None
    }

    /// 自己テスト用: 窓の選択を変える
    pub fn autotest_set(&mut self, to_folder: bool, originals: bool) {
        if let Some(d) = &mut self.dialog {
            d.to_folder = to_folder;
            d.originals = originals;
            // 登録した自作のトランジションがあれば、選ぶ欄も開く
            d.own = originals;
            d.rebuild();
        }
    }

    /// 自己テスト用: 窓の今の選択のまま、ファイルの場所を選ばずに作る
    pub fn autotest_create(&mut self, dest: PathBuf) {
        if let Some(d) = self.dialog.take() {
            self.start(d, dest);
        }
    }

    /// 自己テスト用: 作り終わっていれば結果
    pub fn autotest_result(&mut self) -> Option<Result<String, String>> {
        let r = self.job.as_ref()?.result.lock().unwrap().take();
        if r.is_some() {
            self.job = None;
        }
        r
    }

    fn start(&mut self, mut d: Dialog, dest: PathBuf) {
        let total = d.bundle.total_size();
        let job = Job { which: d.which, dest: dest.clone(), to_folder: d.to_folder, total, done: Arc::default(), cancel: Arc::default(), result: Arc::default() };
        let (done, cancel, result) = (job.done.clone(), job.cancel.clone(), job.result.clone());
        std::thread::spawn(move || {
            let mut progress = |n: u64| {
                done.fetch_add(n, Ordering::Relaxed);
                !cancel.load(Ordering::Relaxed)
            };
            // 同じ HDD の中で写すものは、読むのと書くのを交互に (同時だと、ヘッドが行き来して半分の速さも出ない)
            let to = if d.to_folder { &dest } else { dest.parent().unwrap_or(&dest) };
            d.bundle.mark_same_hdd(&|f| lemonteavideo_media::drive_queue::same_hdd(f, to));
            let r = if d.to_folder { collab::write_folder(&d.bundle, &d.project_name, &dest, &mut progress).map(|()| dest.clone()) } else { collab::write_zip(&d.bundle, &d.project_name, &dest, dos_now(), &mut progress) };
            let r = r.map(|made| {
                let b = &d.bundle;
                let what = if d.to_folder { tr!("フォルダにコピーしました") } else { tr!("ZIP を作成しました") };
                let mut msg = tf!("{}: {what}: {} (ファイル {} 個, {})", d.which.title(), made.display(), b.files.len() + 1 + b.notes.len(), fmt_size(b.total_size()));
                if !b.notes.is_empty() {
                    msg += &tf!("\n追加したプラグイン {} 個・フォント {} 個のメモ ({}) を同封しました", b.added_plugins.len(), b.added_fonts.len(), lemonteavideo_i18n::tr(collab::NOTE_NAME));
                }
                if !b.skipped.is_empty() {
                    msg += &tf!("\n見つからず入れられなかった素材 {} 個:\n{}", b.skipped.len(), b.skipped.join("\n"));
                }
                msg
            });
            *result.lock().unwrap() = Some(r);
        });
        self.job = Some(job);
    }

    pub fn show(&mut self, ctx: &egui::Context, msg: &mut String) {
        self.show_dialog(ctx);
        let Some(job) = &self.job else { return };
        let finished = job.result.lock().unwrap().take();
        if let Some(r) = finished {
            *msg = match r {
                Ok(m) => m,
                Err(e) => tf!("{}: 作成できませんでした: {e}", job.which.title()),
            };
            self.job = None;
            return;
        }
        let done = job.done.load(Ordering::Relaxed);
        egui::Window::new(job.which.title()).id(egui::Id::unique("package_progress")).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(tf!("{} に{}...", job.dest.display(), if job.to_folder { tr!("コピー中") } else { tr!("書き込み中") }));
            // 写し終えて、ディスクまで書き終えるのを待っているとき
            let text = if job.total > 0 && done >= job.total { tr!("仕上げ中...").to_string() } else { format!("{} / {}", fmt_size(done), fmt_size(job.total)) };
            ui.add(egui::ProgressBar::new(if job.total > 0 { done as f32 / job.total as f32 } else { 0.0 }).text(text));
            if ui.button(tr!("キャンセル")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.dialog else { return };
        let mut open = true;
        let mut create = false;
        let mut close = false;
        egui::Window::new(d.which.title()).id(egui::Id::unique("package_dialog")).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            // 渡し方 (ZIP / フォルダ) と、入れるもの (動画素材の本体) は別の選択なので、見出しを分けて並べる
            ui.label(RichText::new(tr!("渡し方")).strong());
            let mut changed = false;
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut d.to_folder, false, tr!("ZIP を作る")).on_hover_text(tr!("圧縮はしません (動画はほとんど小さくならないので、速さを優先)")).changed();
                changed |= ui.radio_value(&mut d.to_folder, true, tr!("指定フォルダにコピー")).changed();
            });
            if d.which == Which::Handover || !d.list.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(tr!("入れるもの")).strong());
            }
            if d.which == Which::Handover {
                changed |= ui.checkbox(&mut d.originals, tr!("プロキシがある場合でも、動画素材の本体も入れる")).on_hover_text(tr!("プロキシのある動画の、元の素材も入れる (ZIP でもフォルダでも。大きくなります)")).changed();
                ui.label(RichText::new(tr!("書き出しも協力者に行ってもらう場合は、オンにしてください。オフのままだと、協力者の PC では、プロキシの画質で書き出されます")).small().weak());
            }
            if !d.list.is_empty() {
                changed |= ui.checkbox(&mut d.own, tf!("登録した自作のトランジション・文字の出し方も入れる ({} 個)", d.list.len())).on_hover_text(tr!("このパソコンに登録したもののファイルも入れます。受け取った人は、開いたプロジェクトのエフェクトの一覧から使えます。プロジェクトで使っているものは、入れなくても渡ります")).changed();
                if d.own {
                    egui::ScrollArea::vertical().id_salt("package_transitions").max_height(150.0).show(ui, |ui| {
                        for (name, _, on) in &mut d.list {
                            ui.horizontal(|ui| {
                                ui.add_space(20.0);
                                changed |= ui.checkbox(on, name.as_str()).changed();
                            });
                        }
                    });
                }
            }
            if changed {
                d.rebuild();
            }
            ui.separator();
            let b = &d.bundle;
            let count = |k: FileKind| {
                let (n, s) = b.count(k);
                if n == 0 { tr!("なし").to_string() } else { tf!("{n} 個 ({})", fmt_size(s)) }
            };
            // 1 列目 (項目の名前) の幅は一番長い名前に固定する (「本体も入れる」の切り替えで名前が変わっても、表が横にずれないように)
            let label_w = [tr!("素材 (プロキシのないもの)"), tr!("素材 (本体を含む)"), tr!("足した LUT (.cube)"), tr!("足した素材")]
                .iter()
                .map(|t| ui.fonts_mut(|f| f.layout_no_wrap(t.to_string(), egui::TextStyle::Body.resolve(ui.style()), egui::Color32::WHITE).size().x))
                .fold(0.0f32, f32::max);
            egui::Grid::new("package_contents").num_columns(2).spacing([16.0, 4.0]).min_col_width(label_w).show(ui, |ui| {
                ui.label(tr!("プロジェクト"));
                ui.label(&d.project_name);
                ui.end_row();
                match d.which {
                    Which::Handover => {
                        ui.label(tr!("プロキシ"));
                        ui.label(count(FileKind::Proxy));
                        ui.end_row();
                        ui.label(if d.originals { tr!("素材 (本体を含む)") } else { tr!("素材 (プロキシのないもの)") });
                        ui.label(count(FileKind::Media));
                        ui.end_row();
                        if b.count(FileKind::Lut).0 > 0 {
                            ui.label("LUT (.cube)").on_hover_text(tr!("色補正で使っている LUT のファイル。受け取った人の PC でも同じ色になります"));
                            ui.label(count(FileKind::Lut));
                            ui.end_row();
                        }
                    }
                    Which::GiveBack => {
                        // 数は素材だけ (一緒に入れるプロキシは数えない)。大きさはプロキシを含める
                        let n = b.files.iter().filter(|f| f.kind == FileKind::Added && !f.rel.starts_with("Added/Proxies/") && !f.rel.starts_with("Added/LUTs/")).count();
                        let (_, size) = b.count(FileKind::Added);
                        ui.label(tr!("足した素材"));
                        ui.label(if n == 0 { tr!("なし").to_string() } else { tf!("{n} 個 ({})", fmt_size(size)) });
                        ui.end_row();
                        let luts = b.files.iter().filter(|f| f.rel.starts_with("Added/LUTs/")).count();
                        if luts > 0 {
                            ui.label(tr!("足した LUT (.cube)"));
                            ui.label(tf!("{luts} 個"));
                            ui.end_row();
                        }
                        ui.label(tr!("メモ"));
                        if b.notes.is_empty() {
                            ui.label(tr!("プラグイン・フォントの追加はありません"));
                        } else {
                            ui.label(tf!("{} (プラグイン {} 個・フォント {} 個)", lemonteavideo_i18n::tr(collab::NOTE_NAME), b.added_plugins.len(), b.added_fonts.len()));
                        }
                        ui.end_row();
                    }
                }
                if !b.ai_plugins.is_empty() {
                    ui.label(tr!("AI が作ったプラグイン")).on_hover_text(tr!("プロジェクトで使っている、AI が作った LTV プラグイン (DLL とソースコード)。受け取った人は開いたときに信頼するかを聞かれ、ソースコードを確かめられます"));
                    ui.label(tf!("{} ({}・ソースコード付き)", b.ai_plugins.join(tr!("、")), fmt_size(b.count(FileKind::Plugin).1)));
                    ui.end_row();
                }
                if b.count(FileKind::Transition).0 > 0 {
                    ui.label(tr!("自作のトランジション・文字の出し方"));
                    ui.label(count(FileKind::Transition));
                    ui.end_row();
                }
                ui.label(RichText::new(tr!("予想サイズ")).strong());
                ui.label(RichText::new(fmt_size(b.total_size())).strong());
                ui.end_row();
            });
            for t in &b.refused_plugins {
                ui.colored_label(ui.visuals().warn_fg_color, t);
            }
            if !b.added_plugins.is_empty() || !b.added_fonts.is_empty() {
                ui.collapsing(tr!("追加したプラグインとフォント"), |ui| {
                    for (id, name) in &b.added_plugins {
                        ui.label(if name.is_empty() { id.clone() } else { format!("{name} ({id})") });
                    }
                    for f in &b.added_fonts {
                        ui.label(tf!("フォント: {f}"));
                    }
                });
            }
            if b.stale_proxies > 0 {
                ui.label(RichText::new(tf!("プロキシが今の映像の設定と合わない素材 {} 個は、素材そのものを入れます (小さくしたいときは、プロキシを作り直してから渡してください)", b.stale_proxies)).small());
            }
            if !b.skipped.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color, tf!("見つからない素材・LUT {} 個は入れません", b.skipped.len()));
                ui.collapsing(tr!("見つからない素材・LUT"), |ui| {
                    for s in &b.skipped {
                        ui.label(RichText::new(s).small());
                    }
                });
            }
            ui.add_space(4.0);
            let note = match (d.which, d.originals, d.to_folder) {
                (Which::Handover, false, false) => tr!("動画の元の素材は入れません。受け取った人は ZIP を展開して、中のプロジェクトを開きます"),
                (Which::Handover, false, true) => tr!("動画の元の素材は入れません。受け取った人は、コピーしたフォルダの中のプロジェクトを開きます"),
                (Which::Handover, true, false) => tr!("受け取った人は ZIP を展開して、中のプロジェクトを開きます"),
                (Which::Handover, true, true) => tr!("受け取った人は、コピーしたフォルダの中のプロジェクトを開きます"),
                (Which::GiveBack, ..) => tr!("元の PC でこのプロジェクトを開くと、渡された素材は元の場所に戻ります。足した素材は ZIP (フォルダ) の中から使います"),
            };
            ui.label(RichText::new(note).small().weak());
            if d.which == Which::Handover && d.project.media.iter().any(|m| lemonteavideo_plugin::song::original(m).is_some()) {
                ui.label(RichText::new(tr!("作曲プロジェクトは、代わりの音声 (WavPack) を入れます。返してもらったプロジェクトを元の PC で開くと、元の作曲プロジェクトにつながります")).small().weak());
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                create = ui.button(if d.to_folder { tr!("コピー先のフォルダを選んで作成...") } else { tr!("ZIP の保存先を選んで作成...") }).clicked();
                close = ui.button(tr!("キャンセル")).clicked();
            });
        });
        if close || !open {
            self.dialog = None;
            return;
        }
        if create {
            let d = self.dialog.take().unwrap();
            let dest = if d.to_folder {
                rfd::FileDialog::new().set_title(tf!("{}: コピー先のフォルダ (空のフォルダを選んでください)", d.which.title())).pick_folder()
            } else {
                let suffix = if d.which == Which::Handover { tr!("協力者用") } else { tr!("返却") };
                rfd::FileDialog::new().set_title(tf!("{}: ZIP の保存先", d.which.title())).add_filter("ZIP", &["zip"]).set_file_name(format!("{}_{suffix}.zip", d.stem())).save_file()
            };
            match dest {
                Some(dest) => self.start(d, dest),
                // 選ぶのをやめたら窓に戻る
                None => self.dialog = Some(d),
            }
        }
    }
}

/// 大きさの表示（1 GB 以上は GB、それより小さければ MB）
pub fn fmt_size(b: u64) -> String {
    if b >= 1_000_000_000 { format!("{:.1} GB", b as f64 / 1e9) } else { format!("{:.1} MB", b as f64 / 1e6) }
}

/// 今の日時（ZIP の中のファイルの日時。MS-DOS の形式）
fn dos_now() -> (u16, u16) {
    #[cfg(windows)]
    {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
        collab::dos_time(t.wYear, t.wMonth as u8, t.wDay as u8, t.wHour as u8, t.wMinute as u8, t.wSecond as u8)
    }
    #[cfg(not(windows))]
    collab::dos_time(1980, 1, 1, 0, 0, 0)
}

/// 自己テスト (`--autotest-collab`): 渡す窓 (ZIP・ZIP + 本体) を撮り、本体を入れた ZIP を作って中を確かめる。
/// 続けて、渡した記録から最後の素材を外して (協力者が足したことにする。保存はしない) 返す窓を撮り、返す ZIP を作る。
/// ZIP は出力の画像と同じフォルダに作る。true で終わり
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut Doc, ui: &mut PackageUi, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &Path, done: &Arc<AtomicBool>) -> bool {
    let shot = |n: Option<&str>| {
        let p = match n {
            Some(n) => out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy())),
            None => out.to_path_buf(),
        };
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let zip_path = |n: &str| out.with_file_name(format!("{}_{n}.zip", out.file_stem().unwrap_or_default().to_string_lossy()));
    let is_done = done.load(Ordering::Acquire);
    let wait = |memo: &Vec<f64>, s: f64| el > memo.first().copied().unwrap_or(0.0) + s;
    let list = |p: &Path| {
        // Windows の tar で中を並べる（展開できるかも確かめる）
        match std::process::Command::new(Path::new(&std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join("tar.exe")).arg("-tvf").arg(p).output() {
            Ok(o) => {
                for l in String::from_utf8_lossy(&o.stdout).lines() {
                    println!("autotest: [協力] {}: {l}", p.file_name().unwrap_or_default().to_string_lossy());
                }
                if !o.status.success() {
                    println!("autotest: [協力] tar で読めない: {}", String::from_utf8_lossy(&o.stderr));
                }
            }
            Err(e) => println!("autotest: [協力] tar を起動できない: {e}"),
        }
    };
    match *stage {
        0 => {
            doc.set_playing(false);
            if let Some(m) = ui.open(doc, Which::Handover) {
                println!("autotest: [協力] 渡す窓を開けない: {m}");
                return true;
            }
            *memo = vec![el];
            *stage = 1;
        }
        1 if wait(memo, 1.5) => {
            shot(Some("handover"));
            *stage = 2;
        }
        2 if is_done => {
            ui.autotest_set(false, true);
            *memo = vec![el];
            *stage = 3;
        }
        3 if wait(memo, 1.0) => {
            shot(Some("handover_originals"));
            *stage = 4;
        }
        4 if is_done => {
            ui.autotest_set(false, true);
            ui.autotest_create(zip_path("handover"));
            *stage = 5;
        }
        5 => {
            if let Some(r) = ui.autotest_result() {
                println!("autotest: [協力] {}", r.as_ref().unwrap_or_else(|e| e));
                list(&zip_path("handover"));
                // 協力者が最後の素材を足したことにする
                let mut rec = collab::handover(&doc.editor.project, false).project.collaboration.unwrap_or_default();
                rec.media.pop();
                doc.editor.project.collaboration = Some(rec);
                if let Some(m) = ui.open(doc, Which::GiveBack) {
                    println!("autotest: [協力] 返す窓を開けない: {m}");
                    return true;
                }
                *memo = vec![el];
                *stage = 6;
            }
        }
        6 if wait(memo, 1.5) => {
            shot(None);
            *stage = 7;
        }
        7 if is_done => {
            ui.autotest_create(zip_path("giveback"));
            *stage = 8;
        }
        8 => {
            if let Some(r) = ui.autotest_result() {
                println!("autotest: [協力] {}", r.as_ref().unwrap_or_else(|e| e));
                list(&zip_path("giveback"));
                doc.editor.project.collaboration = None;
                return true;
            }
        }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

//! 「HTML に書き出す」の画面: アニメーション・タイムラインを、ブラウザーで見られるページのフォルダにする。
//! 書き出しそのものは `lemonteavideo_render::html`、設定は core の `html`（プロジェクトに 1 つ。書き出し直すときに同じ設定を使う）。
//!
//! 使っている画像・動画・音・フォントは、裏で調べて出す（長いタイムラインでは少しかかる）。

use crate::export_dest;
use crate::state::{Doc, media_name};
use eframe::egui::{self, RichText};
use lemonteavideo_core::Project;
use lemonteavideo_core::animation::Rgba;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::html::{Cap, HtmlImage, HtmlSettings, HtmlSound, HtmlVideo, ImageFormat};
use lemonteavideo_render::html::{HtmlReport, HtmlSpec, HtmlSurvey, HtmlTarget, MIX, SoundKind, export_html, plan_media, image_size, is_empty, is_ours, survey, target_size};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

/// 書き出す前の窓
struct Dialog {
    target: HtmlTarget,
    set: HtmlSettings,
    /// 出すフォルダ
    dir: PathBuf,
    /// 調べたもの（調べたときのプロジェクトの版と）
    seen: Option<(u64, Result<HtmlSurvey, String>)>,
    asked: Option<(u64, Receiver<Result<HtmlSurvey, String>>)>,
}

/// 書き出し中
struct Job {
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    /// 済んだ割合と、していること
    now: Arc<Mutex<(f64, String)>>,
    done: Receiver<Result<HtmlReport, String>>,
}

#[derive(Default)]
pub struct HtmlUi {
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// できあがったもの（知らせの窓）
    made: Option<(PathBuf, HtmlReport)>,
    /// 選んだフォルダ（次からの保存先）
    last: Option<PathBuf>,
    /// 映像の合成に GPU を使う（環境設定。毎フレーム App が設定する）
    pub use_gpu: bool,
    /// 記憶した書き出しのフォルダ（環境設定の export_dir）
    pub export_dir: String,
}

/// 書き出すものの名前
fn name_of<'a>(p: &'a Project, t: &HtmlTarget) -> Option<&'a str> {
    match t {
        HtmlTarget::Animation(id) => p.animation(id).map(|a| a.name.as_str()),
        HtmlTarget::Timeline(id) => p.sequence(id).map(|s| s.name.as_str()),
    }
}

/// フォルダ `parent` の中に作る、`name` のページのフォルダ。同じ名前のほかのものがあれば、番号を付ける。
/// 前に書き出したページは、`again` なら同じ所に（上書き）、違えばこれにも番号を付ける
fn place(parent: &Path, name: &str, again: bool) -> PathBuf {
    let stem = export_dest::file_stem(name).unwrap_or_else(|| "HTML".into());
    let free = |d: &PathBuf| is_empty(d) || (again && is_ours(d));
    let all = std::iter::once(parent.join(&stem)).chain((2..10000).map(|n| parent.join(format!("{stem} ({n})"))));
    all.into_iter().find(free).unwrap_or_else(|| parent.join(&stem))
}

/// 長い辺の上限の表記（解像度の呼び名は、16:9 のとき）
fn cap_label(c: Cap) -> String {
    match c {
        0 => tr!("元の大きさのまま").into(),
        c => tf!("{} (長い辺 {c})", crate::labels::resolution_label(c, c * 9 / 16)),
    }
}

/// 動画の上限の表記
fn video_cap_label(c: Cap) -> String {
    if c == 0 { tr!("ソースに合わせる").into() } else { cap_label(c) }
}

fn sound_label(k: SoundKind) -> &'static str {
    match k {
        SoundKind::Opus => "Opus",
        SoundKind::Flac => tr!("FLAC (ロスレス)"),
        SoundKind::WavPack => tr!("WavPack (ロスレス)"),
    }
}

/// 色のボタンと「透明」
fn color(ui: &mut egui::Ui, c: &mut Option<Rgba>, first: Rgba) {
    let mut v = c.unwrap_or(first);
    ui.add_enabled_ui(c.is_some(), |ui| {
        ui.spacing_mut().interact_size.x = 54.0;
        ui.color_edit_button_srgba_unmultiplied(&mut v.0);
    });
    v.0[3] = 255;
    let mut clear = c.is_none();
    ui.checkbox(&mut clear, tr!("透明"));
    *c = (!clear).then_some(v);
}

/// 名前（長ければ省き、乗せると全部出す）と、大きさなど。`warn` があれば注意の色で添える
fn name_cell(ui: &mut egui::Ui, name: &str, detail: &str, warn: Option<&str>) {
    ui.vertical(|ui| {
        ui.set_width(230.0);
        ui.add(egui::Label::new(name).truncate()).on_hover_text(name);
        if !detail.is_empty() {
            ui.label(RichText::new(detail).small().weak());
        }
        if let Some(w) = warn {
            ui.label(RichText::new(w).small().color(ui.visuals().warn_fg_color));
        }
    });
}

/// 画面の真ん中に出す窓
fn window<'a>(ctx: &egui::Context, title: &'a str, id: &'static str) -> egui::Window<'a> {
    egui::Window::new(title).id(egui::Id::unique(id)).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).collapsible(false).resizable(false)
}

fn head(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).strong());
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).small().weak());
}

/// 長い辺の上限を選ぶ欄。`none` は、決めていないとき（None）の名前
fn cap_combo(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, cap: &mut Option<Cap>, width: f32, none: &str, label: fn(Cap) -> String) {
    let text = |c: Option<Cap>| c.map_or_else(|| none.to_string(), label);
    egui::ComboBox::from_id_salt(id).width(width).selected_text(text(*cap)).show_ui(ui, |ui| {
        let own = cap.filter(|c| !HtmlSettings::CAPS.contains(c));
        for c in std::iter::once(None).chain(HtmlSettings::CAPS.into_iter().chain(own).map(Some)) {
            ui.selectable_value(cap, c, text(c));
        }
    });
}

impl HtmlUi {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// 書き出しの途中なら中止する
    pub fn cancel(&self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 別のプロジェクトに替わる: 前のプロジェクトのものを書き出す窓を閉じる（書き出し中のものは写しなので続ける）
    pub fn leave_project(&mut self) {
        (self.dialog, self.made) = (None, None);
    }

    /// 窓を開く。開けないときは知らせる文を返す
    pub fn open(&mut self, doc: &Doc, target: HtmlTarget) -> Option<String> {
        if self.busy() {
            return Some(tr!("HTML に書き出しています。終わるまでお待ちください").into());
        }
        let p = &doc.editor.project;
        let name = name_of(p, &target)?;
        let parent = self.last.clone().filter(|d| d.is_dir()).unwrap_or_else(|| {
            let mine = PathBuf::from(&self.export_dir);
            export_dest::default_dir(Some(&mine), export_dest::videos_dir(), doc.path.as_deref())
        });
        let dir = place(&parent, name, true);
        self.made = None;
        self.dialog = Some(Dialog { target, set: p.html.as_deref().cloned().unwrap_or_else(HtmlSettings::fresh), dir, seen: None, asked: None });
        None
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        self.show_dialog(ctx, doc, msg);
        self.show_job(ctx, msg);
        self.show_made(ctx);
    }

    fn start(&mut self, project: Arc<Project>, target: HtmlTarget, set: HtmlSettings, dir: PathBuf) {
        let (tx, done) = channel();
        let job = Job { dir: dir.clone(), cancel: Arc::default(), now: Arc::default(), done };
        let (cancel, now, gpu) = (job.cancel.clone(), job.now.clone(), self.use_gpu);
        std::thread::spawn(move || {
            let mut spec = HtmlSpec::new(target, dir, lemonteavideo_media::builder::find_ffmpeg(), set);
            spec.cancel = Some(cancel);
            if gpu {
                // 作れなければ CPU で合成する
                spec.gpu = lemonteavideo_render::gpu::Gpu::headless().ok();
            }
            let r = export_html(&project, &spec, &mut |k, what| *now.lock().unwrap() = (k, what.into()));
            let _ = tx.send(r.map_err(|e| format!("{e:#}")));
        });
        self.job = Some(job);
    }

    fn show_job(&mut self, ctx: &egui::Context, msg: &mut String) {
        let Some(job) = &self.job else { return };
        if let Ok(r) = job.done.try_recv() {
            match r {
                Ok(r) => {
                    *msg = tf!("HTML に書き出しました: {}", job.dir.display());
                    self.made = Some((job.dir.clone(), r));
                }
                Err(_) if job.cancel.load(Ordering::Relaxed) => *msg = tr!("HTML への書き出しを中止しました").into(),
                Err(e) => *msg = tf!("HTML に書き出せませんでした: {e}"),
            }
            self.job = None;
            return;
        }
        let (k, what) = job.now.lock().unwrap().clone();
        window(ctx, tr!("HTML に書き出す"), "html_progress").show(ctx, |ui| {
            ui.set_width(420.0);
            ui.add(egui::Label::new(job.dir.display().to_string()).wrap());
            ui.add(egui::ProgressBar::new(k as f32).text(if what.is_empty() { format!("{:.0}%", k * 100.0) } else { format!("{what} {:.0}%", k * 100.0) }));
            if job.cancel.load(Ordering::Relaxed) {
                ui.label(tr!("中止しています..."));
            } else if ui.button(tr!("キャンセル")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    fn show_made(&mut self, ctx: &egui::Context) {
        let Some((dir, r)) = &self.made else { return };
        let (mut open, mut close) = (true, false);
        window(ctx, tr!("HTML に書き出しました"), "html_made").open(&mut open).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.add(egui::Label::new(dir.display().to_string()).wrap());
            hint(ui, tf!("ファイル {} 個 ・ {}。フォルダごと渡すか、ウェブサイトに置いてください (index.html がページです)", r.files, crate::package_ui::fmt_size(r.bytes)));
            for n in &r.notes {
                ui.colored_label(ui.visuals().warn_fg_color, n);
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("ブラウザーで開く")).clicked() {
                    open_page(&dir.join("index.html"));
                }
                if ui.button(tr!("フォルダを開く")).clicked() {
                    crate::plugin_trust_ui::open_folder(dir);
                }
                close = ui.button(tr!("閉じる")).clicked();
            });
        });
        if close || !open {
            self.made = None;
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        let Some(d) = &mut self.dialog else { return };
        let p = doc.shared();
        let Some(name) = name_of(&p, &d.target).map(String::from) else {
            // 書き出すものが消えた
            self.dialog = None;
            return;
        };
        d.look(ctx, &p, doc.editor.revision);
        let (mut open, mut close, mut go, mut pick) = (true, false, false, false);
        let high = (ctx.content_rect().height() - 220.0).max(160.0);
        window(ctx, tr!("HTML に書き出す"), "html_dialog").open(&mut open).show(ctx, |ui| {
            ui.set_width(580.0);
            egui::ScrollArea::vertical().max_height(high).show(ui, |ui| {
                ui.label(RichText::new(&name).heading());
                hint(ui, tr!("ブラウザーで見られるページのフォルダを作ります。線と塗りと文字は、見る人の画面の解像度で描くので、大きくしても粗くなりません"));
                d.motion(ui, &p);
                match &d.seen {
                    None => {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!("使っている素材を調べています..."));
                        });
                    }
                    Some((_, Err(e))) => drop(ui.colored_label(ui.visuals().error_fg_color, e)),
                    Some((_, Ok(s))) => {
                        let s = s.clone();
                        d.pictures(ui, &p, &s);
                        d.films(ui, &p, &s);
                        d.sounds(ui, &p, &s);
                        fonts(ui, &s);
                        for n in &s.notes {
                            ui.add_space(4.0);
                            ui.colored_label(ui.visuals().warn_fg_color, n);
                        }
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(tr!("保存先"));
                pick = ui.button(tr!("変更...")).clicked();
                if is_ours(&d.dir) && ui.button(tr!("新しいフォルダにする")).on_hover_text(tr!("名前に番号を付けて、前の書き出しを残します")).clicked() {
                    d.dir = place(d.dir.parent().unwrap_or(Path::new("")), &name, false);
                }
            });
            ui.add(egui::Label::new(d.dir.display().to_string()).wrap());
            if is_ours(&d.dir) {
                ui.colored_label(ui.visuals().warn_fg_color, tr!("前に書き出したページがあります。上書きします"));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let ready = matches!(d.seen, Some((_, Ok(_))));
                go = ui.add_enabled(ready, egui::Button::new(tr!("書き出す"))).clicked();
                close = ui.button(tr!("キャンセル")).clicked();
            });
        });
        if pick {
            let from = d.dir.ancestors().skip(1).find(|a| a.is_dir()).unwrap_or(Path::new("")).to_path_buf();
            if let Some(f) = rfd::FileDialog::new().set_title(tr!("HTML の保存先のフォルダ")).set_directory(from).pick_folder() {
                self.last = f.parent().filter(|_| is_ours(&f)).map(Path::to_path_buf).or(Some(f.clone()));
                // 空のフォルダ・前に書き出したフォルダは、そのまま使う。ほかは、中に新しいフォルダを作る
                d.dir = if is_ours(&f) || (is_empty(&f) && f.parent().is_some()) { f } else { place(&f, &name, true) };
            }
        }
        if !(close || !open || go) {
            return;
        }
        let d = self.dialog.take().unwrap();
        // 選んだものは、書き出さずに閉じても、プロジェクトに残す
        if p.html.as_deref().cloned().unwrap_or_else(HtmlSettings::fresh) != d.set {
            if let Err(e) = doc.apply(Command::SetHtmlSettings { settings: Some(Box::new(d.set.clone())) }) {
                *msg = e;
                return;
            }
        }
        if go {
            self.start(doc.shared(), d.target, d.set, d.dir);
        }
    }
}

impl Dialog {
    /// 使っている素材を、裏で調べる（プロジェクトが変わったら、調べ直す）
    fn look(&mut self, ctx: &egui::Context, p: &Arc<Project>, revision: u64) {
        if let Some((rev, rx)) = &self.asked {
            match rx.try_recv() {
                Ok(r) => (self.seen, self.asked) = (Some((*rev, r)), None),
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(50)),
                Err(_) => (self.seen, self.asked) = (Some((*rev, Err(tr!("素材を調べられませんでした").into()))), None),
            }
        }
        if self.asked.is_none() && self.seen.as_ref().is_none_or(|s| s.0 != revision) {
            let (tx, rx) = channel();
            let (p, t, ctx) = (p.clone(), self.target.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(survey(&p, &t).map_err(|e| format!("{e:#}")));
                ctx.request_repaint();
            });
            self.asked = Some((revision, rx));
        }
    }

    /// 上限を決めていないときの名前と、長い辺（タイムライン設定・アニメーションの解像度）
    fn whole(&self, p: &Project) -> (String, Cap) {
        let (w, h) = target_size(p, &self.target).unwrap_or((1920, 1080));
        let size = crate::labels::resolution_label(w, h);
        let name = match self.target {
            HtmlTarget::Animation(_) => tf!("アニメーションに合わせる ({size})"),
            HtmlTarget::Timeline(_) => tf!("タイムライン設定に合わせる ({size})"),
        };
        (name, w.max(h))
    }

    /// 動きと色
    fn motion(&mut self, ui: &mut egui::Ui, p: &Project) {
        let set = &mut self.set;
        let (rate, animation) = match &self.target {
            HtmlTarget::Animation(id) => (p.animation(id).map(|a| a.frame_rate), true),
            HtmlTarget::Timeline(id) => (p.sequence(id).map(|s| s.settings.frame_rate), false),
        };
        let fps = crate::labels::fps_label(rate.unwrap_or(lemonteavideo_core::Rational::integer(24)));
        head(ui, tr!("動き"));
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut set.limit_fps, false, tr!("画面の更新に合わせる")).on_hover_text(tr!("見る人の画面の更新の速さ (60 Hz・120 Hz など) で、なめらかに動かします"));
            ui.radio_value(&mut set.limit_fps, true, tf!("{fps} に制限する")).on_hover_text(tr!("コマごとに動かします。描くのは、いつも画面の更新 1 回につき 1 回までなので、余分に描くことはありません"));
        });
        let mut again = set.repeat.unwrap_or(animation);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("終わりまで来たら"));
            // 押して変えたときだけ覚える（決めていないときの値は、アニメーションとタイムラインで違う）
            let a = ui.radio_value(&mut again, true, tr!("くり返す")).changed();
            let b = ui.radio_value(&mut again, false, tr!("最後の絵で止まる")).changed();
            if a || b {
                set.repeat = Some(again);
            }
        });
        let first = HtmlSettings::default();
        ui.horizontal(|ui| {
            if animation {
                ui.label(tr!("紙の色"));
                color(ui, &mut set.paper, first.paper.unwrap());
                ui.add_space(16.0);
            } else {
                ui.label(tr!("何もない所の色")).on_hover_text(tr!("タイムラインに何も置いていない所と、透過のある素材の後ろに見える色。「透明」にすると、ページの後ろが見えます"));
                color(ui, &mut set.empty, first.empty.unwrap());
                ui.add_space(16.0);
            }
            ui.label(tr!("まわりの色")).on_hover_text(tr!("ブラウザーの窓と絵の割合が違うときに、絵の外に見える所の色"));
            color(ui, &mut set.around, first.around.unwrap());
        });
    }

    fn pictures(&mut self, ui: &mut egui::Ui, p: &Project, s: &HtmlSurvey) {
        if s.images.is_empty() {
            return;
        }
        let (own, long) = self.whole(p);
        let set = &mut self.set;
        head(ui, tr!("画像"));
        ui.horizontal(|ui| {
            ui.label(tr!("解像度の上限"));
            cap_combo(ui, "html-image-cap", &mut set.image_cap, 260.0, &own, cap_label);
        });
        hint(ui, tr!("これより大きい画像は縮めて入れます (見る人の PC と回線の負担を減らすため)。JPEG・WebP・AVIF は、縮める必要がなければそのまま入れます。ほかは AVIF にします"));
        egui::Grid::new("html-images").num_columns(3).spacing([10.0, 6.0]).show(ui, |ui| {
            for id in &s.images {
                let Some(m) = p.media(id) else { continue };
                let size = image_size(m).unwrap_or((1, 1));
                let mut own = set.images.get(id).copied().unwrap_or_default();
                // 入れる大きさと形式
                let plan = plan_media(m, own, set.image_cap.unwrap_or(long), long);
                let now = if plan.keep { tr!("そのまま").to_string() } else { format!("{} {}x{}", plan.ext.to_uppercase(), plan.size.0, plan.size.1) };
                name_cell(ui, &media_name(p, id), &format!("{}x{} → {now}", size.0, size.1), own.format.is_rare().then(|| tr!("対応していないブラウザーあり")));
                egui::ComboBox::from_id_salt(("html-image", id)).width(120.0).selected_text(own.format.label()).show_ui(ui, |ui| {
                    for f in ImageFormat::ALL.into_iter().filter(|f| lemonteavideo_core::edition::WEBP_JXL || matches!(f, ImageFormat::Auto | ImageFormat::Avif)) {
                        let r = ui.selectable_value(&mut own.format, f, f.label());
                        match f {
                            ImageFormat::WebpLossless => drop(r.on_hover_text(tr!("ロゴや文字の入った絵など、にじませたくないものに"))),
                            f if f.is_rare() => drop(r.on_hover_text(tr!("まだ表示できないブラウザーがあります"))),
                            _ => {}
                        }
                    }
                });
                cap_combo(ui, ("html-image-cap", id), &mut own.cap, 170.0, tr!("全体と同じ"), cap_label);
                ui.end_row();
                if own == HtmlImage::default() {
                    set.images.remove(id);
                } else {
                    set.images.insert(id.clone(), own);
                }
            }
        });
    }

    fn films(&mut self, ui: &mut egui::Ui, p: &Project, s: &HtmlSurvey) {
        if !s.baked && s.floats.is_empty() {
            return;
        }
        let (own, _) = self.whole(p);
        let set = &mut self.set;
        head(ui, tr!("動画"));
        ui.horizontal_wrapped(|ui| {
            let vp8 = set.is_vp8();
            if ui.radio(set.video == HtmlVideo::Av1 && !vp8, tr!("2018 年～: AV1")).clicked() {
                set.set_video(HtmlVideo::Av1);
            }
            if ui.radio(set.video == HtmlVideo::Vp9 && !vp8, tr!("2013 年～: VP9")).on_hover_text(tr!("AV1 を GPU で作れない古い PC 向けです")).clicked() {
                set.set_video(HtmlVideo::Vp9);
            }
            if ui.radio(vp8, tr!("2008 年～: VP8")).on_hover_text(tr!("CPU だけの古い PC でも、VP9 の 8 倍ほど速く作れます。透過もできます")).clicked() {
                set.set_vp8();
            }
        });
        ui.horizontal(|ui| {
            ui.label(tr!("解像度の上限"));
            cap_combo(ui, "html-video-cap", &mut set.video_cap, 260.0, &own, video_cap_label);
        });
        hint(ui, tr!("文字とアニメーションは、動画に入れずに、上に重ねて描きます"));
        egui::Grid::new("html-videos").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            for id in &s.videos {
                let Some(m) = p.media(id) else { continue };
                let size = image_size(m).map(|(w, h)| format!("{w}x{h}")).unwrap_or_default();
                let float = s.floats.contains(id);
                let clear = if float || (!set.black() && s.open.contains(id)) {
                    if set.is_vp8() { tr!("透過のまま、VP8 で作ります") } else { tr!("透過のまま、VP9 で作ります (AV1 は透過に対応していないため)") }
                } else if s.open.contains(id) && m.has_alpha() {
                    tr!("透けて見える所は、「何もない所の色」の黒になります")
                } else {
                    ""
                };
                name_cell(ui, &media_name(p, id), &if clear.is_empty() { size } else { format!("{size}  {clear}") }, None);
                let mut own = set.videos.get(id).copied();
                cap_combo(ui, ("html-video-cap", id), &mut own, 170.0, tr!("全体と同じ"), video_cap_label);
                ui.end_row();
                match own {
                    Some(c) => drop(set.videos.insert(id.clone(), c)),
                    None => drop(set.videos.remove(id)),
                }
            }
        });
    }

    fn sounds(&mut self, ui: &mut egui::Ui, p: &Project, s: &HtmlSurvey) {
        if s.sounds.is_empty() {
            return;
        }
        let set = &mut self.set;
        head(ui, tr!("音声"));
        ui.horizontal(|ui| {
            ui.label("Opus");
            for k in HtmlSettings::OPUS {
                ui.radio_value(&mut set.opus_kbps, k, format!("{k} kbps"));
            }
        });
        if s.sounds.iter().all(|s| s.lossless.is_none()) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut set.sound, HtmlSound::Opus, tr!("すべて Opus"));
            ui.radio_value(&mut set.sound, HtmlSound::Lossless, tr!("ロスレスの素材だけ、ロスレスのまま")).on_hover_text(tr!("24 ビット整数までの素材は FLAC、32 ビット以上の素材は WavPack にします。非可逆圧縮の素材は Opus のままです"));
        });
        let now: Vec<SoundKind> = s.sounds.iter().map(|x| x.kind(set)).collect();
        egui::Grid::new("html-sounds").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            for x in &s.sounds {
                let name = if x.id == MIX { tr!("全体 (1 本に混ぜた音)").to_string() } else { media_name(p, &x.id) };
                name_cell(ui, &name, if x.processed && !x.original { tr!("非可逆圧縮・加工あり") } else if x.processed { tr!("ロスレス・加工あり") } else if x.original { tr!("ロスレス") } else { tr!("非可逆圧縮") }, None);
                let Some(k) = x.lossless else {
                    ui.label("Opus").on_hover_text(tr!("元が非可逆圧縮なので、ロスレスにしても音は良くなりません"));
                    ui.end_row();
                    continue;
                };
                let own = set.sounds.get(&x.id).copied();
                let text = |o: Option<HtmlSound>| match o {
                    Some(HtmlSound::Opus) => "Opus".to_string(),
                    Some(HtmlSound::Lossless) => sound_label(k).to_string(),
                    None => {
                        let mut set = set.clone();
                        set.sounds.remove(&x.id);
                        tf!("全体と同じ: {}", sound_label(x.kind(&set)))
                    }
                };
                let mut v = own;
                egui::ComboBox::from_id_salt(("html-sound", &x.id)).width(220.0).selected_text(text(own)).show_ui(ui, |ui| {
                    for o in [None, Some(HtmlSound::Opus), Some(HtmlSound::Lossless)] {
                        ui.selectable_value(&mut v, o, text(o));
                    }
                });
                ui.end_row();
                match v {
                    Some(o) => drop(set.sounds.insert(x.id.clone(), o)),
                    None => drop(set.sounds.remove(&x.id)),
                }
            }
        });
        if now.contains(&SoundKind::Flac) && now.contains(&SoundKind::WavPack) {
            hint(ui, tr!("FLAC になる音と WavPack になる音の両方があるので、1 つの WavPack にまとめます (24 ビットの音も、値はそのまま入ります)"));
        }
    }
}

/// 使っているフォント
fn fonts(ui: &mut egui::Ui, s: &HtmlSurvey) {
    if s.fonts.is_empty() {
        return;
    }
    head(ui, tr!("フォント"));
    ui.add(egui::Label::new(s.fonts.join(tr!("、"))).wrap());
    hint(ui, tr!("フォントのファイルは入れません。使っている字の形だけを、線にして入れます。フォントによっては許されていないことがあるので、使用許諾を確かめてください"));
}

/// ページを、いつものブラウザーで開く
fn open_page(f: &Path) {
    lemonteavideo_ui::os_shell::open_file(f);
}

/// 自己テスト (`--autotest-html [画像 ..]`): タイムライン（画像を渡すと、それを使ったアニメーション）の窓 (はじめ・設定を変えたところ)・
/// 書き出し中・できあがりを撮る。ページは出力の画像と同じフォルダに作る
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut Doc, ui: &mut HtmlUi, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &Path, done: &Arc<AtomicBool>, pictures: &[PathBuf]) -> bool {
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
    let is_done = done.load(Ordering::Acquire);
    let after = |memo: &Vec<f64>, s: f64| el > memo.first().copied().unwrap_or(0.0) + s;
    match *stage {
        0 => {
            doc.set_playing(false);
            // 文字を 1 つ重ねる
            let clip = lemonteavideo_core::Rational::from_seconds_f64(2.0, 1000);
            let track = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).last().map(|t| t.id.clone());
            if let Some(track_id) = track {
                let source = lemonteavideo_core::ClipSource::Text { text: "LemonTea".into(), style: Default::default() };
                let r = doc.apply_batch(vec![Command::AddTrack { timeline_id: doc.seq_id.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V".into() }]).and_then(|o| {
                    let id = o.into_iter().flat_map(|o| o.created).next().unwrap_or(track_id);
                    doc.apply(Command::AddClip { timeline_id: doc.seq_id.clone(), track_id: id, source, start: lemonteavideo_core::Rational::ZERO, source_in: lemonteavideo_core::Rational::ZERO, duration: clip, link: None })
                });
                if let Err(e) = r {
                    println!("autotest: [HTML] 文字を置けない: {e}");
                }
            }
            let target = if pictures.is_empty() { HtmlTarget::Timeline(doc.seq_id.clone()) } else { HtmlTarget::Animation(with_pictures(doc, pictures)) };
            if let Some(m) = ui.open(doc, target) {
                println!("autotest: [HTML] 窓を開けない: {m}");
                return true;
            }
            *memo = vec![el];
            *stage = 1;
        }
        1 if after(memo, 1.5) && ui.dialog.as_ref().is_some_and(|d| d.seen.is_some() && d.asked.is_none()) => {
            shot(Some("first"));
            *stage = 2;
        }
        2 if is_done => {
            if let Some(d) = &mut ui.dialog {
                println!("autotest: [HTML] {:?}", d.seen);
                (d.set.sound, d.set.video_cap) = (HtmlSound::Lossless, Some(1280));
                d.set.set_video(HtmlVideo::Vp9);
                if let Some((_, Ok(s))) = &d.seen {
                    for (id, format) in s.images.iter().zip([ImageFormat::WebpLossless, ImageFormat::Jxl]) {
                        d.set.images.insert(id.clone(), HtmlImage { format, cap: Some(0) });
                    }
                }
                d.dir = out.with_file_name(format!("{}_page", out.file_stem().unwrap_or_default().to_string_lossy()));
            }
            *memo = vec![el];
            *stage = 3;
        }
        3 if after(memo, 0.7) => {
            shot(Some("lossless"));
            *stage = 4;
        }
        4 if is_done => {
            if let Some(d) = ui.dialog.take() {
                let r = doc.apply(Command::SetHtmlSettings { settings: Some(Box::new(d.set.clone())) });
                println!("autotest: [HTML] 設定 {:?}", r.map(|_| doc.editor.project.html.is_some()));
                ui.start(doc.shared(), d.target, d.set, d.dir);
            }
            *memo = vec![el];
            *stage = 5;
        }
        5 if after(memo, 1.0) => {
            shot(Some("running"));
            *stage = 6;
        }
        6 if is_done && !ui.busy() => {
            println!("autotest: [HTML] できたもの {:?}", ui.made);
            *memo = vec![el];
            *stage = 7;
        }
        7 if after(memo, 0.7) => {
            shot(None);
            *stage = 8;
        }
        8 if is_done => return true,
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

/// 自己テスト用: 画像を並べたアニメーション
fn with_pictures(doc: &mut Doc, files: &[PathBuf]) -> String {
    use lemonteavideo_core::animation::{AnimLayer, Cel, Item, Shape, Symbol};
    let mut items = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let add = Command::AddMedia { path: f.to_string_lossy().into_owned(), info: lemonteavideo_media::probe::probe(f).ok(), proxy: None, fingerprint: None };
        if let Some(id) = doc.apply(add).ok().and_then(|o| o.created.into_iter().next()) {
            items.push(Item { x: 480.0 + 960.0 * i as f64, y: 540.0, ..Item::new(Shape::Image { media_id: id, width: Some(900.0), height: None }) });
        }
    }
    let layer = AnimLayer { cels: vec![Cel::new(0, items)], ..AnimLayer::new("l", "") };
    let symbols = vec![Symbol::new("s", "", 24, vec![layer])];
    let c = Command::CreateAnimation { timeline_id: None, name: "画像の見本".into(), kind: None, width: None, height: None, frame_rate: None, length: None, root: None, symbols };
    doc.apply(c).ok().and_then(|o| o.created.into_iter().next()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_page_never_lands_on_other_files() {
        let d = std::env::temp_dir().join(format!("ltv-html-place-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("絵")).unwrap();
        assert_eq!(place(&d, "絵", true), d.join("絵"), "空のフォルダはそのまま使う");
        std::fs::write(d.join("絵/写真.jpg"), "x").unwrap();
        assert_eq!((place(&d, "絵", true), place(&d, "a/b", true)), (d.join("絵 (2)"), d.join("a_b")));
        // 前に書き出したページ
        std::fs::create_dir_all(d.join("絵 (2)")).unwrap();
        std::fs::write(d.join("絵 (2)/index.html"), "<meta name=\"generator\" content=\"LemonTea Video Tool 1.1.0\">").unwrap();
        assert_eq!((place(&d, "絵", true), place(&d, "絵", false)), (d.join("絵 (2)"), d.join("絵 (3)")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn caps_are_named_like_resolutions() {
        lemonteavideo_i18n::set(lemonteavideo_i18n::Lang::Ja);
        let v: Vec<String> = HtmlSettings::CAPS.into_iter().map(cap_label).collect();
        assert_eq!(v, ["720 (長い辺 1280)", "2K (長い辺 1920)", "2.5K (長い辺 2560)", "4K (長い辺 3840)", "8K (長い辺 7680)", "元の大きさのまま"]);
    }
}

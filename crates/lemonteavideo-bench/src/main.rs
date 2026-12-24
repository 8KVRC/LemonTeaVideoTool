//! lemonteavideo-benchmark: 動画編集の機能の速さを、2K・2.5K・4K・8K のどれかで測るベンチマーク。
//!
//! - 合成・デコード・書き出し・プロキシ作成・音声は、動画編集と同じ部品をそのまま使う
//! - 計測の合計は、どの PC でも 6 分（読み込みの待ちは入れない。`run::Window`）
//! - 条件をそろえるため、動画編集の環境設定は読まない（設定・一時ファイルは専用の一時フォルダ。終わったら消す）
//! - 結果は画像（1280x720 の割り付け）にして、X のポストの画面に渡せる
//! - GPU が止まって続けられないときは、止まった所を知らせてから終わる（`stopped`）
//!
//! 自己テスト: `--autotest <フォルダ> [--mode 2K|2.5K|4K|8K] [--scale 0.1] [--no-gpu] [--only Proxy] [--dialog]`（計測の長さの倍率、CPU での合成、1 つのテストだけ）で、画面と結果を書いて終わる

#![windows_subsystem = "windows"]

#[macro_use]
extern crate lemonteavideo_i18n;

mod card;
mod data;
mod pc;
mod run;
mod score;
mod stopped;

use card::{Draw, LEMON, TEXT, WEAK};
use data::{Data, Mode};
use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, pos2, vec2};
use lemonteavideo_render::gpu::{Gpu, OutImage};
use score::{Kind, Outcome};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 設定・一時ファイルの置き場所（終わったら消す）。落ちて残った前のものも消す
struct Work {
    dir: PathBuf,
    lock: Option<std::fs::File>,
}

impl Work {
    fn new() -> std::io::Result<Work> {
        let root = std::env::temp_dir().join("lemonteavideo-benchmark");
        std::fs::create_dir_all(&root)?;
        // 動いているものは lock を開いたままなので消せない
        for e in std::fs::read_dir(&root)?.flatten().map(|e| e.path()) {
            let lock = e.join("lock");
            if lock.exists() && std::fs::remove_file(&lock).is_ok() {
                let _ = std::fs::remove_dir_all(&e);
            }
        }
        let dir = root.join(std::process::id().to_string());
        std::fs::create_dir_all(&dir)?;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
        let lock = o.open(dir.join("lock"))?;
        Ok(Work { dir, lock: Some(lock) })
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.lock = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 結果の画像を撮ったあとにすること
#[derive(Clone, Copy, PartialEq)]
enum After {
    Post,
    Save,
    Copy,
    Test,
}

/// 撮れた窓の画像の受け渡し
type Shot = Arc<std::sync::Mutex<Option<Arc<egui::ColorImage>>>>;

/// 窓の画像を撮る（撮れたら `shot` に入る）
fn shoot(ctx: &egui::Context, shot: &Shot) {
    let (c, s) = (ctx.clone(), shot.clone());
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
        *s.lock().unwrap() = Some(img);
        c.request_repaint();
    })));
}

enum Screen {
    Home,
    Run(run::Run),
    Result(Vec<Outcome>),
}

struct AutoTest {
    out: PathBuf,
    scale: f64,
    only: Option<String>,
    shots: usize,
    frames: u32,
}

struct App {
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    data: Result<Data, String>,
    mode: Mode,
    pc: pc::Pc,
    gpu: Option<Gpu>,
    wgpu: Option<eframe::egui_wgpu::RenderState>,
    icon: egui::TextureHandle,
    screen: Screen,
    message: String,
    after: Option<After>,
    shot: Shot,
    measured: f64,
    /// 画面に出しているフレーム
    shown: u64,
    tex: Option<egui::TextureId>,
    /// 画面に貼っている間、次の合成に使われないように持つ
    held: Option<Arc<OutImage>>,
    cpu_tex: Option<egui::TextureHandle>,
    autotest: Option<AutoTest>,
    work: Work,
}

/// タイトルバーの文字 (バージョンの番号も出す)
fn title() -> String {
    format!("{} - {}", lemonteavideo_ui::APP_TITLE, tr!("ベンチマーク"))
}

fn main() -> eframe::Result<()> {
    lemonteavideo_media::dll_search::guard();
    let work = match Work::new() {
        Ok(w) => w,
        Err(e) => {
            rfd::MessageDialog::new().set_title(lemonteavideo_ui::APP_NAME).set_description(e.to_string()).show();
            return Ok(());
        }
    };
    // 条件をそろえる: 動画編集の環境設定（デコードの経路など）と作り置きを使わない
    // 落ちたときの記録だけは、一時フォルダでなくいつもの場所に残す（一時フォルダは消える）
    let crash = lemonteavideo_media::crash::dir();
    // SAFETY: ほかのスレッドを作る前
    unsafe {
        if let Some(d) = crash {
            std::env::set_var("LEMONTEAVIDEO_CRASH_DIR", d);
        }
        std::env::set_var("APPDATA", work.dir.join("appdata"));
        std::env::set_var("LOCALAPPDATA", work.dir.join("localappdata"));
        std::env::remove_var("LEMONTEAVIDEO_DECODE_PATH");
        std::env::remove_var("LEMONTEAVIDEO_PROXY_ENCODER");
        std::env::remove_var("LEMONTEAVIDEO_PROXY_JOBS");
    }
    lemonteavideo_ui::lang::load();
    lemonteavideo_ui::attach_parent_console();
    lemonteavideo_media::crash::install(tr!("ベンチマーク"));
    let args: Vec<String> = std::env::args().collect();
    let has = |k: &str| args.iter().any(|a| a == k);
    stopped::install(work.dir.clone(), !has("--autotest") || has("--dialog"));
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let mode = arg("--mode").and_then(|m| Mode::ALL.into_iter().find(|x| x.label() == m)).unwrap_or(Mode::K4);
    let autotest = arg("--autotest").map(|o| AutoTest { out: o.into(), scale: arg("--scale").and_then(|s| s.parse().ok()).unwrap_or(1.0), only: arg("--only"), shots: 0, frames: 0 });
    let no_gpu = autotest.is_some() && args.iter().any(|a| a == "--no-gpu");
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(Arc::new(lemonteavideo_ui::app_icon()))
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([720.0, 450.0])
            .with_title(title()),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    lemonteavideo_ui::wgpu_backend(&mut options);
    eframe::run_native(
        "lemonteavideo-benchmark",
        options,
        Box::new(move |cc| {
            lemonteavideo_ui::install_ui_font(&cc.egui_ctx);
            lemonteavideo_ui::theme::load(&cc.egui_ctx);
            // 映像を見せる画面なので、いつも暗い配色
            cc.egui_ctx.set_theme(egui::ThemePreference::Dark);
            let rs = cc.wgpu_render_state.clone();
            let (mut gpu, mut name) = (None, String::new());
            if let Some(rs) = &rs {
                lemonteavideo_ui::gpu_errors::watch(&rs.device, tr!("ベンチマーク"));
                stopped::watch(&rs.device);
                let info = rs.adapter.get_info();
                name = info.name.clone();
                if !no_gpu {
                    gpu = Gpu::from_existing(rs.device.clone(), rs.queue.clone(), &info);
                }
            }
            let i = lemonteavideo_ui::app_icon();
            let icon = cc.egui_ctx.load_texture("icon", egui::ColorImage::from_rgba_unmultiplied([i.width as usize, i.height as usize], &i.rgba), egui::TextureOptions::LINEAR);
            Ok(Box::new(App {
                surface_retry: Default::default(),
                data: Data::find().map_err(|e| format!("{e:#}")),
                mode,
                pc: pc::Pc::read(&name),
                gpu,
                wgpu: rs,
                icon,
                screen: Screen::Home,
                message: String::new(),
                after: None,
                shot: Default::default(),
                measured: 0.0,
                shown: 0,
                tex: None,
                held: None,
                cpu_tex: None,
                autotest,
                work,
            }))
        }),
    )
}

/// 割り付けの座標に置くボタン
fn button(ui: &egui::Ui, d: &Draw, id: &str, (x, y, w, h): (f32, f32, f32, f32), text: &str, primary: bool, enabled: bool) -> bool {
    let r = d.rect(x, y, w, h);
    let resp = ui.interact(r, ui.scope_id().with(id), if enabled { Sense::click() } else { Sense::hover() });
    let (mut bg, fg) = if primary { (LEMON, Color32::from_rgb(24, 28, 34)) } else { (Color32::from_rgb(46, 58, 74), TEXT) };
    if !enabled {
        bg = Color32::from_rgb(40, 46, 54);
    } else if resp.hovered() {
        bg = bg.lerp_to_gamma(Color32::WHITE, 0.15);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    d.p.rect_filled(r, 8.0 * d.s, bg);
    d.text(x + w / 2.0, y + h / 2.0, Align2::CENTER_CENTER, h * 0.42, w - 16.0, if enabled { fg } else { WEAK }, text);
    resp.clicked()
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0).ceil() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

impl App {
    fn start(&mut self, ctx: &egui::Context) {
        let Ok(d) = self.data.clone() else { return };
        self.message.clear();
        self.shown = 0;
        self.drop_frame();
        let c = ctx.clone();
        let scale = self.autotest.as_ref().map_or(1.0, |t| t.scale);
        let only = self.autotest.as_ref().and_then(|t| t.only.clone());
        self.screen = Screen::Run(run::Run::start(d, self.mode, self.gpu.clone(), self.work.dir.clone(), scale, only, move || c.request_repaint()));
    }

    fn drop_frame(&mut self) {
        if let (Some(id), Some(rs)) = (self.tex.take(), &self.wgpu) {
            rs.renderer.write().free_texture(&id);
        }
        self.held = None;
        self.cpu_tex = None;
    }

    fn home(&mut self, ui: &mut egui::Ui, d: &Draw) {
        card::header(d, &self.icon);
        d.text(40.0, 118.0, Align2::LEFT_CENTER, 21.0, 1200.0, TEXT, tr!("動画編集の機能を実際に動かして、この PC でどのくらい快適に編集できるかを測ります"));
        d.text(40.0, 170.0, Align2::LEFT_CENTER, 17.0, 1200.0, WEAK, tr!("解像度を選んでください"));
        for (i, m) in Mode::ALL.into_iter().enumerate() {
            let (x, y, w, h) = (40.0 + i as f32 * 304.0, 190.0, 288.0, 112.0);
            let r = d.rect(x, y, w, h);
            let resp = ui.interact(r, ui.scope_id().with(("mode", i)), Sense::click());
            let on = self.mode == m;
            let bg = if on { Color32::from_rgb(66, 60, 30) } else if resp.hovered() { Color32::from_rgb(44, 54, 68) } else { Color32::from_rgb(32, 40, 52) };
            d.p.rect_filled(r, 12.0 * d.s, bg);
            d.p.rect_stroke(r, 12.0 * d.s, Stroke::new(if on { 2.5 } else { 1.0 } * d.s, if on { LEMON } else { Color32::from_rgb(62, 76, 94) }), egui::StrokeKind::Inside);
            d.text(x + w / 2.0, y + 44.0, Align2::CENTER_CENTER, 40.0, w - 20.0, if on { LEMON } else { TEXT }, m.label());
            let (a, b) = m.size();
            d.text(x + w / 2.0, y + 86.0, Align2::CENTER_CENTER, 17.0, w - 20.0, WEAK, &format!("{a}x{b}"));
            if resp.clicked() {
                self.mode = m;
            }
        }
        d.text(40.0, 340.0, Align2::LEFT_CENTER, 17.0, 1200.0, WEAK, tr!("測ること"));
        for (i, k) in Kind::ALL.into_iter().enumerate() {
            let (x, y) = (40.0 + (i / 4) as f32 * 608.0, 360.0 + (i % 4) as f32 * 52.0);
            d.fill(x, y, 592.0, 46.0, 8.0, Color32::from_rgb(24, 31, 41));
            d.text(x + 16.0, y + 23.0, Align2::LEFT_CENTER, 17.0, 180.0, TEXT, k.name());
            d.text(x + 206.0, y + 23.0, Align2::LEFT_CENTER, 14.0, 318.0, WEAK, k.about());
            d.text(x + 576.0, y + 23.0, Align2::RIGHT_CENTER, 14.0, 46.0, WEAK, &clock(k.secs()));
        }
        d.text(40.0, 596.0, Align2::LEFT_CENTER, 16.0, 780.0, TEXT, &format!("{} / {} / {} GB / {}", self.pc.cpu, self.pc.gpu, self.pc.memory_gb, self.pc.os));
        d.text(40.0, 630.0, Align2::LEFT_CENTER, 14.0, 780.0, WEAK, tr!("計測は 6 分ちょうどです (読み込みの待ち時間は別)。ほかのアプリを閉じ、終わるまで PC を操作しないでください"));
        let (problem, note) = match &self.data {
            Err(e) => (Some(e.clone()), String::new()),
            Ok(x) => {
                let miss = x.missing(self.mode);
                let p = miss.first().map(|f| tf!("素材のファイルがありません: {}", f.display()));
                (p, if x.manifest.provisional { tr!("仮の素材を使っています。点数は参考です").to_string() } else { x.manifest.credit() })
            }
        };
        match &problem {
            Some(p) => d.text(40.0, 662.0, Align2::LEFT_CENTER, 15.0, 780.0, Color32::from_rgb(240, 130, 110), p),
            None => d.text(40.0, 662.0, Align2::LEFT_CENTER, 14.0, 780.0, WEAK, &note),
        };
        if button(ui, d, "start", (860.0, 596.0, 380.0, 78.0), tr!("開始"), true, problem.is_none()) {
            self.start(ui.ctx());
        }
        // 言語
        let r = d.rect(1040.0, 36.0, 200.0, 36.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            let before = lemonteavideo_ui::lang::current(ui.ctx());
            let mut cur = before;
            lemonteavideo_ui::lang::combo(ui, "language", &mut cur);
            if cur != before {
                lemonteavideo_ui::lang::set(ui.ctx(), cur);
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(title()));
            }
        });
    }

    /// 新しいフレームを画面の部品に渡す
    fn take_frame(&mut self, ctx: &egui::Context, l: &run::Live) {
        if l.serial == self.shown {
            return;
        }
        self.shown = l.serial;
        match &l.frame {
            Some(run::Shown::Gpu(img)) => {
                let Some(rs) = &self.wgpu else { return };
                let mut r = rs.renderer.write();
                let f = lemonteavideo_render::gpu::wgpu::FilterMode::Linear;
                match self.tex {
                    Some(id) => r.update_egui_texture_from_wgpu_texture(&rs.device, &img.view, f, id),
                    None => self.tex = Some(r.register_native_texture(&rs.device, &img.view, f)),
                }
                self.held = Some(img.clone());
            }
            Some(run::Shown::Cpu(w, h, px)) => {
                let img = egui::ColorImage::from_rgba_premultiplied([*w, *h], px);
                match &mut self.cpu_tex {
                    Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                    None => self.cpu_tex = Some(ctx.load_texture("frame", img, egui::TextureOptions::LINEAR)),
                }
                self.held = None;
            }
            None => {}
        }
    }

    /// 計測中の画面。中止したら true
    fn running(&mut self, ui: &mut egui::Ui, full: Rect, l: &run::Live) -> bool {
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
        self.take_frame(&ctx, l);
        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, Color32::BLACK);
        let kind = Kind::ALL[l.scene];
        // 絵の出ないテストは、最後の絵を暗くして数字を大きく出す
        let video = matches!(kind, Kind::Playback | Kind::Multicam | Kind::Effects | Kind::Seek);
        let id = if self.held.is_some() { self.tex } else { self.cpu_tex.as_ref().map(|t| t.id()) };
        let s = (full.width() / 1280.0).min(full.height() / 720.0);
        let pic = Rect::from_center_size(full.center(), vec2(1280.0, 720.0) * s);
        if let Some(id) = id {
            p.image(id, pic, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), if video { Color32::WHITE } else { Color32::from_gray(60) });
        }
        let d = Draw { p, o: pic.min, s };
        let shade = Color32::from_black_alpha(170);
        d.fill(24.0, 24.0, 560.0, 92.0, 10.0, shade);
        d.text(44.0, 52.0, Align2::LEFT_CENTER, 25.0, 520.0, TEXT, &format!("{} / {}  {}", l.scene + 1, Kind::ALL.len(), kind.name()));
        d.text(44.0, 90.0, Align2::LEFT_CENTER, 15.0, 520.0, WEAK, kind.about());
        d.fill(1016.0, 24.0, 240.0, 92.0, 10.0, shade);
        let now = if l.loading() || l.now <= 0.0 { "-".to_string() } else { kind.show(l.now) };
        d.text(1236.0, 56.0, Align2::RIGHT_CENTER, 32.0, 200.0, LEMON, &now);
        // プロキシで読むテストは、元の解像度によらないので出さない
        let size = if kind.proxy() { tr!("プロキシ").to_string() } else { card::mode_text(self.mode) };
        d.text(1236.0, 94.0, Align2::RIGHT_CENTER, 14.0, 200.0, WEAK, &size);
        if !video {
            d.text(640.0, 340.0, Align2::CENTER_CENTER, 96.0, 1100.0, TEXT, &now);
            d.text(640.0, 420.0, Align2::CENTER_CENTER, 20.0, 1100.0, WEAK, &l.note);
        }
        if l.loading() {
            d.fill(520.0, 560.0, 240.0, 44.0, 22.0, shade);
            d.text(640.0, 582.0, Align2::CENTER_CENTER, 19.0, 220.0, TEXT, tr!("読み込み中..."));
        }
        // 下: 全体の進み具合（テストの長さに合わせた区切り）と残り時間
        d.fill(24.0, 640.0, 1232.0, 60.0, 10.0, shade);
        let total: f64 = Kind::ALL.iter().map(|k| k.secs()).sum();
        let scale = self.autotest.as_ref().map_or(1.0, |t| t.scale);
        let (mut x, wide) = (150.0f32, 960.0f32);
        for (i, k) in Kind::ALL.into_iter().enumerate() {
            let w = (k.secs() / total) as f32 * wide;
            let f = match i.cmp(&l.scene) {
                std::cmp::Ordering::Less => 1.0,
                std::cmp::Ordering::Equal => l.scene_frac() as f32,
                std::cmp::Ordering::Greater => 0.0,
            };
            d.fill(x, 664.0, w - 4.0, 12.0, 4.0, Color32::from_gray(64));
            if f > 0.0 {
                d.fill(x, 664.0, (w - 4.0) * f, 12.0, 4.0, LEMON);
            }
            x += w;
        }
        d.text(84.0, 670.0, Align2::CENTER_CENTER, 24.0, 100.0, TEXT, &clock(total - l.elapsed() / scale));
        button(ui, &d, "stop", (1128.0, 652.0, 112.0, 36.0), tr!("中止"), false, true) || ui.input(|i| i.key_pressed(egui::Key::Escape))
    }

    fn result(&mut self, ui: &mut egui::Ui, full: Rect, r: &[Outcome]) {
        let s = (full.width() / 1280.0).min(full.height() / 800.0);
        let o = pos2(full.center().x - 640.0 * s, full.center().y - 400.0 * s);
        let d = Draw { p: ui.painter().clone(), o, s };
        let Ok(x) = &self.data else { return };
        card::result(&d, &self.icon, self.mode, r, &self.pc, &x.manifest);
        self.finish_shot(ui.ctx(), d.rect(0.0, 0.0, 1280.0, 720.0), r);
        let shot = self.shot.clone();
        let ask = |a: &mut Option<After>, w: After| {
            *a = Some(w);
            shoot(ui.ctx(), &shot);
        };
        if button(ui, &d, "post", (40.0, 736.0, 240.0, 48.0), tr!("X へポスト"), true, true) {
            ask(&mut self.after, After::Post);
        }
        if button(ui, &d, "save", (296.0, 736.0, 180.0, 48.0), tr!("画像を保存..."), false, true) {
            ask(&mut self.after, After::Save);
        }
        if button(ui, &d, "copy", (492.0, 736.0, 180.0, 48.0), tr!("画像をコピー"), false, true) {
            ask(&mut self.after, After::Copy);
        }
        d.text(690.0, 760.0, Align2::LEFT_CENTER, 14.0, 330.0, TEXT, &self.message);
        if button(ui, &d, "home", (1040.0, 736.0, 200.0, 48.0), tr!("最初に戻る"), false, true) {
            self.message.clear();
            self.screen = Screen::Home;
        }
    }

    /// 撮れた画面から結果のカードを切り出して、頼まれたことをする
    fn finish_shot(&mut self, ctx: &egui::Context, area: Rect, r: &[Outcome]) {
        let Some(after) = self.after else { return };
        let Some(img) = self.shot.lock().unwrap().take() else { return };
        self.after = None;
        let img = img.region(&area, Some(ctx.pixels_per_point()));
        match after {
            After::Copy => {
                ctx.copy_image(img);
                self.message = tr!("画像をコピーしました").to_string();
            }
            After::Post => {
                ctx.copy_image(img);
                ctx.open_url(egui::OpenUrl::new_tab(card::post_url(&card::post_text(self.mode, r, &self.pc))));
                self.message = tr!("画像をコピーしました。ポストの画面で Ctrl+V を押すと貼り付けられます").to_string();
            }
            After::Save => {
                let name = format!("LemonTeaVideoTool-Benchmark-{}-{}.png", self.mode.label(), score::score(r));
                if let Some(p) = rfd::FileDialog::new().add_filter("PNG", &["png"]).set_file_name(name).save_file() {
                    self.message = match save_png(&p, &img) {
                        Ok(()) => tf!("保存しました: {}", p.display()),
                        Err(e) => tf!("保存できません: {e}"),
                    };
                }
            }
            After::Test => {
                if let Some(t) = &self.autotest {
                    let _ = save_png(&t.out.join("card.png"), &img);
                    let text = card::post_text(self.mode, r, &self.pc);
                    let j = serde_json::json!({"mode": self.mode.label(), "score": score::score(r), "pc": format!("{:?}", self.pc), "measured_secs": self.measured, "post": text, "url": card::post_url(&text),
                        "results": r.iter().map(|o| serde_json::json!({"kind": format!("{:?}", o.kind), "value": o.value, "ratio": o.kind.ratio(o.value), "note": o.note})).collect::<Vec<_>>()});
                    let _ = std::fs::write(t.out.join("result.json"), serde_json::to_string_pretty(&j).unwrap_or_default());
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn autotest_tick(&mut self, ctx: &egui::Context) {
        let Some(t) = &mut self.autotest else { return };
        t.frames += 1;
        // 途中の画面: 撮れたものから順に書く
        if self.after.is_none() {
            let got = self.shot.lock().unwrap().take();
            if let Some(i) = got {
                let _ = save_png(&t.out.join(format!("screen{}.png", t.shots)), &i);
                t.shots += 1;
            }
        }
        let mut go = false;
        let mut end = false;
        match &self.screen {
            Screen::Home if t.frames == 10 => {
                let _ = std::fs::create_dir_all(&t.out);
                shoot(ctx, &self.shot);
            }
            Screen::Home => go = t.shots == 1,
            Screen::Run(r) => {
                let l = r.live.lock().unwrap();
                if t.only.is_none() && t.shots == l.scene + 1 && l.scene_frac() > 0.5 && t.frames % 30 == 0 {
                    shoot(ctx, &self.shot);
                }
            }
            Screen::Result(_) => end = self.after.is_none(),
        }
        if go {
            self.start(ctx);
        }
        if end {
            self.after = Some(After::Test);
            shoot(ctx, &self.shot);
        }
        ctx.request_repaint();
    }
}

fn save_png(p: &Path, img: &egui::ColorImage) -> Result<(), String> {
    let f = std::fs::File::create(p).map_err(|e| e.to_string())?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), img.width() as u32, img.height() as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let px: Vec<u8> = img.pixels().iter().flat_map(|c| [c.r(), c.g(), c.b()]).collect();
    e.write_header().and_then(|mut w| w.write_image_data(&px)).map_err(|e| e.to_string())
}

impl eframe::App for App {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        // GPU が止まったら、画面はもう描けない（描こうとすると落ちる）
        if stopped::lost() {
            stopped::finish(None);
        }
        let ctx = root.ctx().clone();
        self.surface_retry.tick(&ctx, frame);
        let full = ctx.content_rect();
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(root, |ui| {
            card::background(ui.painter(), full);
            let live = if let Screen::Run(r) = &self.screen { Some(r.live.lock().unwrap().clone()) } else { None };
            if let Some(l) = live {
                if l.finished {
                    self.measured = l.measured;
                    self.drop_frame();
                    self.screen = Screen::Result(l.results.clone());
                    ctx.request_repaint();
                } else if self.running(ui, full, &l) {
                    self.screen = Screen::Home;
                    self.drop_frame();
                }
            } else if let Screen::Result(r) = &self.screen {
                let r = r.clone();
                self.result(ui, full, &r);
            } else {
                let s = (full.width() / 1280.0).min(full.height() / 720.0);
                let d = Draw { p: ui.painter().clone(), o: full.center() - vec2(640.0, 360.0) * s, s };
                self.home(ui, &d);
            }
        });
        self.autotest_tick(&ctx);
    }
}

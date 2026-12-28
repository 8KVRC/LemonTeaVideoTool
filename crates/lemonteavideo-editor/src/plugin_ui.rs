//! プラグイン（OpenFX・CLAP・VST3・LTV）の画面。設計は `docs/PLUGINS.md`。
//!
//! - プラグインの管理の窓（`Manager`。メニュー「ファイル > プラグイン...」）: 一覧・絞り込み・詳しい情報・有効 / 無効・探すフォルダ・探し直す。
//!   調べるのは裏のスレッドから、ファイルごとに別のプロセス（自分の exe の `--plugin-scan`）で
//! - インスペクターのエフェクトの欄（`clip_section` / `track_section` / タイムライン全体の `timeline_section`）: 足す・外す・並べ替える・オン / オフ・値・キーフレーム・プラグインの画面
//! - 音声の出力の設定のプラグインの出力（`output_prefs`）
//! - 書き出しのあとのプラグイン（`post_export_section` / `run_post_export`）

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Clip, PluginEffect, Rational, Track, TrackKind};
use lemonteavideo_plugin::registry::{self, Config};
use lemonteavideo_plugin::scan::{self, Cache};
use lemonteavideo_plugin::{Format, Kind, ParamInfo, ParamKind, PluginInfo};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------------
// 探し直す（裏のスレッド）
// ---------------------------------------------------------------------------

struct ScanJob {
    progress: Arc<Mutex<(usize, usize, PathBuf)>>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Cache>>>,
    save: bool,
}

/// プラグインの管理の窓
#[derive(Default)]
pub struct Manager {
    pub open: bool,
    /// 選んでいる行（プラグインの ID か、エラーのファイルの場所）
    selected: Option<String>,
    format: Option<Format>,
    kind: Option<Kind>,
    query: String,
    job: Option<ScanJob>,
    pub message: Option<String>,
    /// 一度でも探した（起動のあと）
    started: bool,
    /// 信頼の確認の画面（`plugin_trust_ui`）
    pub trust: crate::plugin_trust_ui::TrustDialog,
    /// 自己テスト: 設定・調べた結果を保存せず、ほかのプロセスの書き換えも読まず、確認の画面を自動では出さない
    pub unsaved: bool,
    /// 探している途中に頼まれたので、終わったらもう一度探す
    rescan_after: bool,
    /// ほかのプロセス (MCP サーバー) が書き換えたかを最後に確かめた時刻
    last_reload: Option<std::time::Instant>,
    /// 窓の場所と大きさ（自己テスト）
    pub last_rect: Option<egui::Rect>,
}

impl Manager {
    /// 探し直す。`full` なら全部、そうでなければ新しい・変わったファイルだけ。`save` なら結果を保存する（自己テストは保存しない）
    pub fn start_scan(&mut self, full: bool, save: bool) {
        if self.job.is_some() {
            self.rescan_after = true;
            return;
        }
        self.started = true;
        let exe = std::env::current_exe().unwrap_or_default();
        let cat = registry::catalog();
        let dirs = scan::all_dirs(&cat.config.folders);
        let prev = cat.cache.clone();
        // 信頼していないファイルは調べない (確認を待つ印を付ける。`plugin_trust_ui`)
        let trust = cat.config.trust.clone();
        let progress = Arc::new(Mutex::new((0, 0, PathBuf::new())));
        let cancel = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let (p2, c2, r2) = (progress.clone(), cancel.clone(), result.clone());
        // 調べる別のプロセスを裏の仕事に載せる関数を渡しておく（載せ分けをするときだけ効く）
        lemonteavideo_render::init_threads();
        std::thread::Builder::new()
            .name("plugin-scan".into())
            .spawn(move || {
                let files = scan::all_files(&dirs);
                let c = scan::rescan_files(&exe, &files, &prev, full, scan::TIMEOUT, &trust, &mut |i, n, f| *p2.lock().unwrap() = (i, n, f.to_path_buf()), &c2);
                *r2.lock().unwrap() = Some(c);
            })
            .ok();
        self.job = Some(ScanJob { progress, cancel, result, save });
    }

    /// 起動のあと一度だけ、変わったファイルを探す（調べた結果は保存する）
    pub fn start_once(&mut self) {
        if !self.started {
            // 信頼の仕組みを入れる前から使っていたプラグインを信頼したことにしたら、保存しておく
            if registry::take_migrated() {
                registry::set_config(registry::catalog().config);
            }
            self.start_scan(false, true);
        }
    }

    pub fn scanning(&self) -> bool {
        self.job.is_some()
    }

    /// 探し終わっていれば一覧に入れる
    pub fn poll(&mut self) {
        // ほかのプロセス (MCP サーバーが AI の作ったプラグインを置いた・信頼した) が書き換えた結果・設定を読み直す (1 秒ごと)
        if self.job.is_none() && !self.unsaved && self.started && self.last_reload.is_none_or(|t| t.elapsed().as_secs_f32() > 1.0) {
            self.last_reload = Some(std::time::Instant::now());
            if registry::reload_if_changed() && self.trust.offer_pending() {
                self.start_scan(false, true);
            }
        }
        let Some(job) = &self.job else { return };
        let Some(c) = job.result.lock().unwrap().take() else { return };
        let save = job.save;
        let errors = c.files.iter().filter(|f| f.error.is_some()).count();
        let pending = c.files.iter().filter(|f| f.pending).count();
        let n: usize = c.files.iter().map(|f| f.plugins.len()).sum();
        if save {
            registry::set_cache(c);
        } else {
            registry::set_cache_unsaved(c);
        }
        let mut m = tf!("{n} 個のプラグインを見つけました");
        if errors > 0 {
            m += &tf!(" (使えないファイル {errors} 個)");
        }
        if pending > 0 {
            m += &tf!(" (信頼していないファイル {pending} 個)");
        }
        self.message = Some(m);
        self.job = None;
        // 新しく見つかったファイルは、信頼するかを聞く (自己テストでは聞かない)
        if !self.unsaved && self.trust.offer_pending() {
            self.rescan_after = true;
        }
        if std::mem::take(&mut self.rescan_after) {
            self.start_scan(false, save);
        }
    }

    /// 設定・調べた結果を保存できなかったら、画面に出す文
    pub fn save_error(&mut self) -> Option<String> {
        let m = tf!("プラグインの設定を保存できません ({})", registry::take_save_error()?);
        self.message = Some(m.clone());
        Some(m)
    }

    pub fn select(&mut self, id: &str) {
        self.selected = Some(id.to_string());
    }

    pub fn window(&mut self, ctx: &egui::Context) {
        self.poll();
        // 信頼の確認の画面 (管理の窓を開いていなくても出す)。信頼したら探し直して読み込む
        if self.trust.show(ctx, !self.unsaved) {
            self.start_scan(false, !self.unsaved);
        }
        if let Some(m) = self.trust.message.take() {
            self.message = Some(m);
        }
        if !self.open {
            self.last_rect = None;
            return;
        }
        let mut open = self.open;
        // 上 (探す・絞り込み)・下 (探すフォルダ)・残り (一覧と詳しい情報) の枠に分けて、残りを窓いっぱいに使う (縦の大きさを変えると一覧が伸び縮みする)
        // 窓は中身の大きさに合わせて縮むので、中身は窓の大きさちょうどに広げる (前は一覧の高さを残りから決めていて、毎コマ少しずつ縮んで縦に伸ばせなかった)
        let r = egui::Window::new(tr!("プラグイン")).id(egui::Id::unique("plugin-manager")).open(&mut open).default_size([1040.0, 640.0]).min_size([640.0, 360.0]).resizable(true).show(ctx, |ui| self.contents(ui));
        self.last_rect = r.map(|r| r.response.rect);
        self.open = open;
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let cat = registry::catalog_shown();
        let save = !self.unsaved;
        let mut config = cat.config.clone();
        let mut config_changed = false;
        // 上: 探し直す・絞り込み
        egui::Panel::top("pm-top").frame(egui::Frame::NONE.inner_margin(egui::Margin { bottom: 4, ..Default::default() })).show(ui, |ui| {
            ui.horizontal(|ui| {
                match &self.job {
                    Some(job) => {
                        let (i, n, f) = job.progress.lock().unwrap().clone();
                        ui.add(egui::ProgressBar::new(if n > 0 { i as f32 / n as f32 } else { 0.0 }).desired_width(220.0).text(tf!("調べています {i}/{n}")));
                        ui.label(RichText::new(f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).small().weak());
                        if ui.button(tr!("中止")).clicked() {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                    }
                    None => {
                        if ui.button(tr!("探し直す")).on_hover_text(tr!("新しいファイル・変わったファイルだけを調べます")).clicked() {
                            self.start_scan(false, save);
                        }
                        if ui.button(tr!("すべて調べ直す")).on_hover_text(tr!("前に調べた結果を使わずに、すべてのファイルを調べ直します")).clicked() {
                            self.start_scan(true, save);
                        }
                    }
                }
                if let Some(m) = &self.message {
                    ui.label(RichText::new(m).small());
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr!("形式"));
                egui::ComboBox::from_id_salt("pm-format").selected_text(self.format.map(|f| f.label()).unwrap_or(tr!("すべて"))).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.format, None, tr!("すべて"));
                    for f in Format::ALL {
                        ui.selectable_value(&mut self.format, Some(f), f.label());
                    }
                });
                ui.label(tr!("種類"));
                egui::ComboBox::from_id_salt("pm-kind").selected_text(self.kind.map(|k| k.label()).unwrap_or(tr!("すべて"))).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.kind, None, tr!("すべて"));
                    for k in [Kind::VideoEffect, Kind::AudioEffect, Kind::AudioOutput, Kind::PostExport, Kind::MediaImport, Kind::Instrument, Kind::Other] {
                        ui.selectable_value(&mut self.kind, Some(k), k.label());
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(tr!("名前・作者で探す")).desired_width(200.0));
            });
        });
        // 下: 探すフォルダ (境目を上下に動かせる)
        egui::Panel::bottom("pm-folders").resizable(true).default_size(150.0).min_size(60.0).frame(egui::Frame::NONE.inner_margin(egui::Margin { top: 4, ..Default::default() })).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("pm-folders-scroll").auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new(tr!("探すフォルダ")).strong());
                for (f, d) in scan::standard_dirs() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tf!("{}  (標準{})", d.display(), if d.is_dir() { "" } else { tr!("・ありません") })).small().weak());
                        ui.label(RichText::new(f.label()).small());
                    });
                }
                if let Some(d) = lemonteavideo_plugin::ai::root() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tf!("{}  (AI が作ったプラグイン{})", d.display(), if d.is_dir() { "" } else { tr!("・ありません") })).small().weak());
                        ui.label(RichText::new(Format::Ltv.label()).small());
                    });
                }
                let mut remove = None;
                for (i, d) in config.folders.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(d.display().to_string()).small());
                        if ui.small_button(tr!("外す")).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    config.folders.remove(i);
                    config_changed = true;
                }
                if ui.button(tr!("フォルダを足す...")).clicked()
                    && let Some(d) = rfd::FileDialog::new().set_title(tr!("プラグインを探すフォルダ")).pick_folder()
                    && !config.folders.contains(&d)
                {
                    config.folders.push(d);
                    config_changed = true;
                    self.message = Some(tr!("フォルダを足しました。「探し直す」で調べます").into());
                }
            });
        });
        // 残り: 一覧と詳しい情報 (窓の高さに合わせる)
        let q = self.query.to_lowercase();
        let mut rows: Vec<PluginInfo> = cat.cache.files.iter().filter(|f| f.error.is_none()).flat_map(|f| f.plugins.iter().cloned()).chain(cat.extra.iter().cloned()).collect();
        rows.sort_by(|a, b| (a.format, a.name.to_lowercase()).cmp(&(b.format, b.name.to_lowercase())));
        rows.dedup_by(|a, b| a.id == b.id);
        rows.retain(|p| self.format.is_none_or(|f| p.format == f) && self.kind.is_none_or(|k| p.kind == k) && (q.is_empty() || p.name.to_lowercase().contains(&q) || p.vendor.to_lowercase().contains(&q)));
        let file_match = |f: &&scan::FileEntry| self.format.is_none_or(|fm| Format::of_path(&f.path) == Some(fm)) && self.kind.is_none() && (q.is_empty() || f.path.to_string_lossy().to_lowercase().contains(&q));
        let errors: Vec<&scan::FileEntry> = cat.cache.files.iter().filter(|f| f.error.is_some()).filter(file_match).collect();
        // 信頼していない (確認を待つ・信頼しないと決めた) ファイル
        let untrusted: Vec<&scan::FileEntry> = cat.cache.files.iter().filter(|f| f.pending).filter(file_match).collect();
        let mut offer: Option<scan::FileEntry> = None;
        let mut revoke: Option<(PathBuf, String)> = None;
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            let avail = ui.available_size();
            let list_h = (avail.y - 20.0).max(80.0);
            ui.horizontal_top(|ui| {
                // 左: 一覧
                ui.vertical(|ui| {
                    ui.set_width((avail.x * 0.55).max(380.0));
                    let mut head = tf!("{} 個のプラグイン", rows.len());
                    if !errors.is_empty() {
                        head += &tf!("・使えないファイル {} 個", errors.len());
                    }
                    if !untrusted.is_empty() {
                        head += &tf!("・信頼していないファイル {} 個", untrusted.len());
                    }
                    ui.label(RichText::new(head).small().weak());
                    egui::ScrollArea::vertical().id_salt("pm-list").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                        egui::Grid::new("pm-grid").num_columns(5).striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
                            ui.label(RichText::new(tr!("使う")).small().strong());
                            ui.label(RichText::new(tr!("名前")).small().strong());
                            ui.label(RichText::new(tr!("形式")).small().strong());
                            ui.label(RichText::new(tr!("種類")).small().strong());
                            ui.label(RichText::new(tr!("作者")).small().strong());
                            ui.end_row();
                            for p in &rows {
                                let mut on = !config.disabled.contains(&p.id);
                                let usable = matches!(p.kind, Kind::VideoEffect | Kind::AudioEffect | Kind::AudioOutput | Kind::PostExport | Kind::MediaImport);
                                if ui.add_enabled(usable, egui::Checkbox::without_text(&mut on)).on_hover_text(tr!("オフにすると、一覧から足せなくなり、付いているエフェクトは素通しになります")).changed() {
                                    if on {
                                        config.disabled.remove(&p.id);
                                    } else {
                                        config.disabled.insert(p.id.clone());
                                    }
                                    config_changed = true;
                                }
                                let sel = self.selected.as_deref() == Some(p.id.as_str());
                                if ui.selectable_label(sel, &p.name).clicked() {
                                    self.selected = Some(p.id.clone());
                                }
                                ui.label(p.format.label());
                                ui.label(RichText::new(p.kind.label()).small());
                                ui.label(RichText::new(&p.vendor).small());
                                ui.end_row();
                            }
                            for f in &untrusted {
                                ui.add_enabled(false, egui::Checkbox::without_text(&mut false)).on_disabled_hover_text(tr!("信頼していないので使いません (選んで「信頼するか確かめる...」)"));
                                let key = f.path.to_string_lossy().into_owned();
                                let name = lemonteavideo_plugin::ai::of_binary(&f.path).map(|a| a.manifest.name).unwrap_or_else(|| f.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
                                if ui.selectable_label(self.selected.as_deref() == Some(key.as_str()), RichText::new(name).weak()).clicked() {
                                    self.selected = Some(key);
                                }
                                ui.label(Format::of_path(&f.path).map(|x| x.label()).unwrap_or(""));
                                let declined = cat.config.trust.is_declined(&f.sha256);
                                ui.label(RichText::new(if declined { tr!("信頼していません") } else { tr!("確認待ち") }).small().color(ui.visuals().warn_fg_color));
                                ui.label("");
                                ui.end_row();
                            }
                            for f in &errors {
                                ui.label("");
                                let key = f.path.to_string_lossy().into_owned();
                                let name = f.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                                if ui.selectable_label(self.selected.as_deref() == Some(key.as_str()), RichText::new(name).color(ui.visuals().warn_fg_color)).clicked() {
                                    self.selected = Some(key);
                                }
                                ui.label(Format::of_path(&f.path).map(|x| x.label()).unwrap_or(""));
                                ui.label(RichText::new(tr!("使えません")).small().color(ui.visuals().warn_fg_color));
                                ui.label("");
                                ui.end_row();
                            }
                        });
                    });
                });
                ui.separator();
                // 右: 詳しい情報
                ui.vertical(|ui| {
                    // 長いファイルの場所などで窓を押し広げないように、横にも巻く
                    egui::ScrollArea::both().id_salt("pm-detail").max_height(list_h + 16.0).max_width(ui.available_width()).auto_shrink([false, false]).show(ui, |ui| {
                        let sel = self.selected.clone().unwrap_or_default();
                        if let Some(p) = rows.iter().find(|p| p.id == sel).or_else(|| cat.find(&sel)) {
                            details(ui, p, !config.disabled.contains(&p.id));
                            // 信頼したファイル・AI が作ったプラグイン
                            if let Some(f) = cat.cache.files.iter().find(|f| f.plugins.iter().any(|x| x.id == p.id)) {
                                ui.add_space(6.0);
                                if let Some(a) = lemonteavideo_plugin::ai::of_binary(&f.path) {
                                    ai_details(ui, &a);
                                }
                                if !lemonteavideo_plugin::trust::bundled(&f.path)
                                    && ui.button(tr!("信頼をやめる")).on_hover_text(tr!("このファイルを読み込まないようにします (付いているエフェクトは素通しになります。あとで信頼し直せます)")).clicked()
                                {
                                    revoke = Some((f.path.clone(), String::new()));
                                }
                            }
                        } else if let Some(f) = cat.cache.files.iter().find(|f| f.pending && f.path.to_string_lossy() == sel.as_str()) {
                            ui.heading(f.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
                            ui.label(RichText::new(f.path.display().to_string()).small());
                            let declined = cat.config.trust.is_declined(&f.sha256);
                            ui.colored_label(ui.visuals().warn_fg_color, if declined { tr!("信頼しないと決めたファイルです。読み込みません") } else { tr!("まだ信頼していないファイルです。信頼するまで読み込みません (名前・値などは信頼して調べたあとに分かります)") });
                            if let Some(a) = lemonteavideo_plugin::ai::of_binary(&f.path) {
                                ai_details(ui, &a);
                            }
                            if ui.button(tr!("信頼するか確かめる...")).clicked() {
                                offer = Some((*f).clone());
                            }
                        } else if let Some(f) = cat.cache.files.iter().find(|f| f.path.to_string_lossy() == sel.as_str()) {
                            ui.heading(f.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
                            ui.label(RichText::new(f.path.display().to_string()).small());
                            ui.colored_label(ui.visuals().warn_fg_color, tf!("読み込めません: {}", f.error.clone().unwrap_or_default()));
                            ui.label(RichText::new(tr!("このファイルは使いません (アプリを守るため、調べるのは別のプロセスで行っています)。プラグインを入れ直したら「探し直す」を押してください")).small().weak());
                        } else {
                            ui.label(RichText::new(tr!("一覧からプラグインを選ぶと、詳しい情報を出します")).weak());
                        }
                    });
                });
            });
        });
        if config_changed {
            if save { registry::set_config(config) } else { registry::set_config_unsaved(config) }
        }
        if let Some(f) = offer {
            self.trust.offer_file(&f);
        }
        if let Some(x) = revoke {
            registry::decline_files(&[x], save);
            self.message = Some(tr!("信頼をやめました (このファイルは読み込みません)").into());
        }
    }
}

/// 環境設定の「MCP からの操作」: AI (MCP) の操作でプラグインを信頼できるか（利用者の設定 `plugins.json` の `trust.allow_mcp`）。
/// `choice` は環境設定の下書き（「適用」で保存する）。`allow_ai`（MCP からの操作を受け付ける）がオフの間は、オフに見せて選べなくする。
/// `choice` は変えないので、オンに戻すと元の状態に戻る
pub fn mcp_trust_pref(ui: &mut egui::Ui, allow_ai: bool, choice: &mut bool) {
    let mut off = false;
    let r = ui.add_enabled(allow_ai, egui::Checkbox::new(if allow_ai { choice } else { &mut off }, tr!("MCP からプラグインを信頼できる")));
    r.on_disabled_hover_text(tr!("「MCP からの操作を受け付ける」がオフの間は、MCP からプラグインを信頼できません")).on_hover_text(
        tr!("オン (既定): AI (MCP) が置いたプラグインを、AI の操作で信頼して使えるようにできます
AI が、頼まれた機能をプラグインで作って足すときなどに、確認の画面を待たずに使えます
オフ: プラグインを信頼できるのは、この画面の確認だけです (AI はプラグインを置けますが、使うには確認の画面で信頼が要ります)"),
    );
}

/// 「MCP からプラグインを信頼できる」を、`allow_ai`（MCP からの操作を受け付ける）と利用者の選択 `choice`（None なら覚えているもの）に
/// 合わせて、変わるときだけ保存する。起動時にも呼ぶ（連動する前の版で「受け付ける」だけを切った設定をそろえる）
pub fn save_mcp_trust(allow_ai: bool, choice: Option<bool>) {
    let mut c = registry::catalog().config;
    let before = c.trust.clone();
    c.trust.set_mcp(allow_ai, choice.unwrap_or(before.mcp_choice()));
    if c.trust != before {
        registry::set_config(c);
    }
}

/// AI が作ったプラグインの説明・ソースコードの場所
fn ai_details(ui: &mut egui::Ui, a: &lemonteavideo_plugin::ai::AiPlugin) {
    let m = &a.manifest;
    ui.label(RichText::new(if m.from_collaborator { tr!("協力者の AI が作ったプラグイン") } else { tr!("AI が作ったプラグイン") }).strong().color(lemonteavideo_ui::theme::Pal::of(ui).warn()));
    if !m.description.is_empty() {
        ui.label(RichText::new(&m.description).small());
    }
    if !m.made_by.is_empty() {
        ui.label(RichText::new(tf!("作った AI: {}", m.made_by)).small().weak());
    }
    let n = lemonteavideo_plugin::ai::source_files(&a.dir).len();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tf!("ソースコード: {} ({n} 個のファイル)", a.source_dir().display())).small());
        if ui.small_button(tr!("ソースのフォルダを開く")).clicked() {
            crate::plugin_trust_ui::open_folder(&a.source_dir());
        }
    });
}

/// 詳しい情報
fn details(ui: &mut egui::Ui, p: &PluginInfo, enabled: bool) {
    ui.heading(&p.name);
    egui::Grid::new("pm-details").num_columns(2).spacing([10.0, 3.0]).show(ui, |ui| {
        let row = |ui: &mut egui::Ui, k: &str, v: String| {
            ui.label(RichText::new(k).small().weak());
            ui.label(RichText::new(v).small());
            ui.end_row();
        };
        row(ui, tr!("形式"), p.format.label().into());
        row(ui, tr!("種類"), p.kind.label().into());
        row(ui, tr!("作者"), p.vendor.clone());
        row(ui, tr!("版"), p.version.clone());
        row(ui, tr!("状態"), if enabled { tr!("使う").into() } else { tr!("使わない (無効)").into() });
        row(ui, "ID", p.id.clone());
        row(ui, tr!("ファイル"), p.bundle.display().to_string());
        if p.kind == Kind::AudioEffect || p.kind == Kind::Instrument {
            row(ui, tr!("入力 / 出力"), format!("{}ch / {}ch", p.channels.0, p.channels.1));
            row(ui, tr!("遅れ"), tf!("{} サンプル", p.latency));
            row(ui, tr!("プラグインの画面"), if p.has_gui { tr!("あり").into() } else { tr!("なし (一般的な値の画面だけ)").into() });
        }
        for (k, v) in &p.details {
            if !v.is_empty() {
                row(ui, lemonteavideo_i18n::tr(k), lemonteavideo_i18n::tr(v).to_string());
            }
        }
    });
    if !p.description.is_empty() {
        ui.label(RichText::new(&p.description).small());
    }
    let shown: Vec<&ParamInfo> = p.params.iter().filter(|x| !x.hidden).collect();
    egui::CollapsingHeader::new(tf!("値 {} 個 (隠しを除く。全部で {} 個)", shown.len(), p.params.len())).id_salt("pm-params").show(ui, |ui| {
        for x in shown.iter().take(200) {
            ui.label(RichText::new(tf!("{}  {}〜{} (既定 {}){}", x.name, fmt(x.min), fmt(x.max), default_label(x), if x.unit.is_empty() { String::new() } else { format!(" {}", x.unit) })).small());
        }
        if shown.len() > 200 {
            ui.label(RichText::new(tf!("ほか {} 個", shown.len() - 200)).small().weak());
        }
    });
}

fn fmt(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e9 { format!("{v:.0}") } else { format!("{v:.3}") }
}

// ---------------------------------------------------------------------------
// インスペクターのエフェクトの欄
// ---------------------------------------------------------------------------

/// エフェクトの列の場所
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Place {
    Clip { timeline: String, clip: String, audio: bool },
    Track { timeline: String, track: String },
    Timeline { timeline: String },
}

impl Place {
    fn list<'a>(&self, p: &'a lemonteavideo_core::Project) -> Option<&'a Vec<PluginEffect>> {
        match self {
            Place::Clip { timeline, clip, audio } => {
                let s = p.sequence(timeline)?;
                let (ti, ci) = s.find_clip(clip)?;
                let c = &s.tracks[ti].clips[ci];
                Some(if *audio { &c.audio_plugins } else { &c.video_plugins })
            }
            Place::Track { timeline, track } => Some(&p.sequence(timeline)?.track(track)?.audio_plugins),
            Place::Timeline { timeline } => Some(&p.sequence(timeline)?.settings.audio_plugins),
        }
    }

    fn command(&self, effects: Vec<PluginEffect>) -> Command {
        match self.clone() {
            Place::Clip { timeline, clip, audio } => Command::SetClipPlugins { timeline_id: timeline, clip_id: clip, audio, effects },
            Place::Track { timeline, track } => Command::SetTrackPlugins { timeline_id: timeline, track_id: track, effects },
            Place::Timeline { timeline } => Command::SetTimelinePlugins { timeline_id: timeline, effects },
        }
    }
}

/// 画面の結果を書き戻した列。その場所にそのエフェクト（番号で見る）がもうなければ None、変わらなければ Some(None)
fn write_back(p: &lemonteavideo_core::Project, place: &Place, uid: u64, ed: Option<&lemonteavideo_plugin::window::Edit>) -> Option<Option<Vec<PluginEffect>>> {
    let list = place.list(p)?;
    let i = list.iter().position(|e| e.uid.get() == uid)?;
    let Some(ed) = ed else { return Some(None) };
    let mut v = list.clone();
    v[i] = ed.apply_to(&list[i]);
    Some((v != *list).then_some(v))
}

/// 開いているプラグインの画面（エフェクトの列の場所と、エフェクトの番号 `EffectUid` ごと。順番は並べ替えで変わるので使わない）
#[derive(Default)]
pub struct Windows {
    open: HashMap<(Place, u64), lemonteavideo_plugin::window::PluginWindow>,
    /// 開けなかった理由
    errors: HashMap<(Place, u64), String>,
}

/// 開いているプラグインの画面で変わった結果を、プロジェクトの同じエフェクトに書き戻す（毎フレーム。インスペクターに出ていなくても）。
/// 利用者が閉じた画面と、エフェクトがなくなった画面（外した・クリップを消した・別のプロジェクトを開いた）を片付ける
pub fn poll_windows(ctx: &egui::Context, doc: Option<&mut Doc>) {
    if let Some(d) = &doc {
        note_sizes(d);
    }
    WINDOWS.with(|w| {
        let mut w = w.borrow_mut();
        if w.open.is_empty() {
            return;
        }
        let Some(doc) = doc else {
            w.open.clear();
            return;
        };
        let Windows { open, errors } = &mut *w;
        open.retain(|(place, uid), win| {
            if win.is_stuck() {
                errors.insert((place.clone(), *uid), tr!("プラグインの画面が開きませんでした (応答なし)").into());
                return false;
            }
            // 先に閉じたかを見る（閉じる前の最後の変化を受け取り損ねないように）
            let closed = win.is_closed();
            if closed && let Some(e) = win.error() {
                errors.insert((place.clone(), *uid), e);
            }
            let ed = win.poll();
            let Some(new) = write_back(&doc.editor.project, place, *uid, ed.as_ref()) else { return false };
            if let Some(v) = new
                && let Err(e) = doc.apply_merged(place.command(v), &format!("plug-gui:{uid}"))
            {
                eprintln!("プラグインの画面の変更を書き戻せません: {e}");
            }
            !closed
        });
        if !w.open.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    });
}

thread_local! {
    /// 映像のプラグインを付けたクリップの素材の大きさ（プロジェクトの版と、クリップの ID ごと）
    static SIZES: std::cell::RefCell<(Option<(String, u64)>, HashMap<String, (f64, f64)>)> = Default::default();
}

/// 素材の大きさを控える（値の画面が、割合で書かれた既定の値を画素の値で見せるのに使う）
fn note_sizes(doc: &Doc) {
    let now = Some((doc.seq_id.clone(), doc.revision()));
    SIZES.with(|s| {
        let mut s = s.borrow_mut();
        if s.0 == now {
            return;
        }
        let p = &doc.editor.project;
        let clips = doc.seq().tracks.iter().flat_map(|t| &t.clips).filter(|c| !c.video_plugins.is_empty());
        let size = |c: &Clip| {
            let lemonteavideo_core::ClipSource::Media { media_id, .. } = &c.source else { return None };
            let v = p.media.iter().find(|m| m.id == *media_id)?.info.as_ref()?.video.as_ref()?;
            Some((c.id.clone(), (v.width as f64, v.height as f64)))
        };
        *s = (now, clips.filter_map(size).collect());
    });
}

/// クリップの素材の大きさ（`note_sizes`）
pub fn source_size(clip: &str) -> Option<(f64, f64)> {
    SIZES.with(|s| s.borrow().1.get(clip).copied())
}

/// 値の既定（割合で書かれたものは「幅の 50%」のように）
pub fn default_label(x: &ParamInfo) -> String {
    match x.frac {
        0 => fmt(x.default),
        f => tf!("素材の{}の {}%", if f == 1 { tr!("幅") } else { tr!("高さ") }, fmt(x.default * 100.0)),
    }
}

thread_local! {
    static WINDOWS: std::cell::RefCell<Windows> = std::cell::RefCell::new(Windows::default());
}

/// 再生位置（タイムラインの時刻）
fn playhead(doc: &Doc) -> Rational {
    let fps = doc.fps();
    Rational::from_frames((doc.position() * fps.as_f64()).round() as i64, fps)
}

/// クリップのエフェクトの欄（インスペクター）
pub fn clip_section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip, track: &Track) -> Result<(), String> {
    if !matches!(clip.source, lemonteavideo_core::ClipSource::Media { .. } | lemonteavideo_core::ClipSource::Sequence { .. }) {
        return Ok(());
    }
    let audio = track.kind == TrackKind::Audio;
    let list = if audio { &clip.audio_plugins } else { &clip.video_plugins };
    // 映像のエフェクトは素材の映像のクリップだけ（グループ・文字には掛からない）
    if !audio && !matches!(clip.source, lemonteavideo_core::ClipSource::Media { .. }) {
        return Ok(());
    }
    // キーフレームを置く時刻は、キーフレームの画面と同じ決め方（再生位置をクリップの中に収める）
    let local = clip.local_time(crate::keyframe_ui::key_time(doc, clip));
    let sid = doc.seq_id.clone();
    let cid = clip.id.clone();
    let keyframes = doc.seq().settings.edit_extended;
    if audio {
        bit_perfect_note(ui, doc);
    }
    // 映像の外部プラグインは色を変えうるので、色拡張がオンのときだけ付けられる (core の `Command::SetClipPlugins` で確かめる)。
    // オフで何も付いていなければ、灰色の見出しと知らせだけ出す (付いているもの (古いプロジェクト) は外せるように、そのまま出す)
    if !audio && list.is_empty() && !doc.seq().settings.color_extended {
        ui.label(RichText::new(tr!("プラグインのエフェクト (映像)")).strong().color(ui.visuals().weak_text_color()));
        ui.label(RichText::new(tr!("色拡張をオンにすると使えます (タイムライン設定の「色拡張」)")).small().weak());
        return Ok(());
    }
    let mix_ch = doc.seq().settings.audio_layout.channels();
    // ビットパーフェクトでは音声のエフェクトに触れない (付いているもの (前からのもの) はそのまま。`Doc::bp_filter`)
    let locked = audio && !lemonteavideo_render::mixer::fx_enabled(&doc.editor.project, &doc.seq_id);
    let r = ui
        .add_enabled_ui(!locked, |ui| effects_ui(ui, &Place::Clip { timeline: sid.clone(), clip: cid.clone(), audio }, &format!("clip:{cid}:{}", if audio { "a" } else { "v" }), if audio { Kind::AudioEffect } else { Kind::VideoEffect }, list, local, keyframes, Some((cid.as_str(), audio)), None, mix_ch))
        .inner;
    match r {
        Some((effects, merge)) => {
            let cmd = Command::SetClipPlugins { timeline_id: sid, clip_id: cid.clone(), audio, effects };
            match merge {
                Some(k) => doc.apply_merged(cmd, &format!("plug:{cid}:{k}")).map(|_| ()),
                None => doc.apply(cmd).map(|_| ()),
            }
        }
        None => Ok(()),
    }
}

/// ビットパーフェクトのタイムラインでは音声のプラグインは掛からない（ユーザーの方針。`lemonteavideo_render::mixer::fx_enabled`）。
/// 付けたまま残せる（32-bit float などに戻すとまた掛かる）
fn bit_perfect_note(ui: &mut egui::Ui, doc: &Doc) {
    if !lemonteavideo_render::mixer::fx_enabled(&doc.editor.project, &doc.seq_id) {
        ui.colored_label(lemonteavideo_ui::theme::Pal::of(ui).warn(), tr!("ビットパーフェクトのタイムラインでは、音声のプラグインはプレビューでも書き出しでも掛からず、触れません (32-bit float などに戻すと掛かります)"));
    }
}

/// トラックのエフェクトの欄（音声トラック）
pub fn track_section(ui: &mut egui::Ui, doc: &mut Doc, track: &Track) -> Result<(), String> {
    if track.kind != TrackKind::Audio {
        return Ok(());
    }
    ui.separator();
    let at = playhead(doc);
    let sid = doc.seq_id.clone();
    let keyframes = doc.seq().settings.edit_extended;
    bit_perfect_note(ui, doc);
    let mix_ch = doc.seq().settings.audio_layout.channels();
    let locked = !lemonteavideo_render::mixer::fx_enabled(&doc.editor.project, &doc.seq_id);
    match ui.add_enabled_ui(!locked, |ui| effects_ui(ui, &Place::Track { timeline: sid.clone(), track: track.id.clone() }, &format!("track:{}", track.id), Kind::AudioEffect, &track.audio_plugins, at, keyframes, None, Some(Some(track.id.as_str())), mix_ch)).inner {
        Some((effects, merge)) => {
            let cmd = Command::SetTrackPlugins { timeline_id: sid, track_id: track.id.clone(), effects };
            match merge {
                Some(k) => doc.apply_merged(cmd, &format!("plug:{}:{k}", track.id)).map(|_| ()),
                None => doc.apply(cmd).map(|_| ()),
            }
        }
        None => Ok(()),
    }
}

/// タイムライン全体の音声のエフェクトの欄（インスペクターのタイムラインの欄。`SequenceSettings::audio_plugins`）。
/// 全部のトラックを混ぜた後に上から順に掛かり、そのあとに書き出しの音量の仕上げ（ラウドネス・ピーク）が掛かる。
/// 見た目と操作はトラックの欄と同じ（キーフレームの時刻もタイムラインの時刻）
pub fn timeline_section(ui: &mut egui::Ui, doc: &mut Doc) -> Result<(), String> {
    let sid = doc.seq_id.clone();
    let list = doc.seq().settings.audio_plugins.clone();
    let mix_ch = doc.seq().settings.audio_layout.channels();
    let keyframes = doc.seq().settings.edit_extended;
    let mut r = Ok(());
    egui::CollapsingHeader::new(RichText::new(tr!("タイムライン全体のプラグイン (音声)")).strong())
        // 空かどうかで開き具合を別に覚える (付けたら開いて見せる。何もないときは畳んでおく)
        .id_salt(("timeline-plugins", sid.as_str(), list.is_empty()))
        .default_open(!list.is_empty())
        .show(ui, |ui| {
            ui.label(RichText::new(tr!("全部のトラックを混ぜた音に、上から順に掛かります (書き出しのラウドネス・ピークの仕上げの前。仕上げをオフにすると、ここのエフェクトが最後になります)")).small().weak());
            bit_perfect_note(ui, doc);
            let at = playhead(doc);
            let locked = !lemonteavideo_render::mixer::fx_enabled(&doc.editor.project, &doc.seq_id);
            if let Some((effects, merge)) = ui.add_enabled_ui(!locked, |ui| effects_ui(ui, &Place::Timeline { timeline: sid.clone() }, &format!("timeline:{sid}"), Kind::AudioEffect, &list, at, keyframes, None, Some(None), mix_ch)).inner {
                let cmd = Command::SetTimelinePlugins { timeline_id: sid.clone(), effects };
                r = match merge {
                    Some(k) => doc.apply_merged(cmd, &format!("plug:timeline:{k}")).map(|_| ()),
                    None => doc.apply(cmd).map(|_| ()),
                };
            }
        });
    r
}

/// 自己テスト用: 次に描くプラグインのエフェクトの欄を、インスペクターの一番上までスクロールする（1 回だけ）
static SCROLL_TO_EFFECTS: AtomicBool = AtomicBool::new(false);

/// エフェクトの列の画面。変わったら (新しい列, まとめる鍵（スライダーのドラッグなど。None は 1 回の操作）)
/// `clip` はクリップのエフェクトの欄のとき（クリップの ID, 音声か）: キーフレームの行の出どころの色の印と「行で見る」を出す。
/// `bus` はトラック（Some(トラックの ID)）・タイムライン全体（None）の欄のとき: 値の横に値のグラフを開く [グラフ] を出す
#[allow(clippy::too_many_arguments)]
/// `mix_ch` はタイムラインの音声のチャンネル数（3ch 以上なら、ステレオまでの音声のプラグインの掛け方を選べる）
#[allow(clippy::too_many_arguments)]
fn effects_ui(ui: &mut egui::Ui, place: &Place, owner: &str, kind: Kind, list: &[PluginEffect], at: Rational, keyframes: bool, clip: Option<(&str, bool)>, bus: Option<Option<&str>>, mix_ch: usize) -> Option<(Vec<PluginEffect>, Option<String>)> {
    let mut out: Option<(Vec<PluginEffect>, Option<String>)> = None;
    let cat = registry::catalog_shown();
    ui.horizontal(|ui| {
        let head = ui.label(RichText::new(if kind == Kind::VideoEffect { tr!("プラグインのエフェクト (映像)") } else { tr!("プラグインのエフェクト (音声)") }).strong());
        if SCROLL_TO_EFFECTS.swap(false, Ordering::AcqRel) {
            head.scroll_to_me(Some(egui::Align::Min));
        }
        let usable = cat.usable(kind);
        ui.menu_button(tr!("+ 足す"), |ui| {
            if usable.is_empty() {
                ui.label(RichText::new(tr!("使えるプラグインがありません。「ファイル > プラグイン...」で探してください")).small().weak());
            }
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for p in &usable {
                    if ui.button(tf!("{}  ({}・{})", p.name, p.format.label(), p.vendor)).clicked() {
                        let mut v = list.to_vec();
                        v.push(PluginEffect::new(p.id.clone(), p.name.clone()));
                        out = Some((v, None));
                        ui.close();
                    }
                }
            });
        });
    });
    if list.is_empty() {
        ui.label(RichText::new(if kind == Kind::VideoEffect { tr!("OpenFX・LTV の映像のエフェクトを、素材のフレームに順に掛けます (位置・色補正の前)") } else { tr!("CLAP・VST3 の音声のエフェクトを順に掛けます") }).small().weak());
    }
    let n = list.len();
    for (i, e) in list.iter().enumerate() {
        let mut info = cat.find(&e.id).cloned();
        // 素材の大きさに対する割合で書かれた既定の値は、画素の値で見せる
        if let (Place::Clip { clip, .. }, Some(p)) = (place, info.as_mut())
            && p.params.iter().any(|x| x.frac != 0)
            && let Some(size) = source_size(clip)
        {
            p.params = std::mem::take(&mut p.params).into_iter().map(|x| x.sized(size)).collect();
        }
        let usable = info.is_some() && cat.enabled(&e.id);
        let id = ui.make_persistent_id((owner, i, &e.id));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
            .show_header(ui, |ui| {
                let mut on = e.enabled;
                if ui.checkbox(&mut on, "").on_hover_text(tr!("オフにすると素通し (設定は残す)")).changed() {
                    let mut v = list.to_vec();
                    v[i].enabled = on;
                    out = Some((v, None));
                }
                if let Some((cid, audio)) = clip {
                    let src = crate::keyframe_ui::Source::Plugin(audio, i);
                    let (mr, _) = ui.allocate_exact_size(egui::vec2(4.0, 14.0), egui::Sense::hover());
                    ui.painter().rect_filled(mr, 1.0, src.color());
                    if keyframes {
                        crate::keyframe_ui::show_button(ui, cid, src);
                    }
                }
                // 同じプラグインが 2 つ以上なら番号を付ける (キーフレームの行の見出しと同じ)
                let name = match &info {
                    Some(p) if usable => format!("{}  ({})", crate::keyframe_ui::plugin_title(list, i), p.format.label()),
                    Some(p) => tf!("{}  (無効にしたプラグイン・素通し)", p.name),
                    None => registry::missing_label(e),
                };
                ui.label(if usable { RichText::new(name) } else { RichText::new(name).color(ui.visuals().warn_fg_color) });
                if ui.add_enabled(i > 0, egui::Button::new("▲").small()).on_hover_text(tr!("前へ")).clicked() {
                    let mut v = list.to_vec();
                    v.swap(i, i - 1);
                    out = Some((v, None));
                }
                if ui.add_enabled(i + 1 < n, egui::Button::new("▼").small()).on_hover_text(tr!("後ろへ")).clicked() {
                    let mut v = list.to_vec();
                    v.swap(i, i + 1);
                    out = Some((v, None));
                }
                if ui.small_button("✕").on_hover_text(tr!("外す")).clicked() {
                    let mut v = list.to_vec();
                    v.remove(i);
                    out = Some((v, None));
                }
            })
            .body(|ui| {
                let Some(p) = info.as_ref() else {
                    ui.label(RichText::new(tr!("この PC にないため、値を出せません (設定は残しています)")).small().weak());
                    return;
                };
                // 3ch 以上のタイムライン: ステレオまでのプラグインをどのチャンネルに掛けるか
                if kind == Kind::AudioEffect && mix_ch > 2 {
                    if p.channels.1 as usize >= mix_ch {
                        ui.label(RichText::new(tf!("このプラグインは {mix_ch}ch に対応しているので、全部のチャンネルに掛けます")).small().weak());
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(tr!("チャンネル"));
                            let mut m = e.channel_mode;
                            egui::ComboBox::from_id_salt((owner, i, "channels")).selected_text(m.label()).show_ui(ui, |ui| {
                                for c in lemonteavideo_core::PluginChannels::ALL {
                                    ui.selectable_value(&mut m, c, c.label()).on_hover_text(c.hint());
                                }
                            })
                            .response
                            .on_hover_text(tf!("{}。プラグインが {mix_ch}ch の並びに対応していれば、この設定によらず全部のチャンネルに掛けます", m.hint()));
                            if m != e.channel_mode {
                                let mut v = list.to_vec();
                                v[i].channel_mode = m;
                                out = Some((v, None));
                            }
                        });
                    }
                }
                if p.has_gui {
                    let key = (place.clone(), e.uid.get());
                    // None = 開いていない、Some(false) = 開いている途中（読み込みに時間が掛かることがある）
                    let opened = WINDOWS.with(|w| w.borrow().open.get(&key).map(|x| x.is_opened()));
                    let label = match opened {
                        None => tr!("プラグインの画面を開く"),
                        Some(false) => tr!("開いています..."),
                        Some(true) => tr!("画面を開いています"),
                    };
                    if ui.add_enabled(opened.is_none(), egui::Button::new(label)).clicked() {
                        let r = lemonteavideo_plugin::window::PluginWindow::open(e, &p.name);
                        WINDOWS.with(|w| {
                            let mut w = w.borrow_mut();
                            w.errors.remove(&key);
                            match r {
                                Ok(win) => drop(w.open.insert(key.clone(), win)),
                                Err(err) => drop(w.errors.insert(key.clone(), err)),
                            }
                        });
                    }
                    if let Some(err) = WINDOWS.with(|w| w.borrow().errors.get(&key).cloned()) {
                        ui.colored_label(ui.visuals().warn_fg_color, err);
                    }
                }
                if let Some((v, k)) = param_rows(ui, owner, i, e, p, at, keyframes, bus, true) {
                    let mut l = list.to_vec();
                    l[i] = v;
                    out = Some((l, k));
                }
            });
    }
    out
}

/// 値の欄。変わったら (新しいエフェクト, まとめる鍵)
/// `bus` はトラック・タイムライン全体の欄のとき（`effects_ui` と同じ）: キーフレームを打てる値の ◆ の横に [グラフ]
/// `undo` は「元に戻す」で戻せる値か（プロジェクトの値）。つまみのダブルクリックで標準に戻すのは、そのときだけ
#[allow(clippy::too_many_arguments)]
pub fn param_rows(ui: &mut egui::Ui, owner: &str, idx: usize, e: &PluginEffect, p: &PluginInfo, at: Rational, keyframes: bool, bus: Option<Option<&str>>, undo: bool) -> Option<(PluginEffect, Option<String>)> {
    let mut out = None;
    let shown: Vec<&ParamInfo> = p.params.iter().filter(|x| !x.hidden).collect();
    // 値が多いプラグイン（VST3 には数千あるものも）は名前で絞る
    let fid = egui::Id::unique(("plug-filter", owner, idx));
    let mut filter: String = ui.ctx().data(|d| d.get_temp(fid)).unwrap_or_default();
    if shown.len() > 12 {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tf!("値 {} 個", shown.len())).small().weak());
            if ui.add(egui::TextEdit::singleline(&mut filter).hint_text(tr!("名前で絞る")).desired_width(140.0)).changed() {
                ui.ctx().data_mut(|d| d.insert_temp(fid, filter.clone()));
            }
        });
    }
    let fl = filter.to_lowercase();
    let list: Vec<&&ParamInfo> = shown.iter().filter(|x| fl.is_empty() || x.name.to_lowercase().contains(&fl)).take(40).collect();
    let values = e.values_at(at.as_f64());
    // 名前が長くても、つまみ・値・キーフレームのボタンが欄の外に出ないように（はみ出す名前は … にして、重ねると全部出る）
    let name_w = (ui.available_width() - 232.0).max(90.0);
    egui::Grid::new(("plug-params", owner, idx)).num_columns(3).spacing([8.0, 3.0]).show(ui, |ui| {
        for x in list {
            let name = egui::WidgetText::from(RichText::new(&x.name).small()).into_galley(ui, Some(egui::TextWrapMode::Truncate), name_w, egui::TextStyle::Small);
            ui.label(name);
            let cur = values.get(&x.key).copied().unwrap_or(x.default);
            let mut set = |v: f64, merge: bool| {
                let mut n = e.clone();
                n.set_value(&x.key, at, v);
                out = Some((n, merge.then(|| x.key.clone())));
            };
            match x.kind {
                ParamKind::Bool => {
                    let mut b = cur >= 0.5 * (x.min + x.max);
                    if ui.checkbox(&mut b, "").changed() {
                        set(if b { x.max } else { x.min }, false);
                    }
                }
                ParamKind::Choice => {
                    let n = x.choices.len().max(1);
                    // VST3 の段階は正規化した値（0〜1）、ほかは番号
                    let idx = if x.normalized { (cur * (n - 1) as f64).round() as usize } else { (cur - x.min).round().max(0.0) as usize }.min(n - 1);
                    let mut sel = idx;
                    egui::ComboBox::from_id_salt(("plug-choice", owner, &x.key)).selected_text(x.choices.get(idx).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                        for (k, c) in x.choices.iter().enumerate() {
                            ui.selectable_value(&mut sel, k, c);
                        }
                    });
                    if sel != idx {
                        set(if x.normalized { sel as f64 / (n - 1).max(1) as f64 } else { x.min + sel as f64 }, false);
                    }
                }
                ParamKind::Text | ParamKind::Path | ParamKind::Folder => {
                    let mut t = e.text.get(&x.key).cloned().unwrap_or_else(|| x.default_text.clone());
                    ui.horizontal(|ui| {
                        let changed = ui.add(egui::TextEdit::singleline(&mut t).desired_width(160.0)).changed();
                        let mut picked = None;
                        if x.kind != ParamKind::Text && ui.small_button(tr!("選ぶ...")).clicked() {
                            picked = if x.kind == ParamKind::Folder { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().pick_file() };
                        }
                        let was_picked = picked.is_some();
                        if let Some(p) = picked {
                            t = p.to_string_lossy().into_owned();
                        }
                        if changed || was_picked {
                            let mut n = e.clone();
                            n.text.insert(x.key.clone(), t.clone());
                            out = Some((n, changed.then(|| format!("text:{}", x.key))));
                        }
                    });
                }
                ParamKind::Float | ParamKind::Int => {
                    let mut v = cur;
                    let (lo, hi) = if x.max > x.min { (x.min, x.max) } else { (x.min, x.min + 1.0) };
                    let mut s = crate::edit_widgets::slider(&mut v, lo..=hi);
                    if x.kind == ParamKind::Int {
                        s = s.integer();
                    }
                    if !x.unit.is_empty() {
                        s = s.suffix(format!(" {}", x.unit));
                    }
                    let mut r = ui.add(s);
                    // 標準が範囲の端なら、端まで動かせば合うので付けない
                    if undo && x.default > lo && x.default < hi {
                        r = crate::edit_widgets::centered(ui, r, &mut v, x.default, &x.name).on_hover_text(format!("{}\n{}", tf!("標準: {}", default_label(x)), crate::edit_widgets::reset_tip()));
                    }
                    if r.changed() {
                        set(v, true);
                    }
                }
            }
            // キーフレーム（編集拡張がオンのとき）
            if keyframes && x.animates && matches!(x.kind, ParamKind::Float | ParamKind::Int) {
                let on = e.is_animated(&x.key);
                let at_key = e.keyframes.get(&x.key).is_some_and(|k| k.iter().any(|kf| kf.time == at));
                let txt = if at_key { "◆" } else if on { "◇" } else { "○" };
                let tip = if on { tr!("キーフレームあり。押すと外して今の値に固定します (値を変えると再生位置にキーフレームを置きます)") } else { tr!("キーフレームを入れる (再生位置に今の値で)") };
                ui.horizontal(|ui| {
                    if ui.small_button(txt).on_hover_text(tip).clicked() {
                        let mut n = e.clone();
                        n.toggle_keyframes(&x.key, at, x.default);
                        out = Some((n, None));
                    }
                    if let Some(track) = bus {
                        crate::keyframe_ui::graph_button(ui, track, idx, &x.key);
                    }
                });
            } else if keyframes && !x.kind.is_text() {
                // キーフレームを打てない値: 理由を出す (キーフレームの画面の「打てない値」の行と同じ)
                let why = if matches!(x.kind, ParamKind::Bool | ParamKind::Choice) { tr!("段階のある値 (オン / オフ・選択) です") } else { tr!("プラグインがこの値の自動化に対応していません") };
                ui.add_enabled(false, egui::Button::new("○").small()).on_disabled_hover_text(tf!("この値はキーフレームを打てません: {why}"));
            } else {
                ui.label("");
            }
            ui.end_row();
        }
    });
    out
}

// ---------------------------------------------------------------------------
// 音声の出力の設定
// ---------------------------------------------------------------------------

/// 出力の方式を変えたとき、デバイスの設定を方式に合わせる（プラグインの出力なら最初の出力先、WASAPI ならプラグインの値を消す）
pub fn normalize_output_device(plugin: bool, device: &mut String) {
    let is_plugin = lemonteavideo_playback::output::parse_plugin_device(device).is_some();
    if plugin && !is_plugin {
        *device = lemonteavideo_playback::output::plugin_outputs()
            .into_iter()
            .find_map(|(p, d)| d.ok().and_then(|d| d.first().map(|x| lemonteavideo_playback::output::plugin_device(&p.id, &x.id))))
            .unwrap_or_default();
    } else if !plugin && is_plugin {
        device.clear();
    }
}

/// 環境設定の「出力の方式」の、出力のプラグインの分（WASAPI の方式のあと）。プラグインが決めた方式の名前（`output_name`）を
/// 並べ、選んだものの下に出力先とプラグインの値を出す。選ぶと `mode` をプラグインの出力に、`device` をそのプラグインの最初の出力先にする
pub fn output_methods(ui: &mut egui::Ui, mode: &mut lemonteavideo_playback::output::OutputMode, device: &mut String) {
    use lemonteavideo_playback::output::{self as out, OutputMode};
    let methods = out::plugin_output_methods();
    let cur = (*mode == OutputMode::Plugin).then(|| out::parse_plugin_device(device).map(|x| x.0)).flatten();
    for (p, name) in &methods {
        let on = cur.as_deref() == Some(p.id.as_str());
        if ui.radio(on, name).on_hover_text(format!("{}  ({})", p.name, p.vendor)).clicked() && !on {
            let local = p.id.trim_start_matches("ltv:");
            let first = lemonteavideo_plugin::ltv::list_devices(&p.path, local).ok().and_then(|d| d.first().map(|x| x.id.clone())).unwrap_or_default();
            *mode = OutputMode::Plugin;
            *device = out::plugin_device(&p.id, &first);
        }
        let note = if p.description.is_empty() { tr!("開けないときは共有モードで鳴らして理由を出します").to_string() } else { tf!("{} (開けないときは共有モードで鳴らして理由を出します)", p.description) };
        ui.label(RichText::new(note).small().weak());
        if *mode == OutputMode::Plugin && out::parse_plugin_device(device).is_some_and(|x| x.0 == p.id) {
            ui.indent(("output-method", &p.id), |ui| output_prefs(ui, device, p));
        }
    }
    // 選んでいたプラグインがなくなった（無効にした・消した）
    if *mode == OutputMode::Plugin && !out::parse_plugin_device(device).is_some_and(|x| methods.iter().any(|(p, _)| p.id == x.0)) {
        ui.colored_label(ui.visuals().warn_fg_color, tr!("選んでいた出力のプラグインが見つからないため、共有モードで鳴らします。ほかの方式を選んでください"));
    }
}

/// 出力のプラグインを選んでいるときの、そのプラグインの出力先と値
fn output_prefs(ui: &mut egui::Ui, device: &mut String, p: &PluginInfo) {
    let local = p.id.trim_start_matches("ltv:");
    let devs = lemonteavideo_plugin::ltv::list_devices(&p.path, local);
    let did = lemonteavideo_playback::output::parse_plugin_device(device).map(|x| x.1).unwrap_or_default();
    match &devs {
        Ok(d) if !d.is_empty() => {
            let label = d.iter().find(|x| x.id == did).map(|x| x.name.clone()).unwrap_or_else(|| if did.is_empty() { tr!("選んでいません").into() } else { tf!("見つからない出力先 ({did})") });
            let mut sel = device.clone();
            ui.horizontal(|ui| {
                ui.label(tr!("出力先"));
                egui::ComboBox::from_id_salt(("plugin-output-device", &p.id)).width(320.0).selected_text(label).show_ui(ui, |ui| {
                    for x in d {
                        ui.selectable_value(&mut sel, lemonteavideo_playback::output::plugin_device(&p.id, &x.id), &x.name);
                    }
                });
            });
            *device = sel;
        }
        Ok(_) => {
            ui.colored_label(ui.visuals().warn_fg_color, tr!("このプラグインには使える出力先がありません"));
        }
        Err(e) => {
            ui.colored_label(ui.visuals().warn_fg_color, tf!("出力先の一覧を作れませんでした: {e}"));
        }
    }
    // プラグインの値（書き出す場所など）
    if let Some((pid, _)) = lemonteavideo_playback::output::parse_plugin_device(device)
        && !p.params.is_empty()
    {
        let cfg = registry::catalog().config;
        let e = cfg.setting(&pid);
        if let Some((n, _)) = param_rows(ui, "output", 0, &e, p, Rational::ZERO, false, None, false) {
            let mut c = cfg.clone();
            c.settings.insert(pid, n);
            registry::set_config(c);
        }
        ui.label(RichText::new(tr!("プラグインの値はすぐに保存します (「適用」は要りません)。変えたら、再生し直すと使われます")).small().weak());
    }
}

// ---------------------------------------------------------------------------
// 書き出しのあと
// ---------------------------------------------------------------------------

/// 書き出しのあとに使うと選んだプラグイン `id` を今使えるか。使えなければ名前と理由
fn post_export_state<'a>(cat: &'a registry::Catalog, id: &str) -> Result<&'a PluginInfo, (String, &'static str)> {
    let Some(p) = cat.find(id).filter(|p| p.kind == Kind::PostExport) else {
        return Err((id.split_once(':').map_or(id, |x| x.1).to_string(), tr!("この PC にないか、信頼していないプラグイン")));
    };
    if !cat.enabled(id) {
        return Err((p.name.clone(), tr!("無効にしているプラグイン")));
    }
    // 信頼したあとに入れ替わったファイルは読み込まない
    if !cat.trusted_now(p) {
        return Err((p.name.clone(), tr!("信頼していないプラグイン")));
    }
    Ok(p)
}

/// 書き出しの画面の「書き出しのあと」の欄（使うプラグインと値。設定はプラグインの設定に保存）
pub fn post_export_section(ui: &mut egui::Ui) {
    let cat = registry::catalog_shown();
    let list = cat.usable(Kind::PostExport);
    // 選んであるが今は使えないもの（書き出すときは飛ばす）。ここで外せるように出す
    let gone: Vec<(String, String, &str)> = cat.config.post_export.iter().filter_map(|id| post_export_state(&cat, id).err().map(|(n, w)| (id.clone(), n, w))).collect();
    if list.is_empty() && gone.is_empty() {
        return;
    }
    ui.separator();
    ui.label(RichText::new(tr!("書き出しのあと")).strong());
    ui.label(RichText::new(tr!("書き出したファイルを、プラグインで続けて処理します (別の大きさ・形式を作る、送るなど)")).small().weak());
    let mut cfg: Config = cat.config.clone();
    let mut changed = false;
    for (id, name, why) in &gone {
        let mut on = true;
        if ui.checkbox(&mut on, RichText::new(tf!("{name}  ({why}のため、書き出すときに飛ばします)")).color(ui.visuals().warn_fg_color)).changed() {
            cfg.post_export.retain(|x| x != id);
            changed = true;
        }
    }
    for p in list.iter().filter(|p| !gone.iter().any(|g| g.0 == p.id)) {
        let mut on = cfg.post_export.contains(&p.id);
        if ui.checkbox(&mut on, format!("{}  ({})", p.name, p.vendor)).on_hover_text(&p.description).changed() {
            if on {
                cfg.post_export.push(p.id.clone());
            } else {
                cfg.post_export.retain(|x| x != &p.id);
            }
            changed = true;
        }
        if on && !p.params.is_empty() {
            let e = cfg.setting(&p.id);
            ui.indent(("post", &p.id), |ui| {
                if let Some((n, _)) = param_rows(ui, &format!("post:{}", p.id), 0, &e, p, Rational::ZERO, false, None, false) {
                    cfg.settings.insert(p.id.clone(), n);
                    changed = true;
                }
            });
        }
    }
    if changed {
        registry::set_config(cfg);
    }
}

/// 書き出しのあとのプラグインを順に実行する（書き出しのスレッドから。`status` に今の進み具合、`cancel` で止める）。
/// 戻り値は作ったファイルとエラー
pub fn run_post_export(info: &lemonteavideo_plugin::ltv::ExportInfo, status: &Arc<Mutex<Option<(String, f64)>>>, cancel: &Arc<AtomicBool>) -> (Vec<PathBuf>, Vec<String>) {
    struct P<'a> {
        name: String,
        status: &'a Arc<Mutex<Option<(String, f64)>>>,
        cancel: &'a Arc<AtomicBool>,
        outputs: Vec<PathBuf>,
    }
    impl lemonteavideo_plugin::ltv::Progress for P<'_> {
        fn report(&mut self, f: f64, m: &str) {
            *self.status.lock().unwrap() = Some((format!("{}: {m}", self.name), f));
        }
        fn cancelled(&self) -> bool {
            self.cancel.load(Ordering::Relaxed)
        }
        fn add_output(&mut self, p: &std::path::Path) {
            self.outputs.push(p.to_path_buf());
        }
    }
    let cat = registry::catalog_shown();
    let mut outs = Vec::new();
    let mut errs = Vec::new();
    for id in &cat.config.post_export {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        // 信頼したあとに入れ替わったファイルは読み込まない
        let p = match post_export_state(&cat, id) {
            Ok(p) => p,
            Err((name, why)) => {
                errs.push(tf!("{name}: 飛ばしました ({why})"));
                continue;
            }
        };
        let e = cat.config.setting(id);
        let mut pr = P { name: p.name.clone(), status, cancel, outputs: Vec::new() };
        *status.lock().unwrap() = Some((tf!("{}: 始めています", p.name), -1.0));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lemonteavideo_plugin::ltv::run_post_export(&p.path, id.trim_start_matches("ltv:"), info, &e.params, &e.text, &mut pr))).unwrap_or_else(|_| Err("panic".into()));
        outs.extend(pr.outputs);
        if let Err(err) = r {
            errs.push(format!("{}: {err}", p.name));
        }
    }
    *status.lock().unwrap() = None;
    (outs, errs)
}

// ---------------------------------------------------------------------------
// 自己テスト
// ---------------------------------------------------------------------------

/// 自己テスト用: exe の隣の試験用・見本のプラグインの DLL を、一時フォルダに拡張子を変えて写し、探すフォルダにする（保存しない）。
/// 写したフォルダを返す
pub fn autotest_setup() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let tmp = std::env::temp_dir().join("lemonteavideo_autotest_plugins");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).ok()?;
    let mut n = 0;
    let mut copied = Vec::new();
    for (src, names) in [("lemonteavideo_plugin_testkit.dll", &["test_effects.clap", "test_effects.ofx"][..]), ("ltv_samples.dll", &["ltv_samples.ltvplugin"][..])] {
        let s = dir.join(src);
        if s.is_file() {
            for name in names {
                if std::fs::copy(&s, tmp.join(name)).is_ok() {
                    n += 1;
                    copied.push(tmp.join(name));
                }
            }
        }
    }
    // 写したものは信頼する (保存しない)
    let _ = registry::trust_files(&copied, false);
    println!("autotest: [プラグイン] 試験用・見本のプラグインを {n} 個写しました: {}", tmp.display());
    let mut cfg = registry::catalog().config;
    cfg.folders = vec![tmp.clone()];
    registry::set_config_unsaved(cfg);
    Some(tmp)
}

/// 自己テスト用: 再生位置の素材のクリップ（映像・音声）の ID。なければ（マルチカメラのグループだけなど）トラックを足して素材を置く（保存しない）
fn autotest_clip(doc: &mut Doc, kind: TrackKind) -> Option<String> {
    let t = doc.position();
    let found = doc.seq().tracks.iter().filter(|tr| tr.kind == kind).flat_map(|tr| tr.clips.iter()).find(|c| c.start.as_f64() <= t && t < c.end().as_f64() && matches!(c.source, lemonteavideo_core::ClipSource::Media { .. })).map(|c| c.id.clone());
    if found.is_some() {
        return found;
    }
    let sid = doc.seq_id.clone();
    let t0 = Rational::from_frames(((doc.position() - 1.0).max(0.0) * doc.fps().as_f64()).round() as i64, doc.fps());
    let m = doc.editor.project.media.iter().find(|m| m.info.as_ref().is_some_and(|i| if kind == TrackKind::Video { i.video.is_some() } else { !i.audio.is_empty() })).map(|m| m.id.clone())?;
    let tid = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind, name: if kind == TrackKind::Video { "FX".into() } else { "FX 音声".into() } }).ok().and_then(|o| o.created.first().cloned())?;
    let src = lemonteavideo_core::ClipSource::Media { media_id: m, stream_index: None };
    doc.apply(Command::AddClip { timeline_id: sid, track_id: tid, source: src, start: t0, source_in: Rational::integer(2), duration: Rational::integer(4), link: None }).ok().and_then(|o| o.created.first().cloned())
}

/// 自己テスト `--autotest-plugins`（`--autotest <出力.png>` と一緒に）の 1 フレーム分。終わったら true。
/// 0: 試験用・見本のプラグインを写して、この PC の標準のフォルダと一緒に探す（保存しない）→ 1: 終わるのを待って管理の窓を開き、
/// VST3 の kHs Gain（なければ最初のもの）を選んで撮る（`_manager.png`）→ 2: 再生位置の映像のクリップに OpenFX の反転、
/// 音声のクリップに VST3（なければ試験用の CLAP）を付けて映像のクリップを選んで撮る（`_inspector.png`）→ 3: 音声のクリップを選んで撮る（`_audio.png`）
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut Doc, mgr: &mut Manager, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &std::path::Path, done: &Arc<AtomicBool>) -> bool {
    let shot = |n: &str| {
        let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let is_done = done.load(Ordering::Acquire);
    let clip_on = |doc: &Doc, kind: TrackKind| -> Option<String> {
        let t = doc.position();
        let s = doc.seq();
        s.tracks.iter().filter(|tr| tr.kind == kind).flat_map(|tr| tr.clips.iter()).find(|c| c.start.as_f64() <= t && t < c.end().as_f64() && matches!(c.source, lemonteavideo_core::ClipSource::Media { .. })).map(|c| c.id.clone())
    };
    match *stage {
        0 => {
            doc.set_playing(false);
            mgr.unsaved = true;
            autotest_setup();
            mgr.start_scan(true, false);
            *memo = vec![el];
            *stage = 1;
        }
        1 if !mgr.scanning() => {
            mgr.poll();
            let cat = registry::catalog();
            let n: usize = cat.plugins().count();
            println!("autotest: [プラグイン] 探し終わりました ({:.1} 秒): {}", el - memo[0], mgr.message.clone().unwrap_or_default());
            for f in cat.cache.files.iter().filter(|f| f.error.is_some()) {
                println!("autotest: [プラグイン] 使えないファイル: {} ({})", f.path.display(), f.error.clone().unwrap_or_default());
            }
            for k in [Kind::VideoEffect, Kind::AudioEffect, Kind::AudioOutput, Kind::PostExport, Kind::MediaImport, Kind::Instrument, Kind::Other] {
                let v: Vec<String> = cat.plugins().filter(|p| p.kind == k).map(|p| format!("{} ({})", p.name, p.format.label())).collect();
                println!("autotest: [プラグイン] {}: {} 個 {:?}", k.label(), v.len(), v.iter().take(12).collect::<Vec<_>>());
            }
            let pick = cat.plugins().find(|p| p.name == "kHs Gain").or_else(|| cat.plugins().next()).map(|p| p.id.clone());
            if let Some(id) = pick {
                mgr.select(&id);
            }
            mgr.open = true;
            println!("autotest: [プラグイン] 全部で {n} 個");
            *memo = vec![el];
            *stage = 2;
        }
        2 if el > memo[0] + 1.5 => {
            shot("manager");
            *stage = 3;
        }
        3 if is_done => {
            mgr.open = false;
            let sid = doc.seq_id.clone();
            let cat = registry::catalog();
            // 再生位置に素材のクリップがなければ（マルチカメラのグループだけなど）、トラックを足して素材を置く（保存しない）
            let v = autotest_clip(doc, TrackKind::Video);
            // 色拡張がオフなら、映像のプラグインは付けられない (断られる) ことを確かめる
            if let (false, Some(v), Some(p)) = (doc.seq().settings.color_extended, &v, cat.usable(Kind::VideoEffect).first()) {
                let r = doc.apply(Command::SetClipPlugins { timeline_id: sid.clone(), clip_id: v.clone(), audio: false, effects: vec![PluginEffect::new(p.id.clone(), p.name.clone())] });
                println!("autotest: [プラグイン] 色拡張オフで映像のプラグインを付ける → {:?} (断られるはず)", r.map(|_| ()));
            }
            // 編集拡張 (キーフレームの印を出す)・色拡張 (映像のプラグインに要る) をオンにする（保存はしない）
            let mut st = doc.seq().settings.clone();
            st.edit_extended = true;
            st.color_extended = true;
            let _ = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
            let a = autotest_clip(doc, TrackKind::Audio);
            if let Some(v) = &v {
                let mut fx = Vec::new();
                if cat.find("ofx:jp.lemonkaju.test.invert").is_some() {
                    let mut e = PluginEffect::new("ofx:jp.lemonkaju.test.invert", "Test Invert");
                    e.params.insert("amount".into(), 1.0);
                    e.params.insert("tint.b".into(), 0.6);
                    fx.push(e);
                }
                if cat.find("ltv:jp.lemonkaju.sample.invert").is_some() {
                    let mut e = PluginEffect::new("ltv:jp.lemonkaju.sample.invert", "反転と明るさ (見本)");
                    e.params.insert("invert".into(), 0.0);
                    e.params.insert("brightness".into(), 0.1);
                    fx.push(e);
                }
                let r = doc.apply(Command::SetClipPlugins { timeline_id: sid.clone(), clip_id: v.clone(), audio: false, effects: fx });
                println!("autotest: [プラグイン] 映像のクリップ {v} に OpenFX・LTV のエフェクト → {:?}", r.map(|_| ()));
                doc.selected = vec![v.clone()];
                doc.selected_transitions.clear();
            }
            if let Some(a) = &a {
                let id = cat.plugins().find(|p| p.name == "kHs Gain").map(|p| (p.id.clone(), p.name.clone())).unwrap_or(("clap:jp.lemonkaju.test.gain".into(), "Test Gain".into()));
                let r = doc.apply(Command::SetClipPlugins { timeline_id: sid.clone(), clip_id: a.clone(), audio: true, effects: vec![PluginEffect::new(id.0.clone(), id.1)] });
                println!("autotest: [プラグイン] 音声のクリップ {a} に {} → {:?}", id.0, r.map(|_| ()));
            }
            *memo = vec![el, a.map(|_| 1.0).unwrap_or(0.0)];
            *stage = 4;
        }
        4 if el > memo[0] + 5.0 => {
            println!("autotest: [プラグイン] プレビュー: {} {:.1} ms, エラー {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error());
            shot("inspector");
            *stage = 5;
        }
        5 if is_done => {
            if let Some(a) = clip_on(doc, TrackKind::Audio) {
                doc.selected = vec![a];
            }
            *memo = vec![el];
            *stage = 6;
        }
        6 if el > memo[0] + 1.5 => {
            shot("audio");
            *stage = 7;
        }
        7 if is_done => {
            // タイムライン全体のエフェクト: 何も選ばず、インスペクターのタイムラインの欄に出す（ゲインと遅れ。ゲインの値にキーフレーム）
            let sid = doc.seq_id.clone();
            let cat = registry::catalog();
            let mut fx = Vec::new();
            if cat.find("clap:jp.lemonkaju.test.gain").is_some() {
                let mut e = PluginEffect::new("clap:jp.lemonkaju.test.gain", "Test Gain");
                e.params.insert("0".into(), -3.0);
                e.toggle_keyframes("0", playhead(doc), 0.0);
                fx.push(e);
            }
            if cat.find("clap:jp.lemonkaju.test.delay").is_some() {
                fx.push(PluginEffect::new("clap:jp.lemonkaju.test.delay", "Test Delay"));
            }
            let r = doc.apply(Command::SetTimelinePlugins { timeline_id: sid.clone(), effects: fx });
            println!("autotest: [プラグイン] タイムライン全体のエフェクト → {:?} / 編集拡張を使っているもの {:?}", r.map(|_| ()), doc.editor.project.keyframe_users(&sid));
            doc.selected.clear();
            doc.selected_track = None;
            doc.selected_transitions.clear();
            doc.selected_markers.clear();
            SCROLL_TO_EFFECTS.store(true, Ordering::Release);
            *memo = vec![el];
            *stage = 8;
        }
        8 if el > memo[0] + 1.5 => {
            shot("timeline");
            *stage = 9;
        }
        9 if is_done => return true,
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

/// `autotest_ltv_step` の、別のプロセスで調べた結果
static LTV_AUTOTEST_SCAN: Mutex<Option<scan::FileEntry>> = Mutex::new(None);

/// 自己テスト `--autotest-ltv <ファイル.ltvplugin>`（`--autotest <出力.png>` と一緒に。値は `--autotest-ltv-params "id=値,id=値"`）の 1 フレーム分。
/// 外部の LTV プラグイン（アプリに同梱しないもの）を確かめる。終わったら true。保存しない。
/// 0: ファイルを一時フォルダに写して、別のプロセスで調べて一覧に足す → 1: 中の映像のエフェクトを管理の窓で選んで撮る（`_manager.png`）
/// → 2: 再生位置の映像のクリップにそのエフェクト（値は既定 + 指定）を付けて選んで撮る（`_inspector.png`）
/// → 3: インスペクターをプラグインの欄までスクロールして撮る（`_params.png`）
#[allow(clippy::too_many_arguments)]
/// 自己テストから、画面の読み込み (`App::run_import`) に渡すファイル (main が取り出して、時刻 0 から並べる)
pub static AUTOTEST_IMPORT: std::sync::Mutex<Option<Vec<std::path::PathBuf>>> = std::sync::Mutex::new(None);

/// 自己テストで「読み込み方を選ぶ」画面に入れる値 ("id=値;id=値"。`--autotest-ltv-params` の "|" の後ろ)
pub static AUTOTEST_ASK_VALUES: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn autotest_ltv_step(ctx: &egui::Context, doc: &mut Doc, mgr: &mut Manager, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &std::path::Path, done: &Arc<AtomicBool>, file: &std::path::Path, params: &str) -> bool {
    let shot = |n: &str| {
        let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let is_done = done.load(Ordering::Acquire);
    let tmp = std::env::temp_dir().join("lemonteavideo_autotest_ltv");
    let copied = tmp.join(format!("{}.ltvplugin", file.file_stem().unwrap_or_default().to_string_lossy()));
    let found = || registry::catalog().plugins().filter(|p| p.path == copied && p.kind == Kind::VideoEffect).cloned().collect::<Vec<_>>();
    match *stage {
        0 => {
            doc.set_playing(false);
            mgr.unsaved = true;
            let _ = std::fs::remove_dir_all(&tmp);
            let _ = std::fs::create_dir_all(&tmp);
            match std::fs::copy(file, &copied) {
                Ok(_) => println!("autotest: [LTV] {} を写しました: {}", file.display(), copied.display()),
                Err(e) => println!("autotest: [LTV] {} を写せません: {e}", file.display()),
            }
            // そのファイルだけを別のプロセスで調べて、一覧に足す（この PC のほかのプラグインは調べ直さない。保存しない）
            let (exe, path) = (std::env::current_exe().unwrap_or_default(), copied.clone());
            *LTV_AUTOTEST_SCAN.lock().unwrap() = None;
            std::thread::spawn(move || {
                let e = scan::inspect_out_of_process(&exe, &path, scan::TIMEOUT);
                *LTV_AUTOTEST_SCAN.lock().unwrap() = Some(e);
            });
            *memo = vec![el];
            *stage = 1;
        }
        1 if LTV_AUTOTEST_SCAN.lock().unwrap().is_some() => {
            let entry = LTV_AUTOTEST_SCAN.lock().unwrap().take().unwrap();
            // 自己テストで写したファイルは信頼する (保存しない)
            let _ = registry::trust_files(std::slice::from_ref(&copied), false);
            let mut cache = registry::catalog().cache;
            cache.files.retain(|f| f.path != entry.path);
            cache.files.push(entry);
            registry::set_cache_unsaved(cache);
            let cat = registry::catalog();
            println!("autotest: [LTV] 調べ終わりました ({:.1} 秒)", el - memo[0]);
            for f in cat.cache.files.iter().filter(|f| f.path == copied) {
                println!("autotest: [LTV] 調べた結果: {} {}", f.path.display(), f.error.clone().unwrap_or_else(|| "使える".into()));
            }
            let list = found();
            for p in &list {
                println!("autotest: [LTV] 映像のエフェクト: {} ({} / {} / {}) 値 {} 個", p.name, p.id, p.vendor, p.version, p.params.len());
            }
            if let Some(p) = list.first() {
                mgr.select(&p.id);
            }
            // 素材の読み込みのプラグインなら、`--autotest-ltv-params` を読み込むファイル（";" 区切り）として読み込んで並べる (100〜)
            let imports: Vec<PluginInfo> = cat.plugins().filter(|p| p.path == copied && p.kind == Kind::MediaImport).cloned().collect();
            for p in &imports {
                println!("autotest: [LTV] 素材の読み込み: {} ({} / {}) 拡張子 {:?}", p.name, p.id, p.version, lemonteavideo_plugin::import::extensions_of(p));
                if list.is_empty() {
                    mgr.select(&p.id);
                }
            }
            mgr.open = true;
            *memo = vec![el];
            *stage = if list.is_empty() && !imports.is_empty() { 100 } else { 2 };
        }
        100 if el > memo[0] + 1.5 => {
            shot("manager");
            *stage = 101;
        }
        101 if is_done => {
            mgr.open = false;
            // 画面の読み込み (タイムラインに落としたときと同じ。変換は別のスレッドで、進み具合の画面が出る) を頼む
            // "ファイル;ファイル|値=..;値=.." (値は「読み込み方を選ぶ」画面に入れる)
            let (files, values) = params.split_once('|').unwrap_or((params, ""));
            *AUTOTEST_ASK_VALUES.lock().unwrap() = (!values.is_empty()).then(|| values.to_string());
            let files: Vec<std::path::PathBuf> = files.split(';').map(str::trim).filter(|s| !s.is_empty()).map(std::path::PathBuf::from).collect();
            *memo = vec![el, doc.editor.project.media.len() as f64, files.len() as f64];
            *AUTOTEST_IMPORT.lock().unwrap() = Some(files);
            *stage = 102;
        }
        102 if doc.editor.project.media.len() as f64 >= memo[1] + memo[2] || el > memo[0] + 120.0 => {
            println!("autotest: [LTV] 読み込み ({:.1} 秒)", el - memo[0]);
            for m in doc.editor.project.media.iter().skip(memo[1] as usize) {
                println!("autotest: [LTV]   {} {} 映像 {} 音声 {} 本 長さ {:?}", m.id, m.path, m.info.as_ref().and_then(|i| i.video.as_ref()).map(|v| format!("{}x{} {}", v.width, v.height, v.codec)).unwrap_or("なし".into()), m.info.as_ref().map(|i| i.audio.len()).unwrap_or(0), m.info.as_ref().map(|i| i.duration));
            }
            doc.seek(1.0);
            *memo = vec![el];
            *stage = 104;
        }
        104 if el > memo[0] + 4.0 => {
            println!("autotest: [LTV] プレビュー: エラー {:?}", doc.preview.error());
            shot("timeline");
            *stage = 103;
        }
        103 if is_done => return true,
        2 if el > memo[0] + 1.5 => {
            shot("manager");
            *stage = 3;
        }
        3 if is_done => {
            mgr.open = false;
            let sid = doc.seq_id.clone();
            let mut st = doc.seq().settings.clone();
            st.edit_extended = true;
            // 映像のプラグインは色拡張がオンのときだけ付けられる
            st.color_extended = true;
            let _ = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
            let v = autotest_clip(doc, TrackKind::Video);
            match (found().into_iter().next(), &v) {
                (Some(p), Some(v)) => {
                    let mut e = PluginEffect::new(p.id.clone(), p.name.clone());
                    for kv in params.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if let Some((k, x)) = kv.split_once('=')
                            && let Ok(x) = x.trim().parse::<f64>()
                        {
                            e.params.insert(k.trim().to_string(), x);
                        }
                    }
                    let r = doc.apply(Command::SetClipPlugins { timeline_id: sid, clip_id: v.clone(), audio: false, effects: vec![e] });
                    println!("autotest: [LTV] 映像のクリップ {v} に {} (値 {params:?}) → {:?}", p.id, r.map(|_| ()));
                    doc.selected = vec![v.clone()];
                    doc.selected_transitions.clear();
                }
                (p, v) => println!("autotest: [LTV] 付けられません (エフェクト {:?}, クリップ {v:?})", p.map(|p| p.id)),
            }
            *memo = vec![el];
            *stage = 4;
        }
        4 if el > memo[0] + 5.0 => {
            println!("autotest: [LTV] プレビュー: {} {:.1} ms, エラー {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error());
            shot("inspector");
            *stage = 5;
        }
        5 if is_done => {
            // インスペクターをプラグインの欄までスクロールして、値の一覧を撮る
            SCROLL_TO_EFFECTS.store(true, Ordering::Release);
            *memo = vec![el];
            *stage = 6;
        }
        6 if el > memo[0] + 1.5 => {
            shot("params");
            *stage = 7;
        }
        7 if is_done => return true,
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

#[cfg(test)]
mod window_tests {
    use super::*;
    use lemonteavideo_plugin::window::Edit;

    /// 「MCP からの操作を受け付ける」がオフの間は、プラグインの信頼は効かず、押しても変わらない。オンに戻したら前の選択に戻る
    #[test]
    fn plugin_trust_follows_ai_control() {
        let ctx = egui::Context::default();
        let run = |allow: bool, on: &mut bool, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 100.0))), events, ..Default::default() };
            ctx.run_ui(input, |ui| mcp_trust_pref(ui, allow, on)).drop_without_applying_deltas();
        };
        let p = egui::pos2(12.0, 12.0);
        let click = |allow: bool, on: &mut bool| {
            let b = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            run(allow, on, vec![egui::Event::PointerMoved(p)]);
            run(allow, on, vec![b(true)]);
            run(allow, on, vec![b(false)]);
        };
        for start in [true, false] {
            let mut on = start;
            click(false, &mut on);
            assert_eq!(on, start, "暗転している間は押しても選択は変わらない");
            click(true, &mut on);
            assert_eq!(on, !start, "受け付けている間は選べる");

            let mut t = lemonteavideo_plugin::trust::Trust::default();
            t.set_mcp(true, start);
            assert_eq!((t.allow_mcp, t.mcp_choice()), (start, start));
            t.set_mcp(false, t.mcp_choice());
            assert_eq!((t.allow_mcp, t.mcp_choice()), (false, start), "受け付けない間は効かず、選択は覚えている");
            // 保存して読み直しても (アプリを起動し直しても) 復元できる
            let mut t: lemonteavideo_plugin::trust::Trust = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
            t.set_mcp(true, t.mcp_choice());
            assert_eq!((t.allow_mcp, t.mcp_choice()), (start, start), "オンに戻したら元の状態");
        }
    }

    /// プロジェクトの値のつまみは、溝をダブルクリックするとプラグインの標準に戻る。「元に戻す」で戻せない値（出力・書き出しのあとの
    /// プラグイン）と、標準が端の値では戻らない
    #[test]
    fn double_click_resets_only_undoable_values() {
        use crate::edit_widgets::tests::{Stage, on_rail};
        let mut p: PluginInfo = serde_json::from_value(serde_json::json!({"id": "vst3:autotest.knobs", "format": "vst3", "kind": "audio_effect", "name": "つまみのテスト", "path": ""})).unwrap();
        p.params = vec![ParamInfo::float("a", "値a", -1.0, 1.0, 0.25), ParamInfo::float("b", "値b", 0.0, 1.0, 0.0)];
        lemonteavideo_plugin::registry::register(vec![p.clone()]);
        // タイムライン全体のプラグイン: 「元に戻す」1 回で、押す前とまったく同じに戻る
        let mut e = PluginEffect::new("vst3:autotest.knobs", "つまみのテスト");
        e.params = [("a".to_string(), 0.7), ("b".to_string(), 0.7)].into();
        let (mut d, mut st) = (Doc::new_empty_ext(true, true), Stage::new());
        d.apply(Place::Timeline { timeline: d.seq_id.clone() }.command(vec![e.clone()])).unwrap();
        let mut ui = |u: &mut egui::Ui, d: &mut Doc| timeline_section(u, d).unwrap();
        for _ in 0..3 {
            st.frame(&mut d, vec![], &mut ui);
        }
        let (before, n) = (d.editor.project.clone(), d.editor.undo_len());
        assert_eq!(st.clicks(&mut d, on_rail("値a", 0.9), 2, &mut ui).as_deref(), Some("値a"));
        let now = d.seq().settings.audio_plugins[0].params.clone();
        assert_eq!((now["a"], now["b"], d.editor.undo_len()), (0.25, 0.7, n + 1));
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before);
        // 値の欄だけを描く。`undo` が false なら、押した所へ動くだけ。標準が端の値も同じ
        for undo in [true, false] {
            let (e, rows) = (std::cell::RefCell::new(e.clone()), std::cell::RefCell::new(egui::Rect::NOTHING));
            let mut ui = |u: &mut egui::Ui, _: &mut Doc| {
                let now = e.borrow().clone();
                let r = u.scope(|u| param_rows(u, "test", 0, &now, &p, Rational::ZERO, false, None, undo));
                *rows.borrow_mut() = r.response.rect;
                if let Some((n, _)) = r.inner {
                    *e.borrow_mut() = n;
                }
            };
            let (mut d, mut st) = (Doc::new_empty(), Stage::new());
            st.frame(&mut d, vec![], &mut ui);
            st.frame(&mut d, vec![], &mut ui);
            // 2 回目 (false) は `centered` を通らないので、場所は 1 回目と同じ
            let a = on_rail("値a", 0.9);
            st.clicks(&mut d, a, 2, &mut ui);
            let at = e.borrow().params["a"];
            assert!(if undo { at == 0.25 } else { at > 0.8 }, "undo {undo}: {at}");
            let b = egui::pos2(a.x, rows.borrow().bottom() - 9.0);
            st.clicks(&mut d, b, 2, &mut ui);
            assert!(e.borrow().params["b"] > 0.8, "undo {undo}");
        }
    }

    /// 画面の結果は、並べ替えても同じエフェクトに入り、外した後・別のプロジェクトでは入らない
    #[test]
    fn write_back_follows_the_effect() {
        let mut ed = lemonteavideo_core::Editor::new(lemonteavideo_core::Project::new("p", Default::default()));
        let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let place = Place::Timeline { timeline: tl };
        let two = vec![PluginEffect::new("clap:a", "1"), PluginEffect::new("clap:a", "2")];
        ed.apply(place.command(two.clone())).unwrap();
        let uid = two[0].uid.get();
        let edit = Edit { state: Some("AAAA".into()), values: [("0".to_string(), 0.5)].into() };
        // 並べ替え
        ed.apply(place.command(vec![two[1].clone(), two[0].clone()])).unwrap();
        let v = write_back(&ed.project, &place, uid, Some(&edit)).unwrap().unwrap();
        assert_eq!((v[0].name.as_str(), v[0].state.as_deref()), ("2", None));
        assert_eq!((v[1].name.as_str(), v[1].state.as_deref(), v[1].params["0"]), ("1", Some("AAAA"), 0.5));
        ed.apply(place.command(v)).unwrap();
        // 同じ結果がもう 1 回来ても変わらない
        assert_eq!(write_back(&ed.project, &place, uid, Some(&edit)), Some(None));
        // 書き直された同じ並びの列 (AI からの JSON など) は番号を引き継ぐ
        let json = serde_json::to_string(place.list(&ed.project).unwrap()).unwrap();
        ed.apply(place.command(serde_json::from_str(&json).unwrap())).unwrap();
        assert!(write_back(&ed.project, &place, uid, None).is_some());
        // 外すと相手がない。元に戻すと同じ番号で戻る
        ed.apply(place.command(vec![two[1].clone()])).unwrap();
        assert_eq!(write_back(&ed.project, &place, uid, Some(&edit)), None);
        assert!(ed.undo());
        assert!(write_back(&ed.project, &place, uid, None).is_some());
        // 開き直した (別の) プロジェクトでは番号が違う
        let again: lemonteavideo_core::Project = serde_json::from_str(&serde_json::to_string(&ed.project).unwrap()).unwrap();
        assert_eq!(write_back(&again, &place, uid, Some(&edit)), None);
    }
}

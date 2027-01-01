//! プラグインの管理の画面（動画編集と音声編集で共通）: 一覧・絞り込み・詳しい情報・有効 / 無効・探すフォルダ・探し直す。
//! 調べるのは裏のスレッドから、ファイルごとに別のプロセス（自分の exe の `--plugin-scan`）で。信頼の確認は `plugin_trust`

use eframe::egui::{self, RichText};
use lemonteavideo_plugin::registry;
use lemonteavideo_plugin::scan::{self, Cache};
use lemonteavideo_plugin::{Format, Kind, ParamInfo, PluginInfo};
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
    /// 信頼の確認の画面
    pub trust: crate::plugin_trust::TrustDialog,
    /// 調べる前に呼ぶもの（調べる別のプロセスを裏の仕事に載せる関数を渡しておく。載せ分けをするときだけ効く）
    pub prepare: Option<fn()>,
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
    /// `prepare` は、調べる前に呼ぶもの
    pub fn new(prepare: fn(), unsaved: bool) -> Manager {
        Manager { prepare: Some(prepare), unsaved, ..Default::default() }
    }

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
        // 信頼していないファイルは調べない (確認を待つ印を付ける。`plugin_trust`)
        let trust = cat.config.trust.clone();
        let progress = Arc::new(Mutex::new((0, 0, PathBuf::new())));
        let cancel = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        let (p2, c2, r2) = (progress.clone(), cancel.clone(), result.clone());
        if let Some(f) = self.prepare {
            f();
        }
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
                    && let Some(d) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("プラグインを探すフォルダ"))).pick_folder()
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
        rows.retain(|p| self.format.is_none_or(|f| p.format == f) && self.kind.is_none_or(|k| if p.ara_only() { k == Kind::AudioEffect } else { p.kind == k }) && (q.is_empty() || p.name.to_lowercase().contains(&q) || p.vendor.to_lowercase().contains(&q)));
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
                                let usable = matches!(p.kind, Kind::VideoEffect | Kind::AudioEffect | Kind::AudioOutput | Kind::PostExport | Kind::MediaImport | Kind::Instrument) || p.ara_only();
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
                                ui.label(RichText::new(p.kind_label()).small());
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
    ui.label(RichText::new(if m.from_collaborator { tr!("協力者の AI が作ったプラグイン") } else { tr!("AI が作ったプラグイン") }).strong().color(crate::theme::Pal::of(ui).warn()));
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
            crate::plugin_trust::open_folder(&a.source_dir());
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
        row(ui, tr!("種類"), p.kind_label().into());
        row(ui, tr!("作者"), p.vendor.clone());
        row(ui, tr!("版"), p.version.clone());
        row(ui, tr!("状態"), if enabled { tr!("使う").into() } else { tr!("使わない (無効)").into() });
        row(ui, "ID", p.id.clone());
        row(ui, tr!("ファイル"), p.bundle.display().to_string());
        if p.kind == Kind::AudioEffect || p.kind == Kind::Instrument || p.ara_only() {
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

/// 値の既定（割合で書かれたものは「幅の 50%」のように）
pub fn default_label(x: &ParamInfo) -> String {
    match x.frac {
        0 => fmt(x.default),
        f => tf!("素材の{}の {}%", if f == 1 { tr!("幅") } else { tr!("高さ") }, fmt(x.default * 100.0)),
    }
}

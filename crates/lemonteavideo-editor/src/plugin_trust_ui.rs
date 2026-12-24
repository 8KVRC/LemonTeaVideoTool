//! プラグインの信頼の確認の画面（`lemonteavideo_plugin::trust`）。
//!
//! - 新しく見つかったプラグインのファイル（探した結果の「確認を待つ」もの）を 1 つの画面にまとめて出す。1 つずつ選んで信頼するか、
//!   「すべて信頼する」。選ばなかったものは信頼しない（同じ中身なら聞き直さない。プラグインの画面から信頼し直せる）。「あとで」は次に起動したときにまた聞く
//! - AI が作ったプラグイン（`ai`）は、説明・作った AI・ソースコードの場所を出す
//! - 協力者から受け取ったプロジェクトの `Plugins\` にある、協力者の AI が作ったプラグイン（`offer_packages`）も同じ画面で聞く。
//!   信頼したものだけを置き場所に写して使う（ソースコードのないものは使わない）
//! - 信頼したファイルは、呼んだ側（`plugin_ui::Manager`）が探し直して読み込む

use eframe::egui::{self, RichText};
use lemonteavideo_plugin::{Format, ai, registry, trust};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 画面の 1 行
pub struct Item {
    /// 置いてある DLL（受け取ったものは ZIP・フォルダの中の DLL）
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
    /// AI が作ったプラグインなら、その説明
    pub ai: Option<ai::AiPlugin>,
    /// 協力者から受け取った（まだ置いていない）
    pub package: bool,
    /// 信頼する（選んだ）
    pub trust: bool,
}

impl Item {
    fn key(&self) -> String {
        if self.package { format!("pkg:{}", self.sha256) } else { trust::key(&self.path) }
    }

    fn title(&self) -> String {
        match &self.ai {
            Some(a) if !a.manifest.name.is_empty() => a.manifest.name.clone(),
            _ => self.path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }
}

#[derive(Default)]
pub struct TrustDialog {
    pub items: Vec<Item>,
    pub open: bool,
    /// 「あとで」にしたもの（この起動のあいだは自動では出し直さない）
    later: HashSet<String>,
    /// 画面の上に出す文（協力者から受け取ったときなど）
    note: Option<String>,
    /// 画面を出したあとに中身が変わって、聞き直しているもの
    changed: Option<String>,
    /// 終わったときの知らせ（プラグインの画面に出す）
    pub message: Option<String>,
    /// 画面の場所と大きさ（自己テスト）
    pub rect: Option<egui::Rect>,
}

fn fmt_size(b: u64) -> String {
    if b >= 1_000_000 { format!("{:.1} MB", b as f64 / 1e6) } else { format!("{:.1} KB", b as f64 / 1e3) }
}

impl TrustDialog {
    fn has(&self, key: &str) -> bool {
        self.items.iter().any(|i| i.key() == key)
    }

    /// 確認を待っているファイル（信頼しないと決めたもの・あとでにしたものは除く）を足して画面を出す。
    /// AI (MCP) が信頼したがまだ調べていないファイルがあれば true（呼んだ側が探し直す）
    pub fn offer_pending(&mut self) -> bool {
        let cat = registry::catalog();
        let mut rescan = false;
        let mut added = 0;
        for f in cat.pending() {
            if cat.config.trust.is_trusted(&f.path, (f.size, f.modified)) {
                rescan = true;
                continue;
            }
            let k = trust::key(&f.path);
            if self.later.contains(&k) || self.has(&k) {
                continue;
            }
            self.items.push(Item { path: f.path.clone(), sha256: f.sha256.clone(), size: f.size, ai: ai::of_binary(&f.path), package: false, trust: false });
            added += 1;
        }
        if added > 0 {
            self.open = true;
        }
        rescan
    }

    /// プラグインの画面から: 確認を待つ・信頼しないと決めたファイル `f` を聞き直す
    pub fn offer_file(&mut self, f: &lemonteavideo_plugin::scan::FileEntry) {
        let k = trust::key(&f.path);
        self.later.remove(&k);
        if !self.has(&k) {
            self.items.push(Item { path: f.path.clone(), sha256: f.sha256.clone(), size: f.size, ai: ai::of_binary(&f.path), package: false, trust: true });
        }
        self.open = true;
    }

    /// 協力者から受け取ったプロジェクトのフォルダ `project_dir` の `Plugins\` にある、AI が作ったプラグインを聞く。
    /// 同じ中身のものを信頼して置いてあれば聞かない。聞いた数を返す
    pub fn offer_packages(&mut self, project_dir: &Path) -> usize {
        let pkgs = ai::list(&project_dir.join(ai::BUNDLE_DIR));
        if pkgs.is_empty() {
            return 0;
        }
        let cat = registry::catalog();
        let installed: Vec<(String, PathBuf)> = ai::root().map(|r| ai::list(&r)).unwrap_or_default().into_iter().filter_map(|p| Some((trust::sha256_file(&p.binary)?, p.binary))).collect();
        let mut n = 0;
        let mut no_source = Vec::new();
        for p in pkgs {
            let Some(sha) = trust::sha256_file(&p.binary) else { continue };
            if cat.config.trust.is_declined(&sha) || installed.iter().any(|(h, b)| *h == sha && cat.config.trust.is_trusted_now(b)) {
                continue;
            }
            if !p.has_source() {
                no_source.push(p.manifest.name.clone());
                continue;
            }
            let item = Item { path: p.binary.clone(), sha256: sha, size: std::fs::metadata(&p.binary).map(|m| m.len()).unwrap_or(0), ai: Some(p), package: true, trust: false };
            if !self.has(&item.key()) {
                self.items.push(item);
                n += 1;
            }
        }
        if !no_source.is_empty() {
            self.message = Some(tf!("ソースコードのないプラグインは使いません: {}", no_source.join(tr!("、"))));
        }
        if n > 0 {
            self.note = Some(tr!("協力者から受け取ったプロジェクトに、協力者の AI が作ったプラグインが入っています。プロジェクトで使っているので、信頼すると置いて使えるようになります。").into());
            self.open = true;
        }
        n
    }

    /// 選んだもの（`all` ならすべて）を信頼し、ほかは信頼しない。信頼したものがあれば true（呼んだ側が探し直す）
    pub fn apply(&mut self, all: bool, save: bool) -> bool {
        let root = ai::root();
        let mut errors = Vec::new();
        let (mut trusted, mut declined) = (0, 0);
        let mut decline = Vec::new();
        let mut decline_sha = Vec::new();
        let mut again = Vec::new();
        for mut it in std::mem::take(&mut self.items) {
            if all || it.trust {
                // 画面に出した中身と今の中身が違えば、信頼せずに今の中身で聞き直す
                let now = trust::sha256_file(&it.path).unwrap_or_default();
                if now != it.sha256 && !now.is_empty() {
                    it.size = std::fs::metadata(trust::content_file(&it.path)).map(|m| m.len()).unwrap_or(0);
                    it.sha256 = now;
                    it.trust = false;
                    again.push(it);
                    continue;
                }
                let path = if it.package {
                    match (root.as_deref(), it.ai.as_ref()) {
                        (Some(r), Some(p)) => match ai::install_package(r, p) {
                            Ok(x) => x.binary,
                            Err(e) => {
                                errors.push(e);
                                continue;
                            }
                        },
                        _ => continue,
                    }
                } else {
                    it.path.clone()
                };
                match registry::trust_shown(&path, &it.sha256, save) {
                    Ok(()) => trusted += 1,
                    Err(e) => errors.push(e),
                }
            } else if it.package {
                decline_sha.push(it.sha256.clone());
                declined += 1;
            } else {
                decline.push((it.path.clone(), it.sha256.clone()));
                declined += 1;
            }
        }
        if !decline.is_empty() {
            registry::decline_files(&decline, save);
        }
        if !decline_sha.is_empty() {
            let mut c = registry::catalog().config;
            c.trust.declined.extend(decline_sha);
            if save { registry::set_config(c) } else { registry::set_config_unsaved(c) }
        }
        let mut m = tf!("{trusted} 個のプラグインを信頼しました");
        if declined > 0 {
            m += &tf!("・{declined} 個は信頼しません (プラグインの画面から信頼し直せます)");
        }
        if !errors.is_empty() {
            m += &tf!("。エラー: {}", errors.join(" / "));
        }
        self.message = Some(m);
        self.open = !again.is_empty();
        self.changed = self.open.then(|| tr!("この画面を出したあとに、ファイルの中身が変わりました。下の内容を確かめて、もう一度選んでください。").into());
        self.items = again;
        if !self.open {
            self.note = None;
        }
        trusted > 0
    }

    /// 「あとで」: 今は決めない（次に起動したときにまた聞く）
    pub fn later(&mut self) {
        for it in std::mem::take(&mut self.items) {
            self.later.insert(it.key());
        }
        self.open = false;
        self.note = None;
    }

    /// 画面を描く。信頼したものがあれば true（呼んだ側が探し直す）
    pub fn show(&mut self, ctx: &egui::Context, save: bool) -> bool {
        if !self.open || self.items.is_empty() {
            self.open = false;
            self.rect = None;
            return false;
        }
        let mut open = true;
        let mut act: Option<bool> = None;
        let mut later = false;
        let n = self.items.len();
        let r = egui::Window::new(tr!("プラグインの確認"))
            .id(egui::Id::unique("plugin-trust"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([780.0, 560.0])
            .min_size([520.0, 300.0])
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                egui::Panel::bottom("pt-buttons").frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6))).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(tr!("すべて選ぶ")).clicked() {
                            self.items.iter_mut().for_each(|i| i.trust = true);
                        }
                        if ui.button(tr!("すべて外す")).clicked() {
                            self.items.iter_mut().for_each(|i| i.trust = false);
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("すべて信頼する"))).clicked() {
                                act = Some(true);
                            }
                            let k = self.items.iter().filter(|i| i.trust).count();
                            if ui.button(tf!("選んだものだけ信頼する ({k}/{n})")).on_hover_text(tr!("選ばなかったものは信頼しません (同じ中身なら聞き直しません。プラグインの画面から信頼し直せます)")).clicked() {
                                act = Some(false);
                            }
                            if ui.button(tr!("あとで")).on_hover_text(tr!("今は決めません (読み込まず、次に起動したときにまた聞きます)")).clicked() {
                                later = true;
                            }
                        });
                    });
                });
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let pkgs = self.items.iter().filter(|i| i.package).count();
                    let head = if pkgs == n {
                        tf!("受け取ったプラグインが {n} 個あります")
                    } else if pkgs > 0 {
                        tf!("確かめるプラグインが {n} 個あります (受け取ったもの {pkgs} 個)")
                    } else {
                        tf!("新しいプラグインが {n} 個見つかりました")
                    };
                    ui.label(RichText::new(head).heading());
                    if let Some(t) = &self.changed {
                        ui.colored_label(ui.visuals().warn_fg_color, t);
                    }
                    if let Some(t) = self.note.as_ref().filter(|_| pkgs > 0) {
                        ui.label(t);
                    }
                    ui.label(RichText::new(tr!("信頼したプラグインだけを読み込んで使います。プラグインはこの PC の中で何でもできるプログラムなので、出どころの分かるものだけを信頼してください。信頼しないものは読み込みません。")).small());
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().id_salt("pt-list").auto_shrink([false, false]).show(ui, |ui| {
                        for it in self.items.iter_mut() {
                            item_ui(ui, it);
                            ui.add_space(4.0);
                        }
                    });
                });
            });
        self.rect = r.map(|r| r.response.rect);
        if !open || later {
            self.later();
            return false;
        }
        match act {
            Some(all) => self.apply(all, save),
            None => false,
        }
    }
}

/// フォルダ `dir` をエクスプローラーで開く。絶対パスで、ドライブの直下より深い、ある (フォルダの) ときだけ。
/// 自己テスト (`--autotest`) では開かない (利用者の画面に窓を出さない)
pub fn open_folder(dir: &Path) {
    let deep = dir.is_absolute() && dir.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count() >= 1;
    if !deep || !dir.is_dir() || std::env::args().any(|a| a.starts_with("--autotest")) {
        return;
    }
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
}

fn item_ui(ui: &mut egui::Ui, it: &mut Item) {
    let pal = lemonteavideo_ui::theme::Pal::of(ui);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.checkbox(&mut it.trust, "");
            ui.label(RichText::new(it.title()).strong());
            if let Some(f) = Format::of_path(&it.path) {
                ui.label(RichText::new(f.label()).small());
            }
            if it.ai.is_some() {
                let t = if it.package || it.ai.as_ref().is_some_and(|a| a.manifest.from_collaborator) { tr!("協力者の AI が作成") } else { tr!("AI が作成") };
                ui.label(RichText::new(t).small().color(pal.warn()));
            }
        });
        ui.label(RichText::new(it.path.display().to_string()).small().weak());
        ui.label(RichText::new(format!("{}  SHA-256 {}", fmt_size(it.size), it.sha256.get(..16).unwrap_or(&it.sha256))).small().weak());
        if let Some(a) = &it.ai {
            let m = &a.manifest;
            if !m.description.is_empty() {
                ui.label(RichText::new(&m.description).small());
            }
            let mut facts = Vec::new();
            if !m.made_by.is_empty() {
                facts.push(tf!("作った AI: {}", m.made_by));
            }
            if !m.language.is_empty() {
                facts.push(tf!("言語: {}", m.language));
            }
            if !m.build.is_empty() {
                facts.push(tf!("ビルド: {}", m.build));
            }
            if !facts.is_empty() {
                ui.label(RichText::new(facts.join("   ")).small().weak());
            }
            let files = ai::source_files(&a.dir);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tf!("ソースコード: {} ({} 個のファイル)", a.source_dir().display(), files.len())).small());
                if ui.small_button(tr!("ソースのフォルダを開く")).clicked() {
                    open_folder(&a.source_dir());
                }
            });
            if it.package || m.from_collaborator {
                ui.label(
                    RichText::new(tr!("協力者の AI が作ったプラグインです。ソースコードを確かめてから信頼してください (AI にソースを読ませて安全か確かめられます。MCP の get_plugin_source)"))
                        .small()
                        .color(pal.warn()),
                );
            }
        }
    });
}

// ---------------------------------------------------------------------------
// 協力者に渡す・返す
// ---------------------------------------------------------------------------

/// 協力者に渡す・返すもの `b` に、プロジェクト `p` で使っている AI が作った LTV プラグイン (返すときは足したものだけ) を、
/// DLL・説明・ソースコードと一緒に入れる (`Plugins/<名前>/`)。ソースコードのないものは入れない (`refused_plugins` に理由)。
/// AI が作ったものでないプラグイン (市販のもの・利用者が自分で入れたもの) は入れない
pub fn bundle_ai_plugins(b: &mut lemonteavideo_core::collab::Bundle, p: &lemonteavideo_core::Project, give_back: bool) {
    let ids: Vec<String> = if give_back { b.added_plugins.iter().map(|x| x.0.clone()).collect() } else { lemonteavideo_core::collab::used_plugins(p).into_keys().collect() };
    let mut seen = HashSet::new();
    for id in ids {
        let Some(info) = registry::find(&id) else { continue };
        if info.format != Format::Ltv {
            continue;
        }
        let Some(a) = ai::of_binary(&info.path) else { continue };
        if !seen.insert(trust::key(&a.dir)) {
            continue;
        }
        let r = ai::bundle_files(&a).and_then(|files| b.add_plugin_files(&a.manifest.name, files));
        if let Err(e) = r {
            b.refused_plugins.push(e);
        }
    }
}

// ---------------------------------------------------------------------------
// 自己テスト
// ---------------------------------------------------------------------------

type Script = Vec<(f64, Vec<egui::Event>, egui::Modifiers)>;

/// `a` で押して `b` まで動かして離す台本
fn drag(a: egui::Pos2, b: egui::Pos2) -> Script {
    let m = egui::Modifiers::NONE;
    let button = |p, pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: m };
    // 自己テストの 1 コマは遅いことがあるので、押す・動かす・離すが同じコマにまとまらないようにゆっくり動かす
    // (2K の画面で 1 コマが 0.3 秒ほどかかることがある)
    let mut v = vec![(0.0, vec![egui::Event::PointerMoved(a)], m), (0.8, vec![button(a, true)], m)];
    for k in 1..=12 {
        v.push((1.6 + k as f64 * 0.4, vec![egui::Event::PointerMoved(a + (b - a) * (k as f32 / 12.0))], m));
    }
    v.push((7.0, vec![button(b, false)], m));
    v
}

/// 自己テスト `--autotest-plugin-trust`（`--autotest <出力.png>` と一緒に。保存しない。AI が作ったプラグインの置き場所は一時フォルダ）の 1 フレーム分。終わったら true。
/// 0: 一時フォルダに、AI が作ったプラグイン (見本の DLL + ひな形のソース)・協力者から受け取ったプラグイン (渡す ZIP の Plugins の並び)・
/// ふつうの新しいプラグイン (試験用の CLAP) を置いて探す → 1: 確認の画面を出して AI の 2 つだけ選び撮る (`_trust.png`) →
/// 2: 選んだものだけ信頼して探し直し、読み込めたかを出す。管理の窓で AI のプラグインを選んで撮る (`_manager.png`) →
/// 3: 窓の右下の角を上へドラッグして縮め (`_manager_short.png`)、下へドラッグして伸ばす (`_manager_tall.png`)。高さを出す
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut crate::state::Doc, mgr: &mut crate::plugin_ui::Manager, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &Path, done: &std::sync::Arc<std::sync::atomic::AtomicBool>, script: &mut Option<Script>) -> bool {
    use std::sync::atomic::Ordering;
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
    let tmp = std::env::temp_dir().join("lemonteavideo_autotest_trust");
    let root = tmp.join("ai_plugins");
    match *stage {
        0 => {
            doc.set_playing(false);
            mgr.unsaved = true;
            let _ = std::fs::remove_dir_all(&tmp);
            // AI が作ったプラグインの置き場所を一時フォルダにする (利用者の %LOCALAPPDATA% には書かない。調べる子のプロセスにも渡る)
            unsafe { std::env::set_var("LEMONTEAVIDEO_AI_PLUGINS", &root) };
            let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default();
            let sample = exe_dir.join("ltv_samples.dll");
            let sdk = tmp.join("sdk");
            if let Err(e) = ai::write_sdk(&sdk) {
                println!("autotest: [信頼] SDK を写せません: {e}");
            }
            let req = |name: &str, description: &str, made_by: &str| ai::InstallRequest {
                name: name.into(),
                binary: sample.clone(),
                source: Some(sdk.join("template-rust")),
                description: description.into(),
                build: "cargo build --release".into(),
                language: "Rust".into(),
                made_by: made_by.into(),
            };
            match ai::install(&root, &req("invert_by_ai", "色を反転する映像のエフェクト (自己テスト。中身は見本の DLL)", "Claude Code (自己テスト)")) {
                Ok(p) => println!("autotest: [信頼] AI が作ったプラグインを置きました: {} (ソース {} 個)", p.binary.display(), ai::source_files(&p.dir).len()),
                Err(e) => println!("autotest: [信頼] AI が作ったプラグインを置けません: {e}"),
            }
            // 協力者の AI が作ったプラグイン: 協力者の置き場所に作り、渡す ZIP・フォルダの Plugins の並びに写す
            let theirs = tmp.join("collaborator_ai_plugins");
            match ai::install(&theirs, &req("collab_fx", "協力者の AI が作った映像のエフェクト (自己テスト)", "協力者の AI (自己テスト)")).and_then(|p| ai::bundle_files(&p)) {
                Ok(files) => {
                    for (src, rel) in files {
                        let to = tmp.join("pkg").join(ai::BUNDLE_DIR).join(&rel);
                        let _ = std::fs::create_dir_all(to.parent().unwrap());
                        let _ = std::fs::copy(src, to);
                    }
                }
                Err(e) => println!("autotest: [信頼] 協力者のプラグインを作れません: {e}"),
            }
            // ふつうの新しいプラグイン (信頼しない方を選ぶ)
            let plain = tmp.join("plain");
            let _ = std::fs::create_dir_all(&plain);
            let _ = std::fs::copy(exe_dir.join("lemonteavideo_plugin_testkit.dll"), plain.join("test_effects.clap"));
            let mut cfg = registry::catalog().config;
            cfg.folders = vec![plain];
            registry::set_config_unsaved(cfg);
            mgr.start_scan(false, false);
            *memo = vec![el];
            *stage = 1;
        }
        1 if !mgr.scanning() => {
            mgr.poll();
            mgr.trust.offer_pending();
            let n = mgr.trust.offer_packages(&tmp.join("pkg"));
            println!("autotest: [信頼] 探し終わりました ({:.1} 秒)。受け取ったプラグイン {n} 個", el - memo[0]);
            for it in mgr.trust.items.iter_mut() {
                it.trust = it.ai.is_some() && it.path.starts_with(&tmp);
                println!("autotest: [信頼]   {} {} AI {} 受け取った {} 選ぶ {}", it.title(), it.path.display(), it.ai.is_some(), it.package, it.trust);
            }
            *memo = vec![el];
            *stage = 2;
        }
        2 if el > memo[0] + 1.5 => {
            println!("autotest: [信頼] 確認の画面 {:?}", mgr.trust.rect);
            shot("trust");
            *stage = 3;
        }
        3 if is_done => {
            mgr.trust.apply(false, false);
            println!("autotest: [信頼] {}", mgr.trust.message.clone().unwrap_or_default());
            mgr.start_scan(false, false);
            *stage = 4;
        }
        4 if !mgr.scanning() => {
            mgr.poll();
            let cat = registry::catalog();
            for f in cat.cache.files.iter().filter(|f| f.path.starts_with(&tmp)) {
                let names: Vec<String> = f.plugins.iter().map(|p| format!("{} ({})", p.name, p.id)).collect();
                println!("autotest: [信頼]   {} 確認待ち {} 信頼しない {} 信頼 {} プラグイン {:?} {}", f.path.display(), f.pending, cat.config.trust.is_declined(&f.sha256), cat.config.trust.is_trusted_now(&f.path), names, f.error.clone().unwrap_or_default());
            }
            let usable: Vec<String> = cat.usable(lemonteavideo_plugin::Kind::VideoEffect).into_iter().filter(|p| p.path.starts_with(&tmp)).map(|p| p.name).collect();
            println!("autotest: [信頼] 信頼したあとに使える映像のエフェクト (一時フォルダの分): {usable:?}");
            if let Some(p) = cat.plugins().find(|p| p.path.starts_with(&root)) {
                mgr.select(&p.id);
                // 協力者に渡すもの: プロジェクトの写しのクリップに付けて、ソースコードと一緒に Plugins に入るか
                let mut proj = doc.editor.project.clone();
                if let Some(c) = proj.sequences.iter_mut().flat_map(|s| s.tracks.iter_mut()).flat_map(|t| t.clips.iter_mut()).next() {
                    c.video_plugins.push(lemonteavideo_core::PluginEffect::new(p.id.clone(), p.name.clone()));
                }
                let mut b = lemonteavideo_core::collab::handover(&proj, false);
                bundle_ai_plugins(&mut b, &proj, false);
                let rels: Vec<&str> = b.files.iter().filter(|f| f.kind == lemonteavideo_core::collab::FileKind::Plugin).map(|f| f.rel.as_str()).collect();
                println!("autotest: [信頼] 協力者に渡すもの: AI が作ったプラグイン {:?} ファイル {rels:?} 入れないもの {:?}", b.ai_plugins, b.refused_plugins);
            }
            mgr.open = true;
            *memo = vec![el];
            *stage = 5;
        }
        5 if el > memo[0] + 1.5 => {
            println!("autotest: [信頼] 管理の窓 {:?}", mgr.last_rect);
            shot("manager");
            *stage = 6;
        }
        6 if is_done => {
            // 右下の角をつかんで上へ動かし、縦に縮める
            if let Some(r) = mgr.last_rect {
                let a = r.right_bottom() - egui::vec2(3.0, 3.0);
                *script = Some(drag(a, a + egui::vec2(0.0, -230.0)));
                *memo = vec![el, r.height() as f64];
            }
            *stage = 7;
        }
        7 if el > memo[0] + 8.0 => {
            println!("autotest: [信頼] 右下の角を上へドラッグ: 高さ {:.0} → {:.0}", memo.get(1).copied().unwrap_or(0.0), mgr.last_rect.map(|r| r.height()).unwrap_or(0.0));
            shot("manager_short");
            *stage = 8;
        }
        8 if is_done => {
            // 下の辺をつかんで下へ動かし、縦に伸ばす
            if let Some(r) = mgr.last_rect {
                let a = egui::pos2(r.center().x, r.bottom() - 1.0);
                *script = Some(drag(a, a + egui::vec2(0.0, 330.0)));
                *memo = vec![el, r.height() as f64];
            }
            *stage = 9;
        }
        9 if el > memo[0] + 8.0 => {
            println!("autotest: [信頼] 下の辺を下へドラッグ: 高さ {:.0} → {:.0}", memo.get(1).copied().unwrap_or(0.0), mgr.last_rect.map(|r| r.height()).unwrap_or(0.0));
            shot("manager_tall");
            *stage = 10;
        }
        10 if is_done => {
            let _ = std::fs::remove_dir_all(&tmp);
            return true;
        }
        _ => {}
    }
    false
}

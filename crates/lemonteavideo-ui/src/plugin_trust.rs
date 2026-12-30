//! プラグインの信頼の確認の画面（`lemonteavideo_plugin::trust`）。
//!
//! - 新しく見つかったプラグインのファイル（探した結果の「確認を待つ」もの）を 1 つの画面にまとめて出す。1 つずつ選んで信頼するか、
//!   「すべて信頼する」。選ばなかったものは信頼しない（同じ中身なら聞き直さない。プラグインの画面から信頼し直せる）。「あとで」は次に起動したときにまた聞く
//! - AI が作ったプラグイン（`ai`）は、説明・作った AI・ソースコードの場所を出す
//! - 協力者から受け取ったプロジェクトの `Plugins\` にある、協力者の AI が作ったプラグイン（`offer_packages`）も同じ画面で聞く。
//!   信頼したものだけを置き場所に写して使う（ソースコードのないものは使わない）
//! - 信頼したファイルは、呼んだ側（`plugins::Manager`）が探し直して読み込む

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

    pub fn title(&self) -> String {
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
                            if ui.add(crate::theme::primary_button(ui, tr!("すべて信頼する"))).clicked() {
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
    let pal = crate::theme::Pal::of(ui);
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

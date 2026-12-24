//! 素材の読み込みのプラグイン（LTV 1.4）の「読み込み方を選ぶ」画面: ファイルごとの値（周波数・データのフォルダなど）と、
//! 曲の一覧から素材にする曲を選ぶ。決めたものは `lemonteavideo_plugin::import::Request` になり、`App` の変換（別のスレッド）に渡す

use eframe::egui::{self, RichText};
use lemonteavideo_plugin::import::{self, FileValues, Request};
use lemonteavideo_plugin::ltv::ImportItem;
use lemonteavideo_plugin::{ParamKind, PluginInfo};
use std::path::PathBuf;

/// 読み込みの仕事: そのまま読むファイルか、プラグインで変換する頼み
pub enum Job {
    Plain(PathBuf),
    Plugin(Request),
}

/// 1 つのファイルについて聞いている途中のもの
pub struct Asking {
    pub file: PathBuf,
    pub plugin: PluginInfo,
    pub values: FileValues,
    /// 曲の一覧（読んだときの値・結果・選んだか）
    listed_for: Option<FileValues>,
    items: Result<Vec<ImportItem>, String>,
    checked: Vec<bool>,
    /// FFmpeg で読めないので聞いている（「FFmpeg で読めなければ」のプラグイン）
    pub fallback: bool,
    pub shown: std::time::Instant,
}

impl Asking {
    pub fn new(file: PathBuf, plugin: PluginInfo, fallback: bool) -> Asking {
        let values = import::last_values(&plugin);
        Asking { file, plugin, values, listed_for: None, items: Ok(Vec::new()), checked: Vec::new(), fallback, shown: std::time::Instant::now() }
    }

    /// 値が変わっていれば曲の一覧を読み直す
    fn refresh(&mut self) {
        if !import::has_items(&self.plugin) || self.listed_for.as_ref() == Some(&self.values) {
            return;
        }
        self.items = import::list_items(&self.plugin, &self.file, &self.values);
        self.checked = vec![true; self.items.as_ref().map(|v| v.len()).unwrap_or(0)];
        self.listed_for = Some(self.values.clone());
    }

    /// 決めた頼み（曲の一覧があって 1 つも選んでいなければ None）
    pub fn request(&mut self) -> Option<Request> {
        self.refresh();
        let items: Vec<ImportItem> = match &self.items {
            Ok(v) => v.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(i, _)| i.clone()).collect(),
            Err(_) => return None,
        };
        if import::has_items(&self.plugin) && items.is_empty() {
            return None;
        }
        Some(Request { file: self.file.clone(), plugin: self.plugin.clone(), values: self.values.clone(), items })
    }

    /// 値を "id=値;id=値" で入れる（自己テスト）
    pub fn apply_text(&mut self, s: &str) {
        for kv in s.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let Some((k, v)) = kv.split_once('=') else { continue };
            let (k, v) = (k.trim().to_string(), v.trim().to_string());
            if self.values.text.contains_key(&k) {
                self.values.text.insert(k, v);
            } else if let Ok(x) = v.parse::<f64>() {
                self.values.params.insert(k, x);
            }
        }
    }

    pub fn selected(&self) -> usize {
        self.checked.iter().filter(|c| **c).count()
    }
}

/// 画面の答え
pub enum Answer {
    /// このファイルを読み込む
    Import(Request),
    /// このファイルを飛ばす
    Skip,
    /// 読み込み全体を取り消す
    Cancel,
}

fn secs(d: f64) -> String {
    let s = d.max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

/// 「読み込み方を選ぶ」画面（モーダル）。`index` / `count` は何個目のファイルか
pub fn show(ctx: &egui::Context, a: &mut Asking, index: usize, count: usize) -> Option<Answer> {
    a.refresh();
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("import_ask")).show(ctx, |ui| {
        ui.set_width(620.0);
        ui.heading(tr!("読み込み方を選ぶ"));
        ui.add_space(2.0);
        ui.label(tf!("素材の読み込みのプラグイン「{}」で読みます{}", a.plugin.name, if count > 1 { format!(" ({} / {count})", index + 1) } else { String::new() }));
        ui.label(RichText::new(a.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).monospace());
        if a.fallback {
            ui.label(RichText::new(tr!("このファイルはふつうには読めません。中身の形式を指定して読みます。")).small().weak());
        }
        ui.add_space(6.0);
        if !a.plugin.file_params.is_empty() {
            egui::Grid::new("import_ask_values").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                for p in a.plugin.file_params.clone() {
                    ui.label(&p.name);
                    value_widget(ui, &p, &mut a.values);
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
        }
        if import::has_items(&a.plugin) {
            match &a.items {
                Err(e) => {
                    ui.label(RichText::new(tf!("曲の一覧を読めません: {e}")).color(ui.visuals().warn_fg_color));
                }
                Ok(items) => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tf!("曲 {} 個のうち {} 個を素材にする", items.len(), a.checked.iter().filter(|c| **c).count())).strong());
                        if ui.small_button(tr!("すべて選ぶ")).clicked() {
                            a.checked.iter_mut().for_each(|c| *c = true);
                        }
                        if ui.small_button(tr!("すべて外す")).clicked() {
                            a.checked.iter_mut().for_each(|c| *c = false);
                        }
                    });
                    egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                        for (i, it) in items.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut a.checked[i], &it.name);
                                if let Some(d) = it.duration {
                                    ui.label(RichText::new(secs(d)).small().weak());
                                }
                                if !it.note.is_empty() {
                                    ui.label(RichText::new(&it.note).small().weak());
                                }
                            });
                        }
                    });
                }
            }
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            let ok = !import::has_items(&a.plugin) || (a.items.is_ok() && a.checked.iter().any(|c| *c));
            if ui.add_enabled(ok, egui::Button::new(RichText::new(tr!("読み込む")).size(15.0)).min_size(egui::vec2(120.0, 30.0))).clicked() {
                if let Some(r) = a.request() {
                    answer = Some(Answer::Import(r));
                }
            }
            if ui.add(egui::Button::new(tr!("このファイルを飛ばす")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                answer = Some(Answer::Skip);
            }
            if ui.add(egui::Button::new(tr!("キャンセル")).min_size(egui::vec2(0.0, 30.0))).clicked() {
                answer = Some(Answer::Cancel);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(Answer::Cancel);
    }
    answer
}

/// 値の入力（数・オン / オフ・選択・文字・ファイル・フォルダ）
fn value_widget(ui: &mut egui::Ui, p: &lemonteavideo_plugin::ParamInfo, v: &mut FileValues) {
    match p.kind {
        ParamKind::Text | ParamKind::Path | ParamKind::Folder => {
            let t = v.text.entry(p.key.clone()).or_insert_with(|| p.default_text.clone());
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(t).desired_width(if p.kind == ParamKind::Text { 360.0 } else { 300.0 }));
                if p.kind != ParamKind::Text && ui.button(tr!("選ぶ...")).clicked() {
                    let start = std::path::Path::new(t.as_str()).to_path_buf();
                    let mut d = rfd::FileDialog::new();
                    if start.is_dir() {
                        d = d.set_directory(&start);
                    }
                    let picked = if p.kind == ParamKind::Folder { d.pick_folder() } else { d.pick_file() };
                    if let Some(x) = picked {
                        *t = x.to_string_lossy().into_owned();
                    }
                }
            });
        }
        ParamKind::Bool => {
            let x = v.params.entry(p.key.clone()).or_insert(p.default);
            let mut on = *x >= 0.5;
            if ui.checkbox(&mut on, "").changed() {
                *x = if on { 1.0 } else { 0.0 };
            }
        }
        ParamKind::Choice => {
            let x = v.params.entry(p.key.clone()).or_insert(p.default);
            let cur = (*x as usize).min(p.choices.len().saturating_sub(1));
            egui::ComboBox::from_id_salt(("import_ask_choice", &p.key)).selected_text(p.choices.get(cur).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                for (i, c) in p.choices.iter().enumerate() {
                    if ui.selectable_label(i == cur, c).clicked() {
                        *x = i as f64;
                    }
                }
            });
        }
        ParamKind::Int | ParamKind::Float => {
            let x = v.params.entry(p.key.clone()).or_insert(p.default);
            ui.horizontal(|ui| {
                let mut d = crate::edit_widgets::value(x, p.min..=p.max);
                if p.kind == ParamKind::Int {
                    d = d.fixed_decimals(0).speed(1.0);
                }
                ui.add(d);
                if !p.unit.is_empty() {
                    ui.label(&p.unit);
                }
            });
        }
    }
}

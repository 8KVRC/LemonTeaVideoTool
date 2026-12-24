//! マーカーの管理: タイムラインのマーカーを表で一覧し、名前・色・チャプター扱いを変える。
//! 貼り付けた複数行のテキスト (セトリなど) を、ある色のマーカーへ時刻順に 1 行ずつ名前として付ける。

use crate::state::Doc;
use crate::timeline_ui::{fmt_tc, marker_color};
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{bulk_targets, marker_name_lines, markers_of_color, MARKER_COLORS};
use lemonteavideo_ui::theme::Pal;

pub struct MarkerUi {
    pub open: bool,
    /// 表に出す色 (None はすべて)
    filter: Option<String>,
    /// 一括適用する色 (None はすべてのマーカー)
    bulk_color: Option<String>,
    bulk_text: String,
    skip_blank: bool,
    strip_numbers: bool,
    /// 自己テスト: 次の表示で一括適用を押す
    pub apply_now: bool,
}

impl Default for MarkerUi {
    fn default() -> Self {
        MarkerUi { open: false, filter: None, bulk_color: None, bulk_text: String::new(), skip_blank: false, strip_numbers: false, apply_now: false }
    }
}

fn color_label(key: &str) -> &'static str {
    match key {
        "yellow" => tr!("黄"),
        "green" => tr!("緑"),
        "red" => tr!("赤"),
        "purple" => tr!("紫"),
        "orange" => tr!("橙"),
        "blue" => tr!("青"),
        "cyan" => tr!("水色"),
        "white" => tr!("白"),
        _ => "?",
    }
}

/// 色の四角 (クリックできる)。選択中は白い枠
fn swatch(ui: &mut egui::Ui, key: &str, cur: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
    ui.painter().rect_filled(rect.shrink(3.0), 4.0, marker_color(Some(key)));
    if cur {
        ui.painter().rect_stroke(rect.shrink(1.0), 5.0, egui::Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
    }
    resp.on_hover_text(color_label(key))
}

impl MarkerUi {
    /// `--show-marker-list`: 自己テスト用に一括適用の欄を埋めた状態で開く
    pub fn open_with(&mut self, color: &str, text: &str) {
        self.open = true;
        self.bulk_color = (color != "all").then(|| color.into());
        self.bulk_text = text.into();
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        if !self.open {
            return;
        }
        let mut open = true;
        let mut err: Option<String> = None;
        // 別窓 (大きさを変えられる。位置と大きさを覚える)
        crate::dialog_win::show(ctx, "markers", tr!("マーカーの管理"), [780.0, 860.0], false, &mut open, |ui| {
            if let Err(e) = self.table(ui, doc) {
                err = Some(e);
            }
            ui.separator();
            match self.bulk(ui, doc) {
                Ok(Some(m)) => *msg = m,
                Ok(None) => {}
                Err(e) => err = Some(e),
            }
        });
        if let Some(e) = err {
            *msg = e;
        }
        self.open = open;
    }

    fn table(&mut self, ui: &mut egui::Ui, doc: &mut Doc) -> Result<(), String> {
        let sid = doc.seq_id.clone();
        let fps = doc.fps().as_f64();
        let markers = doc.seq().markers.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(tf!("マーカー {} 個", markers.len()));
            ui.separator();
            ui.label(tr!("表示:"));
            if ui.selectable_label(self.filter.is_none(), tr!("すべて")).clicked() {
                self.filter = None;
            }
            for (key, _) in MARKER_COLORS {
                let n = markers_of_color(&markers, key).len();
                let cur = self.filter.as_deref() == Some(*key);
                if swatch(ui, key, cur).on_hover_text(tf!("{} ({n} 個)", color_label(key))).clicked() {
                    self.filter = if cur { None } else { Some(key.to_string()) };
                }
            }
        });
        if markers.is_empty() {
            ui.label(RichText::new(tr!("マーカーがありません。タイムラインで M キーか「マーカーを追加」で置けます")).weak());
            return Ok(());
        }
        let mut r = Ok(());
        let edit = |id: &str, name: Option<String>, color: Option<String>, chapter: Option<bool>| Command::EditMarker {
            timeline_id: sid.clone(),
            marker_id: id.into(),
            name,
            comment: None,
            color,
            time: None,
            chapter,
            duration: None,
        };
        // 窓を大きくした分だけ表を高くする (下の一括適用の分を残す)
        let table_h = (ui.available_height() - 470.0).max(160.0);
        egui::ScrollArea::vertical().id_salt("marker_table").max_height(table_h).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("marker_grid").striped(true).num_columns(6).spacing([10.0, 4.0]).show(ui, |ui| {
                ui.label(RichText::new("#").strong());
                ui.label(RichText::new(tr!("時刻")).strong());
                ui.label(RichText::new(tr!("色")).strong());
                ui.label(RichText::new(tr!("名前")).strong());
                ui.label(RichText::new(tr!("チャプター")).strong());
                ui.label("");
                ui.end_row();
                let mut nth: std::collections::HashMap<&str, usize> = Default::default();
                for m in &markers {
                    let key = m.color.as_deref().unwrap_or("yellow");
                    let n = nth.entry(key).or_default();
                    *n += 1;
                    if self.filter.as_deref().is_some_and(|f| f != key) {
                        continue;
                    }
                    let selected = doc.selected_markers.iter().any(|s| s == &m.id);
                    ui.label(RichText::new(format!("{}{}", color_label(key), n)).color(marker_color(Some(key))))
                        .on_hover_text(tr!("色ごとの時刻順の番号 (一括適用の行の番号)"));
                    if ui.selectable_label(selected, RichText::new(fmt_tc(m.time.as_f64(), fps)).monospace()).on_hover_text(tr!("クリックで再生位置をこのマーカーへ移す")).clicked() {
                        doc.seek(m.time.as_f64());
                        doc.selected_markers = vec![m.id.clone()];
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for (k, _) in MARKER_COLORS {
                            if swatch(ui, k, *k == key).clicked() && *k != key {
                                r = doc.apply(edit(&m.id, None, Some(k.to_string()), None)).map(|_| ());
                            }
                        }
                    });
                    let mut name = m.name.clone();
                    if ui.add_sized(egui::vec2(260.0, 20.0), egui::TextEdit::singleline(&mut name)).changed() {
                        r = doc.apply_merged(edit(&m.id, Some(name), None, None), &format!("mname:{}", m.id)).map(|_| ());
                    }
                    let mut chapter = m.chapter;
                    if ui.checkbox(&mut chapter, "").on_hover_text(tr!("チャプターとして書き出す")).changed() {
                        r = doc.apply(edit(&m.id, None, None, Some(chapter))).map(|_| ());
                    }
                    if ui.small_button(tr!("削除")).clicked() {
                        r = doc.apply(Command::RemoveMarker { timeline_id: sid.clone(), marker_id: m.id.clone() }).map(|_| ());
                        doc.selected_markers.retain(|s| s != &m.id);
                    }
                    ui.end_row();
                }
            });
        });
        r
    }

    fn bulk(&mut self, ui: &mut egui::Ui, doc: &mut Doc) -> Result<Option<String>, String> {
        let fps = doc.fps().as_f64();
        ui.label(RichText::new(tr!("名前の一括適用")).strong());
        ui.label(RichText::new(tr!("1 行目を 1 番目 (時刻順) のマーカーへ、2 行目を 2 番目へ … と名前を付けます。セトリなどを貼り付けてください。入力欄の左の帯の色が、その行を付けるマーカーの色です")).small().weak());
        ui.horizontal(|ui| {
            ui.label(tr!("対象:"));
            if ui.selectable_label(self.bulk_color.is_none(), tr!("すべて")).on_hover_text(tr!("色に関係なく、すべてのマーカーへ時刻順に")).clicked() {
                self.bulk_color = None;
            }
            for (key, _) in MARKER_COLORS {
                if swatch(ui, key, self.bulk_color.as_deref() == Some(*key)).clicked() {
                    self.bulk_color = Some(key.to_string());
                }
            }
            ui.separator();
            ui.checkbox(&mut self.skip_blank, tr!("空行を飛ばす")).on_hover_text(tr!("オフ (既定) では、空行も 1 つのマーカーに当たり、そのマーカーの名前は空欄になる。オンにすると空行を数えない"));
            ui.checkbox(&mut self.strip_numbers, tr!("行頭の番号を外す")).on_hover_text(tr!("「1. 」「01) 」「M3 」「#2 」などを外す"));
        });
        let markers = doc.seq().markers.clone();
        let targets = bulk_targets(&markers, self.bulk_color.as_deref());
        let names = marker_name_lines(&self.bulk_text, self.skip_blank, self.strip_numbers);
        let warn = Pal::of(ui).warn();
        // 入力欄の行ごとの帯の色: その行を付けるマーカーの色 (余った行は警告の色、飛ばす行はなし)
        // 入力がなくても、マーカーの数だけ帯を先に塗っておく (どの行がどのマーカーに当たるかを先に見せる)
        let mut used = 0;
        let line_colors: Vec<Option<Color32>> = self
            .bulk_text
            .split('\n')
            .map(|l| {
                let blank = l.trim().is_empty();
                if self.skip_blank && blank {
                    return None;
                }
                used += 1;
                match targets.get(used - 1) {
                    Some(m) => Some(marker_color(m.color.as_deref())),
                    None => (!blank).then_some(warn),
                }
            })
            .collect();
        let rest: Vec<Color32> = targets.iter().skip(used).map(|m| marker_color(m.color.as_deref())).collect();
        let label = self.bulk_color.as_deref().map_or(tr!("すべて"), color_label);
        let mut applied = None;
        // 窓の残りの高さいっぱいに入力欄と一覧を広げる
        let box_h = (ui.available_height() - 8.0).max(220.0);
        let rows = (box_h / ui.text_style_height(&egui::TextStyle::Body)).floor().max(10.0) as usize - 1;
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical().id_salt("bulk_text").max_height(box_h).show(&mut cols[0], |ui| {
                let out = egui::TextEdit::multiline(&mut self.bulk_text)
                    .desired_rows(rows)
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin { left: 14, right: 4, top: 2, bottom: 2 })
                    .hint_text(tr!("1 曲目の名前\n2 曲目の名前\n…"))
                    .show(ui);
                let x = out.response.rect.left() + 3.0;
                let mut line = 0;
                for row in &out.galley.rows {
                    let r = row.rect().translate(out.galley_pos.to_vec2());
                    if let Some(Some(c)) = line_colors.get(line) {
                        ui.painter().rect_filled(egui::Rect::from_x_y_ranges(x..=x + 5.0, r.y_range()), 1.0, *c);
                    }
                    if row.ends_with_newline {
                        line += 1;
                    }
                }
                // 書いた行より下: 残りのマーカーの色を、行の高さごとに入力欄の下の端まで
                let row_h = ui.text_style_height(&egui::TextStyle::Body);
                let mut y = out.galley.rows.last().map_or(out.galley_pos.y, |r| r.rect().translate(out.galley_pos.to_vec2()).bottom());
                for c in &rest {
                    if y + row_h > out.response.rect.bottom() - 2.0 {
                        break;
                    }
                    ui.painter().rect_filled(egui::Rect::from_x_y_ranges(x..=x + 5.0, y..=y + row_h), 1.0, *c);
                    y += row_h;
                }
            });
            let ui = &mut cols[1];
            ui.label(tf!("行 {} / {}のマーカー {} 個", names.len(), label, targets.len()));
            egui::ScrollArea::vertical().id_salt("bulk_preview").max_height(box_h - 100.0).auto_shrink([false, true]).show(ui, |ui| {
                for (i, m) in targets.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(6.0, 16.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 1.0, marker_color(m.color.as_deref()));
                        ui.label(RichText::new(fmt_tc(m.time.as_f64(), fps)).monospace());
                        match names.get(i) {
                            Some(n) if *n == m.name => {
                                ui.label(RichText::new(tf!("{} (変わらない)", if n.is_empty() { tr!("(空)") } else { n.as_str() })).weak());
                            }
                            Some(n) => {
                                ui.label(RichText::new(&m.name).weak().strikethrough());
                                ui.label("→");
                                ui.label(if n.is_empty() { RichText::new(tr!("(空)")).italics() } else { RichText::new(n) });
                            }
                            // まだ何も入れていなければ、今の名前を並べるだけ
                            None if names.is_empty() => {
                                ui.label(RichText::new(&m.name).weak());
                            }
                            None => {
                                ui.colored_label(warn, tf!("{} (行がないのでそのまま)", m.name));
                            }
                        }
                    });
                }
                for n in names.iter().skip(targets.len()) {
                    ui.colored_label(warn, tf!("余った行: {n}"));
                }
            });
            if names.len() > targets.len() {
                ui.colored_label(warn, tf!("行が {} 行多い (余りは使いません)", names.len() - targets.len()));
            } else if names.len() < targets.len() && !names.is_empty() {
                ui.colored_label(warn, tf!("行が {} 行足りない (残りのマーカーはそのまま)", targets.len() - names.len()));
            }
            let n = names.len().min(targets.len());
            let resp = ui.add_enabled(n > 0, egui::Button::new(tf!("{n} 個に適用")));
            if resp.on_hover_text(tr!("1 回の取り消し (Ctrl+Z) で戻せる")).clicked() || (std::mem::take(&mut self.apply_now) && n > 0) {
                applied = Some(n);
            }
        });
        let Some(n) = applied else { return Ok(None) };
        doc.apply(Command::RenameMarkersByColor { timeline_id: doc.seq_id.clone(), color: self.bulk_color.clone(), names })?;
        Ok(Some(if self.bulk_color.is_some() { tf!("{label}のマーカー {n} 個に名前を付けました") } else { tf!("マーカー {n} 個に名前を付けました") }))
    }
}

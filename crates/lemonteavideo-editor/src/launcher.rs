//! 起動時の機能の選択: 横に 3 列（音声編集 / 動画編集と、薄い「書き出しのキュー」 / 高速編集と変換を上下半分ずつ）と、最近のプロジェクト。
//!
//! ファイルを指定して起動した場合は表示しない（そのまま開く）。

use eframe::egui::{self, Color32, RichText, vec2};
use crate::update_check;
use lemonteavideo_core::edition;
use lemonteavideo_ui::theme::Pal;
use std::path::PathBuf;

pub enum Action {
    None,
    /// 音声編集（作曲・ミックス・編集）を起動してこのウィンドウを閉じる
    Audio,
    /// 録音の画面を起動してこのウィンドウを閉じる
    Record,
    /// 高速編集（無劣化切り出し）を起動してこのウィンドウを閉じる
    Fast,
    /// 動画編集（新しいプロジェクト）
    Edit,
    /// 変換を起動してこのウィンドウを閉じる
    Convert,
    /// 書き出しのキューの画面を開いてこのウィンドウを閉じる
    Queue,
    /// プロジェクトを選んで開く
    OpenDialog,
    /// 最近のプロジェクトを開く
    Open(PathBuf),
    /// ライセンスと謝辞の一覧を開く
    Credits,
    /// 自動保存から復元する（`autosaves` の番号）
    Restore(usize),
    /// 自動保存を破棄する（確認のあと。`autosaves` の番号）
    Discard(usize),
}

/// 「n 分前」などの表示
pub fn ago(t: std::time::SystemTime) -> String {
    let (n, unit) = ago_parts(t);
    format!("{n} {unit}")
}

/// 「n 分前」を数と単位に分けたもの（最近のプロジェクトの一覧で、数を右揃え・単位を左揃えにして縦にそろえる）
pub fn ago_parts(t: std::time::SystemTime) -> (u64, &'static str) {
    let secs = std::time::SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    match secs {
        0..60 => (1, tr!("分以内")),
        60..3600 => (secs / 60, tr!("分前")),
        3600..86400 => (secs / 3600, tr!("時間前")),
        _ => (secs / 86400, tr!("日前")),
    }
}

/// 機能のボタンの色（色合いで見分ける。動画編集と書き出しのキューは同じ色）
#[derive(Clone, Copy)]
enum Hue {
    /// 音声編集・録音: 紫
    Audio,
    /// 高速編集: 緑
    Fast,
    /// 動画編集・書き出しのキュー: 青
    Edit,
    /// 変換: 橙
    Convert,
}

impl Hue {
    fn rgb(self) -> Color32 {
        match self {
            Hue::Audio => Color32::from_rgb(158, 112, 232),
            Hue::Fast => Color32::from_rgb(56, 178, 120),
            Hue::Edit => Color32::from_rgb(66, 135, 235),
            Hue::Convert => Color32::from_rgb(232, 142, 52),
        }
    }
}

/// `a` に `b` を `t` (0〜1) だけ混ぜる
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// 最上部に並べる作者情報のリンク (表示名, URL)。AI エージェントや文書にも同じものを出すので、元は core の `about` に置く
use lemonteavideo_core::about::AUTHOR_LINKS;

/// 機能のボタン（大きさ `size`）。高さが 60 より低いときは、題だけを真ん中の高さに出す (説明はマウスを乗せたとき)。
/// 80 より低いとき（上下半分ずつのもの）は、題と説明を小さめに
fn mode_button_sized(ui: &mut egui::Ui, size: egui::Vec2, enabled: bool, hue: Hue, title: &str, desc: &str, badge: Option<&str>) -> bool {
    let thin = size.y < 60.0;
    let half = size.y < 80.0;
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let hovered = enabled && resp.hovered();
    let p = ui.painter();
    let pal = Pal::of(ui);
    // 色合いを薄く混ぜた背景と、その色の枠・左の帯で見分ける (乗せると濃く、枠を太く)
    let c = hue.rgb();
    let base = pal.pick(Color32::from_gray(38), Color32::WHITE);
    let bg = if !enabled {
        pal.pick(Color32::from_gray(28), Color32::from_gray(240))
    } else if hovered {
        mix(base, c, if pal.dark { 0.34 } else { 0.24 })
    } else {
        mix(base, c, if pal.dark { 0.18 } else { 0.10 })
    };
    p.rect_filled(rect, 10.0, bg);
    let border = if enabled { pal.pick(mix(Color32::from_gray(80), c, 0.75), c) } else { pal.pick(Color32::from_gray(50), Color32::from_gray(215)) };
    p.rect_stroke(rect, 10.0, egui::Stroke::new(if hovered { 2.0 } else { 1.0 }, border), egui::StrokeKind::Inside);
    if enabled {
        p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(6.0, rect.height())), egui::CornerRadius { nw: 10, sw: 10, ne: 0, se: 0 }, c);
    }
    let fg = if enabled { pal.gray(255) } else { pal.text_disabled() };
    if thin {
        p.text(rect.left_center() + vec2(18.0, 0.0), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(17.0), fg);
    } else {
        let (y, big, small, from) = if half { (9.0, 18.0, 12.0, 35.0) } else { (15.0, 22.0, 13.0, 52.0) };
        p.text(rect.left_top() + vec2(18.0, y), egui::Align2::LEFT_TOP, title, egui::FontId::proportional(big), fg);
        let galley = p.layout(desc.to_string(), egui::FontId::proportional(small), if enabled { pal.gray(200) } else { pal.text_disabled() }, size.x - if half { 28.0 } else { 36.0 });
        p.galley(rect.left_top() + vec2(18.0, from), galley, fg);
    }
    if let Some(b) = badge {
        let br = egui::Rect::from_min_size(rect.right_bottom() + vec2(-82.0, -36.0), vec2(66.0, 22.0));
        p.rect_filled(br, 11.0, pal.gray(60));
        p.text(br.center(), egui::Align2::CENTER_CENTER, b, egui::FontId::proportional(12.0), pal.gray(190));
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let resp = if thin { resp.on_hover_text(desc) } else { resp };
    enabled && resp.clicked()
}

pub fn show(root: &mut egui::Ui, recent: &[String], autosaves: &[crate::autosave::Entry], message: &str, update: Option<&update_check::Status>) -> Action {
    let mut action = Action::None;
    egui::CentralPanel::default().show(root, |ui| {
        // 最上部: 左に作者情報のリンク (横に 3 つ)、右にテーマの切り替え (全機能で共通)
        let links = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            for (label, url) in AUTHOR_LINKS {
                ui.hyperlink_to(*label, *url);
            }
        };
        // 1024x768 の画面では 1 行に入らないので、作者のリンクを上の行に分ける
        let narrow = edition::LEGACY && ui.available_width() < 1100.0;
        if narrow {
            ui.horizontal(links);
        }
        ui.horizontal(|ui| {
            if !narrow {
                links(ui);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                lemonteavideo_ui::theme::picker(ui, "launcher-theme");
                ui.label(tr!("テーマ"));
                ui.add_space(12.0);
                lemonteavideo_ui::lang::picker(ui, "launcher-language");
                ui.label(if lemonteavideo_i18n::lang() == lemonteavideo_i18n::Lang::En { "Language".to_string() } else { format!("{} (Language)", tr!("言語")) });
            });
        });
        ui.add_space(ui.available_height() * 0.06);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(lemonteavideo_ui::APP_NAME).size(34.0).strong());
            ui.label(RichText::new(tr!("使う機能を選んでください")).size(15.0).color(Pal::of(ui).text_weak()));
        });
        // 新しい版のお知らせ。結果は少しあとに届くので、出たときに下のボタンがずれないように、いつも同じ高さを取る
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), egui::Sense::hover());
        if let Some(s) = update {
            // (`scope` で描くと、次の部品の位置が、描いたものの下まで戻ってしまう)
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Center)));
            ui.add_space(8.0);
            update_check::show(&mut ui, s, 14.0);
        }
        // 横に 3 列 (左は、音声編集の下に薄い「録音」。真ん中は、動画編集の下に薄い「書き出しのキュー」。右は、高速編集と変換を上下半分ずつ。どの列も同じ高さ)
        // 幅は見た目の面積をそろえるため、真ん中 (動画編集と書き出しのキュー) を広く、左右を狭く (合わせた幅は前と同じ)
        let gap = 24.0;
        // 説明は 1 行に収まる長さなので、低くする
        let (side_w, mid_w, tall) = (270.0, 360.0, 136.0);
        let left = if edition::AUDIO_EDITOR { side_w + gap } else { 0.0 };
        let total = left + mid_w + gap + side_w;
        ui.horizontal_top(|ui| {
            ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
            ui.spacing_mut().item_spacing.x = gap;
            // (音声編集のない版は、残りの 2 列)
            edition::AUDIO_EDITOR.then(|| ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if mode_button_sized(ui, vec2(side_w, tall - 48.0), true, Hue::Audio, tr!("音声編集"), tr!("作曲・ミックス・編集など"), None) {
                    action = Action::Audio;
                }
                if mode_button_sized(ui, vec2(side_w, 40.0), true, Hue::Audio, tr!("録音"), tr!("マイクなどの音を録音します。形式は、機器に合わせて自動で決まります"), None) {
                    action = Action::Record;
                }
            }));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if mode_button_sized(ui, vec2(mid_w, tall - 48.0), true, Hue::Edit, tr!("動画編集"), tr!("マルチカメラ編集・文字入れなど"), None) {
                    action = Action::Edit;
                }
                if mode_button_sized(ui, vec2(mid_w, 40.0), true, Hue::Edit, tr!("書き出しのキュー"), tr!("いくつものプロジェクトのタイムラインを、入れた順にまとめて書き出します"), None) {
                    action = Action::Queue;
                }
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let half = vec2(side_w, (tall - 8.0) / 2.0);
                if mode_button_sized(ui, half, true, Hue::Fast, tr!("高速編集"), tr!("動画と音声の無劣化カット"), None) {
                    action = Action::Fast;
                }
                if mode_button_sized(ui, half, true, Hue::Convert, tr!("変換"), tr!("まとめて変換できます"), None) {
                    action = Action::Convert;
                }
            });
        });
        ui.add_space(30.0);
        ui.vertical_centered(|ui| {
            ui.set_max_width(total);
            // ---- 保存していない作業 (前に異常終了したときの自動保存) ----
            if !autosaves.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr!("保存していない作業 (自動保存)")).size(16.0).strong().color(Pal::of(ui).warn()));
                    ui.label(RichText::new(tr!("前回、保存せずに終了したプロジェクトの自動保存です。復元すると、保存していなかった変更から続けられます")).small().weak());
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("autosaves").max_height(120.0).show(ui, |ui| {
                    for (i, e) in autosaves.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.button(tr!("復元")).clicked() {
                                action = Action::Restore(i);
                            }
                            if ui.button(tr!("削除...")).clicked() {
                                action = Action::Discard(i);
                            }
                            let src = e.source.as_ref().map(|s| s.display().to_string()).unwrap_or_else(|| tr!("まだ保存していないプロジェクト").into());
                            if e.older {
                                ui.label(RichText::new(tr!("保存したファイルの方が新しい")).color(Pal::of(ui).warn()));
                            }
                            ui.label(format!("{}    {}", e.name(), e.saved.map(ago).unwrap_or_default())).on_hover_text(tf!("元のプロジェクト: {src}\n自動保存のファイル: {}", e.file.display()));
                        });
                    }
                });
                ui.add_space(16.0);
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("最近のプロジェクト")).size(16.0).strong());
                if ui.button(tr!("プロジェクトを開く...")).clicked() {
                    action = Action::OpenDialog;
                }
            });
            ui.separator();
            let existing: Vec<&String> = recent.iter().filter(|p| crate::file_check::exists(p)).collect();
            if existing.is_empty() {
                ui.label(RichText::new(tr!("まだありません。プロジェクトファイル (.ltvproj) をここへドロップしても開けます")).weak());
            }
            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                // 名前は左揃え。「n 日前」は数を右揃え・単位を左揃えにして、単位 (日前・時間前など) の頭を縦にそろえる
                let font = egui::TextStyle::Button.resolve(ui.style());
                let unit_w = [tr!("分以内"), tr!("分前"), tr!("時間前"), tr!("日前")].iter().map(|u| ui.painter().layout_no_wrap(u.to_string(), font.clone(), Color32::WHITE).size().x).fold(0.0f32, f32::max);
                for p in existing {
                    let path = std::path::Path::new(p);
                    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    let when = crate::file_check::modified(path).map(ago_parts);
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), egui::Sense::click());
                    let pal = Pal::of(ui);
                    let fg = if r.hovered() { pal.text() } else { ui.visuals().widgets.inactive.fg_stroke.color };
                    if r.hovered() {
                        ui.painter().rect_filled(rect, 4.0, pal.hover());
                    }
                    let unit_x = rect.right() - 10.0 - unit_w;
                    let num_x = unit_x - 4.0;
                    // 名前が長いときは数の手前で切る
                    let name_clip = egui::Rect::from_min_max(rect.min, egui::pos2(num_x - 48.0, rect.max.y));
                    ui.painter().with_clip_rect(name_clip).text(rect.left_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, &name, font.clone(), fg);
                    if let Some((n, unit)) = when {
                        ui.painter().text(egui::pos2(num_x, rect.center().y), egui::Align2::RIGHT_CENTER, n.to_string(), font.clone(), fg);
                        ui.painter().text(egui::pos2(unit_x, rect.center().y), egui::Align2::LEFT_CENTER, unit, font.clone(), fg);
                    }
                    let r = r.on_hover_text(p.as_str());
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        action = Action::Open(PathBuf::from(p));
                    }
                }
            });
            if !message.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(message).color(Pal::of(ui).warn()));
            }
            // ---- 謝辞 ----
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("謝辞")).size(16.0).strong());
                if ui.button(tr!("ライセンスと謝辞 (すべて)...")).on_hover_text(tr!("使わせてもらっているコンポーネントとライセンスの一覧")).clicked() {
                    action = Action::Credits;
                }
            });
            ui.separator();
            lemonteavideo_ui::credits::thanks_short(ui);
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 新しい版のお知らせは題の下に出て、あとから出ても下のボタンはずれない
    #[test]
    fn update_notice_keeps_the_layout() {
        let texts = |update: Option<&update_check::Status>| -> Vec<(String, egui::Pos2)> {
            let ctx = egui::Context::default();
            let mut found = Vec::new();
            // 1 回目は大きさを測るだけの部品があるので、2 回目を見る
            for _ in 0..2 {
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| drop(show(ui, &[], &[], "", update)));
                out.textures_delta.clear();
                found = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.galley.text().to_string(), t.pos)) } else { None }).collect();
            }
            found
        };
        let newer = update_check::Status::Newer("9.8.7".into(), "https://example.invalid/r".into());
        let (without, with) = (texts(None), texts(Some(&newer)));
        let at = |v: &[(String, egui::Pos2)], s: &str| v.iter().find(|t| t.0.contains(s)).map(|t| t.1);
        let edit = at(&without, "動画編集").expect("動画編集のボタン");
        assert_eq!(at(&with, "動画編集"), Some(edit));
        let (title, notice) = (at(&with, "使う機能を選んでください").unwrap(), at(&with, "9.8.7").expect("お知らせ"));
        assert!(at(&without, "9.8.7").is_none() && title.y < notice.y && notice.y + 14.0 < edit.y, "{title:?} {notice:?} {edit:?}");
    }
}

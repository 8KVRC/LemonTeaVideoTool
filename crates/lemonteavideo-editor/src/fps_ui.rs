//! フレームレートの欄: 一覧から選ぶか、直接入力する。タイムライン設定と、アニメーションの作画の画面で共通。

use crate::labels;
use eframe::egui::{self, RichText};
use lemonteavideo_core::Rational;

/// 直接入力の途中（入力中の文字と、読めなかった理由）。None なら一覧から選ぶ
pub type Input = Option<(String, Option<String>)>;

/// 欄（横に並べて置く）。`list` = 一覧、`width` = 一覧の欄の幅、`tip` = 一覧の説明。直接入力は、Enter か欄を離れたときに読み（Esc なら読まない）、読めなければ値は変えない
pub fn pick(ui: &mut egui::Ui, id: &str, rate: &mut Rational, input: &mut Input, list: &[Rational], width: f32, tip: &str) {
    let Some((text, err)) = input.as_mut() else {
        let r = egui::ComboBox::from_id_salt(id).width(width).selected_text(labels::fps_label(*rate)).show_ui(ui, |ui| {
            for r in list {
                ui.selectable_value(rate, *r, labels::fps_label(*r));
            }
            // 一覧にない値（素材に合わせた・直接入力した）も、選ばれたまま見せる
            if !list.contains(rate) {
                let _ = ui.selectable_label(true, labels::fps_label(*rate));
            }
        });
        if !tip.is_empty() {
            r.response.on_hover_text(tip);
        }
        if ui.button(tr!("直接入力")).on_hover_text(tr!("一覧にないフレームレートを整数・小数・分数で入れます (例: 60、12.5、30/1.001)")).clicked() {
            *input = Some((labels::fps_text(*rate), None));
        }
        return;
    };
    let r = ui.add(egui::TextEdit::singleline(text).desired_width(width.min(120.0))).on_hover_text(tr!("整数・小数・分数 (1〜1000 fps) で入れます。例: 60、12.5、30000/1001、30/1.001。29.97 などの NTSC のフレームレートは分数 (30/1.001) で入れると正確です"));
    ui.label("fps");
    if r.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) || r.changed() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        match labels::parse_fps(text) {
            Ok(v) => (*rate, *err) = (v, None),
            Err(e) => *err = Some(e),
        }
    }
    if ui.button(tr!("一覧から選ぶ")).clicked() {
        *input = None;
    }
}

/// 欄の下か横に出すもの: 読めなかった理由と今の値、NTSC のフレームレートを小数で入れたとき (29.97 など) に、分数を勧めるボタン。
/// `now` なら、読めたときも今の値を出す
pub fn notes(ui: &mut egui::Ui, rate: &mut Rational, input: &mut Input, now: bool) {
    match input {
        Some((_, Some(e))) => {
            ui.label(RichText::new(tf!("{e} (今の値 {} のまま)", labels::fps_label(*rate))).small().color(ui.visuals().error_fg_color));
        }
        Some((_, None)) if now => {
            ui.label(RichText::new(tf!("今の値: {}", labels::fps_label(*rate))).small().weak());
        }
        _ => {}
    }
    let Some(f) = labels::ntsc_hint(*rate) else { return };
    let name = labels::fps_fraction(f).unwrap_or_default();
    ui.horizontal(|ui| {
        ui.colored_label(ui.visuals().warn_fg_color, tf!("{} は {} のことですか?", labels::fps_decimal(*rate), name));
        if ui.button(tf!("{} にする", name)).on_hover_text(tf!("小数の {} は {} とわずかに違い、長い時間では時刻がずれます", labels::fps_decimal(*rate), labels::fps_label(f))).clicked() {
            *rate = f;
            if let Some((text, err)) = input {
                (*text, *err) = (labels::fps_text(f), None);
            }
        }
    });
}

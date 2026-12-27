//! VR の動画のメタデータを選ぶプルダウン (高速編集・変換で共通)

use eframe::egui;
use lemonteavideo_core::vr::Vr;

fn name(v: Option<Vr>) -> &'static str {
    match v {
        None => tr!("元のまま"),
        Some(Vr::Flat) => tr!("外す (普通の動画にする)"),
        Some(v) => v.label(),
    }
}

/// `now`: None は元のまま。平らは、付いているメタデータを外す
pub fn combo(ui: &mut egui::Ui, id: &str, now: &mut Option<Vr>) -> egui::Response {
    let list = || std::iter::once(None).chain(Vr::ALL.into_iter().filter(|v| v.is_vr()).map(Some)).chain([Some(Vr::Flat)]);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let wide = list().map(|v| ui.painter().layout_no_wrap(name(v).to_string(), font.clone(), egui::Color32::WHITE).size().x).fold(0.0, f32::max);
    egui::ComboBox::from_id_salt(id)
        .width(wide + ui.spacing().button_padding.x * 2.0 + 24.0)
        .height(320.0)
        .selected_text(name(*now))
        .show_ui(ui, |ui| {
            for v in list() {
                ui.selectable_value(now, v, name(v));
            }
        })
        .response
}

/// メタデータの説明
pub fn about() -> &'static str {
    tr!("動画サイトや再生ソフトが、VR の動画と見分けるためのメタデータです。録画ソフトで録ったままの動画には付いていないので、選んでください")
}

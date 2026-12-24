//! マーカーの保存: チャプター（動画サイトのチャプター / FFMETADATA / Matroska チャプター XML）と、
//! マーカーの一覧（テキスト / CSV）を作って、コピー・保存する。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::chapters::MarkerFormat;
use lemonteavideo_ui::theme::Pal;

pub struct ChaptersUi {
    pub open: bool,
    pub format: MarkerFormat,
}

impl Default for ChaptersUi {
    fn default() -> Self {
        ChaptersUi { open: false, format: MarkerFormat::Description }
    }
}

fn label(f: MarkerFormat) -> &'static str {
    match f {
        MarkerFormat::Description => tr!("動画サイトのチャプター"),
        MarkerFormat::Ffmetadata => "FFMETADATA (chapters.txt)",
        MarkerFormat::MatroskaXml => tr!("Matroska チャプター (XML)"),
        MarkerFormat::Text => tr!("マーカーのテキスト"),
        MarkerFormat::Csv => tr!("マーカーの CSV"),
    }
}

fn hover(f: MarkerFormat) -> &'static str {
    match f {
        MarkerFormat::Description => tr!("0:00 タイトル の形式。動画サイトの概要欄に貼り付けるとチャプターになる。時刻はいちばん遅いチャプターに合わせて短くする"),
        MarkerFormat::Ffmetadata => tr!("ffmpeg の -map_chapters で使う形式"),
        MarkerFormat::MatroskaXml => tr!("MKV のチャプターの XML。MKV を作るツールに読み込める"),
        MarkerFormat::Text => tr!("アセット名 (タイムラインの名前)・インポイント (時:分:秒:フレーム)・説明 (マーカーの名前) をタブで区切る。ほかの編集ソフトのマーカーの書き出しと同じ並び。チャプターにしないマーカーも含む"),
        MarkerFormat::Csv => tr!("マーカー名・説明 (コメント)・イン・アウト・デュレーション (時:分:秒:フレーム)・マーカーの種類の列。ほかの編集ソフトのマーカーの書き出しと同じ並び。表計算ソフトで開ける (UTF-8)。チャプターにしないマーカーも含む"),
    }
}

impl ChaptersUi {
    pub fn show(&mut self, ctx: &egui::Context, doc: &Doc, msg: &mut String) {
        if !self.open {
            return;
        }
        let seq = doc.seq();
        let dur = doc.editor.project.sequence_duration(seq);
        let e = self.format.export(&seq.markers, dur, &seq.name, seq.settings.frame_rate, seq.settings.drop_frame());
        let n_ch = seq.markers.iter().filter(|m| m.chapter).count();
        let n_all = seq.markers.len();
        let mut open = true;
        egui::Window::new(tr!("チャプターを書き出す")).open(&mut open).default_width(520.0).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                for f in MarkerFormat::ALL {
                    ui.radio_value(&mut self.format, f, label(f)).on_hover_text(hover(f));
                }
            });
            let note = if self.format.chapters_only() {
                tf!("「チャプターとして書き出す」マーカー {n_ch} 個から作ります。各チャプターは次のチャプターの直前まで、最後はタイムラインの終わりまで (マーカーはインスペクターで編集)。書き出し時に動画へ入れることもできます")
            } else {
                tf!("すべてのマーカー {n_all} 個を時刻順に並べます")
            };
            ui.label(RichText::new(note).small().weak());
            for w in &e.warnings {
                ui.colored_label(Pal::of(ui).warn(), w);
            }
            // 選んでコピーできるが、書き換えはできない (マーカーから作った中身なので)
            let mut text = e.text.trim_start_matches('\u{feff}');
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).code_editor().desired_width(f32::INFINITY).interactive(true));
            });
            ui.horizontal(|ui| {
                if ui.button(tr!("コピー")).clicked() {
                    ui.ctx().copy_text(e.text.trim_start_matches('\u{feff}').to_string());
                    *msg = tf!("{}をコピーしました", label(self.format));
                }
                if ui.button(tr!("保存...")).clicked() {
                    let ext = self.format.extension();
                    let filter = match ext {
                        "xml" => "XML",
                        "csv" => "CSV",
                        _ => tr!("テキスト"),
                    };
                    let name = self.format.default_file_name(&seq.name);
                    if let Some(p) = rfd::FileDialog::new().add_filter(filter, &[ext]).set_file_name(name).save_file() {
                        *msg = match std::fs::write(&p, &e.text) {
                            Ok(()) => tf!("{}を保存しました: {}", label(self.format), p.display()),
                            Err(err) => tf!("保存できません: {err}"),
                        };
                    }
                }
            });
        });
        self.open = open;
    }
}

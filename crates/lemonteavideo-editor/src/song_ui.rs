//! 作曲プロジェクト (音声編集の `.ltvsong`) から作った素材の見張り: もとの曲が変わったら知らせて、読み込み直す。
//! 調べるのは、窓が前面に来たときと、前面にある間の 5 秒ごと（別のスレッドで）。

use crate::relink_ui::RelinkUi;
use crate::state::Doc;
use eframe::egui;
use lemonteavideo_plugin::song;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// 変わった素材: (素材の ID, もとの曲, 今の鍵)
type Changed = (String, PathBuf, String);

#[derive(Default)]
pub struct SongWatch {
    rx: Option<Receiver<Vec<Changed>>>,
    list: Vec<Changed>,
    /// 「あとで」にしたもの（素材の ID と鍵）。もう一度変わったら、また知らせる
    later: BTreeSet<(String, String)>,
    at: Option<Instant>,
    doc: Option<u64>,
}

impl SongWatch {
    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, relink: &mut RelinkUi, msg: &mut String) {
        if self.doc != Some(doc.id) {
            *self = SongWatch { doc: Some(doc.id), ..Default::default() };
        }
        if let Some(v) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.rx = None;
            self.list = v;
        }
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if focused && self.rx.is_none() && self.at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.at = Some(Instant::now());
            let songs: Vec<lemonteavideo_core::Media> = doc.editor.project.media.iter().filter(|m| song::original(m).is_some()).cloned().collect();
            if songs.is_empty() {
                self.list.clear();
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let v = songs.iter().filter_map(|m| song::changed(m).map(|(f, key)| (m.id.clone(), f, key))).collect();
                    let _ = tx.send(v);
                    c.request_repaint();
                });
                self.rx = Some(rx);
            }
        }
        if relink.converting() {
            return;
        }
        let Some((id, file, key)) = self.list.iter().find(|x| !self.later.contains(&(x.0.clone(), x.2.clone())) && doc.editor.project.media(&x.0).is_some()).cloned() else { return };
        let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        egui::Window::new(tr!("作曲プロジェクトが変わっています")).id(egui::Id::unique("song-changed")).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -40.0]).show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.label(tf!("「{}」は、読み込んだあとに保存し直されています。新しい曲に入れ替えますか?", name));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("読み込み直す"))).clicked() {
                    self.list.retain(|x| x.0 != id);
                    self.at = Some(Instant::now());
                    if let Some(m) = relink.use_song(doc, &id, &file) {
                        *msg = m;
                    }
                }
                if ui.button(tr!("あとで")).clicked() {
                    self.later.insert((id.clone(), key.clone()));
                }
            });
        });
    }
}

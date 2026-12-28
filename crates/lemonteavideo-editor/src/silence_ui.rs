//! 無音の区間をまとめて切る: タイムラインの音声から、決めた長さ以上の無音を探して一覧にし、選んだ区間を切って詰める
//! （`lemonteavideo_render::silence` で探し、`Command::CutRanges` で切る。1 回の取り消しで戻る）。

use crate::state::Doc;
use crate::timeline_ui::fmt_tc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_render::silence::{Settings, Span};
use lemonteavideo_ui::theme::Pal;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 調べた結果がどのタイムライン・どの版・どの設定のものか（変われば古い）
type Key = (String, u64, [u64; 3]);

fn key_of(doc: &Doc, s: &Settings) -> Key {
    (doc.seq_id.clone(), doc.revision(), [s.threshold_db.to_bits(), s.min_seconds.to_bits(), s.keep_seconds.to_bits()])
}

struct Job {
    key: Key,
    progress: Arc<Mutex<f64>>,
    cancel: Arc<AtomicBool>,
    result: Arc<Mutex<Option<Result<Vec<Span>, String>>>>,
}

#[derive(Default)]
pub struct SilenceUi {
    pub open: bool,
    settings: Settings,
    job: Option<Job>,
    /// 調べた結果と、切るかどうかの選択
    found: Option<(Key, Vec<Span>, Vec<bool>)>,
    error: Option<String>,
    /// 自己テスト: 開いたらすぐ調べる
    pub search_now: bool,
}

impl SilenceUi {
    /// 別のプロジェクトに替わる: 調べている途中のものを止め、結果を捨てる
    pub fn leave_project(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.found = None;
        self.error = None;
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) {
        if !self.open {
            return;
        }
        self.poll();
        let mut open = true;
        crate::dialog_win::show(ctx, "silence", tr!("無音の区間をまとめて切る"), [560.0, 620.0], false, &mut open, |ui| {
            if let Some(m) = self.body(ui, doc) {
                *msg = m;
            }
        });
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !open {
            self.open = false;
            if let Some(j) = &self.job {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    /// 調べ終わったら結果を受け取る（どれも切る、を初めの選択にする）
    fn poll(&mut self) {
        let Some(j) = &self.job else { return };
        let Some(r) = j.result.lock().unwrap().take() else { return };
        let key = j.key.clone();
        self.job = None;
        match r {
            Ok(spans) => {
                let sel = vec![true; spans.len()];
                self.found = Some((key, spans, sel));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn start(&mut self, doc: &Doc) {
        let key = key_of(doc, &self.settings);
        let (progress, cancel, result) = (Arc::new(Mutex::new(0.0)), Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let (p2, c2, r2) = (progress.clone(), cancel.clone(), result.clone());
        let (project, seq, s) = (doc.editor.project.clone(), doc.seq_id.clone(), self.settings);
        std::thread::spawn(move || {
            let r = lemonteavideo_render::silence::find(&project, &seq, &s, &c2, &mut |p| *p2.lock().unwrap() = p).map_err(|e| format!("{e:#}"));
            *r2.lock().unwrap() = Some(r);
        });
        self.job = Some(Job { key, progress, cancel, result });
        self.found = None;
        self.error = None;
    }

    fn body(&mut self, ui: &mut egui::Ui, doc: &mut Doc) -> Option<String> {
        let pal = Pal::of(ui);
        ui.label(RichText::new(tr!("タイムラインの音声 (ミックスしたもの) から、決めた長さ以上続く無音を探します。選んだ区間を切って、後ろを詰めます (ロックしたトラックは動かしません)")).small().weak());
        ui.add_space(4.0);
        let busy = self.job.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            egui::Grid::new("silence-settings").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label(tr!("無音とみなす音量"));
                let r = ui.add(crate::edit_widgets::slider(&mut self.settings.threshold_db, -70.0..=-20.0).step_by(1.0).suffix(" dB"));
                if crate::edit_widgets::double_clicked(ui, &r) {
                    self.settings.threshold_db = Settings::default().threshold_db;
                }
                r.on_hover_text(format!("{}\n{}", tr!("これより小さい音を無音とみなします。小さな雑音まで無音にしたいときは大きく (例 -35 dB)"), crate::edit_widgets::reset_tip()));
                ui.end_row();
                ui.label(tr!("無音とみなす長さ"));
                ui.add(crate::edit_widgets::slider(&mut self.settings.min_seconds, 0.3..=10.0).step_by(0.1).suffix(tr!(" 秒"))).on_hover_text(tr!("無音がこれ以上続く所だけ切ります"));
                ui.end_row();
                ui.label(tr!("前後に残す長さ"));
                ui.add(crate::edit_widgets::slider(&mut self.settings.keep_seconds, 0.0..=1.0).step_by(0.05).suffix(tr!(" 秒")))
                    .on_hover_text(tr!("音の頭や余韻を切らないように、無音の前後をこれだけ残します"));
                ui.end_row();
            });
        });
        ui.add_space(4.0);
        let mut msg = None;
        if let Some(j) = &self.job {
            let p = *j.progress.lock().unwrap();
            ui.horizontal(|ui| {
                ui.add(egui::ProgressBar::new(p as f32).show_percentage().desired_width(300.0));
                if ui.button(tr!("止める")).clicked() {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            });
        } else if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("調べる"))).clicked() {
            self.start(doc);
        } else if std::mem::take(&mut self.search_now) {
            // 自己テスト: 撮る前に結果が出るよう、ここで調べ終える
            match lemonteavideo_render::silence::find(&doc.editor.project, &doc.seq_id, &self.settings, &AtomicBool::new(false), &mut |_| {}) {
                Ok(spans) => {
                    println!("autotest: [無音の区間] {} 個: {:?}", spans.len(), spans.iter().map(|s| (s.start.as_f64(), s.end.as_f64())).collect::<Vec<_>>());
                    let sel = vec![true; spans.len()];
                    self.found = Some((key_of(doc, &self.settings), spans, sel));
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(pal.warn(), e);
        }
        let stale = self.found.as_ref().is_some_and(|f| f.0 != key_of(doc, &self.settings));
        let Some((_, spans, sel)) = &mut self.found else { return msg };
        ui.separator();
        if spans.is_empty() {
            ui.label(tr!("無音の区間は見つかりませんでした"));
            return msg;
        }
        if stale {
            ui.colored_label(pal.warn(), tr!("タイムラインか設定が変わりました。切る前にもう一度調べてください"));
        }
        let total: f64 = spans.iter().map(|s| s.seconds()).sum();
        let (n_sel, t_sel) = spans.iter().zip(sel.iter()).filter(|(_, on)| **on).fold((0, 0.0), |(n, t), (s, _)| (n + 1, t + s.seconds()));
        ui.horizontal(|ui| {
            ui.label(tf!("{} 区間・合わせて {:.1} 秒 (切るもの {} 区間・{:.1} 秒)", spans.len(), total, n_sel, t_sel));
            if ui.small_button(tr!("すべて選ぶ")).clicked() {
                sel.iter_mut().for_each(|x| *x = true);
            }
            if ui.small_button(tr!("すべて外す")).clicked() {
                sel.iter_mut().for_each(|x| *x = false);
            }
        });
        let fps = doc.seq().settings.frame_rate.as_f64();
        let mut seek = None;
        egui::ScrollArea::vertical().max_height(ui.available_height() - 40.0).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("silence-list").num_columns(4).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new(tr!("頭")).weak());
                ui.label(RichText::new(tr!("終わり")).weak());
                ui.label(RichText::new(tr!("長さ")).weak());
                ui.end_row();
                for (s, on) in spans.iter().zip(sel.iter_mut()) {
                    ui.checkbox(on, "");
                    if ui.link(fmt_tc(s.start.as_f64(), fps)).on_hover_text(tr!("再生位置をここへ")).clicked() {
                        seek = Some(s.start.as_f64());
                    }
                    ui.label(fmt_tc(s.end.as_f64(), fps));
                    ui.label(tf!("{:.2} 秒", s.seconds()));
                    ui.end_row();
                }
            });
        });
        if let Some(t) = seek {
            doc.seek(t);
        }
        ui.add_space(4.0);
        let can = n_sel > 0 && !stale;
        if ui.add_enabled(can, lemonteavideo_ui::theme::primary_button(ui, tr!("選んだ区間を切って詰める"))).on_hover_text(tr!("取り消し (Ctrl+Z) で 1 回で戻せます")).clicked() {
            let ranges: Vec<_> = spans.iter().zip(sel.iter()).filter(|(_, on)| **on).map(|(s, _)| (s.start, s.end)).collect();
            match doc.apply(Command::CutRanges { timeline_id: doc.seq_id.clone(), ranges }) {
                Ok(_) => {
                    msg = Some(tf!("無音の区間を {n_sel} 個切りました (合わせて {t_sel:.1} 秒)。取り消し (Ctrl+Z) で戻せます"));
                    self.found = None;
                }
                Err(e) => self.error = Some(e),
            }
        }
        msg
    }
}

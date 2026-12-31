//! 作業中（書き出し・変換など）に窓を閉じようとしたときの確認と、中止した作業の後片付けを待ってから閉じる流れ。
//! 途中のファイルを消すのは作業のスレッドなので、すぐ閉じると途中のファイルと一時ファイルが残る。

use eframe::egui;
use std::time::{Duration, Instant};

/// 後片付けを待つ長さの上限（作業用の ffmpeg はアプリと一緒に終わる。`lemonteavideo_media::child`）
pub const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct CloseGuard {
    asking: bool,
    closing: Option<Instant>,
    allow: bool,
}

impl CloseGuard {
    /// 中止して閉じるところか
    pub fn closing(&self) -> bool {
        self.closing.is_some()
    }

    /// `App::logic` から毎回呼ぶ（最小化していても呼ばれる）。`busy` は作業中か
    pub fn logic(&mut self, ctx: &egui::Context, busy: bool) {
        let (asked, minimized) = ctx.input(|i| (i.viewport().close_requested(), i.viewport().minimized == Some(true)));
        if self.allow {
            return;
        }
        if let Some(t) = self.closing {
            if !busy || t.elapsed() > WAIT {
                self.allow = true;
                if !asked {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if !busy {
            self.asking = false;
            return;
        }
        if asked {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.asking = true;
            if minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            ctx.request_repaint();
        }
    }

    /// 確認の画面。「中止して終了」を選んだら true（呼んだ側が作業を中止する）
    pub fn dialog(&mut self, ctx: &egui::Context, text: &str) -> bool {
        if !self.asking && self.closing.is_none() {
            return false;
        }
        let mut stop = false;
        egui::Window::new(tr!("終了の確認")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            if self.closing.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("中止して、途中のファイルを片付けています..."));
                });
                return;
            }
            ui.label(text);
            ui.horizontal(|ui| {
                if ui.button(tr!("中止して終了")).clicked() {
                    stop = true;
                    self.asking = false;
                    self.closing = Some(Instant::now());
                    ctx.request_repaint();
                }
                if ui.button(tr!("キャンセル")).clicked() {
                    self.asking = false;
                }
            });
        });
        stop
    }
}

/// 閉じてよいかを聞けずに終わるとき（macOS の Cmd+Q など。`eframe::App::on_exit`）: 中止した作業が、途中のファイルを片付けるのを待つ
pub fn settle(done: impl Fn() -> bool) {
    let t = Instant::now();
    while !done() && t.elapsed() < WAIT {
        std::thread::sleep(Duration::from_millis(20));
    }
}

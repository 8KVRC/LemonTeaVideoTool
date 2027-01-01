//! AI (MCP サーバー) からの操作を受け付ける。つなぎ方は `lemonteavideo_link`、中身は `lemonteavideo_sound::ai`。
//!
//! 要求は画面の更新の合間に 1 つずつ処理し、利用者がマウスを押している間（ドラッグの途中など）は待たせる。
//! 時間のかかるもの（歌を調べる・鳴らして測る・書き出す）は別のスレッドで動かし、終わってから曲に入れる。

use crate::App;
use eframe::egui;
use lemonteavideo_link::link::{Host, Kind, Request};
use lemonteavideo_media::ffmpeg_exe::read_setting;
use lemonteavideo_song::Op;
use lemonteavideo_sound::ai::{self, Work};
use serde_json::Value;
use std::sync::mpsc::{Receiver, channel};

/// 動画編集の環境設定と共通
pub const KEY: &str = "allow_ai";

type Done = Result<(Vec<Op>, String), String>;

pub struct AiHost {
    host: Option<Host>,
    /// 動かしている仕事と、答えを待っている要求。番号は、始めたときの曲（別の曲に替わったら、結果を入れない）
    job: Option<(Request, Receiver<Done>, u64)>,
    focused: bool,
}

pub fn allowed() -> bool {
    read_setting(KEY).and_then(|v| v.as_bool()).unwrap_or(true)
}

impl AiHost {
    /// 待ち受けを始める（自己テストのときは始めない）
    pub fn new(ctx: &egui::Context, on: bool) -> AiHost {
        let c = ctx.clone();
        let host = on.then(|| Host::start(Kind::Song, move || c.request_repaint()).ok()).flatten().map(|mut h| {
            h.set_enabled(allowed());
            h.ask_first(allowed);
            h
        });
        AiHost { host, job: None, focused: false }
    }

    pub fn enabled(&self) -> bool {
        self.host.as_ref().map_or_else(allowed, |h| h.enabled())
    }

    pub fn set_enabled(&mut self, on: bool) {
        if let Some(h) = self.host.as_mut().filter(|h| h.enabled() != on) {
            h.set_enabled(on);
        }
    }

    /// つながっている AI の数
    pub fn clients(&self) -> usize {
        self.host.as_ref().filter(|h| h.enabled()).map_or(0, |h| h.clients())
    }
}

impl App {
    /// 届いた要求を処理する（毎フレーム）
    pub fn poll_ai(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        let Some(h) = self.ai.host.as_mut() else { return };
        // 前面に来たら、接続先のファイルを更新する（AI は、最後に前面にあった画面につなぐ）
        let activated = focused && !self.ai.focused;
        self.ai.focused = focused;
        // （動画編集の環境設定で変えたかもしれない）
        if activated {
            h.set_enabled(allowed());
        }
        h.update(&self.cx.doc.title(), self.cx.doc.path.as_deref(), activated);
        if let Some((_, rx, _)) = &self.ai.job {
            let r = match rx.try_recv() {
                Ok(r) => r,
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("仕事の途中で問題が起きて、止まりました".into()),
            };
            let (req, _, song) = self.ai.job.take().unwrap();
            let same = song == self.cx.doc.id;
            let r = r.and_then(|r| if r.0.is_empty() || same { ai::finish(&mut self.cx.doc.editor, r) } else { Err("作っている間に、画面で別の曲に替わったので、結果は入れませんでした".into()) });
            self.cx.doc.tidy();
            req.reply(reply_of(r));
        }
        if ctx.input(|i| i.pointer.any_down() && i.viewport().minimized != Some(true)) {
            return;
        }
        while self.ai.job.is_none() {
            let Some(req) = self.ai.host.as_mut().and_then(|h| h.try_recv()) else { return };
            match self.ai_run(&req.tool, &req.args) {
                Work::Now(r) => req.reply(reply_of(r)),
                Work::Later(f) => {
                    let (tx, rx) = channel();
                    let c = ctx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(f(&Default::default()));
                        c.request_repaint();
                    });
                    self.ai.job = Some((req, rx, self.cx.doc.id));
                }
            }
            ctx.request_repaint();
        }
    }

    fn ai_run(&mut self, tool: &str, a: &Value) -> Work {
        // 録っている間に曲を変えると、録った歌の位置が分からなくなる
        if (self.rec.busy() || self.midi_rec.on()) && !["song_guide", "song_summary", "get_song_notes", "get_voice_notes"].contains(&tool) {
            return Work::Now(Err("利用者が録音しています。終わってから、もう一度試してください".into()));
        }
        // 窓を最小化している間は、画面の更新が止まっている: 変わった曲と設定を、鳴らす側に渡しておく
        crate::plugs::settle(&mut self.cx);
        self.cx.tick();
        match tool {
            "save_song" => {
                let path = a["path"].as_str().map(std::path::PathBuf::from).or(self.cx.doc.path.clone());
                let ok = path.as_ref().map_or(Ok(()), |p| ai::check_save(self.cx.doc.song(), p, self.cx.doc.path.as_deref(), a["overwrite"].as_bool().unwrap_or(false)));
                Work::Now(match path {
                    Some(_) if ok.is_err() => Err(ok.unwrap_err()),
                    Some(p) => self.cx.doc.save(&p).map(|_| {
                        self.keep_saved(&p);
                        format!("保存しました: {}", p.display())
                    }),
                    None => Err("まだ保存していない曲です。path を指定してください".into()),
                })
            }
            "play_song" => {
                let map = self.cx.doc.map();
                if let Some(b) = a["bar"].as_i64() {
                    self.cx.seek(map.bar_start((b - 1).max(0)) as f64);
                }
                let on = a["playing"].as_bool().unwrap_or(true);
                self.cx.play(on);
                Work::Now(Ok(if on { "再生を始めました (音は利用者に聞こえます)".into() } else { "止めました".into() }))
            }
            _ => {
                let bank = self.cx.player.bank().clone();
                let path = self.cx.doc.path.clone();
                let w = ai::call(&mut self.cx.doc.editor, &bank, path.as_deref(), tool, a);
                self.cx.doc.tidy();
                w
            }
        }
    }

    /// 下の行に出す、つながっている AI の知らせ
    pub fn ai_label(&self, ui: &mut egui::Ui) {
        if self.ai.clients() > 0 {
            ui.label(egui::RichText::new(tr!("AI がつながっています")).weak()).on_hover_text(tr!("AI の編集も、Ctrl+Z で取り消せます"));
        }
    }
}
/// 返事の文。折り返すための空白（タイ語）は要らないので除く
fn reply_of(r: Result<String, String>) -> Result<Value, String> {
    let plain = |s: String| lemonteavideo_i18n::flat(&s).into_owned();
    r.map(|s| Value::String(plain(s))).map_err(plain)
}

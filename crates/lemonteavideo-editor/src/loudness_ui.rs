//! ラウドネスを揃える（音声トラックのクリップごと）: インスペクターの「ラウドネスを揃える」と、測定（別スレッド）。
//!
//! 設定はクリップに持つ（`Clip::loudness`）。クリップの音を測った値は `lemonteavideo_render::loudness` が覚え、
//! 目標との差をゲインとしてプレビューと書き出しの両方で掛ける。測っていないクリップは見つけ次第 1 つずつ測る。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{LoudnessTarget, Project, TrackKind};
use lemonteavideo_render::loudness::{self as lr, Measured, Request};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 新しく設定するときの目標
pub const DEFAULT_TARGET: LoudnessTarget = LoudnessTarget { integrated_lufs: -14.0 };

struct Job {
    key: String,
    progress: Arc<Mutex<f64>>,
    cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<Result<Measured, String>>>,
}

/// クリップごとのゲインと、実行中の測定
#[derive(Default)]
pub struct Loudness {
    gains: Arc<HashMap<String, f64>>,
    /// ゲインを計算したときのプロジェクトと測定の番号
    seen: Option<(Arc<Project>, u64)>,
    job: Option<Job>,
    /// 測れなかったもの（繰り返さない）
    failed: HashSet<String>,
}

impl Loudness {
    /// クリップに掛かっているゲイン (dB)
    pub fn gain(&self, clip_id: &str) -> Option<f64> {
        self.gains.get(clip_id).copied()
    }

    /// 鍵 `key` を測っているなら進み具合（0〜1）
    pub fn progress(&self, key: &str) -> Option<f64> {
        self.job.as_ref().filter(|j| j.key == key).map(|j| *j.progress.lock().unwrap())
    }

    /// 測っている途中か
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn failed(&self, key: &str) -> bool {
        self.failed.contains(key)
    }

    /// 毎フレーム: 測定が終わったら取り込み、プロジェクトが変わったらゲインを計算し直し、まだ測っていないクリップを測り始める。
    /// 表示を作り直すべきとき true と、知らせる文
    pub fn tick(&mut self, project: &Arc<Project>) -> (bool, Option<String>) {
        let mut msg = None;
        if self.job.as_ref().is_some_and(|j| j.handle.as_ref().is_some_and(|h| h.is_finished())) {
            let mut j = self.job.take().unwrap();
            let cancelled = j.cancel.load(Ordering::Relaxed);
            match j.handle.take().unwrap().join() {
                Ok(Ok(_)) => {}
                Ok(Err(e)) if !cancelled => {
                    self.failed.insert(j.key);
                    msg = Some(tf!("ラウドネスを測れませんでした: {e}"));
                }
                Ok(Err(_)) => {}
                Err(_) => {
                    self.failed.insert(j.key);
                }
            }
            self.seen = None; // 測り終えたら次を探す
        }
        let generation = lr::generation();
        let changed = !self.seen.as_ref().is_some_and(|(p, g)| Arc::ptr_eq(p, project) && *g == generation);
        if !changed {
            return (false, msg);
        }
        self.seen = Some((project.clone(), generation));
        self.gains = Arc::new(lr::gains(project));
        let pending: Vec<Request> = lr::pending(project).into_iter().filter(|r| !self.failed.contains(&r.key)).collect();
        // 測っている途中のクリップが変わった（トリムした・設定を外した）なら止める
        if let Some(j) = &self.job {
            if !pending.iter().any(|r| r.key == j.key) {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        if self.job.is_none() {
            if let Some(req) = pending.into_iter().next() {
                let progress = Arc::new(Mutex::new(0.0));
                let cancel = Arc::new(AtomicBool::new(false));
                let (p, c, proj) = (progress.clone(), cancel.clone(), project.clone());
                let key = req.key.clone();
                let handle = std::thread::spawn(move || lr::measure(&proj, &req, &c, &mut |v| *p.lock().unwrap() = v).map_err(|e| e.to_string()));
                self.job = Some(Job { key, progress, cancel, handle: Some(handle) });
            }
        }
        (true, msg)
    }
}

impl Drop for Loudness {
    fn drop(&mut self) {
        if let Some(j) = &self.job {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// 目標の入力欄。変えたら true
fn target_ui(ui: &mut egui::Ui, tg: &mut LoudnessTarget) -> bool {
    let mut ch = false;
    ui.horizontal(|ui| {
        ui.label(tr!("目標"));
        ch |= ui.add(crate::edit_widgets::value(&mut tg.integrated_lufs, -40.0..=-5.0).speed(0.1).max_decimals(1).suffix(" LUFS")).changed();
    });
    ui.label(RichText::new(tr!("動画サイトへの投稿は -14 LUFS、放送は -23 LUFS が目安。上げるのは +24 dB まで。ピークは書き出しの設定でまとめて抑えます")).small().weak());
    ch
}

/// クリップ 1 つのインスペクター（音声トラックのクリップ）
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip_id: &str, current: Option<LoudnessTarget>) -> Result<(), String> {
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    let mut on = current.is_some();
    let mut tg = current.unwrap_or(DEFAULT_TARGET);
    let toggled = ui.checkbox(&mut on, RichText::new(tr!("ラウドネスを揃える")).strong()).on_hover_text(tr!("クリップの音を測って、目標のラウドネスになるよう音量を自動で足し引きします (音量の設定とは別に掛かります)")).changed();
    if on {
        let edited = target_ui(ui, &mut tg);
        if toggled || edited {
            r = doc.apply_merged(Command::SetClipLoudness { timeline_id: sid.clone(), clip_id: clip_id.into(), target: Some(tg) }, &format!("loud:{clip_id}")).map(|_| ());
        }
        status_ui(ui, doc, clip_id, &tg);
    } else if toggled {
        r = doc.apply(Command::SetClipLoudness { timeline_id: sid, clip_id: clip_id.into(), target: None }).map(|_| ());
    }
    r
}

/// 測った値と掛けているゲイン
fn status_ui(ui: &mut egui::Ui, doc: &Doc, clip_id: &str, tg: &LoudnessTarget) {
    let Some((req, m)) = lr::status(&doc.arc, &doc.seq_id, clip_id) else { return };
    match m {
        Some(m) if !m.lufs.is_finite() => {
            ui.label(RichText::new(tr!("無音のため、音量は変えません")).small());
        }
        Some(m) => {
            let g = m.gain_db(tg);
            ui.label(RichText::new(tf!("測定値 {:.1} LUFS (ピーク {:.1} dB) → {:+.1} dB", m.lufs, m.peak_db, g)).small());
            if g < tg.integrated_lufs - m.lufs - 0.05 {
                ui.label(RichText::new(tf!("上げるのは +{:.0} dB までのため、仕上がりは {:.1} LUFS です", lr::MAX_BOOST_DB, m.lufs + g)).small().color(ui.visuals().warn_fg_color));
            }
        }
        None if doc.loud.failed(&req.key) => {
            ui.label(RichText::new(tr!("測れませんでした (素材を開けません)")).small().color(ui.visuals().warn_fg_color));
        }
        None => {
            let p = doc.loud.progress(&req.key).map(|p| format!(" {:.0}%", p * 100.0)).unwrap_or_default();
            ui.label(RichText::new(tf!("測定中{p} (終わるまでは音量を変えずに鳴らします)")).small());
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}

/// 複数のクリップを選んでいるとき: 選んだ音声トラックのクリップにまとめて設定する
pub fn multi_section(ui: &mut egui::Ui, doc: &mut Doc) -> Result<(), String> {
    let seq = doc.seq();
    let clips: Vec<(String, Option<LoudnessTarget>)> = doc
        .selected
        .iter()
        .filter_map(|id| seq.find_clip(id).filter(|(t, _)| seq.tracks[*t].kind == TrackKind::Audio).map(|(t, c)| (id.clone(), seq.tracks[t].clips[c].loudness)))
        .collect();
    if clips.is_empty() {
        return Ok(());
    }
    ui.separator();
    ui.label(RichText::new(tf!("ラウドネスを揃える (音声のクリップ {} 個)", clips.len())).strong());
    let first = clips.iter().find_map(|c| c.1);
    // 変えている途中の目標は、同じクリップを選んでいる間覚えておく（まだどのクリップにも設定していないので）
    let key = ui.scope_id().with("multi-loudness-target");
    let ids: Vec<String> = clips.iter().map(|c| c.0.clone()).collect();
    let edited = ui.data(|d| d.get_temp::<(Vec<String>, LoudnessTarget)>(key)).filter(|e| e.0 == ids).map(|e| e.1);
    let mut tg = edited.or(first).unwrap_or(DEFAULT_TARGET);
    if target_ui(ui, &mut tg) {
        ui.data_mut(|d| d.insert_temp(key, (ids, tg)));
    }
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    ui.horizontal(|ui| {
        if ui.button(tr!("まとめて揃える")).clicked() {
            let cmds = clips.iter().map(|(id, _)| Command::SetClipLoudness { timeline_id: sid.clone(), clip_id: id.clone(), target: Some(tg) }).collect();
            r = doc.apply_batch(cmds).map(|_| ());
            ui.data_mut(|d| d.remove::<(Vec<String>, LoudnessTarget)>(key));
        }
        if clips.iter().any(|c| c.1.is_some()) && ui.button(tr!("まとめて解除")).clicked() {
            let cmds = clips.iter().filter(|c| c.1.is_some()).map(|(id, _)| Command::SetClipLoudness { timeline_id: sid.clone(), clip_id: id.clone(), target: None }).collect();
            r = doc.apply_batch(cmds).map(|_| ());
        }
    });
    let set = clips.iter().filter(|c| c.1.is_some()).count();
    if set > 0 {
        let measuring = clips.iter().filter(|c| c.1.is_some() && doc.loud.gain(&c.0).is_none()).count();
        let s = if measuring > 0 { tf!("{set} 個に設定済み (測定待ち {measuring} 個)") } else { tf!("{set} 個に設定済み") };
        ui.label(RichText::new(s).small());
    }
    r
}

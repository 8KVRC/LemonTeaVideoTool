//! マルチカメラの「同期と音声の調整」ウィンドウ。
//!
//! - 同期: 再生位置の前後の波形をアングルごとに並べ、波形を左右にドラッグして合わせる（数値入力・±1 フレームなども可）
//! - 映像で合わせる: 再生位置の前後の映像の変化（説明パネルの ON / OFF など）を比べて 1 フレーム単位で合わせる
//! - 途中からの同期位置: 途中から大きくずれたアングルを、再生位置から先だけ合わせ直す
//! - 音声: アングルごとに使う / 使わない、音量、音声トラック（複数ある素材）
//! - タイムラインのマルチカメラクリップの音声の扱い（ミックス / 映像に合わせる / 1 つのアングルだけ / なし）
//! - マルチカメラの音声を通常の音声トラックに展開（クリップ単位の音量・フェード・波形を使いたい場合）

use crate::multicam_ui::multicam_at;
use crate::state::{Doc, audio_mode_choices, audio_mode_label, offset_cmd};
use crate::timeline_ui::angle_color;
use crate::waves::{Waves, wave_source};
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{ClipSource, MulticamAudioMode, Rational, SequenceKind};
use lemonteavideo_media::motion::{Changes, Match, best_shift, frame_changes};
use lemonteavideo_playback::timeline::preview_path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// 利用者が「時刻で置く」で、ファイル名などの時刻の差で仮に置いたアングル。置いたときの同期位置のままのあいだ、
/// 「時刻で仮に配置」と出して手動の調整を促す（プロジェクトには保存しない）
pub struct Provisional {
    pub mc_id: String,
    pub angle_id: String,
    /// 置いたときの同期位置（動かしたら印を消す）
    pub offset: Rational,
    pub source: lemonteavideo_media::builder::TimeSource,
}

/// 映像の変化の解析（別スレッド）
struct VideoJob {
    mc_id: String,
    /// 解析を始めたときのアングルの並び（ID）。`data` はこの順なので、変わったら捨てる
    angles: Vec<String>,
    /// 解析したネスト内の範囲の中心
    center: f64,
    /// アングルごとの、素材内の時刻の変化量。解析が終わったものから入る
    data: Arc<Mutex<Vec<Option<Changes>>>>,
    left: Arc<AtomicUsize>,
    cancel: Arc<AtomicBool>,
}

pub struct AdjustUi {
    pub open: bool,
    /// 表示する幅（秒）
    window: f64,
    video: Option<VideoJob>,
    /// 映像で合わせるときの基準のアングル
    ref_idx: usize,
    /// 映像で探すずれの範囲（秒）
    max_shift: f64,
    /// 直近の映像でのずれ（自己テスト用）
    pub last_matches: Vec<Option<Match>>,
    /// 時刻で仮に置いたアングル
    pub provisional: Vec<Provisional>,
}

impl Default for AdjustUi {
    fn default() -> Self {
        AdjustUi { open: false, window: WINDOW, video: None, ref_idx: 0, max_shift: 0.2, last_matches: Vec::new(), provisional: Vec::new() }
    }
}

/// 映像を比べる範囲（再生位置の前後）
const VIDEO_SPAN: f64 = 5.0;
/// 波形の表示幅の標準 (秒)
const WINDOW: f64 = 10.0;

impl AdjustUi {
    /// 別のプロジェクトに替わる: 前のプロジェクトのマルチカメラの解析・仮の位置の印を捨てる
    pub fn leave_project(&mut self) {
        if let Some(j) = self.video.take() {
            j.cancel.store(true, Ordering::Relaxed);
        }
        self.ref_idx = 0;
        self.last_matches.clear();
        self.provisional.clear();
    }

    /// 再生位置の前後の映像の変化を、全アングルについて解析し始める
    fn start_video(&mut self, doc: &Doc, mc: &lemonteavideo_core::Sequence, nest: f64) {
        if let Some(j) = &self.video {
            j.cancel.store(true, Ordering::Relaxed);
        }
        let mc_angles = mc.angles();
        let n = mc_angles.len();
        let job = VideoJob { mc_id: mc.id.clone(), angles: mc_angles.iter().map(|a| a.id.clone()).collect(), center: nest, data: Arc::new(Mutex::new(vec![None; n])), left: Arc::new(AtomicUsize::new(n)), cancel: Arc::default() };
        let nest_r = Rational::from_seconds_f64(nest, 1_000_000);
        let margin = self.max_shift + 0.2;
        for (i, a) in mc_angles.iter().enumerate() {
            // 音声だけのアングルは映像がないので比べない
            let path = if a.has_video { preview_path(&doc.editor.project, &a.media_id) } else { None };
            let Some(path) = path else {
                job.left.fetch_sub(1, Ordering::AcqRel);
                continue;
            };
            let off = mc.angle_offset(&a.id, nest_r).as_f64();
            let (data, left, cancel) = (job.data.clone(), job.left.clone(), job.cancel.clone());
            std::thread::spawn(move || {
                let from = nest - VIDEO_SPAN - margin - off;
                let to = nest + VIDEO_SPAN + margin - off;
                if let Ok(c) = frame_changes(&path, from, to, &cancel) {
                    data.lock().unwrap()[i] = Some(c);
                }
                left.fetch_sub(1, Ordering::AcqRel);
            });
        }
        self.video = Some(job);
    }

    /// 映像で合わせる処理を、再生位置で始める（自己テスト用）
    pub fn start_video_at_playhead(&mut self, doc: &Doc) -> bool {
        let Some((mc_id, nest, _)) = multicam_at(doc, doc.position()) else { return false };
        let Some(mc) = doc.editor.project.sequence(&mc_id).cloned() else { return false };
        self.start_video(doc, &mc, nest);
        true
    }

    /// 映像の解析が終わったか
    pub fn video_ready(&self) -> bool {
        self.video.as_ref().is_some_and(|j| j.left.load(Ordering::Acquire) == 0)
    }

    /// アングルを、ファイル名などの時刻と基準のアングル（`ref_idx`）の時刻との差で置く（「時刻で置く」。利用者が選んだときだけ）。
    /// 途中からの同期位置があるアングルは最初の区間を動かす
    pub fn place_by_time(&mut self, doc: &mut Doc, mc_id: &str, angle_id: &str) -> Result<String, String> {
        let mc = doc.editor.project.sequence(mc_id).ok_or(tr!("マルチカメラがありません"))?.clone();
        let angles = mc.angles();
        let reference = angles.get(self.ref_idx.min(angles.len().saturating_sub(1))).map(|a| a.id.clone()).unwrap_or_default();
        let (off, source) = lemonteavideo_media::builder::time_offset_for_angle(&doc.editor.project, &mc, angle_id, &reference)?;
        let first = mc.track(angle_id).and_then(|t| t.clips.first()).map(|c| c.start).unwrap_or(Rational::ZERO);
        doc.apply(offset_cmd(&mc, angle_id, first, off))?;
        let a = doc.editor.project.sequence(mc_id).and_then(|s| s.angles().into_iter().find(|a| a.id == angle_id)).ok_or(tr!("アングルがありません"))?;
        self.provisional.retain(|p| !(p.mc_id == mc_id && p.angle_id == angle_id));
        self.provisional.push(Provisional { mc_id: mc_id.to_string(), angle_id: angle_id.to_string(), offset: a.offset, source });
        Ok(tf!("{} を{}の差で {off:.2} 秒に仮に置きました。時刻ではぴったり合わないので、波形を見ながら合わせてください", a.name, source.label()))
    }

    pub fn show(&mut self, ctx: &egui::Context, doc: &mut Doc, waves: &Waves, msg: &mut Option<String>) {
        if !self.open {
            if let Some(j) = self.video.take() {
                j.cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
        // 対象のマルチカメラ: 再生位置のもの、なければプロジェクトの最初のもの
        let pos = doc.position();
        let (mc_id, nest) = match multicam_at(doc, pos) {
            Some((id, n, _)) => (id, n),
            None => match doc.editor.project.sequences.iter().find(|s| s.kind == SequenceKind::Multicam) {
                Some(s) => (s.id.clone(), pos),
                None => {
                    self.open = false;
                    return;
                }
            },
        };
        let proj = doc.shared();
        let Some(mc) = proj.sequence(&mc_id) else { return };
        let mc_angles = mc.angles();
        if mc_angles.is_empty() {
            return;
        }
        let fd = doc.frame_dur();
        let nest_r = Rational::from_seconds_f64(nest, 1_000_000);
        let fps = doc.fps().as_f64();
        let mut open = true;
        let mut cmds: Vec<(Command, String)> = Vec::new();
        let mut once: Vec<Command> = Vec::new();
        let mut expand = false;
        let mut start_video = false;
        let mut add_resync: Option<String> = None;
        let mut time_place: Option<String> = None;
        // 映像の解析結果（別のマルチカメラのもの・アングルの数や並びが変わる前のものは捨てる）
        if self.video.as_ref().is_some_and(|j| j.mc_id != mc_id || !j.angles.iter().eq(mc_angles.iter().map(|a| &a.id))) {
            if let Some(j) = self.video.take() {
                j.cancel.store(true, Ordering::Relaxed);
            }
        }
        let vdata: Option<Vec<Option<Changes>>> = self.video.as_ref().map(|j| j.data.lock().unwrap().clone());
        let vleft = self.video.as_ref().map(|j| j.left.load(Ordering::Acquire)).unwrap_or(0);
        if vleft > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        self.ref_idx = self.ref_idx.min(mc_angles.len().saturating_sub(1));
        // 基準のアングルとの、映像でのずれ（アングルごと）
        let matches: Vec<Option<Match>> = match (&vdata, &self.video) {
            (Some(d), Some(j)) if vleft == 0 => {
                let c = j.center;
                let c_r = Rational::from_seconds_f64(c, 1_000_000);
                let r = &mc_angles[self.ref_idx];
                let roff = mc.angle_offset(&r.id, c_r).as_f64();
                mc_angles
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        if i == self.ref_idx {
                            return None;
                        }
                        let (Some(rc), Some(tc)) = (d[self.ref_idx].as_ref(), d[i].as_ref()) else { return None };
                        let off = mc.angle_offset(&a.id, c_r).as_f64();
                        best_shift(|x| rc.at(x - roff), |x| tc.at(x - off), c - VIDEO_SPAN, c + VIDEO_SPAN, self.max_shift, 0.001)
                    })
                    .collect()
            }
            _ => vec![None; mc_angles.len()],
        };
        self.last_matches = matches.clone();
        // 動かした（同期位置が変わった）アングルの仮の印は消す
        self.provisional.retain(|p| p.mc_id != mc_id || mc_angles.iter().any(|a| a.id == p.angle_id && a.offset == p.offset));
        let provisional: Vec<(String, &'static str)> = self.provisional.iter().filter(|p| p.mc_id == mc_id).map(|p| (p.angle_id.clone(), p.source.label())).collect();
        crate::dialog_win::show(ctx, "sync_adjust", &tf!("同期と音声の調整: {}", mc.name), [1100.0, 720.0], false, &mut open, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr!("表示幅"));
                let r = ui.add(crate::edit_widgets::slider(&mut self.window, 1.0..=120.0).logarithmic(true).suffix(tr!(" 秒")));
                if crate::edit_widgets::double_clicked(ui, &r) {
                    self.window = WINDOW;
                }
                r.on_hover_text(crate::edit_widgets::reset_tip());
                ui.label(RichText::new(tr!("波形を左右にドラッグすると同期位置が変わります (Shift で細かく)。中央の赤線が再生位置、白い線は映像の変化")).small().weak());
            });
            if !provisional.is_empty() {
                ui.label(
                    RichText::new(tf!("{} 個のアングルを、ファイル名などの時刻で仮に配置しています。時刻ではぴったり合わないので、波形を見ながら合わせてください", provisional.len()))
                        .color(Pal::of(ui).warn()),
                );
            }
            // ---- 映像で合わせる ----
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(vleft == 0, egui::Button::new(tr!("映像で合わせる")))
                    .on_hover_text(tr!("再生位置の前後 5 秒の映像の変化 (説明パネルの ON / OFF、照明の切り替わりなど) を比べて、\n基準のアングルとのずれを 1 フレーム単位で求める。\n全カメラに同じ切り替わりが映っている場所で使ってください"))
                    .clicked()
                {
                    start_video = true;
                }
                ui.label(tr!("基準"));
                egui::ComboBox::from_id_salt(("adj-ref", &mc_id)).width(150.0).selected_text(format!("{} {}", self.ref_idx + 1, mc_angles[self.ref_idx].name)).show_ui(ui, |ui| {
                    for (i, a) in mc_angles.iter().enumerate() {
                        ui.selectable_value(&mut self.ref_idx, i, format!("{} {}", i + 1, a.name));
                    }
                });
                ui.label(tr!("探す範囲 ±"));
                ui.add(crate::edit_widgets::value(&mut self.max_shift, 0.05..=1.0).speed(0.01).suffix(tr!(" 秒")).max_decimals(2))
                    .on_hover_text(tr!("音声で合わせたあとの微調整なので狭く。曲の途中は照明が拍に合わせて変わるため、広げると 1 拍ずれた位置に合うことがあります"));
                if vleft > 0 {
                    ui.spinner();
                    ui.label(tf!("映像を解析中... (残り {vleft})"));
                } else if let Some(j) = &self.video {
                    let good: Vec<(usize, Match)> = matches.iter().enumerate().filter_map(|(i, m)| m.filter(|m| m.score >= 0.8).map(|m| (i, m))).collect();
                    ui.label(RichText::new(tf!("{} 付近で比較", crate::timeline_ui::fmt_tc(j.center, fps))).small());
                    if ui.add_enabled(!good.is_empty(), egui::Button::new(tf!("一致度 0.8 以上を適用 ({})", good.len()))).clicked() {
                        let c_r = Rational::from_seconds_f64(j.center, 1_000_000);
                        for (i, m) in good {
                            let a = &mc_angles[i];
                            once.push(offset_cmd(&mc, &a.id, c_r, mc.angle_offset(&a.id, c_r).as_f64() - m.shift));
                        }
                    }
                }
            });
            ui.separator();
            let row_h = 58.0;
            let ctrl_w = 470.0;
            for (i, a) in mc_angles.iter().enumerate() {
                let seg = mc.angle_cut_at(&a.id, nest_r);
                let off = mc.angle_offset(&a.id, nest_r).as_f64();
                // 音声の同期位置（タイムラインでリンクを外して音声だけ動かしていれば、映像とずれる）
                let audio_off = mc.angle_audio_offset_at(&a.id, nest_r).map(|o| o.as_f64()).unwrap_or(off);
                ui.horizontal(|ui| {
                    // ---- 操作 ----
                    ui.allocate_ui_with_layout(vec2(ctrl_w, row_h), egui::Layout::top_down(egui::Align::Min), |ui| {
                        // 列の幅を固定して、全アングルの波形の位置（中央の赤線）をそろえる
                        ui.set_min_width(ctrl_w);
                        ui.set_max_width(ctrl_w);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{} {}", i + 1, a.name)).color(Pal::of(ui).fg(angle_color(i))).strong());
                            if let Some((_, src)) = provisional.iter().find(|(id, _)| *id == a.id) {
                                ui.label(RichText::new(tr!("時刻で仮に配置")).small().color(Pal::of(ui).warn())).on_hover_text(tf!(
                                    "「時刻で置く」で、{src}の差で仮に置いています。\n時刻ではぴったり合わない (秒単位・機器ごとの時計のずれ) ので、波形を見ながら合わせてください。\n同期位置を動かすとこの表示は消えます"
                                ));
                            }
                            if let Some(at) = seg {
                                ui.label(RichText::new(tf!("{} から先", crate::timeline_ui::fmt_tc(at.as_f64(), fps))).small().color(Pal::of(ui).warn()))
                                    .on_hover_text(tr!("途中からの同期位置の区間です。ここでの調整はこの区間だけに効きます"));
                                if ui.small_button(tr!("消す")).on_hover_text(tr!("この途中からの同期位置を消して、前の同期位置に戻す")).clicked() {
                                    once.extend(crate::state::join_cmd(&mc, &a.id, at));
                                }
                            } else if !mc.angle_cuts(&a.id).is_empty() {
                                ui.label(RichText::new(tf!("途中から {} 個", mc.angle_cuts(&a.id).len())).small().weak());
                            }
                            if !a.has_video {
                                ui.label(RichText::new(tr!("音声だけ")).small().weak());
                            } else if (audio_off - off).abs() > 1e-4 {
                                ui.label(RichText::new(tf!("音声 {:+.1}F", (audio_off - off) / fd)).small().color(Pal::of(ui).info()))
                                    .on_hover_text(tf!("音声だけ映像から {:+.3} 秒ずらしています (マルチカメラの中でリンクを外して動かしたもの)。\n同期位置を変えると、映像と音声が同じだけ動きます", audio_off - off));
                            }
                            // 映像でのずれ
                            if i == self.ref_idx && self.video.is_some() && vleft == 0 {
                                ui.label(RichText::new(tr!("映像の基準")).small());
                            } else if let Some(m) = matches[i] {
                                let frames = m.shift / fd;
                                let pal = Pal::of(ui);
                                let col = if m.score >= 0.8 { pal.ok() } else if m.score >= 0.5 { pal.warn() } else { pal.text_weak() };
                                ui.label(RichText::new(tf!("映像: {:+.1}F (一致度 {:.2})", -frames, m.score)).small().color(col))
                                    .on_hover_text(tr!("+ はこのアングルを後ろへ (遅く) ずらす。一致度が低いときは、全カメラに同じ変化が映っていない可能性があります"));
                                if ui.small_button(tr!("適用")).clicked() {
                                    let c_r = Rational::from_seconds_f64(self.video.as_ref().map(|j| j.center).unwrap_or(nest), 1_000_000);
                                    once.push(offset_cmd(&mc, &a.id, c_r, mc.angle_offset(&a.id, c_r).as_f64() - m.shift));
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            let mut o = off;
                            let r = ui.add(egui::DragValue::new(&mut o).speed(fd).suffix(tr!(" 秒")).max_decimals(4)).on_hover_text(tr!("同期位置 (このアングルの 0 秒が来る時刻)。途中からの同期位置がある場合は、再生位置の区間のもの"));
                            if r.changed() {
                                cmds.push((offset_cmd(&mc, &a.id, nest_r, o), format!("adj-off:{}", a.id)));
                            }
                            for (label, d) in [("-1F", -fd), ("+1F", fd), ("-0.1", -0.1), ("+0.1", 0.1)] {
                                if ui.small_button(label).clicked() {
                                    once.push(offset_cmd(&mc, &a.id, nest_r, off + d));
                                }
                            }
                            if ui
                                .small_button(tr!("ここから分ける"))
                                .on_hover_text(tr!("途中から大きくずれたアングル用: 再生位置から先だけ別の同期位置にする。分けたあと、ドラッグやボタンで合わせ直す"))
                                .clicked()
                            {
                                add_resync = Some(a.id.clone());
                            }
                            if i != self.ref_idx
                                && ui
                                    .small_button(tr!("時刻で置く"))
                                    .on_hover_text(tf!(
                                        "音声で合わないアングル用の最終手段: ファイル名の時刻 (なければファイルの作成日時・更新日時) と、\n基準のアングル ({}) の時刻との差で、おおよその位置に置く (比べられなければほかのアングルと)。\n時刻ではぴったり合わないので、置いたあと波形を見ながら合わせてください",
                                        mc_angles[self.ref_idx].name
                                    ))
                                    .clicked()
                            {
                                time_place = Some(a.id.clone());
                            }
                        });
                        // 音声が複数ある素材（ボイスとワールドを分けた録画など）: 音声トラックごとにオン・オフと音量
                        let atracks: Vec<(String, bool, f64)> = mc.angle_audio_tracks(&a.id).map(|t| (t.id.clone(), t.muted, t.gain_db)).collect();
                        if atracks.len() > 1 {
                            ui.horizontal(|ui| {
                                for (k, (tid, muted, gain)) in atracks.iter().enumerate() {
                                    let mut on = !muted;
                                    let mut g = *gain;
                                    if ui.checkbox(&mut on, tf!("音声 {}", k + 1)).on_hover_text(tr!("ミックスに含める (マルチカメラの中の、この音声トラックの「音あり」)。
映像に合わせる・1 つのアングルの音声でも、オンにした音声だけ鳴る (全部オフなら全部鳴る)")).changed() {
                                        cmds.push((Command::SetTrack { timeline_id: mc_id.clone(), track_id: tid.clone(), name: None, muted: Some(!on), gain_db: None }, format!("adj-track-on:{tid}")));
                                    }
                                    if ui.add(crate::edit_widgets::value(&mut g, lemonteavideo_core::TRACK_GAIN_DB.0..=lemonteavideo_core::TRACK_GAIN_DB.1).speed(0.2).suffix(" dB")).changed() {
                                        cmds.push((Command::SetTrack { timeline_id: mc_id.clone(), track_id: tid.clone(), name: None, muted: None, gain_db: Some(g) }, format!("adj-track-gain:{tid}")));
                                    }
                                    ui.add_space(6.0);
                                }
                            });
                        } else {
                            ui.horizontal(|ui| {
                                let mut au = a.audio.clone();
                                let has_audio = a.audio_track.is_some();
                                let mut changed = ui
                                    .add_enabled(has_audio, egui::Checkbox::new(&mut au.enabled, tr!("音声")))
                                    .on_hover_text(tr!("ミックスに含める (マルチカメラの中の、このアングルの音声トラックの「音あり」)"))
                                    .on_disabled_hover_text(tr!("このアングルの素材には音声がありません"))
                                    .changed();
                                changed |= ui.add(crate::edit_widgets::value(&mut au.gain_db, lemonteavideo_core::TRACK_GAIN_DB.0..=lemonteavideo_core::TRACK_GAIN_DB.1).speed(0.2).suffix(" dB")).changed();
                                let streams: Vec<u32> = doc.editor.project.media(&a.media_id).and_then(|m| m.info.as_ref()).map(|i| i.audio.iter().map(|x| x.stream_index).collect()).unwrap_or_default();
                                if streams.len() > 1 {
                                    let cur = streams.iter().position(|s| Some(*s) == au.stream_index).unwrap_or(0);
                                    let mut sel = cur;
                                    egui::ComboBox::from_id_salt(("adj-stream", &a.id)).width(80.0).selected_text(tf!("音声 {}", cur + 1)).show_ui(ui, |ui| {
                                        for k in 0..streams.len() {
                                            ui.selectable_value(&mut sel, k, tf!("音声 {}", k + 1));
                                        }
                                    });
                                    if sel != cur {
                                        au.stream_index = Some(streams[sel]);
                                        changed = true;
                                    }
                                }
                                if changed {
                                    cmds.push((Command::SetAngleAudio { timeline_id: mc_id.clone(), angle_id: a.id.clone(), audio: au }, format!("adj-audio:{}", a.id)));
                                }
                            });
                        }
                    });
                    // ---- 波形 ----
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(200.0), row_h), Sense::drag());
                    let painter = ui.painter_at(r);
                    let pal = Pal::of(ui);
                    painter.rect_filled(r, 3.0, pal.gray(22));
                    let pps = r.width() as f64 / self.window;
                    let t0 = nest - self.window / 2.0;
                    // ドラッグ中もその場で反映される（コマンドを積むので）。画面の x → ネスト時刻 → 素材の時刻（区間ごとの同期位置で）
                    let media_at = |x: f32| {
                        let n = t0 + (x - r.left()) as f64 / pps;
                        n - mc.angle_offset(&a.id, Rational::from_seconds_f64(n, 1000)).as_f64()
                    };
                    // 波形は音声トラックの同期位置で（音声だけずらしていれば、その位置に）
                    let audio_at = |x: f32| {
                        let n = t0 + (x - r.left()) as f64 / pps;
                        let nr = Rational::from_seconds_f64(n, 1000);
                        n - mc.angle_audio_offset_at(&a.id, nr).unwrap_or_else(|| mc.angle_offset(&a.id, nr)).as_f64()
                    };
                    // 音声が複数あるアングル（ボイスとワールドなど）は、音声ごとに段を分けて描く（オフの音声は灰色）
                    let lanes: Vec<(Option<u32>, f64, bool)> = {
                        let v: Vec<_> = mc
                            .angle_audio_tracks(&a.id)
                            .map(|t| {
                                let si = t.clips.iter().find_map(|c| match &c.source {
                                    ClipSource::Media { stream_index, .. } => Some(*stream_index),
                                    _ => None,
                                });
                                (si.flatten(), t.gain_db, !t.muted)
                            })
                            .collect();
                        if v.len() > 1 { v } else { vec![(a.audio.stream_index, a.audio.gain_db, a.audio.enabled)] }
                    };
                    let lane_h = r.height() / lanes.len() as f32;
                    for (k, (si, gain, on)) in lanes.iter().enumerate() {
                        let lr = Rect::from_min_size(pos2(r.left(), r.top() + lane_h * k as f32), vec2(r.width(), lane_h));
                        // 音声のない素材は解析しない（解析すると失敗して、ずっと「解析中」に見えていた）
                        if crate::waves::media_has_no_audio(&doc.editor.project, &a.media_id) {
                            painter.text(lr.center(), egui::Align2::CENTER_CENTER, tr!("音声なし"), FontId::proportional(12.0), pal.text_weak());
                            continue;
                        }
                        match wave_source(&doc.editor.project, &a.media_id, *si).map(|(p, s)| (waves.get(ctx, &p, s), p, s)) {
                            Some((Some(pk), _, _)) => {
                                let col = if *on { angle_color(i) } else { pal.gray(90) };
                                crate::waves::paint(&painter, lr.shrink2(vec2(0.0, if lanes.len() > 1 { 1.5 } else { 3.0 })), &pk, audio_at, 1.0 / pps, 10f32.powf(*gain as f32 / 20.0), col);
                            }
                            Some((None, p, s)) => {
                                let label = if waves.failed(&p, s) {
                                    tr!("音声を読めません").into()
                                } else {
                                    waves.progress(&p, s).map(|s| tf!("波形を解析中... {:.0} 分", s / 60.0)).unwrap_or_else(|| tr!("波形を解析中...").into())
                                };
                                painter.text(lr.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(12.0), pal.text_weak());
                            }
                            None => {}
                        }
                        if lanes.len() > 1 {
                            painter.text(lr.left_top() + vec2(4.0, 1.0), egui::Align2::LEFT_TOP, tf!("音声 {}", k + 1), FontId::proportional(10.0), pal.text_weak());
                            if k > 0 {
                                painter.hline(r.x_range(), lr.top(), Stroke::new(1.0, pal.gray(40)));
                            }
                        }
                    }
                    // 映像の変化（白い縦線。全アングルで同じ位置にそろえば映像が合っている）
                    if let Some(Some(ch)) = vdata.as_ref().map(|d| &d[i]) {
                        let mut x = r.left().floor();
                        while x < r.right() {
                            let m = media_at(x);
                            let v = ch.max_in(m, m + 1.0 / pps);
                            if v > 0.01 {
                                let h = (v * 4.0).min(1.0) * r.height() * 0.9;
                                painter.line_segment([pos2(x + 0.5, r.bottom()), pos2(x + 0.5, r.bottom() - h)], Stroke::new(1.0, pal.veil(170)));
                            }
                            x += 1.0;
                        }
                    }
                    // 収録範囲外（今の区間の同期位置で）
                    let dur = doc.editor.project.media(&a.media_id).and_then(|m| m.info.as_ref()).map(|i| i.duration.as_f64()).unwrap_or(0.0);
                    for (s, e) in [(f64::MIN, off), (off + dur, f64::MAX)] {
                        let x0 = r.left() + ((s - t0) * pps).max(-1.0) as f32;
                        let x1 = r.left() + ((e - t0) * pps).min(r.width() as f64 + 1.0) as f32;
                        if x1 > x0 && x0 < r.right() && x1 > r.left() {
                            painter.rect_filled(Rect::from_min_max(pos2(x0.max(r.left()), r.top()), pos2(x1.min(r.right()), r.bottom())), 0.0, Color32::from_black_alpha(120));
                        }
                    }
                    // 途中からの同期位置の切れ目
                    for rs_at in mc.angle_cuts(&a.id) {
                        let x = r.left() + ((rs_at.as_f64() - t0) * pps) as f32;
                        if x > r.left() && x < r.right() {
                            painter.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0, pal.pick(Color32::from_rgb(240, 200, 80), Color32::from_rgb(200, 130, 0))));
                        }
                    }
                    painter.line_segment([pos2(r.center().x, r.top()), pos2(r.center().x, r.bottom())], Stroke::new(1.5, Color32::from_rgb(255, 70, 70)));
                    if resp.hovered() || resp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    let drag_dx = if resp.dragged() { resp.drag_delta().x } else { 0.0 };
                    if drag_dx != 0.0 {
                        let fine = ui.input(|i| i.modifiers.shift);
                        let d = drag_dx as f64 / pps * if fine { 0.1 } else { 1.0 };
                        cmds.push((offset_cmd(&mc, &a.id, nest_r, off + d), format!("adj-drag:{}", a.id)));
                    }
                    if resp.drag_stopped() {
                        doc.editor.end_merge();
                    }
                });
            }
            ui.separator();
            // ---- タイムラインの音声の扱い ----
            let clips: Vec<(String, MulticamAudioMode)> = doc
                .seq()
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .filter_map(|c| match &c.source {
                    ClipSource::Sequence { timeline_id, audio_mode, .. } if *timeline_id == mc_id => Some((c.id.clone(), audio_mode.clone())),
                    _ => None,
                })
                .collect();
            ui.horizontal(|ui| {
                ui.label(tr!("タイムラインでの音声 (すべてのクリップ)"));
                let cur = clips.first().map(|c| c.1.clone()).unwrap_or_default();
                let mixed_modes = clips.iter().any(|c| c.1 != cur);
                let choices = audio_mode_choices(&doc.editor.project, &mc_id);
                let text = if mixed_modes { tr!("区間ごとに異なる").to_string() } else { audio_mode_label(&doc.editor.project, &mc_id, &cur) };
                let mut sel: Option<MulticamAudioMode> = None;
                egui::ComboBox::from_id_salt(("adj-mode", &mc_id)).width(200.0).selected_text(text).show_ui(ui, |ui| {
                    for (label, m) in &choices {
                        let hint = match m {
                            MulticamAudioMode::Mixed => tr!("「音声」にチェックしたアングルを上の音量で混ぜる"),
                            MulticamAudioMode::FollowVideo => tr!("映っているアングルの音声だけ"),
                            MulticamAudioMode::Angle(_) => tr!("映像のアングルに関係なく、このアングルの音声だけ"),
                            MulticamAudioMode::None => tr!("マルチカメラのクリップからは音を出さない (音声トラックで扱う場合)"),
                        };
                        if ui.selectable_label(!mixed_modes && *m == cur, label).on_hover_text(hint).clicked() {
                            sel = Some(m.clone());
                        }
                    }
                });
                if let Some(m) = sel {
                    for (id, _) in &clips {
                        once.push(Command::SetClipAudioMode { timeline_id: doc.seq_id.clone(), clip_id: id.clone(), audio_mode: m.clone() });
                    }
                }
                ui.separator();
                if ui
                    .button(tr!("音声を通常の音声トラックに展開"))
                    .on_hover_text(tr!("アングルごとの音声を、通常の音声トラックのクリップとして並べる。\nクリップごとの音量・フェード・波形の表示が使える。マルチカメラのクリップの音声は「なし」になる"))
                    .clicked()
                {
                    expand = true;
                }
            });
            ui.label(RichText::new(tr!("区間ごとに変えるには: マルチカメラのアングルを右クリック、または Shift+1〜9 (イン点とアウト点があればその区間だけ。Shift+0 でミックスに戻す)")).small().weak());
        });
        self.open = open;
        if !cmds.is_empty() || !once.is_empty() {
            for (c, key) in cmds {
                if let Err(e) = doc.apply_merged(c, &key) {
                    *msg = Some(e);
                }
            }
            if let Err(e) = doc.apply_batch(once) {
                *msg = Some(e);
            }
        }
        if start_video {
            self.start_video(doc, &mc, nest);
        }
        if let Some(aid) = add_resync {
            *msg = Some(crate::multicam_ui::add_resync(doc, &mc_id, &aid).unwrap_or_else(|e| e));
        }
        if let Some(aid) = time_place {
            *msg = Some(self.place_by_time(doc, &mc_id, &aid).unwrap_or_else(|e| e));
        }
        if expand {
            *msg = Some(match doc.expand_multicam_audio(&mc_id) {
                Ok(n) => tf!("{n} 個の音声クリップに展開しました (アングルごとの音声トラック)"),
                Err(e) => e,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::command::NewAngle;
    use lemonteavideo_core::{ClipSource, TrackKind};
    use std::path::PathBuf;

    /// 「映像で合わせる」のあとでアングルが増えても・1 つもなくなっても落ちず、前の解析の結果は捨てる
    #[test]
    fn angle_count_may_change_after_analysis() {
        let mut d = Doc::new_empty();
        let info = crate::state::roll_tests::info(20);
        let files = ["a", "b", "c"].map(|n| (PathBuf::from(format!("C:/ltv_test/{n}.mp4")), info.clone())).to_vec();
        let ids = d.import_probed(files, crate::state::MatchChoice::Keep).unwrap();
        let angle = |i: usize| NewAngle { media_id: ids[i].clone(), name: None, offset: Rational::ZERO, vr: None };
        let mc = d.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![angle(0), angle(1)], settings: None }).unwrap().created[0].clone();
        d.switch_seq(&mc);
        let names = |d: &Doc| -> Vec<String> { d.editor.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect() };
        let mut ui = AdjustUi { open: true, ..Default::default() };
        let waves = Waves::default();
        let show = |ui: &mut AdjustUi, d: &mut Doc| {
            let ctx = egui::Context::default();
            ctx.run_ui(egui::RawInput::default(), |u| ui.show(u.ctx(), d, &waves, &mut None)).drop_without_applying_deltas();
        };
        let old = names(&d);
        ui.video = Some(VideoJob { mc_id: mc.clone(), angles: old.clone(), center: 1.0, data: Arc::new(Mutex::new(vec![None; old.len()])), left: Arc::default(), cancel: Arc::default() });
        show(&mut ui, &mut d);
        assert!(ui.video.is_some(), "同じ並びなら使い続ける");
        let t = d.apply(Command::AddTrack { timeline_id: mc.clone(), kind: TrackKind::Video, name: "C".into() }).unwrap().created[0].clone();
        d.apply(Command::AddClip { timeline_id: mc.clone(), track_id: t, source: ClipSource::Media { media_id: ids[2].clone(), stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
        assert!(names(&d).len() > old.len());
        show(&mut ui, &mut d);
        assert!(ui.video.is_none());
        let i = d.editor.project.sequences.iter().position(|s| s.id == mc).unwrap();
        d.editor.project.sequences[i].tracks.clear();
        show(&mut ui, &mut d);
    }
}

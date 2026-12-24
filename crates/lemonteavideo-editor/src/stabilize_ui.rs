//! 手ブレ補正（スタビライザー）: インスペクターの「手ブレ補正」と、動きの解析（別スレッド）。
//!
//! 補正の設定はクリップに持つ（`Clip::stabilize`）。動きの解析結果は素材ごとに保存し（`lemonteavideo_media::stabilize`）、
//! 合成（プレビュー・書き出し）で補正を掛ける（`lemonteavideo_render::stabilize`）。元のファイルは変えない。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_ui::theme::Pal;
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Clip, Project, Stabilize};
use lemonteavideo_media::stabilize::Motion;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 補正のなめらかさの範囲（秒）
const SMOOTH_RANGE: std::ops::RangeInclusive<f64> = 0.2..=5.0;

struct Job {
    key: String,
    name: String,
    progress: Arc<Mutex<f64>>,
    cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<Result<Motion, String>>>,
}

/// 実行中の解析
#[derive(Default)]
pub struct Jobs {
    jobs: Vec<Job>,
}

impl Jobs {
    /// 素材 `key` の解析中なら進み具合（0〜1）
    pub fn progress(&self, key: &str) -> Option<f64> {
        self.jobs.iter().find(|j| j.key == key).map(|j| *j.progress.lock().unwrap())
    }

    pub fn busy(&self) -> bool {
        !self.jobs.is_empty()
    }

    fn start(&mut self, t: &Target, project: &Project) {
        if self.progress(&t.key).is_some() {
            return;
        }
        let Some(path) = lemonteavideo_render::media_path(project, &t.media_id, true) else { return };
        let (key, fps, from, to) = (t.key.clone(), t.fps, t.from, t.to);
        let progress = Arc::new(Mutex::new(0.0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c) = (progress.clone(), cancel.clone());
        let k = key.clone();
        let handle = std::thread::spawn(move || {
            lemonteavideo_media::stabilize::analyze(&k, &path, fps, from, to, &c, &mut |v| *p.lock().unwrap() = v).map_err(|e| e.to_string())
        });
        self.jobs.push(Job { key, name: t.name.clone(), progress, cancel, handle: Some(handle) });
    }

    fn cancel(&mut self, key: &str) {
        if let Some(j) = self.jobs.iter().find(|j| j.key == key) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 終わった解析を取り込む。結果を合成に渡し、知らせる文を返す
    pub fn poll(&mut self) -> Option<String> {
        let mut msg = None;
        let mut i = 0;
        while i < self.jobs.len() {
            if self.jobs[i].handle.as_ref().is_some_and(|h| h.is_finished()) {
                let mut j = self.jobs.remove(i);
                let cancelled = j.cancel.load(Ordering::Relaxed);
                match j.handle.take().unwrap().join() {
                    Ok(Ok(m)) => {
                        lemonteavideo_render::stabilize::set_motion(&j.key, m);
                        msg = Some(if cancelled { tf!("手ブレの解析を中止しました: {} (途中まで解析した分は使えます)", j.name) } else { tf!("手ブレの解析が終わりました: {}", j.name) });
                    }
                    Ok(Err(e)) => msg = Some(tf!("手ブレの解析に失敗しました: {} ({e})", j.name)),
                    Err(_) => msg = Some(tf!("手ブレの解析に失敗しました: {}", j.name)),
                }
            } else {
                i += 1;
            }
        }
        msg
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        for j in &self.jobs {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
}

use lemonteavideo_render::stabilize::{Target, coverage, targets};

/// 素材の映像トラック以外の映像トラック（映像が何本もあるファイルの）のクリップか
fn other_stream(p: &lemonteavideo_core::Project, clip: &Clip) -> bool {
    matches!(&clip.source, lemonteavideo_core::ClipSource::Media { media_id, stream_index } if p.media(media_id).is_some_and(|m| m.other_video_stream(*stream_index).is_some()))
}

/// 手ブレ補正を既定の値で付けて、まだなら動きの解析を始める（エフェクトの一覧からドロップしたとき）
pub fn enable(doc: &mut Doc, clip_id: &str) -> Result<String, String> {
    let (ti, ci) = doc.seq().find_clip(clip_id).ok_or(tr!("クリップがありません"))?;
    let clip = doc.seq().tracks[ti].clips[ci].clone();
    let targets = targets(&doc.editor.project, &clip);
    if targets.is_empty() {
        if other_stream(&doc.editor.project, &clip) {
            return Err(tr!("手ブレ補正は、素材の映像トラック以外の映像トラックのクリップには使えません").into());
        }
        return Err(tr!("手ブレ補正は動画のクリップに使えます").into());
    }
    if clip.stabilize.is_some() {
        return Ok(tr!("このクリップには手ブレ補正が付いています").into());
    }
    doc.apply(Command::SetClipStabilize { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), stabilize: Some(Stabilize::default()) })?;
    let mut started = false;
    for t in targets.iter().filter(|t| coverage(t) < 0.95) {
        doc.stab.start(t, &doc.editor.project);
        started = true;
    }
    Ok(if started { tr!("手ブレ補正を付けました。動きの解析を始めます (インスペクターで進み具合と強さを変えられます)").into() } else { tr!("手ブレ補正を付けました").into() })
}

/// インスペクターの「手ブレ補正」（映像のクリップ）
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    let targets = targets(&doc.editor.project, clip);
    if targets.is_empty() {
        // 別の映像トラックのクリップ: 補正しない。付いていれば (素材の映像トラックを選び直したときなど) 知らせて外せるようにする (A103)
        if clip.stabilize.is_some() && other_stream(&doc.editor.project, clip) {
            ui.label(RichText::new(tr!("手ブレ補正")).strong());
            ui.label(RichText::new(tr!("素材の映像トラック以外の映像トラックなので、手ブレ補正は効きません")).small().weak());
            if ui.button(tr!("手ブレ補正を外す")).clicked() {
                return doc.apply(Command::SetClipStabilize { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), stabilize: None }).map(|_| ());
            }
            ui.separator();
        }
        return Ok(());
    }
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    ui.label(RichText::new(tr!("手ブレ補正")).strong());
    let mut on = clip.stabilize.is_some();
    if ui.checkbox(&mut on, tr!("手ブレを補正する")).on_hover_text(tr!("映像の揺れを打ち消します (元のファイルは変えません)\n最初に動きの解析が必要です。端が見えないように少し拡大します")).changed() {
        let st = on.then(Stabilize::default);
        r = doc.apply(Command::SetClipStabilize { timeline_id: sid.clone(), clip_id: clip.id.clone(), stabilize: st }).map(|_| ());
        if on {
            for t in targets.iter().filter(|t| coverage(t) < 0.95) {
                doc.stab.start(t, &doc.editor.project);
            }
        }
    }
    let Some(mut st) = clip.stabilize.filter(|_| on) else {
        ui.separator();
        return r;
    };
    // 解析の状態
    for t in &targets {
        ui.horizontal(|ui| {
            if let Some(p) = doc.stab.progress(&t.key) {
                ui.add(egui::ProgressBar::new(p as f32).desired_width(150.0).text(tf!("解析中 {:.0}%", p * 100.0)));
                if ui.small_button(tr!("中止")).clicked() {
                    doc.stab.cancel(&t.key);
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            } else if coverage(t) < 0.95 {
                ui.label(RichText::new(tr!("動きの解析がまだです")).color(Pal::of(ui).warn()));
                if ui.small_button(tr!("解析する")).clicked() {
                    doc.stab.start(t, &doc.editor.project);
                }
            } else {
                ui.label(RichText::new(tr!("解析済み")).weak());
            }
            if targets.len() > 1 {
                ui.label(RichText::new(&t.name).small().weak());
            }
        });
    }
    let mut changed = false;
    // 編集拡張: 強さにキーフレームがあれば再生位置の値を出し、変えるとその時刻にキーフレームを置く
    use lemonteavideo_core::keyframe::Param as KP;
    let now = crate::keyframe_ui::local_now(doc, clip);
    let animated = clip.is_animated(KP::StabStrength);
    let shown = clip.stabilize_at(now).map_or(st.strength, |s| s.strength);
    let mut strength = shown;
    let mut kcmd = None;
    let d: &Doc = doc;
    egui::Grid::new("stabilize").num_columns(2).show(ui, |ui| {
        ui.label(tr!("強さ")).on_hover_text(tr!("揺れを打ち消す割合です。100% で解析した揺れをすべて打ち消し、0% で手持ちのまま\n(解析の結果と拡大はそのまま。キーフレームで、手持ち → 固定のように途中で変えられます)"));
        ui.horizontal(|ui| {
            ui.add(crate::edit_widgets::slider(&mut strength, 0.0..=100.0).step_by(1.0).suffix(" %"));
            kcmd = crate::keyframe_ui::key_button(ui, d, clip, KP::StabStrength);
        });
        ui.end_row();
        ui.label(tr!("なめらかさ"));
        changed |= ui
            .add(crate::edit_widgets::slider(&mut st.smooth_secs, SMOOTH_RANGE).step_by(0.1).suffix(tr!(" 秒")))
            .on_hover_text(tr!("大きいほど、ゆっくりした揺れまで抑えます (歩きながらの撮影など)\n小さいと細かい揺れだけを抑え、カメラの動きは残します"))
            .changed();
        ui.end_row();
        ui.label(tr!("拡大"));
        ui.horizontal(|ui| {
            let mut auto = st.zoom.is_none();
            if ui.checkbox(&mut auto, tr!("自動")).on_hover_text(tr!("補正で画面の端が見えないように、必要なだけ拡大します")).changed() {
                st.zoom = if auto { None } else { Some(1.1) };
                changed = true;
            }
            if let Some(z) = st.zoom.as_mut() {
                let mut pct = *z * 100.0;
                if ui.add(crate::edit_widgets::value(&mut pct, 100.0..=150.0).speed(0.2).suffix(" %")).changed() {
                    *z = pct / 100.0;
                    changed = true;
                }
            }
        });
        ui.end_row();
    });
    if let Some(c) = kcmd {
        r = r.and(doc.apply(c).map(|_| ()));
    }
    if strength != shown {
        if animated {
            let at = crate::keyframe_ui::key_time(doc, clip);
            let values = vec![(KP::StabStrength, KP::StabStrength.limit(strength))];
            r = r.and(doc.apply_merged(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip.id.clone(), at, values }, &format!("kfs:{}", clip.id)).map(|_| ()));
        } else {
            st.strength = strength;
            changed = true;
        }
    }
    if changed {
        r = r.and(doc.apply_merged(Command::SetClipStabilize { timeline_id: sid, clip_id: clip.id.clone(), stabilize: Some(st) }, &format!("stab:{}", clip.id)).map(|_| ()));
    }
    ui.label(RichText::new(tr!("解析はプロキシがあればプロキシで行います。解析の結果はこの PC に保存され、ほかのクリップでも使われます")).small().weak());
    ui.separator();
    r
}

/// 自己テスト用: クリップの素材をその場で解析し、補正の前後の揺れ（フレーム間の動きの平均、幅に対する割合）を返す
pub fn autotest_analyze(project: &Project, clip: &Clip) -> String {
    let mut out = Vec::new();
    for t in targets(project, clip) {
        let Some(path) = lemonteavideo_render::media_path(project, &t.media_id, true) else { continue };
        let t0 = std::time::Instant::now();
        let m = match lemonteavideo_media::stabilize::analyze(&t.key, &path, t.fps, t.from, t.to, &AtomicBool::new(false), &mut |_| {}) {
            Ok(m) => m,
            Err(e) => {
                out.push(format!("{}: 失敗 {e}", t.name));
                continue;
            }
        };
        let secs = t0.elapsed().as_secs_f64();
        let st = clip.stabilize.unwrap_or_default();
        let corr = lemonteavideo_media::stabilize::corrections(&m, st.smooth_secs);
        // 補正前: フレーム間の動き。補正後: (軌跡 + 補正) のフレーム間の変化
        let (mut before, mut after, mut n) = (0.0f64, 0.0f64, 0usize);
        let mut acc = [0.0f64; 2];
        let mut prev: Option<[f64; 2]> = None;
        for (i, f) in m.frames.iter().enumerate() {
            let Some(f) = f else {
                prev = None;
                continue;
            };
            acc[0] += f[0] as f64;
            acc[1] += f[1] as f64;
            let pos = [acc[0] + corr[i][0] as f64, acc[1] + corr[i][1] as f64];
            if let Some(p) = prev {
                before += (f[0] as f64).hypot(f[1] as f64);
                after += (pos[0] - p[0]).hypot(pos[1] - p[1]);
                n += 1;
            }
            prev = Some(pos);
        }
        let n = n.max(1) as f64;
        // 補正前の軸ごとの揺れ（書き出した動画を解析して、補正の効き目を確かめるのにも使う）
        let ax: Vec<f64> = (0..3).map(|k| m.frames.iter().flatten().map(|f| (f[k] as f64).abs()).sum::<f64>() / n).collect();
        out.push(format!("{}: 軸ごとの揺れ 横 {:.4} 縦 {:.4} 回転 {:.5}", t.name, ax[0], ax[1], ax[2]));
        let zooms = lemonteavideo_media::stabilize::auto_zooms(&m, &corr, 16.0 / 9.0);
        let zoom = lemonteavideo_media::stabilize::zoom_at(&zooms, ((t.from + t.to) / 2.0 * m.fps).round() as usize);
        out.push(format!(
            "{}: 解析 {} フレーム {:.1} 秒 / 揺れ 補正前 {:.4} → 補正後 {:.4} (幅に対する割合) / 自動の拡大 {:.0}%",
            t.name,
            m.frames.iter().filter(|f| f.is_some()).count(),
            secs,
            before / n,
            after / n,
            zoom * 100.0
        ));
        lemonteavideo_render::stabilize::set_motion(&t.key, m);
    }
    out.join(" / ")
}

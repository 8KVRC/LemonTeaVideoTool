//! VR の切り出し: VR の映像（180 度・360 度）を、普通のカメラで撮ったような画面にする（クリップの `vr`）。
//!
//! - インスペクターの「VR の切り出し」（`section`）と、プレビューのドラッグ・ホイール（`overlay`）で、向きと画角を決める
//! - 見回している向きのまま、タイムラインの VR のクリップをまとめて切り出す画面（`Cut`）
//! - 1 本の録画から、向きの違う何台ものカメラのマルチカメラを作る画面（`Cameras`）
//!
//! 切り出した画面は平らなので、付けたタイムラインは「普通の動画」にする（VR のメタデータを付けて書き出さない）。

use crate::keyframe_ui::{key_button, key_time, local_now};
use crate::state::Doc;
use eframe::egui::{self, Rect, RichText, Sense};
use lemonteavideo_core::command::{Command, LayoutAdjust, NewAngle};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::vr::{Eyes, Vr, VrView};
use lemonteavideo_core::{Clip, ClipSource, Project, Rational, Sequence, SequenceSettings, TrackKind};
use lemonteavideo_ui::look;

/// 素材・グループの映像の種類（素材の印か、グループの設定。VR でなければ None）
fn marked(p: &Project, s: &ClipSource) -> Option<Vr> {
    match s {
        ClipSource::Text { .. } | ClipSource::Animation { .. } => None,
        s => Some(p.content_vr(s)).filter(|v| v.is_vr()),
    }
}

fn media_kind(p: &Project, id: &str) -> Option<Vr> {
    Some(p.media(id)?.vr_kind()).filter(|v| v.is_vr())
}

/// クリップの映像の種類の見当: 印 → 同じ素材・グループを切り出しているほかのクリップ → タイムラインの設定
fn guess(p: &Project, s: &Sequence, c: &Clip) -> Option<Vr> {
    let same = |o: &Clip| match (&o.source, &c.source) {
        (ClipSource::Media { media_id: a, .. }, ClipSource::Media { media_id: b, .. }) => a == b,
        (ClipSource::Sequence { timeline_id: a, .. }, ClipSource::Sequence { timeline_id: b, .. }) => a == b,
        _ => false,
    };
    let others = || p.sequences.iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips).filter(|o| same(o)).find_map(|o| o.vr.map(|v| v.kind));
    marked(p, &c.source).or_else(others).or(Some(s.settings.vr).filter(|v| v.is_vr()))
}

/// VR の映像を切り出せるクリップか（映像のトラックの、文字でもアニメーションでもないもの）
fn usable(s: &Sequence, ti: usize, c: &Clip) -> bool {
    s.tracks[ti].kind == TrackKind::Video && !matches!(c.source, ClipSource::Text { .. } | ClipSource::Animation { .. })
}

/// クリップに切り出しを付けるコマンド。タイムラインが VR なら、普通の動画にする
fn put(doc: &Doc, clips: &[(String, VrView)]) -> Vec<Command> {
    let sid = doc.seq_id.clone();
    let mut v: Vec<Command> = clips.iter().map(|(id, v)| Command::SetClipVr { timeline_id: sid.clone(), clip_id: id.clone(), vr: Some(*v) }).collect();
    let st = &doc.seq().settings;
    if st.vr.is_vr() {
        v.push(Command::SetTimelineSettings { timeline_id: sid, settings: SequenceSettings { vr: Vr::Flat, ..st.clone() }, adjust: None });
    }
    v
}

/// クリップに VR の切り出しを付ける（エフェクトの一覧からドラッグしたとき）。知らせる文を返す
pub fn enable(doc: &mut Doc, clip_id: &str) -> Result<String, String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    let clip = doc.seq().tracks[ti].clips[ci].clone();
    if clip.reframed() {
        return Ok(tr!("このクリップにはもう VR の切り出しが付いています (インスペクターで調整できます)").into());
    }
    let kind = guess(&doc.editor.project, doc.seq(), &clip);
    let flat = doc.seq().settings.vr.is_vr();
    doc.apply_batch(put(doc, &[(clip.id, VrView::front(kind.unwrap_or(Vr::Full)))]))?;
    let mut text = match kind {
        Some(k) => tf!("{} の映像から切り出しました。プレビューのドラッグで向き、ホイールで画角を変えられます", k.label()),
        None => tr!("360 度の映像として切り出しました。違うときは、インスペクターの「VR の切り出し」で種類を選んでください").to_string(),
    };
    if flat {
        text += tr!("。タイムラインは普通の動画にしました");
    }
    Ok(text)
}

/// プレビューのドラッグで向きを変えるか（インスペクターのチェック。アプリを閉じるまで覚える）
fn drag_id() -> egui::Id {
    egui::Id::unique("vr-drag-on")
}

pub fn drag_on(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(drag_id())).unwrap_or(true)
}

/// 種類を選ぶプルダウン（平らは入れない）
fn kind_combo(ui: &mut egui::Ui, id: &str, kind: &mut Vr) {
    egui::ComboBox::from_id_salt(id).width(150.0).selected_text(kind.label()).show_ui(ui, |ui| {
        for k in Vr::ALL.into_iter().filter(|k| k.is_vr()) {
            ui.selectable_value(kind, k, k.label());
        }
    });
}

fn eye_row(ui: &mut egui::Ui, right: &mut bool) {
    ui.selectable_value(right, false, tr!("左目"));
    ui.selectable_value(right, true, tr!("右目"));
}

/// インスペクターの「VR の切り出し」。VR と関わりのないクリップには出さない
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    let known = guess(&doc.editor.project, doc.seq(), clip);
    if matches!(clip.source, ClipSource::Text { .. } | ClipSource::Animation { .. }) || (!clip.reframed() && known.is_none()) {
        return Ok(());
    }
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    ui.label(RichText::new(tr!("VR の切り出し")).strong());
    let mut on = clip.reframed();
    let tip = tr!("VR の映像 (180 度・360 度) の一部を、普通のカメラで撮ったような画面にします。切り出した画面はタイムラインと同じ大きさになり、位置・大きさ・エフェクト・色補正は、その画面に掛かります");
    if ui.checkbox(&mut on, tr!("普通の画面に切り出す")).on_hover_text(tip).changed() {
        let cmds = if on { put(doc, &[(clip.id.clone(), VrView::front(known.unwrap_or(Vr::Full)))]) } else { vec![Command::SetClipVr { timeline_id: sid.clone(), clip_id: clip.id.clone(), vr: None }] };
        r = doc.apply_batch(cmds).map(|_| ());
    }
    let Some(before) = clip.vr.filter(|v| on && v.kind.is_vr()) else {
        ui.separator();
        return r;
    };
    // 編集拡張: キーフレームのある値は再生位置の値を出し、変えるとその時刻にキーフレームを置く
    let shown = clip.vr_at(local_now(doc, clip)).unwrap_or(before);
    let mut v = shown;
    let mut kcmds: Vec<Command> = Vec::new();
    let d: &Doc = doc;
    egui::Grid::new(("vr-view", &clip.id)).num_columns(2).show(ui, |ui| {
        ui.label(tr!("映像の種類")).on_hover_text(tr!("映像に何度分の景色が、どの並びで入っているか。VR のメタデータがある動画では自動で選ばれます"));
        kind_combo(ui, "vr-kind", &mut v.kind);
        ui.end_row();
        if v.kind.eyes() != Eyes::One {
            ui.label(tr!("使う目"));
            ui.horizontal(|ui| eye_row(ui, &mut v.right_eye));
            ui.end_row();
        }
        let mut row = |ui: &mut egui::Ui, p: Param, name: &str, tip: &str, x: &mut f64| {
            ui.label(name).on_hover_text(tip);
            ui.horizontal(|ui| {
                kcmds.extend(key_button(ui, d, clip, p));
                let (lo, hi) = p.range();
                ui.add(crate::edit_widgets::value(x, lo..=hi).speed(0.3).max_decimals(1).suffix(" °"));
            });
            ui.end_row();
        };
        row(ui, Param::VrYaw, tr!("向き (左右)"), tr!("右が正。360 度の映像では、180° が真後ろ"), &mut v.yaw);
        row(ui, Param::VrPitch, tr!("向き (上下)"), tr!("上が正。90° が真上"), &mut v.pitch);
        row(ui, Param::VrRoll, tr!("傾き"), tr!("画面を時計回りに傾けます。録画が傾いているときの水平を直すのにも使えます"), &mut v.roll);
        row(ui, Param::VrFov, tr!("画角"), tr!("画面の長い方の辺に入る広さ。小さいほど寄り、大きいほど広く写ります (大きいと端が引き伸ばされます)"), &mut v.fov);
    });
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(tr!("正面に戻す")).on_hover_text(tr!("向きと傾きを 0°、画角を 90° にします")).clicked() {
            (v.yaw, v.pitch, v.roll, v.fov) = (0.0, 0.0, 0.0, 90.0);
        }
        let mut drag = drag_on(ui.ctx());
        if ui.checkbox(&mut drag, tr!("プレビューのドラッグで向きを変える")).on_hover_text(tr!("オンの間は、プレビューのドラッグで向き、ホイールで画角が変わります。オフにすると、ドラッグで位置と大きさを変えられます")).changed() {
            ui.ctx().data_mut(|d| d.insert_temp(drag_id(), drag));
        }
    });
    if clip.stabilize.is_some() {
        ui.label(RichText::new(tr!("手ブレ補正は、VR から切り出した画面には掛かりません")).small().weak());
    }
    for c in kcmds {
        r = r.and(doc.apply(c).map(|_| ()));
    }
    if (v.kind, v.right_eye) != (before.kind, before.right_eye) {
        let mut cmds = vec![Command::SetClipVr { timeline_id: sid.clone(), clip_id: clip.id.clone(), vr: Some(VrView { kind: v.kind, right_eye: v.right_eye, ..before }) }];
        // 種類は素材ごとのもの（素材の種類が分かっていれば、合成はそちらを使う）
        if let (ClipSource::Media { media_id, .. }, true) = (&clip.source, v.kind != before.kind) {
            cmds.push(Command::SetMediaVr { media_id: media_id.clone(), vr: Some(v.kind) });
        }
        r = r.and(doc.apply_batch(cmds).map(|_| ()));
    }
    if let Some(c) = values_cmd(&sid, clip, key_time(doc, clip), &shown, &v) {
        r = r.and(doc.apply_merged(c, &format!("vr:{}", clip.id)).map(|_| ()));
    }
    ui.separator();
    r
}

/// 向き・傾き・画角を `old` から `new` にするコマンド（変えた値だけ。キーフレームのある値は、時刻 `at` のキーフレームに）
pub fn values_cmd(seq: &str, clip: &Clip, at: Rational, old: &VrView, new: &VrView) -> Option<Command> {
    let round = |v: f64| (v * 100.0).round() / 100.0;
    let values: Vec<(Param, f64)> = Param::VR.into_iter().filter(|p| p.vr_value(old) != p.vr_value(new)).map(|p| (p, p.limit(round(p.vr_value(new))))).collect();
    (!values.is_empty()).then(|| Command::SetClipValues { timeline_id: seq.into(), clip_id: clip.id.clone(), at, values })
}

/// 画面 `rect` の上のドラッグとホイールで、`v` の向きと画角を動かす。`focal` は画面の中心から見る人までの距離 (画面の点)。
/// 動かしたら新しい値。動かしている間と、そのあと少しの間は、向きと画角を出す
pub fn steer(ui: &egui::Ui, resp: &egui::Response, rect: Rect, v: &VrView, focal: f32) -> Option<VrView> {
    let drag = if resp.dragged() { resp.drag_delta() } else { egui::Vec2::ZERO };
    if resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    let (wheel, zoom, now) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.time));
    let (wheel, zoom) = if resp.contains_pointer() { (wheel, zoom) } else { (0.0, 1.0) };
    let moved = drag != egui::Vec2::ZERO || wheel != 0.0 || zoom != 1.0;
    let at = resp.id.with("moved");
    if moved {
        ui.ctx().data_mut(|d| d.insert_temp(at, now));
    }
    let mut new = if moved { look::moved(v, drag, wheel, zoom, focal) } else { *v };
    new.fov = new.fov.clamp(VrView::FOV.0, VrView::FOV.1);
    let since = now - ui.ctx().data(|d| d.get_temp::<f64>(at)).unwrap_or(f64::MIN);
    if since < 1.5 {
        look::note(&ui.painter_at(rect), rect, &new);
        ui.ctx().request_repaint_after_secs((1.5 - since) as f32);
    }
    moved.then_some(new)
}

/// 再生位置にある、選んだクリップのうち、切り出しの付いたもの
fn target(doc: &Doc) -> Option<Clip> {
    let at = Rational::from_seconds_on_grid(doc.position(), doc.fps());
    let tracks = doc.seq().tracks.iter().rev().filter(|t| t.kind == TrackKind::Video);
    tracks.flat_map(|t| &t.clips).find(|c| c.reframed() && doc.selected.contains(&c.id) && c.start <= at && at < c.end()).cloned()
}

/// プレビュー（`pic` に表示中）のドラッグとホイールで、選んだクリップの向きと画角を変える。その操作を受け取ったら true
/// （位置・大きさの枠は出さない）
pub fn overlay(ui: &mut egui::Ui, pic: Rect, doc: &mut Doc, msg: &mut Option<String>) -> bool {
    // VR のタイムラインでは切り出さない（正面と水平を直すだけ。インスペクターで）
    if !drag_on(ui.ctx()) || doc.seq().settings.vr.is_vr() {
        return false;
    }
    let Some(clip) = target(doc) else { return false };
    let local = clip.local_time(Rational::from_seconds_on_grid(doc.position(), doc.fps())).as_f64();
    let Some(v) = clip.vr_at(local) else { return false };
    let st = &doc.seq().settings;
    // 切り出した画面の 1 画素が、プレビューで何点になるか
    let k = pic.width() as f64 / st.width.max(1) as f64 * clip.transform_at(local).map_or(1.0, |t| t.scale);
    let focal = (v.focal(st.width as f64, st.height as f64) * k) as f32;
    let resp = ui.interact(pic, egui::Id::unique("vr-steer"), Sense::click_and_drag());
    if let Some(new) = steer(ui, &resp, pic, &v, focal.max(1.0)) {
        let at = key_time(doc, &clip);
        if let Some(c) = values_cmd(&doc.seq_id.clone(), &clip, at, &v, &new) {
            if let Err(e) = doc.apply_merged(c, &format!("vrd:{}", clip.id)) {
                *msg = Some(e);
            }
        }
    }
    if resp.drag_stopped() {
        doc.editor.end_merge();
    }
    true
}

/// 切り出す画面の大きさを選ぶ行
fn size_row(ui: &mut egui::Ui, size: &mut (u32, u32), keep: Option<(u32, u32)>) {
    ui.horizontal_wrapped(|ui| {
        for s in [(1920, 1080), (3840, 2160)] {
            ui.selectable_value(size, s, crate::labels::resolution_label(s.0, s.1));
        }
        if let Some(k) = keep.filter(|k| ![(1920, 1080), (3840, 2160)].contains(k)) {
            ui.selectable_value(size, k, tf!("今のまま ({}x{})", k.0, k.1));
        }
    });
    let note = tr!("8K の 360 度の録画から画角 90° で切り出すと、細かさは 2K ほどです。画角が広いほど、4K の細かさに近づきます");
    ui.label(RichText::new(note).small().weak());
}

fn buttons(ui: &mut egui::Ui, ok: &str, enabled: bool) -> Option<bool> {
    let mut out = None;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(enabled, lemonteavideo_ui::theme::primary_button(ui, ok).min_size(egui::vec2(120.0, 30.0))).clicked() {
            out = Some(true);
        }
        if ui.add(egui::Button::new(tr!("キャンセル")).min_size(egui::vec2(100.0, 30.0))).clicked() {
            out = Some(false);
        }
    });
    out
}

/// 見回している向きで、タイムラインの VR のクリップをまとめて普通の画面に切り出す確認
pub struct Cut {
    view: VrView,
    size: (u32, u32),
    clips: Vec<String>,
}

impl Cut {
    pub fn new(doc: &Doc, l: &look::Look) -> Cut {
        let s = doc.seq();
        let view = VrView { right_eye: l.eye == look::Eye::Right, yaw: l.yaw as f64, pitch: l.pitch as f64, fov: l.fov as f64, ..VrView::front(s.settings.vr) };
        // 空間に浮かべた平らな絵（普通の動画・画像）は切り出さない
        let p = &doc.editor.project;
        let clips = (0..s.tracks.len()).flat_map(|ti| s.tracks[ti].clips.iter().filter(move |c| c.vr.is_none() && usable(s, ti, c) && !p.floats(s, c))).map(|c| c.id.clone()).collect();
        Cut { view, size: (s.settings.width.min(3840), s.settings.height.min(2160)), clips }
    }

    /// 画面を描く。閉じるなら true
    pub fn ui(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) -> bool {
        let st = doc.seq().settings.clone();
        let mut done = None;
        let modal = egui::Modal::new(egui::Id::unique("vr-cut")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading(tr!("この向きで普通の画面に切り出す"));
            ui.add_space(4.0);
            let v = &self.view;
            ui.label(tf!("左右 {:.0}°・上下 {:.0}°・画角 {:.0}° で、このタイムラインの VR のクリップ {} 個を切り出します。向きと画角は、あとからクリップごとに変えられます。", v.yaw, v.pitch, v.fov, self.clips.len()));
            ui.add_space(8.0);
            ui.label(RichText::new(tr!("タイムラインの解像度")).strong());
            size_row(ui, &mut self.size, Some((st.width, st.height)));
            done = buttons(ui, tr!("切り出す"), !self.clips.is_empty());
        });
        if modal.should_close() {
            done = done.or(Some(false));
        }
        if done == Some(true) {
            *msg = self.apply(doc).unwrap_or_else(|e| e);
        }
        done.is_some()
    }

    pub fn apply(&self, doc: &mut Doc) -> Result<String, String> {
        let clips: Vec<(String, VrView)> = self.clips.iter().map(|id| (id.clone(), self.view)).collect();
        let mut cmds = put(doc, &clips);
        // 解像度は、普通の動画にするのと一緒に変える（文字などの大きさも合わせる）
        if let Some(Command::SetTimelineSettings { settings, adjust, .. }) = cmds.last_mut() {
            (settings.width, settings.height) = self.size;
            *adjust = Some(LayoutAdjust::Fit);
        }
        doc.apply_batch(cmds)?;
        doc.select_clips(self.clips.iter().take(1).cloned().collect());
        Ok(tf!("VR のクリップ {} 個を普通の画面に切り出しました。クリップを選んでプレビューをドラッグすると向き、ホイールで画角を変えられます", self.clips.len()))
    }
}

/// 1 本の録画を分けるカメラ: (名前, 向き (左右), 画角, はじめから選ぶか)
type Cam = (&'static str, f64, f64, bool);
const FULL: [Cam; 6] = [(nt!("正面"), 0.0, 90.0, true), (nt!("右"), 90.0, 90.0, true), (nt!("後ろ"), 180.0, 90.0, true), (nt!("左"), -90.0, 90.0, true), (nt!("寄り"), 0.0, 50.0, false), (nt!("引き"), 0.0, 120.0, false)];
/// 180 度は前だけなので、寄りと、少し横を向いたもの
const HALF: [Cam; 5] = [(nt!("正面"), 0.0, 90.0, true), (nt!("寄り"), 0.0, 50.0, true), (nt!("左"), -40.0, 75.0, true), (nt!("右"), 40.0, 75.0, true), (nt!("引き"), 0.0, 120.0, false)];

fn cams(kind: Vr) -> &'static [Cam] {
    if kind.half() { &HALF } else { &FULL }
}

/// VR の録画 1 本から、向きの違う何台ものカメラのマルチカメラを作る画面
pub struct Cameras {
    media_id: String,
    name: String,
    kind: Vr,
    right_eye: bool,
    on: Vec<bool>,
    size: (u32, u32),
}

impl Cameras {
    pub fn new(doc: &Doc, media_id: &str) -> Option<Cameras> {
        let m = doc.editor.project.media(media_id)?;
        let video = m.info.as_ref()?.video.as_ref()?;
        let name = std::path::Path::new(&m.path).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let kind = media_kind(&doc.editor.project, media_id).or(Some(doc.seq().settings.vr).filter(|v| v.is_vr())).unwrap_or(Vr::Full);
        let size = if video.width >= 5760 { (3840, 2160) } else { (1920, 1080) };
        Some(Cameras { media_id: media_id.into(), name, kind, right_eye: false, on: cams(kind).iter().map(|c| c.3).collect(), size })
    }

    pub fn ui(&mut self, ctx: &egui::Context, doc: &mut Doc, msg: &mut String) -> bool {
        let mut done = None;
        let modal = egui::Modal::new(egui::Id::unique("vr-cameras")).show(ctx, |ui| {
            ui.set_width(540.0);
            ui.heading(tr!("VR の録画からマルチカメラを作る"));
            ui.add_space(4.0);
            ui.label(tf!("「{}」の 1 本の録画を、向きの違う何台ものカメラとして使います。マルチカメラの編集と同じように切り替えられ、向きと画角は、あとからマルチカメラの画面のドラッグとホイールで変えられます。", self.name));
            ui.add_space(8.0);
            egui::Grid::new("vr-cameras").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                ui.label(tr!("映像の種類"));
                let before = self.kind;
                kind_combo(ui, "vr-cameras-kind", &mut self.kind);
                if before.half() != self.kind.half() {
                    self.on = cams(self.kind).iter().map(|c| c.3).collect();
                }
                ui.end_row();
                if self.kind.eyes() != Eyes::One {
                    ui.label(tr!("使う目"));
                    ui.horizontal(|ui| eye_row(ui, &mut self.right_eye));
                    ui.end_row();
                }
                ui.label(tr!("カメラ"));
                ui.horizontal_wrapped(|ui| {
                    for (c, on) in cams(self.kind).iter().zip(&mut self.on) {
                        ui.checkbox(on, lemonteavideo_i18n::tr(c.0)).on_hover_text(tf!("左右 {:.0}°・画角 {:.0}°", c.1, c.2));
                    }
                });
                ui.end_row();
                ui.label(tr!("解像度"));
                ui.vertical(|ui| size_row(ui, &mut self.size, None));
                ui.end_row();
            });
            done = buttons(ui, tr!("作る"), self.on.iter().filter(|o| **o).count() >= 2);
        });
        if modal.should_close() {
            done = done.or(Some(false));
        }
        if done == Some(true) {
            *msg = self.make(doc).unwrap_or_else(|e| tf!("作成できません: {e}"));
        }
        done.is_some()
    }

    /// マルチカメラのグループと、それを置いたタイムラインを作って開く
    pub fn make(&self, doc: &mut Doc) -> Result<String, String> {
        let video = doc.editor.project.media(&self.media_id).and_then(|m| m.info.as_ref()?.video.clone()).ok_or_else(|| tr!("映像のない素材です").to_string())?;
        let settings = SequenceSettings { width: self.size.0, height: self.size.1, vr: Vr::Flat, ..lemonteavideo_media::builder::settings_for(&video) };
        let angles: Vec<NewAngle> = cams(self.kind)
            .iter()
            .zip(&self.on)
            .filter(|(_, on)| **on)
            .map(|(c, _)| NewAngle {
                media_id: self.media_id.clone(),
                name: Some(lemonteavideo_i18n::tr(c.0).to_string()),
                offset: Rational::ZERO,
                vr: Some(VrView { right_eye: self.right_eye, yaw: c.1, fov: c.2, ..VrView::front(self.kind) }),
            })
            .collect();
        let (n, name) = (angles.len(), &self.name);
        let mc = doc.apply_merged(Command::CreateMulticam { name: self.name.clone(), angles, settings: Some(settings) }, "vr-cameras")?.created[0].clone();
        let tl = doc.apply_merged(Command::CreateMulticamTimeline { name: tf!("{name} 編集"), multicam_id: mc, audio_mode: Default::default() }, "vr-cameras")?.created[0].clone();
        doc.editor.end_merge();
        doc.switch_seq(&tl);
        doc.seek(0.0);
        doc.zoom_to_fit(1200.0);
        Ok(tf!("{n} 台のカメラのマルチカメラを作りました。マルチカメラの画面で、クリックで切り替え、ドラッグで向き、ホイールで画角を変えられます"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::MediaInfo;

    /// VR の録画 1 本を、VR のタイムラインに置いたもの。`mark`: 素材に印があるか
    fn doc(mark: bool) -> (Doc, String, String) {
        let vr = if mark { Vr::HalfLeftRight } else { Vr::Flat };
        let info: MediaInfo = serde_json::from_value(serde_json::json!({
            "duration": Rational::integer(60),
            "video": {"stream_index": 0, "codec": "hevc", "width": 7680, "height": 4320, "frame_rate": Rational::integer(60), "vr": vr}
        }))
        .unwrap();
        let mut d = Doc::new_empty();
        let settings = SequenceSettings { width: 7680, height: 4320, vr: Vr::HalfLeftRight, ..d.seq().settings.clone() };
        let sid = d.seq_id.clone();
        d.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings, adjust: None }).unwrap();
        let m = d.apply(Command::AddMedia { path: "live.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let v = d.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
        let c = d.apply(Command::AddClip { timeline_id: sid, track_id: v, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        (d, m, c)
    }

    fn clip(d: &Doc, id: &str) -> Clip {
        let (t, c) = d.seq().find_clip(id).unwrap();
        d.seq().tracks[t].clips[c].clone()
    }

    #[test]
    fn effect_picks_the_kind_and_flattens_the_timeline() {
        // 印のある素材・VR のタイムラインに置いた印のない素材 (録画したまま) のどちらでも、種類が決まる
        for mark in [true, false] {
            let (mut d, _, c) = doc(mark);
            enable(&mut d, &c).unwrap();
            assert_eq!(clip(&d, &c).vr, Some(VrView::front(Vr::HalfLeftRight)));
            assert_eq!(d.seq().settings.vr, Vr::Flat);
            // 1 回で元に戻る。2 回目は何も変えない
            assert!(enable(&mut d, &c).is_ok());
            d.undo();
            assert!(clip(&d, &c).vr.is_none() && d.seq().settings.vr == Vr::HalfLeftRight);
        }
    }

    #[test]
    fn cut_uses_the_direction_being_looked_at() {
        let (mut d, _, c) = doc(true);
        let mut cut = Cut::new(&d, &look::Look::from_arg("30,-10,70,right"));
        assert_eq!((cut.size, cut.clips.len()), ((3840, 2160), 1));
        cut.size = (1920, 1080);
        cut.apply(&mut d).unwrap();
        let v = clip(&d, &c).vr.unwrap();
        assert_eq!((v.kind, v.right_eye, v.yaw, v.pitch, v.fov), (Vr::HalfLeftRight, true, 30.0, -10.0, 70.0));
        let s = &d.seq().settings;
        assert_eq!((s.width, s.height, s.vr), (1920, 1080, Vr::Flat));
        // 切り出した画面は画面いっぱい
        assert_eq!(crate::transform_ui::source_size(&d.editor.project, &clip(&d, &c), Rational::ONE), Some((1920.0, 1080.0)));
        assert!(clip(&d, &c).transform.is_none_or(|t| (t.x, t.y, t.scale) == (0.0, 0.0, 1.0)));
        d.undo();
        assert_eq!((d.seq().settings.width, d.seq().settings.vr), (7680, Vr::HalfLeftRight));
    }

    #[test]
    fn cameras_from_one_recording() {
        let (mut d, m, _) = doc(true);
        let old = d.seq_id.clone();
        let mut cams = Cameras::new(&d, &m).unwrap();
        assert_eq!((cams.kind, cams.size, cams.on.as_slice()), (Vr::HalfLeftRight, (3840, 2160), &[true, true, true, true, false][..]));
        cams.right_eye = true;
        cams.make(&mut d).unwrap();
        // 新しいタイムラインが開き、4 つのアングルが同じ録画の違う向き
        assert_ne!(d.seq_id, old);
        assert_eq!((d.seq().settings.width, d.seq().settings.vr), (3840, Vr::Flat));
        let g = d.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Multicam).unwrap();
        let v: Vec<_> = g.angles().iter().map(|a| g.track(&a.id).unwrap().clips[0].vr.unwrap()).map(|v| (v.yaw, v.fov, v.right_eye)).collect();
        assert_eq!(v, [(0.0, 90.0, true), (0.0, 50.0, true), (-40.0, 75.0, true), (40.0, 75.0, true)]);
        // 1 回で元に戻る
        d.undo();
        assert!(d.editor.project.sequences.iter().all(|s| s.kind != lemonteavideo_core::SequenceKind::Multicam));
    }

    #[test]
    fn values_go_to_keyframes_only_where_they_exist() {
        let (mut d, _, c) = doc(true);
        enable(&mut d, &c).unwrap();
        let old = clip(&d, &c).vr.unwrap();
        assert!(values_cmd("s", &clip(&d, &c), Rational::ONE, &old, &old).is_none());
        let new = VrView { yaw: 12.3456, pitch: 95.0, ..old };
        let Some(Command::SetClipValues { values, .. }) = values_cmd("s", &clip(&d, &c), Rational::ONE, &old, &new) else { panic!() };
        assert_eq!(values, [(Param::VrYaw, 12.35), (Param::VrPitch, 90.0)]);
    }
}

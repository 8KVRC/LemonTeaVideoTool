//! インスペクターの「パン」（音声トラックの素材のクリップの定位。`Clip::pan`）。
//! - モノラルの素材は「パンで置く」、ほかの素材は「1 本にまとめてパンで置く」をオンにすると使える（オフは今まで通りの鳴り方）
//! - 前だけのタイムライン（ステレオ・2.1・3.0）: 左右のスライダー
//! - 後ろのスピーカーのあるタイムライン（クアッド・5.0・5.1・6.1・7.1）: 部屋を上から見た図の点をドラッグして前後・左右を決める
//! - C のあるタイムラインは「中央 (C) を使う」。左右・前後は編集拡張でキーフレームを打てる（◆）

use crate::state::Doc;
use eframe::egui::{self, Color32, Pos2, Sense, Stroke, Vec2};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::{AudioLayout, AudioProcessing, Clip, ClipSource, Pan, Track, TrackKind};
use lemonteavideo_ui::theme::Pal;

/// 部屋の図の一辺（画素）
const ROOM: f32 = 132.0;

/// 素材のチャンネル数（クリップの音声ストリーム。分からなければ 2）
fn source_channels(doc: &Doc, clip: &Clip) -> u32 {
    let ClipSource::Media { media_id, stream_index } = &clip.source else { return 2 };
    let Some(info) = doc.editor.project.media(media_id).and_then(|m| m.info.as_ref()) else { return 2 };
    let a = match stream_index {
        Some(si) => info.audio.iter().find(|a| a.stream_index == *si),
        None => info.audio.first(),
    };
    a.map_or(2, |a| a.channels)
}

/// パンの欄（音声トラックの素材のクリップ。モノラルのタイムラインでは出さない）
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip, track: &Track) -> Result<(), String> {
    if track.kind != TrackKind::Audio || !matches!(clip.source, ClipSource::Media { .. }) {
        return Ok(());
    }
    let st = &doc.seq().settings;
    let layout = st.audio_layout;
    if layout == AudioLayout::Mono {
        return Ok(());
    }
    let bp = st.audio_processing == AudioProcessing::BitPerfect;
    let sid = doc.seq_id.clone();
    let mono = source_channels(doc, clip) == 1;
    let mut r = Ok(());
    let mut on = clip.pan.is_some();
    let label = if mono { tr!("パンで置く") } else { tr!("1 本にまとめてパンで置く") };
    let hint = if mono {
        tr!("モノラルの素材を、左右 (5.1 などでは前後も) の好きな位置に置きます。オフは今まで通り (チャンネルの割り当てのとおり)")
    } else {
        tr!("素材のチャンネルを 1 本 (モノラル) にまとめてから、好きな位置に置きます。オフは今まで通り (チャンネルの割り当てのとおり)")
    };
    ui.add_enabled_ui(!bp, |ui| {
        ui.checkbox(&mut on, label).on_hover_text(hint).on_disabled_hover_text(tr!("ビットパーフェクトでは素材のチャンネルのまま書き出します (パンは効きません)"));
    });
    if on != clip.pan.is_some() {
        let pan = on.then(Pan::default);
        return doc.apply(Command::SetClipPan { timeline_id: sid, clip_ids: vec![clip.id.clone()], pan }).map(|_| ());
    }
    let Some(base) = clip.pan else { return Ok(()) };
    let now = crate::keyframe_ui::local_now(doc, clip);
    let shown = clip.pan_at(now).unwrap_or(base);
    let (mut x, mut y, mut center) = (shown.x, shown.y, base.center);
    let mut kcmd = None;
    let d: &Doc = doc;
    ui.add_enabled_ui(!bp, |ui| {
        if layout.is_surround() {
            room(ui, layout, &mut x, &mut y, center);
            egui::Grid::new(("pan", &clip.id)).num_columns(2).show(ui, |ui| {
                ui.label(tr!("左右"));
                ui.horizontal(|ui| {
                    ui.add(crate::edit_widgets::value(&mut x, -100.0..=100.0).speed(0.5).custom_formatter(|v, _| Param::PanX.format(v)));
                    kcmd = kcmd.take().or(crate::keyframe_ui::key_button(ui, d, clip, Param::PanX));
                });
                ui.end_row();
                ui.label(tr!("前後"));
                ui.horizontal(|ui| {
                    ui.add(crate::edit_widgets::value(&mut y, -100.0..=100.0).speed(0.5).custom_formatter(|v, _| Param::PanY.format(v)));
                    kcmd = kcmd.take().or(crate::keyframe_ui::key_button(ui, d, clip, Param::PanY));
                });
                ui.end_row();
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(tr!("左右"));
                let r = ui.add(crate::edit_widgets::slider(&mut x, -100.0..=100.0).step_by(1.0).custom_formatter(|v, _| Param::PanX.format(v)));
                crate::edit_widgets::centered(ui, r, &mut x, 0.0, Param::PanX.label())
                    .on_hover_text(format!("{}\n{}", tr!("左の端 〜 右の端。中央は左右とも -3 dB (等パワー)"), crate::edit_widgets::reset_tip()));
                kcmd = crate::keyframe_ui::key_button(ui, d, clip, Param::PanX);
            });
        }
        if layout.has_center() {
            ui.checkbox(&mut center, tr!("中央 (C) を使う")).on_hover_text(tr!("オンは前の中央を C から鳴らします (セリフなど)。オフは C を使わず、前の中央も L と R で作ります (効果音・音楽など)"));
        }
    });
    if let Some(c) = kcmd {
        return doc.apply(c).map(|_| ());
    }
    let mut values = Vec::new();
    if x != shown.x {
        values.push((Param::PanX, Param::PanX.limit(x.round())));
    }
    if y != shown.y {
        values.push((Param::PanY, Param::PanY.limit(y.round())));
    }
    if !values.is_empty() {
        // キーフレームのある値はその時刻に置き、ない値は固定の値を変える
        let at = crate::keyframe_ui::key_time(doc, clip);
        r = doc.apply_merged(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip.id.clone(), at, values }, &format!("pan:{}", clip.id)).map(|_| ());
    }
    if center != base.center {
        let pan = doc.editor.project.sequence(&sid).and_then(|s| s.find_clip(&clip.id).map(|(ti, ci)| s.tracks[ti].clips[ci].pan)).flatten().unwrap_or(base);
        r = r.and(doc.apply(Command::SetClipPan { timeline_id: sid, clip_ids: vec![clip.id.clone()], pan: Some(Pan { center, ..pan }) }).map(|_| ()));
    }
    r
}

/// 部屋を上から見た図（上が前）。スピーカーは向きの所に置き、今の位置で鳴る強さで塗る。点をドラッグ・クリックで動かす。
/// ダブルクリックで前の中央に戻す
fn room(ui: &mut egui::Ui, layout: AudioLayout, x: &mut f64, y: &mut f64, center: bool) {
    let pal = Pal::of(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(ROOM), Sense::click_and_drag());
    let resp = resp.on_hover_text(tr!("部屋を上から見た図です (上が前)。点をドラッグして音を置きます\n端に近いほど近い 2 つのスピーカーから、中心に近いほど全部のスピーカーから鳴ります (LFE には送りません)\nダブルクリックで前の中央に戻す"));
    let inner = rect.shrink(12.0);
    let c = inner.center();
    let half = inner.width() / 2.0;
    let to_screen = |px: f64, py: f64| Pos2::new(c.x + px as f32 / 100.0 * half, c.y - py as f32 / 100.0 * half);
    #[cfg(test)]
    crate::edit_widgets::tests::RAILS.with_borrow_mut(|m| m.insert("room".into(), rect));
    if crate::edit_widgets::reset_turn(ui, &resp, rect, tr!("パン")) {
        (*x, *y) = (0.0, 100.0);
    } else if (resp.dragged() || resp.clicked()) && ui.is_enabled() {
        if let Some(p) = resp.interact_pointer_pos() {
            *x = (((p.x - c.x) / half * 100.0) as f64).clamp(-100.0, 100.0).round();
            *y = (((c.y - p.y) / half * 100.0) as f64).clamp(-100.0, 100.0).round();
        }
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(inner, 3.0, pal.veil(12));
    painter.rect_stroke(inner, 3.0, Stroke::new(1.0, pal.veil(60)), egui::StrokeKind::Inside);
    painter.line_segment([Pos2::new(c.x, inner.top()), Pos2::new(c.x, inner.bottom())], Stroke::new(1.0, pal.veil(25)));
    painter.line_segment([Pos2::new(inner.left(), c.y), Pos2::new(inner.right(), c.y)], Stroke::new(1.0, pal.veil(25)));
    // スピーカー（今の位置での強さで塗る）
    let gains = Pan { x: *x, y: *y, center }.gains(layout);
    let accent = ui.visuals().selection.bg_fill;
    for (i, name) in layout.channel_names().iter().enumerate() {
        let Some(a) = layout.speaker_angle(name) else { continue };
        let (s, co) = (a.to_radians().sin(), a.to_radians().cos());
        let k = 1.0 / s.abs().max(co.abs());
        let p = to_screen(s * k * 100.0, co * k * 100.0);
        let unused = *name == "C" && !center;
        let g = gains.get(i).copied().unwrap_or(0.0) as f32;
        let fill = if unused { pal.veil(20) } else { blend(pal.veil(50), accent, g) };
        painter.circle(p, 6.0, fill, Stroke::new(1.0, if unused { pal.veil(40) } else { pal.veil(110) }));
        let dir = (p - c).normalized();
        let text_pos = p - dir * 13.0;
        painter.text(text_pos, egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(10.0), if unused { pal.text_disabled() } else { pal.text_weak() });
    }
    // 聞く人（中心）と、音の位置
    painter.circle_stroke(c, 3.0, Stroke::new(1.0, pal.veil(90)));
    let pt = to_screen(*x, *y);
    painter.circle(pt, 5.5, accent, Stroke::new(1.5, pal.text()));
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
}

/// 色 `a` から `b` へ割合 `t`（0〜1）で寄せる
fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |p: u8, q: u8| (p as f32 + (q as f32 - p as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()).max(a.a()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_ends() {
        let (a, b) = (Color32::from_rgb(0, 0, 0), Color32::from_rgb(200, 100, 50));
        assert_eq!(blend(a, b, 0.0), a);
        assert_eq!(blend(a, b, 1.0), b);
    }
}

/// 自己テスト `--autotest-pan`（`--autotest <出力.png>` と一緒に。保存しない）の 1 フレーム分。終わったら true。
/// 0: 再生位置（なければ最初）の音声トラックの素材のクリップ（なければ置く）を選び、編集拡張をオン・ステレオにして、パンを付けて左右にキーフレームを打つ →
/// 1: 撮る（`_stereo.png`）→ 2: 5.1 にして、C を使わず左の後ろ寄りに置き、前後にもキーフレームを打つ → 3: 撮る（`_51.png`）
pub fn autotest_step(ctx: &egui::Context, doc: &mut Doc, stage: &mut u32, memo: &mut Vec<f64>, el: f64, out: &std::path::Path, done: &std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
    use lemonteavideo_core::{Keyframe, Rational, SequenceSettings};
    use std::sync::atomic::Ordering;
    let shot = |n: &str| {
        let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let is_done = done.load(Ordering::Acquire);
    let sid = doc.seq_id.clone();
    let find = |doc: &Doc| -> Option<Clip> {
        let t = doc.position();
        let s = doc.seq();
        let mut v = s.tracks.iter().filter(|tr| tr.kind == TrackKind::Audio).flat_map(|tr| tr.clips.iter()).filter(|c| matches!(c.source, ClipSource::Media { .. }));
        let all: Vec<&Clip> = v.by_ref().collect();
        all.iter().find(|c| c.start.as_f64() <= t && t < c.end().as_f64()).or(all.first()).map(|c| (*c).clone())
    };
    let settings = |doc: &mut Doc, layout: AudioLayout| {
        let st = SequenceSettings { edit_extended: true, audio_layout: layout, ..doc.seq().settings.clone() };
        doc.apply(Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None }).map(|_| ())
    };
    let keys = |c: &Clip, a: f64, b: f64| vec![Keyframe::new(c.source_in, a), Keyframe::new(c.source_in + Rational::integer(1).min(c.duration), b)];
    match *stage {
        0 => {
            doc.set_playing(false);
            // 音声トラックに素材のクリップがなければ（グループだけなど）、トラックを足して音声のある素材を置く (モノラルを先に。保存しない)
            if find(doc).is_none() {
                let m = doc.editor.project.media.iter().filter(|m| m.info.as_ref().is_some_and(|i| !i.audio.is_empty())).min_by_key(|m| m.info.as_ref().map_or(9, |i| i.audio[0].channels)).map(|m| m.id.clone());
                if let Some(m) = m {
                    let t0 = Rational::from_frames((doc.position() * doc.fps().as_f64()).round() as i64, doc.fps());
                    let tid = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Audio, name: "パン".into() }).ok().and_then(|o| o.created.first().cloned());
                    if let Some(tid) = tid {
                        let src = ClipSource::Media { media_id: m, stream_index: None };
                        let r = doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source: src, start: t0, source_in: Rational::ZERO, duration: Rational::integer(4), link: None });
                        println!("autotest: [パン] 音声のクリップを置く → {:?}", r.map(|_| ()));
                    }
                }
            }
            let Some(c) = find(doc) else {
                println!("autotest: [パン] 音声トラックの素材のクリップがありません");
                return true;
            };
            let r = settings(doc, AudioLayout::Stereo);
            let r = r.and(doc.apply(Command::SetClipPan { timeline_id: sid.clone(), clip_ids: vec![c.id.clone()], pan: Some(Pan { x: -40.0, ..Default::default() }) }).map(|_| ()));
            let r = r.and(doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: c.id.clone(), param: Param::PanX, keyframes: keys(&c, -100.0, 100.0) }).map(|_| ()));
            println!("autotest: [パン] ステレオで付けて左右にキーフレーム → {r:?}");
            doc.selected = vec![c.id.clone()];
            doc.selected_transitions.clear();
            *memo = vec![el];
            *stage = 1;
        }
        1 if el > memo[0] + 1.5 => {
            shot("stereo");
            *stage = 2;
        }
        2 if is_done => {
            let Some(c) = find(doc) else { return true };
            let r = settings(doc, AudioLayout::L5_1);
            let r = r.and(doc.apply(Command::SetClipPan { timeline_id: sid.clone(), clip_ids: vec![c.id.clone()], pan: Some(Pan { x: -60.0, y: -30.0, center: false }) }).map(|_| ()));
            let r = r.and(doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: c.id.clone(), param: Param::PanY, keyframes: keys(&c, 100.0, -100.0) }).map(|_| ()));
            let c = find(doc).unwrap_or(c);
            let pan = c.pan_at(crate::keyframe_ui::local_now(doc, &c)).unwrap_or_default();
            let g: Vec<String> = AudioLayout::L5_1.channel_names().iter().zip(pan.gains(AudioLayout::L5_1)).map(|(n, g)| format!("{n} {g:.2}")).collect();
            println!("autotest: [パン] 5.1 で C を使わず前後にもキーフレーム → {r:?} / 再生位置の位置 {} {} / {}", Param::PanX.format(pan.x), Param::PanY.format(pan.y), g.join(" "));
            *memo = vec![el];
            *stage = 3;
        }
        3 if el > memo[0] + 1.5 => {
            shot("51");
            *stage = 4;
        }
        4 if is_done => return true,
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

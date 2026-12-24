//! クリップの速度: インスペクターの「速度」。
//!
//! 値はクリップに持つ（`Clip::speed`・`Clip::change_pitch`）。変えるとリンクした映像と音声も同じ速度にする
//! （`Command::SetClipSpeed`）。素材の中で使う範囲はそのままで、タイムライン上の長さが変わる。
//! 長くなって後ろのクリップに重なるときは、「後ろのクリップをずらす」がオンならずらし、オフなら後ろのクリップの手前までで切る。
//! 音は再生・書き出しのミキサーで FFmpeg のフィルター（音程を保つ: atempo、音程も変える: asetrate）を通す
//! （`lemonteavideo_media::audio_speed`）。

use crate::state::Doc;
use crate::timeline_ui::fmt_tc;
use eframe::egui::{self, RichText};
use lemonteavideo_core::command::{Command, SPEED_MAX, SPEED_MIN};
use lemonteavideo_core::{Clip, ClipSource, Rational, TrackKind};

/// よく使う速度（%）
const PRESETS: [f64; 7] = [25.0, 50.0, 75.0, 100.0, 150.0, 200.0, 400.0];

/// % の値 → 速度（0.01% 単位）
pub fn speed_of_percent(pct: f64) -> Rational {
    Rational::new((pct * 100.0).round() as i64, 10_000)
}

/// 速度の表記（100%・33.33% など）
pub fn percent_label(speed: Rational) -> String {
    let p = speed.as_f64() * 100.0;
    if (p - p.round()).abs() < 1e-6 { format!("{}%", p.round() as i64) } else { format!("{}%", format!("{p:.2}").trim_end_matches('0')) }
}

/// 速度を変えられるクリップか（文字と静止画は時間の中身がないので出さない）
pub fn applies(doc: &Doc, clip: &Clip) -> bool {
    if clip.freeze {
        return false;
    }
    match &clip.source {
        ClipSource::Text { .. } => false,
        ClipSource::Media { media_id, .. } => !doc.editor.project.media(media_id).and_then(|m| m.info.as_ref()).and_then(|i| i.video.as_ref()).is_some_and(|v| v.still),
        ClipSource::Sequence { .. } => true,
    }
}

/// 速度を変える（リンクしたクリップも）
pub fn set_speed(doc: &mut Doc, clip_id: &str, speed: Rational, change_pitch: bool, ripple: bool) -> Result<(), String> {
    let ids = doc.linked_with(clip_id);
    doc.apply(Command::SetClipSpeed { timeline_id: doc.seq_id.clone(), clip_ids: ids, speed, change_pitch, ripple, keep_duration: false }).map(|_| ())
}

/// インスペクターの「速度」
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip, kind: TrackKind) -> Result<(), String> {
    if !applies(doc, clip) {
        return Ok(());
    }
    let mut r = Ok(());
    let fps = doc.fps().as_f64();
    ui.label(RichText::new(tr!("速度")).strong());
    let ripple_id = ui.make_persistent_id("speed_ripple");
    let mut ripple: bool = ui.data(|d| d.get_temp(ripple_id)).unwrap_or(false);
    let edit_id = ui.make_persistent_id(("speed_edit", &clip.id));
    let cur = clip.speed.as_f64() * 100.0;
    let mut v: f64 = ui.data(|d| d.get_temp(edit_id)).unwrap_or(cur);
    let mut target: Option<f64> = None;
    ui.horizontal(|ui| {
        let (lo, hi) = (SPEED_MIN.as_f64() * 100.0, SPEED_MAX.as_f64() * 100.0);
        let resp = ui.add(crate::edit_widgets::value(&mut v, lo..=hi).speed(1.0).suffix("%").max_decimals(2).update_while_editing(false)).on_hover_text(tf!(
            "{lo:.0}%〜{hi:.0}%。ドラッグか、クリックして数字を入れる (Enter で決定)\n100% より大きいと速く (短く)、小さいとゆっくり (長く) なります"
        ));
        if resp.dragged() || resp.has_focus() {
            ui.data_mut(|d| d.insert_temp(edit_id, v));
        }
        if resp.drag_stopped() || resp.lost_focus() || (resp.changed() && !resp.dragged() && !resp.has_focus()) {
            target = Some(v);
        }
        if !resp.dragged() && !resp.has_focus() {
            ui.data_mut(|d| d.remove::<f64>(edit_id));
        }
        egui::ComboBox::from_id_salt(("speed_preset", &clip.id)).selected_text(tr!("よく使う値")).width(90.0).show_ui(ui, |ui| {
            for p in PRESETS {
                if ui.selectable_label((cur - p).abs() < 1e-6, format!("{p}%")).clicked() {
                    target = Some(p);
                }
            }
        });
    });
    // 音程（音のあるクリップ: 音声トラック・グループ、リンクした音声があるとき）
    let has_audio = kind == TrackKind::Audio || matches!(clip.source, ClipSource::Sequence { .. }) || doc.linked_with(&clip.id).len() > 1;
    let mut keep = !clip.change_pitch;
    ui.horizontal(|ui| {
        if has_audio && ui.checkbox(&mut keep, tr!("音程を保つ")).on_hover_text(tr!("オン: 速さだけ変え、声や音の高さはそのまま\nオフ: テープを速く / 遅く回したように、速さに合わせて音の高さも変わる")).changed() {
            target = target.or(Some(cur));
        }
        if ui.checkbox(&mut ripple, tr!("後ろのクリップをずらす")).on_hover_text(tr!("オン: 長さが変わった分だけ、同じトラックの後ろのクリップをずらす (短くなったときは詰める)\nオフ: 長くなって後ろのクリップに重なるときは、その手前までで切る")).changed() {
            ui.data_mut(|d| d.insert_temp(ripple_id, ripple));
        }
    });
    if clip.speed_changed() {
        ui.label(RichText::new(tf!("素材の {} 分をタイムラインの {} で再生", fmt_tc(clip.source_duration().as_f64(), fps), fmt_tc(clip.duration.as_f64(), fps))).small().weak());
    }
    if doc.linked_with(&clip.id).len() > 1 {
        ui.label(RichText::new(tr!("リンクした映像と音声も同じ速度になります")).small().weak());
    }
    // 逆再生（映像トラックの素材のクリップだけ。音は逆にしない）
    if kind == TrackKind::Video && !clip.freeze && matches!(clip.source, ClipSource::Media { .. }) {
        let mut rev = clip.reverse;
        if ui.checkbox(&mut rev, tr!("逆再生")).on_hover_text(tr!("素材の範囲を後ろから前へ映します (映像だけ。リンクした音声は前向きのまま)")).changed() {
            r = r.and(doc.apply(lemonteavideo_core::command::Command::SetClipReverse { timeline_id: doc.seq_id.clone(), clip_ids: vec![clip.id.clone()], reverse: rev }).map(|_| ()));
        }
    }
    if let Some(p) = target {
        // 欄を抜けただけ・「音程を保つ」だけを変えたときは、0.01% に乗らない速度 (1/3 など) もそのまま
        let s = if (p - cur).abs() < 0.005 { clip.speed } else { speed_of_percent(p) };
        if s != clip.speed || keep == clip.change_pitch {
            r = set_speed(doc, &clip.id, s, !keep, ripple);
        }
    }
    ui.separator();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_labels() {
        assert_eq!(percent_label(Rational::ONE), "100%");
        assert_eq!(percent_label(Rational::new(1, 4)), "25%");
        assert_eq!(percent_label(speed_of_percent(33.33)), "33.33%");
        assert_eq!(percent_label(speed_of_percent(12.5)), "12.5%");
        assert_eq!(speed_of_percent(150.0), Rational::new(3, 2));
    }
}

//! テイク（重ね録り）を選ぶ画面: クリップの右上のしるし・右クリックのメニュー・右の欄。

use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, FontId, Id, Rect, RichText, Sense, pos2, vec2};
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::model::AudioClip;
use lemonteavideo_song::{Clip, Op, takes};

/// しるしの幅
const WIDE: f32 = 62.0;

/// 選んだクリップの、テイクを切り替える（その番号がないクリップは、そのまま）
fn choose(cx: &mut Cx, ids: &[String], take: usize) {
    let song = cx.doc.song().clone();
    let has = |id: &&String| song.clip(id).and_then(|c| c.as_audio()).is_some_and(|a| take < a.takes.len());
    let clips: Vec<ClipChange> = ids.iter().filter(has).map(|id| ClipChange { id: id.clone(), take: Some(take), ..Default::default() }).collect();
    if !clips.is_empty() {
        cx.doc.apply(Op::SetClips { clips });
    }
}

/// 選んでいるもの。`c` を選んでいなければ、`c` だけ
fn picked(cx: &Cx, c: &Clip) -> Vec<String> {
    if cx.doc.clips.contains(&c.id) { cx.doc.clips.iter().cloned().collect() } else { vec![c.id.clone()] }
}

/// 次のテイクへ（最後の次は、最初）。選んだクリップか、なければ再生位置に掛かるもの
pub fn next(cx: &mut Cx) {
    let at = cx.now() as i64;
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let near = cx.doc.clips.is_empty();
    let clips: Vec<ClipChange> = song
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter(|c| if near { (c.at..c.end(&map)).contains(&at) } else { cx.doc.clips.contains(&c.id) })
        .filter_map(|c| c.as_audio().filter(|a| a.takes.len() > 1).map(|a| ClipChange { id: c.id.clone(), take: Some((a.take + 1) % a.takes.len()), ..Default::default() }))
        .collect();
    match clips.first().and_then(|c| c.take) {
        Some(t) => {
            cx.doc.apply(Op::SetClips { clips });
            cx.say(tf!("テイク {}", t + 1));
        }
        None => cx.say(tr!("テイクのあるクリップがありません (同じ所をもう一度録音すると、テイクになります)")),
    }
}

/// クリップの右上のしるし「2/3」。押すと、選ぶメニュー
pub fn badge(ui: &mut egui::Ui, cx: &mut Cx, c: &Clip, title: Rect, body: Rect) {
    let Some(a) = c.as_audio().filter(|a| a.takes.len() > 1) else { return };
    if title.width() < WIDE + 24.0 {
        return;
    }
    let r = Rect::from_min_max(pos2(title.right() - WIDE, title.top()), title.max).shrink2(vec2(2.0, 1.0)).intersect(body);
    if r.width() < 20.0 || r.height() < 6.0 {
        return;
    }
    let resp = ui.interact(r, Id::unique(("clip-take", &c.id)), Sense::click()).on_hover_text(tr!("鳴らすテイクを選ぶ (T で次のテイク)"));
    let p = ui.painter_at(r);
    p.rect_filled(r, 3.0, Color32::from_gray(if resp.hovered() { 70 } else { 38 }));
    p.text(r.center(), Align2::CENTER_CENTER, tf!("テイク {}/{}", a.take + 1, a.takes.len()), FontId::proportional(9.5), Color32::WHITE);
    egui::Popup::menu(&resp).show(|ui| menu(ui, cx, c, a));
}

/// テイクの一覧と、消す・並べる
pub fn menu(ui: &mut egui::Ui, cx: &mut Cx, c: &Clip, a: &AudioClip) {
    let ids = picked(cx, c);
    for i in 0..a.takes.len() {
        if ui.selectable_label(i == a.take, tf!("テイク {}", i + 1)).clicked() {
            choose(cx, &ids, i);
            ui.close();
        }
    }
    ui.separator();
    if ui.button(tr!("別のトラックに並べる")).on_hover_text(tr!("ほかのテイクを、1 つずつ新しいトラックに出します (音は止めておきます)。聞き比べたり、重ねて鳴らしたりするときに")).clicked() {
        match takes::spread(cx.doc.song(), &c.id) {
            Ok(ops) => drop(cx.doc.apply_all(ops)),
            Err(e) => cx.complain(e),
        }
        ui.close();
    }
    let tip = tr!("録音したファイルは消しません");
    if ui.button(tr!("このテイクを消す")).on_hover_text(tip).clicked() {
        cx.doc.apply(Op::RemoveTakes { clip: c.id.clone(), takes: vec![a.take] });
        ui.close();
    }
    if ui.button(tr!("ほかのテイクを全部消す")).on_hover_text(tip).clicked() {
        cx.doc.apply(Op::RemoveTakes { clip: c.id.clone(), takes: (0..a.takes.len()).filter(|i| *i != a.take).collect() });
        ui.close();
    }
}

/// 右クリックのメニュー: いくつか選んだ、同じ所の歌を、テイクにまとめる
pub fn gather(ui: &mut egui::Ui, cx: &mut Cx) -> bool {
    let ids: Vec<String> = cx.doc.clips.iter().cloned().collect();
    if ids.len() < 2 || !ui.button(tr!("テイクにまとめる")).on_hover_text(tr!("同じ所に重なっているクリップを、いちばん上のトラックの 1 つのクリップにまとめて、切り替えて聞けるようにします")).clicked() {
        return false;
    }
    if let Some(id) = cx.doc.apply(Op::GatherTakes { ids }).and_then(|o| o.created.into_iter().next()) {
        cx.doc.show_clip(&id);
    }
    true
}

/// 右の欄
pub fn row(ui: &mut egui::Ui, cx: &mut Cx, c: &Clip, a: &AudioClip) {
    if a.takes.len() < 2 {
        return;
    }
    let ids = picked(cx, c);
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("テイク"));
        for i in 0..a.takes.len() {
            if ui.selectable_label(i == a.take, format!(" {} ", i + 1)).clicked() {
                choose(cx, &ids, i);
            }
        }
    });
    ui.add(egui::Label::new(RichText::new(tr!("同じ所を重ねて録ったものです。クリップを分けて (S)、部分ごとに良いテイクを選べます")).small().weak()).wrap());
}

//! クロマキー: インスペクターの「クロマキー」と、エフェクトの一覧から付けるとき。
//!
//! 値はクリップに持つ（`Clip::chroma_key`）。指定の色（緑・青・任意の色）に近い所を透明にする。透明にするだけで色は変えないので、
//! タイムラインの「色拡張」がオフでも使える。スピル除去（縁に残るキーの色のかぶりを抑える）は色を変えるので、色拡張がオンのときだけ出す。
//! 計算は合成（プレビュー・書き出し）で行う（`lemonteavideo_render::compose::filter_px`、GPU の `fs_grade`）。

use crate::state::Doc;
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{ChromaKey, Clip};

/// クリップにクロマキーを付ける（エフェクトの一覧からドラッグしたとき）。知らせる文を返す
pub fn enable(doc: &mut Doc, clip_id: &str) -> Result<String, String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    if doc.seq().tracks[ti].clips[ci].chroma_key.is_some() {
        return Ok(tr!("このクリップにはもうクロマキーが付いています (インスペクターで調整できます)").into());
    }
    doc.apply(Command::SetClipChromaKey { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), key: Some(ChromaKey::default()) })?;
    Ok(tr!("クロマキーを付けました (緑を透明にします。インスペクターで色・許容の幅・境界のぼかしを変えられます)").into())
}

fn rgb_of(k: &ChromaKey) -> Color32 {
    let [r, g, b] = k.rgb().unwrap_or([0, 177, 64]);
    Color32::from_rgb(r, g, b)
}

/// インスペクターの「クロマキー」
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    let sid = doc.seq_id.clone();
    let extended = doc.seq().settings.color_extended;
    let mut r = Ok(());
    ui.label(RichText::new(tr!("クロマキー")).strong());
    let mut on = clip.chroma_key.is_some();
    if ui.checkbox(&mut on, tr!("指定の色を透明にする")).on_hover_text(tr!("緑や青の背景 (スクリーン) を透明にして、下のトラックの映像と重ねます (元のファイルは変えません)")).changed() {
        let k = on.then(ChromaKey::default);
        r = doc.apply(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: clip.id.clone(), key: k }).map(|_| ());
    }
    let Some(before) = clip.chroma_key.clone().filter(|_| on) else {
        ui.separator();
        return r;
    };
    // 編集拡張: キーフレームのある値は再生位置の値を出し、変えるとその時刻にキーフレームを置く
    use lemonteavideo_core::keyframe::Param as KP;
    let now = crate::keyframe_ui::local_now(doc, clip);
    let shown = clip.chroma_key_at(now).unwrap_or_else(|| before.clone());
    let mut k = shown.clone();
    let mut kcmds: Vec<Command> = Vec::new();
    let d: &Doc = doc;
    let mut kb = |ui: &mut egui::Ui, p: KP| {
        if let Some(c) = crate::keyframe_ui::key_button(ui, d, clip, p) {
            kcmds.push(c);
        }
    };
    egui::Grid::new(("chroma-key", &clip.id)).num_columns(2).show(ui, |ui| {
        ui.label(tr!("キーの色")).on_hover_text(tr!("透明にする色。緑・青のほか、色を選んで任意の色にできます"));
        ui.horizontal(|ui| {
            for (name, hex) in [(tr!("緑"), ChromaKey::GREEN), (tr!("青"), ChromaKey::BLUE)] {
                if ui.selectable_label(k.color.eq_ignore_ascii_case(hex), name).clicked() {
                    k.color = hex.into();
                }
            }
            let mut c = rgb_of(&k);
            if ui.color_edit_button_srgba(&mut c).on_hover_text(tr!("任意の色を選ぶ")).changed() {
                let [r, g, b, _] = c.to_srgba_unmultiplied();
                k.color = format!("#{r:02X}{g:02X}{b:02X}");
            }
            // 照明の変化で背景の色がずれる場面用 (キーフレームの間は前後の色を割合で混ぜる)
            kb(ui, KP::KeyColor);
        });
        ui.end_row();
        ui.label(tr!("許容の幅")).on_hover_text(tr!("大きいほど、キーの色から離れた色 (陰になった背景など) まで透明にします"));
        ui.horizontal(|ui| {
            ui.add(crate::edit_widgets::slider(&mut k.tolerance, 0.0..=100.0).step_by(1.0));
            kb(ui, KP::KeyTolerance);
        });
        ui.end_row();
        ui.label(tr!("境界のぼかし")).on_hover_text(tr!("透明から不透明へ移る幅。大きいほど境目がなめらかになります (0 でくっきり)"));
        ui.horizontal(|ui| {
            ui.add(crate::edit_widgets::slider(&mut k.softness, 0.0..=100.0).step_by(1.0));
            kb(ui, KP::KeySoftness);
        });
        ui.end_row();
        // スピル除去は色を変えるので色拡張がオンのときだけ（オフのタイムラインにすでに付いているときは、外せるように出す）
        if extended || before.spill > 0.0 {
            ui.label(tr!("スピル除去")).on_hover_text(tr!("縁や人物に残るキーの色のかぶりを抑えます (キーの色みを減らす。明るさは保つ)"));
            if extended {
                ui.horizontal(|ui| {
                    ui.add(crate::edit_widgets::slider(&mut k.spill, 0.0..=100.0).step_by(1.0));
                    kb(ui, KP::KeySpill);
                });
            } else {
                // オフのままでは外す（0 にする）ことだけできる
                ui.horizontal(|ui| {
                    ui.label(format!("{:.0}", k.spill));
                    if ui.small_button(tr!("外す")).clicked() {
                        k.spill = 0.0;
                    }
                });
            }
            ui.end_row();
        }
    });
    if !extended {
        let note = if before.spill > 0.0 {
            tr!("このタイムラインは「色拡張」がオフですが、スピル除去が付いています。そのまま効きます (この間は映像を 32-bit float で処理します)。0 にはできますが、強さを変えるには色拡張をオンにしてください")
        } else {
            tr!("縁に残るキーの色のかぶりを抑える「スピル除去」は色を変えるので、タイムライン設定の「色拡張」がオンのときに使えます")
        };
        ui.label(RichText::new(note).small().weak());
    }
    // キーフレームのある値: 変えたものは再生位置にキーフレームを置き、固定の値は元のまま
    let mut values: Vec<(KP, f64)> = Vec::new();
    for p in KP::KEY {
        if clip.is_animated(p) {
            let (a, b) = (p.key_value(&shown), p.key_value(&k));
            if a != b {
                values.push((p, p.limit(b)));
            }
            p.set_key_value(&mut k, p.key_value(&before));
        }
    }
    for c in kcmds {
        r = r.and(doc.apply(c).map(|_| ()));
    }
    if !values.is_empty() {
        let at = crate::keyframe_ui::key_time(doc, clip);
        r = r.and(doc.apply_merged(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip.id.clone(), at, values }, &format!("kfk:{}", clip.id)).map(|_| ()));
    }
    if k != before {
        r = r.and(doc.apply_merged(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: clip.id.clone(), key: Some(k.clone()) }, &format!("key:{}", clip.id)).map(|_| ()));
    }
    if k != ChromaKey::default() && ui.small_button(tr!("元に戻す")).on_hover_text(tr!("緑・許容の幅 30・境界のぼかし 10 に戻します (クロマキーは付けたまま)")).clicked() {
        let keep_spill = if extended { 0.0 } else { k.spill };
        r = r.and(doc.apply(Command::SetClipChromaKey { timeline_id: sid.clone(), clip_id: clip.id.clone(), key: Some(ChromaKey { spill: keep_spill, ..ChromaKey::default() }) }).map(|_| ()));
    }
    ui.separator();
    r
}

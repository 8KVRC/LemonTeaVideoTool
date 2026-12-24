//! 映像のエフェクトと合成モード: インスペクターの「エフェクト」と、エフェクトの一覧から付けるとき。
//!
//! 値はクリップに持つ（`Clip::effects`・`Clip::blend`）。上から順に、クリップを描いた絵に掛ける。数の値は編集拡張のキーフレームを打てる
//! （`Param::Fx`）。計算は合成（プレビュー・書き出し）で行う（`lemonteavideo_core::effects::compile`、render の `fx`・GPU の `fs_fx`）。

use crate::state::Doc;
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::effects::{BlendMode, EffectKind, KINDS, ValueKind, VideoEffect, key_index, key_spec, next_id};
use lemonteavideo_core::keyframe::{Param, pack_rgba, unpack_rgba};
use lemonteavideo_core::{Clip, ClipSource};

/// クリップにエフェクトを足す（エフェクトの一覧からドラッグしたとき・インスペクターの「足す」）。知らせる文を返す
pub fn add(doc: &mut Doc, clip_id: &str, kind: EffectKind) -> Result<String, String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    let c = &doc.seq().tracks[ti].clips[ci];
    if kind.is_text() && !matches!(c.source, ClipSource::Text { .. }) {
        return Err(tf!("「{}」は文字のクリップに付けてください", kind.label()));
    }
    if kind.is_text() && c.effects.iter().any(|e| e.kind == kind) {
        return Ok(tf!("このクリップにはもう「{}」が付いています (インスペクターで調整できます)", kind.label()));
    }
    let mut list = c.effects.clone();
    list.push(VideoEffect::new_for_ui(kind, next_id(&list), doc.seq().settings.edit_extended));
    doc.apply(Command::SetClipEffects { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), effects: list })?;
    Ok(tf!("「{}」を付けました (インスペクターの「エフェクト」で調整できます)", kind.label()))
}

/// 文字のクリップに歌詞のスタイルを当てる（`lemonteavideo_core::text_looks`。1 回の取り消しで戻る）
pub fn apply_look(doc: &mut Doc, clip_id: &str, id: &str) -> Result<(), String> {
    let cmds = lemonteavideo_core::text_looks::commands(&doc.editor.project, &doc.seq_id, clip_id, id)?;
    doc.apply_batch(cmds).map(|_| ())
}

fn color32(v: f64) -> Color32 {
    let [r, g, b, a] = unpack_rgba(v);
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// 自己テストで、インスペクターをエフェクトの欄まで送る
pub(crate) static SCROLL_HERE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 自己テスト: インスペクターを「表示比率」の行まで送る（`transform_ui::aspect_row`）
pub static SCROLL_ASPECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// インスペクターの「合成モード」と「エフェクト」
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    if SCROLL_HERE.load(std::sync::atomic::Ordering::Relaxed) {
        ui.scroll_to_cursor(Some(egui::Align::Min));
    }
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    let is_text = matches!(clip.source, ClipSource::Text { .. });
    ui.label(RichText::new(tr!("合成モード・エフェクト")).strong());
    // 合成モード
    ui.horizontal(|ui| {
        ui.label(tr!("合成モード")).on_hover_text(tr!("このクリップのトラックの絵を、下のトラックに重ねるときの色の混ぜ方"));
        let mut b = clip.blend;
        egui::ComboBox::from_id_salt(("blend", &clip.id)).selected_text(b.label()).show_ui(ui, |ui| {
            for (m, _) in BlendMode::ALL {
                ui.selectable_value(&mut b, m, m.label());
            }
        });
        if b != clip.blend {
            r = doc.apply(Command::SetClipBlend { timeline_id: sid.clone(), clip_id: clip.id.clone(), blend: b }).map(|_| ());
        }
    });
    // 足す
    let mut add_kind = None;
    // 色を変えるもの (`EffectKind::changes_color`) は、色拡張がオンのときだけ足せる (オフなら灰色)
    let color_ext = doc.seq().settings.color_extended;
    ui.menu_button(tr!("エフェクトを足す"), |ui| {
        let mut group = "";
        for k in KINDS.iter().filter(|k| is_text || !k.text_only) {
            if k.group != group {
                group = k.group;
                ui.label(RichText::new(lemonteavideo_i18n::tr(group)).small().weak());
            }
            let usable = color_ext || !k.kind.changes_color();
            let b = ui.add_enabled(usable, egui::Button::new(k.kind.label())).on_disabled_hover_text(tr!("色を変えるので、タイムライン設定の「色拡張」をオンにすると使えます"));
            if b.clicked() {
                add_kind = Some(k.kind);
                ui.close();
            }
        }
        if !color_ext {
            ui.label(RichText::new(tr!("灰色のものは「色拡張」をオンにすると使えます")).small().weak());
        }
    });
    // 歌詞のスタイル（文字のクリップだけ）: 書式の色・縁取り・影と文字のエフェクトを 1 回で入れ替える（1 回の取り消しで戻る）
    let mut look = None;
    if is_text {
        ui.menu_button(tr!("歌詞のスタイル"), |ui| {
            ui.label(RichText::new(tr!("文字の色・縁取り・影と、文字のアニメーション・色送り・グラデーション・2 重の縁取りを入れ替えます (フォント・大きさ・位置はそのまま)。キーフレームなしでクリップの長さに合わせて動きます")).small().weak());
            for l in lemonteavideo_core::text_looks::LOOKS {
                if ui.button(lemonteavideo_i18n::tr(l.label)).on_hover_text(lemonteavideo_i18n::tr(l.hint)).clicked() {
                    look = Some(l.id);
                    ui.close();
                }
            }
        });
    }
    if let Some(k) = add_kind {
        r = r.and(add(doc, &clip.id, k).map(|_| ()));
    }
    if let Some(id) = look {
        r = r.and(apply_look(doc, &clip.id, id));
    }
    // 新しい版で付けた、この版が知らないエフェクト（保存すると元の位置に戻る。A95）
    let unknown = lemonteavideo_core::unknown::stashed_effects(&clip.extra);
    if unknown > 0 {
        ui.label(RichText::new(tf!("この版では使えないエフェクトが {unknown} 個あります (掛かりませんが、保存すると残ります)")).small().weak());
    }
    if clip.effects.is_empty() {
        ui.label(RichText::new(tr!("上から順に、クリップの絵に掛けます。数の値はキーフレームを打てます (編集拡張)")).small().weak());
        ui.separator();
        return r;
    }
    let now = crate::keyframe_ui::local_now(doc, clip);
    let shown_list = clip.effects_shown(now);
    let mut list = clip.effects.clone();
    let mut kcmds: Vec<Command> = Vec::new();
    let mut values: Vec<(Param, f64)> = Vec::new();
    let mut structural = false;
    let n = list.len();
    let mut remove = None;
    let mut reset = false;
    let mut swap = None;
    let d: &Doc = doc;
    for i in 0..n {
        let e = list[i].clone();
        let shown = shown_list.iter().find(|x| x.id == e.id).cloned().unwrap_or_else(|| e.clone());
        ui.push_id(("fx", e.id), |ui| {
            ui.horizontal(|ui| {
                let mut on = !e.off;
                // 出どころの色の印 (キーフレームの行の見出しと同じ色)。同じ種類が 2 つ以上なら番号を付ける
                let src = crate::keyframe_ui::Source::Fx(e.id);
                let (mr, _) = ui.allocate_exact_size(egui::vec2(4.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(mr, 1.0, src.color());
                // ボタンを右端から並べ、残りの幅に名前を入れる (長い名前は「…」で省く。ボタンがパネルの外に出ないように)
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(tr!("外す")).clicked() {
                        remove = Some(i);
                    }
                    if ui.small_button(tr!("元の値")).on_hover_text(tr!("値を既定に戻します (キーフレームは消えます)")).clicked() {
                        list[i] = VideoEffect { off: e.off, ..VideoEffect::new_for_ui(e.kind, e.id, d.seq().settings.edit_extended) };
                        for name in e.kind.value_names() {
                            if let Some(k) = key_index(name) {
                                if clip.is_animated(Param::Fx(e.id as u16, k)) {
                                    kcmds.push(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: clip.id.clone(), param: Param::Fx(e.id as u16, k), keyframes: Vec::new() });
                                }
                            }
                        }
                        structural = true;
                        reset = true;
                    }
                    if ui.add_enabled(i + 1 < n, egui::Button::new("↓").small()).on_hover_text(tr!("下へ (後に掛ける)")).clicked() {
                        swap = Some((i, i + 1));
                    }
                    if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text(tr!("上へ (先に掛ける)")).clicked() {
                        swap = Some((i, i - 1));
                    }
                    if d.seq().settings.edit_extended {
                        crate::keyframe_ui::show_button(ui, &clip.id, src);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        let title = crate::keyframe_ui::fx_title(&clip.effects, i);
                        if ui.checkbox(&mut on, RichText::new(&title).strong()).on_hover_text(format!("{title}\n{}", tr!("オフにすると掛けません (値は残ります)"))).changed() {
                            list[i].off = !on;
                            structural = true;
                        }
                    });
                });
            });
            egui::Grid::new(("fx-grid", &clip.id, e.id)).num_columns(2).show(ui, |ui| {
                for name in e.kind.value_names() {
                    let Some(spec) = key_spec(name) else { continue };
                    let Some(ki) = key_index(name) else { continue };
                    let param = Param::Fx(e.id as u16, ki);
                    let cur = shown.get(name);
                    let mut v = cur;
                    ui.label(lemonteavideo_i18n::tr(spec.label));
                    ui.horizontal(|ui| {
                        match spec.kind {
                            ValueKind::Num => {
                                let speed = ((spec.hi - spec.lo) / 2000.0).clamp(0.01, 5.0);
                                let mut dv = crate::edit_widgets::value(&mut v, spec.lo..=spec.hi).speed(speed).max_decimals(2);
                                if !spec.unit.is_empty() {
                                    dv = dv.suffix(format!(" {}", lemonteavideo_i18n::tr(spec.unit)));
                                }
                                ui.add(dv);
                            }
                            ValueKind::Color => {
                                let mut c = color32(v);
                                if ui.color_edit_button_srgba(&mut c).changed() {
                                    v = pack_rgba(c.to_srgba_unmultiplied());
                                }
                            }
                            ValueKind::Choice(items) => {
                                let was = v.round().max(0.0) as usize;
                                let mut k = was;
                                egui::ComboBox::from_id_salt(("fx-choice", e.id, name)).selected_text(items.get(k).map_or("", |s| lemonteavideo_i18n::tr(s))).show_ui(ui, |ui| {
                                    for (j, it) in items.iter().enumerate() {
                                        ui.selectable_value(&mut k, j, lemonteavideo_i18n::tr(it));
                                    }
                                });
                                // 選び直したときだけ変える (キーフレームの間の端数を、表示しただけで書き換えない)
                                if k != was {
                                    v = k as f64;
                                }
                            }
                            ValueKind::Toggle => {
                                let mut b = v >= 0.5;
                                if ui.checkbox(&mut b, "").changed() {
                                    v = b as u8 as f64;
                                }
                            }
                        }
                        if matches!(spec.kind, ValueKind::Num | ValueKind::Color) {
                            if let Some(c) = crate::keyframe_ui::key_button(ui, d, clip, param) {
                                kcmds.push(c);
                            }
                        }
                    });
                    ui.end_row();
                    if v != cur {
                        if clip.is_animated(param) {
                            values.push((param, param.limit(v)));
                        } else {
                            list[i].set(name, v);
                            structural = true;
                        }
                    }
                }
            });
        });
    }
    if let Some(i) = remove {
        list.remove(i);
        structural = true;
    }
    if let Some((a, b)) = swap {
        list.swap(a, b);
        structural = true;
    }
    if reset {
        // 「元の値」: キーフレームを消すのと値を戻すのを、1 回の Undo で
        kcmds.push(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: clip.id.clone(), effects: list });
        ui.separator();
        return r.and(doc.apply_batch(kcmds).map(|_| ()));
    }
    for c in kcmds {
        r = r.and(doc.apply(c).map(|_| ()));
    }
    if !values.is_empty() {
        let at = crate::keyframe_ui::key_time(doc, clip);
        r = r.and(doc.apply_merged(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip.id.clone(), at, values }, &format!("kfx:{}", clip.id)).map(|_| ()));
    }
    if structural {
        let merge = remove.is_none() && swap.is_none();
        let cmd = Command::SetClipEffects { timeline_id: sid.clone(), clip_id: clip.id.clone(), effects: list };
        r = r.and(if merge { doc.apply_merged(cmd, &format!("fx:{}", clip.id)) } else { doc.apply(cmd) }.map(|_| ()));
    }
    ui.separator();
    r
}

/// 自己テスト（`--autotest-effects`。保存しない）: 編集拡張をオンにし、再生位置の映像のクリップに色・質感・光のエフェクトを付け、
/// 一番上に単語ごとに出る文字（3D 回転のキーフレーム・乗算）を足して撮る。
/// _1: 映像のクリップのインスペクター・プレビュー（ポスタリゼーション・グラデーションマップ・走査線・グロー）、
/// _2: 文字のインスペクター・プレビュー（単語が入って来る途中）、_3: ブラウン管のタイル（レンズ・角丸のマスク・セピア）と円柱に巻き付く文字、
/// _4: 文字の表示比率、_5: 歌詞の文字の色送り（半分まで）・グラデーション・2 重の縁取り、_6: 歌詞のスタイル「ポップ」で弾んで出る途中。
/// 終わったら true
#[allow(clippy::too_many_arguments)]
pub fn autotest_step(ctx: &egui::Context, doc: &mut Doc, stage: &mut u32, memo: &mut Vec<f64>, names: &mut Vec<String>, el: f64, at: f64, out: &std::path::Path, done: &std::sync::Arc<std::sync::atomic::AtomicBool>, focus: &mut Option<crate::layout::Panel>) -> bool {
    use std::sync::atomic::Ordering;
    let shot = |n: u32| {
        let p = out.with_file_name(format!("{}_{n}.png", out.file_stem().unwrap_or_default().to_string_lossy()));
        let d = done.clone();
        d.store(false, Ordering::Release);
        ctx.request_screenshot(move |img| {
            crate::save_png(&p, &img);
            d.store(true, Ordering::Release);
        });
    };
    let is_done = done.load(Ordering::Acquire);
    let log = |doc: &Doc, what: &str| {
        println!("autotest: [エフェクト] {what}: プレビュー {} {:.1} ms, エラー {:?}, GPU の失敗 {:?}", if doc.preview.used_gpu() { "GPU" } else { "CPU" }, doc.preview.last_ms(), doc.preview.error(), doc.preview.gpu_error());
    };
    let sid = doc.seq_id.clone();
    let fx = |kind: EffectKind, id: u32, vals: &[(&str, f64)]| {
        let mut e = VideoEffect::new(kind, id);
        for (n, v) in vals {
            e.set(n, *v);
        }
        e
    };
    let rgb = |r: u8, g: u8, b: u8| pack_rgba([r, g, b, 255]);
    match *stage {
        0 => {
            doc.set_playing(false);
            doc.seek(at);
            // 色拡張がオフなら、色を変えるエフェクトは付けられない (断られる) ことを確かめてから、色拡張をオンにする
            let probe = doc.seq().tracks.iter().filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).flat_map(|t| t.clips.iter()).next().map(|c| (c.id.clone(), c.effects.clone()));
            if let (false, Some((id, mut list))) = (doc.seq().settings.color_extended, probe) {
                list.push(VideoEffect::new(EffectKind::GradientMap, next_id(&list)));
                let r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: id, effects: list });
                println!("autotest: [エフェクト] 色拡張オフでグラデーションマップを付ける → {:?} (断られるはず)", r.map(|_| ()));
            }
            let mut st = doc.seq().settings.clone();
            st.edit_extended = true;
            st.color_extended = true;
            let r = doc.apply(Command::SetTimelineSettings { timeline_id: sid.clone(), settings: st, adjust: None });
            println!("autotest: [エフェクト] 編集拡張・色拡張をオンにする → {:?}", r.map(|_| ()));
            let (w, h) = (doc.seq().settings.width as f64, doc.seq().settings.height as f64);
            let clip = doc
                .seq()
                .tracks
                .iter()
                .filter(|t| t.kind == lemonteavideo_core::TrackKind::Video)
                .flat_map(|t| t.clips.iter())
                .find(|c| c.start.as_f64() <= at && at < c.end().as_f64() && !matches!(c.source, ClipSource::Text { .. }))
                .map(|c| c.id.clone());
            if let Some(id) = &clip {
                let list = vec![
                    fx(EffectKind::Posterize, 1, &[("levels", 4.0)]),
                    fx(EffectKind::GradientMap, 2, &[("dark", rgb(26, 40, 200)), ("mid", rgb(124, 140, 240)), ("light", rgb(244, 246, 255))]),
                    fx(EffectKind::Scanlines, 3, &[("spacing", (h / 120.0).round().max(2.0)), ("amount", 35.0)]),
                    fx(EffectKind::Glow, 4, &[("threshold", 70.0), ("radius", h / 60.0), ("intensity", 80.0)]),
                ];
                let r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: id.clone(), effects: list });
                println!("autotest: [エフェクト] 映像のクリップ {id} に 4 つ → {:?}", r.map(|_| ()));
                doc.selected = vec![id.clone()];
                doc.selected_transitions.clear();
            } else {
                println!("autotest: [エフェクト] 再生位置に映像のクリップがありません");
            }
            // 一番上に、単語ごとに横から入る文字（乗算・3D 回転）
            let r = doc.apply(Command::AddTrack { timeline_id: sid.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "歌詞".into() });
            let start = lemonteavideo_core::Rational::from_seconds_f64((at - 1.0).max(0.0), 1000).snap_to_frame(doc.seq().settings.frame_rate);
            let text = r.ok().and_then(|o| o.created.first().cloned()).and_then(|tid| {
                let style = lemonteavideo_core::TextStyle { size: (h * 0.16).round(), color: "#3A48E0".into(), outline_width: 0.0, font: "times.ttf".into(), y: h * 0.18, ..Default::default() };
                let src = ClipSource::Text { text: "Second Heaven".into(), style };
                doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source: src, start, source_in: lemonteavideo_core::Rational::ZERO, duration: lemonteavideo_core::Rational::integer(5), link: None }).ok().and_then(|o| o.created.first().cloned())
            });
            if let Some(t) = &text {
                let list = vec![fx(EffectKind::TextAnimate, 1, &[("unit", 1.0), ("progress", 0.0), ("spread", 20.0), ("move_x", w * 0.4), ("move_y", 0.0), ("flip", 90.0), ("opacity", 0.0)]), fx(EffectKind::Transform3d, 2, &[("distance", w)])];
                let mut r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: t.clone(), effects: list }).map(|_| ());
                let k = |s: f64, v: f64| lemonteavideo_core::Keyframe::new(lemonteavideo_core::Rational::from_seconds_f64(s, 1000), v);
                let p = Param::Fx(1, key_index("progress").unwrap());
                r = r.and(doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: t.clone(), param: p, keyframes: vec![k(0.2, 0.0), k(1.8, 100.0)] }).map(|_| ()));
                let p = Param::Fx(2, key_index("rot_x").unwrap());
                r = r.and(doc.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: t.clone(), param: p, keyframes: vec![k(0.0, 30.0), k(2.0, 0.0)] }).map(|_| ()));
                r = r.and(doc.apply(Command::SetClipBlend { timeline_id: sid.clone(), clip_id: t.clone(), blend: BlendMode::Multiply }).map(|_| ()));
                println!("autotest: [エフェクト] 文字 {t}: アニメーション・3D 回転・乗算 → {r:?}");
            }
            *names = clip.into_iter().chain(text).collect();
            *focus = Some(crate::layout::Panel::Inspector);
            SCROLL_HERE.store(true, Ordering::Relaxed);
            *memo = vec![el];
            *stage = 1;
        }
        1 if el > memo[0] + 6.0 => {
            log(doc, "映像のクリップ");
            shot(1);
            *stage = 2;
        }
        2 if is_done => {
            if let Some(t) = names.get(1) {
                doc.selected = vec![t.clone()];
            }
            // 単語が入って来る途中（文字のクリップの頭から 0.8 秒）
            doc.seek((at - 1.0).max(0.0) + 0.8);
            *memo = vec![el];
            *stage = 3;
        }
        3 if el > memo[0] + 4.0 => {
            log(doc, "文字");
            shot(2);
            *stage = 4;
        }
        4 if is_done => {
            let h = doc.seq().settings.height as f64;
            if let Some(id) = names.first() {
                let list = vec![
                    fx(EffectKind::GradientMap, 1, &[]),
                    fx(EffectKind::Lens, 2, &[("strength", 25.0)]),
                    fx(EffectKind::Mask, 3, &[("shape", 1.0), ("width", doc.seq().settings.width as f64 * 0.92), ("height", h * 0.88), ("roundness", 12.0), ("feather", h / 200.0)]),
                    fx(EffectKind::Tile, 4, &[("count_x", 3.0), ("count_y", 3.0)]),
                    fx(EffectKind::Scanlines, 5, &[("spacing", (h / 120.0).round().max(2.0)), ("amount", 30.0)]),
                ];
                let r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: id.clone(), effects: list });
                println!("autotest: [エフェクト] ブラウン管のタイル → {:?}", r.map(|_| ()));
            }
            if let Some(t) = names.get(1) {
                let r = doc.apply(Command::SetClipBlend { timeline_id: sid.clone(), clip_id: t.clone(), blend: BlendMode::Normal });
                let list = vec![fx(EffectKind::TextPath, 1, &[("path", 1.0), ("radius", h * 0.35), ("angle", 30.0), ("tilt", 12.0), ("distance", h * 2.0)])];
                let r = r.and(doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: t.clone(), effects: list }));
                if let Some((ti, ci)) = doc.seq().find_clip(t) {
                    let c = doc.seq().tracks[ti].clips[ci].clone();
                    if let ClipSource::Text { mut style, .. } = c.source {
                        style.color = "#FFFFFF".into();
                        style.y = 0.0;
                        style.size = (h * 0.08).round();
                        let _ = doc.apply(Command::SetClipText { timeline_id: sid.clone(), clip_id: t.clone(), text: Some("He who helps himself  ".into()), style: Some(style) });
                    }
                }
                println!("autotest: [エフェクト] 円柱に巻き付く文字 → {:?}", r.map(|_| ()));
            }
            // ブラウン管にした映像のクリップの上（文字も重なる時刻）
            doc.seek(at + 0.3);
            *memo = vec![el];
            *stage = 5;
        }
        5 if el > memo[0] + 4.0 => {
            log(doc, "ブラウン管・円柱");
            shot(3);
            *stage = 6;
        }
        6 if is_done => {
            // 表示比率: 文字を横 160%・縦 25% に（比率の形で文字を描く）。インスペクターは「表示比率」の行へ
            if let Some(t) = names.get(1) {
                let r = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: t.clone(), effects: Vec::new() });
                let tf = lemonteavideo_core::Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.6, aspect_y: 0.25 };
                let r = r.and(doc.apply(Command::SetClipTransform { timeline_id: sid.clone(), clip_id: t.clone(), transform: Some(tf) }));
                // 文字の表示比率は 100% まで: 横 160% は大きさに繰り入れて横 100%・縦 15.6% になる (`Clip::fold_text_aspect`)
                let now = doc.seq().find_clip(t).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone());
                let shown = now.as_ref().and_then(|c| c.transform.clone().map(|tf| (tf.aspect_x, tf.aspect_y, c.value_at(lemonteavideo_core::keyframe::Param::TextSize, 0.0))));
                println!("autotest: [エフェクト] 文字の表示比率 (横 160%・縦 25% → 100% 以内に繰り入れ: 横・縦・大きさ {shown:?}) → {:?}", r.map(|_| ()));
                doc.selected = vec![t.clone()];
            }
            SCROLL_HERE.store(false, Ordering::Relaxed);
            SCROLL_ASPECT.store(true, Ordering::Relaxed);
            *memo = vec![el];
            *stage = 7;
        }
        7 if el > memo[0] + 4.0 => {
            log(doc, "表示比率");
            shot(4);
            *stage = 8;
        }
        8 if is_done => {
            // 歌詞: 2 行の文字に色送り (半分まで。縁取りの色も)・グラデーション・2 重の縁取り
            let h = doc.seq().settings.height as f64;
            if let Some(t) = names.get(1) {
                let r = doc.apply(Command::SetClipTransform { timeline_id: sid.clone(), clip_id: t.clone(), transform: None });
                let list = vec![
                    fx(EffectKind::TextKaraoke, 1, &[("progress", 45.0), ("color", rgb(60, 160, 255)), ("edge", 1.0), ("edge_color", rgb(255, 255, 255)), ("feather", h / 270.0)]),
                    fx(EffectKind::TextGradient, 2, &[("start_color", rgb(255, 255, 255)), ("end_color", rgb(255, 200, 80)), ("angle", 90.0), ("span", 1.0)]),
                    fx(EffectKind::TextBorder, 3, &[("color", rgb(20, 30, 90)), ("border", h / 180.0)]),
                ];
                let r = r.and(doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: t.clone(), effects: list }));
                if let Some((ti, ci)) = doc.seq().find_clip(t) {
                    if let ClipSource::Text { mut style, .. } = doc.seq().tracks[ti].clips[ci].source.clone() {
                        style.color = "#FFFFFF".into();
                        style.outline_color = "#000000".into();
                        style.outline_width = (h / 180.0).round();
                        style.font = String::new();
                        style.size = (h * 0.075).round();
                        style.y = h * 0.3;
                        let _ = doc.apply(Command::SetClipText { timeline_id: sid.clone(), clip_id: t.clone(), text: Some("歌詞の色が左から\n変わっていく".into()), style: Some(style) });
                    }
                }
                println!("autotest: [エフェクト] 歌詞の色送り・グラデーション・2 重の縁取り → {:?}", r.map(|_| ()));
                doc.selected = vec![t.clone()];
            }
            SCROLL_ASPECT.store(false, Ordering::Relaxed);
            SCROLL_HERE.store(true, Ordering::Relaxed);
            *memo = vec![el];
            *stage = 9;
        }
        9 if el > memo[0] + 4.0 => {
            log(doc, "歌詞の色送り");
            shot(5);
            *stage = 10;
        }
        10 if is_done => {
            // 歌詞のスタイル「ポップ」を当て、1 文字ずつ弾んで出る途中 (クリップの頭から 0.45 秒) を撮る
            if let Some(t) = names.get(1).cloned() {
                let r = apply_look(doc, &t, "pop");
                println!("autotest: [エフェクト] 歌詞のスタイル「ポップ」 → {r:?}");
                if let Some((ti, ci)) = doc.seq().find_clip(&t) {
                    let start = doc.seq().tracks[ti].clips[ci].start.as_f64();
                    doc.seek(start + 0.45);
                }
            }
            *memo = vec![el];
            *stage = 11;
        }
        11 if el > memo[0] + 4.0 => {
            log(doc, "歌詞のスタイル");
            shot(6);
            *stage = 12;
        }
        12 if is_done => return true,
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

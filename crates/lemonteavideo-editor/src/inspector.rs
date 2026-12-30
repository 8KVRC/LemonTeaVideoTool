//! インスペクター: 選択中のクリップ・トラック・タイムラインの設定。
//! 数値のドラッグ中の変更は 1 回の「元に戻す」にまとまる（`apply_merged`）。

use crate::font_picker::FontPicker;
use crate::prefs::Prefs;
use crate::state::{Doc, TrSel, clip_label, tr_name};
use crate::timeline_ui::{fmt_tc, parse_tc};
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{ClipSource, MatteMode, Rational, TextAlign, TextPart, TextPartGradient, TextStyle, TextUnderline, TrackKind, TrackMatte, Transform, Transition, TransitionKind, text_parts};
use lemonteavideo_ui::icons::{self, Icon};

/// ビットパーフェクトで触れない欄の説明
pub const BP_LOCKED: &str = nt!("ビットパーフェクトのタイムラインでは使えません (素材の音のまま書き出すため。タイムライン設定の「音声の内部処理」を 32-bit float などにすると使えます)");

fn parse_color(s: &str) -> Color32 {
    let h = s.trim().trim_start_matches('#');
    let p = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(255);
    match h.len() {
        8 => Color32::from_rgba_unmultiplied(p(0), p(2), p(4), p(6)),
        _ => Color32::from_rgb(p(0), p(2), p(4)),
    }
}

fn color_hex(c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 { format!("#{r:02X}{g:02X}{b:02X}") } else { format!("#{r:02X}{g:02X}{b:02X}{a:02X}") }
}

pub fn ui(ui: &mut egui::Ui, doc: &mut Doc, msg: &mut Option<String>, fp: &mut FontPicker, prefs: &mut Prefs) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let mut r: Result<(), String> = Ok(());
        if let Some(mid) = doc.single_marker() {
            r = marker_ui(ui, doc, &mid);
        } else if let [s] = &doc.selected_transitions.clone()[..] {
            r = transition_ui(ui, doc, s);
        } else if !doc.selected_transitions.is_empty() {
            let v = doc.selected_transitions.clone();
            r = transitions_ui(ui, doc, &v);
        } else if !doc.selected_markers.is_empty() {
            // マーカーを含む複数の選択
            let (n, m) = (doc.selected.len(), doc.selected_markers.len());
            ui.heading(if n == 0 { tf!("{m} 個のマーカー") } else { tf!("{n} 個のクリップと {m} 個のマーカー") });
            ui.label(RichText::new(tr!("タイムラインでドラッグすると、まとめて動かせます")).small().weak());
            if ui.button(tr!("選択したものを削除")).clicked() {
                r = doc.delete_selected().map(|_| ());
            }
        } else {
        // 1 つだけ、またはリンクした 1 組だけを選んでいれば、クリックしたクリップの設定
        if let Some(id) = doc.inspector_clip() {
            r = clip_ui(ui, doc, &id, fp, prefs);
        } else {
        match doc.selected.len() {
            0 => match doc.selected_track.clone() {
                Some(t) => r = track_ui(ui, doc, &t),
                None => {}
            },
            n => {
                ui.heading(tf!("{n} 個のクリップ"));
                ui.label(RichText::new(tr!("どれか 1 つの端をドラッグすると、選んだクリップの長さをまとめて変えられます")).small().weak());
                if ui.button(tr!("長さを指定... (Ctrl+R)")).on_hover_text(tr!("選んでいるクリップの長さを、時刻の形 (00:00:05:00) で入れてまとめて決めます")).clicked() {
                    doc.open_length = true;
                }
                if ui.button(tr!("選択したクリップを削除")).clicked() {
                    r = doc.delete_selected().map(|_| ());
                }
                // 選んだクリップの間・端のトランジションに選び替える (タイムラインの枠で囲んで、まとめて変えられるように)
                let trs = doc.transitions_of_selected_clips();
                if !trs.is_empty()
                    && ui
                        .button(tf!("トランジションを選択 ({})", trs.len()))
                        .on_hover_text(tr!("選んでいるクリップの間と端のトランジションを選び、長さと種類をまとめて変えられるようにします"))
                        .clicked()
                {
                    doc.select_transitions(trs);
                }
                r = r.and(crate::loudness_ui::multi_section(ui, doc));
            }
        }
        }
        }
        ui.add_space(12.0);
        ui.separator();
        r = r.and(sequence_ui(ui, doc));
        if let Err(e) = r {
            *msg = Some(e);
        }
    });
}

/// 名前の見出し。長い名前は欄の幅で切る（マウスを重ねると全部出る）。切らないと欄全体が広がり、右端のボタンが見えなくなる
fn heading(ui: &mut egui::Ui, text: String) {
    ui.add(egui::Label::new(RichText::new(text).heading()).truncate());
}

fn clip_ui(ui: &mut egui::Ui, doc: &mut Doc, clip_id: &str, fp: &mut FontPicker, prefs: &mut Prefs) -> Result<(), String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Ok(()) };
    let track = doc.seq().tracks[ti].clone();
    let clip = track.clips[ci].clone();
    let sid = doc.seq_id.clone();
    let fps = doc.fps().as_f64();
    ui.horizontal(|ui| {
        if let Some(icon) = crate::state::clip_icon(&doc.editor.project, &clip.source) {
            let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            lemonteavideo_ui::icons::paint_at(ui.painter(), r.center(), 18.0, icon, ui.visuals().strong_text_color());
        }
        heading(ui, clip_label(&doc.editor.project, &clip.source));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{}  {}", track.name, tf!("{} 〜 {}", fmt_tc(clip.start.as_f64(), fps), fmt_tc(clip.end().as_f64(), fps)))).small());
        let b = egui::Button::new(RichText::new(tf!("長さ {}", fmt_tc(clip.duration.as_f64(), fps))).small()).small();
        if ui.add_enabled(!track.locked, b).on_hover_text(tr!("長さを、時刻の形 (00:00:05:00) で入れて決めます (Ctrl+R)")).clicked() {
            doc.open_length = true;
        }
    });
    // タイルに分かれた大きな素材（16K など）は、並びと全体の大きさ
    if track.kind == TrackKind::Video {
        if let ClipSource::Media { media_id, .. } = &clip.source {
            if let Some(l) = doc.editor.project.media(media_id).and_then(|m| crate::media_ui::tile_label(ui.ctx(), m)) {
                ui.label(RichText::new(l).small().weak()).on_hover_text(tr!("1 枚の映像が、このファイルの中でタイルに分かれています。読むときに 1 枚につなぎます"));
            }
        }
    }
    // リンクした組を選んでいるとき: 出しているのはクリックしたクリップの設定
    let partners = doc.selected.iter().filter(|c| c.as_str() != clip_id).count();
    if partners > 0 {
        ui.label(RichText::new(tf!("リンクしたクリップ {partners} 個も選択中。ここの設定はこのクリップだけに掛かります (ミュート・削除はリンクしたクリップにも)\n別のクリップの設定はそのクリップをクリック")).small().weak());
    }
    // サンプル単位で動かした音声クリップ: 頭がフレームの区切りから何サンプル後ろか
    if track.kind == TrackKind::Audio {
        let rem = clip.start - clip.start.snap_to_frame(doc.fps());
        if rem != Rational::ZERO {
            let n = (rem.as_f64() * doc.sample_rate() as f64).round() as i64;
            ui.label(RichText::new(tf!("頭はフレームの区切りから +{n} サンプル ({} Hz)", doc.sample_rate())).small().weak());
        }
    }
    ui.separator();
    let mut r = Ok(());

    // ---- ネスト・マルチカメラ ----
    if let ClipSource::Sequence { timeline_id, angle_id, .. } = &clip.source {
        ui.horizontal(|ui| {
            let mut mc_on = angle_id.is_some();
            if ui.checkbox(&mut mc_on, tr!("マルチカメラとして使う")).on_hover_text(tr!("オン: 映像トラックをアングルとして 1 つだけ表示\nオフ: グループ全体を合成して表示")).changed() {
                r = doc.apply(Command::SetClipMulticam { timeline_id: sid.clone(), clip_id: clip_id.into(), multicam: mc_on }).map(|_| ());
            }
            if ui.button(tr!("グループの中を開く")).on_hover_text(tr!("中身をタブで開いて編集する")).clicked() {
                let id = timeline_id.clone();
                doc.switch_seq(&id);
            }
        });
        if r.is_err() || doc.seq_id != sid {
            return r;
        }
        let angles: Vec<(String, String)> = doc.editor.project.sequence(timeline_id).filter(|_| angle_id.is_some()).map(|s| s.angles().iter().filter(|a| a.has_video).map(|a| (a.id.clone(), a.name.clone())).collect()).unwrap_or_default();
        if !angles.is_empty() {
            let cur = angles.iter().position(|a| Some(&a.0) == angle_id.as_ref()).unwrap_or(0);
            let mut sel = cur;
            egui::ComboBox::from_label(tr!("アングル")).selected_text(format!("{} {}", cur + 1, angles[cur].1)).show_ui(ui, |ui| {
                for (i, a) in angles.iter().enumerate() {
                    ui.selectable_value(&mut sel, i, format!("{} {}", i + 1, a.1));
                }
            });
            if sel != cur {
                r = doc.apply(Command::SetClipAngle { timeline_id: sid.clone(), clip_id: clip_id.into(), angle_id: angles[sel].0.clone() }).map(|_| ());
            }
            ui.label(RichText::new(tr!("1〜9 キーでアングルを切り替え: 再生中はその位置でカットを入れ、停止中は再生位置のクリップ全体を切り替えます")).small().weak());
            if let ClipSource::Sequence { audio_mode, .. } = &clip.source {
                let choices = crate::state::audio_mode_choices(&doc.editor.project, timeline_id);
                let mut sel: Option<lemonteavideo_core::MulticamAudioMode> = None;
                egui::ComboBox::from_label(tr!("音声")).selected_text(crate::state::audio_mode_label(&doc.editor.project, timeline_id, audio_mode)).show_ui(ui, |ui| {
                    for (label, m) in &choices {
                        if ui.selectable_label(m == audio_mode, label).clicked() {
                            sel = Some(m.clone());
                        }
                    }
                });
                if let Some(m) = sel {
                    r = r.and(doc.apply(Command::SetClipAudioMode { timeline_id: sid.clone(), clip_id: clip_id.into(), audio_mode: m }).map(|_| ()));
                }
                ui.label(RichText::new(tr!("このクリップだけ。再生位置から先を変えるには Shift+1〜9 (イン〜アウトがあればその区間)")).small().weak());
            }
            ui.separator();
        }
    }

    // ---- アニメーション ----
    r = r.and(crate::animation_ui::section(ui, doc, &clip));

    // ---- 文字 ----
    if let ClipSource::Text { text, style } = &clip.source {
        ui.label(RichText::new(tr!("文字")).strong());
        // 文字は拡大を使わない（大きさで調整する。`Clip::fold_text_scale`）
        let scale = 1.0;
        let screen_h = doc.seq().settings.flat_frame().1 as f64;
        // 「上」「下」に寄せてあるか: 大きさ・文字・行間などを変えても、端からの距離を保つ
        let edge = text_edge(text, style, scale, screen_h);
        // 編集拡張: キーフレームのある文字の値は再生位置の値を出し、変えるとその時刻にキーフレームを置く
        use lemonteavideo_core::keyframe::Param as KP;
        let now = crate::keyframe_ui::local_now(doc, &clip);
        let shown = clip.text_style_at(now).unwrap_or_else(|| style.clone());
        let mut t = text.clone();
        let te = text_box(ui, clip_id, text, &shown, &mut t);
        if doc.focus_text {
            te.request_focus();
            doc.focus_text = false;
        }
        let mut st: TextStyle = shown.clone();
        // 文字を打ち替えたら、要素の範囲も新しい文字に合わせてずらす。欄の中の Ctrl+Z・Ctrl+Y は文章だけを戻すので、
        // その文章だったときの要素の範囲も一緒に戻す
        let hist = text_box_id(clip_id).with("parts");
        let mut past: Vec<(String, Vec<TextPart>)> = ui.data(|d| d.get_temp(hist)).unwrap_or_default();
        if past.last().is_none_or(|h| h.0 != *text || h.1 != st.parts) {
            past.push((text.clone(), st.parts.clone()));
            if past.len() > 200 {
                past.remove(0);
            }
            ui.data_mut(|d| d.insert_temp(hist, past.clone()));
        }
        let undoing = te.has_focus() && ui.input(|i| lemonteavideo_ui::key_modifiers(i).command && (i.key_pressed(egui::Key::Z) || i.key_pressed(egui::Key::Y)));
        let was = past.iter().rev().find(|h| undoing && t != *text && h.0 == t).map(|h| h.1.clone());
        st.parts = was.unwrap_or_else(|| text_parts::follow(&st.parts, text, &t));
        let mut kcmds: Vec<Command> = Vec::new();
        // HDR のタイムライン（PQ・HLG）では、文字の明るさ（白の nits）を決められる
        let hdr = matches!(doc.seq().settings.color_space, lemonteavideo_core::ColorSpace::Bt2020Pq | lemonteavideo_core::ColorSpace::Bt2020Hlg);
        let d: &Doc = doc;
        let mut kb = |ui: &mut egui::Ui, p: KP| {
            if let Some(c) = crate::keyframe_ui::key_button(ui, d, &clip, p) {
                kcmds.push(c);
            }
        };
        let picked = picked_chars(ui.ctx(), clip_id, t.chars().count());
        part_rows(ui, &mut st, &t, picked, &mut kb);
        egui::Grid::new("text-style").num_columns(2).show(ui, |ui| {
            fp.rows(ui, &mut st);
            ui.label(tr!("大きさ"));
            ui.horizontal(|ui| {
                ui.add(crate::edit_widgets::value(&mut st.size, 4.0..=4000.0).speed(1.0).suffix(" px"));
                kb(ui, KP::TextSize);
            });
            ui.end_row();
            ui.label(tr!("色"));
            ui.horizontal(|ui| {
                let mut c = parse_color(&st.color);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    st.color = color_hex(c);
                }
                kb(ui, KP::TextColor);
            });
            ui.end_row();
            if hdr {
                brightness_row(ui, &mut st);
            }
            ui.label(tr!("縁取り"));
            ui.horizontal(|ui| {
                let mut c = parse_color(&st.outline_color);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    st.outline_color = color_hex(c);
                }
                kb(ui, KP::OutlineColor);
                ui.add(crate::edit_widgets::value(&mut st.outline_width, 0.0..=100.0).speed(0.2).suffix(" px"));
                kb(ui, KP::OutlineWidth);
            });
            ui.end_row();
            shadow_rows(ui, &mut st, &mut kb);
            underline_rows(ui, &mut st, &t, style.size);
            ui.label(tr!("向き"));
            ui.horizontal(|ui| {
                ui.radio_value(&mut st.vertical, false, tr!("横書き"));
                ui.radio_value(&mut st.vertical, true, tr!("縦書き")).on_hover_text(
                    tr!("行を縦の列にして右から左へ並べます。英数字は横に寝かせ、句読点・かっこ・長音は縦書きの形にします。揃えは列の中の上・中央・下、行間は列の間隔、色送りは上から進みます"),
                );
            });
            ui.end_row();
            ui.label(tr!("揃え"));
            ui.horizontal(|ui| {
                // 縦書きは列の中の上・中央・下
                let (a, b) = if st.vertical { (tr!("上"), tr!("下")) } else { (tr!("左"), tr!("右")) };
                ui.radio_value(&mut st.align, TextAlign::Left, a);
                ui.radio_value(&mut st.align, TextAlign::Center, tr!("中央"));
                ui.radio_value(&mut st.align, TextAlign::Right, b);
            });
            ui.end_row();
            if !st.vertical {
                ui.label(tr!("縦の中心")).on_hover_text(tr!("位置 y に来る所。行の高さ = 行の上端〜下端の真ん中。見た目 = 描かれた字の上端〜下端の真ん中 (数字・大文字だけの文字を真ん中に置くとき)"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut st.v_center, lemonteavideo_core::TextVCenter::Line, tr!("行の高さ"));
                    ui.radio_value(&mut st.v_center, lemonteavideo_core::TextVCenter::Ink, tr!("見た目"));
                });
                ui.end_row();
            }
            ui.label(tr!("位置"));
            ui.horizontal(|ui| {
                pos_drag(ui, &mut st.x, "x ");
                pos_drag(ui, &mut st.y, "y ");
            });
            ui.end_row();
            ui.label(tr!("行間"));
            ui.horizontal(|ui| {
                ui.add(crate::edit_widgets::value(&mut st.line_height, 0.5..=4.0).speed(0.01));
                kb(ui, KP::LineHeight);
            });
            ui.end_row();
        });
        fp.window(ui.ctx(), &mut st, prefs);
        let mut preset = false;
        ui.horizontal(|ui| {
            for (label, e) in [(tr!("上"), Some(Edge::Top)), (tr!("中央"), None), (tr!("下 (字幕位置)"), Some(Edge::Bottom))] {
                if ui.small_button(label).clicked() {
                    st.x = 0.0;
                    st.y = e.map(|e| preset_y(&t, &st, scale, screen_h, e)).unwrap_or(0.0);
                    preset = true;
                }
            }
        })
        .response
        .on_hover_text(tr!("上・下は、文字の大きさに合わせて画面の端から少し離して置きます。そのあと大きさや文字を変えても、端からの距離を保ちます"));
        let text_changed = t != *text;
        let shape = |x: &TextStyle| TextStyle { x: 0.0, y: 0.0, ..x.clone() };
        if let (false, Some(e)) = (preset, edge) {
            if (text_changed || shape(&st) != shape(&shown)) && st.y == shown.y {
                st.y = preset_y(&t, &st, scale, screen_h, e);
            }
        }
        // キーフレームのある値: 変えたものは再生位置にキーフレームを置き、固定の値（保存するスタイル）は元のまま
        let mut values: Vec<(KP, f64)> = Vec::new();
        for p in KP::text_params(style) {
            // 外した要素・グラデーションの値はそのまま（いっしょにキーフレームも消える）
            if clip.is_animated(p) && p.in_style(&st) {
                let (a, b) = (p.text_value(&shown), p.text_value(&st));
                if a != b {
                    values.push((p, p.limit(b)));
                }
                p.set_text_value(&mut st, p.text_value(style));
            }
        }
        for c in kcmds {
            r = r.and(doc.apply(c).map(|_| ()));
        }
        if !values.is_empty() {
            let at = crate::keyframe_ui::key_time(doc, &clip);
            r = r.and(doc.apply_merged(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip_id.into(), at, values }, &format!("kfv:{clip_id}")).map(|_| ()));
        }
        let new_text = text_changed.then(|| t.clone());
        // 決まった位置へ: 以前のプレビューでのドラッグ (変形の位置) が残っていると足されてずれるので、いっしょに 0 に戻す
        let moved = clip.transform.as_ref().filter(|t| t.x != 0.0 || t.y != 0.0);
        if let (true, Some(tf)) = (preset, moved) {
            let tf = Transform { x: 0.0, y: 0.0, ..tf.clone() };
            r = r.and(
                doc.apply_batch(vec![
                    Command::SetClipText { timeline_id: sid.clone(), clip_id: clip_id.into(), text: new_text, style: Some(st.clone()) },
                    Command::SetClipTransform { timeline_id: sid.clone(), clip_id: clip_id.into(), transform: Some(tf) },
                ])
                .map(|_| ()),
            );
        } else if text_changed || st != *style {
            let key = if text_changed { format!("text:{clip_id}") } else { format!("style:{clip_id}") };
            let style = (st != *style).then_some(st);
            r = r.and(doc.apply_merged(Command::SetClipText { timeline_id: sid.clone(), clip_id: clip_id.into(), text: new_text, style }, &key).map(|_| ()));
        }
        ui.separator();
    }

    // ---- VR: VR のタイムラインでは、空間に置く向き・大きさ（VR の映像では、正面と水平）、普通のタイムラインでは VR の切り出し
    // （VR の映像のクリップだけに出る）。向きがいちばんよく使うものなので、先頭に ----
    if track.kind == TrackKind::Video {
        r = r.and(match crate::vr_space::section(ui, doc, &clip) {
            Some(v) => v,
            None => crate::vr_ui::section(ui, doc, &clip),
        });
    }

    // ---- 位置・サイズ（映像トラック） ----
    if track.kind == TrackKind::Video {
        ui.label(RichText::new(tr!("位置・サイズ")).strong());
        // 編集拡張: キーフレームのある値は再生位置の値を出し、変えるとその時刻にキーフレームを置く
        let now = crate::keyframe_ui::local_now(doc, &clip);
        let tf0 = clip.transform_at(now).unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        let mut tf = tf0.clone();
        let mut kcmds: Vec<Command> = Vec::new();
        use lemonteavideo_core::keyframe::Param as KP;
        let mut scale_pct = tf.scale * 100.0;
        let mut opacity_pct = tf.opacity * 100.0;
        // 実際に操作されたときだけ反映する（% との変換の丸め誤差で毎フレーム「変更」にならないように）
        let mut changed = false;
        let mut shape_cmd: Option<Command> = None;
        egui::Grid::new("transform").num_columns(2).show(ui, |ui| {
            ui.label(tr!("位置"));
            ui.horizontal(|ui| {
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, &clip, KP::X));
                changed |= pos_drag(ui, &mut tf.x, "x ");
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, &clip, KP::Y));
                changed |= pos_drag(ui, &mut tf.y, "y ");
            });
            ui.end_row();
            // 文字は拡大を使わない（引き伸ばすとぼやけるので、「文字」の大きさで調整する。プレビューの四隅も大きさを変える）
            // SVG は拡大の代わりに大きさ (画素。縦横比はそのまま)。表示する大きさで描き直すので粗くならない
            let svg_size = match &clip.source {
                ClipSource::Media { media_id, .. } => doc.editor.project.media(media_id).filter(|m| crate::state::is_vector_image(m)).and_then(|m| m.info.as_ref()?.video.as_ref().map(|v| (v.width as f64, v.height as f64))),
                _ => None,
            }
            .filter(|(w, h)| *w > 0.0 && *h > 0.0);
            if let Some((sw, sh)) = svg_size {
                ui.label(tr!("大きさ"));
                ui.horizontal(|ui| {
                    let (mut w, mut h) = ((sw * tf.scale).round(), (sh * tf.scale).round());
                    let rw = ui.add(crate::edit_widgets::value(&mut w, 1.0..=16384.0).speed(1.0).suffix(" px")).on_hover_text(tr!("幅。高さは縦横比を保って変わる"));
                    ui.label("x");
                    let rh = ui.add(crate::edit_widgets::value(&mut h, 1.0..=16384.0).speed(1.0).suffix(" px")).on_hover_text(tr!("高さ。幅は縦横比を保って変わる"));
                    if rw.changed() {
                        tf.scale = w / sw;
                        changed = true;
                    } else if rh.changed() {
                        tf.scale = h / sh;
                        changed = true;
                    }
                });
                ui.end_row();
            } else if !matches!(clip.source, ClipSource::Text { .. }) {
                ui.label(tr!("拡大"));
                ui.horizontal(|ui| {
                    kcmds.extend(crate::keyframe_ui::key_button(ui, doc, &clip, KP::Scale));
                    if ui.add(crate::edit_widgets::value(&mut scale_pct, 1.0..=2000.0).speed(0.5).suffix(" %")).changed() {
                        tf.scale = scale_pct / 100.0;
                        changed = true;
                    }
                });
                ui.end_row();
            }
            ui.label(tr!("回転"));
            ui.horizontal(|ui| {
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, &clip, KP::Rotation));
                changed |= ui.add(egui::DragValue::new(&mut tf.rotation_deg).speed(0.5).suffix(" °")).changed();
            });
            ui.end_row();
            ui.label(tr!("不透明度"));
            ui.horizontal(|ui| {
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, &clip, KP::Opacity));
                if ui.add(crate::edit_widgets::slider(&mut opacity_pct, 0.0..=100.0).suffix(" %")).changed() {
                    tf.opacity = opacity_pct / 100.0;
                    changed = true;
                }
            });
            ui.end_row();
            // 表示比率: 横・縦だけ伸び縮み（文字は比率の形で文字そのものを描く）
            changed |= crate::transform_ui::aspect_row(ui, doc, &clip, &mut tf, &mut kcmds);
            // 文字: 見た目の横幅・高さ（片方だけ変える。大きさ・表示比率を自動で直す）
            shape_cmd = crate::transform_ui::text_shape_row(ui, doc, &clip, &tf0);
        });
        for c in kcmds {
            r = r.and(doc.apply(c).map(|_| ()));
        }
        if let Some(c) = shape_cmd.filter(|_| !changed) {
            r = r.and(doc.apply_merged(c, &format!("tshape:{clip_id}")).map(|_| ()));
        }
        if changed {
            let cmd = crate::keyframe_ui::transform_cmd(doc, clip_id, &tf0, tf.clone());
            r = r.and(doc.apply_merged(cmd, &format!("tf:{clip_id}")).map(|_| ()));
        }
        if any_transform_keys(&clip) {
            let weak = ui.visuals().weak_text_color();
            lemonteavideo_ui::icons::label(ui, lemonteavideo_ui::icons::Icon::Keyframe, Some(weak), RichText::new(tr!("の付いた値は、再生位置の値です。変えると再生位置にキーフレームを置きます")).small().weak());
        }
        // 拡大は素材の解像度が基準（100% = 素材の 1 画素がタイムラインの 1 画素）。画面に合わせる大きさをボタンで
        let at = Rational::from_seconds_on_grid(doc.position(), doc.fps()).max(clip.start).min(clip.end());
        let size = crate::transform_ui::source_size(&doc.editor.project, &clip, at);
        let mut fit: Option<f64> = None;
        ui.horizontal_wrapped(|ui| {
            if let Some((w, h)) = size {
                let s = doc.seq().settings.clone();
                let (kw, kh) = (s.width as f64 / w, s.height as f64 / h);
                if ui.small_button(tr!("画面に収める")).on_hover_text(tr!("素材全体が画面に入る大きさにします (中央に置く)")).clicked() {
                    fit = Some(kw.min(kh));
                }
                if ui.small_button(tr!("画面を埋める")).on_hover_text(tr!("画面に隙間ができない大きさにします (はみ出した所は切れる。中央に置く)")).clicked() {
                    fit = Some(kw.max(kh));
                }
            }
            let moved = clip.transform.is_some() || clip.keyframes.keys().any(|k| k.is_transform());
            if moved && ui.small_button(tr!("位置・サイズなどを元に戻す")).on_hover_text(tr!("中央に置き、拡大を 100% (素材の解像度どおり) にします。\n回転・不透明度・表示比率も元に戻し、これらのキーフレームも消します")).clicked() {
                r = r.clone().and(doc.apply(Command::SetClipTransform { timeline_id: sid.clone(), clip_id: clip_id.into(), transform: None }).map(|_| ()));
            }
        });
        if let Some(k) = fit {
            let t = Transform { x: 0.0, y: 0.0, scale: (k * 1e6).round() / 1e6, ..tf.clone() };
            let cmd = crate::keyframe_ui::transform_cmd(doc, clip_id, &tf0, t);
            r = r.and(doc.apply(cmd).map(|_| ()));
        }
        let is_svg = matches!(&clip.source, ClipSource::Media { media_id, .. } if doc.editor.project.media(media_id).is_some_and(crate::state::is_vector_image));
        if is_svg {
            ui.label(RichText::new(tr!("SVG は表示する大きさで描き直すので、大きくしても粗くなりません")).small().weak());
        } else if doc.editor.project.floats(doc.seq(), &clip) {
            ui.label(RichText::new(tr!("拡大 100% で、上の「VR の置き方」の大きさになります。位置は、その画面の中でのずれです")).small().weak());
        } else if clip.reframed() {
            ui.label(RichText::new(tr!("拡大 100% で、VR から切り出した画面がちょうど画面いっぱいになります")).small().weak());
        } else if size.is_some() {
            ui.label(RichText::new(tr!("拡大は素材の解像度が基準 (100% = 素材の 1 画素がタイムラインの 1 画素)")).small().weak());
        }
        ui.separator();
    }

    // ---- 速度 ---- (ビットパーフェクトでは音声のクリップの速度は変えられない。`Doc::bp_filter`)
    let speed_locked = track.kind == TrackKind::Audio && doc.is_bitperfect(&doc.seq_id);
    let sr = ui.add_enabled_ui(!speed_locked, |ui| crate::speed_ui::section(ui, doc, &clip, track.kind));
    sr.response.on_disabled_hover_text(lemonteavideo_i18n::tr(BP_LOCKED));
    r = r.and(sr.inner);

    // ---- 手ブレ補正（映像の素材・マルチカメラ） ----
    if track.kind == TrackKind::Video {
        r = r.and(crate::stabilize_ui::section(ui, doc, &clip));
    }

    // ---- クロマキー（映像。色拡張がオフでも使える） ----
    if track.kind == TrackKind::Video {
        r = r.and(crate::key_ui::section(ui, doc, &clip));
    }

    // ---- 色補正（映像。色拡張がオンのとき） ----
    if track.kind == TrackKind::Video {
        r = r.and(crate::color_ui::section(ui, doc, &clip));
    }

    // ---- 合成モード・映像のエフェクト（映像） ----
    if track.kind == TrackKind::Video {
        r = r.and(crate::effects_ui::section(ui, doc, &clip));
    }

    // ---- 音量 ----
    // 静止画（フレームを止めたクリップ）は音を出さないので出さない
    let has_audio = !clip.freeze && (track.kind == TrackKind::Audio || matches!(clip.source, ClipSource::Sequence { .. }));
    if has_audio {
        ui.label(RichText::new(tr!("音量")).strong());
        let g0 = clip.gain_at(crate::keyframe_ui::local_now(doc, &clip));
        let mut g = g0;
        let mut kc = None;
        // ビットパーフェクトでは音量を変えられない (0 dB のまま。`Doc::bp_filter`)
        let bp_audio = doc.is_bitperfect(&sid);
        ui.horizontal(|ui| {
            // 幅が足りなくても「ミュート」を折り返さない
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            ui.add_enabled_ui(!bp_audio, |ui| {
                kc = crate::keyframe_ui::key_button(ui, doc, &clip, lemonteavideo_core::keyframe::Param::Volume);
            });
            ui.add_enabled(!clip.muted && !bp_audio, crate::edit_widgets::slider(&mut g, -40.0..=20.0).suffix(" dB")).on_disabled_hover_text(if bp_audio { lemonteavideo_i18n::tr(BP_LOCKED) } else { "" });
            let mut m = clip.muted;
            if ui.checkbox(&mut m, tr!("ミュート")).on_hover_text(tr!("音量の設定は残したまま音を出さない (リンクしたクリップにも)")).changed() {
                r = r.clone().and(doc.apply(Command::SetClipMute { timeline_id: sid.clone(), clip_ids: doc.linked_with(clip_id), muted: m }).map(|_| ()));
            }
        });
        if let Some(c) = kc {
            r = r.and(doc.apply(c).map(|_| ()));
        } else if g != g0 {
            let cmd = if clip.is_animated(lemonteavideo_core::keyframe::Param::Volume) {
                crate::keyframe_ui::value_cmd(doc, &clip, lemonteavideo_core::keyframe::Param::Volume, g)
            } else {
                Command::SetClipGain { timeline_id: sid.clone(), clip_id: clip_id.into(), gain_db: g }
            };
            r = r.and(doc.apply_merged(cmd, &format!("gain:{clip_id}")).map(|_| ()));
        }
        // チャンネルの割り当て（タイムラインの設定のチャンネルの並びへ）
        let st = &doc.seq().settings;
        let bp = st.audio_processing == lemonteavideo_core::AudioProcessing::BitPerfect;
        let layout = st.audio_layout;
        let mut cm = clip.channel_map;
        // パンで置いているときは使わないので出さない
        if clip.pan.is_none() {
            ui.add_enabled_ui(!bp, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr!("チャンネルの割り当て"));
                    ui.radio_value(&mut cm, lemonteavideo_core::ChannelMap::Auto, tr!("自動"))
                        .on_hover_text(tf!("標準の変換で {} にする (ステレオ → 5.1 は L / R に、5.1 → ステレオは C とサラウンドを -3 dB で L / R に混ぜて LFE は捨てる)", layout.label()));
                    ui.radio_value(&mut cm, lemonteavideo_core::ChannelMap::Direct, tr!("そのまま"))
                        .on_hover_text(tf!("素材の 1ch 目をタイムラインの 1ch 目 ({}) に…と番号どおりに入れる。余ったチャンネルは捨て、足りない分は無音", layout.channel_names()[0]));
                })
                .response
                .on_disabled_hover_text(tr!("ビットパーフェクトでは素材のチャンネルのまま書き出します"));
            });
        }
        // パン（音声トラックの素材のクリップ）
        r = r.and(crate::pan_ui::section(ui, doc, &clip, &track));
        if cm != clip.channel_map {
            r = r.and(doc.apply(Command::SetClipChannelMap { timeline_id: sid.clone(), clip_ids: vec![clip_id.to_string()], channel_map: cm }).map(|_| ()));
        }
        if track.kind == TrackKind::Audio {
            if let Some(lg) = doc.loud.gain(clip_id).filter(|_| clip.loudness.is_some() && !clip.muted) {
                ui.label(RichText::new(tf!("ラウドネスの分 {lg:+.1} dB を合わせて {:+.1} dB", g + lg)).small().weak());
            }
            let bp = doc.is_bitperfect(&sid);
            let lr = ui.add_enabled_ui(!bp, |ui| crate::loudness_ui::section(ui, doc, clip_id, clip.loudness));
            lr.response.on_disabled_hover_text(lemonteavideo_i18n::tr(BP_LOCKED));
            r = r.and(lr.inner);
        }
        ui.separator();
    }

    // ---- プラグインのエフェクト ----
    r = r.and(crate::plugin_ui::clip_section(ui, doc, &clip, &track));
    ui.separator();
    if ui.button(tr!("クリップを削除")).clicked() {
        r = r.and(doc.delete_selected().map(|_| ()));
    }
    r
}

/// トランジションの種類の一覧（自作のものも）。押したものを返す
fn kind_list(ui: &mut egui::Ui, doc: &Doc, audio: bool, cur: Option<TransitionKind>) -> Option<TransitionKind> {
    let mut new = None;
    let list: &[(TransitionKind, &str)] = if audio { &TransitionKind::AUDIO } else { &TransitionKind::VIDEO };
    for (k, name) in list {
        if [TransitionKind::DECOR[0], TransitionKind::STAGE[0], TransitionKind::FRUIT[0]].contains(k) {
            ui.separator();
        }
        if ui.selectable_label(cur == Some(*k), lemonteavideo_i18n::tr(name)).clicked() {
            new = Some(*k);
        }
    }
    crate::own_tr::beside(doc.path.as_deref());
    let own = if audio || doc.seq().settings.vr.is_vr() { Vec::new() } else { crate::own_tr::entries(&doc.editor.project, crate::own_tr::Sort::Transition) };
    if !own.is_empty() {
        ui.separator();
    }
    for e in own {
        let k = TransitionKind::Animation(e.name);
        if ui.selectable_label(cur == Some(k), k.label()).clicked() {
            new = Some(k);
        }
    }
    new
}

/// 選択中のトランジション: 長さと削除
fn transition_ui(ui: &mut egui::Ui, doc: &mut Doc, s: &TrSel) -> Result<(), String> {
    let Some(tr) = doc.transition_of(s) else {
        doc.selected_transitions.clear();
        return Ok(());
    };
    let f = doc.fps();
    let fps = f.as_f64();
    ui.heading(tr_name(s.audio));
    let at_cut = doc.seq().find_clip(&s.clip).is_some_and(|(ti, ci)| {
        let t = &doc.seq().tracks[ti];
        s.head && ci > 0 && t.clips[ci - 1].end() == t.clips[ci].start
    });
    ui.label(RichText::new(match (at_cut, s.head) {
        (true, _) => tr!("切れ目を中心に、前後に同じ長さずつかかります"),
        (false, true) => tr!("クリップの頭のフェードイン"),
        (false, false) => tr!("クリップの末尾のフェードアウト"),
    }).small().weak());
    let mut r = Ok(());
    ui.horizontal(|ui| {
        ui.label(tr!("種類"));
        let combo = egui::ComboBox::from_id_salt("tr-kind").width(180.0).selected_text(tr.kind.label());
        let list = |ui: &mut egui::Ui| kind_list(ui, doc, s.audio, Some(tr.kind));
        let new = if tr.kind.own().is_some() { crate::edit_widgets::combo_beside(ui, tr!("開いて描く"), 180.0, combo, list) } else { combo.show_ui(ui, list) }.inner.flatten();
        if let Some(k) = new.filter(|k| *k != tr.kind) {
            r = doc.change_kind(std::slice::from_ref(s), k);
        }
        if let Some(id) = tr.kind.own().filter(|id| doc.editor.project.animation(id).is_some()) {
            if ui.button(tr!("開いて描く")).on_hover_text(tr!("このトランジションのアニメーションを開く (トランジションのダブルクリックでも)")).clicked() {
                doc.open_animation = Some((id.into(), None));
            }
        }
    });
    ui.label(RichText::new(tr!("エフェクトの一覧からトランジションをドラッグして置き換えることもできます")).small().weak());
    let max = doc.transition_limit(s);
    let mut frames = tr.duration.to_frames_round(f);
    ui.horizontal(|ui| {
        ui.label(tr!("長さ"));
        let max_frames = ((max * fps + 1e-6).floor() as i64).max(1);
        let resp = ui.add(crate::edit_widgets::value(&mut frames, 1..=max_frames).speed(0.3).suffix(tr!(" フレーム")));
        ui.label(RichText::new(tf!("({:.2} 秒)", frames as f64 / fps)).weak());
        if resp.changed() {
            let d = Rational::from_frames(frames, f);
            r = doc.set_transition(s, Some(Transition { kind: tr.kind, duration: d }), Some(&format!("trlen:{}:{}:{}", s.clip, s.audio, s.head)));
        }
    });
    ui.label(RichText::new(tr!("タイムラインで箱の端をドラッグしても変えられます")).small().weak());
    if !s.audio {
        r = r.and(crate::vr_space::transition_section(ui, doc, tr.kind));
    }
    ui.separator();
    if ui.button(tr!("削除")).clicked() {
        r = r.and(doc.set_transition(s, None, None));
        doc.selected_transitions.clear();
    }
    r
}

/// 選択中の複数のトランジション: 種類（映像・音声ごと）・長さ・削除をまとめて
fn transitions_ui(ui: &mut egui::Ui, doc: &mut Doc, sels: &[TrSel]) -> Result<(), String> {
    let now: Vec<(&TrSel, Transition)> = sels.iter().filter_map(|s| Some((s, doc.transition_of(s)?))).collect();
    // 「元に戻す」などで全部なくなった
    if now.is_empty() {
        doc.selected_transitions.clear();
        return Ok(());
    }
    let f = doc.fps();
    let mut r = Ok(());
    ui.heading(tf!("{} 個のトランジション", now.len()));
    ui.label(RichText::new(tr!("ここで変えると、選んでいるものすべてに掛かります")).small().weak());
    let both = now.iter().any(|t| t.0.audio) && now.iter().any(|t| !t.0.audio);
    for audio in [false, true] {
        let mut kinds = now.iter().filter(|t| t.0.audio == audio).map(|t| t.1.kind);
        let Some(first) = kinds.next() else { continue };
        let cur = kinds.all(|k| k == first).then_some(first);
        ui.horizontal(|ui| {
            ui.label(match (both, audio) {
                (false, _) => tr!("種類"),
                (true, false) => tr!("映像の種類"),
                (true, true) => tr!("音声の種類"),
            });
            let new = egui::ComboBox::from_id_salt(("tr-kinds", audio)).width(180.0).selected_text(cur.map(|k| k.label()).unwrap_or(tr!("混在"))).show_ui(ui, |ui| kind_list(ui, doc, audio, cur)).inner.flatten();
            if let Some(k) = new {
                let own: Vec<TrSel> = now.iter().filter(|(s, _)| s.audio == audio).map(|(s, _)| (*s).clone()).collect();
                r = doc.change_kind(&own, k);
            }
        });
    }
    // 長さ: 出すのは一番長いもの。前後のクリップが短くて同じ長さにできないものは、それぞれ入る長さまで
    let lens: Vec<(i64, i64)> = now.iter().map(|(s, t)| (t.duration.to_frames_round(f), doc.transition_max_frames(s))).collect();
    let (min, max) = (lens.iter().map(|l| l.0).min().unwrap_or(1), lens.iter().map(|l| l.0).max().unwrap_or(1));
    let limit = lens.iter().map(|l| l.1).max().unwrap_or(1);
    let mut set = None;
    ui.horizontal(|ui| {
        ui.label(tr!("長さ"));
        let mut frames = max;
        let resp = ui.add(crate::edit_widgets::value(&mut frames, 1..=limit).speed(0.3).suffix(tr!(" フレーム")));
        ui.label(RichText::new(tf!("({:.2} 秒)", frames as f64 / f.as_f64())).weak());
        if resp.changed() {
            set = Some((frames, Some(format!("trlens:{sels:?}"))));
        }
    });
    if min != max {
        ui.label(RichText::new(tf!("今の長さは {min}〜{max} フレーム")).small().weak());
        // 出している長さにそろえる (値を変えずに Enter を押しても変更にならないので)
        if lens.iter().any(|(l, m)| *l != max.min(*m)) && ui.button(tf!("{max} フレームにそろえる")).clicked() {
            set = Some((max, None));
        }
    }
    if lens.iter().any(|(_, m)| *m < max) {
        ui.label(RichText::new(tr!("前後のクリップが短いものは、入る長さまでになります")).small().weak());
    }
    if let Some((frames, merge)) = set {
        let d = Rational::from_frames(frames, f);
        r = r.and(doc.edit_transitions(sels, |_, t| Some(Transition { duration: d, ..t }), merge.as_deref()).map(|_| ()));
    }
    ui.label(RichText::new(tr!("タイムラインで箱の端をドラッグしても、まとめて変えられます")).small().weak());
    ui.separator();
    if ui.button(tr!("選択したトランジションを削除")).clicked() {
        r = r.and(doc.delete_selected().map(|_| ()));
    }
    r
}

fn marker_ui(ui: &mut egui::Ui, doc: &mut Doc, marker_id: &str) -> Result<(), String> {
    let Some(m) = doc.seq().markers.iter().find(|m| m.id == marker_id).cloned() else {
        doc.selected_markers.clear();
        return Ok(());
    };
    let sid = doc.seq_id.clone();
    let fps = doc.fps().as_f64();
    let edit = |name: Option<String>, comment: Option<String>, color: Option<String>, chapter: Option<bool>| Command::EditMarker {
        timeline_id: sid.clone(),
        marker_id: marker_id.into(),
        name,
        comment,
        color,
        time: None,
        chapter,
        duration: None,
    };
    let set_duration = |d: Rational| Command::EditMarker {
        timeline_id: sid.clone(),
        marker_id: marker_id.into(),
        name: None,
        comment: None,
        color: None,
        time: None,
        chapter: None,
        duration: Some(d),
    };
    let mut r = Ok(());
    ui.heading(tr!("マーカー"));
    ui.label(RichText::new(tf!("{}  (目盛りのマーカーをドラッグで移動)", fmt_tc(m.time.as_f64(), fps))).small());
    // 範囲: 長さ (ドラッグ・入力) と、再生位置をアウトにするボタン。
    // マーカーの置き方の設定に合わせ、フレーム単位ならフレーム、秒単位 (既定) なら 1 秒ずつ
    ui.label(tr!("範囲"));
    ui.horizontal(|ui| {
        let fr = doc.fps();
        let frames_mode = doc.marker_frames;
        let to_time = move |v: i64| if frames_mode { Rational::from_frames(v, fr) } else { Rational::integer(v) };
        let mut units = if frames_mode { m.duration.to_frames_round(fr) } else { m.duration.as_f64().round() as i64 };
        let resp = ui.add(
            crate::edit_widgets::value(&mut units, 0..=i64::MAX)
                .speed(if frames_mode { 0.25 } else { 0.05 })
                .custom_formatter(|v, _| fmt_tc(to_time(v as i64).as_f64(), fps))
                .custom_parser(|s| parse_tc(s, fps, 0.0).map(|t| if frames_mode { (t * fps).round() } else { t.round() })),
        )
        .on_hover_text(if frames_mode { tr!("長さ (時:分:秒:フレーム)。0 は時点だけのマーカー") } else { tr!("長さ (1 秒単位。環境設定の「マーカーをフレーム単位で置く」をオンにするとフレーム単位)。0 は時点だけのマーカー") });
        if resp.changed() {
            r = doc.apply_merged(set_duration(to_time(units.max(0))), &format!("mdur:{marker_id}")).map(|_| ());
        }
        if !m.duration.is_negative() && m.duration != Rational::ZERO {
            ui.label(RichText::new(tf!("アウト {}", fmt_tc(m.end().as_f64(), fps))).small());
        }
    });
    ui.horizontal(|ui| {
        // マーカーを置くときと同じ: フレーム単位ならそのフレーム、秒単位なら秒の頭
        let pos = doc.marker_time(doc.position());
        if ui.add_enabled(pos > m.time, egui::Button::new(tr!("再生位置をアウトにする"))).on_hover_text(tr!("マーカーから再生位置までを範囲にする")).clicked() {
            r = doc.apply(set_duration(pos - m.time)).map(|_| ());
        }
        if ui.add_enabled(m.duration != Rational::ZERO, egui::Button::new(tr!("範囲をなくす"))).clicked() {
            r = doc.apply(set_duration(Rational::ZERO)).map(|_| ());
        }
    });
    ui.label(tr!("名前"));
    let mut name = m.name.clone();
    if ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY)).changed() {
        r = doc.apply_merged(edit(Some(name), None, None, None), &format!("mname:{marker_id}")).map(|_| ());
    }
    ui.label(tr!("色"));
    ui.horizontal_wrapped(|ui| {
        for (key, rgb) in lemonteavideo_core::MARKER_COLORS {
            let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
            let cur = m.color.as_deref().unwrap_or("yellow") == *key;
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
            ui.painter().rect_filled(rect.shrink(3.0), 4.0, col);
            if cur {
                ui.painter().rect_stroke(rect.shrink(1.0), 5.0, egui::Stroke::new(2.0, Color32::WHITE), egui::StrokeKind::Inside);
            }
            if resp.on_hover_text(*key).clicked() && !cur {
                r = doc.apply(edit(None, None, Some(key.to_string()), None)).map(|_| ());
            }
        }
    });
    ui.label(tr!("コメント"));
    let mut comment = m.comment.clone();
    if ui.add(egui::TextEdit::multiline(&mut comment).desired_rows(2).desired_width(f32::INFINITY)).changed() {
        r = doc.apply_merged(edit(None, Some(comment), None, None), &format!("mcomment:{marker_id}")).map(|_| ());
    }
    let mut chapter = m.chapter;
    if ui.checkbox(&mut chapter, tr!("チャプターとして書き出す")).changed() {
        r = doc.apply(edit(None, None, None, Some(chapter))).map(|_| ());
    }
    ui.horizontal(|ui| {
        if ui.button(tr!("この位置へ移動")).clicked() {
            doc.seek(m.time.as_f64());
        }
        if ui.button(tr!("マーカーを削除")).clicked() {
            r = doc.apply(Command::RemoveMarker { timeline_id: doc.seq_id.clone(), marker_id: marker_id.into() }).map(|_| ());
            doc.selected_markers.clear();
        }
    });
    r
}

fn track_ui(ui: &mut egui::Ui, doc: &mut Doc, track_id: &str) -> Result<(), String> {
    let Some(t) = doc.seq().track(track_id).cloned() else { return Ok(()) };
    let sid = doc.seq_id.clone();
    let mut r = Ok(());
    heading(ui, tf!("トラック: {}", t.name));
    let mut name = t.name.clone();
    if ui.add(egui::TextEdit::singleline(&mut name).desired_width(160.0)).changed() {
        r = doc.apply_merged(Command::SetTrack { timeline_id: sid.clone(), track_id: track_id.into(), name: Some(name), muted: None, gain_db: None }, &format!("tname:{track_id}")).map(|_| ());
    }
    let mut muted = t.muted;
    if ui.checkbox(&mut muted, if t.kind == TrackKind::Video { tr!("非表示") } else { tr!("ミュート") }).changed() {
        r = r.and(doc.apply(Command::SetTrack { timeline_id: sid.clone(), track_id: track_id.into(), name: None, muted: Some(muted), gain_db: None }).map(|_| ()));
    }
    let mut g = t.gain_db;
    ui.add(crate::edit_widgets::slider(&mut g, lemonteavideo_core::TRACK_GAIN_DB.0..=lemonteavideo_core::TRACK_GAIN_DB.1).text(tr!("音量")).suffix(" dB"));
    if g != t.gain_db {
        r = r.and(doc.apply_merged(Command::SetTrack { timeline_id: sid.clone(), track_id: track_id.into(), name: None, muted: None, gain_db: Some(g) }, &format!("tgain:{track_id}")).map(|_| ()));
    }
    if t.kind == TrackKind::Video {
        ui.separator();
        ui.label(RichText::new(tr!("トラックマット")).strong());
        ui.label(RichText::new(tr!("このトラックを、別のトラックの形 (透明度・明るさ) で切り抜きます。マットに使ったトラックは表示されません。")).small().weak());
        let others: Vec<(String, String)> = doc.seq().tracks.iter().filter(|o| o.kind == TrackKind::Video && o.id != t.id).map(|o| (o.id.clone(), o.name.clone())).collect();
        let mut sel = t.matte.as_ref().map(|m| m.track_id.clone());
        let mut mode = t.matte.as_ref().map(|m| m.mode).unwrap_or(MatteMode::Luma);
        let cur_name = sel.as_ref().and_then(|s| others.iter().find(|o| &o.0 == s)).map(|o| o.1.clone()).unwrap_or_else(|| tr!("なし").into());
        egui::ComboBox::from_label(tr!("マット")).selected_text(cur_name).show_ui(ui, |ui| {
            ui.selectable_value(&mut sel, None, tr!("なし"));
            for (id, n) in &others {
                ui.selectable_value(&mut sel, Some(id.clone()), n);
            }
        });
        if sel.is_some() {
            egui::ComboBox::from_label(tr!("方式")).selected_text(match mode {
                MatteMode::Alpha => tr!("アルファ"),
                MatteMode::AlphaInverted => tr!("アルファ (反転)"),
                MatteMode::Luma => tr!("輝度"),
                MatteMode::LumaInverted => tr!("輝度 (反転)"),
                MatteMode::LumaOnBlack => tr!("輝度 (黒背景の録画)"),
                MatteMode::LumaPremultiplied => tr!("輝度 (黒背景の書き出し)"),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut mode, MatteMode::Alpha, tr!("アルファ"));
                ui.selectable_value(&mut mode, MatteMode::AlphaInverted, tr!("アルファ (反転)"));
                ui.selectable_value(&mut mode, MatteMode::Luma, tr!("輝度"));
                ui.selectable_value(&mut mode, MatteMode::LumaInverted, tr!("輝度 (反転)"));
                ui.selectable_value(&mut mode, MatteMode::LumaPremultiplied, tr!("輝度 (黒背景の書き出し)")).on_hover_text(tr!("編集ソフトで、黒い背景に重ねて書き出した映像 (このアプリの書き出しの「黒い背景に重ねる」など) に使います。半透明の縁の色を、そのまま使います"));
                ui.selectable_value(&mut mode, MatteMode::LumaOnBlack, tr!("輝度 (黒背景の録画)")).on_hover_text(tr!("黒い背景で録画した映像 (録画・配信ソフトの録画など) に使います。半透明の縁が暗くならないように、黒と混ざる前の色に戻します"));
            });
        }
        let new = sel.map(|track_id| TrackMatte { track_id, mode });
        if new != t.matte {
            r = r.and(doc.apply(Command::SetTrackMatte { timeline_id: sid.clone(), track_id: track_id.into(), matte: new }).map(|_| ()));
        }
    }
    r = r.and(crate::plugin_ui::track_section(ui, doc, &t));
    r
}

fn sequence_ui(ui: &mut egui::Ui, doc: &mut Doc) -> Result<(), String> {
    let proj = doc.shared();
    let s = proj.sequence(&doc.seq_id).expect("タイムライン");
    ui.label(RichText::new(format!("{}: {}", match s.kind { lemonteavideo_core::SequenceKind::Timeline => tr!("タイムライン"), lemonteavideo_core::SequenceKind::Multicam => tr!("グループ (マルチカメラ)"), lemonteavideo_core::SequenceKind::Group => tr!("グループ") }, s.name)).strong());
    ui.label(RichText::new(format!("{}  {}  {}  {}", crate::labels::resolution_detail(s.settings.width, s.settings.height), crate::labels::fps_label(s.settings.frame_rate), s.settings.chroma.label(), s.settings.color_space.label())).small());
    ui.label(RichText::new(tf!("長さ {}", fmt_tc(doc.duration(), s.settings.frame_rate.as_f64()))).small());
    if ui.small_button(tr!("タイムライン設定...")).clicked() {
        doc.show_seq_settings = true;
    }
    ui.add_space(6.0);
    crate::plugin_ui::timeline_section(ui, doc)
}

/// 位置の数値欄: マウスのドラッグで変えたときは整数に丸める（キーボードで入力した小数はそのまま）
/// 文字の「上」「下」の置き方
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Edge {
    Top,
    Bottom,
}

thread_local! {
    /// 文字の描いた高さ（縁取りを含む。合成エンジンと同じ描き方）の記録
    static TEXT_H: std::cell::RefCell<(lemonteavideo_render::text::TextRenderer, std::collections::HashMap<String, f64>)> = Default::default();
}

/// HDR のタイムラインの文字の「明るさ」の行: 白の明るさ（nits）。既定は SDR の白の基準（203 nits）
fn brightness_row(ui: &mut egui::Ui, st: &mut TextStyle) {
    const SDR_WHITE: f64 = 203.0;
    ui.label(tr!("明るさ")).on_hover_text(tr!("HDR のタイムラインでの文字の明るさ。白をこの明るさ (nits) にし、色もこれに比例します。標準は SDR の白の基準 (203 nits) に合わせます"));
    ui.horizontal(|ui| {
        let mut std = st.brightness.is_none();
        if ui.checkbox(&mut std, tr!("標準 (203 nits)")).on_hover_text(tr!("SDR の白の基準 (203 nits) に合わせます。SDR の映像や画像と並べたときに同じ明るさに見えます")).changed() {
            st.brightness = if std { None } else { Some(SDR_WHITE) };
        }
        if let Some(n) = &mut st.brightness {
            ui.add(crate::edit_widgets::value(n, 1.0..=10000.0).speed(2.0).suffix(" nits"));
        }
    });
    ui.end_row();
}

/// 文字の「シャドウ」の行（付ける・色・範囲・濃度・距離・向き）
fn shadow_rows(ui: &mut egui::Ui, st: &mut TextStyle, kb: &mut dyn FnMut(&mut egui::Ui, lemonteavideo_core::keyframe::Param)) {
    use lemonteavideo_core::keyframe::Param as KP;
    ui.label(tr!("シャドウ")).on_hover_text(tr!("文字と縁取りの影を後ろに付けます"));
    ui.horizontal(|ui| {
        let mut on = st.shadow.is_some();
        if ui.checkbox(&mut on, tr!("付ける")).changed() {
            st.shadow = on.then(lemonteavideo_core::TextShadow::default);
        }
        if let Some(sh) = &mut st.shadow {
            let mut c = parse_color(&sh.color);
            if ui.color_edit_button_srgba(&mut c).on_hover_text(tr!("影の色")).changed() {
                sh.color = color_hex(c);
            }
            kb(ui, KP::ShadowColor);
        }
    });
    ui.end_row();
    let Some(sh) = &mut st.shadow else { return };
    ui.label(tr!("  範囲")).on_hover_text(tr!("影のぼかしの大きさ (0 でくっきり)"));
    ui.horizontal(|ui| {
        ui.add(crate::edit_widgets::value(&mut sh.blur, 0.0..=200.0).speed(0.2).suffix(" px"));
        kb(ui, KP::ShadowBlur);
    });
    ui.end_row();
    ui.label(tr!("  濃度")).on_hover_text(tr!("影の濃さ"));
    ui.horizontal(|ui| {
        ui.add(crate::edit_widgets::slider(&mut sh.opacity, 0.0..=100.0).step_by(1.0).suffix(" %"));
        kb(ui, KP::ShadowOpacity);
    });
    ui.end_row();
    ui.label(tr!("  距離")).on_hover_text(tr!("文字から影までのずれ (0 なら真後ろ)"));
    ui.horizontal(|ui| {
        ui.add(crate::edit_widgets::value(&mut sh.distance, 0.0..=500.0).speed(0.2).suffix(" px"));
        kb(ui, KP::ShadowDistance);
    });
    ui.end_row();
    ui.label(tr!("  向き")).on_hover_text(tr!("影が落ちる向き (0° = 右、90° = 下、180° = 左、270° = 上)"));
    ui.horizontal(|ui| {
        ui.add(crate::edit_widgets::value(&mut sh.angle, 0.0..=359.0).speed(1.0).suffix("°"));
        kb(ui, KP::ShadowAngle);
    });
    ui.end_row();
}

/// 文字の「下線」の行（付ける・色・太さ・距離）。`size` は大きさの固定の値（大きさにキーフレームがあれば、描くときに下線もそれに合わせて変わる）
fn underline_rows(ui: &mut egui::Ui, st: &mut TextStyle, text: &str, size: f64) {
    ui.label(tr!("下線")).on_hover_text(tr!("行の頭の字から終わりの字まで線を引きます。縁取り・シャドウは線にも付きます。縦書きでは列の右側に引きます"));
    ui.horizontal(|ui| {
        let mut on = st.underline.is_some();
        if ui.checkbox(&mut on, tr!("付ける")).changed() {
            st.underline = on.then(|| TextUnderline::for_size(size));
            if !on {
                line_color(st, None);
            }
        }
        if st.underline.is_none() {
            return;
        }
        // 色: 上の字と同じか、どれかの要素の色（同じ要素の字といっしょに変わる）
        let cur = st.parts.iter().position(|p| p.underline);
        let name = |st: &TextStyle, i: usize| part_title(text, &TextStyle { underline: None, ..st.clone() }, st.parts[i].id);
        let mut pick = None;
        egui::ComboBox::from_id_salt("underline-color").width(90.0).truncate().selected_text(cur.map_or(tr!("文字と同じ色").to_string(), |i| name(st, i))).show_ui(ui, |ui| {
            if ui.selectable_label(cur.is_none(), tr!("文字と同じ色")).clicked() {
                pick = Some(None);
            }
            for i in 0..st.parts.len() {
                if ui.selectable_label(cur == Some(i), name(st, i)).clicked() {
                    pick = Some(Some(st.parts[i].id));
                }
            }
            if ui.selectable_label(false, tr!("別の色")).on_hover_text(tr!("下線だけの要素を作ります")).clicked() {
                let id = text_parts::add(&mut st.parts, 0, 0, st.color.clone());
                pick = Some(Some(id));
            }
        });
        if let Some(id) = pick {
            line_color(st, id);
        }
        if let Some(p) = st.parts.iter_mut().find(|p| p.underline) {
            let mut c = parse_color(&p.color);
            if ui.color_edit_button_srgba(&mut c).on_hover_text(tr!("下線の色 (同じ要素の文字の色も変わります)")).changed() {
                p.color = color_hex(c);
            }
        }
    });
    ui.end_row();
    let Some(u) = &mut st.underline else { return };
    ui.label(tr!("  太さ")).on_hover_text(tr!("下線の太さ"));
    ui.add(crate::edit_widgets::value(&mut u.width, 0.0..=500.0).speed(0.1).suffix(" px"));
    ui.end_row();
    ui.label(tr!("  距離")).on_hover_text(tr!("字の下の端 (g・y などの下に出る所は除く) から下線までの距離。マイナスにすると字に重なります"));
    ui.add(crate::edit_widgets::value(&mut u.gap, -2000.0..=2000.0).speed(0.2).suffix(" px"));
    ui.end_row();
}

/// 下線の色を要素 `id` に合わせる（None なら上の字と同じ色）。下線だけの要素は、下線を外したらなくす
fn line_color(st: &mut TextStyle, id: Option<u16>) {
    st.parts.retain(|p| !p.underline || Some(p.id) == id || !p.ranges.is_empty());
    for p in &mut st.parts {
        p.underline = Some(p.id) == id;
    }
}

/// 要素 `id` の見出し:「要素 1: github com + 下線」
pub fn part_title(text: &str, style: &TextStyle, id: u16) -> String {
    let Some(p) = style.parts.iter().find(|p| p.id == id) else { return tf!("要素 {id}") };
    let s = text_parts::sample(p, text);
    let what = match (s.trim().is_empty(), p.underline && style.underline.is_some()) {
        (false, false) => s,
        (false, true) => tf!("{s} + 下線"),
        (true, true) => tr!("下線").into(),
        (true, false) => tr!("(文字なし)").into(),
    };
    tf!("要素 {id}: {what}")
}

/// 文字を打つ欄の id。クリップごとに分ける（同じにすると、欄の「元に戻す」で、前に編集した別のクリップの文字に置き換わる）
fn text_box_id(clip_id: &str) -> egui::Id {
    egui::Id::unique(("text-edit", clip_id))
}

/// 文字を打つ欄。要素の字には、その色の線を下に引いて見せる。選んだ範囲は、欄の外（色のボタンなど）を押しても覚えておく
fn text_box(ui: &mut egui::Ui, clip_id: &str, text: &str, style: &TextStyle, t: &mut String) -> egui::Response {
    let id = text_box_id(clip_id);
    let focused = ui.memory(|m| m.has_focus(id));
    let picked = picked_chars(ui.ctx(), clip_id, text.chars().count()).filter(|_| !focused);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let parts = text_parts::follow(&style.parts, text, buf.as_str());
        let v = ui.visuals();
        let font = egui::TextStyle::Body.resolve(ui.style());
        let row = ui.fonts_mut(|f| f.row_height(&font)) + ui.spacing().extra_text_line_spacing;
        let color = v.override_text_color.unwrap_or_else(|| v.widgets.inactive.text_color());
        let mut job = egui::text::LayoutJob { keep_trailing_whitespace: true, ..Default::default() };
        job.wrap.max_width = wrap;
        // 同じ見た目の字が続く所を 1 つの区間に
        let look = |i: usize| (text_parts::part_at(&parts, i).map(|p| p.color.as_str()), picked.is_some_and(|(a, b)| a <= i && i < b));
        let chars: Vec<char> = buf.as_str().chars().collect();
        let mut i = 0;
        // 文字がなくても、カーソルの高さのために空の区間を 1 つ入れる
        while i < chars.len() || job.sections.is_empty() {
            let l = look(i);
            let end = (i..chars.len()).find(|&j| look(j) != l).unwrap_or(chars.len());
            let format = egui::TextFormat {
                font_id: font.clone(),
                color,
                line_height: Some(row),
                underline: l.0.map_or(egui::Stroke::NONE, |c| egui::Stroke::new(2.0, parse_color(c))),
                background: if l.1 { v.selection.bg_fill.gamma_multiply(0.6) } else { Color32::TRANSPARENT },
                ..Default::default()
            };
            job.append(&chars[i..end].iter().collect::<String>(), 0.0, format);
            i = end;
        }
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let mut edit = egui::TextEdit::multiline(t).desired_rows(3).desired_width(f32::INFINITY).id(id);
    if !style.parts.is_empty() || picked.is_some() {
        edit = edit.layouter(&mut layouter);
    }
    let te = ui.add(edit);
    if te.has_focus() {
        let range = egui::text_edit::TextEditState::load(ui.ctx(), id).and_then(|s| s.cursor.char_range()).map_or((0, 0), |r| {
            let r = r.as_sorted_char_range();
            (r.start.0, r.end.0)
        });
        ui.data_mut(|d| d.insert_temp(id.with("picked"), (clip_id.to_string(), range)));
    }
    te
}

/// 文字の欄で選んでいる範囲 [始まり, 終わり)（クリップ `clip_id` の `len` 文字の中の番号。選んでいなければ None）
fn picked_chars(ctx: &egui::Context, clip_id: &str, len: usize) -> Option<(usize, usize)> {
    let (c, (a, b)) = ctx.data(|d| d.get_temp::<(String, (usize, usize))>(text_box_id(clip_id).with("picked")))?;
    (c == clip_id && a < b.min(len)).then_some((a, b.min(len)))
}

/// 字の出し入れ `f` をして、それで字がなくなった要素をなくす（下線の色に使っている要素・もともと字のない要素は残す）
fn move_chars(st: &mut TextStyle, f: impl FnOnce(&mut Vec<TextPart>)) {
    let empty: Vec<u16> = st.parts.iter().filter(|p| p.ranges.is_empty()).map(|p| p.id).collect();
    f(&mut st.parts);
    let lined = st.underline.is_some();
    st.parts.retain(|p| !p.ranges.is_empty() || (p.underline && lined) || empty.contains(&p.id));
}

/// 選んだ字 `a`〜`b` の色を変える: その字だけの要素があればその色を、なければ新しい要素を作る
fn color_chars(st: &mut TextStyle, a: usize, b: usize, color: String) {
    match st.parts.iter_mut().find(|p| p.ranges == [[a, b]]) {
        Some(p) => p.color = color,
        None => move_chars(st, |parts| {
            text_parts::add(parts, a, b, color);
        }),
    }
}

/// 要素をグラデーションにしたときの、はじめの 2 色目（`color` と見分けのつく色）
fn second_color(color: &str) -> &'static str {
    let c = parse_color(color);
    if c.r().min(c.g()).min(c.b()) > 180 { "#FFC040" } else { "#FFFFFF" }
}

/// 文字の欄の下の行: 選んだ字の色と、要素（色を変えた字のまとまり）の一覧。要素ごとに色・グラデーション・キーフレーム・字の追加・外すができる
fn part_rows(ui: &mut egui::Ui, st: &mut TextStyle, text: &str, picked: Option<(usize, usize)>, kb: &mut dyn FnMut(&mut egui::Ui, lemonteavideo_core::keyframe::Param)) {
    use lemonteavideo_core::keyframe::{Param as KP, PartValue};
    // 行の高さは、選んでいてもいなくても同じ（下の欄が動かないように）
    ui.horizontal(|ui| {
        let Some((a, b)) = picked else {
            let mut c = parse_color(&st.color);
            ui.add_enabled_ui(false, |ui| ui.color_edit_button_srgba(&mut c));
            ui.add(egui::Label::new(RichText::new(tr!("上の欄で文字を選ぶと、その文字だけ色を変えられます")).small().weak()).truncate());
            return;
        };
        let mut c = parse_color(text_parts::part_at(&st.parts, a).map_or(&st.color, |p| &p.color));
        if ui.color_edit_button_srgba(&mut c).on_hover_text(tr!("選んだ文字の色。変えると「要素」になり、要素ごとに色を変えたり、キーフレームを打ったりできます")).changed() {
            color_chars(st, a, b, color_hex(c));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let colored = (a..b).any(|i| text_parts::part_at(&st.parts, i).is_some());
            if ui.add_enabled(colored, egui::Button::new(tr!("元の色に")).small()).on_hover_text(tr!("選んだ文字を要素から外し、下の「色」に戻します")).clicked() {
                move_chars(st, |parts| text_parts::assign(parts, a, b, None));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let part: String = text.chars().skip(a).take(b - a).map(|c| if c == '\n' { ' ' } else { c }).collect();
                ui.add(egui::Label::new(tf!("選んだ文字: {part}")).truncate());
            });
        });
    });
    let (mut remove, mut put) = (None, None);
    for i in 0..st.parts.len() {
        let id = st.parts[i].id;
        let title = part_title(text, st, id);
        ui.push_id(("part", id), |ui| {
            ui.horizontal(|ui| {
                let mut c = parse_color(&st.parts[i].color);
                if ui.color_edit_button_srgba(&mut c).on_hover_text(tr!("要素の色")).changed() {
                    st.parts[i].color = color_hex(c);
                }
                kb(ui, KP::TextPart(id, PartValue::Color));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(tr!("外す")).on_hover_text(tr!("要素をなくし、文字を下の「色」に戻します (キーフレームは消えます)")).clicked() {
                        remove = Some(i);
                    }
                    let other = picked.filter(|(a, b)| (*a..*b).any(|k| text_parts::part_at(&st.parts, k).is_none_or(|p| p.id != id)));
                    let hint = tr!("上の欄で選んだ文字を、この要素に入れます");
                    if ui.add_enabled(other.is_some(), egui::Button::new("+").small()).on_hover_text(hint).on_disabled_hover_text(hint).clicked() {
                        put = Some(id);
                    }
                    let on = st.parts[i].gradient.is_some();
                    let icon = egui::Button::new(icons::atom_sized(Icon::Gradient, 12.0, None)).selected(on).small();
                    if ui.add(icon).on_hover_text(tr!("グラデーション: 要素の色から、もう 1 つの色へ変えます")).clicked() {
                        st.parts[i].gradient = (!on).then(|| TextPartGradient { color: second_color(&st.parts[i].color).into(), ..Default::default() });
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(&title).truncate());
                    });
                });
            });
            let Some(g) = &mut st.parts[i].gradient else { return };
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.label(tr!("終わりの色")).on_hover_text(tr!("行ごとに、要素の端から端まで (要素の色の下線があれば、下線の端から端まで) でこの色に変わります"));
                let mut c = parse_color(&g.color);
                if ui.color_edit_button_srgba(&mut c).changed() {
                    g.color = color_hex(c);
                }
                kb(ui, KP::TextPart(id, PartValue::EndColor));
                ui.label(tr!("向き")).on_hover_text(tr!("0° = 左から右、90° = 上から下、180° = 右から左、270° = 下から上"));
                ui.add(crate::edit_widgets::value(&mut g.angle, 0.0..=359.0).speed(1.0).suffix("°"));
                kb(ui, KP::TextPart(id, PartValue::Angle));
            });
            // くり返して流す（キーフレームを打たなくても、ずっと同じ速さで流れる）
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.label(tr!("くり返し")).on_hover_text(tr!("文字全体の端から端までに、要素の色 → 終わりの色 → 要素の色 を何回くり返すか。0 なら、要素の端から端までで 1 回だけ変わります"));
                ui.add(crate::edit_widgets::value(&mut g.repeat, 0.0..=50.0).speed(0.05).max_decimals(2).suffix(tr!(" 回")));
                let hint = tr!("くり返す模様が「向き」の方へ流れる速さ (1 秒に何回分)。マイナスなら逆向き、0 なら止まったままです。「くり返し」が 0 のときは使えません");
                ui.label(tr!("流れ")).on_hover_text(hint);
                ui.add_enabled(g.repeat > 0.0, crate::edit_widgets::value(&mut g.speed, -20.0..=20.0).speed(0.01).max_decimals(2).suffix(tr!(" 回/秒"))).on_hover_text(hint).on_disabled_hover_text(hint);
            });
        });
    }
    if let (Some(id), Some((a, b))) = (put, picked) {
        move_chars(st, |parts| text_parts::assign(parts, a, b, Some(id)));
    }
    if let Some(i) = remove {
        st.parts.remove(i);
    }
}

/// 文字を描いたときの高さ（シーケンスのピクセル。縁取りを含む）
fn text_height(text: &str, style: &TextStyle) -> f64 {
    // シャドウ・下線は寄せる位置に入れない（付け外しで位置が変わらないように）。色は高さに関係ない
    let style = &TextStyle { shadow: None, underline: None, parts: Vec::new(), ..style.clone() };
    let key = format!("{text}\u{0}{:?}", TextStyle { x: 0.0, y: 0.0, ..style.clone() });
    TEXT_H.with_borrow_mut(|(r, cache)| {
        if let Some(h) = cache.get(&key) {
            return *h;
        }
        if cache.len() > 256 {
            cache.clear();
        }
        let h = r.measure(text, style).map(|(_, h)| h as f64).unwrap_or(style.size * style.line_height);
        cache.insert(key, h);
        h
    })
}

/// 「上」「下」に置くときの文字の中心の y。画面の高さの 5% だけ端から離し、文字の大きさに合わせて中心を決める。
/// 文字が画面に収まらないほど大きいときは中央 (0)
pub fn preset_y(text: &str, style: &TextStyle, scale: f64, screen_h: f64, edge: Edge) -> f64 {
    let room = screen_h / 2.0 - (screen_h * 0.05).round() - text_height(text, style) * scale / 2.0;
    if room <= 0.0 {
        return 0.0;
    }
    match edge {
        Edge::Top => -room.round(),
        Edge::Bottom => room.round(),
    }
}

/// 文字が「上」「下」の位置にあるか（収まらずに中央になっているときは寄せていない扱い）
fn text_edge(text: &str, style: &TextStyle, scale: f64, screen_h: f64) -> Option<Edge> {
    [Edge::Top, Edge::Bottom].into_iter().find(|&e| {
        let y = preset_y(text, style, scale, screen_h, e);
        y != 0.0 && (style.y - y).abs() < 0.5
    })
}

/// 位置・拡大・回転・不透明度のどれかにキーフレームがあるか
fn any_transform_keys(c: &lemonteavideo_core::Clip) -> bool {
    lemonteavideo_core::keyframe::Param::TRANSFORM.iter().any(|p| c.is_animated(*p))
}

fn pos_drag(ui: &mut egui::Ui, v: &mut f64, prefix: &str) -> bool {
    let r = ui.add(egui::DragValue::new(v).speed(2.0).prefix(prefix));
    if r.dragged() && r.changed() {
        *v = v.round();
    }
    r.changed()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 要素の字の番号
    fn ranges(st: &TextStyle) -> Vec<(u16, Vec<[usize; 2]>)> {
        st.parts.iter().map(|p| (p.id, p.ranges.clone())).collect()
    }

    /// 選んだ字の色を変えると要素ができ、同じ字ならその要素の色が変わる。字がなくなった要素はなくなるが、下線の色の要素は残る
    #[test]
    fn colored_chars_become_parts() {
        let mut st = TextStyle::default();
        color_chars(&mut st, 0, 8, "#FF0000".into());
        color_chars(&mut st, 0, 8, "#00FF00".into());
        assert_eq!((ranges(&st), st.parts[0].color.as_str()), (vec![(1, vec![[0, 8]])], "#00FF00"));
        color_chars(&mut st, 8, 14, "#0000FF".into());
        // 離れた字を要素 1 へ
        move_chars(&mut st, |p| text_parts::assign(p, 14, 15, Some(1)));
        assert_eq!(ranges(&st), [(1, vec![[0, 8], [14, 15]]), (2, vec![[8, 14]])]);
        // 要素 2 の字を全部取ると、要素 2 はなくなる
        color_chars(&mut st, 6, 14, "#FFFFFF".into());
        assert_eq!(ranges(&st), [(1, vec![[0, 6], [14, 15]]), (3, vec![[6, 14]])]);
        // 下線の色: 下線だけの要素は、下線の色をほかにしたらなくなる
        st.underline = Some(TextUnderline::for_size(st.size));
        let id = text_parts::add(&mut st.parts, 0, 0, "#123456".into());
        line_color(&mut st, Some(id));
        assert_eq!(st.parts.iter().map(|p| (p.id, p.underline)).collect::<Vec<_>>(), [(1, false), (3, false), (2, true)]);
        line_color(&mut st, Some(3));
        assert_eq!(st.parts.iter().map(|p| (p.id, p.underline)).collect::<Vec<_>>(), [(1, false), (3, true)]);
        // 字が全部なくなっても、下線の色に使っていれば残る。下線を外せばなくなる
        move_chars(&mut st, |p| text_parts::assign(p, 0, 20, None));
        assert_eq!(ranges(&st), [(3, vec![])]);
        line_color(&mut st, None);
        assert!(st.parts.is_empty());
        // 見出し
        st.parts = vec![TextPart { id: 1, ranges: vec![[0, 2], [3, 4]], underline: true, ..Default::default() }, TextPart { id: 4, ..Default::default() }];
        assert_eq!((part_title("ab\nc", &st, 1), part_title("ab\nc", &st, 4)), (tf!("要素 {id}: {what}", id = 1, what = tf!("{s} + 下線", s = "ab c")), tf!("要素 {id}: {what}", id = 4, what = tr!("(文字なし)"))));
    }

    /// 文字のクリップの要素の行: 選んだ字を要素に入れる「+」・グラデーション・「外す」が、クリップの文字の書式に入る。字がなくても落ちない
    #[test]
    fn part_rows_edit_the_clip() {
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let style = TextStyle { parts: vec![TextPart { id: 1, color: "#FF0000".into(), ranges: vec![[0, 2]], ..Default::default() }], ..Default::default() };
        let add = Command::AddClip { timeline_id: sid.clone(), track_id: tid, source: ClipSource::Text { text: "abcd".into(), style }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None };
        let id = d.apply(add).unwrap().created[0].clone();
        d.selected = std::iter::once(id.clone()).collect();
        let style = |d: &Doc| match &d.seq().tracks.iter().flat_map(|t| &t.clips).find(|c| c.id == id).unwrap().source {
            ClipSource::Text { style, .. } => style.clone(),
            _ => panic!(),
        };
        let (mut fp, mut prefs) = (FontPicker::default(), Prefs::default());
        let ctx = egui::Context::default();
        let mut now = 0.0;
        let mut frame = |d: &mut Doc, events: Vec<egui::Event>| -> Vec<(String, egui::Rect)> {
            now += 1.0 / 60.0;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 1200.0));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |u| ui(u, d, &mut None, &mut fp, &mut prefs));
            let v = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
            v
        };
        let click = |frame: &mut dyn FnMut(&mut Doc, Vec<egui::Event>) -> Vec<(String, egui::Rect)>, d: &mut Doc, at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            frame(d, vec![egui::Event::PointerMoved(at)]);
            frame(d, vec![button(true)]);
            frame(d, vec![button(false)]);
        };
        let find = |v: &[(String, egui::Rect)], s: &str| v.iter().find(|t| t.0 == s).unwrap_or_else(|| panic!("{s}: {v:?}")).1;
        frame(&mut d, vec![]);
        let v = frame(&mut d, vec![]);
        // 選んでいなければ「+」は押せない
        click(&mut frame, &mut d, find(&v, "+").center());
        assert_eq!(ranges(&style(&d)), [(1, vec![[0, 2]])]);
        // 文字の欄の右端を押してカーソルを置き、Shift + ← で終わりの 1 字を選ぶ
        let text = find(&v, "abcd");
        click(&mut frame, &mut d, egui::pos2(text.right() + 20.0, text.top() + 5.0));
        let modifiers = egui::Modifiers::SHIFT;
        frame(&mut d, vec![egui::Event::Key { key: egui::Key::ArrowLeft, physical_key: None, pressed: true, repeat: false, modifiers }]);
        let v = frame(&mut d, vec![]);
        find(&v, &tf!("選んだ文字: {part}", part = "d"));
        click(&mut frame, &mut d, find(&v, "+").center());
        assert_eq!(ranges(&style(&d)), [(1, vec![[0, 2], [3, 4]])]);
        // グラデーションのボタンは「+」の左。押すと終わりの色と向きの行が出て、もう一度押すとなくなる
        let grad = |v: &[(String, egui::Rect)]| find(v, "+").left_center() - egui::vec2(24.0, 0.0);
        assert!(!v.iter().any(|t| t.0 == tr!("終わりの色")));
        click(&mut frame, &mut d, grad(&v));
        assert_eq!(style(&d).parts[0].gradient, Some(TextPartGradient { color: "#FFFFFF".into(), ..Default::default() }));
        let v = frame(&mut d, vec![]);
        let row = find(&v, tr!("終わりの色"));
        assert!(row.top() > find(&v, "+").bottom() && v.iter().all(|t| t.1.right() <= 300.0), "欄の幅に収まる: {v:?}");
        assert!(find(&v, tr!("くり返し")).top() > row.bottom() && v.iter().any(|t| t.0 == tr!("流れ")), "{v:?}");
        click(&mut frame, &mut d, grad(&v));
        assert_eq!(style(&d).parts[0].gradient, None);
        // 長い文字でも、欄の幅に収まる
        let long = "https://example.com/".repeat(4);
        d.apply(Command::SetClipText { timeline_id: sid.clone(), clip_id: id.clone(), text: Some(long.clone()), style: Some(TextStyle { parts: vec![TextPart { id: 1, color: "#FF0000".into(), ranges: vec![[0, long.len()]], ..Default::default() }], ..Default::default() }) }).unwrap();
        frame(&mut d, vec![]);
        let v = frame(&mut d, vec![]);
        assert!(v.iter().all(|t| t.1.right() <= 300.0), "欄の幅に収まる: {v:?}");
        // 外す
        click(&mut frame, &mut d, find(&v, tr!("外す")).center());
        assert!(style(&d).parts.is_empty());
        // 文字を空にしても、選んだ範囲・要素が残っていても落ちない
        let st = TextStyle { parts: vec![TextPart { id: 1, color: "#FF0000".into(), ..Default::default() }], underline: Some(TextUnderline::for_size(96.0)), ..Default::default() };
        d.apply(Command::SetClipText { timeline_id: sid, clip_id: id.clone(), text: Some(String::new()), style: Some(st) }).unwrap();
        let v = frame(&mut d, vec![]);
        find(&v, &tf!("要素 {id}: {what}", id = 1, what = tr!("(文字なし)")));
    }

    /// 複数のトランジションの設定: 種類は全部同じならその名前、違えば「混在」。長さが違うときは「そろえる」で同じにする
    #[test]
    fn several_transitions_in_the_inspector() {
        let mut d = Doc::new_empty();
        let sid = d.seq_id.clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        for k in 0..3 {
            let source = ClipSource::Text { text: "a".into(), style: Default::default() };
            let c = Command::AddClip { timeline_id: sid.clone(), track_id: tid.clone(), source, start: Rational::integer(k * 5), source_in: Rational::ZERO, duration: Rational::integer(5), link: None };
            let id = d.apply(c).unwrap().created[0].clone();
            d.add_transition(&id, false, true).unwrap();
        }
        // 1 秒 (頭のフェードイン)・0.5 秒・0.5 秒
        let sels: Vec<TrSel> = d.transitions().into_iter().map(|t| t.sel).collect();
        assert_eq!(sels.len(), 3);
        let ctx = egui::Context::default();
        let mut now = 0.0;
        let mut frame = |d: &mut Doc, events: Vec<egui::Event>| -> Vec<(String, egui::Pos2)> {
            now += 1.0 / 60.0;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 600.0));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |ui| {
                transitions_ui(ui, d, &sels).unwrap();
            });
            let v = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
            v
        };
        let has = |v: &[(String, egui::Pos2)], s: &str| v.iter().any(|t| t.0 == s);
        frame(&mut d, vec![]);
        let v = frame(&mut d, vec![]);
        let frames = (d.fps().as_f64()).round() as i64;
        let align = { let max = frames; tf!("{max} フレームにそろえる") };
        assert!(has(&v, TransitionKind::CrossDissolve.label()) && !has(&v, tr!("混在")), "{v:?}");
        let at = v.iter().find(|t| t.0 == align).unwrap_or_else(|| panic!("{align}: {v:?}")).1;
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(&mut d, vec![egui::Event::PointerMoved(at)]);
        frame(&mut d, vec![button(true)]);
        frame(&mut d, vec![button(false)]);
        assert!(sels.iter().all(|s| d.transition_of(s).unwrap().duration == Rational::ONE), "{:?}", d.transitions());
        // 1 つだけ種類を変えると「混在」になり、長さはそろっているので「そろえる」は出ない
        d.edit_transitions(&sels[..1], |_, t| Some(Transition { kind: TransitionKind::DipToBlack, ..t }), None).unwrap();
        let v = frame(&mut d, vec![]);
        assert!(has(&v, tr!("混在")) && !has(&v, &align), "{v:?}");

        // 枠などでクリップを選んだときは、そこからトランジションの選択に移れる
        d.selected_transitions.clear();
        d.selected = d.seq().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
        let (mut fp, mut prefs) = (FontPicker::default(), Prefs::default());
        let ctx = egui::Context::default();
        let mut now = 0.0;
        let mut frame = |d: &mut Doc, events: Vec<egui::Event>| -> Vec<(String, egui::Pos2)> {
            now += 1.0 / 60.0;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 600.0));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |u| ui(u, d, &mut None, &mut fp, &mut prefs));
            let v = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.rect.center().to_vec2())),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
            v
        };
        frame(&mut d, vec![]);
        let v = frame(&mut d, vec![]);
        let at = v.iter().find(|t| t.0 == tf!("トランジションを選択 ({})", 3)).unwrap_or_else(|| panic!("{v:?}")).1;
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(&mut d, vec![egui::Event::PointerMoved(at)]);
        frame(&mut d, vec![button(true)]);
        frame(&mut d, vec![button(false)]);
        assert_eq!((d.selected.len(), &d.selected_transitions[..]), (0, &sels[..]));
        assert!(has(&frame(&mut d, vec![]), &tf!("{} 個のトランジション", 3)));
        // 選んでいたものが全部なくなったら、「0 個」と出さずに選択を外す
        d.edit_transitions(&sels, |_, _| None, None).unwrap();
        let v = frame(&mut d, vec![]);
        assert!(d.selected_transitions.is_empty() && !has(&v, &tf!("{} 個のトランジション", 0)), "{v:?}");
    }
}

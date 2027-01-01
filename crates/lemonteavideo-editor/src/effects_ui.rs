//! 映像のエフェクトと合成モード: インスペクターの「エフェクト」と、エフェクトの一覧から付けるとき。
//!
//! 値はクリップに持つ（`Clip::effects`・`Clip::blend`）。上から順に、クリップを描いた絵に掛ける。数の値は編集拡張のキーフレームを打てる
//! （`Param::Fx`）。計算は合成（プレビュー・書き出し）で行う（`lemonteavideo_core::effects::compile`、render の `fx`・GPU の `fs_fx`）。

use crate::state::Doc;
use eframe::egui::{self, Color32, RichText};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::effects::{BlendMode, EffectKind, KINDS, TEXT_SHOWS, ValueKind, VideoEffect, key_index, key_spec, next_id};
use lemonteavideo_core::name::Name;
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

/// 文字のクリップに、文字の出し方・消し方の `show` 番目（`TEXT_SHOWS`）を、登場と退場の両方に付ける。もう付いていれば種類と長さだけを
/// 入れ替える（強さ・色・まとまりなどは残す）。None なら外す。知らせる文を返す
pub fn set_show(doc: &mut Doc, clip_id: &str, show: Option<usize>) -> Result<String, String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    let c = &doc.seq().tracks[ti].clips[ci];
    let name = show.and_then(|i| TEXT_SHOWS.get(i)).map_or(EffectKind::TextShow.label(), |s| lemonteavideo_i18n::tr(s.label));
    if !matches!(c.source, ClipSource::Text { .. }) {
        return Err(tf!("「{name}」は文字のクリップに付けてください"));
    }
    let mut list = c.effects.clone();
    let msg = match show {
        None => {
            list.retain(|e| e.kind != EffectKind::TextShow);
            tf!("「{name}」を外しました")
        }
        Some(i) => {
            let new = VideoEffect::text_show(i, next_id(&list));
            match list.iter_mut().find(|e| e.kind == EffectKind::TextShow) {
                Some(e) => {
                    ["show_in", "show_out", "in_secs", "out_secs"].iter().for_each(|n| e.set(n, new.get(n)));
                    (e.off, e.own) = (false, [None; 2]);
                }
                None => list.push(new),
            }
            tf!("「{name}」を登場と退場に付けました (種類・長さ・色は、インスペクターの「エフェクト」で変えられます)")
        }
    };
    doc.apply(Command::SetClipEffects { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), effects: list })?;
    Ok(msg)
}

/// 文字のクリップに、自作の文字の出し方・消し方 `n`（登録したものなら、プロジェクトに写す）を、登場と退場の両方に付ける。
/// もう付いていれば、種類・長さ・重なりだけを入れ替える。知らせる文を返す（1 回の「元に戻す」で戻る）
pub fn set_own(doc: &mut Doc, clip_id: &str, n: Name) -> Result<String, String> {
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    let c = doc.seq().tracks[ti].clips[ci].clone();
    let name = crate::own_tr::label(n);
    let ClipSource::Text { text, .. } = &c.source else { return Err(tf!("「{name}」は文字のクリップに付けてください")) };
    let secs = crate::own_tr::secs(&doc.editor.project, n).ok_or_else(|| tf!("自作の「{name}」が、一覧にありません"))?;
    let mark = doc.editor.undo_mark();
    let n = doc.adopt(n)?;
    let mut list = c.effects.clone();
    let old = list.iter().position(|e| e.kind == EffectKind::TextShow);
    let unit = old.map_or(0.0, |i| list[i].get("unit"));
    let new = VideoEffect::own_show(n, secs, pieces(text, unit), next_id(&list));
    match old {
        Some(i) => {
            ["show_in", "show_out", "in_secs", "out_secs", "spread"].iter().for_each(|k| list[i].set(k, new.get(k)));
            (list[i].own, list[i].off) = (new.own, false);
        }
        None => list.push(new),
    }
    let r = doc.apply(Command::SetClipEffects { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), effects: list });
    doc.editor.join_undo(mark);
    r?;
    Ok(tf!("「{name}」を登場と退場に付けました (長さ・順番・重なりは、インスペクターの「エフェクト」で変えられます)"))
}

/// エフェクト `i` の登場（`side` が 0）か退場（1）だけを、自作のもの `n` にする。長さは、描いたとおりの速さに
fn take_own(doc: &mut Doc, clip: &Clip, mut list: Vec<VideoEffect>, i: usize, side: usize, n: Name) -> Result<(), String> {
    let ClipSource::Text { text, .. } = &clip.source else { return Ok(()) };
    let secs = crate::own_tr::secs(&doc.editor.project, n).ok_or_else(|| tf!("自作の「{}」が、一覧にありません", crate::own_tr::label(n)))?;
    let mark = doc.editor.undo_mark();
    let n = doc.adopt(n)?;
    let e = &mut list[i];
    let new = VideoEffect::own_show(n, secs, pieces(text, e.get("unit")), 0);
    let (show, len) = [("show_in", "in_secs"), ("show_out", "out_secs")][side];
    e.set(show, 0.0);
    e.set(len, new.get(len));
    // 重なりは、登場と退場で同じ値を使う
    if e.own[1 - side].is_none() {
        e.set("spread", new.get("spread"));
    }
    e.own[side] = Some(n);
    let r = doc.apply(Command::SetClipEffects { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), effects: list });
    doc.editor.join_undo(mark);
    r.map(|_| ())
}

/// 文字の、動くまとまりの数（`unit` は、1 文字 / 単語 / 行）
fn pieces(text: &str, unit: f64) -> usize {
    match unit.round() as i32 {
        1 => text.split_whitespace().count(),
        2 => text.lines().filter(|l| !l.trim().is_empty()).count(),
        _ => text.chars().filter(|c| !c.is_whitespace() && !lemonteavideo_render::text::joins_previous(*c)).count(),
    }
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
            ui.label(RichText::new(tr!("文字の色・縁取り・影と、文字のアニメーション・出し方と消し方・色送り・グラデーション・2 重の縁取りを入れ替えます (フォント・大きさ・位置はそのまま)。キーフレームなしでクリップの長さに合わせて動きます")).small().weak());
            for l in lemonteavideo_core::text_looks::LOOKS {
                if ui.button(lemonteavideo_i18n::tr(l.label)).on_hover_text(lemonteavideo_i18n::tr(l.hint)).clicked() {
                    look = Some(l.id);
                    ui.close();
                }
            }
        });
    }
    // 文字の出し方・消し方（文字のクリップだけ）: 登場と退場に 1 回で付ける
    let mut show = None;
    let mut own = None;
    if is_text {
        crate::own_tr::beside(doc.path.as_deref());
    }
    let owns = if is_text { crate::own_tr::entries(&doc.editor.project, crate::own_tr::Sort::Text) } else { Vec::new() };
    if is_text {
        ui.menu_button(tr!("文字の出し方・消し方"), |ui| {
            ui.label(RichText::new(tr!("登場と退場の動きを、まとめて付けます (もう付いていれば入れ替えます)。種類と長さは、付けたあとに別々に変えられます")).small().weak());
            for (i, s) in TEXT_SHOWS.iter().enumerate() {
                if i == crate::fx_ui::FRUIT_SHOWS {
                    ui.separator();
                }
                if ui.button(lemonteavideo_i18n::tr(s.label)).on_hover_text(crate::fx_ui::show_hint(i)).clicked() {
                    show = Some(Some(i));
                    ui.close();
                }
            }
            if !owns.is_empty() {
                ui.separator();
                ui.label(RichText::new(tr!("自作")).small().weak());
            }
            for e in &owns {
                if ui.button(crate::own_tr::label(e.name)).clicked() {
                    own = Some(e.name);
                    ui.close();
                }
            }
            ui.separator();
            if ui.add_enabled(clip.effects.iter().any(|e| e.kind == EffectKind::TextShow), egui::Button::new(tr!("外す"))).clicked() {
                show = Some(None);
                ui.close();
            }
        });
    }
    if let Some(k) = add_kind {
        r = r.and(add(doc, &clip.id, k).map(|_| ()));
    }
    if let Some(s) = show {
        r = r.and(set_show(doc, &clip.id, s).map(|_| ()));
    }
    if let Some(n) = own {
        r = r.and(set_own(doc, &clip.id, n).map(|_| ()));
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
    // 選んだ自作の文字の出し方・消し方: (何番目のエフェクトか, 登場 0・退場 1, どれか)
    let mut take: Option<(usize, usize, Name)> = None;
    let mut open = None;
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
                for name in e.kind.value_names().filter(|n| e.uses(n)) {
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
                            ValueKind::Choice(items) if name == "show_in" || name == "show_out" => {
                                let side = (name == "show_out") as usize;
                                let (cur, text) = (e.own[side], v.round().max(0.0) as usize);
                                let text = cur.map_or_else(|| items.get(text).map_or("", |s| lemonteavideo_i18n::tr(s)), crate::own_tr::label);
                                let combo = egui::ComboBox::from_id_salt(("fx-choice", e.id, name)).height(360.0).selected_text(text);
                                let menu = |ui: &mut egui::Ui| {
                                    for (j, it) in items.iter().enumerate() {
                                        if ui.selectable_label(cur.is_none() && v.round() as usize == j, lemonteavideo_i18n::tr(it)).clicked() {
                                            list[i].own[side] = None;
                                            v = j as f64;
                                            structural = true;
                                        }
                                        // 自作のものは、「なし」のすぐ下に（数が少なく、よく使うので）
                                        if j == 0 && !owns.is_empty() {
                                            ui.separator();
                                            for o in &owns {
                                                if ui.selectable_label(cur == Some(o.name), crate::own_tr::label(o.name)).clicked() {
                                                    take = Some((i, side, o.name));
                                                }
                                            }
                                            ui.separator();
                                        }
                                    }
                                };
                                match cur {
                                    Some(_) => crate::edit_widgets::combo_beside(ui, tr!("開いて描く"), 100.0, combo, menu),
                                    None => combo.show_ui(ui, menu),
                                };
                                if let Some(id) = cur.filter(|n| d.editor.project.animation(n.as_str()).is_some()) {
                                    if ui.small_button(tr!("開いて描く")).clicked() {
                                        open = Some(id);
                                    }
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
    if let Some(id) = open {
        doc.open_animation = Some((id.as_str().into(), None));
    }
    if let Some((i, side, n)) = take {
        ui.separator();
        return r.and(take_own(doc, clip, list, i, side, n));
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
/// _4: 文字の表示比率、_5: 歌詞の文字の色送り（半分まで）・グラデーション・2 重の縁取り、_6: 歌詞のスタイル「ポップ」で弾んで出る途中、
/// _7〜: 文字の出し方・消し方（種類ごとに登場の途中を 1 枚ずつ）。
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
        // 文字の出し方・消し方: 種類ごとに登場の途中を 1 枚ずつ (`stage` 12 + 2i で付け、13 + 2i で撮る)
        s if s >= 12 && s % 2 == 0 && is_done => {
            let i = (s as usize - 12) / 2;
            let (Some(k), Some(t)) = (TEXT_SHOWS.get(i), names.get(1).cloned()) else { return true };
            if i == 0 {
                // 曲名らしい書式に
                let h = doc.seq().settings.height as f64;
                let _ = doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: t.clone(), effects: Vec::new() });
                let style = lemonteavideo_core::TextStyle { size: (h * 0.17).round(), outline_width: (h / 270.0).round(), outline_color: "#2A2350".into(), ..Default::default() };
                let _ = doc.apply(Command::SetClipText { timeline_id: sid.clone(), clip_id: t.clone(), text: Some("星降る夜に".into()), style: Some(style) });
                let _ = doc.apply(Command::SetClipTransform { timeline_id: sid.clone(), clip_id: t.clone(), transform: None });
            }
            println!("autotest: [エフェクト] 文字の出し方 {} → {:?}", k.id, set_show(doc, &t, Some(i)));
            if let Some((ti, ci)) = doc.seq().find_clip(&t) {
                doc.seek(doc.seq().tracks[ti].clips[ci].start.as_f64() + k.in_secs * 0.6);
            }
            *memo = vec![el];
            *stage += 1;
        }
        s if s >= 13 && s % 2 == 1 && el > memo[0] + 1.5 => {
            log(doc, "文字の出し方");
            shot(7 + (s - 13) / 2);
            *stage += 1;
        }
        _ => {}
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::{Rational, TrackKind};

    /// 文字の出し方・消し方: 1 回の操作で登場と退場に付き、もう 1 回で種類と長さだけが入れ替わる（強さ・色は残る）。外せる。
    /// 文字でないクリップには付かない。どれも 1 回の取り消しで戻る
    #[test]
    fn text_show_in_one_step() {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let v = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let src = ClipSource::Text { text: "曲名".into(), style: Default::default() };
        let c = doc.apply(Command::AddClip { timeline_id: sid.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone();
        let list = |doc: &Doc| doc.seq().find_clip(&c).map(|(t, i)| doc.seq().tracks[t].clips[i].effects.clone()).unwrap();
        assert!(set_show(&mut doc, &c, Some(0)).unwrap().contains("星くず"));
        assert_eq!(list(&doc), [VideoEffect::text_show(0, 1)]);
        // 変えた値は、種類を入れ替えても残る
        let mut e = list(&doc);
        e[0].set("intensity", 150.0);
        e[0].set("in_secs", 3.0);
        e[0].off = true;
        doc.apply(Command::SetClipEffects { timeline_id: sid.clone(), clip_id: c.clone(), effects: e }).unwrap();
        set_show(&mut doc, &c, Some(9)).unwrap();
        let e = list(&doc);
        assert_eq!((e.len(), e[0].get("show_in"), e[0].get("show_out"), e[0].get("in_secs"), e[0].get("out_secs"), e[0].get("intensity"), e[0].off), (1, 10.0, 10.0, TEXT_SHOWS[9].in_secs, TEXT_SHOWS[9].out_secs, 150.0, false));
        assert!(doc.undo());
        assert_eq!(list(&doc)[0].get("show_in"), 1.0);
        assert!(doc.redo());
        set_show(&mut doc, &c, None).unwrap();
        assert!(list(&doc).is_empty());
        assert!(set_show(&mut doc, "nothing", Some(0)).is_err());
        // 歌詞のスタイルを当てると、登場の動きが重ならないように外れる
        set_show(&mut doc, &c, Some(3)).unwrap();
        apply_look(&mut doc, &c, "pop").unwrap();
        assert!(list(&doc).iter().all(|e| e.kind != EffectKind::TextShow));
    }

    /// インスペクターの「文字の出し方・消し方」: 押すと種類が並び、選ぶと登場と退場に付く。もう 1 度選ぶと入れ替わり、「外す」で外れる
    #[test]
    fn text_show_menu() {
        let mut doc = Doc::new_empty();
        let sid = doc.seq_id.clone();
        let v = doc.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let src = ClipSource::Text { text: "曲名".into(), style: Default::default() };
        let id = doc.apply(Command::AddClip { timeline_id: sid, track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone();
        let clip = |doc: &Doc| doc.seq().find_clip(&id).map(|(t, i)| doc.seq().tracks[t].clips[i].clone()).unwrap();
        let ctx = egui::Context::default();
        let mut now = 0.0;
        let mut frame = |doc: &mut Doc, events: Vec<egui::Event>| -> Vec<(String, egui::Rect)> {
            now += 1.0 / 60.0;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 1200.0));
            let c = clip(doc);
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(now), events, ..Default::default() }, |u| section(u, doc, &c).unwrap());
            let v = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            }).collect();
            out.drop_without_applying_deltas();
            v
        };
        // 名前の文字を押す（同じ名前が 2 つあれば `last` で下のもの）
        let mut press = |doc: &mut Doc, name: &str, last: bool| {
            let v = frame(doc, vec![]);
            let hit: Vec<_> = v.iter().filter(|t| t.0 == name).collect();
            let at = if last { hit.last() } else { hit.first() }.unwrap_or_else(|| panic!("{name}: {v:?}")).1.center();
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            for e in [egui::Event::PointerMoved(at), button(true), button(false)] {
                frame(doc, vec![e]);
            }
            frame(doc, vec![])
        };
        let kinds = |doc: &Doc| clip(doc).effects.iter().map(|e| (e.kind, e.get("show_in"), e.get("show_out"))).collect::<Vec<_>>();
        let v = press(&mut doc, "文字の出し方・消し方", false);
        assert!(TEXT_SHOWS.iter().all(|s| v.iter().any(|t| t.0 == s.label)), "{v:?}");
        press(&mut doc, "ネオン", false);
        assert_eq!(kinds(&doc), [(EffectKind::TextShow, 8.0, 8.0)]);
        // 付けたあとは、種類・長さの欄が出る
        let v = press(&mut doc, "文字の出し方・消し方", false);
        assert!(["登場", "登場の長さ", "退場", "退場の長さ", "飾りの色"].iter().all(|n| v.iter().any(|t| t.0 == *n)), "{v:?}");
        press(&mut doc, "花びら", false);
        assert_eq!(kinds(&doc), [(EffectKind::TextShow, 5.0, 5.0)]);
        press(&mut doc, "文字の出し方・消し方", false);
        press(&mut doc, "外す", true);
        assert_eq!(kinds(&doc), []);
        // 自作のもの: 同じ一覧から選べて、順番と重なりの欄が出る
        crate::animation_ui::create(&mut doc, lemonteavideo_core::animation::AnimationKind::TextIn).unwrap();
        press(&mut doc, "文字の出し方・消し方", false);
        let v = press(&mut doc, "文字の出し方 1", false);
        let own = Name::new(&doc.editor.project.animations[0].id);
        assert_eq!((clip(&doc).effects[0].own, clip(&doc).effects[0].get("in_secs")), ([Some(own); 2], 1.04), "0.8 秒の字 2 つが、3 割ずつずれる");
        assert!(["登場", "順番", "重なり", "開いて描く"].iter().all(|n| v.iter().any(|t| t.0 == *n)) && !v.iter().any(|t| t.0 == "飾りの色"), "{v:?}");
        // 登場だけを、別のものに
        press(&mut doc, "文字の出し方 1", false);
        press(&mut doc, "流れ星", false);
        let e = clip(&doc).effects[0].clone();
        assert_eq!((e.own, e.get("show_in"), e.get("show_out")), ([None, Some(own)], 2.0, 0.0));
        press(&mut doc, "流れ星", false);
        press(&mut doc, "文字の出し方 1", true);
        assert_eq!(clip(&doc).effects[0].own, [Some(own); 2]);
        doc.undo();
        assert_eq!(clip(&doc).effects[0].own, [None, Some(own)]);
    }
}

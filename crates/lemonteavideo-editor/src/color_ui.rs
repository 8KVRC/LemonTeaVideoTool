//! 色補正: インスペクターの「色補正」と、エフェクトの一覧から付けるとき。
//!
//! 補正の値はクリップに持つ（`Clip::color`）。タイムライン設定の「色拡張」がオンのときだけ付けられ、映像の内部処理は
//! 32-bit float（RGBA32F）になる。計算は合成（プレビュー・書き出し）で行う（`lemonteavideo_render::compose::grade_px`）。
//!
//! 基本補正・色相環（リフト / ガンマ / ゲイン）・トーンカーブ・LUT の 4 つ。数の値（基本補正・色相環・LUT の強さ）と、
//! 形の値（トーンカーブの形・LUT のファイル）にキーフレームを打てる。変えた値はカラーのパネルと同じく `grade_ui::commit_cmds` で入れる
//! （キーフレームのある値は再生位置のキーフレームを変え、なければ固定の値を変える）

use crate::state::Doc;
use eframe::egui::{self, pos2, vec2, Color32, Pos2, RichText, Sense, Shape, Stroke};
use lemonteavideo_core::color::{self, LutRef, ToneCurves, Wheel};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::{Clip, ColorCorrection};
use lemonteavideo_ui::theme::Pal;

/// 色拡張がオフのときの説明
pub const NEED_EXTENDED: &str = nt!("色補正を使うには、タイムライン設定の「色拡張」をオンにしてください (映像の内部処理が 32-bit float になります)");

/// 色拡張がオフのタイムラインで、色を変えるエフェクトが付いているときの説明
pub const OFF_BUT_USED: &str = nt!("このタイムラインは「色拡張」がオフですが、色を変えるエフェクトが付いています。そのまま効きます (この間は映像を 32-bit float で処理します)。外すことはできますが、値を変えるには色拡張をオンにしてください");

/// 自己テスト用: 次の描画で色相環の見出しまでインスペクターを送る
pub static SCROLL_TO_WHEELS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// クリップに色補正を付ける（エフェクトの一覧からドラッグしたとき）。知らせる文を返す
pub fn enable(doc: &mut Doc, clip_id: &str) -> Result<String, String> {
    if !doc.seq().settings.color_extended {
        return Err(lemonteavideo_i18n::tr(NEED_EXTENDED).into());
    }
    let Some((ti, ci)) = doc.seq().find_clip(clip_id) else { return Err(tr!("クリップがありません").into()) };
    if doc.seq().tracks[ti].clips[ci].color.is_some() {
        return Ok(tr!("このクリップにはもう色補正が付いています (インスペクターで調整できます)").into());
    }
    doc.apply(Command::SetClipColor { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), color: Some(ColorCorrection::default()) })?;
    Ok(tr!("色補正を付けました (インスペクターで調整できます)").into())
}

/// インスペクターの「色補正」
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    let sid = doc.seq_id.clone();
    let extended = doc.seq().settings.color_extended;
    let mut r = Ok(());
    if !extended && clip.color.is_none() {
        // 色拡張がオフ: エフェクト・映像のプラグインと同じく、灰色の見出しと「色拡張をオンにすると使えます」
        ui.label(RichText::new(tr!("色補正")).strong().color(ui.visuals().weak_text_color()));
        ui.label(RichText::new(tr!("色拡張をオンにすると使えます (タイムライン設定の「色拡張」。映像の内部処理が 32-bit float になります)")).small().weak());
        if ui.small_button(tr!("タイムライン設定を開く")).clicked() {
            doc.show_seq_settings = true;
        }
        ui.separator();
        return r;
    }
    ui.label(RichText::new(tr!("色補正")).strong());
    if !extended {
        // 色拡張がオフのタイムラインに付いている（貼り付け・ファイルの書き換えなど）: 消さずにそのまま効かせる（映像は 32-bit float で処理する）。
        // 外すことはできる。値を変えるには色拡張をオンにする
        ui.label(RichText::new(lemonteavideo_i18n::tr(OFF_BUT_USED)).small().weak());
        if ui.small_button(tr!("タイムライン設定を開く")).clicked() {
            doc.show_seq_settings = true;
        }
    }
    let mut on = clip.color.is_some();
    let cb = ui.add_enabled(extended || on, egui::Checkbox::new(&mut on, tr!("色補正を使う")));
    if cb.on_hover_text(tr!("基本補正・色相環 (リフト / ガンマ / ゲイン)・トーンカーブ・LUT で色を調整します (元のファイルは変えません)")).changed() {
        let c = on.then(ColorCorrection::default);
        r = doc.apply(Command::SetClipColor { timeline_id: sid.clone(), clip_id: clip.id.clone(), color: c }).map(|_| ());
    }
    if clip.color.is_none() || !on {
        ui.separator();
        return r;
    }
    // 編集拡張: キーフレームのある値は再生位置の値を出し、変えるとその時刻にキーフレームを置く
    let now = crate::keyframe_ui::local_now(doc, clip);
    let mut c = clip.color_at(now).unwrap_or_default();
    let before = c.clone();
    let mut kcmds: Vec<Command> = Vec::new();
    ui.add_enabled_ui(extended, |ui| {
        egui::CollapsingHeader::new(tr!("基本補正")).id_salt(("color basic", &clip.id)).default_open(true).show(ui, |ui| {
            basic_ui(ui, doc, clip, &mut c, &mut kcmds);
        });
        let h = egui::CollapsingHeader::new(tr!("色相環 (リフト / ガンマ / ゲイン)")).id_salt(("color wheels", &clip.id)).default_open(true).show(ui, |ui| {
            wheels_ui(ui, doc, clip, &mut c, &mut kcmds);
        });
        if SCROLL_TO_WHEELS.swap(false, std::sync::atomic::Ordering::Relaxed) {
            h.header_response.scroll_to_me(Some(egui::Align::Min));
        }
        egui::CollapsingHeader::new(tr!("トーンカーブ")).id_salt(("color curves", &clip.id)).default_open(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, Param::Curves));
                ui.label(RichText::new(if clip.is_animated(Param::Curves) { tr!("再生位置の形を編集しています (キーフレームの間は前後の形を混ぜます)") } else { tr!("◆ で形を時間で変えられます") }).small().weak());
            });
            curves_ui(ui, &clip.id, &mut c.curves);
        });
        egui::CollapsingHeader::new("LUT").id_salt(("color lut", &clip.id)).default_open(true).show(ui, |ui| {
            lut_ui(ui, doc, clip, &mut c, &mut kcmds);
        });
    });
    for k in kcmds {
        r = r.and(doc.apply(k).map(|_| ()));
    }
    // 変えた値: 数の値・形の値はキーフレームがあれば再生位置に置き、なければ固定の値を変える（カラーのパネルと同じ）。
    // 1 回のドラッグは 1 回の Undo
    if c != before {
        let cmds = crate::grade_ui::commit_cmds(doc, Vec::new(), clip, &before, &c);
        if !cmds.is_empty() {
            r = r.and(doc.apply_batch_merged(cmds, &format!("color:{}", clip.id)).map(|_| ()));
        }
    }
    ui.horizontal(|ui| {
        // 戻すのはここで見せている値 (基本補正・色相環・トーンカーブ・LUT) とそのキーフレームだけ。
        // カラーのパネルで付けたもの (ノード・キー・ウィンドウ・素材の色空間・粒子・グループなど) は消さない
        let animated: Vec<Param> = Param::COLOR.iter().chain(&Param::SHAPES).copied().filter(|p| clip.is_animated(*p)).collect();
        let cur = clip.color.clone().unwrap_or_default();
        if (!cur.primary_is_identity() || !animated.is_empty())
            && extended
            && ui.small_button(tr!("すべて元に戻す")).on_hover_text(tr!("基本補正・色相環・トーンカーブを 0 に戻し、LUT を外します (キーフレームも外します。カラーのパネルのノード・キー・ウィンドウ・グループなどはそのまま)")).clicked()
        {
            let mut cmds: Vec<Command> = animated.iter().map(|p| Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: clip.id.clone(), param: *p, keyframes: Vec::new() }).collect();
            cmds.push(Command::SetClipColor { timeline_id: sid.clone(), clip_id: clip.id.clone(), color: Some(cur.reset_primary()) });
            r = r.clone().and(doc.apply_batch(cmds).map(|_| ()));
        }
    });
    ui.separator();
    r
}

fn basic_ui(ui: &mut egui::Ui, doc: &Doc, clip: &Clip, c: &mut ColorCorrection, kcmds: &mut Vec<Command>) {
    egui::Grid::new(("color", &clip.id)).num_columns(2).show(ui, |ui| {
        let rows: [(Param, &str, &str, &mut f64, f64, f64, f64, &str); 5] = [
            (Param::Exposure, tr!("露出"), tr!("光の量を段で変えます (+1 段で 2 倍の明るさ)"), &mut c.exposure, -4.0, 4.0, 0.01, tr!(" 段")),
            (Param::Contrast, tr!("コントラスト"), tr!("中間の明るさを中心に、明暗の差を広げる (+) / 狭める (-)"), &mut c.contrast, -100.0, 100.0, 1.0, ""),
            (Param::Saturation, tr!("彩度"), tr!("色の濃さ (-100 で白黒、+100 で 2 倍)"), &mut c.saturation, -100.0, 100.0, 1.0, ""),
            (Param::Temperature, tr!("色温度"), tr!("+ で暖かく (赤み)、- で冷たく (青み)"), &mut c.temperature, -100.0, 100.0, 1.0, ""),
            (Param::Tint, tr!("色かぶり"), tr!("+ でマゼンタ寄り、- で緑寄り"), &mut c.tint, -100.0, 100.0, 1.0, ""),
        ];
        for (p, name, hint, v, lo, hi, step, suffix) in rows {
            ui.horizontal(|ui| {
                kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, p));
                ui.label(name).on_hover_text(hint);
            });
            let r = ui.add(crate::edit_widgets::slider(v, lo..=hi).step_by(step).suffix(suffix));
            crate::edit_widgets::centered(ui, r, v, 0.0, name).on_hover_text(crate::edit_widgets::reset_tip());
            ui.end_row();
        }
    });
}

/// 輪の中の点（青み・赤み）の色（表示用）: 灰色に、その向きの色差を足した色
fn wheel_color(cb: f32, cr: f32) -> Color32 {
    let w = Wheel { cb: cb as f64 * 100.0, cr: cr as f64 * 100.0, luma: 0.0 };
    let [r, g, b] = w.rgb();
    let f = |v: f64| ((0.5 + v * 0.9).clamp(0.0, 1.0) * 255.0) as u8;
    Color32::from_rgb(f(r), f(g), f(b))
}

/// 色相環の 1 つの輪（色の向きをドラッグ、ダブルクリックで中心に戻す）と、明るさのスライダー
pub(crate) fn wheel_widget(ui: &mut egui::Ui, w: &mut Wheel, size: f32, name: &str, hint: &str) {
    ui.vertical(|ui| {
        ui.set_width(size);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(name).small()).on_hover_text(hint);
        });
        let (resp, painter) = ui.allocate_painter(vec2(size, size), Sense::click_and_drag());
        let center = resp.rect.center();
        let rad = size * 0.5 - 3.0;
        // 輪: 中心から外へ、角度ごとに色を変えた三角形の帯
        let mut mesh = egui::Mesh::default();
        let (seg, rings) = (48usize, 4usize);
        for ring in 0..=rings {
            let t = ring as f32 / rings as f32;
            for s in 0..seg {
                let a = s as f32 / seg as f32 * std::f32::consts::TAU;
                let (x, y) = (a.cos() * t, a.sin() * t);
                mesh.colored_vertex(pos2(center.x + x * rad, center.y - y * rad), wheel_color(x, y));
            }
        }
        for ring in 0..rings as u32 {
            for s in 0..seg as u32 {
                let i0 = ring * seg as u32 + s;
                let i1 = ring * seg as u32 + (s + 1) % seg as u32;
                let (j0, j1) = (i0 + seg as u32, i1 + seg as u32);
                mesh.add_triangle(i0, i1, j1);
                mesh.add_triangle(i0, j1, j0);
            }
        }
        painter.add(Shape::mesh(mesh));
        let pal = Pal::of(ui);
        painter.circle_stroke(center, rad, Stroke::new(1.0, pal.gray(90)));
        painter.line_segment([pos2(center.x - rad, center.y), pos2(center.x + rad, center.y)], Stroke::new(0.5, Color32::from_black_alpha(70)));
        painter.line_segment([pos2(center.x, center.y - rad), pos2(center.x, center.y + rad)], Stroke::new(0.5, Color32::from_black_alpha(70)));
        if resp.double_clicked() {
            w.cb = 0.0;
            w.cr = 0.0;
        } else if resp.dragged() || resp.drag_started() {
            if let Some(p) = resp.interact_pointer_pos() {
                let mut v = vec2((p.x - center.x) / rad, (center.y - p.y) / rad);
                // 細かく動かす（Shift）。丸める前の値に足していく (丸めた値に足すと、ゆっくり動かしたときに進まない)
                let kept = resp.id.with("fine");
                if ui.input(|i| i.modifiers.shift) {
                    let old = if resp.drag_started() { None } else { ui.data(|d| d.get_temp::<egui::Vec2>(kept)) }.unwrap_or(vec2(w.cb as f32 / 100.0, w.cr as f32 / 100.0));
                    v = old + resp.drag_delta() * vec2(1.0, -1.0) / rad * 0.2;
                }
                if v.length() > 1.0 {
                    v /= v.length();
                }
                ui.data_mut(|d| d.insert_temp(kept, v));
                w.cb = (v.x as f64 * 100.0).round();
                w.cr = (v.y as f64 * 100.0).round();
            }
        }
        let puck = pos2(center.x + w.cb as f32 / 100.0 * rad, center.y - w.cr as f32 / 100.0 * rad);
        painter.circle(puck, 4.5, wheel_color(w.cb as f32 / 100.0, w.cr as f32 / 100.0), Stroke::new(1.5, Color32::WHITE));
        painter.circle_stroke(puck, 6.0, Stroke::new(1.0, Color32::BLACK));
        resp.on_hover_text(tf!("{hint}\nドラッグで色の向き (Shift で細かく)、ダブルクリックで中心に戻す\n青み {:+.0} / 赤み {:+.0}", w.cb, w.cr));
        // 輪と同じ幅にして、真ん中 (0) を輪の縦の線にそろえる
        ui.spacing_mut().slider_width = size;
        let r = ui.add(crate::edit_widgets::slider(&mut w.luma, -100.0..=100.0).step_by(1.0).show_value(false));
        crate::edit_widgets::centered(ui, r, &mut w.luma, 0.0, &tf!("{name}の明るさ"))
            .on_hover_text(format!("{}\n{}", tf!("{name}の明るさ ({:+.0})。右で明るく、左で暗く", w.luma), crate::edit_widgets::reset_tip()));
    });
}

fn wheels_ui(ui: &mut egui::Ui, doc: &Doc, clip: &Clip, c: &mut ColorCorrection, kcmds: &mut Vec<Command>) {
    ui.label(RichText::new(tr!("暗部 (リフト)・中間 (ガンマ)・明部 (ゲイン) ごとに、色の向きと明るさを変えます")).small().weak());
    // 輪の間の空き 2 つと、スクロールバーの分を引く
    let size = ((ui.available_width() - 2.0 * ui.spacing().item_spacing.x - 18.0) / 3.0).clamp(56.0, 110.0);
    ui.horizontal(|ui| {
        wheel_widget(ui, &mut c.wheels.lift, size, tr!("リフト"), tr!("暗部の色と明るさ (白はそのまま)"));
        wheel_widget(ui, &mut c.wheels.gamma, size, tr!("ガンマ"), tr!("中間の明るさの色と明るさ (黒と白はそのまま)"));
        wheel_widget(ui, &mut c.wheels.gain, size, tr!("ゲイン"), tr!("明部の色と明るさ (黒はそのまま)"));
    });
    egui::CollapsingHeader::new(RichText::new(tr!("数値・キーフレーム")).small()).id_salt(("wheel values", &clip.id)).show(ui, |ui| {
        egui::Grid::new(("wheel grid", &clip.id)).num_columns(2).show(ui, |ui| {
            let ws = &mut c.wheels;
            let rows: [(Param, &str, &mut f64); 9] = [
                (Param::LiftCb, tr!("+ で青、- で黄"), &mut ws.lift.cb),
                (Param::LiftCr, tr!("+ で赤、- でシアン"), &mut ws.lift.cr),
                (Param::LiftLuma, tr!("暗部を明るく (+) / 暗く (-)"), &mut ws.lift.luma),
                (Param::GammaCb, tr!("+ で青、- で黄"), &mut ws.gamma.cb),
                (Param::GammaCr, tr!("+ で赤、- でシアン"), &mut ws.gamma.cr),
                (Param::GammaLuma, tr!("中間を明るく (+) / 暗く (-)"), &mut ws.gamma.luma),
                (Param::GainCb, tr!("+ で青、- で黄"), &mut ws.gain.cb),
                (Param::GainCr, tr!("+ で赤、- でシアン"), &mut ws.gain.cr),
                (Param::GainLuma, tr!("明部を明るく (+) / 暗く (-)"), &mut ws.gain.luma),
            ];
            for (p, hint, v) in rows {
                ui.horizontal(|ui| {
                    kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, p));
                    ui.label(RichText::new(p.label()).small()).on_hover_text(hint);
                });
                ui.add(crate::edit_widgets::value(v, -100.0..=100.0).speed(0.5));
                ui.end_row();
            }
        });
    });
}

/// カーブの名前と線の色
const CURVES: [(&str, [u8; 3]); 4] = [(nt!("明るさ"), [230, 230, 230]), ("R", [235, 80, 80]), ("G", [90, 210, 100]), ("B", [90, 140, 245])];

fn curve_of(c: &mut ToneCurves, i: usize) -> &mut color::CurvePoints {
    match i {
        0 => &mut c.luma,
        1 => &mut c.red,
        2 => &mut c.green,
        _ => &mut c.blue,
    }
}

/// トーンカーブの編集（点をドラッグ、空いた所をクリックして点を足す、点をダブルクリック / 右クリックで消す）
pub(crate) fn curves_ui(ui: &mut egui::Ui, clip_id: &str, curves: &mut ToneCurves) {
    let id = ui.make_persistent_id(("curve channel", clip_id));
    let mut ch: usize = ui.data(|d| d.get_temp(id)).unwrap_or(0);
    ui.horizontal(|ui| {
        for (i, (name, _)) in CURVES.iter().enumerate() {
            let name = lemonteavideo_i18n::tr(name);
            let used = !color::curve_is_identity(curve_of(curves, i));
            let label = if used { format!("{name} *") } else { name.to_string() };
            let hint = if i == 0 { tr!("R・G・B 全体の明るさのカーブ (先に掛けます)") } else { tr!("この色だけのカーブ (明るさのカーブのあとに掛けます)") };
            if ui.selectable_label(ch == i, label).on_hover_text(hint).clicked() {
                ch = i;
            }
        }
        if !color::curve_is_identity(curve_of(curves, ch)) && ui.small_button(tr!("戻す")).on_hover_text(tr!("このカーブを直線 (何もしない) に戻します")).clicked() {
            curve_of(curves, ch).clear();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, ch));
    let size = (ui.available_width() - 18.0).clamp(120.0, 220.0);
    let (resp, painter) = ui.allocate_painter(vec2(size, size), Sense::click_and_drag());
    let pal = Pal::of(ui);
    painter.rect_filled(resp.rect, 2.0, pal.gray(28));
    let rect = resp.rect.shrink(6.0);
    let to_screen = |p: [f64; 2]| pos2(rect.left() + p[0] as f32 * rect.width(), rect.bottom() - p[1] as f32 * rect.height());
    let from_screen = |q: Pos2| [(((q.x - rect.left()) / rect.width()) as f64).clamp(0.0, 1.0), (((rect.bottom() - q.y) / rect.height()) as f64).clamp(0.0, 1.0)];
    for k in 0..=4 {
        let t = k as f32 / 4.0;
        let s = Stroke::new(if k % 4 == 0 { 1.0 } else { 0.5 }, pal.gray(60));
        painter.line_segment([pos2(rect.left() + t * rect.width(), rect.top()), pos2(rect.left() + t * rect.width(), rect.bottom())], s);
        painter.line_segment([pos2(rect.left(), rect.top() + t * rect.height()), pos2(rect.right(), rect.top() + t * rect.height())], s);
    }
    painter.line_segment([to_screen([0.0, 0.0]), to_screen([1.0, 1.0])], Stroke::new(0.5, pal.gray(80)));
    // 編集: 空なら両端の点から始める
    let mut pts = curve_of(curves, ch).clone();
    if pts.is_empty() {
        pts = color::identity_curve();
    }
    let drag_id = ui.make_persistent_id(("curve drag", clip_id));
    let mut drag: Option<usize> = ui.data(|d| d.get_temp(drag_id)).flatten();
    let near = |q: Pos2, pts: &[[f64; 2]]| pts.iter().enumerate().map(|(i, p)| (i, to_screen(*p).distance(q))).filter(|(_, d)| *d < 9.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i);
    let mut changed = false;
    // 点を足す（同じ入力の近くに点があれば、その点を使う）
    let add = |pts: &mut Vec<[f64; 2]>, p: [f64; 2]| -> Option<usize> {
        if let Some(i) = pts.iter().position(|q| (q[0] - p[0]).abs() < 0.01) {
            return Some(i);
        }
        if pts.len() >= color::CURVE_MAX_POINTS {
            return None;
        }
        let i = pts.partition_point(|q| q[0] < p[0]);
        pts.insert(i, p);
        Some(i)
    };
    if resp.drag_started() {
        if let Some(q) = resp.interact_pointer_pos() {
            drag = near(q, &pts).or_else(|| add(&mut pts, from_screen(q)));
            changed = drag.is_some();
        }
    }
    if resp.dragged() {
        if let (Some(i), Some(q)) = (drag, resp.interact_pointer_pos()) {
            if i < pts.len() {
                let mut p = from_screen(q);
                // 隣の点を越えない
                let lo = if i > 0 { pts[i - 1][0] + 0.01 } else { 0.0 };
                let hi = if i + 1 < pts.len() { pts[i + 1][0] - 0.01 } else { 1.0 };
                p[0] = p[0].clamp(lo, hi.max(lo));
                p = [(p[0] * 1000.0).round() / 1000.0, (p[1] * 1000.0).round() / 1000.0];
                if pts[i] != p {
                    pts[i] = p;
                    changed = true;
                }
            }
        }
    }
    if resp.drag_stopped() {
        drag = None;
    }
    if resp.double_clicked() || resp.secondary_clicked() {
        if let Some(i) = resp.interact_pointer_pos().and_then(|q| near(q, &pts)) {
            if pts.len() > 2 {
                pts.remove(i);
                changed = true;
            }
        }
    } else if resp.clicked() {
        if let Some(q) = resp.interact_pointer_pos() {
            if near(q, &pts).is_none() && add(&mut pts, from_screen(q)).is_some() {
                changed = true;
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(drag_id, drag));
    if changed {
        *curve_of(curves, ch) = if color::curve_is_identity(&pts) { Vec::new() } else { pts.clone() };
    }
    // 描く: ほかのカーブは薄く、選んでいるカーブは濃く
    for (i, (_, rgb)) in CURVES.iter().enumerate() {
        let c = if i == ch { pts.clone() } else { curve_of(curves, i).clone() };
        if i != ch && color::curve_is_identity(&c) {
            continue;
        }
        let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        let col = if i == ch { col } else { col.gamma_multiply(0.35) };
        let line: Vec<Pos2> = (0..=96).map(|k| k as f64 / 96.0).map(|x| to_screen([x, color::eval_curve(&c, x).clamp(0.0, 1.0)])).collect();
        painter.add(Shape::line(line, Stroke::new(if i == ch { 1.8 } else { 1.0 }, col)));
        if i == ch {
            for (j, p) in c.iter().enumerate() {
                let fill = if Some(j) == drag { col } else { pal.gray(28) };
                painter.circle(to_screen(*p), 4.0, fill, Stroke::new(1.5, col));
            }
        }
    }
    let hover = match resp.hover_pos().map(from_screen) {
        Some([x, y]) => tf!("入力 {:.0}% → 出力 {:.0}% の位置", x * 100.0, y * 100.0),
        None => String::new(),
    };
    resp.on_hover_text(tf!("点をドラッグして動かす / 空いた所をクリックして点を足す (最大 {} 個) / 点をダブルクリックか右クリックで消す\n{hover}", color::CURVE_MAX_POINTS));
}

pub(crate) fn lut_ui(ui: &mut egui::Ui, doc: &Doc, clip: &Clip, c: &mut ColorCorrection, kcmds: &mut Vec<Command>) {
    ui.label(RichText::new(tr!("色の変換表 (.cube の 3D LUT) を掛けます。強さで元の色と混ぜます")).small().weak());
    ui.horizontal(|ui| {
        kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, Param::LutFile));
        if ui.button(tr!("ファイルを選ぶ...")).on_hover_text(tr!(".cube の 3D LUT を選びます (ファイルの場所を覚えます。協力者に渡す ZIP・フォルダにも入ります)")).clicked() {
            let mut dlg = rfd::FileDialog::new().add_filter("3D LUT (.cube)", &["cube"]);
            if let Some(dir) = c.lut.as_ref().and_then(|l| std::path::Path::new(&l.path).parent().map(|p| p.to_path_buf())) {
                dlg = dlg.set_directory(dir);
            }
            if let Some(p) = dlg.pick_file() {
                let strength = c.lut.as_ref().map_or(100.0, |l| l.strength);
                c.lut = Some(LutRef { path: p.to_string_lossy().into_owned(), strength });
            }
        }
        if c.lut.is_some() && ui.small_button(tr!("外す")).on_hover_text(if clip.is_animated(Param::LutFile) { tr!("再生位置のキーフレームを「LUT なし」にします") } else { tr!("LUT を外します") }).clicked() {
            c.lut = None;
        }
    });
    if clip.is_animated(Param::LutFile) {
        ui.label(RichText::new(tr!("再生位置のキーフレームのファイルです。キーフレームの間は前後の LUT を混ぜます")).small().weak());
    }
    let Some(l) = c.lut.as_mut() else { return };
    let name = std::path::Path::new(&l.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match color::load_lut(std::path::Path::new(&l.path)) {
        Ok(t) => {
            let title = if t.title.is_empty() { String::new() } else { format!(" ({})", t.title) };
            ui.label(RichText::new(tf!("{name}{title}: {} 点", t.size)).small()).on_hover_text(&l.path);
        }
        Err(e) => {
            ui.label(RichText::new(tf!("{e} (LUT なしで描きます)")).small().color(Pal::of(ui).warn())).on_hover_text(&l.path);
        }
    }
    ui.horizontal(|ui| {
        kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, Param::LutStrength));
        ui.label(tr!("強さ")).on_hover_text(tr!("0% で元の色、100% で LUT の色"));
        ui.add(crate::edit_widgets::slider(&mut l.strength, 0.0..=100.0).step_by(1.0).suffix("%"));
    });
}

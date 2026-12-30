//! プレビュー上での位置・サイズの調整: 選択中のクリップ（映像・画像・マルチカメラ・文字）の枠を表示し、
//! 枠の中をドラッグで移動、四隅のハンドルのドラッグで拡大縮小する。
//! 移動は Shift で縦か横だけ（動かし始めの向きで決めて、Shift を離すまで変えない）、Ctrl で中央・端への吸着を止める。
//! 文字のクリップの移動は文字の位置（インスペクターの「文字」の位置）を変える。
//!
//! 枠の大きさは合成エンジンと同じ規則で求める: 映像・画像は素材の解像度 × scale（グループはそのタイムラインの解像度 × scale）、
//! 文字は描いた大きさ（文字は拡大を使わないので、四隅のドラッグは文字の大きさ・縁取りの太さを変える。描き直すのでぼやけない）。
//! 手ブレ補正を付けた素材のクリップは、補正の拡大率も掛ける（`lemonteavideo_render::stabilize::zoom`）。フレームごとのずれ・回転（揺れの
//! 打ち消し）は枠には入れない（枠が揺れて掴みにくくなるため）。

use crate::state::Doc;
use eframe::egui::{self, Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{ClipSource, Rational, TextStyle, TextUnderline, TrackKind, Transform};
use std::collections::HashMap;

/// 文字の描画サイズの記録（文字・書式ごと）
#[derive(Default)]
pub struct TransformUi {
    text: lemonteavideo_render::text::TextRenderer,
    text_sizes: HashMap<String, (f64, f64)>,
    /// 移動のドラッグを始めたときの画面上の中心の位置 (x, y)。ドラッグ全体の移動量から求めて整数に丸める
    move_start: Option<(f64, f64)>,
    /// Shift で縦か横だけに動かす向き（true = 横）。一度決めたら Shift を離すかドラッグを終えるまで変えない
    axis_lock: Option<bool>,
    /// 掴んでから動かしたか（押しただけでは、丸めや吸着で位置を変えない）
    moved: bool,
    /// 四隅を掴んだ所の、角の点からのずれ
    grab: egui::Vec2,
    /// 立体の VR: つまみを右目の側に出す（`vr_space::eye_rect`）
    right_eye: bool,
}

/// 映像・画像・マルチカメラ・グループのクリップの、拡大 100% の大きさ（素材の解像度。グループはそのタイムラインの解像度。
/// マルチカメラは時刻 `at`（タイムラインの時刻）のアングルの素材）。文字・大きさの分からないものは None
pub fn source_size(p: &lemonteavideo_core::Project, c: &lemonteavideo_core::Clip, at: Rational) -> Option<(f64, f64)> {
    // VR から切り出した画面は、クリップのあるタイムラインと同じ大きさ
    if c.reframed() {
        let s = &p.sequences.iter().find(|s| s.find_clip(&c.id).is_some())?.settings;
        return Some((s.width as f64, s.height as f64));
    }
    let size = picture_size(p, c, at)?;
    // VR の空間に置く平らな絵は、置く枠に収めた大きさ（合成と同じ）
    if p.sequences.iter().any(|s| s.settings.vr.is_vr()) {
        if let Some(s) = p.sequences.iter().find(|s| s.settings.vr.is_vr() && s.find_clip(&c.id).is_some()).filter(|s| p.floats(s, c)) {
            let (w, h) = lemonteavideo_core::vr::canvas(s.settings.width, s.settings.height);
            let k = (w as f64 / size.0).min(h as f64 / size.1);
            return Some((size.0 * k, size.1 * k));
        }
    }
    Some(size)
}

/// 素材・グループの元の大きさ（`source_size`）
fn picture_size(p: &lemonteavideo_core::Project, c: &lemonteavideo_core::Clip, at: Rational) -> Option<(f64, f64)> {
    match &c.source {
        ClipSource::Media { media_id, stream_index } => {
            let v = p.media(media_id)?.stream_out(*stream_index)?;
            Some((v.width as f64, v.height as f64))
        }
        ClipSource::Sequence { timeline_id, angle_id: Some(angle), .. } => {
            let mc = p.sequence(timeline_id)?;
            let hit = mc.angle_at(angle, c.local_time(at)).or_else(|| mc.angle_at(angle, c.source_in))?;
            // 映像が何本もあるファイルの別の映像トラックは、その映像トラックの大きさ (合成と同じ)
            let v = p.media(&hit.media_id)?.stream_out(hit.stream_index)?;
            // マルチカメラの画面からはみ出す素材は、合成と同じくマルチカメラの画面 (中で切れたもの) の大きさ
            // (`render::timeline::TimelineView::angle_content`)
            let g = &mc.settings;
            if v.width > g.width || v.height > g.height {
                return Some((g.width as f64, g.height as f64)).filter(|(w, h)| *w > 0.0 && *h > 0.0);
            }
            Some((v.width as f64, v.height as f64))
        }
        ClipSource::Sequence { timeline_id, angle_id: None, .. } => {
            let g = &p.sequence(timeline_id)?.settings;
            Some((g.width as f64, g.height as f64))
        }
        ClipSource::Animation { animation_id, .. } => p.animation(animation_id).map(|a| (a.width as f64, a.height as f64)),
        ClipSource::Text { .. } => None,
    }
    .filter(|(w, h)| *w > 0.0 && *h > 0.0)
}

const IDENTITY: Transform = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };

impl TransformUi {
    /// 別のプロジェクトに替わる: 途中のドラッグを捨てる
    pub fn leave_project(&mut self) {
        self.move_start = None;
        self.axis_lock = None;
    }

    /// 再生位置にある選択中の映像系クリップ: (クリップ ID, 拡大前の大きさ (シーケンスのピクセル), 文字の位置のずれ, 変形, 文字の書式)
    pub(crate) fn target(&mut self, doc: &Doc) -> Option<(String, (f64, f64), (f64, f64), Transform, Option<TextStyle>)> {
        // (マイクロ秒に丸めると、クリップの頭のちょうどのコマで、クリップの外とみなすことがある)
        let at = Rational::from_seconds_on_grid(doc.position(), doc.fps());
        let s = doc.seq();
        let p = &doc.editor.project;
        for t in s.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video) {
            for c in t.clips.iter().filter(|c| doc.selected.contains(&c.id) && c.start <= at && at < c.end()) {
                // 編集拡張: キーフレームのある値は再生位置の値
                let tf = c.transform_at(c.local_time(at).as_f64()).unwrap_or(IDENTITY);
                // 大きさが分からないクリップ（素材の情報がないなど）は飛ばして次へ
                let r: Option<((f64, f64), (f64, f64))> = (|| Some(match &c.source {
                    ClipSource::Media { media_id, stream_index } => {
                        let (w, h) = source_size(p, c, at)?;
                        // 手ブレ補正の拡大（合成と同じ。別の映像トラックは補正しない。A105）
                        let z = c
                            .stabilize
                            .as_ref()
                            .filter(|_| p.media(media_id).is_some_and(|m| m.other_video_stream(*stream_index).is_none()))
                            .and_then(|st| lemonteavideo_render::stabilize::zoom(p, media_id, c.media_time_f64(at.as_f64(), s.settings.frame_secs()), st))
                            .unwrap_or(1.0);
                        ((w * z, h * z), (0.0, 0.0))
                    }
                    ClipSource::Sequence { .. } | ClipSource::Animation { .. } => (source_size(p, c, at)?, (0.0, 0.0)),
                    ClipSource::Text { text, style } => {
                        // 枠の大きさは再生位置の文字の値（大きさ・縁取りなどのキーフレーム）で測る
                        let animated = c.text_look_at(c.local_time(at).as_f64()).unwrap_or_else(|| style.clone());
                        let style = &animated;
                        // 2 重の縁取りの太さ (合成と同じく縁取りの外側に、上下左右に足す)
                        let border = c
                            .effects_at(c.local_time(at).as_f64())
                            .iter()
                            .find(|e| e.kind == lemonteavideo_core::effects::EffectKind::TextBorder)
                            .map_or(0.0, |e| e.get("border").max(0.0).ceil());
                        // 位置・要素の色は大きさに関係ないので外す（ドラッグで動かすたび・色が変わるたびに測り直さないように）
                        let key = format!("{text}\u{0}{:?}\u{0}{border}", TextStyle { x: 0.0, y: 0.0, parts: Vec::new(), ..style.clone() });
                        if !self.text_sizes.contains_key(&key) {
                            if self.text_sizes.len() > 256 {
                                self.text_sizes.clear();
                            }
                            let size = self.text.measure(text, style).map(|(w, h)| (w as f64 + border * 2.0, h as f64 + border * 2.0)).unwrap_or((style.size, style.size));
                            self.text_sizes.insert(key.clone(), size);
                        }
                        // 縦の中心が見た目なら、枠 (行の高さの範囲) を合成と同じだけ下へずらす
                        let dy = if style.v_center.is_line() { 0.0 } else { self.text.ink_offset_xy(text, style, [1.0, 1.0]).unwrap_or(0.0) };
                        (self.text_sizes[&key], (style.x, style.y + dy))
                    }
                }))();
                if let Some(r) = r {
                    let style = match &c.source {
                        ClipSource::Text { style, .. } => Some(style.clone()),
                        _ => None,
                    };
                    // 表示比率の分も枠に入れる（合成と同じ大きさ）
                    let size = (r.0.0 * tf.aspect_x.max(0.0), r.0.1 * tf.aspect_y.max(0.0));
                    return Some((c.id.clone(), size, r.1, tf, style));
                }
            }
        }
        None
    }

    /// プレビュー（`pic` に表示中）の上に枠を描き、ドラッグを受け付ける
    pub fn overlay(&mut self, ui: &mut egui::Ui, pic: Rect, doc: &mut Doc, msg: &mut Option<String>) {
        let Some((clip_id, (bw, bh), (ox, oy), tf, text_style)) = self.target(doc) else { return };
        let s = doc.seq().settings.clone();
        // 立体の VR は、片目の画面の中で動かす（合成と同じ）
        let (eye, twin) = crate::vr_space::eye_rect(ui, pic, doc, &clip_id, &mut self.right_eye);
        let [_, _, pw, ph] = if twin.is_some() { s.vr.part(false) } else { [0.0, 0.0, 1.0, 1.0] };
        let (pic, bw, bh) = (eye, bw * pw, bh * ph);
        let (sw, sh) = (s.width as f64 * pw, s.height as f64 * ph);
        let k = pic.width() as f64 / sw;
        let to_screen = |x: f64, y: f64| pos2(pic.left() + ((sw / 2.0 + x) * k) as f32, pic.top() + ((sh / 2.0 + y) * k) as f32);
        let c = to_screen(ox + tf.x, oy + tf.y);
        let half = vec2((bw * tf.scale * k / 2.0) as f32, (bh * tf.scale * k / 2.0) as f32);
        let rot = tf.rotation_deg.to_radians() as f32;
        let rotp = |v: egui::Vec2| c + vec2(v.x * rot.cos() - v.y * rot.sin(), v.x * rot.sin() + v.y * rot.cos());
        let corners = [rotp(vec2(-half.x, -half.y)), rotp(vec2(half.x, -half.y)), rotp(vec2(half.x, half.y)), rotp(vec2(-half.x, half.y))];
        let painter = ui.painter_at(pic.expand(12.0));
        let line = Stroke::new(1.5, Color32::from_rgb(90, 170, 255));
        for i in 0..4 {
            painter.line_segment([corners[i], corners[(i + 1) % 4]], line);
        }
        painter.circle_stroke(c, 4.0, line);
        // もう片方の目にも、同じ枠（つまみはポインターのある側だけ）
        if let Some(d) = twin {
            let other = ui.painter_at(pic.translate(d).expand(12.0));
            for i in 0..4 {
                other.line_segment([corners[i] + d, corners[(i + 1) % 4] + d], Stroke::new(1.0, line.color.gamma_multiply(0.6)));
            }
        }
        let sid = doc.seq_id.clone();
        let key = format!("tf:{clip_id}");
        let mut new_tf: Option<Transform> = None;
        // 文字: 四隅のドラッグでの大きさの倍率
        let mut text_k: Option<f64> = None;
        // 移動後の画面上の中心の位置
        let mut new_pos: Option<(f64, f64)> = None;
        let mut stopped = false;
        // 枠の中（移動）は四隅より先に登録する（後から登録したものが上になるので、四隅のつまみを枠の中に取られない）
        let body = Rect::from_points(&corners);
        let body_resp = ui.interact(body, egui::Id::unique("tf-body"), Sense::drag());
        // 四隅: 拡大縮小（中心からの距離の比）。つまみは見た目より少し広くつかめる
        for (i, p) in corners.iter().enumerate() {
            let hr = Rect::from_center_size(*p, vec2(10.0, 10.0));
            painter.rect_filled(hr, 1.0, Color32::WHITE);
            painter.rect_stroke(hr, 1.0, line, StrokeKind::Inside);
            let resp = ui.interact(hr.expand(6.0), egui::Id::unique(("tf-corner", i)), Sense::drag());
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(if i % 2 == 0 { egui::CursorIcon::ResizeNwSe } else { egui::CursorIcon::ResizeNeSw });
            }
            if resp.drag_started() {
                self.grab = ui.input(|i| i.pointer.press_origin()).map_or(egui::Vec2::ZERO, |o| *p - o);
            }
            // 動いていない間は何もしない（今の大きさに比を掛け続けると、計算の誤差で少しずつ変わり続けて、描き直しが終わらない）
            let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
            if let (true, true, Some(pp)) = (resp.dragged(), moved, resp.interact_pointer_pos()) {
                let d0 = (*p - c).length().max(1.0);
                // 角の点から少しずれた所を掴んでも、そのずれを保つ（掴んだだけで大きさが変わらないように）
                let d1 = (pp + self.grab - c).length().max(1.0);
                let k = (d1 / d0) as f64;
                if text_style.is_some() {
                    text_k = Some(k);
                    // 移動の処理を止める（拡大縮小の途中）
                    new_tf = Some(tf.clone());
                } else {
                    let mut t = tf.clone();
                    t.scale = (tf.scale * k).clamp(0.01, 20.0);
                    new_tf = Some(t);
                }
            }
            stopped |= resp.drag_stopped();
        }
        // 枠の中: 移動（画面の中央・端に吸着。Shift で縦か横だけ、Ctrl で吸着しない）
        let resp = body_resp;
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
        }
        if resp.drag_started() || !resp.dragged() {
            self.move_start = resp.drag_started().then_some((ox + tf.x, oy + tf.y));
            self.axis_lock = None;
            self.moved = false;
        }
        let origin = ui.input(|i| i.pointer.press_origin());
        if let (true, None, Some((x0, y0)), Some(o), Some(pp)) = (resp.dragged(), &new_tf, self.move_start, origin, resp.interact_pointer_pos()) {
            // マウスでの移動は整数の位置にする (数値の直接入力は小数のまま)。
            // 1 フレームごとの移動量を丸めると拡大表示でゆっくり動かしたときに動かないので、ドラッグ全体の移動量から求める
            let mut d = pp - o;
            self.moved |= d.length() >= 3.0;
            let m = ui.input(|i| i.modifiers);
            // Shift: 縦か横だけ。向きは、ドラッグを始めた所から 6px 以上動いた時点の大きい方で決め、Shift を離すまで変えない
            // （毎回大きい方を選ぶと、斜め気味に動かしたときに向きが入れ替わってがたつく）。決まるまでは動かさない
            if m.shift {
                if self.axis_lock.is_none() && d.length() >= 6.0 {
                    self.axis_lock = Some(d.x.abs() >= d.y.abs());
                }
                match self.axis_lock {
                    Some(true) => d.y = 0.0,
                    Some(false) => d.x = 0.0,
                    None => d = vec2(0.0, 0.0),
                }
            } else {
                self.axis_lock = None;
            }
            let (mut x, mut y) = (x0 + d.x as f64 / k, y0 + d.y as f64 / k);
            // Ctrl: 吸着しない。縦か横だけのときは、止めている向きは吸着させない
            if !m.ctrl {
                if !(m.shift && d.x == 0.0) {
                    x = snap_axis(x, bw * tf.scale, sw / 2.0, 8.0 / k);
                }
                if !(m.shift && d.y == 0.0) {
                    y = snap_axis(y, bh * tf.scale, sh / 2.0, 8.0 / k);
                }
            }
            if self.moved {
                new_pos = Some((x.round(), y.round()));
            }
        }
        stopped |= resp.drag_stopped();
        let dragging = resp.dragged();
        if resp.hovered() && !resp.dragged() {
            resp.on_hover_text(tr!("ドラッグで移動 (中央・画面の端に吸着。Shift で縦か横だけ: 動かし始めた向きに固定、Ctrl で吸着しない)、四隅で拡大縮小。数値はインスペクターで"));
        }
        // Shift で向きを決めたとき: 動ける向きの線（ドラッグを始めた位置を通る）
        if let (Some(h), Some((x0, y0)), true) = (self.axis_lock, self.move_start, dragging) {
            let p0 = to_screen(x0, y0);
            let guide = Stroke::new(1.0, Color32::from_rgba_unmultiplied(90, 170, 255, 160));
            if h {
                painter.line_segment([pos2(pic.left(), p0.y), pos2(pic.right(), p0.y)], guide);
            } else {
                painter.line_segment([pos2(p0.x, pic.top()), pos2(p0.x, pic.bottom())], guide);
            }
        }
        // 吸着中の中央線
        let center = new_pos.or(new_tf.as_ref().map(|t| (ox + t.x, oy + t.y)));
        if let Some((cx, cy)) = center {
            if cx.abs() < 0.5 {
                painter.line_segment([pos2(pic.center().x, pic.top()), pos2(pic.center().x, pic.bottom())], Stroke::new(1.0, Color32::from_rgb(255, 80, 200)));
            }
            if cy.abs() < 0.5 {
                painter.line_segment([pos2(pic.left(), pic.center().y), pos2(pic.right(), pic.center().y)], Stroke::new(1.0, Color32::from_rgb(255, 80, 200)));
            }
        }
        // 一緒に変えるキーフレームの値（文字の四隅）
        let mut also: Option<Command> = None;
        let cmd = match (new_pos, text_style) {
            // 文字の四隅: 大きさ・縁取りの太さ・シャドウを変える（0.1 px に丸める）
            (_, Some(st)) if text_k.is_some() => {
                use lemonteavideo_core::keyframe::Param;
                let k = text_k.unwrap();
                // 枠は再生位置の値（キーフレーム）で測っているので、その大きさからの倍率にする
                let clip = doc.seq().find_clip(&clip_id).map(|(ti, ci)| doc.seq().tracks[ti].clips[ci].clone());
                let at = clip.as_ref().map(|c| crate::keyframe_ui::key_time(doc, c));
                let shown = clip.as_ref().zip(at).and_then(|(c, at)| c.text_style_at(c.local_time(at).as_f64())).unwrap_or_else(|| st.clone());
                let round = |v: f64| (v * 10.0).round() / 10.0;
                let size = round((shown.size * k).clamp(4.0, 4000.0));
                let r = size / shown.size.max(0.1);
                let animated = |p: Param| clip.as_ref().is_some_and(|c| c.is_animated(p));
                // キーフレームのある値は、再生位置のキーフレームに置く。ない値だけを固定の値で変える
                let sh = shown.shadow.clone().unwrap_or_default();
                let keyed: Vec<(Param, f64)> = [(Param::TextSize, size), (Param::OutlineWidth, round(shown.outline_width * r)), (Param::ShadowBlur, round(sh.blur * r)), (Param::ShadowDistance, round(sh.distance * r))]
                    .into_iter()
                    .filter(|(p, _)| animated(*p))
                    .map(|(p, v)| (p, p.limit(v)))
                    .collect();
                let outline = if animated(Param::OutlineWidth) { st.outline_width } else { round(st.outline_width * r) };
                // シャドウの範囲・距離も同じ倍率で（0.1 px に丸める）
                let shadow = st.shadow.clone().map(|mut s| {
                    if !animated(Param::ShadowBlur) {
                        s.blur = round(s.blur * r);
                    }
                    if !animated(Param::ShadowDistance) {
                        s.distance = round(s.distance * r);
                    }
                    s
                });
                // 下線の太さ・距離も。大きさにキーフレームがあれば、描くときに大きさに合わせて変わる（`Clip::text_look_at`）
                let underline = st.underline.map(|u| if animated(Param::TextSize) { u } else { TextUnderline { width: round(u.width * r), gap: round(u.gap * r) } });
                let size = if animated(Param::TextSize) { st.size } else { size };
                if let (false, Some(at)) = (keyed.is_empty(), at) {
                    also = Some(Command::SetClipValues { timeline_id: sid.clone(), clip_id: clip_id.clone(), at, values: keyed });
                }
                Some((
                    Command::SetClipText { timeline_id: sid, clip_id: clip_id.clone(), text: None, style: Some(TextStyle { size, outline_width: outline, shadow, underline, ..st }) },
                    format!("style:{clip_id}"),
                ))
            }
            // 文字: 文字の位置を動かす（変形の位置はそのまま。枠の位置 `oy` には縦の中心のずれも入っているので、動かした分だけ足す）
            // 文字でも、位置にキーフレームがあれば変形の位置を動かす（その時刻にキーフレームを置く）
            (Some((x, y)), Some(_)) if crate::keyframe_ui::moves_by_keys(doc, &clip_id) => {
                Some((crate::keyframe_ui::transform_cmd(doc, &clip_id, &tf, Transform { x: x - ox, y: y - oy, ..tf.clone() }), key))
            }
            (Some((x, y)), Some(st)) => Some((
                Command::SetClipText { timeline_id: sid, clip_id: clip_id.clone(), text: None, style: Some(TextStyle { x: st.x + (x - ox - tf.x), y: st.y + (y - oy - tf.y), ..st }) },
                format!("style:{clip_id}"),
            )),
            (Some((x, y)), None) => Some((crate::keyframe_ui::transform_cmd(doc, &clip_id, &tf, Transform { x: x - ox, y: y - oy, ..tf.clone() }), key)),
            (None, _) => new_tf.map(|t| (crate::keyframe_ui::transform_cmd(doc, &clip_id, &tf, t), key)),
        };
        if let Some((cmd, key)) = cmd {
            if let Err(e) = doc.apply_batch_merged(std::iter::once(cmd).chain(also).collect(), &key) {
                *msg = Some(e);
            }
        }
        if stopped {
            doc.editor.end_merge();
        }
    }
}

/// 1 軸の吸着: 中心が画面の中央、または端が画面の端に近ければそこへ（`half_screen` は画面の半分、`size` はクリップの大きさ）
fn snap_axis(center: f64, size: f64, half_screen: f64, tol: f64) -> f64 {
    if center.abs() < tol {
        return 0.0;
    }
    let h = size / 2.0;
    for edge in [-half_screen, half_screen] {
        if (center - h - edge).abs() < tol {
            return edge + h;
        }
        if (center + h - edge).abs() < tol {
            return edge - h;
        }
    }
    center
}

#[cfg(test)]
mod tests {
    use super::snap_axis;

    #[test]
    fn snapping() {
        assert_eq!(snap_axis(3.0, 100.0, 960.0, 5.0), 0.0);
        // 左端に吸着: 中心 = -960 + 50
        assert_eq!(snap_axis(-908.0, 100.0, 960.0, 5.0), -910.0);
        assert_eq!(snap_axis(200.0, 100.0, 960.0, 5.0), 200.0);
    }

    /// 見た目の大きさ: 横だけ広げても高さはそのまま (大きさが横に合わせて大きくなり、縦の表示比率が下がる)。表示比率は 100% 以内、縁取りの見た目の太さも同じ
    #[test]
    fn text_shape_keeps_other_axis() {
        use super::text_shape;
        // 大きさ 100・1:1・縁取り 4 → 横幅 130 (高さ 100 のまま)
        let (s, ax, ay, ow) = text_shape(130.0, 100.0, (1.0, 1.0, 4.0));
        assert!((s - 130.0).abs() < 1e-9 && ax == 1.0 && (s * ay - 100.0).abs() < 1e-9);
        assert!((ow * (ax * ay).sqrt() - 4.0).abs() < 1e-9);
        // 戻すと元どおり
        let (s2, ax2, ay2, ow2) = text_shape(100.0, 100.0, (ax, ay, ow));
        assert!((s2 - 100.0).abs() < 1e-9 && ax2 == 1.0 && ay2 == 1.0 && (ow2 - 4.0).abs() < 1e-9);
        // 縦だけ縮める: 大きさは横幅のまま
        let (s3, ax3, ay3, _) = text_shape(100.0, 40.0, (1.0, 1.0, 0.0));
        assert!((s3 - 100.0).abs() < 1e-9 && ax3 == 1.0 && (ay3 - 0.4).abs() < 1e-9);
    }
}

/// インスペクターの「表示比率」の行（横・縦の %。キーフレームの ◆ 付き）。値を変えたら true
pub fn aspect_row(ui: &mut egui::Ui, doc: &Doc, clip: &lemonteavideo_core::Clip, tf: &mut Transform, kcmds: &mut Vec<Command>) -> bool {
    use lemonteavideo_core::keyframe::Param;
    let mut changed = false;
    if crate::effects_ui::SCROLL_ASPECT.load(std::sync::atomic::Ordering::Relaxed) {
        ui.scroll_to_cursor(Some(egui::Align::Center));
    }
    let is_text = matches!(clip.source, lemonteavideo_core::ClipSource::Text { .. });
    let hover = if is_text {
        tr!("横・縦だけを伸び縮みさせます (100% でそのまま)。文字は 100% まで (大きくすると字が粗くなるので、大きくするときは文字の大きさで。下の「見た目の大きさ」で横だけ・縦だけも広げられます)")
    } else {
        tr!("横・縦だけを伸び縮みさせます (拡大に掛ける。100% でそのまま)")
    };
    ui.label(tr!("表示比率")).on_hover_text(hover);
    // 文字は 100% まで（`Param::range_for`）
    let max_pct = if is_text { 100.0 } else { 10000.0 };
    ui.horizontal(|ui| {
        for (param, label) in [(Param::AspectX, tr!("横 ")), (Param::AspectY, tr!("縦 "))] {
            kcmds.extend(crate::keyframe_ui::key_button(ui, doc, clip, param));
            let v = if param == Param::AspectX { &mut tf.aspect_x } else { &mut tf.aspect_y };
            let mut pct = *v * 100.0;
            if ui.add(crate::edit_widgets::value(&mut pct, 0.0..=max_pct).speed(0.5).prefix(label).suffix(" %")).changed() {
                *v = pct / 100.0;
                changed = true;
            }
        }
        if (tf.aspect_x != 1.0 || tf.aspect_y != 1.0) && ui.small_button("1:1").on_hover_text(tr!("表示比率を元に戻す (横・縦とも 100%)")).clicked() {
            tf.aspect_x = 1.0;
            tf.aspect_y = 1.0;
            changed = true;
        }
    });
    ui.end_row();
    changed
}

/// 文字の見た目の横幅・高さ（文字の大きさ × 表示比率。画素）を、片方だけ変えたときの値:
/// 大きさ = 2 つの大きい方、表示比率 = それぞれ ÷ 大きさ（100% 以内）、縁取りの太さは見た目の太さを保つ（描くときは表示比率の相乗平均を掛ける）。
/// 戻り値は (大きさ, 表示比率の横, 縦, 縁取りの太さ)
pub fn text_shape(w: f64, h: f64, (ax, ay, ow): (f64, f64, f64)) -> (f64, f64, f64, f64) {
    let (w, h) = (w.max(1.0), h.max(1.0));
    let size = w.max(h);
    let (nx, ny) = (w / size, h / size);
    let before = (ax.max(0.0) * ay.max(0.0)).sqrt();
    let ow = if before > 0.0 { ow * before / (nx * ny).sqrt() } else { ow };
    (size, nx, ny, ow)
}

/// インスペクターの「見た目の大きさ」の行（文字のクリップだけ）: 字の横幅・高さを画素で出し、片方を変えてももう片方はそのまま。
/// 文字の大きさ・表示比率・縁取りの太さを `text_shape` で直すコマンドを返す（キーフレームのある値は再生位置に置く）
pub fn text_shape_row(ui: &mut egui::Ui, doc: &Doc, clip: &lemonteavideo_core::Clip, tf: &Transform) -> Option<Command> {
    use lemonteavideo_core::keyframe::Param;
    if !matches!(clip.source, lemonteavideo_core::ClipSource::Text { .. }) {
        return None;
    }
    let now = crate::keyframe_ui::local_now(doc, clip);
    let size = clip.value_at(Param::TextSize, now);
    let ow = clip.value_at(Param::OutlineWidth, now);
    let (w0, h0) = (size * tf.aspect_x.max(0.0), size * tf.aspect_y.max(0.0));
    let (mut w, mut h) = (w0, h0);
    let mut out = None;
    ui.label(tr!("見た目の大きさ")).on_hover_text(
        tr!("字の横幅・高さ (画素。文字の大きさ × 表示比率)\n片方を変えても、もう片方はそのまま: 文字の大きさと表示比率を自動で直します (表示比率は 100% まで。縁取りの見た目の太さも保つ)"),
    );
    ui.horizontal(|ui| {
        let rw = ui.add(crate::edit_widgets::value(&mut w, 1.0..=10000.0).speed(1.0).max_decimals(1).prefix(tr!("横 ")).suffix(" px")).on_hover_text(tr!("横幅だけを変える (高さはそのまま)"));
        let rh = ui.add(crate::edit_widgets::value(&mut h, 1.0..=10000.0).speed(1.0).max_decimals(1).prefix(tr!("縦 ")).suffix(" px")).on_hover_text(tr!("高さだけを変える (横幅はそのまま)"));
        let (nw, nh) = if rw.changed() && w != w0 {
            (w, h0)
        } else if rh.changed() && h != h0 {
            (w0, h)
        } else {
            return;
        };
        let (s, ax, ay, o) = text_shape(nw, nh, (tf.aspect_x, tf.aspect_y, ow));
        let mut values = vec![(Param::TextSize, Param::TextSize.limit(s)), (Param::AspectX, Param::AspectX.limit_for(clip, ax)), (Param::AspectY, Param::AspectY.limit_for(clip, ay))];
        if ow > 0.0 {
            values.push((Param::OutlineWidth, Param::OutlineWidth.limit(o)));
        }
        out = Some(Command::SetClipValues { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), at: crate::keyframe_ui::key_time(doc, clip), values });
    });
    ui.end_row();
    out
}

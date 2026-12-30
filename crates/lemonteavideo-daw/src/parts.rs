//! 音声編集の画面の部品: つまみ・フェーダー・メーター・色。

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, pos2, vec2};
use lemonteavideo_i18n::tr;
use lemonteavideo_song::edit::MIN_DB;
use lemonteavideo_song::model::Track;
use lemonteavideo_sound::fx::{Param, Scale};
use lemonteavideo_ui::theme::Pal;

/// トラックの色（並びの順）
pub const COLORS: [[u8; 3]; 12] = [[92, 158, 255], [255, 140, 90], [110, 205, 130], [200, 130, 255], [255, 200, 70], [70, 205, 210], [255, 115, 150], [160, 190, 80], [135, 140, 255], [235, 150, 215], [185, 155, 120], [120, 175, 200]];

pub fn parse_color(s: &str) -> Option<Color32> {
    let v = u32::from_str_radix(s.strip_prefix('#')?, 16).ok().filter(|_| s.len() == 7)?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

pub fn color_text(c: Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

pub fn track_color(t: &Track, index: usize) -> Color32 {
    parse_color(&t.color).unwrap_or_else(|| {
        let [r, g, b] = COLORS[index % COLORS.len()];
        Color32::from_rgb(r, g, b)
    })
}

/// 色の上でも読める文字の色
pub fn on_color(c: Color32) -> Color32 {
    if c.r() as u32 * 3 + c.g() as u32 * 6 + c.b() as u32 > 1350 { Color32::from_gray(20) } else { Color32::WHITE }
}

/// `a` に `b` を `t`（0〜1）だけ混ぜる
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()), f(a.a(), b.a()))
}

pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn db_text(v: f64) -> String {
    if v <= MIN_DB { "-∞".into() } else { format!("{v:+.1}") }
}

/// 打った文字を dB に（"-inf" なども）
pub fn parse_db(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches("dB").trim().replace('−', "-");
    if ["-inf", "-∞", "inf", "∞"].contains(&s.as_str()) { Some(MIN_DB) } else { s.parse().ok() }
}

/// 値 → つまみの位置（0〜1）
pub fn to_place(p: &Param, v: f64) -> f64 {
    p.place(v)
}

pub fn from_place(p: &Param, t: f64) -> f64 {
    p.value(t)
}

/// 真ん中が標準で、手では合わせにくいもの（ダブルクリックで戻す）
fn resets(p: &Param) -> bool {
    p.lo < 0.0 && p.hi > 0.0 && p.default == 0.0
}

/// 丸いつまみ。`t` は 0〜1、`zero` は線を引き始める位置。上下のドラッグで動かす（Shift で細かく）
pub fn knob(ui: &mut egui::Ui, size: f32, t: &mut f64, zero: f64, col: Color32) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(size, size), Sense::click_and_drag());
    if resp.dragged() {
        let d = resp.drag_delta();
        let fine = if ui.input(|i| i.modifiers.shift) { 0.15 } else { 1.0 };
        let n = (*t + (d.x - d.y) as f64 * 0.006 * fine).clamp(0.0, 1.0);
        if n != *t {
            *t = n;
            resp.mark_changed();
        }
    }
    let pal = Pal::of(ui);
    let c = rect.center();
    let r = size * 0.5 - 2.0;
    let (from, to) = (std::f64::consts::PI * 0.75, std::f64::consts::PI * 2.25);
    let at = |t: f64| from + (to - from) * t;
    let arc = |a: f64, b: f64, r: f32| -> Vec<Pos2> {
        (0..=24).map(|i| a + (b - a) * i as f64 / 24.0).map(|a| pos2(c.x + r * a.cos() as f32, c.y + r * a.sin() as f32)).collect()
    };
    let p = ui.painter();
    let on = ui.is_enabled();
    p.circle_filled(c, r - 3.0, pal.gray(if resp.hovered() || resp.dragged() { 74 } else { 58 }));
    p.add(Shape::line(arc(from, to, r), Stroke::new(2.5, pal.gray(48))));
    if on {
        p.add(Shape::line(arc(at(zero), at(*t), r), Stroke::new(2.5, pal.fg(col))));
    }
    let a = at(*t);
    p.line_segment([pos2(c.x + r * 0.25 * a.cos() as f32, c.y + r * 0.25 * a.sin() as f32), pos2(c.x + (r - 3.5) * a.cos() as f32, c.y + (r - 3.5) * a.sin() as f32)], Stroke::new(2.0, if on { pal.text() } else { pal.text_disabled() }));
    resp
}

/// 値の表示の桁
fn digits(v: f64) -> usize {
    if v.abs() >= 100.0 { 0 } else if v.abs() >= 10.0 { 1 } else { 2 }
}

/// 値の 1 つの欄の幅
pub const PARAM_W: f32 = 86.0;

/// 値の名前の並び（入り切らないときは 2 行にする）
fn caption(ui: &egui::Ui, p: &Param) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(lemonteavideo_i18n::tr(p.label).to_string(), FontId::proportional(10.5), ui.visuals().text_color(), PARAM_W);
    job.halign = egui::Align::Center;
    job.wrap.max_rows = 2;
    ui.painter().layout_job(job)
}

/// 値の欄の高さ（横に並ぶものは、いちばん高いものにそろえる）
pub fn param_height(ui: &egui::Ui, row: &[Param]) -> f32 {
    60.0 + row.iter().map(|p| caption(ui, p).size().y).fold(14.0, f32::max)
}

/// 値の 1 つの欄（名前・つまみ・数字）。変えたら true
pub fn param(ui: &mut egui::Ui, p: &Param, v: &mut f64, col: Color32, height: f32) -> bool {
    let label = lemonteavideo_i18n::tr(p.label);
    let mut changed = false;
    ui.allocate_ui_with_layout(vec2(PARAM_W, height), egui::Layout::top_down(egui::Align::Center), |ui| {
        ui.set_min_size(vec2(PARAM_W, height));
        ui.set_max_width(PARAM_W);
        ui.spacing_mut().item_spacing.y = 2.0;
        match p.scale {
            Scale::Choice(items) => {
                ui.add_space(18.0);
                let mut i = v.round().clamp(0.0, items.len() as f64 - 1.0) as usize;
                let old = i;
                ui.spacing_mut().button_padding.x = 5.0;
                ui.spacing_mut().icon_spacing = 2.0;
                egui::ComboBox::from_id_salt(p.key).width(PARAM_W - 2.0).selected_text(egui::RichText::new(lemonteavideo_i18n::tr(items[i])).size(11.5)).truncate().show_ui(ui, |ui| {
                    for (k, t) in items.iter().enumerate() {
                        ui.selectable_value(&mut i, k, lemonteavideo_i18n::tr(t));
                    }
                });
                if i != old {
                    (*v, changed) = (i as f64, true);
                }
                ui.add_space(8.0);
            }
            Scale::Switch => {
                ui.add_space(20.0);
                let mut on = *v >= 0.5;
                if ui.checkbox(&mut on, "").changed() {
                    (*v, changed) = (on as u8 as f64, true);
                }
                ui.add_space(8.0);
            }
            _ => {
                // 整数の値は、動かしている間だけ、丸める前の位置を覚えておく
                let (whole, id) = (p.scale == Scale::Whole, ui.scope_id().with(("place", p.key)));
                let mut t = ui.data(|d| d.get_temp::<f64>(id)).filter(|t| whole && from_place(p, *t) == *v).unwrap_or(to_place(p, *v));
                let zero = if resets(p) { to_place(p, 0.0) } else { 0.0 };
                let r = knob(ui, 34.0, &mut t, zero, col);
                if whole {
                    ui.data_mut(|d| {
                        if r.dragged() {
                            d.insert_temp(id, t);
                        } else {
                            d.remove::<f64>(id);
                        }
                    });
                }
                if r.changed() && from_place(p, t) != *v {
                    (*v, changed) = (from_place(p, t), true);
                }
                if resets(p) && r.double_clicked() {
                    (*v, changed) = (p.default, true);
                }
                let unit = lemonteavideo_i18n::tr(p.unit);
                let r = ui.add(egui::DragValue::new(v).speed(0.0).range(p.lo..=p.hi).custom_formatter(move |v, _| format!("{:.*} {unit}", if whole { 0 } else { digits(v) }, v).trim_end().into()).update_while_editing(false));
                if r.changed() {
                    if whole {
                        *v = v.round();
                    }
                    changed = true;
                }
            }
        }
        let g = caption(ui, p);
        // 専門の言葉には、やさしい説明を添える
        let more: Vec<&str> = g.elided.then_some(label).into_iter().chain(lemonteavideo_i18n::plain(p.label)).collect();
        let r = ui.label(g);
        if !more.is_empty() {
            r.on_hover_text(more.join("\n"));
        }
    });
    changed
}

pub use lemonteavideo_song::model::{db_place, place_db};

/// メーターの表示（山はすぐ上がって、ゆっくり下がる）
#[derive(Clone, Copy, Debug, Default)]
pub struct Level {
    pub now: [f32; 2],
    pub top: [f32; 2],
    /// 0 dB を超えた
    pub over: bool,
    held: [f32; 2],
}

impl Level {
    pub fn feed(&mut self, peak: [f32; 2], dt: f32) {
        for c in 0..2 {
            self.now[c] = peak[c].max(self.now[c] * (-dt * 6.0).exp());
            if peak[c] >= self.top[c] {
                (self.top[c], self.held[c]) = (peak[c], 1.2);
            } else {
                self.held[c] -= dt;
                if self.held[c] < 0.0 {
                    self.top[c] *= (-dt * 5.0).exp();
                }
            }
            self.over |= peak[c] > 1.0;
        }
    }
}

fn gain_place(v: f32) -> f32 {
    db_place(20.0 * (v.max(1e-9) as f64).log10()) as f32
}

/// 音量のメーター（左右）。`up` なら縦（下から上へ）
pub fn meter(p: &egui::Painter, pal: Pal, rect: Rect, l: &Level, up: bool) {
    for c in 0..2 {
        let r = if up {
            let w = (rect.width() - 1.0) / 2.0;
            Rect::from_min_size(pos2(rect.left() + c as f32 * (w + 1.0), rect.top()), vec2(w, rect.height()))
        } else {
            let h = (rect.height() - 1.0) / 2.0;
            Rect::from_min_size(pos2(rect.left(), rect.top() + c as f32 * (h + 1.0)), vec2(rect.width(), h))
        };
        bar(p, pal, r, l.now[c], l.top[c], up);
    }
}

/// メーターの 1 本（`now` は今の大きさ、`top` は山。1 が 0 dB）
fn bar(p: &egui::Painter, pal: Pal, r: Rect, now: f32, top: f32, up: bool) {
    p.rect_filled(r, 0.0, pal.gray(24));
    let span = |a: f32, b: f32| if up { Rect::from_min_max(pos2(r.left(), r.bottom() - r.height() * b), pos2(r.right(), r.bottom() - r.height() * a)) } else { Rect::from_min_max(pos2(r.left() + r.width() * a, r.top()), pos2(r.left() + r.width() * b, r.bottom())) };
    let t = gain_place(now);
    // -9 dB まで緑、0 dB まで黄、超えたら赤
    let marks = [(0.0, db_place(-9.0) as f32, Color32::from_rgb(70, 190, 110)), (db_place(-9.0) as f32, db_place(0.0) as f32, Color32::from_rgb(225, 190, 60)), (db_place(0.0) as f32, 1.0, Color32::from_rgb(235, 80, 60))];
    for (a, b, col) in marks {
        if t > a {
            p.rect_filled(span(a, t.min(b)), 0.0, col);
        }
    }
    let k = gain_place(top);
    if k > 0.02 {
        p.rect_filled(span((k - 0.008).max(0.0), k), 0.0, if top > 1.0 { Color32::from_rgb(235, 80, 60) } else { pal.gray(200) });
    }
}

/// 縦のフェーダー（dB）。変えたら true。Shift で細かく
pub fn fader(ui: &mut egui::Ui, size: egui::Vec2, v: &mut f64, col: Color32) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let pal = Pal::of(ui);
    let cap = 22.0;
    let run = rect.height() - cap;
    let y = |t: f64| rect.bottom() - cap / 2.0 - run * t as f32;
    if resp.dragged() {
        let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
        let n = place_db(db_place(*v) - (resp.drag_delta().y / run) as f64 * fine);
        // 0 dB の近くでは止まりやすく
        let n = if n.abs() < 0.12 && fine == 1.0 { 0.0 } else { n };
        if n != *v {
            *v = n;
            resp.mark_changed();
        }
    }
    let p = ui.painter();
    p.rect_filled(Rect::from_center_size(rect.center(), vec2(4.0, rect.height() - 8.0)), 2.0, pal.gray(22));
    for (d, long) in [(12.0, false), (6.0, false), (0.0, true), (-6.0, false), (-12.0, false), (-24.0, false), (-48.0, false)] {
        let (yy, w) = (y(db_place(d)), if long { 10.0 } else { 6.0 });
        p.line_segment([pos2(rect.center().x - w, yy), pos2(rect.center().x + w, yy)], Stroke::new(1.0, pal.gray(if long { 130 } else { 78 })));
    }
    let c = Rect::from_center_size(pos2(rect.center().x, y(db_place(*v))), vec2(rect.width().min(26.0), cap));
    p.rect(c, 3.0, pal.gray(if resp.hovered() || resp.dragged() { 118 } else { 98 }), Stroke::new(1.0, pal.gray(30)), egui::StrokeKind::Inside);
    p.line_segment([pos2(c.left() + 3.0, c.center().y), pos2(c.right() - 3.0, c.center().y)], Stroke::new(2.0, pal.fg(col)));
    resp
}

/// 小さな四角いボタン（M・S など）。押してあれば `col` で塗る
pub fn toggle(ui: &mut egui::Ui, text: &str, on: bool, col: Color32, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(20.0, 18.0), Sense::click());
    paint_toggle(ui, rect, text, on, col, &resp);
    resp.on_hover_text(tip)
}

pub fn paint_toggle(ui: &egui::Ui, rect: Rect, text: &str, on: bool, col: Color32, resp: &Response) {
    let pal = Pal::of(ui);
    let bg = if on { col } else { pal.gray(if resp.hovered() { 80 } else { 58 }) };
    ui.painter().rect_filled(rect, 3.0, bg);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(11.0), if on { on_color(col) } else { pal.gray(190) });
}

/// 幅に入り切らない文字を「…」で切って描く
pub fn text_in(p: &egui::Painter, rect: Rect, text: &str, size: f32, col: Color32) {
    if rect.width() < 6.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::single_section(text.into(), egui::TextFormat { font_id: FontId::proportional(size), color: col, ..Default::default() });
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let g = p.layout_job(job);
    p.with_clip_rect(rect.intersect(p.clip_rect())).galley(pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, col);
}

/// 上に重なる絵の下で描くとき用: 縁取りのある線
pub fn outline(p: &egui::Painter, rect: Rect, round: f32, w: f32, col: Color32) {
    p.rect_stroke(rect, round, Stroke::new(w, col), egui::StrokeKind::Inside);
}

/// 色を選ぶ（決まった 12 色と、並びの順の色に戻す）
pub fn color_menu(ui: &mut egui::Ui) -> Option<String> {
    let mut out = None;
    egui::Grid::new("colors").spacing(vec2(4.0, 4.0)).show(ui, |ui| {
        for (i, [r, g, b]) in COLORS.iter().enumerate() {
            let c = Color32::from_rgb(*r, *g, *b);
            let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 20.0), Sense::click());
            ui.painter().rect_filled(rect, 3.0, c);
            if resp.hovered() {
                outline(ui.painter(), rect, 3.0, 2.0, Color32::WHITE);
            }
            if resp.clicked() {
                out = Some(color_text(c));
            }
            if i % 4 == 3 {
                ui.end_row();
            }
        }
    });
    if ui.button(tr!("並びの順の色に戻す")).clicked() {
        out = Some(String::new());
    }
    if out.is_some() {
        ui.close();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_sound::{fx, synth};

    #[test]
    fn places_and_values_agree() {
        for p in fx::KINDS.iter().flat_map(|k| k.params).chain(synth::PARAMS) {
            for t in [0.0, 0.1, 0.5, 0.93, 1.0] {
                let v = from_place(p, t);
                assert!((p.lo - 1e-9..=p.hi + 1e-9).contains(&v), "{} {v}", p.key);
                if p.scale == Scale::Whole {
                    assert!(v == v.round() && from_place(p, to_place(p, v)) == v, "{} {t} {v}", p.key);
                } else {
                    assert!((to_place(p, v) - t).abs() < 1e-6, "{} {t} {v} {}", p.key, to_place(p, v));
                }
            }
        }
        for d in [-100.0, -60.0, -20.0, -3.0, 0.0, 6.0, 12.0] {
            assert!((place_db(db_place(d)) - d).abs() < 1e-6, "{d}");
        }
        assert_eq!((place_db(0.0), db_place(MIN_DB)), (MIN_DB, 0.0));
        assert_eq!(parse_color(&color_text(Color32::from_rgb(1, 200, 30))), Some(Color32::from_rgb(1, 200, 30)));
        assert_eq!((parse_db("-inf"), parse_db(" -3.5 dB")), (Some(MIN_DB), Some(-3.5)));
    }
}

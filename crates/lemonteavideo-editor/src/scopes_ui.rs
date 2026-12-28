//! スコープのパネル（`Panel::Scopes`）: 波形・パレード・ベクトルスコープ・ヒストグラム・色度図を 1〜4 つ並べる。
//!
//! プレビューの合成の結果（`PreviewFrame::rgba`）から作る（`lemonteavideo_render::scopes`）。GPU で合成しているときは、
//! このパネルが見えている間だけプレビューに読み戻しを頼む（`App::monitor` が、しばらく描かれていなければ止める）。
//! 目盛り・文字はここで描く（HDR のタイムラインでは波形の目盛りを nits で）。

use crate::state::Doc;
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Shape, Stroke};
use lemonteavideo_core::ColorSpace;
use lemonteavideo_render::scopes::{self, Sample, ScopeKind};
use lemonteavideo_ui::theme::Pal;

pub struct ScopesUi {
    /// 並べるスコープ（1・2・4 つ）
    pub kinds: Vec<ScopeKind>,
    /// 明るさの倍率
    pub gain: f32,
    /// 最後に描いた egui のフレームの番号（プレビューの読み戻しを続けるか）
    pub drawn_frame: u64,
    sample: Option<((u64, u64, u32, u32), Sample)>,
    tex: Vec<Option<(TexKey, egui::TextureHandle)>>,
}

type TexKey = ((u64, u64, u32, u32), ScopeKind, usize, usize, u32, ColorSpace);

impl Default for ScopesUi {
    fn default() -> Self {
        ScopesUi { kinds: vec![ScopeKind::WaveY, ScopeKind::Parade, ScopeKind::Vector, ScopeKind::Histogram], gain: 1.0, drawn_frame: 0, sample: None, tex: Vec::new() }
    }
}

impl ScopesUi {
    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc) {
        self.drawn_frame = ui.ctx().cumulative_frame_nr();
        doc.preview.set_readback(true);
        let cs = doc.seq().settings.color_space;
        let pal = Pal::of(ui);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("並べる数")).small());
            for n in [1usize, 2, 4] {
                if ui.selectable_label(self.kinds.len() == n, n.to_string()).clicked() {
                    let all = ScopeKind::ALL;
                    while self.kinds.len() < n {
                        let next = all.iter().find(|k| !self.kinds.contains(k)).copied().unwrap_or(ScopeKind::WaveY);
                        self.kinds.push(next);
                    }
                    self.kinds.truncate(n);
                }
            }
            ui.separator();
            ui.label(RichText::new(tr!("明るさ")).small());
            // ダブルクリックで標準 (1 倍) に戻す
            let r = ui.add(crate::edit_widgets::slider(&mut self.gain, 0.25..=4.0).logarithmic(true).show_value(false)).on_hover_text(tr!("スコープの線の明るさ。ダブルクリックで標準に戻す"));
            if crate::edit_widgets::double_clicked(ui, &r) {
                self.gain = 1.0;
            }
            if cs == ColorSpace::Bt2020Pq || cs == ColorSpace::Bt2020Hlg {
                ui.label(RichText::new(tr!("HDR (目盛りは nits)")).small().color(pal.gray(150)));
            }
        });
        let f = doc.preview.latest();
        let key = f.as_ref().map(|f| (f.serial, f.t.to_bits(), f.w, f.h)).unwrap_or_default();
        if let Some(f) = f.as_ref().filter(|_| self.sample.as_ref().is_none_or(|(k, _)| *k != key)) {
            let s = match &f.scope {
                Some(s) => Some(Sample::new(&s.2, s.0 as usize, s.1 as usize)),
                None => (!f.rgba.is_empty() && f.rgba.len() >= (f.w * f.h * 4) as usize).then(|| Sample::new(&f.rgba, f.w as usize, f.h as usize)),
            };
            if let Some(s) = s {
                self.sample = Some((key, s));
            }
        }
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, egui::Sense::hover());
        let n = self.kinds.len().max(1);
        let (cols, rows) = match n {
            1 => (1, 1),
            2 => (2, 1),
            _ => (2, 2),
        };
        let cw = area.width() / cols as f32;
        let rh = area.height() / rows as f32;
        self.tex.resize_with(n, || None);
        for i in 0..n {
            let (c, r) = (i % cols, i / cols);
            let cell = Rect::from_min_size(pos2(area.left() + c as f32 * cw, area.top() + r as f32 * rh), vec2(cw, rh)).shrink(3.0);
            self.slot(ui, i, cell, cs, key);
        }
        if self.sample.is_none() {
            ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, tr!("プレビューの絵を待っています"), egui::FontId::proportional(13.0), pal.gray(150));
        }
    }

    fn slot(&mut self, ui: &mut egui::Ui, i: usize, cell: Rect, cs: ColorSpace, key: (u64, u64, u32, u32)) {
        let pal = Pal::of(ui);
        let painter = ui.painter_at(cell);
        painter.rect_filled(cell, 3.0, Color32::from_gray(14));
        // 種類を選ぶ
        let mut kind = self.kinds[i];
        let head = Rect::from_min_size(cell.min + vec2(4.0, 3.0), vec2(150.0, 18.0));
        let picker = ui.scope_builder(egui::UiBuilder::new().max_rect(head), |ui| {
            egui::ComboBox::from_id_salt(("scope kind", i)).selected_text(RichText::new(kind.label()).small()).width(140.0).show_ui(ui, |ui| {
                for k in ScopeKind::ALL {
                    ui.selectable_value(&mut kind, k, k.label());
                }
            });
        });
        self.kinds[i] = kind;
        // 上は、選ぶ欄の下に、いちばん上の目盛りの文字の半分を空ける。下は、いちばん下の目盛りの文字の半分か、
        // 絵の下に書く文字（パレードの R・G・B、ヒストグラムの 0・100%）の分を空ける
        let under = if matches!(kind, ScopeKind::Parade | ScopeKind::Histogram) { 17.0 } else { 8.0 };
        let body = Rect::from_min_max(pos2(cell.left() + 34.0, picker.response.rect.bottom() + 8.0), pos2(cell.right() - 6.0, cell.bottom() - under));
        if body.width() < 20.0 || body.height() < 20.0 {
            return;
        }
        let body = if kind.square() {
            let s = body.width().min(body.height());
            Rect::from_center_size(body.center(), vec2(s, s))
        } else {
            body
        };
        let ppp = ui.ctx().pixels_per_point();
        let (pw, ph) = (((body.width() * ppp) as usize).clamp(16, 1400), ((body.height() * ppp) as usize).clamp(16, 1000));
        // 正方形のものは画像も正方形に (縦横の上限が違うので、大きいと目盛りとずれる)
        let (pw, ph) = if kind.square() { (pw.min(ph), pw.min(ph)) } else { (pw, ph) };
        let tkey: TexKey = (key, kind, pw, ph, self.gain.to_bits(), cs);
        if let Some((_, s)) = &self.sample {
            if self.tex[i].as_ref().is_none_or(|(k, _)| *k != tkey) {
                let img = scopes::render(s, kind, pw, ph, cs, self.gain);
                let ci = egui::ColorImage::from_rgba_unmultiplied([pw, ph], &img);
                match &mut self.tex[i] {
                    Some((k, t)) => {
                        t.set(ci, egui::TextureOptions::LINEAR);
                        *k = tkey;
                    }
                    None => self.tex[i] = Some((tkey, ui.ctx().load_texture(format!("scope {i}"), ci, egui::TextureOptions::LINEAR))),
                }
            }
        }
        let grid = Stroke::new(1.0, Color32::from_rgba_unmultiplied(160, 160, 160, 60));
        let text = |p: egui::Pos2, s: &str, align: egui::Align2| {
            painter.text(p, align, s, egui::FontId::proportional(10.0), pal.gray(150));
        };
        // 目盛り（絵の下）
        match kind {
            ScopeKind::WaveY | ScopeKind::WaveRgb | ScopeKind::Parade => {
                for (v, name) in scopes::wave_marks(cs) {
                    let y = body.bottom() - v * body.height();
                    painter.line_segment([pos2(body.left(), y), pos2(body.right(), y)], grid);
                    text(pos2(body.left() - 3.0, y), &name, egui::Align2::RIGHT_CENTER);
                }
                if kind == ScopeKind::Parade {
                    for k in 1..3 {
                        let x = body.left() + body.width() * k as f32 / 3.0;
                        painter.line_segment([pos2(x, body.top()), pos2(x, body.bottom())], Stroke::new(1.0, Color32::from_gray(70)));
                    }
                    for (k, (n, c)) in [("R", Color32::from_rgb(230, 90, 80)), ("G", Color32::from_rgb(90, 210, 100)), ("B", Color32::from_rgb(100, 140, 245))].iter().enumerate() {
                        painter.text(pos2(body.left() + body.width() * (k as f32 + 0.5) / 3.0, body.bottom() + 1.0), egui::Align2::CENTER_TOP, *n, egui::FontId::proportional(10.0), *c);
                    }
                }
            }
            ScopeKind::Vector => {
                let c = body.center();
                let r = body.width() * 0.45;
                painter.circle_stroke(c, r, grid);
                painter.circle_stroke(c, r * 0.75, Stroke::new(0.5, Color32::from_rgba_unmultiplied(160, 160, 160, 40)));
                painter.line_segment([pos2(body.left(), c.y), pos2(body.right(), c.y)], Stroke::new(0.5, Color32::from_rgba_unmultiplied(160, 160, 160, 40)));
                painter.line_segment([pos2(c.x, body.top()), pos2(c.x, body.bottom())], Stroke::new(0.5, Color32::from_rgba_unmultiplied(160, 160, 160, 40)));
                // 肌色の線
                let a = scopes::SKIN_LINE_DEG.to_radians();
                painter.line_segment([c, pos2(c.x + a.cos() * r, c.y - a.sin() * r)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(230, 180, 140, 120)));
                for (name, p) in scopes::vector_targets(cs) {
                    let q = pos2(body.left() + p[0] * body.width(), body.top() + p[1] * body.height());
                    painter.rect_stroke(Rect::from_center_size(q, vec2(9.0, 9.0)), 0.0, Stroke::new(1.0, Color32::from_gray(150)), egui::StrokeKind::Middle);
                    let out = (q - c).normalized() * 12.0;
                    text(q + out, name, egui::Align2::CENTER_CENTER);
                }
            }
            ScopeKind::Histogram => {
                for k in 1..4 {
                    let x = body.left() + body.width() * k as f32 / 4.0;
                    painter.line_segment([pos2(x, body.top()), pos2(x, body.bottom())], grid);
                }
                text(pos2(body.left(), body.bottom() + 1.0), "0", egui::Align2::LEFT_TOP);
                text(pos2(body.right(), body.bottom() + 1.0), "100%", egui::Align2::RIGHT_TOP);
            }
            ScopeKind::Cie => {
                let to = |xy: [f32; 2]| {
                    let p = scopes::cie_pos(xy);
                    pos2(body.left() + p[0] * body.width(), body.top() + p[1] * body.height())
                };
                let mut locus: Vec<egui::Pos2> = scopes::cie_locus().iter().map(|p| to(*p)).collect();
                locus.push(locus[0]);
                painter.add(Shape::line(locus, Stroke::new(1.0, Color32::from_gray(120))));
                for (k, (name, tri)) in scopes::gamut_triangles().iter().enumerate() {
                    let col = [Color32::from_gray(200), Color32::from_rgb(200, 170, 90), Color32::from_rgb(120, 160, 220)][k];
                    let pts: Vec<egui::Pos2> = tri.iter().chain(std::iter::once(&tri[0])).map(|p| to(*p)).collect();
                    painter.add(Shape::line(pts, Stroke::new(0.8, col.gamma_multiply(0.7))));
                    text(to(tri[0]) + vec2(6.0, 2.0 + 11.0 * k as f32), name, egui::Align2::LEFT_TOP);
                }
                painter.circle_filled(to([0.3127, 0.3290]), 2.0, Color32::WHITE);
            }
        }
        if let Some((_, t)) = &self.tex[i] {
            painter.image(t.id(), body, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }
}

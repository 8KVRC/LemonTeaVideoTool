//! コマの表（タイムラインの区画）: 縦にレイヤー、横にフレーム。上の欄に、再生と絵の操作を並べる。
//!
//! 青緑は描いた絵、紫は次の絵まで補間で動く所、灰色は白紙。絵の始まりの丸を掴むと、その絵を前後に動かせる。

use super::{Draw, Here, Settings, edit};
use crate::edit_widgets;
use crate::state::Doc;
use eframe::egui::{self, Color32, CursorIcon, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_core::Rational;
use lemonteavideo_core::animation::{Ease, MAX_LENGTH, Tween};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::effects::BlendMode;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::range_bar::{Grab, Moved, RangeBar, THICK};
use lemonteavideo_ui::theme::Pal;

const HEAD: f32 = 190.0;
/// 1 行の高さ: はじめの値と範囲（縦のスクロールバーの端で変える）
const ROW: (f32, f32, f32) = (25.0, 20.0, 72.0);
/// 1 フレームの幅の範囲
const FRAME_W: (f32, f32) = (2.0, 48.0);
const RULER: f32 = 22.0;

pub const EASES: [(Ease, &str); 4] = [(Ease::Linear, nt!("一定")), (Ease::In, nt!("だんだん速く")), (Ease::Out, nt!("だんだん遅く")), (Ease::InOut, nt!("始めと終わりをゆっくり"))];

enum Drag {
    /// 今のフレームを動かす
    Frame,
    /// 絵の始まりを動かす（レイヤー・絵の番号・掴んだフレーム・動かした数）
    Cel { l: usize, i: usize, from: i64, by: i64, start: f32, moved: bool },
    /// レイヤーの並べ替え（掴んだレイヤーの番号・今の行）
    Layer { l: usize, row: usize },
}

pub struct Sheet {
    /// 1 フレームの幅と、1 行の高さ
    fw: f32,
    row: f32,
    /// 縦のスクロールバーの端をつかんだときの、1 行の高さ
    row_base: f32,
    x: f32,
    y: f32,
    drag: Option<Drag>,
    /// 掴んだときの、プロジェクトの版（掴んだものは番号で覚えているので、中身が変わったら、やめる）
    rev: u64,
    /// 名前を変えているレイヤーと、入力中の名前・始めにカーソルを移すか
    rename: Option<(String, String, bool)>,
    /// 右クリックした絵（レイヤーの番号・絵の番号）
    menu: Option<(usize, usize)>,
    /// 前に見えるようにしたフレーム
    seen: u32,
    /// フレームレートの直接入力の途中（アニメーションの ID と、入力中のもの）
    fps: (String, crate::fps_ui::Input),
    /// 表の場所（自己テスト）
    pub grid: Option<Rect>,
    pub head: Option<Rect>,
}

impl Default for Sheet {
    fn default() -> Self {
        Sheet { fw: 14.0, row: ROW.0, row_base: ROW.0, x: 0.0, y: 0.0, drag: None, rev: 0, rename: None, menu: None, seen: 0, fps: Default::default(), grid: None, head: None }
    }
}

#[cfg(test)]
impl Sheet {
    /// フレーム `f` の左端の、画面の位置
    pub fn x_of(&self, f: f32) -> f32 {
        self.grid.map_or(0.0, |g| g.left()) + f * self.fw - self.x
    }

    /// レイヤーの行（上から）の真ん中の、画面の位置
    pub fn y_of(&self, row: usize) -> f32 {
        self.grid.map_or(0.0, |g| g.top()) + RULER + (row as f32 + 0.5) * self.row - self.y
    }
}

/// 目盛りの数字の間隔（フレーム）
/// 選べるコマ打ち: 1〜4 と、1 秒に 24・12・8・6 枚になるもの（フレームレートが高くても、よくある速さを選べるように）
pub(super) fn steps(fps: f64) -> Vec<u32> {
    let mut v: Vec<u32> = (1..=4).chain([24.0, 12.0, 8.0, 6.0].map(|n| (fps / n).round().max(1.0) as u32)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn step(fw: f32) -> u32 {
    [5, 10, 20, 50, 100, 200, 500, 1000, 5000, 10000].into_iter().find(|n| *n as f32 * fw >= 42.0).unwrap_or(50000)
}

impl Draw {
    pub fn sheet(&mut self, ui: &mut egui::Ui, doc: &mut Doc, set: &mut Settings, vertical_wheel: bool) {
        // 表を押したら、点で描いている線は、先に終える（レイヤーやフレームが変わる前に）
        let own = ui.max_rect();
        if ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| own.contains(p))) {
            self.end_points(doc);
        }
        let Some(h) = self.here(doc) else { return };
        self.sheet_bar(ui, doc, &h, set);
        let Some(h) = self.here(doc) else { return };
        self.grid(ui, doc, &h, set, vertical_wheel);
    }

    /// 上の欄
    fn sheet_bar(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, set: &mut Settings) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(3.0, 2.0);
            // 今いるシンボルまでの道
            let path = self.view().map(|v| v.up.iter().map(|u| u.0.clone()).collect::<Vec<_>>()).unwrap_or_default();
            if !path.is_empty() {
                for id in path {
                    let name = h.a().symbol(&id).map_or(String::new(), |s| s.name.clone());
                    if ui.button(name).on_hover_text(tr!("外側に戻る")).clicked() {
                        self.enter(doc, &id);
                    }
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 20.0), Sense::hover());
                    icons::paint_at(ui.painter(), r.center(), 9.0, Icon::ArrowRight, ui.visuals().weak_text_color());
                }
                ui.strong(&h.s().name);
                ui.separator();
            }
            if icons::button_narrow(ui, Icon::ToStart, false, tr!("先頭へ (Home)")).clicked() {
                self.go(doc, 0);
            }
            if icons::button_narrow(ui, Icon::KeyPrev, false, tr!("前の絵へ (,)")).clicked() {
                self.jump(doc, -1);
            }
            let on = self.playing();
            let (icon, text) = if on { (Icon::Pause, tr!("停止")) } else { (Icon::Play, tr!("再生")) };
            if icons::button_text(ui, icon, text, on, tr!("Space か Enter。終わりまで来たら、始めに戻ってくり返す")).clicked() {
                self.toggle(doc);
            }
            if icons::button_narrow(ui, Icon::KeyNext, false, tr!("次の絵へ (.)")).clicked() {
                self.jump(doc, 1);
            }
            let fps = h.a().frame_rate.as_f64();
            let n = h.s().length;
            ui.monospace(format!("{:>w$} / {n}", h.f + 1, w = n.to_string().len())).on_hover_text(tr!("今のフレーム / 全体の長さ"));
            ui.label(RichText::new(tf!("{:.2} 秒", h.f as f64 / fps)).small().weak());
            ui.separator();
            if ui.button(tr!("写して次へ")).on_hover_text(tr!("今の絵を写して、次の絵にする (F6)。前の絵を少しずつ描き直していくとき\n絵の途中のフレームでは、その場に次の絵を作る")).clicked() {
                self.next(doc, true, set);
            }
            if ui.button(tr!("白紙で次へ")).on_hover_text(tr!("何もない次の絵を足す (F7)。前の絵を透かして見ながら、新しく描くとき")).clicked() {
                self.next(doc, false, set);
            }
            if ui.button(tr!("のばす")).on_hover_text(tr!("今の絵を 1 フレーム長くする (F5)")).clicked() {
                self.stretch(doc, 1);
            }
            if ui.button(tr!("縮める")).on_hover_text(tr!("今の絵を 1 フレーム短くする (Shift+F5)")).clicked() {
                self.stretch(doc, -1);
            }
            if ui.button(tr!("絵を消す")).on_hover_text(tr!("今の絵をなくす (Shift+F6)。前の絵が、その分長く続く")).clicked() {
                self.remove_cel(doc);
            }
            // 補間
            let at = h.at();
            let cel = at.cel_no().filter(|i| at.layer().cels.get(i + 1).is_some());
            let on = cel.is_some_and(|i| at.layer().cels[i].tween.is_some());
            let tip = tr!("この絵と次の絵の、同じものどうしの間を、自動で動かす。位置・大きさ・角度・色・太さが、少しずつ変わる");
            if ui.add_enabled(cel.is_some(), egui::Button::new(tr!("間を動かす")).selected(on)).on_hover_text(tip).on_disabled_hover_text(tr!("次の絵を作ると使えます (F6)")).clicked() {
                self.set_tween(doc, h, cel.unwrap_or(0), (!on).then(Tween::default));
            }
            ui.separator();
            let step = set.step(h.a().frame_rate);
            let mut to = step;
            egui::ComboBox::from_id_salt("draw-step").width(92.0).selected_text(tf!("{} コマ打ち", step)).show_ui(ui, |ui| {
                for n in steps(fps) {
                    ui.selectable_value(&mut to, n, tf!("{} コマ打ち (1 秒に {} 枚)", n, (fps / n as f64 * 10.0).round() / 10.0));
                }
            }).response.on_hover_text(tr!("「写して次へ」「白紙で次へ」で進むフレームの数 (1 枚の絵を何フレーム見せるか)"));
            if to != step {
                (set.hold, self.changed) = (to as f64 / fps, true);
            }
            ui.separator();
            // 長さと速さ
            ui.label(tr!("長さ"));
            let mut len = h.s().length;
            if ui.add(edit_widgets::value(&mut len, 1..=MAX_LENGTH).speed(0.3).update_while_editing(false)).on_hover_text(tr!("全体のフレームの数")).changed() && len != h.s().length {
                let c = edit::set_symbol(h.a(), &h.s().id, None, Some(len));
                if let Err(e) = doc.apply_merged(c, &format!("draw-length {} {}", h.a().id, h.s().id)) {
                    self.say = Some(e);
                }
            }
            // 作画でよく使う少ない数 (1 秒に 8〜15 枚) と、タイムライン設定の一覧
            let mut rate = h.a().frame_rate;
            let list: Vec<Rational> = [8, 12, 15].map(Rational::integer).into_iter().chain(crate::labels::fps_presets()).collect();
            if self.sheet.fps.0 != h.a().id {
                self.sheet.fps = (h.a().id.clone(), None);
            }
            if h.a().follows().is_some() {
                ui.label(crate::labels::fps_label(rate)).on_hover_text(super::side::synced());
            } else {
                crate::fps_ui::pick(ui, "draw-fps", &mut rate, &mut self.sheet.fps.1, &list, 110.0, tr!("1 秒に見せるフレームの数。変えると、同じ絵のまま、動きの速さが変わる"));
                crate::fps_ui::notes(ui, &mut rate, &mut self.sheet.fps.1, false);
            }
            if rate != h.a().frame_rate {
                self.run(doc, vec![Command::SetAnimation { timeline_id: None, animation_id: h.a().id.clone(), name: None, kind: None, width: None, height: None, frame_rate: Some(rate), root: None }]);
                self.keep_view(doc);
                // 同じフレームの時刻が変わるので、下に敷いた映像も合わせ直す
                self.go(doc, h.f);
            }
            ui.separator();
            if ui.button(tr!("+ レイヤー")).on_hover_text(tr!("今のレイヤーの上に、新しいレイヤーを足す")).clicked() {
                self.add_layer(doc, h);
            }
            if self.linked(doc).is_none() && h.stage() && h.plain() && ui.button(tr!("タイムラインに置く")).on_hover_text(tr!("再生位置に置いて、つなげる。下の映像を紙に敷いて、なぞって描けます")).clicked() {
                self.place(doc, h);
            }
        });
    }

    fn add_layer(&mut self, doc: &mut Doc, h: &Here) {
        let name = tf!("レイヤー {}", h.s().layers.len() + 1);
        if let Some(id) = self.made(doc, vec![edit::add_layer(&h.at(), name)]).and_then(|c| c.into_iter().next()) {
            if let Some(v) = self.view() {
                (v.layer, v.sel) = (id, Vec::new());
            }
        }
    }

    /// タイムラインの再生位置に置いて、つなげる
    fn place(&mut self, doc: &mut Doc, h: &Here) {
        let id = h.a().id.clone();
        self.stop(doc);
        let source = lemonteavideo_core::ClipSource::Animation { animation_id: id.clone(), play: Default::default(), snap_frames: false };
        match doc.place(source) {
            Ok(()) => {
                let clip = doc.selected.first().cloned();
                self.say = Some(tr!("タイムラインの再生位置に置きました").into());
                self.open(doc, &id, clip.as_deref());
            }
            Err(e) => self.say = Some(e),
        }
    }

    /// 表
    fn grid(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, set: &Settings, vertical_wheel: bool) {
        let pal = Pal::of(ui);
        let full = ui.available_rect_before_wrap();
        if full.width() < HEAD + 40.0 || full.height() < RULER + ROW.0 + THICK {
            return;
        }
        let bottom = full.bottom() - THICK;
        let head = Rect::from_min_max(full.min, pos2(full.left() + HEAD, bottom));
        let grid = Rect::from_min_max(pos2(head.right(), full.top()), pos2(full.right() - THICK, bottom));
        let rows = grid.with_min_y(grid.top() + RULER);
        (self.sheet.grid, self.sheet.head) = (Some(grid), Some(head));
        let s = h.s();
        let count = s.layers.len();
        let resp = ui.interact(grid, egui::Id::unique("draw-sheet"), Sense::click_and_drag());
        self.sheet_wheel(ui, &resp, head, grid, s.length, count, vertical_wheel);
        // 今のフレームが見えるように
        if self.sheet.seen != h.f {
            self.sheet.seen = h.f;
            let x = h.f as f32 * self.sheet.fw;
            if x < self.sheet.x {
                self.sheet.x = (x - self.sheet.fw * 2.0).max(0.0);
            } else if x + self.sheet.fw > self.sheet.x + grid.width() {
                self.sheet.x = if self.playing() { x - self.sheet.fw } else { x + self.sheet.fw * 3.0 - grid.width() };
            }
        }
        let (fw, tall, sx, sy) = (self.sheet.fw, self.sheet.row, self.sheet.x, self.sheet.y);
        let x_of = |f: f32| grid.left() + f * fw - sx;
        let f_of = |x: f32| ((x - grid.left() + sx) / fw).floor() as i64;
        let y_of = |r: usize| rows.top() + r as f32 * tall - sy;
        let r_of = |y: f32| if y < rows.top() { None } else { Some(((y - rows.top() + sy) / tall) as usize).filter(|r| *r < count) };
        // 上の行ほど、上のレイヤー
        let layer = |r: usize| count - 1 - r;

        // ---- 操作 ----
        // 掴んだまま「元に戻す」などをしたときと、Esc では、動かすのをやめる（egui は、Esc で「離した」と伝える）
        if matches!(self.sheet.drag, Some(Drag::Cel { .. } | Drag::Layer { .. })) && (self.sheet.rev != doc.revision() || ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.sheet.drag = None;
        }
        let (pos, press) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_pressed()));
        if let Some(p) = pos.filter(|_| resp.is_pointer_button_down_on() && press) {
            let f = f_of(p.x).max(0);
            let row = r_of(p.y);
            self.stop(doc);
            let mut drag = Drag::Frame;
            if let Some(r) = row {
                let l = layer(r);
                self.pick_layer(h, l);
                // 絵の始まりの丸: 掴んで動かせる
                if let Some(i) = s.layers[l].cels.iter().position(|c| c.at as i64 == f) {
                    drag = Drag::Cel { l, i, from: f, by: 0, start: p.x, moved: false };
                }
            }
            (self.sheet.drag, self.sheet.rev) = (Some(drag), doc.revision());
            self.go(doc, f as u32);
        } else if let (Some(p), true) = (pos, resp.is_pointer_button_down_on()) {
            match &mut self.sheet.drag {
                Some(Drag::Frame) => {
                    let f = f_of(p.x).max(0) as u32;
                    if f != h.f {
                        self.go(doc, f);
                    }
                }
                Some(Drag::Cel { from, by, start, moved, .. }) => {
                    *moved |= (p.x - *start).abs() > 3.0;
                    *by = if *moved { f_of(p.x) - *from } else { 0 };
                }
                _ => {}
            }
        }
        if resp.drag_stopped() || resp.clicked() {
            if let Some(Drag::Cel { l, i, from, by, moved: true, .. }) = self.sheet.drag.take() {
                let at = edit::At { l, ..h.at() };
                if by != 0 && self.may_edit(&Here { l, ..h.clone() }) {
                    let all = ui.input(|i| i.modifiers.shift);
                    let c = edit::move_cel(&at, i, from + by, all);
                    if self.run(doc, c) {
                        self.go(doc, (from + by).max(0) as u32);
                    }
                }
            }
            self.sheet.drag = None;
        }
        if let Some(p) = pos.filter(|_| resp.secondary_clicked()) {
            self.sheet.menu = None;
            if let Some(r) = r_of(p.y) {
                let l = layer(r);
                self.stop(doc);
                self.pick_layer(h, l);
                let f = f_of(p.x).max(0) as u32;
                self.sheet.menu = s.layers[l].cel_at(f as f64).map(|i| (l, i));
                self.go(doc, f);
            }
        }
        if self.sheet.menu.is_some() {
            resp.context_menu(|ui| self.cel_menu(ui, doc, set));
        }

        // ---- 絵 ----
        let p = ui.painter_at(grid);
        p.rect_filled(grid, 0.0, pal.gray(30));
        let (first, last) = (f_of(grid.left()).max(0) as u32, f_of(grid.right()).max(0) as u32 + 1);
        let end = x_of(s.length as f32);
        p.rect_filled(Rect::from_min_max(pos2(end.max(grid.left()), rows.top()), grid.max), 0.0, pal.gray(20));
        let every = step(fw);
        let body = ui.painter_at(rows);
        let sec = h.a().frame_rate.as_f64().round().max(1.0) as u32;
        for f in first..=last {
            let x = x_of(f as f32);
            let mark = (f + 1) % every == 0 || f == 0;
            if fw >= 5.0 || mark {
                body.line_segment([pos2(x, rows.top()), pos2(x, rows.bottom())], Stroke::new(1.0, pal.veil(if f % sec == 0 { 34 } else if mark { 20 } else { 9 })));
            }
        }
        let current = h.at().layer().id.clone();
        for r in 0..count {
            let (y, l) = (y_of(r), &s.layers[layer(r)]);
            if y > rows.bottom() || y + tall < rows.top() {
                continue;
            }
            if l.id == current {
                body.rect_filled(Rect::from_min_size(pos2(grid.left(), y), vec2(grid.width(), tall)), 0.0, pal.accent_fill(28));
            }
            let dim = if l.hidden { 0.35 } else { 1.0 };
            // 動かしている途中の絵は、動いた先に
            let mut ats: Vec<i64> = l.cels.iter().map(|c| c.at as i64).collect();
            if let Some(Drag::Cel { l: dl, i, by, moved: true, .. }) = &self.sheet.drag {
                if *dl == layer(r) {
                    let all = ui.input(|i| i.modifiers.shift);
                    let low = i.checked_sub(1).map_or(0, |k| ats[k] + 1);
                    let high = if all { i64::MAX } else { ats.get(i + 1).map_or(i64::MAX, |n| n - 1) };
                    let d = (ats[*i] + by).clamp(low, high.max(low)) - ats[*i];
                    let n = if all { ats.len() } else { i + 1 };
                    ats[*i..n].iter_mut().for_each(|a| *a += d);
                }
            }
            for (i, c) in l.cels.iter().enumerate() {
                let stop = ats.get(i + 1).copied().unwrap_or((s.length as i64).max(ats[i] + 1));
                let (a, b) = (x_of(ats[i] as f32), x_of(stop as f32));
                if b < grid.left() || a > grid.right() {
                    continue;
                }
                let tween = c.tween.is_some() && i + 1 < l.cels.len();
                let base = if c.items.is_empty() { pal.gray(62) } else if tween { Color32::from_rgb(122, 102, 200) } else { Color32::from_rgb(74, 132, 158) };
                let out = ats[i] >= s.length as i64;
                let rect = Rect::from_min_max(pos2(a + 0.5, y + 2.0), pos2((b - 0.5).max(a + 1.5), y + tall - 3.0));
                body.rect_filled(rect, 3.0, base.gamma_multiply(if out { dim * 0.4 } else { dim }));
                let mid = rect.center().y;
                if tween && b - a > 26.0 {
                    let w = Stroke::new(1.2, Color32::from_white_alpha(170));
                    let (x0, x1) = (a + fw.min(14.0) + 2.0, b - 5.0);
                    body.line_segment([pos2(x0, mid), pos2(x1, mid)], w);
                    body.line_segment([pos2(x1 - 4.0, mid - 3.0), pos2(x1, mid)], w);
                    body.line_segment([pos2(x1 - 4.0, mid + 3.0), pos2(x1, mid)], w);
                }
                if fw >= 5.0 {
                    let o = pos2(a + fw.min(16.0) / 2.0, mid);
                    let rad = (fw * 0.22).clamp(1.5, 3.2);
                    if c.items.is_empty() {
                        body.circle_stroke(o, rad, Stroke::new(1.0, pal.gray(185).gamma_multiply(dim)));
                    } else {
                        body.circle_filled(o, rad, Color32::WHITE.gamma_multiply(dim));
                    }
                }
            }
            body.line_segment([pos2(grid.left(), y + tall - 0.5), pos2(grid.right(), y + tall - 0.5)], Stroke::new(1.0, pal.gray(44)));
        }
        // 今のフレーム
        let x = x_of(h.f as f32);
        let mark = Color32::from_rgb(255, 213, 74);
        body.rect_filled(Rect::from_min_max(pos2(x, rows.top()), pos2(x + fw.max(1.5), rows.bottom())), 0.0, mark.gamma_multiply(0.17));
        body.line_segment([pos2(x, rows.top()), pos2(x, rows.bottom())], Stroke::new(1.5, mark));
        // 目盛り
        let ruler = grid.with_max_y(grid.top() + RULER);
        p.rect_filled(ruler, 0.0, pal.gray(24));
        for f in first..=last {
            let x = x_of(f as f32);
            let label = (f + 1) % every == 0 || f == 0;
            if label || fw >= 5.0 {
                p.line_segment([pos2(x, ruler.bottom() - if label { 9.0 } else { 4.0 }), pos2(x, ruler.bottom())], Stroke::new(1.0, pal.gray(if f < s.length { 110 } else { 60 })));
            }
            if label && f != h.f {
                p.text(pos2(x + 3.0, ruler.top() + 2.0), egui::Align2::LEFT_TOP, f + 1, FontId::proportional(10.0), pal.gray(if f < s.length { 170 } else { 90 }));
            }
        }
        let text = (h.f + 1).to_string();
        let g = p.layout_no_wrap(text, FontId::proportional(11.0), Color32::BLACK);
        let tag = Rect::from_min_size(pos2(x, ruler.top() + 1.0), vec2((g.size().x + 6.0).max(fw), 16.0));
        p.rect_filled(tag, 2.0, mark);
        p.galley(tag.center() - g.size() / 2.0, g, Color32::BLACK);
        if resp.hovered() {
            if let Some(q) = pos {
                let on = r_of(q.y).is_some_and(|r| s.layers[layer(r)].cels.iter().any(|c| c.at as i64 == f_of(q.x)));
                if on || matches!(self.sheet.drag, Some(Drag::Cel { .. })) {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
            }
        }
        self.heads(ui, doc, h, head);
        self.scroll_bars(ui, full, grid, s.length, count);
        ui.allocate_rect(full, Sense::hover());
    }

    /// 表の範囲で、レイヤーを選ぶ
    fn pick_layer(&mut self, h: &Here, l: usize) {
        if l != h.l {
            let id = h.s().layers[l].id.clone();
            if let Some(v) = self.view() {
                (v.layer, v.sel) = (id, Vec::new());
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sheet_wheel(&mut self, ui: &egui::Ui, resp: &egui::Response, head: Rect, grid: Rect, len: u32, count: usize, vertical: bool) {
        let over = resp.contains_pointer() || ui.rect_contains_pointer(head);
        if over && !ui.input(|i| i.pointer.any_down()) {
            // タイムラインと同じ: ホイールは横、Shift (Alt) + ホイールは縦（環境設定で入れ替え）、Ctrl + ホイールは拡大・縮小
            let (d, turn, zoom, at) = ui.input(|i| (i.smooth_scroll_delta.x + i.smooth_scroll_delta.y, i.modifiers.shift || i.modifiers.alt, i.zoom_delta(), i.pointer.hover_pos()));
            if d != 0.0 {
                if turn != vertical { self.sheet.y -= d } else { self.sheet.x -= d / 40.0 * grid.width() * 0.1 }
            }
            if zoom != 1.0 {
                let x = at.map_or(0.0, |p| (p.x - grid.left()).max(0.0));
                let f = (x + self.sheet.x) / self.sheet.fw;
                self.sheet.fw = (self.sheet.fw * zoom).clamp(FRAME_W.0, FRAME_W.1);
                self.sheet.x = f * self.sheet.fw - x;
            }
        }
        // 終わりの少し先まで
        let all = (len as f32 + 24.0) * self.sheet.fw;
        self.sheet.x = self.sheet.x.clamp(0.0, (all - grid.width()).max(0.0));
        self.sheet.y = self.sheet.y.clamp(0.0, (count as f32 * self.sheet.row - (grid.height() - RULER)).max(0.0));
    }

    /// 端をつかむと伸び縮みするスクロールバー（動画編集のタイムラインと同じ）
    fn scroll_bars(&mut self, ui: &mut egui::Ui, full: Rect, grid: Rect, len: u32, count: usize) {
        let gray = Pal::of(ui).gray(30);
        ui.painter().rect_filled(Rect::from_min_max(pos2(full.left(), grid.bottom()), full.max), 0.0, gray);
        ui.painter().rect_filled(Rect::from_min_max(pos2(grid.right(), full.top()), full.max), 0.0, gray);
        // 横: フレーム
        let w = grid.width();
        let s = &mut self.sheet;
        let shown = ((s.x / s.fw) as f64, ((s.x + w) / s.fw) as f64);
        let r = Rect::from_min_max(pos2(grid.left(), grid.bottom()), pos2(grid.right(), full.bottom()));
        let bar = RangeBar { id: egui::Id::unique("draw-sheet-hbar"), vertical: false, total: len as f64 + 24.0, shown, least: (w / FRAME_W.1) as f64, tip: tr!("横スクロール。つまみの端をドラッグで表示する幅を変える (ダブルクリックで全体を表示)") };
        match bar.show(ui, r) {
            Some(Moved::Range { from, to, grab, .. }) => {
                if grab != Grab::Move {
                    s.fw = (w / (to - from) as f32).clamp(FRAME_W.0, FRAME_W.1);
                }
                s.x = if grab == Grab::Low { to as f32 * s.fw - w } else { from as f32 * s.fw }.max(0.0);
            }
            Some(Moved::Reset) => (s.fw, s.x) = ((w / (len as f32 + 2.0)).clamp(FRAME_W.0, FRAME_W.1), 0.0),
            None => {}
        }
        // 縦: レイヤー
        let r = Rect::from_min_max(pos2(grid.right(), grid.top() + RULER), pos2(full.right(), grid.bottom()));
        let tall = r.height();
        let total = |row: f32| (count as f32 * row).max(1.0);
        let bar = RangeBar { id: egui::Id::unique("draw-sheet-vbar"), vertical: true, total: total(s.row) as f64, shown: (s.y as f64, (s.y + tall) as f64), least: (tall / 4.0) as f64, tip: tr!("縦スクロール。つまみの端をドラッグでレイヤーの行の高さを変える (ダブルクリックで既定の高さ)") };
        match bar.show(ui, r) {
            Some(Moved::Range { from, grab: Grab::Move, .. }) => s.y = from as f32,
            Some(Moved::Range { from, to, first, .. }) => {
                if first {
                    s.row_base = s.row;
                }
                s.row = (s.row_base * tall / (to - from).max(1.0) as f32).clamp(ROW.1, ROW.2);
                s.y = from as f32 / s.row_base * s.row;
            }
            Some(Moved::Reset) => (s.row, s.y) = (ROW.0, 0.0),
            None => {}
        }
    }

    /// レイヤーの名前の列
    fn heads(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, head: Rect) {
        let pal = Pal::of(ui);
        let p = ui.painter_at(head);
        p.rect_filled(head, 0.0, pal.gray(28));
        p.text(pos2(head.left() + 8.0, head.top() + RULER / 2.0), egui::Align2::LEFT_CENTER, tr!("レイヤー"), FontId::proportional(11.0), pal.gray(140));
        let list = head.with_min_y(head.top() + RULER);
        let tall = self.sheet.row;
        let s = h.s();
        let count = s.layers.len();
        let mut cmds: Vec<Command> = Vec::new();
        for r in 0..count {
            let l = count - 1 - r;
            let y = &s.layers[l];
            let row = Rect::from_min_size(pos2(head.left(), list.top() + r as f32 * tall - self.sheet.y), vec2(HEAD, tall));
            if !row.intersects(list) {
                continue;
            }
            let area = row.intersect(list);
            let q = ui.painter_at(area);
            let resp = ui.interact(area, egui::Id::unique(("draw-layer", &h.a().id, &s.id, &y.id)), Sense::click_and_drag());
            let on = l == h.l;
            q.rect_filled(row, 0.0, if on { pal.accent_fill(60) } else if resp.hovered() { pal.veil(12) } else { Color32::TRANSPARENT });
            q.line_segment([pos2(row.left(), row.bottom() - 0.5), pos2(row.right(), row.bottom() - 0.5)], Stroke::new(1.0, pal.gray(44)));
            // 見せる・ロック
            for (i, (icon, off, tip)) in [
                (if y.hidden { Icon::EyeOff } else { Icon::Eye }, y.hidden, if y.hidden { tr!("隠している (書き出しにも出ない)。クリックで見せる") } else { tr!("クリックで隠す (書き出しにも出なくなる)") }),
                (if y.locked { Icon::Lock } else { Icon::Unlock }, !y.locked, if y.locked { tr!("ロック中 (描けない)。クリックで外す") } else { tr!("クリックでロックする (間違えて描かないように)") }),
            ]
            .into_iter()
            .enumerate()
            {
                let b = Rect::from_center_size(pos2(row.left() + 14.0 + i as f32 * 21.0, row.center().y), vec2(20.0, (tall - 4.0).min(24.0)));
                let e = ui.interact(b.intersect(area), egui::Id::unique(("draw-layer-mark", &h.a().id, &s.id, &y.id, i)), Sense::click()).on_hover_text(tip);
                let c = if e.hovered() { pal.gray(240) } else if off { pal.gray(80) } else { pal.gray(190) };
                icons::paint_at(&q, b.center(), 13.0, icon, c);
                if e.clicked() {
                    cmds.push(edit::layer(h.a(), s, Some(&y.id), |c| if i == 0 { c.hidden = Some(!y.hidden) } else { c.locked = Some(!y.locked) }));
                }
            }
            let mut right = row.right() - 6.0;
            let tag = if s.is_mask(&y.id) { Some(tr!("マスク")) } else if y.mask.is_some() { Some(tr!("切り抜き")) } else { None };
            if let Some(t) = tag {
                let g = q.layout_no_wrap(t.into(), FontId::proportional(10.0), pal.gray(150));
                right -= g.size().x;
                q.galley(pos2(right, row.center().y - g.size().y / 2.0), g, pal.gray(150));
                right -= 6.0;
            }
            let name = Rect::from_min_max(pos2(row.left() + 50.0, row.top()), pos2(right, row.bottom()));
            if let Some((id, text, focus)) = self.sheet.rename.as_mut().filter(|n| n.0 == y.id) {
                let e = ui.put(name.shrink2(vec2(0.0, 2.0)), egui::TextEdit::singleline(text).font(FontId::proportional(13.0)));
                if std::mem::take(focus) {
                    e.request_focus();
                } else if e.lost_focus() || !e.has_focus() {
                    let (id, text) = (id.clone(), text.trim().to_string());
                    if !text.is_empty() && text != y.name && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cmds.push(edit::layer(h.a(), s, Some(&id), |c| c.name = Some(text)));
                    }
                    self.sheet.rename = None;
                }
                continue;
            }
            let c = if y.hidden { pal.gray(110) } else { pal.gray(225) };
            let mut job = egui::text::LayoutJob::simple_singleline(y.name.clone(), FontId::proportional(13.0), c);
            job.wrap = egui::text::TextWrapping::truncate_at_width(name.width().max(10.0));
            let g = q.layout_job(job);
            q.galley(pos2(name.left(), row.center().y - g.size().y / 2.0), g, c);
            let resp = resp.on_hover_text(tr!("クリックで選ぶ。ダブルクリックで名前を変える。ドラッグで重なりの順を変える (上にあるほど手前)"));
            if resp.clicked() || resp.drag_started() || resp.secondary_clicked() {
                self.pick_layer(h, l);
            }
            if resp.double_clicked() {
                self.sheet.rename = Some((y.id.clone(), y.name.clone(), true));
            }
            if resp.drag_started() {
                (self.sheet.drag, self.sheet.rev) = (Some(Drag::Layer { l, row: r }), doc.revision());
            }
            resp.context_menu(|ui| self.layer_menu(ui, doc, h, l));
        }
        // 並べ替え
        if let Some(Drag::Layer { l, row }) = &mut self.sheet.drag {
            if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                *row = (((p.y - list.top() + self.sheet.y) / tall).max(0.0) as usize).min(count - 1);
            }
            let (l, row) = (*l, *row);
            let from = count - 1 - l;
            let y = list.top() + (row + usize::from(row > from)) as f32 * tall - self.sheet.y;
            if row != from {
                p.line_segment([pos2(head.left(), y), pos2(head.right(), y)], Stroke::new(3.0, pal.accent()));
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if !ui.input(|i| i.pointer.any_down()) {
                self.sheet.drag = None;
                cmds.extend(edit::move_layer(&h.at(), l, count - 1 - row));
            }
        }
        if !cmds.is_empty() {
            self.run(doc, cmds);
        }
    }

    /// 絵 `i` から次の絵までの補間を付ける・変える・外す
    fn set_tween(&mut self, doc: &mut Doc, h: &Here, i: usize, t: Option<Tween>) {
        if self.may_edit(h) {
            let c = edit::tween(&h.at(), i, t);
            self.run(doc, c);
        }
    }

    /// 絵の右クリックのメニュー
    fn cel_menu(&mut self, ui: &mut egui::Ui, doc: &mut Doc, set: &Settings) {
        let (Some(h), Some((l, i))) = (self.here(doc), self.sheet.menu) else { return ui.close() };
        let at = h.at();
        let Some(c) = h.s().layers.get(l).and_then(|y| y.cels.get(i)).filter(|_| l == h.l) else { return ui.close() };
        let has_next = at.layer().cels.get(i + 1).is_some();
        // 終わりより後ろの絵（長さを縮めて、はみ出したもの）には、今のフレームは移れない。消す・コピーは、押した絵そのものに
        let inside = at.cel_no() == Some(i);
        let own = Here { f: if inside { h.f } else { c.at }, ..h.clone() };
        let mut set_tween: Option<Option<Tween>> = None;
        let mut on = c.tween.is_some();
        if ui.add_enabled(has_next, egui::Checkbox::new(&mut on, tr!("次の絵まで動かす (補間)"))).on_hover_text(tr!("この絵と次の絵の、同じものどうしの間を、自動で動かす。位置・大きさ・角度・色・太さが、少しずつ変わる")).on_disabled_hover_text(tr!("次の絵を作ると使えます (F6)")).changed() {
            set_tween = Some(on.then(Tween::default));
            ui.close();
        }
        if let Some(t) = c.tween.as_ref().filter(|_| has_next) {
            ui.menu_button(tr!("速さの変わり方"), |ui| {
                for (e, name) in EASES {
                    if ui.radio(t.ease == e, lemonteavideo_i18n::tr(name)).clicked() {
                        set_tween = Some(Some(Tween { ease: e, ..t.clone() }));
                        ui.close();
                    }
                }
            });
            ui.menu_button(tr!("途中で回す"), |ui| {
                for n in [0.0, 1.0, 2.0, 3.0, -1.0, -2.0, -3.0] {
                    let name = if n == 0.0 { tr!("回さない").to_string() } else if n > 0.0 { tf!("右に {n} 回") } else { tf!("左に {} 回", -n) };
                    if ui.radio(t.spin == n, name).clicked() {
                        set_tween = Some(Some(Tween { spin: n, ..t.clone() }));
                        ui.close();
                    }
                }
            });
        }
        if let Some(t) = set_tween {
            return self.set_tween(doc, &h, i, t);
        }
        ui.separator();
        if ui.add_enabled(inside, egui::Button::new(tr!("写して次へ (F6)"))).clicked() {
            self.next(doc, true, set);
            ui.close();
        }
        if ui.add_enabled(inside, egui::Button::new(tr!("白紙で次へ (F7)"))).clicked() {
            self.next(doc, false, set);
            ui.close();
        }
        if ui.add_enabled(inside, egui::Button::new(tr!("1 フレームのばす (F5)"))).clicked() {
            self.stretch(doc, 1);
            ui.close();
        }
        if ui.add_enabled(inside, egui::Button::new(tr!("1 フレーム縮める (Shift+F5)"))).clicked() {
            self.stretch(doc, -1);
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(!c.items.is_empty(), egui::Button::new(tr!("絵をコピー (Ctrl+C)"))).clicked() {
            self.select(Vec::new());
            self.copy(&own);
            ui.close();
        }
        if ui.add_enabled(inside && !self.copied.items.is_empty(), egui::Button::new(tr!("貼り付け (Ctrl+V)"))).clicked() {
            self.paste(doc);
            ui.close();
        }
        if ui.add_enabled(!c.items.is_empty(), egui::Button::new(tr!("白紙にする"))).clicked() {
            if self.may_edit(&own) {
                self.run(doc, vec![own.at().set_items(Vec::new())]);
            }
            ui.close();
        }
        if ui.button(tr!("絵を消す (Shift+F6)")).clicked() {
            self.remove_at(doc, &own);
            ui.close();
        }
    }

    /// レイヤーの右クリックのメニュー
    fn layer_menu(&mut self, ui: &mut egui::Ui, doc: &mut Doc, h: &Here, l: usize) {
        let s = h.s();
        let y = &s.layers[l];
        let at = edit::At { l, ..h.at() };
        let mut cmds: Vec<Command> = Vec::new();
        if ui.button(tr!("名前を変更")).clicked() {
            self.sheet.rename = Some((y.id.clone(), y.name.clone(), true));
            ui.close();
        }
        if ui.button(tr!("複製")).clicked() {
            cmds.push(edit::copy_layer(&at, tf!("{} のコピー", y.name)));
            ui.close();
        }
        ui.menu_button(tr!("合成モード"), |ui| {
            for (b, name) in BlendMode::ALL {
                if ui.radio(y.blend == b, lemonteavideo_i18n::tr(name)).clicked() {
                    cmds.push(edit::layer(h.a(), s, Some(&y.id), |c| c.blend = Some(b)));
                    ui.close();
                }
            }
        });
        ui.menu_button(tr!("ほかのレイヤーの形で切り抜く"), |ui| {
            if ui.radio(y.mask.is_none(), tr!("切り抜かない")).clicked() {
                cmds.push(edit::layer(h.a(), s, Some(&y.id), |c| (c.mask, c.mask_invert) = (Some(String::new()), Some(false))));
                ui.close();
            }
            for m in s.layers.iter().rev().filter(|m| m.id != y.id) {
                if ui.radio(y.mask.as_ref() == Some(&m.id), &m.name).clicked() {
                    cmds.push(edit::layer(h.a(), s, Some(&y.id), |c| c.mask = Some(m.id.clone())));
                    ui.close();
                }
            }
            if y.mask.is_some() {
                ui.separator();
                let mut inv = y.mask_invert;
                if ui.checkbox(&mut inv, tr!("形の外側を残す")).clicked() {
                    cmds.push(edit::layer(h.a(), s, Some(&y.id), |c| c.mask_invert = Some(inv)));
                    ui.close();
                }
            }
        }).response.on_hover_text(tr!("選んだレイヤーの絵のある所だけを残す。形に使うレイヤーは、自分では表示されなくなる"));
        ui.separator();
        if ui.button(tr!("レイヤーを足す")).clicked() {
            cmds.push(edit::add_layer(&at, tf!("レイヤー {}", s.layers.len() + 1)));
            ui.close();
        }
        if ui.add_enabled(s.layers.len() > 1, egui::Button::new(tr!("削除"))).on_hover_text(tr!("元に戻す (Ctrl+Z) で戻せます")).clicked() {
            cmds.push(Command::RemoveLayer { animation_id: h.a().id.clone(), symbol_id: Some(s.id.clone()), layer_id: y.id.clone() });
            ui.close();
        }
        if !cmds.is_empty() {
            self.stop(doc);
            self.run(doc, cmds);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_do_not_crowd() {
        for fw in [2.0f32, 3.0, 5.0, 8.0, 14.0, 30.0, 48.0] {
            let n = step(fw);
            assert!(n as f32 * fw >= 42.0 && (n == 5 || step(fw * 3.0) < n), "{fw}: {n}");
        }
    }
}

//! 端をつかむと伸び縮みするスクロールバー（動画編集のタイムラインと同じ見た目と動き）。
//!
//! 全体の長さと、見えている範囲を渡すと、動かしたあとの範囲を返す。つまみの真ん中のドラッグで送り、端のドラッグで、見える範囲が伸び縮みする
//! （反対の端は動かない）。何もない所を押すと、そこがつまみの真ん中になる。ダブルクリックの意味は、呼ぶ側が決める（全体を表示する、など）。

use crate::theme::Pal;
use egui::{CursorIcon, Id, Rect, Sense, Stroke, Ui, pos2};

/// 太さ
pub const THICK: f32 = 16.0;
/// つまみの端をつかめる幅
const EDGE: f32 = 6.0;
/// つまみのいちばん短い長さ（画素）
const SHORT: f64 = 16.0;

/// どこをつかんだか。位置の単位は、中身の長さ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    /// 送るだけ
    Move,
    /// 始まりの端（終わりは動かない）
    Low,
    /// 終わりの端（始まりは動かない）
    High,
}

/// 動かした結果
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Moved {
    /// 新しく見せる範囲。つかんでいる間は、つかんだときの全体の長さ・範囲での値（中身の大きさが変わっても、続けて使える）。
    /// `first` は、つかんだ最初のコマ
    Range { from: f64, to: f64, grab: Grab, first: bool },
    /// ダブルクリック
    Reset,
}

/// つかんでいる間に覚えておくもの
#[derive(Clone, Copy)]
struct Held {
    grab: Grab,
    total: f64,
    from: f64,
    to: f64,
    /// つかんだ所の、つまみ（端）からのずれ
    off: f64,
}

impl Held {
    /// ポインターが `at` のときの範囲。`least` は、見える範囲のいちばん短い長さ
    fn range(&self, at: f64, least: f64) -> (f64, f64) {
        let v = at - self.off;
        let least = least.min(self.to - self.from);
        match self.grab {
            Grab::Move => {
                let len = self.to - self.from;
                let a = v.clamp(0.0, (self.total - len).max(0.0));
                (a, a + len)
            }
            Grab::Low => (v.clamp(0.0, self.to - least), self.to),
            Grab::High => (self.from, v.max(self.from + least)),
        }
    }
}

pub struct RangeBar<'a> {
    pub id: Id,
    pub vertical: bool,
    /// 中身の全体の長さ
    pub total: f64,
    /// 見えている範囲
    pub shown: (f64, f64),
    /// 端で縮められる、いちばん短い範囲
    pub least: f64,
    pub tip: &'a str,
}

impl RangeBar<'_> {
    /// つまみの両端（画素）
    fn thumb(total: f64, (a, b): (f64, f64), long: f64) -> (f64, f64) {
        let k = long / total.max(1e-9);
        let size = ((b - a) * k).clamp(SHORT.min(long), long);
        let p = (a * k).clamp(0.0, long - size);
        (p, p + size)
    }

    pub fn show(self, ui: &mut Ui, rect: Rect) -> Option<Moved> {
        let pal = Pal::of(ui);
        let v = self.vertical;
        let long = (if v { rect.height() } else { rect.width() }).max(1.0) as f64;
        let start = if v { rect.top() } else { rect.left() };
        let along = |p: egui::Pos2| (if v { p.y } else { p.x } - start) as f64;
        let total = self.total.max(self.shown.1).max(1e-9);
        let held_id = self.id.with("held");
        let mut held = ui.data(|d| d.get_temp::<Held>(held_id));
        let r = ui.interact(rect, self.id, Sense::click_and_drag()).on_hover_text(self.tip);
        let (p, q) = Self::thumb(total, self.shown, long);
        let end = |u: f64| (u - p).abs() <= EDGE as f64 || (u - q).abs() <= EDGE as f64;
        if held.is_some_and(|h| h.grab != Grab::Move) || held.is_none() && r.hover_pos().is_some_and(|m| end(along(m))) {
            ui.ctx().set_cursor_icon(if v { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal });
        }
        let mut out = None;
        let mut first = false;
        if r.drag_started_by(egui::PointerButton::Primary) && let Some(m) = ui.input(|i| i.pointer.press_origin()) {
            let u = along(m);
            let at = u / long * total;
            let (from, to) = self.shown;
            let h = |grab, edge: f64| Held { grab, total, from, to, off: at - edge };
            held = Some(if (u - p).abs() <= EDGE as f64 {
                h(Grab::Low, from)
            } else if (u - q).abs() <= EDGE as f64 {
                h(Grab::High, to)
            } else if u > p && u < q {
                h(Grab::Move, from)
            } else {
                // つまみの外: そこへ、つまみの真ん中を移して動かす
                h(Grab::Move, at - (to - from) / 2.0)
            });
            first = true;
        }
        // 描く範囲。つかんでいる間は、つかんだときの長さで
        let (mut all, mut shown) = (total, self.shown);
        if let Some(h) = held {
            if let Some(m) = r.interact_pointer_pos().filter(|_| r.dragged()) {
                let (from, to) = h.range(along(m) / long * h.total, self.least);
                (all, shown) = (h.total.max(to), (from, to));
                out = Some(Moved::Range { from, to, grab: h.grab, first });
                ui.ctx().request_repaint();
            }
            if r.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
                held = None;
            }
        }
        ui.data_mut(|d| match held {
            Some(h) => _ = d.insert_temp(held_id, h),
            None => d.remove::<Held>(held_id),
        });
        if r.clicked() && let Some(m) = r.interact_pointer_pos() {
            let u = along(m);
            if !(u > p && u < q) {
                let len = self.shown.1 - self.shown.0;
                let a = (u / long * total - len / 2.0).clamp(0.0, (total - len).max(0.0));
                out = Some(Moved::Range { from: a, to: a + len, grab: Grab::Move, first: true });
            }
        }
        if r.double_clicked() {
            out = Some(Moved::Reset);
        }
        // 描く
        let paint = ui.painter_at(rect);
        paint.rect_filled(rect, 0.0, pal.gray(if v { 30 } else { 58 }));
        let (p, q) = Self::thumb(all, shown, long);
        let (p, q) = (start + p as f32, start + q as f32);
        let t = if v { Rect::from_min_max(pos2(rect.left() + 2.0, p), pos2(rect.right() - 2.0, q)) } else { Rect::from_min_max(pos2(p, rect.top() + 2.0), pos2(q, rect.bottom() - 2.0)) };
        paint.rect_filled(t, 4.0, pal.gray(if r.hovered() || r.dragged() { 170 } else { 120 }));
        // 端のつかみ
        let line = Stroke::new(1.0, pal.pick(egui::Color32::from_gray(200), egui::Color32::from_gray(225)));
        if v {
            for y in [t.top() + 3.0, t.bottom() - 3.0] {
                paint.line_segment([pos2(t.left() + 3.0, y), pos2(t.right() - 3.0, y)], line);
            }
        } else {
            for x in [t.left() + 3.0, t.right() - 3.0] {
                paint.line_segment([pos2(x, t.top() + 3.0), pos2(x, t.bottom() - 3.0)], line);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(grab: Grab, off: f64) -> Held {
        Held { grab, total: 100.0, from: 20.0, to: 40.0, off }
    }

    #[test]
    fn the_middle_scrolls_and_the_ends_stretch() {
        // 真ん中（25 の所）をつかんで 35 へ: 10 だけ送る
        assert_eq!(held(Grab::Move, 5.0).range(35.0, 1.0), (30.0, 50.0));
        // 端を超えては送れない
        assert_eq!((held(Grab::Move, 5.0).range(-50.0, 1.0), held(Grab::Move, 5.0).range(500.0, 1.0)), ((0.0, 20.0), (80.0, 100.0)));
        // 始まりの端: 終わりは動かない。0 より前と、短すぎる所へは行かない
        assert_eq!(held(Grab::Low, 0.0).range(30.0, 1.0), (30.0, 40.0));
        assert_eq!((held(Grab::Low, 0.0).range(-5.0, 1.0), held(Grab::Low, 0.0).range(60.0, 1.0)), ((0.0, 40.0), (39.0, 40.0)));
        // 終わりの端は、全体より先へも伸ばせる
        assert_eq!((held(Grab::High, 0.0).range(130.0, 1.0), held(Grab::High, 0.0).range(0.0, 1.0)), ((20.0, 130.0), (20.0, 21.0)));
    }

    #[test]
    fn a_tiny_thumb_can_still_be_grabbed() {
        let (a, b) = RangeBar::thumb(100000.0, (99999.0, 100000.0), 500.0);
        assert!((b - a - SHORT).abs() < 1e-9 && b <= 500.0);
        assert_eq!(RangeBar::thumb(10.0, (0.0, 10.0), 500.0), (0.0, 500.0));
    }

    /// 実際のポインターの動きで
    #[test]
    fn dragging_with_the_pointer_works() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(10.0, 10.0), egui::vec2(400.0, THICK));
        let mut got: Vec<Option<Moved>> = Vec::new();
        let mut frame = |events: Vec<egui::Event>, shown: (f64, f64)| {
            let mut out = None;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(500.0, 100.0))), events, ..Default::default() };
            let mut done = ctx.run_ui(input, |ui| {
                out = RangeBar { id: Id::unique("bar"), vertical: false, total: 100.0, shown, least: 1.0, tip: "" }.show(ui, rect);
            });
            done.textures_delta.clear();
            got.push(out);
            out
        };
        let at = |x: f32| pos2(10.0 + x * 4.0, 18.0);
        let button = |p, down| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: Default::default() };
        frame(vec![egui::Event::PointerMoved(at(40.0))], (20.0, 40.0));
        frame(vec![button(at(40.0), true)], (20.0, 40.0));
        frame(vec![egui::Event::PointerMoved(at(50.0))], (20.0, 40.0));
        // 終わりの端をつかんで、40 → 70: 始まりはそのまま
        let m = frame(vec![egui::Event::PointerMoved(at(70.0))], (20.0, 50.0));
        let Some(Moved::Range { from, to, grab: Grab::High, first: false }) = m else { panic!("{got:?}") };
        assert!((from - 20.0).abs() < 1e-6 && (to - 70.0).abs() < 0.3, "{from} {to}");
        frame(vec![button(at(70.0), false)], (20.0, 70.0));
        assert_eq!(frame(vec![], (20.0, 70.0)), None);
    }
}

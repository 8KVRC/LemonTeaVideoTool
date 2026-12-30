//! 横と縦の、端をつかむと伸び縮みするスクロールバー（部品は `ui::range_bar`。動画編集のタイムラインと同じ動き）。

use crate::arrange::HEIGHT;
use crate::view::{Span, View};
use eframe::egui::{self, Id, Rect, Vec2, pos2};
use lemonteavideo_song::{Song, TICKS};
use lemonteavideo_ui::range_bar::{Grab, Moved, RangeBar, THICK};
use lemonteavideo_ui::theme::Pal;

/// `all` から、右と下のスクロールバーの分を除いた残り
pub fn inside(all: Rect) -> Rect {
    Rect::from_min_max(all.min, all.max - Vec2::splat(THICK))
}

/// `inside` で残した所の、下の帯（`left` から右）と、右の帯（`top`〜`bottom`）。余った角は塗る
pub fn strips(ui: &egui::Ui, all: Rect, left: f32, top: f32) -> (Rect, Rect) {
    let i = inside(all);
    let p = ui.painter_at(all);
    let c = Pal::of(ui).gray(30);
    p.rect_filled(Rect::from_min_max(pos2(all.left(), i.bottom()), all.max), 0.0, c);
    p.rect_filled(Rect::from_min_max(pos2(i.right(), all.top()), all.max), 0.0, c);
    (Rect::from_min_max(pos2(left, i.bottom()), pos2(i.right(), all.bottom())), Rect::from_min_max(pos2(i.right(), top), pos2(all.right(), i.bottom())))
}

/// 横: 時間。`end` は、中身の終わり（tick）。ダブルクリックで true（全体を表示する）
pub fn time(ui: &mut egui::Ui, id: &str, rect: Rect, span: &mut Span, end: f64) -> bool {
    let w = rect.width() as f64;
    let left = span.left.max(0.0);
    let bar = RangeBar { id: Id::unique(id), vertical: false, total: (end * 1.05).max(TICKS as f64 * 4.0), shown: (left, left + w * span.per()), least: w / 2000.0 * TICKS as f64, tip: tr!("横スクロール。つまみの端をドラッグで表示する幅を変える (ダブルクリックで全体を表示)") };
    match bar.show(ui, rect) {
        Some(Moved::Range { from, to, grab, .. }) => {
            if grab != Grab::Move {
                span.px = (w / ((to - from) / TICKS as f64)).clamp(0.5, 2000.0);
            }
            span.left = if grab == Grab::Low { to - w * span.per() } else { from }.max(0.0);
            false
        }
        Some(Moved::Reset) => true,
        None => false,
    }
}

/// 縦: トラックの並び。端で、全部のトラックの高さが同じ割合で変わる
pub fn tracks(ui: &mut egui::Ui, rect: Rect, view: &mut View, song: &Song) {
    let h = |v: &View, id: &String| v.heights.get(id).copied().unwrap_or(HEIGHT.0);
    let sum = |v: &View| crate::arrange::tall(v, song);
    let lanes: f32 = song.tracks.iter().map(|t| view.autos.tall(&t.id)).sum();
    let (total, tall) = (sum(view), rect.height());
    let bar = RangeBar { id: Id::unique("arrange-vbar"), vertical: true, total: total as f64, shown: (view.top as f64, (view.top + tall) as f64), least: tall as f64 / 8.0, tip: tr!("縦スクロール。つまみの端をドラッグでトラックの高さを変える (ダブルクリックで既定の高さ)") };
    match bar.show(ui, rect) {
        Some(Moved::Range { from, grab: Grab::Move, .. }) => view.top = from as f32,
        Some(Moved::Range { from, to, first, .. }) => {
            if first {
                view.bar_base = song.tracks.iter().map(|t| (t.id.clone(), h(view, &t.id))).collect();
            }
            let k = tall / (to - from).max(1.0) as f32;
            let old: f32 = view.bar_base.iter().map(|b| b.1).sum();
            for (id, b) in &view.bar_base {
                view.heights.insert(id.clone(), (b * k).clamp(HEIGHT.1, HEIGHT.2));
            }
            view.top = from as f32 / (old + lanes + 60.0) * sum(view);
        }
        Some(Moved::Reset) => {
            view.heights.clear();
            view.top = 0.0;
        }
        None => {}
    }
}

/// 縦: ドラムのマス目の行（`count` 行）。端で、行の高さが変わる
pub fn rows(ui: &mut egui::Ui, rect: Rect, look: &mut crate::drums::Look, count: usize) {
    use crate::drums::{ROW, USUAL};
    let tall = rect.height();
    let bar = RangeBar { id: Id::unique("drums-vbar"), vertical: true, total: count as f64 + 1.2, shown: (look.top as f64, (look.top + tall / look.h) as f64), least: (tall / ROW.1) as f64, tip: tr!("縦スクロール。つまみの端をドラッグで行の高さを変える (ダブルクリックで既定の高さ)") };
    match bar.show(ui, rect) {
        Some(Moved::Range { from, to, grab, .. }) => {
            if grab != Grab::Move {
                (look.h, look.own) = ((tall / (to - from) as f32).clamp(ROW.0, ROW.1), true);
            }
            look.top = if grab == Grab::Low { to as f32 - tall / look.h } else { from as f32 }.max(0.0);
        }
        Some(Moved::Reset) => (look.h, look.top, look.own) = (USUAL, 0.0, false),
        None => {}
    }
}

/// 縦: 音の高さ。端で、鍵 1 つの高さが `size` の間で変わる
pub fn keys(ui: &mut egui::Ui, id: &str, rect: Rect, view: &mut View, size: (f32, f32), usual: f32) {
    let tall = rect.height();
    let from = 128.0 - view.roll_top;
    let bar = RangeBar { id: Id::unique(id), vertical: true, total: 128.0, shown: (from as f64, (from + tall / view.key_h) as f64), least: (tall / size.1) as f64, tip: tr!("縦スクロール。つまみの端をドラッグで音の高さの幅を変える (ダブルクリックで既定の幅)") };
    match bar.show(ui, rect) {
        Some(Moved::Range { from, to, grab, .. }) => {
            if grab != Grab::Move {
                view.key_h = (tall / (to - from) as f32).clamp(size.0, size.1);
            }
            view.roll_top = 128.0 - if grab == Grab::Low { to as f32 - tall / view.key_h } else { from as f32 };
        }
        Some(Moved::Reset) => {
            // 真ん中はそのまま
            let mid = view.roll_top - tall / view.key_h / 2.0;
            view.key_h = usual;
            view.roll_top = mid + tall / usual / 2.0;
        }
        None => {}
    }
}

//! プロジェクトの値につなぐスライダーと数値欄。
//!
//! egui の既定では、どちらも表示しただけで今の値を範囲に収め、スライダーは刻みにも丸めて書き戻す。
//! 今の値と比べて違えば編集とみなす画面では、表示しただけで値が変わり、キーフレームのある値なら再生位置にキーフレームが入ってしまう。
//! ここの部品は、利用者が動かした・入力したときだけ範囲と刻みを当てる。エディターの中ではこれを使い、
//! `egui::Slider::new` と範囲付きの `egui::DragValue::new` を直接使わない（試験 `panels_use_these_widgets`）。

use eframe::egui::{self, emath::Numeric};
use std::ops::RangeInclusive;

/// スライダー（表示しただけでは値を変えない）
pub fn slider<N: Numeric>(v: &mut N, range: RangeInclusive<N>) -> egui::Slider<'_> {
    egui::Slider::new(v, range).clamping(egui::SliderClamping::Edits)
}

/// 範囲のある数値欄（表示しただけでは値を変えない）
pub fn value<N: Numeric>(v: &mut N, range: RangeInclusive<N>) -> egui::DragValue<'_> {
    egui::DragValue::new(v).range(range).clamp_existing_to_range(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 刻みから外れた値・範囲の外の値を表示しても、値も changed() も変わらない
    #[test]
    fn showing_does_not_change_values() {
        let ctx = egui::Context::default();
        let (mut a, mut b, mut c, mut d) = (0.537f64, -60.0f64, 5000.0f64, 2.5f64);
        let mut changed = false;
        for _ in 0..3 {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                changed |= ui.add(slider(&mut a, -5.0..=5.0).step_by(0.05)).changed();
                changed |= ui.add(slider(&mut b, -40.0..=20.0).suffix(" dB")).changed();
                changed |= ui.add(value(&mut c, 1.0..=2000.0).speed(0.5)).changed();
                changed |= ui.add(slider(&mut d, 0.0..=10.0).integer()).changed();
            });
            out.drop_without_applying_deltas();
        }
        assert_eq!((a, b, c, d, changed), (0.537, -60.0, 5000.0, 2.5, false));
    }

    /// 編集の画面が egui の部品を直接使っていないこと（使うと、表示しただけで値が変わる）
    #[test]
    fn panels_use_these_widgets() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut bad = Vec::new();
        for f in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            if f.extension().is_none_or(|e| e != "rs") || f.file_name().is_some_and(|n| n == "edit_widgets.rs") {
                continue;
            }
            let s = std::fs::read_to_string(&f).unwrap();
            for (n, l) in s.lines().enumerate() {
                // 元の映像の切り抜きの下書きは、範囲が互いに決まるので表示のときに収める
                if l.contains("egui::Slider::new(") || (l.contains("egui::DragValue::new(") && l.contains(").range(") && !l.contains("// 下書き")) {
                    bad.push(format!("{}:{}", f.file_name().unwrap().to_string_lossy(), n + 1));
                }
            }
        }
        assert!(bad.is_empty(), "edit_widgets の slider / value を使ってください: {bad:?}");
    }
}

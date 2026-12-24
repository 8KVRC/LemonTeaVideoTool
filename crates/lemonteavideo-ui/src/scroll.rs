//! 滑らかにするスクロールを、アプリのどの窓でも無効にする (動画編集・高速編集・変換・起動時の選択画面で共通)。
//!
//! - egui のスクロールの動き (`Style::scroll_animation`。`scroll_to_*` で少しずつ動く) をなくし、すぐに動かす
//! - 段のあるホイールの 1 ノッチを egui が何フレームかに分けて少しずつ届けるのをやめ、回した分をその場で届ける
//!   (各ホイールの入力の前に「スクロール開始」を入れると、egui はトラックパッドと同じく即座に反映する)
//! - 無段階ホイール・タッチパッドのように、もともと細かく届く入力はそのまま細かく動かす
//!
//! egui のプラグイン ([`egui::Plugin`]) の入力の処理で直すので、メインの窓だけでなく別窓 (複数ビューポート) の
//! 入力にも同じように効く (eframe の `App::raw_input_hook` はメインの窓の入力にしか呼ばれない)。

use eframe::egui;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// [`install`] が返す設定。動画編集の環境設定「無段階ホイールの細かい回転に対応する」を渡す
#[derive(Clone, Default)]
pub struct WheelSetting(Arc<AtomicBool>);

impl WheelSetting {
    /// 細かい回転をそのまま細かく動かすか (オフなら 1 ノッチ分たまるまで動かさない)
    pub fn set_fine(&self, fine: bool) {
        self.0.store(fine, Ordering::Relaxed);
    }
}

struct NoSmoothScroll {
    fine: Arc<AtomicBool>,
    /// 窓ごとの、まだ届けていない 1 ノッチ未満の回転 (fine がオフのとき)
    acc: HashMap<egui::ViewportId, egui::Vec2>,
}

impl egui::Plugin for NoSmoothScroll {
    fn debug_name(&self) -> &'static str {
        "lemonteavideo-no-smooth-scroll"
    }

    fn setup(&mut self, ctx: &egui::Context) {
        no_scroll_animation(ctx);
    }

    fn input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // テーマの切り替えなどで Style を作り直しても戻らないように、毎回確かめる (違うときだけ直す)
        if ctx.global_style().scroll_animation != egui::style::ScrollAnimation::none() {
            no_scroll_animation(ctx);
        }
        let acc = self.acc.entry(input.viewport_id).or_default();
        filter_wheel(input, self.fine.load(Ordering::Relaxed), acc);
    }
}

fn no_scroll_animation(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| s.scroll_animation = egui::style::ScrollAnimation::none());
}

/// 滑らかにするスクロールを無効にする (起動時に 1 回呼ぶ)。細かい回転は既定で細かく動かす
pub fn install(ctx: &egui::Context) -> WheelSetting {
    let fine = Arc::new(AtomicBool::new(true));
    ctx.add_plugin(NoSmoothScroll { fine: fine.clone(), acc: HashMap::new() });
    WheelSetting(fine)
}

/// マウスホイールの入力を整える (egui が処理する前に呼ぶ)。
///
/// - 段のあるホイールの入力の前に「スクロール開始」を入れ、egui が何フレームかに分けずに、その場で反映するようにする
/// - 無段階ホイール (高解像度ホイールのマウス) の細かい回転は、そのまま細かく反映する。
///   `fine_wheel` がオフなら、1 ノッチ分たまるまで動かさない (ノッチ単位にそろえる)
/// - トラックパッドの入力 (始まりと終わりが届く) は、もともと分けずに届くので変えない
pub fn filter_wheel(raw: &mut egui::RawInput, fine_wheel: bool, acc: &mut egui::Vec2) {
    let mut out = Vec::with_capacity(raw.events.len());
    for ev in raw.events.drain(..) {
        match ev {
            egui::Event::MouseWheel { unit, delta, phase: egui::TouchPhase::Move, source, modifiers } if source != egui::MouseWheelSource::Trackpad => {
                // 1 ノッチ = 1 行
                let lines = match unit {
                    egui::MouseWheelUnit::Line => delta,
                    egui::MouseWheelUnit::Point => delta / 40.0,
                    egui::MouseWheelUnit::Page => delta * 10.0,
                };
                let lines = if fine_wheel {
                    lines
                } else {
                    *acc += lines;
                    let whole = egui::vec2(acc.x.trunc(), acc.y.trunc());
                    *acc -= whole;
                    whole
                };
                if lines == egui::Vec2::ZERO {
                    continue;
                }
                out.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::Vec2::ZERO, phase: egui::TouchPhase::Start, source, modifiers });
                out.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: lines, phase: egui::TouchPhase::Move, source, modifiers });
            }
            other => out.push(other),
        }
    }
    raw.events = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wheel(phase: egui::TouchPhase, delta: egui::Vec2) -> egui::Event {
        egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, phase, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE }
    }

    /// 1 ノッチの回転が、同じフレームの smooth_scroll_delta に全部届く (何フレームにも分けない)。どの窓でも
    #[test]
    fn one_notch_arrives_at_once_in_every_viewport() {
        let ctx = egui::Context::default();
        install(&ctx);
        for vp in [egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("float")] {
            let mut got = Vec::new();
            for frame in 0..4 {
                let mut raw = egui::RawInput { viewport_id: vp, time: Some(frame as f64 / 60.0), ..Default::default() };
                raw.viewports.insert(vp, Default::default());
                if frame == 0 {
                    raw.events.push(wheel(egui::TouchPhase::Move, egui::vec2(0.0, -1.0)));
                }
                let mut out = ctx.run_ui(raw, |ui| {
                    got.push(ui.input(|i| i.smooth_scroll_delta.y));
                });
                out.textures_delta.clear();
            }
            let line = ctx.options(|o| o.input_options.line_scroll_speed);
            assert!((got[0] + line).abs() < 1e-3, "{vp:?}: {got:?}");
            assert!(got[1..].iter().all(|d| *d == 0.0), "{vp:?}: {got:?}");
        }
        assert_eq!(ctx.global_style().scroll_animation, egui::style::ScrollAnimation::none());
    }

    #[test]
    fn coarse_wheel_waits_for_a_whole_notch() {
        let mut acc = egui::Vec2::ZERO;
        let mut raw = egui::RawInput::default();
        raw.events.push(wheel(egui::TouchPhase::Move, egui::vec2(0.0, 0.5)));
        filter_wheel(&mut raw, false, &mut acc);
        assert!(raw.events.is_empty());
        raw.events.push(wheel(egui::TouchPhase::Move, egui::vec2(0.0, 0.6)));
        filter_wheel(&mut raw, false, &mut acc);
        assert_eq!(raw.events.len(), 2);
        // 細かい回転はそのまま
        let mut raw = egui::RawInput::default();
        raw.events.push(wheel(egui::TouchPhase::Move, egui::vec2(0.0, 0.25)));
        filter_wheel(&mut raw, true, &mut acc);
        assert!(matches!(raw.events[1], egui::Event::MouseWheel { delta, .. } if delta.y == 0.25));
    }
}

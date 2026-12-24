//! 作業中に閉じるときの確認（`close_guard`）を、画面なしの egui で最初から最後まで通す

use eframe::egui::{self, Event, PointerButton, Pos2, RawInput, Shape, ViewportCommand, ViewportEvent, ViewportId};
use lemonteavideo_ui::close_guard::CloseGuard;

struct Sim {
    ctx: egui::Context,
    g: CloseGuard,
    stopped: bool,
    texts: Vec<(String, Pos2)>,
}

impl Sim {
    /// 1 フレーム。戻り値は窓への命令
    fn frame(&mut self, busy: bool, close: bool, events: Vec<Event>) -> Vec<ViewportCommand> {
        let mut input = RawInput { events, screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))), ..Default::default() };
        if close {
            input.viewports.entry(ViewportId::ROOT).or_default().events.push(ViewportEvent::Close);
        }
        let (g, stopped) = (&mut self.g, &mut self.stopped);
        let ctx = self.ctx.clone();
        let mut out = self.ctx.run_ui(input, |_| {
            g.logic(&ctx, busy);
            *stopped |= g.dialog(&ctx, "作業中です");
        });
        out.textures_delta.clear();
        self.texts.clear();
        fn walk(s: &Shape, v: &mut Vec<(String, Pos2)>) {
            match s {
                Shape::Text(t) => v.push((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
                Shape::Vec(l) => l.iter().for_each(|s| walk(s, v)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut self.texts));
        out.viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
    }

    fn click(&mut self, label: &str) {
        for _ in 0..3 {
            self.frame(true, false, vec![]);
        }
        let p = self.texts.iter().find(|t| t.0 == label).unwrap_or_else(|| panic!("{label} がない: {:?}", self.texts)).1;
        let b = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(true, false, vec![Event::PointerMoved(p)]);
        self.frame(true, false, vec![b(true)]);
        self.frame(true, false, vec![b(false)]);
    }
}

fn sim() -> Sim {
    Sim { ctx: egui::Context::default(), g: CloseGuard::default(), stopped: false, texts: vec![] }
}

fn has(c: &[ViewportCommand], x: ViewportCommand) -> bool {
    c.contains(&x)
}

#[test]
fn idle_closes_at_once() {
    let mut s = sim();
    assert!(!has(&s.frame(false, true, vec![]), ViewportCommand::CancelClose));
}

#[test]
fn stop_waits_for_the_cleanup() {
    let mut s = sim();
    assert!(has(&s.frame(true, true, vec![]), ViewportCommand::CancelClose));
    s.click("中止して終了");
    assert!(s.stopped && s.g.closing());
    // 片付くまでは、もう一度閉じようとしても閉じない
    let c = s.frame(true, true, vec![]);
    assert!(has(&c, ViewportCommand::CancelClose) && !has(&c, ViewportCommand::Close));
    // 片付いたら閉じる。その閉じる動きは止めない
    assert!(has(&s.frame(false, false, vec![]), ViewportCommand::Close));
    assert!(!has(&s.frame(false, true, vec![]), ViewportCommand::CancelClose));
}

#[test]
fn cancel_keeps_working() {
    let mut s = sim();
    s.frame(true, true, vec![]);
    s.click("キャンセル");
    assert!(!s.stopped && !s.g.closing());
    assert!(!has(&s.frame(true, false, vec![]), ViewportCommand::Close));
    // 次に閉じようとしたら、また聞く
    assert!(has(&s.frame(true, true, vec![]), ViewportCommand::CancelClose));
}

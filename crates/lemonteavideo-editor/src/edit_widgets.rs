//! プロジェクトの値につなぐスライダーと数値欄。
//!
//! egui の既定では、どちらも表示しただけで今の値を範囲に収め、スライダーは刻みにも丸めて書き戻す。
//! 今の値と比べて違えば編集とみなす画面では、表示しただけで値が変わり、キーフレームのある値なら再生位置にキーフレームが入ってしまう。
//! ここの部品は、利用者が動かした・入力したときだけ範囲と刻みを当てる。エディターの中ではこれを使い、
//! `egui::Slider::new` と範囲付きの `egui::DragValue::new` を直接使わない（試験 `panels_use_these_widgets`）。
//!
//! 標準が真ん中のつまみは、手ではぴったり合わせにくいので、溝をダブルクリックすると標準に戻る。間違えてダブルクリックしても
//! 保存した値を失わないように、次のことを守る:
//! - プロジェクトの値は `centered` を使う。1 回目のクリックで動いた分を先に取り消してから標準にするので、「元に戻す」1 回で、
//!   押す前とまったく同じに戻る（キーフレームも）。戻したことは画面の下に出す
//! - 数字の欄の上のダブルクリック・ほかのつまみとまたがったダブルクリックでは戻さない
//! - 「元に戻す」で戻せない値（変えるとすぐ保存する、出力や書き出しのあとのプラグインの値など）には付けない
//! - 標準が端のつまみ（音量・不透明度など、手で簡単に戻せるもの）にも付けない

use crate::state::Doc;
use eframe::egui::{self, emath::Numeric};
use std::cell::RefCell;
use std::ops::RangeInclusive;

/// つまみの溝を押した記録
#[derive(Clone)]
struct Press {
    view: egui::ViewportId,
    rail: egui::Rect,
    time: f64,
    /// 押す前の、履歴の段の数（`Editor::undo_mark`）と「保存していない」
    before: (u64, bool),
}

/// 次のフレームで標準に戻すつまみ
struct Pending {
    view: egui::ViewportId,
    id: egui::Id,
    name: String,
    frames: u8,
}

#[derive(Default)]
struct Knobs {
    /// このフレームの始めの、履歴の段の数と「保存していない」
    now: (u64, bool),
    /// 最後に溝を押した 2 回（古い順）
    presses: [Option<Press>; 2],
    /// ここまで取り消す（ダブルクリックの 1 回目を押す前）
    back: Option<(u64, bool)>,
    pending: Option<Pending>,
    /// 標準に戻した値の名前
    done: Option<String>,
}

thread_local! {
    static KNOBS: RefCell<Knobs> = RefCell::default();
}

/// フレームの始めに呼ぶ（つまみを押す前の、履歴の段の数を覚える）
pub fn begin(doc: Option<&Doc>) {
    KNOBS.with_borrow_mut(|k| k.now = doc.map_or((0, false), |d| (d.editor.undo_mark(), d.editor.dirty)));
}

/// フレームの終わりに呼ぶ。標準に戻した値があれば、その名前を返す
pub fn finish(doc: &mut Doc) -> Option<String> {
    let (back, done, now) = KNOBS.with_borrow_mut(|k| {
        // 次のフレームにそのつまみがなければ（画面が変わったなど）、戻すのをやめる
        k.pending.take_if(|p| {
            p.frames += 1;
            p.frames > 1
        });
        (k.back.take(), k.done.take(), k.now.0)
    });
    if let Some((mark, dirty)) = back
        && doc.editor.rollback_to(mark, dirty)
    {
        doc.sync();
    }
    let name = done?;
    // このあとの操作は、別の「元に戻す」にする
    doc.editor.end_merge();
    // 断られた（書き出し中など）ときは、戻していない
    (doc.editor.undo_mark() > now).then_some(name)
}

/// スライダー `r` の溝（数字の欄は含まない）
fn rail_of(ui: &egui::Ui, r: &egui::Response) -> egui::Rect {
    let mut rail = r.rect;
    rail.max.x = rail.max.x.min(rail.min.x + ui.spacing().slider_width);
    rail
}

/// `r` の `rail` の範囲のダブルクリックが、このフレームで終わったか。終わったら、1 回目を押す前の履歴の段の数など
fn second_click(ui: &egui::Ui, r: &egui::Response, rail: egui::Rect) -> Option<(u64, bool)> {
    if !r.enabled() || !r.contains_pointer() {
        return None;
    }
    let view = ui.ctx().viewport_id();
    let button = egui::PointerButton::Primary;
    let (time, down, done) = ui.input(|i| {
        let down = i.events.iter().filter(|e| matches!(e, egui::Event::PointerButton { pos, button: b, pressed: true, .. } if *b == button && rail.contains(*pos))).count();
        // 3 回目も数える（標準に戻したあとの 3 回目で、また押した所へ動かないように）
        (i.time, down, i.pointer.button_double_clicked(button) || i.pointer.button_triple_clicked(button))
    });
    KNOBS.with_borrow_mut(|k| {
        let here = |p: &Option<Press>| p.as_ref().filter(|p| p.view == view && p.rail.center().distance(rail.center()) < 4.0).map(|p| (p.time, p.before));
        // 同じフレームを描き直したときは、数え直さない
        if down > 0 && here(&k.presses[1]).is_none_or(|p| p.0 != time) {
            let p = Press { view, rail, time, before: k.now };
            for _ in 0..down.min(2) {
                k.presses = [k.presses[1].take(), Some(p.clone())];
            }
        }
        let (a, b) = (here(&k.presses[0])?, here(&k.presses[1])?);
        (done && b.0 - a.0 < 1.5).then_some(a.1)
    })
}

/// スライダー `r` の溝をダブルクリックしたか。プロジェクトに保存しない値（表示だけのもの）を標準に戻すとき用。
/// 足したあとに呼び、true なら値を戻す。egui のスライダーはドラッグしか受け取らないので、`r.double_clicked()` はいつも false になる
pub fn double_clicked(ui: &egui::Ui, r: &egui::Response) -> bool {
    second_click(ui, r, rail_of(ui, r)).is_some()
}

/// プロジェクトの値を動かす `r` の、`rail` の範囲をダブルクリックしたか。true のフレームで、値を標準にする。
/// 1 回目のクリックで動いた分を先に取り消す（`finish`）ので、true になるのは次のフレーム。`name` は知らせに出す名前
pub fn reset_turn(ui: &egui::Ui, r: &egui::Response, rail: egui::Rect, name: &str) -> bool {
    let view = ui.ctx().viewport_id();
    let before = second_click(ui, r, rail);
    KNOBS.with_borrow_mut(|k| {
        let turn = k.pending.take_if(|p| p.view == view && p.id == r.id && p.name == name).is_some();
        if turn {
            k.done = Some(name.to_string());
        }
        if before.is_some() {
            k.back = before;
            k.pending = Some(Pending { view, id: r.id, name: name.to_string(), frames: 0 });
            ui.ctx().request_repaint();
        }
        turn
    })
}

/// プロジェクトの値の、標準が真ん中のスライダー `r`（足したあとに呼ぶ）。溝をダブルクリックすると、値 `v` を `default` に戻す
/// （`reset_turn`）。`name` は知らせに出す名前
pub fn centered<N: Numeric>(ui: &egui::Ui, mut r: egui::Response, v: &mut N, default: N, name: &str) -> egui::Response {
    #[cfg(test)]
    tests::RAILS.with_borrow_mut(|m| m.insert(name.to_string(), r.rect));
    if reset_turn(ui, &r, rail_of(ui, &r), name) && *v != default {
        *v = default;
        r.mark_changed();
    }
    r
}

/// 溝をダブルクリックすると戻ることの説明
pub fn reset_tip() -> &'static str {
    tr!("つまみをダブルクリックすると標準に戻ります")
}

/// となりに「`next`」のボタンを置く一覧（`usual` は、ふつうの幅）。ボタンが欄の外に出ないように、長い名前は途中で切って見せる
pub fn combo_beside<R>(ui: &mut egui::Ui, next: &str, usual: f32, combo: egui::ComboBox, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let button = ui.painter().layout_no_wrap(next.into(), font, egui::Color32::WHITE).size().x + 2.0 * ui.spacing().button_padding.x;
    let room = (ui.available_width() - button - ui.spacing().item_spacing.x).max(60.0);
    // `ComboBox::width` は一番狭いときの幅で、名前を切るのは、置く所の幅
    ui.scope(|ui| {
        ui.set_max_width(room);
        combo.width(usual.min(room)).truncate().show_ui(ui, add)
    })
    .inner
}

/// スライダー（表示しただけでは値を変えない）
pub fn slider<N: Numeric>(v: &mut N, range: RangeInclusive<N>) -> egui::Slider<'_> {
    egui::Slider::new(v, range).clamping(egui::SliderClamping::Edits)
}

/// 範囲のある数値欄（表示しただけでは値を変えない）
pub fn value<N: Numeric>(v: &mut N, range: RangeInclusive<N>) -> egui::DragValue<'_> {
    egui::DragValue::new(v).range(range).clamp_existing_to_range(false)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lemonteavideo_core::command::Command;
    use lemonteavideo_core::keyframe::{Keyframe, Param};
    use lemonteavideo_core::{AudioInfo, Clip, ClipSource, ColorCorrection, MediaInfo, Pan, Rational, TrackKind, color::Window};
    use std::collections::HashMap;

    thread_local! {
        /// `centered` のつまみの場所（名前 → 数字の欄を含む範囲）
        pub(crate) static RAILS: RefCell<HashMap<String, egui::Rect>> = RefCell::default();
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    /// 名前が長くても、となりのボタンが欄の外に出ない（格子の中でも）
    #[test]
    fn a_long_name_leaves_room_for_the_button() {
        let ctx = egui::Context::default();
        let long = "とても長い名前".repeat(8);
        let mut got = Vec::new();
        for _ in 0..3 {
            got.clear();
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(260.0, 400.0));
            let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let right = ui.max_rect().right();
                let mut row = |ui: &mut egui::Ui, id: &str, name: &str| {
                    let r = combo_beside(ui, "開いて描く", 100.0, egui::ComboBox::from_id_salt(id).selected_text(name), |_| {}).response.rect;
                    got.push((r.width(), right - ui.button("開いて描く").rect.right()));
                };
                ui.horizontal(|ui| row(ui, "a", &long));
                egui::Grid::new("g").num_columns(2).show(ui, |ui| {
                    ui.label("登場");
                    ui.horizontal(|ui| row(ui, "b", &long));
                    ui.end_row();
                });
            });
            out.drop_without_applying_deltas();
        }
        assert!(got.len() == 2 && got.iter().all(|(w, rest)| *w >= 60.0 && (-0.5..24.0).contains(rest)), "{got:?}");
    }

    type Ui<'a> = &'a mut dyn FnMut(&mut egui::Ui, &mut Doc);

    /// メインの窓と同じ順で 1 フレームずつ描く
    pub(crate) struct Stage {
        ctx: egui::Context,
        now: f64,
    }

    impl Stage {
        pub(crate) fn new() -> Self {
            Stage { ctx: egui::Context::default(), now: 0.0 }
        }

        pub(crate) fn frame(&mut self, d: &mut Doc, events: Vec<egui::Event>, ui: Ui) -> Option<String> {
            self.now += 0.04;
            begin(Some(d));
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 3000.0));
            let out = self.ctx.run_ui(egui::RawInput { screen_rect: Some(screen), time: Some(self.now), events, ..Default::default() }, |u| ui(u, d));
            out.drop_without_applying_deltas();
            let name = finish(d);
            if self.ctx.input(|i| i.pointer.any_released()) {
                d.editor.end_merge();
            }
            name
        }

        /// `at` を `n` 回続けてクリックする。標準に戻した値の名前
        pub(crate) fn clicks(&mut self, d: &mut Doc, at: egui::Pos2, n: usize, ui: Ui) -> Option<String> {
            self.now += 2.0;
            let mut got = self.frame(d, vec![egui::Event::PointerMoved(at)], ui);
            for _ in 0..n {
                got = self.frame(d, vec![button(at, true)], ui).or(got);
                got = self.frame(d, vec![button(at, false)], ui).or(got);
            }
            self.frame(d, vec![], ui).or(got)
        }
    }

    /// つまみ `name` の溝の、左から `k` (0〜1) の所
    pub(crate) fn on_rail(name: &str, k: f32) -> egui::Pos2 {
        let r = RAILS.with_borrow(|m| *m.get(name).unwrap_or_else(|| panic!("{name} がない: {:?}", m.keys())));
        egui::pos2(r.left() + r.width().min(100.0) * k, r.center().y)
    }

    /// 色補正の値がどれも標準ではない、文字のクリップだけのプロジェクト
    fn graded() -> (Doc, String) {
        let mut d = Doc::new_empty_ext(true, true);
        let sid = d.seq_id.clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Video).unwrap().id.clone();
        let source = ClipSource::Text { text: "a".into(), style: Default::default() };
        let id = d.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        let mut c = ColorCorrection { exposure: 1.25, contrast: 20.0, pivot: 0.1, saturation: -30.0, temperature: 15.0, tint: -12.0, kelvin: 3200.0, kelvin_tint: 20.0, ..Default::default() };
        for (k, w) in [&mut c.wheels.lift, &mut c.wheels.gamma, &mut c.wheels.gain, &mut c.offset, &mut c.log.shadow, &mut c.log.midtone, &mut c.log.highlight].into_iter().enumerate() {
            (w.cb, w.cr, w.luma) = (5.0, -7.0, 30.0 + k as f64);
        }
        c.windows = vec![Window { x: 0.3, y: 0.7, rotation: 30.0, ..Default::default() }, Window { x: 0.2, y: 0.8, rotation: -40.0, ..Default::default() }];
        d.apply(Command::SetClipColor { timeline_id: sid, clip_id: id.clone(), color: Some(c) }).unwrap();
        d.selected = std::iter::once(id.clone()).collect();
        (d, id)
    }

    fn clip(d: &Doc, id: &str) -> Clip {
        let (t, c) = d.seq().find_clip(id).unwrap();
        d.seq().tracks[t].clips[c].clone()
    }

    /// `name` を戻すと `reset` の値だけが変わり、「元に戻す」1 回で、押す前とまったく同じになる
    fn check(st: &mut Stage, d: &mut Doc, id: &str, name: &str, reset: fn(&mut ColorCorrection), ui: Ui) {
        let (before, n) = (d.editor.project.clone(), d.editor.undo_len());
        let mut want = clip(d, id).color.unwrap();
        reset(&mut want);
        assert_eq!(st.clicks(d, on_rail(name, 0.8), 2, ui).as_deref(), Some(name));
        assert_eq!(clip(d, id).color.unwrap(), want, "{name}: ほかの値は変わらない");
        assert_eq!(d.editor.undo_len(), n + 1, "{name}: 1 段");
        // 3 回続けて押しても同じ（3 回目で、押した所へ動かない）
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before, "{name}: 完全に戻る");
        st.clicks(d, on_rail(name, 0.8), 3, ui);
        assert_eq!((clip(d, id).color.unwrap(), d.editor.undo_len()), (want, n + 1), "{name}: 3 回");
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before, "{name}: 3 回のあとも完全に戻る");
        d.sync();
    }

    /// インスペクターの基本補正と輪の明るさ
    #[test]
    fn inspector_colors_reset_in_one_undo() {
        let (mut d, id) = graded();
        let mut st = Stage::new();
        let mut ui = |u: &mut egui::Ui, d: &mut Doc| {
            let c = clip(d, &id);
            crate::color_ui::section(u, d, &c).unwrap();
        };
        st.frame(&mut d, vec![], &mut ui);
        st.frame(&mut d, vec![], &mut ui);
        let list: [(&str, fn(&mut ColorCorrection)); 8] = [
            ("露出", |c| c.exposure = 0.0),
            ("コントラスト", |c| c.contrast = 0.0),
            ("彩度", |c| c.saturation = 0.0),
            ("色温度", |c| c.temperature = 0.0),
            ("色かぶり", |c| c.tint = 0.0),
            ("リフトの明るさ", |c| c.wheels.lift.luma = 0.0),
            ("ガンマの明るさ", |c| c.wheels.gamma.luma = 0.0),
            ("ゲインの明るさ", |c| c.wheels.gain.luma = 0.0),
        ];
        for (name, reset) in list {
            check(&mut st, &mut d, &id, name, reset, &mut ui);
        }
        // 1 回のクリックは今まで通り、押した所へ動くだけ
        assert_eq!(st.clicks(&mut d, on_rail("露出", 0.8), 1, &mut ui), None);
        assert!(clip(&d, &id).color.unwrap().exposure > 1.5);
        // 数字の欄をダブルクリックしても戻らない（数字を打つため）
        let (before, r) = (clip(&d, &id), RAILS.with_borrow(|m| m["露出"]));
        assert_eq!(st.clicks(&mut d, egui::pos2(r.right() - 15.0, r.center().y), 2, &mut ui), None);
        assert_eq!(clip(&d, &id), before);
        // もう標準なら、「元に戻す」も「保存していない」も増えない
        let mut c = before.color.clone().unwrap();
        c.contrast = 0.0;
        d.apply(Command::SetClipColor { timeline_id: d.seq_id.clone(), clip_id: id.clone(), color: Some(c) }).unwrap();
        d.editor.dirty = false;
        let (before, n) = (d.editor.project.clone(), d.editor.undo_len());
        assert_eq!(st.clicks(&mut d, on_rail("コントラスト", 0.8), 2, &mut ui), None);
        assert_eq!((&d.editor.project, d.editor.undo_len(), d.editor.dirty), (&before, n, false));
    }

    /// カラーのパネル: 一次・ログ・ウィンドウ
    #[test]
    fn grade_panel_resets_in_one_undo() {
        use crate::grade_ui::{GradeUi, Tab};
        let (mut d, id) = graded();
        let mut st = Stage::new();
        let list: [(Tab, &[(&str, fn(&mut ColorCorrection))]); 3] = [
            (
                Tab::Primary,
                &[
                    ("露出", |c| c.exposure = 0.0),
                    ("コントラスト", |c| c.contrast = 0.0),
                    ("ピボット", |c| c.pivot = 0.0),
                    ("彩度", |c| c.saturation = 0.0),
                    ("色温度 (簡易)", |c| c.temperature = 0.0),
                    ("色かぶり (簡易)", |c| c.tint = 0.0),
                    ("白の補正", |c| c.kelvin = 6500.0),
                    ("照明の緑 ⇔ マゼンタ", |c| c.kelvin_tint = 0.0),
                    ("リフトの明るさ", |c| c.wheels.lift.luma = 0.0),
                    ("ガンマの明るさ", |c| c.wheels.gamma.luma = 0.0),
                    ("ゲインの明るさ", |c| c.wheels.gain.luma = 0.0),
                    ("オフセットの明るさ", |c| c.offset.luma = 0.0),
                ],
            ),
            (Tab::Log, &[("シャドウの明るさ", |c| c.log.shadow.luma = 0.0), ("ミッドトーンの明るさ", |c| c.log.midtone.luma = 0.0), ("ハイライトの明るさ", |c| c.log.highlight.luma = 0.0)]),
            // ウィンドウは 2 つあるので、場所を覚えているのは後ろの方。前の方は変わらない
            (Tab::Window, &[("中心 X", |c| c.windows[1].x = 0.5), ("中心 Y", |c| c.windows[1].y = 0.5), ("回転", |c| c.windows[1].rotation = 0.0)]),
        ];
        for (tab, rows) in list {
            let mut g = GradeUi::default();
            g.tab = tab;
            let mut msg = None;
            let mut ui = |u: &mut egui::Ui, d: &mut Doc| g.ui(u, d, &mut msg);
            st.frame(&mut d, vec![], &mut ui);
            st.frame(&mut d, vec![], &mut ui);
            for (name, reset) in rows {
                check(&mut st, &mut d, &id, name, *reset, &mut ui);
            }
            assert_eq!(msg, None);
        }
    }

    /// キーフレームのある値は、再生位置の 1 つだけが標準になる（再生中にダブルクリックしても、1 回目の時刻には残らない）。
    /// 2 回のクリックの間に入ったほかの操作（AI の編集など）は、取り消さない
    #[test]
    fn keyframes_and_other_edits_survive() {
        let (mut d, id) = graded();
        let (sid, p) = (d.seq_id.clone(), Param::Exposure);
        let keys = vec![Keyframe::new(Rational::ZERO, 1.0), Keyframe::new(Rational::integer(4), 2.0)];
        d.apply(Command::SetClipKeyframes { timeline_id: sid.clone(), clip_id: id.clone(), param: p, keyframes: keys }).unwrap();
        let mut st = Stage::new();
        let mut ui = |u: &mut egui::Ui, d: &mut Doc| {
            let c = clip(d, &id);
            crate::color_ui::section(u, d, &c).unwrap();
        };
        d.seek(1.0);
        st.frame(&mut d, vec![], &mut ui);
        st.frame(&mut d, vec![], &mut ui);
        let before = d.editor.project.clone();
        let at = on_rail("露出", 0.9);
        let keys = |d: &Doc| clip(d, &id).keyframes[&p].iter().map(|k| (k.time.as_f64(), k.value)).collect::<Vec<_>>();
        let mut twice = |d: &mut Doc, between: &mut dyn FnMut(&mut Doc)| {
            st.now += 2.0;
            st.frame(d, vec![egui::Event::PointerMoved(at)], &mut ui);
            st.frame(d, vec![button(at, true)], &mut ui);
            st.frame(d, vec![button(at, false)], &mut ui);
            between(d);
            st.frame(d, vec![button(at, true)], &mut ui);
            st.frame(d, vec![button(at, false)], &mut ui);
            st.frame(d, vec![], &mut ui)
        };
        assert_eq!(twice(&mut d, &mut |d| d.seek(2.0)).as_deref(), Some("露出"));
        assert_eq!(keys(&d), [(0.0, 1.0), (2.0, 0.0), (4.0, 2.0)]);
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before);
        d.sync();
        d.seek(1.0);
        let tracks = d.seq().tracks.len();
        let add = Command::AddTrack { timeline_id: sid.clone(), kind: TrackKind::Video, name: "AI".into() };
        assert_eq!(twice(&mut d, &mut |d| drop(d.apply(add.clone()).unwrap())).as_deref(), Some("露出"));
        assert_eq!((d.seq().tracks.len(), keys(&d)), (tracks + 1, vec![(0.0, 1.0), (1.0, 0.0), (4.0, 2.0)]));
    }

    /// 遅い PC で、2 回のクリックが 1 フレームに入っても戻る。上下に続く 2 つのつまみをまたいだときは戻らない
    #[test]
    fn slow_frames_and_neighbors() {
        let mut d = Doc::new_empty();
        let mut st = Stage::new();
        let v = RefCell::new([2.0f64, 2.0]);
        let hits = RefCell::new([0, 0]);
        let mut ui = |u: &mut egui::Ui, _: &mut Doc| {
            u.spacing_mut().item_spacing.y = 0.0;
            for k in 0..2 {
                let r = u.add(slider(&mut v.borrow_mut()[k], 0.25..=4.0).logarithmic(true).show_value(false));
                RAILS.with_borrow_mut(|m| m.insert(k.to_string(), r.rect));
                hits.borrow_mut()[k] += usize::from(double_clicked(u, &r));
            }
        };
        st.frame(&mut d, vec![], &mut ui);
        let at = on_rail("0", 0.8);
        st.frame(&mut d, vec![egui::Event::PointerMoved(at)], &mut ui);
        st.frame(&mut d, vec![button(at, true), button(at, false), button(at, true), button(at, false)], &mut ui);
        assert_eq!(*hits.borrow(), [1, 0]);
        st.now += 2.0;
        let edge = RAILS.with_borrow(|m| m["0"].bottom());
        for (y, pressed) in [(-1.0, true), (-1.0, false), (1.0, true), (1.0, false)] {
            let at = egui::pos2(at.x, edge + y);
            st.frame(&mut d, vec![egui::Event::PointerMoved(at), button(at, pressed)], &mut ui);
        }
        assert_eq!(*hits.borrow(), [1, 0]);
    }

    /// 音声の左右のパン
    #[test]
    fn pan_resets_in_one_undo() {
        let mut d = Doc::new_empty_ext(true, true);
        let sid = d.seq_id.clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(100), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "aac".into(), channels: 1, sample_rate: 48000, title: None }] };
        let m = d.apply(Command::AddMedia { path: "a.wav".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let tid = d.seq().tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().id.clone();
        let source = ClipSource::Media { media_id: m, stream_index: None };
        let id = d.apply(Command::AddClip { timeline_id: sid.clone(), track_id: tid, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        d.apply(Command::SetClipPan { timeline_id: sid, clip_ids: vec![id.clone()], pan: Some(Pan { x: -40.0, ..Default::default() }) }).unwrap();
        let mut st = Stage::new();
        let mut ui = |u: &mut egui::Ui, d: &mut Doc| {
            let (t, c) = d.seq().find_clip(&id).unwrap();
            let track = d.seq().tracks[t].clone();
            crate::pan_ui::section(u, d, &track.clips[c].clone(), &track).unwrap();
        };
        st.frame(&mut d, vec![], &mut ui);
        st.frame(&mut d, vec![], &mut ui);
        let (before, n) = (d.editor.project.clone(), d.editor.undo_len());
        let name = Param::PanX.label();
        assert_eq!(st.clicks(&mut d, on_rail(name, 0.2), 2, &mut ui).as_deref(), Some(name));
        assert_eq!((clip(&d, &id).pan.unwrap().x, d.editor.undo_len()), (0.0, n + 1));
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before);
        // 前後もある並び: 部屋の図。ダブルクリックで前の中央
        let mut settings = d.seq().settings.clone();
        settings.audio_layout = lemonteavideo_core::AudioLayout::Quad;
        d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
        st.frame(&mut d, vec![], &mut ui);
        let (before, n) = (d.editor.project.clone(), d.editor.undo_len());
        assert_eq!(st.clicks(&mut d, on_rail("room", 0.3), 2, &mut ui).as_deref(), Some("パン"));
        let p = clip(&d, &id).pan.unwrap();
        assert_eq!((p.x, p.y, d.editor.undo_len()), (0.0, 100.0, n + 1));
        assert!(d.editor.undo());
        assert_eq!(d.editor.project, before);
    }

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

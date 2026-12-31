//! オートメーションの段: トラックのすぐ下に、音量・左右・エフェクトやシンセのつまみの動きを、点と線で描く。

use crate::arrange::HEAD;
use crate::curve::{self, Act, Look, Mode, Range};
use crate::parts::{self, alpha, text_in};
use crate::view::{Cx, Hand};
use eframe::egui::{self, Color32, CursorIcon, Id, Rect, Sense, UiBuilder, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::model::{Fx, Lane, Source, Track, gain_at};
use lemonteavideo_song::{Op, Point, Song, TimeMap};
use lemonteavideo_plugin::live::{Rack, Unit};
use lemonteavideo_sound::fx;
use lemonteavideo_sound::plug;
use lemonteavideo_sound::synth;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::HashMap;

/// 1 段の高さ: はじめ・下限・上限
pub const TALL: (f32, f32, f32) = (48.0, 34.0, 260.0);

/// 画面の状態: トラックごとの、出している段（動かすものの名前）と、段の高さ（どの段も同じ）
pub struct Autos {
    open: HashMap<String, Vec<String>>,
    pub h: f32,
    /// 動かすものを探す文字
    find: String,
}

impl Default for Autos {
    fn default() -> Self {
        Autos { open: HashMap::new(), h: TALL.0, find: String::new() }
    }
}

/// 動かせるもの: 名前（保存する形）・画面の名前・範囲・今の決めた値
struct Knob {
    param: String,
    label: String,
    range: Range,
    now: f64,
    /// 外部のプラグインの値（文字は、プラグインに聞く）
    plug: Option<(Unit, u32)>,
}

impl Knob {
    fn text(&self, v: f64) -> String {
        // 動いている間も、前に聞いた文字が使えるように、細かい違いはまとめる
        let near = |v: f64| self.range.value((self.range.place(v) * 200.0).round() / 200.0);
        self.plug.as_ref().and_then(|(u, id)| u.text(*id, near(v))).unwrap_or_else(|| self.range.text(v))
    }
}

/// 外部のプラグインの値のうち、動かせるもの
fn plug_knob(u: &Unit, x: &lemonteavideo_plugin::ParamInfo, param: String) -> Option<Knob> {
    use lemonteavideo_plugin::ParamKind;
    if x.hidden || !x.animates || x.kind.is_text() {
        return None;
    }
    let id = x.key.parse().ok()?;
    let steps = match x.kind {
        ParamKind::Bool => 1,
        ParamKind::Choice => x.choices.len().saturating_sub(1).min(u16::MAX as usize) as u16,
        ParamKind::Int if x.max - x.min <= 1000.0 => (x.max - x.min) as u16,
        _ => 0,
    };
    Some(Knob { param, label: x.name.clone(), range: Range::Plug(x.min, x.max, steps), now: u.value(id).unwrap_or(x.default), plug: Some((u.clone(), id)) })
}

/// トラックで動かせるもの（まとまりごと）
fn knobs(song: &Song, t: &Track, rack: Option<&Rack>) -> Vec<(String, Vec<Knob>)> {
    let c = &t.channel;
    let knob = |param: String, label: String, range: Range, now: f64| Knob { param, label, range, now, plug: None };
    let mut v = vec![(String::new(), vec![knob("gain".into(), tr!("音量").into(), Range::Gain, c.gain_db), knob("pan".into(), tr!("左右").into(), Range::Pan, c.pan), knob("mute".into(), tr!("ミュート").into(), Range::Mute, c.mute as u8 as f64)])];
    for (i, s) in c.sends.iter().enumerate() {
        let to = song.track(&s.to).map_or("?", |b| b.name.as_str());
        v[0].1.push(knob(format!("send:{i}"), tf!("{} へ送る量", to), Range::Gain, s.gain_db));
    }
    if let Source::Synth { preset, values } = &t.source {
        let pre = synth::preset(preset);
        let list = synth::params(preset).iter().enumerate().map(|(i, p)| knob(format!("source:{i}"), lemonteavideo_i18n::tr(p.label).into(), Range::Knob(*p), values.get(p.key).copied().or_else(|| pre?.value(p.key)).unwrap_or(p.default)));
        v.push((tr!("音色のつまみ").into(), list.collect()));
    }
    if let Source::Plugin { plugin } = &t.source
        && let Some(u) = rack.and_then(|r| r.unit(&plug::key(&t.id, None), &plugin.id))
    {
        v.push((plugin.name.clone(), u.info().params.iter().filter_map(|x| plug_knob(&u, x, format!("source:{}", x.key))).collect()));
    }
    for i in &c.inserts {
        match &i.fx {
            Fx::Builtin { kind, values } => {
                if let Some(k) = fx::kind(kind) {
                    v.push((lemonteavideo_i18n::tr(k.label).into(), k.params.iter().map(|p| knob(format!("fx:{}:{}", i.id, p.key), lemonteavideo_i18n::tr(p.label).into(), Range::Knob(*p), values.get(p.key).copied().unwrap_or(p.default))).collect()));
                }
            }
            Fx::Plugin(p) => {
                if let Some(u) = rack.and_then(|r| r.unit(&plug::key(&t.id, Some(i.id)), &p.id)) {
                    v.push((p.name.clone(), u.info().params.iter().filter_map(|x| plug_knob(&u, x, format!("fx:{}:{}", i.id, x.key))).collect()));
                }
            }
        }
    }
    v
}

fn find(song: &Song, t: &Track, param: &str, rack: Option<&Rack>) -> Option<(String, Knob)> {
    // プラグインの値は多いので（数千のものもある）、その 1 つだけを見る
    let of = |plugin: &plug::PluginEffect, insert: Option<u32>, key: &str| -> Option<(String, Knob)> {
        let u = rack?.unit(&plug::key(&t.id, insert), &plugin.id)?;
        let x = u.info().params.iter().find(|x| x.key == key)?;
        Some((plugin.name.clone(), plug_knob(&u, x, param.into())?))
    };
    match param.split(':').collect::<Vec<_>>()[..] {
        ["source", key] if let Source::Plugin { plugin } = &t.source => return of(plugin, None, key),
        ["fx", id, key] => {
            let i = t.channel.inserts.iter().find(|i| id.parse() == Ok(i.id))?;
            if let Fx::Plugin(p) = &i.fx {
                return of(p, Some(i.id), key);
            }
        }
        _ => {}
    }
    knobs(song, t, None).into_iter().find_map(|(g, v)| v.into_iter().find(|k| k.param == param).map(|k| (g, k)))
}

/// オートメーションで動いている間の、今の音量（動いていなければ None）
pub fn gain(t: &Track, now: f64) -> Option<f64> {
    gain_at(&t.lanes.iter().find(|l| l.on && l.param == "gain" && !l.points.is_empty())?.points, now)
}

impl Autos {
    /// 出している段
    pub fn of(&self, track: &str) -> &[String] {
        self.open.get(track).map_or(&[], |v| v)
    }

    pub fn tall(&self, track: &str) -> f32 {
        self.of(track).len() as f32 * self.h
    }

    /// 段を出す・しまう。出すのは、点のあるもの（なければ音量）
    pub fn toggle(&mut self, t: &Track) {
        if self.open.remove(&t.id).is_none() {
            let mut v: Vec<String> = t.lanes.iter().filter(|l| !l.points.is_empty()).map(|l| l.param.clone()).collect();
            if v.is_empty() {
                v.push("gain".into());
            }
            self.open.insert(t.id.clone(), v);
        }
    }
}

/// トラックの見出しの「A」: 段を出す・しまう。点があれば色が付く
pub fn button(ui: &mut egui::Ui, cx: &mut Cx, t: &Track) {
    let used = t.lanes.iter().any(|l| l.on && !l.points.is_empty());
    let open = !cx.view.autos.of(&t.id).is_empty();
    let col = if used { Color32::from_rgb(120, 210, 150) } else { Color32::from_gray(150) };
    if parts::toggle(ui, "A", open || used, col, tr!("オートメーション: 音量やエフェクトの動きを描く段を出す・しまう")).clicked() {
        cx.view.autos.toggle(t);
    }
}

/// 1 段の見出し: 動かすもの・今の値・オンとオフ・しまう
#[allow(clippy::too_many_arguments)]
pub fn head(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, t: &Track, k: usize, r: Rect, area: Rect, col: Color32) {
    let Some(param) = cx.view.autos.of(&t.id).get(k).cloned() else { return };
    let pal = Pal::of(ui);
    let p = ui.painter_at(area);
    p.rect_filled(r.with_max_y(r.bottom() - 1.0), 0.0, pal.gray(38));
    p.rect_filled(Rect::from_min_size(r.min, vec2(5.0, r.height() - 1.0)), 0.0, alpha(col, 110));
    let lane = t.lanes.iter().find(|l| l.param == param);
    let found = find(song, t, &param, cx.player.bank().rack());
    let now = cx.now();
    let mut c = ui.new_child(UiBuilder::new().id_salt(("auto-head", &t.id, k)).max_rect(Rect::from_min_size(r.min + vec2(14.0, 4.0), vec2(HEAD - 20.0, 20.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.set_clip_rect(area);
    let label = found.as_ref().map_or_else(|| tr!("(なくなったもの)").to_string(), |(g, k)| if g.is_empty() { k.label.clone() } else { format!("{} ({g})", k.label) });
    let mut to = None;
    // 長い名前でも、右のボタンを押し出さないように
    let full = label.clone();
    c.allocate_ui(vec2(156.0, 20.0), |ui| {
        ui.set_max_width(156.0);
        // 値の多いプラグインがあるときは、名前で探せるように
        let many = plug::all(song).iter().any(|p| p.0.track == t.id);
        let close = if many { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
        egui::ComboBox::from_id_salt(("auto-param", &t.id, k)).width(150.0).height(420.0).close_behavior(close).selected_text(label).truncate().show_ui(ui, |ui| {
            if many {
                ui.add(egui::TextEdit::singleline(&mut cx.view.autos.find).hint_text(tr!("名前で探す")).desired_width(200.0));
            }
            let words = cx.view.autos.find.to_lowercase();
            for (g, mut v) in knobs(song, t, cx.player.bank().rack()) {
                if many && !words.is_empty() && !g.to_lowercase().contains(&words) {
                    v.retain(|x| x.label.to_lowercase().contains(&words));
                    if v.is_empty() {
                        continue;
                    }
                }
                if !g.is_empty() {
                    ui.label(egui::RichText::new(g).small().weak());
                }
                for x in v {
                    let on = t.lanes.iter().any(|l| l.param == x.param && !l.points.is_empty());
                    if ui.selectable_label(x.param == param, if on { format!("{} *", x.label) } else { x.label.clone() }).clicked() {
                        to = Some(x.param);
                        ui.close();
                    }
                }
            }
        })
        .response
        .on_hover_text(full);
    });
    let list = cx.view.autos.open.entry(t.id.clone()).or_default();
    if let Some(x) = to {
        list[k] = x;
    }
    if icons::button_narrow(&mut c, Icon::Plus, false, tr!("段を足す")).clicked() {
        // まだ出していないもの: 点のあるものを先に
        let used = t.lanes.iter().filter(|l| !l.points.is_empty()).map(|l| l.param.clone());
        let next = used.chain(knobs(song, t, None).into_iter().flat_map(|g| g.1).map(|k| k.param)).find(|x| !list.contains(x));
        list.extend(next);
    }
    if icons::button_narrow(&mut c, Icon::Close, false, tr!("この段をしまう (動きは消えません)")).clicked() {
        list.remove(k);
        if list.is_empty() {
            cx.view.autos.open.remove(&t.id);
        }
    }
    // 下の行: 今の値と、オンとオフ
    if let Some((_, x)) = &found {
        let v = lane.filter(|l| l.on).and_then(|l| x.range.at(&l.points, now)).unwrap_or(x.now);
        text_in(&p, Rect::from_min_size(r.min + vec2(18.0, 26.0), vec2(130.0, 16.0)), &x.text(v), 11.0, pal.text_weak());
    }
    // 下の端を引いて、段の高さを変える（細かく描けるように）
    let edge = Rect::from_min_max(pos2(r.left(), r.bottom() - 4.0), r.max).intersect(area);
    let s = ui.interact(edge, Id::unique(("auto-tall", &t.id, k)), Sense::drag()).on_hover_cursor(CursorIcon::ResizeVertical);
    if s.dragged() {
        // この段までに並んでいる段（上のトラックのものも）の数だけ、1 画素で動く分を小さく（つかんだ端が、指に付いてくるように）
        let above: usize = song.tracks.iter().take_while(|x| x.id != t.id).map(|x| cx.view.autos.of(&x.id).len()).sum();
        cx.view.autos.h = (cx.view.autos.h + s.drag_delta().y / (above + k + 1) as f32).clamp(TALL.1, TALL.2);
    }
    if let Some(l) = lane.filter(|l| !l.points.is_empty()) {
        let b = Rect::from_min_size(pos2(r.right() - 48.0, r.top() + 26.0), vec2(40.0, 16.0));
        let s = ui.interact(b.intersect(area), Id::unique(("auto-on", &t.id, k)), Sense::click()).on_hover_text(tr!("この動きを使う。オフにすると、つまみで決めた値のまま"));
        parts::paint_toggle(ui, b.intersect(area), if l.on { tr!("オン") } else { tr!("オフ") }, l.on, Color32::from_rgb(120, 210, 150), &s);
        if s.clicked() {
            cx.doc.apply(Op::SetLane { track: t.id.clone(), param, points: l.points.clone(), on: !l.on });
        }
    }
}

/// 1 段の中身: 線と点を描いて、押す・動かす・なぞる・消すを受ける
#[allow(clippy::too_many_arguments)]
pub fn lane(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, t: &Track, k: usize, r: Rect, body: Rect, col: Color32) {
    let Some(param) = cx.view.autos.of(&t.id).get(k).cloned() else { return };
    let Some((_, x)) = find(song, t, &param, cx.player.bank().rack()) else { return };
    let old: Option<&Lane> = t.lanes.iter().find(|l| l.param == param);
    // ふつうの値（音量なら 0 dB、左右なら真ん中）の線
    let zero = match x.range { Range::Gain | Range::Pan => Some(0.0), Range::Knob(p) if p.lo < 0.0 && p.hi > 0.0 => Some(0.0), _ => None };
    let look = Look {
        id: Id::unique(("auto", &t.id, &param)),
        r,
        body,
        pad: (6.0, 5.0),
        span: cx.view.span,
        map,
        from: 0,
        end: None,
        points: old.map_or(&[], |l| &l.points),
        idle: x.now,
        on: old.is_none_or(|l| l.on),
        ink: col,
        zero,
        root: None,
        mode: if cx.view.hand == Hand::Draw { Mode::Draw } else { Mode::Points },
        snap: cx.view.snap,
    };
    let mut smooth = cx.view.smooth;
    let acts = curve::edit(ui, &mut cx.view.grab, &mut smooth, &look, &x.range);
    cx.view.set_smooth(smooth);
    let set = |points: Vec<Point>| Op::SetLane { track: t.id.clone(), param: param.clone(), points, on: true };
    for a in acts {
        match a {
            Act::Press => {
                cx.doc.track = Some(t.id.clone());
                // Delete などが、前に選んだクリップに効かないように
                cx.doc.clips.clear();
            }
            Act::Live(p) => drop(cx.doc.live("lane", vec![set(p)])),
            Act::Set(p) => drop(cx.doc.apply(set(p))),
            Act::End => cx.doc.end_live(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use crate::view::Snap;
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2};
    use lemonteavideo_song::edit::MIN_DB;
    use lemonteavideo_song::model::TrackKind;
    use lemonteavideo_song::TICKS;

    struct Screen {
        ctx: egui::Context,
        cx: Cx,
        body: Rect,
        time: f64,
    }

    impl Screen {
        /// 音声のトラックが 1 つある曲で、オートメーションの段を出した画面
        fn new() -> Screen {
            let mut doc = Doc::new(Song::default(), None);
            doc.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap();
            let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
            let mut cx = Cx::new(doc, player);
            cx.view.fit = false;
            cx.view.snap = Snap::Len(TICKS);
            let t = cx.doc.song().tracks[0].clone();
            cx.view.autos.toggle(&t);
            let mut s = Screen { ctx: egui::Context::default(), cx, body: Rect::NOTHING, time: 0.0 };
            s.frame(vec![], Modifiers::NONE);
            s.frame(vec![], Modifiers::NONE);
            s
        }

        fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) {
            let events = [vec![Event::ModifiersChanged(modifiers)], events].concat();
            self.time += 0.02;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 500.0))), time: Some(self.time), events, focused: true, ..Default::default() };
            let (cx, body) = (&mut self.cx, &mut self.body);
            self.ctx.run_ui(input, |ui| *body = crate::arrange::show(ui, cx)).textures_delta.clear();
        }

        /// 段の中の、時刻 `t`（拍）・縦の位置 `v`（0〜1）
        fn at(&self, t: f64, v: f64) -> Pos2 {
            let top = self.body.top() + crate::arrange::HEIGHT.0;
            pos2(self.body.left() + self.cx.view.span.x(t * TICKS as f64), top + 5.0 + (1.0 - v) as f32 * (TALL.0 - 11.0))
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }], Modifiers::NONE);
        }

        fn drag(&mut self, a: Pos2, b: Pos2, modifiers: Modifiers) {
            self.frame(vec![Event::PointerMoved(a)], Modifiers::NONE);
            self.button(a, true);
            self.frame(vec![Event::PointerMoved(b)], modifiers);
            self.frame(vec![], modifiers);
            self.button(b, false);
            self.frame(vec![], Modifiers::NONE);
            // ダブルクリックにならないように、間をあける
            self.time += 1.0;
        }

        /// `way` をなぞる（1 回の更新に、動きが 3 つずつ届く）。`pen` なら、ペンの知らせも一緒に
        fn trace(&mut self, way: &[Pos2], pen: bool, modifiers: Modifiers) {
            let touch = |pos: Pos2, phase| pen.then_some(Event::Touch { device_id: egui::TouchDeviceId(3), id: egui::TouchId(1), phase, pos, force: Some(0.5) });
            let press = |pos: Pos2, pressed: bool| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
            self.frame(vec![Event::PointerMoved(way[0])], modifiers);
            self.frame(touch(way[0], egui::TouchPhase::Start).into_iter().chain([press(way[0], true)]).collect(), modifiers);
            for w in way[1..].chunks(3) {
                self.frame(w.iter().flat_map(|p| touch(*p, egui::TouchPhase::Move).into_iter().chain([Event::PointerMoved(*p)])).collect(), modifiers);
            }
            let end = way[way.len() - 1];
            self.frame(touch(end, egui::TouchPhase::End).into_iter().chain([press(end, false)]).collect(), modifiers);
            self.frame(vec![], Modifiers::NONE);
            self.time += 1.0;
        }

        fn points(&self, param: &str) -> Vec<(f64, f64)> {
            self.cx.doc.song().tracks[0].lanes.iter().filter(|l| l.param == param).flat_map(|l| &l.points).map(|p| (p.at as f64 / TICKS as f64, p.value)).collect()
        }
    }

    #[test]
    fn points_are_added_moved_and_removed() {
        let mut s = Screen::new();
        let zero = parts::db_place(0.0);
        // 押すと、合わせる間隔の所に点ができる。0 dB の近くは、ぴったり 0
        s.drag(s.at(4.1, zero + 0.005), s.at(4.1, zero + 0.005), Modifiers::NONE);
        assert_eq!(s.points("gain"), [(4.0, 0.0)]);
        s.drag(s.at(8.0, 0.3), s.at(8.0, 0.3), Modifiers::NONE);
        assert_eq!(s.points("gain").len(), 2);
        assert!((s.points("gain")[1].1 - parts::place_db(0.3)).abs() < 1.0, "{:?}", s.points("gain"));
        // つかんで動かす。1 回の取り消しで戻る
        s.drag(s.at(4.0, zero), s.at(6.0, 0.5), Modifiers::NONE);
        assert!(s.points("gain")[0].0 == 6.0 && (s.points("gain")[0].1 - parts::place_db(0.5)).abs() < 1.0, "{:?}", s.points("gain"));
        assert!(s.cx.doc.undo(false).is_some());
        assert_eq!(s.points("gain")[0], (4.0, 0.0));
        // Shift で、時刻はそのまま
        s.drag(s.at(4.0, zero), s.at(4.4, 0.4), Modifiers::SHIFT);
        assert!(s.points("gain")[0].0 == 4.0 && s.points("gain")[0].1 < -5.0, "{:?}", s.points("gain"));
        // 押しただけでは、動かない
        let before = s.points("gain");
        let p = s.at(8.0, parts::db_place(before[1].1));
        s.drag(p, p, Modifiers::NONE);
        assert_eq!(s.points("gain"), before);
        // ダブルクリックで消える
        for _ in 0..2 {
            s.button(p, true);
            s.button(p, false);
        }
        s.frame(vec![], Modifiers::NONE);
        assert_eq!(s.points("gain").len(), 1);
        assert_eq!(s.points("gain")[0].0, 4.0);
    }

    /// 描く道具では（ペンなら、選ぶ道具でも）、なぞった形の曲線になる
    #[test]
    fn a_curve_is_traced_with_the_draw_tool_or_a_pen() {
        for pen in [false, true] {
            let mut s = Screen::new();
            s.cx.view.smooth = 0.0;
            s.cx.view.hand = if pen { Hand::Select } else { Hand::Draw };
            let wave = |i: usize| 0.45 + 0.3 * (i as f64 / 60.0 * std::f64::consts::TAU).sin();
            let way: Vec<Pos2> = (0..=60).map(|i| s.at(4.0 + i as f64 * 0.2, wave(i))).collect();
            s.trace(&way, pen, Modifiers::NONE);
            let v = s.points("gain");
            assert!((6..40).contains(&v.len()) && (v[0].0 - 4.0).abs() < 0.05 && (v[v.len() - 1].0 - 16.0).abs() < 0.05, "ペン {pen}: {v:?}");
            let lane = s.cx.doc.song().tracks[0].lanes[0].points.clone();
            for i in (0..=60).step_by(5) {
                let place = parts::db_place(gain_at(&lane, (4.0 + i as f64 * 0.2) * TICKS as f64).unwrap());
                assert!((place - wave(i)).abs() < 0.05, "ペン {pen} {i}: {place} と {}", wave(i));
            }
            // 1 回の取り消しで、全部戻る
            assert!(s.cx.doc.undo(false).is_some());
            assert!(s.points("gain").is_empty());
            // Shift は、まっすぐな線
            s.trace(&way, pen, Modifiers::SHIFT);
            assert_eq!(s.points("gain").len(), 2, "ペン {pen}: {:?}", s.points("gain"));
            // 押すだけなら、合わせた所に点が 1 つ
            s.trace(&[s.at(18.1, 0.2)], pen, Modifiers::NONE);
            assert_eq!(s.points("gain").len(), 3);
            assert_eq!(s.points("gain")[2].0, 18.0);
        }
        // 選ぶ道具のペンでも、点の上から始めれば、その点を動かす
        let mut s = Screen::new();
        s.drag(s.at(4.0, 0.5), s.at(4.0, 0.5), Modifiers::NONE);
        s.trace(&[s.at(4.0, 0.5), s.at(6.0, 0.3), s.at(8.0, 0.2)], true, Modifiers::NONE);
        assert_eq!(s.points("gain").len(), 1, "{:?}", s.points("gain"));
        assert_eq!(s.points("gain")[0].0, 8.0);
    }

    /// どの値も、画面の位置と行き来できて、文字になる
    #[test]
    fn every_knob_has_a_place_and_a_text() {
        let mut t = Track { source: Source::Synth { preset: synth::PRESETS[0].id.into(), values: Default::default() }, ..Default::default() };
        t.channel.inserts = fx::KINDS.iter().enumerate().map(|(i, k)| lemonteavideo_song::model::Insert { id: i as u32 + 1, on: true, ara: false, fx: Fx::Builtin { kind: k.id.into(), values: Default::default() } }).collect();
        let list = knobs(&Song::default(), &t, None);
        assert_eq!(list.len(), 2 + fx::KINDS.len());
        for k in list.iter().flat_map(|g| &g.1) {
            let p = k.range.place(k.now);
            assert!((0.0..=1.0).contains(&p), "{}", k.param);
            let v = k.range.value(p);
            assert!((k.range.place(v) - p).abs() < 0.03, "{} {} {v}", k.param, k.now);
            assert!(!k.range.text(v).is_empty() && !k.label.is_empty(), "{}", k.param);
        }
        assert_eq!((Range::Mute.value(0.9), Range::Mute.value(0.1)), (0.0, 1.0));
        assert_eq!((Range::Pan.parse("左 30"), Range::Pan.parse("右 12"), Range::Pan.parse("-5"), Range::Gain.parse("-∞")), (Some(-30.0), Some(12.0), Some(-5.0), Some(MIN_DB)));
        assert_eq!((Range::Knob(fx::KINDS[0].params[1]).parse("1200 Hz"), Range::Knob(fx::KINDS[0].params[1]).parse("x")), (Some(1200.0), None));
    }
}

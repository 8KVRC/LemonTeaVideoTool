//! オートメーションの段: トラックのすぐ下に、音量・左右・エフェクトやシンセのつまみの動きを、点と線で描く。

use crate::arrange::HEAD;
use crate::parts::{self, alpha, text_in};
use crate::view::{Cx, snap};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Pos2, Rect, Sense, Shape as Paint, Stroke, UiBuilder, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::edit::MIN_DB;
use lemonteavideo_song::model::{Fx, Lane, Shape, Source, Track, gain_at, value_at};
use lemonteavideo_song::{Op, Point, Song, Tick, TimeMap};
use lemonteavideo_plugin::live::{Rack, Unit};
use lemonteavideo_sound::fx::{self, Param, Scale};
use lemonteavideo_sound::plug;
use lemonteavideo_sound::synth;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::HashMap;

/// 1 段の高さ
pub const TALL: f32 = 48.0;
/// 点をつかめる距離
const NEAR: f32 = 8.0;

/// 画面の状態: トラックごとの、出している段（動かすものの名前）と、ドラッグ
#[derive(Default)]
pub struct Autos {
    open: HashMap<String, Vec<String>>,
    drag: Option<Drag>,
    /// 動かすものを探す文字
    find: String,
}

/// 点のドラッグ: トラック・動かすもの・始めたときの点（動かす点は除く）・動かす点・つかんだ所とのずれ・動いたか
struct Drag {
    track: String,
    param: String,
    rest: Vec<Point>,
    point: Point,
    start: Pos2,
    off: (f64, f32),
    moved: bool,
}

/// 動かせるものの、値の範囲と見せ方
#[derive(Clone, Copy)]
enum Range {
    Gain,
    Pan,
    Mute,
    Knob(Param),
    /// 外部のプラグインの値（下・上・段の数。なめらかなら 0）
    Plug(f64, f64, u16),
}

impl Range {
    /// 値 → 縦の位置（0〜1）と、その逆
    fn place(&self, v: f64) -> f64 {
        match self {
            Range::Gain => parts::db_place(v),
            Range::Pan => (v + 100.0) / 200.0,
            Range::Mute => 1.0 - v,
            Range::Knob(p) => parts::to_place(p, v),
            Range::Plug(lo, hi, _) => (v - lo) / (hi - lo).max(1e-12),
        }
        .clamp(0.0, 1.0)
    }

    fn value(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Range::Gain => {
                // 0 dB の近くは、ぴったり 0 に
                if (t - parts::db_place(0.0)).abs() < 0.02 { 0.0 } else { (parts::place_db(t) * 10.0).round() / 10.0 }
            }
            Range::Pan => {
                let v = (t * 200.0 - 100.0).round();
                if v.abs() < 4.0 { 0.0 } else { v }
            }
            Range::Mute => (t < 0.5) as u8 as f64,
            Range::Knob(p) => {
                let v = parts::from_place(p, t);
                if self.stepped() { v.round() } else { v }
            }
            Range::Plug(lo, hi, n) => lo + (hi - lo) * if *n > 0 { (t * *n as f64).round() / *n as f64 } else { t },
        }
    }

    /// 段になっているもの（間をつながない）
    fn stepped(&self) -> bool {
        match self {
            Range::Mute => true,
            Range::Knob(p) => matches!(p.scale, Scale::Choice(_) | Scale::Switch | Scale::Whole),
            Range::Plug(_, _, n) => *n > 0,
            _ => false,
        }
    }

    fn text(&self, v: f64) -> String {
        match self {
            Range::Gain if v <= MIN_DB => "-∞ dB".into(),
            Range::Gain => format!("{v:+.1} dB"),
            Range::Pan => crate::mixer::pan_text(v),
            Range::Mute => if v >= 0.5 { tr!("ミュート") } else { tr!("鳴らす") }.into(),
            Range::Plug(..) => crate::plugs::short(v),
            Range::Knob(p) => match p.scale {
                Scale::Choice(l) => l.get(v.round().max(0.0) as usize).map_or(String::new(), |t| lemonteavideo_i18n::tr(t).to_string()),
                Scale::Switch => if v >= 0.5 { tr!("オン") } else { tr!("オフ") }.into(),
                Scale::Whole => format!("{v:.0} {}", lemonteavideo_i18n::tr(p.unit)).trim_end().into(),
                _ => format!("{v:.*} {}", if v.abs() >= 100.0 { 0 } else if v.abs() >= 10.0 { 1 } else { 2 }, lemonteavideo_i18n::tr(p.unit)).trim_end().into(),
            },
        }
    }

    /// 打った文字 → 値（「-6 dB」「左 30」「1200 Hz」など）
    fn parse(&self, s: &str) -> Option<f64> {
        if let Range::Gain = self {
            return parts::parse_db(s);
        }
        let back = matches!(self, Range::Pan) && s.contains(['左', 'L', 'l', '왼']);
        let n: String = s.replace('−', "-").chars().skip_while(|c| !c.is_ascii_digit() && *c != '-' && *c != '.').take_while(|c| c.is_ascii_digit() || *c == '-' || *c == '.').collect();
        n.parse::<f64>().ok().map(|v| if back { -v.abs() } else { v })
    }

    /// 打って決められる範囲と、1 画素動かしたときの幅
    fn limits(&self) -> (f64, f64, f64) {
        match self {
            Range::Gain => (MIN_DB, 24.0, 0.1),
            Range::Pan => (-100.0, 100.0, 1.0),
            Range::Mute => (0.0, 1.0, 0.1),
            Range::Knob(p) => (p.lo, p.hi, if self.stepped() { 0.1 } else { (p.hi - p.lo) / 500.0 }),
            Range::Plug(lo, hi, _) => (*lo, *hi, (hi - lo) / 500.0),
        }
    }

    /// 点の並びの、`t` での値
    fn at(&self, points: &[Point], t: f64) -> Option<f64> {
        match self {
            Range::Gain => gain_at(points, t),
            Range::Knob(p) => p.at(points, t),
            _ => value_at(points, t),
        }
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
        self.of(track).len() as f32 * TALL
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

    pub fn dragging(&self) -> bool {
        self.drag.is_some()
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
    if let Some(l) = lane.filter(|l| !l.points.is_empty()) {
        let b = Rect::from_min_size(pos2(r.right() - 48.0, r.top() + 26.0), vec2(40.0, 16.0));
        let s = ui.interact(b.intersect(area), Id::unique(("auto-on", &t.id, k)), Sense::click()).on_hover_text(tr!("この動きを使う。オフにすると、つまみで決めた値のまま"));
        parts::paint_toggle(ui, b.intersect(area), if l.on { tr!("オン") } else { tr!("オフ") }, l.on, Color32::from_rgb(120, 210, 150), &s);
        if s.clicked() {
            cx.doc.apply(Op::SetLane { track: t.id.clone(), param, points: l.points.clone(), on: !l.on });
        }
    }
}

/// 1 段の中身: 線と点を描いて、押す・動かす・消すを受ける
#[allow(clippy::too_many_arguments)]
pub fn lane(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, t: &Track, k: usize, r: Rect, body: Rect, col: Color32) {
    let Some(param) = cx.view.autos.of(&t.id).get(k).cloned() else { return };
    let Some((_, x)) = find(song, t, &param, cx.player.bank().rack()) else { return };
    let pal = Pal::of(ui);
    let q = ui.painter_at(r.intersect(body));
    let span = cx.view.span;
    let old: Option<&Lane> = t.lanes.iter().find(|l| l.param == param);
    let points: &[Point] = old.map_or(&[], |l| &l.points);
    let on = old.is_none_or(|l| l.on);
    let (top, h) = (r.top() + 5.0, r.height() - 11.0);
    let y = |v: f64| top + (1.0 - x.range.place(v)) as f32 * h;
    let at_y = |y: f32| x.range.value((1.0 - (y - top) / h) as f64);
    let px = |at: Tick| body.left() + span.x(at as f64);
    // ふつうの値（音量なら 0 dB、左右なら真ん中）の線
    let zero = match x.range { Range::Gain | Range::Pan => Some(0.0), Range::Knob(p) if p.lo < 0.0 && p.hi > 0.0 => Some(0.0), _ => None };
    if let Some(z) = zero {
        q.line_segment([pos2(r.left(), y(z)), pos2(r.right(), y(z))], Stroke::new(1.0, pal.veil(20)));
    }
    let ink = if on { pal.fg(col) } else { pal.gray(110) };
    let seen = r.intersect(body).x_range();
    if points.is_empty() {
        // 点がないときは、決めた値の点線
        q.extend(Paint::dashed_line(&[pos2(seen.min, y(x.now)), pos2(seen.max, y(x.now))], Stroke::new(1.0, pal.gray(120)), 4.0, 4.0));
    } else {
        // 曲がった線も、そのまま鳴る形に（数画素ごとに値を調べる）
        let mut line = Vec::new();
        let mut at = seen.min;
        while at <= seen.max + 3.0 {
            line.push(pos2(at, y(x.range.at(points, span.t(at - body.left())).unwrap_or(x.now))));
            at += 3.0;
        }
        for p in points.iter().filter(|p| seen.contains(px(p.at))) {
            let i = line.partition_point(|l| l.x < px(p.at));
            // 段になる所は、縦の線に
            let before = x.range.at(points, p.at as f64 - 0.5).unwrap_or(p.value);
            line.insert(i, pos2(px(p.at), y(p.value)));
            line.insert(i, pos2(px(p.at), y(before)));
        }
        let floor = r.bottom() - 4.0;
        for w in line.windows(2) {
            q.add(Paint::convex_polygon(vec![w[0], w[1], pos2(w[1].x, floor), pos2(w[0].x, floor)], alpha(ink, 34), Stroke::NONE));
        }
        q.add(Paint::line(line, Stroke::new(1.5, ink)));
    }
    let resp = ui.interact(r.intersect(body), Id::unique(("auto", &t.id, &param)), Sense::click_and_drag());
    let hover = ui.ctx().pointer_hover_pos().filter(|p| resp.hovered() && r.contains(*p));
    let near = |p: Pos2| points.iter().enumerate().map(|(i, a)| (i, pos2(px(a.at), y(a.value)).distance(p))).filter(|d| d.1 < NEAR).min_by(|a, b| a.1.total_cmp(&b.1)).map(|d| d.0);
    let hot = hover.and_then(near);
    for (i, p) in points.iter().enumerate() {
        let c = pos2(px(p.at), y(p.value));
        if seen.contains(c.x) {
            q.circle_filled(c, if hot == Some(i) { 5.5 } else { 4.0 }, ink);
            q.circle_stroke(c, if hot == Some(i) { 5.5 } else { 4.0 }, Stroke::new(1.0, pal.gray(20)));
        }
    }
    let set = |points: Vec<Point>| Op::SetLane { track: t.id.clone(), param: param.clone(), points, on: true };
    let (pressed, down, mods, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers, i.pointer.latest_pos()));
    if hover.is_some() && cx.view.autos.drag.is_none() {
        ui.ctx().set_cursor_icon(if hot.is_some() { CursorIcon::Grab } else { CursorIcon::Crosshair });
    }
    let step = if mods.command { 1 } else { cx.view.snap.step(&span, map, hover.or(pos).map_or(0, |p| span.t(p.x - body.left()) as Tick)) };
    if resp.double_clicked()
        && let Some(i) = hover.and_then(near)
    {
        let mut v = points.to_vec();
        v.remove(i);
        cx.doc.apply(set(v));
        cx.view.autos.drag = None;
        return;
    }
    if pressed
        && resp.contains_pointer()
        && let Some(p) = hover
    {
        cx.doc.track = Some(t.id.clone());
        // Delete などが、前に選んだクリップに効かないように
        cx.doc.clips.clear();
        let (rest, point, off) = match near(p) {
            Some(i) => {
                let mut v = points.to_vec();
                let a = v.remove(i);
                (v, a, (a.at as f64 - span.t(p.x - body.left()), y(a.value) - p.y))
            }
            None => {
                let at = snap(map, span.t(p.x - body.left()), step);
                (points.to_vec(), Point { at, value: at_y(p.y), shape: if x.range.stepped() { Shape::Hold } else { Shape::Line } }, (0.0, 0.0))
            }
        };
        let fresh = near(p).is_none();
        cx.view.autos.drag = Some(Drag { track: t.id.clone(), param: param.clone(), rest, point, start: p, off, moved: fresh });
        if fresh && let Some(d) = &cx.view.autos.drag {
            let ops = vec![set(merged(&d.rest, d.point))];
            cx.doc.live("lane", ops);
        }
    }
    if let Some(mut d) = cx.view.autos.drag.take_if(|d| d.track == t.id && d.param == param) {
        if let Some(p) = pos.filter(|p| down && (d.moved || p.distance(d.start) > 3.0)) {
            let first = !d.moved;
            d.moved = true;
            // Shift で、縦か横だけに
            let (mut a, mut b) = (p.x, p.y);
            if mods.shift {
                if (a - d.start.x).abs() > (b - d.start.y).abs() { b = d.start.y } else { a = d.start.x }
            }
            let at = span.t(a - body.left()) + d.off.0;
            let to = Point { at: if (a - d.start.x).abs() < 4.0 { d.point.at } else { snap(map, at.max(0.0), step) }, value: if b == d.start.y { d.point.value } else { at_y(b + d.off.1) }, ..d.point };
            if to != d.point || first {
                let ops = vec![set(merged(&d.rest, to))];
                cx.doc.live("lane", ops);
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let text = format!("{}  {}", map.label(to.at), x.range.text(to.value));
            q.text(pos2(px(to.at) + 9.0, (y(to.value) - 14.0).clamp(r.top() + 1.0, r.bottom() - 15.0)), Align2::LEFT_TOP, text, FontId::proportional(11.0), pal.text());
        }
        if down {
            cx.view.autos.drag = Some(d);
        } else {
            cx.doc.end_live();
        }
    } else if let (Some(i), Some(_)) = (hot, hover) {
        let p = points[i];
        q.text(pos2(px(p.at) + 9.0, (y(p.value) - 14.0).clamp(r.top() + 1.0, r.bottom() - 15.0)), Align2::LEFT_TOP, x.range.text(p.value), FontId::proportional(11.0), pal.text());
    }
    if resp.secondary_clicked() {
        ui.data_mut(|m| m.insert_temp(Id::unique("auto-menu"), hot.map_or(usize::MAX, |i| i)));
    }
    resp.context_menu(|ui| {
        let i = ui.data(|m| m.get_temp::<usize>(Id::unique("auto-menu"))).unwrap_or(usize::MAX);
        menu(ui, cx, points, i, &x.range, &set);
    });
}

/// 動かした点を、ほかの点に混ぜる（同じ時刻の点は、置きかえる）
fn merged(rest: &[Point], p: Point) -> Vec<Point> {
    let mut v: Vec<Point> = rest.iter().filter(|x| x.at != p.at).copied().collect();
    let i = v.partition_point(|x| x.at < p.at);
    v.insert(i, p);
    v
}

fn menu(ui: &mut egui::Ui, cx: &mut Cx, points: &[Point], i: usize, range: &Range, set: &dyn Fn(Vec<Point>) -> Op) {
    if let Some(p) = points.get(i) {
        // 細かい値は、ここで打つ
        let (lo, hi, speed) = range.limits();
        let mut value = p.value;
        ui.horizontal(|ui| {
            ui.label(tr!("値"));
            let r = *range;
            let d = ui.add(egui::DragValue::new(&mut value).speed(speed).range(lo..=hi).custom_formatter(move |v, _| r.text(v)).custom_parser(move |s| r.parse(s)).update_while_editing(false));
            if d.changed() && value != p.value {
                let mut v = points.to_vec();
                v[i].value = if range.stepped() { value.round() } else { value };
                cx.doc.live("lane-value", vec![set(v)]);
            }
            if d.drag_stopped() || d.lost_focus() {
                cx.doc.end_live();
            }
        });
        if ui.button(tr!("この点を消す (ダブルクリック)")).clicked() {
            let mut v = points.to_vec();
            v.remove(i);
            cx.doc.apply(set(v));
            ui.close();
        }
        if !range.stepped() {
            ui.separator();
            ui.label(egui::RichText::new(tr!("次の点までの動き方")).small().weak());
            for (s, t) in [(Shape::Line, tr!("まっすぐ")), (Shape::Hold, tr!("動かさずに、次の点で切り替える")), (Shape::Curve(0.6), tr!("はじめはゆっくり")), (Shape::Curve(-0.6), tr!("はじめに大きく"))] {
                let same = match (s, p.shape) { (Shape::Curve(a), Shape::Curve(b)) => (a > 0.0) == (b > 0.0), (a, b) => a == b };
                if ui.radio(same, t).clicked() {
                    let mut v = points.to_vec();
                    v[i].shape = s;
                    cx.doc.apply(set(v));
                    ui.close();
                }
            }
        }
        ui.separator();
    }
    if ui.add_enabled(!points.is_empty(), egui::Button::new(tr!("この段の点を全部消す"))).clicked() {
        cx.doc.apply(set(vec![]));
        ui.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use crate::view::Snap;
    use eframe::egui::{Event, Modifiers, PointerButton};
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
            pos2(self.body.left() + self.cx.view.span.x(t * TICKS as f64), top + 5.0 + (1.0 - v) as f32 * (TALL - 11.0))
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

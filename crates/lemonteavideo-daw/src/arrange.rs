//! トラックとクリップの並び（画面の真ん中）。上は、くり返しの範囲・小節・場面・コード。
//!
//! - ホイールは横の移動、Shift か Alt で縦、Ctrl で拡大（動画編集のタイムラインと同じ）。見出しの上では縦
//! - ドラッグは、始めたときの曲から毎回作り直す（`Doc::live`）。放すまでが、取り消しの 1 段
//! - 道具は 2 つ: 選ぶ（動かす・長さ・フェード・音量）と、カット（クリックで分ける・なぞった所を切り取る）

use crate::autos;
use crate::parts::{self, alpha, mix, on_color, text_in, track_color};
use crate::strips;
use crate::view::{Cx, Drag, Hand, Span, grid, snap, snap_down};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, UiBuilder, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::edit::{ChannelChange, ClipChange, MIN_DB};
use lemonteavideo_song::model::{AudioClip, Body, Track, TrackKind};
use lemonteavideo_song::{Clip, Note, Op, Song, TICKS, Tick, TimeMap};
use lemonteavideo_sound::level::MOST;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::sync::Arc;

pub const HEAD: f32 = 232.0;
const CYCLE: f32 = 12.0;
const BARS: f32 = 20.0;
const ROW: f32 = 18.0;
const TOP: f32 = CYCLE + BARS + ROW * 2.0;
/// 段の高さ（はじめ・一番低い・一番高い）
pub const HEIGHT: (f32, f32, f32) = (62.0, 30.0, 240.0);
/// クリップの名前の行
const TITLE: f32 = 14.0;
/// 端をつかめる幅
const EDGE: f32 = 6.0;

pub fn kind_icon(t: &Track) -> Icon {
    match t.kind {
        TrackKind::Notes if t.slicer().is_some() => Icon::Razor,
        TrackKind::Notes if t.is_drums() => Icon::Drum,
        TrackKind::Notes => Icon::Piano,
        TrackKind::Audio => Icon::Mic,
        TrackKind::Bus => Icon::Bus,
    }
}

struct Rows {
    /// (トラックの番目, 上端, 高さ)
    list: Vec<(usize, f32, f32)>,
    /// オートメーションの段: (トラックの番目, 何段目か, 上端)
    lanes: Vec<(usize, usize, f32)>,
    end: f32,
}

/// 全部の段の高さの合計（足すボタンの分も）
pub fn tall(view: &crate::view::View, song: &Song) -> f32 {
    song.tracks.iter().map(|t| view.heights.get(&t.id).copied().unwrap_or(HEIGHT.0) + view.autos.tall(&t.id)).sum::<f32>() + 60.0
}

fn rows(cx: &Cx, song: &Song, body: Rect) -> Rows {
    let mut y = body.top() - cx.view.top;
    let (mut list, mut lanes) = (Vec::new(), Vec::new());
    for (i, t) in song.tracks.iter().enumerate() {
        let h = cx.view.heights.get(&t.id).copied().unwrap_or(HEIGHT.0);
        list.push((i, y, h));
        y += h;
        for k in 0..cx.view.autos.of(&t.id).len() {
            lanes.push((i, k, y));
            y += cx.view.autos.h;
        }
    }
    Rows { list, lanes, end: y }
}

impl Rows {
    /// `y` の所のトラック（その下のオートメーションの段も）
    fn at(&self, y: f32) -> Option<usize> {
        self.list.iter().rev().find(|r| y >= r.1).map(|r| r.0).filter(|_| y < self.end)
    }

    /// 一番近い段
    fn near(&self, y: f32) -> usize {
        self.at(y).unwrap_or(if self.list.first().is_some_and(|r| y < r.1) { 0 } else { self.list.len().saturating_sub(1) })
    }
}

/// 画面の上の点（ファイルを落とした所など）が、どのトラックのどの時刻か
pub fn place(cx: &mut Cx, body: Rect, p: Pos2) -> (Option<String>, Tick) {
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let t = cx.view.span.t(p.x - body.left());
    let step = cx.view.snap.step(&cx.view.span, &map, t as Tick);
    let row = rows(cx, &song, body).at(p.y).filter(|_| body.contains(p));
    (row.map(|i| song.tracks[i].id.clone()), snap(&map, t, step))
}

/// 自己テスト: クリップの場所と、その音量のつまみの場所
pub fn spot(cx: &mut Cx, body: Rect, id: &str) -> Option<(Rect, Pos2)> {
    let (song, map) = (cx.doc.song().clone(), cx.doc.map());
    let (i, k) = song.find_clip(id)?;
    let c = &song.tracks[i].clips[k];
    let &(_, y, h) = rows(cx, &song, body).list.iter().find(|r| r.0 == i)?;
    let r = clip_rect(c, &map, &cx.view.span, body, y, h);
    Some((r, pos2(r.intersect(body).center().x, gain_y(inside(r), c.as_audio()?.gain_db))))
}

/// 描く。返すのは、クリップの並ぶ所の範囲
pub fn show(ui: &mut egui::Ui, cx: &mut Cx) -> Rect {
    let all = ui.available_rect_before_wrap();
    ui.allocate_rect(all, Sense::hover());
    let full = crate::bars::inside(all);
    let pal = Pal::of(ui);
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let head = Rect::from_min_max(full.min, pos2(full.left() + HEAD, full.bottom()));
    let time = Rect::from_min_max(pos2(head.right(), full.top()), full.max);
    let body = Rect::from_min_max(pos2(time.left(), time.top() + TOP), time.max);
    if cx.view.fit && body.width() > 50.0 {
        cx.view.fit = false;
        let end = song.end(&map).max(map.bar_start(8));
        cx.view.span.fit(0.0, end as f64, body.width());
    }
    if let Some(t) = cx.view.aim.take() {
        let x = cx.view.span.x(t as f64);
        if !(0.0..body.width() * 0.9).contains(&x) {
            cx.view.span.scroll(x - body.width() * 0.04);
        }
    }
    if let Some(r) = cx.view.reveal.take().and_then(|id| song.track_index(&id)).and_then(|i| rows(cx, &song, body).list.iter().find(|r| r.0 == i).copied()) {
        cx.view.top += (r.1 + r.2 - body.bottom()).max(0.0) - (body.top() - r.1).max(0.0);
    }
    wheel(ui, cx, &song, head, time, body);
    let rows = rows(cx, &song, body);
    let span = cx.view.span;
    ui.painter().rect_filled(time, 0.0, pal.gray(26));
    // 段の背景
    let p = ui.painter_at(body);
    for &(i, y, h) in &rows.list {
        if y > body.bottom() || y + h < body.top() {
            continue;
        }
        let t = &song.tracks[i];
        let on = cx.doc.track.as_ref() == Some(&t.id);
        let r = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), h));
        p.rect_filled(r, 0.0, pal.gray(if on { 40 } else if i % 2 == 0 { 31 } else { 28 }));
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.gray(20)));
    }
    let lines = grid(&map, &span, body.width());
    for (t, k) in &lines {
        let x = body.left() + span.x(*t as f64);
        p.line_segment([pos2(x, body.top()), pos2(x, body.bottom())], Stroke::new(1.0, pal.veil([34, 17, 8][*k as usize])));
    }
    empty(ui, cx, &song, &map, &rows, body);
    clips(ui, cx, &song, &map, &rows, body);
    let tall = cx.view.autos.h;
    for &(i, k, y) in rows.lanes.iter().filter(|l| l.2 < body.bottom() && l.2 + tall > body.top()) {
        let r = Rect::from_min_size(pos2(body.left(), y), vec2(body.width(), tall));
        let p = ui.painter_at(body);
        p.rect_filled(r, 0.0, alpha(Color32::BLACK, if pal.dark { 60 } else { 14 }));
        p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.gray(20)));
        autos::lane(ui, cx, &song, &map, &song.tracks[i], k, r, body, track_color(&song.tracks[i], i));
    }
    drag(ui, cx, &song, &map, &rows, body);
    if cx.view.rec.live.is_some() {
        let now = cx.now();
        if let Some(l) = &cx.view.rec.live {
            let row = song.track_index(&l.track).and_then(|i| rows.list.iter().find(|r| r.0 == i)).map(|r| (r.1, r.2));
            crate::song_rec::paint(ui, l, now, body, row, |t| body.left() + span.x(t));
        }
    }
    top(ui, cx, &song, &map, time, &lines);
    let now = cx.now();
    let x = body.left() + span.x(now);
    if (time.left() - 1.0..=time.right()).contains(&x) {
        let p = ui.painter_at(time);
        let c = Color32::from_rgb(255, 90, 80);
        p.line_segment([pos2(x, time.top() + CYCLE), pos2(x, time.bottom())], Stroke::new(1.5, c));
        p.add(Shape::convex_polygon(vec![pos2(x - 6.0, time.top() + CYCLE), pos2(x + 6.0, time.top() + CYCLE), pos2(x, time.top() + CYCLE + 9.0)], c, Stroke::NONE));
    }
    // 再生位置が端を出たら、次の画面へ
    if cx.view.follow && cx.player.playing() && matches!(cx.view.drag, Drag::None) && cx.view.grab.is_none() && !(0.0..body.width() * 0.96).contains(&(x - body.left())) {
        cx.view.span.left = now - body.width() as f64 * 0.04 * span.per();
    }
    heads(ui, cx, &song, &rows, head, body);
    let (across, down) = crate::bars::strips(ui, all, body.left(), body.top());
    let end = song.end(&map).max(map.bar_start(8)) as f64;
    cx.view.fit |= crate::bars::time(ui, "arrange-hbar", across, &mut cx.view.span, end);
    crate::bars::tracks(ui, down, &mut cx.view, &song);
    body
}

fn wheel(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, head: Rect, time: Rect, body: Rect) {
    let total = tall(&cx.view, song);
    let most = (total - body.height()).max(0.0);
    if let Some(at) = ui.ctx().pointer_hover_pos().filter(|p| ui.rect_contains_pointer(head.union(time)) && head.union(time).contains(*p)) {
        let (s, zoom, m) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers));
        if zoom != 1.0 {
            // 再生中は再生位置を、止めているときはポインターの所を中心に
            let now = cx.now();
            let x = if cx.player.playing() { cx.view.span.x(now) } else { at.x - body.left() };
            let k = (1.25f64).powf((zoom as f64).ln() / 0.2);
            cx.view.span.zoom(x.clamp(0.0, body.width().max(0.0)), k);
        } else if head.contains(at) || m.shift || m.alt {
            cx.view.top -= if s.y != 0.0 { s.y } else { s.x };
        } else {
            cx.view.span.scroll(-(s.y + s.x) * 2.0);
        }
    }
    cx.view.top = cx.view.top.clamp(0.0, most);
}

/// 何もない所: 囲んで選ぶ・ダブルクリックで新しいクリップ
fn empty(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, rows: &Rows, body: Rect) {
    let r = ui.interact(body, Id::unique("arrange-empty"), Sense::click_and_drag());
    let Some(at) = r.interact_pointer_pos() else {
        if r.hovered() && song.tracks.is_empty() {
            ui.ctx().set_cursor_icon(CursorIcon::Default);
        }
        r.context_menu(|ui| empty_menu(ui, cx, map));
        return;
    };
    let t = cx.view.span.t(at.x - body.left());
    if r.drag_started_by(egui::PointerButton::Primary) {
        let keep = if ui.input(|i| i.modifiers.command || i.modifiers.shift) { cx.doc.clips.iter().cloned().collect() } else { vec![] };
        cx.view.drag = Drag::Band { at: (t, at.y - body.top() + cx.view.top), keep };
    }
    if r.clicked() || r.secondary_clicked() {
        cx.doc.clips.clear();
        if let Some(i) = rows.at(at.y) {
            cx.doc.track = Some(song.tracks[i].id.clone());
        }
    }
    if r.secondary_clicked() {
        ui.data_mut(|d| d.insert_temp(Id::unique("arrange-menu-at"), t));
    }
    if r.double_clicked()
        && let Some(i) = rows.at(at.y)
        && song.tracks[i].kind == TrackKind::Notes
    {
        add_clip(cx, map, &song.tracks[i], t);
    }
    r.context_menu(|ui| empty_menu(ui, cx, map));
}

/// `t` のある小節から、4 小節（次のクリップがあれば、その手前まで）
fn add_clip(cx: &mut Cx, map: &TimeMap, track: &Track, t: f64) {
    let bar = map.bar_beat(t.max(0.0) as Tick).0;
    let at = map.bar_start(bar);
    let next = track.clips.iter().map(|c| c.at).filter(|a| *a > at).min().unwrap_or(Tick::MAX);
    let len = map.bar_start(bar + 4).min(next) - at;
    cx.doc.new_clip(&track.id, at, len);
    cx.view.pane = crate::view::Pane::Roll;
}

fn empty_menu(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap) {
    let t = ui.data(|d| d.get_temp::<f64>(Id::unique("arrange-menu-at"))).unwrap_or(0.0);
    let track = cx.doc.selected().cloned();
    if let Some(track) = track.filter(|t| t.kind == TrackKind::Notes)
        && ui.button(tr!("空のクリップを置く")).clicked()
    {
        add_clip(cx, map, &track, t);
        ui.close();
    }
    if ui.add_enabled(!cx.board.clips.is_empty(), egui::Button::new(tr!("貼り付け"))).clicked() {
        let step = cx.view.snap.step(&cx.view.span, map, t as Tick);
        cx.paste_clips(snap_down(map, t, step));
        ui.close();
    }
    if ui.button(tr!("全体を表示")).clicked() {
        cx.view.fit = true;
        ui.close();
    }
}

/// クリップの、画面の上の範囲
fn clip_rect(c: &Clip, map: &TimeMap, s: &Span, body: Rect, y: f32, h: f32) -> Rect {
    let (a, b) = (body.left() + s.x(c.at as f64), body.left() + s.x(c.end(map) as f64));
    Rect::from_min_max(pos2(a, y + 1.0), pos2(b.max(a + 3.0), y + h - 2.0))
}

/// クリップの中の、波形や音符を描く所
fn inside(rect: Rect) -> Rect {
    Rect::from_min_max(pos2(rect.left(), rect.top() + TITLE.min(rect.height()) + 1.0), pos2(rect.right(), rect.bottom() - 1.0))
}

/// クリップの音量の線の高さ（0 = 下の端、1 = 上の端）。トラックのフェーダーと同じ目盛りで、+12 dB より上は、同じ間隔で先へ続ける
fn gain_place(db: f64) -> f64 {
    parts::db_place(db) + (db - TOP_DB).max(0.0) * STEP_DB
}

fn place_gain(t: f64) -> f64 {
    if t > 1.0 { (TOP_DB + (t - 1.0) / STEP_DB).min(MOST) } else { parts::place_db(t) }
}

/// フェーダーの上の端の音量と、その先の 1 dB の間隔
const TOP_DB: f64 = 12.0;
const STEP_DB: f64 = 0.22 / 12.0;
/// 音量の線が、下の端から上の端まで動くのに要る、ドラッグの長さの下限（画素）。低いトラックでも、細かく決められるように
const RUN: f32 = 100.0;
/// 音量の線の色（波形や、無音の所の白い線と見分けられるように）
const LINE: Color32 = Color32::from_rgb(255, 206, 84);
/// 音量の線を出す、波形の所の高さの下限
const LOW: f32 = 14.0;

fn clips(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, rows: &Rows, body: Rect) {
    let span = cx.view.span;
    let cut = cx.view.hand == Hand::Cut;
    let mut under: Option<(Arc<Clip>, egui::Response)> = None;
    let bank = cx.player.bank().clone();
    let view = bank.view(song);
    for &(i, y, h) in &rows.list {
        if y > body.bottom() || y + h < body.top() {
            continue;
        }
        let t = &song.tracks[i];
        let col = track_color(t, i);
        for c in &t.clips {
            let rect = clip_rect(c, map, &span, body, y, h);
            if rect.right() < body.left() || rect.left() > body.right() {
                continue;
            }
            let seen = rect.intersect(body);
            let r = ui.interact(seen, Id::unique(("clip", &c.id)), Sense::click_and_drag());
            let picked = cx.doc.clips.contains(&c.id);
            let col = parts::parse_color(&c.color).unwrap_or(col);
            paint_clip(&ui.painter_at(body), Pal::of(ui), song, c, crate::ara_ui::tag(cx, song, t, c), rect, map, &span, body, col, picked, cx.doc.open.as_ref() == Some(&c.id), t.channel.mute || c.mute, &view);
            if cut {
                if r.hovered() || r.clicked() || r.drag_started() {
                    under = Some((c.clone(), r.clone()));
                }
                if r.secondary_clicked() && !picked {
                    cx.doc.show_clip(&c.id);
                }
                r.context_menu(|ui| clip_menu(ui, cx, song, map, c));
            } else {
                clip_input(ui, cx, song, map, i, c, rect, seen, &r, body);
            }
            crate::takes_ui::badge(ui, cx, c, Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + TITLE.min(rect.height()))), body);
        }
    }
    if let Some((c, r)) = under {
        knife(ui, cx, song, map, rows, body, &c, &r);
    }
}

/// カットツールで切る位置: いちばん近い合わせる間隔の線のうち、クリップの中のもの。中に線がなければ（短いクリップなど）、指した所
fn cut_at(cx: &Cx, map: &TimeMap, c: &Clip, t: f64, free: bool) -> Tick {
    let (a, b) = (c.at, c.end(map));
    let step = if free { 1 } else { cx.view.snap.step(&cx.view.span, map, t as Tick) };
    let v = snap(map, t, step);
    let v = if v <= a { v + step } else if v >= b { v - step } else { v };
    if v > a && v < b { v } else { (t.round() as Tick).clamp(a, b) }
}

/// カットツールで切るクリップ（指したものが先頭）。選んだものを指せば、選んだ全部。`all` なら、全部のトラックのクリップ
fn cut_ids(cx: &Cx, song: &Song, c: &Clip, all: bool) -> Vec<String> {
    let more = song.tracks.iter().flat_map(|t| &t.clips).filter(|x| x.id != c.id && (all || cx.doc.clips.contains(&c.id) && cx.doc.clips.contains(&x.id)));
    std::iter::once(c.id.clone()).chain(more.map(|x| x.id.clone())).collect()
}

/// 描いているクリップのうち、`ids` のものの場所
fn found<'a>(cx: &Cx, song: &'a Song, map: &TimeMap, rows: &Rows, body: Rect, ids: &[String]) -> Vec<(&'a Arc<Clip>, Rect)> {
    let ids: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
    rows.list.iter().filter(|r| r.1 < body.bottom() && r.1 + r.2 > body.top()).flat_map(|&(i, y, h)| song.tracks[i].clips.iter().filter(|c| ids.contains(c.id.as_str())).map(move |c| (c, y, h))).map(|(c, y, h)| (c, clip_rect(c, map, &cx.view.span, body, y, h))).collect()
}

/// カットツールで、クリップを指している・押した
#[allow(clippy::too_many_arguments)]
fn knife(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, rows: &Rows, body: Rect, c: &Arc<Clip>, r: &egui::Response) {
    if !matches!(cx.view.drag, Drag::None) {
        return;
    }
    let (at, origin, mods) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.press_origin(), i.modifiers));
    let Some(at) = at else { return };
    ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    let ids = cut_ids(cx, song, c, mods.shift);
    let t = cut_at(cx, map, c, cx.view.span.t(at.x - body.left()), mods.command);
    if r.drag_started_by(egui::PointerButton::Primary) {
        let x = origin.unwrap_or(at).x;
        cx.view.drag = Drag::Cut { ids, from: cx.view.span.t(x - body.left()), x };
        return;
    }
    // 切る所の線
    let p = ui.painter_at(body);
    let x = body.left() + cx.view.span.x(t as f64);
    let hit: Vec<(&Arc<Clip>, Rect)> = found(cx, song, map, rows, body, &ids).into_iter().filter(|(c, _)| c.at < t && t < c.end(map)).collect();
    for (_, r) in &hit {
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(4.0, alpha(Color32::BLACK, 120)));
        p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.5, Color32::WHITE));
    }
    // ダブルクリックの 2 回目は、切らない（分けた隣で、もう 1 度切ってしまう）
    if r.clicked() && !r.double_clicked() {
        split_at(cx, song, map, ids, t);
    }
}

/// `t` に掛かるものだけを分ける
fn split_at(cx: &mut Cx, song: &Song, map: &TimeMap, ids: Vec<String>, t: Tick) {
    let ids: Vec<String> = ids.into_iter().filter(|i| song.clip(i).is_some_and(|c| c.at < t && t < c.end(map))).collect();
    if ids.is_empty() {
        cx.say(tr!("そこでは分けられません"));
    } else {
        cx.doc.apply(Op::SplitClips { ids, at: t });
    }
}

#[allow(clippy::too_many_arguments)]
fn clip_input(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, row: usize, c: &Arc<Clip>, rect: Rect, seen: Rect, r: &egui::Response, body: Rect) {
    let id = &c.id;
    let audio = matches!(c.body, Body::Audio(_));
    let edge = EDGE.min(rect.width() / 4.0);
    let mods = ui.input(|i| i.modifiers);
    let hit = |x: f32, right: bool| if right { Rect::from_min_max(pos2(x - edge, seen.top()), pos2(x + 2.0, seen.bottom())) } else { Rect::from_min_max(pos2(x - 2.0, seen.top()), pos2(x + edge, seen.bottom())) };
    for right in [false, true] {
        let x = if right { rect.right() } else { rect.left() };
        if !body.x_range().contains(x) {
            continue;
        }
        let e = ui.interact(hit(x, right).intersect(body), Id::unique(("clip-edge", id, right)), Sense::click_and_drag());
        if e.hovered() || e.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if e.drag_started_by(egui::PointerButton::Primary) {
            cx.doc.show_clip(id);
            cx.view.drag = Drag::Trim { clip: c.clone(), right };
        }
    }
    // つまみは、クリップの幅が足りるときだけ（つまみに乗っている間は、クリップの `hovered` は偽になる）
    if let (Body::Audio(a), true) = (&c.body, rect.width() >= 30.0 && (r.contains_pointer() || cx.doc.clips.contains(id))) {
        // フェードのつまみ
        for out in [false, true] {
            let s = if out { a.fade_out } else { a.fade_in };
            let t0 = map.secs(if out { c.end(map) } else { c.at } as f64);
            let x = body.left() + cx.view.span.x(map.tick(if out { t0 - s } else { t0 + s }));
            let k = Rect::from_center_size(pos2(x.clamp(rect.left() + 5.0, rect.right() - 5.0), rect.top() + 5.0), vec2(10.0, 10.0));
            if !body.contains(k.center()) {
                continue;
            }
            let e = ui.interact(k, Id::unique(("clip-fade", id, out)), Sense::click_and_drag()).on_hover_text(if out { tr!("フェードアウト: ドラッグで長さを変える") } else { tr!("フェードイン: ドラッグで長さを変える") });
            ui.painter_at(body).circle(k.center(), 4.0, if e.hovered() || e.dragged() { Color32::WHITE } else { Color32::from_gray(210) }, Stroke::new(1.0, Color32::from_gray(40)));
            if e.drag_started_by(egui::PointerButton::Primary) {
                cx.view.drag = Drag::Fade { clip: c.clone(), out };
            }
        }
        gain_handle(ui, cx, song, c, a, rect, seen, body);
    }
    if r.clicked() {
        cx.doc.track = Some(song.tracks[row].id.clone());
        if mods.command || mods.shift {
            if !cx.doc.clips.remove(id) {
                cx.doc.clips.insert(id.clone());
            }
        } else {
            cx.doc.show_clip(id);
        }
    }
    if r.double_clicked() {
        cx.doc.show_clip(id);
        if !audio {
            cx.view.pane = crate::view::Pane::Roll;
            cx.view.roll_fit = Some(String::new());
        } else {
            crate::ara_ui::open_clip(cx, song, id);
        }
    }
    if r.secondary_clicked() && !cx.doc.clips.contains(id) {
        cx.doc.show_clip(id);
    }
    if r.drag_started_by(egui::PointerButton::Primary)
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
    {
        if !cx.doc.clips.contains(id) {
            cx.doc.show_clip(id);
        }
        // つかんだものを先頭に
        let mut from: Vec<(usize, Arc<Clip>)> = song.tracks.iter().enumerate().flat_map(|(i, t)| t.clips.iter().filter(|c| cx.doc.clips.contains(&c.id)).map(move |c| (i, c.clone()))).collect();
        from.sort_by_key(|f| f.1.id != *id);
        cx.view.drag = Drag::Move { from, grab: cx.view.span.t(p.x - body.left()), row, copy: mods.alt, moved: false, slid: false };
    }
    r.context_menu(|ui| clip_menu(ui, cx, song, map, c));
}

/// クリップの音量のつまみ。上下のドラッグで、フェードと同じように、クリップの上で直に変える。選んだものを動かせば、選んだ全部を同じだけ
#[allow(clippy::too_many_arguments)]
fn gain_handle(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, c: &Clip, a: &AudioClip, rect: Rect, seen: Rect, body: Rect) {
    let r = inside(rect);
    if r.height() < LOW {
        return;
    }
    let y = gain_line(&ui.painter_at(seen), r, a.gain_db, 230);
    let k = Rect::from_center_size(pos2(seen.center().x, y), vec2(16.0, 12.0));
    let e = ui.interact(k.intersect(body), Id::unique(("clip-gain", &c.id)), Sense::click_and_drag());
    let hot = e.hovered() || e.dragged();
    let p = ui.painter_at(body);
    p.circle(k.center(), 4.0, if hot { mix(LINE, Color32::WHITE, 0.6) } else { LINE }, Stroke::new(1.0, Color32::from_gray(40)));
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        // 今の音量を、つまみの横に
        let g = p.layout_no_wrap(format!("{} dB", parts::db_text(a.gain_db)), FontId::proportional(11.0), Color32::WHITE);
        let size = g.size() + vec2(10.0, 4.0);
        let left = if k.right() + 4.0 + size.x > body.right() { k.left() - 4.0 - size.x } else { k.right() + 4.0 };
        let tag = Rect::from_min_size(pos2(left, k.center().y - size.y / 2.0), size);
        p.rect_filled(tag, 4.0, Color32::from_black_alpha(205));
        p.galley(tag.min + vec2(5.0, 2.0), g, Color32::WHITE);
    }
    if e.drag_started_by(egui::PointerButton::Primary)
        && let Some(at) = ui.input(|i| i.pointer.press_origin())
    {
        if !cx.doc.clips.contains(&c.id) {
            cx.doc.show_clip(&c.id);
        }
        let mut from: Vec<(String, f64)> = song.tracks.iter().flat_map(|t| &t.clips).filter(|x| cx.doc.clips.contains(&x.id)).filter_map(|x| Some((x.id.clone(), x.as_audio()?.gain_db))).collect();
        from.sort_by_key(|f| f.0 != c.id);
        cx.view.drag = Drag::Gain { from, place: gain_place(a.gain_db), last: at.y, run: r.height().max(RUN) };
    }
    e.on_hover_text(tr!("クリップの音量: 上下のドラッグで変える (Shift で細かく)"));
}

/// クリップの音量の線の、縦の位置（上と下は、つまみの分だけ内側）
fn gain_y(r: Rect, db: f64) -> f32 {
    let r = r.shrink2(vec2(0.0, 5.0));
    r.bottom() - r.height() * gain_place(db).min(1.0) as f32
}

/// クリップの音量の線を描く。返すのは、線の縦の位置
fn gain_line(p: &egui::Painter, r: Rect, db: f64, strong: u8) -> f32 {
    let y = gain_y(r, db);
    p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(3.0, alpha(Color32::BLACK, strong / 3)));
    p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, alpha(LINE, strong)));
    y
}

fn clip_menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, c: &Arc<Clip>) {
    let all: Vec<String> = cx.doc.clips.iter().cloned().collect();
    let set = |cx: &mut Cx, f: &dyn Fn(&str) -> ClipChange| {
        let clips = all.iter().map(|i| ClipChange { id: i.clone(), ..f(i) }).collect();
        cx.doc.apply(Op::SetClips { clips });
    };
    let mut close = true;
    if ui.button(tr!("再生位置で分ける")).clicked() {
        cx.split_here();
    } else if ui.button(tr!("すぐ後ろに複製")).clicked() {
        cx.duplicate_clips();
    } else if ui.button(tr!("コピー")).clicked() {
        cx.copy_clips();
    } else if ui.button(tr!("名前を変える...")).clicked() {
        cx.view.rename = Some((format!("clip:{}", c.id), c.name.clone()));
    } else if ui.selectable_label(c.mute, tr!("鳴らさない")).clicked() {
        set(cx, &|_| ClipChange { mute: Some(!c.mute), ..Default::default() });
    } else {
        close = false;
    }
    ui.menu_button(tr!("色"), |ui| {
        if let Some(col) = parts::color_menu(ui) {
            set(cx, &|_| ClipChange { color: Some(col.clone()), ..Default::default() });
        }
    });
    ui.separator();
    match &c.body {
        Body::Notes(n) => {
            if ui.selectable_label(n.cycle.is_some(), tr!("右へ伸ばしたときに、くり返す")).on_hover_text(tr!("今の長さを 1 回分にして、右の端を伸ばした分だけ何度も鳴らします")).clicked() {
                // いくつか選んでいれば、それぞれの長さで
                let on = n.cycle.is_none();
                set(cx, &|id| ClipChange { cycle: Some(song.clip(id).and_then(|c| c.as_notes()).filter(|_| on).map(|n| n.cycle.unwrap_or(n.len))), ..Default::default() });
                close = true;
            }
            if ui.add_enabled(cx.doc.clips.len() > 1, egui::Button::new(tr!("1 つにつなぐ"))).clicked() {
                cx.doc.apply(Op::JoinClips { ids: all.clone() });
                close = true;
            }
        }
        Body::Audio(a) => {
            if a.takes.len() > 1 {
                ui.menu_button(tf!("テイク {}/{}", a.take + 1, a.takes.len()), |ui| crate::takes_ui::menu(ui, cx, c, a));
            }
            if ui.button(tr!("ノーマライズ (音量をそろえる)...")).on_hover_text(tr!("選んだクリップの音量を、いちばん大きい所か、聞こえる大きさでそろえます。音のファイルは変えません")).clicked() {
                crate::level_ui::start(ui.ctx(), cx);
                close = true;
            }
            close |= crate::takes_ui::gather(ui, cx);
            close |= crate::ara_ui::clip_menu(ui, cx, song, c);
            if ui.selectable_label(a.reverse, tr!("逆から鳴らす")).clicked() {
                set(cx, &|_| ClipChange { reverse: Some(!a.reverse), ..Default::default() });
                close = true;
            }
            if ui.selectable_label(a.bpm.is_some(), tr!("曲のテンポに合わせる")).on_hover_text(tr!("今の長さのまま、曲のテンポを変えると一緒に伸び縮みするようにします")).clicked() {
                let bpm = if a.bpm.is_some() { None } else { Some(fit_bpm(c, a, map)) };
                set(cx, &|_| ClipChange { bpm: Some(bpm), ..Default::default() });
                close = true;
            }
            if ui.button(tr!("スライサーで切り分けて鳴らす...")).on_hover_text(tr!("このクリップの範囲を細かく分けて、音符で鳴らす新しいトラックを作ります。動画の素材なら、映像も使えます")).clicked() {
                crate::slicer_ui::open(cx, &a.media, None, Some((a.from, a.from + a.secs)));
                close = true;
            }
            if ui.button(tr!("位置を伴奏に合わせる...")).on_hover_text(tr!("歌のクリップを、ほかのトラックの拍と和音に合う所へ動かします。歌と伴奏の頭がそろっていないときに")).clicked() {
                crate::align_ui::start(ui.ctx(), cx, c, crate::align_ui::RANGE);
                close = true;
            }
        }
    }
    ui.separator();
    if ui.button(tr!("消す")).clicked() {
        cx.doc.delete_clips();
        close = true;
    }
    if close {
        ui.close();
    }
}

/// 今の長さが変わらない、素材のテンポ
fn fit_bpm(c: &Clip, a: &AudioClip, map: &TimeMap) -> f64 {
    let beats = (c.end(map) - c.at) as f64 / TICKS as f64;
    (beats * 60.0 / a.secs.max(1e-6) * 1000.0).round() / 1000.0
}

/// 左の端を `at` に動かす（音符・値の動きの場所は変わらない）
fn trim_left(c: &Clip, at: Tick, map: &TimeMap) -> Vec<Op> {
    let end = c.end(map);
    let at = at.clamp(0, (end - TICKS / 16).max(0));
    let d = at - c.at;
    if d == 0 {
        return vec![Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), at: Some(at), ..Default::default() }] }];
    }
    match &c.body {
        Body::Notes(n) => {
            let change = ClipChange { id: c.id.clone(), at: Some(at), len: Some(end - at), ..Default::default() };
            // くり返すクリップ: 左へも、同じ間隔でくり返しているものとして切る。切れ目でなければ、くり返しを書き出した形になる
            let (n, d, cycle) = match n.cycle.filter(|k| *k > 0 && *k < n.len) {
                Some(k) if d % k == 0 => return vec![Op::SetClips { clips: vec![change] }],
                Some(k) => {
                    let more = ((-d).max(0) + k - 1) / k * k;
                    (lemonteavideo_song::NotesClip { len: n.len + more, ..n.clone() }.flat(), d + more, Some(None))
                }
                None => (n.clone(), d, None),
            };
            let list: Vec<Note> = n.list.iter().filter(|x| x.at + x.len > d).map(|x| if x.at < d { Note { at: 0, len: x.at + x.len - d, ..x.clone() } } else { Note { at: x.at - d, ..x.clone() } }).collect();
            let mut ops = vec![Op::SetClips { clips: vec![ClipChange { cycle, ..change }] }, Op::SetNotes { clip: c.id.clone(), list, keep_made: true }];
            ops.extend(n.controls.iter().map(|(k, p)| {
                let points = if d > 0 { lemonteavideo_song::cut_points(p, d).1 } else { p.iter().map(|x| lemonteavideo_song::Point { at: x.at - d, ..*x }).collect() };
                Op::SetControl { clip: c.id.clone(), control: k.clone(), points }
            }));
            ops
        }
        Body::Audio(a) => {
            let used = match a.bpm {
                Some(b) => d as f64 / TICKS as f64 * 60.0 / b,
                None => (map.secs(at as f64) - map.secs(c.at as f64)) * a.speed,
            };
            // 素材の頭より前には伸ばせない（逆から鳴らすときは、素材の終わりの側）
            let used = used.max(if a.reverse { -1e9 } else { (-a.from).min(0.0) });
            let at = match a.bpm {
                Some(b) => c.at + (used * b / 60.0 * TICKS as f64).round() as Tick,
                None => map.tick(map.secs(c.at as f64) + used / a.speed).round() as Tick,
            };
            vec![Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), at: Some(at.max(0)), from: Some(if a.reverse { a.from } else { (a.from + used).max(a.from.min(0.0)) }), secs: Some((a.secs - used).max(0.01)), ..Default::default() }] }]
        }
    }
}

/// 右の端を `end` に動かす
fn trim_right(c: &Clip, end: Tick, map: &TimeMap, song: &Song) -> Vec<Op> {
    let end = end.max(c.at + TICKS / 16);
    let change = match &c.body {
        Body::Notes(_) => ClipChange { len: Some(end - c.at), ..Default::default() },
        Body::Audio(a) => {
            let secs = match a.bpm {
                Some(b) => (end - c.at) as f64 / TICKS as f64 * 60.0 / b,
                None => (map.secs(end as f64) - map.secs(c.at as f64)) * a.speed,
            };
            let most = song.media(&a.media).map_or(1e9, |m| if m.secs > 0.0 { m.secs } else { 1e9 });
            if a.reverse {
                let secs = secs.min(a.from + a.secs);
                ClipChange { from: Some(a.from + a.secs - secs), secs: Some(secs.max(0.01)), ..Default::default() }
            } else {
                ClipChange { secs: Some(secs.min(most - a.from).max(0.01)), ..Default::default() }
            }
        }
    };
    vec![Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), ..change }] }]
}

/// ドラッグの続き
fn drag(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, rows: &Rows, body: Rect) {
    if matches!(cx.view.drag, Drag::None) {
        return;
    }
    let (down, at, mods, dt) = ui.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.modifiers, i.stable_dt.min(0.05)));
    let Some(at) = at else { return };
    // 端の外まで引っ張ったら、そちらへ動かす
    if down && !matches!(cx.view.drag, Drag::Height { .. } | Drag::Order { .. } | Drag::Gain { .. }) {
        let over = (at.x - body.right()).max(0.0) - (body.left() - at.x).max(0.0);
        if over != 0.0 {
            cx.view.span.scroll(over.clamp(-60.0, 60.0) * dt * 12.0);
            ui.ctx().request_repaint();
        }
    }
    let t = cx.view.span.t(at.x - body.left());
    let step = if mods.command { 1 } else { cx.view.snap.step(&cx.view.span, map, t as Tick) };
    let mut drag = std::mem::take(&mut cx.view.drag);
    match &mut drag {
        Drag::None => {}
        Drag::Move { from, grab, row, copy, moved, slid } => {
            ui.ctx().set_cursor_icon(if *copy { CursorIcon::Copy } else { CursorIcon::Grabbing });
            let head = &from[0].1;
            let to = snap(map, head.at as f64 + t - *grab, step);
            // 縦に動かしただけなら、時刻は変えない（合わせる間隔から外れた所にある歌を、ずらさないように）
            let d = if (t - *grab).abs() < 3.0 * cx.view.span.per() && !*slid { 0 } else { to - head.at };
            let d = d.max(-from.iter().map(|f| f.1.at).min().unwrap_or(0));
            *slid |= d != 0;
            let shift = rows.near(at.y) as i64 - *row as i64;
            let place = |i: usize, c: &Clip| {
                let k = i as i64 + shift;
                let want = if matches!(c.body, Body::Audio(_)) { TrackKind::Audio } else { TrackKind::Notes };
                usize::try_from(k).ok().and_then(|k| song.tracks.get(k)).filter(|t| t.kind == want).map(|t| t.id.clone())
            };
            let ok = from.iter().all(|(i, c)| place(*i, c).is_some());
            *moved |= d != 0 || (shift != 0 && ok);
            if *moved {
                let to = |i: usize, c: &Clip| if ok { place(i, c).unwrap() } else { song.tracks[i].id.clone() };
                let ops = if *copy {
                    from.iter().map(|(i, c)| Op::AddClips { track: to(*i, c), clips: vec![Clip { at: c.at + d, ..(**c).clone() }] }).collect()
                } else {
                    vec![Op::SetClips { clips: from.iter().map(|(i, c)| ClipChange { id: c.id.clone(), track: Some(to(*i, c)), at: Some(c.at + d), ..Default::default() }).collect() }]
                };
                if let Some(o) = cx.doc.live("clip-move", ops)
                    && *copy
                {
                    cx.doc.clips = o.created.into_iter().collect();
                }
            }
        }
        Drag::Trim { clip, right } => {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            let to = snap(map, t, step);
            let ops = if *right { trim_right(clip, to, map, song) } else { trim_left(clip, to, map) };
            cx.doc.live("clip-trim", ops);
        }
        Drag::Fade { clip, out } => {
            let (a, b) = (map.secs(clip.at as f64), map.secs(clip.end(map) as f64));
            let s = map.secs(t).clamp(a, b);
            let v = if *out { b - s } else { s - a };
            let v = if v < 0.004 { 0.0 } else { v };
            let change = if *out { ClipChange { fade_out: Some(v), ..Default::default() } } else { ClipChange { fade_in: Some(v), ..Default::default() } };
            cx.doc.live("clip-fade", vec![Op::SetClips { clips: vec![ClipChange { id: clip.id.clone(), ..change }] }]);
        }
        Drag::Gain { from, place, last, run } => {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            *place = (*place + ((*last - at.y) / *run) as f64 * if mods.shift { 0.2 } else { 1.0 }).clamp(0.0, gain_place(MOST));
            *last = at.y;
            // 0 dB の近くでは止まりやすく。ほかは 0.1 dB ごと
            let g = place_gain(*place);
            let g = if g.abs() < 0.35 && !mods.shift { 0.0 } else if g <= MIN_DB { MIN_DB } else { (g * 10.0).round() / 10.0 };
            // 音の出ない所から動かすときは、間の差が決められないので、一緒に選んだものは動かさない
            let by = if from[0].1 <= -72.0 { 0.0 } else { g - from[0].1 };
            let clips = from.iter().enumerate().map(|(i, (id, old))| ClipChange { id: id.clone(), gain_db: Some(if i == 0 { g } else { (old + by).clamp(MIN_DB, MOST) }), ..Default::default() }).collect();
            cx.doc.live("clip-gain", vec![Op::SetClips { clips }]);
        }
        Drag::Cut { ids, from, x } => {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                return;
            }
            // 合わせる間隔の線に合わせる。同じ線になる短い範囲は、なぞったとおりに
            let on = |t: f64| snap(map, t, if mods.command { 1 } else { cx.view.snap.step(&cx.view.span, map, t as Tick) });
            let (a, b) = if on(*from) == on(t) { (from.round() as Tick, t.round() as Tick) } else { (on(*from), on(t)) };
            let (a, b) = (a.min(b), a.max(b));
            let short = (at.x - *x).abs() < 4.0;
            let hit = found(cx, song, map, rows, body, ids);
            if down && !short {
                let p = ui.painter_at(body);
                let (l, r) = (body.left() + cx.view.span.x(a as f64), body.left() + cx.view.span.x(b as f64));
                for (_, c) in hit {
                    let gone = Rect::from_min_max(pos2(l.max(c.left()), c.top()), pos2(r.min(c.right()), c.bottom()));
                    if gone.width() > 0.0 {
                        away(&p, gone);
                    }
                }
            } else if !down {
                let ids = std::mem::take(ids);
                if short {
                    if let Some(c) = ids.first().and_then(|i| song.clip(i)) {
                        let t = cut_at(cx, map, c, *from, mods.command);
                        split_at(cx, song, map, ids, t);
                    }
                } else {
                    cx.doc.apply(Op::CutClips { ids, from: a, to: b });
                }
            }
        }
        Drag::Band { at: from, keep } => {
            let a = pos2(body.left() + cx.view.span.x(from.0), body.top() + from.1 - cx.view.top);
            let r = Rect::from_two_pos(a, at);
            let pal = Pal::of(ui);
            ui.painter_at(body).rect(r, 0.0, pal.accent_fill(40), Stroke::new(1.0, pal.accent()), egui::StrokeKind::Inside);
            cx.doc.clips = keep.iter().cloned().collect();
            for &(i, y, h) in &rows.list {
                for c in &song.tracks[i].clips {
                    if clip_rect(c, map, &cx.view.span, body, y, h).intersects(r) {
                        cx.doc.clips.insert(c.id.clone());
                    }
                }
            }
        }
        Drag::Cycle { from } => {
            let to = snap(map, t, step);
            if to != *from {
                cx.view.cycle = Some(((*from).min(to), (*from).max(to)));
                cx.view.cycle_on = true;
            }
        }
        Drag::Chord { rest, home, grab, part, copy, moved } => strips::drag_chord(ui, cx, map, t, mods.command, rest, *home, *grab, *part, *copy, moved),
        Drag::Scene { from, index, grab, moved } => strips::drag_scene(ui, cx, map, t, mods.command, from, *index, *grab, moved),
        Drag::Seek => cx.seek(if step > 1 && mods.shift { snap(map, t, step) as f64 } else { t }),
        Drag::Height { id } => {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            if let Some(r) = rows.list.iter().find(|r| song.tracks[r.0].id == *id) {
                cx.view.heights.insert(id.clone(), (at.y - r.1).clamp(HEIGHT.1, HEIGHT.2));
            }
        }
        Drag::Order { id } => {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            if let Some(from) = song.track_index(id) {
                let to = rows.near(at.y);
                let (y, h) = rows.list.get(to).map_or((body.top(), 0.0), |r| (r.1, r.2));
                let after = at.y > y + h / 2.0;
                let line = y + if after { h } else { 0.0 };
                ui.painter().line_segment([pos2(body.left() - HEAD, line), pos2(body.right(), line)], Stroke::new(2.0, Pal::of(ui).accent()));
                let to = (to + after as usize).min(song.tracks.len());
                let to = if to > from { to - 1 } else { to };
                if !down && to != from {
                    cx.doc.apply(Op::SetTrack { id: id.clone(), name: None, color: None, source: None, fixed: None, index: Some(to) });
                }
            }
        }
    }
    if down {
        cx.view.drag = drag;
    } else {
        // 窓を開いている間ずっと続く操作（位置合わせ・ノーマライズ）は、終えない
        cx.doc.end_drag();
    }
}

/// 切り取る所（赤い地に、斜めの線）
fn away(p: &egui::Painter, r: Rect) {
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    p.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(150, 24, 24, 190));
    let mut x = r.left() - r.height();
    while x < r.right() {
        p.line_segment([pos2(x, r.bottom()), pos2(x + r.height(), r.top())], Stroke::new(1.0, alpha(Color32::WHITE, 70)));
        x += 9.0;
    }
    p.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::from_rgb(255, 120, 110)), egui::StrokeKind::Inside);
}

#[allow(clippy::too_many_arguments)]
fn paint_clip(p: &egui::Painter, pal: Pal, song: &Song, c: &Clip, tag: &str, rect: Rect, map: &TimeMap, s: &Span, body: Rect, col: Color32, picked: bool, open: bool, quiet: bool, view: &lemonteavideo_sound::bank::View) {
    let base = pal.pick(Color32::from_gray(24), Color32::from_gray(245));
    let col = if quiet { mix(col, Color32::from_gray(128), 0.75) } else { col };
    let fill = mix(base, col, if picked { 0.52 } else { 0.36 });
    p.rect_filled(rect, 4.0, fill);
    let title = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + TITLE.min(rect.height())));
    p.rect_filled(title, egui::CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, col);
    let inner = inside(rect);
    let ink = if pal.dark { mix(col, Color32::WHITE, 0.55) } else { mix(col, Color32::BLACK, 0.45) };
    let name = match &c.body {
        Body::Notes(n) => {
            notes_in(p, n, inner, c.at, s, body, ink);
            if let Some(k) = n.cycle.filter(|k| *k > 0 && *k < n.len) {
                // くり返しの切れ目
                let mut t = c.at + k;
                while t < c.at + n.len {
                    let x = body.left() + s.x(t as f64);
                    p.line_segment([pos2(x, rect.top() + 2.0), pos2(x, rect.bottom() - 2.0)], Stroke::new(1.0, alpha(Color32::BLACK, 90)));
                    t += k;
                }
            }
            c.name.clone()
        }
        Body::Audio(a) => {
            match view.wave(c) {
                Some((w, start)) => wave_in(p, c, a, &w, start, inner, map, s, body, song, ink),
                None => text_in(p, inner.shrink(4.0), tr!("読み込んでいます..."), 11.0, ink),
            }
            fades(p, c, a, inner, map, s, body);
            // 変えてある音量は、いつも線で見せる（フェードと同じように）
            if a.gain_db != 0.0 && inner.height() >= LOW {
                gain_line(&p.with_clip_rect(rect.intersect(p.clip_rect())), inner, a.gain_db, 190);
            }
            if c.name.is_empty() { song.media(&a.media).map(|m| std::path::Path::new(&m.path).file_stem().unwrap_or_default().to_string_lossy().into_owned()).unwrap_or_default() } else { c.name.clone() }
        }
    };
    let shown = Rect::from_min_max(pos2(title.left().max(body.left()) + 5.0, title.top()), pos2(title.right() - 3.0, title.bottom()));
    text_in(p, shown, &if tag.is_empty() { name } else { format!("{tag}{name}") }, 10.5, on_color(col));
    if picked || open {
        parts::outline(p, rect, 4.0, if picked { 2.0 } else { 1.0 }, if picked { pal.pick(Color32::WHITE, Color32::from_gray(20)) } else { ink });
    }
}

/// 音符を小さく描く
fn notes_in(p: &egui::Painter, n: &lemonteavideo_song::NotesClip, r: Rect, at: Tick, s: &Span, body: Rect, col: Color32) {
    if n.list.is_empty() || r.height() < 4.0 {
        return;
    }
    let (lo, hi) = n.list.iter().fold((127u8, 0u8), |a, n| (a.0.min(n.key), a.1.max(n.key)));
    let (lo, hi) = (lo as f32 - 1.0, (hi as f32 + 1.0).max(lo as f32 + 11.0));
    let k = r.height() / (hi - lo + 1.0);
    let mut mesh = egui::Mesh::default();
    for (t, len, x) in n.played() {
        let (a, b) = (body.left() + s.x((at + t) as f64), body.left() + s.x((at + t + len) as f64));
        if b < body.left() || a > body.right() || mesh.indices.len() > 60_000 {
            continue;
        }
        let y = r.bottom() - (x.key as f32 - lo + 1.0) * k;
        mesh.add_colored_rect(Rect::from_min_max(pos2(a, y), pos2((b - 0.5).max(a + 1.0).min(r.right()), y + k.max(1.5))), if x.mute { alpha(col, 70) } else { col });
    }
    p.with_clip_rect(r.intersect(p.clip_rect())).add(Shape::mesh(mesh));
}

/// 波形を描く（テンポが動く所では区切って）
#[allow(clippy::too_many_arguments)]
fn wave_in(p: &egui::Painter, c: &Clip, a: &AudioClip, w: &lemonteavideo_media::wave::Wave, start: f64, r: Rect, map: &TimeMap, s: &Span, body: Rect, song: &Song, col: Color32) {
    let (from, to) = (s.t(0.0).max(c.at as f64), s.t(body.width()).min(c.end(map) as f64));
    if to <= from || r.height() < 4.0 {
        return;
    }
    let mut cuts: Vec<f64> = vec![from];
    for (k, t) in song.tempo.iter().enumerate() {
        cuts.push(t.at as f64);
        if t.ramp && let Some(n) = song.tempo.get(k + 1) {
            let mut x = t.at + TICKS;
            while x < n.at {
                cuts.push(x as f64);
                x += TICKS;
            }
        }
    }
    cuts.push(to);
    cuts.retain(|t| (from..=to).contains(t));
    cuts.sort_by(f64::total_cmp);
    let head = map.secs(c.at as f64);
    let gain = 10f64.powf(a.gain_db / 20.0) as f32;
    let ch = w.channels.min(2);
    let p = p.with_clip_rect(r.intersect(body).intersect(p.clip_rect()));
    for v in cuts.windows(2).filter(|v| v[1] - v[0] > 0.0) {
        let at = |t: f64| (start + map.secs(t) - head) * w.rate as f64;
        let x = |t: f64| body.left() + s.x(t);
        for i in 0..ch {
            let h = r.height() / ch as f32;
            let lane = Rect::from_min_max(pos2(x(v[0]), r.top() + h * i as f32), pos2(x(v[1]), r.top() + h * (i + 1) as f32));
            lemonteavideo_ui::wave::paint(&p, lane, w, i, (at(v[0]), at(v[1])), None, gain, &|_| col);
        }
    }
}

fn fades(p: &egui::Painter, c: &Clip, a: &AudioClip, r: Rect, map: &TimeMap, s: &Span, body: Rect) {
    let (t0, t1) = (map.secs(c.at as f64), map.secs(c.end(map) as f64));
    for (secs, out) in [(a.fade_in, false), (a.fade_out, true)] {
        // クリップより長いフェードは、クリップの長さに詰めて鳴る
        let secs = secs.min(t1 - t0);
        // 1 画素に満たない多角形は、描くと上下に長く尖るので、分ける数を幅に合わせ、見えないほど短いフェードは描かない
        let wide = (s.x(map.tick(if out { t1 } else { t0 + secs })) - s.x(map.tick(if out { t1 - secs } else { t0 }))).abs();
        if secs <= 0.0 || wide < 1.5 {
            continue;
        }
        let n = (wide as usize).clamp(1, 16);
        let pts: Vec<Pos2> = (0..=n)
            .map(|i| {
                let f = i as f64 / n as f64;
                let t = if out { t1 - secs + secs * f } else { t0 + secs * f };
                let g = if out { (f * std::f64::consts::FRAC_PI_2).cos() } else { (f * std::f64::consts::FRAC_PI_2).sin() };
                pos2(body.left() + s.x(map.tick(t)), r.bottom() - r.height() * g as f32)
            })
            .collect();
        for w in pts.windows(2) {
            p.add(Shape::convex_polygon(vec![pos2(w[0].x, r.top()), pos2(w[1].x, r.top()), w[1], w[0]], alpha(Color32::BLACK, 100), Stroke::NONE));
        }
        p.add(Shape::line(pts, Stroke::new(1.0, alpha(Color32::WHITE, 160))));
    }
}

/// 上の行: くり返し・小節・場面・コード
fn top(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, map: &TimeMap, time: Rect, lines: &[(Tick, u8)]) {
    let pal = Pal::of(ui);
    let s = cx.view.span;
    let row = |y: f32, h: f32| Rect::from_min_size(pos2(time.left(), time.top() + y), vec2(time.width(), h));
    let (cy, bars, sec, cho) = (row(0.0, CYCLE), row(CYCLE, BARS), row(CYCLE + BARS, ROW), row(CYCLE + BARS + ROW, ROW));
    let p = ui.painter_at(time);
    p.rect_filled(cy, 0.0, pal.gray(20));
    p.rect_filled(bars, 0.0, pal.gray(36));
    p.rect_filled(sec, 0.0, pal.gray(29));
    p.rect_filled(cho, 0.0, pal.gray(33));
    // くり返しの範囲
    if let Some((a, b)) = cx.view.cycle {
        let r = Rect::from_min_max(pos2(time.left() + s.x(a as f64), cy.top() + 1.0), pos2(time.left() + s.x(b as f64), cy.bottom() - 1.0));
        let c = if cx.view.cycle_on { Color32::from_rgb(240, 190, 60) } else { pal.gray(90) };
        p.rect_filled(r, 2.0, c);
        if cx.view.cycle_on {
            p.rect_filled(Rect::from_min_max(pos2(r.left(), bars.top()), pos2(r.right(), bars.bottom())), 0.0, alpha(c, 34));
        }
    }
    let r = ui.interact(cy, Id::unique("cycle-strip"), Sense::click_and_drag()).on_hover_text(tr!("ドラッグで、くり返す範囲を決める。クリックで、くり返しのオン・オフ"));
    if r.drag_started()
        && let Some(o) = ui.input(|i| i.pointer.press_origin())
    {
        let t = s.t(o.x - time.left());
        cx.view.drag = Drag::Cycle { from: snap(map, t, cx.view.snap.step(&s, map, t as Tick)) };
    }
    if r.clicked() && cx.view.cycle.is_some() {
        cx.view.cycle_on = !cx.view.cycle_on;
    }
    // 小節の番号
    let mut last = -1e9;
    for (t, k) in lines {
        let x = time.left() + s.x(*t as f64);
        let top = if *k == 0 { bars.top() + 4.0 } else { bars.bottom() - if *k == 1 { 6.0 } else { 3.0 } };
        p.line_segment([pos2(x, top), pos2(x, bars.bottom())], Stroke::new(1.0, pal.gray(if *k == 0 { 110 } else { 80 })));
        if *k == 0 && x - last > 30.0 {
            last = x;
            p.text(pos2(x + 4.0, bars.top() + 3.0), Align2::LEFT_TOP, format!("{}", map.bar_beat(*t).0 + 1), FontId::proportional(11.0), pal.text_weak());
        }
    }
    let r = ui.interact(bars, Id::unique("bar-strip"), Sense::click_and_drag());
    if (r.drag_started() || r.clicked())
        && let Some(o) = r.interact_pointer_pos()
    {
        cx.seek(s.t(o.x - time.left()).max(0.0));
        cx.view.drag = Drag::Seek;
    }
    strips::scenes(ui, cx, song, map, sec);
    strips::chords(ui, cx, song, map, cho);
    p.line_segment([cho.left_bottom(), cho.right_bottom()], Stroke::new(1.0, pal.gray(16)));
}

/// 左の見出し
fn heads(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, rows: &Rows, head: Rect, body: Rect) {
    let pal = Pal::of(ui);
    let p = ui.painter_at(head);
    p.rect_filled(head, 0.0, pal.gray(33));
    let area = Rect::from_min_max(pos2(head.left(), body.top()), head.max);
    // 上の角: 合わせる間隔・行の名前
    let corner = Rect::from_min_max(head.min, pos2(head.right(), body.top()));
    let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(corner.min + vec2(6.0, 4.0), vec2(HEAD - 12.0, 26.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let tip = tr!("タイムラインで動かすときに合わせる間隔: クリップ・コード・場面・くり返しの範囲・オートメーションの点\n「自動」は、拡大に合わせて変わります (コードは拍、場面は小節より細かくはしません)\nCtrl を押している間は、合わせません");
    snap_picker(&mut c, "arrange-snap", &mut cx.view.snap, tip);
    icons_toggle(&mut c, Icon::Follow, &mut cx.view.follow, tr!("再生位置を追いかける"));
    if icons::button_narrow(&mut c, Icon::ZoomFit, false, tr!("全体を表示")).clicked() {
        cx.view.fit = true;
    }
    let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(corner.min + vec2(6.0, CYCLE + BARS + 4.0), vec2(HEAD - 60.0, 28.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.spacing_mut().item_spacing.x = 3.0;
    let cut = tr!("カットツール (C)\nクリックした所で分ける\nなぞった所を切り取る (残りは動きません)\nShift: 全部のトラックを一度に\nCtrl: 合わせる間隔に関係なく、好きな所で\n(V か Esc で、選ぶ道具に戻る)");
    let draw = tr!("描く (B): オートメーションの段を、なぞった形の曲線にする\nShift: まっすぐな線\n押すだけ: 点を 1 つ\n右クリック: 手ぶれ補正の強さ\nペンなら、選ぶ道具のままでも描けます\n(V か Esc で、選ぶ道具に戻る)");
    for (h, i, tip) in [(Hand::Select, Icon::Select, tr!("選ぶ (V): クリップを選ぶ・動かす・長さや音量を変える")), (Hand::Cut, Icon::Razor, cut), (Hand::Draw, Icon::Brush, draw)] {
        let b = icons::button_narrow(&mut c, i, cx.view.hand == h, tip);
        if b.clicked() {
            cx.view.hand = h;
        }
        if h == Hand::Draw {
            let mut s = cx.view.smooth;
            b.context_menu(|ui| crate::curve::steady_ui(ui, &mut s));
            cx.view.set_smooth(s);
        }
    }
    icons_toggle(&mut c, Icon::List, &mut cx.view.scenes, tr!("場面の一覧 (押すと、その場面へ移る)"));
    for (i, t) in [tr!("場面"), tr!("コード")].into_iter().enumerate() {
        p.text(pos2(head.right() - 8.0, corner.top() + CYCLE + BARS + ROW * (i as f32 + 0.5)), Align2::RIGHT_CENTER, t, FontId::proportional(10.5), pal.text_weak());
    }
    for &(i, y, h) in &rows.list {
        let r = Rect::from_min_size(pos2(head.left(), y), vec2(HEAD, h));
        if r.bottom() < area.top() || r.top() > area.bottom() {
            continue;
        }
        track_head(ui, cx, song, i, r, area);
    }
    let tall = cx.view.autos.h;
    for &(i, k, y) in rows.lanes.iter().filter(|l| l.2 < area.bottom() && l.2 + tall > area.top()) {
        let r = Rect::from_min_size(pos2(head.left(), y), vec2(HEAD, tall));
        autos::head(ui, cx, song, &song.tracks[i], k, r, area, track_color(&song.tracks[i], i));
    }
    // 足すボタン
    let r = Rect::from_min_size(pos2(head.left() + 8.0, rows.end + 8.0), vec2(HEAD - 16.0, 30.0));
    if area.contains(r.min) {
        let mut c = ui.new_child(UiBuilder::new().max_rect(r));
        c.set_clip_rect(area);
        c.menu_button(format!("+ {}", tr!("トラックを足す")), |ui| crate::sounds::add_menu(ui, cx));
    }
    p.line_segment([head.right_top(), head.right_bottom()], Stroke::new(1.0, pal.gray(16)));
}

pub fn snap_picker(ui: &mut egui::Ui, id: &str, v: &mut crate::view::Snap, tip: &str) {
    egui::ComboBox::from_id_salt(id)
        .width(96.0)
        .selected_text(tf!("合わせる: {}", v.label()))
        .truncate()
        .show_ui(ui, |ui| {
            for (s, _) in crate::view::SNAPS {
                ui.selectable_value(v, s, s.label());
            }
        })
        .response
        .on_hover_text(tip);
}

fn icons_toggle(ui: &mut egui::Ui, i: Icon, v: &mut bool, tip: &str) {
    if icons::button_narrow(ui, i, *v, tip).clicked() {
        *v = !*v;
    }
}

const MUTE: Color32 = Color32::from_rgb(235, 110, 90);
const SOLO: Color32 = Color32::from_rgb(245, 200, 70);
const CUE: Color32 = Color32::from_rgb(110, 190, 250);

/// ミュート・ソロ・自分だけ のボタン
pub fn switches(ui: &mut egui::Ui, cx: &mut Cx, t: &Track) {
    let c = &t.channel;
    let set = |cx: &mut Cx, change: ChannelChange| {
        cx.doc.apply(Op::SetChannel { track: t.id.clone(), change });
    };
    if parts::toggle(ui, "M", c.mute, MUTE, tr!("ミュート: 鳴らさない")).clicked() {
        set(cx, ChannelChange { mute: Some(!c.mute), ..Default::default() });
    }
    let solo = parts::toggle(ui, "S", c.solo, SOLO, tr!("ソロ: これだけを鳴らす (Ctrl+クリックで、ほかのソロを外す)"));
    if solo.clicked() {
        if ui.input(|i| i.modifiers.command) {
            let ops = cx.doc.song().tracks.iter().filter(|x| x.channel.solo != (x.id == t.id)).map(|x| Op::SetChannel { track: x.id.clone(), change: ChannelChange { solo: Some(x.id == t.id), ..Default::default() } }).collect();
            cx.doc.apply_all(ops);
        } else {
            set(cx, ChannelChange { solo: Some(!c.solo), ..Default::default() });
        }
    }
    let (rect, r) = ui.allocate_exact_size(vec2(20.0, 18.0), Sense::click());
    parts::paint_toggle(ui, rect, "", c.cue, CUE, &r);
    icons::paint_at(ui.painter(), rect.center(), 12.0, Icon::Headphones, if c.cue { on_color(CUE) } else { Pal::of(ui).gray(190) });
    if r.on_hover_text(tr!("自分だけに流す: ガイドメロディーなど。マスターにも、書き出しにも入りません")).clicked() {
        set(cx, ChannelChange { cue: Some(!c.cue), ..Default::default() });
    }
}

fn track_head(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, i: usize, r: Rect, area: Rect) {
    let pal = Pal::of(ui);
    let t = song.tracks[i].clone();
    let col = track_color(&t, i);
    let on = cx.doc.track.as_ref() == Some(&t.id);
    let seen = r.intersect(area);
    let bg = ui.interact(seen, Id::unique(("track-head", &t.id)), Sense::click_and_drag());
    let p = ui.painter_at(area);
    p.rect_filled(r.with_max_y(r.bottom() - 1.0), 0.0, pal.gray(if on { 62 } else { 44 }));
    p.rect_filled(Rect::from_min_size(r.min, vec2(5.0, r.height() - 1.0)), 0.0, col);
    if bg.clicked() || bg.secondary_clicked() || bg.drag_started() {
        cx.doc.track = Some(t.id.clone());
        cx.view.fx = None;
    }
    if bg.drag_started_by(egui::PointerButton::Primary) {
        cx.view.drag = Drag::Order { id: t.id.clone() };
    }
    if bg.double_clicked() {
        cx.view.rename = Some((format!("track:{}", t.id), t.name.clone()));
    }
    bg.context_menu(|ui| track_menu(ui, cx, song, &t));
    // 名前
    let y = r.top() + 12.0;
    icons::paint_at(&p, pos2(r.left() + 18.0, y), 14.0, kind_icon(&t), pal.gray(200));
    let wide = if t.kind == TrackKind::Audio || cx.view.rec.hand.as_deref() == Some(&t.id) { 93.0 } else { 70.0 };
    let name = Rect::from_min_max(pos2(r.left() + 30.0, y - 9.0), pos2(r.right() - wide - 10.0, y + 9.0));
    text_in(&p, name, if t.name.is_empty() { crate::doc::kind_name(t.kind) } else { &t.name }, 12.5, pal.text());
    let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.right() - wide - 4.0, y - 9.0), vec2(wide, 18.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.set_clip_rect(area);
    c.spacing_mut().item_spacing.x = 3.0;
    crate::song_rec::target(&mut c, cx, &t);
    switches(&mut c, cx, &t);
    // 音量と、音の大きさ
    if r.height() >= 46.0 {
        let mut c = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.left() + 10.0, r.top() + 25.0), vec2(22.0, 18.0))));
        c.set_clip_rect(area);
        autos::button(&mut c, cx, &t);
        let line = Rect::from_min_max(pos2(r.left() + 42.0, r.top() + 27.0), pos2(r.right() - 48.0, r.top() + 41.0));
        // オートメーションで動いている間は、その値を見せる
        let now = cx.now();
        let moving = autos::gain(&t, now);
        let s = ui.interact(line.intersect(area), Id::unique(("track-gain", &t.id)), Sense::click_and_drag()).on_hover_text(if moving.is_some() { tr!("音量は、オートメーションで動いています。直すには、トラックの「A」で段を出してください") } else { tr!("音量: 左右にドラッグ (Shift で細かく)") });
        let mut g = moving.unwrap_or(t.channel.gain_db);
        if s.dragged() && moving.is_none() {
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            g = parts::place_db(parts::db_place(g) + (s.drag_delta().x / line.width()) as f64 * fine);
            g = if g.abs() < 0.12 && fine == 1.0 { 0.0 } else { g };
            cx.doc.live("gain", vec![Op::SetChannel { track: t.id.clone(), change: ChannelChange { gain_db: Some(g), ..Default::default() } }]);
        }
        if s.drag_stopped() {
            cx.doc.end_drag();
        }
        let mid = line.center().y;
        p.rect_filled(Rect::from_min_max(pos2(line.left(), mid - 1.5), pos2(line.right(), mid + 1.5)), 1.5, pal.gray(24));
        let x = line.left() + line.width() * parts::db_place(g) as f32;
        p.rect_filled(Rect::from_min_max(pos2(line.left(), mid - 1.5), pos2(x, mid + 1.5)), 1.5, alpha(col, 190));
        p.circle_filled(pos2(x, mid), 5.5, pal.gray(if s.hovered() || s.dragged() { 225 } else { 185 }));
        p.text(pos2(r.right() - 6.0, mid), Align2::RIGHT_CENTER, parts::db_text(g), FontId::proportional(10.5), pal.text_weak());
    }
    // 録るときのマイク
    if r.height() >= HEIGHT.0 && crate::song_rec::has_mic(cx, song, &t) {
        let top = r.top() + 43.0;
        crate::song_rec::mic(ui, cx, &t, Rect::from_min_max(pos2(r.left() + 10.0, top), pos2(r.right() - 6.0, (r.bottom() - 7.0).min(top + 18.0))), area);
    }
    if let Some(l) = cx.levels.get(&t.id) {
        parts::meter(&p, pal, Rect::from_min_max(pos2(r.left() + 5.0, r.bottom() - 6.0), pos2(r.right(), r.bottom() - 1.0)), l, false);
    }
    // 下の縁で高さを変える
    let e = ui.interact(Rect::from_min_max(pos2(r.left(), r.bottom() - 4.0), pos2(r.right(), r.bottom() + 2.0)).intersect(area), Id::unique(("track-height", &t.id)), Sense::click_and_drag());
    if e.hovered() || e.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if e.drag_started() {
        cx.view.drag = Drag::Height { id: t.id.clone() };
    }
}

pub fn track_menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Arc<Track>) {
    if ui.button(tr!("名前を変える...")).clicked() {
        cx.view.rename = Some((format!("track:{}", t.id), t.name.clone()));
        ui.close();
    }
    ui.menu_button(tr!("色"), |ui| {
        if let Some(c) = parts::color_menu(ui) {
            cx.doc.apply(Op::SetTrack { id: t.id.clone(), name: None, color: Some(c), source: None, fixed: None, index: None });
        }
    });
    if ui.button(tr!("複製")).clicked() {
        // プラグインの画面で触ったばかりのものも、写しに入れる
        crate::plugs::settle(cx);
        cx.doc.track = Some(t.id.clone());
        let name = cx.doc.fresh_name(&t.name);
        let now = cx.doc.song().track(&t.id).cloned().unwrap_or_else(|| t.clone());
        cx.doc.add_track(Track { name, ..(*now).clone() });
        ui.close();
    }
    if t.kind != TrackKind::Bus
        && ui.button(tr!("クリップを全部選ぶ")).clicked()
    {
        cx.doc.clips = t.clips.iter().map(|c| c.id.clone()).collect();
        ui.close();
    }
    if t.slicer().is_some() && ui.button(tr!("切り分ける画面を開く")).clicked() {
        crate::slicer_ui::show_track(cx, &t.id);
        ui.close();
    }
    ui.separator();
    if ui.button(if cx.view.autos.of(&t.id).is_empty() { tr!("オートメーションの段を出す") } else { tr!("オートメーションの段をしまう") }).clicked() {
        cx.view.autos.toggle(t);
        ui.close();
    }
    ui.menu_button(tr!("トラックを足す"), |ui| crate::sounds::add_menu(ui, cx));
    if ui.button(tr!("トラックを消す")).clicked() {
        // 取り消したときに、プラグインの画面で触ったばかりのものも戻るように
        crate::plugs::settle(cx);
        cx.doc.apply(Op::RemoveTracks { ids: vec![t.id.clone()] });
        ui.close();
    }
    let _ = song;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::{Editor, Media};

    fn check(c: &Clip, ops: Vec<Op>, e: &mut Editor) -> Clip {
        e.apply_all(ops).unwrap();
        let v = (**e.song().clip(&c.id).unwrap()).clone();
        e.undo();
        v
    }

    /// くり返すクリップの左の端をどこへ動かしても、鳴る音は前と同じ所に。左へ伸ばすと、同じ間隔で増える
    #[test]
    fn the_left_edge_of_a_loop_keeps_every_note() {
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track::default(), index: None }).unwrap().created[0].clone();
        let mut c = Clip::notes(TICKS * 8, TICKS * 16, vec![Note::new(0, TICKS, 36, 90), Note::new(TICKS, TICKS, 38, 90), Note::new(TICKS * 3, TICKS / 2, 42, 90)]);
        if let Body::Notes(n) = &mut c.body {
            n.cycle = Some(TICKS * 4);
            n.controls.insert("cc1".into(), Arc::new(vec![lemonteavideo_song::Point::new(0, 0.0), lemonteavideo_song::Point::new(TICKS * 2, 100.0)]));
        }
        let id = e.apply(Op::AddClips { track: t, clips: vec![c] }).unwrap().created[0].clone();
        let c = (**e.song().clip(&id).unwrap()).clone();
        let map = e.song().map();
        let heard = |c: &Clip| c.as_notes().unwrap().played().map(|(a, l, n)| (c.at + a, l, n.key)).collect::<std::collections::BTreeSet<_>>();
        // 曲の頭から、同じ間隔でくり返したもの
        let full = heard(&{ let mut c = c.clone(); if let Body::Notes(n) = &mut c.body { (c.at, n.len) = (0, TICKS * 24); } c });
        for to in [0, TICKS, TICKS * 4, TICKS * 7, TICKS * 8, TICKS * 9, TICKS * 12, TICKS * 13 + 100, TICKS * 23] {
            let v = check(&c, trim_left(&c, to, &map), &mut e);
            let want: std::collections::BTreeSet<_> = full.iter().filter(|n| n.0 + n.1 > to).map(|n| if n.0 < to { (to, n.0 + n.1 - to, n.2) } else { *n }).collect();
            assert_eq!((v.at, v.end(&map), heard(&v)), (to, TICKS * 24, want), "{to}");
            // 値の動きも、同じ所で同じ値
            let n = v.as_notes().unwrap();
            let m = n.moves(&n.controls["cc1"]);
            for at in [TICKS * 13 + 1000, TICKS * 21 + 500].into_iter().filter(|a| *a > to) {
                let want = 100.0 * (((at % (TICKS * 4)) as f64 / (TICKS * 2) as f64).min(1.0));
                assert!((lemonteavideo_song::value_at(&m, (at - v.at) as f64).unwrap() - want).abs() < 1.0, "{to} {at}");
            }
        }
        // 曲の頭の、とても短いクリップでも落ちない
        let mut s = c.clone();
        (s.at, s.body) = (0, Body::Notes(lemonteavideo_song::NotesClip { len: TICKS / 32, ..Default::default() }));
        assert!(!trim_left(&s, 10, &map).is_empty());
    }

    /// 小節の中の、コードのない所
    #[test]
    fn a_chord_fills_the_space_that_is_left() {
        let mut s = Song::default();
        let map = s.map();
        let c = |at: Tick, len: Tick| lemonteavideo_song::ChordAt { at, len, chord: lemonteavideo_song::Chord::parse("C").unwrap() };
        assert_eq!(strips::gap(&s, &map, TICKS * 5), (TICKS * 4, TICKS * 8));
        s.chords = vec![c(0, TICKS * 6)];
        assert_eq!(strips::gap(&s, &map, TICKS * 7), (TICKS * 6, TICKS * 8));
        s.chords = vec![c(TICKS * 6, TICKS * 2)];
        assert_eq!(strips::gap(&s, &map, TICKS * 5), (TICKS * 4, TICKS * 6));
    }

    #[test]
    fn trimming_keeps_the_sound_in_place() {
        let mut e = Editor::new(Song::default());
        let t = e.apply(Op::AddTrack { track: Track::default(), index: None }).unwrap().created[0].clone();
        let id = e.apply(Op::AddClips { track: t, clips: vec![Clip::notes(TICKS * 4, TICKS * 8, vec![Note::new(0, TICKS * 2, 60, 90), Note::new(TICKS * 4, TICKS, 62, 90)])] }).unwrap().created[0].clone();
        let c = (**e.song().clip(&id).unwrap()).clone();
        let map = e.song().map();
        let at = |c: &Clip| c.as_notes().unwrap().list.iter().map(|n| (c.at + n.at, n.len, n.key)).collect::<Vec<_>>();
        // 縮める: 掛かっていた音は、残りだけ鳴る
        let v = check(&c, trim_left(&c, TICKS * 5, &map), &mut e);
        assert_eq!((v.at, v.end(&map), at(&v)), (TICKS * 5, TICKS * 12, vec![(TICKS * 5, TICKS, 60), (TICKS * 8, TICKS, 62)]));
        // 伸ばす
        let v = check(&c, trim_left(&c, 0, &map), &mut e);
        assert_eq!((v.at, at(&v)), (0, at(&c)));
        let v = check(&c, trim_right(&c, TICKS * 6, &map, e.song()), &mut e);
        assert_eq!(v.end(&map), TICKS * 6);
        // 音声: 素材の頭より前・終わりより後ろには伸ばせない
        let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let m = e.apply(Op::AddMedia { media: Media { path: "a.wav".into(), secs: 4.0, ..Default::default() } }).unwrap().created[0].clone();
        let id = e.apply(Op::AddClips { track: t, clips: vec![Clip::audio(TICKS * 8, AudioClip::new(&m, 1.0, 2.0))] }).unwrap().created[0].clone();
        let c = (**e.song().clip(&id).unwrap()).clone();
        let song = e.song().clone();
        let v = check(&c, trim_left(&c, 0, &map), &mut e);
        assert_eq!((v.at, v.as_audio().unwrap().from, v.as_audio().unwrap().secs), (TICKS * 6, 0.0, 3.0));
        let v = check(&c, trim_right(&c, TICKS * 100, &map, &song), &mut e);
        assert_eq!((v.as_audio().unwrap().from, v.as_audio().unwrap().secs), (1.0, 3.0));
        assert_eq!(fit_bpm(&c, c.as_audio().unwrap(), &map), 120.0);
    }

    /// 音声のトラックが 2 つある曲の画面
    struct Screen {
        ctx: egui::Context,
        cx: Cx,
        body: Rect,
        time: f64,
    }

    impl Screen {
        /// `clips` は、置くトラック・始まりの拍・長さの拍（120 bpm）
        fn new(clips: &[(usize, i64, i64)]) -> Screen {
            let mut doc = crate::doc::Doc::new(Song::default(), None);
            let track = Track { kind: TrackKind::Audio, ..Default::default() };
            let t = doc.apply_all(vec![Op::AddTrack { track: track.clone(), index: None }, Op::AddTrack { track, index: None }]).unwrap().created;
            let m = doc.apply(Op::AddMedia { media: lemonteavideo_song::Media { path: "none.wav".into(), secs: 60.0, rate: 48000, ..Default::default() } }).unwrap().created[0].clone();
            for (k, at, len) in clips {
                doc.apply(Op::AddClips { track: t[*k].clone(), clips: vec![Clip::audio(at * TICKS, AudioClip::new(&m, 2.0, *len as f64 / 2.0))] }).unwrap();
            }
            let player = crate::player::Player::new(doc.song(), None, 0.5, crate::player::Ahead::Normal, true);
            let mut cx = Cx::new(doc, player);
            cx.view.fit = false;
            cx.view.snap = crate::view::Snap::Len(TICKS);
            let mut s = Screen { ctx: egui::Context::default(), cx, body: Rect::NOTHING, time: 0.0 };
            s.frame(vec![], Default::default());
            s.frame(vec![], Default::default());
            s
        }

        fn frame(&mut self, events: Vec<egui::Event>, m: egui::Modifiers) {
            let events = [vec![egui::Event::ModifiersChanged(m)], events].concat();
            self.time += 0.02;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 500.0))), time: Some(self.time), events, focused: true, ..Default::default() };
            let (cx, body) = (&mut self.cx, &mut self.body);
            self.ctx.run_ui(input, |ui| *body = show(ui, cx)).textures_delta.clear();
        }

        fn button(&mut self, pos: Pos2, pressed: bool, modifiers: egui::Modifiers) {
            self.frame(vec![egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }], modifiers);
        }

        /// `a` で押して、`b` で放す。`times` 回
        fn drag(&mut self, a: Pos2, b: Pos2, m: egui::Modifiers, times: usize) {
            self.frame(vec![egui::Event::PointerMoved(a)], m);
            self.frame(vec![], m);
            for _ in 0..times {
                self.button(a, true, m);
                if a != b {
                    self.frame(vec![egui::Event::PointerMoved(a + (b - a) / 2.0)], m);
                    self.frame(vec![egui::Event::PointerMoved(b)], m);
                }
                self.button(b, false, m);
            }
            self.frame(vec![], Default::default());
            self.time += 1.0;
        }

        /// トラック `k` のクリップの中の、`t` 拍目の、波形の所の高さ `v`（0 = 下、1 = 上）
        fn at(&self, k: usize, t: f64, v: f64) -> Pos2 {
            let y = self.body.top() + k as f32 * HEIGHT.0;
            let r = inside(Rect::from_min_max(pos2(0.0, y + 1.0), pos2(100.0, y + HEIGHT.0 - 2.0)));
            pos2(self.body.left() + self.cx.view.span.x(t * TICKS as f64), r.bottom() - r.height() * v as f32)
        }

        /// トラック `k` のクリップの、始まりと終わりの拍
        fn spans(&self, k: usize) -> Vec<(f64, f64)> {
            let s = self.cx.doc.song();
            let map = s.map();
            s.tracks[k].clips.iter().map(|c| (c.at as f64 / TICKS as f64, c.end(&map) as f64 / TICKS as f64)).collect()
        }

        fn gains(&self) -> Vec<f64> {
            self.cx.doc.song().tracks.iter().flat_map(|t| &t.clips).map(|c| c.as_audio().unwrap().gain_db).collect()
        }
    }

    const NONE: egui::Modifiers = egui::Modifiers::NONE;

    #[test]
    fn the_volume_line_covers_all_gains() {
        for g in [MIN_DB, -60.0, -12.0, 0.0, 6.0, 12.0, 20.0, MOST] {
            assert!((place_gain(gain_place(g)) - g).abs() < 1e-9, "{g}");
        }
        assert!(place_gain(9.0) == MOST && (gain_place(24.0) - 1.22).abs() < 1e-9);
    }

    /// クリップの上のつまみを上下に引くと、音量が変わる
    #[test]
    fn the_volume_is_dragged_on_the_clip() {
        let mut s = Screen::new(&[(0, 4, 8), (1, 4, 8)]);
        let ids: Vec<String> = s.cx.doc.song().tracks.iter().map(|t| t.clips[0].id.clone()).collect();
        let zero = gain_place(0.0);
        let handle = |s: &Screen, k: usize, db: f64| {
            let (top, low) = (s.at(k, 8.0, 1.0), s.at(k, 8.0, 0.0));
            pos2(top.x, gain_y(Rect::from_min_max(top, low), db))
        };
        // 選んでいなくても、乗せればつかめる。下へ 16 画素で -9 dB（長さの下限 100 画素のうち、0.16）
        let a = handle(&s, 0, 0.0);
        s.drag(a, a + vec2(0.0, 16.0), NONE, 1);
        assert_eq!((s.gains(), s.cx.doc.clips.len()), (vec![-9.0, 0.0], 1));
        // 1 回の取り消しで戻る。クリップは動いていない
        assert_eq!(s.cx.doc.undo(false).as_deref(), Some("クリップの変更"));
        assert_eq!((s.gains(), s.spans(0)), (vec![0.0, 0.0], vec![(4.0, 12.0)]));
        // 0 dB の近くでは、ちょうど 0 に止まる
        s.drag(a, a + vec2(0.0, 30.0), NONE, 1);
        let low = s.gains()[0];
        assert!((-20.0..-15.0).contains(&low), "{low}");
        let a = handle(&s, 0, low);
        let up = ((zero - gain_place(low)) * RUN as f64) as f32;
        s.drag(a, a - vec2(0.0, up + 0.4), NONE, 1);
        assert_eq!(s.gains()[0], 0.0);
        // いくつか選んで動かすと、間の差はそのまま。+12 dB より上へも
        s.cx.doc.apply(Op::SetClips { clips: vec![ClipChange { id: ids[1].clone(), gain_db: Some(-6.0), ..Default::default() }] });
        s.cx.doc.clips = ids.iter().cloned().collect();
        let a = handle(&s, 0, 0.0);
        s.drag(a, a - vec2(0.0, 33.0), NONE, 1);
        assert!(s.gains()[0] == 18.0 && s.gains()[1] == 12.0, "{:?}", s.gains());
        // Shift で細かく
        let a = handle(&s, 1, 12.0);
        s.drag(a, a + vec2(0.0, 11.0), egui::Modifiers::SHIFT, 1);
        assert!((s.gains()[1] - 10.8).abs() < 0.11 && (s.gains()[0] - s.gains()[1] - 6.0).abs() < 1e-9, "{:?}", s.gains());
        // カットツールの間は、つまみに触らない
        s.cx.view.hand = Hand::Cut;
        let (before, a) = (s.gains(), handle(&s, 1, s.gains()[1]));
        s.drag(a, a + vec2(0.0, 20.0), NONE, 1);
        assert_eq!(s.gains()[..1], before[..1]);
    }

    /// フェードのつまみも、選んでいないクリップでつかめる
    #[test]
    fn a_fade_can_be_dragged_without_selecting() {
        let mut s = Screen::new(&[(0, 4, 8), (1, 4, 8)]);
        let top = |s: &Screen, t: f64| pos2(s.at(0, t, 0.0).x, s.body.top() + 6.0);
        s.drag(top(&s, 11.9), top(&s, 10.0), NONE, 1);
        s.drag(top(&s, 4.1), top(&s, 5.0), NONE, 1);
        let c = s.cx.doc.song().tracks[0].clips[0].clone();
        let a = c.as_audio().unwrap();
        assert!((a.fade_out - 1.0).abs() < 0.03 && (a.fade_in - 0.5).abs() < 0.03, "{} {}", a.fade_in, a.fade_out);
        assert_eq!(s.spans(0), [(4.0, 12.0)]);
    }

    /// カットツール: 押した所で分ける。なぞった所を切り取る
    #[test]
    fn the_cut_tool_splits_and_cuts_away() {
        let mut s = Screen::new(&[(0, 4, 8), (1, 2, 12)]);
        s.cx.view.hand = Hand::Cut;
        let at = |s: &Screen, k: usize, t: f64| s.at(k, t, 0.5);
        // 近い拍で分ける。ダブルクリックしても、1 回だけ
        s.drag(at(&s, 0, 6.2), at(&s, 0, 6.2), NONE, 1);
        assert_eq!((s.spans(0), s.spans(1)), (vec![(4.0, 6.0), (6.0, 12.0)], vec![(2.0, 14.0)]));
        s.cx.doc.undo(false);
        s.drag(at(&s, 0, 6.2), at(&s, 0, 6.2), NONE, 2);
        assert_eq!(s.spans(0), [(4.0, 6.0), (6.0, 12.0)]);
        // なぞった所がなくなって、残りは動かない。1 回の取り消しで戻る
        s.drag(at(&s, 0, 8.1), at(&s, 0, 9.8), NONE, 1);
        assert_eq!(s.spans(0), [(4.0, 6.0), (6.0, 8.0), (10.0, 12.0)]);
        assert_eq!(s.cx.doc.undo(false).as_deref(), Some("いらない所を切り取る"));
        assert_eq!(s.spans(0), [(4.0, 6.0), (6.0, 12.0)]);
        // 右から左へなぞっても、クリップの外まで行っても
        s.drag(at(&s, 0, 9.1), at(&s, 0, 4.2), NONE, 1);
        assert_eq!(s.spans(0), [(4.0, 6.0), (9.0, 12.0)]);
        s.drag(at(&s, 0, 10.9), at(&s, 0, 15.0), NONE, 1);
        assert_eq!(s.spans(0), [(4.0, 6.0), (9.0, 11.0)]);
        // Shift で、全部のトラックを
        s.drag(at(&s, 1, 5.1), at(&s, 1, 5.1), egui::Modifiers::SHIFT, 1);
        assert_eq!((s.spans(0), s.spans(1)), (vec![(4.0, 5.0), (5.0, 6.0), (9.0, 11.0)], vec![(2.0, 5.0), (5.0, 14.0)]));
        s.drag(at(&s, 1, 9.9), at(&s, 1, 12.1), egui::Modifiers::SHIFT, 1);
        assert_eq!((s.spans(0), s.spans(1)), (vec![(4.0, 5.0), (5.0, 6.0), (9.0, 10.0)], vec![(2.0, 5.0), (5.0, 10.0), (12.0, 14.0)]));
        // Ctrl で、好きな所
        let free = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        s.drag(at(&s, 1, 7.4), at(&s, 1, 7.4), free, 1);
        assert!((s.spans(1)[1].1 - 7.4).abs() < 0.02, "{:?}", s.spans(1));
        // 選んだものを切ると、選んだ全部を
        s.cx.doc.clips = s.cx.doc.song().tracks.iter().flat_map(|t| &t.clips).map(|c| c.id.clone()).collect();
        let before = (s.spans(0).len(), s.spans(1).len());
        s.drag(at(&s, 0, 9.4), at(&s, 0, 9.6), free, 1);
        assert_eq!((s.spans(0).len(), s.spans(1).len()), (before.0 + 1, before.1 + 1));
        // 途中で Esc を押すと、やめる
        let (a, b, before) = (at(&s, 1, 5.5), at(&s, 1, 6.5), s.spans(1));
        s.frame(vec![egui::Event::PointerMoved(a)], NONE);
        s.button(a, true, NONE);
        s.frame(vec![egui::Event::PointerMoved(b)], NONE);
        assert!(matches!(s.cx.view.drag, Drag::Cut { .. }));
        s.frame(vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: NONE }], NONE);
        s.button(b, false, NONE);
        assert_eq!(s.spans(1), before);
    }

    /// 端の近くや、合わせる間隔より短いクリップでも、切る線がクリップの中に出る
    #[test]
    fn the_cut_stays_inside_the_clip() {
        let mut s = Screen::new(&[(0, 4, 4)]);
        let map = s.cx.doc.map();
        let mut c = s.cx.doc.song().tracks[0].clips[0].as_ref().clone();
        c.at += TICKS / 4;
        let t = |x: f64| (x * TICKS as f64) as Tick;
        let at = |s: &Screen, c: &Clip, x: f64, free: bool| cut_at(&s.cx, &map, c, x * TICKS as f64, free);
        assert_eq!((at(&s, &c, 4.3, false), at(&s, &c, 6.6, false), at(&s, &c, 8.2, false), at(&s, &c, 6.6, true)), (t(5.0), t(7.0), t(8.0), t(6.6)));
        s.cx.view.snap = crate::view::Snap::Bar;
        assert_eq!(at(&s, &c, 6.6, false), t(8.0));
        if let Body::Audio(a) = &mut c.body {
            a.secs = 1.0;
        }
        assert_eq!(at(&s, &c, 5.1, false), t(5.1));
    }

    /// コードのブロックを動かす・端を引く。重なった所は、動かしたものが残る
    #[test]
    fn chords_are_moved_and_stretched() {
        use crate::view::Snap;
        let mut s = Screen::new(&[]);
        let chord = |at: i64, c: &str| lemonteavideo_song::ChordAt { at: at * TICKS, len: 4 * TICKS, chord: lemonteavideo_song::Chord::parse(c).unwrap() };
        s.cx.doc.apply(Op::SetChords { chords: vec![chord(0, "C"), chord(4, "G"), chord(12, "Am")], from: None, to: None });
        s.frame(vec![], NONE);
        let list = |s: &Screen| s.cx.doc.song().chords.iter().map(|c| (c.chord.name(false), c.at as f64 / TICKS as f64, c.len as f64 / TICKS as f64)).collect::<Vec<_>>();
        let of = |v: &[(&str, f64, f64)]| v.iter().map(|x| (x.0.to_string(), x.1, x.2)).collect::<Vec<_>>();
        let at = |s: &Screen, t: f64| pos2(s.body.left() + s.cx.view.span.x(t * TICKS as f64), s.body.top() - ROW / 2.0);
        let px = vec2(3.0, 0.0);
        let first = of(&[("C", 0.0, 4.0), ("G", 4.0, 4.0), ("Am", 12.0, 4.0)]);
        // 押しただけでは動かない
        s.drag(at(&s, 5.0), at(&s, 5.0), NONE, 1);
        assert_eq!(list(&s), first);
        let try_it = |s: &mut Screen, a: Pos2, b: Pos2, m: egui::Modifiers, want: &[(&str, f64, f64)]| {
            s.drag(a, b, m, 1);
            assert_eq!(list(s), of(want));
            // 1 回の取り消しで戻る
            s.cx.doc.undo(false);
            s.frame(vec![], NONE);
            assert_eq!(list(s), first);
        };
        let (a, b) = (at(&s, 5.0), at(&s, 9.1));
        try_it(&mut s, a, b, NONE, &[("C", 0.0, 4.0), ("G", 8.0, 4.0), ("Am", 12.0, 4.0)]);
        // 前のコードに重ねると、前のコードが縮む。隠れると、なくなる
        let b = at(&s, 2.9);
        try_it(&mut s, a, b, NONE, &[("C", 0.0, 2.0), ("G", 2.0, 4.0), ("Am", 12.0, 4.0)]);
        let b = at(&s, 1.0);
        try_it(&mut s, a, b, NONE, &[("G", 0.0, 4.0), ("Am", 12.0, 4.0)]);
        // Alt で写す
        let b = at(&s, 9.0);
        try_it(&mut s, a, b, egui::Modifiers::ALT, &[("C", 0.0, 4.0), ("G", 4.0, 4.0), ("G", 8.0, 4.0), ("Am", 12.0, 4.0)]);
        // 端: 次のコードの手前まで伸ばす・重ねる・縮める（なくならない）
        let end = at(&s, 8.0) - px;
        let b = at(&s, 10.2);
        try_it(&mut s, end, b, NONE, &[("C", 0.0, 4.0), ("G", 4.0, 6.0), ("Am", 12.0, 4.0)]);
        let b = at(&s, 14.0);
        try_it(&mut s, end, b, NONE, &[("C", 0.0, 4.0), ("G", 4.0, 10.0), ("Am", 14.0, 2.0)]);
        let b = at(&s, 1.0);
        try_it(&mut s, end, b, NONE, &[("C", 0.0, 4.0), ("G", 4.0, 1.0), ("Am", 12.0, 4.0)]);
        let (a2, b) = (at(&s, 12.0) + px, at(&s, 10.0));
        try_it(&mut s, a2, b, NONE, &[("C", 0.0, 4.0), ("G", 4.0, 4.0), ("Am", 10.0, 6.0)]);
        let b = at(&s, 30.0);
        try_it(&mut s, a2, b, NONE, &[("C", 0.0, 4.0), ("G", 4.0, 4.0), ("Am", 15.0, 1.0)]);
        // 間隔が広いと、内側へ少し引いたときに近い線が外側にあることがある。そのときは伸びない（隣のコードを消さない）
        s.cx.view.snap = Snap::Bar;
        s.cx.doc.apply(Op::SetChords { chords: vec![lemonteavideo_song::ChordAt { len: 2 * TICKS, ..chord(4, "G") }, lemonteavideo_song::ChordAt { len: 2 * TICKS, ..chord(6, "F") }], from: Some(4 * TICKS), to: Some(8 * TICKS) });
        s.frame(vec![], NONE);
        let two = list(&s);
        for (a, by) in [(at(&s, 6.0) - px, -0.3), (at(&s, 6.0) + px, 0.3)] {
            let b = pos2(a.x + by * s.cx.view.span.px as f32, a.y);
            s.drag(a, b, NONE, 1);
            assert_eq!(list(&s), two, "{by}");
            s.cx.doc.end_drag();
        }
        while list(&s) != first {
            s.cx.doc.undo(false).unwrap();
        }
        s.frame(vec![], NONE);
        // 曲の頭の、いちばん短いコードも、もう一度伸ばせる
        s.cx.view.snap = Snap::Len(TICKS);
        s.cx.doc.apply(Op::SetChords { chords: vec![lemonteavideo_song::ChordAt { len: TICKS / 8, ..chord(0, "C") }], from: Some(0), to: Some(4 * TICKS) });
        s.frame(vec![], NONE);
        let (a2, b) = (at(&s, 0.125) - vec2(0.8, 0.0), at(&s, 3.0));
        s.drag(a2, b, NONE, 1);
        assert_eq!(list(&s)[0], ("C".to_string(), 0.0, 3.0));
        while list(&s) != first {
            s.cx.doc.undo(false).unwrap();
        }
        s.frame(vec![], NONE);
        // 「合わせる」のとおりに。Ctrl で、好きな所に
        s.cx.view.snap = Snap::Len(TICKS * 2);
        let b = at(&s, 8.3);
        try_it(&mut s, a, b, NONE, &[("C", 0.0, 4.0), ("G", 8.0, 4.0), ("Am", 12.0, 4.0)]);
        s.drag(a, at(&s, 5.5), egui::Modifiers { ctrl: true, command: true, ..Default::default() }, 1);
        assert!((list(&s)[1].1 - 4.5).abs() < 0.05, "{:?}", list(&s));
        s.cx.doc.undo(false);
        // 「自動」は、どんなに拡大しても、拍より細かくしない
        s.cx.view.snap = Snap::Auto;
        s.cx.view.span.px = 90.0;
        let (a, b) = (at(&s, 5.0), at(&s, 6.2));
        try_it(&mut s, a, b, NONE, &[("C", 0.0, 4.0), ("G", 5.0, 4.0), ("Am", 12.0, 4.0)]);
        // 何もない所のダブルクリックで書く。「合わせる」で間隔を決めてあれば、その長さに
        for (snap, t, from, len) in [(Snap::Auto, 10.5, 8.0, 4.0), (Snap::Len(TICKS * 2), 10.5, 10.0, 2.0), (Snap::Len(TICKS / 4), 9.3, 9.25, 1.0)] {
            s.cx.view.snap = snap;
            let p = at(&s, t);
            s.drag(p, p, NONE, 2);
            let (what, _) = s.cx.view.rename.take().unwrap();
            let tick: Tick = what.strip_prefix("chord:").unwrap().parse().unwrap();
            assert!(strips::write_chord(&mut s.cx, tick, "F") && !strips::write_chord(&mut s.cx, tick, "どれみ"));
            assert_eq!(list(&s)[2], ("F".to_string(), from, len));
            assert!(strips::write_chord(&mut s.cx, tick, ""));
            assert_eq!(list(&s), first);
        }
    }

    /// 場面: 好きな名前を付ける・始まりを動かす（隣は越えない）・押すと移る
    #[test]
    fn scenes_are_named_and_moved() {
        use crate::view::Snap;
        use lemonteavideo_song::{Section, SectionKind};
        let mut s = Screen::new(&[(0, 0, 60)]);
        (s.cx.view.snap, s.cx.view.span.px) = (Snap::Auto, 20.0);
        let scene = |at: i64, kind| Section { at: at * TICKS, kind, name: String::new() };
        s.cx.doc.apply(Op::SetSections { sections: vec![scene(0, SectionKind::Intro), scene(16, SectionKind::Verse), scene(32, SectionKind::Solo)] });
        s.frame(vec![], NONE);
        let list = |s: &Screen| s.cx.doc.song().sections.iter().map(|x| (x.at / TICKS, x.kind, x.name.clone())).collect::<Vec<_>>();
        let starts = |s: &Screen| list(s).iter().map(|x| x.0).collect::<Vec<_>>();
        let at = |s: &Screen, t: f64| pos2(s.body.left() + s.cx.view.span.x(t * TICKS as f64), s.body.top() - ROW * 1.5);
        let (a, b) = (at(&s, 18.0), at(&s, 25.0));
        // 押すと、場面の頭へ
        s.drag(a, a, NONE, 1);
        assert_eq!((s.cx.now(), starts(&s)), ((16 * TICKS) as f64, vec![0, 16, 32]));
        // 「自動」では小節に合わせる。隣の場面は越えない
        s.drag(a, b, NONE, 1);
        assert_eq!(starts(&s), [0, 24, 32]);
        s.cx.doc.undo(false);
        for (to, want) in [(38.0, 28), (1.0, 4)] {
            let b = at(&s, to);
            s.drag(a, b, NONE, 1);
            assert_eq!(starts(&s), [0, want, 32]);
            s.cx.doc.undo(false);
            s.frame(vec![], NONE);
        }
        s.cx.view.snap = Snap::Len(TICKS);
        let b = at(&s, 15.0);
        s.drag(a, b, NONE, 1);
        assert_eq!(starts(&s), [0, 13, 32]);
        s.cx.doc.undo(false);
        // 隣が小節の途中にあっても、「自動」なら小節の頭に
        let all = s.cx.doc.song().sections.clone();
        let mut odd = all.clone();
        odd[0].at = 13 * TICKS;
        s.cx.doc.apply(Op::SetSections { sections: odd });
        (s.cx.view.snap, _) = (Snap::Auto, s.frame(vec![], NONE));
        let (a2, b) = (at(&s, 18.0), at(&s, 10.0));
        s.drag(a2, b, NONE, 1);
        assert_eq!(starts(&s), [13, 16, 32]);
        s.cx.doc.apply(Op::SetSections { sections: all });
        s.frame(vec![], NONE);
        // ダブルクリックで名前を変える。種類は、名前から分かれば合わせる
        s.drag(a, a, NONE, 2);
        assert_eq!(s.cx.view.rename.take(), Some((format!("section:{}", 16 * TICKS), "A メロ".into())));
        for (at, name, want) in [(16, "サビ 2", (16, SectionKind::Chorus, "サビ 2")), (16, " 語り ", (16, SectionKind::Chorus, "語り")), (16, "", (16, SectionKind::Chorus, "")), (16, "B メロ", (16, SectionKind::PreChorus, ""))] {
            strips::name_scene(&mut s.cx, at * TICKS, name);
            assert_eq!(list(&s)[1], (want.0, want.1, want.2.to_string()));
        }
        // 何もない所（新しい曲）にも。空なら作らない
        strips::name_scene(&mut s.cx, 48 * TICKS, "");
        assert_eq!(list(&s).len(), 3);
        strips::name_scene(&mut s.cx, 48 * TICKS, "転調");
        assert_eq!(list(&s)[3], (48, SectionKind::Verse, "転調".to_string()));
        // 一覧から移ると、見えていない所でも、タイムラインが動く
        s.cx.view.span.px = 200.0;
        s.cx.view.aim = Some(48 * TICKS);
        s.frame(vec![], NONE);
        let x = s.cx.view.span.x((48 * TICKS) as f64);
        assert!(s.cx.view.aim.is_none() && (0.0..s.body.width() * 0.5).contains(&x), "{x}");
    }

    /// マイクの行は、録音に使うトラックだけに。押すと、選ぶ窓を開く
    #[test]
    fn the_microphone_is_chosen_on_the_track() {
        let mut s = Screen::new(&[(1, 4, 8)]);
        let t: Vec<Arc<Track>> = s.cx.doc.song().tracks.clone();
        let song = s.cx.doc.song().clone();
        assert!(crate::song_rec::has_mic(&s.cx, &song, &t[0]) && !crate::song_rec::has_mic(&s.cx, &song, &t[1]));
        let row = |s: &Screen, k: usize| pos2(s.body.left() - 100.0, s.body.top() + k as f32 * HEIGHT.0 + 49.0);
        for (k, open) in [(1, None), (0, Some(t[0].id.clone())), (0, None)] {
            let p = row(&s, k);
            s.drag(p, p, NONE, 1);
            assert_eq!(s.cx.view.rec.pick.as_ref().map(|p| p.0.clone()), open, "{k}");
        }
        // 録音する先にすると、伴奏のトラックにも出る
        s.cx.view.rec.target = Some(t[1].id.clone());
        let p = row(&s, 1);
        s.drag(p, p, NONE, 1);
        assert_eq!(s.cx.view.rec.pick.as_ref().map(|p| p.0.clone()), Some(t[1].id.clone()));
    }
}

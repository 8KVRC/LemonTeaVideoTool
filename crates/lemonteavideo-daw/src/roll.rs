//! ピアノロール: 開いている音符のクリップを、縦が高さ・横が時間のマス目で直す。下の欄は、強さと値の動き。
//!
//! - ホイールは縦、Shift で横、Ctrl で横の拡大、Alt で縦の拡大
//! - 音階（調）とコードの音は、背景の色で分かるようにする

use crate::arrange::snap_picker;
use crate::curve::{self, Act, Look, Midi, Mode, Range};
use crate::parts::{self, alpha, mix, on_color, text_in, track_color};
use crate::view::{Cx, RollDrag, Span, Tool, grid, snap, snap_down};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};
use lemonteavideo_i18n::{nt, tf, tr};
use lemonteavideo_song::edit::{ClipChange, NoteChange};
use lemonteavideo_song::model::{Clip, NotesClip, Track};
use lemonteavideo_song::{Note, Op, Point, Song, TICKS, Tick, TimeMap, theory, theory_names};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::BTreeSet;

const BAR: f32 = 32.0;
pub const RULER: f32 = 18.0;
const EDGE: f32 = 6.0;

/// 下の欄に出せるもの: (名前, 画面の名前, 一番下, 一番上, はじめ)
pub const LANES: [(&str, &str, f64, f64, f64); 9] = [
    ("vel", nt!("音の強さ"), 0.0, 127.0, 100.0),
    ("bend", nt!("ピッチベンド"), -1.0, 1.0, 0.0),
    ("cc1", nt!("モジュレーション (CC1)"), 0.0, 127.0, 0.0),
    ("cc11", nt!("エクスプレッション (CC11)"), 0.0, 127.0, 127.0),
    ("cc7", nt!("音量 (CC7)"), 0.0, 127.0, 127.0),
    ("cc10", nt!("左右 (CC10)"), 0.0, 127.0, 64.0),
    ("cc64", nt!("ペダル (CC64)"), 0.0, 127.0, 0.0),
    ("cc74", nt!("明るさ (CC74)"), 0.0, 127.0, 64.0),
    ("pressure", nt!("押し込み"), 0.0, 127.0, 0.0),
];

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Left,
    Body,
    Right,
}

pub struct Place {
    pub grid: Rect,
    pub keys: Rect,
    pub lane: Rect,
    pub span: Span,
    /// 上端の高さ（鍵の番号。ドラムのマス目では、上から数えた行）と、1 つの高さ
    pub top: f32,
    pub h: f32,
    /// ドラムのマス目の行（上から。空なら、全部の鍵が並ぶピアノロール）と、マスの幅
    pub rows: Vec<u8>,
    pub cell: Tick,
}

impl Place {
    /// ドラムのマス目か
    pub fn cells(&self) -> bool {
        !self.rows.is_empty()
    }

    pub fn row(&self, key: u8) -> f32 {
        if self.cells() {
            // 出していない行は、見えない所へ
            return self.rows.iter().position(|k| *k == key).map_or(-1e6, |i| self.grid.top() + (i as f32 - self.top) * self.h);
        }
        self.grid.top() + (self.top - key as f32 - 1.0) * self.h
    }

    fn key(&self, y: f32) -> u8 {
        if self.cells() {
            return self.rows[self.depth(y).floor().clamp(0.0, (self.rows.len() - 1) as f32) as usize];
        }
        (self.top - (y - self.grid.top()) / self.h).floor().clamp(0.0, 127.0) as u8
    }

    /// マス目の、`y` にある行の楽器（行の外なら None）
    pub fn inside(&self, y: f32) -> Option<u8> {
        let i = self.depth(y).floor();
        if i < 0.0 { None } else { self.rows.get(i as usize).copied() }
    }

    /// 縦の位置（スクロールしても変わらない数）と、その逆
    fn depth(&self, y: f32) -> f32 {
        let d = (y - self.grid.top()) / self.h;
        if self.cells() { self.top + d } else { self.top - d }
    }

    fn y_of(&self, depth: f32) -> f32 {
        self.grid.top() + self.h * if self.cells() { depth - self.top } else { self.top - depth }
    }

    /// 上へ行くほど大きい、行の番号（ピアノロールでは、鍵の番号）と、その逆・行の数
    fn line(&self, key: u8) -> i32 {
        if self.cells() { self.rows.iter().position(|k| *k == key).map_or(0, |i| (self.rows.len() - 1 - i) as i32) } else { key as i32 }
    }

    fn of_line(&self, line: i32) -> u8 {
        if self.cells() { self.rows[(self.rows.len() as i32 - 1 - line).clamp(0, self.rows.len() as i32 - 1) as usize] } else { line.clamp(0, 127) as u8 }
    }

    fn lines(&self) -> i32 {
        if self.cells() { self.rows.len() as i32 } else { 128 }
    }

    pub fn x(&self, t: f64) -> f32 {
        self.grid.left() + self.span.x(t)
    }

    pub fn t(&self, x: f32) -> f64 {
        self.span.t(x - self.grid.left())
    }

    pub fn note(&self, at: Tick, n: &Note) -> Rect {
        let (a, b) = (self.x((at + n.at) as f64), self.x((at + n.at + n.len) as f64));
        let y = self.row(n.key);
        if self.cells() {
            // 長さは見ない: どの音も、マス 1 つの幅
            let w = (self.cell as f64 / self.span.per()) as f32;
            return Rect::from_min_size(pos2(a + 1.0, y + 1.0), vec2((w - 2.0).max(3.0), self.h - 2.0));
        }
        Rect::from_min_max(pos2(a, y + 0.5), pos2((b - 0.5).max(a + 2.0), y + self.h - 0.5))
    }
}

fn hit(p: &Place, at: Tick, n: &NotesClip, q: Pos2) -> Option<(usize, Zone)> {
    n.list.iter().enumerate().rev().find_map(|(i, x)| {
        let r = p.note(at, x);
        r.contains(q).then(|| {
            let e = if p.cells() { 0.0 } else { EDGE.min(r.width() / 3.0) };
            (i, if q.x > r.right() - e { Zone::Right } else if q.x < r.left() + e { Zone::Left } else { Zone::Body })
        })
    })
}

/// 鍵 1 つの高さの範囲
pub const KEY_H: (f32, f32) = (6.0, 34.0);

pub fn show(ui: &mut egui::Ui, cx: &mut Cx) {
    let Some((track, clip)) = cx.doc.opened() else {
        ui.centered_and_justified(|ui| {
            ui.label(egui::RichText::new(tr!("楽器のトラックの上でダブルクリックすると、クリップができて、ここで音符を書けます。歌などの音声のクリップを選ぶと、1 音ずつ直せます")).weak());
        });
        return;
    };
    // 音声のクリップなら、音単位の編集
    let Some(n) = clip.as_notes() else { return crate::voice::show(ui, cx) };
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let index = song.track_index(&track.id).unwrap_or(0);
    let col = parts::parse_color(&clip.color).unwrap_or(track_color(&track, index));
    toolbar(ui, cx, &song, &map, &clip, n);
    let all = ui.available_rect_before_wrap();
    ui.allocate_rect(all, Sense::hover());
    let full = crate::bars::inside(all);
    if full.height() < 60.0 {
        return;
    }
    let drums = track.is_drums();
    // ドラムのマス目
    let cells = drums && cx.view.drums.on;
    let rows = if cells { crate::drums::rows(cx, n) } else { vec![] };
    let side = if cells { crate::drums::SIDE } else if drums { 132.0 } else { 58.0 };
    let lane_h = cx.view.lane_h.clamp(24.0, (full.height() - 90.0).max(24.0));
    let ruler = Rect::from_min_max(pos2(full.left() + side, full.top()), pos2(full.right(), full.top() + RULER));
    let grid_r = Rect::from_min_max(pos2(ruler.left(), ruler.bottom()), pos2(full.right(), full.bottom() - lane_h - 4.0));
    let keys = Rect::from_min_max(pos2(full.left(), grid_r.top()), pos2(grid_r.left(), grid_r.bottom()));
    let lane = Rect::from_min_max(pos2(grid_r.left(), full.bottom() - lane_h), full.max);
    // 開いたときに、中身が見える所へ
    if cx.view.roll_fit.as_ref() != Some(&clip.id) {
        cx.view.roll_fit = Some(clip.id.clone());
        cx.view.roll.fit(clip.at as f64, clip.end(&map) as f64, grid_r.width());
        cx.view.roll.px = cx.view.roll.px.clamp(if cells { 88.0 } else { 24.0 }, 220.0);
        cx.view.roll.left = clip.at as f64 - (grid_r.width() as f64 * 0.03).min(24.0) * cx.view.roll.per();
        crate::drums::fit(cx, grid_r.height(), rows.len());
        let mid = if n.list.is_empty() { if drums { 44.0 } else { 64.0 } } else { let (a, b) = n.list.iter().fold((127, 0), |a, n| (a.0.min(n.key), a.1.max(n.key))); (a as f32 + b as f32) / 2.0 };
        cx.view.roll_top = mid + grid_r.height() / cx.view.key_h / 2.0 + 1.0;
    }
    let whole = grid_r.union(keys).union(ruler).union(lane);
    if cells {
        crate::drums::wheel(ui, cx, whole, grid_r);
        crate::drums::hold(cx, grid_r.height(), rows.len());
    } else {
        wheel(ui, cx, whole, grid_r);
    }
    let shown = grid_r.height() / cx.view.key_h;
    cx.view.roll_top = cx.view.roll_top.clamp(shown.min(128.0), 128.0);
    // 再生位置を追いかける
    let now = cx.now();
    // 弾いて録っている間は、クリップの終わりを越えても追いかけて、弾いた鍵が見えるようにする
    let taking = cx.view.rec.live.as_ref().is_some_and(|l| l.notes && l.track == track.id);
    // ステップ入力で進んだときも
    let stepped = std::mem::take(&mut cx.view.stepped);
    if taking || stepped {
        let x = cx.view.roll.x(now);
        if !(0.0..grid_r.width() * 0.96).contains(&x) {
            cx.view.roll.left = now - grid_r.width() as f64 * 0.04 * cx.view.roll.per();
        }
        if let Some(d) = cx.view.midi.down.iter().rfind(|d| d.track == track.id).filter(|_| !cells && shown > 6.0) {
            let k = d.key as f32;
            cx.view.roll_top = cx.view.roll_top.clamp((k + 3.0).min(128.0), (k + shown - 2.0).max(shown.min(128.0)));
        }
    }
    if cx.view.follow && cx.player.playing() && matches!(cx.view.roll_drag, RollDrag::None) && cx.view.grab.is_none() {
        let x = cx.view.roll.x(now);
        if !(0.0..grid_r.width() * 0.96).contains(&x) && (clip.at as f64..clip.end(&map) as f64).contains(&now) {
            cx.view.roll.left = now - grid_r.width() as f64 * 0.04 * cx.view.roll.per();
        }
    }
    let count = rows.len();
    cx.view.drums.grid = grid_r;
    let (top_, h) = if cells { (cx.view.drums.top, cx.view.drums.h) } else { (cx.view.roll_top, cx.view.key_h) };
    let p = Place { grid: grid_r, keys, lane, span: cx.view.roll, top: top_, h, rows, cell: crate::drums::step(cx, &map, clip.at) };
    let lines = grid(&map, &p.span, grid_r.width());
    if cells {
        crate::drums::paint(ui, cx, &p, &clip, n, &map, col);
    } else {
        back(ui, &song, &p, &clip, &map, &lines, drums);
        ghosts(ui, &song, &p, &clip, &map, drums);
        notes(ui, cx, &p, &clip, n, col);
    }
    playing_now(ui, cx, &map, &track, &p, now);
    top(ui, cx, &map, ruler, &p, &clip, &lines);
    if cells {
        crate::drums::names(ui, cx, &p, &track, &clip, n);
    } else {
        key_side(ui, cx, &song, &p, &track, drums);
    }
    input(ui, cx, &song, &map, &track, &clip, n, &p, drums);
    lane_part(ui, cx, &map, &clip, n, &p, col, &lines);
    let (across, down) = crate::bars::strips(ui, all, grid_r.left(), grid_r.top());
    if crate::bars::time(ui, "roll-hbar", across, &mut cx.view.roll, clip.end(&map).max(song.end(&map)) as f64) {
        cx.view.roll.fit(clip.at as f64, clip.end(&map) as f64, grid_r.width());
    }
    let down = down.with_max_y(grid_r.bottom());
    if cells {
        crate::bars::rows(ui, down, &mut cx.view.drums, count);
    } else {
        crate::bars::keys(ui, "roll-vbar", down, &mut cx.view, KEY_H, 14.0);
    }
    // 欄の高さを変える
    let s = ui.interact(Rect::from_min_max(pos2(full.left(), grid_r.bottom()), pos2(full.right(), lane.top())), Id::unique("roll-split"), Sense::drag());
    if s.hovered() || s.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if s.dragged() {
        cx.view.lane_h = lane_h - s.drag_delta().y;
    }
    let x = p.x(now);
    if grid_r.x_range().contains(x) {
        let c = Color32::from_rgb(255, 90, 80);
        ui.painter_at(full).line_segment([pos2(x, ruler.top()), pos2(x, full.bottom())], Stroke::new(1.5, c));
    }
}

/// 弾いて録っている間の、押したままの鍵（離すと、音符になる）
fn playing_now(ui: &egui::Ui, cx: &Cx, map: &TimeMap, track: &Track, p: &Place, now: f64) {
    let Some(l) = cx.view.rec.live.as_ref().filter(|l| l.notes && l.track == track.id && l.count.is_none()) else { return };
    let q = ui.painter_at(p.grid);
    for d in cx.view.midi.down.iter().filter(|d| d.track == track.id) {
        let from = map.tick((map.secs(now) - crate::midi_in::since(d.at)).max(map.secs(l.from as f64)));
        let r = Rect::from_min_max(pos2(p.x(from.min(now)), p.row(d.key) + 0.5), pos2(p.x(now).max(p.x(from.min(now)) + 3.0), p.row(d.key) + p.h - 0.5));
        q.rect_filled(r, 2.0, crate::gear::RED);
    }
}

pub fn wheel(ui: &mut egui::Ui, cx: &mut Cx, area: Rect, g: Rect) {
    let Some(at) = ui.ctx().pointer_hover_pos().filter(|q| ui.rect_contains_pointer(area) && area.contains(*q)) else { return };
    let (s, zoom, m) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers));
    if zoom != 1.0 {
        let k = 1.25f64.powf((zoom as f64).ln() / 0.2);
        cx.view.roll.zoom((at.x - g.left()).clamp(0.0, g.width().max(0.0)), k);
    } else if m.alt && s != egui::Vec2::ZERO {
        // 高さの拡大: ポインターの所の鍵を動かさずに
        let v = if s.y != 0.0 { s.y } else { s.x };
        let k = cx.view.roll_top - (at.y - g.top()) / cx.view.key_h;
        cx.view.key_h = (cx.view.key_h * 1.12f32.powf(v / 40.0)).clamp(KEY_H.0, KEY_H.1);
        cx.view.roll_top = k + (at.y - g.top()) / cx.view.key_h;
    } else if m.shift || s.x != 0.0 {
        cx.view.roll.scroll(-(s.x + s.y) * 2.0);
    } else if s.y != 0.0 {
        cx.view.roll_top += s.y / cx.view.key_h * 1.5;
    }
}

fn toolbar(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, clip: &Clip, n: &NotesClip) {
    let track = cx.doc.opened().map(|x| x.0);
    let drums = track.as_ref().is_some_and(|t| t.is_drums());
    let kit = track.as_ref().and_then(|t| t.slicer()).map(|p| p.as_ref());
    let cells = drums && cx.view.drums.on;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), BAR), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(BAR);
        ui.add_space(6.0);
        if drums {
            crate::drums::tools(ui, cx, map, clip, n);
        }
        for (t, i, lane, tip) in [
            (Tool::Draw, Icon::Brush, tr!("下の欄 (ベンドや CC): なぞって曲線を描く。Shift で、まっすぐな線。右クリックで、手ぶれ補正の強さ"), if cells { tr!("描く (B): マスを押すと音を置く。もう一度押すと消える。横になぞると続けて") } else { tr!("描く (B): 何もない所で音符を書く。音符はドラッグで動かし、端で長さを変える") }),
            (Tool::Select, Icon::Select, tr!("下の欄 (ベンドや CC): 点を打つ・動かす"), tr!("選ぶ (V): 何もない所からドラッグすると、囲んで選ぶ")),
            (Tool::Erase, Icon::Eraser, tr!("下の欄 (ベンドや CC): なぞった所の点を消す"), tr!("消す (E): なぞった音符を消す")),
        ] {
            if icons::button(ui, i, cx.view.tool == t, &format!("{tip}\n{lane}")).clicked() {
                cx.view.tool = t;
            }
        }
        if cx.view.midi.ready {
            let tip = tr!("ステップ入力: 曲を止めたまま、MIDI キーボードで弾いた音符を、再生位置から 1 つずつ並べます。長さは、右の「合わせる」の間隔です (「自動」と「合わせない」のときは、最後に描いた音符の長さ)。\n同時に押した音は和音になり、離すと次へ進みます。ペダルを踏むと、休符の分だけ進みます");
            if icons::button(ui, Icon::Piano, cx.view.midi.step, tip).clicked() {
                cx.view.midi.step = !cx.view.midi.step;
            }
        }
        ui.separator();
        snap_picker(ui, "roll-snap", &mut cx.view.roll_snap, tr!("動かすときに合わせる間隔。Ctrl を押している間は、合わせません"));
        ui.menu_button(tr!("そろえる"), |ui| {
            ui.label(egui::RichText::new(tr!("始まりを、上の「合わせる」の間隔 (自動なら 1/16) に近づけます (選んでいなければ全部)")).small().weak());
            for (k, t) in [(1.0, tr!("ぴったり (Q)")), (0.75, "75%"), (0.5, "50%")] {
                if ui.button(t).clicked() {
                    quantize(cx, map, k, false);
                    ui.close();
                }
            }
            if ui.button(tr!("長さもそろえる")).clicked() {
                quantize(cx, map, 1.0, true);
                ui.close();
            }
        });
        // マス目では、高さの代わりに行（楽器）で考える
        let pitch = |ui: &mut egui::Ui, cx: &mut Cx| ui.menu_button(tr!("音の高さ"), |ui| {
            for (d, t) in [(12, tr!("1 オクターブ上へ (Shift+↑)")), (1, tr!("半音上へ (↑)")), (-1, tr!("半音下へ (↓)")), (-12, tr!("1 オクターブ下へ (Shift+↓)"))] {
                if ui.button(t).clicked() {
                    shift(cx, d, 0);
                    ui.close();
                }
            }
            if ui.button(tr!("調の音に合わせる")).clicked() {
                to_scale(cx, song, clip.at);
                ui.close();
            }
        });
        if !cells {
            pitch(ui, cx);
        }
        ui.separator();
        let v: Vec<&Note> = n.list.iter().filter(|x| cx.doc.notes.contains(&x.id)).collect();
        if v.is_empty() {
            ui.label(egui::RichText::new(tf!("{} 個の音符", n.list.len())).weak());
        } else {
            let flat = song.key_at(clip.at + v[0].at).flats();
            let keys: Vec<(u8, f64)> = v.iter().map(|x| (x.key, x.len as f64)).collect();
            let kinds: BTreeSet<u8> = v.iter().map(|x| x.key % 12).collect();
            let name = if drums { if kinds_of(&v) == 1 { crate::drums::name(kit, v[0].key) } else { String::new() } } else if v.len() == 1 { theory::shown(v[0].key, flat) } else if kinds.len() > 1 { theory::detect(&keys).map_or(String::new(), |c| c.name(flat)) } else { String::new() };
            ui.label(tf!("{} 個を選択中 {name}", v.len()));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            egui::ComboBox::from_id_salt("roll-lane").width(170.0).selected_text(LANES.iter().find(|l| l.0 == cx.view.lane).map_or("", |l| lemonteavideo_i18n::tr(l.1))).show_ui(ui, |ui| {
                for l in LANES {
                    let on = n.controls.contains_key(l.0);
                    let t = lemonteavideo_i18n::tr(l.1);
                    if ui.selectable_label(cx.view.lane == l.0, if on { format!("{t} *") } else { t.to_string() }).clicked() {
                        cx.view.lane = l.0.into();
                    }
                }
            });
            ui.label(egui::RichText::new(tr!("下の欄")).weak());
        });
    });
}

/// 音の種類の数（ドラムでは、楽器の数）
fn kinds_of(v: &[&Note]) -> usize {
    v.iter().map(|x| x.key).collect::<BTreeSet<u8>>().len()
}

/// 選んでいる音符（なければ全部）
pub fn targets(cx: &Cx) -> Option<(String, Tick, Vec<Note>)> {
    let (_, c) = cx.doc.opened()?;
    let n = c.as_notes()?;
    let all = cx.doc.notes.is_empty();
    Some((c.id.clone(), c.at, n.list.iter().filter(|x| all || cx.doc.notes.contains(&x.id)).cloned().collect()))
}

pub fn quantize(cx: &mut Cx, map: &TimeMap, strength: f64, lengths: bool) {
    let Some((clip, at, v)) = targets(cx) else { return };
    let song = cx.doc.song().clone();
    let Some((track, c)) = song.tracks.iter().find_map(|t| Some((t, t.clips.iter().find(|c| c.id == clip)?))) else { return };
    let Some(n) = c.as_notes() else { return };
    // 終わりの手前の音は、そろえると、鳴らない所（クリップの終わりちょうど）に来ることがある。
    // くり返すもの（くり返しの範囲で録ったものも）なら、頭の音。くり返しの範囲の頭が、このクリップにないなら、そのまま。ほかは次の小節の頭の音なので、クリップを伸ばす
    enum Over {
        /// くり返しの頭（クリップの中の位置）と長さ
        Head(Tick, Tick),
        Stay,
        Grow,
    }
    let over = match (n.cycle.filter(|k| *k > 0), cx.view.cycle.filter(|r| cx.view.cycle_on && r.1 == c.end(map))) {
        (Some(k), _) => Over::Head(0, k),
        (None, Some(r)) if r.0 >= c.at && r.1 > r.0 => Over::Head(r.0 - c.at, r.1 - r.0),
        (None, Some(_)) => Over::Stay,
        (None, None) => Over::Grow,
    };
    let (last, mut end) = (n.cycle.unwrap_or(n.len), 0);
    let set = v
        .iter()
        .map(|x| {
            let t = at + x.at;
            // （「自動」の間隔は拡大で変わるので、そろえるときは 1/16 に決める）
            let step = if cx.view.roll_snap == crate::view::Snap::Auto { TICKS / 4 } else { cx.view.roll_snap.step(&cx.view.roll, map, t) };
            let to = t as f64 + (snap(map, t as f64, step) - t) as f64 * strength;
            let len = if lengths { ((x.len as f64 / step as f64).round() as Tick).max(1) * step } else { x.len };
            let mut to = (to.round() as Tick - at).max(0);
            if x.at < last && to >= last {
                match over {
                    Over::Head(a, k) => to = a + (to - a) % k,
                    Over::Stay => to = x.at,
                    Over::Grow => end = end.max(to + len),
                }
            }
            NoteChange { id: x.id, at: Some(to), len: Some(len), ..Default::default() }
        })
        .collect();
    let mut ops = vec![Op::EditNotes { clip: clip.clone(), add: vec![], set, remove: vec![] }];
    ops.extend(grow(c, n, n.len, room(track, c, n, map), map, end));
    cx.doc.apply_all(ops);
}

/// 高さ（半音）と時刻をずらす
pub fn shift(cx: &mut Cx, keys: i32, ticks: Tick) {
    let Some((clip, _, v)) = targets(cx) else { return };
    let (lo, hi) = v.iter().fold((127i32, 0i32), |a, n| (a.0.min(n.key as i32), a.1.max(n.key as i32)));
    if v.is_empty() || lo + keys < 0 || hi + keys > 127 {
        return;
    }
    let d = ticks.max(-v.iter().map(|n| n.at).min().unwrap_or(0));
    // ドラムのマス目では、上下の行の楽器へ
    if keys != 0 && crate::drums::shown(cx) {
        let Some((t, c)) = cx.doc.opened() else { return };
        let Some(set) = c.as_notes().and_then(|n| crate::drums::shift_rows(cx, n, &v, keys.signum())) else { return };
        let to = set.first().and_then(|s| s.key);
        cx.doc.apply(Op::EditNotes { clip, add: vec![], set, remove: vec![] });
        if let Some(k) = to {
            cx.touch(&t.id, k, v[0].vel);
        }
        return;
    }
    let set = v.iter().map(|x| NoteChange { id: x.id, at: Some(x.at + d), key: Some((x.key as i32 + keys) as u8), ..Default::default() }).collect();
    cx.doc.apply(Op::EditNotes { clip, add: vec![], set, remove: vec![] });
    if keys != 0
        && v.len() == 1
        && let Some((t, _)) = cx.doc.opened()
    {
        cx.touch(&t.id, (v[0].key as i32 + keys) as u8, v[0].vel);
    }
}

fn to_scale(cx: &mut Cx, song: &Song, at: Tick) {
    let Some((clip, _, v)) = targets(cx) else { return };
    let set = v.iter().map(|x| NoteChange { id: x.id, key: Some(song.key_at(at + x.at).nearest(x.key)), ..Default::default() }).collect();
    cx.doc.apply(Op::EditNotes { clip, add: vec![], set, remove: vec![] });
}

fn is_black(key: u8) -> bool {
    [1, 3, 6, 8, 10].contains(&(key % 12))
}

pub fn back(ui: &egui::Ui, song: &Song, p: &Place, clip: &Clip, map: &TimeMap, lines: &[(Tick, u8)], drums: bool) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(p.grid);
    q.rect_filled(p.grid, 0.0, pal.gray(36));
    // 見えている所の調（途中で変わる曲では、所ごとに）
    let (from, to) = (p.t(p.grid.left()).max(0.0) as Tick, p.t(p.grid.right()).max(0.0) as Tick);
    let mut keys = vec![(p.grid.left(), song.key_at(from))];
    keys.extend(song.keys.iter().filter(|k| k.at > from && k.at < to).map(|k| (p.x(k.at as f64), k.key)));
    let (hi, lo) = (p.key(p.grid.top()), p.key(p.grid.bottom()));
    for k in lo..=hi {
        let r = Rect::from_min_size(pos2(p.grid.left(), p.row(k)), vec2(p.grid.width(), p.h));
        let base = if drums { if k % 2 == 0 { 38 } else { 34 } } else if is_black(k) { 28 } else { 38 };
        q.rect_filled(r, 0.0, pal.gray(base));
        for (i, (x, key)) in keys.iter().enumerate().filter(|_| !drums) {
            let r = Rect::from_x_y_ranges(*x..=keys.get(i + 1).map_or(p.grid.right(), |n| n.0), r.y_range());
            if !key.has(k) {
                q.rect_filled(r, 0.0, alpha(pal.pick(Color32::BLACK, Color32::from_gray(120)), 46));
            } else if k % 12 == key.tonic {
                q.rect_filled(r, 0.0, pal.accent_fill(20));
            }
        }
        if k % 12 == 0 || p.h > 11.0 {
            q.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.gray(if k % 12 == 0 { 58 } else { 30 })));
        }
    }
    // コードの音
    if !drums {
        for c in &song.chords {
            let (a, b) = (p.x(c.at as f64).max(p.grid.left()), p.x((c.at + c.len) as f64).min(p.grid.right()));
            if b <= a {
                continue;
            }
            for k in (lo..=hi).filter(|k| c.chord.has(*k)) {
                q.rect_filled(Rect::from_min_max(pos2(a, p.row(k)), pos2(b, p.row(k) + p.h)), 0.0, alpha(Color32::from_rgb(120, 220, 150), if pal.dark { 22 } else { 46 }));
            }
        }
    }
    for (t, k) in lines {
        let x = p.x(*t as f64);
        q.line_segment([pos2(x, p.grid.top()), pos2(x, p.grid.bottom())], Stroke::new(1.0, pal.veil([64, 30, 13][*k as usize])));
    }
    // クリップの外
    let (a, b) = (p.x(clip.at as f64), p.x(clip.end(map) as f64));
    let shade = alpha(pal.pick(Color32::BLACK, Color32::from_gray(90)), 90);
    q.rect_filled(Rect::from_min_max(p.grid.min, pos2(a.min(p.grid.right()), p.grid.bottom())), 0.0, shade);
    q.rect_filled(Rect::from_min_max(pos2(b.max(p.grid.left()), p.grid.top()), p.grid.max), 0.0, shade);
    for x in [a, b] {
        q.line_segment([pos2(x, p.grid.top()), pos2(x, p.grid.bottom())], Stroke::new(1.5, pal.gray(150)));
    }
}

/// ほかのクリップの音符を、うっすら
pub fn ghosts(ui: &egui::Ui, song: &Song, p: &Place, clip: &Clip, map: &TimeMap, drums: bool) {
    let mut mesh = egui::Mesh::default();
    let (from, to) = (p.span.t(0.0) as Tick, p.span.t(p.grid.width()) as Tick);
    for (i, t) in song.tracks.iter().enumerate().filter(|(_, t)| t.is_drums() == drums) {
        let col = alpha(track_color(t, i), 52);
        for c in t.clips.iter().filter(|c| c.id != clip.id && c.at < to && c.end(map) > from) {
            let Some(n) = c.as_notes() else { continue };
            for (a, len, x) in n.played() {
                if c.at + a < to && c.at + a + len > from && mesh.indices.len() < 60_000 {
                    mesh.add_colored_rect(p.note(c.at + a, &Note { at: 0, len, ..x.clone() }), col);
                }
            }
        }
    }
    ui.painter_at(p.grid).add(Shape::mesh(mesh));
}

pub fn note_color(col: Color32, vel: u8, dark: bool) -> Color32 {
    let base = if dark { Color32::from_gray(52) } else { Color32::from_gray(214) };
    mix(base, col, 0.38 + 0.62 * vel as f32 / 127.0)
}

fn notes(ui: &egui::Ui, cx: &Cx, p: &Place, clip: &Clip, n: &NotesClip, col: Color32) {
    let q = ui.painter_at(p.grid);
    let pal = Pal::of(ui);
    // くり返しの分
    if let Some(k) = n.cycle.filter(|k| *k < n.len) {
        for (a, len, x) in n.played().filter(|x| x.0 >= k) {
            q.rect_filled(p.note(clip.at + a, &Note { at: 0, len, ..x.clone() }), 2.0, alpha(col, 80));
        }
    }
    for x in n.list.iter() {
        let r = p.note(clip.at, x);
        if !r.intersects(p.grid) {
            continue;
        }
        let on = cx.doc.notes.contains(&x.id);
        let c = note_color(col, x.vel, pal.dark);
        if x.mute {
            q.rect(r, 2.0, alpha(c, 50), Stroke::new(1.0, c), egui::StrokeKind::Inside);
        } else {
            q.rect(r, 2.0, c, Stroke::new(1.0, mix(c, Color32::BLACK, 0.45)), egui::StrokeKind::Inside);
        }
        if on {
            q.rect_stroke(r, 2.0, Stroke::new(2.0, pal.pick(Color32::WHITE, Color32::from_gray(10))), egui::StrokeKind::Inside);
        }
        if let Some(l) = x.lyric.as_ref().filter(|_| p.h >= 11.0) {
            text_in(&q, r.shrink2(vec2(3.0, 0.0)), l, (p.h - 3.0).clamp(8.0, 13.0), on_color(c));
        }
    }
}

pub fn top(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap, r: Rect, p: &Place, clip: &Clip, lines: &[(Tick, u8)]) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(r);
    q.rect_filled(r, 0.0, pal.gray(40));
    if let Some((a, b)) = cx.view.cycle.filter(|_| cx.view.cycle_on) {
        q.rect_filled(Rect::from_min_max(pos2(p.x(a as f64), r.top()), pos2(p.x(b as f64), r.top() + 3.0)), 0.0, Color32::from_rgb(240, 190, 60));
    }
    let mut last = -1e9;
    for (t, k) in lines {
        let x = p.x(*t as f64);
        if *k < 2 {
            q.line_segment([pos2(x, r.bottom() - if *k == 0 { 9.0 } else { 4.0 }), pos2(x, r.bottom())], Stroke::new(1.0, pal.gray(100)));
        }
        let (bar, beat, _) = map.bar_beat(*t);
        if *k < 2 && x - last > if *k == 0 { 24.0 } else { 34.0 } {
            last = x;
            q.text(pos2(x + 3.0, r.top() + 2.0), Align2::LEFT_TOP, if beat == 0 { format!("{}", bar + 1) } else { format!("{}.{}", bar + 1, beat + 1) }, FontId::proportional(10.5), if beat == 0 { pal.text() } else { pal.text_weak() });
        }
    }
    let _ = clip;
    let s = ui.interact(r, Id::unique("roll-ruler"), Sense::click_and_drag());
    if let Some(o) = s.interact_pointer_pos().filter(|_| s.dragged() || s.clicked()) {
        cx.seek(p.t(o.x).max(0.0));
    }
}

/// 左の鍵盤（ドラムなら、音の名前）
pub fn key_side(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, p: &Place, track: &Track, drums: bool) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(p.keys);
    let (hi, lo) = (p.key(p.keys.top()), p.key(p.keys.bottom()));
    let key = song.key_at(cx.view.cursor as Tick);
    let r = ui.interact(p.keys, Id::unique("roll-keys"), Sense::click_and_drag());
    let over = ui.ctx().pointer_hover_pos().filter(|o| p.keys.contains(*o)).map(|o| p.key(o.y));
    let ringing = cx.view.touch.as_ref().map(|t| t.1);
    q.rect_filled(p.keys, 0.0, pal.gray(30));
    let kit = track.slicer().map(|p| p.as_ref());
    for k in lo..=hi {
        let row = Rect::from_min_size(pos2(p.keys.left(), p.row(k)), vec2(p.keys.width(), p.h));
        let lit = ringing == Some(k) || cx.view.midi.holds(&track.id, k) || (over == Some(k) && r.hovered());
        if drums {
            q.rect_filled(row.shrink2(vec2(0.0, 0.5)), 0.0, if lit { pal.accent_fill(120) } else { pal.gray(if k % 2 == 0 { 50 } else { 46 }) });
            if p.h >= 10.0 {
                text_in(&q, row.shrink2(vec2(5.0, 0.0)), &crate::drums::name(kit, k), (p.h - 3.0).clamp(8.0, 11.5), if kit.map_or(theory_names::drum(k).is_some(), |p| p.at(k).next().is_some()) { pal.text() } else { pal.text_disabled() });
            }
            continue;
        }
        let black = is_black(k);
        let c = if lit { Color32::from_rgb(120, 180, 255) } else if black { Color32::from_gray(38) } else { Color32::from_gray(232) };
        let w = if black { row.width() * 0.62 } else { row.width() };
        q.rect_filled(row, 0.0, if black { Color32::from_gray(208) } else { c });
        q.rect_filled(Rect::from_min_size(row.min, vec2(w, row.height())), 0.0, c);
        q.line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, Color32::from_gray(if k % 12 == 0 || k % 12 == 5 { 120 } else { 190 })));
        if k % 12 == 0 || (p.h >= 13.0 && !black && over == Some(k)) {
            q.text(pos2(row.right() - 4.0, row.center().y), Align2::RIGHT_CENTER, theory::shown(k, key.flats()), FontId::proportional((p.h - 2.0).clamp(8.0, 11.0)), Color32::from_gray(70));
        }
    }
    q.line_segment([p.keys.right_top(), p.keys.right_bottom()], Stroke::new(1.0, pal.gray(16)));
    if r.is_pointer_button_down_on()
        && let Some(o) = r.interact_pointer_pos()
    {
        // 右に行くほど強く
        let v = (40.0 + 87.0 * ((o.x - p.keys.left()) / p.keys.width()).clamp(0.0, 1.0)) as u8;
        cx.press(&track.id, p.key(o.y), v);
    }
}

/// 縮めて隠した音符の、番号と位置（クリップの中）
pub fn hidden(n: &NotesClip) -> Vec<(u32, Tick)> {
    n.list.iter().filter(|x| x.at >= n.len).map(|x| (x.id, x.at)).collect()
}

/// 隠した音符 `v` のうち、いちばん前（なければ `Tick::MAX`）。`moving` は、今動かしている音符か
pub fn nearest(v: &[(u32, Tick)], moving: impl Fn(u32) -> bool) -> Tick {
    v.iter().filter(|x| !moving(x.0)).map(|x| x.1).min().unwrap_or(Tick::MAX)
}

/// 小節の終わりまで伸ばすときに、越えないようにする所（クリップの中の位置）: 隠した音符と、後ろのクリップ
pub fn room(track: &Track, clip: &Clip, n: &NotesClip, map: &TimeMap) -> Tick {
    let next = track.clips.iter().map(|c| c.at).filter(|t| *t >= clip.end(map)).min();
    nearest(&hidden(n), |_| false).min(next.map_or(Tick::MAX, |t| t - clip.at))
}

/// クリップの終わりを越えたら、その小節の終わりまで伸ばす。`len` は、今のクリップの長さ（ドラッグの間は、始めたときの長さ）。
/// `room` は越えない所（隠した音符が、また鳴り出さないように。置いた音符の終わりまでは、いつも伸ばす）
pub fn grow(clip: &Clip, n: &NotesClip, len: Tick, room: Tick, map: &TimeMap, end: Tick) -> Option<Op> {
    (n.cycle.is_none() && end > len).then(|| {
        let (a, b) = map.bar_of(clip.at + end);
        let to = if a == clip.at + end { a } else { b }.min(clip.at.saturating_add(room.max(end)));
        Op::SetClips { clips: vec![ClipChange { id: clip.id.clone(), len: Some(to - clip.at), ..Default::default() }] }
    })
}

#[allow(clippy::too_many_arguments)]
fn input(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, track: &Track, clip: &Clip, n: &NotesClip, p: &Place, drums: bool) {
    let r = ui.interact(p.grid, Id::unique("roll-grid"), Sense::click_and_drag());
    // マス目の「描く」: 押すと置く・消す（Ctrl・Shift を押している間は、選ぶ）
    let picking = ui.input(|i| i.modifiers.shift || i.modifiers.command);
    if matches!(cx.view.roll_drag, RollDrag::Cells(_)) || p.cells() && cx.view.tool == Tool::Draw && !picking && matches!(cx.view.roll_drag, RollDrag::None) {
        crate::drums::input(ui, cx, map, track, clip, n, p, &r);
        if r.secondary_clicked()
            && let Some((i, _)) = ui.input(|i| i.pointer.latest_pos()).and_then(|q| hit(p, clip.at, n, q))
            && !cx.doc.notes.contains(&n.list[i].id)
        {
            cx.doc.notes = [n.list[i].id].into();
        }
        r.context_menu(|ui| menu(ui, cx, song, clip, n));
        return;
    }
    let (pressed, down, pos, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.latest_pos(), i.modifiers));
    let Some(at) = pos else { return };
    let t = p.t(at.x);
    let step = if mods.command { 1 } else if p.cells() { p.cell } else { cx.view.roll_snap.step(&cx.view.roll, map, t as Tick) };
    let over = if r.hovered() { hit(p, clip.at, n, at) } else { None };
    if r.hovered() && matches!(cx.view.roll_drag, RollDrag::None) {
        match (cx.view.tool, over) {
            (Tool::Erase, _) => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
            (_, Some((_, Zone::Body))) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
            (_, Some(_)) => ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal),
            (Tool::Draw, None) => ui.ctx().set_cursor_icon(CursorIcon::Crosshair),
            _ => {}
        }
    }
    let id = clip.id.clone();
    let edit = |add: Vec<Note>, set: Vec<NoteChange>, remove: Vec<u32>| Op::EditNotes { clip: id.clone(), add, set, remove };
    let next_id = n.last_id() + 1;
    if pressed && r.hovered() && r.contains_pointer() {
        let multi = mods.shift || mods.command;
        (cx.view.roll_len, cx.view.roll_hidden) = (n.len, hidden(n));
        cx.view.roll_drag = match (cx.view.tool, over) {
            (Tool::Erase, _) => RollDrag::EraseNotes(vec![]),
            (_, Some((i, _))) if multi && !mods.alt => {
                let x = n.list[i].id;
                if !cx.doc.notes.remove(&x) {
                    cx.doc.notes.insert(x);
                }
                RollDrag::None
            }
            (_, Some((i, z))) => {
                let x = n.list[i].clone();
                if !cx.doc.notes.contains(&x.id) {
                    cx.doc.notes = [x.id].into();
                }
                (cx.view.last_len, cx.view.last_vel) = (x.len, x.vel);
                cx.touch(&track.id, x.key, x.vel);
                let from: Vec<Note> = n.list.iter().filter(|y| cx.doc.notes.contains(&y.id)).cloned().collect();
                match z {
                    Zone::Body => RollDrag::Move { from, grab: (t, p.line(p.key(at.y))), note: x.id, copy: mods.alt, moved: false, slid: false },
                    z => RollDrag::Length { from, note: x.id, left: z == Zone::Left, grab: t, moved: false },
                }
            }
            (Tool::Draw, None) if t >= clip.at as f64 => {
                let start = snap_down(map, t, step.min(cx.view.last_len.max(1)));
                cx.doc.notes.clear();
                cx.touch(&track.id, p.key(at.y), cx.view.last_vel);
                RollDrag::New { at: start, key: p.key(at.y) }
            }
            _ => RollDrag::Band { at: (t, p.depth(at.y)), keep: if multi { cx.doc.notes.iter().copied().collect() } else { vec![] } },
        };
    }
    let mut drag = std::mem::take(&mut cx.view.roll_drag);
    match &mut drag {
        RollDrag::Move { from, grab, note, copy, moved, slid } => {
            let x = from.iter().find(|x| x.id == *note).unwrap_or(&from[0]).clone();
            let home = clip.at + x.at;
            // 縦に動かしただけなら、時刻は変えない（はねた音符のタイミングが、合わせる間隔に吸い付かないように）
            let still = !*slid && (t - grab.0).abs() < 4.0 * p.span.per();
            let d = if still { 0 } else { snap(map, home as f64 + t - grab.0, step) - home };
            let d = d.max(-from.iter().map(|x| x.at).min().unwrap_or(0));
            *slid |= d != 0;
            let (lo, hi) = from.iter().fold((127, 0), |a, n| (a.0.min(p.line(n.key)), a.1.max(p.line(n.key))));
            let k = (p.line(p.key(at.y)) - grab.1).clamp(-lo, p.lines() - 1 - hi);
            if (d, k) != (0, 0) || *moved {
                *moved = true;
                let to = |x: &Note| (x.at + d, p.of_line(p.line(x.key) + k));
                let end = from.iter().map(|x| x.at + d + x.len).max().unwrap_or(0);
                let mut ops = Vec::new();
                if *copy {
                    let add: Vec<Note> = from.iter().enumerate().map(|(i, x)| Note { id: next_id_of(n) + i as u32, at: to(x).0, key: to(x).1, ..x.clone() }).collect();
                    cx.doc.notes = add.iter().map(|x| x.id).collect();
                    ops.push(edit(add, vec![], vec![]));
                } else {
                    ops.push(edit(vec![], from.iter().map(|x| NoteChange { id: x.id, at: Some(to(x).0), key: Some(to(x).1), ..Default::default() }).collect(), vec![]));
                }
                ops.extend(grow(clip, n, cx.view.roll_len, nearest(&cx.view.roll_hidden, |id| !*copy && from.iter().any(|x| x.id == id)), map, end));
                cx.doc.live("notes-move", ops);
                let now = to(&x).1;
                if down && cx.view.touch.as_ref().is_none_or(|t| t.1 != now) && n.list.iter().find(|y| y.id == *note).is_none_or(|y| y.key != now) {
                    cx.touch(&track.id, now, x.vel);
                }
            }
            ui.ctx().set_cursor_icon(if *copy { CursorIcon::Copy } else { CursorIcon::Grabbing });
        }
        RollDrag::Length { from, note, left, grab, moved } => {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            let x = from.iter().find(|x| x.id == *note).unwrap_or(&from[0]).clone();
            if (t - *grab).abs() > 2.0 * p.span.per() || !down {
                let edge = clip.at + x.at + if *left { 0 } else { x.len };
                let d = if (t - *grab).abs() > 2.0 * p.span.per() { snap(map, edge as f64 + t - *grab, step) - edge } else { 0 };
                let least = (TICKS / 32).min(from.iter().map(|x| x.len).min().unwrap_or(1));
                let set: Vec<NoteChange> = from
                    .iter()
                    .map(|x| {
                        if *left {
                            let a = (x.at + d).clamp(0, x.at + x.len - least);
                            NoteChange { id: x.id, at: Some(a), len: Some(x.at + x.len - a), ..Default::default() }
                        } else {
                            NoteChange { id: x.id, len: Some((x.len + d).max(least)), ..Default::default() }
                        }
                    })
                    .collect();
                // もとの長さに戻したときも、その長さにする
                if d != 0 || *moved {
                    *moved = true;
                    cx.view.last_len = if *left { (x.len - d).max(least) } else { (x.len + d).max(least) };
                    let end = from.iter().map(|x| x.at + x.len + if *left { 0 } else { d }).max().unwrap_or(0);
                    let mut ops = vec![edit(vec![], set, vec![])];
                    ops.extend(grow(clip, n, cx.view.roll_len, nearest(&cx.view.roll_hidden, |id| from.iter().any(|x| x.id == id)), map, end));
                    cx.doc.live("notes-length", ops);
                }
            }
        }
        RollDrag::New { at: start, key } => {
            let to = snap(map, t, step).max(*start + step);
            // 動かさずに放したら、前と同じ長さ
            let len = if t > (*start + step) as f64 + 3.0 * p.span.per() { to - *start } else if drums { step.max(TICKS / 8) } else { cx.view.last_len.max(1) };
            let first = next_id_of(n);
            let x = Note { id: first, ..Note::new((*start - clip.at).max(0), len, *key, cx.view.last_vel) };
            // 同じドラッグの中では、毎回同じ番号になる（始めたときの曲から作り直すので）
            let id = if cx.doc.notes.len() == 1 { *cx.doc.notes.first().unwrap() } else { x.id };
            let mut ops = vec![edit(vec![Note { id, ..x }], vec![], vec![])];
            ops.extend(grow(clip, n, cx.view.roll_len, nearest(&cx.view.roll_hidden, |_| false), map, *start - clip.at + len));
            if cx.doc.live("notes-new", ops).is_some() {
                cx.doc.notes = [id].into();
            }
            if !down && !drums {
                cx.view.last_len = len;
            }
        }
        RollDrag::Band { at: from, keep } => {
            let a = pos2(p.x(from.0), p.y_of(from.1));
            let b = Rect::from_two_pos(a, at);
            let pal = Pal::of(ui);
            ui.painter_at(p.grid).rect(b, 0.0, pal.accent_fill(40), Stroke::new(1.0, pal.accent()), egui::StrokeKind::Inside);
            cx.doc.notes = keep.iter().copied().chain(n.list.iter().filter(|x| p.note(clip.at, x).intersects(b)).map(|x| x.id)).collect();
        }
        RollDrag::EraseNotes(gone) => {
            if let Some((i, _)) = hit(p, clip.at, n, at) {
                gone.push(n.list[i].id);
                cx.doc.live("notes-erase", vec![edit(vec![], vec![], gone.clone())]);
            }
        }
        _ => {}
    }
    if down {
        if !matches!(drag, RollDrag::Velocity { .. } | RollDrag::None) {
            // 端の外まで引っ張ったら、そちらへ動かす
            let dt = ui.input(|i| i.stable_dt.min(0.05));
            let x = (at.x - p.grid.right()).max(0.0) - (p.grid.left() - at.x).max(0.0);
            let y = (at.y - p.grid.bottom()).max(0.0) - (p.grid.top() - at.y).max(0.0);
            if x != 0.0 {
                cx.view.roll.scroll(x.clamp(-60.0, 60.0) * dt * 12.0);
            }
            let y = y.clamp(-60.0, 60.0) * dt * 12.0 / p.h;
            if p.cells() { cx.view.drums.top += y } else { cx.view.roll_top -= y }
        }
        cx.view.roll_drag = drag;
    } else if !matches!(drag, RollDrag::None) {
        // ここのドラッグだけを終える（ほかの欄で続いている操作を、最後の 1 回の前に切らないように）
        cx.doc.end_drag();
    }
    if r.double_clicked() && cx.view.tool == Tool::Select && over.is_none() && t >= clip.at as f64 {
        let s = snap_down(map, t, step);
        let x = Note { id: next_id, ..Note::new(s - clip.at, cx.view.last_len.max(1), p.key(at.y), cx.view.last_vel) };
        let mut ops = vec![edit(vec![x.clone()], vec![], vec![])];
        ops.extend(grow(clip, n, n.len, nearest(&hidden(n), |_| false), map, x.at + x.len));
        cx.doc.apply_all(ops);
        cx.doc.notes = [next_id].into();
    }
    if r.secondary_clicked()
        && let Some((i, _)) = hit(p, clip.at, n, at)
        && !cx.doc.notes.contains(&n.list[i].id)
    {
        cx.doc.notes = [n.list[i].id].into();
    }
    r.context_menu(|ui| menu(ui, cx, song, clip, n));
}

/// 新しい音符に付ける番号（消した音符の番号は使わない。`NotesClip::top`）
fn next_id_of(n: &NotesClip) -> u32 {
    n.last_id() + 1
}

fn menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, clip: &Clip, n: &NotesClip) {
    let v: Vec<Note> = n.list.iter().filter(|x| cx.doc.notes.contains(&x.id)).cloned().collect();
    if v.is_empty() {
        if ui.button(tr!("全部選ぶ (Ctrl+A)")).clicked() {
            cx.doc.notes = n.list.iter().map(|x| x.id).collect();
            ui.close();
        }
        if ui.add_enabled(!cx.note_board.is_empty(), egui::Button::new(tr!("再生位置に貼り付け (Ctrl+V)"))).clicked() {
            paste(cx);
            ui.close();
        }
        return;
    }
    let mut close = true;
    let set = |cx: &mut Cx, f: &dyn Fn(&Note) -> NoteChange| {
        cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add: vec![], set: v.iter().map(|x| NoteChange { id: x.id, ..f(x) }).collect(), remove: vec![] });
    };
    if ui.button(tr!("コピー (Ctrl+C)")).clicked() {
        copy(cx);
    } else if ui.button(tr!("歌詞...")).clicked() {
        cx.view.rename = Some((format!("lyric:{}", clip.id), lyric_text(&v)));
    } else if ui.selectable_label(v[0].mute, tr!("鳴らさない")).clicked() {
        let on = !v[0].mute;
        set(cx, &|_| NoteChange { mute: Some(on), ..Default::default() });
    } else if ui.button(tr!("半分に分ける")).clicked() {
        let first = next_id_of(n);
        let add: Vec<Note> = v.iter().enumerate().map(|(i, x)| Note { id: first + i as u32, at: x.at + x.len / 2, len: x.len - x.len / 2, ..x.clone() }).collect();
        let cut = v.iter().map(|x| NoteChange { id: x.id, len: Some((x.len / 2).max(1)), ..Default::default() }).collect();
        cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add, set: cut, remove: vec![] });
    } else if ui.button(tr!("次の音符までつなげる")).on_hover_text(tr!("それぞれの長さを、次の音符の始まりまで伸ばします")).clicked() {
        let mut starts: Vec<Tick> = n.list.iter().map(|x| x.at).collect();
        starts.sort_unstable();
        set(cx, &|x| NoteChange { len: starts.iter().find(|s| **s > x.at).map(|s| s - x.at).or(Some(x.len)), ..Default::default() });
    } else if ui.button(tr!("調の音に合わせる")).clicked() {
        to_scale(cx, song, clip.at);
    } else if ui.button(tr!("消す (Delete)")).clicked() {
        cx.doc.delete_notes();
    } else {
        close = false;
    }
    if close {
        ui.close();
    }
}

/// 歌詞のない音符に当たる文字（打つ欄の中で）
pub const NO_LYRIC: &str = "_";

/// 選んだ音符の歌詞を、打つ欄の文字に（空白で区切る。歌詞のない所は `_`）
pub fn lyric_text(v: &[Note]) -> String {
    if v.iter().all(|x| x.lyric.is_none()) {
        return String::new();
    }
    v.iter().map(|x| x.lyric.as_deref().unwrap_or(NO_LYRIC)).collect::<Vec<_>>().join(" ")
}

pub fn copy(cx: &mut Cx) {
    let v = cx.doc.picked_notes();
    if let Some(a) = v.iter().map(|x| x.at).min() {
        cx.note_board = v.into_iter().map(|x| Note { at: x.at - a, ..x }).collect();
    }
}

/// 再生位置に貼り付ける
pub fn paste(cx: &mut Cx) {
    let at = cx.now();
    let map = cx.doc.map();
    let Some((_, c)) = cx.doc.opened() else { return };
    let Some(n) = c.as_notes() else { return };
    let step = cx.view.roll_snap.step(&cx.view.roll, &map, at as Tick);
    put(cx, &c, n, &map, (snap(&map, at, step) - c.at).max(0));
}

/// すぐ後ろに写す
pub fn duplicate(cx: &mut Cx) {
    let map = cx.doc.map();
    let v = cx.doc.picked_notes();
    let (Some(a), Some(b)) = (v.iter().map(|x| x.at).min(), v.iter().map(|x| x.at + x.len).max()) else { return };
    let Some((_, c)) = cx.doc.opened() else { return };
    let Some(n) = c.as_notes() else { return };
    let old = std::mem::take(&mut cx.note_board);
    copy(cx);
    // 写した分の長さは、小節か拍に切り上げる
    let step = [TICKS / 4, TICKS / 2, TICKS, map.meter(c.at + a).bar_len()].into_iter().rfind(|s| (b - a) % s == 0 || b - a > *s).unwrap_or(1);
    put(cx, &c, n, &map, a + (b - a + step - 1) / step * step);
    cx.note_board = old;
}

fn put(cx: &mut Cx, c: &Clip, n: &NotesClip, map: &TimeMap, at: Tick) {
    if cx.note_board.is_empty() {
        return;
    }
    let first = next_id_of(n);
    let add: Vec<Note> = cx.note_board.iter().enumerate().map(|(i, x)| Note { id: first + i as u32, at: x.at + at, ..x.clone() }).collect();
    let end = add.iter().map(|x| x.at + x.len).max().unwrap_or(0);
    let ids = add.iter().map(|x| x.id).collect();
    let mut ops = vec![Op::EditNotes { clip: c.id.clone(), add, set: vec![], remove: vec![] }];
    ops.extend(grow(c, n, n.len, nearest(&hidden(n), |_| false), map, end));
    if cx.doc.apply_all(ops).is_some() {
        cx.doc.notes = ids;
    }
}

/// 下の欄: 強さか、値の動き
#[allow(clippy::too_many_arguments)]
fn lane_part(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap, clip: &Clip, n: &NotesClip, p: &Place, col: Color32, lines: &[(Tick, u8)]) {
    let pal = Pal::of(ui);
    let r = p.lane;
    let q = ui.painter_at(r);
    q.rect_filled(r, 0.0, pal.gray(24));
    for (t, k) in lines.iter().filter(|l| l.1 < 2) {
        let x = p.x(*t as f64);
        q.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(1.0, pal.veil([40, 16][*k as usize])));
    }
    let Some(l) = LANES.iter().find(|l| l.0 == cx.view.lane) else { return };
    let side = Rect::from_min_max(pos2(p.keys.left(), r.top()), pos2(r.left(), r.bottom()));
    let sq = ui.painter_at(side);
    sq.rect_filled(side, 0.0, pal.gray(33));
    text_in(&sq, Rect::from_min_size(side.min + vec2(5.0, 2.0), vec2(side.width() - 6.0, 14.0)), lemonteavideo_i18n::tr(l.1), 10.0, pal.text_weak());
    // ピッチベンドは、2 半音より大きく曲げた曲では、その幅まで見せる。つかんでいる間は、始めたときの幅のまま
    // （いちばん大きい点を下げると、幅も縮んで、同じ高さの値がどんどん小さくなってしまう）
    let key = Id::unique(("roll-lane-most", &clip.id));
    let most = match ui.data(|d| d.get_temp::<f64>(key)).filter(|_| l.0 == "bend" && cx.view.grab.is_some()) {
        Some(m) => m,
        None if l.0 == "bend" => {
            let m = n.controls.get(l.0).map_or(1.0, |p| p.iter().map(|p| p.value.abs()).fold(1.0, f64::max));
            ui.data_mut(|d| d.insert_temp(key, m));
            m
        }
        None => 1.0,
    };
    let (lo, hi) = if l.0 == "bend" { (l.2 * most, l.3 * most) } else { (l.2, l.3) };
    let y = |v: f64| r.bottom() - 3.0 - ((v - lo) / (hi - lo)) as f32 * (r.height() - 8.0);
    let value = |y: f32| (lo + (r.bottom() - 3.0 - y) as f64 / (r.height() - 8.0) as f64 * (hi - lo)).clamp(lo, hi);
    if l.0 == "vel" {
        let resp = ui.interact(r, Id::unique("roll-lane-area"), Sense::click_and_drag());
        let (pressed, down, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.latest_pos()));
        for x in n.list.iter() {
            let a = p.x((clip.at + x.at) as f64);
            if !r.x_range().contains(a) {
                continue;
            }
            let on = cx.doc.notes.contains(&x.id);
            let c = if on { pal.pick(Color32::WHITE, Color32::from_gray(20)) } else { note_color(col, x.vel, pal.dark) };
            q.line_segment([pos2(a, r.bottom()), pos2(a, y(x.vel as f64))], Stroke::new(if on { 3.0 } else { 2.0 }, c));
            q.circle_filled(pos2(a, y(x.vel as f64)), 3.5, c);
        }
        if let (true, true, Some(o)) = (pressed, resp.hovered(), pos) {
            // 一番近い線（重なっていれば、選んでいるもの）
            let near = n.list.iter().map(|x| (x, (p.x((clip.at + x.at) as f64) - o.x).abs())).filter(|x| x.1 < 6.0).min_by(|a, b| (!cx.doc.notes.contains(&a.0.id), a.1).partial_cmp(&(!cx.doc.notes.contains(&b.0.id), b.1)).unwrap());
            let note = near.map(|x| x.0.id);
            let from: Vec<Note> = match note {
                Some(i) if cx.doc.notes.contains(&i) => n.list.iter().filter(|x| cx.doc.notes.contains(&x.id)).cloned().collect(),
                Some(i) => n.list.iter().filter(|x| x.id == i).cloned().collect(),
                None => vec![],
            };
            cx.view.roll_drag = RollDrag::Velocity { from, note, at: o.x, done: Default::default() };
        }
        if let (RollDrag::Velocity { from, note, at, mut done }, Some(o)) = (cx.view.roll_drag.clone(), pos.filter(|_| down)) {
            let v = value(o.y).round().max(1.0) as i32;
            let set: Vec<NoteChange> = match note {
                Some(i) => {
                    let base = from.iter().find(|x| x.id == i).map_or(v, |x| x.vel as i32);
                    from.iter().map(|x| NoteChange { id: x.id, vel: Some((x.vel as i32 + v - base).clamp(1, 127) as u8), ..Default::default() }).collect()
                }
                None => {
                    // なぞった所の音符を、その高さに
                    let (a, b) = (at.min(o.x) - 2.0, at.max(o.x) + 2.0);
                    done.extend(n.list.iter().filter(|x| (a..=b).contains(&p.x((clip.at + x.at) as f64)) && (cx.doc.notes.is_empty() || cx.doc.notes.contains(&x.id))).map(|x| (x.id, v as u8)));
                    done.iter().map(|(id, v)| NoteChange { id: *id, vel: Some(*v), ..Default::default() }).collect()
                }
            };
            if !set.is_empty() {
                cx.doc.live("notes-vel", vec![Op::EditNotes { clip: clip.id.clone(), add: vec![], set, remove: vec![] }]);
                cx.view.last_vel = v as u8;
            }
            if note.is_none() {
                cx.view.roll_drag = RollDrag::Velocity { from, note, at: o.x, done };
            }
            q.text(pos2(o.x + 10.0, r.top() + 4.0), Align2::LEFT_TOP, format!("{v}"), FontId::proportional(11.0), pal.text());
        }
        return;
    }
    // 値の動き。くり返すクリップでは、もとの 1 回分を直す（くり返しの所は、薄く見せる）
    let points = n.controls.get(l.0).cloned().unwrap_or_default();
    let kind = match l.0 { "bend" => Midi::Bend, "cc64" => Midi::Pedal, _ => Midi::Plain };
    let root = if l.0 == "bend" { 0.0 } else { l.2 };
    let end = n.cycle.map_or(n.len, |c| c.min(n.len));
    let look = Look {
        id: Id::unique(("roll-lane", &clip.id, l.0)),
        r,
        body: r,
        pad: (3.0, 5.0),
        span: p.span,
        map,
        from: clip.at,
        end: Some(end),
        points: &points,
        idle: l.4,
        on: true,
        ink: col,
        zero: Some(root),
        root: Some(root),
        mode: match cx.view.tool { Tool::Select => Mode::Points, Tool::Draw => Mode::Draw, Tool::Erase => Mode::Erase },
        snap: cx.view.roll_snap,
    };
    let range = Range::Midi(lo, hi, kind);
    if end < n.len && !points.is_empty() {
        let line: Vec<Pos2> = n.moves(&points).iter().filter(|a| a.at >= end).map(|a| pos2(p.x((clip.at + a.at) as f64), y(a.value))).collect();
        q.add(Shape::line(line, Stroke::new(1.0, alpha(pal.fg(col), 90))));
    }
    let mut smooth = cx.view.smooth;
    let acts = curve::edit(ui, &mut cx.view.grab, &mut smooth, &look, &range);
    cx.view.set_smooth(smooth);
    let set = |points: Vec<Point>| Op::SetControl { clip: clip.id.clone(), control: l.0.into(), points };
    for a in acts {
        match a {
            Act::Press => {}
            Act::Live(p) => drop(cx.doc.live("control", vec![set(p)])),
            Act::Set(p) => drop(cx.doc.apply(set(p))),
            Act::End => cx.doc.end_drag(),
        }
    }
}

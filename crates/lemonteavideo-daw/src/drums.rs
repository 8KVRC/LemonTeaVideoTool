//! ドラムのマス目: 縦が楽器、横が時間のマスを押して、リズムを作る。時間の目盛り・選ぶ・動かす・下の欄は、ピアノロール（`roll`）と同じもの。

use crate::parts::{alpha, mix, text_in};
use crate::roll::{self, Place};
use crate::view::{Cells, Cx, How, RollDrag, Snap, snap_down};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Rect, Sense, Stroke, pos2, vec2};
use lemonteavideo_i18n::{nt, tf, tr};
use lemonteavideo_song::edit::NoteChange;
use lemonteavideo_song::model::{Clip, NotesClip, Track};
use lemonteavideo_song::{Note, Op, Slicer, TICKS, Tick, TimeMap, backing, beat, theory, theory_names};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::sync::Arc;

/// 1 行の高さの範囲と、ふつうの高さ
pub const ROW: (f32, f32) = (16.0, 48.0);
pub const USUAL: f32 = 26.0;
/// 左の名前の幅
pub const SIDE: f32 = 176.0;

/// 置く音の強さ
pub const HITS: [(u8, &str); 3] = [(118, nt!("強い")), (96, nt!("ふつう")), (54, nt!("弱い"))];

/// 画面の設定
#[derive(Clone, Debug)]
pub struct Look {
    /// マス目で見る（切ると、ドラムもピアノロール）
    pub on: bool,
    /// 上端の行（小数も）と、1 行の高さ。`own` は、高さを自分で変えたか
    pub top: f32,
    pub h: f32,
    pub own: bool,
    /// マス目の場所（前に描いたとき）
    pub grid: Rect,
    /// 次に置く音の強さ
    pub hit: u8,
    /// 足した行
    pub more: Vec<u8>,
    /// パターンを入れる所（クリップの全部か、再生位置の小節だけか）と、最後をフィルインにするか
    whole: bool,
    fill: bool,
    seed: u64,
    /// 右クリックした行
    row: u8,
}

impl Default for Look {
    fn default() -> Look {
        Look { on: crate::setting("daw_drum_grid", |v| v.as_bool()).unwrap_or(true), top: 0.0, h: USUAL, own: false, grid: Rect::NOTHING, hit: 96, more: vec![], whole: true, fill: true, seed: 1, row: 36 }
    }
}

/// 強さの段（0 = 強い・1 = ふつう・2 = 弱い）
fn level(vel: u8) -> usize {
    if vel >= 108 { 0 } else if vel >= 74 { 1 } else { 2 }
}

/// 行の名前: 楽器（GM にない鍵は、音名）か、スライサー `kit` のスライス
pub fn name(kit: Option<&Slicer>, key: u8) -> String {
    match kit {
        Some(p) => crate::slicer_ui::key_name(p, key),
        None => theory_names::drum(key).map(str::to_string),
    }
    .unwrap_or_else(|| theory::shown(key, false))
}

/// 開いているトラックがスライサーなら、その中身
fn kit(cx: &Cx) -> Option<Arc<Slicer>> {
    cx.doc.opened().and_then(|(t, _)| t.slicer().cloned())
}

/// 今の行（上から）。スライサーなら、スライスの順
pub fn rows(cx: &Cx, n: &NotesClip) -> Vec<u8> {
    let used = n.list.iter().map(|x| x.key);
    match kit(cx) {
        Some(p) => {
            let mut v: Vec<u8> = p.slices.iter().map(|s| s.keys[0]).chain(used).collect();
            v.sort_unstable();
            v.dedup();
            v
        }
        None => beat::rows(used, &cx.view.drums.more),
    }
}

/// 曲の `at` に置く、`key` の音の長さ。スライスは、終わりまで鳴る長さに（次に同じスライスを鳴らすと、前の音は止まる）。ほかは `usual`
pub fn hit(track: &Track, map: &TimeMap, at: Tick, key: u8, usual: Tick) -> Tick {
    let secs = track.slicer().and_then(|p| p.at(key).next()).map(|s| s.secs);
    secs.map_or(usual, |s| (map.tick(map.secs(at as f64) + s).round() as Tick - at).max(1))
}

/// マスの幅。「合わせる」が自動なら、16 分音符
pub fn step(cx: &Cx, map: &TimeMap, at: Tick) -> Tick {
    match cx.view.roll_snap {
        Snap::Auto | Snap::Off | Snap::Bar => TICKS / 4,
        s => s.step(&cx.view.roll, map, at),
    }
}

/// 上の行の、ドラムだけのもの
pub fn tools(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap, clip: &Clip, n: &NotesClip) {
    for (on, i, tip) in [(true, Icon::Drum, tr!("マス目: 楽器ごとの行のマスを押して、リズムを作る")), (false, Icon::Piano, tr!("ピアノロール: 時刻や長さを、細かく直す"))] {
        if icons::button(ui, i, cx.view.drums.on == on, tip).clicked() && cx.view.drums.on != on {
            cx.view.drums.on = on;
            cx.view.roll_fit = None;
            lemonteavideo_media::ffmpeg_exe::write_setting("daw_drum_grid", on.into());
        }
    }
    ui.separator();
    if !cx.view.drums.on {
        return;
    }
    ui.label(egui::RichText::new(tr!("強さ")).weak());
    for (v, t) in HITS {
        if ui.selectable_label(cx.view.drums.hit == v, lemonteavideo_i18n::tr(t)).on_hover_text(tr!("マスを押したときに置く音の強さ。もう置いてある音は、押すとこの強さに変わる (同じ強さなら消える)")).clicked() {
            cx.view.drums.hit = v;
        }
    }
    ui.separator();
    // ドラムのパターンは、スライスには合わない
    if kit(cx).is_none() {
        ui.menu_button(tr!("パターン"), |ui| patterns(ui, cx, map, clip, n));
    }
    ui.menu_button(tr!("グルーヴ"), |ui| {
        ui.label(egui::RichText::new(tr!("選んでいる音 (選んでいなければ全部) の時刻と強さを変えます")).small().weak());
        for (eighth, t) in [(true, tr!("スウィング (8 分音符)")), (false, tr!("スウィング (16 分音符)"))] {
            ui.menu_button(t, |ui| {
                for (a, t) in [(0.35, tr!("少し")), (0.6, tr!("ふつう")), (1.0, tr!("3 連符まで"))] {
                    if ui.button(t).clicked() {
                        feel(cx, |v, at| beat::swing(map, at, v, eighth, a));
                        ui.close();
                    }
                }
            });
        }
        if ui.button(tr!("まっすぐに戻す")).clicked() {
            feel(cx, |v, at| beat::swing(map, at, v, false, 0.0));
            ui.close();
        }
        ui.separator();
        if ui.button(tr!("少しばらつかせる (ヒューマナイズ)")).on_hover_text(tr!("人が叩いたように、時刻と強さを少しだけ不ぞろいにします")).clicked() {
            cx.view.drums.seed += 1;
            let seed = cx.view.drums.seed;
            feel(cx, |v, _| beat::loosen(v, seed));
            ui.close();
        }
    });
}

/// 選んでいる音（なければ全部）に、`f` の変更をする
fn feel(cx: &mut Cx, f: impl Fn(&[Note], Tick) -> Vec<NoteChange>) {
    let Some((clip, at, v)) = roll::targets(cx) else { return };
    let set = f(&v, at);
    if !set.is_empty() {
        cx.doc.apply(Op::EditNotes { clip, add: vec![], set, remove: vec![] });
    }
}

/// くり返すクリップの、もとの 1 回分の長さ
fn own(n: &NotesClip) -> Tick {
    n.cycle.filter(|c| *c < n.len).unwrap_or(n.len)
}

/// 再生位置の小節（クリップの外なら、近い方の端の小節）を、クリップに掛かる分だけ
fn bar(cx: &mut Cx, map: &TimeMap, clip: &Clip, n: &NotesClip) -> (Tick, Tick) {
    let end = clip.at + own(n);
    // くり返しの 2 回目からは、もとの 1 回分の中の所に
    let now = (cx.now() as Tick).clamp(clip.at, (clip.at + n.len - 1).max(clip.at)) - clip.at;
    let (a, b) = map.bar_of(clip.at + now % own(n).max(1));
    (a.max(clip.at), b.min(end))
}

fn patterns(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap, clip: &Clip, n: &NotesClip) {
    ui.set_max_width(300.0);
    ui.label(egui::RichText::new(tr!("よくあるリズムを入れます。入れる所に前からあった音は、入れ替わります")).small().weak());
    ui.radio_value(&mut cx.view.drums.whole, true, tr!("クリップの全部に"));
    ui.radio_value(&mut cx.view.drums.whole, false, tr!("再生位置の小節だけに"));
    ui.checkbox(&mut cx.view.drums.fill, tr!("最後の 2 拍をフィルイン (おかず) にする"));
    ui.separator();
    for s in &backing::STYLES {
        ui.menu_button(lemonteavideo_i18n::tr(s.label), |ui| {
            for (e, t) in [(0, tr!("静かに")), (1, tr!("ふつう")), (2, tr!("盛り上げて"))] {
                if ui.button(t).clicked() {
                    lay(cx, map, clip, n, s, e);
                    ui.close();
                }
            }
        })
        .response
        .on_hover_text(lemonteavideo_i18n::tr(s.hint));
    }
    ui.separator();
    if ui.button(tr!("再生位置の小節を、最後まで写す")).on_hover_text(tr!("その小節より後ろにある音は、入れ替わります")).clicked() {
        let (a, _) = bar(cx, map, clip, n);
        let (gone, add) = beat::copy_bar(map, clip.at, clip.at + own(n), &n.list, a);
        cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add, set: vec![], remove: gone });
        ui.close();
    }
}

/// パターンを入れる（そこに前からあった音は、入れ替える）
pub fn lay(cx: &mut Cx, map: &TimeMap, clip: &Clip, n: &NotesClip, s: &backing::Style, energy: usize) {
    let (a, b) = if cx.view.drums.whole { (clip.at, clip.at + own(n)) } else { bar(cx, map, clip, n) };
    cx.view.drums.seed += 1;
    let v = beat::pattern(map, s, energy, a, b, cx.view.drums.fill, cx.view.drums.seed);
    // 小節の頭より少し早い音も、その小節のもの
    let early = TICKS / 24;
    let gone = n.list.iter().filter(|x| (a..b).contains(&(clip.at + x.at + early))).map(|x| x.id).collect();
    let add = v.into_iter().map(|x| Note { at: x.at - clip.at, ..x }).collect();
    cx.doc.notes.clear();
    cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add, set: vec![], remove: gone });
}

/// マスと、置いてある音
pub fn paint(ui: &egui::Ui, cx: &mut Cx, p: &Place, clip: &Clip, n: &NotesClip, map: &TimeMap, col: Color32) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(p.grid);
    q.rect_filled(p.grid, 0.0, pal.gray(26));
    let shown: Vec<(u8, f32)> = p.rows.iter().map(|k| (*k, p.row(*k))).filter(|r| r.1 + p.h > p.grid.top() && r.1 < p.grid.bottom()).collect();
    let (from, to) = (p.t(p.grid.left()).max(0.0), p.t(p.grid.right()).max(0.0));
    let end = clip.end(map);
    let wide = (p.cell as f64 / p.span.per()) as f32;
    let mut at = map.bar_of(from as Tick).0;
    while (at as f64) < to {
        let (a, b) = map.bar_of(at);
        let beat_ = map.meter(a).beat_len();
        let mut t = a;
        while t < b {
            // 細かすぎるときは、1 拍ごとに
            let len = if wide >= 6.0 { p.cell } else { beat_.max(p.cell) }.min(b - t);
            let (x0, x1) = (p.x(t as f64), p.x((t + len) as f64));
            if x1 > p.grid.left() && x0 < p.grid.right() {
                let inside = t + len > clip.at && t < end;
                let base = if (t - a) / beat_ % 2 == 0 { 56 } else { 45 };
                let c = pal.gray(if inside { base } else { 32 });
                for (_, y) in &shown {
                    q.rect_filled(Rect::from_min_max(pos2(x0 + 1.0, y + 1.0), pos2(x1 - 1.0, y + p.h - 1.0)), 3.0, c);
                }
            }
            t += len;
        }
        let x = p.x(a as f64);
        q.line_segment([pos2(x, p.grid.top()), pos2(x, p.grid.bottom())], Stroke::new(1.5, pal.gray(110)));
        at = b;
    }
    let now = if cx.player.playing() { cx.now() } else { f64::MIN };
    let part = own(n);
    for (t, _, x) in n.unrolled() {
        let r = p.note(clip.at + t, &Note { at: 0, ..x.clone() });
        if !r.intersects(p.grid) {
            continue;
        }
        // くり返しの分は、うすく
        let copy = t >= part;
        let ringing = (0.0..p.cell as f64).contains(&(now - (clip.at + t) as f64));
        let c = roll::note_color(col, x.vel, pal.dark);
        let c = if ringing { mix(c, Color32::WHITE, 0.55) } else { c };
        let k = |c: Color32, a: u8| if copy { alpha(c, (a as f32 * 0.45) as u8) } else { alpha(c, a) };
        q.rect_filled(r, 3.0, k(c, if x.mute { 26 } else { 80 }));
        if x.mute {
            q.rect_stroke(r, 3.0, Stroke::new(1.0, k(c, 200)), egui::StrokeKind::Inside);
        } else {
            // 強いほど、高くまで塗る
            let h = r.height() * (0.3 + 0.7 * x.vel as f32 / 127.0);
            q.rect_filled(r.with_min_y(r.bottom() - h), 3.0, k(c, 255));
        }
        if !copy && cx.doc.notes.contains(&x.id) {
            q.rect_stroke(r, 3.0, Stroke::new(2.0, pal.pick(Color32::WHITE, Color32::from_gray(10))), egui::StrokeKind::Inside);
        }
    }
    // 1 つもないときの、はじめの一言
    if n.list.is_empty() {
        let text = if kit(cx).is_some() { tr!("マスを押すと、その行のスライスが鳴る音符を置けます。横になぞると続けて置けます") } else { tr!("マスを押すと音を置けます。横になぞると続けて置けます。上の「パターン」から、よくあるリズムも選べます") };
        q.text(p.grid.center(), Align2::CENTER_CENTER, text, FontId::proportional(13.0), pal.text());
    }
}

/// 左の、楽器の名前。押すと鳴り（右ほど強く）、M でその行を鳴らさない。右クリックで行の操作
pub fn names(ui: &mut egui::Ui, cx: &mut Cx, p: &Place, track: &Track, clip: &Clip, n: &NotesClip) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(p.keys);
    q.rect_filled(p.keys, 0.0, pal.gray(30));
    let r = ui.interact(p.keys, Id::unique("roll-keys"), Sense::click_and_drag());
    let over = ui.ctx().pointer_hover_pos().filter(|o| p.keys.contains(*o) && r.hovered());
    let ringing = cx.view.touch.as_ref().map(|t| t.1);
    let mute = |row: Rect| Rect::from_center_size(pos2(row.right() - 14.0, row.center().y), vec2(18.0, (p.h - 6.0).min(18.0)));
    let of = |k: u8| n.list.iter().filter(move |x| x.key == k);
    let kit = track.slicer().map(|p| p.as_ref());
    for k in &p.rows {
        let row = Rect::from_min_size(pos2(p.keys.left(), p.row(*k)), vec2(p.keys.width(), p.h));
        if !row.intersects(p.keys) {
            continue;
        }
        let here = over.is_some_and(|o| row.contains(o));
        q.rect_filled(row.shrink2(vec2(0.0, 0.5)), 0.0, if ringing == Some(*k) || cx.view.midi.holds(&track.id, *k) { pal.accent_fill(120) } else { pal.gray(if here { 62 } else { 46 }) });
        let used = of(*k).count();
        text_in(&q, Rect::from_min_max(row.min + vec2(8.0, 0.0), row.max - vec2(26.0, 0.0)), &name(kit, *k), (p.h * 0.48).clamp(9.5, 13.0), if used > 0 { pal.text() } else { pal.text_weak() });
        let off = used > 0 && of(*k).all(|x| x.mute);
        if used > 0 && (off || here) {
            let m = mute(row);
            q.rect_filled(m, 3.0, if off { Color32::from_rgb(226, 96, 82) } else { pal.gray(78) });
            q.text(m.center(), Align2::CENTER_CENTER, "M", FontId::proportional(11.0), if off { Color32::WHITE } else { pal.text() });
        }
    }
    q.line_segment([p.keys.right_top(), p.keys.right_bottom()], Stroke::new(1.0, pal.gray(16)));
    if let Some((o, k)) = over.and_then(|o| Some((o, p.inside(o.y)?))) {
        let row = Rect::from_min_size(pos2(p.keys.left(), p.row(k)), vec2(p.keys.width(), p.h));
        let on_m = mute(row).contains(o) && of(k).next().is_some();
        let (pressed, down) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down()));
        if on_m {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if pressed {
                let off = of(k).all(|x| x.mute);
                cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add: vec![], set: of(k).map(|x| NoteChange { id: x.id, mute: Some(!off), ..Default::default() }).collect(), remove: vec![] });
            }
        } else if down && r.is_pointer_button_down_on() {
            cx.press(&track.id, k, (40.0 + 87.0 * ((o.x - p.keys.left()) / p.keys.width()).clamp(0.0, 1.0)) as u8);
        }
        if r.secondary_clicked() {
            cx.view.drums.row = k;
        }
    }
    r.context_menu(|ui| row_menu(ui, cx, p, clip, n));
    // いちばん下に、行を足すボタン
    let y = p.row(*p.rows.last().unwrap_or(&36)) + p.h + 4.0;
    if y + 22.0 < p.keys.bottom() && kit.is_none() {
        let at = Rect::from_min_size(pos2(p.keys.left() + 6.0, y), vec2(p.keys.width() - 12.0, 22.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            ui.menu_button(tr!("+ 楽器の行"), |ui| {
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    for k in beat::others(&p.rows) {
                        if ui.button(name(None, k)).clicked() {
                            cx.view.drums.more.push(k);
                            cx.touch(&track.id, k, 96);
                            ui.close();
                        }
                    }
                });
            });
        });
    }
}

fn row_menu(ui: &mut egui::Ui, cx: &mut Cx, p: &Place, clip: &Clip, n: &NotesClip) {
    let k = cx.view.drums.row;
    let v: Vec<u32> = n.list.iter().filter(|x| x.key == k).map(|x| x.id).collect();
    let kit = kit(cx);
    let kit = kit.as_deref();
    ui.label(egui::RichText::new(tf!("{} ({} 個)", name(kit, k), v.len())).weak());
    let mut close = true;
    if ui.add_enabled(!v.is_empty(), egui::Button::new(tr!("この楽器の音を全部選ぶ"))).clicked() {
        cx.doc.notes = v.iter().copied().collect();
    } else if ui.add_enabled(!v.is_empty(), egui::Button::new(tr!("この楽器の音を全部消す"))).clicked() {
        cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add: vec![], set: vec![], remove: v });
    } else if v.is_empty() && cx.view.drums.more.contains(&k) && ui.button(tr!("この行を閉じる")).clicked() {
        cx.view.drums.more.retain(|x| *x != k);
    } else {
        close = false;
        ui.add_enabled_ui(!v.is_empty(), |ui| {
            ui.menu_button(tr!("ほかの楽器に替える"), |ui| {
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    let more = if kit.is_some() { vec![] } else { beat::others(&p.rows) };
                    for to in p.rows.iter().rev().copied().chain(more).filter(|x| *x != k) {
                        if ui.button(name(kit, to)).clicked() {
                            cx.doc.apply(Op::EditNotes { clip: clip.id.clone(), add: vec![], set: v.iter().map(|id| NoteChange { id: *id, key: Some(to), ..Default::default() }).collect(), remove: vec![] });
                            ui.close();
                        }
                    }
                });
            });
        });
    }
    if close {
        ui.close();
    }
}

/// マスを押す・なぞる: 空なら置き、強さが違えば変え、同じなら消す
pub fn input(ui: &mut egui::Ui, cx: &mut Cx, map: &TimeMap, track: &Track, clip: &Clip, n: &NotesClip, p: &Place, r: &egui::Response) {
    let (pressed, down, pos) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.latest_pos()));
    let Some(at) = pos else { return };
    let part = own(n);
    // その横の位置のマスの頭（クリップの頭から）。くり返しの所は、もとの 1 回分の中の所に
    let cell = |x: f32| -> Option<Tick> {
        let t = p.t(x);
        let c = (t >= clip.at as f64).then(|| (snap_down(map, t, p.cell) - clip.at).max(0))?;
        // くり返すクリップの、終わりより右には置かない（鳴らない所に、見えない音がたまる）
        if part < n.len { (c < n.len).then(|| c % part) } else { Some(c) }
    };
    let of = |key: u8, c: Tick| n.list.iter().filter(move |x| x.key == key && (beat::cell(map, clip.at + x.at, p.cell) - clip.at).max(0) == c);
    if r.hovered() && matches!(cx.view.roll_drag, RollDrag::None) && p.inside(at.y).is_some() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if pressed
        && r.hovered()
        && r.contains_pointer()
        && let (Some(key), Some(c)) = (p.inside(at.y), cell(at.x))
    {
        // 跳ねた音などは、絵が隣のマスにはみ出す。見えている音を押したら、その音のマスに
        let seen = n.list.iter().rev().find(|x| p.note(clip.at, x).contains(at));
        let c = seen.map_or(c, |x| (beat::cell(map, clip.at + x.at, p.cell) - clip.at).max(0));
        let vel = cx.view.drums.hit;
        let how = match of(key, c).next() {
            None => How::Put,
            Some(x) if level(x.vel) == level(vel) => How::Erase,
            Some(_) => How::Strength,
        };
        if how != How::Erase {
            cx.touch(&track.id, key, vel);
        }
        (cx.view.roll_len, cx.view.roll_hidden) = (n.len, roll::hidden(n));
        cx.doc.notes.clear();
        cx.view.roll_drag = RollDrag::Cells(Cells { key, how, vel, x: at.x, from: c, first: n.last_id() + 1, seen: vec![], add: vec![], set: vec![], gone: vec![] });
    }
    let RollDrag::Cells(mut d) = std::mem::take(&mut cx.view.roll_drag) else { return };
    // 速く動かしても抜けないように、前の所から今の所まで
    let wide = ((p.cell as f64 / p.span.per()) as f32).max(1.0);
    let steps = ((at.x - d.x).abs() / wide * 2.0).ceil().clamp(1.0, 4000.0) as usize;
    let mut changed = false;
    for i in 0..=steps {
        let Some(c) = cell(d.x + (at.x - d.x) * i as f32 / steps as f32) else { continue };
        // 押したままの所では、押した音のマスだけ
        let c = if at.x == d.x { d.from } else { c };
        if d.seen.contains(&c) {
            continue;
        }
        d.seen.push(c);
        let here: Vec<u32> = of(d.key, c).map(|x| x.id).collect();
        match d.how {
            How::Put if here.is_empty() => {
                let len = hit(track, map, clip.at + c, d.key, p.cell.min(TICKS / 8));
                d.add.push(Note { id: d.first + d.add.len() as u32, ..Note::new(c, len, d.key, d.vel) });
                changed = true;
            }
            How::Erase if !here.is_empty() => {
                d.gone.extend(here);
                changed = true;
            }
            How::Strength if !here.is_empty() => {
                d.set.extend(here.into_iter().map(|id| NoteChange { id, vel: Some(d.vel), ..Default::default() }));
                changed = true;
            }
            _ => {}
        }
    }
    d.x = at.x;
    if changed {
        let end = d.add.iter().map(|x| x.at + x.len).max().unwrap_or(0);
        let mut ops = vec![Op::EditNotes { clip: clip.id.clone(), add: d.add.clone(), set: d.set.clone(), remove: d.gone.clone() }];
        ops.extend(roll::grow(clip, n, cx.view.roll_len, roll::nearest(&cx.view.roll_hidden, |_| false), map, end));
        cx.doc.live("cells", ops);
    }
    if down {
        let dt = ui.input(|i| i.stable_dt.min(0.05));
        let x = (at.x - p.grid.right()).max(0.0) - (p.grid.left() - at.x).max(0.0);
        if x != 0.0 {
            cx.view.roll.scroll(x.clamp(-60.0, 60.0) * dt * 12.0);
        }
        cx.view.roll_drag = RollDrag::Cells(d);
    } else {
        cx.doc.end_drag();
    }
}

pub fn wheel(ui: &mut egui::Ui, cx: &mut Cx, area: Rect, g: Rect) {
    let Some(at) = ui.ctx().pointer_hover_pos().filter(|q| ui.rect_contains_pointer(area) && area.contains(*q)) else { return };
    let (s, zoom, m) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers));
    let look = &mut cx.view.drums;
    if zoom != 1.0 {
        let k = 1.25f64.powf((zoom as f64).ln() / 0.2);
        cx.view.roll.zoom((at.x - g.left()).clamp(0.0, g.width().max(0.0)), k);
    } else if m.alt && s != egui::Vec2::ZERO {
        let v = if s.y != 0.0 { s.y } else { s.x };
        (look.h, look.own) = ((look.h * 1.12f32.powf(v / 40.0)).clamp(ROW.0, ROW.1), true);
    } else if m.shift || s.x != 0.0 {
        cx.view.roll.scroll(-(s.x + s.y) * 2.0);
    } else if s.y != 0.0 {
        look.top -= s.y / look.h * 1.5;
    }
}

/// 開いたとき: なるべく全部の行が入る高さにして、入りきらなければ、下（キックとスネア）を見せる
pub fn fit(cx: &mut Cx, tall: f32, count: usize) {
    let l = &mut cx.view.drums;
    if !l.own {
        l.h = (tall / count.max(1) as f32).clamp(ROW.0, USUAL);
    }
    l.top = (count as f32 - tall / l.h).max(0.0);
}

/// 見える範囲に収める
pub fn hold(cx: &mut Cx, tall: f32, count: usize) {
    let l = &mut cx.view.drums;
    l.top = l.top.clamp(0.0, (count as f32 + 1.2 - tall / l.h).max(0.0));
}

/// 選んでいる音を、上か下の行の楽器へ
pub fn shift_rows(cx: &Cx, n: &NotesClip, v: &[Note], up: i32) -> Option<Vec<NoteChange>> {
    let rows = rows(cx, n);
    let at = |k: u8| rows.iter().position(|x| *x == k).map(|i| i as i32);
    let to: Option<Vec<u8>> = v.iter().map(|x| at(x.key).and_then(|i| rows.get(usize::try_from(i - up).ok()?).copied())).collect();
    Some(v.iter().zip(to?).map(|(x, k)| NoteChange { id: x.id, key: Some(k), ..Default::default() }).collect())
}

/// ドラムのトラックで、マス目を出しているか
pub fn shown(cx: &Cx) -> bool {
    cx.view.drums.on && cx.doc.opened().is_some_and(|(t, _)| t.is_drums())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2};
    use lemonteavideo_song::Song;
    use lemonteavideo_song::model::Source;
    use std::sync::Arc;

    const STEP: Tick = TICKS / 4;

    /// ドラムのトラックの、1 小節のクリップを開いた画面
    fn screen(cycle: Option<Tick>, len: Tick) -> Cx {
        let mut c = Clip::notes(0, len, vec![]);
        if let lemonteavideo_song::model::Body::Notes(n) = &mut c.body {
            n.cycle = cycle;
        }
        let mut doc = Doc::new(Song::default(), None);
        doc.apply(Op::AddTrack { track: Track { source: Source::Synth { preset: "drums".into(), values: Default::default() }, clips: vec![Arc::new(c)], ..Default::default() }, index: None }).unwrap();
        let id = doc.song().tracks[0].clips[0].id.clone();
        doc.show_clip(&id);
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        cx.view.drums.on = true;
        cx
    }

    struct Screen {
        ctx: egui::Context,
        cx: Cx,
    }

    impl Screen {
        fn new(cycle: Option<Tick>, len: Tick) -> Screen {
            let mut s = Screen { ctx: egui::Context::default(), cx: screen(cycle, len) };
            s.frame(vec![]);
            s.frame(vec![]);
            s
        }

        fn frame(&mut self, events: Vec<Event>) {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 620.0))), events, focused: true, ..Default::default() };
            self.ctx.run_ui(input, |ui| roll::show(ui, &mut self.cx)).textures_delta.clear();
        }

        fn center(&self, at: Tick, key: u8) -> Pos2 {
            let (l, rows) = (&self.cx.view.drums, rows(&self.cx, self.cx.doc.opened().unwrap().1.as_notes().unwrap()));
            let i = rows.iter().position(|k| *k == key).unwrap() as f32;
            pos2(l.grid.left() + self.cx.view.roll.x(at as f64 + STEP as f64 / 2.0), l.grid.top() + (i - l.top + 0.5) * l.h)
        }

        /// マス `a` を押して、`b` まで引いて離す
        fn drag(&mut self, key: u8, a: Tick, b: Tick) {
            let (p, q) = (self.center(a, key), self.center(b, key));
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![Event::PointerMoved(p)]);
            self.frame(vec![button(p, true)]);
            self.frame(vec![Event::PointerMoved(q)]);
            self.frame(vec![button(q, false)]);
            self.frame(vec![]);
        }

        fn hits(&self) -> Vec<(Tick, u8, u8)> {
            let mut v: Vec<_> = self.cx.doc.opened().unwrap().1.as_notes().unwrap().list.iter().map(|n| (n.at / STEP, n.key, n.vel)).collect();
            v.sort_unstable();
            v
        }
    }

    #[test]
    fn cells_are_put_changed_and_erased() {
        let mut s = Screen::new(None, TICKS * 4);
        s.drag(36, 0, 0);
        assert_eq!(s.hits(), [(0, 36, 96)]);
        // 速くなぞっても、間が抜けない
        s.drag(42, STEP * 2, STEP * 9);
        assert_eq!(s.hits().iter().filter(|h| h.1 == 42).map(|h| h.0).collect::<Vec<_>>(), (2..=9).collect::<Vec<_>>());
        // 1 回のなぞりは、1 回で戻る
        assert!(s.cx.doc.undo(false).is_some());
        assert_eq!(s.hits(), [(0, 36, 96)]);
        assert!(s.cx.doc.undo(true).is_some());
        // 強さの違うものは変わり、同じものは消える
        s.cx.view.drums.hit = 118;
        s.drag(42, STEP * 4, STEP * 5);
        assert_eq!(s.hits().iter().filter(|h| h.2 == 118).map(|h| h.0).collect::<Vec<_>>(), [4, 5]);
        s.drag(42, STEP * 4, STEP * 9);
        assert_eq!(s.hits().iter().filter(|h| h.1 == 42).map(|h| h.0).collect::<Vec<_>>(), [2, 3]);
        s.cx.view.drums.hit = 96;
        s.drag(36, 0, 0);
        assert!(s.hits().iter().all(|h| h.1 == 42));
    }

    /// くり返しの所を押しても、もとの 1 回分に置かれる。クリップの終わりを越えたら、伸びる
    #[test]
    fn repeats_edit_the_first_round_and_clips_grow() {
        let mut s = Screen::new(Some(TICKS * 4), TICKS * 12);
        s.drag(38, TICKS * 4 + STEP * 4, TICKS * 4 + STEP * 4);
        assert_eq!(s.hits(), [(4, 38, 96)]);
        s.drag(38, STEP * 4, STEP * 4);
        assert!(s.hits().is_empty());
        let mut s = Screen::new(None, TICKS * 4);
        s.drag(38, TICKS * 4 + STEP, TICKS * 4 + STEP);
        let c = s.cx.doc.opened().unwrap().1;
        assert_eq!((s.hits(), c.as_notes().unwrap().len), (vec![(17, 38, 96)], TICKS * 8));
    }

    /// パターンは、前の音と入れ替わる。上下の矢印は、行の楽器へ
    #[test]
    fn patterns_replace_and_arrows_go_by_rows() {
        let mut s = Screen::new(None, TICKS * 8);
        s.drag(49, 0, 0);
        let (map, c) = (s.cx.doc.map(), s.cx.doc.opened().unwrap().1);
        lay(&mut s.cx, &map, &c, c.as_notes().unwrap(), backing::style("pop").unwrap(), 1);
        let v = s.hits();
        assert!(v.len() > 20 && v.iter().any(|h| h.1 == 36) && !v.iter().any(|h| h.1 == 49), "{v:?}");
        s.cx.view.drums.whole = false;
        let c = s.cx.doc.opened().unwrap().1;
        lay(&mut s.cx, &map, &c, c.as_notes().unwrap(), backing::style("dance").unwrap(), 1);
        let w = s.hits();
        assert_eq!(w.iter().filter(|h| h.0 >= 16).collect::<Vec<_>>(), v.iter().filter(|h| h.0 >= 16).collect::<Vec<_>>(), "2 小節目はそのまま");
        assert!(w.iter().any(|h| h.1 == 39 && h.0 < 16));
        // スネアを 1 つ下のキックへ
        let id = s.cx.doc.opened().unwrap().1.as_notes().unwrap().list.iter().find(|n| n.key == 38).unwrap().id;
        s.cx.doc.notes = [id].into();
        roll::shift(&mut s.cx, -1, 0);
        assert_eq!(s.cx.doc.opened().unwrap().1.as_notes().unwrap().list.iter().find(|n| n.id == id).unwrap().key, 36);
        roll::shift(&mut s.cx, -1, 0);
        assert_eq!(s.cx.doc.opened().unwrap().1.as_notes().unwrap().list.iter().find(|n| n.id == id).unwrap().key, 36, "いちばん下では動かない");
    }
}

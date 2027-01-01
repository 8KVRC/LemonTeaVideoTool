//! 場面とコードの段（タイムラインの上の 2 行）と、場面の一覧の窓

use crate::parts::{self, alpha, mix, on_color, text_in};
use crate::view::{Cx, Drag, Snap, Span, snap, snap_down};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, PointerButton, Pos2, Rect, RichText, Sense, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::model::SectionKind;
use lemonteavideo_song::theory::Chord;
use lemonteavideo_song::{ChordAt, Op, Section, Song, TICKS, Tick, TimeMap};
use lemonteavideo_ui::theme::Pal;

/// コードのブロックの、つかんだ所
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Body,
    Left,
    Right,
}

/// 端をつかめる幅（画素）
const EDGE: f32 = 6.0;
/// コードの長さの下限
const LEAST: Tick = TICKS / 8;

pub fn color(k: SectionKind) -> Color32 {
    let [r, g, b] = parts::COLORS[match k {
        SectionKind::Intro => 5,
        SectionKind::Verse => 0,
        SectionKind::PreChorus => 2,
        SectionKind::Chorus => 1,
        SectionKind::Bridge => 3,
        SectionKind::Solo => 7,
        SectionKind::Break => 9,
        SectionKind::Outro => 10,
    }];
    Color32::from_rgb(r, g, b)
}

fn block(r: Rect, s: &Span, from: Tick, to: Tick) -> Rect {
    Rect::from_min_max(pos2(r.left() + s.x(from as f64) + 0.5, r.top() + 1.0), pos2(r.left() + s.x(to as f64) - 0.5, r.bottom() - 1.0))
}

fn part(b: Rect, x: f32) -> Part {
    let edge = EDGE.min(b.width() / 4.0);
    if x < b.left() + edge {
        Part::Left
    } else if x > b.right() - edge {
        Part::Right
    } else {
        Part::Body
    }
}

/// 段の物を動かす間隔: タイムラインの「合わせる」のとおり。「自動」では、`least`（コードは拍、場面は小節）より細かくしない
fn step(cx: &Cx, map: &TimeMap, t: f64, least: Tick, free: bool) -> Tick {
    let s = cx.view.snap.step(&cx.view.span, map, t.max(0.0) as Tick);
    if free {
        1
    } else if cx.view.snap == Snap::Auto {
        s.max(least)
    } else {
        s
    }
}

fn hint(ui: &egui::Ui, r: Rect, text: &str) {
    ui.painter_at(r).text(pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(10.5), Pal::of(ui).text_weak());
}

/// 右クリックした所の時刻を覚えておき、メニューを出している間、それを返す
fn menu_at(ui: &egui::Ui, id: &str, e: &egui::Response, at: impl Fn(Pos2) -> Tick) -> Tick {
    let id = Id::unique(id);
    if e.secondary_clicked()
        && let Some(p) = e.interact_pointer_pos()
    {
        ui.data_mut(|d| d.insert_temp(id, at(p)));
    }
    ui.data(|d| d.get_temp(id)).unwrap_or(0)
}

// ---- コード ----

/// `t` の小節の中の、コードのない所（始まりと終わり）
pub fn gap(song: &Song, map: &TimeMap, t: Tick) -> (Tick, Tick) {
    let (a, b) = map.bar_of(t);
    let from = song.chords.iter().map(|c| c.at + c.len).filter(|e| *e <= t && *e > a).max().unwrap_or(a);
    let to = song.chords.iter().map(|c| c.at).filter(|s| *s > t && *s < b).min().unwrap_or(b);
    (from, to)
}

/// 何もない所に、新しく書くコードの範囲。「合わせる」で間隔を決めてあれば、その 1 ます（拍より短くはしない）。なければ、小節の残り
fn room(song: &Song, map: &TimeMap, snap: Snap, t: Tick) -> (Tick, Tick) {
    let (a, b) = gap(song, map, t);
    match snap {
        Snap::Len(l) => {
            let at = snap_down(map, t as f64, l).max(a);
            (at, (at + l.max(map.meter(t).beat_len())).min(b))
        }
        _ => (a, b),
    }
}

/// `at` から始まるコードを、`text` に書き直す（なければ、そこに書く）。空なら消す。読めなければ false
pub fn write_chord(cx: &mut Cx, at: Tick, text: &str) -> bool {
    let song = cx.doc.song().clone();
    let len = match song.chords.iter().find(|c| c.at == at) {
        Some(c) => c.len,
        None => room(&song, &cx.doc.map(), cx.view.snap, at).1 - at,
    };
    let chords = match text.trim() {
        "" => vec![],
        t => match Chord::parse(t) {
            Some(chord) => vec![ChordAt { at, len, chord }],
            None => return false,
        },
    };
    cx.doc.apply(Op::SetChords { chords, from: Some(at), to: Some(at + len) });
    true
}

pub fn chords(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, r: Rect) {
    let pal = Pal::of(ui);
    let s = cx.view.span;
    let p = ui.painter_at(r);
    let time = |p: Pos2| s.t(p.x - r.left()).max(0.0);
    let all = ui.interact(r, Id::unique("chord-strip"), Sense::click());
    let idle = matches!(cx.view.drag, Drag::None);
    let write = |cx: &mut Cx, t: Tick| {
        let (at, text) = match song.chords.iter().find(|x| (x.at..x.at + x.len).contains(&t)) {
            Some(x) => (x.at, x.chord.name(song.key_at(x.at).flats())),
            None => (room(song, map, cx.view.snap, t).0, String::new()),
        };
        cx.view.rename = Some((format!("chord:{at}"), text));
    };
    for (i, x) in song.chords.iter().enumerate() {
        let b = block(r, &s, x.at, x.at + x.len);
        if b.right() < r.left() || b.left() > r.right() {
            continue;
        }
        let e = ui.interact(b.intersect(r), Id::unique(("chord", i)), Sense::click_and_drag());
        p.rect_filled(b, 2.0, pal.gray(if e.hovered() && idle { 72 } else { 58 }));
        text_in(&p, Rect::from_min_max(pos2(b.left().max(r.left()) + 4.0, b.top()), pos2(b.right() - 1.0, b.bottom())), &x.chord.name(song.key_at(x.at).flats()), 11.0, pal.text());
        if idle && e.hovered()
            && let Some(at) = ui.input(|i| i.pointer.hover_pos())
        {
            ui.ctx().set_cursor_icon(if part(b, at.x) == Part::Body { CursorIcon::Grab } else { CursorIcon::ResizeHorizontal });
        }
        if e.drag_started_by(PointerButton::Primary)
            && let Some(o) = ui.input(|i| i.pointer.press_origin())
        {
            let part = part(b, o.x);
            let copy = part == Part::Body && ui.input(|i| i.modifiers.alt);
            let rest = song.chords.iter().enumerate().filter(|(k, _)| copy || *k != i).map(|(_, c)| *c).collect();
            cx.view.drag = Drag::Chord { rest, home: *x, grab: time(o), part, copy, moved: false };
        }
        if e.double_clicked() {
            write(cx, x.at);
        }
        e.on_hover_text(tr!("ドラッグで動かす (Alt で写す)。端を引くと、長さが変わる\nダブルクリックで書き直す")).context_menu(|ui| {
            if ui.button(tr!("書き直す...")).clicked() {
                write(cx, x.at);
                ui.close();
            }
            if ui.button(tr!("消す")).clicked() {
                cx.doc.apply(Op::SetChords { chords: vec![], from: Some(x.at), to: Some(x.at + x.len) });
                ui.close();
            }
        });
    }
    if song.chords.is_empty() && all.hovered() {
        hint(ui, r, tr!("ダブルクリックで、コードを書く"));
    }
    if all.double_clicked()
        && let Some(o) = all.interact_pointer_pos()
    {
        write(cx, time(o) as Tick);
    }
    let at = menu_at(ui, "chord-at", &all, |p| time(p) as Tick);
    all.context_menu(|ui| {
        if ui.button(tr!("コードを書く...")).clicked() {
            write(cx, at);
            ui.close();
        }
    });
}

/// コードのドラッグの続き。重なった所は、動かしているものが残る（ほかのコードは、そこまでに縮める）
#[allow(clippy::too_many_arguments)]
pub fn drag_chord(ui: &egui::Ui, cx: &mut Cx, map: &TimeMap, t: f64, free: bool, rest: &[ChordAt], home: ChordAt, grab: f64, part: Part, copy: bool, moved: &mut bool) {
    ui.ctx().set_cursor_icon(match part {
        Part::Body if copy => CursorIcon::Copy,
        Part::Body => CursorIcon::Grabbing,
        _ => CursorIcon::ResizeHorizontal,
    });
    *moved |= (t - grab).abs() >= 3.0 * cx.view.span.per();
    if !*moved {
        return;
    }
    let (by, end) = (t - grab, home.at + home.len);
    if end <= 0 {
        return; // 曲の頭より前にあるもの（壊れたファイルなど）
    }
    let on = |v: f64| {
        let s = step(cx, map, v, map.meter(v.max(0.0) as Tick).beat_len(), free);
        (snap(map, v, s), s)
    };
    let least = LEAST.min(home.len);
    let c = match part {
        Part::Body => ChordAt { at: on(home.at as f64 + by).0, ..home },
        Part::Left => {
            let (at, s) = on((home.at as f64 + by).min(end as f64 - 1.0));
            let at = if at >= end { at - s } else { at };
            // 間隔が広いと、内側へ引いても、外側の線のほうが近いことがある。そのときは、もとの端のまま
            let at = if by > 0.0 { at.max(home.at) } else { at }.min(end - least).max(0);
            ChordAt { at, len: end - at, ..home }
        }
        Part::Right => {
            let (to, s) = on((end as f64 + by).max(home.at as f64 + 1.0));
            let to = if to <= home.at { to + s } else { to };
            let to = if by < 0.0 { to.min(end) } else { to }.max(home.at + least);
            ChordAt { len: to - home.at, ..home }
        }
    };
    cx.doc.live("chord", vec![Op::SetChords { chords: rest.to_vec(), from: None, to: None }, Op::SetChords { chords: vec![c], from: Some(c.at), to: Some(c.at + c.len) }]);
}

// ---- 場面 ----

/// 名前から、場面の種類を見分ける（「サビ 2」→ サビ）。分からなければ None
fn kind_of(name: &str) -> Option<SectionKind> {
    kind_in(name, SectionKind::ALL.map(|k| (k.label(), k)))
}

/// `own` は、画面の言語での、種類の名前
fn kind_in(name: &str, own: [(&str, SectionKind); 8]) -> Option<SectionKind> {
    use SectionKind::*;
    const WORDS: [(&str, SectionKind); 23] = [
        ("イントロ", Intro),
        ("前奏", Intro),
        ("intro", Intro),
        ("aメロ", Verse),
        ("verse", Verse),
        ("bメロ", PreChorus),
        ("サビ前", PreChorus),
        ("prechorus", PreChorus),
        ("サビ", Chorus),
        ("chorus", Chorus),
        ("cメロ", Bridge),
        ("ブリッジ", Bridge),
        ("bridge", Bridge),
        ("間奏", Solo),
        ("ソロ", Solo),
        ("solo", Solo),
        ("interlude", Solo),
        ("落ちサビ", Break),
        ("ブレイク", Break),
        ("アウトロ", Outro),
        ("エンディング", Outro),
        ("outro", Outro),
        ("ending", Outro),
    ];
    // 大文字と小文字・全角の英字・空白・「-」の違いは見ない
    let plain = |s: &str| -> String {
        let half = |c: char| if ('Ａ'..='ｚ').contains(&c) { char::from_u32(c as u32 - 0xfee0).unwrap_or(c) } else { c };
        s.chars().map(half).filter(|c| !c.is_whitespace() && *c != '-').collect::<String>().to_lowercase()
    };
    let name = plain(name);
    // 「サビ」より「落ちサビ」「サビ前」を先に（いちばん長く合うもの）
    WORDS.iter().chain(&own).map(|(w, k)| (plain(w), *k)).filter(|(w, _)| name.contains(w)).max_by_key(|(w, _)| w.len()).map(|(_, k)| k)
}

/// `at` から始まる場面に名前を付ける（なければ作る）。種類（色と、伴奏の盛り上がり）は、名前から分かれば合わせる。空なら、種類の名前に戻す
pub fn name_scene(cx: &mut Cx, at: Tick, name: &str) {
    let mut v = cx.doc.song().sections.clone();
    let name = name.trim();
    let kind = kind_of(name);
    // 種類の名前そのものなら、名前としては持たない（ほかの言語の画面では、その言語の名前で出る）
    let own = |k: SectionKind| if name == k.label() { String::new() } else { name.to_string() };
    match v.iter_mut().find(|s| s.at == at) {
        Some(s) if s.label() == name => return,
        Some(s) => {
            s.kind = kind.unwrap_or(s.kind);
            s.name = own(s.kind);
        }
        None if name.is_empty() => return,
        None => {
            let kind = kind.unwrap_or_default();
            v.push(Section { at, kind, name: own(kind) });
        }
    }
    cx.doc.apply(Op::SetSections { sections: v });
}

/// 場面の名前を打つ窓を開く
fn rename(cx: &mut Cx, song: &Song, at: Tick) {
    let old = song.sections.iter().find(|x| x.at == at).map_or(String::new(), |x| x.label().to_string());
    cx.view.rename = Some((format!("section:{at}"), old));
}

fn remove(cx: &mut Cx, song: &Song, at: Tick) {
    cx.doc.apply(Op::SetSections { sections: song.sections.iter().filter(|y| y.at != at).cloned().collect() });
}

/// 場面の頭へ移る（見えていなければ、タイムラインも動かす）
fn jump(cx: &mut Cx, at: Tick) {
    cx.seek(at as f64);
    cx.view.aim = Some(at);
}

pub fn scenes(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, r: Rect) {
    let s = cx.view.span;
    let p = ui.painter_at(r);
    let time = |p: Pos2| s.t(p.x - r.left()).max(0.0);
    let bar = |p: Pos2| map.bar_of(time(p) as Tick).0;
    let end = song.end(map).max(song.sections.last().map_or(0, |x| map.bar_start(map.bar_beat(x.at).0 + 1)));
    let all = ui.interact(r, Id::unique("section-strip"), Sense::click());
    let idle = matches!(cx.view.drag, Drag::None);
    for (i, x) in song.sections.iter().enumerate() {
        let to = song.sections.get(i + 1).map_or(end, |n| n.at).max(x.at + 1);
        let b = block(r, &s, x.at, to);
        if b.right() < r.left() || b.left() > r.right() {
            continue;
        }
        let e = ui.interact(b.intersect(r), Id::unique(("scene", i)), Sense::click_and_drag());
        let c = color(x.kind);
        p.rect_filled(b, 2.0, alpha(if e.hovered() && idle { mix(c, Color32::WHITE, 0.2) } else { c }, 200));
        text_in(&p, Rect::from_min_max(pos2(b.left().max(r.left()) + 5.0, b.top()), pos2(b.right() - 2.0, b.bottom())), x.label(), 10.5, on_color(c));
        if idle && e.hovered()
            && let Some(at) = ui.input(|i| i.pointer.hover_pos())
        {
            ui.ctx().set_cursor_icon(if part(b, at.x) == Part::Left { CursorIcon::ResizeHorizontal } else { CursorIcon::PointingHand });
        }
        if e.drag_started_by(PointerButton::Primary)
            && let Some(o) = ui.input(|i| i.pointer.press_origin())
        {
            cx.view.drag = Drag::Scene { from: song.sections.clone(), index: i, grab: time(o), moved: false };
        }
        if e.clicked() {
            cx.seek(x.at as f64);
        }
        if e.double_clicked() {
            rename(cx, song, x.at);
        }
        let at = menu_at(ui, "section-at", &e, bar);
        e.on_hover_text(tr!("クリックで、ここへ移る。ドラッグで、始まりを動かす\nダブルクリックで、名前を変える")).context_menu(|ui| menu(ui, cx, song, map, at.max(x.at), Some(x)));
    }
    if song.sections.is_empty() && all.hovered() {
        hint(ui, r, tr!("ダブルクリックで、場面に名前を付ける (右クリックで、イントロ・サビなどから選ぶ)"));
    }
    if all.double_clicked()
        && let Some(o) = all.interact_pointer_pos()
    {
        rename(cx, song, bar(o));
    }
    let at = menu_at(ui, "section-at", &all, bar);
    all.context_menu(|ui| menu(ui, cx, song, map, at, None));
}

/// 右クリックのメニュー。`at` は、右クリックした小節の頭（`on` がそれより後から始まるなら、その始まり）。`on` は、右クリックした場面
fn menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap, at: Tick, on: Option<&Section>) {
    if let Some(x) = on {
        if ui.button(tf!("「{}」の名前を変える...", x.label())).clicked() {
            rename(cx, song, x.at);
            ui.close();
        }
        if ui.button(tf!("「{}」を消す", x.label())).clicked() {
            remove(cx, song, x.at);
            ui.close();
        }
        ui.separator();
    }
    ui.label(RichText::new(tf!("{} 小節から", map.bar_beat(at).0 + 1)).weak());
    if ui.button(tr!("名前を付ける...")).clicked() {
        rename(cx, song, at);
        ui.close();
    }
    let here = song.sections.iter().find(|x| x.at == at);
    for k in SectionKind::ALL {
        if ui.selectable_label(here.is_some_and(|x| x.kind == k && x.name.is_empty()), k.label()).clicked() {
            let mut v = song.sections.clone();
            v.retain(|x| x.at != at);
            v.push(Section { at, kind: k, name: String::new() });
            cx.doc.apply(Op::SetSections { sections: v });
            ui.close();
        }
    }
    ui.separator();
    if ui.checkbox(&mut cx.view.scenes, tr!("場面の一覧")).clicked() {
        ui.close();
    }
}

/// 場面の始まりのドラッグの続き。前後の場面は越えない
#[allow(clippy::too_many_arguments)]
pub fn drag_scene(ui: &egui::Ui, cx: &mut Cx, map: &TimeMap, t: f64, free: bool, from: &[Section], index: usize, grab: f64, moved: &mut bool) {
    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    *moved |= (t - grab).abs() >= 3.0 * cx.view.span.per();
    if !*moved {
        return;
    }
    let home = from[index].at;
    let want = (home as f64 + t - grab).max(0.0);
    let step = step(cx, map, want, map.meter(want as Tick).bar_len(), free);
    // 隣とは 1 拍は離す。隣が小節の途中にあっても、置くのは間隔の線の上に
    let apart = step.min(map.meter(want as Tick).beat_len()).max(LEAST);
    let low = index.checked_sub(1).map_or(0, |i| snap_down(map, (from[i].at + apart + step - 1) as f64, step));
    let high = from.get(index + 1).map_or(Tick::MAX, |n| snap_down(map, (n.at - apart).max(0) as f64, step));
    let mut sections = from.to_vec();
    sections[index].at = if low <= high { snap(map, want, step).clamp(low, high) } else { home };
    cx.doc.live("scene", vec![Op::SetSections { sections }]);
}

/// 場面の一覧の窓。押すと、そこへ移る
pub fn list(ctx: &egui::Context, cx: &mut Cx) {
    if !cx.view.scenes {
        return;
    }
    let mut open = true;
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let now = cx.now() as Tick;
    let screen = ctx.content_rect();
    let at = pos2(screen.right() - 620.0, screen.top() + 190.0).max(screen.min);
    egui::Window::new(tr!("場面の一覧")).id(Id::unique("scenes")).open(&mut open).collapsible(false).default_pos(at).default_size([280.0, 300.0]).min_size([220.0, 150.0]).show(ctx, |ui| {
        let pal = Pal::of(ui);
        let bar = map.bar_of(now).0;
        egui::Panel::bottom("scenes-add").show_separator_line(false).show(ui, |ui| {
            ui.add_space(4.0);
            if ui.button(tf!("+ 再生位置に足す ({} 小節目)", map.bar_beat(bar).0 + 1)).clicked() {
                rename(cx, &song, bar);
            }
        });
        if song.sections.is_empty() {
            ui.add(egui::Label::new(RichText::new(tr!("場面はまだありません。下のボタンか、タイムラインの「場面」の段のダブルクリックで、好きな名前を付けられます")).weak()).wrap());
            return;
        }
        let here = song.section_at(now).map(|x| x.at);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for x in &song.sections {
                let (r, e) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                let on = here == Some(x.at);
                let p = ui.painter_at(r);
                if on || e.hovered() {
                    p.rect_filled(r, 4.0, if on { pal.accent_fill(70) } else { pal.gray(50) });
                }
                p.rect_filled(Rect::from_center_size(pos2(r.left() + 12.0, r.center().y), vec2(12.0, 12.0)), 3.0, color(x.kind));
                p.text(pos2(r.left() + 56.0, r.center().y), Align2::RIGHT_CENTER, format!("{}", map.bar_beat(x.at).0 + 1), FontId::proportional(12.0), pal.text_weak());
                text_in(&p, Rect::from_min_max(pos2(r.left() + 68.0, r.top()), pos2(r.right() - 6.0, r.bottom())), x.label(), 13.5, pal.text());
                e.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, x.label()));
                if e.clicked() {
                    jump(cx, x.at);
                }
                if e.double_clicked() {
                    rename(cx, &song, x.at);
                }
                e.on_hover_text(tr!("クリックで、ここへ移る。ダブルクリックで、名前を変える\n右クリックで、種類を変える・消す")).context_menu(|ui| {
                    if ui.button(tr!("名前を変える...")).clicked() {
                        rename(cx, &song, x.at);
                        ui.close();
                    }
                    if ui.button(tr!("消す")).clicked() {
                        remove(cx, &song, x.at);
                        ui.close();
                    }
                    ui.separator();
                    ui.label(RichText::new(tr!("種類 (色と、伴奏を作るときの盛り上がり)")).weak());
                    for k in SectionKind::ALL {
                        if ui.selectable_label(x.kind == k, k.label()).clicked() {
                            let mut v = song.sections.clone();
                            v.iter_mut().filter(|y| y.at == x.at).for_each(|y| y.kind = k);
                            cx.doc.apply(Op::SetSections { sections: v });
                            ui.close();
                        }
                    }
                });
            }
        });
    });
    cx.view.scenes = open;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_is_found_in_the_name() {
        use SectionKind::*;
        for (name, kind) in [
            ("サビ 2", Some(Chorus)),
            ("落ちサビ", Some(Break)),
            ("サビ前", Some(PreChorus)),
            ("Ａメロ", Some(Verse)),
            ("2 番 B メロ", Some(PreChorus)),
            ("Pre-Chorus", Some(PreChorus)),
            ("CHORUS 1", Some(Chorus)),
            ("ギターソロ", Some(Solo)),
            ("Ending", Some(Outro)),
            ("語り", None),
            ("", None),
        ] {
            assert_eq!(kind_of(name), kind, "{name}");
        }
        // 種類の名前そのものは、その種類に。ほかの言語の画面でも
        assert!(SectionKind::ALL.iter().all(|k| kind_of(k.label()) == Some(*k)));
        let own = [("Intro", Intro), ("Verse", Verse), ("Pre-chorus", PreChorus), ("Chorus", Chorus), ("Bridge", Bridge), ("Interlude", Solo), ("Quiet chorus", Break), ("Outro", Outro)];
        assert!(own.iter().all(|(w, k)| kind_in(&format!("{w} 2"), own) == Some(*k)));
    }
}

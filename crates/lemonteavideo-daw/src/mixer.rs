//! ミキサー: トラック・バス・マスターの列。エフェクト・センド・左右・音量と、聞く音量。

use crate::arrange::switches;
use crate::parts::{self, alpha, on_color, text_in, track_color};
use crate::view::Cx;
use eframe::egui::{self, Color32, FontId, Id, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_playback::output::{self, DeviceInfo};
use lemonteavideo_song::edit::{ChannelChange, MASTER, MIN_DB};
use lemonteavideo_song::model::{Channel, Fx, Insert, Send, Track, TrackKind};
use lemonteavideo_song::{Op, Song};
use lemonteavideo_sound::fx;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::sync::Arc;

const W: f32 = 96.0;
pub fn show(ui: &mut egui::Ui, cx: &mut Cx) {
    let song = cx.doc.song().clone();
    let h = ui.available_height();
    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (i, t) in song.tracks.iter().enumerate() {
                strip(ui, cx, &song, Some((i, t)), &t.channel, h);
            }
            ui.add_space(8.0);
            strip(ui, cx, &song, None, &song.master, h);
            ui.add_space(8.0);
            monitor(ui, cx, &song, h);
            ui.add_space(8.0);
            second(ui, cx, h);
        });
    });
}

/// エフェクトの名前
pub fn fx_name(f: &Fx) -> String {
    match f {
        Fx::Builtin { kind, .. } => fx::kind(kind).map_or(kind.clone(), |k| lemonteavideo_i18n::tr(k.label).into()),
        Fx::Plugin(p) if p.name.is_empty() => p.id.clone(),
        Fx::Plugin(p) => p.name.clone(),
    }
}

fn set_channel(cx: &mut Cx, track: &str, change: ChannelChange, live: bool) {
    let op = Op::SetChannel { track: track.into(), change };
    if live {
        cx.doc.live(&format!("ch-{track}"), vec![op]);
    } else {
        cx.doc.apply(op);
    }
}

/// エフェクトを足すメニュー。足したら、その番号を返す
pub fn add_fx(ui: &mut egui::Ui, cx: &mut Cx, track: &str, c: &Channel) {
    for k in fx::KINDS {
        if ui.button(lemonteavideo_i18n::tr(k.label)).on_hover_text(lemonteavideo_i18n::tr(k.hint)).clicked() {
            let id = c.inserts.iter().map(|i| i.id).max().unwrap_or(0) + 1;
            let mut v = c.inserts.clone();
            v.push(Insert { id, on: true, ara: false, fx: Fx::Builtin { kind: k.id.into(), values: Default::default() } });
            if cx.doc.apply(Op::SetInserts { track: track.into(), inserts: v }).is_some() {
                cx.view.fx = Some((track.into(), id));
                cx.doc.track = Some(track.into());
            }
            ui.close();
        }
    }
    ui.separator();
    if lemonteavideo_core::edition::PLUGINS && ui.button(tr!("プラグイン (VST3・CLAP)...")).clicked() {
        cx.view.plugs.pick = Some(crate::plugs::Pick::Fx(track.into()));
        ui.close();
    }
}

fn strip(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: Option<(usize, &Arc<Track>)>, c: &Channel, h: f32) {
    let pal = Pal::of(ui);
    let id = t.map_or(MASTER, |t| t.1.id.as_str()).to_string();
    let col = t.map_or(Color32::from_rgb(230, 200, 110), |(i, t)| track_color(t, i));
    let on = cx.doc.track.as_deref() == Some(&id);
    let (rect, _) = ui.allocate_exact_size(vec2(W, h), Sense::hover());
    // 見えていない列は作らない（トラックが 100 本あっても軽いように）。次の列の番号は、見えているときと同じにする
    if !ui.is_rect_visible(rect) {
        ui.skip_ahead_auto_ids(1);
        return;
    }
    ui.painter().rect_filled(rect, 3.0, pal.gray(if on { 52 } else { 40 }));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(4.0, 0.0))).layout(egui::Layout::top_down(egui::Align::Center)));
    let ui = &mut ui;
    ui.spacing_mut().item_spacing = vec2(3.0, 3.0);
    // 名前
    let (head, r) = ui.allocate_exact_size(vec2(W - 8.0, 20.0), Sense::click());
    ui.painter().rect_filled(head, 3.0, col);
    let name = t.map_or(tr!("マスター").to_string(), |(_, t)| if t.name.is_empty() { crate::doc::kind_name(t.kind).into() } else { t.name.clone() });
    text_in(ui.painter(), head.shrink2(vec2(5.0, 0.0)), &name, 11.5, on_color(col));
    if r.clicked() || r.secondary_clicked() {
        cx.doc.track = Some(id.clone());
        cx.view.fx = None;
    }
    if let Some((_, t)) = t {
        r.context_menu(|ui| crate::arrange::track_menu(ui, cx, song, t));
    }
    // エフェクトとセンド（入り切らなければ、この中だけがスクロールする）
    let slots = (h * 0.36).clamp(58.0, 200.0);
    egui::ScrollArea::vertical().id_salt(("slots", &id)).max_height(slots).min_scrolled_height(slots).auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        inserts(ui, cx, &id, c, col);
        if t.is_some() {
            sends(ui, cx, song, &id, c, col);
        }
    });
    // 左右
    let mut p = (c.pan + 100.0) / 200.0;
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        let r = parts::knob(ui, 28.0, &mut p, 0.5, col).on_hover_text(tr!("左右の位置 (ダブルクリックで真ん中に戻す)"));
        if r.double_clicked() {
            set_channel(cx, &id, ChannelChange { pan: Some(0.0), ..Default::default() }, false);
        } else if r.changed() {
            let v = (p * 200.0 - 100.0).round();
            set_channel(cx, &id, ChannelChange { pan: Some(if v.abs() < 1.5 { 0.0 } else { v }), ..Default::default() }, true);
        }
        if r.drag_stopped() {
            cx.doc.end_drag();
        }
        ui.label(RichText::new(pan_text(c.pan)).size(10.5).weak());
    });
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        match t {
            Some((_, t)) => switches(ui, cx, t),
            None => {
                if parts::toggle(ui, "M", c.mute, Color32::from_rgb(235, 110, 90), tr!("ミュート: 鳴らさない")).clicked() {
                    set_channel(cx, MASTER, ChannelChange { mute: Some(!c.mute), ..Default::default() }, false);
                }
            }
        }
    });
    // フェーダーとメーター
    let left = rect.bottom() - ui.cursor().top() - if t.is_some() { 54.0 } else { 28.0 };
    let size = vec2(34.0, left.max(50.0));
    // オートメーションで動いている間は、その値を見せる（つまみでは動かさない）
    let now = cx.now();
    let moving = t.and_then(|t| crate::autos::gain(t.1, now));
    let mut g = moving.unwrap_or(c.gain_db);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        let mut r = parts::fader(ui, size, &mut g, col);
        if moving.is_some() {
            r = r.on_hover_text(tr!("音量は、オートメーションで動いています。直すには、トラックの「A」で段を出してください"));
        }
        if r.changed() && moving.is_none() {
            set_channel(cx, &id, ChannelChange { gain_db: Some(g), ..Default::default() }, true);
        }
        if r.drag_stopped() {
            cx.doc.end_drag();
        }
        let (m, r) = ui.allocate_exact_size(vec2(14.0, size.y), Sense::click());
        if let Some(l) = cx.levels.get(&id) {
            parts::meter(ui.painter(), pal, m, l, true);
            if l.over {
                ui.painter().rect_filled(Rect::from_min_size(m.min, vec2(m.width(), 5.0)), 0.0, Color32::from_rgb(240, 60, 50));
            }
        }
        // 0 dB を超えた知らせは、クリックで消す
        if r.on_hover_text(tr!("音の大きさ。上の赤は 0 dB を超えた知らせ (クリックで消す)")).clicked()
            && let Some(l) = cx.levels.get_mut(&id)
        {
            l.over = false;
        }
    });
    let mut v = g;
    let r = ui.add(egui::DragValue::new(&mut v).speed(0.1).range(MIN_DB..=24.0).custom_formatter(|v, _| format!("{} dB", parts::db_text(v))).custom_parser(parts::parse_db).update_while_editing(false));
    if r.changed() && moving.is_none() {
        set_channel(cx, &id, ChannelChange { gain_db: Some(v), ..Default::default() }, r.dragged());
    }
    if r.drag_stopped() {
        cx.doc.end_drag();
    }
    if let Some((_, t)) = t {
        output(ui, cx, song, t);
    }
}

pub fn pan_text(p: f64) -> String {
    if p == 0.0 { tr!("中央").into() } else if p < 0.0 { tf!("左 {:.0}", -p) } else { tf!("右 {:.0}", p) }
}

fn output(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Track) {
    let name = |id: &Option<String>| match id {
        None => tr!("マスター").to_string(),
        Some(b) => song.track(b).map_or("?".into(), |t| t.name.clone()),
    };
    let text = if t.channel.cue { tr!("自分だけ").to_string() } else { name(&t.channel.output) };
    ui.add_enabled_ui(!t.channel.cue, |ui| {
        egui::ComboBox::from_id_salt(("out", &t.id)).width(W - 10.0).selected_text(RichText::new(text).size(10.5)).truncate().show_ui(ui, |ui| {
            let list = std::iter::once(None).chain(song.tracks.iter().filter(|b| b.kind == TrackKind::Bus && b.id != t.id).map(|b| Some(b.id.clone())));
            for o in list {
                if ui.selectable_label(t.channel.output == o, name(&o)).clicked() && t.channel.output != o {
                    set_channel(cx, &t.id, ChannelChange { output: Some(o), ..Default::default() }, false);
                }
            }
        })
        .response
        .on_hover_text(tr!("出力先"));
    });
}

/// 並んだ欄の 1 行。(行の範囲, 名前の所の操作)
fn slot(ui: &mut egui::Ui, id: Id, text: &str, on: bool, picked: bool, col: Color32) -> egui::Response {
    let pal = Pal::of(ui);
    let (r, _) = ui.allocate_exact_size(vec2(W - 14.0, 17.0), Sense::hover());
    let resp = ui.interact(r, id, Sense::click());
    let bg = if picked { alpha(col, 120) } else { pal.gray(if resp.hovered() { 76 } else { 60 }) };
    ui.painter().rect_filled(r, 2.0, bg);
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 1.0, if on { pal.fg(col) } else { pal.gray(84) });
    text_in(ui.painter(), r.shrink2(vec2(6.0, 0.0)), text, 10.5, if on { pal.text() } else { pal.text_disabled() });
    resp
}

fn inserts(ui: &mut egui::Ui, cx: &mut Cx, track: &str, c: &Channel, col: Color32) {
    ui.vertical_centered(|ui| {
        for (i, x) in c.inserts.iter().enumerate() {
            let picked = cx.view.fx.as_ref().is_some_and(|f| f.0 == track && f.1 == x.id);
            let r = slot(ui, Id::unique(("ins", track, x.id)), &fx_name(&x.fx), x.on, picked, col).on_hover_text(if matches!(x.fx, Fx::Plugin(_)) { tr!("クリックで調整、ダブルクリックでプラグインの画面、右クリックでオン・オフや並べ替え") } else { tr!("クリックで調整、右クリックでオン・オフや並べ替え") });
            let key = lemonteavideo_sound::plug::key(track, Some(x.id));
            if matches!(x.fx, Fx::Plugin(_)) {
                crate::plugs::mark(ui, cx, &key, r.rect);
                if r.double_clicked() {
                    crate::plugs::open(cx, &key);
                }
            }
            if r.clicked() {
                cx.view.fx = Some((track.into(), x.id));
                cx.doc.track = Some(track.into());
            }
            r.context_menu(|ui| {
                let mut v = c.inserts.clone();
                let mut go = false;
                if matches!(x.fx, Fx::Plugin(_)) && ui.button(tr!("プラグインの画面を開く")).clicked() {
                    crate::plugs::open(cx, &key);
                    ui.close();
                }
                if ui.selectable_label(x.on, tr!("使う")).clicked() {
                    v[i].on = !x.on;
                    go = true;
                }
                if ui.add_enabled(i > 0, egui::Button::new(tr!("上へ"))).clicked() {
                    v.swap(i, i - 1);
                    go = true;
                }
                if ui.add_enabled(i + 1 < v.len(), egui::Button::new(tr!("下へ"))).clicked() {
                    v.swap(i, i + 1);
                    go = true;
                }
                if ui.button(tr!("外す")).clicked() {
                    v.remove(i);
                    go = true;
                }
                if go {
                    cx.doc.apply(Op::SetInserts { track: track.into(), inserts: v });
                    ui.close();
                }
            });
        }
        ui.menu_button(RichText::new(tr!("+ エフェクト")).size(10.5), |ui| add_fx(ui, cx, track, c));
    });
}

fn sends(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, track: &str, c: &Channel, col: Color32) {
    let buses: Vec<&Arc<Track>> = song.tracks.iter().filter(|b| b.kind == TrackKind::Bus && b.id != track).collect();
    for (i, s) in c.sends.iter().enumerate() {
        let name = song.track(&s.to).map_or("?".into(), |t| t.name.clone());
        ui.horizontal(|ui| {
            let mut t = parts::db_place(s.gain_db);
            let r = parts::knob(ui, 20.0, &mut t, 0.0, col).on_hover_text(tf!("「{name}」へ送る量: {} dB", parts::db_text(s.gain_db)));
            if r.changed() {
                let mut v = c.sends.clone();
                v[i].gain_db = parts::place_db(t);
                cx.doc.live(&format!("send-{track}-{i}"), vec![Op::SetSends { track: track.into(), sends: v }]);
            }
            if r.drag_stopped() {
                cx.doc.end_drag();
            }
            let r = ui.add(egui::Label::new(RichText::new(&name).size(10.5)).truncate().sense(Sense::click()));
            r.context_menu(|ui| {
                let mut v = c.sends.clone();
                let mut go = false;
                if ui.selectable_label(s.on, tr!("使う")).clicked() {
                    v[i].on = !s.on;
                    go = true;
                }
                if ui.selectable_label(s.pre, tr!("フェーダーの前から送る")).clicked() {
                    v[i].pre = !s.pre;
                    go = true;
                }
                if ui.button(tr!("外す")).clicked() {
                    v.remove(i);
                    go = true;
                }
                if go {
                    cx.doc.apply(Op::SetSends { track: track.into(), sends: v });
                    ui.close();
                }
            });
        });
    }
    let rest: Vec<&&Arc<Track>> = buses.iter().filter(|b| !c.sends.iter().any(|s| s.to == b.id)).collect();
    ui.menu_button(RichText::new(tr!("+ センド")).size(10.5), |ui| {
        ui.label(RichText::new(tr!("この音を、ほかのバスにも送ります (リバーブを何本かで一緒に使うときなど)")).small().weak());
        for b in rest {
            if ui.button(&b.name).clicked() {
                let mut v = c.sends.clone();
                v.push(Send { to: b.id.clone(), gain_db: -12.0, pre: false, on: true });
                cx.doc.apply(Op::SetSends { track: track.into(), sends: v });
                ui.close();
            }
        }
        if ui.button(tr!("新しいバスを作って送る")).clicked() {
            let keep = cx.doc.track.clone();
            let name = cx.doc.fresh_name(tr!("バス"));
            if let Some(o) = cx.doc.apply(Op::AddTrack { track: Track { name, kind: TrackKind::Bus, ..Default::default() }, index: None })
                && let Some(to) = o.created.first()
            {
                let mut v = c.sends.clone();
                v.push(Send { to: to.clone(), gain_db: -12.0, pre: false, on: true });
                cx.doc.apply(Op::SetSends { track: track.into(), sends: v });
            }
            cx.doc.track = keep;
            ui.close();
        }
    });
}

/// もう 1 つの出力: マスターの音を、別の機器にも流す
fn second(ui: &mut egui::Ui, cx: &mut Cx, h: f32) {
    let pal = Pal::of(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(210.0, h), Sense::hover());
    ui.painter().rect(rect, 3.0, pal.gray(33), Stroke::new(1.0, pal.gray(64)), egui::StrokeKind::Inside);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(8.0)).layout(egui::Layout::top_down(egui::Align::Min)));
    let ui = &mut ui;
    let mut s = cx.player.second.set().clone();
    ui.horizontal(|ui| {
        ui.checkbox(&mut s.on, "").on_hover_text(tr!("オンにすると流します"));
        ui.label(RichText::new(tr!("もう 1 つの出力")).size(12.0));
    });
    ui.add(egui::Label::new(RichText::new(tr!("マスターの音を、別の機器にも同時に流します。仮想オーディオデバイスを選ぶと、配信ソフトや通話アプリに渡せます")).size(10.0).weak()).wrap());
    ui.add_space(4.0);
    let id = Id::unique("second-devices");
    let open = egui::ComboBox::from_id_salt("second-device");
    // 一覧は、開いたときに調べ直す
    let devices: Vec<DeviceInfo> = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| {
        let v = output::list_devices();
        ui.data_mut(|d| d.insert_temp(id, v.clone()));
        v
    });
    let name = devices.iter().find(|d| d.id == s.device).map_or_else(|| if s.device.is_empty() { tr!("機器を選ぶ").to_string() } else { tr!("(見つかりません)").to_string() }, |d| d.name.clone());
    let r = open.width(rect.width() - 24.0).selected_text(&name).truncate().show_ui(ui, |ui| {
        for d in &devices {
            if ui.selectable_label(s.device == d.id, &d.name).clicked() {
                s.device = d.id.clone();
                s.on = true;
            }
        }
    });
    if r.response.on_hover_text(&name).clicked() {
        ui.data_mut(|d| d.remove::<Vec<DeviceInfo>>(id));
    }
    ui.checkbox(&mut s.cue, RichText::new(tr!("自分だけの音も流す")).size(11.0)).on_hover_text(tr!("メトロノームと、「自分だけに流す」にしたトラックの音も、一緒に流します"));
    if s.on {
        // 同じ機器だと、少し遅れた同じ音が重なる
        let same = cx.player.output().is_some_and(|o| cx.player.second.running() && o.device_name == name);
        let (text, col) = match cx.player.second.state() {
            _ if s.device.is_empty() => (tr!("機器を選んでください").to_string(), pal.text_weak()),
            _ if same => (tr!("聞いている機器と同じなので、音が重なります").to_string(), pal.err()),
            Some(t) => (t, if cx.player.second.error.is_some() { pal.err() } else { pal.text_weak() }),
            None => (String::new(), pal.text_weak()),
        };
        ui.add(egui::Label::new(RichText::new(text).size(10.0).color(col)).wrap());
    }
    let top = ui.cursor().top() + 4.0;
    let run = Rect::from_min_max(pos2(rect.center().x - 30.0, top), pos2(rect.center().x + 30.0, (rect.bottom() - 24.0).max(top + 40.0)));
    let shown = Id::unique("second-level");
    let mut l: parts::Level = ui.data(|d| d.get_temp(shown)).unwrap_or_default();
    l.feed(cx.player.second.peak(), ui.input(|i| i.stable_dt).min(0.1));
    ui.data_mut(|d| d.insert_temp(shown, l));
    parts::meter(ui.painter(), pal, Rect::from_min_max(pos2(run.right() - 14.0, run.top()), run.right_bottom()), &l, true);
    let mut v = 20.0 * (s.volume.max(1e-8) as f64).log10();
    let mut at = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(run.min, pos2(run.left() + 34.0, run.bottom()))));
    if parts::fader(&mut at, vec2(34.0, run.height()), &mut v, Color32::from_rgb(110, 190, 250)).changed() {
        s.volume = if v <= MIN_DB { 0.0 } else { 10f32.powf(v as f32 / 20.0).min(4.0) };
    }
    ui.painter().text(pos2(rect.center().x, rect.bottom() - 13.0), egui::Align2::CENTER_CENTER, format!("{} dB", parts::db_text(v.max(MIN_DB))), FontId::proportional(11.0), pal.text_weak());
    if s != *cx.player.second.set() {
        cx.player.second.change(s);
    }
}

/// 聞く音量と、自分だけの音
fn monitor(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, h: f32) {
    let pal = Pal::of(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(W + 26.0, h), Sense::hover());
    ui.painter().rect(rect, 3.0, pal.gray(33), Stroke::new(1.0, pal.gray(64)), egui::StrokeKind::Inside);
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(6.0)).layout(egui::Layout::top_down(egui::Align::Center)));
    let ui = &mut ui;
    let (r, _) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::hover());
    icons::paint_at(ui.painter(), r.center(), 18.0, Icon::Headphones, pal.gray(210));
    ui.label(RichText::new(tr!("聞く音")).size(12.0));
    ui.add(egui::Label::new(RichText::new(tr!("書き出しには関係ありません")).size(10.0).weak()).wrap());
    ui.add_space(4.0);
    ui.label(RichText::new(tr!("自分だけの音")).size(10.5));
    let mut g = song.cue.gain_db;
    let mut t = parts::db_place(g);
    let r = parts::knob(ui, 28.0, &mut t, 0.0, Color32::from_rgb(110, 190, 250)).on_hover_text(tr!("メトロノームと、「自分だけに流す」にしたトラックの音量"));
    if r.changed() {
        g = parts::place_db(t);
        let cue = lemonteavideo_song::Cue { gain_db: g, ..song.cue.clone() };
        cx.doc.live("cue", vec![Op::SetCue { cue }]);
    }
    if r.drag_stopped() {
        cx.doc.end_drag();
    }
    ui.label(RichText::new(format!("{} dB", parts::db_text(g))).size(10.5).weak());
    ui.add_space(4.0);
    ui.label(RichText::new(tr!("聞く音量")).size(10.5));
    let left = (rect.bottom() - ui.cursor().top() - 30.0).max(50.0);
    let mut v = 20.0 * (cx.player.volume().max(1e-8) as f64).log10();
    if parts::fader(ui, vec2(34.0, left), &mut v, Color32::from_rgb(110, 190, 250)).changed() {
        cx.player.set_volume(if v <= MIN_DB { 0.0 } else { 10f32.powf(v as f32 / 20.0).min(4.0) });
    }
    ui.painter().text(pos2(rect.center().x, rect.bottom() - 14.0), egui::Align2::CENTER_CENTER, format!("{} dB", parts::db_text(v.max(MIN_DB))), FontId::proportional(11.0), pal.text_weak());
}

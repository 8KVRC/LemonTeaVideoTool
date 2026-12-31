//! 右の欄: 選んでいるもの（トラックの音色・エフェクト・クリップ・音符）の調整。

use crate::parts::{self, alpha, track_color};
use crate::sounds;
use crate::view::Cx;
use eframe::egui::{self, Color32, Rect, RichText, Sense, Shape, Stroke, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::edit::{ClipChange, MASTER, NoteChange};
use lemonteavideo_song::model::{Body, Channel, Clip, Fx, Source, Stretch, Track, TrackKind};
use lemonteavideo_song::{Op, Song, TICKS, theory};
use lemonteavideo_sound::fx::{self, Param};
use lemonteavideo_sound::synth;
use lemonteavideo_sound::tempo::Beat;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn show(ui: &mut egui::Ui, cx: &mut Cx) {
    let song = cx.doc.song().clone();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(4.0);
        if let Some((track, id)) = cx.view.fx.clone() {
            let c: Option<&Channel> = if track == MASTER { Some(&song.master) } else { song.track(&track).map(|t| &t.channel) };
            match c.filter(|c| c.inserts.iter().any(|i| i.id == id)) {
                Some(c) => return effect(ui, cx, &track, id, c),
                None => cx.view.fx = None,
            }
        }
        if cx.doc.track.as_deref() == Some(MASTER) {
            ui.heading(tr!("マスター"));
            ui.label(RichText::new(tr!("すべての音が最後に通る所です。リミッターなどを足せます")).weak());
            ui.menu_button(tr!("+ エフェクト"), |ui| crate::mixer::add_fx(ui, cx, MASTER, &song.master));
        } else if let Some(t) = cx.doc.selected().cloned() {
            track(ui, cx, &song, &t);
        } else {
            ui.add_space(6.0);
            ui.label(RichText::new(tr!("トラック・クリップ・音符を選ぶと、ここで調整できます")).weak());
        }
        let picked = cx.doc.picked();
        if !picked.is_empty() {
            section(ui, &if picked.len() == 1 { tr!("クリップ").to_string() } else { tf!("クリップ ({} 個)", picked.len()) });
            clips(ui, cx, &song, &picked);
        }
        notes(ui, cx, &song);
        crate::voice::inspect(ui, cx);
    });
}

pub fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(text).strong());
}

fn track(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Arc<Track>) {
    let col = track_color(t, song.track_index(&t.id).unwrap_or(0));
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        ui.painter().rect_filled(r, 3.0, col);
        icons::paint_at(ui.painter(), r.center(), 12.0, crate::arrange::kind_icon(t), parts::on_color(col));
        let name = if t.name.is_empty() { crate::doc::kind_name(t.kind) } else { &t.name };
        ui.add(egui::Label::new(RichText::new(name).heading()).truncate()).on_hover_text(name);
    });
    if t.kind == TrackKind::Notes {
        ui.horizontal(|ui| {
            ui.label(tr!("音色"));
            let (mut plugin, mut slice) = (false, false);
            let r = ui.menu_button(sounds::source_name(&t.source), |ui| {
                let s = sounds::source_menu(ui);
                plugin = sounds::plugin_item(ui);
                slice = crate::slicer_ui::item(ui);
                s
            });
            if slice {
                cx.view.slicer.ask = Some(Some(t.id.clone()));
            }
            if plugin {
                cx.view.plugs.pick = Some(crate::plugs::Pick::Source(Some(t.id.clone())));
            }
            if let Some(Some(s)) = r.inner {
                cx.doc.apply(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(s), fixed: None, index: None });
            }
        });
        keys(ui, cx, t);
        match &t.source {
            Source::Synth { preset, values } if !t.is_drums() => synth_values(ui, cx, t, preset, values, col),
            Source::File { .. } => sounds::file_presets(ui, cx, t),
            Source::Slicer { slicer } => crate::slicer_ui::inspect(ui, cx, t, slicer),
            Source::Plugin { plugin } => crate::plugs::panel(ui, cx, &lemonteavideo_sound::plug::key(&t.id, None), plugin),
            Source::Gm { .. } if cx.player.bank().gm_file().is_none() => {
                ui.colored_label(ui.visuals().warn_fg_color, tr!("GM の音色のファイルがありません。環境設定で SoundFont を選んでください"));
            }
            _ => {}
        }
    }
    let mut mono = t.channel.width;
    ui.horizontal(|ui| {
        ui.label(tr!("広がり"));
        let mut p = mono * 100.0;
        let r = ui.add(egui::DragValue::new(&mut p).range(0.0..=200.0).suffix("%").speed(1.0));
        if r.changed() {
            mono = p / 100.0;
            cx.doc.live("width", vec![Op::SetChannel { track: t.id.clone(), change: lemonteavideo_song::edit::ChannelChange { width: Some(mono), ..Default::default() } }]);
        }
        if r.drag_stopped() || r.lost_focus() {
            cx.doc.end_drag();
        }
        let mut inv = t.channel.invert;
        if ui.checkbox(&mut inv, tr!("位相を反転")).on_hover_text(tr!("波形を上下逆にします。2 本のマイクの音が打ち消し合うときに")).changed() {
            cx.doc.apply(Op::SetChannel { track: t.id.clone(), change: lemonteavideo_song::edit::ChannelChange { invert: Some(inv), ..Default::default() } });
        }
    });
    if !t.channel.inserts.is_empty() || t.kind != TrackKind::Notes {
        ui.add_space(4.0);
    }
    for i in &t.channel.inserts {
        if ui.selectable_label(false, RichText::new(crate::mixer::fx_name(&i.fx)).color(if i.on { ui.visuals().text_color() } else { ui.visuals().weak_text_color() })).clicked() {
            cx.view.fx = Some((t.id.clone(), i.id));
        }
    }
    ui.menu_button(tr!("+ エフェクト"), |ui| crate::mixer::add_fx(ui, cx, &t.id, &t.channel));
}

/// 試しに弾く、2 オクターブの鍵盤
fn keys(ui: &mut egui::Ui, cx: &mut Cx, t: &Track) {
    let w = ui.available_width().min(420.0);
    let (r, resp) = ui.allocate_exact_size(vec2(w, 46.0), Sense::click_and_drag());
    let base = if t.is_drums() { 36u8 } else { 48 };
    let white: Vec<u8> = (base..=base + 24).filter(|k| ![1, 3, 6, 8, 10].contains(&(k % 12))).collect();
    let step = r.width() / white.len() as f32;
    let place = |k: u8| -> Rect {
        let i = white.iter().position(|w| *w >= k).unwrap_or(0) as f32;
        if white.contains(&k) { Rect::from_min_size(pos2(r.left() + i * step, r.top()), vec2(step - 1.0, r.height())) } else { Rect::from_min_size(pos2(r.left() + i * step - step * 0.32, r.top()), vec2(step * 0.62, r.height() * 0.6)) }
    };
    let black: Vec<u8> = (base..=base + 24).filter(|k| !white.contains(k)).collect();
    let at = resp.interact_pointer_pos().or(resp.hover_pos());
    let over = at.and_then(|p| black.iter().chain(&white).copied().find(|k| place(*k).contains(p)));
    let ring = cx.view.touch.as_ref().map(|t| t.1);
    let p = ui.painter();
    for k in white.iter().chain(&black) {
        let lit = ring == Some(*k) || cx.view.midi.holds(&t.id, *k);
        let c = if lit { Color32::from_rgb(120, 180, 255) } else if black.contains(k) { Color32::from_gray(if over == Some(*k) { 80 } else { 36 }) } else { Color32::from_gray(if over == Some(*k) { 200 } else { 234 }) };
        p.rect_filled(place(*k), 1.5, c);
    }
    if let Some(k) = over.filter(|_| resp.is_pointer_button_down_on()) {
        cx.press(&t.id, k, 100);
    }
}

fn synth_values(ui: &mut egui::Ui, cx: &mut Cx, t: &Track, preset: &str, values: &BTreeMap<String, f64>, col: Color32) {
    let Some(pre) = synth::preset(preset) else { return };
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr!("つまみ")).weak());
        if !values.is_empty() && ui.small_button(tr!("音色のはじめに戻す")).clicked() {
            cx.doc.apply(Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(Source::Synth { preset: preset.into(), values: Default::default() }), fixed: None, index: None });
        }
    });
    let changed = values_grid(ui, synth::params(preset), col, |p| values.get(p.key).copied().or_else(|| pre.value(p.key)).unwrap_or(p.default));
    if let Some((p, v)) = changed {
        let mut m = values.clone();
        // 音色の値と同じなら、書かない
        if pre.value(p.key) == Some(v) { m.remove(p.key); } else { m.insert(p.key.into(), v); }
        cx.doc.live(&format!("synth-{}-{}", t.id, p.key), vec![Op::SetTrack { id: t.id.clone(), name: None, color: None, source: Some(Source::Synth { preset: preset.into(), values: m }), fixed: None, index: None }]);
    }
}

/// 値の欄を並べる。動かしたものがあれば返す
fn values_grid(ui: &mut egui::Ui, list: &'static [Param], col: Color32, get: impl Fn(&Param) -> f64) -> Option<(&'static Param, f64)> {
    let mut out = None;
    // 幅に入る数ずつ（折り返しは、中に入れ子があると効かない）
    let count = ((ui.available_width() + 2.0) / (parts::PARAM_W + 2.0)).floor().max(1.0) as usize;
    ui.spacing_mut().item_spacing = vec2(2.0, 6.0);
    for row in list.chunks(count) {
        let height = parts::param_height(ui, row);
        ui.horizontal(|ui| {
            for p in row {
                let mut v = get(p);
                ui.push_id(p.key, |ui| {
                    if parts::param(ui, p, &mut v, col, height) {
                        out = Some((p, v));
                    }
                });
            }
        });
    }
    out
}

fn effect(ui: &mut egui::Ui, cx: &mut Cx, track: &str, id: u32, c: &Channel) {
    let Some(k) = c.inserts.iter().position(|i| i.id == id) else { return };
    let x = &c.inserts[k];
    let col = Color32::from_rgb(120, 190, 255);
    let save = |cx: &mut Cx, f: &dyn Fn(&mut lemonteavideo_song::model::Insert), live: Option<&str>| {
        let mut v = c.inserts.clone();
        f(&mut v[k]);
        let op = Op::SetInserts { track: track.into(), inserts: v };
        match live {
            Some(key) => drop(cx.doc.live(&format!("fx-{track}-{id}-{key}"), vec![op])),
            None => drop(cx.doc.apply(op)),
        }
    };
    ui.horizontal(|ui| {
        if icons::button_narrow(ui, Icon::ArrowLeft, false, tr!("戻る")).clicked() {
            cx.view.fx = None;
        }
        let mut on = x.on;
        if ui.checkbox(&mut on, "").on_hover_text(tr!("使う")).changed() {
            save(cx, &|i| i.on = on, None);
        }
        ui.heading(crate::mixer::fx_name(&x.fx));
    });
    let (kind, values) = match &x.fx {
        Fx::Builtin { kind, values } => (kind, values),
        Fx::Plugin(p) => return crate::plugs::panel(ui, cx, &lemonteavideo_sound::plug::key(track, Some(id)), p),
    };
    let Some(info) = fx::kind(kind) else { return };
    ui.add(egui::Label::new(RichText::new(lemonteavideo_i18n::tr(info.hint)).weak()).wrap());
    let get = |p: &Param| values.get(p.key).copied().unwrap_or(p.default);
    if kind == "eq" {
        curve(ui, &info.params.iter().map(get).collect::<Vec<_>>(), cx.player.bank().rate() as f64, col);
    }
    if let Some((_, _, d)) = cx.player.info().reductions.iter().find(|r| r.0 == track && r.1 == id) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("下げている量")).weak());
            let (r, _) = ui.allocate_exact_size(vec2(150.0, 10.0), Sense::hover());
            let pal = Pal::of(ui);
            ui.painter().rect_filled(r, 2.0, pal.gray(22));
            let w = (-*d / 24.0).clamp(0.0, 1.0) as f32 * r.width();
            ui.painter().rect_filled(Rect::from_min_max(pos2(r.right() - w, r.top()), r.max), 2.0, Color32::from_rgb(240, 170, 70));
            ui.label(format!("{d:.1} dB"));
        });
        ui.ctx().request_repaint();
    }
    ui.add_space(6.0);
    if let Some((p, v)) = values_grid(ui, info.params, col, get) {
        save(
            cx,
            &|i| {
                if let Fx::Builtin { values, .. } = &mut i.fx {
                    values.insert(p.key.into(), v);
                }
            },
            Some(p.key),
        );
    }
    ui.add_space(8.0);
    if !values.is_empty() && ui.button(tr!("はじめの値に戻す")).clicked() {
        save(cx, &|i| if let Fx::Builtin { values, .. } = &mut i.fx { values.clear() }, None);
    }
}

/// イコライザーの線
fn curve(ui: &mut egui::Ui, v: &[f64], rate: f64, col: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width().min(420.0), 120.0), Sense::hover());
    let pal = Pal::of(ui);
    let p = ui.painter_at(r);
    p.rect_filled(r, 3.0, pal.gray(22));
    let x = |hz: f64| r.left() + r.width() * ((hz / 20.0).ln() / 1000f64.ln()) as f32;
    let y = |db: f64| r.center().y - r.height() * (db / 40.0) as f32;
    for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0] {
        p.line_segment([pos2(x(hz), r.top()), pos2(x(hz), r.bottom())], Stroke::new(1.0, pal.gray(36)));
        if [100.0, 1000.0, 10000.0].contains(&hz) {
            p.text(pos2(x(hz) + 2.0, r.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, if hz >= 1000.0 { format!("{}k", hz / 1000.0) } else { format!("{hz}") }, egui::FontId::proportional(9.5), pal.text_disabled());
        }
    }
    for db in [-12.0, 0.0, 12.0] {
        p.line_segment([pos2(r.left(), y(db)), pos2(r.right(), y(db))], Stroke::new(1.0, pal.gray(if db == 0.0 { 70 } else { 36 })));
    }
    let f = fx::filters(v, rate);
    let pts: Vec<egui::Pos2> = (0..=160)
        .map(|i| {
            let hz = 20.0 * 1000f64.powf(i as f64 / 160.0);
            pos2(x(hz), y(f.iter().map(|f| f.response(hz.min(rate * 0.49), rate)).sum::<f64>().clamp(-20.0, 20.0)))
        })
        .collect();
    let zero = y(0.0);
    for w in pts.windows(2) {
        p.add(Shape::convex_polygon(vec![w[0], w[1], pos2(w[1].x, zero), pos2(w[0].x, zero)], alpha(col, 40), Stroke::NONE));
    }
    p.add(Shape::line(pts, Stroke::new(2.0, pal.fg(col))));
}

/// 数の欄。動かしている間は `live` で
fn number(ui: &mut egui::Ui, cx: &mut Cx, key: &str, mut v: f64, set: impl for<'a> FnOnce(egui::DragValue<'a>) -> egui::DragValue<'a>, make: impl FnOnce(f64) -> Vec<Op>) {
    // 範囲の外の値は、表示しただけでは直さない
    let r = ui.add(set(egui::DragValue::new(&mut v).update_while_editing(false)).clamp_existing_to_range(false));
    if r.changed() {
        cx.doc.live(key, make(v));
    }
    if r.drag_stopped() || r.lost_focus() {
        cx.doc.end_drag();
    }
}

fn clips(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, v: &[(Arc<Track>, Arc<Clip>)]) {
    let all = |f: &dyn Fn() -> ClipChange| vec![Op::SetClips { clips: v.iter().map(|(_, c)| ClipChange { id: c.id.clone(), ..f() }).collect() }];
    let audio: Vec<&Arc<Clip>> = v.iter().map(|c| &c.1).filter(|c| matches!(c.body, Body::Audio(_))).collect();
    let map = cx.doc.map();
    if let [(_, c)] = v {
        ui.label(RichText::new(tf!("{} から {}", map.label(c.at), map.label(c.end(&map)))).weak());
    }
    if audio.len() != v.len() {
        return;
    }
    let Body::Audio(a) = &audio[0].body else { return };
    crate::takes_ui::row(ui, cx, audio[0], a);
    egui::Grid::new("clip-values").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        ui.label(tr!("音量"));
        ui.horizontal(|ui| {
            number(ui, cx, "clip-gain", a.gain_db, |d| d.speed(0.1).range(-60.0..=48.0).suffix(" dB"), |g| all(&|| ClipChange { gain_db: Some(g), ..Default::default() }));
            if ui.button(tr!("ノーマライズ...")).on_hover_text(tr!("選んだクリップの音量を、いちばん大きい所か、聞こえる大きさでそろえます。音のファイルは変えません")).clicked() {
                crate::level_ui::start(ui.ctx(), cx);
            }
        });
        ui.end_row();
        ui.label(tr!("音程"));
        ui.add_enabled_ui(a.stretch != Stretch::Tape, |ui| number(ui, cx, "clip-pitch", a.pitch, |d| d.speed(0.05).range(-24.0..=24.0).max_decimals(2).suffix(format!(" {}", tr!("半音"))), |p| all(&|| ClipChange { pitch: Some(p), ..Default::default() })));
        ui.end_row();
        ui.label(tr!("速さ"));
        match a.bpm {
            Some(b) => {
                ui.horizontal(|ui| {
                    ui.label(tr!("素材のテンポ"));
                    number(ui, cx, "clip-bpm", b, |d| d.speed(0.1).range(20.0..=999.0).max_decimals(3), |b| all(&|| ClipChange { bpm: Some(Some(b)), ..Default::default() }));
                });
            }
            None => {
                number(ui, cx, "clip-speed", a.speed * 100.0, |d| d.speed(0.2).range(10.0..=1000.0).suffix("%"), |s| all(&|| ClipChange { speed: Some(s / 100.0), ..Default::default() }));
            }
        }
        ui.end_row();
        ui.label(tr!("変え方")).on_hover_text(tr!("長さや音程を変えるときの計算の仕方。素材に合ったものを選ぶと、音の崩れが少なくなります"));
        egui::ComboBox::from_id_salt("clip-stretch").selected_text(a.stretch.label()).show_ui(ui, |ui| {
            for s in Stretch::ALL {
                if ui.selectable_label(a.stretch == s, s.label()).clicked() && a.stretch != s {
                    cx.doc.apply_all(all(&|| ClipChange { stretch: Some(s), ..Default::default() }));
                }
            }
        });
        ui.end_row();
        for (out, label) in [(false, tr!("フェードイン")), (true, tr!("フェードアウト"))] {
            ui.label(label);
            number(ui, cx, if out { "clip-out" } else { "clip-in" }, if out { a.fade_out } else { a.fade_in }, |d| d.speed(0.01).range(0.0..=60.0).max_decimals(3).suffix(format!(" {}", tr!("秒"))), |f| all(&|| if out { ClipChange { fade_out: Some(f), ..Default::default() } } else { ClipChange { fade_in: Some(f), ..Default::default() } }));
            ui.end_row();
        }
    });
    if let [c] = audio[..] {
        crate::ara_ui::clip_row(ui, cx, song, c, a);
        tempo(ui, cx, song, c);
    }
    if let Some(m) = song.media(&a.media) {
        ui.add(egui::Label::new(RichText::new(tf!("{} / {} Hz / {} ch / {:.1} 秒", m.path, m.rate, m.channels, m.secs)).small().weak()).wrap());
    }
}

/// 音声のクリップの、テンポの検出
#[derive(Default)]
pub struct TempoFind {
    clip: String,
    /// 調べ始めたときの、クリップの中身（変わったら、結果は使えない）
    of: Option<lemonteavideo_song::model::AudioClip>,
    rx: Option<std::sync::mpsc::Receiver<Result<Option<Beat>, String>>>,
    got: Option<Result<Option<Beat>, String>>,
}

/// クリップのテンポを、別のスレッドで調べ始める
pub fn find_tempo(ctx: &egui::Context, cx: &mut Cx, c: &Arc<Clip>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let (song, bank, clip, ctx) = (cx.doc.song().clone(), cx.player.bank().clone(), c.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(lemonteavideo_sound::ai::clip_tempo(&song, &bank, &clip, &Default::default()));
        ctx.request_repaint();
    });
    cx.view.tempo = TempoFind { clip: c.id.clone(), of: c.as_audio().cloned(), rx: Some(rx), got: None };
}

fn tempo(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, c: &Arc<Clip>) {
    let f = &mut cx.view.tempo;
    // 端を縮めた・分けた・速さを変えたクリップでは、調べ直す
    let same = |a: &lemonteavideo_song::model::AudioClip, b: &lemonteavideo_song::model::AudioClip| (&a.media, a.stream, a.from, a.reverse) == (&b.media, b.stream, b.from, b.reverse);
    if f.clip != c.id || f.of.as_ref().zip(c.as_audio()).is_some_and(|(a, b)| !same(a, b)) {
        *f = TempoFind { clip: c.id.clone(), ..Default::default() };
    }
    if let Some(r) = f.rx.as_ref().and_then(|r| r.try_recv().ok()) {
        (f.got, f.rx) = (Some(r), None);
    }
    ui.add_space(4.0);
    if f.rx.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(tr!("テンポを調べています...")).weak());
        });
        return;
    }
    let b = match f.got.clone() {
        None => {
            if ui.button(tr!("テンポ (BPM) を調べる")).on_hover_text(tr!("音声から、テンポと小節の頭の位置を見つけます")).clicked() {
                find_tempo(ui.ctx(), cx, c);
            }
            return;
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).color(Pal::of(ui).err()));
            return;
        }
        Some(Ok(None)) => {
            ui.label(RichText::new(tr!("拍を見つけられませんでした")).weak());
            return;
        }
        Some(Ok(Some(b))) => b,
    };
    let mut times = 1.0;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{} BPM", (b.bpm * 100.0).round() / 100.0)).strong().size(15.0));
        ui.label(RichText::new(if b.sure > 0.7 { tr!("確かさ: 高い") } else if b.sure > 0.35 { tr!("確かさ: ふつう") } else { tr!("確かさ: 低い") }).small().weak());
        for (k, t) in [(0.5, "÷ 2"), (2.0, "× 2")] {
            if ui.small_button(t).on_hover_text(tr!("数え方が、半分か倍になっているときに")).clicked() {
                times = k;
            }
        }
    });
    if times != 1.0 {
        cx.view.tempo.got = Some(Ok(Some(Beat { bpm: b.bpm * times, ..b })));
        return;
    }
    // 小節の頭が、曲の小節の線に乗る位置（`beat` は、素材の 1 秒の拍の数）
    let head = (b.bar * b.bpm / 60.0 * TICKS as f64).round() as i64;
    ui.horizontal_wrapped(|ui| {
        if ui.button(tr!("曲のテンポにする")).on_hover_text(tr!("曲全体をこのテンポにして、クリップの小節の頭を、曲の小節の線に合わせます")).clicked() {
            let bar = song.map().meter(0).bar_len();
            let at = (head + bar - 1) / bar * bar - head;
            cx.doc.apply_all(vec![
                Op::SetTempo { tempo: vec![lemonteavideo_song::Tempo { at: 0, bpm: b.bpm, ramp: false }] },
                Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), at: Some(at), bpm: Some(None), speed: Some(1.0), ..Default::default() }] },
            ]);
        }
        if ui.button(tr!("曲のテンポに合わせる")).on_hover_text(tr!("クリップの長さを変えて、曲のテンポにそろえます。曲のテンポを変えると、一緒に伸び縮みします")).clicked() {
            let map = cx.doc.map();
            // いちばん近い小節の線へ
            let want = c.at + head;
            let (x, y) = map.bar_of(want);
            let line = if want - x < y - want { x } else { y };
            let at = if line >= head { line - head } else { y - head };
            cx.doc.apply(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), at: Some(at.max(0)), bpm: Some(Some(b.bpm)), ..Default::default() }] });
        }
    });
}

fn notes(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>) {
    let v = cx.doc.picked_notes();
    let (Some(first), Some((t, c))) = (v.first().cloned(), cx.doc.opened()) else { return };
    section(ui, &if v.len() == 1 { tr!("音符").to_string() } else { tf!("音符 ({} 個)", v.len()) });
    let set = |f: &dyn Fn(&lemonteavideo_song::Note) -> NoteChange| vec![Op::EditNotes { clip: c.id.clone(), add: vec![], set: v.iter().map(|x| NoteChange { id: x.id, ..f(x) }).collect(), remove: vec![] }];
    let flat = song.key_at(c.at + first.at).flats();
    egui::Grid::new("note-values").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
        if v.len() == 1 {
            ui.label(tr!("音の高さ"));
            let (drums, slicer) = (t.is_drums(), t.slicer().cloned());
            // スライスの名前でも選べる。「1」「A2」のような名前を、鍵の番号や音名として読まないように、名前を先に
            // 同じ名前がいくつもあれば、今の鍵（欄に触れただけで、別の鍵に変わらないように）
            let named = slicer.clone().filter(|_| drums).map(|p| (p, first.key));
            number(ui, cx, "note-key", first.key as f64, |d| d.speed(0.1).range(0..=127).custom_formatter(move |v, _| match &slicer {
                Some(p) => crate::slicer_ui::key_name(p, v as u8).filter(|_| drums),
                None => lemonteavideo_song::theory_names::drum(v as u8).filter(|_| drums).map(String::from),
            }.unwrap_or_else(|| theory::shown(v as u8, flat))).custom_parser(move |s| named.as_ref().and_then(|(p, now)| crate::slicer_ui::key_named(p, s, *now)).or_else(|| theory::read_shown(s)).map(|k| k as f64).or_else(|| s.parse().ok())), |k| set(&|_| NoteChange { key: Some(k as u8), ..Default::default() }));
            ui.end_row();
        }
        ui.label(tr!("音の強さ"));
        number(ui, cx, "note-vel", first.vel as f64, |d| d.speed(0.5).range(1..=127).max_decimals(0), |e| {
            let d = e as i32 - first.vel as i32;
            set(&|x| NoteChange { vel: Some((x.vel as i32 + d).clamp(1, 127) as u8), ..Default::default() })
        });
        ui.end_row();
        ui.label(tr!("長さ"));
        number(ui, cx, "note-len", first.len as f64 / TICKS as f64, |d| d.speed(0.02).range(0.01..=1000.0).max_decimals(3).suffix(format!(" {}", tr!("拍"))), |l| set(&|_| NoteChange { len: Some((l * TICKS as f64).round() as i64), ..Default::default() }));
        ui.end_row();
        ui.label(tr!("細かい高さ"));
        number(ui, cx, "note-cents", first.cents as f64, |d| d.speed(0.5).range(-100.0..=100.0).suffix(format!(" {}", tr!("セント"))), |s| set(&|_| NoteChange { cents: Some(s as f32), ..Default::default() }));
        ui.end_row();
        if v.len() == 1 {
            ui.label(tr!("歌詞"));
            if ui.button(first.lyric.as_deref().unwrap_or(tr!("(なし)"))).clicked() {
                cx.view.rename = Some((format!("lyric:{}", c.id), crate::roll::lyric_text(&v)));
            }
            ui.end_row();
        }
    });
}

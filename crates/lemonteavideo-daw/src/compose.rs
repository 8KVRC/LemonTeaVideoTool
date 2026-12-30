//! 作曲の支援の欄: 調に合うコードを押して並べる・よくある進行から選ぶ・伴奏を作る。

use crate::view::Cx;
use eframe::egui::{self, RichText, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::backing::{self, Role, STYLES};
use lemonteavideo_song::harmonize::{self, Pace};
use lemonteavideo_song::model::TrackKind;
use lemonteavideo_song::theory::PROGRESSIONS;
use lemonteavideo_song::{Chord, ChordAt, Op, Song, TICKS, Tick, TimeMap, Tonality};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::sync::Arc;

/// 欄の中の選択
#[derive(Clone, Debug)]
pub struct Compose {
    seventh: bool,
    /// 置く長さ（拍。0 なら 1 小節）
    beats: i64,
    /// 押したら、再生位置に置いて次へ進む
    place: bool,
    /// 進行を並べる長さ（小節）
    bars: i64,
    style: usize,
    roles: [bool; 5],
    seed: u64,
    pace: Pace,
}

impl Default for Compose {
    fn default() -> Self {
        Compose { seventh: false, beats: 0, place: true, bars: 8, style: 0, roles: [true, true, true, false, false], seed: 0, pace: Pace::Bar }
    }
}

/// 調のコードのほかに、変化を付けるときによく使うもの（平行な長調の主音から数えた、根の音と種類）
const SPICE: [(u8, &str); 6] = [(4, "7"), (9, "7"), (2, "7"), (0, "7"), (5, "m"), (10, "")];

fn spice(key: Tonality) -> Vec<Chord> {
    let major = if key.scale.is_minor() { key.tonic + 3 } else { key.tonic };
    SPICE.iter().filter_map(|(d, k)| Some(Chord::parse(&format!("C{k}"))?.transpose(major as i32 + *d as i32))).collect()
}

pub fn show(ui: &mut egui::Ui, cx: &mut Cx) {
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let w = ((ui.available_width() - 40.0) / 3.0).max(200.0);
    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            let h = ui.available_height();
            for (i, draw) in [chords as fn(&mut egui::Ui, &mut Cx, &Song, &TimeMap), progressions, backing].into_iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(w);
                    egui::ScrollArea::vertical().id_salt(i).auto_shrink([false, false]).show(ui, |ui| {
                        ui.add_space(4.0);
                        draw(ui, cx, &song, &map);
                        ui.add_space(8.0);
                    });
                });
            }
        });
    });
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).strong().size(14.0));
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).small().weak());
}

/// 試しに鳴らすトラック: 選んでいる楽器か、いちばん上の、ドラムでない楽器
fn player(cx: &Cx, song: &Song) -> Option<String> {
    let ok = |t: &lemonteavideo_song::Track| t.kind == TrackKind::Notes && !t.is_drums();
    cx.doc.selected().filter(|t| ok(t)).map(|t| t.id.clone()).or_else(|| song.tracks.iter().find(|t| ok(t)).map(|t| t.id.clone()))
}

fn ring(cx: &mut Cx, song: &Song, list: &[(Chord, f64)]) {
    if cx.player.playing() {
        return;
    }
    let Some(t) = player(cx, song) else { return };
    let mut before: Option<Vec<u8>> = None;
    let v = list
        .iter()
        .map(|(c, bars)| {
            let k = c.voicing(60, 4, before.as_deref());
            before = Some(k.clone());
            // 下に、根の音も
            let mut all = vec![36 + c.low()];
            all.extend(k);
            (all, (bars * 0.9) as f32)
        })
        .collect();
    cx.strum(&t, v);
}

fn chords(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap) {
    let now = cx.now().round() as Tick;
    let key = song.key_at(now);
    title(ui, tr!("コードを選ぶ"));
    hint(ui, tf!("{} に合うコード。押すと鳴ります", key.label()));
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut cx.view.compose.seventh, tr!("7 の音を足す")).on_hover_text(tr!("少し大人っぽい響きになります"));
        ui.checkbox(&mut cx.view.compose.place, tr!("押したら並べる")).on_hover_text(tr!("押したコードを再生位置に置いて、次の位置へ進みます"));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("長さ"));
        for (b, t) in [(0, tr!("1 小節")), (2, tr!("2 拍")), (1, tr!("1 拍"))] {
            ui.selectable_value(&mut cx.view.compose.beats, b, t);
        }
    });
    ui.add_space(4.0);
    let mut hit = None;
    let flat = key.flats();
    let pal = Pal::of(ui);
    let mut button = |ui: &mut egui::Ui, c: Chord, big: bool| {
        let mut job = egui::text::LayoutJob::default();
        let f = |size: f32, color| egui::TextFormat { font_id: egui::FontId::proportional(size), color, ..Default::default() };
        // 調の外のコードは、「♭ VII」なら ♭ の名前で
        let roman = key.roman(c);
        job.append(&c.name(flat || roman.starts_with('b')), 0.0, f(if big { 16.0 } else { 13.0 }, pal.text()));
        job.append(&format!("\n{roman}"), 0.0, f(9.5, pal.text_weak()));
        job.halign = egui::Align::Center;
        if ui.add(egui::Button::new(job).min_size(if big { vec2(62.0, 42.0) } else { vec2(50.0, 34.0) })).clicked() {
            hit = Some(c);
        }
    };
    ui.horizontal_wrapped(|ui| {
        for c in key.diatonic(cx.view.compose.seventh) {
            button(ui, c, true);
        }
    });
    hint(ui, tr!("変化を付けるコード"));
    ui.horizontal_wrapped(|ui| {
        for c in spice(key) {
            button(ui, c, false);
        }
    });
    if let Some(c) = hit {
        ring(cx, song, &[(c, 1.0)]);
        if cx.view.compose.place {
            let (a, b) = map.bar_of(now);
            let (at, len) = match cx.view.compose.beats {
                0 => (a, b - a),
                // 拍は、小節の頭から数える（7/8 などのあとでも、ずれないように）
                n => { let at = a + (now - a) / TICKS * TICKS; (at, (n * TICKS).min(b - at)) }
            };
            cx.doc.apply(Op::SetChords { chords: vec![ChordAt { at, len, chord: c }], from: Some(at), to: Some(at + len) });
            if !cx.player.playing() {
                cx.view.cursor = (at + len) as f64;
            }
        }
    }
    ui.add_space(6.0);
    let here = song.chord_at(now).map_or_else(|| tr!("なし").to_string(), |c| c.name(flat));
    ui.horizontal_wrapped(|ui| {
        ui.label(tf!("ここのコード: {}", here));
        if ui.add_enabled(song.chord_at(now).is_some(), egui::Button::new(tr!("消す")).small()).clicked()
            && let Some(c) = song.chords.iter().find(|c| c.at <= now && now < c.at + c.len)
        {
            cx.doc.apply(Op::SetChords { chords: vec![], from: Some(c.at), to: Some(c.at + c.len) });
        }
    });
    from_melody(ui, cx, song, map);
    from_audio(ui, cx, &cx.doc.song().clone());
}

/// 聞き取ったコードを受け取る（毎フレーム。下の画面を切り替えていても）
pub fn poll(cx: &mut Cx) {
    let Some(r) = cx.view.hearing.as_ref().and_then(|h| h.rx.try_recv().ok()) else { return };
    let Some(h) = cx.view.hearing.take() else { return };
    let song = cx.doc.song().clone();
    if (&h.song.tempo, &h.song.meter) != (&song.tempo, &song.meter) || h.clip.as_ref().is_some_and(|c| song.clip(&c.id) != Some(c)) {
        return cx.complain(tr!("聞き取っている間に、テンポ・拍子かクリップが変わったので、コードは並べませんでした。もう一度聞き取ってください"));
    }
    match r {
        Ok(Some((ops, h))) => {
            if cx.doc.apply_all(ops).is_some() {
                cx.say(tf!("コードを {} 個聞き取りました (確かさ {:.0}%)", h.chords.len(), h.sure * 100.0));
            }
        }
        Ok(None) => cx.complain(tr!("コードを聞き取れませんでした")),
        Err(e) => cx.complain(e),
    }
}

/// 音声から、鳴っているコードを聞き取る
fn from_audio(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>) {
    ui.add_space(8.0);
    title(ui, tr!("音声から聞き取る"));
    let clip = cx.doc.clips.first().and_then(|id| song.clip(id)).filter(|c| c.as_audio().is_some_and(|a| a.voice.is_none())).cloned();
    hint(ui, match &clip {
        Some(c) => tf!("選んだクリップ「{}」で鳴っているコードを聞き取って、並べます", c.name),
        None => tr!("曲全体を鳴らして、コードを聞き取ります。伴奏のクリップを選ぶと、その音だけを聞きます").into(),
    });
    if cx.view.hearing.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(tr!("聞き取っています...")).weak());
        });
        return;
    }
    if ui.button(tr!("コードを聞き取る")).on_hover_text(tr!("途中の転調も見つけます。先に、曲のテンポと小節の頭を、音声に合わせておいてください (クリップの「テンポ (BPM) を調べる」)")).clicked() {
        let (tx, rx) = std::sync::mpsc::channel();
        cx.view.hearing = Some(crate::view::Listening { rx, song: song.clone(), clip: clip.clone() });
        let (song, bank, ctx) = (song.clone(), cx.player.bank().clone(), ui.ctx().clone());
        std::thread::spawn(move || {
            let _ = tx.send(lemonteavideo_sound::listen::ops(&song, &bank, clip.as_deref(), &Default::default()));
            ctx.request_repaint();
        });
    }
}

/// メロディーに合うコードを、自動で付ける
fn from_melody(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap) {
    ui.add_space(8.0);
    title(ui, tr!("メロディーから付ける"));
    hint(ui, tr!("選んだトラックのメロディー (音符か、1 音ずつに分けた歌) に合うコードを、自動で並べます"));
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("1 小節に"));
        for (p, t) in [(Pace::Bar, tr!("1 つ")), (Pace::Half, tr!("2 つ"))] {
            ui.selectable_value(&mut cx.view.compose.pace, p, t);
        }
        let track = cx.doc.selected().filter(|t| !t.is_drums() && t.kind != TrackKind::Bus).map(|t| (t.id.clone(), t.name.clone()));
        let Some((id, name)) = track else {
            ui.add_enabled(false, egui::Button::new(tr!("コードを付ける"))).on_disabled_hover_text(tr!("メロディーのトラックを選んでください"));
            return;
        };
        if ui.button(tr!("コードを付ける")).on_hover_text(tf!("「{}」のメロディーを使います", name)).clicked() {
            let range = cx.view.cycle.filter(|_| cx.view.cycle_on).map(|(a, b)| (map.bar_of(a).0, b));
            match harmonize::ops(song, &id, range, cx.view.compose.pace, cx.view.compose.seventh) {
                Ok(ops) => drop(cx.doc.apply_all(ops)),
                Err(e) => cx.complain(e),
            }
        }
    });
}

fn progressions(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap) {
    let now = cx.now().round() as Tick;
    let key = song.key_at(now);
    title(ui, tr!("よくある進行から"));
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("並べる長さ"));
        for n in [4, 8, 16] {
            ui.selectable_value(&mut cx.view.compose.bars, n, tf!("{} 小節", n));
        }
    });
    let bar = map.bar_beat(now).0;
    hint(ui, tf!("{} 小節目から並べます", bar + 1));
    ui.add_space(2.0);
    for p in &PROGRESSIONS {
        let list = p.chords(key);
        ui.horizontal(|ui| {
            if icons::button(ui, Icon::Play, false, tr!("聞く")).clicked() {
                ring(cx, song, &list);
            }
            let names: Vec<String> = list.iter().take(8).map(|c| c.0.name(key.flats())).collect();
            let more = if list.len() > 8 { " …" } else { "" };
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(lemonteavideo_i18n::tr(p.label)).on_hover_text(lemonteavideo_i18n::tr(p.hint));
                ui.label(RichText::new(format!("{}{more}", names.join(" "))).small().weak());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr!("並べる")).on_hover_text(lemonteavideo_i18n::tr(p.hint)).clicked() {
                    let (a, b) = (map.bar_start(bar), map.bar_start(bar + cx.view.compose.bars));
                    cx.doc.apply(Op::SetChords { chords: backing::lay_chords(song, &list, a, b), from: Some(a), to: Some(b) });
                    if !cx.player.playing() {
                        cx.view.cursor = b as f64;
                    }
                }
            });
        });
        ui.separator();
    }
}

fn backing(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, map: &TimeMap) {
    title(ui, tr!("伴奏を作る"));
    hint(ui, tr!("並べたコードと場面 (イントロ・サビなど) に合わせて、楽器のトラックを作ります。できるのは普通の音符なので、あとから直せます"));
    ui.add_space(4.0);
    let s = &STYLES[cx.view.compose.style.min(STYLES.len() - 1)];
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("曲の感じ"));
        egui::ComboBox::from_id_salt("style").width(150.0).height(320.0).selected_text(lemonteavideo_i18n::tr(s.label)).show_ui(ui, |ui| {
            for (i, s) in STYLES.iter().enumerate() {
                ui.selectable_value(&mut cx.view.compose.style, i, lemonteavideo_i18n::tr(s.label)).on_hover_text(lemonteavideo_i18n::tr(s.hint));
            }
        });
    });
    hint(ui, lemonteavideo_i18n::tr(s.hint));
    let bpm = map.bpm(0.0);
    if !(s.bpm.0 as f64..=s.bpm.1 as f64).contains(&bpm) {
        hint(ui, tf!("この感じに合うテンポは {}〜{} です", s.bpm.0, s.bpm.1));
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (r, on) in Role::ALL.iter().zip(&mut cx.view.compose.roles) {
            ui.checkbox(on, r.label());
        }
    });
    let range = cx.view.cycle.filter(|_| cx.view.cycle_on).or_else(|| {
        let end = song.chords.last().map(|c| c.at + c.len)?;
        Some((0, map.bar_of((end - 1).max(0)).1))
    });
    hint(
        ui,
        match range {
            Some((a, b)) => tf!("範囲: {} 小節目から {} 小節目まで{}", map.bar_beat(a).0 + 1, map.bar_beat((b - 1).max(a)).0 + 1, if cx.view.cycle_on { tr!(" (くり返しの範囲)") } else { "" }),
            None => tr!("先に、コードを並べてください").into(),
        },
    );
    ui.add_space(4.0);
    let roles: Vec<Role> = Role::ALL.iter().zip(cx.view.compose.roles).filter(|r| r.1).map(|r| *r.0).collect();
    ui.horizontal_wrapped(|ui| {
        let ok = range.is_some() && !roles.is_empty();
        let make = ui.add_enabled(ok, primary_button(ui, tr!("伴奏を作る")).min_size(vec2(120.0, 30.0))).clicked();
        let again = ui.add_enabled(ok, egui::Button::new(tr!("少し違う感じで作り直す"))).on_hover_text(tr!("前に作った伴奏の、音符だけを入れ替えます。音色と音量は、そのまま残ります")).clicked();
        if again {
            cx.view.compose.seed += 1;
        }
        if (make || again)
            && let Some((a, b)) = range
        {
            let seed = cx.view.compose.seed;
            // 手で直したクリップのあるパートは、そこだけ作り直さない
            let kept: Vec<&str> = backing::kept(song, &roles, a, b).into_iter().map(Role::label).collect();
            let done = cx.doc.apply_all(backing::ops(song, s, &roles, a, b, seed)).is_some();
            if !kept.is_empty() {
                cx.say(tf!("直してあるクリップは、そのまま残しました: {}。それも作り直すなら、クリップを消してから、もう一度押してください", kept.join(tr!("、"))));
            } else if done {
                cx.say(tf!("「{}」の伴奏を作りました", lemonteavideo_i18n::tr(s.label)));
            }
        }
    });
}

/// トランスポーズ（キー変更）の窓
#[derive(Clone, Debug)]
pub struct Transpose {
    pub open: bool,
    keys: i32,
    audio: bool,
    /// 選んでいるトラックだけ
    one: bool,
}

impl Default for Transpose {
    fn default() -> Self {
        Transpose { open: false, keys: 1, audio: true, one: false }
    }
}

pub fn transpose(ctx: &egui::Context, cx: &mut Cx) {
    let mut t = cx.view.transpose.clone();
    if !t.open {
        return;
    }
    let song = cx.doc.song().clone();
    let mut done = false;
    let mut open = true;
    egui::Window::new(tr!("トランスポーズ (キー変更)")).open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
        ui.set_width(330.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new("-").size(16.0)).clicked() {
                t.keys -= 1;
            }
            ui.add(egui::DragValue::new(&mut t.keys).range(-24..=24).speed(0.05).custom_formatter(|v, _| format!("{v:+.0}")).suffix(tr!(" 半音")));
            if ui.button(RichText::new("+").size(16.0)).clicked() {
                t.keys += 1;
            }
            t.keys = t.keys.clamp(-24, 24);
            let k = song.key_at(0);
            if !t.one {
                ui.label(RichText::new(format!("{} → {}", k.label(), lemonteavideo_song::transpose::moved(k, t.keys).label())).strong());
            }
        });
        ui.add_space(4.0);
        ui.radio_value(&mut t.one, false, tr!("曲全体 (音符・コード・調)"));
        let name = cx.doc.selected().map(|t| t.name.clone()).unwrap_or_default();
        ui.add_enabled_ui(!name.is_empty(), |ui| ui.radio_value(&mut t.one, true, tf!("選んだトラックだけ ({})", name)));
        ui.checkbox(&mut t.audio, tr!("音声のクリップの高さも変える (歌など)"));
        hint(ui, tr!("ドラムは変えません。Ctrl+Z で戻せます"));
        ui.add_space(6.0);
        ui.add_enabled_ui(t.keys != 0, |ui| done = ui.add_sized(vec2(100.0, 28.0), primary_button(ui, tr!("変える"))).clicked());
    });
    if done {
        let ids: Option<Vec<String>> = t.one.then(|| cx.doc.selected().map(|x| vec![x.id.clone()]).unwrap_or_default());
        match lemonteavideo_song::transpose::ops(&song, t.keys, ids.as_deref(), t.audio) {
            Ok(ops) => {
                let stays = if t.audio { lemonteavideo_song::transpose::stays(&song, ids.as_deref()) } else { 0 };
                if cx.doc.apply_all(ops).is_some() {
                    let text = tf!("{} 半音動かしました", format!("{:+}", t.keys));
                    if stays > 0 {
                        cx.complain(format!("{text} / {}", tf!("伸縮の方法が「テープ」の音声 {} 個は、動かしていません", stays)));
                    } else {
                        cx.say(text);
                    }
                }
            }
            Err(e) => cx.complain(e),
        }
    }
    t.open = open && !done;
    cx.view.transpose = t;
}

//! 音単位の編集の画面: 歌のクリップを開くと、1 音ずつが、鳴る高さに並ぶ。
//!
//! - 縦のドラッグで高さ（半音ごと。Alt で自由に）、横のドラッグで始まり、右の端で長さ
//! - ドラッグの間は絵だけを動かし、離したときに曲を変える（音の作り直しは 1 回）

use crate::parts::{self, alpha, mix, track_color};
use crate::roll::{self, Place, RULER};
use crate::view::{Cx, RollDrag, grid};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Rect, RichText, Sense, Shape, Stroke, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::edit::VoiceChange;
use lemonteavideo_song::model::{AudioClip, Clip, Voice, VoiceNote};
use lemonteavideo_song::sing::{Part, Tune, clashes, harmony_clip, notes_clip, part_of, tuned};
use lemonteavideo_song::{Op, Song, TICKS, Track, TimeMap, theory};
use lemonteavideo_sound::sing::{STEP, Study};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const BAR: f32 = 32.0;
const EDGE: f32 = 6.0;

/// 伴奏の音を調べて、裏で作ったもの
pub enum Made {
    /// ハモリのクリップと、伴奏とぶつかりそうな音
    Harmony { clip: Clip, doubt: Vec<u32>, part: Part, from: String, of: Box<Clip> },
    /// クリップの中の、伴奏とぶつかりそうな音
    Clash { clip: String, doubt: Vec<(u32, f64)> },
}

/// 伴奏とぶつかりそうな音の目印: クリップと、音の番号・そのときの高さ（高さを変えたら消える）
#[derive(Default)]
pub struct Doubt {
    pub job: Option<Receiver<Result<Made, String>>>,
    marks: std::collections::HashMap<String, Vec<(u32, f64)>>,
}

impl Doubt {
    fn of<'a>(&'a self, clip: &str, voice: &'a Voice) -> impl Iterator<Item = u32> + 'a {
        let m = self.marks.get(clip);
        voice.notes.iter().filter(move |n| !n.mute && m.is_some_and(|m| m.iter().any(|(i, p)| *i == n.id && (n.pitch - p).abs() < 0.3))).map(|n| n.id)
    }
}

/// 変えている途中の値
fn moved(n: &VoiceNote, d: &RollDrag) -> VoiceNote {
    let mut n = n.clone();
    match d {
        RollDrag::Voice { ids, keys, secs, .. } if ids.contains(&n.id) => {
            n.pitch += keys;
            n.shift += secs;
        }
        RollDrag::VoiceEnd { id, scale } if *id == n.id => n.scale = *scale,
        _ => {}
    }
    n
}

pub fn show(ui: &mut egui::Ui, cx: &mut Cx) {
    let Some((track, clip)) = cx.doc.opened() else { return };
    let Some(a) = clip.as_audio().cloned() else { return };
    let song = cx.doc.song().clone();
    let map = cx.doc.map();
    let asked = cx.view.sing_ask.as_deref() == Some(clip.id.as_str());
    crate::ara_ui::banner(ui, cx, &song, &clip, &a);
    let study = if a.voice.is_some() || asked { cx.player.bank().view(&song).study(&clip) } else { None };
    // 調べ終わったら、1 音ずつに分けて曲に入れる
    if asked
        && let Some(r) = &study
    {
        cx.view.sing_ask = None;
        match r {
            Ok(s) => {
                let mut v = a.voice.as_deref().cloned().unwrap_or_default();
                let before = v.notes.len();
                v.merge(Voice { notes: s.split(), ..Default::default() }.within(a.from, a.from + a.secs).notes);
                if v.notes.is_empty() {
                    cx.say(tr!("歌の音が見つかりませんでした。和音や打楽器ではなく、1 つずつ鳴る音の素材を選んでください"));
                } else if v.notes.len() != before {
                    cx.doc.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(v) });
                    cx.view.roll_fit = None;
                }
            }
            Err(e) => cx.say(e),
        }
        return;
    }
    let Some(voice) = a.voice.clone() else { return start(ui, cx, &clip, asked) };
    let study = study.and_then(|r| r.ok());
    toolbar(ui, cx, &song, &track, &clip, &voice, study.as_deref());
    let all = ui.available_rect_before_wrap();
    ui.allocate_rect(all, Sense::hover());
    let full = crate::bars::inside(all);
    if full.height() < 60.0 {
        return;
    }
    let ruler = Rect::from_min_max(pos2(full.left() + 58.0, full.top()), pos2(full.right(), full.top() + RULER));
    let g = Rect::from_min_max(pos2(ruler.left(), ruler.bottom()), full.max);
    let keys = Rect::from_min_max(pos2(full.left(), g.top()), pos2(g.left(), g.bottom()));
    if cx.view.roll_fit.as_ref() != Some(&clip.id) {
        cx.view.roll_fit = Some(clip.id.clone());
        cx.view.roll.fit(clip.at as f64, clip.end(&map) as f64, g.width());
        cx.view.roll.px = cx.view.roll.px.clamp(24.0, 260.0);
        let (lo, hi) = voice.notes.iter().fold((127.0f64, 0.0f64), |x, n| (x.0.min(n.pitch), x.1.max(n.pitch)));
        let mid = if hi > lo { (lo + hi) / 2.0 } else { hi.max(60.0) } + a.pitch;
        cx.view.key_h = (g.height() / (hi - lo + 8.0).max(12.0) as f32).clamp(12.0, 26.0);
        cx.view.roll_top = mid as f32 + g.height() / cx.view.key_h / 2.0 + 0.5;
    }
    roll::wheel(ui, cx, full, g);
    let shown = g.height() / cx.view.key_h;
    (cx.view.roll_wide, cx.view.roll_rows) = (g.width(), shown);
    cx.view.roll_top = cx.view.roll_top.clamp(shown.min(128.0), 128.0);
    let now = cx.now();
    if cx.view.follow && cx.player.playing() && matches!(cx.view.roll_drag, RollDrag::None) {
        let x = cx.view.roll.x(now);
        if !(0.0..g.width() * 0.96).contains(&x) && (clip.at as f64..clip.end(&map) as f64).contains(&now) {
            cx.view.roll.left = now - g.width() as f64 * 0.04 * cx.view.roll.per();
        }
    }
    let p = Place { grid: g, keys, lane: Rect::NOTHING, span: cx.view.roll, top: cx.view.roll_top, h: cx.view.key_h, rows: vec![], cell: 1 };
    let lines = grid(&map, &p.span, g.width());
    roll::back(ui, &song, &p, &clip, &map, &lines, false);
    roll::ghosts(ui, &song, &p, &clip, &map, false);
    let index = song.track_index(&track.id).unwrap_or(0);
    let col = parts::parse_color(&clip.color).unwrap_or(track_color(&track, index));
    let place = Notes { p: &p, map: &map, at: clip.at, a: &a };
    notes(ui, cx, &place, &voice, study.as_deref(), col);
    roll::top(ui, cx, &map, ruler, &p, &clip, &lines);
    roll::key_side(ui, cx, &song, &p, &track, false);
    input(ui, cx, &song, &place, &clip, &voice, study.as_deref());
    let (across, down) = crate::bars::strips(ui, all, g.left(), g.top());
    if crate::bars::time(ui, "voice-hbar", across, &mut cx.view.roll, clip.end(&map).max(song.end(&map)) as f64) {
        cx.view.roll.fit(clip.at as f64, clip.end(&map) as f64, g.width());
    }
    crate::bars::keys(ui, "voice-vbar", down, &mut cx.view, roll::KEY_H, 18.0);
    let x = p.x(now);
    if g.x_range().contains(x) {
        ui.painter_at(full).line_segment([pos2(x, ruler.top()), pos2(x, full.bottom())], Stroke::new(1.5, Color32::from_rgb(255, 90, 80)));
    }
}

/// まだ調べていないクリップ
fn start(ui: &mut egui::Ui, cx: &mut Cx, clip: &Clip, asked: bool) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() / 2.0 - 60.0).max(8.0));
        ui.label(tr!("歌や、1 つずつ鳴る楽器の音を、1 音ずつ直せます"));
        ui.label(RichText::new(tr!("高さ・タイミング・長さ・ビブラート・声の太さ・音量を変えられます。もとの素材は書き換えません")).weak());
        ui.add_space(10.0);
        if asked {
            ui.spinner();
            ui.label(RichText::new(tr!("音の高さを調べています...")).weak());
        } else if ui.add(primary_button(ui, tr!("1 音ずつに分ける")).min_size(vec2(180.0, 34.0))).clicked() {
            cx.view.sing_ask = Some(clip.id.clone());
        }
    });
}

/// 音の置き場所
struct Notes<'a> {
    p: &'a Place,
    map: &'a TimeMap,
    at: i64,
    a: &'a AudioClip,
}

impl Notes<'_> {
    /// 変えたあとの、素材の秒 → 横の位置
    fn x(&self, secs: f64) -> f32 {
        self.p.x(self.a.tick_of(self.at, self.map, secs))
    }

    fn secs(&self, x: f32) -> f64 {
        self.a.secs_of(self.at, self.map, self.p.t(x))
    }

    /// 高さ（小数。整数が鍵の真ん中）→ 縦の位置
    fn y(&self, pitch: f64) -> f32 {
        self.p.grid.top() + (self.p.top - (pitch + self.a.pitch) as f32 - 0.5) * self.p.h
    }

    fn rect(&self, n: &VoiceNote) -> Rect {
        let (a, b) = (self.x(n.start()), self.x(n.end()));
        let y = self.y(n.pitch);
        Rect::from_min_max(pos2(a.min(b), y - self.p.h * 0.5), pos2(a.max(b).max(a.min(b) + 3.0), y + self.p.h * 0.5))
    }

    /// ポインターの下の音と、右の端か
    fn hit(&self, voice: &Voice, q: egui::Pos2) -> Option<(usize, bool)> {
        voice.notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = self.rect(n);
            let e = EDGE.min(r.width() / 3.0);
            r.expand2(vec2(1.0, 3.0)).contains(q).then_some((i, q.x > r.right() - e))
        })
    }
}

fn notes(ui: &egui::Ui, cx: &Cx, v: &Notes, voice: &Voice, study: Option<&Study>, col: Color32) {
    let pal = Pal::of(ui);
    let q = ui.painter_at(v.p.grid);
    let doubt: Vec<u32> = cx.doc.open.as_ref().map_or(vec![], |c| cx.view.doubt.of(c, voice).collect());
    let top = study.map_or(0.0, |s| s.curve.loud.iter().copied().fold(-120.0, f32::max));
    for n in &voice.notes {
        let on = cx.doc.notes.contains(&n.id);
        let m = moved(n, &cx.view.roll_drag);
        let r = v.rect(&m);
        if !r.intersects(v.p.grid) {
            continue;
        }
        let c = if m.mute { alpha(col, 60) } else { col };
        let mid = r.center().y;
        if on {
            q.rect_filled(r.expand2(vec2(0.0, 2.0)), 3.0, pal.accent_fill(46));
        }
        if let Some(s) = study {
            // 音の大きさを、太さで
            let (mut upper, mut lower) = (Vec::new(), Vec::new());
            let steps = ((r.width() / 2.0) as usize).clamp(3, 600);
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                let at = n.from + (n.to - n.from) * t;
                let loud = s.curve.loud.get((at / STEP) as usize).copied().unwrap_or(-120.0);
                let w = (((loud - top + 36.0) / 36.0).clamp(0.0, 1.0).powf(1.2) * 0.46 * v.p.h).max(0.6);
                let x = v.x(m.start() + (m.end() - m.start()) * t);
                upper.push(pos2(x, mid - w));
                lower.push(pos2(x, mid + w));
            }
            let mut mesh = egui::Mesh::default();
            let f = if on { mix(c, Color32::WHITE, if pal.dark { 0.25 } else { 0.0 }) } else { c };
            for (a, b) in upper.iter().zip(&lower) {
                mesh.colored_vertex(*a, f);
                mesh.colored_vertex(*b, f);
            }
            for i in 0..upper.len() as u32 - 1 {
                mesh.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
                mesh.add_triangle(i * 2 + 1, i * 2 + 3, i * 2 + 2);
            }
            q.add(Shape::mesh(mesh));
            // 高さの線（変えたあと）
            let mut line = Vec::new();
            let ink = pal.pick(Color32::from_gray(245), Color32::from_gray(25));
            for i in 0..=steps {
                let t = i as f64 / steps as f64;
                match s.sounding(&m, n.from + (n.to - n.from) * t) {
                    Some(y) => line.push(pos2(v.x(m.start() + (m.end() - m.start()) * t), v.y(y))),
                    None if line.len() > 1 => {
                        q.add(Shape::line(std::mem::take(&mut line), Stroke::new(1.3, ink)));
                    }
                    None => line.clear(),
                }
            }
            if line.len() > 1 {
                q.add(Shape::line(line, Stroke::new(1.3, ink)));
            }
        } else {
            q.rect_filled(r.shrink2(vec2(0.0, r.height() * 0.2)), 3.0, c);
        }
        if doubt.contains(&n.id) {
            // 伴奏とぶつかりそうな音
            let c = pal.pick(Color32::from_rgb(255, 176, 64), Color32::from_rgb(206, 100, 0));
            q.rect_stroke(r.expand2(vec2(1.0, 1.0)), 3.0, Stroke::new(1.5, c), egui::StrokeKind::Outside);
        }
        // もとの高さ
        if (m.pitch - n.found).abs() > 0.02 {
            let y = v.y(n.found);
            q.add(Shape::dashed_line(&[pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.0, pal.veil(90)), 3.0, 3.0));
        }
        if on && r.width() > 26.0 {
            let p = m.pitch + v.a.pitch;
            let k = p.round();
            let cents = ((p - k) * 100.0).round();
            let t = format!("{}{}", theory::shown(k.clamp(0.0, 127.0) as u8, false), if cents == 0.0 { String::new() } else { format!(" {cents:+}") });
            q.text(pos2(r.left() + 2.0, r.top() - 1.0), Align2::LEFT_BOTTOM, t, FontId::proportional(10.5), pal.text());
        }
    }
}

/// 歌の音 `n` を、その声のまま、高さ `pitch`（鳴る高さ）で鳴らす。`secs` がなければ、離すまで
fn ring(cx: &mut Cx, song: &Song, clip: &Clip, n: &VoiceNote, pitch: f64, secs: Option<f32>) {
    if !cx.view.voice_sound {
        return;
    }
    let same = cx.view.ringing.as_ref().filter(|r| r.0 == clip.id && r.1 == n.id).map(|r| r.2.clone());
    let Some(h) = same.or_else(|| cx.player.bank().view(song).hold(clip, n).map(Arc::new)) else { return };
    cx.player.hold(Some((h.clone(), pitch)));
    cx.view.ringing = Some((clip.id.clone(), n.id, h, secs.map(|s| Instant::now() + Duration::from_secs_f32(s))));
}

/// 鳴らしている歌の音を止める
pub fn hush(cx: &mut Cx) {
    if cx.view.ringing.take().is_some() {
        cx.player.hold(None);
    }
}

/// 選んでいる音（なければ全部）
fn targets<'a>(cx: &Cx, voice: &'a Voice) -> Vec<&'a VoiceNote> {
    voice.notes.iter().filter(|n| cx.doc.notes.is_empty() || cx.doc.notes.contains(&n.id)).collect()
}

fn change(cx: &mut Cx, clip: &Clip, set: Vec<VoiceChange>) {
    if !set.is_empty() {
        cx.doc.apply(Op::EditVoice { clip: clip.id.clone(), set });
    }
}

/// 高さをそろえる（`strength` は、そろえる強さ）
fn tune(cx: &mut Cx, song: &Song, clip: &Clip, voice: &Voice, to: Tune, strength: f64) {
    let picked: Vec<u32> = targets(cx, voice).iter().map(|n| n.id).collect();
    let set = tuned(song, clip, voice, &|id| picked.contains(&id), to, strength).into_iter().map(|(id, p)| VoiceChange { id, pitch: Some(p), ..Default::default() }).collect();
    change(cx, clip, set);
}

fn reset(cx: &mut Cx, clip: &Clip, voice: &Voice) {
    let ids: Vec<u32> = targets(cx, voice).iter().map(|n| n.id).collect();
    let mut v = voice.clone();
    v.notes.iter_mut().filter(|n| ids.contains(&n.id)).for_each(|n| n.reset());
    cx.doc.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(v) });
}

fn join(cx: &mut Cx, clip: &Clip, voice: &Voice) {
    let ids: Vec<u32> = cx.doc.notes.iter().copied().collect();
    let mut v = voice.clone();
    if let Some(id) = v.join(&ids) {
        cx.doc.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(v) });
        cx.doc.notes = [id].into();
    }
}

fn split(cx: &mut Cx, clip: &Clip, voice: &Voice, id: u32, at: f64, study: Option<&Study>) {
    let mut v = voice.clone();
    let found = v.notes.iter().find(|n| n.id == id).and_then(|n| study.and_then(|s| Some((s.middle(n.from, at)?, s.middle(at, n.to)?))));
    if let Some(new) = v.split(id, at, found) {
        cx.doc.apply(Op::SetVoice { clip: clip.id.clone(), voice: Some(v) });
        cx.doc.notes = [new].into();
    }
}

/// 伴奏の音を調べて、ハモリを作り始める（できたら `poll` で、もとのトラックの下に入る）。音を選んでいれば、その範囲だけ
pub fn harmony(ctx: &egui::Context, cx: &mut Cx, song: &Arc<Song>, track: &Track, clip: &Clip, voice: &Voice, part: Part) {
    let Some(a) = clip.as_audio() else { return };
    let map = song.map();
    let picked: Vec<&VoiceNote> = voice.notes.iter().filter(|n| cx.doc.notes.contains(&n.id)).collect();
    let tick = |s: f64| a.tick_of(clip.at, &map, s) as i64;
    let range = picked.iter().map(|n| tick(n.start())).min().zip(picked.iter().map(|n| tick(n.end())).max());
    let (clip, voice, from, of) = (clip.clone(), voice.clone(), track.id.clone(), clip.clone());
    job(ctx, cx, song, clip.at, clip.end(&map), move |song, hear| {
        let (whole, doubt) = harmony_clip(song, &clip, &voice, part, hear).ok_or_else(|| tr!("ハモリを作れません").to_string())?;
        let clip = match range {
            Some((a, b)) => part_of(&whole, &song.map(), a, b).ok_or_else(|| tr!("ハモリを作れません").to_string())?,
            None => whole,
        };
        Ok(Made::Harmony { clip, doubt, part, from, of: Box::new(of) })
    });
}

/// 伴奏とぶつかりそうな音を探し始める
fn find_clash(ctx: &egui::Context, cx: &mut Cx, song: &Arc<Song>, clip: &Clip, voice: &Voice) {
    let (clip, voice) = (clip.clone(), voice.clone());
    job(ctx, cx, song, clip.at, clip.end(&song.map()), move |song, hear| {
        let ids = clashes(song, &clip, &voice, hear);
        Ok(Made::Clash { clip: clip.id.clone(), doubt: voice.notes.iter().filter(|n| ids.contains(&n.id)).map(|n| (n.id, n.pitch)).collect() })
    });
}

fn job(ctx: &egui::Context, cx: &mut Cx, song: &Arc<Song>, from: i64, to: i64, f: impl FnOnce(&Song, Option<lemonteavideo_song::sing::Hear>) -> Result<Made, String> + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    let (song, bank, ctx) = (song.clone(), cx.player.bank().clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = lemonteavideo_sound::listen::backing(&song, &bank, (from, to), &Default::default()).and_then(|t| match t {
            Some(t) => f(&song, Some(&|a, b| t.at(a, b))),
            None => f(&song, None),
        });
        let _ = tx.send(r);
        ctx.request_repaint();
    });
    cx.view.doubt.job = Some(rx);
}

/// 裏で作ったものを受け取り、鳴らしている音を止める（毎フレーム）
pub fn poll(ctx: &egui::Context, cx: &mut Cx) {
    if let Some((.., until)) = &cx.view.ringing {
        let over = match until {
            Some(t) => *t <= Instant::now(),
            None => !ctx.input(|i| i.pointer.any_down()),
        };
        if over { hush(cx) } else { ctx.request_repaint_after(Duration::from_millis(30)) }
    }
    let Some(r) = cx.view.doubt.job.as_ref().and_then(|r| r.try_recv().ok()) else { return };
    cx.view.doubt.job = None;
    match r {
        Ok(Made::Clash { clip, doubt }) => {
            if doubt.is_empty() {
                cx.say(tr!("伴奏とぶつかりそうな音は、ありませんでした"));
            }
            cx.view.doubt.marks.insert(clip, doubt);
        }
        Ok(Made::Harmony { clip, doubt, part, from, of }) => {
            let song = cx.doc.song().clone();
            if song.clip(&of.id).is_none_or(|c| (c.at, &c.body) != (of.at, &of.body)) {
                return cx.complain(tr!("作っている間に、もとの歌が変わったので、ハモリは入れませんでした。もう一度作ってください"));
            }
            let Some(track) = song.track(&from) else { return };
            let map = song.map();
            let name = format!("{} {}", track.name, part.label());
            let marks: Vec<(u32, f64)> = clip.as_audio().and_then(|a| a.voice.as_ref()).map_or(vec![], |v| v.notes.iter().filter(|n| doubt.contains(&n.id)).map(|n| (n.id, n.pitch)).collect());
            // 同じハモリのトラックがあって、重ならなければ、そこに足す
            let (at, end) = (clip.at, clip.end(&map));
            let room = song.tracks.iter().find(|t| t.name == name && t.kind == track.kind && t.clips.iter().all(|c| c.end(&map) <= at || c.at >= end));
            let op = match room {
                Some(t) => Op::AddClips { track: t.id.clone(), clips: vec![clip] },
                None => {
                    let mut t = Track { name: cx.doc.fresh_name(&name), kind: track.kind, clips: vec![Arc::new(clip)], channel: track.channel.clone(), ..Default::default() };
                    // もとの歌より小さく、少し横に
                    t.channel.gain_db -= 12.0;
                    t.channel.pan = if song.tracks.len() % 2 == 0 { 35.0 } else { -35.0 };
                    Op::AddTrack { track: t, index: song.track_index(&from).map(|i| i + 1) }
                }
            };
            let Some(made) = cx.doc.apply(op) else { return };
            cx.say(if marks.is_empty() { tf!("ハモリを作りました: {}", part.label()) } else { tf!("ハモリを作りました: {}。伴奏とぶつかりそうな音が {} 個あります (クリップを開くと、目印が付いています)", part.label(), marks.len()) });
            if let Some(id) = made.created.last() {
                cx.view.doubt.marks.insert(id.clone(), marks);
            }
        }
        Err(e) => cx.complain(e),
    }
}

/// 目印の付いた、次の音へ移る
fn next_doubt(cx: &mut Cx, clip: &Clip, voice: &Voice, ids: &[u32]) {
    let last = voice.notes.iter().rposition(|n| cx.doc.notes.contains(&n.id));
    let next = voice.notes.iter().enumerate().filter(|(_, n)| ids.contains(&n.id));
    let Some((_, n)) = next.clone().find(|(i, _)| last.is_none_or(|l| *i > l)).or_else(|| next.clone().next()) else { return };
    cx.doc.notes = [n.id].into();
    if let Some(a) = clip.as_audio() {
        let at = a.tick_of(clip.at, &cx.doc.map(), n.start());
        // 前後の流れも見えるように、左から 3 分の 1 くらいの所へ
        cx.view.roll.left = (at - cx.view.roll_wide as f64 * 0.35 * cx.view.roll.per()).max(0.0);
        cx.view.roll_top = (n.pitch + a.pitch) as f32 + cx.view.roll_rows / 2.0 + 0.5;
        cx.seek((at - TICKS as f64).max(0.0));
        let song = cx.doc.song().clone();
        ring(cx, &song, clip, n, n.pitch + a.pitch, Some(0.5));
    }
}

/// 歌を、音符のトラックにする（鼻歌からメロディーを作るときなど）
fn to_notes(cx: &mut Cx, song: &Song, track: &Track, clip: &Clip, voice: &Voice) {
    let Some(c) = notes_clip(song, clip, voice) else { return };
    let source = lemonteavideo_song::Source::Synth { preset: "soft_lead".into(), values: Default::default() };
    if cx.doc.add_track(Track { name: cx.doc.fresh_name(&tf!("{} の音符", track.name)), source, clips: vec![Arc::new(c)], ..Default::default() }).is_some() {
        cx.say(tr!("歌を、音符のトラックにしました"));
    }
}

fn toolbar(ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, track: &Track, clip: &Clip, voice: &Voice, study: Option<&Study>) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), BAR), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_height(BAR);
        ui.add_space(6.0);
        ui.menu_button(tr!("音程をそろえる"), |ui| tune_menu(ui, cx, song, clip, voice));
        ui.menu_button(tr!("揺れ"), |ui| {
            for (t, d, v) in [(tr!("ビブラートを半分に"), None, Some(0.5)), (tr!("ビブラートをなくす"), None, Some(0.0)), (tr!("ゆっくりした揺れをなくす"), Some(0.0), None), (tr!("まっすぐにする"), Some(0.0), Some(0.0)), (tr!("もとの揺れに戻す"), Some(1.0), Some(1.0))] {
                if ui.button(t).clicked() {
                    let set = targets(cx, voice).iter().map(|n| VoiceChange { id: n.id, drift: d, vibrato: v, ..Default::default() }).collect();
                    change(cx, clip, set);
                    ui.close();
                }
            }
        });
        ui.menu_button(tr!("ハモリを作る"), |ui| {
            ui.set_max_width(250.0);
            ui.label(RichText::new(tr!("曲の調・コードと、伴奏で鳴っている音に合わせて、別のトラックに作ります。音を選んでいれば、その範囲だけに付けます。あとから 1 音ずつ直せます")).small().weak());
            ui.add_enabled_ui(cx.view.doubt.job.is_none(), |ui| {
                for p in Part::ALL {
                    if ui.button(p.label()).clicked() {
                        harmony(ui.ctx(), cx, song, track, clip, voice, p);
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button(tr!("伴奏とぶつかる音を探す")).on_hover_text(tr!("伴奏の音の半音隣にいて、濁って聞こえるかもしれない音に、目印を付けます")).clicked() {
                    find_clash(ui.ctx(), cx, song, clip, voice);
                    ui.close();
                }
            });
        });
        if ui.button(tr!("音符にする")).on_hover_text(tr!("この歌と同じメロディーの、音符のトラックを作ります。鼻歌からメロディーを作るときなどに")).clicked() {
            to_notes(cx, song, track, clip, voice);
        }
        ui.separator();
        ui.add_enabled_ui(cx.doc.notes.len() > 1, |ui| {
            if icons::button(ui, Icon::Link, false, tr!("選んだ音をつなぐ")).clicked() {
                join(cx, clip, voice);
            }
        });
        if ui.button(tr!("元に戻す")).on_hover_text(tr!("選んだ音 (なければ全部) を、素材のままに戻します")).clicked() {
            reset(cx, clip, voice);
        }
        ui.separator();
        let n = cx.doc.notes.len();
        ui.label(RichText::new(if n == 0 { tf!("{} 個の音", voice.notes.len()) } else { tf!("{} 個を選択中", n) }).weak());
        let doubt: Vec<u32> = cx.view.doubt.of(&clip.id, voice).collect();
        if !doubt.is_empty() && ui.button(tf!("ぶつかりそうな音: {}", doubt.len())).on_hover_text(tr!("伴奏の音の半音隣にいて、濁って聞こえるかもしれない音です。押すたびに、次の音へ移ります。高さを変えると、目印は消えます")).clicked() {
            next_doubt(cx, clip, voice, &doubt);
        }
        if cx.view.doubt.job.is_some() {
            ui.spinner();
            ui.label(RichText::new(tr!("伴奏の音を調べています...")).weak());
        } else if study.is_none() {
            ui.spinner();
            ui.label(RichText::new(tr!("音の高さを調べています...")).weak());
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            if ui.checkbox(&mut cx.view.voice_sound, tr!("つかんだ音を鳴らす")).on_hover_text(tr!("音をつかんでいる間、その声を、動かす先の高さで鳴らし続けます (自分にだけ聞こえます)")).changed() {
                lemonteavideo_media::ffmpeg_exe::write_setting("daw_voice_sound", cx.view.voice_sound.into());
                hush(cx);
            }
            if ui.button(tr!("もう一度分ける")).on_hover_text(tr!("まだ分けていない所 (クリップを伸ばした所など) を調べて足します。直した音は、そのまま残ります")).clicked() {
                cx.view.sing_ask = Some(clip.id.clone());
            }
        });
    });
}

fn tune_menu(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, clip: &Clip, voice: &Voice) {
    ui.set_max_width(290.0);
    ui.label(RichText::new(tr!("選んだ音 (なければ全部) の高さを、近い音に合わせます。「歌おうとした音に」は、前後の流れと調・コードから推定し、はっきりしない音は少ししか動かしません")).small().weak());
    for (to, t) in [(Tune::Melody, tr!("歌おうとした音に (おすすめ)")), (Tune::Scale, tr!("調の音に")), (Tune::Semitone, tr!("いちばん近い半音に"))] {
        ui.horizontal(|ui| {
            for (k, s) in [(1.0, t), (0.75, "75%"), (0.5, "50%")] {
                if ui.button(s).clicked() {
                    tune(cx, song, clip, voice, to, k);
                    ui.close();
                }
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn input(ui: &mut egui::Ui, cx: &mut Cx, song: &Song, v: &Notes, clip: &Clip, voice: &Voice, study: Option<&Study>) {
    let r = ui.interact(v.p.grid, Id::unique("voice-grid"), Sense::click_and_drag());
    let (m, multi) = ui.input(|i| (i.modifiers, i.modifiers.command || i.modifiers.shift));
    if let Some(q) = r.hover_pos().filter(|_| matches!(cx.view.roll_drag, RollDrag::None))
        && let Some((_, end)) = v.hit(voice, q)
    {
        ui.ctx().set_cursor_icon(if end { CursorIcon::ResizeHorizontal } else { CursorIcon::Grab });
    }
    // つかんだら、その声を鳴らし続ける（離すと止まる。`poll`）
    if !multi && ui.input(|i| i.pointer.primary_pressed()) && r.contains_pointer()
        && let Some((i, false)) = ui.input(|i| i.pointer.interact_pos()).and_then(|q| v.hit(voice, q))
    {
        let n = &voice.notes[i];
        ring(cx, song, clip, n, n.pitch + v.a.pitch, None);
    }
    let pressed = r.drag_started() || r.clicked() || r.double_clicked() || r.secondary_clicked();
    if pressed && let Some(q) = ui.input(|i| i.pointer.press_origin()).or(r.interact_pointer_pos()) {
        match v.hit(voice, q) {
            Some((i, end)) => {
                let id = voice.notes[i].id;
                if multi && r.clicked() {
                    if !cx.doc.notes.remove(&id) {
                        cx.doc.notes.insert(id);
                    }
                } else if !cx.doc.notes.contains(&id) || (r.clicked() && !multi) {
                    cx.doc.notes = [id].into();
                }
                if r.drag_started_by(egui::PointerButton::Primary) {
                    cx.view.roll_drag = if end { RollDrag::VoiceEnd { id, scale: voice.notes[i].scale } } else { RollDrag::Voice { ids: cx.doc.notes.iter().copied().collect(), grab: (q.x, q.y), lead: voice.notes[i].pitch, keys: 0.0, secs: 0.0, side: None } };
                }
                if r.double_clicked() {
                    let n = &voice.notes[i];
                    change(cx, clip, vec![VoiceChange { id, pitch: Some(n.target(Tune::Semitone, song.key_at(clip.at), v.a.pitch)), ..Default::default() }]);
                }
            }
            None if r.drag_started_by(egui::PointerButton::Primary) => {
                let keep = if multi { cx.doc.notes.iter().copied().collect() } else { vec![] };
                cx.view.roll_drag = RollDrag::Band { at: (v.p.t(q.x), v.p.top - (q.y - v.p.grid.top()) / v.p.h), keep };
            }
            None if !multi => cx.doc.notes.clear(),
            None => {}
        }
    }
    if r.dragged()
        && let Some(q) = r.interact_pointer_pos()
    {
        let mut d = std::mem::take(&mut cx.view.roll_drag);
        match &mut d {
            RollDrag::Voice { grab, lead, keys, secs, side, .. } => {
                let (dx, dy) = (q.x - grab.0, q.y - grab.1);
                // 先に大きく動いた向きだけに動かす
                if side.is_none() && dx.abs().max(dy.abs()) > 4.0 {
                    *side = Some(dx.abs() > dy.abs() * 1.2);
                }
                match side {
                    Some(true) => {
                        *secs = v.secs(q.x) - v.secs(grab.0);
                        hush(cx);
                    }
                    Some(false) => {
                        let k = -(dy / v.p.h) as f64;
                        // つかんだ音が半音にぴったり乗るように（Alt で自由に）
                        *keys = if m.alt { (k * 100.0).round() / 100.0 } else if k.abs() < 0.5 { 0.0 } else { (*lead + v.a.pitch + k).round() - *lead - v.a.pitch };
                        // 動かす先の高さで
                        if let Some((_, _, h, None)) = &cx.view.ringing {
                            cx.player.hold(Some((h.clone(), *lead + v.a.pitch + *keys)));
                        }
                    }
                    None => {}
                }
            }
            RollDrag::VoiceEnd { id, scale } => {
                if let Some(n) = voice.notes.iter().find(|n| n.id == *id) {
                    *scale = ((v.secs(q.x) - n.start()) / (n.to - n.from)).clamp(0.2, 8.0);
                }
            }
            RollDrag::Band { at, keep } => {
                let from = pos2(v.p.x(at.0), v.p.grid.top() + (v.p.top - at.1) * v.p.h);
                let b = Rect::from_two_pos(from, q);
                let pal = Pal::of(ui);
                ui.painter_at(v.p.grid).rect(b, 0.0, pal.accent_fill(30), Stroke::new(1.0, pal.accent()), egui::StrokeKind::Inside);
                cx.doc.notes = keep.iter().copied().chain(voice.notes.iter().filter(|n| v.rect(n).intersects(b)).map(|n| n.id)).collect();
            }
            _ => {}
        }
        cx.view.roll_drag = d;
    }
    if r.drag_stopped() {
        match std::mem::take(&mut cx.view.roll_drag) {
            RollDrag::Voice { ids, keys, secs, .. } if keys != 0.0 || secs != 0.0 => {
                let set = voice.notes.iter().filter(|n| ids.contains(&n.id)).map(|n| VoiceChange { id: n.id, pitch: Some(n.pitch + keys), shift: Some(n.shift + secs), ..Default::default() }).collect();
                change(cx, clip, set);
            }
            RollDrag::VoiceEnd { id, scale } => {
                // つながった次の音は、その分だけ動かして、終わりはそのまま
                let mut set = vec![VoiceChange { id, scale: Some(scale), ..Default::default() }];
                if let Some(i) = voice.notes.iter().position(|n| n.id == id)
                    && let Some(next) = voice.notes.get(i + 1).filter(|x| (x.start() - voice.notes[i].end()).abs() < 0.01)
                {
                    let n = VoiceNote { scale, ..voice.notes[i].clone() };
                    let left = (next.end() - n.end()) / (next.to - next.from);
                    if left > 0.2 {
                        set.push(VoiceChange { id: next.id, shift: Some(n.end() - next.from), scale: Some(left), ..Default::default() });
                    }
                }
                change(cx, clip, set);
            }
            _ => {}
        }
    }
    r.context_menu(|ui| {
        let at = ui.ctx().data(|d| d.get_temp::<f64>(Id::unique("voice-menu"))).unwrap_or(0.0);
        let one = cx.doc.notes.iter().next().copied().filter(|_| cx.doc.notes.len() == 1);
        if let Some(id) = one
            && ui.button(tr!("ここで 2 つに分ける")).clicked()
        {
            // 鳴らす時刻から、素材の時刻へ
            if let Some(n) = voice.notes.iter().find(|n| n.id == id) {
                split(cx, clip, voice, id, n.from + (at - n.start()) / n.scale, study);
            }
            ui.close();
        }
        if cx.doc.notes.len() > 1 && ui.button(tr!("選んだ音をつなぐ")).clicked() {
            join(cx, clip, voice);
            ui.close();
        }
        ui.menu_button(tr!("音程をそろえる"), |ui| tune_menu(ui, cx, song, clip, voice));
        let mute = targets(cx, voice).iter().any(|n| !n.mute);
        if ui.button(if mute { tr!("鳴らさない") } else { tr!("鳴らす") }).clicked() {
            let set = targets(cx, voice).iter().map(|n| VoiceChange { id: n.id, mute: Some(mute), ..Default::default() }).collect();
            change(cx, clip, set);
            ui.close();
        }
        if ui.button(tr!("元に戻す")).clicked() {
            reset(cx, clip, voice);
            ui.close();
        }
    });
    if r.secondary_clicked()
        && let Some(q) = r.interact_pointer_pos()
    {
        let s = v.secs(q.x);
        ui.ctx().data_mut(|d| d.insert_temp(Id::unique("voice-menu"), s));
    }
}

/// 選んでいる音を、半音 `keys` だけ動かす（矢印の鍵）
pub fn shift(cx: &mut Cx, keys: f64) {
    let Some((_, clip)) = cx.doc.opened() else { return };
    let Some((voice, lift)) = clip.as_audio().and_then(|a| a.voice.clone().map(|v| (v, a.pitch))) else { return };
    let set = voice.notes.iter().filter(|n| cx.doc.notes.contains(&n.id)).map(|n| VoiceChange { id: n.id, pitch: Some(n.pitch + keys), ..Default::default() }).collect();
    // 動かしたあとの高さを、少しの間鳴らす
    if let Some(n) = voice.notes.iter().find(|n| cx.doc.notes.contains(&n.id)) {
        let song = cx.doc.song().clone();
        ring(cx, &song, &clip, n, n.pitch + keys + lift, Some(0.4));
    }
    change(cx, &clip, set);
}

/// 選んでいる音を鳴らさない（Delete）
pub fn mute(cx: &mut Cx) {
    let Some((_, clip)) = cx.doc.opened().filter(|(_, c)| c.as_audio().is_some()) else { return };
    let set = cx.doc.notes.iter().map(|id| VoiceChange { id: *id, mute: Some(true), ..Default::default() }).collect();
    change(cx, &clip, set);
}

/// 右の欄: 選んでいる音の値
pub fn inspect(ui: &mut egui::Ui, cx: &mut Cx) {
    let Some((_, clip)) = cx.doc.opened() else { return };
    let Some(a) = clip.as_audio() else { return };
    let Some(voice) = a.voice.clone() else { return };
    let v: Vec<VoiceNote> = voice.notes.iter().filter(|n| cx.doc.notes.contains(&n.id)).cloned().collect();
    let Some(first) = v.first() else { return };
    crate::inspect::section(ui, &if v.len() == 1 { tr!("歌の音").to_string() } else { tf!("歌の音 ({} 個)", v.len()) });
    /// (名前, 説明, 範囲, 動く速さ, 単位, 画面の値に掛ける数)
    type Row = (&'static str, &'static str, std::ops::RangeInclusive<f64>, f64, &'static str, f64);
    let rows: [(Row, fn(&VoiceNote) -> f64, fn(&mut VoiceChange, f64)); 7] = [
        ((tr!("音の高さ"), tr!("鍵の番号。小数は、半音の間 (0.01 で 1 セント)"), 0.0..=127.0, 0.01, "", 1.0), |n| n.pitch, |c, v| c.pitch = Some(v)),
        ((tr!("ゆっくりした揺れ"), tr!("音の中での、ゆっくりした高さの流れ。100% でもとのまま、0% でなくなります"), 0.0..=200.0, 1.0, "%", 100.0), |n| n.drift, |c, v| c.drift = Some(v)),
        ((tr!("ビブラート"), tr!("細かい高さの揺れ。100% でもとのまま"), 0.0..=300.0, 1.0, "%", 100.0), |n| n.vibrato, |c, v| c.vibrato = Some(v)),
        ((tr!("声の太さ"), tr!("高さを変えずに、声の質だけを変えます。下げると太く、上げると細くなります"), -12.0..=12.0, 0.05, "", 1.0), |n| n.formant, |c, v| c.formant = Some(v)),
        ((tr!("音量"), "", -60.0..=24.0, 0.1, " dB", 1.0), |n| n.gain_db, |c, v| c.gain_db = Some(v)),
        ((tr!("始まり"), tr!("もとの位置からのずれ"), -5000.0..=5000.0, 1.0, " ms", 1000.0), |n| n.shift, |c, v| c.shift = Some(v)),
        ((tr!("長さ"), "", 20.0..=800.0, 1.0, "%", 100.0), |n| n.scale, |c, v| c.scale = Some(v)),
    ];
    egui::Grid::new("voice-note").num_columns(2).spacing(vec2(10.0, 5.0)).show(ui, |ui| {
        for (i, ((name, tip, range, speed, unit, k), get, put)) in rows.into_iter().enumerate() {
            let l = ui.label(name);
            if !tip.is_empty() {
                l.on_hover_text(tip);
            }
            let old = get(first) * k;
            let mut x = old;
            let r = ui.add(egui::DragValue::new(&mut x).range(range).speed(speed).suffix(unit).max_decimals(2));
            if r.changed() {
                // いくつも選んでいるときは、同じだけ動かす（割合は、同じ値にする）
                let d = (x - old) / k;
                let same = matches!(i, 1 | 2 | 6);
                let set = v
                    .iter()
                    .map(|n| {
                        let mut c = VoiceChange { id: n.id, ..Default::default() };
                        put(&mut c, if same { x / k } else { get(n) + d });
                        c
                    })
                    .collect();
                cx.doc.live(&format!("voice-{i}"), vec![Op::EditVoice { clip: clip.id.clone(), set }]);
            }
            if r.drag_stopped() || r.lost_focus() {
                cx.doc.end_live();
            }
            ui.end_row();
        }
    });
}

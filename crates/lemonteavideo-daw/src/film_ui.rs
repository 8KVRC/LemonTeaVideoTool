//! スライサーの映像の窓: 鳴らしている音符のスライスの映像を、曲に合わせて出す。
//!
//! 何をいつ映すかは `lemonteavideo_song::film`（動画編集に渡すものと同じ）。MIDI キーボードで弾いた音も、同じ決まりで映す（`Play`）ので、
//! 弾きながら映像を切り替えられる。曲の音符と弾いた音のうち、新しい方を出す。

use crate::midi_in::{Played, since};
use crate::rec_ui::pressed;
use crate::reel::{self, Key, Reels, Screen};
use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, vec2};
use lemonteavideo_i18n::tr;
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::midi::What;
use lemonteavideo_song::film::{self, Reel, Shot};
use lemonteavideo_song::slicer::{After, Long, Screen as Use, Slicer};
use lemonteavideo_song::{Op, Song};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 先に読んでおく区切りの数
const AHEAD: usize = 120;
/// 1 つの場面で、先に読んでおく長さ（秒）。長い場面の続きは、進んだら読む
const LONG: f64 = 10.0;

/// 絵を撮るときに、窓の中で 1 度だけ呼ぶもの（自己テスト）
type Snap = Box<dyn FnOnce(&egui::Context)>;

/// 曲の並び
struct Made {
    song: Arc<Song>,
    list: Vec<Reel>,
    /// 素材の ID → ファイル
    paths: HashMap<String, Arc<str>>,
    /// 全部のトラックの場面を、始まりの順に: (始まり, トラックの番号, 場面の番号)
    order: Vec<(f64, usize, usize)>,
}

#[derive(Default)]
pub struct Film {
    pub open: bool,
    made: Option<Made>,
    screens: HashMap<String, Screen>,
    full: bool,
    top: bool,
    /// 前に頼んだときの、曲の時刻
    asked: Option<f64>,
    /// 弾いて鳴らしている場面（トラックごとに、いちばん新しいもの）
    plays: Vec<Play>,
    /// 前のフレームの曲の時刻と、止まったまま動かした時刻（`clock::ticks`）
    last: f64,
    moved: i64,
    pub snap: Option<Snap>,
}

/// 弾いて鳴らしている場面。押した時刻からの秒で数える
struct Play {
    track: String,
    note: u32,
    key: u8,
    at: i64,
    /// 押していた長さ（秒。まだ押していれば None）
    held: Option<f64>,
    slicer: Arc<Slicer>,
    shot: Shot,
}

impl Play {
    fn new(song: &Song, track: &str, note: u32, key: u8, at: i64, before: Option<&Play>) -> Option<Play> {
        let p = song.track(track)?.slicer().filter(|p| p.film.on)?;
        let s = p.at(key).find(|s| song.slice_media(s).is_some_and(|m| m.video.is_some()))?;
        // 1 音ごとに、左右を入れ替える
        let flip = p.film.flip && before.is_some_and(|b| !b.shot.flip);
        let shot = Shot { clip: String::new(), note, round: 0, slice: s.id, media: s.media.clone(), start: 0.0, stop: 0.0, end: 0.0, from: s.from, secs: s.secs, speed: p.speed(s, key), reverse: s.reverse, repeat: p.long == Long::Repeat, flip };
        Some(Play { track: track.into(), note, key, at, held: None, slicer: p.clone(), shot })
    }

    /// 今の場面（消えていれば None）と、その中の時刻。`late` は、弾いてから聞こえるまで（秒）
    fn now(&self, late: f64) -> Option<(Shot, f64)> {
        let t = (since(self.at) - late).max(0.0);
        let s = self.slicer.slice(self.shot.slice)?;
        let held = self.held.unwrap_or(f64::INFINITY);
        let stop = self.slicer.runs(s, self.key, held.max(1e-3));
        let end = match (self.slicer.film.after, self.slicer.long) {
            (After::Keep, _) => f64::INFINITY,
            (_, Long::Hold) => stop.max(held),
            _ => stop,
        };
        (t < end).then(|| (Shot { stop, end, ..self.shot.clone() }, t))
    }
}

/// 曲の場面と弾いた場面（始まった時刻は 3 つ目）の、新しい方。始まりがほとんど同じなら、弾いた音がそのまま音符になったものなので、弾いた方を出し続ける
/// （毎フレーム入れ替わると、左右の向きや時刻がちらつく）
fn newer(song: Option<(Shot, f64, i64)>, live: Option<(Shot, f64, i64)>) -> Option<(Shot, f64, i64)> {
    const SAME: i64 = 500_000;
    match (song, live) {
        (Some(s), Some(l)) => Some(if s.2 > l.2 + SAME { s } else { l }),
        (s, l) => s.or(l),
    }
}

/// 場面 `s` の、曲の `t` 秒での、素材の時刻
fn source(s: &Shot, t: f64) -> f64 {
    let once = s.secs / s.speed;
    let run = (t - s.start).clamp(0.0, (s.stop - s.start).max(0.0));
    let at = if s.repeat && run < s.stop - s.start { run % once } else if s.repeat { (run - 1e-6).max(0.0) % once } else { run.min(once) };
    let at = (at * s.speed).clamp(0.0, (s.secs - 1e-3).max(0.0));
    if s.reverse { s.from + s.secs - 1e-3 - at } else { s.from + at }
}

/// `t` 秒に映っている場面
fn now(r: &Reel, t: f64) -> Option<&Shot> {
    let i = r.shots.partition_point(|s| s.start <= t);
    r.shots.get(i.checked_sub(1)?).filter(|s| t < s.end)
}

fn make(song: &Arc<Song>) -> Made {
    let list = film::reels(song);
    let paths = song.media.iter().map(|m| (m.id.clone(), m.path.as_str().into())).collect();
    let mut order: Vec<(f64, usize, usize)> = list.iter().enumerate().flat_map(|(i, r)| r.shots.iter().enumerate().map(move |(k, s)| (s.start, i, k))).collect();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    Made { song: song.clone(), list, paths, order }
}

impl Made {
    /// 場面 `s` の、曲の `t` 秒から先に要る所を、要る順に（`LONG` 秒分まで）
    fn ahead(&self, s: &Shot, t: f64) -> Vec<Key> {
        let Some(p) = self.paths.get(&s.media) else { return Vec::new() };
        let used = if s.repeat { s.secs } else { ((s.stop - s.start) * s.speed).min(s.secs) };
        let (a, b) = if s.reverse { (s.from + s.secs - used, s.from + s.secs) } else { (s.from, s.from + used) };
        let at = source(s, t.max(s.start)).clamp(a, b);
        if s.reverse {
            let mut v: Vec<Key> = Key::span(p, a.max(at - LONG), at.max(a)).collect();
            v.reverse();
            v.extend(Key::span(p, at, b.min(at + LONG)).filter(|_| s.repeat));
            return v;
        }
        // くり返すものは、頭からも
        Key::span(p, at, b.min(at + LONG)).chain(Key::span(p, a, at.min(a + LONG)).filter(|_| s.repeat)).collect()
    }

    /// `t` 秒から先に要る所: 映っている場面の続き、これから始まる場面（曲の終わりまで足りていれば、頭からも）の順
    fn wants(&self, t: f64) -> Vec<Key> {
        let mut seen = HashSet::new();
        let mut v: Vec<Key> = Vec::new();
        let i = self.order.partition_point(|o| o.0 <= t);
        let next = self.order[i..].iter().chain(&self.order[..i]).map(|(_, r, k)| &self.list[*r].shots[*k]);
        for (s, t) in self.list.iter().filter_map(|r| now(r, t)).map(|s| (s, t)).chain(next.map(|s| (s, s.start))) {
            v.extend(self.ahead(s, t).into_iter().filter(|k| seen.insert(k.clone())));
            if v.len() >= AHEAD {
                break;
            }
        }
        v
    }
}

impl Made {
    /// 映像の出るスライスの、頭の所
    fn heads(&self) -> Vec<Key> {
        let of = |p: &Slicer| -> Vec<Key> {
            p.slices.iter().filter_map(|s| Some((self.paths.get(&s.media)?, s))).filter(|(_, s)| self.song.slice_media(s).is_some_and(|m| m.video.is_some())).flat_map(|(p, s)| if s.reverse { Key::span(p, (s.end() - 0.2).max(s.from), s.end()) } else { Key::span(p, s.from, s.from + 0.2) }.collect::<Vec<_>>()).collect()
        };
        self.song.tracks.iter().filter(|t| film::shows(&self.song, t)).filter_map(|t| t.slicer()).flat_map(|p| of(p)).collect()
    }
}

impl Film {
    /// 曲を替えたとき
    pub fn renew(&mut self) {
        (self.made, self.asked) = (None, None);
        self.plays.clear();
        self.screens.clear();
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx, reels: &Reels) {
        if !self.open {
            if self.made.is_some() {
                self.renew();
                reels.want("film", Vec::new());
            }
            return;
        }
        let song = cx.doc.song().clone();
        if self.made.as_ref().is_none_or(|m| !Arc::ptr_eq(&m.song, &song)) {
            self.made = Some(make(&song));
            self.asked = None;
        }
        let tick = cx.now();
        let t = cx.doc.map().secs(tick);
        let playing = cx.player.playing();
        // 止めたまま動かしたら、曲のその所を出す（ステップ入力で進んだだけなら、弾いた映像を続ける）
        if !playing && (t - self.last).abs() > 1e-6 && cx.view.nudged != Some(tick) {
            self.moved = ticks();
        }
        self.last = t;
        let late = cx.player.output_ms() / 1000.0;
        let struck = self.hear(&song, &cx.view.midi.fresh);
        let moving = self.plays.iter().any(|p| p.now(late).is_some_and(|(s, t)| t < s.stop));
        if playing || moving {
            lemonteavideo_ui::playing(true);
        }
        if let Some(m) = &self.made
            && (struck || moving || self.asked.is_none_or(|a| (a - t).abs() > 0.2))
        {
            self.asked = Some(t);
            // 弾いている場面の続き、曲のこれから要る所、弾けるスライスの頭（すぐに映せるように）の順
            let mut v: Vec<Key> = self.plays.iter().filter_map(|p| p.now(late)).flat_map(|(s, t)| m.ahead(&s, t).into_iter().take(6)).collect();
            v.extend(m.wants(t));
            if cx.view.midi.ready {
                v.extend(m.heads());
            }
            let mut seen = HashSet::new();
            v.retain(|k| seen.insert(k.clone()));
            v.truncate(AHEAD * 2);
            reels.want("film", v);
        }
        let level = if self.top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
        let b = egui::ViewportBuilder::default().with_title(format!("{} - {}", tr!("スライサーの映像"), lemonteavideo_ui::APP_TITLE)).with_inner_size([960.0, 540.0]).with_min_inner_size([240.0, 135.0]).with_window_level(level).with_icon(Arc::new(lemonteavideo_ui::app_icon()));
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("daw-film"), b, |ui, _class| {
            let v = ui.ctx().clone();
            if v.input(|i| i.viewport().close_requested()) {
                // 次に開くときは、全画面でない窓から
                (self.open, self.full) = (false, false);
            }
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ui, |ui| {
                let area = ui.max_rect();
                let r = ui.interact(area, egui::Id::unique("daw-film-area"), egui::Sense::click());
                // ダブルクリックで全画面、Esc で戻す
                let esc = self.full && v.input(|i| i.key_pressed(egui::Key::Escape));
                if r.double_clicked() || esc {
                    self.full = !self.full;
                    v.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.full));
                }
                if pressed(&v, egui::Key::Space) {
                    cx.play(!playing);
                }
                let empty = self.made.as_ref().is_none_or(|m| m.list.is_empty()) && self.plays.is_empty();
                if empty {
                    let mut text = tr!("映像の出る音符がありません。\n動画を切り分けたスライサーのトラックに、音符を置いてください").to_string();
                    if cx.view.midi.ready {
                        text = format!("{text}\n{}", tr!("スライサーのトラックを選んで、MIDI キーボードで弾いても映ります"));
                    }
                    ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(18.0), Color32::from_gray(190));
                } else {
                    self.paint(&v, ui.painter(), area, t, playing, late, reels);
                }
                let over = v.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.contains(p)) && self.snap.is_none();
                if over || empty {
                    self.controls(ui, area, cx, &song);
                }
            });
            if let Some(f) = self.snap.take() {
                f(&v);
            }
            if playing || moving {
                v.request_repaint();
            }
        });
    }

    /// 弾いたものを受け取る。新しく押したものがあれば true
    fn hear(&mut self, song: &Song, fresh: &[Played]) -> bool {
        let mut struck = false;
        for p in fresh {
            let Some((track, note)) = &p.to else { continue };
            let old = self.plays.iter().position(|x| x.track == *track);
            match p.what {
                What::On { key, .. } => {
                    let Some(new) = Play::new(song, track, *note, key, p.at, old.map(|i| &self.plays[i])) else { continue };
                    struck = true;
                    match old {
                        Some(i) => self.plays[i] = new,
                        None => self.plays.push(new),
                    }
                }
                What::Off { .. } => {
                    if let Some(x) = old.map(|i| &mut self.plays[i]).filter(|x| x.note == *note && x.held.is_none()) {
                        x.held = Some((p.at - x.at) as f64 / 1e7);
                    }
                }
                _ => {}
            }
        }
        struck
    }

    /// 曲の `t` 秒の絵を、`area` に描く。弾いている場面があれば、新しい方を
    #[allow(clippy::too_many_arguments)]
    fn paint(&mut self, ctx: &egui::Context, p: &egui::Painter, area: Rect, t: f64, playing: bool, late: f64, reels: &Reels) {
        let Some(m) = &self.made else { return };
        let media = |s: &Shot| m.song.media(&s.media);
        // 映すトラック（曲の順）と、今の場面・その中の時刻・始まった時刻
        let rows: Vec<(&str, Option<(Shot, f64, i64)>)> = m
            .song
            .tracks
            .iter()
            .filter_map(|x| {
                let reel = m.list.iter().find(|r| r.track == x.id);
                let play = self.plays.iter().find(|p| p.track == x.id);
                if reel.is_none() && play.is_none() {
                    return None;
                }
                let song = reel.and_then(|r| now(r, t)).map(|s| (s.clone(), t, if playing { ticks() - ((t - s.start) * 1e7) as i64 } else { self.moved }));
                let live = play.and_then(|p| p.now(late).map(|(s, t)| (s, t, p.at)));
                Some((x.id.as_str(), newer(song, live)))
            })
            .collect();
        // 画面の形は、はじめの素材に合わせる
        let first = m.list.first().and_then(|r| media(r.shots.first()?)).or_else(|| media(&self.plays.first()?.shot));
        let k = first.map_or(16.0 / 9.0, |m| reel::aspect(m));
        let whole = reel::inside(area, k);
        let split = m.song.settings.screen == Use::Split;
        // 画面いっぱいに出すときは、新しいものを上に
        let mut order: Vec<usize> = (0..rows.len()).collect();
        if !split {
            order.sort_by_key(|i| rows[*i].1.as_ref().map_or(i64::MIN, |s| s.2));
        }
        for i in order {
            let [x, y, w, h] = if split { film::cell(rows.len(), i) } else { [0.0, 0.0, 1.0, 1.0] };
            let cell = Rect::from_center_size(whole.center() + vec2(x as f32 * whole.width(), y as f32 * whole.height()), vec2(w as f32 * whole.width(), h as f32 * whole.height()));
            let (track, Some((s, t, _))) = &rows[i] else { continue };
            let Some(a) = media(s) else { continue };
            let screen = self.screens.entry(track.to_string()).or_default();
            // まだ読めていなければ、前のコマのまま
            if let Some(f) = reels.frame(&a.path.as_str().into(), source(s, *t), s.from) {
                screen.show(ctx, &f, reel::matrix(a));
            }
            screen.paint(p, reel::inside(cell, reel::aspect(a)), s.flip);
        }
    }

    /// 上の、操作の行
    fn controls(&mut self, ui: &mut egui::Ui, area: Rect, cx: &mut Cx, song: &Song) {
        let bar = Rect::from_min_size(area.min, vec2(area.width(), 34.0));
        ui.painter().rect_filled(bar, 0.0, Color32::from_black_alpha(190));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        // 背景がいつも暗いので、テーマに関係なく暗い配色で
        ui.style_mut().visuals = egui::Visuals::dark();
        let ui = &mut ui;
        let old = song.settings.screen;
        let mut now = old;
        ui.label(tr!("画面の使い方"));
        egui::ComboBox::from_id_salt("screen").width(230.0).selected_text(now.label()).show_ui(ui, |ui| {
            for s in Use::ALL {
                ui.selectable_value(&mut now, s, s.label());
            }
        });
        if now != old {
            cx.doc.apply(Op::SetScreen { screen: now });
        }
        ui.separator();
        ui.checkbox(&mut self.top, tr!("いつも手前に出す"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(tr!("ダブルクリックで全画面")).small().weak()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 映っている場面の続きから先に読む。長い場面も、進んだ所から
    #[test]
    fn what_is_on_the_screen_is_read_first() {
        let shot = |media: &str, start: f64, end: f64, from: f64, secs: f64| Shot { clip: "c".into(), note: 1, round: 0, slice: 1, media: media.into(), start, stop: end, end, from, secs, speed: 1.0, reverse: false, repeat: false, flip: false };
        // 90 秒の場面と、細かく鳴る場面
        let long = Reel { track: "a".into(), name: String::new(), shots: vec![shot("m1", 0.0, 90.0, 100.0, 90.0)] };
        let quick = Reel { track: "b".into(), name: String::new(), shots: (0..180).map(|i| shot("m2", i as f64 * 0.5, i as f64 * 0.5 + 0.5, i as f64, 0.5)).collect() };
        let song = Arc::new(Song::default());
        let paths: HashMap<String, Arc<str>> = [("m1", "a.mp4"), ("m2", "b.mp4")].map(|(a, b)| (a.to_string(), b.into())).into();
        let mut order: Vec<(f64, usize, usize)> = std::iter::once((0.0, 0, 0)).chain((0..180).map(|i| (i as f64 * 0.5, 1, i))).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let m = Made { song, list: vec![long, quick], paths, order };
        for t in [0.0, 30.2, 60.7, 85.0] {
            let v = m.wants(t);
            let of = |p: &str, a: f64| Key::span(&p.into(), a, a).next().unwrap();
            let place = |k: Key| v.iter().position(|x| *x == k).unwrap_or(usize::MAX);
            assert!(place(of("a.mp4", 100.0 + t)) == 0 && place(of("a.mp4", (105.0 + t).min(189.9))) < 30, "{t}");
            assert!(place(of("b.mp4", (t / 0.5).floor())) < 30 && v.len() < AHEAD + 30, "{t}");
        }
        // 逆からは、後ろから前へ。くり返すものは、頭も
        let back = Shot { reverse: true, ..shot("m1", 0.0, 3.0, 10.0, 3.0) };
        assert_eq!(m.ahead(&back, 0.0).first(), Key::span(&"a.mp4".into(), 12.9, 12.9).next().as_ref());
        assert_eq!(m.ahead(&Shot { repeat: true, ..shot("m1", 0.0, 9.0, 10.0, 3.0) }, 2.0).len(), 6);
    }

    /// 弾いた音の場面: 押している間は進み、離すと止まる。はじめと終わりは、曲の音符と同じ決まり
    #[test]
    fn a_played_slice_is_shown() {
        use lemonteavideo_song::{Media, Slice, Track};
        let video = |id: &str| Media { id: id.into(), path: format!("{id}.mp4"), secs: 60.0, video: Some(lemonteavideo_song::slicer::Video { width: 1920, height: 1080, rate: lemonteavideo_core::Rational::integer(30) }), ..Default::default() };
        let mut p = Slicer { slices: vec![Slice::new(1, "m1", 10.0, 2.0, 36), Slice::new(2, "m1", 30.0, 1.0, 37)], ..Default::default() };
        p.film.flip = true;
        let make = |p: &Slicer| Song { media: vec![Arc::new(video("m1"))], tracks: vec![Arc::new(Track { id: "t".into(), source: p.clone().into_source(), ..Default::default() })], ..Default::default() };
        let played = |ago: f64, what: What, note: u32| Played { at: ticks() - (ago * 1e7) as i64, what, to: Some(("t".into(), note)) };
        let near = |a: f64, b: f64| assert!((a - b).abs() < 0.01, "{a} {b}");
        let mut f = Film::default();
        let song = make(&p);
        assert!(f.hear(&song, &[played(0.5, What::On { key: 36, vel: 90 }, 1)]));
        let (s, t) = f.plays[0].now(0.1).unwrap();
        near(source(&s, t), 10.4);
        assert!(!s.flip && s.stop == 2.0);
        // 離したら、そのコマで止まって残る
        assert!(!f.hear(&song, &[played(0.2, What::Off { key: 36 }, 1)]));
        let (s, t) = f.plays[0].now(0.0).unwrap();
        near(source(&s, t), 10.3);
        // 次の音は、左右が逆。割り当てのない鍵は、前のまま
        assert!(!f.hear(&song, &[played(0.0, What::On { key: 90, vel: 90 }, 2)]));
        assert!(f.hear(&song, &[played(0.0, What::On { key: 37, vel: 90 }, 3)]));
        assert!(f.plays.len() == 1 && f.plays[0].shot.flip && f.plays[0].shot.from == 30.0);
        // 音が終わったら消す・最後まで鳴らす
        (p.film.after, p.whole) = (After::Clear, true);
        let song = make(&p);
        f.hear(&song, &[played(0.9, What::On { key: 37, vel: 90 }, 4), played(0.8, What::Off { key: 37 }, 4)]);
        assert!(f.plays[0].now(0.0).is_some());
        f.hear(&song, &[played(1.1, What::On { key: 37, vel: 90 }, 5), played(1.0, What::Off { key: 37 }, 5)]);
        assert!(f.plays[0].now(0.0).is_none());
    }

    /// 弾いた音が音符になっても、同じ場面のまま。新しい音が始まったら、そちらへ
    #[test]
    fn a_recorded_note_keeps_its_picture() {
        let shot = |note: u32| Shot { clip: "c".into(), note, round: 0, slice: 1, media: "m".into(), start: 0.0, stop: 1.0, end: 2.0, from: 3.0, secs: 1.0, speed: 1.0, reverse: false, repeat: false, flip: note == 2 };
        let of = |song: Option<i64>, live: Option<i64>| newer(song.map(|a| (shot(1), 0.0, a)), live.map(|a| (shot(2), 0.0, a))).map(|s| s.0.note);
        for d in [-9_000, 0, 9_000] {
            assert_eq!(of(Some(10_000_000 + d), Some(10_000_000)), Some(2));
        }
        assert_eq!((of(Some(20_000_000), Some(10_000_000)), of(Some(10_000_000), Some(20_000_000))), (Some(1), Some(2)));
        assert_eq!((of(Some(1), None), of(None, Some(1)), of(None, None)), (Some(1), Some(2), None));
    }

    #[test]
    fn the_picture_follows_the_sound() {
        let s = Shot { clip: "c".into(), note: 1, round: 0, slice: 1, media: "m".into(), start: 10.0, stop: 10.5, end: 12.0, from: 3.0, secs: 1.0, speed: 1.0, reverse: false, repeat: false, flip: false };
        let near = |a: f64, b: f64| assert!((a - b).abs() < 2e-3, "{a} {b}");
        near(source(&s, 10.25), 3.25);
        // 止まったあとは、最後のコマのまま
        near(source(&s, 11.0), 3.5);
        near(source(&Shot { reverse: true, ..s.clone() }, 10.25), 3.75);
        near(source(&Shot { speed: 2.0, ..s.clone() }, 10.4), 3.8);
        // くり返し: 0.2 秒ずつ
        let r = Shot { secs: 0.2, repeat: true, ..s.clone() };
        near(source(&r, 10.25), 3.05);
        near(source(&r, 11.0), 3.1);
        // スライスの外は、読まない
        assert!(source(&Shot { stop: 20.0, ..s.clone() }, 19.0) < 4.0);
        let list = Reel { track: "t".into(), name: String::new(), shots: vec![s.clone(), Shot { start: 12.0, stop: 13.0, end: 13.0, ..s }] };
        assert_eq!([9.0, 10.0, 11.9, 12.0, 13.0].map(|t| now(&list, t).map(|s| s.start)), [None, Some(10.0), Some(10.0), Some(12.0), None]);
    }
}

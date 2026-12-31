//! スライサーの映像の窓: 鳴らしている音符のスライスの映像を、曲に合わせて出す。
//!
//! 何をいつ映すかは `lemonteavideo_song::film`（動画編集に渡すものと同じ）。

use crate::reel::{self, Key, Reels, Screen};
use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, vec2};
use lemonteavideo_i18n::tr;
use lemonteavideo_song::film::{self, Reel, Shot};
use lemonteavideo_song::slicer::Screen as Use;
use lemonteavideo_song::{Op, Song};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 先に読んでおく区切りの数
const AHEAD: usize = 120;

/// 絵を撮るときに、窓の中で 1 度だけ呼ぶもの（自己テスト）
type Snap = Box<dyn FnOnce(&egui::Context)>;

/// 曲の並び
struct Made {
    song: Arc<Song>,
    list: Vec<Reel>,
    /// 全部のトラックの場面を、始まりの順に: (始まり, 素材, 素材の中の範囲)
    order: Vec<(f64, Arc<str>, f64, f64)>,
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
    pub snap: Option<Snap>,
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
    let mut order: Vec<(f64, Arc<str>, f64, f64)> = Vec::new();
    let mut paths: HashMap<&str, Arc<str>> = HashMap::new();
    for s in list.iter().flat_map(|r| &r.shots) {
        let Some(m) = song.media(&s.media) else { continue };
        let p = paths.entry(&s.media).or_insert_with(|| m.path.as_str().into()).clone();
        let used = if s.repeat { s.secs } else { ((s.stop - s.start) * s.speed).min(s.secs) };
        let (a, b) = if s.reverse { (s.from + s.secs - used, s.from + s.secs) } else { (s.from, s.from + used) };
        order.push((s.start, p, a, b));
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    drop(paths);
    Made { song: song.clone(), list, order }
}

impl Made {
    /// `t` 秒から先に要る所（曲の終わりまで足りていれば、頭からも）
    fn wants(&self, t: f64) -> Vec<Key> {
        let i = self.order.partition_point(|o| o.0 <= t).saturating_sub(self.list.len());
        let mut seen = HashSet::new();
        let mut v = Vec::new();
        for (_, p, a, b) in self.order[i..].iter().chain(&self.order[..i]) {
            for k in Key::span(p, *a, *b) {
                if seen.insert(k.clone()) {
                    v.push(k);
                }
            }
            if v.len() >= AHEAD {
                break;
            }
        }
        v
    }
}

impl Film {
    /// 曲を替えたとき
    pub fn renew(&mut self) {
        (self.made, self.asked) = (None, None);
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
        if let Some(m) = &self.made
            && self.asked.is_none_or(|a| (a - t).abs() > 0.2)
        {
            self.asked = Some(t);
            reels.want("film", m.wants(t));
        }
        let level = if self.top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
        let b = egui::ViewportBuilder::default().with_title(format!("{} - {}", tr!("スライサーの映像"), lemonteavideo_ui::APP_TITLE)).with_inner_size([960.0, 540.0]).with_min_inner_size([240.0, 135.0]).with_window_level(level).with_icon(Arc::new(lemonteavideo_ui::app_icon()));
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("daw-film"), b, |ui, _class| {
            let v = ui.ctx().clone();
            if v.input(|i| i.viewport().close_requested()) {
                self.open = false;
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
                if v.input(|i| i.key_pressed(egui::Key::Space)) {
                    cx.play(!playing);
                }
                let empty = self.made.as_ref().is_none_or(|m| m.list.is_empty());
                if empty {
                    let text = tr!("映像の出る音符がありません。\n動画を切り分けたスライサーのトラックに、音符を置いてください");
                    ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(18.0), Color32::from_gray(190));
                } else {
                    self.paint(&v, ui.painter(), area, t, reels);
                }
                let over = v.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.contains(p)) && self.snap.is_none();
                if over || empty {
                    self.controls(ui, area, cx, &song);
                }
            });
            if let Some(f) = self.snap.take() {
                f(&v);
            }
            if playing {
                v.request_repaint();
            }
        });
    }

    /// 曲の `t` 秒の絵を、`area` に描く
    fn paint(&mut self, ctx: &egui::Context, p: &egui::Painter, area: Rect, t: f64, reels: &Reels) {
        let Some(m) = &self.made else { return };
        let media = |s: &Shot| m.song.media(&s.media);
        // 画面の形は、はじめの素材に合わせる
        let k = m.list.first().and_then(|r| media(r.shots.first()?)).map_or(16.0 / 9.0, |m| reel::aspect(m));
        let whole = reel::inside(area, k);
        let split = m.song.settings.screen == Use::Split;
        for (i, r) in m.list.iter().enumerate() {
            let [x, y, w, h] = if split { film::cell(m.list.len(), i) } else { [0.0, 0.0, 1.0, 1.0] };
            let cell = Rect::from_center_size(whole.center() + vec2(x as f32 * whole.width(), y as f32 * whole.height()), vec2(w as f32 * whole.width(), h as f32 * whole.height()));
            let Some(s) = now(r, t) else { continue };
            let Some(a) = media(s) else { continue };
            let screen = self.screens.entry(r.track.clone()).or_default();
            // まだ読めていなければ、前のコマのまま
            if let Some(f) = reels.frame(&a.path.as_str().into(), source(s, t)) {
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

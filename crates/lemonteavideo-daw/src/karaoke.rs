//! カラオケ表示: 選んだトラックの歌詞と音程バーを、曲に合わせて別の窓に流す
//! （歌うとき・ライブ・配信で見るため。VR の中では、デスクトップを映すオーバーレイのソフトで見る）。
//!
//! 操作の行は、マウスを窓に載せている間だけ出す（配信ソフトなどで取り込んでも、写り込まないように）。

use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Stroke, pos2, vec2};
use lemonteavideo_i18n::{nt, tr};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::karaoke::{self, Line};
use lemonteavideo_song::{Song, TICKS};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Back {
    #[default]
    Dark,
    Black,
    /// 映像に重ねるとき、この色を抜く
    Green,
}

const BACKS: [(Back, &str, &str); 3] = [(Back::Dark, "dark", nt!("暗い色")), (Back::Black, "black", nt!("黒")), (Back::Green, "green", nt!("緑 (映像に重ねる用)"))];

#[derive(Clone, Debug, PartialEq)]
struct Set {
    /// 文字の大きさ（倍率）
    size: f32,
    /// 音程バーを出す
    bars: bool,
    back: Back,
    /// いつも手前に出す
    top: bool,
}

impl Default for Set {
    fn default() -> Self {
        Set { size: 1.0, bars: true, back: Back::Dark, top: false }
    }
}

const KEY: &str = "daw_karaoke";

impl Set {
    fn load() -> Set {
        let v = read_setting(KEY).unwrap_or_default();
        Set {
            size: v["size"].as_f64().unwrap_or(1.0).clamp(0.4, 2.5) as f32,
            bars: v["bars"].as_bool().unwrap_or(true),
            back: BACKS.iter().find(|b| Some(b.1) == v["back"].as_str()).map_or(Back::Dark, |b| b.0),
            top: v["top"].as_bool().unwrap_or(false),
        }
    }

    fn save(&self) {
        let back = BACKS.iter().find(|b| b.0 == self.back).map_or("dark", |b| b.1);
        write_setting(KEY, serde_json::json!({"size": self.size as f64, "bars": self.bars, "back": back, "top": self.top}));
    }
}

/// 絵を撮るときに、窓の中で 1 度だけ呼ぶもの（自己テスト）
type Shot = Box<dyn FnOnce(&egui::Context)>;

#[derive(Default)]
pub struct Karaoke {
    pub open: bool,
    set: Option<Set>,
    /// 出しているトラック（なければ、歌詞のいちばん多いもの）
    track: Option<String>,
    made: Option<(Arc<Song>, String, Arc<Vec<Line>>)>,
    full: bool,
    pub shot: Option<Shot>,
}

/// 歌った所の色
const GOLD: Color32 = Color32::from_rgb(255, 196, 60);

impl Karaoke {
    /// 曲を替えたとき（選んだトラックを、はじめに戻す）
    pub fn renew(&mut self) {
        (self.track, self.made) = (None, None);
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if !self.open {
            return;
        }
        let mut set = self.set.get_or_insert_with(Set::load).clone();
        let song = cx.doc.song().clone();
        let now = cx.now();
        let sung = karaoke::tracks(&song);
        // 選んだトラックがなくなったら、いちばん多いものに戻す
        let track = self.track.as_ref().and_then(|t| song.track(t)).map(|t| t.as_ref()).or(sung.first().copied()).or(cx.doc.selected().filter(|t| t.clips.iter().any(|c| c.as_notes().is_some())).map(|t| t.as_ref()));
        let lines = match (&self.made, track) {
            (_, None) => Arc::default(),
            (Some((s, t, l)), Some(x)) if Arc::ptr_eq(s, &song) && *t == x.id => l.clone(),
            (_, Some(x)) => {
                let l = Arc::new(karaoke::lines(&song, x));
                self.made = Some((song.clone(), x.id.clone(), l.clone()));
                l
            }
        };
        let playing = cx.player.playing();
        if playing {
            lemonteavideo_ui::playing(true);
        }
        let level = if set.top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
        let b = egui::ViewportBuilder::default().with_title(format!("{} - {}", tr!("カラオケ表示"), lemonteavideo_ui::APP_TITLE)).with_inner_size([1100.0, 560.0]).with_min_inner_size([320.0, 160.0]).with_window_level(level).with_icon(Arc::new(lemonteavideo_ui::app_icon()));
        let name = track.map(|t| t.name.clone()).unwrap_or_default();
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("daw-karaoke"), b, |ui, _class| {
            let v = ui.ctx().clone();
            if v.input(|i| i.viewport().close_requested()) {
                // 次に開くときは、全画面でない窓から
                (self.open, self.full) = (false, false);
            }
            let back = match set.back {
                Back::Dark => Color32::from_rgb(18, 20, 28),
                Back::Black => Color32::BLACK,
                Back::Green => Color32::from_rgb(0, 255, 0),
            };
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(back)).show(ui, |ui| {
                let area = ui.max_rect();
                let r = ui.interact(area, egui::Id::unique("daw-karaoke-area"), egui::Sense::click());
                // ダブルクリックで全画面、Esc で戻す
                let esc = self.full && v.input(|i| i.key_pressed(egui::Key::Escape));
                if r.double_clicked() || esc {
                    self.full = !self.full;
                    v.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.full));
                }
                let over = v.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.contains(p)) && self.shot.is_none();
                if lines.is_empty() {
                    ui.painter().text(area.center(), Align2::CENTER_CENTER, tr!("歌詞の付いた音符がありません。\nピアノロールで音符を選んで、歌詞を付けてください"), FontId::proportional(22.0), Color32::from_gray(190));
                } else {
                    paint(ui.painter(), area, &lines, now, &set);
                }
                if over || lines.is_empty() {
                    self.controls(ui, area, &mut set, &sung, &name);
                }
            });
            if let Some(f) = self.shot.take() {
                f(&v);
            }
            if playing {
                v.request_repaint();
            }
        });
        if self.set.as_ref() != Some(&set) {
            set.save();
            self.set = Some(set);
        }
    }

    /// 上の、操作の行
    fn controls(&mut self, ui: &mut egui::Ui, area: Rect, set: &mut Set, sung: &[&lemonteavideo_song::Track], name: &str) {
        let bar = Rect::from_min_size(area.min, vec2(area.width(), 34.0));
        ui.painter().rect_filled(bar, 0.0, Color32::from_black_alpha(190));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(bar.shrink2(vec2(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        // 背景がいつも暗いので、テーマに関係なく暗い配色で
        ui.style_mut().visuals = egui::Visuals::dark();
        let ui = &mut ui;
        egui::ComboBox::from_id_salt("track").width(150.0).truncate().selected_text(name).show_ui(ui, |ui| {
            for t in sung {
                if ui.selectable_label(t.name == name, &t.name).clicked() {
                    self.track = Some(t.id.clone());
                }
            }
        });
        ui.separator();
        ui.label(tr!("文字の大きさ"));
        if ui.button("-").clicked() {
            set.size = (set.size / 1.1).max(0.4);
        }
        if ui.button("+").clicked() {
            set.size = (set.size * 1.1).min(2.5);
        }
        ui.separator();
        ui.checkbox(&mut set.bars, tr!("音程バー"));
        ui.checkbox(&mut set.top, tr!("いつも手前に出す"));
        ui.separator();
        ui.label(tr!("背景"));
        egui::ComboBox::from_id_salt("back").width(120.0).selected_text(BACKS.iter().find(|b| b.0 == set.back).map_or("", |b| lemonteavideo_i18n::tr(b.2))).show_ui(ui, |ui| {
            for (b, _, l) in BACKS {
                ui.selectable_value(&mut set.back, b, lemonteavideo_i18n::tr(l));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(tr!("ダブルクリックで全画面")).small().weak()));
    }
}

/// `now` の歌詞と音程バーを描く
fn paint(p: &egui::Painter, area: Rect, lines: &[Line], now: f64, set: &Set) {
    let split = if set.bars { area.top() + area.height() * 0.5 } else { area.top() + area.height() * 0.12 };
    let i = karaoke::line_at(lines, now);
    if set.bars
        && let Some(l) = i.map(|i| &lines[i]).or(lines.last())
    {
        bars(p, Rect::from_min_max(area.min + vec2(0.0, area.height() * 0.08), pos2(area.right(), split)), lines, l, now);
    }
    let Some(i) = i else { return };
    // 2 段に、交互に出す（歌い終わった段に、次の次の行が入る）
    let words = Rect::from_min_max(pos2(area.left(), split), area.max);
    let row = words.height() / 2.0;
    let size = (row * 0.52).min(area.width() * 0.06) * set.size;
    for n in [i, i + 1] {
        let Some(l) = lines.get(n) else { continue };
        let y = words.top() + row * ((n % 2) as f32 + 0.5);
        line(p, pos2(area.center().x, y), area.width() * 0.95, size, l, now);
        // 間奏のあとは、始まる前に拍を数える
        let gap = l.at() - if n == 0 { 0 } else { lines[n - 1].end() };
        let left = (l.at() as f64 - now) / TICKS as f64;
        if n == i && gap >= TICKS * 4 && left > 0.0 && left <= 4.0 {
            let k = left.ceil() as i32;
            for d in 0..k {
                p.circle(pos2(area.center().x + (d as f32 - (k - 1) as f32 / 2.0) * size * 0.5, y - size * 0.85), size * 0.13, GOLD, Stroke::new(size * 0.03, Color32::BLACK));
            }
        }
    }
}

/// 歌詞の 1 行。歌った所まで色を変える
fn line(p: &egui::Painter, at: egui::Pos2, width: f32, size: f32, l: &Line, now: f64) {
    let words = l.words();
    let text: String = words.iter().map(|w| w.0.as_str()).collect();
    if text.is_empty() {
        return;
    }
    let make = |s: f32| p.layout_no_wrap(text.clone(), FontId::proportional(s), Color32::PLACEHOLDER);
    let mut g = make(size);
    if g.size().x > width {
        g = make(size * width / g.size().x);
    }
    let size = size * (width / g.size().x.max(1.0)).min(1.0);
    let pos = at - g.size() / 2.0;
    // 縁取り
    let w = (size * 0.055).max(1.0);
    for k in 0..12 {
        let (s, c) = (k as f32 * std::f32::consts::TAU / 12.0).sin_cos();
        p.galley_with_override_text_color(pos + vec2(c, s) * w, g.clone(), Color32::from_rgb(12, 12, 20));
    }
    p.galley_with_override_text_color(pos, g.clone(), Color32::WHITE);
    let (n, part) = l.sung(now);
    let chars = |k: usize| words.iter().take(k).map(|w| w.0.chars().count()).sum::<usize>();
    let x = |k: usize| g.pos_from_cursor(egui::text::CCursor::new(chars(k))).left();
    let to = x(n) + (x((n + 1).min(words.len())) - x(n)) * part as f32;
    if to > 0.0 {
        let clip = Rect::from_min_max(pos - vec2(w * 2.0, size), pos2(pos.x + to, pos.y + g.size().y + size));
        p.with_clip_rect(clip.intersect(p.clip_rect())).galley_with_override_text_color(pos, g, GOLD);
    }
}

/// 音程バー: 今の行の音を、高さの線の上に並べる
fn bars(p: &egui::Painter, r: Rect, lines: &[Line], l: &Line, now: f64) {
    let keys = |v: &mut dyn Iterator<Item = u8>| v.fold((127u8, 0u8), |a, k| (a.0.min(k), a.1.max(k)));
    let mut range = keys(&mut lines.iter().flat_map(|l| l.notes.iter().map(|n| n.key)));
    // 音域が広い曲は、行ごとに合わせる（細くなりすぎないように）
    if range.1.saturating_sub(range.0) > 26 {
        range = keys(&mut l.notes.iter().map(|n| n.key));
    }
    let (lo, hi) = (range.0 as f32, range.1 as f32);
    let span = (hi - lo + 4.0).max(14.0);
    let low = (lo + hi) / 2.0 - span / 2.0;
    let y = |k: f32| r.bottom() - (k - low) / span * r.height();
    let h = (r.height() / span * 1.1).clamp(5.0, 26.0);
    let (a, b) = (l.at() as f64 - TICKS as f64 * 0.5, l.end() as f64 + TICKS as f64 * 0.5);
    let side = r.width() * 0.03;
    let x = |t: f64| r.left() + side + ((t - a) / (b - a)) as f32 * (r.width() - side * 2.0);
    let mut k = (low / 2.0).ceil() * 2.0;
    while k <= low + span {
        p.hline(r.x_range(), y(k), Stroke::new(1.0, Color32::from_white_alpha(if (k as i32).rem_euclid(12) == 0 { 70 } else { 22 })));
        k += 2.0;
    }
    for n in &l.notes {
        let bar = Rect::from_min_max(pos2(x(n.at as f64), y(n.key as f32) - h / 2.0), pos2((x(n.end as f64) - 1.5).max(x(n.at as f64) + 3.0), y(n.key as f32) + h / 2.0));
        let round = h * 0.35;
        p.rect(bar, round, Color32::from_rgb(120, 130, 165), Stroke::new(1.5, Color32::from_rgb(20, 22, 34)), egui::StrokeKind::Outside);
        if now > n.at as f64 {
            let done = Rect::from_min_max(bar.min, pos2(x(now.min(n.end as f64)).min(bar.right()), bar.bottom()));
            p.with_clip_rect(done.intersect(p.clip_rect())).rect_filled(bar, round, GOLD);
        }
        if !n.text.is_empty() {
            let s = (h * 1.1).clamp(11.0, 24.0);
            let at = pos2(bar.left() + 1.0, bar.top() - 2.0);
            p.text(at + vec2(1.0, 1.0), Align2::LEFT_BOTTOM, n.text.trim(), FontId::proportional(s), Color32::BLACK);
            p.text(at, Align2::LEFT_BOTTOM, n.text.trim(), FontId::proportional(s), Color32::from_gray(235));
        }
    }
    if now >= a && now <= b {
        p.vline(x(now), r.y_range(), Stroke::new(2.0, Color32::from_rgb(255, 110, 90)));
    }
}

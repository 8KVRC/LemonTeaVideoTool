//! 音声だけのファイルの画面: 拡大できる波形を大きく出して、その上で区間を作る・端を動かす。
//!
//! 切り口は `sound_cut`（可逆の形式はサンプル単位。MP3・AAC・Opus は、圧縮したデータのまま、タグでサンプル単位に）。

use super::Doc;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Rect, Sense, Stroke, pos2, vec2};
use lemonteavideo_media::cut::{Segment, StreamKind};
use lemonteavideo_media::sound_cut::{self, Exact, Piece, Sound};
use lemonteavideo_media::wave::{BIN, Loader};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::{fmt_hms_ms, theme::Pal};
use std::path::Path;
use std::sync::Arc;

/// 一番拡大したときの、画面の幅（秒）
const NARROWEST: f64 = 0.002;
/// 区間の端をつかめる幅
const GRIP: f32 = 6.0;
/// 目盛りの高さ
const RULER: f32 = 22.0;

enum Drag {
    /// 新しい区間（始めた所）
    New(f64),
    /// 区間 `i` の端（終わりの側か）
    Edge(usize, bool),
    /// 動かす（始めた所の、見えている範囲の始まりと、ポインター）
    Pan(f64, f32),
}

/// 波形の画面の状態（開いたファイルごと）
pub struct SoundView {
    loaders: Vec<Loader>,
    looks: Vec<Option<Sound>>,
    /// 見えている範囲（全体の時刻。秒）
    view: (f64, f64),
    drag: Option<Drag>,
}

impl SoundView {
    /// 音声だけのファイルなら作る
    pub fn of(d: &Doc, ctx: &egui::Context) -> Option<SoundView> {
        if d.main.iter().any(|s| s.src_size.is_some()) {
            return None;
        }
        let mut loaders = Vec::new();
        let mut looks = Vec::new();
        for s in &d.main {
            let st = s.streams.iter().find(|s| s.kind == StreamKind::Audio)?;
            let look = sound_cut::look(&s.path, st.index).ok();
            let c = ctx.clone();
            loaders.push(Loader::start(&s.path, Some(st.index), st.sample_rate.max(8000), st.channels.max(1) as usize, Arc::new(move || c.request_repaint())));
            looks.push(look);
        }
        Some(SoundView { loaders, looks, view: (0.0, d.duration), drag: None })
    }

    /// 切り口の細かさの説明（`ext` は、書き出す拡張子）
    pub fn precision(&self, ext: &str) -> (String, String) {
        // タグで合わせられるのは、決まった形式に書くときだけ
        let exact = |s: &Sound| if s.exact == Exact::Tagged && sound_cut::tagged_ext(&s.codec) != Some(ext) { Exact::Packets } else { s.exact };
        let worst = self.looks.iter().map(|l| l.as_ref().map(exact)).collect::<Vec<_>>();
        let ms = self.looks.iter().flatten().map(|s| s.packet).fold(0.0, f64::max) * 1000.0;
        if worst.iter().all(|e| *e == Some(Exact::Samples)) {
            return (tr!("切り口: サンプル単位").into(), tr!("可逆の形式なので、切っても、つないでも、音の値は元のままです").into());
        }
        if worst.iter().all(|e| *e == Some(Exact::Tagged)) {
            return (
                tr!("切り口: サンプル単位 (タグで合わせます)").into(),
                tf!("圧縮したデータをそのまま写すので、音は劣化しません。パケット (約 {ms:.0} ミリ秒) の途中で切った所は、鳴らし始める所と終わる所をファイルのタグに書いて合わせます。タグを読まない再生ソフトでは、前後に最大で 0.1 秒ほど余分に鳴ります。\n区間を結合して書き出すときは、つなぎ目がパケットの単位になります"),
            );
        }
        (tf!("切り口: 約 {ms:.0} ミリ秒の単位"), tr!("圧縮したデータをそのまま写すので、音は劣化しません。切り口は、パケットの区切りになります").into())
    }

    /// 全部が同じ深さの可逆の音声なら、その深さ
    pub fn lossless(&self) -> Option<lemonteavideo_media::pcm_reader::PcmSample> {
        let first = self.looks.first()?.as_ref()?.sample?;
        self.looks.iter().all(|l| l.as_ref().is_some_and(|s| s.sample == Some(first))).then_some(first)
    }

    /// 下の帯に、全体の波形と、見えている範囲を描く
    pub fn strip(&self, p: &egui::Painter, rect: Rect, d: &Doc, pal: Pal) {
        let dur = d.duration.max(0.001);
        let x = |t: f64| rect.left() + (t / dur) as f32 * rect.width();
        let c = pal.pick(Color32::from_rgb(82, 128, 104), Color32::from_rgb(110, 165, 135));
        for (k, l) in self.loaders.iter().enumerate() {
            let q = Rect::from_min_max(pos2(x(d.offsets[k]), rect.top() + 2.0), pos2(x(d.offsets[k] + d.main[k].duration), rect.bottom() - 2.0));
            let w = l.wave.read().unwrap();
            lemonteavideo_ui::wave::paint(p, q, &w, 0, (0.0, d.main[k].duration * w.rate as f64), None, 1.0, &|_| c);
        }
        if self.view.1 - self.view.0 < dur * 0.999 {
            let q = Rect::from_min_max(pos2(x(self.view.0), rect.top()), pos2(x(self.view.1).max(x(self.view.0) + 3.0), rect.bottom()));
            p.rect(q, 2.0, pal.veil(26), Stroke::new(1.0, pal.gray(170)), egui::StrokeKind::Inside);
        }
    }

    fn zoom(&mut self, at: f64, k: f64, dur: f64) {
        let (a, b) = self.view;
        let len = ((b - a) * k).clamp(NARROWEST.min(dur), dur);
        let r = if b > a { (at - a) / (b - a) } else { 0.5 };
        let a = (at - len * r).clamp(0.0, dur - len);
        self.view = (a, a + len);
    }

    /// 波形を描いて操作する。移る先の時刻があれば返す
    pub fn show(&mut self, ui: &mut egui::Ui, d: &mut Doc, pos: f64) -> Option<f64> {
        let mut seek = None;
        let area = ui.available_rect_before_wrap();
        let pal = Pal::of(ui);
        let dur = d.duration.max(0.001);
        if self.view.1 > dur + 1e-9 || self.view.1 <= self.view.0 {
            self.view = (0.0, dur);
        }
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        let p = ui.painter_at(area);
        p.rect_filled(area, 0.0, pal.gray(20));
        let r = Rect::from_min_max(pos2(area.left(), area.top() + RULER), area.max);
        let time = |v: (f64, f64), x: f32| v.0 + ((x - r.left()) / r.width().max(1.0)) as f64 * (v.1 - v.0);

        // ホイール: 拡大・縮小（Shift か横のホイールで動かす）
        if let Some(q) = resp.hover_pos() {
            let (dy, dx, shift, z) = ui.input(|i| (i.smooth_scroll_delta().y, i.smooth_scroll_delta().x, i.modifiers.shift, i.zoom_delta()));
            let at = time(self.view, q.x);
            if z != 1.0 {
                self.zoom(at, 1.0 / z as f64, dur);
            } else if dx != 0.0 || shift && dy != 0.0 {
                let by = -((dx + if shift { dy } else { 0.0 }) / r.width()) as f64 * (self.view.1 - self.view.0);
                self.pan(by, dur);
            } else if dy != 0.0 {
                self.zoom(at, 0.995f64.powf(dy as f64), dur);
            }
        }
        // 再生中は、位置を追う
        if d.playing && self.drag.is_none() && (pos < self.view.0 || pos > self.view.1) {
            let len = self.view.1 - self.view.0;
            let a = (if d.reverse { pos - len * 0.95 } else { pos }).clamp(0.0, dur - len);
            self.view = (a, a + len);
        }
        let v = self.view;
        let x = |t: f64| r.left() + ((t - v.0) / (v.1 - v.0)) as f32 * r.width();

        // 区間の端・新しい区間
        let over = |q: egui::Pos2, segs: &[Segment]| segs.iter().enumerate().flat_map(|(i, s)| [(i, false, x(s.start)), (i, true, x(s.end))]).filter(|e| (e.2 - q.x).abs() <= GRIP && r.contains(q)).min_by(|a, b| (a.2 - q.x).abs().total_cmp(&(b.2 - q.x).abs())).map(|e| (e.0, e.1));
        if let Some(q) = resp.hover_pos().filter(|_| self.drag.is_none()) {
            if over(q, &d.segments).is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
        }
        if resp.drag_started() {
            let q = ui.input(|i| i.pointer.press_origin()).unwrap_or(resp.interact_pointer_pos().unwrap_or(area.center()));
            let main = ui.input(|i| i.pointer.primary_down());
            self.drag = Some(match over(q, &d.segments) {
                _ if !main => Drag::Pan(v.0, q.x),
                Some((i, end)) => Drag::Edge(i, end),
                None => Drag::New(time(v, q.x).clamp(0.0, dur)),
            });
        }
        let now = ui.input(|i| i.pointer.latest_pos()).map(|q| time(v, q.x).clamp(0.0, dur));
        let mut fresh = None;
        match (&self.drag, now) {
            (Some(Drag::New(a)), Some(t)) => fresh = Some(Segment { start: a.min(t), end: a.max(t) }),
            (Some(Drag::Edge(i, end)), Some(t)) => {
                if let Some(s) = d.segments.get_mut(*i) {
                    if *end {
                        s.end = t.max(s.start + 1e-3).min(dur);
                    } else {
                        s.start = t.min(s.end - 1e-3).max(0.0);
                    }
                }
            }
            (Some(Drag::Pan(a, from)), _) => {
                let q = ui.input(|i| i.pointer.latest_pos()).map_or(*from, |q| q.x);
                let by = a - ((q - from) / r.width()) as f64 * (v.1 - v.0) - v.0;
                self.pan(by, dur);
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            _ => {}
        }
        if resp.drag_stopped() {
            if let Some(s) = fresh.take().filter(|s| (x(s.end) - x(s.start)) > 3.0 && s.end - s.start >= 1e-3) {
                seek = Some(s.start);
                d.segments.push(s);
            }
            d.segments.sort_by(|a, b| a.start.total_cmp(&b.start));
            self.drag = None;
        }
        if resp.clicked() {
            seek = resp.interact_pointer_pos().map(|q| time(v, q.x).clamp(0.0, dur));
        }

        // 波形（選んだ区間は明るく）
        let inside = |t: f64| d.segments.iter().chain(&fresh).any(|s| s.start <= t && t < s.end);
        for s in d.segments.iter().chain(&fresh) {
            let q = Rect::from_min_max(pos2(x(s.start), r.top()), pos2(x(s.end), r.bottom()));
            p.rect_filled(q, 0.0, pal.pick_rgba([70, 140, 255, 46], [60, 130, 240, 40]));
        }
        let (on, off) = (pal.pick(Color32::from_rgb(130, 190, 255), Color32::from_rgb(25, 95, 200)), pal.pick(Color32::from_rgb(96, 170, 126), Color32::from_rgb(60, 140, 96)));
        for (k, l) in self.loaders.iter().enumerate() {
            let o = d.offsets[k];
            let len = d.main[k].duration;
            let (a, b) = (v.0.max(o), v.1.min(o + len));
            if a >= b {
                continue;
            }
            let w = l.wave.read().unwrap();
            let rate = w.rate as f64;
            let (from, to) = ((a - o) * rate, (b - o) * rate);
            let q = Rect::from_min_max(pos2(x(a), r.top()), pos2(x(b), r.bottom()));
            let fine = (to - from) / ((q.width() * p.pixels_per_point()) as f64) < BIN as f64;
            let detail = if fine { l.detail(from.floor() as i64 - 1, to.ceil() as i64 + 1) } else { None };
            let h = q.height() / w.channels as f32;
            for c in 0..w.channels {
                let lane = Rect::from_min_size(pos2(q.left(), q.top() + h * c as f32), vec2(q.width(), h));
                p.line_segment([lane.left_center(), lane.right_center()], Stroke::new(1.0, pal.gray(52)));
                if c > 0 {
                    p.line_segment([lane.left_top(), lane.right_top()], Stroke::new(1.0, pal.gray(44)));
                }
                lemonteavideo_ui::wave::paint(&p, lane.shrink2(vec2(0.0, 6.0)), &w, c, (from, to), detail.as_deref(), 1.0, &|s| if inside(o + s / rate) { on } else { off });
            }
            if k > 0 {
                p.line_segment([pos2(x(o), r.top()), pos2(x(o), r.bottom())], Stroke::new(1.0, pal.warn()));
            }
            if let Some(e) = l.error.lock().unwrap().as_ref() {
                p.text(q.center(), Align2::CENTER_CENTER, tf!("波形を読めません: {e}"), FontId::proportional(14.0), pal.warn());
            }
        }
        // 区間の端・開始点・再生位置
        for (i, s) in d.segments.iter().enumerate() {
            for t in [s.start, s.end] {
                p.line_segment([pos2(x(t), r.top()), pos2(x(t), r.bottom())], Stroke::new(1.5, on));
            }
            if x(s.end) - x(s.start).max(r.left()) > 26.0 && x(s.start) < r.right() {
                p.text(pos2(x(s.start).max(r.left()) + 6.0, r.top() + 4.0), Align2::LEFT_TOP, i + 1, FontId::proportional(13.0), on);
            }
        }
        if let Some(t) = d.pending_in {
            p.line_segment([pos2(x(t), r.top()), pos2(x(t), r.bottom())], Stroke::new(2.0, pal.ok()));
        }
        ruler(&p, Rect::from_min_max(area.min, pos2(area.right(), r.top())), v, pal);
        p.line_segment([pos2(x(pos), area.top()), pos2(x(pos), r.bottom())], Stroke::new(1.5, pal.gray(255)));
        // 使い方・全体に戻す
        p.text(area.left_bottom() + vec2(10.0, -8.0), Align2::LEFT_BOTTOM, tr!("ドラッグで区間を作る ・ 端のドラッグで直す ・ クリックで移動 ・ ホイールで拡大 ・ 右ドラッグで動かす"), FontId::proportional(12.0), pal.text_weak());
        if v.1 - v.0 < dur * 0.999 {
            let q = Rect::from_min_size(pos2(area.right() - 40.0, r.top() + 6.0), vec2(32.0, 28.0));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(q));
            if icons::button(&mut inner, Icon::ZoomFit, false, tr!("全体を表示")).clicked() {
                self.view = (0.0, dur);
            }
        }
        seek
    }

    fn pan(&mut self, by: f64, dur: f64) {
        let len = self.view.1 - self.view.0;
        let a = (self.view.0 + by).clamp(0.0, dur - len);
        self.view = (a, a + len);
    }

    /// 自己テスト: `at` のまわりを拡大する
    pub fn look_at(&mut self, at: f64, width: f64, dur: f64) {
        let len = width.min(dur);
        let a = (at - len / 2.0).clamp(0.0, dur - len);
        self.view = (a, a + len);
    }
}

/// 時刻の目盛り
fn ruler(p: &egui::Painter, r: Rect, v: (f64, f64), pal: Pal) {
    p.rect_filled(r, 0.0, pal.gray(28));
    let per = (v.1 - v.0) / r.width().max(1.0) as f64;
    // 文字が重ならない間隔の、切りのよい数
    let step = [0.0001, 0.0002, 0.0005, 0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0].into_iter().find(|s| s / per >= 86.0).unwrap_or(7200.0);
    let mut k = (v.0 / step).floor() as i64;
    while k as f64 * step <= v.1 {
        let t = k as f64 * step;
        let x = r.left() + ((t - v.0) / per) as f32;
        p.line_segment([pos2(x, r.bottom() - 6.0), pos2(x, r.bottom())], Stroke::new(1.0, pal.gray(110)));
        if t >= 0.0 {
            // ミリ秒より細かい目盛りは、0.1 ミリ秒まで
            let fine = (t * 1e4).round() as i64;
            let text = if step < 0.001 { format!("{}{}", fmt_hms_ms((fine / 10) as f64 / 1e3), fine % 10) } else { fmt_hms_ms(t) };
            p.text(pos2(x + 3.0, r.top() + 3.0), Align2::LEFT_TOP, text, FontId::monospace(10.5), pal.gray(150));
        }
        k += 1;
    }
}

/// 書き出しの計画の 1 つのファイルを、音声だけの切り出し（`sound_cut`）で書けるなら、その形に
pub fn pieces(list: &[Vec<lemonteavideo_media::cut::CutInput>], output: &Path) -> Option<Vec<Piece>> {
    let v = list
        .iter()
        .map(|inputs| match inputs.as_slice() {
            [i] if i.maps.len() == 1 => Some(Piece { path: i.path.clone(), stream: i.maps[0], start: i.start, end: i.end }),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    sound_cut::can(&v, output).then_some(v)
}

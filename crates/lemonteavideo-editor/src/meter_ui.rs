//! タイムラインの右側: 再生中の音量のゲージ（チャンネルごとのトゥルーピーク (dBTP。オーバーサンプリングしてサンプルの間の山まで測る。`TimelineAudio::take_peaks`)。タイムラインのチャンネルの数だけ棒を並べる）と、再生の音量のバー（プレビューだけ。書き出しには影響しない）。
//! ゲージは再生の音量を掛ける前の値（書き出しと同じ大きさ。ただし書き出しの「全体のラウドネスを揃える」のゲインは書き出しにしか掛からないので含まない）を表す。
//! 上の切り替えで、ゲージをラウドネスメーター（モーメンタリー M・ショートターム S の棒、統合・ラウドネスレンジ・トゥルーピークの値）にできる。
//! ラウドネスは等倍で鳴らした音（再生の音量を掛ける前）を測る（`TimelineAudio::set_loudness_tap`、`lemonteavideo_render::loudness::LiveLoudness`）。
//! 一番下に、書き出しの設定の「ピークを抑える」（タイムラインの設定）と同じ項目。プレビューの最後のリミッターもこれに従う。

use crate::state::Doc;
use eframe::egui::{self, Color32, FontId, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use lemonteavideo_ui::theme::Pal;

/// ゲージの下端と上端（dBTP）
const MIN_DB: f32 = -60.0;
const MAX_DB: f32 = 6.0;
/// 再生の音量のバーの範囲（dB）。下端は無音。上端は 0 dB（バーの上端はゲージの 0 dB の高さ）。
/// 目盛りはゲージと違い、上ほど細かい（`volume_pos`）
const VOL_MIN_DB: f32 = MIN_DB;
const VOL_MAX_DB: f32 = 0.0;
/// ゲージが下がる速さ（dB / 秒）
const FALL_DB_PER_SEC: f32 = 24.0;
/// ピークの線を残す時間（秒）
const HOLD_SECS: f64 = 1.5;

/// ラウドネスメーターの目盛りの下端と上端（LUFS）
const L_MIN: f32 = -60.0;
const L_MAX: f32 = 0.0;
/// 音が来なくなってから M・S の棒を消すまでの時間（秒）
const LOUD_IDLE_SECS: f64 = 0.5;

/// ステレオまでの幅
pub const WIDTH: f32 = 104.0;

/// ゲージの欄の幅（チャンネルが多いと棒の分だけ広げる。ラウドネスメーターは M・S の 2 本）
pub fn width(doc: &Doc, loudness: bool) -> f32 {
    if loudness {
        return WIDTH;
    }
    WIDTH.max(60.0 + 9.0 * channel_names(doc).len() as f32)
}

/// 鳴らす音のチャンネルの名前（タイムラインの設定から。鳴らしている音の並びは再生を始めるまでステレオのままなので使わない:
/// 使うと再生を始めたときにゲージの幅 (`width`) が変わってパネルが揺れる）
fn channel_names(doc: &Doc) -> &'static [&'static str] {
    lemonteavideo_render::mixer::mix_layout(&doc.editor.project, &doc.seq_id).channel_names()
}

pub struct MeterUi {
    /// 最後にメーターを描いたフレームの番号（`apply_hidden`）
    drawn_frame: u64,
    /// 表示中のチャンネルごとの値（dB）
    level: [f32; 8],
    /// ピークの線（dB と、その値になった時刻）
    hold: [(f32, f64); 8],
    /// 再生を始めてから一番大きかった値（dB）。クリックで消す
    max: Option<f32>,
    /// ラウドネスの計測（測り始めてからの分。統合の値をクリックで測り直す）
    loud: Option<lemonteavideo_render::loudness::LiveLoudness>,
    /// 測っているタイムライン（変わったら測り直す）
    loud_seq: String,
    /// 最後に音が来た時刻
    loud_last: f64,
}

impl Default for MeterUi {
    fn default() -> Self {
        MeterUi { drawn_frame: 0, level: [MIN_DB - 1.0; 8], hold: [(MIN_DB - 1.0, 0.0); 8], max: None, loud: None, loud_seq: String::new(), loud_last: f64::NEG_INFINITY }
    }
}

/// 秒を 分:秒 に
fn mmss(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// 再生の音量 (dB) → 倍率。下端は無音
fn gain_of(db: f32) -> f32 {
    if db <= VOL_MIN_DB { 0.0 } else { 10f32.powf(db / 20.0) }
}

/// 再生の音量 (dB) → バーの位置 (0 = 下端、1 = 上端)。dB を等間隔に並べると、よく使う 0〜-20 dB が上の 3 分の 1 に詰まって
/// 少し動かしただけで大きく変わるので、位置の 2 乗を倍率にする (真ん中で -12 dB、4 分の 1 で -24 dB)
fn volume_pos(db: f32) -> f32 {
    if db <= VOL_MIN_DB { 0.0 } else { 10f32.powf(db.min(VOL_MAX_DB) / 40.0) }
}

/// バーの位置 → 再生の音量 (dB。0.5 dB 刻み)
fn volume_at(pos: f32) -> f32 {
    if pos <= 0.0 { VOL_MIN_DB } else { ((40.0 * pos.min(1.0).log10()) * 2.0).round().max(VOL_MIN_DB * 2.0) / 2.0 }
}

fn to_db(a: f32) -> f32 {
    if a <= 1e-6 { f32::NEG_INFINITY } else { 20.0 * a.log10() }
}

fn color_of(db: f32) -> Color32 {
    if db > 0.0 {
        Color32::from_rgb(235, 60, 60)
    } else if db > -6.0 {
        Color32::from_rgb(240, 170, 50)
    } else if db > -18.0 {
        Color32::from_rgb(220, 215, 70)
    } else {
        Color32::from_rgb(80, 200, 110)
    }
}

impl MeterUi {
    /// 再生を始めてから一番大きかった値（dBTP。自己テスト用）
    pub fn max_db(&self) -> Option<f32> {
        self.max
    }

    /// 鳴らした音をラウドネスの計測に足す
    fn feed_loudness(&mut self, doc: &Doc, now: f64) {
        let Some(a) = &doc.audio else { return };
        let (layout, s) = a.take_tap();
        let rate = a.sample_rate();
        let stale = self.loud.as_ref().is_none_or(|m| m.rate() != rate || (!s.is_empty() && m.layout() != layout));
        if self.loud_seq != doc.seq_id || stale {
            self.loud_seq = doc.seq_id.clone();
            self.loud = lemonteavideo_render::loudness::LiveLoudness::new(if s.is_empty() { a.layout() } else { layout }, rate).ok();
        }
        if !s.is_empty() {
            if let Some(m) = self.loud.as_mut() {
                m.push(&s);
            }
            self.loud_last = now;
        }
    }

    /// メーターを描いていないフレーム: 再生の音量と「ピークを抑える」だけを音の出力へ渡す
    pub fn apply_hidden(&mut self, doc: &Doc, volume_db: f32, frame: u64) {
        if self.drawn_frame + 1 >= frame {
            return;
        }
        if let Some(a) = &doc.audio {
            a.set_volume(gain_of(volume_db.clamp(VOL_MIN_DB, VOL_MAX_DB)));
            a.set_output_limit(doc.seq().settings.loudness.peak_db);
        }
    }

    /// `volume_db` は再生の音量、`loudness` はラウドネスメーターにするか（どちらも環境設定に保存する値）。変え終えたら true
    pub fn ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, volume_db: &mut f32, loudness: &mut bool, apply_volume: bool) -> bool {
        self.drawn_frame = ui.ctx().cumulative_frame_nr();
        let now = ui.input(|i| i.time);
        let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.2);
        let names = channel_names(doc);
        let n = names.len().min(8);
        let mut peaks = doc.audio.as_ref().map(|a| a.take_peaks()).unwrap_or_default();
        peaks.resize(n, 0.0);
        // 前の版で 0 dB より上にしていた値は 0 dB に
        *volume_db = volume_db.clamp(VOL_MIN_DB, VOL_MAX_DB);
        let mut volume_changed = false;
        if let Some(a) = &doc.audio {
            if apply_volume {
                // 出力の側で音量を変えるとき (WASAPI 共有モードは Windows の音量ミキサーのこのアプリの音量): ミキサーで変えられたら、バーもそれに合わせる
                if let Some(g) = a.output_volume_changed() {
                    // 丸めない (丸めた値を送り返すと、ミキサーで決めた音量が少しずれる)
                    *volume_db = if g <= 10f32.powf(VOL_MIN_DB / 20.0) { VOL_MIN_DB } else { (20.0 * g.log10()).clamp(VOL_MIN_DB, VOL_MAX_DB) };
                    volume_changed = true;
                }
                a.set_volume(gain_of(*volume_db));
            }
            a.set_output_limit(doc.seq().settings.loudness.peak_db);
            a.set_loudness_tap(*loudness);
        }
        if *loudness {
            self.feed_loudness(doc, now);
            if now - self.loud_last < LOUD_IDLE_SECS + 0.1 {
                ui.ctx().request_repaint();
            }
        }
        for i in 0..n {
            let db = to_db(peaks[i]).max(MIN_DB - 1.0);
            self.level[i] = db.max(self.level[i] - FALL_DB_PER_SEC * dt);
            if db >= self.hold[i].0 || now - self.hold[i].1 > HOLD_SECS {
                self.hold[i] = (db.max(self.level[i]), now);
            }
            if db > MIN_DB {
                self.max = Some(self.max.map_or(db, |m| m.max(db)));
            }
        }
        // 今はないチャンネル（5.1 からステレオに替えたときなど）は下げておく（残すと描き直しが止まらない）
        self.level[n..].fill(MIN_DB - 1.0);
        self.hold[n..].fill((MIN_DB - 1.0, now));
        if self.level.iter().any(|l| *l > MIN_DB) || self.hold.iter().any(|h| h.0 > MIN_DB) {
            ui.ctx().request_repaint();
        }

        let full = ui.available_rect_before_wrap();
        let painter = ui.painter_at(full);
        let pal = Pal::of(ui);
        painter.rect_filled(full, 0.0, pal.gray(26));
        // 一番上: ピーク / ラウドネスの切り替え
        let mut done = volume_changed;
        let sw = Rect::from_min_size(full.min + vec2(4.0, 4.0), vec2(full.width() - 8.0, 15.0));
        painter.rect_filled(sw, 3.0, pal.gray(16));
        for (i, (label, on, tip)) in [
            (tr!("ピーク"), false, tr!("チャンネルごとのトゥルーピーク (dBTP) のゲージ。オーバーサンプリングして、サンプルの間の山まで測ります")),
            (tr!("ラウドネス"), true, tr!("ラウドネスメーター (LUFS): M はモーメンタリー (0.4 秒)、S はショートターム (3 秒)。上の値は測り始めてからの統合ラウドネスなど")),
        ]
        .into_iter()
        .enumerate()
        {
            let w = sw.width() * if i == 0 { 0.42 } else { 0.58 };
            let x = if i == 0 { sw.left() } else { sw.right() - w };
            let r = Rect::from_min_size(pos2(x, sw.top()), vec2(w, sw.height()));
            let sel = *loudness == on;
            let resp = ui.interact(r, egui::Id::unique(("meter-mode", i)), Sense::click()).on_hover_text(tip);
            if sel {
                painter.rect_filled(r.shrink(1.0), 2.5, pal.gray(70));
            } else if resp.hovered() {
                painter.rect_filled(r.shrink(1.0), 2.5, pal.gray(40));
            }
            painter.text(r.center(), egui::Align2::CENTER_CENTER, label, FontId::proportional(9.5), if sel { pal.gray(235) } else { pal.gray(140) });
            if resp.clicked() && !sel {
                *loudness = on;
                done = true;
            }
        }
        if *loudness {
            return self.loudness_ui(ui, doc, volume_db, full, sw.bottom()) | done;
        }
        // 上: 最大値（クリックで消す）
        let top = Rect::from_min_size(pos2(full.left() + 4.0, sw.bottom() + 4.0), vec2(full.width() - 8.0, 18.0));
        let (txt, col) = match self.max {
            Some(m) if m > 0.0 => (format!("{m:+.1} dBTP"), Color32::from_rgb(235, 60, 60)),
            Some(m) => (format!("{m:.1} dBTP"), pal.gray(210)),
            None => ("-∞".to_string(), pal.gray(120)),
        };
        painter.rect_filled(top, 3.0, pal.gray(16));
        painter.text(top.center(), egui::Align2::CENTER_CENTER, txt, FontId::monospace(11.0), col);
        let r = ui.interact(top, egui::Id::unique("meter-max"), Sense::click()).on_hover_text(tr!("再生した音の一番大きいトゥルーピーク (dBTP)。0 を超えると赤。クリックで消す"));
        if r.clicked() {
            self.max = None;
        }

        // 下: 再生の音量の値と「ピークを抑える」
        let area = Rect::from_min_max(pos2(full.left() + 4.0, top.bottom() + 8.0), pos2(full.right() - 4.0, full.bottom() - BOTTOM_H));
        if area.height() < 30.0 {
            return done;
        }
        // ゲージ: 目盛り | チャンネルの棒 | 音量のバー
        let scale_w = 22.0;
        let (bar_w, gap) = if n <= 2 { (10.0, 2.0) } else { (7.0, 2.0) };
        let bars_w = n as f32 * bar_w + (n as f32 - 1.0) * gap;
        let meter_l = area.left() + scale_w;
        let y_of = |db: f32| area.bottom() - (db.clamp(MIN_DB, MAX_DB) - MIN_DB) / (MAX_DB - MIN_DB) * area.height();
        for db in [6.0, 0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0f32] {
            let y = y_of(db);
            painter.line_segment([pos2(meter_l - 3.0, y), pos2(meter_l + bars_w + 3.0, y)], Stroke::new(1.0, pal.gray(if db == 0.0 { 110 } else { 55 })));
            painter.text(pos2(meter_l - 5.0, y), egui::Align2::RIGHT_CENTER, format!("{}", db as i32), FontId::proportional(9.0), pal.gray(140));
        }
        let label_size = if n <= 2 { 9.0 } else { 6.5 };
        for i in 0..n {
            let x0 = meter_l + i as f32 * (bar_w + gap);
            let bar = Rect::from_min_max(pos2(x0, area.top()), pos2(x0 + bar_w, area.bottom()));
            painter.rect_filled(bar, 1.0, pal.gray(12));
            // 色の区切りごとに塗る
            let lv = self.level[i];
            if lv > MIN_DB {
                for (lo, hi) in [(MIN_DB, -18.0), (-18.0, -6.0), (-6.0, 0.0), (0.0, MAX_DB)] {
                    if lv <= lo {
                        break;
                    }
                    let seg = Rect::from_min_max(pos2(x0, y_of(lv.min(hi))), pos2(x0 + bar_w, y_of(lo)));
                    painter.rect_filled(seg, 0.0, color_of((lo + hi) / 2.0));
                }
            }
            let h = self.hold[i].0;
            if h > MIN_DB {
                let y = y_of(h);
                painter.line_segment([pos2(x0, y), pos2(x0 + bar_w, y)], Stroke::new(2.0, color_of(h)));
            }
            // 名前が重ならないよう、多いときは上下に互い違いに
            let ly = area.bottom() + match (n > 4, i % 2) { (true, 1) => 12.5, (true, _) => 5.0, _ => 7.0 };
            painter.text(pos2(bar.center().x, ly), egui::Align2::CENTER_CENTER, names[i], FontId::proportional(label_size), pal.gray(140));
        }
        let what = if n == 2 { tr!("左右").to_string() } else { tf!("{} の各チャンネル", names.join(" ")) };
        ui.interact(Rect::from_min_max(pos2(meter_l, area.top()), pos2(meter_l + bars_w, area.bottom())), egui::Id::unique("meter-bars"), Sense::hover())
            .on_hover_text(tf!("再生中の音量 ({what}のトゥルーピーク、dBTP)。書き出しと同じ大きさで、右の「再生の音量」には左右されません\n書き出しの「全体のラウドネスを揃える」がオンなら、書き出しではそのゲインが掛かってからピークを抑えるので、ここより大きく (または小さく) なります"));
        done | volume_and_limit(ui, doc, volume_db, full, area, meter_l + bars_w + 16.0)
    }

    /// ラウドネスメーター: 上に統合 (クリックで測り直す)・ラウドネスレンジ・トゥルーピーク、M と S の棒
    fn loudness_ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, volume_db: &mut f32, full: Rect, y0: f32) -> bool {
        let now = ui.input(|i| i.time);
        let pal = Pal::of(ui);
        let painter = ui.painter_at(full);
        let target = doc.seq().settings.loudness.target_lufs.map(|v| v as f32);
        let live = now - self.loud_last < LOUD_IDLE_SECS;
        let (m, s, i, lra, tp, secs) = match &self.loud {
            Some(l) => (l.momentary().filter(|_| live), l.short_term().filter(|_| live), l.integrated(), l.range(), l.true_peak_db(), l.seconds()),
            None => (None, None, None, None, None, 0.0),
        };
        // 統合ラウドネス（クリックで測り直す）
        let top = Rect::from_min_size(pos2(full.left() + 4.0, y0 + 4.0), vec2(full.width() - 8.0, 18.0));
        painter.rect_filled(top, 3.0, pal.gray(16));
        let (txt, col) = match i {
            Some(v) => (format!("I {v:.1}"), target.map_or(pal.gray(210), |t| if (v as f32 - t).abs() <= 1.0 { Color32::from_rgb(80, 200, 110) } else if (v as f32) > t { Color32::from_rgb(240, 170, 50) } else { pal.gray(210) })),
            None => ("I -∞".to_string(), pal.gray(120)),
        };
        painter.text(top.center(), egui::Align2::CENTER_CENTER, txt, FontId::monospace(11.0), col);
        let tgt = target.map(|t| tf!("\n目標 {t:.1} LUFS (タイムラインの設定の「全体のラウドネスを揃える」)")).unwrap_or_default();
        let r = ui.interact(top, egui::Id::unique("meter-integrated"), Sense::click()).on_hover_text(tf!(
            "統合ラウドネス (LUFS)。測り始めてから等倍で鳴らした音全体 (測った長さ {})。書き出しと同じ大きさで、「再生の音量」には左右されません{tgt}\nクリックで測り直す",
            mmss(secs)
        ));
        if r.clicked() {
            self.loud = None;
            self.loud_last = f64::NEG_INFINITY;
        }
        // ラウドネスレンジとトゥルーピーク
        let info = Rect::from_min_size(pos2(full.left() + 2.0, top.bottom() + 2.0), vec2(full.width() - 4.0, 13.0));
        let lra_t = lra.map_or("LRA -".to_string(), |v| format!("LRA {v:.1}"));
        let (tp_t, tp_c) = match tp {
            Some(v) if v > 0.0 => (format!("TP {v:+.1}"), Color32::from_rgb(235, 60, 60)),
            Some(v) if v > -1.0 => (format!("TP {v:.1}"), Color32::from_rgb(240, 170, 50)),
            Some(v) => (format!("TP {v:.1}"), pal.gray(170)),
            None => ("TP -∞".to_string(), pal.gray(120)),
        };
        painter.text(pos2(info.left() + 1.0, info.center().y), egui::Align2::LEFT_CENTER, lra_t, FontId::proportional(9.0), pal.gray(170));
        painter.text(pos2(info.right() - 1.0, info.center().y), egui::Align2::RIGHT_CENTER, tp_t, FontId::proportional(9.0), tp_c);
        ui.interact(info, egui::Id::unique("meter-lra-tp"), Sense::hover())
            .on_hover_text(tr!("LRA: ラウドネスレンジ (LU。音の大きさの幅)、TP: トゥルーピークの最大 (dBTP。-1 を超えると橙、0 を超えると赤)。どちらも測り始めてから"));

        let area = Rect::from_min_max(pos2(full.left() + 4.0, info.bottom() + 6.0), pos2(full.right() - 4.0, full.bottom() - BOTTOM_H));
        if area.height() < 30.0 {
            return false;
        }
        let scale_w = 22.0;
        let (bar_w, gap) = (10.0, 2.0);
        let bars_w = 2.0 * bar_w + gap;
        let meter_l = area.left() + scale_w;
        let y_of = |v: f32| area.bottom() - (v.clamp(L_MIN, L_MAX) - L_MIN) / (L_MAX - L_MIN) * area.height();
        for v in [0.0, -6.0, -12.0, -18.0, -24.0, -36.0, -48.0, -60.0f32] {
            let y = y_of(v);
            painter.line_segment([pos2(meter_l - 3.0, y), pos2(meter_l + bars_w + 3.0, y)], Stroke::new(1.0, pal.gray(55)));
            painter.text(pos2(meter_l - 5.0, y), egui::Align2::RIGHT_CENTER, format!("{}", v as i32), FontId::proportional(9.0), pal.gray(140));
        }
        for (k, (name, v)) in [("M", m), ("S", s)].into_iter().enumerate() {
            let x0 = meter_l + k as f32 * (bar_w + gap);
            let bar = Rect::from_min_max(pos2(x0, area.top()), pos2(x0 + bar_w, area.bottom()));
            painter.rect_filled(bar, 1.0, pal.gray(12));
            if let Some(v) = v.map(|v| v as f32).filter(|v| *v > L_MIN) {
                // 目標があれば、目標の ±1 LU を超えた分を橙に
                let split = target.map_or(L_MAX, |t| t + 1.0);
                painter.rect_filled(Rect::from_min_max(pos2(x0, y_of(v.min(split))), pos2(x0 + bar_w, area.bottom())), 0.0, Color32::from_rgb(80, 200, 110));
                if v > split {
                    painter.rect_filled(Rect::from_min_max(pos2(x0, y_of(v)), pos2(x0 + bar_w, y_of(split))), 0.0, Color32::from_rgb(240, 170, 50));
                }
            }
            painter.text(pos2(bar.center().x, area.bottom() + 7.0), egui::Align2::CENTER_CENTER, name, FontId::proportional(9.0), pal.gray(140));
        }
        // 目標の線
        if let Some(t) = target {
            let y = y_of(t);
            painter.line_segment([pos2(meter_l - 3.0, y), pos2(meter_l + bars_w + 3.0, y)], Stroke::new(1.5, pal.accent()));
        }
        let fmt = |v: Option<f64>| v.map_or("-∞".to_string(), |v| format!("{v:.1}"));
        ui.interact(Rect::from_min_max(pos2(meter_l, area.top()), pos2(meter_l + bars_w, area.bottom())), egui::Id::unique("meter-loud-bars"), Sense::hover()).on_hover_text(tf!(
            "M (モーメンタリー、0.4 秒) {} LUFS\nS (ショートターム、3 秒) {} LUFS\n等倍で再生している間だけ測ります{}",
            fmt(m),
            fmt(s),
            target.map(|t| tf!("\n線は目標 ({t:.1} LUFS)。目標 +1 LU を超えた分は橙")).unwrap_or_default()
        ));
        volume_and_limit(ui, doc, volume_db, full, area, meter_l + bars_w + 16.0)
    }
}

/// 下の欄（再生の音量の値と「ピークを抑える」）の高さ
const BOTTOM_H: f32 = 84.0;

/// 再生の音量のバー（つまみ。`fx` が中心）と、その値・「ピークを抑える」。音量を変え終えたら true
fn volume_and_limit(ui: &mut egui::Ui, doc: &mut Doc, volume_db: &mut f32, full: Rect, area: Rect, fx: f32) -> bool {
    let pal = Pal::of(ui);
    let painter = ui.painter_at(full);
    let bottom_h = BOTTOM_H;
    {
        // 音量のバー（つまみ）。上端 (0 dB) はゲージの 0 dB の高さ (ラウドネスメーターのときも同じ高さ)。目盛りはバーの右に出す
        let top = area.bottom() - (VOL_MAX_DB - MIN_DB) / (MAX_DB - MIN_DB) * area.height();
        let span = area.bottom() - top;
        let track = Rect::from_min_max(pos2(fx - 2.0, top), pos2(fx + 2.0, area.bottom()));
        let vy_of = |db: f32| area.bottom() - volume_pos(db) * span;
        let hit = Rect::from_min_max(pos2(fx - 12.0, top - 6.0), pos2((fx + 14.0).min(full.right()), area.bottom() + 6.0));
        let resp = ui.interact(hit, egui::Id::unique("monitor-volume"), Sense::click_and_drag());
        let mut done = false;
        if let (true, Some(p)) = (resp.dragged() || resp.clicked(), resp.interact_pointer_pos()) {
            *volume_db = volume_at((area.bottom() - p.y) / span);
        }
        done |= resp.drag_stopped() || resp.clicked();
        let active = resp.hovered() || resp.dragged();
        painter.rect_filled(track, 2.0, pal.gray(50));
        for db in [0.0, -6.0, -12.0, -24.0, -40.0f32] {
            let y = vy_of(db);
            painter.line_segment([pos2(fx + 4.0, y), pos2(fx + 9.0, y)], Stroke::new(1.0, pal.gray(if db == 0.0 { 110 } else { 70 })));
            painter.text(pos2(fx + 11.0, y), egui::Align2::LEFT_CENTER, format!("{}", db as i32), FontId::proportional(8.0), pal.gray(130));
        }
        let ky = vy_of(*volume_db);
        let knob = Rect::from_center_size(pos2(fx, ky), vec2(18.0, 9.0));
        painter.rect_filled(knob, 2.0, if active { pal.accent() } else { pal.gray(190) });
        painter.rect_stroke(knob, 2.0, Stroke::new(1.0, pal.gray(30)), StrokeKind::Inside);
        let mixer = doc.audio.as_ref().is_some_and(|a| a.volume_in_output());
        let resp = resp.on_hover_text(if mixer {
            tr!("再生の音量 (プレビューだけ。書き出しには影響しません)。ドラッグで変える。上端が 0 dB (等倍)\nWindows の音量ミキサーのこのアプリの音量を変えます (音のサンプルはそのまま。ミキサーで変えるとこのバーも動きます)")
        } else {
            tr!("再生の音量 (プレビューだけ。書き出しには影響しません)。ドラッグで変える。上端が 0 dB (等倍)")
        });

        // 下: 音量の値
        let vb = Rect::from_min_max(pos2(full.left() + 4.0, full.bottom() - bottom_h + 14.0), pos2(full.right() - 4.0, full.bottom() - bottom_h + 34.0));
        let vt = if *volume_db <= VOL_MIN_DB { tr!("再生 ミュート").to_string() } else { tf!("再生 {:+.1} dB", volume_db) };
        painter.text(vb.center(), egui::Align2::CENTER_CENTER, vt, FontId::proportional(10.5), if *volume_db == 0.0 { pal.gray(150) } else { pal.info() });
        let _ = resp;

        // 一番下: ピークを抑える（書き出しの設定と同じ値。タイムラインの設定に保存）
        let mut st = doc.seq().settings.clone();
        let before = st.loudness;
        let l = &mut st.loudness;
        let mut on = l.peak_db.is_some();
        let mut v = l.peak_db.unwrap_or(lemonteavideo_core::DEFAULT_PEAK_DB);
        let cb = Rect::from_min_max(pos2(full.left() + 1.0, full.bottom() - bottom_h + 36.0), pos2(full.right() - 1.0, full.bottom() - bottom_h + 58.0));
        // ビットパーフェクトのタイムラインでは使えない (音が変わる): 暗くして押せなくする (前から入っていたものは外せる。書き出しの設定と同じ)
        let bp = doc.is_bitperfect(&doc.seq_id);
        let locked = bp && !on;
        let bp_tip = tr!("ビットパーフェクトのタイムラインでは使えません (素材の音のまま書き出します)");
        let cb_resp = ui.scope(|ui| {
            ui.spacing_mut().icon_spacing = 2.0;
            // 明るいテーマでは枠がないと背景に溶けるので、線を引く
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, pal.gray(100));
            // 枠からはみ出して求める大きさ (パネルの幅) が変わらないよう、入らない分は省く
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.add_enabled_ui(!locked, |ui| ui.put(cb, egui::Checkbox::new(&mut on, egui::RichText::new(tr!("ピークを抑える")).size(10.0)))).inner
        })
        .inner;
        if locked {
            cb_resp.on_disabled_hover_text(bp_tip);
        } else {
            cb_resp.on_hover_text(tr!("書き出しの設定の「ピークを抑える」と同じです。オンなら、プレビューでも再生の音量を掛けた後の最後にリミッターを掛けて、この値 (トゥルーピーク、dBTP。上のゲージと同じ測り方) を超えないようにします\nオフなら掛けないので、音量を上げすぎて割れたことに気づけます (0 を超えると上の値が赤くなります)"));
        }
        let dv = Rect::from_min_max(pos2(full.left() + 14.0, full.bottom() - bottom_h + 60.0), pos2(full.right() - 14.0, full.bottom() - 4.0));
        ui.add_enabled_ui(on, |ui| {
            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, pal.gray(100));
            ui.put(dv, crate::edit_widgets::value(&mut v, lemonteavideo_core::PEAK_DB_RANGE).speed(0.1).max_decimals(1).suffix(" dB"))
        });
        l.peak_db = on.then_some(v);
        if locked {
            // 暗転: 項目の上に背景の色を重ねる
            painter.rect_filled(Rect::from_min_max(cb.min, dv.max), 3.0, pal.gray(26).gamma_multiply(0.78));
            ui.interact(Rect::from_min_max(cb.min, dv.max), egui::Id::unique("meter-limit-locked"), Sense::hover()).on_hover_text(bp_tip);
        }
        if st.loudness != before {
            let cmd = lemonteavideo_core::command::Command::SetTimelineSettings { timeline_id: doc.seq_id.clone(), settings: st, adjust: None };
            let key = format!("master-loud:{}", doc.seq_id);
            if let Err(e) = doc.apply_merged(cmd, &key) {
                eprintln!("ピークを抑える: {e}");
            }
        }
        ui.allocate_rect(full, Sense::hover());
        done
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;

    #[test]
    fn volume_bar_scale() {
        assert_eq!((volume_at(1.0), volume_at(0.5), volume_at(0.25), volume_at(0.0)), (0.0, -12.0, -24.0, VOL_MIN_DB));
        for k in -119..=0 {
            let db = k as f32 / 2.0;
            assert_eq!(volume_at(volume_pos(db)), db);
        }
        // 上の 1 割を動かしても 2 dB も変わらない
        assert!(volume_at(0.9) >= -2.0);
        assert_eq!((gain_of(VOL_MIN_DB), gain_of(0.0)), (0.0, 1.0));
    }
}

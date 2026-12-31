//! クリップの音量をそろえる（ノーマライズ）窓。
//!
//! 開くとすぐに測って、そろえた音量にする。鳴らして聞きながら、そろえ方を変えられる（この窓を開いている間は、取り消しの 1 段）。

use crate::gear::behind;
use crate::view::Cx;
use eframe::egui::{self, RichText};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::{Clip, Op};
use lemonteavideo_sound::level::{self, Aim, Gain, Loud};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

/// 続いている操作の名前（`Doc::end_drag` では終わらない）
pub const KEY: &str = "normalize";

/// そろえ方（覚えておく設定）
#[derive(Clone, Copy, Debug, PartialEq)]
struct How {
    /// 聞こえる大きさ（ラウドネス）でそろえる。偽なら、いちばん大きい所
    ear: bool,
    peak: f64,
    lufs: f64,
    /// 間の大きさの差を残す
    together: bool,
}

impl How {
    fn load() -> How {
        let v = read_setting(KEY).unwrap_or_default();
        let n = |k: &str, usual: f64, lo: f64| v[k].as_f64().unwrap_or(usual).clamp(lo, 0.0);
        How { ear: v["to"] == "loudness", peak: n("peak", -1.0, -40.0), lufs: n("lufs", -18.0, -50.0), together: v["together"].as_bool().unwrap_or(false) }
    }

    fn save(&self) {
        write_setting(KEY, serde_json::json!({"to": if self.ear { "loudness" } else { "peak" }, "peak": self.peak, "lufs": self.lufs, "together": self.together}));
    }

    fn aim(&self) -> Aim {
        if self.ear { Aim::Loudness(self.lufs) } else { Aim::Peak(self.peak) }
    }
}

pub struct Level {
    /// 変える前のクリップと、この窓で最後に置いたもの（ほかの操作で変わったら、やめる）
    clips: Vec<Arc<Clip>>,
    last: Vec<Arc<Clip>>,
    job: Option<Receiver<Result<Vec<Option<Loud>>, String>>>,
    done: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    loud: Vec<Option<Loud>>,
    gains: Vec<Option<Gain>>,
    how: How,
    /// ARA2 のプラグインで編集してあるクリップの数（編集する前の音で測る）
    outside: usize,
}

/// 窓を閉じた・別の曲を開いたら、測るのをやめる
impl Drop for Level {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn gain(c: &Clip) -> f64 {
    c.as_audio().map_or(0.0, |a| a.gain_db)
}

/// 選んでいる音声のクリップの、音量をそろえ始める
pub fn start(ctx: &egui::Context, cx: &mut Cx) {
    // 窓を開いたまま、もう一度始めた: 前の窓で変えた分を戻してから
    if let Some(mut l) = cx.view.level.take() {
        l.back(cx);
    }
    let clips: Vec<Arc<Clip>> = cx.doc.picked().into_iter().map(|x| x.1).filter(|c| c.as_audio().is_some()).collect();
    if clips.is_empty() {
        return cx.say(tr!("音声のクリップを選んでください"));
    }
    cx.doc.end_live();
    let (stop, done): (Arc<AtomicBool>, Arc<AtomicUsize>) = Default::default();
    let (song, bank, list, s, n) = (cx.doc.song().clone(), cx.player.bank().clone(), clips.clone(), stop.clone(), done.clone());
    let outside = clips.iter().filter(|c| level::edited_outside(&song, c)).count();
    let job = behind(ctx, move || level::measure_all(&song, &bank, &list, &s, &n));
    cx.view.level = Some(Level { last: clips.clone(), clips, job: Some(job), done, stop, loud: vec![], gains: vec![], how: How::load(), outside });
}

impl Level {
    /// 測り終わった
    pub fn ready(&self) -> bool {
        self.job.is_none()
    }

    /// そろえた音量にする
    fn put(&mut self, cx: &mut Cx) {
        let list: Vec<(f64, Option<Loud>)> = self.clips.iter().zip(&self.loud).map(|(c, l)| (gain(c), *l)).collect();
        self.gains = level::gains(&list, self.how.aim(), self.how.together && list.len() > 1);
        let to = self.clips.iter().zip(&self.gains).map(|(c, g)| (c.id.clone(), g.map_or(gain(c), |g| g.db))).collect();
        self.set(cx, to);
    }

    fn set(&mut self, cx: &mut Cx, list: Vec<(String, f64)>) {
        let clips = list.into_iter().map(|(id, g)| ClipChange { id, gain_db: Some(g), ..Default::default() }).collect();
        cx.doc.live(KEY, vec![Op::SetClips { clips }]);
        self.last = self.clips.iter().filter_map(|c| cx.doc.song().clip(&c.id).cloned()).collect();
    }

    /// 変える前の音量に戻して、終える
    fn back(&mut self, cx: &mut Cx) {
        if !self.gains.is_empty() {
            let old = self.clips.iter().map(|c| (c.id.clone(), gain(c))).collect();
            self.set(cx, old);
        }
        cx.doc.end_live();
    }

    /// 結果を短く
    fn summary(&self) -> String {
        let v: Vec<(f64, f64)> = self.clips.iter().zip(&self.gains).filter_map(|(c, g)| Some((gain(c), (*g)?.db))).collect();
        let db = crate::parts::db_text;
        match v[..] {
            [] => tr!("音のあるクリップがありません").into(),
            [(old, new)] => tf!("音量: {} dB → {} dB", db(old), db(new)),
            _ => {
                let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |m, x| (m.0.min(x.1), m.1.max(x.1)));
                tf!("{} 個のクリップの音量: {} dB 〜 {} dB", v.len(), db(lo), db(hi))
            }
        }
    }
}

pub fn show(ctx: &egui::Context, cx: &mut Cx) {
    let Some(mut l) = cx.view.level.take() else { return };
    // 窓を開いたまま、クリップを分けた・動かした・消した・取り消した
    if l.last.iter().any(|c| cx.doc.song().clip(&c.id) != Some(c)) {
        cx.doc.end_live();
        // そろえた音量は、その操作の前の段に残っている（取り消したのなら、もう戻っている）
        let kept = l.clips.iter().any(|c| cx.doc.song().clip(&c.id).is_some_and(|n| gain(n) != gain(c)));
        return cx.complain(if kept { tr!("クリップが変わったので、窓を閉じました。音量は、そろえた大きさのままです") } else { tr!("クリップが変わったので、音量をそろえるのをやめました") });
    }
    if let Some(r) = l.job.as_ref().and_then(|r| r.try_recv().ok()) {
        l.job = None;
        match r {
            Ok(v) if v.iter().all(Option::is_none) => return cx.complain(tr!("音のあるクリップがありません")),
            Ok(v) => {
                l.loud = v;
                l.put(cx);
            }
            Err(e) => return cx.complain(e),
        }
    }
    let (mut close, before) = (None, l.how);
    egui::Window::new(tr!("ノーマライズ (音量をそろえる)")).id(egui::Id::unique("level")).collapsible(false).resizable(false).pivot(egui::Align2::RIGHT_BOTTOM).default_pos(ctx.content_rect().right_bottom() - egui::vec2(24.0, 60.0)).show(ctx, |ui| {
        ui.set_width(420.0);
        if l.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                let (n, all) = (l.done.load(Ordering::Relaxed), l.clips.len());
                ui.label(if all > 1 { tf!("音の大きさを測っています... ({n}/{all})") } else { tr!("音の大きさを測っています...").to_string() });
            });
            if ui.button(tr!("キャンセル")).clicked() {
                close = Some(false);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let about = |ui: &mut egui::Ui, t: &str| {
            ui.indent("about", |ui| ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap()));
        };
        ui.horizontal(|ui| {
            ui.radio_value(&mut l.how.ear, false, tr!("いちばん大きい所 (ピーク) をそろえる"));
            ui.add_enabled(!l.how.ear, egui::DragValue::new(&mut l.how.peak).range(-40.0..=0.0).speed(0.1).fixed_decimals(1).suffix(" dB"));
        });
        about(ui, tr!("いちばん大きい音が、この大きさになるように変えます。小さく録れた音を、割れない所まで大きくするときに"));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.radio_value(&mut l.how.ear, true, tr!("聞こえる大きさ (ラウドネス) をそろえる"));
            ui.add_enabled(l.how.ear, egui::DragValue::new(&mut l.how.lufs).range(-50.0..=0.0).speed(0.1).fixed_decimals(1).suffix(" LUFS"));
        });
        about(ui, tr!("耳で聞いたときの大きさが、この大きさになるように変えます。いちばん大きい所が -1 dB を超えるときは、そこまでにします"));
        if l.clips.len() > 1 {
            ui.add_space(6.0);
            ui.checkbox(&mut l.how.together, tr!("クリップの間の、大きさの差を残す"));
            about(ui, tr!("オンにすると、選んだクリップの全部を、同じだけ変えます。オフなら、1 つずつそろえます"));
        }
        ui.add_space(8.0);
        ui.label(RichText::new(l.summary()).strong());
        let (short, silent) = (l.gains.iter().flatten().filter(|g| g.limited).count(), l.gains.iter().filter(|g| g.is_none()).count());
        for (n, t) in [
            (short, tf!("{} 個は、上限に届くので、そこまでにしました", short)),
            (silent, tf!("音のないクリップ {} 個は、そのままです", silent)),
            (l.outside, tf!("ARA2 のプラグインで編集したクリップ {} 個は、編集する前の音で測っています", l.outside)),
        ] {
            if n > 0 {
                ui.add(egui::Label::new(RichText::new(t).color(Pal::of(ui).warn())).wrap());
            }
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(primary_button(ui, tr!("決定"))).clicked() {
                close = Some(true);
            }
            if ui.button(tr!("キャンセル")).clicked() {
                close = Some(false);
            }
        });
    });
    if l.how != before {
        l.put(cx);
    }
    let Some(keep) = close else {
        cx.view.level = Some(l);
        return;
    };
    if !keep {
        return l.back(cx);
    }
    l.how.save();
    let t = l.summary();
    cx.say(t);
    cx.doc.end_live();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::{Ahead, Player};
    use lemonteavideo_song::model::{AudioClip, Media, Song, Track, TrackKind};
    use lemonteavideo_song::TICKS;

    /// 測って、そろえて、変えて、決める。取り消しは 1 回。やめたら、何も残らない
    #[test]
    fn clips_are_levelled_in_one_step() {
        let d = std::env::temp_dir().join(format!("ltv-level-ui-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("a.wav");
        let x: Vec<u8> = (0..96000).flat_map(|i| ((i as f32 * 0.05).sin() * if i < 48000 { 0.1f32 } else { 0.4 }).to_le_bytes()).collect();
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&p, 48000, 1, 32, true).unwrap();
        w.write(&x).unwrap();
        w.finish().unwrap();
        let mut doc = crate::doc::Doc::new(Song::default(), None);
        let t = doc.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, ..Default::default() }, index: None }).unwrap().created[0].clone();
        let m = doc.apply(Op::AddMedia { media: Media { path: p.to_string_lossy().into_owned(), secs: 2.0, rate: 48000, channels: 1, ..Default::default() } }).unwrap().created[0].clone();
        let clip = |at: i64, from: f64, g: f64| Clip::audio(at * TICKS, AudioClip { gain_db: g, ..AudioClip::new(&m, from, 1.0) });
        doc.clips = doc.apply(Op::AddClips { track: t, clips: vec![clip(0, 0.0, 3.0), clip(4, 1.0, 0.0)] }).unwrap().created.into_iter().collect();
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let (ctx, mut cx) = (egui::Context::default(), Cx::new(doc, player));
        let gains = |cx: &Cx| cx.doc.song().tracks[0].clips.iter().map(|c| (gain(c) * 10.0).round() / 10.0).collect::<Vec<_>>();
        let frame = |cx: &mut Cx| ctx.run_ui(Default::default(), |ui| show(&ui.ctx().clone(), cx)).textures_delta.clear();
        let begin = |cx: &mut Cx| {
            start(&ctx, cx);
            for _ in 0..500 {
                frame(cx);
                if cx.view.level.as_ref().is_none_or(|l| l.job.is_none()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let l = cx.view.level.as_mut().unwrap();
            l.how = How { ear: false, peak: -1.0, lufs: -18.0, together: false };
            let mut l = cx.view.level.take().unwrap();
            l.put(cx);
            cx.view.level = Some(l);
        };
        begin(&mut cx);
        assert_eq!(gains(&cx), [19.0, 7.0]);
        // ほかの所でボタンを離しても、取り消しの段は分かれない
        cx.doc.end_drag();
        let mut l = cx.view.level.take().unwrap();
        l.how = How { peak: -3.0, together: true, ..l.how };
        l.put(&mut cx);
        // 大きい方 (今 -8 dB) が -3 dB になるように、どちらも 5 dB 上げる。間の差は 3 dB のまま
        let v = gains(&cx);
        assert!((v[1] - 5.0).abs() < 0.11 && (v[0] - v[1] - 3.0).abs() < 0.11 && l.summary().contains('2'), "{v:?} {}", l.summary());
        cx.view.level = Some(l);
        frame(&mut cx);
        cx.doc.end_live();
        assert!(cx.doc.undo(false).is_some());
        assert_eq!(gains(&cx), [3.0, 0.0]);
        // 窓を開いている間に、ほかの操作で変わったら、やめる
        frame(&mut cx);
        assert!(cx.view.level.is_none() && cx.message.as_ref().is_some_and(|m| m.1));
        // 開いたままもう一度始めても、やめれば、いちばん初めの音量に戻る。段も残らない
        let steps = cx.doc.editor.depth();
        begin(&mut cx);
        assert_eq!(gains(&cx), [19.0, 7.0]);
        begin(&mut cx);
        assert_eq!(gains(&cx), [19.0, 7.0]);
        let mut l = cx.view.level.take().unwrap();
        l.back(&mut cx);
        assert_eq!((gains(&cx), cx.doc.editor.depth()), (vec![3.0, 0.0], steps));
        // そろえたまま動かしたら、窓だけ閉じる
        begin(&mut cx);
        let id = cx.doc.song().tracks[0].clips[0].id.clone();
        cx.doc.apply(Op::SetClips { clips: vec![ClipChange { id, name: Some("動かした".into()), ..Default::default() }] });
        frame(&mut cx);
        assert!(cx.view.level.is_none() && gains(&cx) == [19.0, 7.0] && cx.message.is_some());
        // 選んでいなければ、始めない
        cx.doc.clips.clear();
        start(&ctx, &mut cx);
        assert!(cx.view.level.is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }
}

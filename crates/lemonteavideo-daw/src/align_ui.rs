//! 歌の位置を伴奏に合わせる窓。いちばん合いそうな位置に動かしてから、耳で確かめて、ほかの候補に変えられる。
//!
//! 8 分音符 1 つ分の違いは、数字では僅差になることがある。聞けば、早いか遅いかはすぐ分かるので、
//! 「早める」「遅らせる」で隣の候補へ、「次に合いそうな位置」で合い方の順に移れるようにしている。

use crate::view::Cx;
use eframe::egui::{self, RichText};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::{Clip, Op, sing};
use lemonteavideo_sound::align::{self, Place};
use lemonteavideo_ui::theme::primary_button;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

/// 探す範囲（前後の秒）。広くすると、違う小節の候補が増える
pub const RANGE: f64 = 8.0;
/// 続いている操作の名前（`Doc::end_drag` では終わらない）
pub const KEY: &str = "align";

pub struct Align {
    /// 動かす前のクリップと、この窓で最後に置いたもの（ほかの操作で変わったら、やめる）
    clip: Arc<Clip>,
    last: Arc<Clip>,
    job: Option<Receiver<Result<Vec<Place>, String>>>,
    stop: Arc<AtomicBool>,
    /// 時刻の順の候補と、合い方の順に並べた番号
    list: Vec<Place>,
    order: Vec<usize>,
    now: usize,
}

/// 歌のクリップの位置を調べ始める
pub fn start(ctx: &egui::Context, cx: &mut Cx, clip: &Arc<Clip>, range: f64) {
    // 窓を開いたまま、もう一度始めた: 前の窓で動かした分を戻してから
    if let Some(a) = cx.view.align.take() {
        a.stop.store(true, Ordering::Relaxed);
        if !a.list.is_empty() {
            shift(cx, &a.clip, 0.0);
        }
    }
    cx.doc.end_live();
    let Some(clip) = cx.doc.song().clip(&clip.id).cloned() else { return };
    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (song, bank, c, s, ctx) = (cx.doc.song().clone(), cx.player.bank().clone(), clip.clone(), stop.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = tx.send(align::find(&song, &bank, &c, range, &s));
        ctx.request_repaint();
    });
    cx.view.align = Some(Align { clip: clip.clone(), last: clip, job: Some(rx), stop, list: vec![], order: vec![], now: 0 });
}

impl Align {
    /// 調べ終わった
    pub fn ready(&self) -> bool {
        self.job.is_none()
    }

    /// 合い方の順の、`i` 番目の候補
    fn rank(&self, i: usize) -> usize {
        self.order.iter().position(|k| *k == i).unwrap_or(0) + 1
    }
}

/// 候補 `i` の位置へ
fn put(cx: &mut Cx, a: &mut Align, i: usize) {
    a.now = i;
    if let Some(p) = a.list.get(i).copied() {
        shift(cx, &a.clip, p.shift);
        if let Some(c) = cx.doc.song().clip(&a.clip.id) {
            a.last = c.clone();
        }
    }
}

/// 動かす前から `secs` 秒の所へ（この窓を開いている間は、取り消しの 1 段）
fn shift(cx: &mut Cx, clip: &Clip, secs: f64) {
    if let Some(change) = sing::moved(&cx.doc.song().map(), clip, secs) {
        cx.doc.live(KEY, vec![Op::SetClips { clips: vec![change] }]);
    }
}

pub fn show(ctx: &egui::Context, cx: &mut Cx) {
    let Some(mut a) = cx.view.align.take() else { return };
    // 調べている間や、窓を開いたまま、クリップを分けた・縮めた・消した・取り消した
    if cx.doc.song().clip(&a.clip.id) != Some(&a.last) {
        a.stop.store(true, Ordering::Relaxed);
        cx.doc.end_live();
        return cx.complain(tr!("クリップが変わったので、位置合わせをやめました"));
    }
    if let Some(r) = a.job.as_ref().and_then(|r| r.try_recv().ok()) {
        a.job = None;
        match r {
            Ok(list) if !list.is_empty() => {
                a.order = (0..list.len()).collect();
                a.order.sort_by(|i, j| list[*j].fit.total_cmp(&list[*i].fit));
                a.list = list;
                let first = a.order[0];
                put(cx, &mut a, first);
            }
            Ok(_) => return cx.complain(tr!("合いそうな位置が見つかりませんでした")),
            Err(e) => return cx.complain(e),
        }
    }
    let (mut close, mut go, mut wide) = (None, None, false);
    egui::Window::new(tr!("歌の位置を伴奏に合わせる")).id(egui::Id::unique("align")).collapsible(false).resizable(false).pivot(egui::Align2::RIGHT_BOTTOM).default_pos(ctx.content_rect().right_bottom() - egui::vec2(24.0, 60.0)).show(ctx, |ui| {
        ui.set_width(380.0);
        if a.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("歌と伴奏を調べています..."));
            });
            if ui.button(tr!("キャンセル")).clicked() {
                close = Some(false);
            }
            return;
        }
        ui.add(egui::Label::new(tr!("いちばん合いそうな位置に動かしました。聞いてみて、ずれていたら、ほかの候補に変えてください")).wrap());
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(a.now > 0, egui::Button::new(format!("◀ {}", tr!("早める")))).on_hover_text(tr!("歌が伴奏より遅れて聞こえるときに。1 つ前の候補 (ふつうは 8 分音符 1 つ分) へ動かします")).clicked() {
                go = Some(a.now - 1);
            }
            ui.label(RichText::new(tf!("{} 秒", format!("{:+.3}", a.list[a.now].shift))).strong().monospace());
            if ui.add_enabled(a.now + 1 < a.list.len(), egui::Button::new(format!("{} ▶", tr!("遅らせる")))).on_hover_text(tr!("歌が伴奏より早く聞こえるときに。1 つ後の候補 (ふつうは 8 分音符 1 つ分) へ動かします")).clicked() {
                go = Some(a.now + 1);
            }
        });
        let rank = a.rank(a.now);
        ui.label(RichText::new(tf!("{} 個の候補のうち、{} 番目に合いそうな位置", a.list.len(), rank)).small().weak());
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr!("歌い出しから聞く")).clicked() {
                listen(cx, &a.clip.id);
            }
            if ui.add_enabled(rank < a.order.len(), egui::Button::new(tr!("次に合いそうな位置"))).clicked() {
                go = Some(a.order[rank]);
            }
            wide = ui.button(tr!("もっと広く探す")).on_hover_text(tr!("前後 60 秒まで探します。歌の頭が大きく切れているときなどに")).clicked();
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(primary_button(ui, tr!("決定"))).clicked() {
                close = Some(true);
            }
            if ui.button(tr!("元の位置に戻す")).clicked() {
                close = Some(false);
            }
        });
    });
    if let Some(i) = go {
        put(cx, &mut a, i);
        // 鳴らしながら比べられるように、止めない
    }
    if wide {
        let clip = a.clip.clone();
        shift(cx, &clip, 0.0);
        return start(ctx, cx, &clip, 60.0);
    }
    match close {
        Some(keep) => {
            a.stop.store(true, Ordering::Relaxed);
            if !keep && !a.list.is_empty() {
                shift(cx, &a.clip, 0.0);
            }
            cx.doc.end_live();
        }
        None => cx.view.align = Some(a),
    }
}

/// 歌の、はじめの音の 2 秒前から鳴らす
fn listen(cx: &mut Cx, id: &str) {
    let song = cx.doc.song().clone();
    let map = song.map();
    let Some(c) = song.clip(id) else { return };
    let first = c.as_audio().and_then(|a| a.voice.as_ref()).and_then(|v| sing::sung(c, &map, v).first().map(|n| n.0)).unwrap_or(c.at);
    cx.seek(map.tick((map.secs(first as f64) - 2.0).max(0.0)));
    cx.play(true);
}

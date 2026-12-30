//! 遅れの内訳: 弾いてから聞こえるまでの長さと、トラック・音源・エフェクトごとの遅れを、サンプルとミリ秒で出す。

use crate::doc::track_name;
use crate::view::Cx;
use eframe::egui::{self, Id, RichText, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_song::Song;
use lemonteavideo_song::edit::MASTER;
use lemonteavideo_sound::engine::Lag;
use lemonteavideo_ui::theme::Pal;

fn amount(n: u32, rate: f64) -> String {
    if n == 0 { "0".into() } else { tf!("{n} サンプル ({:.1} ms)", n as f64 / rate * 1000.0) }
}

/// 1 行ぶん: 名前・音源の遅れ・エフェクトごとの遅れ・合計・いちばん遅い（全体を決めている）か
struct Row {
    name: String,
    source: u32,
    inserts: Vec<(String, u32)>,
    total: u32,
    most: bool,
}

/// 遅れのあるトラックを、並びの順に（マスターは最後）。`all` なら、ないものも
fn rows(song: &Song, lags: &[Lag], all: bool) -> Vec<Row> {
    // マスターのエフェクトの分を足す前の、いちばん遅いトラック
    let most = lags.iter().filter(|l| l.track != MASTER).map(|l| l.total).max().unwrap_or(0);
    let mut v = Vec::new();
    for l in lags {
        let (name, c) = match song.track(&l.track) {
            Some(t) => (track_name(t), &t.channel),
            None if l.track == MASTER => (tr!("マスター").to_string(), &*song.master),
            None => continue,
        };
        let inserts: Vec<(String, u32)> = l.inserts.iter().filter(|i| i.1 > 0).filter_map(|i| Some((crate::mixer::fx_name(&c.inserts.iter().find(|x| x.id == i.0)?.fx), i.1))).collect();
        if all || l.total > 0 {
            v.push(Row { name, source: l.source, inserts, total: l.total, most: l.track != MASTER && most > 0 && l.total == most });
        }
    }
    v
}

pub fn show(ctx: &egui::Context, cx: &mut Cx, open: &mut bool) {
    if !*open {
        return;
    }
    let song = cx.doc.song().clone();
    let info = cx.player.info();
    let rate = song.settings.sample_rate as f64;
    egui::Window::new(tr!("遅れの内訳")).id(Id::unique("lag-window")).open(open).collapsible(false).default_size([560.0, 420.0]).min_size([360.0, 220.0]).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
        let pal = Pal::of(ui);
        let (fx, ahead) = (info.latency as f64 / rate * 1000.0, cx.player.ahead_ms());
        let out = (cx.player.output_ms() - ahead).max(0.0);
        ui.label(RichText::new(tr!("弾いてから聞こえるまで")).strong());
        egui::Grid::new("lag-sum").num_columns(2).spacing(vec2(16.0, 4.0)).show(ui, |ui| {
            for (name, ms) in [(tr!("音源とエフェクト"), fx), (tr!("先に作って溜める分"), ahead), (tr!("音の出る機器"), out)] {
                ui.label(name);
                ui.label(format!("{ms:.1} ms"));
                ui.end_row();
            }
            ui.label(RichText::new(tr!("合計")).strong());
            ui.label(RichText::new(format!("{:.1} ms", fx + ahead + out)).strong());
            ui.end_row();
        });
        ui.add(egui::Label::new(RichText::new(tr!("再生するときは、トラックどうしの遅れを自動でそろえています。書き出したファイルには、遅れは入りません。鍵盤で弾くときや、歌を聞きながら録るときは、環境設定の「先に作って溜める長さ」を短くし、遅れの大きいエフェクトを外すと、すぐに聞こえます")).small().weak()).wrap());
        ui.separator();
        let all = Id::unique("lag-all");
        let mut every = ui.data(|d| d.get_temp(all)).unwrap_or(false);
        let list = rows(&song, &info.lags, every);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("トラックごと")).strong());
            if ui.checkbox(&mut every, tr!("遅れのないトラックも出す")).changed() {
                ui.data_mut(|d| d.insert_temp(all, every));
            }
        });
        if list.is_empty() {
            ui.label(RichText::new(tr!("遅れのある音源やエフェクトはありません")).weak());
            return;
        }
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("lag-rows").num_columns(4).striped(true).spacing(vec2(18.0, 5.0)).show(ui, |ui| {
                for t in [tr!("トラック"), tr!("音源"), tr!("エフェクト"), tr!("ここまでの合計")] {
                    ui.label(RichText::new(t).small().weak());
                }
                ui.end_row();
                for r in list {
                    ui.label(&r.name);
                    ui.label(amount(r.source, rate));
                    ui.vertical(|ui| {
                        // 表の中では、折り返すと細くなりすぎる
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        if r.inserts.is_empty() {
                            ui.label("0");
                        }
                        for (n, x) in &r.inserts {
                            ui.label(format!("{n}: {}", amount(*x, rate)));
                        }
                    });
                    let total = RichText::new(amount(r.total, rate));
                    ui.label(if r.most { total.color(pal.warn()) } else { total }).on_hover_text(if r.most { tr!("いちばん遅いトラックです。ほかのトラックは、これに合わせて遅らせています") } else { tr!("送り元のトラックの分も入れた、ここまでの遅れです") });
                    ui.end_row();
                }
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::model::{Fx, Insert, Track};
    use lemonteavideo_song::{Editor, Op};

    #[test]
    fn the_latest_track_is_marked() {
        let mut e = Editor::new(Song::default());
        let fx = |id: u32| Insert { id, on: true, ara: false, fx: Fx::Builtin { kind: "limiter".into(), values: Default::default() } };
        let mut a = Track { name: "a".into(), ..Default::default() };
        a.channel.inserts = vec![fx(3), fx(5)];
        let made = e.apply_all(vec![Op::AddTrack { track: a, index: None }, Op::AddTrack { track: Track { name: "b".into(), ..Default::default() }, index: None }]).unwrap().created;
        let lag = |track: &str, source, inserts, total| Lag { track: track.into(), source, inserts, total };
        let lags = [lag(&made[0], 10, vec![(3, 0), (5, 90)], 100), lag(&made[1], 0, vec![], 0), lag(MASTER, 0, vec![], 100)];
        let v = rows(e.song(), &lags, false);
        assert_eq!(v.iter().map(|r| (r.name.as_str(), r.source, r.inserts.len(), r.total, r.most)).collect::<Vec<_>>(), [("a", 10, 1, 100, true), (tr!("マスター"), 0, 0, 100, false)]);
        assert_eq!(rows(e.song(), &lags, true).len(), 3);
        // 遅れが 1 つもなければ、印は付けない
        let none = [lag(&made[0], 0, vec![], 0), lag(MASTER, 0, vec![], 0)];
        assert!(rows(e.song(), &none, false).is_empty() && rows(e.song(), &none, true).iter().all(|r| !r.most));
    }
}

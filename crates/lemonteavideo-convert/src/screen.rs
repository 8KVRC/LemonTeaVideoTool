//! 変換の画面: ファイルの一覧（元と、できあがりの見込み）→「何をしますか?」→ その設定。保存先と「変換する」は下に固定。
//!
//! 細かい設定は出さない（出すのは、解像度・フレームレート・画質くらい）。それ以上のことは、ffmpeg のコマンドを自分で書く。

use crate::estimate::Estimate;
use crate::look::{Look, Picture};
use crate::make::{Codec, Decision, Fix, Kind, Note, Preset, Purpose, Quality, Size, VideoMode, most_size, source_size, trimmed, standard_video};
use lemonteavideo_core::vr::Vr;
use lemonteavideo_ui::codec_list::{Choice, KNOWN, args_row, pick};
use crate::plan::{self, AacEncoder, Action, AudioFormat, AudioMode, Group, VIDEO_FORMATS};
use crate::{App, Item, MEDIA_EXT, Status, exec};
use lemonteavideo_media::own_video;
use eframe::egui::{self, Color32, RichText, vec2};
use lemonteavideo_core::Rational;
use lemonteavideo_media::cut::StreamKind;
use lemonteavideo_media::sites::{self, AudioRule};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::labels::{footage_label, fps_decimal, fps_label, fps_presets, resolution_label};
use lemonteavideo_ui::theme::Pal;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

/// することのカード: (絵, 題, 題のうしろの薄い字, 説明, 映像を作り直さないので速い)
fn card_text(p: Purpose) -> (Icon, &'static str, &'static str, &'static str, bool) {
    match p {
        Purpose::Site => (Icon::Upload, tr!("動画サイトに投稿"), "", tr!("サイトの上限に自動で合わせます"), false),
        Purpose::Any => (Icon::OldComputer, tr!("どこでも再生"), " (legacy)", tr!("古い機器向け。画質が落ちる可能性が高いです"), false),
        Purpose::Web => (Icon::Shrink, tr!("小さくして保存"), " (web)", tr!("画質を保って小さく"), false),
        Purpose::Custom => (Icon::Settings, tr!("カスタム"), "", tr!("コンテナと、映像・音声のコーデックを選びます"), false),
        Purpose::Remux => (Icon::Bolt, tr!("形式だけ変える"), "", tr!("映像はそのまま。すぐ終わります"), true),
        Purpose::Audio => (Icon::Audio, tr!("音声だけ取り出す"), "", tr!("すぐ終わります"), true),
    }
}

/// ファイルの大きさの合計
pub fn size_of(files: &[PathBuf]) -> u64 {
    files.iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum()
}

/// だいたいの大きさ (上から 2 桁)
fn about_bytes(b: u64) -> String {
    let step = 10u64.pow((b.max(1).ilog10()).saturating_sub(1));
    sites::bytes_label((b + step / 2) / step * step)
}

/// だいたいの時間 (5 秒・10 秒・1 分の区切り)
fn about_time(secs: f64) -> String {
    lemonteavideo_media::eta::about(secs)
}

/// 元の映像の形: 「8K ・ 60 fps」「480i ・ 29.97 fps」。呼び名のない大きさは画素数
fn picture_text(v: &Picture) -> String {
    // インターレースは走査線の数で呼ぶので、回す前の向きのまま
    let (w, h) = if v.turn % 180 != 0 && !v.interlaced() { (v.height, v.width) } else { (v.width, v.height) };
    format!("{} ・ {} fps", footage_label(w, h, v.interlaced()), fps_decimal(v.fps))
}

/// 元のファイル: 「8K ・ 60 fps ・ 3 分 ・ 7.9 GB」
fn source_text(l: &Look) -> String {
    let what = l.video.as_ref().map_or_else(|| tr!("音声").to_string(), picture_text);
    format!("{what} ・ {} ・ {}", sites::duration_label(l.seconds), sites::bytes_label(l.bytes))
}

/// 元のファイルの中身 (マウスを乗せたとき)
fn source_hover(l: &Look) -> String {
    l.streams.iter().map(|s| format!("{}: {} {}", s.kind.label(), s.codec, s.detail)).collect::<Vec<_>>().join("\n")
}

/// できあがり: (映像を作り直さないので速い, 文)
fn outcome(d: &Decision, l: &Look, e: Option<Option<Estimate>>) -> (bool, String) {
    match &d.kind {
        Kind::Ready(why) => (true, why.clone()),
        Kind::Refused => (false, d.plan.refused.clone().unwrap_or_default()),
        Kind::Copy => {
            let ext = d.plan.outputs.first().map(|o| o.ext.to_uppercase()).unwrap_or_default();
            let n = d.plan.outputs.len();
            let video = l.is_video() && d.plan.streams.iter().any(|(s, a)| s.kind == StreamKind::Video && matches!(a, Action::Copy));
            let text = if video {
                format!("{} ・ {}", tf!("映像はそのまま、{ext} に"), tf!("約 {}", about_bytes(l.bytes)))
            } else if n > 1 {
                tf!("音声だけを、{n} 個のファイルに ({ext})")
            } else {
                tf!("音声だけを {ext} に")
            };
            (true, text)
        }
        Kind::Make(m) => {
            let mut t = tf!("{} ・ {} fps に作り直す", resolution_label(m.size.0, m.size.1), rate_text(m.fps));
            match e {
                None => t.push_str(&format!(" ・ {}", tr!("見込みを計算中..."))),
                Some(Some(e)) => t.push_str(&format!(" ・ {} ・ {}", tf!("約 {}", about_bytes(e.bytes)), tf!("約 {}", about_time(e.seconds)))),
                Some(None) => {}
            }
            (false, t)
        }
        Kind::Raw(enc, size) => (false, tf!("{} ・ {enc} で作り直す", resolution_label(size.0, size.1))),
    }
}

/// 1 秒のコマの数 (小数 3 桁まで)
fn rate_text(fps: f64) -> String {
    fps_decimal(lemonteavideo_ui::fps_rational(fps))
}

impl App {
    pub fn screen(&mut self, root: &mut egui::Ui) {
        let busy = self.running.is_some() || self.soon;
        egui::Panel::bottom("go").frame(egui::Frame::side_top_panel(root.style()).inner_margin(egui::Margin::symmetric(10, 8))).show(root, |ui| centered(ui, |ui| self.bottom(ui, busy)));
        egui::CentralPanel::default().show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| centered(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(tr!("変換"));
                    ui.add_space(12.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        if ui.button(tr!("ファイルを追加...")).clicked() {
                            if let Some(f) = rfd::FileDialog::new().add_filter(tr!("動画・音声"), MEDIA_EXT).add_filter(tr!("すべて"), &["*"]).pick_files() {
                                self.add(f, &ui.ctx().clone());
                            }
                        }
                        if ui.add_enabled(!self.items.is_empty(), egui::Button::new(tr!("一覧を空にする"))).clicked() {
                            self.items.clear();
                            self.selected = 0;
                            self.message.clear();
                        }
                    });
                    hint(ui, tr!("ファイルはここへドロップしても追加できます。同じ名前のファイルがあっても上書きしません"));
                });
                ui.add_space(6.0);
                self.keep_picked();
                self.files(ui, busy);
                self.keep_picked();
                ui.add_space(10.0);
                ui.add_enabled_ui(!busy && !self.custom, |ui| {
                    self.heading(ui);
                    ui.add_space(2.0);
                    // 下の画面で変えるのは、一括設定か、選んでいるファイルの設定
                    self.now = self.items.get(self.selected).map_or(self.batch, |i| self.setup(i));
                    let before = self.now;
                    self.cards(ui);
                    ui.add_space(8.0);
                    self.options(ui);
                    if self.now != before {
                        ui.ctx().request_repaint();
                    }
                    self.put(before);
                });
                ui.add_space(8.0);
                self.tracks(ui, busy);
                self.command(ui, busy);
            }));
        });
    }

    // ---- ファイルの一覧 ----

    fn files(&mut self, ui: &mut egui::Ui, busy: bool) {
        if self.items.is_empty() {
            // 何もないとき: 大きな置き場所
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), egui::Sense::click());
            let pal = Pal::of(ui);
            ui.painter().rect_filled(rect, 8.0, if r.hovered() { pal.accent_fill(30) } else { pal.veil(8) });
            ui.painter().add(egui::Shape::dashed_line(
                &[rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()],
                egui::Stroke::new(1.0, pal.text_weak()),
                6.0,
                5.0,
            ));
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, tr!("変換する動画・音声を、ここへドロップ (クリックで選ぶ)"), egui::FontId::proportional(15.0), pal.text());
            if r.clicked() && !busy {
                if let Some(f) = rfd::FileDialog::new().add_filter(tr!("動画・音声"), MEDIA_EXT).add_filter(tr!("すべて"), &["*"]).pick_files() {
                    self.add(f, &ui.ctx().clone());
                }
            }
            return;
        }
        // 幅: ファイル・元・できあがり・外す
        let wide = ui.available_width() - 74.0;
        let (name_w, from_w) = ((wide * 0.24).max(120.0), (wide * 0.29).max(150.0));
        let to_w = (wide - name_w - from_w).max(200.0);
        let mixed = self.mixed();
        let prog = self.running.as_ref().map(|r| (*r.progress.lock().unwrap(), r.left));
        let (mut remove, mut fixes, mut pick) = (None, None, None);
        let cell = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.spacing_mut().item_spacing.y = 2.0;
                add(ui);
            });
        };
        let height = (ui.ctx().content_rect().height() * 0.4).max(150.0);
        egui::ScrollArea::vertical().id_salt("files").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            egui::Grid::new("files").striped(true).num_columns(4).spacing([10.0, 6.0]).show(ui, |ui| {
                for (w, t) in [(name_w, tr!("ファイル")), (from_w, tr!("元")), (to_w, tr!("できあがり (見込み)"))] {
                    cell(ui, w, &mut |ui| {
                        ui.label(RichText::new(t).small().weak());
                    });
                }
                ui.label("");
                ui.end_row();
                for (i, it) in self.items.iter().enumerate() {
                    cell(ui, name_w, &mut |ui| {
                        if ui.add(egui::Button::selectable(it.picked, it.name()).truncate()).on_hover_text(it.path.to_string_lossy()).clicked() {
                            pick = Some(i);
                        }
                        // 個別設定では、そのファイルにすることを出す
                        if self.each && !self.custom {
                            let (icon, title, paren, ..) = card_text(self.setup(it).want.purpose);
                            icons::label(ui, icon, Some(Pal::of(ui).text_weak()), RichText::new(format!("{title}{paren}")).small().color(Pal::of(ui).text_weak()));
                        }
                    });
                    let d = self.decide(it);
                    cell(ui, from_w, &mut |ui| {
                        if let Some(f) = self.source(ui, it, busy) {
                            fixes = Some((i, f));
                        }
                    });
                    cell(ui, to_w, &mut |ui| self.result(ui, i, it, d.as_ref(), prog, mixed));
                    if !busy && ui.add(egui::Button::new(icons::atom_sized(Icon::Close, 10.0, None)).frame(false)).on_hover_text(tr!("一覧から外す (ファイルは消しません)")).clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some((i, f)) = fixes {
            (self.items[i].fix, self.items[i].status) = (f, Status::Waiting);
        }
        if let Some(i) = pick {
            let m = ui.input(|i| i.modifiers);
            self.pick(i, m.command, m.shift);
        }
        if let Some(i) = remove {
            self.items.remove(i);
            if i < self.selected {
                self.selected -= 1;
            }
        }
    }

    /// 一括設定で選んだ (解像度, コマの数) が、一覧のどれかには効くか
    fn mixed(&self) -> (bool, bool) {
        let w = &self.batch.want;
        let (sources, most) = self.sources();
        let size = w.size();
        (sources.iter().any(|s| !size.larger_than(*s)), w.rate().is_some_and(|r| most.is_some_and(|m| m >= r)))
    }

    /// 設定を使うファイル (一括設定なら全部) の、映像の大きさと、いちばん多いコマの数。これより大きい・多いものは選べない
    fn sources(&self) -> (Vec<(u32, u32)>, Option<Rational>) {
        let used = || self.items.iter().filter(|i| !self.each || i.picked);
        let most = used().filter_map(|i| i.found()?.video.as_ref()).map(|v| if v.interlaced() { v.fps * Rational::integer(2) } else { v.fps }).max();
        (used().filter_map(|i| Some(source_size(i.found()?.video.as_ref()?, self.fix(i)))).collect(), most)
    }

    /// 元の欄。手動の直し方を変えたら、それを返す
    fn source(&self, ui: &mut egui::Ui, it: &Item, busy: bool) -> Option<crate::make::Fix> {
        let l = match &it.look {
            None => {
                ui.label(RichText::new(tr!("調べています...")).weak());
                return None;
            }
            Some(Err(_)) => {
                ui.label(RichText::new(tr!("読めません")).weak());
                return None;
            }
            Some(Ok(l)) => l,
        };
        // 帯を見つけた映像は、どこを削るかがひと目で分かる小さな絵を、右に出す
        let boxed = l.video.as_ref().filter(|v| v.letterbox.is_some());
        let s = self.setup(it);
        let makes = !self.custom && s.want.makes();
        let mut f = it.fix;
        let red = makes && self.fix(it).letterbox;
        let large = |ui: &mut egui::Ui| {
            let Some(v) = boxed else { return };
            bands_picture(ui, &it.path, v, vec2(480.0, 360.0), red);
            if red {
                ui.label(RichText::new(tr!("赤い所を削ります")).small());
            }
        };
        ui.horizontal_top(|ui| {
            // 窓が狭くて並べられなければ、字の上にマウスを置いたときだけ出す
            let thumb = boxed.filter(|_| ui.available_width() >= 200.0);
            let hover = |r: egui::Response| if boxed.is_some() && thumb.is_none() { drop(r.on_hover_ui(large)) };
            let w = ui.available_width() - if thumb.is_some() { THUMB.x + ui.spacing().item_spacing.x } else { 0.0 };
            ui.vertical(|ui| {
                ui.set_width(w);
                ui.add(egui::Label::new(source_text(l)).wrap()).on_hover_text(source_hover(l));
                let Some(v) = &l.video else { return };
                let old = v.interlaced() || v.stretched();
                // 見つけた帯は、削るかどうかのチェックがあるときは、そちらで分かる
                let trims = makes && s.letterbox && boxed.is_some();
                let what = [(v.vr.is_vr(), v.vr.label()), (v.interlaced(), tr!("インターレース")), (v.stretched(), tr!("横の比率が違う")), (boxed.is_some() && !trims, tr!("レターボックス"))];
                let what: Vec<&str> = what.into_iter().filter(|x| x.0).map(|x| x.1).collect();
                if !what.is_empty() {
                    hover(ui.label(RichText::new(what.join(" ・ ")).small().weak()));
                }
                if !makes {
                    return;
                }
                if old && s.fix_auto {
                    ui.label(RichText::new(tr!("自動で直します")).small().color(Pal::of(ui).info()));
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if v.interlaced() && !s.fix_auto {
                        ui.checkbox(&mut f.deinterlace, tr!("インターレースを解除"));
                    }
                    if v.stretched() && !s.fix_auto {
                        ui.checkbox(&mut f.aspect, tr!("比率を反映"));
                    }
                    // 見つけた帯が違っていたら、このファイルだけやめられるように
                    if trims {
                        hover(ui.checkbox(&mut f.letterbox, tr!("レターボックスを削る")));
                    }
                });
            });
            if let Some(v) = thumb {
                let small = bands_picture(ui, &it.path, v, THUMB, red);
                // 自己テストでは、開いて撮る
                if self.open_list == "bands" { small.show_tooltip_ui(large) } else { drop(small.on_hover_ui(large)) }
            }
        });
        (f != it.fix).then_some(f)
    }

    /// できあがりの欄: 見込み → 進み具合 → できたファイル
    fn result(&self, ui: &mut egui::Ui, i: usize, it: &Item, d: Option<&Decision>, prog: Option<((usize, f64), Option<f64>)>, mixed: (bool, bool)) {
        let pal = Pal::of(ui);
        match &it.status {
            Status::Running => {
                let (p, left) = prog.filter(|p| p.0.0 == i).map_or((0.0, None), |p| (p.0.1, p.1));
                let (redone, p) = crate::exec::round_of(p);
                // 終わりまで進んだあとに、目次を先頭へ移す・ディスクまで書き終えるのを待つことがある
                let text = match redone {
                    _ if p > 0.9999 => tr!("仕上げ中...").to_string(),
                    0 => tf!("変換中 {:.0}%", p * 100.0),
                    _ => tf!("作り直し中 {:.0}%", p * 100.0),
                };
                // マルチパスの前半は 1 回目。2 回目の速さはまだ分からないので、残りを出さない
                let first = p < 0.5 && matches!(d.map(|d| &d.kind), Some(Kind::Make(m)) if m.two_passes());
                let left = left.filter(|_| p > 0.02 && p < 0.9999 && !first);
                let text = left.map_or(text.clone(), |l| format!("{text} ・ {}", tf!("残り約 {}", about_time(l))));
                ui.add(egui::ProgressBar::new(p as f32).desired_width(ui.available_width().min(420.0)).text(text));
                if redone > 0 {
                    // 狭い窓では棒の中に収まらないので、下で折り返す
                    ui.add(egui::Label::new(RichText::new(tr!("大きさの上限を超えたので、ビットレートを下げて作り直しています")).small().color(pal.text_weak())).wrap());
                }
            }
            Status::Done(outs) => {
                let names: Vec<String> = outs.iter().map(|o| o.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tf!("済み: {} ({})", names.join(", "), sites::bytes_label(size_of(outs)))).color(pal.ok()));
                    if let Some(f) = outs.first() {
                        if ui.small_button(tr!("フォルダを開く")).clicked() {
                            show_in_folder(f);
                        }
                    }
                });
            }
            Status::Failed(e) => {
                ui.add(egui::Label::new(RichText::new(tf!("失敗: {}", e.lines().last().unwrap_or(e))).color(pal.err())).wrap()).on_hover_text(e.as_str());
            }
            Status::Waiting => {
                let l = match &it.look {
                    None => return,
                    Some(Err(e)) => {
                        ui.add(egui::Label::new(RichText::new(e).color(pal.err())).wrap());
                        return;
                    }
                    Some(Ok(l)) => l,
                };
                if self.custom {
                    ui.label(RichText::new(tr!("(直接入力のコマンドに従う)")).weak());
                    return;
                }
                if self.banding(it) {
                    ui.label(RichText::new(tr!("レターボックスを調べています...")).weak());
                    return;
                }
                let Some(d) = d else { return };
                let e = if let Kind::Make(m) = &d.kind { self.estimate(it, m) } else { None };
                let (fast, text) = outcome(d, l, e);
                if fast {
                    icons::label(ui, Icon::Bolt, Some(pal.ok()), RichText::new(text).color(pal.ok()));
                } else {
                    let color = if d.kind == Kind::Refused { pal.warn() } else { pal.text() };
                    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
                }
                for n in &d.notes {
                    // 元のほうが小さい・少ないことは、大きさの違うものが並んでいるときだけ知らせる (1 つだけなら「元のまま」と出ている)
                    if matches!(n, Note::SmallSource(..)) && !mixed.0 || matches!(n, Note::SlowSource(_)) && !mixed.1 {
                        continue;
                    }
                    ui.add(egui::Label::new(RichText::new(n.text()).small().color(if n.warns() { pal.warn() } else { pal.text_weak() })).wrap());
                }
                if let (Kind::Make(_), Some(Some(e)), true) = (&d.kind, e, self.setup(it).want.purpose != Purpose::Site) {
                    if e.bytes > l.bytes {
                        ui.add(egui::Label::new(RichText::new(tf!("元 ({}) より大きくなります", sites::bytes_label(l.bytes))).small().color(pal.warn())).wrap());
                    }
                }
            }
        }
    }

    // ---- すること ----

    /// 見出しと、一括設定・個別設定の切り替え
    fn heading(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("何をしますか?")).size(16.0).strong());
            ui.add_space(12.0);
            let mut each = self.each;
            choose(ui, &mut each, [(false, tr!("一括設定").to_string()), (true, tr!("個別設定").to_string())], 76.0);
            self.set_each(each);
            ui.add_space(6.0);
            let n = self.items.iter().filter(|i| i.picked).count();
            let text = match self.items.get(self.selected) {
                _ if !each => tr!("一覧の全部に、同じ設定を使います (合わない素材だけ、自動で調整します)").to_string(),
                None => tr!("ファイルを足すと、ファイルごとに設定できます").to_string(),
                Some(_) if n > 1 => tf!("選んでいる {n} 個のファイルの設定を、まとめて変えます"),
                Some(it) => tf!("{} の設定です (上の一覧で選びます。Ctrl・Shift を押しながら、いくつも選べます)", it.name()),
            };
            hint(ui, text);
        });
    }

    fn cards(&mut self, ui: &mut egui::Ui) {
        let gap = 8.0;
        let w = ((ui.available_width() - gap * 2.0) / 3.0).floor();
        // 高さは、いちばん長い説明に合わせてそろえる
        let desc = Purpose::ALL.map(|p| ui.painter().layout(card_text(p).3.to_string(), DESC, Color32::WHITE, w - 54.0).size().y);
        let h = 34.0 + desc.into_iter().fold(0.0, f32::max) + 9.0;
        for row in Purpose::ALL.chunks(3) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for p in row {
                    if card(ui, vec2(w, h), self.now.want.purpose == *p, *p).clicked() {
                        self.now.want.purpose = *p;
                    }
                }
            });
            ui.add_space(2.0);
        }
    }

    fn options(&mut self, ui: &mut egui::Ui) {
        if self.now.want.purpose == Purpose::Custom {
            self.custom_rows(ui);
            ui.add_space(6.0);
        }
        let (sources, most) = self.sources();
        let open_preset = self.open_list == "preset";
        // 選んでいるファイルのエンコーダーと設定で、マルチパスができるか (ファイルがなければ、選べるようにしておく)
        let fit = self.items.get(self.selected).and_then(|it| self.decide(it)).and_then(|d| match &d.kind {
            Kind::Make(m) => Some(exec::passes_fit(&self.ffmpeg, m)),
            Kind::Raw(..) => d.plan.outputs.first().map(|o| lemonteavideo_media::passes::fit(&o.args)),
            _ => None,
        });
        let w = &mut self.now.want;
        // 横に並べた選択肢の高さ (見出しと真ん中をそろえる)
        ui.spacing_mut().interact_size.y = 26.0;
        egui::Grid::new("options").num_columns(2).min_col_width(104.0).min_row_height(26.0).spacing([12.0, 6.0]).show(ui, |ui| {
            match w.purpose {
                Purpose::Site => {
                    ui.label(tr!("サイト"));
                    ui.horizontal(|ui| choose(ui, &mut w.site.site, sites::Site::ALL.map(|s| (s, s.label().to_string())), 104.0));
                    ui.end_row();
                    ui.label(tr!("アカウント"));
                    ui.horizontal(|ui| {
                        for a in sites::Account::ALL {
                            if w.site.site.has_accounts() {
                                ui.radio_value(&mut w.site.account, a, a.label());
                            } else {
                                // アカウントの種類で上限が変わらないサイト: 押せなくする (選んだ値は変えない)
                                ui.add_enabled(false, egui::RadioButton::new(false, a.label())).on_disabled_hover_text(tr!("このサイトは、アカウントの種類で上限が変わりません"));
                            }
                        }
                    });
                    ui.end_row();
                }
                Purpose::Any | Purpose::Web | Purpose::Custom if w.makes() => {
                    let presets = w.purpose.presets();
                    if let Some(now) = w.preset_mut() {
                        ui.label(tr!("形式"));
                        ui.horizontal(|ui| preset_combo(ui, now, presets, open_preset));
                        ui.end_row();
                    }
                    if w.preset() == Some(Preset::Vp9) {
                        ui.label(tr!("エンコーダー"));
                        ui.horizontal(|ui| {
                            choose(ui, &mut w.vp9_cpu, [(false, tr!("自動").to_string()), (true, "CPU".to_string())], 60.0);
                            hint(ui, tr!("自動では、Intel の GPU (QSV) で作れれば QSV で、作れなければ CPU で作ります。CPU は時間がかかりますが、少し小さくなります"));
                        });
                        ui.end_row();
                    }
                    ui.label(tr!("解像度"));
                    let preset = w.preset();
                    let codec = match w.custom.fitting() {
                        VideoMode::Make(c) if w.purpose == Purpose::Custom => Some(c),
                        _ => None,
                    };
                    let size = match w.purpose {
                        Purpose::Any => &mut w.any_size,
                        Purpose::Web => &mut w.web_size,
                        _ => &mut w.custom.size,
                    };
                    size_row(ui, size, preset, codec, &sources);
                    ui.end_row();
                }
                _ => {}
            }
            let (makes, preset) = (w.makes(), w.preset());
            if let Some(f) = w.fps.get_mut(w.purpose as usize).filter(|_| makes) {
                ui.label(tr!("フレームレート"));
                fps_combo(ui, f, most, preset);
                ui.end_row();
            }
            // 引数を自分で決めたときは、画質も引数で
            let own = w.purpose == Purpose::Custom && (w.custom.video_args.is_some() || matches!(w.custom.fitting(), VideoMode::Raw(_)));
            if makes && w.purpose != Purpose::Site && !own {
                ui.label(tr!("画質"));
                ui.horizontal(|ui| choose(ui, &mut w.quality, Quality::ALL.map(|q| (q, q.label().to_string())), 76.0)).response.on_hover_text(tr!("「きれい」はファイルが大きめに、「小さめ」は画質が少し落ちます"));
                ui.end_row();
            }
            if let Some(l) = w.limit_mut() {
                ui.label(tr!("大きさを決める"));
                limit_row(ui, l);
                ui.end_row();
            }
            // 動画サイト向けは GPU などのエンコーダーだけなので、出さない
            if makes && w.purpose != Purpose::Site {
                ui.label(tr!("マルチパス"));
                ui.vertical(|ui| {
                    use lemonteavideo_media::passes;
                    match fit.and_then(passes::Fit::why_not) {
                        Some(why) => {
                            ui.add_enabled(false, egui::Checkbox::new(&mut false, passes::label())).on_disabled_hover_text(why);
                            hint(ui, why);
                        }
                        None => {
                            ui.checkbox(&mut w.multipass, passes::label()).on_hover_text(passes::hint());
                        }
                    }
                });
                ui.end_row();
            }
            if makes && w.purpose != Purpose::Custom {
                ui.label(tr!("音声"));
                ui.horizontal(|ui| {
                    if w.purpose == Purpose::Site {
                        // 高音質: 選べないサイトでは、決まった形で押せなくする (選んだ値は変えない)
                        let fixed = match w.site.profile().audio {
                            _ if w.no_audio => Some((w.site.high_quality, tr!("「音声なし」のときは選べません"))),
                            AudioRule::Pcm => Some((true, tr!("このサイトでは、音声をいつも PCM (圧縮しない音声) で書き出します"))),
                            AudioRule::Auto => Some((false, tr!("このサイトでは、投稿したあとに音声が AAC 128kbps に変換され高い音が削られるため、高音質になりません"))),
                            AudioRule::PcmOrAac => None,
                        };
                        match fixed {
                            Some((mut on, why)) => {
                                ui.add_enabled(false, egui::Checkbox::new(&mut on, tr!("高音質"))).on_disabled_hover_text(why);
                            }
                            None => {
                                ui.checkbox(&mut w.site.high_quality, tr!("高音質")).on_hover_text(tr!("音声を必ず PCM (圧縮しない音声) で書き出します。オフのときは、長い動画で大きさの上限に収まるように自動で AAC にします"));
                            }
                        }
                        ui.add_space(12.0);
                    }
                    ui.checkbox(&mut w.no_audio, tr!("音声なし")).on_hover_text(tr!("音声トラックを入れずに、映像だけを書き出します"));
                });
                ui.end_row();
            }
            if makes {
                ui.label("");
                ui.scope(|ui| {
                    // 長いので、入らなければ改行する (はみ出すと、下の説明の幅まで広がって切れる)
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    ui.checkbox(&mut w.keep, tr!("作り直さなくてよい映像は、そのまま入れる (条件が合う場合は、速くて、画質も落ちません)"));
                });
                ui.end_row();
                vr_row(ui, &mut w.vr);
                // VR の動画では、帯を削らない (絵のない所も、向きの決まりのうち)
                ui.label(tr!("レターボックス"));
                ui.horizontal(|ui| {
                    choose(ui, &mut self.now.letterbox, [(true, tr!("自動で削る").to_string()), (false, tr!("残す").to_string())], 60.0);
                    hint(ui, tr!("上下や左右に余った帯 (黒など) を見つけて削ります。決まった比率 (16:9・4:3・2.387:1 など) に近ければ、その比率に合わせます"));
                });
                ui.end_row();
                ui.label(tr!("古い映像の直し"));
                ui.horizontal(|ui| {
                    choose(ui, &mut self.now.fix_auto, [(true, tr!("自動").to_string()), (false, tr!("手動").to_string())], 60.0);
                    hint(ui, tr!("インターレースの解除と、画素の縦横比の反映。手動では、上の一覧でファイルごとに選びます"));
                });
                ui.end_row();
            }
        });
        if matches!(self.now.want.purpose, Purpose::Remux | Purpose::Audio) {
            self.format_row(ui);
        }
        if self.now.want.purpose == Purpose::Remux {
            ui.add_space(6.0);
            egui::Grid::new("remux-vr").num_columns(2).min_col_width(104.0).spacing([12.0, 6.0]).show(ui, |ui| vr_row(ui, &mut self.now.want.vr));
        }
    }

    /// 自己テスト (`--open-list 名前`): 開いた一覧を撮る
    fn open_for_shot(&self, ui: &egui::Ui, name: &str, id: &str) {
        if self.open_list == name {
            open_popup(ui, id);
        }
    }

    /// AAC のエンコーダーの説明
    fn aac_note(&self) -> String {
        match self.now.aac {
            AacEncoder::CoreAudio => tr!("AAC: この PC の CoreAudio AAC を使います (音声を取り出して符号化し、まとめ直します)。モノラルは CoreAudio AAC の上限の 256kbps になります"),
            AacEncoder::Fdk => tr!("AAC: libfdk_aac を使います (サンプリング周波数の 6 倍 × チャンネル数のビットレート)"),
            AacEncoder::Ffmpeg => tr!("AAC: FFmpeg の AAC を使います"),
        }
        .to_string()
    }

    /// AAC のエンコーダーを選ぶ欄
    fn aac_combo(&mut self, ui: &mut egui::Ui) {
        ui.label(tr!("AAC のエンコーダー"));
        let w = combo_width(ui, self.aac_choices.iter().map(|a| a.label().to_string()));
        egui::ComboBox::from_id_salt("aac").width(w).height(combo_height(ui)).selected_text(self.now.aac.label()).show_ui(ui, |ui| {
            for a in &self.aac_choices {
                ui.selectable_value(&mut self.now.aac, *a, a.label());
            }
        });
    }

    /// カスタムの欄: コンテナ・映像のエンコーダーと引数・音声のエンコーダーと引数。動画編集の書き出しの「custom」と同じ並び・部品
    fn custom_rows(&mut self, ui: &mut egui::Ui) {
        let all = self.encoders.lock().unwrap().clone().unwrap_or_default();
        let uses_aac = self.uses_aac();
        let title = tr!("ffmpeg のすべてのエンコーダー");
        let named = |list: &[(String, String)], e: &str| list.iter().find(|x| x.0 == e).map_or(e.to_string(), |x| x.1.clone());
        egui::Grid::new("custom").num_columns(2).min_col_width(104.0).spacing([12.0, 8.0]).show(ui, |ui| {
            // コンテナ
            ui.label(tr!("コンテナ"));
            ui.vertical(|ui| {
                let was = self.now.want.custom;
                self.open_for_shot(ui, "container", CONTAINER_LIST);
                egui::ComboBox::from_id_salt(CONTAINER_LIST).width(300.0).height(combo_height(ui)).selected_text(VIDEO_FORMATS[was.container].label).show_ui(ui, |ui| {
                    for g in Group::ORDER {
                        ui.label(RichText::new(g.label()).small().weak());
                        for (i, f) in VIDEO_FORMATS.iter().enumerate().filter(|f| f.1.group == g) {
                            ui.selectable_value(&mut self.now.want.custom.container, i, format!("  {}", f.label)).on_hover_text(lemonteavideo_i18n::tr(f.desc));
                        }
                    }
                });
                // コンテナを変えて、選んでいた形式が入れられなくなったら: 映像は入れられるものに (`Custom::fitting`)、音声は「そのまま」に。引数は標準に戻す
                let c = &mut self.now.want.custom;
                if c.fitting() != was.fitting() {
                    c.video_args = None;
                }
                if matches!(c.audio, AudioMode::Convert(f) if !plan::audio_fits(c.container, f)) {
                    (c.audio, c.audio_args) = (AudioMode::Keep, None);
                }
                hint(ui, lemonteavideo_i18n::tr(VIDEO_FORMATS[c.container].desc));
            });
            ui.end_row();
            // 映像
            let c = self.now.want.custom;
            let f = &VIDEO_FORMATS[c.container];
            let not_in = || tf!("{} に入れられません", f.label);
            let shown = c.fitting();
            ui.label(tr!("映像"));
            ui.vertical(|ui| {
                let mut groups = vec![("", vec![VideoMode::Keep, VideoMode::Remove].into_iter().map(|v| Choice { key: format!("{KNOWN}{}", v.id()), label: v.label().into(), hint: "", refused: None }).collect())];
                groups.extend(Group::ORDER.map(|g| {
                    let of = Codec::ALL.into_iter().filter(|c| c.group() == g).map(|x| {
                        let refused = if !VideoMode::Make(x).fits(c.container) { Some(not_in()) } else if !x.available() { Some(tr!("この PC では作れません").into()) } else { None };
                        Choice { key: format!("{KNOWN}{}", x.id()), label: x.label().into(), hint: x.desc(), refused }
                    });
                    (g.codec_label(), of.collect())
                }));
                let (key, text) = match shown {
                    VideoMode::Raw(e) => (e.to_string(), named(&all.0, e)),
                    v => (format!("{KNOWN}{}", v.id()), v.label().to_string()),
                };
                self.open_for_shot(ui, "video", VIDEO_LIST);
                if let Some(v) = pick(ui, VIDEO_LIST, (&key, &text), &mut self.search[0], &groups, title, &all.0) {
                    let now = &mut self.now.want.custom;
                    now.video = v.strip_prefix(KNOWN).map_or(Some(VideoMode::Raw(plan::intern(&v))), VideoMode::from_id).unwrap_or(now.video);
                    now.video_args = None;
                } else if match shown { VideoMode::Make(c) => !c.in_parts() && c.os_encoder().is_none(), VideoMode::Raw(_) => true, _ => false } {
                    // 標準の引数は、選んでいる最初の動画に合わせて出す
                    let look = self.items.iter().filter(|i| !self.each || i.picked).find_map(|i| i.found().filter(|l| l.is_video()));
                    if let Some((_, standard)) = standard_video(look, &self.now.want, |m| crate::exec::first(&self.ffmpeg, m)) {
                        let mut args = c.video_args.map_or_else(|| standard.clone(), String::from);
                        args_row(ui, &mut args, &standard, tr!("映像の引数"));
                        self.now.want.custom.video_args = (args != standard).then(|| plan::intern(&args));
                    }
                }
                if let VideoMode::Make(c) = shown {
                    hint(ui, c.desc());
                }
            });
            ui.end_row();
            // 音声
            ui.label(tr!("音声"));
            ui.vertical(|ui| {
                let simple = |a: AudioMode| if a == AudioMode::Keep { ("keep", tr!("そのまま (無劣化)")) } else { ("none", tr!("入れない")) };
                let mut groups = vec![("", vec![AudioMode::Keep, AudioMode::Remove].into_iter().map(|a| Choice { key: format!("{KNOWN}{}", simple(a).0), label: simple(a).1.into(), hint: "", refused: None }).collect())];
                groups.extend(Group::ORDER.map(|g| {
                    let of = AudioFormat::ALL.into_iter().filter(|x| x.group() == g).map(|x| Choice { key: format!("{KNOWN}{}", x.codec()), label: x.name().into(), hint: x.desc(), refused: (!plan::audio_fits(c.container, x)).then(not_in) });
                    (g.codec_label(), of.collect())
                }));
                let (key, text) = match c.audio {
                    AudioMode::Raw(e) => (e.to_string(), named(&all.1, e)),
                    AudioMode::Convert(x) => (format!("{KNOWN}{}", x.codec()), x.name().to_string()),
                    a => (format!("{KNOWN}{}", simple(a).0), simple(a).1.to_string()),
                };
                self.open_for_shot(ui, "audio", AUDIO_LIST);
                let picked = pick(ui, AUDIO_LIST, (&key, &text), &mut self.search[1], &groups, title, &all.1);
                if let Some(a) = &picked {
                    let now = &mut self.now.want.custom;
                    now.audio = match a.strip_prefix(KNOWN) {
                        None => AudioMode::Raw(plan::intern(a)),
                        Some("keep") => AudioMode::Keep,
                        Some("none") => AudioMode::Remove,
                        Some(id) => AudioFormat::ALL.into_iter().find(|x| x.codec() == id).map_or(now.audio, AudioMode::Convert),
                    };
                    now.audio_args = None;
                }
                if uses_aac {
                    ui.horizontal(|ui| self.aac_combo(ui));
                }
                if let (None, Some(e)) = (&picked, c.sound_encoder(self.now.aac)) {
                    let standard = lemonteavideo_media::encoders::recommended_audio_args(e);
                    let mut args = c.audio_args.unwrap_or(standard).to_string();
                    args_row(ui, &mut args, standard, tr!("音声の引数"));
                    self.now.want.custom.audio_args = (args != standard).then(|| plan::intern(&args));
                }
                match c.audio {
                    AudioMode::Keep => hint(ui, tf!("変換しないでコピーします。{} に入れられない音声だけ {} に変換します", f.label, f.audio_to.name())),
                    AudioMode::Convert(x) => hint(ui, x.desc()),
                    _ => {}
                }
                if uses_aac {
                    hint(ui, self.aac_note());
                }
                if matches!(shown, VideoMode::Make(c) if c.group() == Group::Legacy) || matches!(c.audio, AudioMode::Convert(x) if x.group() == Group::Legacy) {
                    hint(ui, tr!("レガシーのコーデックは、品質が落ちる可能性が高いです"));
                }
            });
            ui.end_row();
        });
    }

    /// 形式を選ぶ行: コンテナ（カスタム・形式だけ変える）・映像（カスタム）・音声・AAC のエンコーダーを横に並べる
    fn format_row(&mut self, ui: &mut egui::Ui) {
        let remux = self.now.want.purpose == Purpose::Remux;
        let uses_aac = self.uses_aac();
        let container = self.now.want.container;
        ui.horizontal(|ui| {
            if remux {
                ui.label(tr!("コンテナ"));
                let w = combo_width(ui, VIDEO_FORMATS.iter().map(|f| format!("  {}", f.label)));
                self.open_for_shot(ui, "container", CONTAINER_LIST);
                egui::ComboBox::from_id_salt(CONTAINER_LIST).width(w).height(combo_height(ui)).selected_text(VIDEO_FORMATS[container].label).show_ui(ui, |ui| {
                    for g in Group::ORDER {
                        ui.label(RichText::new(g.label()).small().weak());
                        for (i, f) in VIDEO_FORMATS.iter().enumerate().filter(|f| f.1.group == g) {
                            ui.selectable_value(&mut self.now.want.container, i, format!("  {}", f.label)).on_hover_text(lemonteavideo_i18n::tr(f.desc));
                        }
                    }
                });
                ui.add_space(14.0);
            }
            ui.label(if remux { tr!("音声") } else { tr!("音声の形式") });
            // 今の選択 (そのまま / 形式 / 入れない)
            let mut now = if remux { self.now.want.audio } else { self.now.want.sound.map_or(AudioMode::Keep, AudioMode::Convert) };
            let shown = match now {
                AudioMode::Keep => tr!("そのまま (無劣化)").to_string(),
                AudioMode::Convert(f) if remux => f.name().to_string(),
                AudioMode::Convert(f) => f.label().to_string(),
                AudioMode::Remove => tr!("入れない").to_string(),
                AudioMode::Raw(e) => e.to_string(),
            };
            let keep_hint = if remux { tf!("変換しないでコピーします。{} に入れられない音声だけ {} に変換します", VIDEO_FORMATS[container].label, VIDEO_FORMATS[container].audio_to.name()) } else { tr!("変換しないで取り出します (無劣化)").to_string() };
            let w = combo_width(ui, AudioFormat::ALL.into_iter().map(|f| format!("  {}", f.label())).chain([tr!("そのまま (無劣化)"), tr!("入れない")].map(String::from)));
            self.open_for_shot(ui, "audio", AUDIO_LIST);
            egui::ComboBox::from_id_salt(AUDIO_LIST)
                .width(w)
                .height(combo_height(ui))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut now, AudioMode::Keep, tr!("そのまま (無劣化)")).on_hover_text(keep_hint);
                    if remux {
                        ui.selectable_value(&mut now, AudioMode::Remove, tr!("入れない"));
                    }
                    ui.separator();
                    for g in Group::ORDER {
                        ui.label(RichText::new(g.codec_label()).small().weak());
                        for f in AudioFormat::ALL.into_iter().filter(|f| f.group() == g) {
                            let fits = !remux || plan::audio_fits(container, f);
                            let text = format!("  {}", if remux { f.name() } else { f.label() });
                            let r = ui.add_enabled(fits, egui::Button::selectable(now == AudioMode::Convert(f), text));
                            let r = if fits { r.on_hover_text(f.desc()) } else { r.on_disabled_hover_text(tf!("{} に入れられません", VIDEO_FORMATS[container].label)) };
                            if r.clicked() {
                                now = AudioMode::Convert(f);
                            }
                        }
                    }
                })
                .response
                .on_hover_text(tr!("非可逆 (Opus / AAC / Vorbis / WMA / MP3 / MP2) は、変換を繰り返すほど劣化します (写真の JPEG のように)。大きさを減らしたいとき向け。可逆 (FLAC / WAV) は劣化しません (PNG のように)。編集の中間データや品質重視向け"));
            match now {
                a if remux => self.now.want.audio = a,
                AudioMode::Convert(f) => self.now.want.sound = Some(f),
                _ => self.now.want.sound = None,
            }
            if uses_aac {
                ui.add_space(14.0);
                self.aac_combo(ui);
            }
        });
        // コンテナを変えて、選んでいた音声の形式が入れられなくなったら「そのまま」に戻す
        let w = &mut self.now.want;
        if matches!(w.audio, AudioMode::Convert(f) if !plan::audio_fits(w.container, f)) {
            w.audio = AudioMode::Keep;
        }
        // 説明（1 行ずつ）
        let mut notes = Vec::new();
        let format = if remux {
            let w = &self.now.want;
            let f = &VIDEO_FORMATS[w.container];
            notes.push(format!("{}: {}", f.label, lemonteavideo_i18n::tr(f.desc)));
            match w.audio {
                AudioMode::Convert(f) => Some(f),
                // 「そのまま」でも、コンテナに入れられない音声は変換する (AVI・WMV・MPG では、レガシーのものに)
                AudioMode::Keep if self.items.iter().filter(|i| !self.each || i.picked).filter_map(Item::found).any(|l| l.is_video() && l.audio().any(|(_, s)| !f.takes_audio(&s.codec))) => Some(f.audio_to),
                _ => None,
            }
        } else {
            notes.push(tr!("音声が複数あれば 1 つずつ別のファイルにします").to_string());
            self.now.want.sound
        };
        notes.extend(format.map(|f| format!("{}: {}", f.name(), f.desc())));
        if format.is_some_and(|f| f.group() == Group::Legacy) {
            notes.push(tr!("レガシーのコーデックは、品質が落ちる可能性が高いです").into());
        }
        notes.extend(uses_aac.then(|| self.aac_note()));
        if remux && self.items.iter().filter(|i| !self.each || i.picked).filter_map(Item::found).any(|l| !l.is_video()) {
            notes.push(tr!("音声のファイルは、コンテナに関係なく音声だけのファイルにします").into());
        }
        for n in notes {
            ui.label(RichText::new(n).small().weak());
        }
    }

    // ---- 選択中のファイルのトラック ----

    fn tracks(&mut self, ui: &mut egui::Ui, busy: bool) {
        let Some(it) = self.items.get(self.selected).filter(|i| i.found().is_some()) else { return };
        let title = tf!("入れるトラックを選ぶ: {}", it.name());
        let open = egui::CollapsingHeader::new(title).id_salt("tracks").default_open(self.tracks_open);
        open.show(ui, |ui| {
            let it = &self.items[self.selected];
            let Some(d) = self.decide(it) else { return };
            let want = self.setup(it).want;
            let makes = want.makes();
            let keep = if makes { &it.keep_make } else { &it.keep_copy };
            let mut toggle = None;
            egui::Grid::new("streams").striped(true).num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
                for (k, (s, act)) in d.plan.streams.iter().enumerate() {
                    // 映像を作り直す用途では、映像は 1 本に決まっている。選べるのは音声 (サイトに投稿するものは 1 本だけ) と、カスタムの字幕
                    let custom = want.purpose == Purpose::Custom;
                    let free = match s.kind {
                        StreamKind::Audio => if custom { want.custom.audio != AudioMode::Remove } else { !want.no_audio },
                        StreamKind::Subtitle => custom,
                        _ => false,
                    };
                    let can = !busy && !self.custom && (!makes || free);
                    let mut on = if makes && !free { !matches!(act, Action::Drop(_)) } else { keep.get(k).copied().unwrap_or(true) };
                    if ui.add_enabled(can, egui::Checkbox::new(&mut on, format!("{} {}", s.kind.label(), s.index))).changed() {
                        toggle = Some(k);
                    }
                    ui.label(&s.codec);
                    ui.label(RichText::new(&s.detail).small());
                    let color = match act {
                        Action::Copy => Pal::of(ui).ok(),
                        Action::Convert(_) => Pal::of(ui).info(),
                        Action::Drop(_) => ui.visuals().weak_text_color(),
                        Action::Refuse(_) => Pal::of(ui).warn(),
                    };
                    ui.label(RichText::new(if self.custom { tr!("(直接入力のコマンドに従う)").to_string() } else { act.label() }).color(color));
                    ui.end_row();
                }
            });
            let Some(k) = toggle else { return };
            let site = want.purpose == Purpose::Site;
            let it = &mut self.items[self.selected];
            let keep = if makes { &mut it.keep_make } else { &mut it.keep_copy };
            let on = !keep[k];
            if site && on {
                keep.fill(false);
            }
            keep[k] = on;
            it.status = Status::Waiting;
        });
    }

    // ---- ffmpeg のコマンド（上級者向け） ----

    fn command(&mut self, ui: &mut egui::Ui, busy: bool) {
        egui::CollapsingHeader::new(tr!("ffmpeg のコマンド (上級者向け)")).id_salt("command").default_open(self.command_open).show(ui, |ui| {
            // 今の設定のコマンド (映像を作り直すときは、この PC で使うエンコーダーのもの)
            let d = self.items.get(self.selected).and_then(|it| self.decide(it));
            let mut now = Vec::new();
            if let Some(d) = &d {
                for o in &d.plan.outputs {
                    now.push((o.ext.clone(), if let Kind::Make(m) = &d.kind { exec::command(&self.ffmpeg, m) } else { o.args.clone() }));
                }
            }
            if !self.custom {
                for (_, a) in &now {
                    let mut s = plan::shown(&plan::join_args(a));
                    ui.add(egui::TextEdit::multiline(&mut s).desired_rows(2).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                }
            }
            ui.add_enabled_ui(!busy, |ui| {
                let was = self.custom;
                ui.checkbox(&mut self.custom, tr!("コマンドを自分で書く (一覧の全部のファイルに使う)"));
                if self.custom && !was && self.custom_text.trim().is_empty() {
                    // 今の設定のコマンドから始める
                    self.custom_text = now.first().map_or_else(
                        || plan::shown(&format!("-hide_banner -y -i {} -c copy {}.mkv", plan::IN, plan::OUT)),
                        |(ext, a)| {
                            let mut a = a.clone();
                            if let Some(l) = a.last_mut() {
                                *l = format!("{}.{ext}", plan::OUT);
                            }
                            plan::shown(&plan::join_args(&a))
                        },
                    );
                }
                if self.custom {
                    ui.add(egui::TextEdit::multiline(&mut self.custom_text).desired_rows(3).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                    ui.label(
                        RichText::new(tf!(
                            "入力は {in}、出力は {out}.拡張子 と書きます (出力は保存先のフォルダに元のファイルと同じ名前で作ります。同じ名前があれば上書きせず名前を変えます)。CoreAudio AAC は -c:a aac_at -b:a 320k と書きます (そのときは音声を -map 0:番号 で指定し、音声の加工はしないでください)",
                            in = plan::shown(plan::IN),
                            out = plan::shown(plan::OUT)
                        ))
                        .small()
                        .weak(),
                    );
                } else if matches!(d.as_ref().map(|d| &d.kind), Some(Kind::Make(m)) if m.work.tone.is_some()) {
                    ui.label(RichText::new(tr!("hdr.cube は、変換のときに作って使う色の表です (自分で書くコマンドでは使えません)")).small().weak());
                }
                if now.iter().any(|(_, a)| own_video::uses(a)) {
                    ui.label(RichText::new(tr!("wmv3_mf と vc1_mf は、OS に入っているエンコーダーです (ffmpeg にはないので、このアプリの中で作ります)")).small().weak());
                }
            });
            ui.label(RichText::new(format!("ffmpeg: {}", self.ffmpeg.display())).small().weak());
        });
    }

    // ---- 下: 保存先と「変換する」 ----

    fn bottom(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr!("保存先")).strong());
                ui.radio_value(&mut self.use_out_dir, false, tr!("元のファイルと同じフォルダ"));
                ui.radio_value(&mut self.use_out_dir, true, tr!("次のフォルダ:"));
                let shown = if self.out_dir.as_os_str().is_empty() { tr!("(まだ選んでいません)").to_string() } else { self.out_dir.to_string_lossy().into_owned() };
                let missing = !self.out_dir.as_os_str().is_empty() && !self.out_dir_seen.ok(ui.ctx(), &self.out_dir);
                let text = RichText::new(shown);
                let text = if missing { text.color(Pal::of(ui).err()) } else if self.use_out_dir { text } else { text.weak() };
                if ui.button(tr!("選ぶ...")).clicked() {
                    let mut d = rfd::FileDialog::new().set_title(tr!("保存先のフォルダ"));
                    if self.out_dir.is_dir() {
                        d = d.set_directory(&self.out_dir);
                    }
                    if let Some(f) = d.pick_folder() {
                        self.out_dir = f;
                        self.use_out_dir = true;
                    }
                }
                let r = ui.add(egui::Label::new(text).truncate());
                if missing {
                    r.on_hover_text(tr!("このフォルダはありません"));
                }
            });
            if self.use_out_dir && self.out_dir.as_os_str().is_empty() {
                ui.label(RichText::new(tr!("フォルダを選ぶまでは、元のファイルと同じフォルダに作ります")).small().weak());
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if busy {
                if ui.add(egui::Button::new(tr!("中止")).min_size(vec2(120.0, 32.0))).clicked() {
                    self.soon = false;
                    if let Some(r) = &self.running {
                        r.cancel.store(true, Ordering::Relaxed);
                    }
                }
                ui.spinner();
                if self.soon {
                    ui.label(tr!("ファイルを調べ終わったら始めます..."));
                }
                if let Some(r) = self.running.as_ref().filter(|r| r.jobs.len() > 1) {
                    let k = r.jobs.iter().position(|j| *j == r.since.0.0).unwrap_or(0) + 1;
                    ui.label(tf!("{} 個のうち {k} 個目", r.jobs.len()));
                }
            } else {
                let n = self.items.iter().filter(|i| self.waits(i) || self.unknown(i)).count();
                if ui.add_enabled(n > 0, lemonteavideo_ui::theme::primary_button(ui, &tf!("変換する ({n} 個)")).min_size(vec2(170.0, 32.0))).clicked() {
                    self.go();
                }
                if let Some(t) = self.total() {
                    ui.label(RichText::new(t).weak());
                }
            }
            if !self.message.is_empty() {
                ui.label(&self.message);
            }
        });
    }

    /// 全部でかかる時間 (映像を作り直すものだけ。写すだけのものは、すぐ終わる)
    fn total(&self) -> Option<String> {
        if self.custom || !self.message.is_empty() {
            return None;
        }
        let mut secs = 0.0;
        let mut makes = false;
        for it in self.items.iter().filter(|i| self.waits(i)) {
            if let Kind::Make(m) = self.decide(it)?.kind {
                makes = true;
                match self.estimate(it, &m) {
                    None => return Some(tr!("見込みを計算中...").into()),
                    Some(None) => return None,
                    Some(Some(e)) => secs += e.seconds,
                }
            }
        }
        makes.then(|| tf!("全部で約 {}", about_time(secs)))
    }
}

/// VR の動画のメタデータを選ぶ行
fn vr_row(ui: &mut egui::Ui, now: &mut Option<Vr>) {
    ui.label(tr!("VR のメタデータ"));
    ui.horizontal(|ui| {
        lemonteavideo_ui::vr::combo(ui, "vr", now);
        hint(ui, lemonteavideo_ui::vr::about());
    });
    ui.end_row();
}

/// 部品の右に出す説明。右の端までに入らなければ、改行する (横に並べた所のふつうの文字は、改行せずに切れる)
fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text).small().weak()).wrap());
}

/// 一覧に出す、帯を見つけた映像の絵の大きさ
const THUMB: egui::Vec2 = vec2(64.0, 40.0);

/// 帯を見つけた映像の 1 コマを、`most` に収まる大きさで出す。`red` なら、削る所を赤く塗る
fn bands_picture(ui: &mut egui::Ui, path: &std::path::Path, v: &Picture, most: egui::Vec2, red: bool) -> egui::Response {
    let (Some(l), Some(t)) = (&v.letterbox, trimmed(v, Fix::AUTO)) else { return ui.label("") };
    let s = &l.sample;
    let id = egui::Id::unique(("bands", path, std::sync::Arc::as_ptr(&s.rgb) as usize));
    let texture = ui.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgb([s.width as usize, s.height as usize], &s.rgb);
        let t = ui.ctx().load_texture("bands", image, egui::TextureOptions::LINEAR);
        ui.data_mut(|d| d.insert_temp(id, t.clone()));
        t
    });
    // 再生したときの形で (画素の縦横比と、回して見せる向き)
    let turns = v.turn.rem_euclid(360) / 90;
    let raw = vec2(v.width as f32 * v.scan.sample_aspect.map_or(1.0, |a| a.as_f64() as f32), v.height as f32);
    let shown = if turns % 2 == 1 { vec2(raw.y, raw.x) } else { raw };
    let size = shown * (most.x / shown.x).min(most.y / shown.y);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    // 元の画素の位置を、画面の位置に
    let at = |x: f32, y: f32| {
        let (x, y) = (x / v.width as f32, y / v.height as f32);
        let (x, y) = match turns {
            1 => (1.0 - y, x),
            2 => (1.0 - x, 1.0 - y),
            3 => (y, 1.0 - x),
            _ => (x, y),
        };
        let x = if v.mirror { 1.0 - x } else { x };
        rect.min + vec2(x * size.x, y * size.y)
    };
    let (w, h) = (v.width as f32, v.height as f32);
    let mut mesh = egui::Mesh::with_texture(texture.id());
    for (x, y, uv) in [(0.0, 0.0, (0.0, 0.0)), (w, 0.0, (1.0, 0.0)), (w, h, (1.0, 1.0)), (0.0, h, (0.0, 1.0))] {
        mesh.vertices.push(egui::epaint::Vertex { pos: at(x, y), uv: egui::pos2(uv.0, uv.1), color: Color32::WHITE });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    ui.painter().add(egui::Shape::mesh(mesh));
    let c = t.crop;
    let (x0, y0, x1, y1) = (c.x as f32, c.y as f32, (c.x + c.width) as f32, (c.y + c.height) as f32);
    let color = Color32::from_rgba_unmultiplied(230, 50, 50, 130);
    for (a, b) in [((0.0, 0.0), (w, y0)), ((0.0, y1), (w, h)), ((0.0, y0), (x0, y1)), ((x1, y0), (w, y1))].into_iter().filter(|_| red) {
        ui.painter().rect_filled(egui::Rect::from_two_pos(at(a.0, a.1), at(b.0, b.1)), 0.0, color);
    }
    response
}

/// 中身の幅の上限（全画面でも、カードや設定が伸びすぎないように）
const MAX_WIDTH: f32 = 1240.0;

/// 幅を `MAX_WIDTH` までにして、中央に置く
fn centered(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let mut r = ui.available_rect_before_wrap();
    let pad = ((r.width() - MAX_WIDTH) / 2.0).max(0.0).floor();
    (r.min.x, r.max.x) = (r.min.x + pad, r.max.x - pad);
    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.set_width(r.width());
        add(ui);
    });
}

/// カードの説明の字
const DESC: egui::FontId = egui::FontId::proportional(11.5);

/// 「何をしますか?」の 1 枚
fn card(ui: &mut egui::Ui, size: egui::Vec2, on: bool, p: Purpose) -> egui::Response {
    let (icon, title, paren, desc, fast) = card_text(p);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    let (w, enabled) = (size.x, ui.is_enabled());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, enabled, on, format!("{title}{paren}")));
    let pal = Pal::of(ui);
    let hovered = enabled && r.hovered();
    let fill = if on { pal.accent_fill(46) } else if hovered { pal.hover() } else { pal.pick(Color32::from_gray(38), Color32::from_gray(250)) };
    let border = if on { egui::Stroke::new(2.0, pal.accent()) } else { egui::Stroke::new(1.0, pal.pick(Color32::from_gray(72), Color32::from_gray(200))) };
    let (strong, weak) = if enabled { (pal.gray(245), pal.text_weak()) } else { (pal.text_disabled(), pal.text_disabled()) };
    let painter = ui.painter();
    painter.rect(rect, 8.0, fill, border, egui::StrokeKind::Inside);
    icons::paint_at(painter, rect.left_top() + vec2(22.0, 21.0), 20.0, icon, if on && enabled { pal.accent() } else { strong });
    // 題: 「どこでも再生 (legacy)」の、かっこの中は薄く
    let mut job = egui::text::LayoutJob::default();
    let font = |s: f32| egui::FontId::proportional(s);
    job.append(title, 0.0, egui::TextFormat::simple(font(15.5), strong));
    job.append(paren, 0.0, egui::TextFormat::simple(font(13.0), weak));
    job.wrap = egui::text::TextWrapping::truncate_at_width(w - 60.0);
    let g = painter.layout_job(job);
    painter.galley(rect.left_top() + vec2(42.0, 21.0 - g.size().y / 2.0), g, strong);
    let g = painter.layout(desc.to_string(), DESC, weak, w - 54.0);
    painter.galley(rect.left_top() + vec2(42.0, 34.0), g, weak);
    if fast && icon != Icon::Bolt {
        icons::paint_at(painter, rect.right_top() + vec2(-16.0, 16.0), 12.0, Icon::Bolt, if enabled { pal.ok() } else { weak });
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r
}

/// 横に並べた選択肢（1 つだけ選ぶ）
fn choose<T: PartialEq + Copy>(ui: &mut egui::Ui, now: &mut T, all: impl IntoIterator<Item = (T, String)>, min_w: f32) {
    ui.spacing_mut().item_spacing.x = 4.0;
    for (v, text) in all {
        if ui.add(egui::Button::selectable(*now == v, text).min_size(vec2(min_w, 26.0))).clicked() {
            *now = v;
        }
    }
}

/// 解像度 `z` を選べない理由 (選べるなら None)。`preset`・`codec` は選んだ形式 (`codec` はカスタムのとき)、`sources` は一覧の映像の大きさ
fn size_refused(z: Size, preset: Option<Preset>, codec: Option<Codec>, sources: &[(u32, u32)]) -> Option<String> {
    if let Some((c, most)) = codec.and_then(|c| Some((c, c.most()?))).filter(|(_, most)| z.larger_than(most.0)) {
        Some(Note::Most(c, most.1).text())
    } else if !sources.is_empty() && sources.iter().all(|s| z.larger_than(*s)) {
        Some(tr!("元の映像より大きいので選べません").into())
    } else {
        let preset = preset.filter(|p| if z == Size::Original { sources.iter().any(|s| p.over(*s)) } else { most_size(*p).is_some_and(|most| z.above(most)) })?;
        Some(preset.size_reason().into())
    }
}

/// 選んだ形にして見せるもの。選んであった値が選べなくなったら、同じ結果になるものにする (選んだ形式の上限か、元のほうが小さければ「元のまま」)。
/// 選んだ値そのものは、形式を戻したとき・大きい映像を足したときのために残す
fn shown_size(now: Size, preset: Option<Preset>, codec: Option<Codec>, sources: &[(u32, u32)]) -> Size {
    let ok = |z: &Size| size_refused(*z, preset, codec, sources).is_none();
    Some(now).filter(ok).or(preset.and_then(most_size).filter(ok)).unwrap_or(Size::Original)
}

fn size_row(ui: &mut egui::Ui, now: &mut Size, preset: Option<Preset>, codec: Option<Codec>, sources: &[(u32, u32)]) {
    let shown = shown_size(*now, preset, codec, sources);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for z in (if preset.is_some_and(|p| p.most().is_some()) { Purpose::Any } else { Purpose::Web }).sizes() {
            let why = size_refused(*z, preset, codec, sources);
            let r = ui.add_enabled(why.is_none(), egui::Button::selectable(shown == *z, z.label()).min_size(vec2(48.0, 26.0)));
            let r = if *z == Size::Original { r } else { r.on_hover_text(tr!("これより大きい映像だけを、ここまで小さくします (元より大きくはしません)")) };
            if r.on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                *now = *z;
            }
        }
    });
}

/// 決まった組み合わせの形式
fn preset_combo(ui: &mut egui::Ui, now: &mut Preset, presets: &[Preset], open: bool) {
    let w = combo_width(ui, presets.iter().map(|p| p.label().to_string()));
    if open {
        open_popup(ui, PRESET_LIST);
    }
    egui::ComboBox::from_id_salt(PRESET_LIST).width(w).height(combo_height(ui)).selected_text(now.label()).show_ui(ui, |ui| {
        for p in presets {
            ui.selectable_value(now, *p, p.label());
        }
    });
    if let Some(text) = now.hint() {
        hint(ui, text);
    }
}

/// 大きさを決める: しない・よく使う大きさ・好きな大きさ
fn limit_row(ui: &mut egui::Ui, now: &mut Option<u32>) {
    ui.horizontal(|ui| {
        choose(ui, now, std::iter::once((None, tr!("しない").to_string())).chain([10, 100, 500, 1000].map(|m| (Some(m), sites::bytes_label(m as u64 * 1_000_000)))), 62.0);
        if let Some(mb) = now {
            ui.add_space(8.0);
            ui.add(egui::DragValue::new(mb).range(1..=1_000_000).suffix(" MB")).on_hover_text(tr!("ほかの大きさ (ドラッグか、クリックして入力)"));
            hint(ui, tr!("収まらないときは、解像度とコマの数を自動で下げます"));
        }
    });
}

/// フレームレートの `r` (None は元のまま) を選べない理由 (選べるなら None)。`most` は元の映像の数、`preset` は選んだ形式
fn fps_refused(r: Option<Rational>, most: Option<Rational>, preset: Option<Preset>) -> Option<&'static str> {
    let cap = preset.and_then(Preset::most_fps);
    if r.is_some_and(|r| most.is_some_and(|m| r > m)) {
        Some(tr!("元より多いので選べません"))
    } else if r.or(most).is_some_and(|r| cap.is_some_and(|c| r > c)) {
        preset.map(Preset::fps_reason)
    } else {
        None
    }
}

/// 選んだ形にして見せる数 (`shown_size` と同じ)
fn shown_fps(now: Option<Rational>, most: Option<Rational>, preset: Option<Preset>) -> Option<Rational> {
    let ok = |r: &Option<Rational>| fps_refused(*r, most, preset).is_none();
    Some(now).filter(ok).or(Some(preset.and_then(Preset::most_fps)).filter(ok)).flatten()
}

/// フレームレート: 一覧は動画編集と同じ。元より多い数・形式の上限より多い数は選べない
fn fps_combo(ui: &mut egui::Ui, now: &mut Option<Rational>, most: Option<Rational>, preset: Option<Preset>) {
    let label = |r: Option<Rational>| r.map_or_else(|| tr!("元のまま").to_string(), fps_label);
    let w = combo_width(ui, fps_presets().into_iter().map(|r| label(Some(r))));
    let shown = shown_fps(*now, most, preset);
    egui::ComboBox::from_id_salt("fps")
        .width(w)
        .height(combo_height(ui))
        .selected_text(label(shown))
        .show_ui(ui, |ui| {
            for r in std::iter::once(None).chain(fps_presets().map(Some)) {
                let why = fps_refused(r, most, preset);
                if ui.add_enabled(why.is_none(), egui::Button::selectable(shown == r, label(r))).on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                    *now = r;
                }
            }
        })
        .response
        .on_hover_text(tr!("これより多い映像だけを、ここまで減らします (コマを間引きます。元より多くはしません)"));
}

/// エクスプローラーで、そのファイルを選んだ形で開く
fn show_in_folder(f: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", f.display())).spawn();
    }
    #[cfg(not(windows))]
    let _ = f;
}

/// 形式を選ぶプルダウンの名前
const CONTAINER_LIST: &str = "container";
const VIDEO_LIST: &str = "custom-video";
const AUDIO_LIST: &str = "audio";
const PRESET_LIST: &str = "preset";

/// プルダウン `id` を開く
fn open_popup(ui: &egui::Ui, id: &str) {
    egui::Popup::open_id(ui.ctx(), ui.make_persistent_id(egui::IdSalt::new(id)).with("popup"));
}

/// プルダウンを開いたときの高さの上限（全部の項目がスクロールせずに見えるように、大きくしておく。窓より大きくはしない）
fn combo_height(ui: &egui::Ui) -> f32 {
    const MOST: f32 = 640.0;
    let ctx = ui.ctx();
    // egui は、はじめて開く枠を 400 までの高さで作る
    if ctx.global_style().spacing.default_area_size.y < MOST {
        ctx.all_styles_mut(|s| s.spacing.default_area_size.y = MOST);
    }
    (ctx.content_rect().height() - 24.0).clamp(120.0, MOST)
}

/// プルダウンの幅: 選べるものの一番長い文字が最後まで見える幅（右の ▼ の分も足す）
fn combo_width(ui: &egui::Ui, texts: impl IntoIterator<Item = String>) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let painter = ui.painter();
    let text_w = texts.into_iter().map(|t| painter.layout_no_wrap(t, font.clone(), Color32::WHITE).size().x).fold(0.0, f32::max);
    let sp = &ui.spacing();
    text_w + sp.button_padding.x * 2.0 + sp.icon_width + sp.icon_spacing + sp.item_spacing.x + 4.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::make::{decide, Fix, Want};

    #[test]
    fn about() {
        assert_eq!((about_bytes(487_300_000), about_bytes(1_234_000_000), about_bytes(9_400_000)), ("490 MB".into(), "1.2 GB".into(), "9 MB".into()));
        assert_eq!((about_time(2.0), about_time(33.0), about_time(71.0), about_time(605.0)), (sites::duration_label(5.0), sites::duration_label(35.0), sites::duration_label(80.0), sites::duration_label(660.0)));
    }

    /// 元より大きい解像度は選べない。いくつもあれば、いちばん大きい映像に合わせる
    #[test]
    fn sizes_larger_than_the_source() {
        let (k8, k2, p720, odd) = ((7680, 4320), (1920, 1080), (1280, 720), (1000, 562));
        let by = |any: bool| if any { Preset::Mp4 } else { Preset::Webm };
        let of = |any: bool, codec, s: &[(u32, u32)]| (if any { Purpose::Any } else { Purpose::Web }).sizes().iter().filter(|z| size_refused(**z, Some(by(any)), codec, s).is_none()).map(|z| z.id()).collect::<Vec<_>>().join(" ");
        let ok = |any: bool, s: &[(u32, u32)]| of(any, None, s);
        assert_eq!(ok(false, &[]), "original 240 360 480 720 2k 2.5k 4k");
        assert_eq!(ok(false, &[k8]), "original 240 360 480 720 2k 2.5k 4k");
        assert_eq!(ok(false, &[k2]), "original 240 360 480 720 2k");
        assert_eq!(ok(false, &[p720, k2]), "original 240 360 480 720 2k");
        assert_eq!(ok(false, &[odd]), "original 240 360 480");
        // どこでも再生: 2K より大きい映像があれば「元のまま」は選べない
        assert_eq!((ok(true, &[k8]), ok(true, &[k8, p720]), ok(true, &[k2])), ("240 360 480 720 2k".into(), "240 360 480 720 2k".into(), "original 240 360 480 720 2k".to_string()));
        assert_eq!((ok(true, &[odd]), ok(true, &[(1080, 1920)])), ("original 240 360 480".into(), "original 240 360 480 720 2k".to_string()));
        // 選んであった値が選べないとき
        let shown = |now, any, codec, s: &[(u32, u32)]| shown_size(now, Some(by(any)), codec, s);
        assert_eq!((shown(Size::K2, true, None, &[p720]), shown(Size::Original, true, None, &[k8]), shown(Size::K4, false, None, &[k2]), shown(Size::K2, true, None, &[k8])), (Size::Original, Size::K2, Size::Original, Size::K2));
        // どこでも再生の MPG: 240 の 30 fps まで。小さい映像なら「元のまま」
        let mpg = |s: &[(u32, u32)]| Purpose::Any.sizes().iter().filter(|z| size_refused(**z, Some(Preset::Mpg), None, s).is_none()).map(|z| z.id()).collect::<Vec<_>>().join(" ");
        assert_eq!((mpg(&[k8]), mpg(&[p720, (320, 180)]), mpg(&[(320, 180)]), mpg(&[])), ("240".into(), "240".into(), "original".into(), "original 240".to_string()));
        assert_eq!((shown_size(Size::K2, Some(Preset::Mpg), None, &[k8]), shown_size(Size::K2, Some(Preset::Mpg), None, &[(320, 180)]), shown_size(Size::K2, Some(Preset::Mpg), None, &[])), (Size::P240, Size::Original, Size::P240));
        // AVI: 480 の 30 fps まで
        let avi = |s: &[(u32, u32)]| Purpose::Any.sizes().iter().filter(|z| size_refused(**z, Some(Preset::Avi), None, s).is_none()).map(|z| z.id()).collect::<Vec<_>>().join(" ");
        assert_eq!((avi(&[k8]), avi(&[(640, 480)]), avi(&[])), ("240 360 480".into(), "original 240 360 480".into(), "original 240 360 480".to_string()));
        assert_eq!((shown_size(Size::K2, Some(Preset::Avi), None, &[k8]), shown_size(Size::P360, Some(Preset::Avi), None, &[k8]), shown_size(Size::Original, Some(Preset::Avi), None, &[k8])), (Size::P480, Size::P360, Size::P480));
        let r = |n| Some(Rational::integer(n));
        assert_eq!((shown_fps(r(60), r(60), Some(Preset::Avi)), shown_fps(r(24), r(60), Some(Preset::Avi))), (r(30), r(24)));
        assert_eq!((shown_fps(r(60), r(60), Some(Preset::Mpg)), shown_fps(None, r(60), Some(Preset::Mpg)), shown_fps(r(24), r(60), Some(Preset::Mpg)), shown_fps(r(60), r(25), Some(Preset::Mpg))), (r(30), r(30), r(24), None));
        assert_eq!((shown_fps(r(60), r(30), Some(Preset::Mp4)), shown_fps(r(60), r(120), Some(Preset::Mp4)), shown_fps(None, r(120), None)), (None, r(60), None));
        // カスタムの H.263 は 2K まで。「元のまま」は、2K まで小さくする。ほかの形式は 4K まで選べる
        assert_eq!(of(false, Some(Codec::H263), &[k8]), "original 240 360 480 720 2k");
        assert_eq!((shown_size(Size::K4, None, Some(Codec::H263), &[k8]), shown_size(Size::K2, None, Some(Codec::H263), &[k8])), (Size::Original, Size::K2));
        assert!([Codec::H264, Codec::Vvc, Codec::Vp9, Codec::Vc1].iter().all(|c| of(false, Some(*c), &[k8]).ends_with("2.5k 4k")));
    }

    /// 一覧の文: 元・見込み・計算中・そのまま
    #[test]
    fn texts() {
        let st = |i, kind, c: &str| lemonteavideo_media::cut::StreamInfo { index: i, kind, codec: c.into(), channels: 2, sample_rate: 48000, ..Default::default() };
        let l = Look {
            streams: vec![st(0, StreamKind::Video, "hevc"), st(1, StreamKind::Audio, "pcm_s16le")],
            seconds: 180.0,
            bytes: 7_900_000_000,
            ext: "mov".into(),
            video: Some(Picture { mates: vec![], codec: "hevc".into(), width: 7680, height: 4320, fps: Rational::integer(120), pix_fmt: "yuv420p".into(), ..Default::default() }),
        };
        assert_eq!(source_text(&l), format!("8K ・ 120 fps ・ {} ・ 7.9 GB", sites::duration_label(180.0)));
        let go = |p| decide(&l, &l.first_choice(), Fix::AUTO, &Want { purpose: p, ..Default::default() }, AacEncoder::Ffmpeg);
        let d = go(Purpose::Any);
        assert!(outcome(&d, &l, None).1.starts_with("2K ・ 60 fps"));
        let (fast, t) = outcome(&d, &l, Some(Some(Estimate { bytes: 487_000_000, seconds: 71.0 })));
        assert!(!fast && t.contains("490 MB") && t.contains(&about_time(71.0)), "{t}");
        assert!(outcome(&go(Purpose::Remux), &l, None).0 && outcome(&go(Purpose::Site), &l, None).0 && outcome(&go(Purpose::Audio), &l, None).1.contains("MOV") == false);
    }
}

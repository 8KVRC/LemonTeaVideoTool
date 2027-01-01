//! 何本もの録音（1 文ずつ録った ITA コーパスなど）を、1 つのトラックに順に並べて、前後の無音と音量をそろえる窓。
//!
//! 調べと切り取り方は `lemonteavideo_sound::clips`、並べるのは `lemonteavideo_song::place::row`。1 つずつのファイルに戻すのは、
//! 書き出しの「クリップごと」（`export_ui`）。

use crate::files;
use crate::view::Cx;
use eframe::egui::{self, RichText};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::{Op, place};
use lemonteavideo_sound::clips::{self, Studied, Want};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

const KEY: &str = "song_batch";
/// クリップの間（秒。残響の短いリバーブなどが、次のクリップに入らないくらいに）
const GAP: f64 = 1.0;

/// 1 本ごとの結果
type Got = Vec<(PathBuf, Result<(place::Sound, Studied), String>)>;

struct Work {
    stop: Arc<AtomicBool>,
    now: Arc<AtomicUsize>,
    all: usize,
    done: Receiver<Got>,
    /// 始めたときの曲（`Doc::id`）
    doc: u64,
}

/// 並べた結果
struct Made {
    track: String,
    name: String,
    count: usize,
    /// 声が見つからなかったもの・読めなかったもの（わけ）
    silent: Vec<String>,
    bad: Vec<String>,
    limited: usize,
    /// 並べられなかったわけ
    failed: Option<String>,
    doc: u64,
}

pub struct BatchUi {
    pub open: bool,
    files: Vec<PathBuf>,
    /// 選んだフォルダ（ファイルで選んだら、その親）の名前
    name: String,
    around: bool,
    ends: [f64; 2],
    level: bool,
    lufs: f64,
    work: Option<Work>,
    made: Option<Made>,
}

impl Default for BatchUi {
    fn default() -> BatchUi {
        BatchUi { open: false, files: Vec::new(), name: String::new(), around: true, ends: [0.3; 2], level: true, lufs: -23.0, work: None, made: None }
    }
}

/// 名前をいくつか並べる（多ければ、残りは数だけ）
pub fn some(list: &[String]) -> String {
    const SHOWN: usize = 5;
    let s = list.iter().take(SHOWN).map(String::as_str).collect::<Vec<_>>().join(tr!("、"));
    if list.len() > SHOWN { tf!("{s} (ほか {} 個)", list.len() - SHOWN) } else { s }
}

fn stem(p: &Path) -> String {
    p.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

impl BatchUi {
    pub fn show_for(&mut self, on: bool) {
        self.open = on;
        if !on || self.work.is_some() {
            return;
        }
        self.made = None;
        if let Some(v) = read_setting(KEY) {
            self.around = v["around"].as_bool().unwrap_or(true);
            self.level = v["level"].as_bool().unwrap_or(true);
            for (e, k) in self.ends.iter_mut().zip(["before", "after"]) {
                *e = v[k].as_f64().unwrap_or(0.3).clamp(0.0, 5.0);
            }
            self.lufs = v["lufs"].as_f64().unwrap_or(-23.0).clamp(-40.0, -8.0);
        }
    }

    fn pick(&mut self, mut list: Vec<PathBuf>, name: String) {
        list.retain(|p| p.is_file() && files::is_audio(p) && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('~')));
        list.sort_by(|a, b| place::natural(&a.to_string_lossy(), &b.to_string_lossy()));
        (self.files, self.name, self.made) = (list, name, None);
    }

    /// 自己テスト: フォルダ `dir` の音声を並べる
    pub fn try_with(&mut self, ctx: &egui::Context, doc: u64, dir: &Path) {
        self.open = true;
        self.pick(std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect(), dir.file_name().unwrap_or_default().to_string_lossy().into_owned());
        self.start(ctx, doc);
    }

    /// 並べ終わったトラック
    pub fn track(&self) -> Option<String> {
        self.made.as_ref().map(|m| m.track.clone())
    }

    fn start(&mut self, ctx: &egui::Context, doc: u64) {
        let want = Want { around: self.around.then_some(self.ends), lufs: self.level.then_some(self.lufs) };
        let (stop, now) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (list, s, n, c) = (self.files.clone(), stop.clone(), now.clone(), ctx.clone());
        let all = list.len();
        let done = crate::gear::behind(ctx, move || {
            use rayon::prelude::*;
            let one = |p: &PathBuf| {
                let media = files::media(p)?;
                let r = clips::study(p, media.channels, media.rate, want, &s)?;
                n.fetch_add(1, Ordering::Relaxed);
                c.request_repaint();
                Ok((place::Sound { name: stem(p), media }, r))
            };
            list.par_iter().map(|p| (p.clone(), one(p))).collect()
        });
        self.work = Some(Work { stop, now, all, done, doc });
        self.made = None;
    }

    /// 調べ終わったものを、並べる
    fn finish(&mut self, cx: &mut Cx, got: Got) {
        let mut m = Made { track: String::new(), name: String::new(), count: 0, silent: Vec::new(), bad: Vec::new(), limited: 0, failed: None, doc: cx.doc.id };
        let mut list = Vec::new();
        for (p, r) in got {
            match r {
                Ok((sound, s)) => {
                    if s.silent && (self.around || self.level) {
                        m.silent.push(stem(&p));
                    }
                    m.limited += s.limited as usize;
                    list.push((sound, s.cut));
                }
                Err(e) => m.bad.push(e),
            }
        }
        m.count = list.len();
        if !list.is_empty() {
            let mut ops = Vec::new();
            let mut song = (**cx.doc.song()).clone();
            if song.tracks.is_empty() {
                // 空の曲なら、サンプリングレートを、いちばん多いファイルに合わせる（変換しないで済むように）
                let rates: Vec<u32> = list.iter().map(|l| l.0.media.rate).filter(|r| (44100..=192000).contains(r)).collect();
                let rate = rates.iter().copied().max_by_key(|r| rates.iter().filter(|x| *x == r).count());
                let name = song.name.is_empty().then(|| self.name.clone());
                let op = Op::SetSong { name, sample_rate: rate, audio_processing: None, end: None, tail: None, tuning: None };
                if let Some(r) = rate {
                    song.settings.sample_rate = r;
                }
                ops.push(op);
            }
            match place::row(&song, if self.name.is_empty() { tr!("録音") } else { &self.name }, list, 0, GAP) {
                Ok((more, id)) => {
                    ops.extend(more);
                    if cx.doc.apply_all(ops).is_none() {
                        m.count = 0;
                        m.failed = Some(cx.doc.error.take().unwrap_or_else(|| tr!("トラックに並べられませんでした").into()));
                    } else {
                        m.name = cx.doc.song().track(&id).map(|t| t.name.clone()).unwrap_or_default();
                        let first = cx.doc.song().track(&id).and_then(|t| t.clips.first()).map(|c| c.id.clone());
                        if let Some(c) = first {
                            cx.doc.show_clip(&c);
                        }
                        (cx.view.reveal, cx.view.fit) = (Some(id.clone()), true);
                        m.track = id;
                    }
                }
                Err(e) => (m.count, m.failed) = (0, Some(e)),
            }
        }
        self.made = Some(m);
    }

    /// 返すのは、書き出しを開くトラック
    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx) -> Option<String> {
        if let Some(got) = self.work.as_ref().and_then(|w| w.done.try_recv().ok()) {
            let w = self.work.take().unwrap();
            if !w.stop.load(Ordering::Relaxed) && w.doc == cx.doc.id {
                self.finish(cx, got);
            }
        }
        // 別の曲を開いたら、前の曲のトラックのことは忘れる
        if self.made.as_ref().is_some_and(|m| m.doc != cx.doc.id) {
            self.made = None;
        }
        if !self.open {
            return None;
        }
        let (mut open, mut go, mut out, mut close) = (true, false, None, false);
        egui::Window::new(tr!("録音をまとめて直す")).id(egui::Id::unique("song-batch")).open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).default_width(560.0).show(ctx, |ui| {
            ui.set_width(560.0);
            let hint = |ui: &mut egui::Ui, t: &str| _ = ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
            hint(ui, tr!("1 文ずつ録ったファイルなどを、1 つのトラックに順に並べて、前後の無音と音量をそろえます。もとのファイルは変えません"));
            ui.add_space(6.0);
            ui.add_enabled_ui(self.work.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr!("フォルダを選ぶ...")).clicked() && let Some(d) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("録音したファイルのあるフォルダ"))).pick_folder() {
                        let list = std::fs::read_dir(&d).into_iter().flatten().flatten().map(|e| e.path()).collect();
                        self.pick(list, d.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    }
                    if ui.button(tr!("ファイルを選ぶ...")).clicked() && let Some(v) = rfd::FileDialog::new().set_title(tr!("録音したファイル")).add_filter(tr!("音声"), files::AUDIO).pick_files() {
                        let name = v.first().and_then(|p| p.parent()?.file_name()).unwrap_or_default().to_string_lossy().into_owned();
                        self.pick(v, name);
                    }
                    if !self.files.is_empty() {
                        ui.label(RichText::new(&self.name).strong());
                        ui.label(tf!("{} 個のファイル", self.files.len()));
                    } else if !self.name.is_empty() {
                        ui.colored_label(Pal::of(ui).warn(), tr!("このフォルダには、音声のファイルがありません"));
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.around, tr!("前後の無音をそろえる"));
                    ui.add_enabled_ui(self.around, |ui| {
                        for (e, t) in self.ends.iter_mut().zip([tr!("声の前"), tr!("声の後ろ")]) {
                            ui.label(t);
                            ui.add(egui::DragValue::new(e).range(0.0..=5.0).speed(0.01).fixed_decimals(2).suffix(tr!(" 秒")));
                        }
                    });
                });
                hint(ui, tr!("声の始まりと終わりを探して、長い無音は切り、足りない分は足します。声と離れた短い物音 (キーを押す音など) は、残しません"));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.level, tr!("音量をそろえる"));
                    ui.add_enabled(self.level, egui::DragValue::new(&mut self.lufs).range(-40.0..=-8.0).speed(0.1).fixed_decimals(1).suffix(" LUFS"));
                });
                hint(ui, tr!("1 つずつの声の大きさ (ラウドネス) を、同じにします。0 に近いほど大きくなります。いちばん大きい所は、-1 dB を超えないようにします"));
            });
            ui.add_space(8.0);
            if let Some(w) = &self.work {
                let n = w.now.load(Ordering::Relaxed);
                ui.add(egui::ProgressBar::new(n as f32 / w.all.max(1) as f32).text(format!("{n} / {}", w.all)));
                if w.stop.load(Ordering::Relaxed) {
                    ui.label(tr!("中止しています..."));
                } else if ui.button(tr!("キャンセル")).clicked() {
                    w.stop.store(true, Ordering::Relaxed);
                }
                return;
            }
            let Some(m) = &self.made else {
                go = ui.add_enabled(!self.files.is_empty(), primary_button(ui, tr!("トラックに並べる")).min_size(egui::vec2(150.0, 30.0))).clicked();
                return;
            };
            let pal = Pal::of(ui);
            if m.count > 0 {
                ui.label(RichText::new(tf!("{} 個を、トラック「{}」に並べました", m.count, m.name)).color(pal.ok()));
            }
            for (list, t) in [(&m.silent, tr!("声が見つからなかったもの (そのまま並べました)")), (&m.bad, tr!("読めなかったもの"))] {
                if !list.is_empty() {
                    ui.add(egui::Label::new(RichText::new(format!("{t}: {}", some(list))).color(pal.warn())).wrap());
                }
            }
            if let Some(e) = &m.failed {
                ui.add(egui::Label::new(RichText::new(e).color(pal.err())).wrap());
            }
            if m.limited > 0 && m.count > 0 {
                ui.add(egui::Label::new(RichText::new(tf!("いちばん大きい所が -1 dB を超えるので、決めた音量まで上げられなかったもの: {} 個", m.limited)).color(pal.warn())).wrap());
            }
            if m.count > 0 {
                hint(ui, tr!("このトラックにエフェクトを付けると、全部に掛かります。聞いて直したら、書き出しの「クリップごと」で、もとの名前の、1 つずつのファイルにします"));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if m.count > 0 && ui.add(primary_button(ui, tr!("クリップごとに書き出す..."))).clicked() {
                    out = Some(m.track.clone());
                }
                close = ui.button(tr!("閉じる")).clicked();
            });
        });
        if go {
            write_setting(KEY, serde_json::json!({"around": self.around, "before": self.ends[0], "after": self.ends[1], "level": self.level, "lufs": self.lufs}));
            self.start(ctx, cx.doc.id);
        }
        self.open = open && !close && out.is_none();
        if !self.open && let Some(w) = &self.work {
            w.stop.store(true, Ordering::Relaxed);
        }
        out
    }
}

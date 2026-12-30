//! 書き出しの画面: ミックスダウン（1 つにまとめる。形式をいくつでも）と、トラックごとの音（パラ）と、クリップごとの音。

use crate::view::Cx;
use eframe::egui::{self, RichText, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::ffmpeg_exe::{self, read_setting, write_setting};
use lemonteavideo_song::Song;
use lemonteavideo_song::model::{Fx, TrackKind};
use lemonteavideo_sound::export::{self, Aac, Depth, File, Format, Job, Output, Report};
use lemonteavideo_sound::render::{Span, Target};
use lemonteavideo_ui::theme::primary_button;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

const KEY: &str = "song_export";

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Tab {
    #[default]
    Master,
    Stems,
    Clips,
}

impl Tab {
    fn key(self) -> &'static str {
        match self {
            Tab::Master => "master",
            Tab::Stems => "stems",
            Tab::Clips => "clips",
        }
    }
}

/// クリップごとの書き出しの設定
struct Clips {
    track: Option<String>,
    output: Output,
    /// 形式を、素材に合わせて決めたトラック
    set: Option<String>,
    level: bool,
    lufs: f64,
    folder: Option<PathBuf>,
    seen: Option<Seen>,
}

/// クリップごとの書き出しで、できるもの（毎フレーム数百のファイルを調べないように、変わったときと 1 秒ごとにだけ作り直す）
struct Seen {
    key: (u64, String, Option<PathBuf>, Format),
    at: std::time::Instant,
    list: Vec<export::Piece>,
    /// もうある名前・この曲の素材と同じもの
    there: Vec<String>,
    clash: bool,
}

impl Default for Clips {
    fn default() -> Clips {
        Clips { track: None, output: Output { depth: Some(Depth::Int24), ..Output::new(Format::Wav) }, set: None, level: false, lufs: -23.0, folder: None, seen: None }
    }
}

struct Work {
    stop: Arc<AtomicBool>,
    now: Arc<Mutex<f64>>,
    done: Receiver<Result<Report, String>>,
    folder: PathBuf,
}

#[derive(Default)]
pub struct ExportUi {
    open: bool,
    tab: Tab,
    list: Vec<Output>,
    stem: Option<Output>,
    clips: Clips,
    /// パラにするトラック
    picked: BTreeSet<String>,
    /// トラックのエフェクトを掛けない
    dry: bool,
    folder: Option<PathBuf>,
    /// `folder` を決めたときの曲
    song: Option<PathBuf>,
    name: String,
    /// くり返しの範囲だけ
    part: bool,
    encoders: Vec<Aac>,
    tags: crate::tags_ui::TagsUi,
    /// 前に書き出した曲の情報
    old: Option<serde_json::Value>,
    /// WAV には、曲の情報を入れない
    bare: bool,
    work: Option<Work>,
    made: Option<(PathBuf, Result<Report, String>)>,
}

/// 名前のあるものだけを読む（知らない形式は飛ばす）
fn saved(key: &str) -> Vec<Output> {
    read_setting(KEY).and_then(|v| v.get(key).and_then(|v| v.as_array().cloned())).unwrap_or_default().into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
}

/// 前に書き出したフォルダ: (曲のファイル, フォルダ)。新しいものが先
fn folders() -> Vec<(PathBuf, PathBuf)> {
    read_setting(KEY).and_then(|v| v["folders"].as_array().cloned()).unwrap_or_default().iter().filter_map(|v| Some((v[0].as_str()?.into(), v[1].as_str()?.into()))).collect()
}

pub fn size(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.2} GB", b as f64 / (1u64 << 30) as f64) } else { format!("{:.1} MB", b as f64 / (1u64 << 20) as f64) }
}

impl ExportUi {
    pub fn busy(&self) -> bool {
        self.work.is_some()
    }

    /// 曲を替えたとき: 前の曲の名前や選んだトラックのまま、書き出さないように
    pub fn close(&mut self) {
        self.open = false;
        self.song = None;
        // 音量のそろえ方は、曲が変わっても同じに
        self.clips = Clips { level: self.clips.level, lufs: self.clips.lufs, ..Default::default() };
    }

    /// 「クリップごと」を、トラック `track` で開く
    pub fn open_clips(&mut self, cx: &Cx, track: String) {
        self.open(cx);
        (self.tab, self.clips.track) = (Tab::Clips, Some(track));
    }

    pub fn cancel(&self) {
        if let Some(w) = &self.work {
            w.stop.store(true, Ordering::Relaxed);
        }
    }

    pub fn open(&mut self, cx: &Cx) {
        if self.busy() {
            return;
        }
        // 前回の書き出しの設定を、次に起動したときも使う
        if self.stem.is_none() && let Some(v) = read_setting(KEY) {
            self.dry = v["dry"].as_bool().unwrap_or(false);
            self.bare = v["wav_bare"].as_bool().unwrap_or(false);
            self.tab = [Tab::Stems, Tab::Clips].into_iter().find(|t| v["tab"] == t.key()).unwrap_or_default();
            self.clips.level = v["clips_level"].as_bool().unwrap_or(false);
            self.clips.lufs = v["clips_lufs"].as_f64().unwrap_or(-23.0).clamp(-40.0, -8.0);
        }
        self.open = true;
        self.old = read_setting(KEY).map(|v| v["info"].clone());
        self.made = None;
        self.encoders = export::aac_encoders(&ffmpeg_exe::find());
        if self.list.is_empty() {
            self.list = saved("master");
        }
        if self.list.is_empty() {
            self.list = vec![Output::new(Format::Wav)];
        }
        if self.stem.is_none() {
            self.stem = Some(saved("stems").into_iter().find(|o| o.format.lossless()).unwrap_or(Output { depth: Some(Depth::Float32), ..Output::new(Format::Wav) }));
        }
        self.name = cx.doc.title();
        // 保存先: 同じ曲なら前と同じフォルダ、初めての曲なら、曲のファイルのあるフォルダ
        if let Some(p) = cx.doc.path.as_ref().filter(|p| self.song.as_ref() != Some(*p)) {
            let old = folders().into_iter().find(|f| lemonteavideo_sound::bank::same_file(&f.0, p)).map(|f| f.1).filter(|f| f.is_dir());
            self.folder = old.or(p.parent().map(|p| p.to_path_buf()));
            self.song = Some(p.clone());
        }
        // クリップごと: 選んでいるトラックか、クリップのいちばん多いトラック
        let count = |id: &str| cx.doc.song().track(id).filter(|t| t.kind == TrackKind::Audio).map_or(0, |t| t.clips.len());
        let old = self.clips.track.take().filter(|t| count(t) > 0);
        self.clips.track = cx.doc.track.clone().filter(|t| count(t) > 1).or(old).or_else(|| cx.doc.song().tracks.iter().filter(|t| count(&t.id) > 0).max_by_key(|t| count(&t.id)).map(|t| t.id.clone()));
        // はじめは、鳴っているトラックを全部
        self.picked = export::stem_tracks(cx.doc.song()).into_iter().collect();
        self.part = false;
    }

    /// 書き出しの進み具合を見る（毎フレーム）
    pub fn poll(&mut self) {
        if let Some(r) = self.work.as_ref().and_then(|w| w.done.try_recv().ok()) {
            let w = self.work.take().unwrap();
            self.made = Some((w.folder, r));
        }
    }

    /// 画像を落とすと、ジャケットになる
    pub fn takes(&self, p: &std::path::Path) -> bool {
        self.open && self.work.is_none() && self.made.is_none() && crate::tags_ui::is_image(p)
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if let Some(w) = &self.work {
            egui::Modal::new(egui::Id::unique("song-export-work")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading(tr!("書き出しています"));
                ui.add(egui::ProgressBar::new(*w.now.lock().unwrap() as f32).show_percentage());
                if w.stop.load(Ordering::Relaxed) {
                    ui.label(tr!("中止しています..."));
                } else if ui.button(tr!("キャンセル")).clicked() {
                    w.stop.store(true, Ordering::Relaxed);
                }
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        if self.made.is_some() {
            return self.result(ctx);
        }
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new(tr!("音声の書き出し")).id(egui::Id::unique("song-export")).open(&mut open).collapsible(false).resizable(false).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).default_width(720.0).show(ctx, |ui| {
            ui.set_width(720.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Master, tr!("ミックスダウン (1 つにまとめる)"));
                ui.selectable_value(&mut self.tab, Tab::Stems, tr!("パラ (トラックごと)"));
                ui.selectable_value(&mut self.tab, Tab::Clips, tr!("クリップごと"));
            });
            ui.separator();
            let song = cx.doc.song().clone();
            if self.tab == Tab::Clips {
                return self.each(ui, cx, &song);
            }
            match self.tab {
                Tab::Master => self.master(ui, &song),
                _ => self.stems(ui, &song),
            }
            ui.separator();
            let wav = match self.tab {
                Tab::Master => self.list.iter().any(|o| o.format == Format::Wav),
                _ => self.stem.as_ref().is_some_and(|o| o.format == Format::Wav),
            };
            self.tags.show(ui, cx, &song, &self.name, self.old.as_ref(), wav.then_some(&mut self.bare));
            if self.tab == Tab::Stems {
                ui.label(RichText::new(tr!("パラでは、曲名のあとにトラックの名前を付けます。ジャケットは入れません")).small().weak());
            }
            ui.separator();
            self.common(ui, cx, &song);
        });
        self.open &= open;
    }

    fn master(&mut self, ui: &mut egui::Ui, song: &Song) {
        ui.label(RichText::new(tr!("全部のトラックを混ぜて、1 つの音にします。形式をいくつ選んでも、1 回でまとめて作ります")).weak());
        ui.add_space(4.0);
        let rate = song.settings.sample_rate;
        let mut gone = None;
        egui::Grid::new("export-list").num_columns(6).spacing(vec2(8.0, 6.0)).striped(true).show(ui, |ui| {
            for t in [tr!("形式"), tr!("エンコーダー・ビットレート"), tr!("サンプリングレート"), tr!("ビット深度"), tr!("ディザー"), ""] {
                ui.label(RichText::new(t).small().weak());
            }
            ui.end_row();
            for (i, o) in self.list.iter_mut().enumerate() {
                row(ui, i, o, rate, &self.encoders, &Format::ALL);
                if ui.small_button(tr!("外す")).clicked() {
                    gone = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = gone {
            self.list.remove(i);
        }
        ui.menu_button(format!("+ {}", tr!("形式を足す")), |ui| {
            for f in Format::ALL {
                if ui.button(format!("{} (.{})", f.label(), f.ext())).clicked() {
                    self.list.push(Output { encoder: (f == Format::Aac).then(|| self.encoders.first().copied()).flatten(), ..Output::new(f) });
                    ui.close();
                }
            }
            if ui.button(tr!("Opus (小さいもの、192 kbps)")).clicked() {
                self.list.push(Output { small: true, ..Output::new(Format::Opus) });
                ui.close();
            }
        });
    }

    fn stems(&mut self, ui: &mut egui::Ui, song: &Song) {
        ui.label(RichText::new(tr!("トラックとバスごとに、別のファイルにします。どれも曲の頭から始まり、長さは同じです。トラックのエフェクトと音量は掛かり、マスターのエフェクトは掛かりません")).weak());
        ui.add_space(4.0);
        if let Some(o) = &mut self.stem {
            egui::Grid::new("export-stem").num_columns(5).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
                row(ui, 1000, o, song.settings.sample_rate, &[], &Format::LOSSLESS);
                ui.end_row();
            });
        }
        ui.checkbox(&mut self.dry, tr!("トラックのエフェクトを掛けない")).on_hover_text(tr!("ほかの人にミックスを頼むときなどに。音量と左右はそのままです"));
        ui.horizontal(|ui| {
            if ui.small_button(tr!("全部選ぶ")).clicked() {
                self.picked = song.tracks.iter().map(|t| t.id.clone()).collect();
            }
            if ui.small_button(tr!("全部外す")).clicked() {
                self.picked.clear();
            }
        });
        egui::ScrollArea::vertical().id_salt("export-tracks").max_height(230.0).auto_shrink([false, true]).show(ui, |ui| {
            for t in &song.tracks {
                let mut on = self.picked.contains(&t.id);
                let text = if t.name.is_empty() { crate::doc::kind_name(t.kind).to_string() } else { t.name.clone() };
                let note = if t.channel.mute { tr!(" (ミュート中)") } else if t.channel.cue { tr!(" (自分だけに流す音)") } else if t.kind == TrackKind::Bus { tr!(" (バス)") } else { "" };
                if ui.checkbox(&mut on, format!("{text}{note}")).changed() {
                    if on { self.picked.insert(t.id.clone()); } else { self.picked.remove(&t.id); }
                }
            }
        });
    }

    /// クリップごと（曲の情報は入れない）
    fn each(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>) {
        let hint = |ui: &mut egui::Ui, t: &str| _ = ui.add(egui::Label::new(RichText::new(t).weak()).wrap());
        hint(ui, tr!("1 つのトラックの音声のクリップを、1 つずつ別のファイルにします。名前は、クリップの名前です。トラックのエフェクトと音量は掛かり、マスターのエフェクトは掛かりません"));
        ui.add_space(4.0);
        let c = &mut self.clips;
        let list: Vec<_> = song.tracks.iter().filter(|t| t.kind == TrackKind::Audio && !t.clips.is_empty()).collect();
        let name = |t: &lemonteavideo_song::Track| if t.name.is_empty() { crate::doc::kind_name(t.kind).to_string() } else { t.name.clone() };
        let Some(t) = list.iter().find(|t| Some(&t.id) == c.track.as_ref()).or(list.first()).copied() else { return hint(ui, tr!("音声のクリップのあるトラックが、ありません")) };
        c.track = Some(t.id.clone());
        ui.horizontal(|ui| {
            ui.label(tr!("トラック"));
            egui::ComboBox::from_id_salt("export-clip-track").width(260.0).selected_text(name(t)).show_ui(ui, |ui| {
                for x in &list {
                    if ui.selectable_label(x.id == t.id, format!("{} ({})", name(x), x.clips.len())).clicked() {
                        c.track = Some(x.id.clone());
                    }
                }
            });
        });
        // はじめの形式と保存先は、素材に合わせる
        if c.set.as_ref() != Some(&t.id) {
            let media: Vec<_> = t.clips.iter().filter_map(|c| c.as_audio()).filter_map(|a| song.media.iter().find(|m| m.id == a.media)).collect();
            let has = |k: &str| media.iter().any(|m| m.codec.contains(k));
            c.output.depth = Some(if has("f32") || has("f64") { Depth::Float32 } else if !media.is_empty() && media.iter().all(|m| m.codec.contains("s16")) { Depth::Int16 } else { Depth::Int24 });
            c.output.mono = !media.is_empty() && media.iter().all(|m| m.channels == 1);
            c.folder = media.first().and_then(|m| std::path::Path::new(&m.path).parent()).and_then(|d| Some(d.parent()?.join(tf!("{} (直したもの)", d.file_name()?.to_string_lossy()))));
            c.set = Some(t.id.clone());
        }
        egui::Grid::new("export-clips").num_columns(5).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
            row(ui, 2000, &mut c.output, song.settings.sample_rate, &[], &Format::LOSSLESS);
            ui.end_row();
        });
        ui.checkbox(&mut c.output.mono, tr!("モノラルにする")).on_hover_text(tr!("マイク 1 本で録った声などに。左右の平均にします"));
        ui.horizontal(|ui| {
            ui.checkbox(&mut c.level, tr!("書き出すときに、音量をそろえる"));
            ui.add_enabled(c.level, egui::DragValue::new(&mut c.lufs).range(-40.0..=-8.0).speed(0.1).fixed_decimals(1).suffix(" LUFS"));
        });
        ui.add(egui::Label::new(RichText::new(tr!("エフェクトを掛けたあとの、クリップごとの大きさ (ラウドネス) を測って、同じにします。先に 1 回鳴らして測るので、時間は 2 倍かかります")).small().weak()).wrap());
        if t.channel.inserts.iter().any(|i| i.on && matches!(&i.fx, Fx::Builtin { kind, .. } if kind == "reverb" || kind == "delay")) {
            ui.add(egui::Label::new(RichText::new(tr!("リバーブやディレイの余韻は、クリップの終わりで切れます。クリップの間が余韻より短いと、次のファイルの頭にも入ります")).small().color(ui.visuals().warn_fg_color)).wrap());
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(tr!("保存先"));
            if ui.button(tr!("変更...")).clicked() {
                let mut d = rfd::FileDialog::new().set_title(tr!("保存先のフォルダ"));
                if let Some(f) = &c.folder {
                    d = d.set_directory(crate::rec_ui::first_existing(f));
                }
                if let Some(f) = d.pick_folder() {
                    c.folder = Some(f);
                }
            }
            match &c.folder {
                Some(f) => ui.add(egui::Label::new(RichText::new(f.to_string_lossy()).weak()).truncate()),
                None => ui.colored_label(ui.visuals().warn_fg_color, tr!("フォルダを選んでください")),
            };
        });
        let rate = song.settings.sample_rate;
        let key = (cx.doc.editor.revision(), t.id.clone(), c.folder.clone(), c.output.format);
        if c.seen.as_ref().is_none_or(|s| s.key != key || s.at.elapsed().as_secs_f64() > 1.0) {
            let list = export::pieces(song, &t.id, c.folder.as_deref().unwrap_or(std::path::Path::new("")), c.output.format);
            let real = c.folder.as_ref().is_some_and(|f| f.is_dir());
            let there: Vec<&export::Piece> = list.iter().filter(|p| real && p.path.exists()).collect();
            let used = (!there.is_empty()).then(|| export::Used::of(song));
            let clash = there.iter().any(|p| used.as_ref().is_some_and(|u| u.has(&p.path)));
            let there = there.iter().map(|p| p.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
            c.seen = Some(Seen { key, at: std::time::Instant::now(), list, there, clash });
        }
        let Some(Seen { list, there, clash, .. }) = &c.seen else { return };
        let bytes: u64 = list.iter().map(|p| c.output.bytes(rate, p.len() as f64 / rate as f64)).sum();
        let secs = list.iter().map(|p| p.len()).sum::<u64>() as f64 / rate as f64;
        ui.label(RichText::new(tf!("長さ {}、{} 個のファイル、およそ {}", lemonteavideo_ui::fmt_hms_ms(secs), list.len(), size(bytes))).weak());
        if *clash {
            ui.colored_label(lemonteavideo_ui::theme::Pal::of(ui).err(), tr!("もとのファイルと同じフォルダには、書き出せません。別のフォルダを選んでください"));
        } else if !there.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, tf!("同じ名前のファイルを上書きします: {}", crate::batch_ui::some(there)));
        }
        ui.add_space(4.0);
        let ok = c.folder.is_some() && !list.is_empty() && !clash;
        if ui.add_enabled(ok, primary_button(ui, tr!("書き出す")).min_size(vec2(120.0, 30.0))).clicked() {
            self.start(cx, Span::of(song, None), vec![]);
        }
    }

    fn common(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>) {
        let cycle = cx.view.cycle.filter(|c| c.1 > c.0);
        ui.horizontal(|ui| {
            ui.label(tr!("範囲"));
            ui.radio_value(&mut self.part, false, tr!("曲の全体"));
            ui.add_enabled_ui(cycle.is_some(), |ui| ui.radio_value(&mut self.part, true, tr!("くり返しの範囲だけ")));
        });
        ui.horizontal(|ui| {
            ui.label(tr!("ファイル名"));
            ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(300.0));
        });
        ui.horizontal(|ui| {
            ui.label(tr!("保存先"));
            if ui.button(tr!("変更...")).clicked() {
                let mut d = rfd::FileDialog::new().set_title(tr!("保存先のフォルダ"));
                if let Some(f) = &self.folder {
                    d = d.set_directory(f);
                }
                if let Some(f) = d.pick_folder() {
                    self.folder = Some(f);
                }
            }
            match &self.folder {
                Some(f) => ui.add(egui::Label::new(RichText::new(f.to_string_lossy()).weak()).truncate()),
                None => ui.colored_label(ui.visuals().warn_fg_color, tr!("フォルダを選んでください")),
            };
        });
        let span = Span::of(song, cycle.filter(|_| self.part));
        let secs = span.len as f64 / song.settings.sample_rate as f64;
        let files = self.files(song);
        let bytes: u64 = files.iter().map(|f| f.output.bytes(song.settings.sample_rate, secs)).sum();
        ui.label(RichText::new(tf!("長さ {}、{} 個のファイル、およそ {}", lemonteavideo_ui::fmt_hms_ms(secs), files.len(), size(bytes))).weak());
        let there: Vec<String> = files.iter().filter(|f| f.path.exists()).map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        if !there.is_empty() {
            ui.colored_label(ui.visuals().warn_fg_color, tf!("同じ名前のファイルを上書きします: {}", there.join(tr!("、"))));
        }
        // 素材を上書きすると、戻せない
        let clash = files.iter().find(|f| export::in_use(song, &f.path)).map(|f| f.path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        if let Some(n) = &clash {
            ui.colored_label(lemonteavideo_ui::theme::Pal::of(ui).err(), tf!("{} は、この曲で使っている素材です。名前か保存先を変えてください", n));
        }
        ui.add_space(4.0);
        let ok = self.folder.is_some() && !files.is_empty() && span.len > 0 && clash.is_none();
        if ui.add_enabled(ok, primary_button(ui, tr!("書き出す")).min_size(vec2(120.0, 30.0))).clicked() {
            self.start(cx, span, files);
        }
    }

    fn files(&self, song: &Song) -> Vec<File> {
        let folder = self.folder.clone().unwrap_or_default();
        match self.tab {
            Tab::Master => self.list.iter().zip(export::names(&folder, &self.name, &self.list)).map(|(o, path)| File { target: Target::Master, output: Output { bare: self.bare, ..o.clone() }, path }).collect(),
            Tab::Clips => vec![],
            Tab::Stems => {
                let Some(o) = &self.stem else { return vec![] };
                let base = export::file_name(&self.name);
                let list: Vec<_> = song.tracks.iter().filter(|t| self.picked.contains(&t.id)).collect();
                let wide = list.len().to_string().len().max(2);
                list.iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let n = export::file_name(if t.name.is_empty() { crate::doc::kind_name(t.kind) } else { &t.name });
                        File { target: Target::Track(t.id.clone()), output: Output { bare: self.bare, ..o.clone() }, path: folder.join(format!("{base} - {:0wide$} {n}.{}", i + 1, o.format.ext())) }
                    })
                    .collect()
            }
        }
    }

    fn start(&mut self, cx: &mut Cx, span: Span, files: Vec<File>) {
        // プラグインの画面で触ったばかりのものも、書き出しに入れる
        crate::plugs::settle(cx);
        let mut v = read_setting(KEY).filter(|v| v.is_object()).unwrap_or_else(|| serde_json::json!({}));
        v["master"] = serde_json::to_value(&self.list).unwrap_or_default();
        v["stems"] = serde_json::to_value(self.stem.iter().collect::<Vec<_>>()).unwrap_or_default();
        v["tab"] = self.tab.key().into();
        v["clips_level"] = self.clips.level.into();
        v["clips_lufs"] = self.clips.lufs.into();
        v["dry"] = self.dry.into();
        v["wav_bare"] = self.bare.into();
        if !cx.doc.song().tags.is_empty() || cx.doc.song().cover.is_some() {
            v["info"] = crate::tags_ui::keep(cx.doc.song());
        }
        if let (Some(s), Some(f), true) = (&self.song, &self.folder, self.tab != Tab::Clips) {
            let mut list = folders();
            list.retain(|x| !lemonteavideo_sound::bank::same_file(&x.0, s));
            list.insert(0, (s.clone(), f.clone()));
            list.truncate(30);
            v["folders"] = list.iter().map(|(s, f)| serde_json::json!([s, f])).collect();
        }
        write_setting(KEY, v);
        let song = if self.tab == Tab::Stems {
            let picked: Vec<String> = self.picked.iter().cloned().collect();
            Arc::new(export::for_stems(cx.doc.song(), &picked, self.dry))
        } else {
            cx.doc.song().clone()
        };
        let bank = cx.player.bank().clone();
        let each = (self.tab == Tab::Clips).then(|| (self.clips.track.clone().unwrap_or_default(), Output { bare: true, ..self.clips.output.clone() }, self.clips.level.then_some(self.clips.lufs)));
        let folder = if each.is_some() { self.clips.folder.clone() } else { self.folder.clone() }.unwrap_or_default();
        let to = folder.clone();
        let (tx, rx) = channel();
        let (stop, now) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(0.0)));
        let (tags, cover) = (lemonteavideo_sound::tags::of(&song, &self.name), song.cover.as_ref().map(|c| PathBuf::from(&c.path)));
        let (s, n) = (stop.clone(), now.clone());
        std::thread::spawn(move || {
            let _awake = lemonteavideo_media::awake::Awake::new();
            let mut now = |p: f64| *n.lock().unwrap() = p;
            if let Some((track, output, lufs)) = each {
                let job = export::Each { song: &song, bank: &bank, ffmpeg: &ffmpeg_exe::find(), track, output, lufs, folder: to.clone() };
                let made = std::fs::create_dir_all(&to).map_err(|e| tf!("{} を作れません: {e}", to.display()));
                let _ = tx.send(made.and_then(|()| export::each(&job, &s, &mut now)));
                return;
            }
            let job = Job { song: &song, bank: &bank, ffmpeg: &ffmpeg_exe::find(), span, files, tags, cover };
            let _ = tx.send(export::run(&job, &s, &mut now));
        });
        self.work = Some(Work { stop, now, done: rx, folder });
        self.open = false;
    }

    fn result(&mut self, ctx: &egui::Context) {
        let Some((folder, r)) = self.made.clone() else { return };
        let mut close = false;
        egui::Modal::new(egui::Id::unique("song-export-made")).show(ctx, |ui| {
            ui.set_width(520.0);
            match &r {
                Err(e) => {
                    ui.heading(tr!("書き出せませんでした"));
                    ui.add(egui::Label::new(e).wrap());
                }
                Ok(r) => {
                    ui.heading(tr!("書き出しました"));
                    if r.files.len() > 5 {
                        ui.label(tf!("{} 個のファイル", r.files.len()));
                    }
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for f in &r.files {
                            ui.horizontal(|ui| {
                                ui.label(f.path.file_name().unwrap_or_default().to_string_lossy());
                                ui.label(RichText::new(size(f.bytes)).weak());
                            });
                            if f.clipped > 0 {
                                ui.colored_label(ui.visuals().warn_fg_color, tf!("0 dB を超えた {} サンプルが切れています。マスターの音量を下げるか、リミッターを足してください", f.clipped));
                            }
                        }
                    });
                    let l = &r.loudness;
                    ui.add_space(6.0);
                    if r.limited > 0 {
                        ui.colored_label(ui.visuals().warn_fg_color, tf!("いちばん大きい所が -1 dB を超えるので、決めた音量まで上げられなかったもの: {} 個", r.limited));
                    }
                    // クリップごとの書き出しでは、全体の大きさは測らない
                    if l.lufs.is_some() || l.peak != 0.0 {
                        ui.label(tf!("できた音の大きさ: ラウドネス {}、一番大きい所 {:.1} dBFS ({:.1} dBTP)", l.lufs.map_or("-".to_string(), |v| format!("{v:.1} LUFS")), l.peak, l.true_peak));
                    }
                    if r.cut_off {
                        ui.colored_label(ui.visuals().warn_fg_color, tr!("終わりの所で、まだ音が鳴っています。曲の設定の「余韻」を長くすると、最後まで入ります"));
                    }
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("フォルダを開く")).clicked() {
                    let _ = std::process::Command::new("explorer").arg(&folder).spawn();
                }
                close = ui.button(tr!("閉じる")).clicked();
            });
        });
        if close {
            self.made = None;
        }
    }
}

/// 形式 1 つの行（最後の「外す」は呼ぶ側で）
fn row(ui: &mut egui::Ui, i: usize, o: &mut Output, song: u32, encoders: &[Aac], formats: &[Format]) {
    egui::ComboBox::from_id_salt(("fmt", i)).width(96.0).selected_text(o.format.label()).show_ui(ui, |ui| {
        for f in formats {
            if ui.selectable_label(o.format == *f, format!("{} (.{})", f.label(), f.ext())).clicked() && o.format != *f {
                *o = Output { encoder: (*f == Format::Aac).then(|| encoders.first().copied()).flatten(), mono: o.mono, ..Output::new(*f) };
            }
        }
    });
    ui.horizontal(|ui| {
        match o.format {
            Format::Aac => {
                let now = o.encoder.unwrap_or(Aac::Ffmpeg);
                egui::ComboBox::from_id_salt(("enc", i)).width(150.0).selected_text(now.label()).show_ui(ui, |ui| {
                    for e in encoders {
                        if ui.selectable_label(now == *e, e.label()).clicked() {
                            o.encoder = Some(*e);
                        }
                    }
                });
            }
            Format::Opus => {
                egui::ComboBox::from_id_salt(("opus", i)).width(150.0).selected_text(if o.small { tr!("小さく (192 kbps)") } else { tr!("高音質 (510 kbps)") }).show_ui(ui, |ui| {
                    ui.selectable_value(&mut o.small, false, tr!("高音質 (510 kbps)"));
                    ui.selectable_value(&mut o.small, true, tr!("小さく (192 kbps)"));
                });
            }
            Format::Mp3 => drop(ui.label("LAME")),
            _ => drop(ui.label(RichText::new(tr!("ロスレス")).weak())),
        }
        if let Some(k) = o.kbps(song).filter(|_| o.format != Format::Opus) {
            ui.label(RichText::new(format!("{k} kbps")).weak());
        }
    });
    let rates: Vec<u32> = if o.format.lossless() && !o.format.rates().contains(&song) { std::iter::once(song).chain(o.format.rates().iter().copied()).collect() } else { o.format.rates().to_vec() };
    let usual = o.format.usual_rate(song);
    let label = |r: Option<u32>| match r {
        None if o.format.lossless() => tf!("曲と同じ ({song} Hz)"),
        None => format!("{usual} Hz"),
        Some(r) => format!("{r} Hz"),
    };
    let mut pick = o.sample_rate;
    ui.add_enabled_ui(rates.len() > 1, |ui| {
        egui::ComboBox::from_id_salt(("rate", i)).width(150.0).selected_text(label(o.sample_rate)).show_ui(ui, |ui| {
            ui.selectable_value(&mut pick, None, label(None));
            for r in rates.iter().filter(|r| **r != usual) {
                ui.selectable_value(&mut pick, Some(*r), format!("{r} Hz"));
            }
        });
    });
    o.sample_rate = pick;
    let depths = o.format.depths(o.encoder);
    let now = o.depth();
    ui.add_enabled_ui(depths.len() > 1, |ui| {
        egui::ComboBox::from_id_salt(("depth", i)).width(104.0).selected_text(now.label()).show_ui(ui, |ui| {
            for d in depths {
                if ui.selectable_label(now == *d, d.label()).clicked() {
                    o.depth = Some(*d);
                }
            }
        });
    });
    let ints = matches!(now, Depth::Int16 | Depth::Int24);
    ui.add_enabled_ui(ints, |ui| {
        let text = |d: Option<bool>| match d {
            None => tr!("自動"),
            Some(true) => tr!("掛ける"),
            Some(false) => tr!("掛けない"),
        };
        egui::ComboBox::from_id_salt(("dither", i)).width(80.0).selected_text(if ints { text(o.dither) } else { "-" }).show_ui(ui, |ui| {
            for d in [None, Some(true), Some(false)] {
                ui.selectable_value(&mut o.dither, d, text(d));
            }
        })
        .response
        .on_hover_text(tr!("ビット深度を下げるときの、ごく小さなノイズ。自動では、もうそのビット深度に収まっている音には掛けません"));
    });
}

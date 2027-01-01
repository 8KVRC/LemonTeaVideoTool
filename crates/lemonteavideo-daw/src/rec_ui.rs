//! 録音の画面（起動画面の「録音」。`lemonteavideo-daw.exe --record`）。
//!
//! 形式は「自動」がはじめの設定で、いちばん上のビット深度と 48 kHz にする。「機器の上限」と、受け付ける形式の中から選ぶ「手動」もある。
//! 「ITA コーパスの収録」（`corpus_ui`）に切り替えると、決まった文を順に録る。
//! 伴奏を選ぶと、それを流しながら録って、ファイルの頭を伴奏の頭にそろえる（`recorder::With`）。録る前に、伴奏だけを試しに流せる（`Trial`）。

use crate::corpus_ui::Corpus;
use crate::delay::Measured;
use crate::gear::{COUNT_MAX, Changed, Gear, Measure, Mode, RED, Set, behind, loudness};
use crate::recorder::{self, BEFORE, Done, Recorder, With};
use crate::takes::{self, Backing, Take};
use eframe::egui::{self, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_media::awake::Awake;
use lemonteavideo_media::sound_file::Kind;
use lemonteavideo_playback::audio::{AngleAudioSrc, AudioEngine};
use lemonteavideo_playback::input::Format;
use lemonteavideo_playback::output::{OutputMode, OutputSettings};
use lemonteavideo_playback::speaker::Speaker;
use lemonteavideo_ui::fmt_hms_ms;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

enum Run {
    Idle,
    /// 伴奏を読み直したときは、それも
    Starting(Receiver<Result<(Recorder, Option<Backing>), String>>),
    On(Box<Recorder>, #[allow(dead_code)] Awake),
    Stopping(Receiver<Vec<Done>>),
    /// 自己テスト用の見本（秒。負なら、始まるまでの残り）
    Sample(Format, f64),
}

/// 録る前に、伴奏だけを試しに流しているところ（録るときと同じ機器・音量・始まり・鳴らし方で）
enum Trial {
    /// 伴奏を読み直したときは、それも
    Starting(Receiver<Result<(Speaker, Option<Backing>), String>>),
    On(Speaker),
}

struct Row {
    done: Done,
    size: u64,
    /// 一緒に流した伴奏と、録り始めた所（伴奏の秒）
    back: Option<(PathBuf, f64)>,
}

pub struct RecApp {
    gear: Gear,
    back: Option<Backing>,
    loading: Option<Receiver<Result<Backing, String>>>,
    /// 録り始める所（伴奏の秒。0 なら頭から）
    from: f64,
    /// テイクを聞くときに、伴奏も流す
    together: bool,
    run: Run,
    trial: Option<Trial>,
    rows: Vec<Row>,
    play: Option<(PathBuf, AudioEngine)>,
    rename: Option<(PathBuf, String)>,
    message: Option<String>,
    /// 空き容量（ときどき調べる）
    room: Option<(Instant, Option<u64>)>,
    ask: bool,
    leave: bool,
    /// 「ITA コーパスの収録」を選んでいる
    script: bool,
    corpus: Corpus,
    test: Option<crate::selftest::Shots>,
    surface_retry: lemonteavideo_ui::gpu_errors::SurfaceRetry,
    gpu_recover: lemonteavideo_ui::gpu_recover::GpuRecover,
}

impl RecApp {
    pub fn new(ctx: &egui::Context, test: Option<PathBuf>) -> RecApp {
        let mut a = RecApp {
            gear: Gear::new(if test.is_some() { Set { dir: PathBuf::from(r"C:\Users\user\Music\LemonTea Video Tool"), volume: 70.0, ..Default::default() } } else { Set::load() }, test.is_some()),
            back: None,
            loading: None,
            from: 0.0,
            together: true,
            run: Run::Idle,
            trial: None,
            rows: Vec::new(),
            play: None,
            rename: None,
            message: None,
            room: None,
            ask: false,
            leave: false,
            script: false,
            corpus: Corpus::new(test.is_some()),
            test: test.map(crate::selftest::Shots::new),
            surface_retry: Default::default(),
            gpu_recover: Default::default(),
        };
        if a.test.is_some() {
            a.gear.sample();
        } else {
            a.gear.refresh(ctx);
        }
        a
    }

    /// 伴奏を読み込む（出力の機器のサンプリングレートに合わせる）
    fn load(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.busy() {
            return;
        }
        (self.play, self.trial) = (None, None);
        let out = self.gear.set.output.clone();
        self.loading = Some(behind(ctx, move || Backing::load(&path, &out)));
    }

    /// 録り始めるまでの残り（秒）。数えている間だけ
    fn left(&self) -> Option<f64> {
        match &self.run {
            Run::On(r, _) => r.left(),
            Run::Sample(_, t) if *t < 0.0 => Some(-t),
            _ => None,
        }
    }

    fn busy(&self) -> bool {
        !matches!(self.run, Run::Idle)
    }

    fn start(&mut self, ctx: &egui::Context) {
        if self.busy() || self.test.is_some() || self.loading.is_some() || self.gear.measure.is_some() {
            return;
        }
        (self.play, self.trial, self.message) = (None, None, None);
        // ヘッドホンをつないだなどで、既定の機器が変わっていることがある（遅れは、機器ごと）
        self.gear.names();
        if let Some(t) = self.gear.missing() {
            self.message = Some(t);
            return self.gear.look(ctx);
        }
        let (want, quiet) = (self.gear.want(), self.gear.quiet());
        let from = self.back.as_ref().map(|b| b.path.clone());
        let mut with = self.back.as_ref().map(|b| With { sound: b.sound.clone(), output: b.output.clone(), volume: loudness(self.gear.set.volume), from: self.from, delay: self.gear.delay().unwrap_or(0.0) / 1000.0 });
        let (device, only, kind, dir) = (self.gear.set.device.clone(), self.gear.set.only, self.gear.kind(), self.gear.set.dir.clone());
        let (stamp, count) = (lemonteavideo_media::folders::stamp(), self.gear.set.count as f64);
        self.run = Run::Starting(behind(ctx, move || {
            quiet();
            // 出力の機器のサンプリングレートが、伴奏を読み込んだときと違えば、読み直す
            let mut fresh = None;
            if let (Some(w), Some(p)) = (&mut with, &from)
                && lemonteavideo_playback::speaker::rate(&w.output).is_ok_and(|r| r != w.sound.rate)
            {
                let b = Backing::load(p, &w.output)?;
                w.sound = b.sound.clone();
                fresh = Some(b);
            }
            Recorder::start(&device, want, only, kind, &recorder::new_path(&dir, &stamp, kind), with, count).map(|r| (r, fresh))
        }));
    }

    /// 録り始める所（少し前から流す分も入れて。伴奏の秒）
    fn begin(&self) -> f64 {
        if self.from > 0.0 { (self.from - BEFORE).max(0.0) } else { 0.0 }
    }

    /// 伴奏だけを、録るときと同じように流す
    fn rehearse(&mut self, ctx: &egui::Context) {
        if self.busy() || self.loading.is_some() || self.gear.measure.is_some() {
            return;
        }
        (self.play, self.trial, self.message) = (None, None, None);
        self.gear.names();
        let Some(b) = &self.back else { return };
        let (path, out, sound, at, volume) = (b.path.clone(), b.output.clone(), b.sound.clone(), self.begin() - 0.1, loudness(self.gear.set.volume));
        self.trial = Some(Trial::Starting(behind(ctx, move || Backing::play(&path, &out, sound, at, volume))));
    }

    fn stop(&mut self, ctx: &egui::Context) {
        match std::mem::replace(&mut self.run, Run::Idle) {
            Run::On(r, _) => {
                // まだ数えているなら、やめるだけ（何も入っていないものとして、ファイルを残さない。機器が使えなくなったなどの理由は出す）
                let quit = r.left().is_some();
                self.run = Run::Stopping(behind(ctx, move || {
                    let mut v = r.stop();
                    if quit {
                        v.iter_mut().for_each(|d| d.frames = 0);
                    }
                    v
                }));
            }
            x => self.run = x,
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        if let Some(r) = self.loading.as_ref().and_then(|r| r.try_recv().ok()) {
            self.loading = None;
            match r {
                Ok(b) => {
                    if self.back.as_ref().is_none_or(|x| x.path != b.path) {
                        self.from = 0.0;
                    }
                    (self.back, self.message) = (Some(b), None);
                }
                Err(e) => (self.back, self.message) = (None, Some(e)),
            }
        }
        match &self.trial {
            Some(Trial::Starting(rx)) => {
                if let Ok(r) = rx.try_recv() {
                    match r {
                        Ok((s, b)) => {
                            // 用意している間に動かした音量
                            s.set_volume(loudness(self.gear.set.volume));
                            self.back = b.or(self.back.take());
                            self.trial = Some(Trial::On(s));
                        }
                        Err(e) => (self.message, self.trial) = (Some(e), None),
                    }
                }
            }
            Some(Trial::On(s)) if s.lost() => (self.message, self.trial) = (Some(tr!("伴奏の出力先が使えなくなりました").into()), None),
            Some(Trial::On(s)) if s.done() => self.trial = None,
            _ => {}
        }
        match &self.run {
            Run::Starting(rx) => {
                if let Ok(r) = rx.try_recv() {
                    match r {
                        Ok((r, b)) => {
                            self.back = b.or(self.back.take());
                            self.run = Run::On(Box::new(r), Awake::new());
                        }
                        Err(e) => {
                            (self.message, self.run) = (Some(e), Run::Idle);
                            self.gear.listen(ctx);
                        }
                    }
                }
            }
            Run::On(r, _) if r.over() => self.stop(ctx),
            Run::Stopping(rx) => {
                if let Ok(v) = rx.try_recv() {
                    self.run = Run::Idle;
                    self.message = v.iter().find_map(|d| d.error.clone());
                    if v.iter().any(|d| d.narrow) {
                        self.gear.narrow();
                    }
                    for d in v {
                        if d.frames > 0 {
                            let back = self.back.as_ref().filter(|_| d.fit.is_some_and(|f| !f.lost)).map(|b| (b.path.clone(), self.begin()));
                            self.rows.insert(0, Row { size: std::fs::metadata(&d.path).map_or(0, |m| m.len()), done: d, back });
                        } else {
                            // 何も入っていないファイルは残さない
                            let _ = std::fs::remove_file(&d.path);
                        }
                    }
                    self.room = None;
                    self.gear.listen(ctx);
                }
            }
            _ => {}
        }
        let peaks = self.corpus.tick(ctx, &mut self.gear);
        let peaks = if let Run::On(r, _) = &self.run { Some(r.meter.take()) } else { peaks };
        self.gear.tick(ctx, peaks);
        if let Some(e) = self.gear.error.take() {
            self.message = Some(e);
        }
        if let Some((p, e)) = &self.play {
            let end = self.rows.iter().find(|r| r.done.path == *p).map(|r| r.done.seconds());
            if end.is_none_or(|t| e.position() >= t) {
                self.play = None;
            }
        }
        if self.test.is_none() && self.room.as_ref().is_none_or(|r| r.0.elapsed() > Duration::from_secs(5)) {
            self.room = Some((Instant::now(), free(&self.gear.set.dir)));
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut set = self.gear.set.clone();
        let mut changed = Changed::default();
        egui::Grid::new("settings").num_columns(2).spacing(vec2(14.0, 8.0)).show(ui, |ui| {
            if self.script {
                self.corpus.part_row(ui);
            }
            changed = self.gear.rows(ui, &mut set);
            if !self.script {
                ui.label(tr!("伴奏"));
                ui.vertical(|ui| self.backing(ui, &mut set));
                ui.end_row();
            }
            ui.label(tr!("開始まで"));
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::DragValue::new(&mut set.count).range(0..=COUNT_MAX).speed(0.05).suffix(tr!(" 秒")));
                let t = if self.back.is_some() && !self.script { tr!("ボタンを押してから、伴奏と録音を始めるまでの時間です。0 なら、すぐに始めます") } else { tr!("ボタンを押してから、録音を始めるまでの時間です。0 なら、すぐに始めます") };
                ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
            });
            ui.end_row();
            if self.script {
                self.corpus.end_rows(ui, &self.gear);
                return self.corpus.other_row(ui);
            }
            ui.label(tr!("保存先"));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!("変更...")).clicked()
                    && let Some(d) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("保存先のフォルダを選ぶ"))).set_directory(first_existing(&set.dir)).pick_folder()
                {
                    set.dir = d;
                    self.room = None;
                }
                ui.label(set.dir.to_string_lossy());
            });
            ui.end_row();
        });
        if format!("{set:?}") != format!("{:?}", self.gear.set) {
            let out = set.output != self.gear.set.output;
            self.gear.keep(set);
            // 出力の機器が変わったら、そのサンプリングレートで読み直す
            if out && let Some(p) = self.back.as_ref().map(|b| b.path.clone()) {
                self.load(&ctx, p);
            }
        }
        if changed.again {
            self.gear.reload(&ctx);
        } else if changed.device {
            self.gear.look(&ctx);
        }
    }

    /// 一緒に流す伴奏
    fn backing(&mut self, ui: &mut egui::Ui, set: &mut Set) {
        let hint = |ui: &mut egui::Ui, t: &str| {
            ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
        };
        let mut pick = false;
        ui.horizontal_wrapped(|ui| {
            if self.loading.is_some() {
                ui.spinner();
                ui.label(RichText::new(tr!("読み込んでいます...")).weak());
                return;
            }
            match &self.back {
                None => pick = ui.button(tr!("伴奏を選ぶ...")).clicked(),
                Some(b) => {
                    ui.label(RichText::new(b.name()).strong());
                    ui.label(RichText::new(fmt_hms_ms(b.secs())).weak());
                    pick = ui.button(tr!("変更...")).clicked();
                    if ui.button(tr!("外す")).clicked() {
                        (self.back, self.play, self.trial, self.from) = (None, None, None, 0.0);
                    }
                }
            }
        });
        if pick && let Some(p) = rfd::FileDialog::new().set_title(tr!("伴奏を選ぶ")).add_filter(tr!("音声・動画"), &SOUNDS).pick_file() {
            self.load(&ui.ctx().clone(), p);
        }
        if self.back.is_none() {
            hint(ui, tr!("伴奏を流しながら録ると、ファイルの頭が伴奏の頭とそろうので、ミックスで位置を合わせなくて済みます。このウィンドウに、伴奏のファイルをドロップしても選べます"));
            // 決めてある流す先が使えないと、伴奏を読み込めない。そのときも、ここで変えられるように
            if set.output.is_empty() {
                return;
            }
        }
        ui.add_enabled_ui(self.back.is_some() && !self.gear.leaving(), |ui| ui.horizontal_wrapped(|ui| {
            let on = self.trial.is_some();
            let (icon, text) = if on { (Icon::Stop, tr!("止める")) } else { (Icon::Play, tr!("試しに流す")) };
            if icons::button_text(ui, icon, text, on, tr!("録るときと同じ機器・音量・始まりで、伴奏だけを流します (録音はしません)")).clicked() {
                if on { self.trial = None } else { self.rehearse(&ui.ctx().clone()) }
            }
            hint(ui, tr!("録る前に、伴奏の大きさを確かめられます。流しながら歌うと、下のメーターで、マイクの大きさも見られます"));
        }));
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("流す先"));
            let usual = tf!("既定のデバイス ({})", self.gear.default_output);
            let name = if set.output.is_empty() { usual.clone() } else { self.gear.outputs.iter().find(|d| d.id == set.output).map(|d| d.name.clone()).unwrap_or_default() };
            egui::ComboBox::from_id_salt("output").width(230.0).truncate().selected_text(name).show_ui(ui, |ui| {
                ui.selectable_value(&mut set.output, String::new(), usual);
                for d in &self.gear.outputs {
                    ui.selectable_value(&mut set.output, d.id.clone(), &d.name);
                }
            });
            ui.label(tr!("音量"));
            let r = ui.add(egui::Slider::new(&mut set.volume, 0.0..=100.0).suffix("%").max_decimals(0));
            if r.changed() {
                if let Some((_, e)) = &self.play {
                    e.set_gain(e.track_count() - 1, loudness(set.volume));
                }
                if let Some(Trial::On(s)) = &self.trial {
                    s.set_volume(loudness(set.volume));
                }
            }
        });
        if OutputMode::of_device(&set.output) == OutputMode::Asio {
            lemonteavideo_ui::asio::mark(ui);
        }
        self.gear.delay_row(ui);
        set.delays = self.gear.set.delays.clone();
        hint(ui, tr!("伴奏がマイクに入らないように、ヘッドホンで聞いてください"));
    }

    /// 伴奏の波形。押した所から録る
    fn strip(&mut self, ui: &mut egui::Ui) {
        let Some(b) = &self.back else { return };
        let (pal, long) = (Pal::of(ui), b.secs().max(0.01));
        let idle = matches!(self.run, Run::Idle);
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), if idle { Sense::click_and_drag() } else { Sense::hover() });
        let x = |t: f64| rect.left() + rect.width() * (t / long).clamp(0.0, 1.0) as f32;
        let now = match (&self.run, &self.play) {
            _ if self.left().is_some() => None,
            (Run::On(r, _), _) => r.speaker().and_then(|s| s.secs()),
            (Run::Sample(_, t), _) => Some(*t),
            _ if let Some(Trial::On(s)) = &self.trial => s.secs(),
            (_, Some((p, e))) if self.rows.iter().any(|r| r.done.path == *p && r.back.as_ref().is_some_and(|k| k.0 == b.path)) => Some(e.position()),
            _ => None,
        };
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, pal.gray(24));
        let mid = rect.center().y;
        let n = b.wave.len().max(1);
        let step = (n as f32 / rect.width()).ceil().max(1.0) as usize;
        for (i, w) in b.wave.chunks(step).enumerate() {
            let t = (i * step) as f64 / n as f64 * long;
            let h = w.iter().fold(0f32, |m, v| m.max(*v)).max(0.02) * (rect.height() * 0.5 - 3.0);
            let done = now.is_some_and(|k| t <= k);
            let col = if t + 1e-9 < self.from { pal.gray(62) } else if done { pal.accent() } else { pal.gray(120) };
            p.line_segment([pos2(x(t), mid - h), pos2(x(t), mid + h)], Stroke::new((rect.width() / (n / step).max(1) as f32).max(1.0), col));
        }
        if self.from > 0.0 {
            let k = x(self.from);
            p.line_segment([pos2(k, rect.top()), pos2(k, rect.bottom())], Stroke::new(2.0, RED));
            p.add(egui::Shape::convex_polygon(vec![pos2(k, rect.top()), pos2(k + 9.0, rect.top()), pos2(k, rect.top() + 9.0)], RED, Stroke::NONE));
        }
        if let Some(t) = now {
            p.line_segment([pos2(x(t), rect.top()), pos2(x(t), rect.bottom())], Stroke::new(1.5, pal.text()));
        }
        if (r.clicked() || r.dragged()) && let Some(q) = r.interact_pointer_pos() {
            let t = ((q.x - rect.left()) / rect.width()) as f64 * long;
            // 頭の近くは、頭から
            self.from = if t < 1.0 { 0.0 } else { t.min((long - 1.0).max(0.0)) };
        }
        // 試しに流している間は、押した所から流し直す
        if (r.clicked() || r.drag_stopped()) && self.trial.is_some() {
            self.rehearse(&ui.ctx().clone());
        }
        let r = r.on_hover_text(tr!("押した所から録ります"));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, idle, tr!("押した所から録ります")));
        ui.horizontal_wrapped(|ui| {
            if self.from > 0.0 {
                ui.label(tf!("{} から録ります ({} 秒前から流します)", fmt_hms_ms(self.from), BEFORE));
                if ui.add_enabled(idle, egui::Button::new(tr!("頭から録る"))).clicked() {
                    self.from = 0.0;
                }
            } else {
                ui.label(RichText::new(tr!("頭から録ります。途中から録るには、波形の、歌い始めの所を押します")).weak());
            }
        });
    }

    fn transport(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let left = self.left();
        let (seconds, format, on) = match &self.run {
            // 数えている間は、始まる所の時刻
            Run::On(r, _) if left.is_some() => (if r.speaker().is_some() { self.begin() } else { 0.0 }, Some(r.format()), true),
            // 伴奏と一緒なら、伴奏の時刻
            Run::On(r, _) => (r.speaker().map_or_else(|| r.seconds(), |s| s.secs().unwrap_or(0.0).max(0.0)), Some(r.format()), true),
            Run::Sample(f, t) => (t.max(0.0), Some(*f), true),
            // 試しに流している間は、伴奏の時刻
            _ => (if let Some(Trial::On(s)) = &self.trial { s.secs().unwrap_or(0.0).max(0.0) } else { 0.0 }, self.gear.file_format(), false),
        };
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(fmt_hms_ms(seconds)).monospace().size(34.0).color(if on && left.is_none() { RED } else { Pal::of(ui).text() }));
            let ready = matches!(self.run, Run::Idle | Run::On(..) | Run::Sample(..)) && !self.gear.leaving();
            let tip = if left.is_some() { tr!("やめる (スペース)") } else if on { tr!("止めて保存する (スペース)") } else { tr!("録音を始める (スペース)") };
            let resp = record_button(ui, left.map(|s| (s, self.gear.set.count)), on, ready, tip);
            let key = self.rename.is_none() && !self.ask && pressed(&ctx, egui::Key::Space);
            if ready && (resp.clicked() || key) {
                if on { self.stop(&ctx) } else { self.start(&ctx) }
            }
            ui.add_space(4.0);
            let state = match &self.run {
                Run::Starting(_) => tr!("準備しています...").to_string(),
                _ if self.gear.leaving() => tr!("準備しています...").to_string(),
                Run::Stopping(_) => tr!("保存しています...").to_string(),
                _ if let Some(s) = left => tf!("あと {} 秒で始めます。もう一度押すと、やめます", s.ceil()),
                // 数字は出さない（`Gear::formats` と同じわけで）。録ったファイルの形式は、下の一覧に出る
                _ if self.gear.set.mode == Mode::Shared => tr!("Windows の設定の形式").to_string(),
                _ => format.map(|f| f.label()).unwrap_or_default(),
            };
            ui.label(RichText::new(state).size(14.0));
            let left = self.room.as_ref().and_then(|r| r.1).zip(format).map(|(b, f)| b as f64 / (f.rate as f64 * f.block() as f64));
            let mut line = Vec::new();
            if on && left.is_none() && let Some(f) = format {
                // 小さくする形式では、本当の大きさを見る
                let packed = match &self.run {
                    Run::On(r, _) if r.kind().packed() => std::fs::metadata(&r.path).ok().map(|m| m.len()),
                    _ => None,
                };
                line.push(crate::export_ui::size(packed.unwrap_or((seconds * f.rate as f64) as u64 * f.block() as u64)));
            }
            if let Some(s) = left {
                let (h, m) = ((s / 3600.0) as u64, (s / 60.0) as u64 % 60);
                line.push(if self.gear.kind().packed() { tf!("あと {} 時間 {} 分 以上 録れます", h, m) } else { tf!("あと {} 時間 {} 分 録れます", h, m) });
            }
            ui.label(RichText::new(line.join(" / ")).weak());
            if let Run::On(r, _) = &self.run {
                if let Some(n) = &r.info.note {
                    ui.label(RichText::new(tf!("Windows の設定の形式で録音します: {}", n)).small().weak());
                    // 見込みと違って 32-bit float で開いた
                    if r.kind() != self.gear.kind() {
                        ui.label(RichText::new(lemonteavideo_i18n::tr(crate::gear::NOT_FLAC)).small().weak());
                    }
                }
                warnings(ui, r.gaps(), r.meter.clips());
            }
            if let Some(m) = &self.message {
                ui.label(RichText::new(m).color(Pal::of(ui).err()));
            }
        });
    }

    fn files(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr!("録音したもの")).strong());
            if ui.small_button(tr!("フォルダを開く")).clicked() {
                let _ = std::fs::create_dir_all(&self.gear.set.dir);
                lemonteavideo_ui::os_shell::open_folder(&self.gear.set.dir);
            }
            let same = |r: &Row| self.back.as_ref().is_some_and(|b| r.back.as_ref().is_some_and(|k| k.0 == b.path));
            if self.rows.iter().any(same) {
                ui.checkbox(&mut self.together, tr!("伴奏と一緒に聞く"));
                if ui.small_button(tr!("作曲プロジェクトとして保存...")).on_hover_text(tr!("伴奏と、一緒に録ったものを、同じ頭でトラックに並べた作曲プロジェクトを作ります。最初の画面の「音声編集」で開いて、ミックスできます")).clicked() {
                    self.save_song();
                }
            }
        });
        if self.rows.is_empty() {
            ui.label(RichText::new(tr!("まだありません")).weak());
        }
        for r in &self.rows {
            let d = &r.done;
            let playing = self.play.as_ref().is_some_and(|p| p.0 == d.path);
            ui.horizontal(|ui| {
                let (icon, tip) = if playing { (Icon::Stop, tr!("止める")) } else { (Icon::Play, tr!("聞く")) };
                ui.add_enabled_ui(matches!(self.run, Run::Idle), |ui| {
                    if icons::button(ui, icon, playing, tip).clicked() {
                        self.trial = None;
                        let back = r.back.as_ref().filter(|_| self.together).map(|b| b.0.as_path());
                        // 先に閉じる（同じ機器を、2 つ同時には開けないことがある）
                        self.play = None;
                        if !playing {
                            self.play = listen_to(&d.path, back, loudness(self.gear.set.volume), r.back.as_ref().map_or(0.0, |b| b.1), &self.gear.set.output);
                            self.message = self.play.as_ref().and_then(|p| p.1.warning.clone());
                        }
                    }
                });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(d.path.file_name().unwrap_or_default().to_string_lossy());
                    let at = self.play.as_ref().filter(|_| playing).map(|p| format!("{} / ", fmt_hms_ms(p.1.position()))).unwrap_or_default();
                    ui.label(RichText::new(format!("{at}{} / {} / {}", fmt_hms_ms(d.seconds()), d.format.label(), crate::export_ui::size(r.size))).small().weak());
                    if let Some(e) = &d.error {
                        ui.add(egui::Label::new(RichText::new(e).small().color(Pal::of(ui).err())).wrap());
                    }
                    warnings(ui, d.gaps, d.clips);
                    if let Some(f) = d.fit {
                        fit(ui, f);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(tr!("場所を開く")).clicked() {
                        lemonteavideo_ui::os_shell::show_file(&d.path);
                    }
                    if ui.small_button(tr!("名前を変える")).clicked() {
                        self.rename = Some((d.path.clone(), d.path.file_stem().unwrap_or_default().to_string_lossy().into()));
                    }
                });
            });
            ui.separator();
        }
    }

    /// 伴奏と、一緒に録ったものを、作曲プロジェクトにする
    fn save_song(&mut self) {
        let Some(b) = &self.back else { return };
        let takes: Vec<Take> = self
            .rows
            .iter()
            .rev()
            .filter_map(|r| r.back.as_ref().filter(|k| k.0 == b.path).map(|k| Take { path: r.done.path.clone(), from: k.1, secs: r.done.seconds(), drift: r.done.fit.map_or(0.0, |f| f.drift) }))
            .collect();
        let name = tf!("{} の録音", b.path.file_stem().unwrap_or_default().to_string_lossy());
        let ext = lemonteavideo_song::io::EXT;
        let Some(to) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("作曲プロジェクトとして保存"))).add_filter(tr!("作曲プロジェクト"), &[ext]).set_directory(first_existing(&self.gear.set.dir)).set_file_name(format!("{name}.{ext}")).save_file() else { return };
        self.message = takes::song(&name, &b.path, &takes).and_then(|s| lemonteavideo_song::io::save(&s, &to)).err().map(|e| tf!("保存できません: {e}"));
        if self.message.is_none() {
            lemonteavideo_ui::os_shell::show_file(&to);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        self.gear.measuring(ctx, loudness(self.gear.set.volume), &mut || (self.play, self.trial) = (None, None));
        if let Some((path, mut name)) = self.rename.take() {
            let mut keep = true;
            let m = egui::Modal::new(egui::Id::unique("rename")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(tr!("名前を変える"));
                let r = ui.text_edit_singleline(&mut name);
                r.request_focus();
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.add(primary_button(ui, tr!("決定"))).clicked() || enter {
                        keep = false;
                        self.set_name(&path, name.trim());
                    }
                    keep &= !ui.button(tr!("キャンセル")).clicked();
                });
            });
            if keep && !m.should_close() {
                self.rename = Some((path, name));
            }
        }
        if self.ask {
            let m = egui::Modal::new(egui::Id::unique("closing")).show(ctx, |ui| {
                ui.set_width(340.0);
                // 収録では、文の途中までのものは使えないので、残さない
                let line = self.corpus.recording();
                ui.label(if line { tr!("文を録っている途中です。今の録音を捨てて、閉じますか?") } else { tr!("録音中です。止めて、保存してから閉じますか?") });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button(ui, if line { tr!("捨てて閉じる") } else { tr!("止めて閉じる") })).clicked() {
                        (self.ask, self.leave) = (false, true);
                        self.corpus.finish(&self.gear);
                        self.stop(ctx);
                    }
                    if ui.button(tr!("録音を続ける")).clicked() {
                        self.ask = false;
                    }
                });
            });
            self.ask &= !m.should_close();
        }
    }

    fn set_name(&mut self, path: &Path, name: &str) {
        let to = path.with_file_name(format!("{name}.{}", path.extension().unwrap_or_default().to_string_lossy()));
        if name.is_empty() || to == path {
            return;
        }
        if self.play.as_ref().is_some_and(|p| p.0 == path) {
            self.play = None;
        }
        let r = if to.exists() { Err(tr!("同じ名前のファイルがあります").to_string()) } else { std::fs::rename(path, &to).map_err(|e| e.to_string()) };
        match r {
            Ok(()) => self.rows.iter_mut().filter(|r| r.done.path == path).for_each(|r| r.done.path = to.clone()),
            Err(e) => self.message = Some(tf!("名前を変えられません: {e}")),
        }
    }

    /// 自己テスト: 見本の状態を順に作って撮る
    fn self_test(&mut self, ctx: &egui::Context) {
        let Some(mut t) = self.test.take() else { return };
        match t.stage() {
            0 => t.shot_after(ctx, 0.5, "auto"),
            // 開いたプルダウン
            n @ (7 | 8) => {
                self.gear.measure = None;
                self.gear.peek = ["format", "file"][n as usize - 7];
                (self.gear.set.mode, self.gear.set.kind) = if n == 8 { (Mode::Shared, Kind::Flac) } else { (Mode::Auto, Kind::Wav) };
                t.shot_after(ctx, 0.4, ["formats", "files"][n as usize - 7]);
            }
            1 => {
                self.gear.set.mode = Mode::Manual;
                t.shot_after(ctx, 0.3, "manual");
            }
            2 => {
                let f = Format { rate: 48000, channels: 2, bits: 24, float: false };
                self.gear.set.mode = Mode::Auto;
                self.run = Run::Sample(f, 83.456);
                self.back = None;
                self.room = Some((Instant::now(), Some(500 << 30)));
                if self.rows.is_empty() {
                    for (n, s, clips) in [("19-02-11", 201.5, 0), ("18-58-40", 12.25, 3)] {
                        let frames = (s * 48000.0) as u64;
                        self.rows.push(Row { size: frames * 6, done: Done { path: recorder::new_path(&self.gear.set.dir, &format!("2026-12-29 {n}"), Kind::Wav), format: f, narrow: false, frames, gaps: 0, clips, fit: None, error: None }, back: None });
                    }
                }
                t.shot_after(ctx, 0.3, "");
            }
            3 => {
                // 始まるまでの秒数を数えている
                self.gear.set.count = 5;
                self.run = Run::Sample(Format { rate: 48000, channels: 2, bits: 24, float: false }, -2.4);
                t.shot_after(ctx, 0.3, "count");
            }
            4 => {
                // 伴奏を選んで、途中から
                if self.back.is_none() {
                    let n = 48000 * 200;
                    let x: Vec<f32> = (0..n).map(|i| { let t = i as f32 / 48000.0; (0.35 + 0.3 * (t * 0.31).sin().abs() * (t * 0.05).cos().abs()) * (1.0 - (t * 2.0).fract() * 0.6) * (t * 700.0).sin() }).collect();
                    let sound = lemonteavideo_playback::speaker::Sound { rate: 48000, data: Arc::new([x.clone(), x]) };
                    (self.back, self.from, self.run) = (Some(Backing::of("C:/Users/user/Music/Instrumental.wav".into(), String::new(), sound)), 47.5, Run::Idle);
                    self.gear.default_output = "Headphones".into();
                    // ASIO の、試験用の偽のドライバー（`asio/src/fake.cpp`）が渡されていれば、それで流すところを
                    if let Some(d) = lemonteavideo_playback::speaker::devices().into_iter().find(|d| d.id.starts_with("asio:fake:")) {
                        self.gear.set.output = d.id.clone();
                        self.gear.outputs = vec![d];
                    }
                    for r in &mut self.rows {
                        (r.back, r.done.fit) = (self.back.as_ref().map(|b| (b.path.clone(), 0.0)), Some(recorder::Fit { drift: 0.008, ..Default::default() }));
                    }
                }
                t.shot_after(ctx, 0.3, "backing");
            }
            5 => {
                // FLAC を選んであるときに、32-bit float の形式にした
                (self.gear.set.mode, self.gear.set.kind) = (Mode::Shared, Kind::Flac);
                t.shot_after(ctx, 0.3, "float");
            }
            6 => {
                (self.gear.set.mode, self.gear.set.kind) = (Mode::Auto, Kind::Wav);
                self.gear.measure = Some(Measure { result: Some(Ok(Measured { secs: 0.0123, heard: 8 })), ..Default::default() });
                t.shot_after(ctx, 0.4, "measure");
            }
            n @ 9..=13 => {
                // ITA コーパスの収録: 設定・録っているところ（いちばん長い文）・気になる所のある文
                (self.gear.peek, self.back, self.script) = ("", None, true);
                (self.gear.set.mode, self.gear.set.kind, self.gear.set.count) = (Mode::Auto, Kind::Wav, 0);
                if n > 9 {
                    self.corpus.sample(&self.gear, n == 10);
                }
                if n >= 12 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(if n == 12 { vec2(1280.0, 720.0) } else { vec2(560.0, 520.0) }));
                }
                t.shot_after(ctx, if n >= 12 { 1.0 } else { 0.4 }, ["corpus", "corpus-on", "corpus-note", "corpus-wide", "corpus-low"][n as usize - 9]);
            }
            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
        ctx.request_repaint();
        self.test = Some(t);
    }
}

/// キーを押したところか（押しっぱなしのくり返しは数えない）。ほかの部品には渡さない
pub fn pressed(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input_mut(|i| {
        let mut hit = false;
        i.events.retain(|e| match e {
            egui::Event::Key { key: k, pressed: true, repeat, modifiers, .. } if *k == key && modifiers.is_none() => {
                hit |= !repeat;
                false
            }
            _ => true,
        });
        hit
    })
}

/// 丸い録音ボタン。`left` は、数えている間の (残りの秒数, 全部の秒数)
pub fn record_button(ui: &mut egui::Ui, left: Option<(f64, u32)>, on: bool, ready: bool, tip: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(76.0, 76.0), if ready { Sense::click() } else { Sense::hover() });
    let pal = Pal::of(ui);
    let p = ui.painter();
    p.circle(r.center(), 36.0, pal.gray(if resp.hovered() && ready { 62 } else { 46 }), Stroke::new(2.0, pal.gray(112)));
    if let Some((s, all)) = left {
        // 残りの秒数と、減っていく輪
        let part = (s / all.max(1) as f64).min(1.0) as f32;
        let round = (0..=64).map(|i| { let a = (i as f32 / 64.0 * part - 0.25) * std::f32::consts::TAU; r.center() + vec2(a.cos(), a.sin()) * 33.0 }).collect();
        p.add(egui::Shape::line(round, Stroke::new(4.0, pal.warn())));
        p.text(r.center(), egui::Align2::CENTER_CENTER, s.ceil(), egui::FontId::proportional(38.0), pal.text());
    } else if on {
        p.rect_filled(egui::Rect::from_center_size(r.center(), vec2(26.0, 26.0)), 4.0, RED);
    } else {
        p.circle_filled(r.center(), 21.0, if ready { RED } else { pal.gray(90) });
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ready, tip));
    resp.on_hover_text(tip)
}

/// 抜けと振り切れの知らせ
fn warnings(ui: &mut egui::Ui, gaps: u64, clips: u64) {
    let col = Pal::of(ui).warn();
    if gaps > 0 {
        ui.label(RichText::new(tf!("音が {} 回抜けました", gaps)).small().color(col));
    }
    if clips > 0 {
        ui.label(RichText::new(tf!("{} サンプルが振り切れています。入力の音量を下げてください", clips)).small().color(col));
    }
}

/// 音の拡張子（伴奏に選べるもの。動画の音も）
const SOUNDS: [&str; 24] = ["wav", "aif", "aiff", "flac", "wv", "mp3", "m4a", "aac", "ogg", "opus", "w64", "caf", "tta", "ape", "wma", "mka", "mp4", "mov", "mkv", "webm", "avi", "mts", "m2ts", "mpg"];

/// 伴奏とのそろい具合の知らせ
fn fit(ui: &mut egui::Ui, f: recorder::Fit) {
    let warn = Pal::of(ui).warn();
    if f.lost {
        ui.label(RichText::new(tr!("流す先が鳴らした時刻を答えないため、頭をそろえられませんでした")).small().color(warn));
    } else if f.drift.abs() >= 0.005 {
        let ms = format!("{:.0}", f.drift.abs() * 1000.0);
        let t = if f.drift > 0.0 { tf!("終わりの所で、歌が伴奏より {} ms 遅れます (機器の時計の速さの違い)。作曲プロジェクトにすると、自動で直ります", ms) } else { tf!("終わりの所で、歌が伴奏より {} ms 早くなります (機器の時計の速さの違い)。作曲プロジェクトにすると、自動で直ります", ms) };
        ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
    }
    if f.breaks > 0 {
        ui.label(RichText::new(tf!("伴奏が {} 回途切れました。後ろの方で、位置がずれているかもしれません", f.breaks)).small().color(warn));
    }
}

/// 録ったもの `path` を、出力の機器 `to`（空なら既定）で、`from` 秒から鳴らす。`back` があれば、伴奏も一緒に（`volume` は、伴奏の音量）
pub fn listen_to(path: &Path, back: Option<&Path>, volume: f32, from: f64, to: &str) -> Option<(PathBuf, AudioEngine)> {
    let src = |p: &Path| AngleAudioSrc { path: p.to_path_buf(), stream: None, offset: 0.0 };
    let out = OutputSettings { device: to.into(), mode: OutputMode::of_device(to) };
    let e = AudioEngine::new_on(std::iter::once(src(path)).chain(back.map(src)).collect(), &out)?;
    if back.is_some() {
        e.set_gain(1, volume);
    }
    e.seek(from);
    e.set_playing(true);
    Some((path.to_path_buf(), e))
}

/// いちばん近い、もうあるフォルダ
pub fn first_existing(p: &Path) -> PathBuf {
    p.ancestors().find(|d| d.is_dir()).unwrap_or(Path::new("")).to_path_buf()
}

fn free(dir: &Path) -> Option<u64> {
    lemonteavideo_render::free_space(&first_existing(dir))
}

impl eframe::App for RecApp {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        lemonteavideo_ui::save_window(storage);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && self.test.is_none() && (!matches!(self.run, Run::Idle) || self.corpus.working()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // 保存しているだけなら、終わるのを待って閉じる
            if self.corpus.working() && !self.corpus.recording() {
                self.leave = true;
                self.corpus.finish(&self.gear);
            }
            if self.left().is_some() {
                // まだ始まっていないなら、聞かずにやめて閉じる
                self.leave = true;
                self.stop(ctx);
            }
            self.ask |= !self.leave && (matches!(self.run, Run::On(..)) || self.corpus.recording());
        }
        if self.leave && matches!(self.run, Run::Idle) && !self.corpus.working() {
            if self.corpus.stay() {
                self.leave = false;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &root.ctx().clone();
        self.surface_retry.tick(ctx, frame);
        self.gpu_recover.tick(ctx, frame);
        self.tick(ctx);
        egui::CentralPanel::default().show(root, |ui| {
            if self.corpus.open() {
                return self.corpus.stage(ui, &mut self.gear, !self.ask);
            }
            // 低い画面でも、全部に手が届くように
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(4.0);
                let idle = matches!(self.run, Run::Idle);
                ui.add_enabled_ui(idle, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (on, t) in [(false, tr!("ふつうの録音")), (true, tr!("ITA コーパスの収録"))] {
                            if ui.selectable_label(self.script == on, RichText::new(t).size(15.0)).clicked() && self.script != on {
                                self.script = on;
                                (self.play, self.trial) = (None, None);
                            }
                        }
                    });
                    ui.add_space(4.0);
                    self.settings(ui)
                });
                ui.add_space(6.0);
                self.gear.meters(ui);
                if self.script {
                    return self.corpus.gate(ui, &mut self.gear);
                }
                if self.back.is_some() {
                    ui.add_space(6.0);
                    self.strip(ui);
                }
                self.transport(ui);
                ui.add_space(4.0);
                ui.separator();
                self.files(ui);
            });
        });
        self.dialogs(ctx);
        // 落とされたファイルを、伴奏にする
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| !p.as_os_str().is_empty()));
        if let Some(p) = dropped.filter(|_| !self.script) {
            self.load(ctx, p);
        }
        self.self_test(ctx);
        // メーターを動かす
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// スペースを押しっぱなしにしても、始めると止めるをくり返さない
    #[test]
    fn holding_a_key_is_one_press() {
        use egui::{Event, Key, Modifiers, RawInput};
        let ctx = egui::Context::default();
        let key = |repeat: bool, modifiers: Modifiers| Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat, modifiers };
        let see = |events: Vec<Event>| {
            let mut v = (false, 0);
            let mut out = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| {
                if ui.ctx().cumulative_pass_nr() % 2 == 0 || v == (false, 0) {
                    v = (pressed(ui.ctx(), Key::Space), ui.ctx().input(|i| i.events.len()));
                }
            });
            out.textures_delta.clear();
            v
        };
        assert_eq!(see(vec![key(false, Modifiers::NONE)]), (true, 0));
        assert_eq!(see(vec![key(true, Modifiers::NONE)]), (false, 0));
        assert!(!see(vec![key(false, Modifiers::CTRL)]).0);
        assert!(!see(vec![]).0);
    }
}

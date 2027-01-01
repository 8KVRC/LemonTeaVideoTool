//! 録音の画面の「ITA コーパスの収録」: 文を 1 つずつ大きく出して、順に録る。
//!
//! 機器は、始めてから終わるまで開いたまま（`recorder::Session`）。文ごとに別のファイルにして、名前は文の番号。録ってあるかどうかは、
//! 保存先のフォルダを見て決めるので、途中でやめても、続きから録れる。

use crate::corpus::{self, Check, LINES, Line, Part, Room};
use crate::gear::{Gear, RED, behind};
use crate::rec_ui::{listen_to, pressed, record_button};
use crate::recorder::{Done, Levels, MARGIN, Session, Take};
use eframe::egui::{self, Color32, FontId, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_media::awake::Awake;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_playback::audio::AudioEngine;
use lemonteavideo_playback::input::Format;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const KEY: &str = "corpus";

/// 止めたあと
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum After {
    /// 次の文に進む
    #[default]
    Next,
    Stay,
    /// 次の文に進んで、すぐに録り始める
    Go,
}

impl After {
    const ALL: [After; 3] = [After::Next, After::Stay, After::Go];

    fn label(self) -> &'static str {
        match self {
            After::Next => tr!("次の文に進む"),
            After::Stay => tr!("同じ文のままにする"),
            After::Go => tr!("次の文に進んで、すぐに録り始める"),
        }
    }

    fn key(self) -> &'static str {
        match self {
            After::Next => "next",
            After::Stay => "stay",
            After::Go => "go",
        }
    }
}

/// 覚えておく設定
#[derive(Clone, Debug, PartialEq)]
struct Choice {
    part: Part,
    /// 空なら、録音の保存先の中の `ITA_corpus`
    dir: Option<PathBuf>,
    after: After,
    /// 文の字の大きさ（入りきらない長い文は、これより小さくする）
    size: f32,
    /// 参考音源（ほかの人の収録データ）のフォルダと、文が出たら自動で流すか
    other: Option<PathBuf>,
    auto: bool,
}

const SIZES: std::ops::RangeInclusive<f32> = 18.0..=64.0;

impl Choice {
    fn load() -> Choice {
        let v = read_setting(KEY).unwrap_or_default();
        Choice {
            part: Part::ALL.into_iter().find(|p| v["part"] == p.key()).unwrap_or_default(),
            dir: v["dir"].as_str().filter(|s| !s.is_empty()).map(PathBuf::from),
            after: After::ALL.into_iter().find(|a| v["after"] == a.key()).unwrap_or_default(),
            size: v["size"].as_f64().map_or(36.0, |s| (s as f32).clamp(*SIZES.start(), *SIZES.end())),
            other: v["reference"].as_str().filter(|s| !s.is_empty()).map(PathBuf::from),
            auto: v["reference_auto"].as_bool().unwrap_or(false),
        }
    }

    fn save(&self) {
        write_setting(KEY, serde_json::json!({"part": self.part.key(), "dir": self.dir, "after": self.after.key(), "size": self.size, "reference": self.other, "reference_auto": self.auto}));
    }
}

/// 録ってある文
struct Have {
    path: PathBuf,
    /// 長さ（秒。裏で調べている間は None）
    secs: Option<f64>,
    /// 今回録ったものなら、その録れ具合
    now: Option<(Done, Check)>,
}

impl Have {
    /// 聞いて確かめた方がよい
    fn bad(&self) -> bool {
        self.now.as_ref().is_some_and(|(d, c)| poor(d, c))
    }
}

fn poor(d: &Done, c: &Check) -> bool {
    c.bad() || d.clips > 0 || d.gaps > 0
}

/// 録り終えて、文の番号の名前にしたもの
struct Kept {
    line: usize,
    done: Done,
    check: Check,
    levels: Levels,
    path: Result<PathBuf, String>,
}

enum Phase {
    Ready,
    /// 始めるまでの秒数を数えている（始める時刻）
    Count(Instant),
    On(Take),
    /// 止めて、保存している
    Ending(Receiver<Kept>),
    /// 自己テスト用の見本
    Sample,
}

/// 鳴らしている音
struct Play {
    line: usize,
    /// 参考音源
    other: bool,
    secs: f64,
    engine: AudioEngine,
}

pub struct Corpus {
    set: Choice,
    have: HashMap<usize, Have>,
    /// 調べたフォルダ
    seen: PathBuf,
    lens: Option<Receiver<Vec<(usize, f64)>>>,
    /// 今の文（`LINES` の番号）
    at: usize,
    opening: Option<Receiver<Result<Session, String>>>,
    /// 開いている機器（その間は、画面が消えるのも止める）
    session: Option<(Session, Awake)>,
    phase: Phase,
    /// 保存を待たずに、次へ進んだもの（文の番号と一緒に）
    later: Vec<(usize, Receiver<Kept>)>,
    /// 最後に止めた時
    stopped: Option<Instant>,
    /// 閉じるところ（次の文は録り始めない）
    closing: bool,
    /// 最後に録った文の、音の大きさ
    wave: Option<(usize, Levels)>,
    play: Option<Play>,
    /// 参考音源（文の番号 → ファイル）と、調べたフォルダ
    others: HashMap<usize, PathBuf>,
    heard: Option<PathBuf>,
    finding: Option<Receiver<HashMap<usize, PathBuf>>>,
    /// 文を出したところ（参考音源を自動で流す）
    cue: bool,
    message: Option<String>,
    /// 全部録り終えた
    all: bool,
    /// 一覧に、まだのものだけを出す
    rest: bool,
    /// 一覧を、今の文が見える所まで動かす
    show: bool,
    test: bool,
    /// 自己テスト: 機器を開かずに、収録の画面を見せる
    shown: bool,
}

impl Corpus {
    pub fn new(test: bool) -> Corpus {
        let set = if test { Choice { part: Part::Both, dir: None, after: After::Next, size: 36.0, other: None, auto: false } } else { Choice::load() };
        Corpus { set, have: HashMap::new(), seen: PathBuf::new(), lens: None, at: 0, opening: None, session: None, phase: Phase::Ready, later: Vec::new(), stopped: None, closing: false, wave: None, play: None, others: HashMap::new(), heard: None, finding: None, cue: false, message: None, all: false, rest: false, show: true, test, shown: false }
    }

    fn dir(&self, gear: &Gear) -> PathBuf {
        self.set.dir.clone().unwrap_or_else(|| gear.set.dir.join("ITA_corpus"))
    }

    /// 収録の画面を出しているか（機器を開いている間も）
    pub fn open(&self) -> bool {
        self.session.is_some() || self.opening.is_some() || self.shown
    }

    /// 録っているか、保存している
    pub fn working(&self) -> bool {
        matches!(self.phase, Phase::On(_) | Phase::Ending(_)) || !self.later.is_empty()
    }

    pub fn recording(&self) -> bool {
        matches!(self.phase, Phase::On(_))
    }

    /// 保存先のフォルダに、録ってある文を調べる
    fn look(&mut self, ctx: &egui::Context, dir: PathBuf) {
        self.have = corpus::scan(&dir).into_iter().map(|(i, path)| (i, Have { path, secs: None, now: None })).collect();
        self.seen = dir;
        let list: Vec<(usize, PathBuf)> = self.have.iter().map(|(i, h)| (*i, h.path.clone())).collect();
        self.lens = Some(behind(ctx, move || list.into_iter().filter_map(|(i, p)| Some((i, lemonteavideo_media::probe::probe(&p).ok()?.duration.as_f64()))).collect()));
    }

    fn count(&self, part: Part) -> usize {
        part.range().filter(|i| self.have.contains_key(i)).count()
    }

    /// 録ったものを、まだ保存している文か
    fn pending(&self, i: usize) -> bool {
        self.later.iter().any(|l| l.0 == i) || i == self.at && matches!(self.phase, Phase::Ending(_))
    }

    /// 今の文より後ろの（なければ頭からの）、まだ録っていない文に進む
    fn next(&mut self) {
        let r = self.set.part.range();
        match (self.at + 1..r.end).chain(r).find(|i| !self.have.contains_key(i) && !self.pending(*i)) {
            Some(i) => self.go_to(i),
            None => self.all = true,
        }
    }

    fn go_to(&mut self, i: usize) {
        (self.at, self.show, self.cue) = (i, true, true);
        if self.wave.as_ref().is_some_and(|w| w.0 != i) {
            self.wave = None;
        }
    }

    /// 並びの順に、前後の文へ
    fn step(&mut self, by: i64) {
        self.leave();
        let r = self.set.part.range();
        self.go_to((self.at as i64 + by).clamp(r.start as i64, r.end as i64 - 1) as usize);
    }

    /// 保存しているものは、待たずに後で受け取る
    fn leave(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Ready) {
            Phase::Ending(rx) => self.later.push((self.at, rx)),
            x => self.phase = x,
        }
        self.play = None;
    }

    /// 機器を開いて、収録の画面にする
    fn enter(&mut self, ctx: &egui::Context, gear: &mut Gear) {
        gear.names();
        if let Some(t) = gear.missing() {
            self.message = Some(t);
            return gear.look(ctx);
        }
        self.look(ctx, self.dir(gear));
        let r = self.set.part.range();
        self.at = r.clone().find(|i| !self.have.contains_key(i)).unwrap_or(r.start);
        (self.message, self.all, self.show, self.wave, self.cue) = (None, false, true, None, true);
        let (device, want, only, kind, quiet) = (gear.set.device.clone(), gear.want(), gear.set.only, gear.kind(), gear.quiet());
        self.opening = Some(behind(ctx, move || {
            quiet();
            Session::open(&device, want, only, kind)
        }));
    }

    /// 機器を離して、設定の画面に戻る
    fn exit(&mut self, ctx: &egui::Context, gear: &mut Gear) {
        (self.play, self.phase) = (None, Phase::Ready);
        if let Some((s, _)) = self.session.take() {
            // 機器を離してから、音の大きさを見る方に戻る
            gear.listen_after(ctx, move || drop(s));
        }
    }

    /// `lead` は、押す前の音を入れる長さ（秒）
    fn begin(&mut self, gear: &Gear, lead: f64) {
        (self.play, self.message, self.all) = (None, None, false);
        let dir = self.dir(gear);
        let Some((s, _)) = &mut self.session else { return };
        match s.begin(&corpus::temp(&dir, LINES[self.at].id, s.kind()), lead) {
            Ok(t) => self.phase = Phase::On(t),
            Err(e) => self.message = Some(e),
        }
    }

    /// 録り始める（秒数を数えるなら、数え始める）
    fn start(&mut self, gear: &Gear) {
        // 流していた音や、前の文の声の終わりは入れない
        let lead = if self.play.is_some() { 0.0 } else { self.stopped.map_or(MARGIN, |t| t.elapsed().as_secs_f64()).min(MARGIN) };
        self.play = None;
        match gear.set.count {
            0 => self.begin(gear, lead),
            n => self.phase = Phase::Count(Instant::now() + Duration::from_secs(n as u64)),
        }
    }

    /// 止めて、保存する
    fn keep(&mut self, ctx: &egui::Context, gear: &Gear, t: Take) -> Receiver<Kept> {
        t.end();
        self.stopped = Some(Instant::now());
        let (line, dir) = (self.at, self.dir(gear));
        behind(ctx, move || {
            let (done, levels) = t.finish();
            // 書けなかったものは残さない（前に録ったものが、そのまま使える）
            let error = done.error.clone().or_else(|| (done.frames == 0).then(|| tr!("入力デバイスから、音が届きません").to_string()));
            let path = match error {
                Some(e) => {
                    let _ = std::fs::remove_file(&done.path);
                    Err(e)
                }
                // 録ったものは、書きかけの名前のまま残っている
                None => corpus::store(&done.path, &dir, LINES[line].id).map_err(|e| format!("{e} ({})", done.path.file_name().unwrap_or_default().to_string_lossy())),
            };
            Kept { line, check: corpus::check(&levels, done.format.rate, &LINES[line]), done, levels, path }
        })
    }

    /// 録音ボタンか、スペース
    pub fn press(&mut self, ctx: &egui::Context, gear: &Gear) {
        match std::mem::replace(&mut self.phase, Phase::Ready) {
            Phase::Ready => self.start(gear),
            Phase::Count(_) => {}
            Phase::On(t) => self.phase = Phase::Ending(self.keep(ctx, gear, t)),
            // 保存が終わるのを待たずに、次の文を録り始める
            Phase::Ending(rx) if self.set.after != After::Stay => {
                self.later.push((self.at, rx));
                self.next();
                if !self.all {
                    self.start(gear);
                }
            }
            x => self.phase = x,
        }
    }

    /// ウィンドウを閉じるとき: 録っている途中のものは、文の終わりまで入っていないので残さない。保存しているものは、終わるのを待つ
    pub fn finish(&mut self, gear: &Gear) {
        (self.closing, self.message) = (true, None);
        self.drop_take(gear, false);
        self.leave();
    }

    /// 閉じる前の保存に失敗したか（知らせるために、閉じるのをやめる）
    pub fn stay(&mut self) -> bool {
        let bad = self.closing && self.message.is_some();
        self.closing &= !bad;
        bad
    }

    /// 今のものを捨てる。`again` なら、すぐに同じ文を録り直す
    fn drop_take(&mut self, gear: &Gear, again: bool) {
        match std::mem::replace(&mut self.phase, Phase::Ready) {
            Phase::On(t) => {
                std::thread::spawn(move || t.cancel());
                if again {
                    // 言い間違えた声の終わりを入れない
                    self.begin(gear, 0.0);
                }
            }
            Phase::Count(_) => {}
            x => self.phase = x,
        }
    }

    /// 保存したものを、一覧に入れる。聞いて確かめた方がよければ true
    fn accept(&mut self, k: Kept, gear: &mut Gear) -> bool {
        if k.done.narrow {
            gear.narrow();
        }
        match k.path {
            Ok(path) => {
                let h = Have { path, secs: Some(k.done.seconds()), now: Some((k.done, k.check)) };
                let bad = h.bad();
                self.have.insert(k.line, h);
                if k.line == self.at {
                    self.wave = Some((k.line, k.levels));
                }
                bad
            }
            Err(e) => {
                self.message = Some(tf!("{} を保存できません: {}", LINES[k.line].id, e));
                if self.have.get(&k.line).is_some_and(|h| !h.path.is_file()) {
                    self.have.remove(&k.line);
                }
                self.all = false;
                true
            }
        }
    }

    /// 裏で進めていたものを受け取る。返すのは、メーターに出す大きさ
    pub fn tick(&mut self, ctx: &egui::Context, gear: &mut Gear) -> Option<Vec<f32>> {
        if let Some(r) = self.lens.as_ref().and_then(|r| r.try_recv().ok()) {
            self.lens = None;
            for (i, s) in r {
                if let Some(h) = self.have.get_mut(&i).filter(|h| h.secs.is_none()) {
                    h.secs = Some(s);
                }
            }
        }
        if let Some(r) = self.opening.as_ref().and_then(|r| r.try_recv().ok()) {
            self.opening = None;
            match r {
                Ok(s) => self.session = Some((s, Awake::screen())),
                Err(e) => {
                    self.message = Some(e);
                    gear.listen(ctx);
                }
            }
        }
        let mut got = Vec::new();
        self.later.retain(|l| l.1.try_recv().map(|k| got.push(k)).is_err());
        got.into_iter().for_each(|k| _ = self.accept(k, gear));
        match &self.phase {
            Phase::Count(t) if Instant::now() >= *t => {
                self.phase = Phase::Ready;
                self.begin(gear, MARGIN);
            }
            // 書けなくなったら、そこまでで止める（わけは、保存したときに出る）
            Phase::On(t) if t.over() => self.press(ctx, gear),
            Phase::Ending(rx) => {
                if let Ok(k) = rx.try_recv() {
                    self.phase = Phase::Ready;
                    // 気になる所があれば、進まずに知らせる
                    if !self.accept(k, gear) && self.set.after != After::Stay && !self.closing {
                        self.next();
                        if self.set.after == After::Go && !self.all && self.session.as_ref().is_some_and(|s| !s.0.lost()) {
                            self.start(gear);
                        }
                    }
                }
            }
            _ => {}
        }
        if self.session.as_ref().is_some_and(|s| s.0.lost()) && !matches!(self.phase, Phase::Ending(_)) {
            // 録っている途中のものは、文の終わりまで入っていないので、残さない
            self.drop_take(gear, false);
            self.exit(ctx, gear);
            self.message = Some(tr!("入力デバイスが使えなくなったため、そこまでで止めました").into());
        }
        if self.play.as_ref().is_some_and(|p| p.engine.position() >= p.secs) {
            self.play = None;
        }
        // 参考音源のフォルダを変えたら、裏で探し直す
        if self.heard != self.set.other && !self.test {
            self.heard = self.set.other.clone();
            self.others.clear();
            self.finding = self.set.other.clone().map(|d| behind(ctx, move || corpus::reference(&d)));
        }
        if let Some(v) = self.finding.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.others, self.finding) = (v, None);
        }
        // 文が出たら、参考音源を流す（すぐに録り始める設定なら、流さない）
        if self.cue && self.session.is_some() && self.finding.is_none() && !matches!(self.phase, Phase::Ending(_)) {
            self.cue = false;
            if self.set.auto && matches!(self.phase, Phase::Ready) && !self.all {
                self.play = None;
                self.listen(gear, true);
            }
        }
        self.session.as_ref().map(|s| s.0.meter.take())
    }

    /// 設定の表の行: 文章
    pub fn part_row(&mut self, ui: &mut egui::Ui) {
        ui.label(tr!("文章"));
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                for p in Part::ALL {
                    if ui.radio(self.set.part == p, format!("{} ({})", p.label(), tf!("{} 文", p.range().len()))).clicked() {
                        self.set.part = p;
                        self.keep_set();
                    }
                }
            });
            let t = tr!("ITA コーパスは、声の合成や変換の学習に使われる、日本語の文章集です (パブリックドメイン)。1 文ずつ画面に出して、順に録ります。文ごとに別のファイルになり、名前は文の番号です。途中でやめても、続きから録れます");
            ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
        });
        ui.end_row();
    }

    /// 設定の表の行: 参考音源
    pub fn other_row(&mut self, ui: &mut egui::Ui) {
        ui.label(tr!("参考音源"));
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                let now = self.set.other.clone();
                if ui.button(if now.is_some() { tr!("変更...") } else { tr!("フォルダを選ぶ...") }).clicked() {
                    let mut d = rfd::FileDialog::new().set_title(tr!("参考音源のフォルダ"));
                    if let Some(p) = &now {
                        d = d.set_directory(p);
                    }
                    if let Some(p) = d.pick_folder() {
                        (self.set.other, self.heard) = (Some(p), None);
                        self.keep_set();
                    }
                }
                let Some(p) = now else { return };
                ui.label(RichText::new(p.file_name().unwrap_or_default().to_string_lossy()).strong()).on_hover_text(p.to_string_lossy());
                if self.finding.is_some() {
                    ui.spinner();
                } else {
                    let n = self.set.part.range().filter(|i| self.others.contains_key(i)).count();
                    ui.label(RichText::new(tf!("{} / {} 文", n, self.set.part.range().len())).color(if n > 0 { Pal::of(ui).ok() } else { Pal::of(ui).warn() }));
                }
                if ui.button(tr!("外す")).clicked() {
                    self.set.other = None;
                    self.keep_set();
                }
                if ui.checkbox(&mut self.set.auto, tr!("文が出たら、自動で流す")).changed() {
                    self.keep_set();
                }
            });
            let t = tr!("ほかの人が読んだ収録データのフォルダを選ぶと、文ごとに、読み方の参考に聞けます (録音には入りません)。ファイルの名前の番号で、文と結び付けます");
            ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
        });
        ui.end_row();
    }

    fn keep_set(&self) {
        if !self.test {
            self.set.save();
        }
    }

    /// 設定の表の行: 止めたあと・保存先
    pub fn end_rows(&mut self, ui: &mut egui::Ui, gear: &Gear) {
        ui.label(tr!("止めたあと"));
        egui::ComboBox::from_id_salt("after").width(300.0f32.min(ui.available_width())).selected_text(self.set.after.label()).show_ui(ui, |ui| {
            for a in After::ALL {
                if ui.selectable_label(self.set.after == a, a.label()).clicked() {
                    self.set.after = a;
                    self.keep_set();
                }
            }
        });
        ui.end_row();
        ui.label(tr!("保存先"));
        ui.horizontal_wrapped(|ui| {
            let dir = self.dir(gear);
            if ui.button(tr!("変更...")).clicked()
                && let Some(d) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("保存先のフォルダを選ぶ"))).set_directory(crate::rec_ui::first_existing(&dir)).pick_folder()
            {
                self.set.dir = Some(d);
                self.keep_set();
            }
            ui.label(dir.to_string_lossy());
        });
        ui.end_row();
    }

    /// 設定の画面の下の、始めるボタン
    pub fn gate(&mut self, ui: &mut egui::Ui, gear: &mut Gear) {
        let ctx = ui.ctx().clone();
        let dir = self.dir(gear);
        if self.seen != dir && !self.test {
            self.look(&ctx, dir);
        }
        let (n, all) = (self.count(self.set.part), self.set.part.range().len());
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            let text = if n == 0 { tr!("収録を始める").to_string() } else { tf!("続きから収録する ({} / {} 文)", n, all) };
            let b = lemonteavideo_ui::theme::primary_button(ui, &text).min_size(vec2(260.0, 40.0));
            if ui.add_enabled(self.opening.is_none() && gear.measure.is_none(), b).clicked() && !self.test {
                self.enter(&ctx, gear);
            }
            ui.add_space(6.0);
            if let Some(f) = gear.file_format() {
                ui.label(RichText::new(format!("{} / {}", gear.kind().label(), f.label())).weak());
            }
            if gear.file_format().is_some_and(|f| f.channels > 1) {
                ui.add(egui::Label::new(RichText::new(tr!("マイクが 1 本なら、「録る音」で、つないであるチャンネルだけを選ぶと、モノラルのファイルになります")).small().weak()).wrap());
            }
            if let Some(m) = &self.message {
                ui.label(RichText::new(m).color(Pal::of(ui).err()));
            }
        });
    }

    fn keys(&mut self, ctx: &egui::Context, gear: &Gear) {
        use egui::{Key, Modifiers};
        // 前後の文へ移るのは、押しっぱなしでも
        let hit = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if pressed(ctx, Key::Space) {
            self.press(ctx, gear);
        }
        if hit(Key::Escape) {
            self.drop_take(gear, false);
        }
        if pressed(ctx, Key::R) && self.recording() {
            self.drop_take(gear, true);
        }
        if matches!(self.phase, Phase::Ready | Phase::Ending(_)) {
            if hit(Key::ArrowLeft) || hit(Key::ArrowUp) {
                self.step(-1);
            }
            if hit(Key::ArrowRight) || hit(Key::ArrowDown) {
                self.step(1);
            }
            for (k, other) in [(Key::P, false), (Key::O, true)] {
                if pressed(ctx, k) {
                    self.toggle(gear, other);
                }
            }
        }
    }

    /// 今の文の録音か、参考音源（`other`）を聞く。同じものを鳴らしていれば、止める
    fn toggle(&mut self, gear: &Gear, other: bool) {
        if self.play.take().is_none_or(|p| p.other != other) {
            self.listen(gear, other);
        }
    }

    fn listen(&mut self, gear: &Gear, other: bool) {
        // 保存している間は待つ（前の録音を鳴らしていると、入れ替えられない）
        if !other && self.pending(self.at) {
            return;
        }
        let path = if other { self.others.get(&self.at) } else { self.have.get(&self.at).map(|h| &h.path) };
        let Some(path) = path else { return };
        let known = self.have.get(&self.at).and_then(|h| h.secs).filter(|_| !other);
        let Some(secs) = known.or_else(|| Some(lemonteavideo_media::probe::probe(path).ok()?.duration.as_f64())) else { return };
        // 先に閉じる（同じ機器を、2 つ同時には開けないことがある）
        self.play = None;
        self.play = listen_to(path, None, 0.0, 0.0, &gear.set.output).map(|p| Play { line: self.at, other, secs, engine: p.1 });
        if let Some(w) = self.play.as_ref().and_then(|p| p.engine.warning.clone()) {
            self.message = Some(w);
        }
    }

    /// 収録の画面
    pub fn stage(&mut self, ui: &mut egui::Ui, gear: &mut Gear, keys: bool) {
        let ctx = ui.ctx().clone();
        if self.opening.is_none() && keys {
            self.keys(&ctx, gear);
        }
        let mut quit = false;
        ui.horizontal(|ui| {
            quit = ui.add_enabled(!self.working() && self.opening.is_none(), egui::Button::new(tr!("終わる"))).on_hover_text(tr!("設定の画面に戻ります。続きは、いつでも録れます")).clicked();
            for p in [Part::Emotion, Part::Recitation].into_iter().filter(|p| self.set.part == Part::Both || self.set.part == *p) {
                ui.label(format!("{} {} / {}", p.label(), self.count(p), p.range().len()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().slider_width = 90.0;
                let r = ui.add(egui::Slider::new(&mut self.set.size, SIZES).show_value(false));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, tr!("文字の大きさ")));
                if r.drag_stopped() || r.lost_focus() {
                    self.keep_set();
                }
                ui.label(tr!("文字の大きさ"));
            });
        });
        let (n, all) = (self.count(self.set.part), self.set.part.range().len());
        ui.add(egui::ProgressBar::new(n as f32 / all as f32).desired_height(5.0));
        ui.add_space(4.0);
        if ui.available_width() > 1000.0 {
            egui::Panel::right("corpus-list").resizable(true).default_size(360.0).min_size(260.0).show(ui, |ui| self.list(ui));
            egui::CentralPanel::default().show(ui, |ui| {
                let h = (ui.available_height() - 300.0).max(120.0);
                self.reader(ui, gear, h);
            });
        } else {
            let tall = ui.available_height();
            egui::ScrollArea::vertical().id_salt("corpus-page").auto_shrink([false, false]).show(ui, |ui| {
                self.reader(ui, gear, (tall * 0.37).clamp(110.0, 420.0));
                ui.separator();
                // 低い画面でも、一覧に手が届くように
                let left = (tall - ui.min_rect().height() - 6.0).max(170.0);
                ui.allocate_ui(vec2(ui.available_width(), left), |ui| self.list(ui));
            });
        }
        if quit {
            self.exit(&ctx, gear);
        }
    }

    /// 文と、録るボタン。`high` は、文の枠の高さ
    fn reader(&mut self, ui: &mut egui::Ui, gear: &mut Gear, high: f32) {
        let ctx = ui.ctx().clone();
        let (pal, line) = (Pal::of(ui), &LINES[self.at]);
        let on = matches!(self.phase, Phase::On(_) | Phase::Sample);
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::hover());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, line.plain()));
        let p = ui.painter_at(rect);
        p.rect(rect.shrink(1.5), 6.0, pal.gray(24), if on { Stroke::new(3.0, RED) } else { Stroke::new(1.0, pal.gray(62)) }, egui::StrokeKind::Inside);
        let small = FontId::proportional(13.0);
        p.text(rect.min + vec2(14.0, 10.0), egui::Align2::LEFT_TOP, line.id, FontId::monospace(13.0), pal.text_weak());
        let (word, col) = match self.have.get(&self.at) {
            _ if on => (format!("{} {}", tr!("録音中"), tf!("{:.1} 秒", if let Phase::On(t) = &self.phase { t.seconds() } else { 1.0 })), RED),
            Some(h) => (h.secs.map_or_else(|| tr!("録音済み").into(), |s| format!("{} {}", tr!("録音済み"), tf!("{:.1} 秒", s))), if h.bad() { pal.warn() } else { pal.ok() }),
            None => (tr!("まだ録っていません").into(), pal.text_weak()),
        };
        p.text(pos2(rect.right() - 14.0, rect.top() + 10.0), egui::Align2::RIGHT_TOP, word, small, col);
        sentence(ui, Rect::from_min_max(rect.min + vec2(18.0, 30.0), rect.max - vec2(18.0, 10.0)), line, self.set.size);
        ui.add_space(6.0);
        gear.meters(ui);
        self.waves(ui);
        self.buttons(ui, gear);
        let state = match &self.phase {
            _ if self.opening.is_some() => tr!("準備しています...").to_string(),
            Phase::Count(t) => tf!("あと {} 秒で始めます。もう一度押すと、やめます", t.saturating_duration_since(Instant::now()).as_secs_f64().ceil()),
            Phase::On(_) | Phase::Sample if self.set.after == After::Go => tr!("読み終わったら、スペースキー (続けて、次の文を録ります)。言い直すときは R、休むときは Esc").into(),
            Phase::On(_) | Phase::Sample => tr!("読み終わったら、スペースキーで止めます。言い直すときは R、やめるときは Esc").into(),
            Phase::Ending(_) => tr!("保存しています...").into(),
            Phase::Ready if self.all => tr!("全部の文を録り終えました").into(),
            Phase::Ready if self.have.contains_key(&self.at) => tf!("録音済みです。スペースキーで録り直せます (前の録音は「{}」フォルダに移します)", corpus::old_dir(&self.dir(gear)).file_name().unwrap_or_default().to_string_lossy()),
            Phase::Ready => tr!("スペースキーを押して、ひと呼吸おいてから読みます").into(),
        };
        ui.vertical_centered(|ui| {
            // 知らせが出たり消えたりしても、下の一覧が動かないように、高さを決めておく
            ui.set_min_height(66.0);
            ui.add(egui::Label::new(RichText::new(state).size(14.0)).wrap());
            self.notes(ui, gear);
            if self.all && matches!(self.phase, Phase::Ready) {
                ui.add(egui::Label::new(RichText::new(tr!("前後の無音や音量をまとめてそろえるには、最初の画面の「音声編集」の、「ファイル」の「録音をまとめて直す」を使います")).small().weak()).wrap());
            }
            if let Some(m) = &self.message {
                ui.add(egui::Label::new(RichText::new(m).color(pal.err())).wrap());
            }
        });
        if self.all && self.play.is_none() && !on {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// 今の文の録れ具合の知らせ
    fn notes(&self, ui: &mut egui::Ui, gear: &Gear) {
        let pal = Pal::of(ui);
        let mut say = |t: String, col: Color32| {
            ui.add(egui::Label::new(RichText::new(t).small().color(col)).wrap());
        };
        if let Some((s, _)) = &self.session {
            if let Some(n) = &s.info.note {
                say(tf!("Windows の設定の形式で録音します: {}", n), pal.text_weak());
            }
            if s.kind() != gear.kind() {
                say(lemonteavideo_i18n::tr(crate::gear::NOT_FLAC).into(), pal.text_weak());
            }
        }
        if !matches!(self.phase, Phase::Ready) {
            return;
        }
        let Some((d, c)) = self.have.get(&self.at).and_then(|h| h.now.as_ref()) else { return };
        if d.gaps > 0 {
            say(tf!("音が {} 回抜けました", d.gaps), pal.warn());
        }
        if d.clips > 0 {
            say(tf!("{} サンプルが振り切れています。入力の音量を下げてください", d.clips), pal.warn());
        }
        for (on, t) in [
            (c.quiet, tr!("声が小さすぎます。マイクに近づくか、入力の音量を上げてください")),
            (c.head, tr!("読み始めが切れているかもしれません。スペースキーを押してから、ひと呼吸おいて読んでください")),
            (c.tail, tr!("読み終わりが切れているかもしれません。読み終わってから、ひと呼吸おいて止めてください")),
            (c.short, tr!("文に比べて、短すぎます。最後まで録れているか、聞いて確かめてください")),
        ] {
            if on {
                say(t.into(), pal.warn());
            }
        }
        match c.room {
            Some(Room::Quiet) => say(tr!("まわりの音: 静かです").into(), pal.text_weak()),
            Some(Room::Some) => say(tr!("まわりの音: 少し入っています").into(), pal.text_weak()),
            Some(Room::Loud) => say(tr!("まわりの音: 大きめです。エアコンや換気扇を止めて、マイクに近づくと、減らせます").into(), pal.warn()),
            None => {}
        }
    }

    /// 録っている音か、録ったばかりの音の形
    fn waves(&self, ui: &mut egui::Ui) {
        let pal = Pal::of(ui);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, pal.gray(24));
        let now;
        let list = match (&self.phase, &self.wave) {
            (Phase::On(t), _) => {
                now = t.levels();
                &now
            }
            (_, Some((i, l))) if *i == self.at => l,
            _ => return,
        };
        let total = list.iter().map(|l| l.0 as f64).sum::<f64>().max(1.0);
        // 録っている間は、右へ伸びていく（10 秒を超えたら、全体が入るように縮める）
        let rate = self.session.as_ref().map_or(48000, |s| s.0.info.format.rate) as f64;
        let long = if matches!(self.phase, Phase::On(_)) { total.max(rate * 10.0) } else { total };
        let (mut at, mid, w) = (0.0, rect.center().y, rect.width() as f64);
        let mut last = (-1.0f32, 0.0f32);
        for (n, v) in list {
            let x = rect.left() + (at / long * w) as f32;
            at += *n as f64;
            last.1 = last.1.max(*v);
            if x - last.0 >= 1.0 {
                let h = last.1.sqrt().max(0.02) * (rect.height() * 0.5 - 2.0);
                p.line_segment([pos2(x, mid - h), pos2(x, mid + h)], Stroke::new(1.0, if last.1 >= 0.999 { RED } else { pal.accent() }));
                last = (x, 0.0);
            }
        }
        if let Some(k) = self.play.as_ref().filter(|p| p.line == self.at && !p.other) {
            let x = rect.left() + (k.engine.position() * rate / long * w) as f32;
            p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], Stroke::new(1.5, pal.text()));
        }
    }

    fn buttons(&mut self, ui: &mut egui::Ui, gear: &Gear) {
        let ctx = ui.ctx().clone();
        // 参考音源があれば、3 段にする
        let three = self.set.other.is_some();
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), if three { 114.0 } else { 84.0 }), Sense::hover());
        let row = |i: usize| if three { (i as f32 - 1.0) * 34.0 } else { i as f32 * 34.0 - 17.0 };
        let (c, side) = (rect.center(), (rect.width() * 0.5 - 60.0).min(190.0));
        let at = |x: f32, y: f32, w: f32| Rect::from_center_size(pos2(c.x + x, c.y + y), vec2(w, 30.0));
        let still = matches!(self.phase, Phase::Ready | Phase::Ending(_)) && self.opening.is_none();
        let r = self.set.part.range();
        let half = side * 0.5 + 50.0;
        // 左右に、前と次の文。録っている間は、右に言い直し
        ui.add_enabled_ui(still && self.at > r.start, |ui| {
            if ui.put(at(-half, row(0), side), egui::Button::new(format!("{} (←)", tr!("前の文")))).clicked() {
                self.step(-1);
            }
        });
        ui.add_enabled_ui(still && self.at + 1 < r.end, |ui| {
            if ui.put(at(half, row(0), side), egui::Button::new(format!("{} (→)", tr!("次の文")))).clicked() {
                self.step(1);
            }
        });
        let playing = |c: &Corpus, other: bool| c.play.as_ref().is_some_and(|p| p.other == other);
        ui.add_enabled_ui(still && self.have.contains_key(&self.at) && !self.pending(self.at), |ui| {
            if ui.put(at(-half, row(1), side), egui::Button::new(format!("{} (P)", if playing(self, false) { tr!("止める") } else { tr!("聞く") }))).clicked() {
                self.toggle(gear, false);
            }
        });
        if three {
            let file = self.others.get(&self.at).cloned();
            ui.add_enabled_ui(still && file.is_some(), |ui| {
                let r = ui.put(at(-half, row(2), side), egui::Button::new(format!("{} (O)", if playing(self, true) { tr!("止める") } else { tr!("参考音源を聞く") })));
                let r = r.on_hover_text(file.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()).on_disabled_hover_text(tr!("この文の参考音源は、見つかりません"));
                if r.clicked() {
                    self.toggle(gear, true);
                }
            });
            ui.scope_builder(egui::UiBuilder::new().max_rect(at(half, row(2), side)).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                if ui.checkbox(&mut self.set.auto, tr!("文が出たら、自動で流す")).changed() {
                    self.keep_set();
                }
            });
        }
        ui.add_enabled_ui(matches!(self.phase, Phase::On(_) | Phase::Sample), |ui| {
            if ui.put(at(half, row(1), side), egui::Button::new(format!("{} (R)", tr!("言い直す")))).on_hover_text(tr!("今のものを捨てて、すぐに同じ文を録り直します")).clicked() {
                self.drop_take(gear, true);
            }
        });
        let left = if let Phase::Count(t) = &self.phase { Some(t.saturating_duration_since(Instant::now()).as_secs_f64()) } else { None };
        let on = matches!(self.phase, Phase::On(_) | Phase::Sample | Phase::Count(_));
        let ready = self.opening.is_none();
        let tip = if left.is_some() { tr!("やめる (スペース)") } else if on { tr!("止めて保存する (スペース)") } else { tr!("録音を始める (スペース)") };
        ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_center_size(c, vec2(76.0, 76.0))), |ui| {
            if record_button(ui, left.map(|s| (s, gear.set.count)), on, ready, tip).clicked() && ready {
                self.press(&ctx, gear);
            }
        });
        // 決めた所に置いたあとは、次の位置が、最後に置いたものの下になっている
        ui.advance_cursor_after_rect(rect);
    }

    /// 文の一覧
    fn list(&mut self, ui: &mut egui::Ui) {
        const HIGH: f32 = 24.0;
        let pal = Pal::of(ui);
        let range = self.set.part.range();
        let bad: Vec<usize> = range.clone().filter(|i| self.have.get(i).is_some_and(Have::bad)).collect();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr!("文の一覧")).strong());
            if ui.checkbox(&mut self.rest, tr!("まだのものだけ")).changed() {
                self.show = true;
            }
            if ui.small_button(tr!("フォルダを開く")).clicked() {
                let _ = std::fs::create_dir_all(&self.seen);
                lemonteavideo_ui::os_shell::open_folder(&self.seen);
            }
            if !bad.is_empty() && ui.add_enabled(!self.recording(), egui::Button::new(RichText::new(tf!("確かめた方がよいもの: {}", bad.len())).color(pal.warn())).small()).on_hover_text(tr!("押すたびに、次のものへ移ります")).clicked() {
                self.leave();
                self.go_to(bad.iter().copied().find(|i| *i > self.at).unwrap_or(bad[0]));
            }
        });
        let rows: Vec<usize> = range.filter(|i| !self.rest || *i == self.at || !self.have.contains_key(i)).collect();
        let space = ui.spacing().item_spacing.y;
        let mut area = egui::ScrollArea::vertical().id_salt("corpus-lines").auto_shrink([false, false]);
        if std::mem::take(&mut self.show) {
            let k = rows.iter().position(|i| *i == self.at).unwrap_or(0) as f32;
            area = area.vertical_scroll_offset((k * (HIGH + space) - ui.available_height() * 0.4).max(0.0));
        }
        let still = matches!(self.phase, Phase::Ready | Phase::Ending(_));
        let mut to = None;
        area.show_rows(ui, HIGH, rows.len(), |ui, shown| {
            for &i in &rows[shown] {
                let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), HIGH), if still { Sense::click() } else { Sense::hover() });
                let (p, line, have) = (ui.painter_at(rect), &LINES[i], self.have.get(&i));
                if i == self.at {
                    p.rect_filled(rect, 3.0, pal.accent_fill(60));
                } else if r.hovered() && still {
                    p.rect_filled(rect, 3.0, pal.gray(46));
                }
                let c = pos2(rect.left() + 13.0, rect.center().y);
                match have {
                    Some(h) if h.bad() => _ = icons::paint(&p, icons::icon_rect(ui.ctx(), c, 14.0), Icon::Warning, pal.warn()),
                    Some(_) => _ = p.add(egui::Shape::line(vec![c + vec2(-5.0, 0.0), c + vec2(-1.5, 4.0), c + vec2(5.0, -4.5)], Stroke::new(2.0, pal.ok()))),
                    None => _ = p.circle_stroke(c, 4.0, Stroke::new(1.0, pal.gray(112))),
                }
                let y = rect.center().y;
                let at = p.text(pos2(rect.left() + 27.0, y), egui::Align2::LEFT_CENTER, line.id, FontId::monospace(11.0), pal.text_weak()).right().max(rect.left() + 132.0);
                let end = match have.and_then(|h| h.secs) {
                    Some(s) => p.text(pos2(rect.right() - 6.0, y), egui::Align2::RIGHT_CENTER, tf!("{:.1} 秒", s), FontId::proportional(11.0), pal.text_weak()).left(),
                    None => rect.right(),
                };
                let clip = Rect::from_min_max(pos2(at + 8.0, rect.top()), pos2(end - 8.0, rect.bottom()));
                p.with_clip_rect(clip).text(pos2(clip.left(), y), egui::Align2::LEFT_CENTER, line.plain(), FontId::proportional(13.0), if have.is_some() { pal.text_weak() } else { pal.text() });
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, still, i == self.at, format!("{} {}", line.id, line.plain())));
                if r.clicked() {
                    to = Some(i);
                }
            }
        });
        if let Some(i) = to {
            self.leave();
            self.go_to(i);
            self.show = false;
        }
    }

    /// 自己テストの見本
    pub fn sample(&mut self, gear: &Gear, on: bool) {
        let f = Format { rate: 48000, channels: 1, bits: 24, float: false };
        let dir = self.dir(gear);
        for i in 0..14usize {
            let secs = LINES[i].beats() as f64 / 7.5 + 0.9;
            let done = Done { path: PathBuf::new(), format: f, narrow: false, frames: (secs * 48000.0) as u64, gaps: 0, clips: if i == 6 { 12 } else { 0 }, fit: None, error: None };
            self.have.insert(i, Have { path: dir.join(format!("{}.wav", LINES[i].id)), secs: Some(secs), now: Some((done, Check { room: Some(Room::Quiet), ..Default::default() })) });
        }
        let wave: Levels = (0..520u32).map(|i| { let t = i as f32 / 100.0; (480, if (0.6..4.4).contains(&t) { 0.05 + 0.5 * ((t * 9.0).sin() * (t * 2.3).cos()).abs() } else { 0.0006 }) }).collect();
        (self.seen, self.at, self.show) = (dir, if on { 71 } else { 6 }, true);
        (self.phase, self.wave) = if on { (Phase::Sample, None) } else { (Phase::Ready, Some((6, wave))) };
        self.shown = true;
        if !on {
            self.set.other = Some("C:/Users/user/Music/Reference".into());
            self.others = (0..424).map(|i| (i, PathBuf::from("C:/Users/user/Music/Reference/emoNormal_007.wav"))).collect();
        }
    }
}

/// 文の中の、1 まとまり（ふりがなの付く漢字か、1 文字）
struct Piece {
    base: Arc<egui::Galley>,
    ruby: Option<Arc<egui::Galley>>,
    wide: f32,
    /// 行の頭に置かない字
    tight: bool,
}

/// 幅 `wide` に入るように並べる。返すのは、行ごとのまとまり
fn wrap(list: Vec<Piece>, wide: f32) -> Vec<Vec<Piece>> {
    let mut rows: Vec<Vec<Piece>> = vec![Vec::new()];
    let mut x = 0.0;
    for p in list {
        if x + p.wide > wide && !rows.last().unwrap().is_empty() {
            // 句読点や小さい字が行の頭に来るなら、前の字も一緒に次の行へ
            let row = rows.last_mut().unwrap();
            let mut from = row.len();
            if p.tight {
                while from > 1 && { from -= 1; row[from].tight } {}
            }
            let next = if from > 0 { row.split_off(from) } else { Vec::new() };
            x = next.iter().map(|p| p.wide).sum();
            rows.push(next);
        }
        x += p.wide;
        rows.last_mut().unwrap().push(p);
    }
    rows
}

/// 文を、ふりがなとカタカナの読みを付けて、`rect` の真ん中に描く。入りきらなければ、字を小さくする
fn sentence(ui: &egui::Ui, rect: Rect, line: &Line, size: f32) {
    let pal = Pal::of(ui);
    let p = ui.painter();
    let mut size = size;
    loop {
        let (big, small) = (FontId::proportional(size), FontId::proportional((size * 0.42).max(9.0)));
        let one = |t: &str, f: &FontId, c: Color32| p.layout_no_wrap(t.into(), f.clone(), c);
        let mut list = Vec::new();
        for (t, r) in &line.text {
            if r.is_empty() {
                for c in t.chars() {
                    let base = one(c.encode_utf8(&mut [0; 4]), &big, pal.text());
                    list.push(Piece { wide: base.size().x, base, ruby: None, tight: "、。？！ー」』ぁぃぅぇぉっゃゅょァィゥェォッャュョ".contains(c) });
                }
            } else {
                let (base, ruby) = (one(t, &big, pal.text()), one(r, &small, pal.text_weak()));
                list.push(Piece { wide: base.size().x.max(ruby.size().x), base, ruby: Some(ruby), tight: false });
            }
        }
        let rows = wrap(list, rect.width());
        // 字の行の高さは、フォントの行の高さより少し詰める（上にふりがなが入る）
        let (up, tall) = (small.size * 1.15, size * 1.22);
        let read = p.layout(line.read.into(), FontId::proportional((size * 0.46).max(11.0)), pal.text_weak(), rect.width());
        let high = rows.len() as f32 * (up + tall) + size * 0.4 + read.size().y;
        if high > rect.height() && size > 13.0 {
            size *= 0.94;
            continue;
        }
        let wide = rows.iter().map(|r| r.iter().map(|p| p.wide).sum::<f32>()).fold(0.0, f32::max);
        let mut y = rect.center().y - high * 0.5;
        for row in &rows {
            let mut x = rect.center().x - wide * 0.5;
            for i in row {
                if let Some(r) = &i.ruby {
                    p.galley(pos2(x + (i.wide - r.size().x) * 0.5, y + up - r.size().y * 0.86), r.clone(), pal.text_weak());
                }
                p.galley(pos2(x + (i.wide - i.base.size().x) * 0.5, y + up + (tall - i.base.size().y) * 0.5), i.base.clone(), pal.text());
                x += i.wide;
            }
            y += up + tall;
        }
        let at = pos2(rect.center().x - read.size().x * 0.5, y + size * 0.4);
        p.galley(at, read, pal.text_weak());
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::{Mode, Set};

    /// 保存を待っている文は、まだ録り終えた数に入っていなくても、続けて録るときに飛ばす（同じ文を録り始めて、前のものを消さないように）
    #[test]
    fn a_line_being_saved_is_not_taken_again() {
        let mut c = Corpus::new(true);
        c.set.part = Part::Recitation;
        let r = Part::Recitation.range();
        let have = |i: usize| (i, Have { path: PathBuf::new(), secs: None, now: None });
        // 残りは、最後の 2 文
        c.have = (r.start..r.end - 2).map(have).collect();
        c.at = r.end - 2;
        let (_tx, rx) = std::sync::mpsc::channel();
        c.later.push((c.at, rx));
        c.next();
        assert!(c.at == r.end - 1 && !c.all);
        let (_tx, rx) = std::sync::mpsc::channel();
        c.later.push((c.at, rx));
        c.next();
        assert!(c.at == r.end - 1 && c.all && c.working());
        // 保存に失敗したものは、また残りに戻る
        c.later.remove(0);
        c.all = false;
        c.next();
        assert!(c.at == r.end - 2 && !c.all);
    }

    /// 参考音源: 文が出ると自動で流れ、録り始めると止まる。仮想オーディオデバイスで（`LEMONTEAVIDEO_AUDIO_DEVICE=CABLE` を付けて）:
    /// `cargo test -p lemonteavideo-daw a_reference_plays -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_reference_plays_by_itself() {
        use lemonteavideo_playback::{input, output};
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.contains(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(input::list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        let root = std::env::temp_dir().join(format!("lemonteavideo-other-{}", std::process::id()));
        std::fs::create_dir_all(root.join("ref")).unwrap();
        for (name, secs) in [("emoNormal_001", 0.6), ("emoNormal_003", 3.0)] {
            let mut w = lemonteavideo_media::wav_file::WavFile::create(&root.join("ref").join(format!("{name}.wav")), 48000, 1, 16, false).unwrap();
            w.write(&(0..(secs * 48000.0) as i32).flat_map(|i| (((i as f32 * 0.03).sin() * 6000.0) as i16).to_le_bytes()).collect::<Vec<u8>>()).unwrap();
            w.finish_with(&[]).unwrap();
        }
        let ctx = egui::Context::default();
        let mut gear = Gear::new(Set { device: from, output: to, mode: Mode::Shared, dir: root.clone(), only: Some(0), ..Default::default() }, true);
        let mut c = Corpus::new(true);
        (c.set.auto, c.set.other, c.others) = (true, Some(root.join("ref")), corpus::reference(&root.join("ref")));
        assert_eq!(c.others.keys().copied().collect::<std::collections::BTreeSet<_>>(), [0, 2].into());
        c.enter(&ctx, &mut gear);
        let wait = |c: &mut Corpus, gear: &mut Gear, what: &str, ok: &dyn Fn(&Corpus) -> bool| {
            let t = Instant::now();
            while !ok(c) {
                c.tick(&ctx, gear);
                assert!(c.message.is_none() && t.elapsed().as_secs() < 5, "{what}: {:?}", c.message);
                std::thread::sleep(Duration::from_millis(3));
            }
            println!("{what}: {:.2} 秒", t.elapsed().as_secs_f64());
        };
        wait(&mut c, &mut gear, "はじめの文で流れる", &|c| c.play.as_ref().is_some_and(|p| p.other && p.line == 0));
        wait(&mut c, &mut gear, "終わりまで流れて止まる", &|c| c.play.is_none());
        // 参考音源のない文では、流れない
        c.step(1);
        c.tick(&ctx, &mut gear);
        assert!(c.at == 1 && c.play.is_none());
        c.step(1);
        wait(&mut c, &mut gear, "次の文で流れる", &|c| c.play.is_some());
        // 同じボタンで止まり、もう一度で頭から
        c.toggle(&gear, true);
        assert!(c.play.is_none());
        c.toggle(&gear, true);
        assert!(c.play.as_ref().is_some_and(|p| p.line == 2 && (p.secs - 3.0).abs() < 0.01));
        // 録り始めると止まる
        c.start(&gear);
        assert!(c.play.is_none() && c.recording());
        c.drop_take(&gear, false);
        c.exit(&ctx, &mut gear);
        std::thread::sleep(Duration::from_millis(500));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// 仮想オーディオデバイス（CABLE Input → CABLE Output）に、1.2 秒の無音と 1.8 秒の音を繰り返し流しながら、文を順に録る:
    /// `cargo test -p lemonteavideo-daw reads_through_a_virtual_cable -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_through_a_virtual_cable() {
        use lemonteavideo_playback::speaker::{Sound, Speaker};
        use lemonteavideo_playback::{input, output};
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.contains(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(input::list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        let root = std::env::temp_dir().join(format!("lemonteavideo-read-{}", std::process::id()));
        let rate = lemonteavideo_playback::speaker::rate(&to).unwrap();
        let x: Vec<f32> = (0..rate as usize * 40).map(|i| { let t = i as f32 / rate as f32; if t % 3.0 >= 1.2 { (t * 440.0 * std::f32::consts::TAU).sin() * 0.3 } else { 0.0 } }).collect();
        let sound = Sound { rate, data: Arc::new([x.clone(), x]) };
        for (mode, after) in [(Mode::Auto, After::Next), (Mode::Shared, After::Go)] {
            let dir = root.join(format!("{after:?}"));
            let ctx = egui::Context::default();
            let mut gear = Gear::new(Set { device: from.clone(), mode, dir: dir.clone(), only: Some(0), ..Default::default() }, true);
            let mut c = Corpus::new(true);
            (c.set.after, c.set.part) = (after, Part::Recitation);
            c.enter(&ctx, &mut gear);
            while c.session.is_none() {
                c.tick(&ctx, &mut gear);
                assert!(c.message.is_none(), "{:?}", c.message);
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("{:?}", c.session.as_ref().unwrap().0.info);
            let s = Speaker::start(&to, sound.clone(), 0, 1.0).unwrap();
            // 流している音の、`t` 秒の所まで進める
            let mut until = |c: &mut Corpus, t: f64| {
                while s.secs().unwrap_or(0.0) < t {
                    c.tick(&ctx, &mut gear);
                    assert!(c.message.is_none(), "{:?}", c.message);
                    std::thread::sleep(Duration::from_millis(3));
                }
            };
            let press = |c: &mut Corpus, gear: &Gear| c.press(&ctx, gear);
            let g = Gear::new(Set { device: from.clone(), mode, dir: dir.clone(), only: Some(0), ..Default::default() }, true);
            assert_eq!(c.at, 100);
            until(&mut c, 0.6);
            press(&mut c, &g);
            until(&mut c, 3.6);
            press(&mut c, &g);
            assert!(matches!(c.phase, Phase::Ending(_)));
            until(&mut c, 4.1);
            assert_eq!((c.at, c.count(Part::Recitation)), (101, 1), "{:?}", c.have[&100].now);
            // すぐに録り始める設定なら、もう次を録っている
            assert_eq!(c.recording(), after == After::Go);
            if after == After::Next {
                // 音の途中から録り始める → 切れているので、進まない
                until(&mut c, 4.8);
                press(&mut c, &g);
                until(&mut c, 6.4);
                press(&mut c, &g);
                until(&mut c, 6.9);
                let h = &c.have[&101];
                assert!(c.at == 101 && h.bad() && h.now.as_ref().unwrap().1.head, "{:?}", h.now);
                // 言い直して、録り直す
                press(&mut c, &g);
                until(&mut c, 7.05);
                c.drop_take(&g, true);
                until(&mut c, 9.6);
                // 保存を待たずに、次へ
                press(&mut c, &g);
                press(&mut c, &g);
                assert!(c.recording() && c.at == 102);
                until(&mut c, 12.6);
                press(&mut c, &g);
                until(&mut c, 13.2);
                assert!(!c.working() && !c.have[&101].bad() && !c.have[&102].bad(), "{:?} {:?}", c.have[&101].now, c.have[&102].now);
                assert_eq!(std::fs::read_dir(corpus::old_dir(&g.set.dir.join("ITA_corpus"))).unwrap().count(), 1);
            } else {
                // 閉じるときは、途中のものを残さない
                c.finish(&g);
                until(&mut c, 4.8);
                assert!(!c.working() && c.count(Part::Recitation) == 1);
                assert_eq!(std::fs::read_dir(g.set.dir.join("ITA_corpus")).unwrap().count(), 1);
            }
            drop(s);
            for (i, h) in &c.have {
                let (d, k) = h.now.as_ref().unwrap();
                println!("{} {:.3} 秒 {:?} {k:?}", LINES[*i].id, d.seconds(), d.format);
                assert_eq!((d.format.channels, d.gaps, d.clips), (1, 0, 0));
                assert_eq!(h.path, g.set.dir.join("ITA_corpus").join(format!("{}.wav", LINES[*i].id)));
                let (_, x) = lemonteavideo_media::audio::decode_file(&h.path, None).unwrap();
                assert_eq!(x[0].len() as u64, d.frames);
            }
            let d = c.have[&100].now.as_ref().unwrap().0.seconds();
            assert!((3.3..3.6).contains(&d), "{d}");
            c.exit(&ctx, &mut gear);
            assert!(!c.open());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

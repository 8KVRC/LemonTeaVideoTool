//! 曲のトラックへの録音。曲を流しながら録って、録り始めた所にぴったり置く。
//!
//! - 録っている間だけ、出力を「鳴った時刻の分かる形」に替える（`Player::open_timed`）。録った音の頭は、曲の決めた所が鳴った瞬間（`SongClock`）
//! - 同じ所をもう一度録ると、前の歌はテイクとして残る（`lemonteavideo_song::takes`）。くり返しながら録ると、1 回ずつがテイクになる
//! - 録る所より前から曲を流すか、カウントだけを鳴らしてから始める
//! - マイクは、トラックの見出しで、トラックごとに選べる（曲と一緒に残る）。選んでいなければ、録音の設定で選んだもの

use crate::gear::{self, Gear, RED, Set, behind};
use crate::player::Roll;
use crate::recorder::{self, Done, Recorder};
use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, FontId, Id, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_media::awake::Awake;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::edit::split;
use lemonteavideo_song::model::TrackKind;
use lemonteavideo_song::takes::{self, Recorded};
use lemonteavideo_playback::input::{self, Want};
use lemonteavideo_playback::output::DeviceInfo;
use lemonteavideo_song::{Media, Mic, Op, Song, TICKS, Tick, TimeMap, Track};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

const KEY: &str = "song_record";
/// これより小さいずれは、直さない（秒）
const SMALL: f64 = 0.003;

/// 録り始める前
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lead {
    /// 何小節前から
    pub bars: u8,
    /// 曲も流す（流さなければ、カウントだけ）
    pub song: bool,
}

/// 録音の、画面に出すもの
#[derive(Default)]
pub struct RecView {
    /// 録音する先のトラック
    pub target: Option<String>,
    /// ● で、MIDI キーボードで弾いて録る先（弾いて録れるときだけ。このときは `target` より、こちら）
    pub hand: Option<String>,
    pub live: Option<Live>,
    /// つながっているマイク（調べ終わるまで None）
    pub mics: Option<Mics>,
    /// マイクを選ぶ小さな窓を開いているトラックと、その行の場所
    pub pick: Option<(String, Rect)>,
}

/// つながっているマイクと、録音の設定で選んだもの。トラックの見出しに、名前を出すのに使う
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mics {
    pub list: Vec<DeviceInfo>,
    /// OS の既定のデバイスの名前（マイクがなければ空）
    pub usual: String,
    /// 録音の設定で選んだ機器（ID が空なら既定）
    pub set: Mic,
}

impl Mics {
    /// そのトラックに録るときのマイクの名前と、つながっているか
    fn name(&self, mic: Option<&Mic>) -> (String, bool) {
        match mic.unwrap_or(&self.set) {
            m if !m.id.is_empty() => gear::find(&self.list, m).map_or_else(|| (gear::lost(&m.name), false), |d| (d.name.clone(), true)),
            _ if self.usual.is_empty() => (tr!("マイクがありません").into(), false),
            _ => (self.usual.clone(), true),
        }
    }
}

/// 録っている所
pub struct Live {
    pub track: String,
    pub from: Tick,
    /// ここから先の、このトラックの前の歌は鳴らさない
    pub mask: bool,
    /// 音ではなく、弾いた音符を録っている（`midi_rec`）
    pub notes: bool,
    /// くり返しながら録っているときの、範囲
    pub cycle: Option<(Tick, Tick)>,
    /// 録り始めるまでの拍（カウントの間だけ）
    pub count: Option<u32>,
    /// くり返しの何回目か（0 から）
    pub pass: u32,
    /// これまでの大きさ（時刻, 0〜1）
    pub wave: Vec<(f64, f32)>,
}

struct Job {
    track: String,
    /// このために作ったトラック（録れなかったら消す）
    made: bool,
    at: Tick,
    /// 録り始める所（曲のサンプル）
    sample: f64,
    /// くり返しの 1 回分（秒）
    cycle: Option<f64>,
    breaks: u64,
    roll: Roll,
    /// 録り始める所に着く前に止めた（カウントの間のマイクの音は、曲に置かない）
    early: bool,
}

enum State {
    Idle,
    Opening(Receiver<Result<Recorder, String>>, Job),
    On(Box<Recorder>, Job, #[allow(dead_code)] Awake),
    Stopping(Receiver<Vec<(Done, Result<Media, String>)>>, Job, u64),
}

pub struct SongRec {
    pub gear: Gear,
    pub lead: Lead,
    /// 設定の窓
    pub open: bool,
    /// 1 度は設定の窓を見た
    ready: bool,
    /// マイクを選ぶ小さな窓を開いている
    picking: bool,
    /// マイクの一覧を、1 度は調べ始めた
    asked: bool,
    state: State,
}

impl SongRec {
    pub fn new(test: bool) -> SongRec {
        let v = if test { Default::default() } else { read_setting(KEY).unwrap_or_default() };
        let mut gear = Gear::new(if test { Set::default() } else { Set::load() }, test);
        if test {
            gear.set.dir = PathBuf::from(r"C:\Users\user\Music\LemonTea Video Tool");
            gear.sample();
        }
        SongRec { gear, lead: Lead { bars: v["bars"].as_u64().map_or(1, |b| b.min(8) as u8), song: v["song"].as_bool().unwrap_or(true) }, open: false, ready: v["ready"].as_bool().unwrap_or(false), picking: false, asked: false, state: State::Idle }
    }

    fn save(&self) {
        if !self.gear.test {
            write_setting(KEY, serde_json::json!({"bars": self.lead.bars, "song": self.lead.song, "ready": self.ready}));
        }
    }

    pub fn busy(&self) -> bool {
        !matches!(self.state, State::Idle)
    }

    pub fn recording(&self) -> bool {
        matches!(self.state, State::On(..) | State::Opening(..))
    }

    /// ● を押した
    pub fn press(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if self.recording() {
            self.stop(ctx, cx);
        } else if !self.busy() {
            if self.ready { self.start(ctx, cx) } else { self.show_window(ctx, cx) }
        }
    }

    pub fn show_window(&mut self, ctx: &egui::Context, cx: &Cx) {
        self.open = true;
        self.gear.output = Some(cx.player.device());
        self.gear.use_mic(goal(cx).as_ref().and_then(|t| t.mic.as_ref()));
        if !self.gear.test {
            self.gear.refresh(ctx);
        }
    }

    /// 録音したファイルの置き場所: 曲のファイルの隣か、まだ保存していなければ録音のフォルダ
    fn dir(&self, cx: &Cx) -> PathBuf {
        match cx.doc.path.as_ref().and_then(|p| Some((p.parent()?, p.file_stem()?))) {
            Some((d, n)) => d.join(tf!("{} の録音", n.to_string_lossy())),
            None => self.gear.set.dir.clone(),
        }
    }

    pub fn start(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if self.busy() || self.gear.test || self.gear.measure.is_some() {
            return;
        }
        (self.open, self.ready) = (false, true);
        self.save();
        self.begin(ctx, cx);
        // 始められなかったら、音の大きさを見ていたマイクも離す（選び直す窓を開いたときは、そのまま）
        if !self.busy() && !self.open {
            self.gear.close();
        }
    }

    fn begin(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if cx.player.playing() {
            cx.play(false);
        }
        self.gear.output = Some(cx.player.device());
        self.gear.names();
        let song = cx.doc.song().clone();
        let map = cx.doc.map();
        // 選んだマイクがないときに、黙ってほかのマイクで録らない
        let to = goal(cx);
        self.gear.use_mic(to.as_ref().and_then(|t| t.mic.as_ref()));
        if let Some((t, m)) = to.as_ref().and_then(|t| Some((t, t.mic.as_ref()?))).filter(|_| !self.gear.there()) {
            return cx.complain(tf!("「{}」に使うマイク「{}」が、つながっていません。トラックの見出しで、ほかのマイクを選んでください", crate::doc::track_name(t), m.name));
        }
        // 録音の設定で選んだものなら、選び直せるように、その窓を開く
        if let Some(t) = self.gear.missing() {
            self.show_window(ctx, cx);
            return cx.complain(t);
        }
        // くり返しがオンなら、その範囲を、くり返しながら録る
        let cycle = cx.view.cycle.filter(|c| cx.view.cycle_on && c.1 > c.0);
        let at = cycle.map_or(cx.view.cursor.round().max(0.0) as Tick, |c| c.0);
        let made = to.is_none();
        let track = match to {
            Some(t) => t.id.clone(),
            None => {
                let name = cx.doc.fresh_name(tr!("録音"));
                let Some(t) = cx.doc.add_track(Track { name, kind: TrackKind::Audio, ..Default::default() }) else { return };
                t
            }
        };
        cx.view.rec.target = Some(track.clone());
        let rate = song.settings.sample_rate as f64;
        let sample = map.secs(at as f64) * rate;
        let roll = roll(&map, song.tempo.first().map_or(120.0, |t| t.bpm), rate, at, self.lead);
        let mut job = Job { track, made, at, sample, cycle: cycle.map(|(a, b)| map.secs(b as f64) - map.secs(a as f64)), breaks: 0, roll, early: false };
        match cx.player.open_timed() {
            Ok(None) => {}
            // 既定の機器で流すので、機器の遅れも、その機器で測ったものを使う
            Ok(Some(w)) => {
                self.gear.output = Some(String::new());
                cx.complain(w);
            }
            Err(e) => {
                self.undo(cx, &job);
                return cx.complain(tf!("録音のための出力を開けません: {e}"));
            }
        }
        let Some(clock) = cx.player.clock(sample.round() as i64) else { return };
        job.breaks = cx.player.breaks();
        let wait = (sample - job.roll.from as f64) / rate + 15.0;
        let (want, quiet, delay) = (self.gear.want(), self.gear.quiet(), self.gear.delay().unwrap_or(0.0) / 1000.0);
        let (device, only, kind) = (self.gear.device().to_string(), self.gear.only(), self.gear.kind());
        // 手動で選んだ形式を、今のマイクで使えるか、まだ調べていない
        let check = self.gear.support.is_none();
        let path = recorder::new_path(&self.dir(cx), &lemonteavideo_media::folders::stamp(), kind);
        cx.view.rec.live = Some(Live { track: job.track.clone(), from: at, mask: true, notes: false, cycle, count: None, pass: 0, wave: Vec::new() });
        cx.resend();
        self.state = State::Opening(
            behind(ctx, move || {
                quiet();
                // ほかのマイクで選んだ形式が使えなければ、自動で
                let want = match want {
                    Want::Exact(f) if check && input::support(&device).is_ok_and(|s| !s.list.contains(&f)) => Want::Auto,
                    w => w,
                };
                Recorder::start_song(&device, want, only, kind, &path, Box::new(clock), delay, wait)
            }),
            job,
        );
    }

    pub fn stop(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::On(r, mut job, _) => {
                job.early = cx.view.rec.live.as_ref().is_none_or(|l| l.wave.is_empty()) && cx.player.position().is_none_or(|p| p < job.sample);
                let breaks = cx.player.breaks() - job.breaks;
                cx.play(false);
                self.state = State::Stopping(behind(ctx, move || r.stop().into_iter().map(|d| (crate::files::media(&d.path), d)).map(|(m, d)| (d, m)).collect()), job, breaks);
            }
            // まだ始まっていないうちに止めた: 開き終わるのを待って、捨てる
            State::Opening(rx, job) => {
                std::thread::spawn(move || {
                    if let Ok(Ok(r)) = rx.recv() {
                        r.stop().iter().for_each(|d| _ = std::fs::remove_file(&d.path));
                    }
                });
                self.finish(cx);
                self.undo(cx, &job);
            }
            s => self.state = s,
        }
    }

    /// いつもの再生に戻す
    fn finish(&mut self, cx: &mut Cx) {
        cx.player.play(false, None);
        cx.player.close_timed();
        cx.view.rec.live = None;
        cx.resend();
    }

    /// 録れなかったので、作ったトラックを消す
    fn undo(&mut self, cx: &mut Cx, job: &Job) {
        if job.made && cx.doc.song().track(&job.track).is_some_and(|t| t.clips.is_empty()) {
            cx.doc.apply(Op::RemoveTracks { ids: vec![job.track.clone()] });
        }
        cx.view.cursor = job.at as f64;
    }

    /// 毎フレーム
    pub fn tick(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        let peaks = if let State::On(r, ..) = &self.state { Some(r.meter.take()) } else { None };
        let top = peaks.as_ref().map(|p| p.iter().fold(0f32, |m, v| m.max(*v)));
        // 見出しに出す、マイクの名前
        if !self.asked && !self.gear.test && cx.doc.song().tracks.iter().any(|t| t.kind == TrackKind::Audio) {
            self.asked = true;
            self.gear.search(ctx);
        }
        // 小さな窓を開いている間に、つながっていると分かったら、音の大きさも見る
        if self.gear.poll() && self.picking && self.gear.there() && self.gear.idle() {
            self.gear.look(ctx);
        }
        let g = &self.gear;
        if g.known && cx.view.rec.mics.as_ref().is_none_or(|m| (&m.list, &m.usual, &m.set.id, &m.set.name) != (&g.devices, &g.default_name, &g.set.device, &g.set.name)) {
            cx.view.rec.mics = Some(Mics { list: g.devices.clone(), usual: g.default_name.clone(), set: Mic { id: g.set.device.clone(), name: g.set.name.clone(), only: None } });
        }
        if self.open || self.picking || self.busy() {
            self.gear.tick(ctx, peaks);
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
        if let Some(e) = self.gear.error.take() {
            cx.complain(e);
        }
        match &self.state {
            State::Opening(rx, _) => {
                let Ok(r) = rx.try_recv() else { return };
                let State::Opening(_, job) = std::mem::replace(&mut self.state, State::Idle) else { return };
                match r {
                    Ok(r) => {
                        cx.player.roll(job.roll.clone());
                        self.state = State::On(Box::new(r), job, Awake::new());
                    }
                    Err(e) => {
                        self.finish(cx);
                        self.undo(cx, &job);
                        cx.complain(tf!("録音を始められません: {e}"));
                    }
                }
            }
            State::On(r, job, _) => {
                // 止めた（スペースなど）・機器が使えなくなった
                if !cx.player.playing() || r.over() || cx.player.timed_lost() {
                    return self.stop(ctx, cx);
                }
                let (rate, pos) = (cx.doc.song().settings.sample_rate as f64, cx.player.position().unwrap_or(f64::MIN));
                let map = cx.doc.map();
                let now = map.tick(pos.max(0.0) / rate);
                let Some(l) = &mut cx.view.rec.live else { return };
                if pos < job.sample {
                    let left = (job.sample - pos.max(job.roll.from as f64 - rate)) / rate;
                    // くり返しの 2 回目からは、頭に戻った直後
                    l.count = count(&map, job.at, left).filter(|_| l.wave.is_empty() && pos > f64::MIN);
                } else {
                    l.count = None;
                    if l.wave.last().is_some_and(|w| w.0 > now + TICKS as f64 / 8.0) {
                        (l.pass, l.wave) = (l.pass + 1, Vec::new());
                    }
                    l.wave.push((now, top.unwrap_or(0.0)));
                }
            }
            State::Stopping(rx, ..) => {
                let Ok(list) = rx.try_recv() else { return };
                let State::Stopping(_, job, breaks) = std::mem::replace(&mut self.state, State::Idle) else { return };
                self.finish(cx);
                self.place(cx, &job, list, breaks);
            }
            State::Idle => {}
        }
    }

    /// 録ったものを、曲に置く
    fn place(&mut self, cx: &mut Cx, job: &Job, list: Vec<(Done, Result<Media, String>)>, breaks: u64) {
        cx.view.cursor = job.at as f64;
        let map = cx.doc.map();
        let mut start = map.secs(job.at as f64);
        let (mut bad, mut last) = (list.iter().find_map(|d| d.0.error.clone()), None);
        let mut tail = Vec::new();
        for (d, media) in list {
            if d.narrow {
                self.gear.narrow();
            }
            // 録り始める所まで行かなかった（何も入っていないファイルは残さない）
            if d.frames == 0 || job.early {
                let _ = std::fs::remove_file(&d.path);
                continue;
            }
            let fit = d.fit.unwrap_or_default();
            let secs = d.seconds();
            let speed = if fit.lost || fit.drift.abs() < SMALL || secs < 1.0 { 1.0 } else { secs / (secs - fit.drift) };
            match media.and_then(|m| add(cx, m, job, map.tick(start).round() as Tick, secs / speed, speed)) {
                Ok((c, n)) => last = Some((c, n)),
                Err(e) => bad = Some(tf!("録音したファイルを、曲に置けません: {} ({})", d.path.display(), e)),
            }
            start += secs / speed;
            if fit.lost {
                tail.push(tr!("流す先が鳴らした時刻を答えないため、位置をそろえられませんでした").to_string());
            }
            if d.gaps > 0 {
                tail.push(tf!("音が {} 回抜けました", d.gaps));
            }
            if d.clips > 0 {
                tail.push(tf!("{} サンプルが振り切れています。入力の音量を下げてください", d.clips));
            }
        }
        if breaks > 0 {
            tail.push(tf!("流している曲が {} 回途切れました。そのあとの歌は、位置がずれているかもしれません", breaks));
        }
        let Some((id, takes)) = last else {
            self.undo(cx, job);
            return match bad {
                Some(e) => cx.complain(e),
                None => cx.say(tr!("録り始める前に止めたので、何も録っていません")),
            };
        };
        cx.doc.show_clip(&id);
        let text = if takes > 1 { tf!("録音しました (テイク {})。前のテイクも残っています", takes) } else { tr!("録音しました").to_string() };
        let warn = bad.is_some() || !tail.is_empty();
        let text = std::iter::once(text).chain(tail).chain(bad).collect::<Vec<_>>().join(" / ");
        if warn { cx.complain(text) } else { cx.say(text) }
    }

    /// 上の行の、録音のボタン。`midi` は、選んでいるトラックに弾いて録れるときの名前、`playing` は、弾いて録っている間
    pub fn button(&mut self, ui: &mut egui::Ui, midi: Option<&str>, playing: bool) -> egui::Response {
        let on = self.recording() || playing;
        let tip = match midi {
            _ if on => tr!("録音を止める (R)").to_string(),
            Some(t) => tf!("録音 (R): MIDI キーボードで弾いたものを、「{t}」の音符にします。くり返しがオンなら、その範囲で何度でも重ねられます。右クリックで、始める前の数え方と、マイクでの録音"),
            None => tr!("録音 (R): 再生位置から、曲を流しながら録ります。くり返しがオンなら、その範囲をくり返しながら録ります。右クリックで設定").to_string(),
        };
        let r = ui.add_enabled_ui(!matches!(self.state, State::Stopping(..)), |ui| icons::button(ui, if on { Icon::Stop } else { Icon::Record }, false, &tip)).inner;
        // 赤い丸（録っている間は、赤い地に白の四角）
        if on {
            ui.painter().rect_filled(r.rect, 4.0, RED);
        }
        icons::paint_at(ui.painter(), r.rect.center(), 16.0, if on { Icon::Stop } else { Icon::Record }, if on { Color32::WHITE } else { RED });
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if on { tr!("録音を止める (R)") } else { tr!("録音") }));
        r
    }

    /// 弾いて録るときの、始める前の数え方（録音の設定の「始める前」と同じもの）
    pub fn lead_menu(&mut self, ui: &mut egui::Ui) {
        let old = self.lead;
        ui.label(RichText::new(tr!("始める前")).strong());
        self.lead_row(ui);
        if old != self.lead {
            self.save();
        }
    }

    fn lead_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for (n, t) in [(0u8, tr!("すぐに録る")), (1, tr!("1 小節")), (2, tr!("2 小節")), (4, tr!("4 小節"))] {
                ui.radio_value(&mut self.lead.bars, n, t);
            }
            ui.add_enabled(self.lead.bars > 0, egui::Checkbox::new(&mut self.lead.song, tr!("曲も流す")));
        });
    }

    /// 録音の設定の窓
    pub fn window(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        // 測る間は、曲の出力を閉じておく（排他モードで開いていると、同じ機器を使えない）
        let going = self.gear.measure.as_ref().is_some_and(|m| m.job.is_some());
        if !going && cx.player.closed() {
            cx.player.open();
        }
        if self.gear.measure.is_some() {
            let volume = cx.player.volume();
            self.gear.measuring(ctx, volume, &mut || cx.player.close());
            return;
        }
        if !self.open {
            return;
        }
        let (mut open, mut go) = (true, false);
        // 録る先のトラックがマイクを選んでいれば、入力と「録る音」は、そのトラックのもの
        let to = goal(cx);
        if self.gear.use_mic(to.as_ref().and_then(|t| t.mic.as_ref())) && !self.gear.test {
            self.gear.look(ctx);
        }
        let own = to.clone().filter(|t| t.mic.is_some());
        let mut set = self.gear.set.clone();
        (set.device, set.only) = (self.gear.device().to_string(), self.gear.only());
        let shown = (set.device.clone(), set.only);
        let (dir, saved) = (self.dir(cx), cx.doc.path.is_some());
        let mut changed = gear::Changed::default();
        egui::Window::new(tr!("録音")).id(egui::Id::unique("song-rec")).open(&mut open).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(620.0);
            let lead = self.lead;
            egui::Grid::new("song-rec").num_columns(2).spacing(vec2(14.0, 8.0)).show(ui, |ui| {
                changed = self.gear.rows(ui, &mut set);
                ui.label(tr!("始める前"));
                ui.vertical(|ui| {
                    self.lead_row(ui);
                    let t = if self.lead.bars == 0 { tr!("押すとすぐに、再生位置から録り始めます") } else if self.lead.song { tr!("その分だけ手前から曲を流して、カウントを鳴らします (曲の頭では、カウントだけ)。録るのは、再生位置からです") } else { tr!("カウントだけを鳴らしてから、再生位置で曲と録音を始めます") };
                    ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
                });
                ui.end_row();
                ui.label(tr!("保存先"));
                ui.horizontal_wrapped(|ui| {
                    if !saved
                        && ui.button(tr!("変更...")).clicked()
                        && let Some(d) = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("保存先のフォルダを選ぶ"))).pick_folder()
                    {
                        set.dir = d;
                    }
                    ui.add(egui::Label::new(dir.to_string_lossy()).wrap());
                });
                ui.end_row();
                ui.label("");
                ui.vertical(|ui| {
                    self.gear.delay_row(ui);
                    set.delays = self.gear.set.delays.clone();
                    let t = tr!("歌と曲がぴったりそろうように、機器の組み合わせごとに、1 回測っておくのがおすすめです。録音の間は、曲がマイクに入らないように、ヘッドホンで聞いてください");
                    ui.add(egui::Label::new(RichText::new(t).small().weak()).wrap());
                });
                ui.end_row();
            });
            if lead != self.lead {
                self.save();
            }
            ui.add_space(6.0);
            self.gear.meters(ui);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                go = ui.add_enabled(cx.view.rec.live.is_none(), primary_button(ui, tr!("録音を始める"))).clicked();
                let t = match &to {
                    Some(t) => tf!("「{}」に録ります", t.name),
                    None => tr!("新しいトラックに録ります").to_string(),
                };
                ui.label(RichText::new(t).weak());
            });
        });
        if let Some(t) = &own {
            // マイクを替えたら、チャンネルは選び直す
            if (&set.device, set.only) != (&shown.0, shown.1) {
                let only = set.only.filter(|_| set.device == shown.0);
                self.choose(cx, &t.id, &set.device, only);
            }
            (set.device, set.only) = (self.gear.set.device.clone(), self.gear.set.only);
        }
        if format!("{set:?}") != format!("{:?}", self.gear.set) {
            self.gear.keep(set);
        }
        if changed.again {
            self.gear.reload(ctx);
        } else if changed.device {
            self.gear.look(ctx);
        }
        if go {
            self.start(ctx, cx);
        } else if !open {
            self.open = false;
            self.gear.close();
        }
    }

    /// トラックに録るときのマイクを決める（空の `id` は、OS の既定）
    fn choose(&mut self, cx: &mut Cx, track: &str, id: &str, only: Option<u16>) {
        // つながっていないマイクのチャンネルだけを替えるときは、前の名前のまま
        let old = cx.doc.song().track(track).and_then(|t| t.mic.as_ref()).map(|m| m.name.clone());
        let name = self.gear.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()).or(old.filter(|_| !id.is_empty())).unwrap_or_default();
        let mic = Mic { id: id.into(), name, only };
        self.gear.use_mic(Some(&mic));
        cx.doc.apply(Op::SetMic { track: track.into(), mic: Some(mic) });
    }

    /// トラックの見出しから開く、マイクを選ぶ小さな窓。選んだマイクの音の大きさを見て、確かめられる
    pub fn pick(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        let now = cx.view.rec.pick.clone().filter(|_| !self.open && !self.busy());
        let Some((track, at)) = now.and_then(|(t, at)| Some((cx.doc.song().track(&t)?.clone(), at))) else {
            cx.view.rec.pick = None;
            if std::mem::take(&mut self.picking) && !self.open && !self.busy() {
                self.gear.close();
            }
            return;
        };
        let first = !std::mem::replace(&mut self.picking, true);
        if first && !self.gear.test {
            self.gear.search(ctx);
        }
        if (self.gear.use_mic(track.mic.as_ref()) || first) && !self.gear.test {
            self.gear.look(ctx);
        }
        let (device, only) = (self.gear.device().to_string(), self.gear.only());
        let (mut open, mut to, mut more) = (true, None, false);
        egui::Popup::new(Id::unique("track-mic-menu"), ctx.clone(), at, egui::LayerId::background()).kind(egui::PopupKind::Menu).open_bool(&mut open).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(390.0);
            ui.add(egui::Label::new(RichText::new(tf!("「{}」に録るマイク", crate::doc::track_name(&track))).strong()).wrap());
            // マイクを替えたら、チャンネルは選び直す
            let same = |id: &str| (id.to_string(), only.filter(|_| device == id));
            if ui.radio(device.is_empty(), tf!("既定のデバイス ({})", self.gear.default_name)).clicked() {
                to = Some(same(""));
            }
            for d in &self.gear.devices {
                if ui.radio(device == d.id, &d.name).clicked() {
                    to = Some(same(&d.id));
                }
            }
            if self.gear.known && !self.gear.there() {
                let _ = ui.radio(true, RichText::new(self.gear.lost_name()).color(Pal::of(ui).warn()));
            }
            // 1 台で何本もつなげる機器なら、どの差し込み口か
            let n = self.gear.planned().map_or(0, |f| f.channels);
            if n > 1 {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr!("録る音"));
                    for c in std::iter::once(None).chain((0..n).map(Some)) {
                        let t = c.map_or_else(|| tr!("すべて").to_string(), |c| tf!("{} チャンネル目だけ", c + 1));
                        if ui.selectable_label(only.filter(|c| *c < n) == c, t).clicked() {
                            to = Some((device.clone(), c));
                        }
                    }
                });
            }
            ui.add_space(6.0);
            self.gear.meters(ui);
            ui.add(egui::Label::new(RichText::new(tr!("声を出してみて、このメーターが動けば、選んだマイクに音が入っています")).small().weak()).wrap());
            ui.separator();
            more = ui.button(tr!("録音の設定...")).on_hover_text(tr!("形式・ファイルの種類・機器の遅れなど。すべてのトラックで共通です")).clicked();
        });
        if let Some((id, only)) = to.filter(|t| *t != (device.clone(), only) || track.mic.is_none()) {
            self.choose(cx, &track.id, &id, only);
            // マイクを選んだトラックに、録るつもり
            arm(cx, &track.id);
            if id != device && !self.gear.test {
                self.gear.look(ctx);
            }
        }
        if more {
            arm(cx, &track.id);
            (cx.view.rec.pick, self.picking) = (None, false);
            self.show_window(ctx, cx);
        } else if !open {
            cx.view.rec.pick = None;
        }
    }

    /// 自己テスト: 録っている途中の見本
    pub fn sample(cx: &mut Cx) {
        let Some(t) = cx.doc.song().tracks.iter().find(|t| t.kind == TrackKind::Audio).map(|t| t.id.clone()) else { return };
        let wave = (0..240).map(|i| (TICKS as f64 * (4.0 + i as f64 / 20.0), (0.3 + 0.5 * (i as f32 * 0.21).sin().abs()) * (0.4 + 0.6 * (i as f32 * 0.043).cos().abs()))).collect();
        cx.view.rec.target = Some(t.clone());
        cx.view.rec.live = Some(Live { track: t, from: TICKS * 4, mask: false, notes: false, cycle: None, count: None, pass: 1, wave });
    }
}

/// 録ったものだというメタデータ（素材の `extra`）
const MARK: &str = "recorded";

/// 録った歌のあるトラックか
fn sung(song: &Song, t: &Track) -> bool {
    let list: std::collections::HashSet<&str> = song.media.iter().filter(|m| m.extra.contains_key(MARK)).map(|m| m.id.as_str()).collect();
    !list.is_empty() && t.clips.iter().filter_map(|c| c.as_audio()).any(|a| list.contains(a.media.as_str()))
}

/// 今、録る先のトラック（None なら、新しく作る）
fn goal(cx: &Cx) -> Option<Arc<Track>> {
    let song = cx.doc.song();
    place_for(song, cx.view.rec.target.as_deref(), cx.doc.track.as_deref()).and_then(|t| song.track(&t).cloned())
}

/// 見出しに、マイクの行を出すトラックか: 空のトラック・録音する先・録った歌のあるトラックと、マイクを選んだもの（取り込んだ伴奏などには出さない）
pub fn has_mic(cx: &Cx, song: &Song, t: &Track) -> bool {
    t.kind == TrackKind::Audio && (t.clips.is_empty() || t.mic.is_some() || cx.view.rec.target.as_deref() == Some(&t.id) || sung(song, t))
}

/// 録音する先のトラック: 選んだもの（見出しの ●）。なければ、選んでいる空のトラックか、前に録った歌のあるトラック。
/// 伴奏などのトラックには、勝手に録らない（None なら、新しく作る）
fn place_for(song: &Song, target: Option<&str>, picked: Option<&str>) -> Option<String> {
    let audio = |id: &str| song.track(id).filter(|t| t.kind == TrackKind::Audio);
    if let Some(t) = target.and_then(audio).or_else(|| picked.and_then(audio).filter(|t| t.clips.is_empty() || sung(song, t))) {
        return Some(t.id.clone());
    }
    // 何も選んでいなければ、1 つだけある、録った歌のトラック
    let mut v = song.tracks.iter().filter(|t| t.kind == TrackKind::Audio && sung(song, t));
    v.next().filter(|_| picked.is_none() && v.next().is_none()).map(|t| t.id.clone())
}

/// 置いて、クリップの ID とテイクの数を返す
fn add(cx: &mut Cx, mut media: Media, job: &Job, at: Tick, secs: f64, speed: f64) -> Result<(String, usize), String> {
    media.extra.insert(MARK.into(), true.into());
    let song = cx.doc.song().clone();
    // 1 回の取り消しで、録音する前に戻るように、まとめて実行する（ID は、試しに実行して知る）
    let mut e = lemonteavideo_song::Editor::new(song.as_ref().clone());
    let mut ops = vec![Op::AddMedia { media }];
    let id = e.apply_all(ops.clone())?.created.pop().unwrap_or_default();
    let long = job.cycle.map_or(secs, |c| secs.min(c));
    let track = if takes::free(e.song(), &job.track, at, long) {
        job.track.clone()
    } else {
        // 逆からのクリップなど、テイクにまとめられないものがある: 隣に作る
        let old = song.track(&job.track);
        let op = Op::AddTrack { track: Track { name: cx.doc.fresh_name(old.map_or(tr!("録音"), |t| &t.name)), kind: TrackKind::Audio, ..Default::default() }, index: song.track_index(&job.track).map(|i| i + 1) };
        ops.push(op.clone());
        e.apply(op)?.created.first().cloned().unwrap_or_default()
    };
    ops.extend(takes::put(e.song(), &Recorded { media: id, track, at, from: 0.0, secs, cycle: job.cycle, speed })?);
    let made = cx.doc.apply_all(ops).ok_or_else(|| cx.doc.error.take().unwrap_or_default())?;
    let clip = made.created.last().cloned().unwrap_or_default();
    let n = cx.doc.song().clip(&clip).and_then(|c| c.as_audio()).map_or(1, |a| a.takes.len().max(1));
    Ok((clip, n))
}

/// 録っている間に鳴らす曲: 録る所から先の、先のトラックの前の歌を静かにする
pub fn without_old(song: &Song, l: &Live) -> Song {
    let mut s = song.clone();
    let map = song.map();
    if let Some(t) = s.tracks.iter_mut().find(|t| t.id == l.track) {
        let t = Arc::make_mut(t);
        t.clips.retain(|c| c.at < l.from);
        for c in &mut t.clips {
            if let Some((a, _)) = split(c, l.from, &map) {
                *c = Arc::new(a);
            }
        }
    }
    s
}

/// `from`〜`to` の拍（時刻, 小節の頭か）。曲の頭より前は、頭の拍子で数える
fn beats(map: &TimeMap, from: Tick, to: Tick) -> Vec<(Tick, bool)> {
    let m = map.meter(0);
    let mut v = Vec::new();
    let mut t = from + (-from).rem_euclid(m.beat_len());
    while from < 0 && t < to.min(0) {
        v.push((t, t.rem_euclid(m.bar_len()) == 0));
        t += m.beat_len();
    }
    t = from.max(0);
    while t < to {
        let (a, b) = map.bar_of(t);
        let beat = map.meter(a).beat_len();
        let next = a + (t - a + beat - 1).div_euclid(beat) * beat;
        if next < b.min(to) {
            v.push((next, next == a));
            t = next + 1;
        } else {
            t = b;
        }
    }
    v
}

/// 録り始める所 `at` まであと `left` 秒のときの、残りの拍（着いていれば None）
pub fn count(map: &TimeMap, at: Tick, left: f64) -> Option<u32> {
    let beat = map.secs((at + map.meter(at).beat_len()) as f64) - map.secs(at as f64);
    (left > 0.0).then(|| (left / beat.max(0.05) - 0.02).ceil().max(1.0) as u32)
}

/// 流し方を決める
pub fn roll(map: &TimeMap, bpm: f64, rate: f64, at: Tick, lead: Lead) -> Roll {
    let from = at - map.meter(at).bar_len() * lead.bars as Tick;
    // 頭より前は、頭のテンポで
    let sample = |t: Tick| ((if t >= 0 { map.secs(t as f64) } else { t as f64 / TICKS as f64 * 60.0 / bpm.max(1.0) }) * rate).round() as i64;
    Roll { from: sample(from), at: sample(at), song: lead.song, clicks: beats(map, from, at).into_iter().map(|(t, head)| (sample(t), head)).collect() }
}

/// 録っている所と、カウントを、トラックの並びに描く。`x` は時刻 → 画面の横の位置、`row` は先のトラックの段（上端と高さ）
pub fn paint(ui: &egui::Ui, l: &Live, now: f64, body: Rect, row: Option<(f32, f32)>, x: impl Fn(f64) -> f32) {
    let p = ui.painter_at(body);
    if let (Some((y, h)), None) = (row, l.count) {
        let to = l.wave.last().map_or(now, |w| w.0.max(now));
        let r = Rect::from_min_max(pos2(x(l.from as f64), y + 1.0), pos2(x(to).max(x(l.from as f64) + 2.0), y + h - 2.0));
        // 下にある前の歌は、録っている所だけ隠す（音符は、重ねていくので見えるまま）
        if l.notes {
            p.rect_filled(r, 4.0, RED.gamma_multiply(0.16));
            p.rect_stroke(r, 4.0, Stroke::new(1.5, RED), egui::StrokeKind::Inside);
        } else {
            p.rect_filled(r, 4.0, crate::parts::mix(Pal::of(ui).gray(26), RED, 0.34));
        }
        let mid = r.center().y + 6.0;
        let long = (r.height() * 0.5 - 8.0).max(2.0);
        for w in l.wave.windows(2) {
            let (a, b) = (x(w[0].0), x(w[1].0));
            if b < body.left() || a > body.right() {
                continue;
            }
            let k = (w[1].1.min(1.0) * long).max(0.5);
            p.rect_filled(Rect::from_min_max(pos2(a, mid - k), pos2(b.max(a + 1.0), mid + k)), 0.0, RED);
        }
        let t = if l.pass > 0 { tf!("録音中 ({} 回目)", l.pass + 1) } else { tr!("録音中").to_string() };
        crate::parts::text_in(&p, Rect::from_min_max(pos2(r.left().max(body.left()) + 5.0, r.top()), pos2(r.right() - 3.0, r.top() + 14.0)), &t, 10.5, Color32::WHITE);
    }
    if let Some(n) = l.count {
        let c = Rect::from_center_size(body.center(), vec2(150.0, 130.0));
        p.rect_filled(c, 14.0, Color32::from_black_alpha(190));
        p.text(c.center() - vec2(0.0, 8.0), Align2::CENTER_CENTER, n.to_string(), FontId::proportional(76.0), Color32::WHITE);
        p.text(c.center_bottom() - vec2(0.0, 10.0), Align2::CENTER_BOTTOM, tr!("録音まで"), FontId::proportional(13.0), Color32::from_gray(200));
        p.rect_stroke(c, 14.0, Stroke::new(2.0, RED), egui::StrokeKind::Inside);
    }
}

/// トラックの見出しの、録音する先のしるし
pub fn target(ui: &mut egui::Ui, cx: &mut Cx, t: &Track) {
    let hand = cx.view.rec.hand.as_deref() == Some(&t.id);
    if t.kind != TrackKind::Audio && !hand {
        return;
    }
    // 赤い ● は、今 ● を押すと録る先（1 つだけ）
    let on = hand || cx.view.rec.hand.is_none() && cx.view.rec.target.as_deref() == Some(&t.id);
    let (rect, r) = ui.allocate_exact_size(vec2(20.0, 18.0), egui::Sense::click());
    crate::parts::paint_toggle(ui, rect, "", on, RED, &r);
    icons::paint_at(ui.painter(), rect.center(), 11.0, Icon::Record, if on { Color32::WHITE } else { Pal::of(ui).gray(190) });
    if hand {
        r.on_hover_text(tr!("MIDI キーボードで弾いたものを、ここに録ります"));
    } else if r.on_hover_text(tr!("録音する先にする")).clicked() && cx.view.rec.live.is_none() {
        if on { cx.view.rec.target = None } else { arm(cx, &t.id) }
    }
}

/// 録音する先にする。選んでいるのが楽器のトラックだと、● は弾いて録ることになるので、選びもする
fn arm(cx: &mut Cx, track: &str) {
    (cx.view.rec.target, cx.doc.track) = (Some(track.into()), Some(track.into()));
}

/// トラックの見出しの、録るときのマイク。押すと選べる
pub fn mic(ui: &mut egui::Ui, cx: &mut Cx, t: &Track, row: Rect, area: Rect) {
    let (name, there) = cx.view.rec.mics.as_ref().map_or_else(|| (tr!("調べています...").to_string(), true), |m| m.name(t.mic.as_ref()));
    let name = match t.mic.as_ref().and_then(|m| m.only) {
        Some(c) => format!("{name} - {}", tf!("{} チャンネル目だけ", c + 1)),
        None => name,
    };
    let r = ui.interact(row.intersect(area), Id::unique(("track-mic", &t.id)), Sense::click());
    let pal = Pal::of(ui);
    let on = cx.view.rec.target.as_deref() == Some(&t.id);
    // 開いている間に行が動いたら、窓も付いていく
    let open = cx.view.rec.pick.as_mut().filter(|p| p.0 == t.id).map(|p| p.1 = row).is_some();
    let p = ui.painter_at(area);
    p.rect_filled(row, 3.0, pal.gray(if r.hovered() || open { 74 } else { 34 }));
    let col = if !there { pal.warn() } else if on || t.mic.is_some() || r.hovered() || open { pal.text() } else { pal.text_weak() };
    icons::paint_at(&p, pos2(row.left() + 9.0, row.center().y), 10.0, Icon::Mic, col);
    icons::paint_at(&p, pos2(row.right() - 8.0, row.center().y), 8.0, Icon::ArrowDown, col);
    crate::parts::text_in(&p, Rect::from_min_max(pos2(row.left() + 18.0, row.top()), pos2(row.right() - 15.0, row.bottom())), &name, 10.5, col);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tf!("マイク: {}", name)));
    let r = r.on_hover_text(if there { tf!("このトラックに録るときのマイク: {} (クリックで選ぶ)", name) } else { name });
    if r.clicked() && cx.view.rec.live.is_none() {
        cx.view.rec.pick = if open { None } else { Some((t.id.clone(), row)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::{AudioClip, Clip, Meter, Tempo};

    #[test]
    fn the_count_in_follows_the_song() {
        let mut s = Song { meter: vec![Meter { bar: 0, num: 4, den: 4 }, Meter { bar: 2, num: 3, den: 4 }], tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: false }], ..Default::default() };
        let map = s.map();
        let l = |bars, song| Lead { bars, song };
        // 頭から: 1 小節前は、曲の頭より前
        let r = roll(&map, 120.0, 48000.0, 0, l(1, true));
        assert_eq!((r.from, r.at), (-96000, 0));
        assert_eq!(r.clicks, [(-96000, true), (-72000, false), (-48000, false), (-24000, false)]);
        // 拍子の変わる所: 3 小節目（3/4）の 2 拍目から録るとき、3 拍ぶん前から
        let at = TICKS * 9;
        let r = roll(&map, 120.0, 48000.0, at, l(1, false));
        assert_eq!((r.from, r.at, r.song), (24000 * 6, 24000 * 9, false));
        assert_eq!(r.clicks, [(24000 * 6, false), (24000 * 7, false), (24000 * 8, true)]);
        assert_eq!(roll(&map, 120.0, 48000.0, at, l(0, true)).clicks, []);
        // 途中のテンポも
        s.tempo.push(Tempo { at: TICKS * 4, bpm: 60.0, ramp: false });
        let r = roll(&s.map(), 120.0, 48000.0, TICKS * 8, l(1, true));
        assert_eq!((r.from, r.at), (96000 + 48000, 96000 + 48000 * 4));
    }

    /// 実機の確かめ用（`cargo test -p lemonteavideo-daw -- --ignored --nocapture a_song_records_in_time`）: 仮想オーディオデバイス
    /// （CABLE Input → CABLE Output）に曲を流しながら録って、できたファイルの頭が、曲の決めた所とそろっているかを調べる。
    /// 出力先の設定を書き換えるので、設定のフォルダを別にして（環境変数 `LTV_TEST_HOME` と、`LOCALAPPDATA`・`APPDATA`）動かす
    #[test]
    #[ignore]
    fn a_song_records_in_time_through_a_virtual_cable() {
        use crate::player::{Ahead, Player};
        use lemonteavideo_media::sound_file::Kind;
        use lemonteavideo_playback::{input, input::Want, output};
        use std::time::{Duration, Instant};
        if std::env::var_os("LTV_TEST_HOME").is_none() {
            return println!("LTV_TEST_HOME がない");
        }
        let find = |v: Vec<output::DeviceInfo>, n: &str| v.into_iter().find(|d| d.name.contains(n)).map(|d| d.id);
        let (Some(to), Some(from)) = (find(output::list_devices(), "CABLE Input"), find(input::list_devices(), "CABLE Output")) else { return println!("仮想オーディオデバイスがない") };
        write_setting(output::OutputSettings::DEVICE_KEY, serde_json::json!(to));
        assert_eq!(output::OutputSettings::load().device, to);
        let delay = crate::delay::measure(&from, Want::Auto, &to, 0.5, &Default::default()).unwrap().secs;
        println!("測った遅れ {:.2} ms", delay * 1000.0);
        // 画面での確かめ（`--autotest-record`）でも、同じ機器と遅れを使う
        let mut set = Set { device: from.clone(), dir: std::env::temp_dir(), volume: 70.0, ..Default::default() };
        let named = |v: Vec<output::DeviceInfo>, id: &str| v.into_iter().find(|d| d.id == id).map(|d| d.name).unwrap_or_default();
        set.delays.push(crate::gear::Delay { input: named(input::list_devices(), &from), output: named(output::list_devices(), &to), shared: false, ms: delay * 1000.0 });
        set.only = Some(0);
        set.save();
        // くり返しのない雑音の曲（120 BPM。1 小節 2 秒）
        let rate = 48000usize;
        let (mut s, mut y) = (7u32, 0.0f32);
        let x: Vec<f32> = (0..rate * 24).map(|_| { s = s.wrapping_mul(1664525).wrapping_add(1013904223); y += (((s >> 8) as f32 / (1 << 24) as f32 - 0.5) - y) * 0.3; y * 0.5 }).collect();
        let dir = std::env::temp_dir().join(format!("lemonteavideo-songrec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("song.wav");
        let mut w = lemonteavideo_media::wav_file::WavFile::create(&wav, rate as u32, 1, 32, true).unwrap();
        w.write(&x.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        w.finish().unwrap();
        let mut e = lemonteavideo_song::Editor::new(Song::default());
        let m = e.apply(Op::AddMedia { media: crate::files::media(&wav).unwrap() }).unwrap().created[0].clone();
        e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(0, AudioClip::new(&m, 0.0, 24.0)))], ..Default::default() }, index: None }).unwrap();
        let map = e.song().map();
        let mut p = Player::new(e.song(), None, 0.5, Ahead::Normal, false);
        while p.bank().pending() > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let bar = TICKS * 4;
        for (n, (name, at, lead, cycle, secs)) in [("頭から (カウント)", 0, Lead { bars: 1, song: true }, None, 6.0), ("途中から (曲も流す)", bar * 4, Lead { bars: 1, song: true }, None, 6.0), ("途中から (カウントだけ)", bar * 4, Lead { bars: 2, song: false }, None, 5.0), ("すぐに", bar * 3, Lead { bars: 0, song: true }, None, 5.0), ("くり返し", bar * 2, Lead { bars: 1, song: true }, Some((bar * 2, bar * 4)), 11.0)].into_iter().enumerate() {
            let r = roll(&map, 120.0, rate as f64, at, lead);
            p.cycle(cycle.map(|(a, b)| ((map.secs(a as f64) * rate as f64) as i64, (map.secs(b as f64) * rate as f64) as i64)));
            let t0 = Instant::now();
            p.open_timed().unwrap();
            assert!(p.output().is_none() && p.sounding().is_some_and(|s| s.starts_with("CABLE") && s.ends_with("kHz")), "録音の間も、鳴っている機器が分かる: {:?}", p.sounding());
            let opened = t0.elapsed().as_millis();
            let clock = p.clock(r.at).unwrap();
            let path = dir.join(format!("{n}.wav"));
            let rec = Recorder::start_song(&from, Want::Auto, Some(0), Kind::Wav, &path, Box::new(clock), delay, 20.0).unwrap();
            p.roll(r.clone());
            let t = Instant::now();
            while t.elapsed().as_secs_f64() < (r.at - r.from) as f64 / rate as f64 + secs {
                assert!(!rec.over(), "途中で止まった");
                std::thread::sleep(Duration::from_millis(20));
            }
            let breaks = p.breaks();
            let d = rec.stop().remove(0);
            p.play(false, None);
            p.close_timed();
            let (fr, a) = lemonteavideo_media::audio::decode_file(&path, None).unwrap();
            assert_eq!(fr as usize, rate);
            let long = cycle.map(|(a, b)| ((map.secs(b as f64) - map.secs(a as f64)) * rate as f64) as usize);
            // ファイルの `t` 秒の所は、曲のどこか
            let mut list = Vec::new();
            let mut c = rate / 5;
            while c + 9600 < a[0].len() {
                let song = r.at as usize + long.map_or(c, |l| c % l);
                let w = &a[0][c..c + 4800];
                let best = (-2400i64..2400).filter(|k| song as i64 + k >= 0).map(|k| { let v = &x[(song as i64 + k) as usize..][..4800]; let (p, e) = v.iter().zip(w).fold((0f32, 1e-9f32), |m, (u, w)| (m.0 + u * w, m.1 + u * u)); (k, p / (e * w.iter().map(|v| v * v).sum::<f32>()).sqrt()) }).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
                list.push((-best.0 as f64 / rate as f64 * 1000.0, best.1));
                c += rate;
            }
            println!("{name}: {:.2} 秒 / ずれ {} / 時計の差 {:+.2} ms / 途切れ {breaks} / 抜け {} / そろえられた {} / 開くのに {opened} ms", a[0].len() as f64 / rate as f64, list.iter().map(|(k, r)| format!("{k:+.2} ({r:.2})")).collect::<Vec<_>>().join(", "), d.fit.unwrap().drift * 1000.0, d.gaps, !d.fit.unwrap().lost);
            // 仮想デバイスの遅れは、開くたびに 10 ms 単位で変わる（1.5・11・20 ms など）
            assert!(list.iter().all(|(k, r)| k.abs() < 25.0 && *r > 0.8), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backing_tracks_are_not_recorded_over() {
        let mut e = lemonteavideo_song::Editor::new(Song::default());
        let media = |e: &mut lemonteavideo_song::Editor, p: &str, sung: bool| {
            let mut m = Media { path: p.into(), secs: 10.0, ..Default::default() };
            if sung {
                m.extra.insert(MARK.into(), true.into());
            }
            e.apply(Op::AddMedia { media: m }).unwrap().created[0].clone()
        };
        let (a, b) = (media(&mut e, "伴奏.wav", false), media(&mut e, "歌.wav", true));
        let track = |e: &mut lemonteavideo_song::Editor, m: Option<&str>| e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: m.into_iter().map(|m| Arc::new(Clip::audio(0, AudioClip::new(m, 0.0, 10.0)))).collect(), ..Default::default() }, index: None }).unwrap().created[0].clone();
        let back = track(&mut e, Some(&a));
        let to = |e: &lemonteavideo_song::Editor, target: Option<&str>, picked: Option<&str>| place_for(e.song(), target, picked);
        assert_eq!((to(&e, None, Some(&back)), to(&e, None, None), to(&e, Some(&back), None)), (None, None, Some(back.clone())));
        let empty = track(&mut e, None);
        assert_eq!(to(&e, None, Some(&empty)), Some(empty.clone()));
        let voice = track(&mut e, Some(&b));
        assert_eq!((to(&e, None, Some(&voice)), to(&e, None, None), to(&e, None, Some(&back))), (Some(voice.clone()), Some(voice.clone()), None));
        track(&mut e, Some(&b));
        assert_eq!(to(&e, None, None), None);
    }

    #[test]
    fn the_old_voice_is_quiet_where_it_is_recorded_again() {
        let mut e = lemonteavideo_song::Editor::new(Song::default());
        let m = e.apply(Op::AddMedia { media: Media { path: "a.wav".into(), secs: 60.0, ..Default::default() } }).unwrap().created[0].clone();
        let clip = |at: Tick, secs: f64| Arc::new(Clip::audio(at, AudioClip::new(&m, 0.0, secs)));
        let t = e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![clip(0, 6.0), clip(TICKS * 20, 5.0)], ..Default::default() }, index: None }).unwrap().created[0].clone();
        let l = Live { track: t, from: TICKS * 8, mask: true, notes: false, cycle: None, count: None, pass: 0, wave: vec![] };
        let s = without_old(e.song(), &l);
        assert_eq!(s.tracks[0].clips.iter().map(|c| c.as_audio().unwrap().secs).collect::<Vec<_>>(), [4.0]);
        assert_eq!(e.song().tracks[0].clips.len(), 2);
    }
}

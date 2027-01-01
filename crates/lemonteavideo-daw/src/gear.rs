//! 録音の機器: 入力の機器と形式を選ぶ欄・音の大きさのメーター・機器の遅れ。
//!
//! 録音の画面（`rec_ui`）と、音声編集のトラックへの録音（`song_rec`）の、両方で使う。設定も共通。

use crate::delay::{self, Measured};
use crate::recorder::{self, Watch};
use eframe::egui::{self, Color32, RichText, Sense, pos2, vec2};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_media::sound_file::Kind;
use lemonteavideo_playback::input::{self, Format, Support, Want};
use lemonteavideo_playback::output::{self, DeviceInfo, rate_label};
use lemonteavideo_playback::speaker;
use lemonteavideo_song::Mic;
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

const KEY: &str = "recorder";
/// 選んである FLAC を、WavPack に替えて録るときの知らせ
pub const NOT_FLAC: &str = nt!("32-bit float の音は FLAC に入らないので、WavPack で保存します (音を 1 ビットも変えずに、小さくします)");
pub const RED: Color32 = Color32::from_rgb(226, 62, 56);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Auto,
    /// 機器の上限
    Top,
    Manual,
    /// Windows の設定の形式で、ほかのアプリと同時に使う
    Shared,
}

/// 覚えておく設定
#[derive(Clone, Debug, Default)]
pub struct Set {
    /// 空なら、Windows の既定のデバイス
    pub device: String,
    /// その名前（つながっていないときに出す。別の差し込み口につないだら、同じ名前のものを使う）
    pub name: String,
    pub mode: Mode,
    /// 手動で選んだ形式
    pub format: Option<Format>,
    /// このチャンネルだけを録る
    pub only: Option<u16>,
    /// ファイルの種類
    pub kind: Kind,
    pub dir: PathBuf,
    /// 32-bit と答えるが、中身は 24-bit だった機器の名前
    pub narrow: Vec<String>,
    /// 伴奏を流す機器（空なら Windows の既定）と、音量（%）
    pub output: String,
    pub volume: f32,
    pub delays: Vec<Delay>,
    /// 録音の画面で、ボタンを押してから始めるまでの秒数
    pub count: u32,
}

/// 開始までの秒数の上限
pub const COUNT_MAX: u32 = 60;

/// 測るか、手で入れた、機器の組ごとの遅れ
#[derive(Clone, Debug, PartialEq)]
pub struct Delay {
    pub input: String,
    pub output: String,
    /// 入力を、ほかのアプリと同時に使う形で開いたとき
    pub shared: bool,
    pub ms: f64,
}

impl Set {
    pub fn load() -> Set {
        let v = read_setting(KEY).unwrap_or_default();
        let n = |v: &serde_json::Value, k: &str| v[k].as_u64();
        let f = &v["format"];
        Set {
            device: v["device"].as_str().unwrap_or_default().into(),
            name: v["device_name"].as_str().unwrap_or_default().into(),
            mode: match v["mode"].as_str() {
                Some("top") => Mode::Top,
                Some("manual") => Mode::Manual,
                Some("shared") => Mode::Shared,
                _ => Mode::Auto,
            },
            format: (|| Some(Format { rate: n(f, "rate")? as u32, channels: n(f, "channels")? as u16, bits: n(f, "bits")? as u16, float: f["float"].as_bool()? }))(),
            only: n(&v, "only").map(|c| c as u16),
            kind: v["file"].as_str().and_then(Kind::of_ext).unwrap_or_default(),
            dir: v["dir"].as_str().filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(|| lemonteavideo_media::folders::music().unwrap_or_default().join(lemonteavideo_ui::APP_NAME)),
            narrow: v["narrow"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect(),
            output: v["output"].as_str().unwrap_or_default().into(),
            volume: v["volume"].as_f64().unwrap_or(70.0).clamp(0.0, 100.0) as f32,
            delays: v["delays"].as_array().into_iter().flatten().filter_map(|d| Some(Delay { input: d["input"].as_str()?.into(), output: d["output"].as_str()?.into(), shared: d["shared"].as_bool()?, ms: d["ms"].as_f64()? })).collect(),
            count: n(&v, "count").unwrap_or(0).min(COUNT_MAX as u64) as u32,
        }
    }

    pub fn save(&self) {
        let mode = match self.mode {
            Mode::Auto => "auto",
            Mode::Top => "top",
            Mode::Manual => "manual",
            Mode::Shared => "shared",
        };
        let format = self.format.map(|f| serde_json::json!({"rate": f.rate, "channels": f.channels, "bits": f.bits, "float": f.float}));
        let delays: Vec<_> = self.delays.iter().map(|d| serde_json::json!({"input": d.input, "output": d.output, "shared": d.shared, "ms": d.ms})).collect();
        write_setting(KEY, serde_json::json!({"device": self.device, "device_name": self.name, "mode": mode, "format": format, "only": self.only, "file": self.kind.ext(), "dir": self.dir, "narrow": self.narrow, "output": self.output, "volume": self.volume, "delays": delays, "count": self.count}));
    }
}

/// プルダウンの 1 行: 名前と、その右に説明（`small` なら小さく、選んでいる行でなければ薄く）
fn line(ui: &egui::Ui, name: &str, about: &str, small: bool, on: bool) -> egui::text::LayoutJob {
    use egui::{TextFormat, TextStyle};
    let format = |style: TextStyle, color| TextFormat { font_id: style.resolve(ui.style()), color, valign: egui::Align::Center, ..Default::default() };
    let mut j = egui::text::LayoutJob::default();
    // 名前の色は、選んでいる・押せないなどに合わせて、ボタンが決める
    j.append(name, 0.0, format(TextStyle::Button, Color32::PLACEHOLDER));
    if !about.is_empty() {
        j.append(about, 14.0, format(if small { TextStyle::Small } else { TextStyle::Button }, if small && !on { ui.visuals().weak_text_color() } else { Color32::PLACEHOLDER }));
    }
    j
}

/// 手動の 1 つの欄を変えたとき: その値を守って、ほかの欄は、できるだけ今のままの形式を選ぶ（一覧は上のものから順）
pub fn nearest(list: &[Format], now: Format, keep: impl Fn(&Format) -> bool) -> Option<Format> {
    list.iter().copied().filter(|f| keep(f)).max_by_key(|f| ((f.rate == now.rate) as u8 + (f.channels == now.channels) as u8 + ((f.bits, f.float) == (now.bits, now.float)) as u8, std::cmp::Reverse(list.iter().position(|x| x == f))))
}

/// チャンネルごとのメーター
#[derive(Clone, Copy, Default)]
pub struct Bar {
    pub now: f32,
    pub top: f32,
    pub held: f32,
}

/// 遅れを測る窓
#[derive(Default)]
pub struct Measure {
    pub job: Option<Receiver<Result<Measured, String>>>,
    pub stop: Arc<AtomicBool>,
    pub result: Option<Result<Measured, String>>,
    /// 途中でやめて、機器を離すのを待っている（窓は、もう出さない）
    pub leave: bool,
}

/// 裏で実行して、終わったら描き直す
pub fn behind<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(f());
        ctx.request_repaint();
    });
    rx
}

/// メーターの目盛り: -60 dB を左の端、0 dB を右の端に
pub fn scale(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// 音量の割合（%）→ 掛ける数。半分で -12 dB くらい
pub fn loudness(percent: f32) -> f32 {
    (percent / 100.0).powi(2)
}

/// 録音の機器: 選んだ入力と形式・音の大きさ・機器の遅れ。録音の画面と、音声編集のトラックへの録音の、両方で使う
pub struct Gear {
    pub set: Set,
    /// トラックで選んだマイク。あれば、設定の入力と「録る音」の代わりに使う
    own: Option<Mic>,
    /// 入力の機器の一覧と、裏で調べている間の受け口。1 度も調べていなければ `known` は false
    pub known: bool,
    scan: Option<Receiver<(Vec<DeviceInfo>, String)>>,
    pub devices: Vec<DeviceInfo>,
    pub default_name: String,
    probe: Option<Receiver<Result<Support, String>>>,
    pub support: Option<Result<Support, String>>,
    pub outputs: Vec<DeviceInfo>,
    pub default_output: String,
    /// 遅れを測る相手の出力の機器（None なら、設定の「流す先」）
    pub output: Option<String>,
    pub measure: Option<Measure>,
    opening: Option<Receiver<Result<Watch, String>>>,
    watch: Option<Watch>,
    pub bars: Vec<Bar>,
    pub error: Option<String>,
    /// 自己テスト（機器に触らず、設定も保存しない）
    pub test: bool,
    /// 自己テストで開いておくプルダウン
    pub peek: &'static str,
    last: Instant,
}

/// 設定の欄で変わったもの
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changed {
    /// 一覧を取り直す
    pub again: bool,
    /// 入力の機器を替えた
    pub device: bool,
}

impl Gear {
    pub fn new(set: Set, test: bool) -> Gear {
        Gear { set, own: None, known: false, scan: None, devices: Vec::new(), default_name: String::new(), probe: None, support: None, outputs: Vec::new(), default_output: String::new(), output: None, measure: None, opening: None, watch: None, bars: Vec::new(), error: None, test, peek: "", last: Instant::now() }
    }

    /// 見本の機器（自己テスト用）
    pub fn sample(&mut self) {
        let f = |bits, rate| Format { rate, channels: 2, bits, float: false };
        let list = [192000, 96000, 48000, 44100].into_iter().map(|r| f(24, r)).chain([f(16, 48000), f(16, 44100)]).collect();
        self.support = Some(Ok(Support { list, shared: Format { rate: 48000, channels: 2, bits: 32, float: true }, refused: None }));
        self.default_name = "Microphone (USB Audio)".into();
        self.devices = ["Microphone (USB Audio)", "Line In (Audio Interface)", "Headset (Bluetooth)"].iter().map(|n| DeviceInfo { id: format!("{{{n}}}"), name: n.to_string() }).collect();
        self.known = true;
        self.bars = vec![Bar { now: 0.35, top: 0.5, held: 9.0 }, Bar { now: 0.3, top: 0.42, held: 9.0 }];
    }

    /// 裏で調べていたものを受け取って、メーターを動かす。`peaks` は、録音している間の大きさ
    pub fn tick(&mut self, ctx: &egui::Context, peaks: Option<Vec<f32>>) {
        let dt = self.last.elapsed().as_secs_f32().min(0.2);
        self.last = Instant::now();
        if let Some(r) = self.probe.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.support, self.probe) = (Some(r), None);
        }
        if let Some(r) = self.opening.as_ref().and_then(|r| r.try_recv().ok()) {
            self.opening = None;
            match r {
                Ok(w) => self.watch = Some(w),
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(r) = self.measure.as_ref().and_then(|m| m.job.as_ref()?.try_recv().ok()) {
            if let Ok(m) = r.as_ref().map_err(drop)
                && self.measure.as_ref().is_some_and(|m| !m.leave)
            {
                self.set_delay(m.secs * 1000.0);
            }
            match &mut self.measure {
                Some(m) if !m.leave => (m.job, m.result) = (None, Some(r)),
                // 途中でやめた: 機器を離し終わった
                _ => self.measure = None,
            }
            self.listen(ctx);
        }
        if self.watch.as_ref().is_some_and(|w| w.lost()) {
            self.refresh(ctx);
        }
        let Some(v) = peaks.or_else(|| self.watch.as_ref().map(|w| w.meter.take())) else { return };
        self.bars.resize(v.len(), Bar::default());
        for (b, p) in self.bars.iter_mut().zip(v) {
            b.now = p.max(b.now * (-dt * 6.0).exp());
            if p >= b.top {
                (b.top, b.held) = (p, 1.5);
            } else {
                b.held -= dt;
                if b.held < 0.0 {
                    b.top *= (-dt * 5.0).exp();
                }
            }
        }
    }

    /// 音の大きさを見るのをやめる（機器を離す）
    pub fn close(&mut self) {
        let f = self.quiet();
        std::thread::spawn(f);
        self.bars.clear();
    }

    /// 設定を替えて、覚える
    pub fn keep(&mut self, set: Set) {
        self.set = set;
        if self.set.device.is_empty() {
            self.set.name.clear();
        } else if let Some(d) = self.devices.iter().find(|d| d.id == self.set.device) {
            self.set.name.clone_from(&d.name);
        }
        if !self.test {
            self.set.save();
        }
    }

    /// 中身が 24-bit だった機器を覚える
    pub fn narrow(&mut self) {
        let n = self.name().to_string();
        if !self.set.narrow.contains(&n) {
            self.set.narrow.push(n);
            self.keep(self.set.clone());
        }
    }

    /// 使う入力の機器（空なら、OS の既定）
    pub fn device(&self) -> &str {
        self.own.as_ref().map_or(&self.set.device, |m| &m.id)
    }

    /// このチャンネルだけを録る（None なら全部）
    pub fn only(&self) -> Option<u16> {
        self.own.as_ref().map_or(self.set.only, |m| m.only)
    }

    /// トラックで選んだマイクに替える（None なら、設定で選んだもの）。機器が替わったら true
    pub fn use_mic(&mut self, mic: Option<&Mic>) -> bool {
        let before = self.device().to_string();
        self.own = mic.map(|m| Mic { id: find(&self.devices, m).map_or(&m.id, |d| &d.id).clone(), ..m.clone() });
        let new = self.device() != before;
        if new {
            (self.support, self.probe) = (None, None);
        }
        new
    }

    /// 使うマイクが、つながっているか
    pub fn there(&self) -> bool {
        self.device().is_empty() || self.devices.iter().any(|d| d.id == self.device())
    }

    /// 入力の機器の一覧を、裏で調べる（機器は開かない）
    pub fn search(&mut self, ctx: &egui::Context) {
        self.scan = Some(behind(ctx, || (input::list_devices(), input::default_device_name().unwrap_or_default())));
    }

    /// 裏で調べていた一覧を受け取る。受け取ったら true
    pub fn poll(&mut self) -> bool {
        let Some((list, name)) = self.scan.as_ref().and_then(|r| r.try_recv().ok()) else { return false };
        self.found(list, name);
        true
    }

    /// 調べた一覧にする。設定で選んだ機器は、つながっていなくても替えない（黙って、ほかのマイクで録らないように）
    fn found(&mut self, list: Vec<DeviceInfo>, name: String) {
        (self.devices, self.default_name, self.known, self.scan) = (list, name, true, None);
        let chosen = Mic { id: self.set.device.clone(), name: self.set.name.clone(), only: None };
        if let Some(d) = find(&self.devices, &chosen).filter(|d| (&d.id, &d.name) != (&chosen.id, &chosen.name)).cloned() {
            self.keep(Set { device: d.id, name: d.name, ..self.set.clone() });
        }
    }

    /// 使う入力がつながっていなければ、その知らせ（一覧を調べたあとで）
    pub fn missing(&self) -> Option<String> {
        if self.there() {
            return None;
        }
        let name = self.own.as_ref().map_or(&self.set.name, |m| &m.name);
        Some(if name.is_empty() { tr!("入力に選んだ機器が、つながっていません。つなぐか、ほかの入力を選んでください").into() } else { tf!("入力に選んだ「{}」が、つながっていません。つなぐか、ほかの入力を選んでください", name) })
    }

    /// 形式も音の大きさも、まだ調べていない（調べている途中でもない）
    pub fn idle(&self) -> bool {
        self.support.is_none() && self.probe.is_none() && self.watch.is_none() && self.opening.is_none()
    }

    /// 遅れを測る相手の出力の機器
    pub fn out(&self) -> &str {
        self.output.as_deref().unwrap_or(&self.set.output)
    }

    /// 今の設定で録るファイルの種類。選んだ種類に、その形式の音が入らなければ、入る種類（選んだものは覚えておき、形式を戻すと戻る）
    pub fn kind(&self) -> Kind {
        self.set.kind.fit(self.planned().is_some_and(|f| f.float))
    }

    /// 録音したときの、ファイルの形式
    pub fn file_format(&self) -> Option<Format> {
        self.planned().map(|f| recorder::file_format(self.kind(), Format { channels: if self.only().is_some_and(|c| c < f.channels) { 1 } else { f.channels }, ..f }))
    }

    /// 2 列の表の、入力・形式・ファイル・録る音の行
    pub fn rows(&mut self, ui: &mut egui::Ui, set: &mut Set) -> Changed {
        let mut changed = Changed::default();
        ui.label(tr!("入力"));
        ui.horizontal(|ui| {
            let usual = tf!("既定のデバイス ({})", self.default_name);
            let name = if set.device.is_empty() { usual.clone() } else { self.devices.iter().find(|d| d.id == set.device).map_or_else(|| self.lost_name(), |d| d.name.clone()) };
            egui::ComboBox::from_id_salt("device").width((ui.available_width() - 260.0).clamp(160.0, 420.0)).truncate().selected_text(name).show_ui(ui, |ui| {
                changed.device |= ui.selectable_value(&mut set.device, String::new(), usual).changed();
                for d in &self.devices {
                    changed.device |= ui.selectable_value(&mut set.device, d.id.clone(), &d.name).changed();
                }
            });
            changed.again = ui.button(tr!("一覧を更新")).clicked();
            if ui.button(tr!("入力の音量...")).on_hover_text(tr!("Windows のサウンドの設定の「録音」を開きます。機器を選んで「プロパティ」の「レベル」で変えられます")).clicked() {
                let _ = std::process::Command::new("control").arg("mmsys.cpl,,1").spawn();
            }
        });
        ui.end_row();
        ui.label(tr!("形式"));
        ui.vertical(|ui| self.formats(ui, set));
        ui.end_row();
        ui.label(tr!("ファイル"));
        ui.vertical(|ui| {
            let (float, wide) = self.planned().map_or((false, false), |f| (f.float, f.bits > 24));
            let now = set.kind.fit(float);
            let about = |k: Kind| match k {
                Kind::Wav => tr!("ほとんどのソフトで開けます。4 GB を超えたら RF64 にします"),
                Kind::Aiff => tr!("4 GB を超える前に、続きを次のファイルに分けます"),
                Kind::Wavpack => tr!("音を 1 ビットも変えずに、小さくします。32-bit float の音もそのまま入ります"),
                Kind::Flac if float => tr!("FLAC は整数だけの形式なので、32-bit float の音には選べません"),
                Kind::Flac if wide => tr!("小さくします。FLAC は 24-bit までなので、32-bit の音は 24-bit にして保存します"),
                Kind::Flac => tr!("音を 1 ビットも変えずに、小さくします (24-bit まで)"),
            };
            self.open(ui, "file");
            let r = egui::ComboBox::from_id_salt("file").width(110.0).selected_text(now.label()).show_ui(ui, |ui| {
                for k in Kind::ALL {
                    let text = line(ui, k.label(), about(k), true, k == now);
                    if ui.add_enabled(k.takes(float), egui::Button::selectable(k == now, text)).clicked() {
                        set.kind = k;
                    }
                }
            });
            r.response.on_hover_text(about(now));
            // 選んだものと違う・音が変わるときだけ、下にも出す
            let note = if now != set.kind { lemonteavideo_i18n::tr(NOT_FLAC) } else if now == Kind::Flac && wide { about(now) } else { "" };
            if !note.is_empty() {
                ui.add(egui::Label::new(RichText::new(note).small().weak()).wrap());
            }
        });
        ui.end_row();
        let n = self.planned().map_or(2, |f| f.channels);
        ui.label(tr!("録る音"));
        let label = |c: Option<u16>| c.map_or_else(|| tf!("すべて ({} ch)", n), |c| tf!("{} チャンネル目だけ", c + 1));
        egui::ComboBox::from_id_salt("only").width(180.0).selected_text(label(set.only.filter(|c| *c < n))).show_ui(ui, |ui| {
            ui.selectable_value(&mut set.only, None, label(None));
            for c in (0..n).filter(|_| n > 1) {
                ui.selectable_value(&mut set.only, Some(c), label(Some(c)));
            }
        });
        ui.end_row();
        changed
    }

    /// トラックか設定で選んだ、今はつながっていないマイクの名前
    pub fn lost_name(&self) -> String {
        lost(self.own.as_ref().map_or(&self.set.name, |m| &m.name))
    }

    /// 機器の遅れの欄（値と「測る」）
    pub fn delay_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("機器の遅れ"));
            let now = self.delay();
            let mut ms = now.unwrap_or(0.0);
            let r = ui.add(egui::DragValue::new(&mut ms).range(-200.0..=1000.0).speed(0.1).max_decimals(1).suffix(" ms"));
            if r.changed() {
                self.set_delay(ms);
            }
            r.on_hover_text(tr!("歌がファイルに入るまでの、機器の遅れです。この分だけ前にずらして保存します。歌が伴奏より遅れて入るなら、大きくします"));
            // （前に測っていたものが、機器を離すまでは押せない）
            if ui.add_enabled(self.measure.is_none(), egui::Button::new(tr!("測る..."))).clicked() {
                self.measure = Some(Measure::default());
            }
            if now.is_none() {
                ui.label(RichText::new(tr!("まだ測っていません")).small().color(Pal::of(ui).warn()));
            }
        });
    }

    /// 「一覧を更新」: ASIO のドライバーの一覧も（別のプログラムに聞くので、押したときだけ）
    pub fn reload(&mut self, ctx: &egui::Context) {
        lemonteavideo_media::asio::refresh();
        self.refresh(ctx);
    }

    /// デバイスの一覧を取り直す
    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.found(input::list_devices(), input::default_device_name().unwrap_or_default());
        self.outputs = speaker::devices();
        self.default_output = output::default_device_name().unwrap_or_default();
        if !self.set.output.is_empty() && !self.outputs.iter().any(|d| d.id == self.set.output) {
            self.set.output.clear();
        }
        self.look(ctx);
    }

    /// 機器の名前だけを調べる（遅れの記録と突き合わせるため）
    pub fn names(&mut self) {
        self.found(input::list_devices(), input::default_device_name().unwrap_or_default());
        self.outputs = speaker::devices();
        self.default_output = output::default_device_name().unwrap_or_default();
    }

    /// 選んだデバイスの形式を調べて、音の大きさを見始める
    pub fn look(&mut self, ctx: &egui::Context) {
        (self.support, self.watch) = (None, None);
        // つながっていないと分かっているものは、開きに行かない
        if self.known && !self.there() {
            (self.probe, self.opening) = (None, None);
            return self.bars.clear();
        }
        let d = self.device().to_string();
        self.probe = Some(behind(ctx, move || input::support(&d)));
        self.listen(ctx);
    }

    pub fn listen(&mut self, ctx: &egui::Context) {
        let d = self.device().to_string();
        self.opening = Some(behind(ctx, move || Watch::open(&d)));
    }

    /// `first`（機器を離すなど）を済ませてから、音の大きさを見始める
    pub fn listen_after(&mut self, ctx: &egui::Context, first: impl FnOnce() + Send + 'static) {
        let d = self.device().to_string();
        self.opening = Some(behind(ctx, move || {
            first();
            Watch::open(&d)
        }));
    }

    /// 選んでいるデバイスの名前
    pub fn name(&self) -> &str {
        if self.device().is_empty() { &self.default_name } else { self.devices.iter().find(|d| d.id == self.device()).map_or("", |d| &d.name) }
    }

    /// 伴奏を流す機器の名前
    pub fn output_name(&self) -> &str {
        if self.out().is_empty() { &self.default_output } else { self.outputs.iter().find(|d| d.id == self.out()).map_or("", |d| &d.name) }
    }

    /// 今の機器の組の遅れ（ms。決めていなければ None）
    pub fn delay(&self) -> Option<f64> {
        let (i, o, s) = (self.name(), self.output_name(), self.set.mode == Mode::Shared);
        self.set.delays.iter().find(|d| d.input == i && d.output == o && d.shared == s).map(|d| d.ms)
    }

    pub fn set_delay(&mut self, ms: f64) {
        let new = Delay { input: self.name().into(), output: self.output_name().into(), shared: self.set.mode == Mode::Shared, ms: (ms * 10.0).round() / 10.0 };
        self.set.delays.retain(|d| (&d.input, &d.output, d.shared) != (&new.input, &new.output, new.shared));
        self.set.delays.push(new);
        if !self.test {
            self.set.save();
        }
    }

    /// 「自動」か「機器の上限」で録音したときの形式
    pub fn best(&self, mode: Mode) -> Option<Format> {
        let Some(Ok(s)) = &self.support else { return None };
        let f = if mode == Mode::Top { s.top() } else { s.auto() }?;
        Some(if f.bits == 32 && !f.float && self.set.narrow.iter().any(|n| n == self.name()) { Format { bits: 24, ..f } } else { f })
    }

    pub fn list(&self) -> &[Format] {
        match &self.support {
            Some(Ok(s)) => &s.list,
            _ => &[],
        }
    }

    /// 今の設定で録音したときの形式（分かっていれば）
    pub fn planned(&self) -> Option<Format> {
        let Some(Ok(s)) = &self.support else { return None };
        match self.set.mode {
            Mode::Shared => Some(s.shared),
            m @ (Mode::Auto | Mode::Top) => Some(self.best(m).unwrap_or(s.shared)),
            Mode::Manual => Some(self.set.format.filter(|f| s.list.contains(f)).or(s.auto()).unwrap_or(s.shared)),
        }
    }

    pub fn want(&self) -> Want {
        match (self.set.mode, self.planned()) {
            (Mode::Shared, _) => Want::Shared,
            (Mode::Top, _) => Want::Top,
            // まだ調べていなければ、前に選んだもの
            (Mode::Manual, f) => f.or(self.set.format).map_or(Want::Auto, Want::Exact),
            _ => Want::Auto,
        }
    }

    /// 音の大きさを見ている方を閉じる（裏で呼ぶ）
    pub fn quiet(&mut self) -> impl FnOnce() + Send + 'static {
        let (watch, opening) = (self.watch.take(), self.opening.take());
        move || {
            drop(watch);
            if let Some(rx) = opening {
                drop(rx.recv());
            }
        }
    }

    /// 遅れを測るのを途中でやめて、機器を離すのを待っているか
    pub fn leaving(&self) -> bool {
        self.measure.as_ref().is_some_and(|m| m.leave)
    }

    /// 機器の遅れを測り始める
    pub fn start_measure(&mut self, ctx: &egui::Context, volume: f32) {
        let (want, quiet) = (self.want(), self.quiet());
        let (input, out) = (self.device().to_string(), self.out().to_string());
        let Some(m) = &mut self.measure else { return };
        (m.stop, m.result) = (Arc::default(), None);
        let stop = m.stop.clone();
        m.job = Some(behind(ctx, move || {
            quiet();
            delay::measure(&input, want, &out, volume, &stop)
        }));
    }

    /// 形式: 決め方のプルダウン（手動のときだけ、横に細かい欄）。困ったことがあれば、下に
    pub fn formats(&self, ui: &mut egui::Ui, set: &mut Set) {
        let (list, support) = (self.list(), self.support.as_ref());
        let shared = support.and_then(|s| s.as_ref().ok()).map(|s| s.shared);
        let alone = tr!("録音している間、ほかのアプリはこの入力を使えません");
        // Windows の設定の形式は、一覧に数字を出さない（32-bit float という数字だけを見て、こちらの方が音が良いと思われないように。
        // 2026-12-30 の希望）。知りたい人には、説明と一緒に
        let windows = shared.map(|f| tf!("ほかのアプリと同時に使えます。機器から届いた音を、Windows が自分の形式 (今は {}) に変えて渡します。「自動」より音が良くなるわけではありません", f.label()));
        let modes = [
            (Mode::Auto, tr!("自動 (おすすめ)"), self.best(Mode::Auto), format!("{}\n{alone}", tr!("ビット深度は機器の上限、サンプリングレートは 48 kHz にします。歌・楽器・動画には、これで十分です。32-bit と答える機器でも、中身が 24-bit なら、24-bit で保存します"))),
            (Mode::Top, tr!("機器の上限"), self.best(Mode::Top), format!("{}\n{alone}", tr!("サンプリングレートも、機器の上限にします。聞こえない高い音の所に、機器のノイズが入ることがあります。ゆっくり再生する効果音を録るときなどに"))),
            (Mode::Manual, tr!("手動"), None, format!("{}\n{alone}", tr!("機器が受け付ける形式の中から選びます"))),
            (Mode::Shared, tr!("Windows の設定に合わせる (ほかのアプリと同時に使う)"), None, windows.unwrap_or_default()),
        ];
        let text = |ui: &egui::Ui, m: &(Mode, &str, Option<Format>, String)| {
            let f = m.2.map(|f| f.label()).or_else(|| (m.0 == Mode::Auto && support.is_none() && self.there()).then(|| tr!("調べています...").to_string()));
            line(ui, m.1, &f.unwrap_or_default(), false, false)
        };
        ui.horizontal_wrapped(|ui| {
            let now = modes.iter().find(|m| m.0 == set.mode).unwrap_or(&modes[0]);
            let width = if set.mode == Mode::Manual { 110.0 } else { ui.available_width().min(520.0) };
            self.open(ui, "format");
            let r = egui::ComboBox::from_id_salt("format").width(width).truncate().selected_text(text(ui, now)).show_ui(ui, |ui| {
                for m in &modes {
                    let r = ui.add_enabled(m.0 != Mode::Manual || !list.is_empty(), egui::Button::selectable(m.0 == set.mode, text(ui, m)));
                    let r = if m.3.is_empty() { r } else { r.on_hover_text(&m.3) };
                    if r.clicked() {
                        set.mode = m.0;
                    }
                }
            });
            if !now.3.is_empty() {
                r.response.on_hover_text(&now.3);
            }
            if set.mode != Mode::Manual {
                return;
            }
            let Some(now) = set.format.filter(|f| list.contains(f)).or(support.and_then(|s| s.as_ref().ok()?.auto())) else { return };
            let mut new = None;
            let mut choose = |ui: &mut egui::Ui, id: &str, width: f32, text: String, same: &dyn Fn(&Format, &Format) -> bool, label: &dyn Fn(&Format) -> String| {
                egui::ComboBox::from_id_salt(id).width(width).selected_text(text).show_ui(ui, |ui| {
                    let mut seen: Vec<Format> = Vec::new();
                    for f in list {
                        if !seen.iter().any(|s| same(s, f)) {
                            seen.push(*f);
                            if ui.selectable_label(same(f, &now), label(f)).clicked() {
                                new = nearest(list, now, |x| same(x, f));
                            }
                        }
                    }
                });
            };
            choose(ui, "bits", 110.0, now.depth_label().into(), &|a, b| (a.bits, a.float) == (b.bits, b.float), &|f| f.depth_label().into());
            choose(ui, "rate", 90.0, rate_label(now.rate), &|a, b| a.rate == b.rate, &|f| rate_label(f.rate));
            choose(ui, "channels", 60.0, format!("{} ch", now.channels), &|a, b| a.channels == b.channels, &|f| format!("{} ch", f.channels));
            if let Some(f) = new {
                set.format = Some(f);
            }
        });
        let note = match support {
            Some(Err(e)) => e.clone(),
            Some(Ok(s)) if s.list.is_empty() && set.mode != Mode::Shared => tf!("Windows の設定の形式で録音します: {}", s.refused.as_deref().unwrap_or(tr!("デバイスが受け付ける形式が見つかりません"))),
            _ => String::new(),
        };
        if !note.is_empty() {
            ui.add(egui::Label::new(RichText::new(note).small().weak()).wrap());
        }
    }

    /// 自己テスト: 決めたプルダウンを開いておく（プルダウンを置く所で呼ぶ）
    fn open(&self, ui: &egui::Ui, id: &str) {
        if self.peek == id {
            egui::Popup::open_id(ui.ctx(), ui.make_persistent_id(egui::IdSalt::new(id)).with("popup"));
        }
    }

    pub fn meters(&self, ui: &mut egui::Ui) {
        let pal = Pal::of(ui);
        let n = self.bars.len().max(1);
        let h = (34.0 / n as f32).clamp(6.0, 16.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h * n as f32 + 2.0 * (n - 1) as f32 + 14.0), Sense::hover());
        let p = ui.painter_at(rect);
        for (i, b) in self.bars.iter().enumerate() {
            let r = egui::Rect::from_min_size(pos2(rect.left(), rect.top() + i as f32 * (h + 2.0)), vec2(rect.width(), h));
            p.rect_filled(r, 0.0, pal.gray(24));
            // -12 dB まで緑、-3 dB まで黄、その上は赤
            for (a, z, col) in [(-60.0, -12.0, Color32::from_rgb(70, 190, 110)), (-12.0, -3.0, Color32::from_rgb(225, 190, 60)), (-3.0, 0.0, RED)] {
                let (a, z) = (scale(a), scale(z).min(scale(20.0 * b.now.max(1e-9).log10())));
                if z > a {
                    p.rect_filled(egui::Rect::from_min_max(pos2(r.left() + r.width() * a, r.top()), pos2(r.left() + r.width() * z, r.bottom())), 0.0, col);
                }
            }
            let k = scale(20.0 * b.top.max(1e-9).log10());
            if k > 0.0 {
                let x = (r.left() + r.width() * k - 3.0).max(r.left());
                p.rect_filled(egui::Rect::from_min_size(pos2(x, r.top()), vec2(3.0, h)), 0.0, if b.top >= 0.999 { RED } else { pal.gray(200) });
            }
        }
        for d in [-60, -48, -36, -24, -18, -12, -6, -3, 0] {
            let align = if d == 0 { egui::Align2::RIGHT_BOTTOM } else if d == -60 { egui::Align2::LEFT_BOTTOM } else { egui::Align2::CENTER_BOTTOM };
            p.text(pos2(rect.left() + rect.width() * scale(d as f32), rect.bottom()), align, d.to_string(), egui::FontId::proportional(10.0), pal.text_weak());
        }
    }

    /// 機器の遅れを測る窓。`before` は、測り始める直前に呼ぶ（同じ機器を使っているものを閉じる）
    pub fn measuring(&mut self, ctx: &egui::Context, volume: f32, before: &mut dyn FnMut()) {
        let Some(m) = self.measure.as_ref().filter(|m| !m.leave) else { return };
        let (going, result) = (m.job.is_some(), m.result.clone());
        let (mut go, mut close) = (false, false);
        let r = egui::Modal::new(egui::Id::unique("measure")).show(ctx, |ui| {
            ui.set_width(430.0);
            ui.label(RichText::new(tr!("機器の遅れを測る")).strong());
            ui.add_space(4.0);
            ui.label(tr!("ヘッドホンの片方を、マイクのすぐ近くに置いてください (スピーカーで聞くなら、そのままで)。短い音を 8 回鳴らして、マイクに届くまでの遅れを測ります。4 秒ほどです"));
            ui.label(RichText::new(tf!("入力: {}", self.name())).weak());
            ui.label(RichText::new(tf!("流す先: {}", self.output_name())).weak());
            ui.add_space(6.0);
            match &result {
                _ if going => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr!("測っています..."));
                    });
                }
                Some(Ok(m)) => {
                    ui.label(RichText::new(tf!("遅れは {:.1} ms でした。次の録音から、この分をそろえます", m.secs * 1000.0)).color(Pal::of(ui).ok()));
                }
                Some(Err(e)) => {
                    ui.label(RichText::new(e).color(Pal::of(ui).err()));
                }
                None => {}
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let t = if result.is_some() { tr!("もう一度測る") } else { tr!("測る") };
                go = ui.add_enabled(!going, primary_button(ui, t)).clicked();
                close = ui.button(if going { tr!("キャンセル") } else { tr!("閉じる") }).clicked();
            });
        });
        if go {
            before();
            self.start_measure(ctx, volume);
        } else if close || r.should_close() {
            // 測っている途中なら、測っているスレッドが機器を離すまで待ってから、いつもの出力と、音の大きさを見る方に戻る（`tick`）
            if let Some(m) = self.measure.as_mut().filter(|m| m.job.is_some()) {
                m.stop.store(true, Ordering::Relaxed);
                m.leave = true;
                return;
            }
            self.measure = None;
            if self.watch.is_none() && self.opening.is_none() {
                let d = self.device().to_string();
                self.opening = Some(behind(ctx, move || Watch::open(&d)));
            }
        }
    }
}

/// つながっていない機器の、画面に出す名前
pub fn lost(name: &str) -> String {
    tf!("{} (つながっていません)", if name.is_empty() { tr!("選んだ機器") } else { name })
}

/// トラックで選んだマイクに当たる機器。ID がなければ（別の PC や、別の差し込み口）、同じ名前のもの
pub fn find<'a>(list: &'a [DeviceInfo], m: &Mic) -> Option<&'a DeviceInfo> {
    list.iter().find(|d| !m.id.is_empty() && d.id == m.id).or_else(|| list.iter().find(|d| !m.id.is_empty() && d.name == m.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// トラックのマイクは、設定より先に使う。別の PC では、同じ名前のもの。外すと、設定のものに戻る
    #[test]
    fn a_track_can_have_its_own_microphone() {
        let mut g = Gear::new(Set { device: "{b}".into(), only: Some(0), ..Default::default() }, true);
        g.devices = [("{a}", "マイク"), ("{b}", "ヘッドセット")].map(|(i, n)| DeviceInfo { id: i.into(), name: n.into() }).to_vec();
        g.default_name = "マイク".into();
        let mic = |id: &str, name: &str| Mic { id: id.into(), name: name.into(), only: Some(1) };
        assert_eq!((g.device(), g.only(), g.name(), g.there()), ("{b}", Some(0), "ヘッドセット", true));
        assert!(g.use_mic(Some(&mic("{a}", "前の名前"))));
        assert_eq!((g.device(), g.only(), g.name(), g.there()), ("{a}", Some(1), "マイク", true));
        assert!(!g.use_mic(Some(&mic("{x}", "マイク"))) && g.device() == "{a}");
        // つながっていないもの
        assert!(g.use_mic(Some(&mic("{x}", "外したマイク"))) && !g.there() && g.name().is_empty() && g.lost_name().contains("外したマイク"));
        // OS の既定
        assert!(g.use_mic(Some(&Mic::default())) && g.device().is_empty() && g.there() && g.name() == "マイク" && g.only().is_none());
        assert!(g.use_mic(None) && g.device() == "{b}");
        assert_eq!(g.set.only, Some(0));
    }

    /// 設定で選んだ入力が外れていても、黙って既定のものに替えない。つなぎ直すと、そのまま使える
    #[test]
    fn a_chosen_input_is_never_swapped_silently() {
        let list = |v: &[(&str, &str)]| v.iter().map(|(i, n)| DeviceInfo { id: (*i).into(), name: (*n).into() }).collect::<Vec<_>>();
        let mut g = Gear::new(Set { device: "{b}".into(), only: Some(1), ..Default::default() }, true);
        assert!(!g.there());
        // 名前は、見つかったときに覚える
        g.found(list(&[("{a}", "内蔵"), ("{b}", "インターフェース")]), "内蔵".into());
        assert_eq!((g.there(), g.missing(), g.set.name.as_str()), (true, None, "インターフェース"));
        g.found(list(&[("{a}", "内蔵")]), "内蔵".into());
        assert_eq!((g.device(), g.only(), g.there(), g.name()), ("{b}", Some(1), false, ""));
        assert!(g.missing().unwrap().contains("インターフェース") && g.lost_name().contains("インターフェース"));
        // 別の差し込み口
        g.found(list(&[("{a}", "内蔵"), ("{c}", "インターフェース")]), "内蔵".into());
        assert_eq!((g.device(), g.there(), g.missing()), ("{c}", true, None));
        // 既定のものを選べば、いつでもある
        g.keep(Set { device: String::new(), ..g.set.clone() });
        assert_eq!((g.set.name.as_str(), g.there(), g.name()), ("", true, "内蔵"));
        // 名前を覚える前の設定
        let mut g = Gear::new(Set { device: "{x}".into(), ..Default::default() }, true);
        g.found(list(&[("{a}", "内蔵")]), "内蔵".into());
        assert!(g.missing().is_some() && !g.lost_name().is_empty() && g.device() == "{x}");
    }

    /// 32-bit float で録るときは、FLAC を選んであっても WavPack にする。整数の形式に戻せば、FLAC に戻る
    #[test]
    fn flac_is_only_for_integers() {
        let mut g = Gear::new(Set { kind: Kind::Flac, ..Default::default() }, true);
        g.sample();
        let mut see = |mode| {
            g.set.mode = mode;
            let f = g.file_format().unwrap();
            (g.kind(), f.bits, f.float)
        };
        assert_eq!(see(Mode::Auto), (Kind::Flac, 24, false));
        assert_eq!(see(Mode::Shared), (Kind::Wavpack, 32, true));
        assert_eq!(see(Mode::Top), (Kind::Flac, 24, false));
        g.set.mode = Mode::Shared;
        for k in [Kind::Wav, Kind::Aiff, Kind::Wavpack] {
            g.set.kind = k;
            assert_eq!(g.kind(), k);
        }
    }

    #[test]
    pub fn changing_one_field_keeps_the_others_when_it_can() {
        let f = |bits, rate, channels| Format { rate, channels, bits, float: false };
        let list = [f(24, 192000, 2), f(24, 96000, 2), f(24, 48000, 2), f(16, 48000, 2), f(16, 44100, 2), f(16, 48000, 1)];
        let bits = |b| move |x: &Format| x.bits == b;
        assert_eq!(nearest(&list, f(24, 48000, 2), bits(16)), Some(f(16, 48000, 2)));
        // 16-bit では 192 kHz がないので、その中のいちばん上
        assert_eq!(nearest(&list, f(24, 192000, 2), bits(16)), Some(f(16, 48000, 2)));
        assert_eq!(nearest(&list, f(16, 44100, 2), bits(24)), Some(f(24, 192000, 2)));
        assert_eq!(nearest(&list, f(24, 96000, 2), |x| x.channels == 1), Some(f(16, 48000, 1)));
        assert_eq!(nearest(&list, f(24, 96000, 2), |x| x.channels == 8), None);
    }
}

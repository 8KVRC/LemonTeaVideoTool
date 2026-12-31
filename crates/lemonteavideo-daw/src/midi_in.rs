//! MIDI キーボードやパッドで弾く。
//!
//! 届いたものは、機器のスレッドから、音を作るスレッドへ直接渡す（`player::Hands`。画面の描き直しを待つと、遅れるので）。
//! 弾く先は、選んでいる楽器のトラック。画面・録るほう（`midi_rec`）・スライサーの映像には、届いた時刻と一緒に溜めておいて、毎フレーム渡す（`tick`）。
//!
//! 後ろにあるときも鳴らす（楽譜や動画を、ほかの窓で見ながら弾けるように）。ただし、動画編集が前に出ている間は、そちらのもの（`theirs`）。

use crate::player::Hands;
use crate::view::Cx;
use eframe::egui;
use lemonteavideo_i18n::tr;
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_media::midi::{Hub, Message, Settings, State, What};
use lemonteavideo_song::Song;
use lemonteavideo_song::model::TrackKind;
use lemonteavideo_sound::event::Kind;
use lemonteavideo_ui::midi::{Front, front};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 弾いた音の番号の始まり（曲の音符・試しに鳴らす音と重ならない）
const FIRST: u32 = 0xE000_0000;
/// 弾いたことのある機器の名前（設定）
const KNOWN: &str = "midi_played";
/// 弾いたこと
#[derive(Clone, Debug, PartialEq)]
pub struct Played {
    /// 届いた時刻（`clock::ticks`）
    pub at: i64,
    pub what: What,
    /// 鳴らしたトラックと、音の番号（弾く先がなければ None。つまみなどでは、番号は 0）
    pub to: Option<(String, u32)>,
}

/// 押している鍵
#[derive(Clone, Debug, PartialEq)]
pub struct Down {
    pub track: String,
    pub note: u32,
    pub key: u8,
    pub vel: u8,
    pub at: i64,
}

/// 画面に出すもの
#[derive(Default)]
pub struct Look {
    /// 押している鍵（弾いた順）
    pub down: Vec<Down>,
    /// 今のフレームで届いたもの
    pub fresh: Vec<Played>,
    /// 弾ける機器がつながっている
    pub ready: bool,
    /// ステップ入力（止めたまま、弾いた音符を 1 つずつ並べる。`midi_rec::Steps`）
    pub step: bool,
}

impl Look {
    /// `track` の鍵 `key` を押しているか
    pub fn holds(&self, track: &str, key: u8) -> bool {
        self.down.iter().any(|d| d.key == key && d.track == track)
    }
}

/// 機器のスレッドと、画面の間
struct Route {
    hands: Mutex<Hands>,
    state: Mutex<Way>,
    ctx: egui::Context,
}

#[derive(Default)]
struct Way {
    /// 弾く先のトラック
    to: Option<String>,
    /// 押している鍵の、鳴らしているトラックと番号（弾く先を替えても、押したときのトラックで離す）
    held: HashMap<(String, u8, u8), (String, u32)>,
    count: u32,
    seen: Vec<Played>,
    /// 最後に届いた機器
    last: Option<String>,
    /// 弾いたことのある機器の名前と、増えたか
    known: BTreeSet<String>,
    grown: bool,
    /// 録っている間は、どの窓が前でも受け取る
    keep: bool,
    /// 窓をしまっている（流していれば、しまっていないものとする）
    hidden: bool,
}

impl Route {
    /// 動画編集が前に出ているので、弾いたものは、そちらのもの（アングルの切り替えなど）
    fn theirs(&self) -> bool {
        !self.state.lock().unwrap().keep && front(&self.ctx) == Front::Editor
    }

    /// 機器を、ほかのアプリに譲ってよい
    fn away(&self) -> bool {
        self.theirs() || self.state.lock().unwrap().hidden
    }

    fn told(&self, device: &str, m: Message) {
        // （離したことは、いつでも受け取る）
        if !matches!(m.what, What::Off { .. }) && self.theirs() {
            return;
        }
        let hands = self.hands.lock().unwrap().clone();
        let mut w = self.state.lock().unwrap();
        let part = |v: u8| v as f32 / 127.0;
        let mut to = None;
        match m.what {
            What::On { key, vel } => {
                if !w.known.contains(device) {
                    w.grown = w.known.insert(device.into());
                }
                let id = (device.to_string(), m.channel, key);
                // 離したことが届いていないもの
                if let Some((t, note)) = w.held.remove(&id) {
                    hands.play(&t, Kind::Off { note, key });
                }
                if let Some(t) = w.to.clone() {
                    w.count = (w.count + 1) % 0x100_0000;
                    let note = FIRST + w.count;
                    hands.play(&t, Kind::press(note, key, part(vel)));
                    w.held.insert(id, (t.clone(), note));
                    to = Some((t, note));
                }
            }
            What::Off { key } => {
                if let Some((t, note)) = w.held.remove(&(device.to_string(), m.channel, key)) {
                    hands.play(&t, Kind::Off { note, key });
                    to = Some((t, note));
                }
            }
            What::Cc { .. } | What::Bend(_) | What::Pressure(_) => {
                let k = match m.what {
                    What::Cc { cc, value } => Kind::Cc { cc, value: part(value) },
                    What::Bend(v) => Kind::Bend(v),
                    What::Pressure(v) => Kind::Pressure(part(v)),
                    _ => return,
                };
                if let Some(t) = w.to.clone() {
                    hands.play(&t, k);
                    to = Some((t, 0));
                }
            }
            What::Program(_) => {}
        }
        w.seen.push(Played { at: m.at, what: m.what, to });
        w.last = Some(device.to_string());
        drop(w);
        self.ctx.request_repaint();
    }
}

pub struct MidiIn {
    test: bool,
    hub: Option<Hub>,
    pub set: Settings,
    route: Arc<Route>,
    /// 最後に届いた機器と時刻（下の行の名前を光らせる）
    pub last: Option<(String, Instant)>,
    /// 弾く先がないことを、知らせた時刻
    told: Option<Instant>,
}

impl MidiIn {
    /// `test` なら、機器を開かない
    pub fn new(ctx: &egui::Context, hands: Hands, test: bool) -> MidiIn {
        let set = if test { Settings::default() } else { Settings::load() };
        let known = read_setting(KNOWN).filter(|_| !test).and_then(|v| Some(v.as_array()?.iter().filter_map(|n| n.as_str().map(String::from)).collect())).unwrap_or_default();
        let route = Arc::new(Route { hands: Mutex::new(hands), state: Mutex::new(Way { known, ..Default::default() }), ctx: ctx.clone() });
        let mut m = MidiIn { test, hub: None, set, route, last: None, told: None };
        if !test {
            m.open();
        }
        m
    }

    /// 機器を開き始める（自己テストでは、偽の機器を使うときに）
    pub fn open(&mut self) {
        if self.hub.is_some() {
            return;
        }
        let (told, away, ctx) = (self.route.clone(), self.route.clone(), self.route.ctx.clone());
        self.hub = Some(Hub::new(self.set.clone(), Arc::new(move |d, m| told.told(d, m)), move || ctx.request_repaint(), move || away.away()));
    }

    /// つながっている機器と、その様子
    pub fn devices(&self) -> Vec<(String, State)> {
        self.hub.as_ref().map(Hub::devices).unwrap_or_default()
    }

    /// 弾ける機器があるか
    pub fn ready(&self) -> bool {
        self.devices().iter().any(|d| d.1 == State::On)
    }

    /// 弾いたことのある機器があるか（鍵盤をつないでいない、オーディオインターフェースの MIDI の端子などを除く）
    pub fn known(&self) -> bool {
        let devices = self.devices();
        let w = self.route.state.lock().unwrap();
        devices.iter().any(|d| d.1 == State::On && w.known.contains(&d.0))
    }

    pub fn change(&mut self, set: Settings) {
        self.set = set;
        self.set.save();
        if let Some(h) = &self.hub {
            h.set(self.set.clone());
        }
    }

    /// 毎フレーム: 弾く先を決めて、届いたものを `cx.view.midi` に入れる。`keep` は、録っているか
    pub fn tick(&mut self, ctx: &egui::Context, cx: &mut Cx, keep: bool) {
        *self.route.hands.lock().unwrap() = cx.player.hands();
        let to = goal(ctx, cx);
        let (fresh, last, known) = {
            let mut w = self.route.state.lock().unwrap();
            (w.to, w.keep) = (to, keep);
            let grown = std::mem::take(&mut w.grown);
            (std::mem::take(&mut w.seen), w.last.take(), grown.then(|| w.known.clone()))
        };
        if let Some(k) = known.filter(|_| !self.test) {
            write_setting(KNOWN, k.into_iter().collect());
        }
        if let Some(d) = last {
            self.last = Some((d, Instant::now()));
        }
        let ready = self.ready();
        let look = &mut cx.view.midi;
        look.ready = ready;
        for p in &fresh {
            match (&p.what, &p.to) {
                (What::On { key, vel }, Some((t, note))) => look.down.push(Down { track: t.clone(), note: *note, key: *key, vel: *vel, at: p.at }),
                (What::Off { .. }, Some((_, note))) => look.down.retain(|d| d.note != *note),
                _ => {}
            }
        }
        let lost = fresh.iter().any(|p| matches!(p.what, What::On { .. }) && p.to.is_none());
        look.fresh = fresh;
        if lost && self.told.is_none_or(|t| t.elapsed().as_secs() > 5) {
            self.told = Some(Instant::now());
            cx.say(tr!("MIDI キーボードで鳴らすには、楽器のトラックを選んでください"));
        }
    }

    /// 窓をしまっているか（しまっている間は描かれないので、`tick` とは別に、毎フレーム）
    pub fn hide(&self, on: bool) {
        self.route.state.lock().unwrap().hidden = on;
    }
}

/// 弾く先: 弾いて録っていれば、そのトラック。スライサーの窓を使っていれば、そのトラック。ステップ入力なら、ピアノロールで開いているクリップのトラック。
/// でなければ、選んでいる楽器のトラック。なければ、下の画面で開いているクリップのトラック
fn goal(ctx: &egui::Context, cx: &Cx) -> Option<String> {
    let song = cx.doc.song();
    if let Some(l) = cx.view.rec.live.as_ref().filter(|l| l.notes) {
        return Some(l.track.clone());
    }
    let front = |id: &str| ctx.input(|i| i.raw.viewports.get(&egui::ViewportId::from_hash_of(id)).is_some_and(|v| v.focused == Some(true)));
    if let Some(t) = cx.view.slicer.track.clone().filter(|t| plays(song, t) && front("daw-slicer")) {
        return Some(t);
    }
    let picked = cx.doc.track.clone().filter(|t| plays(song, t));
    let opened = cx.doc.opened().map(|o| o.0.id.clone()).filter(|t| plays(song, t));
    if cx.view.midi.step { opened.or(picked) } else { picked.or(opened) }
}

/// 音符で鳴るトラックか
pub fn plays(song: &Song, track: &str) -> bool {
    song.track(track).is_some_and(|t| t.kind == TrackKind::Notes)
}

/// 時刻 `at` から、今までの長さ（秒）
pub fn since(at: i64) -> f64 {
    (ticks() - at) as f64 / 1e7
}

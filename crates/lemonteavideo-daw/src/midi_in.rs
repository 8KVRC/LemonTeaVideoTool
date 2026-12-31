//! MIDI キーボードやパッドで弾く。
//!
//! 届いたものは、機器のスレッドから、音を作るスレッドへ直接渡す（`player::Hands`。画面の描き直しを待つと、遅れるので）。
//! 弾く先は、選んでいる楽器のトラック。画面・録るほう（`midi_rec`）・スライサーの映像には、届いた時刻と一緒に溜めておいて、毎フレーム渡す（`tick`）。
//!
//! 後ろにあるときも鳴らす（楽譜や動画を、ほかの窓で見ながら弾けるように）。ただし、動画編集が前に出ている間は、そちらのもの（`theirs`）。

use crate::player::Hands;
use crate::view::{Cx, Pane};
use eframe::egui;
use lemonteavideo_i18n::{nt, tr};
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_media::midi::{Hub, Message, Settings, State, What};
use lemonteavideo_song::Song;
use lemonteavideo_song::model::{Source, Track, TrackKind};
use lemonteavideo_sound::event::{HAND, Kind};
use lemonteavideo_ui::midi::{Front, Sign, front};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// 弾いた音の番号の始まり（試しに鳴らす音・和音は、いちばん後ろの方）
const FIRST: u32 = HAND + 0x4000_0000;
/// ペダルの番号（コントロールチェンジ）
const PEDAL: u8 = 64;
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
    /// ペダルを踏んでいる
    pub pedal: bool,
    /// 弾く先のトラックと、そこに手で送って、今も効いている値（ペダル・ベンド・つまみ）
    pub moved: (Option<String>, Vec<What>),
    /// ステップ入力（止めたまま、弾いた音符を 1 つずつ並べる。`midi_rec::Steps`）
    pub step: bool,
}

impl Look {
    /// `track` の鍵 `key` を押しているか
    pub fn holds(&self, track: &str, key: u8) -> bool {
        self.down.iter().any(|d| d.key == key && d.track == track)
    }

    /// ステップ入力をしているか（ピアノロールが出ているときだけ。見えない所に音符を入れない）
    pub fn stepping(&self, pane: Pane) -> bool {
        self.step && pane == Pane::Roll
    }
}

/// 機器のスレッドと、画面の間
struct Route {
    hands: Mutex<Hands>,
    state: Mutex<Way>,
    ctx: egui::Context,
    /// 自己テスト（ほかのアプリの印を見ない・印を出さない）
    test: bool,
}

#[derive(Default)]
struct Way {
    /// 弾く先のトラック
    to: Option<String>,
    /// 押している鍵の、鳴らしているトラックと番号（弾く先を替えても、押したときのトラックで離す）
    held: HashMap<(String, u8, u8), (String, u32)>,
    /// 弾く先に送った、効き続ける値（`Kind::control` の番号と、最後のもの）。弾く先を替えるとき・譲るときに、戻す
    moved: BTreeMap<u8, What>,
    pedal: bool,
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
    /// 弾く先のトラック（音源を替えたことに気付くため）と、`Player::renewed`
    track: Option<Arc<Track>>,
    renewed: u64,
    /// 最後に前に出た音声編集である印
    latest: Option<Sign>,
}

impl Way {
    /// 弾く先に送った値を戻す（ペダルを踏んだまま・曲げたままにしない）
    fn leave(&mut self, hands: &Hands) {
        let moved = std::mem::take(&mut self.moved);
        if let Some(t) = &self.to {
            moved.into_iter().filter(|(_, w)| known(w)).for_each(|(id, _)| hands.play(t, Kind::Rest(id)));
        }
    }

    /// 弾く先を替える。踏んでいるペダルは、新しい方に
    fn turn(&mut self, hands: &Hands, to: Option<String>) {
        if self.to == to {
            return;
        }
        self.leave(hands);
        self.to = to;
        if let Some(t) = self.to.clone().filter(|_| self.pedal) {
            self.press_pedal(hands, &t);
        }
    }

    fn press_pedal(&mut self, hands: &Hands, to: &str) {
        hands.play(to, Kind::Cc { cc: PEDAL, value: 1.0 });
        self.moved.insert(PEDAL, What::Cc { cc: PEDAL, value: 127 });
    }
}

impl Route {
    /// 動画編集か、もう 1 つの音声編集のものか（アングルの切り替えなど）。自分が録っている間は、いつも自分のもの。
    /// 音声編集をいくつか開いているときは、録っているもの、なければ、最後に前に出たものだけが鳴る
    fn theirs(&self) -> bool {
        // （自己テストの偽の機器は、いつも自分のもの）
        if self.test {
            return false;
        }
        let front = front(&self.ctx);
        let mut w = self.state.lock().unwrap();
        match front {
            _ if w.keep => return false,
            Front::Me if w.latest.is_none() => w.latest = Some(Sign::latest()),
            Front::Song => w.latest = None,
            _ => {}
        }
        matches!(front, Front::Editor | Front::Song) || Sign::is_recording() || w.latest.is_none() && Sign::is_latest()
    }

    /// 機器を、ほかのアプリに譲ってよい（本体をしまっていても、映像の窓やプラグインの画面を前に出していれば、使っている）
    fn away(&self) -> bool {
        let theirs = self.theirs();
        let front = front(&self.ctx);
        let mut w = self.state.lock().unwrap();
        let gone = w.hidden && front != Front::Me;
        if gone {
            // もう 1 つの音声編集が鳴れるように
            w.latest = None;
        }
        theirs || gone
    }

    fn told(&self, device: &str, m: Message) {
        self.heard(device, m, self.theirs());
    }

    /// `theirs` は、前に出ているほかのアプリのものか
    fn heard(&self, device: &str, m: Message, theirs: bool) {
        let hands = self.hands.lock().unwrap().clone();
        let mut w = self.state.lock().unwrap();
        if let What::Cc { cc: PEDAL, value } = m.what {
            w.pedal = value >= 64;
        }
        // （離したことは、いつでも受け取る）
        if theirs && !matches!(m.what, What::Off { .. }) {
            return w.leave(&hands);
        }
        let mut to = None;
        match m.what {
            What::On { key, vel } => {
                if !w.known.contains(device) {
                    w.grown = w.known.insert(device.into());
                }
                let id = (device.to_string(), m.channel, key);
                // 離したことが、まだ届いていないもの（ここで離したことにする）
                if let Some((t, note)) = w.held.remove(&id) {
                    hands.play(&t, Kind::Off { note, key });
                    w.seen.push(Played { at: m.at, what: What::Off { key }, to: Some((t, note)) });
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
                let Some(k) = kind(&m.what) else { return };
                if let Some(t) = w.to.clone() {
                    hands.play(&t, k);
                    // （バンク・音源の決まりを変える番号は、戻すと、かえって変わってしまう）
                    w.moved.extend(k.control().filter(|id| !setup(*id)).map(|id| (id, m.what)));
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
    route: Arc<Route>,
    /// 最後に届いた機器と時刻（下の行の名前を光らせる）
    pub last: Option<(String, Instant)>,
    /// 弾く先がないことを、知らせた時刻
    told: Option<Instant>,
    /// 弾いたものを録っている間の、動画編集への印
    sign: Option<Sign>,
    /// 鍵を使っている印（もう 1 つ開いた音声編集への）
    keys: Option<Sign>,
}

impl MidiIn {
    /// `test` なら、機器を開かない
    pub fn new(ctx: &egui::Context, hands: Hands, test: bool) -> MidiIn {
        let known = read_setting(KNOWN).filter(|_| !test).and_then(|v| Some(v.as_array()?.iter().filter_map(|n| n.as_str().map(String::from)).collect())).unwrap_or_default();
        let route = Arc::new(Route { hands: Mutex::new(hands), state: Mutex::new(Way { known, ..Default::default() }), ctx: ctx.clone(), test });
        let mut m = MidiIn { test, hub: None, route, last: None, told: None, sign: None, keys: None };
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
        self.keys = (!self.test).then(Sign::song);
        let (told, away, ctx) = (self.route.clone(), self.route.clone(), self.route.ctx.clone());
        self.hub = Some(Hub::new(self.test.then(Settings::default), Arc::new(move |d, m| told.told(d, m)), move || ctx.request_repaint(), move || away.away()));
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

    /// 弾く先に手で送って、はじめの値と違うつまみ（画面の名前, 値）。曲に入っていないのに効いているので、下の行に出す
    pub fn odd(&self) -> Vec<(&'static str, u8)> {
        let of = |m: &What| {
            let What::Cc { cc, value } = *m else { return None };
            let (name, usual) = match cc {
                PEDAL => return None,
                RESONANCE => (nt!("レゾナンス"), 64.0),
                _ => crate::roll::LANES.iter().find(|l| l.0 == format!("cc{cc}")).map(|l| (l.1, l.4))?,
            };
            (value as f64 != usual).then_some((name, value))
        };
        self.route.state.lock().unwrap().moved.values().filter_map(of).collect()
    }

    /// 手で送った値を、はじめの値に戻す
    pub fn calm(&self) {
        let hands = self.route.hands.lock().unwrap().clone();
        self.route.state.lock().unwrap().leave(&hands);
    }

    pub fn settings(&self) -> Settings {
        self.hub.as_ref().map(Hub::settings).unwrap_or_default()
    }

    pub fn change(&self, set: Settings) {
        if let Some(h) = &self.hub {
            h.change(set);
        }
    }

    /// 毎フレーム: 弾く先を決めて、届いたものを `cx.view.midi` に入れる。`keep` は、弾いたものを録っているか
    pub fn tick(&mut self, ctx: &egui::Context, cx: &mut Cx, keep: bool) {
        // （録り始めは、印を出す前に。録り終わりは、印を消してから。自分の印を見て、ほかのもののと思わないように）
        if keep {
            self.route.state.lock().unwrap().keep = true;
        }
        if keep != self.sign.is_some() && !self.test {
            self.sign = keep.then(Sign::recording);
        }
        let hands = cx.player.hands();
        *self.route.hands.lock().unwrap() = hands.clone();
        let (to, song) = (goal(ctx, cx), cx.doc.song().clone());
        let (fresh, last, known, pedal, moved) = {
            let mut w = self.route.state.lock().unwrap();
            // 別の曲を開いた・音源を替えた: 送った値は、音源の側で、はじめの値に戻っている（踏んでいるペダルは、もう一度送る）
            let track = to.as_ref().and_then(|t| song.tracks.iter().find(|x| x.id == *t)).cloned();
            let made = std::mem::replace(&mut w.renewed, cx.player.renewed()) != cx.player.renewed();
            if made || w.to == to && !w.track.iter().zip(&track).all(|(a, b)| Arc::ptr_eq(a, b) || same_voice(&a.source, &b.source)) {
                w.moved.clear();
                if let Some(t) = to.as_ref().filter(|_| w.pedal && w.to == to) {
                    w.press_pedal(&hands, t);
                }
            }
            w.track = track;
            w.turn(&hands, to);
            w.keep = keep;
            let grown = std::mem::take(&mut w.grown);
            (std::mem::take(&mut w.seen), w.last.take(), grown.then(|| w.known.clone()), w.pedal, (w.to.clone(), w.moved.values().copied().collect()))
        };
        if let Some(k) = known.filter(|_| !self.test) {
            write_setting(KNOWN, k.into_iter().collect());
        }
        if let Some(d) = last {
            self.last = Some((d, Instant::now()));
        }
        let ready = self.ready();
        let look = &mut cx.view.midi;
        (look.ready, look.pedal, look.moved) = (ready, pedal, moved);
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

    /// 画面（閉じるときに、残りを受け取るため）
    pub fn ctx(&self) -> egui::Context {
        self.route.ctx.clone()
    }

    /// 窓をしまって、曲を止めているか（しまっている間は描かれないので、`tick` とは別に、毎フレーム）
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
    if cx.view.midi.stepping(cx.view.pane) { opened.or(picked) } else { picked.or(opened) }
}

/// 内蔵のシンセのフィルターのレゾナンス（CC71）
const RESONANCE: u8 = 71;

/// 音源を `a` から `b` に替えても、鳴らしているものが続くか（`sound::engine` の `set_song` と同じ分け方）
fn same_voice(a: &Source, b: &Source) -> bool {
    match (a, b) {
        (Source::Synth { preset: a, .. }, Source::Synth { preset: b, .. }) => a == b,
        (Source::Plugin { plugin: a }, Source::Plugin { plugin: b }) => a.id == b.id,
        (Source::Slicer { .. }, Source::Slicer { .. }) => true,
        _ => a == b,
    }
}

/// はじめの値に戻してよいもの（音色などに割り当てて使うつまみは、はじめの値が分からない。戻すと、作った音が変わってしまう）
fn known(w: &What) -> bool {
    match *w {
        What::Cc { cc, .. } => matches!(cc, 1 | 7 | 10 | 11 | PEDAL | 66 | 67 | 69 | RESONANCE | 74),
        What::Bend(_) | What::Pressure(_) => true,
        _ => false,
    }
}

fn part(v: u8) -> f32 {
    v as f32 / 127.0
}

/// 音源に送る形（音符のほか）
pub fn kind(w: &What) -> Option<Kind> {
    Some(match *w {
        What::Cc { cc, value } => Kind::Cc { cc, value: part(value) },
        What::Bend(v) => Kind::Bend(v),
        What::Pressure(v) => Kind::Pressure(part(v)),
        _ => return None,
    })
}

/// 音色のバンクや、ベンドの幅などの決まりを変えるコントロールチェンジか（鍵盤が、つないだときなどに送る。動きではないので、戻しも録りもしない）
pub fn setup(cc: u8) -> bool {
    matches!(cc, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
}

/// 音符で鳴るトラックか
pub fn plays(song: &Song, track: &str) -> bool {
    song.track(track).is_some_and(|t| t.kind == TrackKind::Notes)
}

/// 時刻 `at` から、今までの長さ（秒）
pub fn since(at: i64) -> f64 {
    (ticks() - at) as f64 / 1e7
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use lemonteavideo_song::edit::Op;
    use std::time::Duration;

    /// 2 つのトラックのある曲と、弾く部品（機器は開かない）
    fn stage() -> (MidiIn, Cx, [String; 2]) {
        let mut doc = Doc::new(Song::default(), None);
        let organ = || Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() };
        let t = [doc.add_track(organ()).unwrap(), doc.add_track(organ()).unwrap()];
        doc.track = Some(t[0].clone());
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let ctx = egui::Context::default();
        let mut m = MidiIn::new(&ctx, player.hands(), true);
        let mut cx = Cx::new(doc, player);
        m.tick(&ctx, &mut cx, false);
        (m, cx, t)
    }

    fn send(m: &MidiIn, what: What) {
        m.route.heard("keys", Message { at: ticks(), channel: 0, what }, false);
    }

    /// トラックの、今の音の大きさ
    fn loud(cx: &Cx, t: &str) -> f32 {
        let read = || cx.player.info().meters.get(t).map_or(0.0, |m| m.take()[0]);
        read();
        std::thread::sleep(Duration::from_millis(120));
        read()
    }

    /// 鳴っているか・止まったか（混んでいる PC でも確かめられるように、しばらく待つ）
    fn rings(cx: &Cx, t: &str) -> bool {
        (0..30).any(|_| loud(cx, t) > 0.05)
    }

    fn hushed(cx: &Cx, t: &str) -> bool {
        (0..30).any(|_| loud(cx, t) < 0.01)
    }

    fn on(key: u8) -> What {
        What::On { key, vel: 100 }
    }

    /// ペダルを踏んだまま弾く先を替えても、前のトラックで鳴り続けない。踏んでいるペダルは、新しい方で効く
    #[test]
    fn the_pedal_does_not_stay_behind() {
        let (mut m, mut cx, t) = stage();
        let ctx = egui::Context::default();
        send(&m, What::Cc { cc: 64, value: 127 });
        send(&m, on(60));
        send(&m, What::Off { key: 60 });
        assert!(rings(&cx, &t[0]), "ペダルで伸びる");
        cx.doc.track = Some(t[1].clone());
        m.tick(&ctx, &mut cx, false);
        std::thread::sleep(Duration::from_millis(300));
        assert!(hushed(&cx, &t[0]), "前のトラックは止まる");
        send(&m, on(64));
        send(&m, What::Off { key: 64 });
        assert!(rings(&cx, &t[1]), "新しい方で効く");
        // 動画編集に移ってから離しても、止まる（鍵を離したことは届く）
        send(&m, on(67));
        m.route.heard("keys", Message { at: 0, channel: 0, what: What::Cc { cc: 64, value: 0 } }, true);
        m.route.heard("keys", Message { at: 0, channel: 0, what: on(72) }, true);
        m.route.heard("keys", Message { at: 0, channel: 0, what: What::Off { key: 67 } }, true);
        std::thread::sleep(Duration::from_millis(300));
        assert!(hushed(&cx, &t[1]));
        m.tick(&ctx, &mut cx, false);
        assert!(cx.view.midi.down.is_empty() && !cx.view.midi.pedal);
    }

    /// 下げたままの音量は、下の行に出て、戻せる。音色に割り当てたつまみは出さない
    #[test]
    fn lowered_knobs_are_shown() {
        let (mut m, mut cx, _) = stage();
        let ctx = egui::Context::default();
        [What::Cc { cc: 7, value: 64 }, What::Cc { cc: 11, value: 127 }, What::Cc { cc: 21, value: 9 }, What::Cc { cc: PEDAL, value: 127 }].into_iter().for_each(|w| send(&m, w));
        m.tick(&ctx, &mut cx, false);
        assert_eq!(m.odd().iter().map(|o| o.1).collect::<Vec<_>>(), [64]);
        m.calm();
        assert!(m.odd().is_empty() && !known(&What::Cc { cc: 21, value: 9 }));
        // 音源を替えると、音源の側で、はじめの値に戻る。値だけを変えたときは、続く
        let knob = |m: &MidiIn| send(m, What::Cc { cc: 71, value: 9 });
        knob(&m);
        m.tick(&ctx, &mut cx, false);
        assert_eq!(m.odd().iter().map(|o| o.1).collect::<Vec<_>>(), [9]);
        let id = cx.doc.track.clone().unwrap();
        for (preset, left) in [("organ", 1), ("lead", 0)] {
            let track = cx.doc.song().track(&id).unwrap().clone();
            let values = [("mix".to_string(), 0.3)].into_iter().collect();
            cx.doc.apply(Op::SetTrack { id: track.id.clone(), name: None, color: None, source: Some(Source::Synth { preset: preset.into(), values }), fixed: None, index: None });
            m.tick(&ctx, &mut cx, false);
            assert_eq!(m.odd().len(), left, "{preset}");
        }
        // 別の曲（トラックの番号も音源も同じ）
        knob(&m);
        m.tick(&ctx, &mut cx, false);
        assert_eq!(m.odd().len(), 1);
        let doc = Doc::new(Song::clone(cx.doc.song()), None);
        cx.swap(doc);
        cx.doc.track = Some(id);
        m.tick(&ctx, &mut cx, false);
        assert!(m.odd().is_empty());
    }

    /// 試しの音を鳴らしたまま、止める・移る・別の曲を開いても、鳴り続けない
    #[test]
    fn a_try_is_stopped_with_the_song() {
        let (_m, mut cx, t) = stage();
        let ring = |cx: &mut Cx| {
            cx.touch_for(&t[0], 60, 100, 20.0);
            cx.strum(&t[1], vec![(vec![60, 64], 20.0)]);
            cx.tick();
            assert!(rings(cx, &t[0]) && rings(cx, &t[1]));
        };
        let still = |cx: &Cx, what: &str| {
            assert!(hushed(cx, &t[0]) && hushed(cx, &t[1]), "{what}");
        };
        ring(&mut cx);
        cx.play(false);
        still(&cx, "止める");
        ring(&mut cx);
        cx.seek(0.0);
        still(&cx, "移る");
        ring(&mut cx);
        let song = cx.doc.song().as_ref().clone();
        cx.swap(Doc::new(song, None));
        still(&cx, "別の曲");
    }

    /// 離す前に同じ鍵がもう一度届いたら、前の音を離したことも伝える。替える前に押した鍵は、押したトラックで離す
    #[test]
    fn every_press_is_let_go() {
        let (mut m, mut cx, t) = stage();
        let ctx = egui::Context::default();
        [on(36), on(36), What::Off { key: 36 }, What::Off { key: 36 }].into_iter().for_each(|w| send(&m, w));
        m.tick(&ctx, &mut cx, false);
        let note = |p: &Played| p.to.as_ref().map_or(0, |t| t.1);
        let f = &cx.view.midi.fresh;
        assert_eq!(f.iter().map(|p| matches!(p.what, What::On { .. })).collect::<Vec<_>>(), [true, false, true, false, false]);
        assert!(note(&f[0]) == note(&f[1]) && note(&f[2]) == note(&f[3]) && f[4].to.is_none() && cx.view.midi.down.is_empty());
        send(&m, on(40));
        cx.doc.track = Some(t[1].clone());
        m.tick(&ctx, &mut cx, false);
        assert!(cx.view.midi.holds(&t[0], 40));
        send(&m, What::Off { key: 40 });
        m.tick(&ctx, &mut cx, false);
        assert_eq!(cx.view.midi.fresh[0].to.as_ref().unwrap().0, t[0]);
        assert!(m.known() == m.ready() && cx.view.midi.down.is_empty());
    }
}

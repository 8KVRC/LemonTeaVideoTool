//! MIDI キーボードやパッドでの操作: マルチカメラのアングルの切り替えと、再生・マーカーなど。
//!
//! - アングル: 「アングル 1 の鍵」から、右隣へ順に割り当てる（`Map::angle`）。決めていなければ、マルチカメラの上で最初に押した鍵がアングル 1 になる。
//!   数字のキーと同じ `Doc::switch_angle` で切り替えるが、切り替える所は、機器に届いた時刻から求める（画面の描き直しを待った分だけ遅れない）
//! - ほかの操作（`Act`）: 1 つずつ、鍵かボタンを決める（環境設定で「押して決める」）
//!
//! キーボードのキーと同じく、この窓が前に出ているときだけ効く（音声編集で弾いている間に、後ろで切り替わらないように）。
//!
//! 機器の設定（使うもの）は、音声編集と共通（`lemonteavideo_media::midi::Settings`）。割り当て（`Map`）は、動画編集だけのもの。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_media::midi::{Hub, Message, Settings, State, What};
use lemonteavideo_song::theory;
use lemonteavideo_ui::midi::{Front, front};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

const KEY: &str = "midi_editor";

/// 鍵やボタンに割り当てられる操作
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Play,
    Start,
    Back,
    Forward,
    Marker,
    Split,
    Undo,
    In,
    Out,
}

impl Act {
    pub const ALL: [Act; 9] = [Act::Play, Act::Start, Act::Back, Act::Forward, Act::Marker, Act::Split, Act::Undo, Act::In, Act::Out];

    fn id(self) -> &'static str {
        match self {
            Act::Play => "play",
            Act::Start => "start",
            Act::Back => "back",
            Act::Forward => "forward",
            Act::Marker => "marker",
            Act::Split => "split",
            Act::Undo => "undo",
            Act::In => "in",
            Act::Out => "out",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Act::Play => tr!("再生 / 停止"),
            Act::Start => tr!("先頭へ"),
            Act::Back => tr!("1 秒戻る"),
            Act::Forward => tr!("1 秒進む"),
            Act::Marker => tr!("再生位置にマーカーを追加"),
            Act::Split => tr!("再生位置で分割"),
            Act::Undo => tr!("元に戻す"),
            Act::In => tr!("イン点"),
            Act::Out => tr!("アウト点"),
        }
    }
}

/// 押したもの: 鍵か、ボタン・つまみ（コントロールチェンジの番号）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Key(u8),
    Cc(u8),
}

/// ボタン・つまみの、前の値（機器の名前・チャンネル・番号ごと）
type Before = HashMap<(String, u8, u8), u8>;

impl Trigger {
    /// 届いたものが、押したことなら。ボタンは、値が 64 以上になったとき。
    /// つまみを回し続けても 1 回にして、離したことを知らせないボタン（いつも同じ値が届く）は、押すたびに 1 回にする
    fn of(device: &str, m: &Message, before: &mut Before) -> Option<Trigger> {
        match m.what {
            What::On { key, .. } => Some(Trigger::Key(key)),
            What::Cc { cc, value } => {
                let old = before.insert((device.into(), m.channel, cc), value);
                (value >= 64 && old.is_none_or(|o| o < 64 || o == value)).then_some(Trigger::Cc(cc))
            }
            _ => None,
        }
    }

    fn label(self) -> String {
        match self {
            Trigger::Key(k) => theory::shown(k, false),
            Trigger::Cc(c) => format!("CC {c}"),
        }
    }
}

/// 割り当て
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Map {
    /// 鍵で、マルチカメラのアングルを切り替える
    pub angles: bool,
    /// アングル 1 の鍵（まだ決めていなければ None）
    pub first: Option<u8>,
    /// 白い鍵だけで数える
    pub white: bool,
    pub acts: Vec<(Act, Trigger)>,
}

impl Default for Map {
    fn default() -> Self {
        Map { angles: true, first: None, white: false, acts: Vec::new() }
    }
}

fn is_white(k: u8) -> bool {
    !matches!(k % 12, 1 | 3 | 6 | 8 | 10)
}

impl Map {
    fn load() -> Map {
        Map::from_json(&read_setting(KEY).unwrap_or_default())
    }

    fn from_json(v: &Value) -> Map {
        let n = |v: &Value| v.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n < 128);
        let acts = Act::ALL.into_iter().filter_map(|a| Some((a, n(&v["acts"][a.id()]["key"]).map(Trigger::Key).or(n(&v["acts"][a.id()]["cc"]).map(Trigger::Cc))?))).collect();
        Map { angles: v["angles"].as_bool().unwrap_or(true), first: n(&v["first"]), white: v["white"].as_bool().unwrap_or(false), acts }
    }

    fn to_json(&self) -> Value {
        let acts: BTreeMap<&str, Value> = self.acts.iter().map(|(a, t)| (a.id(), match t { Trigger::Key(k) => json!({"key": k}), Trigger::Cc(c) => json!({"cc": c}) })).collect();
        json!({"angles": self.angles, "first": self.first, "white": self.white, "acts": acts})
    }

    fn act(&self, t: Trigger) -> Option<Act> {
        self.acts.iter().find(|a| a.1 == t).map(|a| a.0)
    }

    /// 操作 `a` を `t` に割り当てる（同じ鍵に決めてあったほかの操作は、外す）
    fn set(&mut self, a: Act, t: Option<Trigger>) {
        self.acts.retain(|x| x.0 != a && Some(x.1) != t);
        self.acts.extend(t.map(|t| (a, t)));
    }

    /// アングルの鍵（アングルの順）
    fn keys(&self) -> impl Iterator<Item = u8> {
        let (first, white) = (self.first.filter(|_| self.angles).unwrap_or(128), self.white);
        (first..128).filter(move |k| !white || is_white(*k))
    }

    /// 鍵 `key` のアングル（0 から）
    fn angle(&self, key: u8) -> Option<usize> {
        self.keys().position(|k| k == key)
    }
}

/// 環境設定で、鍵を押して決めるのを待っているもの
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Learn {
    First,
    Act(Act),
}

#[derive(Default)]
pub struct MidiUi {
    /// 自己テスト: 機器を開かず、保存した割り当てを読まない・書かない
    test: bool,
    hub: Option<Hub>,
    set: Settings,
    pub map: Map,
    /// 押したものと、届いた時刻
    seen: Arc<Mutex<Vec<(Trigger, i64)>>>,
    learn: Option<Learn>,
    /// 最後に押したもの（環境設定に出して、届いているか確かめられるように）
    last: Option<String>,
}

impl MidiUi {
    pub fn new(test: bool) -> MidiUi {
        let (set, map) = if test { Default::default() } else { (Settings::load(), Map::load()) };
        // 音の名前の数え方（真ん中のドを C4 と呼ぶか C3 と呼ぶか）は、音声編集の設定に合わせる
        if !test && let Some(n) = read_setting("daw_middle_c").and_then(|v| v.as_i64()).filter(|n| *n == 3) {
            theory::set_middle(n as i32);
        }
        MidiUi { test, set, map, ..Default::default() }
    }

    /// 機器を開き始める（自己テストでは、偽の機器を使うときに）
    pub fn open(&mut self, ctx: &egui::Context) {
        let (seen, a, b, c) = (self.seen.clone(), ctx.clone(), ctx.clone(), ctx.clone());
        // （自己テストの画面は、見えない所にあって、前に出ない）
        let (before, test) = (Mutex::<Before>::default(), self.test);
        self.hub = Some(Hub::new(
            self.set.clone(),
            Arc::new(move |device, m| {
                if let Some(t) = Trigger::of(device, &m, &mut before.lock().unwrap()) {
                    seen.lock().unwrap().push((t, m.at));
                    a.request_repaint();
                }
            }),
            move || b.request_repaint(),
            move || !test && front(&c) != Front::Me,
        ));
    }

    fn devices(&self) -> Vec<(String, State)> {
        self.hub.as_ref().map(Hub::devices).unwrap_or_default()
    }

    /// アングルの鍵の名前（鍵で切り替えられるときだけ。タイルの名前の横に出す）
    pub fn names(&self, count: usize) -> Vec<String> {
        if self.map.first.is_none() || !self.devices().iter().any(|d| d.1 == State::On) {
            return Vec::new();
        }
        // （ほかの操作に決めた鍵では、切り替わらない）
        self.map.keys().take(count).map(|k| if self.map.act(Trigger::Key(k)).is_none() { theory::shown(k, false) } else { String::new() }).collect()
    }

    /// 毎フレーム: 押されたものを受け取る。環境設定で鍵を決めるのを待っていれば、それに使う。`free` は、操作してよいとき（確認の画面などが出ていない）
    pub fn tick(&mut self, ctx: &egui::Context, free: bool) -> Vec<(Trigger, i64)> {
        if self.hub.is_none() && !self.test {
            self.open(ctx);
        }
        let list = std::mem::take(&mut *self.seen.lock().unwrap());
        if list.is_empty() || !self.test && front(ctx) != Front::Me {
            return Vec::new();
        }
        self.last = list.last().map(|l| l.0.label());
        if let Some(l) = self.learn {
            let hit = list.iter().find_map(|(t, _)| match (l, *t) {
                (Learn::First, Trigger::Key(k)) => Some((Some(k), None)),
                (Learn::First, _) => None,
                (Learn::Act(a), t) => Some((None, Some((a, t)))),
            });
            if let Some((first, act)) = hit {
                self.learn = None;
                self.change(|m| {
                    m.first = first.or(m.first);
                    if let Some((a, t)) = act {
                        m.set(a, Some(t));
                    }
                });
            }
            return Vec::new();
        }
        if free { list } else { Vec::new() }
    }

    fn change(&mut self, f: impl FnOnce(&mut Map)) {
        let old = self.map.clone();
        f(&mut self.map);
        if old != self.map && !self.test {
            write_setting(KEY, self.map.to_json());
        }
    }

    /// 使う機器の設定を変える
    fn choose(&mut self, set: Settings) {
        self.set = set;
        if !self.test {
            self.set.save();
        }
        if let Some(h) = &self.hub {
            h.set(self.set.clone());
        }
    }

    /// 環境設定の「初期化」
    pub fn reset(&mut self) {
        self.choose(Settings::default());
        self.change(|m| *m = Map::default());
    }

    /// 押したもの `t` で、`doc` を操作する。`at` は届いた時刻。利用者への知らせを返す
    pub fn play(&mut self, doc: &mut Doc, t: Trigger, at: i64) -> Option<String> {
        let ago = ((ticks() - at) as f64 / 1e7).clamp(0.0, 1.0);
        if let Some(a) = self.map.act(t) {
            return act(doc, a, ago);
        }
        let Trigger::Key(k) = t else { return None };
        if !self.map.angles || doc.multicam_clip_at(doc.position()).is_none() {
            return None;
        }
        // まだ決めていなければ、最初に押した鍵がアングル 1
        let first = self.map.first.is_none();
        if first {
            self.change(|m| m.first = Some(k));
        }
        let i = self.map.angle(k)?;
        let done = doc.switch_angle_ago(i, ago).unwrap_or_else(|e| e);
        Some(if first { tf!("押した鍵 ({}) をアングル 1 にしました。右隣へ順に、アングル 2・3… です (環境設定の「MIDI キーボード」で変えられます)", theory::shown(k, false)) } else { done })
    }

    /// 環境設定の「MIDI キーボード」。変えたものは、すぐに効く
    pub fn prefs(&mut self, ui: &mut egui::Ui) {
        let note = |ui: &mut egui::Ui, t: &str| _ = ui.label(RichText::new(t).small().weak());
        ui.label(RichText::new(tr!("使う機器")).strong());
        if let Some(s) = lemonteavideo_ui::midi::settings(ui, &self.devices(), &self.set, false) {
            self.choose(s);
        }
        if let Some(l) = &self.last {
            note(ui, &tf!("最後に押したもの: {l}"));
        }
        ui.add_space(10.0);
        ui.label(RichText::new(tr!("マルチカメラ")).strong());
        let mut on = self.map.angles;
        if ui.checkbox(&mut on, tr!("鍵やパッドで、アングルを切り替える")).changed() {
            self.change(|m| m.angles = on);
        }
        note(ui, tr!("1〜9 のキーと同じ切り替え方です。10 台目からも切り替えられます。再生しながら押すと、押したその所にカットが入ります"));
        ui.add_enabled_ui(on, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr!("アングル 1 の鍵"));
                let now = self.map.first.map_or_else(|| tr!("最初に押した鍵").to_string(), |k| theory::shown(k, false));
                ui.label(RichText::new(now).strong());
                self.learn_button(ui, Learn::First);
                if self.map.first.is_some() && ui.button(tr!("外す")).clicked() {
                    self.change(|m| m.first = None);
                }
            });
            let mut white = self.map.white;
            if ui.checkbox(&mut white, tr!("白い鍵だけで数える")).on_hover_text(tr!("オフ (既定): 黒い鍵も入れて、右隣へ順に割り当てます (パッドは、こちら)\nオン: 白い鍵だけに割り当てます (ド = アングル 1、レ = アングル 2、のように)")).changed() {
                self.change(|m| m.white = white);
            }
        });
        ui.add_space(10.0);
        ui.label(RichText::new(tr!("ほかの操作")).strong());
        note(ui, tr!("使わない鍵や、ボタンに割り当てられます"));
        egui::Grid::new("midi-acts").num_columns(3).spacing([14.0, 6.0]).show(ui, |ui| {
            for a in Act::ALL {
                ui.label(a.label());
                let now = self.map.acts.iter().find(|x| x.0 == a).map(|x| x.1);
                match now {
                    Some(t) => ui.label(RichText::new(t.label()).strong()),
                    None => ui.label(RichText::new(tr!("なし")).weak()),
                };
                ui.horizontal(|ui| {
                    self.learn_button(ui, Learn::Act(a));
                    if now.is_some() && ui.button(tr!("外す")).clicked() {
                        self.change(|m| m.set(a, None));
                    }
                });
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        note(ui, tr!("このページで変えたものは、すぐに効きます (「適用」は要りません)。使う機器は、音声編集と共通です。ほかのアプリや音声編集が前に出ている間は、押しても何もしません"));
    }

    fn learn_button(&mut self, ui: &mut egui::Ui, l: Learn) {
        let on = self.learn == Some(l);
        if ui.add(egui::Button::new(if on { tr!("鍵かボタンを押してください...") } else { tr!("押して決める") }).selected(on)).clicked() {
            self.learn = if on { None } else { Some(l) };
        }
    }

    /// 環境設定を閉じたとき
    pub fn close(&mut self) {
        self.learn = None;
    }
}

/// 操作 `a` をする。`ago` は、押してからの秒数
fn act(doc: &mut Doc, a: Act, ago: f64) -> Option<String> {
    match a {
        Act::Play => {
            let p = !doc.playing;
            doc.set_playing(p);
        }
        Act::Start => doc.seek(0.0),
        Act::Back | Act::Forward => {
            let t = doc.position() + if a == Act::Back { -1.0 } else { 1.0 };
            doc.seek(t);
        }
        Act::Marker => {
            let back = if doc.playing { ago * doc.speed } else { 0.0 };
            return doc.add_marker_at((doc.position() - back).max(0.0)).err();
        }
        Act::Split => {
            return Some(match doc.split_at_playhead() {
                Ok(0) => tr!("再生位置にクリップがありません").into(),
                Ok(n) => tf!("{n} 個のクリップを分割しました"),
                Err(e) => e,
            });
        }
        Act::Undo => _ = doc.undo(),
        Act::In => doc.in_point = Some(doc.position()),
        Act::Out => doc.mark_out(),
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_angles() {
        let m = Map { first: Some(36), ..Default::default() };
        assert_eq!([35, 36, 37, 52].map(|k| m.angle(k)), [None, Some(0), Some(1), Some(16)]);
        let w = Map { first: Some(48), white: true, ..Default::default() };
        assert_eq!([48, 49, 50, 52, 53, 60].map(|k| w.angle(k)), [Some(0), None, Some(1), Some(2), Some(3), Some(7)]);
        assert_eq!(w.keys().take(4).collect::<Vec<_>>(), [48, 50, 52, 53]);
        assert_eq!(Map { angles: false, ..m }.angle(36), None);
        assert_eq!(Map::default().angle(36), None);
    }

    /// ボタンは押すたびに、つまみは 64 を越えたときに 1 回だけ
    #[test]
    fn buttons_and_knobs_press_once() {
        let mut b = Before::new();
        let mut of = |v: u8| Trigger::of("a", &Message { at: 0, channel: 0, what: What::Cc { cc: 20, value: v } }, &mut b).is_some();
        assert_eq!([127, 0, 127, 127, 0].map(&mut of), [true, false, true, true, false]);
        assert_eq!([60, 64, 65, 90, 63, 80].map(&mut of), [false, true, false, false, false, true]);
        assert_eq!(Trigger::of("a", &Message { at: 0, channel: 9, what: What::On { key: 36, vel: 1 } }, &mut b), Some(Trigger::Key(36)));
    }

    /// マルチカメラの上で押すと切り替わる。最初に押した鍵が、アングル 1 になる
    #[test]
    fn pressing_a_key_switches_the_angle() {
        let mut m = MidiUi { test: true, ..Default::default() };
        let mut d = Doc::new_empty();
        // マルチカメラがなければ、何もしない（鍵も決めない）
        assert_eq!((m.play(&mut d, Trigger::Key(48), ticks()), m.map.first), (None, None));
        m.map.set(Act::Marker, Some(Trigger::Key(30)));
        assert_eq!(m.play(&mut d, Trigger::Key(30), ticks()), None);
        assert_eq!(d.seq().markers.len(), 1);
        m.map.set(Act::Play, Some(Trigger::Cc(20)));
        m.play(&mut d, Trigger::Cc(20), ticks());
        assert!(d.playing);
        m.play(&mut d, Trigger::Cc(20), ticks());
        assert!(!d.playing);
    }

    #[test]
    fn the_map_is_kept() {
        let mut m = Map { first: Some(40), white: true, ..Default::default() };
        m.set(Act::Play, Some(Trigger::Cc(41)));
        m.set(Act::Marker, Some(Trigger::Key(60)));
        assert_eq!(Map::from_json(&m.to_json()), m);
        assert_eq!(Map::from_json(&Value::Null), Map::default());
        // 同じ鍵に決め直すと、前の操作は外れる
        m.set(Act::Undo, Some(Trigger::Key(60)));
        assert_eq!((m.act(Trigger::Key(60)), m.act(Trigger::Cc(41)), m.acts.len()), (Some(Act::Undo), Some(Act::Play), 2));
        m.set(Act::Play, None);
        assert_eq!(m.act(Trigger::Cc(41)), None);
    }
}

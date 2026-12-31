//! MIDI キーボードやパッドでの操作: マルチカメラのアングルの切り替えと、再生・マーカーなど。
//!
//! - アングル: 「アングル 1 の鍵」から、右隣へ順に割り当てる（`Map::keys`）。決めていなければ、マルチカメラの上で最初に鍵を押したときに、
//!   切り替えに使うかを聞く（`MidiUi::window`。映像を見ながら、つないだピアノを弾いているだけの人の動画に、勝手にカットを入れない）。使うと答えたら、その鍵がアングル 1。
//!   数字のキーと同じ `Doc::switch_angle` で切り替えるが、切り替える所は、機器に届いた時刻から求める（`Doc::back_by`。画面の描き直しを待った分だけ遅れない）
//! - ほかの操作（`Act`）: 1 つずつ、鍵かボタンを決める（環境設定で「押して決める」）
//!
//! キーボードのキーと同じく、この窓が前に出ているときだけ効く（音声編集で弾いている間に、後ろで切り替わらないように。環境設定などの別窓を使っている間も）。
//! 音声編集が、弾いたものを録っている間も効かない（この窓で映像を流しながら、弾いて録ることがある）。
//!
//! 機器の設定（使うもの）は、音声編集と共通（`lemonteavideo_media::midi::Settings`）。割り当て（`Map`）は、動画編集だけのもの。

use crate::state::Doc;
use eframe::egui::{self, RichText};
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_media::midi::{Hub, Message, Settings, State, What};
use lemonteavideo_song::theory;
use lemonteavideo_ui::midi::{Front, Sign, front};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

const KEY: &str = "midi_editor";
/// これより前（秒）に押したものは、使わない（窓をしまっていた間・ファイルを選ぶ窓を出していた間など）。再生中と、止まっているとき
const OLD: [f64; 2] = [3.0, 0.5];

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
            Act::Undo => tr!("元に戻す" @ "取り消し"),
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
            // （120 からは、音を全部止めるなどの合図）
            What::Cc { cc: cc @ ..120, value } => {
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

    fn json(self) -> Value {
        match self {
            Trigger::Key(k) => json!({"key": k}),
            Trigger::Cc(c) => json!({"cc": c}),
        }
    }

    fn read(v: &Value) -> Option<Trigger> {
        let n = |name: &str| v[name].as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n < 128);
        n("key").map(Trigger::Key).or(n("cc").map(Trigger::Cc))
    }
}

/// 割り当て
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Map {
    /// 鍵で、マルチカメラのアングルを切り替える
    pub angles: bool,
    /// アングル 1 の鍵かボタン（まだ決めていなければ None）
    pub first: Option<Trigger>,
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
        let acts = Act::ALL.into_iter().filter_map(|a| Some((a, Trigger::read(&v["acts"][a.id()])?))).collect();
        let mut m = Map { angles: v["angles"].as_bool().unwrap_or(true), first: None, white: v["white"].as_bool().unwrap_or(false), acts };
        m.begin(Trigger::read(&v["first"]));
        m
    }

    fn to_json(&self) -> Value {
        let acts: BTreeMap<&str, Value> = self.acts.iter().map(|(a, t)| (a.id(), t.json())).collect();
        json!({"angles": self.angles, "first": self.first.map(Trigger::json), "white": self.white, "acts": acts})
    }

    /// アングル 1 の鍵を決める
    fn begin(&mut self, first: Option<Trigger>) {
        self.first = first.map(|t| self.fit(t));
    }

    /// 白い鍵だけで数えるときの黒い鍵は、右隣の白い鍵に
    fn fit(&self, t: Trigger) -> Trigger {
        match t {
            Trigger::Key(k) if self.white && !is_white(k) => Trigger::Key(k + 1),
            t => t,
        }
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
    fn keys(&self) -> impl Iterator<Item = Trigger> + use<> {
        let (first, key) = match self.first.filter(|_| self.angles) {
            Some(Trigger::Key(k)) => (k, true),
            Some(Trigger::Cc(c)) => (c, false),
            None => (128, true),
        };
        let white = self.white && key;
        (first..128).filter(move |k| !white || is_white(*k)).map(move |k| if key { Trigger::Key(k) } else { Trigger::Cc(k) })
    }

    /// `t` のアングル（0 から）
    fn angle(&self, t: Trigger) -> Option<usize> {
        self.keys().position(|k| k == t)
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
    /// 自己テスト: 機器を開かず、保存した設定と割り当てを読まない・書かない
    test: bool,
    hub: Option<Hub>,
    /// 鍵を使っていることを、音声編集に知らせる
    sign: Option<Sign>,
    pub map: Map,
    /// 押したものと、届いた時刻
    seen: Arc<Mutex<Vec<(Trigger, i64)>>>,
    learn: Option<Learn>,
    /// 切り替えに使うかを聞いている鍵
    ask: Option<u8>,
    /// 最後に押したもの（環境設定に出して、届いているか確かめられるように）
    last: Option<Trigger>,
    /// 出しているマルチカメラのアングルの数
    count: usize,
}

impl MidiUi {
    pub fn new(test: bool) -> MidiUi {
        // 音の名前の数え方（真ん中のドを C4 と呼ぶか C3 と呼ぶか）は、音声編集の設定に合わせる
        if !test && let Some(n) = read_setting("daw_middle_c").and_then(|v| v.as_i64()).filter(|n| *n == 3) {
            theory::set_middle(n as i32);
        }
        MidiUi { test, map: if test { Map::default() } else { Map::load() }, ..Default::default() }
    }

    /// 機器を開き始める（自己テストでは、偽の機器を使うときに）
    pub fn open(&mut self, ctx: &egui::Context) {
        if self.hub.is_some() {
            return;
        }
        let (seen, a, b, c) = (self.seen.clone(), ctx.clone(), ctx.clone(), ctx.clone());
        self.sign = Some(Sign::editor());
        // （自己テストの画面は、見えない所にあって、前に出ない）
        let (before, test, d) = (Mutex::<Before>::default(), self.test, ctx.clone());
        self.hub = Some(Hub::new(
            test.then(Settings::default),
            Arc::new(move |device, m| {
                let t = Trigger::of(device, &m, &mut before.lock().unwrap());
                if let Some(t) = t.filter(|_| test || front(&d) == Front::Me && !Sign::is_recording()) {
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

    /// アングルの鍵の名前（鍵で切り替えられるときだけ。タイルの名前の横に出す）。`count` は、アングルの数
    pub fn names(&mut self, count: usize) -> Vec<String> {
        self.count = count;
        if self.map.first.is_none() || !self.devices().iter().any(|d| d.1 == State::On) {
            return Vec::new();
        }
        // （ほかの操作に決めた鍵では、切り替わらない）
        self.map.keys().take(count).map(|t| if self.map.act(t).is_none() { t.label() } else { String::new() }).collect()
    }

    /// 毎フレーム: 押されたものと、届いた時刻を受け取る。環境設定で鍵を決めるのを待っていれば、それに使う。
    /// `free` は、操作してよいとき（確認の画面などが出ていない）、`setup` は、環境設定を開いているとき
    pub fn tick(&mut self, ctx: &egui::Context, free: bool, playing: bool, setup: bool) -> Vec<(Trigger, i64)> {
        if !self.test {
            // 使わないと決めた人の機器は、開いておかない（音声編集や、ほかのアプリが使えるように）
            if setup || self.map.angles || !self.map.acts.is_empty() {
                self.open(ctx);
            } else {
                (self.hub, self.sign) = (None, None);
            }
        }
        let list = std::mem::take(&mut *self.seen.lock().unwrap());
        if list.is_empty() {
            return Vec::new();
        }
        let now = ticks();
        let old = OLD[!playing as usize];
        let list: Vec<(Trigger, i64)> = list.into_iter().filter(|l| ago(l.1) < old).collect();
        self.last = list.last().map(|l| l.0).or(self.last);
        if let (Some(l), Some((t, _))) = (self.learn, list.first()) {
            self.learn = None;
            self.change(|m| match l {
                Learn::First => m.begin(Some(*t)),
                Learn::Act(a) => m.set(a, Some(*t)),
            });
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

    /// 環境設定の「初期化」
    pub fn reset(&mut self, ctx: &egui::Context) {
        if !self.test {
            self.open(ctx);
        }
        if let Some(h) = &self.hub {
            h.change(Settings::default());
        }
        self.change(|m| *m = Map::default());
    }

    /// `ago` 秒前に押したもの `t` で、`doc` を操作する。利用者への知らせを返す
    pub fn play(&mut self, doc: &mut Doc, t: Trigger, ago: f64) -> Option<String> {
        if let Some(a) = self.map.act(t) {
            // 再生・停止と、再生位置を動かすものは、今の所から
            return if matches!(a, Act::Play | Act::Start | Act::Back | Act::Forward) { act(doc, a) } else { doc.back_by(ago, |d| act(d, a)) };
        }
        if self.map.first.is_none() {
            // まだ決めていなければ、使うかを聞いてから（つまみを回しただけでは聞かない）
            if let Trigger::Key(k) = t
                && self.map.angles
                && doc.multicam_clip_at(doc.position()).is_some()
            {
                self.ask.get_or_insert(k);
            }
            return None;
        }
        let i = self.map.angle(t)?;
        Some(doc.back_by(ago, |d| d.switch_angle(i)).unwrap_or_else(|e| e))
    }

    /// 初めて鍵を押したときの、切り替えに使うかを聞く窓。答えたときの知らせを返す
    pub fn window(&mut self, ctx: &egui::Context) -> Option<String> {
        // 聞いている間に、環境設定で決めた
        if self.map.first.is_some() || !self.map.angles {
            self.ask = None;
        }
        let k = self.ask?;
        let (key, first) = (theory::shown(k, false), self.map.fit(Trigger::Key(k)).label());
        let (mut yes, mut no) = (false, false);
        egui::Window::new(tr!("MIDI キーボードで、アングルを切り替えますか?")).id(egui::Id::unique("midi-ask")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.label(tf!("つないだ MIDI キーボードやパッドの、{key} が押されました。鍵やパッドで、マルチカメラのアングルを切り替えられます (1〜9 のキーと同じです)。"));
            ui.add_space(4.0);
            ui.label(RichText::new(tf!("使うときは、{first} がアングル 1、その右隣がアングル 2、のように決まります。環境設定の「MIDI キーボード」で、いつでも変えられます")).small().weak());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                yes = ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("アングルの切り替えに使う"))).clicked();
                no = ui.button(tr!("切り替えには使わない")).clicked();
            });
        });
        if yes || no { self.answer(yes) } else { None }
    }

    /// 上の窓の答え
    pub fn answer(&mut self, yes: bool) -> Option<String> {
        let k = self.ask.take()?;
        self.change(|m| {
            m.angles = yes;
            m.begin(yes.then_some(Trigger::Key(k)));
        });
        let key = self.map.first?.label();
        Some(tf!("{key} をアングル 1 にしました。右隣へ順に、アングル 2・3… です (環境設定の「MIDI キーボード」で変えられます)"))
    }

    /// 環境設定の「MIDI キーボード」。変えたものは、すぐに効く
    pub fn prefs(&mut self, ui: &mut egui::Ui) {
        if !self.test {
            // （起動画面から環境設定を開いたとき）
            self.open(ui.ctx());
        }
        let note = |ui: &mut egui::Ui, t: &str| _ = ui.label(RichText::new(t).small().weak());
        ui.label(RichText::new(tr!("使う機器")).strong());
        if let Some(h) = &self.hub
            && let Some(s) = lemonteavideo_ui::midi::settings(ui, &h.devices(), &h.settings(), false)
        {
            h.change(s);
        }
        if let Some(t) = self.last {
            let does = match (self.map.act(t), self.map.angle(t)) {
                (Some(a), _) => format!(" → {}", a.label()),
                (None, Some(i)) => tf!(" → アングル {}", i + 1),
                _ => String::new(),
            };
            ui.label(tf!("最後に押したもの: {}", t.label()) + &does);
        }
        note(ui, tr!("この窓を使っている間は、押しても切り替わりません。押したものが、ここに出ます"));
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
                let now = self.map.first.map_or_else(|| tr!("最初に押した鍵 (使うかを聞きます)").to_string(), Trigger::label);
                ui.label(RichText::new(now).strong());
                self.learn_button(ui, Learn::First);
                if self.map.first.is_some() && ui.button(tr!("外す")).clicked() {
                    self.change(|m| m.first = None);
                }
            });
            let mut white = self.map.white;
            if ui.checkbox(&mut white, tr!("白い鍵だけで数える")).on_hover_text(tr!("オフ (既定): 黒い鍵も入れて、右隣へ順に割り当てます (パッドは、こちら)\nオン: 白い鍵だけに割り当てます (ド = アングル 1、レ = アングル 2、のように)")).changed() {
                self.change(|m| {
                    m.white = white;
                    m.begin(m.first);
                });
            }
        });
        ui.add_space(10.0);
        ui.label(RichText::new(tr!("ほかの操作")).strong());
        note(ui, tr!("使わない鍵や、ボタンに割り当てられます。ボタンは、押している間だけオンになる設定にしておきます"));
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
                    // アングルの鍵と重なっていたら（こちらが先）
                    if let Some(i) = now.and_then(|t| self.map.angle(t)).filter(|i| *i < self.count.max(9)) {
                        ui.label(RichText::new(tf!("アングル {} の鍵と同じです (こちらが優先)", i + 1)).small().color(ui.visuals().warn_fg_color));
                    }
                });
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        note(ui, tr!("このページで変えたものは、すぐに効きます (「適用」は要りません)。使う機器は、音声編集と共通です。鍵やボタンは、動画編集の画面が前に出ているときだけ効きます"));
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

    /// 機器を離す（起動画面に戻ったとき。このあと開くアプリのもの）
    pub fn release(&mut self) {
        (self.hub, self.sign, self.learn) = (None, None, None);
    }
}

/// `at` に届いてからの秒数
pub fn ago(at: i64) -> f64 {
    ((ticks() - at) as f64 / 1e7).max(0.0)
}

/// 操作 `a` をする
fn act(doc: &mut Doc, a: Act) -> Option<String> {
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
        Act::Marker => return doc.add_marker().err(),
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

    fn key(k: u8) -> Trigger {
        Trigger::Key(k)
    }

    #[test]
    fn keys_become_angles() {
        let m = Map { first: Some(key(36)), ..Default::default() };
        assert_eq!([35, 36, 37, 52].map(|k| m.angle(key(k))), [None, Some(0), Some(1), Some(16)]);
        assert_eq!(m.angle(Trigger::Cc(37)), None);
        let w = Map { first: Some(key(48)), white: true, ..Default::default() };
        assert_eq!([48, 49, 50, 52, 53, 60].map(|k| w.angle(key(k))), [Some(0), None, Some(1), Some(2), Some(3), Some(7)]);
        assert_eq!(w.keys().take(4).collect::<Vec<_>>(), [48, 50, 52, 53].map(key));
        // ボタンの並びでも
        let b = Map { first: Some(Trigger::Cc(32)), white: true, ..Default::default() };
        assert_eq!([Trigger::Cc(32), Trigger::Cc(33), key(32)].map(|t| b.angle(t)), [Some(0), Some(1), None]);
        assert_eq!(Map { angles: false, ..m }.angle(key(36)), None);
        assert_eq!(Map::default().angle(key(36)), None);
    }

    /// 白い鍵だけのときに黒い鍵を選んだら、右隣の白い鍵から
    #[test]
    fn white_only_starts_on_a_white_key() {
        let mut m = Map { white: true, ..Default::default() };
        m.begin(Some(key(49)));
        assert_eq!((m.first, m.angle(key(50))), (Some(key(50)), Some(0)));
        m.begin(Some(key(48)));
        assert_eq!(m.first, Some(key(48)));
        assert_eq!(Map::from_json(&json!({"first": {"key": 126}, "white": true})).first, Some(key(127)));
    }

    /// ボタンは押すたびに、つまみは 64 を越えたときに 1 回だけ
    #[test]
    fn buttons_and_knobs_press_once() {
        let mut b = Before::new();
        let mut of = |v: u8| Trigger::of("a", &Message { at: 0, channel: 0, what: What::Cc { cc: 20, value: v } }, &mut b).is_some();
        assert_eq!([127, 0, 127, 127, 0].map(&mut of), [true, false, true, true, false]);
        assert_eq!([60, 64, 65, 90, 63, 80].map(&mut of), [false, true, false, false, false, true]);
        assert_eq!(Trigger::of("a", &Message { at: 0, channel: 9, what: What::On { key: 36, vel: 1 } }, &mut b), Some(key(36)));
        assert_eq!(Trigger::of("a", &Message { at: 0, channel: 9, what: What::Cc { cc: 123, value: 127 } }, &mut b), None);
    }

    /// マルチカメラがなければ、鍵では何もしない。ほかの操作に決めた鍵は、いつでも
    #[test]
    fn keys_do_what_they_are_set_to() {
        let mut m = MidiUi { test: true, ..Default::default() };
        let mut d = Doc::new_empty();
        assert_eq!((m.play(&mut d, key(48), 0.0), m.ask), (None, None));
        m.map.set(Act::Marker, Some(key(30)));
        assert_eq!(m.play(&mut d, key(30), 0.0), None);
        assert_eq!(d.seq().markers.len(), 1);
        m.map.set(Act::Play, Some(Trigger::Cc(20)));
        m.play(&mut d, Trigger::Cc(20), 0.0);
        assert!(d.playing);
        m.play(&mut d, Trigger::Cc(20), 0.0);
        assert!(!d.playing);
        // 聞いている間に環境設定で決めたら、もう聞かない（決めたものを変えない）
        let ctx = egui::Context::default();
        m.ask = Some(50);
        m.map.begin(Some(key(40)));
        assert!(m.window(&ctx).is_none() && m.ask.is_none() && m.map.first == Some(key(40)));
        m.map.first = None;
        // 使わないと答えたら、もう聞かない
        m.ask = Some(50);
        assert!(m.answer(false).is_none() && !m.map.angles && m.map.first.is_none());
        m.ask = Some(50);
        assert!(m.answer(true).is_some() && m.map.angles && m.map.first == Some(key(50)));
        // 決めたあとは、切り替えられないわけを知らせる
        m.map.begin(Some(key(48)));
        assert!(m.play(&mut d, key(48), 0.0).is_some() && m.ask.is_none());
    }

    /// 溜まっていた古いものは使わない。押して決めるのを待っている間は、それに使う
    #[test]
    fn old_presses_are_dropped() {
        let ctx = egui::Context::default();
        let mut m = MidiUi { test: true, ..Default::default() };
        let press = |m: &MidiUi, t, ago: f64| m.seen.lock().unwrap().push((t, ticks() - (ago * 1e7) as i64));
        press(&m, key(40), 1.0);
        press(&m, key(41), 0.1);
        let v = m.tick(&ctx, true, false, false);
        assert!(v.len() == 1 && v[0].0 == key(41) && (ago(v[0].1) - 0.1).abs() < 0.05, "{v:?}");
        press(&m, key(40), 1.0);
        assert_eq!(m.tick(&ctx, true, true, false).len(), 1);
        press(&m, key(40), 0.0);
        assert!(m.tick(&ctx, false, false, false).is_empty() && m.last == Some(key(40)));
        m.learn = Some(Learn::Act(Act::Undo));
        press(&m, Trigger::Cc(9), 0.0);
        assert!(m.tick(&ctx, false, false, true).is_empty() && m.learn.is_none());
        assert_eq!(m.map.act(Trigger::Cc(9)), Some(Act::Undo));
    }

    #[test]
    fn the_map_is_kept() {
        let mut m = Map { first: Some(key(40)), white: true, ..Default::default() };
        m.set(Act::Play, Some(Trigger::Cc(41)));
        m.set(Act::Marker, Some(key(60)));
        assert_eq!(Map::from_json(&m.to_json()), m);
        assert_eq!(Map::from_json(&Value::Null), Map::default());
        // 同じ鍵に決め直すと、前の操作は外れる
        m.set(Act::Undo, Some(key(60)));
        assert_eq!((m.act(key(60)), m.act(Trigger::Cc(41)), m.acts.len()), (Some(Act::Undo), Some(Act::Play), 2));
        m.set(Act::Play, None);
        assert_eq!(m.act(Trigger::Cc(41)), None);
    }
}

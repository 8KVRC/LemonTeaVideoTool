//! アニメーションの作画の画面（docs/VECTOR_ANIMATION.md の 2）。
//!
//! アニメーションをタブで開くと、プレビューが描く紙（`paper`）に、タイムラインがレイヤー x フレームの表（`sheet`）に、インスペクターが
//! 道具の設定（`side`）に替わる。変えるのはどれも編集コマンド（`edit`）なので、「元に戻す」・AI からの編集と同じ道を通る。
//!
//! タイムラインに置いたクリップから開いたとき（`Link`）は、フレームとタイムラインの再生位置を合わせる: 再生は、タイムラインの再生そのもの
//! （音も出る）で、下にある映像を紙に敷ける。

pub mod auto;
mod edit;
mod fill;
mod paper;
mod pen;
mod pick;
mod sheet;
mod side;
mod stroke;
mod letters;
mod switch;

pub use paper::Under;
pub use letters::{SIZE as LETTER, kind_name, letter};
pub use switch::switch;

use crate::state::Doc;
use edit::At;
use eframe::egui::{self, Color32, Key};
use lemonteavideo_core::animation::{Animation, AnimationKind, Item, Node, Part, Rgba, Shape, Symbol, geom, samples};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Clip, ClipSource, Project, Rational};
use lemonteavideo_ui::icons::Icon;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// 道具
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    Select,
    #[default]
    Brush,
    /// クリックで点を置く
    Points,
    Erase,
    Fill,
    /// 太さ直し
    Width,
    /// 色を拾う
    Pick,
    Hand,
}

impl Tool {
    const ALL: [Tool; 8] = [Tool::Select, Tool::Brush, Tool::Points, Tool::Erase, Tool::Fill, Tool::Width, Tool::Pick, Tool::Hand];

    fn key(self) -> (Key, &'static str) {
        match self {
            Tool::Select => (Key::V, "V"),
            Tool::Brush => (Key::B, "B"),
            Tool::Points => (Key::P, "P"),
            Tool::Erase => (Key::E, "E"),
            Tool::Fill => (Key::G, "G"),
            Tool::Width => (Key::W, "W"),
            Tool::Pick => (Key::I, "I"),
            Tool::Hand => (Key::H, "H"),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Tool::Select => Icon::Select,
            Tool::Brush => Icon::Brush,
            Tool::Points => Icon::Points,
            Tool::Erase => Icon::Eraser,
            Tool::Fill => Icon::Bucket,
            Tool::Width => Icon::LineWidth,
            Tool::Pick => Icon::Dropper,
            Tool::Hand => Icon::Hand,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Tool::Select => tr!("選ぶ"),
            Tool::Brush => tr!("ブラシ"),
            Tool::Points => tr!("点で描く"),
            Tool::Erase => tr!("消しゴム"),
            Tool::Fill => tr!("塗る"),
            Tool::Width => tr!("太さ直し"),
            Tool::Pick => tr!("色を拾う"),
            Tool::Hand => tr!("紙を動かす"),
        }
    }

    fn help(self) -> &'static str {
        match self {
            Tool::Select => tr!("クリックで選び、ドラッグで動かす。枠のつまみで大きさと角度を変える。Delete で消す"),
            Tool::Brush => tr!("ドラッグで線を描く。ペンなら、筆圧で太さが変わる"),
            Tool::Points => tr!("クリックで点を置くと、なめらかな線でつなぐ。ダブルクリックか Enter で終わる"),
            Tool::Erase => tr!("なぞった所を消す (下の線は壊れないので、元に戻せる)"),
            Tool::Fill => tr!("線で囲まれた所をクリックすると塗る。線の上なら、線の色を変える"),
            Tool::Width => tr!("線をなぞると太くなる。Alt を押しながら (または右ボタンで) なぞると細くなる"),
            Tool::Pick => tr!("クリックした所の色を、描く色にする"),
            Tool::Hand => tr!("ドラッグで紙を動かす。どの道具でも、スペースキーを押しながらのドラッグと真ん中のボタンで動かせる"),
        }
    }
}

/// 描き方の設定（環境設定と一緒に覚える）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub color: Rgba,
    /// 線の太さと、消しゴムの太さ（短い辺が 1080 の紙での値。紙の大きさに合わせて掛ける。`unit`）
    pub size: f64,
    pub erase_size: f64,
    /// 手ぶれ補正の強さ 0〜100 と、「ひっぱる」か
    pub smooth: f64,
    pub pull: bool,
    /// 入り・抜き（線の長さに対する %）
    pub head: f64,
    pub tail: f64,
    /// 速いと細く 0〜100
    pub speed: f64,
    /// ペンの筆圧で太さを変える
    pub pressure: bool,
    /// 塗るときに閉じるすき間（`size` と同じ物差し）
    pub gap: f64,
    /// 前後の絵を透かすか、その枚数
    pub onion: bool,
    pub before: u32,
    pub after: u32,
    /// 1 枚の長さ（秒。フレームレートが違っても、同じ速さで絵が替わるように）
    pub hold: f64,
    /// 紙の色
    pub paper: Rgba,
    /// 下に敷く映像を出すか、その濃さ（%）
    pub under: bool,
    pub under_alpha: f64,
    /// 最近使った色（新しい順）
    pub recent: Vec<Rgba>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            color: Rgba([0x1b, 0x21, 0x46, 255]),
            size: 12.0,
            erase_size: 30.0,
            smooth: 40.0,
            pull: false,
            head: 25.0,
            tail: 35.0,
            speed: 0.0,
            pressure: true,
            gap: 5.0,
            onion: true,
            before: 2,
            after: 1,
            // 24 fps の 2 コマ打ち
            hold: 1.0 / 12.0,
            paper: Rgba([255, 255, 255, 255]),
            under: true,
            under_alpha: 50.0,
            recent: Vec::new(),
        }
    }
}

impl Settings {
    /// 1 枚の長さ（フレーム。何コマ打ちか）
    fn step(&self, rate: lemonteavideo_core::Rational) -> u32 {
        (self.hold * rate.as_f64()).round().clamp(1.0, 600.0) as u32
    }

    /// 描いた色を、最近使った色に入れる
    fn used(&mut self, c: Rgba) {
        if self.recent.first() != Some(&c) {
            self.recent.retain(|x| *x != c);
            self.recent.insert(0, c);
            self.recent.truncate(12);
        }
    }
}

/// 紙の見え方: 座標 → 紙の部分の画素
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cam {
    /// 座標の 1 の画素の数
    z: f64,
    x: f64,
    y: f64,
}

impl Cam {
    fn mat(&self) -> geom::Mat {
        [self.z, 0.0, 0.0, self.z, self.x, self.y]
    }

    /// 画素 → 座標
    fn back(&self, p: [f64; 2]) -> [f64; 2] {
        [(p[0] - self.x) / self.z, (p[1] - self.y) / self.z]
    }

    fn to(&self, p: [f64; 2]) -> [f64; 2] {
        [p[0] * self.z + self.x, p[1] * self.z + self.y]
    }
}

/// 開いたクリップとのつながり
#[derive(Clone, Debug, PartialEq)]
struct Link {
    timeline: String,
    clip: String,
    /// くり返しの何回目か（クリップがアニメーションより長いとき）
    turn: i64,
}

/// アニメーションごとの、見ている所
#[derive(Clone, Debug, Default)]
struct View {
    /// 開いているシンボルと、そこまでに通ってきたシンボル（そのときのフレーム・見え方・レイヤー）
    symbol: String,
    up: Vec<(String, u32, Option<Cam>, String)>,
    layer: String,
    frame: u32,
    /// None は、全体が入る見え方
    cam: Option<Cam>,
    /// 選んでいるもの（今の絵の中の番号）
    sel: Vec<usize>,
    link: Option<Link>,
    /// 最後に見た、紙の広さとフレームレート（同期や取り消しで変わったら、見え方とフレームを合わせ直す）
    shape: Option<([u32; 2], Rational)>,
}

/// 今いる所。プロジェクトの写しを指すので、`Doc` を変えながら使える
#[derive(Clone)]
struct Here {
    p: Arc<Project>,
    a: usize,
    s: usize,
    l: usize,
    f: u32,
}

impl Here {
    fn a(&self) -> &Animation {
        &self.p.animations[self.a]
    }

    fn s(&self) -> &Symbol {
        &self.a().symbols[self.s]
    }

    fn at(&self) -> At<'_> {
        At { a: self.a(), s: self.s(), l: self.l, f: self.f }
    }

    /// ステージ（一番外側）か
    fn stage(&self) -> bool {
        self.s().id == self.a().root
    }

    fn items(&self) -> &[Item] {
        self.at().cel().map_or(&[], |c| &c.items)
    }

    /// 自作のトランジションか
    fn switch(&self) -> bool {
        self.a().kind == AnimationKind::Transition
    }

    /// 自作の文字の出し方・消し方か
    fn letter(&self) -> bool {
        self.a().kind.is_text()
    }

    /// クリップとして置く、ふつうのアニメーションか
    fn plain(&self) -> bool {
        self.a().kind == AnimationKind::Animation
    }

    /// 紙に見せる絵（`a` は、今のアニメーションか、描いている途中の写し）。前・次の映像の所には、見本の絵を入れる。`edit` は、今のレイヤーが
    /// マスクなら、その形を薄い色で重ねる（マスクの形は、ふつうは見えない）
    fn nodes(&self, a: &Animation, f: f64, edit: bool) -> Vec<Node> {
        let mut v = samples(a.nodes(&self.s().id, f), a.width, a.height, crate::animation_ui::sample_font());
        if edit && self.s().is_mask(&self.at().layer().id) {
            v.extend(switch::veil(a.layer_nodes(&self.s().id, self.l, f)));
        }
        if edit && self.letter() && self.stage() {
            v.insert(0, letters::guide(a));
        }
        v
    }

    /// レイヤー `l` の、今の絵の中のもの 1 つずつ
    fn parts(&self, a: &Animation, l: usize) -> Vec<Part> {
        let v = a.parts(&self.s().id, l, self.f as f64);
        v.into_iter().map(|p| Part { m: p.m, nodes: samples(p.nodes, a.width, a.height, crate::animation_ui::sample_font()) }).collect()
    }
}

/// コピーしたもの
#[derive(Default)]
struct Copied {
    items: Vec<Item>,
    /// 元のアニメーションの ID と、使っている部品（中で使うものが先）。部品の ID は、アニメーションごとに付いている
    from: String,
    symbols: Vec<Symbol>,
}

/// 部品 `id` と、その中で使う部品を、中のものから順に `out` へ
fn used_symbols(a: &Animation, id: &str, out: &mut Vec<Symbol>) {
    let Some(s) = a.symbol(id).filter(|_| !out.iter().any(|x| x.id == id)) else { return };
    for c in s.layers.iter().flat_map(|l| &l.cels) {
        parts_in(&c.items).for_each(|n| used_symbols(a, n, out));
    }
    out.push(s.clone());
}

/// `items` が使っている部品の ID
fn parts_in(items: &[Item]) -> impl Iterator<Item = &str> {
    items.iter().filter_map(|i| if let Shape::Symbol { symbol, .. } = &i.shape { Some(symbol.as_str()) } else { None })
}

/// `items` の部品の ID を、`to` のとおりに付け替える
fn renamed(items: &[Item], to: &HashMap<String, String>) -> Vec<Item> {
    let mut v = items.to_vec();
    for i in &mut v {
        if let Shape::Symbol { symbol, .. } = &mut i.shape && let Some(n) = to.get(symbol) {
            *symbol = n.clone();
        }
    }
    v
}

/// 作画の画面
#[derive(Default)]
pub struct Draw {
    /// 開いているタブ（アニメーションの ID。並び順）
    tabs: Vec<String>,
    /// 前に出しているもの。None ならタイムラインのタブが前
    now: Option<String>,
    views: HashMap<String, View>,
    tool: Tool,
    paper: paper::Paper,
    sheet: sheet::Sheet,
    side: side::Side,
    copied: Copied,
    /// 再生中（始めた時刻と、そのときのフレーム。つながったタイムラインの再生では、時刻は使わない）
    play: Option<(Instant, f64)>,
    /// 知らせること（画面の下の欄に出す）
    say: Option<String>,
    /// 設定を変えた（ポインターを離したら保存する）
    changed: bool,
    /// 部品の一覧の 1 回目のクリックで、部品を置いた（ダブルクリックなら取り消す）
    placed: bool,
    /// 開いている紙での、太さの倍率（`unit_of`。0 はまだ開いていない）
    unit: f64,
    /// 下に敷く映像のための、クリップより下だけのプロジェクト（最後に確かめたプロジェクトの版・クリップ、その中身と、その版の番号）
    below: Option<((u64, String), Arc<Project>, u64)>,
}

/// 下に敷く映像の、合成の頼み方
pub struct Below {
    pub project: Arc<Project>,
    pub revision: u64,
    /// タイムラインの時刻
    pub t: f64,
    /// タイムラインの画素 → アニメーションの座標
    pub m: geom::Mat,
    /// 画面に出るタイムラインの幅（画素）
    pub width: f64,
}

/// 下に敷く映像の版の番号の印（いつものプレビューの版と取り違えない）
const BELOW: u64 = 1 << 62;

pub fn is_below(revision: u64) -> bool {
    revision & BELOW != 0
}

/// タブを切り替えた結果
#[derive(PartialEq, Eq, Debug)]
pub enum TabAct {
    Open(String),
    Close(String),
}

impl Draw {
    /// 作画の画面を前に出しているか
    pub fn is_open(&self) -> bool {
        self.now.is_some()
    }

    pub fn is_current(&self, id: &str) -> bool {
        self.now.as_deref() == Some(id)
    }

    /// アニメーション `id` を開く。`clip` は、開いたタイムラインのクリップ
    pub fn open(&mut self, doc: &mut Doc, id: &str, clip: Option<&str>) {
        let Some(a) = doc.editor.project.animation(id).cloned() else { return };
        self.stop(doc);
        self.end_points(doc);
        self.paper.cancel();
        if !self.tabs.iter().any(|t| t == id) {
            self.tabs.push(id.into());
        }
        self.now = Some(id.into());
        let v = self.views.entry(id.into()).or_default();
        if v.symbol.is_empty() {
            v.symbol = a.root.clone();
        }
        doc.set_playing(false);
        if let Some(c) = clip.and_then(|c| find_clip(doc.seq(), c)) {
            // 再生位置がクリップの中なら、見えていた絵を開く
            let t = doc.snap(doc.position());
            let at = if c.start <= t && t < c.end() { c.local_time_f64(t.as_f64()) } else { c.local_time_f64(c.start.as_f64()) };
            let len = a.duration().as_f64();
            v.link = Some(Link { timeline: doc.seq_id.clone(), clip: c.id.clone(), turn: (at / len + 1e-6).floor() as i64 });
            (v.symbol, v.up) = (a.root.clone(), Vec::new());
            v.frame = (((at / len + 1e-6).rem_euclid(1.0) * a.length() as f64 + 1e-3) as u32).min(a.length() - 1);
        }
        let f = v.frame;
        self.go(doc, f);
    }

    /// タイムラインのタブへ移る
    pub fn to_timeline(&mut self, doc: &mut Doc) {
        self.stop(doc);
        self.end_points(doc);
        self.paper.cancel();
        self.now = None;
    }

    pub fn close(&mut self, doc: &mut Doc, id: &str) {
        if self.is_current(id) {
            self.to_timeline(doc);
        }
        self.tabs.retain(|t| t != id);
        self.views.remove(id);
    }

    /// 別のプロジェクトに替わる
    pub fn leave_project(&mut self) {
        *self = Draw { tool: self.tool, ..Default::default() };
    }

    /// 毎フレームの始め: なくなったアニメーションのタブを閉じ、つながりの切れたクリップを外す
    pub fn tick(&mut self, ctx: &egui::Context, doc: &mut Doc) {
        let p = &doc.editor.project;
        self.tabs.retain(|t| p.animation(t).is_some());
        self.views.retain(|t, _| p.animation(t).is_some());
        if self.now.as_ref().is_some_and(|n| p.animation(n).is_none()) {
            self.to_timeline(doc);
        }
        doc.drawing = self.now.clone();
        let Some(id) = self.now.clone() else { return };
        let link = self.views.get(&id).and_then(|v| v.link.clone());
        if let Some(l) = link {
            let ok = doc.editor.project.sequence(&l.timeline).and_then(|s| find_clip(s, &l.clip)).is_some_and(|c| matches!(&c.source, ClipSource::Animation { animation_id, .. } if *animation_id == id));
            if !ok {
                self.stop(doc);
                if let Some(v) = self.views.get_mut(&id) {
                    v.link = None;
                }
            } else if doc.seq_id != l.timeline {
                doc.switch_seq(&l.timeline);
            }
        }
        self.unit = doc.editor.project.animation(&id).map_or(1.0, unit_of);
        self.follow(doc, &id);
        if self.play.is_some() {
            self.advance(doc);
            ctx.request_repaint();
        }
    }

    /// 紙の広さかフレームレートが変わっていたら（タイムライン設定との同期・取り消し）、同じ時刻の絵を、全体が入る見え方で見せる
    fn follow(&mut self, doc: &mut Doc, id: &str) {
        let Some(a) = doc.editor.project.animation(id) else { return };
        let now = ([a.width, a.height], a.frame_rate);
        let Some(v) = self.views.get_mut(id) else { return };
        let Some(old) = v.shape.replace(now).filter(|o| *o != now) else { return };
        let k = (now.1 / old.1).as_f64();
        let at = |f: u32| (f as f64 * k).round() as u32;
        v.frame = at(v.frame);
        v.up.iter_mut().for_each(|u| u.1 = at(u.1));
        if old.0 != now.0 {
            v.cam = None;
            v.up.iter_mut().for_each(|u| u.2 = None);
        }
        let f = v.frame;
        self.paper.cancel();
        self.stop(doc);
        self.go(doc, f);
    }

    /// 自分で広さかフレームレートを変えたとき: フレームの番号と見え方は、そのまま
    fn keep_view(&mut self, doc: &Doc) {
        let Some(id) = self.now.clone() else { return };
        if let (Some(a), Some(v)) = (doc.editor.project.animation(&id), self.views.get_mut(&id)) {
            v.shape = Some(([a.width, a.height], a.frame_rate));
        }
    }

    /// 太さ・すき間の設定に掛ける、今の紙での倍率
    fn unit(&self) -> f64 {
        if self.unit > 0.0 { self.unit } else { 1.0 }
    }

    /// 開いているタブを描く。押されたものを返す
    pub fn tabs(&self, ui: &mut egui::Ui, doc: &Doc) -> Option<TabAct> {
        use lemonteavideo_ui::icons;
        let mut out = None;
        for id in &self.tabs {
            let Some(a) = doc.editor.project.animation(id) else { continue };
            let now = self.is_current(id);
            let text = egui::RichText::new(&a.name);
            let r = ui.selectable_label(now, (icons::atom(Icon::Animation), if now { text.strong() } else { text })).on_hover_text(tr!("開いているアニメーション (中クリックで閉じる)"));
            if r.clicked() {
                out = Some(TabAct::Open(id.clone()));
            }
            if r.middle_clicked() || ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("タブを閉じる (アニメーションは消えません)")).clicked() {
                out = Some(TabAct::Close(id.clone()));
            }
            ui.separator();
        }
        out
    }

    pub fn take_message(&mut self) -> Option<String> {
        self.say.take()
    }

    /// 描き方の設定を変えていて、もう保存してよいか
    pub fn take_changed(&mut self, ctx: &egui::Context) -> bool {
        self.changed && !ctx.input(|i| i.pointer.any_down()) && std::mem::take(&mut self.changed)
    }

    fn view(&mut self) -> Option<&mut View> {
        self.now.as_ref().and_then(|id| self.views.get_mut(id))
    }

    /// 今いる所。なくなったシンボル・レイヤーを指していたら、近いものに直す
    fn here(&mut self, doc: &Doc) -> Option<Here> {
        let p = doc.shared();
        let a = p.animations.iter().position(|a| self.is_current(&a.id))?;
        let v = self.view()?;
        let an = &p.animations[a];
        let s = match an.symbols.iter().position(|s| s.id == v.symbol) {
            Some(s) => s,
            None => {
                (v.symbol, v.up, v.cam, v.frame) = (an.root.clone(), Vec::new(), None, 0);
                v.sel.clear();
                an.symbols.iter().position(|s| s.id == an.root)?
            }
        };
        v.up.retain(|(id, ..)| an.symbol(id).is_some());
        let sym = &an.symbols[s];
        let l = match sym.layers.iter().position(|l| l.id == v.layer) {
            Some(l) => l,
            None => {
                v.sel.clear();
                let l = sym.layers.len().checked_sub(1)?;
                v.layer = sym.layers[l].id.clone();
                l
            }
        };
        v.frame = v.frame.min(sym.length.max(1) - 1);
        let h = Here { a, s, l, f: v.frame, p };
        let n = h.items().len();
        if let Some(v) = self.view() {
            v.sel.retain(|k| *k < n);
        }
        Some(h)
    }

    fn sel(&self) -> &[usize] {
        self.now.as_ref().and_then(|id| self.views.get(id)).map_or(&[], |v| &v.sel)
    }

    fn select(&mut self, sel: Vec<usize>) {
        if let Some(v) = self.view() {
            v.sel = sel;
        }
    }

    /// 編集コマンドを当てる（1 回の「元に戻す」で戻る）。うまくいかなければ、理由を知らせて false
    fn run(&mut self, doc: &mut Doc, cmds: Vec<Command>) -> bool {
        self.made(doc, cmds).is_some()
    }

    /// `run` と同じ。作ったものの ID を返す
    fn made(&mut self, doc: &mut Doc, cmds: Vec<Command>) -> Option<Vec<String>> {
        match doc.apply_batch(cmds) {
            Ok(o) => Some(o.into_iter().flat_map(|o| o.created).collect()),
            Err(e) => {
                self.say = Some(e);
                None
            }
        }
    }

    /// つながっているクリップと、アニメーションの 1 回分の長さ（秒）
    fn linked<'a>(&self, doc: &'a Doc) -> Option<(&'a Clip, Link, f64)> {
        let id = self.now.as_ref()?;
        let v = self.views.get(id)?;
        let l = v.link.clone().filter(|l| l.timeline == doc.seq_id)?;
        let a = doc.editor.project.animation(id)?;
        // シンボルの中を開いている間は、外側のフレームのまま
        (v.symbol == a.root).then_some(())?;
        Some((find_clip(doc.seq(), &l.clip)?, l, a.duration().as_f64()))
    }

    /// フレーム `f` の、タイムラインの時刻（つながっているとき）
    fn timeline_time(&self, doc: &Doc, f: f64) -> Option<f64> {
        let (c, l, len) = self.linked(doc)?;
        let a = doc.editor.project.animation(self.now.as_ref()?)?;
        let local = l.turn as f64 * len + f / a.frame_rate.as_f64();
        if c.freeze || c.speed <= Rational::ZERO {
            return Some(c.start.as_f64());
        }
        let t = if c.reverse { c.end().as_f64() - (local - c.source_in.as_f64()) / c.speed.as_f64() - doc.frame_dur() } else { c.start.as_f64() + (local - c.source_in.as_f64()) / c.speed.as_f64() };
        // そのフレームが見えている、最初のタイムラインのフレーム
        let fps = doc.fps().as_f64();
        Some(((t * fps - 1e-6).ceil() / fps).max(0.0))
    }

    /// タイムラインの時刻 → フレーム（小数。範囲の外は、始めか終わり）
    fn timeline_frame(&self, doc: &Doc, t: f64) -> Option<f64> {
        let (c, l, len) = self.linked(doc)?;
        let a = doc.editor.project.animation(self.now.as_ref()?)?;
        let local = c.media_time_f64(t, doc.frame_dur()) - l.turn as f64 * len;
        Some(local * a.frame_rate.as_f64())
    }

    /// フレーム `f` へ移る（点で描いている線は、先に終える。移った先の絵に入らないように）
    fn go(&mut self, doc: &mut Doc, f: u32) {
        self.end_points(doc);
        let Some(h) = self.here(doc) else { return };
        let f = f.min(h.s().length.max(1) - 1);
        let same = h.at().layer().cel_at(f as f64) == h.at().cel_no();
        if let Some(v) = self.view() {
            v.frame = f;
            if !same {
                v.sel.clear();
            }
        }
        if let Some((_, from)) = &mut self.play {
            *from = f as f64;
            self.play = Some((Instant::now(), f as f64));
        }
        if let Some(t) = self.timeline_time(doc, f as f64) {
            doc.seek(t);
        }
    }

    fn playing(&self) -> bool {
        self.play.is_some()
    }

    fn stop(&mut self, doc: &mut Doc) {
        if self.play.take().is_none() {
            return;
        }
        doc.set_playing(false);
        let f = self.view().map_or(0, |v| v.frame);
        self.go(doc, f);
    }

    /// 再生・停止
    fn toggle(&mut self, doc: &mut Doc) {
        if self.playing() {
            return self.stop(doc);
        }
        let Some(h) = self.here(doc) else { return };
        // 最後のフレームからなら、始めから
        let f = if h.f + 1 >= h.s().length { 0 } else { h.f };
        self.go(doc, f);
        self.play = Some((Instant::now(), f as f64));
        if self.linked(doc).is_some() {
            doc.set_speed(1.0);
            doc.set_playing(true);
        }
    }

    /// 再生中: 今のフレームに合わせる。終わりまで来たら、始めに戻る
    fn advance(&mut self, doc: &mut Doc) {
        let (Some(h), Some((t0, from))) = (self.here(doc), self.play) else { return };
        let len = h.s().length.max(1) as f64;
        let f = if self.linked(doc).is_some() {
            let now = doc.preview_time();
            let f = self.timeline_frame(doc, now).unwrap_or(0.0);
            // 終わりか、タイムラインの端まで来た
            if f >= len - 1e-6 || !doc.playing {
                if let Some(t) = self.timeline_time(doc, 0.0) {
                    doc.set_playing(false);
                    doc.seek(t);
                    doc.set_playing(true);
                }
                0.0
            } else {
                f.max(0.0)
            }
        } else {
            (from + t0.elapsed().as_secs_f64() * h.a().frame_rate.as_f64()).rem_euclid(len)
        };
        self.paper.frame = Some(f);
        if let Some(v) = self.view() {
            let f = (f + 1e-6) as u32;
            if f != v.frame {
                v.frame = f;
                v.sel.clear();
            }
        }
    }

    /// シンボル `id` の中を開く
    fn enter(&mut self, doc: &mut Doc, id: &str) {
        self.end_points(doc);
        let Some(h) = self.here(doc) else { return };
        if h.a().symbol(id).is_none() || h.s().id == id {
            return;
        }
        self.stop(doc);
        if let Some(v) = self.view() {
            if let Some(i) = v.up.iter().position(|(u, ..)| u == id) {
                // 通ってきたシンボルへ戻る
                let (s, f, cam, layer) = v.up[i].clone();
                v.up.truncate(i);
                (v.symbol, v.frame, v.cam, v.layer) = (s, f, cam, layer);
            } else {
                let from = std::mem::replace(&mut v.symbol, id.to_string());
                v.up.push((from, v.frame, v.cam, std::mem::take(&mut v.layer)));
                (v.frame, v.cam) = (0, None);
            }
            v.sel.clear();
        }
        if let Some(v) = self.view() {
            let f = v.frame;
            self.go(doc, f);
        }
    }

    /// 前（`d` < 0）・次の絵へ
    fn jump(&mut self, doc: &mut Doc, d: i32) {
        let Some(h) = self.here(doc) else { return };
        let (cels, len) = (&h.at().layer().cels, h.s().length);
        let to = if d < 0 { cels.iter().rev().map(|c| c.at).find(|a| *a < h.f) } else { cels.iter().map(|c| c.at).find(|a| *a > h.f && *a < len) };
        if let Some(f) = to {
            self.stop(doc);
            self.go(doc, f);
        }
    }

    /// 次の絵を作って移る（F6・F7）
    fn next(&mut self, doc: &mut Doc, copy: bool, set: &Settings) {
        let Some(h) = self.here(doc) else { return };
        if !self.may_edit(&h) {
            return;
        }
        self.stop(doc);
        let (cmds, to) = edit::next(&h.at(), copy, set.step(h.a().frame_rate));
        if cmds.is_empty() || self.run(doc, cmds) {
            self.go(doc, to);
        }
    }

    fn stretch(&mut self, doc: &mut Doc, n: i32) {
        let Some(h) = self.here(doc) else { return };
        if self.may_edit(&h) {
            let c = edit::stretch(&h.at(), n);
            self.run(doc, c);
        }
    }

    fn remove_cel(&mut self, doc: &mut Doc) {
        if let Some(h) = self.here(doc) {
            self.remove_at(doc, &h);
        }
    }

    /// `h` の絵を消す
    fn remove_at(&mut self, doc: &mut Doc, h: &Here) {
        if self.may_edit(h) {
            let (c, to) = edit::remove(&h.at());
            if self.run(doc, c) {
                self.go(doc, to);
            }
        }
    }

    /// 今のレイヤーを変えてよいか（ロック中・隠しているなら、理由を知らせる）
    fn may_edit(&mut self, h: &Here) -> bool {
        let l = h.at().layer();
        if l.locked {
            self.say = Some(tf!("レイヤー「{}」はロックしています", l.name));
        } else if l.hidden {
            self.say = Some(tf!("レイヤー「{}」は隠しています (目の印で出せます)", l.name));
        }
        !l.locked && !l.hidden
    }

    /// 選んでいるものを消す
    fn delete(&mut self, doc: &mut Doc) {
        let Some(h) = self.here(doc) else { return };
        let sel = self.sel().to_vec();
        if sel.is_empty() || !self.may_edit(&h) {
            return;
        }
        let left = h.items().iter().enumerate().filter(|(i, _)| !sel.contains(i)).map(|(_, i)| i.clone()).collect();
        if self.run(doc, vec![h.at().set_items(left)]) {
            self.select(Vec::new());
        }
    }

    /// コピー。選んでいなければ、今の絵の全部
    fn copy(&mut self, h: &Here) -> usize {
        let sel = self.sel().to_vec();
        let list: Vec<Item> = if sel.is_empty() { h.items().to_vec() } else { sel.iter().filter_map(|k| h.items().get(*k)).cloned().collect() };
        if !list.is_empty() {
            let mut symbols = Vec::new();
            parts_in(&list).for_each(|id| used_symbols(h.a(), id, &mut symbols));
            self.copied = Copied { items: list, from: h.a().id.clone(), symbols };
        }
        self.copied.items.len()
    }

    /// 今の絵に貼り付ける（同じ所に。同じ名前は付け直す）
    fn paste(&mut self, doc: &mut Doc) {
        let Some(h) = self.here(doc) else { return };
        if self.copied.items.is_empty() || !self.may_edit(&h) {
            return;
        }
        let (mut cmds, names) = self.bring(h.a());
        let mut items = h.items().to_vec();
        let from = items.len();
        for mut it in renamed(&self.copied.items, &names) {
            // 名前は、同じ絵の中で重ならないように（補間のつなぎ先・親としての名前は、空いていれば残す）
            if it.id.as_ref().is_some_and(|id| items.iter().any(|x| x.id.as_ref() == Some(id))) {
                it.id = None;
            }
            items.push(it);
        }
        let n = items.len();
        cmds.push(h.at().set_items(items));
        if self.run(doc, cmds) {
            self.tool = Tool::Select;
            self.select((from..n).collect());
        }
    }

    /// コピーしたものが使う部品のうち、アニメーション `a` にないものを足すコマンドと、ID の付け替え方
    fn bring(&self, a: &Animation) -> (Vec<Command>, HashMap<String, String>) {
        let mut used: std::collections::HashSet<String> = a.symbols.iter().map(|s| s.id.clone()).collect();
        let (mut cmds, mut names) = (Vec::new(), HashMap::new());
        for s in &self.copied.symbols {
            if self.copied.from == a.id && a.symbol(&s.id).is_some() {
                continue;
            }
            let mut s = s.clone();
            for c in s.layers.iter_mut().flat_map(|l| &mut l.cels) {
                if parts_in(&c.items).any(|id| names.contains_key(id)) {
                    c.items = renamed(&c.items, &names).into();
                }
            }
            // 前に貼ったときに足した、同じ中身のものがあれば、それを使う
            let same = a.symbols.iter().find(|x| x.name == s.name && x.length == s.length && x.layers == s.layers).map(|x| x.id.clone());
            let to = same.unwrap_or_else(|| {
                let id = edit::fresh(&mut used, "sy");
                cmds.push(Command::SetSymbol { animation_id: a.id.clone(), symbol_id: Some(id.clone()), name: Some(s.name), length: Some(s.length), layers: Some(s.layers) });
                id
            });
            names.insert(s.id, to);
        }
        (cmds, names)
    }

    /// 選んでいるものを、部品（シンボル）にまとめる
    fn make_symbol(&mut self, doc: &mut Doc) {
        let Some(h) = self.here(doc) else { return };
        let sel = self.sel().to_vec();
        if sel.is_empty() || !self.may_edit(&h) {
            return;
        }
        let parts = h.parts(h.a(), h.l);
        let Some(f) = pick::Frame::of(self.paper.hand(), &h.p, h.items(), &parts, &sel) else { return };
        let world: Vec<geom::Mat> = parts.iter().map(|p| p.m).collect();
        let n = h.a().symbols.len();
        if let Some((cmds, at)) = edit::to_symbol(&h.at(), &sel, &world, f.at(0.0, 0.0).map(f64::round), tf!("部品 {n}")) {
            if self.run(doc, cmds) {
                self.select(vec![at]);
            }
        }
    }

    /// キー操作。使ったら true（ほかのキーは、いつもの処理へ）
    pub fn keys(&mut self, ctx: &egui::Context, doc: &mut Doc, set: &mut Settings) -> bool {
        if !self.is_open() {
            return false;
        }
        let mods = ctx.input(lemonteavideo_ui::key_modifiers);
        let (ctrl, shift, alt) = (mods.command, mods.shift, mods.alt);
        let hit = |k: Key| ctx.input(|i| i.key_pressed(k));
        let Some(h) = self.here(doc) else { return true };
        let selecting = self.tool == Tool::Select && !self.sel().is_empty();
        let tapped = self.paper.space(ctx);
        // 描いている途中は、やめるキーだけ
        if self.paper.busy() {
            if hit(Key::Escape) {
                self.paper.cancel();
            }
            return true;
        }
        let (copy, cut, paste) = ctx.input(|i| {
            let has = |f: &dyn Fn(&egui::Event) -> bool| i.events.iter().any(f);
            (has(&|e| matches!(e, egui::Event::Copy)), has(&|e| matches!(e, egui::Event::Cut)), has(&|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_))))
        });
        // 点で描いている途中: 「元に戻す」と Backspace・Delete は、最後の点だけを外す。ほかの編集とフレームの移動は、先に線を終える
        let mut h = h;
        if self.paper.pointing() {
            if (ctrl && !shift && hit(Key::Z)) || hit(Key::Backspace) || hit(Key::Delete) {
                self.drop_point(doc, &h, set);
                return true;
            }
            let moves = [Key::F5, Key::F6, Key::F7, Key::F8, Key::Comma, Key::Period, Key::Home, Key::End, Key::ArrowLeft, Key::ArrowRight, Key::ArrowUp, Key::ArrowDown];
            if tapped || copy || cut || paste || (ctrl && [Key::Z, Key::Y, Key::A, Key::D].into_iter().any(hit)) || moves.into_iter().any(hit) {
                self.end_points(doc);
                let Some(n) = self.here(doc) else { return true };
                h = n;
            }
        }
        if ctrl {
            if hit(Key::Z) {
                self.stop(doc);
                if shift { doc.redo() } else { doc.undo() };
            }
            if hit(Key::Y) {
                self.stop(doc);
                doc.redo();
            }
            if hit(Key::A) {
                self.set_tool(doc, Tool::Select);
                self.select((0..h.items().len()).collect());
            }
            if hit(Key::D) && !self.sel().is_empty() {
                self.copy(&h);
                self.paste(doc);
            }
            if hit(Key::Num0) {
                self.fit();
            }
        } else {
            for t in Tool::ALL {
                if !alt && hit(t.key().0) {
                    self.set_tool(doc, t);
                }
            }
            if hit(Key::Enter) && !self.end_points(doc) {
                self.toggle(doc);
            }
            if hit(Key::OpenBracket) || hit(Key::CloseBracket) {
                let up = hit(Key::CloseBracket);
                let v = if self.tool == Tool::Erase { &mut set.erase_size } else { &mut set.size };
                *v = side::next_size(*v, up);
                self.changed = true;
            }
            if hit(Key::Comma) {
                self.jump(doc, -1);
            }
            if hit(Key::Period) {
                self.jump(doc, 1);
            }
        }
        // 紙の拡大・縮小（見えている所の真ん中を中心に）
        let zoom = if hit(Key::Plus) || hit(Key::Equals) { 1.25 } else if hit(Key::Minus) { 0.8 } else { 1.0 };
        if zoom != 1.0 {
            let c = self.cam(&h);
            let mid = self.paper.center(c);
            let z = (c.z * zoom).clamp(paper::ZOOM.0, paper::ZOOM.1);
            if let Some(v) = self.view() {
                v.cam = Some(Cam { z, x: c.x + mid[0] * (c.z - z), y: c.y + mid[1] * (c.z - z) });
            }
        }
        // 紙を動かすのに使わなかったスペースキーは、再生・停止
        if tapped {
            self.toggle(doc);
        }
        if hit(Key::F5) {
            self.stretch(doc, if shift { -1 } else { 1 });
        }
        if hit(Key::F6) {
            if shift { self.remove_cel(doc) } else { self.next(doc, true, set) }
        }
        if hit(Key::F7) {
            self.next(doc, false, set);
        }
        if hit(Key::F8) {
            self.make_symbol(doc);
        }
        let count = |k: Key| ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if *key == k)).count() as i64);
        let (dx, dy) = (count(Key::ArrowRight) - count(Key::ArrowLeft), count(Key::ArrowDown) - count(Key::ArrowUp));
        if selecting && (dx, dy) != (0, 0) {
            let k = if shift { 10.0 } else { 1.0 };
            self.nudge(doc, [dx as f64 * k, dy as f64 * k]);
        } else if dx != 0 {
            self.stop(doc);
            let step = if shift { h.a().frame_rate.as_f64().round() as i64 } else { 1 };
            self.go(doc, (h.f as i64 + dx * step).max(0) as u32);
        }
        if hit(Key::Home) {
            self.go(doc, 0);
        }
        if hit(Key::End) {
            self.go(doc, u32::MAX);
        }
        if hit(Key::Delete) || hit(Key::Backspace) {
            self.delete(doc);
        }
        if hit(Key::Escape) && !self.paper.drop_points() {
            self.select(Vec::new());
        }
        if copy || cut {
            let n = self.copy(&h);
            if n > 0 {
                // 貼り付けのキーは、OS のクリップボードに文字がないと届かない
                ctx.copy_text(tf!("アニメーションの絵 {n} 個"));
                self.say = Some(tf!("{n} 個をコピーしました"));
                if cut {
                    self.delete(doc);
                }
            }
        }
        if paste {
            self.paste(doc);
        }
        true
    }

    /// 選んでいるものを `d` だけ動かす
    fn nudge(&mut self, doc: &mut Doc, d: [f64; 2]) {
        let Some(h) = self.here(doc) else { return };
        if !self.may_edit(&h) {
            return;
        }
        let parts = h.parts(h.a(), h.l);
        let sel = self.sel().to_vec();
        let f = pick::Frame { m: geom::IDENTITY, b: [0.0; 4], pivot: [0.0; 2], single: false };
        let new = pick::drag(pick::Grip::Move, &f, &h.at().now(), &parts, &sel, [0.0; 2], d, false);
        self.put_items(doc, &h, &sel, new, Some("draw-nudge"));
    }

    /// 選んだもの `sel` を `new` に置き替える（補間の途中のフレームなら、その場に絵を作って）。`merge` は、続けて動かす操作をまとめる名前
    fn put_items(&mut self, doc: &mut Doc, h: &Here, sel: &[usize], new: Vec<Item>, merge: Option<&str>) {
        let mut items = h.at().now().into_owned();
        for (k, n) in sel.iter().zip(new) {
            items[*k] = n;
        }
        let c = h.at().set_now(items);
        let r = match merge {
            Some(m) => doc.apply_batch_merged(c, &format!("{m} {} {} {} {sel:?}", h.a().id, h.s().id, h.f)),
            None => doc.apply_batch(c),
        };
        if let Err(e) = r {
            self.say = Some(e);
        }
    }

    fn set_tool(&mut self, doc: &mut Doc, t: Tool) {
        self.end_points(doc);
        self.tool = t;
        if t != Tool::Select {
            self.select(Vec::new());
        }
    }

    fn fit(&mut self) {
        if let Some(v) = self.view() {
            v.cam = None;
        }
    }

    /// 下に敷く映像: つながったクリップより下のトラックだけの、タイムライン
    pub fn below(&mut self, doc: &mut Doc, set: &Settings) -> Option<Below> {
        if !set.under || doc.seq().settings.vr.is_vr() {
            return None;
        }
        let id = self.now.clone()?;
        let v = self.views.get(&id)?;
        let a = doc.editor.project.animation(&id)?;
        // シンボルの中では、位置が分からないので敷かない
        (v.symbol == a.root).then_some(())?;
        let link = v.link.clone()?;
        let (w, h) = (a.width as f64, a.height as f64);
        let s = doc.seq();
        let (tw, th) = (s.settings.width, s.settings.height);
        let clip = find_clip(s, &link.clip)?.clone();
        let key = (doc.revision(), link.clip.clone());
        if self.below.as_ref().is_none_or(|b| b.0 != key) {
            let mut p = (*doc.shared()).clone();
            let s = p.sequence_mut(&link.timeline)?;
            let own = s.tracks.iter().position(|t| t.clips.iter().any(|c| c.id == link.clip))?;
            s.tracks.iter_mut().skip(own).filter(|t| t.kind == lemonteavideo_core::TrackKind::Video).for_each(|t| t.clips.clear());
            // 描いているアニメーションが下で使われていなければ、外す（線を 1 本描くたびに、同じ映像を合成し直さない）
            let used = p.sequences.iter().flat_map(|s| &s.tracks).flat_map(|t| &t.clips).any(|c| matches!(&c.source, ClipSource::Animation { animation_id, .. } if *animation_id == id));
            if !used {
                p.animations.retain(|a| a.id != id);
            }
            p.next_id = 0;
            self.below = Some(match self.below.take() {
                Some((_, old, no)) if *old == p => (key, old, no),
                old => (key, Arc::new(p), old.map_or(0, |o| o.2) + 1),
            });
        }
        let t = doc.preview_time();
        let tf = clip.transform_at(clip.local_time_f64(t));
        let m = geom::invert(&lemonteavideo_render::compose::clip_matrix(tf.as_ref(), w, h, tw, th))?;
        let (_, project, no) = self.below.as_ref()?;
        // 見え方が変わっている途中でも読み込みを開き直しすぎないように、幅は 128 画素ごと（`preview_size` がさらに整える）
        let z = self.paper.zoom().unwrap_or(1.0);
        let width = ((tw as f64 * m[0].hypot(m[1]) * z) / 128.0).ceil() * 128.0;
        Some(Below { project: project.clone(), revision: BELOW | *no, t, m, width })
    }
}

fn find_clip<'a>(s: &'a lemonteavideo_core::Sequence, id: &str) -> Option<&'a Clip> {
    s.tracks.iter().flat_map(|t| &t.clips).find(|c| c.id == id)
}

fn col(c: Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// 紙での太さの倍率: 線の太さ・すき間の設定は、短い辺が 1080 の紙での値なので、8K の紙でも同じ見た目の太さになるように掛ける
fn unit_of(a: &Animation) -> f64 {
    a.width.min(a.height).max(1) as f64 / 1080.0
}

#[cfg(test)]
mod tests;

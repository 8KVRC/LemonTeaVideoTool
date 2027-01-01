//! スライサーの窓: 動画・音声のファイルを切り分けて、鍵に割り当てる。
//!
//! 上に素材の波形（切り分けた所は、その上の帯）、下に鍵ごとのパッド、右に選んでいるスライスと鳴らし方。
//! 切り分けたものは、トラックの音源（`Source::Slicer`）として、曲の編集コマンドで変える。

use crate::files;
use crate::rec_ui::pressed;
use crate::parts::{COLORS, alpha, on_color, text_in};
use crate::reel::{self, Key as Part, Reels, Screen};
use crate::view::Cx;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Id, Key, Rect, RichText, Sense, Stroke, pos2, vec2};
use lemonteavideo_i18n::{nt, tf, tr};
use lemonteavideo_song::model::{Stretch, Track, TrackKind};
use lemonteavideo_media::midi::What;
use lemonteavideo_song::slicer::{After, FIRST, FULL, LOUD, Long, SECS, Slice, Slicer};
use lemonteavideo_song::{Media, Op, Song, theory};
use lemonteavideo_sound::event::Kind;
use lemonteavideo_sound::pcm::Pcm;
use lemonteavideo_sound::slicer;
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::range_bar::{Grab, Moved, RangeBar, THICK};
use lemonteavideo_ui::theme::{Pal, primary_button};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// 自動で切り分けるときの、分け方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum How {
    #[default]
    Onsets,
    Sounding,
    Equal,
    Beats,
}

const HOWS: [(How, &str, &str); 4] = [
    (How::Onsets, nt!("音の始まりで"), nt!("言い始め・打つ音など、音が大きく変わる所で切ります")),
    (How::Sounding, nt!("音のある所だけ"), nt!("静かな所で分けて、声や音のある所だけを取り出します")),
    (How::Equal, nt!("同じ長さに"), nt!("決めた数に、同じ長さで分けます")),
    (How::Beats, nt!("曲の拍で"), nt!("曲のテンポの拍の長さで分けます。リズムの付いた素材に")),
];

/// 拍の長さ（4 分音符を 1 として）
const BEATS: [(f64, &str); 5] = [(4.0, nt!("1 小節 (4 拍)")), (2.0, nt!("2 拍")), (1.0, nt!("1 拍")), (0.5, nt!("半拍")), (0.25, nt!("1/4 拍"))];

#[derive(Clone, Debug)]
struct Auto {
    how: How,
    /// 細かさ（0〜100）
    fine: f64,
    /// これより短い静かな所では分けない（秒）
    gap: f64,
    count: usize,
    beat: usize,
}

impl Default for Auto {
    fn default() -> Self {
        Auto { how: How::Onsets, fine: 50.0, gap: 0.15, count: 8, beat: 2 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Drag {
    #[default]
    None,
    /// 範囲をなぞっている
    Range { from: f64, moved: bool },
    /// `off` は、つかんだ所から端まで（秒）
    Edge { id: u32, right: bool, off: f64, moved: bool },
    /// つかんだ所と、もとの始まり
    Move { id: u32, grab: f64, from: f64, moved: bool },
}

/// 鳴らしているスライス
#[derive(Clone, Debug)]
struct Ring {
    id: u32,
    /// 鳴らしたトラックと鍵（別のトラックを開いたあとでも、止められるように）
    track: String,
    key: u8,
    at: Instant,
    /// 鳴らす長さ
    secs: f64,
}

/// 裏で調べている・調べた、音の始まり
struct Heard {
    path: String,
    rx: Option<Receiver<Vec<f64>>>,
    list: Arc<Vec<f64>>,
}

/// 自動で切り分けている間
struct Cutting {
    rx: Receiver<Vec<(f64, f64)>>,
    track: String,
    media: String,
    range: (f64, f64),
}

/// 横の表示: 左端の秒と、1 秒の幅（画素）。幅が 0 なら、全体が入るように合わせる
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Span {
    left: f64,
    px: f64,
}

impl Span {
    fn x(&self, t: f64) -> f32 {
        ((t - self.left) * self.px) as f32
    }

    fn t(&self, x: f32) -> f64 {
        self.left + x as f64 / self.px
    }

    /// 全体が入る幅から、1 サンプルほどまで（とても短い素材では、全体が入る幅がいちばん細かい）
    fn limit(px: f64, w: f32, all: f64) -> f64 {
        let least = w as f64 / all.max(1e-3);
        px.clamp(least, least.max(20_000.0))
    }

    /// `x` の所を動かさずに `k` 倍する。はみ出さないように
    fn zoom(&mut self, x: f32, k: f64, w: f32, all: f64) {
        let t = self.t(x);
        self.px = Self::limit(self.px * k, w, all);
        self.left = t - x as f64 / self.px;
        self.keep(w, all);
    }

    fn keep(&mut self, w: f32, all: f64) {
        self.left = self.left.clamp(0.0, (all - w as f64 / self.px).max(0.0));
    }

    fn fit(&mut self, a: f64, b: f64, w: f32, all: f64) {
        let pad = (b - a) * 0.08;
        self.px = Self::limit(w as f64 / (b - a + pad * 2.0).max(0.01), w, all);
        self.left = a - pad;
        self.keep(w, all);
    }
}

/// 絵を撮るときに、窓の中で 1 度だけ呼ぶもの（自己テスト）
type Snap = Box<dyn FnOnce(&egui::Context)>;

/// 窓の状態
#[derive(Default)]
pub struct Look {
    /// 開いているトラック
    pub track: Option<String>,
    /// ファイルを選んで始める（中身は、付けるトラック。None なら新しいトラック）
    pub ask: Option<Option<String>>,
    /// 見ている素材
    media: Option<String>,
    span: Span,
    range: Option<(f64, f64)>,
    /// 聞き始める所
    cursor: f64,
    pick: BTreeSet<u32>,
    drag: Drag,
    auto: Auto,
    heard: Option<Heard>,
    cutting: Option<Cutting>,
    ring: Option<Ring>,
    /// MIDI キーボードで弾いた音（トラックと番号。新しい順。「止める」で止める）
    struck: Vec<(String, u32)>,
    /// 聞いている素材
    hearing: Option<String>,
    screen: Screen,
    /// パッドとフィルムの小さい絵
    small: HashMap<(String, i64), Screen>,
    pub snap: Option<Snap>,
    /// 素材が読めたら、すぐに自動で切り分ける（自己テスト）
    pub auto_now: bool,
    /// 前に描いた、スライスの帯と波形の場所
    lane: Option<Rect>,
    wave: Option<Rect>,
}

/// スライスの色
fn color(s: &Slice) -> Color32 {
    let [r, g, b] = COLORS[s.keys[0] as usize % COLORS.len()];
    Color32::from_rgb(r, g, b)
}

fn key_text(s: &Slice) -> String {
    let n = |k: u8| theory::shown(k, false);
    if s.keys[0] == s.keys[1] { n(s.keys[0]) } else { tf!("{}〜{}", n(s.keys[0]), n(s.keys[1])) }
}

fn secs(v: f64) -> String {
    if v < 60.0 { format!("{v:.3}") } else { format!("{}:{:06.3}", (v / 60.0) as u32, v % 60.0) }
}

/// ファイルを素材にする（同じファイルがあれば、それ）。返すのは、素材の ID と、曲が変わったか
fn add_media(cx: &mut Cx, list: &[PathBuf]) -> (Vec<String>, bool) {
    let mut ops = Vec::new();
    let mut paths = Vec::new();
    for p in list {
        match files::media(p) {
            Ok(m) => {
                paths.push(m.path.clone());
                // もうあるものは、足さない（1.1.0 までに足した動画に、映像の大きさを入れるときのほかは）
                if cx.doc.song().media.iter().find(|x| x.path == m.path).is_none_or(|x| x.video.is_none() && m.video.is_some()) {
                    ops.push(Op::AddMedia { media: m });
                }
            }
            Err(e) => cx.complain(e),
        }
    }
    let new = cx.doc.apply_all(ops).is_some();
    let song = cx.doc.song();
    (paths.iter().filter_map(|p| song.media.iter().find(|m| m.path == *p)).map(|m| m.id.clone()).collect(), new)
}

fn set(id: &str, p: Slicer) -> Op {
    Op::SetTrack { id: id.into(), name: None, color: None, source: Some(p.into_source()), fixed: None, index: None }
}

/// 新しいスライサーのトラックを足す。`more` なら、前の操作の続き（取り消しの段を増やさない）
fn add_track(cx: &mut Cx, name: &str, p: Slicer, more: bool) -> Option<String> {
    let name = cx.doc.fresh_name(name);
    let track = Track { name, kind: TrackKind::Notes, source: p.into_source(), ..Default::default() };
    if !more {
        return cx.doc.add_track(track);
    }
    let index = cx.doc.track.as_ref().and_then(|t| cx.doc.song().track_index(t)).map(|i| i + 1);
    let id = cx.doc.amend(vec![Op::AddTrack { track, index }])?.created.into_iter().next()?;
    cx.doc.track = Some(id.clone());
    Some(id)
}

fn stem(m: &Media) -> String {
    std::path::Path::new(m.name()).file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// 素材 `m` を、トラック `on`（None なら新しいトラック）で切り分け始める。`range` は、はじめに選んでおく範囲
pub fn open(cx: &mut Cx, m: &str, on: Option<String>, range: Option<(f64, f64)>) {
    // 1.1.0 までに音声として足した動画には、映像の大きさが入っていないので、調べて入れる
    let old = cx.doc.song().media(m).filter(|m| m.video.is_none()).map(|m| PathBuf::from(&m.path));
    let new = old.filter(|p| p.is_file()).is_some_and(|p| add_media(cx, &[p]).1);
    open_after(cx, m, on, range, new);
}

fn open_after(cx: &mut Cx, m: &str, on: Option<String>, range: Option<(f64, f64)>, more: bool) {
    let song = cx.doc.song().clone();
    let Some(a) = song.media(m) else { return };
    let track = match on {
        // 音色の違うトラックなら、スライサーにする
        Some(id) => match song.track(&id) {
            Some(t) if t.slicer().is_some() => Some(id),
            Some(_) => {
                let op = set(&id, Slicer::default());
                if more { cx.doc.amend(vec![op]) } else { cx.doc.apply(op) }.map(|_| id)
            }
            None => None,
        },
        None => add_track(cx, &stem(a), Slicer::default(), more),
    };
    if let Some(t) = track {
        show_track(cx, &t);
        let l = &mut cx.view.slicer;
        (l.media, l.range, l.span) = (Some(m.into()), range, Span::default());
    }
}

/// もうあるスライサーのトラックを開く
pub fn show_track(cx: &mut Cx, id: &str) {
    let mut old = std::mem::take(&mut cx.view.slicer);
    // 前の窓で鳴らしていた素材とスライスを止める
    old.hush(cx);
    let Look { snap, auto, .. } = old;
    cx.view.slicer = Look { track: Some(id.into()), snap, auto, ..Default::default() };
}

/// ファイルを、スライサーのトラックの素材に足して開く
pub fn add_files(cx: &mut Cx, list: &[PathBuf], on: Option<String>) {
    let (ids, new) = add_media(cx, list);
    if let Some(m) = ids.first() {
        open_after(cx, m, on, None, new);
    }
}

/// メニューの項目（押したら true）
pub fn item(ui: &mut egui::Ui) -> bool {
    let r = ui.button(tr!("動画・音声を切り分けて鳴らす (スライサー)...")).on_hover_text(tr!("動画や音声のファイルを細かく分けて、音符で鳴らします。動画なら、映像も一緒に切り替わります")).clicked();
    if r {
        ui.close();
    }
    r
}

/// 右の欄: 選んでいるトラックがスライサーのとき
pub fn inspect(ui: &mut egui::Ui, cx: &mut Cx, t: &Track, p: &Slicer) {
    ui.label(RichText::new(if p.slices.is_empty() { tr!("まだ切り分けていません").to_string() } else { tf!("スライス: {} 個", p.slices.len()) }).weak());
    ui.horizontal_wrapped(|ui| {
        if ui.add(primary_button(ui, tr!("切り分ける画面を開く"))).clicked() {
            show_track(cx, &t.id);
        }
        let mut film = cx.view.film;
        if ui.checkbox(&mut film, tr!("映像を見る")).on_hover_text(tr!("鳴っているスライスの映像を、曲に合わせて別の窓に出します")).changed() {
            cx.view.film = film;
        }
    });
}

/// 自己テスト: 音の始まりが見つからない素材を、同じ長さに切り分ける
pub fn try_even(cx: &mut Cx, count: usize) {
    let l = &mut cx.view.slicer;
    (l.auto.how, l.auto.count, l.auto_now) = (How::Equal, count, true);
}

/// 自己テスト: 音符を並べて、`nth` 番目のスライスでメロディーを弾くトラックを作る
pub fn try_notes(cx: &mut Cx, id: &str, nth: usize) {
    let Some(t) = cx.doc.song().track(id).cloned() else { return };
    let Some(p) = t.slicer().cloned() else { return };
    let mut look = std::mem::take(&mut cx.view.slicer);
    look.notes(cx, &t, &p);
    if let Some(s) = p.slices.get(nth) {
        look.melody(cx, &p, s);
    }
    if cx.view.slicer.track.is_none() {
        cx.view.slicer = look;
    }
}

/// 鍵の名前（スライサーのトラックなら、割り当てたスライスの名前）
pub fn key_name(p: &Slicer, key: u8) -> Option<String> {
    p.at(key).next().map(|s| if s.name.is_empty() { tf!("{} スライス {}", theory::shown(key, false), s.id) } else { s.name.clone() })
}

/// スライスの名前 `s` の鍵。同じ名前がいくつもあれば、`now`（今の鍵）を先に
pub fn key_named(p: &Slicer, s: &str, now: u8) -> Option<u8> {
    let is = |k: &u8| key_name(p, *k).is_some_and(|n| n == s.trim());
    Some(now).filter(is).or_else(|| p.slices.iter().map(|x| x.keys[0]).find(is))
}

/// 窓を出す
pub fn show(ctx: &egui::Context, cx: &mut Cx, reels: &Reels) {
    let mut look = std::mem::take(&mut cx.view.slicer);
    look.run(ctx, cx, reels);
    // 窓の中で、別のトラックを開いたとき
    if cx.view.slicer.track.is_none() && cx.view.slicer.ask.is_none() {
        cx.view.slicer = look;
    } else {
        look.hush(cx);
    }
}

impl Look {
    fn close(&mut self, cx: &mut Cx, reels: &Reels) {
        self.hush(cx);
        reels.want("slicer", Vec::new());
        let auto = self.auto.clone();
        *self = Look { auto, ..Default::default() };
    }

    fn run(&mut self, ctx: &egui::Context, cx: &mut Cx, reels: &Reels) {
        if let Some(on) = self.ask.take() {
            if let Some(v) = rfd::FileDialog::new().set_title(tr!("切り分けるファイルを選ぶ")).add_filter(tr!("動画・音声のファイル"), files::AUDIO).pick_files() {
                add_files(cx, &v, on);
            }
            return;
        }
        let Some(id) = self.track.clone() else { return };
        let Some(t) = cx.doc.song().track(&id).filter(|t| t.slicer().is_some()).cloned() else { return self.close(cx, reels) };
        let title = tf!("スライサー: {} - {}", crate::doc::track_name(&t), lemonteavideo_ui::APP_TITLE);
        let b = egui::ViewportBuilder::default().with_title(lemonteavideo_i18n::flat(&title)).with_inner_size([1180.0, 720.0]).with_min_inner_size([760.0, 480.0]).with_icon(Arc::new(lemonteavideo_ui::app_icon()));
        let mut open = true;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("daw-slicer"), b, |ui, _class| {
            let v = ui.ctx().clone();
            open = !v.input(|i| i.viewport().close_requested());
            let files: Vec<PathBuf> = v.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
            if !files.is_empty() {
                if let Some(m) = add_media(cx, &files).0.first() {
                    self.hush(cx);
                    self.watch(m);
                }
            }
            self.inside(ui, cx, reels);
            if let Some(f) = self.snap.take() {
                f(&v);
            }
        });
        if !open {
            self.close(cx, reels);
        }
    }

    /// 窓の中身
    fn inside(&mut self, ui: &mut egui::Ui, cx: &mut Cx, reels: &Reels) {
        self.finish(cx);
        let Some((song, _, p)) = self.now(cx) else { return };
        // 見ている素材（なくなっていれば、はじめのスライスのもの）
        if self.media.as_ref().is_none_or(|m| song.media(m).is_none()) {
            self.media = p.slices.first().map(|s| s.media.clone());
            self.span = Span::default();
        }
        self.pick.retain(|i| p.slice(*i).is_some());
        self.played(cx, &p);
        self.body(ui, cx, reels);
        // ボタンを離したら、ドラッグ中の編集を 1 段にまとめて終える
        if ui.ctx().input(|i| i.pointer.any_released()) {
            cx.doc.end_drag();
        }
    }

    /// 今の曲・トラック・切り分け方
    fn now(&self, cx: &Cx) -> Option<(Arc<Song>, Arc<Track>, Arc<Slicer>)> {
        let song = cx.doc.song().clone();
        let t = song.track(self.track.as_ref()?)?.clone();
        let p = t.slicer()?.clone();
        Some((song, t, p))
    }

    /// 見る素材を替える
    fn watch(&mut self, m: &str) {
        (self.media, self.span, self.range, self.cursor, self.heard) = (Some(m.into()), Span::default(), None, 0.0, None);
    }

    fn body(&mut self, root: &mut egui::Ui, cx: &mut Cx, reels: &Reels) {
        let Some((song, t, p)) = self.now(cx) else { return };
        let media = self.media.as_ref().and_then(|m| song.media(m)).cloned();
        let sound = media.as_ref().and_then(|m| cx.player.bank().view(&song).media(m));
        let pcm = sound.as_ref().map(|s| s.pcm.clone());
        self.keys(root.ctx(), cx, &t, &p, media.as_deref(), pcm.as_ref());
        // キーで変わったあとの形から（取り消し・消すなど）
        let Some((song, t, p)) = self.now(cx) else { return };
        let (song, t, p) = (&song, &t, &p);
        if let (true, Some(m), Some(pcm)) = (self.auto_now, &media, &pcm) {
            self.auto_now = false;
            self.start(root.ctx(), cx, song, t, m, pcm);
        }
        egui::Panel::top("slicer-top").show(root, |ui| {
            ui.add_space(3.0);
            self.tools(ui, cx, song, t, p, media.as_deref(), pcm.as_ref());
            ui.add_space(3.0);
        });
        egui::Panel::right("slicer-side").resizable(true).default_size(316.0).min_size(270.0).max_size(520.0).show(root, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.preview(ui, cx, song, p, media.as_deref(), reels);
                self.chosen(ui, cx, song, t, p);
                self.manner(ui, cx, t, p);
            });
        });
        egui::Panel::bottom("slicer-pads").resizable(true).default_size(222.0).min_size(110.0).show(root, |ui| {
            ui.set_min_height(ui.available_height());
            self.pads(ui, cx, song, t, p, reels);
        });
        egui::CentralPanel::default().frame(egui::Frame::new()).show(root, |ui| match &media {
            Some(m) => self.wave(ui, cx, t, p, m, sound.as_ref(), reels),
            None => {
                let r = ui.max_rect();
                ui.painter().text(r.center() - vec2(0.0, 26.0), Align2::CENTER_CENTER, tr!("動画か音声のファイルをここへドロップするか、下のボタンで選んでください"), FontId::proportional(15.0), Pal::of(ui).text_weak());
                let b = Rect::from_center_size(r.center() + vec2(0.0, 14.0), vec2(200.0, 34.0));
                if ui.put(b, primary_button(ui, tr!("ファイルを選ぶ..."))).clicked() {
                    self.choose(cx);
                }
            }
        });
    }

    fn choose(&mut self, cx: &mut Cx) {
        if let Some(v) = rfd::FileDialog::new().set_title(tr!("切り分けるファイルを選ぶ")).add_filter(tr!("動画・音声のファイル"), files::AUDIO).pick_files() {
            if let Some(m) = add_media(cx, &v).0.first() {
                self.hush(cx);
                self.watch(m);
            }
        }
    }

    // ---- 聞く ------------------------------------------------------------------------------------------

    fn hush(&mut self, cx: &mut Cx) {
        cx.player.listen(None);
        self.hearing = None;
        // MIDI キーボードで弾いた、最後まで鳴る長いスライスも
        for (t, note) in self.struck.drain(..) {
            cx.player.send(&t, Kind::Hush(Some(note)));
        }
        if let Some(r) = self.ring.take() {
            cx.quiet(&r.track, r.key);
            cx.view.touch.take_if(|t| t.0 == r.track && t.1 == r.key);
        }
    }

    /// スライスを、始めから終わりまで鳴らす
    fn ring(&mut self, cx: &mut Cx, t: &Track, s: &Slice) {
        self.hush(cx);
        // 範囲のあるものは、もとの高さに近い鍵で
        let key = s.root.map_or(s.keys[0], |r| (r.round() as u8).clamp(s.keys[0], s.keys[1]));
        let secs = s.secs.min(20.0);
        cx.touch_for(&t.id, key, FULL, secs);
        self.ring = Some(Ring { id: s.id, track: t.id.clone(), key, at: Instant::now(), secs });
    }

    /// MIDI キーボードで弾いたスライスも、パッドを押したときと同じように見せる
    fn played(&mut self, cx: &Cx, p: &Slicer) {
        for e in &cx.view.midi.fresh {
            let Some((track, note)) = e.to.as_ref().filter(|t| Some(&t.0) == self.track.as_ref()) else { continue };
            let age = Duration::from_secs_f64(crate::midi_in::since(e.at).clamp(0.0, 1.0));
            match e.what {
                What::On { key, .. } => {
                    let Some(s) = p.at(key).next() else { continue };
                    self.struck.truncate(31);
                    self.struck.insert(0, (track.clone(), *note));
                    self.ring = Some(Ring { id: s.id, track: track.clone(), key, at: Instant::now() - age, secs: p.runs(s, key, 3600.0) });
                }
                What::Off { key } if !p.whole => {
                    if let Some(r) = self.ring.as_mut().filter(|r| r.key == key) {
                        r.secs = r.secs.min((r.at.elapsed().saturating_sub(age)).as_secs_f64());
                    }
                }
                _ => {}
            }
        }
    }

    /// 素材の `[a, b)` 秒を、そのまま聞く
    fn listen(&mut self, cx: &mut Cx, media: &str, pcm: &Arc<Pcm>, a: f64, b: f64) {
        self.hush(cx);
        cx.player.listen(Some((pcm.clone(), a, b)));
        self.hearing = Some(media.into());
    }

    /// 鳴らしているスライスと、始めてからの秒
    fn ringing(&self) -> Option<(&Ring, f64)> {
        self.ring.as_ref().map(|r| (r, r.at.elapsed().as_secs_f64())).filter(|(r, t)| *t < r.secs)
    }

    /// 鳴らしている所（素材 `media` の秒）
    fn sounding(&self, cx: &Cx, p: &Slicer, media: &str) -> Option<f64> {
        if let Some(t) = cx.player.listening() {
            return Some(t).filter(|_| self.hearing.as_deref() == Some(media));
        }
        let (r, t) = self.ringing()?;
        let s = p.slice(r.id).filter(|s| s.media == media)?;
        let t = (t - cx.player.output_ms() / 1000.0).max(0.0);
        Some(if s.reverse { s.end() - t } else { s.from + t })
    }

    fn play_or_stop(&mut self, cx: &mut Cx, t: &Track, p: &Slicer, m: Option<&Media>, pcm: Option<&Arc<Pcm>>) {
        let Some(m) = m else { return };
        if cx.player.listening().is_some() || self.ringing().is_some() {
            return self.hush(cx);
        }
        if let (Some((a, b)), Some(pcm)) = (self.range, pcm) {
            return self.listen(cx, &m.id, pcm, a, b);
        }
        if let Some(s) = self.pick.first().filter(|_| self.pick.len() == 1).and_then(|i| p.slice(*i)).cloned() {
            return self.ring(cx, t, &s);
        }
        if let Some(pcm) = pcm {
            self.listen(cx, &m.id, pcm, self.cursor, m.secs);
        }
    }

    fn keys(&mut self, ctx: &egui::Context, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>, m: Option<&Media>, pcm: Option<&Arc<Pcm>>) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (space, enter) = (pressed(ctx, Key::Space), pressed(ctx, Key::Enter));
        let (delete, undo, redo, all) = ctx.input_mut(|i| {
            let c = egui::Modifiers::COMMAND;
            let redo = i.consume_key(c | egui::Modifiers::SHIFT, Key::Z) || i.consume_key(c, Key::Y);
            (i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace), i.consume_key(c, Key::Z), redo, i.consume_key(c, Key::A))
        });
        if space {
            self.play_or_stop(cx, t, p, m, pcm);
        }
        if enter {
            self.cut_range(cx, t, p);
        }
        if delete {
            self.remove(cx, t, p);
        }
        if (undo || redo) && !cx.taping() {
            cx.doc.undo(redo);
        }
        if all {
            self.pick = p.slices.iter().map(|s| s.id).collect();
        }
    }

    // ---- 切り分ける ------------------------------------------------------------------------------------

    /// 選んだ範囲を、1 つのスライスにする
    fn cut_range(&mut self, cx: &mut Cx, t: &Track, p: &Slicer) {
        let (Some((a, b)), Some(m)) = (self.range, self.media.clone()) else { return };
        let mut n = p.clone();
        let id = n.next_id();
        n.slices.push(Slice::new(id, &m, a, (b - a).clamp(SECS.0, SECS.1), n.free_key()));
        if cx.doc.apply(set(&t.id, n)).is_some() {
            (self.pick, self.range) = ([id].into(), None);
        }
    }

    fn remove(&mut self, cx: &mut Cx, t: &Track, p: &Slicer) {
        if self.pick.is_empty() {
            return;
        }
        let mut n = p.clone();
        n.slices.retain(|s| !self.pick.contains(&s.id));
        cx.doc.apply(set(&t.id, n));
        self.pick.clear();
    }

    /// 裏で、自動で切り分ける所を探す
    fn start(&mut self, ctx: &egui::Context, cx: &mut Cx, song: &Song, t: &Track, m: &Media, pcm: &Arc<Pcm>) {
        let (a, b) = self.range.unwrap_or((0.0, m.secs));
        let (tx, rx) = channel();
        let (pcm, ctx, o) = (pcm.clone(), ctx.clone(), &self.auto);
        let how = match o.how {
            How::Onsets => slicer::How::Onsets(o.fine / 100.0),
            How::Sounding => slicer::How::Sounding(o.gap),
            How::Equal => slicer::How::Equal(o.count),
            How::Beats => slicer::How::Every(60.0 / song.map().bpm(cx.view.cursor).max(1.0) * BEATS[o.beat.min(BEATS.len() - 1)].0),
        };
        self.cutting = Some(Cutting { rx, track: t.id.clone(), media: m.id.clone(), range: (a, b) });
        std::thread::spawn(move || {
            tx.send(slicer::cut(&pcm, how, a, b)).ok();
            ctx.request_repaint();
        });
    }

    /// 探し終わったら、スライスにする
    fn finish(&mut self, cx: &mut Cx) {
        let Some(c) = &self.cutting else { return };
        let list = match c.rx.try_recv() {
            Ok(l) => l,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Vec::new(),
        };
        let Some(c) = self.cutting.take() else { return };
        let Some(p) = cx.doc.song().track(&c.track).and_then(|t| t.slicer()).cloned() else { return };
        if list.is_empty() {
            return cx.complain(tr!("切る所が見つかりませんでした。細かさを上げるか、別の分け方を試してください"));
        }
        let (n, made) = p.replaced(&c.media, c.range, &list);
        if cx.doc.apply(set(&c.track, n)).is_some() {
            if made.len() < list.len() {
                cx.complain(tf!("{} 個に分かれましたが、鍵が足りないので、はじめの {} 個だけを入れました。波形をなぞって範囲を選ぶと、そこだけを切り分けられます", list.len(), made.len()));
            } else {
                cx.say(tf!("{} 個のスライスに切り分けました", made.len()));
            }
            self.pick = made.first().copied().into_iter().collect();
        }
    }

    /// 上の行
    #[allow(clippy::too_many_arguments)]
    fn tools(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Arc<Track>, p: &Arc<Slicer>, media: Option<&Media>, pcm: Option<&Arc<Pcm>>) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!("素材"));
            egui::ComboBox::from_id_salt("slicer-media").width(190.0).truncate().selected_text(media.map_or(tr!("(なし)"), |m| m.name())).show_ui(ui, |ui| {
                for m in &song.media {
                    if ui.selectable_label(media.is_some_and(|x| x.id == m.id), m.name()).on_hover_text(&m.path).clicked() {
                        self.hush(cx);
                        self.watch(&m.id);
                    }
                }
            });
            if ui.button(tr!("足す...")).on_hover_text(tr!("別の動画・音声のファイルも、このトラックで使えるようにします。窓へドロップしても足せます")).clicked() {
                self.choose(cx);
            }
            ui.separator();
            let on = cx.player.listening().is_some() || self.ringing().is_some();
            let r = icons::button_text(ui, if on { Icon::Stop } else { Icon::Play }, if on { tr!("止める") } else { tr!("聞く") }, on, tr!("なぞった範囲か、選んだスライスを聞きます。どちらもなければ、線の所から (Space)"));
            if r.clicked() {
                self.play_or_stop(cx, t, p, media, pcm);
            }
            ui.separator();
            if ui.add_enabled(self.range.is_some(), egui::Button::new(tr!("範囲をスライスにする"))).on_hover_text(tr!("なぞった範囲を、空いている鍵に割り当てます (Enter)")).on_disabled_hover_text(tr!("波形をなぞって、範囲を選んでください")).clicked() {
                self.cut_range(cx, t, p);
            }
            let ready = media.is_some() && pcm.is_some() && self.cutting.is_none();
            ui.add_enabled_ui(ready, |ui| {
                egui::containers::menu::MenuButton::new(tr!("自動で切り分ける")).config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)).ui(ui, |ui| {
                    ui.set_width(330.0);
                    if self.auto_ui(ui)
                        && let (Some(m), Some(pcm)) = (media, pcm)
                    {
                        self.start(ui.ctx(), cx, song, t, m, pcm);
                        ui.close();
                    }
                });
            });
            if self.cutting.is_some() || media.is_some() && pcm.is_none() {
                ui.spinner();
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            ui.separator();
            let mut film = cx.view.film;
            if ui.checkbox(&mut film, tr!("映像を見る")).on_hover_text(tr!("鳴っているスライスの映像を、曲に合わせて別の窓に出します")).changed() {
                cx.view.film = film;
            }
        });
    }

    /// 自動で切り分けるときの決まり。始めるなら true
    fn auto_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let a = &mut self.auto;
        ui.label(RichText::new(tr!("分け方")).strong());
        for (h, name, tip) in HOWS {
            ui.radio_value(&mut a.how, h, lemonteavideo_i18n::tr(name)).on_hover_text(lemonteavideo_i18n::tr(tip));
        }
        ui.label(RichText::new(lemonteavideo_i18n::tr(HOWS.iter().find(|h| h.0 == a.how).map_or("", |h| h.2))).small().weak());
        ui.add_space(4.0);
        match a.how {
            How::Onsets => {
                ui.horizontal(|ui| {
                    ui.label(tr!("細かさ"));
                    ui.add(egui::Slider::new(&mut a.fine, 0.0..=100.0).fixed_decimals(0));
                });
            }
            How::Sounding => {
                ui.horizontal(|ui| {
                    ui.label(tr!("分ける間の長さ"));
                    ui.add(egui::DragValue::new(&mut a.gap).range(0.02..=5.0).speed(0.01).fixed_decimals(2).suffix(format!(" {}", tr!("秒"))));
                });
                ui.label(RichText::new(tr!("これより短い静かな所では、分けません")).small().weak());
            }
            How::Equal => {
                ui.horizontal(|ui| {
                    ui.label(tr!("分ける数"));
                    ui.add(egui::DragValue::new(&mut a.count).range(2..=128).speed(0.1));
                });
            }
            How::Beats => {
                ui.horizontal(|ui| {
                    ui.label(tr!("1 つの長さ"));
                    egui::ComboBox::from_id_salt("slicer-beat").selected_text(lemonteavideo_i18n::tr(BEATS[a.beat].1)).show_ui(ui, |ui| {
                        for (i, b) in BEATS.iter().enumerate() {
                            ui.selectable_value(&mut a.beat, i, lemonteavideo_i18n::tr(b.1));
                        }
                    });
                });
            }
        }
        ui.add_space(4.0);
        let text = if let Some((x, y)) = self.range { tf!("なぞった範囲 ({:.2} 秒) を切り分けます。その中の前のスライスは、入れ替わります", y - x) } else { tr!("素材の全体を切り分けます。この素材の前のスライスは、入れ替わります").into() };
        ui.label(RichText::new(text).small().weak());
        ui.add(primary_button(ui, tr!("切り分ける"))).clicked()
    }

    // ---- 波形 ------------------------------------------------------------------------------------------

    /// 音の始まりを、裏で探しておく（端を合わせるのと、目印に）
    fn hear(&mut self, ctx: &egui::Context, m: &Media, pcm: &Arc<Pcm>) -> Arc<Vec<f64>> {
        if self.heard.as_ref().is_none_or(|h| h.path != m.path) {
            let (tx, rx) = channel();
            let (pcm, ctx, all) = (pcm.clone(), ctx.clone(), m.secs);
            std::thread::spawn(move || {
                tx.send(slicer::onsets(&pcm, 0.0, all, 0.55)).ok();
                ctx.request_repaint();
            });
            self.heard = Some(Heard { path: m.path.clone(), rx: Some(rx), list: Arc::default() });
        }
        let Some(h) = &mut self.heard else { return Arc::default() };
        if let Some(l) = h.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            (h.list, h.rx) = (Arc::new(l), None);
        }
        h.list.clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn wave(&mut self, ui: &mut egui::Ui, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>, m: &Arc<Media>, sound: Option<&lemonteavideo_sound::bank::Sound>, reels: &Reels) {
        let pal = Pal::of(ui);
        let all = ui.max_rect();
        let bar = Rect::from_min_max(pos2(all.left(), all.bottom() - THICK), all.max);
        let body = Rect::from_min_max(all.min, pos2(all.right(), bar.top()));
        let w = body.width().max(1.0);
        if self.span.px <= 0.0 {
            match self.range {
                Some((a, b)) => self.span.fit(a, b, w, m.secs),
                None => self.span = Span { left: 0.0, px: w as f64 / m.secs.max(1e-3) },
            }
        }
        // 窓を広げたときも、全体が入るより小さくはしない
        self.span.px = self.span.px.max(w as f64 / m.secs.max(1e-3));
        self.span.keep(w, m.secs);
        let film_h = if m.video.is_some() { (body.height() * 0.2).clamp(30.0, 64.0) } else { 0.0 };
        let film = Rect::from_min_size(body.min, vec2(w, film_h));
        let ruler = Rect::from_min_size(film.left_bottom(), vec2(w, 18.0));
        let mine: Vec<&Slice> = p.slices.iter().filter(|s| s.media == m.id).collect();
        let rows = rows(&mine);
        let deep = rows.iter().copied().max().map_or(1, |r| r + 1).min(4);
        let row_h = 20.0;
        let lane = Rect::from_min_size(ruler.left_bottom(), vec2(w, row_h * deep as f32 + 4.0));
        let wave = Rect::from_min_max(lane.left_bottom(), body.max);
        (self.lane, self.wave) = (Some(lane), Some(wave));
        let q = ui.painter_at(body);
        q.rect_filled(body, 0.0, pal.gray(24));
        q.rect_filled(ruler, 0.0, pal.gray(34));
        q.rect_filled(lane, 0.0, pal.gray(30));
        let resp = ui.interact(Rect::from_min_max(ruler.min, body.max), Id::unique("slicer-wave"), Sense::click_and_drag());
        self.wheel(ui, body, m.secs);
        let span = self.span;
        let x = |t: f64| body.left() + span.x(t);
        self.strip(ui, film, m, reels);
        let onsets = sound.map(|s| self.hear(ui.ctx(), m, &s.pcm)).unwrap_or_default();
        // 時刻の目盛り
        let step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0].into_iter().find(|s| s * span.px >= 70.0).unwrap_or(1800.0);
        let mut k = (span.left / step).floor() * step;
        while k <= span.t(w) {
            q.vline(x(k), ruler.y_range(), Stroke::new(1.0, pal.gray(80)));
            let text = if step < 1.0 { format!("{}:{:05.2}", (k / 60.0) as u32, k % 60.0) } else { format!("{}:{:02.0}", (k / 60.0) as u32, k % 60.0) };
            q.text(pos2(x(k) + 3.0, ruler.center().y), Align2::LEFT_CENTER, text, FontId::proportional(10.5), pal.text_weak());
            k += step;
        }
        // 切った所の色を、波形の後ろにも
        for s in &mine {
            let r = Rect::from_x_y_ranges(x(s.from)..=x(s.end()), wave.y_range());
            q.rect_filled(r, 0.0, alpha(color(s), if self.pick.contains(&s.id) { 70 } else { 26 }));
        }
        match sound.and_then(|s| s.wave.as_ref()) {
            Some(wv) => {
                let ch = wv.channels.clamp(1, 2);
                let h = wave.height() / ch as f32;
                let r = wv.rate as f64;
                for c in 0..ch {
                    let lane = Rect::from_min_size(wave.min + vec2(0.0, h * c as f32), vec2(w, h));
                    q.hline(lane.x_range(), lane.center().y, Stroke::new(1.0, pal.gray(52)));
                    lemonteavideo_ui::wave::paint(&q, lane.shrink2(vec2(0.0, 2.0)), wv, c, (span.left * r, span.t(w) * r), None, 1.0, &|_| pal.gray(170));
                }
            }
            None => {
                q.text(wave.center(), Align2::CENTER_CENTER, tr!("音を読み込んでいます..."), FontId::proportional(14.0), pal.text_weak());
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
        }
        // 音の始まりの目印
        for o in onsets.iter().filter(|o| (span.left..=span.t(w)).contains(*o)) {
            q.vline(x(*o), ruler.bottom() - 5.0..=ruler.bottom(), Stroke::new(1.5, pal.fg(Color32::from_rgb(255, 190, 80))));
        }
        for (s, row) in mine.iter().zip(&rows) {
            let y = lane.top() + 2.0 + (*row).min(deep - 1) as f32 * row_h;
            let r = Rect::from_min_max(pos2(x(s.from), y), pos2(x(s.end()).max(x(s.from) + 2.0), y + row_h - 2.0));
            let (col, on) = (color(s), self.pick.contains(&s.id));
            q.rect(r, 3.0, if on { col } else { alpha(col, 150) }, Stroke::new(if on { 2.0 } else { 1.0 }, if on { pal.text() } else { pal.gray(20) }), egui::StrokeKind::Inside);
            let inner = Rect::from_min_max(pos2(r.left().max(body.left()) + 4.0, r.top()), r.max);
            if inner.width() > 18.0 {
                text_in(&q, inner, format!("{} {}", key_text(s), s.name).trim_end(), 11.0, on_color(col));
            }
            for e in [s.from, s.end()] {
                q.vline(x(e), wave.y_range(), Stroke::new(1.0, alpha(col, if on { 255 } else { 130 })));
            }
        }
        if let Some((a, b)) = self.range {
            let r = Rect::from_x_y_ranges(x(a)..=x(b), wave.y_range());
            q.rect(r, 0.0, pal.accent_fill(70), Stroke::new(1.0, pal.accent()), egui::StrokeKind::Inside);
        } else {
            q.vline(x(self.cursor), wave.y_range(), Stroke::new(1.0, pal.gray(150)));
        }
        if let Some(t) = self.sounding(cx, p, &m.id) {
            q.vline(x(t), ruler.top()..=body.bottom(), Stroke::new(1.5, Color32::from_rgb(255, 110, 90)));
            ui.ctx().request_repaint();
        }
        if mine.is_empty() && self.range.is_none() {
            let r = Rect::from_min_max(pos2(wave.left() + 12.0, wave.bottom() - 58.0), pos2(wave.right() - 12.0, wave.bottom() - 10.0));
            q.rect_filled(r, 6.0, pal.gray(40));
            let g = q.layout(tr!("波形をなぞって範囲を選び、「範囲をスライスにする」を押してください。「自動で切り分ける」なら、まとめて分けられます").into(), FontId::proportional(13.0), pal.text(), r.width() - 20.0);
            q.galley(pos2(r.left() + 10.0, r.center().y - g.size().y / 2.0), g, pal.text());
        }
        self.hand(ui, cx, t, p, m, &resp, body, lane, &mine, &rows, row_h, &onsets);
        // 横のスクロールバー
        let b = RangeBar { id: Id::unique("slicer-hbar"), vertical: false, total: m.secs, shown: (span.left, span.t(w)), least: (w as f64 / 20_000.0).min(m.secs), tip: tr!("横スクロール。つまみの端をドラッグで表示する幅を変える (ダブルクリックで全体を表示)") };
        ui.painter_at(all).rect_filled(bar, 0.0, pal.gray(30));
        match b.show(ui, bar) {
            Some(Moved::Range { from, to, grab, .. }) => {
                if grab != Grab::Move {
                    self.span.px = w as f64 / (to - from).max(1e-3);
                }
                self.span.left = from;
                self.span.keep(w, m.secs);
            }
            Some(Moved::Reset) => self.span = Span::default(),
            None => {}
        }
    }

    fn wheel(&mut self, ui: &egui::Ui, body: Rect, all: f64) {
        let Some(at) = ui.ctx().pointer_hover_pos().filter(|p| body.contains(*p) && ui.rect_contains_pointer(body)) else { return };
        let (s, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        if zoom != 1.0 {
            self.span.zoom(at.x - body.left(), 1.25f64.powf((zoom as f64).ln() / 0.2), body.width(), all);
        } else if s != egui::Vec2::ZERO {
            self.span.left -= (s.y + s.x) as f64 * 2.0 / self.span.px;
            self.span.keep(body.width(), all);
        }
    }

    /// 映像の並び
    fn strip(&mut self, ui: &mut egui::Ui, r: Rect, m: &Media, reels: &Reels) {
        if r.height() < 8.0 {
            return;
        }
        let path: Arc<str> = m.path.as_str().into();
        let wide = (r.height() * reel::aspect(m)).max(8.0);
        // 送っても同じ絵を使えるように、決まった間隔の時刻で。間が空かないように、少し広げて切る
        let each = nice(wide as f64 / self.span.px);
        let mut t = (self.span.left / each).floor() * each;
        let q = ui.painter_at(r);
        while self.span.x(t) < r.width() {
            let cell = Rect::from_min_size(pos2(r.left() + self.span.x(t), r.top()), vec2((each * self.span.px) as f32, r.height()));
            if let Some(f) = reels.small(&path, t.min((m.secs - 0.05).max(0.0))) {
                let s = self.small.entry((m.id.clone(), (t * 1000.0) as i64)).or_default();
                s.show_small(ui.ctx(), &f, reel::matrix(m));
                s.paint(&q.with_clip_rect(cell.intersect(r)), Rect::from_center_size(cell.center(), vec2(cell.width(), cell.width() / reel::aspect(m))), false);
            }
            t += each;
        }
        // 小さい絵のテクスチャーを、ため込みすぎない
        if self.small.len() > 400 {
            self.small.clear();
        }
    }

    /// 波形の上での、マウスの操作
    #[allow(clippy::too_many_arguments)]
    fn hand(&mut self, ui: &mut egui::Ui, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>, m: &Arc<Media>, resp: &egui::Response, body: Rect, lane: Rect, mine: &[&Slice], rows: &[usize], row_h: f32, onsets: &[f64]) {
        let span = self.span;
        let x = |t: f64| body.left() + span.x(t);
        let time = |p: egui::Pos2| span.t(p.x - body.left()).clamp(0.0, m.secs);
        // 帯の段の数（これより多く重なったものは、いちばん下の段に描いてある）
        let deep = (((lane.height() - 4.0) / row_h).round() as usize).max(1);
        // 近くの音の始まり・ほかのスライスの端に合わせる（Shift を押している間は合わせない）
        let stick = |v: f64, own: Option<u32>, free: bool| {
            let near = mine.iter().filter(|s| Some(s.id) != own).flat_map(|s| [s.from, s.end()]).chain(onsets.iter().copied()).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()));
            near.filter(|n| !free && ((n - v).abs() * span.px) < 6.0).unwrap_or(v)
        };
        let free = ui.input(|i| i.modifiers.shift);
        let picked = self.pick.clone();
        let over = |p: egui::Pos2| -> Option<(u32, Option<bool>)> {
            // 端（選んでいるものを先に）
            let edge = |s: &&&Slice| [(s.from, false), (s.end(), true)].into_iter().find(|e| (x(e.0) - p.x).abs() <= 5.0).map(|e| (s.id, Some(e.1)));
            let mut list: Vec<(&&Slice, usize)> = mine.iter().zip(rows.iter().copied()).collect();
            list.sort_by_key(|s| !picked.contains(&s.0.id));
            if lane.contains(p) {
                let row = ((p.y - lane.top() - 2.0) / row_h).max(0.0) as usize;
                let here: Vec<&&Slice> = list.iter().filter(|s| s.1.min(deep - 1) == row.min(deep - 1)).map(|s| s.0).collect();
                return here.iter().find_map(edge).or_else(|| here.iter().find(|s| (x(s.from)..=x(s.end())).contains(&p.x)).map(|s| (s.id, None)));
            }
            list.iter().map(|s| s.0).find_map(|s| edge(&s))
        };
        let hover = resp.hover_pos().and_then(over);
        if let Some((id, e)) = hover {
            ui.ctx().set_cursor_icon(if e.is_some() { CursorIcon::ResizeHorizontal } else { CursorIcon::PointingHand });
            if e.is_none() && let Some(s) = p.slice(id) {
                resp.clone().on_hover_text(format!("{} ({})\n{} 〜 {} ({:.3} {})", s.label(), key_text(s), secs(s.from), secs(s.end()), s.secs, tr!("秒")));
            }
        }
        let at = resp.interact_pointer_pos();
        if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) && let Some(q) = at {
            let many = ui.input(|i| i.modifiers.command);
            self.drag = match over(q) {
                Some((id, Some(right))) => {
                    if !self.pick.contains(&id) { self.pick = [id].into(); }
                    let edge = p.slice(id).map_or(0.0, |s| if right { s.end() } else { s.from });
                    Drag::Edge { id, right, off: edge - time(q), moved: false }
                }
                Some((id, None)) => {
                    if many {
                        if !self.pick.remove(&id) { self.pick.insert(id); }
                    } else {
                        self.pick = [id].into();
                    }
                    self.range = None;
                    Drag::Move { id, grab: time(q), from: p.slice(id).map_or(0.0, |s| s.from), moved: false }
                }
                None => {
                    self.hush(cx);
                    Drag::Range { from: stick(time(q), None, free), moved: false }
                }
            };
        }
        if resp.dragged_by(egui::PointerButton::Primary) && let Some(q) = at {
            let change = |cx: &mut Cx, id: u32, f: &dyn Fn(&mut Slice)| {
                let mut n = p.as_ref().clone();
                if let Some(s) = n.slices.iter_mut().find(|s| s.id == id) {
                    f(s);
                    cx.doc.live(&format!("slice-{}-{id}", t.id), vec![set(&t.id, n)]);
                }
            };
            let far = ui.input(|i| i.pointer.press_origin()).is_some_and(|o| (o.x - q.x).abs() > 3.0);
            match self.drag {
                Drag::Range { from, moved } if moved || far => {
                    let to = stick(time(q), None, free);
                    self.range = Some((from.min(to), from.max(to))).filter(|r| r.1 - r.0 >= SECS.0);
                    self.drag = Drag::Range { from, moved: true };
                }
                Drag::Edge { id, right, off, moved } if moved || far => {
                    self.drag = Drag::Edge { id, right, off, moved: true };
                    let to = stick((time(q) + off).clamp(0.0, m.secs), Some(id), free);
                    change(cx, id, &|s| {
                        let (a, b) = (s.from, s.end());
                        // 長さは、丸めで上限と下限の外に出ないように
                        (s.from, s.secs) = if right { (a, (to - a).clamp(SECS.0, SECS.1)) } else { let n = (b - to).clamp(SECS.0, SECS.1).min(b.max(SECS.0)); ((b - n).max(0.0), n) };
                    });
                }
                Drag::Move { id, grab, from, moved } if moved || far => {
                    self.drag = Drag::Move { id, grab, from, moved: true };
                    change(cx, id, &|s| {
                        let to = from + time(q) - grab;
                        // 頭か終わりの、近い方で合わせる
                        let (a, b) = (stick(to, Some(id), free), stick(to + s.secs, Some(id), free) - s.secs);
                        s.from = if a != to { a } else { b }.clamp(0.0, (m.secs - s.secs).max(0.0));
                    });
                }
                _ => {}
            }
        }
        if ui.input(|i| i.pointer.primary_released()) {
            match std::mem::take(&mut self.drag) {
                // 押しただけ: 聞き始める所を決める
                Drag::Range { moved: false, .. } if let Some(q) = at.or(resp.hover_pos()) => {
                    (self.range, self.cursor) = (None, time(q));
                    self.pick.clear();
                }
                Drag::Move { id, moved: false, .. } => {
                    if let Some(s) = p.slice(id).cloned() {
                        self.ring(cx, t, &s);
                    }
                }
                _ => {}
            }
        }
        // ダブルクリックで、両どなりの音の始まりの間を選ぶ
        if resp.double_clicked() && let Some(q) = at.or(resp.hover_pos()) && !lane.contains(q) {
            let v = time(q);
            let i = onsets.partition_point(|o| *o <= v);
            let (a, b) = (i.checked_sub(1).map_or(0.0, |i| onsets[i]), onsets.get(i).copied().unwrap_or(m.secs));
            self.range = Some((a, b)).filter(|r| r.1 - r.0 >= SECS.0);
        }
        if resp.secondary_clicked() && let Some((id, _)) = resp.hover_pos().or(at).and_then(over) && !self.pick.contains(&id) {
            self.pick = [id].into();
        }
        resp.context_menu(|ui| self.menu(ui, cx, t, p));
    }

    fn menu(&mut self, ui: &mut egui::Ui, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>) {
        if self.range.is_some() && ui.button(tr!("範囲をスライスにする")).clicked() {
            self.cut_range(cx, t, p);
            ui.close();
        }
        let one = self.pick.first().filter(|_| self.pick.len() == 1).and_then(|i| p.slice(*i)).cloned();
        if let Some(s) = &one
            && ui.button(tr!("この音でメロディーを弾く")).on_hover_text(tr!("新しいトラックを作って、このスライスを鍵盤の高さに合わせて鳴らせるようにします")).clicked()
        {
            self.melody(cx, p, s);
            ui.close();
        }
        if ui.add_enabled(!self.pick.is_empty(), egui::Button::new(tr!("消す"))).clicked() {
            self.remove(cx, t, p);
            ui.close();
        }
    }

    // ---- 右の欄 ----------------------------------------------------------------------------------------

    /// 映像: 鳴らしている所・動かしている端・マウスの下・選んでいるスライスの頭
    fn preview(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Song, p: &Slicer, media: Option<&Media>, reels: &Reels) {
        let Some(m) = media.filter(|m| m.video.is_some()) else {
            reels.want("slicer", Vec::new());
            return;
        };
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, (w / reel::aspect(m)).min(260.0)), Sense::hover());
        ui.painter().rect_filled(r, 2.0, Color32::BLACK);
        let picked = self.pick.first().and_then(|i| p.slice(*i));
        let (mut m, mut t) = (m, None);
        if let Some(s) = self.sounding(cx, p, &m.id) {
            t = Some(s);
        } else if let Some((s, at)) = self.ringing().and_then(|(r, at)| Some((p.slice(r.id)?, at))).filter(|(s, _)| s.media != m.id)
            && let Some(x) = song.media(&s.media)
        {
            // 別の素材のパッドを鳴らしたとき
            (m, t) = (x, Some(if s.reverse { s.end() - at } else { s.from + at }));
            ui.ctx().request_repaint();
        }
        if t.is_some() {
            lemonteavideo_ui::playing(true);
        }
        let edge = if let Drag::Edge { id, right, .. } = self.drag { p.slice(id).map(|s| if right { s.end() - 0.02 } else { s.from }) } else { None };
        let t = t.or(edge).or_else(|| picked.filter(|s| s.media == m.id).map(|s| if s.reverse { s.end() - 0.02 } else { s.from })).unwrap_or(self.range.map_or(self.cursor, |r| r.0));
        let path: Arc<str> = m.path.as_str().into();
        // 選んでいるスライスは、続きも先に
        let more = picked.filter(|s| s.media == m.id).map(|s| (s.from, s.end().min(s.from + 6.0))).or(self.range.map(|r| (r.0, r.1.min(r.0 + 6.0))));
        let mut want: Vec<Part> = Part::span(&path, t, t + 0.6).collect();
        want.extend(more.into_iter().flat_map(|(a, b)| Part::span(&path, a, b).collect::<Vec<_>>()).filter(|k| !want.contains(k)).collect::<Vec<_>>());
        reels.want("slicer", want);
        if let Some(f) = reels.frame(&path, t, picked.filter(|s| s.media == m.id && t >= s.from).map_or(0.0, |s| s.from)) {
            self.screen.show(ui.ctx(), &f, reel::matrix(m));
        }
        if reels.failed(&path, t) {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, tr!("映像を読めません"), FontId::proportional(13.0), Color32::from_gray(190));
        } else {
            self.screen.paint(&ui.painter_at(r), reel::inside(r, reel::aspect(m)), false);
        }
        ui.label(RichText::new(secs(t)).small().weak());
    }

    /// 選んでいるスライス
    fn chosen(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Arc<Track>, p: &Arc<Slicer>) {
        let list: Vec<&Slice> = p.slices.iter().filter(|s| self.pick.contains(&s.id)).collect();
        let Some(first) = list.first().copied() else {
            ui.label(RichText::new(tr!("スライスを選ぶと、ここで名前や鍵を変えられます")).weak());
            return;
        };
        crate::inspect::section(ui, &if list.len() == 1 { first.label() } else { tf!("スライス ({} 個)", list.len()) });
        let all = |cx: &mut Cx, key: &str, f: &dyn Fn(&mut Slice)| {
            let mut n = p.as_ref().clone();
            n.slices.iter_mut().filter(|s| self.pick.contains(&s.id)).for_each(f);
            if n != **p {
                cx.doc.live(&format!("slices-{key}-{}", t.id), vec![set(&t.id, n)]);
            }
        };
        let done = |cx: &mut Cx, r: &egui::Response| {
            if r.drag_stopped() || r.lost_focus() {
                cx.doc.end_drag();
            }
        };
        egui::Grid::new("slice-values").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
            if list.len() == 1 {
                let s = first;
                ui.label(tr!("名前"));
                let mut name = s.name.clone();
                let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text(s.label()).desired_width(150.0));
                if r.changed() {
                    all(cx, "name", &|s| s.name = name.clone());
                }
                done(cx, &r);
                ui.end_row();
                ui.label(tr!("鍵"));
                ui.horizontal(|ui| {
                    let (mut a, mut b) = (s.keys[0], s.keys[1]);
                    let r = ui.add(key_drag(&mut a));
                    if r.changed() {
                        let wide = s.keys[1] - s.keys[0];
                        // 1 つだけの鍵は、そのまま動かす。範囲なら、下の端だけを
                        all(cx, "key", &|s| s.keys = if wide == 0 { [a, a] } else { [a.min(s.keys[1]), s.keys[1]] });
                    }
                    done(cx, &r);
                    if s.keys[0] != s.keys[1] {
                        ui.label(tr!("〜"));
                        let r = ui.add(key_drag(&mut b));
                        if r.changed() {
                            all(cx, "key-to", &|s| s.keys[1] = b.max(s.keys[0]));
                        }
                        done(cx, &r);
                    }
                });
                ui.end_row();
                if s.keys[0] != s.keys[1] {
                    ui.label(tr!("もとの高さ"));
                    ui.horizontal(|ui| {
                        let mut root = s.root.unwrap_or(s.keys[0] as f64);
                        let r = ui.add(egui::DragValue::new(&mut root).speed(0.02).range(0.0..=127.0).custom_formatter(|v, _| { let k = v.round(); let c = ((v - k) * 100.0).round(); if c == 0.0 { theory::shown(k as u8, false) } else { format!("{} {c:+.0}", theory::shown(k as u8, false)) } }).custom_parser(|s| theory::read_shown(s).map(|k| k as f64).or_else(|| s.parse().ok())).update_while_editing(false));
                        if r.changed() {
                            all(cx, "root", &|s| s.root = Some(root));
                        }
                        done(cx, &r);
                        if ui.button(tr!("調べる")).on_hover_text(tr!("声や楽器の高さを調べて、鍵盤の音とそろえます。後ろの数字はセント (半音の 1/100) です")).clicked() {
                            match find(cx, song, s) {
                                Some(v) => all(cx, "root", &|s| s.root = Some(v)),
                                None => cx.complain(tr!("高さが分かりませんでした。声や、1 つの楽器の音で試してください")),
                            }
                            cx.doc.end_drag();
                        }
                    });
                    ui.end_row();
                }
                ui.label(tr!("始まり"));
                let most = song.media(&s.media).map_or(1e6, |m| m.secs);
                let mut v = s.from;
                let r = ui.add(egui::DragValue::new(&mut v).speed(0.002).range(0.0..=(most - s.secs).max(0.0)).clamp_existing_to_range(false).fixed_decimals(3).suffix(format!(" {}", tr!("秒"))).update_while_editing(false));
                if r.changed() {
                    all(cx, "from", &|s| s.from = v);
                }
                done(cx, &r);
                ui.end_row();
                ui.label(tr!("長さ"));
                let mut v = s.secs;
                let r = ui.add(egui::DragValue::new(&mut v).speed(0.002).range(SECS.0..=(most - s.from).clamp(SECS.0, SECS.1)).clamp_existing_to_range(false).fixed_decimals(3).suffix(format!(" {}", tr!("秒"))).update_while_editing(false));
                if r.changed() {
                    all(cx, "secs", &|s| s.secs = v);
                }
                done(cx, &r);
                ui.end_row();
            }
            ui.label(tr!("音量"));
            let mut v = first.gain_db;
            let r = ui.add(egui::DragValue::new(&mut v).speed(0.1).range(-60.0..=LOUD).clamp_existing_to_range(false).max_decimals(1).suffix(" dB").update_while_editing(false));
            if r.changed() {
                let d = v - first.gain_db;
                all(cx, "gain", &|s| s.gain_db = (s.gain_db + d).clamp(-60.0, LOUD));
            }
            done(cx, &r);
            ui.end_row();
        });
        let mut back = first.reverse;
        if ui.checkbox(&mut back, tr!("逆から鳴らす")).changed() {
            all(cx, "back", &|s| s.reverse = back);
            cx.doc.end_drag();
        }
        let first = first.clone();
        if list.len() == 1 && first.keys[0] == first.keys[1] {
            ui.add_space(2.0);
            if ui.button(tr!("この音でメロディーを弾く")).on_hover_text(tr!("新しいトラックを作って、このスライスを鍵盤の高さに合わせて鳴らせるようにします")).clicked() {
                self.melody(cx, p, &first);
            }
        }
    }

    /// スライス `s` を、鍵盤の高さに合わせて弾く、新しいトラックを作る
    fn melody(&mut self, cx: &mut Cx, p: &Slicer, s: &Slice) {
        let song = cx.doc.song().clone();
        let found = find(cx, &song, s);
        let n = Slicer::melody(s, found, p.film);
        let name = song.media(&s.media).map_or_else(String::new, |m| stem(m));
        let name = if s.name.is_empty() { tf!("{name} (メロディー)") } else { s.name.clone() };
        if let Some(id) = add_track(cx, &name, n, false) {
            self.hush(cx);
            show_track(cx, &id);
            (cx.view.slicer.media, cx.view.slicer.pick, cx.view.slicer.auto) = (Some(s.media.clone()), [1].into(), self.auto.clone());
            match found {
                Some(_) => cx.say(tf!("もとの高さは {} でした。ピアノロールに音符を置くと、この音で鳴ります", theory::shown(found.unwrap_or(60.0).round() as u8, false))),
                None => cx.say(tf!("高さが分からなかったので、{} を、もとの高さにしました。右の「もとの高さ」で変えられます", theory::shown(60, false))),
            }
        }
    }

    /// トラック全体の、鳴らし方と映像
    fn manner(&mut self, ui: &mut egui::Ui, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>) {
        crate::inspect::section(ui, tr!("鳴らし方"));
        let mut n = p.as_ref().clone();
        ui.label(tr!("音符がスライスより長いとき"));
        ui.horizontal_wrapped(|ui| {
            for l in Long::ALL {
                ui.radio_value(&mut n.long, l, l.label()).on_hover_text(match l {
                    Long::Stop => tr!("スライスの終わりで、音も終わります"),
                    Long::Hold => tr!("声や楽器の伸びている所を探して、音符の長さまで続けます"),
                    Long::Repeat => tr!("スライスの頭に戻って、音符の長さまでくり返します"),
                });
            }
        });
        ui.checkbox(&mut n.whole, tr!("音符が短くても、最後まで鳴らす")).on_hover_text(tr!("打楽器の音のように、鳴らし始めたらスライスの終わりまで鳴らします"));
        if p.slices.iter().any(Slice::tuned) {
            ui.horizontal(|ui| {
                ui.label(tr!("高さの変え方"));
                egui::ComboBox::from_id_salt("slicer-stretch").selected_text(way(n.stretch)).show_ui(ui, |ui| {
                    for s in [Stretch::Voice, Stretch::Music, Stretch::Drums, Stretch::Tape] {
                        ui.selectable_value(&mut n.stretch, s, way(s));
                    }
                });
            });
            ui.label(RichText::new(if n.stretch == Stretch::Tape { tr!("高い音ほど短く、低い音ほど長くなります。映像の速さも一緒に変わります") } else { tr!("高さを変えても、長さは変わりません") }).small().weak());
            if n.stretch == Stretch::Voice {
                ui.checkbox(&mut n.flat, tr!("高さの揺れをなくす")).on_hover_text(tr!("話し声のように 1 音の中で高さが動く音も、弾いた鍵の高さにぴったり合わせます"));
            }
            let song = cx.doc.song();
            if p.slices.iter().any(|s| slicer::Spec::of(p, s).shares(song.settings.sample_rate, song.media(&s.media).map_or(2, |m| m.channels as usize))) {
                ui.label(RichText::new(tr!("長いスライスは、メモリを使いすぎないように、となりの鍵と同じ波形で鳴らします。鍵によって、長さが少し変わります")).small().color(Pal::of(ui).warn()));
            }
        }
        crate::inspect::section(ui, tr!("映像"));
        ui.checkbox(&mut n.film.on, tr!("このトラックの映像を出す"));
        ui.add_enabled_ui(n.film.on, |ui| {
            ui.checkbox(&mut n.film.flip, tr!("1 音ごとに左右を入れ替える"));
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!("音が終わったあと"));
                for a in After::ALL {
                    ui.radio_value(&mut n.film.after, a, a.label());
                }
            });
        });
        if n != **p {
            cx.doc.apply(set(&t.id, n));
        }
        ui.add_space(6.0);
        let kit = p.is_kit();
        if ui.add_enabled(kit, egui::Button::new(tr!("もとの順に鳴る音符を作る"))).on_hover_text(tr!("スライスを、素材と同じ間隔で並べた音符のクリップを、再生位置に置きます。そこから並べ替えて使えます")).clicked() {
            self.notes(cx, t, p);
        }
        if ui.add_enabled(p.slices.len() > 1 && kit, egui::Button::new(tr!("鍵盤に並べ直す"))).on_hover_text(tr!("素材の中の順に、低い鍵から 1 つずつ割り当て直します。置いてある音符は動かしません")).clicked() {
            let mut n = p.as_ref().clone();
            let order: Vec<&String> = cx.doc.song().media.iter().map(|m| &m.id).collect();
            n.slices.sort_by(|a, b| order.iter().position(|m| **m == a.media).cmp(&order.iter().position(|m| **m == b.media)).then(a.from.total_cmp(&b.from)));
            let first = if n.slices.len() <= 128 - FIRST as usize { FIRST } else { 0 };
            n.slices.iter_mut().enumerate().for_each(|(i, s)| s.keys = [(first as usize + i).min(127) as u8; 2]);
            cx.doc.apply(set(&t.id, n));
        }
    }

    /// 素材と同じ間隔で並べた音符のクリップを置く
    fn notes(&mut self, cx: &mut Cx, t: &Arc<Track>, p: &Arc<Slicer>) {
        let map = cx.doc.map();
        let at = cx.view.cursor.round() as i64;
        let Some(clip) = p.lay(self.media.as_deref(), at, &map) else { return };
        if let Some(id) = cx.doc.apply(Op::AddClips { track: t.id.clone(), clips: vec![clip] }).and_then(|o| o.created.into_iter().next()) {
            cx.doc.show_clip(&id);
            cx.say(tr!("再生位置に、素材と同じ順に鳴る音符を置きました"));
        }
    }

    // ---- パッド ----------------------------------------------------------------------------------------

    fn pads(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, t: &Arc<Track>, p: &Arc<Slicer>, reels: &Reels) {
        if p.slices.is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new(tr!("切り分けたスライスが、ここに並びます。押すと鳴ります")).weak()));
            return;
        }
        let pal = Pal::of(ui);
        let mut list: Vec<&Slice> = p.slices.iter().collect();
        list.sort_by_key(|s| s.keys);
        let size = vec2(118.0, 84.0);
        let gap = 6.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let cols = (((ui.available_width() + gap) / (size.x + gap)) as usize).max(1);
            let rows = list.len().div_ceil(cols);
            let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), rows as f32 * (size.y + gap)), Sense::hover());
            let ringing = self.ringing().map(|r| r.0.id);
            for (i, s) in list.into_iter().enumerate() {
                let r = Rect::from_min_size(all.min + vec2((i % cols) as f32 * (size.x + gap), (i / cols) as f32 * (size.y + gap)), size);
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let resp = ui.interact(r, Id::unique(("slicer-pad", s.id)), Sense::click_and_drag());
                let (col, on) = (color(s), self.pick.contains(&s.id));
                let q = ui.painter();
                q.rect_filled(r, 5.0, if ringing == Some(s.id) { col } else { pal.gray(if resp.hovered() { 62 } else { 50 }) });
                let pic = Rect::from_min_max(r.min + vec2(3.0, 3.0), pos2(r.right() - 3.0, r.bottom() - 22.0));
                if let Some(m) = song.media(&s.media).filter(|m| m.video.is_some()) {
                    q.rect_filled(pic, 3.0, Color32::BLACK);
                    if let Some(f) = reels.small(&m.path.as_str().into(), s.from) {
                        let k = self.small.entry((s.media.clone(), (s.from * 1000.0) as i64)).or_default();
                        k.show_small(ui.ctx(), &f, reel::matrix(m));
                        k.paint(&q.with_clip_rect(pic.intersect(q.clip_rect())), reel::inside(pic, reel::aspect(m)), false);
                    }
                } else {
                    q.rect_filled(pic, 3.0, alpha(col, 60));
                    icons::paint_at(q, pic.center(), 22.0, Icon::Audio, pal.fg(col));
                }
                let tag = q.layout_no_wrap(key_text(s), FontId::proportional(11.0), on_color(col));
                let chip = Rect::from_min_size(pos2(r.left() + 4.0, r.bottom() - 20.0), tag.size() + vec2(8.0, 2.0));
                q.rect_filled(chip, 3.0, col);
                q.galley(chip.min + vec2(4.0, 1.0), tag, on_color(col));
                text_in(q, Rect::from_min_max(pos2(chip.right() + 5.0, r.bottom() - 20.0), r.max - vec2(3.0, 2.0)), &s.label(), 11.5, if ringing == Some(s.id) { on_color(col) } else { pal.text() });
                if on {
                    q.rect_stroke(r, 5.0, Stroke::new(2.0, pal.text()), egui::StrokeKind::Inside);
                }
                if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    if ui.input(|i| i.modifiers.command) {
                        if !self.pick.remove(&s.id) { self.pick.insert(s.id); }
                    } else {
                        self.pick = [s.id].into();
                        self.range = None;
                        self.ring(cx, t, s);
                        // 見えていなければ、その所まで動かす
                        if self.media.as_ref() != Some(&s.media) {
                            self.watch(&s.media);
                        } else if self.span.px > 0.0 && !(self.span.left..self.span.t(all.width())).contains(&s.from) {
                            self.span.left = (s.from - 60.0 / self.span.px).max(0.0);
                        }
                    }
                }
                if resp.secondary_clicked() && !self.pick.contains(&s.id) {
                    self.pick = [s.id].into();
                }
                resp.context_menu(|ui| self.menu(ui, cx, t, p));
            }
            if ringing.is_some() {
                ui.ctx().request_repaint();
            }
        });
    }
}

/// 高さの変え方の名前
fn way(s: Stretch) -> &'static str {
    if s == Stretch::Tape { tr!("テープ (長さも変わる)") } else { s.label() }
}

fn key_drag(k: &mut u8) -> egui::DragValue<'_> {
    egui::DragValue::new(k).speed(0.1).range(0..=127).custom_formatter(|v, _| theory::shown(v as u8, false)).custom_parser(|s| theory::read_shown(s).map(|k| k as f64)).update_while_editing(false)
}

/// スライスの、もとの高さを調べる（素材がまだ読めていなければ None）
fn find(cx: &Cx, song: &Arc<Song>, s: &Slice) -> Option<f64> {
    let m = song.media(&s.media)?;
    let pcm = cx.player.bank().view(song).media(m)?.pcm;
    slicer::pitch(&pcm, s.from, s.secs)
}

/// 重なるスライスを、別の段に
fn rows(v: &[&Slice]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..v.len()).collect();
    order.sort_by(|a, b| v[*a].from.total_cmp(&v[*b].from));
    let mut ends: Vec<f64> = Vec::new();
    let mut out = vec![0; v.len()];
    for i in order {
        let row = ends.iter().position(|e| *e <= v[i].from + 1e-4).unwrap_or(ends.len());
        if row == ends.len() {
            ends.push(0.0);
        }
        ends[row] = v[i].end();
        out[i] = row;
    }
    out
}

/// `v` 以上の、切りのよい長さ（秒）
fn nice(v: f64) -> f64 {
    let k = 10f64.powf(v.max(1e-3).log10().floor());
    [1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0].into_iter().map(|m| m * k).find(|x| *x >= v * 0.999).unwrap_or(k * 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2};

    struct Window {
        ctx: egui::Context,
        cx: Cx,
        reels: Reels,
        now: f64,
    }

    impl Window {
        /// 0.3・1.0・1.6 秒に音のある、2 秒の素材を開いた窓
        fn new(name: &str) -> (Window, std::path::PathBuf) {
            let (mut s, f) = Window::with(name, 2.0);
            // 音が読めて、音の始まりが見つかるまで
            s.until(|l, _| l.heard.as_ref().is_some_and(|h| !h.list.is_empty()));
            (s, f)
        }

        /// 頭の `secs` 秒だけの素材を開いた窓
        fn with(name: &str, secs: f64) -> (Window, std::path::PathBuf) {
            let f = std::env::temp_dir().join(format!("ltv-slicer-ui-{name}-{}.wav", std::process::id()));
            let mut w = lemonteavideo_media::wav_file::WavFile::create(&f, 48000, 1, 16, false).unwrap();
            let at = [0.3, 1.0, 1.6];
            let x: Vec<u8> = (0..(secs * 48000.0) as usize).flat_map(|i| {
                let t = i as f64 / 48000.0;
                let v: f64 = at.iter().filter(|a| t >= **a).map(|a| (-(t - a) * 12.0).exp()).sum::<f64>() * (1..20).map(|k| (t * 220.0 * k as f64 * std::f64::consts::TAU).sin()).sum::<f64>() * 0.05;
                ((v * 30000.0) as i16).to_le_bytes()
            }).collect();
            w.write(&x).unwrap();
            w.finish().unwrap();
            let doc = Doc::new(Song::default(), None);
            let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
            let ctx = egui::Context::default();
            let mut s = Window { cx: Cx::new(doc, player), reels: Reels::new(&ctx), ctx, now: 0.0 };
            add_files(&mut s.cx, &[f.clone()], None);
            (s, f)
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.now += 1.0 / 60.0;
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180.0, 720.0))), time: Some(self.now), events, focused: true, ..Default::default() };
            let mut look = std::mem::take(&mut self.cx.view.slicer);
            let (cx, reels) = (&mut self.cx, &self.reels);
            self.ctx.clone().run_ui(input, |ui| look.inside(ui, cx, reels)).textures_delta.clear();
            if self.cx.view.slicer.track.is_none() {
                self.cx.view.slicer = look;
            }
        }

        fn until(&mut self, f: impl Fn(&Look, &Cx) -> bool) {
            for _ in 0..2000 {
                self.frame(vec![]);
                if f(&self.cx.view.slicer, &self.cx) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(3));
            }
            panic!("終わらない");
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![button(from, true)]);
            self.frame(vec![Event::PointerMoved(from + (to - from) * 0.5)]);
            self.frame(vec![Event::PointerMoved(to)]);
            self.frame(vec![button(to, false)]);
            self.frame(vec![]);
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
            self.frame(vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers }]);
        }

        /// 素材の `t` 秒の、波形の上・帯の上の点
        fn at(&self, t: f64) -> [Pos2; 2] {
            let l = &self.cx.view.slicer;
            let (w, b) = (l.wave.unwrap(), l.lane.unwrap());
            let x = w.left() + l.span.x(t);
            [pos2(x, w.center().y), pos2(x, b.top() + 10.0)]
        }

        fn slices(&self) -> Vec<(f64, f64, u8)> {
            let r = |v: f64| (v * 100.0).round() / 100.0;
            self.cx.doc.song().tracks[0].slicer().unwrap().slices.iter().map(|s| (r(s.from), r(s.end()), s.keys[0])).collect()
        }
    }

    #[test]
    fn slices_are_made_moved_and_removed_by_hand() {
        let (mut s, file) = Window::new("hand");
        // なぞって、Enter。始まりは、近くの音の始まりに吸い付く
        let (a, b) = (s.at(0.304)[0], s.at(0.7)[0]);
        s.drag(a, b);
        let r = s.cx.view.slicer.range.unwrap();
        assert!((r.0 - 0.3).abs() < 0.004 && (r.1 - 0.7).abs() < 0.01, "{r:?}");
        s.key(Key::Enter, Modifiers::NONE);
        assert_eq!(s.slices(), [(0.3, 0.7, 36)]);
        assert!(s.cx.view.slicer.range.is_none() && s.cx.view.slicer.pick == [1].into());
        // 右の端を動かす。1 回で戻る
        let (a, b) = (s.at(0.7)[0], s.at(0.85)[0]);
        s.drag(a, b);
        assert_eq!(s.slices(), [(0.3, 0.85, 36)]);
        s.key(Key::Z, Modifiers::COMMAND);
        assert_eq!(s.slices(), [(0.3, 0.7, 36)]);
        s.key(Key::Y, Modifiers::COMMAND);
        // 帯をつかんで動かす（長さはそのまま）
        let (a, b) = (s.at(0.5)[1], s.at(0.62)[1]);
        s.drag(a, b);
        assert_eq!(s.slices(), [(0.42, 0.97, 36)]);
        // 自動で切り分けると、前のものは入れ替わる
        s.cx.view.slicer.auto_now = true;
        s.until(|l, cx| l.cutting.is_none() && !l.auto_now && cx.doc.song().tracks[0].slicer().unwrap().slices.len() == 3);
        let v = s.slices();
        assert!(v.iter().zip([0.3, 1.0, 1.6]).all(|(s, a)| (s.0 - a).abs() < 0.02) && v[2].1 == 2.0, "{v:?}");
        // パッドを押すと、選んで鳴る。Delete で消える
        s.cx.view.slicer.pick.clear();
        let pad = pos2(60.0, 720.0 - 222.0 + 40.0);
        s.drag(pad, pad);
        assert!(s.cx.view.slicer.pick.len() == 1 && s.cx.view.touch.is_some());
        s.key(Key::Delete, Modifiers::NONE);
        assert_eq!(s.slices().len(), 2);
        // 何もない所を押すと、聞き始める所が決まり、Space で鳴って、もう 1 度で止まる
        let p = s.at(1.3)[0];
        s.drag(p, p);
        assert!((s.cx.view.slicer.cursor - 1.3).abs() < 0.01 && s.cx.view.slicer.pick.is_empty());
        s.key(Key::Space, Modifiers::NONE);
        s.until(|_, cx| cx.player.listening().is_some_and(|t| t > 1.3));
        s.key(Key::Space, Modifiers::NONE);
        assert!(s.cx.player.listening().is_none());
        drop(s);
        remove(&file);
    }

    /// 選んだ音でメロディーを弾くトラックができ、もとの順に鳴る音符も置ける
    #[test]
    fn a_slice_becomes_a_melody() {
        let (mut s, file) = Window::new("melody");
        s.cx.view.slicer.auto_now = true;
        s.until(|_, cx| cx.doc.song().tracks[0].slicer().unwrap().slices.len() == 3);
        let id = s.cx.doc.song().tracks[0].id.clone();
        try_notes(&mut s.cx, &id, 0);
        let song = s.cx.doc.song().clone();
        assert_eq!((song.tracks.len(), song.tracks[0].clips.len(), song.tracks[0].clips[0].as_notes().unwrap().list.len()), (2, 1, 3));
        let p = song.tracks[1].slicer().unwrap();
        // 220 Hz = A3
        assert!((p.slices[0].root.unwrap() - 57.0).abs() < 0.2 && p.long == Long::Hold && !p.is_kit(), "{p:?}");
        assert_eq!(s.cx.view.slicer.track.as_ref(), Some(&song.tracks[1].id));
        // 分け方の欄は、どれでも描ける
        for (h, ..) in HOWS {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 400.0))), ..Default::default() };
            let mut a = Look { auto: Auto { how: h, ..Default::default() }, range: Some((0.0, 1.0)), ..Default::default() };
            egui::Context::default().run_ui(input, |ui| assert!(!a.auto_ui(ui))).textures_delta.clear();
        }
        s.frame(vec![]);
        drop(s);
        remove(&file);
    }

    /// ファイルを足してトラックを作るのは、取り消しの 1 段。もうあるファイルなら、素材の段は増えない
    #[test]
    fn opening_a_file_is_one_step() {
        let (mut s, file) = Window::new("steps");
        assert_eq!((s.cx.doc.editor.depth(), s.cx.doc.song().media.len(), s.cx.doc.song().tracks.len()), (1, 1, 1));
        add_files(&mut s.cx, &[file.clone()], None);
        assert_eq!((s.cx.doc.editor.depth(), s.cx.doc.song().media.len(), s.cx.doc.song().tracks.len()), (2, 1, 2));
        let id = s.cx.doc.song().tracks[1].id.clone();
        add_files(&mut s.cx, &[file.clone()], Some(id));
        assert_eq!(s.cx.doc.editor.depth(), 2);
        assert!(s.cx.doc.undo(false).is_some() && s.cx.doc.undo(false).is_some());
        assert!(s.cx.doc.song().media.is_empty() && s.cx.doc.song().tracks.is_empty());
        drop(s);
        remove(&file);
    }

    /// 選んだだけ・押さえただけでは、何も変わらない。取り消しは、押した数だけ戻る
    #[test]
    fn looking_does_not_change_the_song() {
        let (mut s, file) = Window::new("still");
        let id = s.cx.doc.song().tracks[0].id.clone();
        let m = s.cx.doc.song().media[0].id.clone();
        // 素材の終わりまで続くもの（足し算の丸めで、終わりをわずかに越える）・重なった 6 つ
        let mut p = Slicer::spread(&m, &[(0.1 + 0.2, 2.0 - 0.3), (0.7, 1.3000000001), (0.5, 1.0), (0.52, 1.0), (0.54, 1.0), (0.56, 1.0)], 40);
        p.slices[1].secs = 1.3000001;
        s.cx.doc.apply(set(&id, p)).unwrap();
        let (song, depth) = (s.cx.doc.song().clone(), s.cx.doc.editor.depth());
        for i in 1..=6 {
            s.cx.view.slicer.pick = [i].into();
            (0..3).for_each(|_| s.frame(vec![]));
        }
        assert!(Arc::ptr_eq(&song, s.cx.doc.song()) && s.cx.doc.editor.depth() == depth);
        // 端を、少し外れた所で 1 秒押さえる
        let (a, button) = (s.at(0.3)[0] + vec2(4.0, 0.0), |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        s.frame(vec![Event::PointerMoved(a)]);
        s.frame(vec![button(a, true)]);
        (0..70).for_each(|_| s.frame(vec![]));
        assert!(matches!(s.cx.view.slicer.drag, Drag::Edge { moved: false, .. }));
        s.frame(vec![button(a, false)]);
        assert!(Arc::ptr_eq(&song, s.cx.doc.song()));
        // 左の端を、右の端より右まで: いちばん短い長さで止まる
        let (a, b) = (s.at(0.3)[0], s.at(1.99)[0]);
        s.cx.view.slicer.pick = [1].into();
        s.drag(a, b);
        let x = &s.cx.doc.song().tracks[0].slicer().unwrap().slices[0];
        assert!(x.secs >= SECS.0 && x.secs < 0.02 && (x.end() - 2.0).abs() < 1e-6, "{x:?}");
        assert_eq!(s.cx.doc.editor.depth(), depth + 1);
        // 重なった 5 つ目からも、帯で選べる
        let p = s.at(1.4)[1] + vec2(0.0, 62.0);
        s.cx.view.slicer.pick.clear();
        s.drag(p, p);
        assert_eq!(s.cx.view.slicer.pick.len(), 1);
        drop(s);
        remove(&file);
    }

    /// 試験のファイルを消す（裏で読んでいるスレッドが離すまで、少し待つ）
    fn remove(file: &std::path::Path) {
        let t = Instant::now();
        while let Err(e) = std::fs::remove_file(file) {
            assert!(t.elapsed().as_secs() < 10, "{e}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// とても短い素材も開いて、拡大できる
    #[test]
    fn a_very_short_file_can_be_opened() {
        let (mut s, file) = Window::with("short", 0.012);
        for zoom in [1.0, 2.0, 0.5] {
            s.frame(vec![Event::PointerMoved(pos2(300.0, 300.0)), Event::Zoom(zoom)]);
            s.frame(vec![]);
        }
        assert!(s.cx.view.slicer.span.px >= 20_000.0);
        let mut p = Span::default();
        p.fit(0.0, 0.001, 2560.0, 0.001);
        p.zoom(10.0, 3.0, 2560.0, 0.001);
        assert!(p.px.is_finite() && p.left == 0.0);
        drop(s);
        remove(&file);
    }

    /// パッドの音は、別のトラックを開いたあとでも止められる。「聞く」は、窓を替えると止まる
    #[test]
    fn sounds_can_always_be_stopped() {
        let (mut s, file) = Window::new("stop");
        s.cx.view.slicer.auto_now = true;
        s.until(|_, cx| cx.doc.song().tracks[0].slicer().unwrap().slices.len() == 3);
        let t = s.cx.doc.song().tracks[0].clone();
        let x = t.slicer().unwrap().slices[0].clone();
        let mut l = std::mem::take(&mut s.cx.view.slicer);
        l.ring(&mut s.cx, &t, &x);
        assert!(l.ringing().is_some() && s.cx.view.touch.is_some());
        // ほかのトラックの鍵を押すと、前の音は止まる
        s.cx.touch("another", 60, 90);
        l.hush(&mut s.cx);
        assert!(l.ringing().is_none() && s.cx.view.touch.as_ref().is_some_and(|t| t.0 == "another"));
        s.cx.view.slicer = l;
        // スライスを鳴らしたまま別のトラックを開いても、止まる
        let mut l = std::mem::take(&mut s.cx.view.slicer);
        l.ring(&mut s.cx, &t, &x);
        s.cx.view.slicer = l;
        assert!(s.cx.view.touch.as_ref().is_some_and(|k| k.0 == t.id));
        show_track(&mut s.cx, &t.id);
        assert!(s.cx.view.touch.is_none() && s.cx.view.slicer.ringing().is_none());
        s.until(|l, cx| l.media.is_some() && cx.player.bank().pending() == 0);
        // 何も選んでいなければ、素材を聞く
        s.cx.view.slicer.pick.clear();
        s.key(Key::Space, Modifiers::NONE);
        assert!(s.cx.player.listening().is_some() && s.cx.view.slicer.hearing.is_some());
        show_track(&mut s.cx, &t.id);
        assert!(s.cx.player.listening().is_none());
        // 押し続けても、鳴る・止まるをくり返さない
        let hold = |repeat| Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE };
        s.frame(vec![]);
        s.until(|_, cx| cx.player.bank().pending() == 0);
        s.frame(vec![hold(false)]);
        (0..4).for_each(|_| s.frame(vec![hold(true)]));
        assert!(s.cx.player.listening().is_some());
        s.cx.swap(Doc::new(Song::default(), None));
        assert!(s.cx.player.listening().is_none());
        drop(s);
        remove(&file);
    }

    /// 同じ名前のスライスがあっても、欄に触れただけでは、鍵は変わらない
    #[test]
    fn a_shared_name_means_the_key_it_is_on() {
        let mut p = Slicer::spread("m", &[(0.0, 0.1), (0.2, 0.1), (0.4, 0.1)], 36);
        (p.slices[0].name, p.slices[2].name) = ("あ".into(), "あ".into());
        assert_eq!([38, 36, 37].map(|now| key_named(&p, " あ ", now)), [Some(38), Some(36), Some(36)]);
        assert_eq!((key_named(&p, &key_name(&p, 37).unwrap(), 36), key_named(&p, "い", 36)), (Some(37), None));
    }

    #[test]
    fn overlapping_slices_go_to_their_own_rows() {
        let s = |a: f64, b: f64| Slice::new(1, "m", a, b, 36);
        let v = [s(0.0, 1.0), s(0.5, 1.0), s(1.0, 1.0), s(1.2, 0.1)];
        assert_eq!(rows(&v.iter().collect::<Vec<_>>()), [0, 1, 0, 2]);
        assert_eq!([nice(0.5), nice(3.2), nice(7.0), nice(9.0)], [0.5, 4.0, 8.0, 10.0]);
        let mut p = Span { left: 0.0, px: 10.0 };
        p.zoom(50.0, 2.0, 100.0, 10.0);
        assert_eq!(p, Span { left: 2.5, px: 20.0 });
        p.zoom(0.0, 0.01, 100.0, 10.0);
        assert_eq!(p, Span { left: 0.0, px: 10.0 });
    }
}

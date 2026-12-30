//! 描く紙（プレビューの区画）: 見え方・道具の操作・絵の表示。
//!
//! 絵は、画面の画素の数で描く（拡大しても、にじまない）。全体は裏のスレッドで描き（`Worker`）、できるまでは前の絵を伸び縮みさせて見せる。
//! 描いている途中の線は、その線を絵に足したものを、変わった所だけ画面のスレッドで描き直す（`Paper::redraw`）。書き出しと同じ計算で描くので、
//! 離しても見た目が変わらず、消しゴム・レイヤーの重なり・合成モードも、描いている間から正しく見える。

use super::pick::{self, Frame, Grip};
use super::stroke::{self, Raw, Style, Trail};
use super::{Cam, Draw, Here, Settings, Tool, col, fill};
use crate::state::Doc;
use eframe::egui::{self, Color32, CursorIcon, Event, PointerButton, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, pos2, vec2};
use lemonteavideo_core::Project;
use lemonteavideo_core::animation::{Animation, Cel, FillRule, Item, Mat, Node, Paint, Points, Rgba, Scene, Shape, geom};
use lemonteavideo_render::text::RgbaImage;
use lemonteavideo_render::vector::Painter;
use lemonteavideo_ui::icons;
use lemonteavideo_ui::theme::Pal;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};

/// 下に敷く映像
pub struct Under {
    pub tex: egui::TextureId,
    /// 映像（タイムライン）の大きさ
    pub size: [f64; 2],
    /// 映像の画素 → アニメーションの座標
    pub m: Mat,
}

/// 前の絵は青、後の絵はだいだい色で透かす
const BEFORE: [u8; 3] = [0x2a, 0x7d, 0xe1];
const AFTER: [u8; 3] = [0xe2, 0x71, 0x1d];
/// 一番近い絵の濃さ（遠いほど薄く）
const ONION: f32 = 0.34;
/// 選ぶ・枠のつまみを掴める近さ（ポイント）
const NEAR: f32 = 5.0;
/// 太さ直しの、効く範囲の半径（ポイント）と、1 秒あたりの太さの変わり方
const WIDEN: f64 = 26.0;
const WIDEN_RATE: f64 = 1.6;
/// 道具の列の幅
const TOOLS_W: f32 = 38.0;
const BAR_H: f32 = 26.0;
/// 拡大率（座標の 1 の画素の数）の範囲
pub(super) const ZOOM: (f64, f64) = (0.02, 64.0);

/// 頼む絵。同じなら頼み直さない
#[derive(Clone, PartialEq)]
struct Want {
    rev: u64,
    place: (String, String),
    frame: u64,
    cam: Cam,
    size: [u32; 2],
    onion: Option<(u32, u32)>,
}

struct Job {
    no: u64,
    files: u64,
    project: Arc<Project>,
    scene: Scene,
    onion: Vec<(Vec<Node>, [u8; 3], f32)>,
    m: Mat,
    size: [u32; 2],
}

struct Done {
    no: u64,
    main: egui::ColorImage,
    onion: Option<egui::ColorImage>,
    ms: f64,
}

/// 裏で描くスレッド。新しい頼みが来たら、まだ始めていない古いものは描かない
struct Worker {
    slot: Arc<(Mutex<(Option<Job>, bool)>, Condvar)>,
    rx: Receiver<Done>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.slot.0.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.slot.1.notify_all();
    }
}

type Files = Arc<Mutex<HashMap<String, PathBuf>>>;

fn painter(files: &Files) -> Painter {
    let files = files.clone();
    Painter::new(Box::new(move |id| files.lock().ok()?.get(lemonteavideo_core::plain_key(id)).cloned()))
}

fn start(ctx: egui::Context, files: Files) -> Worker {
    let slot: Arc<(Mutex<(Option<Job>, bool)>, Condvar)> = Default::default();
    let (tx, rx) = channel();
    let mine = slot.clone();
    let _ = std::thread::Builder::new().name("animation-paper".into()).spawn(move || {
        let (mut t, mut seen) = (painter(&files), 0);
        loop {
            let job = {
                let mut g = mine.0.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if g.1 {
                        return;
                    }
                    if let Some(j) = g.0.take() {
                        break j;
                    }
                    g = mine.1.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            };
            let t0 = std::time::Instant::now();
            let [w, h] = job.size;
            if std::mem::replace(&mut seen, job.files) != job.files {
                t.files_changed();
            }
            let main = t.draw(&job.project, &job.scene, &job.m, w, h, false, None).ok();
            let mut onion: Option<Vec<u8>> = None;
            for (nodes, tint, alpha) in job.onion {
                let s = Scene { nodes, ..job.scene.clone() };
                if let Ok(img) = t.draw(&job.project, &s, &job.m, w, h, false, None) {
                    tinted(onion.get_or_insert_with(|| vec![0; (w * h * 4) as usize]), &img, tint, alpha);
                }
            }
            let size = [w as usize, h as usize];
            let done = Done {
                no: job.no,
                main: main.map_or_else(|| egui::ColorImage::filled(size, Color32::TRANSPARENT), |i| lemonteavideo_ui::rgba_image(size[0], size[1], &i.data)),
                onion: onion.map(|v| egui::ColorImage::from_rgba_premultiplied(size, &v)),
                ms: t0.elapsed().as_secs_f64() * 1000.0,
            };
            if tx.send(done).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
    Worker { slot, rx }
}

/// 絵 `img` の形を 1 色で、`dst`（乗算済み）に重ねる
fn tinted(dst: &mut [u8], img: &RgbaImage, tint: [u8; 3], alpha: f32) {
    for (d, s) in dst.chunks_exact_mut(4).zip(img.data.chunks_exact(4)) {
        if s[3] == 0 {
            continue;
        }
        let a = s[3] as f32 / 255.0 * alpha;
        for k in 0..4 {
            let v = if k < 3 { tint[k] as f32 * a } else { 255.0 * a };
            d[k] = (v + d[k] as f32 * (1.0 - a) + 0.5) as u8;
        }
    }
}

/// 画面に出している絵
struct Shown {
    cam: Cam,
    size: [u32; 2],
    main: TextureHandle,
    onion: Option<TextureHandle>,
}

/// 今のドラッグ
enum Act {
    Pan { from: Pos2, cam: Cam },
    /// `straight` は、Shift を押している間の、まっすぐな線
    Line { trail: Trail, style: Style, item: Item, straight: bool },
    /// `wait` は、まだ太さに入れていない時間（少しずつ当てると、点の太さの刻みより小さくなって、積み上がらない）
    Width { items: Vec<Item>, thin: bool, at: [f64; 2], changed: bool, wait: f64 },
    /// `to` は、動かし始めたあとの、ポインターの所
    Grip { grip: Grip, frame: Frame, items: Vec<Item>, parts: Vec<lemonteavideo_core::animation::Part>, sel: Vec<usize>, from: [f64; 2], start: Pos2, to: Option<[f64; 2]>, shift: bool },
    Marquee { from: [f64; 2], to: [f64; 2], keep: Vec<usize> },
}

/// 描いている途中のものを入れた、アニメーションの写し
struct Work {
    rev: u64,
    a: Animation,
}

/// ペンとマウスの様子
#[derive(Default)]
struct Pointer {
    /// 最後に届いた筆圧と、ペン（タッチ）からの操作か
    press: Option<f32>,
    touch: bool,
    /// 前のフレームの時刻
    last: f64,
    /// スペースキー（紙を動かすのに使ったか）
    space: Option<bool>,
    /// 点で描くときの、ポインターの所
    hover: Option<[f64; 2]>,
}

#[derive(Default)]
pub struct Paper {
    worker: Option<Worker>,
    files: Files,
    /// `files` を作ったプロジェクトの場所と、もうある素材の場所が変わった回数
    files_of: usize,
    files_rev: u64,
    /// 画面のスレッドで描くもの
    hand: Option<Painter>,
    shown: Option<Shown>,
    asked: Option<Want>,
    sent: VecDeque<(u64, Cam, [u32; 2])>,
    no: u64,
    work: Option<Work>,
    act: Option<Act>,
    /// 今描き足してあるもの（描き替えるとき、前の形の所も描き直す）
    live: Option<Item>,
    /// 点で描いている途中の点と、その線の描き方・色
    points: Vec<[f64; 2]>,
    look: Option<(Style, Rgba)>,
    /// 描くのに使って、まだ「最近使った色」に入れていない色
    used: Option<Rgba>,
    ptr: Pointer,
    /// 紙の部分の画素の大きさと、拡大率
    size: [u32; 2],
    ppp: f32,
    /// 再生中のフレーム（小数）
    pub frame: Option<f64>,
    /// 選んだものの枠（表示の版ごとに測り直す）
    frame_of: Option<((u64, String, u32, Vec<usize>), Option<Frame>)>,
    /// 最後の絵を描いた時間（ミリ秒）と、描き直した回数・画素の数（自己テスト）
    pub ms: f64,
    pub redraws: (u64, u64),
    /// 紙の部分の場所
    pub area: Option<Rect>,
    /// ペンの印を消す設定を、最後にした時刻
    quiet: f64,
}

impl Paper {
    /// 画面のスレッドで描くもの
    pub fn hand(&mut self) -> &mut Painter {
        self.hand.get_or_insert_with(|| painter(&self.files))
    }

    /// 今見せている絵の、座標の 1 の画素の数
    pub(super) fn zoom(&self) -> Option<f64> {
        self.shown.as_ref().map(|s| s.cam.z)
    }

    /// 見えている所の真ん中（座標）
    pub(super) fn center(&self, cam: Cam) -> [f64; 2] {
        cam.back(self.size.map(|v| v as f64 / 2.0))
    }

    pub(super) fn scale(&self) -> f32 {
        self.ppp
    }

    /// 頼んだ絵が、すべて届いたか（試験・自己テスト）
    pub fn settled(&self) -> bool {
        self.sent.is_empty() && self.shown.is_some()
    }

    #[cfg(test)]
    pub(super) fn size(&self) -> [u32; 2] {
        self.size
    }

    #[cfg(test)]
    pub(super) fn shown_id(&self) -> Option<egui::TextureId> {
        self.shown.as_ref().map(|s| s.main.id())
    }

    #[cfg(test)]
    pub(super) fn live_item(&self) -> Option<Item> {
        self.live.clone()
    }

    pub fn busy(&self) -> bool {
        self.act.is_some()
    }

    /// 途中の操作をやめて、元の絵に戻す
    pub fn cancel(&mut self) {
        self.act = None;
        self.live = None;
        self.points.clear();
        (self.work, self.asked) = (None, None);
    }

    /// 点で描いている途中か
    pub fn pointing(&self) -> bool {
        !self.points.is_empty()
    }

    /// 点で描いている途中なら、やめる
    pub fn drop_points(&mut self) -> bool {
        let any = !self.points.is_empty();
        if any {
            self.cancel();
        }
        any
    }

    /// スペースキー: 押して、紙を動かさずに離したら true
    pub fn space(&mut self, ctx: &egui::Context) -> bool {
        let mut tapped = false;
        ctx.input(|i| {
            for e in &i.events {
                if let Event::Key { key: egui::Key::Space, pressed, repeat: false, .. } = e {
                    if *pressed {
                        self.ptr.space = Some(false);
                    } else {
                        tapped |= self.ptr.space.take() == Some(false);
                    }
                }
            }
            if !i.key_down(egui::Key::Space) {
                self.ptr.space = None;
            }
        });
        tapped
    }

    fn cam_or_fit(&mut self, h: &Here, cam: Option<Cam>) -> Cam {
        if let Some(c) = cam {
            return c;
        }
        let (w, h2) = (self.size[0] as f64, self.size[1] as f64);
        let b = if h.stage() {
            [0.0, 0.0, h.a().width as f64, h.a().height as f64]
        } else {
            // 部品: 絵のある所。まだ何もなければ、原点のまわり
            let r = h.a().width.min(h.a().height) as f64 / 4.0;
            let nodes = h.nodes(h.a(), 0.0, false);
            pick::bounds(self.hand(), &h.p, nodes).map_or([-r, -r, r, r], |b| pick::join(Some(b), [-20.0, -20.0, 20.0, 20.0]))
        };
        let (bw, bh) = ((b[2] - b[0]).max(1.0), (b[3] - b[1]).max(1.0));
        let pad = if h.stage() { 1.05 } else { 1.3 };
        let z = (w / (bw * pad)).min(h2 / (bh * pad)).clamp(0.01, 64.0);
        // 紙の角を、画素の境目に
        Cam { z, x: (w / 2.0 - (b[0] + b[2]) / 2.0 * z).round(), y: (h2 / 2.0 - (b[1] + b[3]) / 2.0 * z).round() }
    }

    /// 写しを、今のプロジェクトに合わせる（途中のものを足す前の形）
    fn refresh(&mut self, h: &Here, rev: u64) {
        if self.work.as_ref().is_none_or(|w| w.rev != rev || w.a.id != h.a().id) {
            self.work = Some(Work { rev, a: h.a().clone() });
        }
    }

    /// 写しの、今の絵の中身を替える。`here` は、補間の途中のフレームで、間の形を変えたもの（その場に絵を足す）
    fn set_work(&mut self, h: &Here, rev: u64, items: Vec<Item>, here: bool) {
        self.refresh(h, rev);
        let Some(w) = &mut self.work else { return };
        let cels = &mut w.a.symbols[h.s].layers[h.l].cels;
        match h.at().cel_no() {
            // 途中で足した絵があれば、そこに
            _ if cels.len() > h.at().layer().cels.len() => {
                if let Some(c) = cels.iter_mut().find(|c| c.at == h.f) {
                    c.items = items.into();
                }
            }
            Some(i) if here && h.at().between() => {
                let tween = cels[i].tween.clone();
                cels.insert(i + 1, Cel { tween, ..Cel::new(h.f, items) });
            }
            Some(i) => cels[i].items = items.into(),
            None => cels.insert(0, Cel::new(h.f, items)),
        }
    }

    /// 画像の素材のファイルの場所を、今のプロジェクトに合わせる
    fn note_files(&mut self, p: &Arc<Project>) {
        let at = Arc::as_ptr(p) as usize;
        if self.files_of != at {
            self.files_of = at;
            let now: HashMap<String, PathBuf> = p.media.iter().map(|m| (m.id.clone(), m.path.clone().into())).collect();
            if let Ok(mut f) = self.files.lock() {
                if f.iter().any(|(id, p)| now.get(id) != Some(p)) {
                    self.files_rev += 1;
                    self.hand.iter_mut().for_each(Painter::files_changed);
                }
                *f = now;
            }
        }
    }

    /// 裏のスレッドに、今の絵を頼む
    fn ask(&mut self, ctx: &egui::Context, h: &Here, cam: Cam, frame: f64, set: &Settings, rev: u64, playing: bool) {
        let want = Want {
            rev,
            place: (h.s().id.clone(), h.at().layer().id.clone()),
            frame: frame.to_bits(),
            cam,
            size: self.size,
            onion: (set.onion && !playing && !h.at().layer().hidden).then_some((set.before, set.after)),
        };
        if self.asked.as_ref() == Some(&want) {
            return;
        }
        let a = self.work.as_ref().map_or(h.a(), |w| &w.a);
        let mut onion = Vec::new();
        if let (Some((before, after)), Some(i)) = (want.onion, h.at().cel_no()) {
            let cels = &h.at().layer().cels;
            for (n, back, tint) in [(before as usize, true, BEFORE), (after as usize, false, AFTER)] {
                for k in (1..=n).rev() {
                    let j = if back { i.checked_sub(k) } else { Some(i + k) };
                    if let Some(c) = j.and_then(|j| cels.get(j)).filter(|c| !c.items.is_empty() && c.at < h.s().length) {
                        onion.push((h.a().layer_nodes(&h.s().id, h.l, c.at as f64), tint, ONION / k as f32));
                    }
                }
            }
        }
        let scene = Scene { width: h.a().width, height: h.a().height, nodes: h.nodes(a, frame, !playing), key: 0 };
        self.no += 1;
        self.sent.push_back((self.no, cam, self.size));
        let files = self.files.clone();
        let w = self.worker.get_or_insert_with(|| start(ctx.clone(), files));
        w.slot.0.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(Job { no: self.no, files: self.files_rev, project: h.p.clone(), scene, onion, m: cam.mat(), size: self.size });
        w.slot.1.notify_all();
        self.asked = Some(want);
    }

    /// できた絵を受け取る。`wait` は、頼んだ最後のものができるまで待つ
    fn take(&mut self, ctx: &egui::Context, wait: bool) -> bool {
        let mut got = false;
        while let Some(w) = &self.worker {
            let last = self.sent.back().map(|s| s.0);
            let d = if wait && last.is_some() { w.rx.recv_timeout(std::time::Duration::from_secs(2)).ok() } else { w.rx.try_recv().ok() };
            let Some(d) = d else { break };
            while self.sent.front().is_some_and(|s| s.0 < d.no) {
                self.sent.pop_front();
            }
            let Some((_, cam, size)) = self.sent.pop_front() else { continue };
            let opt = TextureOptions::LINEAR;
            self.ms = d.ms;
            got = true;
            let put = |old: Option<TextureHandle>, name: &str, img: egui::ColorImage| match old {
                Some(mut t) => {
                    t.set(img, opt);
                    t
                }
                None => ctx.load_texture(name, img, opt),
            };
            let (main, onion) = self.shown.take().map_or((None, None), |s| (Some(s.main), s.onion));
            self.shown = Some(Shown { cam, size, main: put(main, "paper", d.main), onion: d.onion.map(|i| put(onion, "paper-onion", i)) });
        }
        got
    }

    /// 写しの絵の、`rects`（座標）の所だけを描き直す
    fn redraw(&mut self, h: &Here, cam: Cam, frame: f64, rects: &[[f64; 4]]) {
        let Some(w) = &self.work else { return };
        let nodes = h.nodes(&w.a, frame, true);
        let [sw, sh] = self.size;
        // 画素の範囲にして、重なるものはまとめる
        let mut px: Vec<[i64; 4]> = Vec::new();
        for r in rects {
            let (a, b) = (cam.to([r[0], r[1]]), cam.to([r[2], r[3]]));
            let mut q = [(a[0].floor() as i64).max(0), (a[1].floor() as i64).max(0), (b[0].ceil() as i64).min(sw as i64), (b[1].ceil() as i64).min(sh as i64)];
            if q[0] >= q[2] || q[1] >= q[3] {
                continue;
            }
            while let Some(i) = px.iter().position(|p| p[0] < q[2] && q[0] < p[2] && p[1] < q[3] && q[1] < p[3]) {
                let p = px.swap_remove(i);
                q = [q[0].min(p[0]), q[1].min(p[1]), q[2].max(p[2]), q[3].max(p[3])];
            }
            px.push(q);
        }
        for q in px {
            let (w, hh) = ((q[2] - q[0]) as u32, (q[3] - q[1]) as u32);
            let m = [cam.z, 0.0, 0.0, cam.z, cam.x - q[0] as f64, cam.y - q[1] as f64];
            let s = Scene { width: h.a().width, height: h.a().height, nodes: near(&nodes, &m, w as f64, hh as f64), key: 0 };
            let Ok(img) = self.hand().draw(&h.p, &s, &m, w, hh, false, None) else { continue };
            self.redraws = (self.redraws.0 + 1, self.redraws.1 + w as u64 * hh as u64);
            if let Some(shown) = &mut self.shown {
                shown.main.set_partial([q[0] as usize, q[1] as usize], lemonteavideo_ui::rgba_image(w as usize, hh as usize, &img.data), TextureOptions::LINEAR);
            }
        }
    }
}

/// 出力の `w` x `h` 画素に掛かりそうなものだけを残す
fn near(nodes: &[Node], m: &Mat, w: f64, h: f64) -> Vec<Node> {
    nodes
        .iter()
        .filter_map(|n| match n {
            Node::Draw(d) => {
                let b = rough(&d.item)?;
                let m = geom::mul(m, &d.m);
                let c = [[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]].map(|p| geom::apply(&m, p));
                let lo = |k: usize| c.iter().map(|p| p[k]).fold(f64::MAX, f64::min);
                let hi = |k: usize| c.iter().map(|p| p[k]).fold(f64::MIN, f64::max);
                (lo(0) < w + 2.0 && hi(0) > -2.0 && lo(1) < h + 2.0 && hi(1) > -2.0).then(|| n.clone())
            }
            Node::Group(g) => {
                let nodes = near(&g.nodes, m, w, h);
                if nodes.is_empty() {
                    return None;
                }
                Some(Node::Group(lemonteavideo_core::animation::Group { nodes, mask: g.mask.as_ref().map(|k| near(k, m, w, h)), ..g.clone() }))
            }
        })
        .collect()
}

/// そのものの中の座標での、大まかな範囲（はみ出さないように、大きめに）。文字・画像は測らない（どこにでも掛かるとみなす）
fn rough(it: &Item) -> Option<[f64; 4]> {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    let mut put = |p: [f32; 2], r: f64| b = [b[0].min(p[0] as f64 - r), b[1].min(p[1] as f64 - r), b[2].max(p[0] as f64 + r), b[3].max(p[1] as f64 + r)];
    let grow = match &it.shape {
        Shape::Stroke { points, size, .. } => {
            points.iter().for_each(|p| put([p[0], p[1]], p[2] as f64 * size / 2.0));
            0.06
        }
        Shape::Path { d, line, .. } => {
            let r = line.as_ref().map_or(0.0, |l| l.width / 2.0);
            for s in &d.0 {
                let (p, n) = s.points();
                p[..n].iter().for_each(|p| put(*p, r));
            }
            0.0
        }
        _ => return Some([-1e7, -1e7, 1e7, 1e7]),
    };
    if b[0] > b[2] {
        return None;
    }
    let g = ((b[2] - b[0]) + (b[3] - b[1])) * grow + 0.5;
    Some([b[0] - g, b[1] - g, b[2] + g, b[3] + g])
}

/// 太さ直し: `at` のまわり `r` の線を、`k` 倍（近いほど強く）に
fn widen(it: &Item, m: &Mat, at: [f64; 2], r: f64, k: f64) -> Option<Item> {
    let Shape::Stroke { points, size, color } = &it.shape else { return None };
    if it.erase {
        return None;
    }
    let p: Vec<stroke::Pt> = points.iter().map(|p| p.map(f64::from)).collect();
    let hits = |p: &stroke::Pt| { let q = geom::apply(m, [p[0], p[1]]); (q[0] - at[0]).hypot(q[1] - at[1]) };
    let scale = m[0].hypot(m[1]).max(1e-6);
    // 点の間が空いている所は、点を足してから
    let fine = stroke::finer(&p, r / scale / 3.0);
    if !fine.iter().any(|p| hits(p) < r) {
        return None;
    }
    let out: Vec<stroke::Pt> = fine
        .iter()
        .map(|p| {
            let d = hits(p);
            if d < r { [p[0], p[1], (p[2].max(0.02) * k.powf(1.0 - d / r)).clamp(0.03, 6.0)] } else { *p }
        })
        .collect();
    Some(Item { shape: Shape::Stroke { points: Points::new(out), size: *size, color: *color }, ..it.clone() })
}

/// 太さ直しを終えた線の、形の変わらない点を省く（なぞっている間は省かない。1 回の変化が小さいと、省かれて積み上がらない）
fn thinned(it: &mut Item) {
    if let Shape::Stroke { points, size, .. } = &mut it.shape {
        let p: Vec<stroke::Pt> = points.iter().map(|p| p.map(f64::from)).collect();
        *points = Points::new(stroke::thin(&p, 0.05, *size));
    }
}

impl Draw {
    /// 紙と道具の列を描く
    pub fn paper(&mut self, ui: &mut egui::Ui, doc: &mut Doc, set: &mut Settings, under: Option<Under>) {
        let all = ui.available_rect_before_wrap();
        let ppp = ui.ctx().pixels_per_point();
        let Some(h) = self.here(doc) else { return };
        // 紙の部分を、画面の画素の境目に合わせる
        let snap = |v: f32| (v * ppp).round() / ppp;
        let area = Rect::from_min_max(pos2(snap(all.left() + TOOLS_W), snap(all.top())), pos2(snap(all.right()), snap(all.bottom() - BAR_H)));
        if area.width() < 8.0 || area.height() < 8.0 {
            return;
        }
        let size = [(area.width() * ppp).round() as u32, (area.height() * ppp).round() as u32];
        if self.paper.size != size {
            // 大きさが変わっても、真ん中に見えている所を保つ
            let old = self.paper.size;
            if let Some(c) = self.view().and_then(|v| v.cam.as_mut()) {
                c.x += ((size[0] as f64 - old[0] as f64) / 2.0).round();
                c.y += ((size[1] as f64 - old[1] as f64) / 2.0).round();
            }
        }
        (self.paper.size, self.paper.ppp, self.paper.area) = (size, ppp, Some(area));
        // 窓が増えることがあるので、ときどき
        let now = ui.input(|i| i.time);
        if now - self.paper.quiet > 3.0 || self.paper.quiet == 0.0 {
            self.paper.quiet = now;
            super::pen::quiet();
        }
        self.paper.note_files(&h.p);
        let cam = self.cam(&h);

        self.tool_column(ui, Rect::from_min_max(all.min, pos2(all.left() + TOOLS_W, area.bottom())), doc, set);
        let resp = ui.interact(area, egui::Id::unique("draw-paper"), Sense::click_and_drag());
        let cam = self.wheel(ui, &resp, area, cam);
        self.pointer(ui, &resp, area, cam, doc, &h, set);
        self.dropped(ui, &resp, area, cam, doc);

        if let Some(c) = self.paper.used.take() {
            set.used(c);
            self.changed = true;
        }

        // 操作で変わったあとの、今の絵
        let Some(h) = self.here(doc) else { return };
        let now = doc.revision();
        self.paper.note_files(&h.p);
        let cam = self.cam(&h);
        if self.paper.act.is_none() {
            let stale = self.paper.work.as_ref().is_none_or(|w| w.rev != now);
            if self.paper.live.is_none() || stale {
                self.paper.refresh(&h, now);
            }
            if self.paper.live.is_some() && stale {
                // 点で描いている途中に、ほかの所で編集された: 新しい絵の上に、描き足し直す
                self.grow_points(&h, cam, now, set);
            }
        }
        let playing = self.playing();
        let frame = self.paper.frame.filter(|_| playing).unwrap_or(h.f as f64);
        if self.paper.act.is_none() || self.paper.asked.as_ref().is_none_or(|w| w.cam != cam) {
            self.paper.ask(ui.ctx(), &h, cam, frame, set, now, playing);
        }
        if self.paper.take(ui.ctx(), false) {
            self.redraw_live(&h, cam);
        }
        self.show(ui, &resp, area, cam, &h, set, under, now);
        self.bar(ui, Rect::from_min_max(pos2(all.left(), area.bottom()), all.max), &h, cam);
    }

    /// 今の見え方。部品の中は、描くたびに見え方が変わらないように、はじめに決めたものを覚える
    pub(super) fn cam(&mut self, h: &Here) -> Cam {
        let kept = self.view().and_then(|v| v.cam);
        let c = self.paper.cam_or_fit(h, kept);
        if kept.is_none() && !h.stage() {
            if let Some(v) = self.view() {
                v.cam = Some(c);
            }
        }
        c
    }

    /// プロジェクトのパネルからドラッグした画像を、離した所に置く
    fn dropped(&mut self, ui: &egui::Ui, resp: &egui::Response, area: Rect, cam: Cam, doc: &mut Doc) {
        let Some(d) = resp.dnd_release_payload::<crate::media_ui::MediaDrag>() else { return };
        let (Some(pos), Some(h)) = (ui.input(|i| i.pointer.latest_pos()), self.here(doc)) else { return };
        let at = cam.back(self.px(area, pos));
        let still = |id: &str| h.p.media(id).and_then(|m| m.info.as_ref()?.video.as_ref()).is_some_and(|v| v.still);
        let id = match &d.source {
            lemonteavideo_core::ClipSource::Media { media_id, .. } if still(media_id) => media_id.clone(),
            _ => {
                self.say = Some(tr!("紙に置けるのは、画像の素材です").into());
                return;
            }
        };
        self.put_image(doc, &h, &id, Some(at));
    }

    /// 道具の列
    fn tool_column(&mut self, ui: &mut egui::Ui, r: Rect, doc: &mut Doc, set: &mut Settings) {
        ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink2(vec2(3.0, 2.0))), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(r));
            ui.spacing_mut().item_spacing.y = 2.0;
            for t in Tool::ALL {
                let tip = format!("{} ({})\n{}", t.name(), t.key().1, t.help());
                if icons::button(ui, t.icon(), self.tool == t, &tip).clicked() {
                    self.set_tool(doc, t);
                }
            }
            ui.add_space(6.0);
            // 今の色
            let (cr, resp) = ui.allocate_exact_size(vec2(30.0, 24.0), Sense::hover());
            lemonteavideo_ui::paint_checker(ui, cr.shrink(2.0));
            ui.painter().rect(cr.shrink(2.0), 3.0, col(set.color), Stroke::new(1.0, Pal::of(ui).gray(120)), egui::StrokeKind::Inside);
            resp.on_hover_text(tr!("描く色 (右の「色」で変える)"));
        });
    }

    /// 紙の下の欄: 拡大率と、道具の説明
    fn bar(&mut self, ui: &mut egui::Ui, r: Rect, h: &Here, cam: Cam) {
        ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink2(vec2(4.0, 1.0))), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(r));
            ui.horizontal_centered(|ui| {
                // 100% = アニメーションの座標の 1 が、画面の 1 画素
                if ui.button(format!("{:.0}%", cam.z * 100.0)).on_hover_text(tr!("全体が入る大きさに戻す (Ctrl+0)\nホイールか + と - のキーで拡大・縮小")).clicked() {
                    self.fit();
                }
                let place = if h.stage() { format!("{}x{}", h.a().width, h.a().height) } else { h.s().name.clone() };
                ui.label(egui::RichText::new(place).small().weak());
                ui.separator();
                let help = if self.paper.points.is_empty() { self.tool.help() } else { tr!("続けてクリックで点を足す。ダブルクリックか Enter で終わる、Esc でやめる") };
                ui.add(egui::Label::new(egui::RichText::new(help).small()).truncate()).on_hover_text(help);
            });
        });
    }

    /// ホイール: ポインターの所を中心に拡大・縮小
    fn wheel(&mut self, ui: &egui::Ui, resp: &egui::Response, area: Rect, cam: Cam) -> Cam {
        if !resp.contains_pointer() || self.paper.busy() {
            return cam;
        }
        let (d, zoom, at) = ui.input(|i| (i.smooth_scroll_delta.y + i.smooth_scroll_delta.x, i.zoom_delta(), i.pointer.hover_pos()));
        let k = (d as f64 / 40.0 * 0.18).exp() * zoom as f64;
        let (Some(at), true) = (at, k != 1.0) else { return cam };
        let p = self.px(area, at);
        let c = cam.back(p);
        let z = (cam.z * k).clamp(ZOOM.0, ZOOM.1);
        let n = Cam { z, x: p[0] - c[0] * z, y: p[1] - c[1] * z };
        if let Some(v) = self.view() {
            v.cam = Some(n);
        }
        n
    }

    /// 画面の点 → 紙の部分の画素
    fn px(&self, area: Rect, p: Pos2) -> [f64; 2] {
        let d = (p - area.min) * self.paper.ppp;
        [d.x as f64, d.y as f64]
    }

    /// ポインターとペンの操作
    #[allow(clippy::too_many_arguments)]
    fn pointer(&mut self, ui: &egui::Ui, resp: &egui::Response, area: Rect, cam: Cam, doc: &mut Doc, h: &Here, set: &mut Settings) {
        let (events, now, mods) = ui.input(|i| (i.events.clone(), i.time, i.modifiers));
        // この紙の上で押したか（押してすぐ離したものは、もう押していないので、クリックとして分かる）
        let mine = resp.is_pointer_button_down_on() || resp.clicked() || resp.secondary_clicked() || resp.middle_clicked() || resp.drag_stopped();
        // 描くのに時間がかかると、「離す」と「次に押す」が 1 回の更新にまとめて届く。そのときは egui の答え（`mine`）では分からないので、
        // 押した所で見分ける（端は、となりの欄との境目を動かすつまみに掛かる）
        let inner = area.shrink(ui.style().interaction.resize_grab_radius_side);
        let ours = mine || self.paper.busy();
        let on = |p: Pos2| mine || (inner.contains(p) && ui.ctx().layer_id_at(p).is_none_or(|l| l == ui.layer_id()));
        let count = events.iter().filter(|e| matches!(e, Event::PointerMoved(_))).count() as f64;
        // 1 フレームの間に届いた動きには時刻がないので、前のフレームからの間に等しく並べる（描いている途中でなければ、前のフレームが
        // ずっと前のことがある）
        let last = if self.paper.busy() { self.paper.ptr.last } else { self.paper.ptr.last.max(now - 0.15) };
        let mut k = 0.0;
        let (mut h, mut cam) = (h.clone(), cam);
        for e in &events {
            let t = if k < count { last + (now - last) * k / count } else { now };
            match e {
                Event::Touch { force, .. } => (self.paper.ptr.touch, self.paper.ptr.press) = (true, *force),
                Event::MouseMoved(_) if !self.paper.busy() => self.paper.ptr.touch = false,
                Event::PointerMoved(p) => {
                    k += 1.0;
                    self.moved(*p, area, cam, last + (now - last) * k / count, set, mods);
                }
                Event::PointerButton { pos, button, pressed: true, .. } if ours && self.paper.act.is_none() && on(*pos) => {
                    if !events.iter().any(|e| matches!(e, Event::Touch { .. })) {
                        self.paper.ptr.touch = false;
                    }
                    // 同じ更新の中で、前の線が足されたり、紙が動いたりしている
                    let Some(n) = self.here(doc) else { return };
                    h = n;
                    cam = self.cam(&h);
                    self.pressed(ui, *pos, *button, area, cam, t, doc, &h, set, mods);
                }
                Event::PointerButton { button, pressed: false, .. } => self.released(*button, cam, doc, &h, set),
                _ => {}
            }
        }
        // 窓の外で離したなど、離したことが届かなかった
        if self.paper.busy() && !ui.input(|i| i.pointer.any_down()) {
            self.released(PointerButton::Primary, cam, doc, &h, set);
        }
        if resp.double_clicked() {
            self.double(doc, &h);
        }
        let Some(h) = self.here(doc) else { return };
        let (h, cam) = (&h, self.cam(&h));
        // 途中のものを、今の所まで描く（1 フレームに何回動きが届いても、描くのは 1 回）
        let rev = doc.revision();
        match &mut self.paper.act {
            Some(Act::Line { trail, style, straight, .. }) => {
                let was = std::mem::replace(straight, mods.shift);
                if style.pull {
                    // 止まっている間も、線の先が追いつくように
                    let s = *style;
                    trail.follow(now, &s);
                    ui.ctx().request_repaint();
                }
                if k > 0.0 || style.pull || was != mods.shift {
                    self.grow_line(h, cam, rev);
                }
            }
            Some(Act::Width { .. }) => {
                self.widen(h, cam, rev, (now - self.paper.ptr.last).clamp(0.0, 0.05), mods.alt);
                ui.ctx().request_repaint();
            }
            Some(Act::Grip { to: Some(_), shift, .. }) => {
                let was = std::mem::replace(shift, mods.shift);
                if k > 0.0 || was != mods.shift {
                    self.drag_items(h, cam, rev);
                }
            }
            None if k > 0.0 && !self.paper.points.is_empty() => self.grow_points(h, cam, rev, set),
            _ => {}
        }
        self.paper.ptr.last = now;
        self.cursor(ui, resp, cam);
    }

    /// 道具に合わせたカーソル
    fn cursor(&self, ui: &egui::Ui, resp: &egui::Response, _: Cam) {
        if !resp.contains_pointer() && !self.paper.busy() {
            return;
        }
        let hand = self.tool == Tool::Hand || self.paper.ptr.space.is_some();
        let icon = match &self.paper.act {
            Some(Act::Pan { .. }) => CursorIcon::Grabbing,
            _ if hand => CursorIcon::Grab,
            Some(Act::Grip { .. }) => return,
            _ => match self.tool {
                Tool::Select => return,
                Tool::Brush | Tool::Erase | Tool::Points => CursorIcon::Crosshair,
                Tool::Fill => CursorIcon::Cell,
                Tool::Width | Tool::Pick => CursorIcon::Crosshair,
                Tool::Hand => CursorIcon::Grab,
            },
        };
        ui.ctx().set_cursor_icon(icon);
    }

    #[allow(clippy::too_many_arguments)]
    fn pressed(&mut self, ui: &egui::Ui, pos: Pos2, button: PointerButton, area: Rect, cam: Cam, now: f64, doc: &mut Doc, h: &Here, set: &mut Settings, mods: egui::Modifiers) {
        let at = cam.back(self.px(area, pos));
        if button == PointerButton::Middle || (button == PointerButton::Primary && (self.tool == Tool::Hand || self.paper.ptr.space.is_some())) {
            if let Some(s) = &mut self.paper.ptr.space {
                *s = true;
            }
            self.paper.act = Some(Act::Pan { from: pos, cam });
            return;
        }
        if button == PointerButton::Secondary && self.tool != Tool::Width || !matches!(button, PointerButton::Primary | PointerButton::Secondary) {
            return;
        }
        self.stop(doc);
        let rev = doc.revision();
        match self.tool {
            Tool::Brush | Tool::Erase => {
                if !self.may_edit(h) {
                    return;
                }
                let erase = self.tool == Tool::Erase;
                let style = self.style(set, cam, erase);
                let press = self.paper.ptr.press.filter(|_| self.paper.ptr.touch && set.pressure);
                let trail = Trail::new(Raw { x: at[0], y: at[1], press, t: now });
                let mut item = Item::new(Shape::Stroke { points: Points::default(), size: style.size, color: if erase { Rgba::default() } else { set.color } });
                item.erase = erase;
                self.settle(ui.ctx(), h, cam, set, rev);
                self.paper.act = Some(Act::Line { trail, style, item, straight: mods.shift });
                self.grow_line(h, cam, rev);
            }
            Tool::Points => {
                if self.may_edit(h) {
                    if self.paper.points.is_empty() {
                        self.settle(ui.ctx(), h, cam, set, rev);
                    }
                    self.paper.points.push(at);
                    self.grow_points(h, cam, rev, set);
                }
            }
            Tool::Fill => self.fill_at(doc, h, cam, at, set),
            Tool::Width => {
                if self.may_edit(h) {
                    self.settle(ui.ctx(), h, cam, set, rev);
                    self.paper.act = Some(Act::Width { items: h.at().now().into_owned(), thin: button == PointerButton::Secondary, at, changed: false, wait: 0.0 });
                }
            }
            Tool::Pick => {
                if let Some(c) = self.color_at(h, cam, at, set) {
                    set.color = c;
                    self.changed = true;
                }
            }
            Tool::Select => self.press_select(ui, pos, cam, at, doc, h, set, mods),
            Tool::Hand => {}
        }
    }

    /// 描き始める前に、今の見え方の絵がそろうのを待つ（描いた所だけを描き直すので、下地が要る）
    fn settle(&mut self, ctx: &egui::Context, h: &Here, cam: Cam, set: &Settings, rev: u64) {
        self.paper.refresh(h, rev);
        self.paper.ask(ctx, h, cam, h.f as f64, set, rev, false);
        if self.paper.shown.as_ref().is_none_or(|s| s.cam != cam || s.size != self.paper.size) || self.paper.sent.back().is_some() {
            self.paper.take(ctx, true);
        }
    }

    fn style(&self, set: &Settings, cam: Cam, erase: bool) -> Style {
        let zoom = cam.z / self.paper.ppp.max(0.1) as f64;
        Style { smooth: set.smooth, pull: set.pull, head: if erase { 0.0 } else { set.head }, tail: if erase { 0.0 } else { set.tail }, speed: if erase { 0.0 } else { set.speed }, size: if erase { set.erase_size } else { set.size } * self.unit(), zoom, unit: self.unit() }
    }

    fn moved(&mut self, pos: Pos2, area: Rect, cam: Cam, t: f64, set: &Settings, mods: egui::Modifiers) {
        let at = cam.back(self.px(area, pos));
        self.paper.ptr.hover = Some(at);
        let press = self.paper.ptr.press.filter(|_| self.paper.ptr.touch && set.pressure);
        let ppp = self.paper.ppp;
        match &mut self.paper.act {
            Some(Act::Pan { from, cam }) => {
                let d = (pos - *from) * ppp;
                let n = Cam { x: cam.x + d.x.round() as f64, y: cam.y + d.y.round() as f64, ..*cam };
                if let Some(v) = self.view() {
                    v.cam = Some(n);
                }
            }
            Some(Act::Line { trail, style, .. }) => {
                let s = *style;
                trail.push(Raw { x: at[0], y: at[1], press, t }, &s);
            }
            Some(Act::Width { at: a, .. }) => *a = at,
            Some(Act::Grip { start, to, shift, .. }) => {
                // 押しただけでは動かさない
                if to.is_some() || start.distance(pos) >= 3.0 {
                    (*to, *shift) = (Some(at), mods.shift);
                }
            }
            Some(Act::Marquee { to, .. }) => *to = at,
            None => {}
        }
    }

    fn released(&mut self, button: PointerButton, cam: Cam, doc: &mut Doc, h: &Here, set: &mut Settings) {
        let Some(act) = self.paper.act.take() else { return };
        if button == PointerButton::Middle && !matches!(act, Act::Pan { .. }) {
            self.paper.act = Some(act);
            return;
        }
        match act {
            Act::Pan { .. } => {}
            Act::Line { mut trail, style, mut item, straight } => {
                trail.finish(&style);
                if let Shape::Stroke { points, .. } = &mut item.shape {
                    *points = stroke::finished(&if straight { trail.straight(&style, true) } else { trail.shape(&style, true) }, &style);
                }
                if !item.erase {
                    set.used(set.color);
                    self.changed = true;
                }
                self.add_item(doc, h, item);
            }
            Act::Width { mut items, changed, .. } => {
                if changed {
                    items.iter_mut().zip(&*h.at().now()).filter(|(a, b)| *a != *b).for_each(|(a, _)| thinned(a));
                    self.commit_now(doc, h, items);
                } else {
                    self.paper.cancel();
                }
            }
            Act::Grip { grip, frame, items, parts, sel, from, to, shift, .. } => match to {
                Some(to) => {
                    let all = put(&items, &sel, pick::drag(grip, &frame, &items, &parts, &sel, from, to, shift));
                    self.commit_now(doc, h, all);
                }
                None => self.paper.cancel(),
            },
            Act::Marquee { from, to, mut keep } => {
                let r = [from[0].min(to[0]), from[1].min(to[1]), from[0].max(to[0]), from[1].max(to[1])];
                if (r[2] - r[0]).max(r[3] - r[1]) * cam.z > 4.0 {
                    let parts = h.parts(h.a(), h.l);
                    for (i, p) in parts.into_iter().enumerate() {
                        let b = pick::bounds(self.paper.hand(), &h.p, p.nodes);
                        if b.is_some_and(|b| b[0] < r[2] && r[0] < b[2] && b[1] < r[3] && r[1] < b[3]) && !keep.contains(&i) {
                            keep.push(i);
                        }
                    }
                }
                self.select(keep);
            }
        }
    }

    /// 線を足す（一番上に。今のフレームに絵がなければ、ここに作る）
    fn add_item(&mut self, doc: &mut Doc, h: &Here, item: Item) {
        let mut items = h.items().to_vec();
        items.push(item);
        self.commit(doc, h, items);
    }

    /// 今の絵の中身を替える編集をして、途中のものを片付ける。画面には、描き直した絵が届くまで、今の見え方のまま
    fn commit(&mut self, doc: &mut Doc, h: &Here, items: Vec<Item>) {
        let c = h.at().set_items(items);
        self.run(doc, vec![c]);
        self.paper.cancel();
    }

    /// `commit` と同じ。`items` は、今見えているもの（`At::now`）を変えたもの
    fn commit_now(&mut self, doc: &mut Doc, h: &Here, items: Vec<Item>) {
        let c = h.at().set_now(items);
        self.run(doc, c);
        self.paper.cancel();
    }

    /// 描いている線を、今の跡に合わせる
    fn grow_line(&mut self, h: &Here, cam: Cam, rev: u64) {
        let Some(Act::Line { trail, style, item, straight }) = &self.paper.act else { return };
        let mut item = item.clone();
        if let Shape::Stroke { points, .. } = &mut item.shape {
            *points = stroke::shown(&if *straight { trail.straight(style, false) } else { trail.shape(style, false) }, style);
        }
        self.put_live(h, cam, rev, item);
    }

    /// 点で描いている線を、今の点とポインターの所に合わせる
    fn grow_points(&mut self, h: &Here, cam: Cam, rev: u64, set: &Settings) {
        let mut p = self.paper.points.clone();
        p.extend(self.paper.ptr.hover.filter(|q| p.last().is_none_or(|l| (l[0] - q[0]).hypot(l[1] - q[1]) > 0.01)));
        let style = self.style(set, cam, false);
        self.paper.look = Some((style, set.color));
        let item = Item::new(Shape::Stroke { points: stroke::shown(&stroke::points(&p, &style), &style), size: style.size, color: set.color });
        self.put_live(h, cam, rev, item);
    }

    /// 点で描いている線の、最後の点を外す
    pub(super) fn drop_point(&mut self, doc: &Doc, h: &Here, set: &Settings) {
        self.paper.points.pop();
        if self.paper.points.is_empty() {
            return self.paper.cancel();
        }
        let cam = self.cam(h);
        self.grow_points(h, cam, doc.revision(), set);
    }

    /// 途中の線 `item` を、写しの絵の一番上に置き、変わった所を描き直す
    fn put_live(&mut self, h: &Here, cam: Cam, rev: u64, item: Item) {
        let old = self.paper.live.replace(item.clone());
        let mut items = h.items().to_vec();
        let zoom = cam.z;
        let rects = match (&old.as_ref().map(|o| &o.shape), &item.shape) {
            (Some(Shape::Stroke { points: a, size, .. }), Shape::Stroke { points: b, .. }) => stroke::changed(a, b, *size, zoom),
            (_, Shape::Stroke { points: b, size, .. }) => stroke::changed(&[], b, *size, zoom),
            _ => Vec::new(),
        };
        items.push(item);
        self.paper.set_work(h, rev, items, false);
        self.paper.redraw(h, cam, h.f as f64, &rects);
    }

    /// 選んだものを、つまみの今の所に合わせて、動いたものの所を描き直す
    fn drag_items(&mut self, h: &Here, cam: Cam, rev: u64) {
        let Some(Act::Grip { grip, frame, items, parts, sel, from, to: Some(to), shift, .. }) = &self.paper.act else { return };
        let all = put(items, sel, pick::drag(*grip, frame, items, parts, sel, *from, *to, *shift));
        // 親が動けば、子も動く
        let which: Vec<usize> = if all.iter().any(|i| i.parent.is_some()) { (0..all.len()).collect() } else { sel.clone() };
        let grow = 2.0 / cam.z;
        let boxes = |t: &mut Paper| -> Vec<[f64; 4]> {
            let Some(w) = &t.work else { return Vec::new() };
            let mut parts = h.parts(&w.a, h.l);
            let nodes: Vec<Vec<Node>> = which.iter().filter_map(|k| parts.get_mut(*k).map(|p| std::mem::take(&mut p.nodes))).collect();
            nodes.into_iter().filter_map(|n| pick::bounds(t.hand(), &h.p, n)).map(|b| [b[0] - grow, b[1] - grow, b[2] + grow, b[3] + grow]).collect()
        };
        let mut rects = boxes(&mut self.paper);
        self.paper.set_work(h, rev, all, true);
        rects.extend(boxes(&mut self.paper));
        self.paper.redraw(h, cam, h.f as f64, &rects);
    }

    /// 裏で描いた絵が届いた: 途中のものは入っていないので、もう一度描き足す
    fn redraw_live(&mut self, h: &Here, cam: Cam) {
        if self.paper.shown.as_ref().is_none_or(|s| s.cam != cam) {
            return;
        }
        match (&self.paper.act, &self.paper.live) {
            (_, Some(item)) => {
                if let Shape::Stroke { points, size, .. } = &item.shape {
                    let r = stroke::changed(&[], points, *size, cam.z);
                    self.paper.redraw(h, cam, h.f as f64, &r);
                }
            }
            (Some(Act::Width { .. } | Act::Grip { to: Some(_), .. }), _) => {
                let (a, b) = (cam.back([0.0, 0.0]), cam.back(self.paper.size.map(f64::from)));
                self.paper.redraw(h, cam, h.f as f64, &[[a[0], a[1], b[0], b[1]]]);
            }
            _ => {}
        }
    }

    /// 太さ直し: 押している間、ポインターのまわりの線を太く・細くする
    fn widen(&mut self, h: &Here, cam: Cam, rev: u64, dt: f64, alt: bool) {
        let r = WIDEN * self.paper.ppp as f64 / cam.z;
        let parts = h.parts(h.a(), h.l);
        let Some(Act::Width { items, thin, at, changed, wait }) = &mut self.paper.act else { return };
        *wait += dt;
        if *wait < 0.025 {
            return;
        }
        let dt = std::mem::take(wait);
        let k = (WIDEN_RATE * dt * if *thin || alt { -1.0 } else { 1.0 }).exp();
        let mut any = false;
        for (it, p) in items.iter_mut().zip(&parts) {
            if let Some(n) = widen(it, &p.m, *at, r, k) {
                (*it, any) = (n, true);
            }
        }
        if any {
            *changed = true;
            let (all, at) = (items.clone(), *at);
            self.paper.set_work(h, rev, all, true);
            let g = r * 1.6 + 6.0 / cam.z;
            self.paper.redraw(h, cam, h.f as f64, &[[at[0] - g, at[1] - g, at[0] + g, at[1] + g]]);
        }
    }

    /// 点で描いている線を終える。点が足りなければ、やめる。途中でなければ false
    pub(super) fn end_points(&mut self, doc: &mut Doc) -> bool {
        if self.paper.points.is_empty() {
            return false;
        }
        let mut p = std::mem::take(&mut self.paper.points);
        let (Some(h), Some((style, color))) = (self.here(doc), self.paper.look) else {
            self.paper.cancel();
            return true;
        };
        // ダブルクリックで終わると、最後の点が 2 つになる
        let near = 3.0 * self.paper.ppp as f64 / self.cam(&h).z;
        p.dedup_by(|b, a| (b[0] - a[0]).hypot(b[1] - a[1]) < near);
        if p.len() < 2 {
            self.paper.cancel();
            return true;
        }
        let item = Item::new(Shape::Stroke { points: stroke::finished(&stroke::points(&p, &style), &style), size: style.size, color });
        self.paper.used = Some(color);
        self.add_item(doc, &h, item);
        true
    }

    /// ダブルクリック: 点で描くのを終える・部品の中を開く
    fn double(&mut self, doc: &mut Doc, h: &Here) {
        match self.tool {
            Tool::Points => drop(self.end_points(doc)),
            Tool::Select => {
                if let [k] = self.sel() {
                    if let Some(Shape::Symbol { symbol, .. }) = h.items().get(*k).map(|i| &i.shape) {
                        let id = symbol.clone();
                        self.enter(doc, &id);
                    }
                }
            }
            _ => {}
        }
    }

    /// 選ぶ道具で押した: つまみ・選んだものの中・ほかのもの・何もない所
    #[allow(clippy::too_many_arguments)]
    fn press_select(&mut self, ui: &egui::Ui, pos: Pos2, cam: Cam, at: [f64; 2], doc: &mut Doc, h: &Here, set: &Settings, mods: egui::Modifiers) {
        let rev = doc.revision();
        let area = self.paper.area.unwrap_or(Rect::NOTHING);
        let grip = self.frame(h, rev).and_then(|f| self.grip_at(&f, area, cam, pos, mods.alt));
        let grip = match grip {
            Some(g) if !(mods.command || (mods.shift && g == Grip::Move)) => Some(g),
            _ => None,
        };
        if grip.is_none() || grip == Some(Grip::Move) {
            let hit = self.hit(h, cam, at, NEAR as f64 * 0.8);
            match hit {
                Some((l, k)) if l != h.l => {
                    // ほかのレイヤーのもの: そのレイヤーに移って選ぶ
                    if let Some(v) = self.view() {
                        (v.layer, v.sel) = (h.s().layers[l].id.clone(), vec![k]);
                    }
                    return;
                }
                Some((_, k)) => {
                    let mut sel = self.sel().to_vec();
                    if mods.command || mods.shift {
                        match sel.iter().position(|s| *s == k) {
                            Some(i) => drop(sel.remove(i)),
                            None => sel.push(k),
                        }
                        self.select(sel);
                        return;
                    }
                    if !sel.contains(&k) {
                        self.select(vec![k]);
                    }
                }
                None if grip.is_none() => {
                    let keep = if mods.command || mods.shift { self.sel().to_vec() } else { Vec::new() };
                    self.select(keep.clone());
                    self.paper.act = Some(Act::Marquee { from: at, to: at, keep });
                    return;
                }
                None => {}
            }
        }
        let sel = self.sel().to_vec();
        if sel.is_empty() || !self.may_edit(h) {
            return;
        }
        let Some(frame) = self.frame(h, rev) else { return };
        self.settle(ui.ctx(), h, cam, set, rev);
        let parts = h.parts(h.a(), h.l);
        self.paper.act = Some(Act::Grip { grip: grip.unwrap_or(Grip::Move), frame, items: h.at().now().into_owned(), parts, sel, from: at, start: pos, to: None, shift: mods.shift });
    }

    /// 選んだものの枠
    pub(super) fn frame(&mut self, h: &Here, rev: u64) -> Option<Frame> {
        let sel = self.sel().to_vec();
        if sel.is_empty() {
            return None;
        }
        let key = (rev, format!("{}/{}/{}", h.a().id, h.s().id, h.at().layer().id), h.f, sel);
        if self.paper.frame_of.as_ref().is_none_or(|f| f.0 != key) {
            let parts = h.parts(h.a(), h.l);
            let f = Frame::of(self.paper.hand(), &h.p, &h.at().now(), &parts, &key.3);
            self.paper.frame_of = Some((key, f));
        }
        self.paper.frame_of.as_ref()?.1.clone()
    }

    fn screen(&self, area: Rect, cam: Cam, p: [f64; 2]) -> Pos2 {
        let q = cam.to(p);
        area.min + vec2(q[0] as f32, q[1] as f32) / self.paper.ppp
    }

    /// 回転のつまみの所: 枠の上の辺の、少し外
    fn turn_at(&self, f: &Frame, area: Rect, cam: Cam) -> Pos2 {
        let (top, mid) = (self.screen(area, cam, f.at(0.0, -1.0)), self.screen(area, cam, f.at(0.0, 0.0)));
        let d = top - mid;
        let up = if d.length() > 0.5 { d.normalized() } else { vec2(0.0, -1.0) };
        top + up * 22.0
    }

    /// 出す、大きさのつまみ（狭くて重なる所のものは出さない）
    fn shown_sizes(&self, f: &Frame, area: Rect, cam: Cam) -> Vec<(i8, i8)> {
        let at = |x: f64, y: f64| self.screen(area, cam, f.at(x, y));
        let (w, h) = (at(-1.0, 0.0).distance(at(1.0, 0.0)), at(0.0, -1.0).distance(at(0.0, 1.0)));
        let room = 34.0;
        f.sizes().filter(|(x, y)| if *x == 0 { h > room } else if *y == 0 { w > room } else { w.max(h) > room * 0.7 }).collect()
    }

    /// 画面の点 `pos` にある、枠のつまみ（枠の中は移動）
    fn grip_at(&self, f: &Frame, area: Rect, cam: Cam, pos: Pos2, alt: bool) -> Option<Grip> {
        let far = |p: [f64; 2]| self.screen(area, cam, p).distance(pos);
        if self.turn_at(f, area, cam).distance(pos) < NEAR + 4.0 {
            return Some(Grip::Rotate);
        }
        // 回転の中心は、枠の真ん中にあることが多い。そこを掴んで動かせるように、Alt を押しているときだけ
        if alt && f.single && far(f.pivot) < NEAR + 5.0 {
            return Some(Grip::Pivot);
        }
        // 一番近いつまみ。細い線や小さいもので、辺のつまみが真ん中をふさぐときは、中（移動）を優先する
        let grips = self.shown_sizes(f, area, cam);
        if let Some((x, y)) = grips.into_iter().min_by(|a, b| far(f.at(a.0 as f64, a.1 as f64)).total_cmp(&far(f.at(b.0 as f64, b.1 as f64)))).filter(|(x, y)| far(f.at(*x as f64, *y as f64)) < NEAR + 3.0) {
            return Some(Grip::Size(x, y));
        }
        let i = geom::invert(&f.m)?;
        let p = geom::apply(&i, cam.back(self.px(area, pos)));
        let pad = NEAR as f64 * self.paper.ppp as f64 / cam.z / f.m[0].hypot(f.m[1]).max(1e-6);
        (p[0] > f.b[0] - pad && p[0] < f.b[2] + pad && p[1] > f.b[1] - pad && p[1] < f.b[3] + pad).then_some(Grip::Move)
    }

    /// 点 `at` のまわり `near`（ポイント）にある一番上のもの（レイヤーの番号・絵の中の番号）。今のレイヤーを先に、なければほかの見えている
    /// レイヤー（上から）
    fn hit(&mut self, h: &Here, cam: Cam, at: [f64; 2], near: f64) -> Option<(usize, usize)> {
        self.find_at(h, cam, at, near, false)
    }

    /// `hit` と同じ。`seen` なら、消しゴムで消えて見えないものと、消しゴムの線は、当たりにしない
    fn find_at(&mut self, h: &Here, cam: Cam, at: [f64; 2], near: f64, seen: bool) -> Option<(usize, usize)> {
        let r = near * self.paper.ppp as f64 / cam.z;
        let s = h.s();
        let layers = std::iter::once(h.l).chain((0..s.layers.len()).rev().filter(|l| *l != h.l));
        for l in layers {
            let y = &s.layers[l];
            if y.hidden || (l != h.l && (y.locked || s.is_mask(&y.id))) {
                continue;
            }
            let parts = h.parts(h.a(), l);
            let erase: Vec<bool> = y.cel_at(h.f as f64).map(|i| y.cels[i].items.iter().map(|i| i.erase).collect()).unwrap_or_default();
            // 上の消しゴムが消した所より下は、見えない
            let gone = if seen { (0..parts.len()).rev().find(|k| erase.get(*k) == Some(&true) && pick::touches(self.paper.hand(), &h.p, &parts[*k], at, r, cam.z)).map_or(0, |k| k + 1) } else { 0 };
            // 消しゴムの線は、ほかに何もない所だけで選べる
            for rubber in if seen { &[false][..] } else { &[false, true] } {
                for (k, p) in parts.iter().enumerate().rev().filter(|(k, _)| *k >= gone && erase.get(*k) == Some(rubber)) {
                    if pick::touches(self.paper.hand(), &h.p, p, at, r, cam.z) {
                        return Some((l, k));
                    }
                }
            }
        }
        None
    }

    /// 点 `at` の色: そこにあるものの色。グラデーションや画像、重なって混ざった所は、見えている色
    fn color_at(&mut self, h: &Here, cam: Cam, at: [f64; 2], set: &Settings) -> Option<Rgba> {
        if let Some((l, k)) = self.find_at(h, cam, at, 1.0, true) {
            let y = &h.s().layers[l];
            let it = y.cel_at(h.f as f64).and_then(|i| y.cels[i].items.get(k)).filter(|i| !i.erase);
            match it.map(|i| &i.shape) {
                Some(Shape::Stroke { color, .. }) => return Some(*color),
                Some(Shape::Path { fill: Some(Paint::Color(c)), .. }) => return Some(*c),
                _ => {}
            }
        }
        let s = Scene { width: h.a().width, height: h.a().height, nodes: h.nodes(h.a(), h.f as f64, false), key: 0 };
        let m = [cam.z, 0.0, 0.0, cam.z, 0.5 - at[0] * cam.z, 0.5 - at[1] * cam.z];
        let img = self.paper.hand().draw(&h.p, &s, &m, 1, 1, false, Some(set.paper.0)).ok()?;
        Some(Rgba([img.data[0], img.data[1], img.data[2], 255]))
    }

    /// 塗る
    fn fill_at(&mut self, doc: &mut Doc, h: &Here, cam: Cam, at: [f64; 2], set: &mut Settings) {
        if !self.may_edit(h) {
            return;
        }
        let paint = Paint::Color(set.color);
        // 線の上: 線の色を変える。縁のある図形の中: その塗りの色を変える
        let top = self.find_at(h, cam, at, 0.5, true).filter(|(l, _)| *l == h.l).map(|(_, k)| k);
        if let Some(k) = top {
            let mut now = h.at().now().into_owned();
            let own = match &mut now[k].shape {
                Shape::Stroke { color, .. } => {
                    *color = set.color;
                    true
                }
                Shape::Path { fill: Some(f @ Paint::Color(_)), line: Some(_), .. } => {
                    *f = paint.clone();
                    true
                }
                _ => false,
            };
            if own {
                set.used(set.color);
                self.changed = true;
                return self.commit_now(doc, h, now);
            }
        }
        let mut items = h.items().to_vec();
        let stage = h.stage();
        // 前・次の映像の見本は、線ではないので入れない。今のレイヤーがマスクなら、その線も見る（ふつうは描かれない）
        let mut nodes = h.a().nodes(&h.s().id, h.f as f64);
        if h.s().is_mask(&h.at().layer().id) {
            nodes.extend(h.a().layer_nodes(&h.s().id, h.l, h.f as f64));
        }
        let area = if stage {
            Some([0.0, 0.0, h.a().width as f64, h.a().height as f64])
        } else {
            pick::bounds(self.paper.hand(), &h.p, nodes.clone()).map(|b| [b[0] - 20.0, b[1] - 20.0, b[2] + 20.0, b[3] + 20.0])
        };
        let Some(area) = area else {
            self.say = Some(tr!("塗る所を囲む線がありません").into());
            return;
        };
        let scene = Scene { width: h.a().width, height: h.a().height, nodes, key: 0 };
        let unit = self.unit();
        let t = self.paper.hand();
        let found = fill::find(area, stage, at, set.gap * unit, unit, true, &mut |m, w, hh| t.draw(&h.p, &scene, m, w, hh, false, None).map_err(|e| e.to_string()));
        let mut a = match found {
            Ok(Ok(a)) => a,
            Ok(Err(fill::Miss::Open)) => {
                self.say = Some(tr!("線が閉じていないので、外まで広がります。「すき間を閉じる」を大きくしてみてください").into());
                return;
            }
            Ok(Err(fill::Miss::Outside)) => {
                self.say = Some(tr!("ここは塗れません。線で囲まれた所の中を押してください").into());
                return;
            }
            Err(e) => {
                self.say = Some(e);
                return;
            }
        };
        // もう塗ってある所なら、重ねずに色を変える
        if let Some(k) = top.filter(|k| matches!(items[*k].shape, Shape::Path { fill: Some(Paint::Color(_)), line: None, .. })) {
            let parts = h.parts(h.a(), h.l);
            let own = pick::bounds(self.paper.hand(), &h.p, parts[k].nodes.clone());
            let new = pick::bounds(self.paper.hand(), &h.p, vec![Node::Draw(lemonteavideo_core::animation::Draw { item: lemonteavideo_core::animation::Drawn::Mixed(Arc::new(filled(&a.d, &paint)), 0), m: geom::IDENTITY, opacity: 1.0, moving: false })]);
            let slack = (6.0 / cam.z).max(8.0);
            let alike = own.zip(new).is_some_and(|(o, n)| (0..4).all(|i| (o[i] - n[i]).abs() < slack));
            if alike && a.inside.iter().step_by(4).all(|p| pick::touches(self.paper.hand(), &h.p, &parts[k], *p, 0.5, 2.0)) {
                if let Shape::Path { fill, .. } = &mut items[k].shape {
                    *fill = Some(paint);
                }
                set.used(set.color);
                self.changed = true;
                return self.commit(doc, h, items);
            }
        }
        // 線の下、ほかの塗りの上に。塗る所に掛かる消しゴム（下に入れると、塗りも消える）と、画像・部品・文字など（下に入れると、隠れて
        // 見えない）があれば、その上に。そのときは、線を隠さないように、線のきわまで
        let mut place = items.iter().position(|i| !matches!(i.shape, Shape::Path { line: None, .. })).unwrap_or(items.len());
        let parts = h.parts(h.a(), h.l);
        let over = (place..items.len()).rev().find(|k| {
            let i = &items[*k];
            (i.erase || !matches!(i.shape, Shape::Stroke { .. } | Shape::Path { fill: None, .. })) && a.inside.iter().step_by(3).any(|p| pick::touches(self.paper.hand(), &h.p, &parts[*k], *p, 0.5, 2.0))
        });
        if let Some(k) = over {
            place = k + 1;
            let t = self.paper.hand();
            if let Ok(Ok(b)) = fill::find(area, stage, at, set.gap * unit, unit, false, &mut |m, w, hh| t.draw(&h.p, &scene, m, w, hh, false, None).map_err(|e| e.to_string())) {
                a = b;
            }
        }
        items.insert(place, filled(&a.d, &paint));
        set.used(set.color);
        self.changed = true;
        self.commit(doc, h, items);
        if a.edge {
            self.say = Some(tr!("紙の端まで塗りました。線の中だけを塗りたいときは、元に戻して (Ctrl+Z)、「すき間を閉じる」を大きくしてください").into());
        }
    }

    /// 紙・下に敷く映像・前後の絵・今の絵・選んだものの枠を描く
    #[allow(clippy::too_many_arguments)]
    fn show(&mut self, ui: &mut egui::Ui, resp: &egui::Response, area: Rect, cam: Cam, h: &Here, set: &Settings, under: Option<Under>, rev: u64) {
        let pal = Pal::of(ui);
        let p = ui.painter_at(area);
        let stage = h.stage();
        let corner = |x: f64, y: f64| self.screen(area, cam, [x, y]);
        let sheet = Rect::from_min_max(corner(0.0, 0.0), corner(h.a().width as f64, h.a().height as f64));
        p.rect_filled(area, 0.0, if stage { pal.gray(38) } else { col(set.paper) });
        if stage {
            p.rect_filled(sheet, 0.0, col(set.paper));
        }
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        if let Some(u) = under.filter(|_| stage) {
            let mut mesh = egui::Mesh::with_texture(u.tex);
            let tint = Color32::WHITE.gamma_multiply((set.under_alpha / 100.0).clamp(0.0, 1.0) as f32);
            for (x, y) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                let q = geom::apply(&u.m, [x * u.size[0], y * u.size[1]]);
                mesh.vertices.push(egui::epaint::Vertex { pos: corner(q[0], q[1]), uv: pos2(x as f32, y as f32), color: tint });
            }
            mesh.indices.extend([0, 1, 2, 0, 2, 3]);
            p.with_clip_rect(area.intersect(sheet)).add(egui::Shape::mesh(mesh));
        }
        if let Some(s) = &self.paper.shown {
            // 見え方が変わって、新しい絵がまだのとき: 前の絵を、今の見え方に合わせて置く
            let k = cam.z / s.cam.z;
            let r = if s.cam == cam && s.size == self.paper.size {
                area
            } else {
                let at = |x: f64, y: f64| area.min + vec2(((x - s.cam.x) * k + cam.x) as f32, ((y - s.cam.y) * k + cam.y) as f32) / self.paper.ppp;
                Rect::from_min_max(at(0.0, 0.0), at(s.size[0] as f64, s.size[1] as f64))
            };
            if let Some(t) = s.onion.as_ref().filter(|_| set.onion && !self.playing()) {
                p.image(t.id(), r, uv, Color32::WHITE);
            }
            p.image(s.main.id(), r, uv, Color32::WHITE);
        }
        if stage {
            // 紙の外にはみ出した所は、出来上がりには出ないので暗く
            let dark = pal.pick(Color32::from_black_alpha(150), Color32::from_white_alpha(150));
            for r in [
                Rect::from_min_max(area.min, pos2(area.right(), sheet.top())),
                Rect::from_min_max(pos2(area.left(), sheet.bottom()), area.max),
                Rect::from_min_max(pos2(area.left(), sheet.top()), pos2(sheet.left(), sheet.bottom())),
                Rect::from_min_max(pos2(sheet.right(), sheet.top()), pos2(area.right(), sheet.bottom())),
            ] {
                let r = r.intersect(area);
                if r.is_positive() {
                    p.rect_filled(r, 0.0, dark);
                }
            }
            p.rect_stroke(sheet, 0.0, Stroke::new(1.0, pal.gray(110)), egui::StrokeKind::Outside);
        } else {
            // 部品の原点
            let (o, c) = (corner(0.0, 0.0), Color32::from_rgba_unmultiplied(120, 150, 200, 110));
            p.line_segment([pos2(area.left(), o.y), pos2(area.right(), o.y)], Stroke::new(1.0, c));
            p.line_segment([pos2(o.x, area.top()), pos2(o.x, area.bottom())], Stroke::new(1.0, c));
        }
        self.overlay(ui, &p, resp, area, cam, h, set, rev);
    }

    /// 選んだものの枠・点で描いている点・ブラシの大きさ
    #[allow(clippy::too_many_arguments)]
    fn overlay(&mut self, ui: &egui::Ui, p: &egui::Painter, resp: &egui::Response, area: Rect, cam: Cam, h: &Here, set: &Settings, rev: u64) {
        let accent = Color32::from_rgb(255, 138, 0);
        let hover = ui.input(|i| i.pointer.latest_pos()).filter(|_| resp.contains_pointer() || self.paper.busy());
        // 点で描いている途中の点
        for q in &self.paper.points {
            p.circle(self.screen(area, cam, *q), 3.5, accent, Stroke::new(1.0, Color32::WHITE));
        }
        let frame = match &self.paper.act {
            // 動かしている間は、動かした枠
            Some(Act::Grip { grip, frame, sel, to: Some(_), .. }) => {
                // いくつも選んで回している間は、まっすぐな枠が大きさを変えて見えるので出さない
                let (show, sel) = (*grip != Grip::Rotate || frame.single, sel.clone());
                if show { self.moving_frame(h, &sel) } else { None }
            }
            Some(Act::Marquee { from, to, .. }) => {
                let r = Rect::from_two_pos(self.screen(area, cam, *from), self.screen(area, cam, *to));
                p.rect(r, 0.0, accent.gamma_multiply(0.12), Stroke::new(1.0, accent), egui::StrokeKind::Middle);
                None
            }
            _ if self.tool == Tool::Select && !self.playing() => self.frame(h, rev),
            _ => None,
        };
        if let Some(f) = &frame {
            let c = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(x, y)| self.screen(area, cam, f.at(x, y)));
            let halo = Stroke::new(3.0, Color32::from_white_alpha(170));
            for s in [halo, Stroke::new(1.5, accent)] {
                p.add(egui::Shape::closed_line(c.to_vec(), s));
            }
            let (top, turn) = (self.screen(area, cam, f.at(0.0, -1.0)), self.turn_at(f, area, cam));
            p.line_segment([top, turn], Stroke::new(1.5, accent));
            p.circle(turn, 5.0, Color32::WHITE, Stroke::new(1.5, accent));
            for (x, y) in self.shown_sizes(f, area, cam) {
                p.rect(Rect::from_center_size(self.screen(area, cam, f.at(x as f64, y as f64)), vec2(8.0, 8.0)), 1.0, Color32::WHITE, Stroke::new(1.5, accent), egui::StrokeKind::Middle);
            }
            if f.single {
                let o = self.screen(area, cam, f.pivot);
                p.circle(o, 4.5, Color32::from_white_alpha(200), Stroke::new(1.5, accent));
                p.line_segment([o - vec2(7.0, 0.0), o + vec2(7.0, 0.0)], Stroke::new(1.0, accent));
                p.line_segment([o - vec2(0.0, 7.0), o + vec2(0.0, 7.0)], Stroke::new(1.0, accent));
            }
            if let (Some(pos), true) = (hover, self.paper.ptr.space.is_none()) {
                let g = match &self.paper.act {
                    Some(Act::Grip { grip, .. }) => Some(*grip),
                    _ => self.grip_at(f, area, cam, pos, ui.input(|i| i.modifiers.alt)),
                };
                let icon = match g {
                    Some(Grip::Move) => CursorIcon::Move,
                    Some(Grip::Rotate) => CursorIcon::Alias,
                    Some(Grip::Pivot) => CursorIcon::Crosshair,
                    Some(Grip::Size(x, y)) => {
                        // つまみの向きに合わせる
                        let d = self.screen(area, cam, f.at(x as f64, y as f64)) - self.screen(area, cam, f.at(0.0, 0.0));
                        let a = d.y.atan2(d.x).to_degrees().rem_euclid(180.0);
                        match ((a + 22.5) / 45.0) as i32 % 4 {
                            0 => CursorIcon::ResizeHorizontal,
                            1 => CursorIcon::ResizeNwSe,
                            2 => CursorIcon::ResizeVertical,
                            _ => CursorIcon::ResizeNeSw,
                        }
                    }
                    None => CursorIcon::Default,
                };
                ui.ctx().set_cursor_icon(icon);
            }
        }
        // ブラシ・消しゴム・太さ直しの、効く大きさの輪
        let r = match self.tool {
            Tool::Brush | Tool::Points => set.size * self.unit() / 2.0 * cam.z / self.paper.ppp as f64,
            Tool::Erase => set.erase_size * self.unit() / 2.0 * cam.z / self.paper.ppp as f64,
            Tool::Width => WIDEN,
            _ => 0.0,
        } as f32;
        if let (Some(pos), true) = (hover.filter(|q| area.contains(*q)), r > 2.0 && self.paper.ptr.space.is_none() && !self.playing()) {
            p.circle_stroke(pos, r, Stroke::new(2.5, Color32::from_white_alpha(120)));
            p.circle_stroke(pos, r, Stroke::new(1.0, Color32::from_black_alpha(200)));
        }
    }

    /// 動かしている途中の、選んだもの `sel` の枠
    fn moving_frame(&mut self, h: &Here, sel: &[usize]) -> Option<Frame> {
        let a = &self.paper.work.as_ref()?.a;
        let l = &a.symbols[h.s].layers[h.l];
        let items = l.cels[l.cel_at(h.f as f64)?].items.clone();
        let parts = h.parts(a, h.l);
        Frame::of(self.paper.hand(), &h.p, &items, &parts, sel)
    }
}

/// `items` の `sel` 番目を `new` に置き替えたもの
fn put(items: &[Item], sel: &[usize], new: Vec<Item>) -> Vec<Item> {
    let mut all = items.to_vec();
    for (k, n) in sel.iter().zip(new) {
        all[*k] = n;
    }
    all
}

fn filled(d: &lemonteavideo_core::animation::PathData, paint: &Paint) -> Item {
    Item::new(Shape::Path { d: d.clone(), fill: Some(paint.clone()), line: None, rule: FillRule::EvenOdd })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(p: &[[f64; 3]], size: f64) -> Item {
        Item::new(Shape::Stroke { points: Points::new(p.iter().copied()), size, color: Rgba([0, 0, 0, 255]) })
    }

    #[test]
    fn widening_changes_only_near_the_pointer() {
        let it = line(&[[0.0, 0.0, 1.0], [400.0, 0.0, 1.0]], 10.0);
        let n = widen(&it, &geom::IDENTITY, [200.0, 0.0], 40.0, 1.5).unwrap();
        let Shape::Stroke { points, .. } = &n.shape else { panic!() };
        let w = |x: f32| { let i = points.iter().position(|p| p[0] >= x).unwrap().max(1); let (a, b) = (points[i - 1], points[i]); a[2] + (b[2] - a[2]) * (x - a[0]) / (b[0] - a[0]) };
        assert!((w(200.0) - 1.5).abs() < 0.03 && w(180.0) > 1.15 && w(180.0) < 1.3 && (w(140.0) - 1.0).abs() < 0.02 && (w(300.0) - 1.0).abs() < 0.02, "{points:?}");
        assert!(widen(&it, &geom::IDENTITY, [200.0, 50.0], 40.0, 1.5).is_none());
        // 動かしたものは、動いた先で
        assert!(widen(&it, &[1.0, 0.0, 0.0, 1.0, 0.0, 50.0], [200.0, 50.0], 40.0, 1.5).is_some());
    }

    /// 掛からないものを省いても、同じ絵になる
    #[test]
    fn culling_keeps_the_picture() {
        let mut rnd = 1u32;
        let mut r = |n: f64| { rnd = rnd.wrapping_mul(1664525).wrapping_add(1013904223); (rnd >> 8) as f64 / (1u32 << 24) as f64 * n };
        let items: Vec<Item> = (0..60)
            .map(|i| {
                let (x, y) = (r(1000.0), r(600.0));
                let mut it = if i % 3 == 0 {
                    Item::new(Shape::Path { d: format!("M {x} {y} C {} {} {} {} {} {} Z", x + r(200.0), y - r(100.0), x + r(100.0), y + r(200.0), x - r(80.0), y + r(50.0)).parse().unwrap(), fill: Some(Paint::Color(Rgba([200, 60, 40, 200]))), line: None, rule: FillRule::NonZero })
                } else {
                    line(&(0..6).map(|_| [x + r(160.0), y + r(160.0), 0.3 + r(1.0)]).collect::<Vec<_>>(), 4.0 + r(20.0))
                };
                (it.rotation, it.origin, it.erase) = (r(60.0), [x, y], i % 13 == 5);
                it
            })
            .collect();
        let l = lemonteavideo_core::animation::AnimLayer { cels: vec![Cel::new(0, items)], ..lemonteavideo_core::animation::AnimLayer::new("l", "") };
        let a = Animation { id: "a".into(), name: String::new(), kind: Default::default(), width: 1000, height: 600, frame_rate: Animation::default_rate(), timeline_id: None, root: "s".into(), symbols: vec![lemonteavideo_core::animation::Symbol::new("s", "", 1, vec![l])], extra: Default::default() };
        let (nodes, p) = (a.nodes("s", 0.0), Project::new("", Default::default()));
        let mut t = painter(&Files::default());
        for k in 0..12 {
            let m = [1.5, 0.0, 0.0, 1.5, -(k as f64 * 97.0), -(k as f64 * 53.0)];
            let mut draw = |nodes: Vec<Node>| t.draw(&p, &Scene { width: 1000, height: 600, nodes, key: 0 }, &m, 160, 120, false, None).unwrap().data;
            let few = near(&nodes, &m, 160.0, 120.0);
            let count = |n: &[Node]| n.iter().map(|n| if let Node::Group(g) = n { g.nodes.len() } else { 1 }).sum::<usize>();
            assert!(count(&few) < count(&nodes));
            let (all, few) = (draw(nodes.clone()), draw(few));
            assert!(all.iter().zip(&few).all(|(a, b)| a.abs_diff(*b) <= 1), "{k}");
        }
    }

    #[test]
    fn onion_is_one_colour() {
        let img = RgbaImage { w: 2, h: 1, data: vec![10, 200, 30, 255, 0, 0, 0, 0], deep: false };
        let mut d = vec![0u8; 8];
        tinted(&mut d, &img, [100, 50, 200], 0.5);
        assert_eq!(d, [50, 25, 100, 128, 0, 0, 0, 0]);
        tinted(&mut d, &img, [100, 50, 200], 0.5);
        assert_eq!(d[3], 192);
    }
}

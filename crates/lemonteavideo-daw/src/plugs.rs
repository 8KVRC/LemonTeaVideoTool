//! 外部のプラグイン（CLAP・VST3）の画面: 選ぶ窓（名前と、プラグインの画面の画像で探す）・右の欄（画面を開く・値の一覧）・
//! プラグインの画面で変えた状態を曲に書き戻すこと。実体は `lemonteavideo_plugin::live`、エンジンとのつなぎは `lemonteavideo_sound::plug`

use crate::doc::track_name;
use crate::parts::{alpha, outline, text_in};
use crate::view::Cx;
use eframe::egui::{self, Color32, FontId, Id, Rect, RichText, Sense, Stroke, TextureHandle, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::ffmpeg_exe::write_setting;
use lemonteavideo_plugin::live::{self, Change, Key, Phase, Rack, Saved, Shot, Unit};
use lemonteavideo_plugin::{Format, Kind, ParamInfo, ParamKind, PluginInfo, registry};
use lemonteavideo_song::edit::MASTER;
use lemonteavideo_song::model::{Fx, Insert, Source, Track, TrackKind};
use lemonteavideo_song::{Op, Song};
use lemonteavideo_sound::plug::{self, PluginEffect};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::plugins::Manager;
use lemonteavideo_ui::theme::Pal;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 選んだプラグインの行き先
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    /// トラック（マスターは "master"）のエフェクトに足す
    Fx(String),
    /// トラックの音源にする（None なら、新しいトラックを作る）
    Source(Option<String>),
}

/// ほかの画面から頼むこと
#[derive(Default)]
pub struct Look {
    pub pick: Option<Pick>,
    /// 管理の窓を開く
    pub manage: bool,
    /// 右の欄の、値を探す文字
    find: String,
    /// 最後に書き戻したもの（続けて変えたものは、取り消しの 1 段にまとめる）
    last: Option<(Key, Instant)>,
}

/// 続けて変えたとみなす間隔
const SAME: Duration = Duration::from_millis(2500);

// ---------------------------------------------------------------------------
// 曲とのやり取り
// ---------------------------------------------------------------------------

fn write_back(cx: &mut Cx, list: Vec<Change>) {
    for Change { key: k, saved, told } in list {
        let Some(op) = plug::replace(cx.doc.song(), &k, &saved) else { continue };
        if !told {
            // 知らせずに変わっていたもの（開いていたページなど、画面の見た目が多い）は、取り消しの段にしない
            cx.doc.amend(vec![op]);
            continue;
        }
        if !cx.view.plugs.last.as_ref().is_some_and(|l| l.0 == k && l.1.elapsed() < SAME) {
            cx.doc.end_drag();
        }
        cx.doc.live(&format!("plug-{}-{:?}", k.track, k.insert), vec![op]);
        cx.view.plugs.last = Some((k, Instant::now()));
    }
}

/// 触っている途中のものも、全部曲に入れる（保存・書き出し・曲を替える前）
pub fn settle(cx: &mut Cx) {
    let v = cx.player.bank().rack().map(|r| r.settle(Duration::from_secs(5))).unwrap_or_default();
    write_back(cx, v);
    let v = cx.player.bank().rack().map(|r| r.drain_ara()).unwrap_or_default();
    crate::ara_ui::write_back(cx, v);
}

/// 曲の `k` のプラグイン
fn at<'a>(song: &'a Song, k: &Key) -> Option<&'a PluginEffect> {
    plug::all(song).into_iter().find(|x| x.0 == *k).map(|x| x.1)
}

/// プラグインの画面を開く
pub fn open(cx: &mut Cx, k: &Key) {
    // 足したばかりのものも、用意を始めておく
    cx.tick();
    let song = cx.doc.song().clone();
    let (Some(p), Some(r)) = (at(&song, k), cx.player.bank().rack()) else { return };
    if registry::find(&p.id).is_some_and(|i| !i.has_gui) {
        return;
    }
    let of = if k.track == MASTER { tr!("マスター").to_string() } else { song.track(&k.track).map(|t| track_name(t)).unwrap_or_default() };
    r.open(k, &format!("{} - {of}", registry::name_of(p)));
}

/// 選んだプラグインを、行き先に入れて、画面を開く
fn choose(cx: &mut Cx, i: &PluginInfo, to: &Pick) {
    let new = PluginEffect::new(i.id.clone(), i.name.clone());
    let k = match to {
        Pick::Fx(track) => {
            let song = cx.doc.song().clone();
            let c = if track == MASTER { &*song.master } else { match song.track(track) { Some(t) => &t.channel, None => return } };
            let id = c.inserts.iter().map(|i| i.id).max().unwrap_or(0) + 1;
            let mut v = c.inserts.clone();
            // クリップをまるごと編集するものは、その形で（先頭になる）
            v.push(Insert { id, on: true, ara: crate::ara_ui::wants(&song, track, i), fx: Fx::Plugin(Arc::new(new)) });
            if cx.doc.apply(Op::SetInserts { track: track.clone(), inserts: v }).is_none() {
                return;
            }
            cx.view.fx = Some((track.clone(), id));
            cx.doc.track = Some(track.clone());
            plug::key(track, Some(id))
        }
        Pick::Source(track) => {
            let source = Source::Plugin { plugin: Arc::new(new) };
            let id = match track {
                Some(t) => cx.doc.apply(Op::SetTrack { id: t.clone(), name: None, color: None, source: Some(source), fixed: None, index: None }).map(|_| t.clone()),
                None => {
                    let name = cx.doc.fresh_name(&i.name);
                    cx.doc.add_track(Track { name, kind: TrackKind::Notes, source, ..Default::default() })
                }
            };
            let Some(id) = id else { return };
            plug::key(&id, None)
        }
    };
    open(cx, &k);
}

/// 用意の様子（曲にまだ渡していないものは None）
pub fn phase(cx: &Cx, k: &Key) -> Option<Phase> {
    cx.player.bank().rack()?.phase(k)
}

// ---------------------------------------------------------------------------
// 右の欄
// ---------------------------------------------------------------------------

/// 段のある値の、段の番号（と、段の数）
fn step_of(p: &ParamInfo, v: f64) -> (usize, usize) {
    let n = p.choices.len().max(2);
    let i = if p.normalized { v * (n - 1) as f64 } else { v - p.min };
    (i.round().clamp(0.0, (n - 1) as f64) as usize, n)
}

fn of_step(p: &ParamInfo, i: usize, n: usize) -> f64 {
    if p.normalized { i as f64 / (n - 1) as f64 } else { p.min + i as f64 }
}

/// プラグイン 1 つの欄: 用意の様子・画面を開くボタン・遅れ・値の一覧
pub fn panel(ui: &mut egui::Ui, cx: &mut Cx, k: &Key, p: &PluginEffect) {
    let pal = Pal::of(ui);
    let info = registry::find(&p.id);
    if let Some(i) = &info {
        let by = if i.vendor.is_empty() { i.format.label().to_string() } else { format!("{} · {}", i.vendor, i.format.label()) };
        ui.label(RichText::new(by).small().weak());
    }
    let song = cx.doc.song().clone();
    crate::ara_ui::switch(ui, cx, &song, k, p);
    let unit = match phase(cx, k) {
        Some(Phase::Ready(u)) => u,
        Some(Phase::Failed(e)) => {
            ui.add(egui::Label::new(RichText::new(e).color(pal.err())).wrap());
            ui.add(egui::Label::new(RichText::new(tr!("この曲の設定は、残してあります。プラグインを使えるようにすると、元の音に戻ります")).small().weak()).wrap());
            if ui.button(tr!("プラグインの管理...")).clicked() {
                cx.view.plugs.manage = true;
            }
            return;
        }
        _ => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(tr!("プラグインを用意しています...")).weak());
            });
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        }
    };
    ui.horizontal_wrapped(|ui| {
        let gui = unit.info().has_gui;
        let shown = unit.is_open();
        let text = if shown { tr!("画面を閉じる") } else { tr!("プラグインの画面を開く") };
        if ui.add_enabled(gui, egui::Button::new(text)).on_disabled_hover_text(tr!("このプラグインには画面がありません。下の値で調整します")).clicked() {
            if shown {
                if let Some(r) = cx.player.bank().rack() {
                    r.close(k);
                }
            } else {
                open(cx, k);
            }
        }
        if (p.state.is_some() || !p.params.is_empty()) && ui.button(tr!("はじめの状態に戻す")).clicked()
            && let Some(op) = plug::replace(cx.doc.song(), k, &Saved::default())
        {
            cx.doc.apply(op);
        }
    });
    if unit.latency() > 0 {
        let rate = cx.player.bank().rate() as f64;
        ui.label(RichText::new(tf!("遅れ: {} サンプル ({:.1} ms)", unit.latency(), unit.latency() as f64 / rate * 1000.0)).small().weak()).on_hover_text(tr!("ほかのトラックとは、自動でそろえています"));
    }
    ui.add_space(6.0);
    values(ui, cx, k, p, &unit);
}

/// 値の一覧（画面のないプラグインや、オートメーションのために）
fn values(ui: &mut egui::Ui, cx: &mut Cx, k: &Key, p: &PluginEffect, unit: &Unit) {
    let all: Vec<&ParamInfo> = unit.info().params.iter().filter(|x| !x.hidden && !x.kind.is_text()).collect();
    if all.is_empty() {
        return;
    }
    let song = cx.doc.song().clone();
    let track = song.track(&k.track);
    egui::CollapsingHeader::new(tf!("値 ({} 個)", all.len())).id_salt(("plug-values", k)).default_open(!unit.info().has_gui || all.len() <= 24).show(ui, |ui| {
        if all.len() > 12 {
            ui.add(egui::TextEdit::singleline(&mut cx.view.plugs.find).hint_text(tr!("名前で探す")).desired_width(200.0));
        }
        let find = cx.view.plugs.find.to_lowercase();
        let list: Vec<&ParamInfo> = all.iter().copied().filter(|x| all.len() <= 12 || find.is_empty() || x.name.to_lowercase().contains(&find) || x.group.to_lowercase().contains(&find)).collect();
        let mut change = None;
        let row = ui.spacing().interact_size.y + 4.0;
        let high = (row * list.len() as f32).min(420.0);
        let wide = ui.available_width();
        egui::ScrollArea::vertical().id_salt(("plug-list", k)).max_height(high).auto_shrink([false, true]).show_rows(ui, row, list.len(), |ui, r| {
            for x in &list[r] {
                let Ok(id) = x.key.parse::<u32>() else { continue };
                let lane = match k.insert {
                    Some(i) => format!("fx:{i}:{id}"),
                    None => format!("source:{id}"),
                };
                let moving = track.is_some_and(|t| t.lanes.iter().any(|l| l.on && l.param == lane && !l.points.is_empty()));
                let now = unit.value(id).unwrap_or(x.default);
                ui.horizontal(|ui| {
                    ui.set_height(row - 4.0);
                    let (name, _) = ui.allocate_exact_size(vec2((wide * 0.36).clamp(80.0, 170.0), row - 4.0), Sense::hover());
                    text_in(ui.painter(), name, &x.name, 11.5, ui.visuals().text_color());
                    ui.interact(name, Id::unique(("plug-name", k, id)), Sense::hover()).on_hover_text(if x.group.is_empty() { x.name.clone() } else { format!("{} / {}", x.group, x.name) });
                    ui.add_enabled_ui(!moving, |ui| {
                        let w = (wide * 0.3).clamp(70.0, 150.0);
                        match x.kind {
                            ParamKind::Bool => {
                                let mut on = now >= (x.min + x.max) / 2.0;
                                if ui.checkbox(&mut on, "").changed() {
                                    change = Some((id, if on { x.max } else { x.min }));
                                }
                            }
                            ParamKind::Choice if !x.choices.is_empty() => {
                                let (i, n) = step_of(x, now);
                                egui::ComboBox::from_id_salt(("plug-choice", k, id)).width(w).selected_text(&x.choices[i.min(x.choices.len() - 1)]).truncate().show_ui(ui, |ui| {
                                    for (j, c) in x.choices.iter().enumerate() {
                                        if ui.selectable_label(i == j, c).clicked() {
                                            change = Some((id, of_step(x, j, n)));
                                        }
                                    }
                                });
                            }
                            _ => {
                                let mut v = now;
                                ui.spacing_mut().slider_width = w;
                                let mut s = egui::Slider::new(&mut v, x.min..=x.max).show_value(false);
                                if x.kind == ParamKind::Int {
                                    s = s.step_by(1.0);
                                }
                                if ui.add(s).changed() {
                                    change = Some((id, v));
                                }
                            }
                        }
                    })
                    .response
                    .on_disabled_hover_text(tr!("オートメーションで動いています"));
                    if !matches!(x.kind, ParamKind::Bool | ParamKind::Choice) {
                        ui.label(RichText::new(unit.text(id, now).unwrap_or_else(|| short(now))).small());
                    }
                });
            }
        });
        if let Some((id, v)) = change {
            let mut s = Saved { state: p.state.clone(), params: p.params.clone() };
            s.params.insert(id.to_string(), v);
            if let Some(op) = plug::replace(&song, k, &s) {
                cx.doc.live(&format!("plug-value-{}-{:?}-{id}", k.track, k.insert), vec![op]);
            }
        }
    });
}

/// 値の短い文字（プラグインの付ける文字が届くまで）
pub fn short(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e6 { format!("{v:.0}") } else { format!("{v:.3}") }
}

// ---------------------------------------------------------------------------
// プラグインの画面の画像
// ---------------------------------------------------------------------------

fn shots_dir() -> Option<PathBuf> {
    Some(lemonteavideo_core::dirs::local()?.join("lemonteavideo").join("plugin_shots"))
}

fn shot_file(id: &str) -> Option<PathBuf> {
    let h = id.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    Some(shots_dir()?.join(format!("{h:016x}.png")))
}

/// 撮った画像を、小さくして保存する
pub fn save_shot(s: &Shot, to: &Path) -> std::io::Result<()> {
    let by = (480.0 / s.width as f64).min(360.0 / s.height as f64).min(1.0);
    let (w, h) = (((s.width as f64 * by) as usize).max(1), ((s.height as f64 * by) as usize).max(1));
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let (a, b) = (y * s.height as usize / h, ((y + 1) * s.height as usize / h).max(y * s.height as usize / h + 1));
        for x in 0..w {
            let (c, d) = (x * s.width as usize / w, ((x + 1) * s.width as usize / w).max(x * s.width as usize / w + 1));
            let mut sum = [0u32; 3];
            for py in a..b {
                for px in c..d {
                    let i = (py * s.width as usize + px) * 4;
                    (0..3).for_each(|k| sum[k] += s.rgba[i + k] as u32);
                }
            }
            let n = ((b - a) * (d - c)) as u32;
            out.extend(sum.map(|v| ((v + n / 2) / n) as u8));
            out.push(255);
        }
    }
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
    {
        let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(&tmp)?), w as u32, h as u32);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().and_then(|mut w| w.write_image_data(&out)).map_err(std::io::Error::other)?;
    }
    std::fs::rename(&tmp, to)
}

fn read_shot(p: &Path) -> Option<egui::ColorImage> {
    let mut r = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).ok()?)).read_info().ok()?;
    let mut b = vec![0; r.output_buffer_size()?];
    let i = r.next_frame(&mut b).ok()?;
    (i.color_type == png::ColorType::Rgba && i.bit_depth == png::BitDepth::Eight).then(|| lemonteavideo_ui::rgba_image(i.width as usize, i.height as usize, &b[..i.buffer_size()]))
}

/// 一色ではない（描き終わっている）か
fn drawn(s: &Shot) -> bool {
    s.rgba.as_chunks::<4>().0.iter().any(|c| c[..3] != s.rgba[..3])
}

/// 別のプロセスの中身（`--plugin-shot <ID> <出力.png>`）: 見えない窓に画面を開いて、撮る。落ちるプラグインがあっても、本体は続く
pub fn shoot(id: &str, out: &Path) -> i32 {
    // 確かめ用: 調べた一覧になくても、このファイルのものは使う
    if let Some(f) = std::env::var_os("LTV_TEST_PLUGIN_FILE") {
        let _ = registry::register_file(Path::new(&f));
    }
    let rack = Rack::new(48000, 512, false, false, || {});
    rack.set_quiet(true);
    let (k, e) = (plug::key("shot", None), PluginEffect::new(id, "shot"));
    rack.want(&[(k.clone(), &e)]);
    rack.wait(&AtomicBool::new(false));
    let Some(Phase::Ready(u)) = rack.phase(&k) else { return 1 };
    rack.open(&k, "shot");
    let t = Instant::now();
    let mut last = None;
    // 開いてすぐは、まだ描いていないか、立ち上がりの絵のことがある
    while t.elapsed() < Duration::from_secs(12) {
        std::thread::sleep(Duration::from_millis(400));
        if !u.is_open() {
            continue;
        }
        if let Some(s) = u.shot().filter(drawn) {
            let same = last.as_ref().is_some_and(|l: &Shot| l.rgba == s.rgba);
            last = Some(s);
            if same || t.elapsed() > Duration::from_secs(5) {
                break;
            }
        }
    }
    let ok = last.is_some_and(|s| save_shot(&s, out).is_ok());
    drop(u);
    live::quit(!ok as i32, Duration::from_secs(3));
    !ok as i32
}

/// まとめて撮っているところ
struct Batch {
    done: Arc<AtomicUsize>,
    total: usize,
    stop: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
    now: Arc<Mutex<String>>,
}

impl Batch {
    fn start(list: Vec<PluginInfo>, ctx: &egui::Context) -> Batch {
        let b = Batch { done: Default::default(), total: list.len(), stop: Default::default(), over: Default::default(), now: Default::default() };
        let (done, stop, over, now, ctx) = (b.done.clone(), b.stop.clone(), b.over.clone(), b.now.clone(), ctx.clone());
        std::thread::spawn(move || {
            lemonteavideo_media::cpu::place_thread_once(lemonteavideo_media::cpu::Work::Background);
            for i in list {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                *now.lock().unwrap() = i.name.clone();
                if let (Ok(exe), Some(to)) = (std::env::current_exe(), shot_file(&i.id)) {
                    let mut c = std::process::Command::new(exe);
                    c.arg("--plugin-shot").arg(&i.id).arg(&to).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                    if let Ok(mut c) = c.spawn() {
                        let t = Instant::now();
                        while matches!(c.try_wait(), Ok(None)) {
                            // 自分で起動したものだけを止める
                            if t.elapsed() > Duration::from_secs(60) || stop.load(Ordering::Relaxed) {
                                let _ = c.kill();
                                let _ = c.wait();
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
                done.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
            }
            over.store(true, Ordering::Release);
            ctx.request_repaint();
        });
        b
    }
}

// ---------------------------------------------------------------------------
// 選ぶ窓
// ---------------------------------------------------------------------------

pub struct Plugs {
    pub manager: Manager,
    query: String,
    format: Option<Format>,
    vendor: Option<String>,
    /// クリップをまるごと編集できるもの（ARA2）だけを並べる
    ara: bool,
    /// 画像を並べる（オフなら、名前の一覧）
    tiles: bool,
    stars: BTreeSet<String>,
    images: HashMap<String, Option<TextureHandle>>,
    batch: Option<Batch>,
    /// 開いた窓を撮ったもの・撮っているもの
    taken: Arc<Mutex<HashSet<String>>>,
    fresh: Arc<AtomicBool>,
    was: Option<Pick>,
    /// 選べるものの一覧（一覧の版・種類ごとに作り直す。値の説明は要らないので外してある）
    list: Option<((u64, Kind, bool), Arc<Vec<PluginInfo>>)>,
    /// 前に、読み込んでいる途中で落ちたプラグイン（使わないようにするかを聞く）
    fell: Option<PluginInfo>,
    /// 最後に見た、一覧の版
    seen: u64,
    /// 自己テスト: 探さない・設定を書かない
    test: bool,
}

const STARS: &str = "daw_plugin_stars";
const TILES: &str = "daw_plugin_tiles";
const TILE: egui::Vec2 = vec2(196.0, 176.0);

impl Plugs {
    pub fn new(test: bool) -> Plugs {
        // 前に、読み込みの途中で落ちていないか
        let fell = if test { None } else { shots_dir().and_then(|d| live::guard(&d.with_file_name("plugin_loading.txt"))).and_then(|id| registry::find(&id)) };
        if let Some(p) = &fell {
            // 答えるまでは読み込まない（保存はしない）
            let mut c = registry::catalog().config;
            c.disabled.insert(p.id.clone());
            registry::set_config_unsaved(c);
        }
        let stars = crate::setting(STARS, |v| Some(v.as_array()?.iter().filter_map(|s| s.as_str().map(String::from)).collect())).unwrap_or_default();
        Plugs {
            manager: Manager::new(lemonteavideo_render::init_threads, test),
            query: String::new(),
            format: None,
            vendor: None,
            ara: false,
            tiles: crate::setting(TILES, |v| v.as_bool()).unwrap_or(true),
            stars,
            images: HashMap::new(),
            batch: None,
            taken: Default::default(),
            fresh: Default::default(),
            was: None,
            list: None,
            fell,
            seen: 0,
            test,
        }
    }

    /// 自己テスト: クリップをまるごと編集できるものだけを並べる
    pub fn only_ara(&mut self) {
        self.ara = true;
    }

    /// 書き戻しと、知らせ（毎フレーム）
    pub fn poll(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        // 曲にプラグインがあれば、変わったファイルを 1 度だけ調べる（新しいものは、信頼するかを聞く）
        if !self.test && cx.player.bank().rack().is_some() {
            if lemonteavideo_core::edition::PLUGINS {
                self.manager.start_once();
            }
        }
        // 一覧が変わったら（信頼した・使わないようにした）、曲のプラグインを見直す
        let now = registry::generation();
        if self.seen != now {
            self.seen = now;
            cx.resend();
        }
        let Some(r) = cx.player.bank().rack() else { return };
        for e in r.errors() {
            cx.complain(e);
        }
        // ほかのものを動かしている途中では、曲を変えない
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        let Some(r) = cx.player.bank().rack() else { return };
        let (v, a) = (r.drain(), r.drain_ara());
        write_back(cx, v);
        crate::ara_ui::write_back(cx, a);
        self.shoot_opened(cx);
    }

    /// 開いた画面を、まだ画像がなければ撮っておく
    fn shoot_opened(&mut self, cx: &Cx) {
        let Some(r) = cx.player.bank().rack() else { return };
        for u in r.units().into_iter().filter(Unit::is_open) {
            let id = u.info().id.clone();
            if !self.taken.lock().unwrap().insert(id.clone()) {
                continue;
            }
            let Some(to) = shot_file(&id).filter(|p| !p.exists()) else { continue };
            let fresh = self.fresh.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(2500));
                if let Some(s) = u.shot().filter(drawn)
                    && save_shot(&s, &to).is_ok()
                {
                    fresh.store(true, Ordering::Release);
                }
            });
        }
    }

    /// 前に、読み込みの途中で落ちたプラグインを、使わないようにするかを聞く
    fn ask_fallen(&mut self, ctx: &egui::Context) {
        let Some(p) = &self.fell else { return };
        let mut done = None;
        let r = egui::Modal::new(Id::unique("plugin-fell")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading(tr!("プラグインの読み込み中に終了しました"));
            ui.label(tf!("前に「{}」({}) を読み込んでいるときに、アプリが終了しました。このプラグインを使わないようにしますか?", p.name, p.format.label()));
            ui.label(RichText::new(tr!("使わないようにしても、曲の設定は残ります。「プラグインの管理」で、また使えるようにできます")).small().weak());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(lemonteavideo_ui::theme::primary_button(ui, tr!("使わない"))).clicked() {
                    done = Some(true);
                }
                if ui.button(tr!("もう一度使う")).clicked() {
                    done = Some(false);
                }
            });
        });
        if done.is_none() && r.should_close() {
            done = Some(false);
        }
        if let Some(off) = done {
            let mut c = registry::catalog().config;
            if off {
                registry::set_config(c);
            } else {
                c.disabled.remove(&p.id);
                registry::set_config_unsaved(c);
            }
            self.fell = None;
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        self.ask_fallen(ctx);
        if std::mem::take(&mut cx.view.plugs.manage) {
            self.manager.open = true;
        }
        if !self.test && (self.manager.open || cx.view.plugs.pick.is_some()) {
            if lemonteavideo_core::edition::PLUGINS {
                self.manager.start_once();
            }
        }
        self.manager.window(ctx);
        if let Some(e) = self.manager.save_error() {
            cx.complain(e);
        }
        if self.fresh.swap(false, Ordering::AcqRel) || self.batch.as_ref().is_some_and(|b| b.over.load(Ordering::Acquire)) {
            self.images.retain(|_, t| t.is_some());
            self.batch = self.batch.take().filter(|b| !b.over.load(Ordering::Acquire));
        }
        let Some(pick) = cx.view.plugs.pick.clone() else {
            self.was = None;
            return;
        };
        let first = self.was.as_ref() != Some(&pick);
        if first {
            self.was = Some(pick.clone());
            self.query.clear();
        }
        let kind = if matches!(pick, Pick::Fx(_)) { Kind::AudioEffect } else { Kind::Instrument };
        // ARA2 専用のものは、クリップをまるごと編集できる所でだけ並べる
        let whole = matches!(&pick, Pick::Fx(t) if crate::ara_ui::free(cx.doc.song(), t));
        let mut open = true;
        let mut chosen = None;
        let title = if kind == Kind::AudioEffect { tr!("エフェクトのプラグインを選ぶ") } else { tr!("音源のプラグインを選ぶ") };
        egui::Window::new(title).id(Id::unique("plugin-pick")).open(&mut open).collapsible(false).default_size([860.0, 620.0]).min_size([420.0, 300.0]).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            chosen = self.contents(ui, cx, (kind, whole), first);
        });
        if let Some(i) = chosen {
            choose(cx, &i, &pick);
            open = false;
        }
        if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cx.view.plugs.pick = None;
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, cx: &mut Cx, (kind, whole): (Kind, bool), first: bool) -> Option<PluginInfo> {
        let key = (registry::generation(), kind, whole);
        if self.list.as_ref().is_none_or(|l| l.0 != key) {
            let c = registry::catalog();
            let mut v = if kind == Kind::AudioEffect { c.effects(whole) } else { c.usable(kind) };
            v.iter_mut().for_each(|p| p.params = Vec::new());
            self.list = Some((key, Arc::new(v)));
        }
        let all = self.list.as_ref().map(|l| l.1.clone()).unwrap_or_default();
        let mut vendors: Vec<&str> = all.iter().map(|p| p.vendor.as_str()).filter(|v| !v.is_empty()).collect();
        vendors.sort_by_key(|v| v.to_lowercase());
        vendors.dedup();
        let mut enter = false;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(tr!("名前・作者・分類で探す")).desired_width(220.0));
            if first {
                r.request_focus();
            }
            enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            egui::ComboBox::from_id_salt("plug-vendor").width(150.0).selected_text(self.vendor.as_deref().unwrap_or(tr!("すべての作者"))).truncate().show_ui(ui, |ui| {
                ui.selectable_value(&mut self.vendor, None, tr!("すべての作者"));
                for v in vendors {
                    ui.selectable_value(&mut self.vendor, Some(v.to_string()), v);
                }
            });
            egui::ComboBox::from_id_salt("plug-format").width(70.0).selected_text(self.format.map_or(tr!("すべて"), Format::label)).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.format, None, tr!("すべて"));
                for f in [Format::Vst3, Format::Clap] {
                    ui.selectable_value(&mut self.format, Some(f), f.label());
                }
            });
            if all.iter().any(|p| p.ara) {
                ui.toggle_value(&mut self.ara, "ARA2").on_hover_text(tr!("クリップの音声をまるごと読んで、クリップごとに編集できるプラグインだけを並べます (音声のトラックに付けて使います)"));
            }
            let before = self.tiles;
            ui.selectable_value(&mut self.tiles, true, tr!("画像"));
            ui.selectable_value(&mut self.tiles, false, tr!("一覧"));
            if self.tiles != before && !self.test {
                write_setting(TILES, self.tiles.into());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr!("プラグインの管理...")).on_hover_text(tr!("探すフォルダ・信頼するファイル・使わないプラグインを決めます")).clicked() {
                    cx.view.plugs.manage = true;
                }
            });
        });
        let q: Vec<String> = self.query.to_lowercase().split_whitespace().map(String::from).collect();
        let hit = |p: &PluginInfo| {
            let text = format!("{} {} {}", p.name, p.vendor, p.details.first().map_or("", |d| d.1.as_str())).to_lowercase();
            q.iter().all(|w| text.contains(w))
        };
        // 押し直せない一覧（音源など）では、前の絞り込みを効かせない
        let ara = self.ara && all.iter().any(|p| p.ara);
        let mut list: Vec<PluginInfo> = all.iter().filter(|p| hit(p) && (p.ara || !ara) && self.format.is_none_or(|f| p.format == f) && self.vendor.as_ref().is_none_or(|v| p.vendor == *v)).cloned().collect();
        list.sort_by_key(|p| !self.stars.contains(&p.id));
        self.shoot_row(ui, &all);
        ui.separator();
        if all.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                if self.manager.scanning() {
                    ui.spinner();
                    ui.label(tr!("プラグインを調べています..."));
                } else {
                    ui.label(tr!("使えるプラグインがありません"));
                    ui.label(RichText::new(tr!("VST3 か CLAP のプラグインを入れて、「プラグインの管理」で探してください")).weak());
                }
            });
            return None;
        }
        // Enter で、最初のもの
        let mut chosen = if enter { list.first().cloned() } else { None };
        let mut star = None;
        if list.is_empty() {
            ui.label(RichText::new(tr!("当てはまるものがありません")).weak());
        } else if self.tiles {
            let n = ((ui.available_width() + 8.0) / (TILE.x + 8.0)).floor().max(1.0) as usize;
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            egui::ScrollArea::vertical().id_salt("plug-tiles").auto_shrink([false, false]).show_rows(ui, TILE.y, list.len().div_ceil(n), |ui, rows| {
                for r in rows {
                    ui.horizontal(|ui| {
                        for p in list.iter().skip(r * n).take(n) {
                            match self.tile(ui, p) {
                                Some(true) => chosen = Some(p.clone()),
                                Some(false) => star = Some(p.id.clone()),
                                None => {}
                            }
                        }
                    });
                }
            });
        } else {
            egui::ScrollArea::vertical().id_salt("plug-names").auto_shrink([false, false]).show_rows(ui, 22.0, list.len(), |ui, rows| {
                for p in &list[rows] {
                    ui.horizontal(|ui| {
                        if star_button(ui, self.stars.contains(&p.id)) {
                            star = Some(p.id.clone());
                        }
                        if ui.selectable_label(false, &p.name).clicked() {
                            chosen = Some(p.clone());
                        }
                        ui.label(RichText::new(maker(p)).small().weak());
                    });
                }
            });
        }
        if let Some(id) = star {
            if !self.stars.remove(&id) {
                self.stars.insert(id);
            }
            if !self.test {
                write_setting(STARS, self.stars.iter().cloned().collect::<Vec<_>>().into());
            }
        }
        chosen
    }

    /// 画像をまとめて撮る行
    fn shoot_row(&mut self, ui: &mut egui::Ui, all: &[PluginInfo]) {
        if !self.tiles || all.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            if let Some(b) = &self.batch {
                let n = b.done.load(Ordering::Relaxed);
                ui.add(egui::ProgressBar::new(n as f32 / b.total.max(1) as f32).desired_width(180.0).text(format!("{n}/{}", b.total)));
                if ui.button(tr!("中止")).clicked() {
                    b.stop.store(true, Ordering::Relaxed);
                }
                ui.label(RichText::new(b.now.lock().unwrap().clone()).small().weak());
                ui.ctx().request_repaint_after(Duration::from_millis(300));
                return;
            }
            // 画像のないものだけ（ファイルを見るのは、窓を開いたときと、撮ったあとだけでよい）
            let left: Vec<PluginInfo> = all.iter().filter(|p| p.has_gui && !p.ara_only() && !matches!(self.images.get(&p.id), Some(Some(_)))).filter(|p| shot_file(&p.id).is_some_and(|f| !f.exists())).cloned().collect();
            if left.is_empty() {
                return;
            }
            if ui.button(tf!("画面の画像をまとめて撮る ({} 個)", left.len())).on_hover_text(tr!("プラグインを 1 つずつ、見えない所で開いて撮ります。1 つに数秒かかります。開いて使ったプラグインは、自動で撮ります")).clicked() {
                self.batch = Some(Batch::start(left, ui.ctx()));
            }
        });
    }

    /// 1 枚。選んだら Some(true)、星を押したら Some(false)
    fn tile(&mut self, ui: &mut egui::Ui, p: &PluginInfo) -> Option<bool> {
        let pal = Pal::of(ui);
        let (r, resp) = ui.allocate_exact_size(TILE, Sense::click());
        if !ui.is_rect_visible(r) {
            return None;
        }
        let over = resp.hovered();
        let paint = ui.painter_at(r);
        paint.rect_filled(r, 5.0, pal.gray(if over { 62 } else { 46 }));
        let image = Rect::from_min_max(r.min + vec2(4.0, 4.0), pos2(r.right() - 4.0, r.bottom() - 42.0));
        paint.rect_filled(image, 3.0, pal.gray(24));
        let ctx = ui.ctx().clone();
        let tex = self.images.entry(p.id.clone()).or_insert_with(|| {
            let f = shot_file(&p.id)?;
            Some(ctx.load_texture(format!("plug-{}", p.id), read_shot(&f)?, egui::TextureOptions::LINEAR))
        });
        match tex {
            Some(t) => {
                let s = t.resolution_vec2();
                let k = (image.width() / s.x).min(image.height() / s.y);
                let to = Rect::from_center_size(image.center(), s * k);
                paint.image(t.id(), to, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                let head: String = p.name.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect();
                paint.text(image.center(), egui::Align2::CENTER_CENTER, head, FontId::proportional(30.0), pal.gray(110));
            }
        }
        text_in(&paint, Rect::from_min_max(pos2(r.left() + 6.0, r.bottom() - 40.0), pos2(r.right() - 26.0, r.bottom() - 21.0)), &p.name, 13.0, pal.text());
        text_in(&paint, Rect::from_min_max(pos2(r.left() + 6.0, r.bottom() - 21.0), pos2(r.right() - 26.0, r.bottom() - 4.0)), &maker(p), 10.5, pal.text_weak());
        if over {
            outline(&paint, r.shrink(1.0), 5.0, 1.5, ui.visuals().selection.stroke.color);
        }
        let on = self.stars.contains(&p.id);
        let star = Rect::from_center_size(pos2(r.right() - 14.0, r.bottom() - 30.0), vec2(22.0, 22.0));
        let s = ui.interact(star, Id::unique(("plug-star", &p.id)), Sense::click()).on_hover_text(tr!("お気に入り: はじめに並べます"));
        icons::paint_at(&paint, star.center(), 15.0, if on { Icon::Star } else { Icon::StarOutline }, if on { Color32::from_rgb(250, 200, 80) } else { pal.gray(if s.hovered() { 200 } else { 120 }) });
        if s.clicked() {
            return Some(false);
        }
        resp.on_hover_text(&p.name).clicked().then_some(true)
    }
}

/// 作者と形式
fn maker(p: &PluginInfo) -> String {
    format!("{} · {}{}", p.vendor, p.format.label(), if p.ara { " · ARA2" } else { "" })
}

fn star_button(ui: &mut egui::Ui, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    let pal = Pal::of(ui);
    icons::paint_at(ui.painter(), r.center(), 14.0, if on { Icon::Star } else { Icon::StarOutline }, if on { Color32::from_rgb(250, 200, 80) } else { pal.gray(if resp.hovered() { 200 } else { 120 }) });
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_pictures_survive_the_trip() {
        let p = |normalized: bool, min: f64, max: f64| ParamInfo { kind: ParamKind::Choice, choices: vec!["a".into(), "b".into(), "c".into()], normalized, min, max, ..ParamInfo::float("1", "x", min, max, min) };
        for x in [p(true, 0.0, 1.0), p(false, 2.0, 4.0)] {
            for i in 0..3 {
                assert_eq!(step_of(&x, of_step(&x, i, 3)), (i, 3));
            }
        }
        // 大きな画像は縮めて、小さな画像はそのまま
        let dir = std::env::temp_dir().join(format!("ltv-plug-shot-{}", std::process::id()));
        for (w, h, to) in [(960u32, 480u32, [480usize, 240usize]), (100, 50, [100, 50])] {
            let s = Shot { width: w, height: h, rgba: (0..w * h).flat_map(|i| if i % w < w / 2 { [200, 10, 20, 255] } else { [0, 0, 250, 255] }).collect() };
            assert!(drawn(&s) && !drawn(&Shot { width: 1, height: 2, rgba: vec![9; 8] }));
            let f = dir.join(format!("{w}.png"));
            save_shot(&s, &f).unwrap();
            let i = read_shot(&f).unwrap();
            assert_eq!(i.resolution(), to);
            assert!(i.pixels()[0] == Color32::from_rgb(200, 10, 20) && i.pixels()[to[0] - 1] == Color32::from_rgb(0, 0, 250));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// 列の欄の、用意の様子の印（用意中・使えない）
pub fn mark(ui: &egui::Ui, cx: &Cx, k: &Key, r: Rect) {
    let pal = Pal::of(ui);
    let c = match phase(cx, k) {
        Some(Phase::Loading) => pal.warn(),
        Some(Phase::Failed(_)) => pal.err(),
        Some(Phase::Ready(u)) if u.is_open() => pal.fg(Color32::from_rgb(120, 190, 255)),
        _ => return,
    };
    ui.painter().rect_stroke(r, 2.0, Stroke::new(1.0, alpha(c, 220)), egui::StrokeKind::Inside);
}

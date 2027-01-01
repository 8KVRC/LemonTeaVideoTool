//! アニメーション（ベクター。`lemonteavideo_core::animation`）の画面: 一覧とタイムラインに出す小さな絵・インスペクター・SVG の取り込み。

use crate::state::Doc;
use eframe::egui::{self, Color32, Rect, RichText, pos2};
use lemonteavideo_core::animation::{Animation, AnimationKind, ClipPlay, MAX_SIZE, Play, Scene, Shape, file, samples};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::{Clip, ClipSource, Project, Rational};
use lemonteavideo_render::vector::Painter;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

/// 小さな絵の高さ（画素。タイムラインの行の高さより大きめ）
const PIC_H: u32 = 90;
/// 覚えておく数
const MAX: usize = 600;

struct Job {
    key: u128,
    project: Arc<Project>,
    scene: Scene,
    w: u32,
    h: u32,
    /// 絵のある所が、ちょうど入るように描く（部品。原点が真ん中にあり、広さが決まっていない）
    fit: bool,
}

/// アニメーションの小さな絵。裏のスレッドで描く
#[derive(Default)]
pub struct Pictures {
    worker: Option<(Sender<Job>, Receiver<(u128, egui::ColorImage)>)>,
    /// 絵の印 → テクスチャ（描いている間は None）と、最後に使ったフレーム
    mem: HashMap<u128, (Option<egui::TextureHandle>, u64)>,
    /// (アニメーション, フレームの 1000 分の 1) → 絵の印。プロジェクトが変わったら作り直す
    keys: HashMap<(String, i64), u128>,
    from: usize,
    now: u64,
}

impl Pictures {
    /// アニメーション `a` のフレーム `f` の絵。まだなら裏で描き始めて None
    pub fn get(&mut self, ctx: &egui::Context, p: &Arc<Project>, a: &Animation, f: f64) -> Option<egui::TextureHandle> {
        self.take(ctx);
        let at = Arc::as_ptr(p) as usize;
        if self.from != at || self.keys.len() > 20_000 {
            self.keys.clear();
            self.from = at;
        }
        let f = (f * 1000.0).round() / 1000.0;
        let w = ((PIC_H as u64 * a.width as u64 / a.height.max(1) as u64) as u32).clamp(1, PIC_H * 8);
        self.find(ctx, p, a, (a.id.clone(), (f * 1000.0) as i64), w, false, || stand(a, a.scene(f)))
    }

    /// アニメーション `a` の部品 `id` の、始めの絵（44 x 32 の割合の枠に収める）
    pub fn symbol(&mut self, ctx: &egui::Context, p: &Arc<Project>, a: &Animation, id: &str) -> Option<egui::TextureHandle> {
        self.take(ctx);
        let at = Arc::as_ptr(p) as usize;
        if self.from != at {
            self.keys.clear();
            self.from = at;
        }
        self.find(ctx, p, a, (format!("{}/{id}", a.id), 0), PIC_H * 11 / 8, true, || stand(a, a.scene_of(id, 0.0)))
    }

    #[allow(clippy::too_many_arguments)]
    fn find(&mut self, ctx: &egui::Context, p: &Arc<Project>, a: &Animation, slot: (String, i64), w: u32, fit: bool, make: impl Fn() -> Scene) -> Option<egui::TextureHandle> {
        let mut scene = None;
        let key = *self.keys.entry(slot).or_insert_with(|| {
            let s = make();
            // 広さ・置いた画像のファイルとその処理が違えば、別の絵
            let files: String = a.media_ids().iter().filter_map(|id| p.media(id)).map(|m| format!("{}|{}|{:?}\n", m.id, m.path, m.source_fx())).collect();
            let k = s.key ^ ((s.width as u128) << 32 | s.height as u128 | (fit as u128) << 64) ^ if files.is_empty() { 0 } else { lemonteavideo_core::animation::text_key(&files) };
            scene = Some(s);
            k
        });
        if let Some((t, last)) = self.mem.get_mut(&key) {
            *last = self.now;
            return t.clone();
        }
        let (tx, _) = self.worker.get_or_insert_with(|| start(ctx.clone()));
        let scene = scene.unwrap_or_else(make);
        self.mem.insert(key, (None, self.now));
        let _ = tx.send(Job { key, project: p.clone(), scene, w, h: PIC_H, fit });
        None
    }

    /// 出来た絵を受け取り、古いものを捨てる
    fn take(&mut self, ctx: &egui::Context) {
        let n = ctx.cumulative_pass_nr();
        if n == self.now {
            return;
        }
        self.now = n;
        if let Some((_, rx)) = &self.worker {
            for (key, img) in rx.try_iter() {
                let t = ctx.load_texture("animation-picture", img, Default::default());
                self.mem.insert(key, (Some(t), n));
            }
        }
        if self.mem.len() > MAX {
            let mut v: Vec<(u64, u128)> = self.mem.iter().filter(|(_, (t, _))| t.is_some()).map(|(k, (_, last))| (*last, *k)).collect();
            v.sort_unstable();
            for (_, k) in v.into_iter().take(self.mem.len() - MAX * 3 / 4) {
                self.mem.remove(&k);
            }
        }
    }

    /// タイムラインのクリップの帯に、頭から隙間なく並べる。描いた数を返す
    /// `x0`: クリップの頭の画面の位置、`local`: 画面の位置 → 素材の中の時刻（秒）
    #[allow(clippy::too_many_arguments)]
    pub fn paint_clip(&mut self, painter: &egui::Painter, p: &Arc<Project>, source: &ClipSource, band: Rect, vis: Rect, x0: f32, local: impl Fn(f32) -> f64) -> usize {
        let ClipSource::Animation { animation_id, play, snap_frames } = source else { return 0 };
        let Some(a) = p.animation(animation_id) else { return 0 };
        let w = (band.height() * a.width as f32 / a.height.max(1) as f32).max(4.0);
        let (from, to) = (band.left().max(vis.left()), band.right().min(vis.right()));
        if from >= to {
            return 0;
        }
        painter.rect_filled(Rect::from_min_max(pos2(from, band.top()), pos2(to, band.bottom())), 0.0, Color32::from_gray(235));
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(band));
        let mut n = 0;
        let first = ((from - x0) / w).floor().max(0.0) as i64;
        for i in first.. {
            let x = x0 + i as f32 * w;
            if x >= to {
                break;
            }
            let t = Rational::from_seconds_f64(local(x), 1000);
            if let Some(tex) = self.get(painter.ctx(), p, a, a.clip_frame(t, *play, *snap_frames)) {
                let r = Rect::from_min_size(pos2(x, band.top()), egui::vec2(w, band.height()));
                painter.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            painter.line_segment([pos2(x, band.top()), pos2(x, band.bottom())], egui::Stroke::new(1.0, Color32::from_black_alpha(40)));
            n += 1;
        }
        n
    }
}

/// 見本の字（「前の映像」「あ」など）を描くフォント。画面の言語の字があるもの（日本語と英語では空 = 既定のフォント）
pub(crate) fn sample_font() -> &'static str {
    use lemonteavideo_i18n::Lang;
    // 描くたびにファイルを探さないように、言語ごとに覚える
    static FONTS: [std::sync::OnceLock<String>; Lang::ALL.len()] = [const { std::sync::OnceLock::new() }; Lang::ALL.len()];
    FONTS[lemonteavideo_i18n::index()].get_or_init(lemonteavideo_render::fonts::new_text_spec)
}

/// 自作のトランジションの、前・次の映像の所に、見本の絵を入れる
fn stand(a: &Animation, s: Scene) -> Scene {
    Scene { nodes: samples(s.nodes, a.width, a.height, sample_font()), ..s }
}

fn start(ctx: egui::Context) -> (Sender<Job>, Receiver<(u128, egui::ColorImage)>) {
    let (tx, jobs) = channel::<Job>();
    let (done, rx) = channel();
    let _ = std::thread::Builder::new().name("animation-pictures".into()).spawn(move || {
        let files: Arc<std::sync::Mutex<HashMap<String, std::path::PathBuf>>> = Default::default();
        let look = files.clone();
        let mut painter = Painter::new(Box::new(move |id| look.lock().ok()?.get(lemonteavideo_core::plain_key(id)).cloned()));
        for j in jobs {
            if let Ok(mut f) = files.lock() {
                let now: HashMap<String, std::path::PathBuf> = j.project.media.iter().map(|m| (m.id.clone(), m.path.clone().into())).collect();
                if f.iter().any(|(id, p)| now.get(id) != Some(p)) {
                    painter.files_changed();
                }
                *f = now;
            }
            let (w, h) = (j.w as f64, j.h as f64);
            let m = match painter.bounds(&j.project, &j.scene).ok().flatten().filter(|_| j.fit) {
                Some([x0, y0, x1, y1]) => {
                    let k = (w / (x1 - x0)).min(h / (y1 - y0)) * 0.9;
                    [k, 0.0, 0.0, k, w / 2.0 - (x0 + x1) / 2.0 * k, h / 2.0 - (y0 + y1) / 2.0 * k]
                }
                None => {
                    let k = w / j.scene.width.max(1) as f64;
                    [k, 0.0, 0.0, k, 0.0, 0.0]
                }
            };
            let img = painter.draw(&j.project, &j.scene, &m, j.w, j.h, !j.fit, Some([255, 255, 255, 255]));
            let img = match img {
                Ok(i) => egui::ColorImage::from_rgba_unmultiplied([i.w as usize, i.h as usize], &i.data),
                Err(_) => egui::ColorImage::filled([1, 1], Color32::from_gray(90)),
            };
            if done.send((j.key, img)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
    (tx, rx)
}

/// 一覧の 1 行の詳しい情報（「1920x1080 24 fps ・ 4.0 秒」。自作のトランジションは、頭に「トランジション」）
pub fn detail(a: &Animation) -> String {
    let t = tf!("{} {} ・ {:.1} 秒", crate::labels::resolution_label(a.width, a.height), crate::labels::fps_label(a.frame_rate), a.duration().as_f64());
    if a.kind == AnimationKind::Animation { t } else { format!("{} ・ {t}", crate::draw::kind_name(a.kind)) }
}

/// 一覧に出す絵のフレーム（始めは白紙や出始めのことが多いので、3 分の 1 の所）
pub fn cover(a: &Animation) -> f64 {
    (a.length() / 3) as f64
}

/// タイムラインの画面に収める拡大率（置いたとき）
pub fn fit(a: &Animation, w: u32, h: u32) -> f64 {
    (w as f64 / a.width.max(1) as f64).min(h as f64 / a.height.max(1) as f64)
}

/// インスペクターの「アニメーション」
pub fn section(ui: &mut egui::Ui, doc: &mut Doc, clip: &Clip) -> Result<(), String> {
    let ClipSource::Animation { animation_id, play, snap_frames } = &clip.source else { return Ok(()) };
    let p = doc.shared();
    let Some(a) = p.animation(animation_id) else { return Ok(()) };
    ui.label(RichText::new(tr!("アニメーション")).strong());
    ui.horizontal(|ui| {
        ui.label(RichText::new(detail(a)).small().weak());
        if ui.button(tr!("開いて描く")).on_hover_text(tr!("下の映像を紙に敷いて、なぞって描けます (クリップのダブルクリックでも)")).clicked() {
            doc.open_animation = Some((animation_id.clone(), Some(clip.id.clone())));
        }
    });
    let (mut pl, mut snap) = (*play, *snap_frames);
    ui.horizontal_wrapped(|ui| {
        ui.label(tr!("終わりまで来たら"));
        ui.radio_value(&mut pl, ClipPlay::Loop, tr!("くり返す"));
        ui.radio_value(&mut pl, ClipPlay::Once, tr!("最後の絵で止まる"));
    });
    ui.checkbox(&mut snap, tr!("動きをコマに合わせる"))
        .on_hover_text(tf!("オフ: 絵と絵の間の動きを、タイムラインのフレームごとになめらかに動かします\nオン: アニメーションのフレームレート ({}) のまま、コマごとに動かします", crate::labels::fps_label(a.frame_rate)));
    let mut r = Ok(());
    if (pl, snap) != (*play, *snap_frames) {
        r = doc.apply(Command::SetClipAnimation { timeline_id: doc.seq_id.clone(), clip_id: clip.id.clone(), animation_id: None, play: Some(pl), snap_frames: Some(snap) }).map(|_| ());
    }
    ui.separator();
    r
}

/// アニメーション `id` を、タイムライン `timeline` の設定と同期する（空の文字なら、やめる）
pub fn sync(id: &str, timeline: &str) -> Command {
    Command::SetAnimation { timeline_id: Some(timeline.into()), animation_id: id.into(), name: None, kind: None, width: None, height: None, frame_rate: None, root: None }
}

/// 同期で低いフレームレートに合わせて、動きが遅くなったアニメーションの知らせ（1 フレームより短くなる絵も、なくさずに 1 フレームずつ残すため）
pub fn slowed(before: &Project, after: &Project) -> Option<String> {
    let names: Vec<&str> = after
        .animations
        .iter()
        .filter(|a| {
            let Some(b) = before.animation(&a.id).filter(|b| b.frame_rate != a.frame_rate && a.follows().is_some()) else { return false };
            // 口の形のように、止めた絵を選んで使うだけの部品は、長さが変わっても見た目は同じ
            let plays = |id: &str| id == a.root || a.symbols.iter().flat_map(|s| s.items()).any(|i| matches!(&i.shape, Shape::Symbol { symbol, play, .. } if symbol == id && *play != Play::Still));
            let secs = |a: &Animation, id: &str| a.symbol(id).map_or(0.0, |s| s.length as f64 / a.frame_rate.as_f64());
            a.symbols.iter().any(|s| secs(a, &s.id) > secs(b, &s.id) + 1.5 / a.frame_rate.as_f64() && plays(&s.id))
        })
        .map(|a| a.name.as_str())
        .collect();
    (!names.is_empty()).then(|| tf!("動きが遅くなったアニメーション: {}。1 フレームごとに替わる絵を、なくさずに残すためです (Ctrl+Z で戻せます)", names.join(tr!("、"))))
}

/// 同期する相手に選べるタイムライン（ID と名前）。グループは、今の相手か、今開いている `here` のときだけ
pub fn partners<'a>(p: &'a Project, a: &Animation, here: &str) -> Vec<(&'a str, &'a str)> {
    p.sequences.iter().filter(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline || a.follows() == Some(&s.id) || s.id == here).map(|s| (s.id.as_str(), s.name.as_str())).collect()
}

/// メニューの「タイムライン設定と同期」。タイムラインが 1 つならチェックだけ、いくつもあれば、同期する相手を選ぶ
pub fn sync_menu(ui: &mut egui::Ui, p: &Project, a: &Animation, here: &str) -> Option<Command> {
    let list = partners(p, a, here);
    let mut to = None;
    if list.len() < 2 {
        let mut on = a.follows().is_some();
        if ui.checkbox(&mut on, tr!("タイムライン設定と同期")).on_hover_text(sync_tip()).changed() {
            to = Some(if on { here } else { "" });
        }
    } else {
        let m = ui.menu_button(tr!("タイムライン設定と同期"), |ui| {
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for (id, name) in &list {
                    if ui.radio(a.follows() == Some(id), *name).clicked() {
                        to = Some(id);
                    }
                }
            });
            ui.separator();
            if ui.radio(a.follows().is_none(), tr!("同期しない")).clicked() {
                to = Some("");
            }
        });
        m.response.on_hover_text(sync_tip());
    }
    to.map(|t| {
        ui.close();
        sync(&a.id, t)
    })
}

/// 「タイムライン設定と同期」の説明
pub fn sync_tip() -> &'static str {
    tr!("解像度とフレームレートを、いつもタイムライン設定と同じにします。タイムライン設定を変えても、絵の見た目と動きの速さは変わりません")
}

/// 新しいアニメーション・自作のトランジションを作って、作画の画面で開く。解像度とフレームレートは、今のタイムラインと同じ。長さは、
/// アニメーションが 2 秒、トランジションが 1 秒
pub fn create(doc: &mut Doc, kind: AnimationKind) -> Result<(), String> {
    let s = &doc.seq().settings;
    let (mut w, mut h, rate) = (s.width.clamp(1, MAX_SIZE), s.height.clamp(1, MAX_SIZE), s.frame_rate);
    let frames = |secs: f64| ((rate.as_f64() * secs).round() as u32).max(2);
    let n = 1 + doc.editor.project.animations.iter().filter(|a| a.kind == kind).count();
    let (name, symbols) = match kind {
        AnimationKind::Animation => (tf!("アニメーション {n}"), Vec::new()),
        AnimationKind::Transition => (tf!("トランジション {n}"), vec![crate::draw::switch(w, h, frames(1.0))]),
        // 文字 1 つ分の広さ。文字の大きさに合わせて伸び縮みするので、タイムラインの解像度とは関係ない
        AnimationKind::TextIn | AnimationKind::TextOut => {
            (w, h) = (crate::draw::LETTER, crate::draw::LETTER);
            (if kind == AnimationKind::TextIn { tf!("文字の出し方 {n}") } else { tf!("文字の消し方 {n}") }, vec![crate::draw::letter(kind, frames(0.8))])
        }
    };
    // はじめから、タイムライン設定と同期する
    let c = Command::CreateAnimation { timeline_id: kind.is_plain().then(|| doc.seq_id.clone()), name, kind: Some(kind), width: Some(w), height: Some(h), frame_rate: Some(rate), length: Some(frames(2.0)), root: None, symbols };
    doc.open_animation = doc.apply(c)?.created.into_iter().next().map(|id| (id, None));
    Ok(())
}

/// ファイルを選んで保存する。知らせる文を返す（やめたら None）
pub fn save(a: &Animation) -> Option<String> {
    let ext = file::extension(a.kind);
    let what = match a.kind {
        AnimationKind::Animation => tr!("アニメーション (.ltvanim)"),
        AnimationKind::Transition => tr!("自作のトランジション (.ltvtrans)"),
        AnimationKind::TextIn | AnimationKind::TextOut => tr!("自作の文字の出し方・消し方 (.ltvtext)"),
    };
    // 出せないものは、場所を選ぶ前に知らせる
    if let Err(e) = file::to_file(a) {
        return Some(e);
    }
    let p = rfd::FileDialog::new().add_filter(what, &[ext]).set_file_name(format!("{}.{ext}", crate::own_tr::clean(&a.name))).save_file()?;
    Some(match crate::own_tr::write(&p, a) {
        Ok(()) => tf!("{} に保存しました", p.display()),
        Err(e) => e,
    })
}

/// 取り込めるファイルの拡張子
pub const FILES: [&str; 5] = ["svg", "svgz", "ltvanim", "ltvtrans", "ltvtext"];

/// ファイルを、1 つずつ新しいアニメーションにする編集コマンド（1 回の「元に戻す」で戻る）と、知らせる文。
/// 保存したアニメーション・自作のトランジション（`.ltvanim`・`.ltvtrans`）と、SVG の絵（フレームレートは、今のタイムラインの `rate`）。
/// 同期していたアニメーションは、今のタイムライン `timeline` と同期する。SVG の絵は、その絵の大きさのまま（タイムラインと同じ大きさなら同期する）
pub fn import(files: &[std::path::PathBuf], rate: Rational, timeline: &str) -> Result<(Vec<Command>, String), String> {
    let mut cmds = Vec::new();
    let mut left: Vec<String> = Vec::new();
    let mut last = String::new();
    for f in files {
        let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if f.extension().is_some_and(|e| FILES[2..].iter().any(|x| e.eq_ignore_ascii_case(x))) {
            let text = std::fs::read_to_string(f).map_err(|e| tf!("{} を読めません: {e}", f.display()))?;
            let a = file::from_file(&text).map_err(|e| format!("{name}: {e}"))?;
            last = if a.name.trim().is_empty() { name } else { a.name };
            let timeline_id = a.kind.is_plain().then(|| a.timeline_id.unwrap_or_else(|| timeline.into()));
            cmds.push(Command::CreateAnimation { timeline_id, name: last.clone(), kind: Some(a.kind), width: Some(a.width), height: Some(a.height), frame_rate: Some(a.frame_rate), length: None, root: Some(a.root), symbols: a.symbols });
            continue;
        }
        let tree = lemonteavideo_media::svg::load(f).map_err(|e| e.to_string())?;
        let im = lemonteavideo_render::svg_import::import(&tree, "svg1", &name);
        if !im.symbols.iter().flat_map(|s| &s.layers).flat_map(|l| &l.cels).any(|c| !c.items.is_empty()) {
            return Err(tf!("「{name}」には、取り込める図形がありません"));
        }
        let size = |v: f64| Some((v.round() as u32).clamp(1, MAX_SIZE));
        for n in im.notes {
            if !left.contains(&n) {
                left.push(n);
            }
        }
        cmds.push(Command::CreateAnimation { timeline_id: None, name: name.clone(), kind: None, width: size(im.size.0), height: size(im.size.1), frame_rate: Some(rate), length: None, root: Some("svg1".into()), symbols: im.symbols });
        last = name;
    }
    let mut say = if files.len() == 1 { tf!("「{last}」をアニメーションとして取り込みました") } else { tf!("{} 個をアニメーションとして取り込みました", files.len()) };
    if !left.is_empty() {
        say += &tf!(" (取り込めなかったもの: {})", left.join(tr!("・")));
    }
    Ok((cmds, say))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_files_become_animations() {
        let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon/lemontea.svg");
        let (c, say) = import(std::slice::from_ref(&icon), Rational::integer(30), "").unwrap();
        assert!(say.contains("「lemontea」") && say.contains("取り込めなかったもの"), "{say}");
        let mut d = Doc::new_empty();
        d.apply_batch(c).unwrap();
        let a = &d.editor.project.animations[0];
        assert_eq!((a.name.as_str(), a.width, a.height, a.frame_rate), ("lemontea", 512, 512, Rational::integer(30)));
        // 置くと、画面に収まる大きさになる
        let id = a.id.clone();
        d.place(ClipSource::Animation { animation_id: id, play: ClipPlay::Loop, snap_frames: false }).unwrap();
        let (w, h) = (d.seq().settings.width, d.seq().settings.height);
        let c = d.seq().tracks.iter().flat_map(|t| &t.clips).next().unwrap().clone();
        assert!((c.transform.map_or(1.0, |t| t.scale) - w.min(h) as f64 / 512.0).abs() < 1e-9);
        assert_eq!(c.duration, d.editor.project.animations[0].duration().snap_to_frame(d.fps()));
        assert!(import(&["no.svg".into()], Rational::integer(30), "").is_err());
    }

    /// 同期する相手: ふつうのタイムラインと、今の相手・今開いているグループ
    #[test]
    fn partners_are_timelines() {
        let mut d = Doc::new_empty();
        create(&mut d, AnimationKind::Animation).unwrap();
        let first = d.seq_id.clone();
        let a = d.editor.project.animations[0].id.clone();
        d.place(ClipSource::Animation { animation_id: a.clone(), play: ClipPlay::Loop, snap_frames: false }).unwrap();
        d.apply(Command::GroupClips { timeline_id: first.clone(), clip_ids: d.selected.clone(), name: "g".into() }).unwrap();
        let group = d.editor.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Group).unwrap().id.clone();
        let second = d.apply(Command::CreateTimeline { name: "2".into(), settings: None }).unwrap().created[0].clone();
        let ids = |d: &Doc, here: &str| partners(&d.editor.project, &d.editor.project.animations[0], here).iter().map(|x| x.0.to_string()).collect::<Vec<_>>();
        assert_eq!(ids(&d, &first), [first.clone(), second.clone()]);
        assert!(ids(&d, &group).contains(&group));
        for to in [&second, &group] {
            d.apply(sync(&a, to)).unwrap();
            assert_eq!(d.editor.project.animations[0].follows(), Some(to.as_str()));
        }
        assert_eq!(ids(&d, &first).len(), 3, "今の相手のグループも出す");
    }

    /// タイムライン設定の窓から縦横比を変えても、ほかのタイムラインのアニメーションを写しに分けたことを知らせる
    #[test]
    fn splitting_a_shared_animation_is_told() {
        let mut d = Doc::new_empty();
        create(&mut d, AnimationKind::Animation).unwrap();
        let first = d.seq_id.clone();
        let a = d.editor.project.animations[0].id.clone();
        let source = || ClipSource::Animation { animation_id: a.clone(), play: ClipPlay::Loop, snap_frames: false };
        d.place(source()).unwrap();
        let second = d.apply(Command::CreateTimeline { name: "2".into(), settings: None }).unwrap().created[0].clone();
        let set = |d: &mut Doc, w: u32, h: u32| {
            let old = d.editor.project.sequence(&first).unwrap().settings.clone();
            let new = lemonteavideo_core::SequenceSettings { width: w, height: h, ..old.clone() };
            let settings = lemonteavideo_core::SequenceSettingsPatch::diff(&old, &new);
            d.last_notice = None;
            let c = [Command::PatchTimelineSettings { timeline_id: first.clone(), settings, adjust: Some(Default::default()) }, Command::RenameTimeline { timeline_id: first.clone(), name: format!("{w}") }];
            d.apply_batch(c.to_vec()).unwrap();
            d.last_notice.is_some()
        };
        let (w, h) = (d.seq().settings.width, d.seq().settings.height);
        assert!(!set(&mut d, h, w), "1 か所だけなら、分けない");
        let track_id = d.apply(Command::AddTrack { timeline_id: second.clone(), kind: lemonteavideo_core::TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        d.apply(Command::AddClip { timeline_id: second.clone(), track_id, source: source(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::ONE, link: None }).unwrap();
        assert!(!set(&mut d, h * 2, w * 2) && set(&mut d, w, h) && d.editor.project.animations.len() == 2);
    }

    /// 一覧の右クリックの「タイムライン設定と同期」: タイムラインが 1 つなら押すたびにオン・オフ、いくつもあれば相手を選ぶ
    #[test]
    fn the_menu_picks_a_partner() {
        use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
        let mut d = Doc::new_empty();
        create(&mut d, AnimationKind::Animation).unwrap();
        let (ctx, mut now, first) = (egui::Context::default(), 0.0, d.seq_id.clone());
        let mut step = |d: &Doc, events: Vec<Event>| {
            now += 0.05;
            let (mut got, p) = (None, d.shared());
            let input = egui::RawInput { time: Some(now), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(700.0, 500.0))), events, focused: true, ..Default::default() };
            let out = ctx.run_ui(input, |ui| got = sync_menu(ui, &p, &p.animations[0], &d.seq_id));
            let texts: Vec<(Pos2, String)> = out.shapes.iter().filter_map(|s| if let egui::Shape::Text(t) = &s.shape { Some((t.pos + t.galley.rect.center().to_vec2(), t.galley.text().to_string())) } else { None }).collect();
            out.drop_without_applying_deltas();
            (got, texts)
        };
        // 順に押して、出てきた操作を当てる
        let mut press = |d: &mut Doc, words: &[&str]| {
            let mut cmd = None;
            for w in words {
                step(d, vec![]);
                let texts = step(d, vec![]).1;
                let pos = texts.iter().find(|t| t.1 == *w).unwrap_or_else(|| panic!("{w} がない: {texts:?}")).0;
                let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                step(d, vec![Event::PointerMoved(pos)]);
                step(d, vec![button(true)]);
                cmd = step(d, vec![button(false)]).0;
            }
            d.apply(cmd.expect("操作が出る")).unwrap();
            d.editor.project.animations[0].follows().map(str::to_string)
        };
        let item = tr!("タイムライン設定と同期");
        assert_eq!(press(&mut d, &[item]), None);
        assert_eq!(press(&mut d, &[item]), Some(first.clone()));
        let second = d.apply(Command::CreateTimeline { name: "縦長の版".into(), settings: None }).unwrap().created[0].clone();
        assert_eq!(press(&mut d, &[item, "縦長の版"]), Some(second));
        assert_eq!(press(&mut d, &[item, tr!("同期しない")]), None);
        let name = d.editor.project.sequence(&first).unwrap().name.clone();
        assert_eq!(press(&mut d, &[item, &name]), Some(first));
    }

    /// 低いフレームレートに合わせると動きが遅くなるものだけを、名前で知らせる
    #[test]
    fn slowed_ones_are_named() {
        let mut d = Doc::new_empty();
        let set = |d: &mut Doc, fps: i64| {
            let settings = lemonteavideo_core::SequenceSettings { width: 1920, height: 1080, frame_rate: Rational::integer(fps), ..d.seq().settings.clone() };
            d.apply(Command::SetTimelineSettings { timeline_id: d.seq_id.clone(), settings, adjust: None }).unwrap();
        };
        set(&mut d, 60);
        let cels = |step: u32, n: u32| (0..n).map(|i| format!(r##"{{"at": {}, "items": [{{"type": "path", "d": "M 0 0 L 9 9"}}]}}"##, i * step)).collect::<Vec<_>>().join(",");
        let part = |id: &str, len: u32, cels: String| format!(r##"{{"id": "{id}", "length": {len}, "layers": [{{"id": "l", "cels": [{cels}]}}]}}"##);
        let mouth = r##"{"at": 0, "items": [{"type": "symbol", "symbol": "m", "play": "still", "frame": 4}]}"##;
        for (name, symbols) in [
            ("1 コマ打ち", part("s", 60, cels(1, 60))),
            ("5 コマ打ち", part("s", 60, cels(5, 12))),
            // 止めた絵を選ぶだけの部品・くり返す部品
            ("口", part("s", 60, mouth.into()) + "," + &part("m", 10, cels(1, 10))),
            ("まばたき", part("s", 60, mouth.replace("still", "loop")) + "," + &part("m", 10, cels(1, 10))),
        ] {
            let c = format!(r##"{{"op": "create_animation", "name": "{name}", "width": 1920, "height": 1080, "frame_rate": "60", "root": "s", "symbols": [{symbols}]}}"##);
            d.apply(serde_json::from_str(&c).unwrap()).unwrap();
        }
        assert!(d.editor.project.animations.iter().all(|a| a.follows().is_some()));
        let fast = d.shared();
        set(&mut d, 24);
        let say = slowed(&fast, &d.editor.project).unwrap();
        assert!(say.contains("1 コマ打ち") && say.contains("まばたき") && !say.contains("5 コマ打ち") && !say.contains("口"), "{say}");
        let slow = d.shared();
        set(&mut d, 60);
        assert_eq!(slowed(&slow, &d.editor.project), None);
    }

    #[test]
    fn a_saved_file_comes_back_the_same() {
        let dir = std::env::temp_dir().join(format!("ltv-anim-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = Doc::new_empty();
        for (kind, ext) in [(AnimationKind::Animation, "ltvanim"), (AnimationKind::Transition, "ltvtrans"), (AnimationKind::TextIn, "ltvtext"), (AnimationKind::TextOut, "ltvtext")] {
            create(&mut d, kind).unwrap();
            let a = d.editor.project.animations.last().unwrap().clone();
            assert_eq!(d.open_animation.take().map(|o| o.0), Some(a.id.clone()));
            let f = dir.join(format!("a.{ext}"));
            crate::own_tr::write(&f, &a).unwrap();
            let (c, say) = import(std::slice::from_ref(&f), Rational::integer(30), &d.seq_id).unwrap();
            assert!(say.contains(&a.name), "{say}");
            d.apply_batch(c).unwrap();
            let b = d.editor.project.animations.last().unwrap().clone();
            assert!(b.id != a.id && b == Animation { id: b.id.clone(), ..a });
        }
        std::fs::write(dir.join("b.ltvanim"), "x").unwrap();
        assert!(import(&[dir.join("b.ltvanim")], Rational::integer(30), "").unwrap_err().starts_with("b: "));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

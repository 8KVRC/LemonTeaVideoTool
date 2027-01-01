//! 楽譜の窓: 曲を楽譜にして見せ、PDF と SVG に書き出す。
//!
//! 並びを作るのと絵にするのは、別のスレッドで（長い曲でも、画面が止まらないように）。曲を直すと、描き直す。

use crate::view::Cx;
use eframe::egui::{self, RichText, vec2};
use lemonteavideo_i18n::{nt, tf, tr};
use lemonteavideo_media::ffmpeg_exe::{read_setting, write_setting};
use lemonteavideo_song::Song;
use lemonteavideo_song::model::{Body, TrackKind};
use lemonteavideo_song::score::{self, Options};
use lemonteavideo_sound::sheet::{self, Ink};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::primary_button;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

const KEY: &str = "daw_sheet";

/// 五線の大きさ（線と線の間。pt。0 は、段の数から決める）
const SIZES: [(f32, &str, &str); 4] = [(0.0, "auto", nt!("自動")), (3.4, "small", nt!("小さい")), (4.6, "middle", nt!("普通")), (6.0, "large", nt!("大きい"))];
/// 紙（pt）
const PAPERS: [((f32, f32), &str, &str); 4] = [((595.28, 841.89), "a4", nt!("A4 縦")), ((841.89, 595.28), "a4_wide", nt!("A4 横")), ((515.91, 728.5), "b5", nt!("B5 縦")), ((841.89, 1190.55), "a3", nt!("A3 縦"))];

/// 描いた 1 ページ
struct Shown {
    pages: usize,
    page: usize,
    size: egui::Vec2,
    image: egui::ColorImage,
}

/// 何を描いたか
#[derive(Clone)]
struct Want {
    song: Arc<Song>,
    options: Options,
    page: usize,
    /// 1 pt の画素数
    k: f32,
}

impl PartialEq for Want {
    fn eq(&self, o: &Want) -> bool {
        Arc::ptr_eq(&self.song, &o.song) && self.options == o.options && self.page == o.page && (self.k - o.k).abs() < 0.05
    }
}

pub struct SheetUi {
    pub open: bool,
    /// 書かないトラック
    off: BTreeSet<String>,
    /// None なら、曲の名前
    title: Option<String>,
    author: String,
    lyrics: bool,
    chords: bool,
    size: usize,
    paper: usize,
    page: usize,
    ready: bool,
    drawn: Option<Want>,
    job: Option<Receiver<Result<Shown, String>>>,
    seen: Option<Result<(usize, egui::Vec2, egui::TextureHandle), String>>,
}

impl Default for SheetUi {
    fn default() -> Self {
        SheetUi { open: false, off: BTreeSet::new(), title: None, author: String::new(), lyrics: true, chords: true, size: 0, paper: 0, page: 0, ready: false, drawn: None, job: None, seen: None }
    }
}

/// 楽譜にできるトラック（音符か、1 音ずつに分けた歌のあるもの）
fn able(song: &Song) -> Vec<(String, String)> {
    let some = |b: &Body| match b {
        Body::Notes(n) => !n.list.is_empty(),
        Body::Audio(a) => a.voice.is_some(),
    };
    song.tracks.iter().filter(|t| t.kind != TrackKind::Bus && t.clips.iter().any(|c| !c.mute && some(&c.body))).map(|t| (t.id.clone(), if t.name.is_empty() { crate::doc::kind_name(t.kind).to_string() } else { t.name.clone() })).collect()
}

fn draw(w: &Want) -> Result<Shown, String> {
    let mut pages = score::pages(&w.song, &w.options)?;
    let page = w.page.min(pages.len() - 1);
    let count = pages.len();
    let p = pages.swap_remove(page);
    let (x, y, data) = sheet::raster(&p, &Ink::find()?.draw(&p), w.k).ok_or_else(|| tr!("楽譜を描けません").to_string())?;
    Ok(Shown { pages: count, page, size: vec2(p.w, p.h), image: egui::ColorImage::from_rgba_unmultiplied([x as usize, y as usize], &data) })
}

impl SheetUi {
    /// 曲を替えたとき（題名・外したパート・ページを、はじめに戻す）
    pub fn renew(&mut self) {
        *self = SheetUi { open: self.open, ..Default::default() };
    }

    fn load(&mut self) {
        let v = read_setting(KEY).unwrap_or_default();
        self.size = SIZES.iter().position(|s| Some(s.1) == v["size"].as_str()).unwrap_or(0);
        self.paper = PAPERS.iter().position(|s| Some(s.1) == v["paper"].as_str()).unwrap_or(0);
        self.lyrics = v["lyrics"].as_bool().unwrap_or(true);
        self.chords = v["chords"].as_bool().unwrap_or(true);
        self.author = v["author"].as_str().unwrap_or_default().into();
        self.ready = true;
    }

    fn save(&self) {
        write_setting(KEY, serde_json::json!({"size": SIZES[self.size].1, "paper": PAPERS[self.paper].1, "lyrics": self.lyrics, "chords": self.chords, "author": self.author}));
    }

    fn options(&self, song: &Song, title: &str) -> Options {
        let tracks = able(song).into_iter().map(|t| t.0).filter(|i| !self.off.contains(i)).collect();
        Options { tracks: Some(tracks), title: self.title.clone().unwrap_or_else(|| title.into()), author: self.author.clone(), paper: PAPERS[self.paper].0, space: SIZES[self.size].0, lyrics: self.lyrics, chords: self.chords }
    }

    /// 自己テスト: 描き終わったか
    pub fn drawn(&self) -> bool {
        self.job.is_none() && self.seen.is_some()
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx) {
        if !self.open {
            return;
        }
        if !self.ready {
            self.load();
        }
        if let Some(r) = self.job.as_ref().and_then(|r| r.try_recv().ok()) {
            self.job = None;
            // 描いている間に、もう次のページを選んでいれば、そのまま
            let same = self.drawn.as_ref().is_some_and(|d| d.page == self.page);
            self.seen = Some(r.map(|s| {
                self.page = if same { s.page } else { self.page.min(s.pages - 1) };
                (s.pages, s.size, ctx.load_texture("sheet", s.image, egui::TextureOptions::LINEAR))
            }));
        }
        let (song, title) = (cx.doc.song().clone(), cx.doc.title());
        let mut open = true;
        let screen = ctx.content_rect();
        egui::Window::new(tr!("楽譜")).id(egui::Id::unique("sheet")).open(&mut open).collapsible(false).default_size([980.0f32.min(screen.width() - 60.0), 780.0f32.min(screen.height() - 80.0)]).pivot(egui::Align2::CENTER_CENTER).default_pos(screen.center()).show(ctx, |ui| {
            egui::Panel::left("sheet-options").resizable(false).exact_size(230.0).show(ui, |ui| self.choices(ui, cx, &song, &title));
            egui::CentralPanel::default().show(ui, |ui| self.paper(ui, &song, &title));
        });
        self.open = open;
    }

    /// 左の欄: 何を書くか
    fn choices(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Arc<Song>, title: &str) {
        let before = (self.size, self.paper, self.lyrics, self.chords, self.author.clone());
        ui.add_space(4.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).max_height((ui.available_height() - 92.0).max(80.0)).show(ui, |ui| {
            ui.label(RichText::new(tr!("書くパート")).strong());
            for (id, name) in able(song) {
                let mut on = !self.off.contains(&id);
                if ui.checkbox(&mut on, name).changed() {
                    if on { self.off.remove(&id); } else { self.off.insert(id); }
                    self.page = 0;
                }
            }
            ui.add_space(8.0);
            ui.label(tr!("題名"));
            let mut t = self.title.clone().unwrap_or_else(|| title.into());
            if ui.add(egui::TextEdit::singleline(&mut t).desired_width(f32::INFINITY)).changed() {
                self.title = Some(t);
            }
            ui.label(tr!("作った人"));
            ui.add(egui::TextEdit::singleline(&mut self.author).desired_width(f32::INFINITY));
            ui.add_space(8.0);
            ui.checkbox(&mut self.lyrics, tr!("歌詞")).on_hover_text(tr!("音符に付けた歌詞を、五線の下に書きます"));
            ui.checkbox(&mut self.chords, tr!("コード名"));
            ui.add_space(8.0);
            egui::Grid::new("sheet-size").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
                ui.label(tr!("五線の大きさ"));
                egui::ComboBox::from_id_salt("sheet-space").width(100.0).selected_text(lemonteavideo_i18n::tr(SIZES[self.size].2)).show_ui(ui, |ui| {
                    for (i, s) in SIZES.iter().enumerate() {
                        ui.selectable_value(&mut self.size, i, lemonteavideo_i18n::tr(s.2));
                    }
                });
                ui.end_row();
                ui.label(tr!("紙"));
                egui::ComboBox::from_id_salt("sheet-paper").width(100.0).selected_text(lemonteavideo_i18n::tr(PAPERS[self.paper].2)).show_ui(ui, |ui| {
                    for (i, s) in PAPERS.iter().enumerate() {
                        ui.selectable_value(&mut self.paper, i, lemonteavideo_i18n::tr(s.2));
                    }
                });
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.add(egui::Label::new(RichText::new(tr!("長さは、16 分音符か 3 連符に寄せて書きます。曲の音は変わりません")).small().weak()).wrap());
        });
        if before != (self.size, self.paper, self.lyrics, self.chords, self.author.clone()) {
            self.save();
        }
        ui.separator();
        let ok = matches!(self.seen, Some(Ok(_)));
        let wide = vec2(ui.available_width(), 30.0);
        for (ext, text) in [("pdf", tr!("PDF に書き出す...")), ("svg", tr!("SVG に書き出す..."))] {
            let r = if ext == "pdf" { let b = primary_button(ui, text).min_size(wide); ui.add_enabled(ok, b) } else { ui.add_enabled(ok, egui::Button::new(text).min_size(wide)) };
            if r.clicked() {
                self.write(cx, song, title, ext);
            }
        }
    }

    fn write(&self, cx: &mut Cx, song: &Song, title: &str, ext: &str) {
        let o = self.options(song, title);
        let name = lemonteavideo_sound::export::file_name(if o.title.is_empty() { title } else { &o.title });
        let mut d = rfd::FileDialog::new().set_title(lemonteavideo_i18n::flat(tr!("楽譜の保存先"))).add_filter(ext.to_uppercase(), &[ext]).set_file_name(format!("{name}.{ext}"));
        if let Some(f) = cx.doc.path.as_ref().and_then(|p| p.parent()) {
            d = d.set_directory(f);
        }
        let Some(p) = d.save_file() else { return };
        // 拡張子を消されても、選んだ形式で
        let p: PathBuf = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) { p } else { PathBuf::from(format!("{}.{ext}", p.display())) };
        match sheet::save(song, &o, &p) {
            Ok(v) if v.len() > 1 => cx.say(tf!("ページごとに、{} 個のファイルに書き出しました: {}", v.len(), v[0].display())),
            Ok(v) => cx.say(tf!("書き出しました: {}", v[0].display())),
            Err(e) => cx.complain(e),
        }
    }

    /// 右の欄: 今のページ
    fn paper(&mut self, ui: &mut egui::Ui, song: &Arc<Song>, title: &str) {
        let pages = match &self.seen {
            Some(Ok(s)) => s.0,
            _ => 1,
        };
        ui.horizontal(|ui| {
            if ui.add_enabled_ui(self.page > 0, |ui| icons::button(ui, Icon::ArrowLeft, false, tr!("前のページ")).clicked()).inner {
                self.page -= 1;
            }
            ui.label(format!("{} / {pages}", self.page + 1));
            if ui.add_enabled_ui(self.page + 1 < pages, |ui| icons::button(ui, Icon::ArrowRight, false, tr!("次のページ")).clicked()).inner {
                self.page += 1;
            }
            if self.job.is_some() {
                ui.spinner();
            }
        });
        let o = self.options(song, title);
        let wide = (ui.available_width() - 14.0).max(100.0);
        let k = (wide * ui.ctx().pixels_per_point() / o.paper.0).clamp(0.5, 5.0);
        // ドラッグしている間は、描き直さない
        let want = Want { song: song.clone(), options: o, page: self.page, k };
        if self.job.is_none() && self.drawn.as_ref() != Some(&want) && !ui.input(|i| i.pointer.any_down()) {
            let (tx, rx) = channel();
            let (w, ctx) = (want.clone(), ui.ctx().clone());
            std::thread::spawn(move || {
                let _ = tx.send(draw(&w));
                ctx.request_repaint();
            });
            (self.drawn, self.job) = (Some(want), Some(rx));
        }
        egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| match &self.seen {
            Some(Ok((_, size, tex))) => {
                ui.add(egui::Image::new((tex.id(), vec2(wide, wide * size.y / size.x))));
            }
            Some(Err(e)) => {
                ui.add_space(20.0);
                ui.add(egui::Label::new(RichText::new(e).weak()).wrap());
            }
            None => {}
        });
    }
}

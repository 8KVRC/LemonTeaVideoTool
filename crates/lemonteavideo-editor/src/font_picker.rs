//! 文字のフォントを選ぶ画面: PC のフォント（システム全体とユーザーごと）の一覧・検索・お気に入り・見本。
//!
//! - 一覧は `lemonteavideo_render::fonts`（起動時に裏で調べ始める）。ファミリーを選び、スタイル（太さ）はインスペクターで選ぶ
//! - 名前はそのフォントで見本を描く。見えている行だけを裏のスレッドで描いて覚える（フォントが多くても重くならない）
//! - お気に入りはファミリーの英語の名前で環境設定（`Prefs::font_favorites`）に保存し、一覧の上にまとめて出す

use crate::prefs::Prefs;
use eframe::egui::{self, IntoAtoms, RichText};
use lemonteavideo_core::TextStyle;
use lemonteavideo_render::fonts::{self, FontFamily};
use lemonteavideo_render::text::{RgbaImage, TextRenderer, font_available};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

/// 既定のフォント（`TextStyle::font` が空）の名前。ほかの OS では、別のもの（`lemonteavideo_render::fonts`）
pub const DEFAULT_LABEL: &str = if cfg!(windows) { nt!("既定 (游ゴシック Bold)") } else { nt!("既定のフォント") };
/// 既定のフォントの太さ（游ゴシック Bold）。既定から別のファミリーにしたときの太さ
const DEFAULT_WEIGHT: u16 = 700;
/// 一覧の 1 行の高さ
const ROW_H: f32 = 30.0;
/// 見本の文字の大きさ（ポイント）
const SAMPLE_PT: f32 = 19.0;

enum Preview {
    /// 見本の画像（白の文字。表示のときに文字の色を掛ける）。`readable`: 名前の字がそのフォントにある（記号のフォントでない）
    Ready { tex: egui::TextureHandle, size: egui::Vec2, readable: bool },
    Failed,
}

struct Job {
    spec: String,
    names: [String; 2],
    px: f32,
}

#[derive(Default)]
struct Shared {
    want: Vec<Job>,
    /// 描いている最中の指定（同じものを頼み直さない）
    busy: Option<String>,
    done: Vec<(String, Option<(RgbaImage, bool)>)>,
}

#[derive(Default)]
pub struct FontPicker {
    pub open: bool,
    pub search: String,
    only_fav: bool,
    focus_search: bool,
    scroll_to_current: bool,
    /// このフレームに画面を描いたか（文字のクリップを選んでいないときは閉じる）
    shown: bool,
    /// 開くボタンの位置（画面をその左に出す）
    anchor: Option<egui::Pos2>,
    previews: HashMap<String, Preview>,
    worker: Option<Arc<(Mutex<Shared>, Condvar)>>,
    /// 自己テスト: 環境設定の代わりにこのお気に入りを使い、保存しない
    pub test_favorites: Option<Vec<String>>,
}

impl FontPicker {
    /// フレームの終わりに呼ぶ: 文字のクリップの設定を出さなかったフレームは画面を閉じる
    pub fn end_frame(&mut self) {
        if !self.shown {
            self.open = false;
        }
        self.shown = false;
    }

    fn favorites<'a>(&'a self, prefs: &'a Prefs) -> &'a [String] {
        self.test_favorites.as_deref().unwrap_or(&prefs.font_favorites)
    }

    fn toggle_favorite(&mut self, prefs: &mut Prefs, key: &str) {
        let list = match &mut self.test_favorites {
            Some(v) => v,
            None => &mut prefs.font_favorites,
        };
        if let Some(i) = list.iter().position(|k| k.eq_ignore_ascii_case(key)) {
            list.remove(i);
        } else {
            list.push(key.to_string());
        }
        if self.test_favorites.is_none() {
            prefs.save();
        }
    }

    /// インスペクターの表の行: 「フォント」（押すと選ぶ画面）と「スタイル」
    pub fn rows(&mut self, ui: &mut egui::Ui, st: &mut TextStyle) {
        self.shown = true;
        let pal = Pal::of(ui);
        ui.label(tr!("フォント"));
        let found = fonts::find(&st.font);
        let missing = !font_available(&st.font);
        // 見つからないフォントは頭に注意のアイコン
        let text: egui::Atoms = if st.font.is_empty() {
            RichText::new(lemonteavideo_i18n::tr(DEFAULT_LABEL)).into_atoms()
        } else if let Some((fam, _)) = found {
            RichText::new(&fam.name).into_atoms()
        } else if missing {
            (icons::atom_col(Icon::Warning, pal.warn()), RichText::new(&st.font).color(pal.warn())).into_atoms()
        } else {
            RichText::new(&st.font).into_atoms()
        };
        let r = ui.add(egui::Button::new(text).selected(self.open).truncate()).on_hover_text(tr!("押すと、PC のフォントの一覧から選べます (検索・お気に入り)"));
        if r.clicked() {
            self.open = !self.open;
            self.focus_search = self.open;
            self.scroll_to_current = self.open;
        }
        self.anchor = Some(r.rect.left_top());
        ui.end_row();
        if missing {
            ui.label("");
            ui.label(RichText::new(tr!("この PC にありません。既定のフォントで描きます")).small().color(pal.warn()))
                .on_hover_text(tf!("{} で表示・書き出します。フォントを入れるか、選び直してください", lemonteavideo_i18n::tr(DEFAULT_LABEL)));
            ui.end_row();
        }
        if let Some((fam, face)) = found
            && fam.faces.len() > 1
        {
            ui.label(tr!("スタイル"));
            let mut spec = face.spec.clone();
            egui::ComboBox::from_id_salt("font-style").selected_text(&face.style).show_ui(ui, |ui| {
                for f in &fam.faces {
                    ui.selectable_value(&mut spec, f.spec.clone(), &f.style);
                }
            });
            if spec != face.spec {
                st.font = spec;
            }
            ui.end_row();
        }
    }

    /// 選ぶ画面（開いているとき）。選んだら `st.font` を変える
    pub fn window(&mut self, ctx: &egui::Context, st: &mut TextStyle, prefs: &mut Prefs) {
        if !self.open {
            return;
        }
        self.receive(ctx);
        let mut open = true;
        let mut w = egui::Window::new(tr!("フォント")).id(egui::Id::unique("font-picker-window")).open(&mut open).collapsible(false).resizable([true, false]).default_width(380.0);
        if let Some(a) = self.anchor {
            w = w.default_pos(a - egui::vec2(380.0, 40.0));
        }
        w.show(ctx, |ui| self.contents(ui, st, prefs));
        if !open {
            self.open = false;
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui, st: &mut TextStyle, prefs: &mut Prefs) {
        let pal = Pal::of(ui);
        // 幅は窓の幅に収める（はみ出すと、窓がフレームごとに広がる）
        let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.toggle_value(&mut self.only_fav, (icons::atom(Icon::Star), tr!("お気に入り"))).on_hover_text(tr!("お気に入りだけを出す"));
            if !self.search.is_empty() && ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("探す言葉を消す")).clicked() {
                self.search.clear();
            }
            let te = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text(tr!("名前で探す (日本語・英語)")).desired_width(ui.available_width()));
            if std::mem::take(&mut self.focus_search) {
                te.request_focus();
            }
        });
        let Some(list) = fonts::ready() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!("PC のフォントを調べています…"));
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        // 行: 見出し・既定・ファミリー（お気に入りの欄は一覧の上）
        enum Row {
            Head(String),
            Default,
            Fam(usize),
            Note(&'static str),
        }
        let favs: Vec<String> = self.favorites(prefs).to_vec();
        let is_fav = |f: &FontFamily| favs.iter().any(|k| k.eq_ignore_ascii_case(&f.key));
        let hit: Vec<usize> = (0..list.len()).filter(|&i| list[i].matches(&self.search)).collect();
        let mut rows = Vec::new();
        let fav_hits: Vec<usize> = hit.iter().copied().filter(|&i| is_fav(&list[i])).collect();
        if self.search.trim().is_empty() && !self.only_fav {
            rows.push(Row::Default);
        }
        if !fav_hits.is_empty() || self.only_fav {
            rows.push(Row::Head(tf!("お気に入り ({})", fav_hits.len())));
            if fav_hits.is_empty() {
                rows.push(Row::Note(if favs.is_empty() { tr!("まだありません (名前の左の星の印で加えます)") } else { tr!("当てはまるお気に入りはありません") }));
            }
            rows.extend(fav_hits.iter().map(|&i| Row::Fam(i)));
        }
        if !self.only_fav {
            rows.push(Row::Head(if self.search.trim().is_empty() { tf!("すべてのフォント ({})", list.len()) } else { tf!("当てはまるフォント ({} / {})", hit.len(), list.len()) }));
            if hit.is_empty() {
                rows.push(Row::Note(tr!("当てはまるフォントはありません")));
            }
            rows.extend(hit.iter().map(|&i| Row::Fam(i)));
        }
        let cur_key = fonts::find(&st.font).map(|(f, _)| f.key.clone());
        let (cur_w, cur_i) = fonts::find(&st.font).map(|(_, f)| (f.weight, f.italic)).unwrap_or((DEFAULT_WEIGHT, false));
        let row_h = ROW_H + ui.spacing().item_spacing.y;
        // 一覧の高さは画面の高さに合わせて決める（窓の高さは中身で決まる）
        let list_h = (ui.ctx().content_rect().height() * 0.6).clamp(240.0, 900.0);
        let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(list_h);
        if std::mem::take(&mut self.scroll_to_current) {
            let idx = rows.iter().position(|r| match r {
                Row::Fam(i) => Some(&list[*i].key) == cur_key.as_ref(),
                Row::Default => st.font.is_empty(),
                _ => false,
            });
            if let Some(i) = idx {
                area = area.vertical_scroll_offset((i as f32 - 3.0).max(0.0) * row_h);
            }
        }
        let ppp = ui.ctx().pixels_per_point();
        let mut wanted: Vec<Job> = Vec::new();
        let mut pick: Option<String> = None;
        let mut toggle: Option<String> = None;
        area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
            for row in &rows[range] {
                match row {
                    Row::Head(t) => {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::hover());
                        ui.painter().text(rect.left_bottom() + egui::vec2(2.0, -6.0), egui::Align2::LEFT_BOTTOM, t, egui::FontId::proportional(14.0), pal.text());
                        ui.painter().hline(rect.x_range(), rect.bottom() - 2.0, egui::Stroke::new(1.0, pal.veil(60)));
                    }
                    Row::Note(t) => {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::hover());
                        ui.painter().text(rect.left_center() + egui::vec2(24.0, 0.0), egui::Align2::LEFT_CENTER, *t, egui::FontId::proportional(13.0), pal.text_weak());
                    }
                    Row::Default => {
                        ui.horizontal(|ui| {
                            ui.add_space(22.0);
                            let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::click());
                            row_bg(ui, rect, &r, st.font.is_empty(), pal);
                            ui.painter().text(rect.left_center() + egui::vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, lemonteavideo_i18n::tr(DEFAULT_LABEL), egui::FontId::proportional(14.0), pal.text());
                            if r.on_hover_text(if cfg!(windows) { tr!("フォントを指定しない (どの PC でもある游ゴシック Bold → メイリオ Bold → … の順)") } else { tr!("フォントを指定しない (その PC の標準のフォント)") }).clicked() {
                                pick = Some(String::new());
                            }
                        });
                    }
                    Row::Fam(i) => {
                        let fam = &list[*i];
                        let fav = is_fav(fam);
                        ui.horizontal(|ui| {
                            ui.set_height(ROW_H);
                            let star = ui.add(egui::Button::new(icons::atom_col(if fav { Icon::Star } else { Icon::StarOutline }, if fav { pal.warn() } else { pal.gray(150) })).frame(false).min_size(egui::vec2(18.0, ROW_H)));
                            if star.on_hover_text(if fav { tr!("お気に入りから外す") } else { tr!("お気に入りに加える") }).clicked() {
                                toggle = Some(fam.key.clone());
                            }
                            let (rect, r) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW_H), egui::Sense::click());
                            row_bg(ui, rect, &r, cur_key.as_deref() == Some(fam.key.as_str()), pal);
                            self.paint_family(ui, rect, fam, pal, ppp, &mut wanted);
                            let mut hover = fam.name.clone();
                            if fam.key != fam.name {
                                hover.push_str(&format!("\n{}", fam.key));
                            }
                            for n in &fam.other_names {
                                hover.push_str(&format!("\n{n}"));
                            }
                            hover.push_str(&tf!("\nスタイル: {}", fam.faces.iter().map(|f| f.style.as_str()).collect::<Vec<_>>().join(", ")));
                            if r.on_hover_text(hover).clicked() {
                                pick = Some(fam.closest(cur_w, cur_i).spec.clone());
                            }
                        });
                    }
                }
            }
        });
        self.request(ui.ctx(), wanted);
        if let Some(k) = toggle {
            self.toggle_favorite(prefs, &k);
        }
        if let Some(s) = pick {
            st.font = s;
        }
        ui.label(RichText::new(tr!("名前はそのフォントで表示します。太さ・斜体はインスペクターの「スタイル」で選びます")).small().weak());
    }

    /// 1 行の名前: 見本があればそのフォントで、なければ画面の文字で（記号のフォントは両方）
    fn paint_family(&mut self, ui: &egui::Ui, rect: egui::Rect, fam: &FontFamily, pal: Pal, ppp: f32, wanted: &mut Vec<Job>) {
        let spec = &fam.regular().spec;
        let painter = ui.painter().with_clip_rect(rect.shrink(1.0));
        let mut x = rect.left() + 6.0;
        let plain = |x: f32| {
            painter.text(egui::pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, &fam.name, egui::FontId::proportional(14.0), pal.text()).right()
        };
        match self.previews.get(spec) {
            Some(Preview::Ready { tex, size, readable }) => {
                if !readable {
                    x = plain(x) + 10.0;
                }
                let r = egui::Rect::from_min_size(egui::pos2(x, rect.center().y - size.y / 2.0), *size);
                painter.image(tex.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), pal.text());
            }
            Some(Preview::Failed) => {
                plain(x);
            }
            None => {
                plain(x);
                wanted.push(Job { spec: spec.clone(), names: [fam.name.clone(), fam.key.clone()], px: SAMPLE_PT * ppp });
            }
        }
        if fam.faces.len() > 1 {
            let t = format!("{}", fam.faces.len());
            let g = painter.layout_no_wrap(t, egui::FontId::proportional(11.0), pal.text_weak());
            let p = egui::pos2(rect.right() - g.size().x - 6.0, rect.center().y - g.size().y / 2.0);
            painter.rect_filled(egui::Rect::from_min_size(p, g.size()).expand2(egui::vec2(4.0, 1.0)), 6.0, pal.veil(60));
            painter.galley(p, g, pal.text_weak());
        }
    }

    /// 見えている行の見本を裏で描かせる（前のフレームの頼みは捨てる。上の行から描く）
    fn request(&mut self, ctx: &egui::Context, mut wanted: Vec<Job>) {
        let worker = self.worker.get_or_insert_with(|| spawn_worker(ctx.clone())).clone();
        wanted.reverse();
        let (m, cv) = &*worker;
        let mut s = m.lock().unwrap();
        if let Some(b) = &s.busy {
            wanted.retain(|j| &j.spec != b);
        }
        s.want = wanted;
        if !s.want.is_empty() {
            cv.notify_one();
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let Some(w) = &self.worker else { return };
        let done = std::mem::take(&mut w.0.lock().unwrap().done);
        let ppp = ctx.pixels_per_point();
        for (spec, img) in done {
            let p = match img {
                Some((img, readable)) if img.w > 0 && img.h > 0 => {
                    let ci = lemonteavideo_ui::rgba_image(img.w as usize, img.h as usize, &img.data);
                    let tex = ctx.load_texture(format!("font-sample-{spec}"), ci, egui::TextureOptions::LINEAR);
                    Preview::Ready { tex, size: egui::vec2(img.w as f32, img.h as f32) / ppp, readable }
                }
                _ => Preview::Failed,
            };
            self.previews.insert(spec, p);
        }
    }

    /// 次に開いたときに、選んでいるフォントの行まで送る（自己テスト用）
    pub fn show_current(&mut self) {
        self.scroll_to_current = true;
    }

    /// 見本を描き終えた数（自己テスト用）
    pub fn preview_count(&self) -> usize {
        self.previews.values().filter(|p| matches!(p, Preview::Ready { .. })).count()
    }
}

fn row_bg(ui: &egui::Ui, rect: egui::Rect, r: &egui::Response, selected: bool, pal: Pal) {
    if selected {
        ui.painter().rect_filled(rect, 4.0, pal.accent_fill(70));
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 4.0, pal.veil(30));
    }
}

/// 見本を描くスレッド。フォントは 1 つ描くごとに捨てる（多くのフォントを覚え続けないように）
fn spawn_worker(ctx: egui::Context) -> Arc<(Mutex<Shared>, Condvar)> {
    let shared: Arc<(Mutex<Shared>, Condvar)> = Default::default();
    let s2 = shared.clone();
    std::thread::Builder::new()
        .name("font-sample".into())
        .spawn(move || {
            let mut r = TextRenderer::default();
            loop {
                let job = {
                    let (m, cv) = &*s2;
                    let mut s = m.lock().unwrap();
                    loop {
                        if let Some(j) = s.want.pop() {
                            s.busy = Some(j.spec.clone());
                            break j;
                        }
                        s = cv.wait(s).unwrap();
                    }
                };
                let out = sample(&mut r, &job);
                r.clear();
                {
                    let mut s = s2.0.lock().unwrap();
                    s.busy = None;
                    s.done.push((job.spec, out));
                }
                ctx.request_repaint();
            }
        })
        .expect("見本のスレッド");
    shared
}

/// 名前をそのフォントで描く。日本語の名前の字がなければ英語の名前、どちらもなければ（記号のフォント）英語の名前をそのまま
fn sample(r: &mut TextRenderer, job: &Job) -> Option<(RgbaImage, bool)> {
    let text = job.names.iter().find(|n| r.covers(n, &job.spec).unwrap_or(false));
    let readable = text.is_some();
    let text = text.unwrap_or(&job.names[1]);
    let st = TextStyle { font: job.spec.clone(), size: job.px as f64, color: "#FFFFFF".into(), outline_color: String::new(), outline_width: 0.0, align: lemonteavideo_core::TextAlign::Left, line_height: 1.0, ..Default::default() };
    r.render(text, &st).ok().map(|img| (img, readable))
}

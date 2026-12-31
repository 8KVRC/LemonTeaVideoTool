//! 書き出しの画面の、曲の情報（タグ）とジャケット。曲に保存して、AI からの書き出しでも同じものを使う。

use crate::view::Cx;
use eframe::egui::{self, Color32, RichText, Sense, StrokeKind, TextureHandle, vec2};
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::ffmpeg_exe;
use lemonteavideo_song::model::{TAG_CHARS, TAGS};
use lemonteavideo_song::{Op, Song};
use lemonteavideo_sound::tags::{self, Cover, SIDE};
use lemonteavideo_ui::theme::Pal;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

const IMAGES: [&str; 9] = ["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "gif", "avif"];
/// 絵の枠の大きさ
const BOX: f32 = 148.0;
/// 前の曲から写さないもの
const OWN: [&str; 3] = ["title", "track", "comment"];

struct Art {
    size: (u32, u32),
    png: bool,
    bytes: usize,
    remade: bool,
    small: (u32, u32, Vec<u8>),
}

#[derive(Default)]
pub struct TagsUi {
    /// 書いている途中の文字（鍵 → 文字。前後の空白も、書き終わるまでは残す）
    text: BTreeMap<&'static str, String>,
    /// 今の絵のファイルと、読み込み
    path: Option<PathBuf>,
    wait: Option<Receiver<Result<Art, String>>>,
    art: Option<Result<(TextureHandle, String), String>>,
}

pub fn is_image(p: &Path) -> bool {
    p.extension().is_some_and(|e| IMAGES.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// 次の曲で使えるように覚えておく形
pub fn keep(song: &Song) -> Value {
    json!({ "tags": song.tags, "cover": song.cover.as_ref().map(|c| &c.path) })
}

/// 前の曲の情報から写すコマンド（写すものがなければ None）
fn copy(old: &Value) -> Option<Op> {
    let tags: BTreeMap<String, Option<String>> = old["tags"].as_object()?.iter().filter(|(k, _)| TAGS.iter().any(|t| t.0 == *k) && !OWN.contains(&k.as_str())).filter_map(|(k, v)| Some((k.clone(), Some(v.as_str()?.to_string())))).collect();
    let cover = old["cover"].as_str().filter(|p| crate::exists(Path::new(p))).map(|p| Some(p.to_string()));
    (!tags.is_empty() || cover.is_some()).then_some(Op::SetTags { tags, cover })
}

impl TagsUi {
    /// `name`: 曲名が空のときに書くもの、`old`: 前に書き出した曲の情報（`keep`）、`bare`: WAV に入れないか（WAV を作るときだけ）
    pub fn show(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Song, name: &str, old: Option<&Value>, bare: Option<&mut bool>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr!("曲の情報")).strong());
            ui.label(RichText::new(tr!("できるファイルに書き込みます。音楽プレーヤーに表示されます")).small().weak());
            if song.tags.is_empty()
                && song.cover.is_none()
                && let Some(op) = old.and_then(copy)
                && ui.small_button(tr!("前の曲から写す")).on_hover_text(tr!("前に書き出した曲の、アーティスト・アルバム・ジャケットなどを入れます")).clicked()
            {
                cx.doc.apply(op);
            }
            if let Some(b) = bare {
                let mut on = !*b;
                if ui.checkbox(&mut on, tr!("WAV にも入れる")).on_hover_text(tr!("外すと、音だけの WAV になります。ほかの形式には、いつも入れます")).changed() {
                    *b = !on;
                }
            }
        });
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(BOX);
                self.picture(ui, cx, song);
            });
            ui.add_space(6.0);
            egui::Grid::new("export-tags").num_columns(4).spacing(vec2(8.0, 7.0)).show(ui, |ui| {
                for (i, (key, label)) in TAGS.into_iter().enumerate() {
                    ui.label(lemonteavideo_i18n::tr(label));
                    self.field(ui, cx, song, key, name);
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        });
    }

    fn field(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Song, key: &'static str, name: &str) {
        let id = ui.make_persistent_id(("tag", key));
        let now = song.tags.get(key).cloned().unwrap_or_default();
        let text = self.text.entry(key).or_default();
        // 書いていないときは、曲のとおりに（取り消し・AI で変わったもの）
        if !ui.memory(|m| m.has_focus(id)) && *text != now {
            *text = now;
        }
        let hint = match key {
            "title" => tags::of(&Song { tags: Default::default(), ..song.clone() }, name).pop().map(|t| t.1).unwrap_or_default(),
            "track" => "1/10".into(),
            "date" => "2026".into(),
            _ => String::new(),
        };
        let r = ui.add_sized(vec2(160.0, ui.spacing().interact_size.y), egui::TextEdit::singleline(text).id(id).char_limit(TAG_CHARS / TAGS.len()).hint_text(hint));
        if r.changed() {
            cx.doc.live(&format!("tag-{key}"), vec![Op::SetTags { tags: [(key.to_string(), Some(text.clone()))].into(), cover: None }]);
        }
        if r.lost_focus() {
            cx.doc.end_drag();
        }
    }

    fn picture(&mut self, ui: &mut egui::Ui, cx: &mut Cx, song: &Song) {
        self.load(ui.ctx(), song.cover.as_ref().map(|c| Path::new(c.path.as_str())));
        let pal = Pal::of(ui);
        let (r, resp) = ui.allocate_exact_size(vec2(BOX, BOX), Sense::click());
        let q = ui.painter();
        q.rect_filled(r, 4.0, pal.gray(if resp.hovered() { 46 } else { 38 }));
        let mut info = None;
        match &self.art {
            Some(Ok((t, text))) => {
                let s = t.resolution_vec2();
                let s = s * (BOX / s.max_elem());
                q.image(t.id(), egui::Rect::from_center_size(r.center(), s), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                info = Some(text.clone());
            }
            Some(Err(_)) => _ = q.text(r.center(), egui::Align2::CENTER_CENTER, tr!("読めません"), egui::FontId::proportional(12.0), pal.err()),
            None if self.wait.is_some() => _ = q.text(r.center(), egui::Align2::CENTER_CENTER, tr!("読み込み中..."), egui::FontId::proportional(12.0), pal.text_weak()),
            None => {
                q.rect_stroke(r.shrink(6.0), 4.0, egui::Stroke::new(1.0, pal.gray(80)), StrokeKind::Inside);
                let g = q.layout(tr!("ジャケットの画像を選ぶ").into(), egui::FontId::proportional(12.0), pal.text_weak(), BOX - 28.0);
                q.galley(r.center() - g.size() * 0.5, g, pal.text_weak());
            }
        }
        let dropped = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| is_image(p)));
        let mut to = dropped;
        if resp.on_hover_text(match (&self.path, &info) { (Some(p), Some(i)) => format!("{}\n{i}", p.display()), _ => tr!("画像のファイルを落としても選べます").into() }).clicked()
            && let Some(p) = rfd::FileDialog::new().set_title(tr!("ジャケットの画像を選ぶ")).add_filter(tr!("画像"), &IMAGES).pick_file()
        {
            to = Some(p);
        }
        if let Some(p) = to {
            cx.doc.apply(Op::SetTags { tags: Default::default(), cover: Some(Some(p.to_string_lossy().into())) });
        }
        if let Some(Err(e)) = &self.art {
            ui.label(RichText::new(e).small().color(pal.err()));
        }
        if self.path.is_some() && ui.small_button(tr!("外す")).clicked() {
            cx.doc.apply(Op::SetTags { tags: Default::default(), cover: Some(None) });
        }
    }

    /// 絵を裏で読む
    fn load(&mut self, ctx: &egui::Context, now: Option<&Path>) {
        if self.path.as_deref() != now {
            (self.path, self.art, self.wait) = (now.map(Path::to_path_buf), None, None);
            if let Some(p) = self.path.clone() {
                let (tx, rx) = channel();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let ffmpeg = ffmpeg_exe::find();
                    let r = Cover::new(&ffmpeg, &p).and_then(|c| Ok(Art { size: c.size, png: c.png, bytes: c.bytes, remade: c.remade, small: c.preview(&ffmpeg, 2 * BOX as u32)? }));
                    let _ = tx.send(r);
                    ctx.request_repaint();
                });
                self.wait = Some(rx);
            }
        }
        match self.wait.as_ref().map(Receiver::try_recv) {
            Some(Ok(r)) => {
                self.art = Some(r.map(|a| {
                    let (w, h, d) = a.small;
                    let i = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &d);
                    let kind = if a.png { "PNG" } else { "JPEG" };
                    let text = format!("{} x {} / {kind} / {} KB", a.size.0, a.size.1, a.bytes.div_ceil(1024));
                    let text = if a.remade { format!("{text}\n{}", tf!("JPEG に作り直して入れます (一辺 {} まで)", SIDE)) } else { text };
                    (ctx.load_texture("cover", i, egui::TextureOptions::LINEAR), text)
                }));
                self.wait = None;
            }
            Some(Err(TryRecvError::Disconnected)) => self.wait = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_song_takes_what_is_shared() {
        let mut s = Song::default();
        assert!(copy(&keep(&s)).is_none());
        s.tags = [("title", "曲"), ("artist", "人"), ("track", "1/3"), ("album", "盤")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        let Some(Op::SetTags { tags, cover }) = copy(&keep(&s)) else { panic!() };
        assert_eq!((tags.keys().map(String::as_str).collect::<Vec<_>>(), cover), (vec!["album", "artist"], None));
        assert!(is_image(Path::new("a/B.JPG")) && !is_image(Path::new("a.wav")));
    }
}

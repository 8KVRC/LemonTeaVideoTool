//! 楽譜の書き出し: `song::score` の並びを、SVG・PDF・絵にする。
//!
//! 文字は、どの環境でも同じに見えるように、同梱のフォントの字の形（線）にして入れる。太字は、同じ形に細い縁を付けて太らせる。
//! タイ文字は同梱のフォントにないので、OS のフォントで、形づくり（声調の記号を母音に重ねるなど）を通して入れる。

use crate::Result;
use lemonteavideo_song::Song;
use lemonteavideo_song::score::{self, Align, Item, Options, Page, Seg};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

/// 描くもの
#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    Line([f32; 2], [f32; 2], f32),
    /// 塗る形。`even` なら、重なった所を抜く。`bold` は、太らせる縁の幅
    Fill { path: Vec<Seg>, even: bool, bold: f32 },
}

/// 字の形を取り出すフォント
pub struct Ink {
    data: Vec<u8>,
}

struct Pen<'a> {
    out: &'a mut Vec<Seg>,
    at: (f32, f32),
    k: f32,
    last: (f32, f32),
}

impl Pen<'_> {
    fn p(&self, x: f32, y: f32) -> (f32, f32) {
        (self.at.0 + x * self.k, self.at.1 - y * self.k)
    }
}

impl OutlineBuilder for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.last = (x, y);
        let p = self.p(x, y);
        self.out.push(Seg::M(p.0, p.1));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.last = (x, y);
        let p = self.p(x, y);
        self.out.push(Seg::L(p.0, p.1));
    }

    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let l = self.last;
        let third = |p: f32, c: f32| p + (c - p) * 2.0 / 3.0;
        self.curve_to(third(l.0, a), third(l.1, b), third(x, a), third(y, b), x, y);
    }

    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.last = (x, y);
        let (p, q, r) = (self.p(a, b), self.p(c, d), self.p(x, y));
        self.out.push(Seg::C(p.0, p.1, q.0, q.1, r.0, r.1));
    }

    fn close(&mut self) {
        self.out.push(Seg::Z);
    }
}

/// 並べた字形 1 つ: (タイ文字のフォントのものか, 字形, 右・上へのずれ, 送り)
type Glyph = (bool, GlyphId, f32, f32, f32);

/// 同梱のフォントになく、タイ文字のフォントで描く字（数字の「๑」・通貨の「฿」なども）
fn is_thai(c: char) -> bool {
    matches!(c, '\u{0e01}'..='\u{0e3a}' | '\u{0e3f}'..='\u{0e5b}')
}

/// タイ文字だけの並びを字形にする（`k` はフォントの中の長さの倍率）
fn shape_thai(font: &harfrust::Font, run: &str, k: f32, out: &mut Vec<Glyph>) {
    let mut b = harfrust::Buffer::new();
    b.push_str(run);
    b.guess_segment_properties();
    if harfrust::shape(&harfrust::ShaperFont::new(font), &mut b, harfrust::ShapeOptions::new()).is_ok() {
        out.extend(b.glyph_infos().iter().zip(b.glyph_positions()).map(|(g, p)| (true, GlyphId(g.glyph_id as u16), p.x_offset as f32 * k, p.y_offset as f32 * k, p.x_advance as f32 * k)));
    }
}

impl Ink {
    /// 同梱のフォント（配布物では exe の横の `fonts`、開発中は `assets/fonts`）。なければ Windows の日本語のフォント
    pub fn find() -> Result<Ink> {
        lemonteavideo_core::dirs::bundled_fonts()
            .map(|d| d.join(lemonteavideo_core::dirs::BUNDLED_FONT))
            .into_iter()
            .chain(["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"].map(|f| Path::new("C:\\Windows\\Fonts").join(f)))
            .find_map(|p| std::fs::read(p).ok())
            .filter(|d| Face::parse(d, 0).is_ok())
            .map(|data| Ink { data })
            .ok_or_else(|| tr!("文字のフォントが見つかりません").into())
    }

    /// ページに描くもの（文字も形にして）
    pub fn draw(&self, page: &Page) -> Vec<Draw> {
        let Ok(face) = Face::parse(&self.data, 0) else { return vec![] };
        let unit = face.units_per_em() as f32;
        // タイ文字のあるページだけ、そのフォントを読む
        let thai = page.items.iter().any(|i| matches!(i, Item::Text { text, .. } if text.contains(is_thai)));
        let thai = thai.then(|| lemonteavideo_core::dirs::thai_fonts().iter().filter_map(|p| std::fs::read(p).ok()).find(|d| Face::parse(d, 0).is_ok())).flatten();
        let thai = thai.as_ref().and_then(|d| Some((Face::parse(d, 0).ok()?, harfrust::Font::new(harfrust::font::Blob::from(d.clone()), 0)?)));
        page.items
            .iter()
            .filter_map(|i| {
                Some(match i {
                    Item::Line(a, b, w) => Draw::Line(*a, *b, *w),
                    Item::Path(v) => Draw::Fill { path: v.clone(), even: true, bold: 0.0 },
                    Item::Text { at, size, align, bold, text } => {
                        let k = size / unit;
                        let mut glyphs: Vec<Glyph> = Vec::new();
                        let mut rest = text.as_str();
                        while let Some(c) = rest.chars().next() {
                            if let Some((f, shaper)) = thai.as_ref().filter(|_| is_thai(c)) {
                                let (run, after) = rest.split_at(rest.find(|c| !is_thai(c)).unwrap_or(rest.len()));
                                shape_thai(shaper, run, size / f.units_per_em() as f32, &mut glyphs);
                                rest = after;
                                continue;
                            }
                            glyphs.extend(face.glyph_index(c).or(face.glyph_index('?')).map(|g| (false, g, 0.0, 0.0, face.glyph_hor_advance(g).unwrap_or(0) as f32 * k)));
                            rest = &rest[c.len_utf8()..];
                        }
                        let wide: f32 = glyphs.iter().map(|g| g.4).sum();
                        let mut x = at[0] - match align { Align::Left => 0.0, Align::Center => wide / 2.0, Align::Right => wide };
                        let mut path = Vec::new();
                        for (own, g, dx, up, w) in glyphs {
                            let f = thai.as_ref().filter(|_| own).map_or(&face, |t| &t.0);
                            f.outline_glyph(g, &mut Pen { out: &mut path, at: (x + dx, at[1] - up), k: size / f.units_per_em() as f32, last: (0.0, 0.0) });
                            x += w;
                        }
                        if path.is_empty() {
                            return None;
                        }
                        Draw::Fill { path, even: false, bold: if *bold { size * 0.045 } else { 0.0 } }
                    }
                })
            })
            .collect()
    }
}

fn n(v: f32) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// 1 ページの SVG（単位は pt）
pub fn svg(page: &Page, items: &[Draw]) -> String {
    let mut o = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{0}pt\" height=\"{1}pt\" viewBox=\"0 0 {0} {1}\">\n<rect width=\"{0}\" height=\"{1}\" fill=\"#fff\"/>\n", n(page.w), n(page.h));
    for i in items {
        match i {
            Draw::Line(a, b, w) => _ = writeln!(o, "<path d=\"M{} {}L{} {}\" stroke=\"#000\" stroke-width=\"{}\"/>", n(a[0]), n(a[1]), n(b[0]), n(b[1]), n(*w)),
            Draw::Fill { path, even, bold } => {
                o += "<path d=\"";
                for s in path {
                    _ = match s {
                        Seg::M(x, y) => write!(o, "M{} {}", n(*x), n(*y)),
                        Seg::L(x, y) => write!(o, "L{} {}", n(*x), n(*y)),
                        Seg::C(a, b, c, d, x, y) => write!(o, "C{} {} {} {} {} {}", n(*a), n(*b), n(*c), n(*d), n(*x), n(*y)),
                        Seg::Z => write!(o, "Z"),
                    };
                }
                o.push('"');
                if *even {
                    o += " fill-rule=\"evenodd\"";
                }
                if *bold > 0.0 {
                    _ = write!(o, " stroke=\"#000\" stroke-width=\"{}\" stroke-linejoin=\"round\"", n(*bold));
                }
                o += "/>\n";
            }
        }
    }
    o + "</svg>\n"
}

/// 全部のページの PDF
pub fn pdf(pages: &[(Page, Vec<Draw>)], title: &str) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut at: Vec<usize> = Vec::new();
    let mut add = |out: &mut Vec<u8>, body: &[u8]| {
        at.push(out.len());
        let i = at.len();
        out.extend(format!("{i} 0 obj\n").bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    };
    // 1 = 目次、2 = ページの一覧、3 = 題名など、そのあとはページと中身が交互に
    let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 4 + i * 2)).collect();
    add(&mut out, b"<</Type/Catalog/Pages 2 0 R>>");
    add(&mut out, format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len()).as_bytes());
    let hex: String = std::iter::once(0xFEFFu16).chain(title.encode_utf16()).map(|u| format!("{u:04X}")).collect();
    add(&mut out, format!("<</Title<{hex}>/Producer(LemonTea Video Tool)>>").as_bytes());
    for (i, (page, items)) in pages.iter().enumerate() {
        // 上を 0 に
        let mut c = format!("1 0 0 -1 0 {} cm\n1 j\n", n(page.h));
        for d in items {
            match d {
                Draw::Line(a, b, w) => _ = writeln!(c, "{} w {} {} m {} {} l S", n(*w), n(a[0]), n(a[1]), n(b[0]), n(b[1])),
                Draw::Fill { path, even, bold } => {
                    for s in path {
                        _ = match s {
                            Seg::M(x, y) => write!(c, "{} {} m ", n(*x), n(*y)),
                            Seg::L(x, y) => write!(c, "{} {} l ", n(*x), n(*y)),
                            Seg::C(a, b, e, f, x, y) => write!(c, "{} {} {} {} {} {} c ", n(*a), n(*b), n(*e), n(*f), n(*x), n(*y)),
                            Seg::Z => write!(c, "h "),
                        };
                    }
                    if *bold > 0.0 {
                        _ = writeln!(c, "{} w B", n(*bold));
                    } else {
                        c += if *even { "f*\n" } else { "f\n" };
                    }
                }
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        let _ = z.write_all(c.as_bytes());
        let z = z.finish().unwrap_or_default();
        add(&mut out, format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {} {}]/Resources<<>>/Contents {} 0 R>>", n(page.w), n(page.h), 5 + i * 2).as_bytes());
        let mut body = format!("<</Length {}/Filter/FlateDecode>>\nstream\n", z.len()).into_bytes();
        body.extend(z);
        body.extend(b"\nendstream");
        add(&mut out, &body);
    }
    let start = out.len();
    let count = at.len() + 1;
    let _ = write!(out, "xref\n0 {count}\n0000000000 65535 f \n");
    for a in &at {
        let _ = write!(out, "{a:010} 00000 n \n");
    }
    let _ = write!(out, "trailer\n<</Size {count}/Root 1 0 R/Info 3 0 R>>\nstartxref\n{start}\n%%EOF\n");
    out
}

/// 絵にする（`k` は 1 pt の画素数）: (幅, 高さ, RGBA)
pub fn raster(page: &Page, items: &[Draw], k: f32) -> Option<(u32, u32, Vec<u8>)> {
    use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
    let mut m = Pixmap::new((page.w * k).round().max(1.0) as u32, (page.h * k).round().max(1.0) as u32)?;
    m.fill(Color::WHITE);
    let mut ink = Paint::default();
    ink.set_color(Color::BLACK);
    let t = Transform::from_scale(k, k);
    for d in items {
        let mut b = PathBuilder::new();
        match d {
            Draw::Line(p, q, w) => {
                b.move_to(p[0], p[1]);
                b.line_to(q[0], q[1]);
                if let Some(p) = b.finish() {
                    // 細い線も、薄くなりすぎないように
                    m.stroke_path(&p, &ink, &Stroke { width: w.max(0.7 / k), ..Default::default() }, t, None);
                }
            }
            Draw::Fill { path, even, bold } => {
                for s in path {
                    match s {
                        Seg::M(x, y) => b.move_to(*x, *y),
                        Seg::L(x, y) => b.line_to(*x, *y),
                        Seg::C(p, q, r, s, x, y) => b.cubic_to(*p, *q, *r, *s, *x, *y),
                        Seg::Z => b.close(),
                    }
                }
                if let Some(p) = b.finish() {
                    m.fill_path(&p, &ink, if *even { FillRule::EvenOdd } else { FillRule::Winding }, t, None);
                    if *bold > 0.0 {
                        m.stroke_path(&p, &ink, &Stroke { width: *bold, ..Default::default() }, t, None);
                    }
                }
            }
        }
    }
    Some((m.width(), m.height(), m.take()))
}

/// 楽譜を書き出す（拡張子が pdf なら 1 つのファイル、svg ならページごと）。できたファイルを返す
pub fn save(song: &Song, o: &Options, path: &Path) -> Result<Vec<PathBuf>> {
    save_if(song, o, path, &|_| Ok(()))
}

/// `save` の、書く前に 1 つずつファイルの名前を確かめるもの
pub fn save_if(song: &Song, o: &Options, path: &Path, ok: &dyn Fn(&Path) -> Result<()>) -> Result<Vec<PathBuf>> {
    let ink = Ink::find()?;
    let pages: Vec<(Page, Vec<Draw>)> = score::pages(song, o)?.into_iter().map(|p| { let d = ink.draw(&p); (p, d) }).collect();
    let why = |p: &Path, e: std::io::Error| tf!("{} に書けません: {e}", p.display());
    match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("pdf") => {
            ok(path)?;
            std::fs::write(path, pdf(&pages, &o.title)).map_err(|e| why(path, e))?;
            Ok(vec![path.to_path_buf()])
        }
        Some("svg") => {
            let many = pages.len() > 1;
            let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let made: Vec<PathBuf> = (0..pages.len()).map(|i| if many { path.with_file_name(format!("{stem} - {}.svg", i + 1)) } else { path.to_path_buf() }).collect();
            made.iter().try_for_each(|p| ok(p))?;
            for ((p, d), to) in pages.iter().zip(&made) {
                std::fs::write(to, svg(p, d)).map_err(|e| why(to, e))?;
            }
            Ok(made)
        }
        _ => Err(tr!("楽譜は、.pdf か .svg に書き出せます").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::model::{Clip, Note, Track};
    use lemonteavideo_song::{Editor, Op, TICKS};
    use std::sync::Arc;

    fn sample(bars: i64) -> Song {
        let mut e = Editor::new(Song::default());
        let v: Vec<Note> = (0..bars * 4).map(|i| Note { lyric: Some("ら".into()), ..Note::new(i * TICKS, TICKS, 60 + (i * 5 % 13) as u8, 96) }).collect();
        e.apply(Op::AddTrack { track: Track { name: "メロディー".into(), clips: vec![Arc::new(Clip::notes(0, bars * 4 * TICKS, v))], ..Default::default() }, index: None }).unwrap();
        e.song().as_ref().clone()
    }

    /// タイ語の曲名・歌詞: 「?」にならず、声調の記号は母音の記号の上に重なる
    #[test]
    fn thai_text_is_shaped() {
        if lemonteavideo_core::dirs::thai_font().is_none() {
            return lemonteavideo_core::testsupport::skip_optional("タイ文字のフォント");
        }
        let ink = Ink::find().unwrap();
        // (形の数, 一番上, 右端)
        let look = |text: &str| {
            let page = Page { w: 200.0, h: 100.0, items: vec![Item::Text { at: [10.0, 60.0], size: 40.0, align: Align::Left, bold: false, text: text.into() }] };
            let Some(Draw::Fill { path, .. }) = ink.draw(&page).into_iter().next() else { panic!("{text}: 何も描かない") };
            let ends = || path.iter().filter_map(|s| match s { Seg::M(x, y) | Seg::L(x, y) | Seg::C(_, _, _, _, x, y) => Some((*x, *y)), Seg::Z => None });
            (path.iter().filter(|s| matches!(s, Seg::Z)).count(), ends().fold(f32::MAX, |m, p| m.min(p.1)), ends().fold(f32::MIN, |m, p| m.max(p.0)))
        };
        let (plain, vowel, both, unknown) = (look("น"), look("นี"), look("นี้"), look("?"));
        assert!(plain.0 < vowel.0 && vowel.0 < both.0, "{plain:?} {vowel:?} {both:?}");
        assert!(both.1 + 2.0 < vowel.1 && vowel.1 < plain.1, "声調が母音の上にない: {plain:?} {vowel:?} {both:?}");
        assert_ne!(plain, unknown);
        // タイの数字と通貨の記号も、別の字になる
        for c in ["๑", "฿"] {
            assert_ne!(look(c), unknown, "{c}");
        }
        // 英数字と混ざっても、続きの場所に並ぶ
        assert!(look("A นี้ B").2 > look("A นี้").2 && look("A นี้").2 > look("A").2 + 5.0);
    }

    #[test]
    fn a_score_becomes_files_and_a_picture() {
        let dir = std::env::temp_dir().join(format!("ltv-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options { title: "見本の曲".into(), ..Default::default() };
        // 1 ページなら、そのままの名前。何ページもあれば、番号を付ける
        assert_eq!(save(&sample(4), &o, &dir.join("a.svg")).unwrap(), [dir.join("a.svg")]);
        let v = save(&sample(120), &o, &dir.join("b.svg")).unwrap();
        assert!(v.len() > 1 && v[1] == dir.join("b - 2.svg") && v.iter().all(|p| p.is_file()), "{v:?}");
        let s = std::fs::read_to_string(dir.join("a.svg")).unwrap();
        assert!(s.starts_with("<svg") && s.ends_with("</svg>\n") && !s.contains("NaN") && !s.contains("<text"));
        // PDF: 目次の位置が合っていて、ページの数だけある
        let p = save(&sample(120), &o, &dir.join("c.pdf")).unwrap().remove(0);
        let d = std::fs::read(&p).unwrap();
        let text = String::from_utf8_lossy(&d);
        assert_eq!(text.matches("/Type/Page/").count(), v.len());
        let start: usize = text.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(d[start..].starts_with(b"xref"));
        let table = String::from_utf8_lossy(&d[start..]).into_owned();
        for (i, l) in table.lines().skip(3).take_while(|l| l.ends_with("n ") || l.ends_with(" n")).enumerate() {
            let at: usize = l[..10].parse().unwrap();
            assert!(d[at..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "{i}");
        }
        assert!(save(&sample(1), &o, &dir.join("d.txt")).is_err());
        // 絵: 白い紙に、黒い線
        let ink = Ink::find().unwrap();
        let page = score::pages(&sample(4), &o).unwrap().remove(0);
        let (w, h, x) = raster(&page, &ink.draw(&page), 1.0).unwrap();
        assert_eq!((w, h), (595, 842));
        let dark = x.chunks_exact(4).filter(|p| p[0] < 128).count();
        assert!((1000..60000).contains(&dark), "{dark}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

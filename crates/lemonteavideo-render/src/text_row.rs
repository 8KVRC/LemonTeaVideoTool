//! 1 行の字の並べ方（横書き）。
//!
//! ふつうの字は、1 字に 1 つの字形を、送りとカーニングで左から並べる。タイ文字だけは、形づくり（HarfBuzz の移植の harfrust）を通す:
//! 声調の記号を母音の記号の上に重ねる、「ำ」を 2 つに分けて声調を間に入れる、「ญ」「ฐ」に下の母音が付くと字の下の部分を取る、など。
//! 通さないと、声調と母音が同じ所に重なって読めない。上下に付く記号は、前の字と 1 つのまとまりにする（1 文字ずつの動き・色送りで離れない）。

use ab_glyph::{Font, FontArc, GlyphId, PxScale, ScaleFont};

/// 字 1 つの並べ方（元の文字の並びと同じ数）
pub(crate) struct Step {
    pub ch: char,
    /// 前の字との間の詰め・送り（画素）
    pub kern: f32,
    pub adv: f32,
    /// 前の字に付いて、1 つのまとまりになる（タイ文字の、上下に付く母音・声調の記号。送りは 0）
    pub joined: bool,
}

/// 描く字形 1 つ
pub(crate) struct Mark {
    /// 何番目の `Step` の字か（位置の元と、色）
    pub at: usize,
    pub id: GlyphId,
    /// その字の左端から右へ・基準の線から上へのずれ（画素）
    pub dx: f32,
    pub up: f32,
}

/// 1 行の並べ方
pub(crate) struct Row {
    pub steps: Vec<Step>,
    pub marks: Vec<Mark>,
}

/// 形づくりを通す字（タイ文字）か
pub(crate) fn needs_shaping(c: char) -> bool {
    matches!(c, '\u{0e01}'..='\u{0e3a}' | '\u{0e40}'..='\u{0e4e}')
}

/// 前の字に付いて 1 つのまとまりになる字か（タイ文字の、上下に付く母音・声調の記号と「ำ」）。横書きの、文字の動くまとまりの数を数えるときに
pub fn joins_previous(c: char) -> bool {
    matches!(c, '\u{0e31}' | '\u{0e33}'..='\u{0e3a}' | '\u{0e47}'..='\u{0e4e}')
}

/// 形づくりの部品（書体 1 つ分）
pub(crate) struct Shaper(harfrust::Font);

impl Shaper {
    /// フォントのファイルの中身と、書体の番号から
    pub fn new(bytes: Vec<u8>, index: u32) -> Option<Shaper> {
        harfrust::Font::new(harfrust::font::Blob::from(bytes), index).map(Shaper)
    }

    /// タイ文字だけの並び `run` を、`row` の後ろに足す。`scale` は、フォントの中の長さを画素にする倍率（横・縦）
    fn push(&self, run: &str, scale: [f32; 2], row: &mut Row) {
        let mut b = harfrust::Buffer::new();
        b.push_str(run);
        b.guess_segment_properties();
        let done = harfrust::shape(&harfrust::ShaperFont::new(&self.0), &mut b, harfrust::ShapeOptions::new());
        let first = row.steps.len();
        row.steps.extend(run.chars().map(|ch| Step { ch, kern: 0.0, adv: 0.0, joined: done.is_ok() }));
        if done.is_err() {
            return;
        }
        for (g, p) in b.glyph_infos().iter().zip(b.glyph_positions()) {
            // まとまりの頭の字（タイ文字はどれも 3 バイト）
            let at = first + g.cluster as usize / 3;
            let s = &mut row.steps[at];
            s.joined = false;
            row.marks.push(Mark { at, id: GlyphId(g.glyph_id as u16), dx: s.adv + p.x_offset as f32 * scale[0], up: p.y_offset as f32 * scale[1] });
            s.adv += p.x_advance as f32 * scale[0];
        }
    }
}

impl Row {
    /// `shaper` は、行にタイ文字があるときだけ渡せばよい（なければ、1 字ずつ並べる）
    pub fn new(font: &FontArc, shaper: Option<&Shaper>, scale: PxScale, line: &str) -> Row {
        let sf = font.as_scaled(scale);
        let mut row = Row { steps: Vec::with_capacity(line.len()), marks: Vec::with_capacity(line.len()) };
        let mut prev = None;
        let mut rest = line;
        while let Some(ch) = rest.chars().next() {
            if let Some(s) = shaper.filter(|_| needs_shaping(ch)) {
                let (run, after) = rest.split_at(rest.find(|c| !needs_shaping(c)).unwrap_or(rest.len()));
                s.push(run, [sf.h_scale_factor(), sf.v_scale_factor()], &mut row);
                (prev, rest) = (None, after);
                continue;
            }
            let id = font.glyph_id(ch);
            row.marks.push(Mark { at: row.steps.len(), id, dx: 0.0, up: 0.0 });
            row.steps.push(Step { ch, kern: prev.map_or(0.0, |p| sf.kern(p, id)), adv: sf.h_advance(id), joined: false });
            prev = Some(id);
            rest = &rest[ch.len_utf8()..];
        }
        row
    }

    pub fn width(&self) -> f32 {
        self.steps.iter().fold(0.0, |w, s| w + s.kern + s.adv)
    }

    /// 左端を `x` として並べたときの、字ごとの (字, 左端, 送り)
    pub fn at(&self, mut x: f32) -> Vec<(char, f32, f32)> {
        let place = |s: &Step| {
            x += s.kern;
            let left = x;
            x += s.adv;
            (s.ch, left, s.adv)
        };
        self.steps.iter().map(place).collect()
    }
}

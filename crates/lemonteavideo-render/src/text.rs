//! 文字の描画（テロップ・タイトル）。フォントを読み込み、縁取り・シャドウ付きの RGBA 画像を作る。
//! シャドウは文字と縁取りの形をずらしてぼかし（箱形のぼかしを 3 回。ほぼガウスぼかし）、後ろに敷く。
//! 画像はシャドウの分も上下左右に同じだけ広げるので、画像の中心は文字ブロックの中心のまま。

pub use crate::text_row::joins_previous;
use crate::text_row::{Row, Shaper, needs_shaping};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use anyhow::{Context, Result, bail};
use lemonteavideo_core::{TextAlign, TextStyle};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// フォントのファイルを読む（.ttc は `index` 番目の書体）
fn load_font(path: &Path, index: u32) -> Result<FontArc> {
    let bytes = std::fs::read(path).with_context(|| path.display().to_string())?;
    ab_glyph::FontVec::try_from_vec_and_index(bytes, index).map(FontArc::new).map_err(|e| anyhow::anyhow!(tf!("フォントを読めません {} ({index}): {e}", path.display())))
}

/// RGBA（ストレートアルファ、8bit）の画像。`deep` なら 16 ビット（リトルエンディアン。HDR のタイムラインの静止画）
#[derive(Clone, Debug, PartialEq)]
pub struct RgbaImage {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
    pub deep: bool,
}

/// "#RRGGBB" / "#RRGGBBAA" → RGBA
pub fn parse_color(s: &str) -> Option<[u8; 4]> {
    let h = s.trim().trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 => Some([p(0)?, p(2)?, p(4)?, 255]),
        8 => Some([p(0)?, p(2)?, p(4)?, p(6)?]),
        _ => None,
    }
}

/// 既定のフォント（あるものの最初）。どれもなければ、同梱のフォント
const DEFAULT_FONTS: &[&str] = if cfg!(windows) {
    &["YuGothB.ttc", "meiryob.ttc", "YuGothM.ttc", "meiryo.ttc", "msgothic.ttc", "arial.ttf", lemonteavideo_core::dirs::BUNDLED_FONT]
} else if cfg!(target_os = "macos") {
    &["ヒラギノ角ゴシック W6.ttc", lemonteavideo_core::dirs::BUNDLED_FONT]
} else {
    &["NotoSansCJK-Bold.ttc", lemonteavideo_core::dirs::BUNDLED_FONT]
};

/// 指定（ファイル名・絶対パス。後ろに `#番号` が付くことがある。`crate::fonts::split_spec`）のファイル
fn font_path(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        return p.exists().then(|| p.to_path_buf());
    }
    crate::fonts::locate(name)
}

/// このパソコンにそのフォントがあるか（空の指定は既定のフォントなので true）
pub fn font_available(spec: &str) -> bool {
    spec.is_empty() || font_path(crate::fonts::split_spec(spec).0).is_some()
}

/// 指定のフォントのファイルと書体の番号。このパソコンになければ既定のフォント
fn font_file(name: &str) -> Result<(PathBuf, u32)> {
    let (file, index) = crate::fonts::split_spec(name);
    if let Some(p) = Some(file).filter(|f| !f.is_empty()).and_then(font_path) {
        return Ok((p, index));
    }
    Ok((DEFAULT_FONTS.iter().find_map(|n| font_path(n)).context(tr!("既定のフォントが見つかりません"))?, 0))
}

#[derive(Default)]
pub struct TextRenderer {
    fonts: HashMap<String, FontArc>,
    /// タイ文字の形づくりの部品（タイ文字を描いたフォントの分だけ）
    shapers: HashMap<String, Option<Arc<Shaper>>>,
    /// 塗り・縁取り・2 重の縁取りの濃さ（色によらない形）。色送りで色だけが毎フレーム変わるとき、形を描き直さない
    /// （最近使ったものから `SHAPE_PX` 画素・`SHAPE_COUNT` 個まで）
    shapes: Vec<(String, Arc<Shape>)>,
    /// シャドウの濃さ（ずらしてぼかした形）。色がすべて不透明なら形だけで決まるので、色送りの毎フレームで使い回す（最後の数個）
    shadows: Vec<(String, Arc<Vec<f32>>)>,
}

/// 覚えておく文字の形の画素数の合計と個数の上限
const SHAPE_PX: usize = 24_000_000;
/// 1 字ずつ描くときは、1 コマで字の種類の数だけ使う（少ないと、次のコマで使う前に全部捨てて、毎コマ描き直しになる）
const SHAPE_COUNT: usize = 1024;

/// 文字の形（画素ごとの濃さ。`TextRenderer::shape`）
struct Shape {
    w: usize,
    h: usize,
    fill: Vec<f32>,
    /// 縁取り・2 重の縁取りの濃さ（ないときは空）
    edge: Vec<f32>,
    border: Vec<f32>,
    /// 画素ごとの行（2 行以上で行が要るときだけ。空なら 0 行目）: 塗りは一番濃く塗った字の行、縁取りは一番近い字の行
    line_of: Vec<u16>,
    /// 画素ごとの塗りの色（一部の色・色の付いた下線があるときだけ。空ならどこも文字の色）
    ink: Vec<Ink>,
}

/// 画素の塗りの色: [下の色, 上の色, 上の色の割合 (0〜65535)]。色は `Inks` の番号（0 = 文字の色）
type Ink = [u16; 3];

/// 文字の要素の色（`TextStyle::parts`）と下線の色
struct Inks {
    /// 番号 1 からの塗り
    fills: Vec<Fill>,
    /// 字ごとの塗りの番号（文字全体の中の番号の順。足りなければ 0）
    chars: Vec<u16>,
    /// 行ごとの下線の塗りの番号（空なら上の字と同じ）
    under: Vec<u16>,
}

/// 要素の塗り
#[derive(Clone, Debug, PartialEq)]
struct Fill {
    color: [u8; 4],
    grad: Option<Grad>,
}

/// 要素のグラデーション（行ごとに 1 つ。`lemonteavideo_core::TextPartGradient`）
#[derive(Clone, Debug, PartialEq)]
struct Grad {
    end: [u8; 4],
    angle: f64,
    /// くり返しの回数（0 = くり返さない）と、流れた量（何回分か）
    repeat: f64,
    shift: f64,
    /// 何番目の要素の、何行目か
    part: usize,
    line: usize,
    /// 文字ブロックの中心から (x, y) の所の割合 = `at[0] * x + at[1] * y + at[2]`（`Inks::place` で決める）
    at: [f64; 3],
}

impl Grad {
    /// 文字ブロックの中心から (x, y) の所の、終わりの色の割合。くり返しは、始まりの色から終わりの色へ行って戻るなめらかな波
    fn share(&self, x: f64, y: f64) -> f32 {
        let s = self.at[0] * x + self.at[1] * y + self.at[2];
        (if self.repeat > 0.0 { 0.5 - 0.5 * (std::f64::consts::TAU * (self.repeat * s - self.shift)).cos() } else { s }) as f32
    }
}

/// 要素のグラデーションが流れる文字か（毎フレーム色が変わるので、描いた画像を使い回さない）
pub(crate) fn flows(style: &TextStyle) -> bool {
    style.parts.iter().any(|p| (!p.ranges.is_empty() || p.underline) && p.gradient.as_ref().is_some_and(|g| g.flows()))
}

impl Inks {
    /// 書式の色。文字の色と違う所がなければ None
    fn of(text: &str, style: &TextStyle) -> Option<Inks> {
        let mut fills: Vec<Fill> = Vec::new();
        // 要素 `i` の、行 `line` の塗りの番号
        let mut id = |i: usize, line: usize| {
            let p = &style.parts[i];
            let Some(color) = parse_color(&p.color) else { return 0 };
            let grad = p.gradient.as_ref().and_then(|g| Some(Grad { end: parse_color(&g.color)?, angle: g.angle, repeat: g.repeat, shift: g.shift, part: i, line, at: [0.0; 3] }));
            let f = Fill { color, grad };
            let k = fills.iter().position(|x| *x == f).unwrap_or_else(|| {
                fills.push(f);
                fills.len() - 1
            });
            (k + 1).min(u16::MAX as usize) as u16
        };
        let mut chars: Vec<u16> = Vec::new();
        if style.parts.iter().any(|p| !p.ranges.is_empty()) {
            let lines: Vec<usize> = text.split_inclusive('\n').enumerate().flat_map(|(l, s)| std::iter::repeat_n(l, s.chars().count())).collect();
            chars = vec![0; lines.len()];
            for (i, p) in style.parts.iter().enumerate() {
                for [a, b] in &p.ranges {
                    let (mut a, end) = (*a, (*b).min(chars.len()));
                    // 行ごとに塗る
                    while a < end {
                        let next = (a..end).find(|&k| lines[k] != lines[a]).unwrap_or(end);
                        chars[a..next].fill(id(i, lines[a]));
                        a = next;
                    }
                }
            }
        }
        let lined = style.parts.iter().position(|p| p.underline).filter(|_| style.underline.is_some_and(|u| u.width > 0.0));
        let under = lined.map_or(Vec::new(), |i| (0..text.split('\n').count()).map(|l| id(i, l)).collect());
        (!fills.is_empty()).then_some(Inks { fills, chars, under })
    }

    fn at(&self, i: usize) -> u16 {
        self.chars.get(i).copied().unwrap_or(0)
    }

    fn has_gradient(&self) -> bool {
        self.fills.iter().any(|f| f.grad.is_some())
    }

    /// 要素のグラデーションの範囲を決める。`first` はこの文字の行 0 が文字全体の何行目か
    fn place(&mut self, boxes: &[PartBox], first: usize) {
        for g in self.fills.iter_mut().filter_map(|f| f.grad.as_mut()) {
            let Some(b) = boxes.iter().find(|b| (b.part, b.line) == (g.part, first + g.line)) else { continue };
            let (dy, dx) = g.angle.to_radians().sin_cos();
            let ext = (b.w * dx.abs() + b.h * dy.abs()).max(1.0);
            g.at = [dx / ext, dy / ext, 0.5 - (b.cx * dx + b.cy * dy) / ext];
        }
    }

    /// 画素 `ink`（文字ブロックの中心から `x, y`）の色。`base` はその画素の文字の色（グラデーションなら位置で変わる）
    fn px(&self, ink: Ink, base: [f32; 4], x: f64, y: f64) -> [f32; 4] {
        let of = |k: u16| match self.fills.get((k as usize).wrapping_sub(1)) {
            None => base,
            Some(Fill { color, grad: None }) => color.map(|v| v as f32),
            Some(Fill { color, grad: Some(g) }) => mix(*color, g.end, g.share(x, y)),
        };
        match ink {
            [a, b, _] if a == b => of(a),
            [a, b, t] => mix_px(of(a), of(b), t as f32 / 65535.0),
        }
    }
}

/// 文字 1 つのクリップの画像の、画素の数の上限（32K の画面いっぱいの 2 倍）
const MOST_PIXELS: i64 = 1 << 30;

/// 塗りの濃さと色を描き重ねる画像
struct Plot {
    w: usize,
    h: usize,
    /// 濃さ（行ごとに分けるときは行の数だけ）
    covs: Vec<Vec<f32>>,
    /// 今描いている行の画像の番号
    at: usize,
    /// 画素ごとの色（色を分けないときは空）と、それを決めるための全部の行の濃さ（1 枚に描くときは空）
    ink: Vec<Ink>,
    sum: Vec<f32>,
}

impl Plot {
    fn new(w: usize, h: usize, layers: usize, colored: bool) -> Plot {
        let n = w * h;
        Plot { w, h, covs: vec![vec![0f32; n]; layers], at: 0, ink: vec![[0; 3]; if colored { n } else { 0 }], sum: vec![0.0; if colored && layers > 1 { n } else { 0 }] }
    }

    /// 画素に濃さ `c`・色 `k` を重ねる（画像の外なら何もしない）
    #[inline]
    fn add(&mut self, x: i32, y: i32, c: f32, k: u16) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let i = y as usize * self.w + x as usize;
        let v = &mut self.covs[self.at][i];
        let mut before = *v;
        *v = (*v + c).min(1.0);
        if self.ink.is_empty() || c <= 0.0 {
            return;
        }
        if !self.sum.is_empty() {
            before = self.sum[i];
            self.sum[i] = (before + c).min(1.0);
        }
        // 上に重ねた色の割合。3 色以上が重なる画素は、下の 2 色の多い方だけを残す
        let s = if before <= 0.0 { 1.0 } else { (c / (before + c).min(1.0)).min(1.0) };
        let q = |v: f32| (v * 65535.0).round() as u16;
        let [a, b, t] = self.ink[i];
        let t = t as f32 / 65535.0;
        self.ink[i] = if s >= 1.0 {
            [k, k, u16::MAX]
        } else if k == b {
            [a, b, q(t * (1.0 - s) + s)]
        } else if k == a {
            [a, b, q(t * (1.0 - s))]
        } else {
            [if t >= 0.5 { b } else { a }, k, q(s)]
        };
    }

    /// 四角を塗る（画素の途中の端は、掛かっている割合の濃さ）
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, k: u16) {
        let cover = |p: i32, a: f32, b: f32| (b.min(p as f32 + 1.0) - a.max(p as f32)).clamp(0.0, 1.0);
        for y in (y0.floor() as i32).max(0)..(y1.ceil() as i32).min(self.h as i32) {
            for x in (x0.floor() as i32).max(0)..(x1.ceil() as i32).min(self.w as i32) {
                self.add(x, y, cover(x, x0, x1) * cover(y, y0, y1), k);
            }
        }
    }
}

/// 行の箱（文字ブロックの中心からの画素。`TextRenderer::line_boxes_xy`）
#[derive(Clone, Debug, PartialEq)]
pub struct LineBoxes {
    /// 行ごとの (左端, 右端, 縦の中心)。空白だけの行は幅 0
    pub lines: Vec<(f64, f64, f64)>,
    /// 行の箱の高さ（アセント〜ディセント）
    pub box_h: f64,
    /// 文字ブロックの幅・高さ
    pub block_w: f64,
    pub block_h: f64,
}

/// グラデーションの付いた要素の、1 行の中の範囲（文字ブロックの中心からの画素。`TextRenderer::part_boxes_xy`）
#[derive(Clone, Debug, PartialEq)]
pub struct PartBox {
    /// `TextStyle::parts` の何番目か
    pub part: usize,
    pub line: usize,
    /// 中心と大きさ
    pub cx: f64,
    pub cy: f64,
    pub w: f64,
    pub h: f64,
}

/// 文字を描くときの色・形の変え方（文字の色送り・グラデーション・2 重の縁取り。`crate::textfx::paint` で作る）。
/// 大きさ・位置は描く画像の画素（文字ブロックの中心から。`scale` で倍率を掛ける）。描いた画像の鍵に入れる（`Debug`）
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TextPaint {
    /// 描く画像の中心の、文字ブロックの中心からのずれ（まとまりを 1 つずつ描くときはまとまりの中心。文字全体なら 0）
    pub origin: (f64, f64),
    /// 画像の行 0 が文字全体の何行目か（まとまりは 1 行）
    pub line_base: usize,
    /// 行の箱（文字全体）
    pub boxes: Option<LineBoxes>,
    /// 色送り: 行ごとの塗り替えの境の x（これより左が塗り替わる。全部なら +inf、まだなら -inf）・境のぼかし（画素）・塗りの色・縁取りの色
    pub wipe: Vec<f64>,
    pub wipe_feather: f64,
    pub wipe_fill: Option<[u8; 4]>,
    pub wipe_edge: Option<[u8; 4]>,
    /// 色送りを右から（境より右を塗り替える）
    pub wipe_rev: bool,
    /// グラデーション: 塗り・縁取りの (始まり, 終わり) の色・向き（度。0 = 左 → 右、90 = 上 → 下）・行ごとか
    pub grad_fill: Option<([u8; 4], [u8; 4])>,
    pub grad_edge: Option<([u8; 4], [u8; 4])>,
    pub grad_angle: f64,
    pub grad_lines: bool,
    /// 2 重の縁取り: 太さ（画素。縁取りの外側）・色
    pub border: f64,
    pub border_color: [u8; 4],
    /// 2 重の縁取りだけを描く（塗りの形ごと 2 重の縁取りの色）。まとまりごとに描くとき、先に全部のまとまりのこれを描き、
    /// あとから 2 重の縁取りなしの塗り・縁取りを重ねる（後のまとまりの 2 重の縁取りが前のまとまりの塗りに重ならない）
    pub ring: bool,
    /// 塗りの色をこの色へ混ぜる割合（0〜1。文字のアニメーションの動きの頭の色。1/32 に丸めて画像を使い回す）
    pub tint: Option<([u8; 4], f32)>,
    /// 16 ビットで描く（HDR のタイムライン。色は PQ・HLG の値なので、8 ビットではグラデーション・色送りのぼかしが段になる。
    /// `crate::hdr::text_paint` が付ける）。色を混ぜないとき（単色・2 重の縁取りだけ）は 8 ビットのまま
    pub deep: bool,
    /// 縦書き: 行の箱は列の (上端, 下端, 横の中心)、色送りは上から下へ（右からは下から上へ）進む
    pub vertical: bool,
    /// まとまりを 1 つずつ描くときの下線の、字の前・後ろに延ばす長さ（画素。隣のまとまりの下線とつなげる。空白の分も）
    pub join: Option<[f64; 2]>,
    /// まとまりを 1 つずつ描くときの、文字全体の中での要素のグラデーションの範囲（空なら、描く文字だけで決める）
    pub parts: Vec<PartBox>,
}

impl TextPaint {
    /// 大きさ（位置・行の箱・ぼかし・太さ）を `k` 倍にする（文字を `k` 倍の大きさで描くとき）
    pub fn scale(&mut self, k: f64) {
        self.origin = (self.origin.0 * k, self.origin.1 * k);
        if let Some(b) = &mut self.boxes {
            for l in &mut b.lines {
                *l = (l.0 * k, l.1 * k, l.2 * k);
            }
            b.box_h *= k;
            b.block_w *= k;
            b.block_h *= k;
        }
        for x in &mut self.wipe {
            *x *= k;
        }
        self.wipe_feather *= k;
        self.border *= k;
        if let Some(j) = &mut self.join {
            *j = j.map(|v| v * k);
        }
        for b in &mut self.parts {
            *b = PartBox { cx: b.cx * k, cy: b.cy * k, w: b.w * k, h: b.h * k, ..*b };
        }
    }

    /// 色送りの境が、この画像の中の途中にあるか（毎フレーム変わる画像。`Sources` の長く覚える方には入れない）
    pub fn is_live(&self) -> bool {
        (self.wipe_fill.is_some() || self.wipe_edge.is_some()) && self.wipe.iter().any(|x| x.is_finite())
    }

    /// まとまり（行 `line`・中心 `cx, cy`・行の向きの長さ `width`（縦書きは高さ））を 1 つで描くときの色の変え方: 行の箱をその行だけにし、
    /// 色送りの境がまとまりの外なら全部 / なしにまとめる（同じ見た目のまとまりの画像を使い回せる）
    pub fn for_unit(&self, line: usize, cx: f64, cy: f64, width: f64) -> TextPaint {
        let mut p = self.clone();
        p.origin = (cx, cy);
        p.line_base = line;
        if let Some(b) = &mut p.boxes {
            b.lines = b.lines.get(line).cloned().into_iter().collect();
        }
        let c = if self.vertical { cy } else { cx };
        p.wipe = self.wipe.get(line).map(|&x| collapse_wipe(x, c - width / 2.0, c + width / 2.0, self.wipe_feather, self.wipe_rev)).into_iter().collect();
        p.drop_place();
        p
    }

    /// 位置で見た目が変わらない (グラデーションがなく、色送りの境がまとまりの外) なら、位置を鍵に入れない (同じ字の画像を使い回す)
    pub fn drop_place(&mut self) {
        if self.grad_fill.is_some() || self.grad_edge.is_some() {
            return;
        }
        self.boxes = None;
        if self.parts.is_empty() && self.wipe.iter().all(|x| !x.is_finite()) {
            self.origin = (0.0, 0.0);
            self.line_base = 0;
        }
    }

    /// 画素ごとの行が要るか（行ごとの色送り・行ごとのグラデーション）
    fn needs_lines(&self) -> bool {
        (self.wipe_fill.is_some() || self.wipe_edge.is_some()) && !self.wipe.is_empty() || (self.grad_fill.is_some() || self.grad_edge.is_some()) && self.grad_lines
    }

    /// 色がすべて不透明か（不透明なら、描いた文字の不透明度は形だけで決まる）
    fn opaque(&self) -> bool {
        let pair = |g: Option<([u8; 4], [u8; 4])>| g.is_none_or(|(a, b)| a[3] == 255 && b[3] == 255);
        self.wipe_fill.is_none_or(|c| c[3] == 255) && self.wipe_edge.is_none_or(|c| c[3] == 255) && self.tint.is_none_or(|(c, _)| c[3] == 255) && pair(self.grad_fill) && pair(self.grad_edge) && (self.border <= 0.0 || self.border_color[3] == 255)
    }
}

/// 色送りの境 `x` が範囲 [a, b] の外（ぼかしの幅も含めて）なら、全部塗り替わる (+inf)・まだ (-inf) にまとめる。
/// `rev`（右から）は境より右が塗り替わる
pub fn collapse_wipe(x: f64, a: f64, b: f64, feather: f64, rev: bool) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = feather.max(0.0) / 2.0 + 1.0;
    let (all, none) = if rev { (x <= a - f, x >= b + f) } else { (x >= b + f, x <= a - f) };
    if all {
        f64::INFINITY
    } else if none {
        f64::NEG_INFINITY
    } else {
        x
    }
}

/// 2 つの色を `t`（0〜1）で混ぜる
fn mix(a: [u8; 4], b: [u8; 4], t: f32) -> [f32; 4] {
    mix_f(a.map(|v| v as f32), b, t)
}

/// 色（0〜255 の小数）を色 `b` へ `t`（0〜1）だけ混ぜる。不透明度を掛けた値で混ぜる（透明な端の色に引っ張られない）
fn mix_f(a: [f32; 4], b: [u8; 4], t: f32) -> [f32; 4] {
    mix_px(a, b.map(|v| v as f32), t)
}

fn mix_px(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    let (aa, ba) = (a[3] / 255.0, b[3] / 255.0);
    let al = aa + (ba - aa) * t;
    if al <= 0.0 {
        return [a[0], a[1], a[2], 0.0];
    }
    let mut o = [0f32; 4];
    for k in 0..3 {
        o[k] = (a[k] * aa + (b[k] * ba - a[k] * aa) * t) / al;
    }
    o[3] = al * 255.0;
    o
}

impl TextRenderer {
    /// フォントを読む。そのフォントがこのパソコンにないときは既定のフォントで描く
    /// （別のパソコンで作ったプロジェクトでも文字が消えない。インスペクターに「この PC にありません」と出す）
    fn font(&mut self, name: &str) -> Result<FontArc> {
        if let Some(f) = self.fonts.get(name) {
            return Ok(f.clone());
        }
        let (path, index) = font_file(name)?;
        let font = load_font(&path, index)?;
        self.fonts.insert(name.to_string(), font.clone());
        Ok(font)
    }

    /// `text` にタイ文字があれば、そのフォントの形づくりの部品
    fn shaper(&mut self, name: &str, text: &str) -> Option<Arc<Shaper>> {
        if !text.contains(needs_shaping) {
            return None;
        }
        if !self.shapers.contains_key(name) {
            let made = font_file(name).ok().and_then(|(path, index)| Shaper::new(std::fs::read(path).ok()?, index)).map(Arc::new);
            self.shapers.insert(name.to_string(), made);
        }
        self.shapers.get(name).cloned().flatten()
    }

    /// 読み込んだフォントを捨てる（たくさんのフォントの見本を描くとき、覚えすぎないように）
    pub fn clear(&mut self) {
        self.fonts.clear();
        self.shapers.clear();
    }

    /// そのフォントに、文字（空白以外）の字形がすべてあるか
    pub fn covers(&mut self, text: &str, font: &str) -> Result<bool> {
        let f = self.font(font)?;
        Ok(text.chars().filter(|c| !c.is_whitespace()).all(|c| f.glyph_id(c).0 != 0))
    }

    /// フォントの指定の候補 `specs` のうち、文字の字形がすべてある最初のもの。どれにもなければ先頭。見えない字と壊れた字 (U+FFFD) は数えない
    pub fn covering(&mut self, text: &str, specs: &[String]) -> String {
        let text: String = text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{fffd}')).collect();
        let hit = specs.iter().find(|s| self.covers(&text, s).unwrap_or(false));
        hit.or(specs.first()).cloned().unwrap_or_default()
    }

    /// 描いたときの画像の大きさ（幅, 高さ。縁取りを含む）。描かずに求めるので速い（`render` の画像と同じ大きさ）
    pub fn measure(&mut self, text: &str, style: &TextStyle) -> Result<(u32, u32)> {
        let l = self.layout(text, style)?;
        Ok((l.w as u32, l.h as u32))
    }

    /// 表示比率 `xy` を掛けて描いたときの画像の大きさ
    pub fn measure_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<(u32, u32)> {
        let l = self.layout_xy(text, style, xy)?;
        Ok((l.w as u32, l.h as u32))
    }

    /// 文字の並べ方（行ごとの幅と画像の大きさ）
    fn layout(&mut self, text: &str, style: &TextStyle) -> Result<Layout> {
        self.layout_xy(text, style, [1.0, 1.0])
    }

    fn layout_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<Layout> {
        self.layout_pad(text, style, xy, 0.0)
    }

    /// 行の箱（文字ブロックの中心からの画素。表示比率 `xy` を掛けた形）。グラデーション・色送りの範囲に使う。
    /// 横は行の頭・終わりの空白を除いた字の送りの範囲（空白だけの行は幅 0。色送りが空白で止まって見えないように）
    pub fn line_boxes_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<LineBoxes> {
        let Layout { font, scale, line_h, lines, rows, widths, block_w, vert, .. } = self.layout_xy(text, style, xy)?;
        if let Some(v) = vert {
            return Ok(v.line_boxes());
        }
        let sf = font.as_scaled(scale);
        let box_h = sf.ascent() - sf.descent();
        let block_h = line_h * (lines.len() as f32 - 1.0) + box_h;
        let out = (0..lines.len())
            .map(|li| {
                let x0 = match style.align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => (block_w as f32 - widths[li]) / 2.0,
                    TextAlign::Right => block_w as f32 - widths[li],
                } - block_w as f32 / 2.0;
                let cy = line_h * li as f32 + box_h / 2.0 - block_h / 2.0;
                // 空白でない字の左端と右端
                let (mut a, mut b) = (f32::MAX, f32::MIN);
                for (ch, x, adv) in rows[li].at(0.0) {
                    if !ch.is_whitespace() {
                        a = a.min(x);
                        b = b.max(x + adv);
                    }
                }
                if a > b {
                    let c = x0 + widths[li] / 2.0;
                    return (c as f64, c as f64, cy as f64);
                }
                ((x0 + a) as f64, (x0 + b) as f64, cy as f64)
            })
            .collect();
        Ok(LineBoxes { lines: out, box_h: box_h as f64, block_w: block_w as f64, block_h: block_h as f64 })
    }

    /// グラデーションの付いた要素（`TextPart::gradient`）の範囲。行ごとに、行の向きはその行にある要素の字（空白を除く。下線も要素の色なら下線も）の
    /// 端から端まで、もう一方は行の箱（縦書きは列の太さ）。くり返すグラデーションは、どの要素・どの行でも文字全体（要素どうし・行どうしで模様がつながる）
    pub fn part_boxes_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<Vec<PartBox>> {
        if style.parts.iter().all(|p| p.gradient.is_none()) {
            return Ok(Vec::new());
        }
        let LineBoxes { lines, box_h, .. } = self.line_boxes_xy(text, style, xy)?;
        let chars = self.units_xy(text, style, 0, xy)?;
        let mut out = Vec::new();
        // 文字全体の、行の向き・もう一方の (端, 端)
        let filled = || lines.iter().filter(|l| l.1 > l.0);
        let (a, b) = filled().fold((f64::MAX, f64::MIN), |m, l| (m.0.min(l.0), m.1.max(l.1)));
        let (c, d) = filled().fold((f64::MAX, f64::MIN), |m, l| (m.0.min(l.2 - box_h / 2.0), m.1.max(l.2 + box_h / 2.0)));
        for (part, p) in style.parts.iter().enumerate().filter(|(_, p)| p.gradient.is_some()) {
            if p.gradient.as_ref().is_some_and(|g| g.repeat > 0.0) {
                let (cx, cy, w, h) = ((a + b) / 2.0, (c + d) / 2.0, b - a, d - c);
                if b > a {
                    out.extend((0..lines.len()).map(|line| if style.vertical { PartBox { part, line, cx: cy, cy: cx, w: h, h: w } } else { PartBox { part, line, cx, cy, w, h } }));
                }
                continue;
            }
            let lined = p.underline && style.underline.is_some_and(|u| u.width > 0.0);
            let mut spans: Vec<Option<(f64, f64)>> = lines.iter().map(|l| (lined && l.1 > l.0).then_some((l.0, l.1))).collect();
            for u in chars.iter().filter(|u| p.ranges.iter().any(|[a, b]| (*a..*b).contains(&u.start))) {
                let c = if style.vertical { u.cy } else { u.cx };
                let (a, b) = (c - u.len / 2.0, c + u.len / 2.0);
                spans[u.line] = Some(spans[u.line].map_or((a, b), |s| (s.0.min(a), s.1.max(b))));
            }
            for (line, s) in spans.into_iter().enumerate() {
                let Some((a, b)) = s else { continue };
                let (along, across) = ((a + b) / 2.0, lines[line].2);
                out.push(if style.vertical { PartBox { part, line, cx: across, cy: along, w: box_h, h: b - a } } else { PartBox { part, line, cx: along, cy: across, w: b - a, h: box_h } });
            }
        }
        Ok(out)
    }

    /// 表示比率 `xy`（[横, 縦]）を掛けた並べ方: 文字（グリフ）の輪郭を横 `xy[0]`・縦 `xy[1]` 倍の形にして描く
    /// （描いた画像を引き伸ばさないので、極端に伸ばし・つぶしても輪郭がにじまない）。行間も縦の倍率、縁取りの太さは 2 つの倍率の相乗平均
    /// `extra` は 2 重の縁取り・下線を延ばす分、上下左右に足す余白（画素。中心は変わらない）
    fn layout_pad(&mut self, text: &str, style: &TextStyle, xy: [f64; 2], extra: f64) -> Result<Layout> {
        if !(style.size > 0.0) {
            bail!(tr!("文字サイズは正にしてください"));
        }
        let (kx, ky) = (xy[0].max(1e-4) as f32, xy[1].max(1e-4) as f32);
        let font = self.font(&style.font)?;
        let scale = PxScale { x: style.size as f32 * kx, y: style.size as f32 * ky };
        let sf = font.as_scaled(scale);
        let ow = (style.outline_width.max(0.0) as f32) * (kx * ky).sqrt();
        // シャドウの広がり（ぼかしの範囲 + ずれ）も上下左右に同じだけ足す（画像の中心が文字ブロックの中心のままになるように）
        let shadow = style.shadow.as_ref().map(|s| (shadow_radius(s.blur) * 3) as f64 + s.distance.abs()).unwrap_or(0.0);
        // 文字ブロックの外（横書きは下、縦書きは右。距離が負なら反対側も）にはみ出す下線の分
        let under = style.underline.as_ref().filter(|u| u.width > 0.0).map_or(0.0, |u| {
            let (a, b) = under_edges(u, kx, ky, style);
            let (before, after) = if style.vertical { (style.size as f32 * kx / 2.0, style.size as f32 * kx / 2.0) } else { (sf.ascent(), -sf.descent()) };
            (b - after).max(-a - before).max(0.0)
        });
        let pad = (ow.ceil() as f64 + 2.0 + shadow.ceil() + extra.max(0.0).ceil() + under.ceil() as f64).min(1e9) as i32;
        // 画像の大きさ。値の打ち間違いなどで、とても大きくなるときは描かない（メモリーが足りなくなって、アプリごと落ちないように）
        let size = |bw: i32, bh: i32| -> Result<(usize, usize)> {
            let (w, h) = ((bw as i64 + pad as i64 * 2).max(1), (bh as i64 + pad as i64 * 2).max(1));
            if w.saturating_mul(h) > MOST_PIXELS {
                bail!(tr!("文字が大きすぎて描けません (文字サイズ・縁取り・シャドウの大きさを確かめてください)"));
            }
            Ok((w as usize, h as usize))
        };
        let line_h = style.size as f32 * ky * style.line_height as f32;
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        if style.vertical {
            // 縦書き: 列の間隔は横の大きさ × 行間
            let pitch = style.size as f32 * kx * style.line_height as f32;
            let v = vertical_layout(&font, style, kx, ky, &lines, pitch);
            let (bw, bh) = (v.block_w.ceil() as i32, v.block_h.ceil() as i32);
            let (w, h) = size(bw, bh)?;
            let widths = v.cols.iter().map(|c| c.last().map_or(0.0, |g| g.y0 + g.adv) - c.first().map_or(0.0, |g| g.y0)).collect();
            return Ok(Layout { font, scale, ow, pad, line_h: pitch, lines, rows: Vec::new(), widths, block_w: bw, w, h, vert: Some(v) });
        }
        let shaper = self.shaper(&style.font, text);
        let rows: Vec<Row> = lines.iter().map(|l| Row::new(&font, shaper.as_deref(), scale, l)).collect();
        let widths: Vec<f32> = rows.iter().map(Row::width).collect();
        let block_w = widths.iter().cloned().fold(0.0, f32::max).ceil() as i32;
        let block_h = (line_h * (lines.len() as f32 - 1.0) + sf.ascent() - sf.descent()).ceil() as i32;
        let (w, h) = size(block_w, block_h)?;
        Ok(Layout { font, scale, ow, pad, line_h, lines, rows, widths, block_w, w, h, vert: None })
    }

    /// 文字のまとまり（1 文字 / 単語 / 行。`kind` が 0 / 1 / 2）ごとの、文字ブロックの中心からのまとまりの中心のずれ（画素）。
    /// 空白だけのまとまりは入れない。まとまりを 1 つずつ `render` すると、画像の中心がまとまりの中心になる（文字のアニメーション・パス）
    pub fn units(&mut self, text: &str, style: &TextStyle, kind: u32) -> Result<Vec<TextUnit>> {
        self.units_xy(text, style, kind, [1.0, 1.0])
    }

    /// 表示比率 `xy` を掛けたときのまとまり（`render_xy` で描くまとまりの画像に合う）
    pub fn units_xy(&mut self, text: &str, style: &TextStyle, kind: u32, xy: [f64; 2]) -> Result<Vec<TextUnit>> {
        let Layout { font, scale, line_h, lines, rows, widths, block_w, vert, .. } = self.layout_xy(text, style, xy)?;
        if let Some(v) = vert {
            return Ok(v.units(kind));
        }
        let sf = font.as_scaled(scale);
        let block_h = line_h * (lines.len() as f32 - 1.0) + sf.ascent() - sf.descent();
        let mut out = Vec::new();
        let mut index = 0;
        // 行の頭の字の、文字全体の中の番号
        let mut first = 0;
        for (li, l) in lines.iter().enumerate() {
            let x0 = match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (block_w as f32 - widths[li]) / 2.0,
                TextAlign::Right => block_w as f32 - widths[li],
            };
            let cy = line_h * li as f32 + (sf.ascent() - sf.descent()) / 2.0 - block_h / 2.0;
            // 文字ごとの左端と送り
            let xs = rows[li].at(0.0);
            let mut push = |s: String, start: usize, a: f32, b: f32, out: &mut Vec<TextUnit>| {
                if s.trim().is_empty() {
                    return;
                }
                out.push(TextUnit { text: s, cx: (x0 + (a + b) / 2.0 - block_w as f32 / 2.0) as f64, cy: cy as f64, line: li, index, start: first + start, len: (b - a) as f64 });
                index += 1;
            };
            match kind {
                0 => {
                    for (i, (ch, a, adv)) in xs.iter().enumerate().filter(|(i, _)| !rows[li].steps[*i].joined) {
                        // 上下に付く記号（タイ文字）は、付く字と一緒に
                        let marks = rows[li].steps[i + 1..].iter().take_while(|s| s.joined).map(|s| s.ch);
                        push(std::iter::once(*ch).chain(marks).collect(), i, *a, a + adv, &mut out);
                    }
                }
                1 => {
                    let mut cur = String::new();
                    let (mut a, mut b, mut start) = (0.0, 0.0, 0);
                    for (i, (ch, x, adv)) in xs.iter().enumerate() {
                        if ch.is_whitespace() {
                            push(std::mem::take(&mut cur), start, a, b, &mut out);
                            continue;
                        }
                        if cur.is_empty() {
                            (a, start) = (*x, i);
                        }
                        cur.push(*ch);
                        b = x + adv;
                    }
                    push(cur, start, a, b, &mut out);
                }
                _ => push(l.clone(), 0, 0.0, widths[li], &mut out),
            }
            first += xs.len() + 1;
        }
        Ok(out)
    }

    /// 行ごとの、まとまり（1 文字 / 単語。`kind` が 0 / 1）の (左端, 右端)（文字ブロックの中心からの画素。空白は入れない）。
    /// 色送りを 1 文字ずつ・単語ずつ進めるときの区切り
    pub fn unit_spans_xy(&mut self, text: &str, style: &TextStyle, kind: u32, xy: [f64; 2]) -> Result<Vec<Vec<(f64, f64)>>> {
        let Layout { rows, widths, block_w, vert, .. } = self.layout_xy(text, style, xy)?;
        if let Some(v) = vert {
            return Ok(v.spans(kind));
        }
        let mut out = Vec::with_capacity(rows.len());
        for (li, row) in rows.iter().enumerate() {
            let x0 = match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (block_w as f32 - widths[li]) / 2.0,
                TextAlign::Right => block_w as f32 - widths[li],
            } - block_w as f32 / 2.0;
            let mut spans: Vec<(f64, f64)> = Vec::new();
            let mut in_word = false;
            for ((ch, x, adv), s) in row.at(0.0).into_iter().zip(&row.steps) {
                if ch.is_whitespace() {
                    in_word = false;
                } else if kind == 1 && in_word {
                    if let Some(last) = spans.last_mut() {
                        last.1 = (x0 + x + adv) as f64;
                    }
                } else if !s.joined {
                    spans.push(((x0 + x) as f64, (x0 + x + adv) as f64));
                    in_word = true;
                }
            }
            out.push(spans);
        }
        Ok(out)
    }

    /// 見た目の中心のずれ（出力の画素。表示比率 `xy` を掛けた形）: 画像の中心（行の高さの真ん中）から見て、塗りの字の輪郭の
    /// 上端〜下端（全部の行）の真ん中が上にいくつあるか。見た目で真ん中に置くには、画像をこの分だけ下へずらす。字がなければ 0。
    /// 文章全体と書式だけで決まる（文字のアニメーションの途中の形によらないので、ちらつかない）
    pub fn ink_offset_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<f64> {
        let Layout { font, scale, pad, line_h, rows, h, vert, .. } = self.layout_xy(text, style, xy)?;
        // 縦書きは字の箱 (1 全角) で並べるので、見た目の中心と箱の中心は同じとする
        if vert.is_some() {
            return Ok(0.0);
        }
        let sf = font.as_scaled(scale);
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        for (li, row) in rows.iter().enumerate() {
            let baseline = pad as f32 + sf.ascent() + line_h * li as f32;
            for m in &row.marks {
                let glyph = m.id.with_scale_and_position(scale, ab_glyph::point(0.0, baseline - m.up));
                if let Some(o) = font.outline_glyph(glyph) {
                    let b = o.px_bounds();
                    top = top.min(b.min.y);
                    bottom = bottom.max(b.max.y);
                }
            }
        }
        if top > bottom {
            return Ok(0.0);
        }
        Ok((h as f32 / 2.0 - (top + bottom) / 2.0) as f64)
    }

    /// 文字を縁取り付きで描画する。画像の中心が文字ブロックの中心。
    pub fn render(&mut self, text: &str, style: &TextStyle) -> Result<RgbaImage> {
        self.render_xy(text, style, [1.0, 1.0])
    }

    /// 表示比率 `xy`（[横, 縦]）を掛けた形で描く（`layout_xy`）
    pub fn render_xy(&mut self, text: &str, style: &TextStyle, xy: [f64; 2]) -> Result<RgbaImage> {
        self.render_painted(text, style, xy, None)
    }

    /// 文字の形（塗り・縁取り・2 重の縁取りの濃さ）と、それを覚える鍵。同じ形は使い回す（色送りは色だけが変わる）。
    /// `need_lines` なら画素ごとの行も求める（2 行以上のとき）。`join` は `TextPaint::join`
    fn shape(&mut self, text: &str, style: &TextStyle, xy: [f64; 2], border: f64, need_lines: bool, join: Option<[f64; 2]>) -> Result<(String, Arc<Shape>)> {
        let mut key = format!("{text}\u{0}{}\u{0}{}\u{0}{}\u{0}{:?}\u{0}{}\u{0}{:?}\u{0}{xy:?}\u{0}{border}\u{0}{need_lines}\u{0}{}", style.font, style.size, style.outline_width, style.align, style.line_height, style.shadow.as_ref().map(|s| (s.blur, s.distance)), style.vertical);
        let under = style.underline.as_ref().filter(|u| u.width > 0.0);
        if let Some(u) = under {
            key += &format!("\u{0}{}/{}/{join:?}", u.width, u.gap);
        }
        let inks = Inks::of(text, style);
        if let Some(k) = &inks {
            key += &format!("\u{0}{:?}/{:?}", k.chars, k.under);
        }
        if let Some(i) = self.shapes.iter().position(|(k, _)| *k == key) {
            // 最近使ったものを後ろへ（古いものから捨てる）
            let e = self.shapes.remove(i);
            let sh = e.1.clone();
            self.shapes.push(e);
            return Ok((key, sh));
        }
        let join = under.and(join).unwrap_or([0.0; 2]).map(|v| v.max(0.0) as f32);
        let Layout { font, scale, ow, pad, line_h, lines, rows, widths, block_w, w, h, vert } = self.layout_pad(text, style, xy, border + join[0].max(join[1]) as f64)?;
        let sf = font.as_scaled(scale);
        let (kx, ky) = (xy[0].max(1e-4) as f32, xy[1].max(1e-4) as f32);
        // 行ごとに塗りの濃さを描く（行が要らなければ全部を 1 枚に）
        let per_line = need_lines && lines.len() > 1;
        let mut plot = Plot::new(w, h, if per_line { lines.len() } else { 1 }, inks.is_some());
        let ink = |i: usize| inks.as_ref().map_or(0, |k| k.at(i));
        // 行の頭の字の、文字全体の中の番号
        let mut first = 0;
        for (li, col) in vert.iter().flat_map(|v| v.cols.iter()).enumerate() {
            plot.at = if per_line { li } else { 0 };
            if let Some(u) = under {
                let (a, b) = under_edges(u, kx, ky, style);
                let cx = pad as f32 + col.first().map_or(0.0, |g| g.cx);
                for (y0, y1, k) in under_runs(col.iter().map(|g| (g.ch, g.y0, g.adv)), (li, first), inks.as_ref(), join) {
                    plot.rect(cx + a, pad as f32 + y0, cx + b, pad as f32 + y1, k);
                }
            }
            for (i, g) in col.iter().enumerate() {
                let k = ink(first + i);
                draw_vglyph(&font, g, style.size as f32, kx, ky, pad as f32, &mut |x, y, c| plot.add(x, y, c, k));
            }
            first += col.len() + 1;
        }
        for (li, row) in rows.iter().enumerate() {
            plot.at = if per_line { li } else { 0 };
            let x0 = match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (block_w as f32 - widths[li]) / 2.0,
                TextAlign::Right => block_w as f32 - widths[li],
            } + pad as f32;
            let baseline = pad as f32 + sf.ascent() + line_h * li as f32;
            // 字ごとの (字, 左端, 送り)
            let glyphs = row.at(x0);
            // 下線を先に引き、字を上に重ねる（下線に掛かる g・y などの字の色が隠れない）
            if let Some(u) = under {
                let (a, b) = under_edges(u, kx, ky, style);
                for (x0, x1, k) in under_runs(glyphs.iter().copied(), (li, first), inks.as_ref(), join) {
                    plot.rect(x0, baseline + a, x1, baseline + b, k);
                }
            }
            for m in &row.marks {
                let k = ink(first + m.at);
                if let Some(o) = font.outline_glyph(m.id.with_scale_and_position(scale, ab_glyph::point(glyphs[m.at].1 + m.dx, baseline - m.up))) {
                    let b = o.px_bounds();
                    o.draw(|gx, gy, c| plot.add(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, c, k));
                }
            }
            first += glyphs.len() + 1;
        }
        let Plot { mut covs, ink, .. } = plot;
        let cov: Vec<f32> = if per_line { (0..w * h).map(|i| covs.iter().map(|c| c[i]).sum::<f32>().min(1.0)).collect() } else { covs.pop().unwrap_or_default() };
        // 縁取り: 塗りの範囲を円形に広げる。塗りの画素からの距離（ユークリッド距離変換）で決める。
        // 画素数に比例する手間なので、大きな文字・太い縁取りでも速い（前は画素ごとに半径の 2 乗の範囲を見ていた）。
        // 2 重の縁取りは同じ距離で、縁取りの外側まで広げる。行が要るときは行ごとの距離の一番近い行を、その画素の行にする
        let bw = border.max(0.0) as f32;
        let spread = ow > 0.0 || bw > 0.0;
        let dists: Vec<Vec<f32>> = if !spread {
            Vec::new()
        } else if per_line {
            covs.iter().map(|c| distance_field(c, w, h)).collect()
        } else {
            vec![distance_field(&cov, w, h)]
        };
        let d: Vec<f32> = match dists.len() {
            0 => Vec::new(),
            1 => dists[0].clone(),
            _ => (0..w * h).map(|i| dists.iter().map(|d| d[i]).fold(f32::MAX, f32::min)).collect(),
        };
        let at = |r: f32| -> Vec<f32> { d.iter().zip(&cov).map(|(&d, &c)| (r + 0.5 - d).clamp(0.0, 1.0).max(c)).collect() };
        let edge = if ow > 0.0 { at(ow) } else { Vec::new() };
        let outer = if bw > 0.0 { at(ow + bw) } else { Vec::new() };
        let line_of: Vec<u16> = if per_line {
            (0..w * h)
                .map(|i| {
                    let best = (0..covs.len()).max_by(|&a, &b| covs[a][i].total_cmp(&covs[b][i])).unwrap_or(0);
                    if covs[best][i] > 0.0 || dists.len() < 2 {
                        best as u16
                    } else {
                        (0..dists.len()).min_by(|&a, &b| dists[a][i].total_cmp(&dists[b][i])).unwrap_or(0) as u16
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let sh = Arc::new(Shape { w, h, fill: cov, edge, border: outer, line_of, ink });
        self.shapes.push((key.clone(), sh.clone()));
        // 画素数・個数の上限を超えたら古いものから捨てる（入れたばかりのものは残す）
        while self.shapes.len() > 1 && (self.shapes.len() > SHAPE_COUNT || self.shapes.iter().map(|(_, s)| s.w * s.h).sum::<usize>() > SHAPE_PX) {
            self.shapes.remove(0);
        }
        Ok((key, sh))
    }

    /// 文字を、画像にせずに輪郭の形で取り出す（HTML への書き出し。どの大きさで見せても粗くならず、フォントも要らない）。
    /// 並べ方・下線・一部の色とグラデーションは `render` と同じ。流れるグラデーションは、始めの形で止める
    pub fn outlines(&mut self, text: &str, style: &TextStyle) -> Result<Outlines> {
        use lemonteavideo_core::animation::{Gradient, GradientKind, Paint, PathData, Rgba, Seg, Stop};
        let one = [1.0, 1.0];
        let Layout { font, scale, pad, line_h, rows, widths, block_w, w, h, vert, .. } = self.layout_xy(text, style, one)?;
        let mut inks = Inks::of(text, style);
        if let Some(k) = inks.as_mut().filter(|k| k.has_gradient()) {
            k.place(&self.part_boxes_xy(text, style, one)?, 0);
        }
        let sf = font.as_scaled(scale);
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let ink = |i: usize| inks.as_ref().map_or(0, |k| k.at(i));
        // (下線か, 色の番号) ごとの形
        let mut out: Vec<((bool, u16), PathData)> = Vec::new();
        let slot = |out: &mut Vec<((bool, u16), PathData)>, key: (bool, u16)| match out.iter().position(|o| o.0 == key) {
            Some(i) => i,
            None => {
                out.push((key, PathData::default()));
                out.len() - 1
            }
        };
        // 字 1 つ。`to` は、フォントの中の座標（上が正）→ 画像の座標
        let glyph = |out: &mut Vec<((bool, u16), PathData)>, k: u16, id: ab_glyph::GlyphId, to: &dyn Fn(f32, f32) -> [f32; 2]| {
            let Some(o) = font.outline(id) else { return };
            let i = slot(out, (false, k));
            let d = &mut out[i].1;
            let p = |v: &ab_glyph::Point| { let [x, y] = to(v.x, v.y); [x - cx, y - cy] };
            let mut last: Option<ab_glyph::Point> = None;
            for c in &o.curves {
                use ab_glyph::OutlineCurve as C;
                let (a, seg, b) = match c {
                    C::Line(a, b) => (a, Seg::Line(p(b)), b),
                    C::Quad(a, q, b) => (a, Seg::Quad(p(q), p(b)), b),
                    C::Cubic(a, q, r, b) => (a, Seg::Cubic(p(q), p(r), p(b)), b),
                };
                // 前の線とつながっていなければ、次の輪郭
                if last.is_none_or(|l| l != *a) {
                    if last.is_some() {
                        d.push(Seg::Close);
                    }
                    d.push(Seg::Move(p(a)));
                }
                d.push(seg);
                last = Some(*b);
            }
            if last.is_some() {
                d.push(Seg::Close);
            }
        };
        let rect = |out: &mut Vec<((bool, u16), PathData)>, k: u16, [x0, y0, x1, y1]: [f32; 4]| {
            let i = slot(out, (true, k));
            for s in [Seg::Move([x0 - cx, y0 - cy]), Seg::Line([x1 - cx, y0 - cy]), Seg::Line([x1 - cx, y1 - cy]), Seg::Line([x0 - cx, y1 - cy]), Seg::Close] {
                out[i].1.push(s);
            }
        };
        let under = style.underline.as_ref().filter(|u| u.width > 0.0);
        let pad = pad as f32;
        let mut first = 0;
        for (li, col) in vert.iter().flat_map(|v| v.cols.iter()).enumerate() {
            if let Some(u) = under {
                let (a, b) = under_edges(u, 1.0, 1.0, style);
                let x = pad + col.first().map_or(0.0, |g| g.cx);
                for (y0, y1, k) in under_runs(col.iter().map(|g| (g.ch, g.y0, g.adv)), (li, first), inks.as_ref(), [0.0; 2]) {
                    rect(&mut out, k, [x + a, pad + y0, x + b, pad + y1]);
                }
            }
            for (i, g) in col.iter().enumerate() {
                let (hs, vs) = (sf.h_scale_factor(), sf.v_scale_factor());
                // `draw_vglyph` と同じ置き方
                if g.rotate {
                    let x0 = pad + g.cx - (sf.ascent() + sf.descent()) / 2.0;
                    glyph(&mut out, ink(first + i), g.id, &|x, y| [x0 + y * vs, pad + g.y0 + x * hs]);
                } else {
                    let x0 = pad + g.cx - sf.h_advance(g.id) / 2.0 + g.shift.0 * style.size as f32;
                    let base = pad + g.y0 + (VERT_ASCENT + g.shift.1) * style.size as f32;
                    glyph(&mut out, ink(first + i), g.id, &|x, y| [x0 + x * hs, base - y * vs]);
                }
            }
            first += col.len() + 1;
        }
        for (li, line) in rows.iter().enumerate() {
            let x = pad
                + match style.align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => (block_w as f32 - widths[li]) / 2.0,
                    TextAlign::Right => block_w as f32 - widths[li],
                };
            let base = pad + sf.ascent() + line_h * li as f32;
            let row = line.at(x);
            if let Some(u) = under {
                let (a, b) = under_edges(u, 1.0, 1.0, style);
                for (x0, x1, k) in under_runs(row.iter().copied(), (li, first), inks.as_ref(), [0.0; 2]) {
                    rect(&mut out, k, [x0, base + a, x1, base + b]);
                }
            }
            for m in &line.marks {
                let (x, base) = (row[m.at].1 + m.dx, base - m.up);
                glyph(&mut out, ink(first + m.at), m.id, &|u, v| [x + u * sf.h_scale_factor(), base - v * sf.v_scale_factor()]);
            }
            first += row.len() + 1;
        }
        // 下線は字の下に
        out.sort_by_key(|o| !o.0.0);
        let color = |c: [f32; 4]| Rgba(c.map(|v| v.round().clamp(0.0, 255.0) as u8));
        let paint = |k: u16| match inks.as_ref().and_then(|i| i.fills.get((k as usize).wrapping_sub(1))) {
            None => Paint::Color(Rgba(parse_color(&style.color).unwrap_or([255; 4]))),
            Some(Fill { color, grad: None }) => Paint::Color(Rgba(*color)),
            Some(Fill { color: from, grad: Some(g) }) => {
                let n = g.at[0] * g.at[0] + g.at[1] * g.at[1];
                if n < 1e-18 {
                    return Paint::Color(Rgba(*from));
                }
                // 割合が 0 の所から 1 の所まで。くり返しの波は、短く区切って
                let spot = |s: f64| [(s - g.at[2]) * g.at[0] / n, (s - g.at[2]) * g.at[1] / n];
                let steps = if g.repeat > 0.0 { ((g.repeat * 16.0).ceil() as usize).clamp(8, 400) } else { 1 };
                let stops = (0..=steps).map(|i| i as f64 / steps as f64).map(|s| { let [x, y] = spot(s); Stop(s, color(mix(*from, g.end, g.share(x, y)))) }).collect();
                Paint::Gradient(Gradient { kind: GradientKind::Linear, from: spot(0.0), to: spot(1.0), stops, extra: Default::default() })
            }
        };
        let fills = out.into_iter().filter(|o| !o.1.0.is_empty()).map(|((_, k), d)| (d, paint(k))).collect();
        let down = if style.v_center.is_line() { 0.0 } else { self.ink_offset_xy(text, style, one)? };
        Ok(Outlines { fills, down })
    }

    /// `render_painted` の画像の、塗りの濃さ（幅, 高さ, 画素ごとの 0〜1）。文字の出し方・消し方の輪郭・粒の行き先に使う（`textshow::GlyphMap`）
    pub(crate) fn fill_of(&mut self, text: &str, style: &TextStyle, xy: [f64; 2], paint: Option<&TextPaint>) -> Result<(usize, usize, Vec<f32>)> {
        let sh = self.shape(text, style, xy, paint.map_or(0.0, |p| p.border.max(0.0)), paint.is_some_and(|p| p.needs_lines()), paint.and_then(|p| p.join))?.1;
        Ok((sh.w, sh.h, sh.fill.clone()))
    }

    /// 文字を描く。`paint` があれば、色送り・グラデーション・2 重の縁取りを付ける（`TextPaint`）
    pub fn render_painted(&mut self, text: &str, style: &TextStyle, xy: [f64; 2], paint: Option<&TextPaint>) -> Result<RgbaImage> {
        let border = paint.map_or(0.0, |p| p.border.max(0.0));
        let (key, sh) = self.shape(text, style, xy, border, paint.is_some_and(|p| p.needs_lines()), paint.and_then(|p| p.join))?;
        // 毎フレーム色が変わる文字（色送りの途中・流れるグラデーション）だけ形を覚えておく（ほかは描いた画像を `Sources` が使い回す）
        let live = paint.is_some_and(|p| p.is_live()) || flows(style);
        if !live {
            self.shapes.retain(|(k, _)| *k != key);
        }
        let (w, h) = (sh.w, sh.h);
        let fill = parse_color(&style.color).unwrap_or([255, 255, 255, 255]);
        let outline = parse_color(&style.outline_color).unwrap_or([0, 0, 0, 255]);
        let mut inks = if sh.ink.is_empty() { None } else { Inks::of(text, style) };
        let graded = inks.as_ref().is_some_and(|k| k.has_gradient());
        if let Some(k) = inks.as_mut().filter(|_| graded) {
            match paint.filter(|p| !p.parts.is_empty()) {
                Some(p) => k.place(&p.parts, p.line_base),
                None => k.place(&self.part_boxes_xy(text, style, xy)?, 0),
            }
        }
        let plain = paint.is_none_or(|p| p.wipe_fill.is_none() && p.wipe_edge.is_none() && p.grad_fill.is_none() && p.grad_edge.is_none() && p.tint.is_none());
        let ring = paint.is_some_and(|p| p.ring);
        // 16 ビット (HDR で色を混ぜるとき): 1 画素 8 バイト (リトルエンディアン)
        let deep = paint.is_some_and(|p| p.deep) && (!plain || graded) && !ring;
        let bpp = if deep { 8 } else { 4 };
        // 合成: 2 重の縁取りの上に縁取り、その上に塗り
        let mut data = vec![0u8; w * h * bpp];
        let bcol = paint.map_or([0; 4], |p| p.border_color);
        let (has_edge, has_border) = (!sh.edge.is_empty(), !sh.border.is_empty());
        let gdir = paint.map_or((1.0, 0.0), |p| {
            let a = p.grad_angle.to_radians();
            (a.cos(), a.sin())
        });
        let origin = paint.map_or((0.0, 0.0), |p| p.origin);
        // 行ごとに並べて計算する（大きな文字の色送りを毎フレーム塗り直しても速いように）
        use rayon::prelude::*;
        crate::init_threads();
        data.par_chunks_mut(w * bpp).enumerate().for_each(|(y, row)| {
            // この行の画素の、文字ブロックの中心からの縦の位置
            let by = y as f64 + 0.5 - h as f64 / 2.0 + origin.1;
            for x in 0..w {
                let i = y * w + x;
                let cf = sh.fill[i];
                let ce = if has_edge { sh.edge[i] } else { 0.0 };
                let cb = if has_border { sh.border[i] } else { 0.0 };
                if ring {
                    // 2 重の縁取りだけ（塗りの形ごと。8 ビット）
                    let a = cb * bcol[3] as f32 / 255.0;
                    if a > 0.0 {
                        row[x * 4..x * 4 + 3].copy_from_slice(&bcol[..3]);
                        row[x * 4 + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                    continue;
                }
                if cf <= 0.0 && ce <= 0.0 && cb <= 0.0 {
                    continue;
                }
                // 一部の色・下線の色（グラデーションの代わりに塗る。色送りはその上から塗り替える）
                let bx = x as f64 + 0.5 - w as f64 / 2.0 + origin.0;
                let part = |f: [f32; 4]| inks.as_ref().map_or(f, |k| k.px(sh.ink[i], f, bx, by));
                let (f, o) = match paint {
                    Some(p) if !plain => {
                        let line = p.line_base + sh.line_of.get(i).map_or(0, |&l| l as usize);
                        paint_px(p, fill, outline, bx, by, line, gdir, part)
                    }
                    _ => (part(fill.map(|v| v as f32)), outline.map(|v| v as f32)),
                };
                let a_f = cf * f[3] / 255.0;
                let rest = (1.0 - a_f) * (1.0 - ce * o[3] / 255.0);
                let a_o = ce * o[3] / 255.0 * (1.0 - a_f);
                let a_b = cb * bcol[3] as f32 / 255.0 * rest;
                let a = a_f + a_o + a_b;
                if a <= 0.0 {
                    continue;
                }
                let c = [0, 1, 2].map(|k| (f[k] * a_f + o[k] * a_o + bcol[k] as f32 * a_b) / a);
                put_px(&mut row[x * bpp..x * bpp + bpp], [c[0], c[1], c[2], a * 255.0]);
            }
        });
        if let Some(shd) = style.shadow.as_ref().filter(|s| s.opacity > 0.0) {
            // 色がすべて不透明なら、シャドウの形は文字の形だけで決まる: 色だけが変わる毎フレームで使い回す
            let cache = live && paint.is_none_or(|p| p.opaque()) && fill[3] == 255 && (!has_edge || outline[3] == 255) && inks.as_ref().is_none_or(|k| k.fills.iter().all(|f| f.color[3] == 255 && f.grad.as_ref().is_none_or(|g| g.end[3] == 255)));
            let skey = format!("{key}\u{0}{ring}\u{0}{}\u{0}{}\u{0}{}", shd.blur, shd.distance, shd.angle);
            let m = match self.shadows.iter().find(|(k, _)| cache && *k == skey) {
                Some((_, m)) => m.clone(),
                None => {
                    let m = Arc::new(shadow_mask(&data, w, h, shd));
                    if cache {
                        if self.shadows.len() >= 4 {
                            self.shadows.remove(0);
                        }
                        self.shadows.push((skey, m.clone()));
                    }
                    m
                }
            };
            composite_shadow(&mut data, w, &m, shd);
        }
        Ok(RgbaImage { w: w as u32, h: h as u32, data, deep })
    }
}

/// 画素 (4 バイト = 8 ビット、8 バイト = 16 ビットのリトルエンディアン) に色 (0〜255 の小数。不透明度も 0〜255) を書く
fn put_px(px: &mut [u8], c: [f32; 4]) {
    if px.len() == 8 {
        for k in 0..4 {
            let v = (c[k] / 255.0 * 65535.0).round().clamp(0.0, 65535.0) as u16;
            px[k * 2..k * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
    } else {
        for k in 0..4 {
            px[k] = c[k].round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// 画素の色 (0〜255 の小数。`put_px` の逆)
fn get_px(px: &[u8]) -> [f32; 4] {
    if px.len() == 8 {
        [0, 1, 2, 3].map(|k| u16::from_le_bytes([px[k * 2], px[k * 2 + 1]]) as f32 / 65535.0 * 255.0)
    } else {
        [px[0], px[1], px[2], px[3]].map(|v| v as f32)
    }
}

/// 画素（文字ブロックの中心から `bx, by`、行 `line`）の塗りと縁取りの色（0〜255 の小数）。`gdir` はグラデーションの向き (cos, sin)、
/// `part` は塗りの色を文字の一部の色に置き換えるもの
#[allow(clippy::too_many_arguments)]
fn paint_px(p: &TextPaint, fill: [u8; 4], outline: [u8; 4], bx: f64, by: f64, line: usize, gdir: (f64, f64), part: impl Fn([f32; 4]) -> [f32; 4]) -> ([f32; 4], [f32; 4]) {
    // グラデーション: 範囲（文字全体 / その行の箱）の中の、向きに沿った位置 0〜1
    let grad_t = || -> f32 {
        let Some(b) = &p.boxes else { return 0.0 };
        let (cx, cy, bw, bh) = if p.grad_lines {
            let i = line.saturating_sub(p.line_base).min(b.lines.len().saturating_sub(1));
            let Some(&(l, r, c)) = b.lines.get(i) else { return 0.0 };
            if p.vertical {
                // 列の箱: (上端, 下端, 横の中心)、太さは box_h
                (c, (l + r) / 2.0, b.box_h.max(1.0), (r - l).max(1.0))
            } else {
                ((l + r) / 2.0, c, (r - l).max(1.0), b.box_h.max(1.0))
            }
        } else {
            (0.0, 0.0, b.block_w.max(1.0), b.block_h.max(1.0))
        };
        let (dx, dy) = gdir;
        let ext = (bw * dx.abs() + bh * dy.abs()).max(1.0);
        (((bx - cx) * dx + (by - cy) * dy) / ext + 0.5) as f32
    };
    let t = if p.grad_fill.is_some() || p.grad_edge.is_some() { grad_t() } else { 0.0 };
    let mut f = part(match p.grad_fill {
        Some((a, b)) => mix(a, b, t),
        None => fill.map(|v| v as f32),
    });
    let mut o = match p.grad_edge {
        Some((a, b)) => mix(a, b, t),
        None => outline.map(|v| v as f32),
    };
    // 色送り: 境より左を塗り替える（境はぼかしの幅で滑らかに）
    if p.wipe_fill.is_some() || p.wipe_edge.is_some() {
        let i = line.saturating_sub(p.line_base);
        let x = p.wipe.get(i).copied().unwrap_or(f64::NEG_INFINITY);
        let s = if x == f64::INFINITY {
            1.0
        } else if x == f64::NEG_INFINITY {
            0.0
        } else {
            // 境から塗り替わる側への距離（縦書きは縦の位置で）
            let at = if p.vertical { by } else { bx };
            let d = if p.wipe_rev { at - x } else { x - at };
            if p.wipe_feather > 0.0 {
                (d / p.wipe_feather + 0.5).clamp(0.0, 1.0) as f32
            } else if d > 0.0 {
                1.0
            } else {
                0.0
            }
        };
        if s > 0.0 {
            if let Some(c) = p.wipe_fill {
                f = mix_f(f, c, s);
            }
            if let Some(c) = p.wipe_edge {
                o = mix_f(o, c, s);
            }
        }
    }
    if let Some((c, k)) = p.tint {
        f = mix_f(f, c, k);
    }
    (f, o)
}

/// 下線の端の位置（表示比率 `kx`・`ky` を掛けた画素）: 横書きはベースラインから下への (上の端, 下の端)、
/// 縦書きは列の中心から右への (左の端, 右の端)。縦書きのベースラインは、1 全角の箱の下から 0.12 の所を右へ倒した所
fn under_edges(u: &lemonteavideo_core::TextUnderline, kx: f32, ky: f32, style: &TextStyle) -> (f32, f32) {
    let (gap, width) = (u.gap as f32, u.width as f32);
    if style.vertical {
        let a = (style.size as f32 * (VERT_ASCENT - 0.5) + gap) * kx;
        (a, a + width * kx)
    } else {
        (gap * ky, (gap + width) * ky)
    }
}

/// 1 行の下線を引く所（始まり, 終わり, 色の番号）: 行の頭の字から終わりの字まで（外側の空白には引かない）。同じ色が続く所は 1 本に。
/// `glyphs` は字ごとの (字, 始まり, 送り)、`line` は行の番号と行の頭の字の番号、`join` は前・後ろに延ばす長さ
fn under_runs(glyphs: impl Iterator<Item = (char, f32, f32)>, (line, first): (usize, usize), inks: Option<&Inks>, join: [f32; 2]) -> Vec<(f32, f32, u16)> {
    let g: Vec<(char, f32, f32)> = glyphs.collect();
    let Some(a) = g.iter().position(|g| !g.0.is_whitespace()) else { return Vec::new() };
    let b = g.iter().rposition(|g| !g.0.is_whitespace()).unwrap_or(a);
    let mut out: Vec<(f32, f32, u16)> = Vec::new();
    for i in a..=b {
        // 次の字の頭まで（字の間を詰めた分・空けた分も途切れないように）
        let end = if i < b { g[i + 1].1 } else { g[i].1 + g[i].2 };
        let k = inks.map_or(0, |k| k.under.get(line).copied().unwrap_or_else(|| k.at(first + i)));
        match out.last_mut() {
            Some(r) if r.2 == k => r.1 = end,
            _ => out.push((g[i].1, end, k)),
        }
    }
    if let Some(r) = out.first_mut() {
        r.0 -= join[0];
    }
    if let Some(r) = out.last_mut() {
        r.1 += join[1];
    }
    out
}

/// 文字の輪郭（`TextRenderer::outlines`）
#[derive(Clone, Debug, PartialEq)]
pub struct Outlines {
    /// 形と塗り（下から順）。座標は文字ブロックの中心から（右・下が正。書式の大きさの画素）
    pub fills: Vec<(lemonteavideo_core::animation::PathData, lemonteavideo_core::animation::Paint)>,
    /// 見た目で真ん中に置くために、下へずらす量（`TextRenderer::ink_offset_xy`。行の高さで合わせる書式では 0）
    pub down: f64,
}

/// 文字のまとまり（`TextRenderer::units`）
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TextUnit {
    pub text: String,
    /// 文字ブロックの中心からのまとまりの中心のずれ（画素。右・下が正）
    pub cx: f64,
    pub cy: f64,
    /// 行の番号
    pub line: usize,
    /// まとまりの番号（空白を除いて前から）
    pub index: usize,
    /// まとまりの頭の字の、文字全体の中の番号（`TextSpan` と同じ数え方）
    pub start: usize,
    /// 行の向きの長さ（画素。字の送りの合計）
    pub len: f64,
}

/// まとまりを 1 つずつ描くときに、下線を字の前・後ろに延ばす長さ（`TextPaint::join`）: 同じ行の次のまとまりまでの間（空白）を埋め、
/// 隣と 1 画素ずつ重ねる（つなぎ目が透けない）
pub fn joins(units: &[TextUnit], vertical: bool) -> Vec<[f64; 2]> {
    let edges = |u: &TextUnit| {
        let c = if vertical { u.cy } else { u.cx };
        (c - u.len / 2.0, c + u.len / 2.0)
    };
    (0..units.len())
        .map(|i| {
            let u = &units[i];
            let before = i > 0 && units[i - 1].line == u.line;
            let after = units.get(i + 1).filter(|n| n.line == u.line).map(|n| (edges(n).0 - edges(u).1).max(0.0) + 1.0);
            [if before { 1.0 } else { 0.0 }, after.unwrap_or(0.0)]
        })
        .collect()
}

struct Layout {
    font: FontArc,
    scale: PxScale,
    ow: f32,
    pad: i32,
    line_h: f32,
    lines: Vec<String>,
    /// 行ごとの字の並べ方（縦書きでは空）
    rows: Vec<Row>,
    widths: Vec<f32>,
    block_w: i32,
    w: usize,
    h: usize,
    /// 縦書きの並べ方（`TextStyle::vertical`。横書きなら None）
    vert: Option<VLayout>,
}

/// 縦書きの並べ方: 行は縦の列で右から左へ。字は上から下へ 1 全角ずつ（寝かせる字は送りの分）。
/// 位置は文字ブロックの左上からの画素
struct VLayout {
    cols: Vec<Vec<VGlyph>>,
    /// 列の太さ（1 全角の幅）
    col_w: f32,
    block_w: f32,
    block_h: f32,
}

impl VLayout {
    /// 列 `li` の中心の x（文字ブロックの左端から）
    fn col_x(&self, li: usize, pitch: f32) -> f32 {
        self.block_w - self.col_w / 2.0 - pitch * li as f32
    }

    /// 列の箱（`TextRenderer::line_boxes_xy`）: 列ごとの (上端, 下端, 横の中心)。上下は空白でない字の範囲、`box_h` は列の太さ
    fn line_boxes(&self) -> LineBoxes {
        let (hw, hh) = (self.block_w / 2.0, self.block_h / 2.0);
        let lines = self
            .cols
            .iter()
            .map(|col| {
                let cx = col.first().map_or(0.0, |g| g.cx) - hw;
                let ink: Vec<&VGlyph> = col.iter().filter(|g| !g.ch.is_whitespace()).collect();
                match (ink.first(), ink.last()) {
                    (Some(a), Some(b)) => ((a.y0 - hh) as f64, (b.y0 + b.adv - hh) as f64, cx as f64),
                    _ => {
                        let c = col.first().map_or(0.0, |g| g.y0) + col.iter().map(|g| g.adv).sum::<f32>() / 2.0 - hh;
                        (c as f64, c as f64, cx as f64)
                    }
                }
            })
            .collect();
        LineBoxes { lines, box_h: self.col_w as f64, block_w: self.block_w as f64, block_h: self.block_h as f64 }
    }

    /// まとまり（`TextRenderer::units_xy`。1 文字 / 単語 / 列）
    fn units(&self, kind: u32) -> Vec<TextUnit> {
        let (hw, hh) = (self.block_w / 2.0, self.block_h / 2.0);
        let mut out = Vec::new();
        let mut first = 0;
        for (li, col) in self.cols.iter().enumerate() {
            let cx = (col.first().map_or(0.0, |g| g.cx) - hw) as f64;
            for (a, b) in groups(col, kind) {
                let s: String = col[a..b].iter().map(|g| g.ch).collect();
                if s.trim().is_empty() {
                    continue;
                }
                let (top, bottom) = (col[a].y0, col[b - 1].y0 + col[b - 1].adv);
                let index = out.len();
                out.push(TextUnit { text: s, cx, cy: ((top + bottom) / 2.0 - hh) as f64, line: li, index, start: first + a, len: (bottom - top) as f64 });
            }
            first += col.len() + 1;
        }
        out
    }

    /// 列ごとの、まとまり（1 文字 / 単語）の (上端, 下端)（`TextRenderer::unit_spans_xy`）
    fn spans(&self, kind: u32) -> Vec<Vec<(f64, f64)>> {
        let hh = self.block_h / 2.0;
        self.cols
            .iter()
            .map(|col| {
                groups(col, kind.min(1))
                    .into_iter()
                    .filter(|&(a, b)| col[a..b].iter().any(|g| !g.ch.is_whitespace()))
                    .map(|(a, b)| ((col[a].y0 - hh) as f64, (col[b - 1].y0 + col[b - 1].adv - hh) as f64))
                    .collect()
            })
            .collect()
    }
}

/// 列の字を、まとまり（1 文字 / 単語（空白で区切る）/ 列。`kind` が 0 / 1 / 2）の [始まり, 終わり) に分ける。単語は空白を含めない
fn groups(col: &[VGlyph], kind: u32) -> Vec<(usize, usize)> {
    match kind {
        0 => (0..col.len()).map(|i| (i, i + 1)).collect(),
        1 => {
            let mut out = Vec::new();
            let mut start = None;
            for (i, g) in col.iter().enumerate() {
                match (g.ch.is_whitespace(), start) {
                    (true, Some(s)) => {
                        out.push((s, i));
                        start = None;
                    }
                    (false, None) => start = Some(i),
                    _ => {}
                }
            }
            if let Some(s) = start {
                out.push((s, col.len()));
            }
            out
        }
        _ => {
            if col.is_empty() {
                Vec::new()
            } else {
                vec![(0, col.len())]
            }
        }
    }
}

/// 縦書きの 1 字
#[derive(Clone)]
struct VGlyph {
    ch: char,
    id: ab_glyph::GlyphId,
    /// 列の中の上端・送り（文字ブロックの上端から）
    y0: f32,
    adv: f32,
    /// 列の中心の x（文字ブロックの左端から）
    cx: f32,
    /// 横に寝かせる（右へ 90 度。英数字・長音・かっこで縦書きの字形がないとき）
    rotate: bool,
    /// 立てた字のずらし（1 全角の割合。縦書きの字形がない句読点・小さい仮名を右上へ）
    shift: (f32, f32),
}

/// 縦書きの字形（Unicode の縦書き形。フォントにあれば使う）
const VERT_FORMS: &[(char, char)] = &[
    ('，', '︐'), ('、', '︑'), ('。', '︒'), ('：', '︓'), ('；', '︔'), ('！', '︕'), ('？', '︖'), ('〖', '︗'), ('〗', '︘'),
    ('…', '︙'), ('‥', '︰'), ('—', '︱'), ('―', '︱'), ('–', '︲'), ('（', '︵'), ('）', '︶'), ('｛', '︷'), ('｝', '︸'),
    ('〔', '︹'), ('〕', '︺'), ('【', '︻'), ('】', '︼'), ('《', '︽'), ('》', '︾'), ('〈', '︿'), ('〉', '﹀'),
    ('「', '﹁'), ('」', '﹂'), ('『', '﹃'), ('』', '﹄'), ('［', '﹇'), ('］', '﹈'),
];

/// 縦書きで横に寝かせる字（縦書きの字形がないとき。英数字などは別に `is_narrow` で寝かせる）
const VERT_ROTATE: &str = "ー～〜－―‐—–…‥（）「」『』【】〔〕［］｛｝〈〉《》〖〗＝→←⇒";

/// 縦書きで右上へずらす字（縦書きの字形がないとき）: 句読点は右上の隅へ、小さい仮名は少し
fn vert_shift(c: char) -> (f32, f32) {
    match c {
        '、' | '。' | '，' | '．' => (0.6, -0.6),
        'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ゕ' | 'ゖ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ' => (0.1, -0.1),
        _ => (0.0, 0.0),
    }
}

/// 半角の字（ASCII・ラテン文字など）: 縦書きでは横に寝かせる
fn is_narrow(c: char) -> bool {
    (c as u32) < 0x2E80 && !matches!(c, '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205E}' | '\u{2190}'..='\u{23FF}' | '\u{2460}'..='\u{27BF}')
}

/// 縦書きで、横書きの字の em の上端から字のベースラインまで（1 全角の割合。和文の字は em の中に収まるよう作られている）
const VERT_ASCENT: f32 = 0.88;

/// 縦書きの並べ方（`kx`・`ky` は表示比率、`pitch` は列の間隔）。列の中の揃えは `align`（左 = 上、右 = 下）
fn vertical_layout(font: &FontArc, style: &TextStyle, kx: f32, ky: f32, lines: &[String], pitch: f32) -> VLayout {
    let size = style.size as f32;
    let em = size * ky;
    let col_w = size * kx;
    // 寝かせる字: 送りが下へ向くので、横の大きさに縦の倍率を掛ける
    let rs = font.as_scaled(PxScale { x: size * ky, y: size * kx });
    let mut cols: Vec<Vec<VGlyph>> = Vec::with_capacity(lines.len());
    for l in lines {
        let mut y = 0.0;
        let mut col = Vec::new();
        for ch in l.chars() {
            let form = VERT_FORMS.iter().find(|(a, _)| *a == ch).map(|(_, b)| *b).filter(|b| font.glyph_id(*b).0 != 0);
            let (c2, rotate, shift) = match form {
                Some(f) => (f, false, (0.0, 0.0)),
                None if is_narrow(ch) || VERT_ROTATE.contains(ch) => (ch, true, (0.0, 0.0)),
                None => (ch, false, vert_shift(ch)),
            };
            let id = font.glyph_id(c2);
            let adv = if rotate { rs.h_advance(id) } else { em };
            col.push(VGlyph { ch, id, y0: y, adv, cx: 0.0, rotate, shift });
            y += adv;
        }
        cols.push(col);
    }
    let lens: Vec<f32> = cols.iter().map(|c| c.last().map_or(0.0, |g| g.y0 + g.adv)).collect();
    let block_h = lens.iter().cloned().fold(0.0, f32::max);
    let block_w = pitch * (cols.len().max(1) as f32 - 1.0) + col_w;
    let mut v = VLayout { cols: Vec::with_capacity(cols.len()), col_w, block_w, block_h };
    for (li, mut col) in cols.into_iter().enumerate() {
        let off = match style.align {
            TextAlign::Left => 0.0,
            TextAlign::Center => (block_h - lens[li]) / 2.0,
            TextAlign::Right => block_h - lens[li],
        };
        let cx = v.col_x(li, pitch);
        for g in &mut col {
            g.y0 += off;
            g.cx = cx;
        }
        v.cols.push(col);
    }
    v
}

/// 縦書きの 1 字を描く（文字ブロックの左上が `pad`）。`add` は画素 (x, y) に濃さを足すもの
fn draw_vglyph(font: &FontArc, g: &VGlyph, size: f32, kx: f32, ky: f32, pad: f32, add: &mut impl FnMut(i32, i32, f32)) {
    if g.rotate {
        // 右へ 90 度寝かせる: 字の (送りの向き u, ベースラインから下 v) を画像の (x0 - v, y0 + u) に。
        // 寝かせた字の em（アセント〜ディセント）の真ん中を列の中心に置く。画素の格子にちょうど重なるよう起点は整数に丸める
        let s = PxScale { x: size * ky, y: size * kx };
        let sf = font.as_scaled(s);
        let x0 = (pad + g.cx - (sf.ascent() + sf.descent()) / 2.0).round() as i32;
        let y0 = (pad + g.y0).round() as i32;
        if let Some(o) = font.outline_glyph(g.id.with_scale_and_position(s, ab_glyph::point(0.0, 0.0))) {
            let b = o.px_bounds();
            o.draw(|gx, gy, c| {
                let (u, v) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                add(x0 - v - 1, y0 + u, c);
            });
        }
    } else {
        let s = PxScale { x: size * kx, y: size * ky };
        let sf = font.as_scaled(s);
        let x = pad + g.cx - sf.h_advance(g.id) / 2.0 + g.shift.0 * size * kx;
        let base = pad + g.y0 + (VERT_ASCENT + g.shift.1) * size * ky;
        if let Some(o) = font.outline_glyph(g.id.with_scale_and_position(s, ab_glyph::point(x, base))) {
            let b = o.px_bounds();
            o.draw(|gx, gy, c| add(b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32, c));
        }
    }
}

/// シャドウのぼかし（箱形を 3 回）の 1 回の半径。3 回で広がる幅がおよそ `blur` になる
fn shadow_radius(blur: f64) -> usize {
    if blur > 0.0 { (blur / 3.0).round().max(1.0) as usize } else { 0 }
}

/// シャドウの濃さ（描いた文字（ストレートアルファの RGBA）の不透明度の形をずらしてぼかしたもの）
fn shadow_mask(data: &[u8], w: usize, h: usize, sh: &lemonteavideo_core::TextShadow) -> Vec<f32> {
    let (ox, oy) = sh.offset();
    let (ox, oy) = (ox.round() as i64, oy.round() as i64);
    // ずらした形
    let mut m = vec![0f32; w * h];
    let bpp = data.len() / (w * h).max(1);
    for y in 0..h as i64 {
        let sy = y - oy;
        if sy < 0 || sy >= h as i64 {
            continue;
        }
        for x in 0..w as i64 {
            let sx = x - ox;
            if sx < 0 || sx >= w as i64 {
                continue;
            }
            let i = ((sy as usize) * w + sx as usize) * bpp;
            m[(y as usize) * w + x as usize] = get_px(&data[i..i + bpp])[3] / 255.0;
        }
    }
    let r = shadow_radius(sh.blur);
    if r > 0 {
        for _ in 0..3 {
            box_blur(&mut m, w, h, r);
        }
    }
    m
}

/// 描いた文字の後ろにシャドウ（`shadow_mask`）を、色と濃度を掛けて敷く
fn composite_shadow(data: &mut [u8], w: usize, m: &[f32], sh: &lemonteavideo_core::TextShadow) {
    use rayon::prelude::*;
    let col = parse_color(&sh.color).unwrap_or([0, 0, 0, 255]);
    let k = (sh.opacity.clamp(0.0, 100.0) / 100.0) as f32 * col[3] as f32 / 255.0;
    let bpp = data.len() / m.len().max(1);
    data.par_chunks_mut(w.max(1) * bpp).enumerate().for_each(|(y, row)| {
        for (x, px) in row.chunks_mut(bpp).enumerate() {
            let a_s = m[y * w + x] * k;
            if a_s <= 0.0 {
                continue;
            }
            let t = get_px(px);
            let a_t = t[3] / 255.0;
            let a = a_t + a_s * (1.0 - a_t);
            let c = [0, 1, 2].map(|c| (t[c] * a_t + col[c] as f32 * a_s * (1.0 - a_t)) / a);
            put_px(px, [c[0], c[1], c[2], a * 255.0]);
        }
    });
}

/// 箱形のぼかし（横 → 縦。半径 `r`、画像の外は 0）。画素数に比例する手間
fn box_blur(m: &mut [f32], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as f32;
    let mut line = vec![0f32; w.max(h)];
    let run = |src: &mut dyn FnMut(usize) -> f32, len: usize, out: &mut [f32]| {
        // 累積和で窓の合計を出す
        let mut acc = 0f32;
        let vals: Vec<f32> = (0..len).map(|i| src(i)).collect();
        for v in vals.iter().take(r.min(len)) {
            acc += v;
        }
        for i in 0..len {
            if i + r < len {
                acc += vals[i + r];
            }
            if i > r {
                acc -= vals[i - r - 1];
            }
            out[i] = acc / n;
        }
    };
    for y in 0..h {
        let row = &m[y * w..y * w + w].to_vec();
        run(&mut |i| row[i], w, &mut line[..w]);
        m[y * w..y * w + w].copy_from_slice(&line[..w]);
    }
    for x in 0..w {
        run(&mut |i| m[i * w + x], h, &mut line[..h]);
        for y in 0..h {
            m[y * w + x] = line[y];
        }
    }
}

/// 縁取りの濃さ: 塗り（濃さ 0.5 以上）からの距離が `ow` 以内なら 1、境目の 1 画素は滑らかに。塗りの濃さより薄くはしない
#[cfg(test)]
fn outline_coverage(cov: &[f32], w: usize, h: usize, ow: f32) -> Vec<f32> {
    distance_field(cov, w, h).iter().zip(cov).map(|(&d, &c)| (ow + 0.5 - d).clamp(0.0, 1.0).max(c)).collect()
}

/// 塗り（濃さ 0.5 以上）からの距離（画素）
fn distance_field(cov: &[f32], w: usize, h: usize) -> Vec<f32> {
    use rayon::prelude::*;
    crate::init_threads();
    const INF: f32 = 1e20;
    // 列ごと → 行ごとの 1 次元の距離変換（2 乗の距離）
    let mut d: Vec<f32> = cov.iter().map(|&c| if c >= 0.5 { 0.0 } else { INF }).collect();
    let mut cols = vec![0f32; w * h];
    cols.par_chunks_mut(h).enumerate().for_each_init(
        || (vec![0f32; h], vec![0f32; h], vec![0usize; h], vec![0f32; h + 1]),
        |(f, out, v, z), (x, col)| {
            for y in 0..h {
                f[y] = d[y * w + x];
            }
            edt_1d(f, out, v, z);
            col.copy_from_slice(out);
        },
    );
    d.par_chunks_mut(w).enumerate().for_each_init(
        || (vec![0f32; w], vec![0f32; w], vec![0usize; w], vec![0f32; w + 1]),
        |(f, out, v, z), (y, row)| {
            for x in 0..w {
                f[x] = cols[x * h + y];
            }
            edt_1d(f, out, v, z);
            row.copy_from_slice(out);
        },
    );
    d.par_iter().map(|&d2| d2.sqrt()).collect()
}

/// 1 次元の 2 乗距離変換（Felzenszwalb と Huttenlocher の方法）。`f` の各点からの距離の 2 乗の最小を `out` に
fn edt_1d(f: &[f32], out: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q as f32 - p as f32));
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, o) in out.iter_mut().enumerate() {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        let dq = q as f32 - p as f32;
        *o = dq * dq + f[p];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_core::effects::{EffectKind, VideoEffect};
    use lemonteavideo_core::keyframe::pack_rgba;

    #[test]
    fn colors() {
        assert_eq!(parse_color("#FF8000"), Some([255, 128, 0, 255]));
        assert_eq!(parse_color("#00000080"), Some([0, 0, 0, 128]));
        assert_eq!(parse_color("red"), None);
    }

    /// 距離変換の縁取りが、前の方法（画素ごとに円の範囲の最大）とほぼ同じ
    #[test]
    fn outline_matches_brute_force() {
        let mut r = TextRenderer::default();
        let style = TextStyle { size: 80.0, outline_width: 0.0, ..Default::default() };
        let img = r.render("縁あ A", &style).unwrap();
        let (w, h) = (img.w as usize, img.h as usize);
        // 塗りの濃さ（縁取りなしで描いたアルファ）を周りに 12 画素広げて使う
        let pad = 12;
        let (w2, h2) = (w + pad * 2, h + pad * 2);
        let mut cov = vec![0f32; w2 * h2];
        for y in 0..h {
            for x in 0..w {
                cov[(y + pad) * w2 + x + pad] = img.data[(y * w + x) * 4 + 3] as f32 / 255.0;
            }
        }
        for ow in [1.0f32, 3.0, 7.5] {
            let fast = outline_coverage(&cov, w2, h2, ow);
            let rad = ow.ceil() as i32;
            let mut worst = 0f32;
            let mut sum = 0f32;
            for y in 0..h2 as i32 {
                for x in 0..w2 as i32 {
                    let mut m = 0f32;
                    for dy in -rad..=rad {
                        for dx in -rad..=rad {
                            let (sx, sy) = (x + dx, y + dy);
                            if sx >= 0 && sy >= 0 && (sx as usize) < w2 && (sy as usize) < h2 {
                                let wgt = (ow + 0.5 - ((dx * dx + dy * dy) as f32).sqrt()).clamp(0.0, 1.0);
                                m = m.max(cov[sy as usize * w2 + sx as usize] * wgt);
                            }
                        }
                    }
                    let d = (m - fast[y as usize * w2 + x as usize]).abs();
                    worst = worst.max(d);
                    sum += d;
                }
            }
            // 違うのは輪郭のぼかしの画素だけ（濃さ 0.5 を境に塗りとみなすため）
            let mean = sum / (w2 * h2) as f32;
            println!("縁取り {ow}: 平均の差 {mean} 最大の差 {worst}");
            assert!(mean < 0.02 && worst < 0.6, "縁取り {ow}: 平均の差 {mean} 最大の差 {worst}");
        }
    }

    /// 描かずに求めた大きさと、描いた画像の大きさが同じ
    /// シャドウ: 画像はシャドウの分だけ上下左右に同じだけ広がり（中心は文字ブロックの中心のまま）、影は向きの側に出る
    #[test]
    fn shadow_offsets_and_blurs() {
        let mut r = TextRenderer::default();
        let plain = TextStyle { size: 60.0, outline_width: 0.0, ..Default::default() };
        let Ok(a) = r.render("■", &plain) else { return };
        let sh = lemonteavideo_core::TextShadow { color: "#FF0000".into(), blur: 6.0, opacity: 100.0, distance: 10.0, angle: 0.0 };
        let st = TextStyle { shadow: Some(sh.clone()), ..plain.clone() };
        let b = r.render("■", &st).unwrap();
        assert_eq!(r.measure("■", &st).unwrap(), (b.w, b.h));
        // 広がりはぼかし (2 × 3 = 6) + 距離 10 = 16 を両側に
        assert_eq!((b.w - a.w, b.h - a.h), (32, 32));
        // 影は右に出る: 右の端の近くに赤い画素、左の端の近くには何もない
        let px = |x: u32, y: u32| &b.data[((y * b.w + x) * 4) as usize..((y * b.w + x) * 4 + 4) as usize];
        let mid = b.h / 2;
        let right = (b.w / 2..b.w).filter(|&x| px(x, mid)[0] > 200 && px(x, mid)[1] < 50 && px(x, mid)[3] > 20).count();
        assert!(right > 5, "右に影 {right}");
        let left = (0..b.w / 2).filter(|&x| px(x, mid)[3] > 0 && px(x, mid)[1] < 50).count();
        assert!(left < 6, "左には影がほとんどない {left}");
        // 文字の中は文字の色（白）のまま
        assert_eq!(px(b.w / 2, mid), &[255, 255, 255, 255]);
        // ぼかし: 影の端は途中の濃さになる
        let soft = (0..b.w).filter(|&x| (1..250).contains(&px(x, mid)[3])).count();
        assert!(soft >= 4, "ぼけた端 {soft}");
        // 濃度 0 なら影なし (大きさは同じ)
        let none = r.render("■", &TextStyle { shadow: Some(lemonteavideo_core::TextShadow { opacity: 0.0, ..sh }), ..plain }).unwrap();
        assert_eq!(none.data.chunks(4).filter(|p| p[3] > 0 && p[1] < 50).count(), 0);
    }

    /// 色の変え方がなければ、前と同じ描き方（`render_painted(None)` と `render`）
    /// 色送り: 進み 0% は元の色、100% は塗りが全部その色、途中は境より左だけ。縁取りの色も変えられる
    #[test]
    fn karaoke_wipe() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 60.0, outline_width: 3.0, color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let Ok(plain) = r.render("■■■■", &st) else { return };
        assert_eq!(r.render_painted("■■■■", &st, [1.0, 1.0], None).unwrap(), plain);
        let boxes = r.line_boxes_xy("■■■■", &st, [1.0, 1.0]).unwrap();
        assert_eq!(boxes.lines.len(), 1);
        let mk = |progress: f64, edge: bool| {
            let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
            e.set("progress", progress);
            e.set("feather", 0.0);
            e.set("color", pack_rgba([255, 0, 0, 255]));
            e.set("edge", if edge { 1.0 } else { 0.0 });
            e.set("edge_color", pack_rgba([0, 0, 255, 255]));
            crate::textfx::paint(&[e], boxes.clone(), 1.0, 0.0, None).unwrap()
        };
        let p0 = mk(0.0, false);
        assert!(!p0.is_live());
        assert_eq!(r.render_painted("■■■■", &st, [1.0, 1.0], Some(&p0)).unwrap(), plain);
        let full = r.render_painted("■■■■", &st, [1.0, 1.0], Some(&mk(100.0, false))).unwrap();
        let px = |img: &RgbaImage, x: u32, y: u32| img.data[((y * img.w + x) * 4) as usize..((y * img.w + x) * 4 + 4) as usize].to_vec();
        // 字の中心 (画像の中心 + まとまりの中心)
        let xs: Vec<u32> = r.units("■■■■", &st, 0).unwrap().iter().map(|u| (full.w as f64 / 2.0 + u.cx) as u32).collect();
        let mid = full.h / 2;
        assert_eq!(px(&full, xs[0], mid), vec![255, 0, 0, 255]);
        assert_eq!(px(&full, xs[3], mid), vec![255, 0, 0, 255]);
        // 半分: 左の 2 文字は赤、右の 2 文字は白のまま
        let half = mk(50.0, false);
        assert!(half.is_live());
        let img = r.render_painted("■■■■", &st, [1.0, 1.0], Some(&half)).unwrap();
        assert_eq!(px(&img, xs[1], mid), vec![255, 0, 0, 255]);
        assert_eq!(px(&img, xs[2], mid), vec![255, 255, 255, 255]);
        // 縁取りも変える: 左の縁取りは青、右の縁取りは黒
        let img = r.render_painted("■■■■", &st, [1.0, 1.0], Some(&mk(50.0, true))).unwrap();
        let edge_row = (0..img.h).find(|&y| px(&img, xs[1], y)[3] == 255).unwrap();
        assert_eq!(px(&img, xs[1], edge_row), vec![0, 0, 255, 255]);
        assert_eq!(px(&img, xs[2], edge_row), vec![0, 0, 0, 255]);
        // 2 行: 1 行目が全部塗り替わってから 2 行目
        let b2 = r.line_boxes_xy("■■\n■■", &st, [1.0, 1.0]).unwrap();
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 50.0);
        let p = crate::textfx::paint(&[e], b2, 1.0, 0.0, None).unwrap();
        assert_eq!(p.wipe.len(), 2);
        assert!(p.wipe[0] == f64::INFINITY && p.wipe[1] == f64::NEG_INFINITY, "{:?}", p.wipe);
    }

    /// まとまりごと（文字のアニメーション）に描くとき: 境がまとまりの外ならまとめて（同じ画像を使い回せる）、文字全体と同じ色になる
    #[test]
    fn karaoke_per_unit_matches_whole() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 50.0, outline_width: 0.0, ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■■■■", &st, [1.0, 1.0]) else { return };
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 30.0);
        e.set("feather", 0.0);
        e.set("color", pack_rgba([255, 0, 0, 255]));
        let p = crate::textfx::paint(&[e], boxes, 1.0, 0.0, None).unwrap();
        let units = r.units("■■■■", &st, 0).unwrap();
        assert_eq!(units.len(), 4);
        let col = |u: &TextUnit, r: &mut TextRenderer| {
            let w = r.measure(&u.text, &st).unwrap().0 as f64;
            let up = p.for_unit(u.line, u.cx, u.cy, w);
            let img = r.render_painted(&u.text, &st, [1.0, 1.0], Some(&up)).unwrap();
            let i = ((img.h / 2 * img.w + img.w / 2) * 4) as usize;
            (up.wipe[0], img.data[i..i + 4].to_vec())
        };
        // 1 文字目: 全部 (まとめて +inf)、2 文字目: 途中 (中心はまだ)、4 文字目: なし (-inf)
        let (w0, c0) = col(&units[0], &mut r);
        assert_eq!((w0, c0), (f64::INFINITY, vec![255, 0, 0, 255]));
        let (w1, c1) = col(&units[1], &mut r);
        assert!(w1.is_finite() && c1 == vec![255, 255, 255, 255], "{w1} {c1:?}");
        let (w3, c3) = col(&units[3], &mut r);
        assert_eq!((w3, c3), (f64::NEG_INFINITY, vec![255, 255, 255, 255]));
    }

    /// グラデーション: 上 → 下 (90 度) なら上が始まりの色・下が終わりの色。行ごとなら行ごとに同じ並び。縁取りだけにもできる
    #[test]
    fn gradient_fill_and_outline() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 80.0, outline_width: 4.0, outline_color: "#000000".into(), ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■\n■", &st, [1.0, 1.0]) else { return };
        let mk = |span: f64, target: f64| {
            let mut g = VideoEffect::new(EffectKind::TextGradient, 1);
            g.set("start_color", pack_rgba([255, 0, 0, 255]));
            g.set("end_color", pack_rgba([0, 0, 255, 255]));
            g.set("angle", 90.0);
            g.set("span", span);
            g.set("target", target);
            crate::textfx::paint(&[g], boxes.clone(), 1.0, 0.0, None).unwrap()
        };
        let cx = |img: &RgbaImage| img.w / 2;
        let at = |img: &RgbaImage, y: u32| img.data[((y * img.w + cx(img)) * 4) as usize..((y * img.w + cx(img)) * 4 + 4) as usize].to_vec();
        // 塗りの縦の範囲 (アルファ 255 で、黒でない所)
        let rows = |img: &RgbaImage| (0..img.h).filter(|&y| { let p = at(img, y); p[3] == 255 && (p[0] > 40 || p[2] > 40) }).collect::<Vec<_>>();
        let whole = r.render_painted("■\n■", &st, [1.0, 1.0], Some(&mk(0.0, 0.0))).unwrap();
        let ys = rows(&whole);
        // いちばん端の行は、縁取りと混ざっていることがある
        let (top, bottom) = (at(&whole, ys[1]), at(&whole, ys[ys.len() - 2]));
        assert!(top[0] > 150 && top[2] < 100 && bottom[2] > 150 && bottom[0] < 100, "{top:?} {bottom:?}");
        // 行ごと: 2 行目の上端は赤に近い
        let lines = r.render_painted("■\n■", &st, [1.0, 1.0], Some(&mk(1.0, 0.0))).unwrap();
        let ys = rows(&lines);
        let second_top = ys.windows(2).find(|w| w[1] > w[0] + 1).map(|w| w[1]).unwrap();
        let p = at(&lines, second_top + 1);
        assert!(p[0] > 150 && p[2] < 100, "{p:?}");
        // 縁取りだけ: 塗りは白のまま
        let edge = r.render_painted("■\n■", &st, [1.0, 1.0], Some(&mk(0.0, 1.0))).unwrap();
        assert_eq!(at(&edge, edge.h / 4), vec![255, 255, 255, 255]);
    }

    /// 2 重の縁取り: 画像は太さの分だけ上下左右に広がり (中心は同じ)、縁取りの外側がその色になる
    #[test]
    fn double_border() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 60.0, outline_width: 4.0, outline_color: "#000000".into(), ..Default::default() };
        let Ok(plain) = r.render("■", &st) else { return };
        let mut b = VideoEffect::new(EffectKind::TextBorder, 1);
        b.set("border", 5.0);
        b.set("color", pack_rgba([255, 255, 0, 255]));
        let p = crate::textfx::paint(&[b], r.line_boxes_xy("■", &st, [1.0, 1.0]).unwrap(), 1.0, 0.0, None).unwrap();
        let img = r.render_painted("■", &st, [1.0, 1.0], Some(&p)).unwrap();
        assert_eq!((img.w - plain.w, img.h - plain.h), (10, 10));
        let mid = img.h / 2;
        let row: Vec<&[u8]> = (0..img.w).map(|x| &img.data[((mid * img.w + x) * 4) as usize..((mid * img.w + x) * 4 + 4) as usize]).collect();
        // 左から: 透明 → 黄色 (2 重の縁取り) → 黒 (縁取り) → 白 (塗り)
        let first = row.iter().position(|p| p[3] == 255).unwrap();
        assert_eq!(row[first + 1], &[255, 255, 0, 255]);
        let black = row.iter().position(|p| p == &[0, 0, 0, 255]).unwrap();
        let white = row.iter().position(|p| p == &[255, 255, 255, 255]).unwrap();
        assert!(first < black && black < white, "{first} {black} {white}");
    }

    /// 行の割り当ては字ごと: 行間を詰めて太い縁取りが隣の行の中ほどまで届いても、2 行目の縁取りは 2 行目の色送り (まだ) のまま、
    /// 1 行目の縁取りは 1 行目 (全部) の色になる
    #[test]
    fn karaoke_lines_follow_glyphs() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 60.0, outline_width: 14.0, line_height: 0.9, color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■\n■", &st, [1.0, 1.0]) else { return };
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 50.0);
        e.set("feather", 0.0);
        e.set("edge", 1.0);
        e.set("edge_color", pack_rgba([0, 0, 255, 255]));
        let p = crate::textfx::paint(&[e], boxes, 1.0, 0.0, None).unwrap();
        assert_eq!((p.wipe[0], p.wipe[1]), (f64::INFINITY, f64::NEG_INFINITY));
        let img = r.render_painted("■\n■", &st, [1.0, 1.0], Some(&p)).unwrap();
        let cx = img.w / 2;
        let at = |y: u32| img.data[((y * img.w + cx) * 4) as usize..((y * img.w + cx) * 4 + 4) as usize].to_vec();
        // 下から上へ: 2 行目の塗り (白) を抜けた上の縁取りは黒、さらに上の 1 行目の縁取りは青
        let ys: Vec<u32> = (0..img.h).rev().collect();
        let white_start = ys.iter().position(|&y| at(y) == vec![255, 255, 255, 255]).unwrap();
        let after_white = ys[white_start..].iter().position(|&y| at(y) != vec![255, 255, 255, 255]).unwrap() + white_start;
        let band: Vec<Vec<u8>> = ys[after_white..].iter().take_while(|&&y| at(y)[3] == 255 && at(y) != vec![255, 255, 255, 255]).map(|&y| at(y)).collect();
        assert!(band.iter().any(|p| p == &vec![0, 0, 0, 255]), "2 行目の上の縁取りは黒: {band:?}");
        assert!(band.iter().any(|p| p == &vec![0, 0, 255, 255]), "1 行目の下の縁取りは青: {band:?}");
        let first_blue = band.iter().position(|p| p == &vec![0, 0, 255, 255]).unwrap();
        // (塗りとの境の画素は、灰色のことがある)
        assert!(band[..first_blue].iter().all(|p| p[2].saturating_sub(p[0]) < 128), "黒の帯の中に青が混じらない: {band:?}");
    }

    /// 色送りの始まり: 進みが少しだけなら、行の頭の字の外側の縁取りはまだ元の色 (境は縁取りの外から動き出す)
    #[test]
    fn karaoke_starts_outside_outline() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 60.0, outline_width: 6.0, color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■■", &st, [1.0, 1.0]) else { return };
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 0.5);
        e.set("feather", 0.0);
        e.set("edge", 1.0);
        e.set("edge_color", pack_rgba([0, 0, 255, 255]));
        let p = crate::textfx::paint(&[e], boxes, 1.0, 7.0, None).unwrap();
        let img = r.render_painted("■■", &st, [1.0, 1.0], Some(&p)).unwrap();
        let mid = img.h / 2;
        let row: Vec<&[u8]> = (0..img.w).map(|x| &img.data[((mid * img.w + x) * 4) as usize..((mid * img.w + x) * 4 + 4) as usize]).collect();
        let first = row.iter().position(|p| p[3] == 255).unwrap();
        assert_eq!(row[first], &[0, 0, 0, 255], "左端の縁取りはまだ黒");
        // 進み 100% では行の右端の縁取りまで青
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 100.0);
        e.set("edge", 1.0);
        e.set("edge_color", pack_rgba([0, 0, 255, 255]));
        let p = crate::textfx::paint(&[e], r.line_boxes_xy("■■", &st, [1.0, 1.0]).unwrap(), 1.0, 7.0, None).unwrap();
        assert_eq!(p.wipe[0], f64::INFINITY);
    }

    /// 行の箱は空白を除く: 行の終わりの空白・空白だけの行は色送りの時間を使わない
    #[test]
    fn line_boxes_skip_spaces() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 50.0, outline_width: 0.0, align: lemonteavideo_core::TextAlign::Left, ..Default::default() };
        let Ok(b) = r.line_boxes_xy("歌  \n　\n歌", &st, [1.0, 1.0]) else { return };
        let one = r.line_boxes_xy("歌", &st, [1.0, 1.0]).unwrap().lines[0];
        assert!(((b.lines[0].1 - b.lines[0].0) - (one.1 - one.0)).abs() < 1e-6, "{:?} {:?}", b.lines[0], one);
        assert_eq!(b.lines[1].0, b.lines[1].1);
        // 3 行の色送りで、進み 50% = 1 行目が終わったところ (空白の行は 0 の幅)
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 50.0);
        let p = crate::textfx::paint(&[e], b, 1.0, 0.0, None).unwrap();
        assert_eq!(p.wipe[0], f64::INFINITY);
        assert_eq!(p.wipe[2], f64::NEG_INFINITY);
    }

    /// 透明な色へのグラデーション・色送りは、不透明度を掛けた値で混ぜる (透明な端の色に引っ張られて暗くならない)
    #[test]
    fn mixes_with_premultiplied_alpha() {
        let m = mix([255, 255, 255, 255], [0, 0, 0, 0], 0.5);
        assert!((m[0] - 255.0).abs() < 1e-3 && (m[3] - 127.5).abs() < 1e-3, "{m:?}");
        assert_eq!(mix([10, 20, 30, 255], [200, 100, 50, 255], 1.0), [200.0, 100.0, 50.0, 255.0]);
    }

    /// まとまりの色の変え方: 位置で見た目が変わらないときは位置を鍵に入れない (同じ字の画像を使い回す)
    #[test]
    fn unit_paint_drops_position_when_unused() {
        let p = TextPaint { wipe: vec![f64::INFINITY], wipe_fill: Some([255, 0, 0, 255]), boxes: None, ..Default::default() };
        let a = p.for_unit(0, 10.0, 0.0, 20.0);
        let b = p.for_unit(0, 80.0, 0.0, 20.0);
        assert_eq!(a, b);
        assert_eq!(a.origin, (0.0, 0.0));
        // 境がまとまりの中なら位置を持つ
        let q = TextPaint { wipe: vec![15.0], ..p };
        assert_eq!(q.for_unit(0, 10.0, 0.0, 20.0).origin, (10.0, 0.0));
    }

    /// 色送りの途中でシャドウの形を使い回しても、毎回作り直したときと同じ絵
    #[test]
    fn live_shadow_cache_is_exact() {
        let st = TextStyle { size: 50.0, outline_width: 3.0, shadow: Some(lemonteavideo_core::TextShadow::default()), ..Default::default() };
        let mut r = TextRenderer::default();
        let Ok(boxes) = r.line_boxes_xy("歌詞", &st, [1.0, 1.0]) else { return };
        let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
        e.set("progress", 40.0);
        let p = crate::textfx::paint(&[e.clone()], boxes.clone(), 1.0, 4.0, None).unwrap();
        assert!(p.is_live());
        let a = r.render_painted("歌詞", &st, [1.0, 1.0], Some(&p)).unwrap();
        e.set("progress", 60.0);
        let p2 = crate::textfx::paint(&[e], boxes, 1.0, 4.0, None).unwrap();
        let b = r.render_painted("歌詞", &st, [1.0, 1.0], Some(&p2)).unwrap();
        assert_eq!(r.shadows.len(), 1, "シャドウの形を 1 つ覚えて使い回す");
        let mut fresh = TextRenderer::default();
        assert_eq!(fresh.render_painted("歌詞", &st, [1.0, 1.0], Some(&p2)).unwrap(), b);
        assert_ne!(a, b);
    }

    /// 1 文字ずつの色送り: 境は字と字のあいだで、字の中で分かれない。右からなら右の字から塗り替わる
    #[test]
    fn karaoke_steps_and_reverse() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 50.0, outline_width: 0.0, ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■■■■", &st, [1.0, 1.0]) else { return };
        let spans = r.unit_spans_xy("■■■■", &st, 0, [1.0, 1.0]).unwrap();
        assert_eq!(spans[0].len(), 4);
        let mk = |progress: f64, unit: f64, dir: f64| {
            let mut e = VideoEffect::new(EffectKind::TextKaraoke, 1);
            e.set("progress", progress);
            e.set("wipe_unit", unit);
            e.set("direction", dir);
            e.set("color", pack_rgba([255, 0, 0, 255]));
            let steps = (unit >= 0.5).then(|| spans.clone());
            crate::textfx::paint(&[e], boxes.clone(), 1.0, 0.0, steps.as_deref()).unwrap()
        };
        let xs: Vec<f64> = r.units("■■■■", &st, 0).unwrap().iter().map(|u| u.cx).collect();
        let red = |p: &TextPaint, r: &mut TextRenderer| -> Vec<bool> {
            let img = r.render_painted("■■■■", &st, [1.0, 1.0], Some(p)).unwrap();
            xs.iter().map(|cx| { let x = (img.w as f64 / 2.0 + cx) as u32; let i = ((img.h / 2 * img.w + x) * 4) as usize; img.data[i] == 255 && img.data[i + 1] == 0 }).collect()
        };
        // 進み 30%: 滑らかなら 2 文字目の途中 (中心はまだ)、1 文字ずつなら頭が来た 2 文字目まで全部
        assert_eq!(red(&mk(30.0, 0.0, 0.0), &mut r), vec![true, false, false, false]);
        let p = mk(30.0, 1.0, 0.0);
        assert_eq!(p.wipe_feather, 0.0);
        assert!((p.wipe[0] - (spans[0][1].1 + spans[0][2].0) / 2.0).abs() < 1e-9, "{:?}", p.wipe);
        assert_eq!(red(&p, &mut r), vec![true, true, false, false]);
        // 右から: 30% なら右の 2 文字
        assert_eq!(red(&mk(30.0, 1.0, 1.0), &mut r), vec![false, false, true, true]);
        assert_eq!(red(&mk(10.0, 0.0, 1.0), &mut r), vec![false, false, false, false]);
        assert_eq!(red(&mk(100.0, 0.0, 1.0), &mut r), vec![true, true, true, true]);
        // 0% はどれも塗り替えない
        assert_eq!(red(&mk(0.0, 1.0, 0.0), &mut r), vec![false; 4]);
    }

    /// 単語ずつの区切り: 空白で分ける
    #[test]
    fn word_spans() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 40.0, outline_width: 0.0, ..Default::default() };
        let Ok(sp) = r.unit_spans_xy("ab cd\nef", &st, 1, [1.0, 1.0]) else { return };
        assert_eq!((sp[0].len(), sp[1].len()), (2, 1));
        assert!(sp[0][0].1 < sp[0][1].0);
    }

    /// 動きの頭の色: 塗りだけをその色へ混ぜる (縁取りはそのまま)
    #[test]
    fn tint_mixes_fill_only() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 60.0, outline_width: 4.0, color: "#FFFFFF".into(), outline_color: "#000000".into(), ..Default::default() };
        let p = TextPaint { tint: Some(([255, 0, 0, 255], 0.5)), ..Default::default() };
        let Ok(img) = r.render_painted("■", &st, [1.0, 1.0], Some(&p)) else { return };
        let at = |x: u32, y: u32| img.data[((y * img.w + x) * 4) as usize..((y * img.w + x) * 4 + 4) as usize].to_vec();
        assert_eq!(at(img.w / 2, img.h / 2), vec![255, 128, 128, 255]);
        let mid = img.h / 2;
        let first = (0..img.w).find(|&x| at(x, mid)[3] == 255).unwrap();
        assert_eq!(at(first, mid), vec![0, 0, 0, 255]);
    }

    /// 16 ビット (HDR): 狭い色の幅のグラデーションでも段が 8 ビットより細かく、8 ビットに丸めると 8 ビットで描いたものとほぼ同じ。
    /// 色を混ぜないとき (2 重の縁取りだけ) は 8 ビットのまま。シャドウも 16 ビットに敷く
    #[test]
    fn deep_gradient_is_smooth() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 200.0, outline_width: 0.0, shadow: Some(lemonteavideo_core::TextShadow::default()), ..Default::default() };
        let Ok(boxes) = r.line_boxes_xy("■", &st, [1.0, 1.0]) else { return };
        // PQ の 100〜203 nits ほどの幅 (8 ビットで 20 段ほど)
        let p8 = TextPaint { grad_fill: Some(([128, 128, 128, 255], [148, 148, 148, 255])), boxes: Some(boxes), ..Default::default() };
        let p16 = TextPaint { deep: true, ..p8.clone() };
        let a = r.render_painted("■", &st, [1.0, 1.0], Some(&p8)).unwrap();
        let b = r.render_painted("■", &st, [1.0, 1.0], Some(&p16)).unwrap();
        assert!(!a.deep && b.deep && b.data.len() == a.data.len() * 2 && (a.w, a.h) == (b.w, b.h));
        let row = b.h as usize / 2;
        let levels = |img: &RgbaImage| {
            let bpp = if img.deep { 8 } else { 4 };
            let mut v: Vec<u32> = (0..img.w as usize).map(|x| &img.data[(row * img.w as usize + x) * bpp..][..bpp]).filter(|p| get_px(p)[3] >= 254.5).map(|p| (get_px(p)[0] * 256.0) as u32).collect();
            v.dedup();
            v.len()
        };
        assert!(levels(&b) > levels(&a) * 4, "{} {}", levels(&b), levels(&a));
        for (pa, pb) in a.data.chunks(4).zip(b.data.chunks(8)) {
            let c = get_px(pb);
            assert!((0..4).all(|k| (c[k] - pa[k] as f32).abs() <= 1.0), "{pa:?} {c:?}");
        }
        // 2 重の縁取りだけ (色を混ぜない) は 8 ビット
        let ring = TextPaint { deep: true, border: 4.0, border_color: [255, 0, 0, 255], ..Default::default() };
        assert!(!r.render_painted("■", &st, [1.0, 1.0], Some(&ring)).unwrap().deep);
    }

    /// 縦書き: 列は右から左、字は上から下。英字は寝かせる (送りの分だけ縦に並ぶ)。列の箱・まとまりも縦。
    /// 色送りは上から進む。大きさは measure と同じ
    #[test]
    fn vertical_text() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 80.0, outline_width: 0.0, vertical: true, color: "#FFFFFF".into(), align: TextAlign::Left, ..Default::default() };
        let Ok(img) = r.render("縦書き\nあい", &st) else { return };
        assert_eq!(r.measure("縦書き\nあい", &st).unwrap(), (img.w, img.h));
        // 2 列 (幅は 1 全角 + 列の間隔)、3 字の高さ
        assert!(img.h > img.w && (img.h as f64 - 240.0).abs() < 12.0 && (img.w as f64 - (80.0 + 100.0)).abs() < 12.0, "{}x{}", img.w, img.h);
        let alpha = |x: u32, y: u32| img.data[((y * img.w + x) * 4 + 3) as usize];
        let ink = |x0: u32, x1: u32, y0: u32, y1: u32| (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| alpha(x, y) > 128).count();
        // 1 行目は右の列 (上から下まで)、2 行目は左の列で上から 2 字だけ (揃えは上。下の 1/4 は空)
        let (w, h) = (img.w, img.h);
        assert!(ink(w / 2, w, 0, h / 3) > 0 && ink(w / 2, w, 2 * h / 3, h) > 0);
        assert!(ink(0, w / 2, 0, h / 3) > 0 && ink(0, w / 2, 3 * h / 4, h) == 0);
        // 列の箱とまとまり
        let b = r.line_boxes_xy("縦書き\nあい", &st, [1.0, 1.0]).unwrap();
        assert!(b.lines[0].2 > 0.0 && b.lines[1].2 < 0.0 && b.lines[0].1 - b.lines[0].0 > b.lines[1].1 - b.lines[1].0, "{b:?}");
        let u = r.units("縦書き\nあい", &st, 0).unwrap();
        assert_eq!(u.len(), 5);
        assert!(u[0].cy < u[1].cy && u[1].cy < u[2].cy && u[0].cx == u[1].cx && u[3].cx < u[0].cx, "{u:?}");
        assert_eq!(r.unit_spans_xy("縦書き\nあい", &st, 0, [1.0, 1.0]).unwrap()[0].len(), 3);
        // 英字は寝かせる: 字の高さは送りの分 (1 全角より短い)、幅は字の高さの分
        let ab = r.render("ii", &st).unwrap();
        assert!(ab.h < 80 + 10, "{}x{}", ab.w, ab.h);
        // 色送り 50%: 上が塗り替わり、下はそのまま
        let one = TextStyle { align: TextAlign::Left, ..st.clone() };
        let boxes = r.line_boxes_xy("■■■■", &one, [1.0, 1.0]).unwrap();
        let mut k = lemonteavideo_core::effects::VideoEffect::new(lemonteavideo_core::effects::EffectKind::TextKaraoke, 1);
        k.set("progress", 50.0);
        k.set("feather", 0.0);
        k.set("color", lemonteavideo_core::keyframe::pack_rgba([255, 0, 0, 255]));
        let mut p = crate::textfx::paint(&[k], boxes, 1.0, 1.0, None).unwrap();
        p.vertical = true;
        let img = r.render_painted("■■■■", &one, [1.0, 1.0], Some(&p)).unwrap();
        let px = |y: u32| img.data[((y * img.w + img.w / 2) * 4) as usize..][..4].to_vec();
        assert_eq!(px(img.h * 3 / 8), vec![255, 0, 0, 255]);
        assert_eq!(px(img.h * 5 / 8), vec![255, 255, 255, 255]);
    }

    /// 縦書きの見本を書き出す (`LTV_VERT_DUMP=<ファイル>`。幅・高さ (4 バイトずつ) と RGBA)
    #[test]
    #[ignore]
    fn vertical_dump() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 72.0, outline_width: 4.0, vertical: true, ..Default::default() };
        let img = r.render("縦書きの歌詞、「かっこ」。\nLemonTea ビデオ ー〜\nちょっと！？ 2026年", &st).unwrap();
        if let Some(p) = std::env::var_os("LTV_VERT_DUMP") {
            let mut b = img.w.to_le_bytes().to_vec();
            b.extend(img.h.to_le_bytes());
            b.extend(&img.data);
            std::fs::write(p, b).unwrap();
        }
    }

    fn part(ranges: &[[usize; 2]], color: &str) -> lemonteavideo_core::TextPart {
        lemonteavideo_core::TextPart { color: color.into(), ranges: ranges.to_vec(), ..Default::default() }
    }

    /// 下線だけの要素
    fn line(color: &str) -> lemonteavideo_core::TextPart {
        lemonteavideo_core::TextPart { underline: true, ..part(&[], color) }
    }

    /// 画像の中心から (dx, dy) の画素
    fn at(img: &RgbaImage, dx: f64, dy: f64) -> [u8; 4] {
        let (x, y) = ((img.w as f64 / 2.0 + dx).floor() as usize, (img.h as f64 / 2.0 + dy).floor() as usize);
        let i = (y * img.w as usize + x) * 4;
        [img.data[i], img.data[i + 1], img.data[i + 2], img.data[i + 3]]
    }

    /// 文字の要素の色: 要素の字だけがその色になり、形・縁取り・ほかの字は変わらない（改行も 1 文字と数える。縦書きも同じ）
    #[test]
    fn parts_color_their_chars() {
        let mut r = TextRenderer::default();
        for vertical in [false, true] {
            let st = TextStyle { size: 60.0, outline_width: 4.0, vertical, ..Default::default() };
            let text = "■■\n■■■";
            let Ok(plain) = r.render(text, &st) else { return };
            let colored = TextStyle { parts: vec![part(&[[1, 2]], "#FF0000"), part(&[[3, 4], [4, 5]], "#00FF00")], ..st.clone() };
            let img = r.render(text, &colored).unwrap();
            assert_eq!((img.w, img.h), (plain.w, plain.h));
            assert!(img.data.chunks(4).zip(plain.data.chunks(4)).all(|(a, b)| a[3] == b[3]), "形が変わらない");
            let units = r.units(text, &st, 0).unwrap();
            assert_eq!(units.iter().map(|u| u.start).collect::<Vec<_>>(), [0, 1, 3, 4, 5]);
            let want = [[255, 255, 255, 255], [255, 0, 0, 255], [0, 255, 0, 255], [0, 255, 0, 255], [255, 255, 255, 255]];
            for (u, c) in units.iter().zip(want) {
                assert_eq!(at(&img, u.cx, u.cy + 2.0), c, "縦書き {vertical}: {} 番目の字", u.start);
            }
            // 縁取りの色はそのまま
            assert!(img.data.chunks(4).filter(|p| *p == [0, 0, 0, 255]).count() > 500);
            // 重なる範囲は後ろのものが勝つ。読めない色・範囲の外は文字の色のまま
            let over = TextStyle { parts: vec![part(&[[0, 5]], "#FF0000"), part(&[[1, 2]], "#0000FF"), part(&[[4, 5]], "nope"), part(&[[50, 90]], "#00FF00")], ..st.clone() };
            let img = r.render(text, &over).unwrap();
            assert_eq!(at(&img, units[1].cx, units[1].cy + 2.0), [0, 0, 255, 255]);
            assert_eq!(at(&img, units[0].cx, units[0].cy + 2.0), [255, 0, 0, 255]);
            assert_eq!(at(&img, units[4].cx, units[4].cy + 2.0), [255, 255, 255, 255]);
        }
    }

    /// 下線: ベースラインから距離の分だけ下に、行の頭の字から終わりの字まで（外側の空白を除く）引く。間の空白にも引く
    #[test]
    fn underline_position_and_length() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 100.0, outline_width: 0.0, ..Default::default() };
        let text = " HI HH  ";
        let Ok(boxes) = r.line_boxes_xy(text, &st, [1.0, 1.0]) else { return };
        let (left, right, _) = boxes.lines[0];
        // H の下の端 = ベースライン
        let plain = r.render(text, &st).unwrap();
        let rows = |img: &RgbaImage| (0..img.h).filter(|y| (0..img.w).any(|x| img.data[((y * img.w + x) * 4 + 3) as usize] > 128)).map(|y| y as f64 - img.h as f64 / 2.0).collect::<Vec<_>>();
        let base = rows(&plain).last().unwrap() + 1.0;
        for (width, gap) in [(6.0, 10.0), (12.0, 40.0), (5.0, -40.0)] {
            let lined = TextStyle { parts: vec![line("#FF0000")], underline: Some(lemonteavideo_core::TextUnderline { width, gap }), ..st.clone() };
            let img = r.render(text, &lined).unwrap();
            assert_eq!(img.w % 2, plain.w % 2, "文字の位置が変わらない");
            // 線の真ん中の行（字の間の空白の所）
            let y = base + gap + width / 2.0;
            let row: Vec<f64> = (0..img.w).map(|x| x as f64 + 0.5 - img.w as f64 / 2.0).filter(|&x| at(&img, x, y)[3] > 128).collect();
            assert!((row[0] - 0.5 - left).abs() <= 1.0 && (row[row.len() - 1] + 0.5 - right).abs() <= 1.0, "{width}/{gap}: 線 {}..{}、字 {left}..{right}", row[0], row[row.len() - 1]);
            assert_eq!(row.len() as f64, row[row.len() - 1] - row[0] + 1.0, "途切れない");
            // 太さ: 2 つの単語の間の空白の列で数える
            let gap_x = {
                let u = r.units(text, &st, 1).unwrap();
                (u[0].cx + u[0].len / 2.0 + u[1].cx - u[1].len / 2.0) / 2.0
            };
            let thick: f64 = (0..img.h).map(|y| at(&img, gap_x, y as f64 + 0.5 - img.h as f64 / 2.0)[3] as f64 / 255.0).sum();
            assert!((thick - width).abs() < 0.05, "{width}/{gap}: 太さ {thick}");
        }
        // 太さ 0 は付けないのと同じ
        let none = TextStyle { parts: vec![line("#FF0000")], underline: Some(lemonteavideo_core::TextUnderline { width: 0.0, gap: 5.0 }), ..st.clone() };
        assert_eq!(r.render(text, &none).unwrap(), plain);
    }

    /// 下線の色: 下線を持つ要素がなければ上の字と同じ色、あればその要素の色。下線に掛かる字は下線の上に重なる。縁取り・シャドウは下線にも付く
    #[test]
    fn underline_colors() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 100.0, outline_width: 5.0, parts: vec![part(&[[1, 2]], "#FF0000")], ..Default::default() };
        let line = |color: &str, gap: f64| {
            let mut o = TextStyle { underline: Some(lemonteavideo_core::TextUnderline { width: 10.0, gap }), ..st.clone() };
            o.parts.extend((!color.is_empty()).then(|| line(color)));
            o
        };
        let Ok(units) = r.units("HHH", &st, 0) else { return };
        let mut colors = |st: &TextStyle| {
            let img = r.render("HHH", st).unwrap();
            // 下から見て最初の、縁取りでない不透明な画素 = 下線の下の端。その 4 画素上（線の中）の色
            units
                .iter()
                .map(|u| {
                    let px = |y: u32| at(&img, u.cx, y as f64 + 0.5 - img.h as f64 / 2.0);
                    let end = (0..img.h).rev().find(|&y| px(y)[3] == 255 && px(y) != [0, 0, 0, 255]).unwrap();
                    px(end - 4)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(colors(&line("", 12.0)), [[255, 255, 255, 255], [255, 0, 0, 255], [255, 255, 255, 255]]);
        assert_eq!(colors(&line("#00FF00", 12.0)), [[0, 255, 0, 255]; 3]);
        // 線の下の縁取り
        let img = r.render("HHH", &line("#00FF00", 12.0)).unwrap();
        let green = (0..img.h).rev().find(|y| at(&img, 0.0, *y as f64 + 0.5 - img.h as f64 / 2.0) == [0, 255, 0, 255]).unwrap();
        assert_eq!(at(&img, 0.0, green as f64 + 3.5 - img.h as f64 / 2.0), [0, 0, 0, 255]);
        // 字に重なる線（距離が負）: 線は字の下に入る（四角の字の真ん中の列には線の色が見えない）
        let img = r.render("■■■", &line("#00FF00", -40.0)).unwrap();
        for u in r.units("■■■", &st, 0).unwrap() {
            assert!((0..img.h).all(|y| at(&img, u.cx, y as f64 + 0.5 - img.h as f64 / 2.0) != [0, 255, 0, 255]));
        }
    }

    /// 要素のグラデーション: 行ごとに、要素の端から端まで（離れた字も通して）始まりの色から終わりの色へ変わる。下線も要素の色なら、下線の
    /// 端から端まで。向き 90 は上から下へ。要素の外の字は変わらない
    #[test]
    fn part_gradient_spans_the_part() {
        let mut r = TextRenderer::default();
        let grad = |ranges: &[[usize; 2]], angle: f64, underline: bool| lemonteavideo_core::TextPart { gradient: Some(lemonteavideo_core::TextPartGradient { color: "#0000FF".into(), angle, ..Default::default() }), underline, ..part(ranges, "#FF0000") };
        for vertical in [false, true] {
            let st = TextStyle { size: 80.0, outline_width: 0.0, vertical, ..Default::default() };
            let text = "■■■■■\n■■";
            let Ok(units) = r.units(text, &st, 0) else { return };
            let mut shot = |p: lemonteavideo_core::TextPart, underline: bool| {
                let st = TextStyle { parts: vec![p], underline: underline.then_some(lemonteavideo_core::TextUnderline { width: 12.0, gap: 10.0 }), ..st.clone() };
                let img = r.render(text, &st).unwrap();
                units.iter().map(|u| at(&img, u.cx, u.cy)).collect::<Vec<_>>()
            };
            // 赤の量から見た、始まりから終わりまでの割合
            let share = |c: [u8; 4]| {
                assert!(c[1] == 0 && c[3] == 255 && c[0] as u32 + c[2] as u32 >= 254, "{c:?}");
                c[2] as f64 / 255.0
            };
            let along = if vertical { 90.0 } else { 0.0 };
            // 1 行目の 1・2・4 番目の字（間の 3 番目は要素の外）と 2 行目の 2 文字: 割合は字の真ん中の位置
            let c = shot(grad(&[[0, 2], [3, 4], [6, 8]], along, false), false);
            for (i, want) in [(0, 0.125), (1, 0.375), (3, 0.875), (5, 0.25), (6, 0.75)] {
                assert!((share(c[i]) - want).abs() < 0.02, "縦書き {vertical} {i}: {:?}", c[i]);
            }
            assert_eq!((c[2], c[4]), ([255; 4], [255; 4]));
            // 逆向き
            let c = shot(grad(&[[0, 2]], along + 180.0, false), false);
            assert!(share(c[0]) > 0.7 && share(c[1]) < 0.3, "{c:?}");
            // 行の向きと直角: 字の真ん中はどれも同じ色
            let c = shot(grad(&[[0, 8]], 90.0 - along, false), false);
            assert!([0, 1, 4, 5, 6].iter().all(|&i| (share(c[i]) - 0.5).abs() < 0.08), "{c:?}");
            // 下線も要素の色なら、下線（5 文字分）の端から端まで
            let c = shot(grad(&[[0, 1], [4, 5]], along, true), true);
            assert!((share(c[0]) - 0.1).abs() < 0.02 && (share(c[4]) - 0.9).abs() < 0.02, "{c:?}");
        }
        // 下線だけの要素: 線の左の端から右の端へ
        let st = TextStyle { size: 80.0, outline_width: 0.0, parts: vec![grad(&[], 0.0, true)], underline: Some(lemonteavideo_core::TextUnderline { width: 12.0, gap: 10.0 }), ..Default::default() };
        let img = r.render("■■■■", &st).unwrap();
        let (left, right, _) = r.line_boxes_xy("■■■■", &st, [1.0, 1.0]).unwrap().lines[0];
        let blue: Vec<u8> = (0..4).map(|i| left + (right - left) * (i as f64 + 0.5) / 4.0).map(|x| (0..img.h).map(|y| at(&img, x, y as f64 + 0.5 - img.h as f64 / 2.0)).find(|c| c[1] == 0 && c[3] == 255).unwrap()[2]).collect();
        assert!(blue.iter().zip([32, 96, 159, 223]).all(|(a, b)| a.abs_diff(b) <= 4), "{blue:?}");
        // 読めない 2 色目は 1 色のまま
        let mut bad = grad(&[[0, 8]], 0.0, false);
        bad.gradient.as_mut().unwrap().color = "nope".into();
        let img = r.render("■■■■", &TextStyle { parts: vec![bad], size: 80.0, ..Default::default() }).unwrap();
        assert_eq!(at(&img, 100.0, 0.0), [255, 0, 0, 255]);
    }

    /// くり返すグラデーション: 要素・行によらず、文字全体の端から端までに決めた回数の 1 つの波になる（要素どうしでつながる）。
    /// 進めると、向きの方へ動く。下線だけの要素も同じ波
    #[test]
    fn repeating_gradient_is_one_wave() {
        let mut r = TextRenderer::default();
        for vertical in [false, true] {
            let along = if vertical { 90.0 } else { 0.0 };
            let wave = |ranges: &[[usize; 2]], angle: f64, repeat: f64, shift: f64, underline: bool| {
                let gradient = Some(lemonteavideo_core::TextPartGradient { color: "#0000FF".into(), angle, repeat, speed: 1.0, shift });
                lemonteavideo_core::TextPart { gradient, underline, ..part(ranges, "#FF0000") }
            };
            let st = TextStyle { size: 80.0, outline_width: 0.0, vertical, ..Default::default() };
            let text = "■■■■■■■\n■■■";
            let Ok(units) = r.units(text, &st, 0) else { return };
            let line = r.line_boxes_xy(text, &st, [1.0, 1.0]).unwrap().lines[0];
            // 文字の真ん中の、文字全体（1 行目の端から端）の中の位置
            let place = |u: &TextUnit| ((if vertical { u.cy } else { u.cx }) - line.0) / (line.1 - line.0);
            for (angle, repeat, shift) in [(along, 1.0, 0.0), (along, 2.0, 0.25), (along, 0.5, 0.0), (along + 180.0, 1.5, 0.6)] {
                let parts = vec![wave(&[[0, 2], [9, 10]], angle, repeat, shift, false), wave(&[[2, 7], [8, 9], [10, 11]], angle, repeat, shift, false)];
                let img = r.render(text, &TextStyle { parts, ..st.clone() }).unwrap();
                for u in &units {
                    let c = at(&img, u.cx, u.cy);
                    let s = if angle == along { place(u) } else { 1.0 - place(u) };
                    let want = 0.5 - 0.5 * (std::f64::consts::TAU * (repeat * s - shift)).cos();
                    assert!(c[1] == 0 && c[3] == 255 && (c[2] as f64 / 255.0 - want).abs() < 0.03, "縦書き {vertical} {angle}/{repeat}/{shift} {} 番目: {c:?} / {want:.3}", u.start);
                }
            }
            // 進めると向きの方へ: 終わりの色の山が、真ん中 (4 番目の字) から後ろ (6 番目) へ
            let peak = |r: &mut TextRenderer, shift: f64| {
                let img = r.render(text, &TextStyle { parts: vec![wave(&[[0, 11]], along, 1.0, shift, false)], ..st.clone() }).unwrap();
                (0..7).max_by_key(|&i| at(&img, units[i].cx, units[i].cy)[2]).unwrap()
            };
            assert_eq!((peak(&mut r, 0.0), peak(&mut r, 2.0 / 7.0)), (3, 5));
        }
        // 下線だけの要素も、上の字と同じ波
        let part2 = |ranges: &[[usize; 2]], underline: bool| {
            let gradient = Some(lemonteavideo_core::TextPartGradient { color: "#0000FF".into(), repeat: 2.0, shift: 0.1, ..Default::default() });
            lemonteavideo_core::TextPart { gradient, underline, ..part(ranges, "#FF0000") }
        };
        let st = TextStyle { size: 80.0, outline_width: 0.0, parts: vec![part2(&[[0, 5]], false), part2(&[], true)], underline: Some(lemonteavideo_core::TextUnderline { width: 12.0, gap: 14.0 }), ..Default::default() };
        let img = r.render("■■■■■", &st).unwrap();
        for u in r.units("■■■■■", &st, 0).unwrap() {
            let column: Vec<[u8; 4]> = (0..img.h).map(|y| at(&img, u.cx, y as f64 + 0.5 - img.h as f64 / 2.0)).collect();
            // 字と下線の 2 つに分かれている
            let bars = column.windows(2).filter(|w| w[0][3] < 255 && w[1][3] == 255).count();
            let ink: Vec<u8> = column.iter().filter(|c| c[3] == 255).map(|c| c[2]).collect();
            assert!(bars == 2 && ink.iter().all(|c| c.abs_diff(ink[0]) <= 1), "字と下線が同じ色: {bars} 本 {ink:?}");
        }
    }

    /// 流れるグラデーションでは、字の形とシャドウの形を 1 つ覚えて使い回す（毎フレーム変わるのは色だけ）。絵は、覚えずに描いたものと同じ
    #[test]
    fn flowing_text_reuses_the_shape() {
        let mut r = TextRenderer::default();
        let st = |shift: f64| {
            let gradient = Some(lemonteavideo_core::TextPartGradient { color: "#00FFFF".into(), repeat: 1.0, speed: 0.5, shift, ..Default::default() });
            TextStyle { shadow: Some(Default::default()), parts: vec![lemonteavideo_core::TextPart { gradient, ..part(&[[0, 1]], "#FF0000") }], ..Default::default() }
        };
        let Ok(a) = r.render("歌詞", &st(0.0)) else { return };
        let b = r.render("歌詞", &st(0.3)).unwrap();
        assert_eq!((r.shapes.len(), r.shadows.len()), (1, 1));
        assert_eq!(TextRenderer::default().render("歌詞", &st(0.3)).unwrap(), b);
        assert_ne!(a, b);
        // 流れない文字の形は覚えない
        r.render("歌詞", &TextStyle { parts: Vec::new(), ..st(0.0) }).unwrap();
        assert_eq!(r.shapes.len(), 1);
    }

    /// 縦書きの下線は列の右側
    #[test]
    fn vertical_underline_is_on_the_right() {
        let mut r = TextRenderer::default();
        let st = TextStyle { size: 80.0, outline_width: 0.0, vertical: true, ..Default::default() };
        let lined = TextStyle { parts: vec![line("#FF0000")], underline: Some(lemonteavideo_core::TextUnderline { width: 6.0, gap: 10.0 }), ..st.clone() };
        let Ok(img) = r.render("縦書き", &lined) else { return };
        let red: Vec<(f64, f64)> = (0..img.h).flat_map(|y| (0..img.w).map(move |x| (x, y))).map(|(x, y)| (x as f64 + 0.5 - img.w as f64 / 2.0, y as f64 + 0.5 - img.h as f64 / 2.0)).filter(|&(x, y)| at(&img, x, y) == [255, 0, 0, 255]).collect();
        let (x0, x1) = red.iter().fold((f64::MAX, f64::MIN), |m, p| (m.0.min(p.0), m.1.max(p.0)));
        let (y0, y1) = red.iter().fold((f64::MAX, f64::MIN), |m, p| (m.0.min(p.1), m.1.max(p.1)));
        // 列の中心から右へ 80 × 0.38 + 10 = 40.4 の所に太さ 6、長さは 3 文字
        assert!((x0 - 40.9).abs() <= 1.0 && (x1 - 45.9).abs() <= 1.0, "{x0}..{x1}");
        assert!((y1 - y0 - 239.0).abs() <= 1.0, "{y0}..{y1}");
    }

    #[test]
    fn measure_matches_render() {
        let mut r = TextRenderer::default();
        for (t, size, ow) in [("テキスト", 96.0, 6.0), ("1 行目
2 行目は長い", 40.0, 0.0), ("A", 333.3, 21.0)] {
            let style = TextStyle { size, outline_width: ow, ..Default::default() };
            let img = r.render(t, &style).unwrap();
            assert_eq!(r.measure(t, &style).unwrap(), (img.w, img.h));
        }
    }

    /// タイ文字: 声調の記号は、母音の記号の上に重ねて描く（同じ所に重ならない）。上下に付く記号は、前の字と 1 つのまとまりになる
    #[test]
    fn thai_marks_stack_and_stay_with_their_letter() {
        let Some(font) = ["LeelaUIb.ttf", "tahoma.ttf", "NotoSansThai-Bold.ttf", "NotoSansThai-Regular.ttf"].into_iter().find(|f| font_available(f)) else {
            return lemonteavideo_core::testsupport::skip_optional("タイ文字のフォント");
        };
        let st = TextStyle { font: font.into(), size: 100.0, outline_width: 0.0, shadow: None, ..Default::default() };
        let mut r = TextRenderer::default();
        let text = "น้ำใส ที่นี้ 4K";
        let units = r.units(text, &st, 0).unwrap();
        assert_eq!(units.iter().map(|u| u.text.as_str()).collect::<Vec<_>>(), ["น้ำ", "ใ", "ส", "ที่", "นี้", "4", "K"]);
        assert_eq!(units.iter().map(|u| u.start).collect::<Vec<_>>(), [0, 3, 4, 6, 9, 13, 14]);
        assert_eq!(text.chars().filter(|c| !c.is_whitespace() && !joins_previous(*c)).count(), units.len());
        // 色送りの区切りも同じ数・同じ所。記号は幅を取らない
        let spans = r.unit_spans_xy(text, &st, 0, [1.0, 1.0]).unwrap().remove(0);
        assert_eq!(spans.len(), units.len());
        for (s, u) in spans.iter().zip(&units) {
            assert!(((s.0 + s.1) / 2.0 - u.cx).abs() < 0.01 && (s.1 - s.0 - u.len).abs() < 0.01, "{s:?} {u:?}");
        }
        assert_eq!(r.measure("นี้", &st).unwrap(), r.measure("น", &st).unwrap());
        // 塗った一番上の行（字の大きさは 100）
        let mut top = |t: &str| {
            let i = r.render(t, &st).unwrap();
            (0..(i.w * i.h) as usize).find(|p| i.data[p * 4 + 3] > 128).unwrap() / i.w as usize
        };
        let (plain, vowel, tone, both) = (top("น"), top("นี"), top("น้"), top("นี้"));
        assert!(both + 10 < vowel && both + 10 < tone && vowel < plain, "声調が母音の上にない: {plain} {vowel} {tone} {both}");
    }

    #[test]
    fn renders_japanese_with_outline() {
        let mut r = TextRenderer::default();
        let style = TextStyle { size: 64.0, outline_width: 4.0, ..Default::default() };
        let img = r.render("こんにちは\nLemonTea", &style).unwrap();
        assert!(img.w > 200 && img.h > 100, "{}x{}", img.w, img.h);
        // 白い塗りと黒い縁取りの両方がある
        let px: Vec<&[u8]> = img.data.chunks(4).filter(|p| p[3] == 255).collect();
        assert!(px.iter().any(|p| p[0] == 255 && p[1] == 255 && p[2] == 255));
        assert!(px.iter().any(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
    }
}

#[cfg(test)]
mod bench {
    use super::*;
    /// 大きい文字を描く時間（`cargo test --release -p lemonteavideo-render text_speed -- --ignored --nocapture`）
    #[test]
    #[ignore]
    fn text_speed() {
        let mut r = TextRenderer::default();
        for size in [96.0, 300.0, 600.0, 1200.0] {
            let style = TextStyle { size, outline_width: size / 16.0, ..Default::default() };
            let t0 = std::time::Instant::now();
            let img = r.render("テキスト", &style).unwrap();
            println!("大きさ {size}: {}x{} {:.0} ms", img.w, img.h, t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

//! タイルの素材: 1 本のファイルの中の何本かの映像トラックが、1 枚の大きなフレーム（16K・32K など）を分けたもの。
//!
//! NVDEC・NVENC の HEVC / AV1 は 1 枚が 8192x8192 までなので、16K（16384x12288 など）はそのままでは GPU でデコードできない。
//! 2x2 などに分けた映像（タイル）を 1 本のファイルに入れておき、タイルごとに別のデコーダー（NVDEC が 2 基なら 2 基に振り分けられる。
//! GPU が何台かあれば `LEMONTEAVIDEO_TILE_GPUS` で GPU を割り当てる）で読み、時刻をそろえて 1 枚につなぐ（`TileSet`）。
//!
//! どの映像トラックがどこのタイルかは、映像トラックの title（と `tile` のタグ）から読む（`position_of`）:
//! - 位置の言葉: `TL` / `TR` / `BL` / `BR`（`top-left` など、`左上` などでも）。2x2 のとき
//! - 行と列: `r0c1`、`row 0 col 1`（0 から数える）
//! - 画素の位置: `8192x6144+8192+0`（幅x高さ+X+Y。ImageMagick の書き方）
//!
//! 2 本以上の映像トラックに位置があり、それで欠けのない格子になるときだけタイルの素材とする。
//! `LEMONTEAVIDEO_TILES=0` で見分けない（映像トラックを別々に扱う、今までの形）。
//! title に位置が書いていないファイルは、素材の映像の設定で並びを手で指定できる（`SourceFx::tiles`・`manual_layout`）。
//!
//! もう 1 つの形: 1 本の HEVC の映像の中のタイル（NVENC でタイルごとに符号化して `hevc_tiles::merge_file` でつないだ 16K など）。
//! 読みながらタイルの分を切り出して（`hevc_tiles::TileExtract`）、タイルごとに別のデコーダーで読む（`hevc_layout`）。

use crate::video::{Frame, VideoDecoder};
use crate::{MediaError, Result};
use ffmpeg_next as ff;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 1 枚のタイル
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    /// ファイルの中のストリームの番号
    pub stream_index: u32,
    /// 格子の列と行（0 から）
    pub col: u32,
    pub row: u32,
    /// 全体の中の位置（画素）と大きさ
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// タイルの並び（全体の大きさと、行ごとに左から並べたタイル）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileLayout {
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
    /// 行の順、行の中は列の順
    pub tiles: Vec<Tile>,
    /// 1 本の HEVC の中のタイル（`hevc_tiles`）: どのタイルも同じ映像トラックで、読みながらタイルの分を切り出して別々のデコーダーで読む
    pub extract: bool,
}

impl TileLayout {
    /// いちばん左上のタイル（素材の映像トラックの代わりに使う）
    pub fn first(&self) -> &Tile {
        &self.tiles[0]
    }

    /// 表示（「2x2 タイル (16384x12288)」）
    pub fn label(&self) -> String {
        tf!("{}x{} タイル ({}x{})", self.cols, self.rows, self.width, self.height)
    }

    /// 全体を `out_w` x `out_h` に縮めた（広げた）ときの、タイルごとの出す大きさ。偶数にそろえる。
    /// 同じ列のタイルは同じ幅、同じ行のタイルは同じ高さになる（タイルの大きさが列・行でそろっているので）
    pub fn tile_out_sizes(&self, out_w: u32, out_h: u32) -> Vec<(u32, u32)> {
        let sx = out_w as f64 / self.width.max(1) as f64;
        let sy = out_h as f64 / self.height.max(1) as f64;
        let ev = |v: f64| ((v / 2.0).floor() as u32 * 2).max(2);
        self.tiles.iter().map(|t| (ev(t.width as f64 * sx), ev(t.height as f64 * sy))).collect()
    }

    /// 範囲 `rect`（全体の中の x, y, 幅, 高さ）の中のタイルだけの並び（位置は範囲の左上から）と、それぞれの元の番号（`tiles` の中の）。
    /// 範囲がタイルの境目にそろっていない（範囲の中のタイルで範囲をちょうど埋められない）なら None
    pub fn region(&self, rect: (u32, u32, u32, u32)) -> Option<(TileLayout, Vec<usize>)> {
        let (rx, ry, rw, rh) = rect;
        let inside: Vec<usize> = (0..self.tiles.len()).filter(|&i| {
            let t = &self.tiles[i];
            t.x >= rx && t.y >= ry && t.x + t.width <= rx + rw && t.y + t.height <= ry + rh
        }).collect();
        let area: u64 = inside.iter().map(|&i| self.tiles[i].width as u64 * self.tiles[i].height as u64).sum();
        if inside.is_empty() || area != rw as u64 * rh as u64 {
            return None;
        }
        let mut xs: Vec<u32> = inside.iter().map(|&i| self.tiles[i].x).collect();
        let mut ys: Vec<u32> = inside.iter().map(|&i| self.tiles[i].y).collect();
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let tiles = inside
            .iter()
            .map(|&i| {
                let t = &self.tiles[i];
                Tile { stream_index: t.stream_index, col: xs.iter().position(|&x| x == t.x).unwrap() as u32, row: ys.iter().position(|&y| y == t.y).unwrap() as u32, x: t.x - rx, y: t.y - ry, width: t.width, height: t.height }
            })
            .collect();
        Some((TileLayout { width: rw, height: rh, cols: xs.len() as u32, rows: ys.len() as u32, tiles, extract: self.extract }, inside))
    }

    /// `tile_out_sizes` でつないだ全体の大きさ
    pub fn joined_size(sizes: &[(u32, u32)], layout: &TileLayout) -> (u32, u32) {
        let w = layout.tiles.iter().zip(sizes).filter(|(t, _)| t.row == 0).map(|(_, s)| s.0).sum();
        let h = layout.tiles.iter().zip(sizes).filter(|(t, _)| t.col == 0).map(|(_, s)| s.1).sum();
        (w, h)
    }
}

/// タイルを見分けるための、映像トラックの情報
#[derive(Clone, Debug)]
pub struct StreamDesc {
    pub index: u32,
    pub width: u32,
    pub height: u32,
    /// title と `tile` のタグをつないだもの
    pub label: String,
    /// フレームレート（そろっていなければタイルにしない）
    pub rate: (i32, i32),
}

/// タイルの位置
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pos {
    /// 格子の列と行
    Cell(u32, u32),
    /// 画素の位置
    Pixel(u32, u32),
}

/// 文字から位置を読む（なければ None）
fn position_of(label: &str) -> Option<Pos> {
    if let Some(p) = geometry(label) {
        return Some(p);
    }
    // 日本語の位置の言葉
    for (k, c, r) in [("左上", 0, 0), ("右上", 1, 0), ("左下", 0, 1), ("右下", 1, 1)] {
        if label.contains(k) {
            return Some(Pos::Cell(c, r));
        }
    }
    let up = label.to_ascii_uppercase();
    let toks: Vec<&str> = up.split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty()).collect();
    for t in &toks {
        match *t {
            "TL" => return Some(Pos::Cell(0, 0)),
            "TR" => return Some(Pos::Cell(1, 0)),
            "BL" => return Some(Pos::Cell(0, 1)),
            "BR" => return Some(Pos::Cell(1, 1)),
            _ => {}
        }
        // r0c1
        if let Some(rest) = t.strip_prefix('R') {
            if let Some((r, c)) = rest.split_once('C') {
                if let (Ok(r), Ok(c)) = (r.parse(), c.parse()) {
                    return Some(Pos::Cell(c, r));
                }
            }
        }
    }
    // row 0 col 1
    let num_after = |key: &[&str]| toks.windows(2).find(|w| key.contains(&w[0])).and_then(|w| w[1].parse::<u32>().ok());
    if let (Some(r), Some(c)) = (num_after(&["ROW"]), num_after(&["COL", "COLUMN"])) {
        return Some(Pos::Cell(c, r));
    }
    // top-left など
    let has = |k: &str| toks.contains(&k);
    let v = if has("TOP") || has("UPPER") { Some(0) } else if has("BOTTOM") || has("LOWER") { Some(1) } else { None };
    let h = if has("LEFT") { Some(0) } else if has("RIGHT") { Some(1) } else { None };
    if let (Some(r), Some(c)) = (v, h) {
        return Some(Pos::Cell(c, r));
    }
    None
}

/// `幅x高さ+X+Y` を探す
fn geometry(s: &str) -> Option<Pos> {
    let b = s.as_bytes();
    let num = |i: &mut usize| -> Option<u32> {
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        (*i > st).then(|| s[st..*i].parse().ok()).flatten()
    };
    for start in 0..b.len() {
        if !b[start].is_ascii_digit() || (start > 0 && b[start - 1].is_ascii_digit()) {
            continue;
        }
        let mut i = start;
        let Some(_w) = num(&mut i) else { continue };
        if i >= b.len() || !(b[i] == b'x' || b[i] == b'X') {
            continue;
        }
        i += 1;
        let Some(_h) = num(&mut i) else { continue };
        if i >= b.len() || b[i] != b'+' {
            continue;
        }
        i += 1;
        let Some(x) = num(&mut i) else { continue };
        if i >= b.len() || b[i] != b'+' {
            continue;
        }
        i += 1;
        let Some(y) = num(&mut i) else { continue };
        return Some(Pos::Pixel(x, y));
    }
    None
}

/// 映像トラックの一覧からタイルの並びを見分ける（タイルでなければ None）
pub fn detect(streams: &[StreamDesc]) -> Option<TileLayout> {
    let with: Vec<(&StreamDesc, Pos)> = streams.iter().filter_map(|s| Some((s, position_of(&s.label)?))).collect();
    if with.len() < 2 {
        return None;
    }
    // フレームレートがそろっていること
    if with.iter().any(|(s, _)| s.rate != with[0].0.rate) {
        return None;
    }
    // 画素の位置で書いたものと格子で書いたものが混ざっていたら、多い方に合わせない（タイルにしない）
    let pixel = matches!(with[0].1, Pos::Pixel(..));
    if with.iter().any(|(_, p)| matches!(p, Pos::Pixel(..)) != pixel) {
        return None;
    }
    // (列, 行) を決める
    let cells: Vec<(u32, u32)> = if pixel {
        let mut xs: Vec<u32> = with.iter().map(|(_, p)| if let Pos::Pixel(x, _) = p { *x } else { 0 }).collect();
        let mut ys: Vec<u32> = with.iter().map(|(_, p)| if let Pos::Pixel(_, y) = p { *y } else { 0 }).collect();
        xs.sort();
        xs.dedup();
        ys.sort();
        ys.dedup();
        with.iter()
            .map(|(_, p)| {
                let Pos::Pixel(x, y) = p else { unreachable!() };
                (xs.iter().position(|v| v == x).unwrap() as u32, ys.iter().position(|v| v == y).unwrap() as u32)
            })
            .collect()
    } else {
        with.iter().map(|(_, p)| if let Pos::Cell(c, r) = p { (*c, *r) } else { (0, 0) }).collect()
    };
    let l = grid_layout(&with.iter().map(|(s, _)| *s).collect::<Vec<_>>(), &cells)?;
    // 画素の位置で書いたものは、書いた位置とそろっていること
    let ok = with.iter().all(|(s, p)| match p {
        Pos::Pixel(x, y) => l.tiles.iter().any(|t| t.stream_index == s.index && (t.x, t.y) == (*x, *y)),
        Pos::Cell(..) => true,
    });
    ok.then_some(l)
}

/// 手で指定した並び（`TileGrid`）: 映像トラックをファイルの中の順に並べる。本数・大きさ・フレームレートがそろわなければ None
pub fn manual_layout(streams: &[StreamDesc], g: lemonteavideo_core::source::TileGrid) -> Option<TileLayout> {
    if g.count() < 2 || g.count() != streams.len() || streams.iter().any(|s| s.rate != streams[0].rate) {
        return None;
    }
    let cells: Vec<(u32, u32)> = (0..streams.len() as u32).map(|i| g.cell(i)).collect();
    grid_layout(&streams.iter().collect::<Vec<_>>(), &cells)
}

/// ファイル `path` の映像トラックを、手で指定した並びでつなげるときの並び
pub fn manual_layout_of(path: &Path, g: lemonteavideo_core::source::TileGrid) -> Option<TileLayout> {
    manual_layout(&probed(path)?.2, g)
}

/// 映像トラック `with` を、それぞれの (列, 行) に置いたときの並び。欠け・重なりがあるとき、同じ列の幅・同じ行の高さがそろわないときは None
fn grid_layout(with: &[&StreamDesc], cells: &[(u32, u32)]) -> Option<TileLayout> {
    let cols = cells.iter().map(|c| c.0).max()? + 1;
    let rows = cells.iter().map(|c| c.1).max()? + 1;
    if (cols * rows) as usize != with.len() {
        return None;
    }
    // 欠け・重なりがないこと
    let mut grid: Vec<Option<usize>> = vec![None; (cols * rows) as usize];
    for (i, (c, r)) in cells.iter().enumerate() {
        let slot = &mut grid[(r * cols + c) as usize];
        if slot.is_some() {
            return None;
        }
        *slot = Some(i);
    }
    // 列の幅・行の高さがそろっていること
    let at = |c: u32, r: u32| with[grid[(r * cols + c) as usize].unwrap()];
    let col_w: Vec<u32> = (0..cols).map(|c| at(c, 0).width).collect();
    let row_h: Vec<u32> = (0..rows).map(|r| at(0, r).height).collect();
    for r in 0..rows {
        for c in 0..cols {
            let s = at(c, r);
            if s.width != col_w[c as usize] || s.height != row_h[r as usize] {
                return None;
            }
        }
    }
    let xs: Vec<u32> = (0..cols).map(|c| col_w[..c as usize].iter().sum()).collect();
    let ys: Vec<u32> = (0..rows).map(|r| row_h[..r as usize].iter().sum()).collect();
    let mut tiles = Vec::new();
    for r in 0..rows {
        for c in 0..cols {
            let s = at(c, r);
            tiles.push(Tile { stream_index: s.index, col: c, row: r, x: xs[c as usize], y: ys[r as usize], width: s.width, height: s.height });
        }
    }
    Some(TileLayout { width: col_w.iter().sum(), height: row_h.iter().sum(), cols, rows, tiles, extract: false })
}

/// 開いたファイルのタイルの並び
pub fn layout_of_input(ictx: &ff::format::context::Input) -> Option<TileLayout> {
    if !enabled() {
        return None;
    }
    detect(&streams_of_input(ictx))
}

/// 開いたファイルの映像トラックの情報（ファイルの中の順）
fn streams_of_input(ictx: &ff::format::context::Input) -> Vec<StreamDesc> {
    ictx
        .streams()
        .filter(crate::probe::is_video_track)
        .map(|st| {
            let p = st.parameters();
            // SAFETY: Stream が有効な間だけ読む
            let (w, h) = unsafe { ((*p.as_ptr()).width as u32, (*p.as_ptr()).height as u32) };
            let md = st.metadata();
            let label = [md.get("title"), md.get("tile")].into_iter().flatten().collect::<Vec<_>>().join(" ");
            let r = st.rate();
            StreamDesc { index: st.index() as u32, width: w, height: h, label, rate: (r.numerator(), r.denominator()) }
        })
        .collect()
}

/// タイルを見分けるか（`LEMONTEAVIDEO_TILES=0` で見分けない）
pub fn enabled() -> bool {
    std::env::var("LEMONTEAVIDEO_TILES").map(|v| v.trim() != "0").unwrap_or(true)
}

/// ファイルのタイルの並び（タイルでなければ None）。ファイルの大きさと更新時刻ごとに覚えておく
pub fn layout(path: &Path) -> Option<TileLayout> {
    probed(path)?.0
}

/// `probed` の結果
type Probed = (Option<TileLayout>, Option<(TileLayout, bool)>, Vec<StreamDesc>);

/// ファイルを 1 回開いて調べた、映像トラックのタイルの並び・1 本の HEVC の中のタイルの並び（TMVP を使っているか）・映像トラックの一覧。
/// ファイルの大きさと更新時刻ごとに覚えておく
fn probed(path: &Path) -> Option<Probed> {
    type Entry = (u64, std::time::SystemTime, Probed);
    static CACHE: Mutex<Option<HashMap<PathBuf, Entry>>> = Mutex::new(None);
    let md = std::fs::metadata(path).ok()?;
    let stamp = (md.len(), md.modified().ok()?);
    if let Some((len, t, l)) = CACHE.lock().unwrap().as_ref().and_then(|c| c.get(path)) {
        if (*len, *t) == stamp {
            return Some(l.clone());
        }
    }
    crate::init();
    // PNG はタイルにならない（開くと画素まで読むので、大きな画像では待たされる）
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return Some((None, None, Vec::new()));
    }
    let l = match ff::format::input(path) {
        Ok(i) => (layout_of_input(&i), hevc_tiles_of_input(&i), streams_of_input(&i)),
        // 今だけ開けない (ネットワーク・外付けのドライブの一時的な失敗、ほかのソフトが使っているなど) ことがあるので、覚えない
        Err(_) => return Some((None, None, Vec::new())),
    };
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), (stamp.0, stamp.1, l.clone()));
    Some(l)
}

/// デコーダーを開くとき、タイルとして読むか: 映像トラックを選んでいない（`SourceFx::video_stream` が None）タイルの素材
/// 素材の映像トラック `stream`（None なら素材の映像トラック）を、`VideoDecoder` がタイルとして読むか
pub fn will_tile(path: &Path, stream: Option<u32>) -> bool {
    let fx = crate::source_fx::lookup_stream(path, stream);
    for_open(path, fx.as_ref()).is_some() || hevc_for_open(path, fx.as_ref()).is_some()
}

/// タイルに分かれていない 4K より大きい素材（8K など）の、全体を 1 枚のタイルとみなした並び: 合成する GPU の上でデコードした絵を、
/// CPU へ取り出さずに合成へ渡すため（`VideoDecoder::open_gpu_shared`）。NVDEC の上限（8192）を超えるもの・絵を変える素材の処理が
/// あるもの・枠 `max` に収めて出す大きさが 4K 以下のもの（取り出す量が少ないので、差が小さい）は None
pub(crate) fn whole(path: &Path, fx: Option<&lemonteavideo_core::SourceFx>, max: (u32, u32)) -> Option<TileLayout> {
    const SMALL: f64 = 3840.0 * 2160.0;
    if fx.is_some_and(|f| f.changes_picture()) || max.0 as f64 * max.1 as f64 <= SMALL {
        return None;
    }
    let ictx = ff::format::input(path).ok()?;
    let st = crate::video::pick_video(&ictx, fx.and_then(|f| f.video_stream))?;
    // SAFETY: codecpar は入力が開いている間だけ読む
    let (w, h) = unsafe { ((*st.parameters().as_ptr()).width.max(0) as u32, (*st.parameters().as_ptr()).height.max(0) as u32) };
    let k = (max.0 as f64 / w.max(1) as f64).min(max.1 as f64 / h.max(1) as f64).min(1.0);
    if w.max(h) > 8192 || w % 2 != 0 || h % 2 != 0 || w as f64 * h as f64 * k * k <= SMALL {
        return None;
    }
    Some(TileLayout { width: w, height: h, cols: 1, rows: 1, tiles: vec![Tile { stream_index: st.index() as u32, col: 0, row: 0, x: 0, y: 0, width: w, height: h }], extract: false })
}

pub(crate) fn for_open(path: &Path, fx: Option<&lemonteavideo_core::SourceFx>) -> Option<TileLayout> {
    if fx.is_some_and(|f| f.video_stream.is_some()) {
        return None;
    }
    // 手で指定した並び（素材の映像の設定）が先
    fx.and_then(|f| f.tiles).and_then(|g| manual_layout_of(path, g)).or_else(|| layout(path))
}

/// 1 本の HEVC（タイル付き）をタイルに戻して読むか。`LEMONTEAVIDEO_HEVC_TILES`: 既定は 1 枚が NVDEC の上限（8192）を超えるときだけ、
/// `1` はいつも（確かめ用）、`0` は読まない。切り出せる条件（`hevc_tiles::Splitter::check`）を満たすときだけ
pub fn hevc_layout(path: &Path) -> Option<TileLayout> {
    let mode = std::env::var("LEMONTEAVIDEO_HEVC_TILES").unwrap_or_default();
    if mode.trim() == "0" || !enabled() {
        return None;
    }
    let (l, tmvp) = probed(path)?.1?;
    hevc_policy(l, tmvp, mode.trim() == "1")
}

/// 切り出して読むかの決まり: `always` でなければ、1 枚が NVDEC の上限（8192）を超え、TMVP を使っていない（タイルの右の端で
/// 隣のタイルの動きを候補にするので、切り出すと絵が変わる。NVENC でつないだものは使っていない）ときだけ
fn hevc_policy(l: TileLayout, tmvp: bool, always: bool) -> Option<TileLayout> {
    if always {
        return Some(l);
    }
    (l.width.max(l.height) > 8192 && !tmvp).then_some(l)
}

/// 開いたファイルの映像（いちばん良いもの）が、タイルに戻して読める 1 本の HEVC なら、その並び（`always` でなければ `hevc_policy` の条件も）
pub fn hevc_layout_of_input(ictx: &ff::format::context::Input, always: bool) -> Option<TileLayout> {
    let (l, tmvp) = hevc_tiles_of_input(ictx)?;
    hevc_policy(l, tmvp, always)
}

/// タイル付きの HEVC の 1 枚の大きさ（表示の窓を除く）と画素の形式（FFmpeg の名前）。FFmpeg は 1 枚の大きさの上限
/// （幅 x 高さ がおよそ 2 億 6800 万画素まで）を超える絵（32K: 32768x16384）の SPS を読まないので、大きさが 0 になる。
/// そのときに `probe` がこれで埋める（このアプリはタイルに戻して読むので、全体を 1 枚としてデコードしなくてよい）
pub(crate) fn hevc_picture_of_input(ictx: &ff::format::context::Input) -> Option<(u32, u32, String)> {
    let st = ictx.streams().best(ff::media::Type::Video)?;
    // SAFETY: codecpar は入力が開いている間だけ読む
    let ed = unsafe {
        let cp = &*st.parameters().as_ptr();
        if cp.codec_id != ff::ffi::AVCodecID::AV_CODEC_ID_HEVC || cp.extradata.is_null() {
            return None;
        }
        std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec()
    };
    let x = crate::hevc_tiles::TileExtract::new(&ed, 0).ok()?;
    let sp = x.splitter();
    let last = sp.tiles.last()?;
    let deep = sp.sps.bit_depth_luma > 8;
    let pix = match (sp.sps.chroma_format_idc, deep) {
        (0, false) => "gray",
        (0, true) => "gray10le",
        (2, false) => "yuv422p",
        (2, true) => "yuv422p10le",
        (3, false) => "yuv444p",
        (3, true) => "yuv444p10le",
        (_, false) => "yuv420p",
        (_, true) => "yuv420p10le",
    };
    Some((last.x + last.width, last.y + last.height, pix.to_string()))
}

/// FFmpeg が大きさを読めなかった映像（32K の 1 本の HEVC）に、大きさを書いておく。FFmpeg は時刻でシークするとき、基準にする
/// ストリームを「大きさの分かる映像」・音声の順に選ぶので、大きさが 0 のままだと音声の位置へ移り、映像がキーフレームの途中から
/// 始まる（参照するフレームがなく、絵が乱れる）
pub(crate) fn fill_size(ictx: &mut ff::format::context::Input) {
    let Some(i) = ictx.streams().best(ff::media::Type::Video).map(|s| s.index()) else { return };
    // SAFETY: 開いている入力の codecpar の大きさを読む・書く
    let cp = unsafe { (**(*ictx.as_mut_ptr()).streams.add(i)).codecpar };
    if unsafe { (*cp).width > 0 && (*cp).height > 0 } {
        return;
    }
    if let Some((w, h, _)) = hevc_picture_of_input(ictx) {
        // SAFETY: 同上
        unsafe {
            (*cp).width = w as i32;
            (*cp).height = h as i32;
        }
    }
}

/// 映像のストリーム `index` の最初のフレームの SEI から、HDR のマスタリングの情報を読む（入れ物に書いてあっても、FFmpeg は
/// 絵を読めなかった 32K の HEVC では捨てるので）
pub(crate) fn hdr_from_packets(path: &Path, index: usize) -> Option<lemonteavideo_core::HdrMastering> {
    let mut ictx = ff::format::input(path).ok()?;
    // SAFETY: codecpar は入力が開いている間だけ読む
    let len_size = unsafe {
        let cp = &*ictx.stream(index)?.parameters().as_ptr();
        // hvcC（長さ付きの NAL）なら長さの欄のバイト数、Annex B なら None
        (!cp.extradata.is_null() && cp.extradata_size > 22 && *cp.extradata == 1).then(|| (*cp.extradata.add(21) & 3) as usize + 1)
    };
    let p = ictx.packets().find(|(s, _)| s.index() == index)?.1;
    let d = p.data()?;
    match len_size {
        Some(n) => crate::tile_encode::parse_hdr_sei(crate::hevc_tiles::split_length_prefixed(d, n).ok()?),
        None => crate::tile_encode::parse_hdr_sei(crate::hevc_tiles::split_annexb(d)),
    }
}

/// 映像のストリーム `index` のフレームレートを、最初の方のパケットの時刻から見積もる（FFmpeg が絵を読めずフレームレートが分からない
/// 32K のタイル付きの HEVC 用。よく使うフレームレートに近ければそれ）
pub(crate) fn rate_from_packets(path: &Path, index: usize) -> Option<lemonteavideo_core::Rational> {
    use lemonteavideo_core::Rational;
    let mut ictx = ff::format::input(path).ok()?;
    let tb = ictx.stream(index)?.time_base();
    let mut pts: Vec<i64> = Vec::new();
    for (st, p) in ictx.packets() {
        if st.index() != index {
            continue;
        }
        if let Some(t) = p.pts() {
            pts.push(t);
        }
        if pts.len() >= 120 {
            break;
        }
    }
    pts.sort_unstable();
    if pts.len() < 3 {
        return None;
    }
    // 並べ替えのあるフレーム（B フレーム）では、読んだ範囲の終わりの方が歯抜けになる（全体の長さ ÷ 数では遅く出る）ので、
    // 間隔の中央の値の近くだけの平均（ミリ秒の時刻では 33 と 34 が混ざる）
    let mut gaps: Vec<i64> = pts.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0).collect();
    gaps.sort_unstable();
    let mid = *gaps.get(gaps.len() / 2)? as f64;
    let near: Vec<f64> = gaps.iter().map(|d| *d as f64).filter(|d| (d - mid).abs() <= (mid * 0.25).max(1.0)).collect();
    let step = near.iter().sum::<f64>() / near.len() as f64 * tb.numerator() as f64 / tb.denominator().max(1) as f64;
    if step <= 0.0 {
        return None;
    }
    let fps = 1.0 / step;
    const STD: [(i64, i64); 13] = [(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (48, 1), (50, 1), (60000, 1001), (60, 1), (100, 1), (120000, 1001), (120, 1), (240, 1)];
    // いちばん近いもの（ミリ秒の時刻では 30 と 29.97 の差が 0.1% なので、近い方を選ぶ）
    let near = STD.iter().map(|&(n, d)| (n, d, (fps - n as f64 / d as f64).abs() / (n as f64 / d as f64))).min_by(|a, b| a.2.total_cmp(&b.2));
    match near {
        Some((n, d, e)) if e < 0.006 => Some(Rational::new(n, d)),
        _ => Some(Rational::new((fps * 1000.0).round() as i64, 1000)),
    }
}

/// 開いたファイルの映像が、切り出せる条件（`Splitter::check`）を満たすタイル付きの HEVC なら、その並びと TMVP を使っているか
fn hevc_tiles_of_input(ictx: &ff::format::context::Input) -> Option<(TileLayout, bool)> {
    let st = ictx.streams().best(ff::media::Type::Video)?;
    // SAFETY: codecpar は入力が開いている間だけ読む
    let ed = unsafe {
        let cp = &*st.parameters().as_ptr();
        if cp.codec_id != ff::ffi::AVCodecID::AV_CODEC_ID_HEVC || cp.extradata.is_null() {
            return None;
        }
        std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec()
    };
    let x = crate::hevc_tiles::TileExtract::new(&ed, 0).ok()?;
    let sp = x.splitter();
    let last = sp.tiles.last()?;
    let (w, h) = (last.x + last.width, last.y + last.height);
    if sp.tiles.len() < 2 {
        return None;
    }
    let tiles = sp.tiles.iter().map(|t| Tile { stream_index: st.index() as u32, col: t.col, row: t.row, x: t.x, y: t.y, width: t.width, height: t.height }).collect();
    Some((TileLayout { width: w, height: h, cols: sp.cols, rows: sp.rows, tiles, extract: true }, sp.sps.temporal_mvp))
}

/// デコーダーを開くとき、1 本の HEVC のタイルとして読むか（映像トラックを選んでいない・素材の処理（クロップ・解除など）で
/// 絵を変えないとき。絵を変えるときは今までどおり 1 枚として CPU で読み、処理を掛ける。`hevc_layout`）
pub(crate) fn hevc_for_open(path: &Path, fx: Option<&lemonteavideo_core::SourceFx>) -> Option<TileLayout> {
    if fx.is_some_and(|f| f.video_stream.is_some() || f.changes_picture()) {
        return None;
    }
    hevc_layout(path)
}

/// 素材をタイルの素材として読むときの並び（映像トラックに分けたタイル（手で指定した並びも）か、1 本の HEVC の中のタイル）。
/// タイルでなければ None
pub fn source_layout(path: &Path) -> Option<TileLayout> {
    source_layout_as(path, crate::source_fx::lookup(path).and_then(|f| f.tiles))
}

/// `source_layout` の、手で指定した並び `grid`（なければ自動）で読むときのもの（登録した処理は見ない）
pub fn source_layout_as(path: &Path, grid: Option<lemonteavideo_core::source::TileGrid>) -> Option<TileLayout> {
    let fx = grid.map(|_| lemonteavideo_core::SourceFx { tiles: grid, ..Default::default() });
    for_open(path, fx.as_ref()).or_else(|| hevc_for_open(path, None))
}

/// タイル `i` を読む GPU の番号（`LEMONTEAVIDEO_TILE_GPUS=0,1,2,3` のように書く。タイルより少なければ繰り返す。なければ None: 既定の GPU）
pub fn gpu_for_tile(i: usize) -> Option<u32> {
    let v = std::env::var("LEMONTEAVIDEO_TILE_GPUS").ok()?;
    let list: Vec<u32> = v.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|s| s.trim().parse().ok()).collect();
    (!list.is_empty()).then(|| list[i % list.len()])
}

// ---------------------------------------------------------------------------
// 読む
// ---------------------------------------------------------------------------

/// タイルごとのデコーダーと、つなぎ方
pub(crate) struct TileSet {
    pub layout: TileLayout,
    /// 開いたデコーダー（最初に読む・シークするまで。その前に `set_matrix` などを掛けられるように）
    pub decs: Vec<VideoDecoder>,
    /// タイルごとの先読みのスレッド（最初に読む・シークしたときに `decs` から作る）
    readers: Vec<crate::cursor::AheadDecoder>,
    /// 経路の表示（開いたとき）
    pub labels: Vec<String>,
    pub frame_dur: f64,
    /// GPU の上で 1 枚に組む（`gpu_share`）。共有する GPU の CUDA でデコードするタイルがあるか、`host_ok` のときだけ Some
    pub share: Option<crate::gpu_share::Share>,
    /// 全部のタイルを CPU で読んだフレームも GPU の上で組む（GPU で読むタイルの数を決めて開いたとき。`video::with_gpu_tiles`）
    pub host_ok: bool,
    /// CPU で読んだタイルを GPU へ送るためのメモリ
    staging: crate::gpu_share::Staging,
    /// GPU の上で組むのに失敗した回数（続いたらこの素材は CPU でつなぐ）
    share_failures: u32,
}

impl TileSet {
    pub fn new(layout: TileLayout, decs: Vec<VideoDecoder>) -> TileSet {
        let frame_dur = decs[0].frame_dur();
        let labels = decs.iter().map(|d| d.hw_label()).collect();
        TileSet { layout, decs, readers: Vec::new(), labels, frame_dur, share: None, host_ok: false, staging: Default::default(), share_failures: 0 }
    }

    fn start(&mut self) {
        if self.readers.is_empty() {
            self.readers = std::mem::take(&mut self.decs).into_iter().map(crate::cursor::AheadDecoder::start).collect();
        }
    }

    /// タイルごとの経路（まだ読んでいなければ開いたときのもの）
    pub fn hw_kinds(&self) -> Vec<Option<crate::hw::HwKind>> {
        if self.readers.is_empty() { self.decs.iter().map(|d| d.hw_kind()).collect() } else { self.readers.iter().map(|r| r.hw_kind()).collect() }
    }

    /// 時刻の順に次のフレーム（全部のタイルの時刻をそろえてつないだもの）。どれかのタイルが終わったら None
    pub fn next_frame(&mut self) -> Result<Option<Frame>> {
        self.start();
        let mut frames: Vec<Option<Frame>> = Vec::with_capacity(self.readers.len());
        for r in &self.readers {
            frames.push(r.next_frame()?);
        }
        // 時刻をそろえる: いちばん後ろのタイルに、遅れているタイルを追いつかせる（シークのあとは同じ時刻から始まるので、ふつうはそろっている）
        for _ in 0..64 {
            if frames.iter().any(|f| f.is_none()) {
                return Ok(None);
            }
            let tmax = frames.iter().flatten().map(|f| f.pts_secs).fold(f64::MIN, f64::max);
            let mut behind = false;
            for (i, f) in frames.iter_mut().enumerate() {
                if f.as_ref().unwrap().pts_secs < tmax - self.frame_dur * 0.5 {
                    *f = self.readers[i].next_frame()?;
                    behind = true;
                }
            }
            if !behind {
                return self.join(frames.into_iter().flatten().collect(), tmax).map(Some);
            }
        }
        Err(MediaError::Other(tr!("タイルの時刻がそろいません").into()))
    }

    /// 時刻のそろったタイルを 1 枚にする: CUDA のフレームがあれば GPU の上で組み（`gpu_share::stitch`。CPU で読んだタイルは
    /// そこへ送る）、組めなければ CUDA のフレームを CPU へ取り出して CPU でつなぐ
    fn join(&mut self, frames: Vec<Frame>, pts: f64) -> Result<Frame> {
        use crate::gpu_share::{GpuFrame, TileSrc};
        if !frames.iter().any(|f| f.gpu.is_some()) && !(self.host_ok && self.share.is_some()) {
            return stitch(&self.layout, frames, pts);
        }
        let fmt = frames[0].format;
        if let Some(share) = self.share.as_ref() {
            if let Some(src) = frames.iter().map(TileSrc::of).collect::<Option<Vec<_>>>() {
                match crate::gpu_share::stitch(share, &self.layout, &src, &mut self.staging) {
                    Ok(Some(img)) => {
                        let (w, h) = img.size();
                        self.share_failures = 0;
                        return Ok(Frame { pts_secs: pts, width: w, height: h, format: fmt, data: Vec::new(), gpu: Some(GpuFrame::Shared(img)) });
                    }
                    // 共有の画像が空いていない（合成がまだ読んでいる）: このフレームだけ CPU で
                    Ok(None) => {}
                    Err(e) => {
                        self.share_failures += 1;
                        if self.share_failures == 1 {
                            eprintln!("タイルを GPU の上で組めなかったので、CPU でつなぎます: {e}");
                        }
                        if self.share_failures >= 3 {
                            eprintln!("この素材のタイルは、このあと CPU でつなぎます");
                            self.share = None;
                        }
                    }
                }
            }
        }
        let frames = frames
            .into_iter()
            .map(|f| match &f.gpu {
                Some(GpuFrame::Cuda(c)) => c.download(f.format, f.pts_secs),
                Some(GpuFrame::Shared(_)) => Err(MediaError::Other(tr!("タイルが共有の画像になっています").into())),
                None => Ok(f),
            })
            .collect::<Result<Vec<_>>>()?;
        stitch(&self.layout, frames, pts)
    }

    pub fn seek(&mut self, secs: f64) -> Result<()> {
        if self.readers.is_empty() {
            for d in &mut self.decs {
                d.seek(secs)?;
            }
            return Ok(());
        }
        for r in &self.readers {
            r.seek(secs);
        }
        Ok(())
    }
}

/// 面ごとの (行のバイト数, 行数, 横の間引き, 縦の間引き)
fn planes(fmt: crate::video::OutFormat, w: u32, h: u32) -> Vec<(usize, usize, usize, usize)> {
    let (w, h, b) = (w as usize, h as usize, fmt.sample_bytes());
    if fmt.is_rgba() {
        vec![(w * 4 * b, h, 1, 1)]
    } else {
        let (dx, dy) = fmt.chroma_div();
        vec![(w * b, h, 1, 1), (w / dx * b, h / dy, dx, dy), (w / dx * b, h / dy, dx, dy)]
    }
}

/// タイルのフレーム（`layout.tiles` の順）を 1 枚につなぐ。全体の大きさは実際のフレームの大きさから決める
pub(crate) fn stitch(layout: &TileLayout, frames: Vec<Frame>, pts: f64) -> Result<Frame> {
    let fmt = frames[0].format;
    if frames.iter().any(|f| f.format != fmt) {
        return Err(MediaError::Other(tr!("タイルの画素の形式がそろっていません").into()));
    }
    let cols = layout.cols as usize;
    let rows = layout.rows as usize;
    let at = |c: usize, r: usize| &frames[r * cols + c];
    let col_w: Vec<u32> = (0..cols).map(|c| at(c, 0).width).collect();
    let row_h: Vec<u32> = (0..rows).map(|r| at(0, r).height).collect();
    for r in 0..rows {
        for c in 0..cols {
            let f = at(c, r);
            if f.width != col_w[c] || f.height != row_h[r] {
                return Err(MediaError::Other(tf!("タイルの大きさがそろっていません ({}x{})", f.width, f.height)));
            }
        }
    }
    let (w, h): (u32, u32) = (col_w.iter().sum(), row_h.iter().sum());
    let mut data = vec![0u8; fmt.frame_bytes(w, h)];
    let out_planes = planes(fmt, w, h);
    // 面ごと・タイルの行ごとの帯を、さらに行の束に分けて、束ごとに別のスレッドで写す（16K は 1 枚 302 MB。
    // 新しいメモリに書くときのページの割り当ても重いので、スレッドの数ほどに分ける）
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16);
    let chunk_bytes = (data.len() / (threads * 2)).max(1 << 20);
    let mut rest: &mut [u8] = &mut data;
    let mut jobs: Vec<(usize, usize, usize, &mut [u8])> = Vec::new(); // (面, タイルの行, 束の最初の行, 束)
    for (pi, &(row_bytes, _, _, dy)) in out_planes.iter().enumerate() {
        for (r, &rh) in row_h.iter().enumerate() {
            let rows_in = rh as usize / dy;
            let step = (chunk_bytes / row_bytes.max(1)).clamp(1, rows_in.max(1));
            let mut y0 = 0;
            while y0 < rows_in {
                let k = step.min(rows_in - y0);
                let (band, tail) = std::mem::take(&mut rest).split_at_mut(row_bytes * k);
                jobs.push((pi, r, y0, band));
                rest = tail;
                y0 += k;
            }
        }
    }
    let src_planes: Vec<Vec<(usize, usize, usize, usize)>> = frames.iter().map(|f| planes(fmt, f.width, f.height)).collect();
    std::thread::scope(|s| {
        for (pi, r, y0, band) in jobs {
            let (frames, src_planes) = (&frames, &src_planes);
            let row_bytes = out_planes[pi].0;
            s.spawn(move || {
                let rows = band.len() / row_bytes;
                let mut x_bytes = 0usize;
                for c in 0..cols {
                    let i = r * cols + c;
                    let sp = &src_planes[i];
                    let (tile_row, tile_rows, _, _) = sp[pi];
                    let off: usize = sp[..pi].iter().map(|p| p.0 * p.1).sum();
                    let src = &frames[i].data[off..off + tile_row * tile_rows];
                    for y in 0..rows {
                        let d = y * row_bytes + x_bytes;
                        let sy = y0 + y;
                        band[d..d + tile_row].copy_from_slice(&src[sy * tile_row..(sy + 1) * tile_row]);
                    }
                    x_bytes += tile_row;
                }
            });
        }
    });
    Ok(Frame { pts_secs: pts, width: w, height: h, format: fmt, data, gpu: None })
}

#[cfg(test)]
mod tests {
    #[test]
    fn hevc_policy_needs_large_and_no_tmvp() {
        let l = |w, h| TileLayout { width: w, height: h, cols: 2, rows: 2, tiles: Vec::new(), extract: true };
        assert!(hevc_policy(l(16384, 12288), false, false).is_some());
        // TMVP があると切り出すと絵が変わるので、既定では切り出さない
        assert!(hevc_policy(l(16384, 12288), true, false).is_none());
        // NVDEC で 1 枚として読める大きさなら切り出さない
        assert!(hevc_policy(l(8192, 4320), false, false).is_none());
        // 確かめ用（LEMONTEAVIDEO_HEVC_TILES=1）はいつも
        assert!(hevc_policy(l(1000, 456), true, true).is_some());
    }
    use super::*;

    fn s(index: u32, w: u32, h: u32, label: &str) -> StreamDesc {
        StreamDesc { index, width: w, height: h, label: label.into(), rate: (30, 1) }
    }

    /// 手で指定した並び: title がなくても、ファイルの中の順に並べる。本数・大きさ・フレームレートがそろわなければ None
    #[test]
    fn manual_grid() {
        use lemonteavideo_core::source::TileGrid;
        let g = |cols, rows, down| TileGrid { cols, rows, down };
        let v = [s(0, 8192, 6144, ""), s(2, 8192, 6144, ""), s(3, 8192, 6144, ""), s(5, 8192, 6144, "")];
        assert!(detect(&v).is_none());
        let at = |l: &TileLayout| l.tiles.iter().map(|t| (t.stream_index, t.x, t.y)).collect::<Vec<_>>();
        let l = manual_layout(&v, g(2, 2, false)).unwrap();
        assert_eq!((l.width, l.height, l.cols, l.rows), (16384, 12288, 2, 2));
        assert_eq!(at(&l), vec![(0, 0, 0), (2, 8192, 0), (3, 0, 6144), (5, 8192, 6144)]);
        assert_eq!(at(&manual_layout(&v, g(2, 2, true)).unwrap()), vec![(0, 0, 0), (3, 8192, 0), (2, 0, 6144), (5, 8192, 6144)]);
        assert_eq!(manual_layout(&v, g(4, 1, false)).map(|l| (l.width, l.height)), Some((32768, 6144)));
        // 本数が合わない・壊れた値
        assert!(manual_layout(&v, g(3, 1, false)).is_none());
        assert!(manual_layout(&v, g(0, 0, false)).is_none());
        assert!(manual_layout(&v[..1], g(1, 1, false)).is_none());
        // 大きさがそろわない（同じ列の幅・同じ行の高さがそろうものは良い）
        let mixed = [s(0, 8192, 6144, ""), s(1, 4096, 6144, ""), s(2, 8192, 2048, ""), s(3, 4096, 2048, "")];
        assert_eq!(manual_layout(&mixed, g(2, 2, false)).map(|l| (l.width, l.height)), Some((12288, 8192)));
        assert!(manual_layout(&mixed, g(4, 1, false)).is_none());
        let mut rate = v.clone();
        rate[3].rate = (60, 1);
        assert!(manual_layout(&rate, g(2, 2, false)).is_none());
    }

    /// 一部のタイルの並び（複数 GPU の帯）: 位置は範囲の左上から、元の番号を返す。境目にそろわない範囲は断る
    #[test]
    fn region_of_layout() {
        let l = detect(&[s(0, 8192, 6144, "TL 2x2 16384x12288"), s(1, 8192, 6144, "TR"), s(2, 8192, 6144, "BL"), s(3, 8192, 6144, "BR")]).unwrap();
        let (b, orig) = l.region((0, 6144, 16384, 6144)).unwrap();
        assert_eq!((b.width, b.height, b.cols, b.rows), (16384, 6144, 2, 1));
        assert_eq!(orig, vec![2, 3]);
        assert_eq!(b.tiles.iter().map(|t| (t.stream_index, t.col, t.row, t.x, t.y)).collect::<Vec<_>>(), vec![(2, 0, 0, 0, 0), (3, 1, 0, 8192, 0)]);
        let (c, orig) = l.region((8192, 0, 8192, 12288)).unwrap();
        assert_eq!((c.cols, c.rows, orig), (1, 2, vec![1, 3]));
        assert!(l.region((0, 0, 16384, 6000)).is_none());
        assert!(l.region((4096, 0, 8192, 6144)).is_none());
    }

    #[test]
    fn reads_corner_words() {
        let l = detect(&[s(0, 8192, 6144, "TL 2x2 16384x12288"), s(1, 8192, 6144, "TR"), s(2, 8192, 6144, "BL"), s(3, 8192, 6144, "BR")]).unwrap();
        assert_eq!((l.width, l.height, l.cols, l.rows), (16384, 12288, 2, 2));
        assert_eq!(l.tiles.iter().map(|t| (t.stream_index, t.x, t.y)).collect::<Vec<_>>(), vec![(0, 0, 0), (1, 8192, 0), (2, 0, 6144), (3, 8192, 6144)]);
    }

    #[test]
    fn order_in_file_does_not_matter() {
        let l = detect(&[s(1, 8192, 6144, "precious BR"), s(2, 8192, 6144, "precious_TL"), s(3, 8192, 6144, "top-right"), s(4, 8192, 6144, "左下")]).unwrap();
        assert_eq!(l.tiles.iter().map(|t| t.stream_index).collect::<Vec<_>>(), vec![2, 3, 4, 1]);
    }

    #[test]
    fn reads_row_col_and_geometry() {
        let rc: Vec<StreamDesc> = (0..8).map(|i| s(i, 8192, 8192, &format!("r{}c{}", i / 4, i % 4))).collect();
        let l = detect(&rc).unwrap();
        assert_eq!((l.width, l.height, l.cols, l.rows), (32768, 16384, 4, 2));
        let g = detect(&[s(0, 100, 50, "a 100x50+0+0"), s(1, 60, 50, "b 60x50+100+0")]).unwrap();
        assert_eq!((g.width, g.height), (160, 50));
        // 書いた位置と大きさが合わない
        assert!(detect(&[s(0, 100, 50, "100x50+0+0"), s(1, 60, 50, "60x50+120+0")]).is_none());
        assert_eq!(position_of("Row 1, Col 2"), Some(Pos::Cell(2, 1)));
    }

    #[test]
    fn rejects_incomplete_or_mixed() {
        // 欠け
        assert!(detect(&[s(0, 10, 10, "TL"), s(1, 10, 10, "TR"), s(2, 10, 10, "BL")]).is_none());
        // 重なり
        assert!(detect(&[s(0, 10, 10, "TL"), s(1, 10, 10, "TL")]).is_none());
        // 大きさがそろわない
        assert!(detect(&[s(0, 10, 10, "TL"), s(1, 10, 12, "TR")]).is_none());
        // 位置がないものは数えない（ふつうの映像トラックが 2 本）
        assert!(detect(&[s(0, 10, 10, "main"), s(1, 10, 10, "sub")]).is_none());
        // フレームレートが違う
        let mut b = s(1, 10, 10, "TR");
        b.rate = (60, 1);
        assert!(detect(&[s(0, 10, 10, "TL"), b]).is_none());
    }

    #[test]
    fn stitches_planes() {
        use crate::video::OutFormat;
        let l = detect(&[s(0, 4, 2, "TL"), s(1, 4, 2, "TR"), s(2, 4, 2, "BL"), s(3, 4, 2, "BR")]).unwrap();
        // タイル i の Y は 10*i+y、U は 100+i、V は 200+i
        let frames: Vec<Frame> = (0..4u8)
            .map(|i| {
                let mut d = Vec::new();
                for y in 0..2u8 {
                    d.extend([10 * i + y; 4]);
                }
                d.extend([100 + i; 2]);
                d.extend([200 + i; 2]);
                Frame { pts_secs: 0.0, width: 4, height: 2, format: OutFormat::Yuv420p, data: d, gpu: None }
            })
            .collect();
        let f = stitch(&l, frames, 1.0).unwrap();
        assert_eq!((f.width, f.height), (8, 4));
        assert_eq!(&f.data[..32], &[0, 0, 0, 0, 10, 10, 10, 10, 1, 1, 1, 1, 11, 11, 11, 11, 20, 20, 20, 20, 30, 30, 30, 30, 21, 21, 21, 21, 31, 31, 31, 31]);
        assert_eq!(&f.data[32..40], &[100, 100, 101, 101, 102, 102, 103, 103]);
        assert_eq!(&f.data[40..48], &[200, 200, 201, 201, 202, 202, 203, 203]);
    }

    #[test]
    fn tile_out_sizes_are_even_and_join() {
        let l = detect(&[s(0, 8192, 6144, "TL"), s(1, 8192, 6144, "TR"), s(2, 8192, 6144, "BL"), s(3, 8192, 6144, "BR")]).unwrap();
        let sz = l.tile_out_sizes(1920, 1440);
        assert!(sz.iter().all(|&(w, h)| (w, h) == (960, 720)));
        assert_eq!(TileLayout::joined_size(&sz, &l), (1920, 1440));
        let sz = l.tile_out_sizes(1000, 750);
        assert!(sz.iter().all(|&(w, h)| w % 2 == 0 && h % 2 == 0));
    }
}

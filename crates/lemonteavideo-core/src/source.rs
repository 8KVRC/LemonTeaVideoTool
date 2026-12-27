//! 素材の映像の処理（素材ごとの設定。`Media::fx`）: インターレース解除・フィールドをずらす・クロップ・画素の縦横比と、
//! 外部プラグインのフィルタ（将来。今は設定の形だけ）。
//!
//! 処理の順: 元のフレーム → インターレース解除 (フィールドをずらすを含む) → プラグイン (順に) → クロップ → 画素の縦横比。
//! 解除でフレームレートが変わる（30/1.001 → 60/1.001 (高品質・Bob)、→ 24/1.001 (IVTC)）。
//! Bob は 1 フィールドを 1 フレームにするので縦が半分になる。画素の縦横比は「出す大きさ」で反映する
//! （縮めずに、足りない方向を伸ばして正方形の画素にする。720x480 の 4:3 → 720x540）。
//! 素材の時刻（秒）は変わらないので、クリップの位置・速度・文字起こし・同期の時刻の対応はそのまま。

use crate::project::VideoInfo;
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// インターレース解除の方式
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Deinterlace {
    /// しない
    #[default]
    Off,
    /// フィールドの組み合わせを 1 つずらす（フレームレートは同じ。縞が消える素材なら複雑な解除が要らない）
    FieldShift,
    /// 高品質（動き適応。1 フィールドを 1 フレームに: フレームレートが 2 倍）
    Quality,
    /// Bob（各フィールドをそのまま 1 フレームに: フレームレートが 2 倍、縦が半分）
    Bob,
    /// IVTC（2-3 プルダウンを戻す: フレームレートが 4/5 倍。30/1.001 → 24/1.001）
    Ivtc,
}

impl Deinterlace {
    pub const ALL: [Deinterlace; 5] = [Deinterlace::Off, Deinterlace::Quality, Deinterlace::Bob, Deinterlace::Ivtc, Deinterlace::FieldShift];

    pub fn is_off(&self) -> bool {
        *self == Deinterlace::Off
    }

    /// フレームレートの倍率
    pub fn rate_scale(self) -> Rational {
        match self {
            Deinterlace::Quality | Deinterlace::Bob => Rational::integer(2),
            Deinterlace::Ivtc => Rational::new(4, 5),
            Deinterlace::Off | Deinterlace::FieldShift => Rational::ONE,
        }
    }

    /// フィールドの順が要るか（しないとき以外）
    pub fn needs_field_order(self) -> bool {
        self != Deinterlace::Off
    }

    pub fn label(self) -> &'static str {
        match self {
            Deinterlace::Off => tr!("解除しない"),
            Deinterlace::FieldShift => tr!("フィールドをずらす"),
            Deinterlace::Quality => tr!("インターレース解除 高品質 (テレビ・ビデオカメラ)"),
            Deinterlace::Bob => tr!("インターレース解除 Bob (レトロ)"),
            Deinterlace::Ivtc => tr!("インターレース解除 IVTC (アニメ・映画)"),
        }
    }

    /// 短い名前（素材の一覧など）
    pub fn short(self) -> &'static str {
        match self {
            Deinterlace::Off => "",
            Deinterlace::FieldShift => tr!("フィールドずらし"),
            Deinterlace::Quality => tr!("解除 高品質"),
            Deinterlace::Bob => tr!("解除 Bob"),
            Deinterlace::Ivtc => tr!("解除 IVTC"),
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Deinterlace::Off => tr!("インターレースのまま使う (縞が見えることがある)"),
            Deinterlace::FieldShift => tr!("フィールド (奇数・偶数の走査線) の組み合わせを 1 つずらす。フレームレートは同じ。縞が消える素材なら、これだけで済む"),
            Deinterlace::Quality => tr!("動きに合わせて 1 フィールドずつ補って 1 フレームにする。動きが滑らか (フレームレートが 2 倍)"),
            Deinterlace::Bob => tr!("各フィールドをそのまま 1 フレームにする。縦の解像度は半分 (720x480 → 720x240)、フレームレートは 2 倍。古いゲーム機の映像など"),
            Deinterlace::Ivtc => tr!("2-3 プルダウンで 30 にした映像を、元の 24 コマに戻す (フレームレートが 4/5)"),
        }
    }
}

/// インターレース解除 高品質の方式
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum QualityMethod {
    /// この PC に VapourSynth と QTGMC が入っていれば QTGMC、なければ bwdif
    #[default]
    Auto,
    /// bwdif（動き適応。同梱）
    Bwdif,
    /// QTGMC（利用者が入れた VapourSynth。入っていなければ bwdif で読む）
    Qtgmc,
}

impl QualityMethod {
    pub const ALL: [QualityMethod; 3] = [QualityMethod::Auto, QualityMethod::Bwdif, QualityMethod::Qtgmc];

    pub fn is_auto(&self) -> bool {
        *self == QualityMethod::Auto
    }

    pub fn label(self) -> &'static str {
        match self {
            QualityMethod::Auto => tr!("自動 (QTGMC が使えれば QTGMC、なければ bwdif)"),
            QualityMethod::Bwdif => tr!("bwdif (動き適応・同梱)"),
            QualityMethod::Qtgmc => "QTGMC (VapourSynth)",
        }
    }
}

/// フィールドの順
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FieldOrder {
    /// トップフィールドファースト
    Tff,
    /// ボトムフィールドファースト
    Bff,
}

impl FieldOrder {
    pub fn label(self) -> &'static str {
        match self {
            FieldOrder::Tff => tr!("トップフィールドファースト (TFF)"),
            FieldOrder::Bff => tr!("ボトムフィールドファースト (BFF)"),
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            FieldOrder::Tff => "TFF",
            FieldOrder::Bff => "BFF",
        }
    }
}

/// 素材の走査の方式（ファイルの情報から。`VideoInfo::scan`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scan {
    Progressive,
    Interlaced(Option<FieldOrder>),
}

/// クロップ（元のフレームの画素で。Bob など大きさが変わる処理のあとは、その大きさに比で合わせる）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Crop {
    /// 中心の `w` x `h`（元より大きければ元の大きさまで）
    pub fn centered(src_w: u32, src_h: u32, w: u32, h: u32) -> Crop {
        let (w, h) = (w.min(src_w), h.min(src_h));
        Crop { x: (src_w - w) / 2, y: (src_h - h) / 2, width: w, height: h }
    }

    /// 元のフレームに収まっていて、空でないか
    pub fn fits(&self, src_w: u32, src_h: u32) -> bool {
        self.width >= 2 && self.height >= 2 && self.x + self.width <= src_w && self.y + self.height <= src_h
    }

    /// 元のフレーム全体か
    pub fn is_full(&self, src_w: u32, src_h: u32) -> bool {
        *self == Crop { x: 0, y: 0, width: src_w, height: src_h }
    }
}

/// 映像の形（大きさとフレームレート）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamShape {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
}

/// 外部プラグインのフィルタ（将来の機能。設定の形だけ）。`id` でプラグインを探し、`params` を渡す。
/// `output` は設定したときにプラグインが答えた出力の形（大きさ・フレームレート）。プラグインがない PC でも、
/// 時刻と大きさの計算はこれで行う（映像はプラグインなしで、元のまま出す）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PluginFilter {
    pub id: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<StreamShape>,
}

/// 手で指定したタイルの並び: ファイルの映像トラックを、ファイルの中の順に `cols` x `rows` の格子に並べて 1 枚の映像にする
/// （映像トラックの title に位置が書いていない、ほかのソフトで作った 16K などのファイル用。書いてあれば自動で見分ける）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileGrid {
    pub cols: u32,
    pub rows: u32,
    /// 並べる向き: false（既定）は左から右へ、上の行から。true は上から下へ、左の列から
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub down: bool,
}

impl TileGrid {
    /// タイルの数（0 の並び・大きすぎる並びは 0）
    pub fn count(&self) -> usize {
        self.cols.checked_mul(self.rows).unwrap_or(0) as usize
    }

    /// `i` 番目の映像トラックの (列, 行)
    pub fn cell(&self, i: u32) -> (u32, u32) {
        if self.down { (i / self.rows.max(1), i % self.rows.max(1)) } else { (i % self.cols.max(1), i / self.cols.max(1)) }
    }

    /// `n` 本の映像トラックをちょうど埋める格子（正方形に近いものから。2 本未満なら空）
    pub fn choices(n: u32) -> Vec<TileGrid> {
        let mut v: Vec<TileGrid> = (1..=n).filter(|c| n >= 2 && n % c == 0).map(|cols| TileGrid { cols, rows: n / cols, down: false }).collect();
        v.sort_by_key(|g| (g.cols.abs_diff(g.rows), std::cmp::Reverse(g.cols)));
        v
    }
}

/// 絵の向き: 時計回りに `degrees` 度（0・90・180・270）回してから、`mirror` なら左右を反転する。
/// スマートフォンで縦に撮った写真・動画は、横に寝たままの絵に、この印が付いている
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct Turn {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub degrees: u16,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror: bool,
}

fn is_zero(v: &u16) -> bool {
    *v == 0
}

impl Turn {
    pub const NONE: Turn = Turn { degrees: 0, mirror: false };

    pub fn is_none(&self) -> bool {
        *self == Turn::NONE
    }

    /// 決まった角度か
    pub fn is_valid(&self) -> bool {
        self.degrees < 360 && self.degrees % 90 == 0
    }

    /// 横に倒すか（幅と高さが入れ替わる）
    pub fn sideways(&self) -> bool {
        self.degrees % 180 != 0
    }

    /// 大きさ `(幅, 高さ)` の絵を回したあとの大きさ（もう一度掛けると元に戻る）
    pub fn size(&self, (w, h): (u32, u32)) -> (u32, u32) {
        if self.sideways() { (h, w) } else { (w, h) }
    }

    /// 今見えている絵を、さらに時計回りに `degrees` 度回す
    pub fn turned(self, degrees: i32) -> Turn {
        let d = if self.mirror { -degrees } else { degrees };
        Turn { degrees: (self.degrees as i32 + d).rem_euclid(360) as u16, ..self }
    }

    /// 今見えている絵の、左右を反転する
    pub fn mirrored(self) -> Turn {
        Turn { mirror: !self.mirror, ..self }
    }
}

/// 素材の映像の処理
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SourceFx {
    #[serde(default, skip_serializing_if = "Deinterlace::is_off")]
    pub deinterlace: Deinterlace,
    /// フィールドの順（解除・フィールドをずらすときに使う。None はファイルの情報のまま）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_order: Option<FieldOrder>,
    /// 画素の縦横比（元のフレームの 1 画素の 幅 / 高さ）。None は 1:1
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_aspect: Option<Rational>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginFilter>,
    /// 使う映像トラック（ファイルの中のストリームの番号。None は既定: いちばん良いもの）。
    /// 映像が何本もあるファイル（放送の録画の .ts のワンセグなど）で、別のトラックを使うとき
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_stream: Option<u32>,
    /// 映像トラックが 2 本以上あるファイルを、タイムラインに 1 本（`video_stream`）だけ置く。
    /// false（既定）なら映像トラックの本数だけ映像トラックに重ねて置く（音声が複数あるときと同じ）。絵は変えない
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_video_track: bool,
    /// インターレース解除 高品質の方式（`deinterlace` が高品質のときだけ使う）
    #[serde(default, skip_serializing_if = "QualityMethod::is_auto")]
    pub quality_method: QualityMethod,
    /// 映像トラックをタイルとして 1 枚につなぐ並び（None は自動: title に位置が書いてあるものだけつなぐ）。
    /// 絵を変える処理・映像トラックの指定とは一緒に使えない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiles: Option<TileGrid>,
    /// 絵の向き。ほかの処理をすべて掛けたあとの絵を回す（クロップは、回す前の絵での位置）
    #[serde(default, skip_serializing_if = "Turn::is_none")]
    pub turn: Turn,
}

fn even(x: f64) -> u32 {
    (((x / 2.0).round() as u32) * 2).max(2)
}

impl SourceFx {
    /// 何もしない
    pub fn is_identity(&self) -> bool {
        !self.changes_picture() && self.video_stream.is_none() && !self.one_video_track && self.tiles.is_none()
    }

    /// 絵を変えるか（解除・画素の縦横比・クロップ・プラグイン・向き。映像トラックを選んだだけなら false）
    pub fn changes_picture(&self) -> bool {
        !(self.turn.is_none() && self.deinterlace.is_off() && self.pixel_aspect.is_none_or(|a| a == Rational::ONE) && self.crop.is_none() && self.plugins.is_empty())
    }

    /// 向きのほかはこのままの処理（回す前の絵を作るとき）
    pub fn unturned(&self) -> SourceFx {
        SourceFx { turn: Turn::NONE, ..self.clone() }
    }

    /// フレームを作り変えるフィルタ（解除・プラグイン・クロップ）が要るか。画素の縦横比だけなら要らない（出す大きさで反映する）
    pub fn needs_filter(&self) -> bool {
        !self.deinterlace.is_off() || self.crop.is_some() || !self.plugins.is_empty()
    }

    /// 処理を比べるための文字列（何もしなければ None）。プロキシがどの処理で作られたかの印（`ProxyRef::source_fx`）
    pub fn signature(&self) -> Option<String> {
        // 置き方（`one_video_track`）は絵を変えないので入れない（変えてもプロキシを作り直さない）。
        // 高品質の方式（`quality_method`）も入れない: プロキシは方式によらず bwdif で作る（`media::vapoursynth`）ので、
        // 方式を変えただけで中身の同じプロキシを「処理が違う」としない（A93）
        let c = SourceFx { one_video_track: false, quality_method: QualityMethod::Auto, ..self.clone() };
        if c.is_identity() { None } else { serde_json::to_string(&c).ok() }
    }

    /// 2 つの印（`signature`）が同じ処理か。文字列が違っても、読んだ中身が同じなら同じ
    /// （あとの版で項目が増えて書き方が変わっても、前に作ったプロキシを使えるように）
    pub fn same_signature(a: Option<&str>, b: Option<&str>) -> bool {
        let read = |s: &str| serde_json::from_str::<SourceFx>(s).ok();
        a == b || matches!((a.and_then(read), b.and_then(read)), (Some(x), Some(y)) if x == y)
    }

    /// 解除・プラグインのあと（クロップの前）のフレームの大きさとフレームレート
    pub fn pre_crop(&self, src: StreamShape) -> StreamShape {
        let mut s = src;
        s.frame_rate = src.frame_rate * self.deinterlace.rate_scale();
        if self.deinterlace == Deinterlace::Bob {
            s.height = (src.height / 2).max(1);
        }
        for p in &self.plugins {
            if let Some(o) = p.output {
                s = o;
            }
        }
        s
    }

    /// クロップを、クロップの前のフレームの大きさに合わせたもの（偶数に丸める。なければフレーム全体）
    pub fn crop_in(&self, src: StreamShape) -> Crop {
        let f = self.pre_crop(src);
        let full = Crop { x: 0, y: 0, width: f.width, height: f.height };
        let Some(c) = self.crop.filter(|c| c.fits(src.width, src.height)) else { return full };
        let (kx, ky) = (f.width as f64 / src.width.max(1) as f64, f.height as f64 / src.height.max(1) as f64);
        let r = |v: u32, k: f64| ((v as f64 * k / 2.0).floor() as u32) * 2;
        let (x, y) = (r(c.x, kx), r(c.y, ky));
        let (w, h) = (r(c.width, kx).max(2).min(f.width - x.min(f.width - 2)), r(c.height, ky).max(2).min(f.height - y.min(f.height - 2)));
        Crop { x, y, width: w, height: h }
    }

    /// クロップの前のフレームの画素の縦横比
    pub fn frame_pixel_aspect(&self, src: StreamShape) -> f64 {
        let f = self.pre_crop(src);
        let par = self.pixel_aspect.map(|a| a.as_f64()).filter(|a| *a > 0.0).unwrap_or(1.0);
        par * (src.width as f64 / f.width.max(1) as f64) / (src.height as f64 / f.height.max(1) as f64)
    }

    /// 出す映像の形: クロップしたあと、画素の縦横比を正方形にし（縮めずに伸ばす。偶数）、向きを直した大きさとフレームレート
    pub fn output(&self, src: StreamShape) -> StreamShape {
        let f = self.pre_crop(src);
        let c = self.crop_in(src);
        let q = self.frame_pixel_aspect(src);
        let (w, h) = if (q - 1.0).abs() < 1e-6 {
            (c.width, c.height)
        } else if q > 1.0 {
            (even(c.width as f64 * q), c.height)
        } else {
            (c.width, even(c.height as f64 / q))
        };
        let (width, height) = self.turn.size((w, h));
        StreamShape { width, height, frame_rate: f.frame_rate }
    }

    /// 素材の映像の情報を、処理したあとの形に
    pub fn apply_info(&self, v: &VideoInfo) -> VideoInfo {
        if self.is_identity() {
            return v.clone();
        }
        if v.still && !self.deinterlace.is_off() {
            return SourceFx { deinterlace: Deinterlace::Off, ..self.clone() }.apply_info(v);
        }
        let o = self.output(StreamShape { width: v.width, height: v.height, frame_rate: v.frame_rate });
        let mut out = v.clone();
        out.width = o.width;
        out.height = o.height;
        out.frame_rate = o.frame_rate;
        if !self.deinterlace.is_off() {
            out.scan = Some(Scan::Progressive);
        }
        out.sample_aspect = None;
        out.turn = Turn::NONE;
        out
    }

    /// 映像トラック `v` を、ファイルの情報どおりに使う処理（インターレースなら高品質の解除、ファイルに書かれた画素の縦横比・向き）。
    /// 素材の映像の確認で設定した映像トラック（`Media::fx`）とは別の映像トラックを、タイムラインに一緒に置くとき用
    pub fn auto_for(v: &VideoInfo) -> SourceFx {
        let (deinterlace, field_order) = match v.scan {
            Some(Scan::Interlaced(fo)) if !v.still => (Deinterlace::Quality, fo),
            _ => (Deinterlace::Off, None),
        };
        SourceFx { deinterlace, field_order, pixel_aspect: v.sample_aspect.filter(|a| *a != Rational::ONE), video_stream: Some(v.stream_index), turn: v.turn, ..Default::default() }
    }

    /// 表示の縦横比（幅 / 高さ）が `dar` になる、元のフレームの画素の縦横比
    pub fn pixel_aspect_for(src_w: u32, src_h: u32, dar: Rational) -> Rational {
        dar * Rational::new(src_h as i64, src_w.max(1) as i64)
    }

    /// 元のフレームの表示の縦横比（画素の縦横比から）
    pub fn display_aspect(&self, src_w: u32, src_h: u32) -> Rational {
        self.pixel_aspect.unwrap_or(Rational::ONE) * Rational::new(src_w as i64, src_h.max(1) as i64)
    }
}

/// 1035i の、絵のある走査線の数（書き出しの都合で 1034・1036 本になったものも）
pub const HIVISION_LINES: std::ops::RangeInclusive<u32> = 1034..=1036;

/// 1035i（アナログハイビジョン = MUSE の世代。走査線 1125 本のうち、絵のある線が 1035 本）の素材なら、画素の縦横比。
/// 1035 本で 16:9 の絵なので、1920x1035 を画素の形のまま（1.855:1 で）見せるのは間違いで、縦に伸ばして 1920x1080 にする（画素は 23:24）。
/// `aspect` はファイルに書かれた画素の縦横比。1920x1035 の画素が正方形という前提の値（1440x1035 の 4:3 など）も直す
pub fn hivision_aspect(w: u32, h: u32, interlaced: bool, aspect: Option<Rational>) -> Option<Rational> {
    let shown = w as f64 * aspect.map_or(1.0, |a| a.as_f64()) / h.max(1) as f64;
    (interlaced && HIVISION_LINES.contains(&h) && (shown - 1920.0 / 1035.0).abs() < 0.01).then(|| SourceFx::pixel_aspect_for(w, h, Rational::new(16, 9)))
}

/// よく使う表示の縦横比（元のフレーム全体の）
pub const DISPLAY_ASPECTS: [(i64, i64); 4] = [(4, 3), (16, 9), (1, 1), (3, 2)];

/// よく使うクロップ（中心の幅 x 高さ。元が大きいときだけ出す）
pub const CROP_PRESETS: [(u32, u32); 5] = [(640, 480), (704, 480), (480, 272), (704, 576), (1440, 1080)];

#[cfg(test)]
mod tests {
    use super::*;

    fn ntsc(w: u32, h: u32) -> StreamShape {
        StreamShape { width: w, height: h, frame_rate: Rational::new(30000, 1001) }
    }

    /// 向き: 出す大きさの幅と高さが入れ替わる。続けて回せる。前に保存したものには書かれない
    #[test]
    fn turned_pictures() {
        let s = StreamShape { width: 3840, height: 2160, frame_rate: Rational::integer(30) };
        let cw = Turn { degrees: 90, mirror: false };
        let fx = SourceFx { turn: cw, crop: Some(Crop { x: 0, y: 0, width: 1920, height: 1000 }), ..Default::default() };
        assert_eq!((fx.output(s).width, fx.output(s).height), (1000, 1920));
        assert_eq!((fx.unturned().output(s).width, fx.unturned().output(s).height), (1920, 1000));
        assert!(fx.changes_picture() && SourceFx { turn: cw, ..Default::default() }.changes_picture() && SourceFx::default().is_identity());
        assert_eq!(serde_json::to_string(&SourceFx { turn: cw, ..Default::default() }).unwrap(), r#"{"turn":{"degrees":90}}"#);
        assert_eq!(serde_json::to_string(&SourceFx::default()).unwrap(), "{}");
        // 右へ 4 回で元に戻る。反転した絵も、見えている向きで右へ回る
        for t in [Turn::NONE, cw, cw.mirrored()] {
            assert_eq!(t.turned(90).turned(90).turned(90).turned(90), t);
            assert_eq!(t.turned(90).turned(-90), t);
            assert_eq!(t.mirrored().mirrored(), t);
        }
        assert_eq!(Turn::NONE.mirrored().turned(90), Turn { degrees: 270, mirror: true });
        assert!(!Turn { degrees: 45, mirror: false }.is_valid() && !Turn { degrees: 360, mirror: false }.is_valid());
    }

    #[test]
    fn rates_and_sizes() {
        let s = ntsc(720, 480);
        let q = SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() };
        assert_eq!(q.output(s), StreamShape { width: 720, height: 480, frame_rate: Rational::new(60000, 1001) });
        let b = SourceFx { deinterlace: Deinterlace::Bob, ..Default::default() };
        // Bob: フレームは縦が半分、出すときは元の縦横比に伸ばす
        assert_eq!(b.pre_crop(s).height, 240);
        assert_eq!(b.output(s), StreamShape { width: 720, height: 480, frame_rate: Rational::new(60000, 1001) });
        let i = SourceFx { deinterlace: Deinterlace::Ivtc, ..Default::default() };
        assert_eq!(i.output(s).frame_rate, Rational::new(24000, 1001));
        let f = SourceFx { deinterlace: Deinterlace::FieldShift, ..Default::default() };
        assert_eq!(f.output(s), s);
    }

    #[test]
    fn aspect_stretches_without_shrinking() {
        let s = ntsc(720, 480);
        let par43 = SourceFx::pixel_aspect_for(720, 480, Rational::new(4, 3));
        assert_eq!(par43, Rational::new(8, 9));
        let fx = SourceFx { pixel_aspect: Some(par43), ..Default::default() };
        assert_eq!((fx.output(s).width, fx.output(s).height), (720, 540));
        // Bob のあとも 4:3 のまま (720x240 → 720x540)
        let bob = SourceFx { deinterlace: Deinterlace::Bob, ..fx.clone() };
        assert_eq!((bob.output(s).width, bob.output(s).height), (720, 540));
        let wide = SourceFx { pixel_aspect: Some(SourceFx::pixel_aspect_for(720, 480, Rational::new(16, 9))), ..Default::default() };
        assert_eq!((wide.output(s).width, wide.output(s).height), (854, 480));
        // 1440x1080 の 16:9 → 1920x1080
        let hd = SourceFx { pixel_aspect: Some(SourceFx::pixel_aspect_for(1440, 1080, Rational::new(16, 9))), ..Default::default() };
        assert_eq!(hd.output(ntsc(1440, 1080)), ntsc(1920, 1080));
        // 1920x486 の 4:3 → 1920x1440
        let wide_ntsc = SourceFx { pixel_aspect: Some(SourceFx::pixel_aspect_for(1920, 486, Rational::new(4, 3))), ..Default::default() };
        assert_eq!((wide_ntsc.output(ntsc(1920, 486)).width, wide_ntsc.output(ntsc(1920, 486)).height), (1920, 1440));
    }

    /// 1035i は 16:9: 1920x1035 は 1920x1080 に伸ばす。プログレッシブ・1080i・もう 16:9 と書かれたものはそのまま
    #[test]
    fn hivision_is_16_by_9() {
        let size = |w, h, a| {
            let o = SourceFx { pixel_aspect: hivision_aspect(w, h, true, a), ..Default::default() }.output(ntsc(w, h));
            (o.width, o.height)
        };
        assert_eq!(hivision_aspect(1920, 1035, true, None), Some(Rational::new(23, 24)));
        assert_eq!((size(1920, 1035, None), size(1920, 1036, None), size(1920, 1034, None)), ((1920, 1080), (1920, 1080), (1920, 1080)));
        assert_eq!(size(1440, 1035, Some(Rational::new(4, 3))), (1840, 1035));
        for (w, h, i, a) in [(1920, 1035, false, None), (1920, 1080, true, None), (1920, 1038, true, None), (1920, 1035, true, Some(Rational::new(23, 24))), (720, 1035, true, None)] {
            assert_eq!(hivision_aspect(w, h, i, a), None, "{w}x{h} {i} {a:?}");
        }
    }

    #[test]
    fn crop_keeps_pixel_aspect() {
        let s = ntsc(720, 480);
        let fx = SourceFx { crop: Some(Crop::centered(720, 480, 640, 480)), ..Default::default() };
        assert_eq!(fx.crop.unwrap(), Crop { x: 40, y: 0, width: 640, height: 480 });
        assert_eq!((fx.output(s).width, fx.output(s).height), (640, 480));
        // Bob では縦をフレームに合わせて半分に
        let bob = SourceFx { deinterlace: Deinterlace::Bob, ..fx.clone() };
        assert_eq!(bob.crop_in(s), Crop { x: 40, y: 0, width: 640, height: 240 });
        // 画素の縦横比はクロップしても同じ (4:3 の 720 の画素 8:9 で 640x480 → 640x540)
        let par = SourceFx { pixel_aspect: Some(Rational::new(8, 9)), ..fx };
        assert_eq!((par.output(s).width, par.output(s).height), (640, 540));
        let psp = SourceFx { crop: Some(Crop::centered(720, 480, 480, 272)), ..Default::default() };
        assert_eq!(psp.crop.unwrap(), Crop { x: 120, y: 104, width: 480, height: 272 });
    }

    #[test]
    fn identity_and_signature() {
        assert!(SourceFx::default().is_identity());
        assert_eq!(SourceFx::default().signature(), None);
        let fx = SourceFx { pixel_aspect: Some(Rational::ONE), ..Default::default() };
        assert!(fx.is_identity() && !fx.needs_filter());
        let fx = SourceFx { pixel_aspect: Some(Rational::new(8, 9)), ..Default::default() };
        assert!(!fx.is_identity() && !fx.needs_filter() && fx.signature().is_some());
        let j = serde_json::to_string(&SourceFx { deinterlace: Deinterlace::Bob, field_order: Some(FieldOrder::Bff), ..Default::default() }).unwrap();
        assert_eq!(j, r#"{"deinterlace":"bob","field_order":"bff"}"#);
    }

    /// 手で指定するタイルの並び: 選べる格子・置く順・印とファイルの書き方
    #[test]
    fn tile_grid_choices_and_order() {
        let c = |n| TileGrid::choices(n).iter().map(|g| (g.cols, g.rows)).collect::<Vec<_>>();
        assert!(c(0).is_empty() && c(1).is_empty());
        assert_eq!(c(2), vec![(2, 1), (1, 2)]);
        assert_eq!(c(4), vec![(2, 2), (4, 1), (1, 4)]);
        assert_eq!(c(8), vec![(4, 2), (2, 4), (8, 1), (1, 8)]);
        let g = TileGrid { cols: 3, rows: 2, down: false };
        assert_eq!((0..6).map(|i| g.cell(i)).collect::<Vec<_>>(), vec![(0, 0), (1, 0), (2, 0), (0, 1), (1, 1), (2, 1)]);
        let d = TileGrid { down: true, ..g };
        assert_eq!((0..6).map(|i| d.cell(i)).collect::<Vec<_>>(), vec![(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)]);
        // 壊れた値でも落ちない
        assert_eq!(TileGrid { cols: 0, rows: 0, down: true }.cell(3), (3, 0));
        assert_eq!(TileGrid { cols: u32::MAX, rows: 2, down: false }.count(), 0);
        let fx = SourceFx { tiles: Some(g), ..Default::default() };
        assert!(!fx.is_identity() && !fx.changes_picture() && fx.signature().is_some());
        assert_eq!(serde_json::to_string(&fx).unwrap(), r#"{"tiles":{"cols":3,"rows":2}}"#);
        assert_eq!(serde_json::from_str::<SourceFx>(r#"{"tiles":{"cols":3,"rows":2,"down":true}}"#).unwrap().tiles, Some(d));
        assert_eq!(serde_json::from_str::<SourceFx>("{}").unwrap().tiles, None);
    }

    #[test]
    fn signature_ignores_quality_method() {
        let fx = SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() };
        for m in QualityMethod::ALL {
            assert_eq!(SourceFx { quality_method: m, ..fx.clone() }.signature(), fx.signature(), "{m:?}");
        }
        // 方式だけ (解除なし) なら処理なしと同じ
        assert_eq!(SourceFx { quality_method: QualityMethod::Qtgmc, ..Default::default() }.signature(), None);
    }

    #[test]
    fn plugin_output_overrides_shape() {
        let s = ntsc(720, 480);
        let fx = SourceFx {
            plugins: vec![PluginFilter { id: "x".into(), params: Map::new(), output: Some(StreamShape { width: 1440, height: 960, frame_rate: Rational::new(60000, 1001) }) }],
            crop: Some(Crop::centered(720, 480, 640, 480)),
            ..Default::default()
        };
        // クロップは比で合わせる (640/720 の幅)
        assert_eq!(fx.output(s), StreamShape { width: 1280, height: 960, frame_rate: Rational::new(60000, 1001) });
    }
}

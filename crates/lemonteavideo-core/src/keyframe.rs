//! キーフレーム（編集拡張）: クリップの値（位置・拡大・回転・不透明度・音量・パン・色補正・文字・クロマキー・手ブレ補正の強さなど）を時間に沿って変える。
//!
//! - キーフレームの時刻はクリップの素材の中の時刻（`source_in` と同じ基準）。クリップを動かすと一緒に動き、
//!   頭をトリムしても映像の中身に対する位置は変わらない。分割すると、分割位置に端のキーフレームを両側に作り（その位置の値。
//!   区間の形も保つ）、それぞれのクリップの範囲の外のキーフレームを消す（`Clip::trim_keyframes`。見た目は分割の前と同じ）
//! - 値を変える区間の形（補間）は、区間の頭のキーフレームに持つ（`Keyframe::interp`）。リニア・イーズ（イン / アウト / 両方）・
//!   ベジェ（ハンドルで自由に）・なし（段差。次のキーフレームまで値を保つ）
//! - 最初のキーフレームより前は最初の値、最後より後は最後の値
//! - キーフレームのある値は、クリップの固定の値（`transform` / `gain_db` / `color`）の代わりにこの曲線を使う
//! - タイムラインの「編集拡張」がオンのときだけ付けられる。付いているクリップ（中のグループも）があるあいだはオフにできない
//!   （`Project::keyframe_users`）

use crate::{ChromaKey, Clip, ClipSource, ColorCorrection, Rational, TextPart, TextStyle, Transform};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 文字の要素（`TextPart`）の、キーフレームを打てる値（`Param::TextPart`）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PartValue {
    /// 色（グラデーションなら始まりの色）
    Color,
    /// グラデーションの終わりの色
    EndColor,
    /// グラデーションの向き（度）
    Angle,
}

impl PartValue {
    pub const ALL: [PartValue; 3] = [PartValue::Color, PartValue::EndColor, PartValue::Angle];

    /// 保存形式の名前（"part{番号}." の後ろ）
    fn key(self) -> &'static str {
        match self {
            PartValue::Color => "color",
            PartValue::EndColor => "end_color",
            PartValue::Angle => "angle",
        }
    }
}

/// キーフレームを打てる値
///
/// 並び（宣言の順）は展開した行の並び。値はすべて `f64` で持ち、色の値（`Param::is_rgba`）は `0xRRGGBBAA` の整数
/// （`pack_rgba`）。色の値の区間は、変わり方の曲線で 0〜1 の割合を出し、その割合で色を混ぜる（`eval_param`）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Param {
    /// 位置 X（タイムラインの画素。0 は中央）
    X,
    /// 位置 Y
    Y,
    /// 拡大（1 = 素材の 1 画素がタイムラインの 1 画素）
    Scale,
    /// 回転（度）
    Rotation,
    /// 不透明度（0〜1）
    Opacity,
    /// 表示比率: 横の倍率（1 = そのまま）
    AspectX,
    /// 表示比率: 縦の倍率
    AspectY,
    /// 文字: 大きさ（画素）
    TextSize,
    /// 文字: 色（`0xRRGGBBAA`）
    TextColor,
    /// 文字の要素の値: 要素の番号（`TextPart::id`）と、どの値か。保存形式では "part{番号}.{値の名前}"
    TextPart(u16, PartValue),
    /// 文字: 縁取りの太さ（画素）
    OutlineWidth,
    /// 文字: 縁取りの色（`0xRRGGBBAA`）
    OutlineColor,
    /// 文字: 行間（大きさに対する倍率）
    LineHeight,
    /// 文字のシャドウ: 色（`0xRRGGBBAA`）
    ShadowColor,
    /// 文字のシャドウ: 濃度（0〜100）
    ShadowOpacity,
    /// 文字のシャドウ: 範囲（ぼかし。画素）
    ShadowBlur,
    /// 文字のシャドウ: 距離（画素）
    ShadowDistance,
    /// 文字のシャドウ: 向き（度）
    ShadowAngle,
    /// クロマキー: 透明にする色（`0xRRGGBBFF`。不透明度は使わない。区間は割合で色を混ぜる）
    KeyColor,
    /// クロマキー: 許容の幅（0〜100）
    KeyTolerance,
    /// クロマキー: 境界のぼかし（0〜100）
    KeySoftness,
    /// クロマキー: スピル除去（0〜100。色拡張がオンのとき）
    KeySpill,
    /// 手ブレ補正: 強さ（0〜100%。解析した揺れを打ち消す割合。拡大率は変えない）
    StabStrength,
    /// VR での向き（度。右が正、上が正）・傾き（度。絵を時計回り）・画角（度）・距離（メートル。平らな画面を空間に置くとき）
    VrYaw,
    VrPitch,
    VrRoll,
    VrFov,
    VrDistance,
    /// 音量（dB）
    Volume,
    /// パン: 左右（-100 = 左 〜 100 = 右。`Pan::x`）
    PanX,
    /// パン: 前後（100 = 前 〜 -100 = 後ろ。`Pan::y`。後ろのスピーカーのあるタイムラインで使う）
    PanY,
    /// 色補正: 露出（段）
    Exposure,
    /// 色補正: コントラスト
    Contrast,
    /// 色補正: 彩度
    Saturation,
    /// 色補正: 色温度
    Temperature,
    /// 色補正: 色かぶり
    Tint,
    /// 色相環: リフトの青み / 赤み / 明るさ
    LiftCb,
    LiftCr,
    LiftLuma,
    /// 色相環: ガンマの青み / 赤み / 明るさ
    GammaCb,
    GammaCr,
    GammaLuma,
    /// 色相環: ゲインの青み / 赤み / 明るさ
    GainCb,
    GainCr,
    GainLuma,
    /// LUT の強さ（0〜100%）
    LutStrength,
    /// トーンカーブの形（値は `ColorCorrection::curve_keys` の番号。区間は前後の形の表を割合で混ぜる）
    Curves,
    /// LUT のファイル（値は `ColorCorrection::lut_keys` の番号。区間は前後の LUT を割合で混ぜる）
    LutFile,
    /// 映像のエフェクトの値: (エフェクトの `id`, 値の名前の番号（`effects::KEYS`）)。保存形式では "fx{id}.{名前}"
    Fx(u16, u8),
}

impl Serialize for Param {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.key())
    }
}

impl<'de> Deserialize<'de> for Param {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Param::from_key(&s).ok_or_else(|| serde::de::Error::custom(tf!("知らない値 {s:?}")))
    }
}

impl Param {
    pub const ALL: [Param; 47] = [
        Param::X,
        Param::Y,
        Param::Scale,
        Param::Rotation,
        Param::Opacity,
        Param::AspectX,
        Param::AspectY,
        Param::TextSize,
        Param::TextColor,
        Param::OutlineWidth,
        Param::OutlineColor,
        Param::LineHeight,
        Param::ShadowColor,
        Param::ShadowOpacity,
        Param::ShadowBlur,
        Param::ShadowDistance,
        Param::ShadowAngle,
        Param::KeyColor,
        Param::KeyTolerance,
        Param::KeySoftness,
        Param::KeySpill,
        Param::StabStrength,
        Param::VrYaw,
        Param::VrPitch,
        Param::VrRoll,
        Param::VrFov,
        Param::VrDistance,
        Param::Volume,
        Param::PanX,
        Param::PanY,
        Param::Exposure,
        Param::Contrast,
        Param::Saturation,
        Param::Temperature,
        Param::Tint,
        Param::LiftCb,
        Param::LiftCr,
        Param::LiftLuma,
        Param::GammaCb,
        Param::GammaCr,
        Param::GammaLuma,
        Param::GainCb,
        Param::GainCr,
        Param::GainLuma,
        Param::LutStrength,
        Param::Curves,
        Param::LutFile,
    ];
    /// 形の値（数でなく、トーンカーブの点・LUT のファイルを持つ値）。キーフレームの値は形の番号で、区間は前後の形を割合で混ぜる
    /// （色の値と同じく、変わり方の曲線で 0〜1 の割合を出す）。色補正の値（`is_color`）
    pub const SHAPES: [Param; 2] = [Param::Curves, Param::LutFile];
    /// 位置・拡大・回転・不透明度・表示比率（映像のクリップ）
    pub const TRANSFORM: [Param; 7] = [Param::X, Param::Y, Param::Scale, Param::Rotation, Param::Opacity, Param::AspectX, Param::AspectY];
    /// 文字の値（文字のクリップ。シャドウの値は `SHADOW`）
    pub const TEXT: [Param; 10] = [
        Param::TextSize,
        Param::TextColor,
        Param::OutlineWidth,
        Param::OutlineColor,
        Param::LineHeight,
        Param::ShadowColor,
        Param::ShadowOpacity,
        Param::ShadowBlur,
        Param::ShadowDistance,
        Param::ShadowAngle,
    ];
    /// 文字のシャドウの値（シャドウを付けているとき）
    pub const SHADOW: [Param; 5] = [Param::ShadowColor, Param::ShadowOpacity, Param::ShadowBlur, Param::ShadowDistance, Param::ShadowAngle];
    /// クロマキーの値（クロマキーを付けているとき）
    pub const KEY: [Param; 4] = [Param::KeyColor, Param::KeyTolerance, Param::KeySoftness, Param::KeySpill];
    /// VR での向きの値（クリップの `vr` があるとき）
    pub const VR: [Param; 5] = [Param::VrYaw, Param::VrPitch, Param::VrRoll, Param::VrFov, Param::VrDistance];
    /// 色補正のすべて（映像のクリップ。色拡張がオンのとき）
    pub const COLOR: [Param; 15] = [
        Param::Exposure,
        Param::Contrast,
        Param::Saturation,
        Param::Temperature,
        Param::Tint,
        Param::LiftCb,
        Param::LiftCr,
        Param::LiftLuma,
        Param::GammaCb,
        Param::GammaCr,
        Param::GammaLuma,
        Param::GainCb,
        Param::GainCr,
        Param::GainLuma,
        Param::LutStrength,
    ];
    /// パン（音声トラックの素材のクリップ）
    pub const PAN: [Param; 2] = [Param::PanX, Param::PanY];
    /// 色補正の基本補正
    pub const COLOR_BASIC: [Param; 5] = [Param::Exposure, Param::Contrast, Param::Saturation, Param::Temperature, Param::Tint];
    /// 色相環（リフト・ガンマ・ゲインの順に、青み・赤み・明るさ）
    pub const WHEELS: [Param; 9] = [Param::LiftCb, Param::LiftCr, Param::LiftLuma, Param::GammaCb, Param::GammaCr, Param::GammaLuma, Param::GainCb, Param::GainCr, Param::GainLuma];

    /// 画面に出す名前
    pub fn label(&self) -> &'static str {
        match self {
            Param::Fx(_, k) => crate::effects::KEYS.get(*k as usize).map_or(tr!("エフェクトの値"), |s| lemonteavideo_i18n::tr(s.label)),
            Param::X => tr!("位置 X"),
            Param::Y => tr!("位置 Y"),
            Param::Scale => tr!("拡大"),
            Param::Rotation => tr!("回転"),
            Param::Opacity => tr!("不透明度"),
            Param::AspectX => tr!("表示比率 (横)"),
            Param::AspectY => tr!("表示比率 (縦)"),
            Param::TextSize => tr!("文字の大きさ"),
            Param::TextColor => tr!("文字の色"),
            Param::TextPart(_, PartValue::Color) => tr!("要素の色"),
            Param::TextPart(_, PartValue::EndColor) => tr!("要素のグラデーションの色"),
            Param::TextPart(_, PartValue::Angle) => tr!("要素のグラデーションの向き"),
            Param::OutlineWidth => tr!("縁取りの太さ"),
            Param::OutlineColor => tr!("縁取りの色"),
            Param::LineHeight => tr!("行間"),
            Param::ShadowColor => tr!("影の色"),
            Param::ShadowOpacity => tr!("影の濃度"),
            Param::ShadowBlur => tr!("影の範囲"),
            Param::ShadowDistance => tr!("影の距離"),
            Param::ShadowAngle => tr!("影の向き"),
            Param::KeyColor => tr!("キーの色"),
            Param::KeyTolerance => tr!("キーの許容の幅"),
            Param::KeySoftness => tr!("キーの境界のぼかし"),
            Param::KeySpill => tr!("スピル除去"),
            Param::StabStrength => tr!("手ブレ補正の強さ"),
            Param::VrYaw => tr!("VR の向き (左右)"),
            Param::VrPitch => tr!("VR の向き (上下)"),
            Param::VrRoll => tr!("VR の傾き"),
            Param::VrFov => tr!("VR の画角"),
            Param::VrDistance => tr!("VR の距離"),
            Param::Volume => tr!("音量"),
            Param::PanX => tr!("パン (左右)"),
            Param::PanY => tr!("パン (前後)"),
            Param::Exposure => tr!("露出"),
            Param::Contrast => tr!("コントラスト"),
            Param::Saturation => tr!("彩度"),
            Param::Temperature => tr!("色温度"),
            Param::Tint => tr!("色かぶり"),
            Param::LiftCb => tr!("リフト 青み"),
            Param::LiftCr => tr!("リフト 赤み"),
            Param::LiftLuma => tr!("リフト 明るさ"),
            Param::GammaCb => tr!("ガンマ 青み"),
            Param::GammaCr => tr!("ガンマ 赤み"),
            Param::GammaLuma => tr!("ガンマ 明るさ"),
            Param::GainCb => tr!("ゲイン 青み"),
            Param::GainCr => tr!("ゲイン 赤み"),
            Param::GainLuma => tr!("ゲイン 明るさ"),
            Param::LutStrength => tr!("LUT の強さ"),
            Param::Curves => tr!("トーンカーブ"),
            Param::LutFile => tr!("LUT のファイル"),
        }
    }

    /// 保存形式・MCP での名前
    pub fn key(&self) -> String {
        if let Param::Fx(id, k) = self {
            return format!("fx{id}.{}", crate::effects::KEYS.get(*k as usize).map_or("?", |s| s.name));
        }
        if let Param::TextPart(id, v) = self {
            return format!("part{id}.{}", v.key());
        }
        self.unit_key().to_string()
    }

    fn unit_key(&self) -> &'static str {
        match self {
            Param::Fx(..) | Param::TextPart(..) => "",
            Param::X => "x",
            Param::Y => "y",
            Param::Scale => "scale",
            Param::Rotation => "rotation",
            Param::Opacity => "opacity",
            Param::AspectX => "aspect_x",
            Param::AspectY => "aspect_y",
            Param::TextSize => "text_size",
            Param::TextColor => "text_color",
            Param::OutlineWidth => "outline_width",
            Param::OutlineColor => "outline_color",
            Param::LineHeight => "line_height",
            Param::ShadowColor => "shadow_color",
            Param::ShadowOpacity => "shadow_opacity",
            Param::ShadowBlur => "shadow_blur",
            Param::ShadowDistance => "shadow_distance",
            Param::ShadowAngle => "shadow_angle",
            Param::KeyColor => "key_color",
            Param::KeyTolerance => "key_tolerance",
            Param::KeySoftness => "key_softness",
            Param::KeySpill => "key_spill",
            Param::StabStrength => "stabilize_strength",
            Param::VrYaw => "vr_yaw",
            Param::VrPitch => "vr_pitch",
            Param::VrRoll => "vr_roll",
            Param::VrFov => "vr_fov",
            Param::VrDistance => "vr_distance",
            Param::Volume => "volume",
            Param::PanX => "pan_x",
            Param::PanY => "pan_y",
            Param::Exposure => "exposure",
            Param::Contrast => "contrast",
            Param::Saturation => "saturation",
            Param::Temperature => "temperature",
            Param::Tint => "tint",
            Param::LiftCb => "lift_cb",
            Param::LiftCr => "lift_cr",
            Param::LiftLuma => "lift_luma",
            Param::GammaCb => "gamma_cb",
            Param::GammaCr => "gamma_cr",
            Param::GammaLuma => "gamma_luma",
            Param::GainCb => "gain_cb",
            Param::GainCr => "gain_cr",
            Param::GainLuma => "gain_luma",
            Param::LutStrength => "lut_strength",
            Param::Curves => "curves",
            Param::LutFile => "lut_file",
        }
    }

    pub fn from_key(s: &str) -> Option<Param> {
        if let Some(rest) = s.strip_prefix("fx") {
            let (id, name) = rest.split_once('.')?;
            return Some(Param::Fx(id.parse().ok()?, crate::effects::key_index(name)?));
        }
        if let Some(rest) = s.strip_prefix("part") {
            let (id, name) = rest.split_once('.')?;
            return Some(Param::TextPart(id.parse().ok()?, PartValue::ALL.into_iter().find(|v| v.key() == name)?));
        }
        Param::ALL.into_iter().find(|p| p.unit_key() == s)
    }

    /// エフェクトの値なら (エフェクトの id, 値の決まり)
    pub fn fx(&self) -> Option<(u16, &'static crate::effects::KeySpec)> {
        match self {
            Param::Fx(id, k) => crate::effects::KEYS.get(*k as usize).map(|s| (*id, s)),
            _ => None,
        }
    }

    /// 取れる値の範囲
    pub fn range(&self) -> (f64, f64) {
        match self {
            Param::Fx(..) => self.fx().map_or((0.0, 0.0), |(_, s)| (s.lo, s.hi)),
            Param::X | Param::Y => (-100_000.0, 100_000.0),
            Param::Scale => (0.0001, 100.0),
            Param::AspectX | Param::AspectY => (0.0, 100.0),
            Param::Rotation | Param::ShadowAngle | Param::TextPart(_, PartValue::Angle) | Param::VrYaw | Param::VrRoll => (-36_000.0, 36_000.0),
            Param::VrPitch => (-90.0, 90.0),
            Param::VrFov => crate::vr::VrView::FOV,
            Param::VrDistance => crate::vr::VrView::DISTANCE,
            Param::Opacity => (0.0, 1.0),
            Param::TextSize => (1.0, 10_000.0),
            Param::OutlineWidth => (0.0, 2_000.0),
            Param::LineHeight => (0.1, 10.0),
            Param::ShadowBlur => (0.0, 5_000.0),
            Param::ShadowDistance => (0.0, 20_000.0),
            Param::TextColor | Param::TextPart(..) | Param::OutlineColor | Param::ShadowColor | Param::KeyColor => (0.0, RGBA_MAX),
            Param::ShadowOpacity | Param::KeyTolerance | Param::KeySoftness | Param::KeySpill | Param::StabStrength => (0.0, 100.0),
            Param::Volume => (-96.0, 24.0),
            Param::Exposure => (-4.0, 4.0),
            Param::LutStrength => (0.0, 100.0),
            Param::Curves | Param::LutFile => (NEW_SHAPE, (SHAPE_MAX - 1) as f64),
            _ => (-100.0, 100.0),
        }
    }

    /// 値を範囲に収める（ベジェの行き過ぎも範囲の中に）。色の値は整数に
    pub fn limit(&self, v: f64) -> f64 {
        let (lo, hi) = self.range();
        let v = v.clamp(lo, hi);
        if self.is_rgba() || self.is_shape() { v.round() } else { v }
    }

    /// クリップ `c` での範囲（文字のクリップの表示比率は 100% まで。拡大して描くと字が粗くなるので、大きくするときは文字の大きさで。
    /// `Clip::fold_text_aspect`）
    pub fn range_for(&self, c: &Clip) -> (f64, f64) {
        let (lo, hi) = self.range();
        if matches!(self, Param::AspectX | Param::AspectY) && matches!(c.source, ClipSource::Text { .. }) { (lo, hi.min(1.0)) } else { (lo, hi) }
    }

    /// クリップ `c` での範囲に収める（`range_for`）
    pub fn limit_for(&self, c: &Clip, v: f64) -> f64 {
        let (_, hi) = self.range_for(c);
        self.limit(v).min(hi)
    }

    /// 色補正の値か（形の値も）
    pub fn is_color(&self) -> bool {
        Param::COLOR.contains(self) || self.is_shape()
    }

    /// 形の値か（`SHAPES`）
    pub fn is_shape(&self) -> bool {
        matches!(self, Param::Curves | Param::LutFile)
    }

    /// 区間を割合で混ぜる値か（色の値・形の値。値の曲線・速度のグラフはない）
    pub fn is_mixed(&self) -> bool {
        self.is_rgba() || self.is_shape()
    }

    pub fn is_transform(&self) -> bool {
        Param::TRANSFORM.contains(self)
    }

    /// 文字の値か（シャドウ・要素の値も）
    pub fn is_text(&self) -> bool {
        Param::TEXT.contains(self) || matches!(self, Param::TextPart(..))
    }

    /// 文字のスタイル `st` のある文字の値すべて（`TEXT` と、要素ごとの値。2 色目・向きはグラデーションのある要素だけ）
    pub fn text_params(st: &TextStyle) -> impl Iterator<Item = Param> + use<> {
        let of = |p: &TextPart| PartValue::ALL.map(|v| Param::TextPart(p.id, v));
        let parts: Vec<Param> = st.parts.iter().flat_map(of).filter(|p| p.in_style(st)).collect();
        Param::TEXT.into_iter().chain(parts)
    }

    /// 文字の要素の値なら、文字のスタイル `st` にその値があるか（要素がある・2 色目と向きはグラデーションもある）。ほかの値は true
    pub fn in_style(&self, st: &TextStyle) -> bool {
        let Param::TextPart(id, v) = self else { return true };
        st.parts.iter().any(|p| p.id == *id && (*v == PartValue::Color || p.gradient.is_some()))
    }

    /// パンの値か
    pub fn is_pan(&self) -> bool {
        matches!(self, Param::PanX | Param::PanY)
    }

    /// VR での向きの値か
    pub fn is_vr(&self) -> bool {
        Param::VR.contains(self)
    }

    /// クロマキーの値か
    pub fn is_key(&self) -> bool {
        Param::KEY.contains(self)
    }

    /// 色の値か（`0xRRGGBBAA`。区間は割合で色を混ぜる。ハンドルの値の差は割合 0〜1 の差）
    pub fn is_rgba(&self) -> bool {
        matches!(self, Param::TextColor | Param::TextPart(_, PartValue::Color | PartValue::EndColor) | Param::OutlineColor | Param::ShadowColor | Param::KeyColor) || self.fx().is_some_and(|(_, s)| s.kind == crate::effects::ValueKind::Color)
    }

    /// 画面に出す値（単位つき）
    pub fn format(&self, v: f64) -> String {
        match self {
            Param::Fx(..) => match self.fx() {
                Some((_, s)) if s.kind == crate::effects::ValueKind::Color => rgba_hex(unpack_rgba(v)),
                Some((_, s)) => match s.kind {
                    crate::effects::ValueKind::Choice(items) => items.get(v.round().max(0.0) as usize).map_or("", |s| lemonteavideo_i18n::tr(s)).to_string(),
                    crate::effects::ValueKind::Toggle => if v >= 0.5 { tr!("オン").into() } else { tr!("オフ").into() },
                    _ if s.unit.is_empty() => format!("{v:.1}"),
                    _ => format!("{v:.1} {}", lemonteavideo_i18n::tr(s.unit)),
                },
                None => format!("{v}"),
            },
            Param::X | Param::Y => format!("{v:.1}"),
            Param::Scale | Param::Opacity | Param::AspectX | Param::AspectY => format!("{:.1}%", v * 100.0),
            Param::Rotation | Param::ShadowAngle | Param::TextPart(_, PartValue::Angle) | Param::VrYaw | Param::VrPitch | Param::VrRoll | Param::VrFov => format!("{v:.1}°"),
            Param::VrDistance => format!("{v:.2} m"),
            Param::TextSize | Param::OutlineWidth | Param::ShadowBlur | Param::ShadowDistance => format!("{v:.1} px"),
            Param::LineHeight => format!("{v:.2}"),
            Param::TextColor | Param::TextPart(..) | Param::OutlineColor | Param::ShadowColor | Param::KeyColor => rgba_hex(unpack_rgba(v)),
            Param::StabStrength => format!("{v:.0}%"),
            Param::ShadowOpacity | Param::KeyTolerance | Param::KeySoftness | Param::KeySpill => format!("{v:.0}"),
            Param::Volume => format!("{v:+.1} dB"),
            Param::PanX if v.abs() < 0.5 => tr!("中央").into(),
            Param::PanX if v < 0.0 => tf!("左 {:.0}", -v),
            Param::PanX => tf!("右 {v:.0}"),
            Param::PanY if v.abs() < 0.5 => tr!("中心").into(),
            Param::PanY if v < 0.0 => tf!("後ろ {:.0}", -v),
            Param::PanY => tf!("前 {v:.0}"),
            Param::Exposure => tf!("{v:+.2} 段"),
            Param::LutStrength => format!("{v:.0}%"),
            Param::Curves if v < 0.0 => tr!("今の形").into(),
            Param::Curves => tf!("形 {}", v as i64 + 1),
            Param::LutFile if v < 0.0 => tr!("今のファイル").into(),
            Param::LutFile => tf!("ファイル {}", v as i64 + 1),
            _ => format!("{v:+.0}"),
        }
    }

    /// 速度（値の 1 秒あたりの変化）を画面に出す
    pub fn format_speed(&self, v: f64) -> String {
        match self {
            Param::Fx(..) => tf!("{v:+.1} {}/秒", self.fx().map_or("", |(_, s)| lemonteavideo_i18n::tr(s.unit))),
            Param::Scale | Param::Opacity | Param::AspectX | Param::AspectY => tf!("{:+.1}%/秒", v * 100.0),
            Param::Rotation | Param::ShadowAngle | Param::TextPart(_, PartValue::Angle) | Param::VrYaw | Param::VrPitch | Param::VrRoll | Param::VrFov => tf!("{v:+.1}°/秒"),
            Param::VrDistance => tf!("{v:+.2} m/秒"),
            Param::TextSize | Param::OutlineWidth | Param::ShadowBlur | Param::ShadowDistance | Param::X | Param::Y => tf!("{v:+.1} px/秒"),
            Param::LineHeight => tf!("{v:+.2}/秒"),
            Param::Volume => tf!("{v:+.1} dB/秒"),
            Param::Exposure => tf!("{v:+.2} 段/秒"),
            Param::StabStrength => tf!("{v:+.1}%/秒"),
            _ => tf!("{v:+.1}/秒"),
        }
    }

    /// キーフレームがないときの値（クリップの固定の値）
    pub fn static_value(&self, c: &Clip) -> f64 {
        let tf = c.transform.clone().unwrap_or(IDENTITY);
        match self {
            Param::X => tf.x,
            Param::Y => tf.y,
            Param::Scale => tf.scale,
            Param::Rotation => tf.rotation_deg,
            Param::Opacity => tf.opacity,
            Param::AspectX => tf.aspect_x,
            Param::AspectY => tf.aspect_y,
            Param::Volume => c.gain_db,
            Param::PanX => c.pan.unwrap_or_default().x,
            Param::PanY => c.pan.unwrap_or_default().y,
            p if p.is_text() => match &c.source {
                ClipSource::Text { style, .. } => p.text_value(style),
                _ => p.text_value(&TextStyle::default()),
            },
            p if p.is_key() => p.key_value(&c.chroma_key.clone().unwrap_or_default()),
            Param::StabStrength => c.stabilize.unwrap_or_default().strength,
            p if p.is_vr() => p.vr_value(&c.vr.unwrap_or(crate::vr::VrView::front(crate::vr::Vr::Full))),
            Param::Fx(id, _) => {
                let name = self.fx().map_or("", |(_, s)| s.name);
                c.effects.iter().find(|e| e.id == *id as u32).map_or(0.0, |e| e.get(name))
            }
            // 形の値: 固定の形を写して新しい番号にする印（`SetClipKeyframes` が番号に直す）
            Param::Curves | Param::LutFile => NEW_SHAPE,
            _ => c.color.as_ref().map(|cc| self.color_value(cc)).unwrap_or_else(|| if *self == Param::LutStrength { 100.0 } else { 0.0 }),
        }
    }

    /// VR での向きの値（VR の値でなければ 0）
    pub fn vr_value(&self, v: &crate::vr::VrView) -> f64 {
        match self {
            Param::VrYaw => v.yaw,
            Param::VrPitch => v.pitch,
            Param::VrRoll => v.roll,
            Param::VrFov => v.fov,
            Param::VrDistance => v.distance,
            _ => 0.0,
        }
    }

    pub fn set_vr_value(&self, v: &mut crate::vr::VrView, x: f64) {
        match self {
            Param::VrYaw => v.yaw = x,
            Param::VrPitch => v.pitch = x,
            Param::VrRoll => v.roll = x,
            Param::VrFov => v.fov = x,
            Param::VrDistance => v.distance = x,
            _ => {}
        }
    }

    /// 文字のスタイルの値（文字の値でなければ 0。シャドウがなければシャドウの既定の値）
    pub fn text_value(&self, st: &TextStyle) -> f64 {
        let sh = st.shadow.clone().unwrap_or_default();
        let col = |s: &str| pack_rgba(parse_rgba(s).unwrap_or([255, 255, 255, 255]));
        match self {
            Param::TextSize => st.size,
            Param::TextColor => col(&st.color),
            Param::TextPart(id, v) => {
                let part = st.parts.iter().find(|p| p.id == *id);
                let grad = part.and_then(|p| p.gradient.as_ref());
                match v {
                    PartValue::Angle => grad.map_or(0.0, |g| g.angle),
                    PartValue::EndColor if grad.is_some() => col(grad.map_or("", |g| &g.color)),
                    _ => col(part.map_or(&st.color, |p| &p.color)),
                }
            }
            Param::OutlineWidth => st.outline_width,
            Param::OutlineColor => pack_rgba(parse_rgba(&st.outline_color).unwrap_or([0, 0, 0, 255])),
            Param::LineHeight => st.line_height,
            Param::ShadowColor => pack_rgba(parse_rgba(&sh.color).unwrap_or([0, 0, 0, 255])),
            Param::ShadowOpacity => sh.opacity,
            Param::ShadowBlur => sh.blur,
            Param::ShadowDistance => sh.distance,
            Param::ShadowAngle => sh.angle,
            _ => 0.0,
        }
    }

    /// 文字のスタイルの値を書き換える（文字の値でなければ何もしない。シャドウの値はシャドウがあるときだけ）
    pub fn set_text_value(&self, st: &mut TextStyle, v: f64) {
        // 同じ値なら、書き方も変えない（小文字の色などを大文字に直すと、触っていないのに変わったことになる）
        if self.text_value(st) == v {
            return;
        }
        let hex = || rgba_hex(unpack_rgba(v));
        match self {
            Param::TextSize => st.size = v,
            Param::TextColor => st.color = hex(),
            Param::TextPart(id, value) => {
                let Some(p) = st.parts.iter_mut().find(|p| p.id == *id) else { return };
                match (value, &mut p.gradient) {
                    (PartValue::Color, _) => p.color = hex(),
                    (PartValue::EndColor, Some(g)) => g.color = hex(),
                    (PartValue::Angle, Some(g)) => g.angle = v,
                    _ => {}
                }
            }
            Param::OutlineWidth => st.outline_width = v,
            Param::OutlineColor => st.outline_color = hex(),
            Param::LineHeight => st.line_height = v,
            _ => {
                let Some(sh) = st.shadow.as_mut() else { return };
                match self {
                    Param::ShadowColor => sh.color = hex(),
                    Param::ShadowOpacity => sh.opacity = v,
                    Param::ShadowBlur => sh.blur = v,
                    Param::ShadowDistance => sh.distance = v,
                    Param::ShadowAngle => sh.angle = v,
                    _ => {}
                }
            }
        }
    }

    /// クロマキーの値（クロマキーの値でなければ 0）
    pub fn key_value(&self, k: &ChromaKey) -> f64 {
        match self {
            Param::KeyColor => k.rgb().map_or(0.0, |[r, g, b]| pack_rgba([r, g, b, 255])),
            Param::KeyTolerance => k.tolerance,
            Param::KeySoftness => k.softness,
            Param::KeySpill => k.spill,
            _ => 0.0,
        }
    }

    /// クロマキーの値を書き換える
    pub fn set_key_value(&self, k: &mut ChromaKey, v: f64) {
        if self.key_value(k) == v {
            return;
        }
        match self {
            Param::KeyColor => {
                let [r, g, b, _] = unpack_rgba(v);
                k.color = format!("#{r:02X}{g:02X}{b:02X}");
            }
            Param::KeyTolerance => k.tolerance = v,
            Param::KeySoftness => k.softness = v,
            Param::KeySpill => k.spill = v,
            _ => {}
        }
    }

    /// 色補正の値（色補正の値でなければ 0）
    pub fn color_value(&self, cc: &ColorCorrection) -> f64 {
        let w = &cc.wheels;
        match self {
            Param::Exposure => cc.exposure,
            Param::Contrast => cc.contrast,
            Param::Saturation => cc.saturation,
            Param::Temperature => cc.temperature,
            Param::Tint => cc.tint,
            Param::LiftCb => w.lift.cb,
            Param::LiftCr => w.lift.cr,
            Param::LiftLuma => w.lift.luma,
            Param::GammaCb => w.gamma.cb,
            Param::GammaCr => w.gamma.cr,
            Param::GammaLuma => w.gamma.luma,
            Param::GainCb => w.gain.cb,
            Param::GainCr => w.gain.cr,
            Param::GainLuma => w.gain.luma,
            Param::LutStrength => cc.lut.as_ref().map_or(100.0, |l| l.strength),
            _ => 0.0,
        }
    }

    /// 色補正の値を書き換える（色補正の値でなければ何もしない。LUT がなければ強さは書かない）
    pub fn set_color_value(&self, cc: &mut ColorCorrection, v: f64) {
        let w = &mut cc.wheels;
        match self {
            Param::Exposure => cc.exposure = v,
            Param::Contrast => cc.contrast = v,
            Param::Saturation => cc.saturation = v,
            Param::Temperature => cc.temperature = v,
            Param::Tint => cc.tint = v,
            Param::LiftCb => w.lift.cb = v,
            Param::LiftCr => w.lift.cr = v,
            Param::LiftLuma => w.lift.luma = v,
            Param::GammaCb => w.gamma.cb = v,
            Param::GammaCr => w.gamma.cr = v,
            Param::GammaLuma => w.gamma.luma = v,
            Param::GainCb => w.gain.cb = v,
            Param::GainCr => w.gain.cr = v,
            Param::GainLuma => w.gain.luma = v,
            Param::LutStrength => {
                if let Some(l) = cc.lut.as_mut() {
                    l.strength = v;
                }
            }
            _ => {}
        }
    }
}

/// 色の値の最大（`0xFFFFFFFF`）
pub const RGBA_MAX: f64 = 4_294_967_295.0;

/// 形の値（`Param::SHAPES`）のキーフレームの数の上限
pub const SHAPE_MAX: usize = 256;

/// 形の値のキーフレームの値に置くと、その時刻の形（キーフレームがなければ固定の形）を写した新しい形になる（`SetClipKeyframes`）
pub const NEW_SHAPE: f64 = -1.0;

/// 色（R, G, B, A）を `0xRRGGBBAA` の数に
pub fn pack_rgba(c: [u8; 4]) -> f64 {
    u32::from_be_bytes(c) as f64
}

/// `0xRRGGBBAA` の数を色（R, G, B, A）に
pub fn unpack_rgba(v: f64) -> [u8; 4] {
    (v.clamp(0.0, RGBA_MAX).round() as u32).to_be_bytes()
}

/// "#RRGGBB" / "#RRGGBBAA" を読む
pub fn parse_rgba(s: &str) -> Option<[u8; 4]> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() || !(h.len() == 6 || h.len() == 8) {
        return None;
    }
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([v(0)?, v(2)?, v(4)?, if h.len() == 8 { v(6)? } else { 255 }])
}

/// 色を "#RRGGBB"（不透明）/ "#RRGGBBAA" に
pub fn rgba_hex([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 { format!("#{r:02X}{g:02X}{b:02X}") } else { format!("#{r:02X}{g:02X}{b:02X}{a:02X}") }
}

/// 2 つの色を割合 `s` で混ぜる（R・G・B・A それぞれ。`s` が 0〜1 の外（ベジェの行き過ぎ）でも 0〜255 に収める）
pub fn mix_rgba(a: f64, b: f64, s: f64) -> f64 {
    let (a, b) = (unpack_rgba(a), unpack_rgba(b));
    let m = |i: usize| (a[i] as f64 + (b[i] as f64 - a[i] as f64) * s).round().clamp(0.0, 255.0) as u8;
    pack_rgba([m(0), m(1), m(2), m(3)])
}

/// 何もしない変形
pub const IDENTITY: Transform = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };

/// 次のキーフレームまでの区間の形
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Interp {
    /// 一定の速さで変わる
    #[default]
    Linear,
    /// ゆっくり始まる
    EaseIn,
    /// ゆっくり終わる
    EaseOut,
    /// ゆっくり始まり、ゆっくり終わる
    EaseInOut,
    /// ハンドル（`Keyframe::handles`）で自由な曲線
    Bezier,
    /// 次のキーフレームまで値を保ち、そこで切り替わる
    Hold,
}

impl Interp {
    /// GUI に並べる順（補間なしの段差が先頭）
    pub const ALL: [Interp; 6] = [Interp::Hold, Interp::Linear, Interp::EaseIn, Interp::EaseOut, Interp::EaseInOut, Interp::Bezier];

    pub fn is_default(&self) -> bool {
        *self == Interp::Linear
    }

    pub fn label(&self) -> &'static str {
        match self {
            Interp::Linear => tr!("リニア"),
            Interp::EaseIn => tr!("イーズイン"),
            Interp::EaseOut => tr!("イーズアウト"),
            Interp::EaseInOut => tr!("イーズイン・アウト"),
            Interp::Bezier => tr!("ベジェ"),
            Interp::Hold => tr!("なし (段差)"),
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Interp::Linear => tr!("一定の速さで次の値へ変わります"),
            Interp::EaseIn => tr!("ゆっくり動き始めます"),
            Interp::EaseOut => tr!("ゆっくり止まります"),
            Interp::EaseInOut => tr!("ゆっくり動き始め、ゆっくり止まります"),
            Interp::Bezier => tr!("値のグラフのハンドルで、曲線を自由に決めます"),
            Interp::Hold => tr!("補間しません。次のキーフレームまで値を変えず、そこで段差のように切り替えます"),
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Interp::Linear => "linear",
            Interp::EaseIn => "ease_in",
            Interp::EaseOut => "ease_out",
            Interp::EaseInOut => "ease_in_out",
            Interp::Bezier => "bezier",
            Interp::Hold => "hold",
        }
    }

    pub fn from_key(s: &str) -> Option<Interp> {
        Interp::ALL.into_iter().find(|i| i.key() == s)
    }

    /// イーズの制御点（区間を 0〜1 にしたときの x1, y1, x2, y2。y は値の変化の割合）
    fn ease_points(&self) -> [f64; 4] {
        match self {
            Interp::EaseIn => [0.42, 0.0, 1.0, 1.0],
            Interp::EaseOut => [0.0, 0.0, 0.58, 1.0],
            Interp::EaseInOut => [0.42, 0.0, 0.58, 1.0],
            _ => [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0],
        }
    }
}

/// 値が途中で変わるか（同じ値の間でも、ベジェのハンドルでふくらんでいれば変わる）
fn moves(keys: &[Keyframe]) -> bool {
    keys.windows(2).any(|w| {
        let (a, b) = (w[0].value, w[1].value);
        a != b || (w[0].interp == Interp::Bezier && w[0].handles.is_some_and(|h| h[1] != 0.0 || h[3] != 0.0))
    })
}

/// 1 つのキーフレーム
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Keyframe {
    /// クリップの素材の中の時刻（`Clip::source_in` と同じ基準）
    pub time: Rational,
    /// 値。色の値（`Param::is_rgba`）は `0xRRGGBBAA` の数（読むときは "#RRGGBB" / "#RRGGBBAA" の文字も受け付ける）
    #[serde(deserialize_with = "de_value")]
    pub value: f64,
    /// 次のキーフレームまでの区間の形
    #[serde(default, skip_serializing_if = "Interp::is_default")]
    pub interp: Interp,
    /// ベジェのハンドル（`interp` が bezier のとき）: [x1, dy1, x2, dy2]。x1 / x2 は区間の長さに対する割合（0〜1）、
    /// dy1 はこのキーフレームの値からの差、dy2 は次のキーフレームの値からの差。省略すると直線と同じ（1/3 と 2/3）。
    /// 色の値では dy は区間の割合（0〜1）の差
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handles: Option<[f64; 4]>,
}

impl Keyframe {
    pub fn new(time: Rational, value: f64) -> Self {
        Keyframe { time, value, interp: Interp::Linear, handles: None }
    }

    /// 区間（この値 v0 → 次の値 v1）のベジェの制御点（x 0〜1 の割合、y は値）
    pub fn control_points(&self, v1: f64) -> [f64; 4] {
        let v0 = self.value;
        match (self.interp, self.handles) {
            (Interp::Bezier, Some([x1, d1, x2, d2])) => [x1.clamp(0.0, 1.0), v0 + d1, x2.clamp(0.0, 1.0), v1 + d2],
            (i, _) => {
                let [x1, y1, x2, y2] = i.ease_points();
                [x1, v0 + (v1 - v0) * y1, x2, v0 + (v1 - v0) * y2]
            }
        }
    }

    /// 今の形（イーズなど）と同じ曲線になるベジェのハンドル（ベジェに切り替えたときの初めの形）
    pub fn handles_for(&self, v1: f64) -> [f64; 4] {
        let [x1, y1, x2, y2] = self.control_points(v1);
        [x1, y1 - self.value, x2, y2 - v1]
    }

    /// 値 `p` のときの `handles_for`（色の値は割合 0 → 1 の区間として）
    pub fn handles_for_param(&self, p: Param, v1: f64) -> [f64; 4] {
        if p.is_rgba() { Keyframe { value: 0.0, ..*self }.handles_for(1.0) } else { self.handles_for(v1) }
    }

    /// 区間の頭の速度と終わりの速度（値の、区間の 1 秒あたりの変化。`dur` は区間の長さ（秒））。停止は 0
    pub fn end_speeds(&self, v1: f64, dur: f64) -> (f64, f64) {
        if self.interp == Interp::Hold || dur <= 0.0 {
            return (0.0, 0.0);
        }
        let [x1, y1, x2, y2] = self.control_points(v1);
        // ハンドルがキーフレームに重なっている（x が 0 / 1）ときの向きは、もう一方の制御点へ
        let s0 = if x1 > 1e-9 {
            (y1 - self.value) / (x1 * dur)
        } else if x2 > 1e-9 {
            (y2 - self.value) / (x2 * dur)
        } else {
            (v1 - self.value) / dur
        };
        let s1 = if x2 < 1.0 - 1e-9 {
            (v1 - y2) / ((1.0 - x2) * dur)
        } else if x1 < 1.0 - 1e-9 {
            (v1 - y1) / ((1.0 - x1) * dur)
        } else {
            (v1 - self.value) / dur
        };
        (s0, s1)
    }
}

/// キーフレームの値を読む: 数か、色の "#RRGGBB" / "#RRGGBBAA"（`0xRRGGBBAA` の数にする）
fn de_value<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum V {
        N(f64),
        S(String),
    }
    match V::deserialize(d)? {
        V::N(v) => Ok(v),
        V::S(s) => parse_rgba(&s).map(pack_rgba).ok_or_else(|| serde::de::Error::custom(tf!("値 {s:?} が読めません (数か #RRGGBB / #RRGGBBAA)"))),
    }
}

/// 3 次ベジェ（端が 0 と 1）の t での値
fn bez(a: f64, b: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
}

fn bez_y(y0: f64, a: f64, b: f64, y3: f64, t: f64) -> f64 {
    let u = 1.0 - t;
    u * u * u * y0 + 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t * y3
}

/// x（0〜1）になるベジェの t（x1, x2 が 0〜1 なら x は t について増えていく）
fn solve_t(x1: f64, x2: f64, x: f64) -> f64 {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    let mut t = x;
    for _ in 0..8 {
        let f = bez(x1, x2, t) - x;
        if f.abs() < 1e-9 {
            return t;
        }
        let u = 1.0 - t;
        let d = 3.0 * u * u * x1 + 6.0 * u * t * (x2 - x1) + 3.0 * t * t * (1.0 - x2);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - f / d).clamp(0.0, 1.0);
    }
    t = t.clamp(0.0, 1.0);
    for _ in 0..60 {
        let f = bez(x1, x2, t) - x;
        if f.abs() < 1e-10 {
            break;
        }
        if f > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        t = (lo + hi) / 2.0;
    }
    t
}

/// 区間 `k0` の形で、区間の中の位置 `x`（0〜1）の割合（0 → 1 の曲線。色の値に使う。ハンドルの dy は割合の差）
pub fn progress(k0: &Keyframe, x: f64) -> f64 {
    match k0.interp {
        Interp::Hold => 0.0,
        Interp::Linear => x,
        _ => {
            let n = Keyframe { value: 0.0, ..*k0 };
            let [x1, y1, x2, y2] = n.control_points(1.0);
            bez_y(0.0, y1, y2, 1.0, solve_t(x1, x2, x))
        }
    }
}

/// 形の値の列の、素材の中の時刻 `t`（秒）での (前の形の番号, 次の形の番号, 割合 0〜1)。空なら None
pub fn shape_at(keys: &[Keyframe], t: f64) -> Option<(usize, usize, f64)> {
    let idx = |k: &Keyframe| k.value.max(0.0) as usize;
    let first = keys.first()?;
    if t <= first.time.as_f64() || keys.len() == 1 {
        return Some((idx(first), idx(first), 0.0));
    }
    let last = keys.last()?;
    if t >= last.time.as_f64() {
        return Some((idx(last), idx(last), 0.0));
    }
    let i = keys.partition_point(|k| k.time.as_f64() <= t).saturating_sub(1);
    let (k0, k1) = (&keys[i], &keys[i + 1]);
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    if t1 <= t0 {
        return Some((idx(k1), idx(k1), 0.0));
    }
    Some((idx(k0), idx(k1), progress(k0, (t - t0) / (t1 - t0)).clamp(0.0, 1.0)))
}

/// 値 `p` の列の、素材の中の時刻 `t`（秒）での値（色の値は割合で色を混ぜる。形の値は近い方の形の番号）
pub fn eval_param(p: Param, keys: &[Keyframe], t: f64) -> Option<f64> {
    if p.is_shape() {
        return shape_at(keys, t).map(|(a, b, s)| if s < 0.5 { a } else { b } as f64);
    }
    if !p.is_rgba() {
        return eval(keys, t);
    }
    let first = keys.first()?;
    if t <= first.time.as_f64() || keys.len() == 1 {
        return Some(first.value);
    }
    let last = keys.last()?;
    if t >= last.time.as_f64() {
        return Some(last.value);
    }
    let i = keys.partition_point(|k| k.time.as_f64() <= t).saturating_sub(1);
    let (k0, k1) = (&keys[i], &keys[i + 1]);
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    if t1 <= t0 {
        return Some(k1.value);
    }
    Some(mix_rgba(k0.value, k1.value, progress(k0, (t - t0) / (t1 - t0))))
}

/// 数の値の列の、素材の中の時刻 `t`（秒）での速度（値の、素材の 1 秒あたりの変化）。最初より前・最後より後・停止は 0
pub fn slope(keys: &[Keyframe], t: f64) -> f64 {
    if keys.len() < 2 || t < keys[0].time.as_f64() || t > keys[keys.len() - 1].time.as_f64() {
        return 0.0;
    }
    let i = keys.partition_point(|k| k.time.as_f64() <= t).saturating_sub(1).min(keys.len() - 2);
    let (k0, k1) = (&keys[i], &keys[i + 1]);
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    let dur = t1 - t0;
    if dur <= 0.0 {
        return 0.0;
    }
    match k0.interp {
        Interp::Hold => 0.0,
        Interp::Linear => (k1.value - k0.value) / dur,
        _ => {
            let [x1, y1, x2, y2] = k0.control_points(k1.value);
            let s = solve_t(x1, x2, ((t - t0) / dur).clamp(0.0, 1.0));
            let u = 1.0 - s;
            // 3 次ベジェの微分（x と値）
            let dx = 3.0 * u * u * x1 + 6.0 * u * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
            let dy = 3.0 * u * u * (y1 - k0.value) + 6.0 * u * s * (y2 - y1) + 3.0 * s * s * (k1.value - y2);
            if dx.abs() < 1e-9 {
                // 端でハンドルの x が 0（または 1）: 隣の点から求める
                let (a, b) = (((t - t0) / dur - 1e-4).clamp(0.0, 1.0), ((t - t0) / dur + 1e-4).clamp(0.0, 1.0));
                let ya = bez_y(k0.value, y1, y2, k1.value, solve_t(x1, x2, a));
                let yb = bez_y(k0.value, y1, y2, k1.value, solve_t(x1, x2, b));
                return if b > a { (yb - ya) / ((b - a) * dur) } else { 0.0 };
            }
            dy / dx / dur
        }
    }
}

/// キーフレームの列の、素材の中の時刻 `t`（秒）での値。列は時刻の順。空なら None
pub fn eval(keys: &[Keyframe], t: f64) -> Option<f64> {
    let first = keys.first()?;
    if t <= first.time.as_f64() || keys.len() == 1 {
        return Some(first.value);
    }
    let last = keys.last()?;
    if t >= last.time.as_f64() {
        return Some(last.value);
    }
    let i = keys.partition_point(|k| k.time.as_f64() <= t).saturating_sub(1);
    let (k0, k1) = (&keys[i], &keys[i + 1]);
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    if t1 <= t0 {
        return Some(k1.value);
    }
    let x = (t - t0) / (t1 - t0);
    Some(match k0.interp {
        Interp::Hold => k0.value,
        Interp::Linear => k0.value + (k1.value - k0.value) * x,
        _ => {
            let [x1, y1, x2, y2] = k0.control_points(k1.value);
            bez_y(k0.value, y1, y2, k1.value, solve_t(x1, x2, x))
        }
    })
}

/// クリップのキーフレーム（値ごと）
pub type Keyframes = BTreeMap<Param, Vec<Keyframe>>;

/// キーフレームの列を整える: 時刻の順に並べ、同じ時刻は後のものを残す
pub fn normalize(keys: &mut Vec<Keyframe>) {
    keys.sort_by(|a, b| a.time.cmp(&b.time));
    let mut out: Vec<Keyframe> = Vec::with_capacity(keys.len());
    for k in keys.drain(..) {
        if out.last().is_some_and(|l| l.time == k.time) {
            out.pop();
        }
        out.push(k);
    }
    *keys = out;
}

/// 列の `t`（素材の中の時刻）にキーフレームを置く（同じ時刻にあれば値だけ変える。形は前の区間に合わせる）
pub fn upsert(keys: &mut Vec<Keyframe>, t: Rational, value: f64) {
    if let Some(k) = keys.iter_mut().find(|k| k.time == t) {
        k.value = value;
        return;
    }
    let i = keys.partition_point(|k| k.time < t);
    let interp = if i > 0 { keys[i - 1].interp } else { keys.first().map(|k| k.interp).unwrap_or_default() };
    let mut k = Keyframe::new(t, value);
    k.interp = if interp == Interp::Bezier { Interp::Linear } else { interp };
    keys.insert(i, k);
}

/// 区間 `k0` → `k1` を時刻 `t`（`k0.time < t < k1.time`）で 2 つに分ける。
/// 戻り値は (形を直した `k0`, `t` に置くキーフレーム)。曲線は分ける前と同じ（イーズ・ベジェは 3 次ベジェを分けたベジェにする）
pub fn split_segment(k0: &Keyframe, k1: &Keyframe, t: Rational) -> (Keyframe, Keyframe) {
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    let x = if t1 > t0 { ((t.as_f64() - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 0.0 };
    match k0.interp {
        Interp::Hold => (*k0, Keyframe { time: t, value: k0.value, interp: Interp::Hold, handles: None }),
        Interp::Linear => (*k0, Keyframe::new(t, k0.value + (k1.value - k0.value) * x)),
        _ => {
            let [x1, y1, x2, y2] = k0.control_points(k1.value);
            let s = solve_t(x1, x2, x);
            let l = |a: (f64, f64), b: (f64, f64)| (a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s);
            let (p0, p1, p2, p3) = ((0.0, k0.value), (x1, y1), (x2, y2), (1.0, k1.value));
            let (p01, p12, p23) = (l(p0, p1), l(p1, p2), l(p2, p3));
            let (p012, p123) = (l(p01, p12), l(p12, p23));
            let m = l(p012, p123);
            let xs = m.0.clamp(1e-12, 1.0 - 1e-12);
            // ハンドルが交差した曲線では割合が 0〜1 を外れる。外れた値は使えず (`control_points` が切る)、キーフレームの編集も断られるので収める
            let u = |x: f64| x.clamp(0.0, 1.0);
            let mut left = *k0;
            left.interp = Interp::Bezier;
            left.handles = Some([u(p01.0 / xs), p01.1 - k0.value, u(p012.0 / xs), p012.1 - m.1]);
            let mid = Keyframe {
                time: t,
                value: m.1,
                interp: Interp::Bezier,
                handles: Some([u((p123.0 - xs) / (1.0 - xs)), p123.1 - m.1, u((p23.0 - xs) / (1.0 - xs)), p23.1 - k1.value]),
            };
            (left, mid)
        }
    }
}

/// 色の値の区間を分ける（`split_segment` と同じ。割合の曲線を分けて、それぞれの区間の 0 → 1 に直す）
pub fn split_segment_rgba(k0: &Keyframe, k1: &Keyframe, t: Rational) -> (Keyframe, Keyframe) {
    let (t0, t1) = (k0.time.as_f64(), k1.time.as_f64());
    let x = if t1 > t0 { ((t.as_f64() - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 0.0 };
    match k0.interp {
        Interp::Hold => (*k0, Keyframe { time: t, value: k0.value, interp: Interp::Hold, handles: None }),
        Interp::Linear => (*k0, Keyframe::new(t, mix_rgba(k0.value, k1.value, x))),
        _ => {
            let (n0, n1) = (Keyframe { value: 0.0, ..*k0 }, Keyframe { value: 1.0, ..*k1 });
            let (l, m) = split_segment(&n0, &n1, t);
            let s = m.value;
            let mut left = *k0;
            let mut mid = Keyframe { time: t, value: mix_rgba(k0.value, k1.value, s), interp: Interp::Bezier, handles: None };
            match (l.handles, m.handles) {
                (Some([a, d1, b, d2]), Some([c, e1, d, e2])) if s.abs() > 1e-6 && (1.0 - s).abs() > 1e-6 => {
                    left.interp = Interp::Bezier;
                    left.handles = Some([a, d1 / s, b, d2 / s]);
                    mid.handles = Some([c, e1 / (1.0 - s), d, e2 / (1.0 - s)]);
                }
                _ => {
                    // 割合がほとんど動かない側がある（形が崩れる）: 両側を直線に
                    left.interp = Interp::Linear;
                    left.handles = None;
                    mid.interp = Interp::Linear;
                }
            }
            (left, mid)
        }
    }
}

/// 値 `p` の区間を分ける（色の値は `split_segment_rgba`）
pub fn split_segment_param(p: Param, k0: &Keyframe, k1: &Keyframe, t: Rational) -> (Keyframe, Keyframe) {
    if p.is_rgba() { split_segment_rgba(k0, k1, t) } else { split_segment(k0, k1, t) }
}

/// ベジェの区間 `k0`〜`k1` のうち、時刻 `a`〜`b` を、同じ形のまま 1 つ以上の区間に切り出す（`b` のキーフレームは入れない）。
///
/// 曲線を 1 回で切ると、ハンドルを深く交差させた形では、残す側のハンドルの x が 0〜1 の外に出て、書けない
/// (切り詰めると動きの形が変わる)。その区間は途中にキーフレームを足して、どのハンドルも収まるまで分ける
fn cut_bezier(p: Param, k0: &Keyframe, k1: &Keyframe, a: Rational, b: Rational) -> Vec<Keyframe> {
    let (t0, len) = (k0.time.as_f64(), k1.time.as_f64() - k0.time.as_f64());
    // 色の値は、割合 0 → 1 の曲線を切って、あとで区間ごとの 0 → 1 に直す
    let (v0, v1) = if p.is_rgba() { (0.0, 1.0) } else { (k0.value, k1.value) };
    let [x1, y1, x2, y2] = Keyframe { value: v0, ..*k0 }.control_points(v1);
    let pts = [(0.0, v0), (x1, y1), (x2, y2), (1.0, v1)];
    let lerp = |a: (f64, f64), b: (f64, f64), s: f64| (a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s);
    // 曲線の s0〜s1 の部分の制御点（極形式）
    let sub = |s0: f64, s1: f64| {
        let at = |u: f64, v: f64, w: f64| {
            let q = [lerp(pts[0], pts[1], u), lerp(pts[1], pts[2], u), lerp(pts[2], pts[3], u)];
            let r = [lerp(q[0], q[1], v), lerp(q[1], q[2], v)];
            lerp(r[0], r[1], w)
        };
        [at(s0, s0, s0), at(s0, s0, s1), at(s0, s1, s1), at(s1, s1, s1)]
    };
    let param = |t: Rational| solve_t(x1, x2, ((t.as_f64() - t0) / len).clamp(0.0, 1.0));
    let mut todo = vec![(a, param(a), b, param(b), 0)];
    let mut out = Vec::new();
    while let Some((ta, sa, tb, sb, depth)) = todo.pop() {
        let q = sub(sa, sb);
        let w = q[3].0 - q[0].0;
        let rel = |x: f64| if w > 1e-12 { (x - q[0].0) / w } else { 0.0 };
        let (r1, r2) = (rel(q[1].0), rel(q[2].0));
        let fits = |r: f64| (-1e-6..=1.0 + 1e-6).contains(&r);
        if !(fits(r1) && fits(r2)) && depth < 12 {
            let sm = (sa + sb) / 2.0;
            let tm = Rational::from_seconds_f64(t0 + len * bez(x1, x2, sm), 1_000_000);
            if tm > ta && tm < tb {
                let sm = param(tm);
                todo.push((tm, sm, tb, sb, depth + 1));
                todo.push((ta, sa, tm, sm, depth + 1));
                continue;
            }
        }
        let u = |x: f64| x.clamp(0.0, 1.0);
        let (ya, yb) = (q[0].1, q[3].1);
        let mut k = Keyframe { time: ta, value: ya, interp: Interp::Bezier, handles: Some([u(r1), q[1].1 - ya, u(r2), q[2].1 - yb]) };
        if p.is_rgba() {
            k.value = mix_rgba(k0.value, k1.value, ya);
            let d = yb - ya;
            // 割合がほとんど動かない所は直線に（区間ごとの 0 → 1 に直せない）
            (k.interp, k.handles) = if d.abs() > 1e-6 { (Interp::Bezier, k.handles.map(|h| [h[0], h[1] / d, h[2], h[3] / d])) } else { (Interp::Linear, None) };
        }
        out.push(k);
    }
    out
}

/// 分けると、書けないハンドル（x が 0〜1 の外）になるか（`split_segment` が切り詰めて、形が変わる）
fn split_bends(k0: &Keyframe, k1: &Keyframe, t: Rational) -> bool {
    if matches!(k0.interp, Interp::Hold | Interp::Linear) || k1.time <= k0.time {
        return false;
    }
    let [x1, _, x2, _] = k0.control_points(k1.value);
    if x1 <= x2 {
        return false;
    }
    let x = ((t.as_f64() - k0.time.as_f64()) / (k1.time.as_f64() - k0.time.as_f64())).clamp(0.0, 1.0);
    let s = solve_t(x1, x2, x);
    let (p01, p12, p23) = (x1 * s, x1 + (x2 - x1) * s, x2 + (1.0 - x2) * s);
    let (p012, p123) = (p01 + (p12 - p01) * s, p12 + (p23 - p12) * s);
    let over = 1e-6;
    p01 > x + over || p012 > x + over || p123 < x - over || p23 < x - over || p012 < -over || p123 > 1.0 + over
}

/// 列を素材の中の時刻 `a`〜`b` に収める: 範囲の外にキーフレームがある側は、端にその位置の値のキーフレームを作り
/// （区間の形も保つ）、外のキーフレームを消す。範囲の中の値は変わらない。端にちょうどキーフレームがあればそれを残す
pub fn trim(keys: &mut Vec<Keyframe>, a: Rational, b: Rational) {
    trim_param(Param::X, keys, a, b)
}

/// 値 `p` の列の `trim`（色の値は色の区間の分け方で）。形の値は途中の形を作れないので、範囲の外の一番近いキーフレームを 1 つずつ残す
/// （範囲の中の見た目は変わらない。外のキーフレームは行に薄く出る）
pub fn trim_param(p: Param, keys: &mut Vec<Keyframe>, a: Rational, b: Rational) {
    if keys.is_empty() || b < a {
        return;
    }
    if p.is_shape() {
        let lo = keys.partition_point(|k| k.time <= a).saturating_sub(1);
        let hi = keys.partition_point(|k| k.time < b).min(keys.len() - 1);
        keys.truncate(hi + 1);
        keys.drain(..lo);
        return;
    }
    // 後ろの端
    if keys.last().is_some_and(|k| k.time > b) {
        let i = keys.partition_point(|k| k.time < b);
        if keys[i].time != b {
            if i == 0 {
                let mut k = keys[0];
                k.time = b;
                k.handles = None;
                keys.insert(0, k);
            } else {
                let (l, m) = split_segment_param(p, &keys[i - 1], &keys[i], b);
                let mut left = vec![l];
                if split_bends(&keys[i - 1], &keys[i], b) {
                    left = cut_bezier(p, &keys[i - 1], &keys[i], keys[i - 1].time, b);
                    left[0].value = keys[i - 1].value;
                }
                left.push(m);
                keys.truncate(i - 1);
                keys.extend(left);
            }
        }
        let n = keys.partition_point(|k| k.time <= b);
        keys.truncate(n);
    }
    // 頭の端
    if keys.first().is_some_and(|k| k.time < a) {
        let j = keys.partition_point(|k| k.time < a);
        if j == keys.len() {
            let mut k = keys[j - 1];
            k.time = a;
            k.handles = None;
            keys.push(k);
        } else if keys[j].time != a {
            let right = if split_bends(&keys[j - 1], &keys[j], a) { cut_bezier(p, &keys[j - 1], &keys[j], a, keys[j].time) } else { vec![split_segment_param(p, &keys[j - 1], &keys[j], a).1] };
            keys.splice(j..j, right);
        }
        let j = keys.partition_point(|k| k.time < a);
        keys.drain(..j);
    }
}

/// 外部プラグインのエフェクトの列のどれかの値にキーフレームがあるか
pub fn plugins_have_keyframes(list: &[crate::plugin::PluginEffect]) -> bool {
    list.iter().any(|e| e.keyframes.values().any(|k| !k.is_empty()))
}

impl Clip {
    /// キーフレームをクリップの範囲（素材の中の `source_in`〜`source_end()`）に収める（`trim`。見た目は変わらない）
    /// キーフレーム (外部プラグインの値も) の時刻を `d` だけずらす
    pub fn shift_keyframes(&mut self, d: Rational) {
        if d == Rational::ZERO {
            return;
        }
        let plugins = self.video_plugins.iter_mut().chain(self.audio_plugins.iter_mut()).flat_map(|e| e.keyframes.values_mut());
        for k in self.keyframes.values_mut().chain(plugins).flatten() {
            k.time = k.time + d;
        }
    }

    pub fn trim_keyframes(&mut self) {
        let (a, b) = (self.source_in, self.source_end());
        for (p, keys) in self.keyframes.iter_mut() {
            trim_param(*p, keys, a, b);
        }
        for e in self.video_plugins.iter_mut().chain(self.audio_plugins.iter_mut()) {
            e.trim_keyframes(a, b);
        }
        // 使わなくなった形を消す
        for p in Param::SHAPES {
            if self.is_animated(p) {
                let _ = self.normalize_shape_keys(p, &[]);
            }
        }
    }

    /// 形の値 `p` のキーフレームと形の並び（`curve_keys` / `lut_keys`）を整える: `NEW_SHAPE` の値はその時刻の形（`before` の列で求める。
    /// 空なら固定の形）を写した形に、2 つのキーフレームが同じ形を指していれば写しを作り、キーフレームの順に番号を振り直して
    /// 使わない形を消す（キーフレーム 1 つに形 1 つ）。キーフレームがなければ形の並びを空にする。番号が並びの外ならエラー
    pub fn normalize_shape_keys(&mut self, p: Param, before: &[Keyframe]) -> Result<(), String> {
        fn renumber<T: Clone>(keys: &mut [Keyframe], slots: &[T], fresh: &dyn Fn(f64) -> T) -> Result<Vec<T>, String> {
            let mut out = Vec::with_capacity(keys.len());
            for k in keys.iter_mut() {
                let v = if k.value < 0.0 { fresh(k.time.as_f64()) } else { slots.get(k.value as usize).cloned().ok_or_else(|| tf!("形の番号 {} がありません", k.value))? };
                k.value = out.len() as f64;
                out.push(v);
            }
            Ok(out)
        }
        let mut keys = self.keyframes.get(&p).cloned().unwrap_or_default();
        let cc = self.color.clone().unwrap_or_default();
        let pick = |slots_len: usize, t: f64| -> Option<usize> { shape_at(before, t).map(|(a, b, s)| if s < 0.5 { a } else { b }).filter(|i| *i < slots_len) };
        match p {
            Param::Curves => {
                let fresh = |t: f64| pick(cc.curve_keys.len(), t).map_or_else(|| cc.curves.clone(), |i| cc.curve_keys[i].clone());
                let slots = renumber(&mut keys, &cc.curve_keys, &fresh)?;
                self.color.get_or_insert_with(Default::default).curve_keys = slots;
            }
            Param::LutFile => {
                let fresh = |t: f64| pick(cc.lut_keys.len(), t).map_or_else(|| cc.lut.as_ref().map(|l| l.path.clone()).unwrap_or_default(), |i| cc.lut_keys[i].clone());
                let slots = renumber(&mut keys, &cc.lut_keys, &fresh)?;
                let c = self.color.get_or_insert_with(Default::default);
                // 強さ（`Param::LutStrength`）は固定の LUT に持つので、なければどれかのファイルで作る
                if c.lut.is_none() {
                    c.lut = slots.iter().find(|f| !f.is_empty()).map(|f| crate::color::LutRef { path: f.clone(), strength: 100.0 });
                }
                c.lut_keys = slots;
            }
            _ => return Ok(()),
        }
        if keys.is_empty() {
            self.keyframes.remove(&p);
        } else {
            self.keyframes.insert(p, keys);
        }
        Ok(())
    }

    /// 形の値 `p` のキーフレームを外す: 頭のキーフレームの形を固定の形として残す（急に変わらないように）
    pub fn remove_shape_keys(&mut self, p: Param) {
        let first = self.keyframes.remove(&p).and_then(|k| k.first().map(|k| k.value.max(0.0) as usize));
        let Some(cc) = self.color.as_mut() else { return };
        match p {
            Param::Curves => {
                if let Some(c) = first.and_then(|i| cc.curve_keys.get(i)) {
                    cc.curves = c.clone();
                }
                cc.curve_keys.clear();
            }
            Param::LutFile => {
                if let Some(path) = first.and_then(|i| cc.lut_keys.get(i)).cloned() {
                    if path.is_empty() {
                        cc.lut = None;
                    } else {
                        let strength = cc.lut.as_ref().map_or(100.0, |l| l.strength);
                        cc.lut = Some(crate::color::LutRef { path, strength });
                    }
                }
                cc.lut_keys.clear();
            }
            _ => {}
        }
    }

    /// キーフレーム (編集拡張) を使っているか: クリップの値か、外部プラグインのエフェクト (映像・音声) の値のどれか
    pub fn has_keyframes(&self) -> bool {
        !self.keyframes.is_empty() || plugins_have_keyframes(&self.video_plugins) || plugins_have_keyframes(&self.audio_plugins)
    }

    /// 値 `p` にキーフレームがあるか
    pub fn is_animated(&self, p: Param) -> bool {
        self.keyframes.get(&p).is_some_and(|k| !k.is_empty())
    }

    /// タイムラインの時刻 `t` の、クリップの素材の中の時刻（キーフレームの基準。速度 `speed` を掛ける）
    pub fn local_time(&self, t: Rational) -> Rational {
        if self.freeze {
            return self.source_in;
        }
        self.source_in + (t - self.start) * self.speed
    }

    /// 素材の中の時刻 `local`（秒）での値 `p`（キーフレームがなければ固定の値）
    pub fn value_at(&self, p: Param, local: f64) -> f64 {
        self.keyframes.get(&p).and_then(|k| eval_param(p, k, local)).map(|v| p.limit(v)).unwrap_or_else(|| p.static_value(self))
    }

    /// 素材の中の時刻 `local`（秒）の、値 `p` の速度（タイムラインの 1 秒あたりの変化。速度の倍率を掛ける。色の値・止めたクリップは 0）
    pub fn speed_at(&self, p: Param, local: f64) -> f64 {
        if p.is_rgba() || self.freeze {
            return 0.0;
        }
        self.keyframes.get(&p).map(|k| slope(k, local) * self.speed.as_f64()).unwrap_or(0.0)
    }

    /// 素材の中の時刻 `local`（秒）の文字のスタイル（文字のクリップでなければ None。キーフレームのある値はその時刻の値）
    pub fn text_style_at(&self, local: f64) -> Option<TextStyle> {
        let ClipSource::Text { style, .. } = &self.source else { return None };
        let mut st = style.clone();
        for p in Param::text_params(style) {
            if self.is_animated(p) {
                p.set_text_value(&mut st, self.value_at(p, local));
            }
        }
        Some(st)
    }

    /// 素材の中の時刻 `local`（秒）の、描くときの文字のスタイル。`text_style_at` に加えて、大きさにキーフレームがあれば下線の太さ・距離も
    /// 同じ割合で変え（下線にはキーフレームを打てないので、字だけが大きくなって離れないように）、流れるグラデーションの進みを入れる
    pub fn text_look_at(&self, local: f64) -> Option<TextStyle> {
        let ClipSource::Text { style, .. } = &self.source else { return None };
        let mut st = self.text_style_at(local)?;
        st.scale_underline(st.size / style.size.max(0.1));
        for g in st.parts.iter_mut().filter_map(|p| p.gradient.as_mut()).filter(|g| g.flows()) {
            // 1 回分で同じ模様に戻るので、端数だけ
            let v = (g.speed * local).rem_euclid(1.0);
            g.shift = if v.is_finite() { v } else { 0.0 };
        }
        Some(st)
    }

    /// 素材の中の時刻 `local`（秒）のクロマキー（付いていなければ None）
    pub fn chroma_key_at(&self, local: f64) -> Option<ChromaKey> {
        let mut k = self.chroma_key.clone()?;
        for p in Param::KEY {
            if self.is_animated(p) {
                p.set_key_value(&mut k, self.value_at(p, local));
            }
        }
        Some(k)
    }

    /// 素材の中の時刻 `local`（秒）の手ブレ補正（付いていなければ None。強さにキーフレームがあればその時刻の強さ）
    pub fn stabilize_at(&self, local: f64) -> Option<crate::Stabilize> {
        let mut st = self.stabilize?;
        if self.is_animated(Param::StabStrength) {
            st.strength = self.value_at(Param::StabStrength, local);
        }
        Some(st)
    }

    /// 素材の中の時刻 `local`（秒）の VR での向き（付いていなければ None。キーフレームのある値はその時刻の値）
    pub fn vr_at(&self, local: f64) -> Option<crate::vr::VrView> {
        let mut v = self.vr?;
        for p in Param::VR {
            if self.is_animated(p) {
                p.set_vr_value(&mut v, self.value_at(p, local));
            }
        }
        Some(v)
    }

    /// 素材の中の時刻 `local`（秒）の変形（キーフレームのある値はその時刻の値）。キーフレームがなければ `transform` のまま
    pub fn transform_at(&self, local: f64) -> Option<Transform> {
        if !Param::TRANSFORM.iter().any(|p| self.is_animated(*p)) {
            return self.transform.clone();
        }
        Some(Transform {
            x: self.value_at(Param::X, local),
            y: self.value_at(Param::Y, local),
            scale: self.value_at(Param::Scale, local),
            rotation_deg: self.value_at(Param::Rotation, local),
            opacity: self.value_at(Param::Opacity, local),
            aspect_x: self.value_at(Param::AspectX, local),
            aspect_y: self.value_at(Param::AspectY, local),
        })
    }

    /// 素材の中の時刻 `local`（秒）の色補正。形の値（トーンカーブ・LUT のファイル）にキーフレームがあれば、前のキーフレームの形を
    /// `curves` / `lut` に入れ、次の形と割合を `anim` に入れる（合成が 2 つを混ぜる。`grade::compile`）
    pub fn color_at(&self, local: f64) -> Option<ColorCorrection> {
        let mut c = self.color.clone();
        for p in Param::COLOR {
            if self.is_animated(p) {
                let v = self.value_at(p, local);
                p.set_color_value(c.get_or_insert_with(Default::default), v);
            }
        }
        if let Some(cc) = c.as_mut() {
            let mut anim = crate::color::ShapeAnim::default();
            if let Some((a, b, s)) = self.keyframes.get(&Param::Curves).and_then(|k| shape_at(k, local)) {
                if let Some(ca) = cc.curve_keys.get(a) {
                    cc.curves = ca.clone();
                }
                if s > 0.0 && a != b {
                    anim.curves = cc.curve_keys.get(b).map(|cb| (cb.clone(), s));
                }
            }
            if let Some((a, b, s)) = self.keyframes.get(&Param::LutFile).and_then(|k| shape_at(k, local)) {
                let file = |i: usize| cc.lut_keys.get(i).filter(|p| !p.is_empty()).cloned();
                let strength = self.value_at(Param::LutStrength, local);
                let (fa, fb) = (file(a), if s > 0.0 { file(b) } else { file(a) });
                // 見せる・数の値の LUT は前のキーフレームのファイル（なければ次の。強さはそのまま）
                cc.lut = fa.clone().or_else(|| fb.clone()).map(|path| crate::color::LutRef { path, strength });
                anim.lut = Some(crate::color::LutAnim { a: fa, b: fb, s: if s > 0.0 { s } else { 0.0 }, strength });
            }
            if anim != crate::color::ShapeAnim::default() {
                cc.anim = Some(Box::new(anim));
            }
        }
        c
    }

    /// 素材の中の時刻 `local`（秒）の映像のエフェクト（止めたものは除く。キーフレームのある値はその時刻の値）
    pub fn effects_at(&self, local: f64) -> Vec<crate::effects::VideoEffect> {
        let mut out = self.effects_shown(local);
        out.retain(|e| !e.off);
        out
    }

    /// `effects_at` に、オフのエフェクトも入れたもの（値の欄の表示用）
    pub fn effects_shown(&self, local: f64) -> Vec<crate::effects::VideoEffect> {
        let mut out = self.effects.clone();
        for (p, keys) in self.keyframes.range(Param::Fx(0, 0)..) {
            let Some((id, s)) = p.fx() else { continue };
            if let (Some(e), Some(v)) = (out.iter_mut().find(|e| e.id == id as u32), eval_param(*p, keys, local)) {
                e.set(s.name, p.limit(v));
            }
        }
        self.auto_timing(&mut out, local);
        out
    }

    /// 進め方が「クリップの長さに合わせる」の文字のエフェクトの進みを、クリップの中の経過時間（タイムラインの秒）から決める
    /// （キーフレームより優先）。色送り: 始まりの余白のあと終わりの余白の前までで 0 → 100%。文字のアニメーション: 頭から登場の長さで
    /// 100% まで進み、終わりの退場の長さで 0% へ戻る（退場の長さが 0 なら戻らない）。文字の出し方・消し方: 頭から登場の長さで進みが、
    /// 終わりの退場の長さで退場の進みが、0 → 100% になる
    fn auto_timing(&self, out: &mut [crate::effects::VideoEffect], local: f64) {
        use crate::effects::EffectKind;
        if !out.iter().any(|e| e.get("timing") >= 0.5) {
            return;
        }
        let dur = self.duration.as_f64().max(0.0);
        let speed = self.speed.as_f64();
        let elapsed = if self.freeze || !(speed > 0.0) { 0.0 } else { ((local - self.source_in.as_f64()) / speed).clamp(0.0, dur) };
        for e in out.iter_mut().filter(|e| e.get("timing") >= 0.5) {
            match e.kind {
                EffectKind::TextKaraoke => {
                    let (a, b) = (e.get("lead_in").max(0.0), e.get("lead_out").max(0.0));
                    let span = dur - a - b;
                    let t = if span > 1e-9 { (elapsed - a) / span } else if elapsed >= a { 1.0 } else { 0.0 };
                    e.set("progress", t.clamp(0.0, 1.0) * 100.0);
                }
                EffectKind::TextAnimate => {
                    let (i, o) = (e.get("in_secs").max(0.0), e.get("out_secs").max(0.0));
                    let a = if i > 1e-9 { elapsed / i } else { 1.0 };
                    let b = if o > 1e-9 { (dur - elapsed) / o } else { 1.0 };
                    e.set("progress", a.min(b).clamp(0.0, 1.0) * 100.0);
                }
                // 登場の進みと退場の進みは別々（登場と退場で違う動きをする）。短いクリップでは、重ならないように両方を同じ割合で縮める
                EffectKind::TextShow => {
                    let (i, o) = (e.get("in_secs").max(0.0), e.get("out_secs").max(0.0));
                    let k = if i + o > dur && i + o > 1e-9 { dur / (i + o) } else { 1.0 };
                    let (i, o) = (i * k, o * k);
                    let a = if i > 1e-9 { elapsed / i } else { 1.0 };
                    let b = if o > 1e-9 { (elapsed - (dur - o)) / o } else { 0.0 };
                    e.set("progress", a.clamp(0.0, 1.0) * 100.0);
                    e.set("leave", b.clamp(0.0, 1.0) * 100.0);
                }
                _ => {}
            }
        }
    }

    /// エフェクトの値か
    pub fn is_fx_param(p: Param) -> bool {
        matches!(p, Param::Fx(..))
    }

    /// 素材の中の時刻 `local`（秒）の音量（dB）
    pub fn gain_at(&self, local: f64) -> f64 {
        self.value_at(Param::Volume, local)
    }

    /// 素材の中の時刻 `local`（秒）のパン（なければ None = 今まで通り `channel_map` で割り当てる）。
    /// 左右・前後にキーフレームがあればその時刻の値
    pub fn pan_at(&self, local: f64) -> Option<crate::Pan> {
        let mut pan = self.pan?;
        if self.is_animated(Param::PanX) {
            pan.x = self.value_at(Param::PanX, local);
        }
        if self.is_animated(Param::PanY) {
            pan.y = self.value_at(Param::PanY, local);
        }
        Some(pan)
    }

    /// パンにキーフレームがあり、値が変わり続けるか（ミキサーが細かく区切って掛ける）
    pub fn pan_ramps(&self) -> bool {
        Param::PAN.iter().any(|p| self.keyframes.get(p).is_some_and(|k| moves(k)))
    }

    /// 音量にキーフレームがあり、値が変わり続けるか（ミキサーが細かく区切って掛ける）
    pub fn gain_ramps(&self) -> bool {
        self.keyframes.get(&Param::Volume).is_some_and(|k| moves(k))
    }

    /// 固定の値を書き換える（キーフレームのない値）
    pub fn set_static(&mut self, p: Param, v: f64) {
        if p.is_transform() {
            let mut tf = self.transform.clone().unwrap_or(IDENTITY);
            match p {
                Param::X => tf.x = v,
                Param::Y => tf.y = v,
                Param::Scale => tf.scale = v,
                Param::Rotation => tf.rotation_deg = v,
                Param::AspectX => tf.aspect_x = v,
                Param::AspectY => tf.aspect_y = v,
                _ => tf.opacity = v,
            }
            self.transform = Some(tf);
        } else if p.is_color() {
            p.set_color_value(self.color.get_or_insert_with(Default::default), v);
        } else if p.is_text() {
            if let ClipSource::Text { style, .. } = &mut self.source {
                p.set_text_value(style, v);
            }
        } else if p.is_key() {
            if let Some(k) = self.chroma_key.as_mut() {
                p.set_key_value(k, v);
            }
        } else if p == Param::StabStrength {
            if let Some(st) = self.stabilize.as_mut() {
                st.strength = v;
            }
        } else if p.is_vr() {
            if let Some(r) = self.vr.as_mut() {
                p.set_vr_value(r, v);
            }
        } else if p.is_pan() {
            let pan = self.pan.get_or_insert_with(Default::default);
            if p == Param::PanX {
                pan.x = v;
            } else {
                pan.y = v;
            }
        } else if let Some((id, s)) = p.fx() {
            if let Some(e) = self.effects.iter_mut().find(|e| e.id == id as u32) {
                e.set(s.name, v);
            }
        } else {
            self.gain_db = v;
        }
    }
}

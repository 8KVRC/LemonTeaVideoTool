//! HTML への書き出しの設定（docs/VECTOR_ANIMATION.md の 7）。プロジェクトに 1 つ持ち、直して書き出し直すときに同じ設定を使う。
//! 書き出しそのものは render の `html`。

use crate::animation::Rgba;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// 長い辺の画素の上限。0 は元の大きさのまま
pub type Cap = u32;

/// 画像の形式の選び方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    /// 元の形式で決める: ブラウザーがそのまま見られる形式（JPEG など）は、縮める必要がなければそのまま。ほかは非可逆の AVIF
    #[default]
    Auto,
    /// 非可逆の AVIF
    Avif,
    /// ロスレスの WebP（ロゴや文字の入った絵など、にじませたくないもの）
    WebpLossless,
    /// JPEG XL。まだ見られないブラウザーがある
    Jxl,
    JxlLossless,
}

impl ImageFormat {
    pub const ALL: [ImageFormat; 5] = [ImageFormat::Auto, ImageFormat::Avif, ImageFormat::WebpLossless, ImageFormat::Jxl, ImageFormat::JxlLossless];

    pub fn label(self) -> &'static str {
        match self {
            ImageFormat::Auto => tr!("自動"),
            ImageFormat::Avif => "AVIF",
            ImageFormat::WebpLossless => tr!("WebP (ロスレス)"),
            ImageFormat::Jxl => "JPEG XL",
            ImageFormat::JxlLossless => tr!("JPEG XL (ロスレス)"),
        }
    }

    /// ブラウザーの対応がそろっていないもの（2026 年 12 月）
    pub fn is_rare(self) -> bool {
        matches!(self, ImageFormat::Jxl | ImageFormat::JxlLossless)
    }
}

/// 画像 1 枚の決め方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct HtmlImage {
    #[serde(default, skip_serializing_if = "is_auto")]
    pub format: ImageFormat,
    /// None は、全体の上限（`HtmlSettings::image_cap`）と同じ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<Cap>,
}

fn is_auto(f: &ImageFormat) -> bool {
    *f == ImageFormat::Auto
}

/// 動画の形式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HtmlVideo {
    #[default]
    Av1,
    /// AV1 を GPU で作れない古い PC 向け
    Vp9,
}

/// 音声 1 つの形式
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HtmlSound {
    #[default]
    Opus,
    /// 24 ビット整数までは FLAC、32 ビット以上は WavPack
    Lossless,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HtmlSettings {
    /// 動きの細かさ: false は画面の更新（垂直同期）に合わせ、true は設定の FPS に制限する
    #[serde(skip_serializing_if = "is_false")]
    pub limit_fps: bool,
    /// 終わりまで来たら、くり返すか（None は、アニメーションならくり返し、タイムラインなら止まる）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>,
    /// アニメーションの紙の色と、紙の外の色（null は透明）
    pub paper: Option<Rgba>,
    pub around: Option<Rgba>,
    /// タイムラインの、何も置いていない所の色（null は透明）
    #[serde(skip_serializing_if = "is_black")]
    pub empty: Option<Rgba>,
    /// 画像の上限（None は、タイムライン・アニメーションの解像度まで）と、素材の ID ごとの決め方
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_cap: Option<Cap>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub images: BTreeMap<String, HtmlImage>,
    /// 動画の形式・上限と、素材の ID ごとの上限
    pub video: HtmlVideo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_cap: Option<Cap>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub videos: BTreeMap<String, Cap>,
    /// Opus のビットレート（kbps）
    pub opus_kbps: u32,
    /// 音声の全体の決め方（`Lossless` は、ロスレスの素材だけロスレスのまま）と、素材の ID ごとの決め方
    pub sound: HtmlSound,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sounds: BTreeMap<String, HtmlSound>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn is_false(v: &bool) -> bool {
    !v
}

const BLACK: Option<Rgba> = Some(Rgba([0, 0, 0, 255]));

fn is_black(c: &Option<Rgba>) -> bool {
    *c == BLACK
}

/// VP8 の印（`HtmlSettings::is_vp8`）
const VP8: &str = "vp8";

impl HtmlSettings {
    /// まだ決めていないプロジェクトの、はじめの設定。CPU だけで作る版は、VP9 の 8 倍ほど速く作れる VP8
    pub fn fresh() -> Self {
        let mut s = HtmlSettings::default();
        if crate::edition::LEGACY {
            s.set_vp8();
        }
        s
    }

    /// 動画を VP8 で作るか（この版だけの選択肢）。本体の知らない項目で印を付けて、`video` は、本体のはじめの値の AV1 と書く。
    /// 本体は `video` だけを見て、この版は印を先に見る: 本体で VP9 などに変えて保存しても、この版では VP8 のまま（この版で選び直すと、印が消える）。
    /// `video` に知らない値を書くと、本体では HTML の設定が丸ごと、はじめの値に戻ってしまう（知らない項目なら、ほかの設定と一緒に残る）
    pub fn is_vp8(&self) -> bool {
        self.extra.get(VP8) == Some(&Value::Bool(true))
    }

    pub fn set_vp8(&mut self) {
        self.video = HtmlVideo::Av1;
        self.extra.insert(VP8.into(), true.into());
    }

    /// VP8 のほかの形式にする
    pub fn set_video(&mut self, v: HtmlVideo) {
        self.video = v;
        self.extra.remove(VP8);
    }

    /// 選べる上限（画面に出す名前は、解像度の呼び名）
    pub const CAPS: [Cap; 6] = [1280, 1920, 2560, 3840, 7680, 0];
    pub const OPUS: [u32; 2] = [128, 192];

    /// 何も置いていない所が黒か（黒い背景に重ねた動画で済む）
    pub fn black(&self) -> bool {
        is_black(&self.empty)
    }

    /// 値の範囲を確かめる
    pub fn check(&self) -> Result<(), String> {
        let caps = [self.image_cap, self.video_cap].into_iter().flatten().chain(self.images.values().filter_map(|i| i.cap)).chain(self.videos.values().copied());
        if let Some(c) = caps.filter(|c| *c != 0 && !(16..=32768).contains(c)).next() {
            return Err(tf!("長い辺の上限 {c} は使えません (16〜32768。0 は元の大きさのまま)"));
        }
        if !(32..=512).contains(&self.opus_kbps) {
            return Err(tf!("Opus のビットレート {} は使えません (32〜512 kbps)", self.opus_kbps));
        }
        Ok(())
    }
}

impl Default for HtmlSettings {
    fn default() -> Self {
        HtmlSettings {
            limit_fps: false,
            repeat: None,
            paper: Some(Rgba([255; 4])),
            around: Some(Rgba([0x11, 0x11, 0x11, 255])),
            empty: BLACK,
            image_cap: None,
            images: BTreeMap::new(),
            video: HtmlVideo::Av1,
            video_cap: None,
            videos: BTreeMap::new(),
            opus_kbps: 128,
            sound: HtmlSound::Opus,
            sounds: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// VP8 は、本体も読める形で書く。本体で形式を変えて保存しても、VP8 に戻る
    #[test]
    fn vp8_is_saved_as_something_the_main_edition_can_read() {
        let mut s = HtmlSettings { repeat: Some(true), ..Default::default() };
        s.set_vp8();
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!((&v["video"], &v["vp8"], &v["repeat"]), (&json!("av1"), &json!(true), &json!(true)));
        let back: HtmlSettings = serde_json::from_value(v.clone()).unwrap();
        assert!(back == s && back.is_vp8());
        let changed: HtmlSettings = serde_json::from_value({ let mut v = v; v["video"] = json!("vp9"); v }).unwrap();
        assert!(changed.is_vp8() && changed.video == HtmlVideo::Vp9);
        s.set_video(HtmlVideo::Av1);
        assert!(!s.is_vp8() && serde_json::to_value(&s).unwrap().get("vp8").is_none());
    }

    #[test]
    fn settings_have_the_agreed_defaults() {
        let s: HtmlSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(s, HtmlSettings::default());
        assert_eq!((s.image_cap, s.video_cap, s.opus_kbps, s.video, s.sound, s.limit_fps), (None, None, 128, HtmlVideo::Av1, HtmlSound::Opus, false));
        assert!(s.black() && !HtmlSettings { empty: None, ..s.clone() }.black());
        let v = json!({ "limit_fps": true, "repeat": false, "paper": null, "around": "#223344", "empty": null, "image_cap": 0, "images": { "m1": { "format": "webp_lossless", "cap": 0 }, "m2": { "cap": 7680 } }, "video": "vp9", "video_cap": 3840, "videos": { "m3": 0 }, "opus_kbps": 192, "sound": "lossless", "sounds": { "m4": "opus" }, "later": 1 });
        let s: HtmlSettings = serde_json::from_value(v.clone()).unwrap();
        assert_eq!((s.paper, s.images["m1"].format, s.images["m2"].cap, s.sounds["m4"]), (None, ImageFormat::WebpLossless, Some(7680), HtmlSound::Opus));
        assert_eq!(serde_json::to_value(&s).unwrap(), v);
        s.check().unwrap();
        assert!(HtmlSettings { image_cap: Some(5), ..Default::default() }.check().is_err() && HtmlSettings { opus_kbps: 9, ..Default::default() }.check().is_err());
    }
}

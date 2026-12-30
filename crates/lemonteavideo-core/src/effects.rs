//! 映像のエフェクト（クリップの `effects`）と合成モード（クリップの `blend`）。
//!
//! - エフェクトはクリップを描いた絵（画面の座標。変形のあと）に上から順に掛ける。大きさの値（半径・位置など）はタイムラインの画素
//! - 数の値はすべてキーフレームを打てる（`keyframe::Param::Fx`。編集拡張）。値の名前（`KEYS`）は種類をまたいで同じ意味・同じ範囲
//! - 描くときは `compile` で「エフェクトのプログラム」（描画の段の並び。段ごとに命令の番号と 40 個の数）にする。
//!   CPU（render の `fx`）と GPU（`gpu.wgsl` の `fs_fx`）は同じプログラムを同じ式で読む（色補正のプログラムと同じ考え方）
//! - 文字のアニメーション・文字のパスは文字のクリップにだけ付けられ、文字の並べ方を変える（プログラムには入らない。render の `textfx`）
//! - 文字の色送り・文字のグラデーション・2 重の縁取りも文字のクリップだけで、文字を描くときの色・形を変える（プログラムには入らない。
//!   render の `textfx::paint`）。文字だけを塗り、下の映像の色は読まないので、色拡張がオフでも使える（`EffectKind::changes_color` に入れない）

use crate::name::Name;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

/// 合成モード: クリップの絵を下のトラックに重ねるときの色の混ぜ方（トラックの単位で効く。`docs/EFFECTS_PLAN.md`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Screen,
    Multiply,
    Overlay,
    Difference,
    Lighten,
    Darken,
}

impl BlendMode {
    pub const ALL: [(BlendMode, &'static str); 8] = [
        (BlendMode::Normal, nt!("通常")),
        (BlendMode::Add, nt!("加算")),
        (BlendMode::Screen, nt!("スクリーン")),
        (BlendMode::Multiply, nt!("乗算")),
        (BlendMode::Overlay, nt!("オーバーレイ")),
        (BlendMode::Difference, nt!("差")),
        (BlendMode::Lighten, nt!("比較 (明)")),
        (BlendMode::Darken, nt!("比較 (暗)")),
    ];

    pub fn is_normal(&self) -> bool {
        *self == BlendMode::Normal
    }

    pub fn label(self) -> &'static str {
        Self::ALL.iter().find(|(m, _)| *m == self).map(|(_, n)| lemonteavideo_i18n::tr(n)).unwrap_or("")
    }

    /// シェーダーに渡す番号（`fs_blend` の m.y と同じ）
    pub fn code(self) -> u32 {
        Self::ALL.iter().position(|(m, _)| *m == self).unwrap_or(0) as u32
    }

    pub fn key(self) -> String {
        serde_json::to_value(self).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
    }

    pub fn from_key(s: &str) -> Option<BlendMode> {
        serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
    }
}

/// 色を混ぜる式（1 つのチャンネル。`b` は下の色、`s` は上の色。どちらもアルファで割った値）。GPU の `blend1` と同じ
#[inline(always)]
pub fn blend1(code: u32, b: f32, s: f32) -> f32 {
    match code {
        1 => b + s,
        2 => b + s - b * s,
        3 => b * s,
        4 => {
            // オーバーレイ = 下の色で決まるハードライト
            if b <= 0.5 { 2.0 * b * s } else { 1.0 - 2.0 * (1.0 - b) * (1.0 - s) }
        }
        5 => (b - s).abs(),
        6 => b.max(s),
        7 => b.min(s),
        _ => s,
    }
}

/// 合成モードの式を、タイムラインの SDR の白の信号の値 `w`（SDR は 1、PQ は約 0.58、HLG は 0.75）を 1 として計算する（A83）。
/// HDR のタイムラインでも SDR の白の画像・文字が、乗算で何もしない色・スクリーンで白になる（SDR のタイムラインと同じ働き）。
/// スクリーン・オーバーレイは白より明るい所（HDR の明るい所）を白までで計算し、はみ出た分を足す（明るい所が暗くならない）。GPU の `blend1w` と同じ
#[inline(always)]
pub fn blend1w(code: u32, b: f32, s: f32, w: f32) -> f32 {
    let (bn, sn) = (b / w, s / w);
    let r = match code {
        2 | 4 => {
            let (bc, sc) = (bn.min(1.0), sn.min(1.0));
            blend1(code, bc, sc) + (bn - bc) + if code == 2 { sn - sc } else { 0.0 }
        }
        _ => blend1(code, bn, sn),
    };
    r * w
}

/// 上の絵 `s` を下の絵 `d` に合成モードで重ねる（どちらもプリマルチプライド。SDR の白は 1）。`blend_px_w`
#[inline(always)]
pub fn blend_px(code: u32, d: [f32; 4], s: [f32; 4]) -> [f32; 4] {
    blend_px_w(code, d, s, 1.0)
}

/// 上の絵 `s` を下の絵 `d` に合成モードで重ねる（どちらもプリマルチプライド。`w` はタイムラインの SDR の白の信号の値。`blend1w`）。
/// W3C の合成の式。GPU の `fs_blend` と同じ
#[inline(always)]
pub fn blend_px_w(code: u32, d: [f32; 4], s: [f32; 4], w: f32) -> [f32; 4] {
    let sa = s[3].clamp(0.0, 1.0);
    let da = d[3].clamp(0.0, 1.0);
    if code == 0 || sa <= 0.0 {
        let inv = 1.0 - sa;
        return [s[0] + d[0] * inv, s[1] + d[1] * inv, s[2] + d[2] * inv, s[3] + d[3] * inv];
    }
    let mut o = [0f32; 4];
    for k in 0..3 {
        let cs = s[k] / sa;
        let cb = if da > 0.0 { d[k] / da } else { 0.0 };
        o[k] = s[k] * (1.0 - da) + d[k] * (1.0 - sa) + sa * da * blend1w(code, cb, cs, w);
    }
    o[3] = sa + da * (1.0 - sa);
    o
}

/// 下の映像を読む文字（`EffectKind::TextBackdrop`）でトラックを下に重ねる式の番号（合成モードの番号 0〜7 と重ならない）。
/// 抜き文字 = 文字の形で下の絵を抜く、映像で塗る = 文字の形だけ下の絵を残す、下の明るさで色を変える
pub const BACKDROP_KNOCKOUT: u32 = 100;
pub const BACKDROP_STENCIL: u32 = 101;
pub const BACKDROP_CONTRAST: u32 = 102;

/// 下の映像を読む文字の値（`backdrop`）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    /// 重ねる式（`BACKDROP_*`）
    pub code: u32,
    /// 下の明るさで色を変える: しきい値・やわらかさ（0〜1。下のルマがしきい値を越えると「明るい所の色」）
    pub threshold: f32,
    pub softness: f32,
    /// 下が暗い所・明るい所の文字の色（sRGB の 8 ビット、ストレートアルファ）
    pub on_dark: [u8; 4],
    pub on_bright: [u8; 4],
}

/// クリップのエフェクトの「下の映像を読む」（止めたものは数えない。2 つあれば上のもの）
pub fn backdrop(fx: &[VideoEffect]) -> Option<Backdrop> {
    let e = fx.iter().find(|e| !e.off && e.kind == EffectKind::TextBackdrop)?;
    Some(Backdrop {
        code: BACKDROP_KNOCKOUT + e.get("backdrop").round().clamp(0.0, 2.0) as u32,
        threshold: (e.get("threshold") / 100.0).clamp(0.0, 1.0) as f32,
        softness: (e.get("softness") / 100.0).clamp(0.0, 1.0) as f32,
        on_dark: crate::keyframe::unpack_rgba(e.get("dark")),
        on_bright: crate::keyframe::unpack_rgba(e.get("light")),
    })
}

/// 下の映像を読む文字のトラック `s` を下の絵 `d` に重ねる（どちらもプリマルチプライド）。GPU の `fs_blend` の 100 番台と同じ式。
/// `on_dark`・`on_bright` はタイムラインの色の信号の値（ストレート、アルファは 0〜1）、`bp` は [SDR の白の信号, ルマの係数 r, g, b]
#[inline(always)]
pub fn backdrop_px(code: u32, d: [f32; 4], s: [f32; 4], threshold: f32, softness: f32, on_dark: [f32; 4], on_bright: [f32; 4], bp: [f32; 4]) -> [f32; 4] {
    let sa = s[3].clamp(0.0, 1.0);
    match code {
        BACKDROP_KNOCKOUT => d.map(|v| v * (1.0 - sa)),
        BACKDROP_STENCIL => d.map(|v| v * sa),
        _ => {
            let da = d[3].clamp(0.0, 1.0);
            let cb = |k: usize| if da > 0.0 { d[k] / da } else { 0.0 };
            let l = ((bp[1] * cb(0) + bp[2] * cb(1) + bp[3] * cb(2)) / bp[0].max(1e-6)).clamp(0.0, 1.0);
            let t = smooth_edge(threshold, softness, l);
            let c = [0, 1, 2, 3].map(|k| on_dark[k] + (on_bright[k] - on_dark[k]) * t);
            let a = sa * c[3];
            [c[0] * a + d[0] * (1.0 - a), c[1] * a + d[1] * (1.0 - a), c[2] * a + d[2] * (1.0 - a), a + d[3] * (1.0 - a)]
        }
    }
}

#[cfg(test)]
mod backdrop_tests {
    use super::*;

    /// 抜き文字は文字の形で下を抜き、映像で塗るは文字の形だけ残す。下の明るさで色を変えるは、暗い所に「暗い所の色」、明るい所に「明るい所の色」
    #[test]
    fn backdrop_formulas() {
        let bp = [1.0, 0.2126, 0.7152, 0.0722];
        let below = [0.4, 0.4, 0.4, 1.0];
        let text = [0.5, 0.5, 0.5, 0.5]; // 半分の濃さの文字
        let (white, black) = ([1.0; 4], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(backdrop_px(BACKDROP_KNOCKOUT, below, text, 0.5, 0.0, white, black, bp), [0.2, 0.2, 0.2, 0.5]);
        assert_eq!(backdrop_px(BACKDROP_STENCIL, below, text, 0.5, 0.0, white, black, bp), [0.2, 0.2, 0.2, 0.5]);
        assert_eq!(backdrop_px(BACKDROP_STENCIL, below, [0.0; 4], 0.5, 0.0, white, black, bp), [0.0; 4]);
        let full = [1.0; 4];
        // 暗い下 (0.4 < 0.5) は白、明るい下は黒
        let dark = backdrop_px(BACKDROP_CONTRAST, below, full, 0.5, 0.0, white, black, bp);
        let bright = backdrop_px(BACKDROP_CONTRAST, [0.9, 0.9, 0.9, 1.0], full, 0.5, 0.0, white, black, bp);
        assert!((dark[0] - 1.0).abs() < 1e-6 && bright[0].abs() < 1e-6, "{dark:?} {bright:?}");
        // やわらかさの中は混ざる
        let mid = backdrop_px(BACKDROP_CONTRAST, [0.5, 0.5, 0.5, 1.0], full, 0.5, 0.4, white, black, bp);
        assert!((mid[0] - 0.5).abs() < 1e-3, "{mid:?}");
        assert_eq!((smooth_edge(0.5, 0.0, 0.5), smooth_edge(0.5, 0.0, 0.49)), (1.0, 0.0));
    }
}

/// しきい値 `th` の前後 `soft` の幅で 0 → 1 に滑らかに変わる（幅 0 なら `th` 以上で 1）。GPU の `backdrop_edge` と同じ
#[inline(always)]
pub fn smooth_edge(th: f32, soft: f32, x: f32) -> f32 {
    if soft <= 0.0 {
        return if x >= th { 1.0 } else { 0.0 };
    }
    let t = ((x - (th - soft / 2.0)) / soft).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// エフェクトの種類
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    // 色・調子（1 画素ずつ）
    Invert,
    Threshold,
    Posterize,
    GradientMap,
    Fill,
    // 質感
    Noise,
    BlockNoise,
    Scanlines,
    // ブラー・光
    Blur,
    DirectionalBlur,
    RadialBlur,
    Glow,
    Sharpen,
    LightRays,
    // ゆがみ・形
    Mask,
    Transform3d,
    Tile,
    Lens,
    Ripple,
    Wave,
    Mosaic,
    RgbSplit,
    Edges,
    /// 縁取り（透ける所のある絵の、形の外側に線を付ける）
    Outline,
    // 文字（文字のクリップだけ）
    TextAnimate,
    TextPath,
    TextKaraoke,
    TextGradient,
    TextBorder,
    TextBackdrop,
    TextShow,
}

/// 値の型
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ValueKind {
    /// 数
    Num,
    /// 色（`0xRRGGBBAA` の数。キーフレームは割合で混ぜる）
    Color,
    /// 選ぶ（0, 1, 2 ... の番号。選択肢の名前）
    Choice(&'static [&'static str]),
    /// オン / オフ（0 / 1）
    Toggle,
}

/// 値の決まり（名前・画面の名前・範囲・型・表示の単位）
#[derive(Clone, Copy, Debug)]
pub struct KeySpec {
    pub name: &'static str,
    pub label: &'static str,
    pub lo: f64,
    pub hi: f64,
    pub kind: ValueKind,
    /// 表示の単位（"px"・"%"・"°" など。空なら数だけ）
    pub unit: &'static str,
}

const fn num(name: &'static str, label: &'static str, lo: f64, hi: f64, unit: &'static str) -> KeySpec {
    KeySpec { name, label, lo, hi, kind: ValueKind::Num, unit }
}
const fn col(name: &'static str, label: &'static str) -> KeySpec {
    KeySpec { name, label, lo: 0.0, hi: crate::keyframe::RGBA_MAX, kind: ValueKind::Color, unit: "" }
}
const fn tog(name: &'static str, label: &'static str) -> KeySpec {
    KeySpec { name, label, lo: 0.0, hi: 1.0, kind: ValueKind::Toggle, unit: "" }
}
const fn choice(name: &'static str, label: &'static str, items: &'static [&'static str]) -> KeySpec {
    KeySpec { name, label, lo: 0.0, hi: (items.len() - 1) as f64, kind: ValueKind::Choice(items), unit: "" }
}

/// すべての値の名前（種類をまたいで同じ名前は同じ意味・同じ範囲）。並びの番号が `Param::Fx` の 2 つ目
pub const KEYS: &[KeySpec] = &[
    num("amount", nt!("量"), 0.0, 100.0, "%"),
    num("radius", nt!("半径"), 0.0, 2000.0, "px"),
    num("length", nt!("長さ"), 0.0, 4000.0, "px"),
    num("angle", nt!("向き"), -36000.0, 36000.0, "°"),
    num("x", nt!("中心 X"), -100_000.0, 100_000.0, "px"),
    num("y", nt!("中心 Y"), -100_000.0, 100_000.0, "px"),
    num("width", nt!("幅"), 0.0, 100_000.0, "px"),
    num("height", nt!("高さ"), 0.0, 100_000.0, "px"),
    num("feather", nt!("ぼかし"), 0.0, 10_000.0, "px"),
    num("roundness", nt!("角の丸み"), 0.0, 100.0, "%"),
    tog("invert", nt!("反転")),
    choice("shape", nt!("形"), &[nt!("楕円"), nt!("四角")]),
    num("levels", nt!("階調の数"), 2.0, 64.0, ""),
    num("threshold", nt!("しきい値"), 0.0, 100.0, "%"),
    num("softness", nt!("やわらかさ"), 0.0, 100.0, "%"),
    col("dark", nt!("暗い所の色")),
    col("mid", nt!("中間の色")),
    col("light", nt!("明るい所の色")),
    tog("use_mid", nt!("3 色")),
    col("color", nt!("色")),
    num("size", nt!("大きさ"), 1.0, 2000.0, "px"),
    tog("mono", nt!("白黒")),
    tog("animate", nt!("毎フレーム変える")),
    num("seed", nt!("乱数の種"), 0.0, 100_000.0, ""),
    num("spacing", nt!("間隔"), 1.0, 2000.0, "px"),
    num("thickness", nt!("太さ"), 0.0, 100.0, "%"),
    num("scroll", nt!("流れる速さ"), -20_000.0, 20_000.0, nt!("px/秒")),
    num("intensity", nt!("強さ"), 0.0, 1000.0, "%"),
    num("count_x", nt!("横の数"), 1.0, 64.0, ""),
    num("count_y", nt!("縦の数"), 1.0, 64.0, ""),
    tog("mirror", nt!("鏡像")),
    num("offset_x", nt!("ずらし X"), -100_000.0, 100_000.0, "px"),
    num("offset_y", nt!("ずらし Y"), -100_000.0, 100_000.0, "px"),
    num("rot_x", nt!("横軸の回転"), -36000.0, 36000.0, "°"),
    num("rot_y", nt!("縦軸の回転"), -36000.0, 36000.0, "°"),
    num("distance", nt!("視点の距離"), 100.0, 100_000.0, "px"),
    num("pivot_x", nt!("回転の中心 X"), -100_000.0, 100_000.0, "px"),
    num("pivot_y", nt!("回転の中心 Y"), -100_000.0, 100_000.0, "px"),
    num("amplitude", nt!("振れ幅"), -2000.0, 2000.0, "px"),
    num("wavelength", nt!("波長"), 1.0, 10_000.0, "px"),
    num("phase", nt!("位相"), -360_000.0, 360_000.0, "°"),
    num("strength", nt!("強さ"), -100.0, 100.0, ""),
    choice("unit", nt!("単位"), &[nt!("1 文字"), nt!("単語"), nt!("行")]),
    choice("order", nt!("順番"), &[nt!("前から"), nt!("後ろから"), nt!("中央から"), nt!("ばらばら")]),
    num("progress", nt!("進み"), 0.0, 100.0, "%"),
    num("spread", nt!("重なり"), 0.0, 100.0, "%"),
    num("move_x", nt!("動き X"), -100_000.0, 100_000.0, "px"),
    num("move_y", nt!("動き Y"), -100_000.0, 100_000.0, "px"),
    num("scale", nt!("拡大"), 0.0, 10_000.0, "%"),
    num("rotation", nt!("回転"), -36000.0, 36000.0, "°"),
    num("flip", nt!("横軸の回転"), -36000.0, 36000.0, "°"),
    num("opacity", nt!("不透明度"), 0.0, 100.0, "%"),
    num("random", nt!("ばらつき"), 0.0, 100.0, "%"),
    choice("path", nt!("形"), &[nt!("円"), nt!("円柱"), nt!("円柱の中")]),
    num("tilt", nt!("傾き"), -90.0, 90.0, "°"),
    num("tracking", nt!("文字の間隔"), -100.0, 1000.0, "%"),
    choice("ease", nt!("動き方"), &[nt!("リニア"), nt!("イーズアウト"), nt!("イーズイン"), nt!("イーズイン・アウト"), nt!("行き過ぎて戻る")]),
    tog("back_dim", nt!("裏側を暗く")),
    // 文字のパスの円柱: らせん・描く側・視点の進み（後から足した値。番号を変えないよう最後に）
    num("pitch", nt!("1 周の高さ"), -100_000.0, 100_000.0, "px"),
    choice("side", nt!("描く側"), &[nt!("両方"), nt!("奥だけ"), nt!("手前だけ")]),
    num("travel", nt!("視点の進み"), -100_000.0, 100_000.0, "px"),
    tog("fit_lines", nt!("行の長さを揃える")),
    tog("bend", nt!("曲面に沿って曲げる")),
    // 文字の色送り・グラデーション・2 重の縁取り（後から足した値。番号を変えないよう最後に）
    col("edge_color", nt!("縁取りの色")),
    tog("edge", nt!("縁取りの色も変える")),
    col("start_color", nt!("始まりの色")),
    col("end_color", nt!("終わりの色")),
    choice("span", nt!("範囲"), &[nt!("文字全体"), nt!("行ごと")]),
    choice("target", nt!("塗る所"), &[nt!("塗り"), nt!("縁取り"), nt!("両方")]),
    num("border", nt!("太さ"), 0.0, 1000.0, "px"),
    // 色送りの進み方・向き・自動で進めるとき、文字のアニメーションの自動の長さ・動きの頭の色（後から足した値。番号を変えないよう最後に）
    choice("wipe_unit", nt!("進み方"), &[nt!("滑らか"), nt!("1 文字ずつ"), nt!("単語ずつ")]),
    choice("direction", nt!("向き"), &[nt!("左から"), nt!("右から")]),
    choice("timing", nt!("進め方"), &[nt!("キーフレーム"), nt!("クリップの長さに合わせる")]),
    num("lead_in", nt!("始まりの余白"), 0.0, 3600.0, nt!("秒")),
    num("lead_out", nt!("終わりの余白"), 0.0, 3600.0, nt!("秒")),
    num("in_secs", nt!("登場の長さ"), 0.0, 3600.0, nt!("秒")),
    num("out_secs", nt!("退場の長さ"), 0.0, 3600.0, nt!("秒")),
    tog("tint", nt!("動きの頭の色を変える")),
    col("tint_color", nt!("動きの頭の色")),
    // 下の映像を読む文字（後から足した値。番号を変えないよう最後に）
    choice("backdrop", nt!("やり方"), &[nt!("抜き文字"), nt!("映像で塗る"), nt!("下の明るさで色を変える")]),
    // 文字の出し方・消し方（後から足した値。番号を変えないよう最後に）。選択肢の 1 番からは `TEXT_SHOWS` の並び
    choice("show_in", nt!("登場"), &TEXT_SHOW_NAMES),
    choice("show_out", nt!("退場"), &TEXT_SHOW_NAMES),
    num("leave", nt!("退場の進み"), 0.0, 100.0, "%"),
    choice("palette", nt!("飾りの色"), &[nt!("おまかせ"), nt!("選んだ色")]),
];

/// 文字の出し方・消し方の名前（`show_in`・`show_out` の選択肢。0 = なし、1 番からは `TEXT_SHOWS` の並び。後ろに足すだけにする）
const TEXT_SHOW_NAMES: [&str; 26] = [nt!("なし"), nt!("星くず"), nt!("流れ星"), nt!("光でなぞる"), nt!("ぷるん"), nt!("花びら"), nt!("にじみ"), nt!("きらめき"), nt!("ネオン"), nt!("水面"), nt!("シャボン玉"), nt!("音符"), nt!("線から"), nt!("グリッチ"), nt!("折り紙"), nt!("歩く猫"), nt!("手書き"), nt!("タイプライター"), nt!("レモン"), nt!("オレンジ"), nt!("りんご"), nt!("ぶどう"), nt!("パイナップル"), nt!("桃"), nt!("さくらんぼ"), nt!("にんじん")];

/// 文字の出し方・消し方の種類（render の `textshow`）
pub struct TextShow {
    /// 番号によらない名前（お気に入り・試験に使う）
    pub id: &'static str,
    pub label: &'static str,
    /// 付けたときの登場・退場の長さ（秒）
    pub in_secs: f64,
    pub out_secs: f64,
}

/// 種類の一覧（値 `show_in`・`show_out` は、この並びの番号 + 1）
pub const TEXT_SHOWS: &[TextShow] = &[
    TextShow { id: "stardust", label: nt!("星くず"), in_secs: 1.6, out_secs: 1.3 },
    TextShow { id: "shooting_star", label: nt!("流れ星"), in_secs: 1.4, out_secs: 1.2 },
    TextShow { id: "trace", label: nt!("光でなぞる"), in_secs: 1.8, out_secs: 1.3 },
    TextShow { id: "jelly", label: nt!("ぷるん"), in_secs: 1.4, out_secs: 0.9 },
    TextShow { id: "petals", label: nt!("花びら"), in_secs: 1.6, out_secs: 1.4 },
    TextShow { id: "ink", label: nt!("にじみ"), in_secs: 1.4, out_secs: 1.1 },
    TextShow { id: "glint", label: nt!("きらめき"), in_secs: 1.2, out_secs: 1.0 },
    TextShow { id: "neon", label: nt!("ネオン"), in_secs: 1.3, out_secs: 0.9 },
    TextShow { id: "water", label: nt!("水面"), in_secs: 1.4, out_secs: 1.1 },
    TextShow { id: "bubbles", label: nt!("シャボン玉"), in_secs: 1.9, out_secs: 1.5 },
    TextShow { id: "notes", label: nt!("音符"), in_secs: 1.7, out_secs: 1.2 },
    TextShow { id: "line", label: nt!("線から"), in_secs: 1.3, out_secs: 1.0 },
    TextShow { id: "glitch", label: nt!("グリッチ"), in_secs: 0.9, out_secs: 0.8 },
    TextShow { id: "origami", label: nt!("折り紙"), in_secs: 2.0, out_secs: 1.5 },
    TextShow { id: "walking_cat", label: nt!("歩く猫"), in_secs: 2.2, out_secs: 2.0 },
    TextShow { id: "handwriting", label: nt!("手書き"), in_secs: 2.4, out_secs: 1.0 },
    TextShow { id: "typewriter", label: nt!("タイプライター"), in_secs: 1.6, out_secs: 0.8 },
    // 果物と野菜
    TextShow { id: "lemon", label: nt!("レモン"), in_secs: 1.9, out_secs: 1.3 },
    TextShow { id: "orange", label: nt!("オレンジ"), in_secs: 1.6, out_secs: 1.4 },
    TextShow { id: "apple", label: nt!("りんご"), in_secs: 1.9, out_secs: 1.4 },
    TextShow { id: "grapes", label: nt!("ぶどう"), in_secs: 1.8, out_secs: 1.5 },
    TextShow { id: "pineapple", label: nt!("パイナップル"), in_secs: 1.8, out_secs: 1.4 },
    TextShow { id: "peach", label: nt!("桃"), in_secs: 2.0, out_secs: 1.6 },
    TextShow { id: "cherries", label: nt!("さくらんぼ"), in_secs: 1.9, out_secs: 1.5 },
    TextShow { id: "carrot", label: nt!("にんじん"), in_secs: 1.9, out_secs: 1.4 },
];

/// 名前の番号（`KEYS` の並び）
pub fn key_index(name: &str) -> Option<u8> {
    KEYS.iter().position(|k| k.name == name).map(|i| i as u8)
}

/// 名前の決まり
pub fn key_spec(name: &str) -> Option<&'static KeySpec> {
    KEYS.iter().find(|k| k.name == name)
}

/// 種類の決まり: 画面の名前・分類・値（名前と既定の値）・文字のクリップだけか
pub struct KindSpec {
    pub kind: EffectKind,
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub values: &'static [(&'static str, f64)],
    pub text_only: bool,
}

const WHITE: f64 = 4_294_967_295.0; // #FFFFFFFF
const BLACK: f64 = 255.0; // #000000FF

pub const KINDS: &[KindSpec] = &[
    KindSpec { kind: EffectKind::Invert, key: "invert", label: nt!("反転"), group: nt!("色・調子"), values: &[("amount", 100.0)], text_only: false },
    KindSpec {
        kind: EffectKind::Threshold,
        key: "threshold",
        label: nt!("しきい値 (2 色)"),
        group: nt!("色・調子"),
        values: &[("threshold", 50.0), ("softness", 0.0), ("dark", BLACK), ("light", WHITE)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Posterize, key: "posterize", label: nt!("ポスタリゼーション"), group: nt!("色・調子"), values: &[("levels", 4.0)], text_only: false },
    KindSpec {
        kind: EffectKind::GradientMap,
        key: "gradient_map",
        label: nt!("グラデーションマップ"),
        group: nt!("色・調子"),
        values: &[("amount", 100.0), ("dark", 0x1A0E00FF_u32 as f64), ("mid", 0x9A7A4AFF_u32 as f64), ("light", 0xFFF4DCFF_u32 as f64), ("use_mid", 1.0)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Fill, key: "fill", label: nt!("塗りつぶし"), group: nt!("色・調子"), values: &[("color", WHITE), ("amount", 100.0)], text_only: false },
    KindSpec {
        kind: EffectKind::Noise,
        key: "noise",
        label: nt!("ノイズ"),
        group: nt!("質感"),
        values: &[("amount", 50.0), ("size", 1.0), ("mono", 1.0), ("animate", 1.0), ("seed", 0.0)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::BlockNoise,
        key: "block_noise",
        label: nt!("ブロックのノイズ"),
        group: nt!("質感"),
        values: &[("amount", 60.0), ("size", 48.0), ("softness", 100.0), ("mono", 1.0), ("animate", 1.0), ("seed", 0.0)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::Scanlines,
        key: "scanlines",
        label: nt!("走査線"),
        group: nt!("質感"),
        values: &[("spacing", 4.0), ("thickness", 50.0), ("amount", 50.0), ("scroll", 0.0), ("color", BLACK)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Blur, key: "blur", label: nt!("ブラー (ガウス)"), group: nt!("ブラー・光"), values: &[("radius", 10.0)], text_only: false },
    KindSpec { kind: EffectKind::DirectionalBlur, key: "directional_blur", label: nt!("ブラー (方向)"), group: nt!("ブラー・光"), values: &[("length", 40.0), ("angle", 0.0)], text_only: false },
    KindSpec { kind: EffectKind::RadialBlur, key: "radial_blur", label: nt!("ブラー (放射状)"), group: nt!("ブラー・光"), values: &[("amount", 20.0), ("x", 0.0), ("y", 0.0)], text_only: false },
    KindSpec {
        kind: EffectKind::Glow,
        key: "glow",
        label: nt!("グロー"),
        group: nt!("ブラー・光"),
        values: &[("threshold", 60.0), ("radius", 20.0), ("intensity", 100.0), ("color", WHITE)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Sharpen, key: "sharpen", label: nt!("シャープ"), group: nt!("ブラー・光"), values: &[("amount", 50.0), ("radius", 2.0)], text_only: false },
    KindSpec {
        kind: EffectKind::LightRays,
        key: "light_rays",
        label: nt!("光の筋"),
        group: nt!("ブラー・光"),
        values: &[("x", 0.0), ("y", 0.0), ("amount", 40.0), ("threshold", 70.0), ("intensity", 150.0), ("color", WHITE)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::Mask,
        key: "mask",
        label: nt!("マスク (図形)"),
        group: nt!("ゆがみ・形"),
        values: &[("shape", 0.0), ("x", 0.0), ("y", 0.0), ("width", 600.0), ("height", 600.0), ("roundness", 0.0), ("feather", 40.0), ("invert", 0.0)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::Outline,
        key: "outline",
        label: nt!("縁取り"),
        group: nt!("ゆがみ・形"),
        values: &[("border", 8.0), ("color", WHITE), ("opacity", 100.0), ("feather", 0.0), ("threshold", 50.0)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::Transform3d,
        key: "transform_3d",
        label: nt!("3D 回転"),
        group: nt!("ゆがみ・形"),
        values: &[("rot_x", 0.0), ("rot_y", 0.0), ("distance", 2000.0), ("pivot_x", 0.0), ("pivot_y", 0.0)],
        text_only: false,
    },
    KindSpec {
        kind: EffectKind::Tile,
        key: "tile",
        label: nt!("タイル"),
        group: nt!("ゆがみ・形"),
        values: &[("count_x", 3.0), ("count_y", 3.0), ("mirror", 0.0), ("offset_x", 0.0), ("offset_y", 0.0)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Lens, key: "lens", label: nt!("レンズのゆがみ"), group: nt!("ゆがみ・形"), values: &[("strength", 20.0)], text_only: false },
    KindSpec {
        kind: EffectKind::Ripple,
        key: "ripple",
        label: nt!("波紋"),
        group: nt!("ゆがみ・形"),
        values: &[("x", 0.0), ("y", 0.0), ("amplitude", 12.0), ("wavelength", 60.0), ("phase", 0.0), ("radius", 0.0)],
        text_only: false,
    },
    KindSpec { kind: EffectKind::Wave, key: "wave", label: nt!("波 (横ゆれ)"), group: nt!("ゆがみ・形"), values: &[("amplitude", 10.0), ("wavelength", 80.0), ("phase", 0.0)], text_only: false },
    KindSpec { kind: EffectKind::Mosaic, key: "mosaic", label: nt!("モザイク"), group: nt!("ゆがみ・形"), values: &[("size", 16.0)], text_only: false },
    KindSpec { kind: EffectKind::RgbSplit, key: "rgb_split", label: nt!("色ずれ"), group: nt!("ゆがみ・形"), values: &[("length", 8.0), ("angle", 0.0)], text_only: false },
    KindSpec { kind: EffectKind::Edges, key: "edges", label: nt!("輪郭の抽出"), group: nt!("ゆがみ・形"), values: &[("amount", 100.0), ("invert", 1.0), ("mono", 1.0)], text_only: false },
    KindSpec {
        kind: EffectKind::TextAnimate,
        key: "text_animate",
        label: nt!("文字のアニメーション"),
        group: nt!("文字"),
        values: &[
            ("unit", 0.0),
            ("order", 0.0),
            ("progress", 100.0),
            ("spread", 30.0),
            ("ease", 1.0),
            ("move_x", 0.0),
            ("move_y", 40.0),
            ("scale", 100.0),
            ("rotation", 0.0),
            ("flip", 0.0),
            ("opacity", 0.0),
            ("random", 0.0),
            ("seed", 0.0),
            ("timing", 0.0),
            ("in_secs", 0.5),
            ("out_secs", 0.0),
            ("tint", 0.0),
            ("tint_color", 0xFFE060FF_u32 as f64),
        ],
        text_only: true,
    },
    KindSpec {
        kind: EffectKind::TextPath,
        key: "text_path",
        label: nt!("文字のパス"),
        group: nt!("文字"),
        values: &[("path", 0.0), ("radius", 300.0), ("angle", 0.0), ("tilt", 0.0), ("tracking", 0.0), ("distance", 2000.0), ("back_dim", 1.0), ("pitch", 0.0), ("side", 0.0), ("travel", 0.0), ("fit_lines", 0.0), ("bend", 0.0)],
        text_only: true,
    },
    // 歌詞のカラオケのように、文字の色を左から右へ塗り替える（行は上から順に。進みに 0 → 100% のキーフレームを打って歌に合わせる）
    KindSpec {
        kind: EffectKind::TextKaraoke,
        key: "text_karaoke",
        label: nt!("文字の色送り (カラオケ)"),
        group: nt!("文字"),
        values: &[("progress", 50.0), ("color", 0x3CA0FFFF_u32 as f64), ("edge", 0.0), ("edge_color", WHITE), ("feather", 2.0), ("wipe_unit", 0.0), ("direction", 0.0), ("timing", 0.0), ("lead_in", 0.0), ("lead_out", 0.0)],
        text_only: true,
    },
    KindSpec {
        kind: EffectKind::TextGradient,
        key: "text_gradient",
        label: nt!("文字のグラデーション"),
        group: nt!("文字"),
        values: &[("start_color", WHITE), ("end_color", 0xFFC040FF_u32 as f64), ("angle", 90.0), ("span", 1.0), ("target", 0.0)],
        text_only: true,
    },
    // 縁取りの外側にもう 1 本の縁取り（文字の書式の縁取りが 0 なら、文字のすぐ外に 1 本）
    KindSpec { kind: EffectKind::TextBorder, key: "text_border", label: nt!("2 重の縁取り"), group: nt!("文字"), values: &[("color", WHITE), ("border", 6.0)], text_only: true },
    // 下の映像を読む文字: 抜き文字（文字の形で下の絵を抜く）・映像で塗る（文字の形だけ下の絵を残す）・下の明るさで色を変える
    // （下が暗い所は「暗い所の色」、明るい所は「明るい所の色」。しきい値・やわらかさで切り替える）。
    // トラックを下に重ねるときの式を替える（`backdrop`。合成モードより先）。下の色を読むので色拡張が要る
    KindSpec {
        kind: EffectKind::TextBackdrop,
        key: "text_backdrop",
        label: nt!("下の映像を読む (抜き文字など)"),
        group: nt!("文字"),
        values: &[("backdrop", 0.0), ("dark", WHITE), ("light", 0x000000FF_u32 as f64), ("threshold", 50.0), ("softness", 20.0)],
        text_only: true,
    },
    // 文字の出し方・消し方: 登場と退場を、星くず・流れ星・シャボン玉などの動きで見せる（タイトル・曲名向け。render の `textshow`）。
    // 進み（登場）と退場の進みは、ふつうはクリップの長さから決まる（進め方の既定が「クリップの長さに合わせる」）
    KindSpec {
        kind: EffectKind::TextShow,
        key: "text_show",
        label: nt!("文字の出し方・消し方"),
        group: nt!("文字"),
        values: &[
            ("show_in", 1.0),
            ("in_secs", 1.6),
            ("show_out", 1.0),
            ("out_secs", 1.3),
            ("unit", 0.0),
            ("intensity", 100.0),
            ("palette", 0.0),
            ("color", 0xFFD966FF_u32 as f64),
            ("seed", 0.0),
            ("timing", 1.0),
            ("progress", 100.0),
            ("leave", 0.0),
            // 自作のもの（`VideoEffect::own`）だけで使う: まとまりの順番と、重なり
            ("order", 0.0),
            ("spread", 70.0),
        ],
        text_only: true,
    },
];

impl EffectKind {
    pub fn spec(self) -> &'static KindSpec {
        KINDS.iter().find(|k| k.kind == self).expect("KINDS に全種類")
    }

    pub fn label(self) -> &'static str {
        lemonteavideo_i18n::tr(self.spec().label)
    }

    pub fn key(self) -> &'static str {
        self.spec().key
    }

    pub fn from_key(s: &str) -> Option<EffectKind> {
        KINDS.iter().find(|k| k.key == s).map(|k| k.kind)
    }

    /// 色を変えるのが目的のもの。タイムラインの「色拡張」がオンのときだけ付けられる (`Command::SetClipEffects`)。
    /// 使っているあいだは色拡張をオフにできない (`Project::color_users`)。
    /// ノイズ・ブロックのノイズ・走査線・シャープ・ブラー・モザイクは、色も少し変わるが質感・形を変えるのが目的なので入れない
    pub fn changes_color(self) -> bool {
        matches!(
            self,
            EffectKind::Invert
                | EffectKind::Threshold
                | EffectKind::Posterize
                | EffectKind::GradientMap
                | EffectKind::Fill
                | EffectKind::Glow
                | EffectKind::LightRays
                | EffectKind::Edges
                | EffectKind::RgbSplit
                | EffectKind::TextBackdrop
        )
    }

    /// 文字のクリップだけのもの（並べ方を変える text_animate・text_path・text_show と、文字を描くときの色・形を変える text_karaoke・
    /// text_gradient・text_border。プログラムには入らない）
    pub fn is_text(self) -> bool {
        self.spec().text_only
    }

    /// 値の名前（並びの順）
    pub fn value_names(self) -> impl Iterator<Item = &'static str> {
        self.spec().values.iter().map(|(n, _)| *n)
    }
}

/// クリップに付けた 1 つのエフェクト
#[derive(Clone, Debug, PartialEq)]
pub struct VideoEffect {
    /// クリップの中で一意な番号（並べ替え・外したときにキーフレームを付け替えるのに使う）
    pub id: u32,
    pub kind: EffectKind,
    /// 止める（掛けない）
    pub off: bool,
    /// 値（名前 → 数。色は `0xRRGGBBAA`）。ない値は種類の既定の値
    pub values: BTreeMap<String, f64>,
    /// 文字の出し方・消し方の、登場と退場に使う自作のもの（アニメーションの ID。種類が `text_in`・`text_out`）。あれば、`show_in`・`show_out` の代わりに使う
    pub own: [Option<Name>; 2],
}

impl VideoEffect {
    /// 既定の値のエフェクト
    pub fn new(kind: EffectKind, id: u32) -> Self {
        VideoEffect { id, kind, off: false, values: kind.spec().values.iter().map(|(n, v)| (n.to_string(), *v)).collect(), own: [None; 2] }
    }

    /// 画面から新しく付けるときの値。進め方 (`timing`) の「キーフレーム」は、編集拡張 (`extended`) がオンのときだけ最初の選択にし、
    /// オフなら「クリップの長さに合わせる」にする (キーフレームを打てないので、キーフレームのままでは動かない)。
    /// 種類の既定の値 (`KindSpec::values`) は変えない (書かれていない値の読み込みに使うので、変えると前のファイルの見え方が変わる)
    pub fn new_for_ui(kind: EffectKind, id: u32, extended: bool) -> Self {
        let mut e = VideoEffect::new(kind, id);
        if !extended && e.values.contains_key("timing") {
            e.set("timing", 1.0);
        }
        e
    }

    /// 文字の出し方・消し方の `i` 番目（`TEXT_SHOWS`）を、登場と退場の両方に付けたもの（長さは種類ごとの既定）
    pub fn text_show(i: usize, id: u32) -> Self {
        let mut e = VideoEffect::new(EffectKind::TextShow, id);
        if let Some(s) = TEXT_SHOWS.get(i) {
            e.set("show_in", (i + 1) as f64);
            e.set("show_out", (i + 1) as f64);
            e.set("in_secs", s.in_secs);
            e.set("out_secs", s.out_secs);
        }
        e
    }

    /// 自作の文字の出し方・消し方 `own` を、登場と退場の両方に付けたもの。`secs` は、文字 1 つ分の動きの長さ（秒）、`n` はまとまりの数。
    /// どのまとまりも描いたとおりの速さで動く長さにし、多いときは重なりを増やして、全体を 1 つ分の 2.5 倍までに収める
    pub fn own_show(own: Name, secs: f64, n: usize, id: u32) -> Self {
        let mut e = VideoEffect::new(EffectKind::TextShow, id);
        let last = n.max(1) as f64 - 1.0;
        let gap = (1.0 - e.get("spread") / 100.0).min(1.5 / last.max(1.0));
        let secs = ((secs.max(0.05) * (1.0 + last * gap)) * 100.0).round() / 100.0;
        for (k, v) in [("show_in", 0.0), ("show_out", 0.0), ("in_secs", secs), ("out_secs", secs), ("spread", ((1.0 - gap) * 1000.0).round() / 10.0)] {
            e.set(k, v);
        }
        e.own = [Some(own); 2];
        e
    }

    /// 値（なければ種類の既定の値、それもなければ 0）
    pub fn get(&self, name: &str) -> f64 {
        self.values.get(name).copied().or_else(|| self.kind.spec().values.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)).unwrap_or(0.0)
    }

    pub fn set(&mut self, name: &str, v: f64) {
        self.values.insert(name.to_string(), v);
    }

    /// 値 `name` を、いまの種類で使うか（画面では、使わない値の欄を出さない）
    pub fn uses(&self, name: &str) -> bool {
        if self.kind != EffectKind::TextShow {
            return true;
        }
        let own = self.own.iter().any(Option::is_some);
        let built = ["show_in", "show_out"].iter().zip(self.own).any(|(n, o)| o.is_none() && self.get(n) >= 0.5);
        match name {
            "order" | "spread" => own,
            "intensity" | "palette" | "color" => built || !own,
            _ => true,
        }
    }

    /// 値の範囲の外・知らない名前があれば、その名前
    pub fn invalid(&self) -> Option<String> {
        for (n, v) in &self.values {
            let Some(s) = key_spec(n) else { return Some(n.clone()) };
            if !self.kind.value_names().any(|k| k == n) || !(*v >= s.lo && *v <= s.hi) {
                return Some(n.clone());
            }
        }
        None
    }

    /// 色の値を "#RRGGBB" で
    pub fn hex(&self, name: &str) -> String {
        crate::keyframe::rgba_hex(crate::keyframe::unpack_rgba(self.get(name)))
    }
}

/// `VideoEffect::own` の、保存するときの名前
pub(crate) const OWN_KEYS: [&str; 2] = ["own_in", "own_out"];

/// 保存形式: `{"id": 1, "kind": "blur", "off": false, "values": {"radius": 10, "color": "#FFFFFF"}}`（色は "#RRGGBB(AA)"）
impl Serialize for VideoEffect {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut values = serde_json::Map::new();
        for (n, v) in &self.values {
            let val = if key_spec(n).is_some_and(|k| k.kind == ValueKind::Color) { serde_json::Value::String(self.hex(n)) } else { serde_json::json!(v) };
            values.insert(n.clone(), val);
        }
        let mut m = serde_json::Map::new();
        m.insert("id".into(), self.id.into());
        m.insert("kind".into(), self.kind.key().into());
        if self.off {
            m.insert("off".into(), true.into());
        }
        for (k, v) in OWN_KEYS.iter().zip(self.own) {
            if let Some(v) = v {
                m.insert((*k).into(), v.as_str().into());
            }
        }
        m.insert("values".into(), values.into());
        serde_json::Value::Object(m).serialize(s)
    }
}

impl<'de> Deserialize<'de> for VideoEffect {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = serde_json::Value::deserialize(d)?;
        let kind = v.get("kind").and_then(|k| k.as_str()).and_then(EffectKind::from_key).ok_or_else(|| D::Error::custom(tr!("エフェクトの kind が読めません")))?;
        let id = v.get("id").and_then(|i| i.as_u64()).unwrap_or(0) as u32;
        let off = v.get("off").and_then(|o| o.as_bool()).unwrap_or(false);
        let mut e = VideoEffect::new(kind, id);
        e.off = off;
        if kind == EffectKind::TextShow {
            e.own = OWN_KEYS.map(|k| v.get(k).and_then(|n| n.as_str()).filter(|n| !n.is_empty()).map(Name::new));
        }
        if let Some(vals) = v.get("values").and_then(|x| x.as_object()) {
            for (n, x) in vals {
                let num = match x {
                    serde_json::Value::String(s) => crate::keyframe::parse_rgba(s).map(crate::keyframe::pack_rgba).ok_or_else(|| D::Error::custom(tf!("色 {s:?} が読めません")))?,
                    serde_json::Value::Bool(b) => *b as u8 as f64,
                    other => other.as_f64().ok_or_else(|| D::Error::custom(tf!("値 {n} が数ではありません")))?,
                };
                e.values.insert(n.clone(), num);
            }
        }
        Ok(e)
    }
}

/// 付いているエフェクトの番号の次（新しいエフェクトの `id`）
pub fn next_id(list: &[VideoEffect]) -> u32 {
    list.iter().map(|e| e.id).max().map_or(1, |m| m + 1)
}

// ---------------------------------------------------------------------------------------------
// プログラム

/// 描画の段の命令の番号（GPU の `fs_fx` の m.x と同じ）
pub mod op {
    pub const INVERT: u32 = 1;
    pub const THRESHOLD: u32 = 2;
    pub const POSTERIZE: u32 = 3;
    pub const GRADMAP: u32 = 4;
    pub const FILL: u32 = 5;
    pub const NOISE: u32 = 6;
    pub const BLOCKNOISE: u32 = 7;
    /// 走査線（線の高さの中の絵を縦に平均し、ビームの形で暗くする。p1 = 間隔、p2 = 太さ、p3 = ずれ）
    pub const SCANLINES: u32 = 8;
    pub const MASK: u32 = 9;
    /// 一方向のブラー（ガウス / 一様）
    pub const BLUR1D: u32 = 10;
    /// 放射状のブラー（中心へ向かう線の上の平均）
    pub const RADIAL: u32 = 11;
    /// 明るい所だけ取り出す（グロー・光の筋）
    pub const BRIGHT: u32 = 12;
    /// 2 つの絵を合わせる（p0: 0 = 足す、1 = シャープ）
    pub const COMBINE: u32 = 13;
    /// 座標を変える（p0: 種類。`warp`）
    pub const WARP: u32 = 14;
    pub const EDGES: u32 = 15;
    /// 縁取りの 1 段目: 形の輪郭（不透明度がしきい値になる所）が隣の画素との間にある画素に、輪郭の点への向きを書く。
    /// 書き方は (横の画素の数, 縦の画素の数, 横の端数, 縦の端数)。輪郭の点がなければ横が `OUTLINE_NONE`
    /// （画素の数と端数を分けるのは、GPU の作業の画像が 16 ビットの小数で、離れた点の端数が消えるため）
    pub const OUTLINE_SEED: u32 = 16;
    /// 縁取りの途中の段: 縦横 p0 画素離れた 8 つの画素と自分の、輪郭の点のうち一番近いものを残す
    pub const OUTLINE_STEP: u32 = 17;
    /// 縁取りの最後の段: 元の絵（a）の下に、輪郭からの距離（b）で決まる線を敷く
    pub const OUTLINE_DRAW: u32 = 18;
}

/// 縁取りの段で「輪郭の点がない」の印（16 ビットの小数でちょうど表せる数）
pub const OUTLINE_NONE: f32 = 30_000.0;
/// 縁取りの線が届く距離の上限（出力の画素）
pub const OUTLINE_REACH: f64 = 8000.0;

/// 座標を変える種類（`op::WARP` の p0）
pub mod warp {
    pub const TILE: f32 = 0.0;
    pub const LENS: f32 = 1.0;
    pub const RIPPLE: f32 = 2.0;
    pub const WAVE: f32 = 3.0;
    pub const PROJECT: f32 = 4.0;
    pub const MOSAIC: f32 = 5.0;
    pub const RGB_SPLIT: f32 = 6.0;
}

/// 1 段の数の数
pub const PASS_VALUES: usize = 40;

/// 描画の 1 段: `a`・`b` の絵（作業の画像の番号）を読んで `out` に書く
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    pub op: u32,
    pub a: u8,
    pub b: u8,
    pub out: u8,
    pub p: [f32; PASS_VALUES],
}

/// エフェクトのプログラム。作業の画像 0 にクリップを描いておき、段を順に描くと `result` に結果が残る
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FxProgram {
    pub passes: Vec<Pass>,
    pub result: u8,
    /// 使う作業の画像の数（0 番も含む）
    pub buffers: u8,
}

impl FxProgram {
    pub fn is_empty(&self) -> bool {
        self.passes.is_empty()
    }
}

/// プログラムを作るときの決まり
#[derive(Clone, Debug, PartialEq)]
pub struct FxContext {
    /// 画面（描く先）の大きさ（画素）
    pub w: u32,
    pub h: u32,
    /// 出力の 1 画素あたりのタイムラインの画素の倍率（出力の幅 / タイムラインの幅）
    pub unit: f64,
    /// タイムラインのフレームの番号（ノイズを毎フレーム変える）
    pub frame: u64,
    /// クリップの中の時刻（秒。走査線を流す）
    pub time: f64,
    /// クリップの位置（出力の画素。3D 回転の中心）
    pub anchor: (f64, f64),
    /// 作業の画像 0 に描いたクリップに、もう掛かっている不透明度（クリップの不透明度・ディゾルブの重み）。
    /// 絵の不透明度をこれで割ると、クリップそのものの透け方になる（縁取りの形が、フェードの途中で変わらないように）
    pub opacity: f64,
}

/// 色の値を 0〜1 の RGB に
pub fn rgb(v: f64) -> [f32; 3] {
    let c = crate::keyframe::unpack_rgba(v);
    [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]
}

/// 透視の行列（出力の画素 → 回転する前の絵の画素。3x3、行ごと）。`rot_x`・`rot_y` は度、`dist` は視点の距離（出力の画素）、
/// `c` は回転の中心（出力の画素）。裏返った（絵の面の向こうから見る）ときも、そのまま裏の絵を返す。
/// 真横を向いて見えない角度（ちょうど 90°・270° など）は全部 0（どの画素も何も描かない = 透明）
pub fn perspective_inverse(rot_x: f64, rot_y: f64, dist: f64, c: (f64, f64)) -> [f64; 9] {
    // 絵の点 (u, v, 0)（中心が原点）を回す: R = Ry * Rx。見る点は (0, 0, -dist)、画面は z = 0
    let (ax, ay) = (rot_x.to_radians(), rot_y.to_radians());
    let (cx, sx, cy, sy) = (ax.cos(), ax.sin(), ay.cos(), ay.sin());
    // Rx: y' = y cx - z sx, z' = y sx + z cx ; Ry: x'' = x cy + z' sy, z'' = -x sy + z' cy
    // 絵の点 (u, v, 0) → (u cy + v sx sy, v cx, -u sy + v sx cy)
    // 画面の点: X = x d / (d + z), Y = y d / (d + z)
    // 前向きの写像 H: [X*w, Y*w, w] = [[cy, sx sy, 0], [0, cx, 0], [-sy/d, sx cy/d, 1]] [u, v, 1]
    let d = dist.max(1.0);
    let m = [cy, sx * sy, 0.0, 0.0, cx, 0.0, -sy / d, sx * cy / d, 1.0];
    let Some(inv) = inverse3(m) else { return [0.0; 9] };
    // 出力の画素 (X + c) → 中心からの X → 逆の写像 → (u, v) → 画素 (u + c)
    // T(c) * inv * T(-c)
    let t_neg = [1.0, 0.0, -c.0, 0.0, 1.0, -c.1, 0.0, 0.0, 1.0];
    let t_pos = [1.0, 0.0, c.0, 0.0, 1.0, c.1, 0.0, 0.0, 1.0];
    mul3(mul3(t_pos, inv), t_neg)
}

fn mul3(a: [f64; 9], b: [f64; 9]) -> [f64; 9] {
    let mut o = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            o[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum();
        }
    }
    o
}

fn inverse3(m: [f64; 9]) -> Option<[f64; 9]> {
    let [a, b, c, d, e, f, g, h, i] = m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    Some([(e * i - f * h) * k, (c * h - b * i) * k, (b * f - c * e) * k, (f * g - d * i) * k, (a * i - c * g) * k, (c * d - a * f) * k, (d * h - e * g) * k, (b * g - a * h) * k, (a * e - b * d) * k])
}

/// ガウスのブラーの段（一方向）の数: (σ, 片側の数, 間隔)。片側は 96 までで、超えるときは間隔を空ける
pub fn gauss_taps(radius_px: f64) -> (f32, f32, f32) {
    let sigma = (radius_px / 2.0).max(0.3);
    let reach = (sigma * 3.0).ceil();
    let step = (reach / 96.0).ceil().max(1.0);
    let n = (reach / step).ceil();
    (sigma as f32, n as f32, step as f32)
}

/// エフェクトの列をプログラムにする（止めたもの・文字のもの・何もしない値のものは入らない）
pub fn compile(list: &[VideoEffect], ctx: &FxContext) -> FxProgram {
    let mut b = Builder { passes: Vec::new(), cur: 0, used: 1, keep: Vec::new() };
    let u = ctx.unit;
    let (w, h) = (ctx.w as f64, ctx.h as f64);
    // 画面の中央が 0 のタイムラインの画素 → 出力の画素
    let px = |x: f64, y: f64| (w / 2.0 + x * u, h / 2.0 + y * u);
    let frame_seed = |e: &VideoEffect| {
        let s = e.get("seed") as u64;
        let s = if e.get("animate") >= 0.5 { s.wrapping_add(ctx.frame.wrapping_mul(7919)) } else { s };
        (s % 16_777_216) as f32
    };
    for e in list.iter().filter(|e| !e.off && !e.kind.is_text()) {
        let mut p = [0f32; PASS_VALUES];
        let g = |n: &str| e.get(n) as f32;
        let set_rgb = |p: &mut [f32; PASS_VALUES], at: usize, v: f64| {
            let c = rgb(v);
            p[at..at + 3].copy_from_slice(&c);
        };
        match e.kind {
            EffectKind::Invert => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                b.point(op::INVERT, p);
            }
            EffectKind::Threshold => {
                p[0] = g("threshold") / 100.0;
                p[1] = g("softness") / 100.0;
                set_rgb(&mut p, 4, e.get("dark"));
                set_rgb(&mut p, 8, e.get("light"));
                b.point(op::THRESHOLD, p);
            }
            EffectKind::Posterize => {
                p[0] = g("levels").max(2.0).round();
                b.point(op::POSTERIZE, p);
            }
            EffectKind::GradientMap => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                p[1] = if e.get("use_mid") >= 0.5 { 1.0 } else { 0.0 };
                set_rgb(&mut p, 4, e.get("dark"));
                set_rgb(&mut p, 8, e.get("mid"));
                set_rgb(&mut p, 12, e.get("light"));
                b.point(op::GRADMAP, p);
            }
            EffectKind::Fill => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                set_rgb(&mut p, 4, e.get("color"));
                b.point(op::FILL, p);
            }
            EffectKind::Noise => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                p[1] = (g("size") * u as f32).max(1.0);
                p[2] = if e.get("mono") >= 0.5 { 1.0 } else { 0.0 };
                p[3] = frame_seed(e);
                b.point(op::NOISE, p);
            }
            EffectKind::BlockNoise => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                p[1] = (g("size") * u as f32).max(1.0);
                p[2] = if e.get("mono") >= 0.5 { 1.0 } else { 0.0 };
                p[3] = frame_seed(e);
                p[4] = g("softness") / 100.0;
                b.point(op::BLOCKNOISE, p);
            }
            EffectKind::Scanlines => {
                if g("amount") <= 0.0 || g("thickness") <= 0.0 {
                    continue;
                }
                // ブラウン管の走査線: 1 本の線に映るのは絵の 1 行分だけ。線の高さの中の絵を縦に平均して 1 本の中身にし、
                // 電子ビームの形 (中心が明るく、端へなだらかに暗い) で描く。横の細かさはそのまま。
                // 太さ = 暗い所の割合 (ビームの明るさの平均は 1 - 太さ で、前の「暗い横線を重ねる」と同じ)
                p[0] = g("amount") / 100.0;
                p[1] = (g("spacing") * u as f32).max(1.0);
                p[2] = (g("thickness") / 100.0).min(1.0);
                // 流れた量（出力の画素）。線の中心が前の明るい帯の中心に来るように、太さの半分ずらす。
                // 間隔で割った余りにしておく（f32 の精度を保つ）
                let period = p[1] as f64;
                p[3] = ((e.get("scroll") * ctx.time * u - period * p[2] as f64 * 0.5).rem_euclid(period)) as f32;
                set_rgb(&mut p, 4, e.get("color"));
                b.step(op::SCANLINES, p);
            }
            EffectKind::Mask => {
                let (cx, cy) = px(e.get("x"), e.get("y"));
                p[0] = if e.get("shape") >= 0.5 { 1.0 } else { 0.0 };
                p[1] = cx as f32;
                p[2] = cy as f32;
                p[3] = (e.get("width") * u / 2.0) as f32;
                p[4] = (e.get("height") * u / 2.0) as f32;
                p[5] = g("roundness") / 100.0;
                p[6] = (e.get("feather") * u) as f32;
                p[7] = if e.get("invert") >= 0.5 { 1.0 } else { 0.0 };
                b.point(op::MASK, p);
            }
            EffectKind::Blur => {
                let r = e.get("radius") * u;
                if r < 0.25 {
                    continue;
                }
                b.gauss(r, None);
            }
            EffectKind::DirectionalBlur => {
                let len = e.get("length") * u;
                if len < 0.5 {
                    continue;
                }
                let a = e.get("angle").to_radians();
                // 一様な重み: 長さ len の線の上を平均する。片側は 96 まで
                let reach = len / 2.0;
                let step = (reach / 96.0).ceil().max(1.0);
                p[0] = a.cos() as f32;
                p[1] = a.sin() as f32;
                p[2] = 0.0;
                p[3] = (reach / step).ceil() as f32;
                p[4] = step as f32;
                p[5] = 1.0;
                b.step(op::BLUR1D, p);
            }
            EffectKind::RadialBlur => {
                if g("amount") <= 0.0 {
                    continue;
                }
                let (cx, cy) = px(e.get("x"), e.get("y"));
                p[0] = cx as f32;
                p[1] = cy as f32;
                p[2] = g("amount") / 100.0;
                b.step(op::RADIAL, p);
            }
            EffectKind::Glow => {
                let r = e.get("radius") * u;
                if g("intensity") <= 0.0 {
                    continue;
                }
                let base = b.cur;
                b.keep.push(base);
                p[0] = g("threshold") / 100.0;
                set_rgb(&mut p, 4, e.get("color"));
                b.step(op::BRIGHT, p);
                if r >= 0.25 {
                    b.gauss(r, None);
                }
                let mut q = [0f32; PASS_VALUES];
                q[0] = 0.0;
                q[1] = g("intensity") / 100.0;
                b.combine(base, q);
            }
            EffectKind::Sharpen => {
                let r = e.get("radius") * u;
                if g("amount") <= 0.0 || r < 0.25 {
                    continue;
                }
                let base = b.cur;
                b.keep.push(base);
                b.gauss(r, None);
                let mut q = [0f32; PASS_VALUES];
                q[0] = 1.0;
                q[1] = g("amount") / 100.0 * 2.0;
                b.combine(base, q);
            }
            EffectKind::LightRays => {
                if g("intensity") <= 0.0 || g("amount") <= 0.0 {
                    continue;
                }
                let base = b.cur;
                b.keep.push(base);
                p[0] = g("threshold") / 100.0;
                set_rgb(&mut p, 4, e.get("color"));
                b.step(op::BRIGHT, p);
                let (cx, cy) = px(e.get("x"), e.get("y"));
                let mut r = [0f32; PASS_VALUES];
                r[0] = cx as f32;
                r[1] = cy as f32;
                r[2] = g("amount") / 100.0;
                b.step(op::RADIAL, r);
                let mut q = [0f32; PASS_VALUES];
                q[0] = 0.0;
                q[1] = g("intensity") / 100.0;
                b.combine(base, q);
            }
            EffectKind::Transform3d => {
                let (rx, ry) = (e.get("rot_x"), e.get("rot_y"));
                if rx == 0.0 && ry == 0.0 {
                    continue;
                }
                let c = (ctx.anchor.0 + e.get("pivot_x") * u, ctx.anchor.1 + e.get("pivot_y") * u);
                let m = perspective_inverse(rx, ry, e.get("distance") * u, c);
                p[0] = warp::PROJECT;
                p[1] = 0.0;
                for (i, v) in m.iter().enumerate() {
                    p[4 + i] = *v as f32;
                }
                b.step(op::WARP, p);
            }
            EffectKind::Tile => {
                let (nx, ny) = (g("count_x").max(1.0), g("count_y").max(1.0));
                let mirror = e.get("mirror") >= 0.5;
                if nx == 1.0 && ny == 1.0 && !mirror && e.get("offset_x") == 0.0 && e.get("offset_y") == 0.0 {
                    continue;
                }
                p[0] = warp::TILE;
                p[1] = 2.0;
                p[4] = nx;
                p[5] = ny;
                p[6] = if mirror { 1.0 } else { 0.0 };
                p[7] = (e.get("offset_x") * u) as f32;
                p[8] = (e.get("offset_y") * u) as f32;
                b.step(op::WARP, p);
            }
            EffectKind::Lens => {
                if g("strength") == 0.0 {
                    continue;
                }
                p[0] = warp::LENS;
                p[1] = 0.0;
                p[4] = g("strength") / 100.0;
                b.step(op::WARP, p);
            }
            EffectKind::Ripple => {
                if g("amplitude") == 0.0 {
                    continue;
                }
                let (cx, cy) = px(e.get("x"), e.get("y"));
                p[0] = warp::RIPPLE;
                p[1] = 1.0;
                p[4] = cx as f32;
                p[5] = cy as f32;
                p[6] = (e.get("amplitude") * u) as f32;
                p[7] = (e.get("wavelength") * u).max(1.0) as f32;
                p[8] = (e.get("phase").rem_euclid(360.0)).to_radians() as f32;
                p[9] = (e.get("radius") * u) as f32;
                b.step(op::WARP, p);
            }
            EffectKind::Wave => {
                if g("amplitude") == 0.0 {
                    continue;
                }
                p[0] = warp::WAVE;
                p[1] = 1.0;
                p[4] = (e.get("amplitude") * u) as f32;
                p[5] = (e.get("wavelength") * u).max(1.0) as f32;
                p[6] = (e.get("phase").rem_euclid(360.0)).to_radians() as f32;
                b.step(op::WARP, p);
            }
            EffectKind::Mosaic => {
                let s = e.get("size") * u;
                if s <= 1.0 {
                    continue;
                }
                p[0] = warp::MOSAIC;
                p[1] = 1.0;
                p[4] = s as f32;
                b.step(op::WARP, p);
            }
            EffectKind::RgbSplit => {
                let len = e.get("length") * u;
                if len == 0.0 {
                    continue;
                }
                let a = e.get("angle").to_radians();
                p[0] = warp::RGB_SPLIT;
                p[1] = 1.0;
                p[4] = (len * a.cos()) as f32;
                p[5] = (len * a.sin()) as f32;
                b.step(op::WARP, p);
            }
            EffectKind::Edges => {
                if g("amount") <= 0.0 {
                    continue;
                }
                p[0] = g("amount") / 100.0;
                p[1] = if e.get("invert") >= 0.5 { 1.0 } else { 0.0 };
                p[2] = if e.get("mono") >= 0.5 { 1.0 } else { 0.0 };
                b.step(op::EDGES, p);
            }
            EffectKind::Outline => {
                if g("opacity") <= 0.0 || (g("border") <= 0.0 && g("feather") <= 0.0) {
                    continue;
                }
                // 線の濃さは、輪郭からの距離が太さの所で半分。ぼかしの幅（少なくとも 1 画素）で滑らかに消える
                let soft = (e.get("feather") * u).clamp(1.0, OUTLINE_REACH);
                let width = (e.get("border") * u).min(OUTLINE_REACH - soft / 2.0);
                let layer = ctx.opacity.clamp(1e-4, 1.0);
                p[0] = (g("threshold") / 100.0).clamp(0.002, 0.998);
                p[1] = (1.0 / layer) as f32;
                p[2] = width as f32;
                p[3] = soft as f32;
                set_rgb(&mut p, 4, e.get("color"));
                p[7] = (e.get("opacity") / 100.0 * layer) as f32;
                let base = b.cur;
                b.keep.push(base);
                b.step(op::OUTLINE_SEED, p);
                // 輪郭の点を、遠くの画素から順に間隔を半分にしながら伝える（ジャンプフラッディング）。画素ごとの手間が太さの対数で済む。
                // 先に 1 画素で伝えておくと、近い点の取り違えが減る
                let mut n = 1u32;
                while n as f64 <= width + soft / 2.0 + 2.0 {
                    n *= 2;
                }
                let halves = std::iter::successors(Some(n / 2), |n| Some(n / 2)).take_while(|n| *n > 0);
                for s in std::iter::once(1).chain(halves) {
                    let mut q = [0f32; PASS_VALUES];
                    q[0] = s as f32;
                    b.step(op::OUTLINE_STEP, q);
                }
                b.merge(op::OUTLINE_DRAW, base, p);
            }
            EffectKind::TextAnimate | EffectKind::TextPath | EffectKind::TextKaraoke | EffectKind::TextGradient | EffectKind::TextBorder | EffectKind::TextBackdrop | EffectKind::TextShow => {}
        }
    }
    FxProgram { passes: b.passes, result: b.cur, buffers: b.used }
}

/// プログラムを組み立てる（作業の画像の番号を割り当てる）
struct Builder {
    passes: Vec<Pass>,
    cur: u8,
    used: u8,
    /// 途中で書きつぶしてはいけない画像（グローなどの元の絵）
    keep: Vec<u8>,
}

impl Builder {
    /// `keep` 以外の空いている画像
    fn free(&mut self, keep: &[u8]) -> u8 {
        let i = (0..8u8).find(|i| !keep.contains(i) && !self.keep.contains(i)).unwrap_or(7);
        self.used = self.used.max(i + 1);
        i
    }

    /// 今の絵を読む段（読む画像と書く画像は別に）
    fn step(&mut self, op: u32, p: [f32; PASS_VALUES]) {
        let out = self.free(&[self.cur]);
        self.passes.push(Pass { op, a: self.cur, b: self.cur, out, p });
        self.cur = out;
    }

    /// 1 画素ずつの段（GPU では読む画像と書く画像を分けるので、ほかの段と同じ）
    fn point(&mut self, op: u32, p: [f32; PASS_VALUES]) {
        self.step(op, p);
    }

    /// ガウスのブラー（横と縦の 2 段）
    fn gauss(&mut self, r: f64, _dir: Option<f64>) {
        let (sigma, n, step) = gauss_taps(r);
        for (dx, dy) in [(1.0, 0.0), (0.0, 1.0)] {
            let mut p = [0f32; PASS_VALUES];
            p[0] = dx;
            p[1] = dy;
            p[2] = sigma;
            p[3] = n;
            p[4] = step;
            p[5] = 0.0;
            self.step(op::BLUR1D, p);
        }
    }

    /// 今の絵と `base` の絵を合わせる
    fn combine(&mut self, base: u8, p: [f32; PASS_VALUES]) {
        self.merge(op::COMBINE, base, p);
    }

    /// 取っておいた `base` の絵（a）と今の絵（b）を読む段
    fn merge(&mut self, op: u32, base: u8, p: [f32; PASS_VALUES]) {
        self.keep.retain(|k| *k != base);
        let out = self.free(&[self.cur, base]);
        self.passes.push(Pass { op, a: base, b: self.cur, out, p });
        self.cur = out;
    }
}

/// 雑音のハッシュ（GPU の `hash_u` と同じ）
#[inline(always)]
pub fn hash_u(x: u32) -> u32 {
    let v = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((v >> ((v >> 28) + 4)) ^ v).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

/// 幅 `b` (> 0) のますに分けたとき、`a` が入るますの番号（ノイズの粒・モザイク・走査線など。GPU の `cell_of` と同じ）。
/// ちょうど割り切れる所では、GPU によって割り算の答えが最後の桁で違い（Radeon など）、1 つ手前のますになることがあるので、
/// ごく近くまで来ていれば、割り切れたものとする
#[inline(always)]
pub fn cell_of(a: f32, b: f32) -> f32 {
    cell_at(a / b)
}

#[inline(always)]
fn cell_at(q: f32) -> f32 {
    (q + q.abs() * 5.0e-7).floor()
}

/// 雑音（-0.5〜0.5。GPU の `noise` と同じ）
#[inline(always)]
pub fn noise(x: i32, y: i32, s: u32) -> f32 {
    let h = hash_u((x as u32) ^ hash_u((y as u32) ^ hash_u(s)));
    (h >> 8) as f32 / 16_777_216.0 - 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 割り算の答えが最後の桁で違っても（GPU によって違う）、同じますになる
    #[test]
    fn cells_do_not_depend_on_the_last_bit_of_a_division() {
        let mut moved = 0;
        for b in [0.5f32, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 3.3, 4.75, 7.5, 9.1, 10.0, 16.0, 33.3, 41.0, 49.0] {
            for a in (-2048..8192).filter(|x| *x != 0).map(|x| x as f32 * 0.5) {
                let q = a / b;
                for off in [-2, -1, 1, 2] {
                    let r = f32::from_bits(q.to_bits().wrapping_add_signed(off));
                    assert_eq!(cell_at(r), cell_of(a, b), "{a} / {b} ({off})");
                    moved += (r.floor() != q.floor()) as u32;
                }
            }
        }
        assert!(moved > 1000, "切り捨てるだけだと違うものを、試していない");
        assert_eq!([0.0, 2.9, 3.0, -0.1, -3.0, -3.1].map(|a| cell_of(a, 3.0)), [0.0, 0.0, 1.0, -1.0, -1.0, -2.0]);
    }

    #[test]
    fn serde_round_trip_with_colors() {
        let mut e = VideoEffect::new(EffectKind::GradientMap, 3);
        e.set("dark", crate::keyframe::pack_rgba([10, 20, 30, 255]));
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"#0A141E\""), "{s}");
        assert!(s.contains("\"gradient_map\""));
        let back: VideoEffect = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);
        // 値を省いたものは既定の値
        let e2: VideoEffect = serde_json::from_str(r#"{"id":1,"kind":"blur"}"#).unwrap();
        assert_eq!(e2.get("radius"), 10.0);
        assert!(serde_json::from_str::<VideoEffect>(r#"{"id":1,"kind":"nope"}"#).is_err());
    }

    #[test]
    fn kinds_use_known_keys() {
        for k in KINDS {
            for (n, v) in k.values {
                let s = key_spec(n).unwrap_or_else(|| panic!("{} の {n}", k.key));
                assert!(*v >= s.lo && *v <= s.hi, "{} の {n} の既定 {v}", k.key);
            }
            assert_eq!(EffectKind::from_key(k.key), Some(k.kind));
        }
        assert!(KEYS.len() < 256);
    }

    #[test]
    fn ui_timing_follows_edit_extended() {
        // 編集拡張がオフ: 進め方は「クリップの長さに合わせる」。オン: 「キーフレーム」。種類の既定の値 (読み込みに使う) は変えない
        for k in [EffectKind::TextAnimate, EffectKind::TextKaraoke] {
            assert_eq!(VideoEffect::new_for_ui(k, 1, false).get("timing"), 1.0);
            assert_eq!(VideoEffect::new_for_ui(k, 1, true).get("timing"), 0.0);
            assert_eq!(VideoEffect::new(k, 1).get("timing"), 0.0);
        }
        // 進め方のない種類はそのまま
        assert!(!VideoEffect::new_for_ui(EffectKind::Blur, 1, false).values.contains_key("timing"));
        // 文字の出し方・消し方は、どちらでも「クリップの長さに合わせる」
        assert!([false, true].iter().all(|x| VideoEffect::new_for_ui(EffectKind::TextShow, 1, *x).get("timing") == 1.0));
    }

    /// 自作の文字の出し方・消し方: 保存と読み直しで残り、どのまとまりも描いた速さで動く長さになる
    #[test]
    fn own_shows_are_kept_and_timed() {
        let own = Name::new("an7");
        let e = VideoEffect::own_show(own, 1.0, 1, 3);
        assert_eq!((e.get("in_secs"), e.get("out_secs"), e.get("spread"), e.get("show_in"), e.invalid()), (1.0, 1.0, 70.0, 0.0, None));
        // 4 文字: 0.3 ずつずらす。40 文字: 重なりを増やして、2.5 倍まで
        let (few, many) = (VideoEffect::own_show(own, 1.0, 4, 3), VideoEffect::own_show(own, 1.0, 40, 3));
        assert_eq!((few.get("in_secs"), few.get("spread"), many.get("in_secs"), many.get("spread")), (1.9, 70.0, 2.5, 96.2));
        let mut one = few.clone();
        one.own[1] = None;
        let v = serde_json::to_value(&one).unwrap();
        assert_eq!((v["own_in"].as_str(), v.get("own_out")), (Some("an7"), None));
        assert_eq!(serde_json::from_value::<VideoEffect>(v).unwrap(), one);
        // ほかの種類では読まない
        let b: VideoEffect = serde_json::from_str(r#"{"id":1,"kind":"blur","own_in":"an1"}"#).unwrap();
        assert_eq!(b.own, [None; 2]);
    }

    /// 文字の出し方・消し方: 選択肢の名前と種類の一覧がそろっている。付けたときの値は範囲の中
    #[test]
    fn text_shows_match_choices() {
        for name in ["show_in", "show_out"] {
            let ValueKind::Choice(items) = key_spec(name).unwrap().kind else { panic!("{name}") };
            assert_eq!(items[0], "なし");
            assert_eq!(items[1..], TEXT_SHOWS.iter().map(|s| s.label).collect::<Vec<_>>());
        }
        for (i, s) in TEXT_SHOWS.iter().enumerate() {
            let e = VideoEffect::text_show(i, 3);
            assert_eq!((e.get("show_in"), e.get("show_out"), e.get("in_secs"), e.get("out_secs")), (i as f64 + 1.0, i as f64 + 1.0, s.in_secs, s.out_secs));
            assert!(e.invalid().is_none(), "{}", s.id);
            assert_eq!(TEXT_SHOWS.iter().filter(|x| x.id == s.id).count(), 1, "{}", s.id);
        }
    }

    #[test]
    fn compile_allocates_buffers() {
        let ctx = FxContext { w: 100, h: 50, unit: 0.5, frame: 3, time: 0.1, anchor: (50.0, 25.0), opacity: 0.5 };
        let list = vec![VideoEffect::new(EffectKind::Glow, 1), VideoEffect::new(EffectKind::Invert, 2), VideoEffect { off: true, ..VideoEffect::new(EffectKind::Blur, 3) }];
        let p = compile(&list, &ctx);
        // グロー: 明るい所 → 横 → 縦 → 合わせる、反転
        assert_eq!(p.passes.iter().map(|x| x.op).collect::<Vec<_>>(), vec![op::BRIGHT, op::BLUR1D, op::BLUR1D, op::COMBINE, op::INVERT]);
        for x in &p.passes {
            assert_ne!(x.out, x.a);
            assert_ne!(x.out, x.b);
        }
        // 合わせる段は元の絵（0 番）を読み、それまでの段は 0 番を書きつぶさない
        assert_eq!(p.passes[3].a, 0);
        assert!(p.passes[..3].iter().all(|x| x.out != 0), "{:?}", p.passes.iter().map(|x| (x.a, x.out)).collect::<Vec<_>>());
        for k in [EffectKind::Sharpen, EffectKind::LightRays] {
            let q = compile(&[VideoEffect::new(EffectKind::Invert, 1), VideoEffect::new(k, 2)], &ctx);
            let base = q.passes[0].out;
            let last = q.passes.last().unwrap();
            assert_eq!(last.a, base);
            assert!(q.passes[1..q.passes.len() - 1].iter().all(|x| x.out != base), "{k:?}");
        }
        assert_eq!(p.result, p.passes[4].out);
        assert!(p.buffers <= 4);
        // 縁取り: 太さ 20 px は 10 画素。届く距離 (10 + 0.5 + 2) より大きい 16 の半分から
        let mut line = VideoEffect::new(EffectKind::Outline, 1);
        line.set("border", 20.0);
        let q = compile(&[VideoEffect::new(EffectKind::Invert, 2), line.clone()], &ctx);
        let base = q.passes[0].out;
        let steps: Vec<f32> = q.passes.iter().filter(|x| x.op == op::OUTLINE_STEP).map(|x| x.p[0]).collect();
        assert_eq!(steps, [1.0, 8.0, 4.0, 2.0, 1.0]);
        assert_eq!((q.passes[1].op, q.passes[1].a), (op::OUTLINE_SEED, base));
        let last = q.passes.last().unwrap();
        assert_eq!((last.op, last.a, last.p[2], last.p[3]), (op::OUTLINE_DRAW, base, 10.0, 1.0));
        // クリップの不透明度 50%: 形はそれで割って見て、線にはそれを掛ける
        assert_eq!((last.p[1], last.p[7]), (2.0, 0.5));
        assert!(q.passes[1..q.passes.len() - 1].iter().all(|x| x.out != base && x.out != x.a));
        assert!(q.buffers <= 4);
        for (name, v) in [("border", 0.0), ("opacity", 0.0)] {
            let mut none = line.clone();
            none.set(name, v);
            assert!(compile(&[none], &ctx).is_empty(), "{name}");
        }
        // とても太い線・大きいぼかしでも、段の数は少し
        line.set("border", 1000.0);
        line.set("feather", 10_000.0);
        assert!(compile(&[line], &FxContext { unit: 8.0, ..ctx.clone() }).passes.len() < 20);
        // 半径はタイムラインの画素 × unit
        let (s, _, _) = gauss_taps(20.0 * 0.5);
        assert_eq!(p.passes[1].p[2], s);
        assert!(compile(&[VideoEffect::new(EffectKind::TextAnimate, 1)], &ctx).is_empty());
    }

    /// 真横を向く角度では何も描かない (元の絵を出すと、回す動きの途中で 1 フレームだけ光って見える)
    #[test]
    fn perspective_edge_on_is_empty() {
        for (x, y) in [(90.0, 0.0), (-90.0, 0.0), (270.0, 0.0), (0.0, 90.0), (0.0, -90.0), (0.0, 270.0), (90.0, 90.0), (30.0, 90.0)] {
            assert_eq!(perspective_inverse(x, y, 1000.0, (50.0, 50.0)), [0.0; 9], "{x} {y}");
        }
        assert_ne!(perspective_inverse(89.9, 0.0, 1000.0, (50.0, 50.0)), [0.0; 9]);
        assert_ne!(perspective_inverse(180.0, 0.0, 1000.0, (50.0, 50.0)), [0.0; 9]);
    }

    #[test]
    fn perspective_identity_and_flip() {
        let m = perspective_inverse(0.0, 0.0, 1000.0, (50.0, 50.0));
        for (a, b) in m.iter().zip([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]) {
            assert!((a - b).abs() < 1e-9);
        }
        // 横軸で 60 度: 中心の行はそのまま、上下は縮む
        let m = perspective_inverse(60.0, 0.0, 1e9, (0.0, 0.0));
        let map = |x: f64, y: f64| {
            let w = m[6] * x + m[7] * y + m[8];
            ((m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w)
        };
        let (u, v) = map(10.0, 5.0);
        assert!((u - 10.0).abs() < 1e-6 && (v - 10.0).abs() < 1e-6, "{u} {v}");
    }

    #[test]
    fn keyframes_follow_effect_ids() {
        use crate::command::{Command, Editor};
        use crate::keyframe::{Keyframe, Param};
        use crate::{ClipSource, Project, Rational, SequenceSettings, TextStyle, TrackKind};
        let st = SequenceSettings { edit_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let src = ClipSource::Text { text: "abc".into(), style: TextStyle::default() };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap().created[0].clone();
        let list = vec![VideoEffect::new(EffectKind::Blur, 0), VideoEffect::new(EffectKind::TextAnimate, 0)];
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: list }).unwrap();
        let clip = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks[0].clips[0].clone();
        let ids: Vec<u32> = clip(&ed).effects.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![1, 2]);
        let p = Param::Fx(1, key_index("radius").unwrap());
        assert_eq!(p.key(), "fx1.radius");
        assert_eq!(Param::from_key("fx1.radius"), Some(p));
        let k = |t: i64, v: f64| Keyframe::new(Rational::integer(t), v);
        ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: p, keyframes: vec![k(0, 0.0), k(2, 40.0)] }).unwrap();
        let fx = clip(&ed).effects_at(1.0);
        assert_eq!(fx[0].get("radius"), 20.0);
        // 保存形式を通っても同じ
        let json = serde_json::to_string(&ed.project).unwrap();
        assert!(json.contains("\"fx1.radius\""), "{json}");
        let back: crate::Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.sequence(&s).unwrap().tracks[0].clips[0], clip(&ed));
        // ないエフェクトの値・エフェクトにない値は断る
        assert!(ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::Fx(9, 0), keyframes: vec![k(0, 1.0)] }).is_err());
        assert!(ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::Fx(1, key_index("levels").unwrap()), keyframes: vec![k(0, 3.0)] }).is_err());
        // 並べ替えてもキーフレームは付いたまま、外すと消える
        let mut l = clip(&ed).effects;
        l.reverse();
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: l }).unwrap();
        assert!(clip(&ed).keyframes.contains_key(&p));
        let l: Vec<VideoEffect> = clip(&ed).effects.into_iter().filter(|e| e.id != 1).collect();
        ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: l }).unwrap();
        assert!(!clip(&ed).keyframes.contains_key(&p));
        ed.apply(Command::SetClipBlend { timeline_id: s.clone(), clip_id: c.clone(), blend: BlendMode::Multiply }).unwrap();
        assert_eq!(clip(&ed).blend, BlendMode::Multiply);
        // 文字のエフェクトは文字のクリップだけ（素材のクリップがないので、値の範囲の確かめ）
        let mut bad = VideoEffect::new(EffectKind::Blur, 5);
        bad.set("radius", -1.0);
        assert!(ed.apply(Command::SetClipEffects { timeline_id: s.clone(), clip_id: c.clone(), effects: vec![bad] }).is_err());
    }

    #[test]
    fn blend_formulas() {
        // 不透明どうし: 差・乗算
        let d = [0.8, 0.2, 0.5, 1.0];
        let s = [0.5, 0.5, 0.5, 1.0];
        let o = blend_px(BlendMode::Difference.code(), d, s);
        assert!((o[0] - 0.3).abs() < 1e-6 && (o[1] - 0.3).abs() < 1e-6 && o[3] == 1.0);
        let o = blend_px(BlendMode::Multiply.code(), d, s);
        assert!((o[0] - 0.4).abs() < 1e-6);
        // 通常は over
        let o = blend_px(0, d, [0.25, 0.0, 0.0, 0.5]);
        assert!((o[0] - (0.25 + 0.4)).abs() < 1e-6);
        // 下が透明なら上の色のまま
        let o = blend_px(BlendMode::Multiply.code(), [0.0; 4], s);
        assert_eq!(o, s);
    }

    /// A83: HDR のタイムラインの SDR の白 (PQ 0.58) を 1 として計算する。白の乗算・スクリーンは SDR と同じ働きで、
    /// 白より明るい所はスクリーン・オーバーレイで暗くならない
    #[test]
    fn blend_uses_sdr_white() {
        let w = 0.5807;
        let (mul, scr, ovl) = (BlendMode::Multiply.code(), BlendMode::Screen.code(), BlendMode::Overlay.code());
        for b in [0.1f32, 0.3, 0.5807, 0.8] {
            assert!((blend1w(mul, b, w, w) - b).abs() < 1e-6, "白の乗算は何もしない ({b})");
            assert!((blend1w(scr, b, 0.0, w) - b).abs() < 1e-6, "黒のスクリーンは何もしない ({b})");
            assert!(blend1w(scr, b, w, w) >= w - 1e-6, "白のスクリーンは白以上 ({b})");
            assert!(blend1w(ovl, b, 0.8, w) >= b * 0.999 || b < w, "白より明るい下地はオーバーレイで暗くならない ({b})");
        }
        // SDR (白 1) は今までの式と同じ
        for (b, s) in [(0.2f32, 0.7f32), (0.6, 0.4), (0.9, 0.95)] {
            for code in 0..8 {
                assert!((blend1w(code, b, s, 1.0) - blend1(code, b, s)).abs() < 1e-6);
            }
        }
    }
}

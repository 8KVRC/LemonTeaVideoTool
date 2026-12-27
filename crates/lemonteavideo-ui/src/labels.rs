//! GUI の表記ルール。
//!
//! 解像度: プログレッシブの「p」は付けない。1080 以上は K で表す。
//! インターレースの素材だけは、走査線の数に「i」を付ける（480i・576i・1080i。K にはしない。`footage_label`）。
//! 1080 = 2K、1440 = 2.5K、2160 = 4K、2880 = 5K、4320 = 8K、5760 = 10K、6912 = 12K、8640 = 16K、17280 = 32K。1080 未満は数字だけ（480、720）。
//! 呼び名の表は core の `sizes`（読み込みを止める理由の文など、画面のないクレートでも使う）。

use lemonteavideo_core::Rational;

/// 解像度の呼び名（短い辺で判断）。標準的でない大きさは `幅x高さ`。
pub fn resolution_label(w: u32, h: u32) -> String {
    lemonteavideo_core::sizes::size_name(w, h).map_or_else(|| format!("{w}x{h}"), Into::into)
}

/// 呼び名と画素数（例: `4K (3840x2160)`）。呼び名がない大きさは画素数だけ。
pub fn resolution_detail(w: u32, h: u32) -> String {
    let l = resolution_label(w, h);
    if l.contains('x') { l } else { format!("{l} ({w}x{h})") }
}

/// 素材の映像の呼び名。インターレースの素材は、走査線の数（回す前の高さ）に「i」を付ける（例: `480i`・`1080i`）。ほかは `resolution_label` と同じ
pub fn footage_label(w: u32, h: u32, interlaced: bool) -> String {
    match h {
        _ if !interlaced => resolution_label(w, h),
        // 486 本は、480i の上下に余りの付いた業務用の形
        486 => "480i".into(),
        // アナログハイビジョンの世代
        1034..=1036 => "1035i".into(),
        240 | 288 | 480 | 576 | 720 | 1080 => format!("{h}i"),
        _ => format!("{w}x{h}i"),
    }
}

/// `footage_label` と画素数（例: `480i (720x480)`）
pub fn footage_detail(w: u32, h: u32, interlaced: bool) -> String {
    let l = footage_label(w, h, interlaced);
    if l.contains('x') { l } else { format!("{l} ({w}x{h})") }
}

/// フレームレートの小数の表記（小数 3 桁まで、末尾の 0 は省く。例: `29.97`・`23.976`・`12.5`・`60`）
pub fn fps_decimal(r: Rational) -> String {
    if r.den() == 1 {
        return r.num().to_string();
    }
    let mut v = format!("{:.3}", r.as_f64());
    while v.ends_with('0') {
        v.pop();
    }
    if v.ends_with('.') {
        v.pop();
    }
    v
}

/// NTSC のフレームレートの分数の表記（`30/1.001`）。NTSC でなければ None
pub fn fps_fraction(r: Rational) -> Option<String> {
    lemonteavideo_core::time::ntsc_base(r).map(|n| format!("{n}/1.001"))
}

/// フレームレートの表記（例: `30 fps`、`29.97 fps (30/1.001)`）。
/// 整数でないものは小数 3 桁まで (末尾の 0 は省く)。n/1.001 (NTSC) は分数を添える
pub fn fps_label(r: Rational) -> String {
    match fps_fraction(r) {
        Some(f) => format!("{} fps ({f})", fps_decimal(r)),
        None => format!("{} fps", fps_decimal(r)),
    }
}

/// 一覧から選べるフレームレート（タイムライン設定・書き出し・変換で共通）
pub fn fps_presets() -> [Rational; 12] {
    [
        Rational::new(24000, 1001),
        Rational::integer(24),
        Rational::integer(25),
        Rational::new(30000, 1001),
        Rational::integer(30),
        Rational::new(48000, 1001),
        Rational::integer(48),
        Rational::integer(50),
        Rational::new(60000, 1001),
        Rational::integer(60),
        Rational::new(120000, 1001),
        Rational::integer(120),
    ]
}

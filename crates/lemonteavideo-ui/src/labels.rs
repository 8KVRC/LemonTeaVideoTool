//! GUI の表記ルール。
//!
//! 解像度: プログレッシブの「p」は付けない（インターレースは扱わないため）。1080 以上は K で表す。
//! 1080 = 2K、1440 = 2.5K、2160 = 4K、2880 = 5K、4320 = 8K、8640 = 16K、17280 = 32K。1080 未満は数字だけ（480、720）。

use lemonteavideo_core::Rational;

/// 解像度の呼び名（短い辺で判断）。標準的でない大きさは `幅x高さ`。
pub fn resolution_label(w: u32, h: u32) -> String {
    let short = w.min(h);
    match short {
        17280 => "32K".into(),
        8640 => "16K".into(),
        4320 => "8K".into(),
        2880 => "5K".into(),
        2160 => "4K".into(),
        1440 => "2.5K".into(),
        1080 => "2K".into(),
        240 | 360 | 480 | 540 | 576 | 720 | 900 => short.to_string(),
        _ => format!("{w}x{h}"),
    }
}

/// 呼び名と画素数（例: `4K (3840x2160)`）。呼び名がない大きさは画素数だけ。
pub fn resolution_detail(w: u32, h: u32) -> String {
    let l = resolution_label(w, h);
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

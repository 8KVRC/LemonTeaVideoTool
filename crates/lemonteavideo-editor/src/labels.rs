//! GUI の表記 (動画編集だけのもの。解像度とフレームレートの表記は `lemonteavideo_ui::labels`)。

pub use lemonteavideo_ui::labels::*;

/// フレームレートの入力欄のはじめの文字。整数はその数、NTSC は `30/1.001`、そのほかは `分子/分母`
pub fn fps_text(r: lemonteavideo_core::Rational) -> String {
    match fps_fraction(r) {
        Some(f) => f,
        None if r.den() == 1 => r.num().to_string(),
        None => format!("{}/{}", r.num(), r.den()),
    }
}

/// 入力できるフレームレートの範囲
pub const FPS_RANGE: (i64, i64) = (1, 1000);

/// 「12.5」「30」「1.001」のような負でない数を (分子, 10 の累乗の分母) に。小数は 9 桁まで
fn parse_decimal(t: &str) -> Option<(i128, i128)> {
    let (int, frac) = match t.split_once('.') {
        Some((i, f)) => (i, f),
        None => (t, ""),
    };
    if int.is_empty() && frac.is_empty() || frac.len() > 9 || int.len() > 12 {
        return None;
    }
    if !int.chars().chain(frac.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let den = 10i128.pow(frac.len() as u32);
    let num: i128 = format!("{int}{frac}").parse().ok()?;
    Some((num, den))
}

/// フレームレートの直接入力を有理数に。整数 (60)・小数 (29.97・12.5)・分数 (30000/1001・30/1.001) を受ける
/// (後ろの「fps」と全角の数字・記号も)。小数はその値のまま (29.97 は 2997/100。NTSC なら `ntsc_hint` で分数を勧める)。
/// 1〜1000 fps の外・読めないものは理由を返す
pub fn parse_fps(text: &str) -> Result<lemonteavideo_core::Rational, String> {
    use lemonteavideo_core::Rational;
    // 全角を半角に
    let t: String = text
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap(),
            'ｆ' => 'f',
            'ｐ' => 'p',
            'ｓ' => 's',
            'Ｆ' => 'F',
            'Ｐ' => 'P',
            'Ｓ' => 'S',
            '．' => '.',
            '／' => '/',
            '　' => ' ',
            c => c,
        })
        .collect();
    let t = t.trim();
    let t = t.strip_suffix("fps").or_else(|| t.strip_suffix("FPS")).unwrap_or(t).trim();
    let (lo, hi) = FPS_RANGE;
    if t.is_empty() {
        return Err(tf!("フレームレートを入れてください ({lo}〜{hi}。例: 60、29.97、30/1.001)"));
    }
    let bad = || tf!("「{}」はフレームレートとして読めません (整数・小数・分数で入れてください。例: 60、12.5、30/1.001)", text.trim());
    let (n, d) = match t.split_once('/') {
        None => parse_decimal(t).ok_or_else(bad)?,
        Some((a, b)) => {
            let ((an, ad), (bn, bd)) = (parse_decimal(a.trim()).ok_or_else(bad)?, parse_decimal(b.trim()).ok_or_else(bad)?);
            if bn == 0 {
                return Err(tr!("分数の分母が 0 です").into());
            }
            (an * bd, ad * bn)
        }
    };
    let g = {
        let (mut x, mut y) = (n.abs(), d.abs());
        while y != 0 {
            (x, y) = (y, x % y);
        }
        x.max(1)
    };
    let (n, d) = (n / g, d / g);
    if n < lo as i128 * d || n > hi as i128 * d {
        return Err(tf!("フレームレートは {lo}〜{hi} fps にしてください"));
    }
    if n > i64::MAX as i128 || d > 1_000_000_000 {
        return Err(bad());
    }
    Ok(Rational::new(n as i64, d as i64))
}

/// NTSC のフレームレートを小数で入れたとき (29.97・23.976・59.94 など、近い値も) に勧める分数。正しい分数・整数なら None
pub fn ntsc_hint(r: lemonteavideo_core::Rational) -> Option<lemonteavideo_core::Rational> {
    lemonteavideo_core::time::near_ntsc(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// フレームレートの直接入力: 整数・小数・分数 (fps 付き・全角も)。範囲の外・読めないものは理由を返す
    #[test]
    fn fps_input() {
        use lemonteavideo_core::Rational;
        let ok = |s: &str| parse_fps(s).unwrap();
        assert_eq!(ok("60"), Rational::integer(60));
        assert_eq!(ok(" 24 fps "), Rational::integer(24));
        assert_eq!(ok("１２０ｆｐｓ"), Rational::integer(120));
        assert_eq!(ok("1"), Rational::integer(1));
        assert_eq!(ok("1000"), Rational::integer(1000));
        assert_eq!(ok("048"), Rational::integer(48));
        assert_eq!(ok("30.0"), Rational::integer(30));
        assert_eq!(ok("12.5"), Rational::new(25, 2));
        assert_eq!(ok("29.97"), Rational::new(2997, 100));
        assert_eq!(ok("30000/1001"), Rational::new(30000, 1001));
        assert_eq!(ok("30/1.001"), Rational::new(30000, 1001));
        assert_eq!(ok("１２０／１．００１"), Rational::new(120000, 1001));
        assert_eq!(ok("24 / 1.001 fps"), Rational::new(24000, 1001));
        assert_eq!(ok("1.5"), Rational::new(3, 2));
        for bad in ["", "fps", "abc", "0", "-30", "1001", "1e2", "30/0", "30/", "/1001", "1.2.3", "99999999999999999999", "0.5", "29,97"] {
            assert!(parse_fps(bad).is_err(), "{bad:?}");
        }
    }

    /// NTSC を小数で入れたときの勧め
    #[test]
    fn ntsc_hints() {
        use lemonteavideo_core::Rational;
        for (s, n) in [("29.97", 30), ("23.976", 24), ("23.98", 24), ("47.952", 48), ("59.94", 60), ("119.88", 120), ("29.970", 30)] {
            assert_eq!(ntsc_hint(parse_fps(s).unwrap()), Some(Rational::new(n * 1000, 1001)), "{s}");
        }
        for s in ["30", "30/1.001", "25", "12.5", "29.9"] {
            assert_eq!(ntsc_hint(parse_fps(s).unwrap()), None, "{s}");
        }
    }

    /// 入力欄のはじめの文字は同じ値に戻る
    #[test]
    fn fps_text_round_trip() {
        use lemonteavideo_core::Rational;
        for r in [Rational::integer(24), Rational::integer(1000), Rational::new(30000, 1001), Rational::new(24000, 1001), Rational::new(25, 2), Rational::new(2997, 100)] {
            assert_eq!(parse_fps(&fps_text(r)).unwrap(), r);
        }
        assert_eq!(fps_text(Rational::new(60000, 1001)), "60/1.001");
    }

    #[test]
    fn labels() {
        assert_eq!(resolution_label(30720, 17280), "32K");
        assert_eq!(resolution_label(15360, 8640), "16K");
        assert_eq!(resolution_label(7680, 4320), "8K");
        assert_eq!(resolution_label(3840, 2160), "4K");
        assert_eq!(resolution_label(2560, 1440), "2.5K");
        assert_eq!(resolution_label(1920, 1080), "2K");
        assert_eq!(resolution_label(1280, 720), "720");
        assert_eq!(resolution_label(854, 480), "480");
        assert_eq!((resolution_label(10240, 5760).as_str(), resolution_label(12288, 6912).as_str(), resolution_detail(12288, 6912).as_str()), ("10K", "12K", "12K (12288x6912)"));
        // 縦長でも短い辺で判断
        assert_eq!(resolution_label(1080, 1920), "2K");
        assert_eq!(resolution_label(480, 270), "480x270");
        assert_eq!(resolution_detail(3840, 2160), "4K (3840x2160)");
        assert_eq!(resolution_detail(480, 270), "480x270");
        // インターレースの素材だけは、走査線の数に「i」。1080 も K にしない
        for (w, h, want) in [(720, 480, "480i"), (720, 486, "480i"), (720, 576, "576i"), (1440, 1080, "1080i"), (1920, 1080, "1080i"), (1920, 1035, "1035i"), (1920, 1036, "1035i"), (640, 400, "640x400i")] {
            assert_eq!((footage_label(w, h, true).as_str(), footage_label(w, h, false)), (want, resolution_label(w, h)));
        }
        assert_eq!((footage_detail(720, 480, true).as_str(), footage_detail(720, 480, false).as_str()), ("480i (720x480)", "480 (720x480)"));
        assert_eq!(footage_detail(640, 400, true), "640x400i");
    }
}

/// 主な形式が H.265 の版か（説明ですすめる形式が変わる）
const HEVC: bool = lemonteavideo_core::edition::HEVC;

/// 色差の間引きの説明（タイムライン設定・書き出しの選択肢の説明）
pub fn chroma_hint(c: lemonteavideo_core::Chroma) -> &'static str {
    match c {
        lemonteavideo_core::Chroma::Yuv420 => tr!("一般的な配信・再生向け"),
        lemonteavideo_core::Chroma::Yuv422 if !HEVC => tr!("色の横方向の精細さを残す (業務用カメラの 4:2:2 素材・放送や編集の受け渡し用)。ProRes か FFV1 (master) 推奨"),
        lemonteavideo_core::Chroma::Yuv422 => tr!("色の横方向の精細さを残す (業務用カメラの 4:2:2 素材・放送や編集の受け渡し用)。HEVC (master) 推奨。GPU でのエンコードは RTX 50 シリーズ以降など一部の GPU だけです (使えないときは、ほかのエンコーダーで 4:2:0 に間引いて書き出します)"),
        lemonteavideo_core::Chroma::Yuv444 if !HEVC => tr!("色の精細さをすべて残す (I444 素材・色の再調整用)。ProRes 4444 か FFV1 (master) 推奨"),
        lemonteavideo_core::Chroma::Yuv444 => tr!("色の精細さをすべて残す (I444 素材・色の再調整用)。HEVC (master) 推奨"),
    }
}

/// HDR を 8 ビットにしたときの注意（タイムライン設定・書き出し）
pub const HDR_8BIT_NOTE: &str = nt!("HDR を 8 bpc で書き出すと、暗い所や空に段が出ます (10 bpc を勧めます)");

/// ビット深度の説明（タイムライン設定・書き出しの選択肢の説明）
pub fn depth_hint(d: lemonteavideo_core::BitDepth) -> &'static str {
    match d {
        lemonteavideo_core::BitDepth::Eight => tr!("一般的な配信・再生向け"),
        lemonteavideo_core::BitDepth::Ten if !HEVC => tr!("10 bpc 以上の素材を 10 bpc のまま読み、10 bpc で書き出す (階調の段差が出にくい。HDR・色の再調整用)。ProRes か FFV1 (master) 推奨"),
        lemonteavideo_core::BitDepth::Ten => tr!("10 bpc 以上の素材を 10 bpc のまま読み、10 bpc で書き出す (階調の段差が出にくい。HDR・色の再調整用)。HEVC (master) 推奨。H.264 の GPU でのエンコードは RTX 50 シリーズ以降など一部の GPU だけです (使えないときは、ほかのエンコーダーで書き出します)"),
    }
}

/// タイムライン設定の「色拡張」の説明（オフ / オン）
pub fn color_extended_hint(on: bool) -> &'static str {
    if on {
        tr!("映像の内部処理は必ず 32-bit float (RGBA32F) にします。GPU が対応していなければ CPU で合成します")
    } else {
        tr!("色を変えるエフェクト (色補正、クロマキーのスピル除去など) は使えません (エフェクトの一覧にも出ません)")
    }
}

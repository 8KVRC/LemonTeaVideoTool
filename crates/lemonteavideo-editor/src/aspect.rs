//! タイムライン設定の「比率」: 16:9 の大きさ（基準）から各比率の解像度を決める。
//!
//! - 16:9 より横長の比率は幅を保って上下を削る、縦長寄りの比率は高さを保って左右を削る
//! - 9:16 は基準の縦横を入れ替える
//! - シネマの比率（シネマスコープ・フルサイズ・アメリカンビスタ）は「DCP 解像度に合わせる」で DCP の解像度にできる。
//!   基準の高さ 1080 で 2K DCP、2160 で 4K DCP。ほかの高さは 2K DCP を等倍で拡大・縮小した大きさ

use lemonteavideo_core::command::LayoutAdjust;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aspect {
    Tv,
    Vertical,
    Scope,
    Full,
    Flat,
    Euro,
    Old,
}

impl Aspect {
    pub const ALL: [Aspect; 7] = [Aspect::Tv, Aspect::Vertical, Aspect::Scope, Aspect::Full, Aspect::Flat, Aspect::Euro, Aspect::Old];

    pub fn label(self) -> &'static str {
        match self {
            Aspect::Tv => "16:9 (TV)",
            Aspect::Vertical => tr!("9:16 (ショート動画)"),
            Aspect::Scope => tr!("2.387:1 (シネマスコープ)"),
            Aspect::Full => tr!("1.90:1 (フルサイズ)"),
            Aspect::Flat => tr!("1.85:1 (アメリカンビスタ)"),
            Aspect::Euro => tr!("1.66:1 (ヨーロッパビスタ)"),
            Aspect::Old => "4:3 (Old TV)",
        }
    }

    /// 幅 / 高さ
    fn ratio(self) -> f64 {
        match self {
            Aspect::Tv => 16.0 / 9.0,
            Aspect::Vertical => 9.0 / 16.0,
            Aspect::Scope => 2.387,
            Aspect::Full => 1.90,
            Aspect::Flat => 1.85,
            Aspect::Euro => 1.66,
            Aspect::Old => 4.0 / 3.0,
        }
    }

    /// 2K DCP の解像度（シネマの比率だけ）
    pub fn dcp_2k(self) -> Option<(u32, u32)> {
        match self {
            Aspect::Scope => Some((2048, 858)),
            Aspect::Full => Some((2048, 1080)),
            Aspect::Flat => Some((1998, 1080)),
            _ => None,
        }
    }

    pub fn cinema(self) -> bool {
        self.dcp_2k().is_some()
    }

    /// 16:9 の基準 `base` からの解像度。`dcp` はシネマの比率のときだけ効く
    pub fn size(self, base: (u32, u32), dcp: bool) -> (u32, u32) {
        let (w0, h0) = base;
        if let (true, Some((dw, dh))) = (dcp, self.dcp_2k()) {
            let k = h0 as f64 / 1080.0;
            return (even(dw as f64 * k), even(dh as f64 * k));
        }
        match self {
            Aspect::Tv => base,
            Aspect::Vertical => (h0, w0),
            a if a.ratio() > 16.0 / 9.0 => (w0, side(w0 as f64 / a.ratio())),
            a => (side(h0 as f64 * a.ratio()), h0),
        }
    }
}

/// いちばん近い偶数（4:2:0 の色のために縦横は偶数にする）
fn even(x: f64) -> u32 {
    ((x / 2.0).round() * 2.0).max(2.0) as u32
}

/// 比率から決める辺の長さ。8192 までは近い偶数。それより長い辺は、書き出しのときにタイルに分ける（16384 までは 2 つ、24576 までは 3 つ、その先は 4 つ）ので、
/// どのタイルも 32 の倍数になる長さにする（そろわないと 1 本の HEVC につなげない。`lemonteavideo_media::tile_encode`）。3 つに分けられないと 4x4 = 16 枚になり、NVENC を同時に使える数（12）を超える。比率の違いは 0.5% まで
fn side(x: f64) -> u32 {
    let step = if x <= 8192.0 {
        return even(x);
    } else if x <= 16384.0 {
        64.0
    } else if x <= 24576.0 {
        96.0
    } else {
        128.0
    };
    ((x / step).round() * step) as u32
}

/// 解像度から 16:9 の基準を推し量る（縦長は縦横を入れ替えてから。横長寄りは幅を、縦長寄りは高さを保つ）
pub fn base_of(w: u32, h: u32) -> (u32, u32) {
    let (w, h) = if w < h { (h, w) } else { (w, h) };
    if w as u64 * 9 >= h as u64 * 16 {
        (w, even(w as f64 * 9.0 / 16.0))
    } else {
        (even(h as f64 * 16.0 / 9.0), h)
    }
}

/// 画面の解像度のボタン（16:9 の基準）
#[cfg(ltv_legacy)]
pub const PRESETS: [(u32, u32); 5] = [(426, 240), (640, 360), (854, 480), (1280, 720), (1920, 1080)];
#[cfg(not(ltv_legacy))]
pub const PRESETS: [(u32, u32); 8] = [(854, 480), (1280, 720), (1920, 1080), (2560, 1440), (3840, 2160), (7680, 4320), (15360, 8640), (30720, 17280)];

/// 16K 以上か（GPU のデコーダー・エンコーダー 1 つで扱える大きさを超え、タイルに分けて読み書きする）。ボタンは 8K 以下と縦線で分ける
pub fn tiled(base: (u32, u32)) -> bool {
    base.1 > 4320
}

/// 画面の解像度のボタンの説明
pub fn preset_hint(base: (u32, u32)) -> String {
    let mut t = tr!("16:9 での大きさ。比率はそのまま").to_string();
    if tiled(base) {
        t += &tf!(
            "\n{}x{}。GPU のエンコーダー 1 つで扱える大きさを超えるので、書き出しはタイルに分けて .mkv に書きます (HEVC (master) 推奨)。このアプリで使うための形式で、ほかのソフトでは正しく再生できないことがあります\n素材も 16K 以上なら、編集にはプロキシを使ってください",
            base.0, base.1
        );
    }
    if base.1 > 8640 {
        t += tr!("\n書き出しには 32 GB ほどの GPU のメモリが要り、GPU のエンコーダーを同時に 12 個使います");
    }
    t
}

/// 解像度がどの比率・DCP か、と基準。どれにも当たらなければ None。
/// 同じ解像度になる組み合わせが複数あるとき（4096x1716 は 4K DCP のシネマスコープとも、4096x2304 を基準にしたシネマスコープとも同じ）は、
/// 基準が `PRESETS` のものを、その中では DCP を先にする
pub fn detect(w: u32, h: u32) -> Option<(Aspect, bool, (u32, u32))> {
    let mut bases = vec![base_of(w, h)];
    for a in Aspect::ALL {
        if let Some((dw, _)) = a.dcp_2k() {
            let h0 = (w as f64 * 1080.0 / dw as f64).round() as u32;
            bases.push((even(h0 as f64 * 16.0 / 9.0), h0));
        }
    }
    let mut best: Option<((bool, bool), (Aspect, bool, (u32, u32)))> = None;
    for a in Aspect::ALL {
        for dcp in [true, false] {
            if dcp && !a.cinema() {
                continue;
            }
            for &b in &bases {
                if a.size(b, dcp) == (w, h) {
                    let score = (!PRESETS.contains(&b), !dcp);
                    if best.is_none_or(|(s, _)| score < s) {
                        best = Some((score, (a, dcp, b)));
                    }
                }
            }
        }
    }
    best.map(|(_, r)| r)
}

/// タイムライン設定の「配置」のはじめの値 (合わせるか, 合わせ方, 環境設定と違う値を自動で決めたか)。
/// 今のタイムラインの解像度 `from` から `to` への変わり方だけで決める (どの順で解像度・比率・DCP を選んでも同じになる):
///
/// - 縦横比が変わらない (解像度だけ。変えないときも): 環境設定のまま
/// - 縦長と横長が入れ替わる: 合わせる。合わせ方は環境設定のもの
/// - そのほかの比率の変更 (DCP・手で入れた解像度も): 合わせる。「16:9 の枠に合わせる」(比率だけなら 1 倍で、はみ出した所が切れる。
///   解像度も変えるなら 16:9 の基準の大きさの比)
pub fn auto_adjust(from: (u32, u32), to: (u32, u32), pref_on: bool, pref_mode: LayoutAdjust) -> (bool, LayoutAdjust, bool) {
    let same_aspect = from.0 as u64 * to.1 as u64 == from.1 as u64 * to.0 as u64;
    if same_aspect {
        return (pref_on, pref_mode, false);
    }
    if (from.0 < from.1) != (to.0 < to.1) {
        return (true, pref_mode, !pref_on);
    }
    (true, LayoutAdjust::Frame, !(pref_on && pref_mode == LayoutAdjust::Frame))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 配置のはじめの値: 解像度だけ・比率だけ・両方・DCP・縦横の入れ替え・手で入れた解像度
    #[test]
    fn auto_adjust_cases() {
        use LayoutAdjust::*;
        let hd = (1920, 1080);
        let f = |to: (u32, u32)| auto_adjust(hd, to, false, Fit);
        // 解像度だけ (16:9 のまま、比率がどれでも)。変えないときも
        assert_eq!(f((3840, 2160)), (false, Fit, false));
        assert_eq!(f(hd), (false, Fit, false));
        assert_eq!(auto_adjust((1920, 804), Aspect::Scope.size((3840, 2160), false), true, Width), (true, Width, false));
        // 比率だけ: 16:9 の枠 (1 倍)
        let scope = Aspect::Scope.size(hd, false);
        assert_eq!(f(scope), (true, Frame, true));
        assert_eq!(Frame.ratio(hd, scope), 1.0);
        // 比率と解像度の両方: 16:9 の枠 (基準の比)
        let old4k = Aspect::Old.size((3840, 2160), false);
        assert_eq!(f(old4k), (true, Frame, true));
        assert_eq!(Frame.ratio(scope, old4k), 2.0);
        // DCP
        let dcp = Aspect::Scope.size(hd, true);
        assert_eq!(f(dcp), (true, Frame, true));
        assert_eq!(auto_adjust(dcp, Aspect::Scope.size((3840, 2160), true), false, Fit), (false, Fit, false));
        // 縦横の入れ替え (解像度も変える): 環境設定の合わせ方。環境設定がオンなら自動で決めた扱いにしない
        assert_eq!(f((2160, 3840)), (true, Fit, true));
        assert_eq!(auto_adjust(hd, (1080, 1920), true, Fill), (true, Fill, false));
        assert_eq!(auto_adjust((1080, 1920), Aspect::Old.size(hd, false), true, Fill), (true, Fill, false));
        // 縦長どうしで比率を変える (手で入れた 4:5)
        assert_eq!(auto_adjust((1080, 1920), (1080, 1350), false, Fill), (true, Frame, true));
        // 手で入れた解像度 (縦横比が同じ・違う)
        assert_eq!(f((1000, 562)), (true, Frame, true));
        assert_eq!(f((1600, 900)), (false, Fit, false));
        // 環境設定が 16:9 の枠でオンなら、比率を変えても環境設定のまま (自動で決めた扱いにしない)
        assert_eq!(auto_adjust(hd, scope, true, Frame), (true, Frame, false));
    }

    /// どの順で選んでも、最後の解像度が同じなら同じ値になる (前は最後に押したボタンで決まり、
    /// 9:16 を選んでから解像度を押すと環境設定に戻り、比率を選んでからは縦長かどうかを途中の解像度で見ていた)
    #[test]
    fn auto_adjust_order_independent() {
        let hd = (1920, 1080);
        // 9:16 → 4K と 4K → 9:16
        let a = Aspect::Vertical.size((3840, 2160), false);
        assert_eq!(auto_adjust(hd, a, false, LayoutAdjust::Fill), (true, LayoutAdjust::Fill, true));
        // 9:16 を経て 4:3 に (横長どうし): 縦横の入れ替えではない
        let b = Aspect::Old.size(hd, false);
        assert_eq!(auto_adjust(hd, b, false, LayoutAdjust::Fill).1, LayoutAdjust::Frame);
    }

    #[test]
    fn sizes_from_4k() {
        let b = (3840, 2160);
        assert_eq!(Aspect::Tv.size(b, false), (3840, 2160));
        assert_eq!(Aspect::Vertical.size(b, false), (2160, 3840));
        assert_eq!(Aspect::Scope.size(b, false), (3840, 1608));
        assert_eq!(Aspect::Full.size(b, false), (3840, 2022));
        assert_eq!(Aspect::Flat.size(b, false), (3840, 2076));
        assert_eq!(Aspect::Euro.size(b, false), (3586, 2160));
        assert_eq!(Aspect::Old.size(b, false), (2880, 2160));
        // 4K DCP
        assert_eq!(Aspect::Scope.size(b, true), (4096, 1716));
        assert_eq!(Aspect::Full.size(b, true), (4096, 2160));
        assert_eq!(Aspect::Flat.size(b, true), (3996, 2160));
        // シネマでない比率は DCP を無視する
        assert_eq!(Aspect::Old.size(b, true), (2880, 2160));
    }

    #[test]
    fn dcp_sizes() {
        assert_eq!(Aspect::Scope.size((1920, 1080), true), (2048, 858));
        assert_eq!(Aspect::Full.size((1920, 1080), true), (2048, 1080));
        assert_eq!(Aspect::Flat.size((1920, 1080), true), (1998, 1080));
        assert_eq!(Aspect::Scope.size((7680, 4320), true), (8192, 3432));
        assert_eq!(Aspect::Flat.size((7680, 4320), true), (7992, 4320));
        assert_eq!(Aspect::Full.size((1280, 720), true), (1366, 720));
    }

    /// 16K・32K: 8192 より長い辺は、タイル（16384 までは 2 つ、その先は 3 つか 4 つ）が 32 の倍数になる。比率の違いは 0.5% まで
    #[test]
    fn large_sizes_split_into_tiles() {
        assert_eq!(Aspect::Scope.size((15360, 8640), false), (15360, 6434));
        assert_eq!(Aspect::Old.size((30720, 17280), false), (23040, 17280));
        let nv: Vec<String> = ["-c:v", "hevc_nvenc"].map(String::from).to_vec();
        for b in PRESETS.into_iter().filter(|b| tiled(*b)) {
            for a in Aspect::ALL {
                let (w, h) = a.size(b, false);
                let (c, r) = lemonteavideo_render::export_tile_grid(&nv, w, h).unwrap();
                assert!(c * r <= 12, "{w}x{h} → {c}x{r}");
                assert!((c == 1 || w / c % 32 == 0) && (r == 1 || h / r % 32 == 0), "{w}x{h} → {c}x{r}");
                assert!((w as f64 / h as f64 / a.ratio() - 1.0).abs() < 0.005, "{a:?} {w}x{h}");
            }
        }
    }

    /// どの基準・比率・DCP でも、作った解像度から同じ比率・DCP・基準に戻れる
    #[test]
    fn detect_round_trip() {
        for b in PRESETS {
            for a in Aspect::ALL {
                for dcp in [false, true] {
                    if dcp && !a.cinema() {
                        continue;
                    }
                    let (w, h) = a.size(b, dcp);
                    assert_eq!(detect(w, h), Some((a, dcp, b)), "{a:?} dcp={dcp} base={b:?} -> {w}x{h}");
                }
            }
        }
        assert_eq!(detect(1000, 1000), None);
    }
}

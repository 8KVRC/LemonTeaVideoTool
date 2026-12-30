//! プレビューの置き場所と、合成する大きさ (画素) の決め方。
//!
//! 表示する大きさとちょうど同じ画素数で合成し、画面の画素にぴったり重ねる。1 画素でもずれると、画面に出すときに
//! 伸び縮みして、文字などの輪郭がにじむ。
//!
//! 上限は、ふつうはタイムライン設定の解像度 (書き出した動画と同じ細かさ)。環境設定の「プレビューを、タイムライン設定を超えた
//! 高解像度で表示する」がオンなら、それを超えて表示の大きさまで。

use eframe::egui::{Rect, pos2, vec2};

/// 大きさが変わると読み込みを開き直す。表示の大きさが変わっている間は、この画素数ごとの大きさを使う
const STEP: u32 = 128;
/// 表示の大きさが変わらなくなってから、ちょうどの大きさに合わせるまで (秒)
pub const REST: f64 = 0.4;
/// タイムライン設定を超えて表示するときの上限の幅
const MAX: u32 = 8192;

/// 縦横比 `aspect` の絵を `area` の中央に、画面の画素にぴったり合わせて置く: (置く所, その画素数)
pub fn place(area: Rect, aspect: f32, ppp: f32) -> (Rect, (u32, u32)) {
    let room = area.size() * ppp;
    let w = room.x.min(room.y * aspect).max(2.0);
    // 縦横とも偶数 (合成の大きさと同じ)
    let w = (w as u32 & !1).max(2);
    let h = ((w as f32 / aspect).round().min(room.y.max(2.0)) as u32 & !1).max(2);
    let min = (area.center().to_vec2() * ppp - vec2(w as f32, h as f32) / 2.0).round() / ppp;
    (Rect::from_min_size(pos2(min.x, min.y), vec2(w as f32, h as f32) / ppp), (w, h))
}

/// 映像をすべてプロキシ (640x360 など) で読むときの、速さのための上限の幅。映像はこれより細かくならないので、合成の遅い所
/// (内蔵 GPU と CPU) では、文字などの細かさより再生の速さを取る。`fast` = 単体の GPU で合成する。
/// 内蔵 GPU (UHD 770) で 4K のモニターに大きく表示すると、1280 幅では 53 fps、1920 幅では 27 fps だった
/// (合成だけの時間は 1280 幅 3 ms・1920 幅 8 ms・3840 幅 48 ms、RTX 5090 はどの幅でも 0.4 ms。render の `preview_sizes_speed`)
pub fn proxy_limit(fast: bool) -> u32 {
    if fast { u32::MAX } else { 1280 }
}

/// 上限の幅。`over` = タイムライン設定を超えてよい (環境設定)、`limit` = 速さのための上限 (`proxy_limit`。なければ `u32::MAX`)
pub fn cap(timeline_w: u32, over: bool, limit: u32) -> u32 {
    if over { timeline_w.max(MAX) } else { timeline_w.min(limit) }
}

/// 合成する大きさ
#[derive(Default)]
pub struct Fit {
    /// 今使っている大きさと、それを決めたときの (上限の幅, タイムラインの解像度)
    used: Option<((u32, u32), (u32, (u32, u32)))>,
    /// 最後に見た表示の大きさと、それになった時刻
    shown: ((u32, u32), f64),
}

impl Fit {
    /// 表示の大きさ `shown` に合わせた、合成する大きさ。2 つ目は、まだちょうどの大きさでない (少し待ってから、もう一度決める)。
    /// `playing` の間は、開き直しで止まって見えないように、ちょうどの大きさにするのを待つ
    pub fn size(&mut self, shown: (u32, u32), cap: u32, timeline: (u32, u32), now: f64, playing: bool) -> ((u32, u32), bool) {
        if self.shown.0 != shown {
            self.shown = (shown, now);
        }
        let tall = |w: u32| ((w as f64 * timeline.1 as f64 / timeline.0.max(1) as f64).round() as u32 & !1).max(2);
        let cap_w = (cap & !1).max(2);
        // 表示が上限より大きければ上限 (タイムライン設定) の大きさで合成し、画面で引き延ばす
        let exact = if shown.0 <= cap_w { shown } else { (cap_w, tall(cap_w)) };
        let key = (cap, timeline);
        let size = match self.used {
            Some((s, k)) if k == key && s != exact && (playing || now - self.shown.1 < REST) => {
                // 表示の大きさが変わっている途中: 近い大きさなら今のまま、離れたら区切りのよい大きさに
                if s.0.abs_diff(exact.0) < STEP {
                    s
                } else {
                    let w = (exact.0.div_ceil(STEP) * STEP).min(cap_w);
                    (w, tall(w))
                }
            }
            _ => exact,
        };
        self.used = Some((size, key));
        (size, size != exact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 速さのための上限なし
    const ANY: u32 = u32::MAX;

    #[test]
    fn picture_sits_on_whole_pixels() {
        for ppp in [1.0f32, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
            for (x, y, w, h) in [(0.0, 0.0, 800.0, 600.0), (13.3, 40.7, 901.4, 377.2), (210.5, 31.0, 1503.0, 911.6), (7.0, 7.0, 90.0, 2000.0)] {
                for (tw, th) in [(1920u32, 1080u32), (1080, 1920), (7680, 4320), (4096, 1716), (1080, 1080)] {
                    let area = Rect::from_min_size(pos2(x, y), vec2(w, h));
                    let aspect = tw as f32 / th as f32;
                    let (r, (pw, ph)) = place(area, aspect, ppp);
                    let what = format!("拡大率 {ppp} 枠 {area:?} {tw}x{th} → {r:?} {pw}x{ph}");
                    for v in [r.min.x * ppp, r.min.y * ppp] {
                        assert!((v - v.round()).abs() < 2e-2, "画素の境目にない: {what}");
                    }
                    assert!((r.width() * ppp - pw as f32).abs() < 1e-2 && (r.height() * ppp - ph as f32).abs() < 1e-2, "大きさが画素数と違う: {what}");
                    assert!(pw % 2 == 0 && ph % 2 == 0, "{what}");
                    // 枠からはみ出さない (丸めの 1 画素まで)。縦横比は 2 画素まで
                    assert!(area.expand(1.0 / ppp + 1e-3).contains_rect(r), "はみ出す: {what}");
                    assert!((pw as f32 / aspect - ph as f32).abs() <= 2.0, "縦横比: {what}");
                    // 枠いっぱい (幅を偶数にする 2 画素と、それに合わせた高さの分まで)
                    let room = area.size() * ppp;
                    assert!(room.x - pw as f32 <= 2.0 || room.y - ph as f32 <= 2.0 / aspect + 2.0, "小さすぎる: {what}");
                }
            }
        }
    }

    #[test]
    fn default_follows_the_timeline() {
        let mut f = Fit::default();
        let tl = (1920, 1080);
        // 表示がタイムラインより小さい: 表示とちょうど同じ
        assert_eq!(f.size((1502, 844), cap(tl.0, false, ANY), tl, 0.0, false), ((1502, 844), false));
        // 表示がタイムラインより大きい: 既定はタイムラインの解像度まで
        let mut f = Fit::default();
        assert_eq!(f.size((3000, 1688), cap(tl.0, false, ANY), tl, 0.0, false), ((1920, 1080), false));
        // 超えてよい設定なら、表示とちょうど同じ
        assert_eq!(f.size((3000, 1688), cap(tl.0, true, ANY), tl, 0.0, false), ((3000, 1688), false));
        // 戻すと、すぐにタイムラインの解像度へ
        assert_eq!(f.size((3000, 1688), cap(tl.0, false, ANY), tl, 0.1, true), ((1920, 1080), false));
        // 映像がすべてプロキシのとき: 単体の GPU はタイムラインの解像度まで、合成の遅い所では抑える。超える設定では、どれも外す
        for (fast, w) in [(true, 3840), (false, 1280)] {
            assert_eq!(cap(3840, false, proxy_limit(fast)), w);
            assert_eq!(cap(3840, true, proxy_limit(fast)), 8192);
            assert_eq!(cap(1000, false, proxy_limit(fast)), 1000);
        }
        assert_eq!(cap(15360, true, ANY), 15360);
    }

    #[test]
    fn resizing_does_not_reopen_every_pixel() {
        let mut f = Fit::default();
        let tl = (3840, 2160);
        let c = cap(tl.0, false, ANY);
        let at = |w: u32| (w, (w * 9 / 16) & !1);
        assert_eq!(f.size(at(1600), c, tl, 0.0, false), (at(1600), false));
        // 窓を 1600 から 2200 画素まで、2 画素ずつ広げる
        let (mut seen, mut now) = (vec![at(1600)], 1.0);
        for w in (1602..=2200).step_by(2) {
            now += 1.0 / 60.0;
            let (s, more) = f.size(at(w), c, tl, now, false);
            assert!(more == (s != at(w)) && s.0.abs_diff(w) < STEP && s.1.abs_diff(s.0 * 9 / 16) <= 1, "{w}: {s:?}");
            if seen.last() != Some(&s) {
                seen.push(s);
            }
        }
        assert!(seen.len() <= 7, "開き直しが多い: {seen:?}");
        // 止めてしばらくすると、ちょうどの大きさになる。再生中は待つ
        assert_ne!(f.size(at(2200), c, tl, now + 0.1, false).0, at(2200));
        assert_ne!(f.size(at(2200), c, tl, now + 1.0, true).0, at(2200));
        assert_eq!(f.size(at(2200), c, tl, now + 1.1, false), (at(2200), false));
        // ちょうどになったら、再生しても変わらない
        assert_eq!(f.size(at(2200), c, tl, now + 1.2, true), (at(2200), false));
        // タイムラインの解像度を変えたら、再生中でもすぐに合わせる
        assert_eq!(f.size((2200, 2200), 1080, (1080, 1080), now + 1.3, true), ((1080, 1080), false));
    }
}

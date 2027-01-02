//! ドットバイドット: 動画の 1 画素を、モニターの 1 画素にそのまま出す (動画編集と高速編集のプレビュー)。
//! 画面の拡大率 (Windows の表示の倍率) によらない。枠より大きければ、ドラッグかホイールで動かして見る。

use eframe::egui::{self, Color32, CursorIcon, FontId, Id, Rect, Sense, Vec2, pos2, vec2};
use lemonteavideo_i18n::{tf, tr};

/// 1 枚の幅と高さの上限。これより大きい動画 (10K から) は、縦横 1/2・1/4 で出す
/// (32 ビット版は、1 つのアプリが使えるメモリが少ないので、ずっと小さく)
const MAX: u32 = if SMALL { 2048 } else { 8192 };
/// 制限を緩和したときの上限 (GPU の上限がもっと大きくても。32K の 1 枚は、数 GB になる)
const MOST: u32 = if SMALL { 4096 } else { 16384 };
/// 設定ファイルの項目の名前: 解像度の制限を緩和する (動画編集の環境設定で選ぶ。高速編集も読む)
pub const UNLIMITED: &str = "dots_unlimited";
/// 32 ビット版か (1 つのアプリが使えるメモリが 2 GB ほどなので、制限を緩和しても、大きすぎるものは出さない)
const SMALL: bool = cfg!(target_pointer_width = "32");

/// 制限を緩和したときの、高速編集の再生で読む長い辺の上限。`side` は、GPU のテクスチャの上限
pub fn play_side(side: usize) -> f32 {
    (side as u32).min(MOST) as f32
}

/// 「1:1」に乗せたときに足す案内: 縮めている (`by` 分の 1)・再生中だけ粗い (`rough`) のを、環境設定で緩和できるとき
pub fn hint(by: u32, rough: bool, unlimited: bool) -> &'static str {
    if !unlimited && (rough || by > 1) { tr!("動画編集の「環境設定」で、解像度の制限を緩和できます") } else { "" }
}

/// 環境設定で、解像度の制限を緩和してあるか (設定ファイルから)
pub fn unlimited() -> bool {
    lemonteavideo_media::ffmpeg_exe::read_setting(UNLIMITED).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// 長い辺が `long` の素材を、プロキシを使わずに何本も読むと、メモリが足りなくなるか (32 ビット版だけ)
pub fn too_big(long: u32) -> bool {
    SMALL && long > MOST
}

/// ドットバイドットの間だけ、プロキシを OFF にする (元の画素を見るための表示なので)。やめたら、元に戻す
#[derive(Clone, Copy, Default, Debug)]
pub struct NoProxy(Option<bool>);

impl NoProxy {
    /// 今、プロキシを使うか。`dots` はドットバイドットの間か、`proxy` は今の ON / OFF (毎フレーム呼ぶ)
    pub fn update(&mut self, dots: bool, proxy: bool) -> bool {
        match (dots, self.0) {
            (true, None) => {
                self.0 = Some(proxy);
                false
            }
            (false, Some(was)) => {
                self.0 = None;
                was
            }
            _ => proxy,
        }
    }

    /// プロキシを手で切り替えた。ドットバイドットの間なら、やめたあとも、その向きのままにする
    pub fn picked(&mut self, on: bool) {
        self.0 = self.0.map(|_| on);
    }
}

/// 見ている位置
#[derive(Default)]
pub struct Dots {
    /// 絵の真ん中の、枠の真ん中からのずれ (モニターの画素)
    pan: Vec2,
}

impl Dots {
    /// 出す大きさ (画素) と、縦横が何分の 1 か。`free` は、制限を緩和したときの、GPU のテクスチャの上限
    pub fn size(video: (u32, u32), free: Option<usize>) -> ((u32, u32), u32) {
        let most = free.map_or(MAX, |side| (side as u32).clamp(MAX, MOST));
        let by = video.0.max(video.1).div_ceil(most).max(1).next_power_of_two();
        let even = |v: u32| ((v / by) & !1).max(2);
        ((even(video.0), even(video.1)), by)
    }

    /// 置く所。画面の画素にぴったり重ねる。端より先までは動かない
    pub fn place(&mut self, area: Rect, size: (u32, u32), ppp: f32) -> Rect {
        let pic = vec2(size.0 as f32, size.1 as f32);
        let most = ((pic - area.size() * ppp) / 2.0).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-most, most);
        let min = (area.center().to_vec2() * ppp - pic / 2.0 + self.pan).round() / ppp;
        Rect::from_min_size(pos2(min.x, min.y), pic / ppp)
    }

    /// 枠からはみ出すか (動かせるか)
    pub fn is_over(area: Rect, size: (u32, u32), ppp: f32) -> bool {
        size.0 as f32 > area.width() * ppp || size.1 as f32 > area.height() * ppp
    }

    fn drag(&mut self, by: Vec2, ppp: f32) {
        self.pan += by * ppp;
    }

    /// はみ出していれば、ドラッグかホイールで動かす。上に重ねる操作より先に呼ぶ (あとから登録したものが上になる)
    pub fn hands(&mut self, ui: &egui::Ui, area: Rect, size: (u32, u32)) {
        let ppp = ui.ctx().pixels_per_point();
        if !Self::is_over(area, size, ppp) {
            return;
        }
        let r = ui.interact(area, Id::unique("dot-by-dot"), Sense::drag());
        if r.hovered() || r.dragged() {
            ui.ctx().set_cursor_icon(if r.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        let wheel = if r.contains_pointer() { ui.input(|i| i.smooth_scroll_delta) } else { Vec2::ZERO };
        self.drag(r.drag_delta() + wheel, ppp);
    }
}

/// 絵の右上の「1:1」(`by` 分の 1 なら「1:2」など)。乗せると、動画のうちどれだけが見えているかを出す。`seen` は見えている所。
/// `vr` なら、右上にある「見回す」の選択 (`look`) の下に
pub fn badge(ui: &egui::Ui, seen: Rect, video: (u32, u32), by: u32, vr: bool, note: &str) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(format!("1:{by}"), FontId::proportional(13.0), Color32::WHITE);
    let size = galley.size() + vec2(16.0, 6.0);
    let r = Rect::from_min_size(pos2(seen.right() - 8.0 - size.x, seen.top() + if vr { 46.0 } else { 8.0 }), size);
    painter.rect_filled(r, 4.0, Color32::from_black_alpha(170));
    painter.galley(r.min + vec2(8.0, 3.0), galley, Color32::WHITE);
    let px = |v: f32, most: u32| ((v * ui.ctx().pixels_per_point()).round() as u32 * by).min(most);
    let mut tip = tf!("動画の {}x{} のうち、{}x{} が見えています", video.0, video.1, px(seen.width(), video.0), px(seen.height(), video.1));
    if !note.is_empty() {
        tip = format!("{tip}\n{note}");
    }
    ui.interact(r, Id::unique("dot-by-dot-badge"), Sense::hover()).on_hover_text(tip);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ドットバイドット: どの拡大率でも、動画の画素とモニターの画素が 1 対 1 で、画素の境目に乗る。端より先へは動かない
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn dots_match_the_monitor() {
        for ppp in [1.0f32, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let area = Rect::from_min_size(pos2(13.3, 40.7), vec2(901.4, 377.2));
            for tl in [(640u32, 360u32), (1920, 1080), (1080, 1920), (7680, 4320)] {
                let (size, by) = Dots::size(tl, None);
                assert_eq!((size, by), (tl, 1));
                let mut d = Dots::default();
                for by in [Vec2::ZERO, vec2(33.3, -21.7), vec2(1e5, 1e5), vec2(-1e5, -1e5)] {
                    d.drag(by, ppp);
                    let r = d.place(area, size, ppp);
                    let what = format!("{ppp} {tl:?} {by:?} {r:?}");
                    assert!((r.width() * ppp - tl.0 as f32).abs() < 0.05 && (r.height() * ppp - tl.1 as f32).abs() < 0.05, "{what}");
                    assert!([r.min.x * ppp, r.min.y * ppp].iter().all(|v| (v - v.round()).abs() < 0.05), "{what}");
                    for (wide, lo, hi, a, b) in [(r.width() > area.width(), r.left(), r.right(), area.left(), area.right()), (r.height() > area.height(), r.top(), r.bottom(), area.top(), area.bottom())] {
                        // はみ出す向きは枠を埋めたまま、収まる向きは真ん中
                        assert!(if wide { lo <= a + 1.0 / ppp && hi >= b - 1.0 / ppp } else { ((lo + hi) - (a + b)).abs() <= 2.1 / ppp }, "{what}");
                    }
                }
                assert_eq!(Dots::is_over(area, size, ppp), tl.0 as f32 > 901.4 * ppp || tl.1 as f32 > 377.2 * ppp);
            }
        }
        // 1 枚の合成が重すぎる大きさは、縦横 1/2・1/4 で
        #[cfg(target_pointer_width = "64")]
        assert_eq!([(8192, 4096), (15360, 8640), (30720, 17280)].map(|v| Dots::size(v, None)), [((8192, 4096), 1), ((7680, 4320), 2), ((7680, 4320), 4)]);
        // 制限を緩和すると、GPU の上限 (16384 まで) まで
        #[cfg(target_pointer_width = "64")]
        assert_eq!([(15360, 8640), (30720, 17280)].map(|v| Dots::size(v, Some(16384))), [((15360, 8640), 1), ((15360, 8640), 2)]);
        assert_eq!(Dots::size((7680, 4320), Some(4096)), ((7680, 4320), 1));
        #[cfg(target_pointer_width = "64")]
        assert_eq!((Dots::size((30720, 17280), Some(32768)).1, play_side(32768), play_side(4096)), (2, 16384.0, 4096.0));
    }

    /// プロキシは、ドットバイドットの間だけ OFF。やめたら元に戻り、途中で手で切り替えたら、その向きのまま
    #[test]
    fn proxies_are_off_only_while_it_is_on() {
        for was in [true, false] {
            let mut n = NoProxy::default();
            assert_eq!(n.update(false, was), was);
            assert!(!n.update(true, was) && !n.update(true, false));
            assert_eq!(n.update(false, false), was);
            // 手で ON にしたら、ドットバイドットのままで ON。やめても ON
            n.update(true, was);
            n.picked(true);
            assert!(n.update(true, true) && n.update(false, true));
            // 手で OFF に戻したら、やめても OFF
            n.update(true, was);
            n.picked(true);
            n.picked(false);
            assert!(!n.update(true, false) && !n.update(false, false));
            // ふだんの切り替えは、覚えない
            n.picked(!was);
            assert_eq!(n.update(false, was), was);
        }
    }

    /// つかんで引いた分と、ホイールを回した分だけ動く。収まっていれば動かない
    #[test]
    fn it_is_moved_by_hand() {
        let ctx = egui::Context::default();
        let (area, m) = (Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0)), egui::Modifiers::NONE);
        let mut time = 0.0;
        let mut frame = |d: &mut Dots, size: (u32, u32), events: Vec<egui::Event>| {
            time += 0.02;
            let input = egui::RawInput { screen_rect: Some(area), time: Some(time), events, focused: true, ..Default::default() };
            ctx.run_ui(input, |ui| d.hands(ui, area, size)).textures_delta.clear();
            d.place(area, size, 1.0).min
        };
        let (at, to) = (pos2(200.0, 150.0), pos2(150.0, 130.0));
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: m };
        for (size, first, last) in [((1920, 1080), pos2(-760.0, -390.0), pos2(-810.0, -410.0)), ((320, 180), pos2(40.0, 60.0), pos2(40.0, 60.0))] {
            let mut d = Dots::default();
            frame(&mut d, size, vec![egui::Event::PointerMoved(at)]);
            assert_eq!(frame(&mut d, size, vec![button(at, true)]), first);
            frame(&mut d, size, vec![egui::Event::PointerMoved(to)]);
            assert_eq!(frame(&mut d, size, vec![button(to, false)]), last);
        }
    }
}

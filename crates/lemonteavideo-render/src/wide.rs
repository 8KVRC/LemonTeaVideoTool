//! 動きを見せるトランジションの「画面」と、その外側。
//!
//! 場面（`festive`・`stage`・`shatter`）は「画面」の中で動く。普通の動画では絵の全体が画面なので、何も変わらない。VR の映像（正距円筒）では、
//! 正面の見える範囲（`eyes::in_view`）を画面にして、同じ場面を同じ大きさ・同じ時刻で動かし、その外側（横や上を向いたときに見える所）に
//! 続きを描く。外側の決まり:
//! - 飾りの粒は、中と同じ大きさ・同じ密度で散らす（`Area::scatter`）。正距円筒の上下の端は横に引き伸ばされるので、高い所ほど数を減らし、
//!   粒の横幅を広げて、見上げたときに同じ形に見えるようにする（`Area::squash`）。真上と真下の近くには出さない
//! - 大きな窓（広がるハートなど）は、画面の縁から先を、縁の近くに縮めた位置で描く（`Area::near`）。中の動きを変えずに、縁を出たあとは速く
//!   広がって、終わりまでに端に届く。縮める度合い `k` は、終わりに近いほど強くする
//! - 並んだ窓（雪の結晶・ひし形など）は、同じ大きさのまま外側にも並べる。出てくる順は、縮めた位置で決める
//! - 360 度では、左右の端がつながる: 端に掛かる粒は反対側にも描き、画面全体の式は端の近くで両側の値を混ぜる（`Area::seam`）
//!
//! 位置は、とくに書いていなければ「画面の左上から」の画素。絵の全体は `x0`〜`x1`・`y0`〜`y1`（画面の左上から測るので、負もある）

use crate::decor::rnd;

/// 動きを見せるトランジションの「画面」が、絵の全体のどこか（割合）。`timeline::Reveal` などに付ける。付いていなければ絵の全体
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// 左・上・右・下（0〜1）
    pub at: [f64; 4],
    /// 絵の左右の端がつながっている（360 度）
    pub around: bool,
}

/// `w` x `h` の絵の中の「画面」
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    /// 画面の左上（絵の全体の画素。整数）
    pub at: [f32; 2],
    /// 画面の大きさ
    pub size: [u32; 2],
    /// 絵の全体の大きさ
    pub all: [u32; 2],
    pub around: bool,
    /// 画面の外側がある
    pub wide: bool,
}

/// 並んだ窓が出てくる順・風の向きなどを、外側で縮める度合い（画面の短い辺に対する割合）
pub(crate) const ORDER: f32 = 0.12;
/// 粒の大きさを直し始める高さ（度）は、画面の上下の縁。粒を出さなくする高さ（度）: ここから薄くして、ここで消す
const POLE: (f32, f32) = (68.0, 80.0);

impl Default for Area {
    /// 大きさのない画面（場面を作る前の値）
    fn default() -> Area {
        Area::whole(0, 0)
    }
}

impl Area {
    /// 絵の全体が画面（普通の動画）
    pub fn whole(w: u32, h: u32) -> Area {
        Area { at: [0.0; 2], size: [w, h], all: [w, h], around: false, wide: false }
    }

    pub fn of(view: Option<View>, w: u32, h: u32) -> Area {
        let Some(v) = view else { return Area::whole(w, h) };
        let px = |v: f64, n: u32| (v * n as f64).round().clamp(-(n as f64), 2.0 * n as f64);
        let (x0, y0, x1, y1) = (px(v.at[0], w), px(v.at[1], h), px(v.at[2], w), px(v.at[3], h));
        Area { at: [x0 as f32, y0 as f32], size: [(x1 - x0).max(2.0) as u32, (y1 - y0).max(2.0) as u32], all: [w, h], around: v.around, wide: true }
    }

    /// 絵の全体の左・上・右・下（画面の左上から）
    pub fn bounds(&self) -> [f32; 4] {
        [-self.at[0], -self.at[1], self.all[0] as f32 - self.at[0], self.all[1] as f32 - self.at[1]]
    }

    /// 絵の画素 → 画面の中の位置。画面の外側は、縁から `k` 画素より近くに縮める（`k` が 0 なら縮めない）。中はそのまま。
    /// GPU の `wd_near` と同じ式
    #[inline]
    pub fn near(&self, k: f32, x: f32, y: f32) -> (f32, f32) {
        let (x, y) = (x - self.at[0], y - self.at[1]);
        if k <= 0.0 {
            return (x, y);
        }
        (near(x, self.size[0] as f32, k), near(y, self.size[1] as f32, k))
    }

    /// 高さ `y`（画面の左上から）の緯度の大きさ（度）
    fn lat(&self, y: f32) -> f32 {
        ((y + self.at[1]) / self.all[1].max(1) as f32 - 0.5).abs() * 180.0
    }

    /// 高さ `y` の小さなものの、横幅の倍率: 正距円筒の高い所は横に縮んで見えるので、画面の上下の縁と同じ形に見えるまで広げる
    pub fn squash(&self, y: f32) -> f32 {
        let edge = self.lat(0.0).max(self.lat(self.size[1] as f32)).min(80.0);
        let lat = self.lat(y);
        if !self.wide || lat <= edge { 1.0 } else { edge.to_radians().cos() / lat.min(82.0).to_radians().cos() }
    }

    /// 高さ `y` の飾りの粒の濃さの倍率: 真上と真下の近くでは消える
    pub fn fade(&self, y: f32) -> f32 {
        if !self.wide { 1.0 } else { 1.0 - crate::decor::smooth(POLE.0, POLE.1, self.lat(y)) }
    }

    /// 画面の外側に、中と同じ密度で散らす。`n` は画面 1 つ分の数、`seed` は乱数の種。`f(番号, x, y)`（番号は 5000 から）。
    /// 高い所ほど減らす（見たときの密度が同じになる）。外側がなければ何もしない
    pub fn scatter(&self, n: u32, seed: u32, mut f: impl FnMut(u32, f32, f32)) {
        if !self.wide {
            return;
        }
        let [x0, y0, x1, y1] = self.bounds();
        let (w, h) = (self.size[0] as f32, self.size[1] as f32);
        let all = (n as f32 * (x1 - x0) * (y1 - y0) / (w * h)).round() as u32;
        for id in 5000..5000 + all.min(20_000) {
            let (x, y) = (x0 + rnd(seed, id) * (x1 - x0), y0 + rnd(seed + 1, id) * (y1 - y0));
            let inside = x > 0.0 && x < w && y > 0.0 && y < h;
            if inside || self.lat(y) > POLE.1 || rnd(seed + 2, id) > self.lat(y).to_radians().cos() {
                continue;
            }
            f(id, x, y);
        }
    }

    /// 360 度の絵の端（真後ろ）の近くで、反対側の値を混ぜる割合と、反対側の位置（絵の画素の x）。離れた所・360 度でない絵では None。
    /// GPU の `wd_seam` と同じ式
    #[inline]
    pub fn seam(&self, x: f32) -> Option<(f32, f32)> {
        if !self.around {
            return None;
        }
        let w = self.all[0] as f32;
        let d = x.min(w - x) / (w * SEAM);
        (d < 1.0).then(|| (0.5 * (1.0 - d.max(0.0)), if x < w * 0.5 { x + w } else { x - w }))
    }
}

/// 360 度の絵の端で、両側を混ぜる幅（絵の横に対する割合。25 度）
pub const SEAM: f32 = 25.0 / 360.0;

/// 1 つの向きの `Area::near`（`n` は画面の大きさ）
#[inline]
pub fn near(v: f32, n: f32, k: f32) -> f32 {
    let c = v.clamp(0.0, n);
    let z = v - c;
    c + z * (k / (k + z.abs()))
}

/// `near` の逆: 縮めた位置を、もとの位置へ広げる。届かない所（縁から `k` より遠く）は、うんと遠く
#[inline]
pub fn far(v: f32, n: f32, k: f32) -> f32 {
    let c = v.clamp(0.0, n);
    let z = v - c;
    if k <= 0.0 || z == 0.0 {
        return v;
    }
    let a = z.abs();
    c + (k * a / (k - a).max(k * 0.01)).copysign(z)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 試験で使う VR の画面: 180 度（立体でない・立体の左目と右目。瞳孔間距離を広く）・360 度・上下に並んだ立体の 360 度（横長の画素）
    pub(crate) fn vr_areas() -> Vec<Area> {
        use lemonteavideo_core::vr::Vr;
        let st = |vr: Vr| lemonteavideo_core::SequenceSettings { vr, vr_ipd: 200.0, ..Default::default() };
        [(Vr::Half, 180, 180, None), (Vr::HalfLeftRight, 200, 224, Some(false)), (Vr::HalfLeftRight, 200, 224, Some(true)), (Vr::Full, 360, 180, None), (Vr::FullTopBottom, 384, 108, Some(true))]
            .map(|(vr, w, h, right)| Area::of(Some(crate::eyes::view(w, h, &st(vr), right)), w, h))
            .to_vec()
    }

    #[test]
    fn near_keeps_the_screen_and_pulls_the_outside() {
        let a = Area::of(Some(View { at: [0.25, 0.25, 0.75, 0.75], around: false }), 400, 200);
        assert_eq!((a.at, a.size, a.bounds()), ([100.0, 50.0], [200, 100], [-100.0, -50.0, 300.0, 150.0]));
        for (x, y) in [(100.5, 50.5), (200.0, 149.5), (299.5, 99.0)] {
            assert_eq!(a.near(10.0, x, y), (x - 100.0, y - 50.0));
        }
        let (x, y) = a.near(10.0, 0.0, 200.0);
        assert!(x < 0.0 && x > -10.0 && y > 100.0 && y < 110.0, "{x} {y}");
        // 逆に戻る
        for v in [-73.0f32, -3.0, 0.0, 55.5, 200.0, 231.0] {
            assert!((far(near(v, 200.0, 10.0), 200.0, 10.0) - v).abs() < 0.02, "{v}");
        }
        // 縮めないとき・外側のないとき
        assert_eq!(a.near(0.0, 0.0, 200.0), (-100.0, 150.0));
        assert_eq!(Area::whole(400, 200).near(0.0, 3.5, 7.5), (3.5, 7.5));
        Area::whole(400, 200).scatter(100, 1, |_, _, _| panic!());
    }

    /// 外側にだけ、同じ密度で散らす。高い所は少なく、横に広く、真上の近くには出さない
    #[test]
    fn scatter_fills_only_the_outside() {
        let a = Area::of(Some(View { at: [80.0 / 360.0, 48.0 / 180.0, 180.0 / 360.0, 132.0 / 180.0], around: true }), 3600, 1800);
        let mut list = Vec::new();
        a.scatter(200, 9, |id, x, y| list.push((id, x, y)));
        let low = list.iter().filter(|(_, x, y)| (0.0..840.0).contains(y) && *x > 1000.0 && *x < 2000.0).count();
        assert!((140..260).contains(&low), "{low}");
        assert!(list.iter().all(|(_, x, y)| !((0.0..1000.0).contains(x) && (0.0..840.0).contains(y)) && a.lat(*y) <= 80.0));
        assert_eq!((a.squash(0.0), a.squash(420.0), a.fade(420.0)), (1.0, 1.0, 1.0));
        assert!((a.squash(420.0 - 600.0) - 42f32.to_radians().cos() / 60f32.to_radians().cos()).abs() < 1e-3 && a.fade(420.0 - 850.0) < 1e-6);
        // 真後ろの端: 半分ずつから、25 度離れた所で 0 に
        assert_eq!(a.seam(0.0), Some((0.5, 3600.0)));
        assert!(a.seam(3599.5).is_some_and(|(k, x)| k > 0.49 && x == -0.5) && a.seam(251.0).is_none());
    }
}

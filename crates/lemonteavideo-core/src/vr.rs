//! VR の動画の種類: 全天球 (360 度)・前半分 (180 度) と、立体の並び。どれも正距円筒 (横が方位、縦が高さの角度) の絵。
//!
//! 絵の縦横比は決まっていない: 7680x4320 (16:9) でも 8192x4096 (2:1) でも、画面いっぱいがその範囲の全部になる。立体では、左右か上下の半分ずつが片目。
//! ファイルに書くメタデータ (再生するソフトやサイトが、VR の動画と見分けるためのもの) の読み書きは media の `vr`。

use serde::{Deserialize, Serialize};

/// 映像の見せ方
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum Vr {
    /// 普通の平らな動画
    #[default]
    #[serde(rename = "flat")]
    Flat,
    #[serde(rename = "360")]
    Full,
    /// 360 度の立体。上が左目
    #[serde(rename = "360_tb")]
    FullTopBottom,
    /// 360 度の立体。左が左目
    #[serde(rename = "360_lr")]
    FullLeftRight,
    #[serde(rename = "180")]
    Half,
    /// 180 度の立体。左が左目
    #[serde(rename = "180_lr")]
    HalfLeftRight,
}

/// 立体の、両目の絵の並び
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Eyes {
    /// 立体ではない
    One,
    TopBottom,
    LeftRight,
}

impl Vr {
    /// 画面に並べる順
    pub const ALL: [Vr; 6] = [Vr::Flat, Vr::HalfLeftRight, Vr::Half, Vr::Full, Vr::FullTopBottom, Vr::FullLeftRight];

    /// 設定ファイル・コマンドライン・MCP での名前 (プロジェクトファイルと同じ)
    pub fn id(self) -> &'static str {
        match self {
            Vr::Flat => "flat",
            Vr::Full => "360",
            Vr::FullTopBottom => "360_tb",
            Vr::FullLeftRight => "360_lr",
            Vr::Half => "180",
            Vr::HalfLeftRight => "180_lr",
        }
    }

    pub fn from_id(id: &str) -> Option<Vr> {
        Vr::ALL.into_iter().find(|v| v.id().eq_ignore_ascii_case(id.trim()))
    }

    pub fn label(self) -> &'static str {
        match self {
            Vr::Flat => tr!("普通の動画"),
            Vr::Full => tr!("360 度"),
            Vr::FullTopBottom => tr!("360 度 立体 (上下)"),
            Vr::FullLeftRight => tr!("360 度 立体 (左右)"),
            Vr::Half => tr!("180 度"),
            Vr::HalfLeftRight => tr!("180 度 立体 (左右)"),
        }
    }

    pub fn is_vr(self) -> bool {
        self != Vr::Flat
    }

    pub fn is_flat(&self) -> bool {
        *self == Vr::Flat
    }

    /// 前半分だけ (180 度) か
    pub fn half(self) -> bool {
        matches!(self, Vr::Half | Vr::HalfLeftRight)
    }

    pub fn eyes(self) -> Eyes {
        match self {
            Vr::FullTopBottom => Eyes::TopBottom,
            Vr::FullLeftRight | Vr::HalfLeftRight => Eyes::LeftRight,
            _ => Eyes::One,
        }
    }

    /// 範囲と立体の並びから (180 度の上下は、使われていないので 180 度の立体なしに)
    pub fn of(half: bool, eyes: Eyes) -> Vr {
        match (half, eyes) {
            (false, Eyes::One) => Vr::Full,
            (false, Eyes::TopBottom) => Vr::FullTopBottom,
            (false, Eyes::LeftRight) => Vr::FullLeftRight,
            (true, Eyes::LeftRight) => Vr::HalfLeftRight,
            (true, _) => Vr::Half,
        }
    }
}

/// クリップの絵の、VR での向き（クリップの `vr`）。何をするかは、絵の種類 `kind` と、クリップのあるタイムラインが VR かで決まる
/// （どれも、`yaw`・`pitch`・`roll` は「この向きを正面にする」か「この向きに置く」）。
///
/// - VR の絵 + 普通のタイムライン: 普通の画面に切り出す。切り出した画面は、いつもタイムラインと同じ大きさ・縦横比になる（拡大 100% で
///   画面いっぱい）。位置・大きさ・エフェクト・色補正・トランジションは、切り出した画面に掛かる
/// - VR の絵 + VR のタイムライン: 球をまるごと回して、この向きを正面にする（画角は使わない）
/// - 平らな絵（`kind` が `Flat`。文字・画像・普通の動画）+ VR のタイムライン: 空間に浮かぶ平らな画面として置く。`fov` は画面の幅が何度に
///   見えるか、`distance` は画面までの距離。付いていないクリップは、正面の決まった大きさ（`VrView::screen`）で置く
/// - 平らな絵 + 普通のタイムライン: 何もしない
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct VrView {
    /// 絵の種類。素材・グループの種類（`Project::content_vr`）が分かっていれば、そちらを使う
    pub kind: Vr,
    /// 立体の映像で、右目の絵を使う（既定は左目）
    #[serde(default, skip_serializing_if = "is_false")]
    pub right_eye: bool,
    /// 向き（度）。右と上が正
    #[serde(default)]
    pub yaw: f64,
    #[serde(default)]
    pub pitch: f64,
    /// 絵を時計回りに傾ける（度）
    #[serde(default)]
    pub roll: f64,
    /// 画面の長い方の辺に入る角度（度）
    #[serde(default = "VrView::fov_default")]
    pub fov: f64,
    /// 平らな画面を空間に置くときの、見る人からの距離（メートル）。両目の絵のずれ（視差）になる。立体でないタイムラインでは効かない
    #[serde(default = "VrView::distance_default", skip_serializing_if = "VrView::is_distance_default")]
    pub distance: f64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl VrView {
    /// 選べる画角（度）。平らな画面に写すので、180 度に近いほど端が引き伸ばされる
    pub const FOV: (f64, f64) = (10.0, 150.0);
    /// 選べる距離（メートル）
    pub const DISTANCE: (f64, f64) = (0.3, 100.0);
    /// 瞳孔間距離（左右の目の間の幅。mm。タイムラインの `SequenceSettings::vr_ipd`）の、選べる範囲とはじめの値（大人の平均）。
    /// VR の録画は、撮ったカメラの左右の間が人の目と違うことがある（小さいアバターで録ったものなど）ので、広くとる
    pub const IPD: (f64, f64) = (0.0, 500.0);
    pub const IPD_DEFAULT: f64 = 64.0;

    fn fov_default() -> f64 {
        90.0
    }

    fn distance_default() -> f64 {
        2.0
    }

    fn is_distance_default(v: &f64) -> bool {
        *v == VrView::distance_default()
    }

    /// 平らな絵の、はじめの置き方: 正面の 2 m 先に、幅 60 度の画面（映画館の真ん中の席くらい。首を回さずに全部が見える）
    pub fn screen() -> VrView {
        VrView { fov: 60.0, ..VrView::front(Vr::Flat) }
    }

    /// 正面を向いた、画角 90 度
    pub fn front(kind: Vr) -> VrView {
        VrView { kind, right_eye: false, yaw: 0.0, pitch: 0.0, roll: 0.0, fov: VrView::fov_default(), distance: VrView::distance_default() }
    }

    /// 使えない値の名前
    pub fn invalid(&self) -> Option<&'static str> {
        let far = |v: f64| !(-36_000.0..=36_000.0).contains(&v);
        if far(self.yaw) {
            Some("yaw")
        } else if !(-90.0..=90.0).contains(&self.pitch) {
            Some("pitch")
        } else if far(self.roll) {
            Some("roll")
        } else if !(VrView::FOV.0..=VrView::FOV.1).contains(&self.fov) {
            Some("fov")
        } else if !(VrView::DISTANCE.0..=VrView::DISTANCE.1).contains(&self.distance) {
            Some("distance")
        } else {
            None
        }
    }

    /// 平らな画面を、`right`（None は立体でない）の目に見せるときの向き。近いほど・瞳孔間距離 `ipd`（mm）が広いほど、左目では右に、
    /// 右目では左にずれる
    pub fn for_eye(&self, right: Option<bool>, ipd: f64) -> VrView {
        let half = ipd.clamp(VrView::IPD.0, VrView::IPD.1) / 2000.0;
        let shift = if half > 0.0 { (half / self.distance.max(half)).asin().to_degrees() } else { 0.0 };
        VrView { yaw: self.yaw + right.map_or(0.0, |r| if r { -shift } else { shift }), ..*self }
    }

    /// 画面の中心から見る人までの距離（画素）。`w` x `h` は画面の大きさ
    pub fn focal(&self, w: f64, h: f64) -> f64 {
        w.max(h) / 2.0 / (self.fov / 2.0).to_radians().tan()
    }

    /// 画面の点 (右へ x, 上へ y, 奥へ 1。`focal` で割った値) を、映像の中の向き (右, 上, 正面) に直す行列（行ごと）
    pub fn turn(&self) -> [[f64; 3]; 3] {
        let ((sy, cy), (sp, cp), (sr, cr)) = (self.yaw.to_radians().sin_cos(), self.pitch.to_radians().sin_cos(), self.roll.to_radians().sin_cos());
        [
            [cy * cr - sy * sp * sr, -cy * sr - sy * sp * cr, sy * cp],
            [cp * sr, cp * cr, sp],
            [-sy * cr - cy * sp * sr, sy * sr - cy * sp * cr, cy * cp],
        ]
    }

    /// 使う目の絵が、映像の全体のどこにあるか（左上と大きさ。0〜1）
    pub fn part(&self) -> [f64; 4] {
        self.kind.part(self.right_eye)
    }

    /// VR のタイムラインの、`right`（None は立体でない）の目に使う絵が、映像の全体のどこにあるか。立体でない映像は、どちらの目にも同じ絵
    pub fn part_for(&self, right: Option<bool>) -> [f64; 4] {
        self.kind.part(right.unwrap_or(self.right_eye))
    }
}

impl Vr {
    /// 片目の絵が、映像の全体のどこにあるか（左上と大きさ。0〜1）
    pub fn part(self, right: bool) -> [f64; 4] {
        let at = if right { 0.5 } else { 0.0 };
        match self.eyes() {
            Eyes::One => [0.0, 0.0, 1.0, 1.0],
            Eyes::TopBottom => [0.0, at, 1.0, 0.5],
            Eyes::LeftRight => [at, 0.0, 0.5, 1.0],
        }
    }

    /// 絵の横に入る方位（度）
    pub fn span(self) -> f64 {
        if self.half() { 180.0 } else { 360.0 }
    }

    /// 映像の全体の中の点（0〜1）が、どちらの目の、どの向き (右, 上, 正面) か
    pub fn direction(self, x: f64, y: f64) -> (bool, [f64; 3]) {
        let right = match self.eyes() {
            Eyes::One => false,
            Eyes::TopBottom => y >= 0.5,
            Eyes::LeftRight => x >= 0.5,
        };
        let [px, py, pw, ph] = self.part(right);
        let lon = ((x - px) / pw - 0.5) * self.span().to_radians();
        let lat = (0.5 - (y - py) / ph) * std::f64::consts::PI;
        (right, [lon.sin() * lat.cos(), lat.sin(), lon.cos() * lat.cos()])
    }

    /// 向き `d`（長さは問わない）が、`right` の目の絵の、映像の全体の中のどこ（0〜1）か。180 度の映像の後ろの側は None
    pub fn spot(self, right: bool, d: [f64; 3]) -> Option<(f64, f64)> {
        let [px, py, pw, ph] = self.part(right && self.eyes() != Eyes::One);
        let u = d[0].atan2(d[2]).to_degrees() / self.span() + 0.5;
        let v = 0.5 - d[1].atan2(d[0].hypot(d[2])) / std::f64::consts::PI;
        (0.0..=1.0).contains(&u).then_some((px + u * pw, py + v * ph))
    }
}

/// VR のタイムライン（`w` x `h`）で、平らな絵を置く枠の大きさ（タイムラインの画素）: タイムラインに収まる、いちばん大きい 16:9。
/// 枠の幅が `VrView::fov` に見える。文字の大きさ・位置（タイムラインの画素）は、この枠の中の値になる
pub fn canvas(w: u32, h: u32) -> (u32, u32) {
    let cw = (w as f64).min(h as f64 * 16.0 / 9.0);
    ((((cw / 2.0).round() as u32) * 2).max(2), (((cw * 9.0 / 32.0).round() as u32) * 2).max(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 画面の中心から (x, y) の点に見える向き (方位, 高さ)
    fn look(v: &VrView, x: f64, y: f64) -> (f64, f64) {
        let d = v.turn().map(|r| r[0] * x + r[1] * y + r[2]);
        (d[0].atan2(d[2]).to_degrees(), d[1].atan2(d[0].hypot(d[2])).to_degrees())
    }

    #[test]
    fn turn_directions() {
        let near = |a: (f64, f64), b: (f64, f64)| assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9, "{a:?} と {b:?}");
        let v = VrView::front(Vr::Full);
        near(look(&v, 0.0, 0.0), (0.0, 0.0));
        near(look(&v, 1.0, 0.0), (45.0, 0.0));
        near(look(&v, 0.0, 1.0), (0.0, 45.0));
        near(look(&VrView { yaw: 30.0, pitch: 20.0, ..v }, 0.0, 0.0), (30.0, 20.0));
        near(look(&VrView { yaw: 100.0, ..v }, 1.0, 0.0), (145.0, 0.0));
        near(look(&VrView { pitch: 20.0, ..v }, 0.0, 20f64.to_radians().tan()), (0.0, 40.0));
        // 絵を時計回りに 90 度傾けると、上にあったものが右に来る = 右の点に、上が見える
        near(look(&VrView { roll: 90.0, ..v }, 1.0, 0.0), (0.0, 45.0));
        // どの向きでも、長さと角度は変わらない (直交行列)
        let m = VrView { yaw: 123.0, pitch: -50.0, roll: 17.0, ..v }.turn();
        for i in 0..3 {
            for j in 0..3 {
                let dot: f64 = (0..3).map(|k| m[i][k] * m[j][k]).sum();
                assert!((dot - f64::from(i == j)).abs() < 1e-12);
            }
        }
        assert!((v.focal(1920.0, 1080.0) - 960.0).abs() < 1e-9 && (v.focal(1080.0, 1920.0) - 960.0).abs() < 1e-9);
    }

    #[test]
    fn saved_form() {
        let v: VrView = serde_json::from_str(r#"{"kind": "180_lr"}"#).unwrap();
        assert_eq!(v, VrView::front(Vr::HalfLeftRight));
        assert_eq!(serde_json::to_string(&VrView { right_eye: true, yaw: 26.5, ..v }).unwrap(), r#"{"kind":"180_lr","right_eye":true,"yaw":26.5,"pitch":0.0,"roll":0.0,"fov":90.0}"#);
        assert_eq!([VrView { distance: 0.0, ..v }, VrView { pitch: 91.0, ..v }, VrView { fov: 5.0, ..v }, VrView { yaw: f64::NAN, ..v }, v, VrView::screen()].map(|v| v.invalid()), [Some("distance"), Some("pitch"), Some("fov"), Some("yaw"), None, None]);
        // 空間に置く平らな画面
        assert_eq!(serde_json::to_string(&VrView { distance: 1.5, ..VrView::screen() }).unwrap(), r#"{"kind":"flat","yaw":0.0,"pitch":0.0,"roll":0.0,"fov":60.0,"distance":1.5}"#);
        assert_eq!(serde_json::from_str::<VrView>(r#"{"kind": "flat", "fov": 60}"#).unwrap(), VrView::screen());
    }

    /// 映像の中の点と向きの行き来。上下左右の並び・180 度と 360 度
    #[test]
    fn spots_and_directions() {
        let near = |a: (f64, f64), b: (f64, f64)| assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9, "{a:?} と {b:?}");
        for (kind, right, d, at) in [
            (Vr::Full, false, [0.0, 0.0, 1.0], (0.5, 0.5)),
            (Vr::Full, false, [1.0, 0.0, 0.0], (0.75, 0.5)),
            (Vr::Half, false, [1.0, 0.0, 0.0], (1.0, 0.5)),
            (Vr::HalfLeftRight, false, [0.0, 0.0, 1.0], (0.25, 0.5)),
            (Vr::HalfLeftRight, true, [0.0, 0.0, 2.0], (0.75, 0.5)),
            (Vr::FullTopBottom, true, [0.0, 1.0, 1.0], (0.5, 0.5 + 0.125)),
        ] {
            near(kind.spot(right, d).unwrap(), at);
        }
        assert_eq!(Vr::Half.spot(false, [0.1, 0.0, -1.0]), None);
        for kind in Vr::ALL.into_iter().filter(|k| k.is_vr()) {
            for (x, y) in [(0.1, 0.2), (0.4, 0.45), (0.6, 0.7), (0.95, 0.9)] {
                let (right, d) = kind.direction(x, y);
                near(kind.spot(right, d).unwrap(), (x, y));
            }
        }
        // 視差: 近い画面は、左目では右、右目では左に見える。2 m で片目 0.917 度
        let v = VrView::screen();
        let near = |v: &VrView, right: bool, ipd: f64| v.for_eye(Some(right), ipd).yaw;
        let (l, r) = (near(&v, false, VrView::IPD_DEFAULT), near(&v, true, VrView::IPD_DEFAULT));
        // 瞳孔間距離: 広いほどずれる。0 なら無限の遠く
        assert!((near(&v, false, 128.0) - 1.8339).abs() < 1e-3 && near(&v, false, 0.0) == 0.0 && near(&VrView { distance: 0.3, ..v }, true, 500.0) > -57.0);
        assert!((l - 0.9168).abs() < 1e-3 && l == -r && v.for_eye(None, 64.0).yaw == 0.0 && near(&VrView { distance: 100.0, ..v }, false, 64.0) < 0.02);
        assert_eq!((canvas(7680, 4320), canvas(8192, 4096), canvas(4096, 4096), canvas(1920, 1080)), ((7680, 4320), (7282, 4096), (4096, 2304), (1920, 1080)));
    }
}

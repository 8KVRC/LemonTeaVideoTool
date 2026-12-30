//! 飾りのあるトランジション（流れ星・猫・ハート・肉球・桜吹雪・きらめき・シャボン玉・花火・リボン・雪の結晶・音符・にじ・ペンライト・
//! 万華鏡・魔法陣・水彩・果物と野菜）。CPU の合成（`compose.rs`）と GPU の合成（`gpu.rs`）で同じものを使う。
//!
//! 進み具合 p（0→1）から、その瞬間の「場面」（`Scene`）を作る。場面は次の 4 つでできている。
//! - 画面全体の式（`Field`）: 画素ごとに、次の映像の見える割合と、上に重ねる光・色を返す
//! - 窓（`windows`）: 次の映像がのぞく形（ハート・肉球・シャボン玉など）。中の絵を少し曲げられる（レンズ）
//! - 粒（`sprites`）: 上に重ねる飾り（`decor`）
//! - 明るさ（`gain`）: 前と次の映像に掛ける明るさ（花火のときに少し暗くするなど）
//!
//! 描く順: 窓の画像（割合・絵のずれ）を作る → 前の映像 × (1 - 割合) と 次の映像 × 割合 を足す（`timeline::Reveal`）→ 光 → 粒
//! （`LayerContent::Decor`）。足し合わせなので、透明な所のあるクリップでも正しく入れ替わる。
//! p = 0 では前の映像だけ、p が `done` を過ぎると次の映像だけ（飾りは最後まで残ることがある）。
//! 形も動きもすべて式で決まる（同じ p なら同じ絵）。
//!
//! 場面は「画面」の中で動く。普通の動画では絵の全体、VR の映像では正面の見える範囲で、VR ではその外側にも続きを描く（`crate::wide`）。
//! 下の式の位置は、どれも画面の左上から。外側に足す分（`Size::wide` のとき）は、画面の中の粒と窓を変えない

use crate::decor::{Fit, Sprite, film, mix, mix3, rnd, shape, smooth};
use crate::wide::{Area, far};
use lemonteavideo_core::TransitionKind;
use std::f32::consts::{PI, TAU};

/// 次の映像が画面をすっかり覆う進み具合（どの縦横比でも、この前に覆い終わる。試験 `every_scene_covers_the_screen`）。
/// 過ぎたら窓を描かない（大きく広がった窓を描き続けると遅い）
fn done(kind: TransitionKind, wide: bool) -> f32 {
    use TransitionKind::*;
    if wide {
        // 外側の端まで覆う時刻
        return match kind {
            ShootingStar => 0.97,
            Cat => 0.985,
            PawPrints => 0.92,
            Hearts => 0.92,
            Sakura => 0.94,
            Glitter => 0.89,
            Bubbles => 0.915,
            Fireworks => 0.785,
            Ribbons => 0.95,
            SnowCrystals => 0.76,
            MusicNotes => 0.97,
            Rainbow => 0.98,
            Penlights => 0.80,
            MagicCircle => 0.97,
            Lemon => 0.955,
            Orange => 0.93,
            Apple => 0.90,
            Grapes => 0.92,
            Pineapple => 0.98,
            Peach => 0.95,
            Cherries => 0.93,
            Carrot => 0.92,
            _ => 1.0,
        };
    }
    match kind {
        ShootingStar => 0.93,
        Cat => 0.98,
        PawPrints => 0.92,
        Hearts => 0.90,
        Sakura => 0.89,
        Glitter => 0.86,
        Bubbles => 0.89,
        Fireworks => 0.73,
        Ribbons => 0.75,
        SnowCrystals => 0.74,
        MusicNotes => 0.96,
        Rainbow => 0.97,
        Penlights => 0.76,
        MagicCircle => 0.93,
        Lemon => 0.93,
        Orange => 0.92,
        Apple => 0.86,
        Grapes => 0.92,
        Pineapple => 0.965,
        Peach => 0.94,
        Cherries => 0.92,
        Carrot => 0.91,
        _ => 1.0,
    }
}

/// 画面全体の式の番号（GPU の `dc_field` の m.x と同じ）
pub mod field {
    pub const STAR_TAIL: u32 = 1;
    pub const WIND: u32 = 2;
    pub const RIBBON: u32 = 3;
    pub const RAINBOW: u32 = 4;
    pub const LIVE: u32 = 5;
    pub const FLASH: u32 = 6;
    pub const MAGIC: u32 = 7;
    pub const MIRROR: u32 = 8;
    /// 輪切りの房が開く（レモン）
    pub const IRIS: u32 = 9;
    /// 列ごとに横切る（オレンジ・にんじん）
    pub const LANES: u32 = 10;
    /// かじった跡（りんご）
    pub const BITES: u32 = 11;
    /// 皮のひし形（パイナップル）
    pub const SCALES: u32 = 12;
    /// 川の水面（桃。割合は 0 のまま）
    pub const RIVER: u32 = 13;
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub kind: u32,
    pub p: [f32; 20],
    /// 画面の外側を縮めて見る度合い（`Area::near`。0 なら縮めない）
    pub near: f32,
}

/// ある時点の場面（粒と窓の位置・大きさは、絵の全体の画素）
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub area: Area,
    pub field: Option<Field>,
    /// 次の映像がのぞく形。`c0` = (ふくらみ, レンズの強さ, -)。順に重ねる
    pub windows: Vec<Sprite>,
    pub sprites: Vec<Sprite>,
    /// 前・次の映像の明るさ
    pub gain: [f32; 2],
    /// 次の映像が画面をすっかり覆った（前の映像は見えない）
    pub done: bool,
}

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const CREAM: [f32; 3] = [1.0, 0.97, 0.84];
const GOLD: [f32; 3] = [1.0, 0.86, 0.42];
const PINK: [f32; 3] = [1.0, 0.66, 0.80];
const ROSE: [f32; 3] = [1.0, 0.36, 0.55];
const SKY: [f32; 3] = [0.60, 0.84, 1.0];
const LAV: [f32; 3] = [0.79, 0.71, 1.0];
const MINT: [f32; 3] = [0.62, 0.94, 0.82];
const PEACH: [f32; 3] = [1.0, 0.78, 0.62];

fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
/// 行き過ぎて戻る
fn back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 2.70158 * t * t * t + 1.70158 * t * t
}
/// 0 → 1 → 0 の山
fn bell(t: f32) -> f32 {
    if !(0.0..=1.0).contains(&t) { 0.0 } else { (t * PI).sin() }
}
fn span(a: f32, b: f32, x: f32) -> f32 {
    ((x - a) / (b - a)).clamp(0.0, 1.0)
}

/// 画面の寸法
struct Size {
    w: f32,
    h: f32,
    /// 短い辺と、短い辺が 1080 のときの 1 画素
    d: f32,
    px: f32,
    diag: f32,
    /// 画面と、その外側
    area: Area,
    wide: bool,
    /// 絵の全体の左・上・右・下（画面の左上から）
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    /// 進み具合と、絵の全体を覆い終える時刻
    p: f32,
    end: f32,
    /// 画面の縁を出た境目を速く広げる度合い（`Area::near`）: はじめはゆるく、終わりに近いほど強い（外側の端に、終わりまでに届くように）
    k: f32,
    /// 並んだものが出てくる順を、外側で縮める度合い
    order: f32,
}

fn size(kind: TransitionKind, p: f32, area: &Area) -> Size {
    let (w, h) = (area.size[0] as f32, area.size[1] as f32);
    let d = w.min(h);
    let [x0, y0, x1, y1] = area.bounds();
    let end = done(kind, true) - 0.012;
    let (k, order) = if area.wide { (d * mix(0.55, 0.03, smooth(done(kind, false) * 0.55, end, p)), d * crate::wide::ORDER) } else { (0.0, 0.0) };
    Size { p, end, w, h, d, px: d / 1080.0, diag: (w * w + h * h).sqrt(), area: *area, wide: area.wide, x0, y0, x1, y1, k, order }
}

impl Size {
    /// (cx, cy) から広がる大きな窓の、大きさの倍率: 画面では縁まで広がって終わるものを、VR では、画面を出るころ（`from`）から速く広げて、
    /// 終わりまでに絵の端まで覆う
    fn reach(&self, cx: f32, cy: f32, from: f32) -> f32 {
        if !self.wide {
            return 1.0;
        }
        let corner = |x0: f32, y0: f32, x1: f32, y1: f32| (cx - x0).max(x1 - cx).hypot((cy - y0).max(y1 - cy));
        1.0 + (corner(self.x0 - self.seam(), self.y0, self.x1 + self.seam(), self.y1) / corner(0.0, 0.0, self.w, self.h) - 1.0) * span(from, self.end, self.p).powi(2)
    }
    /// 画面の中での位置を、縁を出たものは遠くへ広げる（`Area::near` の逆。画面の中では何もしない）
    fn out(&self, q: [f32; 2]) -> [f32; 2] {
        [far(q[0], self.w, self.k), far(q[1], self.h, self.k)]
    }
    /// 外側の位置を、出てくる順を決めるために縁の近くに縮めたもの（画面の中では何もしない）
    fn near(&self, x: f32, y: f32) -> [f32; 2] {
        if self.wide { [crate::wide::near(x, self.w, self.order), crate::wide::near(y, self.h, self.order)] } else { [x, y] }
    }
    /// 間隔 `cell` で並んだものの番号の範囲（`lo`〜`hi` は画面の中の分）を、絵の全体に広げる
    fn cells(&self, cell: f32, lo: i32, hi: i32, down: bool) -> std::ops::Range<i32> {
        if !self.wide {
            return lo..hi;
        }
        let (a, b) = if down { (self.y0, self.y1) } else { (self.x0, self.x1) };
        lo.min((a / cell).floor() as i32 - 1)..hi.max((b / cell).ceil() as i32 + 2)
    }
    /// 360 度の絵の左右の端の先で、反対側と混ぜるのに読む幅（`Area::seam`）
    fn seam(&self) -> f32 {
        if self.area.around { crate::wide::SEAM * (self.x1 - self.x0) } else { 0.0 }
    }
    /// 高い所の行では、横幅を広げた窓を並べるので、`i` 番目を飛ばす（`wide::Area::squash`）
    fn skip(&self, i: i32, y: f32) -> bool {
        let k = self.area.squash(y);
        self.wide && k >= 2.0 && i.rem_euclid(k as i32) != 0
    }
    /// 端から端へ横切るものの進み `t`（0→1 で画面の端から端）が、描く範囲か。VR では、画面の外側まで続ける
    fn passing(&self, t: f32) -> bool {
        if self.wide { (-0.45..1.45).contains(&t) } else { (0.0..1.0).contains(&t) }
    }
    /// 横切るものの大きさの倍率（VR では、外側でふくらんで出て、縮んで消える）
    fn passing_size(&self, t: f32) -> f32 {
        if self.wide { smooth(-0.45, -0.32, t) * smooth(1.45, 1.32, t) * smooth(0.0, 0.05, self.p) * smooth(0.985, 0.90, self.p) } else { 1.0 }
    }
    /// 画面の外でふっと現れるものの大きさの倍率（普通の動画では見えない所なので 1）
    fn emerge(&self, t: f32) -> f32 {
        if self.wide { ease_out(t) } else { 1.0 }
    }
}

fn window(shape_id: u32, x: f32, y: f32, r: f32, rot: f32, inflate: f32, lens: f32) -> Sprite {
    let mut s = Sprite::new(shape_id, x, y, r, rot, [inflate, lens, 0.0], [0.0; 3], 1.0);
    s.half = [s.half[0] + inflate * r, s.half[1] + inflate * r];
    s
}

/// 窓の 1 画素: (覆う割合, 絵をずらす量 x, y)。GPU の `fs_window` と同じ式
pub fn window_px(s: &Sprite, x: f32, y: f32) -> (f32, f32, f32) {
    let (dx, dy) = (x - s.at[0], y - s.at[1]);
    let (u, v) = (s.m[0] * dx + s.m[1] * dy, s.m[2] * dx + s.m[3] * dy);
    let d = crate::decor::sdf(s.shape, u, v, &s.k) - s.c0[0];
    let c = crate::decor::cover(d, s.soft) * s.alpha;
    let r2 = (u * u + v * v).min(1.4);
    // ガラス玉のように、中ほどは大きく、縁は縮んで見える
    let f = s.c0[1] * (r2 * r2 - 0.35);
    (c, dx * f, dy * f)
}

/// 進み具合 `p`（0→1）の場面。`area` は場面を動かす画面と、絵の全体。飾りのないトランジションなら何もしない場面
pub fn scene(kind: TransitionKind, p: f32, area: &Area) -> Scene {
    let s = size(kind, p, area);
    let mut o = Scene { area: *area, gain: [1.0, 1.0], done: p >= done(kind, area.wide), ..Default::default() };
    match kind {
        TransitionKind::ShootingStar => shooting_star(p, &s, &mut o),
        TransitionKind::Cat => cat(p, &s, &mut o),
        TransitionKind::PawPrints => paws(p, &s, &mut o),
        TransitionKind::Hearts => hearts(p, &s, &mut o),
        TransitionKind::Sakura => sakura(p, &s, &mut o),
        TransitionKind::Glitter => glitter(p, &s, &mut o),
        TransitionKind::Bubbles => bubbles(p, &s, &mut o),
        TransitionKind::Fireworks => fireworks(p, &s, &mut o),
        TransitionKind::Ribbons => ribbon(p, &s, &mut o),
        TransitionKind::SnowCrystals => snow(p, &s, &mut o),
        TransitionKind::MusicNotes => music(p, &s, &mut o),
        TransitionKind::Rainbow => rainbow(p, &s, &mut o),
        TransitionKind::Penlights => penlight(p, &s, &mut o),
        TransitionKind::MagicCircle => magic(p, &s, &mut o),
        TransitionKind::Kaleidoscope => mirrors(p, &s, &mut o),
        TransitionKind::Lemon => lemon(p, &s, &mut o),
        TransitionKind::Orange => orange(p, &s, &mut o),
        TransitionKind::Apple => apple(p, &s, &mut o),
        TransitionKind::Grapes => grapes(p, &s, &mut o),
        TransitionKind::Pineapple => pineapple(p, &s, &mut o),
        TransitionKind::Peach => peach(p, &s, &mut o),
        TransitionKind::Cherries => cherries(p, &s, &mut o),
        TransitionKind::Carrot => carrot(p, &s, &mut o),
        _ => {}
    }
    if o.done {
        o.windows.clear();
    }
    if area.wide {
        spread(&mut o);
    }
    o
}

/// VR の場面の仕上げ: 粒と窓を絵の全体の位置に直し、高い所のものは横に広げ（見上げたときに同じ形に見えるように）、真上と真下の近くの粒は
/// 消す。360 度では、端に掛かるものを反対側にも描く
fn spread(o: &mut Scene) {
    let a = o.area;
    let (turn, bottom) = (a.all[0] as f32, a.size[1] as f32);
    for (n, list) in [&mut o.sprites, &mut o.windows].into_iter().enumerate() {
        let mut more = Vec::with_capacity(list.len());
        for s in list.drain(..) {
            // 消えきって大きさのない粒は、1 画素の点に見えることがある
            if s.half[0].min(s.half[1]) < 0.15 {
                continue;
            }
            let (k, fade) = match s.fit {
                Fit::Plain => (1.0, 1.0),
                Fit::Squash if n == 1 => (a.squash(s.at[1]), 1.0),
                Fit::Squash => {
                    // 画面の外の大きな粒は、真上や真下に近い側の縁の高さで消す（極に掛かると、細い筋に見える）
                    let (y, r) = (s.at[1], 0.7 * s.half[1]);
                    (a.squash(y), a.fade(if y < 0.0 { y - r } else if y > bottom { y + r } else { y }))
                }
            };
            let s = Sprite { at: [s.at[0] + a.at[0], s.at[1] + a.at[1]], m: [s.m[0] / k, s.m[1], s.m[2] / k, s.m[3]], half: [s.half[0] * k, s.half[1]], alpha: s.alpha * fade, ..s };
            let wrap = if !a.around || s.at[0] < -0.25 * turn || s.at[0] > 1.25 * turn {
                0.0
            } else if s.at[0] - s.half[0] < 1.0 {
                turn
            } else if s.at[0] + s.half[0] > turn - 1.0 {
                -turn
            } else {
                0.0
            };
            more.push(s);
            if wrap != 0.0 {
                more.push(Sprite { at: [s.at[0] + wrap, s.at[1]], ..s });
            }
        }
        *list = more;
    }
}

// ---------------------------------------------------------------------------------------------
// 流れ星: 星が光の尾を引いて横切り、通った跡の光の筋が開いて次の映像になる

/// 星が画面を横切り終わる割合と、通ってから開ききるまでの割合
const STAR_PASS: f32 = 0.53;
const STAR_OPEN: f32 = 0.45;
/// 星が道のり `a` を通る時刻。両端の先（VR の画面の外側）では、光の筋が続けて伸びていく。始まりの手前は、開いた光の縁が折れないように
/// なめらかに折り返す
fn star_pass(a: f32) -> f32 {
    let t = 0.03 - a;
    if t > 0.0 {
        // 0.03 での値と傾きをそのまま続けて、0.07 手前から逆に増やす
        let (v, k) = (STAR_PASS * 0.03f32.powf(1.0 / 1.2), STAR_PASS / 1.2 * 0.03f32.powf(1.0 / 1.2 - 1.0));
        let c = t.min(0.07);
        (v - k * c + k * c * c / 0.14).max(0.0) + 0.4 * (t - c) * (t - c)
    } else {
        STAR_PASS * a.powf(1.0 / 1.2)
    }
}

/// 道の曲がり。両端の先では、まっすぐに直っていく
fn star_sag(a: f32, sag: f32) -> f32 {
    let (c, t) = (a.clamp(0.0, 1.0), (-a).max(a - 1.0).max(0.0));
    sag * 4.0 * (c * (1.0 - c) - t * (-6.0 * t).exp())
}

fn shooting_star(p: f32, s: &Size, o: &mut Scene) {
    let (p0, p1) = ([-0.10 * s.w, 0.17 * s.h], [1.12 * s.w, 0.74 * s.h]);
    let l = ((p1[0] - p0[0]).powi(2) + (p1[1] - p0[1]).powi(2)).sqrt();
    let e = [(p1[0] - p0[0]) / l, (p1[1] - p0[1]) / l];
    let n = [-e[1], e[0]];
    let sag = 0.075 * s.diag;
    let far = [[0.0, 0.0], [s.w, 0.0], [0.0, s.h], [s.w, s.h]]
        .iter()
        .map(|c| ((c[0] - p0[0]) * n[0] + (c[1] - p0[1]) * n[1]).abs())
        .fold(0.0f32, f32::max)
        + sag;
    let mut q = [0f32; 20];
    q[..12].copy_from_slice(&[p0[0], p0[1], e[0], e[1], l, sag, far * 1.04, p, s.px, STAR_PASS, STAR_OPEN, if s.wide { 1.0 } else { 0.0 }]);
    o.field = Some(Field { kind: field::STAR_TAIL, p: q, near: s.k });
    // 道のり a (0〜1) の位置。画面の外側では、まっすぐに直っていく
    let at = |a: f32, side: f32| -> [f32; 2] {
        let b = if s.wide { -star_sag(a, sag) } else { -sag * 4.0 * a * (1.0 - a) } + side;
        s.out([p0[0] + e[0] * a * l + n[0] * b, p0[1] + e[1] * a * l + n[1] * b])
    };
    let dir = |a: f32| -> f32 {
        let db = -sag * 4.0 * (1.0 - 2.0 * a) / l;
        (e[1] + n[1] * db).atan2(e[0] + n[0] * db)
    };
    let pass = |a: f32| if s.wide { star_pass(a) } else { STAR_PASS * a.max(0.0).powf(1.0 / 1.2) };
    // 先に小さな流れ星
    for i in 0..6u32 {
        let t = (p - (0.02 + 0.09 * i as f32 + 0.03 * rnd(1, i))) / 0.30;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let side = (rnd(2, i) - 0.5) * 1.1 * s.h;
        let a = -0.1 + 1.2 * t + 0.25 * (rnd(3, i) - 0.5);
        let c = at(a.clamp(-0.2, 1.2), side);
        let r = (90.0 + 110.0 * rnd(4, i)) * s.px;
        let ang = dir(a.clamp(0.0, 1.0));
        let al = bell(t) * 0.85;
        o.sprites.push(Sprite::scaled(shape::STREAK, c[0] - ang.cos() * r, c[1] - ang.sin() * r, r, 5.0 * s.px, ang, CREAM, SKY, al));
        o.sprites.push(Sprite::new(shape::SPARK, c[0], c[1], 22.0 * s.px, 0.0, CREAM, SKY, al));
    }
    // 星くず: 通った所から散って、またたきながら落ちる
    for i in 0..if s.wide { 420 } else { 230u32 } {
        let a = 0.03 + 0.94 * rnd(10, i);
        // 230 個から先は、道の両端の先（画面の外側）に
        let a = if i < 230 { a } else if i % 2 == 0 { -0.32 * a } else { 0.96 + 0.26 * a };
        let life = 0.24 + 0.30 * rnd(11, i);
        let t = (p - pass(a)) / life;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let up = rnd(12, i) * 2.0 - 1.0;
        // 開く縁に乗って離れていく
        let open = far * ((p - pass(a)) / STAR_OPEN).clamp(0.0, 1.0).powf(2.4);
        let b = up * 26.0 * s.px + up.signum() * open * (0.72 + 0.5 * rnd(13, i)) + up * 150.0 * s.px * ease_out(t);
        let c = at(a - 0.05 * t * rnd(14, i), b);
        let y = c[1] + 70.0 * s.px * t * t;
        let tw = 0.55 + 0.45 * ((t * (5.0 + 5.0 * rnd(15, i)) + rnd(16, i)) * TAU).sin();
        let r = (9.0 + 31.0 * rnd(17, i).powi(3)) * s.px * (1.0 - 0.5 * t) * (0.6 + 0.4 * tw);
        let col = [CREAM, GOLD, PINK, SKY, LAV][(rnd(18, i) * 5.0) as usize % 5];
        let al = smooth(0.0, 0.08, t) * (1.0 - t).powf(0.7) * tw;
        if rnd(19, i) < 0.72 {
            o.sprites.push(Sprite::new(shape::SPARK, c[0], y, r * 1.9, 0.0, col, col, al));
        } else {
            o.sprites.push(Sprite::new(shape::STAR, c[0], y, r * 0.72, t * 4.0 + rnd(20, i) * 6.0, mix3(col, WHITE, 0.45), col, al).k([0.0, 0.5, 0.0, 0.0]));
        }
    }
    // 外側の空にも、またたきと小さな流れ星
    s.area.scatter(90, 700, |id, x, y| {
        let q = s.near(x, y);
        let a = ((q[0] - p0[0]) * e[0] + (q[1] - p0[1]) * e[1]) / l;
        let t = (p - (pass(a) - 0.06 + 0.22 * rnd(703, id)).clamp(0.005, 0.70)) / (0.18 + 0.10 * rnd(704, id));
        if (0.0..1.0).contains(&t) {
            let col = [CREAM, GOLD, PINK, SKY, LAV][id as usize % 5];
            o.sprites.push(Sprite::new(shape::SPARK, x, y + 40.0 * s.px * t, (16.0 + 40.0 * rnd(705, id).powi(3)) * s.px * bell(t), 0.0, col, col, bell(t)));
        }
    });
    s.area.scatter(7, 706, |id, x, y| {
        let t = (p - 0.02 - 0.55 * rnd(709, id)) / 0.30;
        if (0.0..1.0).contains(&t) {
            let ang = e[1].atan2(e[0]) + 0.30 * (rnd(710, id) - 0.5);
            let (dx, dy, far) = (ang.cos(), ang.sin(), 0.62 * s.w * (t - 0.5));
            let r = (90.0 + 110.0 * rnd(711, id)) * s.px;
            let al = bell(t) * 0.85;
            o.sprites.push(Sprite::scaled(shape::STREAK, x + dx * (far - r), y + dy * (far - r), r, 5.0 * s.px, ang, CREAM, SKY, al));
            o.sprites.push(Sprite::new(shape::SPARK, x + dx * far, y + dy * far, 22.0 * s.px, 0.0, CREAM, SKY, al));
        }
    });
    // 主役の星
    let a = (p / STAR_PASS).powf(1.2);
    if a < 1.15 {
        let show = if s.wide { smooth(0.0, 0.025, p) } else { 1.0 };
        let c = at(a, 0.0);
        let ang = dir(a.clamp(0.0, 1.0));
        let r = 0.17 * l;
        for (k, hw, c0, c1, al) in [(1.5, 60.0, SKY, LAV, 0.55), (1.2, 40.0, PINK, SKY, 0.75), (0.9, 24.0, CREAM, GOLD, 1.0)] {
            o.sprites.push(Sprite::scaled(shape::STREAK, c[0] - ang.cos() * r * k, c[1] - ang.sin() * r * k, r * k, hw * s.px, ang, c0, c1, al * show));
        }
        o.sprites.push(Sprite::new(shape::GLOW, c[0], c[1], 210.0 * s.px, 0.0, CREAM, GOLD, 0.85 * show));
        let tw = 0.9 + 0.1 * (p * 90.0).sin();
        o.sprites.push(Sprite::new(shape::SPARK, c[0], c[1], 200.0 * s.px * tw, 0.0, CREAM, GOLD, 0.8 * show));
        o.sprites.push(Sprite::new(shape::STAR, c[0], c[1], 54.0 * s.px, p * 13.0, [1.0, 0.99, 0.90], [1.0, 0.86, 0.38], show).k([0.0, 0.45, 0.8, 0.0]));
    }
}

/// 流れ星の跡 (割合, 光)
fn field_star_tail(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (l, sag, far, p, px) = (q[4], q[5], q[6], q[7], q[8]);
    let (dx, dy) = (x - q[0], y - q[1]);
    let a = (dx * q[2] + dy * q[3]) / l;
    let ac = a.clamp(0.0, 1.0);
    let mut b = (-dx * q[3] + dy * q[2]) + sag * 4.0 * ac * (1.0 - ac);
    let mut tau = p - q[9] * ac.powf(1.0 / 1.2);
    if q[11] > 0.0 {
        // 道の両端の先（VR の画面の外側）
        let t = (-a).max(a - 1.0).max(0.0);
        b -= sag * 4.0 * t * (-6.0 * t).exp();
        tau -= star_pass(a) - q[9] * ac.powf(1.0 / 1.2);
    }
    if tau <= 0.0 {
        return (0.0, [0.0; 4]);
    }
    let open = far * (tau / q[10]).min(1.0).powf(2.4);
    let d = b.abs() - open;
    let m = smooth(3.0 * px + open * 0.012, -3.0 * px - open * 0.012, d);
    // 縁の光。開くにつれて薄れる
    let k = 1.0 - smooth(0.10, 0.75, open / far);
    let rim = (-d.abs() / (9.0 * px + open * 0.10)).exp() * 0.62 * k;
    let core = (-d.abs() / (2.4 * px)).exp() * 0.95 * k;
    // 通ったすぐあとの、光の筋
    let trail = (-(b / (16.0 * px + 240.0 * px * tau)).powi(2)).exp() * (-tau * 10.0).exp();
    let tint = mix3(film(ac * 1.1 + b.signum() * 0.12 + p * 0.4), WHITE, 0.55);
    let g = (rim + core + trail).min(1.0);
    let c = mix3(tint, WHITE, (core + trail * 0.6).min(1.0));
    (m, [c[0] * g, c[1] * g, c[2] * g, g])
}

// ---------------------------------------------------------------------------------------------
// 猫: 猫の顔がぽんと出てまばたきし、顔が窓になって広がる

fn cat(p: f32, s: &Size, o: &mut Scene) {
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let r0 = 0.30 * s.d;
    let cover_r = s.diag * 0.5 / 0.60;
    let t = span(0.60, 0.98, p);
    let grow = t.powf(2.4);
    // 出るとき・まばたきのあと・広がる前に、弾む
    let pop = back(span(0.0, 0.13, p));
    let sq = 0.07 * ((p - 0.13).max(0.0) * 34.0).sin() * (-(p - 0.13).max(0.0) * 13.0).exp() - 0.10 * bell(span(0.52, 0.63, p));
    let r = r0 * pop * (1.0 + 0.03 * bell(span(0.30, 0.42, p))) * (1.0 - grow) + cover_r * grow;
    if r < 1.0 {
        return;
    }
    let r = r * s.reach(cx, cy, 0.80);
    let (rx, ry) = (r * (1.0 - sq), r * (1.0 + sq));
    let rot = 0.11 * ((p - 0.02) * 21.0).sin() * (1.0 - span(0.40, 0.58, p)) * span(0.0, 0.10, p);
    let y = cy - 0.03 * s.d * (1.0 - grow) - 0.06 * s.d * bell(span(0.0, 0.16, p)) - 0.17 * r * grow * 0.4;
    // 周りに肉球とハートがぽんぽんと出る
    for i in 0..12u32 {
        let t = (p - 0.08 - 0.022 * i as f32) / 0.46;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let ang = (i as f32 + 0.35 * (rnd(41, i) - 0.5)) / 12.0 * TAU - 1.3;
        let far = (0.43 + 0.13 * rnd(42, i)) * s.d * (0.75 + 0.25 * ease_out(t * 2.5));
        let (x, yy) = (cx + ang.cos() * far * 1.35, cy + ang.sin() * far * 0.92);
        let k = back(t * 4.0) * (1.0 - smooth(0.72, 1.0, t));
        let col = [PINK, PEACH, SKY, LAV, MINT, GOLD][i as usize % 6];
        let r = (34.0 + 20.0 * rnd(43, i)) * s.px * k;
        let sh = if i % 3 == 1 { shape::HEART } else { shape::PAW };
        o.sprites.push(Sprite::new(sh, x, yy, r, (rnd(44, i) - 0.5) * 1.0 + 0.2 * (p * 20.0 + i as f32).sin(), mix3(col, WHITE, 0.2), col, 1.0).k([0.16, 0.0, 0.0, 0.0]));
    }
    s.area.scatter(12, 712, |id, x, y| {
        let t = (p - 0.08 - 0.34 * rnd(715, id)) / 0.46;
        if (0.0..1.0).contains(&t) {
            let k = back(t * 4.0) * (1.0 - smooth(0.72, 1.0, t));
            let col = [PINK, PEACH, SKY, LAV, MINT, GOLD][id as usize % 6];
            let sh = if id % 3 == 1 { shape::HEART } else { shape::PAW };
            o.sprites.push(Sprite::new(sh, x, y, (34.0 + 20.0 * rnd(716, id)) * s.px * k, (rnd(717, id) - 0.5) + 0.2 * (p * 20.0 + id as f32).sin(), mix3(col, WHITE, 0.2), col, 1.0).k([0.16, 0.0, 0.0, 0.0]));
        }
    });
    // 顔の塗りが消えて、次の映像の窓になる
    let clear = smooth(0.40, 0.56, p);
    o.windows.push(Sprite { alpha: smooth(0.36, 0.40, p), ..window_xy(shape::CAT, cx, y, rx, ry, rot) }.plain());
    let line = 1.0 - smooth(0.55, 0.95, t);
    let shade = [0.10, 0.06, 0.16];
    // 影
    o.sprites.push(Sprite::scaled(shape::CAT, cx, y, rx, ry, rot, shade, shade, 0.42 * line).blur(0.26).k([0.17, 0.0, 0.0, 1.0]).plain());
    // 縁取り (外が桃色、内が白)
    let thick = 0.6 + 0.4 * (r0 / r).min(1.0);
    o.sprites.push(Sprite::scaled(shape::CAT, cx, y, rx, ry, rot, PINK, [1.0, 0.52, 0.72], line).k([0.155 * thick, 0.0, 0.0, 1.0]).plain());
    o.sprites.push(Sprite::scaled(shape::CAT, cx, y, rx, ry, rot, WHITE, WHITE, line).k([0.075 * thick, 0.0, 0.0, 1.0]).plain());
    if clear < 1.0 {
        o.sprites.push(Sprite::scaled(shape::CAT, cx, y, rx, ry, rot, [1.0, 0.985, 0.96], [0.99, 0.91, 0.87], 1.0 - clear).plain());
    }
    let blink = bell(span(0.23, 0.29, p)).max(bell(span(0.31, 0.37, p))).max(smooth(0.44, 0.48, p));
    let face = 1.0 - smooth(0.60, 0.72, p);
    if face > 0.0 {
        let ink = mix3([0.36, 0.22, 0.27], WHITE, clear);
        o.sprites.push(Sprite::scaled(shape::CAT_FACE, cx, y, rx, ry, rot, ink, [1.0, 0.62, 0.72], face).k([blink * 1.2, 0.0, 0.0, 0.0]).plain());
    }
}

fn window_xy(shape_id: u32, x: f32, y: f32, rx: f32, ry: f32, rot: f32) -> Sprite {
    Sprite::scaled(shape_id, x, y, rx, ry, rot, [0.0; 3], [0.0; 3], 1.0)
}

// ---------------------------------------------------------------------------------------------
// 肉球: ぺたぺたと足あとが付き、最後に大きくなってつながる

fn paws(p: f32, s: &Size, o: &mut Scene) {
    const N: u32 = 9;
    let g = span(0.54, 0.985, p);
    let grow = g.powf(2.3);
    // 足あと: (番号, 着く時刻, 道のり, 高さ, 道の波の高さ, 逆向きに歩くか)
    let mut feet: Vec<(u32, f32, f32, f32, f32, bool)> = (0..N).map(|i| (i, 0.015 + 0.50 * i as f32 / N as f32, (i as f32 + 0.5) / N as f32, 0.56, 0.17, false)).collect();
    if s.wide {
        // 画面の外側: 道の続き（画面の左へ出ていく猫と、右から来る猫）と、上と下の道
        for (row, n, y, wave) in [(0i32, N as f32, 0.56f32, 0.17f32), (1, 4.0, -0.25, 0.09), (2, 4.0, 1.30, 0.09)] {
            for i in ((s.x0 / s.w * n).floor() as i32 - 1)..((s.x1 / s.w * n).ceil() as i32 + 1) {
                let q = (i as f32 + 0.5) / n;
                if row == 0 && (0..N as i32).contains(&i) {
                    continue;
                }
                let k = q.rem_euclid(2.0);
                feet.push(((400 * row + 200 + i) as u32, 0.015 + 0.50 * k.min(2.0 - k) * (1.0 - 0.1 * row as f32) + 0.03 * row as f32, q, y, wave, k > 1.0));
            }
        }
    }
    for (i, t0, q, high, wave, turned) in feet {
        let t = p - t0;
        if t <= 0.0 {
            continue;
        }
        let (bx, by) = (mix(0.03, 0.97, q) * s.w, (high - wave * (q * TAU * 0.80 + 0.35).sin()) * s.h);
        let (ex, ey) = (s.w * 0.94, -wave * TAU * 0.80 * (q * TAU * 0.80 + 0.35).cos() * s.h);
        let el = (ex * ex + ey * ey).sqrt();
        let side = if i % 2 == 0 { 1.0 } else { -1.0 } * 0.115 * s.d;
        let (x, y) = (bx - ey / el * side, by + ex / el * side);
        let rot = ey.atan2(ex) + PI / 2.0 + 0.10 * side.signum() + if turned { PI } else { 0.0 };
        // 着くときは大きめから、ぺたっとつぶれて戻る
        let k = if t < 0.035 { mix(1.55, 0.90, t / 0.035) } else { 1.0 + 0.10 * ((t - 0.035) * 60.0).sin() * (-(t - 0.035) * 26.0).exp() };
        let r = 0.125 * s.d * k;
        let rr = r * (1.0 + 8.6 * grow * (0.85 + 0.3 * rnd(50, i)));
        let al = smooth(0.0, 0.025, t);
        let col = [PINK, PEACH, GOLD, MINT, SKY, LAV][i as usize % 6];
        let inflate = 0.55 * smooth(0.18, 0.85, g);
        let mut wd = window(shape::PAW, x, y, rr, rot, inflate, 0.0);
        wd.alpha = al;
        o.windows.push(wd);
        // 着いたときの輪
        let rt = (t - 0.02) / 0.16;
        if (0.0..1.0).contains(&rt) {
            o.sprites.push(Sprite::new(shape::RING, x, y, r * (0.9 + 1.0 * ease_out(rt)), 0.0, WHITE, col, 0.8 * (1.0 - rt)).k([0.05 * (1.0 - rt) + 0.012, 0.0, 0.0, 0.0]));
        }
        // 縁取りと、うっすら残る色
        let line = 1.0 - smooth(0.05, 0.42, g);
        if line > 0.0 {
            let tint = mix(1.0, 0.30, smooth(0.04, 0.20, t)) * (1.0 - smooth(0.0, 0.5, g));
            o.sprites.push(Sprite::new(shape::PAW, x, y, rr, rot, mix3(col, WHITE, 0.35), col, al * tint));
            o.sprites.push(Sprite::new(shape::PAW, x, y, rr, rot, col, col, al * line).k([0.13, 0.10, 0.0, 1.0]));
            o.sprites.push(Sprite::new(shape::PAW, x, y, rr, rot, WHITE, WHITE, al * line).k([0.065, 0.0, 0.0, 1.0]));
        }
        // 小さな星
        for j in 0..5u32 {
            let id = i * 10 + j;
            let st = t / (0.22 + 0.12 * rnd(51, id));
            if !(0.0..1.0).contains(&st) {
                continue;
            }
            let a = (j as f32 + rnd(52, id)) / 5.0 * TAU;
            let far = r * (0.9 + 1.0 * ease_out(st));
            let c = [col, CREAM, WHITE][j as usize % 3];
            o.sprites.push(Sprite::new(shape::STAR, x + a.cos() * far, y + a.sin() * far, (13.0 + 9.0 * rnd(53, id)) * s.px * (1.0 - st * 0.6), st * 3.0 + a, mix3(c, WHITE, 0.5), c, 1.0 - st * st).k([0.0, 0.4, 0.0, 0.0]));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// ハート: 鼓動して広がるハートの窓と、舞い上がる小さなハート

/// 小さなハートの色
const HEARTS: [([f32; 3], [f32; 3]); 4] = [([1.0, 0.55, 0.70], [1.0, 0.27, 0.48]), ([1.0, 0.80, 0.88], [1.0, 0.56, 0.72]), ([1.0, 0.97, 0.98], [1.0, 0.80, 0.87]), ([1.0, 0.72, 0.62], [1.0, 0.45, 0.45])];

fn hearts(p: f32, s: &Size, o: &mut Scene) {
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let beat = |t0: f32| {
        let t = p - t0;
        if t < 0.0 { 0.0 } else { (t * 60.0).min(1.0) * (-t * 17.0).exp() }
    };
    let t = span(0.52, 0.97, p);
    let grow = t.powf(2.6);
    let r0 = 0.265 * s.d;
    let r = (r0 * back(span(0.0, 0.12, p)) * (1.0 + 0.26 * beat(0.19) + 0.18 * beat(0.255) + 0.34 * beat(0.39) + 0.24 * beat(0.455))) * (1.0 - grow) + s.diag * 1.30 * grow;
    let r = r * s.reach(cx, cy, 0.74);
    let y = cy + 0.03 * s.d * (1.0 - grow);
    let rot = 0.05 * (p * 16.0).sin() * (1.0 - t);
    // 後ろの光
    let line = 1.0 - smooth(0.30, 0.85, t);
    o.sprites.push(Sprite::new(shape::GLOW, cx, y, r * 2.6, 0.0, PINK, ROSE, 0.55 * line * smooth(0.0, 0.08, p)));
    // 鼓動で広がる輪
    for (i, t0) in [0.19f32, 0.39, 0.56].iter().enumerate() {
        let t = (p - t0) / 0.30;
        if (0.0..1.0).contains(&t) {
            let k = 1.0 + 1.9 * ease_out(t);
            o.sprites.push(Sprite::new(shape::HEART, cx, y, r0 * k, rot, [PINK, WHITE, PINK][i], ROSE, 0.75 * (1.0 - t)).k([0.035 / k + 0.012, 0.10, 0.0, 1.0]));
        }
    }
    if r > 1.0 {
        o.windows.push(window(shape::HEART, cx, y, r, rot, 0.0, 0.0).plain());
        let th = (r0 / r).min(1.0);
        o.sprites.push(Sprite::new(shape::HEART, cx, y, r, rot, ROSE, ROSE, line).k([0.14 * th, 0.16 * th, 0.0, 1.0]).plain());
        o.sprites.push(Sprite::new(shape::HEART, cx, y, r, rot, WHITE, WHITE, line).k([0.065 * th, 0.0, 0.0, 1.0]).plain());
        // 窓のガラスのようなつや
        o.sprites.push(Sprite::new(shape::HEART, cx, y, r, rot, PINK, ROSE, 0.62 * (1.0 - smooth(0.05, 0.22, p)) + 0.10 * line).k([0.0, 0.0, 0.9, 0.0]).plain());
    }
    // 小さなハート: 鼓動のたびにはじけ、ゆらゆら上る
    for i in 0..74u32 {
        let wave = i % 3;
        let t0 = [0.10, 0.36, 0.55][wave as usize] + 0.10 * rnd(60, i);
        let life = 0.36 + 0.26 * rnd(61, i);
        let t = (p - t0) / life.min(0.985 - t0);
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = rnd(62, i) * TAU;
        let far = (0.20 + 0.62 * rnd(63, i)) * s.d * ease_out(t * 1.4) + r0 * 0.75;
        let x = cx + a.cos() * far * 1.45 + 22.0 * s.px * (t * 9.0 + rnd(64, i) * 6.0).sin();
        let yy = y + a.sin() * far * 0.85 - 0.30 * s.d * t * t;
        let sz = (15.0 + 50.0 * rnd(65, i).powi(2)) * s.px * back(t * 5.0) * (1.0 - smooth(0.70, 1.0, t));
        let (c0, c1) = HEARTS[(rnd(66, i) * 4.0) as usize % 4];
        o.sprites.push(Sprite::new(shape::HEART, x, yy, sz, 0.45 * (t * 7.0 + rnd(67, i) * 6.0).sin(), c0, c1, 0.96).k([0.0, 0.22, 0.85, 0.0]));
    }
    for i in 0..46u32 {
        let t = (p - 0.08 - 0.62 * rnd(70, i)) / 0.22;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = rnd(71, i) * TAU;
        let far = r.min(0.6 * s.d) * (1.05 + 0.75 * rnd(72, i));
        o.sprites.push(Sprite::new(shape::SPARK, cx + a.cos() * far * 1.2, y + a.sin() * far, (20.0 + 34.0 * rnd(73, i)) * s.px * bell(t), 0.0, [1.0, 0.90, 0.95], PINK, bell(t)));
    }
    s.area.scatter(66, 720, |id, x, y| {
        let t0 = [0.08, 0.32, 0.52][id as usize % 3] + 0.12 * rnd(723, id);
        let t = (p - t0) / (0.36 + 0.26 * rnd(724, id)).min(0.985 - t0);
        if (0.0..1.0).contains(&t) {
            let sz = (15.0 + 50.0 * rnd(725, id).powi(2)) * s.px * back(t * 5.0) * (1.0 - smooth(0.70, 1.0, t));
            let (c0, c1) = HEARTS[(rnd(726, id) * 4.0) as usize % 4];
            let sway = 22.0 * s.px * (t * 9.0 + rnd(727, id) * 6.0).sin();
            o.sprites.push(Sprite::new(shape::HEART, x + sway, y + 0.12 * s.d - 0.24 * s.d * t, sz, 0.45 * (t * 7.0 + rnd(728, id) * 6.0).sin(), c0, c1, 0.96).k([0.0, 0.22, 0.85, 0.0]));
        }
    });
    s.area.scatter(40, 730, |id, x, y| {
        let t = (p - 0.08 - 0.66 * rnd(733, id)) / 0.22;
        if (0.0..1.0).contains(&t) {
            o.sprites.push(Sprite::new(shape::SPARK, x, y, (20.0 + 34.0 * rnd(734, id)) * s.px * bell(t), 0.0, [1.0, 0.90, 0.95], PINK, bell(t)));
        }
    });
}

// ---------------------------------------------------------------------------------------------
// 桜吹雪: 風に乗った花びらの群れが横切り、その後ろから次の映像が現れる

fn sakura(p: f32, s: &Size, o: &mut Scene) {
    let th = 0.30f32;
    let (c, sn) = (th.cos(), th.sin());
    let len = s.w * c + s.h * sn;
    let front = mix(-0.30, 1.30, ease_in_out(p) * 0.45 + p * 0.55);
    let mut q = [0f32; 20];
    q[..7].copy_from_slice(&[c / len, sn / len, front, p, s.px, 1.0 / s.d, 0.105]);
    o.field = Some(Field { kind: field::WIND, p: q, near: s.order });
    // 境目の前に、花びらの形の窓
    let cell = 0.135 * s.d;
    let (nx, ny) = ((s.w / cell).ceil() as i32 + 1, (s.h / cell).ceil() as i32 + 1);
    for j in s.cells(cell, 0, ny, true) {
        for i in s.cells(cell, 0, nx, false) {
            if s.skip(i, (j as f32 + 0.3) * cell) {
                continue;
            }
            let id = (j * 97 + i) as u32;
            let (x, y) = ((i as f32 + rnd(80, id) - 0.2) * cell, (j as f32 + rnd(81, id) - 0.2) * cell);
            let at = s.near(x, y);
            let a = at[0] * q[0] + at[1] * q[1];
            let t = (front + 0.10 + 0.07 * (rnd(82, id) - 0.5) - a) / 0.16;
            if t <= 0.0 || t > 1.7 {
                continue;
            }
            let r = cell * 1.05 * smooth(0.0, 1.2, t);
            let mut wd = window(shape::PETAL, x, y, r, rnd(83, id) * TAU + 1.6 * (1.0 - t.min(1.0)), 0.0, 0.0);
            wd.soft = wd.soft.max(0.16);
            wd.alpha = 0.9 * s.area.fade(y);
            if wd.alpha > 0.01 {
                o.windows.push(wd);
            }
        }
    }
    // 風に向かって垂直な位置 b (-0.5〜0.5 が画面の幅いっぱい) と、道のり a (0〜1) から画面の位置へ
    let place = |a: f32, b: f32| -> (f32, f32) {
        let (u, v) = (a * len, b * (s.w * sn + s.h * c));
        // a = 0 が左上の角、b = 0 が画面の中央を通る線
        let mid = s.h * 0.5 * c - s.w * 0.5 * sn;
        (u * c - (v + mid) * sn, u * sn + (v + mid) * c)
    };
    let edge = smooth(0.0, 0.05, p) * if s.wide { 1.0 - smooth(0.88, 0.985, p) } else { 1.0 - smooth(0.94, 1.0, p) };
    const N: u32 = 460;
    for i in 0..N {
        let z = i as f32 / N as f32;
        let near = smooth(0.955, 1.0, z);
        // 3 つに 2 つは境目のまわりに集まり、残りは前後に広く舞う
        let g = (rnd(90, i) + rnd(91, i) + rnd(92, i)) / 3.0 - 0.5;
        let core = i % 3 != 0;
        let off = if core { g * 0.36 } else { g * 1.5 } + if near > 0.0 { 0.10 } else { 0.0 };
        let drift = (rnd(93, i) - 0.5) * if core { 0.16 } else { 0.5 };
        let a = front + off + drift * (p - 0.5) * 2.0;
        let ph = rnd(95, i) * TAU;
        let b = (rnd(94, i) - 0.5) * 1.16 + 0.030 * (p * 11.0 + ph).sin();
        let (x, y) = place(a + 0.012 * (p * 17.0 + ph * 1.7).cos(), b);
        let r = mix(16.0, 40.0, z * z) * s.px * (0.70 + 0.6 * rnd(97, i)) * (1.0 + 2.9 * near);
        let flip = (p * (8.0 + 8.0 * rnd(98, i)) + ph * 2.0).cos();
        let flip = (0.22 + 0.78 * flip.abs()).copysign(flip);
        let rot = ph + p * (5.0 + 7.0 * rnd(99, i)) * if rnd(100, i) < 0.5 { -1.0 } else { 1.0 };
        let li = 0.35 + 0.65 * flip.abs();
        let c0 = mix3([1.0, 0.76, 0.86], [1.0, 0.95, 0.975], li);
        let c1 = mix3([0.95, 0.47, 0.67], [1.0, 0.67, 0.80], li);
        let mut sp = Sprite::scaled(shape::PETAL, x, y, r * flip, r, rot, c0, c1, edge * mix(1.0, 0.82, near));
        if near > 0.0 {
            sp = sp.blur(0.50 * near);
        }
        o.sprites.push(sp);
    }
    // 画面の外側の花びら: 境目がそこを通るころに、同じ風で飛ぶ
    s.area.scatter(330, 740, |id, x, y| {
        let at = s.near(x, y);
        let g = (rnd(743, id) + rnd(744, id) + rnd(745, id)) / 3.0 - 0.5;
        let pass = (at[0] * q[0] + at[1] * q[1] + 0.30) / 1.60 + g * if id % 3 != 0 { 0.34 } else { 0.80 };
        let t = (p - pass) / 0.17;
        if !(-1.0..1.0).contains(&t) {
            return;
        }
        let z = rnd(746, id);
        let near = smooth(0.955, 1.0, z);
        let ph = rnd(747, id) * TAU;
        let go = (p - pass) * 1.6 * len;
        let flutter = 0.030 * s.d * (p * 11.0 + ph).sin();
        let r = mix(16.0, 40.0, z * z) * s.px * (0.70 + 0.6 * rnd(748, id)) * (1.0 + 1.6 * near);
        let flip = (p * (8.0 + 8.0 * rnd(749, id)) + ph * 2.0).cos();
        let flip = (0.22 + 0.78 * flip.abs()).copysign(flip);
        let rot = ph + p * (5.0 + 7.0 * rnd(750, id)) * if id % 2 == 0 { -1.0 } else { 1.0 };
        let li = 0.35 + 0.65 * flip.abs();
        let (c0, c1) = (mix3([1.0, 0.76, 0.86], [1.0, 0.95, 0.975], li), mix3([0.95, 0.47, 0.67], [1.0, 0.67, 0.80], li));
        let sp = Sprite::scaled(shape::PETAL, x + go * c - flutter * sn, y + go * sn + flutter * c, r * flip, r, rot, c0, c1, edge * mix(1.0, 0.82, near) * smooth(1.0, 0.75, t.abs()));
        o.sprites.push(if near > 0.0 { sp.blur(0.40 * near) } else { sp });
    });
    // 風に光る粒
    for i in 0..60u32 {
        let t = (p - 0.75 * rnd(101, i)) / 0.22;
        if (0.0..1.0).contains(&t) {
            let (x, y) = place(front + 0.35 * (rnd(102, i) - 0.5) + 0.06 * t, (rnd(103, i) - 0.5) * 1.1);
            o.sprites.push(Sprite::new(shape::SPARK, x, y, (14.0 + 26.0 * rnd(104, i)) * s.px * bell(t), 0.0, [1.0, 0.93, 0.96], PINK, bell(t)));
        }
    }
}

fn field_wind(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (front, p) = (q[2], q[3]);
    let a = x * q[0] + y * q[1];
    let b = (y * q[0] - x * q[1]) / (q[0] * q[0] + q[1] * q[1]).sqrt() * q[5];
    let wave = 0.020 * (b * 7.0 + p * 6.0).sin() + 0.012 * (b * 17.0 - p * 11.0).sin();
    let d = a - front + wave;
    // 花びらの窓の後ろは、もう全部次の映像
    let m = smooth(0.03, -0.13, d);
    let g = (-(d / q[6]) * (d / q[6])).exp() * 0.40 * smooth(0.0, 0.08, p) * (1.0 - smooth(0.90, 1.0, p));
    (m, [g, g * 0.86, g * 0.93, g])
}

// ---------------------------------------------------------------------------------------------
// きらめき: 光の粒があちこちでまたたき、そこから次の映像がにじみ出る

fn glitter(p: f32, s: &Size, o: &mut Scene) {
    let cell = 0.20 * s.d;
    let (nx, ny) = ((s.w / cell).ceil() as i32, (s.h / cell).ceil() as i32);
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let mut pts = Vec::new();
    for j in s.cells(cell, -1, ny + 1, true) {
        for i in s.cells(cell, -1, nx + 1, false) {
            if s.skip(i, (j as f32 + 0.5) * cell) {
                continue;
            }
            let id = ((j + 2) * 97 + i + 2) as u32;
            let (x, y) = ((i as f32 + 0.5 + 0.8 * (rnd(110, id) - 0.5)) * cell, (j as f32 + 0.5 + 0.8 * (rnd(111, id) - 0.5)) * cell);
            let at = s.near(x, y);
            let far = ((at[0] - cx).powi(2) + (at[1] - cy).powi(2)).sqrt() / (s.diag * 0.5);
            let t0 = 0.05 + 0.60 * (0.55 * far + 0.45 * rnd(112, id));
            pts.push((id, x, y, t0));
        }
    }
    for &(id, x, y, t0) in &pts {
        let t = (p - t0) / 0.42;
        if t <= 0.0 {
            continue;
        }
        let r = cell * (0.10 + 1.35 * ease_in_out(t));
        let mut wd = window(shape::DISC, x, y, r, 0.0, 0.0, 0.0);
        wd = wd.blur(0.95);
        wd.half = [r * 1.6, r * 1.6];
        o.windows.push(wd);
        let ft = (p - t0 + 0.05) / 0.26;
        if (0.0..1.0).contains(&ft) {
            let col = [CREAM, PINK, SKY, LAV, GOLD, MINT][id as usize % 6];
            let k = bell(ft.powf(0.8)) * smooth(0.0, 0.16, ft);
            let big = 0.55 + 0.9 * rnd(113, id).powi(2);
            o.sprites.push(Sprite::new(shape::GLOW, x, y, 0.15 * s.d * big * k, 0.0, WHITE, col, 0.55 * k));
            o.sprites.push(Sprite::new(shape::SPARK, x, y, 0.17 * s.d * big * k, 0.10 * (ft - 0.5), col, col, k));
        }
    }
    // 細かいまたたき
    for i in 0..230u32 {
        let (x, y) = (rnd(120, i) * s.w, rnd(121, i) * s.h);
        let far = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / (s.diag * 0.5);
        let t = (p - 0.03 - 0.66 * (0.5 * far + 0.5 * rnd(122, i))) / (0.16 + 0.14 * rnd(123, i));
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let col = [WHITE, CREAM, PINK, SKY, LAV][(rnd(124, i) * 5.0) as usize % 5];
        o.sprites.push(Sprite::new(shape::SPARK, x, y - 40.0 * s.px * t, (12.0 + 34.0 * rnd(125, i).powi(2)) * s.px * bell(t), 0.0, col, col, bell(t)));
    }
    s.area.scatter(190, 751, |id, x, y| {
        let at = s.near(x, y);
        let far = ((at[0] - cx).powi(2) + (at[1] - cy).powi(2)).sqrt() / (s.diag * 0.5);
        let t = (p - 0.03 - 0.66 * (0.5 * far + 0.5 * rnd(754, id))) / (0.16 + 0.14 * rnd(755, id));
        if (0.0..1.0).contains(&t) {
            let col = [WHITE, CREAM, PINK, SKY, LAV][id as usize % 5];
            o.sprites.push(Sprite::new(shape::SPARK, x, y - 40.0 * s.px * t, (12.0 + 34.0 * rnd(756, id).powi(2)) * s.px * bell(t), 0.0, col, col, bell(t)));
        }
    });
    let mut q = [0f32; 20];
    q[..6].copy_from_slice(&[bell(span(0.10, 0.86, p)).powi(2) * 0.20, cx, cy, s.diag * 0.62, 0.0, 0.0]);
    o.field = Some(Field { kind: field::FLASH, p: q, near: 0.0 });
}

/// 画面の中央からのやわらかい光
fn field_flash(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let r2 = ((x - q[1]).powi(2) + (y - q[2]).powi(2)) / (q[3] * q[3]);
    let g = q[0] * (1.0 - 0.7 * r2).max(0.0);
    (0.0, [g, g * 0.97, g * 0.93, g])
}

// ---------------------------------------------------------------------------------------------
// シャボン玉: 次の映像の入った玉がふわふわ上り、大きな玉が画面を包んではじける

fn bubbles(p: f32, s: &Size, o: &mut Scene) {
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let mut list: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
    // 小さな玉
    for i in 0..30u32 {
        let t0 = 0.00 + 0.46 * rnd(130, i);
        let life = (0.62 + 0.30 * rnd(131, i)).min(0.985 - t0);
        let t = (p - t0) / life;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let r = (24.0 + 118.0 * rnd(132, i).powi(3)) * s.px * (0.55 + 0.45 * ease_out(t * 3.0));
        let x = (rnd(133, i) * 1.1 - 0.05) * s.w + 40.0 * s.px * (t * 7.0 + rnd(134, i) * 6.0).sin();
        let y = s.h * 1.12 - (0.65 + 0.65 * rnd(135, i)) * s.h * t.powf(0.85);
        let pop = smooth(0.90, 1.0, t);
        list.push((x, y, r * (1.0 + 0.25 * pop) * s.emerge(t * 9.0), 1.0 - pop, rnd(136, i)));
    }
    s.area.scatter(24, 757, |id, x, y| {
        let t0 = 0.50 * rnd(760, id);
        let t = (p - t0) / (0.50 + 0.30 * rnd(761, id)).min(0.985 - t0);
        if (0.0..1.0).contains(&t) {
            let r = (24.0 + 118.0 * rnd(762, id).powi(3)) * s.px * (0.55 + 0.45 * ease_out(t * 3.0)) * ease_out(t * 9.0);
            let pop = smooth(0.90, 1.0, t);
            list.push((x + 40.0 * s.px * (t * 7.0 + rnd(763, id) * 6.0).sin(), y + (0.16 - 0.32 * t.powf(0.85)) * s.h, r * (1.0 + 0.25 * pop), 1.0 - pop, rnd(764, id)));
        }
    });
    // 主役の玉
    let t = span(0.10, 0.52, p);
    let g = span(0.50, 0.93, p);
    if p > 0.10 {
        let r = (mix(0.10 * s.d, 0.33 * s.d, ease_out(t)) + s.diag * 0.62 * g.powf(2.3)) * s.emerge((p - 0.10) / 0.05) * s.reach(cx, cy, 0.76);
        let y = mix(s.h * 1.2, cy, ease_out(t)) + 10.0 * s.px * (p * 22.0).sin() * (1.0 - g);
        let x = cx + 60.0 * s.px * (p * 9.0 + 1.0).sin() * (1.0 - g);
        list.push((x, y, r, 1.0, 0.31));
    }
    // 玉の中の映像のずれは、覆い終わる所（`done`）までになくす（そこで窓をやめるので、残っていると映像が跳ぶ）
    let calm = 1.0 - smooth(0.74, 0.875, p);
    for (n, &(x, y, r, al, ph)) in list.iter().enumerate() {
        let main = n + 1 == list.len() && p > 0.10;
        let wob = 0.035 * (p * 30.0 + ph * 40.0).sin();
        let (rx, ry) = (r * (1.0 + wob), r * (1.0 - wob));
        let mut wd = window_xy(shape::DISC, x, y, rx, ry, 0.0);
        wd.c0[1] = calm * if main { 0.34 * (1.0 - g).powf(0.7) } else { 0.42 };
        wd.alpha = al;
        wd.fit = if main { Fit::Plain } else { Fit::Squash };
        o.windows.push(wd);
        let line = if main { 1.0 - smooth(0.55, 1.0, g) } else { al };
        o.sprites.push(Sprite { fit: wd.fit, ..Sprite::scaled(shape::BUBBLE, x, y, rx, ry, 0.0, [0.92, 0.97, 1.0], WHITE, line).k([ph + p * 0.8, 0.0, 0.0, 0.0]) });
        // はじけた跡
        if !main && al < 1.0 {
            let k = 1.0 - al;
            o.sprites.push(Sprite::new(shape::RING, x, y, r * (1.0 + 0.35 * k), 0.0, WHITE, SKY, 0.8 * al).k([0.02, 0.0, 0.0, 0.0]));
            for j in 0..7 {
                let a = (j as f32 + ph) / 7.0 * TAU;
                o.sprites.push(Sprite::new(shape::GLOW, x + a.cos() * r * (1.05 + 0.5 * k), y + a.sin() * r * (1.05 + 0.5 * k), 11.0 * s.px, 0.0, WHITE, SKY, al));
            }
        }
    }
    // 光の粒
    for i in 0..44u32 {
        let t = (p - 0.75 * rnd(140, i)) / 0.25;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let col = [WHITE, SKY, PINK, MINT][i as usize % 4];
        o.sprites.push(Sprite::new(shape::SPARK, rnd(141, i) * s.w, (rnd(142, i) - 0.10 * t) * s.h, (14.0 + 26.0 * rnd(143, i)) * s.px * bell(t), 0.0, col, col, 0.9 * bell(t)));
    }
    twinkle(p, s, o, 40, 765, (0.0, 0.75, 0.25), (14.0, 26.0), &[WHITE, SKY, PINK, MINT]);
}

/// 画面の外側に、画面の中と同じ密度（画面 1 つ分で `n` 個）で、またたく光を散らす。`when` = (始まり, 始まりのばらつき, 長さ)、
/// `size` = (大きさ, ばらつき)
#[allow(clippy::too_many_arguments)]
fn twinkle(p: f32, s: &Size, o: &mut Scene, n: u32, seed: u32, when: (f32, f32, f32), size: (f32, f32), cols: &[[f32; 3]]) {
    s.area.scatter(n, seed, |id, x, y| {
        let t = (p - when.0 - when.1 * rnd(seed + 3, id)) / when.2;
        if (0.0..1.0).contains(&t) {
            let col = cols[id as usize % cols.len()];
            o.sprites.push(Sprite::new(shape::SPARK, x, y - 0.06 * s.d * t, (size.0 + size.1 * rnd(seed + 4, id)) * s.px * bell(t), 0.0, mix3(col, WHITE, 0.4), col, bell(t)));
        }
    });
}

// ---------------------------------------------------------------------------------------------
// 花火: 夜空に次々と開き、開いた所から次の映像が見える

fn fireworks(p: f32, s: &Size, o: &mut Scene) {
    // (x, y, 始まり, 半径, 色)
    let list = [
        (0.27, 0.36, 0.10, 0.36, PINK, CREAM),
        (0.73, 0.30, 0.17, 0.40, SKY, WHITE),
        (0.52, 0.58, 0.27, 0.38, GOLD, PINK),
        (0.14, 0.66, 0.35, 0.32, MINT, SKY),
        (0.87, 0.64, 0.41, 0.36, LAV, PINK),
        (0.50, 0.44, 0.50, 0.95, CREAM, GOLD),
    ];
    let dark = smooth(0.0, 0.10, p) * (1.0 - smooth(0.55, 0.92, p));
    o.gain = [1.0 - 0.60 * dark, 1.0 - 0.30 * dark];
    // (番号, x, y, 始まり, 半径, 色)。画面の外側の空にも、同じ大きさのものが続けて開く
    let mut shells: Vec<(usize, f32, f32, f32, f32, [f32; 3], [f32; 3])> = Vec::new();
    s.area.scatter(7, 770, |id, x, y| {
        // 画面の中の花火に重ならないように、縁から少し離す
        let out = (-x).max(x - s.w).max((-y).max(y - s.h));
        if out > 0.14 * s.d && y < s.h * (0.9 + 0.4 * rnd(773, id)) {
            let c = [(PINK, CREAM), (SKY, WHITE), (GOLD, PINK), (MINT, SKY), (LAV, PINK)][id as usize % 5];
            shells.push((id as usize, x, y, 0.11 + 0.37 * rnd(774, id), 0.31 + 0.09 * rnd(775, id), c.0, c.1));
        }
    });
    shells.extend(list.iter().enumerate().map(|(i, &(x, y, t0, rad, c0, c1))| (i, x * s.w, y * s.h, t0, rad, c0, c1)));
    for (i, x, y, t0, rad, c0, c1) in shells {
        let big = i + 1 == list.len();
        // 上がる光
        let up = (p - (t0 - 0.09)) / 0.09;
        if (0.0..1.0).contains(&up) {
            let yy = mix(if i < list.len() { s.h * 1.05 } else { y + 0.55 * s.d }, y, ease_out(up));
            let len = 70.0 * s.px * (1.0 - up * 0.6);
            let show = s.emerge(up * 4.0);
            o.sprites.push(Sprite::scaled(shape::STREAK, x + 6.0 * s.px * (up * 20.0).sin(), yy + len, len, 5.0 * s.px, -PI / 2.0, CREAM, c0, 0.95 * show));
            o.sprites.push(Sprite::new(shape::GLOW, x + 6.0 * s.px * (up * 20.0).sin(), yy, 22.0 * s.px, 0.0, WHITE, c0, 0.9 * show));
        }
        let t = (p - t0) / if big { 0.49 } else { 0.42 };
        if t <= 0.0 {
            continue;
        }
        // 開いた丸が窓になる
        let e = ease_out(t);
        let far = if big { s.diag * 0.80 * ease_out(t * 1.15).powf(1.1) * s.reach(x, y, 0.60) } else { rad * s.d * 0.86 * e };
        let mut wd = window(shape::DISC, x, y, far.max(1.0), 0.0, 0.0, 0.0).blur(if big { 0.35 } else { 0.55 });
        wd.half = [far * 1.35, far * 1.35];
        o.windows.push(if big { wd.plain() } else { wd });
        if t < 1.0 {
            // 周りを照らす光。画面いっぱいに広がるので、急に明るくしない（続けて開いても、画面がちかちかしないように）
            let lit = if big { 0.24 } else { 0.28 } * smooth(0.0, 0.14, t);
            o.sprites.push(Sprite::new(shape::GLOW, x, y, rad * s.d * 1.9, 0.0, c0, c0, lit * (1.0 - t).powi(2)));
            o.sprites.push(Sprite::new(shape::BURST, x, y, rad * s.d, 0.0, c0, c1, 1.0).k([t, i as f32 * 31.0, if big { 58.0 } else { 34.0 }, if big { 0.62 } else { 1.0 }]));
        }
    }
    // 散る火の粉
    for i in 0..90u32 {
        let l = &list[i as usize % list.len()];
        let t = (p - l.2 - 0.06 - 0.12 * rnd(150, i)) / 0.30;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = rnd(151, i) * TAU;
        let far = l.3 * s.d * (0.45 + 0.6 * rnd(152, i));
        let (x, y) = (l.0 * s.w + a.cos() * far, l.1 * s.h + a.sin() * far + 80.0 * s.px * t * t);
        let tw = 0.5 + 0.5 * (t * 30.0 + rnd(153, i) * 6.0).sin();
        o.sprites.push(Sprite::new(shape::SPARK, x, y, (12.0 + 18.0 * rnd(154, i)) * s.px, 0.0, l.4, l.5, tw * (1.0 - t)));
    }
    twinkle(p, s, o, 50, 776, (0.16, 0.52, 0.24), (12.0, 18.0), &[PINK, CREAM, SKY, GOLD, MINT, LAV]);
}

// ---------------------------------------------------------------------------------------------
// リボン: つやのあるリボンが波打ちながら横切り、その後ろで次の映像に替わる

fn ribbon(p: f32, s: &Size, o: &mut Scene) {
    let th = -0.32f32;
    let (c, sn) = (th.cos(), th.sin());
    let lo = (s.h * sn).min(0.0);
    let len = s.w * c - lo;
    let mut q = [0f32; 20];
    q[..8].copy_from_slice(&[c / len, sn / len, -lo / len, 1.0 / s.d, p, s.px, 0.0, 0.0]);
    // 5 本の位置 (中心) と幅
    let w = [0.075, 0.115, 0.34, 0.10, 0.065];
    let lead = [0.34, 0.215, 0.0, -0.245, -0.36];
    let mut mv = mix(-0.45, 1.50, ease_in_out(p) * 0.5 + p * 0.5);
    if s.wide {
        // 画面の外側: 絵の左の端から勢いよく飛んできて画面に入り、抜けるころからまた速くなって、右の端へ抜ける
        let near = ((s.x0 - s.seam()) * c + s.y1 * sn - lo) / len;
        let far = ((s.x1 + s.seam()) * c + s.y0 * sn - lo) / len;
        mv += (near.min(0.0) - 0.08) * (1.0 - span(0.0, 0.14, p)).powi(2) + (far - 0.95).max(0.0) * 1.15 * span(0.66, 0.98, p).powi(2);
    }
    for i in 0..5 {
        q[8 + i] = mv + lead[i] + 0.03 * (p * 7.0 + i as f32 * 2.0).sin();
        q[13 + i] = w[i];
    }
    o.field = Some(Field { kind: field::RIBBON, p: q, near: 0.0 });
    for i in 0..60u32 {
        let t = (p - 0.05 - 0.70 * rnd(160, i)) / 0.24;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = mv + (rnd(161, i) - 0.5) * 0.9;
        let b = rnd(162, i) - 0.5;
        let (x, y) = ((a * len + lo) * c - b * s.diag * sn, (a * len + lo) * sn + b * s.diag * c + s.h * 0.5 - s.w * 0.5 * sn);
        let col = [CREAM, PINK, GOLD, WHITE][i as usize % 4];
        o.sprites.push(Sprite::new(shape::SPARK, x, y, (16.0 + 34.0 * rnd(163, i).powi(2)) * s.px * bell(t), 0.0, col, col, bell(t)));
    }
    s.area.scatter(60, 780, |id, x, y| {
        let pass = ((x * c + y * sn - lo) / len + 0.45) / 1.95;
        let t = (p - (pass.clamp(0.0, 0.80) + 0.40 * (rnd(783, id) - 0.5)).clamp(0.01, 0.73)) / 0.24;
        if (0.0..1.0).contains(&t) {
            let col = [CREAM, PINK, GOLD, WHITE][id as usize % 4];
            o.sprites.push(Sprite::new(shape::SPARK, x, y, (16.0 + 34.0 * rnd(784, id).powi(2)) * s.px * bell(t), 0.0, col, col, bell(t)));
        }
    });
}

fn field_ribbon(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let p = q[4];
    let a = x * q[0] + y * q[1] + q[2];
    let b = (-x * q[1] + y * q[0]) / (q[0] * q[0] + q[1] * q[1]).sqrt() * q[3];
    let cols: [([f32; 3], [f32; 3]); 5] = [
        ([1.0, 0.80, 0.55], [0.95, 0.55, 0.40]),
        ([0.80, 0.90, 1.0], [0.48, 0.66, 0.95]),
        ([1.0, 0.70, 0.82], [0.93, 0.36, 0.58]),
        ([1.0, 0.97, 0.90], [0.93, 0.82, 0.70]),
        ([0.84, 0.76, 1.0], [0.58, 0.47, 0.90]),
    ];
    let mut out = [0f32; 4];
    let mut m = 0.0;
    // 細いものから順に重ね、太いリボン (2) を最後に
    for &i in &[0usize, 4, 1, 3, 2] {
        let f = i as f32;
        let wave = 0.030 * (b * 4.2 + f * 1.9 + p * 5.0).sin() + 0.012 * (b * 9.5 - f + p * 8.0).sin();
        let twist = (b * 2.3 + f * 2.1 + p * 4.0).cos();
        let hw = q[13 + i] * 0.5 * if i == 2 { 0.90 + 0.10 * twist } else { (0.25 + 0.75 * twist.abs()).max(0.12) };
        let d = a - q[8 + i] - wave;
        if i == 2 {
            m = if d < 0.0 { 1.0 } else { 0.0 };
        }
        // 影
        let sh = smooth(hw + 0.045, hw - 0.01, (d + 0.010).abs()) * 0.30;
        out = [out[0] * (1.0 - sh), out[1] * (1.0 - sh), out[2] * (1.0 - sh), out[3] + sh * (1.0 - out[3])];
        let e = q[5] * 1.2 * (q[0] * q[0] + q[1] * q[1]).sqrt();
        let cov = smooth(hw + e, hw - e, d.abs());
        if cov <= 0.0 {
            continue;
        }
        let r = d / hw;
        // 布の折り目とつや
        let fold = (r * 2.6 + 1.3 * (b * 5.0 + f * 1.3 + p * 3.0).sin()).sin();
        let li = 0.55 + 0.45 * fold;
        let mut c = mix3(cols[i].1, cols[i].0, li);
        if i != 2 {
            // 裏の面は暗め (裏返る所はなめらかに)
            c = mix3(c, cols[i].1, 0.45 * smooth(0.06, -0.06, twist));
        }
        let shine = (0.5 + 0.5 * fold).powi(9) * 0.60;
        c = mix3(c, WHITE, shine);
        let hem = smooth(0.90, 0.93, r.abs()) * smooth(1.0, 0.97, r.abs());
        c = mix3(c, CREAM, hem * 0.7);
        for k in 0..3 {
            out[k] = c[k] * cov + out[k] * (1.0 - cov);
        }
        out[3] = cov + out[3] * (1.0 - cov);
    }
    (m, out)
}

// ---------------------------------------------------------------------------------------------
// 雪の結晶: 結晶が咲くように広がり、つながって次の映像になる

fn snow(p: f32, s: &Size, o: &mut Scene) {
    let cell = 0.42 * s.d;
    let (nx, ny) = ((s.w / cell).ceil() as i32, (s.h / cell).ceil() as i32);
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let ice = [0.74, 0.90, 1.0];
    for j in s.cells(cell * 0.90, 0, ny + 1, true) {
        for i in s.cells(cell, 0, nx + 1, false) {
            if s.skip(i, j as f32 * 0.90 * cell) {
                continue;
            }
            let id = (j * 31 + i) as u32;
            let odd = if j % 2 == 0 { 0.0 } else { 0.5 };
            let (x, y) = ((i as f32 + odd - 0.25 + 0.45 * (rnd(170, id) - 0.5)) * cell, (j as f32 * 0.90 + 0.10 + 0.45 * (rnd(171, id) - 0.5)) * cell);
            let at = s.near(x, y);
            let far = ((at[0] - cx).powi(2) + (at[1] - cy).powi(2)).sqrt() / (s.diag * 0.5);
            let t0 = 0.04 + 0.46 * (0.6 * far + 0.4 * rnd(172, id));
            let t = p - t0;
            if t <= 0.0 {
                continue;
            }
            let g = span(0.10, 0.58, t);
            let r = cell * (0.62 * back(span(0.0, 0.20, t)) + 1.30 * g.powf(2.0)) * (0.8 + 0.4 * rnd(173, id));
            let rot = rnd(174, id) * 1.0 + t * (rnd(175, id) - 0.5) * 2.2;
            let k0 = rnd(176, id);
            let mut wd = window(shape::SNOW, x, y, r, rot, 0.02 + 0.52 * smooth(0.0, 0.85, g), 0.0);
            wd.k = [k0, 0.62, 0.0, 0.0];
            wd.soft = wd.soft.max(0.02 + 0.10 * g);
            o.windows.push(wd);
            let line = 1.0 - smooth(0.05, 0.62, g);
            o.sprites.push(Sprite::new(shape::SNOW, x, y, r, rot, WHITE, ice, line).k([k0, 0.62, 0.0, 0.0]));
        }
    }
    // 舞う雪
    for i in 0..120u32 {
        let z = rnd(180, i);
        let ph = rnd(181, i) * TAU;
        let edge = smooth(0.0, 0.16, p) * (1.0 - smooth(0.80, 1.0, p));
        let x = (rnd(182, i) * 1.1 - 0.05) * s.w + 36.0 * s.px * (p * 7.0 + ph).sin();
        let y = ((rnd(183, i) * 1.2 - 0.2) + p * (0.25 + 0.45 * z)) * s.h;
        if z > 0.80 {
            o.sprites.push(Sprite::new(shape::SNOW, x, y, (18.0 + 34.0 * rnd(184, i)) * s.px, ph + p * 3.0, WHITE, ice, edge * 0.95).k([rnd(185, i), 0.0, 0.0, 0.0]));
        } else {
            o.sprites.push(Sprite::new(shape::GLOW, x, y, (5.0 + 12.0 * z) * s.px, 0.0, WHITE, ice, edge * 0.85));
        }
    }
    for i in 0..60u32 {
        let t = (p - 0.05 - 0.65 * rnd(190, i)) / 0.2;
        if (0.0..1.0).contains(&t) {
            o.sprites.push(Sprite::new(shape::SPARK, rnd(191, i) * s.w, rnd(192, i) * s.h, (16.0 + 30.0 * rnd(193, i)) * s.px * bell(t), 0.0, WHITE, SKY, bell(t)));
        }
    }
    s.area.scatter(100, 785, |id, x, y| {
        let (z, ph) = (rnd(788, id), rnd(789, id) * TAU);
        let edge = smooth(0.0, 0.16, p) * (1.0 - smooth(0.80, 1.0, p));
        let (x, y) = (x + 36.0 * s.px * (p * 7.0 + ph).sin(), y + (p - 0.5) * (0.25 + 0.45 * z) * s.h);
        if z > 0.80 {
            o.sprites.push(Sprite::new(shape::SNOW, x, y, (18.0 + 34.0 * rnd(790, id)) * s.px, ph + p * 3.0, WHITE, ice, edge * 0.95).k([rnd(791, id), 0.0, 0.0, 0.0]));
        } else {
            o.sprites.push(Sprite::new(shape::GLOW, x, y, (5.0 + 12.0 * z) * s.px, 0.0, WHITE, ice, edge * 0.85));
        }
    });
    twinkle(p, s, o, 50, 792, (0.05, 0.65, 0.20), (16.0, 30.0), &[WHITE, SKY]);
}

// ---------------------------------------------------------------------------------------------
// 音符: 音の大きさの棒が拍に乗って跳ね、せり上がって次の映像になる。音符が弾む

fn music(p: f32, s: &Size, o: &mut Scene) {
    let n = if s.w >= s.h { 22 } else { 13 };
    let bw = s.w / n as f32;
    let pal = [PINK, PEACH, GOLD, MINT, SKY, LAV];
    let col = |f: f32| {
        // 画面の外側の棒は、端で折り返した色
        let f = if s.wide { 1.0 - (1.0 - f.rem_euclid(2.0)).abs() } else { f };
        let x = f * 5.0;
        let i = (x as usize).min(4);
        mix3(pal[i], pal[i + 1], x - i as f32)
    };
    let g = span(0.50, 0.95, p).powf(1.7);
    let on = ease_out(span(0.0, 0.10, p));
    let mut tops = Vec::new();
    // 画面の外側にも、同じ幅の棒を並べる。下は絵の下の端からせり上がり、上は画面の上を越えたら絵の上の端まで伸びる
    let (bottom, rise_in) = if s.wide { (s.y1 + 0.06 * s.h, (s.y1 - s.h) * (1.0 - smooth(0.0, 0.05, p))) } else { (s.h * 1.06, 0.0) };
    for i in s.cells(bw, 0, n as i32, false) {
        let f = (i as f32 + 0.5) / n as f32;
        // 拍 (4 回) で跳ね、すぐ下がる
        let beat = |t: f32| (1.0 - (t * 9.0).fract()).powf(1.8);
        let v = 0.32 + 0.68 * (0.5 + 0.5 * (i as f32 * 1.7 + (p * 9.0).floor() * 2.3).sin()) * rnd(200 + (p * 9.0).floor() as u32, i as u32).max(0.25);
        let v2 = 0.32 + 0.68 * (0.5 + 0.5 * (i as f32 * 1.7 + ((p * 9.0).floor() - 1.0) * 2.3).sin()) * rnd(199 + (p * 9.0).floor() as u32, i as u32).max(0.25);
        let rise = ease_in_out(((p * 9.0).fract() * 4.0).min(1.0));
        let lv = mix(v2 * 0.35, v, rise) * beat(p).max(0.35);
        let shape_v = 0.55 + 0.45 * if s.wide { (f * PI).sin().abs() } else { (f * PI).sin() };
        let hh = (0.06 + 0.52 * lv * shape_v) * on * (1.0 - g) + 1.10 * g * (0.94 + 0.12 * rnd(210, i as u32)).max(0.96);
        // 出る前は画面の外 (縁のぼけも見えない所) に
        let top = s.h * (1.0 - hh) + 3.0 * (1.0 - on) + rise_in;
        let top = if s.wide && top < 0.0 { far(top, s.h, s.k).max(s.y0 - s.h) } else { top };
        if (0..n as i32).contains(&i) {
            tops.push((f * s.w, top));
        }
        let half = (bottom - top) * 0.5;
        let rx = bw * 0.5 * mix(0.80, 1.0, smooth(0.0, 0.6, g)) + 2.0 * smooth(0.3, 0.7, g);
        let cy = top + half;
        let rnd_k = mix(0.55, 0.10, smooth(0.3, 0.9, g));
        let mut wd = window_xy(shape::BAR, f * s.w, cy, rx, half, 0.0);
        wd.k = [half / rx, rnd_k, 0.0, 0.0];
        wd.soft = 1.4 / rx;
        o.windows.push(wd.plain());
        let line = 1.0 - smooth(0.45, 1.0, g);
        let c = col(f);
        let tint = Sprite::scaled(shape::BAR, f * s.w, cy, rx, half, 0.0, mix3(c, WHITE, 0.30), mix3(c, ROSE, 0.06), mix(0.86, 0.0, smooth(0.0, 0.75, g)));
        o.sprites.push(Sprite { soft: 1.4 / rx, ..tint.k([half / rx, rnd_k, 0.0, 0.0]) }.plain());
        // 棒の上の光る帽子
        let cap = 7.0 * s.px;
        let mut hat = Sprite::scaled(shape::BAR, f * s.w, top - 15.0 * s.px - 60.0 * s.px * (1.0 - beat(p).min(rise)) * (1.0 - g), rx, cap, 0.0, WHITE, c, line * on);
        hat.k = [cap / rx, (cap / rx).min(0.9), 0.0, 0.0];
        hat.soft = 1.4 / rx;
        o.sprites.push(hat.plain());
        o.sprites.push(Sprite::scaled(shape::GLOW, f * s.w, top, rx * 2.4, 46.0 * s.px, 0.0, WHITE, c, 0.45 * line * on).plain());
    }
    // 音符
    for i in 0..26u32 {
        let t0 = 0.02 + 0.111 * (i % 7) as f32 + 0.03 * rnd(220, i);
        let t = (p - t0) / (0.36 + 0.16 * rnd(221, i)).min(0.98 - t0);
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let k = (rnd(222, i) * n as f32) as usize % n;
        let (x0, _) = tops[k];
        let x = x0 + (rnd(223, i) - 0.5) * 0.30 * s.w * t;
        // 跳ね上がって落ちる
        let up = (0.45 + 0.35 * rnd(224, i)) * s.h;
        let y = s.h * (0.70 - 0.25 * g) - up * (4.0 * t * (1.0 - t)) * 0.85 - 0.12 * s.h * t;
        let c = col(rnd(225, i));
        let sz = (44.0 + 34.0 * rnd(226, i)) * s.px * back(t * 6.0) * (1.0 - smooth(0.82, 1.0, t));
        let sh = if rnd(227, i) < 0.5 { shape::NOTE } else { shape::NOTES };
        o.sprites.push(Sprite::new(sh, x, y, sz, 0.42 * (t * 8.0 + rnd(228, i) * 6.0).sin(), mix3(c, WHITE, 0.15), mix3(c, ROSE, 0.10), 1.0).k([0.13, 0.12, 0.0, 0.0]));
    }
    for i in 0..60u32 {
        let t = (p - 0.75 * rnd(230, i)) / 0.2;
        if (0.0..1.0).contains(&t) {
            let c = col(rnd(231, i));
            o.sprites.push(Sprite::new(shape::SPARK, rnd(232, i) * s.w, (0.15 + 0.7 * rnd(233, i) - 0.08 * t) * s.h, (14.0 + 24.0 * rnd(234, i)) * s.px * bell(t), 0.0, mix3(c, WHITE, 0.4), c, bell(t)));
        }
    }
    s.area.scatter(24, 800, |id, x, y| {
        let t0 = 0.02 + 0.111 * (id % 7) as f32 + 0.03 * rnd(803, id);
        let t = (p - t0) / (0.36 + 0.16 * rnd(804, id)).min(0.98 - t0);
        if (0.0..1.0).contains(&t) {
            let c = col(rnd(805, id));
            let sz = (44.0 + 34.0 * rnd(806, id)) * s.px * back(t * 6.0) * (1.0 - smooth(0.82, 1.0, t));
            let sh = if rnd(807, id) < 0.5 { shape::NOTE } else { shape::NOTES };
            let hop = (0.18 + 0.14 * rnd(808, id)) * s.h * (4.0 * t * (1.0 - t));
            o.sprites.push(Sprite::new(sh, x + (rnd(809, id) - 0.5) * 0.30 * s.w * t, y + 0.12 * s.h - hop, sz, 0.42 * (t * 8.0 + rnd(810, id) * 6.0).sin(), mix3(c, WHITE, 0.15), mix3(c, ROSE, 0.10), 1.0).k([0.13, 0.12, 0.0, 0.0]));
        }
    });
    twinkle(p, s, o, 50, 811, (0.0, 0.75, 0.20), (14.0, 24.0), &pal);
}

// ---------------------------------------------------------------------------------------------
// にじ: 雲の間から虹の輪が広がり、くぐり抜けると次の映像

fn rainbow(p: f32, s: &Size, o: &mut Scene) {
    let (cx, cy) = (s.w * 0.5, s.h * 1.06);
    let r1 = (0.78 * s.h).min(0.46 * s.w);
    let a = back(span(0.02, 0.36, p) * 0.92);
    let g = span(0.44, 0.985, p).powf(2.3);
    let corner = (cx * cx + cy * cy).sqrt();
    let band = 0.20 * s.d * (1.0 + 0.5 * g) * smooth(0.0, 0.14, p);
    let r = r1 * a * (1.0 - g) + (corner + band * 1.3) * g + 8.0 * s.px * (p * 26.0).sin() * (1.0 - g) * a;
    let r = r * s.reach(cx, cy, 0.78);
    let mut q = [0f32; 20];
    q[..7].copy_from_slice(&[cx, cy, r.max(0.0), band.max(1.0), s.px, p, (1.0 - smooth(0.90, 1.0, p)) * s.emerge(p / 0.03)]);
    o.field = Some(Field { kind: field::RAINBOW, p: q, near: 0.0 });
    // 虹の上のきらめき
    for i in 0..80u32 {
        let t = (p - 0.10 - 0.68 * rnd(240, i)) / 0.2;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let an = PI * (0.03 + 0.94 * rnd(241, i));
        let rr = r + band * (rnd(242, i) * 1.5 - 0.1);
        let col = [WHITE, CREAM, PINK, SKY][i as usize % 4];
        o.sprites.push(Sprite::new(shape::SPARK, cx + an.cos() * rr, cy - an.sin() * rr, (16.0 + 36.0 * rnd(243, i).powi(2)) * s.px * bell(t), 0.0, col, col, bell(t)));
    }
    for i in 0..16u32 {
        let t = (p - 0.18 - 0.42 * rnd(250, i)) / 0.36;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let an = PI * (0.08 + 0.84 * rnd(251, i));
        let rr = r + band * 1.1 + 170.0 * s.px * ease_out(t);
        let col = [GOLD, PINK, SKY, MINT, LAV][i as usize % 5];
        o.sprites.push(Sprite::new(shape::STAR, cx + an.cos() * rr, cy - an.sin() * rr + 90.0 * s.px * t * t, (20.0 + 18.0 * rnd(252, i)) * s.px * back(t * 5.0) * (1.0 - smooth(0.7, 1.0, t)), t * 4.0 + i as f32, mix3(col, WHITE, 0.45), col, 1.0).k([0.0, 0.35, 0.7, 0.0]));
    }
    // 雲
    let up = back(span(0.0, 0.22, p));
    let off = span(0.56, 0.95, p).powf(1.6);
    for (i, &(x, y, r)) in [(-0.52f32, 0.90f32, 0.30f32), (0.54, 0.92, 0.28), (-0.30, 1.02, 0.24), (0.30, 1.03, 0.25), (-0.80, 1.00, 0.26), (0.82, 1.01, 0.27), (0.0, 1.08, 0.24)].iter().enumerate() {
        let x = cx + x * (r1 * 1.12) * (1.0 + 1.9 * off);
        let y = s.h * (y + (1.0 - up) * 0.45 + off * 0.35) + 7.0 * s.px * (p * 14.0 + i as f32).sin();
        let a = 1.0 - smooth(0.70, 1.0, off);
        o.sprites.push(Sprite::scaled(shape::CLOUD, x, y, r * s.d * 1.05, r * s.d * 0.80, 0.0, WHITE, [0.86, 0.91, 1.0], a * smooth(0.0, 0.05, p)));
    }
    if s.wide {
        // 画面の外側にも、同じ高さに雲が続く
        let step = 0.27 * s.d;
        for i in (s.x0 / step).floor() as i32..(s.x1 / step).ceil() as i32 + 1 {
            for row in 0..5 {
                let id = (i * 5 + row) as u32;
                let x = (i as f32 + 0.5 + 0.33 * row as f32 + 0.3 * (rnd(820, id) - 0.5)) * step;
                let y = s.h * (0.93 + 0.17 * row as f32 + 0.07 * rnd(821, id) + (1.0 - up) * 0.45 + off * 0.35) + 7.0 * s.px * (p * 14.0 + id as f32).sin();
                if row == 0 && (x - cx).abs() < 1.12 * r1 {
                    continue;
                }
                let r = 0.24 + 0.09 * rnd(822, id);
                o.sprites.push(Sprite::scaled(shape::CLOUD, x + (x - cx).signum() * 0.5 * s.d * off, y, r * s.d * 1.05, r * s.d * 0.80, 0.0, WHITE, [0.86, 0.91, 1.0], (1.0 - smooth(0.70, 1.0, off)) * smooth(0.0, 0.05, p)).plain());
            }
        }
    }
    twinkle(p, s, o, 46, 823, (0.08, 0.62, 0.22), (16.0, 30.0), &[WHITE, CREAM, PINK, SKY]);
}

fn field_rainbow(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    // 輪の中心（雲の中）より下は、まっすぐな足
    let y = y.min(q[1]);
    let r = ((x - q[0]).powi(2) + (y - q[1]).powi(2)).sqrt();
    let (r0, band, px) = (q[2], q[3], q[4]);
    let t = (r - r0) / band;
    let m = smooth(1.5 * px, -1.5 * px, r - r0 - band * 0.02);
    if t < -0.6 || t > 1.7 {
        return (m, [0.0; 4]);
    }
    // 内側から紫 → 赤。境目はやわらかく
    let cols = [[0.80, 0.66, 1.0], [0.60, 0.72, 1.0], [0.55, 0.88, 1.0], [0.62, 0.95, 0.72], [1.0, 0.95, 0.58], [1.0, 0.78, 0.52], [1.0, 0.58, 0.66]];
    let f = (t * 7.0).clamp(0.0, 6.999);
    let i = f as usize;
    let next = cols[(i + 1).min(6)];
    let c = mix3(cols[i], next, smooth(0.80, 1.0, f - i as f32) * 0.5);
    let edge = 2.0 * px / band;
    let body = smooth(0.0 - edge, edge, t) * smooth(1.0 + edge, 1.0 - edge, t);
    // つや
    let gl = (0.5 + 0.5 * ((x - q[0]).atan2(q[1] - y) * 5.0 - q[5] * 7.0).cos()).powi(10) * 0.35;
    let c = mix3(c, WHITE, gl + 0.10);
    let halo = if t > 1.0 { (-(t - 1.0) * 5.0).exp() } else if t < 0.0 { (t * 6.0).exp() } else { 1.0 } * 0.36;
    let a = (body * 0.94 + (1.0 - body) * halo) * q[6];
    let hc = if t > 1.0 { [1.0, 0.86, 0.90] } else { [0.93, 0.90, 1.0] };
    let c = mix3(hc, c, body);
    (m, [c[0] * a, c[1] * a, c[2] * a, a])
}

// ---------------------------------------------------------------------------------------------
// ペンライト: 客席のペンライトの波が、振られながらせり上がる

fn penlight(p: f32, s: &Size, o: &mut Scene) {
    let y0 = mix(1.48, -0.64, ease_in_out(p) * 0.35 + p * 0.65);
    // VR では、画面の下の、絵の端から始める
    let y0 = if s.wide { y0 + 0.5 * (1.0 - span(0.0, 0.12, p)).powi(2) } else { y0 };
    let ph = p * TAU * 1.15;
    let front = |x: f32| (y0 + 0.055 * (x * 5.2 + ph).sin() + 0.025 * (x * 11.0 - ph * 1.6).sin()) * s.h;
    let mut q = [0f32; 20];
    q[..6].copy_from_slice(&[y0, ph, s.w, s.h, s.px, smooth(0.0, 0.1, p) * (1.0 - smooth(0.88, 1.0, p))]);
    o.field = Some(Field { kind: field::LIVE, p: q, near: s.k });
    let sway = (p * TAU * 2.2).sin();
    let pal = [[1.0, 0.45, 0.68], [0.42, 0.80, 1.0], [1.0, 0.86, 0.35], [0.55, 0.95, 0.62], [0.74, 0.58, 1.0], [1.0, 0.62, 0.38]];
    let per = if s.w >= s.h { 15 } else { 9 };
    for row in 0..5i32 {
        let near = row as f32 / 4.0;
        let len = mix(0.085, 0.150, near) * s.d;
        for i in s.cells(s.w / per as f32, -1, per + 1, false) {
            let id = ((row + 1) * 40 + i + 1) as u32;
            let x = (i as f32 + 0.5 + 0.5 * (row % 2) as f32 + 0.5 * (rnd(260, id) - 0.5)) / per as f32;
            let base = front(x) + (-0.10 + 0.115 * row as f32 + 0.05 * (rnd(261, id) - 0.5)) * s.h;
            // みんなで同じ向きに振る (少しずつずれる)
            let ang = 0.42 * (sway + 0.35 * (p * TAU * 2.2 + x * 3.0 + rnd(262, id) * 1.2).sin()) + 0.14 * (rnd(263, id) - 0.5);
            let (cx, cy) = (x * s.w + ang.sin() * len, base - ang.cos() * len);
            let cy = far(cy, s.h, s.k);
            if s.skip(i, cy) {
                continue;
            }
            let c = pal[(id as usize * 7 + (rnd(264, id) * 3.0) as usize) % 6];
            let rx = len * 0.62;
            let sp = Sprite::scaled(shape::PENLIGHT, cx, cy, rx, len * 1.12, ang, c, mix3(c, WHITE, 0.88), 0.97).k([0.125, 0.0, 0.0, 0.0]);
            o.sprites.push(sp);
        }
    }
    for i in 0..50u32 {
        let t = (p - 0.8 * rnd(270, i)) / 0.2;
        if (0.0..1.0).contains(&t) {
            let x = rnd(271, i);
            let c = pal[i as usize % 6];
            o.sprites.push(Sprite::new(shape::SPARK, x * s.w, front(x) - (0.05 + 0.30 * rnd(272, i) + 0.08 * t) * s.h, (14.0 + 26.0 * rnd(273, i)) * s.px * bell(t), 0.0, mix3(c, WHITE, 0.5), c, bell(t)));
        }
    }
    twinkle(p, s, o, 60, 830, (0.0, 0.70, 0.22), (14.0, 26.0), &pal);
}

/// `x` は縮める前、`y` は縮めたあとの位置（`Field::near`）
fn field_live(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let fx = x / q[2];
    let f = (q[0] + 0.055 * (fx * 5.2 + q[1]).sin() + 0.025 * (fx * 11.0 - q[1] * 1.6).sin()) * q[3];
    let d = (y - f) / q[3];
    let m = smooth(-0.015, 0.055, d);
    // 波の上の、にじむ光
    let g = (-(d - 0.03).powi(2) / 0.0165).exp() * 0.62 * q[5];
    let c = mix3(film(fx * 1.3 + q[1] * 0.10), WHITE, 0.35);
    (m, [c[0] * g, c[1] * g, c[2] * g, g])
}

// ---------------------------------------------------------------------------------------------
// 魔法陣: 光の陣が描かれ、起き上がって回り、中に次の映像が開いて、画面の外まで広がる

/// 線の光（`d` = 線までの距離、`w` = 太さ）
fn glow_line(d: f32, w: f32) -> f32 {
    let (a, b) = (d / w, d / (w * 3.2));
    ((-a * a).exp() + 0.3 / (1.0 + b * b) - 0.012).max(0.0)
}

fn magic(p: f32, s: &Size, o: &mut Scene) {
    // 床に寝た陣が、起き上がる
    let up = ease_in_out(p / 0.34);
    let (st, ct) = (1.12 * (1.0 - up)).sin_cos();
    let grow = span(0.56, 0.92, p);
    let size = 0.40 * back(p / 0.2).max(0.01) * (1.0 + 5.2 * grow * grow * (0.4 + 0.6 * grow)) * (s.diag / s.d / 2.04).max(1.0);
    // VR では、絵の四隅の外まで広がるように
    let size = if s.wide {
        let corner = ((s.x1 - s.w * 0.5).max(s.w * 0.5 - s.x0) + s.seam()).hypot((s.y1 - s.y0) * 0.5) / s.d;
        mix(size, size.max(corner * 1.08), span(0.70, 0.95, p).powi(2))
    } else {
        size
    };
    let (cx, cy) = (s.w * 0.5, s.h * 0.5 + 0.2 * s.d * (1.0 - up));
    let dim = smooth(0.02, 0.22, p) * (1.0 - smooth(0.3, 0.6, p));
    let fade = 1.0 - smooth(0.86, 1.0, p);
    let mut q = [0.0; 20];
    q[..11].copy_from_slice(&[cx, cy, 1.0 / s.d, size, ct, st, ease_in_out((p - 0.3) / 0.24), p, fade, dim, 0.0]);
    o.field = Some(Field { kind: field::MAGIC, p: q, near: 0.0 });
    o.gain[0] = 1.0 - 0.5 * dim;
    for i in 0..80u32 {
        let t = (p - 0.06 - 0.5 * rnd(520, i)) / 0.3;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let th = rnd(521, i) * TAU + t * 1.2;
        let (gx, gy) = (th.cos() * size, th.sin() * size);
        let (x, y) = (cx + gx * s.d, cy + (gy * ct / (1.0 + gy * 0.75 * st).max(0.2) - t * (0.18 + 0.3 * rnd(522, i))) * s.d);
        let r = (7.5 + 20.0 * rnd(523, i)) * s.px;
        o.sprites.push(Sprite::new(if i % 3 == 0 { shape::SPARK } else { shape::GLOW }, x, y, r * if i % 3 == 0 { 1.6 } else { 1.0 }, 0.0, [0.80, 0.92, 1.0], LAV, bell(t) * 0.95));
    }
    s.area.scatter(60, 840, |id, x, y| {
        let t = (p - 0.06 - 0.62 * rnd(843, id)) / 0.3;
        if (0.0..1.0).contains(&t) {
            let r = (7.5 + 20.0 * rnd(844, id)) * s.px;
            let spark = id % 3 == 0;
            o.sprites.push(Sprite::new(if spark { shape::SPARK } else { shape::GLOW }, x, y + (0.12 - t * (0.18 + 0.3 * rnd(845, id))) * s.d, r * if spark { 1.6 } else { 1.0 }, 0.0, [0.80, 0.92, 1.0], LAV, bell(t) * 0.95));
        }
    });
}

fn field_magic(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (ct, st, open, p, fade, dim) = (q[4], q[5], q[6], q[7], q[8], q[9]);
    let (u, v) = ((x - q[0]) * q[2], (y - q[1]) * q[2]);
    // 寝かせた面の上の位置（陣の半径が 1）
    let b = v / (ct - v * 0.75 * st).max(0.05);
    let a = u * (1.0 + b * 0.75 * st);
    let (a, b) = (a / q[3], b / q[3]);
    let r = (a * a + b * b).sqrt();
    let m = if open > 0.0 { smooth(open * 0.985 + 0.004, open * 0.985 - 0.020, r) } else { 0.0 };
    // まわりを照らす光
    let f = 0.2 * dim * (-(r - 1.0).max(0.0) * 1.5).exp() * (0.4 + 0.6 * smooth(0.0, 1.0, r));
    let floor = [0.45 * f, 0.6 * f, f, f];
    if r > 1.6 || fade <= 0.0 {
        return (m, floor);
    }
    let an = b.atan2(a);
    let turn = |s: f32| { let t = (an + p * s) / TAU; t - t.floor() };
    let draw = |from: f32, to: f32| ease_in_out((p - from) / (to - from));
    const W: f32 = 0.0075;
    let mut l = 0.0;
    for (rr, from, s) in [(1.0, 0.02, 3.0), (0.945, 0.05, -4.0), (0.79, 0.09, 5.0), (0.41, 0.14, -6.0), (0.37, 0.15, 6.0)] {
        let t = turn(s);
        l += glow_line(r - rr, W) * smooth(t - 0.02, t, draw(from, from + 0.17) * 1.02 - 0.02);
    }
    // 輪の間の、文字のような印
    const M: f32 = 30.0;
    let t = turn(2.2) * M;
    let id = t.floor();
    let (gu, gv) = ((t - id - 0.5) * TAU / M * 0.868, r - 0.868);
    if gv.abs() < 0.07 && id / M < draw(0.1, 0.3) {
        let pt = |k: u32| ((rnd(200 + k, id as u32) * 3.0).floor() * 0.034 - 0.034, (rnd(210 + k, id as u32) * 3.0).floor() * 0.036 - 0.036);
        let mut d = 1.0f32;
        for k in 0..3 {
            let (s, e) = (pt(k), pt(k + 1));
            d = d.min(near_line(gu, gv, s.0, s.1, e.0, e.1));
        }
        l += glow_line(d, 0.0055) * 0.9;
    }
    // 六芒星と、頂点の小さな輪
    for k in 0..6 {
        let (n, tri) = ((k % 3) as f32, (k / 3) as f32);
        let g = draw(0.12 + 0.03 * n, 0.26 + 0.03 * n);
        if g <= 0.0 {
            continue;
        }
        let th = (n / 3.0 + tri / 6.0) * TAU - p * 2.6;
        let (s, e) = ([th.cos() * 0.79, th.sin() * 0.79], [(th + TAU / 3.0).cos() * 0.79, (th + TAU / 3.0).sin() * 0.79]);
        l += glow_line(near_line(a, b, s[0], s[1], mix(s[0], e[0], g), mix(s[1], e[1], g)), W) * 0.85;
        l += glow_line(((a - s[0]).powi(2) + (b - s[1]).powi(2)).sqrt() - 0.075, W * 0.9) * smooth(0.2, 0.3, p) * 0.8;
    }
    // 真ん中の八方の光（次の映像が開くまで）
    l += (an * 4.0 + p * 12.0).cos().abs().powf(9.0) * smooth(0.34, 0.0, r) * smooth(0.12, 0.25, p) * (1.0 - open) * 0.8;
    let l = l * fade * (0.85 + 0.15 * (p * 70.0).sin());
    let t = 0.5 + 0.5 * (an + p * 5.0).sin();
    let col = mix3([0.42, 0.85, 1.0], [0.86, 0.55, 1.0], t);
    let (k, w) = (l.min(1.6) * 0.9, (l - 0.75).max(0.0) * 0.8);
    let c = col.map(|v| (v * k + w).min(1.0));
    let e = c[0].max(c[1]).max(c[2]);
    (m, [c[0] + floor[0] * (1.0 - e), c[1] + floor[1] * (1.0 - e), c[2] + floor[2] * (1.0 - e), e + floor[3] * (1.0 - e)])
}

/// 点 (x, y) から線分までの距離
fn near_line(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (qx, qy, dx, dy) = (x - ax, y - ay, bx - ax, by - ay);
    let h = ((qx * dx + qy * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
    ((qx - dx * h).powi(2) + (qy - dy * h).powi(2)).sqrt()
}

// ---------------------------------------------------------------------------------------------
// 万華鏡: 光の輪と、鏡の継ぎ目の光（模様は `stage::mix_px`）

fn mirrors(p: f32, s: &Size, o: &mut Scene) {
    let t = crate::stage::stage(TransitionKind::Kaleidoscope, p, &s.area, &crate::decor::Tone::of(crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709)));
    let (r1, r2) = (t.p[4], t.p[5]);
    let on = [smooth(0.0, 0.03, p) * (1.0 - smooth(0.30, 0.38, p)), smooth(0.60, 0.63, p) * (1.0 - smooth(0.93, 0.98, p))];
    let mut q = [0.0; 20];
    q[..12].copy_from_slice(&[s.w * 0.5, s.h * 0.5, 1.0 / s.d, p, r1, r2, t.p[6], t.p[7], t.p[8], on[0], on[1], 0.0]);
    o.field = Some(Field { kind: field::MIRROR, p: q, near: 0.0 });
    for i in 0..46u32 {
        let (r0, t) = if i < 23 { (r1, p / 0.36) } else { (r2, (p - 0.6) / 0.38) };
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let th = rnd(530, i) * TAU;
        let r = (r0 - 0.03 - 0.12 * rnd(531, i)) * s.d;
        let a = (t * 14.0 + rnd(532, i) * 6.0).sin().max(0.0) * smooth(0.0, 0.1, t) * (1.0 - smooth(0.8, 1.0, t));
        o.sprites.push(Sprite::new(shape::SPARK, s.w * 0.5 + th.cos() * r, s.h * 0.5 + th.sin() * r, (21.0 + 39.0 * rnd(533, i)) * s.px, 0.0, WHITE, WHITE, a));
    }
    twinkle(p, s, o, 36, 850, (0.22, 0.56, 0.20), (21.0, 39.0), &[WHITE]);
}

fn field_mirror(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (u, v) = ((x - q[0]) * q[2], (y - q[1]) * q[2]);
    let r = (u * u + v * v).sqrt();
    let k = (1.0 - smooth(q[4] - 0.05, q[4], r)) * smooth(q[5] - 0.05, q[5], r);
    let mut o = [0.0f32; 4];
    if k > 0.0 {
        let (_, m) = crate::stage::fold((u * q[6] - v * q[7]) * q[8], (u * q[7] + v * q[6]) * q[8]);
        let a = k * (0.13 * (1.0 - smooth(0.0, 0.016, m)) + 0.05 * (1.0 - smooth(0.0, 0.12, m)));
        o = [0.85 * a, 0.93 * a, a, a];
    }
    let hue = (v.atan2(u) / TAU * 2.0 + q[3] * 1.5) * 6.0;
    let f = |n: f32| {
        let k = (n + hue) / 6.0;
        let k = (k - k.floor()) * 6.0;
        1.0 - 0.45 * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    for (r0, on) in [(q[4], q[9]), (q[5], q[10])] {
        if on <= 0.0 {
            continue;
        }
        let d = (r - r0) / 0.018;
        let w = 0.75 * (-d * d * 2.2).exp() * on;
        let c = (0.55 * (-d * d / 4.84).exp() + 0.2 * (-d * d / 36.0).exp()) * on;
        let a = (w + c).min(1.0);
        let g = |h: f32| (w + c * h).min(a);
        o = [g(f(5.0)) + o[0] * (1.0 - a), g(f(3.0)) + o[1] * (1.0 - a), g(f(1.0)) + o[2] * (1.0 - a), a + o[3] * (1.0 - a)];
    }
    (0.0, o)
}

// ---------------------------------------------------------------------------------------------
// ここから果物と野菜（絵は `fruit`、色は `fruit::paint`）

/// 進む向き `a`（ラジアン）に、丸い側を向けたしずく
fn splash(x: f32, y: f32, r: f32, a: f32, c: [[f32; 3]; 2], alpha: f32) -> Sprite {
    Sprite::new(shape::DROP, x, y, r, a - PI / 2.0, c[0], c[1], alpha)
}

/// まわりにぽんと出て、ゆれて消える小さなもの（k = 出てからの割合）
fn pop_in(t: f32) -> f32 {
    back(t * 4.0) * (1.0 - smooth(0.74, 1.0, t))
}

// レモン: 輪切りが回りながら出て、房が 1 つずつ次の映像になり、輪が画面の外まで広がる

fn lemon(p: f32, s: &Size, o: &mut Scene) {
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let r0 = 0.37 * s.d;
    let t = span(0.56, 0.93, p);
    let grow = t.powf(2.2);
    let r = r0 * back(span(0.0, 0.13, p)) * (1.0 - grow) + s.diag * 0.74 * grow;
    if r < 1.0 {
        return;
    }
    let r = r * s.reach(cx, cy, 0.76);
    let rot = -1.5 + 2.6 * ease_out(p / 0.5) + 0.8 * p;
    let open = 11.0 * span(0.16, 0.54, p);
    let mut q = [0f32; 20];
    q[..9].copy_from_slice(&[cx, cy, 1.0 / r, rot.cos(), rot.sin(), mix(1.0, -1.5, smooth(0.20, 1.0, t)), open, (1.4 * s.px / r).max(0.004), 0.34 * smooth(0.0, 0.10, p) * (1.0 - smooth(0.3, 0.9, t))]);
    o.field = Some(Field { kind: field::IRIS, p: q, near: 0.0 });
    let col = crate::fruit::paint::LEMON;
    // 房が開くたびに、果汁がはじける
    for i in 0..10u32 {
        let t0 = 0.16 + 0.38 * (i as f32 + 0.35) / 11.0;
        let mid = rot + (i as f32 + 0.5) / 10.0 * TAU;
        for j in 0..6u32 {
            let id = i * 10 + j;
            let t = (p - t0) / (0.20 + 0.12 * rnd(600, id));
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let a = mid + (rnd(601, id) - 0.5) * 0.75;
            let far = r * (0.62 + (0.45 + 0.75 * rnd(602, id)) * ease_out(t));
            let (x, y) = (cx + a.cos() * far, cy + a.sin() * far + 120.0 * s.px * t * t);
            o.sprites.push(splash(x, y, (12.0 + 24.0 * rnd(603, id)) * s.px * (1.0 - 0.55 * t), a, col, 1.0 - t * t));
        }
        let t = (p - t0) / 0.14;
        if (0.0..1.0).contains(&t) {
            o.sprites.push(Sprite::new(shape::SPARK, cx + mid.cos() * r * 0.55, cy + mid.sin() * r * 0.55, 90.0 * s.px * bell(t), 0.0, CREAM, GOLD, bell(t)));
        }
    }
    // まわりに、小さなレモンと葉
    for i in 0..11u32 {
        let t = (p - 0.10 - 0.028 * i as f32) / 0.46;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = (i as f32 + 0.4 * (rnd(604, i) - 0.5)) / 11.0 * TAU - 1.0;
        let far = (0.50 + 0.10 * rnd(605, i)) * s.d * (0.78 + 0.22 * ease_out(t * 2.5));
        let (x, y) = (cx + a.cos() * far * 1.36, cy + a.sin() * far * 0.86);
        let k = pop_in(t);
        let turn = (rnd(606, i) - 0.5) * 1.4 + 0.22 * (p * 18.0 + i as f32).sin();
        if i % 3 == 2 {
            let c = crate::fruit::paint::LEAF;
            o.sprites.push(Sprite::new(shape::LEAF, x, y, 46.0 * s.px * k, turn + 0.6, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.16]));
        } else if i % 3 == 1 {
            let c = crate::fruit::paint::LEMON_CUT;
            o.sprites.push(Sprite::new(shape::CITRUS, x, y, 46.0 * s.px * k, turn * 2.0, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.14]));
        } else {
            o.sprites.push(Sprite::new(shape::LEMON, x, y, (58.0 + 14.0 * rnd(607, i)) * s.px * k, turn - 0.4, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.13]));
        }
    }
    s.area.scatter(12, 860, |id, x, y| {
        let t = (p - 0.10 - 0.36 * rnd(863, id)) / 0.46;
        if (0.0..1.0).contains(&t) {
            let (k, turn) = (pop_in(t), (rnd(864, id) - 0.5) * 1.4 + 0.22 * (p * 18.0 + id as f32).sin());
            let (sh, r, c, line) = [(shape::LEMON, 58.0 + 14.0 * rnd(865, id), col, 0.13), (shape::CITRUS, 46.0, crate::fruit::paint::LEMON_CUT, 0.14), (shape::LEAF, 46.0, crate::fruit::paint::LEAF, 0.16)][id as usize % 3];
            o.sprites.push(Sprite::new(sh, x, y, r * s.px * k, turn, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, line]));
        }
    });
    juice(p, s, o, 60, 866, (0.16, 0.46), col);
}

/// 画面の外側に、画面の中と同じ密度（画面 1 つ分で `n` 個）で、はじけて落ちる果汁のしずくを散らす。`when` = (始まり, 始まりのばらつき)
fn juice(p: f32, s: &Size, o: &mut Scene, n: u32, seed: u32, when: (f32, f32), col: [[f32; 3]; 2]) {
    s.area.scatter(n, seed, |id, x, y| {
        let t = (p - when.0 - when.1 * rnd(seed + 3, id)) / (0.20 + 0.12 * rnd(seed + 4, id));
        if (0.0..1.0).contains(&t) {
            let a = rnd(seed + 5, id) * TAU;
            let far = 0.16 * s.d * ease_out(t);
            o.sprites.push(splash(x + a.cos() * far, y + a.sin() * far + 120.0 * s.px * t * t, (12.0 + 24.0 * rnd(seed + 6, id)) * s.px * (1.0 - 0.55 * t), a, col, 1.0 - t * t));
        }
    });
}

fn field_iris(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (dx, dy) = ((x - q[0]) * q[2], (y - q[1]) * q[2]);
    let (u, v) = (dx * q[3] + dy * q[4], -dx * q[4] + dy * q[3]);
    let r = (u * u + v * v).sqrt();
    let soft = q[7];
    if r > 1.0 + soft {
        let g = q[8] * (-(r - 1.0) * 5.0).exp();
        return (0.0, [g, 0.95 * g, 0.62 * g, g]);
    }
    let cover = crate::decor::cover;
    let (e, id, f) = crate::fruit::wedge(u, v, r, q[5]);
    let open = ((q[6] - id) / 1.6).clamp(0.0, 1.0);
    let inner = cover(-e, soft);
    let hole = if open > 0.0 { cover((1.0 - open) * 0.18 - e, soft) } else { 0.0 };
    let peel = [1.0, 0.84, 0.20];
    let c = mix3(mix3(peel, peel.map(|v| v * 0.84), smooth(0.90, 1.0, r)), [1.0, 0.985, 0.90], cover(r - 0.885, soft));
    let c = mix3(c, crate::fruit::pulp([1.0, 0.90, 0.40], r, id, f, soft), inner);
    let a = cover(r - 1.0, soft) * (1.0 - inner * hole);
    (inner * hole, [c[0] * a, c[1] * a, c[2] * a, a])
}

// オレンジ・にんじん: 列ごとに横切る

/// 横に `n` 列（高さ `h`）。`size` = 先頭のものの半分の長さ、`gap` = 列ごとの始まりのずれ、`time` = 横切る時間、`alt` = 1 列おきに逆向き
fn lanes(p: f32, s: &Size, n: f32, size: f32, gap: f32, time: f32, alt: bool) -> [f32; 20] {
    let mut q = [0f32; 20];
    // 終わりぎわに、跡の色が薄れる
    let fade = 1.0 - smooth(0.86, 0.97, p);
    q[..13].copy_from_slice(&[n, s.h / n, size, gap, time, alt as u32 as f32, fade, p, s.w, 1.0 / s.d, s.px, 0.0, n]);
    if s.wide {
        // 画面の上と下にも列を続ける。右へ抜けたあとは速くなって絵の端まで、左の外側には、同じ所から左へ進むもう 1 つが
        let rows = s.cells(s.h / n, 0, n as i32, true);
        (q[11], q[12], q[13], q[14], q[15]) = (rows.start as f32, rows.end as f32, 0.20 * s.d, s.h * 0.5, 180.0 / (s.y1 - s.y0));
    }
    q
}
/// 列 `i` の先頭の位置（右向きに数えた x）。VR では、画面の右の端を抜けたあとは速くなる
fn lane_front(q: &[f32; 20], i: f32) -> f32 {
    let x = lane_run(q, i);
    if q[13] > 0.0 && x > q[8] { far(x, q[8], q[13]) } else { x }
}
/// 右の端を抜けたあとも速くならない先頭の位置。通ったあとに残るもの（跡の光や花）は、これで決める（画面の中が普通の動画と同じになる）
fn lane_run(q: &[f32; 20], i: f32) -> f32 {
    let s = lane_at(q, i).clamp(0.0, 1.0);
    mix(-q[2] * 1.3, q[8] + q[2] * 1.5, smooth(0.0, 1.0, s) * 0.5 + s * 0.5)
}
/// 列 `i` の進み（0 で出て、1 で抜ける。その前後も）
fn lane_at(q: &[f32; 20], i: f32) -> f32 {
    let k = i * 0.618 + 0.15;
    (q[7] - 0.03 - q[3] * (k - k.floor())) / q[4]
}
/// 列 `i` の先頭が、位置 `x`（右向きに数えた）を通る時刻
fn lane_time(q: &[f32; 20], i: f32, x: f32) -> f32 {
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..12 {
        let m = (lo + hi) * 0.5;
        let mut q = *q;
        q[7] = m;
        if lane_front(&q, i) < x { lo = m } else { hi = m }
    }
    hi
}
/// 列の先頭のものの大きさの倍率。VR では、画面の外の待っている所も見えるので、出てくるときにふくらむ
fn lane_show(q: &[f32; 20], i: f32) -> f32 {
    if q[13] <= 0.0 { 1.0 } else { ease_out(lane_at(q, i) / 0.07) }
}
/// 右の端を抜けて速くなった先頭のものの濃さ（VR）: 目で追えない速さになる前に消す
fn lane_fast(q: &[f32; 20], i: f32) -> f32 {
    if q[13] <= 0.0 { 1.0 } else { 1.0 - smooth(0.70, 0.88, (lane_run(q, i) - q[8]) / q[13]) }
}

fn orange(p: f32, s: &Size, o: &mut Scene) {
    let n = (s.h / (0.30 * s.d)).round().max(3.0);
    let h = s.h / n;
    let q = lanes(p, s, n, h * 0.62, 0.34, 0.53, false);
    o.field = Some(Field { kind: field::LANES, p: q, near: 0.0 });
    let (cut, col) = (crate::fruit::paint::ORANGE_CUT, crate::fruit::paint::ORANGE);
    let mut slices = Vec::new();
    for i in q[11] as i32..q[12] as i32 {
        let (x, run, y) = (lane_front(&q, i as f32), lane_run(&q, i as f32), (i as f32 + 0.5) * h);
        // 転がったあとに散る果汁
        for j in 0..26u32 {
            if i < 0 || i >= n as i32 {
                break;
            }
            let id = i as u32 * 40 + j;
            // ここを通ったのはいつか: 先頭の位置から、おおよその経過を求める
            let from = (j as f32 + rnd(610, id)) / 26.0 * (s.w + h);
            let t = (run - from) / (0.55 * s.d);
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let up = rnd(611, id) * 2.0 - 1.0;
            let yy = y + up * h * 0.34 + up * 0.10 * s.d * t - 0.16 * s.d * t * (1.0 - t) * rnd(612, id);
            let xx = from - 0.10 * s.d * t * rnd(613, id);
            o.sprites.push(splash(xx, yy, (9.0 + 22.0 * rnd(614, id).powi(2)) * s.px * (1.0 - 0.6 * t), PI + up * 0.9, col, (1.0 - t * t) * q[6]));
        }
        if x > -h && x < s.w + h || s.wide {
            let show = lane_show(&q, i as f32);
            let r = h * 0.60;
            let bump = 0.02 * h * (x / r * 2.0).sin();
            // VR では、左の外側へ転がるもう 1 つも
            let fast = lane_fast(&q, i as f32);
            for x in if s.wide { vec![x, 2.0 * lane_from(&q) - x] } else { vec![x] } {
                if show > 0.0 && fast > 0.0 && x > s.x0 - h && x < s.x1 + h {
                    slices.push(Sprite::new(shape::GLOW, x + 0.05 * h, y + 0.10 * h, r * 1.45, 0.0, [0.20, 0.08, 0.02], [0.20, 0.08, 0.02], 0.34 * show * fast));
                    slices.push(Sprite::new(shape::CITRUS, x, y + bump, r * show, x / r, cut[0], cut[1], fast));
                }
            }
        }
    }
    s.area.scatter(150, 880, |id, x, y| {
        let i = (y / h).floor();
        let t = (p - lane_time(&q, i, lane_x(&q, i, x)).min(0.82)) / 0.16;
        if (0.0..1.0).contains(&t) {
            let up = y / h - i - 0.5;
            let (dx, dy) = (-0.10 * s.d * t * rnd(883, id), up * 0.20 * s.d * t - 0.16 * s.d * t * (1.0 - t) * rnd(884, id));
            o.sprites.push(splash(x + dx * if x < 0.0 { -1.0 } else { 1.0 }, y + dy, (9.0 + 22.0 * rnd(885, id).powi(2)) * s.px * (1.0 - 0.6 * t), if x < 0.0 { 0.0 } else { PI } + up * 1.8, col, (1.0 - t * t) * q[6]));
        }
    });
    o.sprites.append(&mut slices);
    // 小さなオレンジが、輪切りと一緒に弾む
    for i in 0..7u32 {
        let t = (p - 0.04 - 0.085 * i as f32) / 0.40;
        if !s.passing(t) || s.passing_size(t) < 0.02 {
            continue;
        }
        let x = mix(-0.08, 1.08, t) * s.w;
        let hop = (t * 3.0 * PI).sin().abs();
        let y = s.h * (0.24 + 0.62 * rnd(615, i)) - hop * 0.13 * s.d;
        let k = [shape::ORANGE, shape::ORANGE, shape::CITRUS][i as usize % 3];
        let c = if k == shape::CITRUS { cut } else { col };
        o.sprites.push(Sprite::new(k, x, y, (46.0 + 20.0 * rnd(616, i)) * s.px * s.passing_size(t), t * 5.0 + i as f32, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.13]));
    }
    s.area.scatter(5, 890, |id, x, y| {
        let t = (p - 0.04 - 0.50 * rnd(893, id)) / 0.40;
        if (0.0..1.0).contains(&t) {
            let k = if id % 3 == 2 { shape::CITRUS } else { shape::ORANGE };
            let c = if id % 3 == 2 { cut } else { col };
            o.sprites.push(Sprite::new(k, x + (t - 0.5) * 0.8 * s.w, y - (t * 3.0 * PI).sin().abs() * 0.13 * s.d, (46.0 + 20.0 * rnd(894, id)) * s.px * pop_in(t), t * 5.0 + id as f32, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.13]));
        }
    });
}

/// 列の先頭が出てくる位置（VR では、ここから左右へ分かれて進む）
fn lane_from(q: &[f32; 20]) -> f32 {
    -q[2] * 1.3 + 2.0 * q[10]
}
/// 画面の位置 `x` を、列 `i` の進む向きに数えた位置に。VR の画面の、列の入り口の外側では、折り返した位置
fn lane_x(q: &[f32; 20], i: f32, x: f32) -> f32 {
    let x = if q[5] > 0.0 && i - 2.0 * (i * 0.5).floor() > 0.5 { q[8] - x } else { x };
    if q[13] > 0.0 { lane_from(q) + (x - lane_from(q)).abs() } else { x }
}

fn carrot(p: f32, s: &Size, o: &mut Scene) {
    let n = (s.h / (0.235 * s.d)).round().max(4.0);
    let h = s.h / n;
    let q = lanes(p, s, n, h * 1.05, 0.36, 0.50, true);
    o.field = Some(Field { kind: field::LANES, p: q, near: 0.0 });
    let col = crate::fruit::paint::CARROT;
    // 花の形のにんじんが、通った跡に舞う
    for i in 0..34u32 {
        let lane = (rnd(620, i) * n) as u32 as f32;
        let from = rnd(621, i) * s.w;
        let t = (lane_run(&q, lane) - from) / (1.15 * s.w);
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let x = if lane as u32 % 2 == 1 { s.w - from } else { from };
        let y = (lane + 0.5) * h + (rnd(622, i) - 0.5) * h + 0.10 * s.d * (t * t - 0.6 * t);
        let r = (17.0 + 22.0 * rnd(623, i)) * s.px * pop_in(t) * q[6];
        if i % 4 == 3 {
            let c = crate::fruit::paint::LEAF;
            o.sprites.push(Sprite::new(shape::LEAF, x, y, r * 1.2, t * 6.0 + i as f32, c[0], c[1], 1.0));
        } else {
            o.sprites.push(Sprite::new(shape::PLUM, x, y, r, t * 5.0 * if i % 2 == 0 { 1.0 } else { -1.0 } + i as f32, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.15]));
        }
    }
    s.area.scatter(34, 900, |id, x, y| {
        let i = (y / h).floor();
        let from = lane_time(&q, i, lane_x(&q, i, x)).min(0.80);
        let t = (p - from) / 0.42f32.min(0.98 - from);
        if (0.0..1.0).contains(&t) {
            let r = (17.0 + 22.0 * rnd(903, id)) * s.px * pop_in(t) * q[6];
            let y = y + 0.10 * s.d * (t * t - 0.6 * t);
            if id % 4 == 3 {
                let c = crate::fruit::paint::LEAF;
                o.sprites.push(Sprite::new(shape::LEAF, x, y, r * 1.2, t * 6.0 + id as f32, c[0], c[1], 1.0));
            } else {
                o.sprites.push(Sprite::new(shape::PLUM, x, y, r, t * 5.0 * if id % 2 == 0 { 1.0 } else { -1.0 } + id as f32, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.15]));
            }
        }
    });
    for i in q[11] as i32..q[12] as i32 {
        let f = lane_front(&q, i as f32);
        if (f < -h || f > s.w + h * 1.2) && !s.wide {
            continue;
        }
        let odd = i.rem_euclid(2) == 1;
        let (show, fast) = (lane_show(&q, i as f32), lane_fast(&q, i as f32));
        // VR では、入り口から反対の向きへ進むもう 1 本も
        for back in [false, true] {
            if back && !s.wide || show <= 0.0 || fast <= 0.0 {
                continue;
            }
            let (len, dir) = (h * 1.02, if odd != back { -1.0 } else { 1.0 });
            let x = f - h * 0.34;
            let x = if back { 2.0 * lane_from(&q) - x } else { x };
            let x = if odd { s.w - x } else { x };
            if x < s.x0 - 2.0 * h || x > s.x1 + 2.0 * h {
                continue;
            }
            let i = i as u32;
            let y = (i as i32 as f32 + 0.5) * h + 0.02 * h * (p * 60.0 + i as i32 as f32 * 2.0).sin();
            // 土ぼこり
            for j in 0..5u32 {
                let t = (p * 9.0 + j as f32 / 5.0 + rnd(624, i)).fract();
                let (px, py) = (x - dir * (0.75 * h + 0.9 * h * t), y + (rnd(625, i.wrapping_mul(8).wrapping_add(j)) - 0.5) * 0.5 * h);
                o.sprites.push(Sprite::new(shape::GLOW, px, py, (0.16 + 0.26 * t) * h, 0.0, [1.0, 0.95, 0.84], [1.0, 0.90, 0.74], 0.62 * (1.0 - t) * show * fast));
            }
            o.sprites.push(Sprite::new(shape::CARROT, x, y, len * 0.72 * show, -dir * PI / 2.0 + 0.07 * (p * 46.0 + i as i32 as f32).sin(), col[0], col[1], fast).k([0.0, 0.0, 0.0, 0.075]));
        }
    }
}

fn field_lanes(q: &[f32; 20], x0: f32, y: f32) -> (f32, [f32; 4]) {
    let (h, size, alt, d1, px) = (q[1], q[2], q[5] > 0.0, q[9], q[10]);
    let i0 = (y / h).floor();
    let (mut m, mut light) = (0.0f32, [0.0f32; 4]);
    for k in -1..2 {
        let i = i0 + k as f32;
        if i < q[11] || i >= q[12] {
            continue;
        }
        let x = lane_x(q, i, x0);
        let mut dy = (y - (i + 0.5) * h) / h;
        if q[13] > 0.0 {
            // VR: 列の入り口では、先頭のものと一緒に帯も細い所から
            dy /= lane_show(q, i).max(0.02);
        }
        let wave = 0.030 * (x * d1 * 9.0 + i * 2.3).sin() + 0.014 * (x * d1 * 23.0 + i).sin();
        let band = smooth(0.555 + wave, 0.535 + wave, dy.abs());
        if band <= 0.0 {
            continue;
        }
        let mut f = lane_front(q, i);
        let tip = if alt { size * 1.05 * (dy.abs() * 2.0).min(1.2).powf(1.5) } else { 0.0 };
        f -= tip;
        let d = f - x;
        // 真上と真下の近く（VR）では、先頭のものを出さないので、境目をぼかして、跡の光も消す
        let pole = if q[13] > 0.0 { smooth(56.0, 74.0, ((i + 0.5) * h - q[14]).abs() * q[15]) } else { 0.0 };
        let e = 1.5 * px + pole * 0.30 / d1;
        m = m.max(band * smooth(-e, e, d - e * pole));
        // 跡の光: VR の画面の外側では、縁の近くに縮めた位置で測る（通ってからの時間が同じなら、同じ明るさ）
        let d = if q[13] > 0.0 {
            let past = (x - q[8]).max(0.0);
            let far = past / (q[13] + past);
            // 先頭が抜けきったあとも、外側では同じ速さで薄れていく
            let on = (lane_at(q, i) - 1.0).max(0.0) * (q[8] + 2.8 * q[2]) * far;
            lane_run(q, i) - tip - x.min(q[8]) - q[13] * far + on
        } else {
            d
        };
        if d > 0.0 {
            let e = d * d1;
            let (c, a) = if alt {
                ([1.0, 0.97, 0.88], 0.62 * (-e / 0.09).exp() + 0.40 * (-e / 0.22).exp() * smooth(0.55, 0.95, (dy * 34.0 + i * 1.7).sin()))
            } else {
                ([1.0, 0.72, 0.28], 0.88 * (-(e / 0.30).powf(1.4)).exp() * (0.84 + 0.16 * (dy * 21.0 + e * 16.0 + i).sin()))
            };
            let a = a * band * (1.0 - light[3]) * q[6] * (1.0 - pole);
            light = [light[0] + c[0] * a, light[1] + c[1] * a, light[2] + c[2] * a, light[3] + a];
        }
    }
    (m, light)
}

// りんご: しゃくしゃくとかじられて、かじった跡が次の映像になる

/// かじる所（番号、位置 x, y と、かじる時刻）。画面の中のものが先
fn bites(q: &[f32; 20]) -> Vec<(u32, f32, f32, f32)> {
    let (nx, ny) = (q[0] as i32, q[1] as i32);
    let (mut o, mut out) = (Vec::new(), Vec::new());
    for j in q[14] as i32..q[15] as i32 {
        for i in q[12] as i32..q[13] as i32 {
            let x = q[2] + (i as f32 + 0.5 * j.rem_euclid(2) as f32) * q[3];
            let at = (x, (j as f32 + 0.5) * q[4], bite_time(q, x, i, j));
            if (0..nx).contains(&i) && (0..ny).contains(&j) { o.push(((j * nx + i) as u32, at.0, at.1, at.2)) } else { out.push(((1000 + j * 40 + i) as u32, at.0, at.1, at.2)) }
        }
    }
    o.append(&mut out);
    o
}
/// 横の位置 `x` の、`i` 列 `j` 行をかじる時刻: 画面の右から左へ。VR の画面の外側では、右の縁から右へも進み、左の外側は続けてすぐに
fn bite_time(q: &[f32; 20], x: f32, i: i32, j: i32) -> f32 {
    let u = x / q[8];
    let late = if q[16] > 0.0 && i >= q[0] as i32 {
        (0.30 + 0.60 * (u - 1.0)).min(1.1)
    } else if q[16] > 0.0 && i < 0 {
        1.0 - 0.10 * u.min(0.0) / (0.10 - u.min(0.0))
    } else {
        1.0 - u.clamp(0.0, 1.0)
    };
    0.05 + 0.70 * (0.84 * late + 0.16 * rnd(540, (j * 31 + i) as u32))
}

fn apple(p: f32, s: &Size, o: &mut Scene) {
    let sx = 0.57 * s.d;
    let (nx, ny) = ((s.w / sx).ceil() + 1.0, (s.h / (0.55 * s.d)).ceil().max(2.0));
    let h = s.h / ny;
    let mut q = [0f32; 20];
    let reach = ((sx * 0.5).powi(2) + (h * 0.5).powi(2)).sqrt();
    let flesh = 0.060 * (1.0 - smooth(0.70, 0.84, p));
    q[..12].copy_from_slice(&[nx, ny, (s.w - (nx - 0.5) * sx) * 0.5, sx, h, reach * 1.08 + 0.075 * s.d, p, flesh, s.w, 1.0 / s.d, s.px, 1.0 - smooth(0.80, 0.86, p)]);
    let (cols, rows) = (s.cells(sx, 0, nx as i32, false), s.cells(h, 0, ny as i32, true));
    // 360 度の絵の端の先も（反対側と混ぜるのに読む）
    let more = (s.seam() / sx).ceil() as i32;
    let cols = cols.start - more..cols.end + more;
    q[12..17].copy_from_slice(&[cols.start as f32, cols.end as f32, rows.start as f32, rows.end as f32, if s.wide { 1.0 } else { 0.0 }]);
    o.field = Some(Field { kind: field::BITES, p: q, near: 0.0 });
    let col = crate::fruit::paint::APPLE;
    for (i, x, y, t0) in bites(&q) {
        // かじったかけらと、果汁
        for j in 0..9u32 {
            let id = i.wrapping_mul(12).wrapping_add(j);
            let life = 0.20 + 0.12 * rnd(630, id);
            let t = (p - t0 - 0.01) / if s.wide { life.min(0.96 - t0) } else { life };
            if !(0.0..1.0).contains(&t) {
                continue;
            }
            let a = PI + (rnd(631, id) - 0.5) * 2.6;
            let far = q[5] * 0.86 + 0.24 * s.d * ease_out(t) * (0.4 + rnd(632, id));
            let (px, py) = (x + a.cos() * far, y + a.sin() * far + 0.22 * s.d * t * t);
            let r = (11.0 + 20.0 * rnd(633, id)) * s.px * (1.0 - 0.4 * t);
            if j % 3 == 0 {
                o.sprites.push(splash(px, py, r, a, [[1.0, 0.97, 0.80], [1.0, 0.86, 0.50]], 1.0 - t * t));
            } else {
                // 皮の付いた小さなかけら
                o.sprites.push(Sprite::scaled(shape::DISC, px, py, r, r * 0.72, a + t * 6.0, [1.0, 0.98, 0.86], if j % 3 == 1 { [0.92, 0.20, 0.26] } else { [1.0, 0.90, 0.66] }, 1.0 - t.powi(3)));
            }
        }
        // 「しゃくっ」の短い線（かじった縁の外）
        let t = (p - t0) / 0.11;
        if (0.0..1.0).contains(&t) {
            for j in 0..5 {
                let a = PI + (j as f32 - 2.0) * 0.34;
                let far = q[5] * (1.03 + 0.10 * ease_out(t));
                let l = (30.0 + 16.0 * ((j % 2) as f32)) * s.px * (1.0 - 0.4 * t);
                o.sprites.push(Sprite::scaled(shape::BAR, x + a.cos() * far, y + a.sin() * far, l, 6.5 * s.px, a, WHITE, CREAM, 0.95 * (1.0 - t * t)).k([6.5 * s.px / l, 0.2, 0.0, 0.0]));
            }
        }
    }
    // りんごが弾みながら通る
    for i in 0..6u32 {
        let t = (p - 0.02 - 0.10 * i as f32) / 0.42;
        if !s.passing(t) || s.passing_size(t) < 0.02 {
            continue;
        }
        let x = s.w * (1.06 - 1.12 * t);
        let hop = (t * 3.0 * PI + 0.6).sin().abs();
        let y = s.h * (0.30 + 0.56 * rnd(634, i)) - hop * 0.16 * s.d;
        let sq = 1.0 - 0.10 * (1.0 - hop).powi(6);
        let r = (62.0 + 26.0 * rnd(635, i)) * s.px * s.passing_size(t);
        o.sprites.push(Sprite::scaled(shape::APPLE, x, y, r * (2.0 - sq), r * sq, -t * 4.0 + 0.6 * i as f32, col[0], col[1], 1.0).k([(i % 2) as f32, 0.0, 0.0, 0.11]));
    }
    s.area.scatter(5, 910, |id, x, y| {
        let t = (p - 0.02 - 0.50 * rnd(913, id)) / 0.42;
        if (0.0..1.0).contains(&t) {
            let hop = (t * 3.0 * PI + 0.6).sin().abs();
            let r = (62.0 + 26.0 * rnd(914, id)) * s.px * pop_in(t);
            o.sprites.push(Sprite::new(shape::APPLE, x + (0.5 - t) * 0.8 * s.w, y - hop * 0.16 * s.d, r, -t * 4.0 + id as f32, col[0], col[1], 1.0).k([(id % 2) as f32, 0.0, 0.0, 0.11]));
        }
    });
}

fn field_bites(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let mut d = 9.0f32;
    // 届くのは、まわりのますの分だけ
    let (jc, ic) = ((y / q[4]).floor() as i32, ((x - q[2]) / q[3]).floor() as i32);
    for j in (jc - 1).max(q[14] as i32)..(jc + 2).min(q[15] as i32) {
        for i in (ic - 2).max(q[12] as i32)..(ic + 3).min(q[13] as i32) {
            let id = j * 31 + i;
            let (cx, cy) = (q[2] + (i as f32 + 0.5 * j.rem_euclid(2) as f32) * q[3], (j as f32 + 0.5) * q[4]);
            let t = q[6] - bite_time(q, cx, i, j);
            if t <= 0.0 {
                continue;
            }
            let g = (t / 0.035).min(1.0);
            let (u, v) = ((x - cx) * q[9], (y - cy) * q[9]);
            // 歯の形に、縁がなみなみになる
            let s = 1.0 - 0.055 * (1.0 - (v.atan2(u) * 6.0 + id as f32).cos().abs());
            d = d.min((u * u + v * v).sqrt() - q[5] * q[9] * s * (g * (2.0 - g)));
        }
    }
    let w = q[7];
    let e = 1.5 * q[10] * q[9];
    let m = smooth(-w + e, -w - e, d);
    // 外から: 赤い皮、実、次の映像に落ちる影
    let skin = smooth(0.012 + e, 0.012 - e, d) * q[11];
    let flesh = smooth(e, -e, d);
    let c = mix3([0.86, 0.13, 0.20], mix3([1.0, 0.985, 0.88], [0.99, 0.91, 0.66], smooth(-w * 0.45, -w, d)), flesh);
    let a = skin * (1.0 - m);
    let sh = 0.30 * m * (-(-w - d).max(0.0) / 0.035).exp() * q[11];
    (m, [c[0] * a, c[1] * a, c[2] * a, a + sh * (1.0 - a)])
}

// ぶどう: 粒が上から次々に実り、粒の中が次の映像になって、つながる

fn grapes(p: f32, s: &Size, o: &mut Scene) {
    use crate::fruit::paint::*;
    let cell = 0.215 * s.d;
    let row = cell * 0.866;
    let (nx, ny) = ((s.w / cell).ceil() as i32 + 2, (s.h / row).ceil() as i32 + 1);
    let (x0, y0) = ((s.w - (nx as f32 - 0.5) * cell) * 0.5, (s.h - (ny as f32 - 1.0) * row) * 0.5);
    let far = (s.w * 0.5).hypot(s.h * 1.1);
    let g = span(0.52, 0.88, p);
    let mut front = Vec::new();
    for j in s.cells(row, 0, ny, true) {
        for i in s.cells(cell, 0, nx, false) {
            let id = (j * 61 + i) as u32;
            let (x, y) = (x0 + (i as f32 + 0.5 * j.rem_euclid(2) as f32) * cell, y0 + j as f32 * row);
            if s.skip(i, y) {
                continue;
            }
            let at = s.near(x, y);
            let order = (at[0] - s.w * 0.5).hypot(at[1] + 0.1 * s.h) / far;
            let t = p - 0.02 - 0.40 * order.min(if s.wide { 1.12 } else { 1.0 }) - 0.05 * rnd(640, id);
            if t <= 0.0 {
                continue;
            }
            let swell = back(t / 0.11);
            let sway = 0.012 * s.d * (p * 14.0 + rnd(641, id) * 6.0).sin() * (1.0 - g);
            let r = cell * 0.555 * swell * (1.0 + 0.07 * rnd(642, id));
            // 実の色が消えて、中が次の映像になる
            let clear = smooth(0.13, 0.25, t);
            let mut wd = window(shape::DISC, x + sway, y, r * (1.0 + 0.42 * g), 0.0, 0.30 * g, -0.10 * (1.0 - smooth(0.0, 0.5, g)));
            wd.alpha = smooth(0.08, 0.12, t);
            o.windows.push(wd);
            let c = match (rnd(643, id) * 8.0) as u32 {
                0 | 1 => GRAPE_RED,
                2 => MUSCAT,
                _ => GRAPE,
            };
            if clear < 1.0 {
                front.push(Sprite::new(shape::BERRY, x + sway, y, r, 0.0, c[0], c[1], 1.0 - clear));
            }
            // つやのある縁が残る
            let rim = smooth(0.12, 0.22, t) * (1.0 - smooth(0.0, 0.42, g));
            if rim > 0.0 {
                front.push(Sprite::new(shape::RING, x + sway, y, r * 1.06, 0.0, mix3(c[0], WHITE, 0.25), c[1], 0.85 * rim).k([0.085, 0.0, 0.0, 0.0]));
                front.push(Sprite::scaled(shape::DISC, x + sway - 0.36 * r, y - 0.42 * r, 0.22 * r, 0.12 * r, -0.64, WHITE, WHITE, 0.75 * rim));
            }
        }
    }
    o.sprites.append(&mut front);
    // 上に葉とつる
    let show = back(span(0.0, 0.12, p));
    let up = ease_in_out(span(0.58, 0.86, p));
    let (cx, cy) = (s.w * 0.5, -0.01 * s.h - 0.40 * s.d * up);
    let c = LEAF;
    if up < 1.0 && show > 0.0 {
        for (a, l, dx) in [(0.30f32, 0.175f32, 0.05f32), (PI - 0.30, 0.175, -0.05), (0.92, 0.140, 0.02), (PI - 0.92, 0.140, -0.02)] {
            let a = a + 0.05 * (p * 13.0 + a * 3.0).sin();
            let l = l * s.d * show.max(0.01);
            o.sprites.push(Sprite::scaled(shape::LEAF, cx + dx * s.d + a.cos() * l, cy + a.sin() * l, l, l * 1.35, a, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.045]));
        }
    }
    if s.wide && up < 1.0 && show > 0.0 {
        // 画面の上の縁の外: つると、上へ向いた葉
        let stem = 0.10 * s.d * show;
        o.sprites.push(Sprite::scaled(shape::BAR, cx, cy - stem, 9.0 * s.px, stem, 0.0, [0.52, 0.74, 0.34], [0.34, 0.56, 0.24], 1.0).k([stem / (9.0 * s.px), 0.9, 0.0, 0.0]));
        for (a, l) in [(-0.45f32, 0.15f32), (0.45 - PI, 0.15)] {
            let (a, l) = (a + 0.05 * (p * 13.0 + a * 3.0).sin(), l * s.d * show);
            o.sprites.push(Sprite::scaled(shape::LEAF, cx + a.cos() * l, cy + a.sin() * l, l, l * 1.35, a, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.045]));
        }
    }
    twinkle(p, s, o, 36, 920, (0.06, 0.66, 0.20), (20.0, 34.0), &[WHITE, LAV]);
    for i in 0..46u32 {
        let t = (p - 0.06 - 0.66 * rnd(645, i)) / 0.20;
        if (0.0..1.0).contains(&t) {
            o.sprites.push(Sprite::new(shape::SPARK, rnd(646, i) * s.w, rnd(647, i) * s.h, (20.0 + 34.0 * rnd(648, i)) * s.px * bell(t), 0.0, WHITE, LAV, bell(t)));
        }
    }
}

// パイナップル: 真ん中に出て、皮の模様が画面に広がり、ひし形が 1 つずつ開く

fn pineapple(p: f32, s: &Size, o: &mut Scene) {
    use crate::fruit::paint::*;
    let (cx, cy) = (s.w * 0.5, s.h * 0.5);
    let (sx, sy) = (0.185 * s.d, 0.225 * s.d);
    let mut q = [0f32; 20];
    // 模様の境が画素の真ん中にぴったり重ならないように、少しだけずらす（重なると、CPU と GPU で違うひし形に入る画素が出る）
    q[..10].copy_from_slice(&[cx + 0.0137 * sx, cy + 0.0071 * sy, sx, sy, 1.0 / (s.diag * 0.5), p, (1.55 / sx.max(1.0)).min(0.05), s.w, s.h, s.order]);
    o.field = Some(Field { kind: field::SCALES, p: q, near: 0.0 });
    // 主役: ぽんと出て弾み、跳び上がって去る
    let r0 = 0.40 * s.d;
    let fly = span(0.42, 0.66, p);
    if fly < 1.0 {
        let k = back(span(0.0, 0.13, p)).max(0.0);
        let sq = 0.10 * ((p - 0.12).max(0.0) * 40.0).sin() * (-(p - 0.12).max(0.0) * 12.0).exp() - 0.16 * bell(span(0.34, 0.45, p));
        let y = cy - 0.02 * s.d + 0.16 * r0 * bell(span(0.34, 0.45, p)) - (1.1 * s.h + r0) * fly * fly;
        let rot = 0.10 * (p * 22.0).sin() * (1.0 - fly) + 0.9 * fly * fly;
        o.sprites.push(Sprite::new(shape::GLOW, cx, y + 0.1 * r0, r0 * 1.9 * k, 0.0, [1.0, 0.95, 0.70], GOLD, 0.60 * (1.0 - fly)));
        o.sprites.push(Sprite::scaled(shape::PINE, cx, y, r0 * k * (1.0 - sq), r0 * k * (1.0 + sq), rot, PINE[0], PINE[1], 1.0).k([0.0, 0.0, 0.0, 0.055]));
    }
    // 葉が飛び出す
    for i in 0..26u32 {
        let t = (p - 0.13 - 0.05 * rnd(650, i)) / (0.44 + 0.2 * rnd(651, i));
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = (i as f32 + 0.6 * rnd(652, i)) / 26.0 * TAU;
        let far = (0.30 + (0.35 + 0.65 * rnd(653, i)) * ease_out(t)) * s.d;
        let (x, y) = (cx + a.cos() * far * 1.3, cy + a.sin() * far + 0.30 * s.d * t * t);
        let r = (36.0 + 34.0 * rnd(654, i)) * s.px * (1.0 - smooth(0.6, 1.0, t));
        if i % 5 == 0 {
            o.sprites.push(Sprite::new(shape::PINE, x, y, r * 1.5, t * 5.0 + i as f32, PINE[0], PINE[1], 1.0).k([0.0, 0.0, 0.0, 0.11]));
        } else {
            o.sprites.push(Sprite::scaled(shape::LEAF, x, y, r, r * 0.62, a + t * 4.0 * if i % 2 == 0 { 1.0 } else { -1.0 }, LEAF[0], LEAF[1], 1.0));
        }
    }
    for i in 0..50u32 {
        let t = (p - 0.14 - 0.66 * rnd(655, i)) / 0.18;
        if (0.0..1.0).contains(&t) {
            o.sprites.push(Sprite::new(shape::SPARK, rnd(656, i) * s.w, rnd(657, i) * s.h, (22.0 + 40.0 * rnd(658, i)) * s.px * bell(t), 0.0, CREAM, GOLD, bell(t)));
        }
    }
    s.area.scatter(18, 930, |id, x, y| {
        let from = 0.10 + 0.42 * rnd(933, id);
        let t = (p - from) / (0.40 + 0.2 * rnd(934, id)).min(0.98 - from);
        if (0.0..1.0).contains(&t) {
            let r = (36.0 + 34.0 * rnd(935, id)) * s.px * pop_in(t);
            let (y, turn) = (y + 0.30 * s.d * (t * t - 0.4 * t), t * 4.5 * if id % 2 == 0 { 1.0 } else { -1.0 } + id as f32);
            if id % 3 == 0 {
                o.sprites.push(Sprite::new(shape::PINE, x, y, r * 1.5, 0.3 * turn.sin(), PINE[0], PINE[1], 1.0).k([0.0, 0.0, 0.0, 0.11]));
            } else {
                o.sprites.push(Sprite::scaled(shape::LEAF, x, y, r, r * 0.62, turn, LEAF[0], LEAF[1], 1.0));
            }
        }
    });
    twinkle(p, s, o, 44, 940, (0.14, 0.66, 0.18), (22.0, 40.0), &[CREAM, GOLD]);
}

fn field_scales(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let cover = crate::decor::cover;
    let (u, v) = ((x - q[0]) / q[2], (y - q[1]) / q[3]);
    let (a, b) = (u + v, u - v);
    let (i, j) = (a.floor(), b.floor());
    let (l, k) = (a - i - 0.5, b - j - 0.5);
    let id = (i as i32 + 200) as u32 * 401 + (j as i32 + 200) as u32;
    let (mut cx, mut cy) = ((i + j + 1.0) * 0.5 * q[2], (i - j) * 0.5 * q[3]);
    if q[9] > 0.0 {
        // VR の画面の外側: 出てくる順は、縁の近くに縮めた位置で
        (cx, cy) = (crate::wide::near(cx + q[0], q[7], q[9]) - q[0], crate::wide::near(cy + q[1], q[8], q[9]) - q[1]);
    }
    let far = (cx * cx + cy * cy).sqrt() * q[4];
    let late = 0.05 * rnd(541, id);
    let e = 0.5 - l.abs().max(k.abs());
    let g1 = ((q[5] - 0.15 - 0.30 * far - late) / 0.10).clamp(0.0, 1.0);
    let g2 = ((q[5] - 0.44 - 0.30 * far - late) / 0.12).clamp(0.0, 1.0);
    let gold = if g1 > 0.0 { cover(0.5 - e - 0.53 * g1, q[6]) } else { 0.0 };
    let hole = if g2 > 0.0 { cover(0.5 - e - 0.53 * g2, q[6]) } else { 0.0 };
    let [c0, c1] = crate::fruit::paint::PINE;
    let mut c = mix3(c0, c1, smooth(-0.5, 0.6, l - k + 0.2));
    c = mix3(c, [1.0, 0.93, 0.62], 0.65 * smooth(0.05, 0.36, e) * smooth(0.15, -0.45, l - k));
    // 溝の近くはやわらかい影でふっくらと。溝の縁は、どの大きさでもくっきり（1 画素のなめらかさ q[6]）。
    // 真ん中の芽は、葉より目立たないように、やわらかい縁のまま
    c = mix3(c, c1.map(|v| v * 0.80), 0.55 * smooth(0.20, 0.05, e));
    c = mix3(c, c1.map(|v| v * 0.52), cover(e - 0.050, q[6]));
    c = mix3(c, [0.46, 0.58, 0.20], 0.85 * smooth(0.13, 0.09, (l + 0.03).hypot(k - 0.03)));
    // 金色になる瞬間に光る
    c = mix3(c, [1.0, 0.98, 0.84], 0.75 * (g1 * PI).sin());
    let a = gold * (1.0 - hole);
    (hole, [c[0] * a, c[1] * a, c[2] * a, a])
}

// 桃: 川を流れてきて、ぱかっと割れ、光の中から次の映像が広がる

fn peach(p: f32, s: &Size, o: &mut Scene) {
    let col = crate::fruit::paint::PEACH;
    let come = ease_out(span(0.0, 0.30, p));
    let split = span(0.42, 0.80, p);
    let grow = span(0.50, 0.94, p).powf(2.0);
    // 川の水面
    let water = smooth(0.0, 0.05, p) * (1.0 - smooth(0.50, 0.66, p));
    let level = s.h / s.d * mix(1.05, 0.70, ease_out(span(0.0, 0.16, p))) + 0.5 * smooth(0.44, 0.66, p);
    let mut q = [0f32; 20];
    q[..5].copy_from_slice(&[level, p, s.px, 1.0 / s.d, water]);
    let r0 = 0.40 * s.d;
    let bob = (1.0 - smooth(0.26, 0.40, p)) * 0.030 * s.d * (p * 34.0).sin();
    let cx = mix(-0.30 * s.w, 0.5 * s.w, come);
    // VR では、画面の左の外側から来る
    let (cx, cy) = (if s.wide { far(cx, s.w, 0.32 * s.w) } else { cx }, s.h * 0.5 + bob);
    let rock = 0.16 * (p * 25.0).sin() * (1.0 - smooth(0.24, 0.38, p)) + 0.05 * (p * 130.0).sin() * bell(span(0.33, 0.43, p));
    let r = r0 * (1.0 + 0.06 * bell(span(0.36, 0.46, p))) * s.emerge(p / 0.07);
    if water > 0.0 {
        o.field = Some(Field { kind: field::RIVER, p: q, near: 0.0 });
    }
    // 割れ目からの光
    let lit = smooth(0.36, 0.44, p) * (1.0 - smooth(0.53, 0.66, p));
    if lit > 0.0 {
        o.sprites.push(Sprite::new(shape::GLOW, cx, cy, r * (2.5 + 2.0 * split), 0.0, [1.0, 0.99, 0.90], [1.0, 0.88, 0.66], lit));
    }
    if p > 0.42 {
        let k = mix(r, s.diag * 0.95, grow) * s.reach(cx, cy, 0.76);
        o.windows.push(window(shape::PEACH, cx, cy, k, rock, 0.0, 0.0).plain());
        // 開いた縁の光
        let edge = 1.0 - smooth(0.05, 0.60, grow);
        let th = r / k;
        o.sprites.push(Sprite::new(shape::PEACH, cx, cy, k, rock, [1.0, 0.70, 0.76], WHITE, 0.90 * edge).k([0.0, 0.0, 0.105 * th, 0.0]).plain());
        o.sprites.push(Sprite::new(shape::PEACH, cx, cy, k, rock, [1.0, 0.98, 0.90], WHITE, edge).k([0.0, 0.0, 0.055 * th, 0.0]).plain());
    }
    // 光の筋
    for i in 0..14u32 {
        let t = (p - 0.42 - 0.03 * rnd(660, i)) / 0.34;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = (i as f32 + 0.5 * rnd(661, i)) / 14.0 * TAU;
        let l = (0.35 + 0.5 * rnd(662, i)) * s.d;
        let far = 0.30 * s.d + 0.75 * s.d * ease_out(t);
        o.sprites.push(Sprite::scaled(shape::STREAK, cx + a.cos() * far, cy + a.sin() * far, l * 0.5, 13.0 * s.px, a, CREAM, GOLD, 0.8 * (1.0 - t)));
    }
    // 桃の半分ずつが左右へ
    let part = ease_out(split * 1.15);
    let away = 1.0 - smooth(0.86, 1.0, split);
    if part < 0.001 {
        o.sprites.push(Sprite::new(shape::PEACH, cx, cy, r, rock, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.045]));
    } else if away > 0.0 {
        for side in [-1.0f32, 1.0] {
            let dx = side * part * (0.5 * s.w + 1.1 * r0);
            let y = cy - 0.12 * s.d * bell(part) + 0.35 * s.d * part * part;
            o.sprites.push(Sprite::new(shape::PEACH, cx + dx, y, r, rock + side * 1.1 * part, col[0], col[1], away).k([side, 0.0, 0.0, 0.045]));
        }
    }
    // 水しぶき
    for i in 0..22u32 {
        let t = ((p - 0.02) * 7.0 + rnd(663, i)).fract();
        if water <= 0.0 || p > 0.42 {
            break;
        }
        let a = -PI * (0.15 + 0.7 * rnd(664, i));
        let (x, y) = (cx + a.cos() * r * (0.75 + 0.5 * t), level * s.d + a.sin() * r * 0.30 * t + 0.25 * r * t * t);
        o.sprites.push(Sprite::new(shape::DISC, x, y, (6.0 + 13.0 * rnd(665, i)) * s.px * (1.0 - t), 0.0, WHITE, [0.72, 0.92, 1.0], 0.9 * water * (1.0 - t)));
    }
    // 桃の花びら
    for i in 0..60u32 {
        let t = (p - 0.42 - 0.08 * rnd(666, i)) / (0.33 + 0.14 * rnd(667, i));
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = rnd(668, i) * TAU;
        let far = (0.15 + (0.45 + 0.75 * rnd(669, i)) * ease_out(t)) * s.d;
        let (x, y) = (cx + a.cos() * far * 1.35, cy + a.sin() * far + 0.22 * s.d * t * t);
        let flip = (t * 9.0 + rnd(670, i) * 6.0).cos();
        let r = (17.0 + 20.0 * rnd(671, i)) * s.px * (1.0 - smooth(0.7, 1.0, t));
        o.sprites.push(Sprite::scaled(shape::PETAL, x, y, r * (0.25 + 0.75 * flip.abs()), r, a + t * 5.0, [1.0, 0.82, 0.88], [1.0, 0.52, 0.66], 1.0));
    }
    s.area.scatter(56, 950, |id, x, y| {
        let t = (p - 0.10 - 0.50 * rnd(953, id)) / (0.28 + 0.10 * rnd(954, id));
        if (0.0..1.0).contains(&t) {
            let ph = rnd(955, id) * 6.0;
            let r = (17.0 + 20.0 * rnd(956, id)) * s.px * back(t * 5.0) * (1.0 - smooth(0.7, 1.0, t));
            o.sprites.push(Sprite::scaled(shape::PETAL, x + 0.10 * s.d * (t * 5.0 + ph).sin(), y + 0.30 * s.d * (t - 0.4), r * (0.25 + 0.75 * (t * 9.0 + ph).cos().abs()), r, ph + t * 5.0, [1.0, 0.82, 0.88], [1.0, 0.52, 0.66], 1.0));
        }
    });
    twinkle(p, s, o, 30, 960, (0.30, 0.42, 0.22), (16.0, 30.0), &[CREAM, GOLD, PINK]);
}

fn field_river(q: &[f32; 20], x: f32, y: f32) -> (f32, [f32; 4]) {
    let (x, y) = (x * q[3], y * q[3]);
    let e = 1.5 * q[2] * q[3];
    let mut c = [0.0f32; 4];
    for i in 0..3 {
        let k = i as f32;
        let f = q[0] + 0.075 * k + 0.022 * (x * (5.0 + k) - q[1] * (9.0 + 3.0 * k) + k * 2.0).sin() + 0.010 * (x * 13.0 - q[1] * 17.0 + k).sin();
        let d = y - f;
        let a = smooth(-e, e, d) * 0.80;
        let foam = (-(d.max(0.0) / 0.012).powi(2)).exp();
        let w = mix3(mix3([0.62, 0.88, 0.98], [0.30, 0.62, 0.90], k * 0.5), WHITE, 0.85 * foam);
        c = [w[0] * a + c[0] * (1.0 - a), w[1] * a + c[1] * (1.0 - a), w[2] * a + c[2] * (1.0 - a), a + c[3] * (1.0 - a)];
    }
    (0.0, c.map(|v| v * q[4]))
}

// さくらんぼ: 茎でつながった 2 つの実が、揺れながら下りてきて、実の中が次の映像になって広がる

fn cherries(p: f32, s: &Size, o: &mut Scene) {
    let col = crate::fruit::paint::CHERRY;
    // 下りてきて、弾んで止まる
    let t = span(0.0, 0.20, p);
    let fall = 1.0 - ease_out(t) + 0.08 * (t * 9.0).sin() * (1.0 - t);
    let (px, py) = (s.w * 0.5, 0.5 * s.h - 0.56 * s.d - 1.15 * s.d * fall);
    let sway = 0.42 * (-(p * 4.2)).exp() * (p * 21.0).cos();
    let grow = span(0.52, 0.93, p).powf(2.2);
    let up = ease_in_out(span(0.54, 0.80, p));
    let r0 = 0.205 * s.d;
    let mut front = Vec::new();
    let ends: Vec<(f32, f32, f32)> = [(-1.0f32, 0.62f32), (1.0, 0.70)].iter().map(|(side, l)| {
        let a = side * 0.36 + sway * (1.0 + 0.12 * side);
        (px + a.sin() * l * s.d, py + a.cos() * l * s.d, a)
    }).collect();
    // 茎と葉（広がるときに、上へ抜ける）
    let lift = 0.9 * s.d * up;
    if up < 1.0 {
        for (x, y, a) in &ends {
            let (tx, ty) = (x - a.sin() * r0 * 0.80, y - a.cos() * r0 * 0.80);
            let (mx, my) = ((px + tx) * 0.5, (py + ty) * 0.5 - lift);
            let l = (tx - px).hypot(ty - py) * 0.5;
            front.push(Sprite::scaled(shape::BAR, mx, my, 9.0 * s.px, l, -a, [0.52, 0.74, 0.34], [0.34, 0.56, 0.24], 1.0).k([l / (9.0 * s.px), 0.9, 0.0, 0.0]));
        }
        let c = crate::fruit::paint::LEAF;
        for (a, l) in [(0.10f32, 0.19f32), (PI - 0.35, 0.14)] {
            let a = a + 0.5 * sway;
            front.push(Sprite::new(shape::LEAF, px + a.cos() * l * s.d, py + a.sin() * l * s.d - lift, l * s.d, a, c[0], c[1], 1.0).k([0.0, 0.0, 0.0, 0.05]));
        }
    }
    let clear = smooth(0.26, 0.42, p);
    let line = 1.0 - smooth(0.05, 0.45, grow);
    for (i, (x, y, a)) in ends.iter().enumerate() {
        let r = r0 * back(span(0.0, 0.06, p)).max(0.01) * (1.0 + 0.05 * bell(span(0.42, 0.54, p)));
        let k = mix(r, s.diag * 0.86, grow) * s.reach(s.w * 0.5, s.h * 0.5, 0.76);
        o.windows.push(Sprite { alpha: smooth(0.22, 0.26, p), ..window(shape::DISC, *x, *y, k * 0.95, 0.0, 0.0, 0.0) }.plain());
        if clear < 1.0 {
            front.push(Sprite::new(shape::BERRY, *x, *y, k, -a, col[0], col[1], 1.0 - clear).k([1.0, 0.0, 0.0, 0.05]));
        }
        if line > 0.0 {
            let th = r0 / k;
            front.push(Sprite::new(shape::RING, *x, *y, k * 1.02, 0.0, col[0], col[1], clear * line).k([0.075 * th + 0.004, 0.0, 0.0, 0.0]).plain());
            front.push(Sprite::new(shape::RING, *x, *y, k * (1.02 + 0.10 * th), 0.0, WHITE, WHITE, clear * line * 0.9).k([0.028 * th + 0.002, 0.0, 0.0, 0.0]).plain());
            front.push(Sprite::scaled(shape::DISC, x - 0.40 * r, y - 0.46 * r, 0.20 * r, 0.11 * r, -0.64, WHITE, WHITE, 0.8 * clear * (1.0 - smooth(0.0, 0.15, grow))));
        }
        // 実が触れ合うときの光
        for (j, t0) in [0.10f32, 0.25, 0.40].iter().enumerate() {
            let t = (p - t0 - 0.02 * i as f32) / 0.16;
            if (0.0..1.0).contains(&t) {
                front.push(Sprite::new(shape::SPARK, *x + (0.5 - i as f32) * r0 * 1.7, *y - r0 * (0.5 + 0.2 * j as f32), 74.0 * s.px * bell(t), 0.0, WHITE, PINK, bell(t)));
            }
        }
    }
    // まわりに小さなさくらんぼとハート
    for i in 0..12u32 {
        let t = (p - 0.14 - 0.026 * i as f32) / 0.46;
        if !(0.0..1.0).contains(&t) {
            continue;
        }
        let a = (i as f32 + 0.4 * (rnd(680, i) - 0.5)) / 12.0 * TAU - 1.2;
        let far = (0.52 + 0.10 * rnd(681, i)) * s.d * (0.78 + 0.22 * ease_out(t * 2.5));
        let (x, y) = (s.w * 0.5 + a.cos() * far * 1.36, s.h * 0.5 + a.sin() * far * 0.84);
        let (k, turn) = (pop_in(t), (rnd(682, i) - 0.5) * 0.9 + 0.24 * (p * 19.0 + i as f32).sin());
        if i % 3 == 1 {
            o.sprites.push(Sprite::new(shape::HEART, x, y, 32.0 * s.px * k, turn, [1.0, 0.62, 0.72], ROSE, 1.0).k([0.16, 0.0, 0.8, 0.0]));
        } else {
            o.sprites.push(Sprite::new(shape::CHERRIES, x, y, (56.0 + 16.0 * rnd(683, i)) * s.px * k, turn, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.11]));
        }
    }
    s.area.scatter(12, 970, |id, x, y| {
        let t = (p - 0.14 - 0.36 * rnd(973, id)) / 0.46;
        if (0.0..1.0).contains(&t) {
            let (k, turn) = (pop_in(t), (rnd(974, id) - 0.5) * 0.9 + 0.24 * (p * 19.0 + id as f32).sin());
            if id % 3 == 1 {
                o.sprites.push(Sprite::new(shape::HEART, x, y, 32.0 * s.px * k, turn, [1.0, 0.62, 0.72], ROSE, 1.0).k([0.16, 0.0, 0.8, 0.0]));
            } else {
                o.sprites.push(Sprite::new(shape::CHERRIES, x, y, (56.0 + 16.0 * rnd(975, id)) * s.px * k, turn, col[0], col[1], 1.0).k([0.0, 0.0, 0.0, 0.11]));
            }
        }
    });
    twinkle(p, s, o, 30, 980, (0.12, 0.60, 0.20), (18.0, 32.0), &[WHITE, PINK]);
    o.sprites.append(&mut front);
}

/// 画面全体の式の 1 画素: (次の映像の見える割合, 上に重ねる色（プリマルチプライド）)。(x, y) は絵の全体の画素の中心。GPU の `dc_area` と同じ式
pub fn field_px(a: &Area, f: &Field, x: f32, y: f32) -> (f32, [f32; 4]) {
    let Some((k, other)) = a.seam(x) else { return field_at(a, f, x, y) };
    // 360 度の絵の左右の端は、つながって見えるように、反対側の値を混ぜる
    let (p, q) = (field_at(a, f, x, y), field_at(a, f, other, y));
    (mix(p.0, q.0, k), std::array::from_fn(|i| mix(p.1[i], q.1[i], k)))
}

fn field_at(a: &Area, f: &Field, x: f32, y: f32) -> (f32, [f32; 4]) {
    let (from, y0) = (x - a.at[0], y - a.at[1]);
    let (x, y) = a.near(f.near, x, y);
    match f.kind {
        field::STAR_TAIL => field_star_tail(&f.p, x, y),
        field::WIND if a.wide => {
            // 真上と真下の近くでは、風の光を消す（極に集まって、細い筋に見えるため）
            let (m, l) = field_wind(&f.p, x, y);
            (m, l.map(|v| v * a.fade(y0)))
        }
        field::WIND => field_wind(&f.p, x, y),
        field::RIBBON => field_ribbon(&f.p, x, y),
        field::RAINBOW => field_rainbow(&f.p, x, y),
        field::LIVE => field_live(&f.p, from, y),
        field::FLASH => field_flash(&f.p, x, y),
        field::MAGIC => field_magic(&f.p, x, y),
        field::MIRROR => field_mirror(&f.p, x, y),
        field::IRIS => field_iris(&f.p, x, y),
        field::LANES => field_lanes(&f.p, x, y),
        field::BITES => field_bites(&f.p, x, y),
        field::SCALES => field_scales(&f.p, x, y),
        field::RIVER => field_river(&f.p, x, y),
        _ => (0.0, [0.0; 4]),
    }
}

impl Scene {
    /// 次の映像の絵が読む位置のずれの、いちばん大きい値（画素）。帯に分けた合成で、読む範囲を広げるのに使う
    pub fn lens_reach(&self) -> f32 {
        // ずれは中心からの距離 × 強さ × |r^4 - 0.35|（r^2 は 1.4 まで = 1.61 倍まで）
        self.windows.iter().map(|s| s.half[0].max(s.half[1]) * s.c0[1].abs() * 1.61).fold(0.0, f32::max)
    }
}

/// 窓の画像: 画素ごとに (次の映像の見える割合, 割合 × 絵のずれ x, 割合 × y)
pub fn mask(s: &Scene, w: u32, h: u32) -> Vec<[f32; 3]> {
    use rayon::prelude::*;
    let n = w as usize;
    if s.done {
        return vec![[1.0, 0.0, 0.0]; n * h as usize];
    }
    let mut out = vec![[0f32; 3]; n * h as usize];
    const ROWS: usize = 16;
    out.par_chunks_mut(n * ROWS).enumerate().for_each(|(i, band)| {
        let (y0, y1) = ((i * ROWS) as u32, (i * ROWS + band.len() / n) as u32);
        if let Some(f) = &s.field {
            for (k, d) in band.iter_mut().enumerate() {
                d[0] = field_px(&s.area, f, (k % n) as f32 + 0.5, (y0 as usize + k / n) as f32 + 0.5).0;
            }
        }
        for v in &s.windows {
            let Some(b) = v.bbox(w, h) else { continue };
            for y in b[1].max(y0)..b[3].min(y1) {
                for x in b[0]..b[2] {
                    let (c, dx, dy) = window_px(v, x as f32 + 0.5, y as f32 + 0.5);
                    if c > 0.0 {
                        let d = &mut band[(y - y0) as usize * n + x as usize];
                        let inv = 1.0 - c;
                        *d = [c + d[0] * inv, c * dx + d[1] * inv, c * dy + d[2] * inv];
                    }
                }
            }
        }
    });
    out
}

/// 映像 `src`（`w` x `h` のプリマルチプライド）を窓で切り分けた 1 画素（(x, y) の画素）。`incoming` は次の映像（窓の中）。GPU の `fs_reveal` と同じ式
#[inline]
pub fn reveal_px(src: &[f32], m: &[f32; 3], w: usize, h: usize, x: usize, y: usize, incoming: bool, gain: f32) -> [f32; 4] {
    let at = |x: usize, y: usize| -> [f32; 4] {
        let i = (y * w + x) * 4;
        [src[i], src[i + 1], src[i + 2], src[i + 3]]
    };
    let (c, k) = if !incoming {
        (at(x, y), 1.0 - m[0])
    } else if m[0] <= 0.0 {
        return [0.0; 4];
    } else if m[1] == 0.0 && m[2] == 0.0 {
        (at(x, y), m[0])
    } else {
        // 画素の中心が (i + 0.5) の双線形。画像の外は端の画素
        let sx = (x as f32 + m[1] / m[0]).clamp(0.0, w as f32 - 1.0);
        let sy = (y as f32 + m[2] / m[0]).clamp(0.0, h as f32 - 1.0);
        let (fx, fy) = (sx.floor(), sy.floor());
        let (tx, ty) = (sx - fx, sy - fy);
        let (i, j) = (fx as usize, fy as usize);
        let (i1, j1) = ((i + 1).min(w - 1), (j + 1).min(h - 1));
        let (a, b, c, d) = (at(i, j), at(i1, j), at(i, j1), at(i1, j1));
        (std::array::from_fn(|k| mix(mix(a[k], b[k], tx), mix(c[k], d[k], tx), ty)), m[0])
    };
    [c[0] * k * gain, c[1] * k * gain, c[2] * k * gain, c[3] * k]
}

/// 光と粒を `dst` に重ねる（`LayerContent::Decor`）
pub fn draw(dst: &mut [f32], w: u32, h: u32, s: &Scene, tone: &crate::decor::Tone) {
    use rayon::prelude::*;
    if let Some(f) = &s.field {
        dst.par_chunks_mut(w as usize * 4).enumerate().for_each(|(y, row)| {
            for (x, d) in row.chunks_mut(4).enumerate() {
                let c = field_px(&s.area, f, x as f32 + 0.5, y as f32 + 0.5).1;
                if c[3] <= 0.0 {
                    continue;
                }
                let c = tone.px(c);
                let inv = 1.0 - c[3];
                for k in 0..4 {
                    d[k] = c[k] + d[k] * inv;
                }
            }
        });
    }
    crate::decor::draw(dst, w, h, &s.sprites, tone, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = TransitionKind> {
        TransitionKind::DECOR.into_iter().chain(TransitionKind::FRUIT)
    }

    const SIZES: [(u32, u32); 6] = [(192, 108), (120, 120), (108, 192), (256, 72), (72, 168), (160, 120)];

    /// 頭では前の映像だけ、覆い終わる所（`done`）の手前で、どの縦横比でも次の映像が隙間なく画面を覆っている。値はどこでも正しい範囲
    #[test]
    fn every_scene_covers_the_screen() {
        // 万華鏡・水彩は窓を使わない（`stage` の試験で見る）
        for kind in all().filter(|k| !crate::stage::mixes(*k)) {
            for (w, h) in SIZES {
                let s = scene(kind, 0.0, &Area::whole(w, h));
                assert!(!s.done && mask(&s, w, h).iter().all(|m| m[0] < 0.01), "{kind:?} {w}x{h}: 頭で次の映像が見える");
                let end = done(kind, false);
                let s = scene(kind, end - 0.012, &Area::whole(w, h));
                assert!(!s.done);
                let m = mask(&s, w, h);
                let low = m.iter().map(|m| m[0]).fold(1.0f32, f32::min);
                assert!(low > 0.99, "{kind:?} {w}x{h}: {end} の手前で隙間がある ({low})");
                // 窓をやめるときに、次の映像が跳ばない（レンズのずれが残っていない）
                let off = m.iter().map(|m| m[1].abs().max(m[2].abs())).fold(0.0f32, f32::max);
                assert!(off < 0.001 * w.min(h) as f32, "{kind:?} {w}x{h}: {end} の手前で映像がずれている ({off} 画素)");
                assert!(scene(kind, end, &Area::whole(w, h)).done);
                for i in 0..10 {
                    let s = scene(kind, i as f32 / 10.0 + 0.03, &Area::whole(w, h));
                    assert!(mask(&s, w, h).iter().all(|m| m.iter().all(|v| v.is_finite()) && (-1e-4..=1.0001).contains(&m[0])), "{kind:?}");
                    if let Some(f) = &s.field {
                        for (x, y) in [(0.5, 0.5), (w as f32 / 2.0, h as f32 / 2.0), (w as f32 - 0.5, h as f32 - 0.5)] {
                            let c = field_px(&s.area, f, x, y).1;
                            assert!((0.0..=1.0001).contains(&c[3]) && c[..3].iter().all(|v| (-1e-4..=c[3] + 1e-3).contains(v)), "{kind:?}: {c:?}");
                        }
                    }
                }
            }
        }
    }

    /// 頭と終わりでは、飾りが見えない（クリップの前後のコマと切れ目なくつながる）。VR の画面の外側にも
    #[test]
    fn decor_is_gone_at_both_ends() {
        let tone = crate::decor::Tone::of(crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709));
        for kind in all() {
            for a in [Area::whole(320, 180)].into_iter().chain(crate::wide::tests::vr_areas()) {
                let [w, h] = a.all;
                for p in [0.0, 119.0 / 120.0] {
                    let mut d = vec![0f32; (w * h * 4) as usize];
                    draw(&mut d, w, h, &scene(kind, p, &a), &tone);
                    let (top, at) = d.chunks(4).enumerate().map(|(i, c)| (c[3], i as u32)).fold((0.0f32, 0), |m, c| if c.0 > m.0 { c } else { m });
                    assert!(top < 0.06, "{kind:?} p {p} {a:?}: ({}, {}) に {top}", at % w, at / w);
                }
            }
        }
    }

    /// VR では、画面（正面の見える範囲）の外側も、180 度の端まで・360 度の一周まで、覆い終わる前にすっかり覆う。頭では何も出ず、値はどこでも
    /// 正しい範囲。画面の中（縁の近くは除く）の窓は、進みの 3 分の 2 まで、普通の動画と同じ
    #[test]
    fn wide_scenes_cover_everything() {
        for kind in all().filter(|k| !crate::stage::mixes(*k)) {
            let end = done(kind, true);
            assert!(end >= done(kind, false), "{kind:?}");
            for a in crate::wide::tests::vr_areas() {
                let [w, h] = a.all;
                let worst = |s: &Scene, f: fn(f32, f32) -> f32, from: f32| mask(s, w, h).iter().enumerate().map(|(i, m)| (m[0], i as u32)).fold((from, 0), |b, m| if f(b.0, m.0) == b.0 { b } else { m });
                let s = scene(kind, 0.0, &a);
                let (top, i) = worst(&s, f32::max, 0.0);
                assert!(!s.done && top < 0.01, "{kind:?} {a:?}: 頭で次の映像が見える ({}, {}) に {top}", i % w, i / w);
                let s = scene(kind, end - 0.012, &a);
                let (low, i) = worst(&s, f32::min, 1.0);
                assert!(!s.done && low > 0.99, "{kind:?} {a:?}: {end} の手前で ({}, {}) に隙間がある ({low})", i % w, i / w);
                let off = mask(&s, w, h).iter().map(|m| m[1].abs().max(m[2].abs())).fold(0.0f32, f32::max);
                assert!(off < 0.001 * a.size[1] as f32, "{kind:?} {a:?}: {end} の手前で映像がずれている ({off} 画素)");
                assert!(scene(kind, end, &a).done);
                let small = Area::whole(a.size[0], a.size[1]);
                for i in 0..7 {
                    let p = i as f32 / 10.0 + 0.05;
                    let s = scene(kind, p, &a);
                    let m = mask(&s, w, h);
                    assert!(m.iter().all(|m| m.iter().all(|v| v.is_finite()) && (-1e-4..=1.0001).contains(&m[0])), "{kind:?}");
                    let (n, [vw, vh]) = (mask(&scene(kind, p, &small), small.all[0], small.all[1]), a.size);
                    for y in vh * 3 / 10..vh * 7 / 10 {
                        for x in vw * 3 / 10..vw * 7 / 10 {
                            let (p0, q) = (m[((y + a.at[1] as u32) * w + x + a.at[0] as u32) as usize], n[(y * vw + x) as usize]);
                            assert!((0..3).all(|k| (p0[k] - q[k]).abs() < 2e-3), "{kind:?} {p} {a:?} ({x}, {y}): {p0:?} 普通の動画は {q:?}");
                        }
                    }
                    if let Some(f) = &s.field {
                        for (x, y) in (0..h).step_by(7).flat_map(|y| (0..w).step_by(7).map(move |x| (x as f32 + 0.5, y as f32 + 0.5))) {
                            let c = field_px(&s.area, f, x, y).1;
                            assert!((0.0..=1.03).contains(&c[3]) && c[..3].iter().all(|v| (-1e-4..=c[3] + 0.02).contains(v)), "{kind:?}: {c:?}");
                        }
                    }
                }
            }
        }
    }

    /// 同じ進み具合なら同じ場面。大きさを変えても同じ形（位置と大きさが同じ割合）
    #[test]
    fn scenes_scale_with_the_picture() {
        for kind in all() {
            let (a, b) = (scene(kind, 0.45, &Area::whole(640, 360)), scene(kind, 0.45, &Area::whole(1920, 1080)));
            assert_eq!((a.sprites.len(), a.windows.len()), (b.sprites.len(), b.windows.len()), "{kind:?}");
            for (x, y) in a.sprites.iter().zip(&b.sprites) {
                assert!((x.at[0] * 3.0 - y.at[0]).abs() < 0.5 && (x.at[1] * 3.0 - y.at[1]).abs() < 0.5, "{kind:?}: {:?} {:?}", x.at, y.at);
            }
        }
    }
}

//! アニメーション（ベクター）のデータ: 線・図形・部品を、フレームごとの絵と補間で動かす。設計は docs/VECTOR_ANIMATION.md、
//! ファイルの形は docs/PROJECT_FORMAT.md。
//!
//! - アニメーション（`Animation`）= シンボル（`Symbol`。部品）の集まり。一番外側のシンボル（`root`）がステージ
//! - シンボル = レイヤー（`AnimLayer`）x フレーム。後ろのレイヤーほど上に重なる
//! - レイヤー = 絵（`Cel`）の並び。絵は `at` から次の絵の `at` まで続く
//! - 絵 = 置いたもの（`Item`）の並び。`tween` があれば、次の絵の同じ `id` のものへ動かす
//!
//! 座標はアニメーションの中の物差しで、絵の細かさではない（描くのは出す先の画素の数。`lemonteavideo_render::vector`）。
//! ある時刻の絵は `Animation::scene`（`eval`）で求め、変えるのは編集コマンド（`edit`）で行う。
//!
//! 絵の中身（`Items`）は `Arc` で持ち、変えていない絵は「元に戻す」の段・再生用の写しと同じものを指す（手描きは点が多く、段ごとに写すと
//! メモリが足りなくなる）

mod edit;
mod sync;
mod eval;
pub mod file;
pub mod geom;

pub use edit::ItemRef;
pub(crate) use edit::{apply, uses_media};
pub(crate) use sync::{settings_changed, settle, timeline_gone};
pub use eval::{Draw, Drawn, Group, Node, Part, Scene, Sheet, SheetKind, moved, nodes_key, samples, text_key};
pub use geom::{Mat, PathData, Points, Rgba, Seg};

use crate::effects::BlendMode;
use crate::project::TextStyle;
use crate::time::Rational;
use serde::de::{self, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::hash::Hasher;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// シンボルの中のシンボル・`parent` をたどる深さの上限
pub const MAX_DEPTH: u32 = 16;
/// アニメーションの縦横の上限（座標の物差し）
pub const MAX_SIZE: u32 = 32768;
/// シンボルの長さの上限（フレーム）
pub const MAX_LENGTH: u32 = 1_000_000;

fn is_false(b: &bool) -> bool {
    !*b
}

fn one() -> f64 {
    1.0
}

fn is_one(v: &f64) -> bool {
    *v == 1.0
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// 整数なら小数点を付けずに書く
pub(crate) fn num_value(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e15 { Value::from(v as i64) } else { Value::from(v) }
}

/// 数（整数なら小数点を付けずに書く。ファイルが小さく、AI にも読みやすい）
#[derive(Clone, Copy)]
struct Num(f64);

impl Serialize for Num {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        num(&self.0, s)
    }
}

impl<'de> Deserialize<'de> for Num {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        f64::deserialize(d).map(Num)
    }
}

fn num<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 { s.serialize_i64(*v as i64) } else { s.serialize_f64(*v) }
}

fn nums<S: Serializer, const N: usize>(v: &[f64; N], s: S) -> Result<S::Ok, S::Error> {
    let mut q = s.serialize_seq(Some(N))?;
    for x in v {
        q.serialize_element(&Num(*x))?;
    }
    q.end()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Animation {
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// 使い道
    #[serde(default, skip_serializing_if = "AnimationKind::is_plain")]
    pub kind: AnimationKind,
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    /// 広さとフレームレートを、いつも合わせておくタイムライン（`sync`）。空の文字なら同期しない。ふつうのアニメーションだけ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_id: Option<String>,
    /// ステージ（一番外側のシンボル）
    pub root: String,
    #[serde(default)]
    pub symbols: Vec<Symbol>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// アニメーションの使い道
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AnimationKind {
    /// クリップとして置く
    #[default]
    Animation,
    /// 自作のトランジション: 前の映像・次の映像（`Shape::Input`）を置き、形で切り抜いたり動かしたりして切り替える。ステージの長さが、
    /// クリップの境目に掛けた長さに伸び縮みする（`TransitionKind::Animation`）
    Transition,
    /// 自作の文字の出し方: 文字 1 つ分（`InputKind::Text`）の動きと、まわりの飾り。終わりが、いつもの字（`effects::VideoEffect::own`）。
    /// 文字ごとに少しずつずらして掛ける。退場に使うと、逆に動く
    TextIn,
    /// 自作の文字の消し方: 始めが、いつもの字。登場に使うと、逆に動く
    TextOut,
}

impl AnimationKind {
    pub fn is_plain(&self) -> bool {
        *self == AnimationKind::Animation
    }

    /// 自作の文字の出し方・消し方か
    pub fn is_text(self) -> bool {
        matches!(self, AnimationKind::TextIn | AnimationKind::TextOut)
    }

    /// `which`（`Shape::Input`）が映る使い道か
    pub fn takes(self, which: InputKind) -> bool {
        if which == InputKind::Text { self.is_text() } else { self == AnimationKind::Transition }
    }
}

/// 部品。自分のレイヤーとフレームを持ち、ほかのシンボルの中に何度でも置ける
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Symbol {
    /// アニメーションの中で重ならない名前（AI と手書きでは、中身の分かる名前でよい）
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// 長さ（フレーム）
    pub length: u32,
    #[serde(default)]
    pub layers: Vec<AnimLayer>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// シンボルの中のレイヤー
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AnimLayer {
    /// シンボルの中で重ならない名前
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// `at` の小さい順
    #[serde(default)]
    pub cels: Vec<Cel>,
    #[serde(default = "one", skip_serializing_if = "is_one", serialize_with = "num")]
    pub opacity: f64,
    #[serde(default, skip_serializing_if = "BlendMode::is_normal")]
    pub blend: BlendMode,
    /// このレイヤーの絵の形で切り抜く（同じシンボルのレイヤー。マスクに使うレイヤーは、自分では表示されない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
    /// マスクの絵のない所だけを残す
    #[serde(default, skip_serializing_if = "is_false")]
    pub mask_invert: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 絵。`at` から次の絵の `at` まで続く（最後の絵はシンボルの終わりまで）。最初の絵より前は何もない
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Cel {
    pub at: u32,
    /// 次の絵の、同じ `id` のものまで動かす（ないものは、この絵の間そのまま）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tween: Option<Tween>,
    /// 後ろのものほど上に重なる。空なら白紙
    #[serde(default)]
    pub items: Items,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 補間
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Tween {
    #[serde(default)]
    pub ease: Ease,
    /// 途中で回す回数（正は時計回り）
    #[serde(default, skip_serializing_if = "is_zero", serialize_with = "num")]
    pub spin: f64,
}

/// 補間の速さの変わり方。ファイルでは "linear"・"in"（だんだん速く）・"out"（だんだん遅く）・"in_out" か、ベジェの 4 つの数 [x1, y1, x2, y2]
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Ease {
    #[default]
    Linear,
    In,
    Out,
    InOut,
    /// 時刻 (x) と進み具合 (y) の曲線の、2 つの制御点（CSS の cubic-bezier と同じ。y は 0〜1 の外でもよい: 行き過ぎて戻る）
    Bezier([f64; 4]),
}

const EASES: [(Ease, &str); 4] = [(Ease::Linear, "linear"), (Ease::In, "in"), (Ease::Out, "out"), (Ease::InOut, "in_out")];

impl Serialize for Ease {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Ease::Bezier(b) => nums(b, s),
            e => s.serialize_str(EASES.iter().find(|(x, _)| x == e).map_or("linear", |x| x.1)),
        }
    }
}

impl<'de> Deserialize<'de> for Ease {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Ease;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("linear / in / out / in_out / [x1, y1, x2, y2]")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Ease, E> {
                EASES.iter().find(|(_, n)| *n == v).map(|x| x.0).ok_or_else(|| E::custom(tf!("ease の {v} は使えません (linear・in・out・in_out か、[x1, y1, x2, y2])")))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, a: A) -> Result<Ease, A::Error> {
                let [x1, y1, x2, y2] = <[f64; 4]>::deserialize(de::value::SeqAccessDeserializer::new(a))?;
                Ok(Ease::Bezier([x1.clamp(0.0, 1.0), y1, x2.clamp(0.0, 1.0), y2]))
            }
        }
        d.deserialize_any(V)
    }
}

/// 置いたもの。`x`・`y`・`scale_*`・`rotation` は `origin`（その中の座標）を中心にした動きで、`parent`（同じシンボルの、同じ時刻に見えている
/// ものの `id`）があれば、その動きを引き継ぐ
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// 補間のつなぎ先と `parent` の相手に使う名前。同じ絵の中で重ならない
    pub id: Option<String>,
    pub shape: Shape,
    pub x: f64,
    pub y: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    /// 時計回りの角度（度）
    pub rotation: f64,
    pub origin: [f64; 2],
    pub opacity: f64,
    pub parent: Option<String>,
    /// 消しゴム: 描く代わりに、同じ絵の下のものを消す（下のものは壊れない）
    pub erase: bool,
    /// 知らない項目（書き戻す）
    pub extra: Map<String, Value>,
}

impl Item {
    pub fn new(shape: Shape) -> Item {
        Item { id: None, shape, x: 0.0, y: 0.0, scale_x: 1.0, scale_y: 1.0, rotation: 0.0, origin: [0.0; 2], opacity: 1.0, parent: None, erase: false, extra: Map::new() }
    }

    /// 自分の動き（`parent` を除く）
    pub fn matrix(&self) -> Mat {
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let (a, b, c, d) = (cos * self.scale_x, sin * self.scale_x, -sin * self.scale_y, cos * self.scale_y);
        let [ox, oy] = self.origin;
        [a, b, c, d, self.x + ox - a * ox - c * oy, self.y + oy - b * ox - d * oy]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// 手描きの線: 点を通るなめらかな曲線で、場所ごとに太さが変わる（太さ = `size` x 点の太さの割合）。始めと終わりは丸い
    Stroke { points: Points, size: f64, color: Rgba },
    /// 図形: 塗りと、一定の太さの縁
    Path { d: PathData, fill: Option<Paint>, line: Option<Line>, rule: FillRule },
    /// 部品
    Symbol { symbol: String, play: Play, frame: f64, speed: f64 },
    /// 文字（文字のクリップと同じ書式。真ん中が原点）
    Text(Box<TextShape>),
    /// プロジェクトの画像の素材。真ん中が原点。大きさを書かなければ、画像の 1 画素が 1
    Image { media_id: String, width: Option<f64>, height: Option<f64> },
    /// 自作のトランジションの、前の映像・次の映像（ステージいっぱいに置く）と、自作の文字の出し方・消し方の、文字 1 つ分（真ん中が原点）。
    /// ほかの使い道では、何も描かない
    Input { which: InputKind },
    /// この版が知らない種類（描かずに、そのまま書き戻す）
    Other { kind: String, fields: Map<String, Value> },
}

/// 自作のトランジションに差し込む映像と、自作の文字の出し方・消し方に差し込む文字
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// 前の映像
    From,
    /// 次の映像
    To,
    /// 文字 1 つ分（1 文字・単語・行のまとまり）
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextShape {
    pub text: String,
    pub style: TextStyle,
}

/// 部品の動かし方
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Play {
    /// くり返す。外側の時間のまま進む（まばたきの周期が、体の動きの周期に縛られない）。`frame` は始まりのずれ
    #[default]
    Loop,
    /// 1 回だけ動いて、最後の絵で止まる（置いたものが現れた所から）
    Once,
    /// `frame` 番目の絵のまま（口や目の差し替え）
    Still,
}

/// 色か、グラデーション
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Color(Rgba),
    Gradient(Gradient),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Gradient {
    #[serde(rename = "type")]
    pub kind: GradientKind,
    /// 始まり（円形なら中心）。その図形の中の座標
    #[serde(serialize_with = "nums")]
    pub from: [f64; 2],
    /// 終わり（円形なら、ここまでの距離が半径）
    #[serde(serialize_with = "nums")]
    pub to: [f64; 2],
    /// [位置 0〜1, 色] の並び
    pub stops: Vec<Stop>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GradientKind {
    Linear,
    Radial,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop(pub f64, pub Rgba);

impl Serialize for Stop {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (Num(self.0), self.1).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Stop {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <(f64, Rgba)>::deserialize(d).map(|(a, c)| Stop(a, c))
    }
}

/// 一定の太さの縁（角と端は丸い）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line {
    pub color: Rgba,
    #[serde(serialize_with = "num")]
    pub width: f64,
}

/// 輪郭が重なった所の塗り方（SVG の fill-rule と同じ）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

impl Serialize for Paint {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Paint::Color(c) => c.serialize(s),
            Paint::Gradient(g) => g.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Paint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Paint;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("\"#RRGGBB\" / {type: linear | radial, from, to, stops}")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Paint, E> {
                Rgba::deserialize(de::value::StrDeserializer::new(v)).map(Paint::Color)
            }
            fn visit_map<A: de::MapAccess<'de>>(self, a: A) -> Result<Paint, A::Error> {
                Gradient::deserialize(de::value::MapAccessDeserializer::new(a)).map(Paint::Gradient)
            }
        }
        d.deserialize_any(V)
    }
}

/// `Item` をファイルに書く形（種類ごとの項目を 1 段に並べる）
#[derive(Serialize, Deserialize, Default)]
struct RawItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<Rgba>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    points: Option<Points>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    d: Option<PathData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fill: Option<Paint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rule: Option<FillRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    play: Option<Play>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frame: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    style: Option<TextStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    width: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    height: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    which: Option<InputKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale_x: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scale_y: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rotation: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<[Num; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opacity: Option<Num>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    erase: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

impl RawItem {
    fn of(it: &Item) -> RawItem {
        let opt = |v: f64, usual: f64| (v != usual).then_some(Num(v));
        let mut r = RawItem {
            id: it.id.clone(),
            x: opt(it.x, 0.0),
            y: opt(it.y, 0.0),
            scale_x: opt(it.scale_x, 1.0),
            scale_y: opt(it.scale_y, 1.0),
            rotation: opt(it.rotation, 0.0),
            origin: (it.origin != [0.0; 2]).then_some(it.origin.map(Num)),
            opacity: opt(it.opacity, 1.0),
            parent: it.parent.clone(),
            erase: it.erase,
            extra: it.extra.clone(),
            ..Default::default()
        };
        match &it.shape {
            Shape::Stroke { points, size, color } => {
                r.kind = "stroke".into();
                (r.points, r.size) = (Some(points.clone()), Some(Num(*size)));
                // 消しゴムに色は要らない
                r.color = (!it.erase || *color != Rgba::default()).then_some(*color);
            }
            Shape::Path { d, fill, line, rule } => {
                r.kind = "path".into();
                (r.d, r.fill, r.line) = (Some(d.clone()), fill.clone(), line.clone());
                r.rule = (*rule != FillRule::NonZero).then_some(*rule);
            }
            Shape::Symbol { symbol, play, frame, speed } => {
                r.kind = "symbol".into();
                r.symbol = Some(symbol.clone());
                r.play = (*play != Play::Loop).then_some(*play);
                (r.frame, r.speed) = (opt(*frame, 0.0), opt(*speed, 1.0));
            }
            Shape::Text(t) => {
                r.kind = "text".into();
                (r.text, r.style) = (Some(t.text.clone()), Some(t.style.clone()));
            }
            Shape::Image { media_id, width, height } => {
                r.kind = "image".into();
                r.media_id = Some(media_id.clone());
                (r.width, r.height) = (width.map(Num), height.map(Num));
            }
            Shape::Input { which } => {
                r.kind = "input".into();
                r.which = Some(*which);
            }
            Shape::Other { kind, fields } => {
                r.kind = kind.clone();
                for (k, v) in fields {
                    r.extra.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
        r
    }

    fn into_item(mut self) -> Result<Item, String> {
        let kind = std::mem::take(&mut self.kind);
        let what = match &self.id {
            Some(i) => format!("{kind} \"{i}\""),
            None => kind.clone(),
        };
        let none = |f: &str| tf!("{what} に {f} がありません");
        let v = |n: Option<Num>, usual: f64| n.map_or(usual, |n| n.0);
        let shape = match kind.as_str() {
            "stroke" => Shape::Stroke { points: self.points.take().ok_or_else(|| none("points"))?, size: self.size.take().ok_or_else(|| none("size"))?.0, color: self.color.take().unwrap_or_default() },
            "path" => Shape::Path { d: self.d.take().ok_or_else(|| none("d"))?, fill: self.fill.take(), line: self.line.take(), rule: self.rule.take().unwrap_or_default() },
            "symbol" => Shape::Symbol { symbol: self.symbol.take().ok_or_else(|| none("symbol"))?, play: self.play.take().unwrap_or_default(), frame: v(self.frame.take(), 0.0), speed: v(self.speed.take(), 1.0) },
            "text" => Shape::Text(Box::new(TextShape { text: self.text.take().ok_or_else(|| none("text"))?, style: self.style.take().unwrap_or_default() })),
            "input" => Shape::Input { which: self.which.take().ok_or_else(|| none("which"))? },
            "image" => Shape::Image { media_id: self.media_id.take().ok_or_else(|| none("media_id"))?, width: self.width.take().map(|n| n.0), height: self.height.take().map(|n| n.0) },
            _ => Shape::Other { kind, fields: Map::new() },
        };
        let mut it = Item {
            id: self.id.take(),
            shape,
            x: v(self.x.take(), 0.0),
            y: v(self.y.take(), 0.0),
            scale_x: v(self.scale_x.take(), 1.0),
            scale_y: v(self.scale_y.take(), 1.0),
            rotation: v(self.rotation.take(), 0.0),
            origin: self.origin.take().map_or([0.0; 2], |o| o.map(|n| n.0)),
            opacity: v(self.opacity.take(), 1.0),
            parent: self.parent.take(),
            erase: std::mem::take(&mut self.erase),
            extra: Map::new(),
        };
        // この種類で使わない項目は、消さずに持っておく（知らない項目と同じ）
        if let Ok(Value::Object(mut rest)) = serde_json::to_value(&self) {
            rest.shift_remove("type");
            match &mut it.shape {
                Shape::Other { fields, .. } => *fields = rest,
                _ => it.extra = rest,
            }
        }
        Ok(it)
    }
}

impl Serialize for Item {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        RawItem::of(self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        RawItem::deserialize(d)?.into_item().map_err(de::Error::custom)
    }
}

/// 絵の中身。写しは同じものを指す
#[derive(Clone, Default)]
pub struct Items(Arc<ItemList>);

#[derive(Clone, Default)]
struct ItemList {
    list: Vec<Item>,
    /// 中身から求めた印（`Items::key`）
    key: OnceLock<u128>,
}

impl Items {
    pub fn new(list: Vec<Item>) -> Items {
        Items(Arc::new(ItemList { list, key: OnceLock::new() }))
    }

    /// 変えるための中身（ほかの写しがあれば、ここで分かれる）
    pub fn edit(&mut self) -> &mut Vec<Item> {
        let l = Arc::make_mut(&mut self.0);
        l.key = OnceLock::new();
        &mut l.list
    }

    /// 中身の印（中身が同じなら、いつでも同じ値）。描いた絵を使い回すのに使う
    pub fn key(&self) -> u128 {
        *self.0.key.get_or_init(|| {
            let mut k = Key::default();
            k.bytes(&serde_json::to_vec(&self.0.list).unwrap_or_default());
            k.done()
        })
    }

    /// 同じものを指しているか
    pub fn same(&self, o: &Items) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }

    /// 指しているものの場所（`history` で、どの段と同じものかを見分ける）
    pub(crate) fn place(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// メモリの大きさの目安（バイト）
    pub(crate) fn bytes(&self) -> usize {
        let of = |i: &Item| {
            std::mem::size_of::<Item>()
                + match &i.shape {
                    Shape::Stroke { points, .. } => points.len() * 12,
                    Shape::Path { d, .. } => d.0.len() * std::mem::size_of::<Seg>(),
                    Shape::Text(_) => 1024,
                    _ => 64,
                }
        };
        self.0.list.iter().map(of).sum::<usize>() + 64
    }
}

impl Deref for Items {
    type Target = [Item];
    fn deref(&self) -> &[Item] {
        &self.0.list
    }
}

impl PartialEq for Items {
    fn eq(&self, o: &Items) -> bool {
        self.same(o) || self.0.list == o.0.list
    }
}

impl std::fmt::Debug for Items {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.list.fmt(f)
    }
}

impl From<Vec<Item>> for Items {
    fn from(v: Vec<Item>) -> Items {
        Items::new(v)
    }
}

impl Serialize for Items {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.list.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Items {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Vec::deserialize(d).map(Items::new)
    }
}

/// 128 ビットの印を作る（絵を使い回すかどうかの見分け。実行ごとに変わらない）
pub(crate) struct Key(std::hash::DefaultHasher, std::hash::DefaultHasher);

impl Default for Key {
    fn default() -> Self {
        let mut k = Key(Default::default(), Default::default());
        k.1.write_u8(0x5a);
        k
    }
}

impl Key {
    pub(crate) fn bytes(&mut self, b: &[u8]) {
        self.0.write(b);
        self.1.write(b);
    }

    pub(crate) fn num(&mut self, v: u64) {
        self.0.write_u64(v);
        self.1.write_u64(v);
    }

    pub(crate) fn f(&mut self, v: f64) {
        self.num(v.to_bits());
    }

    pub(crate) fn done(&self) -> u128 {
        (self.0.finish() as u128) << 64 | self.1.finish() as u128
    }
}

/// 置いたクリップの、終わりまで来たあと
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipPlay {
    /// 始めに戻って、くり返す
    #[default]
    Loop,
    /// 最後の絵で止まる
    Once,
}

impl ClipPlay {
    pub fn is_loop(&self) -> bool {
        *self == ClipPlay::Loop
    }
}

impl AnimLayer {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> AnimLayer {
        AnimLayer { id: id.into(), name: name.into(), cels: Vec::new(), opacity: 1.0, blend: BlendMode::Normal, mask: None, mask_invert: false, hidden: false, locked: false, extra: Map::new() }
    }

    /// フレーム `f` に見えている絵の番号（最初の絵より前なら None）
    pub fn cel_at(&self, f: f64) -> Option<usize> {
        self.cels.partition_point(|c| c.at as f64 <= f + 1e-6).checked_sub(1)
    }
}

impl Cel {
    pub fn new(at: u32, items: impl Into<Items>) -> Cel {
        Cel { at, items: items.into(), ..Default::default() }
    }
}

impl Symbol {
    pub fn new(id: impl Into<String>, name: impl Into<String>, length: u32, layers: Vec<AnimLayer>) -> Symbol {
        Symbol { id: id.into(), name: name.into(), length, layers, extra: Map::new() }
    }

    pub fn layer(&self, id: &str) -> Option<&AnimLayer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// ほかのレイヤーを切り抜くのに使うレイヤーか（自分では表示されない）
    pub fn is_mask(&self, id: &str) -> bool {
        self.layers.iter().any(|l| l.mask.as_deref() == Some(id))
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.layers.iter().flat_map(|l| &l.cels).flat_map(|c| c.items.iter())
    }

    /// 中に置いているシンボル（重なりあり）
    pub fn uses(&self) -> impl Iterator<Item = &str> {
        self.items().filter_map(|i| match &i.shape {
            Shape::Symbol { symbol, .. } => Some(symbol.as_str()),
            _ => None,
        })
    }
}

impl Animation {
    pub const DEFAULT_SIZE: (u32, u32) = (1920, 1080);
    pub const DEFAULT_LENGTH: u32 = 48;

    pub fn default_rate() -> Rational {
        Rational::integer(24)
    }

    pub fn symbol(&self, id: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|s| s.id == id)
    }

    /// ステージの長さ（フレーム。1 以上）
    pub fn length(&self) -> u32 {
        self.symbol(&self.root).map_or(1, |s| s.length.max(1))
    }

    /// ステージの長さ（秒）
    pub fn duration(&self) -> Rational {
        Rational::from_frames(self.length() as i64, self.frame_rate)
    }

    /// 自作の文字の出し方・消し方の、文字の大きさ（ステージの座標）: 短い辺の半分。置く文字の大きさに合わせて、ステージごと伸び縮みする
    pub fn text_size(&self) -> f64 {
        self.width.min(self.height).max(1) as f64 / 2.0
    }

    /// 使っている画像の素材（重なりなし）
    pub fn media_ids(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for i in self.symbols.iter().flat_map(Symbol::items) {
            if let Shape::Image { media_id, .. } = &i.shape {
                if !out.contains(&media_id.as_str()) {
                    out.push(media_id);
                }
            }
        }
        out
    }

    /// シンボル `id` を使っている所（シンボルの名前）
    pub fn users_of(&self, id: &str) -> Vec<&Symbol> {
        self.symbols.iter().filter(|s| s.uses().any(|u| u == id)).collect()
    }

    /// 値が正しいか。違っていれば、直す所の分かる文を返す（編集コマンドのあとに確かめる）
    pub fn check(&self) -> Result<(), String> {
        if !(1..=MAX_SIZE).contains(&self.width) || !(1..=MAX_SIZE).contains(&self.height) {
            return Err(tf!("アニメーションの大きさは 1〜{MAX_SIZE} です: {}x{}", self.width, self.height));
        }
        if self.frame_rate <= Rational::ZERO || self.frame_rate > Rational::integer(1000) {
            return Err(tf!("アニメーションのフレームレートは 0 より大きく 1000 以下です: {}", self.frame_rate));
        }
        if self.symbol(&self.root).is_none() {
            return Err(tf!("root のシンボル {} がありません", self.root));
        }
        if let Some((_, s)) = self.symbols.iter().enumerate().find(|(i, s)| s.id.is_empty() || self.symbols[..*i].iter().any(|o| o.id == s.id)) {
            return Err(tf!("シンボルの id \"{}\" が空か、重なっています", s.id));
        }
        for s in &self.symbols {
            s.check().map_err(|e| tf!("シンボル {}: {e}", s.id))?;
            if let Some(u) = s.uses().find(|u| self.symbol(u).is_none()) {
                return Err(tf!("シンボル {}: 置いているシンボル {u} がありません", s.id));
            }
        }
        // 自分の中に自分が入っていないか（深さも）。シンボルごとに、下の深さを 1 回だけ求める
        let mut depth = std::collections::HashMap::new();
        for s in &self.symbols {
            self.depth_of(&s.id, &mut depth, &mut Vec::new())?;
        }
        Ok(())
    }

    fn depth_of<'a>(&'a self, id: &'a str, done: &mut std::collections::HashMap<&'a str, u32>, path: &mut Vec<&'a str>) -> Result<u32, String> {
        if let Some(d) = done.get(id) {
            return Ok(*d);
        }
        if path.contains(&id) {
            return Err(tf!("シンボル {id} の中に、自分自身が入っています"));
        }
        path.push(id);
        let mut own: Vec<&str> = self.symbol(id).map(|s| s.uses().collect()).unwrap_or_default();
        own.sort_unstable();
        own.dedup();
        let mut d = 0;
        for u in own {
            d = d.max(self.depth_of(u, done, path)? + 1);
        }
        path.pop();
        if d > MAX_DEPTH {
            return Err(tf!("シンボルの入れ子が深すぎます ({MAX_DEPTH} 段まで): {id}"));
        }
        done.insert(id, d);
        Ok(d)
    }

    /// 間違いではないが、思ったとおりに動かないかもしれない所（AI に知らせる）
    pub fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.symbols {
            for l in &s.layers {
                let mut say = |at: u32, m: String| out.push(format!("{}/{}/{at}: {m}", s.id, l.id));
                for (i, c) in l.cels.iter().enumerate() {
                    if c.at >= s.length {
                        // 終わりの絵は、くり返しをつなぐ補間の行き先に使う
                        if i == 0 || l.cels[i - 1].tween.is_none() || l.cels[i - 1].at >= s.length {
                            say(c.at, tf!("シンボルの長さ ({} フレーム) より後ろなので、表示されません", s.length));
                        }
                    }
                    if c.tween.is_some() {
                        match l.cels.get(i + 1) {
                            None => say(c.at, tr!("次の絵がないので、補間 (tween) は動きません").into()),
                            Some(n) if !c.items.iter().any(|a| a.id.is_some() && n.items.iter().any(|b| b.id == a.id)) => say(c.at, tr!("次の絵に同じ id のものがないので、補間 (tween) は動きません").into()),
                            _ => {}
                        }
                    }
                    for it in c.items.iter() {
                        if let Some(p) = it.parent.as_deref().filter(|p| !s.layers.iter().filter_map(|l| l.cel_at(c.at as f64).map(|k| &l.cels[k])).any(|k| k.items.iter().any(|o| o.id.as_deref() == Some(p)))) {
                            say(c.at, tf!("parent の {p} が、このフレームにありません"));
                        }
                        match it.shape {
                            Shape::Input { which } if self.kind.takes(which) => {}
                            Shape::Input { which: InputKind::Text } => say(c.at, tr!("文字 (input の text) は、kind が text_in か text_out のアニメーションでだけ映ります").into()),
                            Shape::Input { .. } => say(c.at, tr!("前の映像・次の映像 (input) は、kind が transition のアニメーションでだけ映ります").into()),
                            _ => {}
                        }
                        if let Shape::Other { kind, .. } = &it.shape {
                            say(c.at, tf!("種類 {kind} は、この版では描けません"));
                        }
                        let names: Vec<&str> = it.extra.keys().map(String::as_str).collect();
                        if !names.is_empty() {
                            say(c.at, tf!("使われない項目があります: {}", names.join(", ")));
                        }
                    }
                }
            }
        }
        out
    }
}

impl Symbol {
    fn check(&self) -> Result<(), String> {
        if !(1..=MAX_LENGTH).contains(&self.length) {
            return Err(tf!("長さは 1〜{MAX_LENGTH} フレームです: {}", self.length));
        }
        for (i, l) in self.layers.iter().enumerate() {
            if l.id.is_empty() || self.layers[..i].iter().any(|o| o.id == l.id) {
                return Err(tf!("レイヤーの id \"{}\" が空か、重なっています", l.id));
            }
            l.check().map_err(|e| tf!("レイヤー {}: {e}", l.id))?;
            if let Some(m) = &l.mask {
                if *m == l.id || self.layer(m).is_none() {
                    return Err(tf!("レイヤー {}: マスクのレイヤー {m} がありません", l.id));
                }
            }
        }
        Ok(())
    }
}

impl AnimLayer {
    fn check(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.opacity) {
            return Err(tf!("不透明度は 0〜1 です: {}", self.opacity));
        }
        if let Some(w) = self.cels.windows(2).find(|w| w[0].at >= w[1].at) {
            return Err(tf!("絵が at の順に並んでいないか、重なっています: {} → {}", w[0].at, w[1].at));
        }
        for c in &self.cels {
            c.check().map_err(|e| tf!("at {} の絵: {e}", c.at))?;
        }
        Ok(())
    }
}

impl Cel {
    fn check(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for i in self.items.iter() {
            if let Some(id) = &i.id {
                if id.is_empty() || !ids.insert(id.as_str()) {
                    return Err(tf!("id \"{id}\" が空か、重なっています"));
                }
            }
            if !(0.0..=1.0).contains(&i.opacity) {
                return Err(tf!("不透明度は 0〜1 です: {}", i.opacity));
            }
            let bad = |v: f64| !(0.0..=geom::LIMIT).contains(&v);
            let size = match &i.shape {
                Shape::Stroke { size, .. } => Some(*size),
                Shape::Path { line: Some(l), .. } => Some(l.width),
                Shape::Image { width, height, .. } => width.iter().chain(height).copied().find(|v| bad(*v)),
                _ => None,
            };
            if let Some(v) = size.filter(|v| bad(*v)) {
                return Err(tf!("太さ・大きさは 0〜{} です: {v}", geom::LIMIT));
            }
            if let Shape::Path { fill: Some(Paint::Gradient(g)), .. } = &i.shape {
                if g.stops.is_empty() {
                    return Err(tr!("グラデーションの stops が空です").into());
                }
            }
        }
        Ok(())
    }
}

/// 詰めて書いた点（`Points::packed`）を、読める数の並びに直す（AI に見せるとき・ほかの人に渡すファイル）
pub fn readable(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if o.get("type").and_then(Value::as_str) == Some("stroke") {
                if let Some(p) = o.get("points").and_then(Value::as_str).and_then(Points::unpack) {
                    o.insert("points".into(), Value::Array(p.flat()));
                }
            }
            o.values_mut().for_each(readable);
        }
        Value::Array(a) => a.iter_mut().for_each(readable),
        _ => {}
    }
}

#[cfg(test)]
mod tests;

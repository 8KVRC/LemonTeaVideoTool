//! 編集拡張（キーフレーム）の画面: クリップ（カット）ごとに展開した行（値ごとの ◆）、値のグラフ、インスペクターの ◆ ボタン、
//! プレビューの枠のドラッグ。
//!
//! 展開はクリップごと（1 つのトラックで開けるのは 1 クリップまで）。行はトラックの下に伸び、そのクリップの範囲にだけ描く。
//!
//! キーフレームはクリップに持つ（`Clip::keyframes`。時刻はクリップの素材の中の時刻）。編集はすべて
//! `Command::SetClipKeyframes`（列ごと置き換える）・`Command::PatchClipKeyframes`（一部だけ変える）と
//! `Command::SetClipValues`（キーフレームのある値はその時刻に置く）で行う。外部プラグインの値は
//! `Command::SetPluginKeyframes`・`Command::PatchPluginKeyframes`。
//! タイムライン設定の「編集拡張」がオンのときだけ付けられる。
//!
//! 行は出どころ（`Source`: 変形・文字・クロマキー・色補正・映像のエフェクト・外部プラグイン・音量・トランジション）ごとに
//! 見出しの行でまとめ、見出しでたためる。出どころは色の印とアイコンで見分ける。同じ種類のエフェクト・プラグインを 2 つ以上
//! 付けたときは、インスペクターの並びの順に「ブラー (1)」「ブラー (2)」と番号を付ける（`fx_title`・`plugin_title`）。
//! 外部プラグインの値のキーフレームも、行と値のグラフで打つ・動かす・消す・補間を変えることができる

use crate::state::Doc;
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};
use lemonteavideo_core::command::Command;
use lemonteavideo_core::keyframe::{Param, PartValue, eval, progress, unpack_rgba};
use lemonteavideo_core::{Clip, Interp, Keyframe, Rational, Sequence, TrackKind, Transform};
use lemonteavideo_ui::icons::{self, Icon};
use lemonteavideo_ui::theme::Pal;
use std::collections::{HashMap, HashSet};

/// タイムライン設定の「編集拡張」の説明
pub const EXTENDED_HINT: &str = nt!("オンにすると、クリップの右上の ◆ / ◇ (または右クリックの「キーフレームの行を開く」) でそのクリップを展開し、位置・拡大・回転・不透明度・音量・文字 (大きさ・色・縁取り・行間・影)・\
クロマキー・色補正 (色拡張がオンのとき) の値にキーフレームを打てます。キーフレームの間の変わり方は、補間なし (段差)・リニア・イーズ・ベジェから選べ (値のグラフの見出しで、選んだ区間かすべての区間に)、展開した行の中・値のグラフ・速度のグラフで曲線を編集できます。\
キーフレームを使っているクリップがあるあいだはオフにできません");
/// 展開した行の高さ
pub const LANE_H: f32 = 22.0;
/// 外部プラグインの値の行をすべて出す数の上限（多いときはキーフレームのある値だけ）
const MAX_PLUGIN_ROWS: usize = 24;
/// 出どころの見出しの行の高さ
pub const HEAD_H: f32 = 20.0;
/// 出どころの色の印の幅（見出しの左端）
const STRIPE_W: f32 = 4.0;

/// 行の出どころ（見出しでまとめる）
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// 変形（位置・拡大・回転・不透明度・表示比率）
    Transform,
    /// 文字の書式（文字のクリップ）
    Text,
    /// 手ブレ補正（強さ）
    Stab,
    /// クロマキー
    Key,
    /// VR の切り出し（向き・傾き・画角）
    Vr,
    /// 色補正（ノード 1。色拡張）
    Color,
    /// 映像のエフェクト（`VideoEffect::id`）
    Fx(u32),
    /// 外部プラグイン（音声か, 列の番号）
    Plugin(bool, usize),
    /// 音量
    Volume,
    /// パン（左右・前後）
    Pan,
    /// トランジション（キーフレームはない。範囲を見せるだけ）
    Transition,
}

impl Source {
    /// 値の出どころ
    pub fn of(p: Param) -> Source {
        match p {
            Param::Fx(id, _) => Source::Fx(id as u32),
            Param::Volume => Source::Volume,
            Param::PanX | Param::PanY => Source::Pan,
            Param::StabStrength => Source::Stab,
            _ if p.is_text() => Source::Text,
            _ if Param::KEY.contains(&p) => Source::Key,
            _ if p.is_vr() => Source::Vr,
            _ if p.is_color() => Source::Color,
            _ => Source::Transform,
        }
    }

    /// 色の印
    pub fn color(self) -> Color32 {
        match self {
            Source::Transform => Color32::from_rgb(86, 156, 230),
            Source::Text => Color32::from_rgb(226, 196, 84),
            Source::Stab => Color32::from_rgb(120, 170, 200),
            Source::Key => Color32::from_rgb(84, 196, 120),
            Source::Vr => Color32::from_rgb(120, 140, 235),
            Source::Color => Color32::from_rgb(230, 134, 66),
            Source::Fx(_) => Color32::from_rgb(168, 120, 232),
            Source::Plugin(..) => Color32::from_rgb(222, 98, 168),
            Source::Volume => Color32::from_rgb(72, 196, 200),
            Source::Pan => Color32::from_rgb(110, 210, 160),
            Source::Transition => Color32::from_rgb(150, 150, 150),
        }
    }

    /// 種類のアイコン
    pub fn icon(self) -> Icon {
        match self {
            Source::Transform => Icon::Select,
            Source::Text => Icon::Text,
            Source::Stab => Icon::ZoomFit,
            Source::Key => Icon::Image,
            Source::Vr => Icon::ZoomFit,
            Source::Color => Icon::Dot,
            Source::Fx(_) => Icon::Star,
            Source::Plugin(..) => Icon::Link,
            Source::Volume => Icon::Audio,
            Source::Pan => Icon::Audio,
            Source::Transition => Icon::Timeline,
        }
    }

    /// 並びの順（変形・文字・手ブレ補正・クロマキー・色補正・音量・エフェクト (インスペクターの順)・プラグイン・トランジション）
    fn rank(self, c: &Clip) -> usize {
        match self {
            Source::Transform => 0,
            Source::Text => 1,
            Source::Vr => 2,
            Source::Stab => 3,
            Source::Key => 4,
            Source::Color => 5,
            Source::Fx(id) => 10 + c.effects.iter().position(|e| e.id == id).unwrap_or(999),
            Source::Plugin(_, i) => 2000 + i,
            Source::Volume => 6,
            Source::Pan => 7,
            Source::Transition => 6000,
        }
    }

    /// 見出しの名前（エフェクト・プラグインは種類と名前。同じものが 2 つ以上なら番号）
    pub fn label(self, c: &Clip) -> String {
        match self {
            Source::Transform => tr!("変形").into(),
            Source::Text => tr!("文字").into(),
            Source::Stab => tr!("手ブレ補正").into(),
            Source::Key => tr!("クロマキー").into(),
            Source::Vr => tr!("VR の切り出し").into(),
            Source::Color => {
                if c.color.as_ref().is_some_and(|cc| !cc.nodes.is_empty()) {
                    tr!("色補正 (ノード 1)").into()
                } else {
                    tr!("色補正").into()
                }
            }
            Source::Fx(id) => match c.effects.iter().position(|e| e.id == id) {
                Some(i) => tf!("エフェクト: {}", fx_title(&c.effects, i)),
                None => tr!("エフェクト (外したもの)").into(),
            },
            Source::Plugin(audio, i) => {
                let list = if audio { &c.audio_plugins } else { &c.video_plugins };
                match list.get(i) {
                    Some(e) => tf!("プラグイン ({}): {}", plugin_format(&e.id), plugin_title(list, i)),
                    None => tr!("プラグイン").into(),
                }
            }
            Source::Volume => tr!("音量").into(),
            Source::Pan => tr!("パン").into(),
            Source::Transition => tr!("トランジション").into(),
        }
    }

    /// 行の見出しに書く短い名前と番号（種類はアイコンと色で分かるので「エフェクト:」などは付けない。番号は名前が切れても見えるよう右に別に書く）
    fn short(self, c: &Clip) -> (String, Option<usize>) {
        match self {
            Source::Fx(id) => match c.effects.iter().position(|e| e.id == id) {
                Some(i) => (c.effects[i].kind.label().to_string(), nth_same(&c.effects, i, |a, b| a.kind == b.kind)),
                None => (tr!("外したエフェクト").into(), None),
            },
            Source::Plugin(audio, i) => {
                let list = if audio { &c.audio_plugins } else { &c.video_plugins };
                match list.get(i) {
                    Some(e) => (plugin_name(e), nth_same(list, i, |a, b| a.id == b.id)),
                    None => (tr!("プラグイン").into(), None),
                }
            }
            _ => (self.label(c), None),
        }
    }

    /// 見出しの説明（どこで変えるか）
    fn hint(self, c: &Clip) -> String {
        match self {
            Source::Transform => tr!("インスペクターの「位置・サイズ」の値").into(),
            Source::Text => tr!("インスペクターの「文字」の書式の値").into(),
            Source::Stab => tr!("インスペクターの「手ブレ補正」の強さ (揺れを打ち消す割合。解析の結果と拡大率はそのまま)").into(),
            Source::Key => tr!("インスペクターの「クロマキー」の値 (キーの色は割合で混ぜて変わります)").into(),
            Source::Vr => tr!("インスペクターの「VR の切り出し」の向き・傾き・画角").into(),
            Source::Color => tr!("インスペクターの「色補正」の値 (ノード 1)").into(),
            Source::Fx(id) => match c.effects.iter().position(|e| e.id == id) {
                Some(i) => tf!("インスペクターの「合成モード・エフェクト」の上から {} 番目のエフェクトの値", i + 1),
                None => tr!("外したエフェクトに残ったキーフレーム").into(),
            },
            Source::Plugin(audio, i) => match bus_owner(&c.id) {
                Some(Some(_)) => tf!("インスペクターのトラックの「プラグインのエフェクト (音声)」の上から {} 番目。時刻はタイムラインの時刻です", i + 1),
                Some(None) => tf!("インスペクターの「タイムライン全体のプラグイン (音声)」の上から {} 番目。時刻はタイムラインの時刻です", i + 1),
                None => tf!("インスペクターの「プラグインのエフェクト ({})」の上から {} 番目。キーフレームはプラグインの欄の ◆ でも打てます", if audio { tr!("音声") } else { tr!("映像") }, i + 1),
            },
            Source::Volume => tr!("音量の値").into(),
            Source::Pan => tr!("インスペクターの「パン」の位置 (左右・前後)").into(),
            Source::Transition => tr!("クリップの頭と末尾のトランジションの範囲 (値はなく、キーフレームは打てません。長さはタイムラインのトランジションの箱で変えます)").into(),
        }
    }
}

/// 展開した行の 1 つ
#[derive(Clone, PartialEq, Debug)]
pub enum Lane {
    /// 出どころの見出し（たためる）
    Head(Source),
    /// 値（キーフレームを打てる。クリップの値か外部プラグインの値）
    Value(Target),
    /// 説明の行（出どころ, 書く文, 説明）。キーフレームを打てない値など
    Note(Source, String, String),
}

/// キーフレームを打つ対象: クリップの値か、外部プラグインの値（音声の列か, 列の番号, 値の鍵）
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Target {
    Param(Param),
    Plugin(bool, usize, String),
}

impl From<Param> for Target {
    fn from(p: Param) -> Self {
        Target::Param(p)
    }
}

/// 外部プラグインの値の情報（プラグインの一覧から）
#[derive(Clone, Debug)]
struct PInfo {
    name: String,
    min: f64,
    max: f64,
    default: f64,
    /// 既定の値が素材の大きさに対する割合か（`ParamInfo::frac`）
    frac: u8,
    unit: String,
    int: bool,
    /// キーフレームを打てない理由（打てる値は None）
    locked: Option<&'static str>,
}

/// 外部プラグインの値の情報が数の値でないとき（文字・ファイル）は行に出さない
fn pinfo_list(id: &str) -> Option<Vec<(String, PInfo)>> {
    use lemonteavideo_plugin::ParamKind;
    thread_local! {
        static CACHE: std::cell::RefCell<(u64, HashMap<String, Option<Vec<(String, PInfo)>>>)> = Default::default();
    }
    let generation = lemonteavideo_plugin::registry::generation();
    CACHE.with(|cell| {
        let mut c = cell.borrow_mut();
        if c.0 != generation {
            *c = (generation, HashMap::new());
        }
        c.1.entry(id.to_string())
            .or_insert_with(|| {
                lemonteavideo_plugin::registry::find(id).map(|p| {
                    p.params
                        .iter()
                        .filter(|x| !x.kind.is_text() && !x.hidden)
                        .map(|x| {
                            let locked = if !matches!(x.kind, ParamKind::Float | ParamKind::Int) {
                                Some(tr!("段階のある値 (オン / オフ・選択) です"))
                            } else if !x.animates {
                                Some(tr!("プラグインがこの値の自動化に対応していません"))
                            } else {
                                None
                            };
                            let (min, max) = if x.max > x.min { (x.min, x.max) } else { (x.min, x.min + 1.0) };
                            (x.key.clone(), PInfo { name: if x.name.is_empty() { x.key.clone() } else { x.name.clone() }, min, max, default: x.default, frac: x.frac, unit: x.unit.clone(), int: x.kind == ParamKind::Int, locked })
                        })
                        .collect()
                })
            })
            .clone()
    })
}

fn pinfo(id: &str, key: &str) -> Option<PInfo> {
    pinfo_list(id)?.into_iter().find(|(k, _)| k == key).map(|(_, i)| i)
}

impl Target {
    /// 外部プラグインの列の 1 つ
    fn plugin<'a>(&self, c: &'a Clip) -> Option<&'a lemonteavideo_core::PluginEffect> {
        match self {
            Target::Plugin(audio, i, _) => (if *audio { &c.audio_plugins } else { &c.video_plugins }).get(*i),
            Target::Param(_) => None,
        }
    }

    fn info(&self, c: &Clip) -> Option<PInfo> {
        match self {
            Target::Plugin(_, _, key) => {
                let mut i = pinfo(&self.plugin(c)?.id, key)?;
                if i.frac != 0 {
                    let s = crate::plugin_ui::source_size(&c.id).unwrap_or((1.0, 1.0));
                    i.default *= if i.frac == 1 { s.0 } else { s.1 };
                }
                Some(i)
            }
            Target::Param(_) => None,
        }
    }

    /// キーフレームの列（借りる）
    fn keys_ref<'a>(&self, c: &'a Clip) -> Option<&'a Vec<Keyframe>> {
        match self {
            Target::Param(p) => c.keyframes.get(p),
            Target::Plugin(_, _, key) => self.plugin(c)?.keyframes.get(key),
        }
    }

    /// キーフレームの列
    pub fn keys(&self, c: &Clip) -> Vec<Keyframe> {
        self.keys_ref(c).cloned().unwrap_or_default()
    }

    pub fn is_animated(&self, c: &Clip) -> bool {
        self.keys_ref(c).is_some_and(|k| !k.is_empty())
    }

    /// 値の名前
    pub fn label(&self, c: &Clip) -> String {
        match self {
            // 文字の要素: 色は番号とその要素の字、グラデーションの値は番号
            Target::Param(Param::TextPart(id, v)) => match (v, &c.source) {
                (PartValue::Color, lemonteavideo_core::ClipSource::Text { text, style }) => crate::inspector::part_title(text, style, *id),
                (PartValue::EndColor, _) => tf!("要素 {id} の終わりの色"),
                (PartValue::Angle, _) => tf!("要素 {id} のグラデーションの向き"),
                (PartValue::Color, _) => tf!("要素 {id}"),
            },
            Target::Param(p) => p.label().to_string(),
            Target::Plugin(_, _, key) => self.info(c).map(|i| i.name).or_else(|| self.plugin(c).map(|e| plugin_value_name(e, key))).unwrap_or_else(|| key.clone()),
        }
    }

    pub fn source(&self) -> Source {
        match self {
            Target::Param(p) => Source::of(*p),
            Target::Plugin(audio, i, _) => Source::Plugin(*audio, *i),
        }
    }

    pub fn is_rgba(&self) -> bool {
        matches!(self, Target::Param(p) if p.is_rgba())
    }

    /// 区間を割合で混ぜる値か（色の値・形の値。曲線は番号 + 割合で、値を上下に動かせない）
    pub fn is_mixed(&self) -> bool {
        matches!(self, Target::Param(p) if p.is_mixed())
    }

    /// 色の値・形の値のキーフレームの色（色の値はその色、形の値は形の番号ごとの色）
    fn swatch(&self, v: f64) -> Color32 {
        match self {
            Target::Param(p) if p.is_shape() => shape_color(v.max(0.0) as usize),
            _ => color32(v),
        }
    }

    /// 色の値・形の値の帯の、素材の中の時刻 `local` の色（形の値は前後の形の色を割合で混ぜる）
    fn band_color(&self, c: &Clip, local: f64) -> Color32 {
        match self {
            Target::Param(p) if p.is_shape() => match c.keyframes.get(p).and_then(|k| lemonteavideo_core::keyframe::shape_at(k, local)) {
                Some((a, b, s)) => shape_color(a).lerp_to_gamma(shape_color(b), s as f32),
                None => Color32::GRAY,
            },
            _ => color32(self.value_at(c, local)),
        }
    }

    /// 場所の名前に使う文字
    pub fn key_str(&self) -> String {
        match self {
            Target::Param(p) => p.key(),
            Target::Plugin(audio, i, key) => format!("plug{}{i}:{key}", if *audio { "a" } else { "v" }),
        }
    }

    /// 値の見せ方（プラグインの値はインスペクターの欄と同じく、プラグインの単位のまま。整数は整数で）
    pub fn format(&self, c: &Clip, v: f64) -> String {
        match self {
            // LUT のファイル: 番号の代わりにファイルの名前
            Target::Param(Param::LutFile) if v >= 0.0 => match c.color.as_ref().and_then(|cc| cc.lut_keys.get(v as usize)) {
                Some(f) if f.is_empty() => tr!("LUT なし").into(),
                Some(f) => std::path::Path::new(f).file_name().map_or_else(|| f.clone(), |n| n.to_string_lossy().into_owned()),
                None => Param::LutFile.format(v),
            },
            Target::Param(p) => p.format(v),
            Target::Plugin(..) => {
                let i = self.info(c);
                let num = if i.as_ref().is_some_and(|i| i.int) {
                    format!("{v:.0}")
                } else {
                    let s = format!("{v:.3}");
                    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
                    if s == "-0" { "0".into() } else { s }
                };
                match i.filter(|i| !i.unit.is_empty()) {
                    Some(i) => format!("{num} {}", i.unit),
                    None => num,
                }
            }
        }
    }

    pub fn format_speed(&self, c: &Clip, v: f64) -> String {
        match self {
            Target::Param(p) => p.format_speed(v),
            Target::Plugin(..) => tf!("{}/秒", self.format(c, v)),
        }
    }

    /// 範囲に収める（プラグインの値はプラグインの最小〜最大。整数は丸める）
    pub fn limit(&self, c: &Clip, v: f64) -> f64 {
        match self {
            Target::Param(p) => p.limit_for(c, v),
            Target::Plugin(..) => match self.info(c) {
                Some(i) => {
                    let v = v.clamp(i.min, i.max);
                    if i.int { v.round() } else { v }
                }
                None => v,
            },
        }
    }

    /// ドラッグで決めた値を丸める（細かすぎる小数にしない）
    fn round(&self, c: &Clip, v: f64) -> f64 {
        match self {
            Target::Param(p) => round_value(*p, v),
            Target::Plugin(..) => match self.info(c) {
                Some(i) if i.int => v.round(),
                Some(i) => {
                    let q = 10f64.powf(((i.max - i.min).abs().max(1e-9) * 1e-4).log10().floor());
                    (v / q).round() * q
                }
                None => v,
            },
        }
    }

    /// 素材の中の時刻 `local`（秒）の値
    pub fn value_at(&self, c: &Clip, local: f64) -> f64 {
        match self {
            Target::Param(p) => c.value_at(*p, local),
            Target::Plugin(_, _, key) => {
                let Some(e) = self.plugin(c) else { return 0.0 };
                if let Some(v) = e.keyframes.get(key).and_then(|k| eval(k, local)) {
                    return v;
                }
                e.params.get(key).copied().or_else(|| self.info(c).map(|i| i.default)).unwrap_or(0.0)
            }
        }
    }

    /// 固定の値（キーフレームがないとき）
    pub fn static_value(&self, c: &Clip) -> f64 {
        match self {
            Target::Param(p) => p.static_value(c),
            Target::Plugin(_, _, key) => self.plugin(c).and_then(|e| e.params.get(key).copied()).or_else(|| self.info(c).map(|i| i.default)).unwrap_or(0.0),
        }
    }

    /// 速度（値の、タイムラインの 1 秒あたりの変化）
    pub fn speed_at(&self, c: &Clip, local: f64) -> f64 {
        match self {
            Target::Param(p) => c.speed_at(*p, local),
            Target::Plugin(..) => {
                if c.freeze {
                    return 0.0;
                }
                self.keys_ref(c).map(|k| lemonteavideo_core::keyframe::slope(k, local)).unwrap_or(0.0) * c.speed.as_f64()
            }
        }
    }

    /// 直線に沿うベジェのハンドル
    pub fn handles_for(&self, k: &Keyframe, v1: f64) -> [f64; 4] {
        match self {
            Target::Param(p) => k.handles_for_param(*p, v1),
            Target::Plugin(..) => k.handles_for(v1),
        }
    }

    /// 曲線の縦の範囲の最小の余白
    fn min_pad(&self, c: &Clip) -> f64 {
        match self {
            Target::Param(Param::Opacity | Param::Scale) => 0.05,
            Target::Param(Param::Exposure | Param::LineHeight) => 0.1,
            Target::Param(_) => 1.0,
            Target::Plugin(..) => self.info(c).map(|i| ((i.max - i.min).abs() * 0.02).max(if i.int { 1.0 } else { 1e-3 })).unwrap_or(0.01),
        }
    }

    /// キーフレームの列を置き換えるコマンド
    pub fn set_cmd(&self, doc: &Doc, c: &Clip, keys: Vec<Keyframe>) -> Command {
        match self {
            Target::Param(p) => Command::SetClipKeyframes { timeline_id: doc.seq_id.clone(), clip_id: c.id.clone(), param: *p, keyframes: keys },
            Target::Plugin(audio, i, key) => {
                let (clip_id, track_id, whole_timeline) = plugin_owner(c);
                Command::SetPluginKeyframes { timeline_id: doc.seq_id.clone(), clip_id, track_id, whole_timeline, audio: *audio, index: *i, key: key.clone(), keyframes: keys }
            }
        }
    }

    /// 補間だけを変えるコマンド（`at` は素材の中の時刻の区間の頭。None はすべての区間）
    fn patch_cmd(&self, doc: &Doc, c: &Clip, interp: Interp, at: Option<Rational>) -> Command {
        match self {
            Target::Param(p) => Command::PatchClipKeyframes { timeline_id: doc.seq_id.clone(), clip_id: c.id.clone(), param: *p, interp: Some(interp), handles: None, from: at, to: at },
            Target::Plugin(audio, i, key) => {
                let (clip_id, track_id, whole_timeline) = plugin_owner(c);
                Command::PatchPluginKeyframes { timeline_id: doc.seq_id.clone(), clip_id, track_id, whole_timeline, audio: *audio, index: *i, key: key.clone(), interp: Some(interp), handles: None, from: at, to: at }
            }
        }
    }
}

/// 外部プラグインの列の持ち主を編集コマンドの書き方に（クリップの ID, トラックの ID, タイムライン全体か）
fn plugin_owner(c: &Clip) -> (Option<String>, Option<String>, bool) {
    match bus_owner(&c.id) {
        Some(t) => (None, t.map(str::to_string), t.is_none()),
        None => (Some(c.id.clone()), None, false),
    }
}

/// トラック・タイムライン全体のプラグイン（音声）の値のグラフの持ち主の鍵（`KfState::graph` の 1 つ目。クリップの ID と混ざらない形）。
/// None はタイムライン全体。キーフレームの行は出さず、インスペクターの [グラフ] から値のグラフだけを開く (12-12 の決定: 行はクリップごと・トラックの ▶ はなし)
const BUS: &str = "\u{1}bus:";

pub fn bus_key(track_id: Option<&str>) -> String {
    format!("{BUS}{}", track_id.unwrap_or(""))
}

/// 鍵がトラック・タイムライン全体のものなら Some(トラックの ID。None はタイムライン全体)
fn bus_owner(id: &str) -> Option<Option<&str>> {
    id.strip_prefix(BUS).map(|t| (!t.is_empty()).then_some(t))
}

/// トラック・タイムライン全体のプラグインの列を、タイムラインの頭から末尾までの音声のクリップに見立てる
/// （素材の中の時刻 = タイムラインの時刻。値のグラフの描き方・操作をクリップと同じにする）。末尾はタイムラインの長さか、後ろのキーフレームの 1 秒後
fn bus_clip(proj: &lemonteavideo_core::Project, seq: &Sequence, id: &str) -> Option<Clip> {
    let list = match bus_owner(id)? {
        Some(t) => seq.track(t)?.audio_plugins.clone(),
        None => seq.settings.audio_plugins.clone(),
    };
    let last = list.iter().flat_map(|e| e.keyframes.values()).filter_map(|k| k.last()).map(|k| k.time + Rational::integer(1)).max();
    let len = proj.sequence_duration(seq).max(last.unwrap_or(Rational::ZERO)).max(Rational::integer(1));
    let mut c = Clip::new(id.to_string(), lemonteavideo_core::ClipSource::Media { media_id: String::new(), stream_index: None }, Rational::ZERO, Rational::ZERO, len);
    c.audio_plugins = list;
    Some(c)
}

/// グラフの見出しに書く持ち主の名前（トラック・タイムライン全体）
fn bus_name(seq: &Sequence, id: &str) -> Option<String> {
    Some(match bus_owner(id)? {
        Some(t) => tf!("トラック {}", seq.track(t)?.name),
        None => tr!("タイムライン全体").into(),
    })
}

/// インスペクターから「値のグラフで見る」を頼む（トラック・タイムライン全体のプラグインの値。次のフレームでタイムラインが開く。同じものなら閉じる）
static GRAPH_REQUEST: std::sync::Mutex<Option<(String, Target)>> = std::sync::Mutex::new(None);
/// 今の値のグラフに出しているもの（インスペクターの [グラフ] のボタンの見た目。`graph_valid` が毎フレーム書く）
static GRAPH_NOW: std::sync::Mutex<Option<(String, Target)>> = std::sync::Mutex::new(None);

/// インスペクターのトラック・タイムライン全体のプラグインの値の横の [グラフ]（編集拡張がオンのとき）。
/// 押すとタイムラインの下の値のグラフで、その値のキーフレームを動かす・足す・補間を変える
pub fn graph_button(ui: &mut egui::Ui, track_id: Option<&str>, index: usize, key: &str) {
    let want = (bus_key(track_id), Target::Plugin(true, index, key.to_string()));
    let on = GRAPH_NOW.lock().ok().is_some_and(|g| g.as_ref() == Some(&want));
    let tip = if on { tr!("値のグラフを閉じる") } else { tr!("タイムラインの下の値のグラフで、この値のキーフレームを動かす・足す・補間を変える (時刻はタイムラインの時刻)") };
    let b = ui.add(egui::Button::selectable(on, tr!("グラフ")).small()).on_hover_text(tip);
    if let Ok(mut s) = GRAPH_BUTTONS.lock() {
        s.retain(|(w, _)| *w != want);
        s.push((want.clone(), b.rect));
    }
    if b.clicked() {
        if let Ok(mut r) = GRAPH_REQUEST.lock() {
            *r = Some(want);
        }
    }
}

/// 描いた [グラフ] のボタンの場所（持ち主の鍵と値, 枠。自己テスト用）
pub static GRAPH_BUTTONS: std::sync::Mutex<Vec<((String, Target), Rect)>> = std::sync::Mutex::new(Vec::new());

/// 見出しの行の操作
enum HeadAct {
    /// 1 つをたたむ（true）/ 開く
    Toggle(Source, bool),
    /// すべてをたたむ（true）/ 開く
    All(bool),
}

/// 映像のエフェクトの名前（同じ種類が 2 つ以上なら、並びの順の番号を付ける: 「ブラー (2)」）
pub fn fx_title(list: &[lemonteavideo_core::effects::VideoEffect], i: usize) -> String {
    numbered(list[i].kind.label(), nth_same(list, i, |a, b| a.kind == b.kind))
}

/// 外部プラグインの名前（同じプラグインが 2 つ以上なら、並びの順の番号を付ける）
pub fn plugin_title(list: &[lemonteavideo_core::PluginEffect], i: usize) -> String {
    numbered(&plugin_name(&list[i]), nth_same(list, i, |a, b| a.id == b.id))
}

/// プラグインの名前（一覧にあればその名前、なければ保存した名前）
fn plugin_name(e: &lemonteavideo_core::PluginEffect) -> String {
    lemonteavideo_plugin::registry::name_of(e)
}

/// 同じもの（`same`）が列に 2 つ以上あるとき、`i` が並びの何番目か（1 から）。1 つだけなら None
fn nth_same<T>(list: &[T], i: usize, same: impl Fn(&T, &T) -> bool) -> Option<usize> {
    let n = list.iter().filter(|e| same(e, &list[i])).count();
    (n > 1).then(|| list[..i].iter().filter(|e| same(e, &list[i])).count() + 1)
}

fn numbered(name: &str, n: Option<usize>) -> String {
    match n {
        Some(n) => format!("{name} ({n})"),
        None => name.to_string(),
    }
}

/// プラグインの形式の名前（`ofx:...` → OpenFX）
pub fn plugin_format(id: &str) -> &'static str {
    match id.split_once(':').map(|(f, _)| f).unwrap_or("") {
        "ofx" => "OpenFX",
        "clap" => "CLAP",
        "vst3" => "VST3",
        "ltv" => "LTV",
        _ => "?",
    }
}

/// プラグインの値の名前（見つからなければ鍵のまま）
fn plugin_value_name(e: &lemonteavideo_core::PluginEffect, key: &str) -> String {
    lemonteavideo_plugin::registry::find(&e.id).and_then(|p| p.params.iter().find(|x| x.key == key).map(|x| x.name.clone())).filter(|n| !n.is_empty()).unwrap_or_else(|| key.to_string())
}

/// インスペクターから「キーフレームの行で見る」を頼む（次のフレームでタイムラインが開く）
static SHOW_REQUEST: std::sync::Mutex<Option<(String, Source)>> = std::sync::Mutex::new(None);

/// インスペクターのエフェクト・プラグインの欄から、そのクリップを展開してその出どころの見出しを開き、目立たせる
pub fn request_show(clip_id: &str, s: Source) {
    if let Ok(mut r) = SHOW_REQUEST.lock() {
        *r = Some((clip_id.to_string(), s));
    }
}

/// 「キーフレームの行で見る」のボタン（インスペクターのエフェクト・プラグインの見出しに）
pub fn show_button(ui: &mut egui::Ui, clip_id: &str, s: Source) {
    if ui.small_button(icons::atom_sized(Icon::Keyframe, 10.0, Some(s.color()))).on_hover_text(tr!("タイムラインのキーフレームの行で、この値を見る (クリップを展開して、この見出しを開きます)")).clicked() {
        request_show(clip_id, s);
    }
}
/// 曲線を出した行の高さ
pub const LANE_TALL_H: f32 = 72.0;
/// 値のグラフの高さ
pub const GRAPH_H: f32 = 190.0;
/// ◆ をつかめる距離
const KEY_PX: f32 = 7.0;

/// 行・グラフで掴んでいるもの（`area` は掴んだ場所の名前。`Area::name`）
#[derive(Clone, Debug)]
enum KDrag {
    /// キーフレームを動かす（`idx` は元の列の番号、`keys0` は掴んだときの列、`t0` は掴んだときのタイムラインの時刻、`v0` は値）。
    /// `value` は値も動かすとき
    Key { area: String, clip: String, param: Target, idx: usize, keys0: Vec<Keyframe>, t0: f64, v0: f64, value: bool },
    /// ベジェのハンドル（`second` は区間の終わりの側）
    Handle { area: String, idx: usize, second: bool },
    /// 速度のグラフのハンドル（区間 `idx` の頭 / 終わりの速度と影響の範囲）
    Speed { area: String, idx: usize, second: bool, keys0: Vec<Keyframe> },
}

impl KDrag {
    fn area(&self) -> &str {
        match self {
            KDrag::Key { area, .. } | KDrag::Handle { area, .. } | KDrag::Speed { area, .. } => area,
        }
    }
}

/// 編集拡張の画面の状態（タイムラインが持つ）
#[derive(Default)]
pub struct KfState {
    /// 展開しているクリップ（1 つのトラックに 1 つまで）
    pub expanded: HashSet<String>,
    /// 次のフレームで、このトラックのクリップの行が見えるようにスクロールする（展開したとき）
    pub reveal: Option<String>,
    /// クリップの ◆ / ▼ のボタンの場所（そのフレームに描いたもの。自己テスト用）
    pub badges: Vec<(String, Rect)>,
    /// 値のグラフに出しているもの（クリップ, 値）
    pub graph: Option<(String, Target)>,
    /// 選んでいるキーフレーム（クリップ, 値, 素材の中の時刻）
    pub sel: Option<(String, Target, Rational)>,
    /// `graph`・`sel` が外部プラグインの値のとき、そのエフェクトの番号（並べ替え・外すで順番が変わっても同じエフェクトを追う）
    follow: [Option<(String, Target, lemonteavideo_core::EffectUid)>; 2],
    /// 描いたキーフレーム・ハンドルの場所（場所の名前, 0 = キーフレーム / 1 = 区間の頭のハンドル / 2 = 終わりのハンドル, 番号, 位置）。
    /// そのフレームに描いたもの（自己テスト用）
    pub spots: Vec<(String, u8, usize, Pos2)>,
    /// 行の中に曲線を出している行（クリップ, 値。行が高くなる）
    pub tall: HashSet<(String, Target)>,
    /// 値のグラフを速度のグラフにする
    pub graph_speed: bool,
    /// たたんだ / 開いた出どころの見出し（クリップ, 出どころ → たたむ）。ないものは既定（エフェクト・プラグインはキーフレームがなければたたむ）
    pub fold: HashMap<(String, Source), bool>,
    /// インスペクターから開いた出どころ（クリップ, 出どころ, 開いた時刻。しばらく目立たせる）
    pub flash: Option<(String, Source, f64)>,
    /// 次のフレームで、この見出しの行が区画の上に来るようにスクロールする（インスペクターから開いたとき）
    pub scroll_to: Option<(String, Source)>,
    /// 値のグラフの見出しの補間の選択の場所（"box" = 選ぶ欄、ほかは開いた一覧の `Interp::key`。そのフレームに描いたもの。自己テスト用）
    pub interp_spots: Vec<(String, Pos2)>,
    drag: Option<KDrag>,
    /// ドラッグが終わった（元に戻すを区切る）
    pending_end: bool,
    /// 右クリックしたキーフレーム
    ctx_key: Option<(String, Target, usize)>,
    /// 曲線を描く場所ごとの縦の範囲（ドラッグ中は変えない）
    ranges: HashMap<String, (f64, f64)>,
    /// ドラッグごとに Undo を分ける番号
    serial: u64,
}

/// 展開したクリップの行に出す値（トラックの種類・クリップの種類と、タイムラインの色拡張から。ほかの値にキーフレームがあればそれも）。
/// 並びは決まった順（キーを打っても行が動かないように）
fn params_for(seq: &Sequence, ti: usize, c: &Clip) -> Vec<Param> {
    let mut v: Vec<Param> = match seq.tracks[ti].kind {
        TrackKind::Video => {
            let mut v = Param::TRANSFORM.to_vec();
            // 文字: 拡大は使わない（大きさで変える）。シャドウの値はシャドウを付けているときだけ
            if let lemonteavideo_core::ClipSource::Text { style, .. } = &c.source {
                v.retain(|p| *p != Param::Scale);
                v.extend(Param::text_params(style).filter(|p| style.shadow.is_some() || !Param::SHADOW.contains(p)));
            }
            // VR での向き: 付けているとき（向き・傾き・画角。空間に置く平らな絵は、距離も）
            if let Some(vr) = &c.vr {
                v.extend(Param::VR.into_iter().filter(|p| *p != Param::VrDistance || vr.kind.is_flat()));
            }
            // 手ブレ補正: 付けているとき（強さ）
            if c.stabilize.is_some() {
                v.push(Param::StabStrength);
            }
            // クロマキー: 付けているとき（スピル除去は色拡張がオンのとき）
            if c.chroma_key.is_some() {
                v.extend(Param::KEY.into_iter().filter(|p| *p != Param::KeySpill || seq.settings.color_extended));
            }
            if seq.settings.color_extended {
                v.extend(Param::COLOR_BASIC);
                // 色相環・LUT の強さ・トーンカーブ・LUT のファイルは使っているときだけ（行が増えすぎないように）
                if let Some(cc) = &c.color {
                    if !cc.wheels.is_identity() {
                        v.extend(Param::WHEELS);
                    }
                    if cc.lut.is_some() {
                        v.push(Param::LutStrength);
                        v.push(Param::LutFile);
                    }
                    if !cc.curves.is_identity() {
                        v.push(Param::Curves);
                    }
                }
            }
            if matches!(c.source, lemonteavideo_core::ClipSource::Sequence { .. }) {
                v.push(Param::Volume);
            }
            v
        }
        TrackKind::Audio => {
            let mut v = vec![Param::Volume];
            // パン: 付けているとき（前後は後ろのスピーカーのあるタイムラインだけ）
            if c.pan.is_some() && seq.settings.audio_layout != lemonteavideo_core::AudioLayout::Mono {
                v.push(Param::PanX);
                if seq.settings.audio_layout.is_surround() {
                    v.push(Param::PanY);
                }
            }
            v
        }
    };
    for p in c.keyframes.keys() {
        if !v.contains(p) && !matches!(p, Param::Fx(..)) {
            v.push(*p);
        }
    }
    v.sort();
    // 映像のエフェクト: 付けた順に、キーフレームを打てる値（数・色）をすべて
    if seq.tracks[ti].kind == TrackKind::Video {
        for e in &c.effects {
            for name in e.kind.value_names().filter(|n| e.uses(n)) {
                let keyable = lemonteavideo_core::effects::key_spec(name).is_some_and(|s| matches!(s.kind, lemonteavideo_core::effects::ValueKind::Num | lemonteavideo_core::effects::ValueKind::Color));
                if let (true, Some(k)) = (keyable, lemonteavideo_core::effects::key_index(name)) {
                    v.push(Param::Fx(e.id as u16, k));
                }
            }
        }
    }
    // 外したエフェクトなどに残ったキーフレーム
    for p in c.keyframes.keys() {
        if !v.contains(p) {
            v.push(*p);
        }
    }
    v
}

/// トラックで展開しているクリップ
pub fn open_clip<'a>(expanded: &HashSet<String>, seq: &'a Sequence, ti: usize) -> Option<&'a Clip> {
    seq.tracks[ti].clips.iter().find(|c| expanded.contains(&c.id))
}

/// キーフレームを置く時刻（タイムライン）: 再生位置をフレームに合わせ、クリップの中に収める
pub fn key_time(doc: &Doc, c: &Clip) -> Rational {
    let fps = doc.fps();
    let at = Rational::from_seconds_f64(doc.position() + 0.5 / fps.as_f64(), 1_000_000).snap_to_frame(fps);
    let last = (c.end() - Rational::from_frames(1, fps)).max(c.start);
    at.max(c.start).min(last)
}

fn find<'a>(doc: &'a Doc, clip_id: &str) -> Option<&'a Clip> {
    let s = doc.seq();
    let (ti, ci) = s.find_clip(clip_id)?;
    Some(&s.tracks[ti].clips[ci])
}


/// 位置・拡大・回転・不透明度・表示比率を `old` → `new` に変えるコマンド。キーフレームのある値はその時刻に置く
pub fn transform_cmd(doc: &Doc, clip_id: &str, old: &Transform, new: Transform) -> Command {
    let Some(c) = find(doc, clip_id) else {
        return Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), transform: Some(new) };
    };
    if !Param::TRANSFORM.iter().any(|p| c.is_animated(*p)) {
        return Command::SetClipTransform { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), transform: Some(new) };
    }
    let pairs = [
        (Param::X, old.x, new.x), (Param::Y, old.y, new.y), (Param::Scale, old.scale, new.scale), (Param::Rotation, old.rotation_deg, new.rotation_deg), (Param::Opacity, old.opacity, new.opacity),
        (Param::AspectX, old.aspect_x, new.aspect_x),
        (Param::AspectY, old.aspect_y, new.aspect_y),
    ];
    let values = pairs.iter().filter(|(_, a, b)| a != b).map(|(p, _, b)| (*p, p.limit(*b))).collect();
    Command::SetClipValues { timeline_id: doc.seq_id.clone(), clip_id: clip_id.into(), at: key_time(doc, c), values }
}

/// 位置 X / Y にキーフレームがあるか（文字のクリップをプレビューで動かすとき、文字の位置ではなく変形の位置を動かす）
pub fn moves_by_keys(doc: &Doc, clip_id: &str) -> bool {
    find(doc, clip_id).is_some_and(|c| c.is_animated(Param::X) || c.is_animated(Param::Y))
}

/// 1 つの値を変えるコマンド（キーフレームがあればその時刻に置く。なければ固定の値）
pub fn value_cmd(doc: &Doc, c: &Clip, param: Param, v: f64) -> Command {
    Command::SetClipValues { timeline_id: doc.seq_id.clone(), clip_id: c.id.clone(), at: key_time(doc, c), values: vec![(param, param.limit(v))] }
}

/// 再生位置の素材の中の時刻（秒。値の表示用）
pub fn local_now(doc: &Doc, c: &Clip) -> f64 {
    c.local_time(key_time(doc, c)).as_f64()
}

/// インスペクターの値の横の ◆: 再生位置にキーフレームを足す / 消す（初めてなら、その値のキーフレームを始める）
pub fn key_button(ui: &mut egui::Ui, doc: &Doc, c: &Clip, param: Param) -> Option<Command> {
    key_button_t(ui, doc, c, &Target::Param(param))
}

/// 行の ◆（クリップの値・外部プラグインの値）: 再生位置にキーフレームを足す / 消す
fn key_button_t(ui: &mut egui::Ui, doc: &Doc, c: &Clip, param: &Target) -> Option<Command> {
    let ext = doc.seq().settings.edit_extended;
    let animated = param.is_animated(c);
    if !ext && !animated {
        return None;
    }
    let local = c.local_time(key_time(doc, c));
    let keys = param.keys(c);
    let here = keys.iter().position(|k| k.time == local);
    let pal = Pal::of(ui);
    let (sym, col) = match (here, animated) {
        (Some(_), _) => (Icon::Keyframe, pal.warn()),
        (None, true) => (Icon::KeyframeEmpty, pal.warn()),
        (None, false) => (Icon::KeyframeEmpty, pal.text_weak()),
    };
    let color_off = matches!(param, Target::Param(p) if (p.is_color() || *p == Param::KeySpill)) && !doc.seq().settings.color_extended;
    let hint = match (here, animated) {
        (Some(_), _) => tf!("{}: 再生位置のキーフレームを消す", param.label(c)),
        (None, true) => tf!("{}: 再生位置にキーフレームを足す (今の値で)", param.label(c)),
        (None, false) => tf!("{}: 再生位置にキーフレームを打って、時間で変えられるようにする", param.label(c)),
    };
    let b = ui.add_enabled(ext && !color_off, egui::Button::new(icons::atom_sized(sym, 11.0, Some(col))).frame(false).small()).on_hover_text(hint);
    if !b.clicked() {
        return None;
    }
    let mut keys = keys;
    match here {
        Some(i) => {
            keys.remove(i);
        }
        None => lemonteavideo_core::keyframe::upsert(&mut keys, local, param.value_at(c, local.as_f64())),
    }
    Some(param.set_cmd(doc, c, keys))
}

/// ◆ を描く
pub fn diamond(p: &Painter, c: Pos2, r: f32, fill: Color32, stroke: Stroke) {
    p.add(Shape::convex_polygon(vec![pos2(c.x, c.y - r), pos2(c.x + r, c.y), pos2(c.x, c.y + r), pos2(c.x - r, c.y)], fill, stroke));
}

/// 区間の形ごとの印（行の ◆ の右に小さく。直線は印なし）
fn interp_mark(i: Interp) -> Option<Icon> {
    match i {
        Interp::Linear => None,
        Interp::EaseIn | Interp::EaseOut | Interp::EaseInOut => Some(Icon::InterpEase),
        Interp::Bezier => Some(Icon::InterpBezier),
        Interp::Hold => Some(Icon::InterpHold),
    }
}

/// キーフレームの右クリックのメニュー。選んだものを新しい列で返す（None は何もしない）
fn key_menu(ui: &mut egui::Ui, c: &Clip, param: &Target, idx: usize, seek: &mut Option<f64>) -> Option<Vec<Keyframe>> {
    let keys = param.keys_ref(c)?.clone();
    let k = *keys.get(idx)?;
    let next = keys.get(idx + 1).copied();
    let mut out = None;
    ui.label(egui::RichText::new(format!("{} {}", param.label(c), param.format(c, k.value))).weak());
    if next.is_some() {
        ui.label(egui::RichText::new(tr!("次のキーフレームまでの変わり方")).small().weak());
        for i in Interp::ALL {
            if ui.radio(k.interp == i, i.label()).on_hover_text(i.hint()).clicked() {
                let mut v = keys.clone();
                if i == Interp::Bezier && v[idx].handles.is_none() {
                    v[idx].handles = Some(param.handles_for(&v[idx], next.map(|n| n.value).unwrap_or(k.value)));
                }
                v[idx].interp = i;
                out = Some(v);
                ui.close();
            }
        }
        ui.separator();
    }
    if ui.button(tr!("再生位置をここへ")).clicked() {
        *seek = Some(c.timeline_time(k.time).as_f64());
        ui.close();
    }
    if ui.button(tr!("キーフレームを消す")).clicked() {
        let mut v = keys.clone();
        v.remove(idx);
        out = Some(v);
        ui.close();
    }
    if ui.button(tf!("{} のキーフレームをすべて消す", param.label(c))).on_hover_text(tr!("最初のキーフレームの値が、固定の値として残ります")).clicked() {
        out = Some(Vec::new());
        ui.close();
    }
    out
}

/// キーフレームの列を、`idx` を時刻 `t`（素材の中）に動かしたものにする。動かした後の番号も返す
fn moved(keys0: &[Keyframe], idx: usize, t: Rational, value: Option<f64>) -> (Vec<Keyframe>, usize) {
    let mut k = keys0[idx];
    k.time = t;
    if let Some(v) = value {
        k.value = v;
    }
    let mut v: Vec<Keyframe> = keys0.iter().enumerate().filter(|(i, x)| *i != idx && x.time != t).map(|(_, x)| *x).collect();
    let pos = v.partition_point(|x| x.time < t);
    v.insert(pos, k);
    (v, pos)
}

/// タイムラインと同じ横の配置
#[derive(Clone, Copy)]
pub struct XMap {
    pub area_left: f32,
    pub right: f32,
    pub view_start: f64,
    pub pps: f64,
    pub fps: Rational,
}

impl XMap {
    fn x(&self, t: f64) -> f32 {
        self.area_left + ((t - self.view_start) * self.pps) as f32
    }
    fn t(&self, x: f32) -> f64 {
        self.view_start + (x - self.area_left) as f64 / self.pps
    }
    /// フレームに合わせた時刻
    fn snap(&self, t: f64) -> Rational {
        Rational::from_seconds_f64(t.max(0.0) + 0.5 / self.fps.as_f64(), 1_000_000).snap_to_frame(self.fps)
    }
}

/// クリップのキーフレームのタイムラインの時刻
fn key_tl(c: &Clip, k: &Keyframe) -> f64 {
    c.timeline_time(k.time).as_f64()
}

/// 曲線を描く・編集する場所（展開した行の中、値のグラフ）
struct Area<'a> {
    /// 掴んでいるものを区別する名前（同じ値が行とグラフの両方に出ていても混ざらないように）
    name: String,
    /// 曲線を描く枠
    plot: Rect,
    /// 操作を受ける枠（区画からはみ出さない）
    hit: Rect,
    painter: &'a Painter,
    /// 速度のグラフ（値の 1 秒あたりの変化）
    speed: bool,
    /// 目盛りの値を書く左端の x（グラフの中の左。None は書かない。行の中）
    labels: Option<f32>,
    /// 小さい印（行の中）
    compact: bool,
}

/// 色の値の曲線の高さ: キーフレームの番号 + その区間の割合（キーフレームは 0, 1, 2 … の高さ。区間の形が見える）
fn rgba_pos(keys: &[Keyframe], t: f64) -> f64 {
    let Some(first) = keys.first() else { return 0.0 };
    if t <= first.time.as_f64() || keys.len() == 1 {
        return 0.0;
    }
    let n = keys.len();
    if t >= keys[n - 1].time.as_f64() {
        return (n - 1) as f64;
    }
    let i = keys.partition_point(|k| k.time.as_f64() <= t).saturating_sub(1).min(n - 2);
    let (t0, t1) = (keys[i].time.as_f64(), keys[i + 1].time.as_f64());
    if t1 <= t0 {
        return (i + 1) as f64;
    }
    i as f64 + progress(&keys[i], (t - t0) / (t1 - t0))
}

/// 区間 `i` のベジェの制御点の高さ（値。色の値は番号 + 割合）
fn handle_ys(rgba: bool, keys: &[Keyframe], i: usize) -> Option<(f64, f64)> {
    let (k, n) = (keys.get(i)?, keys.get(i + 1)?);
    Some(if rgba {
        let [_, y1, _, y2] = Keyframe { value: 0.0, ..*k }.control_points(1.0);
        (i as f64 + y1, i as f64 + y2)
    } else {
        let [_, y1, _, y2] = k.control_points(n.value);
        (y1, y2)
    })
}

/// 形の値（トーンカーブ・LUT のファイル）の番号ごとの色（隣の番号が見分けられるように色相をずらす）
fn shape_color(i: usize) -> Color32 {
    let h = (i as f32 * 0.618_034).fract();
    egui::ecolor::Hsva::new(h, 0.45, 0.85, 1.0).into()
}

/// 色（`0xRRGGBBAA`）を画面の色に（アルファは無視して見えるように）
fn color32(v: f64) -> Color32 {
    let [r, g, b, _] = unpack_rgba(v);
    Color32::from_rgb(r, g, b)
}

/// 外部プラグインの値を指す `t` の順番を、前に見た番号のエフェクトの今の順番に合わせる。そのエフェクトがなくなっていれば false
/// （クリップなどの持ち主が見つからないときは、ここでは決めない）
fn follow_plugin<'a>(seen: &mut Option<(String, Target, lemonteavideo_core::EffectUid)>, owner: &str, t: &mut Target, list: impl Fn(&str, bool) -> Option<&'a Vec<lemonteavideo_core::PluginEffect>>) -> bool {
    let Target::Plugin(audio, _, _) = t else {
        *seen = None;
        return true;
    };
    let Some(l) = list(owner, *audio) else { return true };
    let known = seen.as_ref().filter(|(o, s, _)| o == owner && s == t).map(|s| s.2);
    let Target::Plugin(_, i, _) = t else { return true };
    if let Some(u) = known {
        match l.iter().position(|e| e.uid.same(u)) {
            Some(k) => *i = k,
            None => {
                *seen = None;
                return false;
            }
        }
    }
    *seen = l.get(*i).map(|e| (owner.to_string(), t.clone(), e.uid));
    true
}

impl KfState {
    /// 別のプロジェクトに替わる: 前のプロジェクトのクリップの展開・グラフ・選択を捨てる
    pub fn leave_project(&mut self) {
        *self = KfState { graph_speed: self.graph_speed, serial: self.serial, ..Default::default() };
        for r in [&GRAPH_REQUEST, &GRAPH_NOW] {
            if let Ok(mut r) = r.lock() {
                *r = None;
            }
        }
        if let Ok(mut r) = SHOW_REQUEST.lock() {
            *r = None;
        }
    }

    pub fn is_expanded(&self, clip_id: &str) -> bool {
        self.expanded.contains(clip_id)
    }

    /// 展開した行の高さ（曲線を出している行は高い。見出しは低い）
    pub fn lane_height(&self, clip_id: &str, lane: &Lane) -> f32 {
        match lane {
            Lane::Head(_) => HEAD_H,
            Lane::Value(p) if self.tall.contains(&(clip_id.to_string(), p.clone())) => LANE_TALL_H,
            _ => LANE_H,
        }
    }

    /// 展開したクリップの行: 出どころごとに見出しの行と、開いている見出しの値の行。
    /// 並びは決まった順（キーを打っても行が動かないように）
    pub fn lanes_for(&self, seq: &Sequence, ti: usize, c: &Clip) -> Vec<Lane> {
        let audio = seq.tracks[ti].kind == TrackKind::Audio;
        let mut groups: Vec<(Source, Vec<Lane>)> = Vec::new();
        let push = |g: &mut Vec<(Source, Vec<Lane>)>, src: Source, l: Option<Lane>| {
            let i = match g.iter().position(|(x, _)| *x == src) {
                Some(i) => i,
                None => {
                    g.push((src, Vec::new()));
                    g.len() - 1
                }
            };
            g[i].1.extend(l);
        };
        for p in params_for(seq, ti, c) {
            push(&mut groups, Source::of(p), Some(Lane::Value(p.into())));
        }
        // 外部プラグイン（映像は素材のクリップだけ）。キーフレームのある値だけ行にする
        let plugins = if audio { &c.audio_plugins } else { &c.video_plugins };
        if audio || matches!(c.source, lemonteavideo_core::ClipSource::Media { .. }) {
            for (i, e) in plugins.iter().enumerate() {
                let src = Source::Plugin(audio, i);
                push(&mut groups, src, None);
                // キーフレームを打てる値（多すぎるときはキーフレームのあるものだけ）。一覧にないプラグインはキーフレームのある値だけ
                let infos = pinfo_list(&e.id);
                let keyed = |k: &str| e.keyframes.get(k).is_some_and(|x| !x.is_empty());
                let mut shown: Vec<String> = Vec::new();
                let mut locked: Vec<(String, &'static str)> = Vec::new();
                let mut hidden = 0;
                match &infos {
                    Some(list) => {
                        let keyable = list.iter().filter(|(_, x)| x.locked.is_none()).count();
                        for (k, x) in list {
                            match x.locked {
                                Some(why) => locked.push((x.name.clone(), why)),
                                None if keyable <= MAX_PLUGIN_ROWS || keyed(k) => shown.push(k.clone()),
                                None => hidden += 1,
                            }
                        }
                    }
                    None => {}
                }
                // 一覧にない値でも、キーフレームがあれば出す
                for (k, keys) in &e.keyframes {
                    if !keys.is_empty() && !shown.contains(k) {
                        shown.push(k.clone());
                    }
                }
                for k in shown {
                    push(&mut groups, src, Some(Lane::Value(Target::Plugin(audio, i, k))));
                }
                if hidden > 0 {
                    push(&mut groups, src, Some(Lane::Note(src, tf!("ほかの値 {hidden} 個"), tf!("値が多いので、キーフレームのある値だけを出しています。ほかの値 ({hidden} 個) は、インスペクターのプラグインの欄の ◆ で打つとここに出ます"))));
                }
                if !locked.is_empty() {
                    let names: Vec<String> = locked.iter().take(30).map(|(n, why)| tf!("・{n}: {why}")).collect();
                    let more = if locked.len() > 30 { tf!("\n… ほか {} 個", locked.len() - 30) } else { String::new() };
                    push(&mut groups, src, Some(Lane::Note(src, tf!("キーフレームを打てない値 {} 個", locked.len()), tf!("この値はキーフレームを打てません (プラグインが自動化に対応していない・段階のある値):\n{}{more}", names.join("\n")))));
                }
                if infos.is_none() {
                    push(&mut groups, src, Some(Lane::Note(src, tr!("プラグインが一覧にありません").into(), tr!("プラグインが見つからないので、値の名前と範囲が分かりません。キーフレームのある値だけを出しています (「ファイル > プラグイン...」で探すと出ます)").into())));
                }
            }
        }
        let (tin, tout) = if audio { (c.audio_transition_in, c.audio_transition_out) } else { (c.transition_in, c.transition_out) };
        if tin.is_some() || tout.is_some() {
            push(&mut groups, Source::Transition, None);
        }
        groups.sort_by_key(|(src, _)| src.rank(c));
        let mut out = Vec::new();
        for (src, lanes) in groups {
            let folded = self.is_folded(c, src);
            out.push(Lane::Head(src));
            if !folded {
                out.extend(lanes);
            }
        }
        out
    }

    /// 出どころの見出しをたたんでいるか（決めていなければ: エフェクト・プラグインはキーフレームがなければたたむ）
    pub fn is_folded(&self, c: &Clip, src: Source) -> bool {
        if let Some(f) = self.fold.get(&(c.id.clone(), src)) {
            return *f;
        }
        match src {
            Source::Fx(id) => !c.keyframes.iter().any(|(p, k)| matches!(p, Param::Fx(x, _) if *x as u32 == id) && !k.is_empty()),
            Source::Plugin(audio, i) => !(if audio { &c.audio_plugins } else { &c.video_plugins }).get(i).is_some_and(|e| e.keyframes.values().any(|k| !k.is_empty())),
            _ => false,
        }
    }

    /// 見出しをたたむ / 開く
    pub fn set_fold(&mut self, clip_id: &str, src: Source, folded: bool) {
        self.fold.insert((clip_id.to_string(), src), folded);
    }

    /// インスペクターからの「キーフレームの行で見る」を受ける（タイムラインが毎フレーム呼ぶ）: クリップを展開し、見出しを開いて目立たせる
    pub fn take_request(&mut self, seq: &Sequence, now: f64) {
        // トラック・タイムライン全体のプラグインの [グラフ]: 開く (出しているものなら閉じる)
        if let Some(want) = GRAPH_REQUEST.lock().ok().and_then(|mut r| r.take()) {
            if self.graph.as_ref() == Some(&want) {
                self.graph = None;
            } else {
                self.graph = Some(want);
                self.graph_speed = false;
            }
        }
        let Some((clip_id, src)) = SHOW_REQUEST.lock().ok().and_then(|mut r| r.take()) else { return };
        let Some((ti, _)) = seq.find_clip(&clip_id) else { return };
        let t = &seq.tracks[ti];
        open_one(&mut self.expanded, t.clips.iter().map(|c| c.id.as_str()), &clip_id);
        self.reveal = Some(t.id.clone());
        self.set_fold(&clip_id, src, false);
        self.scroll_to = Some((clip_id.clone(), src));
        self.flash = Some((clip_id, src, now));
    }

    /// 行の中に曲線を出す / やめる
    pub fn toggle_tall(&mut self, clip_id: &str, param: impl Into<Target>) {
        let k = (clip_id.to_string(), param.into());
        if !self.tall.remove(&k) {
            self.tall.insert(k);
        }
    }

    /// クリップの行を開く / 閉じる。開くときは同じトラックのほかのクリップを閉じ、見えるようにスクロールする
    pub fn toggle(&mut self, seq: &Sequence, clip_id: &str) {
        if self.expanded.remove(clip_id) {
            return;
        }
        let Some((ti, _)) = seq.find_clip(clip_id) else { return };
        let t = &seq.tracks[ti];
        open_one(&mut self.expanded, t.clips.iter().map(|c| c.id.as_str()), clip_id);
        self.reveal = Some(t.id.clone());
    }

    /// 消えたクリップを外し、1 つのトラックで開いているのを 1 つにする（移動で同じトラックに 2 つ来たときなど）
    pub fn prune(&mut self, seq: &Sequence) {
        if self.expanded.is_empty() {
            return;
        }
        let mut keep = HashSet::new();
        for t in &seq.tracks {
            if let Some(c) = t.clips.iter().find(|c| self.expanded.contains(&c.id)) {
                keep.insert(c.id.clone());
            }
        }
        self.expanded = keep;
        self.tall.retain(|(c, _)| seq.find_clip(c).is_some());
    }

    /// 値のグラフに出しているものが、今のタイムラインにあるか
    pub fn graph_valid(&mut self, doc: &Doc) -> bool {
        let list = |cid: &str, audio: bool| {
            let seq = doc.seq();
            match bus_owner(cid) {
                Some(Some(t)) => seq.track(t).map(|t| &t.audio_plugins),
                Some(None) => Some(&seq.settings.audio_plugins),
                None => seq.find_clip(cid).map(|(ti, ci)| &seq.tracks[ti].clips[ci]).map(|c| if audio { &c.audio_plugins } else { &c.video_plugins }),
            }
        };
        let [fg, fs] = &mut self.follow;
        if let Some((cid, t)) = &mut self.graph
            && !follow_plugin(fg, cid, t, list)
        {
            self.graph = None;
        }
        if let Some((cid, t, _)) = &mut self.sel
            && !follow_plugin(fs, cid, t, list)
        {
            self.sel = None;
        }
        if let Some((cid, t)) = &self.graph {
            // クリップ (トラック) が消えた・外部プラグインを外した
            let ok = if bus_owner(cid).is_some() {
                bus_clip(&doc.editor.project, doc.seq(), cid).is_some_and(|c| t.plugin(&c).is_some())
            } else {
                doc.seq().find_clip(cid).is_some_and(|(ti, ci)| {
                let c = &doc.seq().tracks[ti].clips[ci];
                !matches!(t, Target::Plugin(..)) || t.plugin(c).is_some()
            })
            };
            if !ok {
                self.graph = None;
            }
        }
        if let Ok(mut g) = GRAPH_NOW.lock() {
            g.clone_from(&self.graph);
        }
        self.graph.is_some()
    }

    /// 展開した行（`lanes`: トラック番号, 値, 行の上端, 行の高さ, 区画）を描き、操作を受ける。行はトラックで開いているクリップのもので、
    /// そのクリップの範囲にだけ描く。見出しは `header_left` から `xm.area_left` まで。
    /// 曲線を出した行（見出しの左の印で切り替え）では、行の中でキーフレームを時刻と値で、ベジェのハンドルを動かせる
    pub fn lanes_ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, painter: &Painter, header_left: f32, xm: XMap, lanes: &[(usize, Lane, f32, f32, Rect)], msg: &mut Option<String>) {
        let pal = Pal::of(ui);
        let proj = doc.shared();
        let Some(seq) = proj.sequence(&doc.seq_id) else { return };
        let pos = doc.position();
        let mut cmds: Vec<(Command, Option<String>)> = Vec::new();
        let mut seek: Option<f64> = None;
        let mut close: Option<String> = None;
        let mut tall_toggle: Option<(String, Target)> = None;
        let mut head_act: Option<(String, HeadAct)> = None;
        for (ti, kind, y, lh, sec) in lanes {
            let (ti, y, lh, sec) = (*ti, *y, *lh, *sec);
            let lane = Rect::from_min_max(pos2(header_left, y), pos2(xm.right, y + lh));
            if lane.bottom() <= sec.top() || lane.top() >= sec.bottom() {
                continue;
            }
            let Some(c) = open_clip(&self.expanded, seq, ti) else { continue };
            let p = painter.with_clip_rect(sec);
            let param = match kind {
                Lane::Value(param) => param,
                Lane::Head(src) => {
                    if let Some(a) = self.head_row(ui, &p, header_left, xm, y, sec, seq, ti, c, *src) {
                        head_act = Some((c.id.clone(), a));
                    }
                    continue;
                }
                Lane::Note(src, text, hint) => {
                    note_row(ui, &p, header_left, xm, y, sec, c, *src, text, hint);
                    continue;
                }
            };
            let tall = lh > LANE_H;
            // 見出し: 曲線の切り替え・値の名前・前 / 次のキーフレームへ・再生位置の ◆（曲線の行では上の段）
            let hr = Rect::from_min_max(pos2(header_left, y), pos2(xm.area_left - 1.0, y + lh - 1.0));
            let top = Rect::from_min_max(hr.min, pos2(hr.right(), y + LANE_H - 1.0));
            p.rect_filled(hr, 0.0, pal.gray(34));
            // 出どころの色の印
            p.rect_filled(Rect::from_min_size(hr.min, vec2(STRIPE_W, hr.height() + 1.0)), 0.0, param.source().color());
            let graph_on = self.graph.as_ref().is_some_and(|(g, pp)| *pp == *param && *g == c.id);
            p.with_clip_rect(top).text(top.left_center() + vec2(18.0 + STRIPE_W, 0.0), Align2::LEFT_CENTER, param.label(c), FontId::proportional(11.0), if graph_on { pal.accent() } else { pal.text() });
            let body = Rect::from_min_max(pos2(xm.area_left, y), pos2(xm.right, y + lh - 1.0));
            p.rect_filled(body, 0.0, pal.gray(22));
            let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
            let in_clip = pos >= cs - 1e-9 && pos < ce;
            let keys: Vec<Keyframe> = param.keys(c);
            if tall {
                // 曲線の行: 見出しの下の段に再生位置の値（色は色見本）
                let now = local_now(doc, c);
                let v = param.value_at(c, now);
                let lr = Rect::from_min_max(pos2(hr.left() + 18.0 + STRIPE_W, top.bottom()), pos2(hr.right() - 4.0, top.bottom() + 16.0));
                if param.is_rgba() {
                    let sw = Rect::from_min_size(lr.left_center() - vec2(0.0, 5.0), vec2(14.0, 10.0));
                    p.rect_filled(sw, 2.0, color32(v));
                    p.with_clip_rect(hr).text(sw.right_center() + vec2(4.0, 0.0), Align2::LEFT_CENTER, param.format(c, v), FontId::proportional(10.0), pal.text_weak());
                } else {
                    p.with_clip_rect(hr).text(lr.left_center(), Align2::LEFT_CENTER, param.format(c, v), FontId::proportional(10.0), pal.text_weak());
                }
            }
            if sec.contains_rect(top) {
                let bw = 16.0;
                let next_r = Rect::from_min_size(pos2(top.right() - bw - 2.0, top.top() + 2.0), vec2(bw, LANE_H - 5.0));
                let key_r = next_r.translate(vec2(-bw - 1.0, 0.0));
                let prev_r = key_r.translate(vec2(-bw - 1.0, 0.0));
                // 行の中に曲線を出す / やめる
                let tall_r = Rect::from_min_size(pos2(top.left() + 1.0 + STRIPE_W, top.top() + 2.0), vec2(16.0, LANE_H - 5.0));
                let tip = if tall { tr!("曲線をしまう (行を低くする)") } else { tr!("行の中に曲線を出す (行を高くして、キーフレームとハンドルをその場で動かす)") };
                if ui.put(tall_r, egui::Button::new(icons::atom_sized(Icon::InterpBezier, 11.0, Some(if tall { pal.accent() } else { pal.text_weak() }))).frame(false).small()).on_hover_text(tip).clicked() {
                    tall_toggle = Some((c.id.clone(), param.clone()));
                }
                // このクリップの、この値のキーフレームの時刻（タイムライン。クリップの中のものだけ）
                let mut times: Vec<f64> = keys.iter().map(|k| key_tl(c, k)).filter(|t| *t >= cs - 1e-9 && *t < ce).collect();
                times.sort_by(|a, b| a.total_cmp(b));
                let eps = 0.5 / xm.fps.as_f64();
                if ui.put(prev_r, egui::Button::new(icons::atom_sized(Icon::ArrowLeft, 9.0, None)).small()).on_hover_text(tr!("前のキーフレームへ")).clicked() {
                    if let Some(t) = times.iter().rev().find(|t| **t < pos - eps) {
                        seek = Some(*t);
                    }
                }
                if ui.put(next_r, egui::Button::new(icons::atom_sized(Icon::ArrowRight, 9.0, None)).small()).on_hover_text(tr!("次のキーフレームへ")).clicked() {
                    if let Some(t) = times.iter().find(|t| **t > pos + eps) {
                        seek = Some(*t);
                    }
                }
                if in_clip {
                    let kr = ui.scope_builder(egui::UiBuilder::new().max_rect(key_r), |ui| key_button_t(ui, doc, c, &param)).inner;
                    if let Some(cmd) = kr {
                        cmds.push((cmd, None));
                    }
                } else {
                    icons::paint_at(ui.painter(), key_r.center(), 11.0, Icon::KeyframeEmpty, pal.text_disabled());
                    ui.interact(key_r, egui::Id::unique(("kf-lane-out", &c.id, param)), Sense::hover()).on_hover_text(tr!("再生位置がこのクリップの外です"));
                }
                // 名前をクリック: 値のグラフに出す / 閉じる
                let name_r = Rect::from_min_max(pos2(tall_r.right() + 1.0, hr.top()), pos2(prev_r.left() - 2.0, hr.bottom().min(sec.bottom())));
                let nr = ui.interact(name_r, egui::Id::unique(("kf-lane-name", &c.id, param)), Sense::click()).on_hover_text(tr!("クリックで値のグラフに出す"));
                if nr.clicked() {
                    self.graph = if graph_on { None } else { Some((c.id.clone(), param.clone())) };
                }
                nr.context_menu(|ui| {
                    if ui.button(if tall { tr!("曲線をしまう") } else { tr!("行の中に曲線を出す") }).clicked() {
                        tall_toggle = Some((c.id.clone(), param.clone()));
                        ui.close();
                    }
                    if ui.button(tr!("キーフレームの行を閉じる")).clicked() {
                        close = Some(c.id.clone());
                        ui.close();
                    }
                });
            }
            // 中身: クリップの範囲だけ
            let (x0, x1) = (xm.x(cs), xm.x(ce));
            if x1 < body.left() || x0 > body.right() {
                continue;
            }
            let cr = Rect::from_min_max(pos2(x0.max(body.left()), body.top() + 1.0), pos2(x1.min(body.right()), body.bottom() - 1.0));
            p.rect_filled(cr, 2.0, if graph_on { pal.accent_fill(40) } else { pal.gray(40) });
            if tall {
                // 曲線の行: 値のグラフと同じ操作を行の中で
                let plot = Rect::from_min_max(pos2(body.left(), cr.top() + 6.0), pos2(body.right(), cr.bottom() - 6.0));
                let hit = cr.expand2(vec2(KEY_PX, 0.0)).intersect(body).intersect(sec);
                if hit.width() <= 0.0 || hit.height() <= 0.0 {
                    continue;
                }
                let ap = p.with_clip_rect(cr.expand2(vec2(KEY_PX, 0.0)).intersect(body).intersect(sec));
                let area = Area { name: format!("lane:{}:{}", c.id, param.key_str()), plot, hit, painter: &ap, speed: false, labels: None, compact: true };
                if self.curve_ui(ui, doc, c, &param, xm, &area, &mut cmds, &mut seek, true) {
                    close = Some(c.id.clone());
                }
                continue;
            }
            let hover = ui.input(|i| i.pointer.hover_pos());
            let mut hit: Option<(usize, Pos2)> = None;
            if keys.is_empty() {
                // キーフレームがないときは固定の値を薄く
                if cr.width() > 50.0 {
                    p.with_clip_rect(cr).text(cr.left_center() + vec2(4.0, 0.0), Align2::LEFT_CENTER, param.format(c, param.static_value(c)), FontId::proportional(10.0), pal.text_disabled());
                }
            } else {
                if param.is_mixed() {
                    // 色の値: 色の移り変わりを帯で
                    let band = cr.shrink2(vec2(0.0, 5.0));
                    let mut x = band.left();
                    while x < band.right() {
                        let local = c.local_time(Rational::from_seconds_f64(xm.t(x), 1_000_000)).as_f64();
                        let seg = Rect::from_min_max(pos2(x, band.top()), pos2((x + 3.0).min(band.right()), band.bottom()));
                        p.rect_filled(seg, 0.0, param.band_color(c, local));
                        x += 3.0;
                    }
                } else {
                    // 値の曲線（行の高さに合わせて正規化）
                    let (lo, hi) = keys.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), k| (a.min(k.value), b.max(k.value)));
                    let span = (hi - lo).max(1e-9);
                    let yv = |v: f64| if hi - lo < 1e-9 { cr.center().y } else { cr.bottom() - 3.0 - ((v - lo) / span) as f32 * (cr.height() - 6.0) };
                    let mut pts = Vec::new();
                    let mut x = cr.left();
                    while x <= cr.right() {
                        let local = c.local_time(Rational::from_seconds_f64(xm.t(x), 1_000_000)).as_f64();
                        pts.push(pos2(x, yv(eval(&keys, local).unwrap_or(lo)).clamp(cr.top(), cr.bottom())));
                        x += 3.0;
                    }
                    if pts.len() > 1 {
                        p.add(Shape::line(pts, Stroke::new(1.0, pal.accent_fill(160))));
                    }
                }
                for (i, k) in keys.iter().enumerate() {
                    let t = key_tl(c, k);
                    let kx = xm.x(t);
                    if kx < body.left() - KEY_PX || kx > body.right() + KEY_PX {
                        continue;
                    }
                    let kc = pos2(kx, body.center().y);
                    let selected = self.sel.as_ref().is_some_and(|(sc, sp, st)| *sc == c.id && sp == param && *st == k.time);
                    // クリップの外（分割・トリムで外れた）は薄く
                    let inside = t >= cs - 1e-9 && t <= ce + 1e-9;
                    let fill = match (selected, inside, param.is_mixed()) {
                        (true, _, _) => pal.accent(),
                        (false, true, true) => param.swatch(k.value),
                        (false, true, false) => pal.warn(),
                        (false, false, _) => pal.gray(90),
                    };
                    diamond(&p, kc, 5.0, fill, Stroke::new(1.0, if param.is_mixed() { pal.warn() } else { pal.gray(10) }));
                    if let Some(m) = interp_mark(k.interp).filter(|_| i + 1 < keys.len()) {
                        icons::paint_at(&p, kc + vec2(12.0, 0.0), 9.0, m, pal.text_weak());
                    }
                    if inside && hover.is_some_and(|h| (h - kc).length() <= KEY_PX && body.contains(h)) {
                        hit = Some((i, kc));
                    }
                }
            }
            // 操作: クリップの範囲（◆ をつかめるよう両端は少し広く）
            let area = cr.expand2(vec2(KEY_PX, 0.0)).intersect(body).intersect(sec);
            if area.width() <= 0.0 || area.height() <= 0.0 {
                continue;
            }
            let r = ui.interact(area, egui::Id::unique(("kf-lane", &c.id, param)), Sense::click_and_drag());
            let lane_name = format!("row:{}:{}", c.id, param.key_str());
            if hit.is_some() || matches!(&self.drag, Some(KDrag::Key { area, .. }) if *area == lane_name) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if r.hovered() && !r.dragged() {
                let tip = match hit {
                    Some((i, _)) => tf!("{} {} ({})\nドラッグで動かす / 右クリックで変わり方・消す", param.label(c), param.format(c, keys[i].value), keys[i].interp.label()),
                    None => tf!("{}: ダブルクリックでキーフレームを足す / クリックで値のグラフに出す", param.label(c)),
                };
                r.clone().on_hover_text(tip);
            }
            let origin = ui.input(|i| i.pointer.press_origin());
            if r.drag_started() {
                let grab = origin.and_then(|o| keys.iter().enumerate().find(|(_, k)| (pos2(xm.x(key_tl(c, k)), body.center().y) - o).length() <= KEY_PX).map(|(i, k)| (i, *k)));
                if let Some((i, k)) = grab {
                    self.serial += 1;
                    self.sel = Some((c.id.clone(), param.clone(), k.time));
                    self.drag = Some(KDrag::Key { area: lane_name.clone(), clip: c.id.clone(), param: param.clone(), idx: i, keys0: keys.clone(), t0: key_tl(c, &k), v0: k.value, value: false });
                }
            }
            if let (Some(KDrag::Key { area, clip, param: kp, idx, keys0, t0, .. }), true, Some(pp), Some(o)) = (self.drag.clone(), r.dragged(), r.interact_pointer_pos(), origin) {
                if area == lane_name {
                    let t = xm.snap(t0 + (xm.t(pp.x) - xm.t(o.x)));
                    let local = c.local_time(t).max(Rational::ZERO);
                    let (nk, _) = moved(&keys0, idx, local, None);
                    self.sel = Some((clip.clone(), kp.clone(), local));
                    cmds.push((kp.set_cmd(doc, c, nk), Some(format!("kf:{}", self.serial))));
                }
            }
            if r.drag_stopped() {
                self.drag = None;
                doc.editor.end_merge();
            }
            if r.clicked() {
                self.sel = hit.map(|(i, _)| (c.id.clone(), param.clone(), keys[i].time));
                self.graph = Some((c.id.clone(), param.clone()));
            }
            if r.double_clicked() && hit.is_none() {
                if let Some(pp) = r.interact_pointer_pos() {
                    let t = xm.snap(xm.t(pp.x)).max(c.start).min((c.end() - Rational::from_frames(1, xm.fps)).max(c.start));
                    cmds.push((add_key_cmd(doc, c, &param, t, None), None));
                    self.graph = Some((c.id.clone(), param.clone()));
                }
            }
            if r.secondary_clicked() {
                self.ctx_key = hit.map(|(i, _)| (c.id.clone(), param.clone(), i));
            }
            let ck = self.ctx_key.clone().filter(|(cc, pp, _)| *pp == *param && *cc == c.id);
            r.context_menu(|ui| match &ck {
                Some((_, pp, i)) => {
                    if let Some(nk) = key_menu(ui, c, pp, *i, &mut seek) {
                        cmds.push((pp.set_cmd(doc, c, nk), None));
                    }
                }
                None => {
                    if ui.button(tr!("行の中に曲線を出す")).clicked() {
                        tall_toggle = Some((c.id.clone(), param.clone()));
                        ui.close();
                    }
                    if ui.button(tr!("キーフレームの行を閉じる")).clicked() {
                        close = Some(c.id.clone());
                        ui.close();
                    }
                }
            });
        }
        if let Some(id) = close {
            self.expanded.remove(&id);
        }
        if let Some((c, p)) = tall_toggle {
            self.toggle_tall(&c, p);
        }
        match head_act {
            Some((clip, HeadAct::Toggle(src, folded))) => self.set_fold(&clip, src, folded),
            Some((clip, HeadAct::All(folded))) => {
                for (_, l, ..) in lanes {
                    if let Lane::Head(src) = l {
                        if *src != Source::Transition {
                            self.set_fold(&clip, *src, folded);
                        }
                    }
                }
            }
            None => {}
        }
        run(doc, cmds, seek, msg);
        if std::mem::take(&mut self.pending_end) {
            doc.editor.end_merge();
        }
    }

    /// 出どころの見出しの行: 色の印・たたむ印・種類のアイコン・名前・キーフレームのある値の数。中身はまとめた ◆（たたんでも見える）、
    /// トランジションは範囲の帯。クリックでたたむ / 開く
    #[allow(clippy::too_many_arguments)]
    fn head_row(&mut self, ui: &mut egui::Ui, p: &Painter, header_left: f32, xm: XMap, y: f32, sec: Rect, seq: &Sequence, ti: usize, c: &Clip, src: Source) -> Option<HeadAct> {
        let pal = Pal::of(ui);
        let hr = Rect::from_min_max(pos2(header_left, y), pos2(xm.area_left - 1.0, y + HEAD_H - 1.0));
        let body = Rect::from_min_max(pos2(xm.area_left, y), pos2(xm.right, y + HEAD_H - 1.0));
        let now = ui.input(|i| i.time);
        let flash = self.flash.as_ref().filter(|(fc, fs, t0)| *fc == c.id && *fs == src && now - *t0 < 2.0).map(|(_, _, t0)| (1.0 - (now - t0) / 2.0) as f32);
        if flash.is_some() {
            ui.ctx().request_repaint();
        }
        p.rect_filled(hr, 0.0, pal.gray(28));
        p.rect_filled(body, 0.0, pal.gray(17));
        if let Some(a) = flash {
            p.rect_filled(hr.union(body), 0.0, src.color().gamma_multiply(0.35 * a));
        }
        p.line_segment([pos2(header_left, y), pos2(xm.right, y)], Stroke::new(1.0, pal.gray(12)));
        p.rect_filled(Rect::from_min_size(hr.min, vec2(STRIPE_W, HEAD_H)), 0.0, src.color());
        let folded = src != Source::Transition && self.is_folded(c, src);
        let hp = p.with_clip_rect(hr);
        let mut x = hr.left() + STRIPE_W + 3.0;
        if src != Source::Transition {
            icons::paint_at(&hp, pos2(x + 5.0, hr.center().y), 9.0, if folded { Icon::ArrowRight } else { Icon::ArrowDown }, pal.text_weak());
        }
        x += 13.0;
        icons::paint_at(&hp, pos2(x + 6.0, hr.center().y), 11.0, src.icon(), src.color());
        x += 16.0;
        // キーフレームのある値の数・時刻
        let mut times: Vec<f64> = Vec::new();
        let mut animated = 0;
        match src {
            Source::Plugin(audio, i) => {
                if let Some(e) = (if audio { &c.audio_plugins } else { &c.video_plugins }).get(i) {
                    for keys in e.keyframes.values().filter(|k| !k.is_empty()) {
                        animated += 1;
                        times.extend(keys.iter().map(|k| key_tl(c, k)));
                    }
                }
            }
            _ => {
                for (pp, keys) in c.keyframes.iter().filter(|(pp, k)| Source::of(**pp) == src && !k.is_empty()) {
                    let _ = pp;
                    animated += 1;
                    times.extend(keys.iter().map(|k| key_tl(c, k)));
                }
            }
        }
        let label = src.label(c);
        let (short, num) = src.short(c);
        let count = if animated > 0 { format!("◆ {animated}") } else { String::new() };
        let mut right = hr.right() - 4.0;
        if !count.is_empty() {
            let r = hp.text(pos2(right, hr.center().y), Align2::RIGHT_CENTER, count, FontId::proportional(10.0), pal.text_weak());
            right = r.left() - 6.0;
        }
        // 同じものが 2 つ以上なら番号（名前が切れても見えるよう右に）
        if let Some(n) = num {
            let r = hp.text(pos2(right, hr.center().y), Align2::RIGHT_CENTER, format!("({n})"), FontId::proportional(11.0), src.color());
            right = r.left() - 4.0;
        }
        hp.with_clip_rect(Rect::from_min_max(hr.min, pos2(right, hr.bottom()))).text(pos2(x, hr.center().y), Align2::LEFT_CENTER, &short, FontId::proportional(11.0), pal.text());
        // 中身: クリップの範囲に、まとめた ◆ / トランジションの帯
        let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
        let cr = Rect::from_min_max(pos2(xm.x(cs).max(body.left()), body.top() + 2.0), pos2(xm.x(ce).min(body.right()), body.bottom() - 2.0));
        if cr.width() > 0.0 {
            let bp = p.with_clip_rect(cr.intersect(sec));
            bp.rect_filled(cr, 2.0, pal.gray(26));
            if src == Source::Transition {
                let t = &seq.tracks[ti];
                let audio = t.kind == TrackKind::Audio;
                let ci = t.clips.iter().position(|x| x.id == c.id).unwrap_or(0);
                let prev_adj = ci > 0 && t.clips[ci - 1].end() == c.start;
                let next_adj = t.clips.get(ci + 1).is_some_and(|n| n.start == c.end());
                let (tin, tout) = if audio { (c.audio_transition_in, c.audio_transition_out) } else { (c.transition_in, c.transition_out) };
                let mut bands = Vec::new();
                if let Some(tr) = tin {
                    let d = tr.duration.as_f64();
                    bands.push((if prev_adj { (cs - d / 2.0, cs + d / 2.0) } else { (cs, cs + d) }, tr));
                }
                if let (Some(tr), false) = (tout, next_adj) {
                    let d = tr.duration.as_f64();
                    bands.push(((ce - d, ce), tr));
                }
                for ((a, b), tr) in bands {
                    let r = Rect::from_min_max(pos2(xm.x(a), cr.top()), pos2(xm.x(b), cr.bottom()));
                    p.with_clip_rect(body.intersect(sec)).rect_filled(r, 2.0, src.color().gamma_multiply(0.55));
                    p.with_clip_rect(r.intersect(sec)).text(r.left_center() + vec2(3.0, 0.0), Align2::LEFT_CENTER, tf!("{} {:.2} 秒", tr.kind.label(), tr.duration.as_f64()), FontId::proportional(10.0), pal.text());
                }
            } else {
                times.sort_by(|a, b| a.total_cmp(b));
                let mut last = f32::NEG_INFINITY;
                for t in times {
                    let kx = xm.x(t);
                    if kx - last < 3.0 {
                        continue;
                    }
                    last = kx;
                    diamond(&bp, pos2(kx, cr.center().y), 3.5, src.color(), Stroke::new(1.0, pal.gray(10)));
                }
            }
        }
        if !sec.contains_rect(hr) && !sec.intersects(hr) {
            return None;
        }
        let r = ui.interact(hr.intersect(sec), egui::Id::unique(("kf-head", &c.id, src)), Sense::click()).on_hover_text(src.hint(c));
        ui.interact(body.intersect(sec), egui::Id::unique(("kf-head-body", &c.id, src)), Sense::hover()).on_hover_text(format!("{} ({})", label, src.hint(c)));
        let mut act = None;
        if r.clicked() && src != Source::Transition {
            act = Some(HeadAct::Toggle(src, !folded));
        }
        r.context_menu(|ui| {
            if src != Source::Transition && ui.button(if folded { tr!("この見出しを開く") } else { tr!("この見出しをたたむ") }).clicked() {
                act = Some(HeadAct::Toggle(src, !folded));
                ui.close();
            }
            if ui.button(tr!("すべての見出しをたたむ")).clicked() {
                act = Some(HeadAct::All(true));
                ui.close();
            }
            if ui.button(tr!("すべての見出しを開く")).clicked() {
                act = Some(HeadAct::All(false));
                ui.close();
            }
        });
        act
    }

    /// 曲線（値か速度）を描き、キーフレーム・ハンドルの操作を受ける。`lane` は展開した行の中（右クリックに「行を閉じる」）。
    /// 行を閉じるよう選ばれたら true
    #[allow(clippy::too_many_arguments)]
    fn curve_ui(&mut self, ui: &mut egui::Ui, doc: &Doc, c: &Clip, param: &Target, xm: XMap, a: &Area, cmds: &mut Vec<(Command, Option<String>)>, seek: &mut Option<f64>, lane: bool) -> bool {
        let pal = Pal::of(ui);
        let painter = a.painter;
        let plot = a.plot;
        let rgba = param.is_mixed();
        let speed = a.speed && !rgba;
        let keys: Vec<Keyframe> = param.keys(c);
        let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
        let local_of = |t: f64| c.local_time(Rational::from_seconds_f64(t, 1_000_000)).as_f64();
        // クリップの 1 秒あたりの素材の秒（速度のグラフの換算）
        let cspeed = if c.freeze { 0.0 } else { c.speed.as_f64() };
        // 曲線の高さ: 値（色は番号 + 割合）か速度
        let curve = |t: f64| -> f64 {
            let l = local_of(t);
            if speed {
                param.speed_at(c, l)
            } else if rgba {
                rgba_pos(&keys, l)
            } else {
                param.value_at(c, l)
            }
        };
        // 速度のグラフのハンドル: 区間 i の頭（second = false）/ 終わりの (時刻, 速度)
        let speed_handle = |i: usize, second: bool| -> Option<(f64, f64, f64)> {
            let (k, n) = (keys.get(i)?, keys.get(i + 1)?);
            if k.interp == Interp::Hold {
                return None;
            }
            let (t0, t1) = (key_tl(c, k), key_tl(c, n));
            let dur = (n.time - k.time).as_f64();
            let (s0, s1) = k.end_speeds(n.value, dur);
            let [x1, _, x2, _] = k.control_points(n.value);
            Some(if second { (t0 + x2 * (t1 - t0), s1 * cspeed, t1) } else { (t0 + x1 * (t1 - t0), s0 * cspeed, t0) })
        };
        // 縦の範囲: 曲線とハンドルが入るように（この場所でドラッグしているあいだは変えない）
        let dragging_here = self.drag.as_ref().is_some_and(|d| d.area() == a.name);
        let range = match (self.ranges.get(&a.name), dragging_here) {
            (Some(r), true) => *r,
            _ => {
                let mut lo = f64::INFINITY;
                let mut hi = f64::NEG_INFINITY;
                let mut add = |v: f64| {
                    if v.is_finite() {
                        lo = lo.min(v);
                        hi = hi.max(v);
                    }
                };
                if speed {
                    add(0.0);
                    for i in 0..keys.len() {
                        for second in [false, true] {
                            if let Some((_, s, _)) = speed_handle(i, second) {
                                add(s);
                            }
                        }
                    }
                } else if rgba {
                    add(0.0);
                    add((keys.len().max(2) - 1) as f64);
                    for i in 0..keys.len() {
                        if keys[i].interp == Interp::Bezier {
                            if let Some((y1, y2)) = handle_ys(rgba, &keys, i) {
                                add(y1);
                                add(y2);
                            }
                        }
                    }
                } else {
                    add(curve(cs));
                    for (i, k) in keys.iter().enumerate() {
                        add(k.value);
                        if k.interp == Interp::Bezier {
                            if let Some((y1, y2)) = handle_ys(rgba, &keys, i) {
                                add(y1);
                                add(y2);
                            }
                        }
                    }
                }
                let mut x = plot.left().max(xm.x(cs));
                while x <= plot.right().min(xm.x(ce)) {
                    add(curve(xm.t(x)));
                    x += 6.0;
                }
                if !lo.is_finite() {
                    lo = 0.0;
                    hi = 1.0;
                }
                let min_pad = if rgba {
                    0.15
                } else {
                    param.min_pad(c)
                };
                let pad = ((hi - lo) * 0.12).max(min_pad);
                (lo - pad, hi + pad)
            }
        };
        self.ranges.insert(a.name.clone(), range);
        let (lo, hi) = range;
        let yv = |v: f64| plot.bottom() - ((v - lo) / (hi - lo).max(1e-12)) as f32 * plot.height();
        let vy = |y: f32| lo + (plot.bottom() - y) as f64 / plot.height().max(1.0) as f64 * (hi - lo);
        // 目盛り（横線と値。色の値はキーフレームの高さの線だけ）
        if rgba {
            for i in 0..keys.len() {
                let y = yv(i as f64);
                painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, pal.gray(32)));
            }
        } else {
            let step = nice_step((hi - lo) / if a.compact { 2.0 } else { 4.0 });
            let mut v = (lo / step).ceil() * step;
            while v <= hi {
                let y = yv(v);
                painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, if speed && v.abs() < step * 1e-6 { pal.gray(70) } else { pal.gray(32) }));
                if let Some(lx) = a.labels {
                    let s = if speed { param.format_speed(c, v) } else { param.format(c, v) };
                    painter.text(pos2(lx, y - 1.0), Align2::LEFT_BOTTOM, s, FontId::proportional(10.0), pal.text_weak());
                }
                v += step;
            }
        }
        // 再生位置
        let px = xm.x(doc.position());
        if !a.compact && px >= plot.left() && px <= plot.right() {
            painter.line_segment([pos2(px, plot.top() - 6.0), pos2(px, plot.bottom() + 6.0)], Stroke::new(1.0, Color32::from_rgb(230, 60, 60)));
        }
        // 色の値: 下に色の帯
        if rgba && !keys.is_empty() {
            let band = Rect::from_min_max(pos2(plot.left().max(xm.x(cs)), plot.bottom() + 1.0), pos2(plot.right().min(xm.x(ce)), plot.bottom() + 5.0));
            let mut x = band.left();
            while x < band.right() {
                let seg = Rect::from_min_max(pos2(x, band.top()), pos2((x + 2.0).min(band.right()), band.bottom()));
                painter.rect_filled(seg, 0.0, param.band_color(c, local_of(xm.t(x))));
                x += 2.0;
            }
        }
        // 曲線（クリップの中だけ）
        let mut pts = Vec::new();
        let mut x = plot.left().max(xm.x(cs));
        let x_end = plot.right().min(xm.x(ce));
        while x <= x_end {
            pts.push(pos2(x, yv(curve(xm.t(x))).clamp(plot.top() - 4.0, plot.bottom() + 4.0)));
            x += 2.0;
        }
        if pts.len() > 1 {
            painter.add(Shape::line(pts, Stroke::new(if a.compact { 1.5 } else { 2.0 }, pal.accent())));
        }
        // キーフレームとハンドル
        let key_pos = |i: usize| -> Pos2 {
            let k = &keys[i];
            let y = if speed {
                // 速度のグラフ: キーフレームから出る速度（最後は入る速度）
                let s = if i + 1 < keys.len() { speed_handle(i, false).map(|h| h.1) } else { i.checked_sub(1).and_then(|j| speed_handle(j, true)).map(|h| h.1) };
                s.unwrap_or(0.0)
            } else if rgba {
                i as f64
            } else {
                k.value
            };
            pos2(xm.x(key_tl(c, k)), yv(y))
        };
        // ハンドルの (位置, 根元)
        let handle_pos = |i: usize, second: bool| -> Option<(Pos2, Pos2)> {
            if speed {
                let (t, s, anchor_t) = speed_handle(i, second)?;
                return Some((pos2(xm.x(t), yv(s)), pos2(xm.x(anchor_t), yv(s))));
            }
            let (k, n) = (keys.get(i)?, keys.get(i + 1)?);
            if k.interp != Interp::Bezier {
                return None;
            }
            let [x1, _, x2, _] = k.control_points(n.value);
            let (y1, y2) = handle_ys(rgba, &keys, i)?;
            let (t0, t1) = (key_tl(c, k), key_tl(c, n));
            Some(if second { (pos2(xm.x(t0 + x2 * (t1 - t0)), yv(y2)), key_pos(i + 1)) } else { (pos2(xm.x(t0 + x1 * (t1 - t0)), yv(y1)), key_pos(i)) })
        };
        let hover = ui.input(|i| i.pointer.hover_pos()).filter(|h| a.hit.contains(*h));
        let mut hit_key: Option<usize> = None;
        let mut hit_handle: Option<(usize, bool)> = None;
        let hr = if a.compact { 3.0 } else { 4.0 };
        for i in 0..keys.len() {
            for second in [false, true] {
                if let Some((hp, anchor)) = handle_pos(i, second) {
                    painter.line_segment([anchor, hp], Stroke::new(1.0, pal.gray(150)));
                    painter.circle_filled(hp, hr, pal.gray(220));
                    self.spots.push((a.name.clone(), if second { 2 } else { 1 }, i, hp));
                    if hover.is_some_and(|h| (h - hp).length() <= KEY_PX) {
                        hit_handle = Some((i, second));
                    }
                }
            }
        }
        for (i, k) in keys.iter().enumerate() {
            let kp = key_pos(i);
            if kp.x < plot.left() - 8.0 || kp.x > plot.right() + 8.0 {
                continue;
            }
            let selected = self.sel.as_ref().is_some_and(|(sc, sp, st)| *sc == c.id && *sp == *param && *st == k.time);
            let fill = if selected {
                pal.accent()
            } else if rgba {
                param.swatch(k.value)
            } else {
                pal.warn()
            };
            self.spots.push((a.name.clone(), 0, i, kp));
            diamond(painter, kp, if a.compact { 5.0 } else { 6.0 }, fill, Stroke::new(1.0, if rgba { pal.warn() } else { pal.gray(10) }));
            if hit_handle.is_none() && hover.is_some_and(|h| (h - kp).length() <= KEY_PX + 1.0) {
                hit_key = Some(i);
            }
        }
        // 掴むもの（押した位置で選ぶ。ドラッグが始まるのはポインターが少し動いてからなので）
        let pick = |pt: Pos2| -> (Option<usize>, Option<(usize, bool)>) {
            let mut hh = None;
            for (name, kind, i, p) in self.spots.iter() {
                if *name == a.name && *kind > 0 && (pt - *p).length() <= KEY_PX {
                    hh = Some((*i, *kind == 2));
                }
            }
            if hh.is_some() {
                return (None, hh);
            }
            let hk = self.spots.iter().filter(|(name, kind, _, p)| *name == a.name && *kind == 0 && (pt - *p).length() <= KEY_PX + 1.0).map(|s| s.2).last();
            (hk, None)
        };
        let r = ui.interact(a.hit, egui::Id::unique(("kf-curve", &a.name)), Sense::click_and_drag());
        if r.drag_started() {
            if let Some(o) = ui.input(|i| i.pointer.press_origin()) {
                (hit_key, hit_handle) = pick(o);
            }
        }
        if hit_key.is_some() || hit_handle.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if r.hovered() && !r.dragged() {
            let tip = match (hit_key, hit_handle) {
                (Some(i), _) if speed || rgba => tf!("{} {} ({})\nドラッグで時刻を動かす / 右クリックで変わり方・消す", param.label(c), param.format(c, keys[i].value), keys[i].interp.label()),
                (Some(i), _) => tf!("{} {} ({})\nドラッグで時刻と値を動かす (Shift で値だけ、Ctrl で時刻だけ) / 右クリックで変わり方・消す", param.label(c), param.format(c, keys[i].value), keys[i].interp.label()),
                (_, Some(_)) if speed => tr!("速度のハンドル: 上下で速度、左右で影響の範囲 (Shift で速度だけ、Ctrl で範囲だけ)。ベジェになります").to_string(),
                (_, Some(_)) => tr!("ベジェのハンドル: ドラッグで曲線の形を変える").to_string(),
                _ => tr!("ダブルクリックでキーフレームを足す").to_string(),
            };
            r.clone().on_hover_text(tip);
        }
        if r.drag_started() {
            self.serial += 1;
            if let Some((i, second)) = hit_handle {
                self.drag = Some(if speed { KDrag::Speed { area: a.name.clone(), idx: i, second, keys0: keys.clone() } } else { KDrag::Handle { area: a.name.clone(), idx: i, second } });
            } else if let Some(i) = hit_key {
                self.sel = Some((c.id.clone(), param.clone(), keys[i].time));
                self.drag = Some(KDrag::Key { area: a.name.clone(), clip: c.id.clone(), param: param.clone(), idx: i, keys0: keys.clone(), t0: key_tl(c, &keys[i]), v0: keys[i].value, value: !speed && !rgba });
            }
        }
        let origin = ui.input(|i| i.pointer.press_origin());
        let mods = ui.input(|i| i.modifiers);
        let merge = Some(format!("kfc:{}", self.serial));
        if let (true, Some(pp), Some(o)) = (r.dragged(), r.interact_pointer_pos(), origin) {
            match self.drag.clone() {
                Some(KDrag::Key { area, idx, keys0, t0, v0, value, .. }) if area == a.name => {
                    let keep_t = value && mods.shift;
                    let local = if keep_t { keys0[idx].time } else { c.local_time(xm.snap(t0 + (xm.t(pp.x) - xm.t(o.x)))).max(Rational::ZERO) };
                    let v = if !value || mods.ctrl { None } else { Some(param.round(c, param.limit(c, v0 + (vy(pp.y) - vy(o.y))))) };
                    let (nk, _) = moved(&keys0, idx, local, v);
                    self.sel = Some((c.id.clone(), param.clone(), local));
                    cmds.push((param.set_cmd(doc, c, nk), merge.clone()));
                }
                Some(KDrag::Handle { area, idx, second }) if area == a.name => {
                    if let (Some(k), Some(n)) = (keys.get(idx), keys.get(idx + 1)) {
                        let (t0, t1) = (key_tl(c, k), key_tl(c, n));
                        let fx = (((xm.t(pp.x) - t0) / (t1 - t0).max(1e-9)).clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
                        let v = vy(pp.y);
                        // 値の差（色の値は割合の差。区間の頭は番号 idx、終わりは idx + 1 の高さが基準）
                        let (base0, base1) = if rgba { (idx as f64, idx as f64 + 1.0) } else { (k.value, n.value) };
                        let mut h = k.handles.unwrap_or_else(|| param.handles_for(k, n.value));
                        if second {
                            h[2] = fx;
                            h[3] = v - base1;
                        } else {
                            h[0] = fx;
                            h[1] = v - base0;
                        }
                        let mut nk = keys.clone();
                        nk[idx].handles = Some(h);
                        cmds.push((param.set_cmd(doc, c, nk), merge.clone()));
                    }
                }
                Some(KDrag::Speed { area, idx, second, keys0 }) if area == a.name && cspeed > 0.0 => {
                    if let (Some(k), Some(n)) = (keys0.get(idx), keys0.get(idx + 1)) {
                        let (t0, t1) = (key_tl(c, k), key_tl(c, n));
                        let dur = (n.time - k.time).as_f64();
                        let [x1, _, x2, _] = k.control_points(n.value);
                        let (s0, s1) = k.end_speeds(n.value, dur);
                        let fx = ((xm.t(pp.x) - t0) / (t1 - t0).max(1e-9) * 1000.0).round() / 1000.0;
                        // 速度（素材の 1 秒あたり）
                        let s = vy(pp.y) / cspeed;
                        let mut h = k.handles.filter(|_| k.interp == Interp::Bezier).unwrap_or_else(|| k.handles_for(n.value));
                        if second {
                            let x = if mods.shift { x2 } else { fx.clamp(0.0, 0.99) };
                            let s = if mods.ctrl { s1 } else { s };
                            h[2] = x;
                            h[3] = -s * (1.0 - x) * dur;
                        } else {
                            let x = if mods.shift { x1 } else { fx.clamp(0.01, 1.0) };
                            let s = if mods.ctrl { s0 } else { s };
                            h[0] = x;
                            h[1] = s * x * dur;
                        }
                        let mut nk = keys0.clone();
                        nk[idx].interp = Interp::Bezier;
                        nk[idx].handles = Some(h);
                        cmds.push((param.set_cmd(doc, c, nk), merge.clone()));
                    }
                }
                _ => {}
            }
        }
        if r.drag_stopped() {
            self.drag = None;
            self.pending_end = true;
        }
        if r.clicked() {
            self.sel = hit_key.map(|i| (c.id.clone(), param.clone(), keys[i].time));
        }
        if r.double_clicked() && hit_key.is_none() && hit_handle.is_none() {
            if let Some(pp) = r.interact_pointer_pos() {
                let t = xm.snap(xm.t(pp.x)).max(c.start).min((c.end() - Rational::from_frames(1, xm.fps)).max(c.start));
                let v = (!speed && !rgba).then(|| param.round(c, param.limit(c, vy(pp.y))));
                cmds.push((add_key_cmd(doc, c, &param, t, v), None));
            }
        }
        if r.secondary_clicked() {
            self.ctx_key = hit_key.map(|i| (c.id.clone(), param.clone(), i));
        }
        let ck = self.ctx_key.clone().filter(|(cc, p, _)| *cc == c.id && *p == *param);
        let mut close = false;
        if ck.is_some() || lane {
            r.context_menu(|ui| match &ck {
                Some((_, p, i)) => {
                    if let Some(nk) = key_menu(ui, c, p, *i, seek) {
                        cmds.push((p.set_cmd(doc, c, nk), None));
                    }
                }
                None => {
                    if ui.button(tr!("曲線をしまう")).clicked() {
                        self.tall.remove(&(c.id.clone(), param.clone()));
                        ui.close();
                    }
                    if ui.button(tr!("キーフレームの行を閉じる")).clicked() {
                        close = true;
                        ui.close();
                    }
                }
            });
        }
        close
    }

    /// 値のグラフ（`rect` の左の見出しは `xm.area_left` まで）。見出しの「値 / 速度」で、値の曲線と速度（1 秒あたりの変化）の曲線を切り替える
    pub fn graph_ui(&mut self, ui: &mut egui::Ui, doc: &mut Doc, rect: Rect, xm: XMap, msg: &mut Option<String>) {
        let pal = Pal::of(ui);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, pal.gray(20));
        painter.line_segment([rect.left_top(), rect.right_top()], Stroke::new(2.0, pal.gray(10)));
        self.interp_spots.clear();
        let Some((clip_id, param)) = self.graph.clone() else { return };
        let proj = doc.shared();
        let Some(seq) = proj.sequence(&doc.seq_id) else { return };
        // トラック・タイムライン全体のプラグインは、タイムライン全体に掛かるクリップに見立てる
        let bus = bus_clip(&proj, seq, &clip_id);
        let Some(c) = bus.as_ref().or_else(|| seq.find_clip(&clip_id).map(|(a, b)| &seq.tracks[a].clips[b])) else { return };
        let head = Rect::from_min_max(rect.min + vec2(0.0, 2.0), pos2(xm.area_left - 1.0, rect.bottom()));
        painter.rect_filled(head, 0.0, pal.gray(30));
        let plot = Rect::from_min_max(pos2(xm.area_left, rect.top() + 8.0), pos2(xm.right, rect.bottom() - 10.0));
        let keys: Vec<Keyframe> = param.keys(c);
        let mut cmds: Vec<(Command, Option<String>)> = Vec::new();
        let mut seek: Option<f64> = None;
        let speed = self.graph_speed && !param.is_mixed();
        // 見出し
        let name = bus_name(seq, &clip_id).unwrap_or_else(|| crate::state::clip_label(&proj, &c.source));
        ui.scope_builder(egui::UiBuilder::new().max_rect(head.shrink(4.0)), |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(if speed { tr!("速度のグラフ") } else { tr!("値のグラフ") }).strong().size(12.0));
                if ui.small_button(icons::atom_sized(Icon::Close, 10.0, None)).on_hover_text(tr!("グラフを閉じる")).clicked() {
                    self.graph = None;
                }
                ui.spacing_mut().item_spacing.x = 2.0;
                if ui.selectable_label(!speed, tr!("値")).on_hover_text(tr!("値の曲線を出す")).clicked() {
                    self.graph_speed = false;
                }
                let sp = ui.add_enabled(!param.is_mixed(), egui::Button::selectable(speed, tr!("速度")));
                let sp = if param.is_mixed() { sp.on_disabled_hover_text(tr!("色の値・形の値 (トーンカーブ・LUT のファイル) には速度のグラフはありません")) } else { sp.on_hover_text(tr!("値がどれだけ速く変わるか (1 秒あたりの変化) を出す。ハンドルで速度と影響の範囲を変えられます")) };
                if sp.clicked() {
                    self.graph_speed = true;
                }
            });
            // 出どころ（色の印と名前）
            let src = param.source();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (r, _) = ui.allocate_exact_size(vec2(STRIPE_W, 12.0), Sense::hover());
                ui.painter().rect_filled(r, 1.0, src.color());
                ui.add(egui::Label::new(egui::RichText::new(src.label(c)).small().color(src.color())).truncate()).on_hover_text(src.hint(c));
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(param.label(c)).color(pal.accent()));
                ui.add(egui::Label::new(egui::RichText::new(name).small().weak()).truncate());
            });
            let now = local_now(doc, c);
            let line = if speed { tf!("再生位置: {}", param.format_speed(c, param.speed_at(c, now))) } else { tf!("再生位置: {}", param.format(c, param.value_at(c, now))) };
            ui.label(egui::RichText::new(line).small());
            // 補間 (次のキーフレームまでの変わり方): キーフレームを選んでいればその区間、なければすべての区間
            if keys.len() >= 2 {
                let sel_i = self.sel.as_ref().filter(|(sc, sp, _)| sc == &clip_id && *sp == param).and_then(|(_, _, t)| keys.iter().position(|k| k.time == *t)).filter(|i| i + 1 < keys.len());
                let segs = &keys[..keys.len() - 1];
                let same = segs.iter().all(|k| k.interp == segs[0].interp);
                let cur = match sel_i {
                    Some(i) => Some(keys[i].interp),
                    None => same.then_some(segs[0].interp),
                };
                let mut pick: Option<(Interp, Option<Rational>)> = None;
                let spots = &mut self.interp_spots;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new(tr!("補間")).small()).on_hover_text(tr!("キーフレームの間の値の変わり方"));
                    let w = (ui.available_width() - 24.0).clamp(60.0, 104.0);
                    let hover = if sel_i.is_some() { tr!("選んだキーフレームから次のキーフレームまでの区間の補間") } else { tr!("すべての区間の補間 (キーフレームを選ぶと、そこから次までの区間だけ)") };
                    let resp = egui::ComboBox::from_id_salt("kf-interp")
                        .width(w)
                        .selected_text(cur.map(|x| x.label()).unwrap_or(tr!("混在")))
                        .show_ui(ui, |ui| {
                            for x in Interp::ALL {
                                let r = ui.selectable_label(cur == Some(x), x.label()).on_hover_text(x.hint());
                                spots.push((x.key().to_string(), r.rect.center()));
                                if r.clicked() {
                                    pick = Some((x, sel_i.map(|i| keys[i].time)));
                                }
                            }
                        })
                        .response
                        .on_hover_text(hover);
                    spots.push(("box".into(), resp.rect.center()));
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(egui::RichText::new(if sel_i.is_some() { tr!("対象: 選んだ区間") } else { tr!("対象: すべての区間") }).small().weak());
                    if let Some(i) = sel_i.filter(|_| !same) {
                        if ui.small_button(tr!("すべてに")).on_hover_text(tf!("すべての区間を「{}」にする", keys[i].interp.label())).clicked() {
                            pick = Some((keys[i].interp, None));
                        }
                    }
                });
                if let Some((it, at)) = pick {
                    if cur != Some(it) || at.is_none() {
                        cmds.push((param.patch_cmd(doc, c, it, at), None));
                    }
                }
            }
        });
        if keys.is_empty() {
            painter.text(plot.center(), Align2::CENTER_CENTER, tr!("キーフレームがありません。ダブルクリックで足す (またはインスペクター・展開した行のキーフレームの印)"), FontId::proportional(12.0), pal.text_weak());
        }
        // クリップの範囲
        let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
        let span = Rect::from_min_max(pos2(xm.x(cs).max(plot.left()), plot.top()), pos2(xm.x(ce).min(plot.right()), plot.bottom()));
        if span.width() > 0.0 {
            painter.rect_filled(span, 0.0, pal.gray(26));
        }
        let area = Area { name: format!("graph:{}", if speed { "speed" } else { "value" }), plot, hit: plot.expand(6.0).intersect(rect), painter: &painter, speed, labels: Some(plot.left() + 4.0), compact: false };
        self.curve_ui(ui, doc, c, &param, xm, &area, &mut cmds, &mut seek, false);
        run(doc, cmds, seek, msg);
        if std::mem::take(&mut self.pending_end) {
            doc.editor.end_merge();
        }
    }
}

/// 説明の行（キーフレームを打てない値など）: 見出しに文、乗せると説明
#[allow(clippy::too_many_arguments)]
fn note_row(ui: &mut egui::Ui, p: &Painter, header_left: f32, xm: XMap, y: f32, sec: Rect, c: &Clip, src: Source, text: &str, hint: &str) {
    let pal = Pal::of(ui);
    let r = Rect::from_min_max(pos2(header_left, y), pos2(xm.right, y + LANE_H - 1.0));
    let hr = Rect::from_min_max(r.min, pos2(xm.area_left - 1.0, r.bottom()));
    p.rect_filled(hr, 0.0, pal.gray(30));
    p.rect_filled(Rect::from_min_max(pos2(xm.area_left, y), r.max), 0.0, pal.gray(19));
    p.rect_filled(Rect::from_min_size(hr.min, vec2(STRIPE_W, LANE_H)), 0.0, src.color().gamma_multiply(0.6));
    icons::paint_at(&p.with_clip_rect(hr), pos2(hr.left() + STRIPE_W + 10.0, hr.center().y), 10.0, Icon::Warning, pal.text_disabled());
    p.with_clip_rect(hr).text(pos2(hr.left() + 18.0 + STRIPE_W, hr.center().y), Align2::LEFT_CENTER, text, FontId::proportional(10.5), pal.text_weak());
    // 中身: クリップの範囲に、打てない印（斜線）
    let (cs, ce) = (c.start.as_f64(), c.end().as_f64());
    let cr = Rect::from_min_max(pos2(xm.x(cs).max(xm.area_left), y + 3.0), pos2(xm.x(ce).min(xm.right), y + LANE_H - 4.0));
    if cr.width() > 0.0 {
        let bp = p.with_clip_rect(cr.intersect(sec));
        let mut x = cr.left() - cr.height();
        while x < cr.right() {
            bp.line_segment([pos2(x, cr.bottom()), pos2(x + cr.height(), cr.top())], Stroke::new(1.0, pal.gray(32)));
            x += 8.0;
        }
    }
    if sec.intersects(r) {
        ui.interact(r.intersect(sec), egui::Id::unique(("kf-note", &c.id, src, text)), Sense::hover()).on_hover_text(hint);
    }
}

/// たまったコマンドを当てる（`Some("")` のキーはドラッグの終わり: 1 つの元に戻すに区切る）。再生位置も動かす
fn run(doc: &mut Doc, cmds: Vec<(Command, Option<String>)>, seek: Option<f64>, msg: &mut Option<String>) {
    for (cmd, key) in cmds {
        let r = match key {
            Some(k) if k.is_empty() => {
                doc.editor.end_merge();
                Ok(())
            }
            Some(k) => doc.apply_merged(cmd, &k).map(|_| ()),
            None => doc.apply(cmd).map(|_| ()),
        };
        if let Err(e) = r {
            *msg = Some(e);
        }
    }
    if let Some(t) = seek {
        doc.seek(t);
    }
}

/// `clip_id` を開き、同じトラックのクリップ（`track_clips`）はほかを閉じる
fn open_one<'a>(expanded: &mut HashSet<String>, track_clips: impl Iterator<Item = &'a str>, clip_id: &str) {
    for id in track_clips {
        expanded.remove(id);
    }
    expanded.insert(clip_id.to_string());
}

/// キーフレームを足すコマンド（タイムラインの時刻 `t`。値を省くとその時刻の値）
fn add_key_cmd(doc: &Doc, c: &Clip, param: &Target, t: Rational, value: Option<f64>) -> Command {
    let local = c.local_time(t);
    let mut keys = param.keys(c);
    let v = value.unwrap_or_else(|| param.value_at(c, local.as_f64()));
    lemonteavideo_core::keyframe::upsert(&mut keys, local, v);
    param.set_cmd(doc, c, keys)
}

/// グラフでドラッグした値を丸める（細かすぎる小数にしない）
fn round_value(p: Param, v: f64) -> f64 {
    let q = match p {
        Param::Opacity | Param::Scale => 1e-4,
        Param::Exposure => 1e-3,
        _ => 1e-2,
    };
    (v / q).round() * q
}

/// 目盛りの間隔（1・2・5 の 10 の累乗倍）
fn nice_step(raw: f64) -> f64 {
    if !(raw > 0.0) {
        return 1.0;
    }
    let e = 10f64.powf(raw.log10().floor());
    let m = raw / e;
    (if m < 1.5 {
        1.0
    } else if m < 3.5 {
        2.0
    } else if m < 7.5 {
        5.0
    } else {
        10.0
    }) * e
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 値のグラフは、並べ替えても同じエフェクトを追い、外したら閉じる
    #[test]
    fn graph_follows_the_effect() {
        let (a, b) = (lemonteavideo_core::PluginEffect::new("clap:a", "1"), lemonteavideo_core::PluginEffect::new("clap:a", "2"));
        let mut t = Target::Plugin(true, 0, "7".into());
        let mut seen = None;
        let l1 = vec![a.clone(), b.clone()];
        assert!(follow_plugin(&mut seen, "c", &mut t, |_, _| Some(&l1)));
        let l2 = vec![b.clone(), a.clone()];
        assert!(follow_plugin(&mut seen, "c", &mut t, |_, _| Some(&l2)));
        assert_eq!(t, Target::Plugin(true, 1, "7".into()));
        // 利用者が選び直したら、選んだほうを追う
        t = Target::Plugin(true, 0, "7".into());
        assert!(follow_plugin(&mut seen, "c", &mut t, |_, _| Some(&l2)));
        assert_eq!(t, Target::Plugin(true, 0, "7".into()));
        let l3 = vec![a.clone()];
        assert!(!follow_plugin(&mut seen, "c", &mut t, |_, _| Some(&l3)));
    }

    #[test]
    fn move_keeps_order() {
        let k = |t: i64, v: f64| Keyframe::new(Rational::integer(t), v);
        let keys = vec![k(0, 0.0), k(2, 2.0), k(4, 4.0)];
        // 2 番目を 5 秒へ: 最後になる
        let (v, i) = moved(&keys, 1, Rational::integer(5), None);
        assert_eq!(i, 2);
        assert_eq!(v.iter().map(|x| x.time.as_f64()).collect::<Vec<_>>(), vec![0.0, 4.0, 5.0]);
        // 別のキーフレームと同じ時刻へ: 動かしたものが残る
        let (v, _) = moved(&keys, 0, Rational::integer(4), Some(9.0));
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].value, 9.0);
        assert_eq!(nice_step(0.3), 0.2);
        assert_eq!(nice_step(40.0), 50.0);
    }

    #[test]
    fn one_open_clip_per_track() {
        let mut e: HashSet<String> = ["v1-a".to_string(), "v2-x".to_string()].into();
        // 同じトラックの別のクリップを開くと、前のは閉じる（ほかのトラックはそのまま）
        open_one(&mut e, ["v1-a", "v1-b"].into_iter(), "v1-b");
        assert!(e.contains("v1-b") && !e.contains("v1-a") && e.contains("v2-x"));
        assert_eq!(e.len(), 2);
    }

    /// 外部プラグインの値の行: 自動化できる数の値は行 (キーフレームを打てる)、段階のある値・自動化できない値は「打てない値」の説明の行、
    /// 文字の要素の色・グラデーションの行: 要素ごとに出て、名前で見分けられる。色を変えていない文字・グラデーションのない要素には出ない
    #[test]
    fn text_part_lanes() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{ClipSource, Project, SequenceSettings, TextPart, TextPartGradient, TextStyle};
        let st = SequenceSettings { edit_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let part = |id, a, b| TextPart { id, color: "#FF0000".into(), ranges: vec![[a, b]], ..Default::default() };
        let style = TextStyle { parts: vec![part(1, 0, 2), TextPart { gradient: Some(TextPartGradient { color: "#0000FF".into(), ..Default::default() }), ..part(2, 2, 3) }], ..Default::default() };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: ClipSource::Text { text: "abcd".into(), style }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(&c).unwrap();
        let clip = &seq.tracks[ti].clips[ci];
        let names: Vec<String> = KfState::default().lanes_for(seq, ti, clip).iter().filter_map(|l| match l {
            Lane::Value(t @ Target::Param(Param::TextPart(..))) => Some(t.label(clip)),
            _ => None,
        }).collect();
        let (one, two) = (tf!("要素 {id}: {what}", id = 1, what = "ab"), tf!("要素 {id}: {what}", id = 2, what = "c"));
        assert_eq!(names, [one, two, tf!("要素 {id} の終わりの色", id = 2), tf!("要素 {id} のグラデーションの向き", id = 2)]);
    }

    /// 隠した値・文字の値は出さない。一覧にないプラグインはキーフレームのある値と説明の行。値の見せ方はプラグインの単位のまま (VST3 は 0〜1)
    #[test]
    fn plugin_lanes() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::{AudioInfo, ClipSource, MediaInfo, PluginEffect, Project, SequenceSettings};
        use lemonteavideo_plugin::{ParamInfo, ParamKind, PluginInfo};
        let p = |key: &str, kind: ParamKind, animates: bool| ParamInfo { kind, animates, normalized: true, ..ParamInfo::float(key, &format!("値{key}"), 0.0, 1.0, 0.5) };
        let mut hidden = p("9", ParamKind::Float, true);
        hidden.hidden = true;
        let mut info: PluginInfo = serde_json::from_value(serde_json::json!({"id": "vst3:autotest.lanes", "format": "vst3", "kind": "audio_effect", "name": "行のテスト", "path": ""})).unwrap();
        info.params = vec![p("0", ParamKind::Float, true), p("1", ParamKind::Float, false), p("2", ParamKind::Choice, true), p("3", ParamKind::Bool, true), p("4", ParamKind::Text, true), hidden];
        lemonteavideo_plugin::registry::register(vec![info]);
        let mut ed = Editor::new(Project::new("t", SequenceSettings { edit_extended: true, ..Default::default() }));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(SequenceSettings { edit_extended: true, ..Default::default() }) }).unwrap().created[0].clone();
        let mi = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(100), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }] };
        let m = ed.apply(Command::AddMedia { path: "a.wav".into(), info: Some(mi), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: a, source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
        let mut known = PluginEffect::new("vst3:autotest.lanes", "行のテスト");
        known.keyframes.insert("0".into(), vec![Keyframe::new(Rational::ZERO, 0.0), Keyframe::new(Rational::integer(4), 1.0)]);
        let mut missing = PluginEffect::new("clap:autotest.missing", "ないプラグイン");
        missing.keyframes.insert("7".into(), vec![Keyframe::new(Rational::ZERO, 2.0)]);
        ed.apply(Command::SetClipPlugins { timeline_id: s.clone(), clip_id: c.clone(), audio: true, effects: vec![known, missing] }).unwrap();
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(&c).unwrap();
        let clip = &seq.tracks[ti].clips[ci];
        let lanes = KfState::default().lanes_for(seq, ti, clip);
        let values: Vec<&Target> = lanes.iter().filter_map(|l| if let Lane::Value(t) = l { Some(t) } else { None }).collect();
        let notes: Vec<(&Source, &String, &String)> = lanes.iter().filter_map(|l| if let Lane::Note(s, t, h) = l { Some((s, t, h)) } else { None }).collect();
        // 打てる値は「0」だけ。一覧にないプラグインはキーフレームのある「7」
        assert!(values.contains(&&Target::Plugin(true, 0, "0".into())));
        assert!(values.contains(&&Target::Plugin(true, 1, "7".into())));
        assert!(!values.iter().any(|t| matches!(t, Target::Plugin(_, 0, k) if k != "0")));
        // 打てない値 (自動化できない「1」・選択「2」・オン / オフ「3」) は説明の行に。文字「4」・隠した「9」は出さない
        let locked = notes.iter().find(|n| *n.0 == Source::Plugin(true, 0)).expect("打てない値の行");
        assert!(locked.1.contains("3 個"), "{}", locked.1);
        assert!(locked.2.contains("値1") && locked.2.contains("自動化") && locked.2.contains("値2") && locked.2.contains("段階") && !locked.2.contains("値4") && !locked.2.contains("値9"), "{}", locked.2);
        assert!(notes.iter().any(|n| *n.0 == Source::Plugin(true, 1) && n.1.contains("一覧にありません")));
        // 値と見せ方: インスペクターと同じ PluginEffect::values_at の値。VST3 は 0〜1 のまま
        let t = Target::Plugin(true, 0, "0".into());
        assert!((t.value_at(clip, 2.0) - clip.audio_plugins[0].values_at(2.0)["0"]).abs() < 1e-12);
        assert_eq!(t.label(clip), "値0");
        assert_eq!(t.format(clip, 0.5), "0.5");
        assert_eq!(t.limit(clip, 1.7), 1.0);
        assert!((t.speed_at(clip, 2.0) - 0.25).abs() < 1e-9);
        assert_eq!(t.source(), Source::Plugin(true, 0));
    }
}

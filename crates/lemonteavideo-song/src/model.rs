//! 曲のデータ。
//!
//! - 時刻は拍（`Tick`）。音声のクリップの中の位置と長さだけは秒
//! - トラック・クリップ・音符の並びは `Arc` で持つ。写しは軽く、変えたものだけが新しくなる（取り消しの段・再生のエンジンと、同じものを指す）
//! - 知らない項目は `extra` に残して、そのまま書き戻す

use crate::slicer::{Screen, Slicer, Video};
use crate::theory::{Chord, Tonality};
use crate::time::{Meter, TICKS, Tempo, Tick, TimeMap};
use lemonteavideo_core::PluginEffect;
pub use lemonteavideo_core::{AraData, AraEdit};
use lemonteavideo_core::project::Fingerprint;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub type Extra = Map<String, Value>;

fn yes() -> bool {
    true
}
fn is_true(v: &bool) -> bool {
    *v
}
fn no(v: &bool) -> bool {
    !*v
}
fn zero(v: &f64) -> bool {
    *v == 0.0
}
fn no_pad(v: &[f64; 2]) -> bool {
    *v == [0.0; 2]
}
fn one() -> f64 {
    1.0
}
fn is_one(v: &f64) -> bool {
    *v == 1.0
}

/// `Arc` の中身を、そのまま書く・読む
mod arc {
    use super::*;
    pub fn serialize<T: Serialize, S: Serializer>(v: &Arc<T>, s: S) -> Result<S::Ok, S::Error> {
        v.as_ref().serialize(s)
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Arc<T>, D::Error> {
        T::deserialize(d).map(Arc::new)
    }
}

pub(crate) mod arcs {
    use super::*;
    pub fn serialize<T: Serialize, S: Serializer>(v: &[Arc<T>], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().map(|x| x.as_ref()))
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Vec<Arc<T>>, D::Error> {
        Ok(Vec::<T>::deserialize(d)?.into_iter().map(Arc::new).collect())
    }
}

mod arc_map {
    use super::*;
    pub fn serialize<T: Serialize, S: Serializer>(v: &BTreeMap<String, Arc<T>>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(v.iter().map(|(k, x)| (k, x.as_ref())))
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Arc<T>>, D::Error> {
        Ok(BTreeMap::<String, T>::deserialize(d)?.into_iter().map(|(k, x)| (k, Arc::new(x))).collect())
    }
}

/// プラグインの設定（何 MB もあることがある。取り消しの段ごとに写さないように、共有する）
mod arc_plugin {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Arc<PluginEffect>, s: S) -> Result<S::Ok, S::Error> {
        PluginEffect::serialize(v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<PluginEffect>, D::Error> {
        Ok(Arc::new(PluginEffect::deserialize(d)?))
    }
}

mod arc_slicer {
    use super::*;
    pub fn serialize<S: Serializer>(v: &Arc<Slicer>, s: S) -> Result<S::Ok, S::Error> {
        Slicer::serialize(v, s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<Slicer>, D::Error> {
        Ok(Arc::new(Slicer::deserialize(d)?))
    }
}

pub(crate) mod arc_opt {
    use super::*;
    pub fn serialize<T: Serialize, S: Serializer>(v: &Option<Arc<T>>, s: S) -> Result<S::Ok, S::Error> {
        v.as_deref().serialize(s)
    }
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<Arc<T>>, D::Error> {
        Ok(Option::<T>::deserialize(d)?.map(Arc::new))
    }
}

// ---------------------------------------------------------------------------
// 曲
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Song {
    #[serde(default)]
    pub name: String,
    /// 次に付ける ID の番号
    #[serde(default)]
    pub next_id: u64,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub tempo: Vec<Tempo>,
    #[serde(default)]
    pub meter: Vec<Meter>,
    /// 調（途中で変えられる）
    #[serde(default)]
    pub keys: Vec<KeyAt>,
    #[serde(default)]
    pub chords: Vec<ChordAt>,
    /// 場面（イントロ・A メロ・サビなど）
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    #[serde(default, with = "arcs")]
    pub media: Vec<Arc<Media>>,
    /// クリップをまるごと読んで編集するプラグイン（ARA2）が、素材を調べた結果など（クリップの編集は `AudioClip::ara`）
    #[serde(default, with = "arcs", skip_serializing_if = "Vec::is_empty")]
    pub ara: Vec<Arc<AraData>>,
    #[serde(default, with = "arcs")]
    pub tracks: Vec<Arc<Track>>,
    #[serde(default, with = "arc")]
    pub master: Arc<Channel>,
    /// マスターのオートメーション
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master_lanes: Vec<Lane>,
    /// 自分だけに聞こえる音（書き出しには入らない）
    #[serde(default)]
    pub cue: Cue,
    /// 書き出すファイルに書く、曲の情報（鍵は `TAGS`）
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tags: BTreeMap<String, String>,
    /// ジャケットの画像
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Picture>,
    /// 画面の状態（開いている所・拡大など。音には関係ない）
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub view: Map<String, Value>,
    #[serde(flatten)]
    pub extra: Extra,
    /// この版が知らない項目のうち、`extra` のない小さな型の中にあったもの（`io::Rest`）
    #[serde(skip)]
    pub rest: Arc<crate::io::Rest>,
    /// 開くときに、おかしな値を直した（保存はしない）
    #[serde(skip)]
    pub mended: bool,
}

impl Default for Song {
    fn default() -> Self {
        Song {
            name: String::new(),
            next_id: 1,
            settings: Settings::default(),
            tempo: vec![Tempo { at: 0, bpm: 120.0, ramp: false }],
            meter: vec![Meter::default()],
            keys: vec![KeyAt::default()],
            chords: Vec::new(),
            sections: Vec::new(),
            markers: Vec::new(),
            media: Vec::new(),
            ara: Vec::new(),
            tracks: Vec::new(),
            master: Arc::default(),
            master_lanes: Vec::new(),
            cue: Cue::default(),
            tags: BTreeMap::new(),
            cover: None,
            view: Map::new(),
            extra: Map::new(),
            rest: Arc::default(),
            mended: false,
        }
    }
}

/// 曲の情報の文字の数の上限（UTF-16 で、全部を合わせて）。形式によっては、書き出しのコマンドの中で渡すので、とても長いものは渡せない
pub const TAG_CHARS: usize = 20_000;

/// 曲の情報の項目: 鍵（ffmpeg のメタデータの名前と同じ）と、画面の名前
pub const TAGS: [(&str, &str); 10] = [
    ("title", nt!("曲名")),
    ("artist", nt!("アーティスト")),
    ("album", nt!("アルバム")),
    ("album_artist", nt!("アルバムアーティスト")),
    ("composer", nt!("作曲")),
    ("lyricist", nt!("作詞")),
    ("genre", nt!("ジャンル")),
    ("date", nt!("年")),
    ("track", nt!("トラック番号")),
    ("comment", nt!("コメント")),
];

/// 画像のファイル
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Picture {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_path: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 音声の内部処理: トラック・エフェクト・バス・マスターの間を流れる音の型（動画のタイムラインの同じ設定と、同じ名前）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Processing {
    #[default]
    Float32,
    Float64,
}

impl Processing {
    pub const ALL: [Processing; 2] = [Processing::Float32, Processing::Float64];

    pub fn is_default(&self) -> bool {
        *self == Processing::default()
    }

    pub fn label(self) -> &'static str {
        match self {
            Processing::Float32 => "32-bit float",
            Processing::Float64 => "64-bit float",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    #[serde(default = "rate_48k")]
    pub sample_rate: u32,
    /// 音声の内部処理
    #[serde(default, skip_serializing_if = "Processing::is_default")]
    pub audio_processing: Processing,
    /// 曲の終わり。None なら、最後の音まで
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Tick>,
    /// 終わりのあとに残す余韻（秒）
    #[serde(default = "tail_2")]
    pub tail: f64,
    /// 基準の高さ（A4 の Hz）
    #[serde(default = "a440")]
    pub tuning: f64,
    /// スライサーの映像の、画面の使い方
    #[serde(default, skip_serializing_if = "Screen::is_default")]
    pub screen: Screen,
    #[serde(flatten)]
    pub extra: Extra,
}

fn rate_48k() -> u32 {
    48000
}
fn tail_2() -> f64 {
    2.0
}
fn a440() -> f64 {
    440.0
}

impl Default for Settings {
    fn default() -> Self {
        Settings { sample_rate: 48000, audio_processing: Processing::default(), end: None, tail: 2.0, tuning: 440.0, screen: Screen::default(), extra: Map::new() }
    }
}

/// 調と、始まる所
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct KeyAt {
    #[serde(default)]
    pub at: Tick,
    #[serde(flatten)]
    pub key: Tonality,
}

/// コードと、鳴る範囲
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChordAt {
    pub at: Tick,
    pub len: Tick,
    pub chord: Chord,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    Intro,
    #[default]
    Verse,
    PreChorus,
    Chorus,
    Bridge,
    Solo,
    Break,
    Outro,
}

impl SectionKind {
    pub const ALL: [SectionKind; 8] = [SectionKind::Intro, SectionKind::Verse, SectionKind::PreChorus, SectionKind::Chorus, SectionKind::Bridge, SectionKind::Solo, SectionKind::Break, SectionKind::Outro];

    pub fn label(self) -> &'static str {
        match self {
            SectionKind::Intro => tr!("イントロ"),
            SectionKind::Verse => tr!("A メロ"),
            SectionKind::PreChorus => tr!("B メロ"),
            SectionKind::Chorus => tr!("サビ"),
            SectionKind::Bridge => tr!("C メロ"),
            SectionKind::Solo => tr!("間奏"),
            SectionKind::Break => tr!("落ちサビ"),
            SectionKind::Outro => tr!("アウトロ"),
        }
    }
}

/// 場面（始まりから、次の場面まで）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub at: Tick,
    pub kind: SectionKind,
    /// 自分で付けた名前（空なら種類の名前）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

impl Section {
    pub fn label(&self) -> &str {
        if self.name.is_empty() { self.kind.label() } else { &self.name }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub at: Tick,
    #[serde(default)]
    pub name: String,
}

/// 音声のファイル
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Media {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    /// 長さ（秒）・サンプリングレート・チャンネル数・コーデック（調べたもの）
    #[serde(default)]
    pub secs: f64,
    #[serde(default)]
    pub rate: u32,
    #[serde(default)]
    pub channels: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
    /// 動画のファイルなら、映像の大きさと速さ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<Video>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Media {
    pub fn name(&self) -> &str {
        self.path.rsplit(['/', '\\']).next().unwrap_or(&self.path)
    }
}

// ---------------------------------------------------------------------------
// トラックとミキサー
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    /// 音符（音源で鳴らす）
    #[default]
    Notes,
    /// 音声
    Audio,
    /// まとめる・エフェクトを共有するもの
    Bus,
}

impl TrackKind {
    pub fn label(self) -> &'static str {
        match self {
            TrackKind::Notes => tr!("音符のトラック"),
            TrackKind::Audio => tr!("音声のトラック"),
            TrackKind::Bus => tr!("バス"),
        }
    }
}

/// トラックに録るときのマイク（入力の機器）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Mic {
    /// 機器の ID（空なら、OS の既定のデバイス）。PC ごとに違うので、なければ同じ名前のものを使う
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// このチャンネルだけを録る（0 から）。None なら全部
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<u16>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Track {
    /// 足すときに付け直すので、AI からの命令などでは省ける
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: TrackKind,
    /// 色（"#RRGGBB"。空なら並びの順の色）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// 音源（音符のトラック）
    #[serde(default, skip_serializing_if = "Source::is_none")]
    pub source: Source,
    #[serde(default, with = "arcs", skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Arc<Clip>>,
    #[serde(default)]
    pub channel: Channel,
    /// オートメーション
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lanes: Vec<Lane>,
    /// クリップを、拍でなく時刻（秒）に固定する（テンポを変えても動かない）
    #[serde(default, skip_serializing_if = "no")]
    pub fixed: bool,
    /// 伴奏の自動作成で作ったトラックのパート（作り直すときに、同じトラックを使う）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub part: String,
    /// 録音に使うマイク（音声のトラック）。None なら、録音の設定で選んだもの
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic: Option<Mic>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Track {
    /// ドラムの音源か（鍵の名前の代わりに楽器の名前を出す・調やコードで音を変えない）
    pub fn is_drums(&self) -> bool {
        match &self.source {
            Source::Gm { drums, .. } | Source::File { drums, .. } => *drums,
            Source::Synth { preset, .. } => preset.starts_with("drums"),
            Source::Slicer { slicer } => slicer.is_kit(),
            _ => self.extra.get("drums").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    pub fn clip(&self, id: &str) -> Option<&Arc<Clip>> {
        self.clips.iter().find(|c| c.id == id)
    }
}

/// 音源
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Source {
    #[default]
    None,
    /// GM の音色。鳴らすのは、環境設定で選んだ SoundFont（なければ OS の音源のデータ）
    Gm {
        #[serde(default)]
        program: u8,
        #[serde(default, skip_serializing_if = "zero16")]
        bank: u16,
        #[serde(default, skip_serializing_if = "no")]
        drums: bool,
    },
    /// サンプラーのファイル（SoundFont・SFZ など）
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relative_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        home_path: Option<String>,
        #[serde(default, skip_serializing_if = "zero16")]
        bank: u16,
        #[serde(default, skip_serializing_if = "zero16")]
        program: u16,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        #[serde(default, skip_serializing_if = "no")]
        drums: bool,
        /// 鳴らし方の調整（まだ使っていない。値の名前を決めるときまで、読んで書き戻すだけ）
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        values: BTreeMap<String, f64>,
    },
    /// 内蔵の音源（`lemonteavideo-sound` の `synth`）
    Synth {
        preset: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        values: BTreeMap<String, f64>,
    },
    /// VST3・CLAP の音源
    Plugin {
        #[serde(with = "arc_plugin")]
        plugin: Arc<PluginEffect>,
    },
    /// 動画・音声を切り分けて、鍵に割り当てたもの
    Slicer {
        #[serde(with = "arc_slicer")]
        slicer: Arc<Slicer>,
    },
}

fn zero16(v: &u16) -> bool {
    *v == 0
}

impl Source {
    /// つまみの並びが同じか（オートメーションを引き継げるか）
    pub fn same_knobs(&self, other: &Source) -> bool {
        match (self, other) {
            (Source::Plugin { plugin: a }, Source::Plugin { plugin: b }) => a.id == b.id,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }

    pub fn is_none(&self) -> bool {
        *self == Source::None
    }
}

/// ミキサーの 1 列
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Channel {
    #[serde(default, skip_serializing_if = "zero")]
    pub gain_db: f64,
    /// -100（左）〜 100（右）
    #[serde(default, skip_serializing_if = "zero")]
    pub pan: f64,
    /// ステレオの広がり（1 = そのまま、0 = モノラル）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub width: f64,
    #[serde(default, skip_serializing_if = "no")]
    pub mute: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub solo: bool,
    /// 波形を上下逆に（位相の反転）
    #[serde(default, skip_serializing_if = "no")]
    pub invert: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inserts: Vec<Insert>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<Send>,
    /// 出力先のバス（None ならマスター）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// 自分だけに流す（マスターと書き出しには入れない。ガイドメロディーなど）
    #[serde(default, skip_serializing_if = "no")]
    pub cue: bool,
    #[serde(flatten)]
    pub extra: Extra,
}

impl Default for Channel {
    fn default() -> Self {
        Channel { gain_db: 0.0, pan: 0.0, width: 1.0, mute: false, solo: false, invert: false, inserts: Vec::new(), sends: Vec::new(), output: None, cue: false, extra: Map::new() }
    }
}

/// インサートのエフェクト
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(try_from = "RawInsert", into = "RawInsert")]
pub struct Insert {
    /// トラックの中で重ならない番号（オートメーションの相手）
    pub id: u32,
    pub on: bool,
    pub fx: Fx,
    /// プラグインに、クリップの音声をまるごと渡す（ARA2。音声のトラックだけ。1 つだけで、いつも先頭）
    pub ara: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fx {
    /// 内蔵のエフェクト（`lemonteavideo-sound` の `fx`）
    Builtin { kind: String, values: BTreeMap<String, f64> },
    Plugin(Arc<PluginEffect>),
}

#[derive(Serialize, Deserialize)]
struct RawInsert {
    #[serde(default)]
    id: u32,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    on: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    values: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin: Option<Box<PluginEffect>>,
    #[serde(default, skip_serializing_if = "no")]
    ara: bool,
}

impl TryFrom<RawInsert> for Insert {
    type Error = String;
    fn try_from(r: RawInsert) -> Result<Self, String> {
        let fx = match (r.plugin, r.kind) {
            (Some(p), _) => Fx::Plugin(p.into()),
            (None, Some(kind)) => Fx::Builtin { kind, values: r.values },
            _ => return Err(tr!("エフェクトの kind か plugin がありません").into()),
        };
        Ok(Insert { id: r.id, on: r.on, ara: r.ara && matches!(fx, Fx::Plugin(_)), fx })
    }
}

impl From<Insert> for RawInsert {
    fn from(i: Insert) -> Self {
        let (kind, values, plugin) = match i.fx {
            Fx::Builtin { kind, values } => (Some(kind), values, None),
            Fx::Plugin(p) => (None, BTreeMap::new(), Some(Box::new(Arc::unwrap_or_clone(p)))),
        };
        RawInsert { id: i.id, on: i.on, kind, values, plugin, ara: i.ara }
    }
}

/// センド（音の一部を、別のバスにも送る）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Send {
    /// 送り先のバス
    pub to: String,
    #[serde(default)]
    pub gain_db: f64,
    /// 音量のつまみの前から送る
    #[serde(default, skip_serializing_if = "no")]
    pub pre: bool,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
}

/// オートメーションの 1 本
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lane {
    /// 動かす値: gain・pan・mute・send:<センドの番号>・fx:<エフェクトの番号>:<値>・source:<値>
    pub param: String,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub on: bool,
    #[serde(default)]
    pub points: Vec<Point>,
}

/// 値の動きの点。`[時刻, 値]`、`[時刻, 値, "hold"]`、`[時刻, 値, 曲がり]`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub at: Tick,
    pub value: f64,
    pub shape: Shape,
}

/// 点から、次の点までの変わり方
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Shape {
    #[default]
    Line,
    /// 次の点まで変わらない
    Hold,
    /// 曲がり（-1 = 早く変わる 〜 1 = 遅く変わる）
    Curve(f32),
}

impl Point {
    pub fn new(at: Tick, value: f64) -> Point {
        Point { at, value, shape: Shape::Line }
    }
}

impl Serialize for Point {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.shape {
            Shape::Line => (self.at, self.value).serialize(s),
            Shape::Hold => (self.at, self.value, "hold").serialize(s),
            Shape::Curve(c) => (self.at, self.value, c).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = Vec::<Value>::deserialize(d)?;
        let num = |i: usize| v.get(i).and_then(Value::as_f64).ok_or_else(|| D::Error::custom(tr!("点は [時刻, 値] の形です")));
        let shape = match v.get(2) {
            Some(Value::String(s)) if s == "hold" => Shape::Hold,
            Some(x) => x.as_f64().filter(|c| *c != 0.0).map_or(Shape::Line, |c| Shape::Curve(c.clamp(-1.0, 1.0) as f32)),
            None => Shape::Line,
        };
        Ok(Point { at: num(0)?.round() as Tick, value: num(1)?, shape })
    }
}

/// フェーダーの目盛り: (位置, dB)
const TAPER: [(f64, f64); 8] = [(0.0, crate::edit::MIN_DB), (0.02, -72.0), (0.12, -48.0), (0.28, -30.0), (0.46, -18.0), (0.62, -9.0), (0.78, 0.0), (1.0, 12.0)];

/// 音量（dB）→ フェーダーの位置（0〜1）
pub fn db_place(v: f64) -> f64 {
    let i = TAPER.partition_point(|x| x.1 <= v).clamp(1, TAPER.len() - 1);
    let (a, b) = (TAPER[i - 1], TAPER[i]);
    (a.0 + (v - a.1) / (b.1 - a.1) * (b.0 - a.0)).clamp(0.0, 1.0)
}

/// フェーダーの位置 → 音量（dB）
pub fn place_db(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let i = TAPER.partition_point(|x| x.0 <= t).clamp(1, TAPER.len() - 1);
    let (a, b) = (TAPER[i - 1], TAPER[i]);
    if t <= 0.0 { crate::edit::MIN_DB } else { a.1 + (t - a.0) / (b.0 - a.0) * (b.1 - a.1) }
}

/// 音量の動き（dB の点）の、`t` での値。点と点の間は、フェーダーを同じ速さで動かしたときの値（dB のまま結ぶと、消えていく音が、すぐに聞こえなくなる）
pub fn gain_at(points: &[Point], t: f64) -> Option<f64> {
    knob_at(points, t, db_place, place_db)
}

/// つまみの動きの、`t` での値。点と点の間は、つまみ（`place` = 値 → 位置、`value` = 位置 → 値）を同じ速さで回したときの値
pub fn knob_at(points: &[Point], t: f64, place: impl Fn(f64) -> f64, value: impl Fn(f64) -> f64) -> Option<f64> {
    let i = points.partition_point(|p| p.at as f64 <= t);
    let (Some(a), Some(b)) = (points.get(i.wrapping_sub(1)), points.get(i)) else { return value_at(points, t) };
    if a.shape == Shape::Hold || a.value == b.value || t <= a.at as f64 {
        return Some(a.value);
    }
    let on = |p: &Point| Point { value: place(p.value), ..*p };
    value_at(&[on(a), on(b)], t).map(value)
}

/// 点の並び（時刻の順）の、`t` での値。点がなければ None
pub fn value_at(points: &[Point], t: f64) -> Option<f64> {
    let i = points.partition_point(|p| p.at as f64 <= t);
    let Some(a) = points.get(i.wrapping_sub(1)) else { return points.first().map(|p| p.value) };
    let Some(b) = points.get(i) else { return Some(a.value) };
    let x = (t - a.at as f64) / (b.at - a.at).max(1) as f64;
    let x = match a.shape {
        Shape::Line => x,
        Shape::Hold => return Some(a.value),
        Shape::Curve(c) => x.powf(2f64.powf(c as f64 * 3.0)),
    };
    Some(a.value + (b.value - a.value) * x)
}

/// 値の動きを、`at` で 2 つに分ける（後ろは、`at` を 0 にして数える）。切り口の値と、そのあとの動きは、元のまま
pub fn cut_points(p: &[Point], at: Tick) -> (Vec<Point>, Vec<Point>) {
    let i = p.partition_point(|x| x.at < at);
    let mut a = p[..i].to_vec();
    let mut b: Vec<Point> = p[i..].iter().map(|x| Point { at: x.at - at, ..*x }).collect();
    let Some(last) = a.last_mut() else { return (a, b) };
    let x = *last;
    let next = p.get(i).copied();
    let bare = next.is_none_or(|y| y.at > at);
    match next {
        Some(y) if x.shape != Shape::Hold => {
            let v = value_at(p, at as f64).unwrap_or(x.value);
            a.push(Point { at, value: v, shape: Shape::Hold });
            let shape = match x.shape {
                // 曲がりの残りの半分の所を通る、同じ種類の曲がりに
                Shape::Curve(c) if bare => {
                    let k = 2f64.powf(c as f64 * 3.0);
                    let u = (at - x.at) as f64 / (y.at - x.at) as f64;
                    let half = ((0.5 + u / 2.0).powf(k) - u.powf(k)) / (1.0 - u.powf(k));
                    let c = (half.clamp(1e-3, 0.999).ln() / 0.5f64.ln()).log2() / 3.0;
                    Shape::Curve(c.clamp(-1.0, 1.0) as f32)
                }
                s => s,
            };
            if bare {
                b.insert(0, Point { at: 0, value: v, shape });
            }
        }
        _ => {
            last.shape = Shape::Hold;
            if bare {
                b.insert(0, Point { at: 0, value: x.value, shape: Shape::Hold });
            }
        }
    }
    (a, b)
}

/// 自分だけに聞こえる音
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Cue {
    /// 自分だけの音全体の音量
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default)]
    pub click: Click,
}

impl Default for Cue {
    fn default() -> Self {
        Cue { gain_db: 0.0, click: Click::default() }
    }
}

/// メトロノーム
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Click {
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub gain_db: f64,
    /// 小節の頭を高い音に
    #[serde(default = "yes")]
    pub accent: bool,
    /// 録音の前に数える小節
    #[serde(default = "count_1")]
    pub count_in: u8,
    /// 1 拍をいくつに分けて鳴らすか
    #[serde(default = "count_1")]
    pub divide: u8,
}

fn count_1() -> u8 {
    1
}

impl Default for Click {
    fn default() -> Self {
        Click { on: false, gain_db: -6.0, accent: true, count_in: 1, divide: 1 }
    }
}

// ---------------------------------------------------------------------------
// クリップ
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(try_from = "RawClip", into = "RawClip")]
pub struct Clip {
    pub id: String,
    pub at: Tick,
    pub name: String,
    pub color: String,
    pub mute: bool,
    pub body: Body,
    /// 伴奏の自動作成で作ったもの（コードを変えたら作り直せる）
    pub made: Option<Made>,
    pub extra: Extra,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Notes(NotesClip),
    Audio(AudioClip),
}

#[derive(Serialize, Deserialize)]
struct RawClip {
    #[serde(default)]
    id: String,
    at: Tick,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    color: String,
    #[serde(default, skip_serializing_if = "no")]
    mute: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<NotesClip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    audio: Option<AudioClip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<Made>,
    #[serde(flatten)]
    extra: Extra,
}

impl TryFrom<RawClip> for Clip {
    type Error = String;
    fn try_from(r: RawClip) -> Result<Self, String> {
        let body = match (r.notes, r.audio) {
            (Some(n), None) => Body::Notes(n),
            (None, Some(a)) => Body::Audio(a),
            _ => return Err(tf!("クリップ {} には、notes か audio のどちらか 1 つが要ります", r.id)),
        };
        Ok(Clip { id: r.id, at: r.at, name: r.name, color: r.color, mute: r.mute, body, made: r.made, extra: r.extra })
    }
}

impl From<Clip> for RawClip {
    fn from(c: Clip) -> Self {
        let (notes, audio) = match c.body {
            Body::Notes(n) => (Some(n), None),
            Body::Audio(a) => (None, Some(a)),
        };
        RawClip { id: c.id, at: c.at, name: c.name, color: c.color, mute: c.mute, notes, audio, made: c.made, extra: c.extra }
    }
}

/// 自動作成の元（伴奏のスタイル・パート・乱数の種）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub style: String,
    pub part: String,
    #[serde(default)]
    pub seed: u64,
    /// 手で直してある（作り直すときに、消さずに残す）
    #[serde(default, skip_serializing_if = "no")]
    pub edited: bool,
}

/// 音符のクリップ
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct NotesClip {
    pub len: Tick,
    /// くり返す長さ（クリップがこれより長ければ、頭から何度も鳴らす）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle: Option<Tick>,
    #[serde(default, with = "arc")]
    pub list: Arc<Vec<Note>>,
    /// 値の動き: cc1〜cc119・bend（1 = 2 半音。もっと大きく曲げるなら、1 を超える値）・pressure（0〜127）
    #[serde(default, with = "arc_map", skip_serializing_if = "BTreeMap::is_empty")]
    pub controls: BTreeMap<String, Arc<Vec<Point>>>,
    /// これまでに付けた番号のうち、いちばん大きいもの（今ある音符のものより大きいときだけ）。消した音符の番号を、別の音符に使わないように
    #[serde(default, skip_serializing_if = "none")]
    pub top: u32,
}

fn none(n: &u32) -> bool {
    *n == 0
}

/// 音符。保存は `[ID, 始まり, 長さ, 高さ, 強さ]` と、あれば最後に `{そのほか}`
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// クリップの中で重ならない番号
    pub id: u32,
    /// クリップの頭から
    pub at: Tick,
    pub len: Tick,
    /// MIDI の番号（60 = 中央のド）
    pub key: u8,
    /// 強さ（1〜127）
    pub vel: u8,
    pub lyric: Option<Arc<str>>,
    pub mute: bool,
    /// 高さの細かいずらし（セント）
    pub cents: f32,
    pub extra: Option<Box<Extra>>,
}

impl Note {
    pub fn new(at: Tick, len: Tick, key: u8, vel: u8) -> Note {
        Note { id: 0, at, len, key, vel, lyric: None, mute: false, cents: 0.0, extra: None }
    }

    pub fn end(&self) -> Tick {
        self.at + self.len
    }
}

impl Serialize for Note {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = self.extra.as_deref().cloned().unwrap_or_default();
        if let Some(l) = &self.lyric {
            m.insert("lyric".into(), json!(l.as_ref()));
        }
        if self.mute {
            m.insert("mute".into(), json!(true));
        }
        if self.cents != 0.0 {
            m.insert("cents".into(), json!(self.cents));
        }
        let head = (self.id, self.at, self.len, self.key, self.vel);
        if m.is_empty() { head.serialize(s) } else { (head.0, head.1, head.2, head.3, head.4, m).serialize(s) }
    }
}

impl<'de> Deserialize<'de> for Note {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut v = Vec::<Value>::deserialize(d)?;
        let bad = || D::Error::custom(tr!("音符は [ID, 始まり, 長さ, 高さ, 強さ] の形です"));
        let mut m = match v.last() {
            Some(Value::Object(_)) => v.pop().and_then(|x| if let Value::Object(m) = x { Some(m) } else { None }).unwrap_or_default(),
            _ => Map::new(),
        };
        if v.len() != 5 {
            return Err(bad());
        }
        let n = |i: usize| v[i].as_f64().map(|x| x.round() as i64).ok_or_else(bad);
        Ok(Note {
            id: n(0)?.max(0) as u32,
            at: n(1)?,
            len: n(2)?.max(1),
            key: n(3)?.clamp(0, 127) as u8,
            vel: n(4)?.clamp(1, 127) as u8,
            lyric: m.shift_remove("lyric").and_then(|x| x.as_str().map(Arc::from)),
            mute: m.shift_remove("mute").and_then(|x| x.as_bool()).unwrap_or(false),
            cents: m.shift_remove("cents").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
            extra: (!m.is_empty()).then(|| Box::new(m)),
        })
    }
}

/// 音声のクリップの、長さの変え方
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Stretch {
    /// 声・1 つの楽器（1 度に 1 音のもの）
    Voice,
    /// 曲・和音
    #[default]
    Music,
    /// 打楽器（アタックを崩さない）
    Drums,
    /// 音程も一緒に変わる（テープのように）
    Tape,
}

impl Stretch {
    pub const ALL: [Stretch; 4] = [Stretch::Music, Stretch::Voice, Stretch::Drums, Stretch::Tape];

    pub fn label(self) -> &'static str {
        match self {
            Stretch::Voice => tr!("歌・1 つの楽器"),
            Stretch::Music => tr!("曲・和音"),
            Stretch::Drums => tr!("ドラム"),
            Stretch::Tape => tr!("テープ (音程も変わる)"),
        }
    }
}

/// 音声のクリップ
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AudioClip {
    pub media: String,
    /// ファイルの中の音声の番号（None なら最初のもの）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<u32>,
    /// 素材の中の始まり（秒）
    #[serde(default)]
    pub from: f64,
    /// 素材の中の長さ（秒）
    pub secs: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub gain_db: f64,
    /// フェード（秒）
    #[serde(default, skip_serializing_if = "zero")]
    pub fade_in: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub fade_out: f64,
    /// クリップごとに書き出すときに、前後に足す無音（秒）。曲を鳴らすときには使わない
    #[serde(default, skip_serializing_if = "no_pad")]
    pub pad: [f64; 2],
    /// 速さ（1 = そのまま。2 なら半分の長さ）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub speed: f64,
    /// 素材のもともとのテンポ。あれば、曲のテンポに合わせて長さが変わる（`speed` は使わない）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    /// 音程（半音）
    #[serde(default, skip_serializing_if = "zero")]
    pub pitch: f64,
    #[serde(default)]
    pub stretch: Stretch,
    #[serde(default, skip_serializing_if = "no")]
    pub reverse: bool,
    /// 音単位の編集
    #[serde(default, with = "arc_opt", skip_serializing_if = "Option::is_none")]
    pub voice: Option<Arc<Voice>>,
    /// ARA2 のプラグインでの編集
    #[serde(default, with = "arc_opt", skip_serializing_if = "Option::is_none")]
    pub ara: Option<Arc<AraEdit>>,
    /// 同じ所を録ったもの（重ね録り。`takes` の仕組みは `crate::takes`）。1 つだけなら空
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Take>,
    /// 鳴らしているテイク（`takes` の番号。中身は、上の `media`・`from` などに出してある）
    #[serde(default, skip_serializing_if = "first")]
    pub take: usize,
    #[serde(flatten)]
    pub extra: Extra,
}

/// テイク 1 つ。鳴らしていない間の値を持っておく
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Take {
    pub media: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<u32>,
    /// テイクどうしをそろえる基準の時刻が、素材の何秒目か
    pub base: f64,
    /// 曲とそろえるための速さ（録音の機器の時計のずれを直す分）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub speed: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub pitch: f64,
    #[serde(default, with = "arc_opt", skip_serializing_if = "Option::is_none")]
    pub voice: Option<Arc<Voice>>,
    #[serde(default, with = "arc_opt", skip_serializing_if = "Option::is_none")]
    pub ara: Option<Arc<AraEdit>>,
    #[serde(flatten)]
    pub extra: Extra,
}

fn first(v: &usize) -> bool {
    *v == 0
}

impl AudioClip {
    pub fn new(media: &str, from: f64, secs: f64) -> AudioClip {
        AudioClip { media: media.into(), stream: None, from, secs, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0, pad: [0.0; 2], speed: 1.0, bpm: None, pitch: 0.0, stretch: Stretch::Music, reverse: false, voice: None, ara: None, takes: Vec::new(), take: 0, extra: Map::new() }
    }
}

/// 音単位の編集: 調べて分けた音と、変えた値
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Voice {
    pub notes: Vec<VoiceNote>,
    #[serde(flatten)]
    pub extra: Extra,
}

/// 歌などの 1 音。`from`〜`to` は素材の中（秒）、ほかは変えた値
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VoiceNote {
    pub id: u32,
    pub from: f64,
    pub to: f64,
    /// 調べた高さ（MIDI の番号。小数はセント）
    pub found: f64,
    /// 鳴らす高さ
    pub pitch: f64,
    /// 鳴らす始まりと長さ（素材の時刻に対するずれと、長さの倍率）
    #[serde(default, skip_serializing_if = "zero")]
    pub shift: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f64,
    /// ゆっくりした音程の流れ・ビブラートの量（1 = そのまま、0 = まっすぐ）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub drift: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub vibrato: f64,
    /// 声の太さ（フォルマント。半音）
    #[serde(default, skip_serializing_if = "zero")]
    pub formant: f64,
    #[serde(default, skip_serializing_if = "zero")]
    pub gain_db: f64,
    #[serde(default, skip_serializing_if = "no")]
    pub mute: bool,
}

impl VoiceNote {
    /// 何も変えていないか
    pub fn untouched(&self) -> bool {
        self.pitch == self.found && self.shift == 0.0 && self.scale == 1.0 && self.drift == 1.0 && self.vibrato == 1.0 && self.formant == 0.0 && self.gain_db == 0.0 && !self.mute
    }
}

/// ARA2 での、素材の名前（`AraData::source`・`AraEdit::source`）
pub fn ara_source(media: &str, stream: Option<u32>) -> String {
    match stream {
        Some(n) => format!("{media}:{n}"),
        None => media.into(),
    }
}

/// 素材の名前のうち、素材の ID
pub fn ara_media(source: &str) -> &str {
    source.split(':').next().unwrap_or("")
}

impl Clip {
    pub fn notes(at: Tick, len: Tick, list: Vec<Note>) -> Clip {
        let mut n = NotesClip { len, ..Default::default() };
        n.set(list);
        Clip { id: String::new(), at, name: String::new(), color: String::new(), mute: false, body: Body::Notes(n), made: None, extra: Map::new() }
    }

    pub fn audio(at: Tick, a: AudioClip) -> Clip {
        Clip { id: String::new(), at, name: String::new(), color: String::new(), mute: false, body: Body::Audio(a), made: None, extra: Map::new() }
    }

    pub fn as_notes(&self) -> Option<&NotesClip> {
        if let Body::Notes(n) = &self.body { Some(n) } else { None }
    }

    pub fn as_audio(&self) -> Option<&AudioClip> {
        if let Body::Audio(a) = &self.body { Some(a) } else { None }
    }

    /// 終わりの拍
    pub fn end(&self, map: &TimeMap) -> Tick {
        match &self.body {
            Body::Notes(n) => self.at + n.len,
            Body::Audio(a) => match a.bpm {
                Some(b) => self.at + (a.secs * b / 60.0 * TICKS as f64).round() as Tick,
                None => map.tick(map.secs(self.at as f64) + a.secs / a.speed.max(1e-3)).round() as Tick,
            },
        }
        .max(self.at + 1)
    }
}

/// いちばん大きい番号（なければ 0）
fn last_id(list: &[Note]) -> u32 {
    list.iter().map(|n| n.id).filter(|i| *i < crate::limits::TOP_ID).max().unwrap_or(0)
}

impl NotesClip {
    /// 音符を入れ替える（時刻の順に並べ、番号のないものに番号を付ける）
    pub fn set(&mut self, mut list: Vec<Note>) {
        let mut next = self.last_id().max(last_id(&list)) + 1;
        let mut seen = std::collections::HashSet::new();
        for n in &mut list {
            if n.id == 0 || n.id >= crate::limits::TOP_ID || !seen.insert(n.id) {
                n.id = next;
                seen.insert(next);
                next += 1;
            }
            n.len = n.len.max(1);
            n.vel = n.vel.clamp(1, 127);
            n.key = n.key.min(127);
        }
        list.sort_by_key(|n| (n.at, n.key, n.id));
        self.top = if last_id(&list) < next - 1 { next - 1 } else { 0 };
        self.list = Arc::new(list);
    }

    /// これまでに付けた、いちばん大きい番号。新しい音符の番号は、この次から（壊れたファイルの、大きすぎる値は見ない）
    pub fn last_id(&self) -> u32 {
        let top = if self.top < crate::limits::TOP_ID / 2 { self.top } else { 0 };
        top.max(last_id(&self.list))
    }

    /// くり返す長さと、回数（くり返さなければ、クリップの長さと 1）
    fn loops(&self) -> (Tick, Tick) {
        self.cycle.filter(|c| *c > 0 && *c < self.len).map_or((self.len, 1), |c| (c, (self.len + c - 1) / c))
    }

    /// 鳴らす音符（くり返しを広げ、クリップの範囲に切ったもの）: (クリップの頭からの始まり, 長さ, 音符)
    pub fn played(&self) -> impl Iterator<Item = (Tick, Tick, &Note)> {
        self.unrolled().filter(|n| !n.2.mute)
    }

    /// `played` に、「鳴らさない」音符も入れたもの
    pub fn unrolled(&self) -> impl Iterator<Item = (Tick, Tick, &Note)> {
        let (part, times) = self.loops();
        (0..times).flat_map(move |k| {
            let base = k * part;
            self.list.iter().filter(move |n| n.at < part && n.end() > 0).filter_map(move |n| {
                let at = base + n.at.max(0);
                let end = (base + n.end().min(part)).min(self.len);
                (at < self.len && end > at).then_some((at, end - at, n))
            })
        })
    }

    /// 値の動き `p` を、くり返しも広げて、クリップの長さの分だけ
    pub fn moves(&self, p: &[Point]) -> Vec<Point> {
        let (part, times) = self.loops();
        (0..times).flat_map(|k| cut_points(p, part.min(self.len - k * part)).0.into_iter().map(move |x| Point { at: k * part + x.at.max(0), ..x })).collect()
    }

    /// くり返しを、全部書いた形にしたもの
    pub fn flat(&self) -> NotesClip {
        let mut n = NotesClip { cycle: None, ..self.clone() };
        if self.loops().1 > 1 {
            // 番号は、1 回目のものが、元のまま
            n.set(self.unrolled().map(|(at, len, x)| Note { at, len, ..x.clone() }).collect());
            n.controls = self.controls.iter().map(|(k, p)| (k.clone(), Arc::new(self.moves(p)))).collect();
        }
        n
    }
}

impl Song {
    pub fn map(&self) -> TimeMap {
        TimeMap::new(&self.tempo, &self.meter)
    }

    pub fn track(&self, id: &str) -> Option<&Arc<Track>> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn track_index(&self, id: &str) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }

    pub fn media(&self, id: &str) -> Option<&Arc<Media>> {
        self.media.iter().find(|m| m.id == id)
    }

    /// クリップの場所（トラックの番号, クリップの番号）
    pub fn find_clip(&self, id: &str) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(t, x)| x.clips.iter().position(|c| c.id == id).map(|c| (t, c)))
    }

    pub fn clip(&self, id: &str) -> Option<&Arc<Clip>> {
        self.find_clip(id).map(|(t, c)| &self.tracks[t].clips[c])
    }

    pub fn key_at(&self, t: Tick) -> Tonality {
        self.keys.iter().rev().find(|k| k.at <= t).or(self.keys.first()).map(|k| k.key).unwrap_or_default()
    }

    pub fn chord_at(&self, t: Tick) -> Option<Chord> {
        self.chords.iter().find(|c| c.at <= t && t < c.at + c.len).map(|c| c.chord)
    }

    pub fn section_at(&self, t: Tick) -> Option<&Section> {
        self.sections.iter().rev().find(|s| s.at <= t)
    }

    /// 鳴らすトラック（ミュート・ソロ）
    pub fn audible(&self) -> HashSet<String> {
        let solo: Vec<&str> = self.tracks.iter().filter(|t| t.channel.solo).map(|t| t.id.as_str()).collect();
        let to = |t: &Track| -> Vec<String> { t.channel.output.iter().cloned().chain(t.channel.sends.iter().filter(|s| s.on).map(|s| s.to.clone())).filter(|_| !t.channel.cue).collect() };
        let mut on: HashSet<String> = HashSet::new();
        if solo.is_empty() {
            on.extend(self.tracks.iter().map(|t| t.id.clone()));
        } else {
            // ソロのトラックと、その音が通る先
            let mut open: Vec<String> = solo.iter().map(|s| s.to_string()).collect();
            while let Some(id) = open.pop() {
                if on.insert(id.clone())
                    && let Some(t) = self.track(&id)
                {
                    open.extend(to(t));
                }
            }
            // ソロのバスに入ってくる音
            let mut open: Vec<String> = solo.iter().map(|s| s.to_string()).collect();
            while let Some(id) = open.pop() {
                for t in self.tracks.iter().filter(|t| to(t).contains(&id)) {
                    if on.insert(t.id.clone()) {
                        open.push(t.id.clone());
                    }
                }
            }
            // 自分だけの音は、ソロに関係なく聞こえる
            on.extend(self.tracks.iter().filter(|t| t.channel.cue).map(|t| t.id.clone()));
        }
        on.retain(|id| self.track(id).is_some_and(|t| !t.channel.mute));
        on
    }

    /// 最後のクリップの終わり
    pub fn last(&self, map: &TimeMap) -> Tick {
        self.tracks.iter().flat_map(|t| &t.clips).filter(|c| !c.mute).map(|c| c.end(map)).max().unwrap_or(0)
    }

    /// 曲の終わり（決めていなければ、最後のクリップの終わり）
    pub fn end(&self, map: &TimeMap) -> Tick {
        self.settings.end.unwrap_or_else(|| self.last(map))
    }
}

#[cfg(test)]
mod tests {
    /// 音量の動きは、フェーダーの上でまっすぐ。両端はぴったり
    #[test]
    fn gains_move_like_a_fader() {
        let p = [Point::new(0, 0.0), Point::new(1000, crate::edit::MIN_DB), Point { at: 2000, value: -6.0, shape: Shape::Hold }, Point::new(3000, 3.0)];
        let at = |t: f64| gain_at(&p, t).unwrap();
        assert_eq!((at(-5.0), at(0.0), at(1000.0), at(2000.0), at(2999.0), at(9000.0)), (0.0, 0.0, crate::edit::MIN_DB, -6.0, -6.0, 3.0));
        // 半分の所は、フェーダーの半分の位置（dB の半分の -72 ではない）
        assert!((at(500.0) - place_db(db_place(0.0) / 2.0)).abs() < 1e-9 && at(500.0) > -30.0, "{}", at(500.0));
        assert!((db_place(place_db(0.33)) - 0.33).abs() < 1e-9 && gain_at(&[], 1.0).is_none());
    }

    use super::*;

    #[test]
    fn everything_is_kept_through_json() {
        let mut v = json!({
            "name": "曲", "next_id": 9, "settings": { "sample_rate": 96000, "tail": 3.5, "tuning": 442.0, "未来": 1 },
            "tempo": [{ "at": 0, "bpm": 128.5 }, { "at": 3840, "bpm": 90.0, "ramp": true }], "meter": [{ "bar": 0, "num": 3, "den": 4 }],
            "keys": [{ "at": 0, "tonic": 9, "scale": "minor" }], "chords": [{ "at": 0, "len": 7680, "chord": "Am7/G" }],
            "sections": [{ "at": 0, "kind": "chorus" }], "markers": [{ "at": 100, "name": "ここ" }],
            "media": [{ "id": "m1", "path": "D:\\歌.wav", "secs": 12.5, "rate": 44100, "channels": 1, "codec": "pcm_s24le" }],
            "tracks": [
                { "id": "t1", "name": "メロディー", "kind": "notes", "source": { "type": "gm", "program": 73 }, "channel": {
                    "gain_db": -3.0, "pan": -20.0, "inserts": [{ "id": 1, "kind": "eq", "values": { "low": 2.0 } }, { "id": 2, "on": false, "plugin": { "id": "vst3:AA", "name": "リバーブ" } }],
                    "sends": [{ "to": "t3", "gain_db": -12.0, "pre": true }], "cue": true },
                  "lanes": [{ "param": "gain", "points": [[0, -6.0], [3840, 0.0, "hold"], [7680, -3.0, 0.5]] }],
                  "clips": [{ "id": "c1", "at": 0, "name": "A", "notes": { "len": 15360, "cycle": 7680, "list": [[1, 0, 1920, 60, 100], [2, 1920, 1920, 62, 90, { "x": 1, "lyric": "ら", "cents": 12.5 }]], "controls": { "cc1": [[0, 0.0]] } }, "made": { "style": "pop8", "part": "bass", "seed": 3 }, "謎": true }] },
                { "id": "t2", "name": "歌", "kind": "audio", "channel": {}, "clips": [{ "id": "c2", "at": 3840, "audio": { "media": "m1", "from": 1.5, "secs": 4.0, "fade_in": 0.01, "speed": 1.25, "pitch": 2.0, "stretch": "voice",
                    "voice": { "notes": [{ "id": 1, "from": 1.5, "to": 2.0, "found": 60.1, "pitch": 62.0, "vibrato": 0.5 }] } } }] },
                { "id": "t3", "name": "リバーブ", "kind": "bus", "channel": { "output": "t9" } }
            ],
            "master": { "gain_db": -1.0 }, "cue": { "gain_db": -2.0, "click": { "on": true, "gain_db": -6.0, "accent": true, "count_in": 2, "divide": 1 } },
            "この先の版": { "a": [1, 2] }
        });
        // ARA2 のプラグイン
        v["ara"] = json!([{ "archive": "jp.x.1", "source": "m1", "name": "m9", "stamp": "00ff", "data": "eJw=", "先": 1 }, { "archive": "jp.x.1", "data": "eJx=" }]);
        v["tracks"][1]["channel"]["inserts"] = json!([{ "id": 3, "ara": true, "plugin": { "id": "vst3:BB", "name": "音程" } }]);
        let edit = |name: &str| json!({ "archive": "jp.x.1", "source": "m1", "name": name, "data": "eJw=" });
        let audio = &mut v["tracks"][1]["clips"][0]["audio"];
        audio["ara"] = edit("c1");
        audio["takes"] = json!([{ "media": "m1", "base": 0.0 }, { "media": "m1", "base": 2.0, "ara": edit("c2") }]);
        let s: Song = serde_json::from_value(v.clone()).unwrap();
        fn within(a: &Value, b: &Value, at: &str) {
            match (a, b) {
                (Value::Object(x), Value::Object(y)) => x.iter().for_each(|(k, v)| within(v, y.get(k).unwrap_or_else(|| panic!("{at}.{k} がない")), &format!("{at}.{k}"))),
                (Value::Array(x), Value::Array(y)) => {
                    assert_eq!(x.len(), y.len(), "{at}");
                    x.iter().zip(y).enumerate().for_each(|(i, (a, b))| within(a, b, &format!("{at}[{i}]")));
                }
                (Value::Number(x), Value::Number(y)) => assert_eq!(x.as_f64(), y.as_f64(), "{at}"),
                _ => assert_eq!(a, b, "{at}"),
            }
        }
        let back = serde_json::to_value(&s).unwrap();
        // 空の channel などは書かないことがある
        within(&v, &back, "");
        assert_eq!(serde_json::from_value::<Song>(back).unwrap(), s);
        assert!(!s.tracks[0].is_drums() && s.chord_at(100).unwrap().name(false) == "Am7/G" && s.key_at(5).scale == crate::Scale::Minor);
        assert!(serde_json::from_value::<Clip>(json!({ "id": "c", "at": 0 })).is_err());
    }

    #[test]
    fn cycles_repeat_and_stop_at_the_end() {
        let mut n = NotesClip { len: 100, cycle: Some(40), ..Default::default() };
        n.set(vec![Note::new(0, 10, 60, 90), Note::new(30, 30, 62, 90), Note::new(50, 5, 64, 90)]);
        assert_eq!(n.played().map(|(a, l, x)| (a, l, x.key)).collect::<Vec<_>>(), [(0, 10, 60), (30, 10, 62), (40, 10, 60), (70, 10, 62), (80, 10, 60)]);
        assert_eq!(n.list.iter().map(|x| x.id).collect::<Vec<_>>(), [1, 2, 3]);
        // くり返しを書き出しても、鳴らさない音符と、値の動きが残る
        let step = |at, value| Point { at, value, shape: Shape::Hold };
        let mut m = n.clone();
        m.controls.insert("cc64".into(), Arc::new(vec![step(5, 127.0), step(20, 0.0)]));
        m.controls.insert("cc1".into(), Arc::new(vec![Point::new(0, 0.0), Point::new(80, 80.0)]));
        let mut list = m.list.as_ref().clone();
        list[0].mute = true;
        m.set(list);
        let f = m.flat();
        assert_eq!((f.cycle, f.list.len(), f.list.iter().filter(|x| x.mute).count(), f.played().count()), (None, 5, 3, 2));
        assert_eq!(f.controls["cc64"].iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(5, 127.0), (20, 0.0), (45, 127.0), (60, 0.0), (85, 127.0)]);
        assert_eq!(f.controls["cc1"].iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0, 0.0), (40, 40.0), (40, 0.0), (80, 40.0), (80, 0.0), (100, 20.0)]);
        n.cycle = None;
        assert_eq!(n.played().count(), 3);
    }

    #[test]
    fn cutting_a_move_keeps_its_shape() {
        for shape in [Shape::Line, Shape::Curve(0.7), Shape::Curve(-0.6), Shape::Hold] {
            let p = [Point { at: 100, value: 10.0, shape }, Point::new(1100, 90.0), Point::new(1500, 20.0)];
            for at in [50, 100, 300, 600, 1000, 1100, 1300, 1500, 1600] {
                let (a, b) = cut_points(&p, at);
                for t in (100..1700).step_by(10) {
                    let want = value_at(&p, t as f64).unwrap();
                    let got = if t < at { value_at(&a, t as f64) } else { value_at(&b, (t - at) as f64) }.unwrap();
                    assert!((want - got).abs() < 2.0, "{shape:?} {at} {t}: {want} {got}");
                }
                // はじめの点より前では、まだ何も送らない
                assert!(at > 100 || a.is_empty() && b[0].at == 100 - at);
            }
        }
    }

    #[test]
    fn automation_is_read_between_points() {
        let p = [Point::new(0, 0.0), Point { at: 10, value: 10.0, shape: Shape::Hold }, Point { at: 20, value: 20.0, shape: Shape::Curve(1.0) }, Point::new(30, 0.0)];
        assert_eq!([-5.0, 5.0, 15.0, 20.0, 40.0].map(|t| value_at(&p, t).unwrap()), [0.0, 5.0, 10.0, 20.0, 0.0]);
        assert!(value_at(&p, 25.0).unwrap() > 19.0 && value_at(&[], 1.0).is_none());
    }
}

//! プロジェクトのデータモデル（スキーマ v1）。
//!
//! 形式の詳細は `docs/PROJECT_FORMAT.md` を参照。互換性の方針:
//! - 項目を追加するときは `#[serde(default)]` を付け、古いファイルがそのまま読めるようにする。
//! - 意味の変更・削除・改名をするときはスキーマバージョンを上げ、`io.rs` の `MIGRATIONS` に変換を追加する。
//! - 未知の項目は `extra` に保持し、新しいバージョンで作られたファイルを古いアプリで開いて
//!   保存しても情報が消えないようにする。

use crate::vr::Vr;
use crate::time::Rational;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const FORMAT_ID: &str = "lemonteavideo.project";
pub const SCHEMA_VERSION: u32 = 1;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}
fn default_true() -> bool {
    true
}
fn is_true(b: &bool) -> bool {
    *b
}

/// このアプリの版（ワークスペースの version。保存するファイルの `app_version` に書く）
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 新しい版の入手先（新しい版で保存したファイルを開けないときに案内する）
pub const DOWNLOAD_URL: &str = "https://github.com/8KVRC/LemonTeaVideoTool";

/// 不具合の報告先（クラッシュレポートを知らせるときに案内する）
pub const ISSUES_URL: &str = "https://github.com/8KVRC/LemonTeaVideoTool/issues";

/// 版の文字列 "1.2.3" を比べられる形に（足りない桁は 0。数でない所から先は見ない）。読めなければ None
pub fn parse_app_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.trim().split(['.', '-', '+']).map(|x| x.parse::<u64>());
    let major = it.next()?.ok()?;
    let minor = it.next().and_then(Result::ok).unwrap_or(0);
    let patch = it.next().and_then(Result::ok).unwrap_or(0);
    Some((major, minor, patch))
}

/// `file` の版が 1.0.2 より前か（読めなければ true）。1.0.1 までは、動画の VR のメタデータ (`VideoInfo::vr`) を書いていない
pub fn before_vr_marks(file: &str) -> bool {
    parse_app_version(file).is_none_or(|v| v < (1, 0, 2))
}

/// `file` の版がこのアプリ（`APP_VERSION`）より新しいか
pub fn is_newer_app_version(file: &str) -> bool {
    match (parse_app_version(file), parse_app_version(APP_VERSION)) {
        (Some(f), Some(a)) => f > a,
        _ => false,
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Project {
    /// 常に `"lemonteavideo.project"`。ファイル種別の識別用。
    pub format: String,
    pub schema_version: u32,
    /// 保存したアプリのバージョン（情報用。読み込み処理では使わない）。
    #[serde(default)]
    pub written_by: String,
    /// 保存したアプリの版（"1.0.0"。`APP_VERSION`）。この版より新しい版で保存したファイルは開かない（`io::LoadError::NewerApp`）。
    /// 古いファイルにはない（空）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_version: String,
    /// このファイルを開ける一番古いアプリの版（"1.0.0"）。これより古い版のアプリは開かずに入手先を案内する（`io::LoadError::NewerApp`）。
    /// 保存するときは今の版を書く。あとの版は、古い版でも意味を変えずに開けるファイルにもっと古い版を書ける（1.0.0 からこれで比べる）。
    /// ないファイル（1.0.0 より前の版で保存したもの）は `app_version` で比べる
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub min_app_version: String,
    #[serde(default)]
    pub name: String,
    /// 次に払い出す ID の番号。ID は `m1`(media) `s2`(sequence) `c3`(clip) のような短い文字列。
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    pub settings: SequenceSettings,
    #[serde(default)]
    pub media: Vec<Media>,
    /// タイムラインとグループ（マルチカメラを含む）。ファイルでは `timelines`（以前の `sequences` も読む）
    #[serde(default, rename = "timelines", alias = "sequences")]
    pub sequences: Vec<Sequence>,
    /// アニメーション（ベクター。クリップの `source` の `animation` で置く）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<crate::animation::Animation>,
    /// 素材のフォルダ（プロジェクトの中だけの分類。Windows のフォルダとは関係ない）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
    /// 文字起こし結果（素材ごと・素材内の時刻）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transcripts: Vec<Transcript>,
    /// HTML への書き出しの設定（変えたときだけ持つ。1.1.0 から）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<Box<crate::html::HtmlSettings>>,
    /// 「協力者に渡す」で渡したときの記録（渡した ZIP・フォルダのプロジェクトにだけある）。
    /// 「協力依頼者に返す」で、受け取った側が足した素材・プラグイン・フォントを見分けるのに使う
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<Collaboration>,
    /// 使っている LUT（.cube）のファイルの場所: 相対パスと、場所が変わる前の元の場所（`color::LutLocation`）。
    /// 保存のたびに、使っている LUT から作り直す（`io::save`）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lut_files: Vec<crate::color::LutLocation>,
    /// 保存したときの画面の状態（開いているタブ・選んでいるクリップ）。編集の中身には関係ない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewState>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 保存したときの画面の状態。開き直したときに戻す（なくなったタイムライン・クリップは飛ばす）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ViewState {
    /// 開いているタイムライン・グループのタブ（左から）
    #[serde(default)]
    pub open_timelines: Vec<String>,
    /// 前に出しているタブ
    #[serde(default)]
    pub current: String,
    /// `current` で選んでいるクリップ
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_clips: Vec<String>,
    /// タイムライン・グループごとの再生位置（シークバーの位置。ID → 時刻（秒））。先頭（0）のものは書かない。
    /// なくなったタイムラインのものは飛ばす
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub playheads: std::collections::BTreeMap<String, Rational>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 協力者に渡したときに入っていたもの（`crate::collab`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Collaboration {
    /// 渡した素材の ID
    #[serde(default)]
    pub media: Vec<String>,
    /// 使っていた外部プラグインの ID（「形式:プラグインの ID」）
    #[serde(default)]
    pub plugins: Vec<String>,
    /// 使っていたフォント（文字のスタイルの `font`）
    #[serde(default)]
    pub fonts: Vec<String>,
    /// 渡した LUT（.cube）の、渡す前の PC でのパス
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub luts: Vec<String>,
    /// 渡した人も、別の人から受け取っていたときの、その記録（渡した人の PC に戻ってきたら、元の記録に戻す）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<Box<Received>>,
}

/// 受け取ったプロジェクトをさらに別の人に渡したときに取っておく、前の記録（`Collaboration::received`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Received {
    /// 受け取ったときの記録
    #[serde(default)]
    pub record: Collaboration,
    /// 素材の ID → 最初に渡した人の PC での場所（`Media::home_path`）
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub media: std::collections::BTreeMap<String, String>,
    /// 素材の ID → プロキシの、最初に渡した人の PC での場所
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub proxies: std::collections::BTreeMap<String, String>,
    /// LUT のパス → 最初に渡した人の PC での場所
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub luts: std::collections::BTreeMap<String, String>,
}

fn default_next_id() -> u64 {
    1
}

/// 素材のフォルダ。`parent` があればそのフォルダの中（入れ子）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Folder {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SequenceSettings {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    pub sample_rate: u32,
    /// 色空間（書き出しの色情報と、合成時の YUV ⇔ RGB 変換に使う）
    #[serde(default, skip_serializing_if = "ColorSpace::is_default")]
    pub color_space: ColorSpace,
    /// 色差の間引き（4:2:0 / 4:2:2 / 4:4:4）。書き出しの画素形式
    #[serde(default, skip_serializing_if = "Chroma::is_default")]
    pub chroma: Chroma,
    /// 映像のビット深度（素材の読み込みと書き出しの画素形式。8 / 10）
    #[serde(default, skip_serializing_if = "BitDepth::is_default")]
    pub bit_depth: BitDepth,
    /// 色拡張: 映像の内部処理を 32-bit float（RGBA32F）にし、色補正（クリップの `color`）を使えるようにする。
    /// 色補正を使っているクリップがあるあいだはオフにできない（`Project::color_users`）
    #[serde(default, skip_serializing_if = "is_false")]
    pub color_extended: bool,
    /// 色補正の作業の色空間（docs/COLOR_GRADING.md）
    #[serde(default, skip_serializing_if = "crate::color::WorkingSpace::is_default")]
    pub color_working: crate::color::WorkingSpace,
    /// 色の管理をするときの出力の変換（作業の色空間 → タイムライン）
    #[serde(default, skip_serializing_if = "crate::color::OutputTransform::is_default")]
    pub color_output: crate::color::OutputTransform,
    /// HDR のタイムラインで色の管理をするときのピークの明るさ（nits。400〜10000、既定 1000）
    #[serde(default = "default_hdr_peak", skip_serializing_if = "is_default_hdr_peak")]
    pub color_hdr_peak: f64,
    /// HDR (PQ) の書き出しに付けるマスタリングの情報 (ST 2086・MaxCLL / MaxFALL)。None は自動 (Display P3・最大はピーク `color_hdr_peak`・
    /// 最小 0.0001 nits・MaxCLL / MaxFALL は不明)。素材に合わせると素材の情報を写す (`HdrMastering`。A87)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr_mastering: Option<HdrMastering>,
    /// グループのグレード（クリップの `color.group` で指す）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub color_groups: Vec<crate::color::ColorGroup>,
    /// 編集拡張: クリップの値（位置・拡大・回転・不透明度・音量・色補正）にキーフレームを打ち、時間に沿って変えられるようにする。
    /// キーフレームを使っているクリップがあるあいだはオフにできない（`Project::keyframe_users`）
    #[serde(default, skip_serializing_if = "is_false")]
    pub edit_extended: bool,
    /// タイムコードをノンドロップで数える。ドロップフレームが定義されているレート (30/1.001・60/1.001) は
    /// 既定でドロップフレーム (false)、true でノンドロップ。ほかのレートでは使わない (いつもノンドロップ)
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_drop_frame: bool,
    /// VR の動画の種類。書き出した動画に、VR の動画と見分けるためのメタデータを付ける (合成する絵は変えない)
    #[serde(default, skip_serializing_if = "Vr::is_flat")]
    pub vr: Vr,
    /// 立体の VR で、置いた文字・画像・普通の動画とトランジションの飾りに付ける視差の、瞳孔間距離（mm。`VrView::for_eye`）。
    /// 素材を撮った左右のカメラの間隔に合わせると、距離の感じがそろう
    #[serde(default = "vr_ipd_default", skip_serializing_if = "is_vr_ipd_default")]
    pub vr_ipd: f64,
    /// 書き出しの音量の仕上げ（全体のラウドネスとピーク）
    #[serde(default, skip_serializing_if = "MasterLoudness::is_default")]
    pub loudness: MasterLoudness,
    /// 音声の内部処理（ミックス・音量の計算の型、またはビットパーフェクト）
    #[serde(default, skip_serializing_if = "AudioProcessing::is_default")]
    pub audio_processing: AudioProcessing,
    /// ビットパーフェクトで優先する音声ファイル (素材の ID)。ほかの音声とぶつかる (同じ時間に鳴る・形式が違う) とき、
    /// 動画編集がほかの音声のクリップを無効にする。None は自動 (音声ファイルを初めて置いたときに確認する)。ほかの内部処理では使わない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_priority: Option<String>,
    /// 音声のチャンネル（ミックス・プレビュー・書き出しのチャンネルの並び）。ビットパーフェクトでは使わない（素材のまま）
    #[serde(default, skip_serializing_if = "AudioLayout::is_default")]
    pub audio_layout: AudioLayout,
    /// タイムライン全体の音声のプラグインのエフェクト (CLAP・VST3。上から順)。全部のトラックを混ぜた後に掛け、
    /// そのあとに書き出しの音量の仕上げ (`loudness`) を掛ける。キーフレームの時刻はタイムラインの時刻 (トラックの `audio_plugins` と同じ)。
    /// 掛かるのはこのタイムラインを再生・書き出しするときだけ (グループとして使ったときは掛からない)。ビットパーフェクトでは掛からない
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_plugins: Vec<crate::plugin::PluginEffect>,
    /// 知らない項目（新しい版で足した設定）。消さずに書き戻す（docs/PROJECT_FORMAT.md の規則 4。A95）
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// タイムラインの音声のチャンネルの並び（1〜8ch。ffmpeg の標準の並び）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum AudioLayout {
    Mono,
    #[default]
    Stereo,
    #[serde(rename = "2.1")]
    L2_1,
    #[serde(rename = "3.0")]
    L3_0,
    Quad,
    #[serde(rename = "5.0")]
    L5_0,
    #[serde(rename = "5.1")]
    L5_1,
    #[serde(rename = "6.1")]
    L6_1,
    #[serde(rename = "7.1")]
    L7_1,
}

impl AudioLayout {
    pub const ALL: [AudioLayout; 9] =
        [AudioLayout::Mono, AudioLayout::Stereo, AudioLayout::L2_1, AudioLayout::L3_0, AudioLayout::Quad, AudioLayout::L5_0, AudioLayout::L5_1, AudioLayout::L6_1, AudioLayout::L7_1];

    pub fn is_default(&self) -> bool {
        *self == AudioLayout::default()
    }

    /// ffmpeg の並びの名前（`-ch_layout`・`av_channel_layout_from_string` に渡す）
    pub fn ffmpeg_name(&self) -> &'static str {
        match self {
            AudioLayout::Mono => "mono",
            AudioLayout::Stereo => "stereo",
            AudioLayout::L2_1 => "2.1",
            AudioLayout::L3_0 => "3.0",
            AudioLayout::Quad => "quad",
            AudioLayout::L5_0 => "5.0",
            AudioLayout::L5_1 => "5.1",
            AudioLayout::L6_1 => "6.1",
            AudioLayout::L7_1 => "7.1",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            AudioLayout::Mono => tr!("モノラル"),
            AudioLayout::Stereo => tr!("ステレオ"),
            AudioLayout::L2_1 => "2.1",
            AudioLayout::L3_0 => "3.0",
            AudioLayout::Quad => tr!("4.0 (クアッド)"),
            AudioLayout::L5_0 => "5.0",
            AudioLayout::L5_1 => "5.1",
            AudioLayout::L6_1 => "6.1",
            AudioLayout::L7_1 => "7.1",
        }
    }

    /// スピーカーの向き（度。0 = 前、正 = 右、±180 = 後ろ。部屋を上から見た図とパン（`Pan::gains`）に使う）。LFE は None
    pub fn speaker_angle(&self, name: &str) -> Option<f64> {
        let back = match self {
            AudioLayout::Quad => 135.0,
            AudioLayout::L7_1 => 150.0,
            _ => 110.0,
        };
        Some(match name {
            "L" => -30.0,
            "R" => 30.0,
            "C" => 0.0,
            "Lb" => -back,
            "Rb" => back,
            "Ls" => -90.0,
            "Rs" => 90.0,
            "Cb" => 180.0,
            _ => return None,
        })
    }

    /// 後ろ（横）のスピーカーがあるか（パンを部屋の図で前後・左右に置く。なければ左右だけ）
    pub fn is_surround(&self) -> bool {
        self.channel_names().iter().any(|n| self.speaker_angle(n).is_some_and(|a| a.abs() > 60.0))
    }

    /// C のスピーカーがあるか
    pub fn has_center(&self) -> bool {
        *self != AudioLayout::Mono && self.channel_names().contains(&"C")
    }

    /// 各チャンネルの名前（並びの順。画面の表示用）
    pub fn channel_names(&self) -> &'static [&'static str] {
        match self {
            AudioLayout::Mono => &["C"],
            AudioLayout::Stereo => &["L", "R"],
            AudioLayout::L2_1 => &["L", "R", "LFE"],
            AudioLayout::L3_0 => &["L", "R", "C"],
            AudioLayout::Quad => &["L", "R", "Lb", "Rb"],
            AudioLayout::L5_0 => &["L", "R", "C", "Lb", "Rb"],
            AudioLayout::L5_1 => &["L", "R", "C", "LFE", "Lb", "Rb"],
            AudioLayout::L6_1 => &["L", "R", "C", "LFE", "Cb", "Ls", "Rs"],
            AudioLayout::L7_1 => &["L", "R", "C", "LFE", "Lb", "Rb", "Ls", "Rs"],
        }
    }

    pub fn channels(&self) -> usize {
        self.channel_names().len()
    }
}

/// クリップの音声のチャンネルを、タイムラインのチャンネルにどう割り当てるか
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ChannelMap {
    /// 標準の変換（ステレオ → 5.1 は L / R に、5.1 → ステレオは C とサラウンドを -3 dB で L / R に混ぜ LFE は捨てる）
    #[default]
    Auto,
    /// 番号どおり（素材の 1ch 目をタイムラインの 1ch 目に…。余りは捨て、足りない分は無音）
    Direct,
}

impl ChannelMap {
    pub fn is_default(&self) -> bool {
        *self == ChannelMap::default()
    }

    pub fn label(&self) -> &'static str {
        match self {
            ChannelMap::Auto => tr!("自動"),
            ChannelMap::Direct => tr!("そのまま"),
        }
    }
}

/// 音声のクリップのパン（定位）。モノラルの素材と、ほかの素材を 1 本にまとめてから置くときに使う
/// （`Clip::pan`。None なら今まで通り `ChannelMap` で割り当てる）。
/// - 前だけのタイムライン（ステレオ・2.1・3.0）: 左右 `x` だけ。L と R（3.0 は C も）の近い 2 つに等パワーで振り分ける
///   （中央はステレオなら両方 -3 dB。モノラルの素材を自動で置いたときと同じ）
/// - 後ろのスピーカーのあるタイムライン（クアッド・5.0・5.1・6.1・7.1）: 部屋を上から見た四角の中の点（`x`・`y`）。
///   中心から見た向きで近い 2 つのスピーカーに等パワーで振り分け、中心に近いほど全部のスピーカーに広げる。LFE には送らない
/// - `center` がオフなら C を使わない（前の中央は L と R で作る）
/// - モノラルのタイムラインでは効かない。ビットパーフェクトでも効かない（素材の音のまま）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Pan {
    /// 左右（-100 = 左の端、0 = 中央、100 = 右の端）
    #[serde(default)]
    pub x: f64,
    /// 前後（100 = 前の端、0 = 部屋の中心、-100 = 後ろの端）。後ろのスピーカーのあるタイムラインだけで使う
    #[serde(default = "default_hundred")]
    pub y: f64,
    /// 中央 (C) のスピーカーを使う（C のあるタイムライン。セリフは C、効果音は C を使わない、など）
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub center: bool,
}

impl Default for Pan {
    fn default() -> Self {
        Pan { x: 0.0, y: 100.0, center: true }
    }
}

impl Pan {
    /// 値の範囲（`x`・`y` とも）
    pub const RANGE: (f64, f64) = (-100.0, 100.0);

    /// 値が範囲の中か
    pub fn valid(&self) -> bool {
        let ok = |v: f64| v >= Self::RANGE.0 && v <= Self::RANGE.1;
        ok(self.x) && ok(self.y)
    }

    /// タイムラインのチャンネルの並び `layout` の、チャンネルごとのゲイン（線形。2 乗の和が 1。LFE は 0）。
    /// モノラルのタイムラインは [1]
    pub fn gains(&self, layout: AudioLayout) -> Vec<f64> {
        let names = layout.channel_names();
        let mut g = vec![0.0; names.len()];
        if layout == AudioLayout::Mono {
            g[0] = 1.0;
            return g;
        }
        // 使うスピーカー（番号, 向き）
        let spk: Vec<(usize, f64)> = names.iter().enumerate().filter_map(|(i, n)| layout.speaker_angle(n).filter(|_| self.center || *n != "C").map(|a| (i, a))).collect();
        let (x, y) = (self.x.clamp(-100.0, 100.0) / 100.0, self.y.clamp(-100.0, 100.0) / 100.0);
        let surround = layout.is_surround();
        // 向き（度。0 = 前、正 = 右）と、中心からの遠さ（0〜1。前だけのタイムラインは常に 1）
        let (theta, r) = if surround { (x.atan2(y).to_degrees(), x.abs().max(y.abs())) } else { (x * 30.0, 1.0) };
        let pair = pair_gains(&spk, theta, surround);
        let n = spk.len() as f64;
        let mut sum = 0.0;
        for (j, (i, _)) in spk.iter().enumerate() {
            let v = r * pair[j] + (1.0 - r) / n.sqrt();
            g[*i] = v;
            sum += v * v;
        }
        if sum > 0.0 {
            let k = 1.0 / sum.sqrt();
            g.iter_mut().for_each(|v| *v *= k);
        }
        g
    }
}

/// 向き `theta`（度）を、両隣のスピーカーに等パワーで振り分ける（`spk` の並びのゲイン）。
/// `wrap` なら後ろでも隣どうし（部屋を一周）、そうでなければ端のスピーカーより外は端のスピーカーだけ
fn pair_gains(spk: &[(usize, f64)], theta: f64, wrap: bool) -> Vec<f64> {
    let mut g = vec![0.0; spk.len()];
    if spk.is_empty() {
        return g;
    }
    let mut order: Vec<usize> = (0..spk.len()).collect();
    order.sort_by(|a, b| spk[*a].1.total_cmp(&spk[*b].1));
    let ang = |j: usize| spk[order[j]].1;
    let m = order.len();
    if m == 1 {
        g[order[0]] = 1.0;
        return g;
    }
    let split = |g: &mut Vec<f64>, a: usize, b: usize, t: f64| {
        let t = t.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2;
        g[order[a]] += t.cos();
        g[order[b]] += t.sin();
    };
    if !wrap {
        if theta <= ang(0) {
            g[order[0]] = 1.0;
        } else if theta >= ang(m - 1) {
            g[order[m - 1]] = 1.0;
        } else {
            let j = (0..m - 1).find(|&j| theta <= ang(j + 1)).unwrap_or(m - 2);
            split(&mut g, j, j + 1, (theta - ang(j)) / (ang(j + 1) - ang(j)));
        }
        return g;
    }
    // 一周: 最後のスピーカーから最初のスピーカーへは 360 度足して続ける
    for j in 0..m {
        let (a, b) = (ang(j), if j + 1 < m { ang(j + 1) } else { ang(0) + 360.0 });
        let t = if theta >= a { theta } else { theta + 360.0 };
        if t >= a && t <= b {
            split(&mut g, j, (j + 1) % m, if b > a { (t - a) / (b - a) } else { 0.0 });
            return g;
        }
    }
    g[order[0]] = 1.0;
    g
}

/// 音声の内部処理。32-bit / 64-bit float は、素材をその型に変換してからミックス・音量・フェード・ラウドネス・リミッターを
/// その型で計算する。ビットパーフェクトは、可逆の素材のサンプルを変換も加工もせずにそのまま書き出す
/// （同時に鳴る音は 1 つだけ、素材の深度・サンプリングレート・チャンネル数はすべて同じ。`lemonteavideo_render::bitperfect`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioProcessing {
    BitPerfect,
    #[default]
    Float32,
    Float64,
}

impl AudioProcessing {
    pub const ALL: [AudioProcessing; 3] = [AudioProcessing::BitPerfect, AudioProcessing::Float32, AudioProcessing::Float64];

    pub fn is_default(&self) -> bool {
        *self == AudioProcessing::default()
    }

    pub fn label(&self) -> &'static str {
        match self {
            AudioProcessing::BitPerfect => tr!("ビットパーフェクト (作曲者から受け取った WAV を使う MV 制作におすすめ)"),
            AudioProcessing::Float32 => "32-bit float",
            AudioProcessing::Float64 => "64-bit float",
        }
    }
}

/// 書き出しの音量の仕上げ（既定はどちらもオフ）。書き出しでは、ミックスした音全体を測って目標のラウドネスに合わせてから、
/// ピークを超えないようリミッターを掛ける。プレビューはリミッターだけ（全体を測れないため）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct MasterLoudness {
    /// 全体の統合ラウドネスの目標（LUFS）。None なら合わせない
    #[serde(default)]
    pub target_lufs: Option<f64>,
    /// 超えないようにするピーク（dBTP、トゥルーピーク。リミッターはサンプルの間の山を 4 倍のオーバーサンプリングで見積もって下げる）。
    /// None ならリミッターを掛けない（0 dB を超えた分は切れる）。
    /// ラウドネスを揃えたクリップを最初に設定したときに `DEFAULT_PEAK_DB` でオン、最後の 1 つを外したときにオフになる
    /// （`Command::SetClipLoudness`）
    #[serde(default)]
    pub peak_db: Option<f64>,
}

/// 書き出しのピークの既定 (dBTP)
pub const DEFAULT_PEAK_DB: f64 = -1.0;

/// 全体のラウドネスの目標 (`MasterLoudness::target_lufs`) に入れられる範囲 (LUFS)。コマンドの確かめと画面で同じものを使う
pub const TARGET_LUFS_RANGE: std::ops::RangeInclusive<f64> = -70.0..=0.0;

/// ピークを抑える値 (`MasterLoudness::peak_db`) に入れられる範囲 (dBTP)。コマンドの確かめと画面で同じものを使う
pub const PEAK_DB_RANGE: std::ops::RangeInclusive<f64> = -30.0..=0.0;

impl MasterLoudness {
    pub fn is_default(&self) -> bool {
        *self == MasterLoudness::default()
    }
}

impl SequenceSettings {
    /// 1 フレームの長さ（秒）
    pub fn frame_secs(&self) -> f64 {
        1.0 / self.frame_rate.as_f64().max(1e-3)
    }

    /// 文字などの平らな絵を置く枠の大きさ（画素）: VR のタイムラインでは空間に浮かぶ画面（`vr::canvas`。上下の立体では、高さが両目の合計
    /// なので、タイムラインの高さとは違う）、ほかではタイムラインの大きさ。新しい文字の大きさと位置は、この高さに対する割合で決める
    pub fn flat_frame(&self) -> (u32, u32) {
        if self.vr.is_vr() { crate::vr::canvas(self.width, self.height) } else { (self.width, self.height) }
    }

    /// 書き出しに付けるマスタリングの情報 (決めていなければ自動の値。A87)
    pub fn mastering(&self) -> HdrMastering {
        self.hdr_mastering.unwrap_or_else(|| HdrMastering::auto(self.color_hdr_peak))
    }

    /// タイムコードをドロップフレームで数えるか (レートが 30/1.001・60/1.001 で、ノンドロップにしていない)
    pub fn drop_frame(&self) -> bool {
        crate::time::drop_frame_rate(self.frame_rate) && !self.non_drop_frame
    }

    /// 時刻のタイムコード (`HH:MM:SS:FF`、ドロップフレームなら `HH:MM:SS;FF`)
    pub fn timecode(&self, t: Rational) -> String {
        crate::time::timecode(t.to_frames_round(self.frame_rate), self.frame_rate, self.drop_frame())
    }

    /// 「素材に合わせる」: 素材から決まる項目 (解像度・フレームレート・色空間・色差・ビット深度) だけを `src` の値にした設定。
    /// ほかの項目 (色の管理・グループのグレード・音声の処理とチャンネル・拡張機能・ラウドネス) は今の値のまま。
    /// タイムコードのノンドロップは、フレームレートが変わらなければ今のまま、変われば既定 (タイムライン設定の画面と同じ)。
    /// `src` は素材から作った設定 (`lemonteavideo_media::builder::settings_for`)。合わせる所はすべてこれを使う
    pub fn with_source(&self, src: &SequenceSettings) -> SequenceSettings {
        let mut s = Self::source_patch(src).apply(self);
        if s.frame_rate != self.frame_rate {
            s.non_drop_frame = false;
        }
        s
    }

    /// 素材から決まる項目だけの変更 (`with_source`)
    pub fn source_patch(src: &SequenceSettings) -> SequenceSettingsPatch {
        SequenceSettingsPatch {
            width: Some(src.width),
            height: Some(src.height),
            frame_rate: Some(src.frame_rate),
            color_space: Some(src.color_space),
            chroma: Some(src.chroma),
            bit_depth: Some(src.bit_depth),
            hdr_mastering: Some(src.hdr_mastering),
            // メタデータのない素材 (録画ソフトの動画など) では、VR かどうか分からないので、選んだものを残す
            vr: src.vr.is_vr().then_some(src.vr),
            ..Default::default()
        }
    }
}

/// 項目が書いてあれば、null でも Some にして読む（`Option<Option<T>>` の「null にする」と「変えない」を分ける）
pub(crate) fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn vr_ipd_default() -> f64 {
    crate::vr::VrView::IPD_DEFAULT
}

fn is_vr_ipd_default(v: &f64) -> bool {
    *v == vr_ipd_default()
}

/// `SequenceSettings` の項目ごとの変更 (`Command::PatchTimelineSettings`)。None の項目は今の値のまま
macro_rules! settings_patch {
    ($($(#[$m:meta])* $f:ident: $t:ty),* $(,)?) => {
        #[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
        pub struct SequenceSettingsPatch {
            $(
                #[serde(default, skip_serializing_if = "Option::is_none")]
                $(#[$m])*
                pub $f: Option<$t>,
            )*
        }

        impl SequenceSettingsPatch {
            /// `base` に変更を重ねた設定
            pub fn apply(&self, base: &SequenceSettings) -> SequenceSettings {
                // 全項目を挙げて分解する (SequenceSettings に項目を足したら、ここで足し忘れが分かる)
                let SequenceSettings { $($f,)* extra } = base.clone();
                SequenceSettings { $($f: self.$f.clone().unwrap_or($f),)* extra }
            }

            /// `before` → `after` で変わった項目だけの変更 (画面で写しを編集したとき、変えた項目だけを今の設定に重ねる)
            pub fn diff(before: &SequenceSettings, after: &SequenceSettings) -> Self {
                SequenceSettingsPatch { $($f: (before.$f != after.$f).then(|| after.$f.clone())),* }
            }

            /// 何も変えない
            pub fn is_empty(&self) -> bool {
                true $(&& self.$f.is_none())*
            }
        }
    };
}

settings_patch! {
    width: u32,
    height: u32,
    frame_rate: Rational,
    sample_rate: u32,
    color_space: ColorSpace,
    chroma: Chroma,
    bit_depth: BitDepth,
    color_extended: bool,
    color_working: crate::color::WorkingSpace,
    color_output: crate::color::OutputTransform,
    color_hdr_peak: f64,
    // null は「自動に戻す」(項目がないのは「変えない」)
    #[serde(deserialize_with = "present")]
    hdr_mastering: Option<HdrMastering>,
    color_groups: Vec<crate::color::ColorGroup>,
    edit_extended: bool,
    non_drop_frame: bool,
    vr: Vr,
    vr_ipd: f64,
    loudness: MasterLoudness,
    audio_processing: AudioProcessing,
    // null は「自動に戻す」
    #[serde(deserialize_with = "present")]
    audio_priority: Option<String>,
    audio_layout: AudioLayout,
    audio_plugins: Vec<crate::plugin::PluginEffect>,
}

impl SequenceSettings {
    /// 新しいプロジェクトのはじめの設定 (解像度とフレームレートは、版ごとに `edition` で決める)
    pub fn fresh() -> Self {
        SequenceSettings { width: crate::edition::NEW_SIZE.0, height: crate::edition::NEW_SIZE.1, frame_rate: Rational::integer(crate::edition::NEW_FPS), ..Default::default() }
    }
}

impl Default for SequenceSettings {
    fn default() -> Self {
        SequenceSettings {
            width: 3840,
            height: 2160,
            frame_rate: Rational::integer(60),
            sample_rate: 48000,
            color_space: ColorSpace::Bt709,
            chroma: Chroma::Yuv420,
            bit_depth: BitDepth::Eight,
            color_extended: false,
            color_working: Default::default(),
            color_output: Default::default(),
            color_hdr_peak: 1000.0,
            hdr_mastering: None,
            color_groups: Vec::new(),
            edit_extended: false,
            non_drop_frame: false,
            vr: Vr::Flat,
            vr_ipd: vr_ipd_default(),
            loudness: MasterLoudness::default(),
            audio_processing: AudioProcessing::default(),
            audio_priority: None,
            audio_layout: AudioLayout::default(),
            audio_plugins: Vec::new(),
            extra: Map::new(),
        }
    }
}

/// 色差の間引き。4:2:0 は一般的な配信・再生向け、4:2:2 は色の横方向の精細さを残す（業務用カメラの素材・放送や編集の受け渡し）、
/// 4:4:4 は色の精細さをすべて残す（色の再調整用の素材など）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Chroma {
    #[default]
    Yuv420,
    Yuv422,
    Yuv444,
}

impl Chroma {
    pub const ALL: [Chroma; 3] = [Chroma::Yuv420, Chroma::Yuv422, Chroma::Yuv444];

    pub fn is_default(&self) -> bool {
        *self == Chroma::Yuv420
    }

    /// 「4:2:0」など（画面の選択肢用）
    pub fn short(&self) -> &'static str {
        match self {
            Chroma::Yuv420 => "4:2:0",
            Chroma::Yuv422 => "4:2:2",
            Chroma::Yuv444 => "4:4:4",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Chroma::Yuv420 => "YUV 4:2:0",
            Chroma::Yuv422 => "YUV 4:2:2",
            Chroma::Yuv444 => "YUV 4:4:4",
        }
    }

    /// FFmpeg の画素形式（8bit）
    pub fn pix_fmt(&self) -> &'static str {
        match self {
            Chroma::Yuv420 => "yuv420p",
            Chroma::Yuv422 => "yuv422p",
            Chroma::Yuv444 => "yuv444p",
        }
    }

    /// FFmpeg の画素形式（ビット深度つき。10 ビットは yuv420p10le など）
    pub fn pix_fmt_depth(&self, d: BitDepth) -> &'static str {
        match (self, d) {
            (_, BitDepth::Eight) => self.pix_fmt(),
            (Chroma::Yuv420, BitDepth::Ten) => "yuv420p10le",
            (Chroma::Yuv422, BitDepth::Ten) => "yuv422p10le",
            (Chroma::Yuv444, BitDepth::Ten) => "yuv444p10le",
        }
    }

    /// 画素形式の名前から（yuv444p / yuv444p10le / gbrp などは 4:4:4、yuv422p10le / uyvy422 / nv16 / p210le / v210 などは 4:2:2）
    pub fn from_pix_fmt(s: &str) -> Chroma {
        let s = s.to_ascii_lowercase();
        if s.contains("444") || ["gbr", "rgb", "bgr", "vuy", "xv30", "xv36", "xv48", "v30x", "ayuv64"].iter().any(|p| s.starts_with(p)) {
            Chroma::Yuv444
        } else if s.contains("422") || ["nv16", "nv20", "p21", "y21", "v210"].iter().any(|p| s.starts_with(p)) {
            Chroma::Yuv422
        } else {
            Chroma::Yuv420
        }
    }
}

/// 映像のビット深度（素材の読み込みと書き出し）。10 は 10 ビット以上の素材を 10 ビットのまま読み、10 ビットで書き出す
/// （8 ビットの素材は 8 ビットで読む）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum BitDepth {
    #[default]
    #[serde(rename = "8")]
    Eight,
    #[serde(rename = "10")]
    Ten,
}

impl BitDepth {
    pub const ALL: [BitDepth; 2] = [BitDepth::Eight, BitDepth::Ten];

    pub fn is_default(&self) -> bool {
        *self == BitDepth::Eight
    }

    pub fn bits(&self) -> u32 {
        match self {
            BitDepth::Eight => 8,
            BitDepth::Ten => 10,
        }
    }

    /// 「8 bpc」など（画面の選択肢用。色の 1 成分あたりのビット数）
    pub fn label(&self) -> &'static str {
        match self {
            BitDepth::Eight => "8 bpc",
            BitDepth::Ten => "10 bpc",
        }
    }

    pub fn from_bits(b: u32) -> Option<BitDepth> {
        match b {
            8 => Some(BitDepth::Eight),
            10 => Some(BitDepth::Ten),
            _ => None,
        }
    }

    /// 画素形式の名前から（yuv420p10le / p010le / v210 / prores の yuv422p12le などは 10、それ以外は 8）
    pub fn from_pix_fmt(s: &str) -> BitDepth {
        let s = s.to_ascii_lowercase();
        // 末尾の le / be（バイト順）の前の数字がビット数（yuv420p10le・gray12le・x2rgb10le）。rgb48 / rgba64 は 16 ビット
        let digits = s.strip_suffix("le").or_else(|| s.strip_suffix("be")).map(|b| {
            let n: String = b.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
            n.parse::<u32>().ok()
        });
        let deep = match digits {
            Some(Some(n)) => n >= 9,
            _ => false,
        } || ["p010", "p012", "p016", "p210", "p212", "p216", "p410", "p412", "p416", "v210", "y210", "y212", "xv30", "xv36", "v30x", "rgb48", "rgba64", "bgr48", "bgra64"].iter().any(|k| s.starts_with(k));
        if deep { BitDepth::Ten } else { BitDepth::Eight }
    }
}

/// 色補正（1 つのノード）。クリップの映像に掛ける。タイムラインの「色拡張」がオンのときだけ使える。
/// クリップの `color` が主ノード（ノード 1）で、`nodes` が 2 番目以降のノード（docs/COLOR_GRADING.md）。
/// 1 つのノードの中は 光の量（露出・色温度・プリンターライト・白の補正）→ オフセット → コントラスト → 彩度 → リフト / ガンマ / ゲイン →
/// ログの色相環 → トーンカーブ → 色相のカーブ → LUT の順に掛け、キー（クオリファイア × ウィンドウ）と `mix` で元の色と混ぜる。
/// 計算は CPU と GPU の合成で同じ（`grade::Program` / `gpu.wgsl` の `fs_grade` が同じ数の並びを読む）。値はすべて 0（空）で何もしない
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ColorCorrection {
    /// ノードの名前（画面に出すだけ）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// つなぎ方（2 番目以降のノード。主ノードはいつも直列）
    #[serde(default, skip_serializing_if = "crate::color::NodeMode::is_default")]
    pub mode: crate::color::NodeMode,
    /// ノードを止める（掛けない）
    #[serde(default, skip_serializing_if = "is_false")]
    pub off: bool,
    /// 混ぜる割合（0〜100%。既定 100）
    #[serde(default = "crate::color::mix_default", skip_serializing_if = "crate::color::mix_is_default")]
    pub mix: f64,
    /// 露出（段。-4〜+4）。光の量を 2 の累乗で変える
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub exposure: f64,
    /// コントラスト（-100〜+100）。ピボットを中心に広げる / 狭める
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub contrast: f64,
    /// コントラストの中心のずらし（-0.5〜0.5。0 = 標準: タイムラインのままなら 0.5、ACEScct なら 18% の灰色）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub pivot: f64,
    /// コントラストを明るさだけに掛ける（彩度を変えない）
    #[serde(default, skip_serializing_if = "is_false")]
    pub contrast_luma: bool,
    /// 彩度（-100〜+100。-100 で白黒、+100 で 2 倍）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub saturation: f64,
    /// 色温度（-100〜+100。+ で暖かく（赤み）、- で冷たく（青み））
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub temperature: f64,
    /// 色かぶり（-100〜+100。+ でマゼンタ、- で緑）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub tint: f64,
    /// 白の補正: 照明の色温度（ケルビン。0 = 使わない、1700〜25000）。この色の光を白（D65）にする（Bradford の色順応）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub kelvin: f64,
    /// 白の補正の照明の緑 ⇔ マゼンタ（-100〜100。+ は照明が緑に寄っている = 絵をマゼンタへ直す）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub kelvin_tint: f64,
    /// プリンターライト（R・G・B。段。1 段 = 1/12 絞り。-50〜50）
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub printer: [f64; 3],
    /// オフセット（R・G・B に足す。色相環の形）
    #[serde(default, skip_serializing_if = "crate::color::Wheel::is_identity")]
    pub offset: crate::color::Wheel,
    /// リフト / ガンマ / ゲイン（色相環）
    #[serde(default, skip_serializing_if = "crate::color::ColorWheels::is_identity")]
    pub wheels: crate::color::ColorWheels,
    /// ログの色相環（シャドウ / ミッドトーン / ハイライト）
    #[serde(default, skip_serializing_if = "crate::color::LogWheels::is_default")]
    pub log: crate::color::LogWheels,
    /// トーンカーブ（明るさ・R・G・B）
    #[serde(default, skip_serializing_if = "crate::color::ToneCurves::is_identity")]
    pub curves: crate::color::ToneCurves,
    /// 色相・彩度のカーブ
    #[serde(default, skip_serializing_if = "crate::color::HueCurves::is_identity")]
    pub hue_curves: crate::color::HueCurves,
    /// LUT（.cube の 3D LUT と強さ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<crate::color::LutRef>,
    /// クオリファイア（色で選ぶキー）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualifier: Option<crate::color::Qualifier>,
    /// ウィンドウ（画面の上の形。4 つまで）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<crate::color::Window>,
    /// 2 番目以降のノード（主ノードだけが持つ。ノードの中の `nodes`・`input`・`grain` は使わない）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<ColorCorrection>,
    /// 素材の色空間（主ノードだけ）
    #[serde(default, skip_serializing_if = "crate::color::InputSpace::is_default")]
    pub input: crate::color::InputSpace,
    /// フィルムの粒子（仕上げ。主ノードだけ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain: Option<crate::color::Grain>,
    /// グループのグレードの id（タイムラインの `color_groups`。主ノードだけ。空ならなし）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// トーンカーブのキーフレームの形（`Param::Curves` のキーフレームの値はこの番号。主ノードだけ。編集のたびにキーフレームの順に並べ直す）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curve_keys: Vec<crate::color::ToneCurves>,
    /// LUT のファイルのキーフレームのファイル（`Param::LutFile` の値はこの番号。空の文字は LUT なし。主ノードだけ）。
    /// 強さは `lut` の強さ（`Param::LutStrength`）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lut_keys: Vec<String>,
    /// キーフレームの間の途中（`Clip::color_at` が入れる。保存しない）
    #[serde(skip)]
    pub anim: Option<Box<crate::color::ShapeAnim>>,
}

fn default_hdr_peak() -> f64 {
    1000.0
}
fn is_default_hdr_peak(v: &f64) -> bool {
    *v == 1000.0
}

fn is_zero3(v: &[f64; 3]) -> bool {
    v.iter().all(|x| *x == 0.0)
}

impl Default for ColorCorrection {
    fn default() -> Self {
        ColorCorrection {
            label: String::new(),
            mode: Default::default(),
            off: false,
            mix: 100.0,
            exposure: 0.0,
            contrast: 0.0,
            pivot: 0.0,
            contrast_luma: false,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            kelvin: 0.0,
            kelvin_tint: 0.0,
            printer: [0.0; 3],
            offset: Default::default(),
            wheels: Default::default(),
            log: Default::default(),
            curves: Default::default(),
            hue_curves: Default::default(),
            lut: None,
            qualifier: None,
            windows: Vec::new(),
            nodes: Vec::new(),
            input: Default::default(),
            grain: None,
            group: String::new(),
            curve_keys: Vec::new(),
            lut_keys: Vec::new(),
            anim: None,
        }
    }
}

/// 1 つのクリップのノードの数の上限（主ノードを含む）
pub const COLOR_MAX_NODES: usize = 16;

impl ColorCorrection {
    /// 基本補正の各値の範囲（名前、最小、最大）
    pub const RANGES: [(&'static str, f64, f64); 5] = [("exposure", -4.0, 4.0), ("contrast", -100.0, 100.0), ("saturation", -100.0, 100.0), ("temperature", -100.0, 100.0), ("tint", -100.0, 100.0)];

    /// 何もしないか（すべてのノード・色の管理・粒子を含めて）
    pub fn is_identity(&self) -> bool {
        self.node_is_identity() && self.nodes.iter().all(|n| n.node_is_identity()) && self.input.is_default() && self.grain.is_none_or(|g| g.amount == 0.0)
    }

    /// このノードの補正が色を変えないか（止めたノード・混ぜる割合 0 も）
    pub fn node_is_identity(&self) -> bool {
        self.off
            || self.mix == 0.0
            || (self.basic_is_identity()
                && self.kelvin == 0.0
                && is_zero3(&self.printer)
                && self.offset.is_identity()
                && self.wheels.is_identity()
                && self.log.is_identity()
                && self.curves.is_identity()
                && self.hue_curves.is_identity()
                && self.lut.as_ref().is_none_or(|l| l.strength == 0.0)
                && self.anim.is_none())
    }

    /// インスペクターの色補正で見せている値（主ノードの基本補正・色相環・トーンカーブ・LUT）を既定に戻したもの。
    /// カラーのパネルで付けるもの（2 つ目からのノード・クオリファイア・ウィンドウ・ログ・色相のカーブ・色温度 (K)・
    /// 素材の色空間・粒子・グループ・混ぜる割合など）はそのまま
    pub fn reset_primary(&self) -> ColorCorrection {
        let d = ColorCorrection::default();
        ColorCorrection { exposure: d.exposure, contrast: d.contrast, saturation: d.saturation, temperature: d.temperature, tint: d.tint, wheels: d.wheels, curves: d.curves, lut: None, curve_keys: Vec::new(), lut_keys: Vec::new(), anim: None, ..self.clone() }
    }

    /// インスペクターで見せている値（`reset_primary` で戻すもの）がすべて既定か
    pub fn primary_is_identity(&self) -> bool {
        self.basic_is_identity() && self.wheels.is_identity() && self.curves.is_identity() && self.lut.is_none()
    }

    /// 基本補正が何もしないか
    pub fn basic_is_identity(&self) -> bool {
        self.values().iter().all(|v| *v == 0.0)
    }

    /// 基本補正の値
    pub fn values(&self) -> [f64; 5] {
        [self.exposure, self.contrast, self.saturation, self.temperature, self.tint]
    }

    /// 範囲の外の値（名前）
    pub fn out_of_range(&self) -> Option<&'static str> {
        if let Some(n) = self.values().iter().zip(Self::RANGES).find(|(v, (_, lo, hi))| !(**v >= *lo && **v <= *hi)).map(|(_, (n, _, _))| n) {
            return Some(n);
        }
        let r = |v: f64, lo: f64, hi: f64| v >= lo && v <= hi;
        if self.wheels.values().iter().chain(&[self.offset.cb, self.offset.cr, self.offset.luma]).any(|v| !r(*v, -100.0, 100.0)) {
            return Some("wheels");
        }
        let lw = [self.log.shadow, self.log.midtone, self.log.highlight];
        if lw.iter().any(|w| ![w.cb, w.cr, w.luma].iter().all(|v| r(*v, -100.0, 100.0))) || !r(self.log.low, 0.0, 1.0) || !r(self.log.high, 0.0, 1.0) || self.log.low > self.log.high {
            return Some("log");
        }
        if self.lut.as_ref().is_some_and(|l| !r(l.strength, 0.0, 100.0)) {
            return Some("lut.strength");
        }
        if !r(self.pivot, -0.5, 0.5) {
            return Some("pivot");
        }
        if !(self.kelvin == 0.0 || r(self.kelvin, 1700.0, 25000.0)) || !r(self.kelvin_tint, -100.0, 100.0) {
            return Some("kelvin");
        }
        if self.printer.iter().any(|v| !r(*v, -50.0, 50.0)) {
            return Some("printer");
        }
        if !r(self.mix, 0.0, 100.0) {
            return Some("mix");
        }
        if self.grain.is_some_and(|g| !r(g.amount, 0.0, 100.0) || !r(g.size, 1.0, 10.0) || !r(g.color, 0.0, 100.0)) {
            return Some("grain");
        }
        None
    }

    /// 値の確かめ（範囲・カーブの点・LUT のパス・ノード）。問題があれば説明
    pub fn invalid(&self) -> Option<String> {
        if let Some(n) = self.out_of_range() {
            return Some(tf!("色補正の {n} が範囲の外です (exposure は -4〜4、lut.strength・mix は 0〜100、pivot は -0.5〜0.5、kelvin は 0 か 1700〜25000、printer は -50〜50、ほかは -100〜100)"));
        }
        if let Some(e) = self.curves.invalid().or_else(|| self.hue_curves.invalid()) {
            return Some(e);
        }
        if self.lut.as_ref().is_some_and(|l| l.path.trim().is_empty()) {
            return Some(tr!("LUT のファイルを指定してください").into());
        }
        if let Some(e) = self.curve_keys.iter().find_map(|c| c.invalid()) {
            return Some(e);
        }
        if self.curve_keys.len() > crate::keyframe::SHAPE_MAX || self.lut_keys.len() > crate::keyframe::SHAPE_MAX {
            return Some(tf!("トーンカーブ・LUT のファイルのキーフレームは {} 個までです", crate::keyframe::SHAPE_MAX));
        }
        if let Some(e) = self.qualifier.as_ref().and_then(|q| q.invalid()) {
            return Some(e);
        }
        if self.windows.len() > crate::color::WINDOW_MAX {
            return Some(tf!("ウィンドウは 1 つのノードに {} つまでです", crate::color::WINDOW_MAX));
        }
        if let Some(e) = self.windows.iter().find_map(|w| w.invalid()) {
            return Some(e);
        }
        if self.nodes.len() + 1 > COLOR_MAX_NODES {
            return Some(tf!("ノードは {COLOR_MAX_NODES} 個までです"));
        }
        for n in &self.nodes {
            if !n.nodes.is_empty() || !n.input.is_default() || n.grain.is_some() || !n.group.is_empty() || !n.curve_keys.is_empty() || !n.lut_keys.is_empty() {
                return Some(tr!("2 番目以降のノードはノード・素材の色空間・粒子・グループ・キーフレームの形を持てません").into());
            }
            if let Some(e) = n.invalid() {
                return Some(e);
            }
        }
        None
    }

    /// 計算に使うプログラム（タイムラインのまま・表示の設定なし）。LUT はファイルを読む（読めなければ LUT なし。理由は `lut_error`）
    pub fn params(&self) -> std::sync::Arc<crate::grade::Program> {
        crate::grade::program(self, &crate::grade::GradeContext::default())
    }

    /// LUT を読めないときの理由（どれかのノード。キーフレームの LUT のファイルも）
    pub fn lut_error(&self) -> Option<String> {
        let keyed = self.lut_keys.iter().filter(|p| !p.is_empty()).find_map(|p| crate::color::load_lut(std::path::Path::new(p)).err());
        keyed.or_else(|| {
            std::iter::once(self).chain(&self.nodes).filter(|n| !n.off).find_map(|n| {
                let l = n.lut.as_ref()?;
                crate::color::load_lut(std::path::Path::new(&l.path)).err()
            })
        })
    }

    /// 掛ける LUT と強さ（0〜100）。キーフレームの間（`anim`）なら 2 つのファイルを混ぜたもの。なし・読めない・強さ 0 なら None
    pub fn lut_plan(&self) -> Option<(std::sync::Arc<crate::color::Lut3d>, f64)> {
        if let Some(a) = self.anim.as_ref().and_then(|a| a.lut.as_ref()) {
            return a.plan();
        }
        let l = self.lut.as_ref().filter(|l| l.strength > 0.0)?;
        crate::color::load_lut(std::path::Path::new(&l.path)).ok().map(|t| (t, l.strength))
    }

    /// LUT のファイルのパス（このノードと 2 番目以降のノードの `lut`、キーフレームの `lut_keys`）を 1 つずつ渡す
    pub fn lut_paths_mut(&mut self, f: &mut dyn FnMut(&mut String)) {
        if let Some(l) = self.lut.as_mut() {
            f(&mut l.path);
        }
        for p in self.lut_keys.iter_mut().filter(|p| !p.is_empty()) {
            f(p);
        }
        for n in &mut self.nodes {
            n.lut_paths_mut(f);
        }
    }

    /// すべてのノード（主ノード → 2 番目以降）
    pub fn all_nodes(&self) -> impl Iterator<Item = &ColorCorrection> {
        std::iter::once(self).chain(self.nodes.iter())
    }
}

/// クロマキー（映像のクリップの `chroma_key`）: 指定の色に近い所を透明にする。
/// 色の近さは色差（BT.709 の Cb・Cr）の距離で測る（明るさの違い・陰には左右されにくい）。
/// 透明にするだけなので色拡張がオフでも使える。スピル除去（`spill`）は色を変えるので、色拡張がオンのときだけ付けられる。
/// 計算は CPU と GPU の合成で同じ（`KeyParams::apply`、`gpu.wgsl` の `key`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ChromaKey {
    /// 透明にする色（"#RRGGBB"）
    pub color: String,
    /// 許容の幅（0〜100）。大きいほどキーの色から離れた色まで透明にする
    pub tolerance: f64,
    /// 境界のぼかし（0〜100）。透明 → 不透明へ移る色の幅。0 なら境目がくっきり
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub softness: f64,
    /// スピル除去（0〜100）。残った所のキーの色のかぶりを抑える。色を変えるので色拡張がオンのときだけ
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub spill: f64,
}

impl Default for ChromaKey {
    fn default() -> Self {
        ChromaKey { color: ChromaKey::GREEN.into(), tolerance: 30.0, softness: 10.0, spill: 0.0 }
    }
}

/// クロマキーの計算に使う係数（CPU と GPU で同じものを使う）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyParams {
    /// キーの色の色差（Cb, Cr。-0.5〜0.5）
    pub uv: [f32; 2],
    /// これより近い色は透明（色差の距離）
    pub near: f32,
    /// 透明 → 不透明へ移る距離の幅（0 ならくっきり）
    pub soft: f32,
    /// スピル除去の強さ（0〜1）
    pub spill: f32,
}

/// BT.709 の色差（Cb, Cr）と輝度
#[inline(always)]
pub fn bt709_yuv(c: [f32; 3]) -> [f32; 3] {
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    [y, (c[2] - y) / 1.8556, (c[0] - y) / 1.5748]
}

impl ChromaKey {
    /// よく使うキーの色（緑・青のスクリーン）
    pub const GREEN: &'static str = "#00B140";
    pub const BLUE: &'static str = "#0047BB";

    /// キーの色（R, G, B）。読めなければ None
    pub fn rgb(&self) -> Option<[u8; 3]> {
        let h = self.color.strip_prefix('#')?;
        if h.len() != 6 || !h.is_ascii() {
            return None;
        }
        let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some([v(0)?, v(2)?, v(4)?])
    }

    /// 範囲の外の値か色が読めないとき、その名前
    pub fn invalid(&self) -> Option<&'static str> {
        if self.rgb().is_none() {
            return Some("color");
        }
        for (n, v) in [("tolerance", self.tolerance), ("softness", self.softness), ("spill", self.spill)] {
            if !(0.0..=100.0).contains(&v) {
                return Some(n);
            }
        }
        None
    }

    pub fn params(&self) -> KeyParams {
        let [r, g, b] = self.rgb().unwrap_or([0, 177, 64]).map(|v| v as f32 / 255.0);
        let [_, cb, cr] = bt709_yuv([r, g, b]);
        KeyParams { uv: [cb, cr], near: (self.tolerance.clamp(0.0, 100.0) / 100.0 * 0.5) as f32, soft: (self.softness.clamp(0.0, 100.0) / 100.0 * 0.5) as f32, spill: (self.spill.clamp(0.0, 100.0) / 100.0) as f32 }
    }
}

impl KeyParams {
    /// ストレートの RGB（0〜1）に掛ける。残す割合（0〜1。アルファに掛ける）と、スピル除去した色を返す。GPU の `key` と同じ式:
    /// 色差の距離が `near` 以下なら 0、`near + soft` 以上なら 1、その間は直線。スピル除去は、色差のうちキーの色の向きの成分を減らす（明るさは保つ）
    pub fn apply(&self, c: [f32; 3]) -> ([f32; 3], f32) {
        let [y, cb, cr] = bt709_yuv(c);
        let (du, dv) = (cb - self.uv[0], cr - self.uv[1]);
        let d = (du * du + dv * dv).sqrt();
        let k = if self.soft > 0.0 { ((d - self.near) / self.soft).clamp(0.0, 1.0) } else if d > self.near { 1.0 } else { 0.0 };
        if self.spill <= 0.0 {
            return (c, k);
        }
        let len = (self.uv[0] * self.uv[0] + self.uv[1] * self.uv[1]).sqrt();
        if len <= 1e-6 {
            return (c, k);
        }
        let (nx, ny) = (self.uv[0] / len, self.uv[1] / len);
        let s = (cb * nx + cr * ny).max(0.0) * self.spill;
        let (cb, cr) = (cb - nx * s, cr - ny * s);
        let r = y + 1.5748 * cr;
        let b = y + 1.8556 * cb;
        let g = (y - 0.2126 * r - 0.0722 * b) / 0.7152;
        ([r, g, b], k)
    }
}

/// 色空間。SDR は BT.709（HD 以上の標準）、BT.601（SD）。HDR は BT.2020 + PQ / HLG。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorSpace {
    #[default]
    Bt709,
    Bt601,
    /// BT.2020（SDR）
    Bt2020,
    /// BT.2020 + PQ（HDR10）
    Bt2020Pq,
    /// BT.2020 + HLG
    Bt2020Hlg,
}

impl ColorSpace {
    pub fn is_default(&self) -> bool {
        *self == ColorSpace::Bt709
    }

    /// HDR（PQ / HLG）か
    pub fn is_hdr(&self) -> bool {
        matches!(self, ColorSpace::Bt2020Pq | ColorSpace::Bt2020Hlg)
    }

    /// YUV の行列が BT.2020 か
    pub fn is_bt2020(&self) -> bool {
        matches!(self, ColorSpace::Bt2020 | ColorSpace::Bt2020Pq | ColorSpace::Bt2020Hlg)
    }

    /// 画面表示用の名前
    pub fn label(&self) -> &'static str {
        match self {
            ColorSpace::Bt709 => "BT.709 (SDR)",
            ColorSpace::Bt601 => "BT.601 (SD)",
            ColorSpace::Bt2020 => "BT.2020 (SDR)",
            // 書き出しにはマスタリングの情報 (ST 2086・MaxCLL) を付けるが、色空間の名前なので HDR10 とは書かない (A87)
            ColorSpace::Bt2020Pq => "BT.2020 PQ (HDR)",
            ColorSpace::Bt2020Hlg => "BT.2020 HLG (HDR)",
        }
    }

    /// FFmpeg の色情報タグ（-color_primaries / -color_trc / -colorspace の値）
    pub fn ffmpeg_tags(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            ColorSpace::Bt709 => ("bt709", "bt709", "bt709"),
            ColorSpace::Bt601 => ("smpte170m", "smpte170m", "smpte170m"),
            ColorSpace::Bt2020 => ("bt2020", "bt709", "bt2020nc"),
            ColorSpace::Bt2020Pq => ("bt2020", "smpte2084", "bt2020nc"),
            ColorSpace::Bt2020Hlg => ("bt2020", "arib-std-b67", "bt2020nc"),
        }
    }
}

// ---------------------------------------------------------------------------
// メディア
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Media {
    pub id: String,
    /// 保存時点の絶対パス。
    pub path: String,
    /// プロジェクトファイルからの相対パス。プロジェクトごとフォルダを移動した場合はこちらで解決する。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// 別の場所（協力者の PC など）で開いて場所が変わったとき、もとの絶対パスを残す。
    /// 読み込み時はこちらを最優先で探すので、元の PC に戻すと元の場所に戻る。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_path: Option<String>,
    /// ファイルの同一性確認用（再リンク時の照合）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<MediaInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyRef>,
    /// 入れているフォルダ（`Project::folders` の ID。None は一番上）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// 映像の処理（インターレース解除・クロップ・画素の縦横比など。`source::SourceFx`）。None は何もしない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<crate::source::SourceFx>,
    /// VR の映像の種類を手で決めたもの（メタデータのない録画など。`Flat` は「VR ではない」）。None はファイルのメタデータのとおり（`Media::vr_kind`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr: Option<Vr>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Media {
    /// VR の映像の種類: 手で決めたもの、なければファイルのメタデータ（メタデータもなければ、普通の平らな映像）
    pub fn vr_kind(&self) -> Vr {
        self.stream_vr(None)
    }

    /// 映像トラック `stream` の VR の種類（None は素材の映像トラック。`vr_kind`）
    pub fn stream_vr(&self, stream: Option<u32>) -> Vr {
        self.vr.unwrap_or_else(|| match self.other_video_stream(stream) {
            Some(s) => self.video_tracks().into_iter().find(|v| v.stream_index == s).map_or(Vr::Flat, |v| v.vr),
            None => self.info.as_ref().and_then(|i| i.video.as_ref()).map_or(Vr::Flat, |v| v.vr),
        })
    }

    /// 映像の処理（何もしなければ None）
    pub fn source_fx(&self) -> Option<&crate::source::SourceFx> {
        self.fx.as_ref().filter(|f| !f.is_identity())
    }

    /// 映像の処理の印（何もしなければ None。`ProxyRef::source_fx` と比べる）
    pub fn fx_signature(&self) -> Option<String> {
        self.source_fx().and_then(|f| f.signature())
    }

    /// 素材の映像トラック（ファイルの中のストリームの番号。素材の映像の確認で選んだもの・いちばん良いもの）
    pub fn main_video_stream(&self) -> Option<u32> {
        self.info.as_ref()?.video.as_ref().map(|v| v.stream_index)
    }

    /// ファイルのすべての映像トラック（1 本なら `info.video` だけ。タイルとして 1 枚につなぐ設定（`SourceFx::tiles`）でも `info.video` だけ）
    pub fn video_tracks(&self) -> Vec<&VideoInfo> {
        let Some(i) = self.info.as_ref() else { return vec![] };
        if i.video_tracks.len() > 1 && self.fx.as_ref().is_none_or(|f| f.tiles.is_none()) { i.video_tracks.iter().collect() } else { i.video.iter().collect() }
    }

    /// 映像のクリップの `ClipSource::Media::stream_index` が、素材の映像トラック（`main_video_stream`）でない
    /// ファイルの別の映像トラックを指していれば、その番号。素材の映像トラック・None・ない番号なら None
    pub fn other_video_stream(&self, stream: Option<u32>) -> Option<u32> {
        let s = stream?;
        (Some(s) != self.main_video_stream() && self.video_tracks().iter().any(|v| v.stream_index == s)).then_some(s)
    }

    /// 映像トラック `stream` の処理: 素材の映像トラックなら `source_fx`、別の映像トラックならファイルの情報どおり（`SourceFx::auto_for`）
    pub fn stream_fx(&self, stream: Option<u32>) -> Option<crate::source::SourceFx> {
        match self.other_video_stream(stream) {
            Some(s) => self.video_tracks().into_iter().find(|v| v.stream_index == s).map(crate::source::SourceFx::auto_for),
            None => self.source_fx().cloned(),
        }
    }

    /// 映像トラック `stream` の出す映像の情報（`video_out` の、映像トラックごとのもの）
    pub fn stream_out(&self, stream: Option<u32>) -> Option<VideoInfo> {
        let Some(s) = self.other_video_stream(stream) else { return self.video_out() };
        let v = self.video_tracks().into_iter().find(|v| v.stream_index == s)?;
        Some(crate::source::SourceFx::auto_for(v).apply_info(v))
    }

    /// タイムラインに置く映像トラック（下に置くものから順）。映像トラックが 2 本以上あって 1 本だけにしていなければ、
    /// ファイルの並びのとおり（映像 1 がいちばん下）。それ以外は `[None]`（素材の映像トラック。映像がなければ空）
    pub fn placed_video_streams(&self) -> Vec<Option<u32>> {
        if self.info.as_ref().is_none_or(|i| i.video.is_none()) {
            return vec![];
        }
        let tracks = self.video_tracks();
        if tracks.len() <= 1 || self.one_video_track() {
            return vec![None];
        }
        tracks.iter().map(|t| Some(t.stream_index)).collect()
    }

    /// 映像トラックが 2 本以上あって、1 本だけ置く設定か（`SourceFx::one_video_track`）
    pub fn one_video_track(&self) -> bool {
        self.video_tracks().len() > 1 && self.fx.as_ref().is_some_and(|f| f.one_video_track)
    }

    /// タイムラインに置く音声（音声ストリームの番号。1 本なら `[None]`、音声がなければ空）。
    /// 映像を 1 本だけ置くときは音声も 1 本: 素材の映像トラックと同じ番組の最初の音声（番組が分からなければファイルの最初の音声）
    pub fn placed_audio_streams(&self) -> Vec<Option<u32>> {
        let Some(i) = self.info.as_ref() else { return vec![] };
        if i.audio.len() <= 1 {
            return i.audio.iter().map(|_| None).collect();
        }
        if self.one_video_track() {
            return vec![Some(self.main_audio_stream().unwrap_or(i.audio[0].stream_index))];
        }
        i.audio.iter().map(|a| Some(a.stream_index)).collect()
    }

    /// 素材の映像トラックと同じ番組の最初の音声（ファイルにある番号だけ。分からなければ None）
    pub fn main_audio_stream(&self) -> Option<u32> {
        let i = self.info.as_ref()?;
        let v = i.video.as_ref()?;
        let prog = i.video_tracks.iter().find(|t| t.stream_index == v.stream_index).map(|t| &t.audio_streams).unwrap_or(&v.audio_streams);
        i.audio.iter().map(|a| a.stream_index).find(|s| prog.contains(s))
    }

    /// インターレースの素材か（ファイルの情報に書かれているもの、または、調べて解除することにしたもの）。画面の「480i」の表記に使う
    pub fn interlaced(&self) -> bool {
        use crate::source::{Deinterlace, Scan};
        let tagged = self.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| matches!(v.scan, Some(Scan::Interlaced(_))));
        tagged || self.source_fx().is_some_and(|fx| matches!(fx.deinterlace, Deinterlace::Quality | Deinterlace::Bob | Deinterlace::Ivtc))
    }

    /// 出す映像の情報（処理をしたあとの大きさ・フレームレート）。元のファイルの情報は `info.video`
    pub fn video_out(&self) -> Option<VideoInfo> {
        let v = self.info.as_ref()?.video.as_ref()?;
        Some(match self.source_fx() {
            Some(fx) => fx.apply_info(v),
            None => v.clone(),
        })
    }

    /// 素材の映像が透過付きか
    pub fn has_alpha(&self) -> bool {
        self.info.as_ref().and_then(|i| i.video.as_ref()).is_some_and(|v| v.alpha.is_some())
    }

    /// プロキシが今の映像の処理で作られたものか（違えば使わない）
    pub fn proxy_matches_fx(&self) -> bool {
        self.proxy.as_ref().is_some_and(|px| crate::source::SourceFx::same_signature(px.source_fx.as_deref(), self.fx_signature().as_deref()))
    }

    /// プロキシを元素材の代わりに使えるか: 今の映像の処理で作ったもので、透過付きの素材なら透明の情報（アルファマット）も入っているもの
    /// （入っていないと、透明な所が黒くなる）。ファイルがあるかは見ない
    pub fn proxy_usable(&self) -> bool {
        self.proxy_matches_fx() && (!self.has_alpha() || self.proxy.as_ref().is_some_and(|px| px.alpha.is_some()))
    }

    /// プロキシのファイル（なければ空）: プロキシと、アルファマットのファイル
    pub fn proxy_files(&self) -> Vec<String> {
        let Some(px) = &self.proxy else { return Vec::new() };
        let matte = (px.alpha == Some(ProxyAlpha::Matte)).then(|| crate::io::alpha_matte_path(std::path::Path::new(&px.path)).to_string_lossy().into_owned());
        [Some(px.path.clone()), matte].into_iter().flatten().collect()
    }

    /// `proxy_usable` で、ファイルもそろっているか（アルファマットのファイルがなければ、透明にできないので使えない）
    pub fn proxy_ready(&self, exists: impl Fn(&str) -> bool) -> bool {
        self.proxy.is_some() && self.proxy_usable() && self.proxy_files().iter().all(|p| exists(p))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub size: u64,
    /// 先頭 1MiB と末尾 1MiB の FNV-1a 64bit（16進）。
    pub sample_hash: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MediaInfo {
    pub duration: Rational,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<AudioInfo>,
    /// 映像トラックが 2 本以上あるファイルの、すべての映像トラック（ファイルの中の並び。`video` もこの中の 1 本）。
    /// 1 本以下なら空（`video` だけ）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_tracks: Vec<VideoInfo>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub stream_index: u32,
    /// 同じ番組の音声（音声ストリームの番号。放送の録画のように番組が何本もあって、映像トラックが 2 本以上のときだけ）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_streams: Vec<u32>,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    #[serde(default)]
    pub pix_fmt: String,
    /// 可変フレームレートの疑いがある場合 true。
    #[serde(default, skip_serializing_if = "is_false")]
    pub vfr_suspected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha: Option<AlphaMode>,
    /// 静止画（PNG / JPEG など）。クリップは任意の長さにでき、どの時刻でも同じ画像を表示する。
    #[serde(default, skip_serializing_if = "is_false")]
    pub still: bool,
    /// 素材の色空間（タグから判断。タグがなければ None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<ColorSpace>,
    /// 走査の方式（ファイルの情報から。分からなければ None）。インターレースかどうかの調べ（`media::interlace`）とは別
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan: Option<crate::source::Scan>,
    /// ファイルに書かれた画素の縦横比（1:1・不明なら None）。そのまま使わず、確認してから `Media::fx` に入れる
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_aspect: Option<Rational>,
    /// HDR のマスタリングの情報 (ファイルに書かれていれば。`HdrMastering`。A87)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<HdrMastering>,
    /// ファイルに付いている、VR の動画のメタデータ
    #[serde(default, skip_serializing_if = "Vr::is_flat")]
    pub vr: Vr,
    /// ファイルに書かれた絵の向き（スマートフォンの縦の写真・動画など）。読み込むときに `Media::fx` に入れる（`Command::AddMedia`）。
    /// 前の版で読み込んだ素材には、書かれていない
    #[serde(default, skip_serializing_if = "crate::source::Turn::is_none")]
    pub turn: crate::source::Turn,
    /// アルファマットと一緒に書き出した本体の、色の持ち方（このアプリの書き出しが付けるメタデータから。1.1.0）: 透過を掛ける前の色か、
    /// 黒い背景に重ねた色。組にするとき、マットの方式を決める（`command::matte_pairs`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<AlphaMode>,
}

impl VideoInfo {
    /// ファイルに書かれた向きのとおりに立てたときの情報（読み込んだときに見える大きさ。`turn`）
    pub fn upright(&self) -> VideoInfo {
        crate::source::SourceFx { turn: self.turn, ..Default::default() }.apply_info(self)
    }
}

/// マスタリングのディスプレイの原色 (ST 2086)
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MasteringPrimaries {
    /// Display P3 (D65)。HDR10 の多くのマスタリングのディスプレイ
    #[default]
    DisplayP3,
    Bt2020,
}

impl MasteringPrimaries {
    pub const ALL: [MasteringPrimaries; 2] = [MasteringPrimaries::DisplayP3, MasteringPrimaries::Bt2020];

    pub fn label(&self) -> &'static str {
        match self {
            MasteringPrimaries::DisplayP3 => "Display P3",
            MasteringPrimaries::Bt2020 => "BT.2020",
        }
    }

    /// 原色と白の xy (G・B・R・白の順。ST 2086 の並び)
    pub fn xy(&self) -> [[f64; 2]; 4] {
        match self {
            MasteringPrimaries::DisplayP3 => [[0.265, 0.690], [0.150, 0.060], [0.680, 0.320], [0.3127, 0.3290]],
            MasteringPrimaries::Bt2020 => [[0.170, 0.797], [0.131, 0.046], [0.708, 0.292], [0.3127, 0.3290]],
        }
    }

    /// xy に近い方 (ファイルから読んだ値を当てはめる)
    pub fn nearest(g: [f64; 2]) -> MasteringPrimaries {
        let d = |p: MasteringPrimaries| {
            let q = p.xy()[0];
            (q[0] - g[0]).powi(2) + (q[1] - g[1]).powi(2)
        };
        if d(MasteringPrimaries::Bt2020) < d(MasteringPrimaries::DisplayP3) { MasteringPrimaries::Bt2020 } else { MasteringPrimaries::DisplayP3 }
    }
}

/// HDR のマスタリングの情報 (SMPTE ST 2086 のマスタリングのディスプレイと、CTA-861.3 の MaxCLL / MaxFALL)。
/// PQ の書き出しに付ける (HDR10 の静的メタデータ)。MaxCLL / MaxFALL の 0 は「不明」 (規格で許される)
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct HdrMastering {
    #[serde(default)]
    pub primaries: MasteringPrimaries,
    /// ディスプレイの最大の明るさ (nits)
    pub max_nits: f64,
    /// ディスプレイの最小の明るさ (nits)
    #[serde(default = "default_min_nits")]
    pub min_nits: f64,
    /// 一番明るい画素の明るさ (nits。0 = 不明)
    #[serde(default)]
    pub max_cll: u32,
    /// フレームの平均の明るさの最大 (nits。0 = 不明)
    #[serde(default)]
    pub max_fall: u32,
}

fn default_min_nits() -> f64 {
    0.0001
}

impl HdrMastering {
    /// 自動の値: Display P3、最大は `peak` nits、最小 0.0001 nits、MaxCLL / MaxFALL は不明
    pub fn auto(peak: f64) -> Self {
        HdrMastering { primaries: MasteringPrimaries::DisplayP3, max_nits: peak, min_nits: default_min_nits(), max_cll: 0, max_fall: 0 }
    }

    /// ffmpeg の書き出しの引数 (`-mastering_display`・`-content_light`。映像の入力側のオプション)。
    /// 色度は 0.00002 単位、明るさは 0.0001 nits 単位。MaxCLL / MaxFALL がどちらも 0 (不明) なら `-content_light` は付けない
    pub fn ffmpeg_args(&self) -> Vec<String> {
        let c = |v: f64| (v / 0.00002).round() as i64;
        let [g, b, r, wp] = self.primaries.xy();
        let max = (self.max_nits.clamp(1.0, 10000.0) * 10000.0).round() as i64;
        let min = (self.min_nits.clamp(0.0, 1000.0) * 10000.0).round() as i64;
        let md = format!("G({},{})B({},{})R({},{})WP({},{})L({max},{min})", c(g[0]), c(g[1]), c(b[0]), c(b[1]), c(r[0]), c(r[1]), c(wp[0]), c(wp[1]));
        let mut a = vec!["-mastering_display".to_string(), md];
        if self.max_cll > 0 || self.max_fall > 0 {
            a.extend(["-content_light".to_string(), format!("{},{}", self.max_cll, self.max_fall)]);
        }
        a
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlphaMode {
    Straight,
    Premultiplied,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AudioInfo {
    pub stream_index: u32,
    pub codec: String,
    pub channels: u32,
    pub sample_rate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProxyRef {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    /// `Media::home_path` と同じ（場所が変わったときのもとの絶対パス）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_path: Option<String>,
    /// `auto`: 規約パス（`Proxies/<名前>_Proxy.mkv`、以前の `.mov`・`.mp4`）から自動検出 / `manual`: ユーザーが指定
    pub origin: ProxyOrigin,
    /// どの映像の処理で作ったか（`Media::fx_signature`。None は処理なし）。素材の処理と違えばプロキシを使わない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_fx: Option<String>,
    /// 透過付きの素材のプロキシの、透明の情報の持ち方（なければ None）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha: Option<ProxyAlpha>,
}

/// 透過付きの素材のプロキシが、透明の情報をどこに持つか
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyAlpha {
    /// 隣のアルファマットのファイル（`<プロキシの名前>.alpha.<拡張子>`。`io::alpha_matte_path`）
    Matte,
    /// プロキシ自身がアルファのある形式（手動で選んだ ProRes 4444 など）
    Embedded,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProxyOrigin {
    Auto,
    Manual,
}

// ---------------------------------------------------------------------------
// シーケンス
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequenceKind {
    /// 通常のタイムライン
    Timeline,
    /// マルチカメラのグループ。アングルごとに映像トラックと音声トラックを組で持つ（音声トラックの `angle` が映像トラックの ID）。
    /// 中身は通常のタイムラインと同じで、開いて移動・分割・トリムで同期を直せる。映像と音声のクリップはリンクしていて、
    /// リンクを外せば音声だけをずらす・切る・音量やフェードを付けられる。組の映像トラックがない音声トラックは「音声だけのアングル」
    /// （外部の録音など）。タイムラインにクリップとして置くと、既定でマルチカメラとして使う。
    Multicam,
    /// グループ（素材やクリップをまとめたもの）。タイムラインに 1 つのクリップとして置き、中身を合成して使う
    Group,
}

impl SequenceKind {
    /// グループ（タイムラインに置く部品）か。タイムラインそのものなら false
    pub fn is_group(self) -> bool {
        matches!(self, SequenceKind::Multicam | SequenceKind::Group)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sequence {
    pub id: String,
    pub name: String,
    pub kind: SequenceKind,
    pub settings: SequenceSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<Track>,
    /// 旧形式のマルチカメラのアングル（読み込み時にトラックへ変換する。保存はしない）
    #[serde(default, rename = "angles", skip_serializing)]
    pub legacy_angles: Vec<LegacyAngle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// ラウドネスを揃える目標（クリップごと）。動画サイトの多くは -14 LUFS、放送は -23 / -24 LUFS。
/// ピークはクリップごとには扱わず、書き出しの最後にまとめて抑える（`SequenceSettings::loudness`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct LoudnessTarget {
    /// 統合ラウドネスの目標（LUFS）
    pub integrated_lufs: f64,
}

/// 旧形式（アングルの一覧で持っていた頃）のマルチカメラのアングル。読み込み時にトラックへ変換する
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LegacyAngle {
    pub id: String,
    pub name: String,
    pub media_id: String,
    pub offset: Rational,
    #[serde(default = "default_true")]
    pub video_enabled: bool,
    #[serde(default)]
    pub audio: AngleAudio,
    #[serde(default)]
    pub resyncs: Vec<LegacyResync>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyResync {
    pub at: Rational,
    pub offset: Rational,
}

/// マルチカメラのアングル（= 映像トラック 1 本と、組の音声トラック。音声だけのアングルは音声トラック 1 本）を
/// 見やすくまとめたもの。保存はしない
#[derive(Clone, Debug, PartialEq)]
pub struct Angle {
    /// アングルの ID（映像トラックの ID。音声だけのアングルは音声トラックの ID）
    pub id: String,
    /// トラックの名前
    pub name: String,
    /// 最初のクリップの素材（素材が 1 つのアングルが普通）
    pub media_id: String,
    /// 最初のクリップの同期位置（ネスト内でその素材の 0 秒が来る時刻）
    pub offset: Rational,
    /// 映像を使うか（トラックのミュートの逆）
    pub video_enabled: bool,
    /// 音声（組の音声トラックの設定。音声トラックがなければ enabled = false）
    pub audio: AngleAudio,
    /// 映像のあるアングルか（音声だけのアングルは false）
    pub has_video: bool,
    /// 組の音声トラック（音声だけのアングルは自分自身）
    pub audio_track: Option<String>,
}

/// アングルのある時刻の中身
#[derive(Clone, Debug, PartialEq)]
pub struct AngleHit {
    pub media_id: String,
    pub stream_index: Option<u32>,
    /// 素材内の時刻
    pub media_time: Rational,
    /// 同期位置（ネスト時刻 = 素材時刻 + offset）
    pub offset: Rational,
    pub clip_id: String,
    pub muted: bool,
    pub gain_db: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AngleAudio {
    /// 音声を「まとめる」場合にミックスへ含めるか
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub gain_db: f64,
    /// 使用する音声ストリーム（`None` なら最初の音声ストリーム）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_index: Option<u32>,
}

impl Default for AngleAudio {
    fn default() -> Self {
        AngleAudio { enabled: true, gain_db: 0.0, stream_index: None }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrackKind {
    Video,
    Audio,
}

impl TrackKind {
    /// 既定のトラック名の接頭辞（"Video " / "Audio "。番号の前に半角スペース）
    pub fn name_prefix(self) -> &'static str {
        match self {
            TrackKind::Video => "Video ",
            TrackKind::Audio => "Audio ",
        }
    }

    /// 既定のトラック名（Video 1, Audio 2 ...）
    pub fn default_name(self, n: usize) -> String {
        format!("{}{n}", self.name_prefix())
    }

    /// 並んだトラックに足す既定の名前: 種類のトラックの数 + 1 から、使われていない番号
    pub fn next_default_name(self, tracks: &[Track]) -> String {
        let mut n = tracks.iter().filter(|t| t.kind == self).count() + 1;
        while tracks.iter().any(|t| t.name == self.default_name(n)) {
            n += 1;
        }
        self.default_name(n)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    pub id: String,
    pub kind: TrackKind,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
    /// トラック全体の音量（dB）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub gain_db: f64,
    /// ロック: このトラックのクリップは選べず、移動・削除・トリム・分割もできない。削除して詰める・隙間を詰めるときも動かさない
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
    /// マルチカメラの音声トラック: 組になる映像トラック（アングル）の ID。None の音声トラックは音声だけのアングル
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<String>,
    /// 旧形式（映像トラックの素材の音声をアングルの音声にしていた頃）の「ミックスに含めない」。読み込み時の変換だけに使う
    #[serde(default, rename = "audio_off", skip_serializing)]
    pub legacy_audio_off: bool,
    /// トラックマット: このトラックを、別トラックの透明度・明るさで切り抜く。
    /// マットとして参照されたトラックそのものは表示されない。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matte: Option<TrackMatte>,
    /// 開始時刻順に並び、互いに重ならない。
    #[serde(default)]
    pub clips: Vec<Clip>,
    /// 外部プラグインの音声のエフェクト（音声トラック。トラックの音を足し合わせたあとに順に掛ける）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_plugins: Vec<crate::plugin::PluginEffect>,
    /// 知らない項目（新しい版で足した項目）。消さずに書き戻す（docs/PROJECT_FORMAT.md の規則 4。A95）
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TrackMatte {
    /// マットに使うビデオトラック
    pub track_id: String,
    pub mode: MatteMode,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatteMode {
    /// マットの不透明な部分だけを表示
    Alpha,
    /// マットの透明な部分だけを表示
    AlphaInverted,
    /// マットの明るい部分だけを表示
    Luma,
    /// マットの暗い部分だけを表示
    LumaInverted,
    /// マットの明るい部分だけを表示。切り抜くトラックは黒い背景に重ねて録画したもの（OBS の録画など）で、半透明の縁の色が
    /// すでに黒と混ざっているので、混ざる前の色に戻す（戻さないと縁が暗くなる）
    LumaOnBlack,
    /// マットの明るい部分だけを表示。切り抜くトラックは、透過を掛けた色（プリマルチプライド）で書き出したもの（このアプリの書き出しの、
    /// 黒い背景に重ねた本体など）で、半透明の縁の色をそのまま使う（普通の明るさのマットだと、2 回掛かって暗くなる）
    LumaPremultiplied,
}

/// マルチカメラクリップの音声の扱い（ネストの音声を「まとめる/まとめない」）
///
/// JSON: `"mixed"` / `"follow_video"` / `"none"` / `{"angle": "a2"}`
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MulticamAudioMode {
    /// 有効なアングルの音声を各ゲインでミックスする（まとめる）
    #[default]
    Mixed,
    /// 映像と同じアングルの音声に切り替わる
    FollowVideo,
    /// 指定したアングル 1 つの音声だけを使う（映像のアングルとは関係なく）。
    /// クリップごとに持つので、区間ごとに別のカメラの音声にできる
    Angle(String),
    /// このクリップからは音声を出さない（各アングルの音声を個別トラックで扱う＝まとめない）
    None,
}

/// 素材の映像トラックの鍵の区切り（`video_key`）
const VIDEO_KEY_SEP: char = '\u{1f}';

/// 素材 `media_id` の映像トラック `stream` を指す鍵（合成・サムネイルの素材の ID の代わり）。
/// 素材の映像トラック（`Media::other_video_stream` が None）なら素材の ID のまま
pub fn video_key(p: &Project, media_id: &str, stream: Option<u32>) -> String {
    match p.media(media_id).and_then(|m| m.other_video_stream(stream)) {
        Some(s) => format!("{media_id}{VIDEO_KEY_SEP}{s}"),
        None => media_id.to_string(),
    }
}

/// VR の切り出しで読む素材の鍵の印（`vr_key`）
const VR_KEY: char = '\u{1e}';

/// VR の切り出し（`Clip::vr`）で読む素材の鍵。元の大きさのまま読むので、同じ素材を平らに置いたとき（画面の大きさに縮めて読む）と分ける
pub fn vr_key(key: &str) -> String {
    format!("{key}{VR_KEY}")
}

/// `vr_key` の印を外す（印がなければそのまま）
pub fn plain_key(key: &str) -> &str {
    key.strip_suffix(VR_KEY).unwrap_or(key)
}

/// `video_key` を素材の ID と映像トラックに分ける（素材の映像トラックなら None）。`vr_key` の印は外す
pub fn split_video_key(key: &str) -> (&str, Option<u32>) {
    let key = plain_key(key);
    match key.split_once(VIDEO_KEY_SEP) {
        Some((id, s)) => (id, s.parse().ok()),
        None => (key, None),
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClipSource {
    Media {
        media_id: String,
        /// 使うストリーム（ファイルの中の番号）。音声トラックのクリップは音声ストリーム、映像トラックのクリップは
        /// 映像トラック（映像が何本もあるファイル）。None は既定（音声: 素材の既定の音声、映像: 素材の映像トラック）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_index: Option<u32>,
    },
    /// タイムライン・グループを参照する。ファイルでは `"type": "timeline"`（以前の `"sequence"` も読む）
    #[serde(rename = "timeline", alias = "sequence")]
    Sequence {
        #[serde(alias = "sequence_id")]
        timeline_id: String,
        /// マルチカメラシーケンスを参照するときの表示アングル
        #[serde(default, skip_serializing_if = "Option::is_none")]
        angle_id: Option<String>,
        #[serde(default)]
        audio_mode: MulticamAudioMode,
    },
    /// 文字（テロップ・タイトル）。ビデオトラックに置く。
    Text {
        text: String,
        #[serde(default)]
        style: TextStyle,
    },
    /// アニメーション（`Project::animations`）。ビデオトラックに置く。拡大 100% は、アニメーションの座標の 1 がタイムラインの 1 画素
    Animation {
        animation_id: String,
        /// 終わりまで来たあと: くり返す（既定）か、最後の絵で止まる
        #[serde(default, skip_serializing_if = "crate::animation::ClipPlay::is_loop")]
        play: crate::animation::ClipPlay,
        /// 補間の動きも、アニメーションのフレームごとに進める（既定は、タイムラインのフレームごとになめらかに動かす）
        #[serde(default, skip_serializing_if = "is_false")]
        snap_frames: bool,
    },
}

/// 文字のスタイル。大きさ・位置はシーケンスの解像度のピクセル（1080p 基準ではなく実寸）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// フォント名（Windows のフォントファイル名、例 "YuGothB.ttc"）または絶対パス。空なら既定
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub font: String,
    pub size: f64,
    /// "#RRGGBB" または "#RRGGBBAA"
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub outline_color: String,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub outline_width: f64,
    #[serde(default)]
    pub align: TextAlign,
    /// 縦の中心: 行の高さ（アセント〜ディセント。既定）か、見た目（描かれた字の上端〜下端。数字・大文字だけの文字を真ん中に置くとき）
    #[serde(default, skip_serializing_if = "TextVCenter::is_line")]
    pub v_center: TextVCenter,
    /// 文字ブロックの中心位置（画面中央が 0,0、右・下が正）
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    /// 行間（文字サイズに対する倍率）
    #[serde(default = "default_line_height")]
    pub line_height: f64,
    /// シャドウ（文字と縁取りの影）。None なら付けない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<TextShadow>,
    /// HDR のタイムラインでの文字（塗り）の明るさ: 白をこの明るさ（nits）にする。None は SDR の白の基準（203 nits。BT.2408）。
    /// 色はこの明るさに比例する（灰色・色の付いた文字も同じ倍率）。SDR のタイムラインでは使わない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<f64>,
    /// 縦書き: 行を縦の列にして右から左へ並べる（字は上から下へ。英数字は横に寝かせる）。
    /// 揃えは列の中の上・中央・下、行間は列の間隔
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vertical: bool,
    /// 文字の要素（一部の字だけの色。`crate::text_parts`）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<TextPart>,
    /// 下線。None なら付けない
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<TextUnderline>,
}

/// 文字の要素（`TextStyle::parts`）: 色だけを変えた字のまとまり。離れた字も 1 つの要素にでき、色にはキーフレームを打てる（`Param::TextPart`）
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TextPart {
    /// 番号（1 から。同じ文字の中で重ならない。キーフレームの相手。0 なら空いている番号を付ける）
    #[serde(default)]
    pub id: u16,
    /// 塗りの色（"#RRGGBB" または "#RRGGBBAA"）。グラデーションなら始まりの色
    pub color: String,
    /// グラデーション。None なら `color` の 1 色
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gradient: Option<TextPartGradient>,
    /// この要素の字: [始まり, 終わりの次] の並び。番号は文字全体の中の番号（0 から。改行も 1 文字。Unicode の符号位置で数える）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<[usize; 2]>,
    /// 下線もこの要素の色にする（どれか 1 つの要素だけ。どの要素にもなければ、下線は上の字と同じ色）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub underline: bool,
}

/// 要素のグラデーション（`TextPart::gradient`）: 要素の色から `color` へ。範囲は行ごとに、その行にある要素の字（下線も要素の色なら下線も）の
/// 端から端までで、離れた字も通して 1 つのグラデーションになる。`repeat` があれば、文字全体の端から端までに 2 つの色をなめらかにくり返し、
/// `speed` があればその模様が流れる
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct TextPartGradient {
    /// 終わりの色（"#RRGGBB" または "#RRGGBBAA"）
    pub color: String,
    /// 向き（度。0 = 左 → 右、90 = 上 → 下）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub angle: f64,
    /// くり返しの回数（要素の色 → 終わりの色 → 要素の色 で 1 回）。0 ならくり返さない。範囲は文字全体（全部の行）の端から端までなので、
    /// 同じ回数・向きの要素どうしは、模様がつながって見える
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub repeat: f64,
    /// くり返す模様が `angle` の向きへ流れる速さ（1 秒に何回分。負なら逆向き。0 なら止まったまま）。`repeat` が 0 なら使わない
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub speed: f64,
    /// 流れた量（何回分か）。描くときに `Clip::text_look_at` が入れる値で、ファイルには書かない
    #[serde(skip)]
    pub shift: f64,
}

impl TextPartGradient {
    /// 模様が流れるか（時刻で色が変わるか）
    pub fn flows(&self) -> bool {
        self.repeat > 0.0 && self.speed != 0.0
    }
}

/// 文字の下線（`TextStyle::underline`）。行の頭の字から終わりの字まで引く。色は上の字と同じか、`TextPart::underline` の要素の色。
/// 縁取り・シャドウは下線にも付く。縦書きでは列の右側に引く
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct TextUnderline {
    /// 太さ（ピクセル）
    pub width: f64,
    /// 字の下の基準の線（ベースライン）から下線の上の端までの距離（ピクセル。負なら字に重なる）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub gap: f64,
}

impl TextUnderline {
    /// 文字の大きさ `size` に合う太さ・距離の下線
    pub fn for_size(size: f64) -> Self {
        TextUnderline { width: (size * 0.05).round().max(1.0), gap: (size * 0.08).round() }
    }
}

fn default_line_height() -> f64 {
    1.25
}

/// 文字のシャドウ（`TextStyle::shadow`）: 文字と縁取りの形をずらしてぼかし、後ろに敷く
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TextShadow {
    /// 色（"#RRGGBB" または "#RRGGBBAA"）
    pub color: String,
    /// 範囲（ぼかしの大きさ。ピクセル。0 でくっきり）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub blur: f64,
    /// 濃度（0〜100）
    pub opacity: f64,
    /// 距離（文字からのずれ。ピクセル）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub distance: f64,
    /// 向き（影が落ちる向き。度。0 = 右、90 = 下、時計回り）
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub angle: f64,
}

impl Default for TextShadow {
    fn default() -> Self {
        TextShadow { color: "#000000".into(), blur: 8.0, opacity: 60.0, distance: 4.0, angle: 45.0 }
    }
}

impl TextShadow {
    /// ずれ（x, y。ピクセル。右・下が正）
    pub fn offset(&self) -> (f64, f64) {
        let r = self.angle.to_radians();
        (self.distance * r.cos(), self.distance * r.sin())
    }
}

impl TextStyle {
    /// 下線の太さ・距離を `k` 倍にする
    pub fn scale_underline(&mut self, k: f64) {
        if let Some(u) = &mut self.underline {
            u.width *= k;
            u.gap *= k;
        }
    }

    /// 大きさに関わる値（文字の大きさ・縁取りの太さ・下線の太さと距離・シャドウの範囲と距離）を `k` 倍にする（拡大の繰り入れ・出力の解像度に合わせるとき）
    pub fn scale_px(&mut self, k: f64) {
        self.size *= k;
        self.outline_width *= k;
        self.scale_underline(k);
        if let Some(s) = &mut self.shadow {
            s.blur *= k;
            s.distance *= k;
        }
    }
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            font: String::new(),
            size: 96.0,
            color: "#FFFFFF".into(),
            outline_color: "#000000".into(),
            outline_width: 6.0,
            align: TextAlign::Center,
            v_center: TextVCenter::Line,
            x: 0.0,
            y: 0.0,
            line_height: default_line_height(),
            shadow: None,
            brightness: None,
            vertical: false,
            parts: Vec::new(),
            underline: None,
        }
    }
}

/// 文字の縦の中心（`TextStyle::v_center`）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextVCenter {
    /// 行の高さ（アセント〜ディセント。複数行は 1 行目の上〜最後の行の下）の真ん中
    #[default]
    Line,
    /// 見た目（塗りの字の輪郭の上端〜下端。複数行は全体の上端〜下端。縁取り・影は含めない）の真ん中
    Ink,
}

impl TextVCenter {
    pub fn is_line(&self) -> bool {
        *self == TextVCenter::Line
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Clip {
    pub id: String,
    pub source: ClipSource,
    /// タイムライン上の開始位置
    pub start: Rational,
    /// ソース内の開始位置
    pub source_in: Rational,
    /// タイムライン上の長さ（素材の中では `duration × speed` の長さを使う。`Clip::source_duration`）
    pub duration: Rational,
    /// 速度（倍率。1 = 等倍、2 = 2 倍速、1/2 = スロー）。タイムラインの 1 秒で素材の `speed` 秒が進む。
    /// 素材の中の時刻（キーフレームの基準）は `Clip::local_time` で求める
    #[serde(default = "rational_one", skip_serializing_if = "is_rational_one")]
    pub speed: Rational,
    /// 速度を変えたときに音程も変える（false = 音程を保つ。既定）
    #[serde(default, skip_serializing_if = "is_false")]
    pub change_pitch: bool,
    /// 静止画（フレームを止める）: クリップのあいだずっと素材の `source_in` のフレームを出す（音は出さない）。
    /// 「このフレームで静止画を作る」で作る（`Command::InsertFreezeFrame`）。画像ファイルは作らない
    #[serde(default, skip_serializing_if = "is_false")]
    pub freeze: bool,
    /// 逆再生（映像トラックの素材のクリップだけ）: 素材の範囲 [source_in, source_in + duration × speed) を後ろから前へ映す
    /// （`Clip::media_time_f64`）。キーフレームの時刻は前向きの素材の時刻（`local_time`）のまま。音は逆にしない
    #[serde(default, skip_serializing_if = "is_false")]
    pub reverse: bool,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub gain_db: f64,
    /// 音声をミュート（音量の設定は残したまま音を出さない）
    #[serde(default, skip_serializing_if = "is_false")]
    pub muted: bool,
    /// クリップを無効にする（タイムラインに置いたまま、映像も音声も出さない。プレビュー・書き出しとも）。
    /// 「有効 / 無効を切り替え」（Shift+E）で切り替える（`Command::SetClipDisabled`）
    #[serde(default, skip_serializing_if = "is_false")]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform>,
    /// 手ブレ補正（スタビライザー）。動きの解析結果は素材ごとに別の場所に保存する（`lemonteavideo_media::stabilize`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stabilize: Option<Stabilize>,
    /// VR での向き（`VrView`）: VR の映像を普通の画面に切り出す・VR のタイムラインで正面と水平を直す・平らな絵を VR の空間に置く。
    /// 向き・画角・距離にはキーフレームを打てる（`Param::VR`）。切り出した画面に、手ブレ補正は掛からない（平らな映像の揺れを見るものなので）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vr: Option<crate::vr::VrView>,
    /// 色補正（映像のクリップ。タイムラインの「色拡張」がオンのときだけ使える）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorCorrection>,
    /// クロマキー（映像のクリップ。指定の色を透明にする。色拡張がオフでも使える。スピル除去だけは色拡張がオンのとき）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma_key: Option<ChromaKey>,
    /// キーフレーム（値ごと。タイムラインの「編集拡張」がオンのときだけ使える。`crate::keyframe`）
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub keyframes: crate::keyframe::Keyframes,
    /// ラウドネスを揃える（音声トラックのクリップ）。クリップの音を測り、目標との差をゲインとして掛ける。
    /// 測った値は保存しない（`lemonteavideo_render::loudness`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness: Option<LoudnessTarget>,
    /// 映像のトランジション（クリップの頭）。直前のクリップと隣接していればその切れ目を中心に、
    /// なければクリップの頭からのフェードイン。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_in: Option<Transition>,
    /// 映像のフェードアウト（直後に隣接するクリップがないときだけ有効）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition_out: Option<Transition>,
    /// 音声のトランジション（頭）。考え方は映像と同じ
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_transition_in: Option<Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_transition_out: Option<Transition>,
    /// リンク: 同じ値を持つクリップ（同じ素材の映像と音声など）は一緒に選択・移動・トリム・削除される
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// タイムラインの解像度を変えて配置を自動で合わせる前の値（`Command::SetTimelineSettings` の `adjust`）。
    /// 自動調整は毎回ここから計算するので、何度解像度を変えても誤差がたまらない（元の解像度に戻すと元の値に戻る）。
    /// 自動調整を ON にして解像度を変えたときだけ残す。OFF で解像度を変えたときと、位置・拡大・文字を手で変えたときは消える
    /// （そのときの値が新しい元の値になる。ON と OFF が混ざっても、OFF は「今の値のまま」なので、次の ON はその値から計算する）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_base: Option<LayoutBase>,
    /// 音声のチャンネルの割り当て（音声のクリップ。グループ・マルチカメラのクリップでは中の音すべて）
    #[serde(default, skip_serializing_if = "ChannelMap::is_default")]
    pub channel_map: ChannelMap,
    /// パン（定位。音声トラックの素材のクリップ）。None なら今まで通り `channel_map` で割り当てる。
    /// あれば素材を 1 本（モノラル）にまとめてから、この位置に置く（`channel_map` は使わない）。
    /// 左右・前後にキーフレーム（編集拡張）を打てる（`Param::PanX`・`Param::PanY`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<Pan>,
    /// 映像のエフェクト（上から順に、クリップを描いた絵に掛ける。`crate::effects`）。値はキーフレームを打てる（`Param::Fx`）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<crate::effects::VideoEffect>,
    /// 合成モード（このクリップのトラックの絵を下に重ねるときの混ぜ方）
    #[serde(default, skip_serializing_if = "crate::effects::BlendMode::is_normal")]
    pub blend: crate::effects::BlendMode,
    /// 外部プラグインの映像のエフェクト（OpenFX・LTV。順に掛ける。素材の 1 フレームに、変形・クロマキー・色補正の前に）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_plugins: Vec<crate::plugin::PluginEffect>,
    /// 外部プラグインの音声のエフェクト（CLAP・VST3。順に掛ける。クリップの音量・フェードの前に）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_plugins: Vec<crate::plugin::PluginEffect>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// 配置の自動調整の元の値（`Clip::layout_base`）
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LayoutBase {
    /// 元の値のときの、このクリップのタイムラインの解像度
    pub width: u32,
    pub height: u32,
    /// 元の位置・拡大・回転・不透明度（None は既定）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform>,
    /// 文字のクリップ: 元の大きさ・縁取りの太さ・位置 x・位置 y
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<[f64; 4]>,
    /// 文字のクリップ: 元のシャドウの範囲・距離（シャドウがあるときだけ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<[f64; 2]>,
    /// 文字のクリップ: 元の下線の太さ・距離（下線があるときだけ）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<[f64; 2]>,
    /// 今の倍率（元の解像度 → 今の解像度。そのときの合わせ方で求めたもの）
    pub ratio: f64,
    /// グループのクリップ: 元の値のときのグループの解像度
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<[u32; 2]>,
    /// グループの中身の今の倍率（グループの解像度を変えて中身を合わせた分。拡大をこれで割る）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub group_ratio: f64,
    /// 映像のエフェクトの、タイムラインの画素で表す値（単位 px・px/秒。マスクの位置・大きさ、ぼかしの半径など）の元の値。
    /// 鍵は「エフェクトの id.値の名前」
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub effects: std::collections::BTreeMap<String, f64>,
}

/// 映像のエフェクトの値のうち、タイムラインの画素で表すもの（単位 px・px/秒。解像度を変えて配置を合わせるときに倍率を掛ける）
fn px_values(c: &Clip) -> impl Iterator<Item = (String, f64, &'static crate::effects::KeySpec)> + '_ {
    c.effects.iter().flat_map(|e| {
        e.kind.value_names().filter_map(move |n| crate::effects::key_spec(n).filter(|s| s.unit.starts_with("px")).map(|s| (format!("{}.{n}", e.id), e.get(n), s)))
    })
}

fn one() -> f64 {
    1.0
}

fn rational_one() -> Rational {
    Rational::ONE
}

fn is_rational_one(r: &Rational) -> bool {
    *r == Rational::ONE
}

fn is_one(v: &f64) -> bool {
    *v == 1.0
}

impl LayoutBase {
    /// クリップの今の値を元の値にする。`size` はクリップのタイムラインの解像度、`group` はグループの解像度
    pub fn of(c: &Clip, size: [u32; 2], group: Option<[u32; 2]>) -> Self {
        let text = match &c.source {
            ClipSource::Text { style, .. } => Some([style.size, style.outline_width, style.x, style.y]),
            _ => None,
        };
        let shadow = match &c.source {
            ClipSource::Text { style, .. } => style.shadow.as_ref().map(|s| [s.blur, s.distance]),
            _ => None,
        };
        let underline = match &c.source {
            ClipSource::Text { style, .. } => style.underline.as_ref().map(|u| [u.width, u.gap]),
            _ => None,
        };
        let effects = px_values(c).map(|(k, v, _)| (k, v)).collect();
        LayoutBase { width: size[0], height: size[1], transform: c.transform.clone(), text, shadow, underline, ratio: 1.0, group, group_ratio: 1.0, effects }
    }

    /// エフェクトの画素の値の元の値を、クリップの今の値に合わせ直す（倍率を変える前に呼ぶ）: 前に合わせたときのまま
    /// （元の値 × 今の倍率）の値は元の値を保ち、そのあと手で変えた値・足したエフェクトは今の値 ÷ 今の倍率を元の値にする。外したものは忘れる
    pub fn sync_effects(&mut self, c: &Clip) {
        let mut out = std::collections::BTreeMap::new();
        for (k, v, _) in px_values(c) {
            let o = match self.effects.get(&k) {
                Some(o) if (o * self.ratio - v).abs() <= 0.0015 => *o,
                _ => v / self.ratio,
            };
            out.insert(k, o);
        }
        self.effects = out;
    }

    /// 倍率が両方 1（元の値のまま）
    pub fn is_identity(&self) -> bool {
        self.ratio == 1.0 && self.group_ratio == 1.0
    }

    /// 元の値と今の倍率からクリップの位置・拡大（文字は大きさ・位置も）を決める。
    /// 倍率を掛けた値は、拡大は 0.0001%、位置・大きさは 0.001 画素に丸める（小数が長くならないように。
    /// 毎回元の値から計算するので丸めの誤差もたまらない）。倍率が 1 なら元の値そのもの
    pub fn apply_to(&self, c: &mut Clip) {
        let r = self.ratio;
        let id = self.is_identity();
        let px = |v: f64| if id { v } else { (v * 1000.0).round() / 1000.0 };
        let sc = |v: f64| if id { v } else { (v * 1e6).round() / 1e6 };
        if let (Some([size, ow, x, y]), ClipSource::Text { style, .. }) = (self.text, &mut c.source) {
            style.size = px(size * r);
            style.outline_width = px(ow * r);
            style.x = px(x * r);
            style.y = px(y * r);
            if let (Some([blur, dist]), Some(sh)) = (self.shadow, &mut style.shadow) {
                sh.blur = px(blur * r);
                sh.distance = px(dist * r);
            }
            if let (Some([width, gap]), Some(u)) = (self.underline, &mut style.underline) {
                u.width = px(width * r);
                u.gap = px(gap * r);
            }
        }
        // 映像のエフェクトの画素の値（マスクの位置・大きさ、ぼかしの半径など）も同じ倍率で
        let specs: Vec<(String, &'static crate::effects::KeySpec)> = px_values(c).map(|(k, _, s)| (k, s)).collect();
        for (k, s) in specs {
            let Some(o) = self.effects.get(&k) else { continue };
            let (id, name) = k.split_once('.').unwrap_or_default();
            if let Some(e) = c.effects.iter_mut().find(|e| e.id.to_string() == id) {
                e.set(name, px(o * r).clamp(s.lo, s.hi));
            }
        }
        c.transform = match &self.transform {
            // 変形なしの文字は大きさ・位置だけで直す。倍率が 1 なら元のまま
            None if self.text.is_some() || self.is_identity() => None,
            t => {
                let mut t = t.clone().unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
                t.x = px(t.x * r);
                t.y = px(t.y * r);
                // 文字は大きさで直すので拡大はそのまま
                if self.text.is_none() {
                    t.scale = sc(t.scale * r / self.group_ratio);
                }
                Some(t)
            }
        };
    }
}

/// トラック（マルチカメラのアングル）の音量の範囲（dB）
pub const TRACK_GAIN_DB: (f64, f64) = (-96.0, 24.0);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    pub kind: TransitionKind,
    pub duration: Rational,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    /// 映像: クロスディゾルブ
    CrossDissolve,
    /// 映像: 黒を経由
    DipToBlack,
    /// 映像: 白を経由
    DipToWhite,
    /// 映像: ワイプ（境目が右へ動き、左から次の映像が現れる）
    WipeRight,
    /// 映像: ワイプ（境目が左へ）
    WipeLeft,
    /// 映像: ワイプ（境目が下へ）
    WipeDown,
    /// 映像: ワイプ（境目が上へ）
    WipeUp,
    /// 映像: プッシュ（次の映像が右から入り、前の映像を左へ押し出す）
    PushLeft,
    /// 映像: プッシュ（次の映像が左から入り、前の映像を右へ押し出す）
    PushRight,
    /// 映像: ガラスが割れる（打った点からひびが走って割れ、破片が前の映像ごと手前へはじけて落ち、後ろの次の映像が見えてくる）
    GlassShatter,
    /// 映像: 流れ星（星が光の尾を引いて横切り、通った跡が開いて次の映像になる）。ここから `Penlights` までは飾りのあるもの（`is_decor`）
    ShootingStar,
    /// 映像: 猫（猫の顔がまばたきし、顔の形の窓が広がる）
    Cat,
    /// 映像: ハート（鼓動しながら広がる）
    Hearts,
    /// 映像: 肉球（足あとが付き、大きくなってつながる）
    PawPrints,
    /// 映像: 桜吹雪（花びらの群れが横切る）
    Sakura,
    /// 映像: きらめき（光がまたたき、そこからにじみ出る）
    Glitter,
    /// 映像: シャボン玉（次の映像の入った玉が上り、大きな玉が画面を包む）
    Bubbles,
    /// 映像: 花火（開いた所から次の映像が見える）
    Fireworks,
    /// 映像: リボン（波打って横切る）
    Ribbons,
    /// 映像: 雪の結晶（咲くように広がる）
    SnowCrystals,
    /// 映像: 音符（音の棒がせり上がる）
    MusicNotes,
    /// 映像: にじ（雲の間に虹がかかり、内側が広がる）
    Rainbow,
    /// 映像: ペンライト（客席の光の波がせり上がる）
    Penlights,
    /// 映像: 万華鏡（光の輪が通ると鏡の模様になり、模様の中で入れ替わる）
    Kaleidoscope,
    /// 映像: 魔法陣（光の陣が描かれ、中に次の映像が開いて広がる）
    MagicCircle,
    /// 映像: 水彩（水で薄れ、次の映像が絵の具のようににじみ広がる）
    Watercolor,
    /// 映像: ページめくり（紙のようにめくれる）。ここから `Puzzle` までは、前の映像を形にして次の映像の上に重ねるもの（`is_stage`）
    PageTurn,
    /// 映像: カーテン（ひだの付いた幕になって左右に開く）
    Curtain,
    /// 映像: ファスナー（引き手が下りて左右に開く）
    Zipper,
    /// 映像: パズル（ピースに分かれて外れ、落ちていく）
    Puzzle,
    /// 映像: レモン（輪切りの房が 1 つずつ開き、輪が広がる）。ここから `Carrot` までは果物と野菜（`FRUIT`。`is_decor` に入る）
    Lemon,
    /// 映像: オレンジ（輪切りが転がって横切り、果汁の跡が次の映像になる）
    Orange,
    /// 映像: りんご（しゃくしゃくとかじられて、かじった跡が次の映像になる）
    Apple,
    /// 映像: ぶどう（粒が次々に実り、粒の中が次の映像になる）
    Grapes,
    /// 映像: パイナップル（皮のひし形が画面に広がり、1 つずつ開く）
    Pineapple,
    /// 映像: 桃（川を流れてきて、ぱかっと割れる）
    Peach,
    /// 映像: さくらんぼ（茎でつながった 2 つの実が揺れながら下りてきて、実の中から広がる）
    Cherries,
    /// 映像: にんじん（左右から飛び交い、通った跡が次の映像になる）
    Carrot,
    /// 映像: 自作のトランジション（種類が transition のアニメーション）。前・次の映像を、アニメーションの中で動かして切り替える
    Animation(crate::name::Name),
    /// 音声: コンスタントパワー（聴感上の音量を保つ）
    ConstantPower,
    /// 音声: コンスタントゲイン（直線）
    ConstantGain,
}

impl TransitionKind {
    pub fn is_video(self) -> bool {
        !matches!(self, TransitionKind::ConstantPower | TransitionKind::ConstantGain)
    }

    /// 重みではなく、見える範囲・位置で切り替えるもの（ワイプ・プッシュ）
    pub fn is_geometric(self) -> bool {
        matches!(
            self,
            TransitionKind::WipeRight | TransitionKind::WipeLeft | TransitionKind::WipeDown | TransitionKind::WipeUp | TransitionKind::PushLeft | TransitionKind::PushRight
        )
    }

    /// 経由する色（黒 / 白を経由するもの）
    pub fn dip_color(self) -> Option<[u8; 4]> {
        match self {
            TransitionKind::DipToBlack => Some([0, 0, 0, 255]),
            TransitionKind::DipToWhite => Some([255, 255, 255, 255]),
            _ => None,
        }
    }

    /// 割れた破片で切り替えるもの（ガラスが割れる）
    pub fn is_shatter(self) -> bool {
        self == TransitionKind::GlassShatter
    }

    /// 前の映像そのものを形にするもの（ページめくり・カーテン・ファスナー・パズル。render の `stage`）
    pub fn is_stage(self) -> bool {
        Self::STAGE.contains(&self)
    }

    /// 前の映像を形にして、次の映像の上に重ねるもの（ガラスが割れる・ページめくりなど）。次の映像はそのまま見えている
    pub fn is_over(self) -> bool {
        self.is_shatter() || self.is_stage()
    }

    /// 飾りのあるもの（流れ星・猫・ハートなど。形の窓で切り替え、上に光や粒を重ねる。render の `festive`）
    pub fn is_decor(self) -> bool {
        Self::DECOR.contains(&self) || Self::FRUIT.contains(&self)
    }

    /// 飾りのあるものを新しく置くときの長さ（秒）。動きを楽しめる長さにする（短いと何が起きたか分からない）
    pub const DECOR_SECS: f64 = 2.0;

    /// 新しく置くときの長さ（秒）が決まっているもの: 動きを見せるもの（飾りのあるもの・ガラスが割れる・ページめくりなど）。ほかは置く場所で決める（切れ目では短く）
    pub fn own_secs(self) -> Option<f64> {
        (self.is_decor() || self.is_over()).then_some(Self::DECOR_SECS)
    }

    /// 飾りのあるもの（一覧の並び。果物と野菜は `FRUIT`）
    pub const DECOR: [TransitionKind; 16] = [
        TransitionKind::ShootingStar,
        TransitionKind::Cat,
        TransitionKind::Hearts,
        TransitionKind::PawPrints,
        TransitionKind::Sakura,
        TransitionKind::Glitter,
        TransitionKind::Bubbles,
        TransitionKind::Fireworks,
        TransitionKind::Ribbons,
        TransitionKind::SnowCrystals,
        TransitionKind::MusicNotes,
        TransitionKind::Rainbow,
        TransitionKind::Penlights,
        TransitionKind::Kaleidoscope,
        TransitionKind::MagicCircle,
        TransitionKind::Watercolor,
    ];

    /// 飾りのあるもののうち、果物と野菜（一覧の並び）
    pub const FRUIT: [TransitionKind; 8] = [
        TransitionKind::Lemon,
        TransitionKind::Orange,
        TransitionKind::Apple,
        TransitionKind::Grapes,
        TransitionKind::Pineapple,
        TransitionKind::Peach,
        TransitionKind::Cherries,
        TransitionKind::Carrot,
    ];

    /// 前の映像そのものを形にするもの（一覧の並び）
    pub const STAGE: [TransitionKind; 4] = [TransitionKind::PageTurn, TransitionKind::Curtain, TransitionKind::Zipper, TransitionKind::Puzzle];

    /// 色を変えるトランジション（色の計算が要るもの。タイムラインの「色拡張」がオンのときだけ選べる）。
    /// 今はどれも該当しない（重みで混ぜる・見える範囲を変える・黒 / 白や飾りを重ねるだけ）。色を変えるものを足すときは、ここで true を返せば
    /// エフェクトの一覧での出し分け（editor の `fx_ui`）と、置くときの確かめ（`Command::SetClipTransition`）、色拡張をオフにできない理由（`Project::color_users`）に効く
    pub fn changes_color(self) -> bool {
        false
    }

    /// 自作のトランジションなら、そのアニメーションの ID
    pub fn own(self) -> Option<&'static str> {
        match self {
            TransitionKind::Animation(id) => Some(id.as_str()),
            _ => None,
        }
    }

    /// 表示名（自作のトランジションは、アニメーションの名前。`Name::set_label`）
    pub fn label(self) -> &'static str {
        if let TransitionKind::Animation(id) = self {
            return id.label().unwrap_or(tr!("自作のトランジション"));
        }
        Self::VIDEO.iter().chain(Self::AUDIO.iter()).find(|(k, _)| *k == self).map(|(_, n)| lemonteavideo_i18n::tr(n)).unwrap_or("")
    }

    /// 音声のトランジションの一覧（表示名つき）
    pub const AUDIO: [(TransitionKind, &'static str); 2] = [(TransitionKind::ConstantPower, nt!("コンスタントパワー")), (TransitionKind::ConstantGain, nt!("コンスタントゲイン"))];

    /// 映像のトランジションの一覧（表示名つき）
    pub const VIDEO: [(TransitionKind, &'static str); 38] = [
        (TransitionKind::CrossDissolve, nt!("クロスディゾルブ")),
        (TransitionKind::DipToBlack, nt!("黒を経由")),
        (TransitionKind::DipToWhite, nt!("白を経由")),
        (TransitionKind::WipeRight, nt!("ワイプ (右へ)")),
        (TransitionKind::WipeLeft, nt!("ワイプ (左へ)")),
        (TransitionKind::WipeDown, nt!("ワイプ (下へ)")),
        (TransitionKind::WipeUp, nt!("ワイプ (上へ)")),
        (TransitionKind::PushLeft, nt!("プッシュ (左へ)")),
        (TransitionKind::PushRight, nt!("プッシュ (右へ)")),
        (TransitionKind::GlassShatter, nt!("ガラスが割れる")),
        (TransitionKind::ShootingStar, nt!("流れ星")),
        (TransitionKind::Cat, nt!("猫")),
        (TransitionKind::Hearts, nt!("ハート")),
        (TransitionKind::PawPrints, nt!("肉球")),
        (TransitionKind::Sakura, nt!("桜吹雪")),
        (TransitionKind::Glitter, nt!("きらめき")),
        (TransitionKind::Bubbles, nt!("シャボン玉")),
        (TransitionKind::Fireworks, nt!("花火")),
        (TransitionKind::Ribbons, nt!("リボン")),
        (TransitionKind::SnowCrystals, nt!("雪の結晶")),
        (TransitionKind::MusicNotes, nt!("音符")),
        (TransitionKind::Rainbow, nt!("にじ")),
        (TransitionKind::Penlights, nt!("ペンライト")),
        (TransitionKind::Kaleidoscope, nt!("万華鏡")),
        (TransitionKind::MagicCircle, nt!("魔法陣")),
        (TransitionKind::Watercolor, nt!("水彩")),
        (TransitionKind::Lemon, nt!("レモン")),
        (TransitionKind::Orange, nt!("オレンジ")),
        (TransitionKind::Apple, nt!("りんご")),
        (TransitionKind::Grapes, nt!("ぶどう")),
        (TransitionKind::Pineapple, nt!("パイナップル")),
        (TransitionKind::Peach, nt!("桃")),
        (TransitionKind::Cherries, nt!("さくらんぼ")),
        (TransitionKind::Carrot, nt!("にんじん")),
        (TransitionKind::PageTurn, nt!("ページめくり")),
        (TransitionKind::Curtain, nt!("カーテン")),
        (TransitionKind::Zipper, nt!("ファスナー")),
        (TransitionKind::Puzzle, nt!("パズル")),
    ];
}

impl Clip {
    pub fn new(id: String, source: ClipSource, start: Rational, source_in: Rational, duration: Rational) -> Self {
        Clip {
            id,
            source,
            start,
            source_in,
            duration,
            speed: Rational::ONE,
            change_pitch: false,
            freeze: false,
            reverse: false,
            gain_db: 0.0,
            transform: None,
            stabilize: None,
            vr: None,
            color: None,
            chroma_key: None,
            keyframes: Default::default(),
            loudness: None,
            transition_in: None,
            transition_out: None,
            audio_transition_in: None,
            audio_transition_out: None,
            link: None,
            layout_base: None,
            muted: false,
            disabled: false,
            channel_map: ChannelMap::Auto,
            pan: None,
            effects: Vec::new(),
            blend: Default::default(),
            video_plugins: Vec::new(),
            audio_plugins: Vec::new(),
            extra: Map::new(),
        }
    }

    pub fn end(&self) -> Rational {
        self.start + self.duration
    }

    /// VR の映像を普通の画面に切り出しているか（切り出した画面は、いつもタイムラインと同じ大きさ）
    pub fn reframed(&self) -> bool {
        self.vr.is_some_and(|v| v.kind.is_vr())
    }

    /// VR の切り出しをしないときの、拡大 100% の大きさ（素材の解像度。グループ・マルチカメラはそのタイムラインの解像度。アングルの素材が
    /// マルチカメラの画面に収まるなら、素材の解像度）。文字・大きさの分からないものは None
    pub fn picture_size(&self, p: &Project) -> Option<(u32, u32)> {
        let media = |id: &str, stream: Option<u32>| p.media(id)?.stream_out(stream).map(|v| (v.width, v.height));
        match &self.source {
            ClipSource::Media { media_id, stream_index } => media(media_id, *stream_index),
            ClipSource::Sequence { timeline_id, angle_id, .. } => {
                let g = p.sequence(timeline_id)?;
                let own = (g.settings.width, g.settings.height);
                let angle = angle_id.as_ref().and_then(|a| g.angle_at(a, self.source_in)).and_then(|a| media(&a.media_id, a.stream_index));
                Some(angle.filter(|a| a.0 <= own.0 && a.1 <= own.1).unwrap_or(own))
            }
            ClipSource::Animation { animation_id, .. } => p.animation(animation_id).map(|a| (a.width, a.height)),
            ClipSource::Text { .. } => None,
        }
        .filter(|s| s.0 > 0 && s.1 > 0)
    }

    /// 拡大 100% の大きさが変わったとき（`1 / k` 倍に）、画面の中での大きさを保つように拡大を `k` 倍にする。`inside`: 画面より大きくは
    /// しない（はみ出していたものは、画面いっぱいで真ん中に）
    pub(crate) fn rescale_picture(&mut self, k: f64, inside: bool) {
        if let Some(keys) = self.keyframes.get_mut(&crate::keyframe::Param::Scale) {
            for key in keys.iter_mut() {
                key.value *= k;
                if let Some(h) = &mut key.handles {
                    (h[1], h[3]) = (h[1] * k, h[3] * k);
                }
            }
        }
        let mut t = self.transform.clone().unwrap_or(Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
        t.scale = (t.scale * k * 1e6).round() / 1e6;
        if inside && t.scale >= 1.0 {
            (t.scale, t.x, t.y) = (1.0, 0.0, 0.0);
        }
        let plain = t == Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
        self.transform = (!plain).then_some(t);
    }

    /// 速度を変えているか
    pub fn speed_changed(&self) -> bool {
        self.speed != Rational::ONE
    }

    /// 素材の中で使う長さ（`duration × speed`。静止画は 0）
    pub fn source_duration(&self) -> Rational {
        if self.freeze { Rational::ZERO } else { self.duration * self.speed }
    }

    /// 素材の中で使う範囲の終わり
    pub fn source_end(&self) -> Rational {
        self.source_in + self.source_duration()
    }

    /// 素材の中の時刻 `local` が来るタイムラインの時刻（`local_time` の逆）
    /// 静止画は頭の時刻
    pub fn timeline_time(&self, local: Rational) -> Rational {
        if self.freeze {
            return self.start;
        }
        self.start + (local - self.source_in) / self.speed
    }

    /// `timeline_time` の f64 版
    pub fn timeline_time_f64(&self, local: f64) -> f64 {
        if self.freeze {
            return self.start.as_f64();
        }
        self.start.as_f64() + (local - self.source_in.as_f64()) / self.speed.as_f64()
    }

    /// タイムラインの時刻 `t`（秒）の、素材の中の時刻（秒。静止画はいつも `source_in`）
    pub fn local_time_f64(&self, t: f64) -> f64 {
        if self.freeze {
            return self.source_in.as_f64();
        }
        self.source_in.as_f64() + (t - self.start.as_f64()) * self.speed.as_f64()
    }

    /// 映像を読む素材の時刻（秒）: ふつうは `local_time_f64`。逆再生なら範囲の後ろから前へ。
    /// `frame` はタイムラインの 1 フレームの長さ（秒）で、逆再生は 1 フレームを丸ごと裏返す
    /// （クリップの頭で範囲の最後のフレーム、終わりの 1 フレーム前で `source_in` のフレーム）
    pub fn media_time_f64(&self, t: f64, frame: f64) -> f64 {
        if self.freeze || !self.reverse {
            return self.local_time_f64(t);
        }
        let s = self.source_in.as_f64() + (self.end().as_f64() - t - frame) * self.speed.as_f64();
        s.max(self.source_in.as_f64())
    }

    /// 素材の時刻が進む速さ（静止画は 0。波形・サムネイルの間隔に使う）
    pub fn rate_f64(&self) -> f64 {
        if self.freeze { 0.0 } else { self.speed.as_f64() }
    }

    /// 色を変えるエフェクト・トランジションを使っているか（色補正、クロマキーのスピル除去、色を変えるトランジション、
    /// 色を変える映像のエフェクト (`EffectKind::changes_color`)、映像の外部プラグイン）。
    /// 使っているあいだはタイムラインの「色拡張」をオフにできない（`Project::color_users`）
    pub fn changes_color(&self) -> bool {
        self.color.is_some()
            || self.chroma_key.as_ref().is_some_and(|k| k.spill > 0.0)
            || [self.transition_in, self.transition_out].iter().flatten().any(|t| t.kind.changes_color())
            || self.effects.iter().any(|e| e.kind.changes_color())
            || !self.video_plugins.is_empty()
    }

    /// 文字のクリップの表示比率（横・縦）を 100% 以内にする: 固定の値・キーフレーム（ベジェのハンドルの山も）の一番大きい表示比率 m が
    /// 100% を超えていたら、文字の大きさ・縁取りの太さ（キーフレームも）・下線を m 倍にし、表示比率をすべて 1/m 倍にする。
    /// 描かれる字の形・縁取りの太さ（`TextRenderer` は太さに 2 つの倍率の相乗平均を掛ける）は前と同じ。
    /// シャドウ・2 重の縁取りの太さは表示比率に関係しないのでそのまま。直したら true。文字以外は何もしない
    pub fn fold_text_aspect(&mut self) -> bool {
        use crate::keyframe::Param;
        let ClipSource::Text { style, .. } = &mut self.source else { return false };
        let mut m: f64 = 1.0;
        if let Some(t) = &self.transform {
            m = m.max(t.aspect_x).max(t.aspect_y);
        }
        for p in [Param::AspectX, Param::AspectY] {
            if let Some(keys) = self.keyframes.get(&p) {
                for (i, k) in keys.iter().enumerate() {
                    m = m.max(k.value);
                    // ベジェの曲線は 4 つの制御点の内側にある
                    if let (Some(h), Some(next)) = (k.handles, keys.get(i + 1)) {
                        m = m.max(k.value + h[1]).max(next.value + h[3]);
                    }
                }
            }
        }
        if !(m > 1.0 + 1e-9) || !m.is_finite() {
            return false;
        }
        style.size *= m;
        style.outline_width *= m;
        style.scale_underline(m);
        if let Some(t) = &mut self.transform {
            t.aspect_x /= m;
            t.aspect_y /= m;
        }
        for (p, keys) in self.keyframes.iter_mut() {
            let k = match p {
                Param::TextSize | Param::OutlineWidth => m,
                Param::AspectX | Param::AspectY => 1.0 / m,
                _ => continue,
            };
            for key in keys.iter_mut() {
                key.value = p.limit(key.value * k);
                if let Some(h) = &mut key.handles {
                    h[1] *= k;
                    h[3] *= k;
                }
            }
        }
        true
    }

    /// 文字のクリップは拡大を使わず、大きさで調整する（拡大すると描いた画像を引き伸ばすのでぼやける）。
    /// 変形の拡大を文字の大きさ・縁取りの太さに繰り入れて拡大を 1 にする。文字以外は何もしない
    pub fn fold_text_scale(&mut self) {
        let ClipSource::Text { style, .. } = &mut self.source else { return };
        let Some(t) = &mut self.transform else { return };
        if t.scale == 1.0 || !(t.scale > 0.0) {
            return;
        }
        style.scale_px(t.scale);
        let k = t.scale;
        // 文字のエフェクト (2 重の縁取りの太さ・色送りのぼかし・動きの距離・パスの半径など) の画素の値も同じ倍率に
        // (描くときは拡大を掛けて描いているので、繰り入れたあとも同じ見た目になるように)
        let text_fx: Vec<u32> = self.effects.iter().filter(|e| e.kind.is_text()).map(|e| e.id).collect();
        for e in self.effects.iter_mut().filter(|e| e.kind.is_text()) {
            for &(name, _) in e.kind.spec().values {
                if crate::effects::KEYS.iter().any(|s| s.name == name && s.unit == "px" && matches!(s.kind, crate::effects::ValueKind::Num)) {
                    // 上限を超えたままにすると、そのあとのエフェクトの変更が断られる
                    let v = e.get(name) * k;
                    e.set(name, crate::effects::key_spec(name).map_or(v, |s| v.clamp(s.lo, s.hi)));
                }
            }
        }
        // 大きさに関わる値のキーフレームも同じ倍率に
        for (p, keys) in self.keyframes.iter_mut() {
            use crate::keyframe::Param;
            let fx_px = p.fx().is_some_and(|(id, s)| s.unit == "px" && text_fx.contains(&(id as u32)));
            if fx_px || matches!(p, Param::TextSize | Param::OutlineWidth | Param::ShadowBlur | Param::ShadowDistance) {
                for key in keys.iter_mut() {
                    key.value = p.limit(key.value * k);
                    if let Some(h) = &mut key.handles {
                        h[1] *= k;
                        h[3] *= k;
                    }
                }
            }
        }
        t.scale = 1.0;
        if t.x == 0.0 && t.y == 0.0 && t.rotation_deg == 0.0 && t.opacity >= 1.0 && !t.has_aspect() {
            self.transform = None;
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Transform {
    /// 中心位置（シーケンス座標、ピクセル）。0,0 は画面中央。
    pub x: f64,
    pub y: f64,
    /// 拡大率。1 = 素材の 1 画素がタイムラインの 1 画素（素材の解像度が基準。グループはそのタイムラインの解像度）。
    /// タイムラインより大きい素材は中央が切り取られて見える。文字のクリップは使わない（常に 1。大きさで調整する。
    /// `Clip::fold_text_scale`）
    pub scale: f64,
    #[serde(default)]
    pub rotation_deg: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    /// 表示比率: 横・縦の倍率（拡大に掛ける。1 = そのまま。0 で見えない）。横だけ・縦だけ伸び縮みさせる。
    /// 文字のクリップは、比率を掛けた形で文字（グリフ）そのものを描く（描いた画像を引き伸ばさない）
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub aspect_x: f64,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub aspect_y: f64,
}

impl Transform {
    /// 表示比率が 1:1 でないか
    pub fn has_aspect(&self) -> bool {
        self.aspect_x != 1.0 || self.aspect_y != 1.0
    }
}

/// 拡大 100%（素材の 1 画素 = タイムラインの 1 画素）が、素材を画面に収めた大きさの何倍か。
/// 素材 `src_w` x `src_h` をタイムライン `seq_w` x `seq_h` に置くとき。大きさが分からなければ 1
pub fn native_ratio(src_w: u32, src_h: u32, seq_w: u32, seq_h: u32) -> f64 {
    if src_w == 0 || src_h == 0 || seq_w == 0 || seq_h == 0 {
        return 1.0;
    }
    (src_w as f64 / seq_w as f64).max(src_h as f64 / seq_h as f64)
}

/// 手ブレ補正の設定
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Stabilize {
    /// なめらかさ（秒）。大きいほどゆっくりした動きまで抑える（0.2〜5）
    pub smooth_secs: f64,
    /// 拡大率（端を隠す）。None は自動
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
    /// 強さ（0〜100%）。解析した揺れを打ち消す割合（100 で全部、0 で手持ちのまま）。拡大率は強さによらず同じ
    /// （キーフレームで強さを変えても画面の大きさが動かない）。キーフレーム（編集拡張）を打てる（`Param::StabStrength`）
    #[serde(default = "default_hundred", skip_serializing_if = "is_hundred")]
    pub strength: f64,
}

impl Default for Stabilize {
    fn default() -> Self {
        Stabilize { smooth_secs: 1.0, zoom: None, strength: 100.0 }
    }
}

fn default_hundred() -> f64 {
    100.0
}

fn is_hundred(v: &f64) -> bool {
    *v == 100.0
}

fn default_opacity() -> f64 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Marker {
    pub id: String,
    pub time: Rational,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    /// チャプターとして書き出すか
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub chapter: bool,
    /// 表示色（`MARKER_COLORS` の名前。None は既定の黄色）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// 範囲の長さ（0 は時点だけのマーカー）。範囲は `time` から `time + duration` まで
    #[serde(default = "zero_time", skip_serializing_if = "is_zero_time")]
    pub duration: Rational,
}

fn zero_time() -> Rational {
    Rational::ZERO
}

fn is_zero_time(t: &Rational) -> bool {
    *t == Rational::ZERO
}

impl Marker {
    /// 範囲の終わり（時点だけのマーカーは `time`）
    pub fn end(&self) -> Rational {
        self.time + self.duration
    }
}

/// 色 `color`（`MARKER_COLORS` の名前。"yellow" は色なしの既定も含む）のマーカーを時刻順に並べる
pub fn markers_of_color<'a>(markers: &'a [Marker], color: &str) -> Vec<&'a Marker> {
    let mut v: Vec<&Marker> = markers.iter().filter(|m| m.color.as_deref().unwrap_or("yellow") == color).collect();
    v.sort_by(|a, b| a.time.cmp(&b.time));
    v
}

/// 名前の一括適用の対象: 色 `color` のマーカー（None はすべて）を時刻順に
pub fn bulk_targets<'a>(markers: &'a [Marker], color: Option<&str>) -> Vec<&'a Marker> {
    match color {
        Some(c) => markers_of_color(markers, c),
        None => {
            let mut v: Vec<&Marker> = markers.iter().collect();
            v.sort_by(|a, b| a.time.cmp(&b.time));
            v
        }
    }
}

/// 貼り付けた複数行のテキストを、マーカーの名前の列にする（各行の前後の空白を取る）。
/// `skip_blank` で空行を飛ばす（飛ばさないと空の名前になる）。`strip_numbers` で行頭の番号（"1. " "01) " "M3 " など）を外す
pub fn marker_name_lines(text: &str, skip_blank: bool, strip_numbers: bool) -> Vec<String> {
    let mut v: Vec<String> = text.lines().map(|l| l.trim()).map(|l| if strip_numbers { strip_line_number(l) } else { l }.to_string()).collect();
    // 末尾の空行（コピーで付く改行）はいつも外す
    while v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    if skip_blank {
        v.retain(|l| !l.is_empty());
    }
    v
}

/// 行頭の番号を外す: 「1. 」「01) 」「1 - 」「M3 」「#2 」「3: 」など。番号だけの行はそのまま
fn strip_line_number(l: &str) -> &str {
    let b = l.trim_start_matches(['#', 'M', 'm']);
    let digits = b.len() - b.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits > 3 {
        return l;
    }
    let rest = &b[digits..];
    let after = rest.trim_start_matches(['.', ')', ':', '-', '．', '）', '、', '　']);
    // 番号の後に区切りか空白がないもの（"1st" など）は外さない
    if after.len() == rest.len() && !rest.starts_with(char::is_whitespace) {
        return l;
    }
    let after = after.trim_start();
    if after.is_empty() { l } else { after }
}

/// マーカーの色（名前, RGB）
pub const MARKER_COLORS: &[(&str, [u8; 3])] = &[
    ("yellow", [255, 205, 0]),
    ("green", [80, 200, 90]),
    ("red", [235, 70, 70]),
    ("purple", [180, 110, 230]),
    ("orange", [255, 140, 40]),
    ("blue", [70, 140, 255]),
    ("cyan", [60, 210, 220]),
    ("white", [235, 235, 235]),
];

// ---------------------------------------------------------------------------
// 文字起こし
// ---------------------------------------------------------------------------

/// 1 つの素材の、ある範囲を文字起こしした結果。時刻はすべて**素材内の時刻**（コンテナ先頭 = 0）。
/// シーケンス上の時刻へはアングルのオフセットやクリップの配置から変換する（`transcript.rs`）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Transcript {
    pub id: String,
    pub media_id: String,
    /// 使用した音声ストリーム（`None` なら最初の音声ストリーム）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_index: Option<u32>,
    /// 文字起こしした範囲（素材内の時刻）
    pub range_start: Rational,
    pub range_end: Rational,
    /// 言語コード（`ja` など）。自動判定の場合は判定結果。
    #[serde(default)]
    pub language: String,
    /// 使用したモデル名（情報用）
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub segments: Vec<TranscriptSegment>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TranscriptSegment {
    pub start: Rational,
    pub end: Rational,
    pub text: String,
    /// 字幕として使わない（誤認識などを非表示にする）
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

// ---------------------------------------------------------------------------
// ヘルパー
// ---------------------------------------------------------------------------

impl Project {
    /// プロジェクトの中の LUT（.cube）のパスを 1 つずつ渡す: すべてのタイムライン・グループのクリップの色補正（全ノード・キーフレームの LUT）と、
    /// プロジェクト・タイムラインの設定のグループのグレード（前・後のノード）
    pub fn lut_paths_mut(&mut self, f: &mut dyn FnMut(&mut String)) {
        let groups = |g: &mut Vec<crate::color::ColorGroup>, f: &mut dyn FnMut(&mut String)| {
            for g in g.iter_mut() {
                g.pre.lut_paths_mut(f);
                g.post.lut_paths_mut(f);
            }
        };
        groups(&mut self.settings.color_groups, f);
        for s in &mut self.sequences {
            groups(&mut s.settings.color_groups, f);
            for c in s.tracks.iter_mut().flat_map(|t| t.clips.iter_mut()) {
                if let Some(cc) = c.color.as_mut() {
                    cc.lut_paths_mut(f);
                }
            }
        }
    }

    /// 使っている LUT のパス（重ねない。見つけた順）
    pub fn lut_paths(&self) -> Vec<String> {
        fn node(c: &ColorCorrection, out: &mut Vec<String>) {
            for p in c.lut.iter().map(|l| &l.path).chain(&c.lut_keys) {
                if !p.is_empty() && !out.contains(p) {
                    out.push(p.clone());
                }
            }
            for n in &c.nodes {
                node(n, out);
            }
        }
        let mut out = Vec::new();
        let groups = std::iter::once(&self.settings).chain(self.sequences.iter().map(|s| &s.settings)).flat_map(|st| st.color_groups.iter());
        for g in groups {
            node(&g.pre, &mut out);
            node(&g.post, &mut out);
        }
        for c in self.sequences.iter().flat_map(|s| s.tracks.iter()).flat_map(|t| t.clips.iter()) {
            if let Some(cc) = &c.color {
                node(cc, &mut out);
            }
        }
        out
    }

    /// どれかのタイムライン・グループ（マルチカメラを含む）にクリップとして置いている素材と、アニメーションで使っている画像の ID
    pub fn used_media_ids(&self) -> std::collections::HashSet<String> {
        self.sequences
            .iter()
            .flat_map(|s| s.tracks.iter())
            .flat_map(|t| t.clips.iter())
            .filter_map(|c| match &c.source {
                ClipSource::Media { media_id, .. } => Some(media_id.clone()),
                _ => None,
            })
            .chain(self.animations.iter().flat_map(|a| a.media_ids()).map(str::to_string))
            .collect()
    }

    pub fn animation(&self, id: &str) -> Option<&crate::animation::Animation> {
        self.animations.iter().find(|a| a.id == id)
    }

    /// アニメーション `id` を、クリップの境目のトランジションに使っているタイムライン
    pub fn transition_users(&self, id: &str) -> Vec<&Sequence> {
        let used = |c: &Clip| [c.transition_in, c.transition_out].into_iter().flatten().any(|t| t.kind.own() == Some(id));
        self.sequences.iter().filter(|s| s.tracks.iter().flat_map(|t| &t.clips).any(used)).collect()
    }

    /// アニメーション `id` を、文字の出し方・消し方に使っているタイムライン
    pub fn text_users(&self, id: &str) -> Vec<&Sequence> {
        let used = |c: &Clip| c.effects.iter().flat_map(|e| e.own).flatten().any(|n| n.as_str() == id);
        self.sequences.iter().filter(|s| s.tracks.iter().flat_map(|t| &t.clips).any(used)).collect()
    }

    pub fn new(name: impl Into<String>, settings: SequenceSettings) -> Self {
        Project {
            format: FORMAT_ID.to_string(),
            schema_version: SCHEMA_VERSION,
            written_by: crate::written_by(),
            app_version: APP_VERSION.to_string(),
            min_app_version: APP_VERSION.to_string(),
            name: name.into(),
            next_id: 1,
            settings,
            media: Vec::new(),
            sequences: Vec::new(),
            animations: Vec::new(),
            folders: Vec::new(),
            transcripts: Vec::new(),
            html: None,
            collaboration: None,
            lut_files: Vec::new(),
            view: None,
            extra: Map::new(),
        }
    }

    /// `prefix` + 連番 の ID を払い出す。
    pub fn alloc_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}{}", self.next_id);
        self.next_id += 1;
        id
    }

    pub fn media(&self, id: &str) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }

    /// マルチカメラのアングル `angle_id` の音声を読むときの (素材の ID・音声ストリーム・同期位置)。
    /// 音声ストリームはアングルの音声の設定 (`AngleAudio::stream_index`。GUI の文字起こしと同じ)、
    /// 同期位置はマルチカメラの時刻 `at` の区間のもの (`Sequence::angle_offset_at`。途中から合わせ直したアングル)、
    /// `at` がなければアングル全体の同期位置。文字起こし (MCP・CLI) が使う
    pub fn angle_audio_source(&self, angle_id: &str, at: Option<Rational>) -> Option<(String, Option<u32>, Rational)> {
        let (sq, ang) = self.sequences.iter().find_map(|x| x.angle(angle_id).map(|a| (x, a)))?;
        let offset = at.and_then(|t| sq.angle_offset_at(angle_id, t)).unwrap_or(ang.offset);
        Some((ang.media_id, ang.audio.stream_index, offset))
    }

    pub fn folder(&self, id: &str) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// フォルダ `id` が `ancestor` の中にあるか（同じなら true）
    pub fn folder_within(&self, id: &str, ancestor: &str) -> bool {
        let mut cur = Some(id.to_string());
        for _ in 0..=self.folders.len() {
            match cur {
                Some(c) if c == ancestor => return true,
                Some(c) => cur = self.folder(&c).and_then(|f| f.parent.clone()),
                None => return false,
            }
        }
        false
    }

    pub fn sequence(&self, id: &str) -> Option<&Sequence> {
        self.sequences.iter().find(|s| s.id == id)
    }

    pub fn sequence_mut(&mut self, id: &str) -> Option<&mut Sequence> {
        self.sequences.iter_mut().find(|s| s.id == id)
    }

    /// タイムライン `seq_id` で色を変えるエフェクト（色補正など。`Clip::changes_color`）を使っているクリップ（クリップの ID。
    /// 中のグループ・マルチカメラで使っているものはそのグループのクリップの ID）。あるあいだは「色拡張」をオフにできない
    pub fn color_users(&self, seq_id: &str) -> Vec<String> {
        fn uses(p: &Project, id: &str, seen: &mut Vec<String>) -> bool {
            if seen.iter().any(|s| s == id) {
                return false;
            }
            seen.push(id.to_string());
            let Some(s) = p.sequence(id) else { return false };
            s.tracks.iter().flat_map(|t| t.clips.iter()).any(|c| c.changes_color() || matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if uses(p, timeline_id, seen)))
        }
        let Some(s) = self.sequence(seq_id) else { return Vec::new() };
        s.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.changes_color() || matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if uses(self, timeline_id, &mut vec![seq_id.to_string()])))
            .map(|c| c.id.clone())
            .collect()
    }

    /// タイムライン `seq_id` でキーフレームを使っているクリップ（中のグループ・マルチカメラで使っているものは、そのグループのクリップの ID）と、
    /// 音声のエフェクトの値にキーフレームを打ったトラック（トラックの ID）、タイムライン全体の音声のエフェクト
    /// (`SequenceSettings::audio_plugins`) の値にキーフレームを打っていれば `seq_id`。クリップは値と外部プラグインのエフェクトの値の両方を数える
    /// (`Clip::has_keyframes`)。あるあいだは「編集拡張」をオフにできない
    pub fn keyframe_users(&self, seq_id: &str) -> Vec<String> {
        use crate::keyframe::plugins_have_keyframes;
        fn uses(p: &Project, id: &str, seen: &mut Vec<String>) -> bool {
            if seen.iter().any(|s| s == id) {
                return false;
            }
            seen.push(id.to_string());
            let Some(s) = p.sequence(id) else { return false };
            s.tracks.iter().any(|t| plugins_have_keyframes(&t.audio_plugins))
                || s.tracks.iter().flat_map(|t| t.clips.iter()).any(|c| c.has_keyframes() || matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if uses(p, timeline_id, seen)))
        }
        let Some(s) = self.sequence(seq_id) else { return Vec::new() };
        let tracks = s.tracks.iter().filter(|t| plugins_have_keyframes(&t.audio_plugins)).map(|t| t.id.clone());
        s.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.has_keyframes() || matches!(&c.source, ClipSource::Sequence { timeline_id, .. } if uses(self, timeline_id, &mut vec![seq_id.to_string()])))
            .map(|c| c.id.clone())
            .chain(tracks)
            .chain(plugins_have_keyframes(&s.settings.audio_plugins).then(|| s.id.clone()))
            .collect()
    }

    /// 新しいグループのグレードの id: プロジェクトのどのタイムラインでも使っていない `g{n}`。
    /// タイムラインごとの連番にすると、貼り付け・グループ化で別のタイムラインの同じ id の (中身の違う) グループに入ってしまう
    pub fn new_color_group_id(&self) -> String {
        let used = |id: &str| self.sequences.iter().any(|s| s.settings.color_groups.iter().any(|g| g.id == id));
        (1..).map(|n| format!("g{n}")).find(|id| !used(id)).unwrap_or_default()
    }

    /// タイムライン `seq_id` の映像を 32-bit float（RGBA32F）で処理するか: 「色拡張」がオン、または色を変えるエフェクトを使っている（中のグループも）
    pub fn color_extended(&self, seq_id: &str) -> bool {
        self.sequence(seq_id).is_some_and(|s| s.settings.color_extended) || !self.color_users(seq_id).is_empty()
    }

    /// クリップの中身の、VR の映像の種類: 素材の種類（`Media::vr_kind`）・グループのタイムライン設定。設定が VR でないグループも、中の映像が
    /// どれも同じ種類の VR の素材をそのまま置いたものなら、その種類（素材の種類をあとから決めたとき）。文字・アニメーションと、混ざったものは平ら
    pub fn content_vr(&self, source: &ClipSource) -> Vr {
        self.content_vr_in(source, 0)
    }

    /// タイムライン `s` の VR の空間に、浮かぶ平らな画面として置くクリップか（VR のタイムラインの、VR の映像でないもの。文字・画像・普通の動画）
    pub fn floats(&self, s: &Sequence, c: &Clip) -> bool {
        s.settings.vr.is_vr() && !c.reframed() && self.content_vr(&c.source).is_flat()
    }

    fn content_vr_in(&self, source: &ClipSource, depth: u32) -> Vr {
        match source {
            ClipSource::Media { media_id, stream_index } => self.media(media_id).map_or(Vr::Flat, |m| m.stream_vr(*stream_index)),
            ClipSource::Text { .. } | ClipSource::Animation { .. } => Vr::Flat,
            ClipSource::Sequence { timeline_id, .. } => {
                let Some(s) = self.sequence(timeline_id).filter(|_| depth < 8) else { return Vr::Flat };
                if s.settings.vr.is_vr() {
                    return s.settings.vr;
                }
                let mut kind = None;
                for c in s.tracks.iter().filter(|t| t.kind == TrackKind::Video).flat_map(|t| &t.clips).filter(|c| !matches!(c.source, ClipSource::Text { .. } | ClipSource::Animation { .. })) {
                    let k = if c.reframed() { Vr::Flat } else { self.content_vr_in(&c.source, depth + 1) };
                    if k.is_flat() || kind.is_some_and(|x| x != k) {
                        return Vr::Flat;
                    }
                    kind = Some(k);
                }
                kind.unwrap_or_default()
            }
        }
    }

    /// シーケンスの長さ（最後のクリップの終端）
    pub fn sequence_duration(&self, seq: &Sequence) -> Rational {
        seq.tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.end()).max().unwrap_or(Rational::ZERO)
    }

    /// クリップの素材の長さ（伸ばせる限りがあるときだけ。文字・静止画・長さの分からない素材は None = いくらでも伸ばせる）
    pub fn clip_source_len(&self, c: &Clip) -> Option<Rational> {
        if c.freeze {
            return None; // 1 枚のフレームを出し続けるだけなので、いくらでも伸ばせる
        }
        match &c.source {
            ClipSource::Media { media_id, .. } => {
                let info = self.media(media_id)?.info.as_ref()?;
                if info.video.as_ref().is_some_and(|v| v.still) { None } else { Some(info.duration) }
            }
            ClipSource::Sequence { timeline_id, .. } => self.sequence(timeline_id).map(|s| self.sequence_duration(s)),
            // アニメーションはくり返すか、最後の絵で止まる
            ClipSource::Text { .. } | ClipSource::Animation { .. } => None,
        }
    }
}

impl Sequence {
    /// アングルとして使うトラック: 映像トラック（下から順）、続いて音声だけのアングルの音声トラック（マルチカメラだけ）
    pub fn angle_tracks(&self) -> impl Iterator<Item = &Track> {
        let multicam = self.kind == SequenceKind::Multicam;
        self.tracks.iter().filter(|t| t.kind == TrackKind::Video).chain(self.tracks.iter().filter(move |t| multicam && t.kind == TrackKind::Audio && t.angle.is_none()))
    }

    /// マルチカメラのアングルの一覧（映像のアングル、続いて音声だけのアングル）
    pub fn angles(&self) -> Vec<Angle> {
        self.angle_tracks().map(|t| self.angle_of(t)).collect()
    }

    pub fn angle(&self, id: &str) -> Option<Angle> {
        self.angle_tracks().find(|t| t.id == id).map(|t| self.angle_of(t))
    }

    /// 音声トラックがどのアングルの音声か（マルチカメラだけ。組の映像トラックの ID、音声だけのアングルは自分の ID）
    pub fn audio_angle_of<'a>(&self, t: &'a Track) -> Option<&'a str> {
        (self.kind == SequenceKind::Multicam && t.kind == TrackKind::Audio).then(|| t.angle.as_deref().unwrap_or(&t.id))
    }

    /// アングル `angle_id` の音声トラック（マルチカメラだけ）
    pub fn angle_audio_tracks<'a>(&'a self, angle_id: &'a str) -> impl Iterator<Item = &'a Track> + 'a {
        self.tracks.iter().filter(move |t| self.audio_angle_of(t) == Some(angle_id))
    }

    /// アングル `id` の、映像トラック（音声だけのアングルは音声トラック）と組の音声トラックの番号
    pub fn angle_track_indices(&self, id: &str) -> Vec<usize> {
        (0..self.tracks.len()).filter(|&i| self.tracks[i].id == id || self.audio_angle_of(&self.tracks[i]) == Some(id)).collect()
    }

    /// アングル `id` の音声の、時刻 `t` 付近の同期位置（組の音声トラックのクリップ。音声をずらしていなければ映像と同じ）
    pub fn angle_audio_offset_at(&self, id: &str, t: Rational) -> Option<Rational> {
        let tr = self.angle_audio_tracks(id).next()?;
        let c = tr.clips.iter().rev().find(|c| c.start <= t).or(tr.clips.first())?;
        Some(c.start - c.source_in)
    }

    /// トラックをアングルとして見る
    fn angle_of(&self, t: &Track) -> Angle {
        let audio = if t.kind == TrackKind::Audio { Some(t) } else { self.angle_audio_tracks(&t.id).next() };
        let media = |t: &Track| {
            t.clips.iter().find_map(|c| match &c.source {
                ClipSource::Media { media_id, stream_index } => Some((media_id.clone(), *stream_index, c.start - c.source_in)),
                _ => None,
            })
        };
        let (media_id, _, offset) = media(t).unwrap_or((String::new(), None, Rational::ZERO));
        let stream_index = audio.and_then(media).and_then(|m| m.1);
        Angle {
            id: t.id.clone(),
            name: t.name.clone(),
            media_id,
            offset,
            video_enabled: t.kind == TrackKind::Video && !t.muted,
            // 音声トラックが複数あるアングルは、どれかがミックスに入っていれば「音声あり」
            audio: AngleAudio { enabled: self.angle_audio_tracks(&t.id).any(|a| !a.muted), gain_db: audio.map(|a| a.gain_db).unwrap_or(0.0), stream_index },
            has_video: t.kind == TrackKind::Video,
            audio_track: audio.map(|a| a.id.clone()),
        }
    }

    /// アングルの番号（0 から）
    pub fn angle_index(&self, id: &str) -> Option<usize> {
        self.angle_tracks().position(|t| t.id == id)
    }

    /// アングル `id` のネスト内の時刻 `t` の中身（クリップがなければ None）
    pub fn angle_at(&self, id: &str, t: Rational) -> Option<AngleHit> {
        let tr = self.track(id)?;
        let c = &tr.clips[tr.clip_index_at(t)?];
        let ClipSource::Media { media_id, stream_index } = &c.source else { return None };
        Some(AngleHit {
            media_id: media_id.clone(),
            stream_index: *stream_index,
            // 逆再生のクリップは後ろから読む（`Clip::media_time_f64`）
            media_time: if c.reverse { Rational::from_seconds_f64(c.media_time_f64(t.as_f64(), self.settings.frame_secs()), 1_000_000) } else { c.local_time(t) },
            offset: c.start - c.source_in,
            clip_id: c.id.clone(),
            muted: c.muted,
            gain_db: c.gain_db,
        })
    }

    /// アングル `id` の時刻 `t` 付近の同期位置（アングルがなければ 0）
    pub fn angle_offset(&self, id: &str, t: Rational) -> Rational {
        self.angle_offset_at(id, t).unwrap_or(Rational::ZERO)
    }

    /// アングル `id` の、時刻 `t` を含む（なければ直前の）クリップが 2 つ目以降なら、その開始時刻（途中で分けた区間の始まり）
    pub fn angle_cut_at(&self, id: &str, t: Rational) -> Option<Rational> {
        let tr = self.track(id)?;
        let i = tr.clips.iter().rposition(|c| c.start <= t)?;
        (i > 0).then(|| tr.clips[i].start)
    }

    /// アングル `id` のクリップの切れ目（2 つ目以降のクリップの開始時刻）
    pub fn angle_cuts(&self, id: &str) -> Vec<Rational> {
        self.track(id).map(|t| t.clips.iter().skip(1).map(|c| c.start).collect()).unwrap_or_default()
    }

    /// アングル `id` の時刻 `t` 付近の同期位置（その時刻のクリップ、なければ直前・最初のクリップのもの）
    pub fn angle_offset_at(&self, id: &str, t: Rational) -> Option<Rational> {
        let tr = self.track(id)?;
        let c = tr.clips.iter().rev().find(|c| c.start <= t).or(tr.clips.first())?;
        Some(c.start - c.source_in)
    }

    pub fn track(&self, id: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    /// ラウドネスを揃える設定のある、音声トラックのクリップがあるか
    pub fn has_clip_loudness(&self) -> bool {
        self.tracks.iter().filter(|t| t.kind == TrackKind::Audio).any(|t| t.clips.iter().any(|c| c.loudness.is_some()))
    }

    pub fn find_clip(&self, clip_id: &str) -> Option<(usize, usize)> {
        for (ti, t) in self.tracks.iter().enumerate() {
            if let Some(ci) = t.clips.iter().position(|c| c.id == clip_id) {
                return Some((ti, ci));
            }
        }
        None
    }
}

impl Track {
    pub fn new(id: String, kind: TrackKind, name: impl Into<String>) -> Self {
        Track { id, kind, name: name.into(), muted: false, gain_db: 0.0, locked: false, angle: None, legacy_audio_off: false, matte: None, clips: Vec::new(), audio_plugins: Vec::new(), extra: Map::new() }
    }

    /// `t` を含むクリップの位置（start <= t < end）
    pub fn clip_index_at(&self, t: Rational) -> Option<usize> {
        self.clips.iter().position(|c| c.start <= t && t < c.end())
    }

    pub fn sort_clips(&mut self) {
        self.clips.sort_by(|a, b| a.start.cmp(&b.start));
    }
}

#[cfg(test)]
mod track_name_tests {
    use super::{Track, TrackKind};

    #[test]
    fn default_track_names() {
        assert_eq!(TrackKind::Video.default_name(1), "Video 1");
        assert_eq!(TrackKind::Audio.default_name(12), "Audio 12");
        let t = |k, n: &str| Track::new(String::new(), k, n);
        // 種類の数 + 1 から、使われている名前は飛ばす（前の形式の名前 V2 / A1 はそのまま、別の名前として扱う）
        let tracks = vec![t(TrackKind::Video, "Video 1"), t(TrackKind::Video, "V2"), t(TrackKind::Audio, "Video 3"), t(TrackKind::Audio, "A1")];
        assert_eq!(TrackKind::Video.next_default_name(&tracks), "Video 4");
        assert_eq!(TrackKind::Audio.next_default_name(&tracks), "Audio 3");
        assert_eq!(TrackKind::Audio.next_default_name(&[]), "Audio 1");
    }
}

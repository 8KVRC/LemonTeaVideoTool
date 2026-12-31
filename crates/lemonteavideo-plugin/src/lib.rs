//! 外部プラグインのホスト（OpenFX・CLAP・VST3・LTV）とプラグインの管理。設計は `docs/PLUGINS.md`。
//!
//! - 形式ごとのホスト: `ofx`（映像のエフェクト）、`clap`・`vst3`（音声のエフェクト）、`ltv`（このアプリ独自: 映像のエフェクト・
//!   音声の出力・書き出しのあと・素材の読み込み）。素材の読み込みの変換（中間ファイル・ffmpeg.exe でまとめる）は `import`。C の型は `*_abi.rs`（std だけに依存。見本・試験用のプラグインも使う）
//! - 探す・調べる・一覧の保存は `scan`、使えるプラグインの一覧とエフェクトの実体を作るのは `registry`
//! - FFmpeg・GPU・画面に依存しない（render・playback・editor から使う）

// ほかの OS では、Windows でだけ使う部品が余る (docs/PORTING.md)
#![cfg_attr(not(windows), allow(dead_code))]

#[macro_use]
extern crate lemonteavideo_i18n;

pub mod ai;
pub mod ara_abi;
pub mod b64;
pub mod clap;
pub mod clap_abi;
pub mod colour;
pub mod dll;
pub mod gm;
pub mod outputs;
pub mod import;
pub mod live;
pub mod ltv;
pub mod ltv_abi;
pub mod ofx;
pub mod ofx_abi;
pub mod registry;
pub mod song;
pub mod scan;
pub mod threads;
pub mod trust;
pub mod vst3;
pub mod vst3_abi;
pub mod window;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, String>;

/// プラグインの形式
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Ofx,
    Clap,
    Vst3,
    Ltv,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Ofx, Format::Clap, Format::Vst3, Format::Ltv];

    /// ID の頭（`ofx:` など）
    pub fn prefix(self) -> &'static str {
        match self {
            Format::Ofx => "ofx",
            Format::Clap => "clap",
            Format::Vst3 => "vst3",
            Format::Ltv => "ltv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Ofx => "OpenFX",
            Format::Clap => "CLAP",
            Format::Vst3 => "VST3",
            Format::Ltv => "LTV",
        }
    }

    pub fn from_prefix(s: &str) -> Option<Format> {
        Self::ALL.into_iter().find(|f| f.prefix() == s)
    }

    /// ファイルの拡張子から（`.ofx` / `.clap` / `.vst3` / `.ltvplugin`）
    pub fn of_path(p: &std::path::Path) -> Option<Format> {
        let e = p.extension()?.to_str()?.to_ascii_lowercase();
        match e.as_str() {
            "ofx" => Some(Format::Ofx),
            "clap" => Some(Format::Clap),
            "vst3" => Some(Format::Vst3),
            "ltvplugin" => Some(Format::Ltv),
            _ => None,
        }
    }
}

/// プラグインの種類（どこで使えるか）
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 映像のエフェクト（クリップに付ける）
    VideoEffect,
    /// 音声のエフェクト（クリップ・トラックに付ける）
    AudioEffect,
    /// 音源（音声編集で使う）
    Instrument,
    /// 音声の出力（LTV）
    AudioOutput,
    /// 書き出しのあと（LTV）
    PostExport,
    /// 素材の読み込み（LTV。FFmpeg で読めない形式を、読み込むときに変換する。`import`）
    MediaImport,
    /// そのほか（使えない）
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::VideoEffect => tr!("映像のエフェクト"),
            Kind::AudioEffect => tr!("音声のエフェクト"),
            Kind::Instrument => tr!("音源 (音声編集で使います)"),
            Kind::AudioOutput => tr!("音声の出力"),
            Kind::PostExport => tr!("書き出しのあと"),
            Kind::MediaImport => tr!("素材の読み込み"),
            Kind::Other => tr!("そのほか (使えません)"),
        }
    }
}

/// 値の種類
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    Float,
    Int,
    Bool,
    /// 選択（値は選択肢の番号。VST3 の段階のある値は、正規化した値を段階の数で割った番号）
    Choice,
    Text,
    Path,
    Folder,
}

impl ParamKind {
    pub fn is_text(self) -> bool {
        matches!(self, ParamKind::Text | ParamKind::Path | ParamKind::Folder)
    }
}

/// プラグインの値の説明
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ParamInfo {
    /// 保存に使う鍵（`PluginEffect::params` の鍵）
    pub key: String,
    pub name: String,
    pub kind: ParamKind,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unit: String,
    /// まとまり（OpenFX の色・2D の値の名前など。空なら単独）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// 画面に出さない（隠し・読むだけの値）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// キーフレームを打てる
    #[serde(default = "yes")]
    pub animates: bool,
    /// VST3: 正規化した値（0〜1）で持つ（表示も 0〜1）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub normalized: bool,
    /// OpenFX: 既定の値が、素材の大きさに対する割合（1 = 幅・2 = 高さ。0 は値そのまま）。画面には `sized` で直した値を出す
    #[serde(default, skip_serializing_if = "is_zero")]
    pub frac: u8,
}

fn is_zero(v: &u8) -> bool {
    *v == 0
}

fn yes() -> bool {
    true
}

impl ParamInfo {
    /// 範囲・既定の値が無限大・NaN なら、使える値に直す（そのままだと調べた結果を JSON で渡せず、ファイルのプラグインが全部読めなくなる）
    pub(crate) fn finite(mut self) -> Self {
        if !self.default.is_finite() {
            self.default = if self.min.is_finite() { self.min } else if self.max.is_finite() { self.max } else { 0.0 };
        }
        if !self.min.is_finite() {
            self.min = self.default.min(-1000.0);
        }
        if !self.max.is_finite() {
            self.max = self.default.max(1000.0);
        }
        self
    }

    pub fn float(key: &str, name: &str, min: f64, max: f64, default: f64) -> Self {
        ParamInfo { key: key.into(), name: name.into(), kind: ParamKind::Float, min, max, default, choices: vec![], default_text: String::new(), unit: String::new(), group: String::new(), hidden: false, animates: true, normalized: false, frac: 0 }
    }

    /// 割合で書かれた既定の値を、素材の大きさ `size`（幅, 高さ）での値に直したもの
    pub fn sized(mut self, size: (f64, f64)) -> Self {
        self.default *= axis_len(self.frac, size);
        self.frac = 0;
        self
    }
}

/// 調べたプラグイン 1 つ
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PluginInfo {
    /// 「形式:プラグインの ID」
    pub id: String,
    pub format: Format,
    pub kind: Kind,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// 読み込むファイル（VST3 のフォルダの形は中の DLL）
    pub path: PathBuf,
    /// 一覧に出すファイル（VST3 のフォルダの形はフォルダ）
    #[serde(default)]
    pub bundle: PathBuf,
    #[serde(default)]
    pub params: Vec<ParamInfo>,
    /// プラグインの画面がある
    #[serde(default)]
    pub has_gui: bool,
    /// 音声の入力・出力のチャンネル（メインのもの）
    #[serde(default)]
    pub channels: (u32, u32),
    /// 遅れ（サンプル。調べたとき）
    #[serde(default)]
    pub latency: u32,
    /// クリップの音声をまるごと渡して、クリップごとに編集できる（ARA2。`kind` が `Other` なら、それ専用）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ara: bool,
    /// そのほかの情報（画面の詳しい情報に並べる）
    #[serde(default)]
    pub details: Vec<(String, String)>,
    /// 素材の読み込み（LTV 1.4）: ファイルごとに利用者に聞く値（`params` はプラグインの設定の値）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_params: Vec<ParamInfo>,
    /// 文（名前・説明・値の名前・選択肢・単位）を書いた言語（LTV 1.8。空なら分からない）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    /// 文の訳（言語 → 原文 → 訳。LTV 1.8 の `translate` に、調べたときに聞いたもの）。画面には `localized` で直したものを出す
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub translations: BTreeMap<String, BTreeMap<String, String>>,
}

/// 文 `s`（`language` で書いたもの）の、今の画面の言語の訳（原文のままでよければ None）。
/// 今の言語の訳がなければ英語の訳を使う（原文の言語が分からないときは使わない）
pub(crate) fn translated<'a>(language: &str, translations: &'a BTreeMap<String, BTreeMap<String, String>>, s: &str) -> Option<&'a str> {
    let now = lemonteavideo_i18n::lang().base().code();
    if now == language {
        return None;
    }
    let get = |l: &str| translations.get(l).and_then(|m| m.get(s)).map(String::as_str);
    get(now).or_else(|| if language.is_empty() { None } else { get("en") })
}

impl PluginInfo {
    /// ARA2 専用（音声編集の音声のトラックで、クリップをまるごと渡すときだけ使える。流れてくる音に掛けるふつうのエフェクトとしては動かず、落ちるものもある）
    pub fn ara_only(&self) -> bool {
        self.ara && self.kind == Kind::Other
    }

    /// 画面に出す、種類の名前
    pub fn kind_label(&self) -> &'static str {
        if self.ara_only() { tr!("音声のエフェクト (ARA2 専用)") } else { self.kind.label() }
    }

    /// 訳す文（名前・説明・値の名前・選択肢・単位）
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        let params = self.params.iter().chain(&self.file_params);
        [&self.name, &self.description].into_iter().chain(params.flat_map(|p| [&p.name, &p.unit].into_iter().chain(&p.choices))).map(String::as_str)
    }

    /// 文を今の画面の言語にしたもの（画面に出すとき。保存する一覧は原文のまま持つ）。訳は外すので、もう一度掛けても変わらない
    pub fn localized(mut self) -> Self {
        let t = std::mem::take(&mut self.translations);
        if t.is_empty() {
            return self;
        }
        let language = std::mem::take(&mut self.language);
        let fix = |s: &mut String| {
            if let Some(x) = translated(&language, &t, s) {
                *s = x.to_string();
            }
        };
        fix(&mut self.name);
        fix(&mut self.description);
        for p in self.params.iter_mut().chain(&mut self.file_params) {
            fix(&mut p.name);
            fix(&mut p.unit);
            p.choices.iter_mut().for_each(fix);
        }
        self
    }
}

/// 画素の値（RGBA の順、ストレートアルファ、左上から）。10 ビット以上のタイムラインでは 16 ビットで渡す（A100）
#[derive(Clone, Debug, PartialEq)]
pub enum Pixels {
    Rgba8(Vec<u8>),
    Rgba16(Vec<u16>),
}

/// 映像のエフェクトの入出力の画像
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

impl Default for Image {
    fn default() -> Self {
        Image { width: 0, height: 0, pixels: Pixels::Rgba8(Vec::new()) }
    }
}

impl Image {
    pub fn rgba8(width: u32, height: u32, data: Vec<u8>) -> Self {
        Image { width, height, pixels: Pixels::Rgba8(data) }
    }

    pub fn rgba16(width: u32, height: u32, data: Vec<u16>) -> Self {
        Image { width, height, pixels: Pixels::Rgba16(data) }
    }

    /// 16 ビットの画像
    pub fn is_deep(&self) -> bool {
        matches!(self.pixels, Pixels::Rgba16(_))
    }

    /// 値の数（画素数 × 4）
    pub fn len(&self) -> usize {
        match &self.pixels {
            Pixels::Rgba8(d) => d.len(),
            Pixels::Rgba16(d) => d.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 0〜1 の float にして `out` に入れる（float に対応したプラグインに渡す。16 ビットの画像は 16 ビットの精度のまま）
    pub fn to_f32(&self, out: &mut Vec<f32>) {
        out.clear();
        match &self.pixels {
            Pixels::Rgba8(d) => out.extend(d.iter().map(|&v| v as f32 / 255.0)),
            Pixels::Rgba16(d) => out.extend(d.iter().map(|&v| v as f32 / 65535.0)),
        }
    }

    /// float（0〜1 で切る）から今の深さで書き戻す
    pub fn set_f32(&mut self, src: &[f32]) {
        match &mut self.pixels {
            Pixels::Rgba8(d) => d.iter_mut().zip(src).for_each(|(d, s)| *d = (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
            Pixels::Rgba16(d) => d.iter_mut().zip(src).for_each(|(d, s)| *d = (s.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16),
        }
    }

    /// 8 ビットにした写し（8 ビットだけのプラグインに渡す）
    pub fn to_u8(&self) -> Vec<u8> {
        match &self.pixels {
            Pixels::Rgba8(d) => d.clone(),
            Pixels::Rgba16(d) => d.iter().map(|&v| ((v as u32 + 128) / 257) as u8).collect(),
        }
    }

    /// 8 ビットの値から今の深さで書き戻す
    pub fn set_u8(&mut self, src: &[u8]) {
        match &mut self.pixels {
            Pixels::Rgba8(d) => d.copy_from_slice(src),
            Pixels::Rgba16(d) => d.iter_mut().zip(src).for_each(|(d, &s)| *d = s as u16 * 257),
        }
    }
}

/// 渡す画素の値の色（LTV の `LTV_PRIMARIES_*`・`LTV_TRANSFER_*` と同じ値。A85）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorInfo {
    pub primaries: u32,
    pub transfer: u32,
    /// SDR の白（203 nits）の信号の値（SDR は 1、PQ は約 0.58、HLG は 0.75）
    pub sdr_white: f32,
    /// タイムラインの HDR のピークの明るさ（nits。SDR は 0）
    pub peak_nits: f32,
}

impl Default for ColorInfo {
    /// SDR・BT.709（HDR を理解しないプラグインには、HDR のタイムラインでもこれに直して渡す）
    fn default() -> Self {
        ColorInfo { primaries: ltv_abi::LTV_PRIMARIES_BT709, transfer: ltv_abi::LTV_TRANSFER_SDR, sdr_white: 1.0, peak_nits: 0.0 }
    }
}

/// 映像のエフェクトに渡す、そのフレームの情報
pub struct VideoCtx<'a> {
    /// クリップの素材の中の時刻（秒）
    pub time: f64,
    pub frame_rate: f64,
    /// タイムラインの解像度
    pub sequence_size: (u32, u32),
    /// 渡す画像の、素材の元の解像度に対する倍率（画像の幅 / 素材の幅。1 なら元の解像度）。プレビューは画面の大きさに縮めて
    /// 渡すので 1 より小さい。画素の単位の値（ぼかしの半径など）はこの倍率を掛けて使うと、プレビューと書き出しで同じ見た目になる
    pub render_scale: f64,
    pub values: &'a BTreeMap<String, f64>,
    pub text: &'a BTreeMap<String, String>,
    /// 渡す画素の値の色（HDR を理解しないプラグインには SDR に直して渡すので、いつも SDR）
    pub color: ColorInfo,
}

/// 映像のエフェクトの実体（クリップのエフェクト 1 つに 1 つ）
pub trait VideoEffect: Send {
    /// 画像をその場で書き換える
    fn render(&mut self, img: &mut Image, ctx: &VideoCtx) -> Result<()>;
    /// HDR の信号（PQ / HLG）をそのまま受け取る。false なら、HDR のタイムラインでは合成が SDR に直して渡し、結果を戻す（A85）
    fn hdr_aware(&self) -> bool {
        false
    }
}

/// 音声のエフェクトの実体
pub trait AudioEffect: Send {
    /// 遅れ（サンプル）
    fn latency(&self) -> u32;
    /// 中に残った音を捨てる（シーク・再生の始め）
    fn reset(&mut self);
    /// `buf`（インターリーブ、`channels` チャンネル）をその場で処理する。`values` は今の値（変わったものだけプラグインに送る）
    fn process(&mut self, buf: &mut [f32], channels: usize, values: &BTreeMap<String, f64>);
    /// 状態を取り出す
    fn save_state(&mut self) -> Option<Vec<u8>>;
    /// 状態を入れる
    fn load_state(&mut self, data: &[u8]) -> bool;
    /// 今の値（状態を入れたあとの値を読むなど）
    fn values(&mut self) -> BTreeMap<String, f64>;
    /// 処理するチャンネルの数（インターリーブの頭から。これより後ろのチャンネルはそのまま残り、ミキサーが遅れの分だけ遅らせる）
    fn channels(&self) -> usize;
}

/// ステレオまでのプラグインを 2ch ずつに掛ける（`PluginChannels::Pairs`）: 同じ設定の実体を組の数だけ持ち、
/// L/R・C/LFE・後ろ・横の順に 1 つずつ掛ける。余った 1ch はモノラル（両側に同じ音）で渡して左を戻す
pub struct PairedAudio {
    insts: Vec<Box<dyn AudioEffect>>,
    total: usize,
    tmp: Vec<f32>,
}

impl PairedAudio {
    /// `insts` は組の数（`total` / 2 の切り上げ）だけの実体。最初の実体の値・状態を代表にする
    pub fn new(insts: Vec<Box<dyn AudioEffect>>, total: usize) -> Self {
        PairedAudio { insts, total, tmp: Vec::new() }
    }
}

impl AudioEffect for PairedAudio {
    fn latency(&self) -> u32 {
        self.insts.iter().map(|i| i.latency()).max().unwrap_or(0)
    }

    fn reset(&mut self) {
        self.insts.iter_mut().for_each(|i| i.reset());
    }

    fn process(&mut self, buf: &mut [f32], channels: usize, values: &BTreeMap<String, f64>) {
        let frames = buf.len() / channels.max(1);
        for (k, inst) in self.insts.iter_mut().enumerate() {
            let c0 = k * 2;
            if c0 >= channels {
                break;
            }
            let pair = c0 + 1 < channels;
            self.tmp.clear();
            for f in 0..frames {
                let l = buf[f * channels + c0];
                self.tmp.push(l);
                self.tmp.push(if pair { buf[f * channels + c0 + 1] } else { l });
            }
            inst.process(&mut self.tmp, 2, values);
            for f in 0..frames {
                buf[f * channels + c0] = self.tmp[f * 2];
                if pair {
                    buf[f * channels + c0 + 1] = self.tmp[f * 2 + 1];
                }
            }
        }
    }

    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.insts.first_mut()?.save_state()
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        self.insts.iter_mut().fold(true, |ok, i| i.load_state(data) && ok)
    }

    fn values(&mut self) -> BTreeMap<String, f64> {
        self.insts.first_mut().map(|i| i.values()).unwrap_or_default()
    }

    fn channels(&self) -> usize {
        self.total
    }
}

pub fn app_name() -> &'static str {
    "LemonTea Video Tool"
}

pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// C の固定長の文字の枠から
pub(crate) fn fixed_str(s: &[std::ffi::c_char]) -> String {
    let b: Vec<u8> = s.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&b).into_owned()
}

/// インターリーブの音をプラグインのチャンネル（`pc` 本の別々の列）にする。足りないチャンネルは最後のチャンネルを使う。
/// `map[c]` はプラグインの c 本目に渡すミックスのチャンネル（空なら同じ番号。VST3 のスピーカーの並びに合わせる）
pub(crate) fn deinterleave(buf: &[f32], channels: usize, pc: usize, frames: usize, out: &mut [Vec<f32>], map: &[usize]) {
    for (c, o) in out.iter_mut().enumerate().take(pc) {
        o.clear();
        let src = map.get(c).copied().unwrap_or(c).min(channels.saturating_sub(1));
        o.extend((0..frames).map(|i| buf[i * channels + src]));
    }
}

/// 割合の値に掛ける長さ（`ParamInfo::frac`。1 = 幅・2 = 高さ・0 は 1 倍）
pub(crate) fn axis_len(frac: u8, size: (f64, f64)) -> f64 {
    match frac {
        1 => size.0,
        2 => size.1,
        _ => 1.0,
    }
}

/// プラグインの出力（`pc` 本）をインターリーブに戻す（プラグインより多いチャンネルはそのまま。モノラルのミックスに
/// ステレオのプラグインなら最初のチャンネルを使う）
pub(crate) fn interleave(src: &[Vec<f32>], pc: usize, buf: &mut [f32], channels: usize, frames: usize, map: &[usize]) {
    for c in 0..channels.min(pc) {
        let d = map.get(c).copied().unwrap_or(c).min(channels - 1);
        for i in 0..frames {
            buf[i * channels + d] = src[c][i];
        }
    }
    if pc == 1 && channels >= 2 {
        // モノラルのプラグインをステレオ以上のミックスに: 2ch 目にも同じ音
        for i in 0..frames {
            buf[i * channels + 1] = src[0][i];
        }
    }
}

#[cfg(test)]
mod param_tests {
    use super::*;

    #[test]
    fn non_finite_ranges_survive_json() {
        let p = ParamInfo::float("a", "a", f64::NEG_INFINITY, f64::INFINITY, f64::NAN).finite();
        assert_eq!((p.min, p.max, p.default), (-1000.0, 1000.0, 0.0));
        let back: ParamInfo = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.max, 1000.0);
        let q = ParamInfo::float("b", "b", 0.0, 5.0, 2.0);
        assert_eq!(q.clone().finite(), q);
    }
}

#[cfg(test)]
mod format_tests {
    use super::Format;
    use std::path::Path;

    /// LTV プラグインの拡張子は .ltvplugin だけ (前の .ltv は読まない)
    #[test]
    fn ltv_extension() {
        assert_eq!(Format::of_path(Path::new("a.ltvplugin")), Some(Format::Ltv));
        assert_eq!(Format::of_path(Path::new("A.LTVPLUGIN")), Some(Format::Ltv));
        assert_eq!(Format::of_path(Path::new("a.ltv")), None);
        assert_eq!(Format::of_path(Path::new("a.ltvproj")), None);
    }
}

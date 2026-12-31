//! 内蔵のシンセサイザー。値の一覧は `PARAMS`、音色は `PRESETS`。打楽器の音色（`drums…`）は `drums` が波形を作って、サンプラーで鳴らす。
//!
//! 1 つの音: 発振器 2 つ（少しずつずらした写しを 7 本まで）+ 1 オクターブ下 + ノイズ → 歪み → フィルター → 音量。

mod drums;
mod wave;

use crate::Float;
use crate::event::{Event, Instrument, Kind};
use crate::fx::{Param, Scale, db};
use crate::sampler::Sampler;
use std::collections::BTreeMap;
use wave::pick as table;

const fn p(key: &'static str, label: &'static str, lo: f64, hi: f64, default: f64, unit: &'static str) -> Param {
    Param { key, label, lo, hi, default, unit, scale: Scale::Linear }
}
const fn log(key: &'static str, label: &'static str, lo: f64, hi: f64, default: f64, unit: &'static str) -> Param {
    Param { key, label, lo, hi, default, unit, scale: Scale::Log }
}
const fn pick(key: &'static str, label: &'static str, items: &'static [&'static str], default: f64) -> Param {
    Param { key, label, lo: 0.0, hi: items.len() as f64 - 1.0, default, unit: "", scale: Scale::Choice(items) }
}

const WAVES: &[&str] = &[nt!("サイン波"), nt!("三角波"), nt!("ノコギリ波"), nt!("矩形波")];
const FILTERS: &[&str] = &[nt!("ローパス 12 dB"), nt!("ローパス 24 dB"), nt!("ハイパス"), nt!("バンドパス"), nt!("使わない")];

macro_rules! params {
    ($($id:ident: $p:expr,)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy)]
        enum K { $($id),* }
        /// 値の一覧（画面・AI は、ここから欄を作る）
        pub const PARAMS: &[Param] = &[$($p),*];
        #[cfg(test)]
        const NAMES: &[&str] = &[$(stringify!($id)),*];
    };
}

params! {
    a_wave: pick("a_wave", nt!("オシレーター A"), WAVES, 2.0),
    b_wave: pick("b_wave", nt!("オシレーター B"), WAVES, 2.0),
    mix: p("mix", nt!("オシレーターのバランス"), 0.0, 100.0, 0.0, "%"),
    b_semi: Param { key: "b_semi", label: nt!("B のピッチ"), lo: -36.0, hi: 36.0, default: 0.0, unit: nt!("半音"), scale: Scale::Whole },
    b_cent: p("b_cent", nt!("B のファインチューン"), -100.0, 100.0, 0.0, nt!("セント")),
    width: p("width", nt!("パルス幅"), 3.0, 97.0, 50.0, "%"),
    fm: p("fm", nt!("FM の深さ"), 0.0, 100.0, 0.0, "%"),
    fm_env: p("fm_env", nt!("FM のエンベロープ"), 0.0, 100.0, 100.0, "%"),
    sub: p("sub", nt!("サブオシレーター"), 0.0, 100.0, 0.0, "%"),
    noise: p("noise", nt!("ノイズの量"), 0.0, 100.0, 0.0, "%"),
    voices: Param { key: "voices", label: nt!("ユニゾン"), lo: 1.0, hi: 7.0, default: 1.0, unit: "", scale: Scale::Whole },
    detune: p("detune", nt!("デチューン"), 0.0, 100.0, 15.0, nt!("セント")),
    spread: p("spread", nt!("ユニゾンの広がり"), 0.0, 100.0, 60.0, "%"),
    drive: p("drive", nt!("ドライブ"), 0.0, 100.0, 0.0, "%"),
    filter: pick("filter", nt!("フィルター"), FILTERS, 1.0),
    cutoff: log("cutoff", nt!("カットオフ"), 20.0, 20000.0, 8000.0, "Hz"),
    reso: p("reso", nt!("レゾナンス"), 0.0, 100.0, 10.0, "%"),
    env_cut: p("env_cut", nt!("フィルターのエンベロープ"), -100.0, 100.0, 0.0, "%"),
    key_cut: p("key_cut", nt!("フィルターのキーフォロー"), 0.0, 100.0, 30.0, "%"),
    vel_cut: p("vel_cut", nt!("フィルターのベロシティ"), 0.0, 100.0, 20.0, "%"),
    f_attack: log("f_attack", nt!("フィルター: アタック"), 0.0, 10000.0, 2.0, "ms"),
    f_decay: log("f_decay", nt!("フィルター: ディケイ"), 1.0, 20000.0, 400.0, "ms"),
    f_sustain: p("f_sustain", nt!("フィルター: サステイン"), 0.0, 100.0, 0.0, "%"),
    f_release: log("f_release", nt!("フィルター: リリース"), 1.0, 20000.0, 300.0, "ms"),
    attack: log("attack", nt!("音量: アタック"), 0.0, 10000.0, 3.0, "ms"),
    decay: log("decay", nt!("音量: ディケイ"), 1.0, 20000.0, 300.0, "ms"),
    sustain: p("sustain", nt!("音量: サステイン"), 0.0, 100.0, 80.0, "%"),
    release: log("release", nt!("音量: リリース"), 1.0, 20000.0, 150.0, "ms"),
    lfo_hz: log("lfo_hz", nt!("LFO: レート"), 0.02, 40.0, 5.5, "Hz"),
    lfo_delay: log("lfo_delay", nt!("LFO: ディレイ"), 0.0, 5000.0, 0.0, "ms"),
    lfo_pitch: p("lfo_pitch", nt!("LFO: ピッチ"), 0.0, 200.0, 0.0, nt!("セント")),
    lfo_cut: p("lfo_cut", nt!("LFO: カットオフ"), 0.0, 100.0, 0.0, "%"),
    lfo_amp: p("lfo_amp", nt!("LFO: 音量"), 0.0, 100.0, 0.0, "%"),
    lfo_width: p("lfo_width", nt!("LFO: パルス幅"), 0.0, 100.0, 0.0, "%"),
    mono: Param { key: "mono", label: nt!("モノフォニック"), lo: 0.0, hi: 1.0, default: 0.0, unit: "", scale: Scale::Switch },
    glide: log("glide", nt!("ポルタメント"), 0.0, 2000.0, 0.0, "ms"),
    vel: p("vel", nt!("ベロシティ感度"), 0.0, 100.0, 70.0, "%"),
    bend: p("bend", nt!("ピッチベンドの幅"), 0.0, 24.0, 2.0, nt!("半音")),
    level: p("level", nt!("音量"), -36.0, 12.0, 0.0, "dB"),
}

const N: usize = PARAMS.len();

/// 音色
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    values: &'static [(&'static str, f64)],
}

const LEAD: &str = nt!("リード");
const BASS: &str = nt!("ベース");
const PAD: &str = nt!("パッド");
const KEYS: &str = nt!("鍵盤とベル");
const PLUCK: &str = nt!("プラック");
const GAME: &str = nt!("チップチューン");
const FX: &str = nt!("効果音");
/// 打楽器の組
pub const DRUMS: &str = nt!("ドラム");

pub const PRESETS: &[Preset] = &[
    Preset { id: "init", label: nt!("イニシャル"), group: LEAD, values: &[] },
    Preset { id: "saw_lead", label: nt!("ノコギリ波リード"), group: LEAD, values: &[("voices", 5.0), ("detune", 22.0), ("mix", 30.0), ("b_semi", 12.0), ("cutoff", 9000.0), ("env_cut", 15.0), ("glide", 25.0), ("mono", 1.0), ("sustain", 90.0), ("lfo_pitch", 8.0), ("lfo_delay", 350.0), ("release", 180.0)] },
    Preset { id: "square_lead", label: nt!("矩形波リード"), group: LEAD, values: &[("a_wave", 3.0), ("width", 35.0), ("lfo_width", 25.0), ("cutoff", 5000.0), ("env_cut", 25.0), ("mono", 1.0), ("glide", 20.0), ("sustain", 90.0), ("lfo_pitch", 6.0), ("lfo_delay", 300.0)] },
    Preset { id: "soft_lead", label: nt!("ソフトリード"), group: LEAD, values: &[("a_wave", 1.0), ("b_wave", 0.0), ("mix", 40.0), ("b_semi", 12.0), ("cutoff", 4000.0), ("attack", 15.0), ("sustain", 85.0), ("release", 250.0), ("mono", 1.0), ("glide", 35.0), ("lfo_pitch", 12.0), ("lfo_delay", 400.0)] },
    Preset { id: "super_saw", label: nt!("スーパーソー"), group: LEAD, values: &[("b_wave", 2.0), ("mix", 45.0), ("b_semi", 12.0), ("voices", 7.0), ("detune", 38.0), ("spread", 90.0), ("sub", 15.0), ("cutoff", 13000.0), ("key_cut", 20.0), ("sustain", 85.0), ("release", 350.0)] },
    Preset { id: "brass", label: nt!("シンセブラス"), group: LEAD, values: &[("voices", 3.0), ("detune", 14.0), ("cutoff", 700.0), ("env_cut", 50.0), ("f_attack", 45.0), ("f_decay", 500.0), ("f_sustain", 55.0), ("attack", 20.0), ("sustain", 90.0), ("release", 160.0), ("vel_cut", 45.0)] },
    Preset { id: "bass", label: nt!("シンセベース"), group: BASS, values: &[("sub", 45.0), ("cutoff", 350.0), ("reso", 25.0), ("env_cut", 38.0), ("f_decay", 280.0), ("f_sustain", 15.0), ("mono", 1.0), ("sustain", 75.0), ("release", 70.0), ("level", 2.0)] },
    Preset { id: "sub_bass", label: nt!("サブベース"), group: BASS, values: &[("a_wave", 0.0), ("b_wave", 1.0), ("mix", 25.0), ("drive", 18.0), ("filter", 0.0), ("cutoff", 900.0), ("mono", 1.0), ("glide", 25.0), ("sustain", 95.0), ("release", 80.0), ("level", 4.0)] },
    Preset { id: "wide_bass", label: nt!("リースベース"), group: BASS, values: &[("mix", 50.0), ("b_cent", 22.0), ("voices", 3.0), ("detune", 30.0), ("spread", 40.0), ("sub", 35.0), ("cutoff", 900.0), ("reso", 20.0), ("lfo_hz", 0.4), ("lfo_cut", 22.0), ("mono", 1.0), ("sustain", 95.0)] },
    Preset { id: "acid_bass", label: nt!("アシッドベース"), group: BASS, values: &[("cutoff", 260.0), ("reso", 78.0), ("env_cut", 48.0), ("f_decay", 220.0), ("vel_cut", 55.0), ("drive", 25.0), ("mono", 1.0), ("glide", 45.0), ("sustain", 60.0), ("release", 60.0)] },
    Preset { id: "fm_bass", label: nt!("FM ベース"), group: BASS, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("fm", 38.0), ("f_decay", 180.0), ("f_sustain", 12.0), ("filter", 4.0), ("sustain", 45.0), ("decay", 700.0), ("mono", 1.0), ("release", 70.0), ("level", 3.0)] },
    Preset { id: "warm_pad", label: nt!("ウォームパッド"), group: PAD, values: &[("mix", 40.0), ("b_cent", 7.0), ("voices", 5.0), ("detune", 20.0), ("spread", 90.0), ("sub", 15.0), ("cutoff", 1200.0), ("env_cut", 12.0), ("f_attack", 1500.0), ("f_sustain", 60.0), ("attack", 700.0), ("sustain", 90.0), ("release", 1800.0), ("lfo_hz", 0.25), ("lfo_cut", 8.0)] },
    Preset { id: "bright_pad", label: nt!("ブライトパッド"), group: PAD, values: &[("voices", 7.0), ("detune", 28.0), ("spread", 100.0), ("mix", 35.0), ("b_semi", 12.0), ("cutoff", 6500.0), ("attack", 450.0), ("sustain", 90.0), ("release", 1500.0)] },
    Preset { id: "strings", label: nt!("シンセストリングス"), group: PAD, values: &[("voices", 7.0), ("detune", 24.0), ("spread", 100.0), ("filter", 0.0), ("cutoff", 4200.0), ("attack", 180.0), ("sustain", 92.0), ("release", 600.0), ("lfo_pitch", 5.0)] },
    Preset { id: "glass_pad", label: nt!("グラスパッド"), group: PAD, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("b_semi", 19.0), ("fm", 18.0), ("fm_env", 40.0), ("f_decay", 4000.0), ("voices", 3.0), ("detune", 12.0), ("spread", 90.0), ("filter", 4.0), ("attack", 300.0), ("sustain", 80.0), ("release", 2200.0)] },
    Preset { id: "breath_pad", label: nt!("ブレスパッド"), group: PAD, values: &[("a_wave", 1.0), ("b_wave", 0.0), ("mix", 40.0), ("b_semi", 12.0), ("noise", 22.0), ("filter", 0.0), ("cutoff", 2600.0), ("reso", 25.0), ("voices", 3.0), ("detune", 16.0), ("spread", 80.0), ("attack", 400.0), ("release", 1400.0), ("lfo_pitch", 6.0)] },
    Preset { id: "e_piano", label: nt!("エレクトリックピアノ"), group: KEYS, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("b_semi", 0.0), ("fm", 16.0), ("f_decay", 900.0), ("f_sustain", 8.0), ("sub", 0.0), ("filter", 4.0), ("attack", 1.0), ("decay", 2600.0), ("sustain", 0.0), ("release", 220.0), ("vel", 85.0), ("vel_cut", 70.0), ("lfo_hz", 4.5), ("lfo_amp", 12.0), ("level", 3.0)] },
    Preset { id: "bell", label: nt!("ベル"), group: KEYS, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("b_semi", 17.6), ("fm", 32.0), ("f_decay", 1800.0), ("f_sustain", 10.0), ("filter", 4.0), ("attack", 0.5), ("decay", 3500.0), ("sustain", 0.0), ("release", 1800.0), ("level", 1.0)] },
    Preset { id: "music_box", label: nt!("オルゴール"), group: KEYS, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("b_semi", 36.0), ("mix", 12.0), ("fm", 8.0), ("f_decay", 90.0), ("filter", 4.0), ("attack", 0.5), ("decay", 1400.0), ("sustain", 0.0), ("release", 900.0), ("level", 3.0)] },
    Preset { id: "organ", label: nt!("オルガン"), group: KEYS, values: &[("a_wave", 0.0), ("b_wave", 0.0), ("b_semi", 12.0), ("mix", 45.0), ("sub", 55.0), ("filter", 4.0), ("drive", 22.0), ("attack", 4.0), ("sustain", 100.0), ("release", 60.0), ("vel", 0.0), ("lfo_hz", 6.2), ("lfo_pitch", 7.0), ("lfo_amp", 10.0)] },
    Preset { id: "pluck", label: nt!("シンセプラック"), group: PLUCK, values: &[("voices", 5.0), ("detune", 16.0), ("spread", 80.0), ("cutoff", 700.0), ("env_cut", 52.0), ("f_decay", 220.0), ("decay", 500.0), ("sustain", 0.0), ("release", 260.0), ("attack", 1.0)] },
    Preset { id: "soft_pluck", label: nt!("ソフトプラック"), group: PLUCK, values: &[("a_wave", 1.0), ("b_wave", 0.0), ("mix", 30.0), ("b_semi", 12.0), ("cutoff", 1500.0), ("env_cut", 30.0), ("f_decay", 160.0), ("decay", 700.0), ("sustain", 0.0), ("release", 400.0), ("attack", 1.0), ("level", 3.0)] },
    Preset { id: "chip_square", label: nt!("矩形波"), group: GAME, values: &[("a_wave", 3.0), ("filter", 4.0), ("attack", 0.0), ("sustain", 80.0), ("release", 20.0), ("vel", 40.0), ("level", -4.0)] },
    Preset { id: "chip_thin", label: nt!("パルス波 (細い)"), group: GAME, values: &[("a_wave", 3.0), ("width", 12.5), ("filter", 4.0), ("attack", 0.0), ("sustain", 80.0), ("release", 20.0), ("vel", 40.0), ("level", -2.0)] },
    Preset { id: "chip_triangle", label: nt!("三角波"), group: GAME, values: &[("a_wave", 1.0), ("filter", 4.0), ("attack", 0.0), ("sustain", 100.0), ("release", 15.0), ("vel", 0.0)] },
    Preset { id: "chip_noise", label: nt!("ノイズの音"), group: GAME, values: &[("mix", 0.0), ("noise", 100.0), ("a_wave", 0.0), ("filter", 3.0), ("cutoff", 4000.0), ("key_cut", 100.0), ("attack", 0.0), ("decay", 180.0), ("sustain", 0.0), ("release", 60.0)] },
    Preset { id: "riser", label: nt!("ライザー"), group: FX, values: &[("noise", 100.0), ("voices", 5.0), ("detune", 50.0), ("cutoff", 200.0), ("reso", 45.0), ("env_cut", 80.0), ("f_attack", 4000.0), ("f_sustain", 100.0), ("attack", 2500.0), ("sustain", 100.0), ("release", 400.0)] },
    Preset { id: "zap", label: nt!("落ちる音"), group: FX, values: &[("a_wave", 0.0), ("b_wave", 3.0), ("fm", 70.0), ("f_decay", 300.0), ("cutoff", 300.0), ("env_cut", 70.0), ("reso", 60.0), ("decay", 500.0), ("sustain", 0.0), ("release", 200.0)] },
    Preset { id: "drums", label: nt!("電子ドラム"), group: DRUMS, values: &[] },
    Preset { id: "drums_deep", label: nt!("電子ドラム (長く低い)"), group: DRUMS, values: &[] },
    Preset { id: "drums_hard", label: nt!("電子ドラム (硬い)"), group: DRUMS, values: &[] },
    Preset { id: "drums_chip", label: nt!("チップチューンのドラム"), group: DRUMS, values: &[] },
];

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// 音色 `id` の、値の一覧（ドラムにはない）
pub fn params(id: &str) -> &'static [Param] {
    if preset(id).is_some_and(Preset::is_drums) { &[] } else { PARAMS }
}

impl Preset {
    /// この音色での、値のはじめ
    pub fn value(&self, key: &str) -> Option<f64> {
        let p = params(self.id).iter().find(|p| p.key == key)?;
        Some(self.values.iter().find(|v| v.0 == key).map_or(p.default, |v| v.1))
    }

    pub fn is_drums(&self) -> bool {
        self.group == DRUMS
    }
}

/// 内蔵の音源を作る。`values` は、音色から変えた値だけ
pub fn create<S: Float>(id: &str, values: &BTreeMap<String, f64>, rate: f64) -> Option<Box<dyn Instrument<S>>> {
    let pre = preset(id)?;
    if pre.is_drums() {
        return Some(Box::new(Sampler::new(drums::kit(id)?, rate)));
    }
    let mut s = Synth::new(rate);
    for (i, p) in PARAMS.iter().enumerate() {
        s.v[i] = values.get(p.key).copied().or_else(|| pre.value(p.key)).unwrap_or(p.default).clamp(p.lo, p.hi);
    }
    Some(Box::new(s))
}

/// `from` から `to` へ変わった値（値の番号, 新しい値）
pub fn changes(id: &str, from: &BTreeMap<String, f64>, to: &BTreeMap<String, f64>) -> Vec<(u32, f64)> {
    let Some(pre) = preset(id) else { return Vec::new() };
    let at = |m: &BTreeMap<String, f64>, p: &Param| m.get(p.key).copied().or_else(|| pre.value(p.key)).unwrap_or(p.default);
    params(id).iter().enumerate().filter(|(_, p)| at(from, p) != at(to, p)).map(|(i, p)| (i as u32, at(to, p))).collect()
}

/// 音色 `id` に、つまみの値 `values` を付けたときの、番号 `key` の値
pub fn value(id: &str, values: &BTreeMap<String, f64>, key: u32) -> Option<f64> {
    let p = params(id).get(key as usize)?;
    Some(values.get(p.key).copied().or_else(|| preset(id)?.value(p.key)).unwrap_or(p.default))
}

/// 同時に鳴らす数の上限
const VOICES: usize = 48;
const STEP: usize = wave::LOT;

#[derive(Clone, Copy, Debug, Default)]
struct Env {
    level: f64,
    /// 0 立ち上がり・1 減る〜残る・2 離した
    stage: u8,
}

impl Env {
    /// 1 サンプル進める。`k` は、立ち上がり・減る・離したあとの近づく割合、`s` は残る高さ
    #[inline]
    fn next(&mut self, k: &[f64; 3], s: f64) -> f64 {
        match self.stage {
            0 => {
                self.level += (1.2 - self.level) * k[0];
                if self.level >= 1.0 {
                    (self.level, self.stage) = (1.0, 1);
                }
            }
            1 => self.level += (s - self.level) * k[1],
            _ => self.level += (0.0 - self.level) * k[2],
        }
        self.level
    }
}

/// 2 次のフィルター（どの高さでも崩れない形）
#[derive(Clone, Copy, Debug, Default)]
struct Svf([f64; 2]);

impl Svf {
    /// `g` = tan(π f / rate)、`k` = くせの逆。（低い・真ん中・高い）
    #[inline]
    fn run(&mut self, x: f64, g: f64, k: f64) -> (f64, f64, f64) {
        let a = 1.0 / (1.0 + g * (g + k));
        let v3 = x - self.0[1];
        let v1 = a * self.0[0] + g * a * v3;
        let v2 = self.0[1] + g * v1;
        self.0 = [2.0 * v1 - self.0[0], 2.0 * v2 - self.0[1]];
        (v2, v1, x - k * v1 - v2)
    }
}

struct Voice {
    note: u32,
    key: u8,
    vel: f64,
    /// 今の高さと、向かう高さ（鍵。小数はセント）
    pitch: f64,
    to: f64,
    phase: [[f64; 7]; 2],
    sub: f64,
    amp: Env,
    env: Env,
    filter: [[Svf; 2]; 2],
    /// フィルターの高さ（計算の終わりの値）と音量
    g: f64,
    gain: [f64; 2],
    t: f64,
    held: bool,
    pedal: bool,
    age: u64,
    fresh: bool,
}

pub struct Synth {
    rate: f64,
    v: [f64; N],
    voices: Vec<Voice>,
    /// 押している鍵（1 音ずつのとき、離したら前の鍵に戻る）
    keys: Vec<(u32, u8, f64, f64)>,
    last: Option<f64>,
    cc: [f64; 128],
    bend: f64,
    press: f64,
    noise: u64,
    age: u64,
}

impl Synth {
    /// コントロールチェンジの、はじめの値
    fn calm() -> [f64; 128] {
        let mut cc = [0.0; 128];
        (cc[7], cc[11], cc[10], cc[74], cc[71]) = (1.0, 1.0, 0.5, 0.5, 0.5);
        cc
    }

    fn new(rate: f64) -> Synth {
        let cc = Synth::calm();
        Synth { rate, v: [0.0; N], voices: Vec::with_capacity(VOICES + 1), keys: Vec::new(), last: None, cc, bend: 0.0, press: 0.0, noise: 0x1234_5678_9abc_def1, age: 0 }
    }

    fn get(&self, k: K) -> f64 {
        self.v[k as usize]
    }

    fn on(&mut self, note: u32, key: u8, vel: f64, cents: f64) {
        let to = key as f64 + cents / 100.0;
        self.age += 1;
        self.keys.push((note, key, vel, to));
        if self.get(K::mono) >= 0.5 {
            // 押したままなら、音をつないで高さだけ変える
            if let Some(v) = self.voices.iter_mut().find(|v| v.held) {
                (v.note, v.key, v.to, v.age, v.pedal) = (note, key, to, self.age, false);
                self.last = Some(to);
                return;
            }
        }
        let from = self.last.filter(|_| self.get(K::glide) > 0.0).unwrap_or(to);
        self.last = Some(to);
        if self.voices.len() >= VOICES
            && let Some(i) = (0..self.voices.len()).min_by(|a, b| {
                let s = |i: usize| self.voices[i].amp.level + if self.voices[i].held { 2.0 } else { 0.0 };
                s(*a).total_cmp(&s(*b))
            })
        {
            self.voices.swap_remove(i);
        }
        // 重ねた波は、始まりをばらばらに（1 本目はいつも同じ）
        let mut phase = [[0.0; 7]; 2];
        for row in &mut phase {
            for p in &mut row[1..] {
                *p = self.random() * 0.5 + 0.5;
            }
        }
        self.voices.push(Voice { note, key, vel, pitch: from, to, phase, sub: 0.0, amp: Env::default(), env: Env::default(), filter: Default::default(), g: 0.0, gain: [0.0; 2], t: 0.0, held: true, pedal: false, age: self.age, fresh: true });
    }

    /// -1〜1
    fn random(&mut self) -> f64 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 7;
        self.noise ^= self.noise << 17;
        (self.noise >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    fn off(&mut self, note: u32, key: u8) {
        self.keys.retain(|k| (k.0, k.1) != (note, key));
        let back = self.keys.last().copied().filter(|_| self.get(K::mono) >= 0.5);
        let pedal = self.cc[64] >= 0.5;
        for v in self.voices.iter_mut().filter(|v| v.note == note && v.key == key && v.held && !v.pedal) {
            if let Some((note, key, _, to)) = back {
                (v.note, v.key, v.to) = (note, key, to);
                self.last = Some(to);
            } else if pedal {
                v.pedal = true;
            } else {
                (v.held, v.amp.stage, v.env.stage) = (false, 2, 2);
            }
        }
    }

    fn event(&mut self, k: Kind) {
        match k {
            Kind::On { note, key, vel, cents } => self.on(note, key, vel as f64, cents as f64),
            Kind::Off { note, key } => self.off(note, key),
            Kind::Cc { cc, value } => {
                self.cc[cc as usize & 127] = value as f64;
                if cc == 64 && value < 0.5 {
                    for v in self.voices.iter_mut().filter(|v| v.pedal) {
                        (v.held, v.pedal, v.amp.stage, v.env.stage) = (false, false, 2, 2);
                    }
                }
                if matches!(cc, 120 | 123) {
                    self.keys.clear();
                    for v in &mut self.voices {
                        (v.held, v.pedal, v.amp.stage, v.env.stage) = (false, false, 2, 2);
                    }
                }
            }
            Kind::Bend(x) => self.bend = x as f64,
            Kind::Pressure(x) => self.press = x as f64,
            Kind::Rest(id) => self.event(Kind::of(id, Synth::calm().get(id as usize).copied().unwrap_or(0.0) as f32)),
            Kind::Param { key, value } => {
                if let Some(p) = PARAMS.get(key as usize) {
                    self.v[key as usize] = value.clamp(p.lo, p.hi);
                }
            }
            Kind::Hush => {}
        }
    }

    fn render<S: Float>(&mut self, l: &mut [S], r: &mut [S]) {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            // SAFETY: その命令があることを確かめた
            return unsafe { self.render_wide(l, r) };
        }
        self.render_in(l, r);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn render_wide<S: Float>(&mut self, l: &mut [S], r: &mut [S]) {
        self.render_in(l, r)
    }

    #[inline(always)]
    fn render_in<S: Float>(&mut self, l: &mut [S], r: &mut [S]) {
        use std::f64::consts::PI;
        let rate = self.rate;
        let get = |k: K| self.v[k as usize];
        let (wa, wb) = (get(K::a_wave) as u8, get(K::b_wave) as u8);
        let mix = get(K::mix) / 100.0;
        let count = get(K::voices).round() as usize;
        // 重ねた波の、ずれと左右
        let mut lines = [(1.0f64, 0.0f64, 0.0f64); 7];
        for (i, x) in lines[..count].iter_mut().enumerate() {
            let at = if count > 1 { i as f64 / (count - 1) as f64 * 2.0 - 1.0 } else { 0.0 };
            let pan = at * get(K::spread) / 100.0 * if i % 2 == 0 { 1.0 } else { -1.0 };
            *x = (2f64.powf(at * get(K::detune) / 2400.0), (1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
        }
        let level = db(get(K::level)) * 0.35 / (count as f64).sqrt() * self.cc[7].powi(2) * self.cc[11].powi(2);
        let pan = self.cc[10] * 2.0 - 1.0;
        let sides = [if pan > 0.0 { (pan * PI / 2.0).cos() } else { 1.0 }, if pan < 0.0 { (-pan * PI / 2.0).cos() } else { 1.0 }];
        let toward = |ms: f64, x: f64| if ms <= 0.0 { 1.0 } else { 1.0 - (-x * 1000.0 / (ms * rate)).exp() };
        // 立ち上がりは 1.2 へ向かって 1.0 で止める（ln 6）。減る・離すは、決めた時間で 60 dB
        let ka = [toward(get(K::attack), 1.7918), toward(get(K::decay), 5.0), toward(get(K::release), 6.9)];
        let kf = [toward(get(K::f_attack), 1.7918), toward(get(K::f_decay), 5.0), toward(get(K::f_release), 6.9)];
        let (sa, sf) = (get(K::sustain) / 100.0, get(K::f_sustain) / 100.0);
        let kind = get(K::filter) as u8;
        let (reso, sub, noise) = (get(K::reso) / 100.0, get(K::sub) / 100.0, get(K::noise) / 100.0);
        let reso = (reso + (self.cc[71] - 0.5)).clamp(0.0, 0.98);
        let drive = get(K::drive) / 100.0;
        let push = 1.0 + drive * drive * 24.0;
        let (fm, fm_env) = (get(K::fm) / 100.0, get(K::fm_env) / 100.0);
        let glide = toward(get(K::glide), 3.0 * STEP as f64);
        let b_ratio = 2f64.powf((get(K::b_semi) + get(K::b_cent) / 100.0) / 12.0);
        let (lfo_hz, lfo_delay) = (get(K::lfo_hz), get(K::lfo_delay) / 1000.0);
        let vib = get(K::lfo_pitch) / 100.0 + (self.cc[1] + self.press) * 0.5;
        let (lfo_cut, lfo_amp, lfo_width) = (get(K::lfo_cut) / 100.0, get(K::lfo_amp) / 100.0, get(K::lfo_width) / 100.0);
        let (cutoff, env_cut, key_cut, vel_cut, vel_amt) = (get(K::cutoff), get(K::env_cut) / 100.0, get(K::key_cut) / 100.0, get(K::vel_cut) / 100.0, get(K::vel) / 100.0);
        let (width, bend) = (get(K::width) / 100.0, self.bend * get(K::bend));
        let bright = (self.cc[74] - 0.5) * 8.0;
        let mut seed = self.noise;
        for v in &mut self.voices {
            let loud = v.vel.max(0.01).powf(2.0 * vel_amt) * level;
            for at in (0..l.len()).step_by(STEP) {
                let n = STEP.min(l.len() - at);
                // ゆっくり動くもの
                v.pitch += (v.to - v.pitch) * glide;
                let fade = if lfo_delay > 0.0 { ((v.t / lfo_delay - 0.5) * 2.0).clamp(0.0, 1.0) } else { 1.0 };
                let lfo = (2.0 * PI * lfo_hz * v.t).sin() * fade;
                let hz = 440.0 * 2f64.powf((v.pitch - 69.0 + bend + lfo * vib) / 12.0);
                let step = (hz / rate).min(0.45);
                let step_b = (step * b_ratio).min(0.45);
                let w = (width + lfo * lfo_width * 0.45).clamp(0.02, 0.98);
                let (ta, tb) = (table(step * lines[count - 1].0), table(step_b * lines[count - 1].0));
                let e = v.env.level;
                let oct = env_cut * 8.0 * e + (v.pitch - 60.0) / 12.0 * key_cut + (v.vel - 0.8) * vel_cut * 5.0 + lfo * lfo_cut * 4.0 + bright;
                let g = (PI * (cutoff * 2f64.powf(oct) / rate).clamp(1e-4, 0.47)).tan();
                let trem = 1.0 - lfo_amp * 0.5 * (1.0 - lfo);
                let gain = [loud * trem * sides[0], loud * trem * sides[1]];
                if v.fresh {
                    (v.g, v.gain, v.fresh) = (g, gain, false);
                }
                let (dg, da) = ((g - v.g) / n as f64, [(gain[0] - v.gain[0]) / n as f64, (gain[1] - v.gain[1]) / n as f64]);
                let k24 = [1.848, 0.765 * (1.0 - reso) + 0.02];
                let k12 = 1.414 * (1.0 - reso) + 0.02;
                let (mut amps, mut index) = ([0.0; STEP], [0.0; STEP]);
                for j in 0..n {
                    amps[j] = v.amp.next(&ka, sa);
                    let e = v.env.next(&kf, sf);
                    index[j] = fm * (1.0 - fm_env + fm_env * e) * (0.4 + 0.6 * v.vel) * 1.6;
                }
                // 重ねた波は、1 本ずつ、まとめて計算する
                let (mut left, mut right) = ([0.0; STEP], [0.0; STEP]);
                for (k, (ratio, pl, pr)) in lines[..count].iter().enumerate() {
                    let turn = |p: &mut f64, step: f64| {
                        let mut list = [0.0; STEP];
                        list.iter_mut().enumerate().for_each(|(j, x)| *x = *p + step * j as f64);
                        *p += step * n as f64;
                        *p -= p.floor();
                        list
                    };
                    let pb = turn(&mut v.phase[1][k], step_b * ratio);
                    let y = if mix > 0.0 || fm > 0.0 { tb.fill(wb, &pb, w) } else { [0.0; STEP] };
                    let mut pa = turn(&mut v.phase[0][k], step * ratio);
                    if fm > 0.0 {
                        (0..STEP).for_each(|j| pa[j] += y[j] * index[j]);
                    }
                    let x = if mix < 1.0 { ta.fill(wa, &pa, w) } else { [0.0; STEP] };
                    for j in 0..STEP {
                        let s = x[j] * (1.0 - mix) + y[j] * mix;
                        left[j] += s * pl;
                        right[j] += s * pr;
                    }
                }
                for i in at..at + n {
                    let amp = amps[i - at];
                    let (mut a, mut b) = (left[i - at], right[i - at]);
                    if sub > 0.0 {
                        let s = (2.0 * PI * v.sub).sin() * sub * (count as f64).sqrt();
                        v.sub += step * 0.5;
                        v.sub -= v.sub.floor();
                        a += s;
                        b += s;
                    }
                    if noise > 0.0 {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        let s = ((seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0) * noise * (count as f64).sqrt();
                        a += s;
                        b += s;
                    }
                    if drive > 0.0 {
                        a = (a * push).tanh() / push.sqrt();
                        b = (b * push).tanh() / push.sqrt();
                    }
                    let g = v.g + dg * (i - at) as f64;
                    let mut out = [a, b];
                    for (c, o) in out.iter_mut().enumerate() {
                        let f = &mut v.filter[c];
                        *o = match kind {
                            0 => f[0].run(*o, g, k12).0,
                            1 => {
                                let x = f[0].run(*o, g, k24[0]).0;
                                f[1].run(x, g, k24[1]).0
                            }
                            2 => f[0].run(*o, g, k12).2,
                            3 => f[0].run(*o, g, k12).1 * k12.max(0.3),
                            _ => *o,
                        };
                    }
                    let t = (i - at) as f64;
                    l[i] += S::from_f64(out[0] * amp * (v.gain[0] + da[0] * t));
                    r[i] += S::from_f64(out[1] * amp * (v.gain[1] + da[1] * t));
                }
                (v.g, v.gain) = (g, gain);
                v.t += n as f64 / rate;
            }
        }
        self.noise = seed;
        self.voices.retain(|v| v.amp.stage == 0 || v.amp.level > 1e-5);
    }
}

impl<S: Float> Instrument<S> for Synth {
    fn process(&mut self, events: &[Event], out: [&mut [S]; 2]) {
        let [l, r] = out;
        let n = l.len();
        let mut at = 0;
        let mut i = 0;
        while at < n || i < events.len() {
            while i < events.len() && events[i].at as usize <= at.max(if at >= n { usize::MAX } else { 0 }) {
                self.event(events[i].kind);
                i += 1;
            }
            let to = events.get(i).map_or(n, |e| (e.at as usize).min(n));
            if to > at {
                self.render(&mut l[at..to], &mut r[at..to]);
            }
            at = to;
        }
    }

    fn reset(&mut self) {
        let v = self.v;
        *self = Synth::new(self.rate);
        self.v = v;
    }

    fn active(&self) -> bool {
        !self.voices.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48000.0;

    fn play(id: &str, notes: &[(f64, f64, u8, f32)], secs: f64) -> [Vec<f64>; 2] {
        let mut s = create::<f64>(id, &BTreeMap::new(), RATE).unwrap();
        let mut ev: Vec<(usize, Kind)> = notes.iter().enumerate().flat_map(|(i, (a, l, key, vel))| [((a * RATE) as usize, Kind::On { note: i as u32, key: *key, vel: *vel, cents: 0.0 }), (((a + l) * RATE) as usize, Kind::Off { note: i as u32, key: *key })]).collect();
        ev.sort_by_key(|e| e.0);
        let n = (secs * RATE) as usize;
        let mut o = [vec![0.0; n], vec![0.0; n]];
        for at in (0..n).step_by(512) {
            let to = (at + 512).min(n);
            let list: Vec<Event> = ev.iter().filter(|e| (at..to).contains(&e.0)).map(|e| Event { at: (e.0 - at) as u32, kind: e.1 }).collect();
            let [l, r] = &mut o;
            s.process(&list, [&mut l[at..to], &mut r[at..to]]);
        }
        o
    }

    fn rms(x: &[f64]) -> f64 {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len().max(1) as f64).sqrt()
    }

    fn level(x: &[f64], hz: f64) -> f64 {
        let (mut a, mut b) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let p = 2.0 * std::f64::consts::PI * hz * i as f64 / RATE;
            a += v * p.cos();
            b += v * p.sin();
        }
        (a * a + b * b).sqrt() / x.len() as f64 * 2.0
    }

    #[test]
    fn the_table_of_values_is_in_order() {
        assert_eq!(PARAMS.iter().map(|p| p.key).collect::<Vec<_>>(), NAMES);
        for p in PRESETS {
            assert!(p.values.iter().all(|(k, v)| PARAMS.iter().any(|x| x.key == *k && (x.lo..=x.hi).contains(v))), "{}", p.id);
        }
    }

    #[test]
    fn every_sound_plays_and_stops() {
        for p in PRESETS.iter().filter(|p| !p.is_drums()) {
            let long = p.value("release").unwrap() / 1000.0;
            let v = play(p.id, &[(0.0, 1.0, 57, 0.8)], 1.0 + long + 0.3);
            let (top, body) = (v[0].iter().chain(&v[1]).fold(0f64, |m, x| m.max(x.abs())), rms(&v[0][..48000]));
            assert!((0.03..1.0).contains(&top) && body > 0.004, "{}: {top:.3} {body:.4}", p.id);
            assert!(rms(&v[0][v[0].len() - 4800..]) < 1e-3, "{}: 止まらない", p.id);
        }
    }

    #[test]
    fn pitch_is_right_and_mono_glides() {
        let v = play("chip_triangle", &[(0.0, 2.0, 69, 1.0)], 1.0);
        assert!(level(&v[0][4800..], 440.0) > 0.25 && level(&v[0][4800..], 450.0) < 0.01, "{}", level(&v[0][4800..], 440.0));
        // 1 音ずつ: 2 つ押すと後の方だけ。離すと前の高さに戻る
        let v = play("sub_bass", &[(0.0, 1.5, 45, 1.0), (0.5, 0.5, 57, 1.0)], 1.5);
        let part = |a: f64, b: f64| &v[0][(a * RATE) as usize..(b * RATE) as usize];
        assert!(level(part(0.6, 0.95), 220.0) > 5.0 * level(part(0.6, 0.95), 110.0));
        assert!(level(part(1.1, 1.45), 110.0) > 5.0 * level(part(1.1, 1.45), 220.0));
    }
}

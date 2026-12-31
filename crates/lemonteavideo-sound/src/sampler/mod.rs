//! サンプラー。SoundFont・DLS・SFZ などのファイルを、どれも同じ形（`Inst`: 鍵と強さの範囲ごとの `Zone`）に直して、1 つの作りのボイスで鳴らす。
//!
//! - サンプルの間は、窓を掛けた sinc（24 点から）で補間する。高い音へ動かすときは、折り返しの音が出ないように、高い所を落とした表を使う
//! - 音量・音程・フィルターは `STEP` サンプルごとに計算して、音量は間をなめらかにつなぐ

pub mod dls;
mod files;
mod packs;
pub mod sf2;
mod sfz;
pub mod tables;
pub mod voice;

use crate::Result;
use std::path::Path;
use std::sync::Arc;

pub use voice::Sampler;

/// 計算の細かさ（サンプル）
pub const STEP: usize = 16;

/// 音の素（1 つか 2 つのチャンネル）
#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub name: String,
    pub rate: f64,
    /// チャンネルごとの波形（モノラルなら 1 本）。前後に `PAD` ずつの余白がある
    pub data: Vec<Vec<f32>>,
    /// 余白を除いた長さ
    pub len: usize,
}

/// 補間のために、波形の前後に足す余白
pub const PAD: usize = 32;

impl Sample {
    pub fn new(name: &str, rate: f64, channels: Vec<Vec<f32>>) -> Sample {
        let len = channels.iter().map(Vec::len).min().unwrap_or(0);
        let pad = |c: Vec<f32>| {
            let mut v = vec![0.0; len + PAD * 2];
            v[PAD..PAD + len].copy_from_slice(&c[..len]);
            v
        };
        Sample { name: name.into(), rate: rate.max(1.0), data: channels.into_iter().take(2).map(pad).collect(), len }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LoopMode {
    #[default]
    None,
    /// ずっとくり返す（離したあとも、消えるまで）
    Forward,
    /// 押している間だけくり返し、離したら最後まで鳴らす
    Sustain,
    /// 離しても最後まで鳴らす（打楽器）
    OneShot,
}

/// 音量や音程の時間の動き（秒。`sustain` は 0〜1 の高さ）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Env {
    pub delay: f32,
    pub attack: f32,
    pub hold: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    /// 鍵が 1 つ高いごとの、hold・decay の倍率（中央のドが 1）
    pub key_hold: f32,
    pub key_decay: f32,
}

impl Default for Env {
    fn default() -> Self {
        Env { delay: 0.0, attack: 0.0, hold: 0.0, decay: 0.0, sustain: 1.0, release: 0.0, key_hold: 1.0, key_decay: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lfo {
    /// 始まるまで（秒）
    pub delay: f32,
    /// だんだん深くなる時間（秒）
    pub fade: f32,
    pub hz: f32,
}

impl Default for Lfo {
    fn default() -> Self {
        Lfo { delay: 0.0, fade: 0.0, hz: 8.176 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterKind {
    #[default]
    Low,
    High,
    Band,
    Notch,
}

/// 値を動かす元
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    Vel,
    Key,
    Cc(u8),
    /// ピッチベンド（-1〜1）
    Bend,
    Pressure,
    /// いつも 1
    One,
}

/// 元の値（0〜1 か -1〜1）の、曲げ方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Curve {
    #[default]
    Linear,
    /// SoundFont の concave（小さい方で効く）・convex・switch
    Concave,
    Convex,
    Switch,
}

/// 動かす先
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To {
    /// 音程（セント）
    Pitch,
    /// フィルターの高さ（セント）
    Cutoff,
    /// 音を小さくする量（dB）
    Attenuation,
    /// 左右（-1〜1）
    Pan,
    /// ビブラートの深さ（セント）
    VibratoDepth,
    /// LFO でのフィルター（セント）・音量（dB）
    LfoCutoff,
    LfoGain,
    Resonance,
    /// 2 つ目の動き（`Zone::env`）での、フィルター・音程の深さ（セント）
    EnvCutoff,
    EnvPitch,
    /// 動きの時間（タイムセント。`Zone::times` の番号）。押したときに決まる
    Time(u8, u8),
    /// 鳴らし始める所（サンプル）。押したときに決まる
    Start,
    /// 音量に掛ける（`amount` は、いっぱいのときの割合。1 = そのまま）
    Amp,
}

/// もう 1 つの元（掛ける）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct By {
    pub from: From,
    pub curve: Curve,
    pub flip: bool,
    pub both: bool,
}

impl By {
    pub const ONE: By = By { from: From::One, curve: Curve::Linear, flip: false, both: false };
}

/// 演奏で値を動かす決まり
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mod {
    pub from: From,
    pub curve: Curve,
    /// 大きいほど小さい値にする
    pub flip: bool,
    /// 真ん中が 0（-1〜1）
    pub both: bool,
    pub by: By,
    pub to: To,
    pub amount: f32,
}

impl Mod {
    /// 押したときの鍵と強さだけで決まるか（弾いている間は変わらない）
    fn still(&self) -> bool {
        [self.from, self.by.from].iter().all(|f| matches!(f, From::Vel | From::Key | From::One))
    }
}

/// タイムセント → 秒（決まりの一番短い値は 0 に）
fn secs(tc: f32) -> f32 {
    if tc <= -11950.0 { 0.0 } else { 2f32.powf(tc.min(8000.0) / 1200.0) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Trigger {
    #[default]
    Attack,
    /// 離したときに鳴らす
    Release,
    /// ほかの音が鳴っていないときだけ・鳴っているときだけ
    First,
    Legato,
}

/// 鍵と強さの範囲ごとの、鳴らし方
#[derive(Clone, Debug)]
pub struct Zone {
    pub keys: (u8, u8),
    pub vels: (u8, u8),
    pub sample: Arc<Sample>,
    /// 鳴らす範囲とくり返す範囲（サンプル。`loop_end` は含まない）
    pub start: usize,
    pub end: usize,
    pub looped: LoopMode,
    pub loop_start: usize,
    pub loop_end: usize,
    /// もとの高さ（鍵。小数はセント）
    pub root: f32,
    /// 音程のずらし（セント）と、鍵 1 つごとの動き（100 で半音）
    pub tune: f32,
    pub track: f32,
    /// 小さくする量（dB）・左右（-1〜1）
    pub attenuation: f32,
    pub pan: f32,
    pub amp: Env,
    /// 下がる速さ: `decay`・`release` の時間で、何 dB 下がるか
    pub fall_db: f32,
    pub env: Env,
    /// 押したときに時間を決め直すときの、もとの値（タイムセント。[音量, 2 つ目の動き] の [始まるまで, アタック, ホールド, ディケイ, リリース]）
    pub times: Option<Box<[[f32; 5]; 2]>>,
    /// 2 つ目の動きのアタックは、先に速く上がる形（SoundFont）
    pub env_convex: bool,
    pub env_pitch: f32,
    pub env_cutoff: f32,
    pub vibrato: Lfo,
    pub vibrato_depth: f32,
    pub lfo: Lfo,
    pub lfo_pitch: f32,
    pub lfo_cutoff: f32,
    pub lfo_gain: f32,
    pub filter: FilterKind,
    /// フィルターの高さ（Hz。None なら掛けない）と、とがり（dB）
    pub cutoff: Option<f32>,
    pub resonance: f32,
    pub cutoff_track: f32,
    /// 演奏で動かす決まり。`still` は、押したときに 1 度だけ計算するもの（`Inst::new` で分ける）
    pub mods: Vec<Mod>,
    pub still: Vec<Mod>,
    /// 同じ番号のものは、後から鳴った方だけが残る（0 はなし）
    pub group: u32,
    /// これを止める番号（0 なら `group` と同じ）
    pub off_by: u32,
    /// `group` と `off_by` が、いくつもあるときの残り
    pub also: (Vec<u32>, Vec<u32>),
    pub trigger: Trigger,
    /// 順番に鳴らす（`turns` 回に 1 回、`turn` 番目に）
    pub turns: u32,
    pub turn: u32,
    /// くじ（0〜1 の範囲に入ったら鳴らす）
    pub chance: (f32, f32),
    /// コントロールの値の条件（番号, 下, 上）
    pub cc: Vec<(u8, u8, u8)>,
    /// 音の切り替えの鍵（最後に押した切り替えの鍵が、この範囲のとき）
    pub switch: Option<(u8, u8)>,
    /// この鍵を押している間だけ・押していない間だけ
    pub down: Option<u8>,
    pub up: Option<u8>,
    /// 強さ・鍵の端で、少しずつ入れ替える幅（下の入り・下の終わり・上の始まり・上の終わり）
    pub vel_fade: Option<[u8; 4]>,
    pub key_fade: Option<[u8; 4]>,
    /// コントロールの値で、少しずつ入れ替える（番号, 幅）
    pub cc_fade: Vec<(u8, [u8; 4])>,
    /// 押してから鳴り始めるまで（秒）
    pub wait: f32,
    /// 強さごとの音量の倍率（None なら、`mods` で決める）
    pub vel_gain: Option<Arc<[f32; 128]>>,
    /// 鍵が 1 つ高いごとの音量（dB）と、その真ん中の鍵
    pub key_gain: (f32, f32),
    /// 鳴らすたびに変える幅: 音程（±セント）・音量（0〜 dB）・フィルター（±セント）
    pub random: [f32; 3],
    /// 離したときの音: 押していた 1 秒ごとに小さくする量（dB）
    pub fade_held: f32,
    /// ほかの音に止められるときに、消えるまでの時間（秒。None なら、離したときと同じ）
    pub off_secs: Option<f32>,
    /// フィルターを重ねる数（1 = 12 dB/oct）
    pub poles: u8,
    /// とがらせた分だけ、全体を下げる（SoundFont・DLS の決まり）
    pub level_peak: bool,
    /// スライサーのもの: もとの高さで鳴らすときは、補間せずに素材の値をそのまま使い、モノラルも左右とも同じ大きさで出す。
    /// 音符の途中から鳴らすときは、過ぎた分を飛ばす
    pub plain: bool,
    /// 鳴らす音符の長さの範囲（この波形の中での秒。下の端は含まない）
    pub long: (f32, f32),
}

impl Zone {
    pub fn new(sample: Arc<Sample>) -> Zone {
        let end = sample.len;
        Zone {
            keys: (0, 127),
            vels: (0, 127),
            sample,
            start: 0,
            end,
            looped: LoopMode::None,
            loop_start: 0,
            loop_end: end,
            root: 60.0,
            tune: 0.0,
            track: 100.0,
            attenuation: 0.0,
            pan: 0.0,
            amp: Env::default(),
            fall_db: 100.0,
            env: Env::default(),
            times: None,
            env_convex: false,
            env_pitch: 0.0,
            env_cutoff: 0.0,
            vibrato: Lfo::default(),
            vibrato_depth: 0.0,
            lfo: Lfo::default(),
            lfo_pitch: 0.0,
            lfo_cutoff: 0.0,
            lfo_gain: 0.0,
            filter: FilterKind::Low,
            cutoff: None,
            resonance: 0.0,
            cutoff_track: 0.0,
            mods: Vec::new(),
            still: Vec::new(),
            group: 0,
            off_by: 0,
            also: Default::default(),
            trigger: Trigger::Attack,
            turns: 1,
            turn: 1,
            chance: (0.0, 1.0),
            cc: Vec::new(),
            switch: None,
            down: None,
            up: None,
            vel_fade: None,
            key_fade: None,
            cc_fade: Vec::new(),
            wait: 0.0,
            vel_gain: None,
            key_gain: (0.0, 60.0),
            random: [0.0; 3],
            fade_held: 0.0,
            off_secs: Some(0.02),
            poles: 1,
            level_peak: true,
            plain: false,
            long: (-1.0, f32::INFINITY),
        }
    }
}

/// 1 つの音色
#[derive(Clone, Debug, Default)]
pub struct Inst {
    pub name: String,
    pub zones: Vec<Zone>,
    /// ピッチベンドの幅（セント。上・下）
    pub bend: (f32, f32),
    /// 音の切り替えの鍵の範囲と、はじめに選ぶもの
    pub switches: Option<(u8, u8)>,
    pub first_switch: Option<u8>,
    /// コントロールの、はじめの値（番号, 0〜1）
    pub first_cc: Vec<(u8, f32)>,
    /// 音色全体の音量（dB）
    pub gain_db: f32,
    /// 鍵ごとの、`zones` の番号
    by_key: Vec<Vec<u32>>,
}

impl Inst {
    pub fn new(name: &str, mut zones: Vec<Zone>) -> Inst {
        for z in &mut zones {
            let (still, mods) = std::mem::take(&mut z.mods).into_iter().partition(Mod::still);
            z.still.extend::<Vec<Mod>>(still);
            z.mods = mods;
        }
        let mut by_key = vec![Vec::new(); 128];
        for (i, z) in zones.iter().enumerate() {
            for k in z.keys.0..=z.keys.1.min(127) {
                by_key[k as usize].push(i as u32);
            }
        }
        Inst { name: name.into(), zones, bend: (200.0, 200.0), switches: None, first_switch: None, first_cc: Vec::new(), gain_db: 0.0, by_key }
    }

    pub fn at(&self, key: u8) -> &[u32] {
        self.by_key.get(key as usize).map_or(&[], |v| v)
    }

    /// 音の出る鍵の範囲
    pub fn range(&self) -> Option<(u8, u8)> {
        let lo = self.by_key.iter().position(|v| !v.is_empty())?;
        let hi = self.by_key.iter().rposition(|v| !v.is_empty())?;
        Some((lo as u8, hi as u8))
    }

    /// 使っているメモリー（バイト）
    pub fn bytes(&self) -> usize {
        let mut seen: Vec<*const Sample> = Vec::new();
        self.zones.iter().filter(|z| { let p = Arc::as_ptr(&z.sample); !seen.contains(&p) && { seen.push(p); true } }).map(|z| z.sample.data.iter().map(|d| d.len() * 4).sum::<usize>()).sum()
    }
}

/// ファイルの中の音色の 1 つ（一覧に出す）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub bank: u16,
    pub program: u16,
    pub name: String,
    pub drums: bool,
}

/// 読める拡張子
pub const EXTS: [&str; 7] = ["sf2", "sf3", "dls", "sfz", "dspreset", "dslibrary", "multisample"];

/// そのうち、たくさんの音色を番号で選べるもの（GM の音色に使える）
pub const BANKS: [&str; 3] = ["sf2", "sf3", "dls"];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

/// ファイルの中の音色の一覧
pub fn presets(path: &Path) -> Result<Vec<Preset>> {
    match ext(path).as_str() {
        "sf2" | "sf3" => sf2::File::open(path).map(|f| f.presets()),
        "dls" => dls::File::open(path).map(|f| f.presets()),
        // 1 つのファイルに、音色が 1 つ
        "sfz" => Ok(vec![Preset { bank: 0, program: 0, name: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), drums: false }]),
        "dspreset" | "dslibrary" | "multisample" => packs::presets(path),
        e => Err(tf!(".{e} は、読める音色の形式ではありません")),
    }
}

/// ファイルの中の音色を読む
pub fn load(path: &Path, bank: u16, program: u16) -> Result<Arc<Inst>> {
    match ext(path).as_str() {
        "sf2" | "sf3" => sf2::File::open(path)?.inst(bank, program),
        "dls" => dls::File::open(path)?.inst(bank, program),
        "sfz" => sfz::load(path),
        "dspreset" | "dslibrary" | "multisample" => packs::load(path, program),
        e => Err(tf!(".{e} は、読める音色の形式ではありません")),
    }
}

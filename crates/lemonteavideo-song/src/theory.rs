//! 音楽の理論: 音名・音階・コード（読む・書く・構成音・調のコード）・音符からコードと調を調べる・よくある進行。
//!
//! 音の高さは MIDI の番号（60 = 中央のド。国際式で C4）。音名の中の位置は、ド = 0 から半音ごとに 11 まで（`Pc`）。

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::atomic::{AtomicI32, Ordering};

/// オクターブを除いた音の位置（0〜11）
pub type Pc = u8;

const SHARP: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
const FLAT: [&str; 12] = ["C", "Db", "D", "Eb", "E", "F", "Gb", "G", "Ab", "A", "Bb", "B"];

pub fn pc_name(pc: Pc, flat: bool) -> &'static str {
    if flat { FLAT[pc as usize % 12] } else { SHARP[pc as usize % 12] }
}

/// 音の名前（「C#4」）。`middle` は中央のドのオクターブの数（国際式は 4、ヤマハ式は 3）
pub fn note_name(key: u8, flat: bool, middle: i32) -> String {
    format!("{}{}", pc_name(key % 12, flat), key as i32 / 12 - 5 + middle)
}

/// 画面での、真ん中のド（番号 60）のオクターブの数（国際式は 4、ヤマハ式は 3）
static MIDDLE: AtomicI32 = AtomicI32::new(4);

pub fn set_middle(octave: i32) {
    MIDDLE.store(octave, Ordering::Relaxed);
}

pub fn middle() -> i32 {
    MIDDLE.load(Ordering::Relaxed)
}

/// 画面に出す、音の名前（環境設定で選んだ数え方で）
pub fn shown(key: u8, flat: bool) -> String {
    note_name(key, flat, middle())
}

/// 画面で書かれた、音の名前か番号
pub fn read_shown(s: &str) -> Option<u8> {
    if s.trim().parse::<u8>().is_ok() {
        return parse_note(s);
    }
    parse_in(s, middle())
}

/// 頭の音名を読む。残りの文字も返す
pub fn take_pc(s: &str) -> Option<(Pc, &str)> {
    let mut it = s.chars();
    let base: i32 = match it.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut rest = it.as_str();
    let mut pc = base;
    loop {
        let Some(c) = rest.chars().next() else { break };
        match c {
            '#' | '♯' => pc += 1,
            'b' | '♭' => pc -= 1,
            _ => break,
        }
        rest = &rest[c.len_utf8()..];
    }
    Some((pc.rem_euclid(12) as Pc, rest))
}

/// 「C#4」（国際式）か MIDI の番号を読む
pub fn parse_note(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Ok(n) = s.parse::<u8>() {
        return (n < 128).then_some(n);
    }
    parse_in(s, 4)
}

fn parse_in(s: &str, middle: i32) -> Option<u8> {
    let s = s.trim();
    let (pc, rest) = take_pc(s)?;
    let oct: i32 = rest.parse::<i32>().ok().filter(|o| o.abs() < 100)? + 4 - middle;
    // Cb4・B#4 は、書いたオクターブの隣になる
    let letter = s.chars().next()?.to_ascii_uppercase();
    let shift = match (letter, pc) {
        ('C', 10 | 11) => -1,
        ('B', 0 | 1) => 1,
        _ => 0,
    };
    u8::try_from((oct + 1 + shift) * 12 + pc as i32).ok().filter(|n| *n < 128)
}

// ---------------------------------------------------------------------------
// 音階と調
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum Scale {
    #[default]
    Major,
    Minor,
    HarmonicMinor,
    MelodicMinor,
    Dorian,
    Phrygian,
    Lydian,
    Mixolydian,
    Locrian,
    MajorPentatonic,
    MinorPentatonic,
    Blues,
    Ryukyu,
    Miyako,
    WholeTone,
    Chromatic,
}

impl Scale {
    pub const ALL: [Scale; 16] = [
        Scale::Major,
        Scale::Minor,
        Scale::HarmonicMinor,
        Scale::MelodicMinor,
        Scale::Dorian,
        Scale::Phrygian,
        Scale::Lydian,
        Scale::Mixolydian,
        Scale::Locrian,
        Scale::MajorPentatonic,
        Scale::MinorPentatonic,
        Scale::Blues,
        Scale::Ryukyu,
        Scale::Miyako,
        Scale::WholeTone,
        Scale::Chromatic,
    ];

    pub fn steps(self) -> &'static [u8] {
        match self {
            Scale::Major => &[0, 2, 4, 5, 7, 9, 11],
            Scale::Minor => &[0, 2, 3, 5, 7, 8, 10],
            Scale::HarmonicMinor => &[0, 2, 3, 5, 7, 8, 11],
            Scale::MelodicMinor => &[0, 2, 3, 5, 7, 9, 11],
            Scale::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            Scale::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            Scale::Lydian => &[0, 2, 4, 6, 7, 9, 11],
            Scale::Mixolydian => &[0, 2, 4, 5, 7, 9, 10],
            Scale::Locrian => &[0, 1, 3, 5, 6, 8, 10],
            Scale::MajorPentatonic => &[0, 2, 4, 7, 9],
            Scale::MinorPentatonic => &[0, 3, 5, 7, 10],
            Scale::Blues => &[0, 3, 5, 6, 7, 10],
            Scale::Ryukyu => &[0, 4, 5, 7, 11],
            Scale::Miyako => &[0, 1, 5, 7, 8],
            Scale::WholeTone => &[0, 2, 4, 6, 8, 10],
            Scale::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Scale::Major => tr!("メジャー (長調)"),
            Scale::Minor => tr!("マイナー (短調)"),
            Scale::HarmonicMinor => tr!("ハーモニックマイナー"),
            Scale::MelodicMinor => tr!("メロディックマイナー"),
            Scale::Dorian => tr!("ドリアン"),
            Scale::Phrygian => tr!("フリジアン"),
            Scale::Lydian => tr!("リディアン"),
            Scale::Mixolydian => tr!("ミクソリディアン"),
            Scale::Locrian => tr!("ロクリアン"),
            Scale::MajorPentatonic => tr!("メジャーペンタトニック"),
            Scale::MinorPentatonic => tr!("マイナーペンタトニック"),
            Scale::Blues => tr!("ブルース"),
            Scale::Ryukyu => tr!("琉球音階"),
            Scale::Miyako => tr!("都節音階"),
            Scale::WholeTone => tr!("全音音階"),
            Scale::Chromatic => tr!("半音階 (すべての音)"),
        }
    }

    /// 短調の仲間か（3 番目の音が短 3 度）
    pub fn is_minor(self) -> bool {
        self.steps().contains(&3) && !self.steps().contains(&4)
    }
}

/// 調
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Tonality {
    /// 主音
    #[serde(deserialize_with = "pc")]
    pub tonic: Pc,
    #[serde(default)]
    pub scale: Scale,
}

/// 0〜11 に収めて読む
fn pc<'de, D: Deserializer<'de>>(d: D) -> Result<Pc, D::Error> {
    Ok(i64::deserialize(d)?.rem_euclid(12) as Pc)
}

impl Tonality {
    pub fn new(tonic: Pc, scale: Scale) -> Self {
        Tonality { tonic: tonic % 12, scale }
    }

    /// 音の名前をフラットで書く調か
    pub fn flats(self) -> bool {
        // 平行な長調の主音で決める
        let major = if self.scale.is_minor() { (self.tonic + 3) % 12 } else { self.tonic };
        matches!(major, 1 | 3 | 5 | 8 | 10)
    }

    pub fn has(self, key: u8) -> bool {
        self.scale.steps().contains(&((key + 12 - self.tonic) % 12))
    }

    /// 音階の中の、一番近い音（同じ近さなら下）
    pub fn nearest(self, key: u8) -> u8 {
        (0..12).flat_map(|d| [key.checked_sub(d), key.checked_add(d).filter(|k| *k < 128)]).flatten().find(|k| self.has(*k)).unwrap_or(key)
    }

    /// `key` から、音階の上を `steps` 段動かした音（音階にない音は、一番近い音から）
    pub fn step(self, key: u8, steps: i32) -> u8 {
        let mut k = self.nearest(key) as i32;
        let dir = steps.signum();
        for _ in 0..steps.abs() {
            loop {
                k += dir;
                if !(0..128).contains(&k) {
                    return (k - dir) as u8;
                }
                if self.has(k as u8) {
                    break;
                }
            }
        }
        k as u8
    }

    pub fn label(self) -> String {
        let n = pc_name(self.tonic, self.flats());
        match self.scale {
            Scale::Major => tf!("{n} メジャー"),
            Scale::Minor => tf!("{n} マイナー"),
            s => format!("{n} {}", s.label()),
        }
    }

    /// 調のコード（音階の 1 つおきに重ねる）。`seventh` なら 4 つの音で
    pub fn diatonic(self, seventh: bool) -> Vec<Chord> {
        // 5 音の音階などは、もとの長調・短調で
        let scale = if self.scale.steps().len() == 7 { self.scale } else if self.scale.is_minor() { Scale::Minor } else { Scale::Major };
        let s = scale.steps();
        (0..7)
            .map(|i| {
                let at = |k: usize| (s[(i + k) % 7] + 12 * ((i + k) / 7) as u8) - s[i];
                let n = if seventh { 4 } else { 3 };
                let ivs: Vec<u8> = (0..n).map(|k| at(k * 2)).collect();
                let kind = KINDS.iter().position(|k| k.notes == ivs.as_slice()).unwrap_or(0) as u8;
                Chord { root: (self.tonic + s[i]) % 12, kind, bass: None }
            })
            .collect()
    }

    /// 調の中での、コードの度数（「IV」「vi」など。短い 3 度のコードは小文字）
    pub fn roman(self, c: Chord) -> String {
        const N: [&str; 12] = ["I", "bII", "II", "bIII", "III", "IV", "#IV", "V", "bVI", "VI", "bVII", "VII"];
        let n = N[((c.root + 12 - self.tonic) % 12) as usize];
        let k = c.info();
        let small = k.notes.contains(&3) && !k.notes.contains(&4);
        let tail = k.id.strip_prefix('m').filter(|r| small && !r.starts_with("aj")).unwrap_or(k.id);
        format!("{}{tail}", if small { n.to_lowercase() } else { n.to_string() })
    }
}

// ---------------------------------------------------------------------------
// コード
// ---------------------------------------------------------------------------

/// コードの種類
pub struct ChordKind {
    /// 書くときの名前（根音の後ろに付ける）
    pub id: &'static str,
    /// 根音からの半音の数
    pub notes: &'static [u8],
    /// 読むときの、ほかの書き方
    also: &'static [&'static str],
}

const fn k(id: &'static str, notes: &'static [u8], also: &'static [&'static str]) -> ChordKind {
    ChordKind { id, notes, also }
}

pub const KINDS: [ChordKind; 40] = [
    k("", &[0, 4, 7], &["maj", "M", "major"]),
    k("m", &[0, 3, 7], &["min", "-", "minor"]),
    k("7", &[0, 4, 7, 10], &["dom7"]),
    k("M7", &[0, 4, 7, 11], &["maj7", "Maj7", "△7", "△", "ma7", "j7"]),
    k("m7", &[0, 3, 7, 10], &["min7", "-7"]),
    k("mM7", &[0, 3, 7, 11], &["mmaj7", "m(maj7)", "mM7", "-M7", "m△7"]),
    k("dim", &[0, 3, 6], &["°", "o", "m-5", "mb5"]),
    k("dim7", &[0, 3, 6, 9], &["°7", "o7"]),
    k("m7b5", &[0, 3, 6, 10], &["m7-5", "m7(b5)", "ø", "ø7", "min7b5", "m7(-5)"]),
    k("aug", &[0, 4, 8], &["+", "+5", "#5", "(#5)"]),
    k("aug7", &[0, 4, 8, 10], &["7#5", "+7", "7+5", "7(#5)", "7aug"]),
    k("augM7", &[0, 4, 8, 11], &["M7#5", "maj7#5", "+M7", "M7(#5)"]),
    k("sus4", &[0, 5, 7], &["sus", "4"]),
    k("sus2", &[0, 2, 7], &["2"]),
    k("7sus4", &[0, 5, 7, 10], &["7sus", "sus7", "9sus4no9"]),
    k("6", &[0, 4, 7, 9], &["M6", "maj6"]),
    k("m6", &[0, 3, 7, 9], &["min6", "-6"]),
    k("add9", &[0, 4, 7, 14], &["(9)", "(add9)", "add2"]),
    k("madd9", &[0, 3, 7, 14], &["m(9)", "m(add9)", "madd2"]),
    k("9", &[0, 4, 7, 10, 14], &["7(9)"]),
    k("M9", &[0, 4, 7, 11, 14], &["maj9", "M7(9)", "△9"]),
    k("m9", &[0, 3, 7, 10, 14], &["min9", "m7(9)", "-9"]),
    k("69", &[0, 4, 7, 9, 14], &["6/9", "6(9)"]),
    k("m69", &[0, 3, 7, 9, 14], &["m6/9", "m6(9)"]),
    k("7b9", &[0, 4, 7, 10, 13], &["7(b9)", "7-9"]),
    k("7#9", &[0, 4, 7, 10, 15], &["7(#9)", "7+9"]),
    k("11", &[0, 4, 7, 10, 14, 17], &["7(11)"]),
    k("m11", &[0, 3, 7, 10, 14, 17], &["m7(11)", "min11"]),
    k("7#11", &[0, 4, 7, 10, 18], &["7(#11)"]),
    k("M7#11", &[0, 4, 7, 11, 18], &["maj7#11", "M7(#11)"]),
    k("13", &[0, 4, 7, 10, 14, 21], &["7(13)"]),
    k("M13", &[0, 4, 7, 11, 14, 21], &["maj13", "M7(13)"]),
    k("m13", &[0, 3, 7, 10, 14, 21], &["min13", "m7(13)"]),
    k("7b13", &[0, 4, 7, 10, 20], &["7(b13)"]),
    k("9sus4", &[0, 5, 7, 10, 14], &["9sus"]),
    k("7b5", &[0, 4, 6, 10], &["7-5", "7(b5)"]),
    k("5", &[0, 7], &["power"]),
    k("dimM7", &[0, 3, 6, 11], &["°M7"]),
    k("sus24", &[0, 2, 5, 7], &["sus2sus4"]),
    k("7alt", &[0, 4, 8, 10, 13, 15], &["alt"]),
];

/// コード。保存は「Am7/G」の形の文字
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Chord {
    pub root: Pc,
    /// `KINDS` の番号
    pub kind: u8,
    /// 一番下の音（根音と違うときだけ）
    pub bass: Option<Pc>,
}

impl Chord {
    pub fn info(&self) -> &'static ChordKind {
        &KINDS[(self.kind as usize).min(KINDS.len() - 1)]
    }

    pub fn parse(s: &str) -> Option<Chord> {
        let s = s.trim();
        let (root, rest) = take_pc(s)?;
        // 6/9 の「/」は、下の音の区切りではない
        let (kind, bass) = match rest.rsplit_once('/').and_then(|(a, b)| Some((a, take_pc(b).filter(|x| x.1.is_empty())?.0))) {
            Some((a, b)) => (a, Some(b)),
            None => match rest.rsplit_once("on").and_then(|(a, b)| Some((a, take_pc(b).filter(|x| x.1.is_empty())?.0))) {
                Some((a, b)) => (a, Some(b)),
                None => (rest, None),
            },
        };
        let kind = kind.trim();
        let i = KINDS.iter().position(|k| k.id == kind).or_else(|| KINDS.iter().position(|k| k.also.contains(&kind)))?;
        Some(Chord { root, kind: i as u8, bass: bass.filter(|b| *b != root) })
    }

    pub fn name(&self, flat: bool) -> String {
        let b = self.bass.map_or(String::new(), |b| format!("/{}", pc_name(b, flat)));
        format!("{}{}{b}", pc_name(self.root, flat), self.info().id)
    }

    pub fn transpose(self, by: i32) -> Chord {
        let t = |p: Pc| (p as i32 + by).rem_euclid(12) as Pc;
        Chord { root: t(self.root), bass: self.bass.map(t), ..self }
    }

    /// 一番下の音
    pub fn low(&self) -> Pc {
        self.bass.unwrap_or(self.root)
    }

    /// 構成音（低い順に積んだときの順。下の音は入れない）
    pub fn pcs(&self) -> Vec<Pc> {
        self.info().notes.iter().map(|n| (self.root + n) % 12).collect()
    }

    pub fn has(&self, key: u8) -> bool {
        self.info().notes.iter().any(|n| (self.root + n) % 12 == key % 12)
    }

    /// コードの音の中の、一番近い音（同じ近さなら下）
    pub fn nearest(&self, key: u8) -> u8 {
        (0..12).flat_map(|d| [key.checked_sub(d), key.checked_add(d).filter(|k| *k < 128)]).flatten().find(|k| self.has(*k)).unwrap_or(key)
    }

    /// 鳴らす形: `center` のまわりに、`n` 個までの音を積む。`before`（前の形）があれば、動きの小さい形を選ぶ
    pub fn voicing(&self, center: u8, n: usize, before: Option<&[u8]>) -> Vec<u8> {
        let mut pcs = self.pcs();
        // 音が多いときは、なくても響きの分かる 5 度と根音から減らす
        while pcs.len() > n.max(1) {
            let fifth = (self.root + 7) % 12;
            let i = pcs.iter().position(|p| *p == fifth).unwrap_or(if pcs.len() > 3 { 0 } else { pcs.len() - 1 });
            pcs.remove(i);
        }
        pcs.sort_unstable();
        pcs.dedup();
        let target = before.filter(|b| !b.is_empty()).map_or(center as f64, |b| (b.iter().map(|k| *k as f64).sum::<f64>() / b.len() as f64) * 0.7 + center as f64 * 0.3);
        let mut best: (f64, Vec<u8>) = (f64::MAX, Vec::new());
        for lowest in (center as i32 - 16)..=(center as i32 + 4) {
            if lowest < 0 || !pcs.contains(&((lowest % 12) as u8)) {
                continue;
            }
            let start = pcs.iter().position(|p| *p == (lowest % 12) as u8).unwrap_or(0);
            let mut v: Vec<i32> = vec![lowest];
            for i in 1..pcs.len() {
                let pc = pcs[(start + i) % pcs.len()] as i32;
                let last = *v.last().unwrap_or(&lowest);
                v.push(last + (pc - last).rem_euclid(12));
            }
            if v.iter().any(|k| !(0..128).contains(k)) {
                continue;
            }
            let mean = v.iter().sum::<i32>() as f64 / v.len() as f64;
            let moved = before.map_or(0.0, |b| v.iter().map(|k| b.iter().map(|o| (*o as i32 - k).abs()).min().unwrap_or(0) as f64).sum::<f64>() / v.len() as f64);
            let cost = (mean - target).abs() + moved * 1.5;
            if cost < best.0 {
                best = (cost, v.iter().map(|k| *k as u8).collect());
            }
        }
        best.1
    }
}

impl Serialize for Chord {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name(false))
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Chord::parse(&s).ok_or_else(|| serde::de::Error::custom(tf!("コード「{s}」が読めません")))
    }
}

/// 鳴っている音（高さと、長さなどの重み）に一番合うコード。音が 2 種類より少なければ None
pub fn detect(notes: &[(u8, f64)]) -> Option<Chord> {
    let mut w = [0f64; 12];
    for (k, v) in notes {
        w[(*k % 12) as usize] += v.max(0.0);
    }
    let total: f64 = w.iter().sum();
    if w.iter().filter(|v| **v > total * 0.04).count() < 2 {
        return None;
    }
    let low = notes.iter().filter(|n| n.1 > 0.0).map(|n| n.0).min()? % 12;
    let mut best: Option<(f64, Chord)> = None;
    for root in 0..12u8 {
        for (i, k) in KINDS.iter().enumerate() {
            // 簡単なコードほど選びやすく（9th などは、その音があるときだけ勝つ）
            let c = Chord { root, kind: i as u8, bass: None };
            let pcs = c.pcs();
            let hit: f64 = pcs.iter().map(|p| w[*p as usize]).sum();
            let missing = pcs.iter().filter(|p| w[**p as usize] <= total * 0.02).count() as f64;
            let mut s = hit / total - missing * 0.16 - k.notes.len() as f64 * 0.025 - i as f64 * 0.0008;
            if low == root {
                s += 0.12;
            }
            if w[root as usize] <= total * 0.02 {
                s -= 0.1;
            }
            if best.as_ref().is_none_or(|b| s > b.0) {
                best = Some((s, Chord { bass: (low != root && pcs.contains(&low)).then_some(low), ..c }));
            }
        }
    }
    best.map(|b| b.1)
}

/// 音（高さと重み）に一番合う長調・短調（Krumhansl の、調ごとの音の使われ方との相関）
pub fn detect_key(notes: &[(u8, f64)]) -> Option<Tonality> {
    const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let mut w = [0f64; 12];
    for (k, v) in notes {
        w[(*k % 12) as usize] += v.max(0.0);
    }
    if w.iter().sum::<f64>() <= 0.0 {
        return None;
    }
    let corr = |p: &[f64; 12], t: usize| {
        let (ma, mb) = (w.iter().sum::<f64>() / 12.0, p.iter().sum::<f64>() / 12.0);
        let (mut n, mut a, mut b) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (x, y) = (w[(i + t) % 12] - ma, p[i] - mb);
            n += x * y;
            a += x * x;
            b += y * y;
        }
        n / (a * b).sqrt().max(1e-12)
    };
    (0..12)
        .flat_map(|t| [(corr(&MAJOR, t), Tonality::new(t as u8, Scale::Major)), (corr(&MINOR, t), Tonality::new(t as u8, Scale::Minor))])
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|x| x.1)
}

/// よくあるコード進行（ハ長調で書く。短調の曲では、平行な長調に合わせて移す）
pub struct Progression {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    /// 1 つ 1 小節（「,」でつないだものは、1 小節を等しく分ける）
    pub chords: &'static str,
}

const fn p(id: &'static str, label: &'static str, hint: &'static str, chords: &'static str) -> Progression {
    Progression { id, label, hint, chords }
}

pub const PROGRESSIONS: [Progression; 32] = [
    p("royal", nt!("王道進行"), nt!("明るくて少し切ない。サビによく合う"), "F G Em Am"),
    p("royal7", nt!("王道進行 (おしゃれ)"), nt!("王道進行に 7 の音を足したもの"), "FM7 G7 Em7 Am7"),
    p("komuro", nt!("小室進行"), nt!("疾走感のある、短調から明るくなる進行"), "Am F G C"),
    p("canon", nt!("カノン進行"), nt!("やさしく流れる、昔からの定番"), "C G Am Em F C F G"),
    p("canon_down", nt!("カノン進行 (低音が下がる)"), nt!("低音が 1 つずつ下がっていく"), "C G/B Am Em/G F C/E Dm7 G"),
    p("pop", nt!("ポップ・パンク進行"), nt!("世界中のヒット曲で使われる 4 つ"), "C G Am F"),
    p("sensitive", nt!("切ない進行"), nt!("短調の感じから始まる 4 つ"), "Am F C G"),
    p("fifties", nt!("50 年代の進行"), nt!("懐かしい感じ"), "C Am F G"),
    p("three", nt!("3 つのコード"), nt!("一番簡単な形。明るい曲に"), "C F G C"),
    p("251", nt!("ツー・ファイブ・ワン"), nt!("ジャズの基本"), "Dm7 G7 CM7 CM7"),
    p("1625", nt!("イチロクニーゴー"), nt!("ぐるぐる回る、軽い感じ"), "CM7 Am7 Dm7 G7"),
    p("3625", nt!("逆循環"), nt!("途中から始まる感じの循環"), "Em7 Am7 Dm7 G7"),
    p("marunouchi", nt!("おしゃれ進行 (丸サ進行)"), nt!("大人っぽく、都会的"), "FM7 E7 Am7 Gm7,C7"),
    p("just", nt!("おしゃれ進行 (短い形)"), nt!("同じ 2 小節をくり返すダンス向き"), "FM7 E7 Am7 C7"),
    p("456", nt!("上がっていく進行"), nt!("サビの前で盛り上げる"), "F G Am Am"),
    p("4561", nt!("4561 進行"), nt!("前向きに進む感じ"), "F G Am C"),
    p("6415_7", nt!("切ない進行 (おしゃれ)"), nt!("7 の音を足して、大人っぽく"), "Am7 FM7 CM7 G"),
    p("subdominant_minor", nt!("泣ける終わり方"), nt!("4 番目のコードを短く (サブドミナントマイナー)"), "F Fm C C"),
    p("line_down", nt!("半音で下がる進行"), nt!("中の音が半音ずつ下がる (クリシェ)"), "C CM7 C7 F"),
    p("line_minor", nt!("半音で下がる進行 (短調)"), nt!("暗く、物語が始まる感じ"), "Am AmM7 Am7 Am6"),
    p("andalusia", nt!("スペイン風"), nt!("情熱的に下がっていく"), "Am G F E"),
    p("minor", nt!("短調の基本"), nt!("暗く、まっすぐ"), "Am Dm E7 Am"),
    p("epic", nt!("壮大な進行"), nt!("映画やゲームの場面に"), "Am F C G/B"),
    p("epic2", nt!("勇ましい進行"), nt!("戦いの場面に"), "Am G F G"),
    p("floating", nt!("浮遊感のある進行"), nt!("行き先をぼかして、ふわふわと"), "FM7 G/F Em7 Am7"),
    p("dim", nt!("ディミニッシュでつなぐ"), nt!("間に半音のコードを挟む"), "F F#dim7 G Am"),
    p("secondary", nt!("サビ前の盛り上げ"), nt!("次のコードへ強く進む 7 のコードを挟む"), "F G E7 Am"),
    p("blues", nt!("ブルース (12 小節)"), nt!("ロックンロールやブルースの形"), "C7 F7 C7 C7 F7 F7 C7 C7 G7 F7 C7 G7"),
    p("jazz_minor", nt!("ジャズ (短調)"), nt!("枯葉のような流れ"), "Dm7 G7 CM7 FM7 Bm7b5 E7 Am7 Am7"),
    p("lofi", nt!("ゆったりした進行"), nt!("作業中の BGM に"), "Dm9 G13 CM9 Am9"),
    p("city", nt!("シティポップ風"), nt!("夜のドライブに"), "FM7 G Em7 Am7,A7 Dm7 G7sus4 CM7 C7"),
    p("two", nt!("2 つのコードのくり返し"), nt!("リズムを聞かせる曲に"), "Am7 D7 Am7 D7"),
];

impl Progression {
    /// 調 `t` でのコードと、長さ（小節。1 より短いものも）
    pub fn chords(&self, t: Tonality) -> Vec<(Chord, f64)> {
        let major = if t.scale.is_minor() { t.tonic + 3 } else { t.tonic };
        self.chords
            .split_whitespace()
            .flat_map(|bar| {
                let v: Vec<&str> = bar.split(',').collect();
                let n = v.len() as f64;
                v.into_iter().filter_map(move |c| Some((Chord::parse(c)?.transpose(major as i32), 1.0 / n)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_and_chords_are_read_and_written() {
        assert_eq!((parse_note("C4"), parse_note("A4"), parse_note("Bb3"), parse_note("Cb4"), parse_note("60"), parse_note("H1")), (Some(60), Some(69), Some(58), Some(59), Some(60), None));
        assert_eq!((note_name(60, false, 4), note_name(61, true, 3), note_name(0, false, 4)), ("C4".into(), "Db3".into(), "C-1".to_string()));
        // C3 を真ん中のドとする数え方でも、書いたものを読める
        for m in [3, 4] {
            assert!((0..128).all(|k| [false, true].iter().all(|f| parse_in(&note_name(k, *f, m), m) == Some(k))));
        }
        assert_eq!((parse_in("Cb3", 3), parse_in("B#3", 3), parse_in("C9", 3), parse_in("C99999999999", 3)), (Some(59), Some(72), None, None));
        for (s, notes, back) in [("Am7/G", vec![9, 0, 4, 7], "Am7/G"), ("C", vec![0, 4, 7], "C"), ("F#m7b5", vec![6, 9, 0, 4], "F#m7b5"), ("Bbmaj7", vec![10, 2, 5, 9], "A#M7"), ("C6/9", vec![0, 4, 7, 9, 2], "C69"), ("Dm7onG", vec![2, 5, 9, 0], "Dm7/G"), ("E7(#9)", vec![4, 8, 11, 2, 7], "E7#9"), ("G+", vec![7, 11, 3], "Gaug")] {
            let c = Chord::parse(s).unwrap();
            assert_eq!((c.pcs(), c.name(false).as_str()), (notes, back), "{s}");
        }
        assert!(Chord::parse("X").is_none() && Chord::parse("Cfoo").is_none());
        // 種類の名前は重ならない・書いたものをそのまま読める
        for (i, x) in KINDS.iter().enumerate() {
            assert_eq!(Chord::parse(&format!("Eb{}", x.id)), Some(Chord { root: 3, kind: i as u8, bass: None }), "{}", x.id);
        }
    }

    #[test]
    fn keys_have_their_chords() {
        let c = Tonality::new(0, Scale::Major);
        assert_eq!(c.diatonic(false).iter().map(|x| x.name(false)).collect::<Vec<_>>(), ["C", "Dm", "Em", "F", "G", "Am", "Bdim"]);
        assert_eq!(c.diatonic(true).iter().map(|x| c.roman(*x)).collect::<Vec<_>>(), ["IM7", "ii7", "iii7", "IVM7", "V7", "vi7", "vii7b5"]);
        let am = Tonality::new(9, Scale::Minor);
        assert_eq!(am.diatonic(false).iter().map(|x| x.name(false)).collect::<Vec<_>>(), ["Am", "Bdim", "C", "Dm", "Em", "F", "G"]);
        assert_eq!((c.nearest(61), c.step(60, 2), c.step(60, -1), c.step(61, 1)), (60, 64, 59, 62));
        assert!(Tonality::new(5, Scale::Major).flats() && Tonality::new(2, Scale::Minor).flats() && !am.flats());
        // 進行は、どれも読めて、調に合わせて移る
        for x in &PROGRESSIONS {
            let v = x.chords(c);
            assert_eq!(v.len(), x.chords.split([' ', ',']).count(), "{}", x.id);
            assert!((v.iter().map(|c| c.1).sum::<f64>() - x.chords.split(' ').count() as f64).abs() < 1e-9);
        }
        let royal = &PROGRESSIONS[0];
        assert_eq!(royal.chords(Tonality::new(2, Scale::Major)).iter().map(|x| x.0.name(false)).collect::<Vec<_>>(), ["G", "A", "F#m", "Bm"]);
        assert_eq!(royal.chords(am).iter().map(|x| x.0.name(false)).collect::<Vec<_>>(), ["F", "G", "Em", "Am"]);
    }

    #[test]
    fn chords_and_keys_are_found_in_notes() {
        let of = |s: &str| detect(&s.split(' ').map(|n| (parse_note(n).unwrap(), 1.0)).collect::<Vec<_>>()).map(|c| c.name(false));
        assert_eq!(of("C3 E3 G3").as_deref(), Some("C"));
        assert_eq!(of("A2 C3 E3 G3").as_deref(), Some("Am7"));
        assert_eq!(of("E3 G3 C4").as_deref(), Some("C/E"));
        assert_eq!(of("G2 B2 D3 F3").as_deref(), Some("G7"));
        assert_eq!(of("D3 F#3 A3 C#4").as_deref(), Some("DM7"));
        assert_eq!(of("C3 C4"), None);
        let scale: Vec<(u8, f64)> = [(62, 3.0), (64, 1.0), (66, 2.0), (67, 1.0), (69, 3.0), (71, 1.0), (73, 1.0), (74, 3.0)].to_vec();
        assert_eq!(detect_key(&scale), Some(Tonality::new(2, Scale::Major)));
    }

    #[test]
    fn voicings_move_little() {
        let c = Chord::parse("C").unwrap().voicing(60, 3, None);
        let f = Chord::parse("F").unwrap().voicing(60, 3, Some(&c));
        assert!(c.len() == 3 && f.len() == 3 && c.iter().zip(&f).all(|(a, b)| (*a as i32 - *b as i32).abs() <= 3), "{c:?} {f:?}");
        let n = Chord::parse("G13").unwrap().voicing(60, 4, None);
        assert!(n.len() == 4 && [11, 5].iter().all(|p| n.iter().any(|k| k % 12 == *p)), "3 度と 7 度は残す {n:?}");
    }
}

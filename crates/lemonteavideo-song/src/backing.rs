//! 伴奏づくり: コードと場面から、ドラム・ベース・コード楽器・ストリングスの音符を作る。
//!
//! 曲の感じ（`Style`）ごとに、1 小節分のリズムを短い文字で持つ。できるのは普通の音符なので、あとから直せる。
//! 同じ種（`seed`）なら、いつも同じものができる。

use crate::edit::split;
use crate::model::{Clip, Made, Note, SectionKind, Song, Source, Track, TrackKind};
use crate::theory::Chord;
use crate::{Op, TICKS, Tick, TimeMap};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 楽器の役
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Drums,
    Bass,
    /// ピアノやギター
    Chords,
    /// 長く伸ばす音
    Pad,
    /// 細かく動く分散和音
    Arp,
}

impl Role {
    pub const ALL: [Role; 5] = [Role::Drums, Role::Bass, Role::Chords, Role::Pad, Role::Arp];

    pub fn label(self) -> &'static str {
        match self {
            Role::Drums => tr!("ドラム"),
            Role::Bass => tr!("ベース"),
            Role::Chords => tr!("コード楽器"),
            Role::Pad => tr!("ストリングス・パッド"),
            Role::Arp => tr!("分散和音"),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Role::Drums => "drums",
            Role::Bass => "bass",
            Role::Chords => "chords",
            Role::Pad => "pad",
            Role::Arp => "arp",
        }
    }
}

/// 音色: GM の番号か、内蔵のシンセの名前
#[derive(Clone, Copy)]
enum Tone {
    Gm(u8),
    Synth(&'static str),
    Kit,
    SynthKit(&'static str),
}

impl Tone {
    fn source(self) -> Source {
        match self {
            Tone::Gm(p) => Source::Gm { program: p, bank: 0, drums: false },
            Tone::Kit => Source::Gm { program: 0, bank: 0, drums: true },
            Tone::Synth(s) | Tone::SynthKit(s) => Source::Synth { preset: s.into(), values: Default::default() },
        }
    }
}

/// 曲の感じ。リズムは 1 小節（4/4）を 16 に分けて書く:
/// - ドラム: 楽器ごとに 1 行。`x` 普通・`X` 強い・`o` 弱い・`.` なし
/// - ベース: `1` 根の音・`5` 5 度・`8` 1 オクターブ上・`3` 3 度・`-` 前の音を伸ばす・`.` 休み・`>` 次のコードへ半音で近づく
/// - コード: `x` 弾く・`X` 強く・`-` 伸ばす・`.` 休み・`b` 一番下の音だけ・`u` 上の音だけ
pub struct Style {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    /// 合うテンポ
    pub bpm: (u16, u16),
    /// 8 分・16 分のはね方（0 = まっすぐ、1 = 3 連符）と、はねる細かさ（8 か 16）
    swing: (f64, u8),
    /// ドラム: 静かな所・ふつう・盛り上がる所
    drums: [&'static [(u8, &'static str)]; 3],
    fill: &'static [(u8, &'static str)],
    bass: [&'static str; 3],
    chords: [&'static str; 3],
    /// 分散和音の順（和音の下からの番号。空なら作らない）
    arp: &'static str,
    tones: [Tone; 5],
}

const KICK: u8 = 36;
const SNARE: u8 = 38;
const RIM: u8 = 37;
const CLAP: u8 = 39;
const HAT: u8 = 42;
const OPEN: u8 = 46;
const RIDE: u8 = 51;
const CRASH: u8 = 49;
const TOM1: u8 = 50;
const TOM2: u8 = 47;
const TOM3: u8 = 43;
const SHAKER: u8 = 70;

pub const STYLES: [Style; 9] = [
    Style {
        id: "pop",
        label: nt!("ポップ"),
        hint: nt!("8 ビートの、明るい定番"),
        bpm: (90, 140),
        swing: (0.0, 8),
        drums: [
            &[(KICK, "X.......x.......") , (RIM, "....x.......x..."), (HAT, "x.o.x.o.x.o.x.o.")],
            &[(KICK, "X.....x.x......."), (SNARE, "....X.......X..."), (HAT, "x.o.x.o.x.o.x.o.")],
            &[(KICK, "X..x..x.x.x....."), (SNARE, "....X.......X..o"), (HAT, "x.x.x.x.x.x.x.o."), (OPEN, "..............x.")],
        ],
        fill: &[(KICK, "X...x..."), (SNARE, "x.x.xxxx"), (TOM1, "........")],
        bass: ["1-------1-------", "1-----1-1---5---", "1-1-1-1-1-1-5-8-"],
        chords: ["X---------------", "X-----x-x---x---", "X--x--x-x--x--x-"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(33), Tone::Gm(0), Tone::Gm(48), Tone::Gm(25)],
    },
    Style {
        id: "ballad",
        label: nt!("バラード"),
        hint: nt!("ゆっくり、歌を聞かせる曲に"),
        bpm: (60, 90),
        swing: (0.0, 8),
        drums: [
            &[(HAT, "o...o...o...o...")],
            &[(KICK, "X.........x....."), (RIM, "........x......."), (HAT, "x.o.x.o.x.o.x.o.")],
            &[(KICK, "X.....x...x....."), (SNARE, "........X......."), (HAT, "x.x.x.x.x.x.x.x."), (CRASH, "................")],
        ],
        fill: &[(SNARE, "....x.xx"), (TOM1, "x......."), (TOM2, "..x....."), (KICK, "X.......")],
        bass: ["1---------------", "1-------5---1---", "1-----5-8---5---"],
        chords: ["b-u-u-u-b-u-u-u-", "b-x-u-x-b-x-u-x-", "X-x-x-x-X-x-x-x-"],
        arp: "02120212",
        tones: [Tone::Kit, Tone::Gm(32), Tone::Gm(0), Tone::Gm(48), Tone::Gm(46)],
    },
    Style {
        id: "rock",
        label: nt!("ロック"),
        hint: nt!("ギターで、力強く"),
        bpm: (110, 190),
        swing: (0.0, 8),
        drums: [
            &[(KICK, "X.......X......."), (SNARE, "....X.......X..."), (HAT, "x.x.x.x.x.x.x.x.")],
            &[(KICK, "X.x.....X.x....."), (SNARE, "....X.......X..."), (HAT, "X.x.X.x.X.x.X.x.")],
            &[(KICK, "X.x...x.X.x...x."), (SNARE, "....X.......X..."), (CRASH, "X..............."), (RIDE, "X.x.X.x.X.x.X.x.")],
        ],
        fill: &[(SNARE, "xxxx...."), (TOM1, "....xx.."), (TOM3, "......xx"), (KICK, "X...X...")],
        bass: ["1-1-1-1-1-1-1-1-", "1-1-1-1-1-1-1-1-", "1-1-1-1-1-1-1-8-"],
        chords: ["X-------X-------", "X-x-x-x-X-x-x-x-", "XxxxXxxxXxxxXxxx"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(34), Tone::Gm(29), Tone::Gm(16), Tone::Gm(27)],
    },
    Style {
        id: "dance",
        label: nt!("ダンス"),
        hint: nt!("4 つ打ちの、クラブ向け"),
        bpm: (118, 150),
        swing: (0.0, 16),
        drums: [
            &[(KICK, "X...X...X...X..."), (HAT, "..x...x...x...x.")],
            &[(KICK, "X...X...X...X..."), (CLAP, "....X.......X..."), (OPEN, "..x...x...x...x."), (HAT, "x.....x.x.....x.")],
            &[(KICK, "X...X...X...X..."), (CLAP, "....X.......X..."), (OPEN, "..X...X...X...X."), (HAT, "xoxoxoxoxoxoxoxo"), (CRASH, "................")],
        ],
        fill: &[(CLAP, "x.x.xxxx"), (KICK, "X.X.X.X.")],
        bass: ["..1-..1-..1-..1-", "..1-..1-..1-..8-", ".11-.11-.11-.18-"],
        chords: ["X---------------", "x..x..x...x..x..", "X..X..X.X..X..X."],
        arp: "0121012101210121",
        tones: [Tone::SynthKit("drums"), Tone::Synth("wide_bass"), Tone::Synth("super_saw"), Tone::Synth("bright_pad"), Tone::Synth("saw_lead")],
    },
    Style {
        id: "city",
        label: nt!("シティポップ"),
        hint: nt!("都会的で、軽く跳ねる"),
        bpm: (90, 118),
        swing: (0.25, 16),
        drums: [
            &[(KICK, "X.......x......."), (RIM, "....x.......x..."), (HAT, "x.xox.xox.xox.xo")],
            &[(KICK, "X..x..x.x....x.."), (SNARE, "....X.......X..."), (HAT, "xoxoxoxoxoxoxoxo")],
            &[(KICK, "X..x..x.x..x.x.."), (SNARE, "....X..o.o..X..."), (HAT, "xoxoxoxoxoxoxo.."), (OPEN, "..............x.")],
        ],
        fill: &[(SNARE, "x..xx.xx"), (TOM1, "..x....."), (KICK, "X..x....")],
        bass: ["1-----1-5-------", "1--1.8--1-5-.8->", "1.81.8.11.51.8->"],
        chords: ["X-------x-------", "x..x--.x..x-..x.", "X.xx-.xxX.xx-.x."],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(36), Tone::Gm(4), Tone::Gm(50), Tone::Gm(27)],
    },
    Style {
        id: "lofi",
        label: nt!("ローファイ"),
        hint: nt!("作業中の BGM に"),
        bpm: (68, 92),
        swing: (0.45, 16),
        drums: [
            &[(KICK, "X.........x....."), (RIM, "....x.......x...")],
            &[(KICK, "X......x..x....."), (SNARE, "....x.......x..."), (HAT, "x.x.x.xox.x.x.x.")],
            &[(KICK, "X..x...x..x....."), (SNARE, "....x.......x..o"), (HAT, "x.xox.xox.xox.x."), (SHAKER, "o.o.o.o.o.o.o.o.")],
        ],
        fill: &[(SNARE, "....x..o"), (KICK, "x..x....")],
        bass: ["1---------------", "1-----5-1-------", "1-----5-8---5---"],
        chords: ["X---------------", "x-------..x-----", "x-----x-..x---x-"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(32), Tone::Gm(4), Tone::Gm(89), Tone::Gm(11)],
    },
    Style {
        id: "bossa",
        label: nt!("ボサノバ"),
        hint: nt!("静かで、おだやかなラテン"),
        bpm: (110, 150),
        swing: (0.0, 8),
        drums: [
            &[(KICK, "x.....xox.....xo"), (SHAKER, "o.o.o.o.o.o.o.o.")],
            &[(KICK, "x.....xox.....xo"), (RIM, "x..x..x...x..x.."), (SHAKER, "x.o.x.o.x.o.x.o.")],
            &[(KICK, "X.....xoX.....xo"), (RIM, "x..x..x...x..x.."), (HAT, "x.x.x.x.x.x.x.x."), (SHAKER, "xoxoxoxoxoxoxoxo")],
        ],
        fill: &[(RIM, "x..x.xx."), (TOM2, ".......x")],
        bass: ["1-----5-5-----1-", "1-----5-5-----1-", "1-----5-8-----5-"],
        chords: ["x--x----x-x-----", "x--x--x-.-x--x--", "x--x--x-.-x--x--"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(32), Tone::Gm(24), Tone::Gm(49), Tone::Gm(73)],
    },
    Style {
        id: "jazz",
        label: nt!("ジャズ"),
        hint: nt!("跳ねる 4 ビート。歩くベース"),
        bpm: (100, 200),
        swing: (1.0, 8),
        drums: [
            &[(RIDE, "x...x.x.x...x.x."), (44, "....x.......x...")],
            &[(RIDE, "X...x.x.X...x.x."), (44, "....x.......x..."), (KICK, "o...o...o...o...")],
            &[(RIDE, "X...x.x.X...x.x."), (44, "....x.......x..."), (KICK, "x.....o.x......."), (SNARE, "......o...o...o.")],
        ],
        fill: &[(SNARE, "x.x.x.x."), (TOM2, "......x."), (KICK, "x...x...")],
        bass: ["1-------5-------", "1---3---5--->---", "1---3---5--->---"],
        chords: ["X---------------", "x.....x-........", "x.....x-..x...x-"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(32), Tone::Gm(0), Tone::Gm(48), Tone::Gm(26)],
    },
    Style {
        id: "acoustic",
        label: nt!("弾き語り"),
        hint: nt!("アコギ 1 本の感じ。カホンのような太鼓と"),
        bpm: (70, 130),
        swing: (0.0, 16),
        drums: [
            &[(SHAKER, "o.o.o.o.o.o.o.o.")],
            &[(KICK, "x.....x.x......."), (RIM, "....x.......x..."), (SHAKER, "x.o.x.o.x.o.x.o.")],
            &[(KICK, "X.....x.x.x....."), (RIM, "....x..o....x..o"), (SHAKER, "xoxoxoxoxoxoxoxo")],
        ],
        fill: &[(RIM, "x.x.xxx."), (KICK, "x...x...")],
        bass: ["1---------------", "1-------5-------", "1-----1-5---1---"],
        chords: ["b-u-x-u-b-u-x-u-", "X---x-xx.xx-x-x-", "X-x-X-xx.xX-x-xx"],
        arp: "",
        tones: [Tone::Kit, Tone::Gm(32), Tone::Gm(25), Tone::Gm(48), Tone::Gm(24)],
    },
];

pub fn style(id: &str) -> Option<&'static Style> {
    STYLES.iter().find(|s| s.id == id)
}

/// 決まった順に出る、小さなゆらぎ（-1〜1）
pub(crate) struct Wobble(u64);

impl Wobble {
    pub(crate) fn new(seed: u64) -> Wobble {
        Wobble(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    pub(crate) fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as f64 / (1u64 << 23) as f64 - 1.0
    }
}

/// 場面の盛り上がり（0 = 静か、1 = ふつう、2 = 盛り上がる）
fn energy(k: Option<SectionKind>) -> usize {
    match k {
        Some(SectionKind::Intro | SectionKind::Outro | SectionKind::Break) => 0,
        Some(SectionKind::Chorus | SectionKind::Solo) => 2,
        _ => 1,
    }
}

/// 1 小節の中の、16 分の 1 の位置（はね方を入れて）。小節の長さが 4/4 でなければ、くり返すか、途中で切る
fn step_at(s: &Style, start: Tick, i: usize) -> Tick {
    let step = TICKS / 4;
    let (amount, unit) = s.swing;
    let late = match unit {
        // 8 分の裏（2・6・10・14 と、その後ろ）を遅らせる
        8 if i % 4 >= 2 => (TICKS as f64 / 6.0 * amount * if i % 4 == 2 { 1.0 } else { 0.5 }) as Tick,
        16 if i % 2 == 1 => (TICKS as f64 / 12.0 * amount) as Tick,
        _ => 0,
    };
    start + step * i as Tick + late
}

struct Bar {
    at: Tick,
    /// 16 分の数
    steps: usize,
    energy: usize,
    /// 次の小節で場面が変わる
    last: bool,
    /// 場面の始まり
    first: bool,
}

fn bars(song: &Song, map: &TimeMap, from: Tick, to: Tick) -> Vec<Bar> {
    let mut v = Vec::new();
    let mut at = map.bar_of(from).0;
    while at < to {
        let end = map.bar_of(at).1;
        let here = song.section_at(at);
        let next = song.section_at(end);
        let changes = here.map(|s| s.at) != next.map(|s| s.at) || end >= to;
        // 場面がなければ、8 小節ごとに区切りを付ける
        let n = v.len();
        let last = if song.sections.is_empty() { n % 8 == 7 || end >= to } else { changes || n % 8 == 7 };
        v.push(Bar { at, steps: ((end - at) / (TICKS / 4)) as usize, energy: energy(here.map(|s| s.kind)), last, first: here.is_some_and(|s| s.at == at) || (song.sections.is_empty() && n % 8 == 0) });
        at = end;
    }
    v
}

fn cell(p: &str, i: usize) -> u8 {
    p.as_bytes()[i % p.len()]
}

fn human(w: &mut Wobble, v: f64) -> u8 {
    (v + w.next() * 5.0).round().clamp(1.0, 127.0) as u8
}

/// 1 小節分のドラム
fn drums(s: &Style, b: &Bar, w: &mut Wobble, out: &mut Vec<Note>) {
    let lines = s.drums[b.energy];
    // 場面の終わりの 2 拍は、おかず
    let half = b.steps.saturating_sub(8);
    let fill = b.last && b.energy > 0;
    for (key, p) in lines {
        for i in 0..b.steps {
            if fill && i >= half && *key != HAT && *key != RIDE {
                continue;
            }
            let v = match cell(p, i) {
                b'X' => 116.0,
                b'x' => 94.0,
                b'o' => 52.0,
                _ => continue,
            };
            out.push(Note::new(step_at(s, b.at, i), TICKS / 8, *key, human(w, v)));
        }
    }
    if fill {
        for (key, p) in s.fill {
            for i in 0..8.min(b.steps) {
                let v = match cell(p, i) {
                    b'X' => 114.0,
                    b'x' => 84.0 + i as f64 * 4.0,
                    b'o' => 56.0,
                    _ => continue,
                };
                out.push(Note::new(step_at(s, b.at, half + i), TICKS / 8, *key, human(w, v)));
            }
        }
    }
}

/// `[from, to)` の小節に、`s` のドラムを（コードも場面も見ない。`beat::pattern`）
pub(crate) fn beat(map: &TimeMap, s: &Style, energy: usize, from: Tick, to: Tick, fill: bool, seed: u64) -> Vec<Note> {
    let mut w = Wobble::new(seed);
    let mut out = Vec::new();
    let mut at = map.bar_of(from).0;
    while at < to {
        let end = map.bar_of(at).1;
        drums(s, &Bar { at, steps: ((end - at) / (TICKS / 4)) as usize, energy, last: fill && end >= to, first: false }, &mut w, &mut out);
        at = end;
    }
    out
}

/// 伴奏の音符（曲の頭からの時刻）
fn play(song: &Song, map: &TimeMap, s: &Style, role: Role, from: Tick, to: Tick, seed: u64) -> Vec<Note> {
    let mut w = Wobble(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ role as u64);
    let mut out = Vec::new();
    let list = bars(song, map, from, to);
    let chord = |t: Tick| song.chord_at(t);
    match role {
        Role::Drums => {
            for b in &list {
                drums(s, b, &mut w, &mut out);
                // 盛り上がる場面の頭にシンバル
                if b.first && b.energy == 2 {
                    out.push(Note::new(b.at, TICKS, CRASH, 108));
                }
            }
        }
        Role::Bass => {
            for (n, b) in list.iter().enumerate() {
                let p = s.bass[b.energy];
                let mut i = 0;
                while i < b.steps {
                    let c = cell(p, i);
                    let at = step_at(s, b.at, i);
                    let mut j = i + 1;
                    while j < b.steps && cell(p, j) == b'-' && song.chord_at(step_at(s, b.at, j)) == chord(at) {
                        j += 1;
                    }
                    // コードが変わった所で伸ばしている音は、新しい根の音で弾き直す
                    let hit = c != b'.' && (c != b'-' || (i > 0 && chord(at) != chord(at - 1)));
                    if hit && let Some(x) = chord(at) {
                        let root = low(x.low(), 28);
                        let has = |iv: u8| x.info().notes.contains(&iv);
                        let key = match c {
                            b'5' => root + if has(7) { 7 } else if has(6) { 6 } else if has(8) { 8 } else { 7 },
                            b'8' => root + 12,
                            b'3' => root + if has(4) { 4 } else if has(3) { 3 } else { 5 },
                            b'>' => {
                                // 次の小節のコードの根へ、半音下か上から
                                let next = list.get(n + 1).and_then(|b| chord(b.at)).map_or(root, |c| low(c.low(), 28));
                                if next > root { next - 1 } else { next + 1 }
                            }
                            _ => root,
                        };
                        let end = if j >= b.steps { b.at + (TICKS / 4) * b.steps as Tick } else { step_at(s, b.at, j) };
                        out.push(Note::new(at, ((end - at) * 9 / 10).max(1), key, human(&mut w, if i == 0 { 104.0 } else { 90.0 })));
                    }
                    i = j;
                }
            }
        }
        Role::Chords => {
            let mut before: Option<Vec<u8>> = None;
            for b in &list {
                let p = s.chords[b.energy];
                let mut i = 0;
                while i < b.steps {
                    let c = cell(p, i);
                    let at = step_at(s, b.at, i);
                    let mut j = i + 1;
                    while j < b.steps && cell(p, j) == b'-' && chord(step_at(s, b.at, j)) == chord(at) {
                        j += 1;
                    }
                    let hit = c != b'.' && (c != b'-' || (i > 0 && chord(at) != chord(at - 1)));
                    if hit && let Some(x) = chord(at) {
                        let v = x.voicing(62, 4, before.as_deref());
                        let end = if j >= b.steps { b.at + (TICKS / 4) * b.steps as Tick } else { step_at(s, b.at, j) };
                        let part: &[u8] = match c {
                            b'b' => &v[..1],
                            b'u' => &v[1..],
                            _ => &v,
                        };
                        let vel = match c {
                            b'X' => 92.0,
                            b'b' => 80.0,
                            b'u' => 66.0,
                            _ => 76.0,
                        };
                        for (k, key) in part.iter().enumerate() {
                            // 弾くときの、ほんの少しのばらつき
                            let late = k as Tick * 12;
                            out.push(Note::new(at + late, ((end - at) * 19 / 20 - late).max(1), *key, human(&mut w, vel)));
                        }
                        before = Some(v);
                    }
                    i = j;
                }
            }
        }
        Role::Pad => {
            let mut before: Option<Vec<u8>> = None;
            for c in song.chords.iter().filter(|c| c.at < to && c.at + c.len > from) {
                let v = c.chord.voicing(67, 3, before.as_deref());
                let (a, b) = (c.at.max(from), (c.at + c.len).min(to));
                // 静かな場面では弾かない
                if energy(song.section_at(a).map(|s| s.kind)) > 0 {
                    for k in &v {
                        out.push(Note::new(a, b - a, *k, human(&mut w, 62.0)));
                    }
                }
                before = Some(v);
            }
        }
        Role::Arp => {
            let mut before: Option<Vec<u8>> = None;
            let order = if s.arp.is_empty() { "0123210123210123" } else { s.arp };
            // 1 つの長さ: 8 個なら 8 分、16 個なら 16 分
            let wide = if order.len() <= 8 { 2 } else { 1 };
            for b in &list {
                for i in (0..b.steps).step_by(wide) {
                    let at = step_at(s, b.at, i);
                    let Some(x) = chord(at) else { continue };
                    let v = x.voicing(72, 4, before.as_deref());
                    let k = (cell(order, i / wide) - b'0') as usize;
                    out.push(Note::new(at, TICKS / 4 * wide as Tick, v[k.min(v.len() - 1)], human(&mut w, if i % 4 == 0 { 78.0 } else { 64.0 })));
                    before = Some(v);
                }
            }
        }
    }
    out.retain(|n| n.at >= from && n.at < to);
    for n in &mut out {
        n.len = n.len.min(to - n.at).max(1);
    }
    out
}

/// 音名 `pc` の、`base` 以上でいちばん低い鍵
fn low(pc: u8, base: u8) -> u8 {
    base + (pc + 12 - base % 12) % 12
}

/// `[from, to)` の伴奏のクリップを作る
pub fn clip(song: &Song, s: &Style, role: Role, from: Tick, to: Tick, seed: u64) -> Clip {
    let map = song.map();
    let v = play(song, &map, s, role, from, to, seed).into_iter().map(|n| Note { at: n.at - from, ..n }).collect();
    let mut c = Clip::notes(from, to - from, v);
    c.made = Some(Made { style: s.id.into(), part: role.id().into(), seed, edited: false });
    c
}

/// 伴奏のトラックを作る（音色は、曲の感じに合うもの）
pub fn track(song: &Song, s: &Style, role: Role, from: Tick, to: Tick, seed: u64) -> Track {
    let i = Role::ALL.iter().position(|r| *r == role).unwrap_or(0);
    let mut t = Track { name: role.label().into(), kind: TrackKind::Notes, source: s.tones[i].source(), clips: vec![Arc::new(clip(song, s, role, from, to, seed))], part: role.id().into(), ..Default::default() };
    // 混ぜたときに、歌の場所が空くくらいの音量
    t.channel.gain_db = match role {
        Role::Drums => -4.0,
        Role::Bass => -5.0,
        Role::Chords => -9.0,
        Role::Pad => -14.0,
        Role::Arp => -13.0,
    };
    t.channel.pan = match role {
        Role::Chords => -18.0,
        Role::Arp => 24.0,
        _ => 0.0,
    };
    t
}

/// 前に作った、`role` の伴奏のトラック
fn place(song: &Song, role: Role) -> Option<&Arc<Track>> {
    let notes = || song.tracks.iter().filter(|t| t.kind == TrackKind::Notes);
    notes().find(|t| t.clips.iter().any(|c| c.made.as_ref().is_some_and(|m| m.part == role.id()))).or_else(|| notes().find(|t| t.part == role.id()))
}

/// 自分で書いた・直したクリップか（作り直すときに残す）
fn own(c: &Clip) -> bool {
    c.made.as_ref().is_none_or(|m| m.edited)
}

/// `[from, to)` に、自分で書いた・直したクリップがあって、`ops` で作り直さない所のあるパート
pub fn kept(song: &Song, roles: &[Role], from: Tick, to: Tick) -> Vec<Role> {
    let map = song.map();
    roles.iter().copied().filter(|r| place(song, *r).is_some_and(|t| t.clips.iter().any(|c| own(c) && c.at < to && c.end(&map) > from))).collect()
}

/// 伴奏を作るコマンド。前に作った伴奏のトラックがあれば、その範囲だけを入れ替える（音色や音量・範囲の外・自分で直したクリップは、そのまま）
pub fn ops(song: &Song, s: &Style, roles: &[Role], from: Tick, to: Tick, seed: u64) -> Vec<Op> {
    let map = song.map();
    let mut out = Vec::new();
    for &r in roles {
        let Some(t) = place(song, r) else {
            out.push(Op::AddTrack { track: track(song, s, r, from, to, seed), index: None });
            continue;
        };
        let (mut gone, mut new, mut free) = (Vec::new(), Vec::new(), Vec::new());
        let mut at = from;
        for c in t.clips.iter().filter(|c| c.at < to && c.end(&map) > from) {
            if own(c) {
                free.push((at, c.at));
                at = at.max(c.end(&map));
                continue;
            }
            gone.push(c.id.clone());
            // 範囲からはみ出す分は、残す
            new.extend(split(c, from, &map).map(|x| x.0));
            new.extend(split(c, to, &map).map(|x| x.1));
        }
        let whole = free.is_empty();
        free.push((at, to));
        new.extend(free.into_iter().filter(|(a, b)| a < b).map(|(a, b)| clip(song, s, r, a, b, seed)).filter(|c| whole || c.as_notes().is_some_and(|n| !n.list.is_empty())));
        if !gone.is_empty() {
            out.push(Op::RemoveClips { ids: gone });
        }
        if !new.is_empty() {
            out.push(Op::AddClips { track: t.id.clone(), clips: new });
        }
    }
    out
}

/// 「C G/B Am F,G」のような、文字のコードの並び（1 つ 1 小節。「,」で 1 小節を分ける）
pub fn parse_chords(s: &str) -> std::result::Result<Vec<(Chord, f64)>, String> {
    let mut out = Vec::new();
    for bar in s.split(|c: char| c.is_whitespace() || c == '|').filter(|b| !b.is_empty()) {
        let v: Vec<&str> = bar.split(',').filter(|c| !c.is_empty()).collect();
        for c in &v {
            out.push((Chord::parse(c).ok_or_else(|| tf!("コード「{}」を読めません", c))?, 1.0 / v.len() as f64));
        }
    }
    Ok(out)
}

/// 進行を、`from` から `to` までくり返して並べる
pub fn lay_chords(song: &Song, list: &[(Chord, f64)], from: Tick, to: Tick) -> Vec<crate::ChordAt> {
    let map = song.map();
    let mut out = Vec::new();
    if list.is_empty() {
        return out;
    }
    let mut at = from;
    'all: loop {
        for (c, n) in list {
            if at >= to {
                break 'all;
            }
            let (a, b) = map.bar_of(at);
            let len = (((b - a) as f64 * n).round() as Tick).max(1).min(to - at);
            out.push(crate::ChordAt { at, len, chord: *c });
            at += len;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::PROGRESSIONS;
    use crate::{Section, Tonality};

    fn song() -> Song {
        let mut s = Song::default();
        let bar = TICKS * 4;
        s.chords = lay_chords(&s, &PROGRESSIONS[1].chords(Tonality::default()), 0, bar * 16);
        s.sections = vec![
            Section { at: 0, kind: SectionKind::Intro, name: String::new() },
            Section { at: bar * 4, kind: SectionKind::Verse, name: String::new() },
            Section { at: bar * 8, kind: SectionKind::Chorus, name: String::new() },
        ];
        s
    }

    #[test]
    fn every_style_makes_every_part() {
        let s = song();
        let end = TICKS * 64;
        for x in &STYLES {
            for lines in x.drums.iter().chain([&x.fill]) {
                assert!(lines.iter().all(|l| l.1.len() == 16 || l.1.len() == 8), "{}", x.id);
            }
            assert!(x.bass.iter().chain(&x.chords).all(|p| p.len() == 16), "{}", x.id);
            for r in Role::ALL {
                let c = clip(&s, x, r, 0, end, 1);
                let n = c.as_notes().unwrap();
                assert!(n.list.len() >= if r == Role::Pad { 30 } else { 16 }, "{} {r:?} {}", x.id, n.list.len());
                assert!(n.list.iter().all(|n| n.at >= 0 && n.at + n.len <= end && n.vel > 0), "{} {r:?}", x.id);
                // 同じ種なら同じ、違う種なら違う
                assert_eq!(c.body, clip(&s, x, r, 0, end, 1).body);
                assert_ne!(c.body, clip(&s, x, r, 0, end, 2).body);
                // 旋律の楽器は、鳴っているコードの音だけ（ベースのつなぎの音は除く）
                if matches!(r, Role::Chords | Role::Pad | Role::Arp) {
                    assert!(n.list.iter().all(|n| s.chord_at(n.at).unwrap().has(n.key)), "{} {r:?}", x.id);
                }
                if r == Role::Bass {
                    let off = n.list.iter().filter(|n| { let c = s.chord_at(n.at).unwrap(); !c.has(n.key) && n.key % 12 != c.low() }).count();
                    assert!(off * 4 < n.list.len() && n.list.iter().all(|n| (28..=52).contains(&n.key)), "{} {off}", x.id);
                }
            }
        }
    }

    #[test]
    fn the_chorus_is_livelier_than_the_intro() {
        let s = song();
        let bar = TICKS * 4;
        for x in &STYLES {
            let v = play(&s, &s.map(), x, Role::Drums, 0, bar * 16, 3);
            let count = |a: Tick, b: Tick| v.iter().filter(|n| (bar * a..bar * b).contains(&n.at)).count();
            assert!(count(0, 3) < count(8, 11), "{}: {} {}", x.id, count(0, 3), count(8, 11));
            // サビの頭にシンバル
            assert!(v.iter().any(|n| n.at == bar * 8 && n.key == CRASH), "{}", x.id);
        }
    }

    #[test]
    fn making_again_keeps_the_sounds() {
        let mut e = crate::Editor::new(song());
        let end = TICKS * 64;
        e.apply_all(ops(&e.song().clone(), style("pop").unwrap(), &[Role::Drums, Role::Bass], 0, end, 0)).unwrap();
        let ids: Vec<String> = e.song().tracks.iter().map(|t| t.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        e.apply(Op::SetChannel { track: ids[1].clone(), change: crate::edit::ChannelChange { gain_db: Some(-20.0), ..Default::default() } }).unwrap();
        let old = e.song().tracks[1].clips[0].clone();
        e.apply_all(ops(&e.song().clone(), style("rock").unwrap(), &[Role::Bass, Role::Chords], 0, end, 1)).unwrap();
        let s = e.song();
        assert_eq!((s.tracks.len(), s.tracks[1].id.clone(), s.tracks[1].channel.gain_db, s.tracks[1].clips.len()), (3, ids[1].clone(), -20.0, 1));
        assert_ne!(s.tracks[1].clips[0].body, old.body);
        // キーを変えても、前に作った伴奏だと分かる
        e.apply_all(crate::transpose::ops(&e.song().clone(), 2, None, true).unwrap()).unwrap();
        e.apply_all(ops(&e.song().clone(), style("pop").unwrap(), &[Role::Bass], 0, end, 2)).unwrap();
        assert_eq!((e.song().tracks.len(), e.song().tracks[1].clips.len()), (3, 1));
        // 範囲を決めて作り直すと、範囲の外はそのまま
        let list = |e: &crate::Editor| -> Vec<(Tick, Tick, u8)> { e.song().tracks[1].clips.iter().flat_map(|c| c.as_notes().unwrap().played().map(|(a, l, n)| (c.at + a, l, n.key)).collect::<Vec<_>>()).collect() };
        let (a, b, before) = (TICKS * 16, TICKS * 32, list(&e));
        e.apply_all(ops(&e.song().clone(), style("rock").unwrap(), &[Role::Bass], a, b, 9)).unwrap();
        let out = |v: &[(Tick, Tick, u8)]| v.iter().filter(|n| n.0 < a || n.0 >= b).copied().collect::<Vec<_>>();
        assert_eq!((e.song().tracks[1].clips.iter().map(|c| (c.at, c.end(&e.song().map()))).collect::<Vec<_>>(), out(&list(&e))), (vec![(0, a), (a, b), (b, end)], out(&before)));
        assert_ne!(list(&e), before);
        // 手で直したクリップは残して、ほかの所だけを作り直す
        let mine = e.song().tracks[1].clips[1].clone();
        e.apply(Op::EditNotes { clip: mine.id.clone(), add: vec![Note::new(0, 10, 90, 90)], set: vec![], remove: vec![] }).unwrap();
        assert_eq!((kept(e.song(), &Role::ALL, 0, end), kept(e.song(), &Role::ALL, b, end)), (vec![Role::Bass], vec![]));
        e.apply_all(ops(&e.song().clone(), style("dance").unwrap(), &[Role::Bass], 0, end, 5)).unwrap();
        assert_eq!(e.song().tracks[1].clips.iter().map(|c| (c.at, c.end(&e.song().map()))).collect::<Vec<_>>(), [(0, a), (a, b), (b, end)]);
        assert_eq!((e.song().tracks[1].clips[1].id.clone(), list(&e).iter().filter(|n| n.2 == 90).count()), (mine.id.clone(), 1));
        // 消してから作ると、同じトラックに
        let all: Vec<String> = e.song().tracks[1].clips.iter().map(|c| c.id.clone()).collect();
        e.apply(Op::RemoveClips { ids: all }).unwrap();
        e.apply_all(ops(&e.song().clone(), style("pop").unwrap(), &[Role::Bass], 0, end, 0)).unwrap();
        assert_eq!((e.song().tracks.len(), e.song().tracks[1].clips.len()), (3, 1));
        assert_eq!(parse_chords("C G/B | Am F,G").unwrap().iter().map(|c| (c.0.name(false), c.1)).collect::<Vec<_>>(), [("C".into(), 1.0), ("G/B".into(), 1.0), ("Am".into(), 1.0), ("F".into(), 0.5), ("G".to_string(), 0.5)]);
        assert!(parse_chords("C X").is_err());
    }

    #[test]
    fn chords_can_change_in_the_middle_and_meters_can_differ() {
        let mut s = song();
        // 2 拍ごとのコード
        s.chords = lay_chords(&s, &[(Chord::parse("C").unwrap(), 0.5), (Chord::parse("F").unwrap(), 0.5)], 0, TICKS * 8);
        assert_eq!(s.chords.iter().map(|c| (c.at / TICKS, c.len / TICKS)).collect::<Vec<_>>(), [(0, 2), (2, 2), (4, 2), (6, 2)]);
        let v = play(&s, &s.map(), style("ballad").unwrap(), Role::Bass, 0, TICKS * 4, 0);
        assert!(v.iter().any(|n| n.at == TICKS * 2 && n.key % 12 == 5), "{:?}", v.iter().map(|n| (n.at, n.key)).collect::<Vec<_>>());
        // 3 拍子
        s.sections.clear();
        s.meter = vec![crate::Meter { bar: 0, num: 3, den: 4 }];
        s.chords = lay_chords(&s, &PROGRESSIONS[0].chords(Tonality::default()), 0, TICKS * 12);
        assert_eq!(s.chords.len(), 4);
        for r in Role::ALL {
            let c = clip(&s, style("pop").unwrap(), r, 0, TICKS * 12, 0);
            assert!(!c.as_notes().unwrap().list.is_empty());
        }
    }
}

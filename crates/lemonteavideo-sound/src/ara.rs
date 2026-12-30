//! クリップをまるごと読んで編集するプラグイン（ARA2）に、曲を渡す。文書とのやり取りは `lemonteavideo_plugin::live::ara`。
//!
//! - 渡すのは、ARA2 のプラグインを付けた音声のトラック（`insert_of`）の、そのまま鳴るクリップ（`fits`）。音程・逆再生・1 音ずつの編集・テープの速さのある
//!   クリップは渡せないので、いつもどおりに鳴らす
//! - 素材は、ファイルのサンプリングレートのまま渡す（曲の設定や、書き出すサンプリングレートが変わっても、調べた結果と編集がそのまま使える）
//! - クリップが重なる所は、段（lane）を分ける。段ごとに別の実体が鳴らすので、音量とフェードを、クリップごとに掛けられる

use crate::bank::Bank;
use crate::pcm::Pcm;
use crate::plug;
use lemonteavideo_core::PluginEffect;
use lemonteavideo_plugin::live::ara::{Audio, Clip as Part, Music, Score, Seq, Source, Steps};
use lemonteavideo_song::model::{AudioClip, Fx, Insert, Stretch, Track, TrackKind, ara_source};
use lemonteavideo_song::theory::{Chord, Tonality, pc_name};
use lemonteavideo_song::{Clip, Song, TICKS, Tick, TimeMap};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// トラックに付けた、ARA2 のプラグイン
pub fn insert_of(t: &Track) -> Option<(&Insert, &PluginEffect)> {
    let i = t.channel.inserts.iter().find(|i| i.ara).filter(|_| t.kind == TrackKind::Audio)?;
    if let Fx::Plugin(p) = &i.fx { Some((i, p)) } else { None }
}

/// 曲に ARA2 のプラグインがあるか
pub fn used(song: &Song) -> bool {
    song.tracks.iter().any(|t| insert_of(t).is_some())
}

/// このクリップの音声を、そのままプラグインに渡せるか（`stretches` は、プラグインが長さを変えられるか）
pub fn fits(a: &AudioClip, stretches: bool) -> bool {
    let edited = a.voice.as_ref().is_some_and(|v| v.notes.iter().any(|n| !n.untouched()));
    a.pitch == 0.0 && !a.reverse && !edited && (a.bpm.is_none() && a.speed == 1.0 || stretches && a.stretch != Stretch::Tape)
}

/// 素材の音声
struct Whole {
    pcm: Arc<Pcm>,
    channels: usize,
    stamp: OnceLock<String>,
}

impl Whole {
    fn lost(&self) -> bool {
        matches!(&self.pcm.data, crate::pcm::Data::Far(f) if f.stale())
    }
}

impl Audio for Whole {
    fn read32(&self, ch: usize, at: i64, out: &mut [f32]) -> bool {
        self.pcm.read(ch, at, out);
        !self.lost()
    }

    fn read64(&self, ch: usize, at: i64, out: &mut [f64]) -> bool {
        self.pcm.read(ch, at, out);
        !self.lost()
    }

    fn stamp(&self) -> String {
        self.stamp
            .get_or_init(|| {
                // 内部処理（32-bit float・64-bit float）が違っても同じになるように、32-bit で
                let (n, ch) = (self.pcm.len(), self.channels);
                let mut h = 0xcbf29ce484222325u64 ^ n as u64 ^ (ch as u64) << 56 ^ (self.pcm.rate as u64) << 32;
                let mut buf = vec![0f32; 1 << 16];
                for c in 0..ch {
                    let mut at = 0;
                    while at < n {
                        let k = ((n - at) as usize).min(buf.len());
                        self.pcm.read(c, at, &mut buf[..k]);
                        for v in &buf[..k] {
                            h = (h ^ v.to_bits() as u64).wrapping_mul(0x100000001b3).rotate_left(23);
                        }
                        at += k as i64;
                    }
                }
                format!("{h:016x}")
            })
            .clone()
    }
}

/// 読めた素材を、プラグインに渡す形に
pub(crate) fn source(id: String, name: String, pcm: Arc<Pcm>, channels: usize) -> Source {
    let wide = matches!(pcm.data, crate::pcm::Data::F64(_));
    Source { id, name, rate: pcm.rate as f64, channels, len: pcm.len(), wide, audio: Arc::new(Whole { pcm, channels, stamp: OnceLock::new() }) }
}

/// 主音の番号（C = 0）を、5 度圏の番号（C = 0、G = 1、F = -1）に
fn fifth(pc: u8, flat: bool) -> i32 {
    let k = pc as i32 * 7 % 12;
    if k == 11 || flat && k > 6 { k - 12 } else { k }
}

/// 音の名前（♯・♭ で）
fn note(pc: u8, flat: bool) -> String {
    pc_name(pc, flat).replace('#', "♯").replace('b', "♭")
}

fn key(k: &Tonality) -> (i32, Steps, String) {
    let mut s = [0u8; 12];
    k.scale.steps().iter().for_each(|n| s[*n as usize] = 0xFF);
    let kind = serde_json::to_value(k.scale).ok().and_then(|v| v.as_str().map(|s| s.replace('_', " "))).unwrap_or_default();
    (fifth(k.tonic, k.flats()), s, format!("{} {kind}", note(k.tonic, k.flats())))
}

/// コードの、根音からの半音ごとの役（1・3・5・7・9…）
fn chord(c: &Chord, flat: bool) -> (i32, i32, Steps, String) {
    let n = c.info().notes;
    let mut s = [0u8; 12];
    for x in n {
        let role = match *x {
            0 => 1,
            2 => 2,
            3 | 4 => 3,
            5 => 4,
            6..=8 => 5,
            // 減七の和音の 7 番目の音
            9 if n.contains(&6) && !n.contains(&7) => 7,
            9 => 6,
            10 | 11 => 7,
            12..=15 => 9,
            16..=18 => 11,
            _ => 13,
        };
        let at = &mut s[(*x % 12) as usize];
        if *at == 0 {
            *at = role;
        }
    }
    let name = format!("{}{}{}", note(c.root, flat), c.info().id.replace('#', "♯").replace('b', "♭"), c.bass.map_or(String::new(), |b| format!("/{}", note(b, flat))));
    (fifth(c.root, flat), fifth(c.low(), flat), s, name)
}

/// テンポ・拍子・調・コード
pub fn music(song: &Song, map: &TimeMap) -> Music {
    let q = |t: Tick| t as f64 / TICKS as f64;
    let mut ticks: Vec<Tick> = vec![0];
    for (i, t) in song.tempo.iter().enumerate() {
        ticks.push(t.at.max(0));
        // だんだん変わる所は、細かい折れ線で
        if let (true, Some(n)) = (t.ramp, song.tempo.get(i + 1)) {
            let (a, b) = (t.at.max(0), n.at.max(0));
            let step = (TICKS / 4).max((b - a) / 2000);
            ticks.extend((1..).map(|k| a + k * step).take_while(|x| *x < b));
        }
    }
    ticks.sort_unstable();
    ticks.dedup();
    // 最後のテンポが分かるように、その先にもう 1 つ
    ticks.push(ticks.last().copied().unwrap_or(0) + TICKS * 4);
    let mut bars: Vec<(i32, i32, f64)> = song.meter.iter().map(|m| (m.num as i32, m.den as i32, q(map.bar_start(m.bar as i64)))).collect();
    if bars.first().is_none_or(|b| b.2 > 0.0) {
        bars.insert(0, (4, 4, 0.0));
    }
    let flat = |t: Tick| song.key_at(t).flats();
    let mut chords: Vec<(i32, i32, Steps, String, f64)> = Vec::new();
    let mut end = 0;
    for c in &song.chords {
        // コードのない所
        if c.at > end {
            chords.push((0, 0, [0; 12], String::new(), q(end)));
        }
        let (r, b, s, n) = chord(&c.chord, flat(c.at));
        chords.push((r, b, s, n, q(c.at)));
        end = c.at + c.len;
    }
    if !chords.is_empty() {
        chords.push((0, 0, [0; 12], String::new(), q(end)));
    }
    let keys = song.keys.iter().map(|k| { let (r, s, n) = key(&k.key); (r, s, n, q(k.at)) }).collect();
    Music { tempo: ticks.iter().map(|t| (map.secs(*t as f64), q(*t))).collect(), bars, keys, chords, tuning: song.settings.tuning as f32 }
}

fn color(s: &str) -> [f32; 3] {
    let v = s.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0x6f9fd8);
    [16, 8, 0].map(|k| (v >> k & 255) as f32 / 255.0)
}

/// クリップの、鳴る範囲（サンプル）
pub(crate) fn range(c: &Clip, map: &TimeMap, rate: f64) -> (i64, i64) {
    let at = |t: Tick| (map.secs(t as f64) * rate).round() as i64;
    (at(c.at), at(c.end(map)))
}

/// 曲を、プラグインの種類ごとに渡す形にする。素材がまだ読めていないクリップは入らない（頼んでおくので、読めたらもう一度呼ぶ）
pub fn scores(song: &Song, bank: &Bank, stretches: &dyn Fn(&str) -> bool) -> HashMap<String, Score> {
    let mut out: HashMap<String, Score> = HashMap::new();
    if !used(song) {
        return out;
    }
    let map = song.map();
    let rate = bank.rate() as f64;
    let music = Arc::new(music(song, &map));
    for (n, t) in song.tracks.iter().enumerate() {
        let Some((i, p)) = insert_of(t) else { continue };
        let s = out.entry(p.id.clone()).or_insert_with(|| Score { name: song.name.clone(), music: music.clone(), data: song.ara.clone(), ..Default::default() });
        let me = plug::key(&t.id, Some(i.id));
        s.seqs.push(Seq { key: me.clone(), name: t.name.clone(), order: n as i32, color: color(&t.color) });
        let ok = stretches(&p.id);
        // 段ごとの、前のクリップの終わり
        let mut ends: Vec<i64> = Vec::new();
        for c in &t.clips {
            let Some(a) = c.as_audio().filter(|a| fits(a, ok)) else { continue };
            let Some(m) = song.media(&a.media) else { continue };
            let Some(x) = bank.whole_source(m, a.stream) else { continue };
            if !s.sources.iter().any(|y| y.id == x.id) {
                s.sources.push(x.clone());
            }
            let (from, to) = range(c, &map, rate);
            let lane = (!c.mute).then(|| {
                let k = ends.iter().position(|e| *e <= from).unwrap_or(ends.len());
                if k == ends.len() { ends.push(to) } else { ends[k] = to }
                k as u32
            });
            let (at, len) = (from as f64 / rate, (to - from) as f64 / rate);
            // 位置は、エンジンと同じ丸め方で（分けたクリップのつなぎ目で、1 サンプルずれないように）
            let head = (a.from * rate - map.secs(c.at as f64) * rate + from as f64).round() / rate;
            let same = a.bpm.is_none() && a.speed == 1.0;
            s.clips.push(Part {
                id: c.id.clone(),
                track: me.clone(),
                source: ara_source(&a.media, a.stream),
                lane,
                name: if c.name.is_empty() { x.name.clone() } else { c.name.clone() },
                color: color(if c.color.is_empty() { &t.color } else { &c.color }),
                from: if same { head } else { a.from },
                secs: if same { len } else { a.secs },
                at,
                len,
                follow: a.bpm.is_some(),
                edit: a.ara.clone().filter(|e| e.source == ara_source(&a.media, a.stream)),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lemonteavideo_song::model::ChordAt;
    use lemonteavideo_song::{Meter, Scale, Tempo};

    #[test]
    fn songs_are_told_in_the_words_of_plugins() {
        let mut s = Song::default();
        s.tempo = vec![Tempo { at: 0, bpm: 120.0, ramp: false }, Tempo { at: TICKS * 4, bpm: 60.0, ramp: true }, Tempo { at: TICKS * 5, bpm: 120.0, ramp: false }];
        s.meter = vec![Meter { bar: 0, num: 4, den: 4 }, Meter { bar: 1, num: 6, den: 8 }];
        s.keys[0].key = Tonality::new(2, Scale::Minor);
        let at = |at: i64, len: i64, c: &str| ChordAt { at: at * TICKS, len: len * TICKS, chord: Chord::parse(c).unwrap() };
        s.chords = vec![at(1, 1, "Dm7"), at(2, 2, "BbM7/D"), at(6, 1, "F#dim7")];
        let m = music(&s, &s.map());
        assert_eq!((m.tempo[0], m.tempo[1]), ((0.0, 0.0), (2.0, 4.0)));
        // だんだん変わる 1 拍は 4 つに分け、最後の先に 1 つ
        assert_eq!(m.tempo.len(), 2 + 3 + 1 + 1);
        let (a, b) = (m.tempo[5], m.tempo[6]);
        assert!(a.1 == 5.0 && ((b.1 - a.1) / (b.0 - a.0) * 60.0 - 120.0).abs() < 1e-9 && m.tempo.is_sorted_by(|a, b| a.0 < b.0));
        assert_eq!(m.bars, [(4, 4, 0.0), (6, 8, 4.0)]);
        assert_eq!((m.keys[0].0, m.keys[0].2.as_str(), m.keys[0].1.iter().filter(|x| **x > 0).count()), (2, "D minor", 7));
        let c: Vec<(i32, i32, &str, f64)> = m.chords.iter().map(|c| (c.0, c.1, c.3.as_str(), c.4)).collect();
        assert_eq!(c, [(0, 0, "", 0.0), (2, 2, "Dm7", 1.0), (-2, 2, "B♭M7/D", 2.0), (0, 0, "", 4.0), (6, 6, "G♭dim7", 6.0), (0, 0, "", 7.0)]);
        assert_eq!((m.chords[1].2, m.chords[4].2), ([1, 0, 0, 3, 0, 0, 0, 5, 0, 0, 7, 0], [1, 0, 0, 3, 0, 0, 5, 0, 0, 7, 0, 0]));
        assert_eq!([0u8, 7, 5, 10, 1].map(|p| (fifth(p, false), fifth(p, true))), [(0, 0), (1, 1), (-1, -1), (10, -2), (7, -5)]);
    }
}

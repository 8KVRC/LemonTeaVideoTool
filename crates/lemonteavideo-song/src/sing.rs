//! 音単位の編集の、まとめて直す部品: 音程をそろえる・分ける・つなぐ・ハモリを作る。画面と AI が同じものを使う。

use crate::model::{AudioClip, Clip, Note, Song, Voice, VoiceNote};
use crate::edit::ClipChange;
use crate::harmony::Tone;
use crate::theory::Tonality;
use crate::{TICKS, TimeMap};
use serde::{Deserialize, Serialize};

impl AudioClip {
    /// 素材の秒 → 曲の拍（クリップの頭は `at`）
    pub fn tick_of(&self, at: i64, map: &TimeMap, secs: f64) -> f64 {
        let s = if self.reverse { self.from + self.secs - secs } else { secs - self.from };
        match self.bpm {
            Some(b) => at as f64 + s * b / 60.0 * TICKS as f64,
            None => map.tick(map.secs(at as f64) + s / self.speed.max(1e-3)),
        }
    }

    /// 曲の拍 → 素材の秒
    pub fn secs_of(&self, at: i64, map: &TimeMap, tick: f64) -> f64 {
        let s = match self.bpm {
            Some(b) => (tick - at as f64) / TICKS as f64 * 60.0 / b,
            None => (map.secs(tick) - map.secs(at as f64)) * self.speed.max(1e-3),
        };
        if self.reverse { self.from + self.secs - s } else { self.from + s }
    }
}

/// 何に合わせるか
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tune {
    /// いちばん近い半音
    #[default]
    Semitone,
    /// 調の音
    Scale,
    /// 前後の流れ・調・コードから推定した、本来歌おうとした音（自信のない音は、動かし方を弱める）
    Melody,
}

impl VoiceNote {
    /// 鳴らす始まり（素材の秒）
    pub fn start(&self) -> f64 {
        self.from + self.shift
    }

    /// 鳴らす終わり
    pub fn end(&self) -> f64 {
        self.start() + (self.to - self.from) * self.scale
    }

    /// 変えた値を、全部もとに戻す
    pub fn reset(&mut self) {
        *self = VoiceNote { id: self.id, from: self.from, to: self.to, found: self.found, pitch: self.found, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false };
    }

    /// 合わせる先の高さ。クリップ全体の高さ `lift`（半音）を足したあとで合わせる
    pub fn target(&self, to: Tune, key: Tonality, lift: f64) -> f64 {
        let p = self.pitch + lift;
        let near = p.round().clamp(0.0, 127.0);
        let t = match to {
            Tune::Semitone => near,
            Tune::Scale | Tune::Melody if key.has(near as u8) => near,
            // 調にない音は、上下で近い方の、調の音へ
            Tune::Scale | Tune::Melody => (0..=127u8).filter(|k| key.has(*k)).map(|k| k as f64).min_by(|a, b| (a - p).abs().total_cmp(&(b - p).abs())).unwrap_or(near),
        };
        t - lift
    }
}

/// 上から順の、ハモリの作り方
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// 1 オクターブ上
    OctaveUp,
    /// 上の 5 度
    FifthUp,
    /// 上の 3 度
    ThirdUp,
    /// 下の 3 度
    ThirdDown,
    /// 下の 4 度
    FourthDown,
    /// 下の 6 度（3 度上の 1 オクターブ下）
    SixthDown,
    /// 1 オクターブ下
    OctaveDown,
}

impl Part {
    pub const ALL: [Part; 7] = [Part::OctaveUp, Part::FifthUp, Part::ThirdUp, Part::ThirdDown, Part::FourthDown, Part::SixthDown, Part::OctaveDown];

    pub fn label(self) -> &'static str {
        match self {
            Part::OctaveUp => tr!("1 オクターブ上"),
            Part::FifthUp => tr!("上の 5 度"),
            Part::ThirdUp => tr!("上の 3 度"),
            Part::ThirdDown => tr!("下の 3 度"),
            Part::FourthDown => tr!("下の 4 度"),
            Part::SixthDown => tr!("下の 6 度"),
            Part::OctaveDown => tr!("1 オクターブ下"),
        }
    }

    /// 音階の段の数
    pub(crate) fn steps(self) -> i32 {
        match self {
            Part::OctaveUp => 7,
            Part::FifthUp => 4,
            Part::ThirdUp => 2,
            Part::ThirdDown => -2,
            Part::FourthDown => -3,
            Part::SixthDown => -5,
            Part::OctaveDown => -7,
        }
    }
}

impl Voice {
    /// `[a, b)`（素材の秒）に掛かる音だけにする
    pub fn within(mut self, a: f64, b: f64) -> Voice {
        self.notes.retain(|n| n.to > a + 1e-6 && n.from < b - 1e-6);
        self
    }

    /// 調べ直した音のうち、まだない所のものを足す（変えた音は、そのまま残す）
    pub fn merge(&mut self, fresh: Vec<VoiceNote>) {
        let old = self.notes.clone();
        let next = old.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let new = fresh.into_iter().filter(|f| old.iter().all(|n| n.to <= f.from + 0.02 || n.from >= f.to - 0.02));
        self.notes.extend(new.enumerate().map(|(i, n)| VoiceNote { id: next + i as u32, ..n }));
        self.notes.sort_by(|a, b| a.from.total_cmp(&b.from));
    }

    /// 音 `id` を、素材の秒 `at` で 2 つに分ける。`found` は、前と後ろの、調べ直した高さ
    pub fn split(&mut self, id: u32, at: f64, found: Option<(f64, f64)>) -> Option<u32> {
        let i = self.notes.iter().position(|n| n.id == id && n.from + 0.03 < at && at < n.to - 0.03)?;
        let next = self.notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let n = self.notes[i].clone();
        let (f, g) = found.unwrap_or((n.found, n.found));
        let mut b = VoiceNote { id: next, from: at, shift: n.shift + (at - n.from) * (n.scale - 1.0), ..n.clone() };
        let a = &mut self.notes[i];
        a.to = at;
        (a.pitch, a.found) = (n.pitch - n.found + f, f);
        (b.pitch, b.found) = (n.pitch - n.found + g, g);
        self.notes.insert(i + 1, b);
        Some(next)
    }

    /// 並んだ音を 1 つにつなぐ（高さは、長さで重みを付けた平均）
    pub fn join(&mut self, ids: &[u32]) -> Option<u32> {
        let v: Vec<usize> = (0..self.notes.len()).filter(|i| ids.contains(&self.notes[*i].id)).collect();
        let (a, b) = (*v.first()?, *v.last()?);
        if a == b {
            return None;
        }
        let part = &self.notes[a..=b];
        let sum: f64 = part.iter().map(|n| n.to - n.from).sum();
        let mean = |f: &dyn Fn(&VoiceNote) -> f64| part.iter().map(|n| f(n) * (n.to - n.from)).sum::<f64>() / sum.max(1e-9);
        let (found, pitch) = (mean(&|n| n.found), mean(&|n| n.pitch));
        let (first, last) = (part[0].clone(), &part[part.len() - 1]);
        let scale = (last.end() - first.start()) / (last.to - first.from).max(1e-9);
        let one = VoiceNote { to: last.to, found, pitch, scale: if (scale - 1.0).abs() < 1e-9 { 1.0 } else { scale }, ..first };
        self.notes.splice(a..=b, [one.clone()]);
        Some(one.id)
    }
}

/// 音程をまとめてそろえたときの、(音の番号, 新しい高さ)。`pick` が選んだ音だけ。`strength` は 0〜1
pub fn tuned(song: &Song, clip: &Clip, voice: &Voice, pick: &dyn Fn(u32) -> bool, to: Tune, strength: f64) -> Vec<(u32, f64)> {
    let Some(a) = clip.as_audio() else { return vec![] };
    let map = song.map();
    let aims = if to == Tune::Melody { crate::aim::of_clip(song, clip, voice) } else { vec![] };
    voice
        .notes
        .iter()
        .enumerate()
        .filter(|(_, n)| pick(n.id))
        .map(|(i, n)| {
            let (goal, sure) = match aims.get(i) {
                // 違う音へ引っ張らないように、自信のない音は弱く
                Some(x) => (x.note as f64 - a.pitch, ((x.sure - 0.3) / 0.5).clamp(0.0, 1.0)),
                None => (n.target(to, song.key_at(a.tick_of(clip.at, &map, n.start()).max(0.0) as i64), a.pitch), 1.0),
            };
            (n.id, n.pitch + (goal - n.pitch) * strength * sure)
        })
        .collect()
}

/// 1 音ずつに分けた歌の、曲の中での (始まり, 終わり, 高さ)
pub fn sung(clip: &Clip, map: &TimeMap, voice: &Voice) -> Vec<(i64, i64, f64)> {
    let Some(a) = clip.as_audio() else { return vec![] };
    let (from, to) = (clip.at, clip.end(map));
    let t = |s: f64| (a.tick_of(clip.at, map, s).round() as i64).clamp(from, to);
    voice.notes.iter().filter(|n| !n.mute).map(|n| (t(n.start()), t(n.end()), n.pitch + a.pitch)).filter(|n| n.1 > n.0).collect()
}

/// 歌を、音符のクリップにする（高さは、本来歌おうとした音の推定）
pub fn notes_clip(song: &Song, clip: &Clip, voice: &Voice) -> Option<Clip> {
    let map = song.map();
    let (at, a) = (clip.at, clip.as_audio()?);
    let (from, to) = (at, clip.end(&map));
    let t = |s: f64| (a.tick_of(at, &map, s).round() as i64).clamp(from, to);
    let aims = crate::aim::of_clip(song, clip, voice);
    let v: Vec<Note> = voice.notes.iter().zip(aims).filter(|(n, _)| !n.mute).map(|(n, k)| (t(n.start()), t(n.end()), k.note)).filter(|n| n.1 > n.0).map(|(a, b, k)| Note::new(a - at, b - a, k, 100)).collect();
    (!v.is_empty()).then(|| Clip::notes(at, clip.end(&map) - at, v))
}

/// 伴奏で鳴っている音の聞き方: 曲の秒の範囲 → 12 の音の強さ（ド から。合計 1）
pub type Hear<'a> = &'a dyn Fn(f64, f64) -> Option<[f64; 12]>;

/// 歌の 1 音ずつの、鳴っている間の調・コード・伴奏の音（`voice.notes` と同じ並び。`aims` は、本来の音）
fn tones(song: &Song, clip: &Clip, a: &AudioClip, voice: &Voice, aims: &[crate::aim::Aim], hear: Option<Hear>) -> Vec<Tone> {
    let map = song.map();
    let mut end = f64::MIN;
    voice
        .notes
        .iter()
        .zip(aims)
        .map(|(n, aim)| {
            let (p, q) = (a.tick_of(clip.at, &map, n.start()), a.tick_of(clip.at, &map, n.end()));
            let (p, q) = (p.min(q), p.max(q).max(p.min(q) + 1.0));
            let (s, e) = (map.secs(p), map.secs(q));
            let rest = (s - end).max(0.0);
            end = e;
            let chords = song.chords.iter().filter_map(|c| {
                let w = ((c.at + c.len) as f64).min(q) - (c.at as f64).max(p);
                (w > 0.0).then_some((c.chord, w / (q - p)))
            });
            Tone { note: aim.note, len: e - s, rest, key: song.key_at(((p + q) / 2.0).max(0.0) as i64), chords: chords.collect(), heard: hear.and_then(|h| h(s, e)) }
        })
        .collect()
}

/// 伴奏の音の半音隣にいて、濁って聞こえるかもしれない音の番号
pub fn clashes(song: &Song, clip: &Clip, voice: &Voice, hear: Option<Hear>) -> Vec<u32> {
    let Some(a) = clip.as_audio() else { return vec![] };
    let aims: Vec<crate::aim::Aim> = voice.notes.iter().map(|n| crate::aim::Aim { note: (n.pitch + a.pitch).round().clamp(0.0, 127.0) as u8, sure: 1.0 }).collect();
    let v = tones(song, clip, a, voice, &aims, hear);
    voice.notes.iter().zip(&v).filter(|(n, t)| !n.mute && crate::harmony::harsh(t, t.note as i32) > 0.5).map(|(n, _)| n.id).collect()
}

/// クリップの歌に付ける、ハモリのクリップと、伴奏とぶつかりそうな音の番号（`voice` は、もとの歌の音）。
/// 本来の音から、調とコードに合う幅（3 度など）を決めて、実際に歌っている高さに足す。歌が少し揺れていても、2 つの声が濁らない
pub fn harmony_clip(song: &Song, clip: &Clip, voice: &Voice, part: Part, hear: Option<Hear>) -> Option<(Clip, Vec<u32>)> {
    let a = clip.as_audio()?;
    let mut v = voice.clone();
    let aims = crate::aim::of_clip(song, clip, voice);
    let line = crate::harmony::line(&tones(song, clip, a, voice, &aims, hear), part);
    for (i, n) in v.notes.iter_mut().enumerate() {
        // 同じ声を重ねたように聞こえないよう、高さと始まりを、ほんの少しだけずらす
        let wobble = [0.03, -0.05, 0.06, -0.02, 0.0, -0.06, 0.04][i % 7];
        n.pitch += line[i].note as f64 - aims[i].note as f64 + wobble;
        n.shift += [0.008, -0.004, 0.012, 0.002, -0.007][i % 5];
    }
    let doubt = v.notes.iter().zip(&line).filter(|(_, p)| p.harsh > 0.5).map(|(n, _)| n.id).collect();
    let mut c = clip.clone();
    c.id = String::new();
    if let crate::model::Body::Audio(x) = &mut c.body {
        x.voice = Some(std::sync::Arc::new(v));
    }
    Some((c, doubt))
}

/// 音声のクリップを、時刻で `secs` だけ動かす変え方。曲の頭より前に出る分は、素材の頭を切る
pub fn moved(map: &TimeMap, clip: &Clip, secs: f64) -> Option<ClipChange> {
    let a = clip.as_audio()?;
    let t = map.secs(clip.at as f64) + secs;
    let long = map.secs(clip.end(map) as f64) - map.secs(clip.at as f64);
    // 鳴らす 1 秒が、素材の何秒か
    let cut = (-t).max(0.0) * a.secs / long.max(1e-9);
    if cut >= a.secs {
        return None;
    }
    let from = if a.reverse { a.from } else { a.from + cut };
    Some(ClipChange { id: clip.id.clone(), at: Some(map.tick(t.max(0.0)).round() as i64), from: Some(from), secs: Some(a.secs - cut), ..Default::default() })
}

/// 1 音ずつに分けた歌のクリップから、`from`〜`to` の音だけを取り出す（端の音は、真ん中が範囲に入っていれば、全部入れる）
pub fn part_of(clip: &Clip, map: &TimeMap, from: i64, to: i64) -> Option<Clip> {
    let a = clip.as_audio()?;
    let v = a.voice.as_ref()?;
    let tick = |s: f64| a.tick_of(clip.at, map, s);
    let (mut p, mut q) = (f64::MAX, f64::MIN);
    // 前の音の終わりと、次の音の始まり（そこへは掛からないように）
    let (mut before, mut after) = (clip.at as f64, clip.end(map) as f64);
    for n in &v.notes {
        let (x, y) = (tick(n.start()), tick(n.end()));
        let (x, y, mid) = (x.min(y), x.max(y), (x + y) / 2.0);
        if mid < from as f64 {
            before = before.max(y);
        } else if mid >= to as f64 {
            after = after.min(x);
        } else {
            (p, q) = (p.min(x), q.max(y));
        }
    }
    if q <= p {
        return None;
    }
    // 出だしの息と子音、終わりの余韻も少し
    let near = |t: f64, s: f64| map.tick(map.secs(t) + s);
    let (p, q) = (near(p, -0.12).max(before.min(p)).round() as i64, near(q, 0.1).min(after.max(q)).round() as i64);
    let (s, e) = (a.secs_of(clip.at, map, p as f64), a.secs_of(clip.at, map, q as f64));
    let (s, e) = (s.min(e), s.max(e));
    let mut c = clip.clone();
    c.id = String::new();
    c.at = p;
    if let crate::model::Body::Audio(x) = &mut c.body {
        (x.from, x.secs, x.fade_in, x.fade_out) = (s, e - s, 0.03, 0.05);
        x.voice = Some(std::sync::Arc::new(v.as_ref().clone().within(s, e)));
    }
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theory::Scale;

    fn note(id: u32, from: f64, to: f64, pitch: f64) -> VoiceNote {
        VoiceNote { id, from, to, found: pitch, pitch, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false }
    }

    #[test]
    fn harmony_avoids_the_sounds_of_the_backing() {
        let mut a = AudioClip::new("m1", 0.0, 10.0);
        a.voice = Some(std::sync::Arc::new(Voice { notes: vec![note(1, 0.0, 0.9, 64.1), note(2, 1.0, 1.9, 70.0), note(3, 1.9, 2.0, 71.0)], ..Default::default() }));
        let c = Clip::audio(0, a);
        let v = c.as_audio().unwrap().voice.clone().unwrap();
        let s = Song { keys: vec![crate::model::KeyAt { at: 0, key: Tonality::new(3, Scale::Major) }], ..Default::default() };
        // 伴奏は、ラ♭・ド・ミ♭: シ♭の 3 度上のレは、ミ♭の半音隣なので使わない
        let mut h = [0.0; 12];
        (h[8], h[0], h[3]) = (0.4, 0.3, 0.3);
        let hear = |_: f64, _: f64| Some(h);
        let (k, doubt) = harmony_clip(&s, &c, &v, Part::ThirdUp, Some(&hear)).unwrap();
        let n = &k.as_audio().unwrap().voice.as_ref().unwrap().notes;
        assert_eq!((n[1].pitch.round(), doubt.contains(&2)), (75.0, false));
        assert_eq!(harmony_clip(&s, &c, &v, Part::ThirdUp, None).unwrap().0.as_audio().unwrap().voice.as_ref().unwrap().notes[1].pitch.round(), 74.0);
        // もとの歌のミは、ミ♭の半音隣
        assert_eq!(clashes(&s, &c, &v, Some(&hear)), [1]);
    }

    #[test]
    fn a_part_of_the_singing_can_be_taken() {
        let mut a = AudioClip::new("m1", 0.0, 10.0);
        a.voice = Some(std::sync::Arc::new(Voice { notes: vec![note(1, 1.0, 1.8, 60.0), note(2, 1.9, 2.6, 62.0), note(3, 4.0, 5.0, 64.0)], ..Default::default() }));
        let c = Clip::audio(0, a);
        let map = TimeMap::new(&[], &[]);
        // 120 bpm: 1 小節 = 2 秒。2 小節目 (2〜4 秒) には、1.9 秒から始まる音も入る
        let p = part_of(&c, &map, TICKS * 4, TICKS * 8).unwrap();
        let x = p.as_audio().unwrap();
        assert_eq!(x.voice.as_ref().unwrap().notes.iter().map(|n| n.id).collect::<Vec<_>>(), [2]);
        // 前の音 (1.8 秒まで) には掛からない
        assert!((x.from - 1.8).abs() < 1e-3 && (x.secs - 0.9).abs() < 1e-3, "{} {}", x.from, x.secs);
        // 鳴る時刻は、もとのまま
        assert!((map.secs(p.at as f64) - x.from).abs() < 1e-3);
        assert!(part_of(&c, &map, TICKS * 100, TICKS * 104).is_none());
    }

    #[test]
    fn a_clip_can_be_moved_in_seconds() {
        let map = TimeMap::new(&[], &[]);
        let c = Clip::audio(TICKS * 2, AudioClip { speed: 2.0, ..AudioClip::new("m1", 3.0, 8.0) });
        // 120 bpm: 2 拍 = 1 秒
        let m = moved(&map, &c, 0.5).unwrap();
        assert_eq!((m.at, m.from, m.secs), (Some(TICKS * 3), Some(3.0), Some(8.0)));
        // 曲の頭より 0.5 秒前に出る: 2 倍の速さなので、素材の 1 秒を切る
        let m = moved(&map, &c, -1.5).unwrap();
        assert_eq!((m.at, m.from, m.secs), (Some(0), Some(4.0), Some(7.0)));
        assert!(moved(&map, &c, -10.0).is_none());
    }

    #[test]
    fn notes_are_tuned_split_and_joined() {
        let g = Tonality::new(7, Scale::Major);
        // ト長調にファはない: ファの少し上は、ファ#
        assert_eq!((note(1, 0.0, 1.0, 65.3).target(Tune::Semitone, g, 0.0), note(1, 0.0, 1.0, 65.3).target(Tune::Scale, g, 0.0)), (65.0, 66.0));
        // クリップ全体を半音の半分上げてあれば、鳴る高さで合わせる
        assert_eq!(note(1, 0.0, 1.0, 64.0).target(Tune::Semitone, g, 0.3), 63.7);
        let mut v = Voice { notes: vec![note(1, 0.0, 1.0, 60.0), note(2, 1.0, 2.0, 62.0)], ..Default::default() };
        v.notes[0].pitch = 61.0;
        assert_eq!(v.split(1, 0.4, Some((59.5, 60.5))), Some(3));
        assert_eq!(v.notes.iter().map(|n| (n.id, n.from, n.to, n.pitch)).collect::<Vec<_>>(), [(1, 0.0, 0.4, 60.5), (3, 0.4, 1.0, 61.5), (2, 1.0, 2.0, 62.0)]);
        assert_eq!(v.split(1, 0.39, None), None);
        assert_eq!(v.join(&[1, 3]), Some(1));
        assert!((v.notes[0].pitch - 61.1).abs() < 1e-9 && v.notes[0].to == 1.0 && v.notes.len() == 2);
        v.merge(vec![note(1, 0.5, 1.2, 50.0), note(2, 2.1, 2.5, 55.0)]);
        assert_eq!(v.notes.iter().map(|n| n.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(v.within(1.5, 2.2).notes.len(), 2);
    }

    #[test]
    fn media_time_and_song_time_agree() {
        let map = Song::default().map();
        for a in [AudioClip { speed: 2.0, ..AudioClip::new("m", 1.0, 4.0) }, AudioClip { bpm: Some(90.0), ..AudioClip::new("m", 1.0, 4.0) }, AudioClip { reverse: true, ..AudioClip::new("m", 1.0, 4.0) }] {
            for s in [1.0, 2.5, 5.0] {
                assert!((a.secs_of(TICKS, &map, a.tick_of(TICKS, &map, s)) - s).abs() < 1e-6);
            }
        }
        let a = AudioClip { speed: 2.0, ..AudioClip::new("m", 1.0, 4.0) };
        // 120 拍の曲で、素材の 2 秒 = 出力の 0.5 秒後 = 1 拍後
        assert!((a.tick_of(TICKS, &map, 2.0) - 2.0 * TICKS as f64).abs() < 1.0);
    }
}

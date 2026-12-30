//! テイク（重ね録り）: 同じ所を何度も録ったものを、1 つのクリップに重ねて持ち、鳴らすものを選ぶ。
//!
//! 鳴らしているテイクの中身は、`AudioClip` の `media`・`from`・`speed`・`voice` などに出してあるので、鳴らす側はテイクを知らなくてよい。
//! テイクどうしは「基準の時刻が、素材の何秒目か」（`Take::base`）でそろえてあり、クリップを動かしても、分けても、端を縮めても、切り替えた先は同じ所を鳴らす。

use crate::edit::ClipChange;
use crate::model::{AudioClip, Clip, Song, Stretch, Take, TrackKind};
use crate::time::{Tick, TimeMap};
use crate::{Op, Result};
use std::sync::Arc;

/// 前の歌と、新しく録ったものの境目を重ねる長さ（秒。鳴らすときに、互いにフェードする）
const SEAM: f64 = 0.01;
/// これより短い重なりは、重なっていないとみなす（秒）
const TOUCH: f64 = 0.05;
/// くり返しながら録ったときの、最後の途中までの分を残す、いちばん短い長さ（秒）
const SHORT: f64 = 1.0;
/// これより小さい時刻の違いは、同じとみなす（秒）
const SAME: f64 = 0.0005;
/// 録音の機器の時計のずれを直しただけとみなす、速さの違い（高さの違いは 3.5 セントまでで、聞こえない）
pub const DRIFT: f64 = 0.002;

impl AudioClip {
    /// この素材を使っているか（鳴らしていないテイクも）
    pub fn uses(&self, media: &str) -> bool {
        self.media == media || self.takes.iter().any(|t| t.media == media)
    }

    /// 今鳴らしているものを、テイクにしたもの
    fn as_take(&self, base: f64) -> Take {
        Take { media: self.media.clone(), stream: self.stream, base, speed: self.speed, gain_db: self.gain_db, pitch: self.pitch, voice: self.voice.clone(), ara: self.ara.clone(), extra: Default::default() }
    }

    /// テイクを切り替える（なければ false）。音量・高さ・音単位の編集は、テイクごと
    pub fn switch(&mut self, to: usize) -> bool {
        let (Some(new), Some(old)) = (self.takes.get(to).cloned(), self.takes.get(self.take).cloned()) else { return false };
        if to == self.take {
            return true;
        }
        // 基準からの位置と長さ（曲の時間で。`speed` のうち、録音のずれを直す分だけを外す）
        let (at, long) = ((self.from - old.base) / old.speed, self.secs / old.speed);
        let now = &mut self.takes[self.take];
        (now.gain_db, now.pitch, now.voice, now.ara) = (self.gain_db, self.pitch, self.voice.take(), self.ara.take());
        (self.media, self.stream) = (new.media, new.stream);
        (self.from, self.secs) = (new.base + at * new.speed, long * new.speed);
        self.speed *= new.speed / old.speed;
        (self.gain_db, self.pitch, self.voice, self.ara) = (new.gain_db, new.pitch, new.voice, new.ara);
        self.take = to;
        // 使っている間の値は、クリップの方にある
        (self.takes[to].voice, self.takes[to].ara) = (None, None);
        true
    }

    /// テイクを消す。鳴らしているものを消したら、隣のものを鳴らす
    pub fn drop_takes(&mut self, list: &[usize]) {
        let keep: Vec<usize> = (0..self.takes.len()).filter(|i| !list.contains(i)).collect();
        let Some(next) = keep.iter().copied().min_by_key(|i| (i.abs_diff(self.take), std::cmp::Reverse(*i))) else { return };
        self.switch(next);
        self.take = keep.iter().position(|i| *i == next).unwrap_or(0);
        let mut i = 0;
        self.takes.retain(|_| {
            i += 1;
            keep.contains(&(i - 1))
        });
        // 1 つだけになったら、普通のクリップ
        if self.takes.len() < 2 {
            (self.takes, self.take) = (Vec::new(), 0);
        }
    }

    /// 曲の `at` 秒の所を基準にした、テイクの一覧（このクリップが `start` 秒から鳴るとき）
    fn takes_at(&self, start: f64, at: f64) -> Vec<Take> {
        if self.takes.is_empty() {
            return vec![self.as_take(self.from + (at - start) * self.speed)];
        }
        (0..self.takes.len())
            .filter_map(|i| {
                let mut x = self.clone();
                x.switch(i).then(|| x.as_take(x.from + (at - start) * x.speed))
            })
            .collect()
    }

    /// 録ったままの向きと速さで鳴るもの（テイクにまとめられる）
    fn plain(&self) -> bool {
        self.bpm.is_none() && !self.reverse
    }
}

/// 録り終えた音声
#[derive(Clone, Debug, PartialEq)]
pub struct Recorded {
    /// 曲に足した素材の ID
    pub media: String,
    pub track: String,
    /// 録り始めた所
    pub at: Tick,
    /// ファイルの中の、録り始めた所と長さ（秒）
    pub from: f64,
    pub secs: f64,
    /// くり返しながら録ったときの、1 回分の長さ（秒）
    pub cycle: Option<f64>,
    /// 曲とそろえるための速さ（機器の時計のずれがなければ 1）
    pub speed: f64,
}

/// トラックの、`at` 秒から `long` 秒と重なるクリップ
fn under(song: &Song, map: &TimeMap, track: &str, at: f64, long: f64) -> Vec<Arc<Clip>> {
    let mut v: Vec<Arc<Clip>> = song.track(track).into_iter().flat_map(|t| &t.clips).filter(|c| map.secs(c.end(map) as f64).min(at + long) - map.secs(c.at as f64).max(at) > TOUCH).cloned().collect();
    v.sort_by_key(|c| c.at);
    v
}

/// その範囲に録れるか（音程や向きを変えたクリップなど、テイクにまとめられないものと重なるなら false。別のトラックに録る）
pub fn free(song: &Song, track: &str, at: Tick, secs: f64) -> bool {
    let map = song.map();
    song.track(track).is_some_and(|t| t.kind == TrackKind::Audio) && under(song, &map, track, map.secs(at as f64), secs).iter().all(|c| c.as_audio().is_some_and(AudioClip::plain))
}

/// くり返しながら録った長さ `secs` を、1 回ずつに分ける（始まりの秒）と、クリップの長さ
fn passes(secs: f64, cycle: Option<f64>) -> (Vec<f64>, f64) {
    let Some(c) = cycle.filter(|c| *c > 0.0 && secs > *c + SHORT.min(c * 0.5)) else { return (vec![0.0], cycle.map_or(secs, |c| secs.min(c))) };
    let n = (secs / c + 1e-6).floor() as usize;
    let rest = secs - n as f64 * c;
    ((0..n + (rest >= SHORT.min(c * 0.5)) as usize).map(|i| i as f64 * c).collect(), c)
}

/// 録ったものを置くコマンド。前から同じ所にあった歌は、テイクとして重ねて残す（鳴らすのは新しいもの）
pub fn put(song: &Song, r: &Recorded) -> Result<Vec<Op>> {
    let map = song.map();
    let (starts, long) = passes(r.secs, r.cycle);
    let a = map.secs(r.at as f64);
    let b = a + long;
    let old = under(song, &map, &r.track, a, long);
    let mut ops = Vec::new();
    let mut takes: Vec<Take> = Vec::new();
    let mut gone = Vec::new();
    for c in &old {
        let x = c.as_audio().filter(|x| x.plain()).ok_or_else(|| tr!("テイクにまとめられないクリップがあります").to_string())?;
        let start = map.secs(c.at as f64);
        let end = start + x.secs / x.speed;
        for t in x.takes_at(start, a) {
            let same = |u: &Take| (&u.media, u.stream, &u.voice, &u.ara) == (&t.media, t.stream, &t.voice, &t.ara) && (u.base - t.base).abs() < SAME && (u.speed, u.gain_db, u.pitch) == (t.speed, t.gain_db, t.pitch);
            if !takes.iter().any(same) {
                takes.push(t);
            }
        }
        // はみ出す所は、前のまま残す。境目は少し重ねて、なめらかに移す
        let (left, right) = (a - start > TOUCH, end - b > TOUCH);
        if right {
            let skip = b - SEAM - start;
            let mut y = c.as_ref().clone();
            y.at = map.tick(b - SEAM).round() as Tick;
            if let crate::Body::Audio(y) = &mut y.body {
                (y.from, y.secs, y.fade_in, y.pad[0]) = (x.from + skip * x.speed, x.secs - skip * x.speed, 0.0, 0.0);
            }
            ops.push(Op::AddClips { track: r.track.clone(), clips: vec![y] });
        }
        if left {
            ops.push(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), secs: Some((a + SEAM - start) * x.speed), fade_out: Some(0.0), ..Default::default() }] });
        } else {
            gone.push(c.id.clone());
        }
    }
    if !gone.is_empty() {
        ops.push(Op::RemoveClips { ids: gone });
    }
    let new = |s: f64| Take { media: r.media.clone(), stream: None, base: r.from + s * r.speed, speed: r.speed, gain_db: 0.0, pitch: 0.0, voice: None, ara: None, extra: Default::default() };
    takes.extend(starts.iter().map(|s| new(*s)));
    let last = takes.last().cloned().ok_or_else(|| tr!("録音したものがありません").to_string())?;
    let mut clip = AudioClip::new(&r.media, last.base, long * r.speed);
    (clip.speed, clip.stretch) = (r.speed, Stretch::Voice);
    if takes.len() > 1 {
        clip.take = takes.len() - 1;
        clip.takes = takes;
    }
    ops.push(Op::AddClips { track: r.track.clone(), clips: vec![Clip::audio(r.at, clip)] });
    Ok(ops)
}

/// いくつかのクリップ（別々のトラックに並べた、同じ所の歌など）を、いちばん上のトラックの 1 つのクリップに、テイクとしてまとめるコマンド
pub fn gather(song: &Song, ids: &[String]) -> Result<Vec<Op>> {
    let map = song.map();
    let mut list: Vec<(usize, Arc<Clip>)> = song.tracks.iter().enumerate().flat_map(|(i, t)| t.clips.iter().filter(|c| ids.contains(&c.id)).map(move |c| (i, c.clone()))).collect();
    list.sort_by_key(|(t, c)| (*t, c.at));
    let bad = || tr!("テイクにまとめるのは、同じ所に重なっている、音声のクリップ 2 つ以上です").to_string();
    let Some(((_, first), rest)) = list.split_first().filter(|(_, r)| !r.is_empty()) else { return Err(bad()) };
    let x = first.as_audio().filter(|x| x.plain()).ok_or_else(bad)?;
    let a = map.secs(first.at as f64);
    let mut takes = x.takes_at(a, a);
    let now = x.take;
    for (_, c) in rest {
        let y = c.as_audio().filter(|y| y.plain()).ok_or_else(bad)?;
        let (s, e) = (map.secs(c.at as f64), map.secs(c.end(&map) as f64));
        if e.min(map.secs(first.end(&map) as f64)) - s.max(a) <= TOUCH {
            return Err(bad());
        }
        takes.extend(y.takes_at(s, a));
    }
    let mut c = first.as_ref().clone();
    if let crate::Body::Audio(y) = &mut c.body {
        (y.takes, y.take) = (takes, now);
        (y.takes[now].voice, y.takes[now].ara) = (None, None);
    }
    let track = song.tracks[list[0].0].id.clone();
    Ok(vec![Op::RemoveClips { ids: list.iter().map(|(_, c)| c.id.clone()).collect() }, Op::AddClips { track, clips: vec![c] }])
}

/// テイクを、1 つずつ別のトラックに並べるコマンド（聞き比べや、重ねて鳴らすとき。元のクリップはそのまま）。新しいトラックは音を止めておく
pub fn spread(song: &Song, id: &str) -> Result<Vec<Op>> {
    let (t, i) = song.find_clip(id).ok_or_else(|| tf!("クリップ {id} はありません"))?;
    let (track, c) = (&song.tracks[t], &song.tracks[t].clips[i]);
    let a = c.as_audio().filter(|a| a.takes.len() > 1).ok_or_else(|| tr!("このクリップのテイクは 1 つだけです").to_string())?;
    Ok((0..a.takes.len())
        .filter(|i| *i != a.take)
        .enumerate()
        .map(|(n, i)| {
            let mut x = a.clone();
            x.switch(i);
            (x.takes, x.take) = (Vec::new(), 0);
            let mut new = crate::Track { name: tf!("{} (テイク {})", track.name, i + 1), clips: vec![Arc::new(Clip { body: crate::Body::Audio(x), ..c.as_ref().clone() })], lanes: Vec::new(), ..track.as_ref().clone() };
            new.channel.mute = true;
            Op::AddTrack { track: new, index: Some(t + 1 + n) }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Media, Track, Voice, VoiceNote};
    use crate::{Editor, TICKS};

    /// 4/4・120 BPM（1 小節 2 秒）。トラック t1 に、素材 a の 0〜20 秒
    fn song() -> Editor {
        let mut e = Editor::new(Song::default());
        for p in ["a.wav", "b.wav", "c.wav"] {
            e.apply(Op::AddMedia { media: Media { path: p.into(), secs: 30.0, channels: 1, ..Default::default() } }).unwrap();
        }
        let m = e.song().media[0].id.clone();
        e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, name: "歌".into(), clips: vec![Arc::new(Clip::audio(0, AudioClip::new(&m, 0.0, 20.0)))], ..Default::default() }, index: None }).unwrap();
        e
    }

    fn media(e: &Editor, i: usize) -> String {
        e.song().media[i].id.clone()
    }

    fn rec(e: &Editor, i: usize, bar: i64, secs: f64, cycle: Option<f64>) -> Recorded {
        Recorded { media: media(e, i), track: e.song().tracks[0].id.clone(), at: bar * 4 * TICKS, from: 0.0, secs, cycle, speed: 1.0 }
    }

    fn put_in(e: &mut Editor, r: &Recorded) -> Arc<Clip> {
        let ops = put(e.song(), r).unwrap();
        let id = e.apply_all(ops).unwrap().created.pop().unwrap();
        e.song().clip(&id).unwrap().clone()
    }

    /// 曲の `t` 秒で鳴る、素材とその中の秒
    fn heard(e: &Editor, t: f64) -> (String, f64) {
        let map = e.song().map();
        let c = e.song().tracks[0].clips.iter().rfind(|c| map.secs(c.at as f64) <= t && t < map.secs(c.end(&map) as f64)).unwrap();
        let a = c.as_audio().unwrap();
        (a.media.clone(), a.from + (t - map.secs(c.at as f64)) * a.speed)
    }

    #[test]
    fn a_new_take_sits_on_top_of_the_old_one() {
        let mut e = song();
        // 5 小節目 (8 秒) から 6 秒間を録り直す
        let r = rec(&e, 1, 4, 6.0, None);
        assert!(free(e.song(), &r.track, r.at, 6.0));
        let c = put_in(&mut e, &r);
        let a = c.as_audio().unwrap();
        assert_eq!((a.takes.len(), a.take, a.media.clone()), (2, 1, media(&e, 1)));
        assert_eq!(e.song().tracks[0].clips.len(), 3);
        let near = |x: (String, f64), m: String, t: f64| assert!(x.0 == m && (x.1 - t).abs() < 1e-3, "{x:?} {m} {t}");
        near(heard(&e, 5.0), media(&e, 0), 5.0);
        near(heard(&e, 9.0), media(&e, 1), 1.0);
        near(heard(&e, 15.0), media(&e, 0), 15.0);
        // 前のテイクに戻すと、録り直す前と同じ
        e.apply(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), take: Some(0), ..Default::default() }] }).unwrap();
        near(heard(&e, 9.0), media(&e, 0), 9.0);
        // 分けて、後ろだけ新しい方に（いいとこ取り）
        let b = e.apply(Op::SplitClips { ids: vec![c.id.clone()], at: 5 * 4 * TICKS }).unwrap().created[0].clone();
        e.apply(Op::SetClips { clips: vec![ClipChange { id: b, take: Some(1), ..Default::default() }] }).unwrap();
        near(heard(&e, 9.0), media(&e, 0), 9.0);
        near(heard(&e, 11.0), media(&e, 1), 3.0);
        assert!(e.apply(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), take: Some(2), ..Default::default() }] }).is_err());
        // 全体を録り直すと、今までのテイクが全部残る（同じものは 1 つに）
        let r = rec(&e, 2, 0, 20.0, None);
        let all = put_in(&mut e, &r);
        let a = all.as_audio().unwrap();
        assert_eq!((e.song().tracks[0].clips.len(), a.takes.len(), a.take), (1, 3, 2));
        for (i, m) in [(0, 0), (1, 1)] {
            e.apply(Op::SetClips { clips: vec![ClipChange { id: all.id.clone(), take: Some(i), ..Default::default() }] }).unwrap();
            near(heard(&e, 12.0), media(&e, m), if m == 0 { 12.0 } else { 4.0 });
        }
        assert!(e.apply(Op::RemoveMedia { ids: vec![media(&e, 2)] }).is_err());
    }

    #[test]
    fn loops_become_takes() {
        assert_eq!(passes(10.0, None), (vec![0.0], 10.0));
        assert_eq!(passes(3.0, Some(4.0)), (vec![0.0], 3.0));
        assert_eq!(passes(4.3, Some(4.0)), (vec![0.0], 4.0));
        assert_eq!(passes(12.0, Some(4.0)), (vec![0.0, 4.0, 8.0], 4.0));
        assert_eq!(passes(14.0, Some(4.0)), (vec![0.0, 4.0, 8.0, 12.0], 4.0));
        let mut e = song();
        let r = rec(&e, 1, 12, 9.5, Some(4.0));
        let c = put_in(&mut e, &r);
        let a = c.as_audio().unwrap();
        // 24 秒からは空いていたので、テイクは録ったものだけ（最後の 1.5 秒も入る）
        assert_eq!((a.takes.len(), a.take, a.from, a.secs), (3, 2, 8.0, 4.0));
        e.apply(Op::RemoveTakes { clip: c.id.clone(), takes: vec![2] }).unwrap();
        let a = e.song().clip(&c.id).unwrap().as_audio().unwrap().clone();
        assert_eq!((a.takes.len(), a.take, a.from), (2, 1, 4.0));
        e.apply(Op::RemoveTakes { clip: c.id.clone(), takes: vec![1] }).unwrap();
        let a = e.song().clip(&c.id).unwrap().as_audio().unwrap().clone();
        assert_eq!((a.takes.len(), a.take, a.from), (0, 0, 0.0));
        // 素材は残る
        assert_eq!(e.song().media.len(), 3);
    }

    #[test]
    fn each_take_keeps_its_own_edits() {
        let mut e = song();
        let r = rec(&e, 1, 0, 20.0, None);
        let c = put_in(&mut e, &r);
        let set = |e: &mut Editor, s: ClipChange| e.apply(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), ..s }] }).unwrap();
        let get = |e: &Editor| e.song().clip(&c.id).unwrap().as_audio().unwrap().clone();
        let v = Voice { notes: vec![VoiceNote { id: 1, from: 1.0, to: 2.0, found: 60.0, pitch: 61.0, shift: 0.0, scale: 1.0, drift: 1.0, vibrato: 1.0, formant: 0.0, gain_db: 0.0, mute: false }], ..Default::default() };
        e.apply(Op::SetVoice { clip: c.id.clone(), voice: Some(v) }).unwrap();
        let edit = |s: &str| Some(Arc::new(crate::model::AraEdit { archive: s.into(), ..Default::default() }));
        e.apply(Op::SetAra { clips: vec![crate::edit::AraChange { clip: c.id.clone(), edit: edit("新しい方") }], data: vec![] }).unwrap();
        set(&mut e, ClipChange { gain_db: Some(-3.0), ..Default::default() });
        set(&mut e, ClipChange { take: Some(0), ..Default::default() });
        assert_eq!((get(&e).voice.is_none(), get(&e).ara.is_none(), get(&e).gain_db), (true, true, 0.0));
        // キーを変えると、どのテイクも動く
        set(&mut e, ClipChange { pitch: Some(2.0), ..Default::default() });
        set(&mut e, ClipChange { take: Some(1), ..Default::default() });
        let a = get(&e);
        assert_eq!((a.voice.as_ref().map(|v| v.notes[0].pitch), a.gain_db, a.pitch), (Some(61.0), -3.0, 2.0));
        assert_eq!(a.ara, edit("新しい方"));
        // 保存して読んでも同じ
        let s = serde_json::to_string(e.song().as_ref()).unwrap();
        assert_eq!(serde_json::from_str::<Song>(&s).unwrap(), *e.song().as_ref());
    }

    #[test]
    fn drifting_clocks_are_put_right_for_each_take() {
        let mut e = song();
        // 録った方の時計が 0.1% 遅い
        let r = Recorded { speed: 1.001, ..rec(&e, 1, 0, 20.02, None) };
        let c = put_in(&mut e, &r);
        assert!((heard(&e, 10.0).1 - 10.01).abs() < 1e-6);
        let set = |e: &mut Editor, i| e.apply(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), take: Some(i), ..Default::default() }] }).unwrap();
        set(&mut e, 0);
        assert!((heard(&e, 10.0).1 - 10.0).abs() < 1e-6 && e.song().clip(&c.id).unwrap().as_audio().unwrap().speed == 1.0);
        set(&mut e, 1);
        assert!((heard(&e, 10.0).1 - 10.01).abs() < 1e-6);
    }

    #[test]
    fn clips_on_other_tracks_can_be_gathered_and_spread_again() {
        let mut e = song();
        let m = media(&e, 1);
        e.apply(Op::AddTrack { track: Track { kind: TrackKind::Audio, clips: vec![Arc::new(Clip::audio(TICKS * 2, AudioClip::new(&m, 3.0, 12.0)))], ..Default::default() }, index: None }).unwrap();
        let ids: Vec<String> = e.song().tracks.iter().map(|t| t.clips[0].id.clone()).collect();
        let c = e.apply(Op::GatherTakes { ids: ids.clone() }).unwrap().created.pop().unwrap();
        assert!(e.song().tracks[1].clips.is_empty());
        assert_eq!(heard(&e, 5.0).0, media(&e, 0));
        e.apply(Op::SetClips { clips: vec![ClipChange { id: c.clone(), take: Some(1), ..Default::default() }] }).unwrap();
        // 1 秒から鳴っていた 3 秒目が、そのままの所に
        assert!(heard(&e, 5.0).0 == m && (heard(&e, 5.0).1 - 7.0).abs() < 1e-9);
        let ops = spread(e.song(), &c).unwrap();
        e.apply_all(ops).unwrap();
        let t = &e.song().tracks[1];
        assert_eq!((e.song().tracks.len(), t.channel.mute, t.clips[0].as_audio().unwrap().media.clone()), (3, true, media(&e, 0)));
        assert!(gather(e.song(), &ids[..1]).is_err() && spread(e.song(), &e.song().tracks[1].clips[0].id.clone()).is_err());
        // 逆からのクリップとは、まとめない
        e.apply(Op::SetClips { clips: vec![ClipChange { id: c, reverse: Some(true), ..Default::default() }] }).unwrap();
        assert!(!free(e.song(), &e.song().tracks[0].id.clone(), 0, 5.0));
    }
}

//! 値の範囲。壊れたファイルや、おかしな編集で、計算が終わらない・メモリーを使い切る、が起きないように。
//!
//! - 開くとき: 範囲の外の値を、いちばん近い値にする（ほかの所は、そのまま使える）
//! - 編集するとき: 範囲の外になる編集は、断る（`Editor`）

use crate::edit::{MIN_DB, clean_channel, number_voice};
use crate::model::{AudioClip, Body, Channel, Clip, Lane, Point, Song, Source, Track, TrackKind, Voice};
use crate::time::{MAX_BPM, MIN_BPM};
use crate::{TICKS, Tick};
use std::collections::BTreeMap;
use std::sync::Arc;

/// 小節の番号の上限（120 BPM の 4/4 で 55 時間）
pub const LAST_BAR: u32 = 100_000;
/// 置ける、いちばん後ろ
pub const LAST: Tick = TICKS * 4 * LAST_BAR as Tick;
const NEAR: std::ops::RangeInclusive<Tick> = -LAST..=LAST;
/// 音符などの番号の上限。これより大きいものは付け直す（次の番号がなくならないように）
pub(crate) const TOP_ID: u32 = 1 << 30;
/// 1 つのクリップのくり返しを広げたときの、音符と値の点の数の上限
const SPREAD: Tick = 5_000_000;
/// 音符の細かい高さの上限（セント。4 オクターブ）
const CENTS: f32 = 4800.0;

/// 範囲に入れる。直した所があれば true
#[derive(Default)]
struct Fix(bool);

impl Fix {
    fn put<T: PartialEq>(&mut self, v: &mut T, to: T) {
        if *v != to {
            *v = to;
            self.0 = true;
        }
    }

    fn tick(&mut self, v: &mut Tick, lo: Tick) {
        let to = (*v).clamp(lo, LAST);
        self.put(v, to);
    }

    fn num(&mut self, v: &mut f64, lo: f64, hi: f64) {
        let to = if v.is_finite() { v.clamp(lo, hi) } else { 0f64.clamp(lo, hi) };
        // 数でない値は、比べると必ず違う
        self.put(v, to);
    }

    fn points(&mut self, p: &mut [Point]) {
        for p in p {
            self.tick(&mut p.at, -LAST);
        }
    }

    fn lanes(&mut self, l: &mut [Lane]) {
        for l in l {
            self.points(&mut l.points);
        }
    }

    fn channel(&mut self, c: &mut Channel) {
        self.num(&mut c.gain_db, MIN_DB, 48.0);
        self.num(&mut c.pan, -100.0, 100.0);
        self.num(&mut c.width, 0.0, 2.0);
        for s in &mut c.sends {
            self.num(&mut s.gain_db, MIN_DB, 48.0);
        }
        if c.inserts.iter().any(|i| i.id >= TOP_ID) || c.inserts.iter().skip(1).any(|i| i.ara) {
            clean_channel(c);
            self.0 = true;
        }
    }

    fn voice(&mut self, v: &mut Option<Arc<Voice>>) {
        let Some(a) = v else { return };
        let mut x = a.as_ref().clone();
        let mut f = Fix(false);
        for n in &mut x.notes {
            f.num(&mut n.from, -1e6, 1e9);
            let from = n.from;
            f.num(&mut n.to, from, 1e9);
            f.num(&mut n.found, 0.0, 127.0);
            f.num(&mut n.pitch, 0.0, 127.0);
            f.num(&mut n.shift, -60.0, 60.0);
            f.num(&mut n.scale, 0.1, 10.0);
            f.num(&mut n.drift, 0.0, 2.0);
            f.num(&mut n.vibrato, 0.0, 4.0);
            f.num(&mut n.formant, -12.0, 12.0);
            f.num(&mut n.gain_db, -60.0, 24.0);
        }
        if x.notes.iter().any(|n| n.id >= TOP_ID) {
            number_voice(&mut x);
            f.0 = true;
        }
        if f.0 {
            *a = Arc::new(x);
            self.0 = true;
        }
    }

    fn audio(&mut self, a: &mut AudioClip) {
        self.num(&mut a.from, -1e6, 1e9);
        self.num(&mut a.secs, 1e-4, 1e9);
        a.pad.iter_mut().for_each(|p| self.num(p, 0.0, 600.0));
        self.num(&mut a.gain_db, MIN_DB, 48.0);
        self.num(&mut a.fade_in, 0.0, 1e6);
        self.num(&mut a.fade_out, 0.0, 1e6);
        self.num(&mut a.speed, 0.05, 20.0);
        self.num(&mut a.pitch, -48.0, 48.0);
        if let Some(b) = &mut a.bpm {
            self.num(b, 1.0, 10_000.0);
        }
        self.voice(&mut a.voice);
        for t in &mut a.takes {
            self.num(&mut t.base, -1e9, 1e9);
            self.num(&mut t.speed, 0.05, 20.0);
            self.num(&mut t.gain_db, MIN_DB, 48.0);
            self.num(&mut t.pitch, -48.0, 48.0);
            self.voice(&mut t.voice);
        }
        if a.take >= a.takes.len().max(1) {
            self.put(&mut a.take, 0);
        }
    }

    fn clip(&mut self, c: &mut Clip) {
        self.tick(&mut c.at, -LAST);
        match &mut c.body {
            Body::Audio(a) => self.audio(a),
            Body::Notes(n) => {
                self.tick(&mut n.len, 1);
                let count = (n.list.len() + n.controls.values().map(|p| p.len()).sum::<usize>()).max(1) as Tick;
                if n.cycle.is_some_and(|c| c <= 0 || c > LAST || n.len / c > SPREAD / count) {
                    self.put(&mut n.cycle, None);
                }
                if n.list.iter().any(|x| !NEAR.contains(&x.at) || !(1..=LAST).contains(&x.len) || x.cents.is_nan() || x.cents.abs() > CENTS) {
                    for x in Arc::make_mut(&mut n.list) {
                        self.tick(&mut x.at, -LAST);
                        self.tick(&mut x.len, 1);
                        let cents = if x.cents.is_nan() { 0.0 } else { x.cents.clamp(-CENTS, CENTS) };
                        self.put(&mut x.cents, cents);
                    }
                }
                if n.list.iter().any(|x| x.id >= TOP_ID) {
                    n.set(n.list.to_vec());
                    self.0 = true;
                }
                for p in n.controls.values_mut() {
                    if p.iter().any(|x| !NEAR.contains(&x.at)) {
                        self.points(Arc::make_mut(p).as_mut_slice());
                    }
                }
            }
        }
    }

    fn track(&mut self, t: &mut Track) {
        // クリップをまるごと渡すのは、音声のトラックだけ
        if t.kind != TrackKind::Audio && t.channel.inserts.iter().any(|i| i.ara) {
            t.channel.inserts.iter_mut().for_each(|i| i.ara = false);
            self.0 = true;
        }
        if let Source::Slicer { slicer } = &mut t.source {
            let mut x = slicer.as_ref().clone();
            if x.settle() {
                *slicer = Arc::new(x);
                self.0 = true;
            }
        }
        self.channel(&mut t.channel);
        self.lanes(&mut t.lanes);
        for c in &mut t.clips {
            let mut x = c.as_ref().clone();
            let mut f = Fix(false);
            f.clip(&mut x);
            if f.0 {
                *c = Arc::new(x);
                self.0 = true;
            }
        }
    }
}

/// 範囲の外の値を、範囲に入れる。直した所があれば true。`old` と同じトラックは、確かめ済みとして飛ばす
pub(crate) fn settle(s: &mut Song, old: Option<&Song>) -> bool {
    let mut f = Fix(false);
    if s.next_id > 1 << 52 {
        f.put(&mut s.next_id, 1);
    }
    let rate = s.settings.sample_rate.clamp(8000, 768_000);
    f.put(&mut s.settings.sample_rate, rate);
    f.num(&mut s.settings.tail, 0.0, 600.0);
    f.num(&mut s.settings.tuning, 220.0, 880.0);
    if let Some(e) = &mut s.settings.end {
        f.tick(e, 1);
    }
    for t in &mut s.tempo {
        f.tick(&mut t.at, 0);
        f.num(&mut t.bpm, MIN_BPM, MAX_BPM);
    }
    for m in &mut s.meter {
        let bar = m.bar.min(LAST_BAR);
        f.put(&mut m.bar, bar);
        if m.num == 0 || m.num > 64 || !m.den.is_power_of_two() || m.den > 64 {
            (m.num, m.den, f.0) = (4, 4, true);
        }
    }
    for k in &mut s.keys {
        f.tick(&mut k.at, -LAST);
    }
    for c in &mut s.chords {
        f.tick(&mut c.at, -LAST);
        f.tick(&mut c.len, 1);
    }
    for x in &mut s.sections {
        f.tick(&mut x.at, -LAST);
    }
    for x in &mut s.markers {
        f.tick(&mut x.at, -LAST);
    }
    f.lanes(&mut s.master_lanes);
    let mut done = false;
    if old.is_none_or(|o| !Arc::ptr_eq(&o.master, &s.master)) {
        let mut c = s.master.as_ref().clone();
        let mut g = Fix(false);
        g.channel(&mut c);
        if g.0 {
            s.master = Arc::new(c);
            done = true;
        }
    }
    for i in 0..s.tracks.len() {
        if old.is_some_and(|o| o.tracks.iter().any(|t| Arc::ptr_eq(t, &s.tracks[i]))) {
            continue;
        }
        let mut t = s.tracks[i].as_ref().clone();
        let mut g = Fix(false);
        g.track(&mut t);
        if g.0 {
            s.tracks[i] = Arc::new(t);
            done = true;
        }
    }
    f.0 || done
}

/// 音の行き先が輪になっている所と、バスでない行き先を外す（開くときだけ。編集では、つなぐときに断っている）
pub(crate) fn unloop(s: &mut Song) -> bool {
    let bus: BTreeMap<&str, usize> = s.tracks.iter().enumerate().filter(|(_, t)| t.kind == TrackKind::Bus).map(|(i, t)| (t.id.as_str(), i)).collect();
    // トラックごとの行き先（出力先が先、センドがあと）。輪になるものは、足さない
    let mut ways: Vec<Vec<usize>> = vec![vec![]; s.tracks.len()];
    let mut cut: Vec<(usize, Vec<bool>)> = Vec::new();
    for (i, t) in s.tracks.iter().enumerate() {
        let mut keep = Vec::new();
        for to in t.channel.output.iter().chain(t.channel.sends.iter().map(|x| &x.to)) {
            let ok = bus.get(to.as_str()).copied().filter(|to| {
                let (mut open, mut seen) = (vec![*to], vec![false; s.tracks.len()]);
                while let Some(k) = open.pop() {
                    if k == i {
                        return false;
                    }
                    if !std::mem::replace(&mut seen[k], true) {
                        open.extend(&ways[k]);
                    }
                }
                true
            });
            ways[i].extend(ok);
            keep.push(ok.is_some());
        }
        if keep.contains(&false) {
            cut.push((i, keep));
        }
    }
    let any = !cut.is_empty();
    for (i, keep) in cut {
        let c = &mut Arc::make_mut(&mut s.tracks[i]).channel;
        let mut keep = keep.into_iter();
        if c.output.is_some() && keep.next() == Some(false) {
            c.output = None;
        }
        c.sends.retain(|_| keep.next().unwrap_or(true));
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Editor, Op, io};
    use serde_json::json;

    fn song(tracks: serde_json::Value) -> Song {
        io::from_str(&json!({ "format": io::FORMAT, "schema_version": 1, "app_version": env!("CARGO_PKG_VERSION"), "tracks": tracks }).to_string()).unwrap()
    }

    /// 壊れた値のあるファイルも開けて、ほかの所はそのまま。広げても終わる
    #[test]
    fn odd_files_open_with_sane_values() {
        let v = json!({
            "format": io::FORMAT, "schema_version": 1, "app_version": env!("CARGO_PKG_VERSION"), "next_id": u64::MAX,
            "settings": { "sample_rate": 0, "end": -3 }, "tempo": [{ "at": 0, "bpm": 0 }, { "at": i64::MAX, "bpm": 1e300, "ramp": true }], "meter": [{ "bar": 0, "num": 0, "den": 3 }],
            "tracks": [{ "id": "t1", "name": "a", "kind": "notes", "clips": [
                { "id": "c1", "at": 0, "notes": { "len": i64::MAX, "cycle": 1, "list": [[1, 0, i64::MAX, 60, 90, { "cents": 1e300 }], [2, 480, 480, 64, 90, { "cents": -50.0 }]] } },
                { "id": "c2", "at": i64::MIN, "notes": { "len": 960, "list": [[1, 0, 480, 60, 90]] } }
            ] }]
        });
        let s = io::from_str(&v.to_string()).unwrap();
        assert_eq!((s.settings.sample_rate, s.settings.end, s.next_id), (8000, Some(1), 1));
        assert_eq!((s.tempo[0].bpm, s.tempo[1].at, s.meter[0].num, s.meter[0].den), (MIN_BPM, LAST, 4, 4));
        let c = s.tracks[0].clips.iter().find(|c| c.id == "c1").unwrap().as_notes().unwrap();
        assert_eq!((c.len, c.cycle, c.list[0].len, c.list[1].at), (LAST, None, LAST, 480));
        assert_eq!((c.list[0].cents, c.list[1].cents), (CENTS, -50.0));
        // 普通の曲は、どこも変わらない
        let mut t = song(json!([{ "id": "t1", "name": "a", "kind": "notes", "clips": [{ "id": "c1", "at": 0, "notes": { "len": 3840, "cycle": 960, "list": [[1, 0, 480, 60, 90]] } }] }]));
        assert!(!settle(&mut t, None));
    }

    /// 範囲の外になる編集は断り、曲は変わらない
    #[test]
    fn edits_out_of_range_are_refused() {
        let mut e = Editor::new(song(json!([{ "id": "t1", "name": "a", "kind": "notes", "clips": [{ "id": "c1", "at": 0, "notes": { "len": 3840, "list": [[1, 0, 480, 60, 90]] } }] }])));
        let before = e.song().clone();
        for op in [
            json!({ "op": "set_clips", "clips": [{ "id": "c1", "at": i64::MAX / 2 }] }),
            json!({ "op": "set_clips", "clips": [{ "id": "c1", "len": i64::MAX / 2 }] }),
            json!({ "op": "set_clips", "clips": [{ "id": "c1", "len": LAST, "cycle": 1 }] }),
            json!({ "op": "set_markers", "markers": [{ "at": i64::MAX / 2, "name": "x" }] }),
            json!({ "op": "edit_notes", "clip": "c1", "add": [[0, i64::MIN / 2, 480, 60, 90]] }),
        ] {
            let o: Op = serde_json::from_value(op.clone()).unwrap();
            assert!(e.apply(o).is_err(), "{op}");
            assert_eq!(*e.song(), before);
        }
        assert!(e.apply(serde_json::from_value(json!({ "op": "set_clips", "clips": [{ "id": "c1", "len": LAST, "cycle": TICKS / 4 }] })).unwrap()).is_ok());
    }

    /// 輪になった行き先は、開くときに外す。輪でないものは残す
    #[test]
    fn loops_in_the_routing_are_cut() {
        let bus = |id: &str, to: &str, send: &str| json!({ "id": id, "name": id, "kind": "bus", "channel": { "output": to, "sends": [{ "to": send, "gain_db": -6.0 }] } });
        let s = song(json!([bus("a", "b", "c"), bus("b", "c", "a"), bus("c", "a", "c"), { "id": "d", "name": "d", "kind": "notes", "channel": { "output": "a", "sends": [{ "to": "nowhere", "gain_db": 0.0 }] } }]));
        let way = |i: usize| (s.tracks[i].channel.output.as_deref(), s.tracks[i].channel.sends.iter().map(|x| x.to.as_str()).collect::<Vec<_>>());
        assert_eq!([way(0), way(1), way(2), way(3)], [(Some("b"), vec!["c"]), (Some("c"), vec![]), (None, vec![]), (Some("a"), vec![])]);
    }
}

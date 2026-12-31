//! MIDI キーボードで弾いたものを、音符にする。
//!
//! 曲を流しながら（カウントのあとから）弾くと、弾いた時に聞こえていた所に音符を置く。位置は、機器に届いた時刻（`midi_in::Played::at`）から求めるので、
//! 画面の描き直しの間隔には左右されない。前からある音符には重ねる。くり返しがオンなら、その範囲で何度でも重ねられる。
//! ペダル・ピッチベンド・つまみの動きも、クリップの値の動きとして残す。1 回の録りは、取り消しの 1 段。
//!
//! 曲を止めたまま、弾いた音符を 1 つずつ並べていくこともできる（`Steps`。ピアノロールの「ステップ入力」）。

use crate::midi_in::{Played, since};
use crate::song_rec::{Lead, Live, count, roll};
use crate::view::Cx;
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::midi::What;
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::model::{Point, Shape};
use lemonteavideo_song::{Clip, Note, Op, TICKS, Tick, TimeMap};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

/// いちばん短い音符
const LEAST: Tick = TICKS / 32;

/// 弾いた 1 音（秒。`to` は、まだ押していれば None）
#[derive(Clone, Debug, PartialEq)]
struct Tone {
    note: u32,
    key: u8,
    vel: u8,
    from: f64,
}

struct Run {
    track: String,
    at: Tick,
    /// 録り始める所と、くり返しの範囲（秒）
    start: f64,
    cycle: Option<(f64, f64)>,
    /// 流れ始めたのを見た（それまでは、前の位置のまま答えが返る）
    going: bool,
    since: Instant,
    last: f64,
    held: Vec<Tone>,
    moves: BTreeMap<String, Vec<(f64, f64)>>,
    /// 音符を入れたクリップ（入れた順）と、入れた音符
    clips: Vec<String>,
    notes: BTreeSet<(String, u32)>,
}

#[derive(Default)]
pub struct MidiRec {
    run: Option<Run>,
    steps: Steps,
}

/// ステップ入力: 同時に押した音は、同じ所に置く。全部離すと、次へ進む。ペダルを踏むと、置かずに進む（休符）
#[derive(Default)]
struct Steps {
    held: BTreeSet<u32>,
    at: Tick,
}

impl Steps {
    fn tick(&mut self, cx: &mut Cx) {
        let fresh = cx.view.midi.fresh.clone();
        let Some((track, clip)) = cx.doc.opened().filter(|(_, c)| c.as_notes().is_some()).map(|(t, c)| (t.id.clone(), c.id.clone())) else { return };
        let map = cx.doc.map();
        for p in fresh.iter().filter(|p| p.to.as_ref().is_some_and(|t| t.0 == track)) {
            let note = p.to.as_ref().map_or(0, |t| t.1);
            match p.what {
                What::On { key, vel } => {
                    let song = cx.doc.song().clone();
                    let Some(c) = song.clip(&clip) else { return };
                    let first = self.held.is_empty();
                    if first {
                        self.at = (cx.view.cursor.round() as Tick).max(c.at);
                    }
                    self.held.insert(note);
                    let (len, Some(n)) = (Steps::len(cx, &map, self.at), c.as_notes()) else { return };
                    let at = self.at - c.at;
                    let id = n.list.iter().map(|x| x.id).max().unwrap_or(0) + 1;
                    let mut ops: Vec<Op> = crate::roll::grow(c, n, n.len, &map, at + len).into_iter().collect();
                    ops.push(Op::EditNotes { clip: clip.clone(), add: vec![Note { id, ..Note::new(at, len, key, vel) }], set: vec![], remove: vec![] });
                    // 和音は、取り消しの 1 段
                    if first { cx.doc.apply_all(ops) } else { cx.doc.amend(ops) };
                }
                What::Off { .. } if self.held.remove(&note) && self.held.is_empty() => self.next(cx, &map),
                What::Cc { cc: 64, value: 64.. } if self.held.is_empty() => {
                    self.at = cx.view.cursor.round() as Tick;
                    self.next(cx, &map);
                }
                _ => {}
            }
        }
    }

    fn next(&self, cx: &mut Cx, map: &TimeMap) {
        let len = Steps::len(cx, map, self.at);
        cx.seek((self.at + len) as f64);
    }

    /// 1 つ分の長さ: ピアノロールの「合わせる」の間隔。自動か、合わせないなら、最後に描いた音符の長さ
    fn len(cx: &Cx, map: &TimeMap, at: Tick) -> Tick {
        use crate::view::Snap;
        match cx.view.roll_snap {
            Snap::Auto | Snap::Off => cx.view.last_len,
            s => s.step(&cx.view.roll, map, at),
        }
        .max(LEAST)
    }
}

/// 値の動きの名前と値（残さないものなら None）
fn control(w: &What) -> Option<(String, f64)> {
    Some(match *w {
        // バンクの切り替えと、モードの分は残さない
        What::Cc { cc, value } if !matches!(cc, 0 | 32 | 120..) => (format!("cc{cc}"), value as f64),
        What::Bend(v) => ("bend".into(), v as f64),
        What::Pressure(v) => ("pressure".into(), v as f64),
        _ => return None,
    })
}

impl MidiRec {
    pub fn on(&self) -> bool {
        self.run.is_some()
    }

    /// 選んでいるトラックに、録り始める
    pub fn start(&mut self, cx: &mut Cx, track: &str, lead: Lead) {
        if cx.player.playing() {
            cx.play(false);
        }
        let map = cx.doc.map();
        let song = cx.doc.song().clone();
        let cycle = cx.view.cycle.filter(|c| cx.view.cycle_on && c.1 > c.0);
        let at = cycle.map_or(cx.view.cursor.round().max(0.0) as Tick, |c| c.0);
        let rate = song.settings.sample_rate as f64;
        let r = roll(&map, song.tempo.first().map_or(120.0, |t| t.bpm), rate, at, lead);
        let secs = |t: Tick| map.secs(t as f64);
        self.run = Some(Run {
            track: track.into(),
            at,
            start: secs(at),
            cycle: cycle.map(|(a, b)| (secs(a), secs(b))),
            going: r.from == r.at,
            since: Instant::now(),
            last: f64::MIN,
            held: Vec::new(),
            moves: BTreeMap::new(),
            clips: Vec::new(),
            notes: BTreeSet::new(),
        });
        cx.view.rec.live = Some(Live { track: track.into(), from: at, mask: false, notes: true, cycle, count: None, pass: 0, wave: Vec::new() });
        cx.doc.end_live();
        cx.player.roll(r);
    }

    /// 毎フレーム（`MidiIn::tick` のあと）
    pub fn tick(&mut self, cx: &mut Cx) {
        let Some(run) = &mut self.run else {
            if cx.view.midi.step && !cx.player.playing() {
                self.steps.tick(cx);
            } else {
                self.steps.held.clear();
            }
            return;
        };
        // 止めた（スペースなど）
        if !cx.player.playing() {
            return self.finish(cx);
        }
        let rate = cx.doc.song().settings.sample_rate as f64;
        let Some(now) = cx.player.position().map(|p| p / rate) else { return };
        if !run.going {
            run.going = now < run.start - 0.005 || run.since.elapsed().as_secs_f32() > 1.0;
            if !run.going {
                return;
            }
        }
        let map = cx.doc.map();
        let fresh = cx.view.midi.fresh.clone();
        let tones = run.hear(&fresh, now, map.secs((run.at + map.meter(run.at).beat_len()) as f64) - map.secs(run.at as f64));
        if let Some(l) = &mut cx.view.rec.live {
            l.count = count(&map, run.at, run.start - now);
            l.pass = run.pass(l.pass, now);
        }
        run.last = now;
        run.put(cx, &map, tones);
    }

    /// 止めて、音符にする
    pub fn stop(&mut self, cx: &mut Cx) {
        if self.run.is_some() {
            cx.play(false);
            self.finish(cx);
        }
    }

    fn finish(&mut self, cx: &mut Cx) {
        let Some(mut run) = self.run.take() else { return };
        cx.view.rec.live = None;
        let map = cx.doc.map();
        // 押したままの鍵は、止めた所まで
        let end = run.last.max(run.start);
        let rest: Vec<(Tone, f64)> = std::mem::take(&mut run.held).into_iter().map(|t| (t, end)).collect();
        run.put(cx, &map, rest);
        run.keep_moves(cx, &map);
        cx.seek(run.at as f64);
        let Some(clip) = run.clips.first().cloned() else { return cx.say(tr!("弾いた音がなかったので、何も録っていません")) };
        cx.doc.show_clip(&clip);
        // 録ったものの全体が見えるように
        cx.view.roll_fit = None;
        cx.doc.notes = run.notes.iter().filter(|n| n.0 == clip).map(|n| n.1).collect();
        cx.say(tf!("{} 個の音符を録りました。始まりをそろえるには、ピアノロールで Q を押します", run.notes.len()));
    }
}

impl Run {
    /// 届いたものを、曲の位置に直す。終わった音を返す。`now` は今聞こえている所（秒）、`beat` は 1 拍の長さ
    fn hear(&mut self, fresh: &[Played], now: f64, beat: f64) -> Vec<(Tone, f64)> {
        let mut done = Vec::new();
        // くり返しの頭に戻った: 押したままの音は、範囲の終わりまで
        let wrapped = self.cycle.filter(|(a, b)| now < self.last - (b - a) * 0.5);
        if let Some((_, b)) = wrapped {
            let (old, new): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held).into_iter().partition(|t| t.from < b);
            done.extend(old.into_iter().map(|t| (t, b)));
            self.held = new;
        }
        for p in fresh {
            if p.to.as_ref().is_some_and(|t| t.0 != self.track) {
                continue;
            }
            let mut at = now - since(p.at);
            // 戻る前に弾いたもの
            if let Some((a, b)) = wrapped.filter(|c| at < c.0) {
                at = a + (at - a).rem_euclid(b - a);
            }
            // 録り始める少し前に弾いた音は、頭の音
            let early = at < self.start - beat / 4.0;
            match (&p.what, &p.to) {
                (What::On { key, vel }, Some((_, note))) if !early => self.held.push(Tone { note: *note, key: *key, vel: *vel, from: at.max(self.start) }),
                (What::Off { .. }, Some((_, note))) => {
                    if let Some(i) = self.held.iter().position(|t| t.note == *note) {
                        let t = self.held.remove(i);
                        let to = if at < t.from { self.cycle.map_or(t.from, |c| c.1) } else { at };
                        done.push((t, to));
                    }
                }
                (w, _) => {
                    if let Some((name, v)) = control(w).filter(|_| !early) {
                        self.moves.entry(name).or_default().push((at.max(self.start), v));
                    }
                }
            }
        }
        done
    }

    /// くり返しの何回目か
    fn pass(&self, pass: u32, now: f64) -> u32 {
        pass + self.cycle.is_some_and(|(a, b)| now < self.last - (b - a) * 0.5) as u32
    }

    /// 音符を入れる。その所にクリップがあれば重ね、なければ新しく置く
    fn put(&mut self, cx: &mut Cx, map: &TimeMap, tones: Vec<(Tone, f64)>) {
        for (t, to) in tones {
            let a = map.tick(t.from).round().max(0.0) as Tick;
            let b = (map.tick(to).round() as Tick).max(a + LEAST);
            let song = cx.doc.song().clone();
            let Some(track) = song.track(&self.track) else { return };
            // くり返しのクリップには、重ねられない（1 回分に入れると、ほかの回でも鳴る）
            let open = |c: &&std::sync::Arc<Clip>| c.at <= a && c.as_notes().is_some_and(|n| n.cycle.is_none());
            let home = track.clips.iter().filter(open).filter(|c| a < c.end(map)).max_by_key(|c| c.at);
            // 途切れずに続くように、この録りで置いたものは伸ばす（ほかのクリップをまたがない所まで）
            let mine = || track.clips.iter().filter(open).filter(|c| self.clips.contains(&c.id)).max_by_key(|c| c.at).filter(|m| !track.clips.iter().any(|c| c.at > m.at && c.at <= a));
            let bar = |t: Tick| {
                let (x, y) = map.bar_of(t);
                if x == t { x } else { y }
            };
            let (ops, id) = match home.or_else(mine) {
                Some(c) => {
                    let id = c.as_notes().and_then(|n| n.list.iter().map(|x| x.id).max()).unwrap_or(0) + 1;
                    let mut ops = Vec::new();
                    if b > c.end(map) {
                        ops.push(Op::SetClips { clips: vec![ClipChange { id: c.id.clone(), len: Some(bar(b) - c.at), ..Default::default() }] });
                    }
                    ops.push(Op::EditNotes { clip: c.id.clone(), add: vec![Note { id, ..Note::new(a - c.at, b - a, t.key, t.vel) }], set: vec![], remove: vec![] });
                    (ops, (Some(c.id.clone()), id))
                }
                None => {
                    let at = map.bar_of(a).0;
                    (vec![Op::AddClips { track: self.track.clone(), clips: vec![Clip::notes(at, bar(b) - at, vec![Note { id: 1, ..Note::new(a - at, b - a, t.key, t.vel) }])] }], (None, 1))
                }
            };
            // はじめの 1 つだけが、取り消しの段になる
            let Some(o) = (if self.clips.is_empty() { cx.doc.apply_all(ops) } else { cx.doc.amend(ops) }) else { return };
            let Some(clip) = id.0.or_else(|| o.created.first().cloned()) else { continue };
            if !self.clips.contains(&clip) {
                // 入っていくところが、ピアノロールで見えるように
                if self.clips.is_empty() {
                    cx.doc.show_clip(&clip);
                }
                self.clips.push(clip.clone());
            }
            self.notes.insert((clip, id.1));
        }
    }

    /// ペダルなどの動きを、音符を入れたクリップに残す（録った所の前からある動きは、入れ替える）
    fn keep_moves(&self, cx: &mut Cx, map: &TimeMap) {
        let song = cx.doc.song().clone();
        let mut ops = Vec::new();
        for id in &self.clips {
            let Some(c) = song.clip(id) else { continue };
            let (from, to) = (c.at, c.end(map));
            for (name, list) in &self.moves {
                let new: Vec<Point> = steps(list.iter().map(|(s, v)| (map.tick(*s).round() as Tick, *v)).filter(|(t, _)| (from..to).contains(t)).map(|(t, v)| (t - from, v)));
                let (Some(a), Some(b)) = (new.first().map(|p| p.at), new.last().map(|p| p.at)) else { continue };
                let old = c.as_notes().and_then(|n| n.controls.get(name)).map(|p| p.to_vec()).unwrap_or_default();
                let mut points: Vec<Point> = old.into_iter().filter(|p| p.at < a || p.at > b).chain(new).collect();
                points.sort_by_key(|p| p.at);
                points.dedup_by(|b, a| (a.value, a.shape, b.shape) == (b.value, Shape::Hold, Shape::Hold));
                ops.push(Op::SetControl { clip: id.clone(), control: name.clone(), points });
            }
        }
        if !ops.is_empty() {
            cx.doc.amend(ops);
        }
    }
}

/// 値の動きの点にする（次の点まで変わらない形。同じ値の続きと、同じ時刻の古いものは除く）
fn steps(list: impl Iterator<Item = (Tick, f64)>) -> Vec<Point> {
    let mut list: Vec<(Tick, f64)> = list.collect();
    // くり返しながら録ったときは、あとの回のものが前に来ることがある
    list.sort_by_key(|p| p.0);
    let mut v: Vec<Point> = Vec::new();
    for (at, value) in list {
        match v.last_mut() {
            Some(p) if p.at == at => p.value = value,
            Some(p) if p.value == value => {}
            _ => v.push(Point { at, value, shape: Shape::Hold }),
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::Doc;
    use crate::player::{Ahead, Player};
    use lemonteavideo_media::clock::ticks;
    use lemonteavideo_song::model::{Song, Source, Track};
    use std::time::Duration;

    fn run(cycle: Option<(f64, f64)>) -> Run {
        Run { track: "t".into(), at: 0, start: 2.0, cycle, going: true, since: Instant::now(), last: 2.0, held: vec![], moves: BTreeMap::new(), clips: vec![], notes: BTreeSet::new() }
    }

    /// `ago` 秒前に届いたもの
    fn played(ago: f64, what: What, note: u32) -> Played {
        Played { at: ticks() - (ago * 1e7) as i64, what, to: Some(("t".into(), note)) }
    }

    fn on(ago: f64, key: u8, note: u32) -> Played {
        played(ago, What::On { key, vel: 90 }, note)
    }

    fn off(ago: f64, key: u8, note: u32) -> Played {
        played(ago, What::Off { key }, note)
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 0.004, "{a} {b}");
    }

    /// 届いた時刻から、曲の位置を求める。始める少し前の音は頭に、もっと前の音は入れない
    #[test]
    fn notes_land_where_they_were_heard() {
        let mut r = run(None);
        assert!(r.hear(&[on(0.5, 50, 1), on(0.05, 60, 2), on(0.01, 62, 3)], 1.99, 0.5).is_empty());
        assert_eq!(r.held.iter().map(|t| (t.note, t.from)).collect::<Vec<_>>(), [(2, 2.0), (3, 2.0)]);
        // 前の音を離したことは、気にしない
        assert!(r.hear(&[off(0.02, 50, 1)], 2.1, 0.5).is_empty());
        r.last = 2.1;
        let v = r.hear(&[off(0.1, 60, 2), on(0.05, 64, 4), off(0.01, 64, 4), played(0.03, What::Cc { cc: 64, value: 127 }, 0)], 2.6, 0.5);
        assert_eq!(v.iter().map(|t| t.0.key).collect::<Vec<_>>(), [60, 64]);
        near(v[0].1, 2.5);
        near(v[1].0.from, 2.55);
        near(v[1].1, 2.59);
        near(r.moves["cc64"][0].0, 2.57);
        // ほかのトラックで鳴らしたもの
        let other = Played { to: Some(("u".into(), 9)), ..on(0.0, 70, 9) };
        r.hear(&[other], 2.7, 0.5);
        assert_eq!(r.held.iter().map(|t| t.note).collect::<Vec<_>>(), [3]);
    }

    /// くり返しの終わりをまたいだ音は、終わりまで。戻る直前に弾いた音も、前の回の終わりの方に
    #[test]
    fn a_loop_cuts_the_held_notes() {
        let mut r = run(Some((2.0, 4.0)));
        r.hear(&[on(0.01, 60, 1)], 3.5, 0.5);
        r.last = 3.98;
        let v = r.hear(&[on(0.03, 62, 2), on(0.005, 64, 3)], 2.01, 0.5);
        assert_eq!(v.iter().map(|t| (t.0.key, t.1)).collect::<Vec<_>>(), [(60, 4.0)]);
        assert_eq!(r.pass(0, 2.01), 1);
        near(r.held[0].from, 3.98);
        near(r.held[1].from, 2.005);
        r.last = 2.01;
        let v = r.hear(&[off(0.01, 62, 2), off(0.0, 64, 3)], 2.2, 0.5);
        // 終わりをまたいだまま離した音も、終わりまで
        assert_eq!((v[0].0.key, v[0].1), (62, 4.0));
        near(v[1].1, 2.2);
    }

    #[test]
    fn moves_become_steps() {
        let v = steps([(10, 0.0), (0, 1.0), (4, 1.0), (10, 5.0), (20, 5.0), (30, 0.0)].into_iter());
        assert_eq!(v.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0, 1.0), (10, 5.0), (30, 0.0)]);
        assert!(v.iter().all(|p| p.shape == Shape::Hold));
        assert_eq!(control(&What::Cc { cc: 0, value: 1 }), None);
        assert_eq!(control(&What::Bend(-0.5)), Some(("bend".into(), -0.5)));
    }

    /// ステップ入力: 和音は同じ所に、離すと次へ。ペダルは休符。はみ出したら、クリップが伸びる
    #[test]
    fn steps_line_up() {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        doc.new_clip(&t, TICKS * 4, TICKS * 4);
        let clip = doc.open.clone().unwrap();
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        cx.view.cursor = (TICKS * 6) as f64;
        (cx.view.midi.step, cx.view.roll_snap) = (true, crate::view::Snap::Len(TICKS / 2));
        let mut rec = MidiRec::default();
        let of = |p: Played| Played { to: p.to.map(|x| (t.clone(), x.1)), ..p };
        let mut send = |cx: &mut Cx, v: Vec<Played>| {
            cx.view.midi.fresh = v.into_iter().map(of).collect();
            rec.tick(cx);
        };
        send(&mut cx, vec![on(0.0, 60, 1), on(0.0, 64, 2)]);
        send(&mut cx, vec![off(0.0, 60, 1)]);
        send(&mut cx, vec![on(0.0, 67, 3), off(0.0, 64, 2), off(0.0, 67, 3)]);
        send(&mut cx, vec![played(0.0, What::Cc { cc: 64, value: 127 }, 0), played(0.0, What::Cc { cc: 64, value: 0 }, 0)]);
        send(&mut cx, vec![on(0.0, 72, 4), off(0.0, 72, 4)]);
        for i in 0..2 {
            send(&mut cx, vec![on(0.0, 50 + i, 5), off(0.0, 50 + i, 5)]);
        }
        let list = |cx: &Cx| cx.doc.song().clip(&clip).unwrap().as_notes().unwrap().list.iter().map(|n| (n.at / (TICKS / 2), n.key)).collect::<Vec<_>>();
        assert_eq!(list(&cx), [(4, 60), (4, 64), (4, 67), (6, 72), (7, 50), (8, 51)]);
        assert_eq!((cx.view.cursor as Tick, cx.doc.song().clip(&clip).unwrap().as_notes().unwrap().len), (TICKS * 4 + TICKS / 2 * 9, TICKS * 8));
        // 和音は、1 回で取り消せる
        (0..4).for_each(|_| _ = cx.doc.undo(false));
        assert!(list(&cx).is_empty());
    }

    /// 曲を流しながら弾いて、クリップができる。取り消しは 1 回。もう一度録ると、同じクリップに重なる
    #[test]
    fn playing_along_makes_a_clip() {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        cx.view.cursor = (TICKS * 4) as f64;
        let mut rec = MidiRec::default();
        let lead = Lead { bars: 0, song: true };
        for (round, key) in [(1usize, 60u8), (2, 67)] {
            rec.start(&mut cx, &t, lead);
            assert!(rec.on() && cx.view.rec.live.is_some());
            let (t0, mut sent, mut heard) = (Instant::now(), 0, Vec::new());
            while t0.elapsed() < Duration::from_millis(1000) {
                std::thread::sleep(Duration::from_millis(7));
                cx.tick();
                let ms = t0.elapsed().as_millis();
                let p = Played { to: Some((t.clone(), key as u32)), ..if sent == 0 { on(0.0, key, 0) } else { off(0.0, key, 0) } };
                cx.view.midi.fresh.clear();
                if sent < 2 && ms > [400, 700][sent] {
                    heard.push(cx.player.position().unwrap());
                    cx.view.midi.fresh = vec![p, Played { at: ticks(), what: What::Cc { cc: 1, value: 40 * (sent as u8 + 1) }, to: Some((t.clone(), 0)) }];
                    sent += 1;
                }
                rec.tick(&mut cx);
            }
            cx.view.midi.fresh.clear();
            rec.stop(&mut cx);
            assert!(!rec.on() && cx.view.rec.live.is_none() && !cx.player.playing());
            let song = cx.doc.song().clone();
            let clips = &song.track(&t).unwrap().clips;
            let n = clips[0].as_notes().unwrap();
            assert_eq!((clips.len(), clips[0].at, n.list.len(), cx.doc.notes.len()), (1, TICKS * 4, round, 1));
            // 弾いた時に聞こえていた所（120 BPM。1 拍 24000 サンプル）
            let x = n.list.iter().find(|x| x.key == key).unwrap();
            let at = |s: f64| s / 24000.0 * TICKS as f64 - (TICKS * 4) as f64;
            let off = TICKS as f64 * 0.03;
            assert!((x.at as f64 - at(heard[0])).abs() < off && (x.end() as f64 - at(heard[1])).abs() < off, "{} {} / {} {}", x.at, x.end(), at(heard[0]), at(heard[1]));
            assert_eq!(n.controls["cc1"].iter().map(|p| p.value).collect::<Vec<_>>(), [40.0, 80.0]);
            assert_eq!(cx.view.cursor, (TICKS * 4) as f64);
        }
        cx.doc.undo(false);
        assert_eq!(cx.doc.song().track(&t).unwrap().clips[0].as_notes().unwrap().list.len(), 1);
        cx.doc.undo(false);
        assert!(cx.doc.song().track(&t).unwrap().clips.is_empty());
        // 何も弾かずに止めても、何も残らない
        rec.start(&mut cx, &t, Lead { bars: 1, song: false });
        cx.tick();
        rec.tick(&mut cx);
        rec.stop(&mut cx);
        assert!(cx.doc.song().track(&t).unwrap().clips.is_empty());
    }
}

//! MIDI キーボードで弾いたものを、音符にする。
//!
//! 曲を流しながら（カウントのあとから）弾くと、弾いた時に聞こえていた所に音符を置く。位置は、機器に届いた時刻（`midi_in::Played::at`）から求めるので、
//! 画面の描き直しの間隔には左右されない。前からある音符には重ねる。くり返しがオンなら、その範囲で何度でも重ねられる。
//! ペダル・ピッチベンド・つまみの動きも、クリップの値の動きとして残す。1 回の録りは、取り消しの 1 段（途中でほかの編集をしたら、そこで分ける）。
//!
//! くり返しの間は、時刻を戻さずに数え続けて（`Run::lin`）、何回目のどこかに直す（`Run::place`）。窓をしまっていて何周も描かれなかったあとでも、弾いた所に入る。
//!
//! 曲を止めたまま、弾いた音符を 1 つずつ並べていくこともできる（`Steps`。ピアノロールの「ステップ入力」）。

use crate::midi_in::{Played, setup};
use crate::song_rec::{Lead, Live, count, roll};
use crate::view::Cx;
use lemonteavideo_i18n::{tf, tr};
use lemonteavideo_media::clock::ticks;
use lemonteavideo_media::midi::What;
use lemonteavideo_song::edit::ClipChange;
use lemonteavideo_song::model::{Point, Shape};
use lemonteavideo_song::{Clip, Note, Op, Outcome, TICKS, Tempo, Tick, TimeMap};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

/// いちばん短い音符
const LEAST: Tick = TICKS / 32;
/// くり返しの終わりの、これより手前（秒。拍の 8 分の 1 まで）で押して、戻ったあとも押している音は、次の回の頭の音（頭の拍は、少し早く押しやすい）
const EARLY: f64 = 0.05;

/// 押している 1 音（`from` は、数え続けた秒）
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
    /// 録り始めたときのテンポ（変わったら、録るのを止める）と、秒と拍の対応
    tempo: Vec<Tempo>,
    map: Arc<TimeMap>,
    /// 録り始める所と、くり返しの範囲、始まりの拍の長さ（秒）
    start: f64,
    cycle: Option<(f64, f64)>,
    beat: f64,
    /// 流し始める所（秒。カウントの分だけ `start` より前）
    from: f64,
    /// 流れ始めたのを見た（それまでは、前の位置のまま答えが返る）。待つ間に届いたものは `early` に
    going: bool,
    since: Instant,
    early: Vec<Played>,
    /// 前のフレームで聞こえていた所（くり返しで戻さずに、数え続けた秒）と、そのときの時刻
    lin: f64,
    seen: i64,
    held: Vec<Tone>,
    /// 値の動き（数え続けた秒, 値。届いた順）と、録り始める前からの値
    moves: BTreeMap<String, Vec<(f64, f64)>>,
    first: BTreeMap<String, f64>,
    /// 音符を入れたクリップの頭の、はじめの音符を弾いた回での秒（数え続けた秒）
    heads: BTreeMap<String, f64>,
    /// 音符を入れたクリップ（入れた順）と、入れた音符
    clips: Vec<String>,
    notes: BTreeSet<(String, u32)>,
    /// 自分で足した、取り消しの段
    step: Option<u64>,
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
    /// ペダルを踏んでいる（踏み込みを細かく送るペダルでも、休符は 1 つ）
    down: bool,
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
                    let id = n.last_id() + 1;
                    let mut ops: Vec<Op> = crate::roll::grow(c, n, n.len, &map, at + len).into_iter().collect();
                    ops.push(Op::EditNotes { clip: clip.clone(), add: vec![Note { id, ..Note::new(at, len, key, vel) }], set: vec![], remove: vec![] });
                    // 和音は、取り消しの 1 段
                    if first { cx.doc.apply_all(ops) } else { cx.doc.amend(ops) };
                }
                What::Off { .. } if self.held.remove(&note) && self.held.is_empty() => self.next(cx, &map),
                What::Cc { cc: 64, value } => {
                    let was = std::mem::replace(&mut self.down, value >= 64);
                    if self.down && !was && self.held.is_empty() {
                        self.at = cx.view.cursor.round() as Tick;
                        self.next(cx, &map);
                    }
                }
                _ => {}
            }
        }
    }

    fn next(&self, cx: &mut Cx, map: &TimeMap) {
        // （止まっているので、位置だけを動かす。`seek` では、離しても最後まで鳴るスライスが切れる）
        let len = Steps::len(cx, map, self.at);
        cx.nudge((self.at + len) as f64);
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
        What::Cc { cc, value } if !setup(cc) => (format!("cc{cc}"), value as f64),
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
            tempo: song.tempo.clone(),
            map: map.clone(),
            start: secs(at),
            cycle: cycle.map(|(a, b)| (secs(a), secs(b))),
            beat: secs(at + map.meter(at).beat_len()) - secs(at),
            from: r.from as f64 / rate,
            going: false,
            since: Instant::now(),
            early: Vec::new(),
            lin: 0.0,
            seen: 0,
            held: Vec::new(),
            moves: BTreeMap::new(),
            // 踏んだまま録り始めたペダルも残す
            first: cx.view.midi.pedal.then(|| ("cc64".to_string(), 127.0)).into_iter().collect(),
            heads: BTreeMap::new(),
            clips: Vec::new(),
            notes: BTreeSet::new(),
            step: None,
        });
        cx.view.rec.live = Some(Live { track: track.into(), from: at, mask: false, notes: true, cycle, count: None, pass: 0, wave: Vec::new() });
        cx.doc.end_live();
        cx.player.roll(r);
    }

    /// 毎フレーム（`MidiIn::tick` のあと）
    pub fn tick(&mut self, cx: &mut Cx) {
        let Some(run) = &mut self.run else {
            if cx.view.midi.stepping(cx.view.pane) && !cx.player.playing() {
                self.steps.tick(cx);
            } else {
                self.steps = Steps { down: cx.view.midi.pedal, ..Default::default() };
            }
            return;
        };
        // 止めた（スペースなど）
        if !cx.player.playing() {
            self.finish(cx);
            return;
        }
        // 前の音の秒と、これからの秒が合わなくなる
        if cx.doc.song().tempo != run.tempo {
            cx.play(false);
            self.finish(cx);
            return cx.say(tr!("テンポが変わったので、録るのを止めました"));
        }
        let rate = cx.doc.song().settings.sample_rate as f64;
        let mut fresh = cx.view.midi.fresh.clone();
        // （出力を開き直している間など、位置が分からない間に届いたものは、あとで）
        let Some(now) = cx.player.position().map(|p| p / rate) else { return run.early.append(&mut fresh) };
        let t = ticks();
        if !run.going {
            let ran = run.since.elapsed().as_secs_f64();
            run.going = (run.from - 0.1..run.from + ran + 0.1).contains(&now) || ran > 2.0;
            if !run.going {
                return run.early.append(&mut fresh);
            }
            (run.lin, run.seen) = (now, t);
        }
        let fresh: Vec<Played> = std::mem::take(&mut run.early).into_iter().chain(fresh).collect();
        let map = run.map.clone();
        run.follow(now, t);
        let tones = run.hear(&fresh);
        if let Some(l) = &mut cx.view.rec.live {
            l.count = count(&map, run.at, run.start - run.lin);
            l.pass = run.place(run.lin).0;
        }
        run.put(cx, &map, tones);
    }

    /// 止めて、音符にする。録ったものがあれば true
    pub fn stop(&mut self, cx: &mut Cx) -> bool {
        self.run.is_some() && {
            cx.play(false);
            self.finish(cx)
        }
    }

    fn finish(&mut self, cx: &mut Cx) -> bool {
        let Some(mut run) = self.run.take() else { return false };
        cx.view.rec.live = None;
        let map = run.map.clone();
        // 押したままの鍵は、止めた所まで
        let end = run.lin.max(run.start);
        let rest: Vec<(Tone, f64)> = std::mem::take(&mut run.held).into_iter().filter(|t| t.from < end).map(|t| (t, end)).collect();
        run.put(cx, &map, rest);
        run.keep_moves(cx, &map);
        cx.seek(run.at as f64);
        let Some(clip) = run.clips.first().cloned() else {
            cx.say(tr!("弾いた音がなかったので、何も録っていません"));
            return false;
        };
        cx.doc.show_clip(&clip);
        // 録ったものの全体が見えるように
        cx.view.roll_fit = None;
        cx.doc.notes = run.notes.iter().filter(|n| n.0 == clip).map(|n| n.1).collect();
        cx.say(tf!("{} 個の音符を録りました。始まりをそろえるには、ピアノロールで Q を押します", run.notes.len()));
        true
    }
}

impl Run {
    /// 数え続けた秒 `x` の、くり返しの何回目か（0 から）と、曲の秒
    fn place(&self, x: f64) -> (u32, f64) {
        match self.cycle {
            Some((a, b)) => {
                // （境目ちょうどの値が、丸めで前の回にならないように）
                let k = ((x - a) / (b - a) + 1e-9).floor().max(0.0);
                (k as u32, if k > 0.0 { (x - k * (b - a)).max(a) } else { x })
            }
            None => (0, x),
        }
    }

    /// `x` のある回の、終わり（数え続けた秒。くり返さなければ、ずっと先）
    fn close(&self, x: f64) -> f64 {
        self.cycle.map_or(f64::INFINITY, |(a, b)| b + self.place(x).0 as f64 * (b - a))
    }

    /// 時刻 `t` に、曲の `now` 秒が聞こえている。何回戻ったかは、前のフレームからの時間で決める
    fn follow(&mut self, now: f64, t: i64) {
        let lin = match self.cycle {
            Some((a, b)) => {
                let want = self.lin + (t - self.seen) as f64 / 1e7;
                now + ((want - now) / (b - a)).round().max(0.0) * (b - a)
            }
            None => now,
        };
        (self.lin, self.seen) = (lin.max(self.lin), t);
    }

    /// 届いたものを、曲の位置に直す。終わった音と、離した所（数え続けた秒）を返す
    fn hear(&mut self, fresh: &[Played]) -> Vec<(Tone, f64)> {
        let mut done = Vec::new();
        for p in fresh {
            if p.to.as_ref().is_some_and(|t| t.0 != self.track) {
                continue;
            }
            let x = self.lin - (self.seen - p.at) as f64 / 1e7;
            // 録り始める少し前に弾いた音は、頭の音
            let early = x < self.start - self.beat / 4.0;
            match (&p.what, &p.to) {
                (What::On { key, vel }, Some((_, note))) if !early => self.held.push(Tone { note: *note, key: *key, vel: *vel, from: x.max(self.start) }),
                (What::Off { .. }, Some((_, note))) => {
                    if let Some(i) = self.held.iter().position(|t| t.note == *note) {
                        let t = self.held.remove(i);
                        done.push(self.cut(t, x).unwrap_or_else(|t| (t, x)));
                    }
                }
                (w, _) => {
                    let Some((name, v)) = control(w) else { continue };
                    if x < self.start {
                        self.first.insert(name, v);
                    } else {
                        self.moves.entry(name).or_default().push((x, v));
                    }
                }
            }
        }
        // くり返しの頭に戻った: 押したままの音は、範囲の終わりまで
        for t in std::mem::take(&mut self.held) {
            match self.cut(t, self.lin) {
                Ok(d) => done.push(d),
                Err(t) => self.held.push(t),
            }
        }
        done
    }

    /// `x` まで押している音 `t` が、回の終わりをまたいでいれば、終わりまでにする。終わりの直前に押したものは、次の回の頭からにして、まだ終えない（Err）
    fn cut(&self, mut t: Tone, x: f64) -> Result<(Tone, f64), Tone> {
        let end = self.close(t.from);
        if x < end {
            return Err(t);
        }
        if end - t.from < EARLY.min(self.beat / 8.0) {
            t.from = end;
            // （描かれない間に、次の回も過ぎていたら）
            return if x < self.close(end) { Err(t) } else { Ok((t, self.close(end))) };
        }
        Ok((t, end))
    }

    /// 編集する。続けて入れる間は、取り消しの 1 段にまとめる。ほかの編集が挟まっていたら、新しい段にする
    fn edit(&mut self, cx: &mut Cx, ops: Vec<Op>) -> Option<Outcome> {
        let mine = self.step.is_some_and(|s| s == cx.doc.editor.step());
        let r = if mine { cx.doc.amend(ops) } else { cx.doc.apply_all(ops) };
        self.step = Some(cx.doc.editor.step());
        r
    }

    /// 音符を入れる。その所にクリップがあれば重ね、なければ新しく置く
    fn put(&mut self, cx: &mut Cx, map: &TimeMap, tones: Vec<(Tone, f64)>) {
        for (t, to) in tones {
            let from = self.place(t.from).1;
            let a = map.tick(from).round().max(0.0) as Tick;
            let b = (map.tick(from + (to - t.from).max(0.0)).round() as Tick).max(a + LEAST);
            let song = cx.doc.song().clone();
            let Some(track) = song.track(&self.track) else { return };
            // くり返しのクリップには、重ねられない（1 回分に入れると、ほかの回でも鳴る）
            let open = |c: &&Arc<Clip>| c.at <= a && c.as_notes().is_some_and(|n| n.cycle.is_none());
            let home = track.clips.iter().filter(open).filter(|c| a < c.end(map)).max_by_key(|c| c.at);
            // 途切れずに続くように、この録りで置いたものは伸ばす（ほかのクリップをまたがない所まで）
            let mine = || track.clips.iter().filter(open).filter(|c| self.clips.contains(&c.id)).max_by_key(|c| c.at).filter(|m| !track.clips.iter().any(|c| c.at > m.at && c.at <= a));
            let bar = |t: Tick| {
                let (x, y) = map.bar_of(t);
                if x == t { x } else { y }
            };
            let (ops, id) = match home.or_else(mine) {
                Some(c) => {
                    let id = c.as_notes().map_or(0, |n| n.last_id()) + 1;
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
            let Some(o) = self.edit(cx, ops) else { return };
            let Some(clip) = id.0.or_else(|| o.created.first().cloned()) else { continue };
            if !self.clips.contains(&clip) {
                // 入っていくところが、ピアノロールで見えるように
                if self.clips.is_empty() {
                    cx.doc.show_clip(&clip);
                }
                self.clips.push(clip.clone());
            }
            let head = cx.doc.song().clip(&clip).map_or(t.from, |c| t.from - (from - map.secs(c.at as f64)));
            self.heads.entry(clip.clone()).or_insert(head);
            self.notes.insert((clip, id.1));
        }
    }

    /// ペダルなどの動きを、音符を入れたクリップに残す（録った所の前からある動きは、入れ替える）
    fn keep_moves(&mut self, cx: &mut Cx, map: &TimeMap) {
        // 録り始める前から、踏んでいた・曲げていたもの
        for (name, v) in std::mem::take(&mut self.first) {
            if v != 0.0 {
                self.moves.entry(name).or_default().insert(0, (self.start, v));
            }
        }
        let song = cx.doc.song().clone();
        let mut ops = Vec::new();
        for id in &self.clips {
            let Some(c) = song.clip(id) else { continue };
            let (from, to) = (c.at, c.end(map));
            for (name, list) in &self.moves {
                let old = c.as_notes().and_then(|n| n.controls.get(name)).map(|p| p.to_vec()).unwrap_or_default();
                // クリップの頭より前から踏んでいた・動かしていたものは、頭に（前からその動きのあるクリップなら、聞こえていたのは、そちらの方）
                let head = self.heads.get(id).filter(|_| old.is_empty()).and_then(|h| list.iter().take_while(|x| x.0 < *h).last()).filter(|x| x.1 != 0.0).map(|x| (0, x.1));
                let inside = list.iter().map(|(s, v)| (map.tick(self.place(*s).1).round() as Tick, *v)).filter(|(t, _)| (from..to).contains(t)).map(|(t, v)| (t - from, v));
                let new: Vec<Point> = steps(head.into_iter().chain(inside));
                let (Some(a), Some(b)) = (new.first().map(|p| p.at), new.last().map(|p| p.at)) else { continue };
                let mut points: Vec<Point> = old.into_iter().filter(|p| p.at < a || p.at > b).chain(new).collect();
                points.sort_by_key(|p| p.at);
                points.dedup_by(|b, a| (a.value, a.shape, b.shape) == (b.value, Shape::Hold, Shape::Hold));
                // 踏んだまま・曲げたままで終わったら、クリップの終わりで戻す（あとの音まで、伸びたりずれたりしないように）
                let end = to - from - 1;
                let left = match name.as_str() {
                    "cc64" => points.last().is_some_and(|p| p.value >= 64.0),
                    "bend" | "pressure" => points.last().is_some_and(|p| p.value != 0.0),
                    _ => false,
                };
                if left && points.last().is_some_and(|p| p.at < end) {
                    points.push(Point { at: end, value: 0.0, shape: Shape::Hold });
                }
                ops.push(Op::SetControl { clip: id.clone(), control: name.clone(), points });
            }
        }
        if !ops.is_empty() {
            self.edit(cx, ops);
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
        let song = Song::default();
        Run { track: "t".into(), at: 0, tempo: song.tempo.clone(), map: Arc::new(TimeMap::new(&song.tempo, &song.meter)), start: 2.0, cycle, beat: 0.5, from: 2.0, going: true, since: Instant::now(), early: vec![], lin: 2.0, seen: 0, held: vec![], moves: BTreeMap::new(), first: BTreeMap::new(), heads: BTreeMap::new(), clips: vec![], notes: BTreeSet::new(), step: None }
    }

    /// 時刻 `at`（秒）に届いたもの
    fn played(at: f64, what: What, note: u32) -> Played {
        Played { at: (at * 1e7).round() as i64, what, to: Some(("t".into(), note)) }
    }

    fn on(at: f64, key: u8, note: u32) -> Played {
        played(at, What::On { key, vel: 90 }, note)
    }

    fn off(at: f64, key: u8, note: u32) -> Played {
        played(at, What::Off { key }, note)
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} {b}");
    }

    /// 時刻 `t` に `now` 秒が聞こえているフレーム
    fn frame(r: &mut Run, now: f64, t: f64, fresh: &[Played]) -> Vec<(u8, f64, f64)> {
        r.follow(now, (t * 1e7).round() as i64);
        r.hear(fresh).into_iter().map(|(t, to)| { let (_, a) = r.place(t.from); (t.key, a, a + to - t.from) }).collect()
    }

    /// 届いた時刻から、曲の位置を求める。始める少し前の音は頭に、もっと前の音は入れない
    #[test]
    fn notes_land_where_they_were_heard() {
        let mut r = run(None);
        (r.lin, r.seen) = (1.9, 0);
        assert!(frame(&mut r, 1.99, 0.09, &[on(-0.41, 50, 1), on(0.04, 60, 2), on(0.08, 62, 3)]).is_empty());
        assert_eq!(r.held.iter().map(|t| (t.note, t.from)).collect::<Vec<_>>(), [(2, 2.0), (3, 2.0)]);
        // 前の音を離したことは、気にしない
        assert!(frame(&mut r, 2.1, 0.2, &[off(0.18, 50, 1)]).is_empty());
        let v = frame(&mut r, 2.6, 0.7, &[off(0.6, 60, 2), on(0.65, 64, 4), off(0.69, 64, 4), played(0.67, What::Cc { cc: 64, value: 127 }, 0)]);
        assert_eq!(v.iter().map(|t| t.0).collect::<Vec<_>>(), [60, 64]);
        near(v[0].2, 2.5);
        near(v[1].1, 2.55);
        near(v[1].2, 2.59);
        near(r.place(r.moves["cc64"][0].0).1, 2.57);
        // ほかのトラックで鳴らしたもの
        let other = Played { to: Some(("u".into(), 9)), ..on(0.75, 70, 9) };
        frame(&mut r, 2.7, 0.8, &[other]);
        assert_eq!(r.held.iter().map(|t| t.note).collect::<Vec<_>>(), [3]);
        // 始める前に踏んだペダル
        let mut r = run(None);
        (r.lin, r.seen) = (0.0, 0);
        frame(&mut r, 1.0, 1.0, &[played(0.5, What::Cc { cc: 64, value: 127 }, 0), played(0.6, What::Bend(0.3), 0), played(0.7, What::Bend(0.0), 0)]);
        assert!(r.first["cc64"] == 127.0 && r.first["bend"] == 0.0 && r.moves.is_empty());
    }

    /// くり返しの終わりをまたいだ音は、終わりまで。終わりの直前に押して、押し続けた音は、次の回の頭から
    #[test]
    fn a_loop_cuts_the_held_notes() {
        let mut r = run(Some((2.0, 4.0)));
        assert!(frame(&mut r, 3.5, 1.5, &[on(1.49, 60, 1)]).is_empty());
        // 1.97 秒 = 曲の 3.97 秒（終わりの 0.03 秒前）、2.005 秒 = 2 回目の 2.005 秒
        let v = frame(&mut r, 2.01, 2.01, &[on(1.97, 62, 2), on(2.005, 64, 3)]);
        assert!(v.len() == 1 && v[0].0 == 60 && r.place(r.lin).0 == 1);
        near(v[0].1, 3.49);
        near(v[0].2, 4.0);
        let v = frame(&mut r, 2.2, 2.2, &[off(2.19, 62, 2), off(2.2, 64, 3)]);
        assert_eq!((v[0].0, v[0].1), (62, 2.0));
        near(v[0].2, 2.19);
        near(v[1].1, 2.005);
        // つなげて弾いた最後の 16 分音符は、頭の音にしない（離すのが、頭の音より少しあと）
        let mut s = run(Some((2.0, 4.0)));
        frame(&mut s, 3.8, 1.8, &[]);
        let v = frame(&mut s, 2.1, 2.1, &[on(1.885, 59, 7), on(2.0, 60, 8), off(2.015, 59, 7)]);
        assert_eq!((v.len(), v[0].0), (1, 59));
        near(v[0].1, 3.885);
        near(v[0].2, 4.0);
        // 終わりの直前の、短い音（またがない）は、そのまま
        frame(&mut r, 3.95, 3.95, &[on(3.94, 65, 4)]);
        let v = frame(&mut r, 2.0, 4.0, &[off(3.98, 65, 4)]);
        near(v[0].1, 3.94);
        near(v[0].2, 3.98);
        // 位置が、終わりを少し越えて返ることがある
        frame(&mut r, 4.003, 6.003, &[on(6.002, 66, 5)]);
        near(r.place(r.held[0].from).1, 2.002);
        assert_eq!(r.place(r.lin).0, 3);
    }

    /// 窓をしまっていて、何周も描かれなかったあとでも、弾いた所に入る
    #[test]
    fn many_loops_in_one_frame() {
        let mut r = run(Some((2.0, 3.0)));
        frame(&mut r, 2.1, 0.1, &[]);
        let v = frame(&mut r, 2.4, 3.4, &[on(0.5, 60, 1), off(0.7, 60, 1), on(1.25, 61, 2), off(1.5, 61, 2), on(1.8, 62, 3), off(2.6, 62, 3), on(3.3, 63, 4)]);
        let want = [(60, 2.5, 2.7), (61, 2.25, 2.5), (62, 2.8, 3.0)];
        assert_eq!(v.len(), 3);
        v.iter().zip(want).for_each(|(v, w)| {
            assert_eq!(v.0, w.0);
            near(v.1, w.1);
            near(v.2, w.2);
        });
        assert_eq!((r.place(r.lin).0, r.held.len()), (3, 1));
        near(r.place(r.held[0].from).1, 2.3);
    }

    /// どのテンポでも、くり返しの頭を少し早く押した音は、範囲の頭に入る（範囲の外に、はみ出さない）
    #[test]
    fn early_heads_stay_inside_the_loop() {
        for bpm in [60.0, 97.0, 113.7, 120.0, 133.0, 150.5, 173.2, 210.0] {
            let mut song = Song::default();
            song.tempo[0].bpm = bpm;
            let map = Arc::new(TimeMap::new(&song.tempo, &song.meter));
            for (a, b) in [(0, 4), (4, 8), (3, 5), (12, 20)] {
                let (a, b) = (a * TICKS, b * TICKS);
                let (x, y) = (map.secs(a as f64), map.secs(b as f64));
                let mut r = Run { start: x, from: x, beat: 60.0 / bpm, lin: x, map: map.clone(), ..run(Some((x, y))) };
                for k in 1..12 {
                    // k 回目の終わりの 0.03 秒前に押して、戻ってから離す
                    let end = x + (y - x) * k as f64;
                    let t = |s: f64| ((s - x) * 1e7).round() as i64;
                    let p = |s: f64, what| Played { at: t(s), what, to: Some(("t".into(), k)) };
                    r.follow(y - 0.01, t(end - 0.01));
                    assert!(r.hear(&[p(end - 0.03, What::On { key: 60, vel: 90 })]).is_empty());
                    r.follow(x + 0.2, t(end + 0.2));
                    let v = r.hear(&[p(end + 0.15, What::Off { key: 60 })]);
                    let from = r.place(v[0].0.from).1;
                    assert_eq!((map.tick(from).round() as Tick, r.place(v[0].0.from).0), (a, k), "{bpm} {a}..{b}");
                    assert!((v[0].1 - v[0].0.from - 0.15).abs() < 1e-6);
                }
            }
        }
    }

    /// クリップの頭より前に踏んだペダルは、頭から効く
    #[test]
    fn a_pedal_before_the_clip_counts() {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        let map = cx.doc.map();
        // 2 小節目（2 秒）の 0.05 秒前に踏んで、頭で弾く
        let mut r = Run { track: t.clone(), start: 0.0, from: 0.0, lin: 0.0, ..run(None) };
        let mine = |p: Played| Played { to: p.to.map(|x| (t.clone(), x.1)), ..p };
        r.follow(4.0, 40_000_000);
        let v = r.hear(&[played(0.5, What::Cc { cc: 1, value: 0 }, 0), played(1.95, What::Cc { cc: 64, value: 127 }, 0), on(2.0, 60, 1), off(2.4, 60, 1), played(2.5, What::Cc { cc: 64, value: 0 }, 0)].map(mine));
        r.put(&mut cx, &map, v);
        r.keep_moves(&mut cx, &map);
        let song = cx.doc.song().clone();
        let c = &song.track(&t).unwrap().clips[0];
        let n = c.as_notes().unwrap();
        assert_eq!((c.at, n.controls["cc64"].iter().map(|p| (p.at, p.value)).collect::<Vec<_>>()), (TICKS * 4, vec![(0, 127.0), (TICKS, 0.0)]));
        assert!(!n.controls.contains_key("cc1"));
    }

    /// 前からあるクリップの曲線は、その中で動かさなければ変わらない。くり返しながら録ったときのペダルは、音符を弾いた回のもの
    #[test]
    fn heads_come_from_what_was_heard() {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        doc.new_clip(&t, TICKS * 8, TICKS * 4);
        let clip = doc.open.clone().unwrap();
        let line = vec![Point { at: 0, value: 10.0, shape: Shape::Line }, Point { at: TICKS * 4 - 1, value: 120.0, shape: Shape::Line }];
        doc.apply(Op::SetControl { clip: clip.clone(), control: "cc1".into(), points: line.clone() });
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        let map = cx.doc.map();
        let mine = |p: Played| Played { to: p.to.map(|x| (t.clone(), x.1)), ..p };
        // 1 小節目でホイールを動かして、3 小節目（4 秒）のクリップに弾く
        let mut r = Run { track: t.clone(), start: 0.0, from: 0.0, lin: 0.0, ..run(None) };
        r.follow(6.0, 60_000_000);
        let v = r.hear(&[played(0.5, What::Cc { cc: 1, value: 40 }, 0), on(4.5, 60, 1), off(5.0, 60, 1)].map(mine));
        r.put(&mut cx, &map, v);
        r.keep_moves(&mut cx, &map);
        assert_eq!(cx.doc.song().clip(&clip).unwrap().as_notes().unwrap().controls["cc1"].to_vec(), line);
        // 0〜8 拍（0〜4 秒）のくり返し。1 回目は、2 小節目の頭（2 秒）の前から踏んで弾き、2 回目は、その前で踏んで離す
        let mut r = Run { track: t.clone(), start: 0.0, from: 0.0, lin: 0.0, ..run(Some((0.0, 4.0))) };
        r.follow(3.5, 75_000_000);
        let pedal = |at: f64, value: u8| played(at, What::Cc { cc: 64, value }, 0);
        let v = r.hear(&[pedal(1.9, 127), on(2.0, 62, 2), off(2.5, 62, 2), pedal(3.0, 0), pedal(5.0, 127), pedal(5.5, 0)].map(mine));
        r.put(&mut cx, &map, v);
        r.keep_moves(&mut cx, &map);
        let song = cx.doc.song().clone();
        let c = song.track(&t).unwrap().clips.iter().find(|c| c.at == TICKS * 4).unwrap();
        let got: Vec<(Tick, f64)> = c.as_notes().unwrap().controls["cc64"].iter().map(|p| (p.at, p.value)).collect();
        assert_eq!(got, [(0, 127.0), (TICKS * 2, 0.0)]);
    }

    /// 踏んだままのペダルは、クリップの終わりで離す
    #[test]
    fn a_held_pedal_is_let_go() {
        let mut doc = Doc::new(Song::default(), None);
        let t = doc.add_track(Track { source: Source::Synth { preset: "organ".into(), values: Default::default() }, ..Default::default() }).unwrap();
        let player = Player::new(doc.song(), None, 0.5, Ahead::Normal, true);
        let mut cx = Cx::new(doc, player);
        let map = cx.doc.map();
        let mut r = Run { track: t.clone(), start: 0.0, from: 0.0, lin: 0.0, first: [("cc64".to_string(), 127.0), ("cc1".to_string(), 0.0)].into(), ..run(None) };
        let mine = |p: Played| Played { to: p.to.map(|x| (t.clone(), x.1)), ..p };
        r.follow(1.0, 10_000_000);
        let v = r.hear(&[on(0.5, 60, 1), played(0.6, What::Bend(-0.5), 0), off(0.9, 60, 1), played(0.7, What::Cc { cc: 11, value: 30 }, 0)].map(mine));
        r.put(&mut cx, &map, v);
        r.keep_moves(&mut cx, &map);
        let song = cx.doc.song().clone();
        let n = song.track(&t).unwrap().clips[0].as_notes().unwrap();
        let got = |k: &str| n.controls.get(k).map(|p| p.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>()).unwrap_or_default();
        let end = n.len - 1;
        assert_eq!((got("cc64"), got("cc1")), (vec![(0, 127.0), (end, 0.0)], vec![]));
        assert!(got("bend").last() == Some(&(end, 0.0)) && got("cc11").len() == 1);
        assert_eq!(cx.doc.editor.depth(), 2, "音符と一緒の 1 段");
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
        // 試しに鳴らしている音も、進めるときに切らない
        cx.touch_for(&t, 40, 90, 20.0);
        send(&mut cx, vec![on(0.0, 60, 1), on(0.0, 64, 2)]);
        send(&mut cx, vec![off(0.0, 60, 1)]);
        send(&mut cx, vec![on(0.0, 67, 3), off(0.0, 64, 2), off(0.0, 67, 3)]);
        // 踏み込みを細かく送るペダルでも、休符は 1 つ
        for v in [[30, 70], [100, 127], [90, 0]] {
            send(&mut cx, v.map(|value| played(0.0, What::Cc { cc: 64, value }, 0)).into());
        }
        send(&mut cx, vec![on(0.0, 72, 4), off(0.0, 72, 4)]);
        for i in 0..2 {
            send(&mut cx, vec![on(0.0, 50 + i, 5), off(0.0, 50 + i, 5)]);
        }
        let list = |cx: &Cx| cx.doc.song().clip(&clip).unwrap().as_notes().unwrap().list.iter().map(|n| (n.at / (TICKS / 2), n.key)).collect::<Vec<_>>();
        assert_eq!(list(&cx), [(4, 60), (4, 64), (4, 67), (6, 72), (7, 50), (8, 51)]);
        assert_eq!((cx.view.cursor as Tick, cx.doc.song().clip(&clip).unwrap().as_notes().unwrap().len), (TICKS * 4 + TICKS / 2 * 9, TICKS * 8));
        assert!(cx.view.touch.is_some() && cx.view.nudged == Some(cx.view.cursor));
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
                let what = if sent == 0 { What::On { key, vel: 90 } } else { What::Off { key } };
                let p = Played { at: ticks(), what, to: Some((t.clone(), key as u32)) };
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
        // 途中でほかの編集をしたり、取り消したりしたら、そのあとの音は別の段になる（前の段に混ざらない）
        rec.start(&mut cx, &t, lead);
        let note = |rec: &mut MidiRec, cx: &mut Cx, key: u8| {
            for down in [true, false] {
                let t0 = Instant::now();
                while t0.elapsed() < Duration::from_millis(120) {
                    std::thread::sleep(Duration::from_millis(5));
                    cx.tick();
                    cx.view.midi.fresh.clear();
                    rec.tick(cx);
                }
                let what = if down { What::On { key, vel: 90 } } else { What::Off { key } };
                cx.view.midi.fresh = vec![Played { at: ticks(), what, to: Some((t.clone(), key as u32)) }];
                rec.tick(cx);
                cx.view.midi.fresh.clear();
            }
        };
        let depth = cx.doc.editor.depth();
        note(&mut rec, &mut cx, 60);
        note(&mut rec, &mut cx, 62);
        assert_eq!(cx.doc.editor.depth(), depth + 1);
        cx.doc.add_track(Track::default()).unwrap();
        note(&mut rec, &mut cx, 64);
        assert_eq!(cx.doc.editor.depth(), depth + 3);
        // 録っている間は、再生位置を動かせない
        assert!(cx.taping());
        cx.seek(0.0);
        assert!(cx.player.position().unwrap() > 48000.0);
        rec.stop(&mut cx);
        let count = |cx: &Cx| cx.doc.song().track(&t).unwrap().clips.first().map_or(0, |c| c.as_notes().unwrap().list.len());
        assert_eq!((count(&cx), cx.doc.song().tracks.len()), (3, 2));
        (0..3).for_each(|_| _ = cx.doc.undo(false));
        assert_eq!((count(&cx), cx.doc.song().tracks.len()), (0, 1));
        // 何も弾かずに止めても、何も残らない
        rec.start(&mut cx, &t, Lead { bars: 1, song: false });
        cx.tick();
        rec.tick(&mut cx);
        rec.stop(&mut cx);
        assert!(cx.doc.song().track(&t).unwrap().clips.is_empty());
    }
}

//! クリップの速度: 長さ・素材の時刻の対応・後ろのクリップ・リンク (J カット・L カットの音声も)・分割・キーフレーム・元に戻す・保存形式

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

struct T {
    ed: Editor,
    s: String,
    v1: String,
    v2: String,
}

fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    T { ed, s, v1, v2 }
}

fn add(t: &mut T, track: &str, start: i64, src_in: i64, dur: i64, link: Option<&str>) -> String {
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: track.into(), source: text, start: r(start), source_in: r(src_in), duration: r(dur), link: link.map(String::from) }).unwrap().created[0].clone()
}

fn clip(t: &T, id: &str) -> Clip {
    let s = t.ed.project.sequence(&t.s).unwrap();
    let (ti, ci) = s.find_clip(id).unwrap();
    s.tracks[ti].clips[ci].clone()
}

fn speed(t: &mut T, ids: &[&str], sp: Rational, ripple: bool) -> Result<(), command::CommandError> {
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: ids.iter().map(|x| x.to_string()).collect(), speed: sp, change_pitch: false, ripple, keep_duration: false, linked: true }).map(|_| ())
}

/// 速度を変えると、素材の中で使う範囲はそのままでタイムライン上の長さが変わる。素材の時刻は 頭 + 経過 × 速度
#[test]
fn speed_changes_length_and_mapping() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 10, 4, 10, None);
    speed(&mut t, &[&a], r(2), false).unwrap();
    let c = clip(&t, &a);
    assert_eq!((c.start, c.source_in, c.duration, c.source_duration()), (r(10), r(4), r(5), r(10)));
    assert_eq!(c.local_time(r(12)), r(8));
    assert_eq!(c.timeline_time(r(8)), r(12));
    assert!((c.local_time_f64(12.5) - 9.0).abs() < 1e-12);
    // 1/3 倍: 30 秒（フレームに丸める）。戻すと元の長さ
    speed(&mut t, &[&a], Rational::new(1, 3), false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(30));
    speed(&mut t, &[&a], Rational::ONE, false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(10));
    // 範囲の外は断る
    assert!(speed(&mut t, &[&a], Rational::new(1, 20), false).is_err());
    assert!(speed(&mut t, &[&a], r(11), false).is_err());
}

/// 後ろのクリップ: ずらさないときはその手前までで切り、ずらすときは長さの差だけずらす（短くなれば詰める）
#[test]
fn following_clips() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 0, 0, 10, None);
    let b = add(&mut t, &v1, 12, 0, 5, None);
    speed(&mut t, &[&a], Rational::new(1, 2), false).unwrap();
    assert_eq!(clip(&t, &a).duration, r(12));
    assert_eq!(clip(&t, &b).start, r(12));
    assert!(t.ed.undo());
    speed(&mut t, &[&a], Rational::new(1, 2), true).unwrap();
    assert_eq!(clip(&t, &a).duration, r(20));
    assert_eq!(clip(&t, &b).start, r(22));
    // 速くすると詰める
    speed(&mut t, &[&a], r(2), true).unwrap();
    assert_eq!(clip(&t, &a).duration, r(5));
    assert_eq!(clip(&t, &b).start, r(7));
    // 元に戻すと元通り
    assert!(t.ed.undo());
    assert!(t.ed.undo());
    assert_eq!((clip(&t, &a).duration, clip(&t, &a).speed, clip(&t, &b).start), (r(10), Rational::ONE, r(12)));
}

/// リンクしたクリップ（ほかのトラック）もまとめて同じ速度になり、ずらすときはそれぞれのトラックで
#[test]
fn linked_clips_follow() {
    let mut t = setup();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = add(&mut t, &v1, 0, 0, 10, Some("L"));
    let b = add(&mut t, &v2, 0, 0, 10, Some("L"));
    let n = add(&mut t, &v2, 10, 0, 4, None);
    speed(&mut t, &[&a, &b], Rational::new(1, 2), true).unwrap();
    for id in [&a, &b] {
        assert_eq!((clip(&t, id).duration, clip(&t, id).speed), (r(20), Rational::new(1, 2)));
    }
    assert_eq!(clip(&t, &n).start, r(20));
}

/// 分割: 右側の頭は分割位置の素材の時刻。キーフレームの値は分割の前後で同じ
#[test]
fn split_with_speed_keeps_values() {
    let mut t = setup();
    let st = SequenceSettings { edit_extended: true, ..t.ed.project.sequence(&t.s).unwrap().settings.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: None }).unwrap();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 10, 0, 10, None);
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: a.clone(), param: Param::Opacity, keyframes: vec![Keyframe::new(r(0), 0.0), Keyframe::new(r(10), 1.0)] }).unwrap();
    speed(&mut t, &[&a], r(2), false).unwrap();
    let sample = |t: &T| -> Vec<f64> {
        let s = t.ed.project.sequence(&t.s).unwrap();
        (0..50)
            .map(|i| {
                let tt = Rational::new(100 + i, 10);
                let c = s.tracks.iter().flat_map(|x| x.clips.iter()).find(|c| c.start <= tt && tt < c.end()).unwrap();
                c.value_at(Param::Opacity, c.local_time(tt).as_f64())
            })
            .collect()
    };
    let before = sample(&t);
    // 2 倍速: タイムラインの 12.5 秒 = 素材の 5 秒 = 不透明度 0.5
    assert!((before[25] - 0.5).abs() < 1e-9);
    let right = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: a.clone(), at: Rational::new(25, 2) }).unwrap().created[0].clone();
    let rc = clip(&t, &right);
    assert_eq!((rc.start, rc.source_in, rc.duration, rc.speed), (Rational::new(25, 2), r(5), Rational::new(5, 2), r(2)));
    assert_eq!(clip(&t, &a).source_end(), r(5));
    // キーフレームはそれぞれの範囲（素材の 0〜5 / 5〜10）
    assert_eq!(clip(&t, &a).keyframes[&Param::Opacity].last().unwrap().time, r(5));
    assert_eq!(rc.keyframes[&Param::Opacity][0].time, r(5));
    for (x, y) in before.iter().zip(sample(&t)) {
        assert!((x - y).abs() < 1e-9);
    }
}

/// 長さを変えずに速度だけ変える（置いたクリップに速度を付けるとき）。保存形式: 等倍は書かない
#[test]
fn keep_duration_and_format() {
    let mut t = setup();
    let v1 = t.v1.clone();
    let a = add(&mut t, &v1, 0, 0, 10, None);
    let j = serde_json::to_value(clip(&t, &a)).unwrap();
    assert!(j.get("speed").is_none() && j.get("change_pitch").is_none());
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], speed: Rational::new(3, 2), change_pitch: true, ripple: false, keep_duration: true, linked: true }).unwrap();
    let c = clip(&t, &a);
    assert_eq!((c.duration, c.source_duration(), c.change_pitch), (r(10), r(15), true));
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    let j = serde_json::to_value(&c).unwrap();
    assert_eq!(j["speed"], serde_json::json!("3/2"));
}

/// 映像と音声のトラックに、素材の同じ時刻から（中身がタイムラインの時刻と同じ）クリップを置く
struct Av {
    t: T,
    a1: String,
    media: ClipSource,
}

impl Av {
    fn new() -> Av {
        let mut t = setup();
        let a1 = t.ed.apply(Command::AddTrack { timeline_id: t.s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(100), video: None, audio: vec![] };
        let m = t.ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        Av { t, a1, media: ClipSource::Media { media_id: m, stream_index: None } }
    }

    fn put(&mut self, audio: bool, from: Rational, to: Rational, link: Option<&str>) -> String {
        let track_id = if audio { self.a1.clone() } else { self.t.v1.clone() };
        let cmd = Command::AddClip { timeline_id: self.t.s.clone(), track_id, source: self.media.clone(), start: from, source_in: from, duration: to - from, link: link.map(String::from) };
        self.t.ed.apply(cmd).unwrap().created[0].clone()
    }

    fn at(&mut self, audio: bool, from: i64, to: i64, link: &str) -> String {
        self.put(audio, r(from), r(to), Some(link))
    }

    fn speed(&mut self, ids: &[&String], sp: Rational, ripple: bool, linked: bool) {
        let clip_ids = ids.iter().map(|x| x.to_string()).collect();
        self.t.ed.apply(Command::SetClipSpeed { timeline_id: self.t.s.clone(), clip_ids, speed: sp, change_pitch: false, ripple, keep_duration: false, linked }).unwrap();
    }

    fn spans(&self, audio: bool) -> Vec<(f64, f64)> {
        let id = if audio { &self.a1 } else { &self.t.v1 };
        self.t.ed.project.sequence(&self.t.s).unwrap().track(id).unwrap().clips.iter().map(|c| (c.start.as_f64(), c.end().as_f64())).collect()
    }

    /// リンクした映像と音声の中身が、タイムラインのどの時刻でも同じ
    fn synced(&self, v: &str, a: &str) {
        let (v, a) = (clip(&self.t, v), clip(&self.t, a));
        assert_eq!(v.speed, a.speed);
        for at in [v.start, v.end(), a.start] {
            assert_eq!(v.local_time(at), a.local_time(at), "{:?} {:?}", (v.start, v.source_in), (a.start, a.source_in));
        }
    }
}

/// 頭のずれたリンクの音声（J カット・映像より遅く始まる音声）: 速度を変えても、戻しても、映像とずれない。映像の頭は動かない
#[test]
fn offset_audio_stays_in_sync() {
    for (from, to) in [(8, 20), (12, 20), (8, 23), (10, 17)] {
        let mut t = Av::new();
        let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, from, to, "L"));
        let before = t.t.ed.project.clone();
        for sp in [r(2), Rational::new(3, 2), Rational::new(100, 37)] {
            // どちらを選んで変えても同じ
            t.speed(&[&a, &v], sp, false, true);
            t.synced(&v, &a);
            assert_eq!((clip(&t.t, &v).start, clip(&t.t, &v).source_in), (r(10), r(10)), "{sp:?}");
        }
        t.speed(&[&v, &a], Rational::new(100, 100), false, true);
        t.synced(&v, &a);
        assert!((clip(&t.t, &a).start.as_f64() - from as f64).abs() < 0.05 && (clip(&t.t, &a).end().as_f64() - to as f64).abs() < 0.05);
        assert!(t.t.ed.undo() && t.t.ed.undo() && t.t.ed.undo() && t.t.ed.undo());
        assert_eq!(t.t.ed.project, before);
        // 割り切れる速度なら、戻すとまったく同じ
        t.speed(&[&v, &a], r(2), false, true);
        t.speed(&[&v, &a], r(1), false, true);
        assert_eq!(t.t.ed.project, before);
    }
    // 2 倍: 2 秒早く始まる音声は、1 秒早く始まる
    let mut t = Av::new();
    let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, 8, 20, "L"));
    t.speed(&[&v, &a], r(2), false, true);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(10.0, 15.0)], vec![(9.0, 15.0)]));
    // ゆっくりにして前のクリップに当たる所は切る（映像とは合ったまま）。後ろのクリップの手前までは今までどおり
    let mut t = Av::new();
    let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, 8, 20, "L"));
    t.put(true, r(0), r(7), None);
    t.put(true, r(27), r(30), None);
    t.speed(&[&v, &a], Rational::new(1, 2), false, true);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(10.0, 30.0)], vec![(0.0, 7.0), (7.0, 27.0), (27.0, 30.0)]));
    t.synced(&v, &a);
}

/// 後ろのクリップをずらす: J カット・L カットの続く並びでも、後ろの組がずれない。リンクを使わないなら、変えたクリップのトラックだけ
#[test]
fn ripple_keeps_later_pairs_in_sync() {
    let mut t = Av::new();
    // 音声の切れ目は、映像より 1 秒早い（J カット）・2 秒遅い（L カット）
    let v = [(0, 10, "a"), (10, 20, "b"), (20, 32, "c"), (32, 40, "d")].map(|(x, y, l)| t.at(false, x, y, l));
    let a = [(0, 9, "a"), (9, 22, "b"), (22, 32, "c"), (32, 40, "d")].map(|(x, y, l)| t.at(true, x, y, l));
    for sp in [r(2), Rational::new(1, 2), Rational::new(7, 5)] {
        for i in 0..4 {
            t.speed(&[&v[i], &a[i]], sp, true, true);
            for (v, a) in v.iter().zip(&a) {
                t.synced(v, a);
            }
            assert!(t.spans(false).windows(2).all(|w| w[0].1 == w[1].0), "映像に隙間ができない: {:?}", t.spans(false));
            t.t.ed.undo();
        }
        // 全部まとめて変えると、音声にも隙間ができない
        let all: Vec<&String> = v.iter().chain(&a).collect();
        t.speed(&all, sp, true, true);
        for (v, a) in v.iter().zip(&a) {
            t.synced(v, a);
        }
        for audio in [false, true] {
            assert!(t.spans(audio).windows(2).all(|w| w[0].1 == w[1].0), "{sp:?} {:?}", t.spans(audio));
        }
        t.t.ed.undo();
    }
    // 音声のない映像だけを変えても、後ろのリンクした音声は一緒にずれる（リンクを使わないならそのまま）
    let mut t = Av::new();
    let x = t.put(false, r(0), r(10), None);
    let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, 9, 20, "L"));
    t.speed(&[&x], r(2), true, true);
    t.synced(&v, &a);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(0.0, 5.0), (5.0, 15.0)], vec![(4.0, 15.0)]));
    t.t.ed.undo();
    t.speed(&[&x], r(2), true, false);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(0.0, 5.0), (5.0, 15.0)], vec![(9.0, 20.0)]));
}

/// わざとずらした音声（中身がずれているもの）は、中身のずれを保つ。離れた所にあるもの・前から速度の違うものは、頭を動かさない
#[test]
fn moved_audio_keeps_its_offset() {
    let mut t = Av::new();
    let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, 10, 20, "L"));
    let slide = |t: &mut Av, id: &str, to: Rational| {
        let q = t.t.ed.project.sequence_mut(&t.t.s.clone()).unwrap();
        let (i, j) = q.find_clip(id).unwrap();
        q.tracks[i].clips[j].start = to;
    };
    // 音声を 0.5 秒後ろへ: 中身は 0.5 秒遅れ
    slide(&mut t, &a, Rational::new(21, 2));
    t.speed(&[&v, &a], r(2), false, true);
    let (cv, ca) = (clip(&t.t, &v), clip(&t.t, &a));
    assert_eq!((ca.start, cv.local_time(r(12)) - ca.local_time(r(12))), (Rational::new(41, 4), Rational::new(1, 2)));
    t.t.ed.undo();
    slide(&mut t, &a, r(40));
    t.speed(&[&v, &a], r(2), false, true);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(10.0, 15.0)], vec![(40.0, 45.0)]));
    // 前から速度の違うもの
    let mut t = Av::new();
    let (v, a) = (t.at(false, 10, 20, "L"), t.at(true, 8, 20, "L"));
    t.speed(&[&a], r(3), false, true);
    t.speed(&[&v, &a], r(2), false, true);
    assert_eq!((t.spans(false), t.spans(true)), (vec![(10.0, 15.0)], vec![(8.0, 14.0)]));
}

/// いろいろな並びで、速度を変えても重ならず、一緒に変えた映像と音声・後ろの組がずれない
#[test]
fn speed_never_overlaps_or_drifts() {
    let mut seed = 11u64;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as i64 % n as i64
    };
    let f = |n: i64| Rational::from_frames(n, r(60));
    for case in 0..400 {
        let mut t = Av::new();
        let (mut at, mut heard, mut pairs) = (rnd(3) * 20 + 30, 0i64, Vec::new());
        for i in 0..5 {
            let end = at + 40 + rnd(200);
            let (a, b) = ((at - 20 + rnd(40)).max(heard), end - 14 + rnd(28));
            let link = format!("l{i}");
            pairs.push((t.put(false, f(at), f(end), Some(&link)), t.put(true, f(a), f(b), Some(&link))));
            heard = b;
            at = end + if rnd(4) == 0 { 25 } else { 0 };
        }
        let picked: Vec<bool> = pairs.iter().map(|_| rnd(3) > 0).collect();
        let sel: Vec<&String> = pairs.iter().zip(&picked).filter(|p| *p.1).flat_map(|p| [&p.0.0, &p.0.1]).collect();
        let (sp, ripple) = (Rational::new(20 + rnd(300), 100), rnd(2) == 0);
        t.speed(&sel, sp, ripple, true);
        for ((v, a), picked) in pairs.iter().zip(&picked) {
            t.synced(v, a);
            assert_eq!(clip(&t.t, v).speed == sp, *picked || sp == Rational::ONE);
            assert!(clip(&t.t, a).source_in >= Rational::ZERO);
        }
        for track in &t.t.ed.project.sequence(&t.t.s).unwrap().tracks {
            assert!(track.clips.windows(2).all(|w| w[0].end() <= w[1].start), "{case}: {:?}", t.spans(true));
            assert!(track.clips.iter().all(|c| c.start == f(c.start.to_frames_round(r(60))) && c.end() == f(c.end().to_frames_round(r(60)))), "{case}: 端はフレームの区切り");
        }
    }
}

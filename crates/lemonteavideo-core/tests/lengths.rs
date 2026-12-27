//! クリップの長さを値で決める（`Command::SetClipDuration`・`lengths::plan`）: 後ろのクリップの扱い 3 通り、素材の終わり、
//! 一緒に変わる音声、マルチカメラのカット、逆再生、足す・引く、ロック、トランジションとトラックのエフェクト、速度を変えて合わせる

use lemonteavideo_core::command::{Command, Editor, TransitionEdge};
use lemonteavideo_core::keyframe::Param;
use lemonteavideo_core::lengths::{self, LengthBy, LengthFollow, LengthPlan, LengthStop};
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

struct T {
    ed: Editor,
    s: String,
    v: [String; 2],
    a: [String; 2],
    /// 20 秒の素材・いくらでも伸ばせる文字
    media: ClipSource,
    text: ClipSource,
}

/// (頭, 終わり) の並び
type Spans = Vec<(f64, f64)>;

impl T {
    fn new() -> T {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let mut track = |kind: TrackKind, name: &str| ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: name.into() }).unwrap().created[0].clone();
        let v = [track(TrackKind::Video, "V1"), track(TrackKind::Video, "V2")];
        let a = [track(TrackKind::Audio, "A1"), track(TrackKind::Audio, "A2")];
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(20), video: None, audio: vec![] };
        let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        T { ed, s, v, a, media: ClipSource::Media { media_id: m, stream_index: None }, text: ClipSource::Text { text: "a".into(), style: TextStyle::default() } }
    }

    fn put(&mut self, track: &str, source: ClipSource, start: Rational, source_in: Rational, dur: Rational, link: Option<&str>) -> String {
        let cmd = Command::AddClip { timeline_id: self.s.clone(), track_id: track.into(), source, start, source_in, duration: dur, link: link.map(String::from) };
        self.ed.apply(cmd).unwrap().created[0].clone()
    }

    /// 文字のクリップ（素材の限りなし）を [頭, 終わり) に
    fn text(&mut self, track: &str, from: i64, to: i64) -> String {
        let text = self.text.clone();
        self.put(track, text, r(from), r(0), r(to - from), None)
    }

    /// 素材のクリップを [頭, 終わり) に。素材の同じ時刻から（中身がタイムラインの時刻と同じ）
    fn synced(&mut self, track: &str, from: i64, to: i64, link: Option<&str>) -> String {
        let m = self.media.clone();
        self.put(track, m, r(from), r(from), r(to - from), link)
    }

    fn clip(&self, id: &str) -> Clip {
        let q = self.ed.project.sequence(&self.s).unwrap();
        let (t, c) = q.find_clip(id).unwrap();
        q.tracks[t].clips[c].clone()
    }

    fn spans(&self, track: &str) -> Spans {
        self.ed.project.sequence(&self.s).unwrap().track(track).unwrap().clips.iter().map(|c| (c.start.as_f64(), c.end().as_f64())).collect()
    }

    fn plan(&self, ids: &[&String], by: LengthBy, follow: LengthFollow) -> LengthPlan {
        let ids: Vec<String> = ids.iter().map(|x| x.to_string()).collect();
        lengths::plan(&self.ed.project, &self.s, &ids, by, follow, true, false).unwrap()
    }

    /// 速度を変えて、長さを `by` に。見込みと、実際に変わった長さ・速度が同じことも確かめる
    fn fit(&mut self, ids: &[&String], by: LengthBy, follow: LengthFollow) -> LengthPlan {
        let clip_ids: Vec<String> = ids.iter().map(|x| x.to_string()).collect();
        let plan = lengths::plan(&self.ed.project, &self.s, &clip_ids, by, follow, true, true).unwrap();
        let (duration, relative) = match by {
            LengthBy::To(v) => (v, false),
            LengthBy::Add(v) => (v, true),
        };
        self.ed.apply(Command::SetClipDuration { timeline_id: self.s.clone(), clip_ids, duration, relative, follow: Some(follow), linked: true, fit_speed: true }).unwrap();
        for t in &plan.targets {
            let c = self.clip(&t.clip_id);
            assert_eq!((c.duration, c.speed), (t.after, t.speed.map_or(Rational::ONE, |s| s.1)));
        }
        let s = self.ed.project.sequence(&self.s).unwrap();
        assert_eq!(self.ed.project.sequence_duration(s), plan.total.1);
        plan
    }

    /// 長さを `by` に。見込み（`plan`）の長さと、実際に変わった長さが同じことも確かめる
    fn set(&mut self, ids: &[&String], by: LengthBy, follow: LengthFollow) -> LengthPlan {
        let plan = self.plan(ids, by, follow);
        let (duration, relative) = match by {
            LengthBy::To(v) => (v, false),
            LengthBy::Add(v) => (v, true),
        };
        let clip_ids = ids.iter().map(|x| x.to_string()).collect();
        self.ed.apply(Command::SetClipDuration { timeline_id: self.s.clone(), clip_ids, duration, relative, follow: Some(follow), linked: true, fit_speed: false }).unwrap();
        for t in &plan.targets {
            assert_eq!(self.clip(&t.clip_id).duration, t.after);
        }
        let s = self.ed.project.sequence(&self.s).unwrap();
        assert_eq!(self.ed.project.sequence_duration(s), plan.total.1);
        plan
    }
}

fn to(n: i64) -> LengthBy {
    LengthBy::To(r(n))
}

fn stops(p: &LengthPlan) -> Vec<Option<LengthStop>> {
    p.targets.iter().map(|t| t.stop).collect()
}

/// ずらす: どれも決めた長さになり、隙間も重なりもできない。ほかのトラックは動かない。1 回の「元に戻す」で全部戻る
#[test]
fn ripple_makes_every_clip_that_long() {
    let mut t = T::new();
    let [v1, v2] = t.v.clone();
    let ids: Vec<String> = [(0, 5), (5, 9), (9, 16)].map(|(a, b)| t.text(&v1, a, b)).to_vec();
    t.text(&v1, 16, 18);
    t.text(&v2, 6, 8);
    let sel: Vec<&String> = ids.iter().collect();
    let p = t.set(&sel, to(2), LengthFollow::Ripple);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (2.0, 4.0), (4.0, 6.0), (6.0, 8.0)]);
    assert_eq!(t.spans(&v2), [(6.0, 8.0)]);
    assert_eq!((stops(&p), p.total, p.left), (vec![None; 3], (r(18), r(8)), 0));
    t.ed.undo();
    assert_eq!(t.spans(&v1), [(0.0, 5.0), (5.0, 9.0), (9.0, 16.0), (16.0, 18.0)]);
    // 長くする: 後ろへずれる。離れているクリップの隙間はそのまま
    let p = t.set(&[&ids[0], &ids[2]], to(10), LengthFollow::Ripple);
    assert_eq!(t.spans(&v1), [(0.0, 10.0), (10.0, 14.0), (14.0, 24.0), (24.0, 26.0)]);
    assert_eq!(p.total.1, r(26));
    // もうその長さなら何も変わらず、元に戻す履歴も増えない
    let before = t.ed.project.clone();
    let p = t.set(&[&ids[0]], to(10), LengthFollow::Ripple);
    assert!(p.moves.is_empty() && stops(&p) == [None]);
    t.ed.undo();
    assert_ne!(t.ed.project, before);
    assert_eq!(t.spans(&v1)[0], (0.0, 5.0));
}

/// 動かさない: 短くすると隙間が空き、長くすると次のクリップの手前で止まる
#[test]
fn stay_keeps_the_later_clips() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let (a, b) = (t.text(&v1, 0, 5), t.text(&v1, 6, 9));
    t.set(&[&a, &b], to(2), LengthFollow::Stay);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (6.0, 8.0)]);
    let p = t.set(&[&a, &b], to(8), LengthFollow::Stay);
    assert_eq!(t.spans(&v1), [(0.0, 6.0), (6.0, 14.0)]);
    assert_eq!(stops(&p), [Some(LengthStop::Neighbor), None]);
}

/// 素材の終わりより長くならない（速度を変えたクリップも）。止めたフレーム・文字はいくらでも伸ばせる
#[test]
fn stops_at_the_end_of_the_footage() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let m = t.media.clone();
    let a = t.put(&v1, m.clone(), r(0), r(12), r(3), None);
    let b = t.put(&v1, m, r(3), r(0), r(4), None);
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![b.clone()], speed: r(4), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    let c = t.text(&v1, 10, 11);
    let p = t.set(&[&a, &b, &c], to(10), LengthFollow::Ripple);
    assert_eq!(p.targets.iter().map(|t| t.after).collect::<Vec<_>>(), [r(8), r(5), r(10)]);
    assert_eq!(stops(&p), [Some(LengthStop::Source), Some(LengthStop::Source), None]);
    // b は 1 秒 (4 倍速) から 5 秒に延びた分も、c がずれる: 3〜4 → 8〜13、10〜11 → 5 + 4 だけ後ろ
    assert_eq!(t.spans(&v1), [(0.0, 8.0), (8.0, 13.0), (19.0, 29.0)]);
    // 素材の終わりがフレームの途中なら、その手前のフレームまで
    let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::new(1001, 100), video: None, audio: vec![] };
    let id = t.ed.apply(Command::AddMedia { path: "y.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let v2 = t.v[1].clone();
    let d = t.put(&v2, ClipSource::Media { media_id: id, stream_index: None }, r(0), r(0), r(3), None);
    t.set(&[&d], to(60), LengthFollow::Ripple);
    assert_eq!(t.clip(&d).duration, r(10));
}

/// リンクした音声は一緒に変わり、後ろのリンクした組もずれない（音声のないカットをまたいでも・J カット・L カットでも）
#[test]
fn linked_audio_stays_in_sync() {
    let mut t = T::new();
    let ([v1, _], [a1, a2]) = (t.v.clone(), t.a.clone());
    let a = t.synced(&v1, 0, 5, Some("x"));
    let b = t.text(&v1, 5, 9);
    let c = t.synced(&v1, 9, 14, Some("y"));
    t.synced(&v1, 14, 20, Some("z"));
    // a の音は 1 秒長い（L カット）。z の音は 1 秒早く始まる（J カット）
    let ap = t.synced(&a1, 0, 6, Some("x"));
    t.synced(&a1, 9, 13, Some("y"));
    t.synced(&a1, 13, 20, Some("z"));
    // リンクのない音は、別のトラックなら動かない
    t.synced(&a2, 0, 20, None);
    // 選ぶのは映像だけでもよい
    let p = t.set(&[&a, &b, &c], to(2), LengthFollow::Ripple);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (2.0, 4.0), (4.0, 6.0), (6.0, 12.0)]);
    assert_eq!(t.spans(&a1), [(0.0, 3.0), (4.0, 5.0), (5.0, 12.0)]);
    assert_eq!((t.spans(&a2), p.left), (vec![(0.0, 20.0)], 0));
    // 動かない音声（後ろの映像との位置が変わる）は数で知らせる。境目だけを動かす・後ろがずれないなら 0
    assert_eq!(p.still, 1);
    assert_eq!(t.clip(&ap).source_in, r(0));
    t.ed.undo();
    // 長くする: 音声の素材の終わりでも、一緒に止まる
    let p = t.set(&[&c], to(30), LengthFollow::Ripple);
    assert_eq!((stops(&p), t.clip(&c).duration), (vec![Some(LengthStop::Source)], r(11)));
    assert_eq!(t.spans(&a1)[1..], [(9.0, 19.0), (19.0, 26.0)]);
    t.ed.undo();
    // 動かさない: 音声の次のクリップにも当たらない
    t.set(&[&a], to(1), LengthFollow::Stay);
    assert_eq!((t.spans(&v1)[0], t.spans(&a1)[0]), ((0.0, 1.0), (0.0, 2.0)));
    t.ed.undo();
    // 「リンク」を使わないとき: 選んだものだけ
    let cmd = Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], duration: r(2), relative: false, follow: Some(LengthFollow::Ripple), linked: false, fit_speed: false };
    t.ed.apply(cmd).unwrap();
    assert_eq!((t.spans(&v1)[1], t.spans(&a1)[0]), ((2.0, 6.0), (0.0, 6.0)));
}

/// カットをまたぐ 1 本の長い音声は、選んでいても・最初のカットとリンクしていても変えない。終わりのそろった音声は、リンクしていなくても変える
#[test]
fn long_audio_is_left_alone() {
    let mut t = T::new();
    let ([v1, _], [a1, a2]) = (t.v.clone(), t.a.clone());
    let cuts = [(0, 5), (5, 9), (9, 20)].map(|(a, b)| t.synced(&v1, a, b, (a == 0).then_some("x")));
    let long = t.synced(&a1, 0, 20, Some("x"));
    let same = t.synced(&a2, 5, 9, None);
    for follow in [LengthFollow::Ripple, LengthFollow::Stay, LengthFollow::Roll] {
        let p = t.set(&[&cuts[0], &cuts[1], &long, &same], to(3), follow);
        assert_eq!((t.spans(&a1), p.left, p.targets.len()), (vec![(0.0, 20.0)], 1, 2), "{follow:?}");
        assert_eq!(t.clip(&same).duration, r(3), "{follow:?}");
        assert_eq!((t.clip(&same).start, t.clip(&same).end()), (t.clip(&cuts[1]).start, t.clip(&cuts[1]).end()), "{follow:?}");
        assert_eq!(p.still, (follow == LengthFollow::Ripple) as usize, "{follow:?}");
        t.ed.undo();
    }
    // 音声だけを選べば、音声の長さを決める（リンクした最初のカットは変えない）
    let p = t.set(&[&long, &same], to(3), LengthFollow::Ripple);
    assert_eq!((t.clip(&long).duration, t.clip(&same).duration, p.targets.len(), p.left), (r(3), r(3), 2, 0));
    assert_eq!(t.spans(&v1), [(0.0, 5.0), (5.0, 9.0), (9.0, 20.0)]);
}

/// 境目だけを動かす: どのカットの中身もタイムラインの同じ時刻のまま（音声とずれない）。後ろの位置と全体の長さは変わらない
#[test]
fn roll_moves_only_the_cuts() {
    let mut t = T::new();
    let ([v1, _], [a1, _]) = (t.v.clone(), t.a.clone());
    let cuts = [(0, 3), (3, 8), (8, 10), (10, 20)].map(|(a, b)| t.synced(&v1, a, b, Some(["w", "x", "y", "z"][(a / 3) as usize])));
    // 2 つ目のカットだけ、音も同じ所で切ってある
    t.synced(&a1, 0, 3, Some("w"));
    t.synced(&a1, 3, 8, Some("x"));
    t.synced(&a1, 8, 20, None);
    let sel = [&cuts[0], &cuts[1], &cuts[2]];
    let same = |t: &T| {
        for id in &cuts {
            assert_eq!(t.clip(id).source_in, t.clip(id).start, "中身の時刻が変わらない");
        }
    };
    // 音の 3 つ目はリンクしていないので、2 つ目の終わりは伸ばせない（縮めるのはできる）
    let p = t.set(&sel, to(2), LengthFollow::Roll);
    same(&t);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (2.0, 4.0), (4.0, 6.0), (6.0, 20.0)]);
    assert_eq!((t.spans(&a1), stops(&p), p.total), (vec![(0.0, 2.0), (2.0, 4.0), (8.0, 20.0)], vec![None; 3], (r(20), r(20))));
    t.ed.undo();
    let p = t.set(&sel, to(6), LengthFollow::Roll);
    assert_eq!(t.spans(&v1), [(0.0, 4.0), (4.0, 8.0), (8.0, 12.0), (12.0, 20.0)]);
    assert_eq!(stops(&p), [Some(LengthStop::Neighbor); 3]);
    same(&t);
    t.ed.undo();
    // 音を選ばず・リンクも使わなければ、次のカットを 1 フレーム残す所まで（どれも同じ長さ）
    let clip_ids = sel.iter().map(|x| x.to_string()).collect();
    t.ed.apply(Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids, duration: r(60), relative: false, follow: Some(LengthFollow::Roll), linked: false, fit_speed: false }).unwrap();
    let len = Rational::from_frames((20 * 60 - 1) / 3, r(60));
    assert!(sel.iter().all(|x| t.clip(x).duration == len));
    assert_eq!((t.clip(&cuts[3]).start, t.clip(&cuts[3]).end()), (len * r(3), r(20)));
    t.ed.undo();
    // 間を空けて選ぶ: 選んでいないカットが、削られて・伸びて受け止める
    t.set(&[&cuts[0], &cuts[2]], to(4), LengthFollow::Roll);
    assert_eq!(t.spans(&v1), [(0.0, 4.0), (4.0, 8.0), (8.0, 12.0), (12.0, 20.0)]);
    same(&t);
    t.ed.undo();
    // どれも 1 秒ずつ短く
    t.set(&sel, LengthBy::Add(r(-1)), LengthFollow::Roll);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (2.0, 6.0), (6.0, 7.0), (7.0, 20.0)]);
    same(&t);
}

/// 境目だけを動かすとき、隣のクリップの素材が足りなければ、そこまで（どれも同じ長さのまま）
#[test]
fn roll_stops_when_the_neighbor_runs_out() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let m = t.media.clone();
    let a = t.put(&v1, m.clone(), r(0), r(0), r(5), None);
    let b = t.put(&v1, m, r(5), r(2), r(5), None);
    // b の頭は 2 秒ぶんしか前へ伸ばせない
    let p = t.set(&[&a], to(1), LengthFollow::Roll);
    assert_eq!((stops(&p), t.spans(&v1)), (vec![Some(LengthStop::Source)], vec![(0.0, 3.0), (3.0, 10.0)]));
    assert_eq!(t.clip(&b).source_in, r(0));
    t.ed.undo();
    // b を 1 フレーム残す所まで
    let p = t.set(&[&a], to(30), LengthFollow::Roll);
    assert_eq!((stops(&p), t.clip(&b).duration, t.clip(&b).end()), (vec![Some(LengthStop::Neighbor)], Rational::new(1, 60), r(10)));
    // 次のクリップが離れていれば、その手前まで。後ろに何もなければ素材の終わりまで
    let c = t.text(&v1, 12, 14);
    let p = t.set(&[&b], to(9), LengthFollow::Roll);
    assert_eq!((stops(&p), t.clip(&b).end()), (vec![Some(LengthStop::Neighbor)], r(12)));
    t.set(&[&c], to(50), LengthFollow::Roll);
    assert_eq!(t.clip(&c).end(), r(62));
}

/// マルチカメラのカットだけなら、扱いを決めなくても境目だけが動く。ほかのクリップが混ざればずらす
#[test]
fn multicam_cuts_roll_by_default() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let info = || MediaInfo { video_tracks: Vec::new(), duration: r(60), video: None, audio: vec![] };
    let ids: Vec<String> = (0..2).map(|i| ed.apply(Command::AddMedia { path: format!("cam{i}.mov"), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone()).collect();
    let angles = ids.iter().map(|m| command::NewAngle { media_id: m.clone(), name: None, offset: r(0), vr: None }).collect();
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles, settings: None }).unwrap().created[0].clone();
    let tl = ed.apply(Command::CreateMulticamTimeline { name: "edit".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed }).unwrap();
    let (s, track) = (tl.created[0].clone(), tl.created[1].clone());
    let angle: Vec<String> = ed.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
    for (n, at) in [7, 10, 19, 40].into_iter().enumerate() {
        ed.apply(Command::SwitchAngleAt { timeline_id: s.clone(), track_id: track.clone(), at: r(at), angle_id: angle[(n + 1) % 2].clone() }).unwrap();
    }
    let clips = |ed: &Editor| ed.project.sequence(&s).unwrap().track(&track).unwrap().clips.clone();
    let audio = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| t.clips.clone()).collect::<Vec<_>>();
    let sound = audio(&ed);
    // タイムラインを枠で囲んだように、音声も選ぶ
    let cuts: Vec<String> = clips(&ed)[..4].iter().map(|c| c.id.clone()).collect();
    let all: Vec<String> = cuts.iter().cloned().chain(sound.iter().map(|c| c.id.clone())).collect();
    assert_eq!(lengths::default_follow(&ed.project, &s, &all), LengthFollow::Roll);
    let cmd: Command = serde_json::from_value(serde_json::json!({"op": "set_clip_duration", "timeline_id": s, "clip_ids": all, "duration": "4"})).unwrap();
    assert!(matches!(&cmd, Command::SetClipDuration { relative: false, follow: None, linked: true, fit_speed: false, .. }));
    ed.apply(cmd).unwrap();
    let now = clips(&ed);
    assert_eq!(now.iter().map(|c| (c.start.as_f64(), c.end().as_f64())).collect::<Vec<_>>(), [(0.0, 4.0), (4.0, 8.0), (8.0, 12.0), (12.0, 16.0), (16.0, 60.0)]);
    assert!(now.iter().all(|c| c.source_in == c.start));
    assert_eq!(audio(&ed), sound);
    // 通常のクリップが混ざる・ない
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let t = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v2, source: text, start: r(0), source_in: r(0), duration: r(3), link: None }).unwrap().created[0].clone();
    assert_eq!(lengths::default_follow(&ed.project, &s, &[cuts[0].clone(), t]), LengthFollow::Ripple);
    assert_eq!(lengths::default_follow(&ed.project, &s, &[]), LengthFollow::Ripple);
}

/// 足す・引く: それぞれの今の長さから。1 フレームより短くはならない。端数はフレームに丸める
#[test]
fn relative_lengths() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let ids = [t.text(&v1, 0, 5), t.text(&v1, 5, 7)];
    let sel: Vec<&String> = ids.iter().collect();
    t.set(&sel, LengthBy::Add(Rational::new(3, 2)), LengthFollow::Ripple);
    assert_eq!(t.spans(&v1), [(0.0, 6.5), (6.5, 10.0)]);
    let p = t.set(&sel, LengthBy::Add(r(-4)), LengthFollow::Ripple);
    assert_eq!((stops(&p), p.targets[1].after), (vec![None, Some(LengthStop::OneFrame)], Rational::new(1, 60)));
    let p = t.plan(&sel, LengthBy::To(Rational::new(1, 1000)), LengthFollow::Ripple);
    assert!(p.targets.iter().all(|t| t.after == Rational::new(1, 60)));
    let p = t.plan(&sel, LengthBy::To(Rational::new(1009, 1000)), LengthFollow::Ripple);
    assert_eq!(p.targets[0].after, Rational::new(61, 60));
    // 0 や負の長さは断る
    let cmd = |duration| Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: vec![ids[0].clone()], duration, relative: false, follow: None, linked: true, fit_speed: false };
    let mut ed = Editor::new(t.ed.project.clone());
    assert!(ed.apply(cmd(r(0))).is_err() && ed.apply(cmd(r(-1))).is_err());
}

/// 逆再生のクリップ: 頭に映る所は変わらず、終わりだけが変わる（素材の頭より前へは伸びない）
#[test]
fn reversed_clips_keep_their_head() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let m = t.media.clone();
    let a = t.put(&v1, m, r(2), r(6), r(5), None);
    t.ed.apply(Command::SetClipReverse { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], reverse: true }).unwrap();
    let head = |t: &T| t.clip(&a).media_time_f64(2.0, 1.0 / 60.0);
    let before = head(&t);
    for (want, len) in [(3, 3), (30, 11)] {
        t.set(&[&a], to(want), LengthFollow::Ripple);
        assert!((head(&t) - before).abs() < 1e-9 && t.clip(&a).duration == r(len), "{want}: {} {before}", head(&t));
    }
    assert_eq!(t.clip(&a).source_in, r(0));
}

/// 前のクリップと一緒に長さを変えて後ろのクリップがずれても、逆再生のクリップのキーフレームは、中身と一緒に動く
#[test]
fn reversed_clips_keep_their_keyframes_when_shifted() {
    use lemonteavideo_core::keyframe::{Keyframe, Param};
    let at = |alone: bool| {
        let mut t = T::new();
        let v1 = t.v[0].clone();
        let m = t.media.clone();
        let a = t.put(&v1, m.clone(), r(0), r(0), r(5), None);
        let b = t.put(&v1, m, r(5), r(6), r(4), None);
        t.ed.apply(Command::SetClipReverse { timeline_id: t.s.clone(), clip_ids: vec![b.clone()], reverse: true }).unwrap();
        t.ed.project.sequences.iter_mut().for_each(|s| s.settings.edit_extended = true);
        // 頭から 1 秒の所のキーフレーム（素材の時刻）
        let c = t.clip(&b).clone();
        let key = c.local_time(c.start + r(1));
        t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: b.clone(), param: Param::Opacity, keyframes: vec![Keyframe::new(key, 0.5)] }).unwrap();
        let ids: Vec<&String> = if alone { vec![&b] } else { vec![&a, &b] };
        t.set(&ids, to(2), LengthFollow::Ripple);
        let c = t.clip(&b);
        assert_eq!((c.start, c.duration), (r(if alone { 5 } else { 2 }), r(2)));
        let k = c.keyframes[&Param::Opacity][0].time;
        // 頭からの時刻
        (c.local_time(c.start) - k).as_f64().abs()
    };
    assert!((at(true) - 1.0).abs() < 1e-9 && (at(false) - 1.0).abs() < 1e-9, "{} {}", at(true), at(false));
}

/// ロックしたトラック: 選んだクリップがあれば断り、リンクした相手がロックしたトラックにあれば相手は変えない
#[test]
fn locked_tracks_do_not_change() {
    let mut t = T::new();
    let ([v1, v2], [a1, _]) = (t.v.clone(), t.a.clone());
    let a = t.synced(&v1, 0, 5, Some("x"));
    let b = t.text(&v2, 0, 5);
    t.synced(&a1, 0, 5, Some("x"));
    for track in [&v2, &a1] {
        t.ed.apply(Command::SetTrackLock { timeline_id: t.s.clone(), track_id: track.clone(), locked: true }).unwrap();
    }
    let cmd = |ids: &[&String]| Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: ids.iter().map(|x| x.to_string()).collect(), duration: r(2), relative: false, follow: None, linked: true, fit_speed: false };
    let (both, one) = (cmd(&[&a, &b]), cmd(&[&a]));
    assert!(t.ed.apply(both).is_err());
    assert_eq!(t.plan(&[&a, &b], to(2), LengthFollow::Ripple).targets.len(), 1);
    t.ed.apply(one).unwrap();
    assert_eq!((t.spans(&v1), t.spans(&v2), t.spans(&a1)), (vec![(0.0, 2.0)], vec![(0.0, 5.0)], vec![(0.0, 5.0)]));
    // ないクリップ・ないタイムライン
    let bad = Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: vec!["nai".into()], duration: r(2), relative: false, follow: None, linked: true, fit_speed: false };
    assert!(t.ed.apply(bad).is_err());
}

/// 接したままの切れ目のトランジションは残り、離れれば外れる。トラックのエフェクトのキーフレームは音と一緒にずれる
#[test]
fn transitions_and_track_automation_follow() {
    let mut t = T::new();
    let ([v1, _], [a1, _]) = (t.v.clone(), t.a.clone());
    let (a, b) = (t.text(&v1, 0, 5), t.text(&v1, 5, 10));
    let tr = Transition { kind: TransitionKind::CrossDissolve, duration: Rational::new(1, 2) };
    t.ed.apply(Command::SetClipTransition { timeline_id: t.s.clone(), clip_id: b.clone(), edge: TransitionEdge::In, audio: false, transition: Some(tr) }).unwrap();
    for (follow, left) in [(LengthFollow::Ripple, true), (LengthFollow::Roll, true), (LengthFollow::Stay, false)] {
        t.set(&[&a], to(3), follow);
        assert_eq!(t.clip(&b).transition_in.is_some(), left, "{follow:?}");
        t.ed.undo();
    }
    let (x, _y) = (t.synced(&a1, 0, 5, None), t.synced(&a1, 5, 10, None));
    let mut e = PluginEffect::new("clap:test.eq", "EQ");
    let k = |at: i64, v: f64| Keyframe::new(r(at), v);
    e.keyframes.insert("1".into(), vec![k(0, 0.0), k(4, 4.0), k(6, 6.0), k(9, 9.0)]);
    t.ed.project.sequence_mut(&t.s.clone()).unwrap().tracks.iter_mut().find(|t| t.id == a1).unwrap().audio_plugins = vec![e];
    let keys = |t: &T| t.ed.project.sequence(&t.s).unwrap().track(&a1).unwrap().audio_plugins[0].keyframes["1"].iter().map(|k| (k.time.as_f64(), k.value)).collect::<Vec<_>>();
    t.set(&[&x], to(3), LengthFollow::Ripple);
    assert_eq!(keys(&t), [(0.0, 0.0), (3.0, 5.0), (4.0, 6.0), (7.0, 9.0)]);
    t.ed.undo();
    t.set(&[&x], to(8), LengthFollow::Ripple);
    assert_eq!(keys(&t), [(0.0, 0.0), (4.0, 4.0), (9.0, 6.0), (12.0, 9.0)]);
}

/// 速度を変えて合わせる: 素材の範囲はそのままで、どれも決めた長さになる。文字は終わりを動かす。1 回の「元に戻す」で戻る
#[test]
fn fitting_changes_the_speed_not_the_footage() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let m = t.media.clone();
    let a = t.put(&v1, m.clone(), r(0), r(2), r(5), None);
    let b = t.text(&v1, 5, 9);
    let c = t.put(&v1, m.clone(), r(9), r(1), r(6), None);
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![c.clone()], speed: r(2), change_pitch: true, ripple: false, keep_duration: false, linked: true }).unwrap();
    let d = t.put(&v1, m, r(20), r(0), r(3), None);
    let before = t.ed.project.clone();
    let range = |t: &T, id: &String| (t.clip(id).source_in, t.clip(id).source_end());
    let ranges = [range(&t, &a), range(&t, &c)];
    let p = t.fit(&[&a, &b, &c], to(2), LengthFollow::Ripple);
    assert_eq!(t.spans(&v1), [(0.0, 2.0), (2.0, 4.0), (4.0, 6.0), (14.0, 17.0)]);
    assert_eq!([range(&t, &a), range(&t, &c)], ranges);
    assert_eq!((t.clip(&a).speed, t.clip(&b).speed, t.clip(&c).speed, t.clip(&d).speed), (Rational::new(5, 2), r(1), r(3), r(1)));
    assert_eq!((stops(&p), p.targets[1].speed, p.targets[2].speed), (vec![None; 3], None, Some((r(2), r(3)))));
    assert!(t.clip(&c).change_pitch && !t.clip(&a).change_pitch, "音程の設定は変えない");
    t.ed.undo();
    assert_eq!(t.ed.project, before);
    // 足す・引く。割り切れない速度でも、素材の範囲はぴったり同じ
    let p = t.fit(&[&a, &c], LengthBy::Add(Rational::new(-7, 60)), LengthFollow::Ripple);
    assert_eq!(([range(&t, &a), range(&t, &c)], p.targets[0].speed.unwrap().1), (ranges, r(5) / Rational::new(293, 60)));
    // 元の長さに戻すと、元の速度に戻る
    t.fit(&[&a, &c], LengthBy::Add(Rational::new(7, 60)), LengthFollow::Ripple);
    assert_eq!((t.clip(&a), t.clip(&c)), (before.sequence(&t.s).unwrap().tracks[0].clips[0].clone(), before.sequence(&t.s).unwrap().tracks[0].clips[2].clone()));
    // 動かさない: 長くするのは、次のクリップの手前まで
    let p = t.fit(&[&a, &c], to(9), LengthFollow::Stay);
    assert_eq!((stops(&p), t.clip(&a).speed, t.clip(&c).speed), (vec![Some(LengthStop::Neighbor), None], r(1), Rational::new(2, 3)));
}

/// 速度の限り（10%〜1000%）まで。止まった所はフレームの区切り
#[test]
fn fitting_stops_at_the_speed_limits() {
    let mut t = T::new();
    let v1 = t.v[0].clone();
    let a = t.synced(&v1, 0, 5, None);
    let b = t.put(&v1, t.media.clone(), r(5), r(0), Rational::new(31, 60), None);
    for (want, len, stop) in [
        (LengthBy::To(Rational::new(1, 60)), [Rational::new(1, 2), Rational::new(4, 60)], [Some(LengthStop::Speed); 2]),
        (to(40), [r(40), Rational::new(310, 60)], [None, Some(LengthStop::Speed)]),
        (to(600), [r(50), Rational::new(310, 60)], [Some(LengthStop::Speed); 2]),
    ] {
        let p = t.fit(&[&a, &b], want, LengthFollow::Ripple);
        assert_eq!((p.targets.iter().map(|t| t.after).collect::<Vec<_>>(), stops(&p)), (len.to_vec(), stop.to_vec()));
        t.ed.undo();
    }
    // 境目だけを動かすことは一緒に使えない。扱いを決めなければ「ずらす」
    let cmd = |follow| Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], duration: r(2), relative: false, follow, linked: true, fit_speed: true };
    let mut ed = Editor::new(t.ed.project.clone());
    assert!(ed.apply(cmd(Some(LengthFollow::Roll))).is_err());
    ed.apply(cmd(None)).unwrap();
    assert_eq!(ed.project.sequence(&t.s).unwrap().tracks[0].clips[1].start, r(2));
}

/// 音声: 範囲の同じものは同じ速度に。J カット・L カットの音声も、映像と合ったまま（前後の音声に当たる所は切る）
#[test]
fn fitted_audio_stays_in_sync() {
    let mut t = T::new();
    let ([v1, _], [a1, a2]) = (t.v.clone(), t.a.clone());
    let v = [(0, 5), (5, 12), (12, 20)].map(|(a, b)| t.synced(&v1, a, b, Some(["x", "y", "z"][(a / 5) as usize])));
    // x の音は 1 秒長く (L カット)、z の音は 2 秒早く始まる (J カット)
    let a = [(0, 6, "x"), (6, 10, "y"), (10, 20, "z")].map(|(a, b, l)| t.synced(&a1, a, b, Some(l)));
    // リンクのない音声: 選んだうち、範囲の同じものだけ変わる。終わりだけが同じ・1 本の長い音声は変えない
    let (same, tail) = (t.synced(&a2, 5, 12, None), t.synced(&a2, 0, 5, None));
    let sync = |t: &T| {
        for (v, a) in v.iter().zip(&a) {
            let (v, a) = (t.clip(v), t.clip(a));
            assert_eq!(v.speed, a.speed);
            for at in [v.start, v.end()] {
                assert_eq!(v.local_time(at), a.local_time(at), "映像と音声の中身が同じ時刻");
            }
        }
    };
    let p = t.fit(&[&v[1], &same], LengthBy::To(Rational::new(7, 2)), LengthFollow::Ripple);
    sync(&t);
    assert_eq!(t.spans(&v1), [(0.0, 5.0), (5.0, 8.5), (8.5, 16.5)]);
    // y の音は 6〜10 → 5.5〜7.5 だが、前の音 (6 まで) に当たる所を切る。次の音は映像と一緒にずれて 6.5 から → 終わりも切る
    assert_eq!(t.spans(&a1), [(0.0, 6.0), (6.0, 6.5), (6.5, 16.5)]);
    assert_eq!((t.clip(&same).speed, t.clip(&same).duration, p.left), (r(2), Rational::new(7, 2), 0));
    t.ed.undo();
    // 全部を違う倍率で（5 → 4、7 → 4、8 → 4 秒）
    let p = t.fit(&[&v[0], &v[1], &v[2], &same, &tail], to(4), LengthFollow::Ripple);
    sync(&t);
    assert_eq!((t.spans(&v1), p.left), (vec![(0.0, 4.0), (4.0, 8.0), (8.0, 12.0)], 0));
    t.ed.undo();
    for follow in [LengthFollow::Ripple, LengthFollow::Stay] {
        t.fit(&[&v[0], &v[1], &v[2]], LengthBy::Add(r(3)), follow);
        sync(&t);
        t.ed.undo();
    }
    // 終わりだけがそろった音声・カットをまたぐ長い音声は変えない（最初のカットとリンクしていても）
    let mut t = T::new();
    let ([v1, _], [a1, a2]) = (t.v.clone(), t.a.clone());
    let cuts = [(0, 5), (5, 9), (9, 20)].map(|(a, b)| t.synced(&v1, a, b, (a == 0).then_some("x")));
    let (long, end) = (t.synced(&a1, 0, 20, Some("x")), t.synced(&a2, 2, 9, None));
    let p = t.fit(&[&cuts[0], &cuts[1], &long, &end], to(3), LengthFollow::Ripple);
    assert_eq!((t.spans(&a1), t.spans(&a2), p.left, p.still), (vec![(0.0, 20.0)], vec![(2.0, 9.0)], 2, 2));
}

/// 逆再生のクリップも素材の範囲は同じ。キーフレーム（クリップのもの・トラックのエフェクトのもの）は中身と一緒に縮む
#[test]
fn fitting_scales_the_keyframes() {
    let mut t = T::new();
    let ([v1, _], [a1, _]) = (t.v.clone(), t.a.clone());
    let (_, a) = (t.text(&v1, 0, 2), t.put(&v1, t.media.clone(), r(2), r(6), r(8), None));
    t.ed.apply(Command::SetClipReverse { timeline_id: t.s.clone(), clip_ids: vec![a.clone()], reverse: true }).unwrap();
    let id = t.s.clone();
    let clip = |t: &mut T, f: &dyn Fn(&mut Clip)| f(t.ed.project.sequence_mut(&id).unwrap().tracks.iter_mut().flat_map(|t| &mut t.clips).find(|c| c.id == a).unwrap());
    clip(&mut t, &|c| {
        c.keyframes.insert(Param::Opacity, vec![Keyframe::new(c.local_time(r(4)), 0.0), Keyframe::new(c.local_time(r(10)), 1.0)]);
    });
    let ends = |t: &T| (t.clip(&a).media_time_f64(t.clip(&a).start.as_f64(), 0.0), t.clip(&a).media_time_f64(t.clip(&a).end().as_f64(), 0.0));
    let before = ends(&t);
    let keys = |t: &T| t.clip(&a).keyframes[&Param::Opacity].iter().map(|k| t.clip(&a).timeline_time(k.time).as_f64()).collect::<Vec<_>>();
    assert_eq!((before, keys(&t)), ((14.0, 6.0), vec![4.0, 10.0]));
    t.fit(&[&a], to(4), LengthFollow::Ripple);
    assert_eq!((ends(&t), keys(&t)), (before, vec![3.0, 6.0]));
    let (x, _y) = (t.synced(&a1, 0, 5, None), t.synced(&a1, 5, 10, None));
    let mut e = PluginEffect::new("clap:test.eq", "EQ");
    e.keyframes.insert("1".into(), [0, 2, 4, 5, 9].map(|k| Keyframe::new(r(k), k as f64)).to_vec());
    t.ed.project.sequence_mut(&t.s.clone()).unwrap().tracks.iter_mut().find(|t| t.id == a1).unwrap().audio_plugins = vec![e];
    let auto = |t: &T| t.ed.project.sequence(&t.s).unwrap().track(&a1).unwrap().audio_plugins[0].keyframes["1"].iter().map(|k| (k.time.as_f64(), k.value)).collect::<Vec<_>>();
    t.fit(&[&x], LengthBy::To(Rational::new(5, 2)), LengthFollow::Ripple);
    assert_eq!(auto(&t), [(0.0, 0.0), (1.0, 2.0), (2.0, 4.0), (2.5, 5.0), (6.5, 9.0)]);
    t.ed.undo();
    t.fit(&[&x], to(10), LengthFollow::Ripple);
    assert_eq!(auto(&t), [(0.0, 0.0), (4.0, 2.0), (8.0, 4.0), (10.0, 5.0), (14.0, 9.0)]);
}

/// いろいろな並び（J カット・L カット・隙間・違う速度）で、決めた長さにしても重ならず、一緒に変えた映像と音声はずれない
#[test]
fn fitting_never_overlaps_or_drifts() {
    let mut seed = 7u64;
    let mut rnd = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for case in 0..300 {
        let mut t = T::new();
        let ([v1, _], [a1, _]) = (t.v.clone(), t.a.clone());
        // 境目（フレーム）。音声の境目は映像から少しずれる
        let (mut at, mut heard, mut pairs) = (rnd(3) as i64 * 20, 0i64, Vec::new());
        let f = |n: i64| Rational::from_frames(n, r(60));
        for i in 0..4 {
            let end = at + 30 + rnd(200) as i64;
            let (a, b) = ((at - 20 + rnd(40) as i64).max(heard), end - 12 + rnd(24) as i64);
            let (m, link) = (t.media.clone(), format!("l{i}"));
            let v = t.put(&v1, m.clone(), f(at), f(at), f(end - at), Some(&link));
            let s = t.put(&a1, m, f(a), f(a), f(b - a), Some(&link));
            pairs.push((v, s));
            heard = b;
            at = end + if rnd(3) == 0 { 25 } else { 0 };
        }
        let sel: Vec<String> = pairs.iter().filter(|_| rnd(3) > 0).map(|p| p.0.clone()).collect();
        let by = if rnd(2) == 0 { LengthBy::To(f(1 + rnd(300) as i64)) } else { LengthBy::Add(f(rnd(200) as i64 - 100)) };
        let follow = if rnd(2) == 0 { LengthFollow::Ripple } else { LengthFollow::Stay };
        let plan = lengths::plan(&t.ed.project, &t.s, &sel, by, follow, true, true).unwrap();
        // 音声が残らないほど短くなる並びは、当たる所の判定で断る（途中までは変えない）
        let before = t.ed.project.clone();
        let (duration, relative) = match by {
            LengthBy::To(v) => (v, false),
            LengthBy::Add(v) => (v, true),
        };
        if t.ed.apply(Command::SetClipDuration { timeline_id: t.s.clone(), clip_ids: sel.clone(), duration, relative, follow: Some(follow), linked: true, fit_speed: true }).is_err() {
            assert_eq!(t.ed.project, before);
            continue;
        }
        for (v, a) in &pairs {
            let (v, a) = (t.clip(v), t.clip(a));
            assert_eq!(v.speed, a.speed, "{case}");
            assert_eq!(v.local_time(v.start), a.local_time(v.start), "{case} {by:?} {follow:?}");
            assert!(a.source_in >= Rational::ZERO);
        }
        for track in &t.ed.project.sequence(&t.s).unwrap().tracks {
            assert!(track.clips.windows(2).all(|w| w[0].end() <= w[1].start), "{case}");
        }
        assert!(plan.targets.iter().all(|x| t.clip(&x.clip_id).duration == x.after));
    }
}

/// 差し込んだ映像 (音なし) の上に、前の音の続きと、次の早く始まる音がかかっているとき: 音どうしが当たる所までしか短くならず、
/// 後ろのリンクした組はそろったまま。速度を変えるときは、頼んだ速度のまま、隙間を残す
#[test]
fn later_pairs_stay_in_sync_when_the_sound_collides() {
    let build = || {
        let mut t = T::new();
        let (v, a) = (t.v[0].clone(), t.a[0].clone());
        let ids = [
            t.synced(&v, 0, 10, Some("a")),
            t.synced(&a, 0, 13, Some("a")),
            t.synced(&v, 10, 20, None),
            t.synced(&v, 20, 30, Some("c")),
            t.synced(&a, 17, 30, Some("c")),
            t.synced(&v, 30, 40, Some("d")),
            t.synced(&a, 30, 40, Some("d")),
        ];
        (t, ids)
    };
    let even = |t: &T, ids: &[String; 7]| {
        for (v, a) in [(3, 4), (5, 6)] {
            let (v, a) = (t.clip(&ids[v]), t.clip(&ids[a]));
            assert_eq!(v.start - v.source_in, a.start - a.source_in, "映像と音声がずれた");
        }
    };
    let (mut t, ids) = build();
    let plan = t.set(&[&ids[2]], to(5), LengthFollow::Ripple);
    assert_eq!((plan.targets[0].after, stops(&plan)), (r(6), vec![Some(LengthStop::Neighbor)]));
    even(&t, &ids);
    assert_eq!(t.clip(&ids[3]).start, r(16));
    // 空いている分より少なく短くするなら、そのまま
    let (mut t, ids) = build();
    let plan = t.set(&[&ids[2]], to(7), LengthFollow::Ripple);
    assert_eq!((plan.targets[0].after, stops(&plan)), (r(7), vec![None]));
    even(&t, &ids);
    // 速度: 2 倍で 5 秒。後ろは 4 秒だけ詰めて、1 秒の隙間が残る
    let (mut t, ids) = build();
    let plan = lengths::speed_plan(&t.ed.project, &t.s, &[ids[2].clone()], r(2), true, true).unwrap();
    assert_eq!(plan.gaps, 1);
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![ids[2].clone()], speed: r(2), change_pitch: false, ripple: true, keep_duration: false, linked: true }).unwrap();
    assert_eq!((t.clip(&ids[2]).end(), t.clip(&ids[3]).start), (r(15), r(16)));
    even(&t, &ids);
    // 速度を変えて長さを合わせる
    let (mut t, ids) = build();
    let plan = t.fit(&[&ids[2]], to(5), LengthFollow::Ripple);
    assert_eq!(plan.targets[0].after, r(6));
    even(&t, &ids);
}

/// 1 つの映像に、同じトラックの 2 つの音声がリンクしているとき: 途中の切れ目は動かず、最後の音声だけが一緒に伸び縮みする
#[test]
fn only_the_last_piece_of_split_audio_follows() {
    for new in [8, 12] {
        let mut t = T::new();
        let (v, a) = (t.v[0].clone(), t.a[0].clone());
        let video = t.synced(&v, 0, 10, Some("x"));
        t.synced(&a, 0, 6, Some("x"));
        t.synced(&a, 6, 12, Some("x"));
        t.set(&[&video], to(new), LengthFollow::Ripple);
        assert_eq!(t.spans(&a), vec![(0.0, 6.0), (6.0, new as f64 + 2.0)]);
    }
}

/// 前後の音にすべて隠れてしまう音声があるときは、わけを知らせて断る（見込みでも分かる）
#[test]
fn fully_covered_audio_is_refused_with_a_reason() {
    let mut t = T::new();
    let (v, a) = (t.v[0].clone(), t.a[0].clone());
    t.synced(&v, 0, 5, Some("a"));
    t.synced(&a, 0, 8, Some("a"));
    let ids = [t.synced(&v, 5, 15, Some("b")), t.synced(&a, 8, 15, Some("b"))];
    let before = t.ed.project.clone();
    let plan = lengths::speed_plan(&t.ed.project, &t.s, &ids, r(4), false, true).unwrap();
    assert_eq!(plan.hidden, vec![ids[1].clone()]);
    let e = t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: ids.to_vec(), speed: r(4), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap_err();
    assert!(e.to_string().contains("隠れて"), "{e}");
    assert_eq!(t.ed.project, before);
}

/// 映像と頭がずれた音声の速度を変えても、トラックのエフェクトのキーフレームは音と一緒に動き、時刻の順も変わらない
#[test]
fn track_automation_follows_loose_audio() {
    use lemonteavideo_core::keyframe::Keyframe;
    use lemonteavideo_core::plugin::PluginEffect;
    for (from, to_, keys) in [(8, 20, [9, 12, 19]), (12, 14, [12, 13, 18])] {
        let mut t = T::new();
        let (v, a) = (t.v[0].clone(), t.a[0].clone());
        let ids = [t.synced(&v, 10, 20, Some("x")), t.synced(&a, from, to_, Some("x"))];
        let mut fx = PluginEffect { id: "clap:x".into(), ..Default::default() };
        fx.keyframes.insert("gain".into(), keys.iter().map(|&k| Keyframe::new(r(k), k as f64)).collect());
        let mut p = t.ed.project.clone();
        let s = p.sequence_mut(&t.s).unwrap();
        s.settings.edit_extended = true;
        s.tracks.iter_mut().find(|t| t.id == a).unwrap().audio_plugins = vec![fx];
        t.ed = Editor::new(p);
        t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: ids.to_vec(), speed: r(2), change_pitch: false, ripple: true, keep_duration: false, linked: true }).unwrap();
        let got = &t.ed.project.sequence(&t.s).unwrap().track(&a).unwrap().audio_plugins[0].keyframes["gain"];
        assert!(got.windows(2).all(|w| w[0].time < w[1].time), "{got:?}");
        let audio = t.clip(&ids[1]);
        for k in got.iter().filter(|k| (k.value as i64) < to_) {
            // 素材の同じ時刻の音の上にある (素材の時刻 = 変える前のタイムラインの時刻)
            assert_eq!(audio.timeline_time(Rational::integer(k.value as i64)), k.time);
        }
    }
}

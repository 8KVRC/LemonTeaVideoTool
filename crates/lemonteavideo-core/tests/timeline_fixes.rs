//! 全体の点検 (2026-12-22) で直したタイムラインの編集: 逆再生のクリップの速度・トリム・つなげる・静止画、
//! 交差したベジェの分割、トラックのロック、最後のクリップの「削除して詰める」、静止画とトランジション
use lemonteavideo_core::command::{ClipTrim, Command, Editor, FreezePlacement, PastedClip, TransitionEdge};
use lemonteavideo_core::keyframe::{Interp, Keyframe, Param, split_segment};
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

struct T {
    ed: Editor,
    s: String,
    v1: String,
    v2: String,
    src: ClipSource,
}

impl T {
    /// 素材は 20 秒
    fn new() -> T {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let track = |ed: &mut Editor, name: &str| ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: name.into() }).unwrap().created[0].clone();
        let (v1, v2) = (track(&mut ed, "V1"), track(&mut ed, "V2"));
        let info = MediaInfo { video_tracks: Vec::new(), duration: r(20), video: None, audio: vec![] };
        let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        T { ed, s, v1, v2, src: ClipSource::Media { media_id: m, stream_index: None } }
    }
    fn add(&mut self, track: &str, start: i64, source_in: i64, dur: i64) -> String {
        self.ed
            .apply(Command::AddClip { timeline_id: self.s.clone(), track_id: track.into(), source: self.src.clone(), start: r(start), source_in: r(source_in), duration: r(dur), link: None })
            .unwrap()
            .created[0]
            .clone()
    }
    fn clip(&self, id: &str) -> Clip {
        let q = self.ed.project.sequence(&self.s).unwrap();
        let (t, c) = q.find_clip(id).unwrap();
        q.tracks[t].clips[c].clone()
    }
    fn track(&self, id: &str) -> &Track {
        self.ed.project.sequence(&self.s).unwrap().track(id).unwrap()
    }
    /// 拡大のキーフレーム (素材の範囲の頭で 1、終わりで 5) を付けて逆再生にする
    fn reverse(&mut self, id: &str) {
        self.ed.apply(Command::SetClipReverse { timeline_id: self.s.clone(), clip_ids: vec![id.into()], reverse: true }).unwrap();
        let q = self.ed.project.sequence_mut(&self.s).unwrap();
        let (t, c) = q.find_clip(id).unwrap();
        let c = &mut q.tracks[t].clips[c];
        let (a, b) = (c.source_in, c.source_end());
        c.keyframes.insert(Param::Volume, vec![Keyframe::new(a, 1.0), Keyframe::new(b, 5.0)]);
    }
    fn lock(&mut self, track: &str) {
        self.ed.apply(Command::SetTrackLock { timeline_id: self.s.clone(), track_id: track.into(), locked: true }).unwrap();
    }
    fn speed(&mut self, id: &str, num: i64, den: i64) {
        self.ed.apply(Command::SetClipSpeed { timeline_id: self.s.clone(), clip_ids: vec![id.into()], speed: Rational::new(num, den), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    }
}

/// 時刻 `t` に映る素材の時刻とキーフレームの値
fn shown(c: &Clip, t: f64) -> (f64, f64) {
    (c.media_time_f64(t, 1.0 / 60.0), c.value_at(Param::Volume, c.local_time_f64(t)))
}

fn near(a: (f64, f64), b: (f64, f64), what: &str) {
    assert!((a.0 - b.0).abs() < 2e-3 && (a.1 - b.1).abs() < 2e-3, "{what}: {a:?} ≠ {b:?}");
}

/// 後ろにクリップがある逆再生のクリップを遅くしても、頭から映る所は同じ (前は後ろの方の絵から始まった)
#[test]
fn slowing_a_reversed_clip_keeps_its_head() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 10, 4);
    t.add(&v1, 4, 0, 2);
    t.reverse(&c);
    t.speed(&c, 1, 2);
    let q = t.clip(&c);
    assert_eq!((q.start, q.duration), (r(0), r(4)));
    assert!((q.media_time_f64(0.0, 0.0) - 14.0).abs() < 1e-3, "{}", q.media_time_f64(0.0, 0.0));
    assert!((q.media_time_f64(3.999, 0.0) - 12.0).abs() < 1e-2);
    // キーフレームも頭から同じ順で、半分の速さで進む
    assert!((shown(&q, 0.0).1 - 1.0).abs() < 1e-6);
    assert!((shown(&q, 2.0).1 - 2.0).abs() < 1e-6);
}

/// 逆再生のクリップを分割してからつなげると元に戻る。素材の頭の近くでも後ろが欠けない
#[test]
fn joining_reversed_halves_restores_the_clip() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 10, 10);
    t.reverse(&c);
    let before = t.clip(&c);
    let b = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c.clone(), at: r(4) }).unwrap().created[0].clone();
    for (id, at) in [(&c, 1.0), (&c, 3.5), (&b, 4.5), (&b, 9.0)] {
        near(shown(&t.clip(id), at), shown(&before, at), "分割");
    }
    t.ed.apply(Command::JoinClips { timeline_id: t.s.clone(), clip_id: b }).unwrap();
    let after = t.clip(&c);
    assert_eq!((after.start, after.source_in, after.duration), (r(0), r(10), r(10)));
    for at in [0.0, 1.0, 3.9, 4.1, 9.9] {
        near(shown(&after, at), shown(&before, at), "つなげる");
    }
}

/// 静止画は続きのクリップとはつなげない。逆再生と逆再生でないものも
#[test]
fn freeze_and_direction_are_not_joined() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 0, 10);
    t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c.clone(), at: r(5), duration: r(2), placement: FreezePlacement::Insert }).unwrap();
    let ids: Vec<String> = t.track(&v1).clips.iter().map(|c| c.id.clone()).collect();
    assert_eq!(ids.len(), 3);
    for id in &ids[1..] {
        assert!(t.ed.apply(Command::JoinClips { timeline_id: t.s.clone(), clip_id: id.clone() }).is_err());
    }
    let mut t = T::new();
    let c = t.add(&v1, 0, 0, 10);
    let b = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c, at: r(5) }).unwrap().created[0].clone();
    t.ed.apply(Command::SetClipReverse { timeline_id: t.s.clone(), clip_ids: vec![b.clone()], reverse: true }).unwrap();
    assert!(t.ed.apply(Command::JoinClips { timeline_id: t.s.clone(), clip_id: b }).is_err());
}

/// 逆再生のクリップのトリム (範囲の頭も渡す): 残る所の絵とキーフレームはそのまま
#[test]
fn trimming_a_reversed_clip_keeps_keyframes_in_place() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 0, 10);
    t.reverse(&c);
    let before = t.clip(&c);
    let s = t.s.clone();
    let trim = |t: &mut T, start, source_in, duration| t.ed.apply(Command::TrimClips { timeline_id: s.clone(), trims: vec![ClipTrim { clip_id: c.clone(), start, source_in, duration: Some(duration) }] }).unwrap();
    // 頭を 2 秒へ: 範囲の頭はそのまま
    trim(&mut t, Some(r(2)), None, r(8));
    near(shown(&t.clip(&c), 5.0), shown(&before, 5.0), "頭");
    // 末尾を 7 秒へ: 範囲の頭が 3 秒ずれる
    trim(&mut t, None, Some(r(3)), r(5));
    near(shown(&t.clip(&c), 5.0), shown(&before, 5.0), "末尾");
}

/// 逆再生のクリップの両端を同じだけ動かしたとき（カットの境目をまとめて動かすと、間のクリップがこうなる）も、残る所の絵とキーフレームはそのまま。
/// 長さが変わらない移動とスリップ（中身だけをずらす）は今までどおり
#[test]
fn moving_both_ends_of_a_reversed_clip_keeps_keyframes_in_place() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 5, 10);
    t.reverse(&c);
    let before = t.clip(&c);
    let s = t.s.clone();
    let mut trim = |start, source_in| {
        t.ed.apply(Command::TrimClips { timeline_id: s.clone(), trims: vec![ClipTrim { clip_id: c.clone(), start, source_in, duration: None }] }).unwrap();
        t.ed.project.sequence(&s).unwrap().tracks.iter().flat_map(|t| &t.clips).find(|x| x.id == c).unwrap().clone()
    };
    let after = trim(Some(r(2)), Some(r(3)));
    for at in [2.5, 5.0, 9.0] {
        near(shown(&after, at), shown(&before, at), "両端を 2 秒後ろへ");
    }
    // 戻してから、置く所だけを 4 秒後ろへ: 絵と値は一緒に動く
    trim(Some(r(0)), Some(r(5)));
    near(shown(&trim(Some(r(4)), None), 9.0), shown(&before, 5.0), "移動");
}

/// 逆再生のクリップの静止画は、その時刻に映っていた絵と値
#[test]
fn freeze_of_a_reversed_clip_keeps_the_value() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 10, 2, 4);
    t.reverse(&c);
    let want = shown(&t.clip(&c), 11.0);
    let f = t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c, at: r(11), duration: r(2), placement: FreezePlacement::Insert }).unwrap().created[0].clone();
    near(shown(&t.clip(&f), 12.0), want, "静止画");
}

/// ハンドルが交差した曲線を分けても、ハンドルの x は 0〜1 (外れると、その値のキーフレームを編集できない)
#[test]
fn split_of_crossed_handles_stays_in_range() {
    for h in [[1.0, 0.0, 0.0, 0.0], [0.9, 0.3, 0.1, -0.2], [1.0, 2.0, 0.5, 0.0]] {
        let k0 = Keyframe { interp: Interp::Bezier, handles: Some(h), ..Keyframe::new(r(0), 0.0) };
        let k1 = Keyframe::new(r(4), 1.0);
        for n in 1..16 {
            let (a, b) = split_segment(&k0, &k1, Rational::new(n, 4));
            for h in [a.handles.unwrap(), b.handles.unwrap()] {
                assert!((0.0..=1.0).contains(&h[0]) && (0.0..=1.0).contains(&h[2]), "{n}: {h:?}");
            }
        }
    }
}

/// 前の版が書いた範囲の外のハンドルは、読み込むときに収める
#[test]
fn out_of_range_handles_are_fixed_on_load() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 0, 4);
    let q = t.ed.project.sequence_mut(&t.s).unwrap();
    q.tracks[0].clips[0].keyframes.insert(Param::Volume, vec![Keyframe { interp: Interp::Bezier, handles: Some([1.3, 0.0, -0.196, 0.0]), ..Keyframe::new(r(0), 0.0) }, Keyframe::new(r(4), 1.0)]);
    let (p, _) = io::load_from_str(&serde_json::to_string(&t.ed.project).unwrap()).unwrap();
    let s = p.sequence(&t.s).unwrap();
    let (ti, ci) = s.find_clip(&c).unwrap();
    assert_eq!(s.tracks[ti].clips[ci].keyframes[&Param::Volume][0].handles, Some([1.0, 0.0, 0.0, 0.0]));
}

/// 静止画の挿入はロックしたトラックを切らず、ずらさない。上に重ねるときもロックしたトラックへは置かない
#[test]
fn freeze_leaves_locked_tracks_alone() {
    let mut t = T::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let c = t.add(&v1, 0, 0, 10);
    let l = t.add(&v2, 0, 0, 10);
    t.lock(&v2);
    t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c.clone(), at: r(5), duration: r(2), placement: FreezePlacement::Insert }).unwrap();
    assert_eq!(t.track(&v2).clips.len(), 1);
    assert_eq!(t.clip(&l).duration, r(10));
    assert_eq!(t.track(&v1).clips.len(), 3);
    // ロックしたクリップの静止画は作れない
    assert!(t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: l, at: r(5), duration: r(2), placement: FreezePlacement::Insert }).is_err());
    let mut t = T::new();
    let c = t.add(&v1, 0, 0, 10);
    t.lock(&v2);
    let out = t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c, at: r(5), duration: r(2), placement: FreezePlacement::Above }).unwrap();
    assert_eq!(out.created.len(), 2, "新しいトラックに置く");
    assert!(t.track(&v2).clips.is_empty());
}

/// 貼り付けはロックしたトラックを避ける。つなげるは断る
#[test]
fn paste_and_join_respect_locks() {
    let mut t = T::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let c = t.add(&v2, 0, 0, 2);
    let b = t.ed.apply(Command::SplitClip { timeline_id: t.s.clone(), clip_id: c.clone(), at: r(1) }).unwrap().created[0].clone();
    let mut clip = t.clip(&c);
    clip.start = r(0);
    t.lock(&v1);
    let id = t.ed.apply(Command::PasteClips { timeline_id: t.s.clone(), at: r(5), clips: vec![PastedClip { kind: TrackKind::Video, track: 0, clip, color_group: None }] }).unwrap().created[0].clone();
    assert!(t.track(&v1).clips.is_empty());
    assert!(t.track(&v2).clips.iter().any(|c| c.id == id));
    t.lock(&v2);
    assert!(t.ed.apply(Command::JoinClips { timeline_id: t.s.clone(), clip_id: b }).is_err());
}

/// 後ろに何もないクリップも「削除して詰める」で消える。後ろがあるのに詰められないときは今までどおり断る
#[test]
fn ripple_delete_of_the_last_clip() {
    let mut t = T::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = t.add(&v1, 0, 0, 10);
    let b = t.add(&v1, 10, 0, 5);
    t.add(&v2, 0, 0, 20);
    t.ed.apply(Command::RippleDelete { timeline_id: t.s.clone(), clip_ids: vec![b] }).unwrap();
    assert_eq!(t.track(&v1).clips.len(), 1);
    t.add(&v1, 10, 0, 5);
    assert!(t.ed.apply(Command::RippleDelete { timeline_id: t.s.clone(), clip_ids: vec![a.clone()] }).is_err());
    assert_eq!(t.clip(&a).start, r(0));
}

/// 静止画を間に入れても、次の切れ目のトランジションは残る
#[test]
fn freeze_keeps_the_next_transition() {
    let mut t = T::new();
    let v1 = t.v1.clone();
    let c = t.add(&v1, 0, 0, 10);
    let n = t.add(&v1, 10, 5, 10);
    let tr = Some(Transition { kind: TransitionKind::CrossDissolve, duration: r(1) });
    t.ed.apply(Command::SetClipTransition { timeline_id: t.s.clone(), clip_id: n.clone(), edge: TransitionEdge::In, audio: false, transition: tr }).unwrap();
    t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c, at: r(5), duration: r(2), placement: FreezePlacement::Insert }).unwrap();
    assert_eq!(t.clip(&n).transition_in, tr);
    assert_eq!(t.clip(&n).start, r(12));
}

//! 削除して詰める（RippleDelete）・隙間を詰める（CloseGap）・トラックのロック（SetTrackLock）
use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;

fn r(x: i64) -> Rational {
    Rational::integer(x)
}

struct Tl {
    ed: Editor,
    s: String,
    v1: String,
    v2: String,
}

impl Tl {
    fn new() -> Tl {
        let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
        Tl { ed, s, v1, v2 }
    }
    fn add(&mut self, track: &str, start: i64, dur: i64) -> String {
        let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
        self.ed.apply(Command::AddClip { timeline_id: self.s.clone(), track_id: track.into(), source: text, start: r(start), source_in: Rational::ZERO, duration: r(dur), link: None }).unwrap().created[0].clone()
    }
    fn start(&self, id: &str) -> Option<Rational> {
        let s = self.ed.project.sequence(&self.s).unwrap();
        s.find_clip(id).map(|(t, c)| s.tracks[t].clips[c].start)
    }
    fn lock(&mut self, track: &str, on: bool) {
        self.ed.apply(Command::SetTrackLock { timeline_id: self.s.clone(), track_id: track.into(), locked: on }).unwrap();
    }
}

/// 削除して詰める: 後ろのクリップ (ほかのトラックも) とマーカーが、消した長さだけ前へ。1 回の取り消しで戻る
#[test]
fn ripple_delete_moves_later_clips_on_all_tracks() {
    let mut t = Tl::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = t.add(&v1, 0, 10);
    let b = t.add(&v1, 10, 5);
    let c = t.add(&v1, 15, 10);
    let d = t.add(&v2, 20, 5);
    let m = t.ed.apply(Command::AddMarker { timeline_id: t.s.clone(), time: r(18), name: "m".into(), comment: String::new() }).unwrap().created[0].clone();
    t.ed.apply(Command::RippleDelete { timeline_id: t.s.clone(), clip_ids: vec![b.clone()] }).unwrap();
    assert_eq!(t.start(&b), None);
    assert_eq!((t.start(&a), t.start(&c), t.start(&d)), (Some(r(0)), Some(r(10)), Some(r(15))));
    let sq = t.ed.project.sequence(&t.s).unwrap();
    assert_eq!(sq.markers.iter().find(|x| x.id == m).unwrap().time, r(13));
    assert!(t.ed.undo());
    assert_eq!((t.start(&b), t.start(&c), t.start(&d)), (Some(r(10)), Some(r(15)), Some(r(20))));
}

/// ほかのトラックのクリップが消した時間にかかれば、かからない分だけ詰める。ロックしたトラックは動かさず、かかっていても気にしない
#[test]
fn ripple_delete_respects_other_tracks_and_lock() {
    let mut t = Tl::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let b = t.add(&v1, 10, 10);
    let c = t.add(&v1, 20, 5);
    let bg = t.add(&v2, 0, 14); // 10〜14 にかかる
    let e = t.add(&v2, 30, 5);
    t.ed.apply(Command::RippleDelete { timeline_id: t.s.clone(), clip_ids: vec![b.clone()] }).unwrap();
    // 14〜20 の 6 秒だけ詰める
    assert_eq!((t.start(&c), t.start(&bg), t.start(&e)), (Some(r(14)), Some(r(0)), Some(r(24))));
    assert!(t.ed.undo());
    // V2 をロックすると V2 は動かさず、10 秒詰める
    t.lock(&v2, true);
    t.ed.apply(Command::RippleDelete { timeline_id: t.s.clone(), clip_ids: vec![b.clone()] }).unwrap();
    assert_eq!((t.start(&c), t.start(&bg), t.start(&e)), (Some(r(10)), Some(r(0)), Some(r(30))));
}

/// 隙間を詰める: クリックした時刻の隙間。ほかのトラックがかかっていれば断る。クリップの上・後ろがない所も断る
#[test]
fn close_gap() {
    let mut t = Tl::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let _a = t.add(&v1, 0, 5);
    let b = t.add(&v1, 12, 3);
    let c = t.add(&v2, 13, 2);
    t.ed.apply(Command::CloseGap { timeline_id: t.s.clone(), track_id: v1.clone(), at: r(8) }).unwrap();
    assert_eq!((t.start(&b), t.start(&c)), (Some(r(5)), Some(r(6))));
    assert!(t.ed.apply(Command::CloseGap { timeline_id: t.s.clone(), track_id: v1.clone(), at: r(2) }).is_err(), "クリップの上");
    assert!(t.ed.apply(Command::CloseGap { timeline_id: t.s.clone(), track_id: v1.clone(), at: r(30) }).is_err(), "後ろにクリップがない");
    // V2 の 0〜6 の隙間: V1 の 5〜8 のクリップ (b) がかかる → 断る
    assert!(t.ed.apply(Command::CloseGap { timeline_id: t.s.clone(), track_id: v2.clone(), at: r(1) }).is_err());
    // V1 をロックすれば V2 だけ詰める
    t.lock(&v1, true);
    t.ed.apply(Command::CloseGap { timeline_id: t.s.clone(), track_id: v2.clone(), at: r(1) }).unwrap();
    assert_eq!((t.start(&b), t.start(&c)), (Some(r(5)), Some(r(0))));
}

/// ロックしたトラックのクリップは、消す・動かす・トリム・分割・入れ替えができず、クリップも足せない。外せば元どおり。保存しても残る
#[test]
fn locked_track_refuses_edits() {
    let mut t = Tl::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = t.add(&v1, 0, 10);
    let o = t.add(&v2, 0, 10);
    t.lock(&v1, true);
    let s = t.s.clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let cmds = vec![
        Command::DeleteClip { timeline_id: s.clone(), clip_id: a.clone() },
        Command::RippleDelete { timeline_id: s.clone(), clip_ids: vec![a.clone()] },
        Command::MoveClip { timeline_id: s.clone(), clip_id: a.clone(), start: r(3), track_id: None },
        Command::MoveClip { timeline_id: s.clone(), clip_id: o.clone(), start: r(20), track_id: Some(v1.clone()) },
        Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![a.clone(), o.clone()], marker_ids: vec![], offset: r(3) },
        Command::TrimClip { timeline_id: s.clone(), clip_id: a.clone(), start: None, source_in: None, duration: Some(r(5)) },
        Command::SplitClip { timeline_id: s.clone(), clip_id: a.clone(), at: r(5) },
        Command::SwapClips { timeline_id: s.clone(), clip_a: a.clone(), clip_b: o.clone(), linked: true },
        Command::AddClip { timeline_id: s.clone(), track_id: v1.clone(), source: text, start: r(20), source_in: Rational::ZERO, duration: r(5), link: None },
        Command::CloseGap { timeline_id: s.clone(), track_id: v1.clone(), at: r(15) },
    ];
    for c in cmds {
        let e = t.ed.apply(c.clone()).expect_err(&format!("{c:?}"));
        assert!(e.to_string().contains("ロック"), "{e}");
    }
    assert_eq!(t.start(&a), Some(r(0)));
    let (p, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert!(p.sequence(&s).unwrap().track(&v1).unwrap().locked);
    t.lock(&v1, false);
    t.ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: a.clone(), start: r(3), track_id: None }).unwrap();
    assert_eq!(t.start(&a), Some(r(3)));
}

/// 範囲を切って詰める (無音の区間をまとめて切る): 境で分割して中を消し、後ろを詰める。範囲の中のマーカーは頭へ。
/// ロックしたトラックは動かさない。1 回の取り消しで戻る
#[test]
fn cut_ranges_splits_removes_and_closes() {
    let mut t = Tl::new();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = t.add(&v1, 0, 20);
    let b = t.add(&v2, 5, 10);
    let m = t.ed.apply(Command::AddMarker { timeline_id: t.s.clone(), time: r(3), name: "m".into(), comment: String::new() }).unwrap().created[0].clone();
    let m2 = t.ed.apply(Command::AddMarker { timeline_id: t.s.clone(), time: r(18), name: "m2".into(), comment: String::new() }).unwrap().created[0].clone();
    // 2〜4 秒と 8〜10 秒・9〜12 秒 (重なりはまとめて 8〜12 秒) を切る: 合わせて 6 秒
    t.ed.apply(Command::CutRanges { timeline_id: t.s.clone(), ranges: vec![(r(8), r(10)), (r(2), r(4)), (r(9), r(12))] }).unwrap();
    let sq = t.ed.project.sequence(&t.s).unwrap();
    let spans = |tid: &str| sq.track(tid).unwrap().clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
    assert_eq!(spans(&v1), vec![(r(0), r(2)), (r(2), r(6)), (r(6), r(14))]);
    assert_eq!(spans(&v2), vec![(r(3), r(6)), (r(6), r(9))]);
    // 中の素材の時刻は切った分だけ進む (V1 の 2 本目は素材の 4 秒から)
    assert_eq!(sq.track(&v1).unwrap().clips[1].source_in, r(4));
    let mt = |id: &str| sq.markers.iter().find(|x| x.id == id).unwrap().time;
    assert_eq!((mt(&m), mt(&m2)), (r(2), r(12)));
    assert!(t.ed.undo());
    assert_eq!((t.start(&a), t.start(&b)), (Some(r(0)), Some(r(5))));
    assert_eq!(t.ed.project.sequence(&t.s).unwrap().track(&v1).unwrap().clips.len(), 1);
    // ロックしたトラックは分割も移動もしない
    t.lock(&v2, true);
    t.ed.apply(Command::CutRanges { timeline_id: t.s.clone(), ranges: vec![(r(2), r(4))] }).unwrap();
    let sq = t.ed.project.sequence(&t.s).unwrap();
    assert_eq!(sq.track(&v2).unwrap().clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), vec![(r(5), r(15))]);
    assert_eq!(sq.track(&v1).unwrap().clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), vec![(r(0), r(2)), (r(2), r(18))]);
    // 空の範囲は断る
    assert!(t.ed.apply(Command::CutRanges { timeline_id: t.s.clone(), ranges: vec![(r(4), r(4))] }).is_err());
}

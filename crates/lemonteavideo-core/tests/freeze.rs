//! このフレームで静止画を作る（`Command::InsertFreezeFrame`、`Clip::freeze`）

use lemonteavideo_core::command::{Command, Editor, FreezePlacement};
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
    m: String,
}

fn setup() -> T {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    let info = MediaInfo { video_tracks: Vec::new(),
        duration: r(100),
        video: Some(VideoInfo { stream_index: 0, audio_streams: Vec::new(), codec: "hevc".into(), width: 640, height: 360, frame_rate: r(60), pix_fmt: "yuv420p".into(), vfr_suspected: false, alpha: None, still: false, color_space: None , scan: None, sample_aspect: None, hdr: None, vr: Default::default(), turn: Default::default(), fill: None }),
        audio: vec![],
    };
    let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    T { ed, s, v1, v2, m }
}

fn add(t: &mut T, track: &str, start: i64, src_in: i64, dur: i64) -> String {
    let src = ClipSource::Media { media_id: t.m.clone(), stream_index: None };
    t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: track.into(), source: src, start: r(start), source_in: r(src_in), duration: r(dur), link: None }).unwrap().created[0].clone()
}

fn seq(t: &T) -> &Sequence {
    t.ed.project.sequence(&t.s).unwrap()
}

fn spans(t: &T, track: &str) -> Vec<(Rational, Rational, Rational, bool)> {
    seq(t).track(track).unwrap().clips.iter().map(|c| (c.start, c.end(), c.source_in, c.freeze)).collect()
}

fn freeze(t: &mut T, clip: &str, at: i64, pl: FreezePlacement) -> Result<command::Outcome, command::CommandError> {
    t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: clip.into(), at: r(at), duration: r(2), placement: pl })
}

/// 間に入れる: すべてのトラックを切って後ろ（マーカーも）をずらし、止めたフレームを置く。キーフレームはその時刻の値で一定。元に戻すと元通り
#[test]
fn insert_shifts_everything() {
    let mut t = setup();
    let st = SequenceSettings { edit_extended: true, ..seq(&t).settings.clone() };
    t.ed.apply(Command::SetTimelineSettings { timeline_id: t.s.clone(), settings: st, adjust: None }).unwrap();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = add(&mut t, &v1, 0, 10, 10);
    add(&mut t, &v2, 2, 0, 6);
    t.ed.apply(Command::SetClipKeyframes { timeline_id: t.s.clone(), clip_id: a.clone(), param: Param::Opacity, keyframes: vec![Keyframe::new(r(10), 0.0), Keyframe::new(r(20), 1.0)] }).unwrap();
    t.ed.apply(Command::AddMarker { timeline_id: t.s.clone(), time: r(6), name: "m".into(), comment: String::new() }).unwrap();
    let before = seq(&t).clone();
    let f = freeze(&mut t, &a, 4, FreezePlacement::Insert).unwrap().created[0].clone();
    assert_eq!(spans(&t, &v1), vec![(r(0), r(4), r(10), false), (r(4), r(6), r(14), true), (r(6), r(12), r(14), false)]);
    assert_eq!(spans(&t, &v2), vec![(r(2), r(4), r(0), false), (r(6), r(10), r(2), false)]);
    assert_eq!(seq(&t).markers[0].time, r(8));
    let (ti, ci) = seq(&t).find_clip(&f).unwrap();
    let fc = seq(&t).tracks[ti].clips[ci].clone();
    assert!(fc.muted && fc.link.is_none());
    for x in [4.0, 5.0, 5.9] {
        assert_eq!(fc.local_time_f64(x), 14.0);
        assert!((fc.value_at(Param::Opacity, fc.local_time_f64(x)) - 0.4).abs() < 1e-9);
    }
    assert_eq!(fc.source_duration(), Rational::ZERO);
    // 静止画の速度は変えられない。保存して読み直しても同じ
    assert!(t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![f.clone()], speed: r(2), change_pitch: false, ripple: false, keep_duration: false, linked: true }).is_err());
    let (p2, _) = io::load_from_str(&io::to_string(&t.ed.project)).unwrap();
    assert_eq!(p2.sequences, t.ed.project.sequences);
    assert!(t.ed.undo());
    assert_eq!(seq(&t), &before);
}

/// 上のトラックに置く: すぐ上の映像トラックが空いていればそこへ、ふさがっていればすぐ上にトラックを足す。元のクリップはそのまま
#[test]
fn above_places_on_upper_track() {
    let mut t = setup();
    let (v1, v2) = (t.v1.clone(), t.v2.clone());
    let a = add(&mut t, &v1, 0, 0, 10);
    let o = freeze(&mut t, &a, 3, FreezePlacement::Above).unwrap();
    assert_eq!(o.created.len(), 1);
    assert_eq!(spans(&t, &v2), vec![(r(3), r(5), r(3), true)]);
    assert_eq!(spans(&t, &v1), vec![(r(0), r(10), r(0), false)]);
    // V2 がふさがっているので、V1 のすぐ上に新しいトラック
    let o = freeze(&mut t, &a, 4, FreezePlacement::Above).unwrap();
    let nt = o.created[1].clone();
    assert_eq!(seq(&t).tracks.iter().position(|x| x.id == nt), Some(1));
    assert_eq!(spans(&t, &nt), vec![(r(4), r(6), r(4), true)]);
    // 速度を変えたクリップは、その時刻の素材のフレーム（すぐ上は今足したトラック）
    let b = add(&mut t, &v1, 20, 0, 10);
    t.ed.apply(Command::SetClipSpeed { timeline_id: t.s.clone(), clip_ids: vec![b.clone()], speed: r(2), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    freeze(&mut t, &b, 22, FreezePlacement::Above).unwrap();
    assert_eq!(spans(&t, &nt).last().unwrap(), &(r(22), r(24), r(4), true));
    // 範囲の外は断る
    assert!(freeze(&mut t, &a, 10, FreezePlacement::Above).is_err());
}

/// 割り切れない、とても細かい時刻でも落ちない（分けた後も、計算の誤差でまたぐことがある）。とても大きなトラックの番号への貼り付けは断る
#[test]
fn odd_numbers_do_not_crash() {
    let big = [i64::MAX, i64::MAX - 24, i64::MAX - 164, 9_007_199_254_740_881];
    for (i, a) in big.iter().enumerate() {
        for b in &big[i + 1..] {
            let mut t = setup();
            let (v1, v2) = (t.v1.clone(), t.v2.clone());
            let src = ClipSource::Media { media_id: t.m.clone(), stream_index: None };
            let mut put = |track: &str, start: Rational, dur: Rational| t.ed.apply(Command::AddClip { timeline_id: t.s.clone(), track_id: track.into(), source: src.clone(), start, source_in: r(0), duration: dur, link: None }).unwrap().created[0].clone();
            let c = put(&v1, r(0), r(10));
            put(&v2, Rational::new(1, *a), Rational::new(7, 3));
            let _ = t.ed.apply(Command::InsertFreezeFrame { timeline_id: t.s.clone(), clip_id: c, at: Rational::new(*b / 5, *b), duration: Rational::new(1, *a), placement: FreezePlacement::Insert });
        }
    }
    let mut t = setup();
    let v1 = t.v1.clone();
    let id = add(&mut t, &v1, 0, 0, 5);
    let clip = seq(&t).find_clip(&id).map(|(a, b)| seq(&t).tracks[a].clips[b].clone()).unwrap();
    let paste = |track: usize| Command::PasteClips { timeline_id: t.s.clone(), at: r(20), clips: vec![command::PastedClip { kind: TrackKind::Video, track, clip: clip.clone(), color_group: None }] };
    let (far, near) = (paste(1_000_000), paste(3));
    assert!(t.ed.apply(far).is_err());
    assert!(t.ed.apply(near).is_ok() && seq(&t).tracks.len() == 4);
}

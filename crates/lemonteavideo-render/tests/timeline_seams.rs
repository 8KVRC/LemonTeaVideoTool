//! 全体のかみ合わせの調査 (docs/INTEGRATION_AUDIT.md) で見つかった、タイムラインの映像の評価の食い違いの試験。
//! 番号 (A10 など) は調査の番号

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;
use lemonteavideo_render::timeline::{LayerContent, TimelineView};

fn info() -> MediaInfo {
    MediaInfo {
        video_tracks: Vec::new(),
        duration: Rational::integer(100),
        video: Some(VideoInfo {
            stream_index: 0,
            audio_streams: Vec::new(),
            codec: "hevc".into(),
            width: 640,
            height: 360,
            frame_rate: Rational::integer(60),
            pix_fmt: "yuv420p".into(),
            vfr_suspected: false,
            alpha: None,
            still: false,
            color_space: None,
            scan: None,
            sample_aspect: None, hdr: None,
            vr: Default::default(), turn: Default::default(), fill: None,
        }),
        audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
    }
}

/// 映像トラック 1 本のタイムライン (フレームレート `fps`)
fn timeline(fps: Rational) -> (Editor, String, String, String) {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(SequenceSettings { frame_rate: fps, ..Default::default() }) }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    (ed, seq, vt, m)
}

fn media_time(frames: &[lemonteavideo_render::timeline::TrackFrame]) -> Option<f64> {
    frames.iter().rev().flat_map(|f| f.layers.iter().rev()).find_map(|l| match &l.content {
        LayerContent::Media { time, .. } => Some(*time),
        _ => None,
    })
}

/// A10: フレームの頭 (k/fps) のカットは、書き出しが渡す f64 の時刻 (`Rational::from_frames(k, fps).as_f64()`) でも
/// 有理数の時刻でも、そのフレームから新しいクリップを映す (µs に丸めて前のクリップが 1 フレーム遅れて出ない)
#[test]
fn a10_cut_at_frame_boundary_is_exact() {
    for fps in [Rational::integer(30), Rational::new(30000, 1001), Rational::integer(24), Rational::new(24000, 1001), Rational::integer(60), Rational::new(60000, 1001), Rational::integer(25)] {
        for k in 1..=20i64 {
            let (mut ed, seq, vt, m) = timeline(fps);
            let cut = Rational::from_frames(k, fps);
            let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: cut, link: None }).unwrap();
            // 後ろのクリップは素材の 50 秒から
            ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src, start: cut, source_in: Rational::integer(50), duration: Rational::integer(2), link: None }).unwrap();
            let v = TimelineView::new(&ed.project, &seq).unwrap();
            let by_f64 = media_time(&v.frame_at(cut.as_f64())).unwrap();
            let by_rational = media_time(&v.frame_at_r(cut)).unwrap();
            assert!((by_f64 - 50.0).abs() < 1e-9, "fps {fps} フレーム {k}: f64 の時刻で前のクリップ ({by_f64}) が出た");
            assert!((by_rational - 50.0).abs() < 1e-9, "fps {fps} フレーム {k}: {by_rational}");
            // 1 つ前のフレームは前のクリップ
            let prev = media_time(&v.frame_at(Rational::from_frames(k - 1, fps).as_f64())).unwrap();
            assert!(prev < 1.0, "fps {fps} フレーム {k}: {prev}");
        }
    }
}

fn first_layer(frames: &[lemonteavideo_render::timeline::TrackFrame]) -> &lemonteavideo_render::timeline::Layer {
    &frames[0].layers[0]
}

/// 映像トラックが 2 本あるファイル (640x360 の stream 0 と、320x180 の stream 2)
fn two_video_info() -> MediaInfo {
    let mut i = info();
    let v0 = i.video.clone().unwrap();
    let v2 = VideoInfo { stream_index: 2, width: 320, height: 180, ..v0.clone() };
    i.video_tracks = vec![v0, v2];
    i
}

/// A28 / A59: グループをマルチカメラとして使い、別の映像トラック (stream_index) のクリップのアングルを選ぶと、その映像トラックを映す
#[test]
fn a59_multicam_angle_reads_its_own_video_stream() {
    let (mut ed, seq, vt, _) = timeline(Rational::integer(30));
    let m = ed.apply(Command::AddMedia { path: "two.ts".into(), info: Some(two_video_info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    let mut ids = Vec::new();
    for (t, si) in [(&vt, 0u32), (&v2, 2u32)] {
        let src = ClipSource::Media { media_id: m.clone(), stream_index: Some(si) };
        ids.push(ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: t.clone(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone());
    }
    let o = ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: ids, name: "g".into() }).unwrap();
    let (inner, gc) = (o.created[0].clone(), o.created[1].clone());
    ed.apply(Command::SetClipMulticam { timeline_id: seq.clone(), clip_id: gc.clone(), multicam: true }).unwrap();
    // 中の上のトラック (映像 2) のアングル
    let angle = ed.project.sequence(&inner).unwrap().tracks.iter().filter(|t| t.kind == TrackKind::Video).find(|t| t.clips.iter().any(|c| matches!(c.source, ClipSource::Media { stream_index: Some(2), .. }))).unwrap().id.clone();
    ed.apply(Command::SetClipAngle { timeline_id: seq.clone(), clip_id: gc, angle_id: angle }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let f = v.frame_at(1.0);
    match &first_layer(&f).content {
        LayerContent::Media { media_id, native, .. } => {
            assert_eq!(media_id, &video_key(&ed.project, &m, Some(2)), "別の映像トラックの鍵で読む");
            assert_ne!(media_id, &m);
            // 大きさも映像 2 (320x180) の解像度で決める
            let want = native_ratio(320, 180, 3840, 2160);
            assert!((native - want).abs() < 1e-9, "{native} {want}");
        }
        c => panic!("{c:?}"),
    }
}

/// A31: グループの中のクリップの色補正は、合成する外側のタイムラインの色の決まり (作業の色空間など) と、
/// 外側のグループのグレード (グループ化のあとに変えたもの) で掛かる
#[test]
fn a31_nested_clip_grades_with_outer_timeline() {
    let (mut ed, seq, vt, m) = timeline(Rational::integer(30));
    let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
    let c = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    let mut st = ed.project.sequence(&seq).unwrap().settings.clone();
    st.color_extended = true;
    st.color_groups = vec![color::ColorGroup { id: "g1".into(), name: "屋外".into(), pre: Default::default(), post: Default::default() }];
    ed.apply(Command::SetTimelineSettings { timeline_id: seq.clone(), settings: st, adjust: None }).unwrap();
    ed.apply(Command::SetClipColor { timeline_id: seq.clone(), clip_id: c.clone(), color: Some(ColorCorrection { exposure: 0.5, group: "g1".into(), ..Default::default() }) }).unwrap();
    ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: vec![c], name: "g".into() }).unwrap();
    // グループ化のあとで外側の作業の色空間とグループのグレードを変える
    let mut st = ed.project.sequence(&seq).unwrap().settings.clone();
    st.color_working = color::WorkingSpace::AcesCct;
    st.color_groups[0].post = ColorCorrection { saturation: -40.0, ..Default::default() };
    ed.apply(Command::SetTimelineSettings { timeline_id: seq.clone(), settings: st.clone(), adjust: None }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let f = v.frame_at(1.0);
    let LayerContent::Nested { frames, .. } = &first_layer(&f).content else { panic!() };
    let l = first_layer(frames);
    assert_eq!(l.grade_ctx.working, color::WorkingSpace::AcesCct, "作業の色空間は外側のもの");
    let inner_clip = ed.project.sequences.iter().find(|s| s.kind == SequenceKind::Group).unwrap().tracks[0].clips[0].color.clone().unwrap();
    assert_eq!(l.color.as_ref(), Some(&grade::with_group(&inner_clip, &st.color_groups)), "グループのグレードは外側のもの");
}

/// A64: 頭から置いたグループのクリップに切れ目のクロスディゾルブで入ると、前半も (中身の頭のフレームで止めて) 絵が出る。
/// マルチカメラのクリップも同じ
#[test]
fn a64_group_clip_has_handles_in_cross_dissolve() {
    let (mut ed, seq, vt, m) = timeline(Rational::integer(30));
    let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
    let a = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    let _ = a;
    // グループ (中は素材の 10〜14 秒) を 4 秒から頭 (source_in 0) で置く
    let tmp = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src, start: Rational::integer(4), source_in: Rational::integer(10), duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    let o = ed.apply(Command::GroupClips { timeline_id: seq.clone(), clip_ids: vec![tmp], name: "g".into() }).unwrap();
    let gc = o.created[1].clone();
    let s = ed.project.sequence(&seq).unwrap();
    let (ti, ci) = s.find_clip(&gc).unwrap();
    assert_eq!(s.tracks[ti].clips[ci].source_in, Rational::ZERO);
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: gc.clone(), edge: command::TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) }) }).unwrap();
    let total = |ed: &Editor, t: f64| -> f32 { TimelineView::new(&ed.project, &seq).unwrap().frame_at(t).iter().flat_map(|f| f.layers.iter()).map(|l| l.weight).sum() };
    // 切れ目の前 (3.75 秒): 前のクリップ 0.75 + グループ 0.25 = 1
    assert!((total(&ed, 3.75) - 1.0).abs() < 1e-3, "{}", total(&ed, 3.75));
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let f = v.frame_at(3.75);
    let nested = f[0].layers.iter().find_map(|l| match &l.content {
        LayerContent::Nested { frames, .. } => Some(media_time(frames).unwrap()),
        _ => None,
    });
    assert_eq!(nested, Some(10.0), "中身の頭のフレームで止める");
    // マルチカメラにしても同じ (アングルのクリップの頭)
    ed.apply(Command::SetClipMulticam { timeline_id: seq.clone(), clip_id: gc, multicam: true }).unwrap();
    assert!((total(&ed, 3.75) - 1.0).abs() < 1e-3, "{}", total(&ed, 3.75));
}

/// 素材を最後まで使ったクリップの後ろのクロスディゾルブ: 切れ目から先は、前のクリップを最後のフレームで止めて出す
#[test]
fn dissolve_after_whole_media_holds_last_frame() {
    let (mut ed, seq, vt, m) = timeline(Rational::integer(60));
    let src = ClipSource::Media { media_id: m, stream_index: None };
    ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(100), link: None }).unwrap();
    let b = ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt, source: src, start: Rational::integer(100), source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: b, edge: command::TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) }) }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    let times = |t: f64| -> Vec<f64> { v.frame_at(t).iter().flat_map(|f| f.layers.iter()).filter_map(|l| match &l.content { LayerContent::Media { time, .. } => Some(*time), _ => None }).collect() };
    let last = 100.0 - 1.0 / 60.0;
    assert!((times(100.25)[0] - last).abs() < 1e-9, "{:?}", times(100.25));
    assert!((times(99.75)[0] - 99.75).abs() < 1e-6);
    assert_eq!(times(99.75)[1], 0.0);
}

/// A63: 合成モードを「スクリーン」にしたクリップの黒を経由するトランジション・前にクリップのないガラスが割れるでも、
/// 足す単色・破片のレイヤーはクリップの合成モードなので、トラックの合成モードが途中で通常に変わらない
#[test]
fn a63_transition_solids_keep_clip_blend() {
    let (mut ed, seq, vt, m) = timeline(Rational::integer(30));
    let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
    let mut ids = Vec::new();
    for k in 0..2 {
        ids.push(ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: vt.clone(), source: src.clone(), start: Rational::integer(4 * k), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone());
    }
    for id in &ids {
        ed.apply(Command::SetClipBlend { timeline_id: seq.clone(), clip_id: id.clone(), blend: BlendMode::Screen }).unwrap();
    }
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: ids[1].clone(), edge: command::TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::DipToBlack, duration: Rational::integer(1) }) }).unwrap();
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: ids[0].clone(), edge: command::TransitionEdge::In, audio: false, transition: Some(Transition { kind: TransitionKind::GlassShatter, duration: Rational::integer(1) }) }).unwrap();
    let v = TimelineView::new(&ed.project, &seq).unwrap();
    for t in [0.3, 3.6, 3.9, 4.1, 4.4] {
        let f = v.frame_at(t);
        for l in &f[0].layers {
            assert_eq!(l.blend, BlendMode::Screen, "{t} 秒: {:?}", l.content);
        }
    }
}

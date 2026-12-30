use lemonteavideo_core::command::{Command, Editor, NewAngle};
use lemonteavideo_core::*;

/// 過去の全スキーマバージョンのファイルが読めること（互換性保証の要）。
/// スキーマを変更するたびに、変更前の代表的なファイルを tests/fixtures に追加すること。
#[test]
fn all_fixtures_load() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let path = e.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("ltvproj") {
            continue;
        }
        let s = std::fs::read_to_string(&path).unwrap();
        let (p, r) = io::load_from_str(&s).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(!r.newer_than_app);
        // 再保存して再読み込みしても同一
        let (p2, _) = io::load_from_str(&io::to_string(&p)).unwrap();
        assert_eq!(p.sequences, p2.sequences);
        assert_eq!(p.media, p2.media);
        assert_eq!(p.transcripts, p2.transcripts);
        n += 1;
    }
    assert!(n >= 1);
}

#[test]
fn fixture_v1_contents() {
    let s = include_str!("fixtures/v1_multicam.ltvproj");
    let (p, _) = io::load_from_str(s).unwrap();
    let mc = p.sequence("s3").unwrap();
    assert_eq!(mc.angles()[1].offset, Rational::new(1234, 1000));
    assert!(!mc.angles()[1].audio.enabled);
    // max(0 + 1200, 1.234 + 1180) = 1200
    assert_eq!(p.sequence_duration(mc), Rational::integer(1200));
    assert_eq!(p.media("m2").unwrap().info.as_ref().unwrap().video.as_ref().unwrap().pix_fmt, "yuv444p");
}

fn info(secs: i64) -> MediaInfo {
    MediaInfo { video_tracks: Vec::new(),
        duration: Rational::integer(secs),
        video: Some(VideoInfo {
            stream_index: 0,
            audio_streams: Vec::new(),
            codec: "hevc".into(),
            width: 7680,
            height: 4320,
            frame_rate: Rational::integer(60),
            pix_fmt: "yuv420p".into(),
            vfr_suspected: false,
            alpha: None,
            still: false,
            color_space: None, scan: None, sample_aspect: None, hdr: None,
            vr: Default::default(), turn: Default::default(), fill: None,
        }),
        audio: vec![AudioInfo { stream_index: 1, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None }],
    }
}

/// マルチカメラを作った直後に音声が有効なのは、最初の動画（映像のある素材）のアングルだけ。音声だけのファイルは除く。
/// アングルは映像のあるもの、続いて音声だけのもの（音声トラックだけ）の順
#[test]
fn multicam_initial_audio_is_first_video() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let mut audio_only = info(100);
    audio_only.video = None;
    let mut ids = vec![];
    for (i, inf) in [audio_only, info(100), info(100)].into_iter().enumerate() {
        ids.push(ed.apply(Command::AddMedia { path: format!("m{i}"), info: Some(inf), proxy: None, fingerprint: None }).unwrap().created[0].clone());
    }
    let mc = ed
        .apply(Command::CreateMulticam {
            name: "mc".into(),
            angles: ids.iter().map(|m| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None }).collect(),
            settings: None,
        })
        .unwrap()
        .created[0]
        .clone();
    let summary = |ed: &Editor| ed.project.sequence(&mc).unwrap().angles().iter().map(|a| (a.media_id.clone(), a.has_video, a.audio.enabled)).collect::<Vec<_>>();
    let want = vec![(ids[1].clone(), true, true), (ids[2].clone(), true, false), (ids[0].clone(), false, false)];
    assert_eq!(summary(&ed), want);
    // 映像トラック 2 本、音声トラック 3 本（組の音声はリンク）
    let s = ed.project.sequence(&mc).unwrap().clone();
    assert_eq!(s.tracks.iter().map(|t| t.kind).collect::<Vec<_>>(), vec![TrackKind::Video, TrackKind::Video, TrackKind::Audio, TrackKind::Audio, TrackKind::Audio]);
    // 音声トラックはアングルの順（組の音声、続いて音声だけのアングル）
    assert_eq!(s.tracks[2].angle.as_deref(), Some(s.tracks[0].id.as_str()));
    assert_eq!(s.tracks[3].angle.as_deref(), Some(s.tracks[1].id.as_str()));
    assert_eq!(s.tracks[4].angle, None);
    assert_eq!(s.tracks[0].clips[0].link, s.tracks[2].clips[0].link);
    assert!(s.tracks[0].clips[0].link.is_some());
    // 音声だけのアングルは映像に使えない
    let tl = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed }).unwrap();
    let only_audio = s.tracks[4].id.clone();
    assert!(ed.apply(Command::SwitchAngleAt { timeline_id: tl.created[0].clone(), track_id: tl.created[1].clone(), at: Rational::integer(5), angle_id: only_audio }).is_err());
    // 取り消すと消え、やり直すと同じ
    ed.undo();
    ed.undo();
    ed.redo();
    assert_eq!(summary(&ed), want);
}

/// 前の形式のマルチカメラ（映像トラックだけで、アングルの音声は映像トラックの素材から鳴らしていた）を読むと、
/// 組の音声トラックを足す。音声だけの素材のトラックは音声トラック（音声だけのアングル）になる
#[test]
fn multicam_audio_tracks_from_previous_format() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let mut audio_only = info(100);
    audio_only.video = None;
    let mut ids = vec![];
    for (i, inf) in [info(100), info(100), audio_only].into_iter().enumerate() {
        ids.push(ed.apply(Command::AddMedia { path: format!("m{i}"), info: Some(inf), proxy: None, fingerprint: None }).unwrap().created[0].clone());
    }
    let mc = ed
        .apply(Command::CreateMulticam { name: "mc".into(), angles: ids.iter().map(|m| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None }).collect(), settings: None })
        .unwrap()
        .created[0]
        .clone();
    // 前の形式に戻す: 音声トラックを消し、音声だけの素材は映像トラックに。アングルの音声の設定は映像トラックに
    let mut v: serde_json::Value = serde_json::from_str(&io::to_string(&ed.project)).unwrap();
    let seq = v["timelines"].as_array_mut().unwrap().iter_mut().find(|s| s["id"] == mc.as_str()).unwrap();
    let tracks = seq["tracks"].as_array_mut().unwrap();
    let mut ao = tracks.iter().find(|t| t["kind"] == "audio" && t.get("angle").is_none()).unwrap().clone();
    tracks.retain(|t| t["kind"] == "video");
    ao["kind"] = "video".into();
    tracks.push(ao);
    tracks[0]["gain_db"] = (-6.0).into();
    tracks[1]["audio_off"] = true.into();
    tracks[2]["audio_off"] = true.into();
    for t in tracks.iter_mut() {
        for c in t["clips"].as_array_mut().unwrap() {
            c.as_object_mut().unwrap().remove("link");
        }
    }
    let (p, _) = io::load_from_str(&v.to_string()).unwrap();
    let s = p.sequence(&mc).unwrap();
    let kinds: Vec<(TrackKind, Option<String>, bool, f64)> = s.tracks.iter().map(|t| (t.kind, t.angle.clone(), t.muted, t.gain_db)).collect();
    let (v0, v1, a2) = (s.tracks[0].id.clone(), s.tracks[1].id.clone(), s.tracks[4].id.clone());
    assert_eq!(
        kinds,
        vec![
            (TrackKind::Video, None, false, 0.0),
            (TrackKind::Video, None, false, 0.0),
            (TrackKind::Audio, Some(v0.clone()), false, -6.0),
            (TrackKind::Audio, Some(v1.clone()), true, 0.0),
            (TrackKind::Audio, None, true, 0.0),
        ]
    );
    // 映像と音声のクリップはリンク
    assert!(s.tracks[0].clips[0].link.is_some());
    assert_eq!(s.tracks[0].clips[0].link, s.tracks[2].clips[0].link);
    let a = s.angle(&v0).unwrap();
    assert_eq!((a.audio.enabled, a.audio.gain_db), (true, -6.0));
    assert!(!s.angle(&a2).unwrap().has_video);
    // 保存し直しても同じ（もう変換しない）
    let (p2, _) = io::load_from_str(&io::to_string(&p)).unwrap();
    assert_eq!(p.sequences, p2.sequences);
}

#[test]
fn multicam_switching_flow() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let mut ids = vec![];
    for i in 0..3 {
        let o = ed
            .apply(Command::AddMedia { path: format!("cam{i}.mov"), info: Some(info(100)), proxy: None, fingerprint: None })
            .unwrap();
        ids.push(o.created[0].clone());
    }
    // オフセット 2, 0, 5 → 正規化されて 2, 0, 5（最小 0）
    let mc = ed
        .apply(Command::CreateMulticam {
            name: "mc".into(),
            angles: ids
                .iter()
                .zip([2, 0, 5])
                .map(|(m, o)| NewAngle { media_id: m.clone(), name: None, offset: Rational::integer(o), vr: None })
                .collect(),
            settings: None,
        })
        .unwrap()
        .created[0]
        .clone();
    let tl = ed
        .apply(Command::CreateMulticamTimeline { name: "edit".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed })
        .unwrap();
    let (seq, vtrack) = (tl.created[0].clone(), tl.created[1].clone());
    let angles: Vec<String> = ed.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
    assert_eq!(ed.project.sequence_duration(ed.project.sequence(&seq).unwrap()), Rational::integer(105));

    // 再生中に 10 秒で Cam2、30 秒で Cam3、10 秒で再度 Cam3（同じ位置なら分割せず変更のみ）
    for (at, a) in [(10, 1), (30, 2), (10, 2)] {
        ed.apply(Command::SwitchAngleAt {
            timeline_id: seq.clone(),
            track_id: vtrack.clone(),
            at: Rational::integer(at),
            angle_id: angles[a].clone(),
        })
        .unwrap();
    }
    let clips = &ed.project.sequence(&seq).unwrap().track(&vtrack).unwrap().clips;
    let summary: Vec<(i64, i64, String)> = clips
        .iter()
        .map(|c| match &c.source {
            ClipSource::Sequence { angle_id, .. } => (c.start.num(), c.duration.num(), angle_id.clone().unwrap()),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(
        summary,
        vec![(0, 10, angles[0].clone()), (10, 20, angles[2].clone()), (30, 75, angles[2].clone())]
    );
    assert_eq!(clips[1].source_in, Rational::integer(10));

    // Undo で 1 手戻る
    assert!(ed.undo());
    let clips = &ed.project.sequence(&seq).unwrap().track(&vtrack).unwrap().clips;
    assert!(matches!(&clips[1].source, ClipSource::Sequence { angle_id: Some(a), .. } if *a == angles[1]));
    assert!(ed.redo());

    // 同じアングルへの切り替えは分割しない
    let n_before = ed.project.sequence(&seq).unwrap().track(&vtrack).unwrap().clips.len();
    ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vtrack.clone(), at: Rational::integer(50), angle_id: angles[2].clone() })
        .unwrap();
    assert_eq!(ed.project.sequence(&seq).unwrap().track(&vtrack).unwrap().clips.len(), n_before);

    // 範囲外の分割はエラーで、プロジェクトは変わらない
    let before = ed.project.clone();
    assert!(ed.apply(Command::SplitClip { timeline_id: seq.clone(), clip_id: "c999".into(), at: Rational::integer(1) }).is_err());
    assert_eq!(before, ed.project);
}

#[test]
fn command_json_is_ai_friendly() {
    let json = r#"{"op":"switch_angle_at","timeline_id":"s6","track_id":"t7","at":"601/60","angle_id":"a5"}"#;
    let c: Command = serde_json::from_str(json).unwrap();
    assert!(matches!(c, Command::SwitchAngleAt { at, .. } if at == Rational::new(601, 60)));
}

#[test]
fn merged_and_batch_undo() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    let a1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed
        .apply(Command::AddClip { timeline_id: s.clone(), track_id: v1.clone(), source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None })
        .unwrap()
        .created[0]
        .clone();
    let rev = ed.revision;
    // ドラッグ中の連続した変更は 1 回の Undo
    for x in 1..=10 {
        let tf = Transform { x: x as f64, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
        ed.apply_merged(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c.clone(), transform: Some(tf) }, "drag").unwrap();
    }
    assert!(ed.revision >= rev + 10);
    assert!(ed.undo());
    let clip = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks.iter().flat_map(|t| t.clips.iter()).find(|x| x.id == c).cloned().unwrap();
    assert!(clip(&ed).transform.is_none());
    // 別トラックへ移動（映像 → 映像は可、映像 → 音声は不可）
    ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: Rational::integer(2), track_id: Some(v2.clone()) }).unwrap();
    assert_eq!(ed.project.sequence(&s).unwrap().track(&v2).unwrap().clips.len(), 1);
    assert!(ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: Rational::integer(2), track_id: Some(a1.clone()) }).is_err());
    // まとめて適用: 失敗したら全部取り消し
    let before = ed.project.clone();
    let r = ed.apply_batch(vec![
        Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(1), name: "x".into(), comment: String::new() },
        Command::DeleteClip { timeline_id: s.clone(), clip_id: "nope".into() },
    ]);
    assert!(r.is_err());
    assert_eq!(ed.project, before);
    ed.apply_batch(vec![
        Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(1), name: "x".into(), comment: String::new() },
        Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(2), name: "y".into(), comment: String::new() },
    ])
    .unwrap();
    assert_eq!(ed.project.sequence(&s).unwrap().markers.len(), 2);
    assert!(ed.undo());
    assert_eq!(ed.project.sequence(&s).unwrap().markers.len(), 0);
}

#[test]
fn split_keeps_edges_and_relinks() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed
        .apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: Some("L".into()) })
        .unwrap()
        .created[0]
        .clone();
    let tr = Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) });
    for edge in [command::TransitionEdge::In, command::TransitionEdge::Out] {
        ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: c.clone(), edge, audio: false, transition: tr }).unwrap();
    }
    let right = ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: c.clone(), at: Rational::integer(4) }).unwrap().created[0].clone();
    let t = ed.project.sequence(&s).unwrap().track(&v).unwrap().clone();
    let (l, r) = (&t.clips[0], &t.clips[1]);
    assert_eq!(r.id, right);
    // 頭のトランジションは左、末尾は右に残る（分割位置にディゾルブはできない）
    assert!(l.transition_in.is_some() && l.transition_out.is_none());
    assert!(r.transition_in.is_none() && r.transition_out.is_some());
    // リンクは右側だけ新しい値
    assert_eq!(l.link.as_deref(), Some("L"));
    assert!(r.link.as_deref().is_some_and(|x| x != "L"));
}

/// 複数のクリップをまとめて動かす: 一緒に動く 2 つの間の切れ目のトランジションは残る。重なるなら何も変えない
#[test]
fn move_clips_together_keeps_cut() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let a = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let b = ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: a.clone(), at: Rational::integer(4) }).unwrap().created[0].clone();
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text, start: Rational::integer(20), source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone();
    let tr = Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) });
    ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: b.clone(), edge: command::TransitionEdge::In, audio: false, transition: tr }).unwrap();
    ed.apply(Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![a.clone(), b.clone()], marker_ids: vec![], offset: Rational::integer(3) }).unwrap();
    let t = ed.project.sequence(&s).unwrap().track(&v).unwrap().clone();
    assert_eq!((t.clips[0].start, t.clips[1].start), (Rational::integer(3), Rational::integer(7)));
    assert!(t.clips[1].transition_in.is_some(), "一緒に動いた切れ目のトランジションは残る");
    // c に重なる → 失敗して何も変わらない
    assert!(ed.apply(Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![a.clone(), b.clone()], marker_ids: vec![], offset: Rational::integer(8) }).is_err());
    assert_eq!(ed.project.sequence(&s).unwrap().track(&v).unwrap().clips[0].start, Rational::integer(3));
    // 0 秒より前は失敗
    assert!(ed.apply(Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![a.clone(), c], marker_ids: vec![], offset: Rational::integer(-4) }).is_err());
    // マーカーも一緒に
    let m = ed.apply(Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(5), name: "m".into(), comment: String::new() }).unwrap().created[0].clone();
    ed.apply(Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![a.clone()], marker_ids: vec![m.clone()], offset: Rational::integer(-2) }).unwrap();
    let sq = ed.project.sequence(&s).unwrap();
    assert_eq!((sq.find_clip(&a).map(|(t, c)| sq.tracks[t].clips[c].start), sq.markers[0].time), (Some(Rational::integer(1)), Rational::integer(3)));
    assert!(ed.apply(Command::MoveClips { timeline_id: s.clone(), clip_ids: vec![], marker_ids: vec![m], offset: Rational::integer(-4) }).is_err());
}

/// 切れ目のトランジションは、移動・トリムで切れ目が離れたら外れる（くっついたままの移動・接したままのトリムでは残る）
#[test]
fn cut_transition_dropped_when_cut_separates() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let right = ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: c.clone(), at: Rational::integer(4) }).unwrap().created[0].clone();
    let set = |ed: &mut Editor| {
        let tr = Some(Transition { kind: TransitionKind::CrossDissolve, duration: Rational::integer(1) });
        ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: right.clone(), edge: command::TransitionEdge::In, audio: false, transition: tr }).unwrap();
        ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: right.clone(), edge: command::TransitionEdge::In, audio: true, transition: Some(Transition { kind: TransitionKind::ConstantPower, duration: Rational::integer(1) }) }).unwrap();
    };
    let has = |ed: &Editor| {
        let t = ed.project.sequence(&s).unwrap().track(&v).unwrap();
        let r = t.clips.iter().find(|x| x.id == right).unwrap();
        (r.transition_in.is_some(), r.audio_transition_in.is_some())
    };
    set(&mut ed);
    // 後ろのクリップを離す
    ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: right.clone(), start: Rational::integer(5), track_id: None }).unwrap();
    assert_eq!(has(&ed), (false, false));
    // 戻して付け直し、前のクリップを離す
    ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: right.clone(), start: Rational::integer(4), track_id: None }).unwrap();
    set(&mut ed);
    ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: Rational::ZERO, track_id: None }).unwrap();
    assert_eq!(has(&ed), (true, true), "動いていなければ残る");
    ed.apply(Command::TrimClip { timeline_id: s.clone(), clip_id: c.clone(), start: None, source_in: None, duration: Some(Rational::integer(3)) }).unwrap();
    assert_eq!(has(&ed), (false, false), "前のクリップを短くして離れた");
    // Undo で元に戻る
    assert!(ed.undo());
    assert_eq!(has(&ed), (true, true));
    // 接したままのトリム (後ろのクリップの末尾) では残る
    ed.apply(Command::TrimClip { timeline_id: s.clone(), clip_id: right.clone(), start: None, source_in: None, duration: Some(Rational::integer(5)) }).unwrap();
    assert_eq!(has(&ed), (true, true));
}

#[test]
fn edit_marker_and_sequence_settings() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let m = ed.apply(Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(5), name: "a".into(), comment: String::new() }).unwrap().created[0].clone();
    ed.apply(Command::EditMarker { timeline_id: s.clone(), marker_id: m.clone(), name: Some("サビ".into()), comment: None, color: Some("red".into()), time: Some(Rational::integer(7)), chapter: Some(false), duration: Some(Rational::integer(3)) }).unwrap();
    let mk = &ed.project.sequence(&s).unwrap().markers[0];
    assert_eq!((mk.name.as_str(), mk.color.as_deref(), mk.time, mk.chapter, mk.end()), ("サビ", Some("red"), Rational::integer(7), false, Rational::integer(10)));
    assert!(ed.apply(Command::EditMarker { timeline_id: s.clone(), marker_id: m.clone(), name: None, comment: None, color: Some("pink".into()), time: None, chapter: None, duration: None }).is_err());
    ed.apply(Command::EditMarker { timeline_id: s.clone(), marker_id: m, name: None, comment: None, color: Some(String::new()), time: None, chapter: None, duration: None }).unwrap();
    assert_eq!(ed.project.sequence(&s).unwrap().markers[0].color, None);
    let st = SequenceSettings { width: 7680, height: 4320, frame_rate: Rational::new(60000, 1001), sample_rate: 48000, color_space: ColorSpace::Bt2020Hlg, chroma: Chroma::Yuv444, loudness: MasterLoudness { target_lufs: Some(-16.0), peak_db: Some(-2.0) }, audio_processing: AudioProcessing::Float64, audio_layout: AudioLayout::L5_1, bit_depth: BitDepth::Ten, color_extended: true, edit_extended: true, non_drop_frame: true, ..Default::default() };
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st.clone(), adjust: None }).unwrap();
    assert_eq!(ed.project.sequence(&s).unwrap().settings, st);
    assert!(ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { width: 1919, ..st }, adjust: None }).is_err());
    // 保存して読み直しても同じ（色空間・マーカーの色）
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.sequences, ed.project.sequences);
}

#[test]
fn chroma_from_pix_fmt() {
    assert_eq!(Chroma::from_pix_fmt("yuv444p"), Chroma::Yuv444);
    assert_eq!(Chroma::from_pix_fmt("yuv444p10le"), Chroma::Yuv444);
    assert_eq!(Chroma::from_pix_fmt("gbrp"), Chroma::Yuv444);
    assert_eq!(Chroma::from_pix_fmt("yuv420p"), Chroma::Yuv420);
    assert_eq!(Chroma::from_pix_fmt("nv12"), Chroma::Yuv420);
    assert_eq!(Chroma::from_pix_fmt("p010le"), Chroma::Yuv420);
    for f in ["yuv422p", "yuv422p10le", "uyvy422", "yuyv422", "nv16", "p210le", "p216le", "y210le", "v210", "yuvj422p"] {
        assert_eq!(Chroma::from_pix_fmt(f), Chroma::Yuv422, "{f}");
    }
    // 既定の 4:2:0 は保存しない（古いファイルと同じ見た目）
    let s = serde_json::to_string(&SequenceSettings::default()).unwrap();
    assert!(!s.contains("chroma"), "{s}");
}
/// マルチカメラの音声を区間ごとに 1 つのアングルへ（「この曲だけ別のカメラの音声」）
#[test]
fn multicam_audio_ranges() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let ids: Vec<String> = (0..2)
        .map(|i| ed.apply(Command::AddMedia { path: format!("cam{i}.mov"), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone())
        .collect();
    let mc = ed
        .apply(Command::CreateMulticam {
            name: "mc".into(),
            angles: ids.iter().map(|m| NewAngle { media_id: m.clone(), name: None, offset: Rational::ZERO, vr: None }).collect(),
            settings: None,
        })
        .unwrap()
        .created[0]
        .clone();
    let tl = ed.apply(Command::CreateMulticamTimeline { name: "e".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed }).unwrap();
    let (seq, vt) = (tl.created[0].clone(), tl.created[1].clone());
    let a: Vec<String> = ed.project.sequence(&mc).unwrap().angles().iter().map(|a| a.id.clone()).collect();
    // 映像のカット（20 秒）
    ed.apply(Command::SwitchAngleAt { timeline_id: seq.clone(), track_id: vt.clone(), at: Rational::integer(20), angle_id: a[1].clone() }).unwrap();
    let modes = |ed: &Editor| -> Vec<(i64, i64, MulticamAudioMode)> {
        ed.project.sequence(&seq).unwrap().track(&vt).unwrap().clips.iter().map(|c| match &c.source {
            ClipSource::Sequence { audio_mode, .. } => (c.start.num(), c.end().num(), audio_mode.clone()),
            _ => unreachable!(),
        }).collect()
    };
    // 5 秒以降をアングル 1 の音声に（終わり省略 → 続く同じ扱いのクリップすべて。映像のカットをまたぐ）
    let one = MulticamAudioMode::Angle(a[0].clone());
    ed.apply(Command::SetMulticamAudioRange { timeline_id: seq.clone(), track_id: vt.clone(), start: Rational::integer(5), end: None, audio_mode: one.clone() }).unwrap();
    use MulticamAudioMode::Mixed;
    assert_eq!(modes(&ed), vec![(0, 5, Mixed), (5, 20, one.clone()), (20, 100, one.clone())]);
    // 「この曲だけ」: 30〜40 秒をアングル 2 の音声に
    let two = MulticamAudioMode::Angle(a[1].clone());
    ed.apply(Command::SetMulticamAudioRange { timeline_id: seq.clone(), track_id: vt.clone(), start: Rational::integer(30), end: Some(Rational::integer(40)), audio_mode: two.clone() }).unwrap();
    assert_eq!(modes(&ed), vec![(0, 5, Mixed), (5, 20, one.clone()), (20, 30, one.clone()), (30, 40, two.clone()), (40, 100, one.clone())]);
    // 存在しないアングルは失敗し、何も変わらない
    let before = modes(&ed);
    assert!(ed.apply(Command::SetMulticamAudioRange { timeline_id: seq.clone(), track_id: vt.clone(), start: Rational::integer(50), end: None, audio_mode: MulticamAudioMode::Angle("zz".into()) }).is_err());
    assert_eq!(modes(&ed), before);
    // JSON の形
    assert_eq!(serde_json::to_string(&one).unwrap(), format!("{{\"angle\":\"{}\"}}", a[0]));
    assert_eq!(serde_json::to_string(&Mixed).unwrap(), "\"mixed\"");
}

/// 一覧の並び替え: 渡した順に before の前へ。ほかの並びは変わらず、元に戻せる
#[test]
fn reorder_media_and_timelines() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m: Vec<String> = (0..4).map(|i| ed.apply(Command::AddMedia { path: format!("{i}"), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone()).collect();
    let order = |ed: &Editor| ed.project.media.iter().map(|m| m.path.clone()).collect::<String>();
    ed.apply(Command::ReorderMedia { media_ids: vec![m[3].clone(), m[1].clone()], before: Some(m[0].clone()) }).unwrap();
    assert_eq!(order(&ed), "3102");
    ed.apply(Command::ReorderMedia { media_ids: vec![m[3].clone()], before: None }).unwrap();
    assert_eq!(order(&ed), "1023");
    assert!(ed.apply(Command::ReorderMedia { media_ids: vec![m[0].clone()], before: Some(m[0].clone()) }).is_err());
    assert!(ed.apply(Command::ReorderMedia { media_ids: vec!["m99".into()], before: None }).is_err());
    assert_eq!(order(&ed), "1023");
    ed.undo();
    assert_eq!(order(&ed), "3102");
    let t: Vec<String> = (0..2).map(|i| ed.apply(Command::CreateTimeline { name: format!("{i}"), settings: None }).unwrap().created[0].clone()).collect();
    ed.apply(Command::ReorderTimelines { timeline_ids: vec![t[1].clone()], before: Some(t[0].clone()) }).unwrap();
    assert_eq!(ed.project.sequences.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [t[1].clone(), t[0].clone()]);
    // フォルダも同じ。入っている所は変わらず、保存しても並びが残る
    let f: Vec<String> = ["a", "b", "c"].iter().map(|n| ed.apply(Command::AddFolder { name: n.to_string(), parent: None }).unwrap().created[0].clone()).collect();
    ed.apply(Command::MoveToFolder { media_ids: vec![], folder_ids: vec![f[2].clone()], folder: Some(f[0].clone()) }).unwrap();
    ed.apply(serde_json::from_value(serde_json::json!({"op": "reorder_folders", "folder_ids": [f[2], f[1]], "before": f[0]})).unwrap()).unwrap();
    let (saved, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(saved.folders.iter().map(|x| (x.name.as_str(), x.parent.is_some())).collect::<Vec<_>>(), [("c", true), ("b", false), ("a", false)]);
    assert!(ed.apply(Command::ReorderFolders { folder_ids: vec!["f99".into()], before: None }).is_err());
}

/// 画面の状態 (view) は保存して読み直しても同じ。ないファイルには書かない
#[test]
fn view_state_round_trip() {
    let mut p = Project::new("t", SequenceSettings::default());
    assert!(!io::to_string(&p).contains("\"view\""));
    p.view = Some(lemonteavideo_core::project::ViewState { open_timelines: vec!["s1".into(), "s2".into()], current: "s2".into(), selected_clips: vec!["c3".into()], ..Default::default() });
    // 再生位置が全部先頭なら書かない (今までのファイルと同じ形)
    assert!(!io::to_string(&p).contains("playheads"));
    p.view.as_mut().unwrap().playheads = [("s1".into(), Rational::new(1001, 30)), ("s2".into(), Rational::integer(7))].into();
    let (q, r) = io::load_from_str(&io::to_string(&p)).unwrap();
    assert_eq!(q.view, p.view);
    assert!(r.kept_unknown.is_empty());
}

/// 素材のフォルダ: 作る・入れ子・移す・自分の中へは移せない・消すと中身はひとつ上へ
#[test]
fn media_folders() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let f1 = ed.apply(Command::AddFolder { name: "撮影".into(), parent: None }).unwrap().created[0].clone();
    let f2 = ed.apply(Command::AddFolder { name: "音声".into(), parent: Some(f1.clone()) }).unwrap().created[0].clone();
    ed.apply(Command::MoveToFolder { media_ids: vec![m.clone()], folder_ids: vec![], folder: Some(f2.clone()) }).unwrap();
    assert_eq!(ed.project.media(&m).unwrap().folder.as_deref(), Some(f2.as_str()));
    assert!(ed.project.folder_within(&f2, &f1));
    // 親を子の中へは移せない
    assert!(ed.apply(Command::MoveToFolder { media_ids: vec![], folder_ids: vec![f1.clone()], folder: Some(f2.clone()) }).is_err());
    ed.apply(Command::RenameFolder { folder_id: f2.clone(), name: "録音".into() }).unwrap();
    // 保存し直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.folders, ed.project.folders);
    assert_eq!(p2.media[0].folder.as_deref(), Some(f2.as_str()));
    // 消すと中身は f1 へ
    ed.apply(Command::RemoveFolder { folder_id: f2.clone(), contents: false }).unwrap();
    assert_eq!(ed.project.media(&m).unwrap().folder.as_deref(), Some(f1.as_str()));
    assert_eq!(ed.project.folders.len(), 1);
}

/// 書き出しのピークは、ラウドネスを揃えたクリップがあるときだけオン（最初の 1 つでオン、最後の 1 つを外すとオフ）
#[test]
fn export_peak_follows_clip_loudness() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(10), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }] };
    let m = ed.apply(Command::AddMedia { path: "a.wav".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let mut ids = Vec::new();
    for i in 0..2 {
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at.clone(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: Rational::integer(i * 5), source_in: Rational::integer(0), duration: Rational::integer(5), link: None }).unwrap();
        ids.push(ed.project.sequence(&seq).unwrap().tracks[0].clips[i as usize].id.clone());
    }
    let peak = |ed: &Editor| ed.project.sequence(&seq).unwrap().settings.loudness.peak_db;
    let set = |ed: &mut Editor, id: &str, on: bool| {
        ed.apply(Command::SetClipLoudness { timeline_id: seq.clone(), clip_id: id.into(), target: on.then_some(LoudnessTarget { integrated_lufs: -14.0 }) }).unwrap();
    };
    assert_eq!(peak(&ed), None);
    set(&mut ed, &ids[0], true);
    assert_eq!(peak(&ed), Some(DEFAULT_PEAK_DB));
    set(&mut ed, &ids[1], true);
    set(&mut ed, &ids[0], false);
    assert_eq!(peak(&ed), Some(DEFAULT_PEAK_DB), "まだ 1 つ残っている");
    set(&mut ed, &ids[1], false);
    assert_eq!(peak(&ed), None);
    // 取り消すと戻る
    ed.undo();
    assert_eq!(peak(&ed), Some(DEFAULT_PEAK_DB));
}

#[test]
fn remove_media() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let a = ed.apply(Command::AddMedia { path: "dir/a.mov".into(), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let b = ed.apply(Command::AddMedia { path: "dir/b.mov".into(), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let c = ed.apply(Command::AddMedia { path: "dir/c.mov".into(), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    ed.apply(Command::AddTranscript { media_id: b.clone(), stream_index: None, range_start: Rational::ZERO, range_end: Rational::integer(10), language: "ja".into(), model: String::new(), segments: vec![] }).unwrap();
    // タイムラインに置いた素材は外せない（いっしょに選んだほかの素材も外さない）
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v1, source: ClipSource::Media { media_id: c.clone(), stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    // 置いている素材 (used_media_ids。素材パネルの「未使用」の印) は c だけ
    assert_eq!(ed.project.used_media_ids(), std::collections::HashSet::from([c.clone()]));
    let e = ed.apply(Command::RemoveMedia { media_ids: vec![a.clone(), c.clone()] }).unwrap_err();
    assert!(e.to_string().contains("c.mov") && e.to_string().contains("tl"), "{e}");
    assert_eq!(ed.project.media.len(), 3);
    // 置いていない素材は外せる。文字起こしもいっしょに消える。元に戻せる
    ed.apply(Command::RemoveMedia { media_ids: vec![a.clone(), b.clone()] }).unwrap();
    assert_eq!(ed.project.media.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![c.clone()]);
    assert!(ed.project.transcripts.is_empty());
    assert!(ed.undo());
    assert_eq!(ed.project.media.len(), 3);
    assert_eq!(ed.project.transcripts.len(), 1);
    // ない素材は断る
    assert!(ed.apply(Command::RemoveMedia { media_ids: vec!["m999".into()] }).is_err());
}

#[test]
fn remove_folder_with_contents() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let add = |ed: &mut Editor, p: &str| ed.apply(Command::AddMedia { path: p.into(), info: Some(info(10)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let a = add(&mut ed, "a.mov");
    let b = add(&mut ed, "b.mov");
    let out = add(&mut ed, "out.mov");
    let f1 = ed.apply(Command::AddFolder { name: "撮影".into(), parent: None }).unwrap().created[0].clone();
    let f2 = ed.apply(Command::AddFolder { name: "中".into(), parent: Some(f1.clone()) }).unwrap().created[0].clone();
    let other = ed.apply(Command::AddFolder { name: "別".into(), parent: None }).unwrap().created[0].clone();
    ed.apply(Command::MoveToFolder { media_ids: vec![a.clone()], folder_ids: vec![], folder: Some(f1.clone()) }).unwrap();
    ed.apply(Command::MoveToFolder { media_ids: vec![b.clone()], folder_ids: vec![], folder: Some(f2.clone()) }).unwrap();
    // 中の素材が置かれていれば断る（何も消さない）
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v1, source: ClipSource::Media { media_id: b.clone(), stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone();
    assert!(ed.apply(Command::RemoveFolder { folder_id: f1.clone(), contents: true }).is_err());
    assert_eq!((ed.project.media.len(), ed.project.folders.len()), (3, 3));
    ed.apply(Command::DeleteClip { timeline_id: s.clone(), clip_id: c }).unwrap();
    // 入れ子のフォルダと中の素材もいっしょに消える。ほかは残る。元に戻せる
    ed.apply(Command::RemoveFolder { folder_id: f1.clone(), contents: true }).unwrap();
    assert_eq!(ed.project.media.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![out.clone()]);
    assert_eq!(ed.project.folders.iter().map(|f| f.id.clone()).collect::<Vec<_>>(), vec![other.clone()]);
    assert!(ed.undo());
    assert_eq!((ed.project.media.len(), ed.project.folders.len()), (3, 3));
}

#[test]
fn swap_clips() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let v2 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
    let a1 = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let r = Rational::integer;
    let add = |ed: &mut Editor, track: &str, start: i64, dur: i64, link: Option<&str>| {
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: track.into(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: r(start), source_in: r(0), duration: r(dur), link: link.map(Into::into) }).unwrap().created[0].clone()
    };
    // V1: A [0,4) B [4,7) C [7,9)、A1: A の音声 [0,4)、B の音声 [4,7)
    let a = add(&mut ed, &v1, 0, 4, Some("la"));
    let b = add(&mut ed, &v1, 4, 3, Some("lb"));
    let c = add(&mut ed, &v1, 7, 2, None);
    let aa = add(&mut ed, &a1, 0, 4, Some("la"));
    let ba = add(&mut ed, &a1, 4, 3, Some("lb"));
    let x = add(&mut ed, &v2, 20, 4, None);
    let at = |ed: &Editor, id: &str| {
        let sq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = sq.find_clip(id).unwrap();
        (sq.tracks[ti].id.clone(), sq.tracks[ti].clips[ci].start)
    };
    let swap = |a: &str, b: &str, linked: bool| Command::SwapClips { timeline_id: s.clone(), clip_a: a.into(), clip_b: b.into(), linked };
    // 同じトラック: 外側の範囲 [0,7) を保って並びが入れ替わる。リンクした音声も
    ed.apply(swap(&a, &b, true)).unwrap();
    assert_eq!(at(&ed, &b), (v1.clone(), r(0)));
    assert_eq!(at(&ed, &a), (v1.clone(), r(3)));
    assert_eq!(at(&ed, &ba), (a1.clone(), r(0)));
    assert_eq!(at(&ed, &aa), (a1.clone(), r(3)));
    assert_eq!(at(&ed, &c), (v1.clone(), r(7)));
    assert!(ed.undo());
    // 別のトラック: トラックだけ入れ替わり、置かれている時刻はそのまま（同期がずれない）。時刻が変わらないのでリンクした音声も動かない
    ed.apply(swap(&a, &x, true)).unwrap();
    assert_eq!(at(&ed, &a), (v2.clone(), r(0)));
    assert_eq!(at(&ed, &x), (v1.clone(), r(20)));
    assert_eq!(at(&ed, &aa), (a1.clone(), r(0)));
    assert!(ed.undo());
    // ほかのクリップと重なるなら入れ替えない: B [4,7) を V2 に移すと Z [5,6) と重なる
    let z = add(&mut ed, &v2, 5, 1, None);
    assert!(ed.apply(swap(&b, &x, true)).is_err());
    assert_eq!(at(&ed, &b), (v1.clone(), r(4)));
    let plan = lemonteavideo_core::command::swap_plan(ed.project.sequence(&s).unwrap(), &a, &x, true).unwrap();
    assert!(!plan.partners_kept);
    let _ = z;
    // linked: false ならリンクしたクリップは動かさない
    assert!(ed.undo());
    ed.apply(swap(&a, &b, false)).unwrap();
    assert_eq!(at(&ed, &aa), (a1.clone(), r(0)));
    // 映像と音声は入れ替えない
    assert!(ed.apply(swap(&a, &aa, true)).is_err());
}

#[test]
fn swap_clips_linked_tracks() {
    // 別のトラックどうしの入れ替え: リンクした音声もトラックを入れ替える（時刻はそのまま）。重なるときは音声は動かさない
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let mut track = |kind: TrackKind, name: &str| ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: name.into() }).unwrap().created[0].clone();
    let (v1, v2, a1, a2) = (track(TrackKind::Video, "V1"), track(TrackKind::Video, "V2"), track(TrackKind::Audio, "A1"), track(TrackKind::Audio, "A2"));
    let r = Rational::integer;
    let add = |ed: &mut Editor, track: &str, start: i64, dur: i64, link: Option<&str>| {
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: track.into(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: r(start), source_in: r(start), duration: r(dur), link: link.map(Into::into) }).unwrap().created[0].clone()
    };
    let at = |ed: &Editor, id: &str| {
        let sq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = sq.find_clip(id).unwrap();
        (sq.tracks[ti].id.clone(), sq.tracks[ti].clips[ci].start)
    };
    let a = add(&mut ed, &v1, 0, 4, Some("la"));
    let aa = add(&mut ed, &a1, 0, 4, Some("la"));
    let b = add(&mut ed, &v2, 2, 3, Some("lb"));
    let ba = add(&mut ed, &a2, 2, 3, Some("lb"));
    let swap = Command::SwapClips { timeline_id: s.clone(), clip_a: a.clone(), clip_b: b.clone(), linked: true };
    ed.apply(swap.clone()).unwrap();
    assert_eq!(at(&ed, &a), (v2.clone(), r(0)));
    assert_eq!(at(&ed, &b), (v1.clone(), r(2)));
    assert_eq!(at(&ed, &aa), (a2.clone(), r(0)));
    assert_eq!(at(&ed, &ba), (a1.clone(), r(2)));
    assert!(ed.undo());
    // A2 の [0,1) にほかのクリップがあると A の音声を移せないので、音声は両方とも動かさない
    add(&mut ed, &a2, 0, 1, None);
    let plan = lemonteavideo_core::command::swap_plan(ed.project.sequence(&s).unwrap(), &a, &b, true).unwrap();
    assert!(plan.partners_kept);
    ed.apply(swap).unwrap();
    assert_eq!(at(&ed, &a), (v2.clone(), r(0)));
    assert_eq!(at(&ed, &aa), (a1.clone(), r(0)));
    assert_eq!(at(&ed, &ba), (a2.clone(), r(2)));
}

#[test]
fn paste_clips() {
    use lemonteavideo_core::command::PastedClip;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s1 = ed.apply(Command::CreateTimeline { name: "a".into(), settings: None }).unwrap().created[0].clone();
    let s2 = ed.apply(Command::CreateTimeline { name: "b".into(), settings: None }).unwrap().created[0].clone();
    let v1 = ed.apply(Command::AddTrack { timeline_id: s1.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let a1 = ed.apply(Command::AddTrack { timeline_id: s1.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let w1 = ed.apply(Command::AddTrack { timeline_id: s2.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let r = Rational::integer;
    let add = |ed: &mut Editor, s: &str, track: &str, start: i64, dur: i64, link: Option<&str>| {
        ed.apply(Command::AddClip { timeline_id: s.into(), track_id: track.into(), source: ClipSource::Media { media_id: m.clone(), stream_index: None }, start: r(start), source_in: r(1), duration: r(dur), link: link.map(Into::into) }).unwrap().created[0].clone()
    };
    let v = add(&mut ed, &s1, &v1, 2, 3, Some("l"));
    let a = add(&mut ed, &s1, &a1, 2, 3, Some("l"));
    // 貼り付け先の V1 の [10,12) にはすでにクリップがある
    add(&mut ed, &s2, &w1, 10, 2, None);
    let copy = |id: &str, kind: TrackKind| {
        let sq = ed.project.sequence(&s1).unwrap();
        let (ti, ci) = sq.find_clip(id).unwrap();
        let mut c = sq.tracks[ti].clips[ci].clone();
        c.start = c.start - r(2);
        PastedClip { kind, track: 0, clip: c, color_group: None }
    };
    let clips = vec![copy(&v, TrackKind::Video), copy(&a, TrackKind::Audio)];
    let paste = |at: i64| Command::PasteClips { timeline_id: s2.clone(), at: r(at), clips: clips.clone() };
    // [0,3) は空いているので V1 と A1 (A1 は作る) に置く。ID とリンクは新しく、リンクどうしは保つ
    let out = ed.apply(paste(0)).unwrap();
    assert_eq!(out.created.len(), 2);
    let sq = ed.project.sequence(&s2).unwrap();
    assert_eq!(sq.tracks.len(), 2);
    let (ti, ci) = sq.find_clip(&out.created[0]).unwrap();
    assert_eq!(sq.tracks[ti].id, w1);
    let pv = &sq.tracks[ti].clips[ci];
    assert_eq!((pv.start, pv.source_in, pv.duration), (r(0), r(1), r(3)));
    let (tj, cj) = sq.find_clip(&out.created[1]).unwrap();
    let pa = &sq.tracks[tj].clips[cj];
    assert_eq!(sq.tracks[tj].kind, TrackKind::Audio);
    assert!(pv.link.is_some() && pv.link == pa.link && pv.link.as_deref() != Some("l"));
    // [10,13) は V1 が重なるので、映像は Video 2 (作る) へ。音声は Audio 1 (作る)
    let out = ed.apply(paste(10)).unwrap();
    let sq = ed.project.sequence(&s2).unwrap();
    let (ti, _) = sq.find_clip(&out.created[0]).unwrap();
    assert_eq!(sq.tracks[ti].name, "Video 2");
    let (tj, _) = sq.find_clip(&out.created[1]).unwrap();
    assert_eq!(sq.tracks[tj].name, "Audio 1");
    // 元のタイムラインは変わらない
    assert_eq!(ed.project.sequence(&s1).unwrap().tracks[0].clips.len(), 1);
    // 1 回で元に戻る
    assert!(ed.undo());
    assert_eq!(ed.project.sequence(&s2).unwrap().tracks.len(), 2);
    // 自分自身を入れるのは断る
    let g = PastedClip { kind: TrackKind::Video, track: 0, clip: lemonteavideo_core::Clip::new("x".into(), ClipSource::Sequence { timeline_id: s2.clone(), angle_id: None, audio_mode: Default::default() }, r(0), r(0), r(1)), color_group: None };
    assert!(ed.apply(Command::PasteClips { timeline_id: s2.clone(), at: r(50), clips: vec![g] }).is_err());
}

/// 音声が複数ある素材（ボイスとワールドを分けた録画など）は、アングルに音声ストリームごとの音声トラックを作る。
/// 音声だけの素材も同じ（1 本目のトラックがアングルでアングルの名前、2 本目からはそれに組）。
/// アングルの音声のオン・オフと音量は全部のトラックに効き、使う音声は変えない。トラックごとのオン・オフは SetTrack
#[test]
fn multicam_multi_audio_streams() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let two = |mut i: MediaInfo| {
        i.audio.push(AudioInfo { stream_index: 2, codec: "aac".into(), channels: 2, sample_rate: 48000, title: None });
        i
    };
    let mut audio_only = two(info(100));
    audio_only.video = None;
    let mut ids = vec![];
    for (i, inf) in [two(info(100)), info(100), audio_only].into_iter().enumerate() {
        ids.push(ed.apply(Command::AddMedia { path: format!("m{i}"), info: Some(inf), proxy: None, fingerprint: None }).unwrap().created[0].clone());
    }
    let angles = ids.iter().map(|m| NewAngle { media_id: m.clone(), name: Some(format!("Cam{}", &m[1..])), offset: Rational::ZERO, vr: None }).collect();
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles, settings: None }).unwrap().created[0].clone();
    let s = ed.project.sequence(&mc).unwrap().clone();
    let a = s.angles();
    assert_eq!(a.len(), 3);
    let tracks = |id: &str| s.angle_audio_tracks(id).map(|t| (t.name.clone(), t.muted, t.clips[0].source.clone())).collect::<Vec<_>>();
    let src = |m: &str, si: Option<u32>| ClipSource::Media { media_id: m.into(), stream_index: si };
    let n = |i: usize| a[i].name.clone();
    assert_eq!(tracks(&a[0].id), vec![(format!("{} 音声 1", n(0)), false, src(&ids[0], Some(1))), (format!("{} 音声 2", n(0)), false, src(&ids[0], Some(2)))]);
    assert_eq!(tracks(&a[1].id), vec![(n(1), true, src(&ids[1], None))]);
    assert_eq!(tracks(&a[2].id), vec![(n(2), true, src(&ids[2], Some(1))), (format!("{} 音声 2", n(2)), true, src(&ids[2], Some(2)))]);
    assert!(!a[2].has_video);
    // 同じアングルのクリップは組
    let links: Vec<_> = s.angle_audio_tracks(&a[2].id).map(|t| t.clips[0].link.clone()).collect();
    assert!(links[0].is_some() && links[0] == links[1]);
    assert!(a[0].audio.enabled && !a[2].audio.enabled);
    // アングルの音声をオフ: 全部のトラック。使う音声は変わらない
    let mut au = a[0].audio.clone();
    au.enabled = false;
    au.gain_db = -3.0;
    ed.apply(Command::SetAngleAudio { timeline_id: mc.clone(), angle_id: a[0].id.clone(), audio: au }).unwrap();
    let s = ed.project.sequence(&mc).unwrap().clone();
    let t: Vec<_> = s.angle_audio_tracks(&a[0].id).map(|t| (t.muted, t.gain_db, t.clips[0].source.clone())).collect();
    assert_eq!(t, vec![(true, -3.0, src(&ids[0], Some(1))), (true, -3.0, src(&ids[0], Some(2)))]);
    assert!(!s.angle(&a[0].id).unwrap().audio.enabled);
    // 2 本目のトラックだけオン → アングルは「音声あり」
    let t2 = s.angle_audio_tracks(&a[0].id).nth(1).unwrap().id.clone();
    ed.apply(Command::SetTrack { timeline_id: mc.clone(), track_id: t2, name: None, muted: Some(false), gain_db: None }).unwrap();
    assert!(ed.project.sequence(&mc).unwrap().angle(&a[0].id).unwrap().audio.enabled);
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.sequence(&mc), ed.project.sequence(&mc));
}

/// タイムラインの解像度を変えたときの配置の自動調整: このタイムラインのクリップの拡大・位置（文字は大きさ・位置も）を倍率で直し、
/// このタイムラインを使うグループのクリップは拡大を逆に直す。縦横比が変わるときは合わせ方で倍率が変わる。Undo で戻る
#[test]
fn sequence_resize_adjusts_layout() {
    use lemonteavideo_core::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let add = |ed: &mut Editor, seq: &str, tk: &str, source: ClipSource, start: i64| {
        ed.apply(Command::AddClip { timeline_id: seq.into(), track_id: tk.into(), source, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    };
    add(&mut ed, &s, &vt, ClipSource::Media { media_id: m.clone(), stream_index: None }, 0);
    add(&mut ed, &s, &vt, ClipSource::Media { media_id: m.clone(), stream_index: None }, 5);
    add(&mut ed, &s, &vt, ClipSource::Text { text: "a".into(), style: TextStyle { size: 100.0, outline_width: 4.0, x: 200.0, y: -400.0, ..Default::default() } }, 10);
    let c1 = ed.project.sequence(&s).unwrap().tracks[0].clips[1].id.clone();
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c1, transform: Some(Transform { x: 100.0, y: 50.0, scale: 0.5, rotation_deg: 10.0, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
    // 別のタイムラインにグループとして置く
    let outer = ed.apply(Command::CreateTimeline { name: "outer".into(), settings: None }).unwrap().created[0].clone();
    let ot = ed.apply(Command::AddTrack { timeline_id: outer.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    add(&mut ed, &outer, &ot, ClipSource::Sequence { timeline_id: s.clone(), angle_id: None, audio_mode: Default::default() }, 0);
    let st = ed.project.sequence(&s).unwrap().settings.clone();
    let resize = |ed: &mut Editor, w: u32, h: u32, adjust: Option<LayoutAdjust>| {
        ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { width: w, height: h, ..st.clone() }, adjust }).unwrap();
    };
    let clips = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks[0].clips.clone();
    let outer_scale = |ed: &Editor| ed.project.sequence(&outer).unwrap().tracks[0].clips[0].transform.as_ref().map(|t| t.scale);

    // 3840x2160 → 1920x1080: 0.5 倍
    resize(&mut ed, 1920, 1080, Some(LayoutAdjust::Fill));
    let c = clips(&ed);
    assert_eq!(c[0].transform, Some(Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }));
    assert_eq!(c[1].transform, Some(Transform { x: 50.0, y: 25.0, scale: 0.25, rotation_deg: 10.0, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 }));
    match &c[2].source {
        ClipSource::Text { style, .. } => assert_eq!((style.size, style.outline_width, style.x, style.y), (50.0, 2.0, 100.0, -200.0)),
        _ => panic!(),
    }
    assert_eq!(c[2].transform, None);
    assert_eq!(outer_scale(&ed), Some(2.0));
    // Undo で全部戻る
    assert!(ed.undo());
    assert_eq!(clips(&ed)[0].transform, None);
    assert_eq!(outer_scale(&ed), None);

    // 縦横比が変わる (3840x2160 → 1080x1920): 埋める = 大きい方 (1920/2160)、収める = 小さい方 (1080/3840)、幅 = 1080/3840
    for (mode, k) in [(LayoutAdjust::Fill, 1920.0 / 2160.0), (LayoutAdjust::Fit, 1080.0 / 3840.0), (LayoutAdjust::Width, 1080.0 / 3840.0)] {
        resize(&mut ed, 1080, 1920, Some(mode));
        let got = clips(&ed)[0].transform.as_ref().unwrap().scale;
        assert!((got - k).abs() < 1e-6, "{mode:?} {got} {k}");
        assert!(ed.undo());
    }
    // オフ: 何も変えない
    resize(&mut ed, 1080, 1920, None);
    assert_eq!(clips(&ed)[0].transform, None);
    assert_eq!(outer_scale(&ed), None);
    // 解像度が同じなら（フレームレートだけ変えても）何も変えない
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { width: 1080, height: 1920, frame_rate: Rational::integer(30), ..st.clone() }, adjust: Some(LayoutAdjust::Fill) }).unwrap();
    assert_eq!(clips(&ed)[0].transform, None);
    // JSON の adjust は省略できる
    let json = serde_json::to_string(&Command::SetTimelineSettings { timeline_id: "x".into(), settings: st.clone(), adjust: None }).unwrap();
    assert!(!json.contains("adjust"), "{json}");
    assert!(matches!(serde_json::from_str::<Command>(&json).unwrap(), Command::SetTimelineSettings { adjust: None, .. }));
    let json = serde_json::to_string(&Command::SetTimelineSettings { timeline_id: "x".into(), settings: st.clone(), adjust: Some(LayoutAdjust::Width) }).unwrap();
    assert!(json.contains(r#""adjust":"width""#), "{json}");
}

/// 自動調整を何度しても誤差がたまらない: 調整前の値（`layout_base`）から毎回計算し、元の解像度に戻すと元の値に戻る。
/// 調整前の値は自動調整を ON にしたときだけ残し、OFF で解像度を変えたときと手で変えたときは消える
#[test]
fn sequence_resize_keeps_original_layout() {
    use lemonteavideo_core::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let add = |ed: &mut Editor, seq: &str, tk: &str, source: ClipSource, start: i64| {
        ed.apply(Command::AddClip { timeline_id: seq.into(), track_id: tk.into(), source, start: Rational::integer(start), source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    };
    add(&mut ed, &s, &vt, ClipSource::Media { media_id: m.clone(), stream_index: None }, 0);
    add(&mut ed, &s, &vt, ClipSource::Text { text: "a".into(), style: TextStyle { size: 97.0, outline_width: 3.0, x: 123.0, y: -321.0, ..Default::default() } }, 5);
    let c0 = ed.project.sequence(&s).unwrap().tracks[0].clips[0].id.clone();
    let tf0 = Transform { x: 333.0, y: -77.0, scale: 0.37, rotation_deg: 5.0, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 };
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c0.clone(), transform: Some(tf0.clone()) }).unwrap();
    let outer = ed.apply(Command::CreateTimeline { name: "outer".into(), settings: None }).unwrap().created[0].clone();
    let ot = ed.apply(Command::AddTrack { timeline_id: outer.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    add(&mut ed, &outer, &ot, ClipSource::Sequence { timeline_id: s.clone(), angle_id: None, audio_mode: Default::default() }, 0);
    let st = ed.project.sequence(&s).unwrap().settings.clone();
    let resize = |ed: &mut Editor, w: u32, h: u32, adjust: Option<LayoutAdjust>| {
        ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { width: w, height: h, ..st.clone() }, adjust }).unwrap();
    };
    let clips = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks[0].clips.clone();
    let outer_clip = |ed: &Editor| ed.project.sequence(&outer).unwrap().tracks[0].clips[0].clone();
    let before = (clips(&ed), outer_clip(&ed));

    // 縦横比を変えて何度も行き来する（前の結果に掛けると 1920x1080 で 0.37 × 0.889 × 1.778 … になる）
    let modes = [LayoutAdjust::Fill, LayoutAdjust::Fit, LayoutAdjust::Width];
    for i in 0..30 {
        let (w, h) = [(1080, 1920), (1920, 1080), (1280, 720), (2160, 3840), (7680, 4320)][i % 5];
        resize(&mut ed, w, h, Some(modes[i % 3]));
        assert!(clips(&ed)[0].layout_base.is_some());
    }
    // 1920x1080 にすると元の値のちょうど 0.5 倍
    resize(&mut ed, 1920, 1080, Some(LayoutAdjust::Fill));
    assert_eq!(clips(&ed)[0].transform, Some(Transform { x: 166.5, y: -38.5, scale: 0.185, ..tf0.clone() }));
    assert_eq!(outer_clip(&ed).transform.map(|t| t.scale), Some(2.0));
    // 元の解像度に戻すと元の値そのもの（調整前の値も残らない）
    resize(&mut ed, 3840, 2160, Some(LayoutAdjust::Fit));
    assert_eq!((clips(&ed), outer_clip(&ed)), before);
    assert!(clips(&ed).iter().all(|c| c.layout_base.is_none()));

    // 保存して読み直しても調整前の値は残る
    resize(&mut ed, 1080, 1920, Some(LayoutAdjust::Fill));
    // （位置などの小数は JSON の読み書きで最後の桁が変わることがあるので、調整前の値だけ比べる）
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    let bases = |p: &Project| p.sequences.iter().flat_map(|s| s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.layout_base.clone()))).collect::<Vec<_>>();
    assert_eq!(bases(&p2), bases(&ed.project));
    assert!(bases(&p2).iter().filter(|b| b.is_some()).count() == 3);
    // 手で変えると消える（その値が新しい元の値）
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c0.clone(), transform: Some(tf0.clone()) }).unwrap();
    assert!(clips(&ed)[0].layout_base.is_none());
    assert!(clips(&ed)[1].layout_base.is_some());
    // OFF で解像度を変えると消える（値はそのまま）
    let now = clips(&ed);
    resize(&mut ed, 1080, 1080, None);
    assert!(clips(&ed).iter().all(|c| c.layout_base.is_none()));
    assert!(outer_clip(&ed).layout_base.is_none());
    assert_eq!(clips(&ed)[1].source, now[1].source);

    // ON と OFF が混ざる場合: OFF は今の値のまま（その値が新しい元の値）、次の ON はその値から計算する
    resize(&mut ed, 3840, 2160, None);
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c0.clone(), transform: Some(tf0.clone()) }).unwrap();
    resize(&mut ed, 1920, 1080, Some(LayoutAdjust::Fill)); // 0.5 倍
    resize(&mut ed, 1280, 720, None); // そのまま
    assert_eq!(clips(&ed)[0].transform.as_ref().map(|t| t.scale), Some(0.185));
    assert!(clips(&ed)[0].layout_base.is_none());
    resize(&mut ed, 3840, 2160, Some(LayoutAdjust::Fill)); // 720 からの 3 倍
    assert_eq!(clips(&ed)[0].transform, Some(Transform { x: 499.5, y: -115.5, scale: 0.555, ..tf0.clone() }));
    resize(&mut ed, 1280, 720, Some(LayoutAdjust::Fill)); // 戻すと OFF で変えたときの値
    assert_eq!(clips(&ed)[0].transform.as_ref().map(|t| t.scale), Some(0.185));
    assert!(clips(&ed)[0].layout_base.is_none());
    // 倍率を掛けた値は丸める（0.185 × 1920/720 → 0.493333）
    resize(&mut ed, 1080, 1920, Some(LayoutAdjust::Fill));
    assert_eq!(clips(&ed)[0].transform.as_ref().map(|t| t.scale), Some(0.493333));
}

/// 「16:9 の枠に合わせる」: 16:9 の基準から上下・左右を削った比率どうしは 1 倍、基準が変われば基準の比
#[test]
fn layout_adjust_frame_ratio() {
    use lemonteavideo_core::command::LayoutAdjust;
    let f = |a: (u32, u32), b: (u32, u32)| LayoutAdjust::Frame.ratio(a, b);
    // 比率だけ (基準 3840x2160 のまま): シネマスコープ・4:3・ヨーロッパビスタの行き来
    assert_eq!(f((3840, 2160), (3840, 1608)), 1.0);
    assert_eq!(f((3840, 1608), (2880, 2160)), 1.0);
    assert_eq!(f((2880, 2160), (3586, 2160)), 1.0);
    // 比率と解像度を一緒に (2K の 16:9 → 4K のシネマスコープ、2K のシネマスコープ → 4K の 4:3): 基準の比の 2 倍
    assert_eq!(f((1920, 1080), (3840, 1608)), 2.0);
    assert_eq!(f((1920, 804), (2880, 2160)), 2.0);
    // DCP (2K の 16:9 → 2K DCP のシネマスコープ) は画面を埋めると同じ
    assert_eq!(f((1920, 1080), (2048, 858)), LayoutAdjust::Fill.ratio((1920, 1080), (2048, 858)));
    // 縦長どうし
    assert_eq!(f((1080, 1920), (2160, 3840)), 2.0);
    assert_eq!(f((1080, 1920), (1080, 1350)), 1.0);
    // 縦横比が同じなら解像度の比
    assert_eq!(f((1280, 720), (1920, 1080)), 1.5);
}

/// 縦横比を変えて合わせたあと、解像度だけ変えるときは、合わせ方が前と違っても解像度の比で直す
/// （前は調整前の値の解像度から今の合わせ方で測り直していて、2K DCP → 4K DCP を「画面に収める」で変えると縮んでいた）
#[test]
fn resize_after_aspect_change_keeps_scale() {
    use lemonteavideo_core::command::LayoutAdjust;
    let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 1920, height: 1080, ..SequenceSettings::default() }));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: vt, source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    let st = ed.project.sequence(&s).unwrap().settings.clone();
    assert_eq!((st.width, st.height), (1920, 1080));
    let resize = |ed: &mut Editor, w: u32, h: u32, adjust: Option<LayoutAdjust>| {
        ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { width: w, height: h, ..st.clone() }, adjust }).unwrap();
    };
    let scale = |ed: &Editor| ed.project.sequence(&s).unwrap().tracks[0].clips[0].transform.as_ref().map(|t| t.scale).unwrap_or(1.0);
    // 2K DCP のシネマスコープ (画面を埋める: 2048/1920)
    resize(&mut ed, 2048, 858, Some(LayoutAdjust::Fill));
    let k = 2048.0 / 1920.0;
    assert!((scale(&ed) - k).abs() < 1e-6);
    // 4K DCP に (縦横比は同じ): どの合わせ方でも 2 倍
    for mode in LayoutAdjust::ALL {
        resize(&mut ed, 4096, 1716, Some(mode));
        assert!((scale(&ed) - 2.0 * k).abs() < 1e-6, "{mode:?} {}", scale(&ed));
        assert!(ed.undo());
    }
    // 2K に戻すと元の値そのもの
    resize(&mut ed, 4096, 1716, Some(LayoutAdjust::Fit));
    resize(&mut ed, 1920, 1080, Some(LayoutAdjust::Fill));
    assert_eq!(ed.project.sequence(&s).unwrap().tracks[0].clips[0].transform, None);
    assert!(ed.project.sequence(&s).unwrap().tracks[0].clips[0].layout_base.is_none());
    // 16:9 の枠: 2K → 4K のシネマスコープ → 4K の 4:3 → 2K の 16:9 に戻る
    resize(&mut ed, 3840, 1608, Some(LayoutAdjust::Frame));
    assert_eq!(scale(&ed), 2.0);
    resize(&mut ed, 2880, 2160, Some(LayoutAdjust::Frame));
    assert_eq!(scale(&ed), 2.0);
    resize(&mut ed, 1920, 1080, Some(LayoutAdjust::Frame));
    assert_eq!(ed.project.sequence(&s).unwrap().tracks[0].clips[0].transform, None);
}

/// 文字のクリップは拡大を使わず大きさで調整する: 変形の拡大は大きさ・縁取りに繰り入れて 1 にする（読み込み時も）
#[test]
fn text_scale_folds_into_size() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let vt = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let style = TextStyle { size: 100.0, outline_width: 4.0, x: 10.0, ..Default::default() };
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: vt, source: ClipSource::Text { text: "a".into(), style }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    let c = ed.project.sequence(&s).unwrap().tracks[0].clips[0].id.clone();
    let get = |ed: &Editor| {
        let c = &ed.project.sequence(&s).unwrap().tracks[0].clips[0];
        match &c.source {
            ClipSource::Text { style, .. } => (style.size, style.outline_width, style.x, c.transform.clone()),
            _ => panic!(),
        }
    };
    // 位置・回転と一緒に拡大 1.5: 大きさ 150・縁取り 6、拡大は 1
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c.clone(), transform: Some(Transform { x: 5.0, y: 0.0, scale: 1.5, rotation_deg: 10.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
    assert_eq!(get(&ed), (150.0, 6.0, 10.0, Some(Transform { x: 5.0, y: 0.0, scale: 1.0, rotation_deg: 10.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 })));
    // 拡大だけなら変形はなくなる
    ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c.clone(), transform: Some(Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }) }).unwrap();
    assert_eq!(get(&ed), (75.0, 3.0, 10.0, None));
    // 前の版で拡大していた文字は、読み込むと大きさに繰り入れる
    let json = io::to_string(&ed.project).replace(r#""transform":null"#, "");
    let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v["timelines"].as_array_mut().unwrap().iter_mut().find(|q| q["id"] == s.as_str()).unwrap()["tracks"][0]["clips"][0]["transform"] = serde_json::json!({"x": 0.0, "y": 0.0, "scale": 2.0});
    let (p2, _) = io::load_from_str(&v.to_string()).unwrap();
    let c2 = &p2.sequence(&s).unwrap().tracks[0].clips[0];
    match &c2.source {
        ClipSource::Text { style, .. } => assert_eq!((style.size, style.outline_width, c2.transform.clone()), (150.0, 6.0, None)),
        _ => panic!(),
    }
}

/// 複数のクリップをまとめてトリム: 片方を伸ばし隣を同じだけ削る組み合わせは 1 回でできる（1 つずつだと重なって断られる）。
/// 重なりが残る組み合わせは何も変えずに断る
#[test]
fn trim_clips_moves_shared_edge_at_once() {
    use lemonteavideo_core::command::ClipTrim;
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let m = ed.apply(Command::AddMedia { path: "x".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let add = |ed: &mut Editor, t: i64| {
        let src = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: src, start: Rational::integer(t), source_in: Rational::integer(t), duration: Rational::integer(4), link: None }).unwrap().created[0].clone()
    };
    let a = add(&mut ed, 0);
    let b = add(&mut ed, 4);
    let span = |ed: &Editor, id: &str| {
        let sq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = sq.find_clip(id).unwrap();
        let c = &sq.tracks[ti].clips[ci];
        (c.start, c.source_in, c.duration)
    };
    // 1 つずつだと重なる
    assert!(ed.apply(Command::TrimClip { timeline_id: s.clone(), clip_id: a.clone(), start: None, source_in: None, duration: Some(Rational::integer(6)) }).is_err());
    let roll = |to: i64| Command::TrimClips {
        timeline_id: s.clone(),
        trims: vec![
            ClipTrim { clip_id: a.clone(), start: None, source_in: None, duration: Some(Rational::integer(to)) },
            ClipTrim { clip_id: b.clone(), start: Some(Rational::integer(to)), source_in: Some(Rational::integer(to)), duration: Some(Rational::integer(8 - to)) },
        ],
    };
    ed.apply(roll(6)).unwrap();
    assert_eq!(span(&ed, &a), (Rational::ZERO, Rational::ZERO, Rational::integer(6)));
    assert_eq!(span(&ed, &b), (Rational::integer(6), Rational::integer(6), Rational::integer(2)));
    // 1 回の Undo で両方戻る
    assert!(ed.undo());
    assert_eq!(span(&ed, &a).2, Rational::integer(4));
    assert_eq!(span(&ed, &b).0, Rational::integer(4));
    // 重なりが残るなら何も変えない
    let bad = Command::TrimClips { timeline_id: s.clone(), trims: vec![ClipTrim { clip_id: a.clone(), start: None, source_in: None, duration: Some(Rational::integer(5)) }] };
    assert!(ed.apply(bad).is_err());
    assert_eq!(span(&ed, &a).2, Rational::integer(4));
    // JSON でも送れる
    let j: Command = serde_json::from_str(&format!(r#"{{"op":"trim_clips","timeline_id":"{s}","trims":[{{"clip_id":"{a}","duration":3}}]}}"#)).unwrap();
    ed.apply(j).unwrap();
    assert_eq!(span(&ed, &a).2, Rational::integer(3));
}

/// 保存形式: チャンネルの並びは "5.1" などの名前、ステレオ・自動は書かない
#[test]
fn layout_serde() {
    let st = SequenceSettings { audio_layout: AudioLayout::L5_1, ..Default::default() };
    let j = serde_json::to_string(&st).unwrap();
    assert!(j.contains("\"audio_layout\":\"5.1\""), "{j}");
    assert!(!serde_json::to_string(&SequenceSettings::default()).unwrap().contains("audio_layout"));
    let back: SequenceSettings = serde_json::from_str(&j).unwrap();
    assert_eq!(back.audio_layout, AudioLayout::L5_1);
}

/// ビット深度は画素形式の名前から（10 ビット以上は 10）
#[test]
fn bit_depth_from_pix_fmt() {
    for f in ["yuv420p10le", "yuv422p10le", "yuv444p12le", "p010le", "p210le", "v210", "gbrp10le", "rgba64le", "yuva444p16le", "x2rgb10le", "gray12le"] {
        assert_eq!(BitDepth::from_pix_fmt(f), BitDepth::Ten, "{f}");
    }
    for f in ["yuv420p", "yuvj420p", "nv12", "nv16", "yuv444p", "rgba", "bgr0", "gray", "uyvy422", ""] {
        assert_eq!(BitDepth::from_pix_fmt(f), BitDepth::Eight, "{f}");
    }
    assert_eq!(Chroma::Yuv422.pix_fmt_depth(BitDepth::Ten), "yuv422p10le");
    assert_eq!(Chroma::Yuv420.pix_fmt_depth(BitDepth::Eight), "yuv420p");
    // 保存形式: 既定 (8・色拡張オフ) は書かない。10 は "10"
    let st = SequenceSettings::default();
    let j = serde_json::to_value(&st).unwrap();
    assert!(j.get("bit_depth").is_none() && j.get("color_extended").is_none());
    let j = serde_json::to_value(SequenceSettings { bit_depth: BitDepth::Ten, color_extended: true, ..st }).unwrap();
    assert_eq!((j["bit_depth"].as_str(), j["color_extended"].as_bool()), (Some("10"), Some(true)));
}

/// 色補正（基本補正）の式: 0 なら何もしない、露出 +1 段で光の量が 2 倍、彩度 -100 で白黒、コントラストは 0.5 を中心に
#[test]
fn color_correction_math() {
    let id = ColorCorrection::default().params();
    for c in [[0.0, 0.0, 0.0], [0.25, 0.5, 0.75], [1.0, 1.0, 1.0], [1.5, -0.2, 0.3]] {
        let o = id.apply(c);
        for k in 0..3 {
            assert!((o[k] - c[k]).abs() < 1e-5, "{c:?} → {o:?}");
        }
    }
    let ev = ColorCorrection { exposure: 1.0, ..Default::default() }.params();
    let o = ev.apply([0.5, 0.5, 0.5]);
    assert!((o[0].powf(2.2) - 2.0 * 0.5f32.powf(2.2)).abs() < 1e-4);
    // 32-bit float なので 1 を超える値も切り詰めない
    assert!(ev.apply([0.9, 0.9, 0.9])[0] > 1.0);
    let bw = ColorCorrection { saturation: -100.0, ..Default::default() }.params().apply([0.8, 0.2, 0.1]);
    assert!((bw[0] - bw[1]).abs() < 1e-6 && (bw[1] - bw[2]).abs() < 1e-6);
    let ct = ColorCorrection { contrast: 100.0, ..Default::default() }.params();
    assert!((ct.apply([0.5, 0.5, 0.5])[0] - 0.5).abs() < 1e-6 && (ct.apply([0.75, 0.75, 0.75])[0] - 1.0).abs() < 1e-5);
    let warm = ColorCorrection { temperature: 50.0, ..Default::default() }.params().apply([0.5, 0.5, 0.5]);
    assert!(warm[0] > 0.5 && warm[2] < 0.5);
    let magenta = ColorCorrection { tint: 50.0, ..Default::default() }.params().apply([0.5, 0.5, 0.5]);
    assert!(magenta[1] < 0.5);
    assert_eq!(ColorCorrection { exposure: 5.0, ..Default::default() }.out_of_range(), Some("exposure"));
    assert_eq!(ColorCorrection { tint: -100.0, ..Default::default() }.out_of_range(), None);
}

/// 色拡張: オンのときだけ色補正を付けられる。色補正を使っているクリップがあるあいだ（中のグループで使っているときも）はオフにできない
#[test]
fn color_extended_locks() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v.clone(), source: text.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let grade = ColorCorrection { exposure: 0.5, saturation: 20.0, ..Default::default() };
    let set = |ed: &mut Editor, clip: &str, color: Option<ColorCorrection>| ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: clip.into(), color });
    // オフでは付けられない
    assert!(set(&mut ed, &c, Some(grade.clone())).is_err());
    let settings = |ed: &Editor| ed.project.sequence(&s).unwrap().settings.clone();
    let on = SequenceSettings { color_extended: true, ..settings(&ed) };
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: on.clone(), adjust: None }).unwrap();
    set(&mut ed, &c, Some(grade.clone())).unwrap();
    assert_eq!(ed.project.color_users(&s), vec![c.clone()]);
    assert!(ed.project.color_extended(&s));
    // 範囲の外・音声のクリップには付けられない
    assert!(set(&mut ed, &c, Some(ColorCorrection { contrast: 101.0, ..Default::default() })).is_err());
    let ac = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: a, source: text.clone(), start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None });
    if let Ok(o) = ac {
        assert!(set(&mut ed, &o.created[0], Some(grade.clone())).is_err());
    }
    // 使っているあいだはオフにできない。外せばオフにできる
    let off = SequenceSettings { color_extended: false, ..on.clone() };
    let e = ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: off.clone(), adjust: None }).unwrap_err();
    assert!(e.to_string().contains("色拡張"), "{e}");
    assert!(settings(&ed).color_extended);
    // ほかの設定は変えられる
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { bit_depth: BitDepth::Ten, ..on.clone() }, adjust: None }).unwrap();
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.sequences, ed.project.sequences);
    set(&mut ed, &c, None).unwrap();
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: off.clone(), adjust: None }).unwrap();
    assert!(!ed.project.color_extended(&s));
    // グループの中で使っているとき: 外のタイムラインもオフにできない
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: on.clone(), adjust: None }).unwrap();
    set(&mut ed, &c, Some(grade.clone())).unwrap();
    let nested = ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: vec![c.clone()], name: "g".into() }).unwrap();
    let users = ed.project.color_users(&s);
    assert_eq!(users.len(), 1, "グループのクリップ {nested:?}");
    assert!(ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: off, adjust: None }).is_err());
}

/// 色を変えるエフェクトが色拡張オフのタイムラインに置かれている（貼り付け・ファイルの書き換え）とき: 消さずにそのまま効かせる
/// （映像は 32-bit float で処理し、オフのままにはできない）。外すことはできるが、値を変える・新しく付けることはできない
#[test]
fn color_effect_on_plain_timeline() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    assert!(!ed.project.color_extended(&s));
    // 色拡張がオフのまま、色補正の付いたクリップがある（ファイルを書き換えたときなど）
    let mut p = ed.project.clone();
    let seq = p.sequence_mut(&s).unwrap();
    let (ti, ci) = seq.find_clip(&c).unwrap();
    seq.tracks[ti].clips[ci].color = Some(ColorCorrection { saturation: -100.0, ..Default::default() });
    assert!(seq.tracks[ti].clips[ci].changes_color());
    let mut ed = Editor::new(p);
    assert!(!ed.project.sequence(&s).unwrap().settings.color_extended);
    assert_eq!(ed.project.color_users(&s), vec![c.clone()]);
    assert!(ed.project.color_extended(&s), "そのまま効かせる (32-bit float で処理)");
    // 値は変えられない。外すことはできる
    assert!(ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { saturation: -50.0, ..Default::default() }) }).is_err());
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: None }).unwrap();
    assert!(!ed.project.color_extended(&s));
    // 今のトランジションはどれも色を変えない（色拡張がオフでも置ける）
    assert!(TransitionKind::VIDEO.iter().chain(TransitionKind::AUDIO.iter()).all(|(k, _)| !k.changes_color()));
}

/// クロマキー: 色拡張がオフでも付けられる。スピル除去は色拡張がオンのときだけ（付いているあいだは色拡張をオフにできない）
#[test]
fn chroma_key_command() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let set = |ed: &mut Editor, k: Option<ChromaKey>| ed.apply(Command::SetClipChromaKey { timeline_id: s.clone(), clip_id: c.clone(), key: k });
    // 色拡張がオフでも付けられる（色を変えないので、色拡張の理由にはならない）
    set(&mut ed, Some(ChromaKey::default())).unwrap();
    assert!(ed.project.color_users(&s).is_empty());
    assert!(!ed.project.color_extended(&s));
    set(&mut ed, Some(ChromaKey { color: ChromaKey::BLUE.into(), tolerance: 50.0, softness: 0.0, spill: 0.0 })).unwrap();
    // 色が読めない・範囲の外
    assert!(set(&mut ed, Some(ChromaKey { color: "green".into(), ..Default::default() })).is_err());
    assert!(set(&mut ed, Some(ChromaKey { tolerance: 101.0, ..Default::default() })).is_err());
    // スピル除去はオフでは付けられない
    let spill = ChromaKey { spill: 40.0, ..Default::default() };
    let e = set(&mut ed, Some(spill.clone())).unwrap_err();
    assert!(e.to_string().contains("色拡張"), "{e}");
    let st = ed.project.sequence(&s).unwrap().settings.clone();
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: SequenceSettings { color_extended: true, ..st.clone() }, adjust: None }).unwrap();
    set(&mut ed, Some(spill.clone())).unwrap();
    assert_eq!(ed.project.color_users(&s), vec![c.clone()]);
    // 付いているあいだは色拡張をオフにできない
    assert!(ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st.clone(), adjust: None }).is_err());
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.sequences, ed.project.sequences);
    // スピル除去を 0 にすればオフにできる
    set(&mut ed, Some(ChromaKey { spill: 0.0, ..spill })).unwrap();
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None }).unwrap();
    set(&mut ed, None).unwrap();
}

/// クロマキーの計算: キーの色は透明、離れた色は残る、ぼかしの間は途中、スピル除去はキーの色みを減らして明るさを保つ
#[test]
fn chroma_key_math() {
    let k = ChromaKey { color: "#00FF00".into(), tolerance: 20.0, softness: 10.0, spill: 0.0 }.params();
    assert_eq!(k.apply([0.0, 1.0, 0.0]).1, 0.0);
    assert_eq!(k.apply([1.0, 1.0, 1.0]).1, 1.0);
    assert_eq!(k.apply([0.9, 0.2, 0.2]).1, 1.0);
    // 白と緑の間（境界）は途中の値になる色がある
    let mid = (0..=100).map(|i| i as f32 / 100.0).map(|t| k.apply([t, 1.0, t]).1).filter(|a| *a > 0.0 && *a < 1.0).count();
    assert!(mid > 0);
    // ぼかし 0 なら 0 か 1
    let hard = ChromaKey { color: "#00FF00".into(), tolerance: 20.0, softness: 0.0, spill: 0.0 }.params();
    assert!((0..=100).map(|i| i as f32 / 100.0).all(|t| matches!(hard.apply([t, 1.0, t]).1, 0.0 | 1.0)));
    // スピル除去: 緑がかった灰色の緑が減り、明るさ（BT.709 の Y）は同じ
    let s = ChromaKey { color: "#00FF00".into(), tolerance: 0.0, softness: 0.0, spill: 100.0 }.params();
    let c = [0.5, 0.7, 0.5];
    let (o, _) = s.apply(c);
    assert!(o[1] < 0.7 && (o[1] - o[0]).abs() < (0.7f32 - 0.5).abs());
    let y = |c: [f32; 3]| bt709_yuv(c)[0];
    assert!((y(o) - y(c)).abs() < 1e-5);
    // キーと逆の色み（マゼンタ寄り）は変えない
    let m = [0.7, 0.4, 0.7];
    let (o, _) = s.apply(m);
    assert!(o.iter().zip(m.iter()).all(|(a, b)| (a - b).abs() < 1e-5));
}

/// 文字のシャドウ・下線: 拡大の繰り入れ・解像度の自動調整で範囲・距離・太さも同じ倍率になる。保存して読み直しても同じ
#[test]
fn text_shadow_scales() {
    let line = |st: &TextStyle| st.underline.map(|u| (u.width, u.gap));
    let mut st = TextStyle { shadow: Some(TextShadow { blur: 10.0, distance: 4.0, ..Default::default() }), underline: Some(TextUnderline { width: 6.0, gap: -3.0 }), ..Default::default() };
    st.scale_px(2.0);
    assert_eq!(line(&st), Some((12.0, -6.0)));
    let sh = st.shadow.clone().unwrap();
    assert_eq!((st.size, st.outline_width, sh.blur, sh.distance, sh.opacity), (192.0, 12.0, 20.0, 8.0, 60.0));
    let (x, y) = TextShadow { distance: 10.0, angle: 90.0, ..Default::default() }.offset();
    assert!(x.abs() < 1e-9 && (y - 10.0).abs() < 1e-9);
    // 変形の拡大を繰り入れる
    let mut c = Clip::new("c".into(), ClipSource::Text { text: "a".into(), style: st.clone() }, Rational::ZERO, Rational::ZERO, Rational::integer(1));
    c.transform = Some(Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
    c.fold_text_scale();
    let ClipSource::Text { style, .. } = &c.source else { panic!() };
    assert_eq!(style.shadow.as_ref().map(|s| (s.blur, s.distance)), Some((10.0, 4.0)));
    // 解像度の自動調整: 元の値から倍率で
    let mut base = LayoutBase::of(&c, [1920, 1080], None);
    base.ratio = 2.0;
    base.apply_to(&mut c);
    let ClipSource::Text { style, .. } = &c.source else { panic!() };
    assert_eq!(style.shadow.as_ref().map(|s| (s.blur, s.distance)), Some((20.0, 8.0)));
    assert_eq!(line(style), Some((12.0, -6.0)));
    base.ratio = 1.0;
    base.apply_to(&mut c);
    let ClipSource::Text { style, .. } = &c.source else { panic!() };
    assert_eq!(style.shadow.as_ref().map(|s| (s.blur, s.distance)), Some((10.0, 4.0)));
    assert_eq!(line(style), Some((6.0, -3.0)));
    let j = serde_json::to_string(style).unwrap();
    assert_eq!(&serde_json::from_str::<TextStyle>(&j).unwrap(), style);
    // シャドウ・下線・要素のない文字には書かない
    let j = serde_json::to_string(&TextStyle::default()).unwrap();
    assert!(!j.contains("shadow") && !j.contains("underline") && !j.contains("parts"), "{j}");
}

/// 色補正の色相環・トーンカーブ・LUT: コマンドの確かめ（カーブの点・LUT のファイル）、保存と読み直し、キーフレーム
#[test]
fn color_wheels_curves_lut_commands() {
    use lemonteavideo_core::color::{ColorWheels, LutRef, ToneCurves, Wheel};
    use lemonteavideo_core::keyframe::Param;
    let mut ed = Editor::new(Project::new("t", SequenceSettings { color_extended: true, edit_extended: true, ..Default::default() }));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(SequenceSettings { color_extended: true, edit_extended: true, ..Default::default() }) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let set = |ed: &mut Editor, color: ColorCorrection| ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(color) });
    let dir = std::env::temp_dir().join(format!("ltv_core_lut_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let good = dir.join("id.cube");
    std::fs::write(&good, "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n").unwrap();
    let bad = dir.join("bad.cube");
    std::fs::write(&bad, "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").unwrap();
    let grade = ColorCorrection {
        wheels: ColorWheels { lift: Wheel { cb: 10.0, cr: 0.0, luma: 5.0 }, ..Default::default() },
        curves: ToneCurves { luma: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]], ..Default::default() },
        lut: Some(LutRef { path: good.to_string_lossy().into_owned(), strength: 50.0 }),
        ..Default::default()
    };
    set(&mut ed, grade.clone()).unwrap();
    // カーブの点・範囲・LUT のファイルの確かめ
    assert!(set(&mut ed, ColorCorrection { curves: ToneCurves { red: vec![[0.5, 0.5], [0.2, 0.3]], ..Default::default() }, ..grade.clone() }).is_err());
    assert!(set(&mut ed, ColorCorrection { curves: ToneCurves { red: vec![[0.0, 1.5], [1.0, 1.0]], ..Default::default() }, ..grade.clone() }).is_err());
    assert!(set(&mut ed, ColorCorrection { wheels: ColorWheels { gain: Wheel { luma: 120.0, ..Default::default() }, ..Default::default() }, ..grade.clone() }).is_err());
    assert!(set(&mut ed, ColorCorrection { lut: Some(LutRef { path: good.to_string_lossy().into_owned(), strength: 101.0 }), ..grade.clone() }).is_err());
    let e = set(&mut ed, ColorCorrection { lut: Some(LutRef { path: bad.to_string_lossy().into_owned(), strength: 50.0 }), ..grade.clone() }).unwrap_err();
    assert!(e.to_string().contains("1D"), "{e}");
    assert!(set(&mut ed, ColorCorrection { lut: Some(LutRef { path: dir.join("none.cube").to_string_lossy().into_owned(), strength: 50.0 }), ..grade.clone() }).is_err());
    let clip = |ed: &Editor| {
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(&c).unwrap();
        seq.tracks[ti].clips[ci].clone()
    };
    assert_eq!(clip(&ed).color, Some(grade.clone()));
    assert!(clip(&ed).changes_color());
    // 保存して読み直しても同じ。何もしない値は書かない
    let text = io::to_string(&ed.project);
    assert!(text.contains("\"wheels\"") && text.contains("\"curves\"") && text.contains("\"lut\""));
    assert!(!text.contains("\"gamma\"") && !text.contains("\"red\""), "何もしない値は書かない");
    let (p2, _) = io::load_from_str(&text).unwrap();
    assert_eq!(p2.sequences, ed.project.sequences);
    // キーフレーム: 色相環・LUT の強さ
    let k = |t: i64, v: f64| lemonteavideo_core::Keyframe { time: Rational::integer(t), value: v, interp: Default::default(), handles: None };
    ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::GainLuma, keyframes: vec![k(0, 0.0), k(4, 40.0)] }).unwrap();
    ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::LutStrength, keyframes: vec![k(0, 0.0), k(4, 100.0)] }).unwrap();
    let cl = clip(&ed);
    let mid = cl.color_at(2.0).unwrap();
    assert!((mid.wheels.gain.luma - 20.0).abs() < 1e-9);
    assert!((mid.lut.as_ref().unwrap().strength - 50.0).abs() < 1e-9);
    assert_eq!(mid.curves, grade.curves, "カーブはそのまま");
    assert!(ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: Param::LutStrength, keyframes: vec![k(0, 120.0)] }).is_err());
    // 値を変える（キーフレームのある値はその時刻に置く、ない値は固定の値）
    ed.apply(Command::SetClipValues { timeline_id: s.clone(), clip_id: c.clone(), at: Rational::integer(4), values: vec![(Param::GainLuma, 60.0), (Param::GammaCr, -30.0)] }).unwrap();
    let cl = clip(&ed);
    assert!((cl.color_at(4.0).unwrap().wheels.gain.luma - 60.0).abs() < 1e-9);
    assert_eq!(cl.color.as_ref().unwrap().wheels.gamma.cr, -30.0);
    // 色補正を外すと、色補正のキーフレームも外れる
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: None }).unwrap();
    assert!(clip(&ed).keyframes.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// トーンカーブ・LUT のファイルのキーフレーム（形の値）: 形の番号の整え方・区間で前後を混ぜる・分割とつなぎ・外す
#[test]
fn shape_keyframes_curves_and_lut_file() {
    use lemonteavideo_core::color::{LutRef, ToneCurves};
    use lemonteavideo_core::keyframe::{Param, NEW_SHAPE};
    let st = SequenceSettings { color_extended: true, edit_extended: true, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let clip = |ed: &Editor, id: &str| {
        let seq = ed.project.sequence(&s).unwrap();
        let (ti, ci) = seq.find_clip(id).unwrap();
        seq.tracks[ti].clips[ci].clone()
    };
    let k = |t: i64, v: f64| lemonteavideo_core::Keyframe { time: Rational::integer(t), value: v, interp: Default::default(), handles: None };
    let set_keys = |ed: &mut Editor, id: &str, p: Param, keys: Vec<lemonteavideo_core::Keyframe>| ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: id.into(), param: p, keyframes: keys });
    let dark = ToneCurves { luma: vec![[0.0, 0.0], [0.5, 0.3], [1.0, 1.0]], ..Default::default() };
    let bright = ToneCurves { luma: vec![[0.0, 0.0], [0.5, 0.8], [1.0, 1.0]], ..Default::default() };
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curves: dark.clone(), ..Default::default() }) }).unwrap();

    // 新しい形（-1）は固定の形を写す。キーフレーム 1 つに形 1 つ
    set_keys(&mut ed, &c, Param::Curves, vec![k(0, NEW_SHAPE), k(4, NEW_SHAPE)]).unwrap();
    let cl = clip(&ed, &c);
    let cc = cl.color.clone().unwrap();
    assert_eq!(cc.curve_keys, vec![dark.clone(), dark.clone()]);
    assert_eq!(cl.keyframes[&Param::Curves].iter().map(|k| k.value).collect::<Vec<_>>(), vec![0.0, 1.0]);
    // 2 つ目の形を変える（SetClipColor）。形が足りない色補正は断る
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curve_keys: vec![dark.clone(), bright.clone()], ..cc.clone() }) }).unwrap();
    assert!(ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curve_keys: vec![dark.clone()], ..cc.clone() }) }).is_err());
    // 区間の途中は前後の表を割合で混ぜる（表は出力の値なので、出力を混ぜたものと同じ）
    let cl = clip(&ed, &c);
    let mid = cl.color_at(1.0).unwrap();
    assert_eq!(mid.curves, dark);
    let (next, sp) = mid.anim.as_ref().unwrap().curves.clone().unwrap();
    assert_eq!(next, bright);
    assert!((sp - 0.25).abs() < 1e-9);
    let prog = |cc: &ColorCorrection| lemonteavideo_core::grade::program(cc, &Default::default());
    let only = |curves: &ToneCurves| ColorCorrection { curves: curves.clone(), ..Default::default() };
    for x in [0.1f32, 0.35, 0.5, 0.8] {
        let got = prog(&mid).apply([x; 3]);
        let (a, b) = (prog(&only(&dark)).apply([x; 3]), prog(&only(&bright)).apply([x; 3]));
        for ch in 0..3 {
            assert!((got[ch] - (a[ch] * 0.75 + b[ch] * 0.25)).abs() < 1e-5, "x {x}: {got:?} {a:?} {b:?}");
        }
    }
    assert_eq!(cl.color_at(6.0).unwrap().curves, bright, "最後のキーフレームより後はその形");
    assert!(cl.color_at(6.0).unwrap().anim.is_none());
    // 範囲・整数でない値・ない番号は断る
    assert!(set_keys(&mut ed, &c, Param::Curves, vec![k(0, 0.5)]).is_err());
    assert!(set_keys(&mut ed, &c, Param::Curves, vec![k(0, 7.0)]).is_err());
    assert!(set_keys(&mut ed, &c, Param::Curves, vec![k(0, -2.0)]).is_err());
    // 同じ形を 2 つが指すと写しを作り、使わない形は消し、時刻の順に番号を振り直す
    set_keys(&mut ed, &c, Param::Curves, vec![k(6, 0.0), k(0, 1.0), k(4, 1.0)]).unwrap();
    let cl = clip(&ed, &c);
    assert_eq!(cl.keyframes[&Param::Curves].iter().map(|k| k.value).collect::<Vec<_>>(), vec![0.0, 1.0, 2.0]);
    assert_eq!(cl.color.as_ref().unwrap().curve_keys, vec![bright.clone(), bright.clone(), dark.clone()]);
    // 途中に新しい形を足すと、その時刻の近い方の形を写す
    let mut keys = cl.keyframes[&Param::Curves].clone();
    keys.push(k(5, NEW_SHAPE));
    set_keys(&mut ed, &c, Param::Curves, keys).unwrap();
    let cl = clip(&ed, &c);
    assert_eq!(cl.color.as_ref().unwrap().curve_keys, vec![bright.clone(), bright.clone(), dark.clone(), dark.clone()], "4〜6 秒の真ん中 (割合 0.5) は次の形を写す");
    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p2.sequences, ed.project.sequences);

    // 分割: 範囲の外の一番近いキーフレームを残すので、どちらの側も見た目は同じ
    let before: Vec<_> = (0..=20).map(|i| clip(&ed, &c).color_at(i as f64 * 0.5).unwrap()).collect();
    let right = ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: c.clone(), at: Rational::new(9, 2) }).unwrap().created[0].clone();
    let (l, r) = (clip(&ed, &c), clip(&ed, &right));
    for (i, b) in before.iter().enumerate() {
        let t = i as f64 * 0.5;
        let side = if t < 4.5 { &l } else { &r };
        let got = side.color_at(side.local_time(Rational::from_seconds_f64(t, 1000)).as_f64()).unwrap();
        assert_eq!(got.curves, b.curves, "{t}");
        assert_eq!(got.anim, b.anim, "{t}");
    }
    assert!(l.color.as_ref().unwrap().curve_keys.len() <= l.keyframes[&Param::Curves].len() && r.color.as_ref().unwrap().curve_keys.len() == r.keyframes[&Param::Curves].len(), "使わない形は消える");
    // つなぐと元に戻る（見た目）
    ed.apply(Command::JoinClips { timeline_id: s.clone(), clip_id: right.clone() }).unwrap();
    let j = clip(&ed, &c);
    for (i, b) in before.iter().enumerate() {
        let got = j.color_at(i as f64 * 0.5).unwrap();
        assert_eq!(got.curves, b.curves, "つないだ後 {}", i as f64 * 0.5);
    }
    // 外すと頭の形が固定の形として残る
    set_keys(&mut ed, &c, Param::Curves, Vec::new()).unwrap();
    let cl = clip(&ed, &c);
    assert_eq!(cl.color.as_ref().unwrap().curves, bright);
    assert!(cl.color.as_ref().unwrap().curve_keys.is_empty() && !cl.is_animated(Param::Curves));

    // LUT のファイル: 2 つの LUT（同じ段数）を混ぜる・LUT なしとの間は強さを割合ぶん弱める
    let dir = std::env::temp_dir().join(format!("ltv_core_lutkeys_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cube = |name: &str, f: &dyn Fn([f32; 3]) -> [f32; 3]| {
        let mut t = String::from("LUT_3D_SIZE 3\n");
        for b in 0..3 {
            for g in 0..3 {
                for r in 0..3 {
                    let o = f([r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0]);
                    t += &format!("{} {} {}\n", o[0], o[1], o[2]);
                }
            }
        }
        let p = dir.join(name);
        std::fs::write(&p, t).unwrap();
        p.to_string_lossy().into_owned()
    };
    let warm = cube("warm.cube", &|c| [(c[0] * 1.2).min(1.0), c[1], c[2] * 0.7]);
    let cool = cube("cool.cube", &|c| [c[0] * 0.7, c[1], (c[2] * 1.2).min(1.0)]);
    let base = clip(&ed, &c).color.unwrap();
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { curves: ToneCurves::default(), lut: Some(LutRef { path: warm.clone(), strength: 80.0 }), ..base.clone() }) }).unwrap();
    set_keys(&mut ed, &c, Param::LutFile, vec![k(0, NEW_SHAPE), k(4, NEW_SHAPE), k(8, NEW_SHAPE)]).unwrap();
    let cc = clip(&ed, &c).color.unwrap();
    assert_eq!(cc.lut_keys, vec![warm.clone(); 3]);
    // 読めないファイルは断る。空の文字は LUT なし
    assert!(ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { lut_keys: vec![warm.clone(), dir.join("none.cube").to_string_lossy().into_owned(), String::new()], ..cc.clone() }) }).is_err());
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: Some(ColorCorrection { lut_keys: vec![warm.clone(), cool.clone(), String::new()], ..cc.clone() }) }).unwrap();
    let cl = clip(&ed, &c);
    let only_lut = |path: &str, strength: f64| ColorCorrection { lut: Some(LutRef { path: path.into(), strength }), ..Default::default() };
    let x = [0.3f32, 0.6, 0.9];
    // warm → cool の真ん中: 2 つの出力の平均（強さ 80%）
    let m = cl.color_at(2.0).unwrap();
    assert_eq!(m.lut.as_ref().unwrap().path, warm, "見せるのは前のキーフレームのファイル");
    let got = prog(&m).apply(x);
    let (a, b) = (prog(&only_lut(&warm, 80.0)).apply(x), prog(&only_lut(&cool, 80.0)).apply(x));
    for ch in 0..3 {
        assert!((got[ch] - (a[ch] + b[ch]) / 2.0).abs() < 1e-4, "{got:?} {a:?} {b:?}");
    }
    // cool → なし の 1/4: cool を 80% × 3/4 で
    let q = cl.color_at(5.0).unwrap();
    let got = prog(&q).apply(x);
    let want = prog(&only_lut(&cool, 60.0)).apply(x);
    for ch in 0..3 {
        assert!((got[ch] - want[ch]).abs() < 1e-4, "{got:?} {want:?}");
    }
    // 最後（LUT なし）は何もしない
    assert!(prog(&cl.color_at(9.0).unwrap()).is_identity() || prog(&cl.color_at(9.0).unwrap()).apply(x) == x);
    // LUT の強さのキーフレームも効く
    set_keys(&mut ed, &c, Param::LutStrength, vec![k(0, 0.0), k(4, 100.0)]).unwrap();
    let got = prog(&clip(&ed, &c).color_at(2.0).unwrap()).apply(x);
    let (a, b) = (prog(&only_lut(&warm, 50.0)).apply(x), prog(&only_lut(&cool, 50.0)).apply(x));
    for ch in 0..3 {
        assert!((got[ch] - (a[ch] + b[ch]) / 2.0).abs() < 1e-4);
    }
    // 外すと頭のファイルが固定の LUT として残る（強さはそのまま）
    set_keys(&mut ed, &c, Param::LutFile, Vec::new()).unwrap();
    let cc = clip(&ed, &c).color.unwrap();
    assert_eq!(cc.lut.as_ref().map(|l| l.path.clone()), Some(warm.clone()));
    assert!(cc.lut_keys.is_empty());
    // 色補正を外すと形の値のキーフレームも外れる
    set_keys(&mut ed, &c, Param::Curves, vec![k(0, NEW_SHAPE)]).unwrap();
    ed.apply(Command::SetClipColor { timeline_id: s.clone(), clip_id: c.clone(), color: None }).unwrap();
    assert!(!clip(&ed, &c).is_animated(Param::Curves));
    let _ = std::fs::remove_dir_all(&dir);
}

/// LUT のファイル: 協力者に渡す ZIP・フォルダに入れ、開いた場所で探し（場所の解決）、保存で相対パスを作り直し、返すときは渡した LUT を入れない
#[test]
fn lut_files_package_and_resolve() {
    use lemonteavideo_core::color::LutRef;
    use lemonteavideo_core::keyframe::{Param, NEW_SHAPE};
    let root = std::env::temp_dir().join(format!("ltv_core_lutpkg_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let src = root.join("src");
    std::fs::create_dir_all(src.join("luts")).unwrap();
    let cube = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
    let a = src.join("luts").join("look.cube");
    let b = src.join("luts").join("keyed.cube");
    let g = src.join("luts").join("group.cube");
    for p in [&a, &b, &g] {
        std::fs::write(p, cube).unwrap();
    }
    let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let st = SequenceSettings { color_extended: true, edit_extended: true, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
    let c = ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: v, source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(10), link: None }).unwrap().created[0].clone();
    let node = ColorCorrection { lut: Some(LutRef { path: s(&g), strength: 40.0 }), ..Default::default() };
    ed.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: c.clone(), color: Some(ColorCorrection { lut: Some(LutRef { path: s(&a), strength: 100.0 }), nodes: vec![node], ..Default::default() }) }).unwrap();
    let k = |t: i64| lemonteavideo_core::Keyframe { time: Rational::integer(t), value: NEW_SHAPE, interp: Default::default(), handles: None };
    ed.apply(Command::SetClipKeyframes { timeline_id: tl.clone(), clip_id: c.clone(), param: Param::LutFile, keyframes: vec![k(0), k(5)] }).unwrap();
    let mut cc = ed.project.sequence(&tl).unwrap().tracks[0].clips[0].color.clone().unwrap();
    cc.lut_keys[1] = s(&b);
    ed.apply(Command::SetClipColor { timeline_id: tl.clone(), clip_id: c.clone(), color: Some(cc) }).unwrap();
    assert_eq!(ed.project.lut_paths(), vec![s(&a), s(&b), s(&g)]);
    // 保存: 相対パスを作る
    let mut p = ed.project.clone();
    let proj = src.join("p.ltvproj");
    io::save(&mut p, &proj).unwrap();
    assert_eq!(p.lut_files.iter().map(|l| l.relative_path.clone().unwrap()).collect::<Vec<_>>(), vec!["luts/look.cube", "luts/keyed.cube", "luts/group.cube"]);
    // 渡す: LUTs/ に入れて相対パスをそこへ。渡した記録に残す
    let bundle = collab::handover(&p, false);
    let rels: Vec<&str> = bundle.files.iter().filter(|f| f.kind == collab::FileKind::Lut).map(|f| f.rel.as_str()).collect();
    assert_eq!(rels, vec!["LUTs/look.cube", "LUTs/keyed.cube", "LUTs/group.cube"]);
    assert_eq!(bundle.project.collaboration.as_ref().unwrap().luts.len(), 3);
    let dst = root.join("dst");
    collab::write_folder(&bundle, "p.ltvproj", &dst, &mut |_| true).unwrap();
    // 元の場所を消して（別の PC のつもり）、渡したフォルダのプロジェクトを開く: LUTs/ で見つけ、元の場所を home_path に残す
    std::fs::remove_dir_all(src.join("luts")).unwrap();
    let opened = std::fs::read_dir(&dst).unwrap().map(|e| e.unwrap().path()).find(|p| p.extension().is_some_and(|e| e == "ltvproj")).expect("プロジェクト");
    let (q, _) = io::load(&opened).unwrap();
    let paths = q.lut_paths();
    assert_eq!(paths.len(), 3);
    for (path, name) in paths.iter().zip(["look.cube", "keyed.cube", "group.cube"]) {
        assert!(std::path::Path::new(path).is_file() && path.ends_with(name) && path.contains("LUTs"), "{path}");
    }
    assert!(q.lut_files.iter().all(|l| l.home_path.is_some()));
    assert!(io::missing_luts(&q).is_empty());
    // 返す: 渡した LUT は入れない。足した LUT は Added/LUTs/
    let added = dst.join("new.cube");
    std::fs::write(&added, cube).unwrap();
    let mut q2 = q.clone();
    let mut cc = q2.sequences.iter().find(|x| x.id == tl).unwrap().tracks[0].clips[0].color.clone().unwrap();
    cc.nodes[0].lut = Some(LutRef { path: s(&added), strength: 50.0 });
    q2.sequences.iter_mut().find(|x| x.id == tl).unwrap().tracks[0].clips[0].color = Some(cc);
    let back = collab::give_back(&q2).unwrap();
    let rels: Vec<&str> = back.files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(rels, vec!["Added/LUTs/new.cube"]);
    // 見つからない LUT は数える
    std::fs::remove_dir_all(dst.join("LUTs")).unwrap();
    assert_eq!(io::missing_luts(&q).len(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

/// グループにまとめるとき: 切り抜くトラックとマットのトラックを両方まとめたら、グループの中でもトラックマットの組を保つ
#[test]
fn nest_keeps_track_matte() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let track = |ed: &mut Editor, name: &str| ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: name.into() }).unwrap().created[0].clone();
    let (bg, matte, person) = (track(&mut ed, "V1"), track(&mut ed, "M"), track(&mut ed, "P"));
    let clip = |ed: &mut Editor, t: &str| {
        let text = ClipSource::Text { text: "a".into(), style: TextStyle::default() };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.into(), source: text, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap().created[0].clone()
    };
    let ids = vec![clip(&mut ed, &bg), clip(&mut ed, &matte), clip(&mut ed, &person)];
    ed.apply(Command::SetTrackMatte { timeline_id: s.clone(), track_id: person.clone(), matte: Some(TrackMatte { track_id: matte.clone(), mode: MatteMode::Luma }) }).unwrap();
    // マットのトラックだけ外したときは組を作らない
    let only = ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: vec![ids[0].clone(), ids[2].clone()], name: "g0".into() }).unwrap();
    let g0 = ed.project.sequences.iter().find(|q| q.name == "g0").unwrap();
    assert!(g0.tracks.iter().all(|t| t.matte.is_none()), "{only:?}");
    ed.undo();
    ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: ids, name: "g".into() }).unwrap();
    let g = ed.project.sequences.iter().find(|q| q.name == "g").unwrap();
    assert_eq!(g.tracks.len(), 3);
    let m = g.tracks[2].matte.as_ref().expect("人物のトラックのマット");
    assert_eq!(m.track_id, g.tracks[1].id);
    assert_eq!(m.mode, MatteMode::Luma);
    assert!(g.tracks[0].matte.is_none() && g.tracks[1].matte.is_none());
}

/// 文字の縦の中心: 既定は行の高さ（保存形式に出さず、前のファイルも今までどおり）。見た目は "ink" で保存して読み直せる
#[test]
fn text_v_center_format() {
    let st = TextStyle::default();
    assert_eq!(st.v_center, TextVCenter::Line);
    let j = serde_json::to_value(&st).unwrap();
    assert!(j.get("v_center").is_none(), "{j}");
    let old: TextStyle = serde_json::from_str(r##"{"size":40,"color":"#FFFFFF"}"##).unwrap();
    assert_eq!(old.v_center, TextVCenter::Line);
    let ink = TextStyle { v_center: TextVCenter::Ink, ..TextStyle::default() };
    let j = serde_json::to_value(&ink).unwrap();
    assert_eq!(j["v_center"], "ink");
    assert_eq!(serde_json::from_value::<TextStyle>(j).unwrap(), ink);
}

/// 逆再生: 映像トラックの素材のクリップだけ。素材の範囲を後ろから前へ映し (頭で範囲の最後のフレーム)、分割しても見た目は変わらない
#[test]
fn reverse_clip() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: "a".into(), info: Some(info(30)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let src = ClipSource::Media { media_id: m, stream_index: None };
    let add = |ed: &mut Editor, t: &str| ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.into(), source: src.clone(), start: Rational::integer(10), source_in: Rational::integer(2), duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    let c = add(&mut ed, &v);
    let ac = add(&mut ed, &a);
    // 音声トラックのクリップは逆にしない
    assert!(ed.apply(Command::SetClipReverse { timeline_id: s.clone(), clip_ids: vec![ac], reverse: true }).is_err());
    ed.apply(Command::SetClipReverse { timeline_id: s.clone(), clip_ids: vec![c.clone()], reverse: true }).unwrap();
    let get = |ed: &Editor, id: &str| {
        let q = ed.project.sequence(&s).unwrap();
        let (ti, ci) = q.find_clip(id).unwrap();
        q.tracks[ti].clips[ci].clone()
    };
    let cl = get(&ed, &c);
    assert!(cl.reverse);
    // 頭は範囲の最後 (6 秒の直前)、終わりに向かって 2 秒へ
    assert!((cl.media_time_f64(10.0, 0.0) - 6.0).abs() < 1e-3);
    assert!((cl.media_time_f64(13.0, 0.0) - 3.0).abs() < 1e-3);
    assert!((cl.media_time_f64(13.99, 0.0) - 2.01).abs() < 1e-3);
    // 保存して読み直しても同じ。逆でないクリップには書かない
    let j = serde_json::to_value(&cl).unwrap();
    assert_eq!(j["reverse"], true);
    // 分割: 左右の素材の範囲を入れ替え、どの時刻でも同じフレームを読む
    let before: Vec<f64> = (0..40).map(|i| cl.media_time_f64(10.0 + i as f64 * 0.1, 0.0)).collect();
    let r = ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: c.clone(), at: Rational::new(23, 2) }).unwrap().created[0].clone();
    let (l, rr) = (get(&ed, &c), get(&ed, &r));
    for (i, b) in before.iter().enumerate() {
        let t = 10.0 + i as f64 * 0.1;
        let x = if t < 11.5 { l.media_time_f64(t, 0.0) } else { rr.media_time_f64(t, 0.0) };
        assert!((x - b).abs() < 1e-3, "{t}: {x} ≠ {b}");
    }
    assert!(rr.reverse && l.reverse);
    // 戻す
    ed.apply(Command::SetClipReverse { timeline_id: s.clone(), clip_ids: vec![c.clone()], reverse: false }).unwrap();
    assert!(serde_json::to_value(get(&ed, &c)).unwrap().get("reverse").is_none());
}

/// 色ごとのマーカーへの名前の一括適用 (セトリの貼り付け): 時刻順に 1 行ずつ。1 回の取り消しで戻る
#[test]
fn rename_markers_by_color() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let mut ids = vec![];
    for (t, c) in [(30, "red"), (10, "red"), (20, ""), (40, "red")] {
        let m = ed.apply(Command::AddMarker { timeline_id: s.clone(), time: Rational::integer(t), name: "x".into(), comment: String::new() }).unwrap().created[0].clone();
        ed.apply(Command::EditMarker { timeline_id: s.clone(), marker_id: m.clone(), name: None, comment: None, color: Some(c.into()), time: None, chapter: None, duration: None }).unwrap();
        ids.push(m);
    }
    let names = marker_name_lines("1. 開演\r\n\r\n02) 二曲目\n#3 三曲目\n4 アンコール\n\n", true, true);
    assert_eq!(names, ["開演", "二曲目", "三曲目", "アンコール"]);
    assert_eq!(marker_name_lines("a\n\nb\n", false, false), ["a", "", "b"]);
    assert_eq!(marker_name_lines("1st Love\n1999\nMusic", true, true), ["1st Love", "1999", "Music"]);
    ed.apply(Command::RenameMarkersByColor { timeline_id: s.clone(), color: Some("red".into()), names }).unwrap();
    let name = |ed: &Editor, id: &str| ed.project.sequence(&s).unwrap().markers.iter().find(|m| m.id == id).unwrap().name.clone();
    assert_eq!([name(&ed, &ids[1]), name(&ed, &ids[0]), name(&ed, &ids[3]), name(&ed, &ids[2])], ["開演", "二曲目", "三曲目", "x"]);
    // 既定の黄色 (色なし) も "yellow" で選べる
    assert_eq!(markers_of_color(&ed.project.sequence(&s).unwrap().markers, "yellow").len(), 1);
    assert!(ed.undo());
    assert_eq!(name(&ed, &ids[1]), "x");
    assert!(ed.apply(Command::RenameMarkersByColor { timeline_id: s.clone(), color: Some("pink".into()), names: vec![] }).is_err());
    // 色を省略するとすべてのマーカーへ時刻順に
    ed.apply(Command::RenameMarkersByColor { timeline_id: s.clone(), color: None, names: vec!["a".into(), "b".into(), "c".into()] }).unwrap();
    assert_eq!([name(&ed, &ids[1]), name(&ed, &ids[2]), name(&ed, &ids[0]), name(&ed, &ids[3])], ["a", "b", "c", "x"]);
}

use lemonteavideo_core::command::{Command, Editor, NewAngle};
use lemonteavideo_core::transcript::{self, Filter};
use lemonteavideo_core::*;

fn info(secs: i64) -> MediaInfo {
    MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(secs), video: None, audio: vec![] }
}

fn r(s: f64) -> Rational {
    Rational::from_seconds_f64(s, 1000)
}

fn seg(a: f64, b: f64, t: &str) -> TranscriptSegment {
    TranscriptSegment { start: r(a), end: r(b), text: t.into(), hidden: false }
}

/// 2 カメラのマルチカメラ（cam2 は 3 秒遅れて開始）+ それを載せたタイムライン。
fn setup() -> (Editor, String, String, String, String) {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m1 = ed.apply(Command::AddMedia { path: "a.mov".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let m2 = ed.apply(Command::AddMedia { path: "b.mov".into(), info: Some(info(100)), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let mc = ed
        .apply(Command::CreateMulticam {
            name: "mc".into(),
            angles: vec![
                NewAngle { media_id: m1.clone(), name: None, offset: Rational::ZERO, vr: None },
                NewAngle { media_id: m2.clone(), name: None, offset: Rational::integer(3), vr: None },
            ],
            settings: None,
        })
        .unwrap()
        .created[0]
        .clone();
    let tl = ed.apply(Command::CreateMulticamTimeline { name: "tl".into(), multicam_id: mc.clone(), audio_mode: MulticamAudioMode::Mixed }).unwrap().created[0].clone();
    (ed, m1, m2, mc, tl)
}

#[test]
fn multicam_offset_applies() {
    let (mut ed, _m1, m2, mc, _tl) = setup();
    ed.apply(Command::AddTranscript {
        media_id: m2,
        stream_index: None,
        range_start: r(0.0),
        range_end: r(20.0),
        language: "ja".into(),
        model: "test".into(),
        segments: vec![seg(1.0, 2.5, "こんにちは"), seg(10.0, 12.0, "さようなら")],
    })
    .unwrap();
    let p = &ed.project;
    let segs = transcript::placed_segments(p, p.sequence(&mc).unwrap(), &Filter::default());
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].start, r(4.0));
    assert_eq!(segs[0].end, r(5.5));
    let srt = transcript::to_srt(&segs);
    assert!(srt.starts_with("1\n00:00:04,000 --> 00:00:05,500\nこんにちは\n"), "{srt}");
    assert!(transcript::to_vtt(&segs).contains("00:00:13.000 --> 00:00:15.000"));
}

#[test]
fn timeline_clips_cut_and_shift() {
    let (mut ed, m1, _m2, _mc, tl) = setup();
    ed.apply(Command::AddTranscript {
        media_id: m1.clone(),
        stream_index: None,
        range_start: r(0.0),
        range_end: r(60.0),
        language: "ja".into(),
        model: "test".into(),
        segments: vec![seg(1.0, 3.0, "A"), seg(9.0, 11.0, "B"), seg(30.0, 31.0, "C")],
    })
    .unwrap();
    // 音声トラックのグループのクリップは外して、映像のクリップだけで確かめる
    let audio_clip = ed.project.sequence(&tl).unwrap().tracks[1].clips[0].id.clone();
    ed.apply(Command::DeleteClip { timeline_id: tl.clone(), clip_id: audio_clip }).unwrap();
    // タイムラインのクリップを 10 秒で分割し、後半を削除 → 10 秒以降の字幕は出ない。B は 10 秒で切れる。
    let clip_id = ed.project.sequence(&tl).unwrap().tracks[0].clips[0].id.clone();
    let o = ed.apply(Command::SplitClip { timeline_id: tl.clone(), clip_id, at: r(10.0) }).unwrap();
    ed.apply(Command::DeleteClip { timeline_id: tl.clone(), clip_id: o.created[0].clone() }).unwrap();
    let p = &ed.project;
    let segs = transcript::placed_segments(p, p.sequence(&tl).unwrap(), &Filter::default());
    let texts: Vec<_> = segs.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["A", "B"]);
    assert_eq!(segs[1].end, r(10.0));

    // 残ったクリップをさらに 2 秒と 9.5 秒で分割（アングル切り替え相当）→ 行は分かれない
    let clip_id = p.sequence(&tl).unwrap().tracks[0].clips[0].id.clone();
    let o = ed.apply(Command::SplitClip { timeline_id: tl.clone(), clip_id: clip_id.clone(), at: r(2.0) }).unwrap();
    ed.apply(Command::SplitClip { timeline_id: tl.clone(), clip_id: o.created[0].clone(), at: r(9.5) }).unwrap();
    let p = &ed.project;
    let segs = transcript::placed_segments(p, p.sequence(&tl).unwrap(), &Filter::default());
    assert_eq!(segs.len(), 2);
    assert_eq!((segs[0].start, segs[0].end), (r(1.0), r(3.0)));
    assert_eq!((segs[1].start, segs[1].end), (r(9.0), r(10.0)));

    // 最後のクリップ（9.5〜10 秒）を 20 秒へ移動 → B の後半だけ 20 秒からに分かれる
    let clip_id = p.sequence(&tl).unwrap().tracks[0].clips[2].id.clone();
    ed.apply(Command::MoveClip { timeline_id: tl.clone(), clip_id, start: r(20.0), track_id: None }).unwrap();
    let p = &ed.project;
    let segs = transcript::placed_segments(p, p.sequence(&tl).unwrap(), &Filter::default());
    let spans: Vec<_> = segs.iter().map(|s| (s.start, s.end)).collect();
    assert_eq!(spans, [(r(1.0), r(3.0)), (r(9.0), r(9.5)), (r(20.0), r(20.5))]);
}

#[test]
fn retranscribe_range_replaces_overlap_and_edit() {
    let (mut ed, m1, _m2, mc, _tl) = setup();
    let t1 = ed
        .apply(Command::AddTranscript {
            media_id: m1.clone(),
            stream_index: None,
            range_start: r(0.0),
            range_end: r(30.0),
            language: "ja".into(),
            model: "x".into(),
            segments: vec![seg(1.0, 2.0, "一"), seg(11.0, 12.0, "二"), seg(21.0, 22.0, "三")],
        })
        .unwrap()
        .created[0]
        .clone();
    // 10〜15 秒だけやり直す
    ed.apply(Command::AddTranscript {
        media_id: m1.clone(),
        stream_index: None,
        range_start: r(10.0),
        range_end: r(15.0),
        language: "ja".into(),
        model: "x".into(),
        segments: vec![seg(11.0, 12.5, "に")],
    })
    .unwrap();
    ed.apply(Command::EditTranscriptSegment { transcript_id: t1.clone(), index: 1, text: Some("さん".into()), start: None, end: None, hidden: None }).unwrap();
    ed.apply(Command::EditTranscriptSegment { transcript_id: t1, index: 0, text: None, start: None, end: None, hidden: Some(true) }).unwrap();
    let p = &ed.project;
    let segs = transcript::placed_segments(p, p.sequence(&mc).unwrap(), &Filter::default());
    let texts: Vec<_> = segs.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, ["に", "さん"]);

    // 保存して読み直しても同じ
    let (p2, _) = io::load_from_str(&io::to_string(p)).unwrap();
    assert_eq!(p2.transcripts, p.transcripts);
}

/// 途中を切って詰めたタイムライン: 残した所の素材の区間を漏れなく返し、捨てた所は入れない
#[test]
fn spans_follow_cut_timeline() {
    let (mut ed, m1, _m2, _mc, _tl) = setup();
    let t2 = ed.apply(Command::CreateTimeline { name: "t2".into(), settings: None }).unwrap().created[0].clone();
    let a1 = ed.apply(Command::AddTrack { timeline_id: t2.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    // 素材の 0〜20 秒と 40〜60 秒 (間の 20 秒を捨てて詰めた)、そのあとに 58 秒からもう一度
    for (start, src, dur) in [(0.0, 0.0, 20.0), (20.0, 40.0, 20.0), (40.0, 58.0, 2.0)] {
        ed.apply(Command::AddClip { timeline_id: t2.clone(), track_id: a1.clone(), source: ClipSource::Media { media_id: m1.clone(), stream_index: None }, start: r(start), source_in: r(src), duration: r(dur), link: None }).unwrap();
    }
    let p = &ed.project;
    let seq = p.sequence(&t2).unwrap();
    let get = |a: f64, b: f64, j: f64| -> Vec<(Rational, Rational)> { transcript::media_spans(p, seq, &m1, (r(a), r(b)), r(j)).iter().map(|s| (s.from, s.to)).collect() };
    assert_eq!(get(0.0, 42.0, 1.0), [(r(0.0), r(20.0)), (r(40.0), r(60.0))]);
    assert_eq!(get(10.0, 25.0, 1.0), [(r(10.0), r(20.0)), (r(40.0), r(45.0))]);
    // 範囲の頭がちょうど切れ目でも、前のクリップは入らない
    assert_eq!(get(20.0, 30.0, 1.0), [(r(40.0), r(50.0))]);
    // すき間が短ければつなぐ (対応は区間ごと)
    let s = transcript::media_spans(p, seq, &m1, (r(0.0), r(40.0)), r(20.0));
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].to_sequence(r(5.0)), s[0].to_sequence(r(45.0))), (r(5.0), r(25.0)));
    assert!(get(50.0, 60.0, 1.0).is_empty());
}

/// 速度を変えたクリップ: 行の位置（強調・追従・字幕・移動に使う）も、文字起こしする範囲の変換も速度に合わせる
#[test]
fn speed_changed_clips_map_times() {
    let (mut ed, m1, m2, _mc, tl) = setup();
    for (m, segs) in [(&m1, vec![seg(1.0, 3.0, "A")]), (&m2, vec![seg(10.0, 12.0, "B")])] {
        ed.apply(Command::AddTranscript { media_id: m.clone(), stream_index: None, range_start: r(0.0), range_end: r(60.0), language: "ja".into(), model: "test".into(), segments: segs }).unwrap();
    }
    let audio_clip = ed.project.sequence(&tl).unwrap().tracks[1].clips[0].id.clone();
    ed.apply(Command::DeleteClip { timeline_id: tl.clone(), clip_id: audio_clip }).unwrap();
    // マルチカメラのネストのクリップを 200% に（cam2 は 3 秒遅れ）
    let clip_id = ed.project.sequence(&tl).unwrap().tracks[0].clips[0].id.clone();
    ed.apply(Command::SetClipSpeed { timeline_id: tl.clone(), clip_ids: vec![clip_id], speed: Rational::integer(2), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    let p = &ed.project;
    let seq = p.sequence(&tl).unwrap();
    let segs = transcript::placed_segments(p, seq, &Filter::default());
    let spans: Vec<_> = segs.iter().map(|s| (s.text.as_str(), s.start, s.end)).collect();
    assert_eq!(spans, [("A", r(0.5), r(1.5)), ("B", r(6.5), r(7.5))]);
    // 文字起こしする範囲: タイムライン 6.5〜7.5 秒 → cam2 の素材 10〜12 秒
    let m = transcript::media_mapping_at(p, seq, &m2, r(7.0)).unwrap();
    assert_eq!((m.to_media(r(6.5)), m.to_media(r(7.5))), (r(10.0), r(12.0)));
    assert_eq!(m.to_sequence(r(10.0)), r(6.5));
    let m = transcript::media_mapping_at(p, seq, &m1, r(1.0)).unwrap();
    assert_eq!(m.to_media(r(1.5)), r(3.0));

    // 素材をそのまま置いたクリップ（4 秒から、素材の 20 秒から、50%）
    let t2 = ed.apply(Command::CreateTimeline { name: "t2".into(), settings: None }).unwrap().created[0].clone();
    let a1 = ed.apply(Command::AddTrack { timeline_id: t2.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    ed.apply(Command::AddTranscript { media_id: m1.clone(), stream_index: None, range_start: r(0.0), range_end: r(60.0), language: "ja".into(), model: "test".into(), segments: vec![seg(22.0, 23.0, "C")] }).unwrap();
    let c = ed
        .apply(Command::AddClip { timeline_id: t2.clone(), track_id: a1, source: ClipSource::Media { media_id: m1.clone(), stream_index: None }, start: r(4.0), source_in: r(20.0), duration: r(5.0), link: None })
        .unwrap()
        .created[0]
        .clone();
    ed.apply(Command::SetClipSpeed { timeline_id: t2.clone(), clip_ids: vec![c], speed: Rational::new(1, 2), change_pitch: false, ripple: false, keep_duration: false, linked: true }).unwrap();
    let p = &ed.project;
    let seq = p.sequence(&t2).unwrap();
    let segs = transcript::placed_segments(p, seq, &Filter::default());
    let spans: Vec<_> = segs.iter().map(|s| (s.text.as_str(), s.start, s.end)).collect();
    assert_eq!(spans, [("C", r(8.0), r(10.0))]);
    let m = transcript::media_mapping_at(p, seq, &m1, r(9.0)).unwrap();
    assert_eq!((m.to_media(r(8.0)), m.to_media(r(10.0))), (r(22.0), r(23.0)));
    // 範囲の外でも、いちばん近いクリップの対応を使う
    assert_eq!(transcript::media_mapping_at(p, seq, &m1, r(30.0)), Some(m));
    assert_eq!(transcript::media_mapping_at(p, seq, &m2, r(9.0)), None);
}

#[test]
fn search_ignores_case() {
    for (text, query, hit) in [("Hello everyone, and welcome", "hello EVERY", true), ("Привет всем", "привет", true), ("今日はいい天気", "天気", true), ("Hello", "help", false), ("何か", "", true)] {
        assert_eq!(transcript::matches(text, query), hit, "{text} / {query}");
    }
}

//! 点検で見つかった、まれな条件の不具合の試験 (2026-12-27): チャプター・キーフレームの分割・グループ・リンク・アングル・同期位置・
//! 配置の自動調整・何も変わらない操作

use lemonteavideo_core::chapters;
use lemonteavideo_core::command::{Command, Editor, NewAngle};
use lemonteavideo_core::keyframe::{self, Interp, Keyframe, Param};
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

fn editor() -> (Editor, String, [String; 4], String) {
    let mut ed = Editor::new(Project::new("t", SequenceSettings { edit_extended: true, ..Default::default() }));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let t = [(TrackKind::Video, "V1"), (TrackKind::Video, "V2"), (TrackKind::Audio, "A1"), (TrackKind::Audio, "A2")]
        .map(|(kind, name)| ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: name.into() }).unwrap().created[0].clone());
    let info = MediaInfo { video_tracks: Vec::new(), duration: r(100), video: None, audio: vec![] };
    let m = ed.apply(Command::AddMedia { path: "x.mov".into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    (ed, s, t, m)
}

fn put(ed: &mut Editor, s: &str, t: &str, m: &str, from: i64, to: i64, link: Option<&str>) -> String {
    let source = ClipSource::Media { media_id: m.into(), stream_index: None };
    let cmd = Command::AddClip { timeline_id: s.into(), track_id: t.into(), source, start: r(from), source_in: r(from), duration: r(to - from), link: link.map(String::from) };
    ed.apply(cmd).unwrap().created[0].clone()
}

fn clip(ed: &Editor, s: &str, id: &str) -> Clip {
    let q = ed.project.sequence(s).unwrap();
    let (t, c) = q.find_clip(id).unwrap();
    q.tracks[t].clips[c].clone()
}

fn angle(media_id: String) -> NewAngle {
    NewAngle { media_id, name: None, offset: r(0), vr: None }
}

/// タイムラインの終わりより後ろに残ったチャプターは書かない (終わりが始まりより前になり、ffmpeg が読めない)
#[test]
fn chapters_after_the_end_are_left_out() {
    let (mut ed, s, ..) = editor();
    for t in [0, 30, 90] {
        ed.apply(Command::AddMarker { timeline_id: s.clone(), time: r(t), name: format!("{t}"), comment: String::new() }).unwrap();
    }
    let marks = &ed.project.sequence(&s).unwrap().markers;
    for x in [chapters::ffmetadata(marks, r(60)), chapters::matroska_xml(marks, r(60)), chapters::description(marks, r(60))] {
        assert!(x.text.contains("30") && !x.text.contains("90"), "{}", x.text);
        assert!(x.warnings.iter().any(|w| w.contains("1 個")), "{:?}", x.warnings);
    }
    assert!(chapters::ffmetadata(marks, r(60)).text.contains("START=30000\nEND=60000"));
    assert!(chapters::ffmetadata(marks, r(100)).warnings.is_empty());
}

/// ハンドルを深く交差させたベジェの途中で切っても、動きの形は変わらず、書ける形 (ハンドルの x が 0〜1) のまま
#[test]
fn cutting_crossed_curves_keeps_the_shape() {
    for p in [Param::X, Param::TextColor] {
        let (v0, v1) = if p == Param::X { (0.0, 100.0) } else { (keyframe::pack_rgba([0, 0, 0, 255]), keyframe::pack_rgba([255; 4])) };
        for (x1, x2) in [(1.0, 0.0), (0.95, 0.05), (0.9, 0.1), (0.7, 0.0), (0.8, 0.2), (0.3, 0.7)] {
            let mut a = Keyframe::new(r(0), v0);
            (a.interp, a.handles) = (Interp::Bezier, Some([x1, 0.0, x2, 0.0]));
            let keys = vec![a, Keyframe::new(r(10), v1)];
            for cut in 1..10 {
                for (lo, hi) in [(r(0), r(cut)), (r(cut), r(10))] {
                    let mut got = keys.clone();
                    keyframe::trim_param(p, &mut got, lo, hi);
                    assert!(got.first().unwrap().time == lo && got.last().unwrap().time == hi);
                    assert!(got.windows(2).all(|w| w[0].time < w[1].time));
                    assert!(got.iter().all(|k| k.handles.is_none_or(|h| (0.0..=1.0).contains(&h[0]) && (0.0..=1.0).contains(&h[2]))));
                    for i in 0..=200 {
                        let t = lo + (hi - lo) * Rational::new(i, 200);
                        let (x, y) = (keyframe::eval_param(p, &keys, t.as_f64()).unwrap(), keyframe::eval_param(p, &got, t.as_f64()).unwrap());
                        let off = if p == Param::X { (x - y).abs() } else { keyframe::unpack_rgba(x).iter().zip(keyframe::unpack_rgba(y)).map(|(a, b)| (*a as f64 - b as f64).abs()).fold(0.0, f64::max) };
                        assert!(off <= if p == Param::X { 0.02 } else { 1.0 }, "{p:?} ({x1}, {x2}) を {cut} で切った {t}: {x} → {y}");
                    }
                }
            }
        }
    }
}

/// グループを置かないトラックで、まとめたクリップのすぐ後ろのクリップの切れ目のトランジションは外れる。置いたトラックでは残る。
/// 置かなかった音声のクリップの ID は返さない
#[test]
fn grouping_drops_transitions_of_lost_cuts() {
    use lemonteavideo_core::command::TransitionEdge;
    let (mut ed, s, t, m) = editor();
    let pick = [put(&mut ed, &s, &t[0], &m, 0, 10, None), put(&mut ed, &s, &t[1], &m, 0, 10, None)];
    let next = [put(&mut ed, &s, &t[0], &m, 10, 20, None), put(&mut ed, &s, &t[1], &m, 10, 20, None)];
    for c in &next {
        let transition = Some(Transition { kind: TransitionKind::CrossDissolve, duration: r(1) });
        ed.apply(Command::SetClipTransition { timeline_id: s.clone(), clip_id: c.clone(), edge: TransitionEdge::In, audio: false, transition }).unwrap();
    }
    ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: pick.to_vec(), name: "g".into() }).unwrap();
    assert!(clip(&ed, &s, &next[0]).transition_in.is_some(), "グループのクリップに接している");
    assert!(clip(&ed, &s, &next[1]).transition_in.is_none(), "前のクリップがなくなった");

    let (mut ed, s, t, m) = editor();
    let pick = [put(&mut ed, &s, &t[0], &m, 0, 20, None), put(&mut ed, &s, &t[2], &m, 0, 5, None)];
    put(&mut ed, &s, &t[2], &m, 10, 15, None);
    let made = ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: pick.to_vec(), name: "g".into() }).unwrap().created;
    let q = ed.project.sequence(&s).unwrap();
    assert!(made.iter().all(|id| ed.project.sequence(id).is_some() || q.find_clip(id).is_some() || q.track(id).is_some()), "{made:?}");
    assert!(q.tracks.iter().flat_map(|t| &t.clips).all(|c| c.link.is_none()));
}

/// 同じ時刻でもう一度分けても、前に分けて離しておいたクリップとはリンクしない。今回分けた映像と音声どうしはリンクする
#[test]
fn splitting_again_does_not_link_old_pieces() {
    let (mut ed, s, t, m) = editor();
    let ids = [put(&mut ed, &s, &t[0], &m, 0, 20, Some("x")), put(&mut ed, &s, &t[2], &m, 0, 20, Some("x"))];
    let cut = |ed: &mut Editor| ids.each_ref().map(|id| ed.apply(Command::SplitClip { timeline_id: s.clone(), clip_id: id.clone(), at: r(10) }).unwrap().created[0].clone());
    let old = cut(&mut ed);
    let link = |ed: &Editor, id: &str| clip(ed, &s, id).link.unwrap();
    assert_eq!(link(&ed, &old[0]), link(&ed, &old[1]));
    for id in &old {
        ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: id.clone(), start: r(50), track_id: None }).unwrap();
    }
    for id in &ids {
        ed.apply(Command::TrimClip { timeline_id: s.clone(), clip_id: id.clone(), start: None, source_in: None, duration: Some(r(15)) }).unwrap();
    }
    let new = cut(&mut ed);
    assert_eq!(link(&ed, &new[0]), link(&ed, &new[1]));
    assert_ne!(link(&ed, &new[0]), link(&ed, &old[0]));
}

/// 途中で分けた区間の同期位置を、行きすぎて戻しても、素材の終わりまで残る。つなげ直しても欠けない
#[test]
fn angle_offsets_come_back_whole() {
    let (mut ed, ..) = editor();
    let m = ed.project.media[0].id.clone();
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![angle(m)], settings: None }).unwrap().created[0].clone();
    let an = ed.project.sequence(&mc).unwrap().tracks[0].id.clone();
    let first = ed.project.sequence(&mc).unwrap().tracks[0].clips[0].id.clone();
    let right = ed.apply(Command::SplitClip { timeline_id: mc.clone(), clip_id: first, at: r(50) }).unwrap().created[0].clone();
    for o in [-1, -2, -3, -2, -1, 0] {
        ed.apply(Command::SetAngleOffsetAt { timeline_id: mc.clone(), angle_id: an.clone(), at: r(60), offset: r(o) }).unwrap();
        let c = clip(&ed, &mc, &right);
        assert_eq!((c.start, c.end(), c.source_end()), (r(50), r(100 + o), r(100)));
    }
    ed.apply(Command::SetAngleOffsetAt { timeline_id: mc.clone(), angle_id: an, at: r(60), offset: r(-3) }).unwrap();
    ed.apply(Command::JoinClips { timeline_id: mc.clone(), clip_id: right }).unwrap();
    let c = &ed.project.sequence(&mc).unwrap().tracks[0].clips;
    assert_eq!((c.len(), c[0].start, c[0].end()), (1, r(0), r(100)));
}

/// ない angle_id は断る（そのまま書くと、その区間が真っ黒になる）
#[test]
fn unknown_angles_are_refused() {
    let (mut ed, s, t, _) = editor();
    let m = ed.project.media[0].id.clone();
    let mc = ed.apply(Command::CreateMulticam { name: "mc".into(), angles: vec![angle(m)], settings: None }).unwrap().created[0].clone();
    let source = ClipSource::Sequence { timeline_id: mc, angle_id: None, audio_mode: MulticamAudioMode::Mixed };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t[0].clone(), source, start: r(0), source_in: r(0), duration: r(10), link: None }).unwrap().created[0].clone();
    assert!(ed.apply(Command::SetClipAngle { timeline_id: s.clone(), clip_id: c, angle_id: "2".into() }).is_err());
    assert!(ed.apply(Command::SwitchAngleAt { timeline_id: s, track_id: t[0].clone(), at: r(5), angle_id: "zz".into() }).is_err());
}

/// 何も変わらない操作は、「元に戻す」を増やさず、「やり直し」も「保存した」も消さない
#[test]
fn operations_that_change_nothing_leave_no_trace() {
    let (mut ed, s, t, m) = editor();
    let c = put(&mut ed, &s, &t[0], &m, 0, 10, None);
    ed.apply(Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: r(5), track_id: None }).unwrap();
    ed.undo();
    let (n, rev) = (ed.undo_len(), ed.revision);
    ed.apply(Command::MoveClip { timeline_id: s, clip_id: c, start: r(0), track_id: None }).unwrap();
    assert_eq!((ed.undo_len(), ed.revision), (n, rev));
    assert!(ed.redo());
}

/// フォルダごと移したプロジェクトの元の場所に、カメラが付けた同じ名前の別の動画があるとき: 大きさの記録が合う、隣のファイルを使う
/// (プロキシも)。記録のない素材と、どこにも合うものがないときは、今までの順
#[test]
fn opens_the_right_file_among_same_names() {
    use lemonteavideo_core::{Media, Project, SequenceSettings, io};
    let root = std::env::temp_dir().join(format!("ltv_same_names_{}", std::process::id()));
    let (work, archive) = (root.join("work"), root.join("archive"));
    for d in [&work, &archive] {
        std::fs::create_dir_all(d.join("Proxies")).unwrap();
    }
    let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
    // archive が本物 (移したあと)、work は次の仕事
    std::fs::write(archive.join("C0001.MP4"), vec![1u8; 1000]).unwrap();
    std::fs::write(archive.join("Proxies/C0001_Proxy.mkv"), b"right").unwrap();
    std::fs::write(work.join("C0001.MP4"), vec![2u8; 3000]).unwrap();
    std::fs::write(work.join("Proxies/C0001_Proxy.mkv"), b"wrong").unwrap();
    let project = |fp: bool, home: Option<String>| {
        let mut p = Project::new("t", SequenceSettings::default());
        let mut m: Media = serde_json::from_value(serde_json::json!({
            "id": "m1", "path": s(&work.join("C0001.MP4")), "relative_path": "C0001.MP4",
            "proxy": { "path": s(&work.join("Proxies/C0001_Proxy.mkv")), "relative_path": "Proxies/C0001_Proxy.mkv", "origin": "auto" }
        }))
        .unwrap();
        m.home_path = home;
        m.fingerprint = fp.then(|| io::fingerprint(&archive.join("C0001.MP4")).unwrap());
        p.media.push(m);
        p
    };
    let same = |a: &str, b: &std::path::Path| std::path::absolute(a).unwrap() == std::path::absolute(b).unwrap();
    for home in [None, Some(s(&work.join("C0001.MP4")))] {
        let mut p = project(true, home);
        io::resolve_media_paths(&mut p, &archive);
        let m = &p.media[0];
        assert!(same(&m.path, &archive.join("C0001.MP4")), "{}", m.path);
        assert_eq!(m.home_path, None);
        assert!(same(&m.proxy.as_ref().unwrap().path, &archive.join("Proxies/C0001_Proxy.mkv")), "{:?}", m.proxy);
        // もう一度開いても同じ
        io::resolve_media_paths(&mut p, &archive);
        assert!(same(&p.media[0].path, &archive.join("C0001.MP4")));
    }
    // 記録がなければ、今までどおり元の場所
    let mut p = project(false, None);
    io::resolve_media_paths(&mut p, &archive);
    assert!(same(&p.media[0].path, &work.join("C0001.MP4")));
    // 同じ場所で作り直した (大きさが変わった) だけなら、元の場所のまま
    let mut p = project(true, None);
    io::resolve_media_paths(&mut p, &root);
    assert!(same(&p.media[0].path, &work.join("C0001.MP4")) && p.media[0].proxy.is_some());
    let _ = std::fs::remove_dir_all(&root);
}

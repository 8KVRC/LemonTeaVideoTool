//! 元に戻したあとに足したものが、消えたものと同じ ID にならない（ID で覚えている再生の読み込み口などが前のもののまま使われないように）

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;

fn add_media(ed: &mut Editor, path: &str) -> String {
    let info = MediaInfo { video_tracks: Vec::new(), duration: Rational::integer(2), video: None, audio: vec![AudioInfo { stream_index: 0, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }] };
    ed.apply(Command::AddMedia { path: path.into(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone()
}

#[test]
fn ids_are_not_reused_after_undo() {
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let a = add_media(&mut ed, "a.wav");
    assert!(ed.undo());
    assert!(ed.project.media(&a).is_none());
    let b = add_media(&mut ed, "b.wav");
    assert_ne!(a, b, "元に戻したあとの素材が、消えた素材と同じ ID");
    // 元に戻す → やり直しでも、そのあとに足したものは新しい ID
    assert!(ed.undo());
    assert!(ed.redo());
    assert_eq!(ed.project.media(&b).map(|m| m.path.as_str()), Some("b.wav"));
    let c = add_media(&mut ed, "c.wav");
    assert!(c != a && c != b);
    // 何度も戻しても同じ
    assert!(ed.undo() && ed.undo());
    let d = add_media(&mut ed, "d.wav");
    assert!(d != a && d != b && d != c);
}

/// 素材 1 つと、映像のクリップ 1 つのタイムライン: (編集, タイムライン, トラック, クリップ, 素材)
fn one() -> (Editor, String, String, String, String) {
    let mut e = Editor::new(Project::new("p", SequenceSettings::default()));
    let m = e.apply(Command::AddMedia { path: "a.mov".into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = e.apply(Command::CreateTimeline { name: "t".into(), settings: None }).unwrap().created[0].clone();
    let t = e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
    let c = e.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.clone(), source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
    (e, s, t, c, m)
}

/// 何も変わらないまとめ操作は、履歴に足さず、やり直しも消さない。続く変更が、1 つ前の別の操作に入ることもない
#[test]
fn a_batch_that_changes_nothing_leaves_the_history() {
    let (mut e, s, _, c, _) = one();
    let mv = |start: i64| vec![Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: Rational::integer(start), track_id: None }];
    e.apply_batch(mv(2)).unwrap();
    e.apply_batch(mv(5)).unwrap();
    assert!(e.undo());
    let n = e.undo_len();
    e.apply_batch_merged(mv(2), "drag").unwrap();
    assert_eq!(e.undo_len(), n);
    assert!(e.redo(), "やり直しが消えた");
    assert!(e.undo());
    // 掴んだだけのあとに動かしたもの: 1 段増える
    e.apply_batch_merged(mv(2), "drag").unwrap();
    e.apply_batch_merged(mv(3), "drag").unwrap();
    e.apply_batch_merged(mv(4), "drag").unwrap();
    assert_eq!(e.undo_len(), n + 1);
    assert!(e.undo());
    assert_eq!(e.project.sequence(&s).unwrap().tracks[0].clips[0].start, Rational::integer(2));
}

/// 裏で作ったプロキシの登録は、履歴に載らない: 元に戻す・やり直しがそのまま使え、戻してもプロキシは外れない。別のファイルに替わった素材には付けない
#[test]
fn proxies_made_in_the_background_stay_out_of_the_history() {
    let (mut e, s, _, c, m) = one();
    let mv = |start: i64| Command::MoveClip { timeline_id: s.clone(), clip_id: c.clone(), start: Rational::integer(start), track_id: None };
    e.apply(mv(2)).unwrap();
    e.apply(mv(5)).unwrap();
    assert!(e.undo());
    let n = e.undo_len();
    let proxy = ProxyRef { path: "Proxies/a_Proxy.mkv".into(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None };
    e.dirty = false;
    assert!(!e.register_proxy(&m, "別の.mov", &proxy) && !e.dirty && e.project.media(&m).unwrap().proxy.is_none());
    assert!(e.register_proxy(&m, "a.mov", &proxy) && e.dirty);
    assert_eq!(e.undo_len(), n);
    let has = |e: &Editor| e.project.media(&m).is_some_and(|m| m.proxy.as_ref() == Some(&proxy));
    assert!(has(&e) && e.redo() && has(&e) && e.undo() && e.undo() && has(&e));
    assert_eq!(e.project.sequence(&s).unwrap().tracks[0].clips[0].start, Rational::ZERO);
}

/// ロックしたトラックのクリップの速度は変えられない（長さがそのままで、中身だけ速くなっていた）
#[test]
fn speed_respects_locked_tracks() {
    let (mut e, s, t, c, _) = one();
    e.apply(Command::SetTrackLock { timeline_id: s.clone(), track_id: t, locked: true }).unwrap();
    let before = e.project.clone();
    let cmd = Command::SetClipSpeed { timeline_id: s, clip_ids: vec![c], speed: Rational::integer(2), change_pitch: false, ripple: false, keep_duration: false, linked: false };
    assert!(e.apply(cmd).is_err());
    assert_eq!(e.project, before);
}

/// 「グループにまとめる」で、非表示のトラックの絵が出てこない・見えていた絵が消えない
#[test]
fn grouping_keeps_hidden_tracks_hidden() {
    for hidden in [0usize, 1] {
        let (mut e, s, low, a, m) = one();
        let high = e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V2".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m, stream_index: None };
        let b = e.apply(Command::AddClip { timeline_id: s.clone(), track_id: high.clone(), source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let mut ids = [low, high];
        // 並びは下から
        let order: Vec<String> = e.project.sequence(&s).unwrap().tracks.iter().map(|t| t.id.clone()).collect();
        ids.sort_by_key(|i| order.iter().position(|o| o == i));
        e.apply(Command::SetTrack { timeline_id: s.clone(), track_id: ids[hidden].clone(), name: None, muted: Some(true), gain_db: None }).unwrap();
        let g = e.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: vec![a, b], name: "g".into() }).unwrap().created;
        let inner: Vec<bool> = e.project.sequence(&g[0]).unwrap().tracks.iter().map(|t| t.muted).collect();
        assert_eq!(inner, if hidden == 0 { [true, false] } else { [false, true] });
        let outer = e.project.sequence(&s).unwrap();
        let (ti, _) = outer.find_clip(&g[1]).unwrap();
        assert!(!outer.tracks[ti].muted, "グループを非表示のトラックに置いた");
    }
}

/// ダブルクリックの 1 回目で動いた分だけを取り消す。ほかの操作・断られて何も積まなかった操作の前の段は、消さない
#[test]
fn rollback_to_drops_only_merged_steps() {
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::{Project, SequenceSettings, TrackKind};
    let mut e = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = e.apply(Command::CreateTimeline { name: "a".into(), settings: None }).unwrap().created[0].clone();
    let v = e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let name = |n: &str| Command::SetTrack { timeline_id: s.clone(), track_id: v.clone(), name: Some(n.into()), muted: None, gain_db: None };
    e.dirty = false;
    let (before, n, mark) = (e.project.clone(), e.undo_len(), e.undo_mark());
    // 何も積んでいなければ何もしない
    assert!(!e.rollback_to(mark, false));
    assert_eq!((&e.project, e.undo_len()), (&before, n));
    // 続けて動かした 2 段（間で区切っても）は、まとめて取り消す。「保存していない」も元のまま。やり直しには残さない
    e.apply_merged(name("b"), "k").unwrap();
    e.apply_merged(name("c"), "k").unwrap();
    e.end_merge();
    e.apply_batch_merged(vec![name("d")], "k").unwrap();
    assert_eq!(e.undo_len(), n + 2);
    assert!(e.rollback_to(mark, false));
    assert_eq!((&e.project, e.undo_len(), e.dirty, e.can_redo()), (&before, n, false, false));
    // 断った編集は段を積まない: 前の段を消さない
    let mark = e.undo_mark();
    e.apply_merged(name("b"), "k").unwrap();
    e.cancel_to(before.clone(), n);
    assert!(!e.rollback_to(mark, false));
    assert_eq!((&e.project, e.undo_len()), (&before, n));
    // ほかの操作が混ざっていたら、何も消さない
    let mark = e.undo_mark();
    e.apply_merged(name("b"), "k").unwrap();
    e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap();
    let after = e.project.clone();
    assert!(!e.rollback_to(mark, false));
    assert_eq!((&e.project, e.undo_len()), (&after, n + 2));
    // 「元に戻す」「やり直し」で積み直した段も消さない
    let mark = e.undo_mark();
    assert!(e.undo() && e.redo());
    assert!(!e.rollback_to(mark, false));
    assert_eq!(e.project, after);
}

/// 続けて当てたいくつかの操作を、1 回の「元に戻す」にまとめる。何も変わらない操作が混ざっていてもよい
#[test]
fn several_operations_join_into_one_undo() {
    use lemonteavideo_core::command::{Command, Editor};
    use lemonteavideo_core::{Project, SequenceSettings, TrackKind};
    let mut e = Editor::new(Project::new("t", SequenceSettings::default()));
    let s = e.apply(Command::CreateTimeline { name: "a".into(), settings: None }).unwrap().created[0].clone();
    let (before, n, mark) = (e.project.clone(), e.undo_len(), e.undo_mark());
    let v = e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    e.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap();
    e.apply(Command::SetTrack { timeline_id: s, track_id: v, name: Some("映像".into()), muted: None, gain_db: None }).unwrap();
    let after = e.project.clone();
    e.join_undo(mark);
    assert_eq!(e.undo_len(), n + 1);
    assert!(e.undo());
    assert_eq!(e.project.sequences, before.sequences);
    assert!(e.redo());
    assert_eq!(e.project, after);
    // 何もしていなければ、前の段はそのまま
    let (n, mark) = (e.undo_len(), e.undo_mark());
    e.join_undo(mark);
    assert_eq!(e.undo_len(), n);
}

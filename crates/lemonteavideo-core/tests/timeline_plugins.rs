//! タイムライン全体の音声のプラグインのエフェクト (`SequenceSettings::audio_plugins`・`Command::SetTimelinePlugins`)

use lemonteavideo_core::command::FreezePlacement;
use lemonteavideo_core::keyframe::Keyframe;
use lemonteavideo_core::*;

fn r(n: i64) -> Rational {
    Rational::integer(n)
}

fn info() -> MediaInfo {
    let video = VideoInfo {
        stream_index: 0,
        audio_streams: Vec::new(),
        codec: "hevc".into(),
        width: 1920,
        height: 1080,
        frame_rate: r(30),
        pix_fmt: "yuv420p".into(),
        vfr_suspected: false,
        alpha: None,
        still: false,
        color_space: None,
        scan: None,
        sample_aspect: None, hdr: None,
        vr: Default::default(), turn: Default::default(), fill: None,
    };
    MediaInfo { video_tracks: Vec::new(), duration: r(100), video: Some(video), audio: vec![AudioInfo { stream_index: 1, codec: "pcm_s16le".into(), channels: 2, sample_rate: 48000, title: None }] }
}

/// 映像トラック 1 本に 20 秒のクリップを置いたタイムライン: (編集, タイムライン, クリップ)
fn setup(edit_extended: bool) -> (Editor, String, String) {
    let st = SequenceSettings { edit_extended, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let m = ed.apply(Command::AddMedia { path: "a.wav".into(), info: Some(info()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let src = ClipSource::Media { media_id: m, stream_index: None };
    let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: a, source: src, start: r(0), source_in: r(0), duration: r(20), link: None }).unwrap().created[0].clone();
    (ed, s, c)
}

fn limiter() -> PluginEffect {
    let mut e = PluginEffect::new("vst3:0123456789ABCDEF", "Limiter");
    e.params.insert("0".into(), 0.5);
    e.state = Some("c3RhdGU=".into());
    e
}

fn keyed() -> PluginEffect {
    let mut e = limiter();
    e.keyframes.insert("0".into(), vec![Keyframe::new(r(3), 0.0), Keyframe::new(r(10), 1.0)]);
    e
}

fn plugins(ed: &Editor, s: &str) -> Vec<PluginEffect> {
    ed.project.sequence(s).unwrap().settings.audio_plugins.clone()
}

/// 設定に入り、保存して読み直しても同じ。空なら保存のファイルに書かない (前のファイルと同じ形)
#[test]
fn timeline_plugins_round_trip() {
    let (mut ed, s, _) = setup(true);
    let text = io::to_string(&ed.project);
    assert!(!text.contains("\"audio_plugins\": []"), "空の列を書いている");
    let mut off = limiter();
    off.enabled = false;
    ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![keyed(), off.clone()] }).unwrap();
    let (back, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(back.sequence(&s).unwrap().settings.audio_plugins, vec![keyed(), off]);
    assert_eq!(back.sequence(&s).unwrap().settings, ed.project.sequence(&s).unwrap().settings);
    // 取り消しで戻る
    ed.undo();
    assert!(plugins(&ed, &s).is_empty());
    // ID の形は確かめる
    let bad = PluginEffect::new("limiter", "Limiter");
    assert!(ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![bad.clone()] }).is_err());
    let patch = SequenceSettingsPatch { audio_plugins: Some(vec![bad]), ..Default::default() };
    assert!(ed.apply(Command::PatchTimelineSettings { timeline_id: s.clone(), settings: patch, adjust: None }).is_err());
    // patch_timeline_settings でも変えられる (ほかの項目はそのまま)
    let patch = SequenceSettingsPatch { audio_plugins: Some(vec![limiter()]), ..Default::default() };
    ed.apply(Command::PatchTimelineSettings { timeline_id: s.clone(), settings: patch, adjust: None }).unwrap();
    assert_eq!(plugins(&ed, &s), vec![limiter()]);
    assert!(ed.project.sequence(&s).unwrap().settings.edit_extended);
}

/// 値のキーフレームは編集拡張と同じ扱い: 使っているあいだはオフにできず、オフのあいだは新しく打てない
#[test]
fn timeline_plugin_keyframes_need_edit_extended() {
    let (mut ed, s, _) = setup(true);
    ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![keyed()] }).unwrap();
    assert_eq!(ed.project.keyframe_users(&s), vec![s.clone()]);
    let off = SequenceSettings { edit_extended: false, ..ed.project.sequence(&s).unwrap().settings.clone() };
    assert!(ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: off.clone(), adjust: None }).is_err(), "キーフレームがあるのにオフにできた");
    // 同じ変更でキーフレームを外せばオフにできる
    let plain = SequenceSettings { audio_plugins: vec![limiter()], ..off.clone() };
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: plain, adjust: None }).unwrap();
    assert!(ed.project.keyframe_users(&s).is_empty());
    // オフのあいだは新しいキーフレームを断る (キーフレームのない値の変更はよい)
    assert!(ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![keyed()] }).is_err());
    let mut louder = limiter();
    louder.params.insert("0".into(), 0.9);
    ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![louder] }).unwrap();
}

/// キーフレームはタイムラインの時刻: 静止画を間に入れると後ろへずれる。グループにしても外のタイムラインに残る (中には写さない)
#[test]
fn timeline_plugins_follow_edits() {
    let (mut ed, s, c) = setup(true);
    ed.apply(Command::SetTimelinePlugins { timeline_id: s.clone(), effects: vec![keyed()] }).unwrap();
    ed.apply(Command::InsertFreezeFrame { timeline_id: s.clone(), clip_id: c.clone(), at: r(5), duration: r(2), placement: FreezePlacement::Insert }).unwrap();
    let times: Vec<Rational> = plugins(&ed, &s)[0].keyframes["0"].iter().map(|k| k.time).collect();
    assert_eq!(times, vec![r(3), r(12)], "挿入した位置より前はそのまま、後ろは 2 秒ずれる");
    let clips: Vec<String> = ed.project.sequence(&s).unwrap().tracks.iter().flat_map(|t| t.clips.iter()).map(|c| c.id.clone()).collect();
    let o = ed.apply(Command::GroupClips { timeline_id: s.clone(), clip_ids: clips, name: "g".into() }).unwrap();
    let inner = &o.created[0];
    assert!(plugins(&ed, inner).is_empty(), "グループの中に全体のエフェクトを写した");
    assert_eq!(plugins(&ed, &s).len(), 1);
}

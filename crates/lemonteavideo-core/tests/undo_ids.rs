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

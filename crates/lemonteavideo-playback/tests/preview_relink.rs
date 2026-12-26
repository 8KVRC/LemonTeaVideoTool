//! 素材のファイルの場所を変えたとき（つなぎ直し）、プレビューが前のファイルの絵を出し続けない

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::testsupport::testmedia;
use lemonteavideo_core::*;
use lemonteavideo_playback::timeline::PreviewRenderer;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const W: u32 = 320;
const H: u32 = 180;

/// 今のプロジェクトの 1 秒のフレームの、R・G・B の平均（CPU の合成）
fn mean(pr: &mut PreviewRenderer, ed: &Editor, seq: &str, revision: u64) -> [f64; 3] {
    pr.request(&Arc::new(ed.project.clone()), revision, seq, 1.0, W, H, true);
    let t0 = Instant::now();
    loop {
        if let Some(f) = pr.latest().filter(|f| f.revision == revision) {
            let mut sum = [0.0; 3];
            f.rgba.chunks_exact(4).for_each(|p| (0..3).for_each(|k| sum[k] += p[k] as f64));
            return sum.map(|s| s / (W * H) as f64);
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "絵が来ない: {:?}", pr.error());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5)
}

#[test]
fn preview_follows_the_moved_file() {
    // 背景の色が違う 2 本
    let (Some(a), Some(b)) = (testmedia("Proxies/cam1_Proxy.mov"), testmedia("Proxies/cam2_Proxy.mov")) else { return };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let settings = SequenceSettings { width: 640, height: 360, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", settings));
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let track = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
    let info = lemonteavideo_media::probe::probe(&a).unwrap();
    let m = ed.apply(Command::AddMedia { path: s(&a), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
    ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: track, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(5), link: None }).unwrap();
    let mut pr = PreviewRenderer::new();
    let first = mean(&mut pr, &ed, &seq, 1);
    // つなぎ直す
    ed.apply(Command::RelinkMedia { media_id: m, path: s(&b), info: None, fingerprint: None, proxy: None, clear_proxy: false }).unwrap();
    let second = mean(&mut pr, &ed, &seq, 2);
    assert!(!near(first, second), "つなぎ直しても前のファイルの絵のまま: {first:?}");
    assert!(near(second, mean(&mut PreviewRenderer::new(), &ed, &seq, 2)));
    // 取り消すと前のファイルに戻る
    assert!(ed.undo());
    assert!(near(first, mean(&mut pr, &ed, &seq, 3)));
}

//! 音声のクロスフェード (コンスタントパワー) の区間のミックスの速さを測る。
//! cargo run --release -p lemonteavideo-render --example crossfade_bench -- <動画または音声> [プロキシ]
//!
//! 同じ素材の 2 つのクリップを並べ (前: 0〜10 秒、後ろ: 10〜20 秒、素材の 10 秒と 40 秒から)、
//! 切れ目に 1 秒のコンスタントパワーを付ける。再生と同じく 1024 サンプルずつ作り、
//! クロスフェードの区間 (9.5〜10.5 秒) とその前後の、1 秒分の音を作るのにかかった時間を表示する。
use lemonteavideo_core::command::{Command, Editor, TransitionEdge};
use lemonteavideo_core::*;
use lemonteavideo_render::mixer::Mixer;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = std::path::absolute(&a[1]).unwrap();
    let proxy = a.get(2).map(std::path::PathBuf::from);
    let info = lemonteavideo_media::probe::probe(&path).unwrap();
    let mut ed = Editor::new(Project::new("bench", SequenceSettings::default()));
    let proxy = proxy.map(|p| ProxyRef { path: std::path::absolute(p).unwrap().to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Manual, source_fx: None, alpha: None });
    let m = ed.apply(Command::AddMedia { path: path.to_string_lossy().into_owned(), info: Some(info), proxy, fingerprint: None }).unwrap().created[0].clone();
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    let at = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let src = ClipSource::Media { media_id: m, stream_index: None };
    for (start, si) in [(0, 10), (10, 40)] {
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: at.clone(), source: src.clone(), start: Rational::integer(start), source_in: Rational::integer(si), duration: Rational::integer(10), link: None }).unwrap();
    }
    let c2 = ed.project.sequence(&seq).unwrap().tracks[0].clips[1].id.clone();
    ed.apply(Command::SetClipTransition { timeline_id: seq.clone(), clip_id: c2, edge: TransitionEdge::In, audio: true, transition: Some(Transition { kind: TransitionKind::ConstantPower, duration: Rational::integer(1) }) }).unwrap();
    let rate = 48000u32;
    let project = Arc::new(ed.project.clone());
    for (label, from, to) in [("クロスフェードの前 (8.0〜9.0 秒)", 8.0, 9.0), ("クロスフェード (9.5〜10.5 秒)", 9.5, 10.5), ("クロスフェードの後 (11.0〜12.0 秒)", 11.0, 12.0)] {
        let mut mixer = Mixer::new(project.clone(), &seq, rate, true);
        // 再生と同じく、少し前から読み始める (読み込みを開く時間は数えない)
        let mut pos = ((from - 0.2) * rate as f64) as i64;
        let mut buf = vec![0.0f32; 1024 * 2];
        let warm_end = (from * rate as f64) as i64;
        while pos < warm_end {
            buf.iter_mut().for_each(|v| *v = 0.0);
            mixer.render(pos, 1024, &mut buf).unwrap();
            pos += 1024;
        }
        let end = (to * rate as f64) as i64;
        let n0 = pos;
        let t0 = Instant::now();
        while pos < end {
            buf.iter_mut().for_each(|v| *v = 0.0);
            mixer.render(pos, 1024, &mut buf).unwrap();
            pos += 1024;
        }
        let secs = (pos - n0) as f64 / rate as f64;
        let el = t0.elapsed().as_secs_f64();
        println!("{label}: 音 {secs:.2} 秒を {:.1} ms で作成 (実時間の {:.1} 倍の速さ)", el * 1000.0, secs / el);
    }
}

//! 映像が何本もあるファイル（放送の録画のワンセグなど）の映像トラックを、タイムラインに重ねて置いて読む。
//! クリップの映像トラック（`ClipSource::Media::stream_index`）が合成（プレビュー・書き出しで共通）に届くこと、
//! 別の映像トラックはプロキシでなく元素材から読むことを確かめる。素材は同梱の FFmpeg で作る

use lemonteavideo_core::{ClipSource, Command, Editor, Project, ProxyRef, Rational, SequenceSettings, TrackKind};
use lemonteavideo_render::compose::Compositor;
use lemonteavideo_render::timeline::{LayerContent, TimelineView};
use std::path::{Path, PathBuf};

fn ffmpeg(args: &[&str], out: &Path) {
    let exe = lemonteavideo_media::ffmpeg_exe::find();
    let st = std::process::Command::new(exe).args(["-y", "-v", "error"]).args(args).arg(out).status().unwrap();
    assert!(st.success(), "ffmpeg {args:?}");
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("lemonteavideo_tests").join(format!("映像 トラック_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 赤 640x360 と青 320x180 の映像を、別の番組に入れた TS
fn two_video_ts(d: &Path) -> PathBuf {
    let p = d.join("映像2本.ts");
    ffmpeg(
        &[
            "-f", "lavfi", "-i", "color=c=red:s=640x360:r=30000/1001:d=4", "-f", "lavfi", "-i", "color=c=blue:s=320x180:r=15000/1001:d=4", "-map", "0:v", "-map", "1:v", "-c:v", "mpeg2video", "-g", "15",
            "-program", "title=main:st=0", "-program", "title=one:st=1", "-f", "mpegts",
        ],
        &p,
    );
    p
}

/// 出力の中央の画素 (R, G, B)
fn center(c: &mut Compositor, frames: &[lemonteavideo_render::timeline::TrackFrame], w: u32, h: u32) -> [u8; 3] {
    let mut out = Vec::new();
    c.render_rgba(frames, &mut out).unwrap();
    let i = ((h / 2 * w + w / 2) * 4) as usize;
    [out[i], out[i + 1], out[i + 2]]
}

#[test]
fn stacked_video_tracks_read_their_own_stream() {
    let d = dir("stack");
    let p = two_video_ts(&d);
    let info = lemonteavideo_media::probe::probe(&p).unwrap();
    assert_eq!(info.video_tracks.len(), 2);
    let mut ed = Editor::new(Project::new("t", SequenceSettings::default()));
    let m = ed.apply(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let streams = ed.project.media(&m).unwrap().placed_video_streams();
    let (red, blue) = (streams[0].unwrap(), streams[1].unwrap());
    let seq = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
    // 番号どおり: 下のトラックに赤（映像 1。素材の映像トラック）、上に青（映像 2。別の映像トラック）
    let mut tracks = Vec::new();
    for (k, si) in streams.iter().enumerate() {
        let t = ed.apply(Command::AddTrack { timeline_id: seq.clone(), kind: TrackKind::Video, name: format!("V{}", k + 1) }).unwrap().created[0].clone();
        let src = ClipSource::Media { media_id: m.clone(), stream_index: *si };
        ed.apply(Command::AddClip { timeline_id: seq.clone(), track_id: t.clone(), source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: Some("L".into()) }).unwrap();
        tracks.push(t);
    }
    lemonteavideo_media::source_fx::sync_project(&ed.project);
    let frames = TimelineView::new(&ed.project, &seq).unwrap().frame_at(1.0);
    let keys: Vec<String> = frames.iter().flat_map(|f| f.layers.iter()).filter_map(|l| if let LayerContent::Media { media_id, .. } = &l.content { Some(media_id.clone()) } else { None }).collect();
    // 素材の映像トラックは素材の ID のまま、別の映像トラックは番号付きの鍵
    assert_eq!(keys, vec![m.clone(), lemonteavideo_core::video_key(&ed.project, &m, Some(blue))]);
    assert_eq!(lemonteavideo_core::split_video_key(&keys[1]), (m.as_str(), Some(blue)));
    assert_ne!(blue, red);

    // 別の映像トラックはプロキシにないので、プロキシを使う設定でも元素材から
    let fake = d.join("proxy.mp4");
    std::fs::write(&fake, b"x").unwrap();
    ed.project.media.iter_mut().find(|x| x.id == m).unwrap().proxy = Some(ProxyRef { path: fake.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: lemonteavideo_core::ProxyOrigin::Manual, source_fx: None, alpha: None });
    assert_eq!(lemonteavideo_render::media_path(&ed.project, &keys[1], true), Some(p.clone()));
    assert!(!lemonteavideo_render::media_uses_proxy(&ed.project, &keys[1], true));
    ed.project.media.iter_mut().find(|x| x.id == m).unwrap().proxy = None;

    let (w, h) = (320, 180);
    let pp = ed.project.clone();
    let mut c = Compositor::new(w, h, 1920, false, Box::new(move |id: &str| lemonteavideo_render::media_path(&pp, id, true)));
    let top = center(&mut c, &frames, w, h);
    assert!(top[2] > 200 && top[0] < 60, "上は青 (別の映像トラック): {top:?}");
    // 上のトラックを隠すと下の赤（素材の映像トラック）が見える
    ed.apply(Command::SetTrack { timeline_id: seq.clone(), track_id: tracks[1].clone(), name: None, muted: Some(true), gain_db: None }).unwrap();
    let frames = TimelineView::new(&ed.project, &seq).unwrap().frame_at(1.0);
    let pp = ed.project.clone();
    let mut c = Compositor::new(w, h, 1920, false, Box::new(move |id: &str| lemonteavideo_render::media_path(&pp, id, true)));
    let bottom = center(&mut c, &frames, w, h);
    assert!(bottom[0] > 200 && bottom[2] < 60, "下は赤 (素材の映像トラック): {bottom:?}");
    lemonteavideo_media::source_fx::sync_project(&Project::new("t", SequenceSettings::default()));
}

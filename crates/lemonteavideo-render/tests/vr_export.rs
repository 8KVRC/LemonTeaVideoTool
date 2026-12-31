//! VR の動画のタイムライン: 書き出した動画に印が付く (入れ物・動画サイト向け)。「素材に合わせる」で素材の印が写る。保存して開いても残る

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::vr::{Vr, VrView};
use lemonteavideo_core::*;
use lemonteavideo_media::vr;
use lemonteavideo_render::{ExportSpec, sites};
use std::path::{Path, PathBuf};

fn of(p: &Path) -> Option<Vr> {
    vr::of(p, &lemonteavideo_media::remux::all_streams(p).unwrap())
}

fn spec(s: &str, out: PathBuf, args: &str) -> ExportSpec {
    ExportSpec {
        timeline_id: s.into(),
        output: out,
        ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
        encoder_args: args.split(' ').map(String::from).collect(),
        range: None,
        size: None,
        use_proxy: false,
        decode: lemonteavideo_media::vram::DecodeMode::Cpu,
        cancel: None,
        chroma: None,
        bit_depth: None,
        chapters: false,
        gpu: None,
        frame_rate: None,
        sdr: false,
        alpha: Default::default(),
    }
}

#[test]
fn marks_exports() {
    let dir = std::env::temp_dir().join(format!("ltv_vr_export_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("a.mov");
    let o = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
        .args(lemonteavideo_core::testsupport::args_here("-v error -y -f lavfi -i testsrc2=s=640x320:r=30:d=1 -f lavfi -i sine=440:r=48000:d=1 -c:v libopenh264 -pix_fmt yuv420p -c:a pcm_s16le").split(' '))
        .arg(&src)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success());
    // 印のない素材では、選んだものを残す。印があれば、それに合わせる
    let plain = lemonteavideo_media::builder::settings_for(&lemonteavideo_media::probe::probe(&src).unwrap().video.unwrap());
    let chosen = SequenceSettings { vr: Vr::Full, ..Default::default() };
    assert_eq!((plain.vr, chosen.with_source(&plain).vr), (Vr::Flat, Vr::Full));
    vr::stamp(&src, Vr::HalfLeftRight).unwrap();
    let info = lemonteavideo_media::probe::probe(&src).unwrap();
    let st = chosen.with_source(&lemonteavideo_media::builder::settings_for(info.video.as_ref().unwrap()));
    assert_eq!((st.vr, st.width, st.height), (Vr::HalfLeftRight, 640, 320));

    let mut ed = Editor::new(Project::new("t", st.clone()));
    let m = ed.apply(Command::AddMedia { path: src.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    for kind in [TrackKind::Video, TrackKind::Audio] {
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "1".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
    }
    // 保存して開いても同じ
    let (p, _) = io::load_from_str(&io::to_string(&ed.project)).unwrap();
    assert_eq!(p, ed.project);
    assert!(io::to_string(&ed.project).contains("\"vr\": \"180_lr\""));

    let h264 = &lemonteavideo_core::testsupport::args_here("-c:v libopenh264 -b:v 2M");
    for (name, args) in [("o.mp4", format!("{h264} -c:a aac -movflags +faststart")), ("o.mov", format!("{h264} -c:a pcm_s16le")), ("o.mkv", format!("{h264} -c:a flac"))] {
        let out = dir.join(name);
        let r = lemonteavideo_render::export(&ed.project, &spec(&s, out.clone(), &args), |_| {}).unwrap();
        assert_eq!((of(&out), r.warnings.len()), (Some(Vr::HalfLeftRight), 0), "{name}: {:?}", r.warnings);
        let i = lemonteavideo_media::probe::probe(&out).unwrap();
        assert!((i.duration.as_f64() - 1.0).abs() < 0.05 && !i.audio.is_empty(), "{name}: {i:?}");
    }
    // 印を書けない入れ物では、知らせる
    let out = dir.join("o.avi");
    let r = lemonteavideo_render::export(&ed.project, &spec(&s, out, "-c:v mpeg4 -q:v 4 -c:a libmp3lame"), |_| {}).unwrap();
    assert_eq!(r.warnings.len(), 1);
    // 動画サイト向け
    let out = dir.join("site.mov");
    sites::export(&ed.project, &spec(&s, out.clone(), "-c:v x"), &sites::Options::default(), |_| {}).unwrap();
    assert_eq!(of(&out), Some(Vr::HalfLeftRight));
    // 普通のタイムラインに戻すと、素材の印は写らない
    ed.apply(Command::PatchTimelineSettings { timeline_id: s.clone(), settings: SequenceSettingsPatch { vr: Some(Vr::Flat), ..Default::default() }, adjust: None }).unwrap();
    let out = dir.join("flat.mp4");
    lemonteavideo_render::export(&ed.project, &spec(&s, out.clone(), &format!("{h264} -c:a aac")), |_| {}).unwrap();
    assert_eq!(of(&out), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1 フレーム目を灰色の絵で読む
fn gray(p: &Path, size: usize) -> Vec<u8> {
    let o = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
        .args(["-v", "error", "-i"])
        .arg(p)
        .args("-frames:v 1 -f rawvideo -pix_fmt gray -".split(' '))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success() && o.stdout.len() == size, "{} バイト: {}", o.stdout.len(), String::from_utf8_lossy(&o.stderr));
    o.stdout
}

/// `from..to` の列の中で、明るいところの (左端, 右端, 上端, 下端)。左右は `from` から数える
fn bright(px: &[u8], w: usize, from: usize, to: usize) -> Option<(usize, usize, usize, usize)> {
    let mut r: Option<(usize, usize, usize, usize)> = None;
    for (i, _) in px.iter().enumerate().filter(|(_, v)| **v > 128) {
        let (x, y) = (i % w, i / w);
        if (from..to).contains(&x) {
            let x = x - from;
            r = Some(r.map_or((x, x, y, y), |b| (b.0.min(x), b.1.max(x), b.2.min(y), b.3.max(y))));
        }
    }
    r
}

/// VR のタイムラインに置いた画像と文字は、書き出した動画の両目に、向き・大きさのとおりに入る。近くに置くと、左目では右へ・右目では左へ
/// ずれる (手前に見える)。CPU の合成でも GPU の合成でも同じ
#[test]
fn flat_clips_float_in_both_eyes() {
    let dir = std::env::temp_dir().join(format!("ltv_vr_float_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("white.png");
    let o = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
        .args("-v error -y -f lavfi -i color=white:s=320x180 -frames:v 1".split(' '))
        .arg(&png)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success());
    // 片目 640x640 で 180 度 (1 度 = 3.56 画素)
    let (w, h, eye) = (1280usize, 640usize, 640usize);
    let deg = eye as f64 / 180.0;
    let st = SequenceSettings { vr: Vr::HalfLeftRight, width: w as u32, height: h as u32, frame_rate: Rational::integer(30), ..Default::default() };
    let gpu = lemonteavideo_render::gpu::Gpu::headless().ok();
    let place = |view: VrView, source: &dyn Fn(&mut Editor) -> ClipSource, name: &str| -> Vec<Vec<u8>> {
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st.clone()) }).unwrap().created[0].clone();
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "1".into() }).unwrap().created[0].clone();
        let source = source(&mut ed);
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::new(1, 10), link: None }).unwrap().created[0].clone();
        ed.apply(Command::SetClipVr { timeline_id: s.clone(), clip_id: c, vr: Some(view) }).unwrap();
        [None, gpu.clone()]
            .into_iter()
            .enumerate()
            .filter(|(i, g)| *i == 0 || g.is_some())
            .map(|(i, g)| {
                let out = dir.join(format!("{name}{i}.mkv"));
                let r = lemonteavideo_render::export(&ed.project, &ExportSpec { gpu: g, ..spec(&s, out.clone(), "-c:v ffv1 -pix_fmt yuv420p") }, |_| {}).unwrap();
                assert_eq!((r.warnings.len(), of(&out)), (0, Some(Vr::HalfLeftRight)), "{:?}", r.warnings);
                gray(&out, w * h)
            })
            .collect()
    };
    let near = |a: usize, b: f64, what: &str| assert!((a as f64 - b).abs() <= 2.0, "{what}: {a}、見込み {b:.1}");

    // 画像: 右へ 20 度、幅 60 度、50 cm 先 (左右の目で 3.67 度ずつずれる)
    let image = |ed: &mut Editor| {
        let info = lemonteavideo_media::probe::probe(&png).unwrap();
        let m = ed.apply(Command::AddMedia { path: png.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        ClipSource::Media { media_id: m, stream_index: None }
    };
    let shift = (0.032f64 / 0.5).asin().to_degrees();
    for (i, px) in place(VrView { yaw: 20.0, distance: 0.5, ..VrView::screen() }, &image, "p").iter().enumerate() {
        for (from, side) in [(0, 1.0), (eye, -1.0)] {
            let b = bright(px, w, from, from + eye).expect("絵がない");
            let mid = eye as f64 / 2.0 + (20.0 + side * shift) * deg;
            let what = format!("合成 {i}・目 {side}");
            near(b.0, mid - 30.0 * deg, &what);
            near(b.1, mid + 30.0 * deg, &what);
            // 16:9 の画面の高さ: 真ん中の列で、上下に atan(tan(30 度) * 9 / 16) = 18 度ずつ
            let tall = (30f64.to_radians().tan() * 9.0 / 16.0).atan().to_degrees();
            near(b.2, h as f64 / 2.0 - tall * deg, &what);
            near(b.3, h as f64 / 2.0 + tall * deg, &what);
        }
    }
    // 文字: 左へ 40 度・遠く (ずれは 0.02 度なので、両目で同じところ)
    let text = |_: &mut Editor| ClipSource::Text { text: "VR".into(), style: TextStyle { size: 90.0, color: "#FFFFFF".into(), ..Default::default() } };
    for px in place(VrView { yaw: -40.0, distance: 100.0, ..VrView::screen() }, &text, "t") {
        let (l, r) = (bright(&px, w, 0, eye).expect("左目に文字がない"), bright(&px, w, eye, w).expect("右目に文字がない"));
        near(l.0, r.0 as f64, "文字の左端");
        near(l.1, r.1 as f64, "文字の右端");
        near((l.0 + l.1) / 2, eye as f64 / 2.0 - 40.0 * deg, "文字の真ん中");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

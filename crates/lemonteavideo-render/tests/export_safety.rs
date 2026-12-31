//! 書き出しの安全: 素材への上書き・ないフォルダを始める前に断る、失敗しても前からあるファイルを消さない・一時ファイルを残さない、
//! 開けない音声を結果に出す、タイムラインと違う縦横比・透過のある素材は高速経路を使わない

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;
use lemonteavideo_render::{ExportReport, ExportSpec};
use std::path::{Path, PathBuf};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("ltv_export_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spec(s: &str, out: &Path, args: &str) -> ExportSpec {
    ExportSpec {
        timeline_id: s.into(),
        output: out.into(),
        ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
        encoder_args: args.split_whitespace().map(String::from).collect(),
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

const FFV1: &str = "-c:v ffv1 -c:a pcm_s16le";

/// 640x360・30 fps のタイムラインに、`media` を 0.5 秒置いたもの（`kind` のトラックに）
fn project(media: &Path, kind: TrackKind) -> (Editor, String) {
    let st = SequenceSettings { width: 640, height: 360, frame_rate: Rational::integer(30), ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let info = lemonteavideo_media::probe::probe(media).ok();
    let m = ed.apply(Command::AddMedia { path: media.to_string_lossy().into_owned(), info, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "1".into() }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m, stream_index: None };
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::new(1, 2), link: None }).unwrap();
    (ed, s)
}

fn run(ed: &Editor, sp: &ExportSpec) -> Result<ExportReport, String> {
    lemonteavideo_render::export(&ed.project, sp, |_| {}).map_err(|e| format!("{e:#}"))
}

fn ready() -> bool {
    lemonteavideo_media::builder::find_ffmpeg().exists()
}

#[test]
fn refuses_media_and_missing_folder() {
    let Some(src) = testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    let d = Dir::new("refuse");
    let own = d.0.join("own.mov");
    std::fs::copy(&src, &own).unwrap();
    let len = std::fs::metadata(&own).unwrap().len();
    let (ed, s) = project(&own, TrackKind::Video);
    // 大文字と小文字・途中の「.」が違っても同じファイル
    let same = d.0.join(".").join(if d.0.join("OWN.mov").exists() { "OWN.mov" } else { "own.mov" });
    let e = run(&ed, &spec(&s, &same, FFV1)).unwrap_err();
    assert!(e.contains("素材と同じファイル"), "{e}");
    assert_eq!(std::fs::metadata(&own).unwrap().len(), len);
    let e = run(&ed, &spec(&s, &d.0.join("none").join("a.mkv"), FFV1)).unwrap_err();
    assert!(e.contains("フォルダがありません"), "{e}");
}

#[test]
fn failure_leaves_nothing_and_keeps_old_file() {
    let Some(src) = testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    if !ready() {
        return;
    }
    let d = Dir::new("fail");
    let (ed, s) = project(&src, TrackKind::Video);
    let bad = "-c:v no_such_encoder -c:a pcm_s16le";
    let new = d.0.join("new.mkv");
    run(&ed, &spec(&s, &new, bad)).unwrap_err();
    assert!(!new.exists());
    // エンコーダーがなくて始まらなかったときは、前からあるファイルに触っていない
    let old = d.0.join("old.mkv");
    std::fs::write(&old, b"old").unwrap();
    run(&ed, &spec(&s, &old, bad)).unwrap_err();
    if old.exists() {
        assert_eq!(std::fs::read(&old).unwrap(), b"old");
    }
    // 出力先のフォルダに、調べるための一時ファイルを残さない
    assert!(std::fs::read_dir(&d.0).unwrap().flatten().all(|e| e.file_name() == "old.mkv"));
}

/// 元の素材がなく、プロキシで代えて書き出したときは、結果で知らせる（プロキシで書き出すと決めたときは知らせない）
#[test]
fn standing_in_with_a_proxy_is_reported() {
    if !ready() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv_standin_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let px = dir.join("cam_Proxy.mov");
    let o = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg()).args("-v error -y -f lavfi -i testsrc2=s=320x180:r=30:d=1 -c:v mpeg4".split(' ')).arg(&px).stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success());
    let (mut ed, s) = project(&px, TrackKind::Video);
    let m = ed.project.media[0].id.clone();
    let proxy = ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: ProxyOrigin::Auto, source_fx: None, alpha: None };
    ed.apply(Command::SetProxy { media_id: m.clone(), proxy: Some(proxy) }).unwrap();
    ed.project.media[0].path = dir.join("なくなった cam.mov").to_string_lossy().into_owned();
    for (use_proxy, told) in [(false, true), (true, false)] {
        let sp = ExportSpec { use_proxy, ..spec(&s, &dir.join("o.mkv"), "-c:v mpeg4 -an") };
        let r = run(&ed, &sp).unwrap();
        assert_eq!(r.warnings.iter().any(|w| w.contains("なくなった cam.mov")), told, "{:?}", r.warnings);
        assert_eq!(r.summary(&sp.output, 1.0).contains("なくなった cam.mov"), told);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_audio_is_reported() {
    let Some(src) = testsupport::testmedia("quiet.wav") else { return };
    if !ready() {
        return;
    }
    let d = Dir::new("audio");
    let wav = d.0.join("a.wav");
    std::fs::copy(&src, &wav).unwrap();
    let (ed, s) = project(&wav, TrackKind::Audio);
    let out = d.0.join("o.mkv");
    let ok = run(&ed, &spec(&s, &out, FFV1)).unwrap();
    assert!(ok.warnings.is_empty(), "{:?}", ok.warnings);
    // 音声として読めないファイルに置き換わった
    std::fs::write(&wav, b"not audio").unwrap();
    let r = run(&ed, &spec(&s, &out, FFV1)).unwrap();
    assert!(!r.warnings.is_empty() && r.summary(&out, 1.0).contains("注意: 音声を開けません"), "{:?}", r.warnings);
}

/// 出力 1 枚目の (x, y) の明るさ
fn pixel(p: &Path, x: usize, y: usize) -> u8 {
    let mut dec = lemonteavideo_media::video::VideoDecoder::open(p, 4096, 4096).unwrap();
    let f = dec.next_frame().unwrap().unwrap();
    let i = (y * f.width as usize + x) * 4;
    f.data[i..i + 3].iter().copied().max().unwrap()
}

#[test]
fn other_aspect_is_letterboxed() {
    let Some(src) = testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    if !ready() {
        return;
    }
    let d = Dir::new("aspect");
    let (ed, s) = project(&src, TrackKind::Video);
    let out = d.0.join("o.mkv");
    let r = run(&ed, &spec(&s, &out, FFV1)).unwrap();
    assert_eq!(r.fast_frames, 15);
    // 16:9 のタイムラインを正方形で: 上下は黒い帯、真ん中は絵
    let r = run(&ed, &ExportSpec { size: Some((360, 360)), ..spec(&s, &out, FFV1) }).unwrap();
    assert_eq!(r.fast_frames, 0);
    assert!(pixel(&out, 180, 10) < 24, "{}", pixel(&out, 180, 10));
}

#[test]
fn alpha_media_is_composed() {
    let Some(src) = testsupport::testmedia("alpha.mov") else { return };
    if !ready() {
        return;
    }
    let d = Dir::new("alpha");
    let (ed, s) = project(&src, TrackKind::Video);
    let r = run(&ed, &spec(&s, &d.0.join("o.mkv"), FFV1)).unwrap();
    assert_eq!(r.fast_frames, 0);
}

/// 透過付きの素材で、プロキシに透明の情報（アルファマット）がなければ、プロキシ ON でも元素材で表示する（透明な所が黒くなるため）。
/// あればプロキシ。元素材が見つからなければ、どちらでもプロキシ。透明のない素材はプロキシ
#[test]
fn proxy_without_matte_is_not_used_for_alpha_media() {
    use lemonteavideo_render::{audio_path, media_path, media_uses_proxy};
    let Some(alpha) = testsupport::testmedia("alpha.mov") else { return };
    let (Some(cam), Some(px)) = (testsupport::testmedia("cam1.mov"), testsupport::testmedia("Proxies/cam1_Proxy.mov")) else { return };
    let check = |src: &Path, matte: Option<ProxyAlpha>, original: bool| {
        let (mut ed, _) = project(src, TrackKind::Video);
        let m = &mut ed.project.media[0];
        m.proxy = Some(ProxyRef { path: px.to_string_lossy().into_owned(), relative_path: None, home_path: None, origin: lemonteavideo_core::ProxyOrigin::Auto, source_fx: None, alpha: matte });
        let id = m.id.clone();
        let shown = if original { src } else { &px };
        assert_eq!(media_path(&ed.project, &id, true).as_deref(), Some(shown), "{} {matte:?}", src.display());
        assert_eq!(audio_path(&ed.project, &id, None, true), Some((shown.to_path_buf(), None)));
        assert_eq!(media_uses_proxy(&ed.project, &id, true), !original);
        assert_eq!(media_path(&ed.project, &id, false).as_deref(), Some(src));
        // 元素材が見つからない（プロキシだけ受け取った PC）
        ed.project.media[0].path = "Z:/none/lost.mov".into();
        assert_eq!(media_path(&ed.project, &id, true).as_deref(), Some(px.as_path()));
        assert!(media_uses_proxy(&ed.project, &id, false));
    };
    check(&alpha, None, true);
    check(&alpha, Some(ProxyAlpha::Embedded), false);
    // アルファマットのファイルがなくなっている
    check(&alpha, Some(ProxyAlpha::Matte), true);
    check(&cam, None, false);
}

/// 書き出さないタイムラインの、開けない素材のラウドネスは測らない
#[test]
fn loudness_of_other_timelines_is_not_measured() {
    let Some(src) = testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    let (mut ed, s) = project(&src, TrackKind::Video);
    let lost = ed.apply(Command::AddMedia { path: "Z:/none/lost.wav".into(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let other = ed.apply(Command::CreateTimeline { name: "other".into(), settings: None }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: other.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: lost, stream_index: None };
    ed.apply(Command::AddClip { timeline_id: other.clone(), track_id: a, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
    let c = ed.project.sequence(&other).unwrap().tracks[0].clips[0].id.clone();
    ed.apply(Command::SetClipLoudness { timeline_id: other.clone(), clip_id: c, target: Some(LoudnessTarget { integrated_lufs: -20.0 }) }).unwrap();
    use lemonteavideo_render::loudness;
    assert_eq!(loudness::pending(&ed.project).len(), 1);
    assert_eq!(loudness::pending_in(&ed.project, &other).len(), 1);
    assert!(loudness::pending_in(&ed.project, &s).is_empty());
}

#[test]
fn hevc_gets_hvc1_in_mp4_and_mov() {
    let tagged = |out: &str, args: &str| {
        let mut a: Vec<String> = args.split_whitespace().map(String::from).collect();
        lemonteavideo_render::presets::tag_hevc(&mut a, Path::new(out));
        a.windows(2).filter(|w| w[0] == "-tag:v" && w[1] == "hvc1").count()
    };
    assert_eq!(tagged("a.mov", "-c:v hevc_nvenc -c:a pcm_s16le"), 1);
    assert_eq!(tagged("a.MP4", "-c:v libx265"), 1);
    assert_eq!(tagged("a.mp4", "-c:v libx265 -tag:v hvc1"), 1);
    assert_eq!(tagged("a.mkv", "-c:v hevc_nvenc"), 0);
    assert_eq!(tagged("a.mov", "-c:v h264_nvenc"), 0);
}

/// 音声なし (`-an`): 音声は読まない・ミックスしない。ビットパーフェクトで書き出せない箇所があっても、映像だけなら書き出せる。
/// 長さとチャプターは音声があるときと同じ
#[test]
fn no_audio_skips_mixing_and_bit_perfect_checks() {
    let Some(src) = testsupport::testmedia("Proxies/cam1_Proxy.mov") else { return };
    if !ready() {
        return;
    }
    let d = Dir::new("noaudio");
    let (mut ed, s) = project(&src, TrackKind::Video);
    // 開けない音声と、ビットパーフェクトでは使えない音量
    let bad = d.0.join("gone.wav");
    let m = ed.apply(Command::AddMedia { path: bad.to_string_lossy().into_owned(), info: None, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let a = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A1".into() }).unwrap().created[0].clone();
    let source = ClipSource::Media { media_id: m, stream_index: None };
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: a, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::new(1, 2), link: None }).unwrap();
    let mut st = ed.project.sequence(&s).unwrap().settings.clone();
    st.audio_processing = AudioProcessing::BitPerfect;
    ed.apply(Command::SetTimelineSettings { timeline_id: s.clone(), settings: st, adjust: None }).unwrap();
    let e = run(&ed, &spec(&s, &d.0.join("sound.mkv"), FFV1)).unwrap_err();
    assert!(e.contains("ビットパーフェクト"), "{e}");
    let mut args = lemonteavideo_render::presets::split_args(FFV1);
    lemonteavideo_render::presets::drop_audio(&mut args);
    let out = d.0.join("silent.mkv");
    let mut phases = Vec::new();
    let sp = ExportSpec { encoder_args: args, ..spec(&s, &out, "") };
    let r = lemonteavideo_render::export(&ed.project, &sp, |p| phases.push(p.phase)).unwrap();
    assert!(r.no_audio && !r.audio_only && r.warnings.is_empty(), "{:?}", r.warnings);
    assert!(r.summary(&out, 1.0).contains("音声なし"));
    assert!(phases.iter().all(|p| !p.contains("音声")), "{phases:?}");
    let info = lemonteavideo_media::probe::probe(&out).unwrap();
    assert!(info.audio.is_empty() && info.video.is_some());
    assert!((info.duration.as_f64() - 0.5).abs() < 0.04, "{}", info.duration.as_f64());
}

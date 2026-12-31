//! master の ProRes と FFV1: 本物のファイルに書き出して、形式・色差・コマの数・音声と、劣化しないことを確かめる。
//! 透過: 動画の中に入れたもの・アルファマットを別に出したものを、読み直してほかの映像に重ねると、書き出す前と同じ絵になる
use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::{AlphaMode, BitDepth, Chroma, ClipSource, MatteMode, Project, Rational, SequenceSettings, TrackKind, Transform};
use lemonteavideo_media::master::{Alpha, Master, Place};
use lemonteavideo_media::{builder, presets, probe};
use lemonteavideo_render::ExportSpec;
use std::path::{Path, PathBuf};
use std::process::Command as Run;

fn spec(s: &str, out: &Path, args: Vec<String>) -> ExportSpec {
    ExportSpec {
        timeline_id: s.into(),
        output: out.into(),
        ffmpeg: builder::find_ffmpeg(),
        encoder_args: args,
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

/// フレームごとの絵の値（形式 `pix` にそろえたもの）
fn sums(f: &Path, pix: &str) -> Vec<String> {
    let o = Run::new(builder::find_ffmpeg()).args(["-v", "error", "-i"]).arg(f).args(["-map", "0:v:0", "-fps_mode", "passthrough", "-pix_fmt", pix, "-f", "framemd5", "-"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with('#')).map(|l| l.rsplit(',').next().unwrap().trim().to_string()).collect()
}

#[test]
fn prores_and_ffv1_files() {
    let ff = builder::find_ffmpeg();
    if !ff.exists() {
        eprintln!("ffmpeg がないので飛ばす");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv-master-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("a.mkv");
    let make = "-v error -y -f lavfi -i testsrc2=s=640x360:r=30:d=1 -f lavfi -i sine=440:r=48000:d=1 -c:v ffv1 -pix_fmt yuv420p -c:a pcm_s16le";
    assert!(Run::new(&ff).args(make.split(' ')).arg(&src).status().unwrap().success());
    let st = SequenceSettings { width: 640, height: 360, frame_rate: Rational::integer(30), ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let m = ed.apply(Command::AddMedia { path: src.to_string_lossy().into(), info: Some(probe::probe(&src).unwrap()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    for kind in [TrackKind::Video, TrackKind::Audio] {
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "T".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
    }
    let base = presets::build(presets::find("master").unwrap(), None, Some("pcm_s24le"));
    let go = |id: &str, place: Place, colors: Option<(Chroma, BitDepth)>| -> (PathBuf, lemonteavideo_render::ExportReport) {
        let k = Master { place, ..Master::by_id(id).unwrap() };
        let out = dir.join(format!("{id}-{place:?}-{}.{}", colors.map_or("-".into(), |c| format!("{c:?}").replace(['(', ')', ',', ' '], "")), k.extension()));
        let sp = ExportSpec { chroma: colors.map(|c| c.0), bit_depth: colors.map(|c| c.1), ..spec(&s, &out, k.apply(&base, false)) };
        let r = lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_or_else(|e| panic!("{id} {place:?}: {e:#}"));
        (out, r)
    };
    for (id, pix, profile) in [("prores-proxy", "yuv422p10le", "Proxy"), ("prores-hq", "yuv422p10le", "HQ"), ("prores-4444", "yuv444p10le", "4444"), ("prores-4444xq", "yuv444p10le", "XQ")] {
        for place in [Place::Cpu, Place::Auto] {
            // 色差・ビット深度に何を選んでいても、種類で決まった形式になる
            let (out, r) = go(id, place, Some((Chroma::Yuv420, BitDepth::Eight)));
            let i = probe::probe(&out).unwrap();
            let v = i.video.unwrap();
            println!("{id} {place:?}: {} {} {:?}", v.codec, v.pix_fmt, r.encoder_note);
            // 色差を減らした、などとは知らせない (GPU で作れない PC では、CPU で作ったことだけ)
            assert!(r.encoder_note.as_ref().is_none_or(|n| place == Place::Auto && n.contains("GPU")), "{id} {place:?}: {:?}", r.encoder_note);
            assert_eq!((v.codec.as_str(), v.pix_fmt.replace("yuva", "yuv").replace("12le", "10le").as_str()), ("prores", pix), "{id} {place:?}");
            assert_eq!((i.audio[0].codec.as_str(), sums(&out, pix).len()), ("pcm_s24le", 30), "{id} {place:?}");
            let o = Run::new(ff.with_file_name(lemonteavideo_media::ffmpeg_exe::PROBE_EXE)).args("-v error -select_streams v -show_entries stream=profile -of csv=p=0".split(' ')).arg(&out).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), profile, "{id} {place:?}");
        }
    }
    // FFV1: MKV で、色差とビット深度は選んだまま。GPU と CPU で同じ絵 (どちらも劣化しない)
    for (c, d, pix) in [(Chroma::Yuv420, BitDepth::Eight, "yuv420p"), (Chroma::Yuv422, BitDepth::Ten, "yuv422p10le"), (Chroma::Yuv444, BitDepth::Ten, "yuv444p10le")] {
        let (a, ra) = go("ffv1", Place::Cpu, Some((c, d)));
        let (b, rb) = go("ffv1", Place::Auto, Some((c, d)));
        println!("ffv1 {pix}: {:?} {:?}", ra.encoder_note, rb.encoder_note);
        assert!(ra.encoder_note.is_none() && rb.encoder_note.as_ref().is_none_or(|n| n.contains("GPU")), "{pix}: {:?} {:?}", ra.encoder_note, rb.encoder_note);
        for f in [&a, &b] {
            let v = probe::probe(f).unwrap().video.unwrap();
            assert_eq!((v.codec.as_str(), v.pix_fmt.as_str()), ("ffv1", pix), "{}", f.display());
        }
        let (x, y) = (sums(&a, pix), sums(&b, pix));
        assert!(x.len() == 30 && x == y, "{pix}: GPU と CPU で絵が違う");
        if pix == "yuv420p" {
            assert_eq!(x, sums(&src, pix), "元の絵と違う");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 縦に撮った動画（横の絵 + 90 度のメタデータ）を、4:2:2 で書き出しても、絵とコマの数が正しい
#[test]
fn upright_phone_videos_in_422() {
    let ff = builder::find_ffmpeg();
    if !ff.exists() {
        eprintln!("ffmpeg がないので飛ばす");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv-upright-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (flat, src, want) = (dir.join("a.mov"), dir.join("b.mov"), dir.join("want.mkv"));
    let run = |args: &str, i: &Path, tail: &str, o: &Path| assert!(Run::new(&ff).args(["-v", "error", "-y"]).args(args.split_whitespace()).arg("-i").arg(i).args(tail.split_whitespace()).arg(o).status().unwrap().success());
    assert!(Run::new(&ff).args("-v error -y -f lavfi -i testsrc2=s=640x360:r=30:d=1,gblur=sigma=5 -c:v prores_ks -pix_fmt yuv422p10le -color_primaries bt709 -color_trc bt709 -colorspace bt709".split(' ')).arg(&flat).status().unwrap().success());
    run("-display_rotation 90", &flat, "-c copy", &src);
    // ffmpeg が、メタデータのとおりに回した絵
    run("", &src, "-c:v ffv1 -pix_fmt yuv422p10le", &want);
    let v = probe::probe(&src).unwrap();
    assert!(!v.video.as_ref().unwrap().turn.is_none());
    let b = builder::build_multicam_with(&[src.clone()], "a", false, Default::default(), &Default::default(), &|_, _| {}).unwrap();
    let s = b.project.sequences.iter().find(|s| s.kind == lemonteavideo_core::SequenceKind::Timeline).unwrap();
    assert_eq!((s.settings.width, s.settings.height), (360, 640), "コマンドライン版・AI のマルチカメラも、縦のタイムラインに");
    let st = SequenceSettings { width: 360, height: 640, frame_rate: Rational::integer(30), ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    let m = ed.apply(Command::AddMedia { path: src.to_string_lossy().into(), info: Some(v), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "T".into() }).unwrap().created[0].clone();
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source: ClipSource::Media { media_id: m, stream_index: None }, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(1), link: None }).unwrap();
    let out = dir.join("out.mkv");
    let args = Master { place: Place::Cpu, ..Master::by_id("ffv1").unwrap() }.apply(&presets::build(presets::find("master").unwrap(), None, None), false);
    lemonteavideo_render::export(&ed.project, &ExportSpec { chroma: Some(Chroma::Yuv422), bit_depth: Some(BitDepth::Ten), ..spec(&s, &out, args) }, |_| {}).unwrap();
    let i = probe::probe(&out).unwrap().video.unwrap();
    assert_eq!((i.width, i.height, sums(&out, "yuv422p10le").len()), (360, 640, 30));
    let d = mean_diff(&pixels(&out), &pixels(&want));
    assert!(d < 2.0, "絵が崩れている: {d}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 絵の値（4:4:4 の 8 ビット。1 フレームは 640 x 360 x 3）
fn pixels(f: &Path) -> Vec<u8> {
    let o = Run::new(builder::find_ffmpeg()).args(["-v", "error", "-i"]).arg(f).args(["-map", "0:v:0", "-fps_mode", "passthrough", "-pix_fmt", "yuv444p", "-f", "rawvideo", "-"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    o.stdout
}

/// 値の差の平均（8 ビットの段）
fn mean_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / a.len() as f64
}

#[test]
fn transparent_files_look_the_same_when_used_again() {
    let ff = builder::find_ffmpeg();
    if !ff.exists() {
        eprintln!("ffmpeg がないので飛ばす");
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv-master-alpha-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, back) = (dir.join("a.mkv"), dir.join("back.mkv"));
    for (args, f) in [
        ("-f lavfi -i smptehdbars=s=640x360:r=30:d=0.5 -f lavfi -i sine=440:r=48000:d=0.5 -c:v ffv1 -pix_fmt yuv444p -c:a pcm_s16le", &src),
        ("-f lavfi -i gradients=s=640x360:r=30:d=0.5:c0=0x2040a0:c1=0xf0c040:speed=0.00001 -c:v ffv1 -pix_fmt yuv444p", &back),
    ] {
        assert!(Run::new(&ff).args(["-v", "error", "-y"]).args(args.split(' ')).arg(f).status().unwrap().success());
    }
    let len = Rational::new(1, 2);
    let st = SequenceSettings { width: 640, height: 360, frame_rate: Rational::integer(30), chroma: Chroma::Yuv444, bit_depth: BitDepth::Ten, ..Default::default() };
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let load = |ed: &mut Editor, f: &Path| ed.apply(Command::AddMedia { path: f.to_string_lossy().into(), info: Some(probe::probe(f).unwrap()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    // 下から順に重ねたタイムライン（素材は映像のトラックだけ）
    let stack = |ed: &mut Editor, layers: Vec<(ClipSource, Option<Transform>)>| {
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st.clone()) }).unwrap().created[0].clone();
        for (source, tr) in layers {
            let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "T".into() }).unwrap().created[0].clone();
            let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: len, link: None }).unwrap().created[0].clone();
            if tr.is_some() {
                ed.apply(Command::SetClipTransform { timeline_id: s.clone(), clip_id: c, transform: tr }).unwrap();
            }
        }
        s
    };
    let media = |m: &str| ClipSource::Media { media_id: m.into(), stream_index: None };
    let nested = |s: &str| ClipSource::Sequence { timeline_id: s.into(), angle_id: None, audio_mode: Default::default() };
    let (a, b) = (load(&mut ed, &src), load(&mut ed, &back));
    // 半透明で小さく回した映像と、縁のある文字。ほかは何も置いていない
    let tr = Transform { x: -60.0, y: 20.0, scale: 0.6, rotation_deg: 12.0, opacity: 0.6, aspect_x: 1.0, aspect_y: 1.0 };
    let style = lemonteavideo_core::TextStyle { size: 90.0, color: "#ffffffc0".into(), outline_color: "#e02060".into(), outline_width: 8.0, ..Default::default() };
    let s = stack(&mut ed, vec![(media(&a), Some(tr)), (ClipSource::Text { text: "透過 ABC".into(), style }, None)]);
    let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Audio, name: "A".into() }).unwrap().created[0].clone();
    ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source: media(&a), start: Rational::ZERO, source_in: Rational::ZERO, duration: len, link: None }).unwrap();
    let base = presets::build(presets::find("master").unwrap(), None, Some("pcm_s24le"));
    let lossless = Master { place: Place::Cpu, ..Master::by_id("ffv1").unwrap() };
    let shot = |ed: &Editor, s: &str, name: &str| {
        let out = dir.join(name);
        lemonteavideo_render::export(&ed.project, &spec(s, &out, lossless.apply(&base, false)), |_| {}).unwrap();
        pixels(&out)
    };
    // 正しい絵: 書き出さずに、そのまま別の映像に重ねたもの
    let want = stack(&mut ed, vec![(media(&b), None), (nested(&s), None)]);
    let want = shot(&ed, &want, "want.mkv");
    let gpu = lemonteavideo_render::gpu::Gpu::headless().ok();
    for (id, alpha, chroma, limit) in [
        ("ffv1", Alpha::Inside, Chroma::Yuv444, 0.05),
        ("ffv1", Alpha::Inside, Chroma::Yuv420, 0.4),
        ("prores-4444", Alpha::Inside, Chroma::Yuv444, 0.08),
        ("prores-4444xq", Alpha::Inside, Chroma::Yuv444, 0.08),
        ("hevc", Alpha::MatteOnBlack, Chroma::Yuv444, 0.3),
        ("hevc", Alpha::Matte, Chroma::Yuv444, 0.3),
        ("prores-hq", Alpha::MatteOnBlack, Chroma::Yuv422, 0.4),
        ("prores-hq", Alpha::Matte, Chroma::Yuv422, 0.4),
    ] {
        // CPU で合成したものと、GPU があれば GPU で合成したもの
        for g in std::iter::once(None).chain(gpu.clone().map(Some)) {
            let k = Master::by_id(id).unwrap();
            let name = format!("{id} {alpha:?} {chroma:?} {}", if g.is_some() { "GPU" } else { "CPU" });
            let out = dir.join(format!("{}.{}", name.replace(' ', "-"), k.extension()));
            let sp = ExportSpec { alpha, chroma: Some(chroma), bit_depth: Some(BitDepth::Ten), gpu: g.clone(), ..spec(&s, &out, k.apply(&base, alpha == Alpha::Inside)) };
            let r = lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let i = probe::probe(&out).unwrap();
            let v = i.video.clone().unwrap();
            let fill = match alpha {
                Alpha::MatteOnBlack => Some(AlphaMode::Premultiplied),
                Alpha::Matte => Some(AlphaMode::Straight),
                _ => None,
            };
            assert_eq!((i.audio.len(), v.alpha.is_some(), v.fill), (1, alpha == Alpha::Inside, fill), "{name}: {}", v.pix_fmt);
            // 4:4:4 の H.265 は、GPU のエンコーダーでしか作れない。代わりに CPU で作ったもの (4:2:0) は、絵を比べられない
            if id == "hevc" && !v.pix_fmt.starts_with("yuv444") {
                lemonteavideo_core::testsupport::skip_optional("4:4:4 の H.265 を作れる GPU のエンコーダー");
                continue;
            }
            // ほかの映像に重ねる: 中に入れたものはそのまま、別に出したものは、2 つを組にしたグループを
            let m = load(&mut ed, &out);
            let top = if alpha == Alpha::Inside {
                assert_eq!(r.matte, None);
                media(&m)
            } else {
                let matte = out.with_extension("alpha.mov");
                assert_eq!(r.matte.as_ref(), Some(&matte));
                assert!(r.summary(&out, 1.0).contains(".alpha.mov"));
                let j = probe::probe(&matte).unwrap();
                let w = j.video.clone().unwrap();
                assert!(j.audio.is_empty() && (w.width, w.height, w.codec.as_str(), w.pix_fmt.as_str()) == (640, 360, v.codec.as_str(), v.pix_fmt.as_str()), "{name}: {w:?}");
                let px = pixels(&matte);
                let n = 640 * 360;
                assert_eq!(px.len(), 15 * n * 3, "{name}: マットのフレームの数");
                // 角は黒 (何も置いていない)、色差は灰色
                assert!(px[0].abs_diff(16) <= 1 && px[n..3 * n].iter().all(|c| c.abs_diff(128) <= 1), "{name}: {}", px[0]);
                let mm = load(&mut ed, &matte);
                let g = ed.apply(Command::CreateGroup { name: "組".into(), media_ids: vec![m, mm], settings: None }).unwrap().created[0].clone();
                let mode = ed.project.sequence(&g).unwrap().tracks.iter().find_map(|t| t.matte.as_ref().map(|m| m.mode));
                assert_eq!(mode, Some(if alpha == Alpha::MatteOnBlack { MatteMode::LumaPremultiplied } else { MatteMode::Luma }), "{name}");
                nested(&g)
            };
            let c = stack(&mut ed, vec![(media(&b), None), (top.clone(), None)]);
            let d = mean_diff(&shot(&ed, &c, "got.mkv"), &want);
            println!("{name}: 差の平均 {d:.3} ({:?})", r.encoder_note);
            assert!(d < limit, "{name}: 差の平均 {d:.3}");
            // 本体の色に合わない方式で切り抜くと、違う絵になる (上の比べ方で見分けられる)
            if let (ClipSource::Sequence { timeline_id, .. }, true) = (&top, g.is_some() && id == "hevc") {
                let tracks = ed.project.sequence(timeline_id).unwrap().tracks.clone();
                let (cut, m) = tracks.iter().find_map(|t| t.matte.clone().map(|m| (t.id.clone(), m))).unwrap();
                let mode = if alpha == Alpha::MatteOnBlack { MatteMode::Luma } else { MatteMode::LumaOnBlack };
                ed.apply(Command::SetTrackMatte { timeline_id: timeline_id.clone(), track_id: cut, matte: Some(lemonteavideo_core::TrackMatte { mode, ..m }) }).unwrap();
                let d = mean_diff(&shot(&ed, &c, "wrong.mkv"), &want);
                println!("  合わない方式 ({mode:?}): 差の平均 {d:.3}");
                assert!(d > limit * 2.0, "{name}: {d:.3}");
            }
        }
    }
    // 2 つ同時に作れないとき: 1 つずつ作って、同じものになる
    let (both, single) = (dir.join("both.mov"), dir.join("single.mov"));
    let two = |out: &Path| ExportSpec { alpha: Alpha::Matte, ..spec(&s, out, Master { place: Place::Cpu, ..Master::by_id("prores-lt").unwrap() }.apply(&base, false)) };
    lemonteavideo_render::export(&ed.project, &two(&both), |_| {}).unwrap();
    // SAFETY: ほかの試験は、この環境変数を使わない
    unsafe { std::env::set_var("LEMONTEAVIDEO_MATTE_FAIL", "1") };
    let mut phases = std::collections::BTreeSet::new();
    let r = lemonteavideo_render::export(&ed.project, &two(&single), |p| { phases.insert(p.phase.to_string()); }).unwrap();
    unsafe { std::env::remove_var("LEMONTEAVIDEO_MATTE_FAIL") };
    assert!(r.warnings.iter().any(|w| w.contains("1 つずつ")) && phases.contains("映像 (本体)") && phases.contains("映像 (アルファマット)"), "{:?} {phases:?}", r.warnings);
    for f in ["both", "single"] {
        let (a, b) = (probe::probe(&dir.join(format!("{f}.mov"))).unwrap(), probe::probe(&dir.join(format!("{f}.alpha.mov"))).unwrap());
        assert!(a.audio.len() == 1 && b.audio.is_empty() && a.video.unwrap().fill == Some(AlphaMode::Straight) && b.video.unwrap().fill.is_none(), "{f}");
    }
    assert_eq!((pixels(&both), pixels(&both.with_extension("alpha.mov"))), (pixels(&single), pixels(&single.with_extension("alpha.mov"))));
    // もう一度書き出すと、2 つとも置き換わり、途中のファイルは残らない。止めたときは、前のものが 2 つとも残る
    let out = dir.join("again.mov");
    let matte = dir.join("again.alpha.mov");
    std::fs::write(&matte, b"old").unwrap();
    let mut sp = ExportSpec { alpha: Alpha::MatteOnBlack, ..spec(&s, &out, base.clone()) };
    lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap();
    let size = |f: &Path| std::fs::metadata(f).unwrap().len();
    let (x, y) = (size(&out), size(&matte));
    assert!(x > 1000 && y > 1000);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    sp.cancel = Some(stop.clone());
    let e = lemonteavideo_render::export(&ed.project, &sp, |_| stop.store(true, std::sync::atomic::Ordering::Relaxed)).unwrap_err();
    assert!(format!("{e:#}").contains("中止"), "{e:#}");
    assert_eq!((size(&out), size(&matte)), (x, y));
    std::fs::remove_file(&out).unwrap();
    std::fs::remove_file(&matte).unwrap();
    lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_err();
    assert!(!out.exists() && !matte.exists());
    let left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|f| Some(f.ok()?.file_name().to_string_lossy().into_owned())).filter(|n| n.starts_with('~')).collect();
    assert!(left.is_empty(), "{left:?}");
    // 使っている素材と同じ名前のマットには、書かない
    let used = dir.join("used.alpha.mov");
    std::fs::copy(&src, &used).unwrap();
    load(&mut ed, &used);
    sp = ExportSpec { alpha: Alpha::MatteOnBlack, ..spec(&s, &dir.join("used.mov"), base.clone()) };
    assert!(format!("{:#}", lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_err()).contains("used.alpha.mov"));
    // 中に入れられない形式
    sp = ExportSpec { alpha: Alpha::Inside, ..spec(&s, &dir.join("no.mov"), base) };
    assert!(format!("{:#}", lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_err()).contains("4444"));
    std::fs::remove_dir_all(&dir).unwrap();
}

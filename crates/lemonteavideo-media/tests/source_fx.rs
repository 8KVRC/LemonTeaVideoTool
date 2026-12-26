//! 素材の映像の処理（インターレース解除・フィールドをずらす・クロップ・画素の縦横比）と、インターレースの調べ。
//! 素材は同梱の FFmpeg で作る（60p の動きからフィールドを組み直したインターレース、2-3 プルダウン、画素 8:9）
use lemonteavideo_core::{Crop, Deinterlace, FieldOrder, Rational, Scan, SourceFx};
use lemonteavideo_media::source_fx::detect;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::{Path, PathBuf};

fn ffmpeg(args: &[&str], out: &Path) {
    let ok = std::process::Command::new(lemonteavideo_media::ffmpeg_exe::find())
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(out)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "素材を作れません: {}", out.display());
}

/// 60p から、トップ (TFF)・ボトム (BFF) のフィールドを交互に取ったインターレース 29.97
fn interlaced(dir: &Path, name: &str, tff: bool, flags: bool) -> PathBuf {
    let p = dir.join(name);
    let vf = if tff {
        "separatefields,select='eq(mod(n\\,4)\\,0)+eq(mod(n\\,4)\\,3)',weave=first_field=top,setfield=tff,settb=1001/30000,setpts=N"
    } else {
        "separatefields,select='eq(mod(n\\,4)\\,1)+eq(mod(n\\,4)\\,2)',weave=first_field=bottom,setfield=bff,settb=1001/30000,setpts=N"
    };
    // 印あり: MPEG-2 のインターレース (.mkv)。印なし: MPEG-4 Part 2 (.avi。走査の情報を持たない)
    let mut a = vec!["-f", "lavfi", "-i", "testsrc2=s=320x240:r=60000/1001:d=2", "-vf", vf, "-r", "30000/1001"];
    if flags {
        a.extend(["-c:v", "mpeg2video", "-b:v", "4M", "-flags", "+ilme+ildct"]);
    } else {
        a.extend(["-c:v", "mpeg4", "-q:v", "2"]);
    }
    ffmpeg(&a, &p);
    p
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lemonteavideo_sourcefx_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 開いて全部読む: (出す大きさの元, フレームの大きさ, フレームの数, 時刻)
fn read_all(p: &Path, fx: &SourceFx) -> ((u32, u32), (u32, u32), Vec<f64>, f64) {
    let mut d = VideoDecoder::open_fx(p, 4096, 4096, OutFormat::Rgba, false, Some(fx)).unwrap();
    let mut ts = Vec::new();
    let mut size = (0, 0);
    while let Some(f) = d.next_frame().unwrap() {
        size = (f.width, f.height);
        ts.push(f.pts_secs);
    }
    ((d.width, d.height), size, ts, d.fps)
}

#[test]
fn detects_interlace_and_field_order() {
    let d = dir("detect");
    let tff = interlaced(&d, "tff.mkv", true, true);
    let r = detect(&tff, 60, false).unwrap();
    assert!(r.interlaced(), "{r:?}");
    assert_eq!(r.known_order(), Some(FieldOrder::Tff), "{r:?}");
    // 印のない BFF: ファイルからは分からない（idet の目安だけ）
    let bff = interlaced(&d, "bff_noflag.avi", false, false);
    let r = detect(&bff, 60, false).unwrap();
    assert!(r.interlaced(), "{r:?}");
    assert_eq!(r.known_order(), None, "{r:?}");
    assert_eq!(r.guessed_order(), Some(FieldOrder::Bff), "{r:?}");
    // 印のない 60 コマ: 細かい絵で idet が誤っても、インターレースとはみなさない
    let fast = d.join("fast.avi");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=60:d=1", "-c:v", "mpeg4", "-q:v", "3"], &fast);
    let r = detect(&fast, 60, false).unwrap();
    assert!(r.tag.is_none() && r.idet_suggests() && !r.interlaced(), "{r:?}");
    // プログレッシブ・画素 8:9
    let prog = d.join("sar.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x240:r=30000/1001:d=1", "-vf", "setsar=8/9", "-c:v", "mpeg2video", "-b:v", "4M"], &prog);
    let r = detect(&prog, 30, false).unwrap();
    // 「プログレッシブ」と書かれた素材は、絵が細かくて idet が誤ることがあるので、フレームを調べない
    assert!(!r.interlaced(), "{r:?}");
    assert_eq!(r.frames, 0);
    assert_eq!(r.sample_aspect, Some(Rational::new(8, 9)));
    assert!(r.needs_review());
    let info = lemonteavideo_media::probe::probe(&tff).unwrap();
    assert_eq!(info.video.unwrap().scan, Some(Scan::Interlaced(Some(FieldOrder::Tff))));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn deinterlace_changes_rate_and_size() {
    let d = dir("rate");
    std::fs::create_dir_all(&d).unwrap();
    let tff = interlaced(&d, "tff.mkv", true, true);
    let (_, _, plain, fps) = read_all(&tff, &SourceFx::default());
    assert!((fps - 30000.0 / 1001.0).abs() < 1e-6);
    let n = plain.len() as f64;
    // 高品質: 2 倍のフレーム、大きさはそのまま
    let (dim, size, ts, fps) = read_all(&tff, &SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() });
    assert!((fps - 60000.0 / 1001.0).abs() < 1e-6);
    assert_eq!((dim, size), ((320, 240), (320, 240)));
    assert!((ts.len() as f64 - 2.0 * n).abs() <= 2.0, "{} / {n}", ts.len());
    assert!(ts.windows(2).all(|w| (w[1] - w[0] - 1001.0 / 60000.0).abs() < 1e-3), "{ts:?}");
    // Bob: 2 倍のフレーム。フレームは縦が半分 (320x120) で、出すときは元の縦横比に伸ばす (画素 1:2)
    let fx = SourceFx { deinterlace: Deinterlace::Bob, ..Default::default() };
    assert_eq!(fx.pre_crop(lemonteavideo_media::source_fx::shape_of(&lemonteavideo_media::probe::probe(&tff).unwrap().video.unwrap())).height, 120);
    let (dim, size, ts, _) = read_all(&tff, &fx);
    assert_eq!((dim, size), ((320, 240), (320, 240)));
    assert!((ts.len() as f64 - 2.0 * n).abs() <= 2.0, "{} / {n}", ts.len());
    assert!(ts.windows(2).all(|w| w[1] > w[0]), "{ts:?}");
    // フィールドをずらす: 同じフレームレート (最初の半分を捨てるので 1 つ少ない)
    let (dim, _, ts, fps) = read_all(&tff, &SourceFx { deinterlace: Deinterlace::FieldShift, ..Default::default() });
    assert!((fps - 30000.0 / 1001.0).abs() < 1e-6);
    assert_eq!(dim, (320, 240));
    assert!((ts.len() as f64 - n).abs() <= 1.0, "{} / {n}", ts.len());
    // Bob + 画素 8:9 (4:3) + 中心 240x240 のクロップ: 240x120 の画素 4:9 → 240x270
    let fx = SourceFx { deinterlace: Deinterlace::Bob, pixel_aspect: Some(Rational::new(8, 9)), crop: Some(Crop::centered(320, 240, 240, 240)), ..Default::default() };
    let (dim, size, _, _) = read_all(&tff, &fx);
    assert_eq!(dim, (240, 270));
    assert_eq!(size, (240, 270));
    // シークしてもフィルタを作り直して続きから読める
    let mut dec = VideoDecoder::open_fx(&tff, 320, 240, OutFormat::Rgba, false, Some(&SourceFx { deinterlace: Deinterlace::Quality, ..Default::default() })).unwrap();
    dec.seek(1.0).unwrap();
    let f = dec.next_frame().unwrap().unwrap();
    assert!((f.pts_secs - 1.0).abs() < 0.02, "{}", f.pts_secs);
    drop(dec);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn ivtc_restores_24() {
    let d = dir("ivtc");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("telecine.mpg");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x240:r=24000/1001:d=2", "-vf", "telecine=first_field=top:pattern=23", "-c:v", "mpeg2video", "-b:v", "4M"], &p);
    let (_, _, plain, _) = read_all(&p, &SourceFx::default());
    let (_, _, ts, fps) = read_all(&p, &SourceFx { deinterlace: Deinterlace::Ivtc, field_order: Some(FieldOrder::Tff), ..Default::default() });
    assert!((fps - 24000.0 / 1001.0).abs() < 1e-6);
    let expect = plain.len() as f64 * 4.0 / 5.0;
    // 終わりの 1 巡り分は間引かずに出ることがある
    assert!((ts.len() as f64 - expect).abs() <= 5.0, "{} / {expect}", ts.len());
    // 間隔はおおむね 1/23.976 秒
    let even = ts.windows(2).filter(|w| (w[1] - w[0] - 1001.0 / 24000.0).abs() < 2e-3).count();
    assert!(even as f64 >= expect * 0.8, "{ts:?}");
    let _ = std::fs::remove_dir_all(&d);
}


/// プロキシは登録した処理を焼き込む（解除したフレームレート・画素を正方形にした大きさ）
#[test]
fn proxy_bakes_in_source_fx() {
    use lemonteavideo_core::{Command, Project};
    use lemonteavideo_media::proxy::{Backend, Created, ProxyResolution, ProxySettings, create_on};
    let d = dir("proxy");
    let tff = interlaced(&d, "tff.mkv", true, true);
    let mut p = Project::new("t", Default::default());
    let info = lemonteavideo_media::probe::probe(&tff).unwrap();
    let m = lemonteavideo_core::command::apply(&mut p, &Command::AddMedia { path: tff.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let fx = SourceFx { deinterlace: Deinterlace::Quality, pixel_aspect: Some(Rational::new(8, 9)), ..Default::default() };
    lemonteavideo_core::command::apply(&mut p, &Command::SetMediaFx { media_id: m.clone(), fx, video: None }).unwrap();
    lemonteavideo_media::source_fx::sync_project(&p);
    let s = ProxySettings { resolution: ProxyResolution::R480, ..Default::default() };
    let r = create_on(&lemonteavideo_media::ffmpeg_exe::find(), &tff, &s, true, &Backend::Cpu, &std::sync::atomic::AtomicBool::new(false), &mut |_| {}).unwrap();
    let Created::Made(px) = r else { panic!("{r:?}") };
    let v = lemonteavideo_media::probe::probe(&px).unwrap().video.unwrap();
    let out = p.media(&m).unwrap().video_out().unwrap();
    assert_eq!((out.width, out.height, out.frame_rate), (320, 270, Rational::new(60000, 1001)));
    assert_eq!(v.frame_rate, out.frame_rate);
    // 長辺 480 以下なのでそのまま (縮めない)、画素は正方形。CPU のエンコーダーが Kvazaar なら 8 の倍数に丸める (`proxy::kvazaar_size`)
    let sz = (v.width, v.height);
    assert!(sz == (320, 270) || sz == lemonteavideo_media::proxy::kvazaar_size((320, 270)), "{sz:?}");
    assert_eq!(v.sample_aspect, None);
    lemonteavideo_media::source_fx::sync_project(&Project::new("t", Default::default()));
    let _ = std::fs::remove_dir_all(&d);
}

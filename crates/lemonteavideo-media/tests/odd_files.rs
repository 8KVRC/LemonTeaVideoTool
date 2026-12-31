//! ふつうと少し違う作りのファイル: ジャケットの付いた曲・縮小版の入った JPEG・復号できない音声の入った動画・コマの間隔が不ぞろいな動画

use lemonteavideo_core::{ColorSpace, Rational};
use lemonteavideo_media::cursor::FrameCursor;
use lemonteavideo_media::{builder, cursor, probe, still, video};
use std::path::{Path, PathBuf};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("ltv_odd_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    /// ffmpeg で `name` を作る
    fn make(&self, args: &str, name: &str) -> PathBuf {
        let out = self.0.join(name);
        let mut c = std::process::Command::new(builder::find_ffmpeg());
        lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut c);
        let o = c.args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&out).stdin(std::process::Stdio::null()).output().unwrap();
        assert!(o.status.success(), "{name}: {}", String::from_utf8_lossy(&o.stderr));
        out
    }

    /// `make` の、この ffmpeg にないエンコーダーなら None にするもの
    fn try_make(&self, args: &str, name: &str) -> Option<PathBuf> {
        let out = self.0.join(name);
        let o = std::process::Command::new(builder::find_ffmpeg()).args(["-v", "error", "-y"]).args(args.split_whitespace()).arg(&out).stdin(std::process::Stdio::null()).output().unwrap();
        if !o.status.success() {
            eprintln!("{name} は作れない: {}", String::from_utf8_lossy(&o.stderr));
        }
        o.status.success().then_some(out)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// ジャケットの画像の付いた曲は、映像のない素材。映像のある動画に付いたカバーの画像は、映像に選ばない
#[test]
fn covers_are_not_video() {
    let d = Dir::new("cover");
    let jpg = d.make("-f lavfi -i color=red:s=1200x1200:d=1 -frames:v 1", "c.jpg");
    let song = format!("-f lavfi -i sine=440:r=44100:d=2 -i {} -map 0 -map 1 -c:v copy -disposition:v:0 attached_pic", jpg.display());
    for (codec, name) in [("libmp3lame", "a.mp3"), ("aac", "a.m4a"), ("flac", "a.flac")] {
        let p = d.make(&format!("{song} -c:a {codec}"), name);
        let i = probe::probe(&p).unwrap();
        assert!(i.video.is_none() && i.video_tracks.is_empty() && i.audio.len() == 1, "{name}: {i:?}");
        assert!((i.duration.as_f64() - 2.0).abs() < 0.1, "{name}: {:?}", i.duration);
        assert!(probe::video_streams(&p).unwrap().is_empty() && probe::readable(&p), "{name}");
    }
    let p = d.make(&format!("-i {} -f lavfi -i testsrc2=s=320x180:r=30:d=1 -map 0 -map 1 -c:v:0 mjpeg -disposition:v:0 attached_pic -c:v:1 mpeg4", jpg.display()), "movie.mp4");
    let v = probe::probe(&p).unwrap().video.unwrap();
    assert_eq!((v.width, v.height, v.codec.as_str()), (320, 180, "mpeg4"));
}

/// JPEG の写真 `main` に、縮小版 `small` を MPF（CIPA DC-007）の形で付けたもの
fn with_thumbnail(main: &[u8], small: &[u8]) -> Vec<u8> {
    let entry = |attr: u32, size: usize, at: usize| [attr.to_be_bytes(), (size as u32).to_be_bytes(), (at as u32).to_be_bytes(), [0; 4]].concat();
    let build = |len: usize| {
        // TIFF の見出し（ビッグエンディアン）と、項目 3 つの表: 版・絵の数・絵の一覧（表のすぐ後ろ）
        let mut t = b"MM\0*\0\0\0\x08\0\x03".to_vec();
        t.extend([0xB0, 0x00, 0, 7, 0, 0, 0, 4]);
        t.extend(b"0100");
        t.extend([0xB0, 0x01, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2]);
        t.extend([0xB0, 0x02, 0, 7, 0, 0, 0, 32, 0, 0, 0, 50]);
        t.extend([0; 4]);
        assert_eq!(t.len(), 50);
        // 2 枚目の場所は、この TIFF の見出し（ファイルの頭 + SOI + APP2 の見出し + "MPF\0" の後ろ）から数える
        t.extend(entry(0x2003_0000, len, 0));
        t.extend(entry(0x0001_0001, small.len(), len - 10));
        t
    };
    let body = build(main.len() + 4 + 4 + 82);
    let mut out = main[..2].to_vec();
    out.extend([0xFF, 0xE2]);
    out.extend(((2 + 4 + body.len()) as u16).to_be_bytes());
    out.extend(b"MPF\0");
    out.extend(&body);
    out.extend(&main[2..]);
    out.extend(small);
    out
}

/// 縮小版の入った JPEG（多くのデジカメとスマートフォンの写真）は、1 枚の写真として読む
#[test]
fn photo_with_a_thumbnail_is_one_still() {
    let d = Dir::new("mpf");
    let read = |p: &Path| std::fs::read(p).unwrap();
    let main = read(&d.make("-f lavfi -i color=0x2040C0:s=640x480:d=1 -frames:v 1", "main.jpg"));
    let small = read(&d.make("-f lavfi -i color=0xC02020:s=160x120:d=1 -frames:v 1", "small.jpg"));
    let p = d.0.join("photo.jpg");
    std::fs::write(&p, with_thumbnail(&main, &small)).unwrap();
    let i = probe::probe(&p).unwrap();
    let v = i.video.as_ref().unwrap();
    assert!(v.still && i.video_tracks.is_empty(), "{i:?}");
    assert_eq!((v.width, v.height), (640, 480));
    let s = still::decode(&p, 0, 0).unwrap();
    assert_eq!((s.width, s.height), (640, 480));
    let c = &s.data[(240 * 640 + 320) * 4..][..3];
    assert!(c[2] > 0.6 && c[0] < 0.25, "縮小版の色になっている: {c:?}");
    let mut dec = video::VideoDecoder::open(&p, 640, 480).unwrap();
    let f = dec.next_frame().unwrap().unwrap();
    assert_eq!((f.width, f.height), (640, 480));
}

/// FFmpeg に復号の部品がない音声（iPhone の空間オーディオ）が入っていても、映像とほかの音声は使える。読める音声も映像もなければ、読めないファイル
#[test]
fn unreadable_audio_is_skipped() {
    let d = Dir::new("apac");
    let src = "-f lavfi -i testsrc2=s=320x180:r=30:d=1 -f lavfi -i sine=440:r=48000:d=1";
    let mark = |p: &Path, nth: usize| {
        let mut b = std::fs::read(p).unwrap();
        let at: Vec<usize> = b.windows(4).enumerate().filter(|(_, w)| *w == b"mp4a").map(|(i, _)| i).collect();
        // 音声の形式の名前と、その中の AAC の設定の箱の名前を変える
        let i = at[nth];
        let set = i + b[i..].windows(4).position(|w| w == b"esds").unwrap();
        b[i..i + 4].copy_from_slice(b"apac");
        b[set..set + 4].copy_from_slice(b"dapa");
        std::fs::write(p, b).unwrap();
    };
    let p = d.make(&format!("{src} -map 0 -map 1 -map 1 -c:v mpeg4 -c:a aac"), "two.mp4");
    assert_eq!(probe::probe(&p).unwrap().audio.len(), 2);
    mark(&p, 1);
    let i = probe::probe(&p).unwrap();
    assert!(i.video.is_some() && i.audio.len() == 1 && i.audio[0].stream_index == 1, "{i:?}");
    let p = d.make(&format!("{src} -map 1 -c:a aac"), "one.m4a");
    mark(&p, 0);
    assert!(probe::probe(&p).is_err() && !probe::readable(&p));
}

/// コマの間隔が不ぞろいな動画のフレームレートは、時刻の目盛り（90000 fps など）ではなく、平均に合う、よくある値
#[test]
fn uneven_frames_get_a_usual_rate() {
    let d = Dir::new("vfr");
    let shake = |r: u32, ms: u32, keep: &str| format!("-f lavfi -i testsrc2=s=320x180:r={r}:d=4 -vf settb=1/90000,setpts=PTS+random(1)*{ms}*90{keep} -fps_mode passthrough -enc_time_base 1:90000 -c:v mjpeg");
    for (args, name, want) in [
        (format!("{} -video_track_timescale 90000", shake(30, 18, "")), "a.mp4", 30),
        (format!("{} -video_track_timescale 90000", shake(30, 18, ",select=gt(random(2)\\,0.15)")), "b.mp4", 30),
        (format!("{} -video_track_timescale 90000", shake(60, 10, ",select=gt(random(2)\\,0.3)")), "c.mp4", 60),
        (shake(30, 18, ""), "d.mkv", 30),
    ] {
        let v = probe::probe(&d.make(&args, name)).unwrap().video.unwrap();
        // MKV は、書かれた 1 コマの長さから決まることがある
        assert!(v.frame_rate == Rational::integer(want) && (v.vfr_suspected || name == "d.mkv"), "{name}: {v:?}");
    }
    // ふつうの動画・本当に速い動画は、そのまま
    for r in [24, 60, 240] {
        let v = probe::probe(&d.make(&format!("-f lavfi -i testsrc2=s=320x180:r={r}:d=1 -c:v mpeg4"), &format!("{r}.mp4"))).unwrap().video.unwrap();
        assert_eq!((v.frame_rate, v.vfr_suspected), (Rational::integer(r), false), "{r}");
    }
}

/// 色の印のない小さな映像に合わせたタイムラインは BT.601（「変換」・ほかの再生ソフトと同じ見方）。大きな映像は BT.709
#[test]
fn unmarked_small_video_is_bt601() {
    let d = Dir::new("sd");
    for (size, want) in [("720x480", ColorSpace::Bt601), ("1280x720", ColorSpace::Bt709)] {
        let v = probe::probe(&d.make(&format!("-f lavfi -i testsrc2=s={size}:r=30:d=1 -c:v mpeg4"), &format!("{size}.avi"))).unwrap().video.unwrap();
        assert_eq!((v.color_space, builder::settings_for(&v).color_space), (None, want), "{size}");
    }
}

/// カーソルで `times` の時刻の絵を読み、コマの時刻を返す（絵がなければ None）
fn shown(p: &Path, times: &[f64]) -> (Vec<Option<f64>>, u64) {
    let mut c = FrameCursor::new(video::VideoDecoder::open(p, 320, 180).unwrap());
    let v = times.iter().map(|t| c.frame_at(*t).unwrap().map(|f| (f.pts_secs * 1000.0).round() / 1000.0)).collect();
    (v, c.seeks)
}

/// 1 枚が何秒も続く動画（スライド・画面の録画・コマ落ちのある録画）では、続いている間はその絵を出す。続けて読んでも、途中へ直接移っても、
/// 1 コマずつ戻っても同じ。最後の 1 枚も、入れ物に書かれた長さまで続く
#[test]
fn long_frames_stay_until_the_next_one() {
    let d = Dir::new("long");
    // 5 秒ずつ 3 枚のスライド。0〜2 秒は 30 fps で、次のコマが 12 秒までない録画
    let slide = d.make("-f lavfi -i testsrc2=s=320x180:r=1/5:d=15 -c:v mpeg4 -video_track_timescale 90000", "slide.mp4");
    let gap = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=14 -vf select='lte(t,2)+gte(t,12)' -fps_mode passthrough -c:v mpeg4 -bf 0 -g 30", "gap.mp4");
    let gap_mkv = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=14 -vf select='lte(t,2)+gte(t,12)' -fps_mode passthrough -c:v mpeg4 -bf 0 -g 30", "gap.mkv");
    let want = |p: &Path, t: f64| if p == slide { (t / 5.0).floor() * 5.0 } else if t < 12.0 { t.min(2.0) } else { t };
    for p in [&slide, &gap, &gap_mkv] {
        let end = if p == &slide { 15.0 } else { 14.0 };
        let all: Vec<f64> = (0..(end * 4.0) as i32).map(|i| i as f64 / 4.0).filter(|t| *t <= 2.0 || (t * 2.0).fract() == 0.0).collect();
        let ok = |t: &f64, got: &Option<f64>| {
            let w = want(p, *t);
            assert!(got.is_some_and(|g| (g - w).abs() < 0.034 && g <= *t + 0.011), "{}: {t} 秒の絵が {got:?}、正しくは {w}", p.display());
        };
        // 続けて読む・後ろから戻る
        let (v, seeks) = shown(p, &all);
        all.iter().zip(&v).for_each(|(t, g)| ok(t, g));
        assert!(seeks <= 1, "{}: 続けて読む間に {seeks} 回シークした: {:?}", p.display(), all.iter().zip(&v).collect::<Vec<_>>());
        let back: Vec<f64> = all.iter().rev().copied().collect();
        back.iter().zip(&shown(p, &back).0).for_each(|(t, g)| ok(t, g));
        // 直接移る
        for t in &all {
            ok(t, &shown(p, &[*t]).0[0]);
        }
    }
    // 終わりを過ぎたら、絵はない
    assert_eq!(shown(&slide, &[14.9, 15.2]).0, [Some(10.0), None]);
}

/// 映像が音声より先に終わる素材の、映像のない所: 1 コマごとにシークし直さない
#[test]
fn past_the_end_of_the_picture_is_cheap() {
    let d = Dir::new("short");
    let src = "-f lavfi -i testsrc2=s=320x180:r=30:d=4 -f lavfi -i sine=440:r=48000:d=12 -c:v mpeg4 -g 60";
    for name in ["a.mp4", "a.mkv", "a.ts"] {
        let p = d.make(&format!("{src} -c:a {}", if name == "a.ts" { "mp2" } else { "aac" }), name);
        let times: Vec<f64> = (0..11 * 30).map(|i| i as f64 / 30.0 + 0.001).collect();
        let (v, seeks) = shown(&p, &times);
        assert!(v[..115].iter().all(|x| x.is_some()) && v[130..].iter().all(|x| x.is_none()), "{name}: {v:?}");
        assert!(seeks <= 2, "{name}: {seeks} 回シークした");
        // 映像のない所から始めて、映像のある所へ戻る
        let (v, seeks) = shown(&p, &[9.0, 9.5, 10.0, 3.0]);
        assert!(v[..3].iter().all(|x| x.is_none()) && v[3].is_some_and(|t| (t - 3.0).abs() < 0.034) && seeks <= 3, "{name}: {v:?} {seeks}");
    }
}

/// 最後のコマに時刻の付かない AVI（B フレームのあるもの）も、最後まで絵が出て、頭に戻っても絵が出る
#[test]
fn last_frame_without_a_time_is_shown() {
    let d = Dir::new("avi");
    let p = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=5 -c:v mpeg4 -vtag XVID -bf 2 -g 60", "a.avi");
    let mut times: Vec<f64> = (0..150).map(|i| i as f64 / 30.0 + 0.001).collect();
    times.extend((0..90).map(|i| i as f64 / 30.0 + 0.001));
    let (v, _) = shown(&p, &times);
    for (t, g) in times.iter().zip(&v) {
        assert!(g.is_some_and(|g| (g - t).abs() < 0.07), "{t} 秒の絵が {g:?}");
    }
}

/// 索引のない TS で、最後のキーフレームより後ろへ直接移っても、絵が出る
#[test]
fn ts_shows_the_frames_after_the_last_keyframe() {
    let d = Dir::new("ts");
    let p = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=8 -c:v mpeg2video -g 90 -bf 0 -sc_threshold 1000000000", "a.ts");
    for t in [5.5, 6.05, 6.5, 7.0, 7.5, 7.9] {
        let v = shown(&p, &[t]).0[0];
        assert!(v.is_some_and(|g| (g - t).abs() < 0.04), "{t} 秒の絵が {v:?}");
    }
}

/// 素材を切って詰めた切れ目を再生で通るとき、切り取った所の絵を出さない（目標のコマまで待つ）。遅れているだけのときは待たない
#[test]
fn a_cut_does_not_show_the_removed_part() {
    let d = Dir::new("cut");
    let p = d.make("-f lavfi -i testsrc2=s=1280x720:r=60:d=8 -c:v mpeg4 -g 600 -q:v 2", "a.mp4");
    let mut c = FrameCursor::new(video::VideoDecoder::open(&p, 1280, 720).unwrap());
    let mut at = |t: f64| cursor::with_live(true, || c.frame_at(t).unwrap().map(|f| f.pts_secs));
    for i in 0..60 {
        at(1.0 + i as f64 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    // 2 秒から 4.5 秒へ
    let first = at(4.5).unwrap();
    assert!((first - 4.5).abs() < 0.02, "切れ目のあとの 1 枚目が {first}");
}

/// 頭を切った MP4・MOV（見せない部分を編集リストで飛ばすもの）でも、キーフレームの時刻がずれない
#[test]
fn keyframes_of_a_trimmed_file_are_in_place() {
    let d = Dir::new("trim");
    let whole = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=10 -c:v mpeg4 -g 60 -bf 0 -sc_threshold 1000000000", "whole.mp4");
    let near = |a: &[f64], b: &[f64]| assert!(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.02), "{a:?} {b:?}");
    near(&lemonteavideo_media::cut::keyframes(&whole).unwrap(), &[0.0, 2.0, 4.0, 6.0, 8.0]);
    for ext in ["mp4", "mov"] {
        let cut = d.make(&format!("-ss 3 -i {} -c copy", whole.display()), &format!("cut.{ext}"));
        near(&lemonteavideo_media::cut::keyframes(&cut).unwrap(), &[0.0, 1.0, 3.0, 5.0]);
    }
    // B フレームのあるもの（復号の時刻が早い分）は、今までどおり直す
    let b = d.make("-f lavfi -i testsrc2=s=320x180:r=30:d=6 -c:v mpeg4 -g 60 -bf 2 -sc_threshold 1000000000", "b.mp4");
    // （本当の時刻は、パケットの表示の時刻から）
    let mut i = lemonteavideo_media::ffmpeg::format::input(&b).unwrap();
    let real: Vec<f64> = i.packets().filter(|(_, p)| p.is_key()).map(|(s, p)| p.pts().unwrap() as f64 * f64::from(s.time_base())).collect();
    // 索引には復号の時刻しかないので、キーフレームごとの並べ替えの違いの分（数コマ）はずれる
    let got = lemonteavideo_media::cut::keyframes(&b).unwrap();
    assert!(got.len() == real.len() && got.iter().zip(&real).all(|(g, r)| (g - r).abs() < 0.11), "{got:?} {real:?}");
}

/// プロキシの絵の真ん中の色 (読む側と同じ、BT.709 の行列で)
fn proxy_color(src: &Path) -> [u8; 3] {
    use lemonteavideo_media::proxy::{self, Created, ProxySettings};
    let go = std::sync::atomic::AtomicBool::new(false);
    let p = match proxy::create(&builder::find_ffmpeg(), src, &ProxySettings::default(), true, &go, &mut |_| {}).unwrap() {
        Created::Made(p) | Created::Existing(p) => p,
    };
    let f = video::VideoDecoder::open(&p, 320, 180).unwrap().next_frame().unwrap().unwrap();
    let at = ((f.height / 2 * f.width + f.width / 2) * 4) as usize;
    [f.data[at], f.data[at + 1], f.data[at + 2]]
}

/// RGB で記録した動画のプロキシの色が、元と変わらない。映像トラックが何本もあれば、素材の主な映像 (1 本目とは限らない) から作る
#[test]
fn proxies_match_the_source() {
    let d = Dir::new("proxy");
    let near = |c: [u8; 3], want: [u8; 3]| assert!(c.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 6), "{c:?} {want:?}");
    let rgb = d.make("-f lavfi -i color=0xDC2832:s=1280x720:r=30:d=1 -pix_fmt bgr0 -c:v ffv1", "rgb.mkv");
    near(proxy_color(&rgb), [0xDC, 0x28, 0x32]);
    // 1 本目は小さくて赤い映像、2 本目は大きくて（ビットレートの高い）青い映像
    let two = d.make(
        "-f lavfi -i color=red:s=320x180:r=30:d=1 -f lavfi -i color=0x2040C0:s=1280x720:r=30:d=1,noise=alls=12:allf=t -map 0 -map 1 -c:v mpeg4 -q:v 2 -disposition:v:0 default -disposition:v:1 default -color_primaries bt709 -color_trc bt709 -colorspace bt709",
        "two.mp4",
    );
    let main = probe::probe(&two).unwrap().video.unwrap();
    let c = proxy_color(&two);
    assert_eq!((main.width, c[2] > c[0]), (1280, true), "主な映像は {}x{}、プロキシの色は {c:?}", main.width, main.height);
}

/// AVIF の写真 4 枚（256x256）を、2x2 のタイルの 1 枚の写真にしたもの（iPhone の HEIC と同じ作り）。`turn` は反時計回りに 90 度ずつの数
fn photo_in_tiles(tiles: &[Vec<u8>], size: (u16, u16), turn: u8) -> Vec<u8> {
    let bx = |kind: &[u8; 4], body: Vec<u8>| [((body.len() + 8) as u32).to_be_bytes().to_vec(), kind.to_vec(), body].concat();
    let full = |kind: &[u8; 4], v: u8, body: Vec<u8>| bx(kind, [vec![v, 0, 0, 0], body].concat());
    let find = |d: &[u8], k: &[u8; 4]| {
        let i = d.windows(4).position(|w| w == k).unwrap();
        let n = u32::from_be_bytes(d[i - 4..i].try_into().unwrap()) as usize;
        d[i - 4..i - 4 + n].to_vec()
    };
    let data: Vec<Vec<u8>> = tiles.iter().map(|t| find(t, b"mdat")[8..].to_vec()).collect();
    let be = |v: u16| v.to_be_bytes().to_vec();
    let ftyp = bx(b"ftyp", [b"mif1".to_vec(), vec![0; 4], b"mif1avifmiaf".to_vec()].concat());
    let item = |id: u16, kind: &[u8; 4]| full(b"infe", 2, [be(id), be(0), kind.to_vec(), vec![0]].concat());
    let ispe = |w: u32, h: u32| full(b"ispe", 0, [w.to_be_bytes(), h.to_be_bytes()].concat());
    let ipco = bx(b"ipco", [ispe(256, 256), find(&tiles[0], b"av1C"), ispe(size.0 as u32, size.1 as u32), bx(b"irot", vec![turn])].concat());
    let mut assoc = 5u32.to_be_bytes().to_vec();
    for id in 1..=4u16 {
        assoc.extend([be(id), vec![2, 1, 0x82]].concat());
    }
    assoc.extend([be(5), vec![2, 3, 0x84]].concat());
    let build = |at: u32| {
        let mut loc = vec![0x44, 0x00];
        loc.extend(be(5));
        let mut o = at;
        for (k, d) in data.iter().enumerate() {
            loc.extend([be(k as u16 + 1), be(0), be(0), be(1), o.to_be_bytes().to_vec(), (d.len() as u32).to_be_bytes().to_vec()].concat());
            o += d.len() as u32;
        }
        loc.extend([be(5), be(1), be(0), be(1), 0u32.to_be_bytes().to_vec(), 8u32.to_be_bytes().to_vec()].concat());
        full(
            b"meta",
            0,
            [
                full(b"hdlr", 0, [vec![0; 4], b"pict".to_vec(), vec![0; 13]].concat()),
                full(b"pitm", 0, be(5)),
                full(b"iloc", 1, loc),
                full(b"iinf", 0, [be(5), item(1, b"av01"), item(2, b"av01"), item(3, b"av01"), item(4, b"av01"), item(5, b"grid")].concat()),
                full(b"iref", 0, bx(b"dimg", [be(5), be(4), be(1), be(2), be(3), be(4)].concat())),
                bx(b"iprp", [ipco.clone(), full(b"ipma", 0, assoc.clone())].concat()),
                bx(b"idat", [vec![0, 0, 1, 1], be(size.0), be(size.1)].concat()),
            ]
            .concat(),
        )
    };
    let head = ftyp.len() + build(0).len() + 8;
    [ftyp, build(head as u32), bx(b"mdat", data.concat())].concat()
}

/// タイルに分けて入れた写真（iPhone の HEIC の形）は、1 枚の写真として、向きも直して読む
#[test]
fn photos_in_tiles_are_put_together() {
    let d = Dir::new("grid");
    let colors = [("red", [255u8, 0, 0]), ("lime", [0, 255, 0]), ("blue", [0, 0, 255]), ("yellow", [255, 255, 0])];
    let tiles: Vec<Vec<u8>> = colors.iter().map(|(n, _)| std::fs::read(d.make(&format!("-f lavfi -i color={n}:s=256x256:d=1 -frames:v 1 -c:v libsvtav1 -crf 10 -pix_fmt yuv420p"), &format!("{n}.avif"))).unwrap()).collect();
    // 見せる所は 480x400。反時計回りに 90 度: 右上が左上に来る
    for (turn, size, want) in [(0u8, (480, 400), [0usize, 1, 2, 3]), (1, (400, 480), [1, 3, 0, 2])] {
        let p = d.0.join(format!("photo{turn}.heic"));
        std::fs::write(&p, photo_in_tiles(&tiles, (480, 400), turn)).unwrap();
        let i = probe::probe(&p).unwrap();
        let v = i.video.as_ref().unwrap();
        assert!(v.still && i.video_tracks.is_empty() && (v.width, v.height) == size, "{turn}: {i:?}");
        let s = still::decode(&p, 0, 0).unwrap();
        assert_eq!(((s.width, s.height), s.src_size), (size, size), "{turn}");
        let mut dec = video::VideoDecoder::open(&p, 480, 480).unwrap();
        let f = dec.next_frame().unwrap().unwrap();
        assert_eq!((f.width, f.height), size, "{turn}");
        for (k, c) in want.iter().enumerate() {
            let (x, y) = (if k % 2 == 0 { size.0 / 5 } else { size.0 * 4 / 5 }, if k < 2 { size.1 / 5 } else { size.1 * 4 / 5 });
            let at = ((y * size.0 + x) * 4) as usize;
            let seen = [f.data[at], f.data[at + 1], f.data[at + 2]];
            let still = [0, 1, 2].map(|j| (s.data[at + j] * 255.0).round() as u8);
            for got in [seen, still] {
                assert!(got.iter().zip(colors[*c].1).all(|(a, b)| a.abs_diff(b) <= 12), "{turn} の {k}: {got:?}、正しくは {:?}", colors[*c]);
            }
        }
        // もう一度読める（シークのあと）・2 枚目はない
        assert!(dec.next_frame().unwrap().is_none());
        dec.seek(0.0).unwrap();
        assert!(dec.next_frame().unwrap().is_some());
    }
}

/// 回す・鏡写しの印 (`PictureFlags`) のとおりに置き直すと、ffmpeg.exe が見せる向きと同じになる
#[test]
fn turned_and_mirrored_files_match_ffmpeg() {
    let d = Dir::new("mirror");
    let base = d.make("-f lavfi -i testsrc2=s=64x48:r=5:d=0.4 -c:v libsvtav1 -crf 10", "base.mp4");
    let raw = |p: &Path, auto: bool| -> Vec<u8> {
        let mut c = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg());
        c.args(["-v", "error", if auto { "-autorotate" } else { "-noautorotate" }, "-i"]).arg(p).args(["-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-"]);
        c.output().unwrap().stdout
    };
    for (n, option) in ["-display_rotation 90", "-display_rotation 180", "-display_rotation 270", "-display_hflip", "-display_vflip", "-display_rotation 90 -display_hflip", "-display_rotation 90 -display_vflip", "-display_rotation 180 -display_hflip"].into_iter().enumerate() {
        let p = d.make(&format!("{option} -i {} -c copy", base.display()), &format!("m{n}.mp4"));
        let f = probe::picture_flags(&p, 0).unwrap();
        let (stored, shown) = (raw(&p, false), raw(&p, true));
        let (w, h) = (64usize, 48usize);
        let (sw, sh) = if f.turn % 180 != 0 { (h, w) } else { (w, h) };
        let mut mine = vec![0u8; sw * sh];
        for y in 0..h {
            for x in 0..w {
                let (tx, ty) = match f.turn {
                    90 => (h - 1 - y, x),
                    180 => (w - 1 - x, h - 1 - y),
                    270 => (y, w - 1 - x),
                    _ => (x, y),
                };
                mine[ty * sw + if f.mirror { sw - 1 - tx } else { tx }] = stored[y * w + x];
            }
        }
        assert!(mine == shown, "{option}: {f:?}");
    }
}

/// 写真 (WebP) の色差は「真ん中」の画素として読む: 色の境目が横にずれない
#[test]
fn photo_chroma_stays_in_place() {
    let d = Dir::new("webp");
    let src = "-f lavfi -i color=red:s=160x64:d=1 -f lavfi -i color=blue:s=160x64:d=1 -filter_complex hstack -frames:v 1";
    let png = d.make(src, "a.png");
    let Some(webp) = d.try_make(&format!("-i {} -c:v libwebp -q:v 100 -pix_fmt yuv420p", png.display()), "a.webp") else { return };
    let mut dec = video::VideoDecoder::open(&webp, 320, 64).unwrap();
    let f = dec.next_frame().unwrap().unwrap();
    let row = &f.data[32 * 320 * 4..][..320 * 4];
    // 赤と青の量から、境目の位置を出す (ずれていれば 160 から離れる)。平らな所の値は、丸めで 254 になることがある (Apple シリコン)
    let full = (row[0] as f64, row[319 * 4 + 2] as f64);
    assert!(full.0 >= 253.0 && full.1 >= 253.0, "{full:?}");
    let (red, blue) = row.chunks(4).fold((0.0, 0.0), |s, p| (s.0 + p[0] as f64 / full.0, s.1 + p[2] as f64 / full.1));
    let at = (red - blue + 320.0) / 2.0;
    assert!((at - 160.0).abs() < 0.15, "境目が {at}");
}

/// 256 色の動画を YUV で読むときも、タイムラインの色の行列で変換する
#[test]
fn palette_video_uses_the_timeline_matrix() {
    let d = Dir::new("pal8");
    let Some(p) = d.try_make("-f lavfi -i color=red:s=64x64:r=5:d=1 -pix_fmt pal8 -c:v zmbv", "a.avi") else { return };
    for (m, y) in [(video::Matrix::Bt709, 62.6), (video::Matrix::Bt601, 81.5)] {
        let mut dec = video::VideoDecoder::open_with(&p, 64, 64, video::OutFormat::Yuv420p, false).unwrap();
        dec.set_matrix(m);
        let f = dec.next_frame().unwrap().unwrap();
        assert!((f.data[64 * 32 + 32] as f64 - y).abs() <= 2.0, "{m:?}: {}", f.data[64 * 32 + 32]);
    }
}

/// 縦に撮った動画・写真 (横に寝た絵に、向きの印が付いたもの) は、読み込むと ffmpeg が見せるとおりに立つ。CPU・GPU のどの読み方でも。
/// プロキシも立てて作る
#[test]
fn phone_pictures_stand_up() {
    use lemonteavideo_media::hw::HwKind;
    use lemonteavideo_media::proxy::{Backend, Created, ProxySettings, create_on};
    use lemonteavideo_core::SourceFx;
    use lemonteavideo_media::video::{OutFormat, VideoDecoder};
    use lemonteavideo_media::{probe::probe, source_fx::register, still};
    let dir = Dir::new("turn");
    let d = dir.0.clone();
    let ffmpeg = |args: &[&str], out: &Path| {
        let ok = std::process::Command::new(lemonteavideo_media::ffmpeg_exe::find()).args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).arg(out).status().is_ok_and(|s| s.success());
        assert!(ok, "素材を作れません: {}", out.display());
    };
    // 縦も横も 16 の倍数に: 比べる相手の ffmpeg は、ARM では、幅が 16 の倍数のときだけ別の計算で RGB にする
    let base = d.join("base.mp4");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=640x352:r=30:d=1", "-c:v", lemonteavideo_core::testsupport::encoder_here("libopenh264"), "-b:v", "8M", "-pix_fmt", "yuv420p"], &base);
    // ffmpeg が (印のとおりに回して) 見せる 1 枚目
    let shown = |p: &Path, pix: &str, vf: &str| -> Vec<u8> {
        let mut c = std::process::Command::new(lemonteavideo_media::ffmpeg_exe::find());
        c.args(["-v", "error"]).args(if vf == "null" { &[][..] } else { &["-noautorotate"][..] }.iter().filter(|_| vf == "copy")).arg("-i").arg(p).args(["-frames:v", "1", "-vf", vf, "-pix_fmt", pix, "-f", "rawvideo", "-"]);
        c.output().unwrap().stdout
    };
    let apart = |a: &[u8], b: &[u8], what: &str| {
        assert_eq!(a.len(), b.len(), "{what}");
        a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / a.len() as f64
    };
    for (n, option) in ["-display_rotation 90", "-display_rotation -90", "-display_rotation 180", "-display_hflip", "-display_rotation 90 -display_hflip"].iter().enumerate() {
        let p = d.join(format!("m{n}.mp4"));
        let mut a: Vec<&str> = option.split(' ').collect();
        a.extend(["-i", base.to_str().unwrap(), "-c", "copy"]);
        ffmpeg(&a, &p);
        let turn = probe(&p).unwrap().video.unwrap().turn;
        assert!(!turn.is_none(), "{option}");
        let fx = Some(SourceFx { turn, ..Default::default() });
        let size = turn.size((640, 352));
        for kinds in [&[][..], &[HwKind::Cuda], &[HwKind::D3d12], &[HwKind::Vulkan]] {
            for (fmt, pix) in [(OutFormat::Yuv420p, "yuv420p"), (OutFormat::Rgba, "rgba")] {
                let what = format!("{option} {kinds:?} {pix}");
                // 回さずに読んだ絵の、ffmpeg の (回さない) 絵との差。経路ごとに少し違う
                register(&p, None);
                let mut flat = VideoDecoder::open_kinds(&p, 640, 640, fmt, false, kinds).unwrap();
                flat.use_own_matrix();
                let near = apart(&flat.next_frame().unwrap().unwrap().data, &shown(&p, pix, "copy"), &what);
                assert!(near < 4.0, "{what}: {near}");
                register(&p, fx.clone());
                let mut dec = VideoDecoder::open_kinds(&p, size.0, size.1, fmt, false, kinds).unwrap();
                dec.use_own_matrix();
                assert_eq!((dec.out_size(), (dec.width, dec.height)), (size, size), "{what}");
                let f = dec.next_frame().unwrap().unwrap();
                assert_eq!((f.width, f.height), size, "{what}");
                let far = apart(&f.data, &shown(&p, pix, "null"), &what);
                assert!((far - near).abs() < 0.05, "{what}: {far} (回さないと {near})");
                // 縮めて読んでも、枠に収まる向きで
                let small = VideoDecoder::open_kinds(&p, 200, 200, fmt, false, kinds).unwrap().out_size();
                assert_eq!(small.0 < small.1, size.0 < size.1, "{what}: {small:?}");
                assert!(small.0.max(small.1) == 200, "{what}: {small:?}");
            }
        }
        if n == 0 {
            for b in [Backend::Cpu, Backend::Nvenc { gpu: 0, steps: 0 }] {
                let r = create_on(&lemonteavideo_media::ffmpeg_exe::find(), &p, &ProxySettings::default(), true, &b, &Default::default(), &mut |_| {}).unwrap();
                let Created::Made(px) = r else { panic!("{r:?}") };
                let v = probe(&px).unwrap().video.unwrap();
                assert!(v.width < v.height && v.turn.is_none(), "{b:?}: {}x{}", v.width, v.height);
                let far = apart(&shown(&px, "gray", "null"), &shown(&p, "gray", &format!("scale={}:{}", v.width, v.height)), "プロキシ");
                assert!(far < 8.0, "{b:?} のプロキシ: {far}");
            }
        }
        register(&p, None);
    }
    // 写真: JPEG に EXIF の向きを書き込む
    let jpg = d.join("plain.jpg");
    ffmpeg(&["-i", base.to_str().unwrap(), "-frames:v", "1", "-q:v", "2"], &jpg);
    let plain = std::fs::read(&jpg).unwrap();
    assert!(probe(&jpg).unwrap().video.unwrap().turn.is_none());
    for o in 2u8..=8 {
        let tiff = [&b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0"[..], &[o, 0, 0, 0, 0, 0, 0, 0]].concat();
        let body = [&b"Exif\0\0"[..], &tiff].concat();
        let p = d.join(format!("exif{o}.jpg"));
        std::fs::write(&p, [&plain[..2], &[0xff, 0xe1], &(body.len() as u16 + 2).to_be_bytes(), &body, &plain[2..]].concat()).unwrap();
        let turn = probe(&p).unwrap().video.unwrap().turn;
        let size = turn.size((640, 352));
        register(&p, Some(SourceFx { turn, ..Default::default() }));
        let want = shown(&p, "rgba", "null");
        let mut dec = VideoDecoder::open(&p, 4096, 4096).unwrap();
        let f = dec.next_frame().unwrap().unwrap();
        assert_eq!((f.width, f.height), size, "向き {o}");
        let far = apart(&f.data, &want, "写真");
        assert!(far < 3.0, "向き {o}: {far}");
        let s = still::decode(&p, 0, 0).unwrap();
        assert_eq!(((s.width, s.height), s.src_size), (size, size), "向き {o}");
        let bytes: Vec<u8> = s.data.iter().map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8).collect();
        let far = apart(&bytes, &want, "写真 (細かい絵)");
        assert!(far < 3.0, "向き {o}: {far}");
        register(&p, None);
    }
}

/// `stream`（H.264 か H.265 の、開始コードで区切ったもの）の絵ごとに、「左右に並ぶ」の SEI を入れる
fn with_stereo_sei(stream: &[u8], hevc: bool) -> Vec<u8> {
    // フレームパッキングの配置 (45): 番号 0・左右 (3)・左が左目 (1)
    let bits = format!("10{:07b}0{:06b}{}{}1", 3, 1, "0".repeat(30), if hevc { "10" } else { "0100" });
    let body: Vec<u8> = bits.as_bytes().chunks(8).map(|c| c.iter().fold(0, |v, b| v * 2 + (b - b'0')) << (8 - c.len())).collect();
    let mut sei = Vec::new();
    for b in [if hevc { &[0x4e, 1][..] } else { &[6] }, &[45, body.len() as u8], &body, &[0x80]].concat() {
        // 0 が 2 つ続いたら 3 をはさむ (開始コードと見分けるため)
        if b <= 3 && sei.ends_with(&[0, 0]) {
            sei.push(3);
        }
        sei.push(b);
    }
    let at: Vec<usize> = (0..stream.len() - 3).filter(|i| stream[*i..*i + 3] == [0, 0, 1]).collect();
    let mut out = Vec::new();
    for (k, i) in at.iter().enumerate() {
        let mut nal = &stream[i + 3..at.get(k + 1).copied().unwrap_or(stream.len())];
        while let [rest @ .., 0] = nal {
            nal = rest;
        }
        // 絵の、最初の区切り
        let first = if hevc { nal[0] >> 1 & 63 < 32 && nal[2] & 0x80 != 0 } else { matches!(nal[0] & 31, 1 | 5) && nal[1] & 0x80 != 0 };
        for n in [Some(&sei[..]).filter(|_| first), Some(nal)].into_iter().flatten() {
            out.extend([0, 0, 0, 1]);
            out.extend(n);
        }
    }
    out
}

/// 立体 (3D・VR) のメタデータが、コンテナと映像の中の両方にある動画 (3D 映画の MKV に多い) も、ffmpeg.exe で読めて、プロキシを作れる。
/// 片方だけのものには、何もしない
#[test]
fn stereo_marks_in_two_places() {
    use lemonteavideo_core::testsupport::encoder_here;
    use lemonteavideo_media::hw::HwKind;
    use lemonteavideo_media::proxy::{Backend, Created, ProxySettings, create_on};
    let d = Dir::new("stereo");
    let ff = builder::find_ffmpeg();
    let src = "-f lavfi -i testsrc2=s=320x160:r=10:d=1 -pix_fmt yuv420p -c:v";
    let boxed = |p: &Path, name: &str| d.make(&format!("-framerate 10 -i {} -c copy -metadata:s:v:0 stereo_mode=left_right", p.display()), name);
    // ffmpeg.exe が、入力の前に `own` を付けて読んだ絵と、エラー
    let read = |p: &Path, own: &[String]| {
        let o = std::process::Command::new(&ff).args(["-v", "error"]).args(own).arg("-i").arg(p).args(["-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-"]).output().unwrap();
        (o.stdout, String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let mut both = Vec::new();
    for (codec, ext, hevc) in [("libopenh264", "h264", false), ("libkvazaar", "hevc", true)] {
        // コンテナのない形で作る。B フレームがあると、コンテナに入れるときに時刻が決まらない
        let codec = encoder_here(codec);
        let own = if codec == "libkvazaar" { "-kvazaar-params gop=0" } else { "-bf 0" };
        let raw = d.make(&format!("{src} {codec} {own}"), &format!("a.{ext}"));
        let inside = d.0.join(format!("inside.{ext}"));
        std::fs::write(&inside, with_stereo_sei(&std::fs::read(&raw).unwrap(), hevc)).unwrap();
        // どちらにもない・映像の中だけ・コンテナだけ
        let plain = |p: &Path, name: String| d.make(&format!("-framerate 10 -i {} -c copy", p.display()), &name);
        for (p, stereo) in [(plain(&raw, format!("no_{ext}.mp4")), false), (plain(&inside, format!("in_{ext}.mp4")), true), (boxed(&raw, &format!("box_{ext}.mkv")), true)] {
            let f = probe::picture_flags(&p, 0).unwrap();
            assert_eq!((f.stereo, f.stereo_twice, f.input_args(0)), (stereo, None, vec![]), "{}", p.display());
            let (pictures, error) = read(&p, &[]);
            assert_eq!((pictures.len(), error.as_str()), (320 * 160 * 3 / 2 * 10, ""), "{}", p.display());
        }
        both.push((boxed(&inside, &format!("both_{ext}.mkv")), (320, 160), 10));
    }
    // MPEG-2 のエンコーダーは、コンテナのものを映像の中にも書く
    let p = d.0.join("box_h264.mkv");
    both.push((d.make(&format!("-i {} -c:v mpeg2video -q:v 3", p.display()), "both_mpeg2.mkv"), (320, 160), 10));
    // オープン GOP の途中から始まる H.264 (x264 で作って切り出したもの): 最初の I のあとの 2 枚は、参照する絵がないので見せない
    let p = d.0.join("open_gop.mkv");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/open_gop_3d.mkv"), &p).unwrap();
    both.push((p, (96, 48), 36));
    for (p, (w, h), count) in both {
        let f = probe::picture_flags(&p, 0).unwrap();
        assert!(f.stereo && f.stereo_twice.is_some(), "{}: {f:?}", p.display());
        println!("{}: そのまま読むと {:?}", p.display(), read(&p, &[]).1);
        // アプリの中の読み込みは、そのままで読める (CPU・GPU のどの読み方でも。その PC で使えないものは CPU になる)。ffmpeg.exe でも同じ絵になる
        let (shown, error) = read(&p, &f.input_args(0));
        assert_eq!(error, "", "{}", p.display());
        for kinds in [&[][..], &[HwKind::Cuda], &[HwKind::D3d12], &[HwKind::Vulkan]] {
            let mut dec = video::VideoDecoder::open_kinds(&p, w, h, video::OutFormat::Yuv420p, false, kinds).unwrap();
            let mut mine = Vec::new();
            while let Some(f) = dec.next_frame().unwrap() {
                mine.extend_from_slice(&f.data);
            }
            assert_eq!(mine.len(), (w * h * 3 / 2) as usize * count, "{} {kinds:?}", p.display());
            // (MPEG-2 は、GPU では計算の丸めが少し違う)
            let far = mine.iter().zip(&shown).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / mine.len() as f64;
            assert!(far < if kinds.is_empty() { 1e-9 } else { 0.5 }, "{} {kinds:?}: 絵が違う {far}", p.display());
        }
        for b in [Backend::Cpu, Backend::Nvenc { gpu: 0, steps: 0 }] {
            let r = create_on(&ff, &p, &ProxySettings::default(), true, &b, &Default::default(), &mut |_| {}).unwrap();
            let Created::Made(px) = r else { panic!("{r:?}") };
            assert_eq!(probe::packet_sizes(&px, 0).unwrap().len(), count, "{} {b:?}", p.display());
        }
    }
}

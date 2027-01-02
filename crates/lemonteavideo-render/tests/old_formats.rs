//! 古い形式 (legacy の VP8・AVI・MPG と、custom の H.261〜H.263・WMV・VC-1・MPEG-4・Sorenson Video・MPEG-1・Cinepak) への書き出し: 形式・大きさ・
//! コマの数・映像と音声の時刻・色がそろうか。設定は「変換」と共通 (`lemonteavideo_media::codecs`)

use lemonteavideo_core::command::{Command, Editor};
use lemonteavideo_core::*;
use lemonteavideo_media::codecs::{Codec, CpuJob, Quality, untagged};
use lemonteavideo_media::cut::{self, StreamKind};
use lemonteavideo_media::formats::Combo;
use lemonteavideo_render::{ExportSpec, presets};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("ltv_old_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn v(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

fn ffmpeg(args: &[String]) -> std::process::Output {
    let mut c = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg());
    c.stdin(std::process::Stdio::null()).args(args).output().unwrap()
}

/// 上の 4 分の 3 は、左から 4 つの帯 (BT.709 の Y, U, V)。その下は、1 秒目に白くなる
const BANDS: [(f64, f64, f64); 4] = [(19.0, 130.0, 130.0), (24.0, 126.0, 131.0), (60.0, 140.0, 120.0), (180.0, 100.0, 140.0)];

/// HDR のタイムラインに置く帯 (PQ・HLG の信号として、暗い所から SDR の白の近くまで)
const HDR_BANDS: [(f64, f64, f64); 4] = [(60.0, 130.0, 126.0), (90.0, 124.0, 132.0), (115.0, 134.0, 124.0), (135.0, 122.0, 133.0)];

/// 帯の RGB の信号の値 (0〜1)
fn signal(b: (f64, f64, f64)) -> [f64; 3] {
    let (y, u, v) = ((b.0 - 16.0) / 219.0, (b.1 - 128.0) / 224.0, (b.2 - 128.0) / 224.0);
    let (r, b) = (y + 1.5748 * v, y + 1.8556 * u);
    [r, (y - 0.2126 * r - 0.0722 * b) / 0.7152, b].map(|x| x.clamp(0.0, 1.0))
}

/// 1280x720・60 fps・2 秒の素材。1 秒目に、白くなるのと同時に音が鳴る
fn material(dir: &Path, bands: &[(f64, f64, f64); 4]) -> PathBuf {
    let pick = |k: fn(&(f64, f64, f64)) -> f64, w: u32| format!("if(lt(X\\,{w})\\,{}\\,if(lt(X\\,{})\\,{}\\,if(lt(X\\,{})\\,{}\\,{})))", k(&bands[0]), w * 2, k(&bands[1]), w * 3, k(&bands[2]), k(&bands[3]));
    let out = dir.join("source.mkv");
    let mut a = v(&format!(
        "-v error -y -f lavfi -i nullsrc=s=1280x720:r=1:d=1,format=yuv420p,geq=lum={}:cb={}:cr={},loop=119:1:0,setpts=N/60/TB,fps=60,drawbox=y=540:h=180:c=black:t=fill,drawbox=y=540:h=180:c=white:t=fill:enable='gte(t,0.999)',setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709 -f lavfi -i aevalsrc='if(gte(t,1),0.5*sin(2*PI*1000*t),0)':d=2:s=48000 -t 2 -c:v ffv1 -c:a pcm_s16le",
        pick(|b| b.0, 320), pick(|b| b.1, 160), pick(|b| b.2, 160)
    ));
    a.push(out.to_string_lossy().into_owned());
    let o = ffmpeg(&a);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    out
}

/// 素材の映像と音声を置いたタイムライン
fn project(media: &Path, st: SequenceSettings) -> (Editor, String) {
    let mut ed = Editor::new(Project::new("t", st.clone()));
    let info = lemonteavideo_media::probe::probe(media).ok();
    let m = ed.apply(Command::AddMedia { path: media.to_string_lossy().into_owned(), info, proxy: None, fingerprint: None }).unwrap().created[0].clone();
    let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
    for kind in [TrackKind::Video, TrackKind::Audio] {
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind, name: "1".into() }).unwrap().created[0].clone();
        let source = ClipSource::Media { media_id: m.clone(), stream_index: None };
        ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(2), link: None }).unwrap();
    }
    (ed, s)
}

fn settings(fps: i64) -> SequenceSettings {
    SequenceSettings { width: 1280, height: 720, frame_rate: Rational::integer(fps), ..Default::default() }
}

fn spec(s: &str, out: &Path, args: Vec<String>) -> ExportSpec {
    ExportSpec {
        timeline_id: s.into(),
        output: out.into(),
        ffmpeg: lemonteavideo_media::builder::find_ffmpeg(),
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

/// `codec` を、標準の画質で作る引数
fn video(codec: Codec, ext: &str, size: (u32, u32), rate: i64) -> Vec<String> {
    CpuJob { codec, ext, size, rate: Rational::integer(rate), seconds: 2.0, cq: codec.quality(Quality::Standard), player: false, cap: None }.args(false).unwrap()
}

/// legacy の VP8・AVI・MPG の引数
fn legacy(c: Combo) -> Vec<String> {
    let p = presets::variant(presets::find("legacy").unwrap(), c);
    let (_, sound, extra) = presets::audio_options(p)[0];
    presets::build_with(p, presets::backends(p)[0], None, Some(sound), extra)
}

/// 1 フレームの帯の色の、`want` (0〜1) との差 (帯ごとの RGB)
fn colors(out: &Path, matrix: &str, (w, h): (usize, usize), want: [[f64; 3]; 4]) -> Vec<[f64; 3]> {
    let vf = format!("scale=in_color_matrix={matrix}:in_range=tv:flags=bicubic{},format=rgb24", lemonteavideo_media::codecs::EXACT);
    let mut a = v("-v error -i");
    a.push(out.to_string_lossy().into_owned());
    a.extend(["-frames:v".into(), "1".into(), "-vf".into(), vf, "-f".into(), "rawvideo".into(), "-".into()]);
    let c = ffmpeg(&a).stdout;
    want.iter()
        .enumerate()
        .map(|(k, want)| {
            let (mut sum, mut n) = ([0.0; 3], 0.0);
            for y in h * 3 / 8..h * 5 / 8 {
                for x in (w * (8 * k + 3) / 32)..(w * (8 * k + 5) / 32) {
                    (0..3).for_each(|j| sum[j] += c[(y * w + x) * 3 + j] as f64);
                    n += 1.0;
                }
            }
            [0, 1, 2].map(|j| sum[j] / n - want[j] * 255.0)
        })
        .collect()
}

struct Case {
    args: Vec<String>,
    ext: &'static str,
    size: Option<(u32, u32)>,
    fps: Option<i64>,
    /// できあがり: 形式・大きさ・1 秒のコマの数・音声
    codec: Codec,
    out: (u32, u32),
    rate: f64,
    sound: Option<&'static str>,
}

#[test]
fn exports_every_old_format() {
    let dir = Dir::new("all");
    let src = material(&dir.0, &BANDS);
    let (ed, s) = project(&src, settings(60));
    let aac = "-c:a aac -b:a 320k";
    let sd = (854, 480);
    let case = |args: Vec<String>, sound: &str, ext, size, fps, codec, out, rate, name| Case { args: [args, v(sound)].concat(), ext, size, fps, codec, out, rate, sound: name };
    let mut list = vec![
        case(legacy(Combo::Avi), "", "avi", Some(Combo::Avi.size(None, (1280, 720))), Some(30), Codec::Mpeg4, (720, 400), 30.0, Some("mp3")),
        case(legacy(Combo::Mpg), "", "mpg", Some(Combo::Mpg.size(None, (1280, 720))), Some(30), Codec::Mpeg1, (352, 198), 30.0, Some("mp2")),
        case(video(Codec::Wmv, "wmv", sd, 60), "-c:a wmav2 -b:a 320k", "wmv", Some(sd), None, Codec::Wmv, sd, 60.0, Some("wmav2")),
        case(video(Codec::H263, "avi", sd, 60), "-c:a libmp3lame -b:a 320k", "avi", Some(sd), None, Codec::H263, (852, 480), 60.0, Some("mp3")),
        case(video(Codec::H261, "mov", (352, 288), 30), aac, "mov", None, None, Codec::H261, (352, 288), 30.0, Some("aac")),
        case(video(Codec::H262, "mpg", sd, 60), "-c:a mp2 -b:a 384k -f vob", "mpg", Some(sd), None, Codec::H262, sd, 60.0, Some("mp2")),
        case(video(Codec::Mpeg1, "mpg", sd, 60), "-c:a libmp3lame -b:a 320k -f mpeg", "mpg", Some(sd), None, Codec::Mpeg1, sd, 60.0, Some("mp3")),
        // 大きさはタイムラインのまま (BT.709 のまま)
        case(video(Codec::Mpeg4, "mp4", (1280, 720), 60), aac, "mp4", None, None, Codec::Mpeg4, (1280, 720), 60.0, Some("aac")),
        case(video(Codec::Sorenson, "mov", (640, 360), 30), aac, "mov", Some((640, 360)), Some(30), Codec::Sorenson, (640, 360), 30.0, Some("aac")),
        case(video(Codec::Cinepak, "avi", (320, 180), 30), "-c:a pcm_s16le", "avi", Some((320, 180)), Some(30), Codec::Cinepak, (320, 180), 30.0, Some("pcm_s16le")),
        // 音声なし・大きさが決まった数の倍数でないとき
        case(video(Codec::Cinepak, "mov", (426, 240), 15), "-an", "mov", Some((426, 240)), Some(15), Codec::Cinepak, (424, 240), 15.0, None),
        // その形式にないコマの数 (15 は、同じコマをくり返して 30 に)
        case(video(Codec::H262, "mkv", sd, 30), "-c:a pcm_s16le", "mkv", Some(sd), Some(15), Codec::H262, sd, 30.0, Some("pcm_s16le")),
        // VP8 は、大きくても BT.601
        case(legacy(Combo::Vp8), "", "webm", None, None, Codec::Vp8, (1280, 720), 60.0, Some("vorbis")),
    ];
    if Codec::Vc1.available() {
        list.push(case(video(Codec::Vc1, "mkv", sd, 60), aac, "mkv", Some(sd), None, Codec::Vc1, sd, 60.0, Some("aac")));
        list.push(case(video(Codec::Vc1, "wmv", (1280, 720), 30), "-c:a wmav2 -b:a 320k", "wmv", None, Some(30), Codec::Vc1, (1280, 720), 30.0, Some("wmav2")));
    }
    let next = AtomicUsize::new(0);
    let one = |i: usize, c: &Case, gpu: Option<lemonteavideo_render::gpu::Gpu>| {
        let what = format!("{i} {} → {}{}", c.codec.label(), c.ext, if gpu.is_some() { " (GPU で合成)" } else { "" });
        let out = dir.0.join(format!("{i}{}.{}", if gpu.is_some() { "g" } else { "" }, c.ext));
        let on_gpu = gpu.is_some();
        let sp = ExportSpec { size: c.size, frame_rate: c.fps.map(Rational::integer), gpu, ..spec(&s, &out, c.args.clone()) };
        let (mut shown, t) = (Vec::new(), std::time::Instant::now());
        let r = lemonteavideo_render::export(&ed.project, &sp, |p| shown.extend((p.phase == "映像").then_some(p.frame))).unwrap_or_else(|e| panic!("{what}: {e:#}"));
        let took = t.elapsed().as_secs_f64();
        assert_eq!(r.gpu, on_gpu, "{what}: {}", r.compositor);
        let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
        let n = lemonteavideo_media::probe::packet_sizes(&out, o.stream_index as usize).unwrap().len() as f64;
        println!("{what}: {}x{} {:.2} fps {n} コマ {} ({:?}) {took:.1} 秒", o.width, o.height, o.frame_rate.as_f64(), o.codec, r.encoder_note);
        assert!(c.codec.is(&o.codec), "{what}: {}", o.codec);
        assert_eq!((o.width, o.height), c.out, "{what}");
        assert!(!o.vfr_suspected && (o.frame_rate.as_f64() - c.rate).abs() < 0.1 && (n - c.rate * 2.0).abs() <= 1.0, "{what}: {:?} {n} コマ", o.frame_rate);
        assert_eq!(cut::streams(&out).unwrap().iter().find(|s| s.kind == StreamKind::Audio).map(|s| s.codec.clone()).as_deref(), c.sound, "{what}");
        // 進み具合は戻らず、最後まで進む
        assert!(shown.windows(2).all(|w| w[1] >= w[0]) && shown.last().is_some_and(|f| *f as f64 >= c.rate.min(sp.frame_rate.map_or(60.0, |r| r.as_f64())) * 2.0 - 0.5), "{what}: {shown:?}");
        // 色: 暗い所も沈まない。色の印を書けないものは、再生するソフトが大きさから決める色
        let old = o.color_space.unwrap_or(untagged(o.width, o.height)) == ColorSpace::Bt601;
        assert_eq!(old, o.width <= 1024 || c.codec == Codec::Vp8, "{what}: {:?}", o.color_space);
        let off = colors(&out, if old { "bt601" } else { "bt709" }, (o.width as usize, o.height as usize), BANDS.map(signal));
        let mean = off.iter().flatten().sum::<f64>() / 12.0;
        println!("  平均のずれ {mean:+.2}、帯ごと {off:+.1?}");
        assert!(mean.abs() < 1.0 && off.iter().flatten().all(|x| x.abs() < 3.5), "{what}: {mean:+.2} {off:+.1?}");
        // 白くなる時刻と、鳴る時刻 (H.261 は、上下に黒い帯がある)
        let mut a = v("-hide_banner -i");
        a.push(out.to_string_lossy().into_owned());
        a.extend(v("-vf crop=iw:ih/20:0:ih*0.77,blackdetect=d=0.05:pix_th=0.5 -af silencedetect=n=-30dB:d=0.05 -f null -"));
        let log = String::from_utf8_lossy(&ffmpeg(&a).stderr).into_owned();
        let at = |k: &str| -> f64 { log.split(k).nth(1).and_then(|r| r.trim_start().split(|c: char| !(c.is_ascii_digit() || c == '.')).next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{what}: {k} がない\n{log}")) };
        let white = at("black_end:");
        // VC-1 は、FFmpeg で読むと 1 コマ遅れて見える
        let late = if c.codec == Codec::Vc1 { 1.0 / c.rate } else { 0.0 };
        assert!((white - late - 1.0).abs() < 0.07 && (c.ext != "avi" || (white - 1.0).abs() < 0.001), "{what}: 白 {white}");
        if c.sound.is_some() {
            let sound = at("silence_end:");
            println!("  白 {white:.3} 秒、音 {sound:.3} 秒");
            assert!((white - late - sound).abs() < 0.015, "{what}: 白 {white} 音 {sound}");
        }
    };
    std::thread::scope(|t| {
        for _ in 0..4 {
            t.spawn(|| while let Some((i, c)) = { let i = next.fetch_add(1, Ordering::Relaxed); list.get(i).map(|c| (i, c)) } {
                one(i, c, None);
            });
        }
    });
    // GPU で合成したとき: ffmpeg に任せるもの (AVI) と、受け取って作るもの (WMV)
    if let Ok(g) = lemonteavideo_render::gpu::Gpu::headless() {
        one(0, &list[0], Some(g.clone()));
        one(2, &list[2], Some(g));
    }
    // 途中のファイルが残っていない
    let left: Vec<String> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.contains("_work_")).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// HDR のタイムライン: 古い形式と legacy は SDR に。ほかは今までどおり HDR のまま。大きさ・5.1 の音声も、書ける範囲に
#[test]
fn makes_hdr_and_surround_fit() {
    let dir = Dir::new("hdr");
    let src = material(&dir.0, &HDR_BANDS);
    for (i, color) in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg, ColorSpace::Bt2020].into_iter().enumerate() {
        let st = SequenceSettings { color_space: color, bit_depth: BitDepth::Ten, chroma: Chroma::Yuv444, audio_layout: AudioLayout::L5_1, ..settings(30) };
        let (ed, s) = project(&src, st);
        let run = |name: &str, args: &str, sdr, eight: bool| {
            let out = dir.0.join(format!("{i}{name}"));
            let sp = ExportSpec { sdr, range: Some((0.0, 0.5)), chroma: eight.then_some(Chroma::Yuv420), bit_depth: eight.then_some(BitDepth::Eight), ..spec(&s, &out, v(args)) };
            let r = lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let info = lemonteavideo_media::probe::probe(&out).unwrap();
            println!("{color:?} {name}: {:?} {:?}", info.video.as_ref().map(|v| (v.width, v.height, v.pix_fmt.clone(), v.color_space)), r.encoder_note);
            (out, info.video.unwrap(), info.audio.first().map(|a| a.channels), r.encoder_note.unwrap_or_default())
        };
        // 動画の素材の値は、タイムラインの信号としてそのまま使われる。SDR にしたときの色を計算する
        use lemonteavideo_media::tone;
        let want = HDR_BANDS.map(signal).map(|c| match color {
            ColorSpace::Bt2020Pq => tone::hdr_to_sdr(lemonteavideo_media::still::Trc::Pq, c),
            ColorSpace::Bt2020Hlg => tone::hdr_to_sdr(lemonteavideo_media::still::Trc::Hlg, c),
            _ => tone::apply(&tone::primaries_matrix(lemonteavideo_media::still::Primaries::Bt2020, lemonteavideo_media::still::Primaries::Bt709), c.map(|v| v.powf(2.4))).map(|v| v.max(0.0).powf(1.0 / 2.4)),
        });
        // legacy の VP8: SDR の BT.601 に。5.1 の音声は、そのまま入る
        let (_, o, channels, _) = run("v.webm", "-c:v libvpx -crf 8 -b:v 200M -cpu-used 5 -c:a libvorbis -q:a 9", true, true);
        assert!(o.color_space == Some(ColorSpace::Bt601) && channels == Some(6), "{:?} {channels:?}", o.color_space);
        // legacy の MP4 (試験では、どの PC でも使えるエンコーダーで)
        let (out, o, ..) = run("a.mp4", &lemonteavideo_core::testsupport::args_here("-c:v libopenh264 -b:v 8M -c:a aac -b:a 320k"), true, true);
        assert_eq!((o.color_space, o.pix_fmt.as_str()), (Some(ColorSpace::Bt709), "yuv420p"));
        let off = colors(&out, "bt709", (1280, 720), want);
        println!("  legacy の色のずれ {off:+.1?}");
        assert!(off.iter().flatten().all(|x| x.abs() < 4.0), "{color:?}: {off:+.1?} {want:.2?}");
        // 動画サイト向けで、SDR のサイトに (動画の素材の色も変換する)
        use lemonteavideo_render::sites::{self, Options, Site};
        let out = dir.0.join(format!("{i}site.mov"));
        let r = sites::export(&ed.project, &spec(&s, &out, vec![]), &Options { site: Site::Niconico, ..Default::default() }, |_| {}).unwrap_or_else(|e| panic!("サイト: {e:#}"));
        let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
        assert_eq!((o.color_space, o.pix_fmt.as_str(), o.width), (Some(ColorSpace::Bt709), "yuv420p", 1280), "{}", r.summary());
        let off = colors(&out, "bt709", (1280, 720), want);
        println!("  動画サイト向けの色のずれ {off:+.1?}");
        assert!(off.iter().flatten().all(|x| x.abs() < 4.0), "{color:?}: {off:+.1?} {want:.2?}");
        // 古い形式
        let (out, o, channels, note) = run("b.avi", "-c:v mpeg4 -q:v 2 -tag:v XVID -c:a libmp3lame -b:a 320k", false, false);
        assert!(o.pix_fmt == "yuv420p" && channels == Some(2) && note.contains("4:4:4") && note.contains("10 bpc") && note.contains("MP3"), "{note}");
        let off = colors(&out, "bt709", (1280, 720), want);
        println!("  AVI の色のずれ {off:+.1?}");
        assert!(off.iter().flatten().all(|x| x.abs() < 4.0), "{color:?}: {off:+.1?} {want:.2?}");
        // legacy でなければ、タイムラインの色のまま
        let (_, o, channels, _) = run("c.mkv", "-c:v ffv1 -c:a pcm_s16le", false, false);
        assert_eq!((o.color_space, o.pix_fmt.as_str(), channels), (Some(color), "yuv444p10le", Some(6)));
    }
    // BT.601 のタイムライン: 動画サイト向けは BT.709 に直す (同じ色に見える)
    {
        use lemonteavideo_render::sites::{self, Options, Site};
        let (ed, s) = project(&src, SequenceSettings { color_space: ColorSpace::Bt601, ..settings(30) });
        let out = dir.0.join("sd.mov");
        sites::export(&ed.project, &spec(&s, &out, vec![]), &Options { site: Site::Niconico, ..Default::default() }, |_| {}).unwrap();
        assert_eq!(lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap().color_space, Some(ColorSpace::Bt709));
        let seen = |p: &Path, m: &str| colors(p, m, (1280, 720), [[0.0; 3]; 4]);
        let (a, b) = (seen(&src, "bt601"), seen(&out, "bt709"));
        assert!(a.iter().flatten().zip(b.iter().flatten()).all(|(x, y)| (x - y).abs() < 4.0), "{a:.1?} {b:.1?}");
    }
    // 形式の上限を超える大きさは、縮めて知らせる
    let st = SequenceSettings { width: 2560, height: 1440, ..settings(120) };
    let (ed, s) = project(&src, st);
    let out = dir.0.join("big.mpg");
    let sp = ExportSpec { range: Some((0.0, 0.3)), ..spec(&s, &out, v("-c:v mpeg2video -b:v 20M -maxrate 80M -bufsize 9781248 -bf 2 -g 30 -c:a mp2 -b:a 384k -f vob")) };
    let r = lemonteavideo_render::export(&ed.project, &sp, |_| {}).unwrap();
    let o = lemonteavideo_media::probe::probe(&out).unwrap().video.unwrap();
    assert!((o.width, o.height, o.frame_rate) == (1920, 1080, Rational::integer(60)) && r.encoder_note.as_deref().is_some_and(|n| n.contains("1920x1080") && n.contains("60 fps")), "{o:?} {:?}", r.encoder_note);
}

/// 途中で止める: すぐに終わり、書きかけのファイル・途中のフォルダを残さない
#[test]
fn stops_quickly() {
    let dir = Dir::new("stop");
    let src = material(&dir.0, &BANDS);
    let (ed, s) = project(&src, settings(60));
    for (name, args) in [("a.mov", video(Codec::Cinepak, "mov", (1280, 720), 60)), ("b.wmv", video(Codec::Wmv, "wmv", (1280, 720), 60))] {
        let out = dir.0.join(name);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let sp = ExportSpec { cancel: Some(cancel.clone()), ..spec(&s, &out, [args, v("-an")].concat()) };
        let c = cancel.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            c.store(true, Ordering::Relaxed);
            std::time::Instant::now()
        });
        let r = lemonteavideo_render::export(&ed.project, &sp, |_| {});
        let ended = std::time::Instant::now();
        let asked = stopper.join().unwrap();
        // 速い PC では、止める前に書き終わることもある
        if let Err(e) = r {
            println!("{name}: {:.2} 秒で止まった", ended.saturating_duration_since(asked).as_secs_f64());
            // GitHub の CI の仮想マシンは、ほかの試験と CPU を取り合ってとても遅いことがある
            let limit = if std::env::var_os("CI").is_some() { 60.0 } else { 5.0 };
            assert!(format!("{e:#}").contains("中止しました") && ended.saturating_duration_since(asked).as_secs_f64() < limit, "{e:#}");
            assert!(!out.exists());
        }
        let left = std::fs::read_dir(&dir.0).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("_work_")).count();
        assert_eq!(left, 0, "{name}");
    }
}

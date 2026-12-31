//! このアプリの中での詰め替え (`remux`) の試験:
//! - `copy`・`concat` (変換と、元から 1 回で書けない形式の切り出し・結合) は、ffmpeg.exe の `-c copy` と 1 バイトも違わないファイルを作ること
//! - `join` (高速編集の切り出し・結合) は、元のファイルと、範囲の中のコマ・音のサンプル・時刻まで同じこと
//!
//! 32K の映像は ffmpeg.exe では書けないので、普通の大きさの動画で比べる。

use lemonteavideo_media::cut::{self, CutInput};
use lemonteavideo_media::{builder, remux};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn ffmpeg(args: &[&str]) -> bool {
    let o = Command::new(builder::find_ffmpeg()).args(["-v", "error", "-y"]).args(args).output().expect("ffmpeg を起動できません");
    if !o.status.success() {
        eprintln!("ffmpeg {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
    o.status.success()
}

/// (ストリーム, 表示の時刻, 復号の時刻, 長さ, 大きさ, 印) の一覧
fn packets(p: &Path) -> Vec<(usize, Option<i64>, Option<i64>, i64, usize, bool)> {
    let mut i = ffmpeg_next::format::input(p).unwrap();
    i.packets().map(|(s, p)| (s.index(), p.pts(), p.dts(), p.duration(), p.size(), p.is_key())).collect()
}

/// 同じ切り出しを両方で行い、中身を比べる。違えば、違う所を返す
fn compare(inputs: &[CutInput], ext: &str, dir: &Path, bitexact: bool) -> Result<(), String> {
    let (mine, theirs) = (dir.join(format!("mine.{ext}")), dir.join(format!("theirs.{ext}")));
    let mut args = cut::multi_segment_args(inputs, &theirs);
    if bitexact {
        let at = args.len() - 1;
        args.splice(at..at, ["-fflags".into(), "+bitexact".into()]);
    }
    if !ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        return Err("ffmpeg.exe で作れない".into());
    }
    let list: Vec<remux::Input> = inputs.iter().map(|i| remux::Input { path: i.path.clone(), start: i.start, end: Some(i.end), zero: None }).collect();
    let order: Vec<(usize, usize)> = inputs.iter().enumerate().flat_map(|(n, i)| i.maps.iter().map(move |m| (n, *m))).collect();
    // 続けて書くのと、読むのと書くのを交互にするのの両方で
    for turns in [false, true] {
        remux::copy(&list, &order, &mine, remux::Options { make_zero: true, bitexact, turns: Some(turns), ..Default::default() }, &AtomicBool::new(false), &mut |_| {}).map_err(|e| e.to_string())?;
        same(&mine, &theirs).map_err(|e| format!("交互 {turns}: {e}"))?;
    }
    Ok(())
}

fn same(mine: &Path, theirs: &Path) -> Result<(), String> {
    let (a, b) = (std::fs::read(mine).unwrap(), std::fs::read(theirs).unwrap());
    if a == b {
        return Ok(());
    }
    let at = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    let (p, q) = (packets(mine), packets(theirs));
    let k = p.iter().zip(&q).position(|(x, y)| x != y);
    Err(format!("{at} バイト目から違う (大きさ {} と {})。パケット {} と {}、違う所 {k:?}: {:?} と {:?}", a.len(), b.len(), p.len(), q.len(), k.map(|k| p[k]), k.map(|k| q[k])))
}

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        // 調べるときは LTV_KEEP=1 で残す
        if std::env::var_os("LTV_KEEP").is_some() {
            return println!("残した: {}", self.0.display());
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tmp(name: &str) -> Tmp {
    let d = std::env::temp_dir().join(format!("ltv-remux-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Tmp(d)
}

/// いろいろな形式の素材を、いろいろな範囲で切り出す
#[test]
fn same_bytes_as_ffmpeg() {
    let t = tmp("bytes");
    let f = |n: &str| t.0.join(n);
    let video = ["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=6"];
    let audio = ["-f", "lavfi", "-i", "sine=r=48000:d=6"];
    let chapters = f("chapters.txt");
    std::fs::write(&chapters, ";FFMETADATA1\ntitle=題名\nartist=作った人\ncreation_time=2026-12-25T01:02:03Z\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=はじめ\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=6000\ntitle=つぎ\n").unwrap();
    let ch = chapters.to_string_lossy().into_owned();
    let meta = ["-i", ch.as_str(), "-map_metadata", "2"];
    // (名前, 映像の引数, 音声の引数, 出力の形式)
    let sources: Vec<(&str, Vec<&str>, Vec<&str>, &[&str])> = vec![
        ("b_frames.mkv", vec!["-c:v", "mpeg4", "-g", "15", "-bf", "2", "-sc_threshold", "1000000000"], vec!["-c:a", "pcm_s16le"], &["mkv", "mov"]),
        ("b_frames.mp4", vec!["-c:v", "mpeg4", "-g", "15", "-bf", "2", "-sc_threshold", "1000000000"], vec!["-c:a", "aac"], &["mkv", "mov", "mp4"]),
        ("no_b.mov", vec!["-c:v", "mpeg4", "-g", "15", "-r", "29.97"], vec!["-c:a", "pcm_s24le", "-ac", "2"], &["mkv", "mov"]),
        ("hevc.mov", vec!["-c:v", "hevc_nvenc", "-g", "30", "-tag:v", "hvc1"], vec!["-c:a", "aac", "-ac", "2"], &["mkv", "mov", "mp4"]),
        ("h264.mkv", vec!["-c:v", lemonteavideo_core::testsupport::encoder_here("libopenh264"), "-g", "30"], vec!["-c:a", "flac"], &["mkv", "mp4"]),
        ("nvenc_b.mp4", vec!["-c:v", "h264_nvenc", "-g", "30", "-bf", "3"], vec!["-c:a", "aac"], &["mkv", "mov", "mp4"]),
        ("nvenc_b.mkv", vec!["-c:v", "hevc_nvenc", "-g", "30", "-bf", "3", "-profile:v", "main10", "-pix_fmt", "p010le", "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc"], vec!["-c:a", "libopus"], &["mkv", "mp4"]),
        ("av1.mkv", vec!["-c:v", "libsvtav1", "-g", "30"], vec!["-c:a", "libopus"], &["mkv", "mp4"]),
        ("prores.mov", vec!["-c:v", "prores_ks", "-profile:v", "1", "-timecode", "01:00:00:00"], vec!["-c:a", "pcm_s16le"], &["mov", "mkv"]),
        ("vorbis.mkv", vec!["-c:v", "mpeg4"], vec!["-c:a", "libvorbis"], &["mkv"]),
        ("ffv1.mkv", vec!["-c:v", "ffv1", "-g", "1"], vec!["-c:a", "pcm_s24le"], &["mkv"]),
        ("mp3.mov", vec!["-c:v", "mjpeg"], vec!["-c:a", "libmp3lame"], &["mkv", "mov"]),
        ("alac.mov", vec!["-c:v", "mpeg4"], vec!["-c:a", "alac"], &["mov", "mp4"]),
        ("ac3.mkv", vec!["-c:v", "mpeg4"], vec!["-c:a", "ac3"], &["mkv", "mp4"]),
    ];
    let (mut done, mut bad) = (0, Vec::new());
    for (name, v, a, exts) in sources {
        let src = f(name);
        // 音声は 2 本 (言語・名前付き)
        let mut args: Vec<&str> = video.iter().chain(&audio).chain(&meta).copied().collect();
        args.extend(["-map", "0", "-map", "1", "-map", "1"]);
        args.extend(&v);
        args.extend(&a);
        args.extend(["-metadata:s:a:0", "language=jpn", "-metadata:s:a:1", "title=副音声", "-disposition:a:1", "0"]);
        let out = src.to_string_lossy().into_owned();
        args.push(&out);
        if !ffmpeg(&args) {
            eprintln!("{name}: この PC では作れないので飛ばす");
            continue;
        }
        assert!(remux::proven_input(&src), "{name}");
        let keys = cut::keyframes(&src).unwrap();
        let near = |x: f64| if keys.is_empty() { x } else { cut::keyframe_at_or_before(&keys, x) };
        for ext in exts {
            for (start, end) in [(0.0, 2.0), (near(1.2), 3.3), (near(4.0), 60.0)] {
                for maps in [vec![0, 1, 2], vec![2, 0], vec![0]] {
                    let input = CutInput { path: src.clone(), start, end, maps: maps.clone() };
                    // MKV は書くたびに番号が変わるので、番号を入れない書き方で
                    let r = compare(&[input], ext, &t.0, *ext == "mkv");
                    done += 1;
                    if let Err(e) = r {
                        bad.push(format!("{name} → {ext} {start:.3}〜{end} {maps:?}: {e}"));
                    }
                }
            }
        }
    }
    println!("{done} 通りのうち、違うもの {}", bad.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 別のファイルの音声を足す (高速編集の「トラックを足す」)
#[test]
fn same_bytes_with_other_files() {
    let t = tmp("inputs");
    let f = |n: &str| t.0.join(n);
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "sine=r=48000:d=8", "-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", "aac", &f("v.mp4").to_string_lossy()]));
    let mut bad = Vec::new();
    for (name, codec) in [("a.wav", "pcm_s16le"), ("a.flac", "flac"), ("a.m4a", "aac"), ("a.mka", "libopus")] {
        assert!(ffmpeg(&["-f", "lavfi", "-i", "sine=f=880:r=48000:d=9", "-ac", "2", "-c:a", codec, &f(name).to_string_lossy()]));
        for (start, end, shift) in [(0.0, 3.0, 0.0), (2.0, 5.5, 0.4), (4.0, 7.0, 1.7)] {
            let inputs = [
                CutInput { path: f("v.mp4"), start, end, maps: vec![0, 1] },
                CutInput { path: f(name), start: start + shift, end: end + shift, maps: vec![0] },
            ];
            for ext in ["mkv", "mov"] {
                if (ext, codec) != ("mov", "flac") && (ext, codec) != ("mov", "libopus") {
                    if let Err(e) = compare(&inputs, ext, &t.0, ext == "mkv") {
                        bad.push(format!("v.mp4 + {name} → {ext} {start}〜{end}: {e}"));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 字幕・タイムコード・カバー画像・添付のあるファイル
#[test]
fn same_bytes_with_other_streams() {
    let t = tmp("streams");
    let f = |n: &str| t.0.join(n).to_string_lossy().into_owned();
    std::fs::write(f("a.srt"), "1\n00:00:00,500 --> 00:00:01,800\nひとつめ\n\n2\n00:00:02,000 --> 00:00:04,500\nふたつめ\n\n3\n00:00:05,000 --> 00:00:05,900\nみっつめ\n").unwrap();
    let src = ["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=6", "-f", "lavfi", "-i", "sine=r=48000:d=6"];
    let srt = f("a.srt");
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=64x64:d=1", "-frames:v", "1", &f("cover.png")]));
    let cover = f("cover.png");
    let make = |args: &[&str]| assert!(ffmpeg(&src.iter().chain(args).copied().collect::<Vec<_>>()), "{args:?}");
    make(&["-i", &srt, "-map", "0", "-map", "1", "-map", "2", "-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", "aac", "-c:s", "srt", "-attach", &cover, "-metadata:s:t", "mimetype=image/png", &f("sub.mkv")]);
    make(&["-i", &srt, "-map", "0", "-map", "1", "-map", "2", "-c:v", "mpeg4", "-g", "15", "-c:a", "aac", "-c:s", "mov_text", &f("sub.mp4")]);
    make(&["-c:v", "mpeg4", "-g", "15", "-c:a", "pcm_s16le", "-timecode", "01:02:03:04", &f("tc.mov")]);
    make(&["-i", &cover, "-map", "0", "-map", "1", "-map", "2", "-c:v:0", "mpeg4", "-g", "15", "-c:a", "aac", "-c:v:1", "copy", "-disposition:v:1", "attached_pic", &f("cover.mp4")]);
    let mut bad = Vec::new();
    for (name, maps, exts) in [
        ("sub.mkv", vec![0, 1, 2], &["mkv"][..]),
        ("sub.mkv", vec![0, 1, 2, 3], &["mkv"]),
        ("sub.mkv", vec![2, 0], &["mkv"]),
        ("sub.mp4", vec![0, 1, 2], &["mp4", "mov"]),
        ("tc.mov", vec![0, 1, 2], &["mov"]),
        ("tc.mov", vec![0, 1], &["mov", "mkv"]),
        ("cover.mp4", vec![0, 1, 2], &["mp4"]),
    ] {
        for ext in exts {
            for (start, end) in [(0.0, 3.0), (1.5, 5.5)] {
                if let Err(e) = compare(&[CutInput { path: t.0.join(name), start, end, maps: maps.clone() }], ext, &t.0, *ext == "mkv") {
                    bad.push(format!("{name} {maps:?} → {ext} {start}〜{end}: {e}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 範囲を切らない詰め替え (変換) と、HEVC の印
#[test]
fn same_bytes_whole_file_with_tag() {
    let t = tmp("tag");
    let f = |n: &str| t.0.join(n);
    let s = |p: &Path| p.to_string_lossy().into_owned();
    if !ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=4", "-f", "lavfi", "-i", "sine=r=48000:d=4", "-c:v", "hevc_nvenc", "-bf", "2", "-c:a", "aac", &s(&f("a.mkv"))]) {
        eprintln!("HEVC を作れないので飛ばす");
        return;
    }
    for ext in ["mp4", "mov", "mkv"] {
        let (mine, theirs) = (f(&format!("mine.{ext}")), f(&format!("theirs.{ext}")));
        let mut args = vec!["-i".to_string(), s(&f("a.mkv")), "-map".into(), "0:1".into(), "-map".into(), "0:0".into(), "-c".into(), "copy".into()];
        let tags = if ext == "mkv" { vec![] } else { vec![(1, *b"hvc1")] };
        if ext != "mkv" {
            args.extend(["-tag:1".into(), "hvc1".into()]);
        }
        args.extend(["-fflags".into(), "+bitexact".into(), s(&theirs)]);
        assert!(ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>()));
        remux::copy(&[remux::Input { path: f("a.mkv"), ..Default::default() }], &[(0, 1), (0, 0)], &mine, remux::Options { tags, bitexact: true, ..Default::default() }, &AtomicBool::new(false), &mut |_| {}).unwrap();
        same(&mine, &theirs).unwrap_or_else(|e| panic!("{ext}: {e}"));
        assert_eq!(std::fs::read(&mine).unwrap().windows(4).any(|w| w == b"hvc1"), ext != "mkv");
    }
}

/// 切り出したものをつなぐ (高速編集の「1 つのファイルに結合」)
#[test]
fn same_bytes_when_joined() {
    let t = tmp("join");
    let f = |n: &str| t.0.join(n);
    let mut bad = Vec::new();
    for (name, v, a, exts) in [
        ("a.mp4", &["mpeg4", "-g", "15", "-bf", "2"][..], "aac", &["mp4", "mov", "mkv"][..]),
        ("b.mov", &["mpeg4", "-g", "15"], "pcm_s16le", &["mov", "mkv"]),
        ("c.mkv", &["mpeg4", "-g", "15", "-bf", "2"], "libopus", &["mkv"]),
        ("d.mkv", &["ffv1", "-g", "1"], "flac", &["mkv"]),
    ] {
        let src = f(name);
        let mut args = vec!["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "sine=r=48000:d=8", "-map", "0", "-map", "1", "-map", "1", "-c:a", a, "-metadata", "title=題名", "-metadata:s:a:0", "language=jpn", "-c:v"];
        args.extend(v);
        let out = src.to_string_lossy().into_owned();
        args.push(&out);
        assert!(ffmpeg(&args), "{name}");
        let keys = cut::keyframes(&src).unwrap();
        for ext in exts {
            let mut parts = Vec::new();
            for (k, (x, y)) in [(0.0, 1.3), (3.2, 4.9), (6.0, 60.0)].into_iter().enumerate() {
                let p = f(&format!("part{k}.{ext}"));
                let i = [CutInput { path: src.clone(), start: cut::keyframe_at_or_before(&keys, x), end: y, maps: vec![0, 1, 2] }];
                cut::copy_segment(&i, &p, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
                parts.push(p);
            }
            let (mine, theirs, list) = (f(&format!("mine.{ext}")), f(&format!("theirs.{ext}")), f("list.txt"));
            std::fs::write(&list, cut::concat_list(&parts)).unwrap();
            let mut args = cut::concat_args(&list, &theirs);
            let at = args.len() - 1;
            args.splice(at..at, ["-fflags".into(), "+bitexact".into()]);
            assert!(ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>()));
            let mut shown = Vec::new();
            remux::concat(&parts, &mine, remux::Options { bitexact: true, ..Default::default() }, &AtomicBool::new(false), &mut |p| shown.push(p)).unwrap();
            // 進み具合: 0 から 1 まで、途中も出て、ほとんど戻らない
            assert!(shown[0] < 0.1 && shown.last() == Some(&1.0) && (1..10).all(|k| shown.iter().any(|p| (p - k as f64 / 10.0).abs() < 0.06)), "{name} → {ext}: {shown:?}");
            assert!(shown.windows(2).all(|w| w[1] > w[0] - 0.05), "{name} → {ext}: {shown:?}");
            if let Err(e) = same(&mine, &theirs) {
                bad.push(format!("{name} → {ext}: {e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// パケット 1 つ (時刻は秒)
struct Pkt {
    pts: f64,
    len: f64,
    key: bool,
    data: Vec<u8>,
}

/// ファイル 1 つの中身
struct Loaded {
    /// ストリームごとのパケット (復号の順) と、1 サンプルのバイト数 (音声)・1 秒のサンプルの数かコマの数
    tracks: Vec<(Vec<Pkt>, usize, f64)>,
    /// いちばん早い時刻 (切り出しの 0 秒)
    start: f64,
    /// 復号した絵の要約 (表示の順)
    pictures: Vec<String>,
}

/// `look`: 復号もする
fn load(p: &Path, look: bool) -> Loaded {
    let mut i = ffmpeg_next::format::input(p).unwrap();
    let mut tracks: Vec<_> = i
        .streams()
        .map(|s| {
            // SAFETY: 開いた入力の項目を読み、表を引くだけ
            let (par, bits) = unsafe {
                let par = &*s.parameters().as_ptr();
                (par, ffmpeg_next::ffi::av_get_exact_bits_per_sample(par.codec_id))
            };
            (Vec::new(), bits as usize / 8 * par.ch_layout.nb_channels as usize, if par.sample_rate > 0 { par.sample_rate as f64 } else { f64::from(s.avg_frame_rate()) })
        })
        .collect();
    let tb: Vec<f64> = i.streams().map(|s| f64::from(s.time_base())).collect();
    let picture = i.streams().any(|s| s.parameters().medium() == ffmpeg_next::media::Type::Video);
    // SAFETY: 同じ
    let start = Some(unsafe { (*i.as_ptr()).start_time }).filter(|t| *t != ffmpeg_next::ffi::AV_NOPTS_VALUE).unwrap_or(0) as f64 / 1e6;
    // タイムコードのトラックは除く
    for (s, p) in i.packets().filter(|(s, _)| s.parameters().medium() != ffmpeg_next::media::Type::Data || s.parameters().id() != ffmpeg_next::codec::Id::None) {
        let k = s.index();
        tracks[k].0.push(Pkt { pts: p.pts().or(p.dts()).unwrap_or(0) as f64 * tb[k], len: p.duration() as f64 * tb[k], key: p.is_key(), data: p.data().unwrap_or(&[]).to_vec() });
    }
    let pictures = if look && picture {
        // 大きな映像は LTV_HWACCEL=cuda で速くなる
        let hw = std::env::var("LTV_HWACCEL").map_or(vec![], |h| vec!["-hwaccel".to_string(), h]);
        let o = Command::new(builder::find_ffmpeg()).args(["-v", "error"]).args(hw).arg("-i").arg(p).args(["-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framecrc", "-"]).output().unwrap();
        assert!(o.stderr.is_empty(), "{}: {}", p.display(), String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).lines().filter(|l| l.starts_with("0,")).map(|l| l.rsplit(',').next().unwrap().trim().to_string()).collect()
    } else {
        Vec::new()
    };
    Loaded { tracks, start, pictures }
}

/// 元から 1 回で書いたもの (範囲は 1 つでも、いくつでも) を、元のファイルと比べる。違えばその説明を、合っていれば、映像のつなぎ目ごとの、空いた長さ
/// (秒) を返す。
/// - 映像: 範囲の中のコマが全部入る、いちばん手前まで。キーフレームより前に表示されるコマは入らない。復号した絵が、元のそのコマと同じ
/// - 途中から切り出したら、映像は 0 秒から始まる (MKV では、長くて音声の 1 パケットだけ後から)。そのときの音声も、頭から入る。ファイルの頭からなら、
///   映像は元と同じ時刻から
/// - 範囲の中では、どのストリームも、元との時刻の差が同じ
/// - 音声: 映像の終わりまで入る。パケットは途切れずに続く (`loose` なら、1 パケットの長さまで空いてもよい)
/// - PCM の音声: 1 サンプルずつ同じ (出力の時刻の目の粗さの分だけ、ずれてよい)。元にない所は無音。つなぎ目では、前の範囲の音の残りから、1 回だけ替わる
fn check_join(one: &Path, pieces: &[Vec<CutInput>], files: &HashMap<PathBuf, Loaded>, loose: bool) -> Result<Vec<f64>, String> {
    let out = load(one, true);
    let mkv = one.extension().unwrap() == "mkv";
    // MKV の時刻は 1 ミリ秒刻み
    let tick = if mkv || loose { 0.0021 } else { 0.0003 };
    let (mut used, mut ends) = (vec![0; out.tracks.len()], vec![0.0; out.tracks.len()]);
    let (mut gaps, mut pictures) = (Vec::new(), Vec::new());
    // PCM のストリームごとの、前の範囲の元の音と、その頭の、出力の時刻 (サンプル)
    let mut before: HashMap<usize, (Vec<u8>, i64)> = HashMap::new();
    for (n, inputs) in pieces.iter().enumerate() {
        let v = &inputs[0];
        let src = &files[&v.path];
        let (t, _, fps) = &src.tracks[v.maps[0]];
        let (from, to) = (src.start + v.start, src.start + v.end);
        let key = (0..t.len()).filter(|k| t[*k].key).min_by(|a, b| (t[*a].pts - from).abs().total_cmp(&(t[*b].pts - from).abs())).unwrap();
        let first = t[key].pts;
        let (mut want, mut top): (Vec<&Pkt>, f64) = (Vec::new(), first);
        for p in t[key..].iter().filter(|p| p.pts >= first) {
            if !want.is_empty() && top + 1.0 / fps >= to - 0.001 && t.iter().filter(|q| q.pts >= first && q.pts <= top).count() == want.len() {
                break;
            }
            want.push(p);
            top = top.max(p.pts);
        }
        let got = &out.tracks[0].0[used[0]..];
        // HEVC の CRA は、つなぎ目では、印が BLA に変わる (NAL の種類 21 → 16)
        let unlinked = |a: &[u8], b: &[u8]| a.len() == b.len() && a.iter().zip(b).filter(|(a, b)| a != b).all(|(a, b)| (*a, *b) == (21 << 1, 16 << 1));
        let differs = want.iter().zip(got).enumerate().position(|(k, (a, b))| a.data != b.data && !(n > 0 && k == 0 && unlinked(&a.data, &b.data)));
        if got.len() < want.len() || differs.is_some() {
            return Err(format!("{n} 番目の範囲の映像: {} 枚のはずが、{differs:?} 枚目から違う (残り {} 枚)", want.len(), got.len()));
        }
        // 出力の時刻 - 元の時刻
        let by = got[0].pts - first;
        if let Some((a, b)) = want.iter().zip(got).find(|(a, b)| (b.pts - a.pts - by).abs() > tick) {
            return Err(format!("{n} 番目の範囲の映像の時刻が {:.3} ミリ秒ずれる", (b.pts - a.pts - by) * 1e3));
        }
        let (v0, v1) = (got[0].pts, top + by + 1.0 / fps);
        if n > 0 {
            gaps.push(v0 - ends[0]);
        } else if v.start > 0.0 {
            let most = if mkv { out.tracks.iter().skip(1).filter_map(|t| t.0.first()).map(|p| p.len).fold(0.0, f64::max) } else { 0.0 };
            if v0 < -tick || v0 > most + tick {
                return Err(format!("映像が {:.3} ミリ秒から始まる", v0 * 1e3));
            }
        } else if !mkv && (v0 - (first - src.start)).abs() > tick {
            return Err(format!("元の映像は {:.3} ミリ秒から、出力は {:.3} ミリ秒から始まる", (first - src.start) * 1e3, v0 * 1e3));
        }
        used[0] += want.len();
        ends[0] = v1;
        let shown = t.iter().filter(|q| q.pts < first).count();
        pictures.extend_from_slice(&src.pictures[shown..shown + want.len()]);

        let mut o = 0;
        for (k, i) in inputs.iter().enumerate() {
            let s = &files[&i.path];
            let by = by + from - (s.start + i.start);
            for m in i.maps.iter().skip((k == 0) as usize) {
                o += 1;
                let track = &s.tracks[*m];
                // 1 パケットの長さ (Vorbis では、いろいろ)
                let len = track.0.iter().map(|p| p.len).fold(0.0, f64::max);
                if track.1 > 0 {
                    // PCM: 1 サンプルずつ比べる
                    let (rate, bytes) = (track.2, track.1);
                    let whole = |t: &(Vec<Pkt>, usize, f64)| t.0.iter().flat_map(|p| p.data.iter().copied()).collect::<Vec<u8>>();
                    let sound = whole(track);
                    let zero = ((track.0[0].pts + by) * rate).round() as i64;
                    // 出力の時刻 `x` (サンプル) の、元の音 (ない所は無音)
                    let old = std::mem::replace(before.entry(o).or_default(), (sound, zero));
                    let at = |s: &(Vec<u8>, i64), x: i64| usize::try_from(x - s.1).ok().and_then(|k| s.0.get(k * bytes..(k + 1) * bytes)).map_or(vec![0; bytes], <[u8]>::to_vec);
                    let new = &before[&o];
                    let (lo, hi) = ((v0 * rate).round() as i64, (v1 * rate).round() as i64);
                    let slack = (tick * rate) as i64 + 1;
                    let mut last = None;
                    for p in &out.tracks[o].0[used[o]..] {
                        let x = (p.pts * rate).round() as i64;
                        if x >= hi - slack {
                            break;
                        }
                        used[o] += 1;
                        let count = (p.data.len() / bytes) as i64;
                        if let Some(l) = last.filter(|l: &i64| (l - x).abs() > slack) {
                            return Err(format!("{n} 番目の範囲の {o} 番の音声が、途中で {} サンプル空く", x - l));
                        }
                        last = Some(x + count);
                        let mine = |k: i64| p.data[k as usize * bytes..(k as usize + 1) * bytes].to_vec();
                        // 終わりまで元の音。MKV では、頭は、前の範囲の音の残りでもよい (映像のつなぎ目から 1 パケットまで)
                        let to = count.min(hi - x);
                        let from = (-slack..=slack).map(|d| (0..to).rev().find(|k| mine(*k) != at(new, x + k + d)).map_or(0, |k| k + 1)).min().unwrap();
                        let rest = if mkv { (len * rate) as i64 } else { 0 };
                        if x < lo - rest - slack && v.start > 0.0 {
                            return Err(format!("{n} 番目の範囲の {o} 番の音声が、映像より {} サンプル早く始まる", lo - x));
                        }
                        // MKV の時刻の丸めの分 (1 ミリ秒まで) は、つなぎ目に無音が入ることがある
                        let quiet = if loose { (0..from).rev().take(slack as usize).take_while(|k| mine(*k).iter().all(|b| *b == 0)).count() as i64 } else { 0 };
                        if from > 0 && (n == 0 || x + from > lo + rest + slack || !(-slack..=slack).any(|d| (0..from - quiet).all(|k| mine(k) == at(&old, x + k + d)))) {
                            return Err(format!("{n} 番目の範囲の {o} 番の音声が、頭から {} サンプル目 ({} のうち) で、元の映像に合う音と違う", x + from - lo, hi - lo));
                        }
                    }
                    // 元の音がある間は、映像の終わりまで続く
                    let until = hi.min(new.1 + (new.0.len() / bytes) as i64);
                    if last.unwrap_or(lo) < until - slack {
                        return Err(format!("{n} 番目の範囲の {o} 番の音声が、{} サンプル足りない", until - last.unwrap_or(lo)));
                    }
                    continue;
                }
                let got = &out.tracks[o].0[used[o]..];
                let Some(at) = got.first().and_then(|g| track.0.iter().position(|p| p.data == g.data && (g.pts - p.pts - by).abs() < tick)) else {
                    return Err(format!("{n} 番目の範囲の {o} 番の音声の頭が、元のどこのものか分からない"));
                };
                let mut count = 0;
                for (p, g) in track.0[at..].iter().zip(got) {
                    if p.data != g.data || (g.pts - p.pts - by).abs() > tick || p.pts + by > v1 + tick {
                        break;
                    }
                    count += 1;
                }
                // 映像の終わりまで
                let short = track.0.get(at + count).is_some_and(|p| p.pts + by < v1 - tick);
                if short || track.0[at + count - 1].pts + by > v1 + tick {
                    return Err(format!("{n} 番目の範囲の {o} 番の音声の終わりが {:.3}、映像の終わりが {v1:.3}", got[count - 1].pts + len));
                }
                if n == 0 && v.start > 0.0 && got[0].pts < v0 - len - tick {
                    return Err(format!("{o} 番の音声が、映像より {:.3} ミリ秒早く始まる", (v0 - got[0].pts) * 1e3));
                }
                if n == 0 && v.start > 0.0 && !loose && at > 0 && got[0].pts > v0 + tick {
                    return Err(format!("{o} 番の音声の頭が {:.3} ミリ秒足りない", (got[0].pts - v0) * 1e3));
                }
                let gap = got[0].pts - ends[o];
                if n > 0 && gap.abs() > if loose { len + tick } else if o == 1 { tick } else { len / 2.0 + tick } {
                    return Err(format!("{n} 番目の範囲の {o} 番の音声が、前の音声から {:.3} ミリ秒空く", gap * 1e3));
                }
                used[o] += count;
                ends[o] = got[count - 1].pts + len;
            }
        }
    }
    if (0..used.len()).any(|k| used[k] != out.tracks[k].0.len()) {
        return Err(format!("元にないパケット: 見つけた数 {used:?}、全部 {:?}", out.tracks.iter().map(|t| t.0.len()).collect::<Vec<_>>()));
    }
    if let Some(k) = (0..pictures.len()).find(|k| out.pictures.get(*k) != Some(&pictures[*k])) {
        return Err(format!("復号した絵が、{k} 枚目から違う (全部で {} 枚と {} 枚)", pictures.len(), out.pictures.len()));
    }
    Ok(gaps)
}

/// 元から 1 回で書いてみるもの 1 つ: 名前、範囲ごとの入力、拡張子、音声が PCM か
type Job = (String, Vec<Vec<CutInput>>, &'static str, bool);

/// `jobs` をどれも元から 1 回で書いて、元のファイルと比べる (`check_join`)。違うものの説明を返す
fn check_all(dir: &Path, files: &HashMap<PathBuf, Loaded>, jobs: &[Job]) -> Vec<String> {
    let one = |(what, pieces, ext, pcm): &Job| -> Result<Vec<f64>, String> {
        let out = dir.join(format!("one_{what}.{ext}"));
        let list: Vec<&[CutInput]> = pieces.iter().map(Vec::as_slice).collect();
        if !cut::joins_at_once(&list, &out) {
            return Err("1 回で書けない".into());
        }
        let mut shown = Vec::new();
        cut::join_at_once(&list, &out, None, &AtomicBool::new(false), &mut |p| shown.push(p)).map_err(|e| e.to_string())?;
        // 進み具合: ほとんど戻らずに 1 まで。長ければ、途中も出る
        let long = pieces.iter().map(|p| p[0].end - p[0].start).sum::<f64>() > 1.0;
        if shown.last() != Some(&1.0) || long && !(1..10).all(|k| shown.iter().any(|p| (p - k as f64 / 10.0).abs() < 0.07)) || !shown.windows(2).all(|w| w[1] > w[0] - 0.05) {
            return Err(format!("進み具合 {shown:?}"));
        }
        // MKV から読むと、キーフレームの前の音声のパケットは来ない
        let src = &pieces[0][0].path;
        let loose = ["mkv", "webm"].iter().any(|e| src.extension().unwrap() == *e);
        let gaps = check_join(&out, pieces, files, loose)?;
        // 映像のつなぎ目は、PCM なら空かない。ほかの音声なら、1 パケットまで
        let most = if *pcm && *ext != "mkv" { if loose { 0.0011 } else { 0.0003 } } else { files[src].tracks[1].0.iter().map(|p| p.len).fold(0.0, f64::max) + 0.0021 };
        if !gaps.iter().all(|g| (-0.0021..most).contains(g)) {
            return Err(format!("映像のつなぎ目が空く {gaps:.4?}"));
        }
        let _ = std::fs::remove_file(&out);
        Ok(gaps)
    };
    let next = AtomicUsize::new(0);
    let work = || {
        let mut bad = Vec::new();
        while let Some(j) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
            match one(j) {
                Ok(gaps) if gaps.is_empty() => println!("{} → {}: 正しい", j.0, j.2),
                Ok(gaps) => println!("{} → {}: 正しい。映像のつなぎ目 {:.1?} ミリ秒", j.0, j.2, gaps.iter().map(|g| g * 1e3).collect::<Vec<_>>()),
                Err(e) => bad.push(format!("{} → {}: {e}", j.0, j.2)),
            }
        }
        bad
    };
    std::thread::scope(|s| (0..6).map(|_| s.spawn(work)).collect::<Vec<_>>().into_iter().flat_map(|t| t.join().unwrap()).collect())
}

/// 素材を同時に作る。NVENC は同時に開ける数に限りがあって、ほかの試験も使うので、1 つずつ
fn make_all<T: Sync>(list: &[T], video: impl Fn(&T) -> String + Sync, make: impl Fn(&T) -> bool + Sync) -> Vec<bool> {
    static NVENC: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let one = |x: &T| {
        let _turn = video(x).contains("nvenc").then(|| NVENC.lock().unwrap_or_else(|e| e.into_inner()));
        make(x)
    };
    std::thread::scope(|s| list.iter().map(|x| s.spawn(|| one(x))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect())
}

/// `x` 秒 (の前のキーフレーム) から `y` 秒まで
fn range_of(path: &Path, x: f64, y: f64, maps: &[usize]) -> CutInput {
    let keys = cut::keyframes(path).unwrap();
    CutInput { path: path.to_path_buf(), start: cut::keyframe_at_or_before(&keys, x), end: y, maps: maps.to_vec() }
}

/// 元から 1 回で書く切り出しと結合: 元のファイルと比べて、範囲の端もつなぎ目も正しい。B フレーム・遅れて始まる音声・違うファイルどうし・途中で終わる
/// 別の音声でも
#[test]
fn joins_at_once() {
    let t = tmp("once");
    let f = |n: &str| t.0.join(n);
    let mut jobs: Vec<Job> = Vec::new();
    // 音は雑音: 似た所がないので、どこの音かが分かる
    let (pic, tone) = ("testsrc2=s=320x176:r=30:d=8", "anoisesrc=r=48000:d=8:a=0.3:seed=7");
    let pic60 = "testsrc2=s=320x176:r=60000/1001:d=8";
    let b2 = ["-c:v", "mpeg4", "-g", "15", "-bf", "2"];
    let sources: &[(&str, &str, &[&str], &[&str], &[&str])] = &[
        ("a.mp4", pic60, &[], &["-c:a", "aac"], &["mp4", "mov", "mkv"]),
        ("b.mov", pic, &[], &["-c:a", "pcm_s16le"], &["mov", "mkv"]),
        ("c.mkv", pic60, &[], &["-c:a", "libopus"], &["mkv", "mp4"]),
        ("late.mov", pic, &["-itsoffset", "0.21"], &["-c:a", "pcm_f32le"], &["mov", "mkv"]),
        ("hevc.mov", pic, &[], &["-c:v", "hevc_nvenc", "-bf", "3", "-c:a", "pcm_s24le"], &["mov", "mp4", "mkv"]),
        ("h264.mp4", pic, &[], &["-c:v", "h264_nvenc", "-c:a", "aac"], &["mp4", "mov", "mkv"]),
        ("e.mkv", pic, &[], &["-c:a", "flac"], &["mkv"]),
        ("f.mkv", "mandelbrot=s=320x176:r=30,trim=duration=6", &[], &["-t", "6", "-c:a", "flac"], &[]),
        // 開いた GOP の HEVC (カメラの録画など)。キーフレームの印が付くように、TS を通す
        ("cra.mp4", pic, &[], &["-c:v", "hevc_qsv", "-bf", "3", "-idr_interval", "100", "-c:a", "aac"], &["mp4", "mkv"]),
        ("crapcm.mov", pic, &[], &["-c:v", "hevc_qsv", "-bf", "3", "-idr_interval", "100", "-c:a", "aac"], &["mov"]),
        // タイムコードのトラックのある素材 (編集ソフトの書き出しなど)
        ("d.mov", "mandelbrot=s=320x176:r=30,trim=duration=6", &[], &["-t", "6", "-timecode", "01:00:00:00", "-c:a", "pcm_s16le"], &["mov", "mkv"]),
    ];
    let make = |name: &str, pic: &str, shift: &[&str], codec: &[&str]| {
        let through = name.starts_with("cra");
        let (last, ts) = (f(name).to_string_lossy().into_owned(), f(&format!("{name}.ts")).to_string_lossy().into_owned());
        let out = if through { ts.clone() } else { last.clone() };
        let args: Vec<&str> = ["-f", "lavfi", "-i", pic].into_iter().chain(shift.iter().copied()).chain(["-f", "lavfi", "-i", tone, "-map", "0", "-map", "1", "-map", "1", "-metadata", "title=題名"]).chain(b2).chain(codec.iter().copied()).chain([out.as_str()]).collect();
        ffmpeg(&args) && (!through || ffmpeg(&["-i", &ts, "-map", "0", "-c:v", "copy", "-tag:v", "hvc1", "-c:a", if name.ends_with("mov") { "pcm_s16le" } else { "aac" }, &last]))
    };
    let made = make_all(sources, |s| s.3.concat(), |(name, pic, shift, codec, _)| make(name, pic, shift, codec));
    assert!(ffmpeg(&["-f", "lavfi", "-i", "anoisesrc=r=48000:d=4:a=0.3:seed=9", "-c:a", "pcm_s16le", &f("extra.wav").to_string_lossy()]));
    let mut files: HashMap<PathBuf, Loaded> = sources.iter().zip(&made).filter(|(_, ok)| **ok).map(|(s, _)| (f(s.0), load(&f(s.0), true))).collect();
    files.insert(f("extra.wav"), load(&f("extra.wav"), false));
    let mut check = |what: &str, pieces: &[Vec<CutInput>], ext: &'static str, pcm: bool| jobs.push((what.to_string(), pieces.to_vec(), ext, pcm));
    let part = |name: &str, x: f64, y: f64, maps: &[usize]| range_of(&f(name), x, y, maps);
    let spans = [(0.0, 1.3), (2.2, 3.9), (4.5, 4.8), (5.0, 8.0)];
    for ((name, _, _, codec, exts), ok) in sources.iter().zip(&made) {
        if !ok {
            println!("{name}: 作れないので飛ばす");
            continue;
        }
        let end = if *name == "d.mov" { 6.0 } else { 8.0 };
        let pieces: Vec<Vec<CutInput>> = spans.iter().map(|&(x, y)| vec![part(name, x, f64::min(y, end), &[0, 1, 2])]).collect();
        let pcm = codec.last().is_some_and(|c| c.starts_with("pcm")) || *name == "crapcm.mov";
        for ext in *exts {
            check(name, &pieces, ext, pcm);
            // 1 区間だけ
            for (k, p) in pieces.iter().enumerate() {
                check(&format!("{name} の {k}"), std::slice::from_ref(p), ext, pcm);
            }
        }
        if name.starts_with("cra") {
            // コマの番号 (このエンコーダーでは 64 で一回り) を半分より多く飛ばす: 復号する側が、つなぎ目のあとのコマを、前のものより先に出さない
            let far: Vec<Vec<CutInput>> = [(0.0, 0.85), (2.5, 3.0), (5.0, 7.0)].iter().map(|&(x, y)| vec![part(name, x, y, &[0, 1, 2])]).collect();
            check(&format!("飛ばす_{name}"), &far, exts[0], pcm);
        }
        // 1 つ目の範囲も途中から
        for ext in exts.iter().take(1) {
            check(&format!("途中から_{name}"), &pieces[1..], ext, pcm);
        }
    }
    // 前後につないだ 2 つのファイルと、重ねた別の音声 (4 秒で終わる)。全部のままつなぐのも
    let extra = |x: f64, y: f64| CutInput { path: f("extra.wav"), start: x, end: y, maps: vec![0] };
    let two = vec![vec![part("b.mov", 1.0, 2.4, &[0, 1]), extra(1.0, 2.4)], vec![part("b.mov", 3.0, 5.0, &[0, 1]), extra(3.0, 5.0)], vec![part("d.mov", 2.0, 3.7, &[0, 1])]];
    let whole = |x: &str, y: &str| vec![vec![part(x, 0.0, 6.0, &[0, 1])], vec![part(y, 0.0, 8.0, &[0, 1])], vec![part(x, 0.0, 6.0, &[0, 1])]];
    for ext in ["mov", "mkv"] {
        check("別の音声", &two, ext, true);
        check("全部", &whole("d.mov", "b.mov"), ext, true);
        check("映像だけ", &spans.map(|(x, y)| vec![part("b.mov", x, y, &[0])]), ext, true);
    }
    check("全部 (FLAC)", &whole("f.mkv", "e.mkv"), "mkv", false);
    let bad = check_all(&t.0, &files, &jobs);
    assert!(bad.is_empty(), "{} 通りのうち {} つ:\n{}", jobs.len(), bad.len(), bad.join("\n"));

    // つなげないもの: 違う大きさ・違う形式・違う並び・確かめていない入れ物
    assert!(make("small.mov", "testsrc2=s=160x90:r=30:d=3", &[], &["-c:a", "pcm_s16le"]));
    let no = |a: CutInput, b: CutInput, out: &str| assert!(!cut::joins_at_once(&[&[a], &[b]], &f(out)), "つなげると言った: {out}");
    let b = || part("b.mov", 0.0, 1.0, &[0, 1]);
    no(b(), part("small.mov", 0.0, 1.0, &[0, 1]), "x.mov");
    no(b(), part("a.mp4", 0.0, 1.0, &[0, 1]), "x.mkv");
    no(b(), part("b.mov", 2.0, 3.0, &[1, 0]), "x.mov");
    no(part("b.mov", 2.0, 3.0, &[0]), b(), "x.mov");
    no(b(), b(), "x.wav");
    assert!(!cut::joins_at_once(&[&[b()]], &f("x.avi")) && !cut::joins_at_once(&[], &f("x.mov")));
    // 中止
    assert!(cut::join_at_once(&[&[b()], &[b()]], &f("x.mov"), None, &AtomicBool::new(true), &mut |_| {}).is_err());
}

/// いろいろな形式の素材を、1 区間だけと、つないで。映像と音声の形式で、書き手の決まりや、パケットの長さ・時刻の付き方が違う
#[test]
fn once_with_many_codecs() {
    let t = tmp("codecs");
    let f = |n: &str| t.0.join(n);
    let b2 = ["-c:v", "mpeg4", "-g", "15", "-bf", "2"];
    let sources: &[(&str, &[&str], &[&str], &[&'static str])] = &[
        ("h264b.mkv", &["-c:v", "h264_nvenc", "-g", "30", "-bf", "3"], &["-c:a", "pcm_s16le"], &["mov", "mkv"]),
        ("nvenc10.mkv", &["-c:v", "hevc_nvenc", "-g", "30", "-bf", "3", "-profile:v", "main10", "-pix_fmt", "p010le"], &["-c:a", "libopus"], &["mkv", "mp4"]),
        ("av1.mkv", &["-c:v", "libsvtav1", "-g", "30"], &["-c:a", "libopus"], &["mkv", "mp4"]),
        ("av1nv.mp4", &["-c:v", "av1_nvenc", "-g", "30", "-bf", "3"], &["-c:a", "aac"], &["mp4", "mkv"]),
        ("vp9.webm", &["-c:v", "libvpx-vp9", "-g", "30", "-deadline", "realtime", "-cpu-used", "8"], &["-c:a", "libopus"], &["mkv", "mp4"]),
        ("mpeg2.mkv", &["-c:v", "mpeg2video", "-g", "15", "-bf", "2"], &["-c:a", "mp2"], &["mkv", "mp4"]),
        ("prores.mov", &["-c:v", "prores_ks", "-profile:v", "1", "-timecode", "01:00:00:00"], &["-c:a", "pcm_s24le", "-ac", "6"], &["mov", "mkv"]),
        ("ffv1.mkv", &["-c:v", "ffv1", "-g", "1"], &["-c:a", "pcm_f32le"], &["mkv"]),
        ("vorbis.mkv", &b2, &["-c:a", "libvorbis"], &["mkv"]),
        ("mp3.mov", &["-c:v", "mjpeg"], &["-c:a", "libmp3lame"], &["mov", "mp4", "mkv"]),
        ("alac.mov", &b2, &["-c:a", "alac"], &["mov", "mp4"]),
        ("ac3.mkv", &b2, &["-c:a", "ac3"], &["mkv", "mp4"]),
        ("s16be.mov", &b2, &["-c:a", "pcm_s16be", "-ac", "1"], &["mov"]),
        ("aac51.mp4", &b2, &["-c:a", "aac", "-ac", "6"], &["mp4", "mkv"]),
        ("ntsc.mov", &["-c:v", "mpeg4", "-g", "15", "-bf", "2", "-r", "30000/1001"], &["-c:a", "pcm_s16le", "-ar", "44100"], &["mov", "mkv"]),
    ];
    let make = |name: &str, v: &[&str], a: &[&str]| {
        let out = f(name).to_string_lossy().into_owned();
        ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "anoisesrc=r=48000:d=8:a=0.3:seed=7", "-map", "0", "-map", "1", "-map", "1"].into_iter().chain(v.iter().copied()).chain(a.iter().copied()).chain([out.as_str()]).collect::<Vec<_>>())
    };
    let made = make_all(sources, |s| s.1.concat(), |(name, v, a, _)| make(name, v, a));
    let ok: Vec<_> = sources.iter().zip(&made).filter(|(s, ok)| **ok || { println!("{}: 作れないので飛ばす", s.0); false }).map(|(s, _)| s).collect();
    let files: HashMap<PathBuf, Loaded> = std::thread::scope(|s| ok.iter().map(|x| s.spawn(|| (f(x.0), load(&f(x.0), true)))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
    let mut jobs: Vec<Job> = Vec::new();
    for (name, _, a, exts) in ok {
        let pieces: Vec<Vec<CutInput>> = [(0.0, 1.3), (2.2, 3.9), (5.0, 8.0)].iter().map(|&(x, y)| vec![range_of(&f(name), x, y, &[0, 1, 2])]).collect();
        for ext in *exts {
            jobs.push((name.to_string(), pieces.clone(), ext, a[1].starts_with("pcm")));
            jobs.extend(pieces.iter().enumerate().map(|(k, p)| (format!("{name} の {k}"), vec![p.clone()], *ext, a[1].starts_with("pcm"))));
        }
    }
    let bad = check_all(&t.0, &files, &jobs);
    assert!(bad.is_empty(), "{} 通りのうち {} つ:\n{}", jobs.len(), bad.len(), bad.join("\n"));
}

/// ファイルの頭からなら、キーフレームより前に表示されるコマも、元のファイルのとおりに残す (前の GOP が要るものかどうかは、HEVC でなければ分からない)。
/// 音声だけなら、キーフレームや MKV のまとまりの頭ではなく、選んだ時刻から
#[test]
fn once_from_the_head_and_sound_only() {
    let t = tmp("head");
    let f = |n: &str| t.0.join(n);
    let s = |n: &str| f(n).to_string_lossy().into_owned();
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "anoisesrc=r=48000:d=8:a=0.3:seed=7", "-c:v", "mpeg2video", "-g", "15", "-bf", "2", "-c:a", "aac", &s("a.mov")]));
    // 途中から切り出したファイルの頭には、開いた GOP の、前の GOP が要るコマが残る
    assert!(ffmpeg(&["-ss", "2.63", "-i", &s("a.mov"), "-map", "0", "-c", "copy", &s("lead.mov")]) && ffmpeg(&["-i", &s("a.mov"), "-c", "copy", &s("a.mkv")]));
    let src = load(&f("lead.mov"), false);
    let v = &src.tracks[0].0;
    assert!(v[0].key && v[1..4].iter().any(|p| p.pts < v[0].pts), "頭に前のコマがない: {:?}", v[..4].iter().map(|p| p.pts).collect::<Vec<_>>());
    for ext in ["mkv", "mp4"] {
        let all = [CutInput { path: f("lead.mov"), start: 0.0, end: 60.0, maps: vec![0, 1] }];
        cut::join_at_once(&[&all], &f(&format!("whole.{ext}")), None, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let got = load(&f(&format!("whole.{ext}")), false);
        for k in 0..2 {
            let (a, b) = (&src.tracks[k].0, &got.tracks[k].0);
            assert!(a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.data == b.data && (a.pts - b.pts - (v[0].pts - got.tracks[0].0[0].pts)).abs() < 0.0021), "{ext}: ストリーム {k} が元と違う ({} と {})", a.len(), b.len());
        }
    }
    // 音声だけ (映像のないファイルも): 3.21 秒から 5.43 秒まで
    for (name, codec, maps, exts) in [("a.mkv", "", vec![1], &["mkv", "mp4"][..]), ("s.mka", "libopus", vec![0], &["mkv", "mp4"]), ("s.wav", "pcm_s16le", vec![0], &["mov", "mkv"]), ("s.m4a", "aac", vec![0], &["mp4", "mov", "mkv"])] {
        if !codec.is_empty() {
            assert!(ffmpeg(&["-f", "lavfi", "-i", "anoisesrc=r=48000:d=8:a=0.3:seed=7", "-c:a", codec, &s(name)]));
        }
        let src = load(&f(name), false);
        let track = &src.tracks[maps[0]].0;
        for ext in exts {
            let out = f(&format!("sound.{ext}"));
            let part = [CutInput { path: f(name), start: 3.21, end: 5.43, maps: maps.clone() }];
            assert!(cut::joins_at_once(&[&part], &out), "{name} → {ext}");
            cut::join_at_once(&[&part], &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
            let got = &load(&out, false).tracks[0].0;
            let (first, last) = (&got[0], got.last().unwrap());
            if codec.starts_with("pcm") {
                // MOV では、選んだ所を 1 サンプルずつ。MKV では、長くて 1 パケット (WAV を読むと 4096 サンプル) だけはみ出す
                let all = |t: &[Pkt]| t.iter().flat_map(|p| p.data.iter().copied()).collect::<Vec<u8>>();
                let (whole, part, slack) = (all(track), all(got), if *ext == "mov" { 0 } else { 8192 });
                let at = |s: f64| (s * 48000.0).round() as usize * 2;
                let x = (at(3.21) - slack..=at(3.21)).rev().find(|x| whole[*x..].starts_with(&part));
                assert!(x.is_some_and(|x| (x + part.len()).abs_diff(at(5.43)) <= slack), "{name} → {ext}: 元の {x:?} バイト目から {} バイト", part.len());
                continue;
            }
            let at = track.iter().position(|p| p.data == first.data).unwrap();
            let (from, len) = (track[at].pts - src.start, track[at].len);
            assert!(from <= 3.2121 && from + len >= 3.2079 && track[at..].iter().zip(got).all(|(a, b)| a.data == b.data), "{name} → {ext}: 頭が元の {from:.3} 秒");
            // MP4・MOV は、はみ出した分を鳴らさない印が付く (0 秒より前になる)
            let zero = if *ext == "mkv" { from } else { 3.21 };
            assert!((first.pts - (from - zero)).abs() < 0.0021, "{name} → {ext}: {:.4} 秒から始まる", first.pts);
            assert!((last.pts + last.len + zero - 5.43).abs() < len + 0.0021, "{name} → {ext}: 終わりが {:.3} 秒", last.pts + last.len + zero);
        }
    }
}

/// 映像つきのファイルを重ねて切り出す: 2 本目の映像は、別の所のキーフレームからになるが、時刻の関係は元のまま。MP4・MOV では、1 本目の映像は 0 秒から
#[test]
fn once_with_two_videos() {
    let t = tmp("two");
    let f = |n: &str| t.0.join(n);
    for (name, gop, seed) in [("a.mp4", "15", "3"), ("b.mov", "40", "4")] {
        let noise = format!("anoisesrc=r=48000:d=8:a=0.3:seed={seed}");
        assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", &noise, "-c:v", "mpeg4", "-g", gop, "-bf", "2", "-c:a", "aac", f(name).to_str().unwrap()]));
    }
    let main = range_of(&f("a.mp4"), 2.1, 4.0, &[0, 1]);
    let parts = [main.clone(), CutInput { path: f("b.mov"), ..main.clone() }];
    let src = [load(&f("a.mp4"), false), load(&f("b.mov"), false)];
    for ext in ["mp4", "mov", "mkv"] {
        let out = f(&format!("out.{ext}"));
        assert!(cut::joins_at_once(&[&parts], &out));
        cut::join_at_once(&[&parts], &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let got = load(&out, false);
        let by: Vec<f64> = (0..4).map(|o| {
            // 中ほどのパケットの、出力の時刻と、元の範囲の頭からの時刻
            let (from, p) = (&src[o / 2], &got.tracks[o].0[got.tracks[o].0.len() / 2]);
            p.pts - (from.tracks[o % 2].0.iter().find(|q| q.data == p.data).unwrap().pts - from.start - main.start)
        }).collect();
        println!("{ext}: 出力 − 元の範囲 {by:.4?} 秒、1 本目の映像の頭 {:.4}、2 本目 {:.4}", got.tracks[0].0[0].pts, got.tracks[2].0[0].pts);
        assert!(by.iter().all(|b| (b - by[0]).abs() < 0.0021), "{ext}: {by:.4?}");
        // 2 本目は、前のキーフレーム (0.6 秒ほど前) から
        let first = |o: usize| got.tracks[o].0[0].pts;
        assert!(first(0) - first(2) > 0.5 && (-0.001..0.024).contains(&if ext == "mkv" { first(2) } else { first(0) }), "{ext}: {:.4} と {:.4} 秒から", first(0), first(2));
        if ext != "mkv" {
            // 見えるのは、どちらも 0 秒から
            let o = Command::new(builder::find_ffmpeg()).args(["-v", "error", "-i"]).arg(&out).args(["-map", "0:v:1", "-fps_mode", "passthrough", "-f", "framecrc", "-"]).output().unwrap();
            let frames = String::from_utf8_lossy(&o.stdout).lines().filter(|l| l.starts_with("0,")).count();
            assert!((60..=62).contains(&frames), "{ext}: 2 本目の、見えるコマ {frames}");
        }
    }
}

/// タイムコードと章のある動画 (編集ソフトの書き出し・カメラの録画): 途中から切り出しても、頭に空白が付かず、章は範囲の中だけになり、タイムコードは最初に
/// 映るコマのものになる
#[test]
fn once_with_timecode_and_chapters() {
    let t = tmp("tc");
    let f = |n: &str| t.0.join(n);
    let ch = f("ch.txt");
    std::fs::write(&ch, ";FFMETADATA1\ntitle=題名\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=2500\ntitle=はじめ\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=2500\nEND=4000\ntitle=なか\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=4000\nEND=8000\ntitle=おわり\n").unwrap();
    // (名前, タイムコード, コマの数, 音声, 出力, 2 秒 (60 コマ目) から・0.5 秒 (15 コマ目) からのタイムコード)
    for (name, tc, rate, audio, exts, at60, at15) in [
        ("a.mov", "01:00:00:00", "30", "pcm_s16le", &["mov", "mkv"], "01:00:02:00", "01:00:00:15"),
        ("b.mp4", "00:00:58;28", "30000/1001", "aac", &["mp4", "mov"], "00:01:01;00", "00:00:59;13"),
        ("c.mkv", "23:59:59:00", "30", "libopus", &["mkv", "mp4"], "00:00:01:00", "23:59:59:15"),
    ] {
        let src = f(name);
        let pic = format!("testsrc2=s=320x176:r={rate}:d=8");
        assert!(ffmpeg(&["-f", "lavfi", "-i", &pic, "-f", "lavfi", "-i", "sine=r=48000:d=8", "-i", ch.to_str().unwrap(), "-map", "0", "-map", "1", "-map_metadata", "2", "-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", audio, "-timecode", tc, src.to_str().unwrap()]));
        // 画面の一覧にはタイムコードと章のトラックは出ない (書き手が作り直す)
        let kinds: Vec<_> = cut::streams(&src).unwrap().iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [cut::StreamKind::Video, cut::StreamKind::Audio], "{name}");
        let (one, two) = (range_of(&src, 2.1, 3.2, &[0, 1]), range_of(&src, 0.6, 1.0, &[0, 1]));
        for ext in exts {
            for (what, pieces, chapters, want) in [
                ("1 区間", vec![[one.clone()]], vec![("はじめ", 0.0, 0.5), ("なか", 0.5, 1.2)], at60),
                // 同じ章の続きは 1 つに
                ("結合", vec![[two.clone()], [one.clone()]], vec![("はじめ", 0.0, 1.0), ("なか", 1.0, 1.7)], at15),
                ("全部", vec![[range_of(&src, 0.0, 8.0, &[0, 1])]], vec![("はじめ", 0.0, 2.5), ("なか", 2.5, 4.0), ("おわり", 4.0, 8.0)], tc),
            ] {
                let out = f(&format!("out.{ext}"));
                let list: Vec<&[CutInput]> = pieces.iter().map(|p| &p[..]).collect();
                assert!(cut::joins_at_once(&list, &out), "{name} → {ext} {what}");
                cut::join_at_once(&list, &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
                let i = ffmpeg_next::format::input(&out).unwrap();
                let len = chapters.last().unwrap().2;
                for s in i.streams() {
                    let sec = |t: i64| t as f64 * f64::from(s.time_base());
                    let start = if s.start_time() == ffmpeg_next::ffi::AV_NOPTS_VALUE { 0.0 } else { sec(s.start_time()) };
                    assert!((-0.001..0.03).contains(&start) && s.duration().max(0) as f64 * f64::from(s.time_base()) < len + 0.1, "{name} → {ext} {what}: ストリーム {} が {start:.3} 秒から {:.3} 秒間", s.index(), sec(s.duration()));
                }
                let got: Vec<(String, f64, f64)> = i.chapters().map(|c| (c.metadata().get("title").unwrap_or("").to_string(), c.start() as f64 * f64::from(c.time_base()), c.end() as f64 * f64::from(c.time_base()))).collect();
                // 範囲ごとに、終わりの B フレームの復号に要る 1 コマと、音声の 1 パケットまで長くなる
                let most = 0.005 + 0.056 * pieces.len() as f64;
                assert!(got.len() == chapters.len() && got.iter().zip(&chapters).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < most && (a.2 - b.2).abs() < most), "{name} → {ext} {what}: 章 {got:.3?}");
                let tc = i.metadata().get("timecode").map(str::to_string).or_else(|| i.streams().find_map(|s| s.metadata().get("timecode").map(str::to_string)));
                assert_eq!(tc.as_deref(), Some(want), "{name} → {ext} {what}");
            }
        }
    }
}

/// 字幕が離れた所に並んだ MP4・カメラの記録などのデータ・カバー画像・添付ファイルも、1 回で書ける
#[test]
fn once_with_other_streams() {
    use ffmpeg_next as ff;
    let t = tmp("others");
    let f = |n: &str| t.0.join(n);
    let s = |n: &str| f(n).to_string_lossy().into_owned();
    std::fs::write(f("s.srt"), "1\n00:00:00,500 --> 00:00:01,000\nA\n\n2\n00:00:01,400 --> 00:00:02,300\nB\n\n3\n00:00:03,700 --> 00:00:03,900\nC\n\n4\n00:00:03,950 --> 00:00:05,000\nD\n\n5\n00:00:06,000 --> 00:00:07,000\nE\n").unwrap();
    std::fs::write(f("ch.txt"), ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=x\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=3500\ntitle=y\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=3500\nEND=8000\ntitle=z\n").unwrap();
    let av = ["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "sine=r=48000:d=8"];
    let codecs = ["-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", "aac"];
    let make = |more: &[&str]| assert!(ffmpeg(&av.iter().chain(more).copied().collect::<Vec<_>>()), "{more:?}");
    make(&[&["-i", &s("s.srt"), "-map", "0", "-map", "1", "-map", "2"][..], &codecs, &["-c:s", "mov_text", &s("near.mp4")]].concat());
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=64x64:d=1", "-frames:v", "1", &s("cover.png")]));
    make(&[&["-i", &s("cover.png"), "-map", "0", "-map", "1", "-map", "2"][..], &codecs, &["-c:v:1", "copy", "-disposition:v:1", "attached_pic", &s("cover.mp4")]].concat());
    make(&[&["-i", &s("s.srt"), "-map", "0", "-map", "1", "-map", "2"][..], &codecs, &["-c:s", "srt", "-attach", &s("cover.png"), "-metadata:s:t", "mimetype=font/ttf", &s("attached.mkv")]].concat());
    // 章の文字のトラックをわざと写すと、GoPro などの記録 (gpmd) の印のデータになる
    make(&[&["-i", &s("ch.txt"), "-map", "0", "-map", "1", "-map_chapters", "2"][..], &codecs, &[&s("ch.mp4")]].concat());
    assert!(ffmpeg(&["-i", &s("ch.mp4"), "-map", "0", "-map_chapters", "-1", "-c", "copy", &s("data.mp4")]));
    // 字幕を、映像と音声の全部より後ろに並べる
    {
        let (mut i, mut o) = (ff::format::input(&f("near.mp4")).unwrap(), ff::format::output(&f("far.mp4")).unwrap());
        for st in i.streams() {
            let mut n = o.add_stream(ff::encoder::find(ff::codec::Id::None)).unwrap();
            n.set_parameters(st.parameters());
        }
        o.write_header().unwrap();
        let all: Vec<_> = i.packets().map(|(st, p)| (st.index(), st.time_base(), p)).collect();
        for sub in [false, true] {
            for (k, tb, p) in all.iter().filter(|p| (p.0 == 2) == sub) {
                let mut p = p.clone();
                p.rescale_ts(*tb, o.stream(*k).unwrap().time_base());
                p.write(&mut o).unwrap();
            }
        }
        o.write_trailer().unwrap();
    }
    let text = |p: &Pkt| String::from_utf8_lossy(&p.data).chars().filter(|c| c.is_ascii_uppercase()).collect::<String>();
    for (name, maps, exts) in [("near.mp4", &[0, 1, 2][..], &["mp4", "mov"][..]), ("far.mp4", &[0, 1, 2], &["mp4"]), ("cover.mp4", &[0, 1, 2], &["mp4", "mkv"]), ("attached.mkv", &[0, 1, 2, 3], &["mkv"]), ("data.mp4", &[0, 1, 2], &["mp4"])] {
        assert_eq!(cut::streams(&f(name)).unwrap().iter().map(|s| s.index).collect::<Vec<_>>(), maps, "{name}");
        for ext in exts {
            let (a, b) = (range_of(&f(name), 2.0, 4.0, maps), range_of(&f(name), 0.0, 0.7, maps));
            for (what, pieces) in [("1 区間", vec![[a.clone()]]), ("結合", vec![[a.clone()], [b.clone()]])] {
                let out = f(&format!("out.{ext}"));
                let list: Vec<&[CutInput]> = pieces.iter().map(|p| &p[..]).collect();
                assert!(cut::joins_at_once(&list, &out), "{name} → {ext} {what}");
                cut::join_at_once(&list, &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
                let got = load(&out, false);
                assert_eq!(got.tracks.len(), maps.len(), "{name} → {ext} {what}");
                // 範囲ごとに、終わりの B フレームの復号に要る 1 コマまで長くなる
                let frames = 60 + 21 * (pieces.len() - 1);
                assert!((frames..=frames + pieces.len()).contains(&got.tracks[0].0.len()), "{name} → {ext} {what}: コマの数 {}", got.tracks[0].0.len());
                // MKV に PNG を入れると、書き手が復号の順の時刻を使う書き方になり、全体が B フレームの分だけ後ろにずれる
                let most = if (name, *ext) == ("cover.mp4", "mkv") { 0.11 } else { 0.022 };
                assert!((-0.001..most).contains(&got.tracks[0].0[0].pts), "{name} → {ext} {what}: 映像が {:.3} 秒から", got.tracks[0].0[0].pts);
                let third: Vec<(String, f64, f64)> = got.tracks[2].0.iter().map(|p| (text(p), p.pts, p.pts + p.len)).filter(|p| name == "data.mp4" || !p.0.is_empty()).collect();
                let slip = 0.005 + 0.056 * pieces.len() as f64;
                let near = |want: &[(&str, f64, f64)]| assert!(third.len() == want.len() && third.iter().zip(want).all(|(g, w)| g.0 == w.0 && (g.1 - w.1).abs() < slip && (g.2 - w.2).abs() < slip), "{name} → {ext} {what}: {third:.3?}");
                match name {
                    // MKV では、頭出しをした所より前に始まった字幕 (B) は読めない
                    "attached.mkv" => near(&[("C", 1.7, 1.9), ("D", 1.95, 2.0), ("A", 2.5, 2.7)][..if pieces.len() > 1 { 3 } else { 2 }]),
                    "cover.mp4" => assert_eq!(got.tracks[2].0.len(), 1, "{ext} {what}: カバー画像は 1 枚"),
                    // このデータは 1.5 秒から始まるので、2 つ目の範囲にはない
                    "data.mp4" => near(&[("", 0.0, 1.5), ("", 1.5, 2.0)]),
                    _ => near(&[("B", 0.0, 0.3), ("C", 1.7, 1.9), ("D", 1.95, 2.0), ("A", 2.5, 2.7)][..if pieces.len() > 1 { 4 } else { 3 }]),
                }
            }
        }
    }
}

/// 映像と音声の長さが大きく違うファイルを全部つなぐ: 音声は 1 サンプルも減らず、映像との関係も変わらない
#[test]
fn joins_uneven_files() {
    let t = tmp("uneven");
    let f = |n: &str| t.0.join(n);
    // (名前, 映像の前に付ける引数, 2 つ目のファイルが始まる時刻)。音声だけ 1 秒長い / 映像だけ 1.5 秒遅れて始まり、0.5 秒長い
    for (name, shift, second) in [("long", &[][..], 3.0), ("late", &["-itsoffset", "1.5"], 3.5)] {
        let src = f(&format!("{name}.mov"));
        let args: Vec<&str> = shift.iter().copied().chain(["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=2", "-f", "lavfi", "-i", "anoisesrc=r=48000:d=3:a=0.3:seed=5", "-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", "pcm_s16le"]).chain([src.to_str().unwrap()]).collect();
        assert!(ffmpeg(&args));
        let all = [CutInput { path: src.clone(), start: 0.0, end: second, maps: vec![0, 1] }];
        for ext in ["mov", "mkv"] {
            let out = f(&format!("{name}_joined.{ext}"));
            assert!(cut::joins_at_once(&[&all, &all], &out));
            cut::join_at_once(&[&all, &all], &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
            let (a, b) = (load(&src, true), load(&out, true));
            let (v, w) = (&a.tracks[0].0, &b.tracks[0].0);
            assert_eq!((v.len() * 2, [&a.pictures[..], &a.pictures[..]].concat()), (w.len(), b.pictures.clone()), "{name} {ext}: コマが減った");
            for (k, p) in w.iter().enumerate() {
                let want = v[k % v.len()].pts + if k < v.len() { 0.0 } else { second };
                assert!((p.pts - want).abs() < 0.0221, "{name} {ext}: {k} 枚目が {:.3} 秒 ({want:.3} 秒のはず)", p.pts);
            }
            // 音声: どのパケットも、その時刻の、元の音
            let sound = a.tracks[1].0.iter().flat_map(|p| p.data.iter().copied()).collect::<Vec<u8>>();
            let (mut heard, by) = (0, w[v.len()].pts - v[0].pts);
            for p in &b.tracks[1].0 {
                let part = if p.pts < by - 0.001 { 0.0 } else { by };
                let x = ((p.pts - part) * 48000.0).round() as i64;
                if x * 2 >= sound.len() as i64 {
                    assert!(p.data.iter().all(|b| *b == 0), "{name} {ext}: {:.3} 秒は無音のはず", p.pts);
                    continue;
                }
                heard += p.data.len();
                assert!((-60..=60).any(|d| sound.get((x + d).max(0) as usize * 2..).is_some_and(|s| s.starts_with(&p.data))), "{name} {ext}: {:.3} 秒の音が違う", p.pts);
            }
            assert_eq!(heard, sound.len() * 2, "{name} {ext}: 音声が減った");
        }
    }
}

/// 区間ごとのファイル `parts` をつないだもので、区間ごとに、音声 (1 本目の PCM) が映像よりどれだけ早くなったか (ミリ秒)
fn sound_shift(joined: &Path, parts: &[PathBuf]) -> Vec<f64> {
    let out = load(joined, false);
    let (sound, bytes, rate) = &out.tracks[1];
    let all: Vec<u8> = sound.iter().flat_map(|p| p.data.iter().copied()).collect();
    let mut from = 0;
    parts.iter().map(|part| {
        let part = load(part, false);
        let (video, first) = (&part.tracks[0].0[0], &part.tracks[1].0[0]);
        let v = out.tracks[0].0.iter().find(|p| p.data == video.data).unwrap().pts;
        // 無音で始まることがあるので、長めに照らし合わせる
        let want: Vec<u8> = part.tracks[1].0.iter().flat_map(|p| p.data.iter().copied()).take(24000 * bytes).collect();
        if want.iter().all(|b| *b == want[0]) {
            return f64::NAN; // 無音では分からない
        }
        from += (from..all.len() / bytes).find(|x| all[x * bytes..].starts_with(&want)).expect("音が見つからない") - from;
        (v - (sound[0].pts + from as f64 / rate) - (video.pts - first.pts)) * 1e3
    }).collect()
}

/// 範囲の端にかかる字幕は、範囲の中だけに切る
#[test]
fn joins_subtitles() {
    let t = tmp("subs");
    let f = |n: &str| t.0.join(n);
    std::fs::write(f("s.srt"), "1\n00:00:00,500 --> 00:00:01,000\nA\n\n2\n00:00:01,100 --> 00:00:02,000\nB\n\n3\n00:00:02,100 --> 00:00:03,500\nC\n\n4\n00:00:03,600 --> 00:00:03,900\nD\n\n5\n00:00:04,500 --> 00:00:05,000\nE\n").unwrap();
    for (ext, codec) in [("mkv", "srt"), ("mp4", "mov_text")] {
        let (src, out) = (f(&format!("a.{ext}")), f(&format!("joined.{ext}")));
        assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=6", "-f", "lavfi", "-i", "sine=r=48000:d=6", "-i", f("s.srt").to_str().unwrap(), "-map", "0", "-map", "1", "-map", "2", "-c:v", "mpeg4", "-g", "15", "-c:a", "aac", "-c:s", codec, src.to_str().unwrap()]));
        let part = |start: f64, end: f64| [CutInput { path: src.clone(), start, end, maps: vec![0, 1, 2] }];
        let (a, b) = (part(0.0, 1.3), part(3.0, 4.0));
        cut::join_at_once(&[&a, &b], &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
        // 字幕の文字と、出る時刻・消える時刻 (MP4 は、何も出ない間も空の字幕が入る)
        let text = |p: &Pkt| String::from_utf8_lossy(&p.data).chars().filter(|c| c.is_ascii_uppercase()).collect::<String>();
        let shown: Vec<(String, f64, f64)> = load(&out, false).tracks[2].0.iter().filter(|p| !text(p).is_empty()).map(|p| (text(p), p.pts, p.pts + p.len)).collect();
        let mut want = vec![("A", 0.5, 1.0), ("B", 1.1, 1.3), ("C", 1.3, 1.8), ("D", 1.9, 2.2)];
        if ext == "mkv" {
            want.remove(2); // MKV では、頭出しをした所より前に始まった字幕は読めない (ffmpeg.exe の切り出しも同じ)
        }
        assert!(shown.len() == want.len() && shown.iter().zip(want).all(|(s, w)| s.0 == w.0 && (s.1 - w.1).abs() < 0.04 && (s.2 - w.2).abs() < 0.04), "{ext}: {shown:.3?}");
    }
}

/// 1 回でつなげない形式で、区間ごとのファイルを作ってからつなぐとき: MOV・MP4 の PCM も、つなぎ目で映像とずれていかない (ffmpeg.exe はずれる)
#[test]
fn files_join_in_sync() {
    let t = tmp("files");
    let f = |n: &str| t.0.join(n);
    let src = f("a.mov");
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x176:r=30:d=8", "-f", "lavfi", "-i", "anoisesrc=r=48000:d=8:a=0.3:seed=5", "-c:v", "mpeg4", "-g", "15", "-bf", "2", "-c:a", "pcm_s16le", "-timecode", "01:00:00:00", src.to_str().unwrap()]));
    let keys = cut::keyframes(&src).unwrap();
    let go = AtomicBool::new(false);
    let parts: Vec<PathBuf> = [(0.0, 1.3), (2.1, 3.4), (4.2, 5.5), (6.0, 7.7)].iter().enumerate().map(|(k, (x, y))| {
        let p = f(&format!("part{k}.mov"));
        cut::copy_segment(&[CutInput { path: src.clone(), start: cut::keyframe_at_or_before(&keys, *x), end: *y, maps: vec![0, 1] }], &p, None, &go, &mut |_| {}).unwrap();
        p
    }).collect();
    let (mine, theirs, list) = (f("mine.mov"), f("theirs.mov"), f("list.txt"));
    assert!(cut::join_in_app(&parts, &mine));
    cut::join_files(&parts, &mine, None, &go, &mut |_| {}).unwrap();
    std::fs::write(&list, cut::concat_list(&parts)).unwrap();
    assert!(ffmpeg(&cut::concat_args(&list, &theirs).iter().map(String::as_str).collect::<Vec<_>>()));
    let (mine, theirs) = (sound_shift(&mine, &parts), sound_shift(&theirs, &parts));
    println!("映像と音声のずれ (ミリ秒): {mine:.1?}。ffmpeg.exe は {theirs:.1?}");
    assert!(mine.iter().all(|g| g.abs() < 0.2), "{mine:.1?}");
}

/// 実素材 (`LTV_REMUX_FILES`。`;` 区切り) の `LTV_REMUX_RANGE` を切り出し、その中の 4 つの範囲を、つないだものと 1 つずつのもので、`joins_at_once` と
/// 同じことを確かめる。元のファイルからじかに切り出しても、同じものになることも
#[test]
#[ignore]
fn joins_real_files() {
    let range = cut::parse_range(&std::env::var("LTV_REMUX_RANGE").unwrap_or("5-11".into())).unwrap();
    let go = AtomicBool::new(false);
    let mut bad = Vec::new();
    for from in std::env::var("LTV_REMUX_FILES").expect("LTV_REMUX_FILES を指定する").split(';').map(PathBuf::from) {
        let t = tmp("realjoin");
        let ext = from.extension().unwrap().to_string_lossy().to_lowercase();
        let f = |n: &str| t.0.join(format!("{n}.{ext}"));
        let streams = cut::streams(&from).unwrap();
        let maps: Vec<usize> = streams.iter().filter(|s| matches!(s.kind, cut::StreamKind::Video | cut::StreamKind::Audio)).map(|s| s.index).collect();
        let keys = cut::keyframes(&from).unwrap();
        let src = f("source");
        cut::copy_segment(&[CutInput { path: from.clone(), start: cut::keyframe_at_or_before(&keys, range.start), end: range.end, maps }], &src, None, &go, &mut |_| {}).unwrap();
        let files = HashMap::from([(src.clone(), load(&src, true))]);
        let keys = cut::keyframes(&src).unwrap();
        let len = range.end - range.start;
        // タイムコードのある素材では、切り出したファイルに、タイムコードのトラックが付く
        let all: Vec<usize> = cut::streams(&src).unwrap().iter().filter(|s| matches!(s.kind, cut::StreamKind::Video | cut::StreamKind::Audio)).map(|s| s.index).collect();
        let pieces: Vec<Vec<CutInput>> = [(0.0, 0.13), (0.3, 0.45), (0.55, 0.7), (0.8, 0.96)].map(|(x, y)| vec![CutInput { path: src.clone(), start: cut::keyframe_at_or_before(&keys, x * len), end: y * len, maps: all.clone() }]).to_vec();
        let out = f("joined");
        let try_one = |what: &str, pieces: &[Vec<CutInput>], bad: &mut Vec<String>| {
            let list: Vec<&[CutInput]> = pieces.iter().map(Vec::as_slice).collect();
            let r = if cut::joins_at_once(&list, &out) {
                cut::join_at_once(&list, &out, None, &go, &mut |_| {}).unwrap();
                check_join(&out, pieces, &files, ext == "mkv")
            } else {
                Err("1 回で書けない".into())
            };
            if let Err(e) = &r {
                bad.push(format!("{} {what}: {e}", from.display()));
            }
            r.map(|g| g.iter().map(|g| g * 1e3).collect::<Vec<_>>())
        };
        let joined = try_one("結合", &pieces, &mut bad);
        let each: Vec<bool> = pieces.iter().enumerate().map(|(k, p)| try_one(&format!("{k} 番目だけ"), std::slice::from_ref(p), &mut bad).is_ok()).collect();
        // 元の大きなファイルから: 同じキーフレームから、同じ長さ
        let direct = || -> Result<(), String> {
            let (whole, small) = (f("direct"), f("small"));
            let keys = cut::keyframes(&from).unwrap();
            let start = cut::keyframe_at_or_before(&keys, range.start + 0.5 * len);
            let maps: Vec<usize> = streams.iter().filter(|s| matches!(s.kind, cut::StreamKind::Video | cut::StreamKind::Audio)).map(|s| s.index).collect();
            cut::join_at_once(&[&[CutInput { path: from.clone(), start, end: start + 1.234, maps }]], &whole, None, &go, &mut |_| {}).unwrap();
            let a = load(&whole, false);
            let s = &files[&src];
            // 動きのない録画では、中身の同じキーフレームがいくつもあるので、時刻の近いもの
            let near = start - cut::keyframe_at_or_before(&keys, range.start);
            let at = s.tracks[all[0]].0.iter().filter(|p| p.data == a.tracks[0].0[0].data).map(|p| p.pts - s.start).min_by(|a, b| (a - near).abs().total_cmp(&(b - near).abs())).ok_or("同じキーフレームがない")?;
            cut::join_at_once(&[&[CutInput { path: src.clone(), start: at, end: at + 1.234, maps: all.clone() }]], &small, None, &go, &mut |_| {}).unwrap();
            let b = load(&small, false);
            for (k, (a, b)) in a.tracks.iter().zip(&b.tracks).enumerate() {
                let whole = |t: &[Pkt]| t.iter().flat_map(|p| p.data.iter().copied()).collect::<Vec<u8>>();
                let (x, y) = (whole(&a.0), whole(&b.0));
                let first = |t: &[Pkt]| t.first().map_or(0.0, |p| p.pts);
                // PCM は、時刻の丸めで 1 サンプルずれることがある
                let n = x.len().min(y.len()).saturating_sub(4 * a.1);
                let near = a.1 > 0 && (0..=4).any(|d| x[..n] == y[d * a.1..][..n] || y[..n] == x[d * a.1..][..n]);
                if x != y && !near || (first(&a.0) - first(&b.0)).abs() > 0.0021 {
                    return Err(format!("ストリーム {k}: {} と {} パケット、{} と {} バイト、頭 {:.4} と {:.4} 秒", a.0.len(), b.0.len(), x.len(), y.len(), first(&a.0), first(&b.0)));
                }
            }
            Ok(())
        };
        let direct = direct();
        if let Err(e) = &direct {
            bad.push(format!("{} 元のファイルから: {e}", from.display()));
        }
        println!("{}: 結合 {joined:.2?} / 1 つずつ {each:?} / 元のファイルから {direct:?}", from.display());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 実際のファイルで比べる (`LTV_REMUX_FILES` に `;` で区切って並べる。普段は流さない)。頭・途中・終わりの 2 秒 (`LTV_REMUX_SECONDS`) ずつ。
/// `LTV_REMUX_RANGE` (開始-終わりの秒) があれば、そこだけ
#[test]
#[ignore]
fn same_bytes_real_files() {
    let t = tmp("real");
    let secs: f64 = std::env::var("LTV_REMUX_SECONDS").map_or(2.0, |v| v.parse().unwrap());
    let only = std::env::var("LTV_REMUX_RANGE").ok().map(|r| cut::parse_range(&r).unwrap());
    let (mut bad, mut n) = (Vec::new(), 0);
    for f in std::env::var("LTV_REMUX_FILES").expect("LTV_REMUX_FILES を指定する").split(';').map(PathBuf::from) {
        let (Ok(info), Ok(streams)) = (lemonteavideo_media::probe::probe(&f), cut::streams(&f)) else {
            println!("読めない: {}", f.display());
            continue;
        };
        let maps: Vec<usize> = streams.iter().filter(|s| matches!(s.kind, cut::StreamKind::Video | cut::StreamKind::Audio)).map(|s| s.index).collect();
        let keys = cut::keyframes(&f).unwrap_or_default();
        let at = |x: f64| if keys.is_empty() { x } else { cut::keyframe_at_or_before(&keys, x) };
        let len = info.duration.as_f64();
        let kinds: Vec<(cut::StreamKind, &str)> = streams.iter().filter(|s| maps.contains(&s.index)).map(|s| (s.kind, s.codec.as_str())).collect();
        print!("{} ({len:.0} 秒、{:?}):", f.file_name().unwrap().to_string_lossy(), kinds.iter().map(|k| k.1).collect::<Vec<_>>());
        for ext in ["mov", "mp4", "mkv"] {
            if cut::container_check(ext, &kinds).is_err() {
                continue;
            }
            let mut r = Vec::new();
            let spots = match &only {
                Some(s) => vec![(at(s.start), s.end)],
                None => [0.0, at(len * 0.4), at((len - secs).max(0.0))].map(|s| (s, (s + secs).min(len))).to_vec(),
            };
            for (start, end) in spots {
                let x = compare(&[CutInput { path: f.clone(), start, end, maps: maps.clone() }], ext, &t.0, ext == "mkv");
                n += 1;
                r.push(x.is_ok());
                if let Err(e) = x {
                    bad.push(format!("{} → {ext} {start:.3}: {e}", f.display()));
                }
            }
            print!(" {ext} {r:?}");
        }
        println!();
    }
    println!("{n} 通りのうち、違うもの {}", bad.len());
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// 速さを ffmpeg.exe と比べる (普段は流さない。リリース版で)。`LTV_REMUX_FILES` の順に、`LTV_REMUX_RANGE` (開始-終わりの秒) を `LTV_REMUX_DIR` に書いて消す。
/// `LTV_REMUX_WAYS`: app (このアプリの中)・exe (ffmpeg.exe) を、ファイルの順に。join-app・join-exe は、`+` で区切ったファイルをつなぐ。
/// `LTV_REMUX_ONLY=audio` なら音声だけを写す (速さは、元のファイルの読んだ範囲の大きさで)
#[test]
#[ignore]
fn remux_speed() {
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} を指定する"));
    let dir = PathBuf::from(var("LTV_REMUX_DIR"));
    let ext = std::env::var("LTV_REMUX_EXT").unwrap_or("mov".into());
    for (way, f) in var("LTV_REMUX_WAYS").split(',').zip(var("LTV_REMUX_FILES").split(';').cycle()) {
        if let Some(way) = way.strip_prefix("join-") {
            let parts: Vec<PathBuf> = f.split('+').map(PathBuf::from).collect();
            let (out, list) = (dir.join(format!("ltv_speed_test.{ext}")), std::env::temp_dir().join(format!("ltv-speed-{}.txt", std::process::id())));
            std::fs::write(&list, cut::concat_list(&parts)).unwrap();
            let t = std::time::Instant::now();
            if way == "app" {
                remux::concat(&parts, &out, Default::default(), &AtomicBool::new(false), &mut |_| {}).unwrap();
            } else {
                assert!(ffmpeg(&cut::concat_args(&list, &out).iter().map(String::as_str).collect::<Vec<_>>()));
                std::fs::File::options().write(true).open(&out).unwrap().sync_all().unwrap();
            }
            let (s, mb) = (t.elapsed().as_secs_f64(), std::fs::metadata(&out).unwrap().len() as f64 / 1048576.0);
            println!("つなぐ {way} {:6.1} MB/s ({mb:.0} MB、{s:.1} 秒)", mb / s);
            std::fs::remove_file(&out).unwrap();
            std::fs::remove_file(&list).unwrap();
            continue;
        }
        if way == "once" || way.starts_with("twice") {
            // ファイル|範囲|範囲…: 元から 1 回で結合する / 区間ごとのファイルを作ってからつなぐ (twice-exe は ffmpeg.exe で)
            let mut f = f.split('|');
            let path = PathBuf::from(f.next().unwrap());
            let (keys, out) = (cut::keyframes(&path).unwrap(), dir.join(format!("ltv_speed_test.{ext}")));
            let maps: Vec<usize> = cut::streams(&path).unwrap().iter().filter(|s| matches!(s.kind, cut::StreamKind::Video | cut::StreamKind::Audio)).map(|s| s.index).collect();
            let pieces: Vec<[CutInput; 1]> = f.map(|r| cut::parse_range(r).unwrap()).map(|r| [CutInput { path: path.clone(), start: cut::keyframe_at_or_before(&keys, r.start), end: r.end, maps: maps.clone() }]).collect();
            let go = AtomicBool::new(false);
            let t = std::time::Instant::now();
            if way == "once" {
                cut::join_at_once(&pieces.iter().map(|p| &p[..]).collect::<Vec<_>>(), &out, None, &go, &mut |_| {}).unwrap();
            } else {
                let parts: Vec<PathBuf> = (0..pieces.len()).map(|k| dir.join(format!("ltv_speed_part{k}.{ext}"))).collect();
                if way == "twice" {
                    pieces.iter().zip(&parts).for_each(|(p, o)| cut::copy_segment(p, o, None, &go, &mut |_| {}).unwrap());
                    cut::join_files(&parts, &out, None, &go, &mut |_| {}).unwrap();
                } else {
                    let run = |args: Vec<String>| assert!(ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>()));
                    pieces.iter().zip(&parts).for_each(|(p, o)| run(cut::multi_segment_args(p, o)));
                    let list = dir.join("ltv_speed_list.txt");
                    std::fs::write(&list, cut::concat_list(&parts)).unwrap();
                    run(cut::concat_args(&list, &out));
                    std::fs::File::options().write(true).open(&out).unwrap().sync_all().unwrap();
                    std::fs::remove_file(&list).unwrap();
                }
                parts.iter().for_each(|p| std::fs::remove_file(p).unwrap());
            }
            let (s, mb) = (t.elapsed().as_secs_f64(), std::fs::metadata(&out).unwrap().len() as f64 / 1048576.0);
            println!("結合 {way} {:6.1} MB/s ({mb:.0} MB、{s:.1} 秒)", mb / s);
            std::fs::remove_file(&out).unwrap();
            continue;
        }
        let (path, range) = f.split_once('|').map_or((f, None), |(p, r)| (p, Some(r.to_string())));
        let seg = cut::parse_range(&range.unwrap_or_else(|| var("LTV_REMUX_RANGE"))).unwrap();
        let path = PathBuf::from(path);
        let start = cut::keyframe_at_or_before(&cut::keyframes(&path).unwrap(), seg.start);
        let audio = std::env::var("LTV_REMUX_ONLY").is_ok_and(|o| o == "audio");
        let info = (std::fs::metadata(&path).unwrap().len() as f64, lemonteavideo_media::probe::probe(&path).unwrap().duration.as_f64());
        let maps = cut::streams(&path).unwrap().iter().filter(|s| !audio || s.kind == cut::StreamKind::Audio).map(|s| s.index).collect();
        let input = [CutInput { maps, path, start, end: seg.end }];
        let out = dir.join(format!("ltv_speed_test.{ext}"));
        let t = std::time::Instant::now();
        let mut copied = t;
        if way == "app" {
            let on = &mut |f: f64| {
                if f < 1.0 {
                    copied = std::time::Instant::now();
                }
            };
            cut::copy_segment(&input, &out, None, &AtomicBool::new(false), on).unwrap();
            println!("写し終えてから、ディスクまで書き終えるのを待った時間 {:.1} 秒", copied.elapsed().as_secs_f64());
        } else {
            assert!(ffmpeg(&cut::multi_segment_args(&input, &out).iter().map(String::as_str).collect::<Vec<_>>()));
            std::fs::File::options().write(true).open(&out).unwrap().sync_all().unwrap();
        }
        let made = if audio { info.0 * (seg.end.min(info.1) - start) / info.1 } else { std::fs::metadata(&out).unwrap().len() as f64 };
        let (s, mb) = (t.elapsed().as_secs_f64(), made / 1048576.0);
        println!("{way} {:6.1} MB/s ({mb:.0} MB、{s:.1} 秒)", mb / s);
        std::fs::remove_file(&out).unwrap();
    }
}

/// 途中や終わりに読めない所があれば (ドライブが外れた・不良セクターなど)、そこまでの短いファイルを、できたことにしない
#[cfg(windows)]
#[test]
fn fails_when_unreadable() {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFile(h: *mut std::ffi::c_void, low: u32, high: u32, len: u32, len_high: u32) -> i32;
    }
    let t = tmp("unreadable");
    let go = AtomicBool::new(false);
    for ext in ["mov", "mkv"] {
        let parts = [0, 1].map(|k| t.0.join(format!("p{k}.{ext}")));
        for p in &parts {
            assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=6", "-f", "lavfi", "-i", "sine=r=48000:d=6", "-c:v", "mpeg4", "-q:v", "1", "-c:a", "pcm_s16le", &p.to_string_lossy()]));
        }
        let out = t.0.join(format!("out.{ext}"));
        let part = [CutInput { path: parts[1].clone(), start: 0.0, end: 60.0, maps: vec![0, 1] }];
        let both = || (cut::copy_segment(&part, &out, None, &go, &mut |_| {}).map_err(|e| e.to_string()), remux::concat(&parts, &out, Default::default(), &go, &mut |_| {}).map_err(|e| e.to_string()));
        assert_eq!(both(), (Ok(()), Ok(())));
        let (at, size) = {
            let mut i = ffmpeg_next::format::input(&parts[1]).unwrap();
            i.packets().map(|(_, p)| (p.position() as u64, p.size() as u64)).max().unwrap()
        };
        for (what, from) in [("途中", at / 2), ("最後のパケット", at + size / 2)] {
            // ほかのハンドルから 1 KB を読めなくする
            let f = std::fs::File::options().read(true).write(true).open(&parts[1]).unwrap();
            // SAFETY: 開いているファイルの範囲に鍵をかけるだけ (閉じると外れる)
            assert!(unsafe { LockFile(f.as_raw_handle() as _, from as u32, 0, 1024.min(size as u32 / 4).max(1), 0) } != 0);
            let (a, b) = both();
            println!("{ext} {what}: 切り出し {a:?} / 結合 {b:?}");
            assert!(a.is_err() && b.is_err(), "{ext} {what}: {a:?} {b:?}");
        }
        assert_eq!(both(), (Ok(()), Ok(())), "鍵を外せば、また読める");
    }
}

#[test]
fn stops_when_asked() {
    let t = tmp("stop");
    let src = t.0.join("a.mkv");
    assert!(ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=160x90:d=2", "-c:v", "mpeg4", &src.to_string_lossy()]));
    assert!(remux::big_video(&src).is_none(), "普通の大きさは、大きすぎる映像ではない");
    let part = [CutInput { path: src, start: 0.0, end: 4.0, maps: vec![0] }];
    assert!(cut::copy_segment(&part, &t.0.join("x.mkv"), None, &AtomicBool::new(true), &mut |_| {}).is_err());
}

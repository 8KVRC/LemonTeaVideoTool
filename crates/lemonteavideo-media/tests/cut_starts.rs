//! 無劣化の切り出しが、画面に出す「実際の開始」のキーフレームちょうどから始まり、コマが抜けないこと（2026-12-28 の点検で見つかったもの）。
//! 絵にコマの番号を焼き込んで、できたファイルのコマの番号を読む

use lemonteavideo_media::cut::{self, CutInput};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

const FPS: f64 = 30.0;

fn ff(name: &str) -> PathBuf {
    lemonteavideo_media::builder::find_ffmpeg().with_file_name(name)
}

/// 映像のコマの番号を順に（上半分に下 4 ビット、下半分に上のビットを、明るさで）。`only_keys` ならキーフレームだけ
fn numbers(p: &Path, only_keys: bool) -> Vec<u32> {
    let o = Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE)).args(["-v", "error"]).args(["-skip_frame", if only_keys { "nokey" } else { "default" }, "-i"]).arg(p).args(["-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "extractplanes=y,scale=64:64:flags=area", "-f", "rawvideo", "-"]).output().unwrap();
    let mean = |r: &[u8]| r.iter().map(|&b| b as f64).sum::<f64>() / r.len() as f64;
    o.stdout
        .as_chunks::<4096>()
        .0
        .iter()
        .map(|f| {
            // 境目と縁は、圧縮でにじむので使わない
            let (lo, hi) = (mean(&f[64 * 8..64 * 24]), mean(&f[64 * 40..64 * 56]));
            ((lo - 16.0) / 14.0).round() as u32 + ((hi - 16.0) / 10.0).round() as u32 * 16
        })
        .collect()
}

/// AVI どうしの結合: 12 区間をつないでも、圧縮していない音声は映像と同じ長さ (つなぎ目ごとの差が積み重ならない)
#[test]
fn joined_avi_stays_in_sync() {
    if !ff(lemonteavideo_media::ffmpeg_exe::EXE).exists() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv_join_avi_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("a.avi");
    let run = |a: &[String]| {
        let r = Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE)).args(a).output().unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    };
    let v = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
    run(&[v("-v error -y -f lavfi -i testsrc2=s=160x120:r=30:d=20 -f lavfi -i sine=440:r=48000:d=20 -c:v mjpeg -c:a pcm_s16le"), vec![src.to_string_lossy().into_owned()]].concat());
    let parts: Vec<PathBuf> = (0..12)
        .map(|i| {
            let p = dir.join(format!("p{i}.avi"));
            run(&cut::multi_segment_args(&[CutInput { path: src.clone(), start: i as f64 * 1.5 + 0.1, end: i as f64 * 1.5 + 1.0, maps: vec![0, 1] }], &p));
            p
        })
        .collect();
    let (list, out) = (dir.join("l.txt"), dir.join("out.avi"));
    std::fs::write(&list, cut::concat_list(&parts)).unwrap();
    run(&cut::concat_args(&list, &out));
    let raw = |map: &str, more: &[&str]| Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE)).args(["-v", "error", "-i"]).arg(&out).args(["-map", map]).args(more).arg("-").output().unwrap().stdout.len();
    let frames = raw("0:v", &["-vf", "scale=8:8,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo"]) / 64;
    let sound = raw("0:a", &["-f", "s16le", "-ac", "1"]) as f64 / 2.0 / 48000.0;
    assert!((frames as f64 / 30.0 - sound).abs() < 0.06, "映像 {} 秒、音声 {sound} 秒", frames as f64 / 30.0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// カバー画像の付いた音声は、映像のない音声と同じに、選んだ所からちょうど始まる
#[test]
fn covers_do_not_move_the_start_of_a_sound() {
    if !ff(lemonteavideo_media::ffmpeg_exe::EXE).exists() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv_cut_cover_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut tried = 0;
    for (name, enc) in [("a.mp3", "-c:a libmp3lame -id3v2_version 3"), ("a.m4a", "-c:a aac"), ("a.flac", "-c:a flac")] {
        let src = dir.join(name);
        let ok = Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE))
            .args("-v error -y -f lavfi -i sine=440:r=48000:d=12 -f lavfi -i color=red:s=64x64:d=0.04 -map 0:a -map 1:v -frames:v 1 -c:v mjpeg -disposition:v attached_pic".split(' '))
            .args(enc.split(' '))
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        if !ok || lemonteavideo_media::probe::probe(&src).is_ok_and(|i| i.video.is_some()) {
            eprintln!("{name}: カバー付きで作れないので飛ばす");
            continue;
        }
        tried += 1;
        let kfs = cut::keyframes(&src).unwrap_or_default();
        assert!(!cut::unsure(&src, &kfs), "{name}");
        assert_eq!([0.0, 4.3, 9.9].map(|t| cut::real_start(&src, &kfs, t)), [0.0, 4.3, 9.9], "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(tried > 0);
}

#[test]
fn cuts_start_on_the_shown_keyframe() {
    if !ff(lemonteavideo_media::ffmpeg_exe::EXE).exists() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ltv_cut_starts_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pic = "geq=lum='if(lt(Y,H/2),16+14*mod(N,16),16+10*floor(N/16))':cb=128:cr=128,format=yuv420p";
    let list: [(&str, &str); 10] = [
        ("b.flv", "-c:v h264_nvenc -bf 2 -g 75 -b:v 3M -c:a aac"),
        ("b.avi", "-c:v mpeg4 -bf 2 -g 60 -q:v 2 -c:a pcm_s16le"),
        ("b.ts", "-c:v mpeg2video -bf 2 -g 75 -sc_threshold 1000000000 -q:v 2 -c:a mp2"),
        ("b.mpg", "-c:v mpeg2video -bf 2 -g 75 -sc_threshold 1000000000 -q:v 2 -c:a mp2"),
        ("live.mkv", "-c:v mpeg4 -bf 0 -g 60 -q:v 2 -c:a pcm_s16le -live 1"),
        ("frag.mp4", "-c:v mpeg4 -bf 2 -g 60 -q:v 2 -c:a aac -movflags +frag_keyframe+empty_moov"),
        ("dash.mp4", "-c:v mpeg4 -bf 0 -g 60 -q:v 2 -c:a aac -movflags +dash+frag_keyframe+global_sidx"),
        ("open.mov", "-c:v mpeg2video -bf 2 -g 45 -sc_threshold 1000000000 -q:v 2 -c:a pcm_s16le"),
        ("b.mkv", "-c:v mpeg4 -bf 2 -g 60 -q:v 2 -c:a pcm_s16le"),
        ("b.mp4", "-c:v mpeg4 -bf 2 -g 60 -q:v 2 -c:a aac"),
    ];
    let mut bad = Vec::new();
    let mut tried = 0;
    for (name, enc) in list {
        let src = dir.join(name);
        let ok = Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE))
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=black:s=64x64:r=30:d=12", "-f", "lavfi", "-i", "sine=440:r=48000:d=12", "-vf", &format!("scale=320:320,{pic}")])
            .args(enc.split(' '))
            .arg(&src)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("{name}: 作れないので飛ばす");
            continue;
        }
        let whole = numbers(&src, false);
        if whole.len() < 355 || !whole.windows(2).all(|w| w[1] == w[0] + 1) {
            // この ffmpeg では正しく書けない組み合わせ
            eprintln!("{name}: 元の番号を読めないので飛ばす {:?}", &whole[..whole.len().min(12)]);
            continue;
        }
        // 時刻は入れ物ごとに数え方が違うので、番号で比べる
        let (ks, listed) = (numbers(&src, true), cut::keyframes(&src).unwrap());
        let maps: Vec<usize> = cut::streams(&src).unwrap().iter().map(|s| s.index).collect();
        for (t, end) in [(0.0, 5.0), (0.7, 3.0), (4.3, 8.0), (7.7, 9.9)] {
            let start = cut::real_start(&src, &listed, t);
            let first = ks.iter().copied().filter(|k| *k as f64 / FPS <= t + 0.5 / FPS).max().unwrap_or(0);
            let out = dir.join(format!("out.{}", src.extension().unwrap().to_string_lossy()));
            let _ = std::fs::remove_file(&out);
            let input = [CutInput { path: src.clone(), start, end, maps: maps.clone() }];
            assert_eq!(cut::refuse(&input), None, "{name}");
            if cut::joins_at_once(&[&input], &out) {
                cut::join_at_once(&[&input], &out, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
            } else {
                let r = Command::new(ff(lemonteavideo_media::ffmpeg_exe::EXE)).args(cut::multi_segment_args(&input, &out)).output().unwrap();
                assert!(r.status.success(), "{name}: {}", String::from_utf8_lossy(&r.stderr));
            }
            let got = numbers(&out, false);
            tried += 1;
            let last = (end * FPS).round() as u32;
            // DASH の MP4 は、映像の始まりが 0 秒ちょうどではない
            let slack = if name.starts_with("dash") { 2 } else { 0 };
            let whole = got[..got.len().saturating_sub(3)].windows(2).all(|w| w[1] == w[0] + 1);
            // 終わりは、形式によって並べ替えの分だけ前後する
            let right = (start - first as f64 / FPS).abs() < 3.5 / FPS && got.first().is_some_and(|f| f.abs_diff(first) <= slack) && whole && got.last().is_some_and(|l| (*l as i64 - last as i64).abs() <= 3);
            if !right {
                bad.push(format!("{name} {t}〜{end}: 実際の開始 {start:.3}、コマ {:?}〜{:?} (本当は {first}〜{last})、{} 枚、続いているか {whole}", got.first(), got.last(), got.len()));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("{tried} 通り");
    assert!(tried >= 28, "試せたのは {tried} 通りだけ");
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

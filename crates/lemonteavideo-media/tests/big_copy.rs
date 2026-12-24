//! このアプリの中での無劣化の切り出し・結合 (`big_copy`) が、ffmpeg.exe の `-c copy` と同じパケット・同じ時刻になること。
//! 32K の映像は ffmpeg.exe では書けないので、普通の大きさの動画で比べる。

use lemonteavideo_media::cut::{self, CutInput};
use lemonteavideo_media::{big_copy, builder};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn ffmpeg(args: &[&str]) {
    let o = Command::new(builder::find_ffmpeg()).args(["-v", "error", "-y"]).args(args).output().expect("ffmpeg を起動できません");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

/// (ストリーム, 表示の時刻 (ミリ秒), 復号の時刻 (あれば), 大きさ, キーフレーム) の一覧
fn packets(p: &Path) -> Vec<(usize, i64, Option<i64>, usize, bool)> {
    let mut i = ffmpeg_next::format::input(p).unwrap();
    let ms = |v: i64, tb: ffmpeg_next::Rational| (v as f64 * f64::from(tb) * 1000.0).round() as i64;
    let mut v: Vec<_> = i.packets().map(|(s, p)| (s.index(), ms(p.pts().unwrap(), s.time_base()), p.dts().map(|d| ms(d, s.time_base())), p.size(), p.is_key())).collect();
    v.sort_by_key(|x| x.0);
    v
}

fn near(a: &[(usize, i64, Option<i64>, usize, bool)], b: &[(usize, i64, Option<i64>, usize, bool)], what: &str) {
    if a.len() != b.len() {
        let only = |a: &[(usize, i64, Option<i64>, usize, bool)], b: &[(usize, i64, Option<i64>, usize, bool)]| -> Vec<_> { a.iter().filter(|x| !b.iter().any(|y| (x.0, x.3) == (y.0, y.3) && (x.1 - y.1).abs() <= 1)).copied().collect() };
        panic!("{what}: パケットの数 {} と {}。こちらだけ {:?}、ffmpeg.exe だけ {:?}", a.len(), b.len(), only(a, b), only(b, a));
    }
    for (x, y) in a.iter().zip(b) {
        assert_eq!((x.0, x.3, x.4), (y.0, y.3, y.4), "{what}: 中身");
        assert!((x.1 - y.1).abs() <= 1, "{what}: 表示の時刻 {x:?} {y:?}");
    }
}

#[test]
fn matches_ffmpeg_copy() {
    let dir = std::env::temp_dir().join(format!("ltv-big-copy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = |n: &str| -> PathBuf { dir.join(n) };
    let s = |p: &Path| p.to_string_lossy().into_owned();
    // B フレームのある映像と、並びの書かれていない音声
    let src = f("src.mkv");
    ffmpeg(&["-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=4", "-f", "lavfi", "-i", "sine=r=48000:d=4", "-c:v", "mpeg4", "-g", "30", "-bf", "2", "-sc_threshold", "1000000000", "-c:a", "pcm_s16le", "-ac", "2", "-metadata", "title=題名", &s(&src)]);
    let go = AtomicBool::new(false);
    assert!(big_copy::big_video(&src).is_none(), "普通の大きさは ffmpeg.exe に任せる");
    let part = |a: f64, b: f64| [CutInput { path: src.clone(), start: a, end: b, maps: vec![0, 1] }];
    for ext in ["mkv", "mov", "mp4"] {
        let (mine, theirs) = (f(&format!("a.{ext}")), f(&format!("b.{ext}")));
        cut::copy_segment(&part(1.0, 2.5), &mine, &go, &mut |_| {}).unwrap();
        let args = cut::multi_segment_args(&part(1.0, 2.5), &theirs);
        ffmpeg(&args.iter().map(String::as_str).collect::<Vec<_>>());
        near(&packets(&mine), &packets(&theirs), ext);
        assert_eq!(ffmpeg_next::format::input(&mine).unwrap().metadata().get("title"), Some("題名"), "{ext}: 題名");
        // つなぐ
        let second = f(&format!("c.{ext}"));
        cut::copy_segment(&part(3.0, 4.0), &second, &go, &mut |_| {}).unwrap();
        let (j, k, list) = (f(&format!("j.{ext}")), f(&format!("k.{ext}")), f("list.txt"));
        let parts = [mine, second];
        big_copy::concat(&parts, &j, &go, &mut |_| {}).unwrap();
        std::fs::write(&list, cut::concat_list(&parts)).unwrap();
        ffmpeg(&cut::concat_args(&list, &k).iter().map(String::as_str).collect::<Vec<_>>());
        near(&packets(&j), &packets(&k), &format!("{ext} の結合"));
    }
    // 中止
    let stop = AtomicBool::new(true);
    assert!(cut::copy_segment(&part(0.0, 4.0), &f("x.mkv"), &stop, &mut |_| {}).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

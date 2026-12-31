//! VR の動画のメタデータ (`vr`): 付ける・替える・消す。切り出し・結合・入れ物だけの変換でも残る。映像と音声の中身は変わらない

use lemonteavideo_core::vr::Vr;
use lemonteavideo_media::cut::{self, CutInput};
use lemonteavideo_media::remux;
use lemonteavideo_media::vr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("ltv-vr-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ffmpeg(args: &str, files: &[&Path]) -> String {
    let mut n = files.iter();
    let args = lemonteavideo_core::testsupport::args_here(args);
    let args: Vec<String> = args.split(' ').map(|a| if a == "@" { n.next().unwrap().to_string_lossy().into_owned() } else { a.to_string() }).collect();
    let mut c = Command::new(lemonteavideo_media::builder::find_ffmpeg());
    lemonteavideo_media::ffmpeg_exe::avoid_kvazaar_crash(&mut c);
    let o = c.args(["-hide_banner", "-v", "warning", "-y"]).args(&args).stdin(Stdio::null()).output().unwrap();
    let log = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{args:?}\n{log}");
    String::from_utf8_lossy(&o.stdout).into_owned() + &log
}

/// 全部のストリームの、中身と時刻
fn content(f: &Path) -> String {
    ffmpeg("-i @ -map 0:v -map 0:a -c copy -f framemd5 -", &[f])
}

fn sample(d: &Dir, name: &str, args: &str) -> PathBuf {
    let f = d.at(name);
    ffmpeg(&format!("-f lavfi -i testsrc2=s=320x160:r=30:d=3 -f lavfi -i sine=440:r=48000:d=3 -g 15 {args} @"), &[&f]);
    f
}

const H264: &str = "-c:v libopenh264 -pix_fmt yuv420p -c:a aac";

/// メタデータを付ける・替える・消す。目次が先頭でも終わりでも。中身は変わらず、FFmpeg が読んで、付けたとおりに見える
#[test]
fn stamps_and_removes() {
    let d = Dir::new("stamp");
    for (name, args) in [
        ("end.mp4", H264),
        ("front.mp4", "-c:v libopenh264 -pix_fmt yuv420p -c:a aac -movflags +faststart"),
        // 先頭の目次の後ろに、大きな空きがある (このアプリの、大きなファイルの書き方)
        ("room.mov", "-c:v libopenh264 -pix_fmt yuv420p -c:a pcm_s16le -moov_size 200000"),
        ("hevc.mov", "-c:v libkvazaar -tag:v hvc1 -c:a pcm_s16le"),
        // 復号に要る箱がない形式
        ("prores.mov", "-c:v prores_ks -c:a pcm_s16le"),
    ] {
        let f = sample(&d, name, args);
        let (before, bytes, whole) = (content(&f), std::fs::metadata(&f).unwrap().len(), std::fs::read(&f).unwrap());
        assert_eq!(vr::of(&f, &[0, 1]), None, "{name}");
        for v in Vr::ALL.into_iter().chain([Vr::Full, Vr::HalfLeftRight]) {
            vr::stamp(&f, v).unwrap();
            assert_eq!(vr::of(&f, &[0, 1]), v.is_vr().then_some(v), "{name} {v:?}");
            assert_eq!(content(&f), before, "{name} {v:?}: 中身が変わった");
            let raw = std::fs::read(&f).unwrap();
            let has = |s: &[u8]| raw.windows(s.len()).filter(|w| *w == s).count();
            // 付け直しても、メタデータは 1 組だけ (前の目次を空きにしたときは、そこに古いものが残る)
            let live = raw.len() - raw.windows(4).rposition(|w| w == b"moov").unwrap();
            let tail = &raw[raw.len() - live..];
            assert_eq!(tail.windows(18).filter(|w| *w == b"<GSpherical:Spheri").count(), v.is_vr() as usize, "{name} {v:?}");
            assert!(has(b"sv3d") > 0 || !v.is_vr());
        }
        vr::stamp(&f, Vr::Flat).unwrap();
        assert_eq!(content(&f), before);
        if name.starts_with("end") || name.starts_with("hevc") || name.starts_with("prores") {
            // 目次が終わりにあれば、消すと元のファイルに戻る
            assert!(std::fs::read(&f).unwrap() == whole, "{name}: 元に戻らない");
        }
        // 付けたり消したりをくり返しても、増えるのは少し
        assert!(std::fs::metadata(&f).unwrap().len() < bytes + 60_000, "{name}");
    }
    // 目次のないファイルは断る (壊さない)
    let bad = d.at("bad.mp4");
    std::fs::write(&bad, b"\0\0\0\x10ftypisom\0\0\0\0").unwrap();
    assert!(vr::stamp(&bad, Vr::Full).is_err() && std::fs::read(&bad).unwrap().len() == 16);
}

/// VR180 Creator の書く箱 (実物から写したもの) と、数値の箱が同じ
#[test]
fn same_boxes_as_the_known_tool() {
    let d = Dir::new("known");
    let f = sample(&d, "a.mp4", H264);
    vr::stamp(&f, Vr::HalfLeftRight).unwrap();
    let raw = std::fs::read(&f).unwrap();
    let hex = |s: &str| -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() };
    let has = |s: &[u8]| raw.windows(s.len()).any(|w| w == s);
    assert!(has(&hex("0000000d737433640000000002")), "st3d");
    assert!(has(&hex("0000003c70726f6a0000001870726864000000000000000000000000000000000000001c657175690000000000000000000000004000000040000000")), "proj");
    // 映像の大きさ 320x160 のとき
    let xml = "<GSpherical:StereoMode>left-right</GSpherical:StereoMode><GSpherical:CroppedAreaLeftPixels>160</GSpherical:CroppedAreaLeftPixels><GSpherical:CroppedAreaTopPixels>0</GSpherical:CroppedAreaTopPixels><GSpherical:CroppedAreaImageWidthPixels>320</GSpherical:CroppedAreaImageWidthPixels><GSpherical:CroppedAreaImageHeightPixels>160</GSpherical:CroppedAreaImageHeightPixels><GSpherical:FullPanoWidthPixels>640</GSpherical:FullPanoWidthPixels><GSpherical:FullPanoHeightPixels>160</GSpherical:FullPanoHeightPixels>";
    assert!(has(xml.as_bytes()));
}

/// 切り出し・結合・入れ物の変換: 元のメタデータが残る。元になければ、選んだものを付けられる。消すこともできる
#[test]
fn keeps_and_sets_when_copying() {
    let d = Dir::new("copy");
    let go = AtomicBool::new(false);
    let marked = sample(&d, "marked.mov", "-c:v libopenh264 -pix_fmt yuv420p -c:a pcm_s16le");
    vr::stamp(&marked, Vr::HalfLeftRight).unwrap();
    let plain = sample(&d, "plain.mkv", "-c:v libopenh264 -pix_fmt yuv420p -c:a pcm_s16le");
    for (src, now) in [(&marked, Some(Vr::HalfLeftRight)), (&plain, None)] {
        for ext in ["mp4", "mov", "mkv"] {
            // MP4 に PCM は入るが、ここで見るのは映像のメタデータだけ
            for want in [None, Some(Vr::Full), Some(Vr::FullTopBottom), Some(Vr::Flat)] {
                let expect = want.or(now).filter(|v| v.is_vr());
                let what = format!("{} → {ext} {want:?}", src.display());
                let out = d.at(&format!("o.{ext}"));
                let input = |start, end| [CutInput { path: src.clone(), start, end, maps: vec![0, 1] }];
                cut::copy_segment(&input(1.0, 2.0), &out, want, &go, &mut |_| {}).unwrap();
                assert_eq!(vr::of(&out, &[0, 1]), expect, "切り出し {what}");
                let (a, b) = (input(0.0, 1.0), input(2.0, 3.0));
                cut::join_at_once(&[&a, &b], &out, want, &go, &mut |_| {}).unwrap();
                assert_eq!(vr::of(&out, &[0, 1]), expect, "1 回で結合 {what}");
                let parts = [d.at(&format!("p0.{ext}")), d.at(&format!("p1.{ext}"))];
                for (p, i) in parts.iter().zip([&a, &b]) {
                    cut::copy_segment(i, p, want, &go, &mut |_| {}).unwrap();
                }
                cut::join_files(&parts, &out, want, &go, &mut |_| {}).unwrap();
                assert_eq!(vr::of(&out, &[0, 1]), expect, "区間ごとに結合 {what}");
                let opts = remux::Options { faststart: true, vr: want, ..Default::default() };
                remux::copy(&[remux::Input { path: src.clone(), ..Default::default() }], &[(0, 0), (0, 1)], &out, opts, &go, &mut |_| {}).unwrap();
                assert_eq!(vr::of(&out, &[0, 1]), expect, "入れ物の変換 {what}");
                // 立体の中身のないメタデータ (vexu) を残さない
                assert!(!std::fs::read(&out).unwrap().windows(4).any(|w| w == b"vexu"), "{what}");
            }
        }
    }
}

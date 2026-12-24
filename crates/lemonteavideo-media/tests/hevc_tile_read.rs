//! 1 本の HEVC（タイルごとに符号化してつないだもの）を、ファイルを作らずにタイルに戻して読む（`VideoDecoder` の `extract`）。
//! 読んだ 1 枚は、元のタイルを読んでつないだものと全部のフレームで同じになる（P・B フレームも。シークのあとも）。
//! 小さい映像でも切り出して読むように、このテストのプロセスでは `LEMONTEAVIDEO_HEVC_TILES=1` にする（別のテストのファイルに分けてある）
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::{Path, PathBuf};

const GPL: &str = "C:/ffmpeg/bin/ffmpeg.exe";
const COLS: [u32; 2] = [512, 488];
const ROWS: [u32; 2] = [256, 200];

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lemonteavideo_hevc_tile_read_{}_{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make_tiles(ff: &Path, tag: &str, args: &[&str]) -> Option<Vec<PathBuf>> {
    if !ff.exists() {
        return None;
    }
    let d = dir(tag);
    let mut out = Vec::new();
    for k in 0..4 {
        let (w, h) = (COLS[k % 2], ROWS[k / 2]);
        let (x, y) = ([0, COLS[0]][k % 2], [0, ROWS[0]][k / 2]);
        let p = d.join(format!("t{k}.mkv"));
        let ok = std::process::Command::new(ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1000x456:r=30:d=3"])
            .args(["-vf", &format!("crop={w}:{h}:{x}:{y},format=yuv420p")])
            .args(args)
            .arg(&p)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return None;
        }
        out.push(p);
    }
    Some(out)
}

/// タイルのファイルを読んで、Y の面を 1 枚につなぐ（時刻と Y）
fn joined(tiles: &[PathBuf]) -> Vec<(f64, Vec<u8>)> {
    let mut decs: Vec<VideoDecoder> = tiles.iter().enumerate().map(|(k, p)| VideoDecoder::open_with(p, COLS[k % 2], ROWS[k / 2], OutFormat::Yuv420p, false).unwrap()).collect();
    let mut out = Vec::new();
    loop {
        let fs: Vec<_> = decs.iter_mut().map(|d| d.next_frame().unwrap()).collect();
        if fs.iter().any(|f| f.is_none()) {
            return out;
        }
        let fs: Vec<_> = fs.into_iter().flatten().collect();
        let mut y = vec![0u8; 1000 * 456];
        for (k, f) in fs.iter().enumerate() {
            let (w, h) = (COLS[k % 2] as usize, ROWS[k / 2] as usize);
            let (x0, y0) = ([0, COLS[0]][k % 2] as usize, [0, ROWS[0]][k / 2] as usize);
            for r in 0..h {
                y[(y0 + r) * 1000 + x0..][..w].copy_from_slice(&f.data[r * w..][..w]);
            }
        }
        out.push((fs[0].pts_secs, y));
    }
}

fn check(tiles: &[PathBuf], tag: &str) {
    let merged = dir(tag).join("merged.mkv");
    lemonteavideo_media::hevc_tiles::merge_file(tiles, Some((2, 2)), &merged, &mut |_| {}).unwrap_or_else(|e| panic!("{tag}: {e}"));
    let l = lemonteavideo_media::tiles::hevc_layout(&merged).expect("1 本の HEVC のタイルとして見分けない");
    assert!(l.extract && (l.cols, l.rows, l.width, l.height) == (2, 2, 1000, 456), "{tag}: {l:?}");
    let want = joined(tiles);
    assert_eq!(want.len(), 90);
    for hw in [false, true] {
        let mut d = VideoDecoder::open_stream(&merged, None, 1000, 456, OutFormat::Yuv420p, false, hw).unwrap();
        assert!(d.tile_layout().is_some_and(|l| l.extract), "{tag}");
        let label = d.hw_label();
        let mut n = 0;
        while let Some(f) = d.next_frame().unwrap() {
            assert_eq!((f.width, f.height), (1000, 456));
            let (t, y) = &want[n];
            assert!((f.pts_secs - t).abs() < 1e-3, "{tag} {label}: 時刻 {} {}", f.pts_secs, t);
            assert!(f.data[..1000 * 456] == y[..], "{tag} {label}: フレーム {n} が元のタイルをつないだものと違う");
            n += 1;
        }
        assert_eq!(n, 90, "{tag} {label}");
        // シークのあと
        d.seek(1.5).unwrap();
        let f = d.next_frame().unwrap().unwrap();
        let i = want.iter().position(|(t, _)| (t - f.pts_secs).abs() < 1e-3).expect("シークのあとの時刻");
        assert!((f.pts_secs - 1.5).abs() < 0.02, "{tag} {label}: シークの先 {}", f.pts_secs);
        assert!(f.data[..1000 * 456] == want[i].1[..], "{tag} {label}: シークのあとのフレームが違う");
        eprintln!("{tag}: {label} で 90 フレームとシークが一致");
    }
    // サムネイル: タイルを 1 枚ずつ読んでまとめて作ったものが、1 枚として読んだものと同じ時刻・ほぼ同じ絵（縮小はどちらもタイルごと）
    let m = lemonteavideo_media::video::Matrix::Bt709;
    let times = [2.0, 0.0, 1.5, 0.4, 0.5, 3.5];
    let s = VideoDecoder::tiled_stills(&merged, 160, 90, m, &times).expect("タイルの素材");
    let mut d = VideoDecoder::open_with(&merged, 160, 90, OutFormat::Rgba, false).unwrap();
    for (t, s) in times.iter().zip(&s) {
        let s = s.as_ref().unwrap_or_else(|| panic!("{tag}: {t} 秒が読めない"));
        let t = t.min(want[89].0);
        assert!((s.pts_secs - t).abs() < 0.02, "{tag}: {t} 秒を頼んで {} 秒", s.pts_secs);
        d.seek(t).unwrap();
        let f = d.next_frame().unwrap().unwrap();
        assert_eq!((s.width, s.height, s.data.len()), (f.width, f.height, f.data.len()));
        let diff = s.data.iter().zip(&f.data).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / f.data.len() as f64;
        assert!(diff < 4.0, "{tag}: {t} 秒の絵が違う ({diff})");
    }
    assert!(VideoDecoder::tiled_stills(&tiles[0], 160, 90, m, &[0.0]).is_none(), "タイルでない素材");
}

#[test]
fn read_merged_tiles() {
    // SAFETY: このテストのプロセスのほかのスレッドは、まだ環境変数を読んでいない（このファイルのテストは 1 つ）
    unsafe { std::env::set_var("LEMONTEAVIDEO_HEVC_TILES", "1") };
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    if let Some(t) = make_tiles(&ff, "nvenc", &["-c:v", "hevc_nvenc", "-preset", "p4", "-g", "30", "-bf", "2", "-rc", "constqp", "-qp", "28", "-no-scenecut", "1"]) {
        check(&t, "nvenc");
    } else {
        lemonteavideo_core::testsupport::skip_optional("NVENC");
    }
    if let Some(t) = make_tiles(Path::new(GPL), "x265", &["-c:v", "libx265", "-x265-params", "log-level=error:wpp=0:no-tmvp=1:scenecut=0:b-adapt=0:bframes=3:qp=30:keyint=40:min-keyint=40"]) {
        check(&t, "x265");
    } else {
        lemonteavideo_core::testsupport::skip_optional("GPL 版の FFmpeg (C:/ffmpeg) の x265");
    }
}

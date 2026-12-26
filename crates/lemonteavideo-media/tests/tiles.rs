//! タイルの素材（1 本のファイルの中の 2x2 の映像トラックが 1 枚を分けたもの。16K を NVDEC で読むための形）を、
//! 1 枚の映像として読む。素材は同梱の FFmpeg で作る: 元の 1 枚（無劣化の FFV1）と、それを 2x2 に切って
//! title に TL / TR / BL / BR を書いた 4 本を 1 本の MKV に入れたもの（並びはわざと崩す）
use lemonteavideo_media::cursor::FrameCursor;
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

/// (元の 1 枚, タイルの MKV)
fn make(name: &str, gop: &str) -> (PathBuf, PathBuf) {
    let d = std::env::temp_dir().join(format!("lemonteavideo_tiles_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let whole = d.join("whole.mkv");
    let src = "testsrc2=s=320x240:r=30:d=3,format=yuv420p";
    ffmpeg(&["-f", "lavfi", "-i", src, "-f", "lavfi", "-i", "sine=f=440:d=3", "-c:v", "ffv1", "-g", gop, "-c:a", "flac"], &whole);
    let tiled = d.join("tiled 2x2.mkv");
    let fc = "[0:v]split=4[a][b][c][d];[a]crop=160:120:0:0[tl];[b]crop=160:120:160:0[tr];[c]crop=160:120:0:120[bl];[d]crop=160:120:160:120[br]";
    ffmpeg(
        &[
            "-i", whole.to_str().unwrap(), "-filter_complex", fc,
            // 並び: BR, TL, BL, TR（ファイルの中の順ではなく title で並べる）
            "-map", "[br]", "-map", "[tl]", "-map", "0:a", "-map", "[bl]", "-map", "[tr]",
            "-c:v", "ffv1", "-g", gop, "-c:a", "copy",
            "-metadata:s:v:0", "title=BR 2x2 320x240", "-metadata:s:v:1", "title=TL 2x2 320x240",
            "-metadata:s:v:2", "title=BL 2x2 320x240", "-metadata:s:v:3", "title=TR 2x2 320x240",
        ],
        &tiled,
    );
    (whole, tiled)
}

#[test]
fn probe_reports_one_joined_video() {
    let (_, tiled) = make("probe", "30");
    let info = lemonteavideo_media::probe::probe(&tiled).unwrap();
    let v = info.video.as_ref().unwrap();
    assert_eq!((v.width, v.height), (320, 240));
    assert!(info.video_tracks.is_empty(), "タイルの素材は映像トラックを 1 本として扱う");
    assert_eq!(info.audio.len(), 1);
    let l = lemonteavideo_media::tiles::layout(&tiled).unwrap();
    assert_eq!((l.cols, l.rows, l.width, l.height), (2, 2, 320, 240));
    // 左上のタイルはファイルの 2 本目（ストリームの番号 1）
    assert_eq!(l.first().stream_index, 1);
    assert_eq!(v.stream_index, 1);
}

/// title のないファイルも、手で指定した並びなら 1 枚の映像として読む（元の 1 枚と画素まで同じ）。指定しなければ別々の映像トラック
#[test]
fn manual_grid_reads_untitled_tracks() {
    use lemonteavideo_core::source::TileGrid;
    let (whole, tiled) = make("manual", "10");
    // title を消し、上から下への順（左上・左下・右上・右下）に入れ直す
    let plain = tiled.with_file_name("plain.mkv");
    ffmpeg(&["-i", tiled.to_str().unwrap(), "-map", "0:1", "-map", "0:3", "-map", "0:4", "-map", "0:0", "-map", "0:2", "-c", "copy", "-map_metadata:s", "-1"], &plain);
    let info = lemonteavideo_media::probe::probe(&plain).unwrap();
    assert_eq!((info.video_tracks.len(), info.video.as_ref().map(|v| v.width)), (4, Some(160)));
    let fx = lemonteavideo_core::SourceFx { tiles: Some(TileGrid { cols: 2, rows: 2, down: true }), ..Default::default() };
    let info = lemonteavideo_media::probe::probe_fx(&plain, Some(&fx)).unwrap();
    assert_eq!(info.video.as_ref().map(|v| (v.stream_index, v.width, v.height)), Some((0, 320, 240)));
    assert!(info.video_tracks.is_empty());
    let mut a = VideoDecoder::open_with(&whole, 320, 240, OutFormat::Yuv420p, false).unwrap();
    let mut b = VideoDecoder::open_fx(&plain, 320, 240, OutFormat::Yuv420p, false, Some(&fx)).unwrap();
    assert!(b.tile_layout().is_some());
    for t in [0.0, 1.7] {
        a.seek(t).unwrap();
        b.seek(t).unwrap();
        assert!(a.next_frame().unwrap().unwrap().data == b.next_frame().unwrap().unwrap().data, "{t} 秒の絵が違う");
    }
    // 本数の合わない並びは、つながずに 1 本として読む
    let bad = lemonteavideo_core::SourceFx { tiles: Some(TileGrid { cols: 3, rows: 1, down: false }), ..Default::default() };
    assert!(VideoDecoder::open_fx(&plain, 160, 120, OutFormat::Rgba, false, Some(&bad)).unwrap().tile_layout().is_none());
}

/// 同じ絵か。RGBA は、タイルごとに色差をなめらかに広げてからつなぐので、つなぎ目（x = 160、y = 120）の 3 画素だけは、わずかに違ってよい
fn same(a: &[u8], b: &[u8], fmt: OutFormat) -> bool {
    let seam = |i: usize| fmt == OutFormat::Rgba && ((i / 4 % 320).abs_diff(160) <= 3 || (i / 4 / 320).abs_diff(120) <= 3);
    a.len() == b.len() && a.iter().zip(b).enumerate().all(|(i, (a, b))| a == b || seam(i))
}

/// 元の 1 枚と、タイルをつないだものが同じ（無劣化なので画素まで同じ）。シークしても
#[test]
fn joined_frames_match_whole() {
    let (whole, tiled) = make("match", "10");
    for fmt in [OutFormat::Yuv420p, OutFormat::Rgba] {
        let mut a = VideoDecoder::open_with(&whole, 320, 240, fmt, false).unwrap();
        let mut b = VideoDecoder::open_with(&tiled, 320, 240, fmt, false).unwrap();
        assert!(b.tile_layout().is_some());
        assert_eq!(b.out_size(), (320, 240));
        for _ in 0..12 {
            let fa = a.next_frame().unwrap().unwrap();
            let fb = b.next_frame().unwrap().unwrap();
            assert!((fa.pts_secs - fb.pts_secs).abs() < 1e-6);
            assert_eq!((fb.width, fb.height, fb.format), (320, 240, fmt));
            assert!(same(&fa.data, &fb.data, fmt), "{fmt:?} {} 秒の絵が違う", fa.pts_secs);
        }
        for t in [2.0, 0.5, 1.7] {
            a.seek(t).unwrap();
            b.seek(t).unwrap();
            let fa = a.next_frame().unwrap().unwrap();
            let fb = b.next_frame().unwrap().unwrap();
            assert!((fa.pts_secs - fb.pts_secs).abs() < 1e-6, "{} と {}", fa.pts_secs, fb.pts_secs);
            assert!(same(&fa.data, &fb.data, fmt), "シークした {t} 秒の絵が違う");
        }
    }
}

/// 縮めて読む（プレビュー）: タイルごとに縮めてつなぐ。全体の大きさは元を縮めたもの
#[test]
fn scaled_and_cursor() {
    let (_, tiled) = make("scaled", "30");
    let d = VideoDecoder::open_with(&tiled, 160, 160, OutFormat::Rgba, false).unwrap();
    assert_eq!(d.out_size(), (160, 120));
    let mut c = FrameCursor::new(d);
    let f = c.frame_at(1.0).unwrap().unwrap();
    assert_eq!((f.width, f.height), (160, 120));
    assert!((f.pts_secs - 1.0).abs() < 0.02);
    let f = c.frame_at(2.5).unwrap().unwrap();
    assert!((f.pts_secs - 2.5).abs() < 0.02);
}

/// 映像トラックを選んで開いたら、そのタイルだけ
#[test]
fn chosen_stream_reads_one_tile() {
    let (_, tiled) = make("one", "30");
    let mut d = VideoDecoder::open_stream(&tiled, Some(0), 1000, 1000, OutFormat::Rgba, false, false).unwrap();
    assert!(d.tile_layout().is_none());
    let f = d.next_frame().unwrap().unwrap();
    assert_eq!((f.width, f.height), (160, 120));
}

/// プロキシ: タイルを縮めてつないだ 1 本の映像になる（CPU で作る。元の 1 枚を縮めたものとほぼ同じ絵）
#[test]
fn proxy_joins_tiles() {
    use lemonteavideo_media::proxy::{Backend, Created, ProxySettings};
    let (whole, tiled) = make("proxy", "30");
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let s = ProxySettings::default();
    let never = std::sync::atomic::AtomicBool::new(false);
    let out = match lemonteavideo_media::proxy::create_on(&ff, &tiled, &s, true, &Backend::Cpu, &never, &mut |_| {}).unwrap() {
        Created::Made(p) => p,
        Created::Existing(p) => panic!("作られていない: {}", p.display()),
    };
    let info = lemonteavideo_media::probe::probe(&out).unwrap();
    let v = info.video.unwrap();
    assert_eq!((v.width, v.height), (320, 240), "長辺が素材より大きいプロキシは元の大きさ");
    assert!(info.video_tracks.is_empty());
    assert_eq!(info.audio.len(), 1);
    // 元の 1 枚とほぼ同じ絵（タイルの継ぎ目がずれていない）
    let mut a = VideoDecoder::open_with(&whole, 320, 240, OutFormat::Rgba, false).unwrap();
    let mut b = VideoDecoder::open_with(&out, 320, 240, OutFormat::Rgba, false).unwrap();
    a.seek(1.0).unwrap();
    b.seek(1.0).unwrap();
    let (fa, fb) = (a.next_frame().unwrap().unwrap(), b.next_frame().unwrap().unwrap());
    let diff: f64 = fa.data.iter().zip(&fb.data).map(|(x, y)| (*x as f64 - *y as f64).abs()).sum::<f64>() / fa.data.len() as f64;
    assert!(diff < 6.0, "絵が違う (平均の差 {diff:.2})");
}

/// プロキシのフィルタ: GPU の経路はタイルごとに scale_cuda で縮めてから CPU に移し、xstack でつなぐ
#[test]
fn proxy_filter_text() {
    let l = lemonteavideo_media::tiles::detect(&[
        lemonteavideo_media::tiles::StreamDesc { index: 0, width: 8192, height: 6144, label: "TL".into(), rate: (30, 1) },
        lemonteavideo_media::tiles::StreamDesc { index: 1, width: 8192, height: 6144, label: "TR".into(), rate: (30, 1) },
        lemonteavideo_media::tiles::StreamDesc { index: 2, width: 8192, height: 6144, label: "BL".into(), rate: (30, 1) },
        lemonteavideo_media::tiles::StreamDesc { index: 3, width: 8192, height: 6144, label: "BR".into(), rate: (30, 1) },
    ])
    .unwrap();
    let f = lemonteavideo_media::proxy::tile_filter(&l, 1280, 960, true, "format=yuv420p");
    assert!(f.starts_with("[0:0]scale_cuda=w=640:h=480"), "{f}");
    assert!(f.ends_with("xstack=inputs=4:layout=0_0|640_0|0_480|640_480,format=yuv420p[v]"), "{f}");
}

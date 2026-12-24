//! タイルごとに符号化した HEVC を 1 本のタイル付きの HEVC につなぐ（`hevc_tiles::merge_file`）ことを確かめる。
//! - つないだ 1 本は CPU のデコーダーで 1 枚の絵として読め、I フレームはタイルと同じ絵になる
//! - つないだ 1 本をタイルに戻す（`split_file`）と、元のタイルと同じ絵になる（P・B フレームも）
//! x265 は GPL 版の ffmpeg（C:\ffmpeg\bin、あるときだけ）、NVENC は同梱の ffmpeg（使えるときだけ）で作る
use lemonteavideo_media::hevc_tiles::*;
use lemonteavideo_media::video::{OutFormat, VideoDecoder};
use std::path::{Path, PathBuf};

const GPL: &str = "C:/ffmpeg/bin/ffmpeg.exe";
/// タイルの並び（列の幅・行の高さ）。右・下の端は CTB の倍数でない
const COLS: [u32; 2] = [512, 488];
const ROWS: [u32; 2] = [256, 200];

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lemonteavideo_hevc_merge_{}_{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 動く絵（1000x456）を 2x2 に分けて、タイルごとに `args` で符号化する（行の順）
fn make_tiles(ff: &Path, tag: &str, args: &[&str], sizes: [(u32, u32); 4]) -> Option<Vec<PathBuf>> {
    if !ff.exists() {
        return None;
    }
    let d = dir(tag);
    let mut out = Vec::new();
    for (k, &(w, h)) in sizes.iter().enumerate() {
        let (x, y) = ([0, COLS[0]][k % 2], [0, ROWS[0]][k / 2]);
        let p = d.join(format!("t{k}.mkv"));
        let ok = std::process::Command::new(ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1000x456:r=30:d=2"])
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

fn sizes() -> [(u32, u32); 4] {
    [(COLS[0], ROWS[0]), (COLS[1], ROWS[0]), (COLS[0], ROWS[1]), (COLS[1], ROWS[1])]
}

fn frames(path: &Path, stream: Option<u32>, w: u32, h: u32, hw: bool) -> Vec<Vec<u8>> {
    let mut d = VideoDecoder::open_stream(path, stream, w, h, OutFormat::Yuv420p, false, hw).unwrap();
    let mut v = Vec::new();
    while let Some(f) = d.next_frame().unwrap() {
        assert_eq!((f.width, f.height), (w, h));
        v.push(f.data);
    }
    v
}

/// Y の面の (x, y) から w x h を切り抜く
fn crop_y(f: &[u8], fw: u32, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    (0..h).flat_map(|r| f[((y + r) * fw + x) as usize..][..w as usize].iter().copied()).collect()
}

/// つないで確かめる。`intra_only` なら全部のフレームで全体の絵もタイルと同じはず。戻り値: 全体で読んで違ったフレームの数
fn check(tiles: &[PathBuf], tag: &str, intra_only: bool, hw_roundtrip: bool) -> usize {
    let d = dir(tag);
    let merged = d.join("merged.mkv");
    let r = merge_file(tiles, Some((2, 2)), &merged, &mut |_| {}).unwrap_or_else(|e| panic!("{tag}: {e}"));
    assert_eq!((r.cols, r.rows, r.width, r.height, r.frames), (2, 2, 1000, 456, 60), "{tag}");
    // つないだ映像のヘッダー: タイル付き・境目のループフィルタなし・レベル 6.2
    {
        use lemonteavideo_media::ffmpeg as ff;
        lemonteavideo_media::init();
        let ictx = ff::format::input(&merged).unwrap();
        let st = ictx.streams().best(ff::media::Type::Video).unwrap();
        let ed = unsafe {
            let cp = &*st.parameters().as_ptr();
            std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec()
        };
        let (_, ps) = parse_hvcc(&ed).unwrap();
        let sps = ps.iter().find(|n| nal_type(n) == NAL_SPS).unwrap();
        let pps = Pps::parse(ps.iter().find(|n| nal_type(n) == NAL_PPS).unwrap()).unwrap();
        let s = Sps::parse(sps).unwrap();
        assert!(pps.tiles && !pps.loop_filter_across_tiles && !pps.wpp, "{tag}");
        assert_eq!(pps.tile_grid(&s).0.len(), 2);
        assert_eq!(unescape(sps)[14], MERGED_LEVEL_IDC, "{tag}: レベル");
        assert_eq!(ed[12], MERGED_LEVEL_IDC, "{tag}: hvcC のレベル");
    }
    let orig: Vec<Vec<Vec<u8>>> = tiles.iter().zip(sizes()).map(|(p, (w, h))| frames(p, None, w, h, false)).collect();
    // 全体で読む（CPU）
    let whole = frames(&merged, None, 1000, 456, false);
    assert_eq!(whole.len(), 60, "{tag}");
    let mut differ = 0;
    for (i, f) in whole.iter().enumerate() {
        let mut same = true;
        for (k, (w, h)) in sizes().into_iter().enumerate() {
            let (x, y) = ([0, COLS[0]][k % 2], [0, ROWS[0]][k / 2]);
            if crop_y(f, 1000, x, y, w, h) != orig[k][i][..(w * h) as usize] {
                same = false;
            }
        }
        if i == 0 {
            assert!(same, "{tag}: 最初の I フレームが全体で読むと違う");
        }
        if intra_only {
            assert!(same, "{tag}: フレーム {i} (I フレームだけの映像) が全体で読むと違う");
        }
        differ += !same as usize;
    }
    // タイルに戻す
    let back = d.join("back.mkv");
    let s = split_file(&merged, &back, &mut |_| {}).unwrap_or_else(|e| panic!("{tag}: {e}"));
    assert_eq!((s.cols, s.rows, s.frames, s.multi_tile_slices), (2, 2, 60, 0));
    assert!(s.check.problems.is_empty() && s.check.fatal.is_empty(), "{tag}: {:?}", s.check);
    let layout = lemonteavideo_media::tiles::layout(&back).expect("戻したものがタイルとして読めない");
    for (k, t) in layout.tiles.iter().enumerate() {
        assert_eq!((t.width, t.height), sizes()[k]);
        for hw in [false, hw_roundtrip] {
            let b = frames(&back, Some(t.stream_index), t.width, t.height, hw);
            assert_eq!(b.len(), 60);
            for (i, (x, y)) in b.iter().zip(&orig[k]).enumerate() {
                assert!(x == y, "{tag}: タイル {k} のフレーム {i} が戻したもので違う (GPU {hw})");
            }
        }
    }
    differ
}

#[test]
fn merge_x265() {
    let ff = Path::new(GPL);
    // GOP・B フレーム・QP をそろえる（シーンの切り替わりの I フレーム・B フレームの数の自動の判断を切る）。WPP・TMVP なし
    let common = "log-level=error:wpp=0:no-tmvp=1:scenecut=0:b-adapt=0:bframes=2:qp=30";
    let Some(t) = make_tiles(ff, "x265", &["-c:v", "libx265", "-x265-params", &format!("{common}:keyint=30:min-keyint=30")], sizes()) else {
        lemonteavideo_core::testsupport::skip_optional("GPL 版の FFmpeg (C:/ffmpeg) の x265");
        return;
    };
    let differ = check(&t, "x265", false, false);
    eprintln!("x265: 全体で読んで違ったフレーム {differ} / 60 (絵の外を指す動きベクトルのため)");
    let t = make_tiles(ff, "x265_intra", &["-c:v", "libx265", "-x265-params", &format!("{common}:keyint=1")], sizes()).unwrap();
    assert_eq!(check(&t, "x265_intra", true, false), 0);
}

#[test]
fn merge_nvenc() {
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let args = ["-c:v", "hevc_nvenc", "-preset", "p4", "-g", "30", "-bf", "2", "-rc", "constqp", "-qp", "28", "-no-scenecut", "1"];
    let Some(t) = make_tiles(&ff, "nvenc", &args, sizes()) else {
        lemonteavideo_core::testsupport::skip_optional("NVENC");
        return;
    };
    let differ = check(&t, "nvenc", false, true);
    eprintln!("NVENC: 全体で読んで違ったフレーム {differ} / 60");
    let mut a = args.to_vec();
    a[5] = "0"; // I フレームだけ（NVENC は -g 0）
    a[7] = "0";
    let t = make_tiles(&ff, "nvenc_intra", &a, sizes()).unwrap();
    assert_eq!(check(&t, "nvenc_intra", true, true), 0);
}

#[test]
fn merge_refuses_mismatch() {
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let args = ["-c:v", "hevc_nvenc", "-g", "30", "-bf", "0"];
    // 右上のタイルの高さが同じ行のタイルと違う
    let mut s = sizes();
    s[1].1 = 224;
    let Some(t) = make_tiles(&ff, "mismatch", &args, s) else {
        lemonteavideo_core::testsupport::skip_optional("NVENC");
        return;
    };
    let e = merge_file(&t, Some((2, 2)), &dir("mismatch").join("m.mkv"), &mut |_| {}).unwrap_err().to_string();
    assert!(e.contains("大きさ"), "{e}");
    // 並びとファイルの数が合わない
    let e = merge_file(&t[..3], Some((2, 2)), &dir("mismatch").join("m.mkv"), &mut |_| {}).unwrap_err().to_string();
    assert!(e.contains("タイルの数"), "{e}");
    // タイル付きで符号化したものはつながない（つないだ 1 本をもう一度つなぐ）
    let s = sizes();
    let t = make_tiles(&ff, "mismatch2", &args, s).unwrap();
    // 生の HEVC（時刻がない）は MKV にはつながない（.hevc にはつなげる）
    let raw: Vec<PathBuf> = t
        .iter()
        .map(|p| {
            let r = p.with_extension("hevc");
            assert!(std::process::Command::new(&ff).args(["-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(p).args(["-c", "copy"]).arg(&r).status().unwrap().success());
            r
        })
        .collect();
    let e = merge_file(&raw, Some((2, 2)), &dir("mismatch2").join("raw.mkv"), &mut |_| {}).unwrap_err().to_string();
    assert!(e.contains("時刻"), "{e}");
    let ok = merge_file(&raw, Some((2, 2)), &dir("mismatch2").join("raw.hevc"), &mut |_| {}).unwrap();
    assert_eq!(ok.frames, 60);
    let m = dir("mismatch2").join("m.mkv");
    merge_file(&t, Some((2, 2)), &m, &mut |_| {}).unwrap();
    let e = merge_file(&[m.clone(), m.clone(), m.clone(), m], Some((2, 2)), &dir("mismatch2").join("m2.mkv"), &mut |_| {}).unwrap_err().to_string();
    assert!(e.contains("タイルか WPP"), "{e}");
}

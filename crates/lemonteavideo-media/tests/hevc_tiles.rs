//! HEVC のタイルの切り出し（`hevc_tiles`）のヘッダーの読み書きを、いろいろな符号化の映像で確かめる。
//! タイルのない映像を「1 枚のタイル」として書き換えると、元と同じバイトに戻る（読んだ位置がずれていない）。
//! x265 は GPL 版の ffmpeg（C:\ffmpeg\bin、あるときだけ）、NVENC は同梱の ffmpeg（使えるときだけ）で作る
use lemonteavideo_media::hevc_tiles::*;
use std::path::{Path, PathBuf};

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("lemonteavideo_hevc_tiles_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make(ff: &Path, name: &str, args: &[&str]) -> Option<PathBuf> {
    if !ff.exists() {
        return None;
    }
    let out = dir().join(name);
    let ok = std::process::Command::new(ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x368:r=30:d=2,format=yuv420p"])
        .args(args)
        .arg(&out)
        .status()
        .is_ok_and(|s| s.success());
    ok.then_some(out)
}

/// ファイルの映像の NAL（長さ付き）を順に、パラメーターセットを更新しながら、スライスを 1 枚のタイルとして書き換えて元と比べる。
/// 戻り値: 比べたスライスの数
fn identity(path: &Path) -> usize {
    use lemonteavideo_media::ffmpeg::{self as ff};
    lemonteavideo_media::init();
    let mut ictx = ff::format::input(&path).unwrap();
    let st = ictx.streams().best(ff::media::Type::Video).unwrap();
    let vidx = st.index();
    let ed = unsafe {
        let cp = &*st.parameters().as_ptr();
        std::slice::from_raw_parts(cp.extradata, cp.extradata_size as usize).to_vec()
    };
    let (len_size, ps) = parse_hvcc(&ed).unwrap();
    let mut sps = Sps::parse(ps.iter().find(|n| nal_type(n) == NAL_SPS).unwrap()).unwrap();
    let mut pps = Pps::parse(ps.iter().find(|n| nal_type(n) == NAL_PPS).unwrap()).unwrap();
    let mut sp = Splitter::new(sps.clone(), pps.clone()).unwrap();
    // 1 枚のタイルの SPS・PPS は元と同じ
    assert_eq!(&sp.sps_nal[0], ps.iter().find(|n| nal_type(n) == NAL_SPS).unwrap());
    assert_eq!(&sp.pps_nal[0], ps.iter().find(|n| nal_type(n) == NAL_PPS).unwrap());
    let mut n = 0;
    for (s, pkt) in ictx.packets() {
        if s.index() != vidx {
            continue;
        }
        let d = pkt.data().unwrap();
        for nal in split_length_prefixed(d, len_size).unwrap() {
            match nal_type(nal) {
                NAL_SPS => {
                    sps = Sps::parse(nal).unwrap();
                    sp = Splitter::new(sps.clone(), pps.clone()).unwrap();
                }
                NAL_PPS => {
                    pps = Pps::parse(nal).unwrap();
                    sp = Splitter::new(sps.clone(), pps.clone()).unwrap();
                }
                t if t < 32 => {
                    let out = sp.split_slice(nal).unwrap();
                    assert_eq!(out.len(), 1);
                    if out[0].1 != nal { let i = out[0].1.iter().zip(nal).position(|(a, b)| a != b); eprintln!("len {} vs {} first diff {:?} new {:02x?} old {:02x?}", out[0].1.len(), nal.len(), i, &out[0].1[..24.min(out[0].1.len())], &nal[..24]); }
                    assert!(out[0].1 == nal, "{}: スライス {n} (種類 {t}) の書き換えが元と違う", path.display());
                    n += 1;
                }
                _ => {}
            }
        }
    }
    n
}

const GPL: &str = "C:/ffmpeg/bin/ffmpeg.exe";

#[test]
fn x265_variants_roundtrip() {
    let ff = Path::new(GPL);
    let cases: &[(&str, &str)] = &[
        ("x265_default.mkv", "log-level=error"),
        ("x265_slices.mkv", "log-level=error:slices=4"),
        ("x265_weight.mkv", "log-level=error:weightp=1:weightb=1:bframes=4:ref=4:b-pyramid=1"),
        ("x265_opengop.mkv", "log-level=error:keyint=15:open-gop=1:bframes=3"),
        ("x265_nosao_dbk.mkv", "log-level=error:no-sao=1:deblock=-2,1"),
        ("x265_scaling.mkv", "log-level=error:scaling-list=default"),
        ("x265_lossless.mkv", "log-level=error:lossless=1"),
        ("x265_444.mkv", "log-level=error"),
        ("x265_10bit.mkv", "log-level=error:bframes=8:rc-lookahead=10"),
        ("x265_rps.mkv", "log-level=error:bframes=3:b-adapt=2:ref=3:keyint=60"),
        ("x265_tmvp_off.mkv", "log-level=error:no-tmvp=1"),
        ("x265_vui.mkv", "log-level=error:display-window=16,8,32,24:overscan=show:videoformat=pal:colorprim=bt709:transfer=bt709:colormatrix=bt709:chromaloc=2:sar=4\\:3"),
    ];
    for (name, params) in cases {
        let pix = match *name {
            "x265_444.mkv" => "yuv444p",
            "x265_10bit.mkv" => "yuv420p10le",
            _ => "yuv420p",
        };
        if !ff.exists() {
            lemonteavideo_core::testsupport::skip_optional("GPL 版の FFmpeg (C:/ffmpeg) の x265");
            return;
        }
        let p = make(ff, name, &["-pix_fmt", pix, "-c:v", "libx265", "-x265-params", params]).unwrap_or_else(|| panic!("{name} を作れません"));
        let n = identity(&p);
        eprintln!("{name}: スライス {n}");
        assert!(n >= 60, "{name}: {n}");
    }
}

#[test]
fn nvenc_roundtrip() {
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    for (name, args) in [("nvenc_hevc.mkv", vec!["-c:v", "hevc_nvenc", "-bf", "3"]), ("nvenc_hevc_bref.mkv", vec!["-c:v", "hevc_nvenc", "-bf", "4", "-b_ref_mode", "middle", "-refs", "4"]), ("nvenc_hevc_wpp.mkv", vec!["-c:v", "hevc_nvenc", "-preset", "p7", "-weighted_pred", "1", "-bf", "0"])] {
        let Some(p) = make(&ff, name, &args) else {
            lemonteavideo_core::testsupport::skip_optional(&format!("NVENC ({name})"));
            continue;
        };
        let n = identity(&p);
        assert!(n >= 60, "{name}: {n}");
    }
}

/// タイルで符号化した映像（Intel の QSV。全部 I フレーム、3x2 のタイル、CTB の倍数でない大きさ）を切り出すと、
/// タイルの中（ループフィルタが境目をまたぐので、内側の境目から 8 画素を除く）は、元を切り抜いたものと同じ。
/// QSV がない PC では飛ばす
#[test]
fn qsv_tiles_extract() {
    use lemonteavideo_media::video::{OutFormat, VideoDecoder};
    let ff = lemonteavideo_media::ffmpeg_exe::find();
    let src = dir().join("qsv_3x2.mkv");
    let ok = std::process::Command::new(&ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-init_hw_device", "qsv=qs", "-f", "lavfi", "-i", "testsrc2=s=1000x500:r=30:d=1", "-vf", "format=nv12", "-c:v", "hevc_qsv", "-tile_cols", "3", "-tile_rows", "2", "-g", "1"])
        .arg(&src)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        lemonteavideo_core::testsupport::skip_optional("QSV");
        return;
    }
    let out = dir().join("qsv_3x2_split.mkv");
    // タイルの境目をまたぐループフィルタがあるので、ふつうは断る。前からある出力は残る
    std::fs::write(&out, b"keep").unwrap();
    assert!(split_file(&src, &out, &mut |_| {}).is_err());
    assert_eq!(std::fs::read(&out).unwrap(), b"keep");
    // 入力と同じファイルには書かない
    let size = std::fs::metadata(&src).unwrap().len();
    assert!(split_file_ex(&src, &src, true, &mut |_| {}).is_err());
    assert_eq!(std::fs::metadata(&src).unwrap().len(), size);
    let r = split_file_ex(&src, &out, true, &mut |_| {}).unwrap();
    assert_eq!((r.cols, r.rows, r.width, r.height, r.frames), (3, 2, 1000, 500, 30));
    let l = lemonteavideo_media::tiles::layout(&out).unwrap();
    assert_eq!((l.width, l.height), (1000, 500));
    let mut full = VideoDecoder::open_with(&src, 1000, 500, OutFormat::Yuv420p, false).unwrap();
    let mut tiles: Vec<_> = l.tiles.iter().map(|t| VideoDecoder::open_stream(&out, Some(t.stream_index), t.width, t.height, OutFormat::Yuv420p, false, false).unwrap()).collect();
    for _ in 0..30 {
        let f = full.next_frame().unwrap().unwrap();
        for (d, t) in tiles.iter_mut().zip(&l.tiles) {
            let g = d.next_frame().unwrap().unwrap();
            assert_eq!((g.width, g.height), (t.width, t.height));
            for y in 8..t.height - 8 {
                for x in 8..t.width - 8 {
                    let a = f.data[((t.y + y) * 1000 + t.x + x) as usize];
                    let b = g.data[(y * t.width + x) as usize];
                    assert_eq!(a, b, "タイル ({}, {}) の ({x}, {y}) が違う", t.col, t.row);
                }
            }
        }
    }
}

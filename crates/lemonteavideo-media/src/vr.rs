//! VR の動画のメタデータを、ファイルから読む・ファイルに書く。メタデータがないと、サイトや再生するソフトは、VR の動画を平らな絵としてそのまま見せる。
//!
//! メタデータには 2 つの形があり、両方入れてよい (食い違えば V2 が優先):
//! - V2 (Spherical Video V2 RFC): MP4・MOV では映像の形式の箱 (hvc1 など) の中の `st3d` (立体の並び) と `sv3d` (範囲)、MKV・WebM では同じ意味の要素
//! - V1: MP4・MOV の映像のトラックの中の `uuid` の箱に入れた XML の文
//!
//! 読むのは FFmpeg に任せる (`read`)。書くのは、MKV・WebM では FFmpeg の書き手 (`mark`)、MP4・MOV では、書き終えたファイルの目次 (moov) を
//! このアプリで直す (`stamp`): FFmpeg は、`-strict unofficial` を付けないと何も書かず、付けても V1 は書かない。MOV では、別の決まり (`vexu`) の、
//! 中身のない立体のメタデータまで書いてしまう。両方の形で書くのは、VR180 Creator と同じ (YouTube が受け付けることを確かめられている形)。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use ff::ffi;
use lemonteavideo_core::vr::{Eyes, Vr};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// メタデータを書いたソフトの名前
const BY: &str = "LemonTea Video Tool";
/// V1 の `uuid` の箱の番号
const V1: [u8; 16] = [0xff, 0xcc, 0x82, 0x63, 0xf8, 0x55, 0x4a, 0x93, 0x88, 0x14, 0x58, 0x7a, 0x02, 0x52, 0x1f, 0xdd];
/// 端から 4 分の 1 (0.32 の固定小数点)。180 度の絵は、360 度の左右 4 分の 1 ずつを除いた所
const QUARTER: u32 = 1 << 30;

fn err(s: impl Into<String>) -> MediaError {
    MediaError::Other(s.into())
}

// ---------------------------------------------------------------------------
// 読む・FFmpeg の書き手に渡す
// ---------------------------------------------------------------------------

/// 映像のストリームに付いたメタデータ (VR の動画でなければ None)。立体なだけの平らな動画・立方体・魚眼の並びは None
///
/// # Safety
/// `par` は、開いている入力のストリームのもの
pub unsafe fn read(par: *const ffi::AVCodecParameters) -> Option<Vr> {
    use ffi::AVPacketSideDataType::{AV_PKT_DATA_SPHERICAL, AV_PKT_DATA_STEREO3D};
    use ffi::AVSphericalProjection::*;
    let (sd, n) = unsafe { ((*par).coded_side_data, (*par).nb_coded_side_data) };
    if sd.is_null() || n <= 0 {
        return None;
    }
    let get = |t, size: usize| {
        let d = unsafe { ffi::av_packet_side_data_get(sd, n, t) };
        (!d.is_null() && unsafe { (*d).size as usize } >= size).then(|| unsafe { (*d).data })
    };
    let s = unsafe { &*get(AV_PKT_DATA_SPHERICAL, std::mem::size_of::<ffi::AVSphericalMapping>())?.cast::<ffi::AVSphericalMapping>() };
    let part = |b: u32| b as f64 / u32::MAX as f64;
    let half = match s.projection {
        AV_SPHERICAL_EQUIRECTANGULAR => false,
        AV_SPHERICAL_HALF_EQUIRECTANGULAR => true,
        AV_SPHERICAL_EQUIRECTANGULAR_TILE => (part(s.bound_left) + part(s.bound_right) - 0.5).abs() < 0.03,
        _ => return None,
    };
    let eyes = get(AV_PKT_DATA_STEREO3D, 4).map_or(Eyes::One, |d| match unsafe { (*d.cast::<ffi::AVStereo3D>()).type_ } {
        ffi::AVStereo3DType::AV_STEREO3D_TOPBOTTOM => Eyes::TopBottom,
        ffi::AVStereo3DType::AV_STEREO3D_SIDEBYSIDE => Eyes::LeftRight,
        _ => Eyes::One,
    });
    Some(Vr::of(half, eyes))
}

/// `path` のストリーム `streams` (ファイルの中の番号) のうち、最初に見つかったメタデータ
pub fn of(path: &Path, streams: &[usize]) -> Option<Vr> {
    init();
    let input = ff::format::input(path).ok()?;
    // SAFETY: 開いている入力のストリーム
    streams.iter().find_map(|s| unsafe { read(input.stream(*s)?.parameters().as_ptr()) })
}

/// 1.0.1 までに保存したプロジェクトの素材のうち、ファイルのメタデータを読んでいない動画: (素材の ID, ファイル, 映像の番号)。
/// 1.0.1 まではメタデータを書いていないので、「メタデータなし」と「調べていない」の区別がない (`before_vr_marks`)
pub fn unread(p: &lemonteavideo_core::Project) -> Vec<(String, String, usize)> {
    if !lemonteavideo_core::project::before_vr_marks(&p.app_version) {
        return Vec::new();
    }
    let video = |m: &lemonteavideo_core::Media| m.info.as_ref()?.video.as_ref().filter(|v| !v.still && !v.vr.is_vr()).map(|v| v.stream_index as usize);
    p.media.iter().filter_map(|m| Some((m.id.clone(), m.path.clone(), video(m)?))).collect()
}

/// `unread` のメタデータを読んで、プロジェクトの素材に入れる (画面のないとき。画面では、裏で読んで `Editor::register_vr`)
pub fn read_marks(p: &mut lemonteavideo_core::Project) {
    for (id, path, stream) in unread(p) {
        let Some(vr) = of(Path::new(&path), &[stream]).filter(|v| v.is_vr()) else { continue };
        if let Some(v) = p.media.iter_mut().find(|m| m.id == id).and_then(|m| m.info.as_mut()?.video.as_mut()) {
            v.vr = vr;
        }
    }
}

/// 書き手に渡す映像のメタデータを `vr` にする (平らなら消す)。MKV・WebM の書き手が、ファイルに書く
///
/// # Safety
/// `par` は、作ったばかりの出力のストリームのもの
pub unsafe fn mark(par: &mut ffi::AVCodecParameters, vr: Vr) -> Result<()> {
    use ffi::AVPacketSideDataType::{AV_PKT_DATA_SPHERICAL, AV_PKT_DATA_STEREO3D};
    unsafe {
        for t in [AV_PKT_DATA_SPHERICAL, AV_PKT_DATA_STEREO3D] {
            if !par.coded_side_data.is_null() {
                ffi::av_packet_side_data_remove(par.coded_side_data, &mut par.nb_coded_side_data, t);
            }
        }
        if !vr.is_vr() {
            return Ok(());
        }
        // `add` が受け取った置き場は、codecpar と一緒に解放される
        let mut add = |t, data: *mut u8, size: usize| {
            if data.is_null() || ffi::av_packet_side_data_add(&mut par.coded_side_data, &mut par.nb_coded_side_data, t, data.cast(), size as _, 0).is_null() {
                ffi::av_free(data.cast());
                return Err(err(tr!("メモリが足りません")));
            }
            Ok(())
        };
        let mut size = 0;
        let s = ffi::av_spherical_alloc(&mut size);
        if let Some(s) = s.as_mut() {
            s.projection = if vr.half() { ffi::AVSphericalProjection::AV_SPHERICAL_EQUIRECTANGULAR_TILE } else { ffi::AVSphericalProjection::AV_SPHERICAL_EQUIRECTANGULAR };
            if vr.half() {
                (s.bound_left, s.bound_right) = (QUARTER, QUARTER);
            }
        }
        add(AV_PKT_DATA_SPHERICAL, s.cast(), size as usize)?;
        let mut size = 0;
        let s = ffi::av_stereo3d_alloc_size(&mut size);
        if let Some(s) = s.as_mut() {
            s.type_ = match vr.eyes() {
                Eyes::One => ffi::AVStereo3DType::AV_STEREO3D_2D,
                Eyes::TopBottom => ffi::AVStereo3DType::AV_STEREO3D_TOPBOTTOM,
                Eyes::LeftRight => ffi::AVStereo3DType::AV_STEREO3D_SIDEBYSIDE,
            };
        }
        add(AV_PKT_DATA_STEREO3D, s.cast(), size as usize)
    }
}

// ---------------------------------------------------------------------------
// MP4・MOV の目次を直す
// ---------------------------------------------------------------------------

/// 名前で、MP4・MOV か (`stamp` で書けるもの)
pub fn is_mp4(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["mp4", "mov", "m4v"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// メタデータを書ける入れ物か (名前の拡張子で)
pub fn can_hold(ext: &str) -> bool {
    ["mp4", "mov", "m4v", "mkv", "webm"].iter().any(|x| ext.eq_ignore_ascii_case(x))
}

/// 書き終えた動画 `path` のメタデータを `vr` にする。もう同じなら何もしない。MP4・MOV は目次を直すだけ、MKV・WebM は、違うときだけ写し直す
/// (`remux` で写すときは、はじめから付ける。これは、ffmpeg.exe が書いたもののため)
pub fn set(path: &Path, vr: Vr, cancel: &std::sync::atomic::AtomicBool) -> Result<()> {
    // 音声だけのファイルには、付ける所がない
    if crate::probe::probe(path).is_ok_and(|i| i.video.is_none()) {
        return Ok(());
    }
    if is_mp4(path) {
        return stamp(path, vr);
    }
    let streams = crate::remux::all_streams(path)?;
    if of(path, &streams).unwrap_or_default() == vr {
        return Ok(());
    }
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    if !can_hold(&ext) {
        return if vr.is_vr() { Err(err(tf!("{} には、VR のメタデータを付けられません", ext.to_uppercase()))) } else { Ok(()) };
    }
    let work = crate::cut::WorkDir::beside(path)?;
    let tmp = work.file(&format!("vr.{ext}"));
    let order: Vec<(usize, usize)> = streams.iter().map(|s| (0, *s)).collect();
    let opts = crate::remux::Options { vr: Some(vr), ..Default::default() };
    // 時刻はそのまま (頭の 0 より前の音声などを、そろえ直さない)
    crate::remux::copy(&[crate::remux::Input { path: path.to_path_buf(), zero: Some(0.0), ..Default::default() }], &order, &tmp, opts, cancel, &mut |_| {})?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// 箱 1 つ: 種類・中身の始まり・終わり (`d` の中の位置)
#[derive(Clone, Copy)]
struct Bx {
    kind: [u8; 4],
    start: usize,
    body: usize,
    end: usize,
}

/// `d` の `from`〜`to` に並ぶ箱。壊れていたら、そこまで
fn boxes(d: &[u8], from: usize, to: usize) -> Vec<Bx> {
    let mut v = Vec::new();
    let mut p = from;
    while p + 8 <= to {
        let n = u32::from_be_bytes(d[p..p + 4].try_into().unwrap()) as usize;
        let kind = d[p + 4..p + 8].try_into().unwrap();
        let (n, head) = match n {
            0 => (to - p, 8),
            1 if p + 16 <= to => (u64::from_be_bytes(d[p + 8..p + 16].try_into().unwrap()) as usize, 16),
            n => (n, 8),
        };
        if n < head || n > to - p {
            break;
        }
        v.push(Bx { kind, start: p, body: p + head, end: p + n });
        p += n;
    }
    v
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

/// 版と旗の付いた箱
fn full(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    boxed(kind, &[&[0; 4], body].concat())
}

/// V2 の箱 (`st3d` と `sv3d`)
fn v2(vr: Vr) -> Vec<u8> {
    let mode = match vr.eyes() {
        Eyes::One => 0,
        Eyes::TopBottom => 1,
        Eyes::LeftRight => 2,
    };
    let side = if vr.half() { QUARTER } else { 0 };
    let bounds: Vec<u8> = [0, 0, side, side].iter().flat_map(|b: &u32| b.to_be_bytes()).collect();
    let proj = [full(b"prhd", &[0; 12]), full(b"equi", &bounds)].concat();
    let sv3d = [full(b"svhd", format!("{BY}\0").as_bytes()), boxed(b"proj", &proj)].concat();
    [full(b"st3d", &[mode]), boxed(b"sv3d", &sv3d)].concat()
}

/// V1 の箱。`w`・`h` は映像の大きさ
fn v1(vr: Vr, (w, h): (u32, u32)) -> Vec<u8> {
    let mut x = String::from("<?xml version=\"1.0\"?><rdf:SphericalVideo\nxmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"\nxmlns:GSpherical=\"http://ns.google.com/videos/1.0/spherical/\">");
    let mut add = |k: &str, v: &str| x.push_str(&format!("<GSpherical:{k}>{v}</GSpherical:{k}>"));
    add("Spherical", "true");
    add("Stitched", "true");
    add("StitchingSoftware", BY);
    add("ProjectionType", "equirectangular");
    match vr.eyes() {
        Eyes::One => {}
        Eyes::TopBottom => add("StereoMode", "top-bottom"),
        Eyes::LeftRight => add("StereoMode", "left-right"),
    }
    if vr.half() {
        // 前半分だけの絵を、横が倍の 360 度の絵の真ん中とみなす
        for (k, n) in [("CroppedAreaLeftPixels", w / 2), ("CroppedAreaTopPixels", 0), ("CroppedAreaImageWidthPixels", w), ("CroppedAreaImageHeightPixels", h), ("FullPanoWidthPixels", w * 2), ("FullPanoHeightPixels", h)] {
            add(k, &n.to_string());
        }
    }
    x.push_str("</rdf:SphericalVideo>");
    boxed(b"uuid", &[&V1[..], x.as_bytes()].concat())
}

/// 映像の形式の箱 (hvc1 など) `d` のメタデータを `vr` にしたもの
fn sample_entry(d: &[u8], vr: Vr) -> Vec<u8> {
    // 大きさ・種類のあと 78 バイトは決まった項目で、そのうしろに箱が並ぶ
    const FIXED: usize = 86;
    let inner = boxes(d, FIXED, d.len());
    let mut out = d[..FIXED.min(d.len())].to_vec();
    let mut add = vr.is_vr().then(|| v2(vr));
    // 復号に要る箱 (hvcC など) のすぐ後ろ、画素の形・色の箱の前に入れる決まり
    let config = |k: &[u8; 4]| k[3] == b'C' || k == b"esds" || k == b"glbl";
    if !inner.first().is_some_and(|b| config(&b.kind)) {
        out.extend(add.take().unwrap_or_default());
    }
    for b in &inner {
        // `vexu`・`hfov` は、1 枚に両目を並べた映像では使わない、別の立体の決まり
        if ![b"st3d", b"sv3d", b"vexu", b"hfov"].contains(&&b.kind) {
            out.extend_from_slice(&d[b.start..b.end]);
        }
        if config(&b.kind) {
            out.extend(add.take().unwrap_or_default());
        }
    }
    let rest = inner.last().map_or(FIXED.min(d.len()), |b| b.end);
    out.extend_from_slice(&d[rest..]);
    let n = out.len() as u32;
    out[..4].copy_from_slice(&n.to_be_bytes());
    out
}

/// 目次 `moov` (箱の全体) の、映像のトラックのメタデータを `vr` にしたもの。映像がなければ None
fn moov_with(moov: &[u8], vr: Vr) -> Option<Vec<u8>> {
    /// 箱 `b` の中身を作り直す: `path` の先の箱を `f` で置き換える
    fn within(d: &[u8], b: Bx, path: &[[u8; 4]], f: &dyn Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
        let Some((next, rest)) = path.split_first() else { return f(&d[b.start..b.end]) };
        // stsd は、版と数の 8 バイトのあとに並ぶ
        let skip = if &b.kind == b"stsd" { 8 } else { 0 };
        let mut body = d[b.body..b.body + skip].to_vec();
        let mut done = false;
        for c in boxes(d, b.body + skip, b.end) {
            // `****` は、最初のもの (種類を問わない)
            if !done && (c.kind == *next || next == b"****") {
                body.extend(within(d, c, rest, f));
                done = true;
            } else {
                body.extend_from_slice(&d[c.start..c.end]);
            }
        }
        boxed(&b.kind, &body)
    }
    let top = *boxes(moov, 0, moov.len()).first().filter(|b| &b.kind == b"moov")?;
    let child = |b: Bx, k: &[u8; 4]| boxes(moov, b.body, b.end).into_iter().find(|c| &c.kind == k);
    let mut body = Vec::with_capacity(moov.len() + 2048);
    let mut found = false;
    for t in boxes(moov, top.body, top.end) {
        let video = &t.kind == b"trak" && child(t, b"mdia").and_then(|m| child(m, b"hdlr")).is_some_and(|h| moov.get(h.body + 8..h.body + 12) == Some(b"vide"));
        if !video || found {
            body.extend_from_slice(&moov[t.start..t.end]);
            continue;
        }
        // 映像の大きさ (形式の箱に書かれたもの)
        let entry = child(t, b"mdia").and_then(|x| child(x, b"minf")).and_then(|x| child(x, b"stbl")).and_then(|x| child(x, b"stsd")).map(|x| x.body + 8)?;
        let size = moov.get(entry + 32..entry + 36).map(|b| (u16::from_be_bytes([b[0], b[1]]) as u32, u16::from_be_bytes([b[2], b[3]]) as u32))?;
        found = true;
        let new = within(moov, t, &[*b"mdia", *b"minf", *b"stbl", *b"stsd", *b"****"], &|d| sample_entry(d, vr));
        let mut trak = Vec::new();
        for c in boxes(&new, 8, new.len()) {
            if !(&c.kind == b"uuid" && new[c.body..c.end].starts_with(&V1)) {
                trak.extend_from_slice(&new[c.start..c.end]);
            }
        }
        if vr.is_vr() {
            trak.extend(v1(vr, size));
        }
        body.extend(boxed(b"trak", &trak));
    }
    found.then(|| boxed(b"moov", &body))
}

/// MP4・MOV のメタデータを `vr` にする (平らなら消す)。直すのは目次だけで、映像と音声の中身は動かさない (大きなファイルでも、すぐ終わる)。
/// 目次が先頭にあって入りきらなければ、今の目次を空き (`free`) にして、新しい目次を終わりに書く
pub fn stamp(path: &Path, vr: Vr) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(path)?;
    let len = f.metadata()?.len();
    let head = |f: &mut File, p: u64| -> std::io::Result<Option<([u8; 4], u64, u64)>> {
        if p + 8 > len {
            return Ok(None);
        }
        let mut b = [0; 16];
        f.seek(SeekFrom::Start(p))?;
        f.read_exact(&mut b[..8])?;
        let mut n = u32::from_be_bytes(b[..4].try_into().unwrap()) as u64;
        let mut h = 8;
        if n == 1 {
            f.read_exact(&mut b[8..])?;
            (n, h) = (u64::from_be_bytes(b[8..].try_into().unwrap()), 16);
        }
        if n == 0 {
            n = len - p;
        }
        Ok((n >= h && n <= len - p).then_some((b[4..8].try_into().unwrap(), p, n)))
    };
    let (mut p, mut moov, mut open) = (0, None, false);
    while let Some((k, at, n)) = head(&mut f, p)? {
        if &k == b"moov" {
            moov = Some((at, n));
        }
        p = at + n;
        // 大きさを書かずに「終わりまで」とした箱があると、後ろに足せない
        open = p == len && { let mut b = [0; 4]; f.seek(SeekFrom::Start(at))?; f.read_exact(&mut b)?; b == [0; 4] };
    }
    let (at, n) = moov.ok_or_else(|| err(tr!("動画のインデックス (moov) が見つかりません")))?;
    let mut old = vec![0; n as usize];
    f.seek(SeekFrom::Start(at))?;
    f.read_exact(&mut old)?;
    let new = moov_with(&old, vr).ok_or_else(|| err(tr!("映像ストリームがありません")))?;
    if new == old {
        return Ok(());
    }
    // 後ろに続く空き
    let mut room = n;
    while let Some((_, _, m)) = head(&mut f, at + room)?.filter(|x| &x.0 == b"free" || &x.0 == b"skip") {
        room += m;
    }
    let need = new.len() as u64;
    f.seek(SeekFrom::Start(at))?;
    if at + room >= len {
        f.write_all(&new)?;
        f.set_len(at + need)?;
    } else if need == room || need + 8 <= room {
        f.write_all(&new)?;
        if room > need {
            f.write_all(&((room - need).min(u32::MAX as u64) as u32).to_be_bytes())?;
            f.write_all(b"free")?;
        }
    } else if open {
        return Err(err(tr!("この動画には、VR のメタデータを付けられません")));
    } else {
        // 先に終わりへ書いてから、今の目次を空きにする (途中で止まっても、元の目次で読める)
        f.seek(SeekFrom::End(0))?;
        f.write_all(&new)?;
        f.flush()?;
        f.seek(SeekFrom::Start(at + 4))?;
        f.write_all(b"free")?;
    }
    f.flush()?;
    Ok(())
}

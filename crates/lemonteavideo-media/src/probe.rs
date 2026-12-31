use crate::{Result, init, rational};
use ffmpeg_next as ff;
use lemonteavideo_core::{AudioInfo, MediaInfo, Rational, VideoInfo};
use std::path::Path;

/// メディアファイルの情報を取得する。映像は、素材に選んだ映像トラック（`source_fx` に登録したもの）か、いちばん良いもの
pub fn probe(path: &Path) -> Result<MediaInfo> {
    probe_fx(path, crate::source_fx::lookup(path).as_ref())
}

/// 静止画か: 画像用のデマルチプレクサー（image2 / png_pipe / jpeg_pipe ...）で読まれたもの（`fmt_name` は、その名前）。
/// jpeg_mpf は、縮小版や HDR 用の絵も一緒に入った JPEG（多くのデジカメとスマートフォンの写真）。
/// AVIF・HEIF は動画と同じデマルチプレクサー（mov）で読まれるので、拡張子で静止画とする
pub(crate) fn is_image(fmt_name: &str, path: &Path) -> bool {
    matches!(fmt_name, "image2" | "jpeg_mpf") || fmt_name.ends_with("_pipe") || matches!(path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("avif" | "heic" | "heif"))
}

/// `probe` の、素材の処理 `fx`（映像トラックの指定・手で指定したタイルの並び）で読むもの
pub fn probe_fx(path: &Path, fx: Option<&lemonteavideo_core::SourceFx>) -> Result<MediaInfo> {
    let mut i = probe_stream(path, fx.and_then(|f| f.video_stream).map(|v| v as usize))?;
    // 手で指定したタイル: 映像はつないだ 1 本（1 枚目のタイルの情報を全体の大きさにしたもの）
    if let Some(l) = fx.and_then(|f| f.tiles).and_then(|g| crate::tiles::manual_layout_of(path, g)) {
        if let Some(t0) = i.video_tracks.iter().find(|t| t.stream_index == l.first().stream_index) {
            i.video = Some(VideoInfo { width: l.width, height: l.height, ..t0.clone() });
            i.video_tracks.clear();
        }
    }
    Ok(i)
}

/// ファイルの映像トラックの一覧（カバーの画像は除く。ファイルの中の並び）
pub fn video_streams(path: &Path) -> Result<Vec<VideoInfo>> {
    let i = probe_stream(path, None)?;
    Ok(if i.video_tracks.len() > 1 { i.video_tracks } else { i.video.into_iter().collect() })
}

/// 映像の、ふだんは使わない見せ方の情報（`picture_flags`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PictureFlags {
    /// 時計回りに回して見せる角度（0・90・180・270。スマートフォンの縦撮りなど）。このアプリの動画編集は、回さずに読む
    pub turn: i32,
    /// `turn` だけ回したあとに、左右を反転して見せる（鏡写しの印。上下の反転は、180 度回して左右を反転したもの）
    pub mirror: bool,
    /// 明るさがフルレンジ（0〜255）
    pub full_range: bool,
    /// 入れ物に切り抜きの印がある（MKV の PixelCrop、MP4・MOV の clap）。ffmpeg.exe は、何も指定しなければ切り抜いて読む
    pub crop: bool,
    /// 立体（3D・VR の左右や上下）のメタデータがある（コンテナか、映像の中に。`stereo_marks`）
    pub stereo: bool,
    /// コンテナと映像の中の両方にあるとき、ffmpeg.exe で読む前に、映像の中のほうを外すビットストリームフィルター
    pub stereo_twice: Option<&'static str>,
}

impl PictureFlags {
    /// ffmpeg.exe に、映像 `stream` をこのアプリと同じ絵で読ませる引数（入力の前に置く）
    pub fn input_args(&self, stream: usize) -> Vec<String> {
        let mut a = Vec::new();
        // 切り抜きの印のとおりに切り抜かせない（このアプリは切り抜かずに読み、大きさ・位置も、切り抜く前の絵で決める）
        if self.crop {
            a.extend(["-apply_cropping", "codec"].map(String::from));
        }
        if let Some(f) = self.stereo_twice {
            a.extend([format!("-bsf:{stream}"), f.to_string()]);
            // H.264 は、途中から読むときの目印（回復点の SEI）も外れる。なくても、読み始めた所から絵を出させる
            if f == H264_TWICE {
                a.extend([format!("-flags:{stream}"), "+output_corrupt".to_string()]);
            }
        }
        a
    }
}

/// 立体のメタデータの入っている単位（H.264・H.265・H.266 の SEI、MPEG-2 のユーザーデータ）を外すビットストリームフィルター。
/// H.264 を読むときは、最初の絵より前に見せる絵も落とす: オープン GOP の途中から始まると、参照する絵がなくて崩れている（回復点の SEI が
/// あれば、デコーダーが落とすもの）
const H264_TWICE: &str = "filter_units=remove_types=6,noise=drop=lt(pts\\,startpts)";
const MPEG2_USER_DATA: &str = "filter_units=remove_types=178";

/// `encoder` が、コマに付いた立体のメタデータを映像の中にも書くものなら、できた映像からそれを外すビットストリームフィルター
pub fn stereo_filter(encoder: &str) -> Option<&'static str> {
    match encoder {
        "libx264" | "libx264rgb" => Some("filter_units=remove_types=6"),
        "mpeg2video" => Some(MPEG2_USER_DATA),
        _ => None,
    }
}

/// 映像の最初のコマに付く、立体のメタデータの数（コンテナのものと、映像の中のもの）と、映像の中のものを外して読むビットストリームフィルター。
/// 2 つあると、ffmpeg.exe（9.1 まで）は「File exists」と言って、そこでやめてしまう。3D 映画の MKV に多い。
/// 映像の中に書く所のない形式・読めない映像なら None
fn stereo_marks(ictx: &mut ff::format::context::Input, stream: usize) -> Option<(usize, &'static str)> {
    use ff::codec::Id;
    let par = ictx.stream(stream)?.parameters();
    let filter = match par.id() {
        Id::H264 => H264_TWICE,
        Id::HEVC => "filter_units=remove_types=39-40",
        Id::VVC => "filter_units=remove_types=23-24",
        Id::MPEG2VIDEO => MPEG2_USER_DATA,
        _ => return None,
    };
    let mut dec = ff::codec::context::Context::from_parameters(par).ok()?.decoder().video().ok()?;
    let mut frame = ff::frame::Video::empty();
    // FFmpeg で読めない映像（32K の HEVC など）で、大きなファイルを終わりまで読まないように
    const ENOUGH: usize = 100;
    const BROKEN: usize = 5;
    let mut packets = ictx.packets().filter(|(s, _)| s.index() == stream).map(|(_, p)| p).take(ENOUGH);
    let mut broken = 0;
    loop {
        let sent = match packets.next() {
            Some(p) => dec.send_packet(&p),
            None => dec.send_eof(),
        };
        if dec.receive_frame(&mut frame).is_ok() {
            break;
        }
        broken += matches!(sent, Err(e) if e != ff::Error::Other { errno: ff::error::EAGAIN }) as usize;
        // 全部送っても出てこない
        if sent == Err(ff::Error::Eof) || broken >= BROKEN {
            return None;
        }
    }
    // SAFETY: 受け取ったコマに付いている情報の一覧を読むだけ
    let marks = unsafe {
        let f = &*frame.as_ptr();
        (0..f.nb_side_data as usize).filter(|i| (**f.side_data.add(*i)).type_ == ff::ffi::AVFrameSideDataType::AV_FRAME_DATA_STEREO3D).count()
    };
    Some((marks, filter))
}

/// 画素の形式 `name` が RGB か（色の一覧を持つ pal8 も）。YUV にするときは、色の行列を決めて変換する（ffmpeg.exe に任せると BT.601 になる）
pub fn is_rgb(name: &str) -> bool {
    // (`VideoInfo::pix_fmt` は、FFmpeg の名前と少し違うものがある: bgr0 は bgrz)
    ["rgb", "bgr", "gbr"].iter().any(|k| name.contains(k)) || name == "pal8"
}

/// 時刻の途中が飛ぶことのある形式（MPEG-TS・PS）か。ffmpeg.exe は、この形式だけ、**その回に使うトラック**のいちばん早い時刻を 0 にする。
/// 映像と音声を別々の回で読むと、始まりの差が消えてずれるので、使わないトラックも選んでおく
pub fn restarts_clock(path: &Path) -> bool {
    crate::init();
    // SAFETY: 開いた入力の形式の表を読むだけ
    ff::format::input(path).is_ok_and(|i| unsafe { (*(*i.as_ptr()).iformat).flags & ff::ffi::AVFMT_TS_DISCONT as i32 != 0 })
}

/// 映像 `stream` のパケット: (キーフレームか, 大きさ)。短いファイル向け（全部を読む）
pub fn packet_sizes(path: &Path, stream: usize) -> Result<Vec<(bool, u64)>> {
    crate::init();
    let mut input = ff::format::input(path)?;
    Ok(input.packets().filter(|(s, _)| s.index() == stream).map(|(_, p)| (p.is_key(), p.size() as u64)).collect())
}

/// 映像の中身が 1 コマでも入っているか (見つかるまで読むだけなので、大きなファイルでもすぐ終わる)
pub fn has_picture(path: &Path) -> bool {
    crate::init();
    let Ok(mut input) = ff::format::input(path) else { return false };
    let found = input.packets().any(|(s, p)| s.parameters().medium() == ff::media::Type::Video && p.size() > 0);
    found
}

/// 映像ストリーム `stream` の `PictureFlags`
pub fn picture_flags(path: &Path, stream: usize) -> Result<PictureFlags> {
    crate::init();
    let mut ictx = ff::format::input(path)?;
    let Some(st) = ictx.stream(stream) else { return Ok(PictureFlags::default()) };
    // SAFETY: 開いている入力のストリームの項目と、その付属の情報を読むだけ
    let mut flags = unsafe {
        use ff::ffi;
        let par = st.parameters();
        let par = &*par.as_ptr();
        let list = if par.coded_side_data.is_null() { &[][..] } else { std::slice::from_raw_parts(par.coded_side_data, par.nb_coded_side_data.max(0) as usize) };
        let turn = crate::turn::of_stream(par);
        let full = par.color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG || (par.format >= 0 && {
            let name = ffi::av_get_pix_fmt_name(std::mem::transmute::<i32, ffi::AVPixelFormat>(par.format));
            !name.is_null() && std::ffi::CStr::from_ptr(name).to_bytes().starts_with(b"yuvj")
        });
        let has = |t| list.iter().any(|d| d.type_ == t);
        let crop = has(ffi::AVPacketSideDataType::AV_PKT_DATA_FRAME_CROPPING);
        let stereo = has(ffi::AVPacketSideDataType::AV_PKT_DATA_STEREO3D);
        PictureFlags { turn: turn.degrees as i32, mirror: turn.mirror, full_range: full, crop, stereo, stereo_twice: None }
    };
    if let Some((marks, filter)) = stereo_marks(&mut ictx, stream) {
        flags.stereo_twice = (flags.stereo && marks > 1).then_some(filter);
        flags.stereo |= marks > 0;
    }
    Ok(flags)
}

/// 曲のジャケットなど、カバーの画像か
pub(crate) fn is_cover(s: &ff::format::stream::Stream) -> bool {
    // SAFETY: Stream が有効な間だけ読む
    unsafe { (*s.as_ptr()).disposition & ff::ffi::AV_DISPOSITION_ATTACHED_PIC as i32 != 0 }
}

/// 映像トラックか（カバーの画像・大きさの分からないものは除く）
pub(crate) fn is_video_track(s: &ff::format::stream::Stream) -> bool {
    // SAFETY: Stream が有効な間だけ読む
    let w = unsafe { (*s.parameters().as_ptr()).width };
    s.parameters().medium() == ff::media::Type::Video && !is_cover(s) && w > 0
}

/// `probe` の、映像トラック `video_stream`（ファイルの中のストリームの番号。None・映像でなければいちばん良いもの）を使うもの
pub fn probe_stream(path: &Path, video_stream: Option<usize>) -> Result<MediaInfo> {
    init();
    // PNG は頭だけで調べる（画素まで読むと、大きな画像では 1 秒近く掛かって画面が止まる）
    if let Some(ictx) = png_head(path).and_then(open_png_head) {
        if let Ok(i) = probe_input(path, video_stream, ictx) {
            if i.video.as_ref().is_some_and(|v| v.width > 0 && v.height > 0 && v.pix_fmt != "none") {
                return Ok(i);
            }
        }
    }
    let mut i = probe_input(path, video_stream, crate::open_input(path)?)?;
    // SVG の大きさは描くときと同じ読み方で（FFmpeg は width・height のない SVG を 100x100 とする）
    if let Some(v) = i.video.as_mut().filter(|_| crate::svg::is_svg_path(path)) {
        if let Ok(t) = crate::svg::load(path) {
            (v.width, v.height) = crate::svg::size(&t);
        }
    }
    Ok(i)
}

/// PNG の頭（最初の IDAT の手前まで）に、空の IDAT と IEND を付けたもの。PNG でない・動く PNG (APNG)・形がおかしいときは None。
/// 大きさ・画素の形式・色の情報はすべて最初の IDAT の手前にある
fn png_head(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    /// 手前にある情報（ICC プロファイル・文字の情報など）の大きさの上限
    const MAX: usize = 16 << 20;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return None;
    }
    let mut f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut out = vec![0u8; 8];
    f.read_exact(&mut out).ok()?;
    if out != SIG {
        return None;
    }
    loop {
        let mut h = [0u8; 8];
        f.read_exact(&mut h).ok()?;
        let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
        match &h[4..8] {
            b"IDAT" => break,
            b"acTL" | b"IEND" => return None,
            _ => {}
        }
        if out.len() + len > MAX {
            return None;
        }
        out.extend_from_slice(&h);
        let at = out.len();
        out.resize(at + len + 4, 0);
        f.read_exact(&mut out[at..]).ok()?;
    }
    // 空の IDAT と IEND（それぞれ 長さ 0・名前・CRC）
    out.extend_from_slice(&[0, 0, 0, 0, b'I', b'D', b'A', b'T', 0x35, 0xaf, 0x06, 0x1e]);
    out.extend_from_slice(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]);
    Some(out)
}

fn open_png_head(head: Vec<u8>) -> Option<ff::format::context::Input> {
    let io = ff::format::context::StreamIo::from_read_seek_with_capacity(std::io::Cursor::new(head), 64 << 10).ok()?;
    ff::format::input_from_stream(io, Some("head.png"), None).ok()
}

fn probe_input(path: &Path, video_stream: Option<usize>, ictx: ff::format::context::Input) -> Result<MediaInfo> {
    let mut duration = if ictx.duration() > 0 {
        Rational::new(ictx.duration(), ff::ffi::AV_TIME_BASE as i64)
    } else {
        Rational::ZERO
    };
    let mut video = None;
    let mut audio = Vec::new();
    // すべての映像トラック（2 本以上のときだけ残す）
    let mut tracks: Vec<VideoInfo> = Vec::new();
    // ジャケットの付いた曲は、映像なし（開く側の `pick_video` は、前の版で置いたジャケットのクリップのために、ほかに映像がなければそれも返す）
    let best_video = crate::video::pick_video(&ictx, video_stream.map(|v| v as u32)).filter(|s| !is_cover(s)).map(|s| s.index());
    // FFmpeg に復号の部品がなくて飛ばした音声の、エラー
    let mut unreadable = None;
    // アルファマットのあるプロキシは、色の映像を透過付きとする
    let matte = crate::matte::file_of(&ictx, path).is_some();
    let fmt_name = ictx.format().name().to_string();
    let is_image_format = is_image(&fmt_name, path);
    for st in ictx.streams() {
        let params = st.parameters();
        let medium = params.medium();
        let ctx = ff::codec::context::Context::from_parameters(params)?;
        let codec_name = ctx.id().name().to_string();
        if st.duration() > 0 {
            if let Some(tb) = rational(st.time_base()) {
                let d = Rational::new(st.duration(), 1) + Rational::ZERO;
                let d = Rational::new(d.num() * tb.num(), tb.den());
                duration = duration.max(d);
            }
        }
        match medium {
            ff::media::Type::Video if Some(st.index()) == best_video || is_video_track(&st) => {
                // 静止画のカバーアート等は除外（attached_pic）。読めない別の映像トラックは飛ばす
                let dec = match ctx.decoder().video() {
                    Ok(d) => d,
                    Err(e) if Some(st.index()) == best_video => return Err(e.into()),
                    Err(_) => continue,
                };
                let r = frame_rate_of(&st).unwrap_or(Rational::integer(30));
                // 時刻の揺れが大きいと、推し量ったフレームレートが時刻の目盛り（90000/1・1000/1 など）になる。平均も分からなければ、パケットの時刻から
                let wild = is_wild(&st);
                let r = match rational(st.avg_frame_rate()) {
                    None if wild => crate::tiles::rate_from_packets(path, st.index()).map_or(Rational::integer(30), |r| usual_rate(r.as_f64())),
                    _ => r,
                };
                // ミリ秒の時刻のコンテナ（.mkv）の 60/1.001 は、時刻から推し量ったフレームレートが 19001/317 のように半端になる。
                // NTSC のフレームレートのごく近く（`near_ntsc`）なら正しい分数に（2997/100 のような小数で書いたものはそのまま）
                let r = match lemonteavideo_core::time::near_ntsc(r) {
                    Some(n) if r.den() % 100 != 0 => n,
                    _ => r,
                };
                let avg = rational(st.avg_frame_rate());
                let vfr = wild || avg.map(|a| (a.as_f64() - r.as_f64()).abs() / r.as_f64() > 0.002).unwrap_or(false);
                let pix_fmt = format!("{:?}", dec.format()).to_lowercase();
                let color_space = unsafe { color_space_of(st.parameters().as_ptr()) };
                let (scan, sample_aspect) = unsafe { scan_and_aspect(&st) };
                let lines = matches!(scan, Some(lemonteavideo_core::Scan::Interlaced(_)));
                let sample_aspect = lemonteavideo_core::source::hivision_aspect(dec.width(), dec.height(), lines, sample_aspect).or(sample_aspect);
                let v = VideoInfo {
                    stream_index: st.index() as u32,
                    audio_streams: Vec::new(),
                    codec: codec_name,
                    width: dec.width(),
                    height: dec.height(),
                    frame_rate: r,
                    still: is_image_format,
                    color_space,
                    alpha: if matte || ["yuva", "rgba", "argb", "bgra", "abgr", "gbrap", "ya8", "ya16"].iter().any(|k| pix_fmt.contains(k)) {
                        Some(lemonteavideo_core::AlphaMode::Straight)
                    } else {
                        None
                    },
                    pix_fmt,
                    vfr_suspected: vfr,
                    scan,
                    sample_aspect,
                    hdr: unsafe { hdr_mastering_of(st.parameters().as_ptr()) },
                    vr: unsafe { crate::vr::read(st.parameters().as_ptr()) }.unwrap_or_default(),
                    // SAFETY: 開いている入力のストリーム
                    turn: unsafe { crate::turn::of_stream(st.parameters().as_ptr()) },
                    fill: ictx.metadata().get("comment").and_then(crate::master::fill_of),
                };
                if is_video_track(&st) {
                    tracks.push(v.clone());
                }
                if Some(st.index()) == best_video {
                    video = Some(v);
                }
            }
            ff::media::Type::Audio => {
                // FFmpeg に復号の部品がない音声（iPhone の空間オーディオ、放送の AC-4・MPEG-H など）は飛ばす。1 本あるだけで、
                // 映像もほかの音声も使えなくならないように
                let dec = match ctx.decoder().audio() {
                    Ok(d) => d,
                    Err(e) => {
                        unreadable = Some(e);
                        continue;
                    }
                };
                audio.push(AudioInfo {
                    stream_index: st.index() as u32,
                    codec: codec_name,
                    channels: dec.channels() as u32,
                    sample_rate: dec.rate(),
                    title: st.metadata().get("title").map(|s| s.to_string()),
                });
            }
            _ => {}
        }
    }
    if let Some(e) = unreadable.filter(|_| video.is_none() && audio.is_empty()) {
        return Err(e.into());
    }
    // 静止画は 1 枚だけ（MPF の JPEG の縮小版・AVIF の透過の絵を、別の映像トラックとして重ねない）
    if is_image_format {
        // タイルに分けた写真（iPhone の HEIC など）は、組んだ 1 枚の大きさ
        if let Some(g) = crate::still::grid_of(&ictx) {
            if let Some(t) = tracks.iter().find(|t| t.stream_index as usize == g.first()).cloned().or(video.take()) {
                let (width, height) = g.size();
                // 向きは、組むときに直してある（`still::decode_grid`）
                video = Some(VideoInfo { width, height, still: true, turn: Default::default(), ..t });
            }
        } else if let Some(v) = video.as_mut().filter(|v| v.turn.is_none()) {
            v.turn = crate::turn::of_photo(path);
        }
        tracks.clear();
    }
    // MPEG-PS の時刻の飛びを詰めたら、詰めた長さ（`timemap`。FFmpeg の変換で作るプロキシと同じ長さ）
    if let Some(m) = crate::timemap::for_input(&ictx) {
        duration = Rational::new((m.duration * 90000.0).round() as i64, 90000);
    }
    // タイルの素材（`tiles`）: 映像はタイルをつないだ 1 本（左上のタイルの情報を全体の大きさにしたもの）
    if video_stream.is_none() {
        if let Some(l) = crate::tiles::layout_of_input(&ictx) {
            if let Some(t0) = tracks.iter().find(|t| t.stream_index == l.first().stream_index) {
                video = Some(VideoInfo { width: l.width, height: l.height, turn: Default::default(), ..t0.clone() });
                tracks.clear();
            }
        }
    }
    // FFmpeg が 1 枚の大きさを読めなかったタイル付きの HEVC（32K など。FFmpeg の 1 枚の上限を超える）: 大きさと形式は SPS から
    if let Some(v) = video.as_mut().filter(|v| v.codec == "hevc" && (v.width == 0 || v.height == 0)) {
        if let Some((w, h, pix)) = crate::tiles::hevc_picture_of_input(&ictx) {
            v.width = w;
            v.height = h;
            v.pix_fmt = pix;
            if v.hdr.is_none() && v.color_space == Some(lemonteavideo_core::ColorSpace::Bt2020Pq) {
                v.hdr = crate::tiles::hdr_from_packets(path, v.stream_index as usize);
            }
            // フレームレートも分からない（MKV の時刻の目盛り 1/1000 などになる）ことがあるので、パケットの時刻から見積もる
            // （このアプリでつないだファイルは、フレームレートを入れ物に書いてある）
            if v.frame_rate.as_f64() > 240.0 || v.frame_rate.as_f64() <= 0.0 {
                if let Some(r) = crate::tiles::rate_from_packets(path, v.stream_index as usize) {
                    v.frame_rate = r;
                    v.vfr_suspected = false;
                }
            }
        }
    }
    // 入れ物に長さが書いていない（PS1 の STR・RoQ など）: パケットを最後まで読んで数える（文字の絵は除く）
    if duration <= Rational::ZERO && !is_image_format && !TEXT_ART_FORMATS.contains(&fmt_name.as_str()) {
        if let Some(d) = scan_duration(path) {
            duration = d;
        }
    }
    if tracks.len() <= 1 {
        tracks.clear();
    } else {
        // 番組が何本もあるファイル（放送の録画）: 映像トラックごとに、同じ番組の音声
        let progs = programs(&ictx);
        let audio_of = |v: u32| -> Vec<u32> {
            let mut a: Vec<u32> = Vec::new();
            for s in progs.iter().filter(|p| p.contains(&v)).flatten() {
                if audio.iter().any(|x| x.stream_index == *s) && !a.contains(s) {
                    a.push(*s);
                }
            }
            a
        };
        for t in &mut tracks {
            t.audio_streams = audio_of(t.stream_index);
        }
        if let Some(v) = video.as_mut() {
            v.audio_streams = audio_of(v.stream_index);
        }
    }
    Ok(MediaInfo { video_tracks: tracks, duration, video, audio })
}

/// FFmpeg が「文字の絵」として開く形式（中身が何でも開けてしまう。拡張子 .bin・.txt など）。
/// 素材としては読めないものとみなす（`readable`。そうした拡張子のファイルは素材の読み込みのプラグインに回す）
pub const TEXT_ART_FORMATS: [&str; 6] = ["bin", "tty", "xbin", "adf", "idf", "ansi"];

/// 素材として読めるか（FFmpeg で開けて、文字の絵ではない）
pub fn readable(path: &Path) -> bool {
    init();
    // PNG は頭だけで分かる（読み込みのプラグインの判定で何度も呼ばれるので、画素まで読まない）
    if png_head(path).and_then(open_png_head).is_some() {
        return probe(path).is_ok();
    }
    match ff::format::input(path) {
        Ok(ictx) => !TEXT_ART_FORMATS.contains(&ictx.format().name()) && probe(path).is_ok(),
        Err(_) => false,
    }
}

/// 映像のストリームの、1 秒のコマの数。MPG に入った MPEG-1・WMV に入った VC-1 では、FFmpeg が 2 倍の数 (フィールドの数) を言うので、
/// 映像の見出しに書かれた数のほうを使う
pub(crate) fn frame_rate_of(st: &ff::format::stream::Stream) -> Option<Rational> {
    let (r, avg) = (rational(st.rate()), rational(st.avg_frame_rate()));
    if matches!(st.parameters().id(), ff::codec::Id::MPEG1VIDEO | ff::codec::Id::VC1) {
        // SAFETY: 入力が開いている間だけ読む
        let written = rational(unsafe { (*st.parameters().as_ptr()).framerate }.into()).or(avg);
        if written.zip(r).is_some_and(|(w, r)| (r.as_f64() / w.as_f64() - 2.0).abs() < 0.02) {
            return written;
        }
    }
    if let Some(a) = avg.filter(|_| is_wild(st)) {
        return Some(usual_rate(a.as_f64()));
    }
    r.or(avg)
}

/// コマの間隔が不ぞろいで、FFmpeg の推し量ったフレームレートが時刻の目盛り（90000/1・1000/1 など）になっているか
/// （スマートフォンや画面の録画など。FFmpeg の `av_guess_frame_rate` と同じ境目）
fn is_wild(st: &ff::format::stream::Stream) -> bool {
    let of = |r: ff::Rational| rational(r).map(|r| r.as_f64());
    // 1000 より多いものは、平均が 70 より多くても (120 fps の録画など) 時刻の目盛り
    of(st.rate()).is_some_and(|r| r > 210.0 && (r >= 999.0 || of(st.avg_frame_rate()).is_none_or(|a| a < 70.0)))
}

/// コマの間隔が不ぞろいな映像の、平均のコマの数 `avg` に合う、よくあるフレームレート。近いものがなければ、コマが抜けているとみて、
/// 30 fps か 60 fps の足りるほう（29.97 と 30 の差は、揺れのある平均では見分けられないので、整数だけにする）
fn usual_rate(avg: f64) -> Rational {
    let near = [24, 25, 30, 48, 50, 60, 72, 75, 90, 100, 120, 144, 240].into_iter().find(|r| (avg / *r as f64 - 1.0).abs() < 0.005);
    Rational::integer(near.unwrap_or(if avg <= 30.0 { 30 } else if avg <= 60.0 { 60 } else if avg <= 120.0 { 120 } else { 240 }))
}

/// 「既定」の印の付いたストリームの番号
pub fn defaults(path: &Path) -> Vec<usize> {
    crate::init();
    ff::format::input(path).map_or(vec![], |i| i.streams().filter(|s| s.disposition().contains(ff::format::stream::Disposition::DEFAULT)).map(|s| s.index()).collect())
}

/// コマの間隔が不ぞろいな映像の、動いている所のコマの数: 短いほうから 1 割の間隔に足りる、よくあるフレームレート。平均で決めると、止まっている所の
/// 多い画面の録画で、動く所のコマが抜ける。読むのは頭の 3000 コマまで
pub fn peak_rate(path: &Path, stream: usize) -> Option<Rational> {
    crate::init();
    let mut ictx = ff::format::input(path).ok()?;
    let tb = f64::from(ictx.stream(stream)?.time_base());
    let mut at: Vec<i64> = ictx.packets().filter(|(s, _)| s.index() == stream).filter_map(|(_, p)| p.pts().or(p.dts())).take(3000).collect();
    at.sort_unstable();
    let mut gaps: Vec<f64> = at.windows(2).map(|w| (w[1] - w[0]) as f64 * tb).filter(|g| *g > 1e-4).collect();
    if gaps.len() < 10 {
        return None;
    }
    gaps.sort_by(|a, b| a.total_cmp(b));
    let rate = 1.0 / gaps[gaps.len() / 10];
    [24, 25, 30, 50, 60, 120].into_iter().find(|r| *r as f64 >= rate * 0.93).map(Rational::integer)
}

/// パケットを最後まで読んで長さを数える（入れ物に長さが書いていないとき）。各ストリームの最後のパケットの終わりの時刻
/// （時刻がなければ、パケットの数 × 1 フレームの長さ）のうち長いもの。分からなければ None。
/// 終わらないデマルチプレクサーに備えて、読むのは 30 秒・1000 万パケットまで
pub fn scan_duration(path: &Path) -> Option<Rational> {
    init();
    let mut ictx = ff::format::input(path).ok()?;
    struct S {
        tb: f64,
        start: Option<f64>,
        end: f64,
        count: u64,
        frame: f64,
    }
    let mut st: Vec<S> = ictx
        .streams()
        .map(|s| {
            let tb = rational(s.time_base()).map(|r| r.as_f64()).unwrap_or(0.0);
            let fr = frame_rate_of(&s).map(|r| r.as_f64()).filter(|f| *f > 0.0);
            S { tb, start: None, end: 0.0, count: 0, frame: fr.map(|f| 1.0 / f).unwrap_or(0.0) }
        })
        .collect();
    let t0 = std::time::Instant::now();
    for (n, (s, p)) in ictx.packets().enumerate() {
        if n >= 10_000_000 || (n % 4096 == 0 && t0.elapsed().as_secs() >= 30) {
            break;
        }
        let Some(x) = st.get_mut(s.index()) else { continue };
        x.count += 1;
        if let Some(t) = p.pts().or(p.dts()).filter(|_| x.tb > 0.0) {
            let t0 = t as f64 * x.tb;
            let d = if p.duration() > 0 { p.duration() as f64 * x.tb } else { x.frame };
            x.start = Some(x.start.map_or(t0, |v: f64| v.min(t0)));
            x.end = x.end.max(t0 + d);
        }
    }
    let secs = st
        .iter()
        .map(|x| match x.start {
            Some(s0) if x.end > s0 => x.end - s0,
            _ => x.count as f64 * x.frame,
        })
        .fold(0.0f64, f64::max);
    (secs > 0.0 && secs.is_finite()).then(|| Rational::new((secs * 90000.0).round() as i64, 90000))
}

/// ファイルの番組ごとのストリームの番号（番組がなければ空）
fn programs(ictx: &ff::format::context::Input) -> Vec<Vec<u32>> {
    // SAFETY: ictx が有効な間だけ読む（programs は nb_programs 個、それぞれ stream_index は nb_stream_indexes 個）
    unsafe {
        let c = ictx.as_ptr();
        let n = (*c).nb_programs as usize;
        if n == 0 || (*c).programs.is_null() {
            return vec![];
        }
        (0..n)
            .filter_map(|i| {
                let p = *(*c).programs.add(i);
                if p.is_null() || (*p).stream_index.is_null() {
                    return None;
                }
                Some((0..(*p).nb_stream_indexes as usize).map(|k| *(*p).stream_index.add(k)).collect())
            })
            .collect()
    }
}

/// ファイルに書かれた走査の方式（フィールドの順）と画素の縦横比（1:1・不明なら None）
unsafe fn scan_and_aspect(st: &ff::format::stream::Stream) -> (Option<lemonteavideo_core::Scan>, Option<Rational>) {
    use lemonteavideo_core::{FieldOrder, Scan};
    let (fo, par_sar, st_sar) = unsafe {
        let par = st.parameters().as_ptr();
        ((*par).field_order as i32, (*par).sample_aspect_ratio, (*st.as_ptr()).sample_aspect_ratio)
    };
    // AVFieldOrder: 0 不明 / 1 プログレッシブ / 2 TT / 3 BB / 4 TB / 5 BT。FFmpeg で作ったファイルは TFF を TB、BFF を BT と書くので、
    // 先に符号化した方（TB はトップ）を先のフィールドとみなす
    let scan = match fo {
        1 => Some(Scan::Progressive),
        2 | 4 => Some(Scan::Interlaced(Some(FieldOrder::Tff))),
        3 | 5 => Some(Scan::Interlaced(Some(FieldOrder::Bff))),
        _ => None,
    };
    let sar = [st_sar, par_sar].into_iter().find(|r| r.num > 0 && r.den > 0).map(|r| Rational::new(r.num as i64, r.den as i64));
    (scan, sar.filter(|r| *r != Rational::ONE))
}

/// libavutil の mastering_display_metadata.h の形（バインディングにないので写す）
#[repr(C)]
struct Mastering {
    display_primaries: [[ff::ffi::AVRational; 2]; 3],
    white_point: [ff::ffi::AVRational; 2],
    min_luminance: ff::ffi::AVRational,
    max_luminance: ff::ffi::AVRational,
    has_primaries: i32,
    has_luminance: i32,
}

/// AVContentLightMetadata
#[repr(C)]
struct Light {
    max_cll: u32,
    max_fall: u32,
}

/// 書き出すストリームに HDR のマスタリングの情報を付ける（`hdr_mastering_of` の逆。入れ物に書かれる）
pub(crate) fn set_hdr_mastering(par: &mut ff::ffi::AVCodecParameters, h: &lemonteavideo_core::HdrMastering) -> crate::Result<()> {
    use ff::ffi::{AVPacketSideDataType as T, AVRational};
    let q = |v: f64, den: i32| AVRational { num: (v * den as f64).round() as i32, den };
    let xy = |p: [f64; 2]| [q(p[0], 50000), q(p[1], 50000)];
    let [g, b, r, white] = h.primaries.xy();
    let m = Mastering {
        display_primaries: [xy(r), xy(g), xy(b)],
        white_point: xy(white),
        min_luminance: q(h.min_nits.clamp(0.0, 1000.0), 10000),
        max_luminance: q(h.max_nits.clamp(1.0, 10000.0), 10000),
        has_primaries: 1,
        has_luminance: 1,
    };
    let l = Light { max_cll: h.max_cll, max_fall: h.max_fall };
    let mut add = |t: T, p: *const u8, n: usize| {
        // SAFETY: サイドデータの置き場は FFmpeg が取り（codecpar が解放する）、同じ形の構造体の中身をその大きさだけ写す
        unsafe {
            let sd = ff::ffi::av_packet_side_data_new(&mut par.coded_side_data, &mut par.nb_coded_side_data, t, n as _, 0);
            if sd.is_null() {
                return Err(crate::MediaError::Other(tr!("メモリが足りません").into()));
            }
            std::ptr::copy_nonoverlapping(p, (*sd).data, n);
        }
        Ok(())
    };
    add(T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA, &raw const m as *const u8, std::mem::size_of::<Mastering>())?;
    if h.max_cll > 0 || h.max_fall > 0 {
        add(T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL, &raw const l as *const u8, std::mem::size_of::<Light>())?;
    }
    Ok(())
}

/// ファイルに書かれた HDR のマスタリングの情報（入れ物・ストリームのサイドデータ。ST 2086 と MaxCLL / MaxFALL。A87）。
/// マスタリングのディスプレイの明るさがなければ None
unsafe fn hdr_mastering_of(par: *const ff::ffi::AVCodecParameters) -> Option<lemonteavideo_core::HdrMastering> {
    use ff::ffi::AVPacketSideDataType as T;
    let q = |r: ff::ffi::AVRational| if r.den != 0 { r.num as f64 / r.den as f64 } else { 0.0 };
    let (sd, n) = unsafe { ((*par).coded_side_data, (*par).nb_coded_side_data) };
    if sd.is_null() || n <= 0 {
        return None;
    }
    let get = |t: T| unsafe { ff::ffi::av_packet_side_data_get(sd, n, t) };
    let md = get(T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA);
    if md.is_null() || unsafe { ((*md).size as usize) < std::mem::size_of::<Mastering>() } {
        return None;
    }
    let m = unsafe { &*((*md).data as *const Mastering) };
    if m.has_luminance == 0 {
        return None;
    }
    // 原色の並びは R・G・B。G の xy で Display P3 か BT.2020 かを決める
    let primaries = if m.has_primaries != 0 { lemonteavideo_core::MasteringPrimaries::nearest([q(m.display_primaries[1][0]), q(m.display_primaries[1][1])]) } else { Default::default() };
    let mut h = lemonteavideo_core::HdrMastering { primaries, max_nits: q(m.max_luminance), min_nits: q(m.min_luminance), max_cll: 0, max_fall: 0 };
    let cl = get(T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL);
    if !cl.is_null() && unsafe { (*cl).size as usize >= std::mem::size_of::<Light>() } {
        let l = unsafe { &*((*cl).data as *const Light) };
        h.max_cll = l.max_cll;
        h.max_fall = l.max_fall;
    }
    Some(h)
}

/// 色情報のタグから色空間を判断する（タグがなければ None）
pub(crate) unsafe fn color_space_of(par: *const ff::ffi::AVCodecParameters) -> Option<lemonteavideo_core::ColorSpace> {
    use lemonteavideo_core::ColorSpace;
    let (pri, trc, mat) = unsafe { ((*par).color_primaries as i32, (*par).color_trc as i32, (*par).color_space as i32) };
    // 値は FFmpeg の列挙（pixfmt.h）: primaries 1=bt709 5=bt470bg 6=smpte170m 9=bt2020 / trc 16=smpte2084 18=arib-std-b67
    // colorspace 1=bt709 5=bt470bg 6=smpte170m 9=bt2020nc 10=bt2020c
    match (pri, trc, mat) {
        (_, 16, _) => Some(ColorSpace::Bt2020Pq),
        (_, 18, _) => Some(ColorSpace::Bt2020Hlg),
        (9, _, _) | (_, _, 9) | (_, _, 10) => Some(ColorSpace::Bt2020),
        // 画素の値の意味を決めるのは行列。原色は BT.709 で、行列だけ BT.601 のものもある (小さく変換した映像など)
        (_, _, 5 | 6) => Some(ColorSpace::Bt601),
        (1, _, _) | (_, _, 1) => Some(ColorSpace::Bt709),
        (5 | 6, _, _) => Some(ColorSpace::Bt601),
        _ => None,
    }
}

#[cfg(test)]
mod png_tests {
    use super::*;

    /// PNG を頭だけで調べた結果が、画素まで読んだときと同じ
    #[test]
    fn png_head_matches_full_probe() {
        let exe = crate::ffmpeg_exe::find();
        let dir = std::env::temp_dir().join(format!("ltv_png_head_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, vf) in ["format=rgb24", "format=rgba", "format=rgb48be", "format=rgba64be", "format=gray", "format=pal8", "format=ya8", "setsar=4/3,format=rgb24", "format=rgb48be,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=gbr:range=pc"].iter().enumerate() {
            let p = dir.join(format!("{i}.png"));
            let ok = std::process::Command::new(&exe).args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=322x200", "-frames:v", "1", "-vf", vf]).arg(&p).status().unwrap();
            assert!(ok.success(), "{vf}");
            let head = png_head(&p).unwrap();
            assert!((head.len() as u64) < std::fs::metadata(&p).unwrap().len(), "{vf}");
            let a = probe_input(&p, None, open_png_head(head).unwrap()).unwrap();
            let b = probe_input(&p, None, ff::format::input(&p).unwrap()).unwrap();
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "{vf}");
            assert_eq!(a.video.as_ref().map(|v| (v.width, v.height, v.still)), Some((322, 200, true)), "{vf}");
            assert!(readable(&p));
        }
        // 動く PNG は頭だけでは調べない。PNG でないものも
        let p = dir.join("a.png");
        std::process::Command::new(&exe).args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=64x64", "-frames:v", "3", "-f", "apng"]).arg(&p).status().unwrap();
        assert!(png_head(&p).is_none());
        std::fs::write(&p, b"not a png").unwrap();
        assert!(png_head(&p).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! ffmpeg.exe が `-c copy` で扱えない大きさの映像 (32K の 1 本の HEVC) を、このアプリの中で別の入れ物に写す。
//!
//! FFmpeg は 1 枚がおよそ 2 億 6800 万画素を超える絵の SPS を読まない (`tile_encode::ffmpeg_can_mux`)。大きさが 0 になるので、
//! ffmpeg.exe は「dimensions not set」で入れ物を書けない。中身のパケットは写すだけなので、大きさ・並べ替えの数・復号の順の時刻を
//! こちらで SPS から補えば、FFmpeg の入れ物の書き手 (MP4・MOV・MKV) はそのまま使える。
//!
//! - `copy`: 入力 (何本でも) の時間の範囲と、残すストリームを写す。時刻の扱いは ffmpeg.exe の `-ss`・`-to`・`-c copy` に合わせる
//! - `concat`: 同じ並びのファイルを順につなぐ (ffmpeg.exe の concat と同じく、前のファイルの長さだけずらす)
//!
//! 音声の変換など、写すだけでない仕事は ffmpeg.exe で別のファイルに作り、その結果を入力の 1 つとして渡す。

use crate::hevc_tiles::{self, Dts, Sps};
use crate::{MediaError, Result};
use ffmpeg_next as ff;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

fn err(s: impl Into<String>) -> MediaError {
    MediaError::Other(s.into())
}

/// 大きすぎて FFmpeg が読めない映像
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BigVideo {
    pub stream: usize,
    pub width: u32,
    pub height: u32,
    /// 並べ替えで表示が遅れる枚数
    reorder: u32,
}

/// 入力の中の、大きすぎて FFmpeg が読めない映像 (なければ None)
pub(crate) fn big_of(ictx: &ff::format::context::Input) -> Option<BigVideo> {
    ictx.streams().find_map(|st| {
        // SAFETY: codecpar は入力が開いている間だけ読む
        let ed = unsafe {
            let cp = &*st.parameters().as_ptr();
            if cp.codec_id != ff::ffi::AVCodecID::AV_CODEC_ID_HEVC || cp.extradata.is_null() || (cp.width > 0 && cp.height > 0) {
                return None;
            }
            std::slice::from_raw_parts(cp.extradata, cp.extradata_size.max(0) as usize).to_vec()
        };
        let (_, nals) = hevc_tiles::parse_hvcc(&ed).ok()?;
        let sps = Sps::parse(nals.iter().find(|n| hevc_tiles::nal_type(n) == 33)?).ok()?;
        let (sw, sh) = match sps.chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let [l, r, t, b] = sps.conf_win.unwrap_or_default();
        let (w, h) = (sps.width.checked_sub((l + r) * sw)?, sps.height.checked_sub((t + b) * sh)?);
        (!crate::tile_encode::ffmpeg_can_mux(sps.width, sps.height)).then_some(BigVideo { stream: st.index(), width: w, height: h, reorder: sps.max_reorder })
    })
}

/// ffmpeg.exe の `-c copy` では扱えない映像が入っていれば、その映像。音声の変換や切り出しの前に確かめる
pub fn big_video(path: &Path) -> Option<BigVideo> {
    crate::init();
    big_of(&ff::format::input(path).ok()?)
}

/// 写す入力 1 本: `start` 秒 (キーフレームの時刻) から `end` 秒まで (None なら最後まで)
#[derive(Clone, Debug)]
pub struct Input {
    pub path: PathBuf,
    pub start: f64,
    pub end: Option<f64>,
}

/// 出力の書き方
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// いちばん早い時刻が 0 になるようにずらす (`-avoid_negative_ts make_zero`)
    pub make_zero: bool,
    /// MP4・MOV の目次を先頭に置く (`-movflags +faststart`)
    pub faststart: bool,
}

/// 開いた入力と、次に書くパケット
struct Reader {
    ictx: ff::format::context::Input,
    /// ストリーム → 出力のストリーム
    map: Vec<Option<usize>>,
    tb: Vec<ff::Rational>,
    big: Option<BigVideo>,
    /// 大きな映像の復号の順の時刻の作り直し (入れ物が持っていないとき)
    dts: Option<BigDts>,
    /// ファイルの時刻に足す秒数
    shift: f64,
    /// この時刻 (ずらしたあと) から先は写さない
    until: Option<f64>,
    /// キーフレームが来るまで写さない映像
    waiting: Vec<bool>,
    next: Option<(ff::Packet, f64)>,
    /// 読み終えた (範囲の終わりに達した) ストリーム
    done: Vec<bool>,
}

/// B フレームの並べ替えの分、最初の何枚かの時刻がまだ決まらない間は、最初の表示の時刻から 1 枚ずつさかのぼって付ける
struct BigDts {
    inner: Dts,
    delay: i64,
    n: i64,
    first: i64,
    frame: i64,
}

impl BigDts {
    fn next(&mut self, pts: Option<i64>) -> Option<i64> {
        let t = pts?;
        if self.n == 0 {
            self.first = t;
        }
        let k = self.n;
        self.n += 1;
        self.inner.next(pts).or(Some(self.first - (self.delay - k) * self.frame))
    }
}

impl Reader {
    fn open(input: &Input, maps: &[(usize, usize)]) -> Result<Reader> {
        let mut ictx = ff::format::input(&input.path)?;
        let big = big_of(&ictx);
        let n = ictx.nb_streams() as usize;
        let mut map = vec![None; n];
        for &(s, o) in maps {
            *map.get_mut(s).ok_or_else(|| err(tf!("ストリーム 0:{s} がありません")))? = Some(o);
        }
        // SAFETY: 入力の項目を読むだけ
        let t0 = unsafe { (*ictx.as_ptr()).start_time };
        let t0 = if t0 == ff::ffi::AV_NOPTS_VALUE { 0.0 } else { t0 as f64 / ff::ffi::AV_TIME_BASE as f64 };
        if input.start > 0.0 {
            // ちょうどのキーフレームに着くよう、時刻の丸めの分だけ先を指す
            let ts = ((input.start + t0 + 0.0015) * ff::ffi::AV_TIME_BASE as f64) as i64;
            ictx.seek(ts, ..ts)?;
        }
        let mkv = ictx.format().name().split(',').any(|f| f == "matroska");
        let tb: Vec<ff::Rational> = ictx.streams().map(|s| s.time_base()).collect();
        let waiting = ictx.streams().map(|s| s.parameters().medium() == ff::media::Type::Video).collect();
        let dts = big.filter(|_| mkv).map(|b| {
            let st = ictx.stream(b.stream).unwrap();
            let fps = f64::from(rate_of(&st));
            let frame = if fps > 0.0 { (1.0 / fps / f64::from(st.time_base())).round() as i64 } else { 1 };
            BigDts { inner: Dts::new(b.reorder as usize), delay: b.reorder as i64, n: 0, first: 0, frame: frame.max(1) }
        });
        Ok(Reader { map, tb, big, dts, shift: -(input.start.max(0.0) + t0), until: input.end.map(|e| e - input.start.max(0.0)), waiting, next: None, done: vec![false; n], ictx })
    }

    /// 次のパケットを用意して、その時刻 (秒) を返す。もうなければ None
    fn peek(&mut self) -> Result<Option<f64>> {
        while self.next.is_none() {
            let mut p = ff::Packet::empty();
            match p.read(&mut self.ictx) {
                Ok(()) => {}
                Err(ff::Error::Eof) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            let s = p.stream();
            if self.map.get(s).copied().flatten().is_none() || self.done[s] {
                if self.map.iter().zip(&self.done).all(|(m, d)| m.is_none() || *d) {
                    return Ok(None);
                }
                continue;
            }
            if self.waiting[s] {
                if !p.is_key() {
                    continue;
                }
                self.waiting[s] = false;
            }
            if self.big.is_some_and(|b| b.stream == s) {
                if let Some(d) = self.dts.as_mut() {
                    let v = d.next(p.pts());
                    p.set_dts(v);
                }
            }
            let tb = f64::from(self.tb[s]);
            let t = p.dts().or(p.pts()).unwrap_or(0) as f64 * tb + self.shift;
            if self.until.is_some_and(|u| t >= u - 1e-6) {
                self.done[s] = true;
                continue;
            }
            self.next = Some((p, t));
        }
        Ok(self.next.as_ref().map(|n| n.1))
    }
}

fn rate_of(st: &ff::format::stream::Stream) -> ff::Rational {
    let r = st.avg_frame_rate();
    if r.numerator() > 0 && r.denominator() > 0 { r } else { st.rate() }
}

/// 出力のストリームを 1 本足す
fn add_stream(octx: &mut ff::format::context::Output, ictx: &ff::format::context::Input, index: usize, path: &Path, big: Option<BigVideo>, mp4: bool) -> Result<()> {
    let st = ictx.stream(index).ok_or_else(|| err(tf!("ストリーム 0:{index} がありません")))?;
    let mut os = octx.add_stream(ff::encoder::find(ff::codec::Id::None))?;
    os.set_parameters(st.parameters());
    os.set_time_base(st.time_base());
    os.set_metadata(st.metadata().to_owned());
    let video = st.parameters().medium() == ff::media::Type::Video;
    if video {
        os.set_avg_frame_rate(rate_of(&st));
        os.set_rate(rate_of(&st));
    }
    // SAFETY: 作ったばかりのストリームの codecpar を書き換える
    unsafe {
        (*os.as_mut_ptr()).disposition = (*st.as_ptr()).disposition;
        let cp = &mut *(*os.as_mut_ptr()).codecpar;
        // 入れ物が変わると合わないので、書き手に選ばせる。HEVC だけは、再生できる機器の多い hvc1 にする
        cp.codec_tag = if mp4 && cp.codec_id == ff::ffi::AVCodecID::AV_CODEC_ID_HEVC { u32::from_le_bytes(*b"hvc1") } else { 0 };
        // チャンネルの並びが書かれていない音声 (MKV の PCM など) は、数から決まる普通の並びとする (ffmpeg.exe と同じ。MP4 は並びがないと書けない)
        if cp.codec_type == ff::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO && cp.ch_layout.order == ff::ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC && cp.ch_layout.nb_channels > 0 {
            let n = cp.ch_layout.nb_channels;
            ff::ffi::av_channel_layout_uninit(&mut cp.ch_layout);
            ff::ffi::av_channel_layout_default(&mut cp.ch_layout, n);
        }
        if let Some(b) = big.filter(|b| b.stream == index) {
            cp.width = b.width as i32;
            cp.height = b.height as i32;
            cp.video_delay = cp.video_delay.max(b.reorder as i32);
            // FFmpeg は、絵を読めなかった映像の HDR の情報を捨てる
            if cp.nb_coded_side_data == 0 {
                if let Some(h) = crate::tiles::hdr_from_packets(path, index) {
                    crate::probe::set_hdr_mastering(cp, &h)?;
                }
            }
        }
    }
    Ok(())
}

/// `inputs` の中身を、`order` (入力の番号, ストリームの番号) の並びで `output` に写す。`output` の拡張子で入れ物を選ぶ
pub fn copy(inputs: &[Input], order: &[(usize, usize)], output: &Path, opts: Options, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    let mut readers = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        let maps: Vec<(usize, usize)> = order.iter().enumerate().filter(|(_, (n, _))| *n == i).map(|(o, (_, s))| (*s, o)).collect();
        readers.push(Reader::open(input, &maps)?);
    }
    let mp4 = is_mp4(output);
    let mut octx = ff::format::output(output)?;
    for &(i, s) in order {
        let r = readers.get(i).ok_or_else(|| err(tf!("ストリーム {i}:{s} がありません")))?;
        add_stream(&mut octx, &r.ictx, s, &inputs[i].path, r.big, mp4)?;
    }
    let total = inputs.iter().zip(&readers).map(|(i, r)| r.until.unwrap_or(r.ictx.duration() as f64 / ff::ffi::AV_TIME_BASE as f64 - i.start.max(0.0))).fold(0.0, f64::max);
    if let Some((i, r)) = readers.iter().enumerate().find(|(_, r)| r.ictx.nb_chapters() > 0) {
        let tb = ff::Rational::new(1, 1000);
        let end = r.until.unwrap_or(f64::MAX);
        for c in r.ictx.chapters() {
            let at = |v: i64| v as f64 * f64::from(c.time_base()) - inputs[i].start.max(0.0);
            let (a, b) = (at(c.start()).max(0.0), at(c.end()).min(end));
            if b > a {
                octx.add_chapter(c.id(), tb, (a * 1000.0).round() as i64, (b * 1000.0).round() as i64, c.metadata().get("title").unwrap_or(""))?;
            }
        }
    }
    let mut md = ff::Dictionary::new();
    if let Some(r) = readers.first() {
        // ffmpeg.exe と同じく、作った日時などは引き継がない
        for (k, v) in r.ictx.metadata().iter().filter(|(k, _)| !["creation_time", "company_name", "product_name", "product_version"].contains(&k.to_ascii_lowercase().as_str())) {
            md.set(k, v);
        }
    }
    octx.set_metadata(md);
    write_header(&mut octx, opts, mp4)?;
    let mut w = Writer::new(&octx);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(err(tr!("中止しました")));
        }
        let mut first: Option<(usize, f64)> = None;
        for (i, r) in readers.iter_mut().enumerate() {
            if let Some(t) = r.peek()? {
                if first.is_none_or(|f| t < f.1) {
                    first = Some((i, t));
                }
            }
        }
        let Some((i, t)) = first else { break };
        let r = &mut readers[i];
        let (p, _) = r.next.take().expect("peek した");
        let (s, shift) = (p.stream(), r.shift);
        w.write(&mut octx, p, r.map[s].expect("写すストリームだけ"), r.tb[s], shift)?;
        if total > 0.0 {
            progress((t / total).clamp(0.0, 1.0));
        }
    }
    octx.write_trailer()?;
    progress(1.0);
    Ok(())
}

/// ファイルの全部のストリームの並び (`-map 0`。FFmpeg の入れ物の書き手が受け付けないデータのストリームは除く)
pub fn all_streams(path: &Path) -> Result<Vec<usize>> {
    crate::init();
    let ictx = ff::format::input(path)?;
    Ok(ictx.streams().filter(|s| !matches!(s.parameters().medium(), ff::media::Type::Data | ff::media::Type::Unknown)).map(|s| s.index()).collect())
}

/// 同じ並びのファイルを順につなぐ
pub fn concat(parts: &[PathBuf], output: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    let first = parts.first().ok_or_else(|| err(tr!("つなぐファイルがありません")))?;
    let streams = all_streams(first)?;
    let mp4 = is_mp4(output);
    let mut octx = ff::format::output(output)?;
    {
        let ictx = ff::format::input(first)?;
        let big = big_of(&ictx);
        for &s in &streams {
            add_stream(&mut octx, &ictx, s, first, big, mp4)?;
        }
        octx.set_metadata(ictx.metadata().to_owned());
    }
    write_header(&mut octx, Options::default(), mp4)?;
    let mut w = Writer::new(&octx);
    let maps: Vec<(usize, usize)> = streams.iter().enumerate().map(|(o, &s)| (s, o)).collect();
    let mut offset = 0.0;
    for (k, part) in parts.iter().enumerate() {
        let mut r = Reader::open(&Input { path: part.clone(), start: 0.0, end: None }, &maps)?;
        r.shift += offset;
        while r.peek()?.is_some() {
            if cancel.load(Ordering::Relaxed) {
                return Err(err(tr!("中止しました")));
            }
            let (p, _) = r.next.take().expect("peek した");
            let s = p.stream();
            w.write(&mut octx, p, r.map[s].expect("写すストリームだけ"), r.tb[s], r.shift)?;
        }
        offset += r.ictx.duration().max(0) as f64 / ff::ffi::AV_TIME_BASE as f64;
        progress((k + 1) as f64 / parts.len() as f64);
    }
    octx.write_trailer()?;
    Ok(())
}

fn is_mp4(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["mp4", "mov", "m4v"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn write_header(octx: &mut ff::format::context::Output, o: Options, mp4: bool) -> Result<()> {
    let mut d = ff::Dictionary::new();
    if o.make_zero {
        d.set("avoid_negative_ts", "make_zero");
    }
    if o.faststart && mp4 {
        d.set("movflags", "+faststart");
    }
    octx.write_header_with(d)?;
    Ok(())
}

/// 出力のストリームごとの時間の単位と、直前の復号の順の時刻
struct Writer {
    tb: Vec<ff::Rational>,
    last: Vec<Option<i64>>,
    /// 同じ時刻を続けて書けない入れ物なら 1
    step: i64,
}

impl Writer {
    fn new(o: &ff::format::context::Output) -> Writer {
        let tb: Vec<ff::Rational> = o.streams().map(|s| s.time_base()).collect();
        // SAFETY: 出力の入れ物の種類の項目を読むだけ
        let same = unsafe { (*(*o.as_ptr()).oformat).flags } & ff::ffi::AVFMT_TS_NONSTRICT as i32 != 0;
        Writer { last: vec![None; tb.len()], tb, step: i64::from(!same) }
    }

    fn write(&mut self, octx: &mut ff::format::context::Output, mut p: ff::Packet, out: usize, tb: ff::Rational, shift: f64) -> Result<()> {
        let otb = self.tb[out];
        p.rescale_ts(tb, otb);
        let by = (shift / f64::from(otb)).round() as i64;
        let mut pts = p.pts().map(|v| v + by);
        let mut dts = p.dts().map(|v| v + by);
        // つなぎ目や丸めで時刻が戻らないようにする (ffmpeg.exe と同じ決め方)
        if let (Some(d), Some(l)) = (dts, self.last[out]) {
            let min = l + self.step;
            if d < min {
                pts = pts.map(|p| if p >= d { p.max(min) } else { p });
                dts = Some(min);
            }
        }
        self.last[out] = dts.or(self.last[out]);
        p.set_pts(pts);
        p.set_dts(dts);
        p.set_stream(out);
        p.set_position(-1);
        p.write_interleaved(octx)?;
        Ok(())
    }
}

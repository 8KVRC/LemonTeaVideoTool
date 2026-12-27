//! 中身を変換せずに別の入れ物へ詰め替える (ffmpeg.exe の `-c copy`) のを、このアプリの中で行う。
//!
//! - [`join`]: 高速編集の切り出しと結合。ffmpeg.exe と違い、範囲の端のコマが抜けず、つなぎ目で音声がずれない
//! - [`copy`]・[`concat`]: 変換と、`join` では書けない形式の切り出し・結合。できるファイルは、同じ引数の ffmpeg.exe と 1 バイトも違わない
//!   (`tests/remux.rs` で形式ごとに比べている)
//!
//! `copy`・`concat` を、ffmpeg.exe の代わりに使う所は 2 つ:
//! - 大きすぎて ffmpeg.exe では書けない映像 (32K の 1 本の HEVC)。FFmpeg は 1 枚がおよそ 2 億 6800 万画素を超える絵の SPS を読まない
//!   (`tile_encode::ffmpeg_can_mux`)。大きさが 0 になるので、ffmpeg.exe は「dimensions not set」で入れ物を書けない。大きさ・並べ替えの数・
//!   復号の順の時刻をこちらで SPS から補えば、FFmpeg の入れ物の書き手 (MP4・MOV・MKV) はそのまま使える
//! - HDD にある大きなファイル。ffmpeg.exe は細かく読むので、HDD の速さの 3 分の 1 ほどしか出ない。ここでは大きく読み、同じ HDD に書くときは
//!   読むのと書くのを交互にする (`fast_io`)
//!
//! 時刻・印・題名などの決まりは、FFmpeg の fftools (ffmpeg_demux.c・ffmpeg_mux.c・ffmpeg_mux_init.c) に合わせてある。
//!
//! 音声の変換など、写すだけでない仕事は ffmpeg.exe で別のファイルに作り、その結果を入力の 1 つとして渡す。

use crate::fast_io::{BigReader, Gate, Sink, Way};
use crate::hevc_tiles::{self, Dts, Sps};
use crate::{MediaError, Result};
use ff::ffi;
use ff::codec::packet::traits::{Mut, Ref};
use ffmpeg_next as ff;
use lemonteavideo_core::vr::Vr;
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};

const NOPTS: i64 = ffi::AV_NOPTS_VALUE;
/// FFmpeg が 1 回に受け取る・渡す大きさ
const IO: usize = 256 << 10;

/// 大きく読む読み方で開く
fn open(path: &Path, gate: &Gate) -> Result<ff::format::context::Input> {
    if !path.exists() {
        return Err(MediaError::Missing);
    }
    let io = ff::format::context::StreamIo::from_read_seek_with_capacity(BigReader::open(path, gate.clone())?, IO)?;
    Ok(ff::format::input_from_stream(io, path.to_str(), None)?)
}

/// 目次 (moov) の、パケット 1 つあたりの大きさの上限 (stts・ctts・stss・stsz・stsc・co64 など)
const MOOV_PER_PACKET: i64 = 56;

/// 目次の置き方
#[derive(Clone, Copy, PartialEq, Debug)]
enum Moov {
    /// 最後 (MKV も)
    Last,
    /// 先頭に、この大きさを空けておく
    Room(i64),
    /// 書き終えてから全体をずらして先頭に (ffmpeg.exe の +faststart。空けた場所が足りなかったとき)
    Shift,
}

/// 空けておく大きさ: パケットの数の見込みから、多めに
fn moov_room(readers: &[Reader], order: &[(usize, usize)]) -> i64 {
    let mut n = 0.0;
    let mut bytes = 2 << 20;
    for &(i, s) in order {
        // SAFETY: 開いている入力の項目を読むだけ
        unsafe {
            let ic = &*readers[i].ictx.as_ptr();
            let st = *ic.streams.add(s);
            let par = &*(*st).codecpar;
            let secs = ic.duration.max(0) as f64 / ffi::AV_TIME_BASE as f64;
            let index = ffi::avformat_index_get_entries_count(st) as f64;
            n += match par.codec_type {
                ffi::AVMediaType::AVMEDIA_TYPE_VIDEO => index.max(secs * fps_of((*st).avg_frame_rate).max(fps_of((*st).r_frame_rate).min(240.0)) * 1.1),
                ffi::AVMediaType::AVMEDIA_TYPE_AUDIO => index.max(secs * par.sample_rate as f64 / par.frame_size.max(480) as f64 * 1.1),
                _ => index.max(secs),
            };
            bytes += (*st).attached_pic.size as i64 + par.extradata_size as i64;
        }
    }
    bytes += readers.iter().map(|r| r.ictx.nb_chapters() as i64).sum::<i64>() * 1000;
    bytes + n as i64 * MOOV_PER_PACKET
}

/// 書き込み先を開く。元 `inputs` のどれかと同じ HDD なら、読むのと書くのを交互にし、違えば重ねる
fn create(output: &Path, inputs: &[&Path], opts: &Options, moov: Moov, gate: &Gate) -> Result<(ff::format::context::Output, Sink)> {
    let near = opts.turns.unwrap_or_else(|| inputs.iter().any(|i| crate::drive_queue::same_hdd(i, output.parent().unwrap_or(output))));
    // 全体をずらすときは、FFmpeg が書いたものを読み直すので、ためておけない
    let way = if moov == Moov::Shift { Way::Plain } else if near { Way::Turns(u64::MAX) } else { Way::Behind };
    let sink = Sink::create(output, way, gate.clone())?;
    let io = ff::format::context::StreamIo::from_write_seek_with_capacity(sink.clone(), IO)?;
    Ok((ff::format::output_to_stream(io, output.to_str(), None)?, sink))
}

/// マイクロ秒 (FFmpeg の AV_TIME_BASE)
const US: ffi::AVRational = ffi::AVRational { num: 1, den: ffi::AV_TIME_BASE };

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

/// ffmpeg.exe と同じものができることを確かめてある入力か (`tests/remux.rs`)。MOV・MP4・MKV と、足す音声の WAV・FLAC
pub fn proven_input(path: &Path) -> bool {
    crate::init();
    ff::format::input(path).is_ok_and(|i| proven(&i))
}

fn proven(ictx: &ff::format::context::Input) -> bool {
    // ストリームの組: 何本かで 1 つになるもの (立体音響・分割した絵など) は写せない。タイムコードのトラックがどれのものかの印だけなら、なくてよい
    // SAFETY: 開いた入力の項目を読むだけ
    let plain = unsafe {
        let ic = &*ictx.as_ptr();
        (0..ic.nb_stream_groups as usize).all(|g| (**ic.stream_groups.add(g)).type_ == ffi::AVStreamGroupParamsType::AV_STREAM_GROUP_PARAMS_TREF)
    };
    plain && ictx.format().name().split(',').any(|f| ["mov", "matroska", "wav", "flac"].contains(&f))
}

/// `proven_input` の、出力の拡張子
pub fn proven_output(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["mov", "mp4", "mkv"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// 写す入力 1 本: `start` 秒 (キーフレームの時刻) から `end` 秒まで (None なら最後まで)
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub path: PathBuf,
    pub start: f64,
    pub end: Option<f64>,
    /// ファイルの中の、0 秒とみなす時刻 (全部を写すときだけ)。None なら、いちばん早い時刻。先に別に作った音声を元の映像と合わせるときに使う
    /// (None では、遅れて始まる音声が映像の頭にそろってしまう)
    pub zero: Option<f64>,
}

/// 出力の書き方
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// いちばん早い時刻が 0 になるようにずらす (`-avoid_negative_ts make_zero`)
    pub make_zero: bool,
    /// MP4・MOV の目次を先頭に置く (`-movflags +faststart` の代わり)。ffmpeg.exe は最後まで書いてから、全体をもう一度書き直して目次の場所を
    /// 空ける。大きなファイルでは、目次の大きさを多めに見込んで先に空けておくので、書き直さない (余りは「free」の箱になる。中身は同じ)
    pub faststart: bool,
    /// 出力のストリームの印 (`-tag:番号 hvc1`)
    pub tags: Vec<(usize, [u8; 4])>,
    /// 目次のために空けておく大きさ (試験用。ふつうは見込みから決める)
    pub room: Option<i64>,
    /// 読むのと書くのを交互にするか (試験用。ふつうは同じ HDD かで決める)
    pub turns: Option<bool>,
    /// MOV・MP4 の PCM の、時刻が空いた所を無音で埋める (`concat` で。`Pcm`)。ffmpeg.exe は前に詰めるので、つなぎ目のたびに音声が前へずれていく
    pub fill: bool,
    /// VR の動画のメタデータ (`crate::vr`)。None なら元のまま (元に付いていれば、付ける)
    pub vr: Option<Vr>,
    /// 書くたびに変わる番号・書いたソフトの名前を入れない (`-fflags +bitexact`。試験で比べるため)
    pub bitexact: bool,
}

/// 開いた入力と、次に書くパケット
struct Reader {
    /// 途中から写す（頭の音を含まない）
    from_middle: bool,
    path: PathBuf,
    /// FFmpeg の部品 (concat) が、つなぐファイルを順に開いて読んでいる
    joined: bool,
    ictx: ff::format::context::Input,
    streams: Vec<In>,
    big: Option<BigVideo>,
    /// 大きな映像の復号の順の時刻の作り直し (入れ物が持っていないとき)
    big_dts: Option<BigDts>,
    /// ファイルの時刻に足すマイクロ秒
    offset: i64,
    /// この時刻 (ずらしたあと。マイクロ秒) から先は写さない
    until: Option<i64>,
    next: Option<(ff::Packet, i64)>,
}

/// 入力のストリーム 1 本
struct In {
    /// 出力のストリーム (写さなければ None)
    out: Option<usize>,
    /// 範囲の終わりに達した
    done: bool,
    /// 写し始めた (キーフレームが来るまでは写さない)
    started: bool,
    /// 復号の順の時刻の見込み (マイクロ秒。ffmpeg_demux.c の DemuxStream の dts・next_dts)
    dts: i64,
    next_dts: i64,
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

fn name_of(ictx: &ff::format::context::Input) -> String {
    ictx.format().name().to_string()
}

fn fps_of(r: ffi::AVRational) -> f64 {
    if r.num > 0 && r.den > 0 { r.num as f64 / r.den as f64 } else { 0.0 }
}

impl Reader {
    fn open(input: &Input, maps: &[(usize, usize)], gate: &Gate) -> Result<Reader> {
        Reader::start(open(&input.path, gate)?, input, maps)
    }

    /// 頭出しをして、読む用意をする (ffmpeg_demux.c の ifile_open)
    fn start(mut ictx: ff::format::context::Input, input: &Input, maps: &[(usize, usize)]) -> Result<Reader> {
        let big = big_of(&ictx);
        let n = ictx.nb_streams() as usize;
        let mut streams: Vec<In> = (0..n).map(|_| In { out: None, done: false, started: false, dts: 0, next_dts: NOPTS }).collect();
        for &(s, o) in maps {
            streams.get_mut(s).ok_or_else(|| err(tf!("ストリーム 0:{s} がありません")))?.out = Some(o);
        }
        // SAFETY: 開いた入力の項目を読み、頭出しをして、読まないストリームに印を付けるだけ
        let (offset, until) = unsafe {
            let ic = ictx.as_mut_ptr();
            // TS・PS では、表示の時刻のないパケットがある。前後から埋める (MKV には、時刻のないパケットを書けない)
            if (*(*ic).iformat).flags & ffi::AVFMT_TS_DISCONT as i32 != 0 {
                (*ic).flags |= ffi::AVFMT_FLAG_GENPTS as i32;
            }
            let list = std::slice::from_raw_parts((*ic).streams, n);
            let name = std::ffi::CStr::from_ptr((*(*ic).iformat).name).to_string_lossy();
            let mkv = name.split(',').any(|f| f == "matroska");
            let delayed = list.iter().any(|s| (*(**s).codecpar).video_delay > 0);
            // `-ss`・`-to` に渡す時刻と同じ丸め (小数 6 桁)
            let us = |s: f64| (s * 1e6).round() as i64;
            let start = input.start.max(0.0);
            let lead = if mkv && delayed && start > 0.0 { crate::cut::MKV_SEEK_LEAD } else { 0.0 };
            let ranged = start > 0.0 || input.end.is_some();
            let from = us(start + lead);
            let mut at = if ranged { from } else { 0 };
            if let Some(z) = input.zero {
                at += us(z);
            } else if (*ic).start_time != NOPTS {
                at += (*ic).start_time;
            }
            if ranged {
                let mut to = at;
                if (*(*ic).iformat).flags & ffi::AVFMT_SEEK_TO_PTS == 0 && delayed {
                    to -= 3 * ffi::AV_TIME_BASE as i64 / 23;
                }
                // 失敗しても、ffmpeg.exe と同じく頭から読む
                ffi::avformat_seek_file(ic, -1, i64::MIN, to, to, 0);
            }
            for (s, i) in list.iter().zip(&streams) {
                if i.out.is_none() {
                    (**s).discard = ffi::AVDiscard::AVDISCARD_ALL;
                }
            }
            (us(lead) - at, input.end.map(|e| us(e + lead) - from))
        };
        let mkv = name_of(&ictx).split(',').any(|f| f == "matroska");
        let big_dts = big.filter(|_| mkv).map(|b| {
            let st = ictx.stream(b.stream).unwrap();
            let fps = f64::from(rate_of(&st));
            let frame = if fps > 0.0 { (1.0 / fps / f64::from(st.time_base())).round() as i64 } else { 1 };
            BigDts { inner: Dts::new(b.reorder as usize), delay: b.reorder as i64, n: 0, first: 0, frame: frame.max(1) }
        });
        Ok(Reader { path: input.path.clone(), from_middle: input.start > 0.0, joined: name_of(&ictx) == "concat", streams, big, big_dts, offset, until, next: None, ictx })
    }

    /// 次のパケットを用意して、その時刻 (マイクロ秒) を返す。もうなければ None
    fn peek(&mut self) -> Result<Option<i64>> {
        while self.next.is_none() {
            if self.streams.iter().all(|s| s.out.is_none() || s.done) {
                return Ok(None);
            }
            let mut p = ff::Packet::empty();
            let r = p.read(&mut self.ictx);
            // 途中で読めなくなったのを (ドライブが外れた・不良セクターなど)、ファイルの終わりや、終わりの欠けたパケットとして扱わない
            if let Some(e) = crate::read_error(&self.ictx) {
                return Err(e);
            }
            match r {
                // つなぐファイルは書き終えたばかりなので、欠けていれば読めなくなったということ (中のファイルのエラーは、外からは見えない)
                Ok(()) if self.joined && p.is_corrupt() => return Err(ff::Error::Other { errno: ffi::EIO }.into()),
                Ok(()) => {}
                Err(ff::Error::Eof) => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            let k = p.stream();
            let Some(s) = self.streams.get_mut(k).filter(|s| s.out.is_some() && !s.done) else { continue };
            if self.big.is_some_and(|b| b.stream == k) && let Some(d) = self.big_dts.as_mut() {
                let v = d.next(p.pts());
                p.set_dts(v);
            }
            // SAFETY: 読んだばかりのパケットの時刻を書き換え、ストリームの項目を読むだけ
            unsafe {
                let st = *(*self.ictx.as_ptr()).streams.add(k);
                fix_ts(&mut *p.as_mut_ptr(), &*st, s, self.offset);
            }
            if self.until.is_some_and(|u| s.dts >= u) {
                s.done = true;
                continue;
            }
            if !s.started && !p.is_key() {
                continue;
            }
            s.started = true;
            self.next = Some((p, s.dts));
        }
        Ok(self.next.as_ref().map(|n| n.1))
    }
}

/// パケットの時刻をずらし、復号の順の時刻の見込みを進める (ffmpeg_demux.c の ts_fixup・ist_dts_update)
///
/// # Safety
/// `st` は `p` を読んだストリーム
unsafe fn fix_ts(p: &mut ffi::AVPacket, st: &ffi::AVStream, s: &mut In, offset: i64) {
    // SAFETY: 計算だけの関数と、開いているストリームの項目の読み込み
    unsafe {
        let par = &*st.codecpar;
        p.time_base = st.time_base;
        let by = ffi::av_rescale_q(offset, US, p.time_base);
        if p.dts != NOPTS {
            p.dts += by;
        }
        if p.pts != NOPTS {
            p.pts += by;
        }
        // 前後と 30 時間以上離れた時刻は、間違いとして捨てる
        if s.next_dts != NOPTS && matches!(par.codec_type, ffi::AVMediaType::AVMEDIA_TYPE_VIDEO | ffi::AVMediaType::AVMEDIA_TYPE_AUDIO) && p.dts != NOPTS {
            let far = |t: i64| (ffi::av_rescale_q(t, p.time_base, US) - s.next_dts).abs() > 3600 * 30 * ffi::AV_TIME_BASE as i64;
            if far(p.dts) {
                p.dts = NOPTS;
            }
            if p.pts != NOPTS && far(p.pts) {
                p.pts = NOPTS;
            }
        }
        if s.next_dts == NOPTS {
            let fps = fps_of(st.avg_frame_rate);
            s.dts = if fps > 0.0 { (-(par.video_delay as f64) * ffi::AV_TIME_BASE as f64 / fps) as i64 } else { 0 };
            if p.pts != NOPTS {
                s.dts += ffi::av_rescale_q(p.pts, p.time_base, US);
            }
            s.next_dts = s.dts;
        }
        if p.dts != NOPTS {
            s.next_dts = ffi::av_rescale_q(p.dts, p.time_base, US);
        }
        s.dts = s.next_dts;
        s.next_dts += match par.codec_type {
            ffi::AVMediaType::AVMEDIA_TYPE_AUDIO if par.sample_rate > 0 => ffi::AV_TIME_BASE as i64 * par.frame_size as i64 / par.sample_rate as i64,
            ffi::AVMediaType::AVMEDIA_TYPE_AUDIO | ffi::AVMediaType::AVMEDIA_TYPE_VIDEO if p.duration > 0 => ffi::av_rescale_q(p.duration, p.time_base, US),
            ffi::AVMediaType::AVMEDIA_TYPE_VIDEO if par.framerate.num != 0 => ffi::av_rescale_q(1, ffi::AVRational { num: par.framerate.den, den: par.framerate.num }, US),
            _ => 0,
        };
    }
}

fn rate_of(st: &ff::format::stream::Stream) -> ff::Rational {
    let r = st.avg_frame_rate();
    if r.numerator() > 0 && r.denominator() > 0 { r } else { st.rate() }
}

fn check(e: i32) -> Result<()> {
    if e < 0 { Err(ff::Error::from(e).into()) } else { Ok(()) }
}

/// 出力のストリームを 1 本足す (ffmpeg_mux_init.c の ost_add・streamcopy_init)
fn add_stream(octx: &mut ff::format::context::Output, ictx: &ff::format::context::Input, index: usize, path: &Path, big: Option<BigVideo>, tag: Option<[u8; 4]>, mp4: bool, vr: Option<Vr>, from_middle: bool) -> Result<()> {
    if index >= ictx.nb_streams() as usize {
        return Err(err(tf!("ストリーム 0:{index} がありません")));
    }
    // SAFETY: 開いている入力のストリームを読み、作ったばかりの出力のストリームに書く
    unsafe {
        let oc = octx.as_mut_ptr();
        let ist = &**(*ictx.as_ptr()).streams.add(index);
        let ost = ffi::avformat_new_stream(oc, null());
        if ost.is_null() {
            return Err(ff::Error::Other { errno: ffi::ENOMEM }.into());
        }
        let ost = &mut *ost;
        let par = &mut *ost.codecpar;
        let mut c = ffi::avcodec_alloc_context3(null());
        let r = check(ffi::avcodec_parameters_to_context(c, ist.codecpar)).and_then(|_| check(ffi::avcodec_parameters_from_context(par, c)));
        ffi::avcodec_free_context(&mut c);
        r?;
        // チャンネルの並びが書かれていない音声 (MKV の PCM など) は、数から決まる普通の並びとする
        if par.codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO && par.ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC && par.ch_layout.nb_channels > 0 {
            let n = par.ch_layout.nb_channels;
            ffi::av_channel_layout_uninit(&mut par.ch_layout);
            ffi::av_channel_layout_default(&mut par.ch_layout, n);
        }
        // 途中から写すとき: 頭の捨てる分は、ファイルの頭にある音のもの。そのまま書くと (MKV の CodecDelay)、どこから切り出しても頭の音がその長さだけ
        // 捨てられる。ふつうは 0.05 秒ほどで、復号の準備に要るのでそのまま。編集リストで頭を隠した MP4 では 1 秒になることもあるので、
        // 長いものは書かない
        if from_middle && par.initial_padding > 8192 {
            par.initial_padding = 0;
        }
        // 印: 出力の入れ物でも同じコーデックを指すもの・決まりのないコーデックは引き継ぐ。ほかは書き手に選ばせる
        par.codec_tag = match tag {
            Some(t) => u32::from_le_bytes(t),
            None => {
                let ct = (*(*oc).oformat).codec_tag;
                let mut found = 0;
                let keep = ct.is_null() || ffi::av_codec_get_id(ct, par.codec_tag) == par.codec_id || ffi::av_codec_get_tag2(ct, par.codec_id, &mut found) == 0;
                if keep { par.codec_tag } else { 0 }
            }
        };
        ost.time_base = ffi::av_add_q(ist.time_base, ffi::AVRational { num: 0, den: 1 });
        ost.avg_frame_rate = ist.avg_frame_rate;
        match par.codec_type {
            ffi::AVMediaType::AVMEDIA_TYPE_AUDIO => {
                if (par.codec_id == ffi::AVCodecID::AV_CODEC_ID_MP3 && [1, 576, 1152].contains(&par.block_align)) || par.codec_id == ffi::AVCodecID::AV_CODEC_ID_AC3 {
                    par.block_align = 0;
                }
            }
            ffi::AVMediaType::AVMEDIA_TYPE_VIDEO => {
                let sar = if ist.sample_aspect_ratio.num != 0 { ist.sample_aspect_ratio } else { par.sample_aspect_ratio };
                (ost.sample_aspect_ratio, par.sample_aspect_ratio) = (sar, sar);
                ost.r_frame_rate = ist.r_frame_rate;
                // MP4・MOV では、書き終えてから目次に付ける (`tagged`)
                if mp4 {
                    crate::vr::mark(par, Vr::Flat)?;
                } else if let Some(v) = vr.filter(|_| ist.disposition & ffi::AV_DISPOSITION_ATTACHED_PIC == 0) {
                    crate::vr::mark(par, v)?;
                }
            }
            _ => {}
        }
        // 長さは書き手への手がかり
        if ist.duration > 0 {
            ost.duration = ffi::av_rescale_q(ist.duration, ist.time_base, ost.time_base);
        }
        ost.disposition = ist.disposition;
        check(ffi::av_dict_copy(&mut ost.metadata, ist.metadata, ffi::AV_DICT_DONT_OVERWRITE))?;
        if vr.is_some() {
            // MKV の立体の並びは、この名前の情報にも入っていて、書き手はそちらを先に見る
            ffi::av_dict_set(&mut ost.metadata, c"stereo_mode".as_ptr(), null(), 0);
        }
        if let Some(b) = big.filter(|b| b.stream == index) {
            par.width = b.width as i32;
            par.height = b.height as i32;
            par.video_delay = par.video_delay.max(b.reorder as i32);
            // 再生できる機器の多い印にする
            par.codec_tag = if mp4 { u32::from_le_bytes(*b"hvc1") } else { 0 };
            // FFmpeg は、絵を読めなかった映像の HDR の情報を捨てる
            if par.nb_coded_side_data == 0 {
                if let Some(h) = crate::tiles::hdr_from_packets(path, index) {
                    crate::probe::set_hdr_mastering(par, &h)?;
                }
            }
        }
    }
    Ok(())
}

/// 種類ごとに 2 本以上あって、既定の印がどれにもなければ、最初のものに付ける (ffmpeg_mux_init.c の set_dispositions)
fn set_default(octx: &mut ff::format::context::Output) {
    // SAFETY: 作ったばかりの出力のストリームの印を書き換えるだけ
    unsafe {
        let oc = &*octx.as_mut_ptr();
        let list = std::slice::from_raw_parts(oc.streams, oc.nb_streams as usize);
        for k in 0..list.len() {
            let kind = (*(*list[k]).codecpar).codec_type;
            let same = || list.iter().filter(move |s| (*(***s).codecpar).codec_type == kind);
            if same().count() >= 2 && !same().any(|s| (**s).disposition & ffi::AV_DISPOSITION_DEFAULT != 0) && (*list[k]).disposition & ffi::AV_DISPOSITION_ATTACHED_PIC == 0 {
                (*list[k]).disposition |= ffi::AV_DISPOSITION_DEFAULT;
            }
        }
    }
}

/// 最初に見つかった入力の章を写す (ffmpeg_mux_init.c の copy_chapters)
fn copy_chapters(octx: &mut ff::format::context::Output, readers: &[Reader]) -> Result<()> {
    let Some(r) = readers.iter().find(|r| r.ictx.nb_chapters() > 0) else { return Ok(()) };
    // SAFETY: 入力の章を読み、出力の章の一覧に足す (一覧と章は、出力を閉じるときに FFmpeg が解放する)
    unsafe {
        let (ic, oc) = (&*r.ictx.as_ptr(), &mut *octx.as_mut_ptr());
        for c in std::slice::from_raw_parts(ic.chapters, ic.nb_chapters as usize) {
            let c = &**c;
            let off = ffi::av_rescale_q(-r.offset, US, c.time_base);
            if c.end >= off {
                add_chapter(oc, c, c.time_base, (c.start - off).max(0), c.end - off)?;
            }
        }
    }
    Ok(())
}

/// 章 `c` を、`start` から `end` まで (`tb` の時刻) として、出力に足す
///
/// # Safety
/// `c` は開いている入力の章
unsafe fn add_chapter(oc: &mut ffi::AVFormatContext, c: &ffi::AVChapter, tb: ffi::AVRational, start: i64, end: i64) -> Result<()> {
    // SAFETY: 一覧を 1 つ伸ばして、新しい章を入れるだけ
    unsafe {
        let o = ffi::av_mallocz(size_of::<ffi::AVChapter>()) as *mut ffi::AVChapter;
        let list = ffi::av_realloc(oc.chapters.cast(), (oc.nb_chapters as usize + 1) * size_of::<*mut ffi::AVChapter>()) as *mut *mut ffi::AVChapter;
        if o.is_null() || list.is_null() {
            return Err(ff::Error::Other { errno: ffi::ENOMEM }.into());
        }
        ((*o).id, (*o).time_base, (*o).start, (*o).end) = (c.id, tb, start, end);
        *list.add(oc.nb_chapters as usize) = o;
        oc.chapters = list;
        oc.nb_chapters += 1;
        check(ffi::av_dict_copy(&mut (*o).metadata, c.metadata, 0))
    }
}

/// `join` の範囲 1 つにかかる章を、範囲の中だけに切って足す。`by`: 入力の (ずらしたあとの) 時刻に足すと出力の時刻になる長さ。`from`・`to`: 範囲の頭と
/// 終わりの、出力の時刻 (どれもマイクロ秒)。`last`: 最後に足した章 (前の範囲から続く同じ章は、分けずに長くする)
fn join_chapters(octx: &mut ff::format::context::Output, readers: &[Reader], by: i64, from: i64, to: i64, last: &mut Option<(PathBuf, usize)>) -> Result<()> {
    let Some(r) = readers.iter().find(|r| r.ictx.nb_chapters() > 0) else { return Ok(()) };
    // SAFETY: 入力の章を読み、出力の章の一覧に足すだけ
    unsafe {
        let (ic, oc) = (&*r.ictx.as_ptr(), &mut *octx.as_mut_ptr());
        for (k, c) in std::slice::from_raw_parts(ic.chapters, ic.nb_chapters as usize).iter().enumerate() {
            let c = &**c;
            let at = |t: i64| if t == NOPTS { to } else { (ffi::av_rescale_q(t, c.time_base, US) + r.offset + by).clamp(from, to) };
            let (a, b) = (at(c.start), at(c.end));
            if b - a < SLACK {
                continue;
            }
            let this = Some((r.path.clone(), k));
            if a == from && *last == this && oc.nb_chapters > 0 {
                (**oc.chapters.add(oc.nb_chapters as usize - 1)).end = b;
                continue;
            }
            add_chapter(oc, c, US, a, b)?;
            *last = this;
        }
    }
    Ok(())
}

/// `inputs` の中身を、`order` (入力の番号, ストリームの番号) の並びで `output` に写す。`output` の拡張子で入れ物を選ぶ
pub fn copy(inputs: &[Input], order: &[(usize, usize)], output: &Path, opts: Options, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    let vr = vr_for(&opts, inputs, order);
    copy_file(inputs, order, output, opts, cancel, progress)?;
    tagged(output, vr)
}

/// 出力に付ける VR のメタデータ: 選んだもの。選んでいなければ、元の最初の映像のもの
fn vr_for(opts: &Options, inputs: &[Input], order: &[(usize, usize)]) -> Option<Vr> {
    opts.vr.or_else(|| {
        inputs.iter().enumerate().find_map(|(i, input)| {
            let streams: Vec<usize> = order.iter().filter(|o| o.0 == i).map(|o| o.1).collect();
            crate::vr::of(&input.path, &streams).filter(|_| !streams.is_empty())
        })
    })
}

/// 書き終えた MP4・MOV の目次に、VR のメタデータを付ける (ほかの入れ物では、FFmpeg の書き手が付けている)
fn tagged(output: &Path, vr: Option<Vr>) -> Result<()> {
    match vr {
        Some(v) if v.is_vr() && is_mp4(output) => crate::vr::stamp(output, v),
        _ => Ok(()),
    }
}

fn copy_file(inputs: &[Input], order: &[(usize, usize)], output: &Path, opts: Options, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    if opts.faststart && is_mp4(output) {
        return match copy_as(inputs, order, output, &opts, Some(Moov::Room), cancel, progress) {
            // 見込みより多かった (書き終える前に分かる)
            Err(MediaError::Other(e)) if e == NO_ROOM => copy_as(inputs, order, output, &opts, Some(|_| Moov::Shift), cancel, progress),
            r => r,
        };
    }
    copy_as(inputs, order, output, &opts, None, cancel, progress)
}

const NO_ROOM: &str = "moov の場所が足りません";

/// 目次のために空けておく場所が、元のファイルの大きさのこれだけ (分の 1) を超えるなら、空けずに、書き終えてから全体をずらす
/// (小さなファイルで、余りの分だけ大きくなったのが目立たないように。小さければ、書き直しもすぐ終わる)
const ROOM_SHARE: i64 = 50;

fn copy_as(inputs: &[Input], order: &[(usize, usize)], output: &Path, opts: &Options, front: Option<fn(i64) -> Moov>, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let gate = Gate::default();
    let mut readers = Vec::new();
    for (i, input) in inputs.iter().enumerate() {
        let maps: Vec<(usize, usize)> = order.iter().enumerate().filter(|(_, (n, _))| *n == i).map(|(o, (_, s))| (*s, o)).collect();
        readers.push(Reader::open(input, &maps, &gate)?);
    }
    let total = readers.iter().map(|r| r.until.unwrap_or(r.ictx.duration().max(0))).max().unwrap_or(0);
    let near: Vec<&Path> = inputs.iter().map(|i| i.path.as_path()).collect();
    let moov = front.map_or(Moov::Last, |f| match opts.room {
        Some(n) => f(n),
        None => {
            let (room, size) = (moov_room(&readers, order), inputs.iter().filter_map(|i| i.path.metadata().ok()).map(|m| m.len() as i64).sum::<i64>());
            if room > size / ROOM_SHARE { Moov::Shift } else { f(room) }
        }
    });
    write_file(readers, order, &near, total, output, opts, moov, &gate, cancel, progress)
}

/// 出力を開き、`readers` のパケットを時刻の順に写して、閉じる。`near`: 元のファイル (同じ HDD かを見る)
#[allow(clippy::too_many_arguments)]
fn write_file(readers: Vec<Reader>, order: &[(usize, usize)], near: &[&Path], total: i64, output: &Path, opts: &Options, moov: Moov, gate: &Gate, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let (mut octx, sink) = create(output, near, opts, moov, gate)?;
    let r = write_all(&mut octx, readers, order, total, is_mp4(output), opts, moov, cancel, progress);
    // 写し終えた。ためてある分をディスクまで書き終えるのに、遅いドライブでは 10 秒以上かかることがある (画面には「仕上げ中」と出る)
    if r.is_ok() {
        progress(1.0);
    }
    close(octx, sink, r)
}

/// 書き手を閉じて、ディスクまで書き終える。書き込みのエラーがあれば、FFmpeg のエラーよりそちらを返す (空きが足りないなどの理由が分かるように)
fn close(octx: ff::format::context::Output, sink: Sink, r: Result<()>) -> Result<()> {
    drop(octx);
    let r = match (r, sink.take_error()) {
        (_, Some(e)) => Err(e.into()),
        (Ok(()), None) => sink.finish().map_err(Into::into),
        (e, None) => e,
    };
    sink.close();
    r
}

#[allow(clippy::too_many_arguments)]
fn write_all(octx: &mut ff::format::context::Output, mut readers: Vec<Reader>, order: &[(usize, usize)], total: i64, mp4: bool, opts: &Options, moov: Moov, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    for (o, &(i, s)) in order.iter().enumerate() {
        let r = readers.get(i).ok_or_else(|| err(tf!("ストリーム {i}:{s} がありません")))?;
        let tag = opts.tags.iter().find(|t| t.0 == o).map(|t| t.1);
        add_stream(octx, &r.ictx, s, &r.path, r.big, tag, mp4, opts.vr, r.from_middle)?;
    }
    set_default(octx);
    copy_chapters(octx, &readers)?;
    if let Some(r) = readers.first() {
        copy_metadata(octx, r)?;
    }
    write_header(octx, opts, moov)?;
    let mut w = Muxer::new(octx, mp4 && opts.fill);
    let mut left = match moov {
        // 題名などの分を除いて
        Moov::Room(n) => (n - (1 << 20)) / MOOV_PER_PACKET,
        _ => i64::MAX,
    };
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(err(tr!("中止しました")));
        }
        left -= 1;
        if left < 0 {
            return Err(err(NO_ROOM));
        }
        let Some(n) = next_of(&mut readers)? else { break };
        w.write(octx, n.packet, n.out, n.dts, 0)?;
        if total > 0 {
            progress((n.dts as f64 / total as f64).clamp(0.0, 1.0));
        }
    }
    octx.write_trailer()?;
    Ok(())
}

/// 題名などを、出力に写す
fn copy_metadata(octx: &mut ff::format::context::Output, r: &Reader) -> Result<()> {
    // SAFETY: 開いている入力の題名などを、出力に写すだけ
    unsafe {
        let md = &mut (*octx.as_mut_ptr()).metadata;
        check(ffi::av_dict_copy(md, (*r.ictx.as_ptr()).metadata, ffi::AV_DICT_DONT_OVERWRITE))?;
        // 元の入れ物の種類の印は写さない
        for k in [c"major_brand", c"minor_version", c"compatible_brands"] {
            check(ffi::av_dict_set(md, k.as_ptr(), null(), 0))?;
        }
    }
    Ok(())
}

/// 次に書くパケット
struct Next {
    packet: ff::Packet,
    /// 入力の番号と、出力のストリームの番号
    from: usize,
    out: usize,
    /// 復号の順の時刻の見込み (マイクロ秒)
    dts: i64,
}

/// 入力の中で、いちばん早いパケット (なければ None)
fn next_of(readers: &mut [Reader]) -> Result<Option<Next>> {
    let mut first: Option<(usize, i64)> = None;
    for (i, r) in readers.iter_mut().enumerate() {
        if let Some(t) = r.peek()? && first.is_none_or(|f| t < f.1) {
            first = Some((i, t));
        }
    }
    let Some((from, _)) = first else { return Ok(None) };
    let r = &mut readers[from];
    let (packet, dts) = r.next.take().expect("peek した");
    let out = r.streams[packet.stream()].out.expect("写すストリームだけ");
    Ok(Some(Next { packet, from, out, dts }))
}

/// ファイルの全部のストリームの並び (`-map 0`。FFmpeg の入れ物の書き手が受け付けないデータのストリームは除く)
pub fn all_streams(path: &Path) -> Result<Vec<usize>> {
    crate::init();
    Ok(streams_of(&ff::format::input(path)?))
}

fn streams_of(ictx: &ff::format::context::Input) -> Vec<usize> {
    ictx.streams().filter(|s| !matches!(s.parameters().medium(), ff::media::Type::Data | ff::media::Type::Unknown)).map(|s| s.index()).collect()
}

/// `join` で書く範囲 1 つ: 入力 (映像のファイルと、重ねる音声など) と、出力の並び (入力の番号, ストリームの番号)。
/// 2 つ目からの範囲は、後ろのほうのストリームがなくてもよい (途中で終わる音声)
#[derive(Clone, Debug)]
pub struct Part {
    pub inputs: Vec<Input>,
    pub order: Vec<(usize, usize)>,
}

/// `join` で書ける範囲か: 確かめた入れ物で、どの範囲も同じ並び・同じ形式。復号に要る情報 (SPS など) も同じ
/// (違うファイルをつなぐと、後ろの範囲を復号できない。H.264 なら `concat` が中に入れ直すので、そちらに任せる)
pub fn joinable(parts: &[Part]) -> bool {
    crate::init();
    let mut files: Vec<(&Path, ff::format::context::Input)> = Vec::new();
    for i in parts.iter().flat_map(|p| &p.inputs) {
        if !files.iter().any(|f| f.0 == i.path) {
            match ff::format::input(&i.path) {
                Ok(f) if proven(&f) => files.push((&i.path, f)),
                _ => return false,
            }
        }
    }
    let par = |p: &Part, o: usize| -> Option<ff::codec::Parameters> {
        let &(i, s) = p.order.get(o)?;
        let path = &p.inputs.get(i)?.path;
        let st = files.iter().find(|f| f.0 == path)?.1.stream(s)?;
        (!remade(&st)).then(|| st.parameters())
    };
    let Some(first) = parts.first() else { return false };
    let base: Vec<_> = (0..first.order.len()).map(|o| par(first, o)).collect();
    !base.is_empty()
        && parts.iter().all(|p| {
            (1..=base.len()).contains(&p.order.len()) && (0..p.order.len()).all(|o| match (&base[o], par(p, o)) {
                // SAFETY: 開いているファイルの項目を読むだけ
                (Some(a), Some(b)) => unsafe { alike(&*a.as_ptr(), &*b.as_ptr()) },
                _ => false,
            })
        })
}

/// 続けて 1 本のストリームに入れてよいか
///
/// # Safety
/// `extradata` が生きていること
unsafe fn alike(a: &ffi::AVCodecParameters, b: &ffi::AVCodecParameters) -> bool {
    let extra = |p: &ffi::AVCodecParameters| {
        // FLAC の頭の情報は、長さや中身の要約なので、ファイルごとに違う (復号には、`shape` の中のものだけでよい)
        // SAFETY: 呼ぶ側の約束
        if p.extradata.is_null() || p.codec_id == ffi::AVCodecID::AV_CODEC_ID_FLAC { &[][..] } else { unsafe { std::slice::from_raw_parts(p.extradata, p.extradata_size.max(0) as usize) } }
    };
    let shape = |p: &ffi::AVCodecParameters| (p.codec_type, p.codec_id, p.format, p.width, p.height, p.sample_rate, p.ch_layout.nb_channels, p.bits_per_coded_sample);
    // データ (カメラの記録など) は、コーデックではなく印で見分ける
    let tag = |p: &ffi::AVCodecParameters| (p.codec_type == ffi::AVMediaType::AVMEDIA_TYPE_DATA).then_some(p.codec_tag);
    a.codec_type != ffi::AVMediaType::AVMEDIA_TYPE_UNKNOWN && shape(a) == shape(b) && tag(a) == tag(b) && extra(a) == extra(b)
}

/// 入れ物の書き手が、題名などの情報と章から作り直すトラックか (タイムコードと、章の文字)。元のトラックを写すと、中身が頭から終わりまで続く 1 つの
/// ものなので、途中から切り出したときに、その前の分の空白が頭に付く
pub(crate) fn remade(st: &ff::format::stream::Stream) -> bool {
    // SAFETY: 開いている入力のストリームの項目を読むだけ
    unsafe {
        let s = &*st.as_ptr();
        // 章の文字には、FFmpeg の読み手が、読まなくてよい印を付ける
        (*s.codecpar).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_DATA && ((*s.codecpar).codec_tag == u32::from_le_bytes(*b"tmcd") || s.discard == ffi::AVDiscard::AVDISCARD_ALL)
    }
}

/// 範囲を順につないで (1 つだけでもよい)、元から 1 回で書く。ffmpeg.exe の `-ss`・`-to`・`-c copy` (`copy`) や、そうして作った範囲ごとのファイルを
/// `concat` でつなぐのと違うのは:
/// - 映像: 復号の順で切ると、B フレームのある映像では、範囲の終わりの直前のコマが抜け、頭には、先頭のキーフレームより前に表示されるコマ (前の GOP がないと
///   復号できない) が残る。ここでは、選んだ範囲のコマが全部入るいちばん手前で切り、復号できないコマは入れない (`Track::video`)
/// - 頭: 映像を 0 秒から始める。圧縮した音声はパケットの途中では切れないので、MP4・MOV では、はみ出した分を「鳴らさない」とする (書き手が、0 秒より前の
///   時刻から作る)。MKV にはその印がないので、映像が長くて音声の 1 パケット (20 ミリ秒ほど) だけ後から始まる
/// - 範囲の中では、映像と音声の時刻の関係は元のまま。MOV・MP4 の PCM は、映像と同じ所で 1 サンプルずつ切り、空いた所は無音で埋めるので (`Pcm`)、
///   映像のコマはつなぎ目も等間隔で続く。ほかの音声は、パケットが途切れずに続く所を選ぶ。映像のつなぎ目は、長くても音声の 1 パケット (20 ミリ秒
///   ほど) だけ空く
/// - HEVC の、前の GOP とつながったキーフレーム (CRA) から始まる範囲は、その印だけを書き替える (`unlink`)
/// - 範囲の端にかかる字幕・章は、範囲の中だけに切る。タイムコードは、最初に映るコマのものにする (`move_timecode`)
///
/// `concat` (ffmpeg.exe も) では、範囲ごとのファイルの頭の空き (B フレームの並べ替えの分) が長さに入り、MOV・MP4 では 2 つ目からのつなぎ目で余分に間が
/// 空く。MOV・MP4 の PCM は隙間を書けないので、そのたびに音声が前へずれ、積み重なる (B フレームのある 30 fps の素材で、つなぎ目 1 つにつき約 0.1 秒)。
///
/// 題名などは 1 つ目の範囲のもの
pub fn join(parts: &[Part], output: &Path, opts: Options, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    let gate = Gate::default();
    let near: Vec<&Path> = parts.iter().flat_map(|p| &p.inputs).map(|i| i.path.as_path()).collect();
    let (mut octx, sink) = create(output, &near, &opts, Moov::Last, &gate)?;
    let r = join_all(&mut octx, parts, is_mp4(output), &opts, &gate, cancel, progress);
    if r.is_ok() {
        progress(1.0);
    }
    close(octx, sink, r)?;
    tagged(output, parts.first().and_then(|p| vr_for(&opts, &p.inputs, &p.order)))
}

/// 範囲の頭で、映像と音声が、先頭のキーフレームよりこれだけ (マイクロ秒) 後ろまでそろうのを待って、つなぐ所を決める
const LEAD: i64 = 200_000;
/// 待つのはここまで (途中で終わった音声のように、来ないものは待たない)
const HEAD: i64 = 2_000_000;
/// 音声が映像よりこれだけ (マイクロ秒) まで長くても、映像どうしを続ける (録画の終わりは、映像と音声で少し違う)。もっと長ければ (映像だけ先に終わる
/// ファイル)、音声の終わりに続ける。範囲の頭で、映像だけ遅れて始まるときも同じ
const TAIL: i64 = 50_000;
/// 範囲の終わりから先の音声を、映像の終わりが決まるまで取っておく長さ (マイクロ秒)
const AFTER: i64 = 1_000_000;
/// 入れ物の時刻の丸めの分 (マイクロ秒。MKV は 1 ミリ秒の単位)
const SLACK: i64 = 1_000;

/// つなぐ範囲の中の、ストリーム 1 本 (時刻は `Reader` のもの。マイクロ秒)
struct Track {
    kind: ffi::AVMediaType,
    /// 最初のパケットの時刻 (映像なら、先頭のキーフレームの、表示の時刻)
    first: Option<i64>,
    /// いちばん早い時刻 (ふつうは `first` と同じ)
    low: i64,
    /// いちばん遅いパケットの、時刻と終わり
    top: (i64, i64),
    /// この範囲の分は終わった (この範囲にないストリームも)
    over: bool,
}

/// 読んだパケットを、つなぐときにどうするか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Write,
    /// 映像の終わりが決まるまで取っておく
    Wait,
    Skip,
    /// ここから先は、この範囲に要らない
    Over,
}

impl Track {
    fn is(&self, kind: ffi::AVMediaType) -> bool {
        self.kind == kind
    }

    /// 映像か音声
    fn av(&self) -> bool {
        matches!(self.kind, ffi::AVMediaType::AVMEDIA_TYPE_VIDEO | ffi::AVMediaType::AVMEDIA_TYPE_AUDIO)
    }

    fn see(&mut self, a: i64, b: i64) {
        self.first.get_or_insert(a);
        self.low = self.low.min(a);
        if a > self.top.0 {
            self.top = (a, b);
        }
    }

    /// 復号の順に来た、`a` から `b` まで表示されるコマ。`until`: 範囲の終わり。`alone`: 先頭のキーフレームより前に表示されるコマが、前の GOP なしで
    /// 復号できるか
    fn video(&mut self, a: i64, b: i64, until: Option<i64>, alone: impl Fn() -> bool) -> Fate {
        if self.first.is_some_and(|key| a < key) && !alone() {
            return Fate::Skip;
        }
        // 範囲の外まで来た。間に、まだ来ていない範囲の中のコマ (B フレーム) があれば、その復号に要るので写す
        let next = self.top.1;
        if self.first.is_some() && a > self.top.0 && until.is_some_and(|u| a >= u - SLACK && (a < next + (b - a) / 2 || next >= u - SLACK)) {
            return Fate::Over;
        }
        self.see(a, b);
        Fate::Write
    }
}

fn join_all(octx: &mut ff::format::context::Output, parts: &[Part], mp4: bool, opts: &Options, gate: &Gate, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    use ffi::AVMediaType::{AVMEDIA_TYPE_ATTACHMENT as ATTACHED, AVMEDIA_TYPE_AUDIO as AUDIO, AVMEDIA_TYPE_VIDEO as VIDEO};
    let open = |p: &Part| -> Result<Vec<Reader>> {
        let one = |(i, input): (usize, &Input)| {
            let maps: Vec<(usize, usize)> = p.order.iter().enumerate().filter(|(_, (n, _))| *n == i).map(|(o, (_, s))| (*s, o)).collect();
            if input.start > 0.0 {
                return Reader::open(input, &maps, gate);
            }
            // 頭から始めるなら、頭出しをしない (映像が遅れて始まるファイルで、その前の音声が飛ばされる)
            let mut r = Reader::open(&Input { end: None, ..input.clone() }, &maps, gate)?;
            r.until = input.end.map(|e| (e * 1e6).round() as i64);
            Ok(r)
        };
        p.inputs.iter().enumerate().map(one).collect()
    };
    let first = parts.first().ok_or_else(|| err(tr!("つなぐファイルがありません")))?;
    let mut readers = open(first)?;
    for (o, &(i, s)) in first.order.iter().enumerate() {
        let r = readers.get(i).ok_or_else(|| err(tf!("ストリーム {i}:{s} がありません")))?;
        add_stream(octx, &r.ictx, s, &r.path, r.big, opts.tags.iter().find(|t| t.0 == o).map(|t| t.1), mp4, opts.vr, r.from_middle)?;
    }
    set_default(octx);
    copy_metadata(octx, &readers[0])?;
    move_timecode(octx, first, &readers, gate)?;
    write_header(octx, opts, Moov::Last)?;
    let mut w = Muxer::new(octx, mp4);
    // SAFETY: 目次を書き始めた出力のストリームの項目を読むだけ。カバー画像は、映像ではなく添付ファイルとして扱う
    let kinds: Vec<_> = unsafe {
        let list = std::slice::from_raw_parts((*octx.as_ptr()).streams, first.order.len());
        list.iter().map(|s| if (**s).disposition & ffi::AV_DISPOSITION_ATTACHED_PIC != 0 { ATTACHED } else { (*(**s).codecpar).codec_type }).collect()
    };
    let length = |p: &Part, r: &[Reader]| p.inputs.iter().zip(r).map(|(i, r)| i.end.map_or(r.ictx.duration().max(0), |e| ((e - i.start) * 1e6) as i64)).max().unwrap_or(0);
    let total: f64 = parts.iter().map(|p| p.inputs.iter().filter_map(|i| i.end.map(|e| e - i.start)).fold(0.0, f64::max) * 1e6).sum();
    let mut done = 0;
    // 出力のストリームごとの、最後のパケットの時刻と終わり (出力の時刻)
    let mut ends = vec![(0i64, 0i64); kinds.len()];
    let mut chapter = None;
    for (k, part) in parts.iter().enumerate() {
        if k > 0 {
            readers = open(part)?;
        }
        let len = length(part, &readers);
        let whole = part.inputs.iter().all(|i| i.start <= 0.0);
        // 出力の頭で、音声をパケットの途中から鳴らせる入れ物か
        let exact = k == 0 && mp4;
        // 範囲の終わりは、復号の順の時刻ではなく、下で決める
        let until: Vec<Option<i64>> = readers.iter().map(|r| r.until).collect();
        for u in readers.iter_mut().filter_map(|r| r.until.as_mut()) {
            *u += AFTER;
        }
        let mut tracks: Vec<Track> = kinds.iter().enumerate().map(|(o, &kind)| Track { kind, first: None, low: i64::MAX, top: (i64::MIN, i64::MIN), over: o >= part.order.len() }).collect();
        // 書くパケット (時刻をずらす長さが決まるまで、ためておく) と、取っておく音声
        let (mut held, mut late): (Vec<Timed>, Vec<Timed>) = Default::default();
        // 時刻をずらす長さと、範囲の頭 (1 つ目のファイルを頭から写すときは None)
        let mut shift: Option<(i64, Option<i64>)> = None;
        let mut now = ends.clone();
        // 字幕やデータがあれば、映像と音声が終わってからも、範囲の終わりの少し先まで読む (入れ物の中で、映像と離れた所に並んでいることがある)
        let far = tracks.iter().any(|t| !t.over && !t.av() && !t.is(ATTACHED));
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(err(tr!("中止しました")));
            }
            let next = next_of(&mut readers)?;
            let last = next.is_none() || tracks.iter().any(Track::av) && readers.iter().flat_map(|r| &r.streams).all(|s| s.done || s.out.is_none_or(|o| !tracks[o].av()));
            if let Some(mut n) = next {
                if tracks[n.out].is(ATTACHED) {
                    // 長さはないのと同じ (短い印が付いていて、`clip` が範囲の外とみなす)
                    n.packet.set_duration(0);
                }
                if total > 0.0 {
                    progress(((done + n.dts.clamp(0, len)) as f64 / total).clamp(0.0, 1.0));
                }
                let (from, s, u) = (n.from, n.packet.stream(), until[n.from]);
                let par = param(&readers, &n);
                // SAFETY: 読んだばかりのパケットと、開いている入力のストリームを読むだけ
                let at = unsafe { span(&*n.packet.as_ptr(), &**(*readers[from].ictx.as_ptr()).streams.add(s), n.dts) }.filter(|_| tracks[n.out].av());
                // PCM は、範囲の終わりにかかるパケットも、あとで途中で切る
                let inside = u.is_none_or(|u| match at {
                    Some((_, b)) if w.pcm[n.out].is_some() => b <= u + SLACK,
                    _ => n.dts < u,
                });
                let t = &mut tracks[n.out];
                // 途中から始めるなら、キーフレームより前に表示されるコマは、範囲の外。ファイルの頭からなら、復号できるものは入れる (HEVC でなければ、できるか
                // どうかは分からない。出力の頭なら、元のファイルのとおりに)
                let alone = || whole && (matches!(picture(&n.packet, par), Some((6 | 7, _))) || k == 0 && par.codec_id != ffi::AVCodecID::AV_CODEC_ID_HEVC);
                let fate = match at {
                    _ if t.over || k > 0 && t.is(ATTACHED) => Fate::Skip,
                    Some((a, b)) if t.is(VIDEO) => t.video(a, b, u, alone),
                    Some((a, b)) if inside => {
                        t.see(a, b);
                        Fate::Write
                    }
                    Some(_) => Fate::Wait,
                    None if inside => Fate::Write,
                    None => Fate::Over,
                };
                match fate {
                    Fate::Write => held.push((n, at)),
                    Fate::Wait => late.push((n, at)),
                    Fate::Skip => {}
                    Fate::Over => (t.over, readers[from].streams[s].done) = (true, !far || !t.av()),
                }
            }
            // 映像が終わったら、そこまでの音声を書く
            if last || tracks.iter().all(|t| t.over || !t.is(VIDEO)) {
                let (top, cut) = tracks.iter().filter(|t| t.is(VIDEO) && t.first.is_some()).fold((None, true), |(top, cut), t| (top.max(Some(t.top.1)), cut && t.over));
                for (mut n, at) in late.drain(..) {
                    let (Some((a, b)), Some(u)) = (at, until[n.from]) else { continue };
                    // 映像が範囲の終わりより先になくなったか、映像がなければ、範囲の終わりまで
                    let end = top.filter(|_| cut).unwrap_or(u.max(top.unwrap_or(u)));
                    let t = &mut tracks[n.out];
                    if a >= end {
                        (t.over, readers[n.from].streams[n.packet.stream()].done) = (true, !far);
                        continue;
                    }
                    let b = match &w.pcm[n.out] {
                        Some(pcm) if b > end + SLACK => {
                            pcm.cut(&mut n.packet, end - a);
                            end
                        }
                        _ => b,
                    };
                    t.see(a, b);
                    held.push((n, Some((a, b))));
                }
            }
            if shift.is_none() && !held.is_empty() && (last || ready(&tracks, whole)) {
                shift = Some(if k == 0 && whole {
                    // 圧縮した音声の頭の、鳴らない部分 (0 秒より前) は、元のファイルと同じく、0 秒より前のままにできる
                    let low = |t: &Track| if exact && t.is(AUDIO) { t.low.max(0) } else { t.low };
                    (-tracks.iter().filter(|t| t.first.is_some()).map(low).min().unwrap_or(0), None)
                } else {
                    let (by, head) = follow(&tracks, &held, &ends, &w.pcm, whole, exact);
                    w.next_part(head + by);
                    (by, Some(head))
                });
            }
            if let Some((by, head)) = shift {
                for (mut n, at) in held.drain(..) {
                    let (o, u) = (n.out, until[n.from]);
                    // 前の範囲の音声と重なるパケットか、頭より前で終わるパケット
                    let early = |a: i64, b: i64| if exact { b + by < SLACK } else { a + by < ends[o].1 - (b - a) / 2 };
                    match at {
                        // PCM は、`Pcm` が 1 サンプルずつ削る
                        Some((a, b)) if head.is_some() && tracks[o].is(AUDIO) && w.pcm[o].is_none() && early(a, b) => continue,
                        Some((a, b)) if b + by > now[o].1 => now[o] = (a + by, b + by),
                        None if !clip(&mut n, head, u) => continue,
                        _ => {}
                    }
                    if k > 0 && tracks[o].is(VIDEO) && at.is_some_and(|a| tracks[o].first == Some(a.0)) && let Some((CRA, size)) = picture(&n.packet, param(&readers, &n)) {
                        unlink(&mut n.packet, size);
                    }
                    w.write(octx, n.packet, o, n.dts, by)?;
                }
            }
            // 映像と音声が終わったら、次の字幕などを探して、ずっと先まで読まない
            if last || tracks.iter().any(Track::av) && tracks.iter().all(|t| t.over || !far && !t.av()) {
                break;
            }
        }
        let (by, head) = shift.unwrap_or_default();
        let end = tracks.iter().zip(&now).filter(|(t, _)| t.av() && t.first.is_some()).map(|(_, e)| e.1).max().unwrap_or(0);
        join_chapters(octx, &readers, by, head.map_or(0, |h| h + by), end, &mut chapter)?;
        ends = now;
        done += len;
    }
    octx.write_trailer()?;
    Ok(())
}

/// タイムコードを、最初に映るコマのものにする。入れ物の書き手は、題名などの情報の「timecode」を頭のコマのものとして、タイムコードのトラックを作るので、
/// 途中から切り出すときは、その分だけ進めておく
fn move_timecode(octx: &mut ff::format::context::Output, first: &Part, readers: &[Reader], gate: &Gate) -> Result<()> {
    const KEY: &std::ffi::CStr = c"timecode";
    // SAFETY: 開いている入力・出力のストリームの項目と題名などの情報を読み、出力の情報を書き替えるだけ
    unsafe {
        let oc = &mut *octx.as_mut_ptr();
        let list = std::slice::from_raw_parts(oc.streams, oc.nb_streams as usize);
        let video = |s: &&ffi::AVStream| (*s.codecpar).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO && s.disposition & ffi::AV_DISPOSITION_ATTACHED_PIC == 0;
        let Some((o, rate)) = list.iter().map(|s| &**s).enumerate().find(|(_, s)| video(s)).map(|(o, s)| (o, s.avg_frame_rate)) else { return Ok(()) };
        let (i, s) = first.order[o];
        let has = |d: *mut ffi::AVDictionary| !ffi::av_dict_get(d, KEY.as_ptr(), null(), 0).is_null();
        // 元のトラックに、どの映像のものかの印がなければ、映像に付ける
        if !has(oc.metadata) && !list.iter().any(|s| has((**s).metadata)) {
            let Some(t) = readers[i].ictx.streams().filter(remade).find_map(|s| s.metadata().get("timecode").map(str::to_string)) else { return Ok(()) };
            let t = std::ffi::CString::new(t).unwrap_or_default();
            check(ffi::av_dict_set(&mut (*list[o]).metadata, KEY.as_ptr(), t.as_ptr(), 0))?;
        }
        let input = &first.inputs[i];
        if input.start <= 0.0 || rate.num <= 0 {
            return Ok(());
        }
        let mut r = Reader::open(input, &[(s, 0)], gate)?;
        r.peek()?;
        let Some(at) = r.next.as_ref().and_then(|(p, _)| p.pts().map(|t| ffi::av_rescale_q(t, (*p.as_ptr()).time_base, US))) else { return Ok(()) };
        let frames = ((input.start + at as f64 / 1e6) * fps_of(rate)).round() as i32;
        for d in std::iter::once(&mut oc.metadata).chain(list.iter().map(|s| &mut (**s).metadata)) {
            let e = ffi::av_dict_get(*d, KEY.as_ptr(), null(), 0);
            let mut tc: ffi::AVTimecode = std::mem::zeroed();
            if !e.is_null() && ffi::av_timecode_init_from_string(&mut tc, rate, (*e).value, std::ptr::null_mut()) >= 0 {
                let mut text = [0; ffi::AV_TIMECODE_STR_SIZE as usize];
                tc.flags |= ffi::AVTimecodeFlag::AV_TIMECODE_FLAG_24HOURSMAX as u32;
                ffi::av_timecode_make_string(&tc, text.as_mut_ptr(), frames);
                check(ffi::av_dict_set(d, KEY.as_ptr(), text.as_ptr(), 0))?;
            }
        }
    }
    Ok(())
}

/// パケットと、出る時刻・終わる時刻 (`span`)
type Timed = (Next, Option<(i64, i64)>);

/// つなぐ所を決められるだけ、パケットがそろったか
fn ready(tracks: &[Track], whole: bool) -> bool {
    use ffi::AVMediaType::{AVMEDIA_TYPE_AUDIO, AVMEDIA_TYPE_VIDEO};
    let first = |kind| tracks.iter().filter(|t| t.is(kind)).filter_map(|t| t.first).min();
    let Some(from) = first(AVMEDIA_TYPE_VIDEO).or(first(AVMEDIA_TYPE_AUDIO).map(|a| if whole { a } else { a.max(0) })) else { return false };
    tracks.iter().all(|t| t.over || !t.av() || t.top.0 >= from + LEAD) || tracks.iter().any(|t| t.top.0 >= from + HEAD)
}

/// 字幕などを、範囲の中 (`head` から `until` まで。マイクロ秒) だけに切る。範囲の中に出ないものは false
fn clip(n: &mut Next, head: Option<i64>, until: Option<i64>) -> bool {
    // SAFETY: 読んだばかりのパケットの時刻を書き換えるだけ
    unsafe {
        let p = &mut *n.packet.as_mut_ptr();
        let tb = p.time_base;
        let at = |t: i64| ffi::av_rescale_q(t, US, tb);
        let start = if p.pts != NOPTS { p.pts } else { at(n.dts) };
        let end = if p.duration > 0 { start + p.duration } else { i64::MAX };
        let (a, b) = (head.map_or(start, |h| start.max(at(h))), until.map_or(end, |u| end.min(at(u))));
        if a >= b {
            return false;
        }
        (p.pts, p.dts, p.duration) = (a, a, if p.duration > 0 { b - a } else { 0 });
        true
    }
}

/// 範囲を、前の範囲 (`ends` まで) に続けるために、時刻をずらす長さと、範囲の頭 (ずらす前の時刻)。`whole`: ファイルの頭から始まる範囲。`exact`: 音声を
/// パケットの途中から鳴らせて (音声のパケットの頭に合わせなくてよい)、映像も、頭のコマのいくつかを見せずにおける
fn follow(tracks: &[Track], held: &[Timed], ends: &[(i64, i64)], pcm: &[Option<Pcm>], whole: bool, exact: bool) -> (i64, i64) {
    use ffi::AVMediaType::{AVMEDIA_TYPE_AUDIO as AUDIO, AVMEDIA_TYPE_VIDEO as VIDEO};
    let low = |kind| tracks.iter().filter(|t| t.is(kind) && t.first.is_some()).map(|t| t.low).min();
    let last = |kind| tracks.iter().zip(ends).filter(|(t, _)| t.is(kind)).map(|(_, e)| *e).max_by_key(|e| e.1);
    // 出力の頭なら、重ねたファイルの映像がもっと前のキーフレームから来ても、1 本目の映像の頭から (その前の分は、書き手が、見せない印を付ける)
    let main = || tracks.iter().find(|t| t.is(VIDEO) && t.first.is_some()).map(|t| t.low);
    let (video, sound) = (if exact { main() } else { low(VIDEO) }, low(AUDIO));
    let end = match (last(VIDEO), last(AUDIO)) {
        (Some(v), Some(a)) if a.0 > v.1 + TAIL => a.1,
        (Some(v), _) => v.1,
        (None, a) => a.map_or(0, |a| a.1),
    };
    let head = match (video, sound) {
        // 映像だけ遅れて始まるファイル: 音声の頭から (0 秒より前は、圧縮した音声の、鳴らない部分)
        (Some(v), Some(s)) if whole && s.max(0) < v - TAIL => s.max(0),
        // 途中から始めるときは、音声がキーフレームより 0.1 秒ほど手前から来ることがある。映像の頭に合わせる
        (Some(v), _) => v,
        (None, Some(s)) if !whole => s.max(0),
        (None, s) => s.unwrap_or(0),
    };
    let by = end - head;
    if exact {
        return (by, head);
    }
    // 前の音声の終わりに、間を空けずに続けられるパケットのうち、いちばん後ろのもの (映像のつなぎ目の間が、いちばん短くなる)。隙間があると、時刻を見ずに
    // 詰めて鳴らすソフトで、つなぎ目のたびにずれていく
    let main = tracks.iter().zip(pcm).position(|(t, p)| t.is(AUDIO) && p.is_none());
    let by = main.and_then(|o| held.iter().filter(|h| h.0.out == o).filter_map(|h| Some(ends[o].1 - h.1?.0)).filter(|s| *s >= by).min()).unwrap_or(by);
    (by, head)
}

/// パケットの元のストリームの形式
fn param<'a>(readers: &'a [Reader], n: &Next) -> &'a ffi::AVCodecParameters {
    // SAFETY: 開いている入力のストリームの項目を指すだけ (入力は `readers` が持っている)
    unsafe { &*(**(*readers[n.from].ictx.as_ptr()).streams.add(n.packet.stream())).codecpar }
}

/// HEVC の、前の GOP とつながったキーフレーム (開いた GOP) の NAL の種類
const CRA: u32 = 21;

/// HEVC のパケットの絵の種類 (最初のスライスの NAL の種類) と、NAL の長さの印のバイト数。キーフレームより前に表示されるコマは、6・7 (RADL) なら前の
/// GOP なしで復号でき、8・9 (RASL) ではできない (ほかの形式の B フレームも)
fn picture(p: &ff::Packet, par: &ffi::AVCodecParameters) -> Option<(u32, usize)> {
    if par.codec_id != ffi::AVCodecID::AV_CODEC_ID_HEVC || par.extradata.is_null() || par.extradata_size < 23 {
        return None;
    }
    // SAFETY: 開いている入力の hvcC の、中のバイトを読むだけ
    let (version, size) = unsafe { (*par.extradata, *par.extradata.add(21) as usize % 4 + 1) };
    let mut d = p.data().filter(|_| version == 1)?;
    while d.len() > size + 2 {
        match hevc_tiles::nal_type(&d[size..]) {
            t if t < 32 => return Some((t, size)),
            _ => d = d.get(size + d[..size].iter().fold(0, |v, b| v << 8 | *b as usize)..)?,
        }
    }
    None
}

/// HEVC の CRA を、つなぎ目のための種類 (BLA。16) に替える。スライスの頭の並びは同じなので、替えるのは NAL の種類だけ。CRA のままだと、復号する側は
/// コマの番号を前の続きとして数え、番号の桁が少ない素材では、飛ばしたコマの数によっては「前より前のコマ」とみなして、つなぎ目の数コマの順番を取り違える。
/// (並びの終わりの印 (EOS) を挟むやり方では、まだ表示していない前のコマが捨てられる)
fn unlink(p: &mut ff::Packet, size: usize) {
    // SAFETY: 中身をほかと分け合っていれば、写しを作るだけ
    if unsafe { ffi::av_packet_make_writable(p.as_mut_ptr()) } < 0 {
        return;
    }
    let mut d = p.data_mut().unwrap_or(&mut []);
    while d.len() > size + 2 {
        if hevc_tiles::nal_type(&d[size..]) == CRA {
            d[size] = d[size] & 0x81 | 16 << 1;
        }
        let n = size + d[..size].iter().fold(0, |v, b| v << 8 | *b as usize);
        d = std::mem::take(&mut d).get_mut(n..).unwrap_or(&mut []);
    }
}

/// 映像・音声のパケットの、出る時刻と終わる時刻 (マイクロ秒)。ほかのものは None。`dts`: 復号の順の時刻の見込み
///
/// # Safety
/// `st` は `p` を読んだストリーム
unsafe fn span(p: &ffi::AVPacket, st: &ffi::AVStream, dts: i64) -> Option<(i64, i64)> {
    // SAFETY: 計算だけの関数と、開いているストリームの項目の読み込み
    unsafe {
        let par = st.codecpar;
        let us = |t: i64| ffi::av_rescale_q(t, p.time_base, US);
        let (t, frames) = match (*par).codec_type {
            // 音声は、書くときに復号の順の時刻を使う (`Muxer::write`)
            ffi::AVMediaType::AVMEDIA_TYPE_AUDIO => (if p.dts != NOPTS { us(p.dts) } else { dts }, ffi::av_get_audio_frame_duration2(par, p.size)),
            ffi::AVMediaType::AVMEDIA_TYPE_VIDEO => (if p.pts != NOPTS { us(p.pts) } else { dts }, 0),
            _ => return None,
        };
        let fps = fps_of(st.avg_frame_rate);
        let len = match frames {
            n if n > 0 && (*par).sample_rate > 0 => ffi::av_rescale_q(n as i64, ffi::AVRational { num: 1, den: (*par).sample_rate }, US),
            // MKV の長さは 1 ミリ秒に丸めてある
            _ if fps > 0.0 && (p.duration <= 0 || (us(p.duration) as f64 - 1e6 / fps).abs() < SLACK as f64) => (1e6 / fps).round() as i64,
            _ => us(p.duration.max(0)),
        };
        Some((t, t + len))
    }
}

/// 同じ並びのファイルを順につなぐ (ffmpeg.exe の `-f concat -i 一覧 -map 0 -c copy`)
pub fn concat(parts: &[PathBuf], output: &Path, opts: Options, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    crate::init();
    let first = parts.first().ok_or_else(|| err(tr!("つなぐファイルがありません")))?;
    let near: Vec<&Path> = parts.iter().map(PathBuf::as_path).collect();
    let gate = Gate::default();
    let vr = opts.vr.or_else(|| crate::vr::of(first, &all_streams(first).ok()?));
    if big_video(first).is_some() {
        concat_big(parts, output, &opts, &gate, cancel, progress)?;
        return tagged(output, vr);
    }
    // つなぎ目の時刻の決め方が同じになるように、ffmpeg.exe と同じ部品 (concat) に読ませる
    let total = parts.iter().filter_map(|p| ff::format::input(p).ok()).map(|i| i.duration().max(0)).sum();
    let io = ff::format::context::StreamIo::from_read_seek(std::io::Cursor::new(crate::cut::concat_list(parts).into_bytes()))?;
    let mut d = ff::Dictionary::new();
    d.set("safe", "0");
    let ictx = ff::format::input_from_stream(io, Some("list.ffconcat"), Some(d))?;
    // タイムコードのトラックなど (切り出したファイルに、題名などの情報から自動で付く) は、書き手が受け付けない
    let maps: Vec<(usize, usize)> = streams_of(&ictx).into_iter().enumerate().map(|(o, s)| (s, o)).collect();
    let order: Vec<(usize, usize)> = maps.iter().map(|(s, _)| (0, *s)).collect();
    let r = Reader::start(ictx, &Input { path: first.clone(), ..Default::default() }, &maps)?;
    // つなぐ部品 (concat) は、元のメタデータを渡さないことがあるので、読んでおいたものを
    let opts = Options { vr, ..opts };
    write_file(vec![r], &order, &near, total, output, &opts, Moov::Last, &gate, cancel, progress)?;
    tagged(output, vr)
}

/// 大きすぎて FFmpeg が読めない映像のあるファイルを順につなぐ (前のファイルの長さだけずらす)
fn concat_big(parts: &[PathBuf], output: &Path, opts: &Options, gate: &Gate, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    let streams = all_streams(&parts[0])?;
    let maps: Vec<(usize, usize)> = streams.iter().enumerate().map(|(o, &s)| (s, o)).collect();
    let near: Vec<&Path> = parts.iter().map(PathBuf::as_path).collect();
    let (mut octx, sink) = create(output, &near, opts, Moov::Last, gate)?;
    let mut join = || -> Result<()> {
        {
            let ictx = ff::format::input(&parts[0])?;
            let big = big_of(&ictx);
            for &s in &streams {
                add_stream(&mut octx, &ictx, s, &parts[0], big, None, is_mp4(output), opts.vr, false)?;
            }
            octx.set_metadata(ictx.metadata().to_owned());
        }
        write_header(&mut octx, opts, Moov::Last)?;
        let mut w = Muxer::new(&octx, false);
        let mut offset = 0;
        for (k, part) in parts.iter().enumerate() {
            let mut r = Reader::open(&Input { path: part.clone(), ..Default::default() }, &maps, gate)?;
            r.offset += offset;
            while r.peek()?.is_some() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(err(tr!("中止しました")));
                }
                let (p, dts) = r.next.take().expect("peek した");
                let o = r.streams[p.stream()].out.expect("写すストリームだけ");
                w.write(&mut octx, p, o, dts, 0)?;
            }
            offset += r.ictx.duration().max(0);
            progress((k + 1) as f64 / parts.len() as f64);
        }
        octx.write_trailer()?;
        Ok(())
    };
    let r = join();
    close(octx, sink, r)
}

fn is_mp4(p: &Path) -> bool {
    p.extension().is_some_and(|e| ["mp4", "mov", "m4v"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn write_header(octx: &mut ff::format::context::Output, o: &Options, moov: Moov) -> Result<()> {
    // SAFETY: 開いたばかりの出力の設定を書き換えるだけ
    unsafe {
        let oc = &mut *octx.as_mut_ptr();
        oc.max_delay = 700_000; // ffmpeg.exe の -muxdelay の既定
        if o.bitexact {
            oc.flags |= ffi::AVFMT_FLAG_BITEXACT;
        }
    }
    let mut d = ff::Dictionary::new();
    if o.make_zero {
        d.set("avoid_negative_ts", "make_zero");
    }
    match moov {
        Moov::Last => {}
        Moov::Room(n) => d.set("moov_size", &n.min(i32::MAX as i64).to_string()),
        Moov::Shift => d.set("movflags", "+faststart"),
    }
    octx.write_header_with(d)?;
    Ok(())
}

/// MOV・MP4 の PCM の続き具合。PCM は 1 サンプルずつ隙間なく並ぶ決まりで、間の空いた時刻を渡しても前に詰めて書かれ、そこから後ろの音が全部ずれる。
/// 空いた所は無音で埋め、重なった所は後ろの頭を削る。範囲の頭より前の音 (切り捨てた部分) は、前が空いていても使わない
struct Pcm {
    /// 1 サンプル (全部のチャンネル) のバイト数
    bytes: i64,
    /// 無音の値
    quiet: u8,
    /// 1 秒のサンプルの数
    rate: i32,
    /// 書いた分の終わりの時刻 (サンプル)
    next: Option<i64>,
    /// これから書く範囲の、頭の時刻 (サンプル)。書き始めたら None。頭では、わずかなずれでも合わせる。途中では、5 ミリ秒までは時刻の揺れとみなす
    /// (そのたびに無音を挟んだり削ったりすると、雑音になる)
    head: Option<i64>,
}

impl Pcm {
    fn of(st: &ffi::AVStream) -> Option<Pcm> {
        use ffi::AVCodecID::*;
        // SAFETY: 開いている出力のストリームの項目を読むだけ
        let par = unsafe { &*st.codecpar };
        let quiet = match par.codec_id {
            AV_CODEC_ID_PCM_S8 | AV_CODEC_ID_PCM_S16LE | AV_CODEC_ID_PCM_S16BE | AV_CODEC_ID_PCM_S24LE | AV_CODEC_ID_PCM_S24BE | AV_CODEC_ID_PCM_S32LE | AV_CODEC_ID_PCM_S32BE | AV_CODEC_ID_PCM_F32LE | AV_CODEC_ID_PCM_F32BE
            | AV_CODEC_ID_PCM_F64LE | AV_CODEC_ID_PCM_F64BE => 0,
            AV_CODEC_ID_PCM_U8 => 0x80,
            AV_CODEC_ID_PCM_ALAW => 0xd5,
            AV_CODEC_ID_PCM_MULAW => 0xff,
            _ => return None,
        };
        // SAFETY: 表を引くだけ
        let bits = unsafe { ffi::av_get_exact_bits_per_sample(par.codec_id) } as i64;
        let bytes = bits / 8 * par.ch_layout.nb_channels as i64;
        (bytes > 0 && st.time_base.num == 1 && st.time_base.den == par.sample_rate).then_some(Pcm { bytes, quiet, rate: par.sample_rate, next: None, head: None })
    }

    /// パケットの、頭から `len` マイクロ秒より先を切る
    fn cut(&self, p: &mut ff::Packet, len: i64) {
        // SAFETY: 計算だけの関数と、読んだばかりのパケットを短くするだけ
        unsafe {
            let p = &mut *p.as_mut_ptr();
            let one = ffi::AVRational { num: 1, den: self.rate };
            let n = ffi::av_rescale_q(len, US, one).clamp(0, p.size as i64 / self.bytes);
            (p.size, p.duration) = ((n * self.bytes) as i32, ffi::av_rescale_q(n, one, p.time_base));
        }
    }

    /// パケット `p` (時刻はサンプル) を、続くように直す。先に入れる無音の (時刻, 長さ) を返す。`p` の大きさが 0 になったら、書くものはない
    fn fit(&mut self, p: &mut ffi::AVPacket) -> Option<(i64, i64)> {
        let len = p.size as i64 / self.bytes;
        let Some(next) = self.next.or(self.head) else {
            self.next = Some(p.dts + len);
            return None;
        };
        let from = self.head.unwrap_or(next).max(next);
        let slack = if self.head.is_some() { 0 } else { self.rate as i64 / 200 };
        if p.dts < from - slack {
            let cut = (from - p.dts).min(len);
            // SAFETY: 中身の中で、頭を後ろへずらすだけ
            p.data = unsafe { p.data.add((cut * self.bytes) as usize) };
            p.size -= (cut * self.bytes) as i32;
            p.duration = len - cut;
            (p.dts, p.pts) = (p.dts + cut, p.dts + cut);
            if p.size == 0 {
                return None;
            }
        }
        self.head = None;
        let gap = p.dts - next;
        let quiet = (gap > slack).then_some((next, gap));
        self.next = Some(if quiet.is_some() { p.dts } else { next } + p.size as i64 / self.bytes);
        quiet
    }
}

/// 出力に書く (ffmpeg_mux.c の of_streamcopy・mux_fixup_ts)。ストリームごとの、直前の時刻を持つ
struct Muxer {
    last: Vec<i64>,
    /// 隙間を無音で埋めるストリーム (つなぐときだけ)
    pcm: Vec<Option<Pcm>>,
    /// 音声の時刻の丸めの続き (av_rescale_delta)
    delta: Vec<i64>,
    /// 同じ時刻を続けて書けない入れ物なら 1
    step: i64,
    timed: bool,
}

impl Muxer {
    /// `fill`: 出力は MOV・MP4 で、PCM の隙間を埋める
    fn new(o: &ff::format::context::Output, fill: bool) -> Muxer {
        let n = o.nb_streams() as usize;
        // SAFETY: 出力の入れ物の種類と、目次を書き始めたストリームの項目を読むだけ
        let (flags, pcm) = unsafe { ((*(*o.as_ptr()).oformat).flags, (0..n).map(|s| if fill { Pcm::of(&**(*o.as_ptr()).streams.add(s)) } else { None }).collect()) };
        Muxer { last: vec![NOPTS; n], pcm, delta: vec![NOPTS; n], step: i64::from(flags & ffi::AVFMT_TS_NONSTRICT as i32 == 0), timed: flags & ffi::AVFMT_NOTIMESTAMPS as i32 == 0 }
    }

    /// 次の範囲を、出力の `head` (マイクロ秒) から書き始める
    fn next_part(&mut self, head: i64) {
        self.delta.fill(NOPTS);
        for p in self.pcm.iter_mut().flatten() {
            // SAFETY: 計算だけの関数
            p.head = Some(unsafe { ffi::av_rescale_q(head, US, ffi::AVRational { num: 1, den: p.rate }) });
        }
    }

    /// 無音を書く (`at` から `len` サンプル。長ければ 1 秒ずつ)
    fn quiet(&mut self, octx: &mut ff::format::context::Output, out: usize, mut at: i64, mut len: i64) -> Result<()> {
        let Some(pcm) = &self.pcm[out] else { return Ok(()) };
        let (bytes, value) = (pcm.bytes, pcm.quiet);
        while len > 0 {
            // SAFETY: 開いている出力の項目を読み、作ったばかりのパケットの時刻を書くだけ
            let rate = unsafe { (**(*octx.as_ptr()).streams.add(out)).time_base };
            let n = len.min(rate.den as i64);
            let mut p = ff::Packet::copy(&vec![value; (n * bytes) as usize]);
            (p.set_pts(Some(at)), p.set_dts(Some(at)), p.set_duration(n), p.set_stream(out));
            p.set_flags(ff::codec::packet::Flags::KEY);
            // SAFETY: 同じ
            unsafe { (*p.as_mut_ptr()).time_base = rate };
            p.write_interleaved(octx)?;
            (at, len) = (at + n, len - n);
        }
        Ok(())
    }

    /// `dts`: 復号の順の時刻の見込み。`shift`: 出力の時刻に足す長さ (どちらもマイクロ秒)
    fn write(&mut self, octx: &mut ff::format::context::Output, mut p: ff::Packet, out: usize, dts: i64, shift: i64) -> Result<()> {
        // SAFETY: 書く前のパケットの時刻を書き換え、出力のストリームの項目を読むだけ
        unsafe {
            let st = &**(*octx.as_mut_ptr()).streams.add(out);
            let par = st.codecpar;
            let audio = (*par).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO;
            let k = &mut *p.as_mut_ptr();
            if k.dts == NOPTS {
                k.dts = ffi::av_rescale_q(dts, US, k.time_base);
            } else if audio {
                k.pts = k.dts;
            }
            if audio {
                // 目の粗い時刻の入れ物からでも、サンプルの数で続きの時刻を決める
                let n = match ffi::av_get_audio_frame_duration2(par, k.size) {
                    0 => (*par).frame_size,
                    n => n,
                };
                k.dts = ffi::av_rescale_delta(k.time_base, k.dts, ffi::AVRational { num: 1, den: (*par).sample_rate }, n, &mut self.delta[out], st.time_base);
                k.pts = k.dts;
                k.duration = ffi::av_rescale_q(k.duration, k.time_base, st.time_base);
            } else {
                ffi::av_packet_rescale_ts(k, k.time_base, st.time_base);
            }
            k.time_base = st.time_base;
            let by = ffi::av_rescale_q(shift, US, st.time_base);
            for t in [&mut k.pts, &mut k.dts] {
                if *t != NOPTS {
                    *t += by;
                }
            }
            // PCM は `Pcm` が続きを決める (重なったときに、下の決まりで時刻を後ろへずらすと、どこまで重なっているか分からなくなる)
            if let Some(pcm) = &mut self.pcm[out] {
                let gap = pcm.fit(k);
                if k.size == 0 {
                    return Ok(());
                }
                if let Some((at, len)) = gap {
                    self.quiet(octx, out, at, len)?;
                }
            }
            let last = self.last[out];
            if self.timed {
                if k.dts != NOPTS && k.pts != NOPTS && k.dts > k.pts {
                    let l = last.wrapping_add(1);
                    let v = k.pts.wrapping_add(k.dts).wrapping_add(l).wrapping_sub(k.pts.min(k.dts).min(l)).wrapping_sub(k.pts.max(k.dts).max(l));
                    (k.pts, k.dts) = (v, v);
                }
                if matches!((*par).codec_type, ffi::AVMediaType::AVMEDIA_TYPE_AUDIO | ffi::AVMediaType::AVMEDIA_TYPE_VIDEO | ffi::AVMediaType::AVMEDIA_TYPE_SUBTITLE) && k.dts != NOPTS && last != NOPTS {
                    let min = last + self.step;
                    if k.dts < min {
                        if k.pts >= k.dts {
                            k.pts = k.pts.max(min);
                        }
                        k.dts = min;
                    }
                }
            }
            self.last[out] = k.dts;
        }
        p.set_stream(out);
        p.write_interleaved(octx)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 範囲の端のコマの選び方 (時刻は 1 コマ = 10)
    #[test]
    fn range_ends() {
        let frames = |list: &[i64], until: Option<i64>, alone: bool| -> Vec<i64> {
            let mut t = Track { kind: ffi::AVMediaType::AVMEDIA_TYPE_VIDEO, first: None, low: i64::MAX, top: (i64::MIN, i64::MIN), over: false };
            let mut out = Vec::new();
            for &f in list {
                match t.video(f * 10_000, (f + 1) * 10_000, until.map(|u| u * 10_000), || alone) {
                    Fate::Write => out.push(f),
                    Fate::Over => break,
                    _ => {}
                }
            }
            out
        };
        // B フレームなし: 終わりの時刻から先のコマは入らない
        assert_eq!(frames(&[0, 1, 2, 3, 4], Some(3), false), [0, 1, 2]);
        assert_eq!(frames(&[0, 1, 2], None, false), [0, 1, 2]);
        // 範囲の中の B フレームが、範囲の外のコマを使うなら、それも入れる。要らなければ入れない
        let b = [0, 4, 2, 1, 3, 8, 6, 5, 7, 12, 10];
        assert_eq!(frames(&b, Some(5), false), [0, 4, 2, 1, 3]);
        assert_eq!(frames(&b, Some(6), false), [0, 4, 2, 1, 3, 8, 6, 5, 7]);
        assert_eq!(frames(&b, Some(9), false), [0, 4, 2, 1, 3, 8, 6, 5, 7]);
        assert_eq!(frames(&b, Some(1), false), [0]);
        // 先頭のキーフレームより前に表示されるコマ: 前の GOP が要るものは入れない
        assert_eq!(frames(&[4, 2, 3, 6, 5], None, false), [4, 6, 5]);
        assert_eq!(frames(&[4, 2, 3, 6, 5], None, true), [4, 2, 3, 6, 5]);
    }

    #[test]
    fn hevc_pictures() {
        let mut head = vec![0u8; 23];
        (head[0], head[21]) = (1, 0xff); // 長さの印は 4 バイト
        let nal = |t: u8, n: usize| [&(n as u32).to_be_bytes()[..], &[t << 1, 1], &vec![0; n - 2]].concat();
        let ask = |codec, head: &mut Vec<u8>, nals: &[&[u8]]| {
            let mut par = ff::codec::Parameters::new();
            // SAFETY: 試験の間だけ、借りた hvcC を指す (`Parameters` が解放する前に外す)
            unsafe {
                let p = &mut *par.as_mut_ptr();
                (p.codec_id, p.extradata, p.extradata_size) = (codec, head.as_mut_ptr(), head.len() as i32);
                let r = picture(&ff::Packet::copy(&nals.concat()), p);
                (p.extradata, p.extradata_size) = (std::ptr::null_mut(), 0);
                r
            }
        };
        use ffi::AVCodecID::{AV_CODEC_ID_H264, AV_CODEC_ID_HEVC};
        // SEI (39) のあとのスライス
        for t in [1, 6, 9, 19, 21] {
            assert_eq!(ask(AV_CODEC_ID_HEVC, &mut head, &[&nal(39, 9), &nal(t, 40)]), Some((t as u32, 4)));
        }
        assert_eq!(ask(AV_CODEC_ID_H264, &mut head, &[&nal(6, 40)]), None);
        assert_eq!(ask(AV_CODEC_ID_HEVC, &mut head, &[&nal(39, 9)]), None);
        assert_eq!(ask(AV_CODEC_ID_HEVC, &mut head, &[&[0, 0, 9, 9, 12]]), None);
        // つなぎ目の CRA は、どのスライスも種類だけが変わる
        let mut p = ff::Packet::copy(&[nal(39, 9), nal(21, 40), nal(21, 8)].concat());
        unlink(&mut p, 4);
        assert_eq!(p.data().unwrap(), [nal(39, 9), nal(16, 40), nal(16, 8)].concat());
    }
}

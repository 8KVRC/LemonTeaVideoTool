//! 音声のサンプルを変換せずに読む（ビットパーフェクトの書き出し用）。
//!
//! `AudioReader` はリサンプラーで f32 / f64 にそろえるが、こちらはデコードしたサンプルを素材の深度のまま、
//! チャンネル数もそのままのインターリーブのバイト列（リトルエンディアン）にする。値は変えない:
//! 24 ビットの素材（32 ビットに広げてデコードされる）は下の 8 ビットを落として 24 ビットに戻すだけ。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::collections::VecDeque;
use std::path::Path;

/// サンプルの形式（書き出す生の PCM の形式）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PcmSample {
    U8,
    S16,
    S24,
    S32,
    F32,
    F64,
}

impl PcmSample {
    pub fn bytes(&self) -> usize {
        match self {
            PcmSample::U8 => 1,
            PcmSample::S16 => 2,
            PcmSample::S24 => 3,
            PcmSample::S32 | PcmSample::F32 => 4,
            PcmSample::F64 => 8,
        }
    }

    /// ffmpeg の生の入力の形式（`-f`）
    pub fn raw_format(&self) -> &'static str {
        match self {
            PcmSample::U8 => "u8",
            PcmSample::S16 => "s16le",
            PcmSample::S24 => "s24le",
            PcmSample::S32 => "s32le",
            PcmSample::F32 => "f32le",
            PcmSample::F64 => "f64le",
        }
    }

    /// 同じ形式のまま入れる PCM のエンコーダー（`-c:a`）
    pub fn pcm_codec(&self) -> &'static str {
        match self {
            PcmSample::U8 => "pcm_u8",
            PcmSample::S16 => "pcm_s16le",
            PcmSample::S24 => "pcm_s24le",
            PcmSample::S32 => "pcm_s32le",
            PcmSample::F32 => "pcm_f32le",
            PcmSample::F64 => "pcm_f64le",
        }
    }

    /// FLAC にそのまま入れられるか（整数の 16 / 24 ビット）
    pub fn flac_ok(&self) -> bool {
        matches!(self, PcmSample::S16 | PcmSample::S24)
    }

    /// WavPack にそのまま入れられるか（16 / 24 / 32 ビットの整数と 32 ビット浮動小数点。
    /// 8 ビットはデコードすると 16 ビットになり、64 ビット浮動小数点はエンコーダーが受け付けない）
    pub fn wavpack_ok(&self) -> bool {
        matches!(self, PcmSample::S16 | PcmSample::S24 | PcmSample::S32 | PcmSample::F32)
    }

    pub fn label(&self) -> &'static str {
        match self {
            PcmSample::U8 => "8-bit",
            PcmSample::S16 => "16-bit",
            PcmSample::S24 => "24-bit",
            PcmSample::S32 => "32-bit",
            PcmSample::F32 => "32-bit float",
            PcmSample::F64 => "64-bit float",
        }
    }
}

/// 素材の音声の形式
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    pub codec: String,
    /// 可逆の形式で、変換せずに読める深度か（`None` なら使えない理由）
    pub sample: std::result::Result<PcmSample, String>,
    pub rate: u32,
    pub channels: u32,
    /// チャンネルの並び（ffmpeg の表記: "mono"・"stereo"・"5.1(side)"・"7.1" など）。素材に並びの情報がなければ `None`
    pub layout: Option<String>,
}

/// ビットパーフェクトで扱えるチャンネル数の上限（FLAC に入れられる数）
pub const MAX_CHANNELS: u32 = 8;

/// デコーダーのチャンネルの並び（並びが決まっていなければ `None`）
fn layout_of(dec: &ff::decoder::Audio) -> Option<String> {
    unsafe {
        let l = &(*dec.as_ptr()).ch_layout;
        if l.order == ff::ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC || l.nb_channels <= 0 {
            return None;
        }
        let mut buf = [0 as std::os::raw::c_char; 128];
        if ff::ffi::av_channel_layout_describe(l, buf.as_mut_ptr(), buf.len()) < 0 {
            return None;
        }
        let s = std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned();
        (!s.is_empty()).then_some(s)
    }
}

/// 可逆の音声コーデックか（非圧縮の PCM と可逆圧縮）。A-law / μ-law などの圧伸した PCM は含めない
pub fn is_lossless(codec: &str) -> bool {
    let pcm = codec.starts_with("pcm_") && !["pcm_alaw", "pcm_mulaw", "pcm_vidc"].contains(&codec);
    pcm || ["flac", "alac", "wavpack", "tta", "ape", "tak", "mlp", "truehd", "s302m"].contains(&codec)
}

fn sample_of(fmt: ff::format::Sample, bits: i32) -> Option<PcmSample> {
    use ff::format::Sample as S;
    Some(match fmt {
        S::U8(_) => PcmSample::U8,
        S::I16(_) => PcmSample::S16,
        // 32 ビットに広げてデコードされる 24 ビット（と 20 ビットなど）の素材は 24 ビットに戻す
        S::I32(_) if bits > 0 && bits <= 24 => PcmSample::S24,
        S::I32(_) => PcmSample::S32,
        S::F32(_) => PcmSample::F32,
        S::F64(_) => PcmSample::F64,
        _ => return None,
    })
}

fn find_stream(ictx: &ff::format::context::Input, stream_index: Option<usize>) -> Result<usize> {
    match stream_index {
        Some(i) => ictx.stream(i).map(|s| s.index()).ok_or_else(|| MediaError::Other(tf!("ストリーム {i} がありません"))),
        None => ictx.streams().best(ff::media::Type::Audio).map(|s| s.index()).ok_or_else(|| MediaError::Other(tr!("音声ストリームがありません").into())),
    }
}

/// 素材の音声の形式を調べる
pub fn pcm_format(path: &Path, stream_index: Option<usize>) -> Result<PcmFormat> {
    init();
    let ictx = ff::format::input(path)?;
    let idx = find_stream(&ictx, stream_index)?;
    let st = ictx.stream(idx).unwrap();
    let dec = ff::codec::context::Context::from_parameters(st.parameters())?.decoder().audio()?;
    let codec = dec.id().name().to_string();
    let bits = unsafe { (*dec.as_ptr()).bits_per_raw_sample };
    let sample = if !is_lossless(&codec) {
        Err(tf!("非可逆の音声 ({codec}) です"))
    } else {
        sample_of(dec.format(), bits).ok_or_else(|| tf!("この深度 ({:?}) は扱えません", dec.format()))
    };
    Ok(PcmFormat { codec, sample, rate: dec.rate(), channels: dec.channels() as u32, layout: layout_of(&dec) })
}

pub struct PcmReader {
    ictx: ff::format::context::Input,
    idx: usize,
    dec: ff::decoder::Audio,
    tbf: f64,
    origin: f64,
    pub format: PcmSample,
    pub rate: u32,
    pub channels: usize,
    /// 1 フレーム（全チャンネルの 1 サンプル）のバイト数
    frame_bytes: usize,
    buf: VecDeque<u8>,
    /// buf の先頭のサンプル位置
    pos: i64,
    align_to: Option<i64>,
    skip_remaining: usize,
    eof: bool,
    frame: ff::frame::Audio,
    tb: ff::Rational,
    /// 時刻の飛びを詰める表（`timemap`。`AudioReader` と同じ時刻にする）
    tmap: Option<std::sync::Arc<crate::timemap::TimeMap>>,
    /// シークのたびに開き直すファイル（壊れやすい・シークできない形式）と、もう読んだか
    reopen: Option<std::path::PathBuf>,
    used: bool,
    /// 頭から読んでいる（これより手前には戻れない）・目標より手前に広げた秒数
    from_start: bool,
    back: f64,
}

// SAFETY: AudioReader と同じ（FFmpeg のコンテキストを単独で持つ）
unsafe impl Send for PcmReader {}

impl PcmReader {
    /// 形式が `expect` と違えば Err（ビットパーフェクトの判定と同じ素材を読むため）
    pub fn open(path: &Path, stream_index: Option<usize>, expect: PcmSample) -> Result<Self> {
        init();
        let ictx = ff::format::input(path)?;
        let idx = find_stream(&ictx, stream_index)?;
        let st = ictx.stream(idx).unwrap();
        let tbf = st.time_base().numerator() as f64 / st.time_base().denominator() as f64;
        let tb = st.time_base();
        let dec = crate::open_audio_decoder(&st)?;
        let tmap = crate::timemap::for_file(path, &ictx);
        let origin = crate::container_origin(&ictx);
        let channels = dec.channels() as usize;
        let rate = dec.rate();
        Ok(PcmReader {
            ictx,
            idx,
            dec,
            tbf,
            origin,
            format: expect,
            rate,
            channels,
            frame_bytes: expect.bytes() * channels,
            buf: VecDeque::new(),
            pos: 0,
            align_to: Some(0),
            skip_remaining: 0,
            eof: false,
            frame: ff::frame::Audio::empty(),
            tb,
            tmap,
            reopen: (crate::fragile::is_fragile(path) || crate::fragile::unseekable(path)).then(|| path.to_path_buf()),
            used: false,
            from_start: true,
            back: 0.0,
        })
    }

    /// 今の読み出し位置（サンプル）
    pub fn position(&self) -> i64 {
        self.align_to.unwrap_or(self.pos)
    }

    /// サンプル位置 `target` へ移る（負なら、その分の無音のあと 0 から）
    pub fn seek(&mut self, target: i64) -> Result<()> {
        if self.align_to.is_none() && target >= self.pos && target <= self.pos + (self.buf.len() / self.frame_bytes) as i64 {
            let drop = (target - self.pos) as usize * self.frame_bytes;
            self.buf.drain(..drop);
            self.pos = target;
            return Ok(());
        }
        if let Some(path) = self.reopen.clone().filter(|_| self.used) {
            *self = Self::open(&path, Some(self.idx), self.format)?;
        }
        self.seek_at(target, 0.0)
    }

    /// `target` の 0.1 秒と `back` 秒手前にシークする
    fn seek_at(&mut self, target: i64, back: f64) -> Result<()> {
        let t = target as f64 / self.rate as f64;
        // シークできない形式は、開き直したばかりなので頭から読み進める
        self.from_start = self.reopen.as_deref().is_some_and(crate::fragile::unseekable) || crate::video::seek_input(&mut self.ictx, t - 0.1 - back, self.origin, back > 0.0, self.tmap.as_deref())?;
        self.back = back;
        self.dec.flush();
        self.buf.clear();
        self.eof = false;
        self.skip_remaining = 0;
        self.align_to = Some(target);
        Ok(())
    }

    /// `n` サンプル（全チャンネル）を `out` に足す。終わりより後ろはデジタルの無音（0。8 ビットは 128）
    pub fn read(&mut self, n: usize, out: &mut Vec<u8>) -> Result<()> {
        self.used = true;
        let need = n * self.frame_bytes;
        while self.buf.len() < need && !self.eof {
            self.decode_more()?;
        }
        let k = need.min(self.buf.len());
        out.extend(self.buf.drain(..k));
        let silence = if self.format == PcmSample::U8 { 128 } else { 0 };
        out.resize(out.len() + (need - k), silence);
        self.pos = self.position() + n as i64;
        self.align_to = self.align_to.map(|_| self.pos);
        Ok(())
    }

    fn decode_more(&mut self) -> Result<()> {
        loop {
            if self.dec.receive_frame(&mut self.frame).is_ok() {
                self.push_frame()?;
                return Ok(());
            }
            let mut fed = false;
            for (s, mut packet) in self.ictx.packets() {
                if s.index() == self.idx {
                    if let Some(m) = &self.tmap {
                        m.adjust(&mut packet, self.tb, self.origin);
                    }
                    self.dec.send_packet(&packet)?;
                    fed = true;
                    break;
                }
            }
            if !fed {
                if let Some(e) = crate::read_error(&self.ictx) {
                    return Err(e);
                }
                if !self.eof {
                    let _ = self.dec.send_eof();
                    while self.dec.receive_frame(&mut self.frame).is_ok() {
                        if self.push_frame()? {
                            return Ok(());
                        }
                    }
                    self.eof = true;
                }
                return Ok(());
            }
        }
    }

    /// 手前からシークし直したら true（このフレームは使わない）
    fn push_frame(&mut self) -> Result<bool> {
        let f = &self.frame;
        let n = f.samples();
        if n == 0 {
            return Ok(false);
        }
        let bits = unsafe { (*self.dec.as_ptr()).bits_per_raw_sample };
        let got = sample_of(f.format(), bits);
        // 24 ビットと判定した素材で、32 ビットの値が来たときも 24 ビットとして読む（判定は同じデコーダーの値なので食い違わない）
        if got != Some(self.format) {
            return Err(MediaError::Other(tf!("音声の形式が途中で変わりました ({:?})", f.format())));
        }
        if f.channels() as usize != self.channels || f.rate() != self.rate {
            return Err(MediaError::Other(tr!("音声のチャンネル数かサンプリングレートが途中で変わりました").into()));
        }
        let frame_start = f.pts().map(|p| p as f64 * self.tbf - self.origin);
        // シークが目標より後ろに着いた: 手前に広げてやり直す（素材の頭に戻しても後ろなら、その間は無音）
        if let (Some(target), Some(fs)) = (self.align_to, frame_start) {
            if fs > target as f64 / self.rate as f64 + 0.01 && !self.from_start && self.back < 16.0 {
                self.seek_at(target, if self.back <= 0.0 { 1.0 } else { self.back * 2.0 })?;
                return Ok(true);
            }
        }
        // デコーダーの 1 サンプルのバイト数（24 ビットは 4 バイトで来る）
        let src_bytes = match self.format {
            PcmSample::S24 => 4,
            other => other.bytes(),
        };
        let planar = f.is_planar();
        let ch = self.channels;
        let mut bytes = Vec::with_capacity(n * self.frame_bytes);
        for i in 0..n {
            for c in 0..ch {
                let (plane, off) = if planar { (c, i * src_bytes) } else { (0, (i * ch + c) * src_bytes) };
                let d = &f.data(plane)[off..off + src_bytes];
                match self.format {
                    // リトルエンディアンの i32 の上の 3 バイト（値は 24 ビットの値を 8 ビット左にずらしたもの）
                    PcmSample::S24 => bytes.extend_from_slice(&d[1..4]),
                    _ => bytes.extend_from_slice(d),
                }
            }
        }
        if let Some(target) = self.align_to.take() {
            let fs = frame_start.map(|s| (s * self.rate as f64).round() as i64).unwrap_or(target);
            self.pos = target;
            if fs > target {
                let silence = if self.format == PcmSample::U8 { 128 } else { 0 };
                self.buf.extend(std::iter::repeat_n(silence, (fs - target) as usize * self.frame_bytes));
                self.skip_remaining = 0;
            } else {
                self.skip_remaining = (target - fs) as usize;
            }
        }
        let skip = self.skip_remaining.min(n);
        self.skip_remaining -= skip;
        self.buf.extend(&bytes[skip * self.frame_bytes..]);
        Ok(false)
    }
}

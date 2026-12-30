//! シーク可能なストリーミング音声リーダー（書き出し・再生用）。
//! ファイルを一度だけ開き、`seek` と `read` を繰り返して使う。出力はインターリーブで、型は `S`（f32 か f64。`crate::sample`）。
//! チャンネルは、モノラル / ステレオ（`open_as`）か、並びを指定（`open_layout`。1〜8ch）。並びを指定するときは、
//! 標準の変換（swresample）か、番号どおり（素材の 1ch 目を 1ch 目に…。余りは捨て、足りない分は無音）を選べる。

use crate::sample::Sample;
use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::collections::VecDeque;
use std::path::Path;

pub struct AudioReader<S: Sample = f32> {
    ictx: ff::format::context::Input,
    idx: usize,
    dec: ff::decoder::Audio,
    resampler: Option<ff::software::resampling::Context>,
    tbf: f64,
    origin: f64,
    pub rate: u32,
    pub channels: usize,
    /// 出力のチャンネルの並び
    out_layout: ff::ChannelLayout,
    /// 番号どおりに割り当てる（リサンプラーは素材の並びのまま、レートと型だけ変える）
    direct: bool,
    /// 番号どおりのときの、リサンプラーの出力のチャンネル数（素材のチャンネル数）
    src_channels: usize,
    buf: VecDeque<S>,
    /// buf 先頭サンプルのメディア時刻（サンプル単位, rate 基準）
    pos: i64,
    /// シーク直後の位置合わせ待ち（目標サンプル位置）
    align_to: Option<i64>,
    eof: bool,
    /// 途中で読めなくなった理由（そこから後ろは無音。シークすると消える）
    failed: Option<String>,
    /// シーク後に捨てるべき残りサンプル数
    skip_remaining: usize,
    /// 最後のシークの目標（秒）と、そこからどれだけ手前にシークしたか・頭から読み直したか（`video::VideoDecoder` と同じく、
    /// MPEG-PS・TS は時刻でのシークが目標の後ろに着くことがあるので、手前からやり直す）
    seek_t: f64,
    seek_back: f64,
    seek_from_start: bool,
    /// 頭の、0 秒より前にある助走の長さ（秒。AAC など。なければ 0。`seek_priming`）
    priming: f64,
    /// MPEG-PS の時刻の飛びを詰めるとき（`timemap`）
    tmap: Option<std::sync::Arc<crate::timemap::TimeMap>>,
    /// シークのたびに開き直すときのファイル（壊れやすい .ts だけ。`fragile`）
    reopen: Option<std::path::PathBuf>,
    /// 開いてから読んだか（開いたばかりなら、シークで開き直さない）
    used: bool,
    /// シークで開き直した回数（確認用）
    pub reopens: u32,
    tb: ff::Rational,
    frame: ff::frame::Audio,
    out: ff::frame::Audio,
}

// SAFETY: VideoDecoder と同じ理由（内部の FFmpeg コンテキストを単独所有）
unsafe impl<S: Sample> Send for AudioReader<S> {}

impl AudioReader<f32> {
    /// f32 で読む（`open_as` の f32 版）。`channels` は 1（モノラル）または 2（ステレオ）
    pub fn open(path: &Path, stream_index: Option<usize>, rate: u32, channels: usize) -> Result<Self> {
        Self::open_as(path, stream_index, rate, channels)
    }
}

/// 以前からの読み方: 1 ならモノラル、ほかはステレオ
fn mono_or_stereo(channels: usize) -> ff::ChannelLayout {
    if channels <= 1 { ff::ChannelLayout::MONO } else { ff::ChannelLayout::STEREO }
}

impl<S: Sample> AudioReader<S> {
    /// 型 `S` で読む。`channels` は 1（モノラル）または 2（ステレオ）
    pub fn open_as(path: &Path, stream_index: Option<usize>, rate: u32, channels: usize) -> Result<Self> {
        init();
        Self::from_input(path, crate::open_input(path)?, stream_index, rate, mono_or_stereo(channels), false)
    }

    /// 型 `S` で、チャンネルの並び `layout`（ffmpeg の名前: "stereo"・"5.1" など）にして読む。
    /// `direct` なら番号どおりに割り当てる（標準の変換をしない）
    pub fn open_layout(path: &Path, stream_index: Option<usize>, rate: u32, layout: &str, direct: bool) -> Result<Self> {
        init();
        let l = crate::layout_from_name(layout).ok_or_else(|| MediaError::Other(tf!("チャンネルの並びが分かりません: {layout}")))?;
        Self::from_input(path, crate::open_input(path)?, stream_index, rate, l, direct)
    }

    /// `open_scan` の、チャンネルの並びを指定する版
    pub fn open_scan_layout(path: &Path, stream_index: Option<usize>, rate: u32, layout: &str, direct: bool, keep_waiting: &mut dyn FnMut() -> bool) -> Result<(Self, crate::drive_queue::Turn)> {
        let l = crate::layout_from_name(layout).ok_or_else(|| MediaError::Other(tf!("チャンネルの並びが分かりません: {layout}")))?;
        let (ictx, turn) = crate::bulk_io::open_scan(path, stream_index, keep_waiting)?;
        Ok((Self::from_input(path, ictx, stream_index, rate, l, direct)?, turn))
    }

    /// 長く前から順に読むとき用（ラウドネスの測定・文字起こし）。HDD では同じドライブのファイルを読むほかの処理と順番に読む
    /// （`bulk_io::open_scan`）。返った `Turn` は読み終えるまで（同じスレッドで）持つ。`keep_waiting` が false を返すと Err（中止）
    pub fn open_scan(path: &Path, stream_index: Option<usize>, rate: u32, channels: usize, keep_waiting: &mut dyn FnMut() -> bool) -> Result<(Self, crate::drive_queue::Turn)> {
        let (ictx, turn) = crate::bulk_io::open_scan(path, stream_index, keep_waiting)?;
        Ok((Self::from_input(path, ictx, stream_index, rate, mono_or_stereo(channels), false)?, turn))
    }

    /// 開いた入力 `ictx`（ファイルは `path`）から作る。シークで壊れやすい・シークできない形式は、シークのたびに `path` を開き直す
    fn from_input(path: &Path, ictx: ff::format::context::Input, stream_index: Option<usize>, rate: u32, out_layout: ff::ChannelLayout, direct: bool) -> Result<Self> {
        let st = match stream_index {
            Some(i) => ictx.stream(i).ok_or_else(|| MediaError::Other(tf!("ストリーム {i} がありません")))?,
            None => ictx.streams().best(ff::media::Type::Audio).ok_or_else(|| MediaError::Other(tr!("音声ストリームがありません").into()))?,
        };
        let idx = st.index();
        let tb = st.time_base();
        let tbf = tb.numerator() as f64 / tb.denominator() as f64;
        let dec = crate::open_audio_decoder(&st)?;
        // SAFETY: st が有効な間だけ読む
        let priming = unsafe {
            let par = &*st.parameters().as_ptr();
            par.initial_padding.max(0) as f64 / par.sample_rate.max(1) as f64
        };
        let origin = crate::container_origin(&ictx);
        let tmap = crate::timemap::for_file(path, &ictx);
        Ok(AudioReader {
            ictx,
            idx,
            dec,
            resampler: None,
            tbf,
            origin,
            rate,
            channels: out_layout.channels().max(1) as usize,
            out_layout,
            direct,
            src_channels: 0,
            buf: VecDeque::new(),
            pos: 0,
            align_to: Some(0),
            eof: false,
            failed: None,
            skip_remaining: 0,
            seek_t: 0.0,
            seek_back: 0.0,
            // 開いたところは頭（目標より後ろから始まっても、それより手前はない）
            seek_from_start: true,
            priming,
            tmap,
            reopen: (crate::fragile::is_fragile(path) || crate::fragile::unseekable(path)).then(|| path.to_path_buf()),
            used: false,
            reopens: 0,
            tb,
            frame: ff::frame::Audio::empty(),
            out: ff::frame::Audio::empty(),
        })
    }

    /// 現在の読み出し位置（秒）
    pub fn position(&self) -> f64 {
        self.align_to.unwrap_or(self.pos) as f64 / self.rate as f64
    }

    /// 素材の音声のチャンネル数（変換する前）
    pub fn source_channels(&self) -> usize {
        self.dec.channels() as usize
    }

    /// ファイルの終わりまで読み終えたか（以後の `read` は無音だけ）
    pub fn ended(&self) -> bool {
        self.eof && self.buf.is_empty()
    }

    /// メディア時刻 `t` 秒へ移動する（負の値なら、その分の無音を返してから 0 秒へ続く）。
    pub fn seek(&mut self, t: f64) -> Result<()> {
        let target = (t * self.rate as f64).round() as i64;
        // 既にバッファ内にある位置なら捨てるだけで済む
        if self.align_to.is_none() && target >= self.pos && target <= self.pos + (self.buf.len() / self.channels) as i64 {
            let drop = (target - self.pos) as usize * self.channels;
            self.buf.drain(..drop);
            self.pos = target;
            return Ok(());
        }
        // 壊れやすい .ts は、シークのたびにファイルとデコーダーを開き直す（激しいシークで状態が崩れ、爆音になることがある。`fragile`）
        if let Some(path) = self.reopen.clone().filter(|_| self.used) {
            let mut r = Self::from_input(&path, crate::open_input(&path)?, Some(self.idx), self.rate, self.out_layout, self.direct)?;
            r.reopens = self.reopens + 1;
            *self = r;
        }
        // AAC などフレーム間で重なりのあるコーデックは、シーク直後のフレームが正しく復元されない。
        // 0.2 秒手前から読み始めて捨てることでデコーダーを温める。
        self.seek_at(t, 0.0)
    }

    /// 頭（`secs` が 0 以下）に戻るとき、0 秒より前にある助走のパケット（AAC など）から読み始める。0 秒にシークすると助走を飛ばして
    /// 最初のフレームが正しく復元されず、頭の約 10 ミリ秒が欠ける。助走のない素材・手前にシークできない形式なら何もせず false
    fn seek_priming(&mut self, secs: f64) -> bool {
        if self.priming <= 0.0 || secs > 0.0 || self.tmap.is_some() {
            return false;
        }
        let ts = ((self.origin - 1.0) / self.tbf) as i64;
        // SAFETY: Input が有効な AVFormatContext を保持している間だけ触る
        unsafe { ff::ffi::av_seek_frame(self.ictx.as_mut_ptr(), self.idx as i32, ts, ff::ffi::AVSEEK_FLAG_BACKWARD as i32) >= 0 }
    }

    /// 目標 `t` 秒の `back` 秒手前（とデコーダーを温める分）にシークする
    fn seek_at(&mut self, t: f64, back: f64) -> Result<()> {
        let target = (t * self.rate as f64).round() as i64;
        const PREROLL: f64 = 0.2;
        // シークできない形式は、開き直したばかり（`seek`）なので頭から読み進める
        self.seek_from_start = if self.reopen.as_deref().is_some_and(crate::fragile::unseekable) || self.seek_priming(t - PREROLL - back) { true } else { crate::video::seek_input(&mut self.ictx, t - PREROLL - back, self.origin, back > 0.0, self.tmap.as_deref())? };
        self.seek_t = t;
        self.seek_back = back;
        self.dec.flush();
        self.resampler = None;
        self.buf.clear();
        self.eof = false;
        self.failed = None;
        self.skip_remaining = 0;
        self.align_to = Some(target);
        Ok(())
    }

    /// `n` サンプル（× channels）を読む。終端以降は無音。
    pub fn read(&mut self, n: usize, out: &mut Vec<S>) -> Result<()> {
        let k = self.read_some(n, out)?;
        out.resize(out.len() + (n - k) * self.channels, S::ZERO);
        Ok(())
    }

    /// `read` と同じ。ただし、終わりのあとを無音で埋めない。読めたサンプル数を返す
    pub fn read_some(&mut self, n: usize, out: &mut Vec<S>) -> Result<usize> {
        self.used = true;
        let need = n * self.channels;
        while self.buf.len() < need && !self.eof {
            self.decode_more()?;
        }
        let k = need.min(self.buf.len());
        out.extend(self.buf.drain(..k));
        self.pos += n as i64;
        // シークのあとフレームが 1 つも来ていない（音声の終わりより後ろ）: 目標も進めないと、読む側が毎回シークし直す
        self.align_to = self.align_to.map(|a| a + n as i64);
        Ok(k / self.channels)
    }

    /// 途中で読めなくなった理由（ドライブが外れたなど。そこから後ろは無音になる）
    pub fn read_error(&self) -> Option<&str> {
        self.failed.as_deref()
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
                    // 壊れたパケット（放送の録画の頭・受信の乱れ・シークで途中から読んだ MP2 など）は捨てて続ける。
                    // 前はここで読むのをやめていて、波形（壊れたパケットを飛ばす）は出るのに再生では鳴らなかった
                    match self.dec.send_packet(&packet) {
                        Ok(()) | Err(ff::Error::InvalidData) => {}
                        Err(e) => return Err(e.into()),
                    }
                    fed = true;
                    break;
                }
            }
            if !fed {
                if !self.eof {
                    self.failed = crate::read_error(&self.ictx).map(|e| e.to_string());
                    let _ = self.dec.send_eof();
                    // 残りフレームを取り出す（手前からシークし直したら、そこから読み続ける）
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
        crate::normalize_layout(&mut self.frame);
        let f = &self.frame;
        if crate::resampler_stale(self.resampler.as_ref(), f) {
            // 番号どおりのときは素材の並びのまま（レートと型だけ変える）、あとで番号で割り当てる
            let out_layout = if self.direct { f.channel_layout() } else { self.out_layout };
            self.src_channels = out_layout.channels().max(1) as usize;
            self.resampler = Some(ff::software::resampling::Context::get(
                f.format(),
                f.channel_layout(),
                f.rate(),
                S::ff_format(),
                out_layout,
                self.rate,
            )?);
        }
        let mut frame_start = f.pts().map(|p| p as f64 * self.tbf - self.origin);
        // 助走の頭の時刻は長さから決める（1 ミリ秒の単位に丸めて書く形式 (.mkv) で、0.3 ミリ秒ほどずれないように）
        if self.priming > 0.0 && frame_start.is_some_and(|s| (s + self.priming).abs() < 0.001) {
            frame_start = Some(-self.priming);
        }
        // シークの後の最初のフレームが目標より後ろ（シークが後ろに着いた）: 手前に広げてやり直す。素材の頭に戻しても後ろなら、その間は無音
        if let (Some(target), Some(fs)) = (self.align_to, frame_start) {
            if fs > target as f64 / self.rate as f64 + 0.01 && !self.seek_from_start && self.seek_back < 16.0 {
                let back = if self.seek_back <= 0.0 { 1.0 } else { self.seek_back * 2.0 };
                self.seek_at(self.seek_t, back)?;
                return Ok(true);
            }
        }
        crate::resample(self.resampler.as_mut().unwrap(), f, &mut self.out)?;
        let n = self.out.samples();
        if n == 0 {
            return Ok(false);
        }
        let src_ch = if self.direct { self.src_channels } else { self.channels };
        let raw: &[S] = unsafe { std::slice::from_raw_parts(self.out.data(0).as_ptr() as *const S, n * src_ch) };
        // 番号どおり: 素材の c 番目を出力の c 番目に（余りは捨て、足りない分は 0）
        let mapped: Vec<S>;
        let data: &[S] = if self.direct && src_ch != self.channels {
            let ch = self.channels;
            mapped = raw.chunks_exact(src_ch).flat_map(|f| (0..ch).map(move |c| if c < f.len() { f[c] } else { S::ZERO })).collect();
            &mapped
        } else {
            raw
        };
        // シーク後の最初のフレームで位置関係を確定し、以降は出力サンプル数で数える
        // （フレームごとの pts で合わせ直すとリサンプラーの遅延分ずれるため）
        if let Some(target) = self.align_to.take() {
            let fs = frame_start.map(|s| (s * self.rate as f64).round() as i64).unwrap_or(target);
            self.pos = target;
            if fs > target {
                // 要求位置より後から始まる → 無音で埋める
                self.buf.extend(std::iter::repeat_n(S::ZERO, (fs - target) as usize * self.channels));
                self.skip_remaining = 0;
            } else {
                self.skip_remaining = (target - fs) as usize;
            }
        }
        let skip = self.skip_remaining.min(n);
        self.skip_remaining -= skip;
        self.buf.extend(data[skip * self.channels..].iter().copied());
        Ok(false)
    }
}

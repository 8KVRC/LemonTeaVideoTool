//! 音声のデコード（モノラル f32・任意サンプルレートに変換）。

use crate::{MediaError, Result, init};
use ffmpeg_next as ff;
use std::path::Path;

/// 音声ストリームを指定区間だけデコードし、モノラル f32 / `target_rate` でコールバックに渡す。
/// - `stream_index`: None なら最適な音声ストリーム
/// - `start_secs`: 開始位置（秒）。`duration_secs` が None なら最後まで
/// - コールバックが false を返すと中断する
pub fn decode_mono<F>(path: &Path, stream_index: Option<usize>, target_rate: u32, start_secs: f64, duration_secs: Option<f64>, sink: F) -> Result<()>
where
    F: FnMut(&[f32]) -> bool,
{
    init();
    decode_mono_from(path, ff::format::input(path)?, stream_index, target_rate, start_secs, duration_secs, sink)
}

/// `decode_mono` の、ファイルを最後まで（長く）読むとき用（波形・音声での同期）。
/// HDD では同じドライブのファイルを読むほかの処理と順番に読む（`bulk_io::open_scan`）。順番を待つ間に `cancel` が立つと Err
pub fn decode_mono_scan<F>(path: &Path, stream_index: Option<usize>, target_rate: u32, start_secs: f64, duration_secs: Option<f64>, cancel: &std::sync::atomic::AtomicBool, sink: F) -> Result<()>
where
    F: FnMut(&[f32]) -> bool,
{
    let (ictx, _turn) = crate::bulk_io::open_scan(path, stream_index, &mut crate::bulk_io::not_cancelled(cancel))?;
    decode_mono_from(path, ictx, stream_index, target_rate, start_secs, duration_secs, sink)
}

fn decode_mono_from<F>(
    path: &Path,
    mut ictx: ff::format::context::Input,
    stream_index: Option<usize>,
    target_rate: u32,
    start_secs: f64,
    duration_secs: Option<f64>,
    mut sink: F,
) -> Result<()>
where
    F: FnMut(&[f32]) -> bool,
{
    let st = match stream_index {
        Some(i) => ictx.stream(i).ok_or_else(|| MediaError::Other(tf!("ストリーム {i} がありません")))?,
        None => ictx
            .streams()
            .best(ff::media::Type::Audio)
            .ok_or_else(|| MediaError::Other(tr!("音声ストリームがありません").into()))?,
    };
    let mut sd = StreamDec::new(&st, target_rate, start_secs, duration_secs)?;
    let idx = st.index();
    // 時刻の原点はコンテナの開始時刻（映像と共通）
    let origin = crate::container_origin(&ictx);
    // MPEG-PS の時刻の飛びを詰める（`timemap`。再生・プレビューと同じ時刻に）
    let tmap = crate::timemap::for_file(path, &ictx);
    let tb = st.time_base();
    // シークできない形式は頭から読み進める（目標より前は捨てる）
    if start_secs > 0.0 && !crate::fragile::unseekable(path) {
        crate::video::seek_input(&mut ictx, start_secs, origin, false, tmap.as_deref())?;
    }
    let mut done = false;
    for (s, mut packet) in ictx.packets() {
        if s.index() != idx {
            continue;
        }
        if let Some(m) = &tmap {
            m.adjust(&mut packet, tb, origin);
        }
        // 壊れたパケットは飛ばして続ける（1 か所の破損でファイル全体が読めなくならないように）
        if sd.dec.send_packet(&packet).is_err() {
            continue;
        }
        if sd.drain(origin, &mut sink)? {
            done = true;
            break;
        }
    }
    if !done {
        if let Some(e) = crate::read_error(&ictx) {
            return Err(e);
        }
        sd.dec.send_eof()?;
        sd.drain(origin, &mut sink)?;
    }
    Ok(())
}

/// ファイルの音声ストリームを全部、最初から最後まで 1 回の読み込みでデコードする（音声での同期用）。
/// sink(何番目の音声か, サンプル)。モノラル f32 / `target_rate`。sink が false を返すと中断する。
/// 戻り値は、デコードできた音声ストリームの番号（ファイルの中のストリーム番号）。何番目の音声かはこの並びの位置。
/// デコーダーを作れないストリームは飛ばす（全部だめなら Err）。
/// HDD では同じドライブのファイルを読むほかの処理と順番に読む（`bulk_io::open_scan`）。順番を待つ間に `cancel` が立つと Err
pub fn decode_mono_scan_all<F>(path: &Path, target_rate: u32, cancel: &std::sync::atomic::AtomicBool, mut sink: F) -> Result<Vec<usize>>
where
    F: FnMut(usize, &[f32]) -> bool,
{
    let (mut ictx, _turn) = crate::bulk_io::open_scan(path, None, &mut crate::bulk_io::not_cancelled(cancel))?;
    let mut decs: Vec<StreamDec> = Vec::new();
    let mut indices = Vec::new();
    for st in ictx.streams().filter(|s| s.parameters().medium() == ff::media::Type::Audio) {
        if let Ok(sd) = StreamDec::new(&st, target_rate, 0.0, None) {
            indices.push(st.index());
            decs.push(sd);
        }
    }
    if decs.is_empty() {
        return Err(MediaError::Other(tr!("音声ストリームがありません").into()));
    }
    let origin = crate::container_origin(&ictx);
    let tmap = crate::timemap::for_file(path, &ictx);
    let mut stop = false;
    for (s, mut packet) in ictx.packets() {
        let Some(k) = indices.iter().position(|&i| i == s.index()) else { continue };
        if let Some(m) = &tmap {
            m.adjust(&mut packet, s.time_base(), origin);
        }
        if decs[k].dec.send_packet(&packet).is_err() {
            continue;
        }
        if decs[k].drain(origin, &mut |x| sink(k, x))? {
            stop = true;
            break;
        }
    }
    if !stop {
        if let Some(e) = crate::read_error(&ictx) {
            return Err(e);
        }
        for (k, sd) in decs.iter_mut().enumerate() {
            if sd.dec.send_eof().is_ok() && sd.drain(origin, &mut |x| sink(k, x))? {
                break;
            }
        }
    }
    Ok(indices)
}

/// 1 本の音声ストリームのデコードの状態
struct StreamDec {
    dec: ff::decoder::Audio,
    tbf: f64,
    target_rate: u32,
    start_secs: f64,
    limit: Option<usize>,
    resampler: Option<ff::software::resampling::Context>,
    frame: ff::frame::Audio,
    out: ff::frame::Audio,
    /// 出力済みの終わりの時刻（最初のフレームを受け取るまで None）。開始位置の厳密な切り出しに使う
    emitted_end: Option<f64>,
    total: usize,
    pending_skip: usize,
}

impl StreamDec {
    fn new(st: &ff::format::stream::Stream, target_rate: u32, start_secs: f64, duration_secs: Option<f64>) -> Result<Self> {
        let tb = st.time_base();
        Ok(StreamDec {
            dec: crate::open_audio_decoder(st)?,
            tbf: tb.numerator() as f64 / tb.denominator() as f64,
            target_rate,
            start_secs,
            limit: duration_secs.map(|d| (d * target_rate as f64).round() as usize),
            resampler: None,
            frame: ff::frame::Audio::empty(),
            out: ff::frame::Audio::empty(),
            emitted_end: None,
            total: 0,
            pending_skip: 0,
        })
    }

    /// デコーダーから出てきたフレームを sink に渡す。止める（sink が false・長さに達した）と true
    fn drain(&mut self, origin: f64, sink: &mut dyn FnMut(&[f32]) -> bool) -> Result<bool> {
        let target_rate = self.target_rate;
        let start_secs = self.start_secs;
        while self.dec.receive_frame(&mut self.frame).is_ok() {
            crate::normalize_layout(&mut self.frame);
            if crate::resampler_stale(self.resampler.as_ref(), &self.frame) {
                self.resampler = Some(ff::software::resampling::Context::get(
                    self.frame.format(),
                    self.frame.channel_layout(),
                    self.frame.rate(),
                    ff::format::Sample::F32(ff::format::sample::Type::Packed),
                    ff::ChannelLayout::MONO,
                    target_rate,
                )?);
            }
            let frame_start = self.frame.pts().map(|p| p as f64 * self.tbf - origin).unwrap_or(self.emitted_end.unwrap_or(start_secs));
            // 音声が要求位置より後から始まる場合は無音で埋める（音声の開始がコンテナ原点より遅いファイル）
            if self.emitted_end.is_none() && frame_start > start_secs + 0.5 / target_rate as f64 {
                let mut pad = ((frame_start - start_secs) * target_rate as f64).round() as usize;
                if let Some(lim) = self.limit {
                    pad = pad.min(lim.saturating_sub(self.total));
                }
                let zeros = vec![0.0f32; 4096];
                while pad > 0 {
                    let k = pad.min(zeros.len());
                    self.total += k;
                    pad -= k;
                    if !sink(&zeros[..k]) {
                        return Ok(true);
                    }
                }
            }
            // 変換に失敗したフレームは飛ばして続ける（途中で形式が変わる・壊れたフレームがある録画への対策）
            if crate::resample(self.resampler.as_mut().unwrap(), &self.frame, &mut self.out).is_err() {
                self.resampler = None;
                self.out = ff::frame::Audio::empty();
                continue;
            }
            let n = self.out.samples();
            if n == 0 {
                continue;
            }
            let data: &[f32] = unsafe { std::slice::from_raw_parts(self.out.data(0).as_ptr() as *const f32, n) };
            // シーク後は開始位置より前のサンプルを捨てる（複数フレームにまたがる場合がある）
            if self.emitted_end.is_none() {
                if frame_start < start_secs {
                    self.pending_skip = ((start_secs - frame_start) * target_rate as f64).round() as usize;
                }
                self.emitted_end = Some(frame_start);
            }
            let skip = self.pending_skip.min(n);
            self.pending_skip -= skip;
            let mut slice = &data[skip..];
            if let Some(lim) = self.limit {
                let remain = lim.saturating_sub(self.total);
                if slice.len() > remain {
                    slice = &slice[..remain];
                }
            }
            self.total += slice.len();
            if !slice.is_empty() && !sink(slice) {
                return Ok(true);
            }
            if self.limit.is_some_and(|l| self.total >= l) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// ファイルの音声を、元のサンプリングレートのまま、最初から最後までチャンネルごとに読む（サンプラーの波形など、短いもの用）
pub fn decode_file(path: &Path, stream_index: Option<usize>) -> Result<(u32, Vec<Vec<f32>>)> {
    init();
    decode_planes(ff::format::input(path)?, stream_index)
}

/// メモリーの中のファイル（Ogg・WAV・FLAC など）の音声を、`decode_file` と同じように読む
pub fn decode_memory(data: &[u8]) -> Result<(u32, Vec<Vec<f32>>)> {
    init();
    let io = ff::format::context::StreamIo::from_read_seek(std::io::Cursor::new(data.to_vec()))?;
    decode_planes(ff::format::input_from_stream(io, None, None)?, None)
}

fn decode_planes(mut ictx: ff::format::context::Input, stream_index: Option<usize>) -> Result<(u32, Vec<Vec<f32>>)> {
    let none = || MediaError::Other(tr!("音声ストリームがありません").into());
    let st = match stream_index {
        Some(i) => ictx.stream(i).ok_or_else(none)?,
        None => ictx.streams().best(ff::media::Type::Audio).ok_or_else(none)?,
    };
    let idx = st.index();
    let mut dec = crate::open_audio_decoder(&st)?;
    let rate = dec.rate();
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); dec.channels().max(1) as usize];
    let mut frame = ff::frame::Audio::empty();
    let mut drain = |dec: &mut ff::decoder::Audio| {
        while dec.receive_frame(&mut frame).is_ok() {
            push_planes(&frame, &mut out);
        }
    };
    for (s, p) in ictx.packets() {
        // 壊れたパケットは飛ばす
        if s.index() == idx && dec.send_packet(&p).is_ok() {
            drain(&mut dec);
        }
    }
    let _ = dec.send_eof();
    drain(&mut dec);
    if let Some(e) = crate::read_error(&ictx) {
        return Err(e);
    }
    Ok((rate, out))
}

/// フレームのサンプルを -1〜1 の float にして、チャンネルごとに足す
fn push_planes(f: &ff::frame::Audio, out: &mut [Vec<f32>]) {
    use ff::format::Sample as S;
    let (n, ch) = (f.samples(), f.channels().max(1) as usize);
    let planar = f.is_planar();
    let (size, conv): (usize, fn(&[u8]) -> f32) = match f.format() {
        S::U8(_) => (1, |b| (b[0] as f32 - 128.0) / 128.0),
        S::I16(_) => (2, |b| i16::from_ne_bytes([b[0], b[1]]) as f32 / 32768.0),
        S::I32(_) => (4, |b| (i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as f64 / 2_147_483_648.0) as f32),
        S::F32(_) => (4, |b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])),
        S::F64(_) => (8, |b| f64::from_ne_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32),
        _ => return,
    };
    for (c, o) in out.iter_mut().enumerate().take(ch) {
        let (d, step, off) = if planar { (f.data(c), size, 0) } else { (f.data(0), size * ch, size * c) };
        o.extend((0..n).filter_map(|i| d.get(i * step + off..i * step + off + size)).map(conv));
    }
}

//! 速度を変えて読む音声リーダー（クリップの速度。書き出しと再生のミキサーが使う）。
//!
//! 素材を `AudioReader` で読み、FFmpeg のフィルターで長さを変える:
//! - 音程を保つ: `atempo`（0.5〜2 倍を超える速度は何段かに分けて掛ける）
//! - 音程も変える: `asetrate`（素材を `rate × speed` Hz として読み替える）→ `aresample`（`rate` Hz に戻す）
//!
//! 位置（`position`）は素材の中の時刻で、シークした位置から「出したサンプル数 × speed / rate」で数える
//! （フィルターの中の遅れに左右されない。ミキサーはこれで続きかどうかを決める）。
//! 音程も変えるとき、`rate × speed` が整数でなければ丸めるので、素材の進みが 1/(rate × speed) 未満の割合でずれる
//! （48 kHz の 33% なら 1 時間で 0.1 ms 未満）。

use crate::audio_reader::AudioReader;
use crate::sample::Sample;
use crate::{MediaError, Result};
use ffmpeg_next as ff;
use std::collections::VecDeque;
use std::path::Path;

/// 一度にフィルターへ入れるサンプル数
const CHUNK: usize = 2048;

pub struct SpeedReader<S: Sample = f32> {
    inner: AudioReader<S>,
    pub rate: u32,
    pub channels: usize,
    layout: ff::ChannelLayout,
    layout_name: String,
    pub speed: f64,
    pub change_pitch: bool,
    graph: Option<ff::filter::Graph>,
    buf: VecDeque<S>,
    /// シークした位置（素材の中の秒）と、そこから出したサンプル数
    origin: f64,
    produced: i64,
    tmp: Vec<S>,
    pts: i64,
    frame: ff::frame::Audio,
}

// SAFETY: AudioReader と同じ（フィルターのグラフも単独所有）
unsafe impl<S: Sample> Send for SpeedReader<S> {}

/// フィルターの指定（`speed` 倍）
pub fn filter_spec(speed: f64, change_pitch: bool, rate: u32) -> String {
    if change_pitch {
        let r = (rate as f64 * speed).round().max(1.0) as u64;
        format!("asetrate={r},aresample={rate}")
    } else {
        let mut parts = Vec::new();
        let mut s = speed;
        while s > 2.0 {
            parts.push(2.0);
            s /= 2.0;
        }
        while s < 0.5 {
            parts.push(0.5);
            s /= 0.5;
        }
        parts.push(s);
        parts.iter().map(|x| format!("atempo={x}")).collect::<Vec<_>>().join(",")
    }
}

impl<S: Sample> SpeedReader<S> {
    /// `AudioReader::open_layout` と同じ読み方で、`speed` 倍にして読む
    pub fn open_layout(path: &Path, stream_index: Option<usize>, rate: u32, layout: &str, direct: bool, speed: f64, change_pitch: bool) -> Result<Self> {
        if !(speed > 0.0 && speed.is_finite()) {
            return Err(MediaError::Other(tf!("速度が正しくありません: {speed}")));
        }
        let inner = AudioReader::<S>::open_layout(path, stream_index, rate, layout, direct)?;
        let l = crate::layout_from_name(layout).ok_or_else(|| MediaError::Other(tf!("チャンネルの並びが分かりません: {layout}")))?;
        Ok(SpeedReader {
            channels: inner.channels,
            inner,
            rate,
            layout: l,
            layout_name: layout.to_string(),
            speed,
            change_pitch,
            graph: None,
            buf: VecDeque::new(),
            origin: 0.0,
            produced: 0,
            tmp: Vec::new(),
            pts: 0,
            frame: ff::frame::Audio::empty(),
        })
    }

    /// 今の読み出し位置（素材の中の秒）
    pub fn position(&self) -> f64 {
        self.origin + self.produced as f64 * self.speed / self.rate as f64
    }

    /// 素材の中の時刻 `t` 秒へ移動する
    pub fn seek(&mut self, t: f64) -> Result<()> {
        self.inner.seek(t)?;
        self.origin = t;
        self.produced = 0;
        self.graph = None;
        self.buf.clear();
        self.pts = 0;
        Ok(())
    }

    fn build(&mut self) -> Result<()> {
        let mut g = ff::filter::Graph::new();
        // 音声の速度（atempo・rubberband）は行を分けて並列にしないので、スレッドを作らない（自動だと論理数 + 1 本が待ち続ける）
        crate::cpu::set_graph_threads(&mut g, 1);
        let fmt = S::ff_format();
        let fmt_name = if S::BYTES == 8 { "dbl" } else { "flt" };
        let args = format!("time_base=1/{r}:sample_rate={r}:sample_fmt={fmt_name}:channel_layout={l}", r = self.rate, l = self.layout_name);
        let e = |what: &str, x: ff::Error| MediaError::Other(format!("{what}: {x}"));
        g.add(&ff::filter::find("abuffer").ok_or_else(|| MediaError::Other(tr!("abuffer がありません").into()))?, "in", &args).map_err(|x| e("abuffer", x))?;
        g.add(&ff::filter::find("abuffersink").ok_or_else(|| MediaError::Other(tr!("abuffersink がありません").into()))?, "out", "").map_err(|x| e("abuffersink", x))?;
        let spec = format!("{},aformat=sample_fmts={fmt_name}:sample_rates={}:channel_layouts={}", filter_spec(self.speed, self.change_pitch, self.rate), self.rate, self.layout_name);
        g.output("in", 0)?.input("out", 0)?.parse(&spec).map_err(|x| e(&format!("parse({spec})"), x))?;
        g.validate().map_err(|x| e("validate", x))?;
        let _ = fmt;
        self.graph = Some(g);
        Ok(())
    }

    /// 素材をもう CHUNK サンプル読んでフィルターに入れ、出てきたものを溜める
    fn pump(&mut self) -> Result<()> {
        if self.graph.is_none() {
            self.build()?;
        }
        self.tmp.clear();
        self.inner.read(CHUNK, &mut self.tmp)?;
        let ch = self.channels;
        let mut f = ff::frame::Audio::new(S::ff_format(), CHUNK, self.layout);
        f.set_rate(self.rate);
        f.set_pts(Some(self.pts));
        self.pts += CHUNK as i64;
        {
            let bytes = CHUNK * ch * S::BYTES;
            let dst = &mut f.data_mut(0)[..bytes];
            let src = unsafe { std::slice::from_raw_parts(self.tmp.as_ptr() as *const u8, bytes) };
            dst.copy_from_slice(src);
        }
        let g = self.graph.as_mut().unwrap();
        g.get("in").unwrap().source().add(&f).map_err(|x| MediaError::Other(format!("source.add: {x}")))?;
        let mut sink = g.get("out").unwrap();
        let mut sink = sink.sink();
        while sink.frame(&mut self.frame).is_ok() {
            let n = self.frame.samples();
            let data: &[S] = unsafe { std::slice::from_raw_parts(self.frame.data(0).as_ptr() as *const S, n * ch) };
            self.buf.extend(data.iter().copied());
        }
        Ok(())
    }

    /// `n` サンプル（× channels）を読む（素材の終わりより後は無音）
    /// 途中で読めなくなった理由（`AudioReader::read_error`）
    pub fn read_error(&self) -> Option<&str> {
        self.inner.read_error()
    }

    pub fn read(&mut self, n: usize, out: &mut Vec<S>) -> Result<()> {
        let need = n * self.channels;
        // 素材の終わりより後もフィルターには無音を入れ続けるので、いつかは溜まる（念のため回数で止める）
        let mut guard = 0;
        while self.buf.len() < need && guard < 10_000 {
            self.pump()?;
            guard += 1;
        }
        let k = need.min(self.buf.len());
        out.extend(self.buf.drain(..k));
        out.resize(out.len() + (need - k), S::ZERO);
        self.produced += n as i64;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atempo_chain_stays_in_range() {
        assert_eq!(filter_spec(1.5, false, 48000), "atempo=1.5");
        assert_eq!(filter_spec(4.0, false, 48000), "atempo=2,atempo=2");
        assert_eq!(filter_spec(0.25, false, 48000), "atempo=0.5,atempo=0.5");
        assert_eq!(filter_spec(0.5, true, 48000), "asetrate=24000,aresample=48000");
    }
}

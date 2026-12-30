//! 音声のファイルを、エンジンのサンプリングレートの波形として持つ（どこでもすぐに読める形）。

use crate::far::Far;
use crate::{Float, Result};
use lemonteavideo_media::audio_reader::AudioReader;
use lemonteavideo_media::wave::Wave;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// チャンネルごとの並び（2 つまで）
#[derive(Clone, Debug)]
pub enum Data {
    F32(Vec<Vec<f32>>),
    F64(Vec<Vec<f64>>),
    /// メモリーには置かずに、要る所だけをファイルから読む（大きい曲）
    Far(Arc<Far>),
}

/// 波形
#[derive(Clone, Debug)]
pub struct Pcm {
    pub rate: u32,
    pub data: Data,
}

/// `Data` にできる型
pub trait Plane: Float {
    fn data(v: Vec<Vec<Self>>) -> Data;
    /// そのままのビットの並び
    fn bytes(v: &[Self], out: &mut Vec<u8>);
}
impl Plane for f32 {
    fn data(v: Vec<Vec<f32>>) -> Data {
        Data::F32(v)
    }

    fn bytes(v: &[f32], out: &mut Vec<u8>) {
        out.extend(v.iter().flat_map(|v| v.to_le_bytes()));
    }
}
impl Plane for f64 {
    fn data(v: Vec<Vec<f64>>) -> Data {
        Data::F64(v)
    }

    fn bytes(v: &[f64], out: &mut Vec<u8>) {
        out.extend(v.iter().flat_map(|v| v.to_le_bytes()));
    }
}

/// どちらの型でも同じことをする（全部をメモリーに置いたものだけ。`Far` は、先に `Far::whole` にする）
#[macro_export]
macro_rules! planes {
    ($data:expr, $v:ident => $b:expr) => {
        match $data {
            $crate::pcm::Data::F32($v) => $b,
            $crate::pcm::Data::F64($v) => $b,
            $crate::pcm::Data::Far(_) => unreachable!(),
        }
    };
}

impl Pcm {
    pub fn new<T: Plane>(rate: u32, data: Vec<Vec<T>>) -> Pcm {
        Pcm { rate, data: T::data(data) }
    }

    pub fn len(&self) -> i64 {
        match &self.data {
            Data::Far(f) => f.len(),
            d => planes!(d, d => d.first().map_or(0, |d| d.len() as i64)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn channels(&self) -> usize {
        match &self.data {
            Data::Far(f) => f.channels(),
            d => planes!(d, d => d.len()),
        }
    }

    /// 使っているメモリー（バイト）
    pub fn bytes(&self) -> usize {
        match &self.data {
            Data::Far(_) => 0,
            d => self.len() as usize * self.channels() * if matches!(d, Data::F32(_)) { 4 } else { 8 },
        }
    }

    /// 位置 `at` から、チャンネル `ch`（モノラルなら、どちらも同じ音）を読む。範囲の外は無音
    pub fn read<S: Float>(&self, ch: usize, at: i64, out: &mut [S]) {
        match &self.data {
            Data::Far(f) => f.read(ch, at, out),
            d => planes!(d, d => read(d.get(ch.min(d.len().max(1) - 1)), at, out)),
        }
    }

    /// 左右がまったく同じなら、1 つだけ持つ（鳴る音は同じ）
    pub fn slim(mut self) -> Pcm {
        match &mut self.data {
            Data::F32(d) if d.len() == 2 && d[0] == d[1] => d.truncate(1),
            Data::F64(d) if d.len() == 2 && d[0] == d[1] => d.truncate(1),
            _ => {}
        }
        self
    }

    /// ファイルを、サンプリングレート `rate` にして全部読む（3 つより多いチャンネルは、ステレオにまとめる）
    pub fn load<T: Plane>(path: &Path, stream: Option<usize>, channels: u32, rate: u32, stop: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Pcm> {
        let ch = if channels == 1 { 1 } else { 2 };
        let mut r = AudioReader::<T>::open_as(path, stream, rate, ch).map_err(|e| e.to_string())?;
        let mut data: Vec<Vec<T>> = vec![Vec::new(); ch];
        let mut buf = Vec::new();
        while !r.ended() {
            if stop.load(Ordering::Relaxed) {
                return Err(tr!("中止しました").into());
            }
            buf.clear();
            r.read_some(rate as usize, &mut buf).map_err(|e| e.to_string())?;
            for (c, d) in data.iter_mut().enumerate() {
                d.extend(buf.iter().skip(c).step_by(ch).map(|v| real(*v)));
            }
            progress(data[0].len() as f64 / rate as f64);
        }
        if let Some(e) = r.read_error() {
            return Err(e.to_string());
        }
        data.iter_mut().for_each(Vec::shrink_to_fit);
        Ok(Pcm::new(rate, data))
    }

    /// 画面に描く波形
    pub fn wave(&self) -> Wave {
        let ch = self.channels().max(1);
        let mut w = Wave::new(self.rate, ch);
        let mut buf = Vec::with_capacity(ch * 4096);
        let mut add = |data: &Data| planes!(data, data => {
            let n = data.first().map_or(0, |d| d.len());
            for a in (0..n).step_by(4096) {
                buf.clear();
                for i in a..(a + 4096).min(n) {
                    buf.extend(data.iter().map(|d| d[i].to_f32()));
                }
                w.push(&buf);
            }
        });
        match &self.data {
            Data::Far(f) => f.each(&mut add),
            d => add(d),
        }
        w.finish();
        w
    }
}

/// 数でない値（NaN・無限大。壊れたファイルにある）を、0 にする。フィルターに 1 つでも入ると、そのあとが全部無音になる
pub(crate) fn real<T: Float>(v: T) -> T {
    if v.to_f64().is_finite() { v } else { T::ZERO }
}

fn read<T: Float, S: Float>(d: Option<&Vec<T>>, at: i64, out: &mut [S]) {
    let Some(d) = d else { return out.fill(S::ZERO) };
    // 範囲の中だけを、まとめて写す
    let n = out.len() as i64;
    let (a, b) = ((-at).clamp(0, n) as usize, (d.len() as i64 - at).clamp(0, n) as usize);
    let b = b.max(a);
    out[..a].fill(S::ZERO);
    out[b..].fill(S::ZERO);
    if b > a {
        let from = (at + a as i64) as usize;
        out[a..b].iter_mut().zip(&d[from..]).for_each(|(o, v)| *o = S::from_f64(v.to_f64()));
    }
}

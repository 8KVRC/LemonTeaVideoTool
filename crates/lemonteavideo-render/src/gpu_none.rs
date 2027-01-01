//! GPU で合成する部品 (`gpu.rs`) の、何もしない代わり。古い Windows 向けの版 (`ltv_legacy`。docs/LEGACY.md) で使う。
//!
//! 装置はいつも「使えない」と答えるので、プレビューも書き出しも CPU で合成する (GPU のない PC での本体と同じ道)。
//! 型は値を作れない形 (`Infallible` を持つ) にしてあり、`gpu.rs` と同じ名前の関数は、呼ばれることがない。

use crate::bands::TooWide;
use crate::compose::{AlphaOut, Resolver, Sources};
use crate::timeline::TrackFrame;
use anyhow::{Result, anyhow};
use lemonteavideo_core::{BitDepth, Chroma, ColorSpace};
use lemonteavideo_media::gpu_share::{SharedImage, SharedSink};
use lemonteavideo_media::video::OutFormat;
use std::convert::Infallible;
use std::sync::Arc;

#[derive(Debug)]
pub struct GpuFailure(pub String);

impl std::fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GpuFailure {}

pub fn is_gpu_failure(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<GpuFailure>())
}

pub fn is_too_wide(e: &anyhow::Error) -> bool {
    e.downcast_ref::<TooWide>().is_some()
}

pub(crate) fn fmt_bytes(fmt: OutFormat, w: u32, h: u32) -> usize {
    let (dx, dy) = fmt.chroma_div();
    let (w, h) = (w as usize, h as usize);
    (w * h + 2 * (w / dx) * (h / dy)) * fmt.sample_bytes()
}

pub const BAND_SIDE: u32 = 8192;

/// 合成に使う GPU の装置 (この版にはない)
#[derive(Clone, Debug)]
pub struct Gpu {
    pub name: String,
    never: Infallible,
}

impl Gpu {
    pub fn note_integrated() {}

    pub fn headless() -> Result<Gpu> {
        Err(anyhow!("この版では、GPU で合成しません"))
    }

    pub fn for_cuda_device(_index: i32) -> Result<Gpu> {
        Self::headless()
    }

    pub fn from_existing<D, Q, I>(_device: D, _queue: Q, _info: &I) -> Option<Gpu> {
        None
    }

    pub fn warm_up(&self) {
        match self.never {}
    }

    pub fn shared_sink(&self) -> Option<Arc<dyn SharedSink>> {
        match self.never {}
    }

    pub fn supports_float32(&self) -> bool {
        match self.never {}
    }
}

/// プレビューの描き先の画像
pub struct OutImage {
    pub w: u32,
    pub h: u32,
    never: Infallible,
}

impl OutImage {
    pub fn new(gpu: &Gpu, _w: u32, _h: u32) -> OutImage {
        match gpu.never {}
    }

    pub fn read_sparse(&self, _gpu: &Gpu, _step: u32) -> Result<(u32, u32, Vec<u8>)> {
        match self.never {}
    }

    pub fn read(&self, _gpu: &Gpu) -> Result<Vec<u8>> {
        match self.never {}
    }
}

pub enum ExportFrame {
    Shared(Arc<dyn SharedImage>),
    Host,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TilesOut {
    Pushed,
    Host,
    NoShare,
}

pub struct PendingYuv(Infallible);

impl PendingYuv {
    pub fn resolve(self, _out: &mut Vec<u8>) -> Result<()> {
        match self.0 {}
    }
}

pub struct GpuCompositor {
    pub w: u32,
    pub h: u32,
    pub(crate) src: Sources,
    pub prof: [f64; 4],
    pub fast_frames: u64,
    pub composed_frames: u64,
    never: Infallible,
}

#[allow(unused_variables)]
impl GpuCompositor {
    pub fn new(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Result<Self> {
        match gpu.never {}
    }
    pub fn needs_bands(gpu: &Gpu, w: u32, h: u32) -> bool {
        match gpu.never {}
    }
    pub fn new_banded(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Result<Self> {
        match gpu.never {}
    }
    pub fn with_seq_height(self, seq_h: u32) -> Self {
        match self.never {}
    }
    pub fn with_seq_box(self, seq_h: u32) -> Self {
        match self.never {}
    }
    pub fn with_color(self, cs: ColorSpace) -> Self {
        match self.never {}
    }
    pub fn with_chroma(self, c: Chroma) -> Self {
        match self.never {}
    }
    pub fn with_alpha(self, a: Option<AlphaOut>) -> Self {
        match self.never {}
    }
    pub fn with_gpu_share(self, on: bool) -> Self {
        match self.never {}
    }
    pub fn with_tap(self) -> Self {
        match self.never {}
    }
    pub fn with_depth(self, d: BitDepth) -> Self {
        match self.never {}
    }
    pub fn with_fixed_sources(self, p: &lemonteavideo_core::Project) -> Self {
        match self.never {}
    }
    pub fn with_decode(self, p: Arc<lemonteavideo_media::vram::DecodePolicy>) -> Self {
        match self.never {}
    }
    pub fn with_extended(self, on: bool) -> Result<Self> {
        match self.never {}
    }
    pub fn shared_frames(&self) -> u64 {
        match self.never {}
    }
    pub fn reopen_media(&mut self) {
        match self.never {}
    }
    pub fn set_view(&mut self, v: lemonteavideo_core::grade::GradeView) {
        match self.never {}
    }
    pub fn gpu(&self) -> &Gpu {
        match self.never {}
    }
    pub fn warm_up(&self) {
        match self.never {}
    }
    pub fn pipes_done(&self) -> bool {
        match self.never {}
    }
    pub fn lacks_pipes(&self, frames: &[TrackFrame], now: bool) -> bool {
        match self.never {}
    }
    pub fn draws(&self) -> [u64; 2] {
        match self.never {}
    }
    pub fn render_to(&mut self, frames: &[TrackFrame], out: &OutImage, wait: bool) -> Result<()> {
        match self.never {}
    }
    pub fn render_yuv(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        match self.never {}
    }
    pub fn render_yuv_deferred(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<Option<PendingYuv>> {
        match self.never {}
    }
    pub fn render_tiles(&mut self, frames: &[TrackFrame], rects: &[(u32, u32, u32, u32)], out: &mut Vec<u8>, push: &mut dyn FnMut(usize, &dyn SharedImage, (u32, u32)) -> Result<()>) -> Result<TilesOut> {
        match self.never {}
    }
    pub fn render_shared(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<Option<ExportFrame>> {
        match self.never {}
    }
    pub fn render_rgba(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        match self.never {}
    }
}

//! GPU（wgpu）での合成。CPU の合成（`compose::Compositor`）と同じ絵を作る。プレビューと書き出し（`ExportSpec::gpu` があるとき）で使い、
//! GPU が失敗したら（`GpuFailure`）そのフレームから CPU の合成に切り替える。
//!
//! - 素材の読み込みは CPU の合成と共通（`compose::Sources`）。動画は YUV のまま GPU に送り、RGB への変換も GPU で行う
//!   （行列はシーケンスの色空間、リミテッドレンジ。4:2:0 の色差は双線形で補間する）。透過付きの動画・静止画・文字は RGBA で送る。
//! - 動画はデコーダーでは拡大しない（元の大きさのまま送る）。画面に収まる大きさへの拡大は GPU で、CPU の合成のデコーダー（swscale）と
//!   同じバイキュービック（B = 0、C = 0.6）で行う（`fs_scale`）。縮小は送る量が減るのでデコーダーで行う。
//! - 送った素材はまず「変換」でプリマルチプライドの RGBA にしてから、配置（拡大 → 回転 → 移動、双線形補間、
//!   画像の外は透明）して重ねる。トラック内は足し合わせ、トラック間は上に重ねる（over）、トラックマット・グループ（ネスト）も
//!   CPU の合成と同じ順・同じ式（`gpu.wgsl`）。
//! - 中間の画像は Rgba16Float、色拡張（`with_extended`）では Rgba32Float（CPU は常に f32）。最後に RGBA8（プリマルチプライド）にする。
//!   Rgba32Float には GPU の機能（FLOAT32_BLENDABLE・FLOAT32_FILTERABLE）が要る。なければ GPU の失敗として CPU で合成する。
//! - 10 ビット（`with_depth`）: 10 ビット以上の素材は 10 ビットのまま送り（値を 16-bit float の面に）、書き出しは 16 ビットの整数の面
//!   （R16Uint / Rg16Uint）に 0〜1023 で書いて読み戻す。
//! - クロマキー（`Layer::key`）・色補正（`Layer::color`）: レイヤーを別の画像に描いてから、掛けながら重ねる（`fs_grade`。CPU の `filter_px` と同じ式）。
//! - 1 フレームの描画を命令の列に集め、最後にまとめて GPU に送る（`Op`）。
//! - 装置（`Gpu`）は外から渡す。プレビューでは画面（egui）と同じ装置を使い、出来た画像をそのまま表示する。
//! - 書き出し（`render_yuv`）: 全画面の映像 1 本だけの場面は CPU の合成と同じ高速経路（デコーダーの YUV をそのまま。`compose::fast_yuv`）。
//!   合成した場面は、YUV（リミテッドレンジ。4:2:0 の色差は 2x2 画素の平均）への変換も GPU で行い（`fs_y` / `fs_uv`）、本体のメモリへ読み戻す。

//! - GPU の画像 1 枚の上限（16384）を超える出力（32K）は、出力を帯に分けて 1 つずつ合成する（`new_banded`）。位置の計算は全体の座標のまま、
//!   途中の画像だけを要る範囲（`bands::level_need`）の大きさで作るので、分けないで合成したときと同じ絵になる。

use crate::bands::{Nested, TooWide, Win, source_of};
use crate::compose::{AlphaOut, Placement, Resolver, Sources, fast_yuv, placement, yuv_format};
use crate::text::RgbaImage;
use crate::timeline::{Layer, LayerContent, TrackFrame};
use anyhow::{Context, Result, anyhow, bail};
use lemonteavideo_core::MatteMode;
use lemonteavideo_core::vr::Eyes;
use lemonteavideo_media::video::{Matrix, OutFormat};
use std::collections::HashMap;
use std::sync::Arc;

pub use wgpu;

/// GPU そのものの失敗（装置・大きさの上限・描画の誤り・メモリ不足など）。素材が読めないなどの失敗とは分けて、
/// これのときだけ CPU の合成に切り替える
#[derive(Debug)]
pub struct GpuFailure(pub String);

impl std::fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GpuFailure {}

/// エラーが GPU そのものの失敗か
pub fn is_gpu_failure(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<GpuFailure>())
}

fn fail(msg: String) -> anyhow::Error {
    GpuFailure(msg).into()
}

/// 合成に使う GPU の装置
#[derive(Clone, Debug)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// 装置の名前と API（表示・記録用）
    pub name: String,
    /// 合成のパイプライン（合成の途中の画像の形式ごと）。同じ装置の合成器のあいだで共有する（`Pipes::shared`）
    pipes: SharedPipes,
    /// CUDA と共有する画像の置き場（`share::Pool`。初めて使うときに作る。同じ装置の合成器のあいだで共有する）
    share: SharedShare,
}

impl Gpu {
    /// 命令を GPU に出す（画面のサーフェスを設定している間は待つ。`submit_gate`）
    fn submit(&self, enc: wgpu::CommandEncoder) -> wgpu::SubmissionIndex {
        let c = enc.finish();
        lemonteavideo_media::submit_gate::submitting(|| self.queue.submit([c]))
    }

    /// 確認用: 環境変数 `LEMONTEAVIDEO_GPU_BUSY=n` で、合成のたびに 4K の画像を n 回写す仕事を 4 回に分けて余分に出す
    /// （遅い GPU のように、合成の仕事がいつも残っている状態を作る）
    fn busy(&self) {
        static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let n = *N.get_or_init(|| std::env::var("LEMONTEAVIDEO_GPU_BUSY").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0));
        if n == 0 {
            return;
        }
        let tex = || {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("busy"),
                size: wgpu::Extent3d { width: 3840, height: 2160, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let (a, b) = (tex(), tex());
        for _ in 0..4 {
            let mut enc = self.device.create_command_encoder(&Default::default());
            for i in 0..n {
                let (s, d) = if i % 2 == 0 { (&a, &b) } else { (&b, &a) };
                enc.copy_texture_to_texture(s.as_image_copy(), d.as_image_copy(), a.size());
            }
            self.submit(enc);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

/// 装置ごとの、CUDA と共有する画像の置き場（`Gpu` を写しても同じものを指す）
#[derive(Clone, Default)]
struct SharedShare(Arc<std::sync::OnceLock<Option<Arc<dyn lemonteavideo_media::gpu_share::SharedSink>>>>);

impl std::fmt::Debug for SharedShare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedShare")
    }
}

/// 装置ごとに共有するパイプラインの置き場（`Gpu` を写しても同じものを指す）
#[derive(Clone, Default)]
struct SharedPipes(Arc<std::sync::Mutex<Vec<Arc<Pipes>>>>);

impl std::fmt::Debug for SharedPipes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedPipes")
    }
}

impl Gpu {
    /// 合成に使う GPU をデコードに知らせる（同じ GPU で読む・内蔵 GPU の決まり）
    fn tell_decoder(i: &wgpu::AdapterInfo) {
        lemonteavideo_media::hw::set_render_gpu(&i.name, i.vendor, i.device, i.device_type == wgpu::DeviceType::IntegratedGpu);
    }

    /// 画面とは別に装置を作る（テスト・コマンドライン用）。使える GPU がなければエラー
    /// 使う GPU が内蔵 GPU かを調べて、デコードの経路の選び方に知らせる（`hw::set_integrated_gpu`）。
    /// CPU で合成するとき（装置を作らないとき）にも、内蔵 GPU では自動で D3D12VA・Vulkan を使わないように
    pub fn note_integrated() {
        if let Ok(a) = Self::pick_adapter() {
            Self::tell_decoder(&a.get_info());
        }
    }

    pub fn headless() -> Result<Gpu> {
        let a = Self::pick_adapter()?;
        let info = a.get_info();
        let g = Self::from_adapter(a)?;
        Self::tell_decoder(&info);
        Ok(g)
    }

    /// CUDA の装置 `index`（`lemonteavideo_media::gpu_share`）と同じ GPU の、DirectX 12 の装置（複数 GPU の書き出しで、GPU ごとに
    /// CUDA と共有する画像を作るため）。同じ番号を 2 度渡すと、同じ GPU に別の装置を作る
    pub fn for_cuda_device(index: i32) -> Result<Gpu> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: Default::default(),
            display: None,
        });
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12));
        for a in adapters.into_iter().filter(|a| Self::supported(&a.get_info()) && a.get_info().vendor == 0x10de) {
            let Ok(g) = Self::from_adapter(a) else { continue };
            if g.shared_sink().and_then(|s| lemonteavideo_media::gpu_share::cuda_device_for_luid(s.luid())) == Some(index) {
                return Ok(g);
            }
        }
        bail!(tf!("CUDA の装置 {index} の GPU (DirectX 12) が見つかりません"))
    }

    fn from_adapter(adapter: wgpu::Adapter) -> Result<Gpu> {
        let info = adapter.get_info();
        if !Self::supported(&info) {
            bail!(tf!("この GPU ({} / {:?}) では合成できません", info.name, info.backend));
        }
        // 読み戻しの入れ物（書き出しの YUV。16K の 8 ビットで 302 MB）が既定の上限（256 MB）を超えるので、バッファの上限は GPU の上限まで
        let limits = wgpu::Limits { max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d.min(16384), max_buffer_size: adapter.limits().max_buffer_size, ..Default::default() };
        // 色拡張（Rgba32Float）と、10 ビットの共有の画像（R16Unorm / Rg16Unorm。`share`）に使う機能は、対応していれば有効にする
        let features = adapter.features() & (Self::FLOAT32 | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("lemonteavideo compose"), required_limits: limits, required_features: features, ..Default::default() }))
            .context(tr!("GPU の装置を作れません"))?;
        Ok(Gpu { device, queue, name: format!("{} ({:?})", info.name, info.backend), pipes: Default::default(), share: Default::default() })
    }

    fn pick_adapter() -> Result<wgpu::Adapter> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY),
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: Default::default(),
            display: None,
        });
        // 画面の描画と同じく、デコードの経路が Vulkan なら Vulkan、それ以外は DirectX 12 の装置を先に（同じ API の中では単体の GPU を先に）
        let want = if lemonteavideo_media::hw::path() == lemonteavideo_media::hw::DecodePath::Vulkan { wgpu::Backend::Vulkan } else { wgpu::Backend::Dx12 };
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::from_env().unwrap_or(wgpu::Backends::PRIMARY)));
        let name = std::env::var("LEMONTEAVIDEO_COMPOSE_GPU").ok().filter(|n| !n.is_empty()).map(|n| n.to_lowercase());
        let rank = |a: &wgpu::Adapter| {
            let i = a.get_info();
            let kind = match i.device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                _ => 2,
            };
            // 確かめ用: 名前の一部で GPU を選ぶ（内蔵 GPU で試すとき。画面の GPU は `LEMONTEAVIDEO_SCREEN_GPU`）
            (name.as_ref().is_some_and(|n| !i.name.to_lowercase().contains(n)), i.backend != want, kind)
        };
        adapters.into_iter().filter(|a| Self::supported(&a.get_info())).min_by_key(|a| rank(a)).context(tr!("GPU が見つかりません"))
    }

    /// プレビューの合成のシェーダーを、プロジェクトを開く前から、裏で作り始める（待たない。起動してから開くまでの間に、ほとんどの PC で終わる）
    pub fn warm_up(&self) {
        let g = self.clone();
        let _ = std::thread::Builder::new().name("compose warm up".into()).spawn(move || Pipes::shared(&g, wgpu::TextureFormat::Rgba16Float).make(&g.device, Shader::all().iter().copied(), Need::Later));
    }

    /// 既にある装置（画面の描画に使っているもの）を使う。合成に使えない API（OpenGL など）なら None
    pub fn from_existing(device: wgpu::Device, queue: wgpu::Queue, info: &wgpu::AdapterInfo) -> Option<Gpu> {
        Self::tell_decoder(info);
        Self::supported(info).then(|| Gpu { device, queue, name: format!("{} ({:?})", info.name, info.backend), pipes: Default::default(), share: Default::default() })
    }

    /// 色拡張（合成の途中の画像を Rgba32Float にする）に要る機能
    pub const FLOAT32: wgpu::Features = wgpu::Features::FLOAT32_BLENDABLE.union(wgpu::Features::FLOAT32_FILTERABLE);

    /// デコードしたタイルを CPU を通さずに受け取る、CUDA と共有する画像の置き場（`lemonteavideo_media::gpu_share`）。
    /// DirectX 12 で、CUDA でその GPU を使えるときだけ Some（Windows のみ）
    pub fn shared_sink(&self) -> Option<Arc<dyn lemonteavideo_media::gpu_share::SharedSink>> {
        self.share
            .0
            .get_or_init(|| {
                #[cfg(windows)]
                {
                    crate::share::Pool::new(&self.device).map(|p| p as Arc<dyn lemonteavideo_media::gpu_share::SharedSink>)
                }
                #[cfg(not(windows))]
                {
                    None
                }
            })
            .clone()
    }

    /// 色拡張で合成できるか（Rgba32Float に描いて重ねられるか）
    pub fn supports_float32(&self) -> bool {
        self.device.features().contains(Self::FLOAT32)
    }

    /// 合成に使える API か（CPU で動くソフトウェア描画は GPU ではないので使わない。GPU のない CI で合成の試験をするときは、環境変数
    /// `LEMONTEAVIDEO_SOFTWARE_GPU` で使う）。OpenGL は浮動小数の画像への描画が環境によって使えないので使わない（CPU で合成する）
    pub fn supported(info: &wgpu::AdapterInfo) -> bool {
        let bad = info.backend == wgpu::Backend::Vulkan && lemonteavideo_media::hw::vulkan_crashes(info.vendor, &info.name);
        let soft = info.device_type == wgpu::DeviceType::Cpu && std::env::var_os("LEMONTEAVIDEO_SOFTWARE_GPU").is_none();
        !soft && matches!(info.backend, wgpu::Backend::Dx12 | wgpu::Backend::Vulkan | wgpu::Backend::Metal) && !bad
    }
}

/// 合成の途中の画像（Rgba16Float、プリマルチプライド）。`id` は命令をまとめるときの区別に使う
struct Target {
    id: u64,
    view: wgpu::TextureView,
    w: u32,
    h: u32,
}

/// 出力の画像（RGBA8、プリマルチプライド）。プレビューではこれをそのまま画面に貼る
pub struct OutImage {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub w: u32,
    pub h: u32,
}

impl OutImage {
    /// 出力に使える画像を作る（描画先・画面に貼る・読み戻しに使える）
    pub fn new(gpu: &Gpu, w: u32, h: u32) -> OutImage {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compose out"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        OutImage { texture, view, w, h }
    }

    /// `step` 画素おきに間引いて読み戻す: (幅, 高さ, RGBA8)。スコープ用（8K の全部の画素を毎コマ読み戻すと、再生が遅くなる）。
    /// 要る行だけを GPU で写すので、読み戻す量は `step` 分の 1
    pub fn read_sparse(&self, gpu: &Gpu, step: u32) -> Result<(u32, u32, Vec<u8>)> {
        let step = step.max(1);
        let (sw, sh) = (self.w.div_ceil(step), self.h.div_ceil(step));
        let padded = (self.w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let size = padded as u64 * sh as u64;
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("scope readback"), size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        for y in 0..sh {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: &self.texture, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: y * step, z: 0 }, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: padded as u64 * y as u64, bytes_per_row: Some(padded), rows_per_image: None } },
                wgpu::Extent3d { width: self.w, height: 1, depth_or_array_layers: 1 },
            );
        }
        let idx = gpu.submit(enc);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(idx), timeout: Some(std::time::Duration::from_secs(10)) }).map_err(|e| anyhow!(tf!("読み戻せません: {e}")))?;
        rx.recv().context(tr!("読み戻せません"))?.map_err(|e| anyhow!(tf!("読み戻せません: {e}")))?;
        let data = buf.slice(..).get_mapped_range().map_err(|e| anyhow!(tf!("読み戻せません: {e}")))?;
        let mut out = Vec::with_capacity((sw * sh * 4) as usize);
        for r in data.chunks(padded as usize) {
            for x in 0..sw as usize {
                let i = x * step as usize * 4;
                out.extend_from_slice(&r[i..i + 4]);
            }
        }
        drop(data);
        buf.unmap();
        Ok((sw, sh, out))
    }

    /// 本体のメモリへ読み戻す（RGBA8、プリマルチプライド、行間の余白なし）
    pub fn read(&self, gpu: &Gpu) -> Result<Vec<u8>> {
        let row = self.w * 4;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("compose readback"), size: (padded * self.h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &self.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(self.h) } },
            wgpu::Extent3d { width: self.w, height: self.h, depth_or_array_layers: 1 },
        );
        let idx = gpu.submit(enc);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(idx), timeout: Some(std::time::Duration::from_secs(10)) }).map_err(|e| anyhow!(tf!("GPU の待ち合わせに失敗: {e}")))?;
        rx.recv().context(tr!("読み戻せません"))?.map_err(|e| anyhow!(tf!("読み戻せません: {e}")))?;
        let data = buf.slice(..).get_mapped_range().map_err(|e| anyhow!(tf!("読み戻せません: {e}")))?;
        let mut out = Vec::with_capacity((row * self.h) as usize);
        for r in data.chunks(padded as usize) {
            out.extend_from_slice(&r[..row as usize]);
        }
        drop(data);
        buf.unmap();
        Ok(out)
    }
}

/// シェーダーの入れ物（`gpu.wgsl` の `U`。256 バイトごとに並べる）
#[derive(Clone, Copy, Default)]
struct Uni {
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    m: [u32; 4],
    d: [f32; 4],
    e: [f32; 4],
    f: [f32; 4],
    g: [f32; 4],
    h: [f32; 4],
    i: [f32; 4],
    j: [f32; 4],
    /// 動きを見せるトランジションの「画面」（VR では正面の見える範囲。`wide::Area`）: 左上 (x, y)、大きさ。ほかの描画では使わない
    v: [f32; 4],
    /// 画面の外側で縮める度合い（`Area::near`。0 なら縮めない）、360 度の絵の端で両側を混ぜる幅（0 なら混ぜない）、VR か（1）
    x: [f32; 4],
    /// 描く先の左上 (x, y) と、段の全体の大きさ (幅, 高さ)。幅が 0 なら、今の段の値を `State::op` が入れる
    o: [f32; 4],
}

/// `Uni` の大きさ（バイト）
const UNI_SIZE: usize = 224;

impl Uni {
    fn bytes(&self) -> [u8; UNI_SIZE] {
        let mut o = [0u8; UNI_SIZE];
        for (i, v) in self.a.iter().chain(&self.b).chain(&self.c).enumerate() {
            o[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in self.m.iter().enumerate() {
            o[48 + i * 4..52 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in self.d.iter().chain(&self.e).chain(&self.f).chain(&self.g).chain(&self.h).chain(&self.i).chain(&self.j).chain(&self.v).chain(&self.x).chain(&self.o).enumerate() {
            o[64 + i * 4..68 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        o
    }

    /// 場面を動かす画面 `a` を付ける。`near`: 画面の外側で縮める度合い
    fn on(mut self, a: &crate::wide::Area, near: f32) -> Uni {
        self.v = [a.at[0], a.at[1], a.size[0] as f32, a.size[1] as f32];
        self.x = [near, if a.around { crate::wide::SEAM * a.all[0] as f32 } else { 0.0 }, f32::from(u8::from(a.wide)), 0.0];
        self
    }
}

const UNI_STRIDE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pipe {
    Convert,
    /// 素材の一部だけの変換（`fs_convert_win`。帯に分けた合成）
    ConvertWin,
    DrawAdd,
    DrawOver,
    Track,
    Out,
    Scale,
    Y,
    Uv,
    Shard,
    /// 色補正して重ねる（足し合わせ / 上に重ねる / そのまま書く）
    GradeAdd,
    GradeOver,
    GradeCopy,
    /// 10 ビットの書き出し（R16Uint / Rg16Uint）
    Y16,
    Uv16,
    /// 映像のエフェクトの 1 段（`fs_fx`。そのまま書く）
    Fx,
    /// 映像のエフェクトのブラーの段（`fs_fxblur`）
    FxBlur,
    /// 映像のエフェクトの縁取りの段（`fs_fxline`）
    FxLine,
    /// 合成モードで重ねる（`fs_blend`。そのまま書く）
    Blend,
    /// 映像のエフェクトの前後で、タイムラインの色と SDR の値を行き来する段（`fs_fxcolor`。`fx::for_timeline`）
    FxColor,
    /// 縮めて仕上げる（`fs_out_small`。マルチカメラのタイルへ渡す絵）
    OutSmall,
    /// VR の映像を普通の画面に写す（`fs_vr`。`vrview`）
    Vr,
    /// VR のタイムラインに絵を貼る（`fs_sphere`。`sphere`。足し合わせ / 上に重ねる）
    SphereAdd,
    SphereOver,
    /// 飾りの粒（`fs_decor`。`decor`）・果物の粒（`fs_fruit`。`fruit`）
    Decor,
    Fruit,
    /// 飾りのあるトランジション（`festive`）: 窓の画像の、画面全体の式と窓・上に重ねる光・窓で切り分けた映像（足し合わせ / 上に重ねる）
    FieldMask,
    Window,
    FieldLight,
    RevealAdd,
    RevealOver,
    /// 前の映像を形にして重ねる（`fs_stage`）・外れたパズルのピース（`fs_part`）・映像そのものを変えて足す（`fs_mix`。足し合わせ / 上に重ねる）。`stage`
    Stage,
    Part,
    MixAdd,
    MixOver,
    /// 書き出しの透過: 透過を掛ける前の色に戻す（`fs_unmix`）・透過の面（8 / 10 ビット）
    Unmix,
    Alpha,
    Alpha16,
}

impl Pipe {
    /// 裏で作っておく順（`GpuCompositor::warm_up`）。書き出しだけで使うものは最後
    const ALL: [Pipe; 38] = [
        Pipe::Convert,
        Pipe::ConvertWin,
        Pipe::DrawAdd,
        Pipe::DrawOver,
        Pipe::Track,
        Pipe::Out,
        Pipe::Scale,
        Pipe::Shard,
        Pipe::GradeAdd,
        Pipe::GradeOver,
        Pipe::GradeCopy,
        Pipe::Fx,
        Pipe::FxBlur,
        Pipe::FxLine,
        Pipe::Blend,
        Pipe::FxColor,
        Pipe::OutSmall,
        Pipe::Vr,
        Pipe::SphereAdd,
        Pipe::SphereOver,
        Pipe::Decor,
        Pipe::Fruit,
        Pipe::FieldMask,
        Pipe::Window,
        Pipe::FieldLight,
        Pipe::RevealAdd,
        Pipe::RevealOver,
        Pipe::Stage,
        Pipe::Part,
        Pipe::MixAdd,
        Pipe::MixOver,
        Pipe::Y,
        Pipe::Uv,
        Pipe::Y16,
        Pipe::Uv16,
        Pipe::Unmix,
        Pipe::Alpha,
        Pipe::Alpha16,
    ];
}

impl Pipe {
    /// 絵柄・段の種類（命令ごとの値 `u.m[0]`。32 より小さい）ごとに、別の小さなシェーダーにするか（WGSL の `KIND`）。1 つに全部の種類を入れると、
    /// 古い内蔵 GPU のドライバーがコンパイルするのに何秒もかかる（UHD 630 で、飾りの粒が 2.5 秒、果物が 4 秒）
    fn split(self) -> bool {
        matches!(self, Pipe::Fx | Pipe::Decor | Pipe::Fruit | Pipe::FieldMask | Pipe::Window | Pipe::FieldLight | Pipe::Stage | Pipe::MixAdd | Pipe::MixOver)
    }
}

/// 作るシェーダー: パイプラインと、種類（`Pipe::split` のものだけ。ほかは 0）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Shader(Pipe, u8);

impl std::fmt::Display for Shader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.split() || self.1 > 0 { write!(f, "{:?}/{}", self.0, self.1) } else { write!(f, "{:?}", self.0) }
    }
}

impl Shader {
    /// 置き場の数（`slot`）
    const SLOTS: usize = Pipe::ALL.len() * 32;

    /// 命令ごとの値の 1 つ目が `m0` のとき
    fn of(pipe: Pipe, m0: u32) -> Shader {
        debug_assert!(!pipe.split() || m0 < 32, "{pipe:?} {m0}");
        Shader(pipe, if pipe.split() { m0 as u8 & 31 } else { 0 })
    }

    fn slot(self) -> usize {
        self.0 as usize * 32 + self.1 as usize
    }

    /// 中身が同じで、重ね方だけが違うものの代表。1 つ作れば残りはすぐできるので、裏では同時に作らない（同じコンパイルを何度もしない）
    fn code(self) -> usize {
        let p = match self.0 {
            Pipe::DrawOver => Pipe::DrawAdd,
            Pipe::GradeOver | Pipe::GradeCopy => Pipe::GradeAdd,
            Pipe::SphereOver => Pipe::SphereAdd,
            Pipe::RevealOver => Pipe::RevealAdd,
            Pipe::MixOver => Pipe::MixAdd,
            p => p,
        };
        Shader(p, self.1).slot()
    }

    /// 裏で作っておくものの全部。いつも使うものから、`Pipe::ALL` の順に
    fn all() -> &'static [Shader] {
        static ALL: std::sync::OnceLock<Vec<Shader>> = std::sync::OnceLock::new();
        ALL.get_or_init(|| {
            use crate::decor::shape::{CITRUS, PLUM};
            use crate::stage::kind::{KALEIDO, PAGE, PUZZLE, WASH};
            use lemonteavideo_core::{TransitionKind, effects::op};
            // 飾りのあるトランジションの、窓の形と画面全体の光
            let used = |p: Pipe| -> Vec<u32> {
                let all = TransitionKind::DECOR.into_iter().chain(TransitionKind::FRUIT).flat_map(festive_shaders);
                all.filter(|s| s.0 == p).map(|s| s.1 as u32).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
            };
            let kinds = |p: Pipe| -> Vec<u32> {
                match p {
                    Pipe::Fx => (op::INVERT..=op::MASK).chain(op::BRIGHT..=op::EDGES).collect(),
                    Pipe::Decor => (0..CITRUS).collect(),
                    Pipe::Fruit => (CITRUS..=PLUM).collect(),
                    Pipe::FieldMask | Pipe::FieldLight | Pipe::Window => used(p),
                    Pipe::Stage => (PAGE..=PUZZLE).collect(),
                    Pipe::MixAdd | Pipe::MixOver => vec![KALEIDO, WASH],
                    // 基本の補正だけのもの（`grade_kind`）と、全部
                    Pipe::GradeAdd | Pipe::GradeOver | Pipe::GradeCopy => vec![1, 0],
                    _ => vec![0],
                }
            };
            Pipe::ALL.into_iter().flat_map(|p| kinds(p).into_iter().map(move |k| Shader(p, k as u8))).collect()
        })
    }
}

/// 色補正のシェーダーの種類: クロマキーがなく、基本の補正だけなら 1（軽い）。ほかは 0
fn grade_kind(key: bool, g: Option<&lemonteavideo_core::grade::Program>) -> u8 {
    (!key && g.is_none_or(|p| p.is_basic())) as u8
}

/// 飾りのあるトランジションの場面（何を描くかは、絵の大きさによらない）
fn festive_scene(kind: lemonteavideo_core::TransitionKind, p: f32, view: Option<crate::wide::View>) -> crate::festive::Scene {
    crate::festive::scene(kind, p, &crate::wide::Area::of(view, 1920, 1080))
}

/// 飾りのあるトランジション `kind` が、始めから終わりまでに使うシェーダー（場面を順に作って集める）。絵柄は進み具合で入れ替わるので、
/// 再生していく先の分は、これをまとめて作っておく
fn festive_shaders(kind: lemonteavideo_core::TransitionKind) -> &'static [Shader] {
    static ALL: std::sync::OnceLock<Vec<(lemonteavideo_core::TransitionKind, Vec<Shader>)>> = std::sync::OnceLock::new();
    let all = ALL.get_or_init(|| {
        use lemonteavideo_core::TransitionKind as K;
        let view = Default::default();
        let one = |kind| {
            let mut r = Rare { view: &view, w: 1920, h: 1080, unit: 1.0, target: crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709), whole: false, list: Vec::new() };
            (0..=60).for_each(|i| r.scene(&festive_scene(kind, i as f32 / 60.0, None)));
            (kind, r.list)
        };
        K::DECOR.into_iter().chain(K::FRUIT).map(one).collect()
    });
    all.iter().find(|x| x.0 == kind).map_or(&[], |x| &x.1)
}

/// 絵を描くのに要る、いつもは使わないシェーダー（飾り・色補正・エフェクト・VR など）を数える。変換・重ね合わせなど、いつも使うものは入れない。
/// 数え落とすと、プレビューがその作り終わりを待って止まる（`GpuCompositor::lacks_pipes`）
struct Rare<'a> {
    /// 色補正の表示だけの設定（`State::view`）
    view: &'a lemonteavideo_core::grade::GradeView,
    /// 一番上の段の大きさなど（エフェクトの段を求めるため）
    w: u32,
    h: u32,
    unit: f64,
    target: crate::hdr::Target,
    /// 飾りのあるトランジションは、今の進み具合の分だけでなく、始めから終わりまでの分を数える（先に作っておくとき）
    whole: bool,
    list: Vec<Shader>,
}

impl Rare<'_> {
    fn add(&mut self, pipe: Pipe, kind: u32) {
        let s = Shader::of(pipe, kind);
        if !self.list.contains(&s) {
            self.list.push(s);
        }
    }

    /// 飾りのあるトランジションの、ある時点の場面
    fn scene(&mut self, s: &crate::festive::Scene) {
        if let Some(f) = &s.field {
            self.add(Pipe::FieldMask, f.kind);
            self.add(Pipe::FieldLight, f.kind);
        }
        s.windows.iter().for_each(|w| self.add(Pipe::Window, w.shape));
        self.sprites(s.sprites.iter().map(|v| v.shape));
    }

    /// `kind` の始めから終わりまで
    fn festive(&mut self, kind: lemonteavideo_core::TransitionKind) {
        for s in festive_shaders(kind) {
            self.add(s.0, s.1 as u32);
        }
    }

    fn sprites(&mut self, shapes: impl Iterator<Item = u32>) {
        for s in shapes {
            self.add(if crate::decor::shape::is_fruit(s) { Pipe::Fruit } else { Pipe::Decor }, s);
        }
    }

    fn frames(&mut self, frames: &[TrackFrame]) {
        for f in frames {
            if crate::compose::track_blend(f) != 0 {
                self.add(Pipe::Blend, 0);
            }
            for list in std::iter::once(&f.layers).chain(f.matte.iter().map(|m| &m.0)) {
                list.iter().enumerate().for_each(|(i, l)| self.layer(l, i > 0));
            }
        }
    }

    /// `add`: 前のレイヤーに足し込む（トランジションの相手）
    fn layer(&mut self, l: &Layer, add: bool) {
        self.content(&l.content);
        let prog = crate::compose::post_program(l, self.w, self.h, self.unit, self.target);
        for ps in prog.iter().flat_map(|p| &p.passes) {
            self.add(fx_pipe(ps.op), ps.op);
        }
        // 文字の出し方・消し方の途中の、光や粒
        self.sprites(crate::textshow::shapes(&l.fx).iter().copied());
        if l.color.is_some() || l.key.is_some() || (add && crate::compose::text_units(l)) {
            // 掛けた結果を別の画像に描くか、そのまま重ねる・足すか
            let pipe = if prog.is_some() || l.over.is_some() { Pipe::GradeCopy } else if add && l.reveal.is_empty() { Pipe::GradeAdd } else { Pipe::GradeOver };
            let g = crate::compose::layer_program(self.view, l).filter(|p| !p.is_identity());
            self.list.push(Shader(pipe, grade_kind(l.key.is_some(), g.as_deref())));
        }
        if let Some(o) = l.over {
            if o.kind.is_shatter() {
                self.add(Pipe::Shard, 0);
            } else {
                let s = crate::stage::stage(o.kind, o.p, &crate::wide::Area::of(o.view, 1920, 1080), &crate::decor::Tone::of(self.target));
                self.add(Pipe::Stage, s.kind);
                self.add(Pipe::Part, 0);
            }
        }
        for r in &l.reveal {
            if crate::stage::mixes(r.kind) {
                let s = crate::stage::stage(r.kind, r.p, &crate::wide::Area::of(r.view, 1920, 1080), &crate::decor::Tone::of(self.target));
                self.add(Pipe::MixAdd, s.kind);
                self.add(Pipe::MixOver, s.kind);
                continue;
            }
            self.add(Pipe::RevealAdd, 0);
            self.add(Pipe::RevealOver, 0);
            if self.whole {
                self.festive(r.kind);
                continue;
            }
            let s = festive_scene(r.kind, r.p, r.view);
            if let Some(f) = &s.field {
                self.add(Pipe::FieldMask, f.kind);
            }
            s.windows.iter().for_each(|w| self.add(Pipe::Window, w.shape));
        }
    }

    fn content(&mut self, c: &LayerContent) {
        match c {
            LayerContent::Nested { frames, .. } => self.frames(frames),
            LayerContent::Decor { kind, .. } if self.whole => self.festive(*kind),
            LayerContent::Decor { kind, p, view } => {
                let s = festive_scene(*kind, *p, *view);
                if let Some(f) = &s.field {
                    self.add(Pipe::FieldLight, f.kind);
                }
                self.sprites(s.sprites.iter().map(|v| v.shape));
            }
            LayerContent::Vr { inner, .. } => {
                self.add(Pipe::Vr, 0);
                self.content(inner);
            }
            LayerContent::Sphere { inner, .. } => {
                self.add(Pipe::SphereAdd, 0);
                self.add(Pipe::SphereOver, 0);
                self.content(inner);
            }
            LayerContent::Eye { inner, .. } => self.content(inner),
            LayerContent::Media { .. } | LayerContent::Text { .. } | LayerContent::Animation { .. } | LayerContent::Solid(_) => {}
        }
    }
}

/// 映像のエフェクトの段 `op` を描くパイプライン
fn fx_pipe(op: u32) -> Pipe {
    use lemonteavideo_core::effects::op::*;
    match op {
        BLUR1D | RADIAL => Pipe::FxBlur,
        OUTLINE_SEED | OUTLINE_STEP | OUTLINE_DRAW => Pipe::FxLine,
        crate::fx::OP_TO_SDR | crate::fx::OP_FROM_SDR => Pipe::FxColor,
        _ => Pipe::Fx,
    }
}

/// 試験: `Rare` が数え落としていないか（この crate の試験で GPU に描く、すべての絵で確かめる）
#[cfg(test)]
fn check_rare(ops: &[Op], frames: &[TrackFrame], mut rare: Rare<'_>) {
    use Pipe::*;
    let usual = [Convert, ConvertWin, DrawAdd, DrawOver, Track, Out, OutSmall, Scale, Y, Uv, Y16, Uv16, Unmix, Alpha, Alpha16];
    rare.frames(frames);
    for d in ops.iter().filter_map(|o| o.draw.as_ref()) {
        assert!(usual.contains(&d.shader.0) || rare.list.contains(&d.shader), "Rare が {:?} を数えていない ({:?}): {frames:?}", d.shader, rare.list);
        assert!(Shader::all().contains(&d.shader), "Shader::all に {:?} がない", d.shader);
    }
}

/// 描画の命令。同じ描画先に続く命令は 1 つの描画のまとまり（render pass）にする
struct Op {
    target: u64,
    view: wgpu::TextureView,
    size: (u32, u32),
    /// 描く前に透明で塗りつぶす（まとまりの始まりになる）
    clear: bool,
    draw: Option<Draw>,
}

struct Draw {
    shader: Shader,
    bind: wgpu::BindGroup,
    /// 色補正のトーンカーブと LUT の表（`fs_grade` の group 2）
    grade: Option<wgpu::BindGroup>,
    uni: u32,
    scissor: Option<[u32; 4]>,
}

/// 1 段（一番上のタイムライン、またはグループの中）の作業用の画像
struct Level {
    /// 作業の画像の大きさ（分けないなら段の大きさ。帯に分けた合成では、今までに要った範囲の大きさ）
    w: u32,
    h: u32,
    /// 今の作業の画像が、段の全体のどこか
    win: Win,
    /// 帯に分けた合成: このフレームで要った大きさ（大きすぎる画像を持ち続けないため）
    peak: (u32, u32),
    /// 素材を画面に収める枠（`compose::fit_scale`）
    fit: (f64, f64),
    canvas: Arc<Target>,
    track: Option<Arc<Target>>,
    matte: Option<Arc<Target>>,
    /// ガラスが割れるトランジションの割れる前の絵
    shard: Option<Arc<Target>>,
    /// 色補正を掛けるレイヤーを描く画像
    grade: Option<Arc<Target>>,
    /// 映像のエフェクトの作業用の画像（プログラムの画像の番号ごと）
    fx: Vec<Arc<Target>>,
    /// 合成モードで重ねた結果（描いたらキャンバスと入れ替える）
    blend: Option<Arc<Target>>,
    /// 飾りのあるトランジションの、窓で切り分ける前の映像（ふつうは 1 枚。頭と末尾の両方に掛かるときだけ 2 枚）
    part: Vec<Arc<Target>>,
    /// 窓の画像と、描いてあるもの（種類・進み具合のビット・場面を動かす画面。段を合成し始めるときに空にする）
    mask: Option<Arc<Target>>,
    mask_key: Option<(lemonteavideo_core::TransitionKind, u32, crate::wide::Area)>,
}

/// 今合成している段の範囲: 作業の画像が段の全体（`w` x `h`）のどこか。分けないなら全体
#[derive(Clone, Copy, Default)]
struct Geo {
    win: Win,
    w: u32,
    h: u32,
}

/// 置いて描く画像: `t` は全体（`size`）のうち `org` からの一部のことがある（帯に分けた合成）
struct Img<'a> {
    t: &'a Target,
    org: (u32, u32),
    size: (u32, u32),
    /// 画像の左上の、`t` の中の位置（両目の絵が並んだ画像の、右目の分だけを描くとき。`crate::eyes`）
    at: (u32, u32),
}

impl<'a> Img<'a> {
    fn whole(t: &'a Target) -> Img<'a> {
        Img { t, org: (0, 0), size: (t.w, t.h), at: (0, 0) }
    }
}

/// 使い回しの画像を、使わなくなってから持っておくフレームの数と、合計の大きさの目安（帯に分けない合成。`State::live_sheet`）
const SCRATCH_KEEP: u64 = 30;
const SCRATCH_BYTES: u64 = 384 << 20;

/// 画像（番号・幅・高さ）を、左から順に並べて何枚かにまとめる。返すのは、1 枚ごとの大きさと、画像ごとの位置
#[allow(clippy::type_complexity)]
fn shelves(list: &[(usize, u32, u32)], max: u32) -> Vec<((u32, u32), Vec<(usize, (u32, u32))>)> {
    let area: u64 = list.iter().map(|i| i.1 as u64 * i.2 as u64).sum();
    let width = list.iter().map(|i| i.1).max().unwrap_or(0).max(if area > 1 << 20 { 2048 } else { 1024 }).min(max);
    let mut out: Vec<((u32, u32), Vec<(usize, (u32, u32))>)> = Vec::new();
    // 今の棚の、次に置く位置と、いちばん高いもの
    let (mut x, mut y, mut tall) = (0, 0, 0);
    for &(n, w, h) in list {
        if x + w > width {
            (x, y, tall) = (0, y + tall, 0);
        }
        if out.is_empty() || y + h > max {
            out.push(((0, 0), Vec::new()));
            (x, y, tall) = (0, 0, 0);
        }
        let (size, at) = out.last_mut().unwrap();
        at.push((n, (x, y)));
        *size = (size.0.max(x + w), size.1.max(y + h));
        (x, tall) = (x + w, tall.max(h));
    }
    out
}

/// 使い回す画像（`State::scratch`）。同じ帯（分けないなら、同じフレーム）の中では 1 回しか使わない
struct Scratch {
    tex: wgpu::Texture,
    target: Arc<Target>,
    format: wgpu::TextureFormat,
    /// 最後に使った帯の通し番号と、フレームの番号
    last: u64,
    seen: u64,
}

impl Scratch {
    fn area(&self) -> u64 {
        self.target.w as u64 * self.target.h as u64
    }

    fn bytes(&self) -> u64 {
        self.area() * self.format.block_copy_size(None).unwrap_or(16) as u64
    }
}

/// `State::video_window` の素材: デコーダーのフレーム（本体のメモリ）か、GPU の上の範囲ごとの画像
enum WinSrc<'a> {
    Frame(&'a lemonteavideo_media::video::Frame),
    Parts(&'a crate::compose::Parts),
}

/// 帯に分けた合成の設定（`GpuCompositor::new_banded`）
#[derive(Clone, Copy)]
struct Bands {
    /// 帯の 1 辺（偶数）
    side: u32,
}

/// 帯の 1 辺（ふつう）。GPU のエンコーダーのタイルの上限と同じ
pub const BAND_SIDE: u32 = 8192;

/// GPU に置いておく静止画の合計の上限（バイト。1 画素 8 バイトで数える）
const STILL_CACHE_BYTES: u64 = 2 << 30;

/// 動画のカーソルごとの GPU の画像（送った面と、変換した結果）
struct VideoTex {
    fmt: OutFormat,
    w: u32,
    h: u32,
    planes: Vec<wgpu::Texture>,
    conv: Arc<Target>,
    pts: f64,
    /// 拡大した結果（画面に収まる大きさ）と、どのフレーム（pts）を拡大したか
    scaled: Option<(Arc<Target>, f64)>,
}

/// パイプラインを、どれだけ急いで作るか（`Pipes::make`）。大きいほど先に作り、スレッドの優先度も上げる。CPU の少ない PC では、デコードと
/// CPU での合成に CPU を取られて、作るのに何倍もかかっていた（UHD 630 で 1 本 0.5 → 3 秒）
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    /// いつか使うかもしれない（作り置き）
    Later,
    /// 再生していく先の、数秒のうちに要る
    Soon,
    /// 今の絵に要る
    Now,
}

impl Need {
    fn priority(self) -> lemonteavideo_media::cpu::Priority {
        use lemonteavideo_media::cpu::Priority;
        match self {
            Need::Later => Priority::Low,
            Need::Soon => Priority::Normal,
            Need::Now => Priority::High,
        }
    }
}

/// 裏のスレッドで作るパイプライン（`Pipes::make`）
#[derive(Default)]
struct Queue {
    /// これから作るもの（頼まれた順）
    left: Vec<(Shader, Need)>,
    /// もう取ったもの（`Shader::slot`）
    taken: std::collections::HashSet<usize>,
    /// 今作っているものと、作っているスレッド
    busy: Vec<(Shader, Need, u32)>,
    threads: usize,
}

/// 装置ごと（合成の途中の画像の形式ごと）に 1 回作るもの。`Gpu` に置いて、同じ装置の合成器で共有する。
/// シェーダー（パイプライン）は初めて使うときに作る。全部を先に作ると、プレビューの最初の 1 枚がその分待たされるため。残りは裏のスレッドで
/// 作っておく（`make`。`GpuCompositor::warm_up`・`lacks_pipes`）
struct Pipes {
    /// `Shader::slot` ごと（`OnceLock` なので、裏で作っている途中のものを使うときはでき上がりを待つ。2 回作らない）
    pipes: Box<[std::sync::OnceLock<wgpu::RenderPipeline>]>,
    /// WGSL。`Shader::code` ごと（`module`）
    modules: Box<[std::sync::OnceLock<wgpu::ShaderModule>]>,
    layout: wgpu::PipelineLayout,
    grade_pl: wgpu::PipelineLayout,
    /// 裏で作るもの（`make`）
    queue: std::sync::Mutex<Queue>,
    tex_layout: wgpu::BindGroupLayout,
    uni_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    dummy: wgpu::TextureView,
    /// 合成の途中の画像の形式
    float: wgpu::TextureFormat,
    /// 色補正のプログラム（core の `grade::Program` の f32 の並び）の形と、プログラムのないときの中身
    grade_layout: wgpu::BindGroupLayout,
    grade_empty: wgpu::BindGroup,
}

impl Pipes {
    /// `float`: 合成の途中の画像の形式（Rgba16Float / Rgba32Float）
    fn new(dev: &wgpu::Device, float: wgpu::TextureFormat) -> Pipes {
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { multisampled: false, sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2 },
            count: None,
        };
        let tex_layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compose tex"),
            entries: &[tex_entry(0), tex_entry(1), tex_entry(2), wgpu::BindGroupLayoutEntry { binding: 3, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None }],
        });
        let uni_layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compose uni"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: std::num::NonZeroU64::new(UNI_SIZE as u64) },
                count: None,
            }],
        });
        let layout = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("compose"), bind_group_layouts: &[Some(&uni_layout), Some(&tex_layout)], immediate_size: 0 });
        // 色補正（fs_grade）だけ、グレードのプログラム（f32 の並び）を group 2 に
        let storage = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let grade_layout = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some("compose grade program"), entries: &[storage(0)] });
        let grade_pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("compose grade"), bind_group_layouts: &[Some(&uni_layout), Some(&tex_layout), Some(&grade_layout)], immediate_size: 0 });
        let e0 = dev.create_buffer(&wgpu::BufferDescriptor { label: Some("compose grade empty"), size: (lemonteavideo_core::grade::HEADER * 4) as u64, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        let grade_empty = dev.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("compose grade empty"), layout: &grade_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: e0.as_entire_binding() }] });
        let sampler = dev.create_sampler(&wgpu::SamplerDescriptor { label: Some("compose chroma"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let dummy = dev
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("compose dummy"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        Pipes { pipes: (0..Shader::SLOTS).map(|_| std::sync::OnceLock::new()).collect(), modules: (0..Shader::SLOTS).map(|_| std::sync::OnceLock::new()).collect(), layout, grade_pl, queue: Default::default(), tex_layout, uni_layout, sampler, dummy, float, grade_layout, grade_empty }
    }

    /// 装置 `gpu` の、合成の途中の画像の形式 `float` のもの（なければ作って置く）
    fn shared(gpu: &Gpu, float: wgpu::TextureFormat) -> Arc<Pipes> {
        let mut all = gpu.pipes.0.lock().unwrap();
        if let Some(p) = all.iter().find(|p| p.float == float) {
            return p.clone();
        }
        let p = Arc::new(Pipes::new(&gpu.device, float));
        all.push(p.clone());
        p
    }

    /// `s` のパイプライン（初めてなら作る）
    fn get(&self, dev: &wgpu::Device, s: Shader) -> &wgpu::RenderPipeline {
        self.pipes[s.slot()].get_or_init(|| {
            let _t = PipeTime::start(s);
            let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
            let over = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
            let f16 = self.float;
            let (entry, format, blend) = match s.0 {
                Pipe::Convert => ("fs_convert", f16, None),
                Pipe::ConvertWin => ("fs_convert_win", f16, None),
                Pipe::DrawAdd => ("fs_draw", f16, Some(add)),
                Pipe::DrawOver => ("fs_draw", f16, Some(over)),
                Pipe::Track => ("fs_track", f16, Some(over)),
                Pipe::Out => ("fs_out", wgpu::TextureFormat::Rgba8Unorm, None),
                Pipe::Scale => ("fs_scale", f16, None),
                Pipe::Y => ("fs_y", wgpu::TextureFormat::R8Unorm, None),
                Pipe::Uv => ("fs_uv", wgpu::TextureFormat::Rg8Unorm, None),
                Pipe::Shard => ("fs_shard", f16, Some(over)),
                Pipe::GradeAdd => ("fs_grade", f16, Some(add)),
                Pipe::GradeOver => ("fs_grade", f16, Some(over)),
                Pipe::GradeCopy => ("fs_grade", f16, None),
                Pipe::Y16 => ("fs_y16", wgpu::TextureFormat::R16Uint, None),
                Pipe::Uv16 => ("fs_uv16", wgpu::TextureFormat::Rg16Uint, None),
                Pipe::Fx => ("fs_fx", f16, None),
                Pipe::FxBlur => ("fs_fxblur", f16, None),
                Pipe::FxLine => ("fs_fxline", f16, None),
                Pipe::Blend => ("fs_blend", f16, None),
                Pipe::FxColor => ("fs_fxcolor", f16, None),
                Pipe::OutSmall => ("fs_out_small", wgpu::TextureFormat::Rgba8Unorm, None),
                Pipe::Vr => ("fs_vr", f16, Some(over)),
                Pipe::SphereAdd => ("fs_sphere", f16, Some(add)),
                Pipe::SphereOver => ("fs_sphere", f16, Some(over)),
                Pipe::Decor => ("fs_decor", f16, Some(over)),
                Pipe::Fruit => ("fs_fruit", f16, Some(over)),
                Pipe::FieldMask => ("fs_field_mask", f16, None),
                Pipe::Window => ("fs_window", f16, Some(over)),
                Pipe::FieldLight => ("fs_field_light", f16, Some(over)),
                Pipe::RevealAdd => ("fs_reveal", f16, Some(add)),
                Pipe::RevealOver => ("fs_reveal", f16, Some(over)),
                Pipe::Stage => ("fs_stage", f16, Some(over)),
                Pipe::Part => ("fs_part", f16, Some(over)),
                Pipe::MixAdd => ("fs_mix", f16, Some(add)),
                Pipe::MixOver => ("fs_mix", f16, Some(over)),
                Pipe::Unmix => ("fs_unmix", f16, None),
                Pipe::Alpha => ("fs_a", wgpu::TextureFormat::R8Unorm, None),
                Pipe::Alpha16 => ("fs_a16", wgpu::TextureFormat::R16Uint, None),
            };
            let module = self.module(dev, s, entry);
            dev.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(if matches!(entry, "fs_grade" | "fs_shard") { &self.grade_pl } else { &self.layout }),
                vertex: wgpu::VertexState { module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend: blend.map(|b| wgpu::BlendState { color: b, alpha: b }), write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// `s` の WGSL（入り口は `entry`）。重ね方だけが違うものは同じものを使う。初めてなら作る
    fn module(&self, dev: &wgpu::Device, s: Shader, entry: &str) -> &wgpu::ShaderModule {
        self.modules[s.code()].get_or_init(|| {
            let src = crate::wgsl::Source::get().pick(entry, s.1 as u32);
            dev.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(entry), source: wgpu::ShaderSource::Wgsl(src.into()) })
        })
    }

    fn ready(&self, s: Shader) -> bool {
        self.pipes[s.slot()].get().is_some()
    }

    /// `want` のうち、まだ作っていないものを、裏のスレッドで並べて作る（待たない。何度呼んでもよい。急ぐものほど先）。
    /// 作り終える前に使うときは、そのパイプラインのでき上がりを待つ
    fn make(self: &Arc<Self>, dev: &wgpu::Device, want: impl Iterator<Item = Shader>, need: Need) {
        let new = {
            let mut q = self.queue.lock().unwrap();
            for p in want {
                if self.ready(p) {
                    continue;
                }
                // 作っている途中なら（同じシェーダーの、重ね方の違うものでも）、そのスレッドを急がせる
                if let Some(b) = q.busy.iter_mut().find(|b| b.0.code() == p.code() && b.1 < need) {
                    b.1 = need;
                    lemonteavideo_media::cpu::set_priority(b.2, need.priority());
                }
                if q.taken.contains(&p.slot()) {
                    continue;
                }
                match q.left.iter_mut().find(|x| x.0 == p) {
                    Some(x) => x.1 = x.1.max(need),
                    None => q.left.push((p, need)),
                }
            }
            // 1 本が何秒もかかる GPU があるので、並べて作る（プレビューと画面の分は空けておく）
            let most = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
            let new = most.saturating_sub(q.threads).min(q.left.len());
            q.threads += new;
            new
        };
        for _ in 0..new {
            let (p, dev) = (self.clone(), dev.clone());
            let r = std::thread::Builder::new().name("compose pipelines".into()).spawn(move || {
                lemonteavideo_media::cpu::place_thread(lemonteavideo_media::cpu::Work::Background);
                // 作れなかったものは、使うときの描画のエラーとして合成の側で受ける（GPU の失敗として CPU に切り替わる）
                let scope = dev.push_error_scope(wgpu::ErrorFilter::Validation);
                let mut done = None;
                while let Some(pipe) = p.next(done) {
                    p.get(&dev, pipe);
                    done = Some(pipe);
                }
                if let Some(e) = pollster::block_on(scope.pop()) {
                    eprintln!("合成のパイプラインの作り置きに失敗: {e}");
                }
            });
            if r.is_err() {
                self.queue.lock().unwrap().threads -= 1;
            }
        }
    }

    /// 次に作るもの（`done` = 作り終えたもの）。なければ、このスレッドは終わり
    fn next(&self, done: Option<Shader>) -> Option<Shader> {
        let me = lemonteavideo_media::cpu::this_thread();
        let mut q = self.queue.lock().unwrap();
        q.busy.retain(|b| Some(b.0) != done);
        loop {
            if q.left.is_empty() {
                q.threads -= 1;
                return None;
            }
            // 急ぐものから、頼まれた順に。ほかのスレッドが作っている途中のシェーダーを使うものは、できるのを待つ
            let free = |p: Shader| q.busy.iter().all(|b| b.0.code() != p.code());
            let next = q.left.iter().enumerate().filter(|(_, x)| free(x.0)).max_by_key(|(i, x)| (x.1, std::cmp::Reverse(*i))).map(|(i, _)| i);
            if let Some(i) = next {
                let (p, need) = q.left.remove(i);
                q.taken.insert(p.slot());
                q.busy.push((p, need, me));
                lemonteavideo_media::cpu::set_priority(me, need.priority());
                return Some(p);
            }
            drop(q);
            std::thread::sleep(std::time::Duration::from_millis(2));
            q = self.queue.lock().unwrap();
        }
    }
}

/// シェーダーを作る速さを測る（`examples/pipe_bench`）: 1 つずつ作った時間（ミリ秒）と、プレビューと同じく並べて全部作った時間（秒）
#[doc(hidden)]
pub fn bench_shaders(g: &Gpu) -> (Vec<(String, f64)>, f64) {
    let make = || Arc::new(Pipes::new(&g.device, wgpu::TextureFormat::Rgba16Float));
    let one = make();
    let each = Shader::all().iter().map(|s| {
        let t = std::time::Instant::now();
        one.get(&g.device, *s);
        (s.to_string(), t.elapsed().as_secs_f64() * 1000.0)
    });
    let each = each.collect();
    let all = make();
    let t = std::time::Instant::now();
    all.make(&g.device, Shader::all().iter().copied(), Need::Now);
    while !Shader::all().iter().all(|s| all.ready(*s)) {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    (each, t.elapsed().as_secs_f64())
}

/// パイプラインを作るのにかかった時間。環境変数 `LEMONTEAVIDEO_DEBUG_PIPES` があれば、1 つずつ書く。`LEMONTEAVIDEO_PIPE_SLOW=n` なら、
/// CPU を n 倍使わせる（作るのが遅い PC の代わりの、確かめ用）
struct PipeTime(Shader, std::time::Instant, Option<std::time::Duration>);

impl PipeTime {
    fn start(s: Shader) -> PipeTime {
        PipeTime(s, std::time::Instant::now(), lemonteavideo_media::cpu::thread_cpu_time())
    }
}

impl Drop for PipeTime {
    fn drop(&mut self) {
        use lemonteavideo_media::cpu::thread_cpu_time as now;
        let env = |k: &str| std::env::var(k).ok().and_then(|v| v.trim().parse::<u32>().ok());
        if let (Some(n), Some(from), Some(to)) = (env("LEMONTEAVIDEO_PIPE_SLOW"), self.2, now()) {
            while now().is_some_and(|t| t < from + (to - from) * n) {
                std::hint::spin_loop();
            }
        }
        if env("LEMONTEAVIDEO_DEBUG_PIPES").is_some() {
            eprintln!("[シェーダー] {} {:.0} ms", self.0, self.1.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

/// 1 回の submit にまとめる仕事の量の目安（描く画素の数の合計）。1 フレームの命令がこれより多ければ、分けて GPU に出す
/// （1 つの描画がこれより大きければ、横の帯に分ける。`split_ops`）。
///
/// Windows は、GPU の 1 回の仕事が約 2 秒を超えると止まったとみなして装置をリセットする（TDR）。内蔵 GPU（UHD 630）で
/// 8K に色補正とエフェクトを重ねると 1 フレーム（描く画素は 2〜3 億）に 3 秒近くかかり、画面と同じ装置を失ってアプリごと
/// 落ちていた。この量なら、その GPU でも 1 回は 0.5 秒もかからない見込み（重さは描画の種類で違うので、余裕を見ておく）
const SUBMIT_PIXELS: u64 = 16 << 20;

/// 確認用: 環境変数 `LEMONTEAVIDEO_GPU_SPLIT` で、1 回の submit にまとめる量を変える（100 万画素の単位。0 なら分けない）
fn submit_pixels() -> u64 {
    match std::env::var("LEMONTEAVIDEO_GPU_SPLIT").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(0) => u64::MAX,
        Some(n) => n << 20,
        None => SUBMIT_PIXELS,
    }
}

/// 1 つの描き先にまとめて描く分（描き先は `ops[op]` のもの）と、その描画（`ops` の番号と範囲 x, y, w, h）
struct PassPart {
    op: usize,
    clear: bool,
    draws: Vec<(usize, [u32; 4])>,
}

/// 描く範囲が重ならない命令どうしは、順を入れ替えても、どの画素も同じ順に重なるので、結果は 1 ビットも変わらない。飾りの粒のように、
/// 小さなものをたくさん描くときに、同じシェーダーのものを続けて描けるように並べ替える（シェーダーの切り替えは、描くことそのものより重い）
fn gather(ops: Vec<Op>) -> Vec<Op> {
    let same = |a: &Op, b: &Op| matches!((&a.draw, &b.draw), (Some(x), Some(y)) if x.shader == y.shader && x.bind == y.bind && x.grade == y.grade);
    gather_by(ops, same, |o| Some((o.target, o.draw.as_ref()?.scissor?)).filter(|_| !o.clear))
}

/// `gather` の並べ替え。`same`: 続けて描きたいものか、`place`: 描き先と範囲（None なら、前後のものと入れ替えない）
fn gather_by<T>(ops: Vec<T>, same: impl Fn(&T, &T) -> bool, place: impl Fn(&T) -> Option<(u64, [u32; 4])>) -> Vec<T> {
    /// さかのぼって探す、まとまりの数
    const BACK: usize = 48;
    let hits = |a: [u32; 4], b: [u32; 4]| a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
    let mut out: Vec<T> = Vec::with_capacity(ops.len());
    // 今の描き先と、続けて描くもののまとまり（描く範囲と一緒に）
    let (mut now, mut sets): (_, Vec<Vec<(T, [u32; 4])>>) = (None, Vec::new());
    for op in ops {
        let at = place(&op);
        if at.map(|a| a.0) != now {
            out.extend(sets.drain(..).flatten().map(|(o, _)| o));
            now = at.map(|a| a.0);
        }
        let Some((_, area)) = at else {
            out.push(op);
            continue;
        };
        // 後ろから、同じまとまりを探す。間に、重なるものがあったら、それより前には入れない
        let mut to = None;
        for (i, s) in sets.iter().enumerate().rev().take(BACK) {
            if same(&s[0].0, &op) {
                to = Some(i);
                break;
            }
            if s.iter().any(|(_, a)| hits(*a, area)) {
                break;
            }
        }
        match to {
            Some(i) => sets[i].push((op, area)),
            None => sets.push(vec![(op, area)]),
        }
    }
    out.extend(sets.into_iter().flatten().map(|(o, _)| o));
    out
}

/// 命令を、描く画素の数が `limit` まで（帯は 1 行より細くしない）の submit に分ける。描く順と範囲の合計は変わらない（どの画素も、同じ命令に
/// ちょうど 1 回ずつ描かれる）ので、分けても結果は同じ
fn split_ops(ops: &[Op], limit: u64) -> Vec<Vec<PassPart>> {
    let (mut out, mut cur, mut work) = (Vec::new(), Vec::new(), 0u64);
    let mut i = 0;
    while i < ops.len() {
        let mut part = PassPart { op: i, clear: ops[i].clear, draws: Vec::new() };
        let mut j = i;
        while j < ops.len() && ops[j].target == ops[i].target && (j == i || !ops[j].clear) {
            if let Some(d) = &ops[j].draw {
                let [x, y, w, h] = d.scissor.unwrap_or([0, 0, ops[j].size.0.max(1), ops[j].size.1.max(1)]);
                let n = ((w as u64 * h as u64).div_ceil(limit) as u32).clamp(1, h.max(1));
                for k in 0..n {
                    let (a, b) = ((h as u64 * k as u64 / n as u64) as u32, (h as u64 * (k as u64 + 1) / n as u64) as u32);
                    if work > 0 && work + w as u64 * (b - a) as u64 > limit {
                        let next = PassPart { op: i, clear: false, draws: Vec::new() };
                        let p = std::mem::replace(&mut part, next);
                        if p.clear || !p.draws.is_empty() {
                            cur.push(p);
                        }
                        out.push(std::mem::take(&mut cur));
                        work = 0;
                    }
                    part.draws.push((j, [x, y + a, w, b - a]));
                    work += w as u64 * (b - a) as u64;
                }
            }
            j += 1;
        }
        if part.clear || !part.draws.is_empty() {
            cur.push(part);
        }
        i = j;
    }
    out.push(cur);
    out
}

/// GPU の状態（素材の読み込み `Sources` と分けて持つ。デコードしたフレームを借りたまま送れるように）
struct State {
    gpu: Gpu,
    p: Arc<Pipes>,
    /// 送った色補正のプログラム（プログラムの id → 並び）
    grade_cache: HashMap<u64, wgpu::BindGroup>,
    next_id: u64,
    levels: Vec<Level>,
    videos: HashMap<(String, usize), VideoTex>,
    /// 静止画のテクスチャと、最後に使ったフレーム（`frame`）
    stills: HashMap<String, (Arc<Target>, u64)>,
    /// 合成したフレームの番号（`stills` の片付け用）
    frame: u64,
    texts: HashMap<String, Arc<Target>>,
    /// 色送りの途中の文字のテクスチャ（進みが止まっているあいだは使い回す。少しだけ覚える）
    live_texts: HashMap<String, Arc<Target>>,
    /// アニメーションの描いた絵（`Sources::animation`）: テクスチャ・置き方・最後に使ったフレーム
    pictures: HashMap<String, (Arc<Target>, Placement, u64)>,
    ops: Vec<Op>,
    uniforms: Vec<u8>,
    ubuf: Option<(wgpu::Buffer, usize, wgpu::BindGroup)>,
    matrix: Matrix,
    /// 色補正の表示だけの設定（プレビューのバイパス・キーの表示・分割表示）
    view: lemonteavideo_core::grade::GradeView,
    /// このフレームで読んだ共有の画像（submit したら、その submit が終わるまで貸し直さないように印を付ける）
    shared_used: Vec<Arc<dyn lemonteavideo_media::gpu_share::SharedImage>>,
    /// 統計: 共有の画像（GPU の上で組んだタイル）を読んだ数
    shared_frames: u64,
    /// 今合成している段の範囲
    geo: Geo,
    /// 帯に分けた合成か
    banded: bool,
    /// GPU の画像の 1 辺の上限（試験では小さくする）
    max: u32,
    /// 帯に分けた合成: 帯ごとに使い回す画像と、帯の通し番号
    scratch: Vec<Scratch>,
    serial: u64,
    /// 帯に分けた合成: このフレームの中の帯で使い回す画像（毎フレーム変わる、プラグインのエフェクトの結果）
    frame_tex: HashMap<String, Arc<Target>>,
    /// 1 回の submit にまとめる仕事の量（`SUBMIT_PIXELS`。試験では小さくする）と、これまでに出した submit の数
    split: u64,
    submits: u64,
    /// 統計: 描いた命令の数と、そのうちシェーダーを切り替えた数
    draws: [u64; 2],
    /// 画像を読まない描画の画像の組（`op_bare`）
    bare: Option<wgpu::BindGroup>,
    /// 最後に描いた画像の組（同じ画像を続けて描くときに、作り直さない）
    last_bind: Option<([wgpu::TextureView; 3], wgpu::BindGroup)>,
}

pub struct GpuCompositor {
    pub w: u32,
    pub h: u32,
    unit: f64,
    /// 素材を画面に収める枠（`with_seq_height`）
    fit: (f64, f64),
    pub(crate) src: Sources,
    st: State,
    /// 読み戻し用の出力（`render_rgba`）
    out: Option<OutImage>,
    /// 書き出し用の出力（Y と色差の画像と、読み戻しの入れ物）
    yuv_out: Option<YuvOut>,
    /// 帯に分けた合成（出力が GPU の画像 1 枚の上限を超えるとき）
    bands: Option<Bands>,
    /// 帯に分けた合成: 帯の大きさごとの `yuv_out`
    band_out: Vec<YuvOut>,
    /// 書き出し（タイルごとの NVENC）用の、合成した YUV を CUDA に渡す画像（`render_shared`）
    #[cfg(windows)]
    shared_out: Option<Arc<crate::share::Image>>,
    /// 帯に分けた合成: タイルの大きさごとの `shared_out`（`render_tiles`）
    #[cfg(windows)]
    band_shared: Vec<Arc<crate::share::Image>>,
    /// 素材 → 範囲に分けて読んだものが、出力と大きさ・形式の違うものか（`fast_shared`）
    parts_unfit: HashMap<String, bool>,
    /// マルチカメラのタイルへ渡すために、変換した素材を読み戻す RGBA8 の画像（大きさごと。`Sources::gpu_taps`）
    tap_out: Vec<OutImage>,
    /// 書き出しの色差の間引き
    chroma: lemonteavideo_core::Chroma,
    /// 書き出しで、透過の面も出す（None なら黒の上に合成したものだけ）と、そのための、色を透過を掛ける前に戻した画像
    alpha: Option<AlphaOut>,
    unmixed: Option<Arc<Target>>,
    /// 色拡張（途中の画像が Rgba32Float）
    extended: bool,
    /// `src.epoch` を見た値（素材の処理が変わって `Sources` が読んだものを捨てたら、送ったテクスチャも捨てる）
    src_epoch: u64,
    /// 計測（秒）: デコード（GPU へ送るまで） / 合成の命令を作って送る（デコードを含む） / GPU の完了を待つ / YUV を読み戻して並べる
    pub prof: [f64; 4],
    /// 統計（書き出し）: 高速経路を通ったフレーム数 / 合成したフレーム数
    pub fast_frames: u64,
    pub composed_frames: u64,
}

/// 書き出しの読み戻しの入れ物の数。合成が写している 1 つのほかは、書き込みのスレッドが読み戻している間（`PendingYuv`）。
/// 合成と読み戻しを重ねる（16K の 8 ビットで 1 枚 302 MB）
const READBACK_RING: usize = 3;

/// 読み戻しの入れ物の中の並び（Y の面のあとに色差の面。行は `COPY_BYTES_PER_ROW_ALIGNMENT` にそろえてある）
#[derive(Clone, Copy, Debug)]
struct YuvLayout {
    w: u32,
    h: u32,
    cw: u32,
    ch: u32,
    /// 1 つの値のバイト数（8 ビットは 1、10 ビットは 2）
    b: u32,
    y_pad: u32,
    uv_pad: u32,
    /// 10 ビットの値を右へずらすビット数（P010 の 16 ビットの上位 10 ビットなら 6。合成した出力は 0）
    shift: u32,
    /// 色差の面のあとに、透過の面（Y と同じ大きさ・行の余白）があるか
    alpha: bool,
}

impl YuvLayout {
    fn bytes(&self) -> u64 {
        self.y_pad as u64 * self.h as u64 * if self.alpha { 2 } else { 1 } + self.uv_pad as u64 * self.ch as u64
    }
}

/// 書き出し用の出力: Y（R8、10 ビットは R16Uint）と色差（Rg8 / Rg16Uint。4:2:0 なら縦横半分、4:2:2 なら横だけ半分）と、両方を読み戻す入れ物
struct YuvOut {
    w: u32,
    h: u32,
    /// 1 つの値のバイト数（8 ビットは 1、10 ビットは 2）
    b: u32,
    cw: u32,
    ch: u32,
    y: wgpu::Texture,
    uv: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_view: wgpu::TextureView,
    /// 透過の面（出すときだけ。Y と同じ形）
    a: Option<(wgpu::Texture, wgpu::TextureView)>,
    y_pad: u32,
    uv_pad: u32,
    /// 空いている読み戻しの入れ物と、作った数（`READBACK_RING` まで）。使い終わった入れ物は `back` から返ってくる
    spare: Vec<wgpu::Buffer>,
    made: usize,
    back_tx: std::sync::mpsc::Sender<wgpu::Buffer>,
    back_rx: std::sync::mpsc::Receiver<wgpu::Buffer>,
}

impl YuvOut {
    /// `div`: 色差の間引き（横, 縦）。`alpha`: 透過の面も
    fn new(gpu: &Gpu, w: u32, h: u32, div: (usize, usize), deep: bool, alpha: bool) -> YuvOut {
        let (cw, ch) = (w / div.0 as u32, h / div.1 as u32);
        let tex = |w: u32, h: u32, format| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("compose yuv"),
                size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let b = if deep { 2 } else { 1 };
        let (y, uv) = if deep {
            (tex(w, h, wgpu::TextureFormat::R16Uint), tex(cw, ch, wgpu::TextureFormat::Rg16Uint))
        } else {
            (tex(w, h, wgpu::TextureFormat::R8Unorm), tex(cw, ch, wgpu::TextureFormat::Rg8Unorm))
        };
        let a = alpha.then(|| {
            let t = tex(w, h, y.format());
            let v = t.create_view(&Default::default());
            (t, v)
        });
        let al = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let (y_pad, uv_pad) = ((w * b).div_ceil(al) * al, (cw * 2 * b).div_ceil(al) * al);
        let (back_tx, back_rx) = std::sync::mpsc::channel();
        YuvOut { w, h, b, cw, ch, y_view: y.create_view(&Default::default()), uv_view: uv.create_view(&Default::default()), y, uv, a, y_pad, uv_pad, spare: Vec::new(), made: 0, back_tx, back_rx }
    }

    fn layout(&self, shift: u32) -> YuvLayout {
        YuvLayout { w: self.w, h: self.h, cw: self.cw, ch: self.ch, b: self.b, y_pad: self.y_pad, uv_pad: self.uv_pad, shift, alpha: self.a.is_some() }
    }

    /// 空いている読み戻しの入れ物（全部が読み戻しの途中なら、1 つ返ってくるまで待つ）
    fn take_buffer(&mut self, device: &wgpu::Device) -> Result<wgpu::Buffer> {
        while let Ok(b) = self.back_rx.try_recv() {
            self.spare.push(b);
        }
        if let Some(b) = self.spare.pop() {
            return Ok(b);
        }
        if self.made < READBACK_RING {
            self.made += 1;
            let size = self.layout(0).bytes();
            return Ok(device.create_buffer(&wgpu::BufferDescriptor { label: Some("compose yuv readback"), size, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false }));
        }
        self.back_rx.recv_timeout(std::time::Duration::from_secs(120)).map_err(|_| fail(tr!("読み戻しのバッファが返ってきません").into()))
    }

    /// 描いて、読み戻しの入れ物 `buf` へ写す描き先
    fn dst(&self, buf: wgpu::Buffer) -> YuvDst {
        YuvDst { y: self.y_view.clone(), uv: self.uv_view.clone(), a: self.a.as_ref().map(|a| (a.0.clone(), a.1.clone())), size: (self.w, self.h), csize: (self.cw, self.ch), deep: self.b == 2, shift: 0, readback: Some((self.y.clone(), self.uv.clone(), self.y_pad, self.uv_pad, buf)) }
    }

    /// GPU の写しを積んだ入れ物 `buf`（submit `idx`）を、あとで読み戻すものにする
    fn pending(&self, device: &wgpu::Device, buf: wgpu::Buffer, idx: wgpu::SubmissionIndex, shift: u32) -> PendingYuv {
        PendingYuv { device: device.clone(), buf: Some(buf), idx, lay: self.layout(shift), back: self.back_tx.clone() }
    }
}

/// 書き出し（タイルごとの NVENC）の 1 フレーム（`GpuCompositor::render_shared`）
pub enum ExportFrame {
    /// CUDA と共有した画像（NV12 / P010 の並び）
    Shared(Arc<dyn lemonteavideo_media::gpu_share::SharedImage>),
    /// 本体のメモリの YUV（呼ぶ側の入れ物に書いた）
    Host,
}

/// `GpuCompositor::render_tiles` の結果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TilesOut {
    /// 全部のタイルを `push` に渡した
    Pushed,
    /// 全体を本体のメモリに書いた（`push` は呼んでいない）
    Host,
    /// CUDA と共有する画像を使えない（何もしていない）
    NoShare,
}

/// `GpuCompositor::frame` の描き先
enum Dst<'a> {
    /// プレビュー（RGBA8）
    Rgba(&'a OutImage),
    /// 書き出しの Y と色差（読み戻しの写しも積む）
    Yuv(&'a YuvDst),
    /// 帯に分けた合成: 出力の範囲 `rect` の大きさの描き先 `yuv` のうち、帯 `band`（全体の座標）だけを描く。
    /// `first` なら先に塗りつぶし、`last` なら読み戻しの写しを積む
    Band { yuv: &'a YuvDst, rect: Win, band: Win, first: bool, last: bool },
}

/// 帯に分けても GPU で合成できないフレームか（`bands::TooWide`。そのフレームだけ CPU で合成する）
pub fn is_too_wide(e: &anyhow::Error) -> bool {
    e.downcast_ref::<TooWide>().is_some()
}

/// planar の YUV の 1 フレームのバイト数
pub(crate) fn fmt_bytes(fmt: OutFormat, w: u32, h: u32) -> usize {
    let (dx, dy) = fmt.chroma_div();
    let (w, h) = (w as usize, h as usize);
    (w * h + 2 * (w / dx) * (h / dy)) * fmt.sample_bytes()
}

/// 書き出しの YUV の描き先（`GpuCompositor::frame`）
struct YuvDst {
    y: wgpu::TextureView,
    uv: wgpu::TextureView,
    /// 透過の面（`GpuCompositor::with_alpha` のときだけ）
    a: Option<(wgpu::Texture, wgpu::TextureView)>,
    size: (u32, u32),
    csize: (u32, u32),
    deep: bool,
    /// 10 ビットの値を左へずらすビット数（CUDA の NVENC に渡す P010 の並びなら 6、読み戻すなら 0）
    shift: u32,
    /// 描いたあと読み戻しの入れ物へ写す: Y と色差の画像、それぞれの行のバイト数、入れ物
    readback: Option<(wgpu::Texture, wgpu::Texture, u32, u32, wgpu::Buffer)>,
}

/// 書き出しの 1 フレームの、まだ読み戻していない YUV（GPU の写しは積んである）。`resolve` で本体のメモリに planar の YUV で並べる。
/// 別のスレッドで `resolve` すると、読み戻しと次のフレームの合成が重なる（`GpuCompositor::render_yuv_deferred`）。
/// 読み戻さずに捨てても、入れ物は合成器に返る
pub struct PendingYuv {
    device: wgpu::Device,
    buf: Option<wgpu::Buffer>,
    idx: wgpu::SubmissionIndex,
    lay: YuvLayout,
    back: std::sync::mpsc::Sender<wgpu::Buffer>,
}

impl PendingYuv {
    /// GPU の完了を待って読み戻し、`out` の後ろに planar の YUV で並べる
    pub fn resolve(mut self, out: &mut Vec<u8>) -> Result<()> {
        let buf = self.buf.take().unwrap();
        match read_back(&self.device, &buf, &self.idx, &self.lay, out) {
            Ok(()) => {
                let _ = self.back.send(buf);
                Ok(())
            }
            // 読み戻せなかった入れ物は使い回さない（写像の状態が分からないため）
            Err(e) => Err(e),
        }
    }
}

impl PendingYuv {
    /// GPU の完了を待って読み戻し、全体（`full`）の planar の YUV `out` の中の、左上が `at` の範囲に並べる（帯に分けた合成）
    fn resolve_into(mut self, out: &mut [u8], full: (u32, u32), at: (u32, u32)) -> Result<()> {
        let buf = self.buf.take().unwrap();
        map_read(&self.device, &buf, &self.idx, &self.lay, |data| unpack_yuv_at(data, &self.lay, out, full, at))?;
        let _ = self.back.send(buf);
        Ok(())
    }
}

impl Drop for PendingYuv {
    fn drop(&mut self) {
        if let Some(b) = self.buf.take() {
            let _ = self.back.send(b);
        }
    }
}

/// 読み戻しの入れ物 `buf`（submit `idx` の写しが済んだら読める）を、planar の YUV で `out` の後ろに並べる
fn read_back(device: &wgpu::Device, buf: &wgpu::Buffer, idx: &wgpu::SubmissionIndex, lay: &YuvLayout, out: &mut Vec<u8>) -> Result<()> {
    map_read(device, buf, idx, lay, |data| unpack_yuv(data, lay, out))
}

/// 読み戻しの入れ物 `buf` の中身を、GPU の写し（submit `idx`）が済んでから `f` に見せる
fn map_read(device: &wgpu::Device, buf: &wgpu::Buffer, idx: &wgpu::SubmissionIndex, lay: &YuvLayout, f: impl FnOnce(&[u8])) -> Result<()> {
    let slice = buf.slice(..lay.bytes());
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::Wait { submission_index: Some(idx.clone()), timeout: Some(std::time::Duration::from_secs(60)) }).map_err(|e| fail(tf!("GPU の待ち合わせに失敗: {e}")))?;
    // 写像の知らせは、ほかのスレッドの poll で来ることもある
    let mapped = loop {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(r) => break r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                device.poll(wgpu::PollType::Poll).map_err(|e| fail(tf!("GPU の待ち合わせに失敗: {e}")))?;
            }
            Err(_) => return Err(fail(tr!("読み戻せません").into())),
        }
    };
    mapped.map_err(|e| fail(tf!("読み戻せません: {e}")))?;
    {
        let data = slice.get_mapped_range().map_err(|e| fail(tf!("読み戻せません: {e}")))?;
        f(&data);
    }
    buf.unmap();
    Ok(())
}

/// 読み戻した Y・色差（行の余白あり、色差は U と V が交互）を、余白を除いて U の面と V の面に分けて `out` の後ろに並べる。
/// 16K は 1 枚 302 MB あるので、行ごとにスレッドで分ける
fn unpack_yuv(data: &[u8], lay: &YuvLayout, out: &mut Vec<u8>) {
    use rayon::prelude::*;
    let (wu, hu, cw, ch, b) = (lay.w as usize, lay.h as usize, lay.cw as usize, lay.ch as usize, lay.b as usize);
    let (y_pad, uv_pad, shift) = (lay.y_pad as usize, lay.uv_pad as usize, lay.shift);
    let (ylen, clen) = (wu * hu * b, cw * ch * b);
    let base = out.len();
    // 0 で埋めずに後ろへ伸ばす（16K で 1 枚 302 MB を 0 で埋めると、それだけで 1 枚 10 ms ほどかかる）。下で全部書く
    let all = ylen + 2 * clen + if lay.alpha { ylen } else { 0 };
    out.reserve(all);
    let dst = &mut out.spare_capacity_mut()[..all];
    // SAFETY: u8 は初期化していない値を書き込む前に読まない（下の写しが全部の位置を書く）。書いたあとで長さを伸ばす
    let dst: &mut [u8] = unsafe { &mut *(dst as *mut [std::mem::MaybeUninit<u8>] as *mut [u8]) };
    let (yd, rest) = dst.split_at_mut(ylen);
    let (ud, rest) = rest.split_at_mut(clen);
    let (vd, ad) = rest.split_at_mut(clen);
    if lay.alpha {
        ad.par_chunks_mut(wu * b).zip(data[y_pad * hu + uv_pad * ch..].par_chunks(y_pad)).for_each(|(d, r)| d.copy_from_slice(&r[..wu * b]));
    }
    // 16 ビットの値の行: 右へずらして写す（揃っていれば u16 のまま。ベクトル命令になる）
    let shift16 = |d: &mut [u8], r: &[u8]| {
        // SAFETY: u8 の並びを u16 として見るだけ（揃っていない端は下で 1 つずつ）
        let (dp, dm, ds) = unsafe { d.align_to_mut::<u16>() };
        let (rp, rm, rs) = unsafe { r.align_to::<u16>() };
        if dp.is_empty() && rp.is_empty() && ds.is_empty() && rs.is_empty() && dm.len() == rm.len() {
            for (d, s) in dm.iter_mut().zip(rm) {
                *d = u16::from_le(*s) >> shift;
            }
            if cfg!(target_endian = "big") {
                dm.iter_mut().for_each(|v| *v = v.to_le());
            }
        } else {
            for i in 0..d.len() / 2 {
                let v = (u16::from_le_bytes([r[2 * i], r[2 * i + 1]]) >> shift).to_le_bytes();
                d[2 * i] = v[0];
                d[2 * i + 1] = v[1];
            }
        }
    };
    yd.par_chunks_mut(wu * b).zip(data[..y_pad * hu].par_chunks(y_pad)).for_each(|(d, r)| {
        if b == 2 && shift > 0 {
            shift16(d, &r[..wu * 2]);
        } else {
            d.copy_from_slice(&r[..wu * b]);
        }
    });
    let uv = &data[y_pad * hu..];
    ud.par_chunks_mut(cw * b).zip(vd.par_chunks_mut(cw * b)).zip(uv.par_chunks(uv_pad)).for_each(|((u, v), r)| {
        if b == 1 {
            for i in 0..cw {
                u[i] = r[2 * i];
                v[i] = r[2 * i + 1];
            }
        } else {
            // Rg16Uint（P010 の UV も同じ並び）: 画素ごとに u, v の 16 ビットが並ぶ
            for i in 0..cw {
                let a = (u16::from_le_bytes([r[4 * i], r[4 * i + 1]]) >> shift).to_le_bytes();
                let c = (u16::from_le_bytes([r[4 * i + 2], r[4 * i + 3]]) >> shift).to_le_bytes();
                u[2 * i] = a[0];
                u[2 * i + 1] = a[1];
                v[2 * i] = c[0];
                v[2 * i + 1] = c[1];
            }
        }
    });
    // SAFETY: 上で base から all バイトを全部書いた
    unsafe { out.set_len(base + all) };
}

/// `unpack_yuv` の、全体（`full`）の planar の YUV `out` の中の、左上が `at`（色差の間引きの境目）の範囲に並べる形
fn unpack_yuv_at(data: &[u8], lay: &YuvLayout, out: &mut [u8], full: (u32, u32), at: (u32, u32)) {
    use rayon::prelude::*;
    let (w, h, cw, ch, b) = (lay.w as usize, lay.h as usize, lay.cw as usize, lay.ch as usize, lay.b as usize);
    let (dx, dy) = (w / cw.max(1), h / ch.max(1));
    let (fw, fh) = (full.0 as usize, full.1 as usize);
    let (fcw, fch) = (fw / dx, fh / dy);
    let (x, y) = (at.0 as usize, at.1 as usize);
    let (yp, rest) = out.split_at_mut(fw * fh * b);
    let (up, vp) = rest.split_at_mut(fcw * fch * b);
    let (y_pad, uv_pad) = (lay.y_pad as usize, lay.uv_pad as usize);
    yp[y * fw * b..(y + h) * fw * b].par_chunks_mut(fw * b).zip(data[..y_pad * h].par_chunks(y_pad)).for_each(|(d, r)| d[x * b..(x + w) * b].copy_from_slice(&r[..w * b]));
    let (cx, cy) = (x / dx, y / dy);
    let rows = cy * fcw * b..(cy + ch) * fcw * b;
    up[rows.clone()].par_chunks_mut(fcw * b).zip(vp[rows].par_chunks_mut(fcw * b)).zip(data[y_pad * h..].par_chunks(uv_pad)).for_each(|((u, v), r)| {
        let (u, v) = (&mut u[cx * b..(cx + cw) * b], &mut v[cx * b..(cx + cw) * b]);
        for ((u, v), p) in u.chunks_exact_mut(b).zip(v.chunks_exact_mut(b)).zip(r[..cw * 2 * b].chunks_exact(2 * b)) {
            u.copy_from_slice(&p[..b]);
            v.copy_from_slice(&p[b..]);
        }
    });
}

/// `img` を、長い辺が `max` に収まるまで整数分の 1 に縮める（区画の平均。アルファの重みを付ける）
fn shrink(img: &RgbaImage, max: u32) -> RgbaImage {
    let n = img.w.max(img.h).div_ceil(max.max(1)).max(1);
    let (w, h) = (img.w.div_ceil(n), img.h.div_ceil(n));
    let bytes = if img.deep { 8 } else { 4 };
    let get = |x: u32, y: u32| -> [f64; 4] {
        let i = (y as usize * img.w as usize + x as usize) * bytes;
        std::array::from_fn(|k| if img.deep { u16::from_le_bytes([img.data[i + k * 2], img.data[i + k * 2 + 1]]) as f64 } else { img.data[i + k] as f64 })
    };
    let mut data = Vec::with_capacity(w as usize * h as usize * bytes);
    for y in 0..h {
        for x in 0..w {
            let (mut c, mut a) = ([0.0f64; 3], 0.0f64);
            // 端の区画も同じ大きさで割る（外は透明。置く位置がずれないように）
            for sy in y * n..((y + 1) * n).min(img.h) {
                for sx in x * n..((x + 1) * n).min(img.w) {
                    let p = get(sx, sy);
                    a += p[3];
                    for k in 0..3 {
                        c[k] += p[k] * p[3];
                    }
                }
            }
            let px = [c[0], c[1], c[2]].map(|v| if a > 0.0 { v / a } else { 0.0 });
            for v in [px[0], px[1], px[2], a / (n as f64 * n as f64)] {
                if img.deep {
                    data.extend_from_slice(&(v.round() as u16).to_le_bytes());
                } else {
                    data.push(v.round() as u8);
                }
            }
        }
    }
    RgbaImage { w, h, data, deep: img.deep }
}

/// 縮めて送った画像（`upload_rgba`）を、元の画像 `img` と同じ大きさ・位置に置く
fn fit_placement(p: Placement, img: &RgbaImage, tex: &Target) -> Placement {
    if tex.w == img.w && tex.h == img.h {
        return p;
    }
    let n = img.w.div_ceil(tex.w).max(img.h.div_ceil(tex.h)) as f64;
    // 縮めた画像は右下に端数の透明を含むので、中心をその分だけずらす
    let (dx, dy) = ((tex.w as f64 * n - img.w as f64) / 2.0 * p.scale, (tex.h as f64 * n - img.h as f64) / 2.0 * p.scale * p.ay);
    Placement { scale: p.scale * n, cx: p.cx + dx * p.cos - dy * p.sin, cy: p.cy + dx * p.sin + dy * p.cos, ..p }
}

impl GpuCompositor {
    /// `seq_w`: シーケンスの幅（位置・文字サイズの基準）。出力が GPU の扱える大きさを超えるときはエラー
    pub fn new(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Result<Self> {
        let max = gpu.device.limits().max_texture_dimension_2d;
        if w > max || h > max {
            return Err(fail(tf!("GPU で扱える大きさ ({max}) を超えています: {w}x{h}")));
        }
        Self::build(gpu, w, h, seq_w, hw, resolve)
    }

    /// 出力 `w` x `h` を GPU で合成するのに、帯に分ける必要があるか（GPU の画像 1 枚の上限を超えるか。試験用の `LEMONTEAVIDEO_GPU_BANDS` も）
    pub fn needs_bands(gpu: &Gpu, w: u32, h: u32) -> bool {
        w.max(h) > gpu.device.limits().max_texture_dimension_2d || Self::test_bands().is_some()
    }

    /// 試験用: 環境変数 LEMONTEAVIDEO_GPU_BANDS=帯の1辺[,画像の上限] で、小さい出力も帯に分けて合成する
    fn test_bands() -> Option<(u32, u32)> {
        let v = std::env::var("LEMONTEAVIDEO_GPU_BANDS").ok()?;
        let mut it = v.split(',').map(|x| x.trim().parse::<u32>());
        let side = it.next()?.ok()?.max(2) & !1;
        Some((side, it.next().and_then(|m| m.ok()).unwrap_or(16384)))
    }

    /// 書き出し用: 出力を帯に分けて合成する（`render_yuv`・`render_tiles` だけが使える。プレビューの `render_to` は使えない）。
    /// 出力が GPU の画像 1 枚の上限を超えてもよい
    pub fn new_banded(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Result<Self> {
        let (side, max) = Self::test_bands().unwrap_or((BAND_SIDE, u32::MAX));
        Self::banded_with(gpu, w, h, seq_w, hw, resolve, side, max)
    }

    /// `new_banded` の、帯の 1 辺 `side` と画像の 1 辺の上限 `max`（GPU の上限まで）を決める形
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn banded_with(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver, side: u32, max: u32) -> Result<Self> {
        let mut c = Self::build(gpu, w, h, seq_w, hw, resolve)?;
        c.st.max = c.st.max.min(max);
        c.st.banded = true;
        c.bands = Some(Bands { side: side.min(c.st.max) & !1 });
        c.src.banded = true;
        Ok(c)
    }

    fn build(gpu: Gpu, w: u32, h: u32, seq_w: u32, hw: bool, resolve: Resolver) -> Result<Self> {
        // プラグインのスレッドを載せ分けに合わせる関数を渡す（rayon のプールも。CPU の合成と同じ）
        crate::init_threads();
        let max = gpu.device.limits().max_texture_dimension_2d;
        let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let p = Pipes::shared(&gpu, wgpu::TextureFormat::Rgba16Float);
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(fail(tf!("GPU の合成の準備に失敗: {e}")));
        }
        Ok(GpuCompositor {
            w,
            h,
            unit: w as f64 / seq_w.max(1) as f64,
            fit: (w as f64, h as f64),
            src: Sources::new(hw, resolve, true).with_sink(gpu.shared_sink()),
            st: State { gpu, p, grade_cache: HashMap::new(), next_id: 1, levels: Vec::new(), videos: HashMap::new(), stills: HashMap::new(), frame: 0, texts: HashMap::new(), live_texts: HashMap::new(), pictures: HashMap::new(), ops: Vec::new(), uniforms: Vec::new(), ubuf: None, matrix: Matrix::Bt709, view: Default::default(), shared_used: Vec::new(), shared_frames: 0, geo: Geo::default(), banded: false, max, scratch: Vec::new(), serial: 0, frame_tex: HashMap::new(), split: submit_pixels(), submits: 0, draws: [0; 2], bare: None, last_bind: None },
            out: None,
            yuv_out: None,
            bands: None,
            band_out: Vec::new(),
            #[cfg(windows)]
            shared_out: None,
            #[cfg(windows)]
            band_shared: Vec::new(),
            parts_unfit: HashMap::new(),
            tap_out: Vec::new(),
            chroma: lemonteavideo_core::Chroma::Yuv420,
            alpha: None,
            unmixed: None,
            extended: false,
            src_epoch: 0,
            prof: [0.0; 4],
            fast_frames: 0,
            composed_frames: 0,
        })
    }

    /// シーケンスの高さ（CPU の `Compositor::with_seq_height` と同じ）
    pub fn with_seq_height(mut self, seq_h: u32) -> Self {
        self.fit = (self.w as f64, seq_h.max(1) as f64 * self.unit);
        self
    }

    /// 書き出し用: タイムラインを出力に収める（CPU の `Compositor::with_seq_box` と同じ）
    pub fn with_seq_box(mut self, seq_h: u32) -> Self {
        (self.unit, self.fit) = crate::compose::seq_box(self.w, self.h, self.unit, seq_h);
        self
    }

    /// シーケンスの色空間を指定する（YUV → RGB の行列。既定は BT.709）
    pub fn with_color(mut self, cs: lemonteavideo_core::ColorSpace) -> Self {
        self.src.matrix = Matrix::of(cs);
        self.src.target = crate::hdr::Target::of(cs);
        self.st.matrix = Matrix::of(cs);
        self
    }

    /// 書き出しの色差の間引きを指定する（既定は 4:2:0）
    pub fn with_chroma(mut self, c: lemonteavideo_core::Chroma) -> Self {
        self.chroma = c;
        self
    }

    /// 書き出しで、YUV の後ろに透過の面も出す（CPU の `Compositor::with_alpha` と同じ形。帯に分けた合成では使えない）
    pub fn with_alpha(mut self, a: Option<AlphaOut>) -> Self {
        self.alpha = a;
        self
    }

    /// 統計: 共有の画像（GPU の上で組んだタイル。CPU を通っていない）を読んだ数
    pub fn shared_frames(&self) -> u64 {
        self.st.shared_frames
    }

    /// デコードしたタイルを CPU を通さずに受け取るか（`Gpu::shared_sink`。既定は使えるなら使う）。比べるとき用
    pub fn with_gpu_share(mut self, on: bool) -> Self {
        let sink = if on { self.st.gpu.shared_sink() } else { None };
        let tap = self.src.tap;
        self.src = std::mem::replace(&mut self.src, Sources::new(false, Box::new(|_| None), true)).with_sink(sink);
        self.src.tap = tap;
        self
    }

    /// プレビュー: デコードした素材のフレームをマルチカメラのタイルへ渡す（`crate::tap`）
    pub fn with_tap(mut self) -> Self {
        self.src.tap = true;
        self
    }

    /// 素材のファイルの場所が変わった: 次のフレームで、素材をすべて開き直す
    pub fn reopen_media(&mut self) {
        self.src.reopen();
    }

    /// 色補正の表示だけの設定（プレビューのバイパス・キーの表示・分割表示）
    pub fn set_view(&mut self, v: lemonteavideo_core::grade::GradeView) {
        self.st.view = v;
    }

    /// ビット深度を指定する（10 なら 10 ビット以上の素材を 10 ビットのまま送り、10 ビットの YUV で書き出す。既定は 8）
    pub fn with_depth(mut self, d: lemonteavideo_core::BitDepth) -> Self {
        self.src.deep = d == lemonteavideo_core::BitDepth::Ten;
        self
    }

    /// 書き出し用: 素材の映像の処理とプラグインの一覧を、プロジェクト `p` の今のもので固定する（CPU の `Compositor::with_fixed_sources`）
    pub fn with_fixed_sources(mut self, p: &lemonteavideo_core::Project) -> Self {
        self.src.fix(p);
        self
    }

    /// 書き出しの「デコード」の選び方（素材ごとに GPU と CPU のどちらで読むか）
    pub fn with_decode(mut self, p: std::sync::Arc<lemonteavideo_media::vram::DecodePolicy>) -> Self {
        self.src.decode = Some(p);
        self
    }

    /// 1 フレームの合成の始め（`Sources::begin_frame`）。素材の処理が変わって読み直すときは、送ったテクスチャ（動画の変換・拡大の
    /// 結果、静止画）も捨てる（pts や素材 ID が同じだと古い絵を使っていた）。しばらく使わずに閉じた素材のテクスチャも捨てる
    fn begin_frame(&mut self) {
        self.src.begin_frame();
        if self.src.epoch != self.src_epoch {
            self.src_epoch = self.src.epoch;
            self.st.videos.clear();
            self.st.stills.clear();
        }
        for id in self.src.take_evicted() {
            self.st.videos.retain(|k, _| k.0 != id);
        }
        let src = &self.src;
        self.st.videos.retain(|(id, i), _| src.has_cursor(id, *i));
        self.st.frame += 1;
        self.st.drop_stills();
        self.st.frame_tex.clear();
        if self.st.banded {
            // 前のフレームで使わなかった使い回しの画像と、要る大きさよりずっと大きい作業の画像を捨てる
            let (now, side) = (self.st.serial, self.bands.map_or(1, |b| b.side) as u64);
            let per_frame = (self.w as u64).div_ceil(side) * (self.h as u64).div_ceil(side);
            self.st.scratch.retain(|s| now - s.last <= per_frame);
            let area = |w: u32, h: u32| w as u64 * h as u64;
            if let Some(i) = self.st.levels.iter().position(|l| area(l.w, l.h) > 2 * area(l.peak.0, l.peak.1).max(1)) {
                self.st.levels.truncate(i);
            }
            self.st.levels.iter_mut().for_each(|l| l.peak = (0, 0));
        } else {
            let now = self.st.frame;
            let list = &mut self.st.scratch;
            list.retain(|s| now.saturating_sub(s.seen) <= SCRATCH_KEEP);
            // 多すぎれば、前のフレームで使っていないものを、古い順に
            let mut total: u64 = list.iter().map(Scratch::bytes).sum();
            while total > SCRATCH_BYTES {
                let Some(i) = (0..list.len()).filter(|i| list[*i].seen + 1 < now).min_by_key(|i| list[*i].seen) else { break };
                total -= list.swap_remove(i).bytes();
            }
        }
    }

    /// 色拡張: 合成の途中の画像を Rgba32Float にする（既定は Rgba16Float）。GPU が対応していなければ GPU の失敗（CPU で合成する）
    pub fn with_extended(mut self, on: bool) -> Result<Self> {
        if on == self.extended {
            return Ok(self);
        }
        if on && !self.st.gpu.supports_float32() {
            return Err(fail(tf!("この GPU ({}) は 32-bit float の画像に重ねて描けないので、色拡張では CPU で合成します", self.st.gpu.name)));
        }
        let fmt = if on { wgpu::TextureFormat::Rgba32Float } else { wgpu::TextureFormat::Rgba16Float };
        let scope = self.st.gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let p = Pipes::shared(&self.st.gpu, fmt);
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(fail(tf!("GPU の合成の準備に失敗: {e}")));
        }
        self.st.p = p;
        self.st.grade_cache.clear();
        self.st.levels.clear();
        self.st.videos.clear();
        self.st.stills.clear();
        self.st.texts.clear();
        self.st.live_texts.clear();
        self.st.scratch.clear();
        self.extended = on;
        Ok(self)
    }

    pub fn gpu(&self) -> &Gpu {
        &self.st.gpu
    }

    /// 合成のパイプラインを、いつも使うものから順に、裏のスレッドで作っておく（装置と画像の形式ごとに 1 回。何度呼んでもよい）
    pub fn warm_up(&self) {
        if !self.pipes_done() {
            self.st.p.make(&self.st.gpu.device, Shader::all().iter().copied(), Need::Later);
        }
    }

    fn rare(&self) -> Rare<'_> {
        Rare { view: &self.st.view, w: self.w, h: self.h, unit: self.unit, target: self.src.target, whole: false, list: Vec::new() }
    }

    /// パイプラインが全部そろっているか
    pub fn pipes_done(&self) -> bool {
        Shader::all().iter().all(|s| self.st.p.ready(*s))
    }

    /// `frames` を描くのに要る、いつもは使わないパイプライン（飾り・色補正・エフェクト・VR など）が、まだそろっていないか。
    /// そろっていなければ、要るものから先に、裏のスレッドで並べて作り始める（待たない。プレビューは、その間 CPU で合成する）。
    /// `now`: 今描く絵か（false なら、再生していく先の絵。今の絵の分より後に作る）。
    /// UHD 630 では、飾りのあるトランジションのシェーダーを作るのに何秒もかかり、その間プレビューが 1 枚も出なかった
    pub fn lacks_pipes(&self, frames: &[TrackFrame], now: bool) -> bool {
        if self.pipes_done() {
            return false;
        }
        let mut rare = Rare { whole: !now, ..self.rare() };
        rare.frames(frames);
        rare.list.retain(|s| !self.st.p.ready(*s));
        let lacks = !rare.list.is_empty();
        if lacks {
            self.st.p.make(&self.st.gpu.device, rare.list.into_iter(), if now { Need::Now } else { Need::Soon });
        }
        lacks
    }

    /// 統計: 描いた命令の数と、そのうちシェーダーを切り替えた数
    pub fn draws(&self) -> [u64; 2] {
        self.st.draws
    }

    /// 合成して `out`（`self.w` x `self.h`、RGBA8）に描く。`wait` なら GPU の完了まで待つ
    pub fn render_to(&mut self, frames: &[TrackFrame], out: &OutImage, wait: bool) -> Result<()> {
        if out.w != self.w || out.h != self.h || self.bands.is_some() {
            return Err(fail(tr!("出力の大きさが違います").into()));
        }
        self.begin_frame();
        self.test_failures()?;
        self.frame(frames, Dst::Rgba(out), wait).map(|_| ())
    }

    /// 書き出し用: YUV420P（`with_chroma` が 4:2:2 なら YUV422P、4:4:4 なら YUV444P）、リミテッドレンジの 1 フレームを `out` に書く
    /// （`Compositor::render_yuv` と同じ形）
    pub fn render_yuv(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        if let Some(p) = self.render_yuv_deferred(frames, out)? {
            let t0 = std::time::Instant::now();
            p.resolve(out)?;
            self.prof[3] += t0.elapsed().as_secs_f64();
        }
        Ok(())
    }

    /// `render_yuv` の読み戻しをあとにする形: GPU で作ったフレームは、GPU の写しを積んだところで `PendingYuv` を返す（`out` は空のまま。
    /// 呼ぶ側が別のスレッドで `resolve` すると、次のフレームの合成と重なる）。CPU で作ったフレーム（高速経路）は `out` に書いて None
    pub fn render_yuv_deferred(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<Option<PendingYuv>> {
        self.begin_frame();
        out.clear();
        let (w, h) = (self.w, self.h);
        let fmt = yuv_format(self.chroma).with_depth(self.src.deep);
        // 全画面の映像 1 本の場面で、素材のタイルを GPU の上で組めるなら、組んだ画像をそのまま出力の Y・色差へ写して読み戻す
        // （CPU の高速経路と同じ値。4:2:0 の 8 ビットと 10 ビット。組めなかったフレームは合成する）
        let mut gpu_route = false;
        if matches!(fmt, OutFormat::Yuv420p | OutFormat::Yuv420p10) && self.src.has_sink() && crate::compose::fills(self.fit, w, h) {
            if let Some((media_id, t)) = crate::compose::Compositor::simple(frames).map(|(m, t)| (m.to_string(), t)) {
                if self.alpha.is_none() && self.src.gpu_tiled(&media_id) {
                    gpu_route = true;
                    if let Some(p) = self.fast_shared(&media_id, t, fmt, out)? {
                        self.fast_frames += 1;
                        return Ok(p);
                    }
                }
            }
        }
        // 透過も出すときは、素材の周りの空きも透明なので、いつも合成する
        let alpha = self.alpha.is_some();
        if !alpha && !gpu_route && fast_yuv(&mut self.src, frames, w, h, self.fit, fmt, out)? {
            self.fast_frames += 1;
            return Ok(None);
        }
        self.test_failures()?;
        if self.bands.is_some() && alpha {
            return Err(fail(tr!("帯に分けた合成では、透過を書き出せません").into()));
        }
        if self.bands.is_some() {
            self.render_yuv_bands(frames, fmt, out)?;
            self.composed_frames += 1;
            return Ok(None);
        }
        let div = fmt.chroma_div();
        let b = fmt.sample_bytes() as u32;
        if self.yuv_out.as_ref().is_none_or(|o| o.w != w || o.h != h || o.b != b || o.cw != w / div.0 as u32 || o.ch != h / div.1 as u32) {
            self.yuv_out = Some(YuvOut::new(&self.st.gpu, w, h, div, b == 2, alpha));
        }
        let buf = self.yuv_out.as_mut().unwrap().take_buffer(&self.st.gpu.device)?;
        let dst = self.yuv_out.as_ref().unwrap().dst(buf.clone());
        let idx = self.frame(frames, Dst::Yuv(&dst), false)?;
        self.composed_frames += 1;
        Ok(Some(self.yuv_out.as_ref().unwrap().pending(&self.st.gpu.device, buf, idx, 0)))
    }

    /// 試験用の失敗（環境変数で決めたフレームで、合成を失敗させる・装置を失わせる）
    fn test_failures(&self) -> Result<()> {
        // 試験用: 環境変数 LEMONTEAVIDEO_GPU_FAIL_AT=n で、n フレーム目の合成を GPU の失敗にする（CPU への切り替えの確認）
        static FAIL_AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        if *FAIL_AT.get_or_init(|| std::env::var("LEMONTEAVIDEO_GPU_FAIL_AT").ok().and_then(|v| v.parse().ok())) == Some(self.src.frame_no) {
            return Err(fail(tr!("試験用の失敗 (LEMONTEAVIDEO_GPU_FAIL_AT)").into()));
        }
        // 試験用: 環境変数 LEMONTEAVIDEO_GPU_LOSE_AT=n で、n フレーム目の前に装置を失わせる（デバイスロストの確認。
        // 内蔵 GPU で書き出し中に装置が使えなくなったときに、画面の描画を巻き込まず CPU に切り替わるか）
        static LOSE_AT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        if *LOSE_AT.get_or_init(|| std::env::var("LEMONTEAVIDEO_GPU_LOSE_AT").ok().and_then(|v| v.parse().ok())) == Some(self.src.frame_no) {
            eprintln!("試験用: GPU の装置を失わせます (LEMONTEAVIDEO_GPU_LOSE_AT)");
            self.st.gpu.device.destroy();
        }
        Ok(())
    }

    /// 出力の範囲 `rect` を、GPU で一度に合成できる帯に分ける（ふつうは 1 つ。ブラーなどで周りを広く読む所は、もっと小さく）。
    /// 小さくしても収まらない処理（画面の全体を読むなど）があれば `TooWide`
    fn plan(&self, frames: &[TrackFrame], rect: Win) -> Result<Vec<Win>, TooWide> {
        let (mut todo, mut out) = (vec![rect], Vec::new());
        while let Some(b) = todo.pop() {
            match crate::bands::fits(frames, b, self.w, self.h, self.unit, self.fit, self.src.target, self.st.max) {
                Ok(()) => out.push(b),
                Err(e) => match self.smaller(b) {
                    Some([p, q]) => todo.extend([q, p]),
                    None => return Err(e),
                },
            }
        }
        Ok(out)
    }

    /// 帯をさらに半分にする。これより小さくすると、CPU で合成するより遅くなる大きさ（上限の 1/8。16384 なら 2048）なら None
    fn smaller(&self, b: Win) -> Option<[Win; 2]> {
        (b.w.max(b.h) > (self.st.max / 8).max(4)).then(|| b.halve())
    }

    /// 出力の範囲 `rect` を合成して、その範囲の大きさの描き先 `dst` に描く（`plan` で分けた帯 `bands` ごとに）。返すのは最後の submit
    fn draw_region(&mut self, frames: &[TrackFrame], rect: Win, bands: Vec<Win>, dst: &YuvDst, wait: bool) -> Result<wgpu::SubmissionIndex> {
        let mut todo = bands;
        todo.reverse();
        let (mut first, mut idx) = (true, None);
        while let Some(b) = todo.pop() {
            let last = todo.is_empty();
            match self.frame(frames, Dst::Band { yuv: dst, rect, band: b, first, last }, wait && last) {
                Ok(i) => (first, idx) = (false, Some(i)),
                // 素材の読む範囲が広すぎた（大きな素材を縮めて置いた所など）
                Err(e) if is_too_wide(&e) => match self.smaller(b) {
                    Some([p, q]) => todo.extend([q, p]),
                    None => return Err(e),
                },
                Err(e) => return Err(e),
            }
        }
        idx.ok_or_else(|| fail(tr!("帯がありません").into()))
    }

    /// `render_yuv` の、帯に分けた合成: 帯ごとに合成して読み戻し、`out`（空）に全体の planar の YUV で並べる
    fn render_yuv_bands(&mut self, frames: &[TrackFrame], fmt: OutFormat, out: &mut Vec<u8>) -> Result<()> {
        let side = self.bands.unwrap().side;
        let (w, h, div) = (self.w, self.h, fmt.chroma_div());
        let deep = fmt.is_deep();
        let mut plan = Vec::new();
        for rect in Win::full(w, h).split(side) {
            plan.push((rect, self.plan(frames, rect)?));
        }
        let n = fmt_bytes(fmt, w, h);
        out.reserve(n);
        // SAFETY: u8 の初期化していない所には書くだけ。帯は全体を重ならずに覆うので、下で全部を書いてから長さを伸ばす
        let dst: &mut [u8] = unsafe { &mut *(&mut out.spare_capacity_mut()[..n] as *mut [std::mem::MaybeUninit<u8>] as *mut [u8]) };
        let mut wait: Option<(PendingYuv, Win)> = None;
        for (rect, bands) in plan {
            let i = match self.band_out.iter().position(|o| (o.w, o.h, o.b == 2) == (rect.w, rect.h, deep)) {
                Some(i) => i,
                None => {
                    self.band_out.push(YuvOut::new(&self.st.gpu, rect.w, rect.h, div, deep, false));
                    self.band_out.len() - 1
                }
            };
            let buf = self.band_out[i].take_buffer(&self.st.gpu.device)?;
            let d = self.band_out[i].dst(buf.clone());
            let idx = self.draw_region(frames, rect, bands, &d, false)?;
            let p = self.band_out[i].pending(&self.st.gpu.device, buf, idx, 0);
            // 前の帯を読み戻して並べる間に、GPU は今の帯を描く
            if let Some((p, r)) = wait.replace((p, rect)) {
                let t0 = std::time::Instant::now();
                p.resolve_into(dst, (w, h), (r.x, r.y))?;
                self.prof[3] += t0.elapsed().as_secs_f64();
            }
        }
        if let Some((p, r)) = wait {
            let t0 = std::time::Instant::now();
            p.resolve_into(dst, (w, h), (r.x, r.y))?;
            self.prof[3] += t0.elapsed().as_secs_f64();
        }
        // SAFETY: 全部の帯を書いた
        unsafe { out.set_len(out.len() + n) };
        Ok(())
    }

    /// 書き出し（タイルごとの NVENC）用の、帯に分けた合成: 出力の範囲 `rects`（エンコーダーのタイル。偶数の境目）ごとに合成し、CUDA と
    /// 共有した画像にして `push(番号, 画像, 画像の左上が全体のどこか)` に渡す（GPU の完了を待ってから。画像は `push` から戻ったら
    /// 使い回す）。全画面の素材 1 本で、素材のタイルを GPU の上で組めたときは、合成せずにそのまま渡す。
    /// 全画面の素材 1 本を CPU で読めたフレームなら、`out` に全体を書いて `TilesOut::Host`（`push` は呼ばない）。
    /// 共有の画像を作れない・4:2:0 でないときは `TilesOut::NoShare`（何もしていない。呼ぶ側は `render_yuv` で本体のメモリへ）
    pub fn render_tiles(&mut self, frames: &[TrackFrame], rects: &[(u32, u32, u32, u32)], out: &mut Vec<u8>, push: &mut dyn FnMut(usize, &dyn lemonteavideo_media::gpu_share::SharedImage, (u32, u32)) -> Result<()>) -> Result<TilesOut> {
        #[cfg(not(windows))]
        {
            let _ = (frames, rects, out, push);
            Ok(TilesOut::NoShare)
        }
        #[cfg(windows)]
        {
            use lemonteavideo_media::gpu_share::SharedImage;
            let fmt = yuv_format(self.chroma).with_depth(self.src.deep);
            if self.bands.is_none() || !matches!(fmt, OutFormat::Yuv420p | OutFormat::Yuv420p10) {
                return Ok(TilesOut::NoShare);
            }
            let Some(sink) = self.st.gpu.shared_sink() else { return Ok(TilesOut::NoShare) };
            let Some(pool) = sink.as_any().downcast_ref::<crate::share::Pool>() else { return Ok(TilesOut::NoShare) };
            let (w, h, deep) = (self.w, self.h, fmt.is_deep());
            // 大きさごとの描き先
            let mut targets = std::mem::take(&mut self.band_shared);
            targets.retain(|t| t.deep() == deep && rects.iter().any(|r| t.size() == (r.2, r.3)));
            for r in rects {
                if !targets.iter().any(|t| t.size() == (r.2, r.3)) {
                    match pool.create_target(r.2, r.3, deep) {
                        Some(t) => targets.push(t),
                        None => return Ok(TilesOut::NoShare),
                    }
                }
            }
            self.band_shared = targets.clone();
            self.begin_frame();
            if crate::compose::fills(self.fit, w, h) {
                if let Some((media_id, t)) = crate::compose::Compositor::simple(frames).map(|(m, t)| (m.to_string(), t)) {
                    let t0 = std::time::Instant::now();
                    let parts = self.src.video_parts(&media_id, t, self.st.max, w, h)?;
                    // 範囲に分けて読めた素材は、大きさ・形式が出力と違っても、このあとの合成で同じものを使う（別のデコーダーで
                    // 全体を読み直さない）
                    let read = parts.is_some();
                    let parts = parts.filter(|p| p.size == (w, h) && p.format == fmt);
                    self.prof[0] += t0.elapsed().as_secs_f64();
                    if let Some(p) = parts {
                        let of = |r: &(u32, u32, u32, u32)| p.parts.iter().find(|(o, i)| i.deep() == deep && r.0 >= o.x && r.1 >= o.y && r.0 + r.2 <= o.x + o.w && r.1 + r.3 <= o.y + o.h);
                        if let Some(v) = rects.iter().map(of).collect::<Option<Vec<_>>>() {
                            for (i, (o, img)) in v.into_iter().enumerate() {
                                push(i, img.as_ref(), (o.x, o.y))?;
                            }
                            self.fast_frames += 1;
                            self.st.shared_frames += p.parts.len() as u64;
                            return Ok(TilesOut::Pushed);
                        }
                    } else if read {
                    } else if let (_, _, Some(f)) = self.src.video(&media_id, t, w, h, w, h)? {
                        // 出力と同じ大きさ・形式で読めたフレームは、そのまま（拡大の要る素材は GPU で合成する）
                        if f.gpu.is_none() && (f.width, f.height) == (w, h) && f.format == fmt && f.data.len() == fmt_bytes(fmt, w, h) {
                            out.clear();
                            out.extend_from_slice(&f.data);
                            self.fast_frames += 1;
                            return Ok(TilesOut::Host);
                        }
                    }
                }
            }
            self.test_failures()?;
            let rects: Vec<Win> = rects.iter().map(|r| Win { x: r.0, y: r.1, w: r.2, h: r.3 }).collect();
            // 分け方を全部決めてから描く（途中のタイルまで渡してから、収まらないと分かることをなるべく避ける）
            let plan = rects.iter().map(|r| self.plan(frames, *r)).collect::<Result<Vec<_>, _>>()?;
            for (i, (rect, bands)) in rects.into_iter().zip(plan).enumerate() {
                let t = targets.iter().find(|t| t.size() == (rect.w, rect.h)).unwrap().clone();
                let dst = YuvDst { y: t.y_view.clone(), uv: t.uv_view.clone(), a: None, size: (rect.w, rect.h), csize: (rect.w / 2, rect.h / 2), deep, shift: if deep { 6 } else { 0 }, readback: None };
                self.draw_region(frames, rect, bands, &dst, true)?;
                push(i, t.as_ref(), (rect.x, rect.y))?;
            }
            self.composed_frames += 1;
            Ok(TilesOut::Pushed)
        }
    }

    /// 書き出しの高速経路（GPU）: 素材 `media_id` の時刻 `t` のフレームが、出力と同じ大きさ・形式（`fmt`: 4:2:0 の 8 / 10 ビット）の
    /// 共有の画像（NV12 / P010 の並び）なら、その Y・UV をそのまま読み戻しの入れ物へ写して読み戻す。10 ビットは P010（16 ビットの
    /// 上位 10 ビット）なので、並べるときに 6 ビット右へずらして 0〜1023 にする（値は変えない）。そうでなければ false
    /// 共有の画像が空いていなくて CPU でつないだフレーム（同じ大きさ・形式）なら、そのまま `out` に書いて Some(None)
    /// （合成すると色差を一度 RGB にしてから戻すので値が変わる。置き場の空き具合で書き出しの絵が変わらないように）
    fn fast_shared(&mut self, media_id: &str, t: f64, fmt: OutFormat, out: &mut Vec<u8>) -> Result<Option<Option<PendingYuv>>> {
        let r = self.fast_shared_inner(media_id, t, fmt, out)?;
        if r.is_none() {
            // このあとの合成で同じフレームを使う（もう 1 つデコーダーを開いて同じフレームを読まない）
            self.src.release(media_id);
        }
        Ok(r)
    }

    fn fast_shared_inner(&mut self, media_id: &str, t: f64, fmt: OutFormat, out: &mut Vec<u8>) -> Result<Option<Option<PendingYuv>>> {
        use lemonteavideo_media::gpu_share::GpuFrame;
        let (w, h) = (self.w, self.h);
        let t0 = std::time::Instant::now();
        // 範囲に分けて GPU で読める素材 (32K など) は、大きさ・形式が出力と違えば、このあとの合成でその読み方を使う。ここで全体を
        // 読むと、同じ素材を毎コマ 2 回読むことになるので、初めのコマで見分けて覚える
        if self.bands.is_some() {
            let unfit = match self.parts_unfit.get(media_id) {
                Some(&u) => u,
                None => {
                    let u = self.src.video_parts(media_id, t, self.st.max, w, h)?.is_some_and(|p| p.size != (w, h) || p.format != fmt);
                    if !u {
                        self.src.close_parts(media_id);
                    }
                    self.parts_unfit.insert(media_id.to_string(), u);
                    u
                }
            };
            if unfit {
                return Ok(None);
            }
        }
        let (_, _, frame) = self.src.video(media_id, t, w, h, w, h)?;
        let Some(f) = frame else { return Ok(None) };
        if f.gpu.is_none() && (f.width, f.height) == (w, h) && f.format == fmt && f.data.len() == fmt_bytes(fmt, w, h) {
            out.extend_from_slice(&f.data);
            return Ok(Some(None));
        }
        let Some(GpuFrame::Shared(img)) = &f.gpu else { return Ok(None) };
        if (f.width, f.height) != (w, h) || f.format != fmt || img.deep() != fmt.is_deep() {
            return Ok(None);
        }
        let img = img.clone();
        self.prof[0] += t0.elapsed().as_secs_f64();
        #[cfg(windows)]
        {
            let Some(im) = self.st.shared_image(img.as_ref()) else { return Ok(None) };
            let deep = fmt.is_deep();
            let b = if deep { 2 } else { 1 };
            if self.yuv_out.as_ref().is_none_or(|o| o.w != w || o.h != h || o.b != b || o.cw != w / 2 || o.ch != h / 2) {
                self.yuv_out = Some(YuvOut::new(&self.st.gpu, w, h, (2, 2), deep, false));
            }
            let buf = self.yuv_out.as_mut().unwrap().take_buffer(&self.st.gpu.device)?;
            let o = self.yuv_out.as_ref().unwrap();
            let scope = self.st.gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let mut enc = self.st.gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("compose fast shared") });
            // 共有の画像から読み戻しの入れ物へ直接写す（行の幅のバイト数は出力の Y・色差の画像と同じ）
            for (src, offset, pad, pw, ph) in [(&im.y, 0u64, o.y_pad, w, h), (&im.uv, (o.y_pad * h) as u64, o.uv_pad, w / 2, h / 2)] {
                let size = wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 };
                enc.copy_texture_to_buffer(src.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(pad), rows_per_image: Some(ph) } }, size);
            }
            let idx = self.st.gpu.submit(enc);
            im.mark_used(&idx);
            self.st.shared_frames += 1;
            if let Some(e) = pollster::block_on(scope.pop()) {
                return Err(fail(tf!("GPU での書き出しの写しに失敗: {e}")));
            }
            self.prof[1] += t0.elapsed().as_secs_f64();
            drop(img);
            Ok(Some(Some(o.pending(&self.st.gpu.device, buf, idx, if deep { 6 } else { 0 }))))
        }
        #[cfg(not(windows))]
        {
            drop(img);
            Ok(None)
        }
    }

    /// 書き出し（タイルごとの NVENC）用: 1 フレームを、CUDA と共有した画像（4:2:0。8 ビットは NV12、10 ビットは P010 と同じ並び）にして
    /// 返す。GPU の完了を待ってから返すので、CUDA がすぐ読める（次の `render_shared` までに読み終えること）。
    /// 全画面の素材 1 本の場面で素材のタイルを GPU の上で組めたときは、組んだ画像をそのまま返す（合成しない）。
    /// 全画面の素材 1 本で、共有の画像が空いていなくて CPU でつないだフレームなら、そのまま `out` に書いて `ExportFrame::Host`。
    /// 共有の画像を作れない（DX12 でない・CUDA がない）・4:2:0 でないときは None（呼ぶ側は `render_yuv` で本体のメモリへ）
    pub fn render_shared(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<Option<ExportFrame>> {
        #[cfg(not(windows))]
        {
            let _ = (frames, out);
            Ok(None)
        }
        #[cfg(windows)]
        {
            use lemonteavideo_media::gpu_share::{GpuFrame, SharedImage};
            let fmt = yuv_format(self.chroma).with_depth(self.src.deep);
            if !matches!(fmt, OutFormat::Yuv420p | OutFormat::Yuv420p10) {
                return Ok(None);
            }
            let Some(sink) = self.st.gpu.shared_sink() else { return Ok(None) };
            let Some(pool) = sink.as_any().downcast_ref::<crate::share::Pool>() else { return Ok(None) };
            let (w, h, deep) = (self.w, self.h, fmt.is_deep());
            if self.shared_out.as_ref().is_none_or(|i| i.size() != (w, h) || i.deep() != deep) {
                self.shared_out = None;
                self.shared_out = pool.create_target(w, h, deep);
            }
            let Some(target) = self.shared_out.clone() else { return Ok(None) };
            self.begin_frame();
            // 全画面の素材 1 本: 組んだ画像をそのまま
            if let Some((media_id, t)) = crate::compose::Compositor::simple(frames).map(|(m, t)| (m.to_string(), t)) {
                if self.src.gpu_tiled(&media_id) {
                    let t0 = std::time::Instant::now();
                    let (_, _, frame) = self.src.video(&media_id, t, w, h, w, h)?;
                    self.prof[0] += t0.elapsed().as_secs_f64();
                    if let Some(f) = frame {
                        if let Some(GpuFrame::Shared(img)) = &f.gpu {
                            if (f.width, f.height) == (w, h) && f.format == fmt && img.deep() == deep && self.st.shared_image(img.as_ref()).is_some() {
                                self.fast_frames += 1;
                                self.st.shared_frames += 1;
                                return Ok(Some(ExportFrame::Shared(img.clone())));
                            }
                        } else if (f.width, f.height) == (w, h) && f.format == fmt && f.data.len() == fmt_bytes(fmt, w, h) {
                            out.clear();
                            out.extend_from_slice(&f.data);
                            self.fast_frames += 1;
                            return Ok(Some(ExportFrame::Host));
                        }
                    }
                    self.src.release(&media_id);
                }
            }
            let dst = YuvDst { y: target.y_view.clone(), uv: target.uv_view.clone(), a: None, size: (w, h), csize: (w / 2, h / 2), deep, shift: if deep { 6 } else { 0 }, readback: None };
            self.frame(frames, Dst::Yuv(&dst), true)?;
            self.composed_frames += 1;
            Ok(Some(ExportFrame::Shared(target as Arc<dyn SharedImage>)))
        }
    }

    /// 1 フレーム（帯に分けた合成では、その帯）を合成して送り、描き先 `dst` に描く
    fn frame(&mut self, frames: &[TrackFrame], dst: Dst, wait: bool) -> Result<wgpu::SubmissionIndex> {
        let scope = self.st.gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let oom = self.st.gpu.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let t0 = std::time::Instant::now();
        self.st.ops.clear();
        self.st.uniforms.clear();
        self.st.shared_used.clear();
        self.st.serial += 1;
        let (w, h, unit, fit) = (self.w, self.h, self.unit, self.fit);
        let full = Win::full(w, h);
        let (band, rect) = if let Dst::Band { band, rect, .. } = &dst { (*band, *rect) } else { (full, full) };
        // 間引く色差は左右のとなりの画素も使うので、帯の境では少し広く合成する（画像の上限を超えるときは、境の画素を延ばす）
        let wide = match &dst {
            Dst::Band { yuv, .. } if yuv.csize.0 != yuv.size.0 => {
                let (x0, x1) = (band.x.saturating_sub(2), (band.x + band.w + 2).min(w));
                if x1 - x0 <= self.st.max { Win { x: x0, w: x1 - x0, ..band } } else { band }
            }
            _ => band,
        };
        let r = compose_level(&mut self.src, &mut self.st, &mut self.prof[0], 0, w, h, unit, fit, frames, wide);
        #[cfg(test)]
        check_rare(&self.st.ops, frames, self.rare());
        if r.as_ref().is_err_and(is_too_wide) {
            // もっと小さい帯でやり直す。ここまでに読んだ素材の変換は、変換したことにしてあるので済ませておく
            self.st.submit(|_| {});
            self.st.uniforms.clear();
        }
        if self.alpha.is_some_and(|a| a.straight) && self.unmixed.is_none() {
            self.unmixed = Some(self.st.target(w, h, "compose unmixed"));
        }
        let (alpha, unmixed) = (self.alpha, self.unmixed.clone());
        let idx = r.map(|()| {
            let canvas = self.st.levels[0].canvas.clone();
            let win = self.st.levels[0].win;
            let bind = self.st.bind([&canvas.view, &self.st.p.dummy, &self.st.p.dummy]);
            let (o, first, last) = match dst {
                Dst::Rgba(out) => {
                    let id = self.st.new_id();
                    let uni = self.st.push_uni(Uni::default());
                    self.st.ops.push(Op { target: id, view: out.view.clone(), size: (out.w, out.h), clear: true, draw: Some(Draw { shader: Shader(Pipe::Out, 0), bind, grade: None, uni, scissor: None }) });
                    return self.st.submit(|_| {});
                }
                Dst::Yuv(o) => (o, true, true),
                Dst::Band { yuv, first, last, .. } => (yuv, first, last),
            };
            // 透過を掛ける前の色で出すとき: 色を戻した画像を間に挟む
            let bind = match unmixed {
                Some(t) => {
                    let uni = self.st.push_uni(Uni::default());
                    self.st.ops.push(Op { target: t.id, view: t.view.clone(), size: (t.w, t.h), clear: true, draw: Some(Draw { shader: Shader(Pipe::Unmix, 0), bind, grade: None, uni, scissor: None }) });
                    self.st.bind([&t.view, &self.st.p.dummy, &self.st.p.dummy])
                }
                None => bind,
            };
            let ((ow, oh), (cw, ch)) = (o.size, o.csize);
            let (kr, kb) = matrix_k(self.st.matrix);
            // 色差: 0 = 4:4:4、1 = 4:2:0（横 3・縦 2 の平均）、2 = 4:2:2（横 3 の平均）
            let mode = if cw == ow { 0 } else if ch != oh { 1 } else { 2 };
            // 描き先の画素 → 作業の画像の画素（帯に分けないなら同じ）
            let shift = [rect.x as f32 - win.x as f32, rect.y as f32 - win.y as f32, w as f32, h as f32];
            let (low, span) = alpha.map_or((0.0, 0.0), |a| a.range(o.deep));
            let u = Uni { a: [kr, kb, 1.0 - kr - kb, 0.0], b: [low, span, 0.0, 0.0], m: [mode, o.shift, 0, win.w - 1], o: shift, ..Default::default() };
            let (id1, id2) = (self.st.new_id(), self.st.new_id());
            let uni = self.st.push_uni(u);
            let (py, puv) = if o.deep { (Pipe::Y16, Pipe::Uv16) } else { (Pipe::Y, Pipe::Uv) };
            let (dx, dy) = (ow / cw.max(1), oh / ch.max(1));
            let (x, y) = (band.x - rect.x, band.y - rect.y);
            let sy = (band != rect).then_some([x, y, band.w, band.h]);
            let suv = sy.map(|s| [s[0] / dx, s[1] / dy, s[2] / dx, s[3] / dy]);
            self.st.ops.push(Op { target: id1, view: o.y.clone(), size: (ow, oh), clear: first, draw: Some(Draw { shader: Shader(py, 0), bind: bind.clone(), grade: None, uni, scissor: sy }) });
            if let Some((_, view)) = &o.a {
                let (id, pipe) = (self.st.new_id(), if o.deep { Pipe::Alpha16 } else { Pipe::Alpha });
                self.st.ops.push(Op { target: id, view: view.clone(), size: (ow, oh), clear: true, draw: Some(Draw { shader: Shader(pipe, 0), bind: bind.clone(), grade: None, uni, scissor: None }) });
            }
            self.st.ops.push(Op { target: id2, view: o.uv.clone(), size: (cw, ch), clear: first, draw: Some(Draw { shader: Shader(puv, 0), bind, grade: None, uni, scissor: suv }) });
            self.st.submit(|enc| {
                if let Some((ty, tuv, y_pad, uv_pad, buf)) = o.readback.as_ref().filter(|_| last) {
                    let after_y = *y_pad as u64 * oh as u64;
                    let a = o.a.as_ref().map(|(t, _)| (t, after_y + *uv_pad as u64 * ch as u64, *y_pad, ow, oh));
                    for (tex, offset, pad, w, h) in [(ty, 0, *y_pad, ow, oh), (tuv, after_y, *uv_pad, cw, ch)].into_iter().chain(a) {
                        enc.copy_texture_to_buffer(
                            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                            wgpu::TexelCopyBufferInfo { buffer: buf, layout: wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(pad), rows_per_image: Some(h) } },
                            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                        );
                    }
                }
            })
        });
        let e2 = pollster::block_on(oom.pop());
        let e1 = pollster::block_on(scope.pop());
        let idx = idx?;
        // 読んだ共有の画像は、この submit が終わるまで貸し直さない
        for img in std::mem::take(&mut self.st.shared_used) {
            #[cfg(windows)]
            if let Some(im) = self.st.shared_image(img.as_ref()) {
                im.mark_used(&idx);
            }
            drop(img);
        }
        if let Some(e) = e1.or(e2) {
            return Err(fail(tf!("GPU での合成に失敗: {e}")));
        }
        let t1 = std::time::Instant::now();
        self.prof[1] += (t1 - t0).as_secs_f64();
        if wait {
            self.st.gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(idx.clone()), timeout: Some(std::time::Duration::from_secs(60)) }).map_err(|e| fail(tf!("GPU の待ち合わせに失敗: {e}")))?;
            self.prof[2] += t1.elapsed().as_secs_f64();
        }
        self.offer_gpu_taps();
        Ok(idx)
    }

    /// マルチカメラのタイルが頼んだ素材を GPU の上だけのフレームで読んだときは、変換したテクスチャ（効果・変形の前の絵）を、
    /// タイルの大きさに縮めて RGBA8 で読み戻して渡す（縮めずに 8K を毎フレーム読み戻すと、RTX 5090 でも 10 fps に落ちた）
    /// （`lemonteavideo_render::tap`。タイルが自分で同じ 16K の素材をもう一度デコードしなくて済む。
    /// NVDEC 2 基をプレビューに使える）。HDR のタイムラインでは、変換した値がタイルの表示と違うので渡さない（タイルが自分で読む）
    fn offer_gpu_taps(&mut self) {
        if self.src.gpu_taps.is_empty() {
            return;
        }
        let taps = std::mem::take(&mut self.src.gpu_taps);
        if self.src.target.is_hdr() {
            return;
        }
        for crate::compose::GpuTap { media_id, cursor, pts, path, size } in taps {
            let Some(conv) = self.st.videos.get(&(media_id.clone(), cursor)).filter(|v| v.pts == pts).map(|v| v.conv.clone()) else { continue };
            // タイルの枠に収まる大きさ（`ToRgba` と同じ決め方）
            let k = (size.0 as f64 / conv.w as f64).min(size.1 as f64 / conv.h as f64);
            let even = |v: u32| (((v as f64 * k).round() as u32) & !1).max(2);
            let (w, h) = if k < 1.0 { (even(conv.w), even(conv.h)) } else { (conv.w, conv.h) };
            let i = match self.tap_out.iter().position(|o| (o.w, o.h) == (w, h)) {
                Some(i) => i,
                None => {
                    // 大きさの違うものは 2 つまで持つ（プレビューの大きさを変えたときなど）
                    if self.tap_out.len() >= 2 {
                        self.tap_out.remove(0);
                    }
                    self.tap_out.push(OutImage::new(&self.st.gpu, w, h));
                    self.tap_out.len() - 1
                }
            };
            let out = &self.tap_out[i];
            let bind = self.st.bind([&conv.view, &self.st.p.dummy, &self.st.p.dummy]);
            let id = self.st.new_id();
            let uni = self.st.push_uni(Uni { b: [conv.w as f32, conv.h as f32, w as f32, h as f32], ..Default::default() });
            let pipe = if k < 1.0 { Pipe::OutSmall } else { Pipe::Out };
            self.st.ops.push(Op { target: id, view: out.view.clone(), size: (w, h), clear: true, draw: Some(Draw { shader: Shader(pipe, 0), bind, grade: None, uni, scissor: None }) });
            let scope = self.st.gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
            self.st.submit(|_| {});
            let err = pollster::block_on(scope.pop());
            self.st.uniforms.clear();
            if err.is_some() {
                continue;
            }
            if let Ok(data) = out.read(&self.st.gpu) {
                let f = lemonteavideo_media::video::RgbaFrame { pts_secs: pts, width: w, height: h, format: OutFormat::Rgba, data, gpu: None };
                crate::tap::offer(&media_id, path.as_deref(), &f);
            }
        }
    }

    /// 合成して本体のメモリへ読み戻す（RGBA8、プリマルチプライド。`Compositor::render_rgba` と同じ形）。テスト・確認用
    pub fn render_rgba(&mut self, frames: &[TrackFrame], out: &mut Vec<u8>) -> Result<()> {
        if self.out.as_ref().is_none_or(|o| o.w != self.w || o.h != self.h) {
            self.out = Some(OutImage::new(&self.st.gpu, self.w, self.h));
        }
        let img = self.out.take().unwrap();
        let r = self.render_to(frames, &img, false).and_then(|()| img.read(&self.st.gpu));
        self.out = Some(img);
        *out = r?;
        Ok(())
    }
}

impl State {
    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn target(&mut self, w: u32, h: u32, label: &str) -> Arc<Target> {
        let tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.p.float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        Arc::new(Target { id: self.new_id(), view, w, h })
    }

    /// 段 `depth` の作業の画像と同じ大きさの画像
    fn level_target(&mut self, depth: usize, label: &str) -> Arc<Target> {
        let (w, h) = (self.levels[depth].w, self.levels[depth].h);
        self.target(w, h, label)
    }

    fn plane(&self, w: u32, h: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compose plane"),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    fn write_plane(&self, tex: &wgpu::Texture, data: &[u8], bytes_per_row: u32) {
        let size = tex.size();
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(bytes_per_row), rows_per_image: Some(size.height) },
            size,
        );
    }

    fn bind(&self, views: [&wgpu::TextureView; 3]) -> wgpu::BindGroup {
        self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.p.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(views[0]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(views[1]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(views[2]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(&self.p.sampler) },
            ],
        })
    }

    fn push_uni(&mut self, u: Uni) -> u32 {
        let off = self.uniforms.len();
        self.uniforms.extend_from_slice(&u.bytes());
        self.uniforms.resize(off + UNI_STRIDE, 0);
        off as u32
    }

    fn clear(&mut self, t: &Target) {
        self.ops.push(Op { target: t.id, view: t.view.clone(), size: (t.w, t.h), clear: true, draw: None });
    }

    /// 画像を読まない描画（飾りの粒・窓・画面全体の式）の `op`。粒は 1 フレームに数百あるので、画像の組は 1 つを使い回す
    fn op_bare(&mut self, t: &Target, pipe: Pipe, u: Uni, scissor: Option<[u32; 4]>, clear: bool) {
        let bind = match &self.bare {
            Some(b) => b.clone(),
            None => {
                let d = self.p.dummy.clone();
                self.bare.insert(self.bind([&d, &d, &d])).clone()
            }
        };
        self.op_with(t, pipe, bind, u, scissor, clear);
    }

    /// 描く命令を積む。`u.o` を入れていなければ今の段の作業の画像に描くもので、`scissor` は段の全体の座標（作業の画像の範囲に直す）。
    /// 入れてあれば（素材の変換・拡大）`t` の中の座標
    fn op(&mut self, t: &Target, pipe: Pipe, views: [&wgpu::TextureView; 3], u: Uni, scissor: Option<[u32; 4]>, clear: bool) {
        let bind = match &self.last_bind {
            Some((v, b)) if v.iter().zip(views).all(|(a, b)| a == b) => b.clone(),
            _ => {
                let b = self.bind(views);
                self.last_bind = Some((views.map(|v| v.clone()), b.clone()));
                b
            }
        };
        self.op_with(t, pipe, bind, u, scissor, clear);
    }

    fn op_with(&mut self, t: &Target, pipe: Pipe, bind: wgpu::BindGroup, mut u: Uni, mut scissor: Option<[u32; 4]>, clear: bool) {
        let mut size = (t.w, t.h);
        if u.o[2] == 0.0 {
            let g = self.geo;
            u.o = [g.win.x as f32, g.win.y as f32, g.w as f32, g.h as f32];
            size = (g.win.w, g.win.h);
            if let Some([x, y, w, h]) = scissor {
                let (x0, y0) = (x.max(g.win.x), y.max(g.win.y));
                let (x1, y1) = ((x + w).min(g.win.x + g.win.w), (y + h).min(g.win.y + g.win.h));
                if x0 >= x1 || y0 >= y1 {
                    return;
                }
                scissor = Some([x0 - g.win.x, y0 - g.win.y, x1 - x0, y1 - y0]);
            }
        }
        let shader = Shader::of(pipe, u.m[0]);
        let uni = self.push_uni(u);
        let grade = matches!(pipe, Pipe::GradeAdd | Pipe::GradeOver | Pipe::GradeCopy).then(|| self.p.grade_empty.clone());
        self.ops.push(Op { target: t.id, view: t.view.clone(), size, clear, draw: Some(Draw { shader, bind, grade, uni, scissor }) });
    }

    /// 色補正の描画（`fs_grade`）: グレードのプログラムを付ける
    #[allow(clippy::too_many_arguments)]
    fn op_grade(&mut self, t: &Target, pipe: Pipe, view: &wgpu::TextureView, u: Uni, g: Option<&lemonteavideo_core::grade::Program>, clear: bool) {
        let d = self.p.dummy.clone();
        self.op(t, pipe, [view, &d, &d], u, None, clear);
        if let Some(d) = self.ops.last_mut().and_then(|o| o.draw.as_mut()) {
            d.shader.1 = grade_kind(u.m[0] & 2 != 0, g);
        }
        let Some(g) = g else { return };
        let key = g.id;
        if !self.grade_cache.contains_key(&key) {
            if self.grade_cache.len() >= 32 {
                self.grade_cache.clear();
            }
            let bytes: Vec<u8> = g.data.iter().flat_map(|v| v.to_le_bytes()).collect();
            let b = self.gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("compose grade program"), size: bytes.len() as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            self.gpu.queue.write_buffer(&b, 0, &bytes);
            let bind = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("compose grade program"), layout: &self.p.grade_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: b.as_entire_binding() }] });
            self.grade_cache.insert(key, bind);
        }
        let bind = self.grade_cache[&key].clone();
        if let Some(Draw { grade, .. }) = self.ops.last_mut().and_then(|o| o.draw.as_mut()) {
            *grade = Some(bind);
        }
    }

    /// 数の並びを、シェーダーが読む表（group 2）にする
    fn table(&self, data: &[f32]) -> wgpu::BindGroup {
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        let b = self.gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("compose table"), size: bytes.len() as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        self.gpu.queue.write_buffer(&b, 0, &bytes);
        self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("compose table"), layout: &self.p.grade_layout, entries: &[wgpu::BindGroupEntry { binding: 0, resource: b.as_entire_binding() }] })
    }

    /// 素材の RGBA8（ストレートアルファ）を送ってプリマルチプライドに変換した画像を作る
    /// 色送りの途中の文字のテクスチャ（同じ鍵なら使い回す。数が増えたら捨てる）
    fn live_text(&mut self, key: &str, img: &RgbaImage) -> Arc<Target> {
        if let Some(t) = self.live_texts.get(key) {
            return t.clone();
        }
        if self.live_texts.len() >= 16 {
            self.live_texts.clear();
        }
        let t = self.upload_rgba(img);
        self.live_texts.insert(key.to_string(), t.clone());
        t
    }

    /// 毎フレーム変わる文字の画像（出し方・消し方の途中の字など。`LIVE_TEXT`）を、1 枚に並べて、まとめて送って変換する。返すのは、字ごとの、
    /// 並べた画像と、その中の位置（ほかの字は None）。字ごとに画像を作って送ると、1 フレームに 20 枚以上も作ることになり、古い内蔵 GPU の
    /// ドライバーでは、それだけで 50 ミリ秒ほどかかる
    fn live_sheet(&mut self, items: &[crate::compose::UnitItem]) -> Vec<Option<(Arc<Target>, (u32, u32))>> {
        let mut out = vec![None; items.len()];
        let fits = |i: &RgbaImage| !i.deep && (1..=self.max).contains(&i.w) && (1..=self.max).contains(&i.h);
        let live: Vec<_> = items.iter().enumerate().filter(|(_, i)| !self.banded && i.0.starts_with(crate::compose::LIVE_TEXT) && fits(&i.1)).map(|(n, i)| (n, i.1.w, i.1.h)).collect();
        for ((w, h), list) in shelves(&live, self.max) {
            let row = w as usize * 4;
            let joined;
            let data = match list[..] {
                [(n, _)] => &items[n].1.data[..],
                _ => {
                    let mut v = vec![0u8; row * h as usize];
                    for (n, (x, y)) in &list {
                        let img = &items[*n].1;
                        let line = img.w as usize * 4;
                        for (j, s) in img.data.chunks_exact(line).enumerate() {
                            let at = (*y as usize + j) * row + *x as usize * 4;
                            v[at..at + line].copy_from_slice(s);
                        }
                    }
                    joined = v;
                    &joined[..]
                }
            };
            let all = Win { x: 0, y: 0, w, h };
            let src = self.send_part(data, row, 4, all, wgpu::TextureFormat::Rgba8Unorm, None);
            let conv = self.scratch(w, h, self.p.float, true).1;
            let d = self.p.dummy.clone();
            self.op(&conv, Pipe::Convert, [&src.view, &d, &d], Uni { o: [0.0, 0.0, w as f32, h as f32], ..Default::default() }, Some([0, 0, w, h]), true);
            for (n, at) in list {
                out[n] = Some((conv.clone(), at));
            }
        }
        out
    }

    /// アニメーションの絵を送って覚えておく。合わせて `TEXT_CACHE_BYTES` を超えたら、使っていないものから捨てる
    fn keep_picture(&mut self, key: &str, pic: &crate::vector::Picture) {
        let (now, img) = (self.frame, &pic.img);
        let bytes = |t: &Target| t.w as usize * t.h as usize * 8;
        let mut total = self.pictures.values().map(|(t, ..)| bytes(t)).sum::<usize>() + img.w as usize * img.h as usize * 8;
        while total > crate::compose::TEXT_CACHE_BYTES {
            let Some(k) = self.pictures.iter().filter(|(_, (.., last))| *last < now).min_by_key(|(_, (.., last))| *last).map(|(k, _)| k.clone()) else { break };
            total -= self.pictures.remove(&k).map_or(0, |(t, ..)| bytes(&t));
        }
        let t = self.upload_rgba(img);
        self.pictures.insert(key.to_string(), (t.clone(), fit_placement(pic.place(), img, &t), now));
    }

    /// GPU のテクスチャの上限より大きい画像（大きく拡大した文字など）は縮めて送る（置くときに `fit_placement` で大きさを戻す）
    fn upload_rgba(&mut self, img: &RgbaImage) -> Arc<Target> {
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        let small = (img.w > max || img.h > max).then(|| shrink(img, max));
        let img = small.as_ref().unwrap_or(img);
        // 16 ビットの画像（HDR のタイムラインの静止画）は 16-bit float の面に
        let tex = if img.deep {
            let tex = self.plane(img.w, img.h, wgpu::TextureFormat::Rgba16Float);
            let half = to_f16(&img.data, |v| f16_bits(v as f32 / 65535.0));
            self.write_plane(&tex, &half, img.w * 8);
            tex
        } else {
            let tex = self.plane(img.w, img.h, wgpu::TextureFormat::Rgba8Unorm);
            self.write_plane(&tex, &img.data, img.w * 4);
            tex
        };
        let conv = self.target(img.w, img.h, "compose rgba");
        let view = tex.create_view(&Default::default());
        let d = self.p.dummy.clone();
        self.op(&conv, Pipe::Convert, [&view, &d, &d], Uni { o: [0.0, 0.0, img.w as f32, img.h as f32], ..Default::default() }, None, true);
        conv
    }

    /// 送ってある静止画（使った印を付ける）
    fn still(&mut self, key: &str) -> Option<Arc<Target>> {
        let now = self.frame;
        let (t, last) = self.stills.get_mut(key)?;
        *last = now;
        Some(t.clone())
    }

    /// しばらく使っていない静止画のテクスチャを捨てる。合わせて `STILL_CACHE_BYTES` を超えるなら、前のフレームで使っていないものを古い順に
    /// （写真の多いスライドショーで GPU のメモリが埋まり、CPU の合成に落ちていた）
    fn drop_stills(&mut self) {
        let now = self.frame;
        self.stills.retain(|_, (_, last)| now.saturating_sub(*last) <= crate::compose::CURSOR_DROP_AFTER);
        let bytes = |t: &Target| t.w as u64 * t.h as u64 * 8;
        let mut total: u64 = self.stills.values().map(|(t, _)| bytes(t)).sum();
        while total > STILL_CACHE_BYTES {
            let Some(k) = self.stills.iter().filter(|(_, (_, last))| last + 1 < now).min_by_key(|(_, (_, last))| *last).map(|(k, _)| k.clone()) else { break };
            total -= self.stills.remove(&k).map_or(0, |(t, _)| bytes(&t));
        }
    }

    /// 動画のフレームを送って変換し、画面（`sw` x `sh`）より小さければ画面に収まる大きさまで拡大する（同じフレームなら前の結果を使う）
    fn upload_video(&mut self, key: (String, usize), f: &lemonteavideo_media::video::Frame, sw: u32, sh: u32) -> Arc<Target> {
        let conv = self.convert_video(&key, f);
        // CPU の合成でデコーダーが出す大きさと同じ大きさにする（`Sources::open_video`: 読む枠（素材の解像度までの倍）より
        // 小さい素材は、枠ではなく画面の大きさまで拡大する。枠まで拡大すると、プロキシを 8K の枠の浮動小数の画像に毎フレーム
        // 拡大してから縮めていた）
        let (fw, fh) = shown_size((f.width, f.height), sw, sh);
        if (fw, fh) == (f.width, f.height) {
            return conv;
        }
        let v = self.videos.get(&key).unwrap();
        if let Some((t, pts)) = &v.scaled {
            if t.w == fw && t.h == fh && *pts == f.pts_secs {
                return t.clone();
            }
        }
        let t = match &v.scaled {
            Some((t, _)) if t.w == fw && t.h == fh => t.clone(),
            _ => self.target(fw, fh, "compose scaled"),
        };
        let d = self.p.dummy.clone();
        let u = Uni { b: [f.width as f32, f.height as f32, fw as f32, fh as f32], o: [0.0, 0.0, fw as f32, fh as f32], ..Default::default() };
        self.op(&t, Pipe::Scale, [&conv.view, &d, &d], u, None, true);
        self.videos.get_mut(&key).unwrap().scaled = Some((t.clone(), f.pts_secs));
        t
    }

    /// 帯ごとに使い回す、`w` x `h` 以上の画像（`render`: 描き先にも使う。作業の画像の形式）。同じ帯の中で使ったものは貸さない
    fn scratch(&mut self, w: u32, h: u32, format: wgpu::TextureFormat, render: bool) -> (wgpu::Texture, Arc<Target>) {
        // 帯ごとに少しずつ違う大きさで作り直さないように、256 の倍数に広げる
        let up = |v: u32| v.next_multiple_of(256).min(self.max.max(v));
        let (w, h) = (up(w), up(h));
        let (now, frame) = (self.serial, self.frame);
        // 入るものの中で、いちばん小さいもの（ずっと大きいものは使わない。塗りつぶすのが無駄なので）
        let most = 4 * w as u64 * h as u64;
        let fits = |s: &&mut Scratch| s.last != now && s.format == format && s.target.w >= w && s.target.h >= h && s.area() <= most && s.tex.usage().contains(wgpu::TextureUsages::RENDER_ATTACHMENT) == render;
        if let Some(s) = self.scratch.iter_mut().filter(fits).min_by_key(|s| s.area()) {
            (s.last, s.seen) = (now, frame);
            return (s.tex.clone(), s.target.clone());
        }
        let tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("compose band source"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | if render { wgpu::TextureUsages::RENDER_ATTACHMENT } else { wgpu::TextureUsages::COPY_DST },
            view_formats: &[],
        });
        let target = Arc::new(Target { id: self.new_id(), view: tex.create_view(&Default::default()), w, h });
        self.scratch.push(Scratch { tex: tex.clone(), target: target.clone(), format, last: now, seen: frame });
        (tex, target)
    }

    /// 本体のメモリの面 `data`（1 行 `row` バイト、1 画素 `px` バイト）のうち、範囲 `c` だけを使い回しの画像に送る。
    /// `half`: 16 ビットの値を 16-bit float のビットに直すもの（なければそのまま）
    fn send_part(&mut self, data: &[u8], row: usize, px: usize, c: Win, format: wgpu::TextureFormat, half: Option<fn(u16) -> u16>) -> Arc<Target> {
        let (tex, t) = self.scratch(c.w, c.h, format, false);
        let (x, y, w, h) = (c.x as usize, c.y as usize, c.w as usize, c.h as usize);
        let (buf, start, stride);
        let src = match half {
            Some(f) => {
                use rayon::prelude::*;
                let mut v = vec![0u8; w * px * h];
                v.par_chunks_mut(w * px).enumerate().for_each(|(i, o)| {
                    let at = (y + i) * row + x * px;
                    for (o, d) in o.chunks_exact_mut(2).zip(data[at..at + w * px].chunks_exact(2)) {
                        o.copy_from_slice(&f(u16::from_le_bytes([d[0], d[1]])).to_le_bytes());
                    }
                });
                buf = v;
                (start, stride) = (0, w * px);
                &buf[..]
            }
            None => {
                (start, stride) = (y * row + x * px, row);
                data
            }
        };
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &src[start..start + stride * (h - 1) + w * px],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride as u32), rows_per_image: Some(c.h) },
            wgpu::Extent3d { width: c.w, height: c.h, depth_or_array_layers: 1 },
        );
        t
    }

    /// 帯に分けた合成: 上限を超える画像 `img` のうち、範囲 `rect` だけを送って変換する。`key` があれば、GPU のメモリに余裕のある間は
    /// 次のフレームでも使う
    fn rgba_window(&mut self, key: Option<&str>, img: &RgbaImage, rect: Win) -> Arc<Target> {
        let key = key.map(|k| format!("{k}\u{0}@{},{},{},{}", rect.x, rect.y, rect.w, rect.h));
        if let Some(t) = key.as_deref().and_then(|k| self.still(k)) {
            return t;
        }
        let row = img.w as usize * if img.deep { 8 } else { 4 };
        let src = if img.deep {
            self.send_part(&img.data, row, 8, rect, wgpu::TextureFormat::Rgba16Float, Some(|v| f16_bits(v as f32 / 65535.0)))
        } else {
            self.send_part(&img.data, row, 4, rect, wgpu::TextureFormat::Rgba8Unorm, None)
        };
        let bytes = |w: u32, h: u32| w as u64 * h as u64 * 8;
        let room = self.stills.values().map(|(t, _)| bytes(t.w, t.h)).sum::<u64>() + bytes(rect.w, rect.h) <= STILL_CACHE_BYTES;
        let conv = match key.filter(|_| room) {
            Some(k) => {
                let t = self.target(rect.w, rect.h, "compose rgba part");
                self.stills.insert(k, (t.clone(), self.frame));
                t
            }
            None => self.scratch(rect.w, rect.h, self.p.float, true).1,
        };
        let d = self.p.dummy.clone();
        self.op(&conv, Pipe::Convert, [&src.view, &d, &d], Uni { o: [0.0, 0.0, rect.w as f32, rect.h as f32], ..Default::default() }, Some([0, 0, rect.w, rect.h]), true);
        conv
    }

    /// 帯に分けた合成: 動画のフレームを `shown` の大きさで見せるときの、範囲 `rect` だけを変換（と拡大）した画像と、
    /// その左上（見せる大きさの座標。GPU の上で組んだ 1 枚の画像は全体を変換するので (0, 0)）
    fn video_window(&mut self, key: (String, usize), src: WinSrc, shown: (u32, u32), rect: Win) -> Result<(Arc<Target>, (u32, u32))> {
        rect.check(self.max)?;
        let (sw, sh) = match &src {
            WinSrc::Frame(f) => (f.width, f.height),
            WinSrc::Parts(p) => p.size,
        };
        let whole = match &src {
            WinSrc::Frame(f) => f.gpu.is_some() || (sw <= self.max && sh <= self.max),
            WinSrc::Parts(_) => false,
        };
        if shown == (sw, sh) {
            return match src {
                WinSrc::Frame(f) if whole => Ok((self.convert_video(&key, f), (0, 0))),
                src => Ok((self.convert_window(src, rect)?, (rect.x, rect.y))),
            };
        }
        // 拡大: 元の画像の要る範囲（バイキュービックの 4 画素と余裕）
        let (kx, ky) = (sw as f64 / shown.0 as f64, sh as f64 / shown.1 as f64);
        let cut = |a: u32, n: u32, k: f64, full: u32| {
            let lo = (((a as f64 * k).floor() - 4.0).max(0.0) as u32).min(full.saturating_sub(2)) & !1;
            let hi = (((a + n) as f64 * k).ceil() as u32 + 4).next_multiple_of(2).min(full);
            (lo, hi.max(lo + 1) - lo)
        };
        let ((x, w), (y, h)) = (cut(rect.x, rect.w, kx, sw), cut(rect.y, rect.h, ky, sh));
        let (conv, org) = match src {
            WinSrc::Frame(f) if whole => (self.convert_video(&key, f), (0, 0)),
            src => (self.convert_window(src, Win { x, y, w, h })?, (x, y)),
        };
        let out = self.scratch(rect.w, rect.h, self.p.float, true).1;
        let d = self.p.dummy.clone();
        let u = Uni { b: [sw as f32, sh as f32, shown.0 as f32, shown.1 as f32], d: [org.0 as f32, org.1 as f32, 0.0, 0.0], o: [rect.x as f32, rect.y as f32, shown.0 as f32, shown.1 as f32], ..Default::default() };
        self.op(&out, Pipe::Scale, [&conv.view, &d, &d], u, Some([0, 0, rect.w, rect.h]), true);
        Ok((out, (rect.x, rect.y)))
    }

    /// 動画のフレームの範囲 `c` だけを、プリマルチプライドの RGBA に変換する（`fs_convert_win`）
    fn convert_window(&mut self, src: WinSrc, c: Win) -> Result<Arc<Target>> {
        c.check(self.max)?;
        let out = self.scratch(c.w, c.h, self.p.float, true).1;
        let (kr, kb) = matrix_k(self.matrix);
        let d = self.p.dummy.clone();
        let base = Uni { a: [kr, kb, 1.0 - kr - kb, 0.0], g: [c.x as f32, c.y as f32, 0.0, 0.0], o: [0.0, 0.0, c.w as f32, c.h as f32], ..Default::default() };
        let v4 = |w: Win| [w.x as f32, w.y as f32, w.w as f32, w.h as f32];
        match src {
            WinSrc::Frame(f) => {
                let (w, h, deep) = (f.width as usize, f.height as usize, f.format.is_deep());
                let org = [c.x as f32, c.y as f32, 0.0, 0.0];
                if f.format.is_rgba() {
                    let t = if deep {
                        self.send_part(&f.data, w * 8, 8, c, wgpu::TextureFormat::Rgba16Float, Some(|v| f16_bits(v as f32 / 65535.0)))
                    } else {
                        self.send_part(&f.data, w * 4, 4, c, wgpu::TextureFormat::Rgba8Unorm, None)
                    };
                    self.op(&out, Pipe::ConvertWin, [&t.view, &d, &d], Uni { d: org, ..base }, Some([0, 0, c.w, c.h]), true);
                    return Ok(out);
                }
                let (dx, dy) = f.format.chroma_div();
                let (cw, ch) = (w / dx, h / dy);
                let b = f.format.sample_bytes();
                let (pf, half): (_, Option<fn(u16) -> u16>) = if deep { (wgpu::TextureFormat::R16Float, Some(int_f16_bits)) } else { (wgpu::TextureFormat::R8Unorm, None) };
                // 色差は補間で隣の画素も読む
                let cut = |a: u32, n: u32, k: usize, full: usize| {
                    let lo = (a as usize / k).saturating_sub(1);
                    (lo as u32, (((a + n) as usize).div_ceil(k) + 1).min(full) as u32 - lo as u32)
                };
                let ((cx, cpw), (cy, cph)) = (cut(c.x, c.w, dx, cw), cut(c.y, c.h, dy, ch));
                let cr = Win { x: cx, y: cy, w: cpw, h: cph };
                let (ylen, clen) = (w * h * b, cw * ch * b);
                let y = self.send_part(&f.data[..ylen], w * b, b, c, pf, half);
                let u = self.send_part(&f.data[ylen..ylen + clen], cw * b, b, cr, pf, half);
                let v = self.send_part(&f.data[ylen + clen..ylen + 2 * clen], cw * b, b, cr, pf, half);
                let kind = match f.format.with_depth(false) {
                    OutFormat::Yuv420p => 1,
                    OutFormat::Yuv444p => 2,
                    _ => 3,
                };
                let u4 = Uni { c: [if deep { 0.25 } else { 255.0 }, 0.0, 0.0, 0.0], m: [kind, 0, 0, 0], d: org, e: v4(cr), h: [cw as f32, ch as f32, 0.0, 0.0], ..base };
                self.op(&out, Pipe::ConvertWin, [&y.view, &u.view, &v.view], u4, Some([0, 0, c.w, c.h]), true);
            }
            #[cfg(windows)]
            WinSrc::Parts(p) => {
                let scale = if p.format.is_deep() { 65535.0 / 64.0 * 0.25 } else { 255.0 };
                let mut views = Vec::new();
                for (r, img) in &p.parts {
                    let im = self.shared_image(img.as_ref()).ok_or_else(|| fail(tr!("ほかの装置の共有の画像です").into()))?;
                    views.push((*r, im.y_view.clone(), im.uv_view.clone()));
                }
                let half = |r: Win| Win { x: r.x / 2, y: r.y / 2, w: r.w / 2, h: r.h / 2 };
                self.clear(&out);
                for (i, (r, yv, uvv)) in views.iter().enumerate() {
                    let (x0, y0) = (c.x.max(r.x), c.y.max(r.y));
                    let (x1, y1) = ((c.x + c.w).min(r.x + r.w), (c.y + c.h).min(r.y + r.h));
                    if x0 >= x1 || y0 >= y1 {
                        continue;
                    }
                    let other = views.iter().enumerate().find(|(j, _)| *j != i).map(|(_, o)| o);
                    let u4 = Uni { c: [scale, 0.0, 0.0, 0.0], m: [1, 1, 0, 0], d: [r.x as f32, r.y as f32, 0.0, 0.0], e: v4(half(*r)), f: other.map_or([0.0; 4], |o| v4(half(o.0))), h: [(p.size.0 / 2) as f32, (p.size.1 / 2) as f32, 0.0, 0.0], ..base };
                    self.op(&out, Pipe::ConvertWin, [yv, uvv, other.map_or(&d, |o| &o.2)], u4, Some([x0 - c.x, y0 - c.y, x1 - x0, y1 - y0]), false);
                }
                self.shared_used.extend(p.parts.iter().map(|(_, i)| i.clone()));
                self.shared_frames += p.parts.len() as u64;
            }
            #[cfg(not(windows))]
            WinSrc::Parts(_) => return Err(fail(tr!("共有の画像は使えません").into())),
        }
        Ok(out)
    }

    /// 送った画像を置いて描く。帯に分けた合成で上限を超える画像は、帯に要る範囲だけを送る（それ以外は `whole` で全体を送る。
    /// 上限を超えていれば縮めて送り、元の大きさ・位置に置く）。`key` は送った範囲の使い回し用
    #[allow(clippy::too_many_arguments)]
    fn draw_rgba(&mut self, dst: &Target, key: Option<&str>, img: &RgbaImage, whole: impl FnOnce(&mut State) -> Arc<Target>, p: Placement, opacity: f32, mode: Pipe, region: Option<[f32; 4]>) -> Result<()> {
        if !self.oversize(img) {
            let t = whole(self);
            self.draw_image(dst, Img::whole(&t), fit_placement(p, img, &t), opacity, mode, region);
            return Ok(());
        }
        let Some(rect) = source_of(&p, img.w, img.h, self.geo.win, self.geo.w, self.geo.h, region) else { return Ok(()) };
        rect.check(self.max)?;
        let t = self.rgba_window(key, img, rect);
        self.draw_image(dst, Img { t: &t, org: (rect.x, rect.y), size: (img.w, img.h), at: (0, 0) }, p, opacity, mode, region);
        Ok(())
    }

    /// 帯に分けた合成で、範囲に分けて送る画像か
    fn oversize(&self, img: &RgbaImage) -> bool {
        self.banded && img.w.max(img.h) > self.max
    }

    /// 動画のフレームを送ってプリマルチプライドの RGBA に変換する（同じフレームなら前の結果を使う）
    fn convert_video(&mut self, key: &(String, usize), f: &lemonteavideo_media::video::Frame) -> Arc<Target> {
        if f.gpu.is_some() {
            return self.convert_shared(key, f);
        }
        let key = key.clone();
        let (w, h) = (f.width, f.height);
        let fresh = self.videos.get(&key).is_some_and(|v| v.fmt == f.format && v.w == w && v.h == h && !v.planes.is_empty());
        if fresh && self.videos[&key].pts == f.pts_secs {
            return self.videos[&key].conv.clone();
        }
        if !fresh {
            // 10 ビット以上は 16-bit float の面に（YUV は 0〜1023 の値のまま、RGBA は 0〜1 にして）
            let deep = f.format.is_deep();
            let planes = if f.format.is_rgba() {
                vec![self.plane(w, h, if deep { wgpu::TextureFormat::Rgba16Float } else { wgpu::TextureFormat::Rgba8Unorm })]
            } else {
                let (dx, dy) = f.format.chroma_div();
                let (cw, ch) = (w / dx as u32, h / dy as u32);
                let pf = if deep { wgpu::TextureFormat::R16Float } else { wgpu::TextureFormat::R8Unorm };
                vec![self.plane(w, h, pf), self.plane(cw, ch, pf), self.plane(cw, ch, pf)]
            };
            let conv = self.target(w, h, "compose video");
            self.videos.insert(key.clone(), VideoTex { fmt: f.format, w, h, planes, conv, pts: f64::NAN, scaled: None });
        }
        let v = &self.videos[&key];
        let (dx, dy) = f.format.chroma_div();
        let (cw, ch) = (w / dx as u32, h / dy as u32);
        let deep = f.format.is_deep();
        let kind = if f.format.is_rgba() {
            if deep {
                let half = to_f16(&f.data, |v| f16_bits(v as f32 / 65535.0));
                self.write_plane(&v.planes[0], &half, w * 8);
            } else {
                self.write_plane(&v.planes[0], &f.data, w * 4);
            }
            0
        } else {
            let (y, c) = ((w * h) as usize, (cw * ch) as usize);
            let b = f.format.sample_bytes();
            let data = if deep { std::borrow::Cow::Owned(to_f16(&f.data, int_f16_bits)) } else { std::borrow::Cow::Borrowed(&f.data[..]) };
            self.write_plane(&v.planes[0], &data[..y * b], w * b as u32);
            self.write_plane(&v.planes[1], &data[y * b..(y + c) * b], cw * b as u32);
            self.write_plane(&v.planes[2], &data[(y + c) * b..(y + 2 * c) * b], cw * b as u32);
            match f.format.with_depth(false) {
                OutFormat::Yuv420p => 1,
                OutFormat::Yuv444p => 2,
                _ => 3,
            }
        };
        let views: Vec<wgpu::TextureView> = v.planes.iter().map(|t| t.create_view(&Default::default())).collect();
        let conv = v.conv.clone();
        let d = self.p.dummy.clone();
        let (kr, kb) = matrix_k(self.matrix);
        // 値 → 0〜255 の目盛りにする倍率（8 ビットは 0〜1 で読めるので 255、10 ビットは値のまま読むので 1/4）
        let scale = if deep { 0.25 } else { 255.0 };
        let u = Uni { a: [kr, kb, 1.0 - kr - kb, 0.0], b: [w as f32, h as f32, cw.max(1) as f32, ch.max(1) as f32], c: [scale, 0.0, 0.0, 0.0], m: [kind, 0, 0, 0], o: [0.0, 0.0, w as f32, h as f32], ..Default::default() };
        self.op(&conv, Pipe::Convert, [&views[0], views.get(1).unwrap_or(&d), views.get(2).unwrap_or(&d)], u, None, true);
        self.videos.get_mut(&key).unwrap().pts = f.pts_secs;
        conv
    }

    /// この装置の置き場の共有の画像（ほかの装置のものなら None）
    #[cfg(windows)]
    fn shared_image<'a>(&self, img: &'a dyn lemonteavideo_media::gpu_share::SharedImage) -> Option<&'a crate::share::Image> {
        let im = img.as_any().downcast_ref::<crate::share::Image>()?;
        let mine = self.gpu.shared_sink()?;
        (im.pool == Arc::as_ptr(&mine) as *const () as usize).then_some(im)
    }

    /// GPU の上のフレーム（CUDA と共有した画像。NV12 / P010 の並び）を、送らずにそのまま読んで変換する
    fn convert_shared(&mut self, key: &(String, usize), f: &lemonteavideo_media::video::Frame) -> Arc<Target> {
        use lemonteavideo_media::gpu_share::GpuFrame;
        let key = key.clone();
        let (w, h) = (f.width, f.height);
        let fresh = self.videos.get(&key).is_some_and(|v| v.fmt == f.format && v.w == w && v.h == h && v.planes.is_empty());
        if fresh && self.videos[&key].pts == f.pts_secs {
            return self.videos[&key].conv.clone();
        }
        if !fresh {
            let conv = self.target(w, h, "compose video");
            self.videos.insert(key.clone(), VideoTex { fmt: f.format, w, h, planes: Vec::new(), conv, pts: f64::NAN, scaled: None });
        }
        let conv = self.videos[&key].conv.clone();
        let img = match &f.gpu {
            Some(GpuFrame::Shared(i)) => i.clone(),
            _ => {
                // タイルのデコーダーの CUDA のフレームは合成に来ない（`TileSet` が組むか CPU へ取り出す）
                eprintln!("合成に渡せない GPU のフレームです");
                return conv;
            }
        };
        #[cfg(windows)]
        {
            let Some(im) = self.shared_image(img.as_ref()) else {
                eprintln!("ほかの装置の共有の画像です");
                return conv;
            };
            let (yv, uvv) = (im.y_view.clone(), im.uv_view.clone());
            let d = self.p.dummy.clone();
            let (kr, kb) = matrix_k(self.matrix);
            // 値 → 0〜255 の目盛りにする倍率: 8 ビットは 0〜1 で読めるので 255。10 ビット（P010）は 16 ビットの上位 10 ビットで、
            // R16Unorm で読むと 値×64/65535 になるので、65535/64 で 0〜1023 に戻してから 1/4
            let scale = if f.format.is_deep() { 65535.0 / 64.0 * 0.25 } else { 255.0 };
            let u = Uni { a: [kr, kb, 1.0 - kr - kb, 0.0], b: [w as f32, h as f32, (w / 2).max(1) as f32, (h / 2).max(1) as f32], c: [scale, 0.0, 0.0, 0.0], m: [1, 1, 0, 0], o: [0.0, 0.0, w as f32, h as f32], ..Default::default() };
            self.op(&conv, Pipe::Convert, [&yv, &uvv, &d], u, None, true);
        }
        self.shared_used.push(img);
        self.shared_frames += 1;
        self.videos.get_mut(&key).unwrap().pts = f.pts_secs;
        conv
    }

    /// 画像を配置して描く（CPU の `draw_image` と同じ範囲・同じ式）
    #[allow(clippy::too_many_arguments)]
    fn draw_image(&mut self, dst: &Target, img: Img, p: Placement, opacity: f32, mode: Pipe, region: Option<[f32; 4]>) {
        let (w, h) = (self.geo.w, self.geo.h);
        let (iw, ih) = (img.size.0 as f64, img.size.1 as f64);
        let (x0, y0, x1, y1) = p.bounds(iw, ih);
        let [rx0, ry0, rx1, ry1] = region.map(|r| r.map(|v| v.clamp(0.0, 1.0) as f64)).unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let bx0 = x0.floor().max(0.0).max((rx0 * w as f64).round()) as u32;
        let by0 = y0.floor().max(0.0).max((ry0 * h as f64).round()) as u32;
        let bx1 = x1.ceil().min(w as f64).min((rx1 * w as f64).round()) as u32;
        let by1 = y1.ceil().min(h as f64).min((ry1 * h as f64).round()) as u32;
        if bx0 >= bx1 || by0 >= by1 || p.empty() {
            return;
        }
        let sy = p.scale * p.ay;
        // 表示比率で縮める向きは多タップの平均（CPU の `draw_image` と同じ。`Placement::taps`）
        let (nu, nv, fu, fv) = p.taps();
        let u = Uni {
            a: [p.cx as f32, p.cy as f32, p.cos as f32, p.sin as f32],
            b: [(1.0 / p.scale) as f32, iw as f32, ih as f32, opacity],
            c: [(1.0 / sy) as f32, p.scale as f32, sy.abs() as f32, 0.0],
            m: [0, nu, nv, 0],
            d: [fu as f32, fv as f32, img.org.0 as f32 - img.at.0 as f32, img.org.1 as f32 - img.at.1 as f32],
            ..Default::default()
        };
        let d = self.p.dummy.clone();
        self.op(dst, mode, [&img.t.view, &d, &d], u, Some([bx0, by0, bx1 - bx0, by1 - by0]), false);
    }

    /// 集めた命令を GPU に送る
    fn submit(&mut self, extra: impl FnOnce(&mut wgpu::CommandEncoder)) -> wgpu::SubmissionIndex {
        let need = self.uniforms.len().max(UNI_STRIDE);
        if self.ubuf.as_ref().is_none_or(|(_, size, _)| *size < need) {
            let size = need.next_power_of_two().max(UNI_STRIDE * 64);
            let buf = self.gpu.device.create_buffer(&wgpu::BufferDescriptor { label: Some("compose uniforms"), size: size as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            let bind = self.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("compose uniforms"),
                layout: &self.p.uni_layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &buf, offset: 0, size: std::num::NonZeroU64::new(UNI_SIZE as u64) }) }],
            });
            self.ubuf = Some((buf, size, bind));
        }
        let (buf, _, ubind) = self.ubuf.as_ref().unwrap();
        if !self.uniforms.is_empty() {
            self.gpu.queue.write_buffer(buf, 0, &self.uniforms);
        }
        let ops = gather(std::mem::take(&mut self.ops));
        // 裏で低い優先度で作っている途中のものを、急がずに待つことがないように
        let need: Vec<Shader> = ops.iter().filter_map(|o| o.draw.as_ref().map(|d| d.shader)).filter(|s| !self.p.ready(*s)).collect();
        if !need.is_empty() {
            self.p.make(&self.gpu.device, need.into_iter(), Need::Now);
        }
        self.last_bind = None;
        // 32-bit float の画像は、1 画素の仕事がおよそ倍
        let limit = if self.p.float == wgpu::TextureFormat::Rgba32Float { self.split / 2 } else { self.split };
        let new_enc = |g: &Gpu| g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("compose") });
        let mut enc = new_enc(&self.gpu);
        for (n, passes) in split_ops(&ops, limit.max(1)).into_iter().enumerate() {
            if n > 0 {
                // ここまでを先に出す（描いた画像の中身は、次の submit でそのまま読める・描き足せる）
                self.gpu.submit(std::mem::replace(&mut enc, new_enc(&self.gpu)));
                self.submits += 1;
            }
            for p in passes {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &ops[p.op].view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: if p.clear { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load }, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                // 前の命令と同じものは、設定し直さない
                let mut last: Option<&Draw> = None;
                for (k, [x, y, w, h]) in p.draws {
                    let Some(d) = &ops[k].draw else { continue };
                    if last.is_none_or(|l| l.shader != d.shader) {
                        pass.set_pipeline(self.p.get(&self.gpu.device, d.shader));
                        self.draws[1] += 1;
                    }
                    pass.set_bind_group(0, ubind, &[d.uni]);
                    if last.is_none_or(|l| l.bind != d.bind) {
                        pass.set_bind_group(1, &d.bind, &[]);
                    }
                    if let Some(g) = &d.grade {
                        pass.set_bind_group(2, g, &[]);
                    }
                    pass.set_scissor_rect(x, y, w, h);
                    pass.draw(0..3, 0..1);
                    self.draws[0] += 1;
                    last = Some(d);
                }
            }
        }
        extra(&mut enc);
        self.gpu.busy();
        self.submits += 1;
        self.gpu.submit(enc)
    }
}

/// 動画のフレーム（`size`）を見せる大きさ: 画面（`sw` x `sh`）より小さければ、画面に収まる大きさまで拡大する
fn shown_size(size: (u32, u32), sw: u32, sh: u32) -> (u32, u32) {
    if size.0 < sw && size.1 < sh { lemonteavideo_media::video::fit_ex(size.0, size.1, sw, sh, true) } else { size }
}

/// 16 ビット（リトルエンディアン）の値を 16-bit float のビットに変える
fn to_f16(data: &[u8], f: impl Fn(u16) -> u16 + Sync) -> Vec<u8> {
    use rayon::prelude::*;
    let mut out = vec![0u8; data.len()];
    out.par_chunks_mut(2 * 4096).zip(data.par_chunks(2 * 4096)).for_each(|(o, d)| {
        for (o, d) in o.chunks_mut(2).zip(d.chunks(2)) {
            o.copy_from_slice(&f(u16::from_le_bytes([d[0], d[1]])).to_le_bytes());
        }
    });
    out
}

/// 整数（0〜2047 は誤差なく表せる）を 16-bit float のビットに
fn int_f16_bits(n: u16) -> u16 {
    if n == 0 {
        return 0;
    }
    if n >= 2048 {
        return f16_bits(n as f32);
    }
    let e = 15 - n.leading_zeros() as u16; // 一番上の 1 の位置
    let man = ((n as u32) << (10 - e)) as u16 & 0x3ff;
    ((e + 15) << 10) | man
}

/// f32 を 16-bit float のビットに（最も近い値。範囲の外は無限大）
fn f16_bits(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let man = b & 0x7f_ffff;
    if exp >= 31 {
        return sign | 0x7c00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - exp) as u32;
        let r = (m >> shift) + ((m >> (shift - 1)) & 1);
        return sign | r as u16;
    }
    let r = ((exp as u32) << 10 | (man >> 13)) + ((man >> 12) & 1);
    sign | r as u16
}

/// 行列の係数 (kr, kb)
fn matrix_k(m: Matrix) -> (f32, f32) {
    match m {
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt2020 => (0.2627, 0.0593),
    }
}

/// 1 段を合成して `st.levels[depth].canvas` に置く（CPU の `Compositor::compose` と同じ流れ）
#[allow(clippy::too_many_arguments)]
fn compose_level(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, fit: (f64, f64), frames: &[TrackFrame], need: Win) -> Result<()> {
    // 作業の画像の範囲。帯に分けるときは、範囲 `need` を作るのに要る所だけ
    let win = if st.banded { crate::bands::level_need(frames, need, w, h, unit, src.target) } else { Win::full(w, h) };
    if st.banded {
        win.check(st.max)?;
    }
    let outer = std::mem::replace(&mut st.geo, Geo { win, w, h });
    let r = compose_in(src, st, prof, depth, w, h, unit, fit, frames);
    st.geo = outer;
    r
}

/// `compose_level` の中身（`st.geo` は、この段の範囲）
#[allow(clippy::too_many_arguments)]
fn compose_in(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, fit: (f64, f64), frames: &[TrackFrame]) -> Result<()> {
    let win = st.geo.win;
    let have = st.levels.get(depth).map(|l| (l.w, l.h));
    let small = |(a, b): (u32, u32)| if st.banded { a < win.w || b < win.h } else { (a, b) != (w, h) };
    if have.is_none_or(small) {
        // 帯に分けるときは、今までの範囲も入る大きさに（帯ごとに作り直さない）
        let old = have.filter(|_| st.banded).unwrap_or((0, 0));
        let (cw, ch) = (win.w.max(old.0), win.h.max(old.1));
        let peak = st.levels.get(depth).map_or((0, 0), |l| l.peak);
        let canvas = st.target(cw, ch, "compose canvas");
        let lv = Level { w: cw, h: ch, win, peak, fit, canvas, track: None, matte: None, shard: None, grade: None, fx: Vec::new(), blend: None, part: Vec::new(), mask: None, mask_key: None };
        if st.levels.len() <= depth {
            st.levels.push(lv);
        } else {
            st.levels[depth] = lv;
        }
    }
    let lv = &mut st.levels[depth];
    (lv.fit, lv.win) = (fit, win);
    lv.mask_key = None;
    lv.peak = (lv.peak.0.max(win.w), lv.peak.1.max(win.h));
    let mut canvas = st.levels[depth].canvas.clone();
    st.clear(&canvas);
    for (ti, f) in frames.iter().enumerate() {
        let bm = crate::compose::track_blend(f);
        // 中間の画像が要らない場合は直接キャンバスへ（一番下のトラック、またはレイヤーが 1 つでマットなし）
        if f.matte.is_none() && bm == 0 && (ti == 0 || f.layers.len() == 1) {
            let mode = if ti == 0 { Pipe::DrawAdd } else { Pipe::DrawOver };
            for (i, l) in f.layers.iter().enumerate() {
                // 1 つ目は何もない所に描くので over と同じ（文字のまとまりどうしが重なる所を足し込まない）
                draw_layer(src, st, prof, depth, w, h, unit, &canvas, l, if i == 0 { Pipe::DrawOver } else { mode })?;
            }
            continue;
        }
        if st.levels[depth].track.is_none() {
            st.levels[depth].track = Some(st.level_target(depth, "compose track"));
        }
        let track = st.levels[depth].track.clone().unwrap();
        st.clear(&track);
        for (i, l) in f.layers.iter().enumerate() {
            draw_layer(src, st, prof, depth, w, h, unit, &track, l, if i == 0 { Pipe::DrawOver } else { Pipe::DrawAdd })?;
        }
        let mut mode = 0;
        let mut matte_view = st.p.dummy.clone();
        if let Some((ml, mm)) = &f.matte {
            if st.levels[depth].matte.is_none() {
                st.levels[depth].matte = Some(st.level_target(depth, "compose matte"));
            }
            let matte = st.levels[depth].matte.clone().unwrap();
            st.clear(&matte);
            for (i, l) in ml.iter().enumerate() {
                draw_layer(src, st, prof, depth, w, h, unit, &matte, l, if i == 0 { Pipe::DrawOver } else { Pipe::DrawAdd })?;
            }
            mode = match mm {
                MatteMode::Alpha => 1,
                MatteMode::AlphaInverted => 2,
                MatteMode::Luma => 3,
                MatteMode::LumaInverted => 4,
                MatteMode::LumaOnBlack => 5,
                MatteMode::LumaPremultiplied => 6,
            };
            matte_view = matte.view.clone();
        }
        let d = st.p.dummy.clone();
        // タイムラインの SDR の白の信号の値とルマの係数（合成モード・ルマのマット。A83）
        let bp = src.target.blend_params();
        let on_black = src.target.on_black_power();
        if bm == 0 {
            st.op(&canvas, Pipe::Track, [&track.view, &matte_view, &d], Uni { m: [mode, 0, 0, 0], a: bp, b: [0.0, 0.0, on_black, 0.0], ..Default::default() }, None, false);
        } else {
            // 合成モード: 下の絵を読みながら別の画像に書き、キャンバスと入れ替える
            if st.levels[depth].blend.is_none() {
                st.levels[depth].blend = Some(st.level_target(depth, "compose blend"));
            }
            let out = st.levels[depth].blend.clone().unwrap();
            // 下の映像を読む文字（100 番台）: b = (しきい値, やわらかさ, 黒背景の録画のマットのべき)、c = 暗い所の色、d = 明るい所の色
            let (th, soft, dark, bright) = crate::compose::track_backdrop(f, src.target);
            st.op(&out, Pipe::Blend, [&track.view, &matte_view, &canvas.view], Uni { m: [mode, bm, 0, 0], a: bp, b: [th, soft, on_black, 0.0], c: dark, d: bright, ..Default::default() }, None, true);
            st.levels[depth].blend = Some(canvas.clone());
            st.levels[depth].canvas = out.clone();
            canvas = out;
        }
    }
    Ok(())
}

/// 映像のエフェクトの段を描く命令に（数の並びを a〜j に）
fn fx_uni(ps: &lemonteavideo_core::effects::Pass) -> Uni {
    let q = |i: usize| [ps.p[i], ps.p[i + 1], ps.p[i + 2], ps.p[i + 3]];
    Uni { a: q(0), b: q(4), c: q(8), d: q(12), e: q(16), f: q(20), g: q(24), h: q(28), i: q(32), j: q(36), m: [ps.op, 0, 0, 0], o: [0.0; 4], ..Default::default() }
}

/// VR の映像 `inner`（素材・グループ。元の大きさ `size`）の絵と、その大きさ。何も映らなければ None
/// `eye`: 片目ずつ描くとき（`draw_eye`）の、プラグインに渡す素材の両目の並び（立体でなければ `One`）と、右目か
#[allow(clippy::too_many_arguments)]
fn vr_source(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, inner: &LayerContent, size: (u32, u32), l: &Layer, eye: Option<(Eyes, bool)>) -> Result<Option<(Arc<Target>, u32, u32)>> {
    let (bw, bh) = crate::vrview::read_box(size);
    let tex = match inner {
        LayerContent::Media { media_id, time, still, .. } if !l.plugins.is_empty() => {
            let peak = l.grade_ctx.hdr_peak;
            let got = match eye {
                Some((eyes, right)) => src.plugin_for_eye(media_id, *time, *still, bw, bh, &l.plugins, peak, eyes, right)?,
                None => src.plugin_frame_once(media_id, *time, *still, bw, bh, &l.plugins, peak)?,
            };
            let Some((key, img, _)) = got else { return Ok(None) };
            match st.frame_tex.get(&key) {
                Some(t) => t.clone(),
                None => {
                    let t = st.upload_rgba(&img);
                    if st.banded {
                        st.frame_tex.insert(key, t.clone());
                    }
                    t
                }
            }
        }
        LayerContent::Media { media_id, still: true, .. } => match st.still(media_id) {
            Some(t) => t,
            None => {
                let img = src.still(media_id, bw, bh)?;
                let t = st.upload_rgba(&img);
                st.stills.insert(media_id.clone(), (t.clone(), st.frame));
                t
            }
        },
        LayerContent::Media { media_id, time, .. } => {
            let t0 = std::time::Instant::now();
            let (ci, _, frame) = src.video(media_id, *time, bw, bh, 1, 1)?;
            let tex = frame.map(|f| st.upload_video((media_id.clone(), ci), f, 1, 1));
            *prof += t0.elapsed().as_secs_f64();
            let Some(tex) = tex else { return Ok(None) };
            tex
        }
        LayerContent::Nested { frames, width, height } => {
            compose_level(src, st, prof, depth + 1, *width, *height, 1.0, (*width as f64, *height as f64), frames, Win::full(*width, *height))?;
            st.levels[depth + 1].canvas.clone()
        }
        _ => return Ok(None),
    };
    // グループの作業の画像は、帯に分けるときは要る大きさより大きいことがある
    let (iw, ih) = if let LayerContent::Nested { width, height, .. } = inner { (*width, *height) } else { (tex.w, tex.h) };
    Ok(Some((tex, iw, ih)))
}

/// VR のタイムラインに、絵 `tex`（`iw` x `ih`）を貼る（`fs_sphere`。`crate::sphere`）
fn draw_sphere(st: &mut State, dst: &Target, tex: &Target, shots: Vec<crate::sphere::Shot>, opacity: f32, mode: Pipe) {
    let pipe = if matches!(mode, Pipe::DrawAdd) { Pipe::SphereAdd } else { Pipe::SphereOver };
    for s in shots {
        let row = |i: usize, last: f32| [s.turn[i][0], s.turn[i][1], s.turn[i][2], last];
        let u = Uni { a: s.out, b: row(0, s.span), c: row(1, s.depth), d: row(2, opacity), e: s.part, m: [s.taps, s.globe as u32, s.around as u32, 0], ..Default::default() };
        let d = st.p.dummy.clone();
        st.op(dst, pipe, [&tex.view, &d, &d], u, Some(s.area), false);
    }
}

/// 粒 1 つを描く命令（`fs_decor`・`fs_window`）
fn sprite_uni(s: &crate::decor::Sprite, tone: &crate::decor::Tone) -> Uni {
    let [f, g, h] = tone.uniform();
    let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
    Uni { a: [s.at[0], s.at[1], s.alpha, s.soft], b: s.m, c: rgb(s.c0), d: rgb(s.c1), e: s.k, f, g, h, m: [s.shape, 0, 0, 0], ..Default::default() }
}

/// 画面全体の式を描く命令（`fs_field_mask`・`fs_field_light`）
fn field_uni(v: &crate::festive::Field, tone: &crate::decor::Tone) -> Uni {
    let q = |i: usize| [v.p[i], v.p[i + 1], v.p[i + 2], v.p[i + 3]];
    let [f, g, h] = tone.uniform();
    Uni { a: q(0), b: q(4), c: q(8), d: q(12), e: q(16), f, g, h, m: [v.kind, 0, 0, 0], ..Default::default() }
}

/// 粒を順に上に重ねる（CPU の `decor::draw` と同じ）。`region` は見える範囲（`Layer::region`）
fn draw_sprites(st: &mut State, dst: &Target, w: u32, h: u32, list: &[crate::decor::Sprite], tone: &crate::decor::Tone, region: Option<[f32; 4]>) {
    let f = |v: f32, n: u32| (v.clamp(0.0, 1.0) as f64 * n as f64).round() as u32;
    let clip = region.map_or([0, 0, w, h], |r| [f(r[0], w), f(r[1], h), f(r[2], w), f(r[3], h)]);
    for s in list {
        let Some(b) = s.bbox(w, h) else { continue };
        let b = [b[0].max(clip[0]), b[1].max(clip[1]), b[2].min(clip[2]), b[3].min(clip[3])];
        if b[0] < b[2] && b[1] < b[3] {
            let pipe = if crate::decor::shape::is_fruit(s.shape) { Pipe::Fruit } else { Pipe::Decor };
            st.op_bare(dst, pipe, sprite_uni(s, tone), Some([b[0], b[1], b[2] - b[0], b[3] - b[1]]), false);
        }
    }
}

/// 飾りのあるトランジションの途中の映像: 別の画像に描いて（エフェクト・色補正も掛けて）から、窓の形で切り分けて重ねる
/// （CPU の `Compositor::draw_reveal` と同じ）
#[allow(clippy::too_many_arguments)]
fn draw_reveal(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, dst: &Target, l: &Layer, mode: Pipe) -> Result<()> {
    let Some((r, rest)) = l.reveal.split_last() else { return Ok(()) };
    let inner = Layer { reveal: rest.to_vec(), ..l.clone() };
    let area = crate::wide::Area::of(r.view, w, h);
    let s = crate::festive::scene(r.kind, r.p, &area);
    if s.done && s.gain == [1.0, 1.0] {
        return if r.incoming { draw_layer(src, st, prof, depth, w, h, unit, dst, &inner, mode) } else { Ok(()) };
    }
    while st.levels[depth].part.len() <= rest.len() {
        let t = st.level_target(depth, "compose part");
        st.levels[depth].part.push(t);
    }
    let part = st.levels[depth].part[rest.len()].clone();
    st.clear(&part);
    draw_layer(src, st, prof, depth, w, h, unit, &part, &inner, Pipe::DrawOver)?;
    if crate::stage::mixes(r.kind) {
        // 万華鏡・水彩: 映像そのものを変えて足す
        let t = crate::stage::stage(r.kind, r.p, &area, &crate::decor::Tone::of(src.target));
        let d = st.p.dummy.clone();
        st.op(dst, if mode == Pipe::DrawOver { Pipe::MixOver } else { Pipe::MixAdd }, [&part.view, &d, &d], stage_uni(&t, r.incoming as u32), None, false);
        return Ok(());
    }
    // 窓の画像は、前後の映像で同じものを使う
    if st.levels[depth].mask.is_none() {
        st.levels[depth].mask = Some(st.level_target(depth, "compose mask"));
    }
    let mask = st.levels[depth].mask.clone().unwrap();
    let key = (r.kind, r.p.to_bits(), area);
    if st.levels[depth].mask_key != Some(key) {
        let none = crate::decor::Tone::of(crate::hdr::Target::of(lemonteavideo_core::ColorSpace::Bt709));
        match &s.field {
            Some(f) => st.op_bare(&mask, Pipe::FieldMask, field_uni(f, &none).on(&area, f.near), None, true),
            None => st.clear(&mask),
        }
        for v in &s.windows {
            if let Some(b) = v.bbox(w, h) {
                st.op_bare(&mask, Pipe::Window, sprite_uni(v, &none), Some([b[0], b[1], b[2] - b[0], b[3] - b[1]]), false);
            }
        }
        st.levels[depth].mask_key = Some(key);
    }
    let d = st.p.dummy.clone();
    let pipe = if mode == Pipe::DrawOver { Pipe::RevealOver } else { Pipe::RevealAdd };
    let u = Uni { a: [s.gain[r.incoming as usize], 0.0, 0.0, 0.0], m: [r.incoming as u32, s.done as u32, 0, 0], ..Default::default() };
    st.op(dst, pipe, [&part.view, &mask.view, &d], u, None, false);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_layer(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, dst: &Target, l: &Layer, mode: Pipe) -> Result<()> {
    if !l.reveal.is_empty() {
        return draw_reveal(src, st, prof, depth, w, h, unit, dst, l, mode);
    }
    let prog = crate::compose::post_program(l, w, h, unit, src.target);
    // プッシュのずらし: エフェクトがなければ変形の x に足して描く（CPU の `draw_layer` と同じ。A106）
    if l.push != 0.0 && prog.is_none() {
        return draw_layer(src, st, prof, depth, w, h, unit, dst, &crate::compose::pushed(l), mode);
    }
    // 映像のエフェクト: 作業の画像 0 に描いて（クロマキー・色補正も掛けて）から段を順に描き、結果を重ねる（CPU の `draw_layer` と同じ）。
    // ワイプの見える範囲・プッシュのずらしは、エフェクトを掛けた結果に掛ける（A106）
    if let Some(prog) = prog {
        let inner = crate::compose::fx_inner(l);
        let l_in = inner.as_ref().unwrap_or(l);
        let need = prog.buffers.max(1) as usize;
        while st.levels[depth].fx.len() < need {
            let t = st.level_target(depth, "compose fx");
            st.levels[depth].fx.push(t);
        }
        let bufs = st.levels[depth].fx.clone();
        let gp = crate::compose::layer_program(&st.view, l).filter(|p| !p.is_identity());
        if gp.is_some() || l.key.is_some() {
            if st.levels[depth].grade.is_none() {
                st.levels[depth].grade = Some(st.level_target(depth, "compose grade"));
            }
            let tmp = st.levels[depth].grade.clone().unwrap();
            st.clear(&tmp);
            draw_content(src, st, prof, depth, w, h, unit, &tmp, l_in, Pipe::DrawOver)?;
            let mut u = Uni::default();
            if gp.is_some() {
                u.a = [w as f32, h as f32, 0.0, 0.0];
                u.m[0] |= 1;
            }
            if let Some(k) = l.key {
                u.c = [k.uv[0], k.uv[1], k.near, k.soft];
                u.d = [k.spill, 0.0, 0.0, 0.0];
                u.m[0] |= 2;
            }
            st.op_grade(&bufs[0], Pipe::GradeCopy, &tmp.view, u, gp.as_deref(), true);
        } else {
            st.clear(&bufs[0]);
            draw_content(src, st, prof, depth, w, h, unit, &bufs[0], l_in, Pipe::DrawOver)?;
        }
        for ps in &prog.passes {
            let (a, b, out) = (bufs[ps.a as usize].clone(), bufs[ps.b as usize].clone(), bufs[ps.out as usize].clone());
            let d = st.p.dummy.clone();
            st.op(&out, fx_pipe(ps.op), [&a.view, &b.view, &d], fx_uni(ps), None, true);
        }
        let res = bufs[prog.result as usize].clone();
        match l.over {
            Some(p) => draw_over(st, dst, &res.view, w, h, p, src.target),
            None => {
                let img = Img { t: &res, org: (st.geo.win.x, st.geo.win.y), size: (w, h), at: (0, 0) };
                st.draw_image(dst, img, crate::compose::result_placement(l, unit, w, h), 1.0, mode, l.region);
            }
        }
        return Ok(());
    }
    // クロマキー・色補正: 別の画像に描いてから、掛けながら重ねる（CPU の `filter_px` と同じ）。ガラスが割れるときは掛けた絵を破片にする
    // 足し込むレイヤー（トランジションの相手）の文字のまとまりも、別の画像にまとめてから足す（重なる所を足し込まない）
    let units_add = mode == Pipe::DrawAdd && crate::compose::text_units(l);
    let graded = match (l.color.is_some() || l.key.is_some() || units_add).then_some(()) {
        Some(()) => {
            if st.levels[depth].grade.is_none() {
                st.levels[depth].grade = Some(st.level_target(depth, "compose grade"));
            }
            let tmp = st.levels[depth].grade.clone().unwrap();
            st.clear(&tmp);
            draw_content(src, st, prof, depth, w, h, unit, &tmp, l, Pipe::DrawOver)?;
            // m.x: 1 = 色補正（group 2 のプログラム。a.xy = 画面の大きさ）、2 = クロマキー（c・d）。両方なら 3
            let mut u = Uni::default();
            let gp = crate::compose::layer_program(&st.view, l).filter(|p| !p.is_identity());
            if gp.is_some() {
                u.a = [w as f32, h as f32, 0.0, 0.0];
                u.m[0] |= 1;
            }
            if let Some(k) = l.key {
                u.c = [k.uv[0], k.uv[1], k.near, k.soft];
                u.d = [k.spill, 0.0, 0.0, 0.0];
                u.m[0] |= 2;
            }
            if l.over.is_none() {
                let pipe = if mode == Pipe::DrawOver { Pipe::GradeOver } else { Pipe::GradeAdd };
                st.op_grade(dst, pipe, &tmp.view, u, gp.as_deref(), false);
                return Ok(());
            }
            Some((tmp, u, gp))
        }
        None => None,
    };
    // ガラスが割れる: 別の画像に描いてから、破片にして over で重ねる（CPU の `draw_shards` と同じ）
    if let Some(p) = l.over {
        if st.levels[depth].shard.is_none() {
            st.levels[depth].shard = Some(st.level_target(depth, "compose shard"));
        }
        let tmp = st.levels[depth].shard.clone().unwrap();
        match graded {
            Some((g, u, gp)) => {
                st.op_grade(&tmp, Pipe::GradeCopy, &g.view, u, gp.as_deref(), true);
            }
            None => {
                st.clear(&tmp);
                draw_content(src, st, prof, depth, w, h, unit, &tmp, l, Pipe::DrawOver)?;
            }
        }
        draw_over(st, dst, &tmp.view, w, h, p, src.target);
        return Ok(());
    }
    draw_content(src, st, prof, depth, w, h, unit, dst, l, mode)
}

/// 映像の形を変える式の値を渡す命令（`fs_stage`・`fs_mix`）。`side` は、次の映像なら 1（`fs_mix`）
fn stage_uni(s: &crate::stage::Stage, side: u32) -> Uni {
    let q = |i: usize| [s.p[i], s.p[i + 1], s.p[i + 2], s.p[i + 3]];
    let c = |i: usize| [s.paint[i][0], s.paint[i][1], s.paint[i][2], 0.0];
    Uni { a: q(0), b: q(4), c: q(8), d: q(12), e: q(16), f: c(0), g: c(1), h: c(2), i: c(3), m: [s.kind, side, 0, 0], ..Default::default() }.on(&s.area, 0.0)
}

/// 前の映像 `img` を形にして上に重ねる（CPU の `compose::draw_over` と同じ）
fn draw_over(st: &mut State, dst: &Target, img: &wgpu::TextureView, w: u32, h: u32, o: crate::timeline::Over, target: crate::hdr::Target) {
    if o.kind.is_shatter() {
        return draw_shards(st, dst, img, w, h, o, target);
    }
    let s = crate::stage::stage(o.kind, o.p, &crate::wide::Area::of(o.view, w, h), &crate::decor::Tone::of(target));
    let d = st.p.dummy.clone();
    let bind = st.bind([img, &d, &d]);
    let u = stage_uni(&s, 0);
    st.op_with(dst, Pipe::Stage, bind.clone(), u, None, false);
    for t in crate::stage::parts(&s) {
        let u = Uni { b: [s.p[4], s.p[5], t.soft, t.lift], c: [t.at[0], t.at[1], t.turn[0], t.turn[1]], d: [t.scale, t.cell[0], t.cell[1], s.p[15]], m: [t.shadow as u32, 0, 0, 0], ..u };
        let [x0, y0, x1, y1] = t.bbox;
        st.op_with(dst, Pipe::Part, bind.clone(), u, Some([x0, y0, x1 - x0, y1 - y0]), false);
    }
}

/// 割れた破片を順に重ねる（CPU の `draw_shards` と同じ）。`img` は割れる前の絵。破片の値は 1 つの表にまとめて渡す
fn draw_shards(st: &mut State, dst: &Target, img: &wgpu::TextureView, w: u32, h: u32, o: crate::timeline::Over, target: crate::hdr::Target) {
    let area = crate::wide::Area::of(o.view, w, h);
    let f = crate::shatter::frame(o.p, &area);
    let paint = crate::shatter::Paint::of(target);
    if f.shards.is_empty() {
        return;
    }
    let table = st.table(&f.shards.iter().flat_map(|s| s.pack()).collect::<Vec<f32>>());
    let d = st.p.dummy.clone();
    let bind = st.bind([img, &d, &d]);
    let rgb = |c: [f32; 3], a: f32| [c[0], c[1], c[2], a];
    let u = Uni { a: [f.impact[0], f.impact[1], f.px, f.diag], b: [f.flash, f.wave[0], f.wave[1], 0.0], c: rgb(paint.white, 0.0), d: rgb(paint.deep, 0.0), e: rgb(paint.rim, 0.0), ..Default::default() }.on(&area, 0.0);
    for (i, s) in f.shards.iter().enumerate() {
        if let Some([x0, y0, x1, y1]) = s.pixels(w, h) {
            // 帯の外の破片は積まれない（その前の命令の表を替えてしまわないように）
            let n = st.ops.len();
            st.op_with(dst, Pipe::Shard, bind.clone(), Uni { m: [i as u32, 0, 0, 0], ..u }, Some([x0, y0, x1 - x0, y1 - y0]), false);
            if st.ops.len() > n && let Some(Draw { grade, .. }) = st.ops.last_mut().and_then(|o| o.draw.as_mut()) {
                *grade = Some(table.clone());
            }
        }
    }
}

/// 両目の絵が並んだ `inner` の、`right` の目の分だけを描く（`LayerContent::Eye`。この画面は片目の分の大きさ）。CPU の `draw_eye` と同じ
#[allow(clippy::too_many_arguments)]
fn draw_eye(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, dst: &Target, l: &Layer, inner: &LayerContent, eyes: Eyes, right: bool, opacity: f32, mode: Pipe) -> Result<()> {
    let own = st.levels[depth].fit;
    let (kx, ky) = crate::eyes::grid(eyes);
    // 両目の分の画面の大きさと、素材を収める枠
    let (fw, fh) = (w * kx, h * ky);
    let fit = (own.0 * kx as f64, own.1 * ky as f64);
    if let LayerContent::Sphere { inner, map, view, onto, size } = inner {
        let crate::sphere::Map::Screen { canvas, .. } = map else {
            let (view, cut) = crate::sphere::for_plugins(view, l);
            let Some((tex, iw, ih)) = vr_source(src, st, prof, depth, inner, *size, l, Some((cut, right)))? else { return Ok(()) };
            let shots = crate::sphere::eye_shots(right, *map, &view, *onto, (iw, ih), fw, fh, iw, ih);
            draw_sphere(st, dst, &tex, shots, opacity, mode);
            return Ok(());
        };
        let LayerContent::Nested { frames, .. } = &**inner else { return Ok(()) };
        let (iw, ih) = crate::sphere::texture(view, *onto, *canvas, *size, fw, fh);
        let shots = crate::sphere::eye_shots(right, *map, view, *onto, *size, fw, fh, iw, ih);
        if !shots.is_empty() {
            compose_level(src, st, prof, depth + 1, iw, ih, iw as f64 / size.0.max(1) as f64, (iw as f64, ih as f64), frames, Win::full(iw, ih))?;
            let tex = st.levels[depth + 1].canvas.clone();
            draw_sphere(st, dst, &tex, shots, opacity, mode);
        }
        return Ok(());
    }
    // 両目の分の画像・その大きさ・元の大きさ
    let (tex, (iw, ih), size) = match inner {
        LayerContent::Media { media_id, time, still, native } if !l.plugins.is_empty() && !src.is_svg(media_id) => {
            let (bw, bh) = crate::compose::decode_box(fw, fh, *native);
            let Some((key, img, size)) = src.plugin_for_eye(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak, eyes, right)? else { return Ok(()) };
            // もう片目の分だけになっている
            let tex = st.frame_tex.get(&key).cloned().unwrap_or_else(|| st.upload_rgba(&img));
            if st.banded {
                st.frame_tex.insert(key, tex.clone());
            }
            let fs = crate::compose::fit_scale(own, tex.w, tex.h, size);
            st.draw_image(dst, Img::whole(&tex), placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
            return Ok(());
        }
        LayerContent::Media { media_id, still: true, native, .. } => {
            let svg = src.is_svg(media_id);
            let tex = match st.still(media_id).filter(|_| !svg) {
                Some(t) => t,
                None => {
                    let img = if svg {
                        let (bw, bh) = crate::compose::svg_box(fw, fh, l.transform.as_ref());
                        src.svg(media_id, bw, bh)?.1
                    } else {
                        let (bw, bh) = crate::compose::still_box(fw, fh, *native);
                        src.still(media_id, bw, bh)?
                    };
                    let t = st.upload_rgba(&img);
                    if !svg {
                        st.stills.insert(media_id.clone(), (t.clone(), st.frame));
                    }
                    t
                }
            };
            let dims = (tex.w, tex.h);
            (tex, dims, if svg { (0, 0) } else { src.src_size(media_id) })
        }
        LayerContent::Media { media_id, time, native, .. } => {
            let t0 = std::time::Instant::now();
            let (bw, bh) = crate::compose::decode_box(fw, fh, *native);
            let (ci, size, frame) = src.video(media_id, *time, bw, bh, fw, fh)?;
            let tex = frame.map(|f| st.upload_video((media_id.clone(), ci), f, fw, fh));
            *prof += t0.elapsed().as_secs_f64();
            let Some(tex) = tex else { return Ok(()) };
            let dims = (tex.w, tex.h);
            (tex, dims, size)
        }
        LayerContent::Nested { frames, width, height } => {
            let n = Nested::of(l, fit, unit, fw, fh, *width, *height);
            compose_level(src, st, prof, depth + 1, n.w, n.h, n.unit, n.fit, frames, Win::full(n.w, n.h))?;
            (st.levels[depth + 1].canvas.clone(), (n.w, n.h), (*width, *height))
        }
        _ => return Ok(()),
    };
    let [x, y, hw, hh] = crate::eyes::half(eyes, right, iw, ih);
    let fs = crate::compose::fit_scale(own, hw, hh, crate::eyes::one_size(eyes, size));
    let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
    st.draw_image(dst, Img { t: &tex, org: (0, 0), size: (hw, hh), at: (x, y) }, p, opacity, mode, l.region);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_content(src: &mut Sources, st: &mut State, prof: &mut f64, depth: usize, w: u32, h: u32, unit: f64, dst: &Target, l: &Layer, mode: Pipe) -> Result<()> {
    let opacity = l.transform.as_ref().map(|t| t.opacity as f32).unwrap_or(1.0) * l.weight;
    if opacity <= 0.0 {
        return Ok(());
    }
    let fit = st.levels[depth].fit;
    match &l.content {
        LayerContent::Solid(c) => {
            // 単色もタイムラインの色に（CPU の合成と同じ）
            let c = src.solid(*c);
            let a = c[3] * opacity;
            let px = [c[0] * a, c[1] * a, c[2] * a, a];
            let d = st.p.dummy.clone();
            st.op(dst, mode, [&d, &d, &d], Uni { c: px, m: [1, 0, 0, 0], ..Default::default() }, None, false);
        }
        // 飾りのあるトランジションの光と粒（いつも over で重ねる）
        LayerContent::Decor { kind, p, view } => {
            let s = crate::festive::scene(*kind, *p, &crate::wide::Area::of(*view, w, h));
            let tone = crate::decor::Tone::of(src.target);
            if let Some(f) = &s.field {
                st.op_bare(dst, Pipe::FieldLight, field_uni(f, &tone).on(&s.area, f.near), None, false);
            }
            draw_sprites(st, dst, w, h, &s.sprites, &tone, None);
        }
        // 外部プラグインの映像のエフェクトの付いた素材: CPU の合成と同じ画像（`Sources::plugin_frame`）を毎フレーム送って重ねる
        LayerContent::Media { media_id, time, still, native } if !l.plugins.is_empty() && !src.is_svg(media_id) => {
            let (bw, bh) = crate::compose::decode_box(w, h, *native);
            if let Some((key, img, size)) = src.plugin_frame_once(media_id, *time, *still, bw, bh, &l.plugins, l.grade_ctx.hdr_peak)? {
                if st.oversize(&img) {
                    let fs = crate::compose::fit_scale(fit, img.w, img.h, size);
                    let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                    return st.draw_rgba(dst, None, &img, |st| st.upload_rgba(&img), p, opacity, mode, l.region);
                }
                // 帯に分けた合成では、同じフレームのほかの帯でも使う
                let tex = match st.frame_tex.get(&key) {
                    Some(t) => t.clone(),
                    None => {
                        let t = st.upload_rgba(&img);
                        if st.banded {
                            st.frame_tex.insert(key, t.clone());
                        }
                        t
                    }
                };
                let fs = crate::compose::fit_scale(fit, tex.w, tex.h, size);
                st.draw_image(dst, Img::whole(&tex), placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
            }
        }
        LayerContent::Media { media_id, time: _, still: true, native } if src.is_svg(media_id) => {
            // SVG は表示する大きさで描き直す（拡大しても粗くならない）
            let (bw, bh) = crate::compose::svg_box(w, h, l.transform.as_ref());
            let (key, img) = src.svg(media_id, bw, bh)?;
            let _ = native;
            if st.oversize(&img) {
                let fs = crate::compose::fit_scale(fit, img.w, img.h, (0, 0));
                let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                return st.draw_rgba(dst, Some(&key), &img, |st| st.upload_rgba(&img), p, opacity, mode, l.region);
            }
            let tex = match st.still(&key) {
                Some(t) => t,
                None => {
                    let t = st.upload_rgba(&img);
                    // 大きさを変えるたびに増えるので、この素材の前の大きさは捨てる
                    let prefix = format!("{media_id}\u{0}");
                    st.stills.retain(|k, _| !k.starts_with(&prefix));
                    st.stills.insert(key, (t.clone(), st.frame));
                    t
                }
            };
            let fs = crate::compose::fit_scale(fit, tex.w, tex.h, (0, 0));
            st.draw_image(dst, Img::whole(&tex), placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
        }
        LayerContent::Media { media_id, time: _, still: true, native } => {
            let tex = match st.still(media_id) {
                Some(t) => t,
                None => {
                    let (bw, bh) = crate::compose::still_box(w, h, *native);
                    let img = src.still(media_id, bw, bh)?;
                    if st.oversize(&img) {
                        let fs = crate::compose::fit_scale(fit, img.w, img.h, src.src_size(media_id));
                        let p = placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1);
                        return st.draw_rgba(dst, Some(media_id), &img, |st| st.upload_rgba(&img), p, opacity, mode, l.region);
                    }
                    let t = st.upload_rgba(&img);
                    st.stills.insert(media_id.clone(), (t.clone(), st.frame));
                    t
                }
            };
            // 静止画は画面に収まる大きさが基準（縮小で丸めた大きさを元の縦横比に戻す）
            let fs = crate::compose::fit_scale(fit, tex.w, tex.h, src.src_size(media_id));
            st.draw_image(dst, Img::whole(&tex), placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
        }
        LayerContent::Media { media_id, time, still: false, native } => {
            let t0 = std::time::Instant::now();
            let (bw, bh) = crate::compose::decode_box(w, h, *native);
            if st.banded {
                // 1 枚の GPU の画像に収まらない素材（収まる大きさに読むか、拡大した結果が収まらない）は、帯に要る範囲だけを変換・拡大する
                let place = |full: (u32, u32), size| {
                    let fs = crate::compose::fit_scale(fit, full.0, full.1, size);
                    placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1)
                };
                if let Some(parts) = src.video_parts(media_id, *time, st.max, bw, bh)? {
                    *prof += t0.elapsed().as_secs_f64();
                    let full = shown_size(parts.size, w, h);
                    let p = place(full, parts.size);
                    let Some(rect) = source_of(&p, full.0, full.1, st.geo.win, w, h, l.region) else { return Ok(()) };
                    let (t, org) = st.video_window((media_id.clone(), usize::MAX), WinSrc::Parts(&parts), full, rect)?;
                    st.draw_image(dst, Img { t: &t, org, size: full, at: (0, 0) }, p, opacity, mode, l.region);
                    return Ok(());
                }
                let (ci, size, frame) = src.video(media_id, *time, bw, bh, w, h)?;
                let Some(f) = frame else { return Ok(()) };
                *prof += t0.elapsed().as_secs_f64();
                let full = shown_size((f.width, f.height), w, h);
                if full.0.max(full.1) > st.max {
                    let p = place(full, size);
                    let Some(rect) = source_of(&p, full.0, full.1, st.geo.win, w, h, l.region) else { return Ok(()) };
                    let (t, org) = st.video_window((media_id.clone(), ci), WinSrc::Frame(f), full, rect)?;
                    st.draw_image(dst, Img { t: &t, org, size: full, at: (0, 0) }, p, opacity, mode, l.region);
                    return Ok(());
                }
            }
            let t0 = std::time::Instant::now();
            let (ci, size, frame) = src.video(media_id, *time, bw, bh, w, h)?;
            let tex = frame.map(|f| st.upload_video((media_id.clone(), ci), f, w, h));
            *prof += t0.elapsed().as_secs_f64();
            if let Some(tex) = tex {
                // 動画は画面に収まる大きさにしてある（縮小はデコーダー、拡大は GPU）
                let fs = crate::compose::fit_scale(fit, tex.w, tex.h, size);
                st.draw_image(dst, Img::whole(&tex), placement(l.transform.as_ref(), fs.0, 0.0, 0.0, unit, w, h).stretch_y(fs.1), opacity, mode, l.region);
            }
        }
        LayerContent::Nested { frames, width, height } => {
            // 別の画像に合成してから、1 枚の画像として重ねる。解像度・縦横比が違う場合は画面に収まる大きさで合成する
            let n = Nested::of(l, fit, unit, w, h, *width, *height);
            let full = Win::full(n.w, n.h);
            let need = if st.banded { source_of(&n.place, n.w, n.h, st.geo.win, w, h, l.region) } else { Some(full) };
            let Some(need) = need else { return Ok(()) };
            compose_level(src, st, prof, depth + 1, n.w, n.h, n.unit, n.fit, frames, need)?;
            let lv = &st.levels[depth + 1];
            let (inner, org) = (lv.canvas.clone(), (lv.win.x, lv.win.y));
            st.draw_image(dst, Img { t: &inner, org, size: (n.w, n.h), at: (0, 0) }, n.place, opacity, mode, l.region);
        }
        LayerContent::Eye { inner, eyes, right } => draw_eye(src, st, prof, depth, w, h, unit, dst, l, inner, *eyes, *right, opacity, mode)?,
        LayerContent::Vr { inner, view, size } => {
            let Some((tex, iw, ih)) = vr_source(src, st, prof, depth, inner, *size, l, None)? else { return Ok(()) };
            let s = crate::vrview::Shot::of(view, w, h, iw, ih);
            let row = |i: usize, last: f32| [s.turn[i][0], s.turn[i][1], s.turn[i][2], last];
            let u = Uni {
                a: [s.focal, s.center[0], s.center[1], opacity],
                b: row(0, s.part[0]),
                c: row(1, s.part[1]),
                d: row(2, s.part[2]),
                e: [s.part[3], s.span, 0.0, 0.0],
                m: [s.taps, s.around as u32, 0, 0],
                ..Default::default()
            };
            let d = st.p.dummy.clone();
            st.op(dst, Pipe::Vr, [&tex.view, &d, &d], u, None, false);
        }
        LayerContent::Sphere { inner, map: map @ crate::sphere::Map::Screen { canvas, .. }, view, onto, size } => {
            // 平らな絵: 枠の広さを別の画像に合成してから、空間に浮かぶ画面として貼る
            let LayerContent::Nested { frames, .. } = &**inner else { return Ok(()) };
            let (iw, ih) = crate::sphere::texture(view, *onto, *canvas, *size, w, h);
            let shots = crate::sphere::shots(*map, view, *onto, *size, w, h, iw, ih);
            if shots.is_empty() {
                return Ok(());
            }
            compose_level(src, st, prof, depth + 1, iw, ih, iw as f64 / size.0.max(1) as f64, (iw as f64, ih as f64), frames, Win::full(iw, ih))?;
            let tex = st.levels[depth + 1].canvas.clone();
            draw_sphere(st, dst, &tex, shots, opacity, mode);
        }
        LayerContent::Sphere { inner, map, view, onto, size } => {
            let Some((tex, iw, ih)) = vr_source(src, st, prof, depth, inner, *size, l, None)? else { return Ok(()) };
            let shots = crate::sphere::shots(*map, view, *onto, (iw, ih), w, h, iw, ih);
            draw_sphere(st, dst, &tex, shots, opacity, mode);
        }
        LayerContent::Animation { scene, media } => {
            let m = crate::compose::animation_matrix(scene, l, fit, unit, w, h);
            let key = src.animation_key(scene, media, &m, w, h);
            if !st.pictures.contains_key(&key) {
                let Some(pic) = src.animation(&key, scene, media, &m, w, h)? else { return Ok(()) };
                if st.oversize(&pic.img) {
                    return st.draw_rgba(dst, None, &pic.img, |st| st.upload_rgba(&pic.img), pic.place(), opacity, mode, l.region);
                }
                st.keep_picture(&key, &pic);
            }
            let now = st.frame;
            if let Some((tex, p, last)) = st.pictures.get_mut(&key) {
                *last = now;
                let (tex, p) = (tex.clone(), *p);
                st.draw_image(dst, Img::whole(&tex), p, opacity, mode, l.region);
            }
        }
        LayerContent::Text { text, style } if crate::textfx::unit_kind(&l.fx).is_some() => {
            // 文字のアニメーション・パス: まとまりごとに描いて置く（CPU の合成と同じ置き方）
            let crate::compose::UnitDraws { back, items, front } = crate::compose::text_unit_draws(src, text, style, l, unit, w, h)?;
            let tone = crate::decor::Tone::of(src.target);
            let live = st.live_sheet(&items);
            draw_sprites(st, dst, w, h, &back, &tone, l.region);
            for ((key, img, p, op, region, over), live) in items.into_iter().zip(live) {
                let mode = if over { Pipe::DrawOver } else { mode };
                if let Some((t, at)) = live {
                    st.draw_image(dst, Img { t: &t, org: (0, 0), size: (img.w, img.h), at }, p, opacity * op, mode, region);
                    continue;
                }
                if st.oversize(&img) {
                    let k = (!key.starts_with(crate::compose::LIVE_TEXT)).then_some(key.as_str());
                    st.draw_rgba(dst, k, &img, |st| st.upload_rgba(&img), p, opacity * op, mode, region)?;
                    continue;
                }
                let tex = match st.texts.get(&key) {
                    Some(t) => t.clone(),
                    // 色送りの境が途中にある画像は毎フレーム変わるので、使い回さない
                    None if key.starts_with(crate::compose::LIVE_TEXT) => st.live_text(&key, &img),
                    None => {
                        if st.texts.len() > 512 || st.texts.values().map(|t| t.w as usize * t.h as usize * 8).sum::<usize>() > crate::compose::TEXT_CACHE_BYTES {
                            st.texts.clear();
                        }
                        let t = st.upload_rgba(&img);
                        st.texts.insert(key, t.clone());
                        t
                    }
                };
                let p = fit_placement(p, &img, &tex);
                st.draw_image(dst, Img::whole(&tex), p, opacity * op, mode, region);
            }
            draw_sprites(st, dst, w, h, &front, &tone, l.region);
        }
        LayerContent::Text { text, style } => {
            // 文字は出力の解像度で描く
            let (stl, tf, xy) = crate::compose::text_unscaled(style, l.transform.as_ref(), unit);
            if xy[0] <= 0.0 || xy[1] <= 0.0 {
                return Ok(());
            }
            let k = l.transform.as_ref().map(|t| t.scale).filter(|s| *s > 0.0).unwrap_or(1.0);
            let paint = src.text_paint(text, &stl, xy, &l.fx, unit * k)?;
            let (key, img) = src.text_xy(text, &stl, xy, paint.as_ref())?;
            if st.oversize(&img) {
                let k = (!key.starts_with(crate::compose::LIVE_TEXT)).then_some(key.as_str());
                let p = placement(tf.as_ref(), 1.0, style.x, style.y, unit, w, h).ink_shift(src.text_ink_dy(text, &stl, xy)?);
                return st.draw_rgba(dst, k, &img, |st| st.upload_rgba(&img), p, opacity, mode, l.region);
            }
            let tex = match st.texts.get(&key) {
                Some(t) => t.clone(),
                None if key.starts_with(crate::compose::LIVE_TEXT) => st.live_text(&key, &img),
                None => {
                    if st.texts.len() > 64 || st.texts.values().map(|t| t.w as usize * t.h as usize * 8).sum::<usize>() > crate::compose::TEXT_CACHE_BYTES {
                        st.texts.clear();
                    }
                    let t = st.upload_rgba(&img);
                    st.texts.insert(key, t.clone());
                    t
                }
            };
            let p = placement(tf.as_ref(), 1.0, style.x, style.y, unit, w, h).ink_shift(src.text_ink_dy(text, &stl, xy)?);
            let p = fit_placement(p, &img, &tex);
            st.draw_image(dst, Img::whole(&tex), p, opacity, mode, l.region);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! CPU の合成（`Compositor::render_rgba`）と同じ絵になるかを確かめる。GPU がない環境では何もしない
    use super::*;

    /// 命令の並べ替え: どの画素も、重なる順は同じ。シェーダーの切り替えは減る
    #[test]
    fn gathering_draws_keeps_every_pixel() {
        let mut seed = 7u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        // (番号, 描き先, シェーダー, 範囲。None は画面全体)
        type Op = (u32, u64, u32, Option<[u32; 4]>);
        let (mut before, mut after) = (0, 0);
        for round in 0..60 {
            let big = if round % 3 == 0 { 20 } else { 6 };
            let ops: Vec<Op> = (0..150).map(|i| (i, (i / 60) as u64, rnd(5), (rnd(40) > 0).then(|| [rnd(56), rnd(56), 1 + rnd(big), 1 + rnd(big)]))).collect();
            let done = gather_by(ops.clone(), |a, b| a.2 == b.2, |o| Some((o.1, o.3?)));
            assert_eq!(done.len(), ops.len());
            let paint = |list: &[Op]| {
                let mut px = vec![Vec::new(); 3 * 80 * 80];
                for o in list {
                    let [x, y, w, h] = o.3.unwrap_or([0, 0, 80, 80]);
                    for (j, i) in (y..y + h).flat_map(|j| (x..x + w).map(move |i| (j, i))) {
                        px[(o.1 as u32 * 6400 + j * 80 + i) as usize].push(o.0);
                    }
                }
                px
            };
            assert!(paint(&ops) == paint(&done), "{round}");
            let turns = |list: &[Op]| list.windows(2).filter(|w| w[0].2 != w[1].2 || w[0].1 != w[1].1).count();
            before += turns(&ops);
            after += turns(&done);
        }
        assert!(after * 2 < before, "{before} → {after}");
    }

    /// 画像を 1 枚に並べる: 重ならず、はみ出さず、上限を超えたら次の 1 枚に
    #[test]
    fn shelves_do_not_overlap() {
        let list: Vec<(usize, u32, u32)> = (0..90).map(|i| (i, 20 + (i as u32 * 37) % 230, 30 + (i as u32 * 53) % 190)).collect();
        for max in [256, 1024, 16384] {
            let sheets = shelves(&list, max);
            let mut seen = vec![false; list.len()];
            for ((w, h), at) in &sheets {
                assert!(*w <= max && *h <= max);
                let boxes: Vec<_> = at.iter().map(|(n, (x, y))| (*x, *y, x + list[*n].1, y + list[*n].2)).collect();
                for (i, a) in boxes.iter().enumerate() {
                    assert!(a.2 <= *w && a.3 <= *h);
                    assert!(boxes[..i].iter().all(|b| a.0 >= b.2 || b.0 >= a.2 || a.1 >= b.3 || b.1 >= a.3));
                }
                at.iter().for_each(|(n, _)| assert!(!std::mem::replace(&mut seen[*n], true)));
            }
            assert!(seen.iter().all(|s| *s));
            assert_eq!(sheets.len() == 1, max == 16384, "{max}: {} 枚", sheets.len());
        }
        assert!(shelves(&[], 1024).is_empty());
    }
    use crate::compose::Compositor;
    use lemonteavideo_core::{TextStyle, Transform};
    use std::path::PathBuf;

    fn gpu() -> Option<Gpu> {
        match Gpu::headless() {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("GPU がないので飛ばす: {e:#}");
                None
            }
        }
    }

    #[track_caller]
    fn testmedia(name: &str) -> Option<PathBuf> {
        lemonteavideo_core::testsupport::testmedia(name)
    }

    fn layer(content: LayerContent, weight: f32, transform: Option<Transform>) -> Layer {
        Layer { content, transform, weight, clip_id: String::new(), region: None, push: 0.0, over: None, reveal: Vec::new(), own: None, color: None, key: None, grade_ctx: Default::default(), plugins: Vec::new(), fx: Vec::new(), blend: Default::default(), local: 0.0 }
    }

    fn track(layers: Vec<Layer>) -> TrackFrame {
        TrackFrame { track_id: "t".into(), layers, matte: None }
    }

    fn text(s: &str, size: f64, x: f64, y: f64) -> LayerContent {
        LayerContent::Text { text: s.into(), style: TextStyle { size, x, y, ..Default::default() } }
    }

    /// 同じ絵と言えるか。どこも 2 段階までの差なら、平均はゆるく見る（GPU ごとの丸め方の違い。Intel の内蔵 GPU では、1 だけ違う画素が多い）
    fn same(max: u8, mean: f64, over: f64, limit: f64) -> bool {
        max <= 2 && mean < 0.3 || max <= 6 && mean < 0.12 && over < limit
    }

    /// 差の統計: (最大, 平均, 差が `tol` を超える値の割合)
    fn diff(a: &[u8], b: &[u8], tol: u8) -> (u8, f64, f64) {
        assert_eq!(a.len(), b.len());
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut over = 0usize;
        for (x, y) in a.iter().zip(b) {
            let d = x.abs_diff(*y);
            max = max.max(d);
            sum += d as u64;
            over += (d > tol) as usize;
        }
        (max, sum as f64 / a.len() as f64, over as f64 / a.len() as f64)
    }

    /// 命令の分け方: どの描画の範囲も、すき間も重なりもなく帯に分かれ、順が変わらず、1 回分が目安を大きく超えない。
    /// 目安が大きければ分けない
    #[test]
    fn ops_are_split_without_gaps() {
        let Some(g) = gpu() else { return };
        let mut c = GpuCompositor::new(g, 64, 64, 64, false, Box::new(none)).unwrap();
        let st = &mut c.st;
        let (a, b) = (st.target(100, 50, "a"), st.target(40, 30, "b"));
        let d = st.p.dummy.clone();
        let mut op = |t: &Target, r: Option<[u32; 4]>, clear| st.op(t, Pipe::DrawAdd, [&d, &d, &d], Uni { o: [0.0, 0.0, 1.0, 1.0], ..Default::default() }, r, clear);
        op(&a, None, true);
        op(&a, Some([10, 5, 30, 7]), false);
        op(&b, None, true);
        op(&a, Some([0, 0, 100, 1]), false);
        st.clear(&b.clone());
        let ops = std::mem::take(&mut st.ops);
        let one = split_ops(&ops, u64::MAX);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].iter().map(|p| (p.op, p.clear, p.draws.len())).collect::<Vec<_>>(), [(0, true, 2), (2, true, 1), (3, false, 1), (4, true, 0)]);
        for limit in [1, 90, 700, 1300, 5000] {
            let all = split_ops(&ops, limit);
            assert!(all.iter().all(|s| !s.is_empty()), "{limit}");
            let mut seen: Vec<(usize, [u32; 4])> = Vec::new();
            for s in &all {
                let px: Vec<u64> = s.iter().flat_map(|p| &p.draws).map(|(_, r)| r[2] as u64 * r[3] as u64).collect();
                // 目安を超えるのは、1 つの帯だけのとき（端数の 1 行まで）
                assert!(px.len() < 2 || px.iter().sum::<u64>() <= limit, "{limit}: {px:?}");
                assert!(px.iter().all(|&n| n <= limit + 100), "{limit}: {px:?}");
                for (k, r) in s.iter().flat_map(|p| &p.draws) {
                    match seen.last_mut().filter(|l| l.0 == *k) {
                        // 前の帯の続き
                        Some((_, l)) => {
                            assert_eq!((l[0], l[1] + l[3], l[2]), (r[0], r[1], r[2]), "{limit}");
                            l[3] += r[3];
                        }
                        None => seen.push((*k, *r)),
                    }
                }
            }
            assert_eq!(seen, [(0, [0, 0, 100, 50]), (1, [10, 5, 30, 7]), (2, [0, 0, 40, 30]), (3, [0, 0, 100, 1])], "{limit}");
            // 消してから描くのは、それぞれ最初の 1 回だけ
            assert_eq!(all.iter().flatten().filter(|p| p.clear).map(|p| p.op).collect::<Vec<_>>(), [0, 2, 4], "{limit}");
        }
    }

    fn glass(p: f32) -> crate::timeline::Over {
        crate::timeline::Over { kind: lemonteavideo_core::TransitionKind::GlassShatter, p, view: None }
    }

    /// 同じフレームを CPU と GPU で合成して比べる
    fn both(g: &Gpu, w: u32, h: u32, seq_w: u32, frames: &[TrackFrame], resolve: impl Fn(&str) -> Option<PathBuf> + Send + Clone + 'static) -> (Vec<u8>, Vec<u8>) {
        let resolve2 = resolve.clone();
        let mut cpu = Compositor::new(w, h, seq_w, false, Box::new(resolve.clone()));
        let mut gpu = GpuCompositor::new(g.clone(), w, h, seq_w, false, Box::new(resolve)).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        cpu.render_rgba(frames, &mut a).unwrap();
        gpu.render_rgba(frames, &mut b).unwrap();
        same_in_bands(g, "both", w, h, seq_w, frames, resolve2, |c| c);
        (a, b)
    }

    /// 帯に分けて合成しても、分けないときと同じ絵か（4:4:4 の 10 ビットの YUV で比べる）。`max`: GPU の画像の 1 辺の上限を小さくして、
    /// 素材・文字・グループも範囲に分けて送る場合も確かめる（読む範囲が広すぎて分けられない場面は飛ばして false）
    fn same_in_bands(g: &Gpu, name: &str, w: u32, h: u32, seq_w: u32, frames: &[TrackFrame], resolve: impl Fn(&str) -> Option<PathBuf> + Send + Clone + 'static, cfg: impl Fn(GpuCompositor) -> GpuCompositor) -> bool {
        let cfg = |c: GpuCompositor| cfg(c).with_chroma(lemonteavideo_core::Chroma::Yuv444).with_depth(lemonteavideo_core::BitDepth::Ten);
        let mut whole = Vec::new();
        let mut one = cfg(GpuCompositor::new(g.clone(), w, h, seq_w, false, Box::new(resolve.clone())).unwrap());
        one.st.split = u64::MAX;
        one.render_yuv(frames, &mut whole).unwrap();
        // 重いフレームを細かく分けて GPU に出しても（1 つの描画も横の帯に分ける）、全く同じ絵
        let mut c = cfg(GpuCompositor::new(g.clone(), w, h, seq_w, false, Box::new(resolve.clone())).unwrap());
        c.st.split = w as u64 * h as u64 / 7;
        let mut out = Vec::new();
        c.render_yuv(frames, &mut out).unwrap();
        // 映像 1 本だけの場面は、GPU で合成しない（`compose::fast_yuv`）
        assert!(if one.st.submits == 0 { c.st.submits == 0 } else { c.st.submits > one.st.submits + 5 }, "分けていない {name}: {} → {}", one.st.submits, c.st.submits);
        assert!(out == whole, "submit を分けると絵が変わる {name}: {:?}", diff16(&whole, &out));
        let mut all = true;
        for (side, max) in [((w / 3).max(2) & !1, 16384), ((w / 5).max(2) & !1, (w / 2).max(64))] {
            let mut c = cfg(GpuCompositor::banded_with(g.clone(), w, h, seq_w, false, Box::new(resolve.clone()), side, max).unwrap());
            let mut out = Vec::new();
            match c.render_yuv(frames, &mut out) {
                Err(e) if is_too_wide(&e) && max < 16384 => {
                    eprintln!("帯 {name} ({side}, 上限 {max}): {e}");
                    all = false;
                    continue;
                }
                r => r.unwrap(),
            }
            let (d, mean) = diff16(&whole, &out);
            // 上限が大きければ同じ計算なので全く同じ。小さいと、色差の補間をシェーダーで計算する分だけわずかにずれる
            assert!(if max == 16384 { d == 0 } else { d <= if soft(g) { 8 } else { 2 } }, "帯 {name} ({side}, 上限 {max}): max {d} mean {mean}");
        }
        all
    }

    /// CPU で動く Vulkan（Mesa の llvmpipe。Linux の CI）か。テクスチャの補間の刻みが粗く、本物の GPU より少しずれる
    fn soft(g: &Gpu) -> bool {
        g.name.contains("llvmpipe")
    }

    fn none(_: &str) -> Option<PathBuf> {
        None
    }

    /// アニメーション: CPU の合成と同じ絵。クリップの拡大・回転・ワイプ・エフェクト・色のキーも同じに掛かる。同じ絵は送り直さない
    #[test]
    fn animations_match_the_cpu() {
        let Some(g) = gpu() else { return };
        let a: lemonteavideo_core::Animation = serde_json::from_str(include_str!("../../lemonteavideo-core/tests/fixtures/animation/lemon.json")).unwrap();
        let content = |t: f64| LayerContent::Animation { scene: std::sync::Arc::new(a.scene(t)), media: Vec::new() };
        let tf = |scale: f64, rotation_deg: f64| Some(Transform { x: 30.0, y: -20.0, scale, rotation_deg, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 });
        let (w, h) = (640, 360);
        let base = || track(vec![layer(LayerContent::Solid([40, 90, 160, 255]), 1.0, None)]);
        let mut blur = lemonteavideo_core::VideoEffect::new(lemonteavideo_core::EffectKind::Blur, 1);
        blur.set("radius", 12.0);
        let cases: Vec<(&str, Layer)> = vec![
            ("拡大と回転", layer(content(40.25), 1.0, tf(0.6, 20.0))),
            ("はみ出す大きさとワイプ", Layer { region: Some([0.25, 0.0, 0.6, 1.0]), ..layer(content(3.0), 0.5, tf(3.7, -75.0)) }),
            ("エフェクト", Layer { fx: vec![blur], ..layer(content(3.0), 1.0, tf(0.5, 0.0)) }),
        ];
        for (name, l) in cases {
            let frames = vec![base(), TrackFrame { track_id: "u".into(), ..track(vec![l]) }];
            let (c, d) = both(&g, w, h, 1920, &frames, none);
            let (max, mean, _) = diff(&c, &d, 2);
            assert!(max <= 2 && mean < 0.1, "{name}: 最大 {max} 平均 {mean}");
            assert!(c.chunks(4).filter(|p| p[..3] != [40, 90, 160]).count() > 5000, "{name}: 描かれている");
        }
        // 止まっている絵は 1 回だけ描いて送る。動いたら描き直す
        let mut c = GpuCompositor::new(g.clone(), w, h, 1920, false, Box::new(none)).unwrap();
        let mut out = Vec::new();
        let mut count = |t: f64| {
            c.render_rgba(&[track(vec![layer(content(t), 1.0, None)])], &mut out).unwrap();
            c.st.pictures.len()
        };
        assert_eq!([count(1.0), count(1.0), count(1.0), count(2.0), count(1.0)], [1, 1, 1, 2, 2]);
    }

    /// 自作のトランジション: 前・次の映像が、窓の形・動き・混ぜ方のとおりに出て、CPU の合成とも同じ
    #[test]
    fn own_transitions_match_the_cpu() {
        use lemonteavideo_core::animation::{Animation, AnimationKind};
        use lemonteavideo_core::command::{Command, Editor, TransitionEdge};
        use lemonteavideo_core::name::Name;
        use lemonteavideo_core::{ClipSource, Project, Rational, SequenceSettings, TrackKind, Transition, TransitionKind};
        use serde_json::json;
        let Some(g) = gpu() else { return };
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 640, height: 360, ..Default::default() }));
        // 1 色の画面のクリップ（赤 → 青）。青には、右上に白い四角
        let make = |ed: &mut Editor, v: serde_json::Value| -> String {
            let a: Animation = serde_json::from_value(v).unwrap();
            ed.apply(Command::CreateAnimation { timeline_id: None, name: a.name, kind: Some(a.kind), width: Some(a.width), height: Some(a.height), frame_rate: None, length: None, root: Some(a.root), symbols: a.symbols }).unwrap().created[0].clone()
        };
        let flat = |items: serde_json::Value| json!({ "id": "", "name": "", "width": 640, "height": 360, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "length": 24, "layers": [{ "id": "l", "cels": [{ "at": 0, "items": items }] }] }] });
        let red = make(&mut ed, flat(json!([{ "type": "path", "d": "M 0 0 H 640 V 360 H 0 Z", "fill": "#ff0000" }])));
        let blue = make(&mut ed, flat(json!([{ "type": "path", "d": "M 0 0 H 640 V 360 H 0 Z", "fill": "#0000ff" }, { "type": "path", "d": "M 540 20 H 620 V 80 H 540 Z", "fill": "#ffffff" }])));
        let tl = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: None }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: tl.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let mut clips = Vec::new();
        for (i, a) in [&red, &blue].into_iter().enumerate() {
            let source = ClipSource::Animation { animation_id: a.clone(), play: Default::default(), snap_frames: false };
            clips.push(ed.apply(Command::AddClip { timeline_id: tl.clone(), track_id: v.clone(), source, start: Rational::integer(i as i64 * 4), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone());
        }
        // 窓（左から右へ広がる四角）の中に次の映像。次の映像は、右から滑ってくる。上に緑の帯、全体に薄い黄色を乗算
        let bar = |x: f64| json!([{ "id": "w", "type": "path", "d": "M 0 0 H 1280 V 720 H 0 Z", "x": x, "fill": "#000000" }]);
        let slide = |x: f64| json!([{ "id": "v", "type": "input", "which": "to", "x": x }]);
        let own = json!({ "id": "", "name": "窓", "kind": "transition", "width": 1280, "height": 720, "frame_rate": "24", "root": "s", "symbols": [{ "id": "s", "length": 24, "layers": [
            { "id": "from", "cels": [{ "at": 0, "items": [{ "type": "input", "which": "from" }] }] },
            { "id": "win", "cels": [{ "at": 0, "tween": {}, "items": bar(-1280.0) }, { "at": 24, "items": bar(0.0) }] },
            { "id": "to", "mask": "win", "cels": [{ "at": 0, "tween": {}, "items": slide(400.0) }, { "at": 24, "items": slide(0.0) }] },
            { "id": "tint", "blend": "multiply", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 600 H 1280 V 720 H 0 Z", "fill": "#808080" }] }] },
            { "id": "band", "cels": [{ "at": 0, "items": [{ "type": "path", "d": "M 0 340 H 1280 V 380 H 0 Z", "fill": "#00ff00" }] }] }
        ] }] });
        let own = make(&mut ed, own);
        assert_eq!(ed.project.animation(&own).unwrap().kind, AnimationKind::Transition);
        let set = |ed: &mut Editor, clip: &str, edge| ed.apply(Command::SetClipTransition { timeline_id: tl.clone(), clip_id: clip.into(), edge, audio: false, transition: Some(Transition { kind: TransitionKind::Animation(Name::new(&own)), duration: Rational::integer(2) }) }).unwrap();
        set(&mut ed, &clips[1], TransitionEdge::In);
        set(&mut ed, &clips[0], TransitionEdge::In);
        let draw = |ed: &Editor, t: f64| {
            let frames = crate::timeline::TimelineView::new(&ed.project, &tl).unwrap().frame_at(t);
            let (c, d) = both(&g, 640, 360, 640, &frames, none);
            let (max, mean, _) = diff(&c, &d, 2);
            assert!(max <= 2 && mean < 0.1, "{t} 秒: 最大 {max} 平均 {mean}");
            c
        };
        let px = |img: &[u8], x: usize, y: usize| -> [u8; 4] { let i = (y * 640 + x) * 4; img[i..i + 4].try_into().unwrap() };
        // 始まる前と終わったあとは、そのまま
        assert_eq!((px(&draw(&ed, 2.9), 100, 100), px(&draw(&ed, 5.1), 100, 100)), ([255, 0, 0, 255], [0, 0, 255, 255]));
        // 真ん中（切れ目）: 窓は左半分まで。次の映像はまだ 100 画素右にずれているので、窓の左 100 画素は、下の前の映像
        let m = draw(&ed, 4.0);
        assert_eq!([px(&m, 50, 100), px(&m, 200, 100), px(&m, 400, 100), px(&m, 200, 180), px(&m, 400, 180)], [[255, 0, 0, 255], [0, 0, 255, 255], [255, 0, 0, 255], [0, 255, 0, 255], [0, 255, 0, 255]]);
        // 乗算（下の帯）は、映像の色を半分の明るさに
        let (a, b) = (px(&m, 200, 330), px(&m, 400, 330));
        assert!(a[2].abs_diff(128) <= 1 && a[0] == 0 && b[0].abs_diff(128) <= 1 && b[2] == 0, "{a:?} {b:?}");
        // 前に接するクリップのない頭: 前の映像はなく、窓の外は透明
        let m = draw(&ed, 1.0);
        assert_eq!([px(&m, 200, 100), px(&m, 400, 100), px(&m, 400, 180)], [[255, 0, 0, 255], [0, 0, 0, 0], [0, 255, 0, 255]]);
        // 縦長のタイムラインでは、画面を埋める大きさに（帯が、画面の幅いっぱいに出る）
        ed.apply(Command::SetTimelineSettings { timeline_id: tl.clone(), settings: SequenceSettings { width: 360, height: 640, ..ed.project.sequence(&tl).unwrap().settings.clone() }, adjust: None }).unwrap();
        let frames = crate::timeline::TimelineView::new(&ed.project, &tl).unwrap().frame_at(4.0);
        let (c, d) = both(&g, 360, 640, 360, &frames, none);
        assert!(diff(&c, &d, 2).0 <= 2);
        let at = |x: usize, y: usize| -> [u8; 4] { let i = (y * 360 + x) * 4; c[i..i + 4].try_into().unwrap() };
        assert_eq!([at(3, 320), at(356, 320)], [[0, 255, 0, 255]; 2]);
    }

    /// 自作の文字の出し方・消し方: 縁取り・影・回転・文字のアニメーションと一緒でも、CPU の合成と同じ
    #[test]
    fn own_text_shows_match_the_cpu() {
        use crate::textown::tests::{animation, doc, slide};
        let Some(g) = gpu() else { return };
        let style: TextStyle = serde_json::from_value(serde_json::json!({ "size": 120.0, "color": "#ffee88", "outline_color": "#203060", "outline_width": 8.0, "shadow": { "blur": 8.0, "opacity": 60.0, "distance": 8.0, "angle": 60.0, "color": "#000000" } })).unwrap();
        let (mut p, s) = doc("自作の字", style, animation("text_in", slide()), |e| e.set("order", 2.0));
        let q = p.sequences.iter_mut().find(|x| x.id == s).unwrap();
        q.tracks[0].clips[0].transform = Some(Transform { x: 30.0, y: -20.0, scale: 1.2, rotation_deg: 15.0, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 });
        for t in [0.4, 0.9, 1.5, 3.0, 9.0] {
            let frames = crate::timeline::TimelineView::new(&p, &s).unwrap().frame_at(t);
            let (c, d) = both(&g, 960, 540, 960, &frames, none);
            let (max, mean, _) = diff(&c, &d, 2);
            assert!(max <= 3 && mean < 0.1, "{t} 秒: 最大 {max} 平均 {mean}");
            assert!(c.chunks_exact(4).any(|p| p[3] > 0), "{t}");
        }
    }

    /// この PC のすべての GPU（内蔵 GPU も）の、DirectX 12 と Vulkan の両方で、すべてのパイプラインが作れる
    /// （GPU のドライバーによっては、正しいシェーダーでも作れない書き方がある。`dc_face` の目の光で起きた）
    #[test]
    fn every_pipeline_builds_on_every_gpu() {
        // 環境変数 WGPU_BACKEND（dx12・vulkan）で片方だけにできる
        let backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::VULKAN);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: Default::default(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: Default::default(),
            display: None,
        });
        for a in pollster::block_on(instance.enumerate_adapters(backends)) {
            let i = a.get_info();
            if !Gpu::supported(&i) {
                eprintln!("{} ({:?}): 使わない", i.name, i.backend);
                continue;
            }
            // ドライバーの中で強制終了したときに、どの GPU の何をしていたところだったかが分かるように、始める前に書く
            eprint!("{} ({:?}): ", i.name, i.backend);
            let Ok(g) = Gpu::from_adapter(a) else { continue };
            eprint!("装置、");
            let t = std::time::Instant::now();
            let pipes = Pipes::new(&g.device, wgpu::TextureFormat::Rgba16Float);
            eprint!("準備 {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
            for s in Shader::all() {
                let scopes = [wgpu::ErrorFilter::Validation, wgpu::ErrorFilter::Internal].map(|f| g.device.push_error_scope(f));
                let t = std::time::Instant::now();
                eprint!("、{s} ");
                pipes.get(&g.device, *s);
                eprint!("{:.0}", t.elapsed().as_secs_f64() * 1000.0);
                let errors: Vec<_> = scopes.into_iter().rev().filter_map(|s| pollster::block_on(s.pop())).collect();
                assert!(errors.is_empty(), "{} で {s} を作れない: {errors:?}", g.name);
            }
            eprintln!();
            eprintln!("{}: {} 個のパイプラインを作れた", g.name, Shader::all().len());
        }
    }

    /// パイプラインは使うときに作り、同じ装置の合成器で共有する（作り直した合成器で、色補正・エフェクトのシェーダーを
    /// コンパイルし直さない。プレビューの最初の 1 枚が全部のコンパイルを待って、内蔵 GPU で数秒止まっていた）
    #[test]
    fn pipelines_are_lazy_and_shared() {
        let Some(g) = gpu() else { return };
        // ほかのテストと装置を分ける（数えるのは、この装置で作ったパイプライン）
        let g = Gpu { pipes: Default::default(), ..g };
        let made = |p: &Pipes| p.pipes.iter().filter(|x| x.get().is_some()).count();
        let mut a = GpuCompositor::new(g.clone(), 320, 180, 1280, false, Box::new(none)).unwrap();
        assert_eq!(made(&a.st.p), 0, "作っただけでパイプラインを作っている");
        let frames = vec![track(vec![layer(LayerContent::Solid([20, 60, 120, 255]), 1.0, None)])];
        let mut out = Vec::new();
        a.render_rgba(&frames, &mut out).unwrap();
        let used = made(&a.st.p);
        assert!(used > 0 && !a.st.p.ready(Shader(Pipe::GradeCopy, 0)) && !a.st.p.ready(Shader(Pipe::Fx, 1)), "使わない色補正・エフェクトまで作った ({used} 本)");
        // 大きさを変えて作り直しても同じものを使う
        let b = GpuCompositor::new(g.clone(), 640, 360, 1280, false, Box::new(none)).unwrap();
        assert!(Arc::ptr_eq(&a.st.p, &b.st.p));
        // 裏での作り置きで全部そろう
        b.warm_up();
        let t = std::time::Instant::now();
        while made(&b.st.p) < Shader::all().len() {
            assert!(t.elapsed().as_secs() < 60, "作り置きが終わらない");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        a.render_rgba(&frames, &mut out).unwrap();
    }

    /// プレビュー: 飾りのあるトランジションのシェーダーがまだなら、待たずに知らせて、要るものから先に裏で作る。いつも使うものだけの絵は待たせない
    #[test]
    fn preview_is_told_when_shaders_are_missing() {
        let Some(g) = gpu() else { return };
        let g = Gpu { pipes: Default::default(), ..g };
        let c = GpuCompositor::new(g, 64, 64, 64, false, Box::new(none)).unwrap();
        let plain = [track(vec![layer(LayerContent::Solid([20, 60, 120, 255]), 1.0, None)])];
        let kind = lemonteavideo_core::TransitionKind::FRUIT[0];
        // グループの中でも分かる
        let decor = track(vec![layer(LayerContent::Decor { kind, p: 0.5, view: None }, 1.0, None)]);
        let group = [track(vec![layer(LayerContent::Nested { frames: vec![decor], width: 64, height: 64 }, 1.0, None)])];
        let busy = || c.st.p.queue.lock().unwrap().threads;
        assert!(!c.lacks_pipes(&plain, true) && busy() == 0, "要らないのに作り始めた");
        let t = std::time::Instant::now();
        assert!(c.lacks_pipes(&group, true) && busy() > 0);
        assert!(t.elapsed().as_millis() < 100, "作り終わるのを待った: {:?}", t.elapsed());
        let made = |p: Pipe| Shader::all().iter().filter(|s| s.0 == p && c.st.p.ready(**s)).count();
        while c.lacks_pipes(&group, true) {
            assert!(t.elapsed().as_secs() < 60, "作り終わらない");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // 種類ごとに分けてあるので、使う絵柄の分だけ
        let all = |p: Pipe| Shader::all().iter().filter(|s| s.0 == p).count();
        assert!(made(Pipe::Fruit) > 0 && made(Pipe::Fruit) < all(Pipe::Fruit) && made(Pipe::FieldLight) == 1 && all(Pipe::FieldLight) > 8);
        // ほかのものは頼むまで作らない（書き出し: 終わったあとに、裏で作り続けない）
        while busy() > 0 {
            assert!(t.elapsed().as_secs() < 60, "スレッドが終わらない");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(made(Pipe::Convert) == 0 && made(Pipe::Stage) == 0 && !c.lacks_pipes(&plain, true));
        // プレビュー: 残りも全部
        c.warm_up();
        while !c.pipes_done() || busy() > 0 {
            assert!(t.elapsed().as_secs() < 60, "作り終わらない");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// 単色・文字・配置（拡大・回転・移動・不透明度）・トランジション・トラックの重なり・ワイプ
    #[test]
    fn matches_cpu_layers() {
        let Some(g) = gpu() else { return };
        let tr = |x, y, scale, rot, op| Some(Transform { x, y, scale, rotation_deg: rot, opacity: op, aspect_x: 1.0, aspect_y: 1.0 });
        let mut wipe = layer(text("ワイプ", 60.0, 0.0, -40.0), 1.0, None);
        wipe.region = Some([0.0, 0.0, 0.55, 1.0]);
        let frames = vec![
            track(vec![layer(LayerContent::Solid([20, 60, 120, 255]), 1.0, None)]),
            // トランジション中（2 つを重みで足す）
            track(vec![layer(text("あいう ABC", 48.0, 0.0, 0.0), 0.35, tr(-30.0, 10.0, 1.3, 12.0, 1.0)), layer(LayerContent::Solid([200, 30, 30, 128]), 0.65, None)]),
            track(vec![layer(text("■ 回転", 40.0, 0.0, 0.0), 1.0, tr(80.5, -33.25, 0.77, -37.0, 0.6))]),
            track(vec![wipe]),
        ];
        let (a, b) = both(&g, 640, 360, 1280, &frames, none);
        let (max, mean, over) = diff(&a, &b, 2);
        eprintln!("layers: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-4, "max {max} mean {mean} over {over}");
    }

    /// ガラスが割れる（打った瞬間・ひびが走る途中・はじける前と後・落ちている途中・落ちきる前。下のトラックの上と、1 つのトラックの中で次の映像の上）
    #[test]
    fn matches_cpu_shatter() {
        let Some(g) = gpu() else { return };
        for p in [0.012f32, 0.08, 0.18, 0.24, 0.4, 0.62, 0.9] {
            let mut sh = layer(text("ガラス GLASS", 70.0, 0.0, 0.0), 1.0, None);
            sh.over = Some(glass(p));
            let mut black = layer(LayerContent::Solid([0, 0, 0, 255]), 1.0, None);
            black.over = Some(glass(p));
            let frames = vec![
                track(vec![layer(LayerContent::Solid([30, 90, 160, 255]), 1.0, None), layer(LayerContent::Solid([200, 180, 40, 255]), 0.0, None)]),
                track(vec![layer(text("次の映像", 50.0, 0.0, 60.0), 0.7, None), sh]),
                track(vec![layer(LayerContent::Solid([250, 250, 250, 255]), 0.3, None), black]),
            ];
            let (a, b) = both(&g, 640, 360, 1280, &frames, none);
            let (max, mean, over) = diff(&a, &b, 2);
            eprintln!("shatter {p}: max {max} mean {mean:.4} over2 {over:.6}");
            assert!(mean < 0.05 && over < 2e-3, "p {p}: max {max} mean {mean} over {over}");
        }
    }

    /// 飾りのあるトランジションの途中の 1 トラック（前の映像・次の映像・光と粒）
    fn festive(kind: lemonteavideo_core::TransitionKind, p: f32, old: LayerContent, new: LayerContent) -> TrackFrame {
        let cut = |c: LayerContent, incoming: bool| {
            let mut l = layer(c, 1.0, None);
            l.reveal = vec![crate::timeline::Reveal { kind, p, incoming, view: None }];
            l
        };
        track(vec![cut(old, false), cut(new, true), layer(LayerContent::Decor { kind, p, view: None }, 1.0, None)])
    }

    /// 前の映像を形にして重ねるトランジション（ページめくり・カーテン・ファスナー・パズル）が CPU と同じ。下のトラックの上と、透明な所のある文字でも
    #[test]
    fn matches_cpu_stage() {
        let Some(g) = gpu() else { return };
        for kind in lemonteavideo_core::TransitionKind::STAGE {
            for p in [0.03f32, 0.12, 0.3, 0.48, 0.66, 0.85] {
                let over = Some(crate::timeline::Over { kind, p, view: None });
                let old = Layer { over, ..layer(LayerContent::Nested { frames: vec![track(vec![layer(LayerContent::Solid([40, 110, 190, 255]), 1.0, None)]), track(vec![layer(text("前の映像 OLD", 90.0, 0.0, 0.0), 1.0, None)])], width: 640, height: 360 }, 1.0, None) };
                let letters = Layer { over, ..layer(text("文字だけ", 80.0, 0.0, 90.0), 1.0, None) };
                let frames = vec![track(vec![layer(LayerContent::Solid([230, 180, 60, 255]), 1.0, None), old]), track(vec![layer(text("次", 60.0, 200.0, -90.0), 1.0, None), letters])];
                let (a, b) = both(&g, 640, 360, 640, &frames, none);
                let (max, mean, over) = diff(&a, &b, 2);
                eprintln!("{kind:?} {p}: max {max} mean {mean:.4} over2 {over:.6}");
                assert!(max <= 4 && over < 5e-4, "{kind:?} {p}: max {max} mean {mean} over {over}");
            }
        }
    }

    /// 飾りのあるトランジション（流れ星・猫・ハートなど）: 切り分けた映像・光・粒が CPU と同じ。一番下のトラック（不透明な映像どうし）と、
    /// 下に別のトラックがある所（透明な所のある文字どうし）。帯に分けても同じ（`both` の中で確かめる）
    #[test]
    fn matches_cpu_festive() {
        let Some(g) = gpu() else { return };
        for (i, kind) in lemonteavideo_core::TransitionKind::DECOR.into_iter().chain(lemonteavideo_core::TransitionKind::FRUIT).enumerate() {
            for p in [0.27f32, 0.52, 0.68 + 0.02 * i as f32] {
                let frames = vec![
                    festive(kind, p, LayerContent::Solid([30, 60, 130, 255]), LayerContent::Solid([235, 220, 180, 255])),
                    festive(kind, (p + 0.1).min(0.99), text("前の映像 OLD", 60.0, 0.0, -50.0), text("次の映像 NEW", 70.0, 0.0, 40.0)),
                ];
                let (a, b) = both(&g, 480, 270, 480, &frames, none);
                let (max, mean, over) = diff(&a, &b, 2);
                eprintln!("{kind:?} {p:.2}: max {max} mean {mean:.4} over2 {over:.6}");
                assert!(same(max, mean, over, 2e-4), "{kind:?} {p}: max {max} mean {mean} over {over}");
            }
        }
    }

    /// VR の映像では、動きを見せるトランジションの画面（正面の見える範囲）の外側にも続きを描く: CPU と GPU・帯に分けた合成（`both` の中で確かめる）で
    /// 同じ絵。180 度の立体の片目と、360 度
    #[test]
    fn matches_cpu_outside_the_view() {
        use lemonteavideo_core::TransitionKind;
        use lemonteavideo_core::vr::Vr;
        let Some(g) = gpu() else { return };
        let kinds: Vec<TransitionKind> = TransitionKind::STAGE.into_iter().chain(TransitionKind::DECOR).chain(TransitionKind::FRUIT).chain([TransitionKind::GlassShatter]).collect();
        for (vr, w, h, right) in [(Vr::HalfLeftRight, 288u32, 320u32, Some(true)), (Vr::Full, 480, 240, None)] {
            let view = crate::eyes::view(w, h, &lemonteavideo_core::SequenceSettings { vr, ..Default::default() }, right);
            for (i, &kind) in kinds.iter().enumerate() {
                for p in [0.22f32 + 0.004 * i as f32, 0.58 + 0.01 * i as f32] {
                    let solid = |c: [u8; 4]| LayerContent::Solid(c);
                    let picture = |s: &str, back: [u8; 4]| LayerContent::Nested { frames: vec![track(vec![layer(solid(back), 1.0, None)]), track(vec![layer(text(s, 60.0, 0.0, 0.0), 1.0, None)])], width: w, height: h };
                    let (old, new) = (picture("前の映像 OLD", [40, 110, 190, 255]), picture("次の映像 NEW", [230, 200, 120, 255]));
                    let mut f = if kind.is_decor() {
                        festive(kind, p, old, new)
                    } else {
                        track(vec![layer(new, 1.0, None), Layer { over: Some(crate::timeline::Over { kind, p, view: None }), ..layer(old, 1.0, None) }])
                    };
                    f.layers.iter_mut().for_each(|l| crate::eyes::put_view(l, view));
                    let (a, b) = both(&g, w, h, w, &[f], none);
                    let (max, mean, over) = diff(&a, &b, 2);
                    eprintln!("{} {kind:?} {p:.2}: max {max} mean {mean:.4} over2 {over:.6}", vr.id());
                    assert!(same(max, mean, over, 6e-4), "{} {kind:?} {p}: max {max} mean {mean} over {over}", vr.id());
                }
            }
        }
    }

    /// 文字の出し方・消し方の途中（`show` は `TEXT_SHOWS` の番号、`t` は 0〜1 の進み）
    fn show_text(show: usize, out: bool, t: f64, set: impl Fn(&mut lemonteavideo_core::TextStyle, &mut lemonteavideo_core::effects::VideoEffect)) -> Layer {
        use lemonteavideo_core::effects::VideoEffect;
        let mut l = layer(text("星の歌 Star", 64.0, 0.0, 0.0), 1.0, Some(Transform { x: 12.0, y: -8.0, scale: 1.1, rotation_deg: 7.0, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 }));
        let mut e = VideoEffect::text_show(show, 1);
        e.set("show_in", if out { 0.0 } else { show as f64 + 1.0 });
        e.set("show_out", if out { show as f64 + 1.0 } else { 0.0 });
        e.set("progress", if out { 100.0 } else { t * 100.0 });
        e.set("leave", if out { t * 100.0 } else { 0.0 });
        let LayerContent::Text { style, .. } = &mut l.content else { unreachable!() };
        set(style, &mut e);
        l.fx = vec![e];
        l
    }

    /// 文字の出し方・消し方: 登場・退場の途中が CPU と GPU で同じ。帯に分けても同じ（`both` の中で確かめる）
    #[test]
    fn matches_cpu_text_show() {
        let Some(g) = gpu() else { return };
        let back = || track(vec![layer(LayerContent::Solid([26, 30, 58, 255]), 1.0, None)]);
        for (i, k) in lemonteavideo_core::effects::TEXT_SHOWS.iter().enumerate() {
            for (out, t) in [(false, 0.34), (false, 0.63), (false, 0.84), (true, 0.22), (true, 0.55)] {
                let (a, b) = both(&g, 640, 360, 640, &[back(), track(vec![show_text(i, out, t, |_, _| {})])], none);
                let (max, mean, over) = diff(&a, &b, 2);
                eprintln!("{} {} {t}: max {max} mean {mean:.4} over2 {over:.6}", k.id, if out { "out" } else { "in" });
                assert!(same(max, mean, over, 3e-4), "{} out {out} {t}: max {max} mean {mean} over {over}", k.id);
            }
        }
    }

    /// 縦書き・2 行・縁取りと影・2 重の縁取り・下線・単語や行ごと・選んだ色・曲げた文字・見える範囲と組み合わせても、CPU と GPU で同じ
    #[test]
    fn matches_cpu_text_show_with_styles() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let Some(g) = gpu() else { return };
        let back = || track(vec![layer(LayerContent::Solid([210, 214, 230, 255]), 1.0, None)]);
        let check = |name: &str, l: Layer| {
            let (a, b) = both(&g, 640, 360, 640, &[back(), track(vec![l])], none);
            let (max, mean, over) = diff(&a, &b, 2);
            eprintln!("{name}: max {max} mean {mean:.4} over2 {over:.6}");
            assert!(same(max, mean, over, 5e-4), "{name}: max {max} mean {mean} over {over}");
        };
        for (i, k) in lemonteavideo_core::effects::TEXT_SHOWS.iter().enumerate() {
            check(&format!("{} 縦書き", k.id), show_text(i, false, 0.6, |s, _| s.vertical = true));
            let mut two = show_text(i, true, 0.35, |s, e| {
                (s.outline_width, s.outline_color) = (5.0, "#402060".into());
                s.underline = Some(lemonteavideo_core::TextUnderline::for_size(64.0));
                e.set("unit", (i % 3) as f64);
                e.set("palette", 1.0);
            });
            let LayerContent::Text { text, .. } = &mut two.content else { unreachable!() };
            *text = "流れる 雲\nと 空".into();
            let mut border = VideoEffect::new(EffectKind::TextBorder, 2);
            border.set("border", 6.0);
            two.fx.push(border);
            two.region = Some([0.1, 0.0, 0.8, 1.0]);
            check(&format!("{} 2 行と縁取り", k.id), two);
        }
        let mut bent = show_text(1, false, 0.5, |_, _| {});
        let mut path = VideoEffect::new(EffectKind::TextPath, 3);
        path.set("bend", 1.0);
        bent.fx.push(path);
        check("曲げた文字と一緒に", bent);
        let mut moving = show_text(9, true, 0.3, |_, _| {});
        let mut a = VideoEffect::new(EffectKind::TextAnimate, 4);
        a.set("progress", 60.0);
        moving.fx.push(a);
        check("文字のアニメーションと一緒に", moving);
    }

    /// HDR（PQ・HLG）のタイムラインでも、飾りの色が CPU と GPU で同じで、白が SDR の白の基準を超えない（まぶしすぎない）
    #[test]
    fn festive_colours_on_hdr_timelines() {
        use lemonteavideo_core::{ColorSpace, TransitionKind};
        let Some(g) = gpu() else { return };
        let (w, h) = (320u32, 180u32);
        for cs in [ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg] {
            // 何枚も重ねた光の丸めの分 (255 段のうち 2 段) までは見逃す
            let white = (crate::hdr::Target::of(cs).white_signal() * 255.0).ceil() as u8 + if cfg!(windows) { 2 } else { 6 };
            let black = LayerContent::Solid([0, 0, 0, 255]);
            let cuts = [(TransitionKind::ShootingStar, 0.4), (TransitionKind::Bubbles, 0.5), (TransitionKind::Ribbons, 0.5), (TransitionKind::Hearts, 0.3), (TransitionKind::Kaleidoscope, 0.2), (TransitionKind::MagicCircle, 0.45), (TransitionKind::Watercolor, 0.4), (TransitionKind::Lemon, 0.35), (TransitionKind::Apple, 0.45), (TransitionKind::Pineapple, 0.42), (TransitionKind::Peach, 0.3), (TransitionKind::Carrot, 0.5)];
            // 文字の出し方・消し方（星くず・光でなぞる・にじみ・ネオン・折り紙・歩く猫・手書き）の光と粒・紙も
            let texts = [0, 2, 5, 7, 13, 14, 15, 17, 19, 20, 21, 22, 24].map(|i| (lemonteavideo_core::effects::TEXT_SHOWS[i].id.to_string(), vec![track(vec![layer(black.clone(), 1.0, None)]), track(vec![show_text(i, false, 0.62, |_, _| {})])]));
            // 割れるガラスの、打った所の光と、ひび・断面・きらめき
            let glass = [0.02, 0.35].map(|p| (format!("ガラス {p}"), vec![track(vec![layer(black.clone(), 1.0, None), Layer { over: Some(glass(p)), ..layer(black.clone(), 1.0, None) }])]));
            // 白い映像が形になるしかけ: 光の当たる所も、白より明るくならない
            let white_clip = LayerContent::Solid([255, 255, 255, 255]);
            let stage = TransitionKind::STAGE.map(|kind| (format!("{kind:?}"), vec![track(vec![layer(black.clone(), 1.0, None), Layer { over: Some(crate::timeline::Over { kind, p: 0.45, view: None }), ..layer(white_clip.clone(), 1.0, None) }])]));
            let mixed = [(TransitionKind::Kaleidoscope, 0.45), (TransitionKind::Watercolor, 0.5)].map(|(k, p)| (format!("白い {k:?}"), vec![festive(k, p, white_clip.clone(), white_clip.clone())]));
            for (kind, frames) in cuts.map(|(k, p)| (format!("{k:?}"), vec![festive(k, p, black.clone(), black.clone())])).into_iter().chain(texts).chain(glass).chain(stage).chain(mixed) {
                let mut cpu = Compositor::new(w, h, w, false, Box::new(none)).with_color(cs);
                let mut gpu = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap().with_color(cs);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                cpu.render_rgba(&frames, &mut a).unwrap();
                gpu.render_rgba(&frames, &mut b).unwrap();
                let (max, mean, over) = diff(&a, &b, 2);
                assert!(max <= 6 && over < 5e-4, "{cs:?} {kind:?}: max {max} mean {mean} over {over}");
                let top = a.chunks(4).map(|c| c[0].max(c[1]).max(c[2])).max().unwrap();
                assert!(top <= white && top as f32 > white as f32 * 0.8, "{cs:?} {kind:?}: いちばん明るい所 {top}、白 {white}");
            }
        }
    }

    /// トラックマット（アルファ・輝度とその反転）
    #[test]
    fn matches_cpu_matte() {
        let Some(g) = gpu() else { return };
        for mode in [MatteMode::Alpha, MatteMode::AlphaInverted, MatteMode::Luma, MatteMode::LumaInverted, MatteMode::LumaOnBlack, MatteMode::LumaPremultiplied] {
            let matte = vec![layer(text("MATTE", 120.0, 0.0, 0.0), 1.0, None), layer(LayerContent::Solid([128, 128, 128, 255]), 0.3, None)];
            let frames = vec![
                track(vec![layer(LayerContent::Solid([0, 80, 0, 255]), 1.0, None)]),
                TrackFrame { track_id: "m".into(), layers: vec![layer(LayerContent::Solid([250, 200, 40, 255]), 1.0, None)], matte: Some((matte, mode)) },
            ];
            let (a, b) = both(&g, 480, 270, 480, &frames, none);
            let (max, mean, over) = diff(&a, &b, 2);
            eprintln!("matte {mode:?}: max {max} mean {mean:.4} over2 {over:.6}");
            assert!(max <= 3 && over < 1e-4, "{mode:?}: max {max} mean {mean} over {over}");
        }
    }

    /// 黒い背景で録画した映像 (OBS の録画など): 直線の光で黒と混ざった半透明の色を戻すので、混ざる前の色を普通のマットで重ねたのと
    /// 同じになる (普通の明るさのマットでは暗くなる)。CPU と GPU の両方で
    #[test]
    fn matte_on_black_restores_edge_colour() {
        let Some(g) = gpu() else { return };
        let (w, h) = (64, 36);
        let solid = |c: [u8; 3]| layer(LayerContent::Solid([c[0], c[1], c[2], 255]), 1.0, None);
        let render = |main: [u8; 3], a: u8, mode| {
            let f = vec![track(vec![solid([200, 205, 215])]), TrackFrame { track_id: "m".into(), layers: vec![solid(main)], matte: Some((vec![solid([a; 3])], mode)) }];
            let (x, y) = both(&g, w, h, w, &f, none);
            let p = |v: &[u8]| [v[0] as i32, v[1] as i32, v[2] as i32];
            (p(&x), p(&y))
        };
        let far = |a: [i32; 3], b: [i32; 3]| (0..3).map(|k| (a[k] - b[k]).abs()).max().unwrap();
        for body in [[220u8, 200, 170], [180, 30, 30], [255, 255, 255]] {
            for a in [0u8, 40, 90, 128, 200, 255] {
                let k = a as f64 / 255.0;
                let rec = body.map(|v| (crate::hdr::linear_to_srgb(crate::hdr::srgb_to_linear(v as f64 / 255.0) * k) * 255.0).round() as u8);
                let want = render(body, a, MatteMode::Luma).0;
                let (cpu, gpu) = render(rec, a, MatteMode::LumaOnBlack);
                assert!(far(cpu, want) <= 4 && far(gpu, cpu) <= 1, "{body:?} a {a}: 録画 {rec:?} CPU {cpu:?} GPU {gpu:?} 正解 {want:?}");
                if a == 128 {
                    assert!(far(render(rec, a, MatteMode::Luma).0, want) > 5);
                }
            }
        }
    }

    /// A83: HDR (PQ・HLG) のタイムラインでも、SDR の白の単色は乗算で何もしない色、ルマのマットで全部見せる (SDR と同じ働き)。
    /// CPU と GPU の両方で
    #[test]
    fn hdr_white_is_neutral_in_blend_and_matte() {
        let Some(g) = gpu() else { return };
        let (w, h) = (96, 54);
        let base = || track(vec![layer(LayerContent::Solid([200, 120, 60, 255]), 1.0, None)]);
        let top = || layer(LayerContent::Solid([40, 160, 220, 255]), 1.0, None);
        use lemonteavideo_core::ColorSpace;
        for cs in [ColorSpace::Bt709, ColorSpace::Bt2020Pq, ColorSpace::Bt2020Hlg] {
            let render = |frames: &[TrackFrame]| {
                let mut cpu = Compositor::new(w, h, w, false, Box::new(none)).with_color(cs);
                let mut gpu = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap().with_color(cs);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                cpu.render_rgba(frames, &mut a).unwrap();
                gpu.render_rgba(frames, &mut b).unwrap();
                (a, b)
            };
            // 乗算で白を重ねても下の色のまま
            let mut white = layer(LayerContent::Solid([255, 255, 255, 255]), 1.0, None);
            white.blend = lemonteavideo_core::effects::BlendMode::Multiply;
            let (want, _) = render(&[base()]);
            let (a, b) = render(&[base(), track(vec![white])]);
            assert!(diff(&a, &want, 1).0 <= 1, "{cs:?} 乗算 (CPU): {:?} / {:?}", &a[..4], &want[..4]);
            assert!(diff(&b, &want, 1).0 <= 2, "{cs:?} 乗算 (GPU): {:?} / {:?}", &b[..4], &want[..4]);
            // 白の単色をルマのマットにすると、上のトラックが全部見える
            let (want, _) = render(&[base(), track(vec![top()])]);
            let matte = vec![layer(LayerContent::Solid([255, 255, 255, 255]), 1.0, None)];
            let (a, b) = render(&[base(), TrackFrame { track_id: "m".into(), layers: vec![top()], matte: Some((matte, MatteMode::Luma)) }]);
            assert!(diff(&a, &want, 1).0 <= 1, "{cs:?} マット (CPU): {:?} / {:?}", &a[..4], &want[..4]);
            assert!(diff(&b, &want, 1).0 <= 2, "{cs:?} マット (GPU): {:?} / {:?}", &b[..4], &want[..4]);
        }
    }

    /// A106: ワイプの見える範囲とプッシュのずらしは、エフェクトを掛けた結果に掛ける (ガラスの破片と同じ)。
    /// タイルはワイプの外にはみ出さず、ブラーを掛けたクリップはプッシュでそのまま横にずれる。CPU と GPU で同じ
    #[test]
    fn transition_geometry_after_effects() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let Some(g) = gpu() else { return };
        let (w, h) = (320u32, 180u32);
        let run = |frames: &[TrackFrame]| {
            let mut cpu = Compositor::new(w, h, w, false, Box::new(none));
            let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap();
            let (mut a, mut b) = (Vec::new(), Vec::new());
            cpu.render_rgba(frames, &mut a).unwrap();
            gc.render_rgba(frames, &mut b).unwrap();
            (a, b)
        };
        let alpha_at = |img: &[u8], x: u32, y: u32| img[((y * w + x) * 4 + 3) as usize];
        // ワイプ (右半分) × タイル: 左半分には何も描かない
        let mut tiled = layer(text("TILE", 60.0, 0.0, 0.0), 1.0, None);
        tiled.fx = vec![VideoEffect::new(EffectKind::Tile, 1)];
        tiled.region = Some([0.5, 0.0, 1.0, 1.0]);
        let (a, b) = run(&[track(vec![tiled.clone()])]);
        let mut none_tile = tiled.clone();
        none_tile.region = None;
        let (full, _) = run(&[track(vec![none_tile])]);
        assert!((0..h).any(|y| (0..w / 2).any(|x| alpha_at(&full, x, y) > 0)), "タイルが左半分にも描かれる場面にする");
        for (name, img) in [("CPU", &a), ("GPU", &b)] {
            let leak = (0..h).flat_map(|y| (0..w / 2 - 1).map(move |x| (x, y))).filter(|&(x, y)| alpha_at(img, x, y) > 0).count();
            assert_eq!(leak, 0, "{name}: ワイプの外に描いた画素 {leak}");
        }
        let (max, _, over) = diff(&a, &b, 2);
        assert!(max <= 3 && over < 1e-3, "ワイプ × タイル: max {max} over {over}");
        // プッシュ × ブラー: ずらさずに描いた結果を 40 画素ずらしたものと同じ
        let mut blurred = layer(text("PUSH", 70.0, -40.0, 0.0), 1.0, None);
        let mut blur = VideoEffect::new(EffectKind::Blur, 1);
        blur.set("radius", 6.0);
        blurred.fx = vec![blur];
        let (still, _) = run(&[track(vec![blurred.clone()])]);
        blurred.push = 40.0;
        let (a, b) = run(&[track(vec![blurred])]);
        for (name, img) in [("CPU", &a), ("GPU", &b)] {
            let mut worst = 0u8;
            for y in 0..h {
                for x in 40..w {
                    for k in 0..4 {
                        let i = ((y * w + x) * 4 + k) as usize;
                        let j = ((y * w + x - 40) * 4 + k) as usize;
                        worst = worst.max(img[i].abs_diff(still[j]));
                    }
                }
            }
            assert!(worst <= 3, "{name}: プッシュでずらした結果が、ずらす前と {worst} 違う");
        }
        let (max, _, over) = diff(&a, &b, 2);
        assert!(max <= 3 && over < 1e-3, "プッシュ × ブラー: max {max} over {over}");
    }

    /// グループ（ネスト）: 縦長のタイムラインを横長に、位置・大きさ・不透明度つきで
    #[test]
    fn matches_cpu_nested() {
        let Some(g) = gpu() else { return };
        let inner = vec![track(vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)]), track(vec![layer(text("中", 300.0, 0.0, 0.0), 1.0, None)])];
        let frames = vec![
            track(vec![layer(LayerContent::Solid([30, 30, 30, 255]), 1.0, None)]),
            track(vec![layer(LayerContent::Nested { frames: inner, width: 1080, height: 1920 }, 1.0, Some(Transform { x: 100.0, y: 20.0, scale: 0.8, rotation_deg: 5.0, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 }))]),
        ];
        let (a, b) = both(&g, 640, 360, 1920, &frames, none);
        let (max, mean, over) = diff(&a, &b, 2);
        eprintln!("nested: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-3, "max {max} mean {mean} over {over}");
    }

    /// 静止画と透過付きの動画（どちらも RGBA で送る）
    #[test]
    fn matches_cpu_still_and_alpha_video() {
        let Some(g) = gpu() else { return };
        let (Some(logo), Some(alpha)) = (testmedia("logo.png"), testmedia("alpha.mov")) else { return };
        let frames = vec![
            track(vec![layer(LayerContent::Solid([40, 90, 160, 255]), 1.0, None)]),
            track(vec![layer(LayerContent::Media { media_id: "logo".into(), time: 0.0, still: true, native: 1.0 }, 1.0, Some(Transform { x: -50.0, y: 0.0, scale: 0.6, rotation_deg: 10.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }))]),
            track(vec![layer(LayerContent::Media { media_id: "alpha".into(), time: 0.5, still: false, native: 1.0 }, 1.0, None)]),
        ];
        let res = move |id: &str| match id {
            "logo" => Some(logo.clone()),
            "alpha" => Some(alpha.clone()),
            _ => None,
        };
        let (a, b) = both(&g, 640, 360, 640, &frames, res);
        let (max, mean, over) = diff(&a, &b, 2);
        eprintln!("still+alpha: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-4, "max {max} mean {mean} over {over}");
    }

    /// YUV（リミテッドレンジ、BT.709）→ RGB8。`gpu.wgsl` の `fs_convert` と同じ式
    fn yuv_rgb(y: f32, cb: f32, cr: f32) -> [u8; 3] {
        let (kr, kb) = (0.2126f32, 0.0722f32);
        let y = (y - 16.0) / 219.0;
        let (pb, pr) = ((cb - 128.0) / 224.0, (cr - 128.0) / 224.0);
        let r = y + 2.0 * (1.0 - kr) * pr;
        let b = y + 2.0 * (1.0 - kb) * pb;
        let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
        [r, g, b].map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
    }

    /// 4:2:0 のフレームを CPU で RGBA にする参照。GPU と同じ双線形の色差（横は左の画素、縦は 2 行の間の位置）
    fn ref_rgba(f: &lemonteavideo_media::video::Frame) -> Vec<u8> {
        let (w, h) = (f.width as usize, f.height as usize);
        let (cw, chh) = (w / 2, h / 2);
        let yp = &f.data[..w * h];
        let up = &f.data[w * h..w * h + cw * chh];
        let vp = &f.data[w * h + cw * chh..];
        let samp = |pl: &[u8], fx: f32, fy: f32| -> f32 {
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = (fx - x0, fy - y0);
            let at = |x: f32, y: f32| pl[(y.clamp(0.0, chh as f32 - 1.0) as usize) * cw + x.clamp(0.0, cw as f32 - 1.0) as usize] as f32;
            let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1.0, y0) * tx;
            let bot = at(x0, y0 + 1.0) * (1.0 - tx) + at(x0 + 1.0, y0 + 1.0) * tx;
            top * (1.0 - ty) + bot * ty
        };
        let mut out = vec![255u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32 * 0.5, y as f32 * 0.5 - 0.25);
                let rgb = yuv_rgb(yp[y * w + x] as f32, samp(up, fx, fy), samp(vp, fx, fy));
                out[(y * w + x) * 4..(y * w + x) * 4 + 3].copy_from_slice(&rgb);
            }
        }
        out
    }

    /// 普通の動画（4:2:0）: GPU は YUV のまま送って GPU で RGB にする。
    /// (1) GPU の結果は、同じ式（双線形の色差）を CPU で計算した参照とほぼ同じ
    /// (2) CPU の合成（swscale の正確な計算。`exact_rgb`）も、同じ参照に近い（違いは、色の境目での色差の補間だけ）
    /// (3) CPU の合成と GPU の合成で、明るさの偏りがない
    #[test]
    fn matches_cpu_video_420() {
        let Some(g) = gpu() else { return };
        let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let (w, h) = (640, 360);
        let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 2.0, still: false, native: 1.0 }, 1.0, None)])];
        let p2 = p.clone();
        let (cpu, gpu_out) = both(&g, w, h, w, &frames, move |_| Some(p2.clone()));
        let mut cur = lemonteavideo_media::cursor::FrameCursor::new(lemonteavideo_media::video::VideoDecoder::open_gpu(&p, w, h, true, false).unwrap());
        let f = cur.frame_at(2.0).unwrap().unwrap();
        assert_eq!((f.width, f.height, f.format), (w, h, OutFormat::Yuv420p));
        let (max, mean, _) = diff(&gpu_out, &ref_rgba(f), 2);
        println!("GPU と双線形の参照: max {max} mean {mean:.4}");
        assert!(max <= if soft(&g) { 4 } else { 2 }, "GPU と双線形の参照: max {max} mean {mean}");
        let (max, mean, over) = diff(&cpu, &ref_rgba(f), 8);
        println!("CPU (swscale) と双線形の参照: max {max} mean {mean:.4} over8 {over:.6}");
        assert!(mean < 0.5 && over < 0.015, "CPU と双線形の参照: max {max} mean {mean} over {over}");
        let (max, mean, over) = diff(&cpu, &gpu_out, 8);
        println!("CPU と GPU: max {max} mean {mean:.4} over8 {over:.6}");
        assert!(mean < 0.5 && over < 0.015, "CPU と GPU: max {max} mean {mean} over {over}");
        // 明るさの偏り（RGB の平均の差）がない
        let avg = |d: &[u8]| d.chunks_exact(4).map(|p| (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0).sum::<f64>() / (d.len() / 4) as f64;
        println!("明るさの平均: CPU {:.3} GPU {:.3}", avg(&cpu), avg(&gpu_out));
        assert!((avg(&cpu) - avg(&gpu_out)).abs() < 0.1, "CPU {} GPU {}", avg(&cpu), avg(&gpu_out));
    }

    /// VR の切り出しの 1 枚
    fn vr_layer(inner: LayerContent, view: lemonteavideo_core::vr::VrView, size: (u32, u32), w: u32, h: u32) -> Vec<TrackFrame> {
        let l = layer(LayerContent::Vr { inner: Box::new(inner), view, size }, 1.0, None);
        vec![track(vec![layer(LayerContent::Nested { frames: vec![track(vec![l])], width: w, height: h }, 1.0, None)])]
    }

    /// 画素の色がその位置（目の絵の中の横を赤、縦を緑。右目は青を明るく）を表す、正距円筒の絵の PNG
    fn vr_chart(dir: &std::path::Path, kind: lemonteavideo_core::vr::Vr, w: u32, h: u32) -> PathBuf {
        let [_, _, pw, ph] = kind.part(false);
        let (pw, ph) = ((w as f64 * pw) as u32, (h as f64 * ph) as u32);
        let level = |i: u32, n: u32| (((i % n) as f64 + 0.5) / n as f64 * 255.0).round() as u8;
        let raw: Vec<u8> = (0..w * h).map(|i| (i % w, i / w)).flat_map(|(x, y)| [level(x, pw), level(y, ph), if x >= pw || y >= ph { 200 } else { 50 }, 255]).collect();
        let (from, to) = (dir.join("chart.raw"), dir.join(format!("{}.png", kind.id())));
        std::fs::write(&from, raw).unwrap();
        let ok = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
            .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-i"])
            .arg(&from)
            .arg(&to)
            .status()
            .unwrap();
        assert!(ok.success());
        to
    }

    /// VR の切り出し: 画面のどの点にも、計算どおりの向きの絵が見える。CPU・GPU・帯に分けた合成で同じ。180 度の後ろは透明
    #[test]
    fn vr_shows_the_right_direction() {
        use lemonteavideo_core::vr::{Vr, VrView};
        let Some(g) = gpu() else { return };
        let dir = std::env::temp_dir().join(format!("ltv_vr_chart_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (kind, iw, ih) in [(Vr::Full, 1024, 512), (Vr::HalfLeftRight, 1024, 576), (Vr::FullTopBottom, 512, 512)] {
            let png = vr_chart(&dir, kind, iw, ih);
            for (yaw, pitch, roll, fov, right_eye, w, h) in [(0.0, 0.0, 0.0, 90.0, false, 320, 180), (30.0, -20.0, 0.0, 120.0, true, 320, 180), (170.0, 40.0, 15.0, 60.0, false, 180, 320), (-80.0, 85.0, -30.0, 90.0, true, 64, 64)] {
                // 180 度では、絵のある前の側を（端の向こうの、絵のない所も入る）
                let yaw = if kind.half() { yaw * 0.4 } else { yaw };
                let v = VrView { right_eye, yaw, pitch, roll, fov, ..VrView::front(kind) };
                let still = LayerContent::Media { media_id: "chart".into(), time: 0.0, still: true, native: 1.0 };
                let (cpu, gpu) = {
                    let p = png.clone();
                    both(&g, w, h, w, &vr_layer(still, v, (iw, ih), w, h), move |_| Some(p.clone()))
                };
                let (max, _, over) = diff(&cpu, &gpu, 2);
                assert!(max <= 12 && over < 0.003, "{v:?}: CPU と GPU の差 {max}、2 を超える割合 {over}");
                let (m, f) = (v.turn(), v.focal(w as f64, h as f64));
                let mut seen = 0;
                for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                    let r = [(x as f64 + 0.5 - w as f64 / 2.0) / f, (h as f64 / 2.0 - y as f64 - 0.5) / f, 1.0];
                    let d = m.map(|m| m[0] * r[0] + m[1] * r[1] + m[2] * r[2]);
                    let (s, t) = (d[0].atan2(d[2]).to_degrees() / kind.span() + 0.5, 0.5 - d[1].atan2(d[0].hypot(d[2])).to_degrees() / 180.0);
                    let c = &gpu[(y * w + x) as usize * 4..][..4];
                    // 左右の端（360 度では色が飛ぶ。真上・真下に近いほど、1 画素に入る方位が広い）と、真上・真下のすぐそばは見ない
                    let edge = 0.02 / (t * std::f64::consts::PI).sin().max(0.05);
                    let pole = !(0.06..=0.94).contains(&t);
                    if !(-edge..=1.0 + edge).contains(&s) && !pole {
                        assert_eq!(c[3], 0, "{v:?} ({x}, {y}): 後ろに絵がある");
                    }
                    if !(edge..=1.0 - edge).contains(&s) || pole {
                        continue;
                    }
                    let want = [s * 255.0, t * 255.0, if right_eye && kind != Vr::Full { 200.0 } else { 50.0 }];
                    for k in 0..3 {
                        assert!((c[k] as f64 - want[k]).abs() <= 2.0, "{v:?} ({x}, {y}): {c:?}、正しくは {want:?}");
                    }
                    seen += 1;
                }
                assert!(seen > w * h / 4, "{v:?}: 見た点が {seen} 個だけ");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VR のタイムラインの 1 枚
    fn on_sphere(inner: LayerContent, map: crate::sphere::Map, view: lemonteavideo_core::vr::VrView, onto: lemonteavideo_core::vr::Vr, size: (u32, u32)) -> Vec<TrackFrame> {
        vec![track(vec![layer(LayerContent::Sphere { inner: Box::new(inner), map, view, onto, size }, 1.0, None)])]
    }

    /// VR のタイムラインに置いた平らな絵: 置いた向きに、決めた大きさで、両目に距離の分だけずれて見える。後ろは透明。CPU・GPU・帯に分けた合成で同じ
    #[test]
    fn flat_picture_floats_in_vr() {
        use lemonteavideo_core::vr::{Eyes, Vr, VrView};
        let Some(g) = gpu() else { return };
        let dir = std::env::temp_dir().join(format!("ltv_vr_flat_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 位置を色で表す絵を、枠 (640x360) いっぱいに
        let png = vr_chart(&dir, Vr::Full, 640, 360);
        for (onto, w, h) in [(Vr::HalfLeftRight, 640, 360), (Vr::Full, 640, 320), (Vr::FullTopBottom, 320, 320), (Vr::Half, 300, 300)] {
            for (yaw, pitch, roll, fov, distance) in [(0.0, 0.0, 0.0, 60.0, 2.0), (30.0, -20.0, 25.0, 80.0, 0.4), (-50.0, 60.0, 0.0, 50.0, 100.0), (170.0, 10.0, 0.0, 60.0, 1.0)] {
                if onto.half() && f64::abs(yaw) > 90.0 {
                    continue;
                }
                let v = VrView { yaw, pitch, roll, fov, distance, ..VrView::screen() };
                let still = LayerContent::Media { media_id: "chart".into(), time: 0.0, still: true, native: 1.0 };
                let inner = LayerContent::Nested { frames: vec![track(vec![layer(still, 1.0, None)])], width: 640, height: 360 };
                let (cpu, gpu) = {
                    let p = png.clone();
                    both(&g, w, h, w, &on_sphere(inner, crate::sphere::Map::Screen { canvas: 640, ipd: VrView::IPD_DEFAULT }, v, onto, (640, 360)), move |_| Some(p.clone()))
                };
                let (max, _, over) = diff(&cpu, &gpu, 3);
                assert!(max <= 40 && over < 0.004, "{onto:?} {v:?}: CPU と GPU の差 {max}、3 を超える割合 {over}");
                let mut seen = [0u32; 2];
                for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                    let (right, d) = onto.direction((x as f64 + 0.5) / w as f64, (y as f64 + 0.5) / h as f64);
                    let eye = (onto.eyes() != Eyes::One).then_some(right);
                    let (m, f) = (v.for_eye(eye, VrView::IPD_DEFAULT).turn(), v.focal(640.0, 360.0));
                    let s: [f64; 3] = std::array::from_fn(|i| (0..3).map(|j| m[j][i] * d[j]).sum());
                    let (a, b) = if s[2] > 0.01 { (0.5 + s[0] / s[2] * f / 640.0, 0.5 - s[1] / s[2] * f / 360.0) } else { (-9.0, -9.0) };
                    let c = &gpu[((y * w + x) * 4) as usize..][..4];
                    let out = |e: f64| !(-e..=1.0 + e).contains(&a) || !(-e..=1.0 + e).contains(&b);
                    if out(0.06) {
                        assert_eq!(c[3], 0, "{onto:?} {v:?} ({x}, {y}): 画面の外に絵がある");
                    } else if !out(-0.06) {
                        assert!(c[3] == 255 && (c[0] as f64 - a * 255.0).abs() <= 6.0 && (c[1] as f64 - b * 255.0).abs() <= 6.0, "{onto:?} {v:?} ({x}, {y}): {c:?}、正しくは {:.0} {:.0}", a * 255.0, b * 255.0);
                        seen[right as usize] += 1;
                    }
                }
                assert!(seen[0] > 100 && (seen[1] > 100 || onto.eyes() == Eyes::One), "{onto:?} {v:?}: {seen:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 種類の違う VR の絵・正面を直した VR の絵を貼る: どの向きにも、元の絵の同じ向きの絵が見える。立体でない絵は両目に同じ絵、
    /// 180 度の絵の後ろは透明。CPU・GPU・帯に分けた合成で同じ
    #[test]
    fn vr_picture_matches_the_timeline() {
        use lemonteavideo_core::vr::{Eyes, Vr, VrView};
        let Some(g) = gpu() else { return };
        let dir = std::env::temp_dir().join(format!("ltv_vr_globe_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (kind, iw, ih) in [(Vr::Full, 1024, 512), (Vr::HalfLeftRight, 1024, 576), (Vr::Half, 512, 512), (Vr::FullTopBottom, 512, 512)] {
            let png = vr_chart(&dir, kind, iw, ih);
            for (onto, w, h) in [(Vr::HalfLeftRight, 480, 270), (Vr::Full, 480, 240), (Vr::FullLeftRight, 480, 240)] {
                for (yaw, pitch, roll) in [(0.0, 0.0, 0.0), (25.0, -10.0, 5.0)] {
                    let v = VrView { yaw, pitch, roll, ..VrView::front(kind) };
                    let still = LayerContent::Media { media_id: "chart".into(), time: 0.0, still: true, native: 1.0 };
                    let (cpu, gpu) = {
                        let p = png.clone();
                        both(&g, w, h, w, &on_sphere(still, crate::sphere::Map::Globe, v, onto, (iw, ih)), move |_| Some(p.clone()))
                    };
                    let (max, _, over) = diff(&cpu, &gpu, 3);
                    assert!(max <= 60 && over < 0.004, "{kind:?} → {onto:?} {v:?}: CPU と GPU の差 {max}、3 を超える割合 {over}");
                    let m = v.turn();
                    let mut seen = 0;
                    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                        let (right, d) = onto.direction((x as f64 + 0.5) / w as f64, (y as f64 + 0.5) / h as f64);
                        let r = m.map(|m| m[0] * d[0] + m[1] * d[1] + m[2] * d[2]);
                        let (lon, lat) = (r[0].atan2(r[2]).to_degrees(), r[1].atan2(r[0].hypot(r[2])).to_degrees());
                        let (s, t) = (lon / kind.span() + 0.5, 0.5 - lat / 180.0);
                        let c = &gpu[((y * w + x) * 4) as usize..][..4];
                        let edge = 0.03;
                        // 真上・真下の近くは、1 画素に入る方位が広い
                        if lat.abs() > 70.0 {
                            continue;
                        }
                        if kind.half() && !(-edge..=1.0 + edge).contains(&s) {
                            assert_eq!(c[3], 0, "{kind:?} → {onto:?} ({x}, {y}): 後ろに絵がある");
                            continue;
                        }
                        if !(edge..=1.0 - edge).contains(&s) {
                            continue;
                        }
                        // 立体の並びが両方にあるときだけ、右目には右目の絵（青が明るい）
                        let eye = right && kind.eyes() != Eyes::One && onto.eyes() != Eyes::One;
                        let want = [s * 255.0, t * 255.0, if eye { 200.0 } else { 50.0 }];
                        for k in 0..3 {
                            assert!((c[k] as f64 - want[k]).abs() <= 3.0, "{kind:?} → {onto:?} {v:?} ({x}, {y}): {c:?}、正しくは {want:?}");
                        }
                        seen += 1;
                    }
                    assert!(seen > w * h / 5, "{kind:?} → {onto:?} {v:?}: {seen}");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VR のタイムラインを通しで: VR と決めた素材は全体に、普通の動画と文字は空間に浮かぶ画面になる。フェードと合成モードも効く
    #[test]
    fn vr_timeline_mixes_flat_and_vr() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::vr::Vr;
        use lemonteavideo_core::*;
        let Some(g) = gpu() else { return };
        let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let mut ed = Editor::new(Project::new("t", SequenceSettings { width: 1280, height: 720, vr: Vr::HalfLeftRight, ..Default::default() }));
        let info = lemonteavideo_media::probe::probe(&p).unwrap();
        let add = |ed: &mut Editor| ed.apply(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info.clone()), proxy: None, fingerprint: None }).unwrap().created[0].clone();
        let (vr, flat) = (add(&mut ed), add(&mut ed));
        ed.apply(Command::SetMediaVr { media_id: vr.clone(), vr: Some(Vr::HalfLeftRight) }).unwrap();
        let s = ed.apply(Command::CreateTimeline { name: "s".into(), settings: None }).unwrap().created[0].clone();
        let put = |ed: &mut Editor, source: ClipSource| {
            let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t, source, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone()
        };
        let media = |id: &String| ClipSource::Media { media_id: id.clone(), stream_index: None };
        put(&mut ed, media(&vr));
        let screen = put(&mut ed, media(&flat));
        let text = put(&mut ed, ClipSource::Text { text: "VR".into(), style: TextStyle { size: 200.0, ..Default::default() } });
        let shot = |ed: &Editor| {
            let v = crate::timeline::TimelineView::new(&ed.project, &s).unwrap();
            let q = p.clone();
            both(&g, 1280, 720, 1280, &v.frame_at(1.0), move |_| Some(q.clone()))
        };
        let (cpu, all) = shot(&ed);
        let (max, mean, over) = diff(&cpu, &all, 12);
        assert!(mean < 0.6 && over < 0.01, "CPU と GPU: max {max} mean {mean} over {over}");
        ed.apply(Command::SetClipDisabled { timeline_id: s.clone(), clip_ids: vec![screen, text], disabled: true }).unwrap();
        let (_, only) = shot(&ed);
        // 幅 60 度の画面: 片目 (640 画素 = 180 度) の真ん中の 213 画素くらいだけが変わる。両目で、横にずれた同じ所
        let changed = |x0: u32| -> (u32, u32, u32, u32) {
            let hit: Vec<(u32, u32)> = (0..720).flat_map(|y| (0..640).map(move |x| (x, y))).filter(|(x, y)| { let i = ((y * 1280 + x0 + x) * 4) as usize; (0..3).any(|k| all[i + k].abs_diff(only[i + k]) > 24) }).collect();
            (hit.iter().map(|p| p.0).min().unwrap(), hit.iter().map(|p| p.0).max().unwrap(), hit.iter().map(|p| p.1).min().unwrap(), hit.iter().map(|p| p.1).max().unwrap())
        };
        let (l, r) = (changed(0), changed(640));
        println!("左目 {l:?} 右目 {r:?}");
        assert!(l.0.abs_diff(216) < 12 && l.1.abs_diff(429) < 12 && l.2 > 280 && l.3 < 440, "{l:?}");
        // 2 m 先: 片目 0.917 度 = 3.3 画素ずつ、左目は右へ・右目は左へ
        assert!((4..=9).contains(&(l.0 as i32 - r.0 as i32)) && (4..=9).contains(&(l.1 as i32 - r.1 as i32)), "{l:?} {r:?}");
    }

    /// 2 枚の絵（前・後のクリップ）の、左目・右目・両目を並べたもの
    fn eye_pictures(dir: &std::path::Path, kind: lemonteavideo_core::vr::Vr, w: u32, h: u32) -> [[PathBuf; 3]; 2] {
        let make = |args: &[&str], out: &std::path::Path| {
            assert!(std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg()).args(["-v", "error", "-y"]).args(args).arg(out).status().unwrap().success());
        };
        [("a", format!("testsrc2=s={w}x{h}:d=1")), ("b", format!("gradients=s={w}x{h}:d=1:seed=3:c0=orange:c1=navy:x0=0:y0=0:x1={}:y1={}", w - 1, h - 1))].map(|(n, art)| {
            let [l, r, both] = ["l", "r", kind.id()].map(|x| dir.join(format!("{n}_{}_{x}.png", kind.id())));
            make(&["-f", "lavfi", "-i", &art, "-frames:v", "1"], &l);
            make(&["-i", l.to_str().unwrap(), "-vf", "hue=h=90,scroll=h=0.05"], &r);
            let join = match kind.eyes() {
                lemonteavideo_core::vr::Eyes::LeftRight => "hstack",
                lemonteavideo_core::vr::Eyes::TopBottom => "vstack",
                lemonteavideo_core::vr::Eyes::One => "[0]null",
            };
            make(&["-i", l.to_str().unwrap(), "-i", r.to_str().unwrap(), "-filter_complex", join], &both);
            [l, r, both]
        })
    }

    /// 絵 2 枚を 4 秒ずつ並べたプロジェクト: (編集, タイムライン, クリップ)。設定が VR なら、絵も VR の素材
    fn two_clips(pics: &[PathBuf; 2], st: &lemonteavideo_core::SequenceSettings) -> (lemonteavideo_core::Editor, String, Vec<String>) {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::*;
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "s".into(), settings: None }).unwrap().created[0].clone();
        let t = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V".into() }).unwrap().created[0].clone();
        let clips = pics.iter().enumerate().map(|(k, p)| {
            let info = lemonteavideo_media::probe::probe(p).unwrap();
            let m = ed.apply(Command::AddMedia { path: p.to_string_lossy().into_owned(), info: Some(info), proxy: None, fingerprint: None }).unwrap().created[0].clone();
            if st.vr.is_vr() {
                ed.apply(Command::SetMediaVr { media_id: m.clone(), vr: Some(st.vr) }).unwrap();
            }
            let source = ClipSource::Media { media_id: m, stream_index: None };
            ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: t.clone(), source, start: Rational::integer(k as i64 * 4), source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone()
        });
        let clips = clips.collect();
        (ed, s, clips)
    }

    /// 素材の ID → ファイル
    fn resolver(ed: &lemonteavideo_core::Editor) -> impl Fn(&str) -> Option<PathBuf> + Send + Clone + 'static {
        let map: HashMap<String, PathBuf> = ed.project.media.iter().map(|m| (m.id.clone(), PathBuf::from(&m.path))).collect();
        move |id: &str| map.get(lemonteavideo_core::plain_key(id)).cloned()
    }

    /// VR の映像の、動きを見せるトランジションは、正面の見える範囲で動く: 範囲の真ん中は、そこだけを切り出した普通の動画と同じ絵。範囲の外にも、
    /// 同じ場面の続きが出て、始まる前と終わったあとの映像には切れ目なくつながる。立体では、飾りが瞳孔間距離と距離（2 m）の分だけ左右の目でずれる
    /// （映像はずれない）。CPU と GPU でも同じ
    #[test]
    fn vr_animations_stay_in_view() {
        use lemonteavideo_core::command::{Command, TransitionEdge};
        use lemonteavideo_core::vr::Vr;
        use lemonteavideo_core::*;
        let Some(g) = gpu() else { return };
        let dir = std::env::temp_dir().join(format!("ltv-eyes3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ew, eh) = (720u32, 720u32);
        // 違っていた所は、まとめて出す
        let mut bad: Vec<String> = Vec::new();
        for (kind, ipd) in [(Vr::HalfLeftRight, 64.0), (Vr::HalfLeftRight, 200.0), (Vr::Half, 64.0)] {
            let stereo = kind == Vr::HalfLeftRight;
            let w = if stereo { ew * 2 } else { ew };
            let pics = eye_pictures(&dir, kind, ew, eh);
            let st = SequenceSettings { width: w, height: eh, vr: kind, vr_ipd: ipd, color_extended: true, edit_extended: true, ..Default::default() };
            let mut vr = two_clips(&pics.clone().map(|p| p[2].clone()), &st);
            // 見える範囲: 1 度 4 画素で、横 100 度・縦 84 度。2 m 先の、両目のずれ
            let (vw, vh) = (400u32, 336u32);
            let shift = if stereo { ((ipd / 2000.0 / 2.0f64).asin().to_degrees() * 4.0).round() as i64 } else { 0 };
            assert_eq!(shift, if !stereo { 0 } else if ipd == 64.0 { 4 } else { 11 });
            // 目ごとの、真ん中を切り出した絵の、普通のタイムライン
            let mut flats: Vec<_> = (0..if stereo { 2 } else { 1 })
                .map(|e| {
                    let x = (ew - vw) as i64 / 2 + if e == 0 { shift } else { -shift };
                    let cut = [0, 1].map(|n| {
                        let out = dir.join(format!("cut_{}_{ipd}_{n}_{e}.png", kind.id()));
                        let crop = format!("crop={vw}:{vh}:{x}:{}", (eh - vh) / 2);
                        assert!(std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg()).args(["-v", "error", "-y", "-i"]).arg(&pics[n][e]).args(["-vf", &crop]).arg(&out).status().unwrap().success());
                        out
                    });
                    two_clips(&cut, &SequenceSettings { width: vw, height: vh, vr: Vr::Flat, ..st.clone() })
                })
                .collect();
            let mut big = GpuCompositor::new(g.clone(), w, eh, w, false, Box::new(resolver(&vr.0))).unwrap();
            let mut small: Vec<GpuCompositor> = flats.iter().map(|f| GpuCompositor::new(g.clone(), vw, vh, vw, false, Box::new(resolver(&f.0))).unwrap()).collect();
            let frame = |p: &(Editor, String, Vec<String>), t: f64| crate::timeline::TimelineView::new(&p.0.project, &p.1).unwrap().frame_at(t);
            let draw = |c: &mut GpuCompositor, f: &[TrackFrame]| { let mut o = Vec::new(); c.render_rgba(f, &mut o).unwrap(); o };
            let (old, new) = (draw(&mut big, &frame(&vr, 1.0)), draw(&mut big, &frame(&vr, 7.0)));
            let kinds: Vec<TransitionKind> = TransitionKind::STAGE.into_iter().chain(TransitionKind::DECOR).chain(TransitionKind::FRUIT).chain([TransitionKind::GlassShatter]).collect();
            for (n, k) in kinds.into_iter().enumerate().filter(|(n, _)| ipd == 64.0 || n % 5 == 0) {
                for p in flats.iter_mut().chain([&mut vr]) {
                    let transition = Some(Transition { kind: k, duration: Rational::integer(2) });
                    p.0.apply(Command::SetClipTransition { timeline_id: p.1.clone(), clip_id: p.2[1].clone(), edge: TransitionEdge::In, audio: false, transition }).unwrap();
                }
                // 範囲の外で、前後の映像のどちらでもない画素（飾り・光・形を変えた映像）の割合
                let mut lively = 0.0f64;
                for at in [3.5, 4.3] {
                    let got = draw(&mut big, &frame(&vr, at));
                    for (e, (f, c)) in flats.iter().zip(&mut small).enumerate() {
                        let want = draw(c, &frame(f, at));
                        let left = e as u32 * ew;
                        let x0 = (left + (ew - vw) / 2) as i64 + if e == 0 { shift } else { -shift };
                        let (mut worst, mut sum, mut count) = (0u8, 0u64, 0u64);
                        for y in vh * 3 / 10..vh * 7 / 10 {
                            for x in vw * 3 / 10..vw * 7 / 10 {
                                let a = &got[(((y + (eh - vh) / 2) * w) as usize + (x0 + x as i64) as usize) * 4..][..4];
                                let b = &want[((y * vw + x) * 4) as usize..][..4];
                                for i in 0..4 {
                                    let d = a[i].abs_diff(b[i]);
                                    (worst, sum, count) = (worst.max(d), sum + d as u64, count + 1);
                                }
                            }
                        }
                        let mean = sum as f64 / count as f64;
                        // 後半は、めくるページや渦が範囲の外まで届くように少しずつ速くなり、外側から来たものも横切る
                        if if at < 4.0 { worst > 6 || mean >= 0.1 } else { mean >= 0.4 } {
                            bad.push(format!("{} {k:?} {at} 目 {e}: 真ん中が違う (最大 {worst}、平均 {mean:.3})", kind.id()));
                        }
                        let outside = |x: u32, y: u32| (x as i64) < x0 || x as i64 >= x0 + vw as i64 || y < (eh - vh) / 2 || y >= (eh + vh) / 2;
                        let (mut other, mut all) = (0u64, 0u64);
                        for (x, y) in (0..eh).step_by(2).flat_map(|y| (left..left + ew).step_by(2).map(move |x| (x, y))).filter(|(x, y)| outside(*x, *y)) {
                            let i = ((y * w + x) * 4) as usize;
                            let far = |img: &[u8]| (0..3).any(|c| got[i + c].abs_diff(img[i + c]) > 6);
                            (other, all) = (other + u64::from(far(&old) && far(&new)), all + 1);
                        }
                        lively = lively.max(other as f64 / all as f64);
                    }
                    if n % 7 == 0 && at < 4.0 && ipd == 64.0 {
                        let (c, g) = both(&g, w, eh, w, &frame(&vr, at), resolver(&vr.0));
                        let (max, mean, over) = diff(&c, &g, 8);
                        if mean >= 0.6 || over >= 0.02 {
                            bad.push(format!("{} {k:?}: CPU と GPU で max {max} mean {mean} over {over}", kind.id()));
                        }
                    }
                }
                eprintln!("{} {k:?}: 外側の {:.1}% に飾りか形", kind.id(), lively * 100.0);
                if lively < 0.01 {
                    bad.push(format!("{} {k:?}: 範囲の外に何も出ない ({lively})", kind.id()));
                }
                // 始まってすぐは前の映像、終わりの 1 コマは次の映像（端まで。飾りのごく薄い残りと、真下から出てくる音の棒の頭は見逃す）
                for (at, want) in [(3.0 + 1.0 / 600.0, &old), (5.0 - 1.0 / 60.0, &new)] {
                    let (_, mean, over) = diff(&draw(&mut big, &frame(&vr, at)), want, 16);
                    if mean >= 0.8 || over >= 0.008 {
                        bad.push(format!("{} {k:?} {at:.3}: 前後の映像につながらない (平均 {mean:.3}、16 より違う画素 {over:.5})", kind.id()));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    /// 立体の VR のタイムラインでは、エフェクト・変形・トランジション・色補正の窓が片目ずつ掛かる: 左半分（上下の並びなら上半分）は、左目の絵だけを
    /// 置いた普通のタイムラインと同じ絵になり、右半分も同じ。CPU と GPU でも同じ
    #[test]
    fn vr_changes_each_eye_alone() {
        use lemonteavideo_core::command::{Command, Editor, TransitionEdge};
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        use lemonteavideo_core::vr::{Eyes, Vr};
        use lemonteavideo_core::*;
        let Some(g) = gpu() else { return };
        let dir = std::env::temp_dir().join(format!("ltv-eyes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (ew, eh) = (320u32, 240u32);
        for kind in [Vr::HalfLeftRight, Vr::FullTopBottom] {
            let across = kind.eyes() == Eyes::LeftRight;
            let (w, h) = if across { (ew * 2, eh) } else { (ew, eh * 2) };
            let pics = eye_pictures(&dir, kind, ew, eh);
            let flat = SequenceSettings { width: ew, height: eh, color_extended: true, edit_extended: true, ..Default::default() };
            let both_eyes = SequenceSettings { width: w, height: h, vr: kind, ..flat.clone() };
            // 左目だけ・右目だけ（普通のタイムライン）・両目（VR のタイムライン）
            let mut all = [two_clips(&pics.clone().map(|p| p[0].clone()), &flat), two_clips(&pics.clone().map(|p| p[1].clone()), &flat), two_clips(&pics.map(|p| p[2].clone()), &both_eyes)];
            let mut comps: Vec<GpuCompositor> = all.iter().enumerate().map(|(i, p)| { let (a, b) = if i == 2 { (w, h) } else { (ew, eh) }; GpuCompositor::new(g.clone(), a, b, a, false, Box::new(resolver(&p.0))).unwrap() }).collect();
            // 両目の絵の、目ごとの半分
            let part = |img: &[u8], right: bool| -> Vec<u8> {
                let [x, y, pw, ph] = crate::eyes::half(kind.eyes(), right, w, h);
                (y..y + ph).flat_map(|r| img[((r * w + x) * 4) as usize..((r * w + x + pw) * 4) as usize].iter().copied()).collect()
            };
            let mut check = |all: &[(Editor, String, Vec<String>); 3], at: f64, what: &str, cpu: bool| {
                let frames: Vec<Vec<TrackFrame>> = all.iter().map(|(ed, s, _)| crate::timeline::TimelineView::new(&ed.project, s).unwrap().frame_at(at)).collect();
                let shots: Vec<Vec<u8>> = comps.iter_mut().zip(&frames).map(|(c, f)| { let mut o = Vec::new(); c.render_rgba(f, &mut o).unwrap(); o }).collect();
                assert!(matches!(frames[2][0].layers[..], [Layer { content: LayerContent::Nested { width, .. }, .. }, _] if width == ew), "{what}: 片目ずつになっていない");
                for right in [false, true] {
                    let (max, mean, over) = diff(&part(&shots[2], right), &shots[right as usize], 2);
                    assert!(max <= 4 && mean < 0.05 && over < 0.001, "{} {what} 右目 {right}: max {max} mean {mean} over {over}", kind.id());
                }
                if cpu {
                    let (c, g) = both(&g, w, h, w, &frames[2], resolver(&all[2].0));
                    let (max, mean, over) = diff(&c, &g, 8);
                    assert!(mean < 0.6 && over < 0.02, "{} {what}: CPU と GPU で max {max} mean {mean} over {over}", kind.id());
                }
            };
            let each = |all: &mut [(Editor, String, Vec<String>); 3], f: &dyn Fn(String, String, String) -> Command| {
                for (ed, s, c) in all {
                    ed.apply(f(s.clone(), c[0].clone(), c[1].clone())).unwrap();
                }
            };
            // トランジション: 見える範囲と位置で切り替えるもの（動きを見せるものは `vr_animations_stay_in_view`）
            for (n, k) in [TransitionKind::WipeRight, TransitionKind::WipeLeft, TransitionKind::WipeDown, TransitionKind::WipeUp, TransitionKind::PushLeft, TransitionKind::PushRight].into_iter().enumerate() {
                each(&mut all, &|timeline_id, _, clip_id| Command::SetClipTransition { timeline_id, clip_id, edge: TransitionEdge::In, audio: false, transition: Some(Transition { kind: k, duration: Rational::integer(2) }) });
                for at in [3.5, 4.4] {
                    check(&all, at, &format!("{k:?} {at}"), n % 3 == 0 && at < 4.0);
                }
            }
            each(&mut all, &|timeline_id, _, clip_id| Command::SetClipTransition { timeline_id, clip_id, edge: TransitionEdge::In, audio: false, transition: None });
            // エフェクト
            for (n, k) in [EffectKind::Invert, EffectKind::Threshold, EffectKind::Posterize, EffectKind::GradientMap, EffectKind::Fill, EffectKind::Noise, EffectKind::BlockNoise, EffectKind::Scanlines, EffectKind::Blur, EffectKind::DirectionalBlur, EffectKind::RadialBlur, EffectKind::Glow, EffectKind::Sharpen, EffectKind::LightRays, EffectKind::Mask, EffectKind::Transform3d, EffectKind::Tile, EffectKind::Lens, EffectKind::Ripple, EffectKind::Wave, EffectKind::Mosaic, EffectKind::RgbSplit, EffectKind::Edges, EffectKind::Outline].into_iter().enumerate() {
                each(&mut all, &|timeline_id, clip_id, _| Command::SetClipEffects { timeline_id, clip_id, effects: vec![VideoEffect::new(k, 1)] });
                check(&all, 1.0, &format!("{k:?}"), n % 8 == 0);
            }
            each(&mut all, &|timeline_id, clip_id, _| Command::SetClipEffects { timeline_id, clip_id, effects: vec![] });
            // 変形: それぞれの目の真ん中を中心に
            let tf = |t: Transform| move |timeline_id, clip_id, _| Command::SetClipTransform { timeline_id, clip_id, transform: Some(t.clone()) };
            let plain = Transform { x: 0.0, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
            for (n, t) in [Transform { scale: 0.6, x: 40.0, ..plain.clone() }, Transform { scale: 1.7, rotation_deg: 20.0, y: -30.0, ..plain.clone() }].into_iter().enumerate() {
                each(&mut all, &tf(t));
                check(&all, 1.0, &format!("変形 {n}"), true);
            }
            each(&mut all, &tf(plain));
            // 色補正の窓
            let win = lemonteavideo_core::color::Window { x: 0.3, y: 0.4, w: 0.3, h: 0.3, softness: 0.05, ..Default::default() };
            each(&mut all, &|timeline_id, clip_id, _| Command::SetClipColor { timeline_id, clip_id, color: Some(ColorCorrection { exposure: 1.5, windows: vec![win.clone()], ..Default::default() }) });
            check(&all, 1.0, "色補正の窓", true);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 立体の VR を片目ずつに分けて合成しても、何も変えない処理なら、両目をまとめて合成したものと同じ絵: 動画・静止画・グループ・向きや種類の違う
    /// VR の素材・平らな絵と混ざるトラック・外部プラグイン。素材を読むデコーダーは 1 つのまま
    #[test]
    fn vr_split_changes_nothing_by_itself() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        use lemonteavideo_core::vr::{Vr, VrView};
        let Some(g) = gpu() else { return };
        let Some(video) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let dir = std::env::temp_dir().join(format!("ltv-eyes2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for onto in [Vr::HalfLeftRight, Vr::FullTopBottom] {
            // そのまま置く素材は、タイムラインと同じ縦横比のものだけ（`TimelineView::fits_globe`）
            let (w, h) = (640u32, 360u32);
            let chart = |kind: Vr, w, h| vr_chart(&dir, kind, w, h);
            let files: HashMap<String, PathBuf> =
                [("v", video.clone()), ("own", chart(onto, w, h)), ("wide", chart(Vr::Full, 512, 256)), ("lr", chart(Vr::FullLeftRight, 640, 160))].map(|(k, v)| (k.to_string(), v)).into();
            let st = lemonteavideo_core::SequenceSettings { width: w, height: h, vr: onto, ..Default::default() };
            let media = |id: &str, still: bool| LayerContent::Media { media_id: id.into(), time: 1.0, still, native: 1.0 };
            let globe = |id: &str, kind: Vr, size: (u32, u32), plugins: Vec<crate::timeline::PluginFx>| {
                let content = LayerContent::Sphere { inner: Box::new(media(&lemonteavideo_core::vr_key(id), true)), map: crate::sphere::Map::Globe, view: VrView { yaw: 25.0, pitch: 10.0, ..VrView::front(kind) }, onto, size };
                LayerContent::Nested { frames: vec![track(vec![Layer { plugins, ..layer(content, 1.0, None) }])], width: w, height: h }
            };
            let screen = || {
                let flat = LayerContent::Nested { frames: vec![track(vec![layer(text("立体", 90.0, 0.0, 0.0), 1.0, None)])], width: 640, height: 360 };
                LayerContent::Sphere { inner: Box::new(flat), map: crate::sphere::Map::Screen { canvas: 640, ipd: VrView::IPD_DEFAULT }, view: VrView { yaw: -8.0, distance: 1.0, ..VrView::screen() }, onto, size: (640, 360) }
            };
            let plug = |key: &str| crate::timeline::PluginFx { seq: (w, h), ..crate::compose::tests::test_plugin("C:/virtual/render-eyes.ofx", key) };
            let group = LayerContent::Nested { frames: vec![track(vec![layer(media("own", true), 1.0, None)]), track(vec![layer(screen(), 1.0, None)])], width: w, height: h };
            let cases: Vec<(&str, Vec<Layer>)> = vec![
                ("動画", vec![layer(media("v", false), 1.0, None)]),
                ("静止画", vec![layer(media("own", true), 0.7, None)]),
                ("グループ", vec![layer(group, 1.0, None)]),
                ("360 度の素材", vec![layer(globe("wide", Vr::Full, (512, 256), vec![]), 1.0, None)]),
                ("立体の素材", vec![layer(globe("lr", Vr::FullLeftRight, (640, 160), vec![]), 1.0, None)]),
                ("平らな絵と混ざる", vec![layer(media("own", true), 0.5, None), layer(screen(), 0.5, None)]),
                ("プラグイン", vec![Layer { plugins: vec![plug("a")], ..layer(media("v", false), 1.0, None) }]),
                ("素材のプラグイン", vec![layer(globe("lr", Vr::FullLeftRight, (640, 160), vec![plug("b")]), 1.0, None)]),
            ];
            for (name, layers) in cases {
                let whole = track(layers);
                // 何もしないエフェクトを足して、片目ずつに分ける
                let mut marked = whole.clone();
                let mut none = VideoEffect::new(EffectKind::Sharpen, 1);
                none.set("amount", 0.0);
                marked.layers[0].fx.push(none);
                let cut = crate::eyes::split(marked, &st);
                assert!(cut.layers.len() == 2 && cut.layers.iter().all(|l| matches!(l.content, LayerContent::Nested { .. })), "{name}");
                let files = files.clone();
                let find = move |id: &str| files.get(lemonteavideo_core::plain_key(id)).cloned();
                let (_, one) = both(&g, w, h, w, &[whole], find.clone());
                let (cpu, two) = both(&g, w, h, w, std::slice::from_ref(&cut), find.clone());
                let (max, mean, over) = diff(&one, &two, 2);
                assert!(mean < 0.05 && over < 0.001, "{} {name}: 分けると max {max} mean {mean} over {over}", onto.id());
                let (max, mean, over) = diff(&cpu, &two, 8);
                assert!(mean < 0.6 && over < 0.02, "{} {name}: CPU と GPU で max {max} mean {mean} over {over}", onto.id());
                let mut c = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(find)).unwrap();
                let mut out = Vec::new();
                for _ in 0..2 {
                    c.render_rgba(std::slice::from_ref(&cut), &mut out).unwrap();
                }
                let most = c.src.most_cursors();
                assert!(most <= 1, "{name}: 両目で {most} 本のデコーダーを開いた");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// VR の切り出し: 動画と、その動画を元の大きさで置いたグループは、同じ絵になる。CPU とも合う
    #[test]
    fn vr_of_video_and_group() {
        use lemonteavideo_core::vr::{Vr, VrView};
        let Some(g) = gpu() else { return };
        let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let v = VrView { yaw: 40.0, pitch: 15.0, roll: 5.0, fov: 100.0, ..VrView::front(Vr::Full) };
        let media = |id: String| LayerContent::Media { media_id: id, time: 2.0, still: false, native: 1.0 };
        let (w, h) = (320, 180);
        let run = |inner: LayerContent| {
            let p = p.clone();
            both(&g, w, h, w, &vr_layer(inner, v, (640, 360), w, h), move |_| Some(p.clone()))
        };
        let (cpu, one) = run(media(lemonteavideo_core::vr_key("v")));
        let (max, mean, over) = diff(&cpu, &one, 8);
        println!("CPU と GPU: max {max} mean {mean:.4} over8 {over:.6}");
        assert!(mean < 0.6 && over < 0.02, "CPU と GPU: max {max} mean {mean} over {over}");
        assert!(one.chunks_exact(4).all(|c| c[3] == 255), "360 度なのに透明な所がある");
        let group = LayerContent::Nested { frames: vec![track(vec![layer(media("v".into()), 1.0, None)])], width: 640, height: 360 };
        let (_, two) = run(group);
        let (max, mean, _) = diff(&one, &two, 1);
        assert!(max <= 2 && mean < 0.05, "素材とグループの差: max {max} mean {mean}");
    }

    /// 大きい素材をプレビューの合成で流したときの速さ（`LTV_SPEED_SRC` のファイルを読む。数字を見るだけ）
    #[test]
    #[ignore]
    fn preview_speed() {
        let (Some(g), Ok(src)) = (gpu(), std::env::var("LTV_SPEED_SRC")) else { return };
        for (w, h) in [(3584u32, 2016u32), (4096, 2304), (7680, 4320)] {
            let p = PathBuf::from(&src);
            let mut c = GpuCompositor::new(g.clone(), w, h, 7680, true, Box::new(move |_| Some(p.clone()))).unwrap();
            let outs = [0, 1].map(|_| Arc::new(OutImage::new(&g, w, h)));
            let (mut t0, mut from, n) = (std::time::Instant::now(), 0, 150);
            for i in 0..n {
                if i == 30 {
                    (t0, from) = (std::time::Instant::now(), lemonteavideo_media::gpu_share::stitched_frames());
                }
                let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 1.0 + i as f64 / 60.0, still: false, native: 1.0 }, 1.0, None)])];
                c.render_to(&frames, &outs[i % 2], true).unwrap();
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / (n - 30) as f64;
            println!("{w}x{h}: 1 枚 {ms:.1} ms、GPU の上で渡した {} / {} 枚", lemonteavideo_media::gpu_share::stitched_frames() - from, n - 30);
        }
    }

    /// プロキシの映像に文字を 2 つ重ねた場面を、プレビューのいろいろな大きさで合成したときの、GPU の時間（この PC のすべての GPU。数字を見るだけ）
    #[test]
    #[ignore]
    fn preview_sizes_speed() {
        let Some(video) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::DX12, flags: Default::default(), backend_options: wgpu::BackendOptions::from_env_or_default(), memory_budget_thresholds: Default::default(), display: None });
        for a in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12)) {
            if !Gpu::supported(&a.get_info()) {
                continue;
            }
            let Ok(g) = Gpu::from_adapter(a) else { continue };
            for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440), (3840, 2160)] {
                let p = video.clone();
                let mut c = GpuCompositor::new(g.clone(), w, h, 1920, true, Box::new(move |_| Some(p.clone()))).unwrap();
                let out = OutImage::new(&g, w, h);
                let (n, mut from) = (60, [0.0; 4]);
                for i in 0..n {
                    if i == 20 {
                        from = c.prof;
                    }
                    let moved = Some(Transform { x: i as f64 * 3.0, y: 120.0, scale: 1.2, rotation_deg: i as f64, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 });
                    let frames = vec![
                        track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 1.0 + i as f64 / 60.0, still: false, native: 1.0 }, 1.0, None)]),
                        track(vec![layer(text("プレビューの文字", 96.0, 0.0, -300.0), 1.0, None)]),
                        track(vec![layer(text("動く文字", 80.0, 0.0, 0.0), 1.0, moved)]),
                    ];
                    c.render_to(&frames, &out, true).unwrap();
                }
                println!("{}: {w}x{h} GPU の時間 {:.2} ms (デコードと送る {:.2} ms)", g.name, (c.prof[2] - from[2]) * 1000.0 / (n - 20) as f64, (c.prof[0] - from[0]) * 1000.0 / (n - 20) as f64);
            }
        }
    }

    /// 書き出し（YUV）: 合成した場面は CPU の `canvas_to_yuv` と同じ式で GPU が YUV にする。
    /// 映像 1 本だけの場面（高速経路）は CPU と同じ処理なので完全に同じ
    #[test]
    fn matches_cpu_yuv() {
        let Some(g) = gpu() else { return };
        let tr = |x, y, scale, rot, op| Some(Transform { x, y, scale, rotation_deg: rot, opacity: op, aspect_x: 1.0, aspect_y: 1.0 });
        let logo = testmedia("logo.png");
        let video = testmedia("Proxies/cam1_Proxy.mov");
        let mut scenes: Vec<(&str, Vec<TrackFrame>)> = vec![
            (
                "文字とトランジション",
                vec![
                    track(vec![layer(LayerContent::Solid([20, 60, 120, 255]), 1.0, None)]),
                    track(vec![layer(text("あいう ABC", 48.0, 0.0, 0.0), 0.35, tr(-30.0, 10.0, 1.3, 12.0, 1.0)), layer(LayerContent::Solid([200, 30, 30, 128]), 0.65, None)]),
                    track(vec![layer(text("■ 回転", 40.0, 0.0, 0.0), 1.0, tr(80.5, -33.25, 0.77, -37.0, 0.6))]),
                ],
            ),
            ("赤一色", vec![track(vec![layer(LayerContent::Solid([255, 0, 0, 255]), 1.0, None)])]),
        ];
        if logo.is_some() {
            scenes.push(("静止画", vec![track(vec![layer(LayerContent::Media { media_id: "logo".into(), time: 0.0, still: true, native: 1.0 }, 1.0, tr(10.0, 0.0, 0.9, 3.0, 1.0))])]));
        }
        if video.is_some() {
            scenes.push(("動画 1 本 (高速経路)", vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 2.0, still: false, native: 1.0 }, 1.0, None)])]));
            scenes.push(("動画と文字", vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 2.0, still: false, native: 1.0 }, 1.0, None)]), track(vec![layer(text("文字", 60.0, 0.0, 0.0), 1.0, None)])]));
        }
        for chroma in lemonteavideo_core::Chroma::ALL {
            for (name, frames) in &scenes {
                let (logo, video) = (logo.clone(), video.clone());
                let res = move |id: &str| if id == "logo" { logo.clone() } else { video.clone() };
                let (w, h) = (640, 360);
                let mut cpu = Compositor::new(w, h, w, false, Box::new(res.clone())).with_chroma(chroma);
                let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(res)).unwrap().with_chroma(chroma);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                cpu.render_yuv(frames, &mut a).unwrap();
                gc.render_yuv(frames, &mut b).unwrap();
                let n = (w * h) as usize;
                let (ymax, ymean, _) = diff(&a[..n], &b[..n], 2);
                let (cmax, cmean, _) = diff(&a[n..], &b[n..], 2);
                eprintln!("YUV {chroma:?} {name}: Y max {ymax} mean {ymean:.4} / 色差 max {cmax} mean {cmean:.4} (高速経路 {})", gc.fast_frames);
                if name.contains("動画と") {
                    // 動画の色の変換（4:2:0 の色差の補間）が違うので、平均で比べる。素材の作り方で変わる
                    // (前の素材で Y 0.90、scripts/gen_testmedia.ps1 で作り直した素材で 1.05。行列や範囲を間違えると 4 以上になる)
                    assert!(ymean < 1.5 && cmean < 1.0, "{name}: Y {ymean:.4} 色差 {cmean:.4}");
                } else {
                    assert!(ymax <= 1 && cmax <= 1, "{chroma:?} {name}: Y {ymax} 色差 {cmax}");
                }
            }
        }
    }

    /// 透過の書き出し: CPU と GPU で同じ値。半透明の色は、透過を掛ける前の色（透明な所の縁には近くの色が広がる）か、透過を出さないときと
    /// 同じ、黒い背景に重ねた色になる
    #[test]
    fn alpha_output_matches_cpu() {
        use lemonteavideo_core::{BitDepth, Chroma};
        let Some(g) = gpu() else { return };
        let (w, h) = (640u32, 360u32);
        let n = (w * h) as usize;
        // 真ん中に、半透明の単色の四角 (160..480 x 90..270)。その上に文字
        let half = Some(Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 0.5, aspect_x: 1.0, aspect_y: 1.0 });
        let rgb = [200u8, 60, 20];
        let inner = vec![track(vec![layer(LayerContent::Solid([rgb[0], rgb[1], rgb[2], 255]), 1.0, None)])];
        let solid = track(vec![layer(LayerContent::Nested { frames: inner, width: w, height: h }, 1.0, half)]);
        let words = track(vec![layer(text("透過 Alpha", 60.0, 0.0, 0.0), 0.7, None)]);
        let full = track(vec![layer(LayerContent::Solid([rgb[0], rgb[1], rgb[2], 255]), 1.0, None)]);
        for (straight, limited) in [(true, false), (true, true), (false, true)] {
            for (chroma, depth) in [(Chroma::Yuv420, BitDepth::Eight), (Chroma::Yuv422, BitDepth::Ten), (Chroma::Yuv444, BitDepth::Ten)] {
                let al = AlphaOut { straight, limited };
                let deep = depth == BitDepth::Ten;
                let mut cpu = Compositor::new(w, h, w, false, Box::new(none)).with_chroma(chroma).with_depth(depth).with_alpha(Some(al));
                let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap().with_chroma(chroma).with_depth(depth).with_alpha(Some(al));
                let frames = [solid.clone(), words.clone()];
                let (mut a, mut b) = (Vec::new(), Vec::new());
                cpu.render_yuv(&frames, &mut a).unwrap();
                gc.render_yuv(&frames, &mut b).unwrap();
                let bytes = if deep { 2 } else { 1 };
                let color = fmt_bytes(crate::compose::yuv_format(chroma).with_depth(deep), w, h);
                assert_eq!((a.len(), b.len()), (color + n * bytes, color + n * bytes));
                let at = |v: &[u8], i: usize| if deep { u16::from_le_bytes([v[2 * i], v[2 * i + 1]]) as f32 / 4.0 } else { v[i] as f32 };
                let mut worst = (0.0f32, 0usize);
                for i in 0..a.len() / bytes {
                    let d = (at(&a, i) - at(&b, i)).abs();
                    worst = (worst.0.max(d), worst.1 + usize::from(d > 1.01));
                }
                eprintln!("{al:?} {chroma:?} {depth:?}: 最大の差 {:.2}、1 段を超える所 {}", worst.0, worst.1);
                assert!(worst.1 * 2000 < a.len() / bytes, "{al:?} {chroma:?} {depth:?}: {worst:?}");
                // 四角だけのとき: 値を式と比べる
                gc.render_yuv(std::slice::from_ref(&solid), &mut b).unwrap();
                let mut plain = Vec::new();
                GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap().with_chroma(chroma).with_depth(depth).render_yuv(std::slice::from_ref(&full), &mut plain).unwrap();
                let px = |x: usize, y: usize| y * w as usize + x;
                let alpha = |i: usize| at(&b, color / bytes + i);
                let (low, span) = if limited { (16.0, 219.0) } else { (0.0, 255.0) };
                assert!((alpha(px(200, 100)) - (low + span * 0.5)).abs() < 1.0 && alpha(px(10, 10)) == low, "{} {}", alpha(px(200, 100)), alpha(px(10, 10)));
                let opaque = at(&plain, px(200, 100));
                if straight {
                    // 透過を掛ける前の色は、不透明な四角と同じ。縁の外 8 画素までは同じ色で、その先は黒
                    assert!((at(&b, px(200, 100)) - opaque).abs() < 1.01, "{} {opaque}", at(&b, px(200, 100)));
                    assert!((at(&b, px(155, 100)) - opaque).abs() < 1.01 && alpha(px(155, 100)) == low);
                    assert_eq!(at(&b, px(140, 100)), 16.0);
                    // 色差も同じ (4:2:0・4:2:2 の、縁の外の画素も使う所も)
                    let cw = if chroma == Chroma::Yuv444 { w as usize } else { w as usize / 2 };
                    let cy = if chroma == Chroma::Yuv420 { 50 } else { 100 };
                    for x in [160usize, 200, 479] {
                        let i = n + cy * cw + x * cw / w as usize;
                        assert!((at(&b, i) - at(&plain, i)).abs() < 1.01, "{chroma:?} x {x}: {} {}", at(&b, i), at(&plain, i));
                    }
                } else {
                    let mut black = Vec::new();
                    GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap().with_chroma(chroma).with_depth(depth).render_yuv(std::slice::from_ref(&solid), &mut black).unwrap();
                    assert!(b[..color] == black[..] && at(&b, px(200, 100)) < opaque - 10.0, "黒い背景の書き出しと違う");
                }
            }
        }
    }

    /// 色補正（基本補正）: CPU と GPU で同じ絵になる。色拡張（Rgba32Float）が使える GPU ならそれで、使えなければ Rgba16Float で比べる。
    /// 文字・単色・トランジション中・半透明・ガラスが割れる途中・グループの中
    #[test]
    fn matches_cpu_grade() {
        let Some(g) = gpu() else { return };
        let ext = g.supports_float32();
        eprintln!("色拡張 (Rgba32Float): {}", if ext { "使える" } else { "使えない (Rgba16Float で比べる)" });
        let tr = |x, y, scale, rot, op| Some(Transform { x, y, scale, rotation_deg: rot, opacity: op, aspect_x: 1.0, aspect_y: 1.0 });
        let cc = lemonteavideo_core::ColorCorrection { exposure: 0.7, contrast: 35.0, saturation: 40.0, temperature: 30.0, tint: -20.0, ..Default::default() };
        let graded = |mut l: Layer| {
            l.color = Some(cc.clone());
            l
        };
        let mut shard = graded(layer(text("割れる", 80.0, 0.0, 0.0), 1.0, None));
        shard.over = Some(glass(0.4));
        let inner = vec![track(vec![graded(layer(LayerContent::Solid([40, 120, 200, 255]), 1.0, None))]), track(vec![layer(text("中", 50.0, 0.0, 0.0), 1.0, None)])];
        let frames = vec![
            track(vec![graded(layer(LayerContent::Solid([90, 80, 70, 255]), 1.0, None))]),
            track(vec![graded(layer(text("あいう ABC", 48.0, 0.0, 0.0), 0.35, tr(-30.0, 10.0, 1.3, 12.0, 1.0))), layer(LayerContent::Solid([200, 30, 30, 128]), 0.65, None)]),
            track(vec![graded(layer(text("■ 回転", 40.0, 0.0, 0.0), 1.0, tr(80.5, -33.25, 0.77, -37.0, 0.6)))]),
            track(vec![shard]),
            track(vec![graded(layer(LayerContent::Nested { frames: inner, width: 320, height: 180 }, 1.0, tr(100.0, 50.0, 0.4, 0.0, 1.0)))]),
        ];
        let (w, h) = (640, 360);
        let mut cpu = Compositor::new(w, h, 1280, false, Box::new(none));
        let mut gc = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        cpu.render_rgba(&frames, &mut a).unwrap();
        gc.render_rgba(&frames, &mut b).unwrap();
        let (max, mean, over) = diff(&a, &b, 2);
        same_in_bands(&g, "色補正", w, h, 1280, &frames, none, |c| c.with_extended(ext).unwrap());
        eprintln!("色補正: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-3, "max {max} mean {mean} over {over}");
        // 色補正で絵が変わっている（補正なしと比べる）
        let plain: Vec<TrackFrame> = frames.iter().map(|f| TrackFrame { layers: f.layers.iter().map(|l| Layer { color: None, ..l.clone() }).collect(), ..f.clone() }).collect();
        let mut c = Vec::new();
        cpu.render_rgba(&plain, &mut c).unwrap();
        assert!(diff(&a, &c, 2).1 > 5.0);
        // 書き出し（YUV）も同じ
        let mut cpu = cpu.with_depth(lemonteavideo_core::BitDepth::Ten);
        let mut gc = gc.with_depth(lemonteavideo_core::BitDepth::Ten);
        cpu.render_yuv(&frames, &mut a).unwrap();
        gc.render_yuv(&frames, &mut b).unwrap();
        let (max, mean) = diff16(&a, &b);
        eprintln!("色補正 (10-bit YUV): max {max} mean {mean:.4}");
        assert!(max <= 8 && mean < 0.5, "max {max} mean {mean}");
    }

    /// 色補正の色相環・トーンカーブ・LUT（基本補正と組み合わせ、半透明・回転・破片・グループの中も）: CPU と GPU が同じ絵になる
    #[test]
    fn matches_cpu_grade_wheels_curves_lut() {
        let Some(g) = gpu() else { return };
        let ext = g.supports_float32();
        // 試しの LUT: 色を入れ替えて曲げる（1 辺 9 段）
        let dir = std::env::temp_dir().join(format!("ltv_lut_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("swap.cube");
        let n = 9;
        let mut cube = format!("TITLE \"swap\"\nLUT_3D_SIZE {n}\n");
        for b in 0..n {
            for gg in 0..n {
                for r in 0..n {
                    let (r, gg, b) = (r as f64 / 8.0, gg as f64 / 8.0, b as f64 / 8.0);
                    cube += &format!("{:.6} {:.6} {:.6}\n", gg.powf(1.3), b * 0.8 + 0.1, (r * 1.1).min(1.0));
                }
            }
        }
        std::fs::write(&path, cube).unwrap();
        let tr = |x, y, scale, rot, op| Some(Transform { x, y, scale, rotation_deg: rot, opacity: op, aspect_x: 1.0, aspect_y: 1.0 });
        use lemonteavideo_core::color::{ColorWheels, LutRef, ToneCurves, Wheel};
        let full = lemonteavideo_core::ColorCorrection {
            exposure: 0.3,
            saturation: 15.0,
            wheels: ColorWheels { lift: Wheel { cb: 30.0, cr: -20.0, luma: 10.0 }, gamma: Wheel { cb: -10.0, cr: 25.0, luma: 20.0 }, gain: Wheel { cb: 15.0, cr: 5.0, luma: -15.0 } },
            curves: ToneCurves { luma: vec![[0.0, 0.05], [0.3, 0.2], [0.7, 0.85], [1.0, 0.95]], red: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]], green: vec![], blue: vec![[0.0, 0.1], [1.0, 0.9]] },
            lut: Some(LutRef { path: path.to_string_lossy().into_owned(), strength: 70.0 }),
            ..Default::default()
        };
        assert!(full.lut_error().is_none(), "{:?}", full.lut_error());
        let only_wheels = lemonteavideo_core::ColorCorrection { wheels: full.wheels, ..Default::default() };
        let only_curves = lemonteavideo_core::ColorCorrection { curves: full.curves.clone(), ..Default::default() };
        let only_lut = lemonteavideo_core::ColorCorrection { lut: full.lut.clone(), ..Default::default() };
        let with = |mut l: Layer, c: &lemonteavideo_core::ColorCorrection| {
            l.color = Some(c.clone());
            l
        };
        // 縦じまの単色（暗い〜明るい・色の違う 12 本）に、それぞれの補正
        let colors: [[u8; 4]; 12] = [[0, 0, 0, 255], [20, 25, 30, 255], [60, 40, 30, 255], [90, 120, 160, 255], [128, 128, 128, 255], [200, 60, 40, 255], [40, 200, 90, 255], [30, 60, 220, 255], [230, 210, 120, 255], [250, 250, 250, 255], [255, 255, 255, 255], [120, 30, 180, 160]];
        let grades = [&full, &only_wheels, &only_curves, &only_lut];
        let stripes: Vec<Layer> = colors
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut l = with(layer(LayerContent::Solid(*c), 1.0, None), grades[i % 4]);
                l.region = Some([i as f32 / 12.0, 0.0, (i + 1) as f32 / 12.0, 1.0]);
                l
            })
            .collect();
        let mut shard = with(layer(text("割れる", 80.0, 0.0, 0.0), 1.0, None), &full);
        shard.over = Some(glass(0.4));
        let inner = vec![track(vec![with(layer(LayerContent::Solid([40, 120, 200, 255]), 1.0, None), &full)]), track(vec![layer(text("中", 50.0, 0.0, 0.0), 1.0, None)])];
        let frames = vec![
            track(stripes),
            track(vec![with(layer(text("あいう ABC", 48.0, 0.0, 0.0), 0.35, tr(-30.0, 10.0, 1.3, 12.0, 1.0)), &full), layer(LayerContent::Solid([200, 30, 30, 128]), 0.65, None)]),
            track(vec![with(layer(text("■ 回転", 40.0, 0.0, 0.0), 1.0, tr(80.5, -33.25, 0.77, -37.0, 0.6)), &only_curves)]),
            track(vec![shard]),
            track(vec![with(layer(LayerContent::Nested { frames: inner, width: 320, height: 180 }, 1.0, tr(100.0, 50.0, 0.4, 0.0, 1.0)), &only_lut)]),
        ];
        let (w, h) = (640, 360);
        let mut cpu = Compositor::new(w, h, 1280, false, Box::new(none));
        let mut gc = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        cpu.render_rgba(&frames, &mut a).unwrap();
        gc.render_rgba(&frames, &mut b).unwrap();
        let (max, mean, over) = diff(&a, &b, 2);
        same_in_bands(&g, "色相環", w, h, 1280, &frames, none, |c| c.with_extended(ext).unwrap());
        eprintln!("色相環・カーブ・LUT: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-3, "max {max} mean {mean} over {over}");
        // 補正で絵が変わっている（補正なしと比べる）
        let plain: Vec<TrackFrame> = frames.iter().map(|f| TrackFrame { layers: f.layers.iter().map(|l| Layer { color: None, ..l.clone() }).collect(), ..f.clone() }).collect();
        let mut c = Vec::new();
        cpu.render_rgba(&plain, &mut c).unwrap();
        assert!(diff(&a, &c, 2).2 > 0.1);
        // 暗い〜明るい・色の違う単色を 1 つずつ、それぞれの補正で（範囲の外に出る値・LUT の端も通る）
        let mut cpu_s = Compositor::new(64, 36, 1280, false, Box::new(none));
        let mut gc_s = GpuCompositor::new(g.clone(), 64, 36, 1280, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
        let strong = lemonteavideo_core::ColorCorrection { exposure: 1.5, contrast: 60.0, wheels: ColorWheels { lift: Wheel { cb: -80.0, cr: 90.0, luma: -60.0 }, gamma: Wheel { cb: 0.0, cr: 0.0, luma: -100.0 }, gain: Wheel { cb: 100.0, cr: 0.0, luma: 100.0 } }, ..full.clone() };
        let mut worst = 0;
        for col in colors {
            for gr in [&full, &only_wheels, &only_curves, &only_lut, &strong] {
                let f = vec![track(vec![with(layer(LayerContent::Solid(col), 1.0, None), gr)])];
                cpu_s.render_rgba(&f, &mut a).unwrap();
                gc_s.render_rgba(&f, &mut b).unwrap();
                let (max, _, _) = diff(&a, &b, 2);
                assert!(max <= 2, "{col:?} {gr:?}: max {max} cpu {:?} gpu {:?}", &a[..4], &b[..4]);
                worst = worst.max(max);
            }
        }
        eprintln!("単色ごと: max {worst}");
        // 2 回目（表を使い回す）も同じ
        gc.render_rgba(&frames, &mut b).unwrap();
        gc.render_rgba(&frames, &mut c).unwrap();
        assert!(b == c);
        // 書き出し（10-bit の YUV）も同じ
        let mut cpu = cpu.with_depth(lemonteavideo_core::BitDepth::Ten);
        let mut gc = gc.with_depth(lemonteavideo_core::BitDepth::Ten);
        cpu.render_yuv(&frames, &mut a).unwrap();
        gc.render_yuv(&frames, &mut b).unwrap();
        let (max, mean) = diff16(&a, &b);
        eprintln!("色相環・カーブ・LUT (10-bit YUV): max {max} mean {mean:.4}");
        assert!(max <= 8 && mean < 0.5, "max {max} mean {mean}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// クロマキー（スピル除去・色補正との組み合わせ、半透明・回転・破片・グループの中も）: CPU と GPU が同じ絵になる
    /// 外部プラグインの映像のエフェクト（試験用の OpenFX の反転）: CPU と GPU の合成で同じ絵（プレビューと書き出しが同じ）。
    /// エフェクトなしの絵と比べて反転している
    #[test]
    fn matches_cpu_plugin_effect() {
        let Some(g) = gpu() else { return };
        let Some(v) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let path = std::path::Path::new("C:/virtual/render-gpu.ofx");
        unsafe {
            lemonteavideo_plugin::ofx::register_entry(
                path,
                std::mem::transmute::<unsafe extern "C" fn() -> std::ffi::c_int, unsafe extern "C" fn() -> std::ffi::c_int>(lemonteavideo_plugin_testkit::ofx_test::count),
                std::mem::transmute::<unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin_testkit::ofx_abi::OfxPlugin, unsafe extern "C" fn(std::ffi::c_int) -> *mut lemonteavideo_plugin::ofx_abi::OfxPlugin>(lemonteavideo_plugin_testkit::ofx_test::get),
            )
            .unwrap();
        }
        lemonteavideo_plugin::registry::register(lemonteavideo_plugin::ofx::inspect(path).unwrap());
        let mut e = lemonteavideo_core::PluginEffect::new("ofx:jp.lemonkaju.test.invert", "Test Invert");
        e.params.insert("amount".into(), 1.0);
        let fx = crate::timeline::PluginFx { key: "c#v0".into(), effect: e, local: 1.0, fps: 30.0, seq: (1920, 1080) };
        let media = |plugins: Vec<crate::timeline::PluginFx>| {
            let mut l = layer(LayerContent::Media { media_id: "v".into(), time: 1.0, still: false, native: 1.0 }, 1.0, Some(Transform { x: 20.0, y: 0.0, scale: 0.8, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }));
            l.plugins = plugins;
            vec![track(vec![layer(LayerContent::Solid([0, 0, 0, 255]), 1.0, None)]), track(vec![l])]
        };
        let res = move |id: &str| (id == "v").then(|| v.clone());
        let (a, b) = both(&g, 640, 360, 1920, &media(vec![fx]), res.clone());
        let (max, mean, over) = diff(&a, &b, 2);
        eprintln!("プラグインのエフェクト: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-3, "max {max} mean {mean} over {over}");
        // エフェクトなしと比べて反転している（中央の画素）
        let (plain, _) = both(&g, 640, 360, 1920, &media(vec![]), res);
        let i = (180 * 640 + 340) * 4;
        for k in 0..3 {
            assert!((a[i + k] as i32 + plain[i + k] as i32 - 255).abs() <= 3, "{} + {} ≠ 255", a[i + k], plain[i + k]);
        }
    }

    #[test]
    fn matches_cpu_chroma_key() {
        let Some(g) = gpu() else { return };
        let ext = g.supports_float32();
        let tr = |x, y, scale, rot, op| Some(Transform { x, y, scale, rotation_deg: rot, opacity: op, aspect_x: 1.0, aspect_y: 1.0 });
        let k = |spill: f64, soft: f64| lemonteavideo_core::ChromaKey { color: "#20C040".into(), tolerance: 25.0, softness: soft, spill }.params();
        let keyed = |mut l: Layer, kp: lemonteavideo_core::KeyParams, grade: bool| {
            l.key = Some(kp);
            if grade {
                l.color = Some(lemonteavideo_core::ColorCorrection { exposure: 0.3, saturation: 20.0, ..Default::default() });
            }
            l
        };
        let mut shard = keyed(layer(LayerContent::Solid([40, 190, 70, 255]), 1.0, tr(0.0, 0.0, 0.5, 0.0, 1.0)), k(0.0, 10.0), false);
        shard.over = Some(glass(0.5));
        let inner = vec![track(vec![layer(LayerContent::Solid([30, 200, 60, 255]), 1.0, None)]), track(vec![layer(text("中", 50.0, 0.0, 0.0), 1.0, None)])];
        let frames = vec![
            track(vec![layer(LayerContent::Solid([90, 80, 170, 255]), 1.0, None)]),
            // 緑がかった文字と緑の四角（境界のぼかしで途中の色ができる）
            track(vec![keyed(layer(LayerContent::Solid([60, 180, 80, 255]), 1.0, tr(-120.0, 0.0, 0.3, 10.0, 0.8)), k(0.0, 30.0), false)]),
            track(vec![keyed(layer(text("緑の ABC", 48.0, 0.0, 0.0), 1.0, tr(30.0, 60.0, 1.0, 0.0, 1.0)), k(60.0, 10.0), true)]),
            track(vec![shard]),
            track(vec![keyed(layer(LayerContent::Nested { frames: inner, width: 320, height: 180 }, 1.0, tr(150.0, -60.0, 0.4, 0.0, 1.0)), k(100.0, 0.0), false)]),
        ];
        let (w, h) = (640, 360);
        let mut cpu = Compositor::new(w, h, 1280, false, Box::new(none));
        let mut gc = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        cpu.render_rgba(&frames, &mut a).unwrap();
        gc.render_rgba(&frames, &mut b).unwrap();
        let (max, mean, over) = diff(&a, &b, 2);
        same_in_bands(&g, "クロマキー", w, h, 1280, &frames, none, |c| c.with_extended(ext).unwrap());
        eprintln!("クロマキー: max {max} mean {mean:.4} over2 {over:.6}");
        assert!(max <= 3 && over < 1e-3, "max {max} mean {mean} over {over}");
        // キーで絵が変わっている（キーなしと比べる）
        let plain: Vec<TrackFrame> = frames.iter().map(|f| TrackFrame { layers: f.layers.iter().map(|l| Layer { key: None, ..l.clone() }).collect(), ..f.clone() }).collect();
        let mut c = Vec::new();
        cpu.render_rgba(&plain, &mut c).unwrap();
        assert!(diff(&a, &c, 2).1 > 1.0);
        // 色拡張がオフ（Rgba16Float）の GPU でも同じ
        let mut gc16 = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(none)).unwrap();
        gc16.render_rgba(&frames, &mut b).unwrap();
        let (max, _, over) = diff(&a, &b, 2);
        assert!(max <= 3 && over < 1e-3, "16F: max {max} over {over}");
    }

    /// 編集拡張（キーフレーム）: 時間に沿って変わる位置・拡大・回転・不透明度・色補正を、タイムラインの評価から作った絵で
    /// CPU と GPU が同じになる（補間の 4 種類、いくつかの時刻）
    #[test]
    fn matches_cpu_keyframes() {
        use lemonteavideo_core::command::{Command, Editor};
        use lemonteavideo_core::keyframe::Param;
        use lemonteavideo_core::{ClipSource, Interp, Keyframe, Project, Rational, SequenceSettings, TrackKind};
        let Some(g) = gpu() else { return };
        let ext = g.supports_float32();
        let st = SequenceSettings { width: 640, height: 360, edit_extended: true, color_extended: true, ..Default::default() };
        let mut ed = Editor::new(Project::new("t", st.clone()));
        let s = ed.apply(Command::CreateTimeline { name: "tl".into(), settings: Some(st) }).unwrap().created[0].clone();
        let v = ed.apply(Command::AddTrack { timeline_id: s.clone(), kind: TrackKind::Video, name: "V1".into() }).unwrap().created[0].clone();
        let mut style = TextStyle::default();
        style.size = 60.0;
        let src = ClipSource::Text { text: "動く ABC".into(), style };
        let c = ed.apply(Command::AddClip { timeline_id: s.clone(), track_id: v, source: src, start: Rational::ZERO, source_in: Rational::ZERO, duration: Rational::integer(4), link: None }).unwrap().created[0].clone();
        let key = |t: f64, v: f64, i: Interp| Keyframe { time: Rational::from_seconds_f64(t, 1000), value: v, interp: i, handles: None };
        let mut bez = key(0.0, 1.0, Interp::Bezier);
        bez.handles = Some([0.2, 1.5, 0.8, -0.5]);
        for (p, keys) in [
            (Param::X, vec![key(0.0, -200.0, Interp::Linear), key(4.0, 200.0, Interp::Linear)]),
            (Param::Y, vec![key(0.0, 50.0, Interp::EaseInOut), key(2.0, -60.0, Interp::EaseOut), key(4.0, 0.0, Interp::Linear)]),
            (Param::Scale, vec![bez, key(4.0, 0.5, Interp::Linear)]),
            (Param::Rotation, vec![key(0.0, 0.0, Interp::EaseIn), key(4.0, 90.0, Interp::Linear)]),
            (Param::Opacity, vec![key(0.0, 1.0, Interp::Hold), key(2.0, 0.6, Interp::Linear)]),
            (Param::Exposure, vec![key(0.0, -1.0, Interp::Linear), key(4.0, 1.0, Interp::Linear)]),
            (Param::Saturation, vec![key(0.0, 50.0, Interp::Linear), key(4.0, -80.0, Interp::Linear)]),
        ] {
            ed.apply(Command::SetClipKeyframes { timeline_id: s.clone(), clip_id: c.clone(), param: p, keyframes: keys }).unwrap();
        }
        let view = crate::timeline::TimelineView::new(&ed.project, &s).unwrap();
        let (w, h) = (640, 360);
        let mut cpu = Compositor::new(w, h, 1280, false, Box::new(none));
        let mut gc = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
        let mut prev: Option<Vec<u8>> = None;
        for t in [0.0, 0.7, 1.99, 2.5, 3.9] {
            let frames = view.frame_at(t);
            let (mut a, mut b) = (Vec::new(), Vec::new());
            cpu.render_rgba(&frames, &mut a).unwrap();
            gc.render_rgba(&frames, &mut b).unwrap();
            let (max, mean, over) = diff(&a, &b, 2);
            same_in_bands(&g, "キーフレーム", w, h, 1280, &frames, none, |c| c.with_extended(ext).unwrap());
            eprintln!("キーフレーム {t} 秒: max {max} mean {mean:.4} over2 {over:.6}");
            assert!(max <= 3 && over < 1e-3, "{t}: max {max} mean {mean} over {over}");
            // 時刻で絵が変わっている
            if let Some(p) = &prev {
                // (字の細いフォントでは、変わる画素が少ない)
                assert!(diff(p, &a, 2).1 > if cfg!(windows) { 0.5 } else { 0.2 }, "{t} 秒の絵が前と同じ");
            }
            prev = Some(a);
        }
    }

    /// 映像のエフェクト（種類ごと）・合成モード・文字のアニメーションとパスが CPU と同じ絵になる
    #[test]
    fn matches_cpu_effects() {
        use lemonteavideo_core::effects::{BlendMode, EffectKind, KINDS, VideoEffect};
        let Some(g) = gpu() else { return };
        // 色拡張オフ（中間は Rgba16Float。エフェクトを使う既定の状態）と、使えれば色拡張（Rgba32Float）の両方で CPU（f32）と比べる（A74）
        let exts: Vec<bool> = if g.supports_float32() { vec![false, true] } else { vec![false] };
        let (w, h) = (320, 180);
        // 下: 色の付いた単色と文字、上: エフェクトを付けた文字（色の付いた縁取り）
        let mut st = TextStyle { size: 70.0, color: "#E0A040".into(), outline_color: "#2040C0".into(), outline_width: 5.0, ..Default::default() };
        st.y = 10.0;
        let scene = |fx: Vec<VideoEffect>, blend: BlendMode| {
            let mut top = layer(LayerContent::Text { text: "Fx 効果".into(), style: st.clone() }, 1.0, Some(Transform { x: 20.0, y: -10.0, scale: 1.0, rotation_deg: 8.0, opacity: 0.9, aspect_x: 1.0, aspect_y: 1.0 }));
            top.fx = fx;
            top.blend = blend;
            top.grade_ctx.frame = 5;
            top.local = 0.4;
            vec![
                track(vec![layer(LayerContent::Solid([60, 120, 90, 255]), 1.0, None), layer(text("BACK", 120.0, -60.0, 40.0), 1.0, None)]),
                track(vec![top]),
            ]
        };
        let run = |frames: &[TrackFrame], ext: bool| {
            let mut cpu = Compositor::new(w, h, 640, false, Box::new(none));
            let mut gc = GpuCompositor::new(g.clone(), w, h, 640, false, Box::new(none)).unwrap().with_extended(ext).unwrap();
            let (mut a, mut b) = (Vec::new(), Vec::new());
            cpu.render_rgba(frames, &mut a).unwrap();
            gc.render_rgba(frames, &mut b).unwrap();
            (a, b)
        };
        let (plain, _) = run(&scene(Vec::new(), BlendMode::Normal), false);
        let mut cases: Vec<(String, Vec<VideoEffect>, BlendMode)> = KINDS
            .iter()
            .map(|k| {
                let mut e = VideoEffect::new(k.kind, 1);
                // 文字の出し方・消し方は、登場が終わればいつもの文字なので、途中で
                if k.kind == EffectKind::TextShow {
                    e.set("progress", 60.0);
                }
                (k.key.to_string(), vec![e], BlendMode::Normal)
            })
            .collect();
        // 値を変えたもの
        let with = |k: EffectKind, vals: &[(&str, f64)]| {
            let mut e = VideoEffect::new(k, 1);
            for (n, v) in vals {
                e.set(n, *v);
            }
            e
        };
        cases.push(("3d".into(), vec![with(EffectKind::Transform3d, &[("rot_x", 50.0), ("rot_y", -30.0), ("distance", 800.0)])], BlendMode::Normal));
        cases.push(("tile_mirror".into(), vec![with(EffectKind::Tile, &[("count_x", 4.0), ("count_y", 2.0), ("mirror", 1.0), ("offset_x", 33.0)])], BlendMode::Normal));
        cases.push(("mask_rect".into(), vec![with(EffectKind::Mask, &[("shape", 1.0), ("roundness", 40.0), ("invert", 1.0), ("width", 300.0), ("height", 200.0)])], BlendMode::Normal));
        cases.push(("noise_color".into(), vec![with(EffectKind::Noise, &[("mono", 0.0), ("size", 3.0)])], BlendMode::Normal));
        cases.push(("block_hard".into(), vec![with(EffectKind::BlockNoise, &[("softness", 0.0), ("mono", 0.0)])], BlendMode::Normal));
        cases.push(("glow_tint".into(), vec![with(EffectKind::Glow, &[("threshold", 20.0), ("color", lemonteavideo_core::keyframe::pack_rgba([255, 120, 60, 255]))])], BlendMode::Normal));
        cases.push(("rays_low".into(), vec![with(EffectKind::LightRays, &[("threshold", 20.0), ("x", 100.0)])], BlendMode::Normal));
        cases.push(("lens_neg".into(), vec![with(EffectKind::Lens, &[("strength", -40.0)])], BlendMode::Normal));
        cases.push(("outline_soft".into(), vec![with(EffectKind::Outline, &[("border", 6.0), ("feather", 14.0), ("opacity", 60.0), ("color", lemonteavideo_core::keyframe::pack_rgba([250, 40, 120, 255]))])], BlendMode::Normal));
        cases.push(("outline_thick".into(), vec![with(EffectKind::Outline, &[("border", 90.0), ("threshold", 20.0)]), VideoEffect::new(EffectKind::Outline, 2)], BlendMode::Normal));
        cases.push(("scan_beam".into(), vec![with(EffectKind::Scanlines, &[("spacing", 9.5), ("thickness", 65.0), ("amount", 80.0), ("scroll", 30.0), ("color", lemonteavideo_core::keyframe::pack_rgba([20, 0, 40, 255]))])], BlendMode::Normal));
        cases.push(("scan_thin".into(), vec![with(EffectKind::Scanlines, &[("spacing", 3.0), ("thickness", 20.0), ("amount", 100.0)])], BlendMode::Normal));
        cases.push(("chain".into(), vec![VideoEffect::new(EffectKind::GradientMap, 1), VideoEffect::new(EffectKind::Scanlines, 2), VideoEffect::new(EffectKind::Blur, 3), VideoEffect::new(EffectKind::Glow, 4)], BlendMode::Normal));
        let anim = with(EffectKind::TextAnimate, &[("progress", 55.0), ("flip", 70.0), ("rotation", 30.0), ("random", 50.0), ("order", 3.0), ("scale", 250.0)]);
        cases.push(("text_anim_words".into(), vec![with(EffectKind::TextAnimate, &[("unit", 1.0), ("progress", 40.0), ("move_x", 200.0)])], BlendMode::Normal));
        cases.push(("text_anim_flip".into(), vec![anim], BlendMode::Normal));
        cases.push(("text_cylinder".into(), vec![with(EffectKind::TextPath, &[("path", 1.0), ("radius", 120.0), ("angle", 100.0), ("tilt", 15.0)])], BlendMode::Normal));
        cases.push(("text_helix_front".into(), vec![with(EffectKind::TextPath, &[("path", 1.0), ("radius", 40.0), ("angle", 30.0), ("tilt", 12.0), ("pitch", 50.0), ("side", 2.0)])], BlendMode::Normal));
        cases.push(("text_cylinder_bend".into(), vec![with(EffectKind::TextPath, &[("path", 1.0), ("radius", 120.0), ("angle", 100.0), ("tilt", 15.0), ("pitch", 40.0), ("bend", 1.0)])], BlendMode::Normal));
        let kara = with(EffectKind::TextKaraoke, &[("progress", 40.0), ("edge", 1.0), ("edge_color", lemonteavideo_core::keyframe::pack_rgba([250, 240, 20, 255])), ("feather", 6.0)]);
        cases.push(("text_karaoke_words".into(), vec![with(EffectKind::TextAnimate, &[("unit", 1.0), ("progress", 60.0), ("move_y", 30.0)]), kara.clone()], BlendMode::Normal));
        cases.push(("text_karaoke_grad_border".into(), vec![kara, with(EffectKind::TextGradient, &[("target", 2.0), ("span", 0.0), ("angle", 30.0)]), with(EffectKind::TextBorder, &[("border", 4.0)])], BlendMode::Normal));
        cases.push(("text_karaoke_steps_rev".into(), vec![with(EffectKind::TextKaraoke, &[("progress", 45.0), ("wipe_unit", 1.0), ("direction", 1.0)])], BlendMode::Normal));
        cases.push(("text_anim_tint".into(), vec![with(EffectKind::TextAnimate, &[("progress", 50.0), ("tint", 1.0)])], BlendMode::Normal));
        cases.push(("text_tunnel".into(), vec![with(EffectKind::TextPath, &[("path", 2.0), ("radius", 60.0), ("angle", 40.0), ("distance", 300.0), ("pitch", 150.0), ("travel", 220.0)])], BlendMode::Normal));
        // 下の映像を読む文字（既定の抜き文字は KINDS で）: 映像で塗る・下の明るさで色を変える（やわらかく / くっきり）
        cases.push(("backdrop_stencil".into(), vec![with(EffectKind::TextBackdrop, &[("backdrop", 1.0)])], BlendMode::Normal));
        cases.push(("backdrop_contrast".into(), vec![with(EffectKind::TextBackdrop, &[("backdrop", 2.0), ("softness", 30.0)])], BlendMode::Normal));
        cases.push(("backdrop_contrast_hard".into(), vec![with(EffectKind::TextBackdrop, &[("backdrop", 2.0), ("softness", 0.0), ("threshold", 40.0)])], BlendMode::Difference));
        for (m, _) in BlendMode::ALL.iter().skip(1) {
            cases.push((format!("blend {}", m.label()), Vec::new(), *m));
        }
        cases.push(("blend+fx".into(), vec![VideoEffect::new(EffectKind::Invert, 1)], BlendMode::Difference));
        // 違うものがあっても最後まで比べて、まとめて出す（ほかの人の PC の GPU で確かめるときに、1 回で全部分かるように）
        let mut bad = Vec::new();
        for (name, fx, blend) in cases {
            let frames = scene(fx, blend);
            let mut a = Vec::new();
            same_in_bands(&g, &name, w, h, 640, &frames, none, |c| c.with_extended(exts.len() > 1 && name.len() % 2 == 0).unwrap());
            for &ext in &exts {
                let (ca, b) = run(&frames, ext);
                let (max, mean, over) = diff(&ca, &b, 2);
                eprintln!("エフェクト {name} (色拡張 {ext}): max {max} mean {mean:.4} over2 {over:.6}");
                if !(mean < 0.3 && over < 3e-3) {
                    bad.push(format!("{name} (色拡張 {ext}): max {max} mean {mean} over {over}"));
                }
                a = ca;
            }
            // 何かが変わっている（文字のパスは既定の値でも並びが変わる。既定のマスクは文字より大きいので変わらない）
            // 既定の値で何もしないもの: マスク（文字より大きい）・3D 回転（0 度）・文字のアニメーション（進み 100%）・光の筋（しきい値より暗い）
            assert!(["mask", "transform_3d", "text_animate", "light_rays"].contains(&name.as_str()) || diff(&plain, &a, 2).1 > 0.01, "{name} で絵が変わっていない");
        }
        assert!(bad.is_empty(), "CPU と違う絵:\n{}", bad.join("\n"));
    }

    /// 下の映像を読む文字の見本を書き出す（`LTV_BACKDROP_DUMP=<フォルダ>`。CPU の合成。幅・高さ (4 バイトずつ) と RGBA）
    #[test]
    #[ignore]
    fn backdrop_dump() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let Some(dir) = std::env::var_os("LTV_BACKDROP_DUMP").map(PathBuf::from) else { return };
        let (w, h) = (480, 270);
        let st = TextStyle { size: 110.0, outline_width: 0.0, ..Default::default() };
        for (name, mode) in [("knockout", 0.0), ("stencil", 1.0), ("contrast", 2.0)] {
            let mut e = VideoEffect::new(EffectKind::TextBackdrop, 1);
            e.set("backdrop", mode);
            let mut top = layer(LayerContent::Text { text: "抜き文字".into(), style: st.clone() }, 1.0, None);
            top.fx = vec![e];
            // 下: 左半分は暗い単色、右半分は明るい単色の上に文字
            let half = |c: [u8; 4], x: f64| layer(LayerContent::Solid(c), 1.0, Some(Transform { x, y: 0.0, scale: 1.0, rotation_deg: 0.0, opacity: 1.0, aspect_x: 0.5, aspect_y: 1.0 }));
            let frames = vec![track(vec![layer(LayerContent::Solid([30, 60, 120, 255]), 1.0, None)]), track(vec![half([240, 220, 120, 255], 240.0)]), track(vec![top])];
            let mut cpu = Compositor::new(w, h, 640, false, Box::new(none));
            let mut a = Vec::new();
            cpu.render_rgba(&frames, &mut a).unwrap();
            let mut b = w.to_le_bytes().to_vec();
            b.extend(h.to_le_bytes());
            b.extend(&a);
            std::fs::write(dir.join(format!("{name}.bin")), b).unwrap();
        }
    }

    /// 表示比率（横・縦の倍率）: 映像・グループ・文字（グリフを比率の形で描く）・文字のアニメーション・3D 回転・トラックマットと
    /// 組み合わせても、CPU と GPU が同じ絵になる（縮める向きの多タップの平均も同じ順に足す）
    #[test]
    fn matches_cpu_aspect() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let Some(g) = gpu() else { return };
        let v = testmedia("Proxies/cam1_Proxy.mov");
        let logo = testmedia("logo.png");
        let (w, h) = (480, 270);
        let tf = |x: f64, scale: f64, rot: f64, ax: f64, ay: f64| Some(Transform { x, y: 0.0, scale, rotation_deg: rot, opacity: 1.0, aspect_x: ax, aspect_y: ay });
        let bg = || layer(LayerContent::Solid([40, 60, 90, 255]), 1.0, None);
        // 細かい横縞のグループ（縦に大きく縮めると、バイリニアだけでは縞が残る）
        let stripes = || {
            let st = TextStyle { size: 16.0, color: "#FFFFFF".into(), outline_width: 0.0, line_height: 1.0, ..Default::default() };
            let body = vec!["\u{2580}".repeat(40); 24].join("\n");
            LayerContent::Nested { frames: vec![track(vec![layer(LayerContent::Solid([0, 0, 0, 255]), 1.0, None), layer(LayerContent::Text { text: body, style: st }, 1.0, None)])], width: 640, height: 360 }
        };
        let word = |ax: f64, ay: f64, fx: Vec<VideoEffect>| {
            let st = TextStyle { size: 90.0, color: "#3A48E0".into(), outline_color: "#FFFFFF".into(), outline_width: 4.0, ..Default::default() };
            let mut l = layer(LayerContent::Text { text: "heaven.".into(), style: st }, 1.0, tf(10.0, 1.0, 0.0, ax, ay));
            l.fx = fx;
            l.local = 0.3;
            l
        };
        let mut e3d = VideoEffect::new(EffectKind::Transform3d, 1);
        e3d.set("rot_x", 40.0);
        let mut anim = VideoEffect::new(EffectKind::TextAnimate, 1);
        anim.set("unit", 1.0);
        anim.set("progress", 60.0);
        let media = |t| layer(LayerContent::Media { media_id: "v".into(), time: 1.0, still: false, native: 1.0 }, 1.0, t);
        // 縦の中心を見た目に（影も付け、回転させる）
        let ink = |mut l: Layer, rot: f64| {
            if let LayerContent::Text { style, .. } = &mut l.content {
                style.v_center = lemonteavideo_core::TextVCenter::Ink;
                style.shadow = Some(lemonteavideo_core::TextShadow { blur: 6.0, opacity: 80.0, distance: 5.0, ..Default::default() });
            }
            if let Some(t) = &mut l.transform {
                t.rotation_deg = rot;
            }
            l
        };
        let mut cyl = VideoEffect::new(EffectKind::TextPath, 2);
        cyl.set("path", 1.0);
        cyl.set("radius", 90.0);
        cyl.set("tilt", 12.0);
        let mut cases: Vec<(&str, Vec<TrackFrame>)> = vec![
            ("縞のグループを縦 5%", vec![track(vec![bg()]), track(vec![layer(stripes(), 1.0, tf(0.0, 1.0, 0.0, 1.0, 0.05))])]),
            ("縞のグループを横 300% 縦 12%・回転", vec![track(vec![bg()]), track(vec![layer(stripes(), 1.0, tf(-20.0, 0.8, 25.0, 3.0, 0.12))])]),
            ("文字を縦 8%", vec![track(vec![bg()]), track(vec![word(1.0, 0.08, vec![])])]),
            ("文字を横 180% 縦 40%", vec![track(vec![bg()]), track(vec![word(1.8, 0.4, vec![])])]),
            ("文字の単語のアニメーション + 比率", vec![track(vec![bg()]), track(vec![word(1.5, 0.3, vec![anim.clone()])])]),
            ("文字の 3D 回転 + 比率", vec![track(vec![bg()]), track(vec![word(0.6, 1.4, vec![e3d])])]),
            ("比率を 0", vec![track(vec![bg()]), track(vec![word(1.0, 0.0, vec![])])]),
            ("見た目の中心 + 縁取り・影・回転・比率", vec![track(vec![bg()]), track(vec![ink(word(1.3, 0.7, vec![]), 12.0)])]),
            ("見た目の中心 + 単語のアニメーション", vec![track(vec![bg()]), track(vec![ink(word(1.0, 1.0, vec![anim.clone()]), 0.0)])]),
            ("見た目の中心 + 円柱", vec![track(vec![bg()]), track(vec![ink(word(1.0, 1.0, vec![cyl.clone()]), 0.0)])]),
            (
                "比率の文字のトラックマット",
                vec![track(vec![bg()]), TrackFrame { track_id: "m".into(), layers: vec![layer(stripes(), 1.0, tf(0.0, 1.0, 10.0, 1.0, 0.07))], matte: Some((vec![word(2.0, 0.5, vec![])], MatteMode::Alpha)) }],
            ),
        ];
        let still = |t| layer(LayerContent::Media { media_id: "logo".into(), time: 0.0, still: true, native: 1.0 }, 1.0, t);
        if logo.is_some() {
            cases.push(("画像を横 160% 縦 5%", vec![track(vec![bg()]), track(vec![still(tf(0.0, 0.6, 0.0, 1.6, 0.05))])]));
            cases.push(("画像を回して横 10%", vec![track(vec![bg()]), track(vec![still(tf(30.0, 0.7, 30.0, 0.1, 1.0))])]));
        }
        if v.is_some() {
            cases.push(("映像を横 160% 縦 5%", vec![track(vec![bg()]), track(vec![media(tf(0.0, 0.6, 0.0, 1.6, 0.05))])]));
            cases.push(("映像を回して横 10%", vec![track(vec![bg()]), track(vec![media(tf(30.0, 0.7, 30.0, 0.1, 1.0))])]));
        }
        for (name, frames) in cases {
            let (v, logo) = (v.clone(), logo.clone());
            let (a, b) = both(&g, w, h, 640, &frames, move |id: &str| match id {
                "v" => v.clone(),
                "logo" => logo.clone(),
                _ => None,
            });
            if name.starts_with("映像") {
                // 4:2:0 の色差の補間が CPU（swscale）と GPU（双線形）で違う分は、比率なしの映像と同じ基準（`matches_cpu_video_420`）
                let (max, mean, over) = diff(&a, &b, 8);
                eprintln!("表示比率 {name}: max {max} mean {mean:.4} over8 {over:.6}");
                assert!(mean < 2.0 && over < 0.05, "{name}: max {max} mean {mean} over {over}");
                continue;
            }
            let (max, mean, over) = diff(&a, &b, 1);
            eprintln!("表示比率 {name}: max {max} mean {mean:.4} over1 {over:.6}");
            assert!(max <= 3 && over < 1e-3, "{name}: max {max} mean {mean} over {over}");
        }
    }

    /// 重いエフェクトの速さ（4K。`cargo test --release -p lemonteavideo-render --lib bench_effects_4k -- --ignored --nocapture`）
    #[test]
    #[ignore]
    fn bench_effects_4k() {
        use lemonteavideo_core::effects::{EffectKind, VideoEffect};
        let Some(g) = gpu() else { return };
        let (w, h) = (3840, 2160);
        let mut l = layer(text("BENCH 効果", 600.0, 0.0, 0.0), 1.0, None);
        let mut glow = VideoEffect::new(EffectKind::Glow, 4);
        glow.set("radius", 80.0);
        l.fx = vec![VideoEffect::new(EffectKind::GradientMap, 1), VideoEffect::new(EffectKind::Noise, 2), VideoEffect::new(EffectKind::Blur, 3), glow, VideoEffect::new(EffectKind::Lens, 5), VideoEffect::new(EffectKind::Scanlines, 6)];
        let frames = vec![track(vec![layer(LayerContent::Solid([60, 120, 90, 255]), 1.0, None), l])];
        let mut cpu = Compositor::new(w, h, w, false, Box::new(none));
        let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(none)).unwrap();
        let mut out = Vec::new();
        for (name, n) in [("CPU", 3), ("GPU", 20)] {
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                if name == "CPU" { cpu.render_rgba(&frames, &mut out).unwrap() } else { gc.render_rgba(&frames, &mut out).unwrap() }
            }
            eprintln!("エフェクト 6 つ (4K) {name}: {:.1} ms/コマ (読み戻し込み)", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
        }
    }

    /// 16 ビット（リトルエンディアン）の値の差: (最大, 平均)
    fn diff16(a: &[u8], b: &[u8]) -> (u16, f64) {
        assert_eq!(a.len(), b.len());
        let v = |x: &[u8]| x.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>();
        let (a, b) = (v(a), v(b));
        let mut max = 0;
        let mut sum = 0u64;
        for (x, y) in a.iter().zip(&b) {
            let d = x.abs_diff(*y);
            max = max.max(d);
            sum += d as u64;
        }
        (max, sum as f64 / a.len() as f64)
    }

    /// 10 ビットの素材を作る（ffv1、yuv420p10le。滑らかな濃淡で 8 ビットにない値が出るように）。
    /// gradients は seed と線の両端 (x0・y0・x1・y1) を指定しないと毎回ランダムになり、線が短いと画面の大半が単色になって
    /// 「8 ビットにない値」の割合が閾値を割ることがあるので、左上から右下までの線・seed を固定して毎回同じ絵にする
    fn clip10(name: &str, pix_fmt: &str) -> Option<PathBuf> {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let out = std::env::temp_dir().join(format!("lemonteavideo-test10-{}-{name}.mkv", std::process::id()));
        let ok = std::process::Command::new(ff)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "gradients=s=640x360:r=30:c0=0x102030:c1=0xe0d0c0:nb_colors=2:x0=0:y0=0:x1=639:y1=359:seed=1:speed=0","-frames:v", "3", "-c:v", "ffv1", "-pix_fmt", pix_fmt])
            .arg(&out)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("10 ビットの素材を作れないので飛ばす");
        }
        ok.then_some(out)
    }

    /// 10 ビット: 10 ビットの素材を 10 ビットのまま読んで（CPU は RGBA 16 ビット、GPU は YUV 10 ビット）、10 ビットで書き出す。
    /// CPU と GPU で同じ値になり、8 ビットにない値（4 の倍数でない値）が残る
    #[test]
    fn matches_cpu_yuv10() {
        let Some(g) = gpu() else { return };
        for pix in ["yuv420p10le", "yuv422p10le", "yuv444p10le"] {
            let Some(src) = clip10(pix, pix) else { return };
            let s2 = src.clone();
            let res = move |_: &str| Some(s2.clone());
            let video = |t: Option<Transform>| layer(LayerContent::Media { media_id: "v".into(), time: 0.0, still: false, native: 1.0 }, 1.0, t);
            let scenes = [
                ("動画 1 本 (高速経路)", vec![track(vec![video(None)])]),
                ("動画と文字", vec![track(vec![video(None)]), track(vec![layer(text("文字", 60.0, 0.0, 0.0), 1.0, None)])]),
            ];
            for chroma in lemonteavideo_core::Chroma::ALL {
                for (name, frames) in &scenes {
                    let (w, h) = (640, 360);
                    let d = lemonteavideo_core::BitDepth::Ten;
                    let mut cpu = Compositor::new(w, h, w, false, Box::new(res.clone())).with_chroma(chroma).with_depth(d);
                    let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(res.clone())).unwrap().with_chroma(chroma).with_depth(d);
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    cpu.render_yuv(frames, &mut a).unwrap();
                    gc.render_yuv(frames, &mut b).unwrap();
                    assert_eq!(a.len(), yuv_format(chroma).with_depth(true).frame_bytes(w, h));
                    let n = (w * h) as usize * 2;
                    let (ymax, ymean) = diff16(&a[..n], &b[..n]);
                    let (cmax, cmean) = diff16(&a[n..], &b[n..]);
                    let fine = |x: &[u8]| x[..n].chunks(2).filter(|c| u16::from_le_bytes([c[0], c[1]]) % 4 != 0).count() as f64 / (n / 2) as f64;
                    eprintln!("10-bit {pix} → {chroma:?} {name}: Y max {ymax} mean {ymean:.3} / 色差 max {cmax} mean {cmean:.3} / 4 の倍数でない Y: CPU {:.2} GPU {:.2}", fine(&a), fine(&b));
                    // 動画の色の変換（swscale と GPU）の違いがあるので平均で比べる（10 ビットの目盛り。8 ビットの 1 は 4）
                    assert!(ymean < 4.0 && cmean < 4.0, "{pix} {chroma:?} {name}");
                    assert!(fine(&a) > 0.3 && fine(&b) > 0.3, "10 ビットの細かさが残っていない: {pix} {chroma:?} {name}");
                }
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// 拡大（動画は元の大きさのまま送って GPU で拡大する）: CPU の合成はデコーダー（swscale のバイキュービック）で拡大する。
    /// RGBA（透過動画）は大きな倍率でもほぼ同じ。YUV（4:4:4）は、CPU は YUV のまま拡大してから RGB に、GPU は RGB にしてから
    /// 拡大するので、色の境目の行き過ぎ（リンギング）の切り詰め方が違う。大きな差は境目だけにあることを確かめる
    #[test]
    fn matches_cpu_upscale() {
        let Some(g) = gpu() else { return };
        for (name, w, h, rgba) in [("alpha.mov", 1280, 720, true), ("alpha.mov", 1920, 1080, true), ("i444.mov", 2560, 1440, false)] {
            let Some(p) = testmedia(name) else { continue };
            let frames = vec![
                track(vec![layer(LayerContent::Solid([40, 90, 160, 255]), 1.0, None)]),
                track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 0.5, still: false, native: 1.0 }, 1.0, None)]),
            ];
            let (a, b) = both(&g, w, h, w, &frames, move |_| Some(p.clone()));
            // 差の大きい画素が、色の境目（周りの 5x5 の明るさの幅が大きい所）にあるか
            let (wu, hu) = (w as usize, h as usize);
            let mut big = 0;
            let mut at_edge = 0;
            for y in 2..hu - 2 {
                for x in 2..wu - 2 {
                    let i = (y * wu + x) * 4;
                    if (0..3).any(|k| a[i + k].abs_diff(b[i + k]) > 8) {
                        big += 1;
                        let (mut lo, mut hi) = (255u8, 0u8);
                        for dy in 0..5 {
                            for dx in 0..5 {
                                let j = ((y + dy - 2) * wu + x + dx - 2) * 4;
                                for k in 0..3 {
                                    lo = lo.min(a[j + k]);
                                    hi = hi.max(a[j + k]);
                                }
                            }
                        }
                        at_edge += (hi - lo > 64) as usize;
                    }
                }
            }
            eprintln!("  差が 8 を超える画素 {big}、うち色の境目 {at_edge}");
            let (max, mean, over) = diff(&a, &b, 2);
            eprintln!("拡大 {name} {w}x{h}: max {max} mean {mean:.4} over2 {over:.6}");
            if rgba {
                assert!(max <= 3, "{name} {w}x{h}: max {max} mean {mean} over {over}");
            } else {
                assert!(big == at_edge && mean < 0.2 && over < 0.01, "{name} {w}x{h}: 境目以外 {} max {max} mean {mean} over {over}", big - at_edge);
            }
        }
    }

    /// 素材の解像度がタイムラインより高い（native > 1）とき、小さい素材（プロキシなど）は読む枠ではなく画面の大きさまで
    /// 拡大する（CPU の合成と同じ大きさ。A19）
    #[test]
    fn upscale_stops_at_screen_like_cpu() {
        let Some(g) = gpu() else { return };
        let Some(p) = testmedia("Proxies/cam1_Proxy.mov") else { return };
        let (w, h) = (1280, 720);
        let mut means = Vec::new();
        for native in [1.0, 4.0] {
            let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 0.5, still: false, native }, 1.0, None)])];
            let (p1, p2) = (p.clone(), p.clone());
            let mut cpu = Compositor::new(w, h, w, false, Box::new(move |_: &str| Some(p1.clone())));
            let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(move |_: &str| Some(p2.clone()))).unwrap();
            let (mut a, mut b) = (Vec::new(), Vec::new());
            cpu.render_rgba(&frames, &mut a).unwrap();
            gc.render_rgba(&frames, &mut b).unwrap();
            let sizes: Vec<(u32, u32)> = gc.st.videos.values().map(|v| v.scaled.as_ref().map_or((v.w, v.h), |(t, _)| (t.w, t.h))).collect();
            assert!(!sizes.is_empty());
            for (tw, th) in sizes {
                assert!(tw <= w && th <= h, "native {native}: GPU が読む枠 ({tw}x{th}) まで拡大している");
            }
            let (max, mean, over) = diff(&a, &b, 2);
            eprintln!("拡大 (native {native}): max {max} mean {mean:.4} over2 {over:.6}");
            means.push(mean);
        }
        // 枠が大きくても、CPU との差は native 1 のときと同じ（同じ大きさに拡大する）
        assert!((means[1] - means[0]).abs() < 0.05, "{means:?}");
    }

    /// 素材の映像の処理が変わったら（全体の登録。プレビュー）、GPU の合成も送った静止画のテクスチャを捨てて読み直す（A18）
    #[test]
    fn source_fx_change_reaches_gpu_cache() {
        let Some(g) = gpu() else { return };
        let Some(src) = testmedia("logo.png") else { return };
        // 全体の登録に載せるので、ほかの試験が使う testmedia の場所ではなく写しで
        let dir = std::env::temp_dir().join(format!("ltv_gpu_srcfx_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let logo = dir.join("logo_copy.png");
        std::fs::copy(&src, &logo).unwrap();
        let (w, h) = (320, 180);
        let frames = vec![track(vec![layer(LayerContent::Media { media_id: "s".into(), time: 0.0, still: true, native: 1.0 }, 1.0, None)])];
        let (l1, l2) = (logo.clone(), logo.clone());
        let mut cpu = Compositor::new(w, h, w, false, Box::new(move |_: &str| Some(l1.clone())));
        let mut gc = GpuCompositor::new(g.clone(), w, h, w, false, Box::new(move |_: &str| Some(l2.clone()))).unwrap();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        cpu.render_rgba(&frames, &mut a).unwrap();
        gc.render_rgba(&frames, &mut b).unwrap();
        let before = a.clone();
        // 画像の右半分にクロップする（ほかの試験の書き出しが全体の登録を書き換えることがあるので、効くまで数回）
        let s = lemonteavideo_media::still::decode(&logo, 4096, 4096).unwrap().src_size;
        let mut p = lemonteavideo_core::Project::new("t", Default::default());
        p.media.push(lemonteavideo_core::Media {
            id: "m".into(),
            path: logo.to_string_lossy().into_owned(),
            relative_path: None,
            home_path: None,
            fingerprint: None,
            info: None,
            proxy: None,
            folder: None,
            fx: Some(lemonteavideo_core::SourceFx { crop: Some(lemonteavideo_core::Crop { x: s.0 / 2 & !1, y: 0, width: s.0 / 2 & !1, height: s.1 & !1 }), ..Default::default() }),
            vr: None, extra: Default::default(),
        });
        // CPU と GPU のあいだにほかの試験が登録を戻すことがあるので、そろうまで数回（直す前は GPU が古いままで、何回でもそろわない）
        let mut stat = (0, 0.0, 0.0);
        for _ in 0..10 {
            lemonteavideo_media::source_fx::sync_project(&p);
            cpu.render_rgba(&frames, &mut a).unwrap();
            gc.render_rgba(&frames, &mut b).unwrap();
            stat = diff(&a, &b, 2);
            if a != before && stat.0 <= 3 && stat.2 < 1e-3 {
                break;
            }
        }
        lemonteavideo_media::source_fx::sync_project(&lemonteavideo_core::Project::new("t", Default::default()));
        drop((cpu, gc));
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(a, before, "クロップが効いていない");
        let (max, mean, over) = stat;
        assert!(max <= 3 && over < 1e-3, "GPU が古い静止画を使っている: max {max} mean {mean} over {over}");
    }

    /// 普通の動画を拡大・縮小するとき、4:4:4 の動画: どちらも swscale で縮小してから RGB にするので、色の境目のほかは同じ
    #[test]
    fn matches_cpu_video_scaled_and_444() {
        let Some(g) = gpu() else { return };
        for (name, w, h) in [("Proxies/cam1_Proxy.mov", 1280, 720), ("Proxies/cam1_Proxy.mov", 480, 270), ("i444.mov", 640, 360)] {
            let Some(p) = testmedia(name) else { continue };
            let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: 2.0, still: false, native: 1.0 }, 1.0, None)])];
            let (a, b) = both(&g, w, h, w, &frames, move |_| Some(p.clone()));
            let (max, mean, over) = diff(&a, &b, 8);
            eprintln!("{name} {w}x{h}: max {max} mean {mean:.4} over8 {over:.6}");
            assert!(mean < 2.0 && over < 0.05, "{name} {w}x{h}: max {max} mean {mean} over {over}");
        }
    }

    /// グレードのプログラム（ノード・クオリファイア・ウィンドウ・ログの色相環・色相のカーブ・白の補正・色の管理・粒子・キーの表示・分割表示）:
    /// CPU と GPU が同じ絵になる
    #[test]
    fn matches_cpu_grade_program() {
        let Some(g) = gpu() else { return };
        let ext = g.supports_float32();
        use lemonteavideo_core::color::*;
        use lemonteavideo_core::grade::{GradeContext, GradeView};
        use lemonteavideo_core::ColorCorrection as CC;
        let warm = Wheel { cb: -30.0, cr: 25.0, luma: 5.0 };
        let node2 = CC {
            mode: NodeMode::Serial,
            saturation: -60.0,
            qualifier: Some(Qualifier { kind: QualifierKind::Hsl, ranges: [QualRange { on: true, lo: 0.25, hi: 0.45, soft: 0.06 }, QualRange { on: true, lo: 0.1, hi: 1.0, soft: 0.05 }, QualRange::all()], black: 0.1, white: 0.9, invert: false }),
            ..Default::default()
        };
        let node3 = CC { mode: NodeMode::Parallel, offset: Wheel { cb: 20.0, cr: -10.0, luma: 10.0 }, windows: vec![Window { shape: WindowShape::Ellipse, x: 0.4, y: 0.5, w: 0.5, h: 0.6, rotation: 20.0, softness: 0.08, ..Default::default() }], mix: 70.0, ..Default::default() };
        let node4 = CC {
            mode: NodeMode::Layer,
            contrast: 30.0,
            contrast_luma: true,
            pivot: 0.1,
            windows: vec![
                Window { shape: WindowShape::Rect, x: 0.7, y: 0.3, w: 0.3, h: 0.3, rotation: -15.0, softness: 0.05, roundness: 0.4, ..Default::default() },
                Window { shape: WindowShape::Polygon, points: vec![[0.05, 0.6], [0.35, 0.55], [0.3, 0.95], [0.1, 0.9]], softness: 0.03, invert: true, ..Default::default() },
            ],
            ..Default::default()
        };
        let node5 = CC { qualifier: Some(Qualifier { kind: QualifierKind::Rgb, ranges: [QualRange { on: true, lo: 0.4, hi: 1.0, soft: 0.1 }, QualRange::all(), QualRange { on: true, lo: 0.0, hi: 0.5, soft: 0.1 }], invert: true, ..Default::default() }), offset: Wheel { cb: 0.0, cr: 0.0, luma: -8.0 }, ..Default::default() };
        let main = CC {
            exposure: 0.2,
            kelvin: 4300.0,
            kelvin_tint: 20.0,
            printer: [3.0, -2.0, 1.0],
            log: LogWheels { shadow: warm, midtone: Wheel { cb: 10.0, cr: 0.0, luma: -5.0 }, highlight: Wheel { cb: 20.0, cr: -10.0, luma: 0.0 }, ..Default::default() },
            hue_curves: HueCurves { hue_hue: vec![[0.0, 0.5], [0.3, 0.6], [0.7, 0.45]], hue_sat: vec![[0.1, 0.7], [0.6, 0.3]], hue_lum: vec![[0.0, 0.5], [0.5, 0.65], [0.9, 0.5]], lum_sat: vec![[0.0, 0.3], [1.0, 0.6]], sat_sat: vec![[0.0, 0.5], [1.0, 0.8]] },
            nodes: vec![node2, node3, node4, node5],
            ..Default::default()
        };
        let cm = CC { input: InputSpace::Slog3Sgamut3Cine, grain: Some(Grain { amount: 40.0, size: 2.0, color: 30.0 }), ..main.clone() };
        let with = |mut l: Layer, c: &CC, ctx: GradeContext| {
            l.color = Some(c.clone());
            l.grade_ctx = ctx;
            l
        };
        // 色相（横）と明るさ（縦）が変わる絵（SVG）
        let dir = std::env::temp_dir().join(format!("ltv_grade_prog_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let svg = dir.join("rainbow.svg");
        std::fs::write(&svg, r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><defs><linearGradient id="h"><stop offset="0" stop-color="#ff2020"/><stop offset="0.17" stop-color="#e0e020"/><stop offset="0.33" stop-color="#20d040"/><stop offset="0.5" stop-color="#20d0e0"/><stop offset="0.67" stop-color="#3030f0"/><stop offset="0.83" stop-color="#e020e0"/><stop offset="1" stop-color="#ff2020"/></linearGradient><linearGradient id="v" x2="0" y2="1"><stop offset="0" stop-color="#fff" stop-opacity="0.8"/><stop offset="0.45" stop-color="#808080" stop-opacity="0"/><stop offset="1" stop-color="#000" stop-opacity="0.9"/></linearGradient></defs><rect width="320" height="180" fill="url(#h)"/><rect width="320" height="180" fill="url(#v)"/></svg>"##).unwrap();
        let ctxs = [GradeContext::default(), GradeContext { timeline: lemonteavideo_core::ColorSpace::Bt709, working: WorkingSpace::AcesCct, frame: 7, ..Default::default() }, GradeContext { timeline: lemonteavideo_core::ColorSpace::Bt2020Pq, frame: 3, ..Default::default() }];
        for (ci, ctx) in ctxs.iter().enumerate() {
            for grade in [&main, &cm] {
                let pic = with(layer(LayerContent::Media { media_id: "rainbow".into(), time: 0.0, still: true, native: 1.0 }, 1.0, None), grade, ctx.clone());
                let frames = vec![track(vec![pic]), track(vec![with(layer(text("あいう ABC", 60.0, 0.0, 0.0), 1.0, Some(Transform { x: -40.0, y: 20.0, scale: 1.2, rotation_deg: 8.0, opacity: 0.8, aspect_x: 1.0, aspect_y: 1.0 })), grade, ctx.clone())])];
                let (w, h) = (640, 360);
                let (s1, s2) = (svg.clone(), svg.clone());
                let mut cpu = Compositor::new(w, h, 1280, false, Box::new(move |_: &str| Some(s1.clone())));
                let mut gc = GpuCompositor::new(g.clone(), w, h, 1280, false, Box::new(move |_: &str| Some(s2.clone()))).unwrap().with_extended(ext).unwrap();
                for view in [GradeView::default(), GradeView { show_key: Some((String::new(), 2)), ..Default::default() }, GradeView { split: Some(0.4), ..Default::default() }] {
                    cpu.view = view.clone();
                    gc.set_view(view.clone());
                    let (mut a, mut b) = (Vec::new(), Vec::new());
                    cpu.render_rgba(&frames, &mut a).unwrap();
                    gc.render_rgba(&frames, &mut b).unwrap();
                    let (max, mean, over) = diff(&a, &b, 2);
                    if let Some(i) = (0..a.len()).find(|i| a[*i].abs_diff(b[*i]) > 50) {
                        let px = i / 4;
                        eprintln!("差の大きい画素 ({}, {}): cpu {:?} gpu {:?}", px % 640, px / 640, &a[px * 4..px * 4 + 4], &b[px * 4..px * 4 + 4]);
                    }
                    eprintln!("プログラム (決まり {ci}, 色の管理 {}, {view:?}): max {max} mean {mean:.4} over2 {over:.6}", !grade.input.is_default());
                    // GPU の計算の丸めで、色の管理の境目にいる 1 画素だけがもう少しずれることがある（UHD 630 で 1 か所が 6）
                    assert!((max <= 3 && over < 2e-3) || (max <= 8 && over < 1e-5), "決まり {ci} {view:?}: max {max} mean {mean} over {over}");
                }
                // 補正で絵が変わっている
                cpu.view = GradeView::default();
                let plain: Vec<TrackFrame> = frames.iter().map(|f| TrackFrame { layers: f.layers.iter().map(|l| Layer { color: None, ..l.clone() }).collect(), ..f.clone() }).collect();
                let (mut a, mut c) = (Vec::new(), Vec::new());
                cpu.render_rgba(&frames, &mut a).unwrap();
                cpu.render_rgba(&plain, &mut c).unwrap();
                assert!(diff(&a, &c, 2).2 > 0.1);
                // バイパスは補正なしと同じ
                cpu.view = GradeView { bypass: true, ..Default::default() };
                cpu.render_rgba(&frames, &mut a).unwrap();
                assert_eq!(diff(&a, &c, 0).0, 0);
            }
        }
    }

    /// 2x2 のタイルの素材（映像トラック 4 本、title が TL / TR / BL / BR）を NVENC の HEVC で作る（作れなければ None）
    fn tiles_clip(name: &str, w: u32, h: u32, deep: bool) -> Option<PathBuf> {
        tiles_clip_range(name, w, h, deep, false)
    }

    /// `tiles_clip` の、`full` ならフルレンジ（黒 0・白 255）で作るもの
    fn tiles_clip_range(name: &str, w: u32, h: u32, deep: bool, full: bool) -> Option<PathBuf> {
        let ff = lemonteavideo_media::builder::find_ffmpeg();
        let out = std::env::temp_dir().join(format!("lemonteavideo-share-{}-{name}.mkv", std::process::id()));
        let (tw, th) = (w / 2, h / 2);
        let range = if full { "scale=out_range=pc,format=yuv420p10le," } else { "" };
        let crop = format!("[0]{range}split=4[a][b][c][d];[a]crop={tw}:{th}:0:0[tl];[b]crop={tw}:{th}:{tw}:0[tr];[c]crop={tw}:{th}:0:{th}[bl];[d]crop={tw}:{th}:{tw}:{th}[br]");
        let mut cmd = std::process::Command::new(ff);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s={w}x{h}:r=30:d=2"), "-filter_complex", &crop]);
        for (i, t) in ["tl", "tr", "bl", "br"].iter().enumerate() {
            cmd.args(["-map", &format!("[{t}]")]).arg(format!("-metadata:s:v:{i}")).arg(format!("title={}", t.to_uppercase()));
        }
        cmd.args(["-c:v", "hevc_nvenc", "-g", "15", "-bf", "2", "-pix_fmt", if deep { "p010le" } else { "yuv420p" }]);
        if deep {
            cmd.args(["-profile:v", "main10"]);
        }
        if full {
            cmd.args(["-color_range", "pc"]);
        }
        let ok = cmd.arg(&out).status().is_ok_and(|s| s.success());
        if !ok {
            eprintln!("NVENC でタイルの素材を作れないので飛ばす");
        }
        ok.then_some(out)
    }

    /// GPU のメモリの空きを偽って、素材 "v"（2x2 のタイル、`w` x `h`）の `n` 枚だけを GPU で読むことにする（自動の判断。残りは CPU で
    /// 読んで GPU へ送る）。もう 1 つ同じ素材を開くと、そちらは 0 枚
    fn some_tiles(n: u64, w: u32, h: u32, deep: bool) -> Arc<lemonteavideo_media::vram::DecodePolicy> {
        use lemonteavideo_media::vram::*;
        let gb = 1u64 << 30;
        let joined = TileParts::new(4, w, h, deep).joined;
        let info = VramInfo { adapter: "Test GPU".into(), budget: 100 * gb, usage: 95 * gb - gb / 2 - joined - n * gb };
        DecodePolicy::with_query(DecodeMode::Auto, 0, [("v".to_string(), joined + 4 * gb)].into(), Box::new(move || Some(info.clone())))
    }

    /// 一部のタイルだけを GPU で読み、残りを CPU で読んで GPU の上でつないでも、CPU でつないだときと同じ絵になる（値を変えずに写す
    /// 書き出しは同じ値。0 枚 = 全部を CPU で読んで GPU の上でつなぐ形も）
    #[test]
    fn some_tiles_on_gpu_match_cpu_stitch() {
        let Some(g) = gpu() else { return };
        if g.shared_sink().is_none() {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        }
        for deep in [false, true] {
            let (w, h) = (640, 384);
            let Some(src) = tiles_clip(if deep { "part10" } else { "part8" }, w, h, deep) else { return };
            let s2 = src.clone();
            let res = move |_: &str| Some(s2.clone());
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            for n in [0, 1, 3] {
                for (ow, oh) in [(w, h), (w / 2, h / 2)] {
                    let p = some_tiles(n, w, h, deep);
                    let mut a = GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(res.clone())).unwrap().with_decode(p.clone()).with_depth(depth);
                    let mut b = GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(res.clone())).unwrap().with_depth(depth).with_gpu_share(false);
                    for t in [0.0, 0.5, 0.54, 1.2, 0.2] {
                        let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, None)])];
                        let before = a.shared_frames();
                        let (mut x, mut y) = (Vec::new(), Vec::new());
                        a.render_yuv(&frames, &mut x).unwrap();
                        assert!(a.shared_frames() > before, "GPU の上で組んでいない ({ow}x{oh} t={t} deep={deep} {n} 枚)");
                        b.render_yuv(&frames, &mut y).unwrap();
                        assert_eq!(x.len(), y.len());
                        let (max, mean) = if deep { diff16(&x, &y) } else { let d = diff(&x, &y, 0); (d.0 as u16, d.1) };
                        eprintln!("GPU で {n} 枚 {ow}x{oh} t={t} deep={deep}: 最大 {max} 平均 {mean}");
                        // 縮めて読むときは、縮め方が GPU（scale_cuda）と CPU（swscale）で少し違う
                        assert!(if ow == w { max == 0 } else { mean < 1.5 }, "GPU で {n} 枚 {ow}x{oh} t={t} deep={deep}: 最大 {max} 平均 {mean}");
                    }
                    let s = p.summary().unwrap();
                    assert!(if n == 0 { s.contains("CPU 1 本") } else { s.contains(&format!("タイル 4 枚のうち {n} 枚")) }, "{s}");
                }
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// タイルの素材を、CUDA と共有した画像で GPU の上で組む経路（方法 B。`lemonteavideo_media::gpu_share`）が、今までの経路
    /// （CPU でつなぐ）と同じ絵になる: プレビュー（等倍・縮めて読む・シークで戻る）と書き出し（8 ビットの高速経路・合成する場面）、
    /// 10 ビット（P010）。小さい大きさで確かめる
    #[test]
    fn shared_tiles_match_cpu_stitch() {
        let Some(g) = gpu() else { return };
        if g.shared_sink().is_none() {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        }
        for deep in [false, true] {
            let (w, h) = (640, 384);
            let Some(src) = tiles_clip(if deep { "p010" } else { "nv12" }, w, h, deep) else { return };
            let s2 = src.clone();
            let res = move |_: &str| Some(s2.clone());
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            for (ow, oh) in [(w, h), (w / 2, h / 2)] {
                let mut a = GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(res.clone())).unwrap().with_depth(depth);
                let mut b = GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(res.clone())).unwrap().with_depth(depth).with_gpu_share(false);
                for t in [0.0, 0.5, 0.54, 1.2, 0.2] {
                    let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, None)])];
                    let before = a.shared_frames();
                    let (mut x, mut y) = (Vec::new(), Vec::new());
                    a.render_rgba(&frames, &mut x).unwrap();
                    assert!(a.shared_frames() > before, "GPU の上で組んでいない ({ow}x{oh} t={t} deep={deep})");
                    b.render_rgba(&frames, &mut y).unwrap();
                    let d = diff(&x, &y, 0);
                    eprintln!("プレビュー {ow}x{oh} t={t} deep={deep}: {d:?}");
                    assert!(d.0 <= u8::from(deep), "プレビュー {ow}x{oh} t={t} deep={deep}: {d:?}");
                }
            }
            // 書き出し: 全画面の 1 本（GPU の高速経路。8 ビット・10 ビットとも）と、縮めて置いた場面（合成）
            for scaled in [false, true] {
                let tr = scaled.then(|| Transform { x: 0.0, y: 0.0, scale: 0.5, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
                let mut a = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(res.clone())).unwrap().with_depth(depth);
                let mut b = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(res.clone())).unwrap().with_depth(depth).with_gpu_share(false);
                for t in [0.0, 0.5, 1.0] {
                    let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, tr.clone())])];
                    let before = a.shared_frames();
                    let (mut x, mut y) = (Vec::new(), Vec::new());
                    a.render_yuv(&frames, &mut x).unwrap();
                    assert!(a.shared_frames() > before, "書き出しで GPU の上で組んでいない (scaled={scaled} deep={deep})");
                    b.render_yuv(&frames, &mut y).unwrap();
                    assert_eq!(x.len(), y.len());
                    let (max, mean) = if deep { diff16(&x, &y) } else { let d = diff(&x, &y, 0); (d.0 as u16, d.1) };
                    eprintln!("書き出し scaled={scaled} t={t} deep={deep}: 最大 {max} 平均 {mean} (高速経路 {} / {})", a.fast_frames, b.fast_frames);
                    // 全画面の 1 本は値を変えずに写すので同じ値（10 ビットも）。縮めて置いた場面は合成の丸めで 1 まで
                    let tol = if scaled { 1 } else { 0 };
                    assert!(max <= tol, "書き出し scaled={scaled} t={t} deep={deep}: 最大 {max} 平均 {mean}");
                }
                if !scaled {
                    assert_eq!(a.fast_frames, 3, "全画面の 1 本が GPU の高速経路を通っていない (deep={deep})");
                }
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// タイルに分かれていない 4K より大きい素材も、デコードした絵を GPU の上のまま合成へ渡し、CPU へ取り出して送ったときと同じ絵になる。
    /// 4K 以下で読むとき・全画面の 1 本の書き出し（デコードした値のまま）は今までどおり
    #[test]
    fn big_single_source_stays_on_gpu() {
        let Some(g) = gpu() else { return };
        if g.shared_sink().is_none() {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        }
        for deep in [false, true] {
            let (w, h) = (4096u32, 2304u32);
            let src = std::env::temp_dir().join(format!("lemonteavideo-whole-{}-{deep}.mkv", std::process::id()));
            let ok = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
                .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc2=s={w}x{h}:r=30:d=0.5"), "-c:v", "hevc_nvenc", "-g", "8", "-bf", "2"])
                .args(if deep { ["-pix_fmt", "p010le", "-profile:v", "main10"] } else { ["-pix_fmt", "yuv420p", "-profile:v", "main"] })
                .arg(&src)
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                eprintln!("NVENC で素材を作れないので飛ばす");
                return;
            }
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            let comp = |ow, oh, share: bool| {
                let p = src.clone();
                GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(move |_: &str| Some(p.clone()))).unwrap().with_depth(depth).with_gpu_share(share)
            };
            let tr = Transform { x: 0.0, y: 0.0, scale: 0.9, rotation_deg: 0.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 };
            for (ow, oh, tr) in [(w, h, Some(tr.clone())), (w, h, None), (1920, 1080, Some(tr))] {
                let (mut a, mut b) = (comp(ow, oh, true), comp(ow, oh, false));
                for t in [0.0, 0.3, 0.1] {
                    let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, tr.clone())])];
                    let (mut x, mut y) = (Vec::new(), Vec::new());
                    a.render_yuv(&frames, &mut x).unwrap();
                    b.render_yuv(&frames, &mut y).unwrap();
                    assert_eq!(x.len(), y.len());
                    let (max, mean) = if deep { diff16(&x, &y) } else { let d = diff(&x, &y, 0); (d.0 as u16, d.1) };
                    eprintln!("大きい 1 本 {ow}x{oh} t={t} deep={deep}: 最大 {max} 平均 {mean}");
                    assert!(max <= u16::from(deep), "大きい 1 本 {ow}x{oh} t={t} deep={deep}: 最大 {max} 平均 {mean}");
                }
                assert_eq!(a.shared_frames() > 0, ow == w && tr.is_some(), "{ow}x{oh} deep={deep}");
                assert_eq!(a.fast_frames, if tr.is_none() { 3 } else { 0 });
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// フルレンジのタイルの素材: 8 ビットは GPU の上でリミテッドにして組み、CPU でつなぐ経路と同じ絵になる。GPU の上で変えられない
    /// 10 ビットは CPU でつなぐ。どちらも、同じ絵をリミテッドで作った素材と同じ明るさになる（白飛び・黒つぶれしない）
    #[test]
    fn shared_tiles_full_range() {
        let Some(g) = gpu() else { return };
        if g.shared_sink().is_none() {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        }
        for deep in [false, true] {
            let (w, h) = (640, 384);
            let name = if deep { "10" } else { "8" };
            let (Some(full), Some(tv)) = (tiles_clip_range(&format!("full{name}"), w, h, deep, true), tiles_clip(&format!("tv{name}"), w, h, deep)) else { return };
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            let comp = |p: &PathBuf, ow: u32, oh: u32, share: bool| {
                let p = p.clone();
                GpuCompositor::new(g.clone(), ow, oh, ow, true, Box::new(move |_: &str| Some(p.clone()))).unwrap().with_depth(depth).with_gpu_share(share)
            };
            for (ow, oh) in [(w, h), (w / 2, h / 2)] {
                let (mut a, mut b, mut c) = (comp(&full, ow, oh, true), comp(&full, ow, oh, false), comp(&tv, ow, oh, false));
                for t in [0.0, 0.5, 0.2] {
                    let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, None)])];
                    let (mut x, mut y, mut z) = (Vec::new(), Vec::new(), Vec::new());
                    a.render_rgba(&frames, &mut x).unwrap();
                    b.render_rgba(&frames, &mut y).unwrap();
                    c.render_rgba(&frames, &mut z).unwrap();
                    let (d, e) = (diff(&x, &y, 3), diff(&y, &z, 24));
                    eprintln!("フルレンジ {ow}x{oh} t={t} deep={deep}: 共有と CPU {d:?}、リミテッドの素材と {e:?}");
                    // GPU の上の変換は端数を切り捨てるので、色差が 1 ずれる
                    assert!(d.0 <= 5 && d.1 < 2.0, "共有と CPU {ow}x{oh} t={t} deep={deep}: {d:?}");
                    assert!(e.1 < 2.5, "リミテッドの素材と {ow}x{oh} t={t} deep={deep}: {e:?}");
                }
                assert_eq!(a.shared_frames() > 0, !deep, "{ow}x{oh} deep={deep}");
            }
            let _ = std::fs::remove_file(&full);
            let _ = std::fs::remove_file(&tv);
        }
    }

    /// 帯に分けた合成で、タイルごとの NVENC へ渡す（`render_tiles`）: 画像の上限を超えるタイルの素材を範囲に分けて GPU の上で読み
    /// （`Sources::video_parts`）、無劣化で符号化してつなぐと、分けないで合成したときと同じ絵
    #[test]
    fn banded_tiles_match_whole() {
        use lemonteavideo_media::tile_encode::{TileEncodeSpec, TileEncoder};
        let Some(g) = gpu() else { return };
        let Some(sink) = g.shared_sink() else {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        };
        let dev = lemonteavideo_media::gpu_share::cuda_device_for_luid(sink.luid()).unwrap();
        for deep in [false, true] {
            let (sw, sh) = (640, 384);
            let Some(src) = tiles_clip(if deep { "band10" } else { "band8" }, sw, sh, deep) else { return };
            let s2 = src.clone();
            let res = move |_: &str| Some(s2.clone());
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            let clip = |t: f64, weight: f32, tr: Option<Transform>| layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, weight, tr);
            // 全画面の 1 本（組んだ画像のまま）、回して縮めたもの、同じ素材の 2 つの時刻（トランジション）と文字、出力の方が大きいもの（拡大）
            // 「一部」は、4 枚のタイルのうち 3 枚だけを GPU で読むもの（`some_tiles`）
            for (name, k) in [("全画面", 1), ("回転", 1), ("重なり", 1), ("拡大", 2), ("全画面 一部", 1), ("重なり 一部", 1)] {
                let (w, h) = (sw * k, sh * k);
                let mut a = GpuCompositor::banded_with(g.clone(), w, h, w, true, Box::new(res.clone()), 256, 400).unwrap().with_depth(depth);
                let policy = name.ends_with("一部").then(|| some_tiles(3, sw, sh, deep));
                let name = name.trim_end_matches(" 一部");
                if let Some(p) = &policy {
                    a = a.with_decode(p.clone());
                }
                let mut b = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(res.clone())).unwrap().with_depth(depth);
                let nut = std::env::temp_dir().join(format!("lemonteavideo-band-{}-{deep}-{name}.nut", std::process::id()));
                let (cols, rows) = (2, 2);
                let (tw, th) = (w / cols, h / rows);
                let spec = TileEncodeSpec {
                    width: w,
                    height: h,
                    cols,
                    rows,
                    deep,
                    fps: (30, 1),
                    options: vec![("tune".into(), "lossless".into()), ("g".into(), "1".into()), ("bf".into(), "0".into())],
                    devices: vec![dev; (cols * rows) as usize],
                    color: None,
                    hdr: None,
                    file: None,
                };
                let mut enc = match TileEncoder::start(spec, Box::new(std::fs::File::create(&nut).unwrap())) {
                    Ok(e) => e,
                    Err(e) => panic!("{e}"),
                };
                let rects: Vec<_> = (0..cols * rows).map(|i| ((i % cols) * tw, (i / cols) * th, tw, th)).collect();
                let mut inputs: Vec<_> = rects.iter().map(|r| enc.input(*r).unwrap()).collect();
                let mut want = Vec::new();
                for t in [0.0, 0.5, 0.54, 1.0] {
                    let frames = match name {
                        "回転" => vec![track(vec![clip(t, 1.0, Some(Transform { x: 30.0, y: -20.0, scale: 0.8, rotation_deg: 5.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 }))])],
                        "重なり" => vec![track(vec![clip(t, 0.4, None), clip(t + 0.4, 0.6, None)]), track(vec![layer(text("帯の境目", 90.0, 0.0, 0.0), 1.0, None)])],
                        _ => vec![track(vec![clip(t, 1.0, None)])],
                    };
                    let mut y = Vec::new();
                    b.render_yuv(&frames, &mut y).unwrap();
                    let (mut hb, mut n) = (Vec::new(), 0);
                    let before = a.shared_frames();
                    let r = a.render_tiles(&frames, &rects, &mut hb, &mut |i, img, org| {
                        assert_eq!(i, n);
                        n += 1;
                        inputs[i].push_shared(img, org).map_err(|e| anyhow!("{e}"))
                    });
                    assert_eq!((r.unwrap(), n), (TilesOut::Pushed, rects.len()), "{name}");
                    assert!(a.shared_frames() > before, "{name}: GPU の上で範囲に分けて読んでいない");
                    want.extend_from_slice(&y);
                }
                assert_eq!((a.fast_frames, a.composed_frames), if name == "全画面" { (4, 0) } else { (0, 4) }, "{name}");
                if let Some(s) = policy.and_then(|p| p.summary()) {
                    assert!(s.contains("タイル 4 枚のうち 3 枚"), "{s}");
                }
                drop(inputs);
                assert_eq!(enc.finish().unwrap().frames, 4);
                let got = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
                    .args(["-hide_banner", "-loglevel", "error", "-i"])
                    .arg(&nut)
                    .args(["-f", "rawvideo", "-pix_fmt", if deep { "yuv420p10le" } else { "yuv420p" }, "-"])
                    .output()
                    .unwrap()
                    .stdout;
                let _ = std::fs::remove_file(&nut);
                assert_eq!(got.len(), want.len(), "{name} deep={deep}");
                let (max, mean) = if deep { diff16(&got, &want) } else { let d = diff(&got, &want, 0); (d.0 as u16, d.1) };
                eprintln!("帯に分けたタイル {name} deep={deep}: 最大 {max} 平均 {mean}");
                assert!(max <= if name == "全画面" { 0 } else { 2 } && mean < 0.05, "帯に分けたタイル {name} deep={deep}: 最大 {max} 平均 {mean}");
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// 書き出しのタイルごとの NVENC（`lemonteavideo_media::tile_encode`）: 合成器が CUDA と共有した画像に描いた YUV（全画面の 1 本は
    /// 組んだ画像そのまま、縮めて置いた場面は合成）と、本体のメモリの YUV を、タイルごとに無劣化（lossless・全部 I フレーム）で
    /// 符号化して 1 本につなぐと、読み戻した YUV（`render_yuv`）と同じ値になる（8 ビット・10 ビット）
    #[test]
    fn tile_encode_lossless_matches_readback() {
        use lemonteavideo_media::tile_encode::{TileEncodeSpec, TileEncoder};
        let Some(g) = gpu() else { return };
        let Some(sink) = g.shared_sink() else {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        };
        let dev = lemonteavideo_media::gpu_share::cuda_device_for_luid(sink.luid()).unwrap();
        for deep in [false, true] {
            let (w, h) = (640, 384);
            let Some(src) = tiles_clip(if deep { "enc10" } else { "enc8" }, w, h, deep) else { return };
            let s2 = src.clone();
            let res = move |_: &str| Some(s2.clone());
            let depth = if deep { lemonteavideo_core::BitDepth::Ten } else { lemonteavideo_core::BitDepth::Eight };
            for (scaled, host, cpu_src) in [(false, false, false), (false, false, true), (true, false, false), (true, true, false)] {
                let tr = scaled.then(|| Transform { x: 30.0, y: -20.0, scale: 0.5, rotation_deg: 5.0, opacity: 1.0, aspect_x: 1.0, aspect_y: 1.0 });
                let mut a = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(res.clone())).unwrap().with_depth(depth).with_gpu_share(!cpu_src);
                let mut b = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(res.clone())).unwrap().with_depth(depth);
                let nut = std::env::temp_dir().join(format!("lemonteavideo-tenc-{}-{deep}-{scaled}-{host}-{cpu_src}.nut", std::process::id()));
                let spec = TileEncodeSpec {
                    width: w,
                    height: h,
                    cols: 2,
                    rows: 2,
                    deep,
                    fps: (30, 1),
                    options: vec![("tune".into(), "lossless".into()), ("g".into(), "1".into()), ("bf".into(), "0".into())],
                    devices: vec![dev; 4],
                    color: None,
                    hdr: None,
                    file: None,
                };
                let mut enc = TileEncoder::start(spec, Box::new(std::fs::File::create(&nut).unwrap())).unwrap();
                let mut input = enc.input_all().unwrap();
                let mut want = Vec::new();
                let times = [0.0, 0.5, 0.54, 1.0, 1.5];
                let (fast0, comp0) = (a.fast_frames, a.composed_frames);
                for t in times {
                    let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, tr.clone())])];
                    let mut y = Vec::new();
                    b.render_yuv(&frames, &mut y).unwrap();
                    if host {
                        input.push_host(&y, (0, 0, w, h)).unwrap();
                    } else {
                        let mut hb = Vec::new();
                        match a.render_shared(&frames, &mut hb).unwrap().expect("共有の画像") {
                            ExportFrame::Shared(img) => input.push_shared(img.as_ref(), (0, 0)).unwrap(),
                            ExportFrame::Host => input.push_host(&hb, (0, 0, w, h)).unwrap(),
                        }
                    }
                    want.extend_from_slice(&y);
                }
                if !host {
                    // 全画面の 1 本は組んだ画像そのまま（合成しない。共有の画像が空いていなくて CPU でつないだフレームも、そのまま）、
                    // 縮めて置いた場面は合成
                    assert_eq!((a.fast_frames - fast0, a.composed_frames - comp0), if scaled { (0, 5) } else { (5, 0) }, "cpu_src={cpu_src} deep={deep}");
                }
                drop(input);
                let rep = enc.finish().unwrap();
                assert_eq!(rep.frames, times.len() as u64);
                // ffmpeg（CPU）で全体を読む（全部 I フレームなので、つないだ 1 本を全体で読んでもタイルと同じ値）
                let got = std::process::Command::new(lemonteavideo_media::builder::find_ffmpeg())
                    .args(["-hide_banner", "-loglevel", "error", "-i"])
                    .arg(&nut)
                    .args(["-f", "rawvideo", "-pix_fmt", if deep { "yuv420p10le" } else { "yuv420p" }, "-"])
                    .output()
                    .unwrap()
                    .stdout;
                let _ = std::fs::remove_file(&nut);
                assert_eq!(got.len(), want.len(), "フレームの数 (deep={deep} scaled={scaled} host={host})");
                let (max, mean) = if deep { diff16(&got, &want) } else { let d = diff(&got, &want, 0); (d.0 as u16, d.1) };
                eprintln!("タイルごとの NVENC deep={deep} scaled={scaled} host={host} cpu_src={cpu_src}: 最大 {max} 平均 {mean}");
                assert_eq!(max, 0, "タイルごとの NVENC deep={deep} scaled={scaled} host={host} cpu_src={cpu_src}: 平均 {mean}");
            }
            let _ = std::fs::remove_file(&src);
        }
    }

    /// マルチカメラのタイルへの受け渡し（`tap`）: 素材を GPU の上だけのフレーム（CUDA と共有した画像）で読んだときも、変換した絵を
    /// 読み戻して渡す（タイルが同じ 16K の素材をもう一度デコードしない）。渡した絵は、全画面に置いた合成の結果と同じ
    #[test]
    fn tap_offers_gpu_only_frames() {
        let Some(g) = gpu() else { return };
        if g.shared_sink().is_none() {
            eprintln!("CUDA と共有できないので飛ばす");
            return;
        }
        let (w, h) = (640, 384);
        let Some(src) = tiles_clip("tap", w, h, false) else { return };
        let _lock = crate::tap::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let s2 = src.clone();
        let mut c = GpuCompositor::new(g.clone(), w, h, w, true, Box::new(move |_| Some(s2.clone()))).unwrap().with_tap();
        crate::tap::want(&[("v".into(), src.clone(), (w, h))]);
        for t in [0.0, 0.5, 1.0] {
            let frames = vec![track(vec![layer(LayerContent::Media { media_id: "v".into(), time: t, still: false, native: 1.0 }, 1.0, None)])];
            let before = c.shared_frames();
            let mut out = Vec::new();
            c.render_rgba(&frames, &mut out).unwrap();
            assert!(c.shared_frames() > before, "GPU の上で組んでいない (t={t})");
            let (f, gpu_only, _) = crate::tap::take("v", t, 1.0 / 30.0);
            assert!(!gpu_only, "GPU の上だけのフレームと知らせている (t={t})");
            let f = f.expect("タイルへ渡すフレームがない");
            assert_eq!((f.width, f.height, f.format), (w, h, OutFormat::Rgba));
            assert!((f.pts_secs - t).abs() < 0.04, "時刻 {} / {t}", f.pts_secs);
            let d = diff(&f.data, &out, 0);
            assert_eq!(d.0, 0, "合成の結果と違う (t={t}): {d:?}");
            // タイルが小さければ、縮めてから渡す: 1 画素が、入る画素すべての平均
            for (tile, tw, th) in [((160, 96), 160usize, 96usize), ((200, 200), 200, 120)] {
                crate::tap::want(&[("v".into(), src.clone(), tile)]);
                c.render_rgba(&frames, &mut out).unwrap();
                let f = crate::tap::take("v", t, 1.0 / 30.0).0.expect("縮めたフレームがない");
                assert_eq!((f.width as usize, f.height as usize), (tw, th));
                let (kx, ky) = (w as f64 / tw as f64, h as f64 / th as f64);
                let mut worst = 0.0f64;
                for y in 0..th {
                    for x in 0..tw {
                        for ch in 0..3 {
                            let (mut acc, mut sum) = (0.0, 0.0);
                            for sy in (y as f64 * ky) as usize..(((y + 1) as f64 * ky).ceil() as usize).min(h as usize) {
                                for sx in (x as f64 * kx) as usize..(((x + 1) as f64 * kx).ceil() as usize).min(w as usize) {
                                    let part = |a: usize, i: usize, k: f64| ((a + 1) as f64).min((i + 1) as f64 * k) - (a as f64).max(i as f64 * k);
                                    let g = part(sx, x, kx) * part(sy, y, ky);
                                    acc += out[(sy * w as usize + sx) * 4 + ch] as f64 * g;
                                    sum += g;
                                }
                            }
                            worst = worst.max((acc / sum - f.data[(y * tw + x) * 4 + ch] as f64).abs());
                        }
                    }
                }
                assert!(worst <= 1.5, "{tw}x{th} が平均と {worst} 違う (t={t})");
            }
            crate::tap::want(&[("v".into(), src.clone(), (w, h))]);
        }
        crate::tap::want(&[]);
        let _ = std::fs::remove_file(&src);
    }
}

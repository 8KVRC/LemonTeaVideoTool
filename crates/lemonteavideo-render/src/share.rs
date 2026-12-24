//! CUDA と共有できる GPU の画像の置き場（`lemonteavideo_media::gpu_share` の `SharedSink`。Windows の DirectX 12 だけ）。
//!
//! 合成の装置（wgpu の DX12）の上に、共有できるテクスチャ（Y: R8 / R16、UV: RG8 / RG16。8 ビットは NV12、10 ビットは P010 と
//! 同じ並び）を作り、NT ハンドルを media に渡す。media はそれを CUDA に取り込んで、デコードしたタイルを担当の位置へ写す。
//! 合成器は同じテクスチャをそのまま読む（`gpu::State::convert_shared`）。
//!
//! - 画像は大きさ・深さごとに使い回す。デコーダー側が持っている間（フレームの `Arc`）と、合成がまだ読んでいる間（最後に使った
//!   submit が終わるまで）は貸さない。足りなければ None（そのフレームは今までどおり CPU でつなぐ）。
//! - 同期: CUDA は写し終わるまで待ってからフレームを返す（`gpu_share::stitch`）ので、合成はそのまま読める。
//!   画像を貸し直す前に、その画像を読んだ submit の完了を待つ。

use lemonteavideo_media::gpu_share::{SharedImage, SharedPlane, SharedSink};
use std::any::Any;
use std::sync::{Arc, Mutex};
use wgpu::hal::api::Dx12;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCWSTR;

/// 置き場の画像の数の上限（同じ大きさ）と、全部の大きさの上限（バイト）。どちらかを超えるなら貸さない。
/// 先読み（`cursor`）は小さいフレームなら 16 枚まで、逆再生用に覚えるフレームもあるので、数は多めにする（大きいフレームは
/// 先読みが 1 枚になり、大きさの上限で抑える）
const MAX_IMAGES: usize = 96;
const MAX_BYTES: u64 = 3 << 30;

/// 合成の装置ごとの置き場
pub struct Pool {
    device: wgpu::Device,
    luid: [u8; 8],
    /// 10 ビット（R16Unorm / Rg16Unorm）を作れるか（`TEXTURE_FORMAT_16BIT_NORM`）
    deep_ok: bool,
    images: Mutex<Vec<Arc<Image>>>,
}

/// 共有の画像
pub struct Image {
    /// 作った置き場（同じ装置のものかを確かめる）
    pub(crate) pool: usize,
    w: u32,
    h: u32,
    deep: bool,
    /// 合成が描く先（`create_target`）
    render: bool,
    pub(crate) y: wgpu::Texture,
    pub(crate) uv: wgpu::Texture,
    pub(crate) y_view: wgpu::TextureView,
    pub(crate) uv_view: wgpu::TextureView,
    planes: [SharedPlane; 2],
    slot: Mutex<Option<Box<dyn Any + Send>>>,
    /// 最後にこの画像を読んだ合成の submit（終わるまで貸し直さない）
    busy: Mutex<Option<wgpu::SubmissionIndex>>,
}

impl Image {
    /// この画像を読んだ submit を覚える
    pub(crate) fn mark_used(&self, idx: &wgpu::SubmissionIndex) {
        *self.busy.lock().unwrap() = Some(idx.clone());
    }

    fn bytes(&self) -> u64 {
        self.planes.iter().map(|p| p.alloc_size).sum()
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // 先に CUDA の取り込みを捨ててから、ハンドルを閉じる（テクスチャはこのあと捨てられる）
        self.slot.lock().unwrap().take();
        for p in &self.planes {
            // SAFETY: 作ったときの NT ハンドル
            unsafe {
                let _ = CloseHandle(HANDLE(p.handle as *mut std::ffi::c_void));
            }
        }
    }
}

impl SharedImage for Image {
    fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    fn deep(&self) -> bool {
        self.deep
    }

    fn planes(&self) -> [SharedPlane; 2] {
        self.planes
    }

    fn import_slot(&self) -> &Mutex<Option<Box<dyn Any + Send>>> {
        &self.slot
    }

    fn render_target(&self) -> bool {
        self.render
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Pool {
    /// 合成の装置の置き場を作る。DX12 でない・CUDA でその GPU を使えない・使わない設定なら None
    pub fn new(device: &wgpu::Device) -> Option<Arc<Pool>> {
        if !lemonteavideo_media::gpu_share::enabled() {
            return None;
        }
        // SAFETY: 装置の DX12 の中身を読むだけ（LUID）
        let luid = unsafe {
            let hal = device.as_hal::<Dx12>()?;
            let l = hal.raw_device().GetAdapterLuid();
            let mut b = [0u8; 8];
            b[..4].copy_from_slice(&l.LowPart.to_le_bytes());
            b[4..].copy_from_slice(&l.HighPart.to_le_bytes());
            b
        };
        lemonteavideo_media::gpu_share::cuda_device_for_luid(luid)?;
        Some(Arc::new(Pool { device: device.clone(), luid, deep_ok: device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM), images: Mutex::new(Vec::new()) }))
    }

    fn id(&self) -> usize {
        self as *const Pool as usize
    }

    /// 共有できるテクスチャを 1 面作る。`render`: 合成が描く先にする（書き出しで、合成した YUV を CUDA に渡すとき）
    fn plane(&self, w: u32, h: u32, format: wgpu::TextureFormat, render: bool) -> Option<(wgpu::Texture, SharedPlane)> {
        let dxgi = match format {
            wgpu::TextureFormat::R8Unorm => DXGI_FORMAT_R8_UNORM,
            wgpu::TextureFormat::Rg8Unorm => DXGI_FORMAT_R8G8_UNORM,
            wgpu::TextureFormat::R16Unorm => DXGI_FORMAT_R16_UNORM,
            wgpu::TextureFormat::Rg16Unorm => DXGI_FORMAT_R16G16_UNORM,
            wgpu::TextureFormat::R16Uint => DXGI_FORMAT_R16_UINT,
            wgpu::TextureFormat::Rg16Uint => DXGI_FORMAT_R16G16_UINT,
            _ => return None,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: w as u64,
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: dxgi,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: if render { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET } else { D3D12_RESOURCE_FLAG_NONE },
        };
        // SAFETY: 装置の DX12 の ID3D12Device で、共有できるテクスチャを作る。wgpu にはそのテクスチャを包んで渡す
        unsafe {
            let raw = { self.device.as_hal::<Dx12>()?.raw_device().clone() };
            let hp = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut res: Option<ID3D12Resource> = None;
            raw.CreateCommittedResource(&hp, D3D12_HEAP_FLAG_SHARED, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut res).ok()?;
            let res = res?;
            let alloc = raw.GetResourceAllocationInfo(0, &[desc]).SizeInBytes;
            let handle = raw.CreateSharedHandle(&res, None, GENERIC_ALL.0, PCWSTR::null()).ok()?;
            let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
            let hal = wgpu::hal::dx12::Device::texture_from_raw(res, format, wgpu::TextureDimension::D2, size, 1, 1);
            let tex = self.device.create_texture_from_hal::<Dx12>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("compose shared"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: if render { wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC },
                    view_formats: &[],
                },
                wgpu::wgt::TextureUses::UNINITIALIZED,
            );
            Some((tex, SharedPlane { handle: handle.0 as isize, alloc_size: alloc, width: w, height: h }))
        }
    }

    /// 書き出し用: 合成器が YUV（4:2:0）を描いて、CUDA（タイルごとの NVENC）に渡す画像。Y と UV（交互）の 2 面で、8 ビットは
    /// R8 / RG8（NV12 と同じ並び）、10 ビットは R16Uint / RG16Uint に P010 と同じ値（0〜1023 を 6 ビット左へずらしたもの）を描く。
    /// 置き場の貸し借り（`acquire`）には入れない
    pub fn create_target(&self, w: u32, h: u32, deep: bool) -> Option<Arc<Image>> {
        if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 {
            return None;
        }
        self.create_ex(w, h, deep, true)
    }

    fn create(&self, w: u32, h: u32, deep: bool) -> Option<Arc<Image>> {
        self.create_ex(w, h, deep, false)
    }

    fn create_ex(&self, w: u32, h: u32, deep: bool, render: bool) -> Option<Arc<Image>> {
        let (fy, fuv) = match (deep, render) {
            (true, false) => (wgpu::TextureFormat::R16Unorm, wgpu::TextureFormat::Rg16Unorm),
            (true, true) => (wgpu::TextureFormat::R16Uint, wgpu::TextureFormat::Rg16Uint),
            (false, _) => (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm),
        };
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let y = self.plane(w, h, fy, render);
        let uv = self.plane(w / 2, h / 2, fuv, render);
        let err = pollster::block_on(scope.pop());
        let close = |p: &Option<(wgpu::Texture, SharedPlane)>| {
            if let Some((_, sp)) = p {
                // SAFETY: 作ったばかりの NT ハンドル
                unsafe {
                    let _ = CloseHandle(HANDLE(sp.handle as *mut std::ffi::c_void));
                }
            }
        };
        if err.is_some() || y.is_none() || uv.is_none() {
            close(&y);
            close(&uv);
            if let Some(e) = err {
                eprintln!("CUDA と共有する画像を作れません: {e}");
            }
            return None;
        }
        let ((y, py), (uv, puv)) = (y.unwrap(), uv.unwrap());
        Some(Arc::new(Image {
            pool: self.id(),
            w,
            h,
            deep,
            render,
            y_view: y.create_view(&Default::default()),
            uv_view: uv.create_view(&Default::default()),
            y,
            uv,
            planes: [py, puv],
            slot: Mutex::new(None),
            busy: Mutex::new(None),
        }))
    }
}

impl SharedSink for Pool {
    fn luid(&self) -> [u8; 8] {
        self.luid
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn acquire(&self, w: u32, h: u32, deep: bool) -> Option<Arc<dyn SharedImage>> {
        if deep && !self.deep_ok || w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 {
            return None;
        }
        let max = self.device.limits().max_texture_dimension_2d;
        if w > max || h > max {
            return None;
        }
        let mut images = self.images.lock().unwrap();
        // 誰も持っていない画像（置き場だけが持つ）のうち、大きさの合うもの
        let free = images.iter().find(|i| Arc::strong_count(i) == 1 && i.w == w && i.h == h && i.deep == deep).cloned();
        let img = match free {
            Some(i) => i,
            None => {
                // 大きさの違う、空いている画像は捨てる（プレビューの大きさを変えたときなど）
                images.retain(|i| Arc::strong_count(i) > 1 || (i.w, i.h, i.deep) == (w, h, deep));
                let same = images.iter().filter(|i| (i.w, i.h, i.deep) == (w, h, deep)).count();
                let bytes: u64 = images.iter().map(|i| i.bytes()).sum();
                if same >= MAX_IMAGES || (bytes >= MAX_BYTES && same >= 2) {
                    return None;
                }
                let i = self.create(w, h, deep)?;
                images.push(i.clone());
                i
            }
        };
        drop(images);
        // 合成がまだ読んでいるなら、終わるまで待つ
        let busy = img.busy.lock().unwrap().take();
        if let Some(idx) = busy {
            if self.device.poll(wgpu::PollType::Wait { submission_index: Some(idx), timeout: Some(std::time::Duration::from_secs(10)) }).is_err() {
                return None;
            }
        }
        Some(img)
    }
}

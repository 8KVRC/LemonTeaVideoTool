//! デコードしたタイルを、CPU を通さずに GPU の上で 1 枚に組む（方法 B。`docs/HIGH_RES_16K_32K.md` 6.6・7.1）。
//!
//! - タイルのデコーダー（NVDEC。FFmpeg の hwaccel cuda）は、縮小（scale_cuda）までを GPU で行い、CUDA のフレーム（NV12 / P010）の
//!   まま返す（`GpuFrame::Cuda`）。CPU へ取り出す（hwdownload）・余白を詰める（`copy_out`）・つなぐ（`tiles::stitch`）はしない。
//! - 合成器（render の GPU 合成。Windows の DirectX 12）が、CUDA と共有できる画像（Y と UV の 2 面のテクスチャ。`SharedImage`）を
//!   用意して `SharedSink` として渡す。`TileSet` はそこから 1 枚借りて、タイルを担当の位置へ `cuMemcpy2DAsync` で写し、
//!   写し終わるまで待ってから `GpuFrame::Shared` として返す。合成器はそのテクスチャをそのまま読む（NV12 / P010 の入力）。
//! - CUDA の装置は、共有する GPU（DXGI の LUID が同じもの）の primary context にそろえる（タイルのデコーダーも同じ context。
//!   FFmpeg の CUDA の装置の `primary_ctx`）。別の GPU で読んだタイル（`LEMONTEAVIDEO_TILE_GPUS`）は共有の経路に乗せない。
//! - 一部のタイルだけ CPU で読んだとき（GPU のメモリが全部のタイルには足りない・別の GPU で読んだタイル）は、そのタイルだけを
//!   固定したメモリ（`Staging`）に NV12 / P010 の並びで詰めて、同じ共有の画像へ送る（全体を CPU でつないで送り直すより速い）。
//! - タイルに分かれていない大きな素材（8K など）も、1 枚のタイルとして同じ経路に乗せる（`tiles::whole`）。
//! - どこかで使えなければ（NVIDIA 以外・CUDA がない・取り込みや写しの失敗）、そのフレームは CUDA のフレームを
//!   CPU へ取り出して今までどおり CPU でつなぐ（`CudaFrame::download`）。共有の失敗が続く素材は、以後 CPU でつなぐ。
//! - 合成する GPU ごとに `SharedSink` を分けてあるので、将来 GPU ごとに担当の帯を合成するときは、帯ごとの合成器が
//!   自分の GPU の `SharedSink` を渡せばよい（タイルは自分の GPU の共有の画像にだけ写す）。
//!
//! 環境変数 `LEMONTEAVIDEO_GPU_SHARE=0` で使わない（比べるとき）。

use crate::video::{OutFormat, RgbaFrame};
use crate::{MediaError, Result};
use ffmpeg_next as ff;
use ff::ffi;
use std::any::Any;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

/// 共有できる画像の 1 面（Windows の NT ハンドルと、確保の大きさ・画素の大きさ）
#[derive(Clone, Copy, Debug)]
pub struct SharedPlane {
    pub handle: isize,
    pub alloc_size: u64,
    pub width: u32,
    pub height: u32,
}

/// 合成器が用意する、CUDA と共有できる GPU の画像（Y と UV の 2 面。8 ビットは R8 / RG8、10 ビットは R16 / RG16 で P010 と同じ並び）
pub trait SharedImage: Send + Sync {
    /// 全体の大きさ（Y の面の大きさ）
    fn size(&self) -> (u32, u32);
    /// 10 ビット（P010: 16 ビットの上位 10 ビット）か
    fn deep(&self) -> bool;
    /// Y と UV の面
    fn planes(&self) -> [SharedPlane; 2];
    /// 取り込んだ側（CUDA）の状態の置き場。画像と一緒に捨てる
    fn import_slot(&self) -> &Mutex<Option<Box<dyn Any + Send>>>;
    /// 合成器が自分の型に戻すため
    fn as_any(&self) -> &dyn Any;
    /// 合成が描く先（D3D12 の ALLOW_RENDER_TARGET）として作った画像か（CUDA に取り込むとき CUDA_ARRAY3D_COLOR_ATTACHMENT を付ける）
    fn render_target(&self) -> bool {
        false
    }
}

/// 合成する GPU の、共有できる画像の置き場
pub trait SharedSink: Send + Sync {
    /// 共有する GPU の LUID（DXGI）
    fn luid(&self) -> [u8; 8];
    /// 大きさと深さに合う、空いている画像（合成がまだ読んでいるものは、読み終わるまで待つ）。用意できなければ None
    fn acquire(&self, w: u32, h: u32, deep: bool) -> Option<Arc<dyn SharedImage>>;
    /// 合成器が自分の型に戻すため
    fn as_any(&self) -> &dyn Any;
}

/// GPU の上のフレーム（`RgbaFrame::gpu`）
pub enum GpuFrame {
    /// タイルのデコーダーが出した CUDA のフレーム（NV12 / P010）
    Cuda(CudaFrame),
    /// 合成器の共有の画像に写したもの
    Shared(Arc<dyn SharedImage>),
}

impl std::fmt::Debug for GpuFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GpuFrame::Cuda(c) => write!(f, "Cuda({}x{})", c.width(), c.height()),
            GpuFrame::Shared(s) => write!(f, "Shared({:?})", s.size()),
        }
    }
}

/// 使うか（`LEMONTEAVIDEO_GPU_SHARE=0` なら使わない。CUDA の失敗が 1 度でもあれば、このプロセスでは使わない）
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LEMONTEAVIDEO_GPU_SHARE").map_or(true, |v| v.trim() != "0")) && !BROKEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// CUDA の取り込み・写しが失敗した（GPU の状態が分からないので、このプロセスでは以後使わない）
static BROKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// GPU の上で組んだフレームの数（確かめ用）
static STITCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// このプロセスで、タイルを GPU の上で組んだフレームの数（確かめ用）
pub fn stitched_frames() -> u64 {
    STITCHED.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn broken(e: MediaError) -> MediaError {
    if !BROKEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("GPU の上でタイルを組む処理 (CUDA) に失敗したので、このあとは CPU でつなぎます: {e}");
    }
    e
}

// ---------------------------------------------------------------------------
// CUDA のフレーム
// ---------------------------------------------------------------------------

/// デコーダーが出した CUDA のフレーム（FFmpeg の AVFrame の参照を持つ。持っている間はデコーダーのプールの 1 枚を使う）
pub struct CudaFrame {
    frame: ff::frame::Video,
    deep: bool,
}

// SAFETY: AVFrame の参照（CUDA のメモリ）を持つだけで、書き換えない。参照の数は FFmpeg が原子的に数える
unsafe impl Send for CudaFrame {}

impl CudaFrame {
    /// CUDA のフレーム（NV12 / P010）の参照を取る。形式が違えば None
    pub(crate) fn new(f: &ff::frame::Video) -> Option<CudaFrame> {
        let deep = match sw_format(f)? {
            ffi::AVPixelFormat::AV_PIX_FMT_NV12 => false,
            ffi::AVPixelFormat::AV_PIX_FMT_P010LE => true,
            _ => return None,
        };
        let mut frame = ff::frame::Video::empty();
        // SAFETY: 有効なフレームの参照を、空のフレームに取る
        if unsafe { ffi::av_frame_ref(frame.as_mut_ptr(), f.as_ptr()) } < 0 {
            return None;
        }
        Some(CudaFrame { frame, deep })
    }

    pub fn width(&self) -> u32 {
        self.frame.width()
    }

    pub fn height(&self) -> u32 {
        self.frame.height()
    }

    pub fn deep(&self) -> bool {
        self.deep
    }

    /// フレームの CUDA の context（FFmpeg の装置のもの）
    fn context(&self) -> *mut c_void {
        // SAFETY: CUDA のフレームの hw_frames_ctx → 装置 → AVCUDADeviceContext をたどる（どれもフレームが生きている間は有効）
        unsafe {
            let fc = (*self.frame.as_ptr()).hw_frames_ctx;
            if fc.is_null() {
                return std::ptr::null_mut();
            }
            let frames = &*((*fc).data as *const ffi::AVHWFramesContext);
            let dev = &*frames.device_ctx;
            let cu = dev.hwctx as *const ffi::AVCUDADeviceContext;
            if cu.is_null() { std::ptr::null_mut() } else { (*cu).cuda_ctx as *mut c_void }
        }
    }

    /// 面 `i`（0 = Y、1 = UV）の CUDA のアドレスと行のバイト数
    fn plane(&self, i: usize) -> (u64, usize) {
        // SAFETY: CUDA のフレームの data は CUdeviceptr
        unsafe { ((*self.frame.as_ptr()).data[i] as u64, (*self.frame.as_ptr()).linesize[i] as usize) }
    }

    /// CPU へ取り出して、余白のない `fmt`（Yuv420p / Yuv420p10）のフレームにする（共有できないときの経路。
    /// 今までの経路（scale_cuda → hwdownload → 形式の変換）と同じ値になる）
    pub fn download(&self, fmt: OutFormat, pts: f64) -> Result<RgbaFrame> {
        let (w, h) = (self.width(), self.height());
        let mut sw = ff::frame::Video::empty();
        // SAFETY: CUDA のフレームを CPU のフレームへ写す（形式は hw_frames_ctx の sw_format）
        let r = unsafe { ffi::av_hwframe_transfer_data(sw.as_mut_ptr(), self.frame.as_ptr(), 0) };
        if r < 0 {
            return Err(MediaError::Other(tf!("GPU のフレームを取り出せません ({r})")));
        }
        let mut out = ff::frame::Video::empty();
        let mut s = ff::software::scaling::Context::get(sw.format(), w, h, fmt.pixel(), w, h, ff::software::scaling::Flags::POINT)?;
        s.run(&sw, &mut out)?;
        Ok(pack(&out, fmt, w, h, pts))
    }
}

/// フレームの面を、余白のない `RgbaFrame` に詰める
pub(crate) fn pack(f: &ff::frame::Video, fmt: OutFormat, w: u32, h: u32, pts: f64) -> RgbaFrame {
    let (wu, hu) = (w as usize, h as usize);
    let b = fmt.sample_bytes();
    let planes: Vec<(usize, usize, usize)> = if fmt.is_rgba() {
        vec![(0, wu * 4 * b, hu)]
    } else {
        let (dx, dy) = fmt.chroma_div();
        vec![(0, wu * b, hu), (1, wu / dx * b, hu / dy), (2, wu / dx * b, hu / dy)]
    };
    let total: usize = planes.iter().map(|p| p.1 * p.2).sum();
    let mut data = Vec::with_capacity(total);
    for (pi, row, rows) in planes {
        let stride = f.stride(pi);
        let src = f.data(pi);
        for y in 0..rows {
            data.extend_from_slice(&src[y * stride..y * stride + row]);
        }
    }
    RgbaFrame { pts_secs: pts, width: w, height: h, format: fmt, data, gpu: None }
}

/// CUDA のフレームの中身の形式（hw_frames_ctx の sw_format）
fn sw_format(f: &ff::frame::Video) -> Option<ffi::AVPixelFormat> {
    // SAFETY: フレームが生きている間だけ hw_frames_ctx を読む
    unsafe {
        if (*f.as_ptr()).format != ffi::AVPixelFormat::AV_PIX_FMT_CUDA as i32 {
            return None;
        }
        let fc = (*f.as_ptr()).hw_frames_ctx;
        if fc.is_null() {
            return None;
        }
        Some((*((*fc).data as *const ffi::AVHWFramesContext)).sw_format)
    }
}

// ---------------------------------------------------------------------------
// CUDA の Driver API（nvcuda.dll を動的に読む）
// ---------------------------------------------------------------------------

#[repr(C)]
pub(crate) struct ExtMemHandleDesc {
    ty: i32,
    _pad: u32,
    handle: *mut c_void,
    name: *const c_void,
    size: u64,
    flags: u32,
    reserved: [u32; 16],
}

#[repr(C)]
pub(crate) struct Array3dDesc {
    width: usize,
    height: usize,
    depth: usize,
    format: u32,
    channels: u32,
    flags: u32,
}

#[repr(C)]
pub(crate) struct ExtMemMipDesc {
    offset: u64,
    desc: Array3dDesc,
    levels: u32,
    reserved: [u32; 16],
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Memcpy2d {
    pub(crate) src_x: usize,
    pub(crate) src_y: usize,
    pub(crate) src_type: u32,
    pub(crate) src_host: usize,
    pub(crate) src_dev: u64,
    pub(crate) src_array: usize,
    pub(crate) src_pitch: usize,
    pub(crate) dst_x: usize,
    pub(crate) dst_y: usize,
    pub(crate) dst_type: u32,
    pub(crate) dst_host: usize,
    pub(crate) dst_dev: u64,
    pub(crate) dst_array: usize,
    pub(crate) dst_pitch: usize,
    pub(crate) width: usize,
    pub(crate) height: usize,
}

pub(crate) const CU_MEMORYTYPE_HOST: u32 = 1;
pub(crate) const CU_MEMORYTYPE_DEVICE: u32 = 2;
pub(crate) const CU_MEMORYTYPE_ARRAY: u32 = 3;
const CU_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE: i32 = 5;
const CUDA_EXTERNAL_MEMORY_DEDICATED: u32 = 1;
const CU_AD_FORMAT_UNSIGNED_INT8: u32 = 0x01;
const CU_AD_FORMAT_UNSIGNED_INT16: u32 = 0x02;
/// 外のグラフィックスの API で描く先になる配列（D3D12 の ALLOW_RENDER_TARGET のリソースを取り込むとき）
const CUDA_ARRAY3D_COLOR_ATTACHMENT: u32 = 0x20;

/// 待つ間はスレッドを寝かせる（FFmpeg の CUDA の装置と同じ）
const CU_CTX_SCHED_BLOCKING_SYNC: u32 = 4;

pub(crate) type Ptr = *mut c_void;

#[allow(clippy::type_complexity)]
pub(crate) struct Cuda {
    pub(crate) device_get_count: unsafe extern "system" fn(*mut i32) -> i32,
    pub(crate) device_get: unsafe extern "system" fn(*mut i32, i32) -> i32,
    pub(crate) device_get_luid: unsafe extern "system" fn(*mut u8, *mut u32, i32) -> i32,
    pub(crate) primary_retain: unsafe extern "system" fn(*mut Ptr, i32) -> i32,
    pub(crate) ctx_push: unsafe extern "system" fn(Ptr) -> i32,
    pub(crate) ctx_pop: unsafe extern "system" fn(*mut Ptr) -> i32,
    pub(crate) import: unsafe extern "system" fn(*mut Ptr, *const ExtMemHandleDesc) -> i32,
    pub(crate) destroy_ext: unsafe extern "system" fn(Ptr) -> i32,
    pub(crate) get_mip: unsafe extern "system" fn(*mut Ptr, Ptr, *const ExtMemMipDesc) -> i32,
    pub(crate) mip_level: unsafe extern "system" fn(*mut Ptr, Ptr, u32) -> i32,
    pub(crate) mip_destroy: unsafe extern "system" fn(Ptr) -> i32,
    pub(crate) memcpy2d: unsafe extern "system" fn(*const Memcpy2d, Ptr) -> i32,
    pub(crate) stream_sync: unsafe extern "system" fn(Ptr) -> i32,
    pub(crate) host_alloc: unsafe extern "system" fn(*mut Ptr, usize) -> i32,
    pub(crate) host_free: unsafe extern "system" fn(Ptr) -> i32,
    pub(crate) error_string: unsafe extern "system" fn(i32, *mut *const std::ffi::c_char) -> i32,
}

// SAFETY: 関数のポインターだけ
unsafe impl Send for Cuda {}
unsafe impl Sync for Cuda {}

#[cfg(windows)]
pub(crate) fn cuda() -> Option<&'static Cuda> {
    static API: std::sync::OnceLock<Option<Cuda>> = std::sync::OnceLock::new();
    API.get_or_init(|| unsafe {
        use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
        let h = crate::dll_search::load_system("nvcuda.dll");
        if h.is_null() {
            return None;
        }
        macro_rules! f {
            ($n:literal) => {
                std::mem::transmute(GetProcAddress(h, concat!($n, "\0").as_ptr())?)
            };
        }
        let init: unsafe extern "system" fn(u32) -> i32 = f!("cuInit");
        if init(0) != 0 {
            return None;
        }
        // primary context の待ち方（寝て待つ）を先に決めておく: 文字起こし（whisper の CUDA）が先に既定の待ち方で使い始めると、
        // FFmpeg は primary context を開けない（待ち方が違うと断る）ので、タイルの共有の経路・タイルの書き出しが使えなくなる
        let set_flags: unsafe extern "system" fn(i32, u32) -> i32 = f!("cuDevicePrimaryCtxSetFlags_v2");
        let (count, get): (unsafe extern "system" fn(*mut i32) -> i32, unsafe extern "system" fn(*mut i32, i32) -> i32) = (f!("cuDeviceGetCount"), f!("cuDeviceGet"));
        let mut n = 0;
        if count(&mut n) == 0 {
            for i in 0..n {
                let mut d = 0;
                if get(&mut d, i) == 0 {
                    set_flags(d, CU_CTX_SCHED_BLOCKING_SYNC);
                }
            }
        }
        Some(Cuda {
            device_get_count: f!("cuDeviceGetCount"),
            device_get: f!("cuDeviceGet"),
            device_get_luid: f!("cuDeviceGetLuid"),
            primary_retain: f!("cuDevicePrimaryCtxRetain"),
            ctx_push: f!("cuCtxPushCurrent_v2"),
            ctx_pop: f!("cuCtxPopCurrent_v2"),
            import: f!("cuImportExternalMemory"),
            destroy_ext: f!("cuDestroyExternalMemory"),
            get_mip: f!("cuExternalMemoryGetMappedMipmappedArray"),
            mip_level: f!("cuMipmappedArrayGetLevel"),
            mip_destroy: f!("cuMipmappedArrayDestroy"),
            memcpy2d: f!("cuMemcpy2DAsync_v2"),
            stream_sync: f!("cuStreamSynchronize"),
            host_alloc: f!("cuMemAllocHost_v2"),
            host_free: f!("cuMemFreeHost"),
            error_string: f!("cuGetErrorString"),
        })
    })
    .as_ref()
}

#[cfg(not(windows))]
pub(crate) fn cuda() -> Option<&'static Cuda> {
    None
}

pub(crate) fn cu_err(c: &Cuda, what: &str, r: i32) -> MediaError {
    let mut s: *const std::ffi::c_char = std::ptr::null();
    // SAFETY: CUDA が持つ静的な文字列を読む
    let msg = unsafe {
        if (c.error_string)(r, &mut s) == 0 && !s.is_null() { std::ffi::CStr::from_ptr(s).to_string_lossy().into_owned() } else { String::new() }
    };
    MediaError::Other(tf!("{what} に失敗しました (CUDA {r} {msg})"))
}

/// CUDA をほかの部品（文字起こし）が使い始める前に呼ぶ（primary context の待ち方を決める。`cuda`）
pub fn prepare_cuda() {
    cuda();
}

/// LUID（DXGI）の GPU の、CUDA の装置の番号（CUDA がない・見つからなければ None）
pub fn cuda_device_for_luid(luid: [u8; 8]) -> Option<i32> {
    let c = cuda()?;
    let mut n = 0;
    // SAFETY: CUDA の問い合わせ
    unsafe {
        if (c.device_get_count)(&mut n) != 0 {
            return None;
        }
        for i in 0..n {
            let mut d = 0;
            if (c.device_get)(&mut d, i) != 0 {
                continue;
            }
            let mut l = [0u8; 8];
            let mut mask = 0u32;
            if (c.device_get_luid)(l.as_mut_ptr(), &mut mask, d) == 0 && l == luid {
                return Some(i);
            }
        }
    }
    None
}

/// CUDA の装置の数（CUDA がなければ 0）
pub fn cuda_device_count() -> usize {
    let Some(c) = cuda() else { return 0 };
    let mut n = 0;
    // SAFETY: CUDA の問い合わせ
    if unsafe { (c.device_get_count)(&mut n) } != 0 {
        return 0;
    }
    n.max(0) as usize
}

/// FFmpeg の CUDA の装置 `dev` の context（CUDA でなければ null）
///
/// # Safety
/// `dev` は、生きている `AVHWDeviceContext` の参照
pub(crate) unsafe fn device_context(dev: *const ffi::AVBufferRef) -> Ptr {
    // SAFETY: 呼ぶ側の約束どおり
    unsafe {
        let d = &*((*dev).data as *const ffi::AVHWDeviceContext);
        if d.type_ != ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA || d.hwctx.is_null() {
            return std::ptr::null_mut();
        }
        (*(d.hwctx as *const ffi::AVCUDADeviceContext)).cuda_ctx as Ptr
    }
}

/// CUDA の装置 `index` の primary context
pub(crate) fn primary_context(c: &Cuda, index: i32) -> Result<Ptr> {
    static CTX: Mutex<Vec<(i32, usize)>> = Mutex::new(Vec::new());
    let mut v = CTX.lock().unwrap();
    if let Some(&(_, p)) = v.iter().find(|(i, _)| *i == index) {
        return Ok(p as Ptr);
    }
    let mut d = 0;
    let mut ctx: Ptr = std::ptr::null_mut();
    // SAFETY: primary context を 1 つ持ち続ける（プロセスの終わりまで放さない）
    unsafe {
        let r = (c.device_get)(&mut d, index);
        if r != 0 {
            return Err(cu_err(c, "cuDeviceGet", r));
        }
        let r = (c.primary_retain)(&mut ctx, d);
        if r != 0 {
            return Err(cu_err(c, "cuDevicePrimaryCtxRetain", r));
        }
    }
    v.push((index, ctx as usize));
    Ok(ctx)
}

/// `ctx` を今のスレッドの context にしている間に `f` を呼ぶ
pub(crate) fn with_context<T>(c: &Cuda, ctx: Ptr, f: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: push と pop を対にする
    let r = unsafe { (c.ctx_push)(ctx) };
    if r != 0 {
        return Err(cu_err(c, "cuCtxPushCurrent", r));
    }
    let out = f();
    let mut prev: Ptr = std::ptr::null_mut();
    unsafe { (c.ctx_pop)(&mut prev) };
    out
}

/// 共有の画像を CUDA に取り込んだもの（画像の `import_slot` に置き、画像と一緒に捨てる）
struct Imported {
    ctx: usize,
    ext: [usize; 2],
    mip: [usize; 2],
    arr: [usize; 2],
}

impl Drop for Imported {
    fn drop(&mut self) {
        let Some(c) = cuda() else { return };
        let _ = with_context(c, self.ctx as Ptr, || {
            // SAFETY: 取り込んだときに作ったものを逆の順に捨てる
            unsafe {
                for i in 0..2 {
                    if self.mip[i] != 0 {
                        (c.mip_destroy)(self.mip[i] as Ptr);
                    }
                    if self.ext[i] != 0 {
                        (c.destroy_ext)(self.ext[i] as Ptr);
                    }
                }
            }
            Ok(())
        });
    }
}

/// 共有の画像を CUDA の context `ctx` に取り込む（取り込み済みならそれを使う）。面ごとの CUarray を返す
pub(crate) fn import(c: &Cuda, img: &dyn SharedImage, ctx: Ptr) -> Result<[usize; 2]> {
    let mut slot = img.import_slot().lock().unwrap();
    if let Some(im) = slot.as_ref().and_then(|b| b.downcast_ref::<Imported>()) {
        if im.ctx == ctx as usize {
            return Ok(im.arr);
        }
    }
    *slot = None;
    let deep = img.deep();
    let array_flags = if img.render_target() { CUDA_ARRAY3D_COLOR_ATTACHMENT } else { 0 };
    let mut im = Imported { ctx: ctx as usize, ext: [0; 2], mip: [0; 2], arr: [0; 2] };
    with_context(c, ctx, || {
        for (i, p) in img.planes().iter().enumerate() {
            let hd = ExtMemHandleDesc { ty: CU_EXTERNAL_MEMORY_HANDLE_TYPE_D3D12_RESOURCE, _pad: 0, handle: p.handle as *mut c_void, name: std::ptr::null(), size: p.alloc_size, flags: CUDA_EXTERNAL_MEMORY_DEDICATED, reserved: [0; 16] };
            let mut ext: Ptr = std::ptr::null_mut();
            // SAFETY: 合成器が作った共有のリソースの NT ハンドル（画像が生きている間は有効）を取り込む
            let r = unsafe { (c.import)(&mut ext, &hd) };
            if r != 0 {
                return Err(cu_err(c, "cuImportExternalMemory", r));
            }
            im.ext[i] = ext as usize;
            let md = ExtMemMipDesc {
                offset: 0,
                desc: Array3dDesc { width: p.width as usize, height: p.height as usize, depth: 0, format: if deep { CU_AD_FORMAT_UNSIGNED_INT16 } else { CU_AD_FORMAT_UNSIGNED_INT8 }, channels: if i == 0 { 1 } else { 2 }, flags: array_flags },
                levels: 1,
                reserved: [0; 16],
            };
            let mut mip: Ptr = std::ptr::null_mut();
            let r = unsafe { (c.get_mip)(&mut mip, ext, &md) };
            if r != 0 {
                return Err(cu_err(c, "cuExternalMemoryGetMappedMipmappedArray", r));
            }
            im.mip[i] = mip as usize;
            let mut arr: Ptr = std::ptr::null_mut();
            let r = unsafe { (c.mip_level)(&mut arr, mip, 0) };
            if r != 0 {
                return Err(cu_err(c, "cuMipmappedArrayGetLevel", r));
            }
            im.arr[i] = arr as usize;
        }
        Ok(())
    })?;
    let arr = im.arr;
    *slot = Some(Box::new(im));
    Ok(arr)
}

// ---------------------------------------------------------------------------
// タイルを共有の画像に組む
// ---------------------------------------------------------------------------

/// タイルのデコーダーを、共有の経路で開くための指定（`TileSet` が持つ）
#[derive(Clone)]
pub struct Share {
    pub sink: Arc<dyn SharedSink>,
    /// 共有する GPU の CUDA の装置の番号
    pub device: i32,
}

impl Share {
    /// 合成器の置き場から作る（CUDA がない・その GPU が CUDA の装置にない・使わない設定なら None）
    pub fn new(sink: Arc<dyn SharedSink>) -> Option<Share> {
        if !enabled() {
            return None;
        }
        let device = cuda_device_for_luid(sink.luid())?;
        Some(Share { sink, device })
    }
}

/// 組むタイル 1 枚: GPU の上のフレームか、CPU で読んだフレーム（4:2:0 の 8 / 10 ビット、余白なし）
#[derive(Clone, Copy)]
pub(crate) enum TileSrc<'a> {
    Gpu(&'a CudaFrame),
    Host(&'a RgbaFrame),
}

impl<'a> TileSrc<'a> {
    /// 組める形のフレームなら（CPU のフレームは 4:2:0 だけ）
    pub fn of(f: &'a RgbaFrame) -> Option<TileSrc<'a>> {
        match &f.gpu {
            Some(GpuFrame::Cuda(c)) => Some(TileSrc::Gpu(c)),
            Some(GpuFrame::Shared(_)) => None,
            None => (matches!(f.format, OutFormat::Yuv420p | OutFormat::Yuv420p10) && f.data.len() == f.format.frame_bytes(f.width, f.height)).then_some(TileSrc::Host(f)),
        }
    }

    fn size(&self) -> (u32, u32) {
        match self {
            TileSrc::Gpu(c) => (c.width(), c.height()),
            TileSrc::Host(f) => (f.width, f.height),
        }
    }

    fn deep(&self) -> bool {
        match self {
            TileSrc::Gpu(c) => c.deep(),
            TileSrc::Host(f) => f.format.is_deep(),
        }
    }
}

/// CPU で読んだタイルを GPU へ送るときの、固定したメモリ（CUDA が直接読める）。2 枚分を交互に使い、詰めるのと送るのを重ねる
#[derive(Default)]
pub(crate) struct Staging {
    ctx: usize,
    ptr: usize,
    len: usize,
}

impl Staging {
    /// `len` バイト以上のメモリ（今の context は `ctx`）。取れなければエラー
    pub(crate) fn get(&mut self, c: &Cuda, ctx: Ptr, len: usize) -> Result<&mut [u8]> {
        if self.len < len || self.ctx != ctx as usize {
            self.free();
            let mut p: Ptr = std::ptr::null_mut();
            // SAFETY: 今の context で確保する。`free` で放す
            let r = unsafe { (c.host_alloc)(&mut p, len) };
            if r != 0 || p.is_null() {
                return Err(cu_err(c, "cuMemAllocHost", r));
            }
            (self.ctx, self.ptr, self.len) = (ctx as usize, p as usize, len);
            // SAFETY: 確保した範囲。参照にする前に中身を決める
            unsafe { std::ptr::write_bytes(p as *mut u8, 0, len) };
        }
        // SAFETY: 確保した範囲。この構造体だけが持つ
        Ok(unsafe { std::slice::from_raw_parts_mut(self.ptr as *mut u8, self.len) })
    }

    fn free(&mut self) {
        let (ctx, ptr) = (self.ctx, std::mem::take(&mut self.ptr));
        self.len = 0;
        if let (true, Some(c)) = (ptr != 0, cuda()) {
            let _ = with_context(c, ctx as Ptr, || {
                // SAFETY: `get` で確保したもの。送る命令は `stitch` の中で終わりまで待っている
                unsafe { (c.host_free)(ptr as Ptr) };
                Ok(())
            });
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        self.free();
    }
}

/// CPU の 4:2:0 のフレーム（Y・U・V の 3 面。10 ビットは 0〜1023）を、NV12 / P010（Y と、U・V を交互に並べた面。10 ビットは
/// 16 ビットの上位 10 ビット）にして `out` に詰める（余白なし）
fn to_semi_planar(f: &RgbaFrame, out: &mut [u8]) {
    let deep = f.format.is_deep();
    let (w, h) = (f.width as usize, f.height as usize);
    let row = w * if deep { 2 } else { 1 };
    let (y, c) = f.data.split_at(row * h);
    let (u, v) = c.split_at(c.len() / 2);
    let (out_y, out_c) = out[..row * (h + h / 2)].split_at_mut(row * h);
    fn lift(d: &mut [u8], s: &[u8]) {
        for (d, s) in d.chunks_exact_mut(2).zip(s.chunks_exact(2)) {
            d.copy_from_slice(&(u16::from_le_bytes([s[0], s[1]]) << 6).to_le_bytes());
        }
    }
    let luma = |d: &mut [u8], s: &[u8]| if deep { lift(d, s) } else { d.copy_from_slice(s) };
    let chroma = |d: &mut [u8], u: &[u8], v: &[u8]| {
        if deep {
            for ((d, u), v) in d.chunks_exact_mut(4).zip(u.chunks_exact(2)).zip(v.chunks_exact(2)) {
                d[..2].copy_from_slice(&(u16::from_le_bytes([u[0], u[1]]) << 6).to_le_bytes());
                d[2..].copy_from_slice(&(u16::from_le_bytes([v[0], v[1]]) << 6).to_le_bytes());
            }
        } else {
            for ((d, u), v) in d.chunks_exact_mut(2).zip(u).zip(v) {
                (d[0], d[1]) = (*u, *v);
            }
        }
    };
    // 小さいタイル（プレビュー）はこのスレッドだけで。大きいものは行の束に分ける
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    if out_y.len() < 4 << 20 || threads == 1 {
        luma(out_y, y);
        return chroma(out_c, u, v);
    }
    let rows = |n: usize| n.div_ceil(threads).max(1);
    let (ny, nc) = (rows(h) * row, rows(h / 2) * row);
    std::thread::scope(|s| {
        for (d, src) in out_y.chunks_mut(ny).zip(y.chunks(ny)) {
            s.spawn(move || luma(d, src));
        }
        for ((d, u), v) in out_c.chunks_mut(nc).zip(u.chunks(nc / 2)).zip(v.chunks(nc / 2)) {
            s.spawn(move || chroma(d, u, v));
        }
    });
}

/// タイルのフレーム（`layout.tiles` の順。CUDA のフレームか、CPU で読んだフレーム）を、共有の画像の担当の位置へ写す。写し終わってから
/// 返す。共有の画像が空いていない（合成がまだ読んでいる）ときは None
pub(crate) fn stitch(share: &Share, layout: &crate::tiles::TileLayout, frames: &[TileSrc], staging: &mut Staging) -> Result<Option<Arc<dyn SharedImage>>> {
    let c = cuda().ok_or_else(|| MediaError::Other(tr!("CUDA がありません").into()))?;
    let cols = layout.cols as usize;
    let rows = layout.rows as usize;
    if frames.len() != cols * rows {
        return Err(MediaError::Other(tr!("タイルの数が合いません").into()));
    }
    let deep = frames[0].deep();
    let at = |col: usize, row: usize| frames[row * cols + col];
    let col_w: Vec<u32> = (0..cols).map(|col| at(col, 0).size().0).collect();
    let row_h: Vec<u32> = (0..rows).map(|row| at(0, row).size().1).collect();
    for row in 0..rows {
        for col in 0..cols {
            let f = at(col, row);
            if f.size() != (col_w[col], row_h[row]) || f.deep() != deep {
                return Err(MediaError::Other(tf!("タイルの大きさか形式がそろっていません ({}x{})", f.size().0, f.size().1)));
            }
        }
    }
    let (w, h): (u32, u32) = (col_w.iter().sum(), row_h.iter().sum());
    // 4:2:0 の色差の位置がずれないように、タイルの縦横は偶数だけ
    if col_w.iter().chain(&row_h).any(|v| v % 2 != 0 || *v == 0) {
        return Err(MediaError::Other(tr!("タイルの大きさが偶数ではありません").into()));
    }
    if !enabled() {
        return Err(MediaError::Other(tr!("GPU の上で組む処理は使わない設定です").into()));
    }
    let ctx = primary_context(c, share.device).map_err(broken)?;
    if frames.iter().any(|f| matches!(f, TileSrc::Gpu(f) if f.context() != ctx)) {
        return Err(MediaError::Other(tr!("タイルが共有する GPU の context でデコードされていません").into()));
    }
    let Some(img) = share.sink.acquire(w, h, deep) else { return Ok(None) };
    // 写す先の範囲を確かめる（画像の大きさ・面の大きさが、組む大きさと同じであること）
    let pl = img.planes();
    if img.size() != (w, h) || img.deep() != deep || (pl[0].width, pl[0].height) != (w, h) || (pl[1].width, pl[1].height) != (w / 2, h / 2) {
        return Err(MediaError::Other(tf!("共有の画像の大きさが違います ({:?} / {w}x{h})", img.size())));
    }
    let arr = import(c, img.as_ref(), ctx).map_err(broken)?;
    let bpp = if deep { 2 } else { 1 };
    // 既定の stream（デコーダー・scale_cuda と同じ）の仕事が終わるまで待つ
    let sync = || match unsafe { (c.stream_sync)(std::ptr::null_mut()) } {
        0 => Ok(()),
        r => Err(cu_err(c, "cuStreamSynchronize", r)),
    };
    // CPU で読んだタイルを送るためのメモリ: いちばん大きいタイルの 1 枚分か、2 枚以上あれば 2 枚分（詰めるのと送るのを重ねる）
    let hosts = frames.iter().filter(|f| matches!(f, TileSrc::Host(_)));
    let slot = hosts.clone().map(|f| f.size().0 as usize * f.size().1 as usize * 3 / 2 * bpp).max().unwrap_or(0);
    let mut buf: &mut [u8] = &mut [];
    if slot > 0 {
        // 取れないだけなら GPU の状態は変わっていない（`broken` にしない。続けば `TileSet` がこの素材を CPU でつなぐ）
        buf = with_context(c, ctx, || staging.get(c, ctx, slot * hosts.count().min(2)))?;
    }
    let mut copy = || {
        let mut sent = 0usize;
        let mut y0 = 0usize;
        for row in 0..rows {
            let mut x0 = 0usize;
            for col in 0..cols {
                let f = at(col, row);
                let (tw, th) = (f.size().0 as usize, f.size().1 as usize);
                let mut host = 0usize;
                if let TileSrc::Host(h) = f {
                    // 2 つの場所を交互に使う。前にその場所から送ったものが終わってから書く
                    if sent >= 2 {
                        sync()?;
                    }
                    let b = &mut buf[slot * (sent % 2)..][..tw * th * 3 / 2 * bpp];
                    to_semi_planar(h, b);
                    host = b.as_ptr() as usize;
                    sent += 1;
                }
                // Y は (x, y)、UV（2 成分を交互に。横は半分の数 × 2 成分）は (x / 2, y / 2) の位置。どちらも横のバイト数は幅 × bpp
                for (pi, dy, rows_n) in [(0usize, y0, th), (1, y0 / 2, th / 2)] {
                    let (src_type, src_dev, src_host, src_pitch) = match f {
                        TileSrc::Gpu(f) => {
                            let (p, pitch) = f.plane(pi);
                            (CU_MEMORYTYPE_DEVICE, p, 0, pitch)
                        }
                        TileSrc::Host(_) => (CU_MEMORYTYPE_HOST, 0, host + if pi == 0 { 0 } else { tw * bpp * th }, tw * bpp),
                    };
                    let m = Memcpy2d {
                        src_type,
                        src_dev,
                        src_host,
                        src_pitch,
                        dst_x: x0 * bpp,
                        dst_y: dy,
                        dst_type: CU_MEMORYTYPE_ARRAY,
                        dst_array: arr[pi],
                        width: tw * bpp,
                        height: rows_n,
                        ..Default::default()
                    };
                    // SAFETY: 写し元はデコーダーのフレーム（参照を持っている）か固定したメモリ（写し終わるまで書き換えない）、
                    // 写し先は取り込んだ共有の画像。範囲は上で確かめた
                    let r = unsafe { (c.memcpy2d)(&m, std::ptr::null_mut()) };
                    if r != 0 {
                        return Err(cu_err(c, "cuMemcpy2DAsync", r));
                    }
                }
                x0 += tw;
            }
            y0 += row_h[row] as usize;
        }
        debug_assert_eq!(y0, h as usize);
        Ok(())
    };
    // 写し終わるまで待つ（失敗したときも。送っている途中のメモリを使い回さない）。そのあと合成器が読む
    with_context(c, ctx, || {
        let r = copy();
        sync().and(r)
    })
    .map_err(broken)?;
    STITCHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(Some(img))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_layouts_match_cuda() {
        // CUDA の構造体の大きさ（64 ビット）: CUDA_MEMCPY2D 128、CUDA_EXTERNAL_MEMORY_HANDLE_DESC 104、
        // CUDA_EXTERNAL_MEMORY_MIPMAPPED_ARRAY_DESC 120
        assert_eq!(std::mem::size_of::<Memcpy2d>(), 128);
        assert_eq!(std::mem::size_of::<ExtMemHandleDesc>(), 104);
        assert_eq!(std::mem::size_of::<ExtMemMipDesc>(), 120);
    }

    /// CPU のフレームを NV12 / P010 の並びに詰める（1 本のスレッドの小さいものと、行の束に分ける大きいもの）
    #[test]
    fn semi_planar_layout() {
        for (fmt, w, h) in [(OutFormat::Yuv420p, 6u32, 4u32), (OutFormat::Yuv420p10, 6, 4), (OutFormat::Yuv420p, 2050, 2054), (OutFormat::Yuv420p10, 1602, 1410)] {
            let deep = fmt.is_deep();
            let (wu, hu) = (w as usize, h as usize);
            let val = |i: usize| (i * 7 + i / 251) % if deep { 1024 } else { 256 };
            let n = wu * hu * 3 / 2;
            let data: Vec<u8> = if deep { (0..n).flat_map(|i| (val(i) as u16).to_le_bytes()).collect() } else { (0..n).map(|i| val(i) as u8).collect() };
            let f = RgbaFrame { pts_secs: 0.0, width: w, height: h, format: fmt, data, gpu: None };
            assert!(matches!(TileSrc::of(&f), Some(TileSrc::Host(_))));
            let mut out = vec![0u8; fmt.frame_bytes(w, h)];
            to_semi_planar(&f, &mut out);
            let at = |i: usize| if deep { u16::from_le_bytes([out[i * 2], out[i * 2 + 1]]) as usize } else { out[i] as usize };
            let k = if deep { 64 } else { 1 };
            let y = wu * hu;
            assert!((0..y).all(|i| at(i) == val(i) * k), "{fmt:?} Y");
            assert!((0..y / 4).all(|i| at(y + i * 2) == val(y + i) * k && at(y + i * 2 + 1) == val(y + y / 4 + i) * k), "{fmt:?} UV");
        }
    }
}

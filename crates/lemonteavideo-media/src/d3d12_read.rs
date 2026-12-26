//! DirectX 12（D3D12VA）で読んだフレームを、GPU の上で縮小して、CPU へ取り出す。
//!
//! 縮小は自前の計算シェーダー（`d3d12_scale.hlsl`）で行う。1.0.0 は FFmpeg の `scale_d3d12`（D3D12 のビデオプロセッサー = ドライバーの
//! 縮小）に任せていたが、RX 7900 XTX では、縮めた絵がたまに（400 枚に 1 枚ほど）帯の形に暗く・明るくなった。帯は出力を縦横 64 に割った
//! 境目に出て、別々のデコーダーで読んだ 2 本の素材で、同じ瞬間に位置までそろう。取り出し方を変えても減らず、CPU・Vulkan で読むと出ない
//! （2026-12-26 の結果）。中身の違う絵に同じ帯が出るので、デコードではなく、ドライバーの中の縮小の表が一瞬壊れるとみられる。
//! ほかにも、UHD 630 では縮めた絵がたまに空になり、NVIDIA では BT.2020 の印のある映像が全部 0 になった。どれもドライバーの縮小の中で起きている。
//!
//! 自前の縮小は、CPU（swscale）・CUDA と同じ Lanczos で、どの GPU でも同じ絵になる。8 ビットは NV12、10 ビットは P010 のまま縮めて取り出し、
//! 出力の形式への変換は CPU のフィルターで行う（`hw` の `process_d3d12`）。
//!
//! `LEMONTEAVIDEO_D3D12_READ=ffmpeg` で、1.0.0 と同じ読み方になる（比べるとき）

use crate::{MediaError, Result};
use ff::ffi;
use ff::format::Pixel;
use ff::frame::Video;
use ffmpeg_next as ff;
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{ManuallyDrop, forget, transmute_copy};
use std::sync::OnceLock;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;
use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// 読み方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// 自前で縮小して取り出す（既定）
    Own,
    /// FFmpeg の `scale_d3d12` と `hwdownload`（1.0.0 と同じ）
    Ffmpeg,
}

/// FFmpeg の `AVD3D12VAFrame` の形を確かめてある libavutil の版（FFmpeg n9.1）
const AVUTIL_MAJOR: u32 = 61;

thread_local! {
    /// このスレッドで開くデコーダーの読み方（`with_way`）
    static FORCED: Cell<Option<Way>> = const { Cell::new(None) };
}

/// `f` の間にこのスレッドで開くデコーダーの読み方を決める（比べるとき）
pub fn with_way<T>(w: Way, f: impl FnOnce() -> T) -> T {
    let prev = FORCED.replace(Some(w));
    let r = f();
    FORCED.set(prev);
    r
}

/// 使う読み方（環境変数がなければ `Own`。形を確かめていない FFmpeg では `Ffmpeg`）
pub fn way() -> Way {
    static WAY: OnceLock<Way> = OnceLock::new();
    if let Some(w) = FORCED.get() {
        return w;
    }
    *WAY.get_or_init(|| {
        // SAFETY: 版の番号を読むだけ
        let known = unsafe { ffi::avutil_version() } >> 16 == AVUTIL_MAJOR;
        if known && std::env::var("LEMONTEAVIDEO_D3D12_READ").map_or(true, |s| s.trim() != "ffmpeg") { Way::Own } else { Way::Ffmpeg }
    })
}

/// `AVD3D12VAFrame`（libavutil/hwcontext_d3d12va.h）
#[repr(C)]
struct RawFrame {
    texture: *mut c_void,
    subresource_index: i32,
    fence: *mut c_void,
    event: *mut c_void,
    fence_value: u64,
    flags: i32,
}

/// GPU の仕事を待つ時間の上限（ミリ秒）。GPU が止まったら、ここであきらめて CPU で開き直す
const WAIT_MS: u32 = 10_000;

fn err(what: &str, e: windows::core::Error) -> MediaError {
    MediaError::Other(format!("D3D12 {what}: {e}"))
}

fn odd(s: String) -> MediaError {
    MediaError::Other(s)
}

/// 待つためのイベントと、待ちきれなかったか（あとから合図が来るかもしれないので、閉じない）
struct Event(windows_sys::Win32::Foundation::HANDLE, Cell<bool>);

impl Drop for Event {
    fn drop(&mut self) {
        if !self.1.get() {
            // SAFETY: 自分で作ったハンドル
            unsafe { CloseHandle(self.0) };
        }
    }
}

// ---------------------------------------------------------------------------
// 縮小の重み
// ---------------------------------------------------------------------------

/// Lanczos の広さ（CPU の swscale・scale_cuda と同じ 3）
const LOBES: f64 = 3.0;

fn lanczos(x: f64) -> f64 {
    let sinc = |x: f64| if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
    if x.abs() < LOBES { sinc(x) * sinc(x / LOBES) } else { 0.0 }
}

/// `from` 画素を `to` 画素にする重みの表を `table` に足し、1 つの出力に足し合わせる数を返す。
/// 出力 1 つにつき、元の最初の番号（負にもなる）と、その数だけの重み（足すと 1）
fn weights(from: u32, to: u32, table: &mut Vec<u32>) -> u32 {
    let ratio = from as f64 / to as f64;
    // 縮めるときは、元の画素を飛ばさないように、その分だけ広げる
    let wide = ratio.max(1.0);
    let taps = (2.0 * LOBES * wide).ceil() as u32 + 1;
    let mut w = vec![0.0; taps as usize];
    for i in 0..to {
        let center = (i as f64 + 0.5) * ratio - 0.5;
        let first = (center - LOBES * wide).floor() as i32;
        for (k, w) in w.iter_mut().enumerate() {
            *w = lanczos((first as f64 + k as f64 - center) / wide);
        }
        let sum: f64 = w.iter().sum();
        table.push(first as u32);
        table.extend(w.iter().map(|w| ((w / sum) as f32).to_bits()));
    }
    taps
}

// ---------------------------------------------------------------------------
// シェーダー
// ---------------------------------------------------------------------------

/// 翻訳したシェーダー: 横、縦（`KIND` の 0〜3）
struct Code {
    across: Vec<u8>,
    down: [Vec<u8>; 4],
}

/// シェーダーを翻訳する（このプロセスで 1 度だけ）。Windows に入っている翻訳のプログラム（d3dcompiler_47.dll）を使う
fn code() -> Result<&'static Code> {
    static CODE: OnceLock<std::result::Result<Code, String>> = OnceLock::new();
    CODE.get_or_init(|| Ok(Code { across: compile(c"across", None)?, down: [compile(c"down", Some(c"0"))?, compile(c"down", Some(c"1"))?, compile(c"down", Some(c"2"))?, compile(c"down", Some(c"3"))?] }))
        .as_ref()
        .map_err(|e| odd(format!("D3D12 の縮小の準備: {e}")))
}

fn compile(entry: &std::ffi::CStr, kind: Option<&std::ffi::CStr>) -> std::result::Result<Vec<u8>, String> {
    use std::ffi::c_char;
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    /// `D3D_SHADER_MACRO`
    #[repr(C)]
    struct Macro(*const c_char, *const c_char);
    type Compile = unsafe extern "system" fn(*const c_void, usize, *const c_char, *const Macro, *const c_void, *const c_char, *const c_char, u32, u32, *mut Option<ID3DBlob>, *mut Option<ID3DBlob>) -> windows::core::HRESULT;
    const OPTIMIZATION_LEVEL3: u32 = 1 << 15;
    const SOURCE: &str = include_str!("d3d12_scale.hlsl");
    // SAFETY: d3dcompiler_47.dll の決まった形の関数。渡すものは呼んでいる間生きていて、返った塊は写してから解放する
    unsafe {
        let dll = crate::dll_search::load_system("d3dcompiler_47.dll");
        if dll.is_null() {
            return Err("d3dcompiler_47.dll がありません".into());
        }
        let f = GetProcAddress(dll, c"D3DCompile".as_ptr() as *const u8).ok_or("D3DCompile がありません")?;
        let f: Compile = std::mem::transmute(f);
        let macros = [Macro(if kind.is_some() { c"KIND".as_ptr() } else { std::ptr::null() }, kind.map_or(std::ptr::null(), |k| k.as_ptr())), Macro(std::ptr::null(), std::ptr::null())];
        let (mut code, mut message): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        let r = f(SOURCE.as_ptr().cast(), SOURCE.len(), c"d3d12_scale.hlsl".as_ptr(), macros.as_ptr(), std::ptr::null(), entry.as_ptr(), c"cs_5_0".as_ptr(), OPTIMIZATION_LEVEL3, 0, &mut code, &mut message);
        let bytes = |b: &ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec();
        match code {
            Some(c) if r.is_ok() => Ok(bytes(&c)),
            _ => Err(message.map_or_else(|| r.message(), |m| String::from_utf8_lossy(&bytes(&m)).into_owned())),
        }
    }
}

// ---------------------------------------------------------------------------
// GPU の部品
// ---------------------------------------------------------------------------

/// 命令を積む間だけの、参照の数を変えない借り物
fn lend(r: &ID3D12Resource) -> ManuallyDrop<Option<ID3D12Resource>> {
    // SAFETY: 同じ大きさのポインター 1 つ。`ManuallyDrop` なので解放しない
    unsafe { transmute_copy(r) }
}

fn turn(r: &ID3D12Resource, sub: u32, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER { pResource: lend(r), Subresource: sub, StateBefore: from, StateAfter: to }) },
    }
}

/// 置き場（バッファー）か、縮小の途中の絵（`format` があれば）を作る
fn make(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, size: (u64, u32), format: Option<DXGI_FORMAT>, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: if format.is_some() { D3D12_RESOURCE_DIMENSION_TEXTURE2D } else { D3D12_RESOURCE_DIMENSION_BUFFER },
        Width: size.0,
        Height: size.1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format.unwrap_or(DXGI_FORMAT_UNKNOWN),
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: if format.is_some() { D3D12_TEXTURE_LAYOUT_UNKNOWN } else { D3D12_TEXTURE_LAYOUT_ROW_MAJOR },
        Flags: if heap == D3D12_HEAP_TYPE_DEFAULT { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let mut r: Option<ID3D12Resource> = None;
    // SAFETY: 自分の装置に作るだけ
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r) }.map_err(|e| err("CreateCommittedResource", e))?;
    r.ok_or_else(|| odd("D3D12 の置き場を作れません".into()))
}

/// 1 つの方向の縮小: 表の中の位置（バイト）・足し合わせる数・元の最後の番号
#[derive(Clone, Copy)]
struct Axis {
    table: u32,
    taps: u32,
    last: u32,
}

/// 1 つの面（明るさ・色差）の縮小
struct Plane {
    /// 横だけ縮めた絵
    narrowed: ID3D12Resource,
    x: Axis,
    y: Axis,
    /// 横だけ縮めた絵の大きさ
    size: (u32, u32),
    /// できる絵の、置き場の中の位置・1 行のバイト数（4 の倍数）・行の数・絵の 1 行のバイト数
    at: u32,
    pitch: u32,
    rows: u32,
    bytes: u32,
}

/// 大きさごとに作るもの
struct Plan {
    from: (u32, u32),
    to: (u32, u32),
    planes: [Plane; 2],
    weights: ID3D12Resource,
    /// 重みを GPU に送る前の置き場（最初の 1 枚のときだけ）
    upload: Option<ID3D12Resource>,
    /// できた絵の置き場: GPU の上・CPU から読めるもの
    result: ID3D12Resource,
    back: ID3D12Resource,
    size: u64,
}

/// 1 回の計算に渡す数（`Job`）
#[repr(C)]
struct Job {
    size: [u32; 2],
    table: u32,
    taps: u32,
    last: u32,
    at: u32,
    pitch: u32,
}

const PIXEL: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const COMMON: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COMMON;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

/// デコーダーと同じ装置の上の、縮小と取り出しの道具（素材 1 本ごと）
pub struct Reader {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    alloc: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    value: u64,
    event: Event,
    root: ID3D12RootSignature,
    across: ID3D12PipelineState,
    /// 縦（明るさ・色差）
    down: [ID3D12PipelineState; 2],
    /// 見せ方の一覧: 面ごとに、元の絵・横だけ縮めた絵（書く）・横だけ縮めた絵（読む）
    views: ID3D12DescriptorHeap,
    step: u32,
    /// 10 ビット（P010）か
    deep: bool,
    plan: Option<Plan>,
}

/// フレームの中の D3D12 の情報
fn raw(f: &Video) -> Result<&RawFrame> {
    // SAFETY: 形式が D3D12 のフレームの data[0] は `AVD3D12VAFrame`（版は `way` で確かめてある）。フレームが生きている間だけ借りる
    unsafe {
        let p = f.as_ptr();
        if (*p).format != ffi::AVPixelFormat::AV_PIX_FMT_D3D12 as i32 || (*p).data[0].is_null() {
            return Err(odd("D3D12 のフレームではありません".into()));
        }
        let r = &*((*p).data[0] as *const RawFrame);
        if r.texture.is_null() || r.fence.is_null() {
            return Err(odd("D3D12 のフレームの中身がありません".into()));
        }
        Ok(r)
    }
}

/// フレームのテクスチャ（フレームが生きている間だけ借りる）
fn texture(r: &RawFrame) -> &ID3D12Resource {
    // SAFETY: null でないことは `raw` で確かめてある
    unsafe { ID3D12Resource::from_raw_borrowed(&r.texture) }.expect("null でない")
}

/// 10 ビット（P010）か。扱えない形式ならエラー
fn is_deep(d: &D3D12_RESOURCE_DESC) -> Result<bool> {
    match d.Format {
        DXGI_FORMAT_NV12 => Ok(false),
        DXGI_FORMAT_P010 => Ok(true),
        f => Err(odd(format!("D3D12 の取り出せない形式です ({})", f.0))),
    }
}

impl Reader {
    /// フレーム `f` のある装置に作る
    pub fn new(f: &Video) -> Result<Reader> {
        let r = raw(f)?;
        let code = code()?;
        const KIND: D3D12_COMMAND_LIST_TYPE = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: フレームのテクスチャから装置を取り出し（参照を 1 つ持つ）、その装置に自分用のものを作る
        unsafe {
            let deep = is_deep(&texture(r).GetDesc())?;
            let mut device: Option<ID3D12Device> = None;
            texture(r).GetDevice(&mut device).map_err(|e| err("GetDevice", e))?;
            let device = device.ok_or_else(|| odd("D3D12 の装置がありません".into()))?;
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: KIND, ..Default::default() }).map_err(|e| err("CreateCommandQueue", e))?;
            let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(KIND).map_err(|e| err("CreateCommandAllocator", e))?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, KIND, &alloc, None::<&ID3D12PipelineState>).map_err(|e| err("CreateCommandList", e))?;
            list.Close().map_err(|e| err("Close", e))?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(|e| err("CreateFence", e))?;
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            if event.is_null() {
                return Err(odd("CreateEvent に失敗しました".into()));
            }
            let event = Event(event, Cell::new(false));
            let root: ID3D12RootSignature = device.CreateRootSignature(0, &code.across).map_err(|e| err("CreateRootSignature", e))?;
            let pipe = |c: &[u8]| -> Result<ID3D12PipelineState> {
                let d = D3D12_COMPUTE_PIPELINE_STATE_DESC { pRootSignature: transmute_copy(&root), CS: D3D12_SHADER_BYTECODE { pShaderBytecode: c.as_ptr().cast(), BytecodeLength: c.len() }, ..Default::default() };
                device.CreateComputePipelineState(&d).map_err(|e| err("CreateComputePipelineState", e))
            };
            let k = 2 * deep as usize;
            let (across, down) = (pipe(&code.across)?, [pipe(&code.down[k])?, pipe(&code.down[k + 1])?]);
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 6, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0 })
                .map_err(|e| err("CreateDescriptorHeap", e))?;
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            Ok(Reader { device, queue, alloc, list, fence, value: 0, event, root, across, down, views, step, deep, plan: None })
        }
    }

    /// `fence` が `value` になるまで CPU で待つ
    fn wait(&self, fence: &ID3D12Fence, value: u64) -> Result<()> {
        // SAFETY: 生きているフェンスとイベント
        unsafe {
            if fence.GetCompletedValue() < value {
                fence.SetEventOnCompletion(value, HANDLE(self.event.0)).map_err(|e| err("SetEventOnCompletion", e))?;
                if WaitForSingleObject(self.event.0, WAIT_MS) != WAIT_OBJECT_0 {
                    self.event.1.set(true);
                    return Err(odd(tr!("GPU から応答がありません (DirectX 12)").into()));
                }
            }
            // 装置が失われると、フェンスは最大の値になる
            self.device.GetDeviceRemovedReason().map_err(|e| err("GetDeviceRemovedReason", e))
        }
    }

    /// `from` の大きさの絵を `to` の大きさにするものを用意する
    fn prepare(&mut self, from: (u32, u32), to: (u32, u32)) -> Result<()> {
        if self.plan.as_ref().is_some_and(|p| (p.from, p.to) == (from, to)) {
            return Ok(());
        }
        self.plan = None;
        let px = 1 + self.deep as u32;
        let mut table = Vec::new();
        let mut axis = |a: u32, b: u32| {
            let at = table.len() as u32 * 4;
            Axis { table: at, taps: weights(a, b, &mut table), last: a - 1 }
        };
        let mut size = 0;
        let mut plane = |p: usize| -> Result<Plane> {
            let ((iw, ih), (ow, oh)) = ((from.0 >> p, from.1 >> p), (to.0 >> p, to.1 >> p));
            let format = [DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16G16_FLOAT][p];
            let bytes = (ow * px) << p;
            let o = Plane { narrowed: make(&self.device, D3D12_HEAP_TYPE_DEFAULT, (ow as u64, ih), Some(format), WRITE)?, x: axis(iw, ow), y: axis(ih, oh), size: (ow, ih), at: size, pitch: bytes.next_multiple_of(4), rows: oh, bytes };
            size += o.pitch * o.rows;
            Ok(o)
        };
        let planes = [plane(0)?, plane(1)?];
        let size = size as u64;
        let bytes = table.len() * 4;
        let upload = make(&self.device, D3D12_HEAP_TYPE_UPLOAD, (bytes as u64, 1), None, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        // SAFETY: 作ったばかりの、`bytes` バイトの置き場に写す
        unsafe {
            let mut at: *mut c_void = std::ptr::null_mut();
            upload.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut at)).map_err(|e| err("Map", e))?;
            std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), at.cast::<u8>(), bytes);
            upload.Unmap(0, None);
        }
        self.plan = Some(Plan {
            from,
            to,
            planes,
            weights: make(&self.device, D3D12_HEAP_TYPE_DEFAULT, (bytes as u64, 1), None, COMMON)?,
            upload: Some(upload),
            result: make(&self.device, D3D12_HEAP_TYPE_DEFAULT, (size, 1), None, COMMON)?,
            back: make(&self.device, D3D12_HEAP_TYPE_READBACK, (size, 1), None, D3D12_RESOURCE_STATE_COPY_DEST)?,
            size,
        });
        Ok(())
    }

    /// フレーム `f` を `w` x `h`（どちらも偶数）にして、NV12 / P010 の `out` に入れる（`out` の形式と大きさが違えば作り直す）
    pub fn take(&mut self, f: &Video, w: u32, h: u32, out: &mut Video) -> Result<()> {
        let r = raw(f)?;
        let tex = texture(r);
        // SAFETY: 生きているテクスチャの形を読むだけ
        let d = unsafe { tex.GetDesc() };
        let from = (f.width(), f.height());
        // テクスチャの右・下に余りがあっても、見せる所だけ
        if is_deep(&d)? != self.deep || from.0 % 2 + from.1 % 2 + w % 2 + h % 2 != 0 || from.0 as u64 > d.Width || from.1 > d.Height || d.Flags.contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) {
            return Err(odd(format!("D3D12 のフレームを縮小できません ({}x{} → {w}x{h}、{}x{}、{:?})", from.0, from.1, d.Width, d.Height, d.Flags)));
        }
        self.prepare(from, (w, h))?;
        // デコードが終わるまで待つ
        // SAFETY: フレームが持っているフェンスを借りる
        let fence = unsafe { ID3D12Fence::from_raw_borrowed(&r.fence) }.expect("null でないことは確かめた");
        self.wait(fence, r.fence_value)?;
        // SAFETY: 命令を出して終わるまで待つ間、`f`（テクスチャ）も `self` も生きている。待てなかったときは、GPU がまだ使っているかも
        // しれないものを解放しない（`leak`）
        unsafe {
            self.record(tex, r.subresource_index as u32, &d)?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().map_err(|e| err("cast", e))?)]);
            self.value += 1;
            let done = self.queue.Signal(&self.fence, self.value).map_err(|e| err("Signal", e)).and_then(|()| self.wait(&self.fence, self.value));
            if let Err(e) = done {
                self.leak(tex);
                return Err(e);
            }
        }
        let pixel = if self.deep { Pixel::P010LE } else { Pixel::NV12 };
        // SAFETY: 生きているフレームを調べるだけ
        if out.format() != pixel || (out.width(), out.height()) != (w, h) || unsafe { ffi::av_frame_is_writable(out.as_mut_ptr()) } <= 0 {
            *out = Video::new(pixel, w, h);
        }
        let plan = self.plan.as_mut().expect("用意した");
        plan.upload = None;
        // SAFETY: GPU が書き終えた `size` バイトを読む
        unsafe {
            let mut at: *mut c_void = std::ptr::null_mut();
            plan.back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: plan.size as usize }), Some(&mut at)).map_err(|e| err("Map", e))?;
            let data = std::slice::from_raw_parts(at as *const u8, plan.size as usize);
            for (i, p) in plan.planes.iter().enumerate() {
                let stride = out.stride(i);
                for (d, s) in out.data_mut(i).chunks_mut(stride).zip(data[p.at as usize..].chunks(p.pitch as usize)).take(p.rows as usize) {
                    d[..p.bytes as usize].copy_from_slice(&s[..p.bytes as usize]);
                }
            }
            plan.back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
        Ok(())
    }

    /// 命令を積む: 重みを送る（最初だけ） → 面ごとに横・縦の縮小 → CPU から読める置き場へ写す。`slice`: テクスチャの配列の中の番号
    ///
    /// # Safety
    /// 前の命令が終わっていること
    unsafe fn record(&self, tex: &ID3D12Resource, slice: u32, d: &D3D12_RESOURCE_DESC) -> Result<()> {
        let plan = self.plan.as_ref().expect("用意した");
        let l = &self.list;
        let own = [DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16G16_FLOAT];
        let source = if self.deep { [DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM] } else { [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM] };
        const PLAIN: u32 = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        // 配列の中のほかの絵は、デコーダーが参照として使っているかもしれないので、この絵の 2 面だけ
        let sub = |p: u32| slice + p * d.DepthOrArraySize as u32 * d.MipLevels as u32;
        // SAFETY: 自分の装置の、生きているものだけを使う。前の命令は終わっている（呼ぶ側の約束）
        unsafe {
            let (cpu, gpu) = (self.views.GetCPUDescriptorHandleForHeapStart(), self.views.GetGPUDescriptorHandleForHeapStart());
            let place = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + i * self.step as usize };
            let look = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + i as u64 * self.step as u64 };
            for (p, plane) in plan.planes.iter().enumerate() {
                let array = D3D12_TEX2D_ARRAY_SRV { MostDetailedMip: 0, MipLevels: 1, FirstArraySlice: slice, ArraySize: 1, PlaneSlice: p as u32, ResourceMinLODClamp: 0.0 };
                let v = D3D12_SHADER_RESOURCE_VIEW_DESC { Format: source[p], ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY, Shader4ComponentMapping: PLAIN, Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2DArray: array } };
                self.device.CreateShaderResourceView(tex, Some(&v), place(p * 3));
                let v = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: own[p], ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
                self.device.CreateUnorderedAccessView(&plane.narrowed, None::<&ID3D12Resource>, Some(&v), place(p * 3 + 1));
                let one = D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() };
                let v = D3D12_SHADER_RESOURCE_VIEW_DESC { Format: own[p], ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D, Shader4ComponentMapping: PLAIN, Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: one } };
                self.device.CreateShaderResourceView(&plane.narrowed, Some(&v), place(p * 3 + 2));
            }
            self.alloc.Reset().map_err(|e| err("Allocator.Reset", e))?;
            l.Reset(&self.alloc, None::<&ID3D12PipelineState>).map_err(|e| err("List.Reset", e))?;
            if let Some(u) = &plan.upload {
                l.CopyResource(&plan.weights, u);
                l.ResourceBarrier(&[turn(&plan.weights, 0, D3D12_RESOURCE_STATE_COPY_DEST, PIXEL)]);
            }
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetComputeRootShaderResourceView(2, plan.weights.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(4, plan.result.GetGPUVirtualAddress());
            let run = |size: [u32; 2], a: Axis, at: u32, pitch: u32| {
                let j = Job { size, table: a.table, taps: a.taps, last: a.last, at, pitch };
                l.SetComputeRoot32BitConstants(0, (size_of::<Job>() / 4) as u32, (&raw const j).cast(), 0);
                l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
            };
            l.ResourceBarrier(&[turn(tex, sub(0), COMMON, PIXEL), turn(tex, sub(1), COMMON, PIXEL)]);
            l.SetPipelineState(&self.across);
            for (p, plane) in plan.planes.iter().enumerate() {
                l.SetComputeRootDescriptorTable(1, look(p * 3));
                l.SetComputeRootDescriptorTable(3, look(p * 3 + 1));
                run([plane.size.0, plane.size.1], plane.x, 0, 0);
            }
            let [a, b] = &plan.planes;
            l.ResourceBarrier(&[turn(tex, sub(0), PIXEL, COMMON), turn(tex, sub(1), PIXEL, COMMON), turn(&a.narrowed, 0, WRITE, PIXEL), turn(&b.narrowed, 0, WRITE, PIXEL)]);
            for (p, plane) in plan.planes.iter().enumerate() {
                l.SetPipelineState(&self.down[p]);
                l.SetComputeRootDescriptorTable(1, look(p * 3 + 2));
                run([plane.pitch / 4, plane.rows], plane.y, plane.at, plane.pitch);
            }
            l.ResourceBarrier(&[turn(&plan.result, 0, WRITE, D3D12_RESOURCE_STATE_COPY_SOURCE), turn(&a.narrowed, 0, PIXEL, WRITE), turn(&b.narrowed, 0, PIXEL, WRITE)]);
            l.CopyResource(&plan.back, &plan.result);
            l.Close().map_err(|e| err("Close", e))
        }
    }

    /// 待てなかった仕事が使っているかもしれないものを、解放されないようにする（GPU が止まったときだけ）
    fn leak(&mut self, tex: &ID3D12Resource) {
        forget((tex.clone(), self.queue.clone(), self.alloc.clone(), self.list.clone(), self.fence.clone()));
        forget((self.root.clone(), self.across.clone(), self.down.clone(), self.views.clone(), self.plan.take()));
    }
}

/// NV12 / P010 の絵が空（何も書かれていない。全体の 64 か所で、色差が 0）か。本物の映像では、色差が全部 0 にはならない
pub fn is_empty(f: &Video) -> bool {
    let b = if f.format() == Pixel::P010LE { 4 } else { 2 };
    let (w, h, s) = (f.width() as usize / 2, f.height() as usize / 2, f.stride(1));
    let c = f.data(1);
    w > 0 && h > 0 && (0..64).all(|i| c[(2 * (i / 8) + 1) * h / 16 * s + (2 * (i % 8) + 1) * w / 16 * b..][..b].iter().all(|v| *v == 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 重みは、足すと 1・左右対称・同じ大きさなら元の画素そのまま。元の範囲の前後にはみ出すのは、広さの分だけ
    #[test]
    fn weights_are_fair() {
        for (from, to) in [(7680, 3840), (7680, 1280), (4320, 2160), (3840, 3840), (1280, 426), (640, 1280), (7680, 160), (2, 2), (2, 1920)] {
            let mut t = Vec::new();
            let taps = weights(from, to, &mut t) as usize;
            assert_eq!(t.len(), to as usize * (taps + 1));
            let wide = (from as f64 / to as f64).max(1.0) * LOBES;
            let row = |i: usize| (t[i * (taps + 1)] as i32, t[i * (taps + 1) + 1..][..taps].iter().map(|w| f32::from_bits(*w)).collect::<Vec<_>>());
            for i in 0..to as usize {
                let (first, w) = row(i);
                assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5, "{from} → {to} の {i}");
                assert!(first as f64 >= -wide - 1.0 && first as f64 + taps as f64 <= from as f64 + wide + 2.0, "{from} → {to} の {i}: {first}");
                // 重みの中心は、出力の画素の中心にある
                let center: f64 = w.iter().enumerate().map(|(k, w)| (first as f64 + k as f64) * *w as f64).sum();
                assert!((center - ((i as f64 + 0.5) * from as f64 / to as f64 - 0.5)).abs() < 0.02 * wide, "{from} → {to} の {i}: {center}");
                if from == to {
                    let own = (i as i32 - first) as usize;
                    assert!(w.iter().enumerate().all(|(k, w)| (*w - if k == own { 1.0 } else { 0.0 }).abs() < 1e-7), "{w:?}");
                }
            }
        }
    }

    #[test]
    fn shaders_compile() {
        let c = code().unwrap();
        assert!(c.down.iter().all(|d| !d.is_empty()) && !c.across.is_empty());
    }

    #[test]
    fn empty_pictures() {
        crate::init();
        for (pixel, c, empty) in [(Pixel::NV12, 0, true), (Pixel::NV12, 128, false), (Pixel::P010LE, 0, true), (Pixel::P010LE, 128, false)] {
            let mut f = Video::new(pixel, 640, 360);
            f.data_mut(0).fill(90);
            f.data_mut(1).fill(c);
            assert_eq!(is_empty(&f), empty, "{pixel:?} {c}");
        }
    }
}

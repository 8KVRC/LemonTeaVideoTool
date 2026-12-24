//! 文字起こしに使う装置の選び方（CUDA・Vulkan・CPU）。
//!
//! whisper.cpp（ggml）は、ビルドに入れた GPU の backend をすべて登録する（CUDA → Vulkan の順）。
//! whisper の `gpu_device` は、その中の GPU（専用・内蔵）だけを登録順に数えた番号。
//! 両方を入れたこの PC（RTX 5090 + UHD 770）では 0 = CUDA の RTX 5090、1 = Vulkan の RTX 5090、2 = Vulkan の UHD 770 になる。
//!
//! 選び方: NVIDIA の対応世代（[`crate::arch_supported`]）なら CUDA → それ以外（AMD・Intel・対象外の NVIDIA）は Vulkan
//! （専用の GPU を内蔵の GPU より先に）→ どちらもなければ CPU。
//! 内蔵の GPU のうち Intel の UHD / HD Graphics は自動では選ばない（[`slow_igpu`]。この PC の UHD 770 は 60 秒の音声に
//! 72〜89 秒かかり、CPU（26 秒）より遅かった）。Iris Xe・Arc・AMD の内蔵 GPU は選ぶ。
//! 確かめ用に環境変数 `LEMONTEAVIDEO_TRANSCRIBE_GPU` で決められる: `cpu` / `cuda` / `vulkan` / `vulkan:N`（Vulkan の N 番。0 から）。

use std::ffi::{CStr, c_char, c_void};

/// 確かめ用に装置を決める環境変数
pub const ENV_FORCE: &str = "LEMONTEAVIDEO_TRANSCRIBE_GPU";

/// ggml に登録された GPU の 1 つ
#[derive(Clone, Debug, PartialEq)]
pub struct GpuInfo {
    /// ggml の backend の名前（"CUDA" / "Vulkan"）
    pub backend: String,
    /// GPU の名前（"NVIDIA GeForce RTX 5090" など）
    pub name: String,
    /// 内蔵の GPU（メインメモリーを使う）
    pub integrated: bool,
}

/// 選んだ装置
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// whisper の `gpu_device`（[`gpu_devices`] の添字）で、この GPU を使う
    Gpu { gpu_device: usize, info: GpuInfo },
    /// CPU で文字起こしする。理由
    Cpu(String),
}

impl Choice {
    /// 表示用（"CUDA: NVIDIA GeForce RTX 5090"、"CPU"）
    pub fn label(&self) -> String {
        match self {
            Choice::Gpu { info, .. } => format!("{}: {}", info.backend, info.name),
            Choice::Cpu(_) => "CPU".into(),
        }
    }
}

/// 環境変数の指定
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Force {
    Cpu,
    Cuda,
    /// `None` なら既定の Vulkan の GPU（専用を先に）
    Vulkan(Option<usize>),
}

impl Force {
    pub fn parse(s: &str) -> Option<Force> {
        let s = s.trim().to_ascii_lowercase();
        match s.as_str() {
            "" | "auto" => None,
            "cpu" => Some(Force::Cpu),
            "cuda" => Some(Force::Cuda),
            "vulkan" => Some(Force::Vulkan(None)),
            _ => s.strip_prefix("vulkan:").and_then(|n| n.parse().ok()).map(|n| Force::Vulkan(Some(n))),
        }
    }

    pub fn from_env() -> Option<Force> {
        let v = std::env::var(ENV_FORCE).ok()?;
        let f = Force::parse(&v);
        if f.is_none() && !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("auto") {
            eprintln!("{ENV_FORCE} の値が分かりません ({v})。cpu / cuda / vulkan / vulkan:N のどれかにしてください");
        }
        f
    }
}

/// 装置を選ぶ。`devs` は [`gpu_devices`]、`cuda_ok` は [`crate::gpu_supported`]（CUDA の 0 番が対応世代か）
pub fn choose(devs: &[GpuInfo], cuda_ok: Result<(), String>, force: Option<Force>) -> Choice {
    let cuda = devs.iter().position(|d| d.backend == "CUDA");
    let vulkan: Vec<usize> = devs.iter().enumerate().filter(|(_, d)| d.backend == "Vulkan").map(|(i, _)| i).collect();
    // 既定の Vulkan の GPU: 専用の GPU を先に（ggml の並びは Vulkan の列挙の順で、内蔵が先のこともある）。
    // 自動で選ぶときは、CPU より遅い内蔵の GPU は使わない
    let discrete = vulkan.iter().copied().find(|&i| !devs[i].integrated);
    let vulkan_auto = discrete.or_else(|| vulkan.iter().copied().find(|&i| !slow_igpu(&devs[i].name)));
    let vulkan_default = discrete.or_else(|| vulkan.first().copied());
    let gpu = |i: usize| Choice::Gpu { gpu_device: i, info: devs[i].clone() };
    match force {
        Some(Force::Cpu) => Choice::Cpu(tf!("{ENV_FORCE} で CPU を指定")),
        Some(Force::Cuda) => match (cuda, cuda_ok) {
            (Some(i), _) => gpu(i), // 確かめ用なので対象外の世代でも使う
            (None, Err(why)) => Choice::Cpu(why),
            (None, Ok(())) => Choice::Cpu(tr!("CUDA の GPU が見つかりません").into()),
        },
        Some(Force::Vulkan(n)) => match n.map_or(vulkan_default, |n| vulkan.get(n).copied()) {
            Some(i) => gpu(i),
            None => Choice::Cpu(tr!("指定の Vulkan の GPU が見つかりません").into()),
        },
        None => match (cuda, &cuda_ok, vulkan_auto) {
            (Some(i), Ok(()), _) => gpu(i),
            (_, _, Some(i)) => gpu(i),
            (_, _, None) if vulkan_default.is_some() => {
                Choice::Cpu(tf!("内蔵の GPU ({}) より CPU のほうが速いため", devs[vulkan_default.unwrap()].name))
            }
            (_, Err(why), None) => Choice::Cpu(tf!("{why}。Vulkan の GPU もありません{}", if vulkan_missing() { tr!(" (vulkan-1.dll がありません)") } else { "" })),
            (_, Ok(()), None) => Choice::Cpu(tr!("GPU が見つかりません").into()),
        },
    }
}

/// 自動では選ばない、CPU より遅い見込みの内蔵の GPU（Intel の UHD Graphics・HD Graphics。Iris Xe・Arc は含めない）
pub fn slow_igpu(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("intel") && (n.contains("uhd graphics") || n.contains("hd graphics"))
}

#[allow(non_camel_case_types)]
type ggml_backend_dev_t = *mut c_void;
unsafe extern "C" {
    fn ggml_backend_dev_count() -> usize;
    fn ggml_backend_dev_get(index: usize) -> ggml_backend_dev_t;
    fn ggml_backend_dev_description(dev: ggml_backend_dev_t) -> *const c_char;
    fn ggml_backend_dev_type(dev: ggml_backend_dev_t) -> i32;
    fn ggml_backend_dev_backend_reg(dev: ggml_backend_dev_t) -> *mut c_void;
    fn ggml_backend_reg_name(reg: *mut c_void) -> *const c_char;
}
const DEV_TYPE_GPU: i32 = 1;
const DEV_TYPE_IGPU: i32 = 2;

fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: ggml が返す NUL 終端の文字列（静的な領域か、装置と同じだけ生きる）
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// ggml に登録された GPU（専用・内蔵）の一覧。whisper の `gpu_device` の数え方と同じ順
pub fn gpu_devices() -> Vec<GpuInfo> {
    keep_hooks();
    let mut out = Vec::new();
    // SAFETY: ggml の backend の登録簿を読むだけ（初めて呼ぶと backend を登録する）
    unsafe {
        for i in 0..ggml_backend_dev_count() {
            let dev = ggml_backend_dev_get(i);
            let ty = ggml_backend_dev_type(dev);
            if ty != DEV_TYPE_GPU && ty != DEV_TYPE_IGPU {
                continue;
            }
            let reg = ggml_backend_dev_backend_reg(dev);
            out.push(GpuInfo {
                backend: if reg.is_null() { String::new() } else { cstr(ggml_backend_reg_name(reg)) },
                name: cstr(ggml_backend_dev_description(dev)),
                integrated: ty == DEV_TYPE_IGPU,
            });
        }
    }
    out
}

/// vulkan-1.dll が読めなかったか（遅延読み込みにした exe だけ。分からなければ false）
pub fn vulkan_missing() -> bool {
    #[cfg(all(windows, feature = "vulkan"))]
    return delayload::vulkan_missing();
    #[cfg(not(all(windows, feature = "vulkan")))]
    false
}

/// 遅延読み込みのフックを exe に必ず入れる（参照しないとリンカーが別の既定のフックを使うことがある）
fn keep_hooks() {
    #[cfg(all(windows, feature = "vulkan"))]
    std::hint::black_box((&delayload::__pfnDliNotifyHook2, &delayload::__pfnDliFailureHook2));
}

/// vulkan-1.dll（Vulkan のローダー。GPU のドライバーが入れる）を遅延読み込みにしたときのフック。
///
/// exe（cli・editor・mcp）は build.rs で `/DELAYLOAD:vulkan-1.dll` を付けてリンクする。GPU のドライバーがない PC
/// （仮想マシンなど）でも exe を起動できるようにするため。そこで vulkan-1.dll を読めなければ、Vulkan の関数を
/// 「失敗を返すだけの関数」にすり替える。ggml の Vulkan の初期化（`vkEnumerateInstanceVersion`）が失敗して
/// Vulkan の backend が登録されないだけになる（例外は ggml の中で捕まえる）。
///
/// 確かめ用: 環境変数 `LEMONTEAVIDEO_TEST_NO_VULKAN` があると、vulkan-1.dll がないものとして扱う。
#[cfg(all(windows, feature = "vulkan"))]
pub(crate) mod delayload {
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// delayimp.h の DelayLoadInfo
    #[repr(C)]
    pub struct DelayLoadInfo {
        cb: u32,
        pidd: *const c_void,
        ppfn: *mut *const c_void,
        sz_dll: *const c_char,
        import_by_name: i32,
        sz_proc_name: *const c_char,
        hmod_cur: *mut c_void,
        pfn_cur: *const c_void,
        dw_last_error: u32,
    }
    type PfnDliHook = Option<unsafe extern "system" fn(u32, *mut DelayLoadInfo) -> *const c_void>;

    const DLI_NOTE_PRE_LOAD_LIBRARY: u32 = 1;
    const DLI_NOTE_PRE_GET_PROC_ADDRESS: u32 = 2;
    const DLI_FAIL_LOAD_LIB: u32 = 3;
    const DLI_FAIL_GET_PROC: u32 = 4;

    #[allow(non_upper_case_globals)]
    /// delayimp.lib の既定の 2 つのフック（同じ .obj に入っている）の代わり。両方を定義しないと二重定義になる
    #[unsafe(no_mangle)]
    #[used]
    pub static __pfnDliNotifyHook2: PfnDliHook = Some(hook);
    #[allow(non_upper_case_globals)]
    #[unsafe(no_mangle)]
    #[used]
    pub static __pfnDliFailureHook2: PfnDliHook = Some(hook);

    static MISSING: AtomicBool = AtomicBool::new(false);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    }

    /// Vulkan の関数の代わり。どの関数でも VK_ERROR_INITIALIZATION_FAILED を返す（x64 では引数は呼んだ側が片づける）
    extern "system" fn vk_fail() -> i32 {
        -3
    }
    /// `vkGetInstanceProcAddr` の代わり: どの名前にも `vk_fail` を返す
    extern "system" fn vk_get_instance_proc_addr(_instance: *mut c_void, _name: *const c_char) -> *const c_void {
        vk_fail as *const c_void
    }

    unsafe extern "system" fn hook(notify: u32, pdli: *mut DelayLoadInfo) -> *const c_void {
        // SAFETY: 遅延読み込みの仕組みが渡す、有効な DelayLoadInfo
        let dli = unsafe { &*pdli };
        if dli.sz_dll.is_null() || !unsafe { CStr::from_ptr(dli.sz_dll) }.to_bytes().eq_ignore_ascii_case(b"vulkan-1.dll") {
            return std::ptr::null();
        }
        match notify {
            DLI_NOTE_PRE_LOAD_LIBRARY if std::env::var_os("LEMONTEAVIDEO_TEST_NO_VULKAN").is_some() => {
                MISSING.store(true, Ordering::Relaxed);
                // 読み込んだことにする（どこかの有効なモジュール。関数は下の PRE_GET_PROC_ADDRESS で差し替える）
                unsafe { GetModuleHandleW(std::ptr::null()) }
            }
            DLI_FAIL_LOAD_LIB => {
                MISSING.store(true, Ordering::Relaxed);
                unsafe { GetModuleHandleW(std::ptr::null()) }
            }
            DLI_NOTE_PRE_GET_PROC_ADDRESS if MISSING.load(Ordering::Relaxed) => stub(dli),
            DLI_FAIL_GET_PROC => stub(dli),
            _ => std::ptr::null(),
        }
    }

    fn stub(dli: &DelayLoadInfo) -> *const c_void {
        let by_name = dli.import_by_name != 0 && !dli.sz_proc_name.is_null();
        if by_name && unsafe { CStr::from_ptr(dli.sz_proc_name) }.to_bytes() == b"vkGetInstanceProcAddr" {
            vk_get_instance_proc_addr as *const c_void
        } else {
            vk_fail as *const c_void
        }
    }

    pub fn vulkan_missing() -> bool {
        MISSING.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(backend: &str, name: &str, integrated: bool) -> GpuInfo {
        GpuInfo { backend: backend.into(), name: name.into(), integrated }
    }

    #[test]
    fn force_parse() {
        assert_eq!(Force::parse("CPU"), Some(Force::Cpu));
        assert_eq!(Force::parse(" cuda "), Some(Force::Cuda));
        assert_eq!(Force::parse("vulkan"), Some(Force::Vulkan(None)));
        assert_eq!(Force::parse("Vulkan:1"), Some(Force::Vulkan(Some(1))));
        assert_eq!(Force::parse("auto"), None);
        assert_eq!(Force::parse("vulkan:x"), None);
        assert_eq!(Force::parse("metal"), None);
    }

    #[test]
    fn choose_devices() {
        // この PC: CUDA の 5090、Vulkan の 5090 と UHD 770
        let pc = [dev("CUDA", "RTX 5090", false), dev("Vulkan", "RTX 5090", false), dev("Vulkan", "UHD 770", true)];
        let gpu_of = |c: Choice| match c {
            Choice::Gpu { gpu_device, .. } => Some(gpu_device),
            Choice::Cpu(_) => None,
        };
        assert_eq!(gpu_of(choose(&pc, Ok(()), None)), Some(0));
        // 対象外の世代の NVIDIA → Vulkan の専用の GPU
        assert_eq!(gpu_of(choose(&pc, Err("x".into()), None)), Some(1));
        assert_eq!(gpu_of(choose(&pc, Ok(()), Some(Force::Vulkan(None)))), Some(1));
        assert_eq!(gpu_of(choose(&pc, Ok(()), Some(Force::Vulkan(Some(1))))), Some(2));
        assert_eq!(gpu_of(choose(&pc, Ok(()), Some(Force::Vulkan(Some(2))))), None);
        assert_eq!(gpu_of(choose(&pc, Ok(()), Some(Force::Cpu))), None);
        assert_eq!(gpu_of(choose(&pc, Err("x".into()), Some(Force::Cuda))), Some(0));

        // AMD の PC: CUDA は登録されない。内蔵が先に並んでも専用を選ぶ
        let amd = [dev("Vulkan", "Radeon 780M", true), dev("Vulkan", "RX 7900", false)];
        assert_eq!(gpu_of(choose(&amd, Err("x".into()), None)), Some(1));
        assert_eq!(gpu_of(choose(&amd, Err("x".into()), Some(Force::Cuda))), None);
        // 内蔵の GPU だけ: Arc は使う、UHD は CPU（指定すれば使う）
        let igpu = [dev("Vulkan", "Intel(R) Arc(TM) Graphics", true)];
        assert_eq!(gpu_of(choose(&igpu, Err("x".into()), None)), Some(0));
        let uhd = [dev("Vulkan", "Intel(R) UHD Graphics 770", true)];
        assert_eq!(gpu_of(choose(&uhd, Err("x".into()), None)), None);
        assert_eq!(gpu_of(choose(&uhd, Err("x".into()), Some(Force::Vulkan(None)))), Some(0));
        // CUDA が対象外で、Vulkan は UHD だけ（5090 が Vulkan で見えない場合）→ CPU
        let pc2 = [dev("CUDA", "GTX 1080", false), dev("Vulkan", "Intel(R) UHD Graphics 770", true)];
        assert_eq!(gpu_of(choose(&pc2, Err("x".into()), None)), None);
        assert!(slow_igpu("Intel(R) HD Graphics 630"));
        assert!(!slow_igpu("Intel(R) Iris(R) Xe Graphics"));
        assert!(!slow_igpu("AMD Radeon(TM) Graphics"));
        // GPU なし
        assert!(matches!(choose(&[], Err("x".into()), None), Choice::Cpu(_)));
        assert_eq!(choose(&pc, Ok(()), None).label(), "CUDA: RTX 5090");
    }

    /// この PC の ggml の装置の一覧（ビルドに入れた backend によって変わる）
    #[test]
    fn list_this_pc() {
        let devs = gpu_devices();
        for (i, d) in devs.iter().enumerate() {
            eprintln!("{i}: {d:?}");
        }
        #[cfg(feature = "vulkan")]
        if std::env::var_os("LEMONTEAVIDEO_TEST_NO_VULKAN").is_none() {
            // Vulkan の装置の名前は空にならない
            assert!(devs.iter().filter(|d| d.backend == "Vulkan").all(|d| !d.name.is_empty()));
        }
    }
}

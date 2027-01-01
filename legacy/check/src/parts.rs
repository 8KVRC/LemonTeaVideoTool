//! Windows・CPU・画面・DLL など、COM を使わない項目
use crate::exports::{file_name, system_dir};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{GetACP, GetUserDefaultLCID};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn text(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).trim().to_string()
}
/// DLL の関数 (なければ None)
pub fn find(dll: &std::ffi::CStr, name: &std::ffi::CStr) -> Option<usize> {
    // SAFETY: どちらも 0 で終わる文字列
    unsafe {
        let m = LoadLibraryA(dll.as_ptr().cast());
        if m.is_null() { None } else { GetProcAddress(m, name.as_ptr().cast()).map(|f| f as usize) }
    }
}
fn registry(key: &str, name: &str) -> Option<String> {
    let (mut h, mut b, mut n) = (std::ptr::null_mut(), [0u16; 256], 510u32);
    // SAFETY: b には n バイトまで書ける
    unsafe {
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(key).as_ptr(), 0, KEY_READ, &mut h) != 0 {
            return None;
        }
        let ok = RegQueryValueExW(h, wide(name).as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), b.as_mut_ptr().cast(), &mut n) == 0;
        RegCloseKey(h);
        ok.then(|| text(&b))
    }
}

pub fn windows(o: &mut Vec<String>) {
    // SAFETY: 大きさを入れた構造体を渡す
    unsafe {
        let mut v: OSVERSIONINFOEXW = std::mem::zeroed();
        v.dwOSVersionInfoSize = size_of::<OSVERSIONINFOEXW>() as u32;
        if let Some(f) = find(c"ntdll.dll", c"RtlGetVersion") {
            std::mem::transmute::<usize, unsafe extern "system" fn(*mut OSVERSIONINFOEXW) -> i32>(f)(&mut v);
        } else {
            GetVersionExW((&raw mut v).cast());
        }
        o.push(format!("Windows {}.{}.{} {} (suite {:#06x}, type {})", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber, text(&v.szCSDVersion), v.wSuiteMask, v.wProductType));
        let mut wow = 0;
        if let Some(f) = find(c"kernel32.dll", c"IsWow64Process") {
            std::mem::transmute::<usize, unsafe extern "system" fn(HANDLE, *mut i32) -> i32>(f)(GetCurrentProcess(), &mut wow);
        }
        o.push(format!("64 ビットの Windows の上の 32 ビット: {}", if wow != 0 { "はい" } else { "いいえ" }));
        o.push(format!("言語: LCID {:#06x}・コード ページ {}", GetUserDefaultLCID(), GetACP()));
    }
    o.push(format!("DirectX: {}", registry("SOFTWARE\\Microsoft\\DirectX", "Version").unwrap_or_else(|| "?".into())));
}

pub fn cpu(o: &mut Vec<String>) {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::{__cpuid, _xgetbv};
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::{__cpuid, _xgetbv};
    #[allow(unused_unsafe)]
    let id = |n: u32| unsafe { __cpuid(n) };
    let max = id(0x8000_0000).eax;
    let mut name = Vec::new();
    if max >= 0x8000_0004 {
        for n in 0x8000_0002..=0x8000_0004u32 {
            let r = id(n);
            name.extend([r.eax, r.ebx, r.ecx, r.edx].into_iter().flat_map(u32::to_le_bytes));
        }
    }
    let f = id(1);
    o.push(format!("{} (family {:#x}, signature {:#x})", String::from_utf8_lossy(&name).trim_matches(['\0', ' ']), (f.eax >> 8) & 15, f.eax));
    let (c, d) = (f.ecx, f.edx);
    // OS が AVX のレジスターを保存するか (2000・XP は、拡張カーネルなしでは保存しない)
    #[target_feature(enable = "xsave")]
    unsafe fn saved() -> u64 {
        // SAFETY: OSXSAVE を確かめてから呼ぶ
        unsafe { _xgetbv(0) }
    }
    let os_avx = c >> 27 & 1 == 1 && unsafe { saved() } & 6 == 6;
    let yes = |on: bool, n: &str| format!("{n} {}", if on { "○" } else { "×" });
    o.push(
        [
            yes(d >> 15 & 1 == 1, "CMOV"), yes(d >> 23 & 1 == 1, "MMX"), yes(d >> 25 & 1 == 1, "SSE"), yes(d >> 26 & 1 == 1, "SSE2"), yes(c & 1 == 1, "SSE3"), yes(c >> 9 & 1 == 1, "SSSE3"), yes(c >> 19 & 1 == 1, "SSE4.1"),
            yes(c >> 20 & 1 == 1, "SSE4.2"), yes(c >> 28 & 1 == 1, "AVX (CPU)"), yes(os_avx, "AVX (OS)"),
        ]
        .join("・"),
    );
    // SAFETY: 大きさを入れた構造体を渡す
    unsafe {
        let mut s: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut s);
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        GlobalMemoryStatusEx(&mut m);
        let mb = |b: u64| b / 1_048_576;
        o.push(format!("論理プロセッサ {} 個・メモリ {} MB (空き {} MB)・ページ ファイルと合わせて {} MB・このプログラムが使える範囲 {} MB", s.dwNumberOfProcessors, mb(m.ullTotalPhys), mb(m.ullAvailPhys), mb(m.ullTotalPageFile), mb(m.ullTotalVirtual)));
    }
    let (src, mut dst) = (vec![1u8; 16 << 20], vec![0u8; 16 << 20]);
    let (t, mut n) = (Instant::now(), 0);
    while t.elapsed() < Duration::from_millis(500) {
        dst.copy_from_slice(std::hint::black_box(&src));
        std::hint::black_box(&dst);
        n += 16;
    }
    o.push(format!("メモリのコピー: {:.0} MB/秒", n as f64 / t.elapsed().as_secs_f64()));
}

pub fn clock(o: &mut Vec<String>) {
    let now = || {
        let mut v = 0;
        // SAFETY: v に書くだけ
        unsafe { QueryPerformanceCounter(&mut v) };
        v
    };
    let mut f = 0;
    // SAFETY: f に書くだけ。スレッドは今のもの
    unsafe {
        QueryPerformanceFrequency(&mut f);
        let mut s: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut s);
        let n = s.dwNumberOfProcessors.min(usize::BITS);
        // CPU を移りながら、時計が戻らないかを見る (古いデュアルコアでは、戻るものがある)
        let (mut last, mut back) = (now(), 0i64);
        for i in 0..2000u32 {
            SetThreadAffinityMask(GetCurrentThread(), 1usize << (i % n.max(1)));
            let t = now();
            back = back.max(last - t);
            last = t;
        }
        o.push(format!("QueryPerformanceCounter: {f} Hz・{}", if back > 0 { format!("CPU を移ると {:.1} ミリ秒戻ることがある", back as f64 * 1000.0 / f as f64) } else { format!("{n} 個の CPU を移っても戻らない") }));
    }
    let t = now();
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(1));
    }
    o.push(format!("1 ミリ秒待つと、実際は {:.1} ミリ秒", (now() - t) as f64 * 1000.0 / f as f64 / 30.0));
}

pub fn display(o: &mut Vec<String>) {
    for i in 0.. {
        // SAFETY: 大きさを入れた構造体を渡す
        unsafe {
            let mut d: DISPLAY_DEVICEW = std::mem::zeroed();
            d.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(std::ptr::null(), i, &mut d, 0) == 0 {
                break;
            }
            if d.StateFlags & 1 == 0 {
                continue;
            }
            let mut m: DEVMODEW = std::mem::zeroed();
            m.dmSize = size_of::<DEVMODEW>() as u16;
            EnumDisplaySettingsW(d.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut m);
            o.push(format!("{}: {}x{} {} bit {} Hz ({})", text(&d.DeviceString), m.dmPelsWidth, m.dmPelsHeight, m.dmBitsPerPel, m.dmDisplayFrequency, text(&d.DeviceID)));
        }
    }
    for i in 0..8 {
        let k = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{{4D36E968-E325-11CE-BFC1-08002BE10318}}\\{i:04}");
        if let Some(n) = registry(&k, "DriverDesc") {
            o.push(format!("ドライバー: {n} {} ({})", registry(&k, "DriverVersion").unwrap_or_default(), registry(&k, "DriverDate").unwrap_or_default()));
        }
    }
}

/// System32 の DLL の版 (「5.0.2195.7135」)
pub fn version(file: &str) -> Option<String> {
    let p = wide(&system_dir().join(file).to_string_lossy());
    // SAFETY: 版の情報は buf の中にあり、buf は読み終わるまで生きている
    unsafe {
        let n = GetFileVersionInfoSizeW(p.as_ptr(), std::ptr::null_mut());
        let mut buf = vec![0u8; n as usize];
        let (mut q, mut len) = (std::ptr::null_mut::<c_void>(), 0);
        if n == 0 || GetFileVersionInfoW(p.as_ptr(), 0, n, buf.as_mut_ptr().cast()) == 0 || VerQueryValueW(buf.as_ptr().cast(), wide("\\").as_ptr(), &mut q, &mut len) == 0 || len < 24 {
            return None;
        }
        let v = |i: usize| q.cast::<u32>().add(i).read_unaligned();
        Some(format!("{}.{}.{}.{}", v(2) >> 16, v(2) & 0xffff, v(3) >> 16, v(3) & 0xffff))
    }
}

pub fn dlls(o: &mut Vec<String>) {
    const LIST: &[&str] = &[
        "kernel32", "ntdll", "user32", "gdi32", "shell32", "comctl32", "comdlg32", "ole32", "msvcrt", "ddraw", "d3d8", "d3d9", "d3dx9_43", "dsound", "quartz", "qedit", "dxva2", "evr", "uxtheme", "gdiplus", "dwmapi", "ucrtbase",
        "vcruntime140", "msvcp140", "winhttp", "wmvcore", "wmvencod", "wmvdmoe2", "mfplat",
    ];
    let (mut have, mut none) = (Vec::new(), Vec::new());
    for d in LIST {
        let f = file_name(d);
        match version(&f) {
            Some(v) => have.push(format!("{f} {v}")),
            None => none.push(f),
        }
    }
    o.extend(have.chunks(4).map(|c| c.join("・")));
    o.push(format!("ない: {}", none.join("・")));
}

pub fn functions(o: &mut Vec<String>) {
    use std::ffi::CStr;
    const LIST: &[(&CStr, &[&CStr])] = &[
        (
            c"kernel32.dll",
            &[
                c"FlsAlloc", c"InitializeCriticalSectionEx", c"EncodePointer", c"InitializeSListHead", c"GetModuleHandleExW", c"AttachConsole", c"SetDllDirectoryW", c"RtlCaptureStackBackTrace", c"QueryFullProcessImageNameW",
                c"CreateWaitableTimerExW", c"GetLogicalProcessorInformationEx", c"GetTickCount64", c"InitializeConditionVariable", c"AcquireSRWLockExclusive", c"GetSystemTimePreciseAsFileTime", c"CreateSymbolicLinkW",
                c"GetNativeSystemInfo", c"AddVectoredExceptionHandler", c"HeapSetInformation", c"LCMapStringEx",
            ],
        ),
        (c"shell32.dll", &[c"SHGetKnownFolderPath"]),
        (c"advapi32.dll", &[c"RegGetValueW"]),
        (c"user32.dll", &[c"GetDpiForWindow", c"PrintWindow", c"UpdateLayeredWindow", c"GetRawInputData"]),
        (c"ntdll.dll", &[c"RtlGetVersion", c"NtCreateKeyedEvent"]),
        (c"cfgmgr32.dll", &[c"CM_Register_Notification"]),
        (c"d3d9.dll", &[c"Direct3DCreate9Ex"]),
    ];
    for (dll, names) in LIST {
        let (have, none): (Vec<&&CStr>, Vec<&&CStr>) = names.iter().partition(|n| find(dll, n).is_some());
        let join = |v: Vec<&&CStr>| if v.is_empty() { "-".into() } else { v.iter().map(|n| n.to_string_lossy()).collect::<Vec<_>>().join(" ") };
        o.push(format!("{}: ある {} / ない {}", dll.to_string_lossy(), join(have), join(none)));
    }
}

pub fn fonts(o: &mut Vec<String>) {
    unsafe extern "system" fn each(f: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, out: LPARAM) -> i32 {
        // SAFETY: f は ENUMLOGFONTEXW の先頭、out は下の Vec
        unsafe { (*(out as *mut Vec<String>)).push(text(&(*f).lfFaceName)) };
        1
    }
    let mut v: Vec<String> = Vec::new();
    // SAFETY: each は v が生きている間だけ呼ばれる
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        let mut f: LOGFONTW = std::mem::zeroed();
        f.lfCharSet = SHIFTJIS_CHARSET;
        EnumFontFamiliesExW(dc, &f, Some(each), (&raw mut v) as LPARAM, 0);
        ReleaseDC(std::ptr::null_mut(), dc);
    }
    v.retain(|n| !n.starts_with('@'));
    v.sort();
    v.dedup();
    o.push(format!("日本語のフォント {} 種類: {}", v.len(), v.iter().take(12).cloned().collect::<Vec<_>>().join("・")));
}

/// 640x480 の絵を、窓に描き続ける。アプリの画面と、再生の映像の描き方と同じ関数で
pub fn speed(o: &mut Vec<String>) {
    const W: i32 = 640;
    const H: i32 = 480;
    // SAFETY: 窓・絵・DC は、この関数の中で作って返す
    unsafe {
        let class = wide("LemonTeaLegacyCheck");
        let w = WNDCLASSW { lpfnWndProc: Some(DefWindowProcW), hInstance: GetModuleHandleW(std::ptr::null()), lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&w);
        let h = CreateWindowExW(WS_EX_TOPMOST, class.as_ptr(), wide("LemonTea legacy-check").as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, 1024, 768, std::ptr::null_mut(), std::ptr::null_mut(), w.hInstance, std::ptr::null());
        let dc = GetDC(h);
        let pic: Vec<u32> = (0..W * H).map(|i| (i % 256) as u32 * 0x010101).collect();
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: W, biHeight: -H, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() }, ..std::mem::zeroed() };
        let run = |name: &str, f: &dyn Fn() -> bool| {
            let (t, mut n) = (Instant::now(), 0);
            while t.elapsed() < Duration::from_millis(1000) {
                if !f() {
                    return format!("{name}: できません");
                }
                GdiFlush();
                n += 1;
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
            }
            format!("{name}: 1 枚 {:.2} ミリ秒", t.elapsed().as_secs_f64() * 1000.0 / n as f64)
        };
        let p = pic.as_ptr().cast::<c_void>();
        o.push(run("640x480 をそのまま", &|| SetDIBitsToDevice(dc, 0, 0, W as u32, H as u32, 0, 0, 0, H as u32, p, &info, DIB_RGB_COLORS) != 0));
        SetStretchBltMode(dc, COLORONCOLOR);
        o.push(run("1024x768 に広げる (粗い)", &|| StretchDIBits(dc, 0, 0, 1024, 768, 0, 0, W, H, p, &info, DIB_RGB_COLORS, SRCCOPY) > 0));
        SetStretchBltMode(dc, HALFTONE);
        o.push(run("1024x768 に広げる (きれい)", &|| StretchDIBits(dc, 0, 0, 1024, 768, 0, 0, W, H, p, &info, DIB_RGB_COLORS, SRCCOPY) > 0));
        ReleaseDC(h, dc);
        DestroyWindow(h);
    }
}

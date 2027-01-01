//! 動いている所 (OS・組み立てた対象・CPU・メモリ) を文字で表す。クラッシュレポートに書く。
//!
//! 人や PC を見分けられるもの (ユーザー名・PC の名前・シリアル番号など) は入れない。
//! Windows の古い版 (2000・XP) にもある関数だけを直に使い、ほかは、あるかを確かめてから呼ぶ

/// この exe を組み立てた対象 (`x86_64-windows-msvc` など)
pub fn build() -> String {
    let env = if cfg!(target_env = "msvc") {
        "-msvc"
    } else if cfg!(target_env = "gnu") {
        "-gnu"
    } else if cfg!(target_env = "musl") {
        "-musl"
    } else {
        ""
    };
    format!("{}-{}{env}{}", std::env::consts::ARCH, std::env::consts::OS, if cfg!(debug_assertions) { " (デバッグ版)" } else { "" })
}

/// CPU の名前・使える論理プロセッサの数・使える命令
pub fn cpu() -> String {
    let n = std::thread::available_parallelism().map_or(0, |n| n.get());
    let name = cpu_name();
    let has = features();
    format!("{} (論理プロセッサ {n} 個{}{})", if name.is_empty() { "名前が分からない" } else { &name }, if has.is_empty() { "" } else { "、" }, has.join("・"))
}

/// 載っているメモリと、これから確保できる量
pub fn memory() -> String {
    let gb = |v: Option<u64>| v.map_or("?".into(), |v| format!("{:.1} GB", v as f64 / (1u64 << 30) as f64));
    format!("{} (これから使える量 {})", gb(crate::cpu::total_memory()), gb(crate::cpu::free_commit()))
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn cpu_name() -> String {
    #[cfg(target_arch = "x86")]
    use std::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::__cpuid;
    // SAFETY: cpuid は、この種類の CPU (Pentium より後) ならいつでも使える。名前の番号は、あるかを先に聞く
    #[allow(unused_unsafe)]
    let words: Vec<u32> = unsafe {
        if __cpuid(0x8000_0000).eax < 0x8000_0004 {
            return String::new();
        }
        (0x8000_0002..=0x8000_0004).map(|k| __cpuid(k)).flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx]).collect()
    };
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take_while(|b| *b != 0).collect();
    String::from_utf8_lossy(&bytes).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn cpu_name() -> String {
    #[cfg(target_os = "macos")]
    return sysctl("machdep.cpu.brand_string");
    #[cfg(target_os = "linux")]
    return std::fs::read_to_string("/proc/cpuinfo").ok().and_then(|s| s.lines().find_map(|l| Some(l.strip_prefix("model name").or(l.strip_prefix("Hardware"))?.split_once(':')?.1.trim().to_string()))).unwrap_or_default();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    String::new()
}

/// 使える命令 (「この CPU で使えない命令」で落ちたときの手がかり)
fn features() -> Vec<&'static str> {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        use std::arch::is_x86_feature_detected as has;
        [("SSE2", has!("sse2")), ("SSE4.2", has!("sse4.2")), ("AVX", has!("avx")), ("AVX2", has!("avx2")), ("AVX-512", has!("avx512f"))].into_iter().filter(|f| f.1).map(|f| f.0).collect()
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    Vec::new()
}

/// OS の名前と版。ほかの OS や CPU の上で動いている (Wine・Rosetta など) なら、そのことも
#[cfg(windows)]
pub fn os() -> String {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[repr(C)]
    struct OsVersionInfo {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        csd: [u16; 128],
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(v: *mut OsVersionInfo) -> i32;
    }
    let mut v = OsVersionInfo { size: size_of::<OsVersionInfo>() as u32, major: 0, minor: 0, build: 0, platform: 0, csd: [0; 128] };
    // SAFETY: 大きさを入れた構造体を渡す
    if unsafe { RtlGetVersion(&mut v) } != 0 {
        return "Windows".into();
    }
    let pack = String::from_utf16_lossy(&v.csd).trim_end_matches('\0').to_string();
    let mut s = format!("Windows {} ({}.{}、ビルド {}{}{pack})", windows_name(v.major, v.minor, v.build), v.major, v.minor, v.build, if pack.is_empty() { "" } else { "、" });
    // SAFETY: どちらも、必ず読み込まれている DLL の関数を、あれば決まりどおりの形で呼ぶ
    unsafe {
        // Wine (Linux や macOS の上で Windows のアプリを動かすもの) にだけある
        if let Some(f) = GetProcAddress(GetModuleHandleA(c"ntdll.dll".as_ptr().cast()), c"wine_get_version".as_ptr().cast()) {
            let f: unsafe extern "C" fn() -> *const std::ffi::c_char = std::mem::transmute(f);
            s += &format!("、Wine {} の上で動作", std::ffi::CStr::from_ptr(f()).to_string_lossy());
        }
        if let Some(f) = GetProcAddress(GetModuleHandleA(c"kernel32.dll".as_ptr().cast()), c"IsWow64Process2".as_ptr().cast()) {
            let f: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, *mut u16) -> i32 = std::mem::transmute(f);
            let (mut own, mut pc) = (0, 0);
            if f(GetCurrentProcess(), &mut own, &mut pc) != 0 && machine(pc) != std::env::consts::ARCH {
                s += &format!("、{} の PC", machine(pc));
            }
        }
    }
    s
}

/// 版の番号から、よく知られた名前
#[cfg(windows)]
fn windows_name(major: u32, minor: u32, build: u32) -> &'static str {
    match (major, minor) {
        (5, 0) => "2000",
        (5, 1) => "XP",
        (5, 2) => "XP x64 / Server 2003",
        (6, 0) => "Vista",
        (6, 1) => "7",
        (6, 2) => "8",
        (6, 3) => "8.1",
        (10, 0) if build < 22000 => "10",
        (10, 0) => "11",
        _ => "?",
    }
}

/// Windows の、CPU の種類の番号
#[cfg(windows)]
fn machine(v: u16) -> &'static str {
    match v {
        0x014c => "x86",
        0x8664 => "x86_64",
        0xaa64 => "aarch64",
        _ => "?",
    }
}

/// OS の名前と版
#[cfg(target_os = "linux")]
pub fn os() -> String {
    let name = ["/etc/os-release", "/usr/lib/os-release"].iter().find_map(|p| os_release_name(&std::fs::read_to_string(p).ok()?)).unwrap_or_else(|| "Linux".into());
    let mut v = Vec::new();
    // SAFETY: 大きさの決まった構造体に書いてもらい、0 で終わる文字列として読む
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) == 0 {
            v.push(format!("カーネル {} {}", std::ffi::CStr::from_ptr(u.release.as_ptr()).to_string_lossy(), std::ffi::CStr::from_ptr(u.machine.as_ptr()).to_string_lossy()));
        }
        #[cfg(target_env = "gnu")]
        v.push(format!("glibc {}", std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()).to_string_lossy()));
    }
    // 画面の仕組み (x11 / wayland) と、デスクトップの名前
    v.extend(["XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP"].iter().filter_map(|k| std::env::var(k).ok()).filter(|s| !s.is_empty()));
    format!("{name} ({})", v.join("、"))
}

/// `os-release` の中の、読むための名前 (`Ubuntu 24.04.1 LTS` など)
#[cfg(any(target_os = "linux", test))]
fn os_release_name(s: &str) -> Option<String> {
    let v = s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))?.trim().trim_matches(['"', '\'']);
    (!v.is_empty()).then(|| v.to_string())
}

/// OS の名前と版・Mac の機種
#[cfg(target_os = "macos")]
pub fn os() -> String {
    let rosetta = sysctl_int("sysctl.proc_translated") == Some(1);
    format!("macOS {} ({}、{}{})", sysctl("kern.osproductversion"), sysctl("kern.osversion"), sysctl("hw.model"), if rosetta { "、Rosetta で動作" } else { "" })
}

#[cfg(target_os = "macos")]
fn sysctl(name: &str) -> String {
    let (Ok(name), mut buf) = (std::ffi::CString::new(name), [0u8; 256]) else { return String::new() };
    let mut n = buf.len();
    // SAFETY: 大きさを伝えた自分の配列に書いてもらう
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut n, std::ptr::null_mut(), 0) };
    if r != 0 { String::new() } else { String::from_utf8_lossy(&buf[..n]).trim_end_matches('\0').to_string() }
}

#[cfg(target_os = "macos")]
fn sysctl_int(name: &str) -> Option<i32> {
    let name = std::ffi::CString::new(name).ok()?;
    let (mut v, mut n) = (0i32, size_of::<i32>());
    // SAFETY: 大きさを伝えた自分の変数に書いてもらう
    let r = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut v).cast(), &mut n, std::ptr::null_mut(), 0) };
    (r == 0).then_some(v)
}

/// OS の名前
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn os() -> String {
    std::env::consts::OS.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_where_it_runs() {
        let (os, build, cpu, memory) = (os(), build(), cpu(), memory());
        eprintln!("OS: {os}\n組み立て: {build}\nCPU: {cpu}\nメモリ: {memory}");
        #[cfg(windows)]
        assert!(os.starts_with("Windows 1") && os.contains("ビルド ") && !os.contains('?'), "{os}");
        #[cfg(target_os = "linux")]
        assert!(os.contains("カーネル ") && os.contains("glibc 2."), "{os}");
        #[cfg(target_os = "macos")]
        assert!(os.strip_prefix("macOS ").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) && !os.contains("(、"), "{os}");
        assert!(build.contains(std::env::consts::ARCH) && build.contains(std::env::consts::OS));
        assert!(!cpu.contains(" 0 個"), "{cpu}");
        assert!(memory.contains(" GB (") && !memory.starts_with('?'), "{memory}");
        // 人や PC を見分けられるものが入らない
        for k in ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME"] {
            if let Some(v) = std::env::var(k).ok().filter(|v| v.len() > 3) {
                assert!(![&os, &build, &cpu, &memory].iter().any(|s| s.contains(&v)), "{k}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_names() {
        for (v, want) in [((5, 0, 2195), "2000"), ((5, 1, 2600), "XP"), ((6, 1, 7601), "7"), ((10, 0, 19045), "10"), ((10, 0, 26100), "11")] {
            assert_eq!(windows_name(v.0, v.1, v.2), want);
        }
    }

    #[test]
    fn os_release() {
        assert_eq!(os_release_name("NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\n").as_deref(), Some("Ubuntu 24.04.1 LTS"));
        assert_eq!(os_release_name("PRETTY_NAME='Arch Linux'").as_deref(), Some("Arch Linux"));
        assert_eq!(os_release_name("NAME=x\nPRETTY_NAME=\"\""), None);
    }
}

//! 結果に載せる PC の情報（CPU・GPU・メモリ・OS。個人を示すものは載せない）と、計測の間のスリープの防止

#[derive(Clone, Debug, Default)]
pub struct Pc {
    pub cpu: String,
    pub gpu: String,
    pub memory_gb: u64,
    pub os: String,
}

#[cfg(windows)]
fn reg(key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let mut buf = [0u16; 256];
    let mut n = std::mem::size_of_val(&buf) as u32;
    // SAFETY: 文字列は 0 で終わり、大きさは buf のバイト数
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w(key).as_ptr(), w(value).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut n) };
    (r == 0).then(|| String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]).trim().to_string())
}

impl Pc {
    pub fn read(gpu: &str) -> Pc {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut pc = Pc { gpu: gpu.to_string(), ..Default::default() };
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
            pc.cpu = reg(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
            let build: u32 = reg(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuild").and_then(|b| b.parse().ok()).unwrap_or(0);
            pc.os = format!("Windows {} ({build})", if build >= 22000 { 11 } else { 10 });
            // SAFETY: 大きさを入れた構造体を渡す
            unsafe {
                let mut m: MEMORYSTATUSEX = std::mem::zeroed();
                m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
                if GlobalMemoryStatusEx(&mut m) != 0 {
                    pc.memory_gb = (m.ullTotalPhys as f64 / (1u64 << 30) as f64).round() as u64;
                }
            }
        }
        pc
    }
}

/// 持っている間、PC のスリープと画面の消灯を止める（作ったスレッドで持ち続けること）
pub struct Awake;

impl Awake {
    pub fn new() -> Awake {
        #[cfg(windows)]
        // SAFETY: 値だけの呼び出し
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        }
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: 値だけの呼び出し
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

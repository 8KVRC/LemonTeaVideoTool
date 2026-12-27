//! 書き出しや変換の間、PC が自動でスリープしないようにする。Windows は CPU やディスクの使用を操作とみなさないので、長い書き出しを置いて離れると、
//! 途中でスリープする。画面の消灯は止めない

/// 持っている間、自動のスリープを止める（作ったスレッドで持ち続けること）
pub struct Awake(());

impl Awake {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Awake {
        #[cfg(windows)]
        // SAFETY: 値だけの呼び出し
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        Awake(())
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

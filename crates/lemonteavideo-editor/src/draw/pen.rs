//! ペンで触れたときに Windows が出す印（波紋・長押しの輪・右クリックの合図）を、このソフトの窓では出さない（描いている所に重なって見えるため）。

#[cfg(windows)]
pub fn quiet() {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumThreadWindows(thread: u32, each: unsafe extern "system" fn(*mut c_void, isize) -> i32, param: isize) -> i32;
        fn SetWindowFeedbackSetting(hwnd: *mut c_void, feedback: i32, flags: u32, size: u32, config: *const c_void) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThreadId() -> u32;
    }
    // FEEDBACK_PEN_BARRELVISUALIZATION・TAP・DOUBLETAP・PRESSANDHOLD・RIGHTTAP
    const PEN: std::ops::RangeInclusive<i32> = 2..=6;
    unsafe extern "system" fn each(hwnd: *mut c_void, _: isize) -> i32 {
        let off = 0i32;
        for f in PEN {
            // SAFETY: 列挙中の窓に、BOOL 1 つの設定を渡す（失敗しても、印が出るだけ）
            unsafe { SetWindowFeedbackSetting(hwnd, f, 0, 4, (&raw const off).cast()) };
        }
        1
    }
    // SAFETY: このスレッドの窓を数えるだけ。`each` は呼び出しの間だけ使われる
    unsafe { EnumThreadWindows(GetCurrentThreadId(), each, 0) };
}

#[cfg(not(windows))]
pub fn quiet() {}

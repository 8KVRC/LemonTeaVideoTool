//! ペンで触れたときに Windows が出す印（波紋・長押しの輪・右クリックの合図）を、このソフトの窓では出さない（描いている所に重なって見えるため）。

#[cfg(windows)]
pub fn quiet() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Controls::SetWindowFeedbackSetting;
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumThreadWindows;
    // FEEDBACK_PEN_BARRELVISUALIZATION・TAP・DOUBLETAP・PRESSANDHOLD・RIGHTTAP
    const PEN: std::ops::RangeInclusive<i32> = 2..=6;
    unsafe extern "system" fn each(hwnd: HWND, _: LPARAM) -> i32 {
        let off = 0i32;
        for f in PEN {
            // SAFETY: 列挙中の窓に、BOOL 1 つの設定を渡す（失敗しても、印が出るだけ）
            unsafe { SetWindowFeedbackSetting(hwnd, f, 0, 4, (&raw const off).cast()) };
        }
        1
    }
    // SAFETY: このスレッドの窓を数えるだけ。`each` は呼び出しの間だけ使われる
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), 0) };
}

#[cfg(not(windows))]
pub fn quiet() {}

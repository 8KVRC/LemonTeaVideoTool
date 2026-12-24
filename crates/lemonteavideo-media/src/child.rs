//! 作業用に起動した ffmpeg などを、このアプリと一緒に終わらせる。
//!
//! Windows では親が終わっても子のプロセスは残るので、作業中にアプリを閉じる・アプリが落ちると、見えない ffmpeg が GPU を使って動き続けた。
//! 「親が終わったら中のプロセスも終わらせる」ジョブを 1 つ作り、起動した子を入れる。
//! キューの画面・エクスプローラーのように、アプリを閉じても残したいものは入れない。

/// 子のプロセスを、このアプリと一緒に終わるようにする（できなくても作業は続ける）
#[cfg(windows)]
pub fn tie(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::*;
    // ジョブのハンドルはわざと閉じない（アプリが終わるときに Windows が閉じ、そのとき中のプロセスが終わる）
    static JOB: OnceLock<usize> = OnceLock::new();
    let job = *JOB.get_or_init(|| {
        // SAFETY: info は呼んでいる間生きていて、大きさも合っている
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32) == 0 {
                windows_sys::Win32::Foundation::CloseHandle(h);
                return 0;
            }
            h as usize
        }
    });
    if job != 0 {
        // SAFETY: どちらのハンドルも生きている
        unsafe { AssignProcessToJobObject(job as _, child.as_raw_handle() as _) };
    }
}

#[cfg(not(windows))]
pub fn tie(_child: &std::process::Child) {}

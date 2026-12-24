//! ほかのプロセスがまだ動いているかを調べる

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    fn GetExitCodeProcess(h: *mut std::ffi::c_void, code: *mut u32) -> i32;
    fn GetProcessTimes(h: *mut std::ffi::c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
}

const QUERY: u32 = 0x1000; // PROCESS_QUERY_LIMITED_INFORMATION

/// プロセス `pid` を開いて `f` を呼ぶ。開けなければ理由
fn with<T>(pid: u32, f: impl FnOnce(*mut std::ffi::c_void) -> T) -> std::io::Result<T> {
    // SAFETY: 開けたハンドルは閉じる。f は閉じる前に終わる
    unsafe {
        let h = OpenProcess(QUERY, 0, pid);
        if h.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let r = f(h);
        CloseHandle(h);
        Ok(r)
    }
}

fn still_active(h: *mut std::ffi::c_void) -> bool {
    const STILL_ACTIVE: u32 = 259;
    let mut code = 0u32;
    // SAFETY: h は開いているハンドル、code は書き込める
    unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE }
}

/// プロセス `pid` が動いているか（調べる権限がないものは、動いていないとみなす）
pub fn alive(pid: u32) -> bool {
    with(pid, still_active).unwrap_or(false)
}

/// プロセス `pid` が確かに終わっているか（調べる権限がないもの (管理者として起動したものなど) は、終わったとみなさない）
pub fn gone(pid: u32) -> bool {
    const ERROR_INVALID_PARAMETER: i32 = 87; // その番号のプロセスがない
    match with(pid, still_active) {
        Ok(active) => !active,
        Err(e) => e.raw_os_error() == Some(ERROR_INVALID_PARAMETER),
    }
}

/// プロセス `pid` の始まった時刻 (FILETIME)
pub fn started(pid: u32) -> Option<u64> {
    with(pid, |h| {
        let (mut a, mut b, mut c, mut d) = (0u64, 0u64, 0u64, 0u64);
        // SAFETY: h は開いているハンドル。FILETIME は 32 ビット 2 つの 8 バイトで、下の桁が先 (u64 と同じ並び)
        (unsafe { GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d) } != 0).then_some(a)
    })
    .ok()
    .flatten()
}

/// FILETIME (1601 年から 100 ナノ秒ごと) を 1970 年からのミリ秒にする
pub fn filetime_to_ms(t: u64) -> u64 {
    (t / 10_000).saturating_sub(11_644_473_600_000)
}

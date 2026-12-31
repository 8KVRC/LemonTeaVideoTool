//! ほかのプロセスがまだ動いているかを調べる

/// プロセス `pid` が動いているか（調べる権限がないものは、動いていないとみなす）
pub fn alive(pid: u32) -> bool {
    sys::active(pid).unwrap_or(false)
}

/// プロセス `pid` が確かに終わっているか（調べる権限がないもの (管理者として起動したものなど) は、終わったとみなさない）
pub fn gone(pid: u32) -> bool {
    match sys::active(pid) {
        Ok(active) => !active,
        Err(e) => e.raw_os_error() == Some(sys::NO_SUCH_PROCESS),
    }
}

/// プロセス `pid` の始まった時刻 (FILETIME)
pub fn started(pid: u32) -> Option<u64> {
    sys::started(pid)
}

/// 同じ番号の、別のプロセスと見分けるための値。動いている間は変わらない (Windows と macOS では始まった時刻。Linux の時刻は、
/// 時計を合わせ直すと変わるので、別のものから作る)
pub fn mark(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    return sys::mark(pid);
    #[cfg(not(target_os = "linux"))]
    started(pid)
}

/// FILETIME (1601 年から 100 ナノ秒ごと) を 1970 年からのミリ秒にする
pub fn filetime_to_ms(t: u64) -> u64 {
    (t / 10_000).saturating_sub(EPOCH_MS)
}

/// 1601 年から 1970 年までのミリ秒
const EPOCH_MS: u64 = 11_644_473_600_000;

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(h: *mut c_void, code: *mut u32) -> i32;
        fn GetProcessTimes(h: *mut c_void, created: *mut u64, exited: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn CloseHandle(h: *mut c_void) -> i32;
    }

    const QUERY: u32 = 0x1000; // PROCESS_QUERY_LIMITED_INFORMATION
    pub const NO_SUCH_PROCESS: i32 = 87; // ERROR_INVALID_PARAMETER

    /// プロセス `pid` を開いて `f` を呼ぶ。開けなければ理由
    fn with<T>(pid: u32, f: impl FnOnce(*mut c_void) -> T) -> std::io::Result<T> {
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

    pub fn active(pid: u32) -> std::io::Result<bool> {
        const STILL_ACTIVE: u32 = 259;
        with(pid, |h| {
            let mut code = 0u32;
            // SAFETY: h は開いているハンドル、code は書き込める
            unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE }
        })
    }

    pub fn started(pid: u32) -> Option<u64> {
        with(pid, |h| {
            let (mut a, mut b, mut c, mut d) = (0u64, 0u64, 0u64, 0u64);
            // SAFETY: h は開いているハンドル。FILETIME は 32 ビット 2 つの 8 バイトで、下の桁が先 (u64 と同じ並び)
            (unsafe { GetProcessTimes(h, &mut a, &mut b, &mut c, &mut d) } != 0).then_some(a)
        })
        .ok()
        .flatten()
    }
}

#[cfg(unix)]
mod sys {
    pub const NO_SUCH_PROCESS: i32 = libc::ESRCH;

    pub fn active(pid: u32) -> std::io::Result<bool> {
        // 0 と負の番号は、プロセスのまとまり (自分も入る) を指す
        let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0) else { return Err(std::io::Error::from_raw_os_error(NO_SUCH_PROCESS)) };
        // SAFETY: シグナル 0 は、あるかどうかを調べるだけで、何も送らない
        if unsafe { libc::kill(pid, 0) } == 0 { Ok(true) } else { Err(std::io::Error::last_os_error()) }
    }

    /// 1970 年からのミリ秒を FILETIME に
    fn filetime(ms: u64) -> u64 {
        (ms + super::EPOCH_MS) * 10_000
    }

    /// 始まったのが、OS の起動から何刻み目か (`/proc/<pid>/stat` の 22 番目)
    #[cfg(target_os = "linux")]
    fn ticks(pid: u32) -> Option<u64> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // 2 番目はかっこの付いた名前で、空白も入る。最後のかっこのあとから数える (次が 3 番目)
        stat.rsplit_once(')')?.1.split_ascii_whitespace().nth(22 - 3)?.parse().ok()
    }

    /// 刻みと、OS を起動するごとに変わる番号を混ぜたもの (FNV-1a)
    #[cfg(target_os = "linux")]
    pub fn mark(pid: u32) -> Option<u64> {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        Some(boot.trim().bytes().chain(ticks(pid)?.to_le_bytes()).fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)))
    }

    /// 刻みと、`/proc/stat` の btime (OS を起動した時刻の秒) から
    #[cfg(target_os = "linux")]
    pub fn started(pid: u32) -> Option<u64> {
        let ticks = ticks(pid)?;
        let boot: u64 = std::fs::read_to_string("/proc/stat").ok()?.lines().find_map(|l| l.strip_prefix("btime "))?.trim().parse().ok()?;
        // SAFETY: 設定を読むだけ
        let hz = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok().filter(|h| *h > 0)?;
        Some(filetime(boot * 1000 + ticks * 1000 / hz))
    }

    #[cfg(target_os = "macos")]
    pub fn started(pid: u32) -> Option<u64> {
        // SAFETY: info は、渡した大きさまで書き込める proc_bsdinfo
        let info = unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = std::mem::size_of_val(&info) as libc::c_int;
            (libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut libc::c_void, size) == size).then_some(info)?
        };
        Some(filetime(info.pbi_start_tvsec * 1000 + info.pbi_start_tvusec / 1000))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn started(_pid: u32) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive_and_just_started() {
        let me = std::process::id();
        assert!(alive(me) && !gone(me));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let at = filetime_to_ms(started(me).unwrap()) as i64;
        assert!((now - at).abs() < 10 * 60 * 1000, "始まった時刻 {at}、今 {now}");
        assert!(mark(me).is_some() && mark(me) == mark(me));
        // 別のプロセスとは違う (同時に始まったものでなければ)
        let mut c = if cfg!(windows) { std::process::Command::new("findstr") } else { std::process::Command::new("cat") };
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut c = c.args(if cfg!(windows) { &["x"][..] } else { &[] }).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).spawn().unwrap();
        let other = mark(c.id());
        let _ = c.kill();
        c.wait().unwrap();
        assert!(other.is_some() && other != mark(me));
    }

    #[test]
    fn an_ended_process_is_gone() {
        let mut c = if cfg!(windows) { std::process::Command::new("whoami") } else { std::process::Command::new("true") };
        let mut c = c.stdout(std::process::Stdio::null()).spawn().unwrap();
        c.wait().unwrap();
        let id = c.id();
        drop(c);
        assert!(!alive(id) && gone(id));
        assert!(!alive(0));
    }
}

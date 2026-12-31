//! 作業用に起動した ffmpeg などを、このアプリと一緒に終わらせる（`tie`）・別のスレッドから止める（`Killer`）。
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

/// Windows のジョブにあたるものは、Linux・macOS にはない（アプリが落ちると、入力をファイルから読む ffmpeg は最後まで動く。
/// 標準入力で受け取るものは、パイプが閉じて自分で終わる）。足すなら docs/PORTING.md の「子のプロセス」
#[cfg(not(windows))]
pub fn tie(_child: &std::process::Child) {}

/// 起動した子のプロセスを、別のスレッドから止めるためのもの（`Child` を持っているスレッドが、書き込みや待ちで止まっていても効く）
#[cfg(windows)]
pub struct Killer(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl Killer {
    pub fn new(child: &std::process::Child) -> Option<Killer> {
        use std::os::windows::io::AsHandle;
        child.as_handle().try_clone_to_owned().ok().map(Killer)
    }

    pub fn kill(&self) {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: 複製した、開いているプロセスのハンドル
        unsafe { windows_sys::Win32::System::Threading::TerminateProcess(self.0.as_raw_handle() as _, 1) };
    }
}

#[cfg(unix)]
pub struct Killer(libc::pid_t);

#[cfg(unix)]
impl Killer {
    pub fn new(child: &std::process::Child) -> Option<Killer> {
        child.id().try_into().ok().map(Killer)
    }

    pub fn kill(&self) {
        // SAFETY: info は書き込める siginfo_t。WNOWAIT なので、子の終わりは受け取らずに残る
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            // `Child::wait` で終わりを受け取ったあとの番号は、ほかのプロセスが使っていることがある。まだ自分の子のときだけ止める
            if libc::waitid(libc::P_PID, self.0 as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) == 0 {
                libc::kill(self.0, libc::SIGKILL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// 別のスレッドから止められる。終わりを受け取ったあとに呼んでも、何も起きない
    #[test]
    fn a_child_is_killed_from_another_thread() {
        // 標準入力が閉じるまで待つ、どの OS にもあるプログラム
        let mut cmd = if cfg!(windows) { Command::new("findstr") } else { Command::new("cat") };
        if cfg!(windows) {
            cmd.arg("x");
        }
        let mut c = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        assert!(c.try_wait().unwrap().is_none(), "待たずに終わった");
        let k = Killer::new(&c).unwrap();
        let k = std::thread::spawn(move || {
            k.kill();
            k
        })
        .join()
        .unwrap();
        let t = std::time::Instant::now();
        while c.try_wait().unwrap().is_none() {
            assert!(t.elapsed().as_secs() < 10, "止まらない");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!c.wait().unwrap().success());
        k.kill();
    }
}

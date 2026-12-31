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

/// Windows のジョブにあたるものは、Linux・macOS にはないので、覚えておいて、このアプリが終わるときに止める。
/// このアプリが落ちたときは止まらない（docs/PORTING.md の「子のプロセス」）
#[cfg(unix)]
pub fn tie(child: &std::process::Child) {
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    extern "C" fn end() {
        end_all();
    }
    AT_EXIT.call_once(|| {
        // SAFETY: end は、引数のない C の関数で、パニックしない
        unsafe { libc::atexit(end) };
    });
    let mut k = KIDS.lock().unwrap_or_else(|e| e.into_inner());
    // 終わりを受け取ったものは外す
    k.retain(Killer::ours);
    k.extend(Killer::new(child));
}

#[cfg(unix)]
static KIDS: std::sync::Mutex<Vec<Killer>> = std::sync::Mutex::new(Vec::new());

/// `tie` で入れた子を、今すべて止める。後始末 (`atexit`) を動かさずに終わるときに、その前に呼ぶ（終わる合図で終わるときと、
/// `lemonteavideo_plugin::live::quit`）。Windows では、どう終わっても止まるので、何もしない
#[cfg(windows)]
pub fn end_all() {}

#[cfg(unix)]
pub fn end_all() {
    if let Ok(k) = KIDS.try_lock() {
        k.iter().for_each(Killer::kill);
    }
}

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

    /// まだ自分の子か。`Child::wait` で終わりを受け取ったあとの番号は、ほかのプロセスが使っていることがある
    fn ours(&self) -> bool {
        // SAFETY: info は書き込める siginfo_t。WNOWAIT なので、子の終わりは受け取らずに残る
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, self.0 as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) == 0
        }
    }

    pub fn kill(&self) {
        if self.ours() {
            // SAFETY: 自分の子の番号に、終わらせる合図を送るだけ
            unsafe { libc::kill(self.0, libc::SIGKILL) };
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

    /// アプリが終わると、入れた子も終わる。この試験のプログラムをもう 1 つ動かして、アプリの代わりにする
    #[test]
    fn a_tied_child_ends_with_the_app() {
        const ROLE: &str = "LTV_TEST_TIED_CHILD";
        // 放っておくと 60 秒動くもの
        let long = || {
            let mut c = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
            if cfg!(windows) { c.args(["-n", "60", "127.0.0.1"]) } else { c.arg("60") }.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            c
        };
        if std::env::var_os(ROLE).is_some() {
            let c = long().spawn().unwrap();
            tie(&c);
            println!("child={}", c.id());
            return;
        }
        let began = std::time::Instant::now();
        let o = Command::new(std::env::current_exe().unwrap()).args(["--exact", "child::tests::a_tied_child_ends_with_the_app", "--nocapture"]).env(ROLE, "1").output().unwrap();
        // Windows では、子が標準出力の口も受け継ぐので、残っていれば、自分で終わるまで (60 秒) 戻ってこない
        assert!(began.elapsed().as_secs() < 30, "子が残っていて、戻ってこなかった");
        let text = String::from_utf8_lossy(&o.stdout);
        let pid: u32 = text.split("child=").nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse().ok()).unwrap_or_else(|| panic!("{text}"));
        let alive = || {
            let mut c = if cfg!(windows) { Command::new("tasklist") } else { Command::new("ps") };
            let o = if cfg!(windows) { c.args(["/nh", "/fi", &format!("PID eq {pid}")]) } else { c.args(["-o", "stat=,comm=", "-p", &pid.to_string()]) }.output().unwrap();
            let s = String::from_utf8_lossy(&o.stdout).to_ascii_lowercase();
            // 終わりを受け取られていないだけのもの (Z) は、終わっている
            (s.contains("ping") || s.contains("sleep")) && !s.trim_start().starts_with('z')
        };
        let t = std::time::Instant::now();
        while alive() {
            assert!(t.elapsed().as_secs() < 10, "子が残っている ({pid})");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

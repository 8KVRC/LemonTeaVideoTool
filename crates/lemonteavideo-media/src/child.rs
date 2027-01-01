//! 作業用に起動した ffmpeg などを、このアプリと一緒に終わらせる（`tie`）・別のスレッドから止める（`Killer`）・メモリと時間の上限を付けて試す（`succeeds_within`）。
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

/// `cmd` を動かして、成功して終わるかを見る。終わらなければ `limit` で止め、メモリは `memory` バイトより多く使わせない（それより多い分は確保できず、
/// たいていは落ちる）。どちらも失敗で、`Err` はその理由と、標準エラーのはじめの行（記録用。画面には出さない）。`Ok` は、いちばん多く使った
/// メモリの量（バイト。分からなければ 0）。
///
/// 使えるかどうかを試すだけのときに。GPU のドライバーの中で止まったり、メモリを使い切るまでふくらみ続けたりするものがある（`master::fit`）。
/// メモリの上限は Windows だけ（コミットの量）。Linux・macOS では、時間だけを見る
pub fn succeeds_within(cmd: &mut std::process::Command, memory: u64, limit: std::time::Duration) -> Result<u64, String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("起動できない ({e})"))?;
    #[cfg(windows)]
    let fence = Fence::new(&child, memory);
    #[cfg(not(windows))]
    let fence: Option<()> = None;
    if fence.is_none() {
        tie(&child);
    }
    let (tell, said) = std::sync::mpsc::channel();
    if let Some(mut e) = child.stderr.take() {
        std::thread::spawn(move || {
            let (mut all, mut buf) = (Vec::new(), [0; 4096]);
            while let Ok(n @ 1..) = e.read(&mut buf) {
                // 残すのははじめだけでも、最後まで読む（読まないと、相手が書けずに止まる）
                if all.len() < 16 << 10 {
                    all.extend_from_slice(&buf[..n]);
                }
            }
            let _ = tell.send(all);
        });
    }
    let begin = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if begin.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => break None,
        }
    };
    #[cfg(windows)]
    let used = fence.as_ref().map_or(0, Fence::peak);
    #[cfg(not(windows))]
    let used = 0;
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    let spent = if used > 0 { format!("。メモリ {:.1} GB (上限 {:.1} GB)", gb(used), gb(memory)) } else { String::new() };
    let words = || {
        let all = said.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
        let all = String::from_utf8_lossy(&all);
        all.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).map(|l| format!(" / {}", l.chars().take(200).collect::<String>())).collect::<String>()
    };
    let Some(status) = ended else {
        let _ = child.kill();
        // ドライバーの中で止まっていると、止めても終わらないことがあるので、いつまでも待たない
        let asked = Instant::now();
        while matches!(child.try_wait(), Ok(None)) && asked.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        return Err(format!("{} 秒で終わらなかった{spent}{}", limit.as_secs(), words()));
    };
    // 上限に当たっても、足りないまま進んで「成功」で終わるものがありえる。本番には上限がないので、使えるとはみなさない
    if status.success() && used < memory / 100 * 95 { Ok(used) } else { Err(format!("{status}{spent}{}", words())) }
}

/// 子のプロセスを 1 つだけ入れる、メモリの上限の付いたジョブ。上限を超える分は確保できずに失敗する（落ちても、エラーの窓は出さない）。
/// 閉じると、中のプロセスも終わる
#[cfg(windows)]
struct Fence(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Fence {
    fn new(child: &std::process::Child, memory: u64) -> Option<Fence> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: info は呼んでいる間生きていて、大きさも合っている。子のハンドルも生きている
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let job = Fence(job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            info.ProcessMemoryLimit = memory as usize;
            let set = SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);
            (set != 0 && AssignProcessToJobObject(job.0, child.as_raw_handle() as _) != 0).then_some(job)
        }
    }

    /// 中のプロセスが、いちばん多く使った量（バイト）。終わったあとでも読める
    fn peak(&self) -> u64 {
        use windows_sys::Win32::System::JobObjects::*;
        // SAFETY: info は書き込めて、大きさも合っている。ジョブのハンドルは開いている
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let size = std::mem::size_of_val(&info) as u32;
            let got = QueryInformationJobObject(self.0, JobObjectExtendedLimitInformation, &mut info as *mut _ as *mut _, size, std::ptr::null_mut());
            if got != 0 { info.PeakProcessMemoryUsed as u64 } else { 0 }
        }
    }
}

#[cfg(windows)]
impl Drop for Fence {
    fn drop(&mut self) {
        // SAFETY: `new` で作った、まだ閉じていないハンドル
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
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

    /// 試すだけのものは、終わらなければ時間で、ふくらみ続ければメモリの上限で止まり、どちらも失敗になる。
    /// この試験のプログラムをもう 1 つ動かして、試すものの代わりにする
    #[test]
    fn a_trial_is_fenced_in() {
        const ROLE: &str = "LTV_TEST_TRIAL";
        if let Ok(role) = std::env::var(ROLE) {
            match role.as_str() {
                "fine" => {}
                "hangs" => std::thread::sleep(std::time::Duration::from_secs(60)),
                "says" => {
                    eprintln!("\n  だめな理由\n{}", "あ".repeat(100_000));
                    std::process::exit(3);
                }
                // 32 MB ずつ、768 MB まで
                _ => drop((0..24).map(|i| std::hint::black_box(vec![i as u8 + 1; 32 << 20])).collect::<Vec<_>>()),
            }
            return;
        }
        let run = |role: &str, memory: u64, secs: u64| {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "child::tests::a_trial_is_fenced_in", "--nocapture"]).env(ROLE, role);
            succeeds_within(&mut c, memory, std::time::Duration::from_secs(secs))
        };
        let used = run("fine", 1 << 30, 30).unwrap();
        assert!(used < 1 << 30 && (used > 0) == cfg!(windows), "{used}");
        let began = std::time::Instant::now();
        let why = run("hangs", 1 << 30, 1).unwrap_err();
        assert!(why.starts_with("1 秒で終わらなかった") && began.elapsed().as_secs() < 20, "{why}");
        let used = run("grows", 4 << 30, 60).expect("上限より少なければ、止めない");
        assert!(used > 768 << 20 || !cfg!(windows), "{used}");
        // たくさん書くものでも止まらず、はじめの行が残る
        let why = run("says", 1 << 30, 30).unwrap_err();
        assert!(why.contains(" / だめな理由 / ああ") && why.chars().count() < 400, "{why}");
        if cfg!(windows) {
            let why = run("grows", 384 << 20, 60).unwrap_err();
            assert!(why.contains("(上限 0.4 GB)"), "{why}");
        }
        assert!(succeeds_within(&mut Command::new("ltv_no_such_program"), 1 << 30, std::time::Duration::from_secs(1)).is_err());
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

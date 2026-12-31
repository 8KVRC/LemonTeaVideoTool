//! 書き出しや変換の間、PC が自動でスリープしないようにする。Windows は CPU やディスクの使用を操作とみなさないので、長い書き出しを置いて離れると、
//! 途中でスリープする。画面の消灯は、`Awake::screen` のときだけ止める

/// 持っている間、自動のスリープを止める（作ったスレッドで持ち続けること）。
/// Linux は `systemd-inhibit`、macOS は `caffeinate` を動かしておく（どちらも、このアプリが終われば自分で終わる）。なければ何もしない
pub struct Awake(#[cfg(not(windows))] Option<std::process::Child>);

impl Awake {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Awake {
        Awake::with(false)
    }

    /// 画面が消えるのも止める（画面の文を読む間など、マウスもキーボードも長く触らないとき）
    pub fn screen() -> Awake {
        Awake::with(true)
    }

    fn with(#[allow(unused)] screen: bool) -> Awake {
        #[cfg(windows)]
        // SAFETY: 値だけの呼び出し
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | if screen { ES_DISPLAY_REQUIRED } else { 0 });
            Awake()
        }
        #[cfg(not(windows))]
        Awake(keeper(screen).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok())
    }
}

/// スリープを止めておくコマンド（このプロセスが終わるまで続く）
#[cfg(not(windows))]
fn keeper(screen: bool) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    let me = std::process::id().to_string();
    let mut c;
    if cfg!(target_os = "macos") {
        c = std::process::Command::new("caffeinate");
        c.args(if screen { &["-i", "-d"][..] } else { &["-i"] }).args(["-w", &me]);
    } else {
        // 画面が消えるのも、idle に入る
        c = std::process::Command::new("systemd-inhibit");
        c.arg(if screen { "--what=sleep:idle" } else { "--what=sleep" }).args(["--mode=block", "--who=LemonTea Video Tool", "--why=書き出し・変換", "tail", "-f", "/dev/null"]).arg(format!("--pid={me}"));
    }
    c.process_group(0);
    c
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: 値だけの呼び出し
        unsafe {
            use windows_sys::Win32::System::Power::{ES_CONTINUOUS, SetThreadExecutionState};
            SetThreadExecutionState(ES_CONTINUOUS);
        }
        #[cfg(not(windows))]
        if let Some(c) = &mut self.0 {
            // systemd-inhibit の動かしている tail も一緒に（`keeper` で、別のまとまりにしてある）
            // SAFETY: まだ終わりを受け取っていない、自分の子のまとまりに、合図を送るだけ
            unsafe { libc::killpg(c.id() as libc::pid_t, libc::SIGTERM) };
            let _ = c.wait();
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    /// 持っている間は動いていて、放すと終わる（コマンドのない PC では、何も起きない）
    #[test]
    fn the_keeper_lives_only_while_held() {
        for screen in [false, true] {
            let mut a = Awake::with(screen);
            std::thread::sleep(std::time::Duration::from_millis(300));
            // systemd の動いていない所（コンテナなど）では、すぐに終わる。そのときも、放すのに困らない
            let running = a.0.as_mut().map(|c| c.try_wait().unwrap().is_none());
            println!("画面 {screen}: 動いている {running:?}");
            if cfg!(target_os = "macos") {
                assert_eq!(running, Some(true));
            }
            drop(a);
        }
    }
}

//! 書き出しや変換の間、PC が自動でスリープしないようにする。Windows は CPU やディスクの使用を操作とみなさないので、長い書き出しを置いて離れると、
//! 途中でスリープする。画面の消灯は、`Awake::screen` のときだけ止める

/// 持っている間、自動のスリープを止める（作ったスレッドで持ち続けること）。
/// Linux は `systemd-inhibit`（GNOME では `gnome-session-inhibit` も）、macOS は `caffeinate` を動かしておく（どれも、このアプリが終われば自分で終わる）。なければ何もしない
pub struct Awake(#[cfg(not(windows))] Vec<std::process::Child>);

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
        Awake(keepers(screen, std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_uppercase().split(':').any(|d| d == "GNOME"))).iter_mut().filter_map(|c| c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok()).collect())
    }
}

/// スリープを止めておくコマンド（このプロセスが終わるまで続く）
#[cfg(not(windows))]
fn keepers(screen: bool, gnome: bool) -> Vec<std::process::Command> {
    use std::os::unix::process::CommandExt;
    let me = std::process::id().to_string();
    let mut all = Vec::new();
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("caffeinate");
        c.args(if screen { &["-i", "-d"][..] } else { &["-i"] }).args(["-w", &me]);
        all.push(c);
    } else {
        // （どちらも、続いている間だけ止めておくコマンドを渡す。`tail` は、このプロセスが終わると終わる）
        let wait = ["tail".to_string(), "-f".into(), "/dev/null".into(), format!("--pid={me}")];
        // 画面が消えるのも、idle に入る
        let mut c = std::process::Command::new("systemd-inhibit");
        c.arg(if screen { "--what=sleep:idle" } else { "--what=sleep" }).args(["--mode=block", "--who=LemonTea Video Tool", "--why=書き出し・変換"]).args(&wait);
        all.push(c);
        // GNOME が、触っていないときに自分で掛けるスリープは、GNOME の方に頼まないと止まらない
        if gnome {
            let mut c = std::process::Command::new("gnome-session-inhibit");
            c.args(["--inhibit", if screen { "suspend:idle" } else { "suspend" }, "--reason", "書き出し・変換"]).args(&wait);
            all.push(c);
        }
    }
    all.iter_mut().for_each(|c| _ = c.process_group(0));
    all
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
        for c in &mut self.0 {
            // systemd-inhibit などの動かしている tail も一緒に（`keepers` で、別のまとまりにしてある）
            // SAFETY: まだ終わりを受け取っていない、自分の子のまとまりに、合図を送るだけ
            unsafe { libc::killpg(c.id() as libc::pid_t, libc::SIGTERM) };
            let _ = c.wait();
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    /// GNOME では、GNOME にも頼む
    #[test]
    fn gnome_is_asked_too() {
        let all = |gnome| keepers(false, gnome).iter().map(|c| c.get_program().to_string_lossy().into_owned()).collect::<Vec<_>>();
        if cfg!(target_os = "macos") {
            assert_eq!(all(true), ["caffeinate"]);
        } else {
            assert_eq!((all(false), all(true)), (vec!["systemd-inhibit".to_string()], vec!["systemd-inhibit".to_string(), "gnome-session-inhibit".into()]));
        }
    }

    /// 持っている間は動いていて、放すと終わる（コマンドのない PC では、何も起きない）
    #[test]
    fn the_keeper_lives_only_while_held() {
        for screen in [false, true] {
            let mut a = Awake::with(screen);
            std::thread::sleep(std::time::Duration::from_millis(300));
            // systemd の動いていない所（コンテナなど）では、すぐに終わる。そのときも、放すのに困らない
            let running = a.0.first_mut().map(|c| c.try_wait().unwrap().is_none());
            println!("画面 {screen}: 動いている {running:?}");
            if cfg!(target_os = "macos") {
                assert_eq!(running, Some(true));
            }
            drop(a);
        }
    }
}

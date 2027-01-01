//! 本当に落として、レポートが残るかを確かめる (自分をもう一度起動して、その中で落とす)

use lemonteavideo_media::crash;
use std::process::Command;

/// 落ちるほう。ふつうに流したときは何もしない
#[test]
fn falls_when_told() {
    if std::env::var_os("LEMONTEAVIDEO_CRASH_TEST").is_none() {
        return;
    }
    #[cfg(windows)]
    // SAFETY: このプロセスでは、落ちたときの Windows の窓を出さない
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        // SEM_FAILCRITICALERRORS と SEM_NOGPFAULTERRORBOX
        SetErrorMode(1 | 2);
    }
    crash::install("試験");
}

#[test]
fn every_way_of_falling_leaves_a_report() {
    let mut ways = vec![("panic", "試験用のパニック"), ("access", if cfg!(windows) { "アクセス違反" } else { "SIG" }), ("abort", if cfg!(windows) { "abort" } else { "SIGABRT" })];
    if cfg!(unix) {
        ways.push(("sent", "SIGSEGV"));
    }
    for (how, want) in ways {
        let t = std::time::Instant::now();
        let d = std::env::temp_dir().join(format!("ltv_crash_{how}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", "falls_when_told", "--nocapture"]).env("LEMONTEAVIDEO_CRASH_TEST", how).env("LEMONTEAVIDEO_CRASH_DIR", &d).output().unwrap();
        assert!(!out.status.success(), "{how}: 落ちていない");
        eprintln!("{how}: {:?} で終わった", t.elapsed());
        // すぐに、OS の決まりどおりに終わる (コアダンプの対象のまま)。10 秒かかるのは、固まって見張りが終わらせたとき
        #[cfg(unix)]
        if how != "panic" {
            assert!(t.elapsed().as_secs() < 9, "{how}: {:?}", t.elapsed());
            use std::os::unix::process::ExitStatusExt;
            let s = out.status.signal();
            let ok: &[i32] = if how == "abort" { &[libc::SIGABRT] } else { &[libc::SIGSEGV, libc::SIGBUS] };
            assert!(s.is_some_and(|s| ok.contains(&s)), "{how}: {:?}", out.status);
        }
        let files: Vec<_> = std::fs::read_dir(&d).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        assert_eq!(files.len(), 1, "{how}: {files:?} {}", String::from_utf8_lossy(&out.stderr));
        let s = std::fs::read_to_string(&files[0]).unwrap();
        eprintln!("== {how}\n{}", s.lines().take(22).collect::<Vec<_>>().join("\n"));
        for w in [want, "機能: 試験", "OS: ", "組み立てた対象: ", "CPU: ", "メモリ: ", "呼び出しの流れ"] {
            assert!(s.contains(w), "{how}: {w} がない\n{s}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}

//! プラグインの「メインのスレッド」。
//!
//! 作る・壊す・状態の出し入れ・有効にする・画面は、どのプラグインも、ここの 1 本のスレッドで行う（CLAP の [main-thread]、VST3 の UI のスレッド。
//! 最初に触ったスレッドを「メイン」と決めてしまうものが多いので、画面ごとに分けない）。プラグインの窓も、ここのメッセージの輪で動く。
//!
//! 仕事は、いちばん外側の輪でだけ行う: プラグインが出したメニューやファイルの選択の間に実体を壊すと落ちるので、閉じるまで待つ。
//! 急ぎの呼び出し（CLAP の on_main_thread）だけは、その間にも応える

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::ThreadId;
use std::time::Duration;

type Job = Box<dyn FnOnce() + Send>;

struct Desk {
    jobs: Mutex<VecDeque<Job>>,
    id: ThreadId,
    /// 起こすための、見えない窓
    bell: usize,
}

static DESK: OnceLock<Desk> = OnceLock::new();

fn desk() -> &'static Desk {
    DESK.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("plugin-main".into()).stack_size(8 << 20).spawn(move || imp::run(tx)).expect("thread");
        let bell = rx.recv().expect("thread");
        Desk { jobs: Mutex::default(), id: bell.0, bell: bell.1 }
    })
}

/// 1 度でも使ったか
pub fn started() -> bool {
    DESK.get().is_some()
}

/// 今のスレッドが「メインのスレッド」か
pub fn here() -> bool {
    DESK.get().is_some_and(|d| d.id == std::thread::current().id())
}

/// 頼む（待たない）
pub fn post(f: impl FnOnce() + Send + 'static) {
    let d = desk();
    d.jobs.lock().unwrap().push_back(Box::new(f));
    imp::ring(d.bell, false);
}

/// 頼んで、終わるのを待つ（`wait` を過ぎたら None。仕事そのものは、あとで行われる）
pub fn ask<T: Send + 'static>(wait: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if here() {
        return Some(f());
    }
    let (tx, rx) = mpsc::channel();
    post(move || drop(tx.send(f())));
    rx.recv_timeout(wait).ok()
}

/// 急ぎの呼び出しが来たと知らせる（どのスレッドからでも）
pub fn poke() {
    if let Some(d) = DESK.get() {
        imp::ring(d.bell, true);
    }
}

/// たまっている仕事を、順番に
fn work() {
    loop {
        let Some(j) = desk().jobs.lock().unwrap().pop_front() else { return };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(j)).is_err() {
            eprintln!("プラグインの処理でエラーが起きました (panic)");
        }
    }
}

/// 定期に見る間隔（ミリ秒）
const TICK: u32 = 30;

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Ole::OleInitialize;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WAKE: u32 = WM_APP + 1;
    const URGENT: u32 = WM_APP + 2;

    pub fn ring(bell: usize, urgent: bool) {
        unsafe { PostMessageW(bell as HWND, if urgent { URGENT } else { WAKE }, 0, 0) };
    }

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == URGENT {
            crate::live::urgent();
            return 0;
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    pub fn run(tx: mpsc::Sender<(ThreadId, usize)>) {
        // SAFETY: この窓とメッセージの輪は、このスレッドだけが使う
        unsafe {
            // ドラッグ & ドロップなどを使うプラグインのために
            OleInitialize(std::ptr::null());
            let name: Vec<u16> = "LemonTeaVideoPluginMain\0".encode_utf16().collect();
            let inst = GetModuleHandleW(std::ptr::null());
            let c = WNDCLASSW { style: 0, lpfnWndProc: Some(proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: std::ptr::null_mut(), hCursor: std::ptr::null_mut(), hbrBackground: std::ptr::null_mut(), lpszMenuName: std::ptr::null(), lpszClassName: name.as_ptr() };
            RegisterClassW(&c);
            let bell = CreateWindowExW(0, name.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), inst, std::ptr::null());
            SetTimer(bell, 1, TICK, None);
            let _ = tx.send((std::thread::current().id(), bell as usize));
            let mut m: MSG = std::mem::zeroed();
            loop {
                work();
                // 0 は、プラグインが間違えて送った終わりの合図（輪は続ける）
                if GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) <= 0 {
                    continue;
                }
                if m.message == WM_TIMER && m.hwnd == bell {
                    let _ = std::panic::catch_unwind(crate::live::tick);
                    continue;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::sync::Condvar;

    static BELL: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

    pub fn ring(_: usize, _: bool) {
        *BELL.0.lock().unwrap() = true;
        BELL.1.notify_all();
    }

    pub fn run(tx: mpsc::Sender<(ThreadId, usize)>) {
        let _ = tx.send((std::thread::current().id(), 0));
        loop {
            work();
            let _ = std::panic::catch_unwind(|| {
                crate::live::urgent();
                crate::live::tick();
            });
            let g = BELL.0.lock().unwrap();
            let mut g = BELL.1.wait_timeout_while(g, Duration::from_millis(TICK as u64), |rung| !*rung).unwrap().0;
            *g = false;
        }
    }
}

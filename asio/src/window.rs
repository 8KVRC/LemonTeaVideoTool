// SPDX-License-Identifier: GPL-3.0-only
//! 窓とスレッド: ドライバーは、設定画面などの窓を、読み込んだスレッドに作ることがある

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{BOOL, w};

/// 自動で戻る合図
pub struct Event(HANDLE);

// SAFETY: Windows のイベントは、どのスレッドから使ってもよい
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    pub fn new() -> Event {
        // SAFETY: 引数は、どれも既定のもの
        Event(unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) })
    }

    pub fn set(&self) {
        unsafe { SetEvent(self.0) };
    }

    pub fn wait(&self) {
        unsafe { WaitForSingleObject(self.0, INFINITE) };
    }
}

/// 始めのスレッドを起こす
pub static WAKE: LazyLock<Event> = LazyLock::new(Event::new);

/// COM を使えるようにして、窓の持ち主になる見えない窓を作り、`f` を動かす
pub fn with_window<T>(f: impl FnOnce(HWND) -> T) -> T {
    // SAFETY: 窓の種類は、Windows にはじめからあるもの
    unsafe {
        CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let none = std::ptr::null_mut();
        let window = CreateWindowExW(0, w!("STATIC"), w!("LemonTea Video Tool for ASIO"), WS_POPUP, 0, 0, 0, 0, none, none, none, std::ptr::null());
        let r = f(window);
        DestroyWindow(window);
        CoUninitialize();
        r
    }
}

/// `WAKE` か、窓へのことづけか、`ms` ミリ秒を待つ。窓へのことづけは済ませる
pub fn wait(ms: u32) {
    // SAFETY: m は書ける
    unsafe {
        MsgWaitForMultipleObjects(1, &WAKE.0, 0, ms, QS_ALLINPUT);
        let mut m: MSG = std::mem::zeroed();
        while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
}

/// このプログラムを、裏の処理として遅くしない (窓のないプログラムなので、Windows に、省電力のために遅くしてよいものと見られることがある)
pub fn stay_fast() {
    let s = PROCESS_POWER_THROTTLING_STATE { Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION, ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, StateMask: 0 };
    // SAFETY: s は、呼んでいる間生きていて、大きさも合っている
    unsafe {
        SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        SetProcessInformation(GetCurrentProcess(), ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), size_of_val(&s) as u32);
    }
}

/// このスレッドを、音のために優先してもらう
pub fn boost() {
    let mut task = 0;
    // SAFETY: task は書ける
    unsafe {
        if AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task).is_null() {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
    }
}

/// このプログラムの、見えている窓 (ドライバーの設定画面)
pub fn windows() -> Vec<usize> {
    unsafe extern "system" fn each(w: HWND, all: LPARAM) -> BOOL {
        let mut id = 0;
        // SAFETY: all は、下で渡した Vec
        unsafe {
            GetWindowThreadProcessId(w, &mut id);
            if id == std::process::id() && IsWindowVisible(w) != 0 {
                (*(all as *mut Vec<usize>)).push(w as usize);
            }
        }
        1
    }
    let mut all: Vec<usize> = Vec::new();
    unsafe { EnumWindows(Some(each), &mut all as *mut _ as LPARAM) };
    all
}

/// ドライバーの設定画面を閉じる
pub fn close_windows() {
    for w in windows() {
        // SAFETY: もうない窓なら、何も起きない
        unsafe { PostMessageW(w as HWND, WM_CLOSE, 0, 0) };
    }
}

/// これから出る窓を、前に出す (本体とは別のプログラムの窓なので、そのままでは、本体の後ろに隠れることがある)。戻りは、出たら true になる
pub fn raise() -> Arc<AtomicBool> {
    let (before, seen) = (windows(), Arc::new(AtomicBool::new(false)));
    let s = seen.clone();
    std::thread::spawn(move || {
        for _ in 0..60 {
            if let Some(w) = windows().into_iter().find(|w| !before.contains(w)) {
                s.store(true, Relaxed);
                unsafe { SetForegroundWindow(w as HWND) };
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    seen
}

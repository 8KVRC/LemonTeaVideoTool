//! クリップボードの文字 (CF_UNICODETEXT)
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;

const CF_UNICODETEXT: u32 = 13;

/// 開けたときだけ中を行う (ほかのアプリが使っていれば少し待つ)
fn with<R>(f: impl FnOnce() -> R) -> Option<R> {
    for _ in 0..10 {
        // SAFETY: 開けたら、必ず閉じる
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            let r = f();
            unsafe { CloseClipboard() };
            return Some(r);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    None
}

pub fn get() -> Option<String> {
    with(|| unsafe {
        // SAFETY: h は閉じるまで生きている。中の文字は 0 で終わる
        let h = GetClipboardData(CF_UNICODETEXT);
        let p = (!h.is_null()).then(|| GlobalLock(h)).filter(|p| !p.is_null())? as *const u16;
        let most = GlobalSize(h) / 2;
        let n = (0..most).position(|i| *p.add(i) == 0).unwrap_or(most);
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n)).replace("\r\n", "\n");
        GlobalUnlock(h);
        Some(s)
    })?
}

pub fn set(text: &str) {
    let w: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    with(|| unsafe {
        // SAFETY: 渡した後のメモリは OS のもの。渡せなければ返す
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if h.is_null() {
            return;
        }
        let p = GlobalLock(h) as *mut u16;
        if !p.is_null() {
            p.copy_from_nonoverlapping(w.as_ptr(), w.len());
            GlobalUnlock(h);
        }
        if p.is_null() || SetClipboardData(CF_UNICODETEXT, h).is_null() {
            GlobalFree(h);
        }
    });
}

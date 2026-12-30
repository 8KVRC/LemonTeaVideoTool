//! プラグインの画面の窓（メインのスレッドだけが使う）。
//!
//! - 拡大: 今の画面の倍率をプラグインに伝える。受け付けないプラグインの窓は、Windows に拡大してもらう（小さいままにしない）
//! - 重なり: 本体の窓を触っても、プラグインの窓は隠れない（本体のすぐ上に置く）。ほかのアプリや、ファイルを選ぶ窓の上には出ない

use super::{Body, Live};
use crate::Result;
use crate::clap_abi::*;
use crate::vst3::{plug_frame, query, rel};
use crate::vst3_abi::*;
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// 撮った画像（RGBA）
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct Pane {
    hwnd: HWND,
    owner: u64,
    live: Weak<Live>,
    /// VST3 の画面と、大きさの変更を受ける口
    view: *mut c_void,
    frame: *mut c_void,
    resizable: bool,
    /// プラグインが拡大できず、Windows に任せている
    scaled: bool,
    /// 大きさを、こちらから変えている（返ってくる知らせを、プラグインに戻さない）
    busy: Cell<bool>,
}

thread_local! {
    static PANES: RefCell<Vec<Rc<Pane>>> = const { RefCell::new(Vec::new()) };
    /// 重なりを直したときの、前面の窓
    static FRONT: Cell<usize> = const { Cell::new(0) };
}

fn of(hwnd: HWND) -> Option<Rc<Pane>> {
    PANES.with_borrow(|p| p.iter().find(|p| p.hwnd == hwnd).cloned())
}

fn find(live: &Live) -> Option<Rc<Pane>> {
    PANES.with_borrow(|p| p.iter().find(|p| p.owner == live.id).cloned())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn client(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right, r.bottom)
}

impl Pane {
    /// 窓の中身の大きさを、プラグインに伝える
    fn fit(&self, live: &Live) {
        let (w, h) = client(self.hwnd);
        if w <= 0 || h <= 0 || self.busy.get() {
            return;
        }
        match &live.body {
            Body::Clap(c) => {
                let Some(g) = c.0.gui else { return };
                let (mut x, mut y) = (w as u32, h as u32);
                unsafe {
                    if let Some(f) = g.adjust_size {
                        f(c.0.p, &mut x, &mut y);
                    }
                    if let Some(f) = g.set_size {
                        f(c.0.p, x, y);
                    }
                }
            }
            Body::Vst3(_) => unsafe {
                (vtbl::<IPlugViewVtbl>(self.view).onSize)(self.view, &mut ViewRect { left: 0, top: 0, right: w, bottom: h });
            },
        }
    }

    /// 窓の中身を、プラグインの求める大きさに
    fn resize(&self, w: i32, h: i32) {
        self.busy.set(true);
        crate::window::resize_client(self.hwnd as usize, w, h);
        self.busy.set(false);
    }

    /// 動かしている途中の大きさ `r`（枠も含む）を、プラグインの受け付ける大きさに直す
    fn limit(&self, live: &Live, r: &mut RECT) {
        let (mut full, (cw, ch)) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, client(self.hwnd));
        unsafe { GetWindowRect(self.hwnd, &mut full) };
        let (ex, ey) = (full.right - full.left - cw, full.bottom - full.top - ch);
        let (w, h) = ((r.right - r.left - ex).max(1), (r.bottom - r.top - ey).max(1));
        let (w, h) = match &live.body {
            Body::Clap(c) => {
                let (mut x, mut y) = (w as u32, h as u32);
                match c.0.gui.and_then(|g| g.adjust_size) {
                    Some(f) if unsafe { f(c.0.p, &mut x, &mut y) } => (x as i32, y as i32),
                    _ => (w, h),
                }
            }
            Body::Vst3(_) => {
                let mut v = ViewRect { left: 0, top: 0, right: w, bottom: h };
                if unsafe { (vtbl::<IPlugViewVtbl>(self.view).checkSizeConstraint)(self.view, &mut v) } == kResultOk { (v.right - v.left, v.bottom - v.top) } else { (w, h) }
            }
        };
        (r.right, r.bottom) = (r.left + w + ex, r.top + h + ey);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let pane = of(h).and_then(|p| Some((p.live.upgrade()?, p)));
    if let Some((live, p)) = pane {
        match m {
            WM_CLOSE => {
                // 窓は、いちばん外側の輪で片付ける
                let live = Arc::downgrade(&live);
                super::desk::post(move || {
                    if let Some(l) = live.upgrade() {
                        l.close();
                    }
                });
                return 0;
            }
            WM_SIZE if p.resizable && w as u32 != SIZE_MINIMIZED => p.fit(&live),
            WM_SIZING if p.resizable => {
                p.limit(&live, unsafe { &mut *(l as *mut RECT) });
                return 1;
            }
            WM_DPICHANGED if !p.scaled => {
                scale(&live, p.view, (w & 0xFFFF) as f64 / 96.0);
                let r = unsafe { &*(l as *const RECT) };
                unsafe { SetWindowPos(h, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE) };
                return 0;
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// 画面の倍率を伝える。受け付けたら true
fn scale(live: &Live, view: *mut c_void, by: f64) -> bool {
    match &live.body {
        Body::Clap(c) => c.0.gui.and_then(|g| g.set_scale).is_some_and(|f| unsafe { f(c.0.p, by) }),
        Body::Vst3(_) => {
            let Some(s) = (unsafe { query(view, &IID_IPlugViewContentScaleSupport) }) else { return false };
            let ok = unsafe { (vtbl::<IPlugViewContentScaleSupportVtbl>(s).setContentScaleFactor)(s, by as f32) } == kResultOk;
            unsafe { rel(s) };
            ok
        }
    }
}

/// 開く（開いていれば前に出す）。`near` は本体の窓。`quiet` なら、見えないように、前面の窓を変えずに開く（画像を撮るとき）
pub fn open(live: &Arc<Live>, title: &str, near: usize, quiet: bool) -> Result<()> {
    if let Some(p) = find(live) {
        unsafe {
            if IsIconic(p.hwnd) != 0 {
                ShowWindow(p.hwnd, SW_RESTORE);
            }
            SetForegroundWindow(p.hwnd);
        }
        return Ok(());
    }
    let near = near as HWND;
    let dpi = match unsafe { if near.is_null() { GetDpiForSystem() } else { GetDpiForWindow(near) } } {
        0 => 96,
        d => d,
    };
    // 画面を作る
    let mut view = std::ptr::null_mut();
    match &live.body {
        Body::Clap(c) => {
            let api = CLAP_WINDOW_API_WIN32.as_ptr() as *const c_char;
            if !c.0.gui.and_then(|g| g.create).is_some_and(|f| unsafe { f(c.0.p, api, false) }) {
                return Err(tr!("プラグインの画面を作れませんでした").into());
            }
        }
        Body::Vst3(v) => {
            let c = v.0.controller;
            if c.is_null() {
                return Err(tr!("画面 (controller) がありません").into());
            }
            view = unsafe { (vtbl::<IEditControllerVtbl>(c).createView)(c, c"editor".as_ptr()) };
            if view.is_null() {
                return Err(tr!("プラグインが画面を作りませんでした").into());
            }
        }
    }
    let ok = scale(live, view, dpi as f64 / 96.0);
    // 拡大できないプラグインの窓は、この間に作る窓ごと、Windows に拡大してもらう
    let scaled = !ok && dpi != 96;
    let before = if scaled { unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED) } } else { std::ptr::null_mut() };
    let r = place(live, view, title, near, scaled, dpi, quiet);
    if !before.is_null() {
        unsafe { SetThreadDpiAwarenessContext(before) };
    }
    if r.is_err() {
        discard(live, view, false);
    }
    r
}

fn discard(live: &Live, view: *mut c_void, shown: bool) {
    match &live.body {
        Body::Clap(c) => {
            if let Some(f) = c.0.gui.and_then(|g| g.destroy) {
                unsafe { f(c.0.p) };
            }
        }
        Body::Vst3(_) => unsafe {
            if shown {
                (vtbl::<IPlugViewVtbl>(view).removed)(view);
            }
            rel(view);
        },
    }
}

fn place(live: &Arc<Live>, view: *mut c_void, title: &str, near: HWND, scaled: bool, dpi: u32, quiet: bool) -> Result<()> {
    let (w, h, resizable) = match &live.body {
        Body::Clap(c) => {
            let g = c.0.gui.ok_or(tr!("プラグインの画面を作れませんでした"))?;
            let (mut w, mut h) = (640, 400);
            if let Some(f) = g.get_size {
                unsafe { f(c.0.p, &mut w, &mut h) };
            }
            (w as i32, h as i32, g.can_resize.is_some_and(|f| unsafe { f(c.0.p) }))
        }
        Body::Vst3(_) => {
            let v = unsafe { vtbl::<IPlugViewVtbl>(view) };
            let mut r = ViewRect::default();
            unsafe { (v.getSize)(view, &mut r) };
            ((r.right - r.left).max(200), (r.bottom - r.top).max(100), unsafe { (v.canResize)(view) } == kResultOk)
        }
    };
    let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide("LemonTeaVideoPluginPane");
    let c = WNDCLASSW { style: 0, lpfnWndProc: Some(proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: std::ptr::null_mut(), hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) }, hbrBackground: unsafe { GetStockObject(BLACK_BRUSH) }, lpszMenuName: std::ptr::null(), lpszClassName: class.as_ptr() };
    unsafe { RegisterClassW(&c) };
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN | if resizable { WS_THICKFRAME | WS_MAXIMIZEBOX } else { 0 };
    let mut r = RECT { left: 0, top: 0, right: w, bottom: h };
    unsafe { AdjustWindowRectExForDpi(&mut r, style, 0, 0, if scaled { 96 } else { dpi }) };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    // 本体の窓の真ん中に。前に置いた所を覚えていれば、そこに
    let (mut x, mut y) = (CW_USEDEFAULT, CW_USEDEFAULT);
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if let Some(p) = live.side.lock().unwrap().place {
        (x, y) = p;
    } else if !near.is_null() && unsafe { GetWindowRect(near, &mut r) } != 0 {
        let n = PANES.with_borrow(|p| p.len()) as i32 % 8 * 28;
        (x, y) = (r.left + ((r.right - r.left - w) / 2).max(0) + n, r.top + ((r.bottom - r.top - h) / 2).max(0) + n);
    }
    let name = wide(title);
    let hwnd = unsafe { CreateWindowExW(if quiet { WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE } else { 0 }, class.as_ptr(), name.as_ptr(), style, x, y, w, h, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null()) };
    if hwnd.is_null() {
        return Err(tr!("窓を作れませんでした").into());
    }
    if quiet {
        // 画面の外に置くと、中身を描かない。隠した（cloak）窓は、見えないまま描き続ける
        let on: i32 = 1;
        unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK as u32, &on as *const i32 as *const c_void, 4) };
    }
    let mut frame = std::ptr::null_mut();
    let attached = match &live.body {
        Body::Clap(c) => c.0.gui.is_some_and(|g| {
            let win = clap_window { api: CLAP_WINDOW_API_WIN32.as_ptr() as *const c_char, ptr: hwnd as *mut c_void };
            let ok = g.set_parent.is_some_and(|f| unsafe { f(c.0.p, &win) });
            // show は false を返しても見えているものがあるので、結果は使わない
            if ok && let Some(f) = g.show {
                unsafe { f(c.0.p) };
            }
            ok
        }),
        // 窓に付ける前に、大きさの変更を受ける口を渡す（付けている間に、大きさを決め直すものがある）
        Body::Vst3(_) => unsafe {
            frame = plug_frame(hwnd as usize) as *mut c_void;
            (vtbl::<IPlugViewVtbl>(view).setFrame)(view, frame);
            (vtbl::<IPlugViewVtbl>(view).attached)(view, hwnd as *mut c_void, kPlatformTypeHWND.as_ptr() as *const c_char) == kResultOk
        },
    };
    if !attached {
        if !view.is_null() {
            unsafe {
                (vtbl::<IPlugViewVtbl>(view).setFrame)(view, std::ptr::null_mut());
                rel(frame);
            }
        }
        unsafe { DestroyWindow(hwnd) };
        return Err(tr!("プラグインの画面を窓に付けられませんでした").into());
    }
    let p = Pane { hwnd, owner: live.id, live: Arc::downgrade(live), view, frame, resizable, scaled, busy: Cell::new(false) };
    PANES.with_borrow_mut(|v| v.push(Rc::new(p)));
    unsafe {
        ShowWindow(hwnd, if quiet { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !quiet {
            SetForegroundWindow(hwnd);
        }
    }
    FRONT.set(0);
    Ok(())
}

pub fn close(live: &Live) {
    let Some(p) = find(live) else { return };
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if unsafe { IsIconic(p.hwnd) } == 0 && unsafe { GetWindowRect(p.hwnd, &mut r) } != 0 {
        live.side.lock().unwrap().place = Some((r.left, r.top));
    }
    PANES.with_borrow_mut(|v| v.retain(|x| !Rc::ptr_eq(x, &p)));
    if let Body::Clap(c) = &live.body
        && let Some(f) = c.0.gui.and_then(|g| g.hide)
    {
        unsafe { f(c.0.p) };
    }
    if !p.view.is_null() {
        unsafe { (vtbl::<IPlugViewVtbl>(p.view).setFrame)(p.view, std::ptr::null_mut()) };
    }
    discard(live, p.view, true);
    unsafe {
        rel(p.frame);
        DestroyWindow(p.hwnd);
    }
}

pub fn is_open(live: &Live) -> bool {
    find(live).is_some()
}

/// プラグインが求めた大きさの変更と、閉じる知らせに応える
pub fn tick(live: &Live) {
    let Some(p) = find(live) else { return };
    if let Body::Clap(c) = &live.body {
        let size = c.0.shared.resize.lock().unwrap().take();
        if let Some((w, h)) = size {
            p.resize(w as i32, h as i32);
        }
        if c.0.shared.gui_closed.swap(false, std::sync::atomic::Ordering::AcqRel) {
            close(live);
        }
    }
}

/// 本体の窓（か、プラグインの窓）が前面に来たら、プラグインの窓を本体のすぐ上に置き直す
pub fn stack(main: usize) {
    let main = main as HWND;
    let front = unsafe { GetForegroundWindow() };
    if main.is_null() || FRONT.replace(front as usize) == front as usize || front != main {
        return;
    }
    let list: Vec<HWND> = PANES.with_borrow(|p| p.iter().map(|p| p.hwnd).collect());
    for h in list {
        unsafe { SetWindowPos(h, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

/// 開いている画面を撮る
pub fn shot(live: &Live) -> Option<Shot> {
    let p = find(live)?;
    let (w, h) = client(p.hwnd);
    if w <= 0 || h <= 0 {
        return None;
    }
    // SAFETY: 作った物は、ここで全部片付ける
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let mut out = None;
        if !bmp.is_null() && !bits.is_null() {
            let old = SelectObject(dc, bmp);
            // 1 = 中身だけ、2 = GPU で描いたものも
            if PrintWindow(p.hwnd, dc, 1 | 2) != 0 {
                GdiFlush();
                let src = std::slice::from_raw_parts(bits as *const u8, w as usize * h as usize * 4);
                out = Some(Shot { width: w as u32, height: h as u32, rgba: src.as_chunks::<4>().0.iter().flat_map(|c| [c[2], c[1], c[0], 255]).collect() });
            }
            SelectObject(dc, old);
            DeleteObject(bmp);
        }
        DeleteDC(dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        out
    }
}

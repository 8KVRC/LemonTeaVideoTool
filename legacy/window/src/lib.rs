//! 部品 1: 窓と入力。Win32 API だけで作り、使うのは Windows 2000 からある関数だけ (新しいものは、あるかを調べてから使う)。
//!
//! - 受け取るもの: egui の窓の指定 (`ViewportBuilder`)・指示 (`ViewportCommand`)・画面からの返事 (`PlatformOutput`)
//! - 返すもの: 操作の記録 (`RawInput`) と、窓のハンドル (`Window::hwnd`)
//!
//! 絵は描かない (描くのは `legacy-paint` など。ハンドルを渡せば、何で描いてもよい)。窓は、作ったスレッドだけで使う。

mod clip;
mod keys;

pub use clip::{get as clipboard, set as set_clipboard};
use egui::{Event, ImeEvent, Pos2, RawInput, Rect, Vec2, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportInfo, pos2, vec2};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Input::Ime::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &[u16] = &[b'L' as u16, b'T' as u16, b'V' as u16, b'L' as u16, b'e' as u16, b'g' as u16, b'a' as u16, b'c' as u16, b'y' as u16, 0];
/// ほかのスレッドから、メッセージを待っているのを起こす
pub const WM_WAKE: u32 = WM_APP + 1;
const MODAL_TIMER: usize = 1;
/// 2000 にもある `QS_...` の全部。今の `QS_ALLINPUT` には XP からの `QS_RAWINPUT` が入っていて、2000 では待たずに失敗する
const ANY_INPUT: QUEUE_STATUS_FLAGS = 0xFF;

/// 消えた所を描き直すもの (窓, 描く先の DC)。描けたら true
type Redraw = Rc<dyn Fn(HWND, HDC) -> bool>;

thread_local! {
    /// 届いたメッセージの数
    static SEEN: Cell<u32> = const { Cell::new(0) };
    static REDRAW: RefCell<Option<Redraw>> = const { RefCell::new(None) };
    /// 窓を動かしている間・大きさを変えている間は、OS がメッセージを回し続けて戻ってこない。その間にも描くために呼ぶもの
    static TICK: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// 窓を動かしている間などに呼ぶもの (1 枚描く) を決める
pub fn set_tick(f: Option<Rc<dyn Fn()>>) {
    TICK.with(|t| *t.borrow_mut() = f);
}

/// 隠れていた所が出たときに、前の絵を出し直すものを決める。ファイルを選ぶ窓などを出している間 (アプリの側は止まっている) にも呼ばれる
pub fn set_redraw(f: Option<Redraw>) {
    REDRAW.with(|t| *t.borrow_mut() = f);
}

fn tick() {
    let f = TICK.with(|t| t.borrow().clone());
    if let Some(f) = f {
        f();
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// 窓の状態。窓のプロシージャが書き、`Window` が読む
#[derive(Default)]
struct State {
    events: RefCell<Vec<Event>>,
    dropped: RefCell<Vec<egui::DroppedFileHandle>>,
    close: Cell<bool>,
    /// 描き直しが要る (大きさが変わった・隠れていた所が出た・操作があった)
    dirty: Cell<bool>,
    focused: Cell<bool>,
    /// サロゲートの前半
    high: Cell<u16>,
    tracking: Cell<bool>,
    buttons: Cell<u32>,
    last: Cell<(i32, i32)>,
    cursor: Cell<usize>,
    /// 文字を打つ所がある (日本語入力を使ってよい)
    ime: Cell<bool>,
    composing: Cell<bool>,
    min: Cell<(i32, i32)>,
    scale: Cell<f32>,
    alive: Cell<bool>,
}

pub struct Window {
    hwnd: HWND,
    st: Rc<State>,
    builder: RefCell<ViewportBuilder>,
    /// 全画面にする前の (スタイル, 位置)
    full: Cell<Option<(isize, RECT)>>,
    icon: Cell<usize>,
}

#[derive(Debug)]
struct File(PathBuf);

impl egui::DroppedFile for File {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// 窓の拡大率。窓ごとの値は新しい Windows だけ。なければ画面の設定 (96 dpi が 1 倍)
fn scale_of(hwnd: HWND) -> f32 {
    // SAFETY: 関数の型は Windows の宣言と同じ
    unsafe {
        let user = GetModuleHandleW(wide("user32.dll").as_ptr());
        if let Some(f) = GetProcAddress(user, c"GetDpiForWindow".as_ptr().cast()) {
            let f: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(f);
            return (f(hwnd).max(48) as f32) / 96.0;
        }
        let dc = GetDC(hwnd);
        let dpi = GetDeviceCaps(dc, LOGPIXELSX as i32);
        ReleaseDC(hwnd, dc);
        dpi.max(48) as f32 / 96.0
    }
}

impl Window {
    /// 窓を作る (まだ見せない。最初の絵を描いてから `show`)。`owner` の前にいつも出る
    pub fn new(b: &ViewportBuilder, owner: Option<&Window>) -> std::io::Result<Window> {
        // SAFETY: 文字列は 0 で終わる。state は窓が消えるまで生きている (WM_NCDESTROY で放す)
        unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: CLASS.as_ptr(), ..std::mem::zeroed() };
            RegisterClassExW(&class); // 2 回目からは失敗するだけ
            let st = Rc::new(State { scale: Cell::new(1.0), cursor: Cell::new(LoadCursorW(std::ptr::null_mut(), IDC_ARROW) as usize), alive: Cell::new(true), ..Default::default() });
            let style = style_of(b);
            let hwnd = CreateWindowExW(
                if b.taskbar == Some(false) { WS_EX_TOOLWINDOW } else { 0 },
                CLASS.as_ptr(),
                wide(b.title.as_deref().unwrap_or("")).as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                owner.map_or(std::ptr::null_mut(), |o| o.hwnd),
                std::ptr::null_mut(),
                inst,
                Rc::into_raw(st.clone()) as *const c_void,
            );
            if hwnd.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            DragAcceptFiles(hwnd, (b.drag_and_drop != Some(false)) as i32);
            ImmAssociateContextEx(hwnd, std::ptr::null_mut(), 0); // 打つ所ができるまで、日本語入力は使わない
            st.scale.set(scale_of(hwnd));
            let w = Window { hwnd, st, builder: RefCell::new(b.clone()), full: Cell::new(None), icon: Cell::new(0) };
            if let Some(s) = b.min_inner_size {
                w.command(&ViewportCommand::MinInnerSize(s));
            }
            w.place(b.position, b.inner_size);
            if let Some(i) = &b.icon {
                w.command(&ViewportCommand::Icon(Some(i.clone())));
            }
            if b.window_level == Some(egui::WindowLevel::AlwaysOnTop) {
                w.command(&ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            }
            Ok(w)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 1 ポイントが何画素か
    pub fn scale(&self) -> f32 {
        self.st.scale.get()
    }

    /// 中身の大きさ (画素)
    pub fn size(&self) -> (i32, i32) {
        let mut r = RECT::default();
        // SAFETY: r は書き込める
        unsafe { GetClientRect(self.hwnd, &mut r) };
        (r.right, r.bottom)
    }

    pub fn minimized(&self) -> bool {
        // SAFETY: 引数は窓だけ
        unsafe { IsIconic(self.hwnd) != 0 }
    }

    /// 位置 (外側の左上) と中身の大きさ (どちらもポイント) を決める。見えない所に出そうなら、見える所に直す
    fn place(&self, at: Option<Pos2>, size: Option<Vec2>) {
        let k = self.scale();
        // SAFETY: 構造体は書き込める
        unsafe {
            let (mut r, mut c) = (RECT::default(), RECT::default());
            GetWindowRect(self.hwnd, &mut r);
            GetClientRect(self.hwnd, &mut c);
            let (ex, ey) = (r.right - r.left - c.right, r.bottom - r.top - c.bottom);
            let (mut w, mut h) = size.map_or((r.right - r.left, r.bottom - r.top), |s| ((s.x * k).round() as i32 + ex, (s.y * k).round() as i32 + ey));
            let (mut x, mut y) = at.map_or((r.left, r.top), |p| ((p.x * k).round() as i32, (p.y * k).round() as i32));
            let want = RECT { left: x, top: y, right: x + w, bottom: y + h };
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(MonitorFromRect(&want, MONITOR_DEFAULTTONEAREST), &mut m);
            let a = m.rcWork;
            (w, h) = (w.min(a.right - a.left), h.min(a.bottom - a.top));
            (x, y) = (x.clamp(a.left, (a.right - w).max(a.left)), y.clamp(a.top, (a.bottom - h).max(a.top)));
            SetWindowPos(self.hwnd, std::ptr::null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// 初めて見せる
    pub fn show(&self) {
        let b = self.builder.borrow();
        if b.visible == Some(false) {
            return;
        }
        let how = if b.maximized == Some(true) { SW_SHOWMAXIMIZED } else if b.active == Some(false) { SW_SHOWNOACTIVATE } else { SW_SHOW };
        let full = b.fullscreen == Some(true);
        drop(b);
        // SAFETY: 引数は窓だけ
        unsafe { ShowWindow(self.hwnd, how) };
        if full {
            self.command(&ViewportCommand::Fullscreen(true));
        }
    }

    /// 描き直しが要るか (読むと戻る)
    pub fn take_dirty(&self) -> bool {
        self.st.dirty.replace(false)
    }

    /// 同じ指定が来たら何もしない。変わった所だけを窓に伝える
    pub fn update(&self, b: ViewportBuilder) {
        let (cmds, _) = self.builder.borrow_mut().patch(b);
        for c in &cmds {
            self.command(c);
        }
    }

    /// `info`。`take` が false なら、閉じる合図を残す (ほかの窓の入力に、この窓の様子を添えるとき)
    pub fn info_of(&self, take: bool) -> ViewportInfo {
        let close = self.st.close.get();
        let i = self.info();
        if !take {
            self.st.close.set(close);
            return ViewportInfo { events: Vec::new(), ..i };
        }
        i
    }

    pub fn info(&self) -> ViewportInfo {
        let k = self.scale();
        // SAFETY: 構造体は書き込める
        unsafe {
            let (mut r, mut c, mut o) = (RECT::default(), RECT::default(), POINT::default());
            GetWindowRect(self.hwnd, &mut r);
            GetClientRect(self.hwnd, &mut c);
            ClientToScreen(self.hwnd, &mut o);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut m);
            let min = self.minimized();
            ViewportInfo {
                title: self.builder.borrow().title.clone(),
                events: if self.st.close.replace(false) { vec![ViewportEvent::Close] } else { Vec::new() },
                native_pixels_per_point: Some(k),
                monitor_size: Some(vec2((m.rcMonitor.right - m.rcMonitor.left) as f32, (m.rcMonitor.bottom - m.rcMonitor.top) as f32) / k),
                inner_rect: (!min).then(|| Rect::from_min_size(pos2(o.x as f32, o.y as f32) / k, vec2(c.right as f32, c.bottom as f32) / k)),
                outer_rect: (!min).then(|| Rect::from_min_max(pos2(r.left as f32, r.top as f32) / k, pos2(r.right as f32, r.bottom as f32) / k)),
                minimized: Some(min),
                maximized: Some(IsZoomed(self.hwnd) != 0),
                fullscreen: Some(self.full.get().is_some()),
                focused: Some(self.st.focused.get()),
                ..Default::default()
            }
        }
    }

    /// 前に読んでからの操作の記録。`zoom` は画面の中の拡大率 (`Context::zoom_factor`)
    pub fn input(&self, zoom: f32) -> RawInput {
        let (w, h) = self.size();
        let k = self.scale();
        let mut events = std::mem::take(&mut *self.st.events.borrow_mut());
        // 位置は、窓の画素で覚えてある。画面の中のポイントに直す
        for e in &mut events {
            match e {
                Event::PointerMoved(p) | Event::PointerButton { pos: p, .. } => *p = pos2(p.x / (k * zoom), p.y / (k * zoom)),
                _ => {}
            }
        }
        RawInput {
            screen_rect: (w > 0 && h > 0).then(|| Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32) / (k * zoom))),
            events,
            dropped_files: std::mem::take(&mut *self.st.dropped.borrow_mut()),
            focused: self.st.focused.get(),
            ..Default::default()
        }
    }

    pub fn push(&self, e: Event) {
        self.st.events.borrow_mut().push(e);
        self.st.dirty.set(true);
    }

    pub fn command(&self, c: &ViewportCommand) {
        let (h, k) = (self.hwnd, self.scale());
        // SAFETY: 引数は窓と値だけ。文字列は 0 で終わる
        unsafe {
            match c {
                ViewportCommand::Close => self.st.close.set(true),
                ViewportCommand::Title(t) => {
                    SetWindowTextW(h, wide(t).as_ptr());
                    self.builder.borrow_mut().title = Some(t.clone());
                }
                ViewportCommand::Visible(v) => {
                    ShowWindow(h, if *v { SW_SHOWNA } else { SW_HIDE });
                }
                ViewportCommand::OuterPosition(p) => self.place(Some(*p), None),
                ViewportCommand::InnerSize(s) => self.place(None, Some(*s)),
                ViewportCommand::MinInnerSize(s) => self.st.min.set(((s.x * k) as i32, (s.y * k) as i32)),
                ViewportCommand::Minimized(m) => {
                    ShowWindow(h, if *m { SW_MINIMIZE } else { SW_RESTORE });
                }
                ViewportCommand::Maximized(m) => {
                    ShowWindow(h, if *m { SW_MAXIMIZE } else { SW_RESTORE });
                }
                ViewportCommand::Fullscreen(on) => self.fullscreen(*on),
                ViewportCommand::WindowLevel(l) => {
                    let after = if *l == egui::WindowLevel::AlwaysOnTop { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    SetWindowPos(h, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                ViewportCommand::Focus => {
                    if IsIconic(h) != 0 {
                        ShowWindow(h, SW_RESTORE);
                    }
                    SetForegroundWindow(h);
                }
                ViewportCommand::RequestUserAttention(_) => {
                    FlashWindow(h, 1);
                }
                ViewportCommand::Icon(Some(i)) => self.icon(i),
                ViewportCommand::CursorPosition(p) => {
                    let mut o = POINT { x: (p.x * k) as i32, y: (p.y * k) as i32 };
                    ClientToScreen(h, &mut o);
                    SetCursorPos(o.x, o.y);
                }
                ViewportCommand::CursorVisible(v) => {
                    ShowCursor(*v as i32);
                }
                ViewportCommand::StartDrag => {
                    ReleaseCapture();
                    SendMessageW(h, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                }
                ViewportCommand::RequestCopy => self.push(Event::Copy),
                ViewportCommand::RequestCut => self.push(Event::Cut),
                ViewportCommand::RequestPaste => {
                    if let Some(t) = clip::get() {
                        self.push(Event::Paste(t));
                    }
                }
                _ => {} // 透過・角の影など、古い Windows にないもの
            }
        }
        self.st.dirty.set(true);
    }

    fn fullscreen(&self, on: bool) {
        // SAFETY: 引数は窓と値だけ
        unsafe {
            if on == self.full.get().is_some() {
                return;
            }
            if let Some((style, r)) = self.full.take() {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, style as _);
                SetWindowPos(self.hwnd, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_FRAMECHANGED);
                return;
            }
            let (style, mut r) = (GetWindowLongPtrW(self.hwnd, GWL_STYLE) as isize, RECT::default());
            GetWindowRect(self.hwnd, &mut r);
            self.full.set(Some((style, r)));
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            GetMonitorInfoW(MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST), &mut m);
            let a = m.rcMonitor;
            SetWindowLongPtrW(self.hwnd, GWL_STYLE, (style & !(WS_OVERLAPPEDWINDOW as isize)) as _);
            SetWindowPos(self.hwnd, std::ptr::null_mut(), a.left, a.top, a.right - a.left, a.bottom - a.top, SWP_NOZORDER | SWP_FRAMECHANGED);
        }
    }

    /// 窓とタスクバーのアイコン。2000 は半透明のアイコンを描けないので、半分より濃い所だけを出す
    fn icon(&self, i: &egui::IconData) {
        let n = 32usize;
        let (w, h) = (i.width as usize, i.height as usize);
        if w < n || h < n {
            return;
        }
        // 32x32 に縮める (平均)
        let mut px = vec![0u8; n * n * 4];
        for y in 0..n {
            for x in 0..n {
                let (mut s, mut c) = ([0u32; 4], 0u32);
                for sy in y * h / n..((y + 1) * h / n).max(y * h / n + 1) {
                    for sx in x * w / n..((x + 1) * w / n).max(x * w / n + 1) {
                        let p = &i.rgba[(sy * w + sx) * 4..][..4];
                        for k in 0..3 {
                            s[k] += p[k] as u32 * p[3] as u32;
                        }
                        s[3] += p[3] as u32;
                        c += 1;
                    }
                }
                let a = s[3].max(1);
                px[(y * n + x) * 4..][..4].copy_from_slice(&[(s[2] / a) as u8, (s[1] / a) as u8, (s[0] / a) as u8, (s[3] / c) as u8]);
            }
        }
        let mut mask = vec![0u8; n * n / 8];
        for k in (0..n * n).filter(|k| px[k * 4 + 3] < 128) {
            mask[k / 8] |= 0x80 >> (k % 8);
        }
        // SAFETY: 大きさは n と合っている。ビットマップは、アイコンが写しを持つので消してよい
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            let color = CreateCompatibleBitmap(dc, n as i32, n as i32);
            let bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: n as i32, biHeight: -(n as i32), biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            SetDIBits(dc, color, 0, n as u32, px.as_ptr().cast(), &bi, DIB_RGB_COLORS);
            ReleaseDC(std::ptr::null_mut(), dc);
            let mono = CreateBitmap(n as i32, n as i32, 1, 1, mask.as_ptr().cast());
            let icon = CreateIconIndirect(&ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mono, hbmColor: color });
            DeleteObject(color);
            DeleteObject(mono);
            if !icon.is_null() {
                SendMessageW(self.hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
                SendMessageW(self.hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
                let old = self.icon.replace(icon as usize);
                if old != 0 {
                    DestroyIcon(old as _);
                }
            }
        }
    }

    /// 画面からの返事: カーソルの形・写した文字・日本語入力の場所。`zoom` は画面の中の拡大率
    pub fn output(&self, out: &egui::PlatformOutput, zoom: f32) {
        for c in &out.commands {
            match c {
                egui::OutputCommand::CopyText(t) => clip::set(t),
                egui::OutputCommand::OpenUrl(u) => open_url(&u.url),
                _ => {}
            }
        }
        let id = cursor_id(out.cursor_icon);
        // SAFETY: OS にあるカーソルだけ。日本語入力の文脈は、使ったあとで返す
        unsafe {
            let c = if id.is_null() { std::ptr::null_mut() } else { LoadCursorW(std::ptr::null_mut(), id) };
            if self.st.cursor.replace(c as usize) != c as usize && self.st.tracking.get() {
                SetCursor(c);
            }
            let want = out.ime.is_some();
            if self.st.ime.replace(want) != want {
                ImmAssociateContextEx(self.hwnd, std::ptr::null_mut(), if want { IACE_DEFAULT } else { 0 });
            }
            if let Some(i) = &out.ime {
                let k = self.scale() * zoom;
                let (x, y, b) = ((i.cursor_rect.left() * k) as i32, (i.cursor_rect.top() * k) as i32, (i.cursor_rect.bottom() * k) as i32);
                let ctx = ImmGetContext(self.hwnd);
                if !ctx.is_null() {
                    // 打っている途中で別の欄に移った: 途中の文字を、次の欄に持ち越さない
                    if i.should_interrupt_composition {
                        ImmNotifyIME(ctx, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                    }
                    let form = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x, y }, rcArea: RECT::default() };
                    ImmSetCompositionWindow(ctx, &form);
                    let cand = CANDIDATEFORM { dwIndex: 0, dwStyle: CFS_EXCLUDE, ptCurrentPos: POINT { x, y: b }, rcArea: RECT { left: x, top: y, right: x + 1, bottom: b } };
                    ImmSetCandidateWindow(ctx, &cand);
                    ImmReleaseContext(self.hwnd, ctx);
                }
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: 窓は、このスレッドで作ったもの
        unsafe {
            if self.st.alive.get() {
                DestroyWindow(self.hwnd);
            }
            if self.icon.get() != 0 {
                DestroyIcon(self.icon.get() as _);
            }
        }
    }
}

fn style_of(b: &ViewportBuilder) -> u32 {
    if b.decorations == Some(false) {
        return WS_POPUP | WS_CLIPCHILDREN;
    }
    let mut s = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    if b.resizable != Some(false) {
        s |= WS_THICKFRAME | if b.maximize_button == Some(false) { 0 } else { WS_MAXIMIZEBOX };
    }
    if b.minimize_button != Some(false) { s | WS_MINIMIZEBOX } else { s }
}

fn cursor_id(c: egui::CursorIcon) -> *const u16 {
    use egui::CursorIcon as C;
    match c {
        C::None => std::ptr::null(),
        C::PointingHand | C::Grab | C::Grabbing => IDC_HAND,
        C::Text | C::VerticalText => IDC_IBEAM,
        C::Wait => IDC_WAIT,
        C::Progress => IDC_APPSTARTING,
        C::Crosshair | C::Cell => IDC_CROSS,
        C::Move | C::AllScroll => IDC_SIZEALL,
        C::NotAllowed | C::NoDrop => IDC_NO,
        C::Help => IDC_HELP,
        C::ResizeHorizontal | C::ResizeEast | C::ResizeWest | C::ResizeColumn => IDC_SIZEWE,
        C::ResizeVertical | C::ResizeNorth | C::ResizeSouth | C::ResizeRow => IDC_SIZENS,
        C::ResizeNeSw | C::ResizeNorthEast | C::ResizeSouthWest => IDC_SIZENESW,
        C::ResizeNwSe | C::ResizeNorthWest | C::ResizeSouthEast => IDC_SIZENWSE,
        _ => IDC_ARROW,
    }
}

fn open_url(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        // SAFETY: 文字列は 0 で終わる
        unsafe { windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    }
}

/// メッセージを待つ。`until` を過ぎたら戻る (None はいつまでも)。たまっているものを全部渡したら true。終わりの合図なら false
pub fn pump(until: Option<std::time::Duration>) -> bool {
    // SAFETY: m は書き込める
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        let before = SEEN.get();
        // (この中で、送られたメッセージが届くことがある。届いたら、描き直しが要るかもしれないので、待たずに戻る)
        if PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) == 0 && SEEN.get() == before {
            let ms = until.map_or(u32::MAX, |d| d.as_millis().min(60_000) as u32 + (d.subsec_micros() % 1000 != 0) as u32);
            MsgWaitForMultipleObjectsEx(0, std::ptr::null(), ms, ANY_INPUT, MWMO_INPUTAVAILABLE);
        }
        while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if m.message == WM_QUIT {
                return false;
            }
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        true
    }
}

/// メッセージを待っているスレッドを起こす (どのスレッドからでも)
pub fn wake(hwnd: usize) {
    // SAFETY: 窓がもうなければ、失敗するだけ
    unsafe { PostMessageW(hwnd as HWND, WM_WAKE, 0, 0) };
}

fn ime_text(h: HWND, what: u32) -> Option<String> {
    // SAFETY: 大きさを聞いてから、その分を読む
    unsafe {
        let ctx = ImmGetContext(h);
        if ctx.is_null() {
            return None;
        }
        let n = ImmGetCompositionStringW(ctx, what, std::ptr::null_mut(), 0);
        let mut b = vec![0u16; (n.max(0) as usize).div_ceil(2)];
        if n > 0 {
            ImmGetCompositionStringW(ctx, what, b.as_mut_ptr().cast(), n as u32);
        }
        ImmReleaseContext(h, ctx);
        Some(String::from_utf16_lossy(&b))
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA は、WM_NCCREATE で入れた State (WM_NCDESTROY まで生きている)
    unsafe {
        if msg == WM_NCCREATE {
            let c = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(h, GWLP_USERDATA, c.lpCreateParams as isize as _);
            return DefWindowProcW(h, msg, wp, lp);
        }
        let p = GetWindowLongPtrW(h, GWLP_USERDATA) as isize as *const State;
        if p.is_null() {
            return DefWindowProcW(h, msg, wp, lp);
        }
        let s = &*p;
        SEEN.set(SEEN.get().wrapping_add(1));
        let add = |e: Event| {
            s.events.borrow_mut().push(e);
            s.dirty.set(true);
        };
        let xy = || ((lp & 0xFFFF) as i16 as i32, (lp >> 16 & 0xFFFF) as i16 as i32);
        match msg {
            WM_NCDESTROY => {
                s.alive.set(false);
                SetWindowLongPtrW(h, GWLP_USERDATA, 0);
                drop(Rc::from_raw(p));
                return DefWindowProcW(h, msg, wp, lp);
            }
            WM_CLOSE => {
                s.close.set(true);
                s.dirty.set(true);
                return 0;
            }
            WM_ERASEBKGND => return 1, // 下地は塗らない (ちらつく)
            WM_PAINT => {
                // 隠れていた所が出た。前の絵があればそれを出し、なければ次の回で描く
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(h, &mut ps);
                let f = REDRAW.with(|t| t.borrow().clone());
                let done = f.is_some_and(|f| f(h, dc));
                EndPaint(h, &ps);
                if !done {
                    s.dirty.set(true);
                }
                return 0;
            }
            WM_SIZE => {
                s.dirty.set(true);
                if wp as u32 != SIZE_MINIMIZED {
                    tick();
                }
                return 0;
            }
            WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => {
                SetTimer(h, MODAL_TIMER, 15, None);
            }
            WM_EXITSIZEMOVE | WM_EXITMENULOOP => {
                KillTimer(h, MODAL_TIMER);
            }
            WM_TIMER if wp == MODAL_TIMER => {
                tick();
                return 0;
            }
            WM_GETMINMAXINFO => {
                let (mw, mh) = s.min.get();
                if mw > 0 {
                    let mut r = RECT { left: 0, top: 0, right: mw, bottom: mh };
                    AdjustWindowRectEx(&mut r, GetWindowLongPtrW(h, GWL_STYLE) as u32, 0, GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
                    (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: r.right - r.left, y: r.bottom - r.top };
                }
                return 0;
            }
            0x02E0 => {
                // WM_DPICHANGED (新しい Windows だけ): 拡大率の違う画面に移った
                s.scale.set((wp & 0xFFFF) as f32 / 96.0);
                let r = &*(lp as *const RECT);
                SetWindowPos(h, std::ptr::null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                return 0;
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                let on = msg == WM_SETFOCUS;
                s.focused.set(on);
                add(Event::WindowFocused(on));
                if !on {
                    add(Event::ModifiersChanged(Default::default()));
                }
                return 0;
            }
            WM_SETCURSOR if (lp & 0xFFFF) as u32 == HTCLIENT => {
                SetCursor(s.cursor.get() as HCURSOR);
                return 1;
            }
            WM_MOUSEMOVE => {
                let (x, y) = xy();
                if !s.tracking.replace(true) {
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                    TrackMouseEvent(&mut t);
                }
                if s.last.replace((x, y)) != (x, y) {
                    add(Event::PointerMoved(pos2(x as f32, y as f32)));
                }
                return 0;
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                s.tracking.set(false);
                s.last.set((i32::MIN, 0));
                if s.buttons.get() == 0 {
                    add(Event::PointerGone);
                }
                return 0;
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_MBUTTONDOWN | WM_MBUTTONDBLCLK | WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
                let (button, pressed) = match msg {
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => (egui::PointerButton::Primary, true),
                    WM_LBUTTONUP => (egui::PointerButton::Primary, false),
                    WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => (egui::PointerButton::Secondary, true),
                    WM_RBUTTONUP => (egui::PointerButton::Secondary, false),
                    WM_MBUTTONDOWN | WM_MBUTTONDBLCLK => (egui::PointerButton::Middle, true),
                    WM_MBUTTONUP => (egui::PointerButton::Middle, false),
                    _ => (if wp >> 16 & 0xFFFF == 1 { egui::PointerButton::Extra1 } else { egui::PointerButton::Extra2 }, matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONDBLCLK)),
                };
                // 窓の外まで引きずっても受け取る
                let bit = 1 << button as u32;
                let now = if pressed { s.buttons.get() | bit } else { s.buttons.get() & !bit };
                if s.buttons.replace(now) == 0 && now != 0 {
                    SetCapture(h);
                } else if now == 0 {
                    ReleaseCapture();
                }
                let (x, y) = xy();
                add(Event::PointerButton { pos: pos2(x as f32, y as f32), button, pressed, modifiers: keys::modifiers() });
                return matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP | WM_XBUTTONDBLCLK) as LRESULT;
            }
            WM_CAPTURECHANGED => {
                // 押している途中でほかの窓に取られた: 離したことにする (自分で離したときは、もう 0)
                let held = s.buttons.replace(0);
                let (x, y) = s.last.get();
                for b in [egui::PointerButton::Primary, egui::PointerButton::Secondary, egui::PointerButton::Middle, egui::PointerButton::Extra1, egui::PointerButton::Extra2] {
                    if held >> b as u32 & 1 == 1 {
                        add(Event::PointerButton { pos: pos2(x.max(0) as f32, y as f32), button: b, pressed: false, modifiers: keys::modifiers() });
                    }
                }
                return 0;
            }
            WM_MOUSEWHEEL | 0x020E => {
                // 0x020E は WM_MOUSEHWHEEL (横の回転。Vista から)
                let d = (wp >> 16 & 0xFFFF) as i16 as f32 / 120.0;
                let delta = if msg == WM_MOUSEWHEEL { vec2(0.0, d) } else { vec2(-d, 0.0) };
                add(Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: keys::modifiers() });
                return 0;
            }
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let (pressed, vk) = (matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN), wp as u16);
                let (m, repeat) = (keys::modifiers(), pressed && lp >> 30 & 1 == 1);
                add(Event::ModifiersChanged(m));
                if let Some(plain) = keys::key(vk).filter(|_| vk != VK_PROCESSKEY) {
                    // 昔からの組: Shift + Insert は貼り付け、Shift + Delete は切り取り (本家の eframe と同じで、キーとしては渡さない)
                    if m.shift && !m.ctrl && !m.alt && matches!(plain, egui::Key::Insert | egui::Key::Delete) {
                        if pressed && plain == egui::Key::Delete {
                            add(Event::Cut);
                        } else if let Some(t) = Some(()).filter(|_| pressed).and_then(|_| clip::get()) {
                            add(Event::Paste(t));
                        }
                        return 0;
                    }
                    let key = if m.shift { keys::shifted(vk).unwrap_or(plain) } else { plain };
                    if pressed && m.ctrl && !m.alt {
                        match key {
                            egui::Key::C | egui::Key::Insert => add(Event::Copy),
                            egui::Key::X => add(Event::Cut),
                            egui::Key::V => {
                                if let Some(t) = clip::get() {
                                    add(Event::Paste(t));
                                }
                            }
                            _ => {}
                        }
                    }
                    add(Event::Key { key, physical_key: Some(plain), pressed, repeat, modifiers: m });
                }
                // Alt + F4 などは OS に任せる。Alt や F10 だけで、窓のメニューに移らないように
                if matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP) && (vk == VK_F4 || vk == VK_SPACE) {
                    return DefWindowProcW(h, msg, wp, lp);
                }
                return 0;
            }
            WM_CHAR | WM_SYSCHAR => {
                let c = wp as u16;
                if (0xD800..0xDC00).contains(&c) {
                    s.high.set(c);
                    return 0;
                }
                let t = match s.high.take() {
                    0 => String::from_utf16(&[c]),
                    hi => String::from_utf16(&[hi, c]),
                };
                let m = keys::modifiers();
                // Ctrl・Alt だけを押しているときの文字は入れない (AltGr は Ctrl + Alt)
                if let Ok(t) = t && !t.chars().any(char::is_control) && (m.ctrl == m.alt) && msg == WM_CHAR {
                    add(Event::Text(t));
                }
                return 0;
            }
            WM_IME_SETCONTEXT => {
                // 打っている途中の文字は、画面の側で描く
                return DefWindowProcW(h, msg, wp, lp & !(ISC_SHOWUICOMPOSITIONWINDOW as isize));
            }
            WM_IME_STARTCOMPOSITION => {
                s.composing.set(true);
                return 0;
            }
            WM_IME_COMPOSITION => {
                if lp as u32 & GCS_RESULTSTR != 0
                    && let Some(t) = ime_text(h, GCS_RESULTSTR)
                {
                    add(Event::Ime(ImeEvent::Commit(t)));
                }
                if lp as u32 & GCS_COMPSTR != 0
                    && let Some(text) = ime_text(h, GCS_COMPSTR)
                {
                    add(Event::Ime(ImeEvent::Preedit { text, active_range_chars: None }));
                }
                return 0;
            }
            WM_IME_ENDCOMPOSITION => {
                s.composing.set(false);
                add(Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None }));
                return 0;
            }
            WM_DROPFILES => {
                let d = wp as HDROP;
                for i in 0..DragQueryFileW(d, u32::MAX, std::ptr::null_mut(), 0) {
                    let n = DragQueryFileW(d, i, std::ptr::null_mut(), 0) as usize;
                    let mut b = vec![0u16; n + 1];
                    DragQueryFileW(d, i, b.as_mut_ptr(), b.len() as u32);
                    use std::os::windows::ffi::OsStringExt;
                    s.dropped.borrow_mut().push(Arc::new(File(std::ffi::OsString::from_wide(&b[..n]).into())));
                }
                // 落とした場所を、マウスの位置として知らせる (引きずっている間は、窓に動きが届かない)
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                ScreenToClient(h, &mut p);
                add(Event::PointerMoved(pos2(p.x as f32, p.y as f32)));
                DragFinish(d);
                SetForegroundWindow(h);
                return 0;
            }
            WM_WAKE => return 0,
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 見せない窓に、OS の代わりにメッセージを送って、操作の記録になることを確かめる
    #[test]
    fn messages_become_events() {
        let w = Window::new(&ViewportBuilder::default().with_inner_size([400.0, 300.0]), None).unwrap();
        let (h, k) = (w.hwnd() as HWND, w.scale());
        let send = |m: u32, wp: usize, lp: isize| unsafe { SendMessageW(h, m, wp, lp) };
        let at = 20 | 40 << 16;
        w.input(1.0);
        send(WM_MOUSEMOVE, 0, at);
        send(WM_LBUTTONDOWN, 1, at);
        send(WM_LBUTTONUP, 0, at);
        send(WM_MOUSEWHEEL, (-120i16 as u16 as usize) << 16, at);
        send(WM_KEYDOWN, VK_DELETE as usize, 1);
        send(WM_KEYUP, VK_DELETE as usize, 1);
        for c in "a\u{3042}\u{20BB7}".encode_utf16() {
            send(WM_CHAR, c as usize, 1);
        }
        send(WM_CHAR, 8, 1); // BackSpace の文字は入れない
        assert!(w.take_dirty());
        let i = w.input(1.0);
        let p = pos2(20.0 / k, 40.0 / k);
        assert!(i.events.contains(&Event::PointerMoved(p)), "{:?}", i.events);
        let press: Vec<bool> = i.events.iter().filter_map(|e| matches!(e, Event::PointerButton { pos, button: egui::PointerButton::Primary, .. } if *pos == p).then_some(e)).map(|e| matches!(e, Event::PointerButton { pressed: true, .. })).collect();
        assert_eq!(press, [true, false]);
        assert!(i.events.iter().any(|e| matches!(e, Event::MouseWheel { delta, .. } if *delta == vec2(0.0, -1.0))));
        assert_eq!(i.events.iter().filter(|e| matches!(e, Event::Key { key: egui::Key::Delete, .. })).count(), 2);
        let typed: String = i.events.iter().filter_map(|e| if let Event::Text(t) = e { Some(t.as_str()) } else { None }).collect();
        assert_eq!(typed, "a\u{3042}\u{20BB7}");
        // 閉じるボタンは、窓を消さずに知らせるだけ
        send(WM_CLOSE, 0, 0);
        assert!(w.info().events.contains(&ViewportEvent::Close) && !w.info().events.contains(&ViewportEvent::Close));
    }

    #[test]
    fn a_hidden_part_is_drawn_again() {
        let w = Window::new(&ViewportBuilder::default().with_inner_size([64.0, 64.0]), None).unwrap();
        let seen = Rc::new(Cell::new(0));
        let n = seen.clone();
        set_redraw(Some(Rc::new(move |_, dc| {
            n.set(n.get() + 1);
            !dc.is_null()
        })));
        w.input(1.0);
        w.take_dirty();
        // SAFETY: 自分で作った窓
        unsafe { SendMessageW(w.hwnd() as HWND, WM_PAINT, 0, 0) };
        set_redraw(None);
        assert_eq!((seen.get(), w.take_dirty()), (1, false));
    }
}

//! プラグインの画面（CLAP の gui 拡張の win32・VST3 の IPlugView の HWND）を別の OS の窓に開く。
//!
//! - 窓ごとに専用のスレッドを作り、そこで「画面用のインスタンス」を作って状態と値を入れ、窓のメッセージを回す
//!   （再生・書き出しのインスタンスとは別。画面の中で変えた結果は、状態ごとプロジェクトに書き戻してもらう: `poll`）
//! - 0.2 秒ごとに変わったかを見て（[`Session::tick`]。CLAP は mark_dirty・rescan・処理の出力の値、VST3 は performEdit など）、変わっていれば状態を取り出して知らせる
//! - CLAP は有効にして無音の処理を回す（画面で変えた値を処理のときに受け取る作りのものがある）
//! - 閉じる: 利用者が窓を閉じる・`PluginWindow` を落とす

use crate::{Format, Result};
use lemonteavideo_core::PluginEffect;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// 画面で変えた結果
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edit {
    /// 状態（base64）
    pub state: Option<String>,
    /// 画面で変わった値（プラグインの単位）
    pub values: BTreeMap<String, f64>,
}

impl Edit {
    /// プロジェクトの設定に書き戻す（キーフレームのある値はそのまま）
    pub fn apply_to(&self, e: &PluginEffect) -> PluginEffect {
        let mut n = e.clone();
        if self.state.is_some() {
            n.state.clone_from(&self.state);
        }
        for (k, x) in &self.values {
            // まだ値の欄にないものも書き戻す（インスペクターに既定の値が出たままだと、そこを動かしたときに値が跳ぶ。
            // VST3 の処理と画面が分かれた作りでは、値が状態に入っているとも限らない）
            if !e.is_animated(k) {
                n.params.insert(k.clone(), *x);
            }
        }
        n
    }
}

#[derive(Default)]
struct Shared {
    edit: Mutex<Option<Edit>>,
    /// 窓が出た
    opened: AtomicBool,
    closed: AtomicBool,
    quit: AtomicBool,
    hwnd: AtomicUsize,
    error: Mutex<Option<String>>,
}

pub struct PluginWindow {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    since: std::time::Instant,
}

impl PluginWindow {
    /// 開き始める（待たない。開いたかは `is_opened`、開けなければ `is_closed` になって理由は `error`）
    pub fn open(e: &PluginEffect, title: &str) -> Result<PluginWindow> {
        let info = crate::registry::loadable(&e.id)?;
        if !info.has_gui {
            return Err(tr!("このプラグインには画面がありません").into());
        }
        let shared = Arc::new(Shared::default());
        let s2 = shared.clone();
        let e = e.clone();
        let title = title.to_string();
        let thread = std::thread::Builder::new()
            .name("plugin-window".into())
            .spawn(move || {
                #[cfg(windows)]
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| imp::run(info, e, title, &s2))).unwrap_or_else(|_| Err(tr!("プラグインの画面でエラーが起きました (panic)").into()));
                #[cfg(not(windows))]
                let r: Result<()> = {
                    let _ = (info, e, title);
                    Err(tr!("この OS では開けません").into())
                };
                if let Err(e) = r {
                    *s2.error.lock().unwrap() = Some(e);
                }
                s2.closed.store(true, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
        Ok(PluginWindow { shared, thread: Some(thread), since: std::time::Instant::now() })
    }

    /// 窓が出たか（読み込みに時間の掛かるプラグインがある）
    pub fn is_opened(&self) -> bool {
        self.shared.opened.load(Ordering::Acquire)
    }

    /// 開き始めてから 30 秒経っても窓が出ない（捨てると、あとから窓が出ることはない）
    pub fn is_stuck(&self) -> bool {
        !self.is_opened() && !self.is_closed() && self.since.elapsed().as_secs() >= 30
    }

    /// 変わった結果（前に呼んでから変わっていなければ None）
    pub fn poll(&self) -> Option<Edit> {
        self.shared.edit.lock().unwrap().take()
    }

    /// 利用者が閉じた
    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire)
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        #[cfg(windows)]
        imp::wake(self.shared.hwnd.load(Ordering::Acquire));
        // まだ開いていないものは待たない（窓を出す前に `quit` を見てやめる）
        if let Some(t) = self.thread.take().filter(|_| self.shared.opened.load(Ordering::Acquire) || self.shared.closed.load(Ordering::Acquire)) {
            let _ = t.join();
        }
    }
}

/// 形式ごとの画面用のインスタンス
enum Ui {
    /// 有効にして無音の処理を回すもの
    Clap(Box<crate::clap::ClapAudio>),
    /// 有効にできないもの（値のやり取りは params.flush）
    ClapIdle(crate::clap::Instance),
    Vst3(crate::vst3::Instance),
}

/// 画面用のインスタンスと、画面で変えた値の見張り（窓を持たないので、試験でも使う）
pub struct Session {
    ui: Ui,
    /// 見張る値（隠す値・読むだけの値は除く。ただし設定に入っているものは見る）
    keys: Vec<String>,
    /// 最後に知らせた（か、開いたときの）状態と値
    state: Option<String>,
    values: BTreeMap<String, f64>,
}

impl Session {
    /// インスタンスを作り、状態 → 値の順に入れる
    pub fn open(info: &crate::PluginInfo, e: &PluginEffect) -> Result<Session> {
        let id = e.id.split_once(':').map(|x| x.1).unwrap_or("").to_string();
        let state = e.state.as_deref().and_then(crate::b64::decode);
        let ui = match info.format {
            Format::Clap => {
                use crate::AudioEffect;
                match crate::clap::ClapAudio::new(&info.path, &id, 48000, crate::clap::IDLE_BLOCK, lemonteavideo_core::AudioLayout::Stereo) {
                    Ok(mut a) => {
                        if let Some(s) = &state {
                            a.load_state(s);
                        }
                        a.idle(&e.params);
                        Ui::Clap(Box::new(a))
                    }
                    Err(_) => {
                        let i = crate::clap::Instance::new(&info.path, &id)?;
                        if let Some(s) = &state {
                            i.load_state(s);
                        }
                        let ev: Vec<_> = e.params.iter().filter_map(|(k, v)| Some(crate::clap::param_event(k.parse().ok()?, *v))).collect();
                        i.flush_values(&ev);
                        Ui::ClapIdle(i)
                    }
                }
            }
            Format::Vst3 => {
                let i = crate::vst3::instance(&info.bundle, &id)?;
                if let Some(s) = &state {
                    i.load_state(s);
                }
                for (k, v) in &e.params {
                    if let Ok(pid) = k.parse() {
                        i.set_controller_value(pid, *v);
                    }
                }
                Ui::Vst3(i)
            }
            _ => return Err(tr!("この形式の画面は開けません").into()),
        };
        let keys = info.params.iter().filter(|p| !p.hidden || e.params.contains_key(&p.key)).map(|p| p.key.clone()).collect();
        let mut s = Session { ui, keys, state: None, values: BTreeMap::new() };
        s.rebase();
        Ok(s)
    }

    fn clap(&self) -> Option<&crate::clap::Instance> {
        match &self.ui {
            Ui::Clap(a) => Some(a.instance()),
            Ui::ClapIdle(i) => Some(i),
            Ui::Vst3(_) => None,
        }
    }

    fn save_state(&self) -> Option<String> {
        match &self.ui {
            Ui::Vst3(i) => i.save_state(),
            _ => self.clap()?.save_state(),
        }
        .map(|s| crate::b64::encode(&s))
    }

    fn read(&self) -> BTreeMap<String, f64> {
        self.keys
            .iter()
            .filter_map(|k| {
                let id: u32 = k.parse().ok()?;
                let v = match &self.ui {
                    Ui::Vst3(i) => i.get_value(id),
                    _ => self.clap()?.get_value(id),
                }?;
                Some((k.clone(), v))
            })
            .collect()
    }

    /// 動かして、変わった印（と、番号の分かっている変わった値）を受け取る
    fn run(&mut self) -> (bool, BTreeMap<String, f64>) {
        match &mut self.ui {
            Ui::Clap(a) => {
                a.idle(&BTreeMap::new());
                let i = a.instance();
                (i.take_changed(&self.keys), BTreeMap::new())
            }
            Ui::ClapIdle(i) => {
                i.on_main_thread();
                i.flush_values(&[]);
                (i.take_changed(&self.keys), BTreeMap::new())
            }
            Ui::Vst3(i) => {
                let (m, values_changed) = i.take_edits();
                (values_changed || !m.is_empty(), m.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
            }
        }
    }

    /// 今を「変わっていない」とする（開いた直後。画面を作るときの変化は利用者の操作ではない）
    pub fn rebase(&mut self) {
        self.run();
        self.state = self.save_state();
        self.values = self.read();
    }

    /// 定期に呼ぶ。画面で変わっていたら、変わった結果
    pub fn tick(&mut self) -> Option<Edit> {
        let (changed, edits) = self.run();
        if changed { self.diff(edits) } else { None }
    }

    /// 閉じる前の最後の確かめ（知らせのない変化も見る。開いただけで変えていなければ None）
    pub fn finish(&mut self) -> Option<Edit> {
        let (_, edits) = self.run();
        self.diff(edits)
    }

    fn diff(&mut self, edits: BTreeMap<String, f64>) -> Option<Edit> {
        let state = self.save_state();
        let now = self.read();
        let mut values: BTreeMap<String, f64> = now.iter().filter(|(k, v)| self.values.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), *v)).collect();
        values.extend(edits);
        if state == self.state && values.is_empty() {
            return None;
        }
        self.state.clone_from(&state);
        self.values = now;
        Some(Edit { state, values })
    }
}

impl Shared {
    /// 知らせる（まだ受け取られていない分の値は残す）
    fn publish(&self, new: Edit) {
        let mut g = self.edit.lock().unwrap();
        let mut e = new;
        if let Some(old) = g.take() {
            for (k, v) in old.values {
                e.values.entry(k).or_insert(v);
            }
            if e.state.is_none() {
                e.state = old.state;
            }
        }
        *g = Some(e);
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::clap_abi::*;
    use crate::vst3_abi::*;
    use std::ffi::{c_char, c_void};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn wake(hwnd: usize) {
        if hwnd != 0 {
            unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
        }
    }

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_CLOSE {
            // 窓はまだ壊さない: ループを抜けて、プラグインの画面を片付けてから壊す（壊した窓の後始末をさせると落ちるものがある）
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        if m == WM_DESTROY {
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    pub fn run(info: crate::PluginInfo, e: PluginEffect, title: String, sh: &Shared) -> Result<()> {
        // インスタンスを作り、VST3 は画面も作る
        let made = Session::open(&info, &e).and_then(|s| {
            let mut view = std::ptr::null_mut();
            if let Ui::Vst3(i) = &s.ui {
                if i.controller.is_null() {
                    return Err(tr!("画面 (controller) がありません").into());
                }
                view = unsafe { (vtbl::<IEditControllerVtbl>(i.controller).createView)(i.controller, c"editor".as_ptr()) };
                if view.is_null() {
                    return Err(tr!("プラグインが画面を作りませんでした").into());
                }
            }
            Ok((s, view))
        });
        let (mut ses, view): (Session, *mut c_void) = match made {
            Ok(u) => u,
            Err(err) => return Err(err),
        };
        // 大きさ
        let (w, h) = match ses.clap() {
            Some(i) => {
                let Some(g) = i.gui else {
                    return Err(tr!("プラグインの画面を作れませんでした").into());
                };
                let api = CLAP_WINDOW_API_WIN32.as_ptr() as *const c_char;
                if !g.create.is_some_and(|f| unsafe { f(i.p, api, false) }) {
                    return Err(tr!("プラグインの画面を作れませんでした").into());
                }
                let (mut w, mut h) = (640u32, 400u32);
                if let Some(gs) = g.get_size {
                    unsafe { gs(i.p, &mut w, &mut h) };
                }
                (w as i32, h as i32)
            }
            None => {
                let mut r = ViewRect::default();
                unsafe { (vtbl::<IPlugViewVtbl>(view).getSize)(view, &mut r) };
                ((r.right - r.left).max(200), (r.bottom - r.top).max(100))
            }
        };
        let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let cls = wide("LemonTeaVideoPluginWindow");
        let wc = WNDCLASSW { style: 0, lpfnWndProc: Some(wndproc), cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst, hIcon: std::ptr::null_mut(), hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) }, hbrBackground: std::ptr::null_mut(), lpszMenuName: std::ptr::null(), lpszClassName: cls.as_ptr() };
        unsafe { RegisterClassW(&wc) };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rc = RECT { left: 0, top: 0, right: w, bottom: h };
        unsafe { AdjustWindowRect(&mut rc, style, 0) };
        let t = wide(&title);
        let hwnd = unsafe { CreateWindowExW(0, cls.as_ptr(), t.as_ptr(), style, CW_USEDEFAULT, CW_USEDEFAULT, rc.right - rc.left, rc.bottom - rc.top, std::ptr::null_mut(), std::ptr::null_mut(), hinst, std::ptr::null()) };
        // プラグインの画面を片付ける（親の窓を壊す前に呼ぶ）。`shown` は窓に付けたか
        let detach = |ses: &Session, shown: bool| match ses.clap() {
            Some(i) => {
                if let Some(d) = i.gui.and_then(|g| g.destroy) {
                    unsafe { d(i.p) };
                }
            }
            None => unsafe {
                if shown {
                    (vtbl::<IPlugViewVtbl>(view).removed)(view);
                }
                (vtbl::<FUnknownVtbl>(view).release)(view);
            },
        };
        if hwnd.is_null() {
            detach(&ses, false);
            return Err(tr!("窓を作れませんでした").into());
        }
        sh.hwnd.store(hwnd as usize, Ordering::Release);
        let attached = match ses.clap() {
            Some(i) => {
                let g = i.gui.unwrap();
                let win = clap_window { api: CLAP_WINDOW_API_WIN32.as_ptr() as *const c_char, ptr: hwnd as *mut c_void };
                let ok = g.set_parent.is_some_and(|f| unsafe { f(i.p, &win) });
                // show は false を返しても見えているものがあるので、結果は使わない
                if ok && let Some(f) = g.show {
                    unsafe { f(i.p) };
                }
                ok
            }
            None => (unsafe { (vtbl::<IPlugViewVtbl>(view).attached)(view, hwnd as *mut c_void, kPlatformTypeHWND.as_ptr() as *const c_char) }) == kResultOk,
        };
        if !attached {
            detach(&ses, false);
            unsafe { DestroyWindow(hwnd) };
            return Err(tr!("プラグインの画面を窓に付けられませんでした").into());
        }
        // 開いている間に閉じるよう頼まれた（エフェクトを消した・待ちきれなかった）ら、窓を出さない
        if sh.quit.load(Ordering::Acquire) {
            detach(&ses, true);
            unsafe { DestroyWindow(hwnd) };
            sh.hwnd.store(0, Ordering::Release);
            return Ok(());
        }
        // プラグインからの大きさの変更を受ける
        let frame = (ses.clap().is_none()).then(|| crate::vst3::plug_frame(hwnd as usize));
        if let Some(f) = frame {
            unsafe { (vtbl::<IPlugViewVtbl>(view).setFrame)(view, f as *mut c_void) };
        }
        unsafe { ShowWindow(hwnd, SW_SHOW) };
        ses.rebase();
        sh.opened.store(true, Ordering::Release);
        // 変わったかを見る
        unsafe { SetTimer(hwnd, 1, 200, None) };
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
            if r <= 0 {
                break;
            }
            if msg.message == WM_TIMER && msg.hwnd == hwnd {
                if let Some(e) = ses.tick() {
                    sh.publish(e);
                }
                if let Some(i) = ses.clap()
                    && i.shared.gui_closed.load(Ordering::Acquire)
                {
                    break;
                }
                if sh.quit.load(Ordering::Acquire) {
                    break;
                }
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Some(i) = ses.clap()
                && let Some((w, h)) = i.shared.resize.lock().unwrap().take()
            {
                resize_client(hwnd as usize, w as i32, h as i32);
            }
        }
        // 閉じる前の最後の変化
        if let Some(e) = ses.finish() {
            sh.publish(e);
        }
        if frame.is_some() {
            unsafe { (vtbl::<IPlugViewVtbl>(view).setFrame)(view, std::ptr::null_mut()) };
        }
        detach(&ses, true);
        if let Some(f) = frame {
            unsafe { (vtbl::<FUnknownVtbl>(f as *mut c_void).release)(f as *mut c_void) };
        }
        unsafe { DestroyWindow(hwnd) };
        sh.hwnd.store(0, Ordering::Release);
        drop(ses);
        Ok(())
    }

    /// 窓の中身を `w` x `h` にする（枠の分を足す）
    pub fn resize_client(hwnd: usize, w: i32, h: i32) {
        if hwnd == 0 || w <= 0 || h <= 0 {
            return;
        }
        let mut rc = RECT { left: 0, top: 0, right: w, bottom: h };
        unsafe {
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd as HWND);
            windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut rc, GetWindowLongW(hwnd as HWND, GWL_STYLE) as u32, 0, 0, if dpi == 0 { 96 } else { dpi });
            SetWindowPos(hwnd as HWND, std::ptr::null_mut(), 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

#[cfg(windows)]
pub(crate) use imp::resize_client;
#[cfg(not(windows))]
pub(crate) fn resize_client(_hwnd: usize, _w: i32, _h: i32) {}

unsafe impl Send for Ui {}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 処理と画面が分かれた VST3: 画面が performEdit だけで知らせた値も、値の欄に書き戻す（この PC の kHs Gain を土台に、知らせだけを送る）
    #[test]
    fn vst3_edits_reach_the_project() {
        let p = std::path::Path::new(r"C:\Program Files\Common Files\VST3\Kilohearts\kHs Gain.vst3");
        if !p.exists() {
            lemonteavideo_core::testsupport::skip_optional("VST3 の kHs Gain");
            return;
        }
        let info = crate::vst3::inspect(p).unwrap().into_iter().find(|i| i.kind == crate::Kind::AudioEffect).unwrap();
        let key = info.params.iter().find(|p| p.name.to_lowercase().contains("gain")).unwrap().key.clone();
        let e = PluginEffect::new(info.id.clone(), "g");
        let mut s = Session::open(&info, &e).unwrap();
        assert_eq!(s.tick(), None);
        let Ui::Vst3(i) = &s.ui else { panic!() };
        i.perform_edit(key.parse().unwrap(), 0.25);
        let ed = s.tick().expect("知らせがない");
        assert_eq!(ed.values.get(&key), Some(&0.25));
        assert_eq!(ed.apply_to(&e).params.get(&key), Some(&0.25));
        assert_eq!(s.tick(), None);
    }

    #[test]
    fn unread_edits_are_merged() {
        let sh = Shared::default();
        let ed = |k: &str, v: f64, st: &str| Edit { state: Some(st.into()), values: [(k.to_string(), v)].into() };
        sh.publish(ed("1", 0.1, "a"));
        sh.publish(ed("2", 0.2, "b"));
        sh.publish(ed("1", 0.3, "c"));
        let e = sh.edit.lock().unwrap().take().unwrap();
        assert_eq!(e.state.as_deref(), Some("c"));
        assert_eq!(e.values, [("1".to_string(), 0.3), ("2".to_string(), 0.2)].into());
    }
}

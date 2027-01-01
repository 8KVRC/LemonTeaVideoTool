//! 試験用の音源の中身（CLAP と VST3 で共通）: 立ち上がりも余韻もない正弦波（イベントの位置が 1 サンプルずれても分かる）と、画面。

use std::f64::consts::TAU;

struct Voice {
    id: i32,
    key: i16,
    vel: f64,
    cents: f64,
    phase: f64,
}

/// 値の番号
pub const VOLUME: u32 = 1;
/// 先読み（1 にすると、`LOOK` サンプル遅れる）
pub const AHEAD: u32 = 2;
/// 今の大きさ（読むだけ）
pub const METER: u32 = 3;
/// VST3 だけ: ピッチベンド（隠した値）と、遅れが変わった知らせ（隠した値）
pub const BEND: u32 = 4;
pub const LATE: u32 = 5;
pub const LOOK: usize = 64;

#[derive(Default)]
pub struct Tone {
    pub rate: f64,
    pub volume: f64,
    /// 半音
    pub bend: f64,
    /// 値の一覧にない状態
    pub octave: i64,
    list: Vec<Voice>,
    /// 先読みの分
    late: std::collections::VecDeque<[f64; 2]>,
    pub ahead: bool,
    /// いつも遅らせる長さ
    pub extra: usize,
}

impl Tone {
    pub fn on(&mut self, id: i32, key: i16, vel: f64, cents: f64) {
        self.list.push(Voice { id, key, vel, cents, phase: 0.0 });
    }

    pub fn off(&mut self, id: i32, key: i16) {
        self.list.retain(|v| v.key != key || (id >= 0 && v.id != id));
    }

    pub fn tune(&mut self, id: i32, cents: f64) {
        self.list.iter_mut().filter(|v| v.id == id).for_each(|v| v.cents = cents);
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.late.clear();
        self.late.resize(self.extra + if self.ahead { LOOK } else { 0 }, [0.0; 2]);
    }

    /// 次の 1 サンプル（音源）
    pub fn next(&mut self) -> f64 {
        let mut s = 0.0;
        for v in &mut self.list {
            s += (v.phase * TAU).sin() * v.vel;
            v.phase += 440.0 * (((v.key - 69) as f64 + self.bend + v.cents / 100.0) / 12.0 + self.octave as f64).exp2() / self.rate;
        }
        self.pass([s * self.volume; 2])[0]
    }

    /// 遅れの分を通す
    pub fn pass(&mut self, x: [f64; 2]) -> [f64; 2] {
        self.late.push_back(x);
        self.late.pop_front().unwrap()
    }
}

/// 使われ方の間違い（スレッドの役・バッファーの数など）。試験で、空なのを確かめる
pub static WRONG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn wrong(s: &str) {
    let mut w = WRONG.lock().unwrap();
    if w.len() < 100 {
        w.push(s.into());
    }
}

/// 処理で受け取った、曲の様子（テンポ・拍・小節の頭・拍子・再生中か・くり返しの頭と終わり）
pub static SEEN: std::sync::Mutex<[f64; 8]> = std::sync::Mutex::new([0.0; 8]);

/// 試験用の画面（子の窓）。左で `VOLUME` を 0.25 に、右で `octave` を 1 つ上げ、真ん中で大きさを変えるよう頼む
#[cfg(windows)]
pub mod pane {
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const CLASS: &str = "LtvTestPane";
    /// 塗る色（赤・緑・青）。左上の 8 x 8 だけは白
    pub const COLOR: [u8; 3] = [40, 144, 200];
    pub type Click = Box<dyn Fn(u32)>;

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let which = match m {
            WM_LBUTTONDOWN => 1,
            WM_RBUTTONDOWN => 2,
            WM_MBUTTONDOWN => 3,
            WM_XBUTTONDOWN => 4,
            WM_PAINT => {
                unsafe {
                    let mut p: PAINTSTRUCT = std::mem::zeroed();
                    let dc = BeginPaint(h, &mut p);
                    let b = CreateSolidBrush(COLOR[0] as u32 | (COLOR[1] as u32) << 8 | (COLOR[2] as u32) << 16);
                    FillRect(dc, &p.rcPaint, b);
                    DeleteObject(b);
                    // 左上に、白い四角
                    FillRect(dc, &RECT { left: 0, top: 0, right: 8, bottom: 8 }, GetStockObject(WHITE_BRUSH));
                    EndPaint(h, &p);
                }
                return 0;
            }
            _ => 0,
        };
        let f = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as *mut Click;
        if which > 0 && !f.is_null() {
            unsafe { (*f)(which) };
            return 0;
        }
        if m == WM_NCDESTROY && !f.is_null() {
            drop(unsafe { Box::from_raw(f) });
        }
        unsafe { DefWindowProcW(h, m, w, l) }
    }

    pub fn create(parent: usize, w: i32, h: i32, f: Click) -> usize {
        let class: Vec<u16> = CLASS.encode_utf16().chain([0]).collect();
        unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let c = WNDCLASSW { style: 0, lpfnWndProc: Some(proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: inst, hIcon: std::ptr::null_mut(), hCursor: std::ptr::null_mut(), hbrBackground: std::ptr::null_mut(), lpszMenuName: std::ptr::null(), lpszClassName: class.as_ptr() };
            RegisterClassW(&c);
            let n = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), WS_CHILD | WS_VISIBLE, 0, 0, w, h, parent as HWND, std::ptr::null_mut(), inst, std::ptr::null());
            SetWindowLongPtrW(n, GWLP_USERDATA, Box::into_raw(Box::new(f)) as isize as _);
            n as usize
        }
    }

    pub fn destroy(h: usize) {
        unsafe { DestroyWindow(h as HWND) };
    }

    pub fn size(h: usize, w: i32, ht: i32) {
        unsafe { MoveWindow(h as HWND, 0, 0, w, ht, 1) };
    }
}

// SPDX-License-Identifier: GPL-3.0-only
//! Windows に登録された ASIO のドライバーと、その 1 つ。ドライバーの関数は、作ったスレッドからだけ呼ぶ

use crate::proto::clean;
use crate::sample::Format;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fmt;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
use windows_sys::Win32::System::Com::CLSIDFromString;
use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::core::{GUID, HRESULT, w};

/// できなかった理由: 決まった言葉と、くわしいこと (README.md の「やり取りの決まり」)
#[derive(Debug)]
pub struct Trouble(pub &'static str, pub String);

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.0, clean(&self.1))
    }
}

// ---------------------------------------------------------------- 登録されたドライバー

pub struct Entry {
    /// レジストリのキーの名前 (設定に残すのは、これ)
    pub key: String,
    /// 画面に出す名前
    pub name: String,
    clsid: GUID,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn text(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|c| *c == 0).unwrap_or(w.len())])
}

/// レジストリの文字の値 (`value` が空なら、キーの既定の値)
fn value(root: HKEY, sub: &str, value: &str) -> Option<String> {
    let mut b = [0u16; 1024];
    let mut n = size_of_val(&b) as u32;
    // SAFETY: 文字列は 0 で終わり、b は n バイト書ける
    let r = unsafe { RegGetValueW(root, wide(sub).as_ptr(), wide(value).as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, std::ptr::null_mut(), b.as_mut_ptr().cast(), &mut n) };
    (r == ERROR_SUCCESS).then(|| text(&b))
}

/// ドライバーの DLL があるか (消したあとも、登録だけが残っていることがある)
fn present(clsid: &str) -> bool {
    let Some(path) = value(HKEY_CLASSES_ROOT, &format!("CLSID\\{clsid}\\InprocServer32"), "") else { return false };
    let mut b = [0u16; 1024];
    // SAFETY: 文字列は 0 で終わり、b は 1024 文字書ける
    let n = unsafe { ExpandEnvironmentStringsW(wide(path.trim_matches('"')).as_ptr(), b.as_mut_ptr(), b.len() as u32) };
    let path = if n == 0 || n as usize > b.len() { path } else { text(&b) };
    let path = std::path::Path::new(&path);
    // (名前だけのものは、Windows のフォルダから探される)
    path.components().count() < 2 || path.exists()
}

/// `HKEY_LOCAL_MACHINE\SOFTWARE\ASIO` にあるもの (64-bit)
pub fn list() -> Vec<Entry> {
    let mut all = Vec::new();
    let mut root: HKEY = std::ptr::null_mut();
    // SAFETY: 引数は、どれも呼んでいる間生きている
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\ASIO"), 0, KEY_READ, &mut root) } != ERROR_SUCCESS {
        return all;
    }
    for i in 0.. {
        let mut b = [0u16; 256];
        let mut n = b.len() as u32;
        // SAFETY: b は n 文字書ける
        if unsafe { RegEnumKeyExW(root, i, b.as_mut_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) } != ERROR_SUCCESS {
            break;
        }
        let key = text(&b[..n as usize]);
        let Some(id) = value(root, &key, "CLSID").map(|s| s.trim().to_string()) else { continue };
        let mut clsid = GUID::from_u128(0);
        // SAFETY: 文字列は 0 で終わる
        if unsafe { CLSIDFromString(wide(&id).as_ptr(), &mut clsid) } < 0 || !present(&id) {
            continue;
        }
        let name = value(root, &key, "Description").map(|s| clean(&s)).filter(|s| !s.is_empty()).unwrap_or_else(|| key.clone());
        all.push(Entry { key, name, clsid });
    }
    // SAFETY: root は開いてある
    unsafe { RegCloseKey(root) };
    all
}

// ---------------------------------------------------------------- 1 つのドライバー (src/shim.cpp)

unsafe extern "C" {
    fn drv_create(clsid: *const GUID, out: *mut *mut c_void) -> HRESULT;
    #[cfg(fake_driver)]
    fn drv_fake(options: *const c_char) -> *mut c_void;
    fn drv_release(d: *mut c_void);
    fn drv_init(d: *mut c_void, window: *mut c_void) -> c_int;
    fn drv_name(d: *mut c_void, name: *mut c_char);
    fn drv_error(d: *mut c_void, text: *mut c_char);
    fn drv_start(d: *mut c_void) -> i32;
    fn drv_stop(d: *mut c_void) -> i32;
    fn drv_channels(d: *mut c_void, inputs: *mut i32, outputs: *mut i32) -> i32;
    fn drv_latencies(d: *mut c_void, input: *mut i32, output: *mut i32) -> i32;
    fn drv_buffer_size(d: *mut c_void, min: *mut i32, max: *mut i32, preferred: *mut i32, step: *mut i32) -> i32;
    fn drv_can_rate(d: *mut c_void, rate: f64) -> i32;
    fn drv_get_rate(d: *mut c_void, rate: *mut f64) -> i32;
    fn drv_set_rate(d: *mut c_void, rate: f64) -> i32;
    fn drv_output(d: *mut c_void, channel: i32, kind: *mut i32, name: *mut c_char) -> i32;
    fn drv_create_buffers(d: *mut c_void, first: i32, count: i32, size: i32, halves: *mut *mut c_void) -> i32;
    fn drv_dispose_buffers(d: *mut c_void) -> i32;
    fn drv_control_panel(d: *mut c_void) -> i32;
    fn drv_output_ready(d: *mut c_void) -> i32;
    fn drv_error_word(e: i32) -> *const c_char;
    fn drv_format(kind: i32, bytes: *mut c_int, bits: *mut c_int, float: *mut c_int, big_endian: *mut c_int) -> c_int;
}

/// 前もって書ける所に、ドライバーの文字 (Windows の既定のコードページ) を書いてもらう
fn ansi(fill: impl FnOnce(*mut c_char)) -> String {
    let mut b = [0u8; 256];
    fill(b.as_mut_ptr().cast());
    b[255] = 0;
    let n = b.iter().position(|c| *c == 0).unwrap_or(0);
    let mut w = [0u16; 256];
    // SAFETY: b は n バイト読め、w は 256 文字書ける
    let got = if n == 0 { 0 } else { unsafe { MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), n as i32, w.as_mut_ptr(), w.len() as i32) } };
    clean(&String::from_utf16_lossy(&w[..got.max(0) as usize]))
}

pub struct Driver(*mut c_void);

impl Driver {
    /// 名前 `key` のドライバーを作って、始められるようにする。`window` は、設定画面などの持ち主になる窓
    pub fn load(key: &str, window: *mut c_void) -> Result<Driver, Trouble> {
        let mut p: *mut c_void = std::ptr::null_mut();
        #[cfg(fake_driver)]
        if let Some(o) = key.strip_prefix("fake:") {
            let o = std::ffi::CString::new(o).unwrap_or_default();
            // SAFETY: o は 0 で終わる
            p = unsafe { drv_fake(o.as_ptr()) };
        }
        if p.is_null() {
            let e = list().into_iter().find(|e| e.key == key).ok_or_else(|| Trouble("unknown", key.into()))?;
            // SAFETY: COM はこのスレッドで始めてある
            let r = unsafe { drv_create(&e.clsid, &mut p) };
            if r < 0 || p.is_null() {
                return Err(Trouble("load", format!("{r:#010x}")));
            }
        }
        let d = Driver(p);
        // SAFETY: (この下も) self.0 は、生きているドライバー
        if unsafe { drv_init(d.0, window) } == 0 {
            return Err(Trouble("init", d.error()));
        }
        Ok(d)
    }

    pub fn name(&self) -> String {
        ansi(|p| unsafe { drv_name(self.0, p) })
    }

    /// ドライバーの言う、できなかった理由
    fn error(&self) -> String {
        ansi(|p| unsafe { drv_error(self.0, p) })
    }

    /// 戻り値 `e` を、`what` ができなかった理由にする
    fn check(&self, what: &'static str, e: i32) -> Result<(), Trouble> {
        if e == 0 {
            return Ok(());
        }
        // SAFETY: 決まった文字列を返す
        let word = unsafe { CStr::from_ptr(drv_error_word(e)) }.to_string_lossy();
        Err(Trouble(what, format!("{word} {}", self.error())))
    }

    /// 出力の数
    pub fn outputs(&self) -> Result<u32, Trouble> {
        let (mut i, mut o) = (0, 0);
        self.check("outputs", unsafe { drv_channels(self.0, &mut i, &mut o) })?;
        if o > 0 { Ok(o as u32) } else { Err(Trouble("outputs", "none".into())) }
    }

    /// `n` 番目の出力の名前と、サンプルの形式 (使えない形式なら Err)
    pub fn output(&self, n: u32) -> (String, Result<Format, Trouble>) {
        let mut kind = -1;
        let mut r = 0;
        let name = ansi(|p| r = unsafe { drv_output(self.0, n as i32, &mut kind, p) });
        let (mut bytes, mut bits, mut float, mut big) = (0, 0, 0, 0);
        let format = self.check("format", r).and_then(|_| {
            // SAFETY: 4 つとも書ける
            let ok = unsafe { drv_format(kind, &mut bytes, &mut bits, &mut float, &mut big) } != 0;
            if ok { Ok(Format { bytes: bytes as usize, bits: bits as u32, float: float != 0, big_endian: big != 0 }) } else { Err(Trouble("format", kind.to_string())) }
        });
        (name, format)
    }

    /// 出力の遅れ (フレーム。バッファの切り替えから、その音が出るまで)
    pub fn delay(&self) -> Option<u32> {
        let (mut i, mut o) = (0, 0);
        (unsafe { drv_latencies(self.0, &mut i, &mut o) } == 0 && o >= 0).then_some(o as u32)
    }

    /// バッファの大きさ (最小, 最大, 勧めるもの, 刻み)
    pub fn buffer_sizes(&self) -> Result<(i32, i32, i32, i32), Trouble> {
        let mut s = (0, 0, 0, 0);
        self.check("buffers", unsafe { drv_buffer_size(self.0, &mut s.0, &mut s.1, &mut s.2, &mut s.3) })?;
        Ok(s)
    }

    pub fn can_rate(&self, rate: u32) -> bool {
        unsafe { drv_can_rate(self.0, rate as f64) == 0 }
    }

    pub fn rate(&self) -> Option<u32> {
        let mut r = 0.0;
        (unsafe { drv_get_rate(self.0, &mut r) } == 0 && (1000.0..10_000_000.0).contains(&r)).then_some(r.round() as u32)
    }

    pub fn set_rate(&self, rate: u32) -> bool {
        unsafe { drv_set_rate(self.0, rate as f64) == 0 }
    }

    /// 出力 `first` から `count` 個の、2 つ 1 組のバッファを作る
    pub fn create_buffers(&self, first: u32, count: u32, frames: u32) -> Result<Vec<[*mut u8; 2]>, Trouble> {
        let mut halves = [[std::ptr::null_mut::<c_void>(); 2]; 8];
        assert!(count as usize <= halves.len());
        // SAFETY: halves には、2 × count 個入る
        self.check("buffers", unsafe { drv_create_buffers(self.0, first as i32, count as i32, frames as i32, halves.as_mut_ptr().cast()) })?;
        let v: Vec<_> = halves[..count as usize].iter().map(|h| h.map(|p| p.cast::<u8>())).collect();
        if v.iter().flatten().any(|p| p.is_null()) {
            self.dispose_buffers();
            return Err(Trouble("buffers", "null".into()));
        }
        Ok(v)
    }

    pub fn dispose_buffers(&self) {
        unsafe { drv_dispose_buffers(self.0) };
    }

    pub fn start(&self) -> Result<(), Trouble> {
        self.check("start", unsafe { drv_start(self.0) })
    }

    pub fn stop(&self) {
        unsafe { drv_stop(self.0) };
    }

    /// 設定画面を開く。閉じるまで返ってこないドライバーと、開いたらすぐ返ってくるドライバーがある。「ない」と答えたら false
    pub fn panel(&self) -> bool {
        const NOT_PRESENT: i32 = -1000;
        unsafe { drv_control_panel(self.0) != NOT_PRESENT }
    }

    /// 書き終わったことを知らせる。使わないドライバーなら false
    pub fn ready(&self) -> bool {
        unsafe { drv_output_ready(self.0) == 0 }
    }

    pub fn raw(&self) -> *mut c_void {
        self.0
    }

    /// # Safety
    /// `d` は、生きているドライバーの `raw`
    pub unsafe fn stop_raw(d: *mut c_void) {
        unsafe { drv_stop(d) };
    }

    /// 同じドライバーの `ready` を、ドライバーからの呼び出しの中で呼ぶためのもの
    pub fn signal(&self) -> Signal {
        Signal(self.0)
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        unsafe { drv_release(self.0) };
    }
}

pub struct Signal(*mut c_void);

impl Signal {
    /// # Safety
    /// ドライバーが生きている間だけ
    pub unsafe fn ready(&self) {
        unsafe { drv_output_ready(self.0) };
    }
}

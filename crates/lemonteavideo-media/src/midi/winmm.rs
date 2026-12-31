//! Windows: WinMM。
//!
//! 名前は 31 文字までしか分からない。同じ名前の機器が 2 つあれば、番号で分ける（`super::number`）。
//! 抜いたことは WinMM からは分からないので、OS のデバイスの知らせ（`gone`）で、機器の道筋（`\\?\…`）ごとに覚えておく。

use super::{Sink, number};
use crate::clock::ticks as now;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Media::Audio::*;
use windows_sys::Win32::Media::Multimedia::DRV_QUERYDEVICEINTERFACE;
use windows_sys::Win32::Media::{MMSYSERR_ALLOCATED, MMSYSERR_NOERROR, MMSYSERR_NOMEM};

/// MIM_DATA・MIM_MOREDATA
const DATA: [u32; 2] = [0x3C3, 0x3CC];

/// つながっている機器の名前（番号の順）
pub fn list() -> Vec<String> {
    // SAFETY: c は書ける
    let name = |i: u32| unsafe {
        let mut c = MIDIINCAPSW::default();
        let r = midiInGetDevCapsW(i as usize, &mut c, size_of::<MIDIINCAPSW>() as u32);
        let n = c.szPname;
        // （調べている間に抜かれたもの）
        (r == MMSYSERR_NOERROR).then(|| String::from_utf16_lossy(&n[..n.iter().position(|c| *c == 0).unwrap_or(n.len())]).trim().to_string())
    };
    number((0..unsafe { midiInGetNumDevs() }).map(|i| name(i).unwrap_or_default()).collect())
}

/// 外れたことのある機器の道筋（小文字）。`Port::open` で開くときに、その機器の分を消す
fn gone() -> MutexGuard<'static, BTreeSet<String>> {
    static GONE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    GONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// OS から、機器が外れたときに呼ばれる
unsafe extern "system" fn removed(_: HCMNOTIFICATION, _: *const c_void, what: CM_NOTIFY_ACTION, data: *const CM_NOTIFY_EVENT_DATA, _: u32) -> u32 {
    if what == CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL && !data.is_null() {
        // SAFETY: デバイスのインターフェースの知らせなので、道筋の文字（0 で終わる）がある
        let path = unsafe {
            let p = (&raw const (*data).u.DeviceInterface.SymbolicLink).cast::<u16>();
            let n = (0..2048).take_while(|i| *p.add(*i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n)).to_lowercase()
        };
        let mut g = gone();
        if g.len() > 500 {
            g.clear();
        }
        g.insert(path);
    }
    0
}

/// 機器が外れた知らせを、受け取り始める（1 度だけ。アプリが終わるまで）
fn watch() {
    static ONE: Once = Once::new();
    ONE.call_once(|| {
        let f = CM_NOTIFY_FILTER { cbSize: size_of::<CM_NOTIFY_FILTER>() as u32, Flags: CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES, FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, ..Default::default() };
        let mut h: HCMNOTIFICATION = Default::default();
        // SAFETY: f と h は、呼んでいる間生きている。`removed` は、いつまでもある
        let r = unsafe { CM_Register_Notification(&f, std::ptr::null(), Some(removed), &mut h) };
        if r != CR_SUCCESS {
            eprintln!("MIDI の機器の抜き差しの知らせを受け取れません (番号 {r})");
        }
    });
}

/// `at` 番目の機器の道筋（小文字。分からなければ空）
fn path(at: u32) -> String {
    let mut b = [0u16; 1024];
    // SAFETY: 書き込む先は、渡した大きさまで
    let r = unsafe { midiInMessage(at as usize as HMIDIIN, DRV_QUERYDEVICEINTERFACE, b.as_mut_ptr() as usize, size_of_val(&b)) };
    if r != MMSYSERR_NOERROR {
        return String::new();
    }
    String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).to_lowercase()
}

/// 開いている機器
pub struct Port {
    path: String,
    handle: HMIDIIN,
    /// コールバックに渡しているもの
    to: *mut Sink,
}

// SAFETY: WinMM の関数は、どのスレッドから呼んでもよい。`to` は、閉じてから片付ける
unsafe impl Send for Port {}

/// 機器のスレッドから呼ばれる
unsafe extern "system" fn told(_: HMIDIIN, what: u32, to: usize, data: usize, _: usize) {
    if DATA.contains(&what) {
        let [a, b, c, _] = (data as u32).to_le_bytes();
        // SAFETY: 閉じるまで、`Port` が持っている
        unsafe { (*(to as *const Sink))(now(), [a, b, c]) };
    }
}

impl Port {
    pub fn open(id: &str, to: Sink) -> Result<Port, String> {
        let at = list().iter().position(|n| n == id).ok_or(tr!("つながっていません"))?;
        watch();
        let path = path(at as u32);
        gone().remove(&path);
        let mut p = Port { path, handle: std::ptr::null_mut(), to: Box::into_raw(Box::new(to)) };
        // SAFETY: `to` は、閉じるまで生きている
        let r = unsafe { midiInOpen(&mut p.handle, at as u32, told as *const () as usize, p.to as usize, CALLBACK_FUNCTION) };
        if r != MMSYSERR_NOERROR {
            p.handle = std::ptr::null_mut();
            return Err(match r {
                MMSYSERR_ALLOCATED | MMSYSERR_NOMEM => tr!("ほかのアプリが使っています").into(),
                r => tf!("開けませんでした (番号 {r})"),
            });
        }
        match unsafe { midiInStart(p.handle) } {
            MMSYSERR_NOERROR => Ok(p),
            r => Err(tf!("開けませんでした (番号 {r})")),
        }
    }

    pub fn alive(&self) -> bool {
        self.path.is_empty() || !gone().contains(&self.path)
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: 閉じたあとは、コールバックは呼ばれない
        unsafe {
            if !self.handle.is_null() {
                midiInStop(self.handle);
                midiInReset(self.handle);
                midiInClose(self.handle);
            }
            drop(Box::from_raw(self.to));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 外れた知らせは、道筋ごとに覚える（大文字と小文字は同じとみなす）。開き直すと、忘れる
    #[test]
    fn a_removed_device_is_remembered() {
        let name: Vec<u16> = "\\\\?\\USB#VID_LTV&TEST#{Global}\0".encode_utf16().collect();
        // 知らせの形（種類・GUID のあとに、道筋の文字が続く）
        let mut b = vec![0u64; 64];
        let d = b.as_mut_ptr().cast::<CM_NOTIFY_EVENT_DATA>();
        // SAFETY: b は、文字の入る大きさがある
        unsafe {
            std::ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut (*d).u.DeviceInterface.SymbolicLink).cast::<u16>(), name.len());
            removed(Default::default(), std::ptr::null(), CM_NOTIFY_ACTION_DEVICEINTERFACEARRIVAL, d, 0);
            assert!(!gone().contains("\\\\?\\usb#vid_ltv&test#{global}"));
            removed(Default::default(), std::ptr::null(), CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, d, 0);
        }
        assert!(gone().remove("\\\\?\\usb#vid_ltv&test#{global}"));
        watch();
        assert_eq!(path(9999), "");
        assert!(Port::open("ない機器", std::sync::Arc::new(|_, _| {})).is_err());
    }
}

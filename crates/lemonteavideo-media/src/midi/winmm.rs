//! Windows: WinMM。
//!
//! 名前は 31 文字までしか分からない。同じ名前の機器が 2 つあれば、番号で分ける（`super::number`）。
//! 抜いたことは知らせてもらえないので、一覧から消えたら、抜いたものとみなす（`super::Hub`）。

use super::{Sink, number};
use crate::clock::ticks as now;
use windows_sys::Win32::Media::Audio::*;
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

/// 開いている機器
pub struct Port {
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
        let mut p = Port { handle: std::ptr::null_mut(), to: Box::into_raw(Box::new(to)) };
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

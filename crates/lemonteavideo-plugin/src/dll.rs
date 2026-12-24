//! DLL の読み込み。読み込んだ DLL は解放しない（プラグインの中のスレッド・静的な値が残っていても落ちないように）。
//! 同じファイルは 1 回だけ読み込む

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct Library {
    handle: usize,
    #[allow(dead_code)]
    pub path: PathBuf,
}

static LOADED: Mutex<Option<HashMap<PathBuf, Arc<Library>>>> = Mutex::new(None);

impl Library {
    /// 読み込む（DLL の依存はそのフォルダからも探す。今のフォルダからは、起動のときに外してあるので探さない）
    pub fn load(path: &Path) -> Result<Arc<Library>, String> {
        let key = path.to_path_buf();
        let mut g = LOADED.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        if let Some(l) = map.get(&key) {
            return Ok(l.clone());
        }
        let h = load_raw(path)?;
        let l = Arc::new(Library { handle: h, path: key.clone() });
        map.insert(key, l.clone());
        Ok(l)
    }

    /// 試験用: 読み込まずに場所だけ持つ（関数を直接登録するとき）
    pub fn fake(path: &Path) -> Library {
        Library { handle: 0, path: path.to_path_buf() }
    }

    /// 公開された名前（関数・データ）の場所
    pub fn sym(&self, name: &str) -> Option<*const c_void> {
        if self.handle == 0 {
            return None;
        }
        sym_raw(self.handle, name)
    }
}

/// 今のフォルダを DLL の探し先から外す。プラグインを調べる子のプロセスの初めに呼ぶ（本体は `lemonteavideo_media::dll_search::guard`。
/// 受け取ったプロジェクトのフォルダに、プラグインの使う DLL と同じ名前のものが仕込まれていても読まない）
pub(crate) fn guard_search() {
    #[cfg(windows)]
    // SAFETY: 空の文字列を渡すだけ
    unsafe {
        windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW([0u16].as_ptr());
    }
}

#[cfg(windows)]
fn load_raw(path: &Path) -> Result<usize, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe { LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if h.is_null() {
        let e = std::io::Error::last_os_error();
        return Err(tf!("DLL を読み込めません: {e}"));
    }
    Ok(h as usize)
}

#[cfg(windows)]
fn sym_raw(h: usize, name: &str) -> Option<*const c_void> {
    use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
    let n = std::ffi::CString::new(name).ok()?;
    let p = unsafe { GetProcAddress(h as _, n.as_ptr() as *const u8) }?;
    Some(p as *const c_void)
}

#[cfg(not(windows))]
fn load_raw(_path: &Path) -> Result<usize, String> {
    Err(tr!("この OS ではプラグインを読み込めません").into())
}

#[cfg(not(windows))]
fn sym_raw(_h: usize, _name: &str) -> Option<*const c_void> {
    None
}

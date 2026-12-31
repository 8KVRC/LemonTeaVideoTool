//! DLL（Linux は .so、macOS は .dylib）の読み込み。読み込んだ DLL は解放しない（プラグインの中のスレッド・静的な値が残っていても落ちないように）。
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

    /// `path` を、このプロセスで読み込んだことがあるか（ファイルを替えても、前の中身のまま動く）
    pub fn loaded(path: &Path) -> bool {
        LOADED.lock().unwrap().as_ref().is_some_and(|m| m.contains_key(path))
    }

    /// OS の持っている番号（Linux の VST3 の初期化に渡す）
    #[cfg(target_os = "linux")]
    pub fn handle(&self) -> *mut c_void {
        self.handle as *mut c_void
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

#[cfg(unix)]
fn load_raw(path: &Path) -> Result<usize, String> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // RTLD_NOW: 足りない関数があれば、使うときに落ちるのではなく、ここで失敗する。RTLD_LOCAL: プラグインどうしの同じ名前が混ざらない
    // SAFETY: c は 0 で終わる文字列。dlerror の文字列は、次に呼ぶまで読める
    unsafe {
        let h = libc::dlopen(c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if h.is_null() {
            let e = libc::dlerror();
            let e = if e.is_null() { String::new() } else { std::ffi::CStr::from_ptr(e).to_string_lossy().into_owned() };
            return Err(tf!("DLL を読み込めません: {e}"));
        }
        Ok(h as usize)
    }
}

#[cfg(unix)]
fn sym_raw(h: usize, name: &str) -> Option<*const c_void> {
    let n = std::ffi::CString::new(name).ok()?;
    // SAFETY: h は dlopen で開いて、閉じていない番号
    let p = unsafe { libc::dlsym(h as *mut c_void, n.as_ptr()) };
    (!p.is_null()).then_some(p as *const c_void)
}

/// この OS での DLL のファイル名（`ltv_samples` → `ltv_samples.dll`・`libltv_samples.so`・`libltv_samples.dylib`）
pub fn file_name(lib: &str) -> String {
    format!("{}{lib}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)
}

/// プラグインの場所から、実際に読み込むファイル。フォルダの形（バンドル）なら、その中の、この OS のもの:
/// VST3 は `Contents/x86_64-win/名前.vst3`・`Contents/x86_64-linux/名前.so`・`Contents/MacOS/名前`。macOS の CLAP も `Contents/MacOS/名前`
pub fn binary(p: &Path) -> PathBuf {
    if p.is_dir() {
        let name = p.file_name().map(PathBuf::from).unwrap_or_default();
        let (arch, name) = if cfg!(windows) {
            ("x86_64-win".to_string(), name)
        } else if cfg!(target_os = "macos") {
            ("MacOS".to_string(), name.with_extension(""))
        } else {
            (format!("{}-linux", std::env::consts::ARCH), name.with_extension("so"))
        };
        let dir = p.join("Contents").join(arch);
        let inner = dir.join(name);
        if inner.is_file() {
            return inner;
        }
        // macOS では、フォルダと違う名前のこともある（Info.plist で決まる）。1 つだけなら、それ
        if cfg!(target_os = "macos") {
            let mut all = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|f| f.is_file());
            if let (Some(one), None) = (all.next(), all.next()) {
                return one;
            }
        }
    }
    p.to_path_buf()
}

/// OpenFX のバンドル（`名前.ofx.bundle`）の中の、この OS のもののフォルダ
pub(crate) const OFX_ARCH: &str = if cfg!(windows) {
    "Win64"
} else if cfg!(target_os = "macos") {
    "MacOS"
} else if cfg!(target_arch = "aarch64") {
    "Linux-aarch64"
} else {
    "Linux-x86-64"
};

//! DLL を今のフォルダ (カレントフォルダ) から探さないようにする。
//!
//! Windows は、名前だけで読む DLL を exe のフォルダ・Windows のフォルダの次に今のフォルダからも探す。プロジェクトのファイルを
//! ダブルクリックして開くと今のフォルダはそのプロジェクトのフォルダになるので、受け取ったフォルダに `dxcompiler.dll`（画面の描画が
//! 探す。ふつうの PC にはない）や `nvcuda.dll`（NVIDIA でない PC にはない）という名前の DLL が仕込まれていると、開いただけで中のコードが動いた。

/// 今のフォルダを DLL の探し先から外す（子のプロセスにも引き継がれる）。各 exe の main のいちばん初めに呼ぶ。
/// 環境変数 PATH は残す（外部のプラグインの DLL が、PATH に入れたランタイムを使うことがある）
#[cfg(windows)]
pub fn guard() {
    // SAFETY: 空の文字列を渡すだけ
    unsafe {
        windows_sys::Win32::System::LibraryLoader::SetDllDirectoryW([0u16].as_ptr());
    }
}

#[cfg(not(windows))]
pub fn guard() {}

/// Windows のフォルダ (System32) にある DLL だけを読む（ドライバーの `nvcuda.dll` など）。なければ null
#[cfg(windows)]
pub(crate) fn load_system(name: &str) -> *mut std::ffi::c_void {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: 0 で終わる名前を渡す。読んだ DLL は解放しない
    unsafe { LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW, LoadLibraryW};

    const CHILD: &str = "LTV_TEST_DLL_SEARCH";

    /// 今のフォルダに置かれた DLL を、`guard` のあとは名前だけの読み込みで読まない（プラグインの読み方でも）。DLL の探し先と今の
    /// フォルダはプロセス全体のものなので、この試験の exe をもう 1 つ起動して確かめる
    #[test]
    fn planted_dll_is_not_loaded() {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        if std::env::var_os(CHILD).is_some() {
            // SAFETY: Windows の version.dll の写しを読むだけ
            unsafe {
                // 直す前の危険: 今のフォルダのものを読む
                assert!(!LoadLibraryW(wide("ltv_planted_a.dll").as_ptr()).is_null(), "試験の前提: 今のフォルダの DLL を読める");
                assert!(load_system("ltv_planted_b.dll").is_null(), "System32 だけのはずが今のフォルダから読んだ");
                guard();
                assert!(LoadLibraryW(wide("ltv_planted_b.dll").as_ptr()).is_null(), "今のフォルダの DLL を読んだ");
                assert!(LoadLibraryExW(wide("ltv_planted_b.dll").as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH).is_null(), "今のフォルダの DLL を読んだ (プラグインの読み方)");
                // 場所を決めて読むもの・Windows のものは読める
                let full = std::env::current_dir().unwrap().join("ltv_planted_b.dll");
                assert!(!LoadLibraryW(wide(&full.to_string_lossy()).as_ptr()).is_null());
                assert!(!load_system("version.dll").is_null());
            }
            return;
        }
        let dir = std::env::temp_dir().join(format!("ltv_dll_search_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sys = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("version.dll");
        for n in ["ltv_planted_a.dll", "ltv_planted_b.dll"] {
            std::fs::copy(&sys, dir.join(n)).unwrap();
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "dll_search::tests::planted_dll_is_not_loaded", "--nocapture"])
            .env(CHILD, "1")
            .current_dir(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && text.contains("1 passed"), "{text}");
    }
}

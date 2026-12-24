//! Windows のシャットダウン・再起動・サインアウトのとき、保存していない編集を自動保存に書いてから終わる。
//!
//! winit も eframe もセッションの終わり (WM_ENDSESSION) を扱わないので、そのままでは確認も自動保存もなく終わる。
//! 別のスレッドに見えない窓を 1 つ作って知らせを受ける (画面のスレッドが書き出しの準備などで忙しくても書けるように)。
//! 書く中身は、編集のたびに `update` で預けておく。終わらせるのを止めはしない: 次に起動したとき、自動保存から復元できる。

use lemonteavideo_core::Project;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// 書くもの: プロジェクト・元のファイルの場所・自動保存のファイル
struct Pending {
    project: Arc<Project>,
    source: Option<PathBuf>,
    file: PathBuf,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// 今の編集を預ける。`None` なら保存していない変更はない
pub fn update(p: Option<(Arc<Project>, Option<PathBuf>, PathBuf)>) {
    *PENDING.lock().unwrap() = p.map(|(project, source, file)| Pending { project, source, file });
}

/// 預かっている編集を自動保存に書く
pub fn write_now() {
    write(PENDING.lock().unwrap_or_else(|e| e.into_inner()).take());
}

fn write(p: Option<Pending>) {
    let Some(p) = p else { return };
    if let Err(e) = crate::autosave::write(&p.project, p.source.as_deref(), &p.file) {
        eprintln!("終了の前の自動保存に失敗しました: {} ({e})", p.file.display());
    }
}

/// 画面のスレッドがパニックしたら (アプリが終わる)、預かっている編集を自動保存に書く。`crash::install` のあとに呼ぶ
pub fn write_on_panic() {
    let main = std::thread::current().id();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        prev(info);
        if std::thread::current().id() == main {
            // 預けている途中で落ちたときは、待たずにあきらめる。受け止めて続けることもあるので、預かったものは残す
            let p = PENDING.try_lock().ok().and_then(|g| g.as_ref().map(|p| Pending { project: p.project.clone(), source: p.source.clone(), file: p.file.clone() }));
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(p)));
        }
    }));
}

/// 知らせを受け始める
#[cfg(windows)]
pub fn start() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW, WM_ENDSESSION, WNDCLASSW, WS_POPUP};

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // w が 0 なら、ほかのアプリが断るなどしてシャットダウンが取りやめになった
        if msg == WM_ENDSESSION && w != 0 {
            let _ = std::panic::catch_unwind(write_now);
            return 0;
        }
        // SAFETY: 受け取ったものをそのまま既定の処理に渡す
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    let _ = std::thread::Builder::new().name("session-end".into()).spawn(|| {
        let class: Vec<u16> = "LemonTeaVideoSessionEnd\0".encode_utf16().collect();
        // SAFETY: class は窓を作り終えるまで生きている。窓とメッセージの受け取りは同じスレッド
        unsafe {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&wc);
            // メッセージ専用の窓 (HWND_MESSAGE) にはセッションの終わりが届かないので、見せないふつうの窓にする
            let h = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            if h.is_null() {
                eprintln!("シャットダウンの知らせを受ける窓を作れません");
                return;
            }
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        }
    });
}

#[cfg(not(windows))]
pub fn start() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 画面のスレッドがパニックしたら、預けてある編集が自動保存のファイルに書かれる (ほかのスレッドのパニックでは書かない)
    #[test]
    fn panic_writes_the_pending_edit() {
        let dir = std::env::temp_dir().join(format!("ltv-panic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.ltvproj");
        update(Some((Arc::new(Project::new("試験の編集", lemonteavideo_core::SequenceSettings::default())), None, file.clone())));
        write_on_panic();
        let _ = std::thread::spawn(|| panic!("試験用 (別のスレッド)")).join();
        assert!(!file.exists());
        let _ = std::panic::catch_unwind(|| panic!("試験用"));
        let written = lemonteavideo_core::io::load(&file);
        update(None);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(written.expect("自動保存を読めません").0.name, "試験の編集");
    }
}

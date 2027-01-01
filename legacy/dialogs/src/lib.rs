//! ファイルとフォルダを選ぶ窓。本家の rfd と同じ呼び方で、中は Windows 2000 からある `GetOpenFileNameW`・`GetSaveFileNameW`・`SHBrowseForFolderW`。
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use lemonteavideo_i18n::{tf, tr};
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MB_YESNO, MB_YESNOCANCEL, MessageBoxW, SendMessageW};

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn owner() -> HWND {
    // SAFETY: 引数のない Win32 の呼び出し
    unsafe { GetActiveWindow() }
}

/// もうあるファイルに上書きしてよいか
fn replace(p: &Path) -> bool {
    let name = p.file_name().unwrap_or_default().to_string_lossy();
    let d = MessageDialog::new().set_title(tr!("上書きの確認")).set_description(tf!("「{name}」は、もうあります。上書きしますか?"));
    d.set_level(MessageLevel::Warning).set_buttons(MessageButtons::YesNo).show() == MessageDialogResult::Yes
}

#[derive(Clone, Debug, Default)]
pub struct FileDialog {
    filters: Vec<(String, Vec<String>)>,
    title: Option<String>,
    dir: Option<PathBuf>,
    name: Option<String>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add_filter(mut self, name: impl Into<String>, extensions: &[impl ToString]) -> Self {
        self.filters.push((name.into(), extensions.iter().map(|e| e.to_string()).collect()));
        self
    }
    pub fn set_title(mut self, t: impl Into<String>) -> Self {
        self.title = Some(t.into());
        self
    }
    pub fn set_directory(mut self, p: impl AsRef<Path>) -> Self {
        self.dir = Some(p.as_ref().to_path_buf());
        self
    }
    /// 名前に使えない文字があると、窓は出ずに失敗するので、「_」に替える (タイムラインの名前などが、そのまま来る)
    pub fn set_file_name(mut self, n: impl Into<String>) -> Self {
        self.name = Some(n.into().replace(|c: char| c < ' ' || r#"\/:*?"<>|"#.contains(c), "_"));
        self
    }
    /// 持ち主は、いつも今の窓
    pub fn set_parent<W: ?Sized>(self, _w: &W) -> Self {
        self
    }

    /// 「名前\0*.a;*.b\0…\0」の形
    fn filter(&self) -> Vec<u16> {
        let mut v: Vec<u16> = Vec::new();
        for (n, e) in &self.filters {
            let p = e.iter().map(|x| if x == "*" || x.is_empty() { "*.*".into() } else { format!("*.{x}") }).collect::<Vec<_>>().join(";");
            v.extend(wide(n));
            v.extend(wide(p));
        }
        v.push(0);
        v
    }

    fn ask(&self, save: bool, many: bool) -> Option<Vec<PathBuf>> {
        let mut buf = vec![0u16; 65_536];
        // いくつも選べる窓では、空白で名前を区切るので、空白のある名前は、はじめに入れておけない
        if let Some(n) = self.name.as_ref().filter(|n| !(many && n.contains(' '))) {
            let n = wide(n);
            buf[..n.len()].copy_from_slice(&n);
        }
        let (filter, title, dir) = (self.filter(), self.title.as_ref().map(wide), self.dir.as_ref().map(wide));
        let ext = self.filters.first().and_then(|f| f.1.first()).filter(|e| *e != "*").map(wide);
        // SAFETY: 渡す文字列と buf は、呼んでいる間生きている
        unsafe {
            let mut o: OPENFILENAMEW = std::mem::zeroed();
            o.lStructSize = size_of::<OPENFILENAMEW>() as u32;
            o.hwndOwner = owner();
            o.lpstrFilter = if self.filters.is_empty() { std::ptr::null() } else { filter.as_ptr() };
            o.lpstrFile = buf.as_mut_ptr();
            o.nMaxFile = buf.len() as u32;
            o.lpstrTitle = title.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
            o.lpstrInitialDir = dir.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
            o.lpstrDefExt = ext.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
            o.Flags = OFN_EXPLORER | OFN_HIDEREADONLY | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST } | if many { OFN_ALLOWMULTISELECT } else { 0 };
            let show = |o: &mut OPENFILENAMEW| (if save { GetSaveFileNameW(o) } else { GetOpenFileNameW(o) }) != 0;
            if !show(&mut o) {
                // 「やめた」のではなく、初めの名前が受け付けられなかったときは、名前なしで出し直す
                if CommDlgExtendedError() == 0 {
                    return None;
                }
                buf[0] = 0;
                o.lpstrFile = buf.as_mut_ptr();
                if !show(&mut o) {
                    return None;
                }
            }
        }
        // 1 つなら、そのパス。いくつもなら「フォルダ\0名前\0名前\0\0」
        let mut parts = buf.split(|c| *c == 0).take_while(|p| !p.is_empty()).map(|p| PathBuf::from(OsString::from_wide(p)));
        let first = parts.next()?;
        let rest: Vec<PathBuf> = parts.map(|n| first.join(n)).collect();
        Some(if !many || rest.is_empty() { vec![first] } else { rest })
    }

    pub fn pick_file(self) -> Option<PathBuf> {
        self.ask(false, false)?.into_iter().next()
    }
    pub fn pick_files(self) -> Option<Vec<PathBuf>> {
        self.ask(false, true)
    }
    pub fn save_file(mut self) -> Option<PathBuf> {
        loop {
            let p = self.ask(true, false)?.into_iter().next()?;
            let Some(fixed) = self.uncut(&p) else { return Some(p) };
            // 窓が「上書きしますか」と確かめたのは、切れた名前の方なので、付け直した名前は、ここで確かめる
            if !fixed.exists() || replace(&fixed) {
                return Some(fixed);
            }
            self.name = fixed.file_name().map(|n| n.to_string_lossy().into_owned());
            self.dir = fixed.parent().map(Path::to_path_buf);
        }
    }

    /// 窓が付ける拡張子は、3 文字までと決まっている (資料)。切れていたら (「作品.ltv」)、付け直したもの (「作品.ltvproj」)
    fn uncut(&self, p: &Path) -> Option<PathBuf> {
        let want = self.filters.first().and_then(|f| f.1.first()).filter(|e| e.len() > 3)?;
        let short = &want[..3];
        let cut = p.extension().is_some_and(|e| e.eq_ignore_ascii_case(short)) && !self.filters.iter().any(|f| f.1.iter().any(|x| x.eq_ignore_ascii_case(short)));
        cut.then(|| p.with_extension(want))
    }

    pub fn pick_folder(self) -> Option<PathBuf> {
        unsafe extern "system" fn start(h: HWND, msg: u32, _: LPARAM, dir: LPARAM) -> i32 {
            const BFFM_INITIALIZED: u32 = 1;
            const BFFM_SETSELECTIONW: u32 = 0x467;
            if msg == BFFM_INITIALIZED && dir != 0 {
                // SAFETY: dir は、窓が閉じるまで生きている文字列
                unsafe { SendMessageW(h, BFFM_SETSELECTIONW, 1, dir) };
            }
            0
        }
        let (title, dir) = (wide(self.title.as_deref().unwrap_or("")), self.dir.as_ref().map(wide));
        // SAFETY: 渡す文字列は呼んでいる間生きている。返ってきた印は CoTaskMemFree で返す
        unsafe {
            let ole = OleInitialize(std::ptr::null()) >= 0;
            let mut name = [0u16; 260];
            let b = BROWSEINFOW {
                hwndOwner: owner(),
                pszDisplayName: name.as_mut_ptr(),
                lpszTitle: title.as_ptr(),
                ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
                lpfn: Some(start),
                lParam: dir.as_ref().map_or(0, |d| d.as_ptr() as isize),
                ..std::mem::zeroed()
            };
            let id = SHBrowseForFolderW(&b);
            let mut out = [0u16; 260];
            let ok = !id.is_null() && SHGetPathFromIDListW(id, out.as_mut_ptr()) != 0;
            CoTaskMemFree(id as *const c_void);
            if ole {
                OleUninitialize();
            }
            let n = out.iter().position(|c| *c == 0).unwrap_or(0);
            (ok && n > 0).then(|| OsString::from_wide(&out[..n]).into())
        }
    }

    pub fn pick_folders(self) -> Option<Vec<PathBuf>> {
        self.pick_folder().map(|p| vec![p])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MessageLevel {
    #[default]
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MessageButtons {
    #[default]
    Ok,
    OkCancel,
    YesNo,
    YesNoCancel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MessageDialogResult {
    Yes,
    No,
    Ok,
    #[default]
    Cancel,
}

#[derive(Clone, Debug, Default)]
pub struct MessageDialog {
    title: String,
    text: String,
    level: MessageLevel,
    buttons: MessageButtons,
}

impl MessageDialog {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set_title(mut self, t: impl Into<String>) -> Self {
        self.title = t.into();
        self
    }
    pub fn set_description(mut self, t: impl Into<String>) -> Self {
        self.text = t.into();
        self
    }
    pub fn set_level(mut self, l: MessageLevel) -> Self {
        self.level = l;
        self
    }
    pub fn set_buttons(mut self, b: MessageButtons) -> Self {
        self.buttons = b;
        self
    }
    pub fn show(self) -> MessageDialogResult {
        let icon = match self.level {
            MessageLevel::Info => MB_ICONINFORMATION,
            MessageLevel::Warning => MB_ICONWARNING,
            MessageLevel::Error => MB_ICONERROR,
        };
        let b = match self.buttons {
            MessageButtons::Ok => MB_OK,
            MessageButtons::OkCancel => MB_OKCANCEL,
            MessageButtons::YesNo => MB_YESNO,
            MessageButtons::YesNoCancel => MB_YESNOCANCEL,
        };
        // SAFETY: 文字列は 0 で終わる
        match unsafe { MessageBoxW(owner(), wide(&self.text).as_ptr(), wide(&self.title).as_ptr(), icon | b) } {
            1 => MessageDialogResult::Ok,
            6 => MessageDialogResult::Yes,
            7 => MessageDialogResult::No,
            _ => MessageDialogResult::Cancel,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本物の窓を出して、別のスレッドから OK を押す。画面に出るので、ふだんは飛ばす:
    /// `cargo test -p rfd -- --ignored --test-threads 1`
    #[test]
    #[ignore = "本物の窓が出る"]
    fn real_dialogs_give_the_path() {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetDlgItem, IDCANCEL, IDOK, IsWindowVisible, PostMessageW, WM_COMMAND};
        unsafe extern "system" fn ok(h: HWND, _: LPARAM) -> i32 {
            // SAFETY: h は列挙中の窓
            unsafe {
                // OK だけの知らせる窓では、そのボタンの番号が IDCANCEL (Esc でも閉じるように)
                if IsWindowVisible(h) != 0
                    && let Some(id) = [IDOK, IDCANCEL].into_iter().find(|i| !GetDlgItem(h, *i).is_null())
                {
                    PostMessageW(h, WM_COMMAND, id as usize, 0);
                }
            }
            1
        }
        /// 窓を出すスレッドを見張って、閉じるまで、ときどき OK を押す (中身がそろう前に押しても、効かないため)
        fn press<T>(show: impl FnOnce() -> T) -> T {
            use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
            // SAFETY: 引数のない呼び出し
            let me = unsafe { GetCurrentThreadId() };
            let done = Arc::new(AtomicBool::new(false));
            let end = done.clone();
            let t = std::thread::spawn(move || {
                while !end.load(Ordering::Acquire) {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    // SAFETY: 引数は値だけ
                    unsafe { EnumThreadWindows(me, Some(ok), 0) };
                }
            });
            let r = show();
            done.store(true, Ordering::Release);
            t.join().unwrap();
            r
        }
        let dir = std::env::temp_dir().join(format!("ltv-dialogs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("素材 1.avi");
        std::fs::write(&file, b"x").unwrap();
        let name = |p: Option<PathBuf>| p.map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), p.parent().unwrap().canonicalize().unwrap()));
        let want = |n: &str| Some((n.to_string(), dir.canonicalize().unwrap()));
        let d = || FileDialog::new().add_filter("動画", &["avi", "mpg"]).set_title("試験").set_directory(&dir);
        assert_eq!(name(press(|| d().set_file_name("素材 1.avi").pick_file())), want("素材 1.avi"));
        std::fs::write(dir.join("素材2.avi"), b"x").unwrap();
        assert_eq!(press(|| d().set_file_name("素材2.avi").pick_files()).map(|v| v.len()), Some(1));
        // 拡張子のない名前には、はじめの種類の拡張子が付く
        assert_eq!(name(press(|| d().set_file_name("新しい動画").save_file())), want("新しい動画.avi"));
        assert_eq!(press(|| FileDialog::new().set_directory(&dir).pick_folder()).map(|p| p.canonicalize().unwrap()), Some(dir.canonicalize().unwrap()));
        assert_eq!(press(|| MessageDialog::new().set_title("試験").set_description("文").set_level(MessageLevel::Error).show()), MessageDialogResult::Ok);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 名前だけを打つと、窓は「.ltv」を付けて返す。本当の拡張子に直す
    #[test]
    fn a_cut_extension_is_put_back() {
        let d = FileDialog::new().add_filter("プロジェクト", &["ltvproj"]);
        assert_eq!(d.uncut(Path::new("C:/a/作品.ltv")), Some("C:/a/作品.ltvproj".into()));
        assert_eq!(d.uncut(Path::new("C:/a/v1.5.LTV")), Some("C:/a/v1.5.ltvproj".into()));
        assert_eq!(d.uncut(Path::new("C:/a/作品.ltvproj")), None);
        assert_eq!(FileDialog::new().add_filter("動画", &["avi"]).uncut(Path::new("a.avi")), None);
        // 3 文字の方も選べる種類なら、打ったとおりにする
        assert_eq!(FileDialog::new().add_filter("画像", &["jpeg", "jpe"]).uncut(Path::new("a.jpe")), None);
    }

    /// タイムラインの名前に使えても、ファイルの名前に使えない文字がある
    #[test]
    fn names_are_made_usable() {
        let n = |s: &str| FileDialog::new().set_file_name(s).name.unwrap();
        assert_eq!(n("第 1 話: 本当?.chapters.txt"), "第 1 話_ 本当_.chapters.txt");
        assert_eq!(n(r#"a\b/c*d"e<f>g|h"#), "a_b_c_d_e_f_g_h");
        assert_eq!(n("ふつうの名前 (1).mov"), "ふつうの名前 (1).mov");
    }

    #[test]
    fn the_filter_has_pairs_and_an_end() {
        let d = FileDialog::new().add_filter("動画", &["avi", "mpg"]).add_filter("全部", &["*"]);
        assert_eq!(String::from_utf16(&d.filter()).unwrap(), "動画\0*.avi;*.mpg\0全部\0*.*\0\0");
    }
}

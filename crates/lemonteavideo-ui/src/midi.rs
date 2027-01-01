//! MIDI の機器の画面の部品。動画編集と音声編集の環境設定で使う（受け取る方は `lemonteavideo_media::midi`）。
//!
//! 使う機器と、弾いた強さの読み方は、どちらのアプリでも同じ設定（`Settings`）。

use crate::theme::Pal;
use egui::RichText;
use lemonteavideo_media::midi::{Settings, State, Touch};

/// 機器の一覧（使うかどうか）と、`touch` なら弾いた強さの読み方。変えたら、新しい設定
pub fn settings(ui: &mut egui::Ui, devices: &[(String, State)], set: &Settings, touch: bool) -> Option<Settings> {
    let mut new = set.clone();
    if devices.is_empty() {
        ui.add(egui::Label::new(RichText::new(tr!("つながっていません。USB などでつなぐと、ここに出て、すぐに使えます")).small().weak()).wrap());
    }
    for (name, state) in devices {
        let mut on = !set.off.contains(name);
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut on, name).changed() {
                if on { new.off.remove(name) } else { new.off.insert(name.clone()) };
            }
            if let State::Failed(why) = state {
                ui.label(RichText::new(why).small().color(Pal::of(ui).warn()));
            }
        });
    }
    if touch {
        ui.horizontal(|ui| {
            ui.label(tr!("弾いた強さ")).on_hover_text(tr!("鍵盤やパッドの固さに合わせて、弾いた強さの伝わり方を変えられます"));
            egui::ComboBox::from_id_salt("midi-touch").width(210.0).selected_text(set.touch.label()).show_ui(ui, |ui| {
                for t in Touch::ALL {
                    ui.selectable_value(&mut new.touch, t, t.label());
                }
            });
        });
    }
    (new != *set).then_some(new)
}

/// いちばん前に出ているアプリ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    /// このアプリ（プラグインの画面なども）
    Me,
    /// MIDI の鍵を使っている動画編集（音声編集から見たとき。書き出しのキューの窓や、起動画面は違う）
    Editor,
    /// もう 1 つ開いた音声編集
    Song,
    /// ほかのアプリか、分からない
    Other,
}

/// どのスレッドから呼んでもよい
pub fn front(ctx: &egui::Context) -> Front {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        let _ = ctx;
        let mut id = 0;
        // SAFETY: id は書ける。窓がなければ、何も書かれない
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut id) };
        match id {
            0 => Front::Other,
            id if id == std::process::id() => Front::Me,
            id if Sign::seen(&editing(id)) => Front::Editor,
            id if Sign::seen(&singing(id)) => Front::Song,
            _ => Front::Other,
        }
    }
    #[cfg(not(windows))]
    if ctx.input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true))) { Front::Me } else { Front::Other }
}

/// 印の名前: プロセス `id` の動画編集が、鍵を使っている
fn editing(id: u32) -> String {
    format!("keys-{id}")
}

/// 印の名前: プロセス `id` は、音声編集
fn singing(id: u32) -> String {
    format!("song-{id}")
}

/// 動画編集と音声編集（2 つ開いた音声編集どうしも）の間の印。持っている間だけ、ほかのアプリから見える（Windows だけ。ほかの OS では、いつも見えない）
pub struct Sign(#[cfg(windows)] windows_sys::Win32::Foundation::HANDLE);

// SAFETY: ミューテックスのハンドルは、どのスレッドで閉じてもよい
unsafe impl Send for Sign {}
// SAFETY: 持っているだけで、何もしない
unsafe impl Sync for Sign {}

impl Sign {
    /// 動画編集が、鍵を使い始めた
    pub fn editor() -> Sign {
        Sign::new(&editing(std::process::id()))
    }

    /// 音声編集が、鍵を使い始めた
    pub fn song() -> Sign {
        Sign::new(&singing(std::process::id()))
    }

    /// 音声編集が、弾いたものを録っている
    pub fn recording() -> Sign {
        Sign::new("recording")
    }

    /// 音声編集が、弾いたものを録っているか（動画編集から。録っている間の鍵は、音声編集のもの）
    pub fn is_recording() -> bool {
        Sign::seen("recording")
    }

    /// 音声編集のうち、最後に前に出たもの
    pub fn latest() -> Sign {
        Sign::new("latest")
    }

    /// `latest` を持っている音声編集があるか
    pub fn is_latest() -> bool {
        Sign::seen("latest")
    }

    #[cfg(windows)]
    fn name(name: &str) -> Vec<u16> {
        format!("Local\\LemonTeaVideoTool-midi-{name}\0").encode_utf16().collect()
    }

    fn new(name: &str) -> Sign {
        #[cfg(windows)]
        // SAFETY: 名前は 0 で終わる。作れなくても、印が見えないだけ
        return Sign(unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, Sign::name(name).as_ptr()) });
        #[cfg(not(windows))]
        {
            let _ = name;
            Sign()
        }
    }

    fn seen(name: &str) -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
            // SAFETY: 名前は 0 で終わる。開いたものは閉じる
            unsafe {
                let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, Sign::name(name).as_ptr());
                !h.is_null() && CloseHandle(h) != 0
            }
        }
        #[cfg(not(windows))]
        {
            let _ = name;
            false
        }
    }
}

#[cfg(windows)]
impl Drop for Sign {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 自分で作ったもの
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_sign_is_seen_while_it_is_held() {
        let id = std::process::id();
        assert!(!Sign::seen(&editing(id)));
        let s = Sign::editor();
        assert!(Sign::seen(&editing(id)) && !Sign::seen(&editing(id + 1)));
        drop(s);
        assert!(!Sign::seen(&editing(id)));
    }
}

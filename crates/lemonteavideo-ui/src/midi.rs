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
    /// 動画編集（音声編集から見たとき。動画編集が前なら `Me`）
    Editor,
    /// ほかのアプリか、分からない
    Other,
}

/// どのスレッドから呼んでもよい
pub fn front(ctx: &egui::Context) -> Front {
    #[cfg(windows)]
    {
        use std::sync::Mutex;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        let _ = ctx;
        let mut id = 0;
        // SAFETY: id は書ける。窓がなければ、何も書かれない
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut id) };
        if id == 0 || id == std::process::id() {
            return if id == 0 { Front::Other } else { Front::Me };
        }
        // （同じアプリが前にある間は、名前を調べ直さない）
        static LAST: Mutex<(u32, bool)> = Mutex::new((0, false));
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.0 != id {
            *last = (id, name(id).is_some_and(|n| n.eq_ignore_ascii_case("lemonteavideo.exe")));
        }
        if last.1 { Front::Editor } else { Front::Other }
    }
    #[cfg(not(windows))]
    if ctx.input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true))) { Front::Me } else { Front::Other }
}

/// プロセス `id` の、実行ファイルの名前
#[cfg(windows)]
fn name(id: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let (mut buf, mut n) = ([0u16; 1024], 1024u32);
    // SAFETY: 開いたものは閉じる。書き込む先は、渡した長さまで
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if h.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then_some(())?;
    }
    String::from_utf16_lossy(&buf[..n as usize]).rsplit(['\\', '/']).next().map(String::from)
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn the_name_of_a_process() {
        let me = std::env::current_exe().unwrap();
        assert_eq!(super::name(std::process::id()).as_deref(), me.file_name().and_then(|n| n.to_str()));
        assert_eq!(super::name(0), None);
    }
}

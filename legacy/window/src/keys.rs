//! キーの番号 (VK_*) と egui のキーの対応
use egui::{Key, Modifiers};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

pub fn key(vk: u16) -> Option<Key> {
    Some(match vk {
        0x30..=0x39 => [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9][(vk - 0x30) as usize],
        VK_NUMPAD0..=VK_NUMPAD9 => return key(vk - VK_NUMPAD0 + 0x30),
        0x41..=0x5A => {
            const A: [Key; 26] = [
                Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M, Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U,
                Key::V, Key::W, Key::X, Key::Y, Key::Z,
            ];
            A[(vk - 0x41) as usize]
        }
        VK_F1..=VK_F12 => [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12][(vk - VK_F1) as usize],
        VK_DOWN => Key::ArrowDown,
        VK_LEFT => Key::ArrowLeft,
        VK_RIGHT => Key::ArrowRight,
        VK_UP => Key::ArrowUp,
        VK_ESCAPE => Key::Escape,
        VK_TAB => Key::Tab,
        VK_BACK => Key::Backspace,
        VK_RETURN => Key::Enter,
        VK_SPACE => Key::Space,
        VK_INSERT => Key::Insert,
        VK_DELETE => Key::Delete,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_OEM_COMMA => Key::Comma,
        VK_OEM_PERIOD | VK_DECIMAL => Key::Period,
        VK_OEM_MINUS | VK_SUBTRACT => Key::Minus,
        VK_ADD => Key::Plus,
        VK_DIVIDE => Key::Slash,
        // 残りの記号は、キーボードの配列で違う。今の配列で何の字になるかから決める
        _ => {
            // SAFETY: 引数は値だけ
            let c = char::from_u32(unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_CHAR) } & 0x7FFF)?;
            return match c {
                ';' => Some(Key::Semicolon),
                ':' => Some(Key::Colon),
                '/' => Some(Key::Slash),
                '\\' => Some(Key::Backslash),
                '[' => Some(Key::OpenBracket),
                ']' => Some(Key::CloseBracket),
                '\'' => Some(Key::Quote),
                '`' | '@' => Some(Key::Backtick),
                '=' | '^' => Some(Key::Equals),
                _ => None,
            };
        }
    })
}

/// Shift と一緒に押すと、別の記号になるキー (日本語のキーボードの「+」は Shift + ;)
pub fn shifted(vk: u16) -> Option<Key> {
    const MARKS: [(char, Key); 7] = [('+', Key::Plus), ('?', Key::Questionmark), ('!', Key::Exclamationmark), ('|', Key::Pipe), ('{', Key::OpenCurlyBracket), ('}', Key::CloseCurlyBracket), (':', Key::Colon)];
    // SAFETY: 引数は値だけ。上の桁の 1 が Shift
    MARKS.iter().find(|(c, _)| unsafe { VkKeyScanW(*c as u16) } as u16 == 1 << 8 | vk).map(|m| m.1)
}

/// 今押している Ctrl・Shift・Alt
pub fn modifiers() -> Modifiers {
    // SAFETY: 引数は値だけ
    let down = |k: u16| unsafe { GetKeyState(k as i32) } < 0;
    let ctrl = down(VK_CONTROL);
    Modifiers { alt: down(VK_MENU), ctrl, shift: down(VK_SHIFT), mac_cmd: false, command: ctrl }
}

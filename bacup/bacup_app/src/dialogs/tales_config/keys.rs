use dear_app::imgui::Key;

pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_BACKSPACE: u32 = 0x08;
pub const VK_DELETE: u32 = 0x2E;

const LETTERS: [Key; 26] = [
    Key::A, Key::B, Key::C, Key::D, Key::E, Key::F, Key::G, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M,
    Key::N, Key::O, Key::P, Key::Q, Key::R, Key::S, Key::T, Key::U, Key::V, Key::W, Key::X, Key::Y, Key::Z,
];
const DIGITS: [Key; 10] = [
    Key::Key0, Key::Key1, Key::Key2, Key::Key3, Key::Key4, Key::Key5, Key::Key6, Key::Key7, Key::Key8, Key::Key9,
];
const KEYPAD: [Key; 10] = [
    Key::Keypad0, Key::Keypad1, Key::Keypad2, Key::Keypad3, Key::Keypad4, Key::Keypad5, Key::Keypad6, Key::Keypad7,
    Key::Keypad8, Key::Keypad9,
];
const FUNCTION: [Key; 12] = [
    Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
];
const NAMED: [(Key, u32); 42] = [
    (Key::Backspace, 0x08), (Key::Tab, 0x09), (Key::Enter, 0x0D), (Key::Pause, 0x13), (Key::CapsLock, 0x14),
    (Key::Escape, 0x1B), (Key::Space, 0x20), (Key::PageUp, 0x21), (Key::PageDown, 0x22), (Key::End, 0x23),
    (Key::Home, 0x24), (Key::LeftArrow, 0x25), (Key::UpArrow, 0x26), (Key::RightArrow, 0x27),
    (Key::DownArrow, 0x28), (Key::PrintScreen, 0x2C), (Key::Insert, 0x2D), (Key::Delete, 0x2E),
    (Key::KeypadMultiply, 0x6A), (Key::KeypadAdd, 0x6B), (Key::KeypadSubtract, 0x6D), (Key::KeypadDecimal, 0x6E),
    (Key::KeypadDivide, 0x6F), (Key::NumLock, 0x90), (Key::ScrollLock, 0x91), (Key::LeftShift, 0xA0),
    (Key::RightShift, 0xA1), (Key::LeftCtrl, 0xA2), (Key::RightCtrl, 0xA3), (Key::LeftAlt, 0xA4),
    (Key::RightAlt, 0xA5), (Key::Semicolon, 0xBA), (Key::Equal, 0xBB), (Key::Comma, 0xBC), (Key::Minus, 0xBD),
    (Key::Period, 0xBE), (Key::Slash, 0xBF), (Key::GraveAccent, 0xC0), (Key::LeftBracket, 0xDB),
    (Key::Backslash, 0xDC), (Key::RightBracket, 0xDD), (Key::Apostrophe, 0xDE),
];

pub fn vk_table() -> Vec<(Key, u32)> {
    let mut table = Vec::new();
    table.extend(LETTERS.iter().enumerate().map(|(i, key)| (*key, 0x41 + i as u32)));
    table.extend(DIGITS.iter().enumerate().map(|(i, key)| (*key, 0x30 + i as u32)));
    table.extend(KEYPAD.iter().enumerate().map(|(i, key)| (*key, 0x60 + i as u32)));
    table.extend(FUNCTION.iter().enumerate().map(|(i, key)| (*key, 0x70 + i as u32)));
    table.extend(NAMED.iter().copied());
    table
}

/// The keyboard-layout name Tales shows for `vk` (`HotkeySettings.cpp` Name).
pub fn key_name(vk: u32) -> String {
    if vk == 0 {
        return "Unbound".to_owned();
    }
    layout_name(vk).unwrap_or_else(|| vk.to_string())
}

#[cfg(windows)]
fn layout_name(vk: u32) -> Option<String> {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetKeyboardLayout(thread: u32) -> isize;
        fn MapVirtualKeyExW(code: u32, map_type: u32, layout: isize) -> u32;
        fn GetKeyNameTextA(lparam: i32, buffer: *mut u8, size: i32) -> i32;
    }
    let mut buffer = [0u8; 128];
    // SAFETY: plain user32 calls; `buffer` outlives the call and its length is passed.
    let length = unsafe {
        let scan = MapVirtualKeyExW(vk, 4, GetKeyboardLayout(0)); // MAPVK_VK_TO_VSC_EX
        let parameter = ((scan & 0xFF) << 16) | if scan & 0xFF00 != 0 { 1 << 24 } else { 0 };
        GetKeyNameTextA(parameter as i32, buffer.as_mut_ptr(), buffer.len() as i32)
    };
    (length > 0).then(|| String::from_utf8_lossy(&buffer[..length as usize]).into_owned())
}

#[cfg(not(windows))]
fn layout_name(_: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_each_vk_once_and_covers_the_baseline_keys() {
        let table = vk_table();
        let mut vks: Vec<u32> = table.iter().map(|(_, vk)| *vk).collect();
        vks.sort_unstable();
        let before = vks.len();
        vks.dedup();
        assert_eq!(before, vks.len(), "duplicate virtual-key code");
        assert_eq!(table.len(), 26 + 10 + 10 + 12 + 42);
        assert!(table.contains(&(Key::F12, 0x7B)) && table.contains(&(Key::Escape, VK_ESCAPE)));
    }
}

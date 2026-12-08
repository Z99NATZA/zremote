//! Physical key codes, OS-neutral.
//!
//! A [`KeyCode`] is a USB HID usage from the Keyboard/Keypad page (0x07). It names the
//! *position* of a key, not the character it produces. The host maps it to its own
//! scancode, and the host's keyboard layout decides the character (Thai/English, ...).
//!
//! Unknown codes are kept as-is (newtype over `u16`), so an older host can still receive
//! keys a newer client knows about and simply ignore them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct KeyCode(pub u16);

impl std::fmt::Debug for KeyCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.name() {
            Some(n) => write!(f, "KeyCode::{n}"),
            None => write!(f, "KeyCode(0x{:02X})", self.0),
        }
    }
}

macro_rules! keys {
    ($($name:ident = $val:literal),* $(,)?) => {
        impl KeyCode {
            $(pub const $name: KeyCode = KeyCode($val);)*

            /// Every named key, in HID order.
            pub const ALL: &'static [KeyCode] = &[$(KeyCode::$name),*];

            pub fn name(self) -> Option<&'static str> {
                match self.0 {
                    $($val => Some(stringify!($name)),)*
                    _ => None,
                }
            }
        }
    };
}

keys! {
    A = 0x04, B = 0x05, C = 0x06, D = 0x07, E = 0x08, F = 0x09, G = 0x0A, H = 0x0B,
    I = 0x0C, J = 0x0D, K = 0x0E, L = 0x0F, M = 0x10, N = 0x11, O = 0x12, P = 0x13,
    Q = 0x14, R = 0x15, S = 0x16, T = 0x17, U = 0x18, V = 0x19, W = 0x1A, X = 0x1B,
    Y = 0x1C, Z = 0x1D,

    DIGIT1 = 0x1E, DIGIT2 = 0x1F, DIGIT3 = 0x20, DIGIT4 = 0x21, DIGIT5 = 0x22,
    DIGIT6 = 0x23, DIGIT7 = 0x24, DIGIT8 = 0x25, DIGIT9 = 0x26, DIGIT0 = 0x27,

    ENTER = 0x28, ESCAPE = 0x29, BACKSPACE = 0x2A, TAB = 0x2B, SPACE = 0x2C,
    MINUS = 0x2D, EQUAL = 0x2E, BRACKET_LEFT = 0x2F, BRACKET_RIGHT = 0x30,
    BACKSLASH = 0x31, INTL_HASH = 0x32, SEMICOLON = 0x33, QUOTE = 0x34,
    BACKQUOTE = 0x35, COMMA = 0x36, PERIOD = 0x37, SLASH = 0x38, CAPS_LOCK = 0x39,

    F1 = 0x3A, F2 = 0x3B, F3 = 0x3C, F4 = 0x3D, F5 = 0x3E, F6 = 0x3F,
    F7 = 0x40, F8 = 0x41, F9 = 0x42, F10 = 0x43, F11 = 0x44, F12 = 0x45,

    PRINT_SCREEN = 0x46, SCROLL_LOCK = 0x47, PAUSE = 0x48, INSERT = 0x49,
    HOME = 0x4A, PAGE_UP = 0x4B, DELETE = 0x4C, END = 0x4D, PAGE_DOWN = 0x4E,
    ARROW_RIGHT = 0x4F, ARROW_LEFT = 0x50, ARROW_DOWN = 0x51, ARROW_UP = 0x52,

    NUM_LOCK = 0x53, NUMPAD_DIVIDE = 0x54, NUMPAD_MULTIPLY = 0x55,
    NUMPAD_SUBTRACT = 0x56, NUMPAD_ADD = 0x57, NUMPAD_ENTER = 0x58,
    NUMPAD1 = 0x59, NUMPAD2 = 0x5A, NUMPAD3 = 0x5B, NUMPAD4 = 0x5C, NUMPAD5 = 0x5D,
    NUMPAD6 = 0x5E, NUMPAD7 = 0x5F, NUMPAD8 = 0x60, NUMPAD9 = 0x61, NUMPAD0 = 0x62,
    NUMPAD_DECIMAL = 0x63,

    INTL_BACKSLASH = 0x64, CONTEXT_MENU = 0x65, POWER = 0x66, NUMPAD_EQUAL = 0x67,

    F13 = 0x68, F14 = 0x69, F15 = 0x6A, F16 = 0x6B, F17 = 0x6C, F18 = 0x6D,
    F19 = 0x6E, F20 = 0x6F, F21 = 0x70, F22 = 0x71, F23 = 0x72, F24 = 0x73,

    AUDIO_VOLUME_MUTE = 0x7F, AUDIO_VOLUME_UP = 0x80, AUDIO_VOLUME_DOWN = 0x81,
    NUMPAD_COMMA = 0x85,
    INTL_RO = 0x87, KANA_MODE = 0x88, INTL_YEN = 0x89, CONVERT = 0x8A, NON_CONVERT = 0x8B,
    LANG1 = 0x90, LANG2 = 0x91,

    CONTROL_LEFT = 0xE0, SHIFT_LEFT = 0xE1, ALT_LEFT = 0xE2, META_LEFT = 0xE3,
    CONTROL_RIGHT = 0xE4, SHIFT_RIGHT = 0xE5, ALT_RIGHT = 0xE6, META_RIGHT = 0xE7,
}

impl KeyCode {
    pub fn is_modifier(self) -> bool {
        (0xE0..=0xE7).contains(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_sorted() {
        for pair in KeyCode::ALL.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{:?} !< {:?}", pair[0], pair[1]);
        }
    }

    #[test]
    fn names_resolve() {
        assert_eq!(KeyCode::SHIFT_LEFT.name(), Some("SHIFT_LEFT"));
        assert_eq!(KeyCode(0x01).name(), None);
        assert_eq!(format!("{:?}", KeyCode(0x01)), "KeyCode(0x01)");
    }

    #[test]
    fn modifiers() {
        assert!(KeyCode::META_LEFT.is_modifier());
        assert!(!KeyCode::A.is_modifier());
    }
}

use zremote_proto::KeyCode;

/// How to send a key with `SendInput`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinKey {
    /// Scan code set 1 with `KEYEVENTF_SCANCODE`; `extended` adds `KEYEVENTF_EXTENDEDKEY` (E0 prefix).
    Scan { code: u16, extended: bool },
    /// Virtual-key code, for keys whose scan codes are ambiguous (Pause, NumLock, PrintScreen, IME).
    Vk(u16),
}

/// HID usage → Windows key.
pub fn to_windows(key: KeyCode) -> Option<WinKey> {
    let k = key.0;
    let s = |code| WinKey::Scan {
        code,
        extended: false,
    };
    let e = |code| WinKey::Scan {
        code,
        extended: true,
    };
    Some(match k {
        0x04..=0x1D => s(LETTERS[(k - 0x04) as usize]),
        0x1E..=0x27 => s(k - 0x1E + 0x02), // 1..9, 0
        0x28 => s(0x1C),                   // Enter
        0x29 => s(0x01),                   // Esc
        0x2A => s(0x0E),                   // Backspace
        0x2B => s(0x0F),                   // Tab
        0x2C => s(0x39),                   // Space
        0x2D => s(0x0C),
        0x2E => s(0x0D),
        0x2F => s(0x1A),
        0x30 => s(0x1B),
        0x31 | 0x32 => s(0x2B), // \ and ISO #
        0x33 => s(0x27),
        0x34 => s(0x28),
        0x35 => s(0x29),
        0x36 => s(0x33),
        0x37 => s(0x34),
        0x38 => s(0x35),
        0x39 => s(0x3A),                   // CapsLock
        0x3A..=0x43 => s(k - 0x3A + 0x3B), // F1..F10
        0x44 => s(0x57),                   // F11
        0x45 => s(0x58),                   // F12
        0x46 => WinKey::Vk(0x2C),          // PrintScreen (VK_SNAPSHOT)
        0x47 => s(0x46),                   // ScrollLock
        0x48 => WinKey::Vk(0x13),          // Pause (VK_PAUSE)
        0x49 => e(0x52),                   // Insert
        0x4A => e(0x47),                   // Home
        0x4B => e(0x49),                   // PageUp
        0x4C => e(0x53),                   // Delete
        0x4D => e(0x4F),                   // End
        0x4E => e(0x51),                   // PageDown
        0x4F => e(0x4D),                   // Right
        0x50 => e(0x4B),                   // Left
        0x51 => e(0x50),                   // Down
        0x52 => e(0x48),                   // Up
        0x53 => WinKey::Vk(0x90),          // NumLock (VK_NUMLOCK)
        0x54 => e(0x35),                   // KP /
        0x55 => s(0x37),                   // KP *
        0x56 => s(0x4A),                   // KP -
        0x57 => s(0x4E),                   // KP +
        0x58 => e(0x1C),                   // KP Enter
        0x59 => s(0x4F),                   // KP1
        0x5A => s(0x50),
        0x5B => s(0x51),
        0x5C => s(0x4B), // KP4
        0x5D => s(0x4C),
        0x5E => s(0x4D),
        0x5F => s(0x47), // KP7
        0x60 => s(0x48),
        0x61 => s(0x49),
        0x62 => s(0x52),                   // KP0
        0x63 => s(0x53),                   // KP .
        0x64 => s(0x56),                   // ISO \
        0x65 => e(0x5D),                   // ContextMenu
        0x66 => e(0x5E),                   // Power
        0x67 => s(0x59),                   // KP =
        0x68..=0x72 => s(k - 0x68 + 0x64), // F13..F23
        0x73 => s(0x76),                   // F24
        0x7F => e(0x20),                   // Mute
        0x80 => e(0x30),                   // VolumeUp
        0x81 => e(0x2E),                   // VolumeDown
        0x85 => s(0x7E),                   // KP JP comma
        0x87 => s(0x73),                   // Ro
        0x88 => s(0x70),                   // Katakana/Hiragana
        0x89 => s(0x7D),                   // Yen
        0x8A => s(0x79),                   // Henkan
        0x8B => s(0x7B),                   // Muhenkan
        0x90 => WinKey::Vk(0x15),          // Hangul
        0x91 => WinKey::Vk(0x19),          // Hanja
        0xE0 => s(0x1D),                   // LCtrl
        0xE1 => s(0x2A),                   // LShift
        0xE2 => s(0x38),                   // LAlt
        0xE3 => e(0x5B),                   // LWin
        0xE4 => e(0x1D),                   // RCtrl
        0xE5 => s(0x36),                   // RShift
        0xE6 => e(0x38),                   // RAlt
        0xE7 => e(0x5C),                   // RWin
        _ => return None,
    })
}

#[rustfmt::skip]
const LETTERS: [u16; 26] = [
    0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // A..M
    0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // N..Z
];

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(hid: u16) -> Option<WinKey> {
        to_windows(KeyCode(hid))
    }

    /// Each letter row of a physical keyboard has consecutive set-1 scan codes;
    /// checked by row so a mistake in `LETTERS` can't hide behind itself.
    #[test]
    fn letters_follow_keyboard_rows() {
        let rows: [(&str, u16); 3] = [("QWERTYUIOP", 0x10), ("ASDFGHJKL", 0x1E), ("ZXCVBNM", 0x2C)];
        let mut seen = 0;
        for (row, first) in rows {
            for (i, ch) in row.bytes().enumerate() {
                let hid = 0x04 + u16::from(ch - b'A');
                let want = WinKey::Scan {
                    code: first + i as u16,
                    extended: false,
                };
                assert_eq!(scan(hid), Some(want), "letter {}", ch as char);
                seen += 1;
            }
        }
        assert_eq!(seen, 26);
    }

    #[test]
    fn digits_and_navigation() {
        for (i, hid) in (0x1E..=0x27).enumerate() {
            let want = WinKey::Scan {
                code: 0x02 + i as u16,
                extended: false,
            };
            assert_eq!(scan(hid), Some(want), "digit hid {hid:#x}");
        }
        let ext = |code| {
            Some(WinKey::Scan {
                code,
                extended: true,
            })
        };
        assert_eq!(scan(0x52), ext(0x48)); // Up
        assert_eq!(scan(0x51), ext(0x50)); // Down
        assert_eq!(scan(0x50), ext(0x4B)); // Left
        assert_eq!(scan(0x4F), ext(0x4D)); // Right
    }
}

use zremote_proto::KeyCode;

/// HID usage → Linux evdev code (`linux/input-event-codes.h`). X11 keycode = evdev + 8.
pub fn to_evdev(key: KeyCode) -> Option<u16> {
    let k = key.0;
    Some(match k {
        // Letters are not contiguous in evdev (QWERTY rows).
        0x04..=0x1D => LETTERS[(k - 0x04) as usize],
        0x1E..=0x26 => k - 0x1E + 2,  // 1..9
        0x27 => 11,                   // 0
        0x28 => 28,                   // Enter
        0x29 => 1,                    // Esc
        0x2A => 14,                   // Backspace
        0x2B => 15,                   // Tab
        0x2C => 57,                   // Space
        0x2D => 12,                   // -
        0x2E => 13,                   // =
        0x2F => 26,                   // [
        0x30 => 27,                   // ]
        0x31 | 0x32 => 43,            // \ and ISO #
        0x33 => 39,                   // ;
        0x34 => 40,                   // '
        0x35 => 41,                   // `
        0x36 => 51,                   // ,
        0x37 => 52,                   // .
        0x38 => 53,                   // /
        0x39 => 58,                   // CapsLock
        0x3A..=0x43 => k - 0x3A + 59, // F1..F10
        0x44 => 87,                   // F11
        0x45 => 88,                   // F12
        0x46 => 99,                   // PrintScreen (SysRq)
        0x47 => 70,                   // ScrollLock
        0x48 => 119,                  // Pause
        0x49 => 110,                  // Insert
        0x4A => 102,                  // Home
        0x4B => 104,                  // PageUp
        0x4C => 111,                  // Delete
        0x4D => 107,                  // End
        0x4E => 109,                  // PageDown
        0x4F => 106,                  // Right
        0x50 => 105,                  // Left
        0x51 => 108,                  // Down
        0x52 => 103,                  // Up
        0x53 => 69,                   // NumLock
        0x54 => 98,                   // KP /
        0x55 => 55,                   // KP *
        0x56 => 74,                   // KP -
        0x57 => 78,                   // KP +
        0x58 => 96,                   // KP Enter
        0x59 => 79,                   // KP1
        0x5A => 80,
        0x5B => 81,
        0x5C => 75, // KP4
        0x5D => 76,
        0x5E => 77,
        0x5F => 71, // KP7
        0x60 => 72,
        0x61 => 73,
        0x62 => 82,                    // KP0
        0x63 => 83,                    // KP .
        0x64 => 86,                    // ISO \ (102nd key)
        0x65 => 127,                   // ContextMenu (Compose)
        0x66 => 116,                   // Power
        0x67 => 117,                   // KP =
        0x68..=0x73 => k - 0x68 + 183, // F13..F24
        0x7F => 113,                   // Mute
        0x80 => 115,                   // VolumeUp
        0x81 => 114,                   // VolumeDown
        0x85 => 95,                    // KP JP comma
        0x87 => 89,                    // Ro
        0x88 => 93,                    // Katakana/Hiragana
        0x89 => 124,                   // Yen
        0x8A => 92,                    // Henkan
        0x8B => 94,                    // Muhenkan
        0x90 => 122,                   // Hangeul
        0x91 => 123,                   // Hanja
        0xE0 => 29,                    // LCtrl
        0xE1 => 42,                    // LShift
        0xE2 => 56,                    // LAlt
        0xE3 => 125,                   // LMeta
        0xE4 => 97,                    // RCtrl
        0xE5 => 54,                    // RShift
        0xE6 => 100,                   // RAlt
        0xE7 => 126,                   // RMeta
        _ => return None,
    })
}

#[rustfmt::skip]
const LETTERS: [u16; 26] = [
    30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, // A..M
    49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44, // N..Z
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Checked against the physical keyboard rows, not against the table itself.
    #[test]
    fn letters_follow_keyboard_rows() {
        let rows: [(&str, u16); 3] = [("QWERTYUIOP", 16), ("ASDFGHJKL", 30), ("ZXCVBNM", 44)];
        for (row, first) in rows {
            for (i, letter) in row.bytes().enumerate() {
                let hid = KeyCode(0x04 + u16::from(letter - b'A'));
                assert_eq!(
                    to_evdev(hid),
                    Some(first + i as u16),
                    "letter {}",
                    letter as char
                );
            }
        }
    }
}

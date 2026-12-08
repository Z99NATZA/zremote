//! HID usage ([`KeyCode`]) → OS key codes. Pure data, compiled on every OS so tests run anywhere.
//!
//! [`KeyCode`]: zremote_proto::KeyCode

mod evdev;
mod windows;

pub use evdev::to_evdev;
pub use windows::{WinKey, to_windows};

#[cfg(test)]
mod tests {
    use zremote_proto::KeyCode;

    use super::*;

    #[test]
    fn every_named_key_maps_on_linux() {
        let missing: Vec<_> = KeyCode::ALL
            .iter()
            .filter(|k| to_evdev(**k).is_none())
            .collect();
        assert!(missing.is_empty(), "no evdev code for {missing:?}");
    }

    #[test]
    fn every_named_key_maps_on_windows() {
        let missing: Vec<_> = KeyCode::ALL
            .iter()
            .filter(|k| to_windows(**k).is_none())
            .collect();
        assert!(missing.is_empty(), "no windows code for {missing:?}");
    }

    #[test]
    fn evdev_codes_are_unique_except_iso_hash() {
        let mut seen = std::collections::HashMap::new();
        for k in KeyCode::ALL {
            let code = to_evdev(*k).unwrap();
            if let Some(prev) = seen.insert(code, *k) {
                // HID 0x31 (US backslash) and 0x32 (ISO #) are the same physical spot → KEY_BACKSLASH.
                let pair = [prev, *k];
                assert!(
                    pair.contains(&KeyCode::BACKSLASH) && pair.contains(&KeyCode::INTL_HASH),
                    "{prev:?} and {k:?} both map to evdev {code}"
                );
            }
        }
    }

    #[test]
    fn spot_checks() {
        assert_eq!(to_evdev(KeyCode::A), Some(30));
        assert_eq!(to_evdev(KeyCode::META_LEFT), Some(125));
        assert_eq!(
            to_windows(KeyCode::A),
            Some(WinKey::Scan {
                code: 0x1E,
                extended: false
            })
        );
        assert_eq!(
            to_windows(KeyCode::ARROW_UP),
            Some(WinKey::Scan {
                code: 0x48,
                extended: true
            })
        );
    }
}

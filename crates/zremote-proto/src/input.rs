//! OS-neutral input events.

use serde::{Deserialize, Serialize};

use crate::keys::KeyCode;

/// One wheel notch, in the same unit as Windows `WHEEL_DELTA`.
pub const WHEEL_DELTA: i16 = 120;

/// Position as a fraction of the remote screen: `0` = left/top edge, `u16::MAX` = right/bottom edge.
///
/// Independent of resolution, so client and host screens may differ in size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NormPos {
    pub x: u16,
    pub y: u16,
}

impl NormPos {
    /// From a pixel position inside a `width` x `height` area. Out-of-range input is clamped.
    pub fn from_pixels(px: f64, py: f64, width: u32, height: u32) -> Self {
        Self {
            x: to_norm(px, width),
            y: to_norm(py, height),
        }
    }

    /// To a pixel position inside a `width` x `height` area.
    pub fn to_pixels(self, width: u32, height: u32) -> (i32, i32) {
        (from_norm(self.x, width), from_norm(self.y, height))
    }
}

fn to_norm(p: f64, size: u32) -> u16 {
    let last = f64::from(size.saturating_sub(1).max(1));
    let f = (p / last).clamp(0.0, 1.0);
    (f * f64::from(u16::MAX)).round() as u16
}

fn from_norm(n: u16, size: u32) -> i32 {
    let last = u64::from(size.saturating_sub(1));
    let max = u64::from(u16::MAX);
    ((u64::from(n) * last + max / 2) / max) as i32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEvent {
    MouseMove(NormPos),
    MouseButton {
        button: MouseButton,
        pressed: bool,
    },
    /// In units of 1/[`WHEEL_DELTA`] notch. `dy > 0` scrolls up (away from user), `dx > 0` scrolls right.
    Wheel {
        dx: i16,
        dy: i16,
    },
    Key {
        code: KeyCode,
        pressed: bool,
    },
    /// Release every key and button the host is holding for this client.
    /// Sent when the client window loses focus, so keys never get stuck.
    ReleaseAll,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_map_exactly() {
        for (w, h) in [(1920, 1080), (2560, 1440), (800, 600), (1, 1)] {
            let tl = NormPos::from_pixels(0.0, 0.0, w, h);
            let br = NormPos::from_pixels(f64::from(w - 1), f64::from(h - 1), w, h);
            assert_eq!(tl.to_pixels(w, h), (0, 0));
            assert_eq!(br.to_pixels(w, h), ((w - 1) as i32, (h - 1) as i32));
        }
    }

    #[test]
    fn every_pixel_roundtrips_at_common_resolutions() {
        for w in [1280u32, 1920, 2560, 3840] {
            for px in 0..w {
                let n = NormPos::from_pixels(f64::from(px), 0.0, w, 1);
                assert_eq!(n.to_pixels(w, 1).0, px as i32, "w={w} px={px}");
            }
        }
    }

    #[test]
    fn clamps_out_of_range() {
        let n = NormPos::from_pixels(-50.0, 99999.0, 1920, 1080);
        assert_eq!(n, NormPos { x: 0, y: u16::MAX });
    }

    #[test]
    fn maps_across_different_resolutions() {
        // Center of a 1080p client lands on center of a 4K host.
        let n = NormPos::from_pixels(959.5, 539.5, 1920, 1080);
        assert_eq!(n.to_pixels(3840, 2160), (1920, 1080));
    }
}

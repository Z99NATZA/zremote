//! Windows: SendInput.
//!
//! Mouse positions are sent as `MOUSEEVENTF_ABSOLUTE` coordinates (0..=65535) over the
//! **primary** monitor, the same one DXGI capture duplicates. Absolute coordinates only land on
//! the intended pixel when the process is DPI aware: the app must call
//! `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` at startup,
//! otherwise Windows scales them against a virtualized (logical) screen size.
//!
//! Input into elevated windows (UAC prompts, admin apps) is blocked by UIPI unless the host is
//! elevated too. Windows does not always report that: `SendInput` may still succeed.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VIRTUAL_KEY, VK_NUMLOCK,
};
use zremote_proto::{InputEvent, MouseButton, NormPos};

use crate::keymap::{WinKey, to_windows};
use crate::{InputError, InputInjector};

// From WinUser.h; defined here so we don't pull in the large `Win32_UI_WindowsAndMessaging` feature.
const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;

/// Largest `MOUSEEVENTF_ABSOLUTE` coordinate.
const ABS_MAX: u16 = u16::MAX;

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    Ok(Box::new(SendInputInjector::default()))
}

#[derive(Default)]
struct SendInputInjector {
    /// Primary screen size in pixels; `0` until [`InputInjector::set_screen_size`] is called.
    width: u32,
    height: u32,
}

impl InputInjector for SendInputInjector {
    fn set_screen_size(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError> {
        match *event {
            InputEvent::MouseMove(pos) => {
                let (x, y) = abs_pos(pos, self.width, self.height);
                send(&[mouse(x, y, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)])
            }
            InputEvent::MouseButton { button, pressed } => {
                let (flags, data) = button_flags(button, pressed);
                send(&[mouse(0, 0, data, flags)])
            }
            InputEvent::Wheel { dx, dy } => {
                let mut inputs = [INPUT::default(); 2];
                let mut n = 0;
                // Same unit and sign as Windows: dy > 0 = up, dx > 0 = right.
                if dy != 0 {
                    inputs[n] = mouse(0, 0, wheel_data(dy), MOUSEEVENTF_WHEEL);
                    n += 1;
                }
                if dx != 0 {
                    inputs[n] = mouse(0, 0, wheel_data(dx), MOUSEEVENTF_HWHEEL);
                    n += 1;
                }
                send(&inputs[..n])
            }
            InputEvent::Key { code, pressed } => match to_windows(code) {
                Some(key) => send(&[keyboard(key_input(key, pressed))]),
                // Unknown to this host: newer client, ignore.
                None => Ok(()),
            },
            // `Held` expands this into individual releases before we see it.
            InputEvent::ReleaseAll => Ok(()),
        }
    }
}

fn send(inputs: &[INPUT]) -> Result<(), InputError> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` is a valid slice of fully initialized INPUT structs, and cbSize matches.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        return Ok(());
    }
    // Read GetLastError before anything else can overwrite it.
    let err = windows::core::Error::from_thread();
    Err(InputError::Other(format!(
        "SendInput injected {sent} of {} events (blocked by UIPI or another desktop?): {}",
        inputs.len(),
        err.message()
    )))
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn keyboard(ki: KEYBDINPUT) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// `NormPos` → `MOUSEEVENTF_ABSOLUTE` coordinates on a `width` x `height` primary screen.
fn abs_pos(pos: NormPos, width: u32, height: u32) -> (i32, i32) {
    if width == 0 || height == 0 {
        // Screen size not known yet: the fraction is already in the right range.
        return (i32::from(pos.x), i32::from(pos.y));
    }
    let (px, py) = pos.to_pixels(width, height);
    (pixel_to_abs(px, width), pixel_to_abs(py, height))
}

/// Pixel → absolute coordinate that Windows maps back onto that same pixel.
///
/// Windows maps `abs` back to roughly `abs * size / 65536`, but the exact rounding is not
/// documented. Each plausible rule maps a slightly different `abs` range onto pixel `p`:
/// - floor(abs * size / 65536):                 `[p, p + 1) * 65536 / size`
/// - round(abs * size / 65536):                 `[p - 1/2, p + 1/2) * 65536 / size`
/// - round(abs * (size - 1) / 65535):           `[p - 1/2, p + 1/2) * 65535 / (size - 1)`
///
/// We return the middle of their intersection, so `p` is hit whichever rule Windows uses
/// (tested for every pixel at widths up to 7680; the last pixel stays reachable).
fn pixel_to_abs(p: i32, size: u32) -> i32 {
    let p = i64::from(p.max(0));
    let s = i64::from(size.max(1));
    let max = i64::from(ABS_MAX);
    let ceil_div = |a: i64, b: i64| (a + b - 1).div_euclid(b);
    let lo_floor = ceil_div(p * (max + 1), s);
    let lo_round_last = if s > 1 {
        ceil_div((2 * p - 1) * max, 2 * (s - 1))
    } else {
        0
    };
    // Largest integer strictly below the round-to-nearest upper bound.
    let hi_round = ceil_div((2 * p + 1) * (max + 1), 2 * s) - 1;
    let lo = lo_floor.max(lo_round_last);
    let abs = if lo <= hi_round {
        (lo + hi_round) / 2
    } else {
        // Empty only for screens far wider than any real one; aim at the pixel centre.
        (2 * p + 1) * (max + 1) / (2 * s)
    };
    abs.clamp(0, max) as i32
}

/// Flags and `mouseData` for a button press or release.
fn button_flags(button: MouseButton, pressed: bool) -> (MOUSE_EVENT_FLAGS, u32) {
    let pick = |down, up| if pressed { down } else { up };
    match button {
        MouseButton::Left => (pick(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP), 0),
        MouseButton::Right => (pick(MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP), 0),
        MouseButton::Middle => (pick(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP), 0),
        MouseButton::Back => (pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP), XBUTTON1),
        MouseButton::Forward => (pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP), XBUTTON2),
    }
}

/// Wheel delta → `mouseData` (a signed DWORD; 1/120 notch units like the protocol).
fn wheel_data(delta: i16) -> u32 {
    i32::from(delta) as u32
}

fn key_input(key: WinKey, pressed: bool) -> KEYBDINPUT {
    let up = if pressed {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    let (vk, scan, mut flags) = match key {
        WinKey::Scan { code, extended } => {
            let mut flags = KEYEVENTF_SCANCODE;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            (VIRTUAL_KEY(0), code, flags)
        }
        WinKey::Vk(vk) => {
            let vk = VIRTUAL_KEY(vk);
            let flags = if vk == VK_NUMLOCK {
                KEYEVENTF_EXTENDEDKEY
            } else {
                KEYBD_EVENT_FLAGS(0)
            };
            (vk, 0, flags)
        }
    };
    flags |= up;
    KEYBDINPUT {
        wVk: vk,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    }
}

// Compiled only for Windows targets (this module is `#[cfg(windows)]`).
#[cfg(test)]
mod tests {
    use zremote_proto::KeyCode;

    use super::*;

    const SIZES: [u32; 13] = [
        1, 2, 3, 600, 768, 1080, 1366, 1440, 1920, 2160, 2560, 3840, 7680,
    ];

    /// Plausible ways Windows turns an absolute coordinate back into a pixel.
    fn back_to_pixel(abs: i32, size: u32) -> [i64; 3] {
        let (a, s) = (i64::from(abs), i64::from(size));
        [
            a * s / 65536,                                  // floor
            (a * s + 32768) / 65536,                        // round
            (a * (s - 1).max(0) * 2 + 65535) / (2 * 65535), // round over (size - 1)
        ]
    }

    #[test]
    fn every_pixel_is_reachable_under_every_rounding_model() {
        for size in SIZES {
            for p in 0..size as i32 {
                let abs = pixel_to_abs(p, size);
                assert!((0..=65535).contains(&abs), "size={size} p={p} abs={abs}");
                for (model, got) in back_to_pixel(abs, size).into_iter().enumerate() {
                    assert_eq!(
                        got,
                        i64::from(p),
                        "size={size} p={p} abs={abs} model={model}"
                    );
                }
            }
        }
    }

    #[test]
    fn norm_corners_hit_screen_corners() {
        let (w, h) = (1920, 1080);
        let tl = abs_pos(NormPos { x: 0, y: 0 }, w, h);
        let br = abs_pos(
            NormPos {
                x: u16::MAX,
                y: u16::MAX,
            },
            w,
            h,
        );
        assert_eq!(back_to_pixel(tl.0, w)[0], 0);
        assert_eq!(back_to_pixel(br.0, w)[0], 1919);
        assert_eq!(back_to_pixel(br.1, h)[0], 1079);
    }

    #[test]
    fn unknown_size_passes_fraction_through() {
        assert_eq!(abs_pos(NormPos { x: 123, y: 65535 }, 0, 0), (123, 65535));
    }

    #[test]
    fn buttons() {
        assert_eq!(
            button_flags(MouseButton::Left, true),
            (MOUSEEVENTF_LEFTDOWN, 0)
        );
        assert_eq!(
            button_flags(MouseButton::Right, false),
            (MOUSEEVENTF_RIGHTUP, 0)
        );
        assert_eq!(
            button_flags(MouseButton::Middle, true),
            (MOUSEEVENTF_MIDDLEDOWN, 0)
        );
        assert_eq!(
            button_flags(MouseButton::Back, true),
            (MOUSEEVENTF_XDOWN, XBUTTON1)
        );
        assert_eq!(
            button_flags(MouseButton::Forward, false),
            (MOUSEEVENTF_XUP, XBUTTON2)
        );
    }

    #[test]
    fn wheel_is_signed_dword() {
        assert_eq!(wheel_data(120), 120);
        assert_eq!(wheel_data(-120) as i32, -120);
    }

    #[test]
    fn keys() {
        let up = key_input(to_windows(KeyCode::ARROW_UP).unwrap(), false);
        assert_eq!(up.wScan, 0x48);
        assert_eq!(up.wVk, VIRTUAL_KEY(0));
        assert_eq!(
            up.dwFlags,
            KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP
        );

        let a = key_input(to_windows(KeyCode::A).unwrap(), true);
        assert_eq!((a.wScan, a.dwFlags), (0x1E, KEYEVENTF_SCANCODE));

        let num = key_input(WinKey::Vk(VK_NUMLOCK.0), true);
        assert_eq!((num.wVk, num.dwFlags), (VK_NUMLOCK, KEYEVENTF_EXTENDEDKEY));

        let pause = key_input(WinKey::Vk(0x13), false);
        assert_eq!((pause.wVk.0, pause.dwFlags), (0x13, KEYEVENTF_KEYUP));
    }
}

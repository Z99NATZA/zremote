//! Input injection behind one trait, plus OS-neutral helpers.

mod held;
pub mod keymap;

#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

pub use held::{Allow, Held};
use zremote_proto::InputEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Windows `SendInput`.
    SendInput,
    /// X11 XTEST extension.
    XTest,
    /// xdg-desktop-portal RemoteDesktop (shares its session with Wayland capture).
    WaylandPortal,
}

#[derive(Debug, thiserror::Error)]
pub enum InputError {
    #[error("input backend {0:?} is not implemented yet")]
    Unsupported(Backend),
    #[error("user denied input permission")]
    PermissionDenied,
    /// The desktop refused the input (Wayland: shared view only, "Allow remote interaction"
    /// was off). The next session asks again.
    #[error(
        "the desktop refused keyboard / mouse input \
         (reconnect and turn on \"Allow remote interaction\" when asked)"
    )]
    NotGranted,
    #[error("{0}")]
    Other(String),
}

/// Applies input events to the local machine.
///
/// Implementations receive events after [`Held`] filtering, so they never see
/// [`InputEvent::ReleaseAll`]: it is expanded into individual releases first.
pub trait InputInjector: Send {
    /// Screen size the injector maps `NormPos` onto. Updated on resolution change.
    fn set_screen_size(&mut self, width: u32, height: u32);

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError>;
}

pub fn open(backend: Backend) -> Result<Box<dyn InputInjector>, InputError> {
    match backend {
        #[cfg(windows)]
        Backend::SendInput => windows::open(),
        #[cfg(target_os = "linux")]
        Backend::XTest => x11::open(),
        #[cfg(target_os = "linux")]
        Backend::WaylandPortal => wayland::open(),
        other => Err(InputError::Unsupported(other)),
    }
}

/// Accumulates wheel deltas (1/120 notch units) into whole notches, for backends that can
/// only click the wheel (X11 buttons 4–7). Keeps the remainder so slow touchpad scrolls add up.
#[derive(Debug, Default)]
pub struct WheelAccumulator {
    rest_x: i32,
    rest_y: i32,
}

impl WheelAccumulator {
    /// Returns whole notches `(x, y)`; positive y = up, positive x = right.
    pub fn add(&mut self, dx: i16, dy: i16) -> (i32, i32) {
        let d = i32::from(zremote_proto::WHEEL_DELTA);
        self.rest_x += i32::from(dx);
        self.rest_y += i32::from(dy);
        let (nx, ny) = (self.rest_x / d, self.rest_y / d);
        self.rest_x -= nx * d;
        self.rest_y -= ny * d;
        (nx, ny)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_accumulates_partial_notches() {
        let mut w = WheelAccumulator::default();
        assert_eq!(w.add(0, 60), (0, 0));
        assert_eq!(w.add(0, 60), (0, 1));
        assert_eq!(w.add(0, -240), (0, -2));
        assert_eq!(w.add(130, 0), (1, 0));
    }
}

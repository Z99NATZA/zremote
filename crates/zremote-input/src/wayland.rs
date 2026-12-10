//! Wayland: xdg-desktop-portal RemoteDesktop `Notify*` calls on the session shared with capture.

use std::sync::Arc;

use zremote_portal::{Portal, PortalError};
use zremote_proto::{InputEvent, MouseButton};

use crate::keymap::to_evdev;
use crate::{InputError, InputInjector, WheelAccumulator};

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    let portal = zremote_portal::shared().map_err(map_err)?;
    let (width, height) = (portal.stream.width, portal.stream.height);
    Ok(Box::new(PortalInput {
        portal,
        width,
        height,
        wheel: WheelAccumulator::default(),
        forgot: false,
    }))
}

fn map_err(e: PortalError) -> InputError {
    match e {
        PortalError::Denied => InputError::PermissionDenied,
        other => InputError::Other(other.to_string()),
    }
}

struct PortalInput {
    portal: Arc<Portal>,
    /// Stream logical size (the portal's pointer coordinate space).
    width: u32,
    height: u32,
    wheel: WheelAccumulator,
    /// The saved permission was dropped after a refused call (do it once).
    forgot: bool,
}

/// linux/input-event-codes.h
fn evdev_button(b: MouseButton) -> i32 {
    match b {
        MouseButton::Left => 0x110,
        MouseButton::Right => 0x111,
        MouseButton::Middle => 0x112,
        MouseButton::Back => 0x113,
        MouseButton::Forward => 0x114,
    }
}

impl InputInjector for PortalInput {
    /// The portal works in the stream's logical coordinates, independent of capture pixels.
    /// Only when the portal did not report a size do we fall back to the captured size.
    fn set_screen_size(&mut self, width: u32, height: u32) {
        if self.portal.stream.width == 0 || self.portal.stream.height == 0 {
            self.width = width;
            self.height = height;
        }
    }

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError> {
        let p = &self.portal;
        match *event {
            InputEvent::MouseMove(pos) => {
                let (x, y) = pos.to_pixels(self.width, self.height);
                p.pointer_to(f64::from(x), f64::from(y))
            }
            InputEvent::MouseButton { button, pressed } => p.button(evdev_button(button), pressed),
            InputEvent::Wheel { dx, dy } => {
                let (nx, ny) = self.wheel.add(dx, dy);
                p.scroll(nx, ny)
            }
            InputEvent::Key { code, pressed } => match to_evdev(code) {
                Some(k) => p.key(i32::from(k), pressed),
                None => Ok(()),
            },
            InputEvent::ReleaseAll => Ok(()),
        }
        .map_err(|e| match e {
            // The session exists but the desktop refuses input: it was shared view only
            // ("Allow remote interaction" off). Forget that answer so the next session asks.
            PortalError::Portal(msg) => {
                if !self.forgot {
                    self.forgot = true;
                    // The portal's own words, once: the reason we show is our best guess.
                    tracing::warn!("portal refused input: {msg}");
                    zremote_portal::forget_permission();
                }
                InputError::NotGranted
            }
            other => map_err(other),
        })
    }
}

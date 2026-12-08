//! Wayland: xdg-desktop-portal RemoteDesktop `Notify*` calls on the session shared with capture.

use std::sync::Arc;

use zremote_portal::{Portal, PortalError};
use zremote_proto::{InputEvent, MouseButton};

use crate::keymap::to_evdev;
use crate::{InputError, InputInjector, WheelAccumulator};

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    let portal = zremote_portal::shared().map_err(map_err)?;
    Ok(Box::new(PortalInput {
        portal,
        wheel: WheelAccumulator::default(),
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
    wheel: WheelAccumulator,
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
    fn set_screen_size(&mut self, _width: u32, _height: u32) {}

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError> {
        let p = &self.portal;
        match *event {
            InputEvent::MouseMove(pos) => {
                let (x, y) = pos.to_pixels(p.stream.width, p.stream.height);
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
        .map_err(map_err)
    }
}

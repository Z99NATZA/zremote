//! X11: XTEST fake input. X keycode = evdev code + 8.

use x11rb::connection::Connection;
use x11rb::protocol::xproto;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zremote_proto::{InputEvent, MouseButton};

use crate::keymap::to_evdev;
use crate::{InputError, InputInjector, WheelAccumulator};

const X_KEYCODE_OFFSET: u16 = 8;

pub fn open() -> Result<Box<dyn InputInjector>, InputError> {
    Ok(Box::new(XTest::new()?))
}

fn err(e: impl std::fmt::Display) -> InputError {
    InputError::Other(format!("x11: {e}"))
}

struct XTest {
    conn: RustConnection,
    root: xproto::Window,
    width: u32,
    height: u32,
    wheel: WheelAccumulator,
}

impl XTest {
    fn new() -> Result<Self, InputError> {
        let (conn, screen_num) = RustConnection::connect(None).map_err(err)?;
        conn.xtest_get_version(2, 2)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let screen = &conn.setup().roots[screen_num];
        let (root, width, height) = (
            screen.root,
            u32::from(screen.width_in_pixels),
            u32::from(screen.height_in_pixels),
        );
        Ok(Self {
            conn,
            root,
            width,
            height,
            wheel: WheelAccumulator::default(),
        })
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), InputError> {
        self.conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)
            .map_err(err)?;
        Ok(())
    }

    fn click(&self, button: u8, times: i32) -> Result<(), InputError> {
        for _ in 0..times.unsigned_abs() {
            self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
            self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)?;
        }
        Ok(())
    }
}

fn button_code(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        MouseButton::Back => 8,
        MouseButton::Forward => 9,
    }
}

impl InputInjector for XTest {
    fn set_screen_size(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    fn inject(&mut self, event: &InputEvent) -> Result<(), InputError> {
        match *event {
            InputEvent::MouseMove(pos) => {
                let (x, y) = pos.to_pixels(self.width, self.height);
                self.fake(xproto::MOTION_NOTIFY_EVENT, 0, x as i16, y as i16)?;
            }
            InputEvent::MouseButton { button, pressed } => {
                let kind = if pressed {
                    xproto::BUTTON_PRESS_EVENT
                } else {
                    xproto::BUTTON_RELEASE_EVENT
                };
                self.fake(kind, button_code(button), 0, 0)?;
            }
            InputEvent::Wheel { dx, dy } => {
                let (nx, ny) = self.wheel.add(dx, dy);
                // X11 buttons: 4 up, 5 down, 6 left, 7 right.
                self.click(if ny > 0 { 4 } else { 5 }, ny)?;
                self.click(if nx > 0 { 7 } else { 6 }, nx)?;
            }
            InputEvent::Key { code, pressed } => {
                let Some(evdev) = to_evdev(code) else {
                    return Ok(());
                };
                let Ok(keycode) = u8::try_from(evdev + X_KEYCODE_OFFSET) else {
                    return Ok(());
                };
                let kind = if pressed {
                    xproto::KEY_PRESS_EVENT
                } else {
                    xproto::KEY_RELEASE_EVENT
                };
                self.fake(kind, keycode, 0, 0)?;
            }
            InputEvent::ReleaseAll => {}
        }
        self.conn.flush().map_err(err)
    }
}

//! Host + client end to end on a real X server: the keyboard / mouse switches.
//! Skipped unless `ZREMOTE_X11_TEST=1`; `cargo xtask test-x11` starts Xvfb and sets it up.
#![cfg(target_os = "linux")]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;
use zremote_client::{ClientConfig, Session, SessionState, Target};
use zremote_host::{Allow, DesktopInput, Host, HostConfig, HostState, InputStatus};
use zremote_proto::{InputEvent, KeyCode, NormPos};

/// Key A = evdev 30 = X keycode 38.
const X_KEY_A: usize = 38;

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct X {
    conn: RustConnection,
    root: Window,
    size: (u32, u32),
}

impl X {
    fn pointer(&self) -> (i16, i16) {
        let p = self.conn.query_pointer(self.root).unwrap().reply().unwrap();
        (p.root_x, p.root_y)
    }

    fn a_down(&self) -> bool {
        let keys = self.conn.query_keymap().unwrap().reply().unwrap().keys;
        keys[X_KEY_A / 8] & (1 << (X_KEY_A % 8)) != 0
    }

    fn move_to(&self, x: f64, y: f64) -> InputEvent {
        InputEvent::MouseMove(NormPos::from_pixels(x, y, self.size.0, self.size.1))
    }
}

fn key_a(pressed: bool) -> InputEvent {
    InputEvent::Key {
        code: KeyCode::A,
        pressed,
    }
}

#[test]
fn switched_off_input_never_reaches_the_screen() {
    if std::env::var("ZREMOTE_X11_TEST").as_deref() != Ok("1") {
        eprintln!("skipped: set ZREMOTE_X11_TEST=1 (cargo xtask test-x11)");
        return;
    }
    let (conn, screen_num) = x11rb::connect(None).unwrap();
    let screen = &conn.setup().roots[screen_num];
    let x = X {
        root: screen.root,
        size: (
            u32::from(screen.width_in_pixels),
            u32::from(screen.height_in_pixels),
        ),
        conn,
    };

    let mut config = HostConfig::new("123456".into());
    config.listen = SocketAddr::from(([127, 0, 0, 1], 0));
    let host = Host::start(config, || {});
    let mut addr = None;
    wait("host listening", || {
        if let HostState::Listening { addr: a } = host.state() {
            addr = Some(a);
        }
        addr.is_some()
    });
    let session = Session::connect(
        ClientConfig {
            target: Target::Direct(addr.unwrap()),
            pin: "123456".into(),
            name: "test".into(),
            fps: None,
        },
        || {},
    );
    wait("connected", || {
        let st = session.state();
        assert!(!matches!(st, SessionState::Closed { .. }), "{st:?}");
        matches!(st, SessionState::Connected { .. })
    });
    let ready = InputStatus {
        desktop: DesktopInput::Ready,
        keyboard: true,
        mouse: true,
    };
    wait("input ready on the host", || host.input_status() == ready);
    // The controller is told, so it can say when its input is not reaching the host.
    wait("client told input is ready", || {
        session.input_status() == Some(ready)
    });

    // Allowed: the pointer moves.
    session.send_input(x.move_to(100.0, 100.0));
    wait("pointer at 100,100", || x.pointer() == (100, 100));

    // Mouse off: a move is dropped. The key press after it is the proof it was handled.
    host.set_input_allow(Allow {
        keyboard: true,
        mouse: false,
    });
    wait("client told mouse is off", || {
        session
            .input_status()
            .is_some_and(|s| s.keyboard && !s.mouse)
    });
    session.send_input(x.move_to(500.0, 500.0));
    session.send_input(key_a(true));
    wait("A down", || x.a_down());
    assert_eq!(x.pointer(), (100, 100), "mouse was off");

    // Keyboard off while A is held: A is let go at once, not left stuck.
    host.set_input_allow(Allow {
        keyboard: false,
        mouse: false,
    });
    wait("A released by switching keyboard off", || !x.a_down());

    // Turning a switch back on right after the controller's input is refused: it could be
    // the controller clicking it through this machine's window. Once they are quiet, it works.
    let mouse_back = Allow {
        keyboard: false,
        mouse: true,
    };
    assert!(
        !host.set_input_allow(mouse_back),
        "controller just sent input: switching on must be refused"
    );
    std::thread::sleep(Duration::from_millis(1600));
    assert!(host.set_input_allow(mouse_back), "owner can switch back on");

    // Keyboard off: a key press is dropped. The move after it is the proof.
    session.send_input(key_a(true));
    session.send_input(x.move_to(300.0, 300.0));
    wait("pointer at 300,300", || x.pointer() == (300, 300));
    assert!(!x.a_down(), "keyboard was off");

    session.send_input(key_a(false));
    session.disconnect();
}

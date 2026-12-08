//! Runs against a real X server. Skipped unless `ZREMOTE_X11_TEST=1`;
//! `cargo xtask test-x11` starts Xvfb and sets it up.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, WindowClass};
use zremote_input::{Backend, open};
use zremote_proto::{InputEvent, KeyCode, MouseButton, NormPos};

fn next_event(conn: &impl Connection) -> Event {
    let start = Instant::now();
    loop {
        match conn.poll_for_event().unwrap() {
            // Sent when XTEST switches the keyboard device mapping; not ours.
            Some(Event::MappingNotify(_)) => continue,
            Some(e) => return e,
            None => {}
        }
        assert!(start.elapsed() < Duration::from_secs(2), "no event");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn injects_mouse_wheel_and_keys() {
    if std::env::var("ZREMOTE_X11_TEST").as_deref() != Ok("1") {
        eprintln!("skipped: set ZREMOTE_X11_TEST=1 (cargo xtask test-x11)");
        return;
    }
    let (conn, screen_num) = x11rb::connect(None).unwrap();
    let screen = &conn.setup().roots[screen_num];
    let (sw, sh) = (
        u32::from(screen.width_in_pixels),
        u32::from(screen.height_in_pixels),
    );

    // Full-screen window that records pointer + key events.
    let win = conn.generate_id().unwrap();
    let mask = EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
        | EventMask::POINTER_MOTION;
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        sw as u16,
        sh as u16,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().event_mask(mask).override_redirect(1),
    )
    .unwrap();
    conn.map_window(win).unwrap();
    conn.flush().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    conn.set_input_focus(x11rb::protocol::xproto::InputFocus::POINTER_ROOT, win, 0u32)
        .unwrap();
    conn.flush().unwrap();
    while conn.poll_for_event().unwrap().is_some() {}

    let mut inj = open(Backend::XTest).expect("open XTest");
    inj.set_screen_size(sw, sh);

    // Move to an exact pixel.
    let target = NormPos::from_pixels(640.0, 360.0, sw, sh);
    inj.inject(&InputEvent::MouseMove(target)).unwrap();
    // The injector uses its own connection; the server may run our query first, so poll.
    let start = Instant::now();
    loop {
        let p = conn.query_pointer(screen.root).unwrap().reply().unwrap();
        if (p.root_x, p.root_y) == (640, 360) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "pointer at {},{}",
            p.root_x,
            p.root_y
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    // Right click.
    while conn.poll_for_event().unwrap().is_some() {}
    inj.inject(&InputEvent::MouseButton {
        button: MouseButton::Right,
        pressed: true,
    })
    .unwrap();
    inj.inject(&InputEvent::MouseButton {
        button: MouseButton::Right,
        pressed: false,
    })
    .unwrap();
    match next_event(&conn) {
        Event::ButtonPress(b) => assert_eq!((b.detail, b.event_x, b.event_y), (3, 640, 360)),
        e => panic!("expected ButtonPress, got {e:?}"),
    }
    assert!(matches!(next_event(&conn), Event::ButtonRelease(b) if b.detail == 3));

    // Half a notch does nothing, the second half scrolls up once (button 4).
    inj.inject(&InputEvent::Wheel { dx: 0, dy: 60 }).unwrap();
    inj.inject(&InputEvent::Wheel { dx: 0, dy: 60 }).unwrap();
    assert!(matches!(next_event(&conn), Event::ButtonPress(b) if b.detail == 4));
    assert!(matches!(next_event(&conn), Event::ButtonRelease(b) if b.detail == 4));

    // Key A = evdev 30 = X keycode 38.
    inj.inject(&InputEvent::Key {
        code: KeyCode::A,
        pressed: true,
    })
    .unwrap();
    inj.inject(&InputEvent::Key {
        code: KeyCode::A,
        pressed: false,
    })
    .unwrap();
    match next_event(&conn) {
        Event::KeyPress(k) => assert_eq!(k.detail, 38),
        e => panic!("expected KeyPress, got {e:?}"),
    }
    assert!(matches!(next_event(&conn), Event::KeyRelease(k) if k.detail == 38));
}

//! Host + client end to end on the real Windows desktop: input reaches the screen.
//! Moves the real mouse and taps F24, so it is skipped unless `ZREMOTE_WIN_TEST=1`.
#![cfg(windows)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_F24};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SetCursorPos,
};
use zremote_client::{ClientConfig, Session, SessionState, Target};
use zremote_host::{Host, HostConfig, HostState};
use zremote_proto::{InputEvent, KeyCode, NormPos};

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

fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    // SAFETY: `p` is a valid out pointer.
    unsafe { GetCursorPos(&mut p) }.unwrap();
    (p.x, p.y)
}

fn f24_down() -> bool {
    // SAFETY: plain Win32 call.
    (unsafe { GetAsyncKeyState(i32::from(VK_F24.0)) } as u16 & 0x8000) != 0
}

#[test]
fn input_reaches_the_windows_desktop() {
    if std::env::var("ZREMOTE_WIN_TEST").as_deref() != Ok("1") {
        eprintln!("skipped: set ZREMOTE_WIN_TEST=1 (moves the real mouse)");
        return;
    }
    // SAFETY: plain Win32 calls with constant arguments.
    let (w, h) = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        (
            GetSystemMetrics(SM_CXSCREEN) as u32,
            GetSystemMetrics(SM_CYSCREEN) as u32,
        )
    };
    let start_pos = cursor();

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

    let to = |x: u32, y: u32| InputEvent::MouseMove(NormPos::from_pixels(x.into(), y.into(), w, h));
    for (x, y) in [(100, 100), (w / 2, h / 2), (w - 1, h - 1)] {
        session.send_input(to(x, y));
        wait(&format!("cursor at {x},{y}"), || {
            cursor() == (x as i32, y as i32)
        });
    }

    let f24 = |pressed| InputEvent::Key {
        code: KeyCode::F24,
        pressed,
    };
    session.send_input(f24(true));
    wait("F24 down", f24_down);
    session.send_input(f24(false));
    wait("F24 up", || !f24_down());

    session.disconnect();
    // SAFETY: plain Win32 call.
    let _ = unsafe { SetCursorPos(start_pos.0, start_pos.1) };
}

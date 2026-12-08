//! Runs against a real X server. Skipped unless `ZREMOTE_X11_TEST=1`;
//! `cargo xtask test-x11` starts Xvfb and sets it up.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass};
use zremote_capture::{Backend, open};

fn enabled() -> bool {
    std::env::var("ZREMOTE_X11_TEST").as_deref() == Ok("1")
}

fn pixel(f: &zremote_proto::RawFrame, x: u32, y: u32) -> [u8; 4] {
    let i = y as usize * f.stride + x as usize * 4;
    f.data[i..i + 4].try_into().unwrap()
}

#[test]
fn captures_changes_and_idles_on_static_screen() {
    if !enabled() {
        eprintln!("skipped: set ZREMOTE_X11_TEST=1 (cargo xtask test-x11)");
        return;
    }
    let mut cap = open(Backend::X11).expect("open X11 capturer");
    let (w, h) = cap.size();
    assert!(w >= 640 && h >= 480, "screen {w}x{h}");

    let first = cap
        .next_frame(Duration::from_millis(500))
        .unwrap()
        .expect("first frame");
    assert_eq!((first.width, first.height), (w, h));
    assert_eq!(first.data.len(), first.stride * h as usize);
    cap.recycle(first);

    // Nothing changed → no frame.
    assert!(
        cap.next_frame(Duration::from_millis(100))
            .unwrap()
            .is_none()
    );

    // Map a red window; the capturer must see it.
    let (conn, screen_num) = x11rb::connect(None).unwrap();
    let screen = &conn.setup().roots[screen_num];
    let win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        100,
        100,
        200,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .background_pixel(0x00FF_0000)
            .override_redirect(1),
    )
    .unwrap();
    conn.map_window(win).unwrap();
    conn.flush().unwrap();

    let start = Instant::now();
    let mut got = None;
    while start.elapsed() < Duration::from_secs(2) {
        if let Some(f) = cap.next_frame(Duration::from_millis(200)).unwrap() {
            if pixel(&f, 150, 150) == [0, 0, 255, pixel(&f, 150, 150)[3]] {
                got = Some(f);
                break;
            }
            cap.recycle(f);
        }
    }
    let f = got.expect("red window never showed up in capture");
    assert_ne!(
        &pixel(&f, 50, 50)[..3],
        &[0, 0, 255],
        "outside window must not be red"
    );

    // Timing of one full-screen grab (informational, the perf harness owns the targets).
    conn.unmap_window(win).unwrap();
    conn.flush().unwrap();
    let t = Instant::now();
    let f = cap
        .next_frame(Duration::from_millis(500))
        .unwrap()
        .expect("frame after unmap");
    eprintln!("grab {}x{} took {:?}", f.width, f.height, t.elapsed());
}

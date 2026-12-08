//! Reads a real PipeWire video node. Skipped unless `ZREMOTE_PW_NODE=<id>` is set
//! (e.g. a `videotestsrc` node created with pw-cli; see docs/dev/setup.md).
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

#[test]
fn captures_frames_from_a_pipewire_node() {
    let Some(node) = std::env::var("ZREMOTE_PW_NODE")
        .ok()
        .and_then(|v| v.parse().ok())
    else {
        eprintln!("skipped: set ZREMOTE_PW_NODE");
        return;
    };
    let mut cap = zremote_capture::wayland::open_node(node).expect("connect to node");
    let start = Instant::now();
    let mut frames = 0;
    let mut size = (0, 0);
    while start.elapsed() < Duration::from_secs(3) && frames < 10 {
        if let Some(f) = cap.next_frame(Duration::from_millis(500)).expect("capture") {
            assert_eq!(f.data.len(), f.stride * f.height as usize);
            assert!(
                f.data.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]),
                "frame is all black"
            );
            size = (f.width, f.height);
            frames += 1;
            cap.recycle(f);
        }
    }
    eprintln!("got {frames} frames of {size:?} in {:?}", start.elapsed());
    assert!(frames >= 5, "only {frames} frames");
    assert_eq!(
        size,
        (1280, 720),
        "videotestsrc should take our suggested size"
    );
}

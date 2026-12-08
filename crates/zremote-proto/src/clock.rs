//! Timestamps.
//!
//! - [`now_us`]: monotonic, µs since this process first asked. Used in protocol messages;
//!   the other side converts with the offset measured by Ping/Pong.
//! - [`wall_us`]: wall clock, µs since UNIX epoch. Only for measuring across processes on the
//!   same machine (perf harness glass-to-glass); never for protocol logic.

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

pub fn wall_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

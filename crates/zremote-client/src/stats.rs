//! Live session numbers for the perf overlay and the perf harness.

use std::sync::Mutex;

use zremote_proto::{VideoHeader, clock};

#[derive(Default)]
pub struct Stats {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    rtt_us: Option<u64>,
    /// host_clock - client_clock, µs.
    offset_us: Option<i64>,
    window_start_us: u64,
    window_frames: u32,
    window_bytes: u64,
    fps: f32,
    kbps: f32,
    /// Capture (host) → decoded (client), µs; needs the clock offset.
    latencies_us: Vec<u64>,
    last_latency_us: Option<u64>,
    frames_total: u64,
    relayed: bool,
}

/// A copy of the current numbers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Snapshot {
    pub rtt_ms: Option<f32>,
    pub fps: f32,
    pub kbps: f32,
    pub latency_ms: Option<f32>,
    pub frames_total: u64,
    /// Traffic goes through the rendezvous server's relay (no direct path).
    pub relayed: bool,
}

impl Stats {
    pub(crate) fn on_pong(&self, sent_us: u64, host_us: u64, now_us: u64) {
        let mut s = self.lock();
        let rtt = now_us.saturating_sub(sent_us);
        // Keep the sample with the lowest RTT: its offset estimate is the most accurate.
        if s.rtt_us.is_none_or(|r| rtt <= r + 500) {
            let mid = sent_us + rtt / 2;
            s.offset_us = Some(host_us as i64 - mid as i64);
        }
        s.rtt_us = Some(match s.rtt_us {
            Some(r) => (r * 7 + rtt) / 8,
            None => rtt,
        });
    }

    pub(crate) fn set_relayed(&self, relayed: bool) {
        self.lock().relayed = relayed;
    }

    pub(crate) fn on_received(&self, _h: &VideoHeader, bytes: usize) {
        self.lock().window_bytes += bytes as u64;
    }

    pub(crate) fn on_decoded(&self, h: &VideoHeader) {
        let now = clock::now_us();
        let mut s = self.lock();
        s.frames_total += 1;
        s.window_frames += 1;
        if let Some(off) = s.offset_us {
            let capture_client = h.capture_us as i64 - off;
            let lat = (now as i64 - capture_client).max(0) as u64;
            s.last_latency_us = Some(lat);
            s.latencies_us.push(lat);
        }
        if s.window_start_us == 0 {
            s.window_start_us = now;
        }
        let dt = now - s.window_start_us;
        if dt >= 1_000_000 {
            s.fps = s.window_frames as f32 * 1e6 / dt as f32;
            s.kbps = s.window_bytes as f32 * 8.0 / 1000.0 * 1e6 / dt as f32;
            s.window_start_us = now;
            s.window_frames = 0;
            s.window_bytes = 0;
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        let s = self.lock();
        Snapshot {
            rtt_ms: s.rtt_us.map(|r| r as f32 / 1000.0),
            fps: s.fps,
            kbps: s.kbps,
            latency_ms: s.last_latency_us.map(|l| l as f32 / 1000.0),
            frames_total: s.frames_total,
            relayed: s.relayed,
        }
    }

    /// All capture→decoded latency samples so far (µs), for percentiles. Clears them.
    pub fn drain_latencies(&self) -> Vec<u64> {
        std::mem::take(&mut self.lock().latencies_us)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

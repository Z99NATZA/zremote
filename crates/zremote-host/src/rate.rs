//! Adaptive bitrate. Every 500 ms, look at how much of the time the encoder sat waiting on
//! the in-flight gate (frames sent but not yet acknowledged) and at the RTT:
//! - congested (waited > 25 % of the time, or RTT far above its minimum) → bitrate × 0.7
//! - clear (waited < 5 % and RTT near its minimum) → bitrate × 1.15, up to the start value
//!
//! Smaller frames on a congested link mean each one gets through faster, so the picture keeps
//! moving instead of freezing behind one big frame being retransmitted.

use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(500);
pub const MIN_BITRATE: u32 = 300_000;

pub struct RateController {
    max: u32,
    current: u32,
    window_start: Instant,
    blocked: Duration,
    min_rtt_ms: u64,
}

impl RateController {
    pub fn new(start_bps: u32, now: Instant) -> Self {
        Self {
            max: start_bps,
            current: start_bps,
            window_start: now,
            blocked: Duration::ZERO,
            min_rtt_ms: u64::MAX,
        }
    }

    #[cfg(test)]
    pub fn current(&self) -> u32 {
        self.current
    }

    /// The starting (best-quality) bitrate.
    pub fn max(&self) -> u32 {
        self.max
    }

    /// Time the encoder spent waiting for acknowledgements.
    pub fn record_blocked(&mut self, d: Duration) {
        self.blocked += d;
    }

    /// Call often; returns a new bitrate when it should change. `base_rtt_ms` is the lowest
    /// RTT seen this session (the path without a queue).
    pub fn tick(&mut self, now: Instant, rtt_ms: u64, base_rtt_ms: u64) -> Option<u32> {
        let elapsed = now.duration_since(self.window_start);
        if elapsed < WINDOW {
            return None;
        }
        self.min_rtt_ms = self.min_rtt_ms.min(rtt_ms.max(1)).min(base_rtt_ms.max(1));
        let blocked = self.blocked.as_secs_f64() / elapsed.as_secs_f64();
        self.window_start = now;
        self.blocked = Duration::ZERO;

        let min = self.min_rtt_ms;
        let congested = blocked > 0.25 || rtt_ms > min * 2 + 20;
        let clear = blocked < 0.05 && rtt_ms <= min + min / 2 + 10;
        let next = if congested {
            (f64::from(self.current) * 0.7) as u32
        } else if clear {
            (f64::from(self.current) * 1.15) as u32
        } else {
            self.current
        }
        .clamp(MIN_BITRATE.min(self.max), self.max);
        (next != self.current).then(|| {
            self.current = next;
            next
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backs_off_under_congestion_and_recovers() {
        let t0 = Instant::now();
        let mut r = RateController::new(4_000_000, t0);
        let mut t = t0;
        // Mostly blocked for 2 s → several decreases, never below the floor.
        for _ in 0..4 {
            r.record_blocked(Duration::from_millis(300));
            t += WINDOW;
            r.tick(t, 50, 50);
        }
        assert!(r.current() < 1_500_000, "{}", r.current());
        assert!(r.current() >= MIN_BITRATE);
        // Clear network → climbs back to the start value and stays there.
        for _ in 0..20 {
            t += WINDOW;
            r.tick(t, 50, 50);
        }
        assert_eq!(r.current(), 4_000_000);
    }

    #[test]
    fn rtt_spike_counts_as_congestion() {
        let t0 = Instant::now();
        let mut r = RateController::new(4_000_000, t0);
        r.tick(t0 + WINDOW, 20, 20); // establishes min RTT, clear → stays at max
        assert_eq!(r.tick(t0 + WINDOW * 2, 200, 20), Some(2_800_000));
    }

    #[test]
    fn nothing_changes_inside_a_window() {
        let t0 = Instant::now();
        let mut r = RateController::new(4_000_000, t0);
        r.record_blocked(Duration::from_millis(400));
        assert_eq!(r.tick(t0 + Duration::from_millis(100), 50, 50), None);
    }
}

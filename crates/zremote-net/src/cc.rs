//! Congestion control for real-time screen video.
//!
//! Loss-based controllers (Cubic, NewReno — and quinn's BBR, in our netem runs) treat the
//! random packet loss of Wi-Fi as congestion and throttle a link that is not full: on a 2 %
//! loss profile the video stream collapsed to 1.2–2 Mbps and the picture froze.
//!
//! zremote already does congestion control one layer up, by *delay*:
//! - the host keeps at most `RTT / frame + 2` unacknowledged frames on the wire (`FrameAck`)
//! - the bitrate drops when that gate blocks often or the RTT rises above its minimum
//!   (`zremote-host` `rate.rs`)
//!
//! So this controller only has to stay out of the way and keep a sane upper bound:
//! - window = 2 × the most bytes delivered in one RTT (+ headroom), within [256 KB, 8 MB]
//! - random loss is ignored unless it is heavy (> 10 % of bytes over the last second)
//! - persistent congestion (the path stopped working) resets to the minimum

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quinn::congestion::{Controller, ControllerFactory};
use quinn_proto::RttEstimator;

const MIN_WINDOW: u64 = 256 * 1024;
const MAX_WINDOW: u64 = 8 * 1024 * 1024;
const INITIAL_WINDOW: u64 = 512 * 1024;
const HEAVY_LOSS: f64 = 0.10;

#[derive(Debug, Default, Clone, Copy)]
pub struct MediaCcConfig;

impl ControllerFactory for MediaCcConfig {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        Box::new(MediaCc::new(now, current_mtu))
    }
}

#[derive(Debug, Clone)]
pub struct MediaCc {
    window: u64,
    mtu: u16,
    round_start: Instant,
    round_acked: u64,
    /// Most bytes acknowledged within one RTT, slowly forgotten.
    best_round: u64,
    loss_start: Instant,
    loss_acked: u64,
    loss_lost: u64,
}

impl MediaCc {
    fn new(now: Instant, mtu: u16) -> Self {
        Self {
            window: INITIAL_WINDOW,
            mtu,
            round_start: now,
            round_acked: 0,
            best_round: 0,
            loss_start: now,
            loss_acked: 0,
            loss_lost: 0,
        }
    }

    fn recompute(&mut self) {
        let headroom = 16 * u64::from(self.mtu);
        self.window = (2 * self.best_round + headroom).clamp(MIN_WINDOW, MAX_WINDOW);
    }

    fn roll_loss_window(&mut self, now: Instant) {
        if now.duration_since(self.loss_start) >= Duration::from_secs(1) {
            self.loss_start = now;
            self.loss_acked = 0;
            self.loss_lost = 0;
        }
    }
}

impl Controller for MediaCc {
    fn on_ack(
        &mut self,
        now: Instant,
        _sent: Instant,
        bytes: u64,
        _app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.round_acked += bytes;
        self.loss_acked += bytes;
        if now.duration_since(self.round_start) >= rtt.get().max(Duration::from_millis(1)) {
            self.best_round = (self.best_round * 7 / 8).max(self.round_acked);
            self.round_acked = 0;
            self.round_start = now;
            self.recompute();
        }
        self.roll_loss_window(now);
    }

    fn on_congestion_event(
        &mut self,
        now: Instant,
        _sent: Instant,
        is_persistent_congestion: bool,
        lost_bytes: u64,
    ) {
        if is_persistent_congestion {
            self.best_round = 0;
            self.window = MIN_WINDOW;
            return;
        }
        self.roll_loss_window(now);
        self.loss_lost += lost_bytes;
        let total = (self.loss_acked + self.loss_lost).max(1) as f64;
        if self.loss_lost as f64 / total > HEAVY_LOSS {
            self.best_round = self.best_round * 7 / 10;
            self.window = (self.window * 7 / 10).max(MIN_WINDOW);
        }
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.mtu = new_mtu;
    }

    fn window(&self) -> u64 {
        self.window
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        INITIAL_WINDOW
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_loss_keeps_the_window_but_heavy_loss_shrinks_it() {
        let t = Instant::now();
        let mut cc = MediaCc::new(t, 1200);
        let w0 = cc.window();
        // 2 % loss: ignored.
        cc.loss_acked = 98_000;
        cc.on_congestion_event(t, t, false, 2_000);
        assert_eq!(cc.window(), w0);
        // 30 % loss: back off.
        cc.on_congestion_event(t, t, false, 60_000);
        assert!(cc.window() < w0);
        // Persistent congestion: minimum.
        cc.on_congestion_event(t, t, true, 0);
        assert_eq!(cc.window(), MIN_WINDOW);
    }
}

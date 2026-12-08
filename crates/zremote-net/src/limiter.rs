//! Brute-force protection for PIN attempts.
//!
//! - Per IP: 3 free failures, then a lockout that doubles each time (10 s, 20 s, ... ≤ 10 min).
//! - Global: more than 20 failures in a minute (from anywhere) locks everyone out for a minute,
//!   so a 6-digit PIN cannot be guessed from many addresses either.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FREE_FAILURES: u32 = 3;
const BASE_LOCK: Duration = Duration::from_secs(10);
const MAX_LOCK: Duration = Duration::from_secs(600);
const GLOBAL_WINDOW: Duration = Duration::from_secs(60);
const GLOBAL_MAX_FAILURES: usize = 20;

#[derive(Default)]
pub struct AuthLimiter {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    per_ip: HashMap<IpAddr, Entry>,
    recent: Vec<Instant>,
    global_until: Option<Instant>,
}

#[derive(Default, Clone, Copy)]
struct Entry {
    failures: u32,
    locked_until: Option<Instant>,
}

impl AuthLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Err(seconds)` if this IP must wait before trying again.
    pub fn check(&self, ip: IpAddr, now: Instant) -> Result<(), u32> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let until = [
            inner.global_until,
            inner.per_ip.get(&ip).and_then(|e| e.locked_until),
        ]
        .into_iter()
        .flatten()
        .max();
        match until {
            Some(t) if t > now => Err((t - now).as_secs().max(1) as u32),
            _ => Ok(()),
        }
    }

    pub fn failure(&self, ip: IpAddr, now: Instant) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let e = inner.per_ip.entry(ip).or_default();
        e.failures += 1;
        if e.failures > FREE_FAILURES {
            let shift = (e.failures - FREE_FAILURES - 1).min(10);
            e.locked_until = Some(now + (BASE_LOCK * (1 << shift)).min(MAX_LOCK));
        }
        inner
            .recent
            .retain(|t| now.duration_since(*t) < GLOBAL_WINDOW);
        inner.recent.push(now);
        if inner.recent.len() > GLOBAL_MAX_FAILURES {
            inner.global_until = Some(now + GLOBAL_WINDOW);
        }
    }

    pub fn success(&self, ip: IpAddr) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.per_ip.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    #[test]
    fn per_ip_lockout_grows() {
        let l = AuthLimiter::new();
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(l.check(ip(1), t0).is_ok());
            l.failure(ip(1), t0);
        }
        assert!(l.check(ip(1), t0).is_ok(), "3 free failures");
        l.failure(ip(1), t0);
        assert_eq!(l.check(ip(1), t0), Err(10));
        assert!(l.check(ip(2), t0).is_ok(), "other IPs unaffected");
        let t1 = t0 + Duration::from_secs(11);
        assert!(l.check(ip(1), t1).is_ok());
        l.failure(ip(1), t1);
        assert_eq!(l.check(ip(1), t1), Err(20));
    }

    #[test]
    fn success_resets() {
        let l = AuthLimiter::new();
        let t = Instant::now();
        for _ in 0..3 {
            l.failure(ip(1), t);
        }
        l.success(ip(1));
        l.failure(ip(1), t);
        assert!(l.check(ip(1), t).is_ok());
    }

    #[test]
    fn global_limit_stops_distributed_guessing() {
        let l = AuthLimiter::new();
        let t = Instant::now();
        for n in 0..=20u8 {
            l.failure(ip(n), t);
        }
        assert!(l.check(ip(200), t).is_err());
        assert!(
            l.check(ip(200), t + GLOBAL_WINDOW + Duration::from_secs(1))
                .is_ok()
        );
    }
}

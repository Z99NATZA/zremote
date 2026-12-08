//! A one-item handoff between pipeline stages that keeps only the newest value.
//!
//! The producer never blocks and never queues: a newer value replaces an unread older one
//! (returned to the caller so its buffer can be recycled). This is what keeps latency from
//! piling up when a later stage is slower than an earlier one.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

pub struct Latest<T> {
    value: Mutex<Option<T>>,
    ready: Condvar,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
            ready: Condvar::new(),
        }
    }
}

impl<T> Latest<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store `v`; returns the unread value it replaced, if any.
    pub fn put(&self, v: T) -> Option<T> {
        let old = self.lock().replace(v);
        self.ready.notify_one();
        old
    }

    /// Store `v` only if the slot is empty; otherwise hand it back (a newer value won).
    pub fn put_if_empty(&self, v: T) -> Option<T> {
        let mut slot = self.lock();
        if slot.is_some() {
            return Some(v);
        }
        *slot = Some(v);
        self.ready.notify_one();
        None
    }

    pub fn try_take(&self) -> Option<T> {
        self.lock().take()
    }

    /// Wait up to `timeout` for a value.
    pub fn take_timeout(&self, timeout: Duration) -> Option<T> {
        let guard = self.lock();
        let (mut guard, _) = self
            .ready
            .wait_timeout_while(guard, timeout, |v| v.is_none())
            .unwrap_or_else(|e| e.into_inner());
        guard.take()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<T>> {
        self.value.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn keeps_only_newest() {
        let s = Latest::new();
        assert_eq!(s.put(1), None);
        assert_eq!(s.put(2), Some(1));
        assert_eq!(s.try_take(), Some(2));
        assert_eq!(s.try_take(), None);
        assert_eq!(s.put_if_empty(3), None);
        assert_eq!(s.put_if_empty(4), Some(4), "newer value already there");
        assert_eq!(s.try_take(), Some(3));
    }

    #[test]
    fn take_waits_for_producer() {
        let s = Arc::new(Latest::new());
        let p = s.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            p.put(7);
        });
        assert_eq!(s.take_timeout(Duration::from_secs(2)), Some(7));
        assert_eq!(s.take_timeout(Duration::from_millis(10)), None);
        t.join().unwrap();
    }
}

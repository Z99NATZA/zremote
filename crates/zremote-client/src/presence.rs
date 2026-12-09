//! Which remembered devices are reachable right now (the dots in the app's list).
//!
//! A background thread asks the LAN every few seconds, and the rendezvous server (if any)
//! less often. Cheap: one small broadcast and, every 30 s, one short QUIC exchange (the
//! server allows ~128 IDs per minute per address).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zremote_net::rendezvous::ServerAddrs;

const LAN_EVERY: Duration = Duration::from_secs(4);
const LAN_WAIT: Duration = Duration::from_millis(600);
const SERVER_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Shared {
    ids: Mutex<Vec<u64>>,
    online: Mutex<HashSet<u64>>,
    /// Checking is paused (e.g. during a session).
    paused: AtomicBool,
    stop: AtomicBool,
    /// Ask again now (the list changed).
    poke: tokio::sync::Notify,
}

pub struct Presence {
    shared: Arc<Shared>,
}

impl Presence {
    /// `on_change` runs when the online set changes (e.g. to repaint).
    pub fn start(
        server: Option<ServerAddrs>,
        discovery_port: u16,
        on_change: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("zremote-presence".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(run(&s, server, discovery_port, &on_change));
            });
        if let Err(e) = spawned {
            tracing::warn!("presence thread: {e}");
        }
        Self { shared }
    }

    /// Devices to watch.
    pub fn set_ids(&self, ids: Vec<u64>) {
        let mut cur = self.shared.ids.lock().unwrap_or_else(|e| e.into_inner());
        if *cur != ids {
            *cur = ids;
            self.shared.poke.notify_one();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if self.shared.paused.swap(paused, Ordering::SeqCst) && !paused {
            self.shared.poke.notify_one();
        }
    }

    pub fn is_online(&self, id: u64) -> bool {
        self.shared
            .online
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&id)
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.poke.notify_one();
    }
}

async fn run(
    shared: &Shared,
    server: Option<ServerAddrs>,
    port: u16,
    on_change: &(dyn Fn() + Send),
) {
    let mut from_server: HashSet<u64> = HashSet::new();
    let mut server_due = Instant::now();
    while !shared.stop.load(Ordering::SeqCst) {
        let ids = shared.ids.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !shared.paused.load(Ordering::SeqCst) && !ids.is_empty() {
            let lan = zremote_net::discovery::find(&ids, port, LAN_WAIT, false).await;
            if let Some(server) = server
                && Instant::now() >= server_due
            {
                server_due = Instant::now() + SERVER_EVERY;
                match zremote_net::rendezvous::status(server, &ids).await {
                    Ok(online) => from_server = online.into_iter().collect(),
                    Err(e) => tracing::debug!("presence from server: {e}"),
                }
            }
            let now: HashSet<u64> = ids
                .iter()
                .copied()
                .filter(|id| lan.contains_key(id) || from_server.contains(id))
                .collect();
            let changed = {
                let mut online = shared.online.lock().unwrap_or_else(|e| e.into_inner());
                let changed = *online != now;
                *online = now;
                changed
            };
            if changed {
                on_change();
            }
        }
        let _ = tokio::time::timeout(LAN_EVERY, shared.poke.notified()).await;
    }
}

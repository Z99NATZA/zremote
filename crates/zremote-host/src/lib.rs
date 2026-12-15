//! Controlled side.
//!
//! ```text
//! [capture thread] ─Latest─► [encode thread] ─mpsc(2)─► [video task] ─QUIC─►
//! ◄─QUIC─ [input task] ─std mpsc─► [inject thread: Held → injector]
//! ◄─QUIC─ [control task]: Ping→Pong, RequestKeyframe
//! ```
//! The encoder only takes a new frame when the network has room, and always the newest
//! one, so latency never piles up and the final screen state is always delivered.
//!
//! Must not depend on `zremote-client`.

mod rate;
mod session;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
pub use zremote_capture as capture;
pub use zremote_codec as codec;
pub use zremote_input as input;
pub use zremote_input::Allow;
use zremote_net::rendezvous::{Identity, ServerAddrs};
use zremote_net::{AuthLimiter, Authenticated, Connection, NetError};
pub use zremote_proto::{DesktopInput, InputStatus};

/// Concurrent PIN handshakes allowed per remote IP / in total.
const HANDSHAKES_PER_IP: usize = 2;
const HANDSHAKES_TOTAL: usize = 16;

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub pin: String,
    /// Frame rate until the controller asks for its own (`Control::SetFps`).
    pub fps: u32,
    pub name: String,
    /// Register with a rendezvous server to be reachable by ID over the internet.
    pub rendezvous: Option<(ServerAddrs, Identity)>,
    /// The owner's keyboard / mouse switches to start with (the app saves them).
    pub allow: Allow,
}

impl HostConfig {
    pub fn new(pin: String) -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], zremote_proto::DEFAULT_PORT)),
            pin,
            fps: 30,
            name: zremote_net::local_name(),
            rendezvous: None,
            allow: Allow::default(),
        }
    }
}

/// Turning a switch back on is refused for this long after the controller's last input, so
/// the controller cannot click the switch on through this machine's own window.
const REMOTE_QUIET_US: u64 = 1_500_000;

/// What the UI shows about the host side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostState {
    Starting,
    Listening {
        addr: SocketAddr,
    },
    /// Someone is controlling this machine.
    Connected {
        peer_name: String,
        peer_addr: SocketAddr,
    },
    Failed(String),
}

struct Shared {
    state: Mutex<Option<HostState>>,
    /// Registered identity (ID may change if the old one was taken).
    identity: Mutex<Option<Identity>>,
    online: AtomicBool,
    /// Owner's keyboard / mouse switches (kept across sessions) and whether input works.
    input: Arc<session::InputControl>,
    /// Set by the UI to drop the current session.
    kick: AtomicBool,
    stop: AtomicBool,
}

/// Running host; dropping it stops listening.
pub struct Host {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    /// Start listening in the background. `on_change` is called whenever [`Host::state`] changes.
    pub fn start(config: HostConfig, on_change: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            identity: Mutex::default(),
            online: AtomicBool::new(false),
            input: Arc::new(session::InputControl::new(config.allow)),
            kick: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("zremote-host".into())
            .spawn(move || {
                let state = s.clone();
                let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(on_change);
                let w = wake.clone();
                let notify = move |st: HostState| {
                    *state.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
                    w();
                };
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => return notify(HostState::Failed(e.to_string())),
                };
                if let Err(e) = rt.block_on(serve(config, s.clone(), &notify, wake)) {
                    notify(HostState::Failed(e.to_string()));
                }
            })
            .expect("spawn host thread");
        Self {
            shared,
            thread: Some(thread),
        }
    }

    pub fn state(&self) -> HostState {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or(HostState::Starting)
    }

    /// The ID others can use, while registered with the rendezvous server.
    pub fn id(&self) -> Option<u64> {
        if !self.shared.online.load(Ordering::SeqCst) {
            return None;
        }
        self.identity().map(|i| i.id)
    }

    /// Current identity, to persist (its ID can change if the old one was taken).
    pub fn identity(&self) -> Option<Identity> {
        self.shared
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// What happens to the controller's keyboard / mouse: the switches below, and whether
    /// this desktop lets us inject input at all.
    pub fn input_status(&self) -> InputStatus {
        self.shared.input.status()
    }

    /// The owner's keyboard / mouse switches. Takes effect at once; held keys / buttons of a
    /// switched-off kind are released. Turning a switch *on* is refused (returns false) while
    /// the controller is using this machine: their click could be what turned it on.
    pub fn set_input_allow(&self, allow: Allow) -> bool {
        let now = self.shared.input.allow();
        let turns_on = (allow.keyboard && !now.keyboard) || (allow.mouse && !now.mouse);
        let remote_busy = self
            .shared
            .input
            .since_remote_input_us()
            .is_some_and(|us| us < REMOTE_QUIET_US);
        if turns_on && remote_busy && matches!(self.state(), HostState::Connected { .. }) {
            return false;
        }
        self.shared.input.set_allow(allow);
        true
    }

    /// End the current session (the "disconnect" button).
    pub fn disconnect(&self) {
        self.shared.kick.store(true, Ordering::SeqCst);
    }

    /// Block until the host stops (headless mode).
    pub fn join(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.kick.store(true, Ordering::SeqCst);
    }
}

async fn serve(
    config: HostConfig,
    shared: Arc<Shared>,
    notify: &(dyn Fn(HostState) + Send + Sync),
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), NetError> {
    let endpoint = zremote_net::server_endpoint(config.listen)?;
    let addr = endpoint.local_addr()?;
    let limiter = AuthLimiter::new();
    tracing::info!(%addr, "host listening");
    notify(HostState::Listening { addr });

    // Input status changes come from pipeline threads too: redraw the UI for each.
    {
        let (mut status, wake) = (shared.input.subscribe(), wake.clone());
        tokio::spawn(async move {
            while status.changed().await.is_ok() {
                wake();
            }
        });
    }

    // Every way in (LAN, internet direct, relay) ends up as a Connection on this channel.
    let (conn_tx, mut conn_rx) = mpsc::channel::<Connection>(4);
    {
        let (endpoint, conn_tx) = (endpoint.clone(), conn_tx.clone());
        tokio::spawn(async move {
            while let Some(inc) = endpoint.accept().await {
                let conn_tx = conn_tx.clone();
                tokio::spawn(async move {
                    match inc.await {
                        Ok(c) => {
                            let _ = conn_tx.send(c).await;
                        }
                        Err(e) => tracing::debug!("QUIC handshake failed: {e}"),
                    }
                });
            }
        });
    }
    if let Some((server, identity)) = config.rendezvous.clone() {
        *shared.identity.lock().unwrap_or_else(|e| e.into_inner()) = Some(identity);
        tokio::spawn(rendezvous_loop(
            server,
            shared.clone(),
            conn_tx.clone(),
            wake,
        ));
    }

    // PIN handshakes run concurrently (capped, per IP and overall), so a peer that connects
    // and then stalls cannot hold up anyone else. Only authenticated peers reach the loop below.
    let (authed_tx, mut authed_rx) = mpsc::channel::<(Connection, Authenticated)>(4);
    {
        let (pin, name) = (config.pin.clone(), config.name.clone());
        let limiter = Arc::new(limiter);
        let in_progress: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
        tokio::spawn(async move {
            while let Some(conn) = conn_rx.recv().await {
                let ip = conn.remote_address().ip();
                {
                    let mut map = in_progress.lock().unwrap_or_else(|e| e.into_inner());
                    let total: usize = map.values().sum();
                    let mine = map.entry(ip).or_default();
                    if *mine >= HANDSHAKES_PER_IP || total >= HANDSHAKES_TOTAL {
                        conn.close(3u32.into(), b"too many handshakes");
                        continue;
                    }
                    *mine += 1;
                }
                let (pin, name, limiter) = (pin.clone(), name.clone(), limiter.clone());
                let (authed_tx, in_progress) = (authed_tx.clone(), in_progress.clone());
                tokio::spawn(async move {
                    let peer = conn.remote_address();
                    match zremote_net::host_handshake(&conn, &pin, &name, &limiter).await {
                        Ok(auth) => {
                            let _ = authed_tx.send((conn, auth)).await;
                        }
                        Err(e) => {
                            tracing::warn!(%peer, "auth failed: {e}");
                            conn.close(1u32.into(), b"auth failed");
                        }
                    }
                    let mut map = in_progress.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(n) = map.get_mut(&ip) {
                        *n -= 1;
                        if *n == 0 {
                            map.remove(&ip);
                        }
                    }
                });
            }
        });
    }

    loop {
        let next = tokio::select! {
            c = authed_rx.recv() => c,
            _ = wait_flag(&shared.stop) => return Ok(()),
        };
        let Some((conn, auth)) = next else {
            return Ok(());
        };
        // Hosting was switched off while this peer was still authenticating.
        if shared.stop.load(Ordering::SeqCst) {
            conn.close(0u32.into(), b"host stopped");
            return Ok(());
        }
        let peer_addr = conn.remote_address();
        tracing::info!(%peer_addr, peer = %auth.peer_name, "session started");
        shared.input.session_started();
        notify(HostState::Connected {
            peer_name: auth.peer_name.clone(),
            peer_addr,
        });
        shared.kick.store(false, Ordering::SeqCst);

        // One session at a time: others are turned away while this one runs.
        let busy = async {
            while let Some((other, _)) = authed_rx.recv().await {
                other.close(2u32.into(), b"busy");
            }
        };
        let result = tokio::select! {
            r = session::run(conn.clone(), auth, config.fps, shared.input.clone()) => r,
            _ = wait_flag(&shared.kick) => Ok(()),
            _ = wait_flag(&shared.stop) => Ok(()),
            _ = busy => Ok(()),
        };
        conn.close(0u32.into(), b"bye");
        if let Err(e) = result {
            tracing::warn!("session ended: {e}");
        } else {
            tracing::info!("session ended");
        }
        notify(HostState::Listening { addr });
        if shared.stop.load(Ordering::SeqCst) {
            return Ok(());
        }
    }
}

/// Stay registered with the rendezvous server (reconnecting with backoff) and turn incoming
/// sessions into connections.
async fn rendezvous_loop(
    server: ServerAddrs,
    shared: Arc<Shared>,
    conn_tx: mpsc::Sender<Connection>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut backoff = std::time::Duration::from_secs(1);
    while !shared.stop.load(Ordering::SeqCst) {
        let mut identity = shared
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(Identity::random);
        let (in_tx, mut in_rx) = mpsc::channel(4);
        let link = {
            let (shared, wake) = (shared.clone(), wake.clone());
            let secret = identity.secret;
            async move {
                let on_id = |id| {
                    *shared.identity.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Identity { id, secret });
                    shared.online.store(true, Ordering::SeqCst);
                    tracing::info!(id = %zremote_proto::signal::format_id(id), "registered");
                    wake();
                };
                zremote_net::rendezvous::host_link(server, &mut identity, on_id, in_tx).await
            }
        };
        let accept = async {
            while let Some(session) = in_rx.recv().await {
                let conn_tx = conn_tx.clone();
                tokio::spawn(async move {
                    match zremote_net::rendezvous::host_accept(server, session).await {
                        Ok(c) => {
                            let _ = conn_tx.send(c).await;
                        }
                        Err(e) => tracing::warn!("incoming by ID failed: {e}"),
                    }
                });
            }
        };
        let result = tokio::select! {
            r = link => r,
            () = accept => Ok(()),
        };
        if shared.online.swap(false, Ordering::SeqCst) {
            backoff = std::time::Duration::from_secs(1);
            wake();
        }
        if let Err(e) = result {
            tracing::info!("rendezvous server: {e}; retrying in {backoff:?}");
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(std::time::Duration::from_secs(60));
    }
}

async fn wait_flag(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

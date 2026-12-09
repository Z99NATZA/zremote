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
use zremote_net::rendezvous::ServerAddrs;
use zremote_net::{AuthLimiter, Authenticated, Connection, Identity, Me, NetError, NoTrust, Trust};

/// Concurrent PIN handshakes allowed per remote IP / in total.
const HANDSHAKES_PER_IP: usize = 2;
const HANDSHAKES_TOTAL: usize = 16;

#[derive(Clone)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub pin: String,
    pub fps: u32,
    pub name: String,
    /// This machine's ID and device key.
    pub identity: Identity,
    /// Register with a rendezvous server to be reachable by ID over the internet.
    pub server: Option<ServerAddrs>,
    /// Answer LAN discovery queries for our ID on this UDP port.
    pub discovery_port: Option<u16>,
    /// Remembered devices (may connect without the PIN).
    pub trust: Arc<dyn Trust>,
}

impl HostConfig {
    /// A host with a throwaway identity that trusts nobody (tests); the app sets the rest.
    pub fn new(pin: String) -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], zremote_proto::DEFAULT_PORT)),
            pin,
            fps: 30,
            name: zremote_net::local_name(),
            identity: Identity::random(),
            server: None,
            discovery_port: None,
            trust: Arc::new(NoTrust),
        }
    }
}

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
    /// Our identity (the ID may change if the server says it is taken).
    identity: Mutex<Identity>,
    /// Port the QUIC endpoint listens on.
    port: std::sync::atomic::AtomicU16,
    /// Registered with the rendezvous server.
    online: AtomicBool,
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
            identity: Mutex::new(config.identity.clone()),
            port: Default::default(),
            online: AtomicBool::new(false),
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
                    notify(HostState::Failed(match e {
                        NetError::Protocol(m) => m,
                        e => e.to_string(),
                    }));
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

    /// The ID others use to reach this machine.
    pub fn id(&self) -> u64 {
        self.identity().id
    }

    /// Registered with the rendezvous server (reachable by ID over the internet).
    pub fn online(&self) -> bool {
        self.shared.online.load(Ordering::SeqCst)
    }

    /// Current identity, to persist (its ID can change if the server says it is taken).
    pub fn identity(&self) -> Identity {
        self.shared
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
    let endpoint = zremote_net::server_endpoint(config.listen).map_err(|e| match e {
        NetError::Io(io) if io.kind() == std::io::ErrorKind::AddrInUse => {
            NetError::Protocol(format!(
                "port {} ถูกใช้อยู่ (เปิด zremote ซ้ำหรือเปล่า)",
                config.listen.port()
            ))
        }
        e => e,
    })?;
    let addr = endpoint.local_addr()?;
    shared.port.store(addr.port(), Ordering::SeqCst);
    let limiter = AuthLimiter::new();
    tracing::info!(%addr, "host listening");
    notify(HostState::Listening { addr });

    // Every way in (LAN, internet direct, relay) ends up as a Connection on this channel;
    // the flag says it came through the rendezvous server.
    let (conn_tx, mut conn_rx) = mpsc::channel::<(Connection, bool)>(4);
    {
        let (endpoint, conn_tx) = (endpoint.clone(), conn_tx.clone());
        tokio::spawn(async move {
            while let Some(inc) = endpoint.accept().await {
                let conn_tx = conn_tx.clone();
                tokio::spawn(async move {
                    match inc.await {
                        Ok(c) => {
                            let _ = conn_tx.send((c, false)).await;
                        }
                        Err(e) => tracing::debug!("QUIC handshake failed: {e}"),
                    }
                });
            }
        });
    }
    if let Some(server) = config.server {
        tokio::spawn(rendezvous_loop(
            server,
            shared.clone(),
            conn_tx.clone(),
            wake,
        ));
    }
    if let Some(port) = config.discovery_port {
        match zremote_net::discovery::bind(port).await {
            Ok(sock) => {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let me = || {
                        let id = shared.identity.lock().unwrap_or_else(|e| e.into_inner()).id;
                        (id, shared.port.load(Ordering::SeqCst))
                    };
                    if let Err(e) = zremote_net::discovery::respond(sock, me).await {
                        tracing::warn!("LAN discovery stopped: {e}");
                    }
                });
            }
            // Another zremote on this machine already answers; LAN lookups by ID will find
            // that one, connecting by IP still works.
            Err(e) => tracing::warn!("LAN discovery port {port} unavailable: {e}"),
        }
    }

    // PIN handshakes run concurrently (capped, per IP and overall), so a peer that connects
    // and then stalls cannot hold up anyone else. Only authenticated peers reach the loop below.
    let (authed_tx, mut authed_rx) = mpsc::channel::<(Connection, Authenticated)>(4);
    {
        let (pin, name, trust) = (
            config.pin.clone(),
            config.name.clone(),
            config.trust.clone(),
        );
        let limiter = Arc::new(limiter);
        let in_progress: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
        let shared = shared.clone();
        tokio::spawn(async move {
            while let Some((conn, via_server)) = conn_rx.recv().await {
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
                let trust = trust.clone();
                let identity = shared
                    .identity
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let port = shared.port.load(Ordering::SeqCst);
                tokio::spawn(async move {
                    let peer = conn.remote_address();
                    let me = Me {
                        name: &name,
                        identity: &identity,
                        port,
                    };
                    match zremote_net::host_handshake(&conn, me, &pin, &*trust, &limiter).await {
                        Ok(auth) => {
                            // Where its host side listens, if it reached us directly.
                            let back =
                                (!via_server).then(|| SocketAddr::new(peer.ip(), auth.peer.port));
                            trust.remember(&auth.peer, &auth.peer_name, back, auth.by_pin);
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
            r = session::run(conn.clone(), auth, config.fps) => r,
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
    conn_tx: mpsc::Sender<(Connection, bool)>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mut backoff = std::time::Duration::from_secs(1);
    while !shared.stop.load(Ordering::SeqCst) {
        let mut identity = shared
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (in_tx, mut in_rx) = mpsc::channel(4);
        let link = {
            let (shared, wake) = (shared.clone(), wake.clone());
            let secret = identity.secret;
            async move {
                let on_id = |id| {
                    *shared.identity.lock().unwrap_or_else(|e| e.into_inner()) =
                        Identity { id, secret };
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
                            let _ = conn_tx.send((c, true)).await;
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

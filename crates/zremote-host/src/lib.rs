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

mod session;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;
pub use zremote_capture as capture;
pub use zremote_codec as codec;
pub use zremote_input as input;
use zremote_net::rendezvous::{Identity, ServerAddrs};
use zremote_net::{AuthLimiter, Connection, NetError};

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub pin: String,
    pub fps: u32,
    pub name: String,
    /// Register with a rendezvous server to be reachable by ID over the internet.
    pub rendezvous: Option<(ServerAddrs, Identity)>,
}

impl HostConfig {
    pub fn new(pin: String) -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], zremote_proto::DEFAULT_PORT)),
            pin,
            fps: 30,
            name: zremote_net::local_name(),
            rendezvous: None,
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

#[derive(Default)]
struct Shared {
    state: Mutex<Option<HostState>>,
    /// Registered identity (ID may change if the old one was taken).
    identity: Mutex<Option<Identity>>,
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
        let shared = Arc::new(Shared::default());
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

    loop {
        let conn = tokio::select! {
            c = conn_rx.recv() => c,
            _ = wait_flag(&shared.stop) => return Ok(()),
        };
        let Some(conn) = conn else { return Ok(()) };
        let peer_addr = conn.remote_address();
        let auth =
            match zremote_net::host_handshake(&conn, &config.pin, &config.name, &limiter).await {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(%peer_addr, "auth failed: {e}");
                    conn.close(1u32.into(), b"auth failed");
                    continue;
                }
            };
        tracing::info!(%peer_addr, peer = %auth.peer_name, "session started");
        notify(HostState::Connected {
            peer_name: auth.peer_name.clone(),
            peer_addr,
        });
        shared.kick.store(false, Ordering::SeqCst);

        // One session at a time: others are turned away while this one runs.
        let busy = async {
            while let Some(other) = conn_rx.recv().await {
                other.close(2u32.into(), b"busy");
            }
        };
        let result = tokio::select! {
            r = session::run(conn.clone(), auth, config.fps) => r,
            _ = wait_flag(&shared.kick) => Ok(()),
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

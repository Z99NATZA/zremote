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

pub use zremote_capture as capture;
pub use zremote_codec as codec;
pub use zremote_input as input;
use zremote_net::{AuthLimiter, NetError};

#[derive(Clone, Debug)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub pin: String,
    pub fps: u32,
    pub name: String,
}

impl HostConfig {
    pub fn new(pin: String) -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], zremote_proto::DEFAULT_PORT)),
            pin,
            fps: 30,
            name: zremote_net::local_name(),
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
                let notify = move |st: HostState| {
                    *state.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
                    on_change();
                };
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => return notify(HostState::Failed(e.to_string())),
                };
                if let Err(e) = rt.block_on(serve(config, s.clone(), &notify)) {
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
) -> Result<(), NetError> {
    let endpoint = zremote_net::server_endpoint(config.listen)?;
    let addr = endpoint.local_addr()?;
    let limiter = AuthLimiter::new();
    tracing::info!(%addr, "host listening");
    notify(HostState::Listening { addr });

    loop {
        let incoming = tokio::select! {
            i = endpoint.accept() => i,
            _ = wait_flag(&shared.stop) => return Ok(()),
        };
        let Some(incoming) = incoming else {
            return Ok(());
        };
        let conn = match incoming.await {
            Ok(c) => c,
            Err(e) => {
                tracing::debug!("handshake failed: {e}");
                continue;
            }
        };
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

        // One session at a time: others are refused while this one runs.
        let busy = async {
            loop {
                if let Some(i) = endpoint.accept().await {
                    i.refuse();
                }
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

async fn wait_flag(flag: &AtomicBool) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

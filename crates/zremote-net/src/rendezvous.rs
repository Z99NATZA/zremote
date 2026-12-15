//! Connecting by ID through the rendezvous server: hole punching first, relay as fallback.
//!
//! ```text
//! client ── Connect{id, session} ──► server ── Incoming{session} ──► host
//! both:  UDP Punch{session}  ──► server  (server learns public addresses)
//!        ◄── Peer{addr}                  (each learns the other's)
//!        Probe ──► peer                  (opens both NATs)
//! client QUIC ──────────────────────────► host            (same network: LAN address first)
//! client QUIC ──────────────────────────► host            (direct, ≤ 2.5 s)
//! else:  RelayBind{session} ──► server, QUIC via server   (server forwards UDP blindly)
//! ```
//! Each path uses a fresh UDP socket: we talk to the server on it first (so the NAT mapping
//! is the one the peer will see), then hand it to quinn.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use quinn::{Connection, Endpoint, EndpointConfig};
use sha2::Digest;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use zremote_proto::signal::{self, FromServer, Role, SessionId, ToServer, Udp};

use crate::{FramedRecv, FramedSend, NetError, endpoint};

const PUNCH_TIMEOUT: Duration = Duration::from_secs(5);
const DIRECT_TIMEOUT: Duration = Duration::from_millis(2500);
/// Same network: a LAN handshake takes a few ms, so give up quickly if it is not there.
const LAN_TIMEOUT: Duration = Duration::from_millis(800);
const HOST_WAIT: Duration = Duration::from_secs(15);

/// Where the rendezvous server listens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerAddrs {
    /// QUIC signaling.
    pub signal: SocketAddr,
    /// UDP rendezvous + relay.
    pub relay: SocketAddr,
}

impl ServerAddrs {
    /// Default ports on one host.
    pub fn at(ip: std::net::IpAddr) -> Self {
        Self {
            signal: SocketAddr::new(ip, signal::DEFAULT_SIGNAL_PORT),
            relay: SocketAddr::new(ip, signal::DEFAULT_RELAY_PORT),
        }
    }
}

/// Stable identity of a host (kept on disk by the app).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub id: u64,
    pub secret: [u8; 32],
}

impl Identity {
    pub fn random() -> Self {
        let mut secret = [0u8; 32];
        let _ = getrandom::fill(&mut secret);
        Self {
            id: random_id(),
            secret,
        }
    }
}

pub fn random_id() -> u64 {
    100_000_000 + u64::from(getrandom::u32().unwrap_or(42)) % 900_000_000
}

fn random_session() -> SessionId {
    let mut s = [0u8; 16];
    let _ = getrandom::fill(&mut s);
    s
}

async fn signal_conn(
    ep: &Endpoint,
    server: ServerAddrs,
) -> Result<(Connection, FramedSend<ToServer>, FramedRecv<FromServer>), NetError> {
    let conn = tokio::time::timeout(
        Duration::from_secs(10),
        crate::connect_signal(ep, server.signal),
    )
    .await
    .map_err(|_| NetError::Protocol("server unreachable".into()))??;
    let (s, r) = conn.open_bi().await?;
    Ok((conn, FramedSend::new(s), FramedRecv::new(r)))
}

/// Host: stay registered and report incoming sessions. Returns the registered ID through
/// `on_id` (it may differ from `identity.id` if that was taken). Runs until the link drops.
pub async fn host_link(
    server: ServerAddrs,
    identity: &mut Identity,
    on_id: impl Fn(u64),
    incoming: mpsc::Sender<SessionId>,
) -> Result<(), NetError> {
    let ep = endpoint::client_endpoint()?;
    let (_conn, mut tx, mut rx) = signal_conn(&ep, server).await?;
    loop {
        tx.send(&ToServer::Register {
            id: identity.id,
            secret: identity.secret,
        })
        .await?;
        match rx.recv().await? {
            FromServer::Registered { id } => {
                on_id(id);
                break;
            }
            FromServer::IdTaken => identity.id = random_id(),
            other => return Err(NetError::Protocol(format!("unexpected {other:?}"))),
        }
    }
    loop {
        if let FromServer::Incoming { session } = rx.recv().await?
            && incoming.send(session).await.is_err()
        {
            return Ok(());
        }
    }
}

/// Host: answer one incoming session. Returns the peer connection (direct or relayed),
/// ready for [`crate::host_handshake`].
pub async fn host_accept(server: ServerAddrs, session: SessionId) -> Result<Connection, NetError> {
    let cfg = endpoint::server_config_with_transport(crate::ALPN)?;

    // Direct path.
    let direct = async {
        let sock = fresh_socket(server.relay).await?;
        let (peer, peer_local) = punch(&sock, server.relay, session, Role::Host).await?;
        probe(&sock, peer).await;
        if let Some(local) = peer_local {
            probe(&sock, local).await;
        }
        let ep = Endpoint::new(
            EndpointConfig::default(),
            Some(cfg.clone()),
            sock.into_std()?,
            runtime(),
        )?;
        // Keep poking the client's NAT (and our own firewall, for a LAN client) while we
        // wait for its QUIC Initial.
        let keepalive = async {
            tokio::join!(keep_probing(peer, &ep), async {
                if let Some(local) = peer_local {
                    keep_probing(local, &ep).await;
                }
            });
        };
        accept_one(&ep, keepalive).await.map(|c| (c, ep))
    };
    // Relay path, bound right away so the client can use it as soon as direct fails.
    let relay = async {
        let sock = fresh_socket(server.relay).await?;
        relay_bind(&sock, server.relay, session, Role::Host, false).await?;
        let ep = Endpoint::new(
            EndpointConfig::default(),
            Some(cfg.clone()),
            sock.into_std()?,
            runtime(),
        )?;
        accept_one(&ep, std::future::pending())
            .await
            .map(|c| (c, ep))
    };

    let result = tokio::time::timeout(HOST_WAIT, async {
        tokio::pin!(direct, relay);
        let mut direct_failed = false;
        let mut relay_failed = false;
        loop {
            tokio::select! {
                r = &mut direct, if !direct_failed => match r {
                    Ok(v) => return Ok(v),
                    Err(e) => { tracing::debug!("direct path: {e}"); direct_failed = true; }
                },
                r = &mut relay, if !relay_failed => match r {
                    Ok(v) => return Ok(v),
                    Err(e) => { tracing::debug!("relay path: {e}"); relay_failed = true; }
                },
            }
            if direct_failed && relay_failed {
                return Err(NetError::Protocol("no path to client".into()));
            }
        }
    })
    .await
    .map_err(|_| NetError::Protocol("client never arrived".into()))??;
    let (conn, ep) = result;
    // The endpoint must outlive the connection; park it on the connection's lifetime.
    let c = conn.clone();
    tokio::spawn(async move {
        c.closed().await;
        drop(ep);
    });
    Ok(conn)
}

/// Client: reach host `id`. Returns the endpoint (keep it alive) and the connection, ready
/// for [`crate::client_handshake`]. `via_relay` reports which path was used.
pub async fn client_connect(
    server: ServerAddrs,
    id: u64,
    try_direct: bool,
) -> Result<(Endpoint, Connection, bool), NetError> {
    let sig = endpoint::client_endpoint()?;
    let (sig_conn, mut tx, mut rx) = signal_conn(&sig, server).await?;
    let session = random_session();
    tx.send(&ToServer::Connect { id, session }).await?;
    match rx.recv().await? {
        FromServer::Introduced => {}
        FromServer::Offline => return Err(NetError::Protocol("ปลายทางไม่ออนไลน์".into())),
        FromServer::SlowDown { retry_after_s } => {
            return Err(NetError::Protocol(format!("ลองใหม่ใน {retry_after_s} วินาที")));
        }
        other => return Err(NetError::Protocol(format!("unexpected {other:?}"))),
    }
    let client_cfg = endpoint::client_config_with_transport(crate::ALPN)?;

    // Direct.
    let sock = fresh_socket(server.relay).await?;
    if try_direct {
        match punch(&sock, server.relay, session, Role::Client).await {
            Ok((peer, peer_local)) => {
                probe(&sock, peer).await;
                let mut ep =
                    Endpoint::new(EndpointConfig::default(), None, sock.into_std()?, runtime())?;
                ep.set_default_client_config(client_cfg.clone());
                // Same network: straight across the LAN instead of out to the internet and
                // back. One attempt at a time, so the host accepts the one we use.
                if let Some(local) = peer_local.filter(|l| *l != peer) {
                    match tokio::time::timeout(LAN_TIMEOUT, async {
                        Ok::<_, NetError>(ep.connect(local, "zremote")?.await?)
                    })
                    .await
                    {
                        Ok(Ok(conn)) => {
                            tracing::info!(%local, "connected over the local network");
                            sig_conn.close(0u32.into(), b"done");
                            return Ok((ep, conn, false));
                        }
                        Ok(Err(e)) => tracing::info!("local network connection failed: {e}"),
                        Err(_) => tracing::info!("local network connection timed out"),
                    }
                }
                match tokio::time::timeout(DIRECT_TIMEOUT, async {
                    Ok::<_, NetError>(ep.connect(peer, "zremote")?.await?)
                })
                .await
                {
                    Ok(Ok(conn)) => {
                        sig_conn.close(0u32.into(), b"done");
                        return Ok((ep, conn, false));
                    }
                    Ok(Err(e)) => tracing::info!("direct connection failed: {e}"),
                    Err(_) => tracing::info!("direct connection timed out, using relay"),
                }
            }
            Err(e) => tracing::info!("hole punching failed: {e}"),
        }
    }

    // Relay.
    let sock = fresh_socket(server.relay).await?;
    relay_bind(&sock, server.relay, session, Role::Client, true).await?;
    let mut ep = Endpoint::new(EndpointConfig::default(), None, sock.into_std()?, runtime())?;
    ep.set_default_client_config(client_cfg);
    let conn = tokio::time::timeout(Duration::from_secs(10), async {
        Ok::<_, NetError>(ep.connect(server.relay, "zremote")?.await?)
    })
    .await
    .map_err(|_| NetError::Protocol("relay timed out".into()))??;
    sig_conn.close(0u32.into(), b"done");
    Ok((ep, conn, true))
}

fn runtime() -> Arc<dyn quinn::Runtime> {
    Arc::new(quinn::TokioRuntime)
}

/// A UDP socket of the same address family as the server.
async fn fresh_socket(server: SocketAddr) -> Result<UdpSocket, NetError> {
    let bind: SocketAddr = if server.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    }
    .parse()
    .expect("valid");
    Ok(UdpSocket::bind(bind).await?)
}

/// Register this socket for `session`/`role` and wait for the peer's public address (and
/// its local one, when the server saw us both behind the same public IP).
async fn punch(
    sock: &UdpSocket,
    server: SocketAddr,
    session: SessionId,
    role: Role,
) -> Result<(SocketAddr, Option<SocketAddr>), NetError> {
    let local = local_addr_toward(sock, server).map(Into::into);
    let msg = signal::encode_udp(&Udp::Punch {
        session,
        role,
        local,
    });
    let mut buf = [0u8; 256];
    tokio::time::timeout(PUNCH_TIMEOUT, async {
        loop {
            sock.send_to(&msg, server).await?;
            if let Ok(Ok((n, from))) =
                tokio::time::timeout(Duration::from_millis(200), sock.recv_from(&mut buf)).await
                && from == server
                && let Some(Udp::Peer { addr, local }) = signal::decode_udp(&buf[..n])
            {
                return Ok::<_, NetError>((addr.into(), local.map(Into::into)));
            }
        }
    })
    .await
    .map_err(|_| NetError::Protocol("rendezvous timed out".into()))?
}

/// `sock`'s address on its own network: the IP of the interface that routes to `server`
/// (asking the OS; nothing is sent) with `sock`'s port.
fn local_addr_toward(sock: &UdpSocket, server: SocketAddr) -> Option<SocketAddr> {
    let port = sock.local_addr().ok()?.port();
    let bind: SocketAddr = if server.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    }
    .parse()
    .ok()?;
    let probe = std::net::UdpSocket::bind(bind).ok()?;
    probe.connect(server).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(SocketAddr::new(ip, port))
}

async fn probe(sock: &UdpSocket, peer: SocketAddr) {
    let msg = signal::encode_udp(&Udp::Probe);
    for _ in 0..3 {
        let _ = sock.send_to(&msg, peer).await;
    }
}

/// While waiting for the client, re-open our NAT mapping toward it every 200 ms.
/// quinn owns the socket now, so a small throwaway QUIC connect attempt does the poking.
async fn keep_probing(peer: SocketAddr, ep: &Endpoint) {
    let Ok(cfg) = endpoint::client_config_with_transport(crate::ALPN) else {
        return;
    };
    loop {
        if let Ok(c) = ep.connect_with(cfg.clone(), peer, "probe") {
            drop(c);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn accept_one(
    ep: &Endpoint,
    side_task: impl Future<Output = ()>,
) -> Result<Connection, NetError> {
    tokio::select! {
        inc = ep.accept() => {
            let inc = inc.ok_or_else(|| NetError::Protocol("endpoint closed".into()))?;
            Ok(inc.await?)
        }
        () = side_task => Err(NetError::Protocol("unreachable".into())),
    }
}

/// Ask the server to relay this socket for `session`, resending until the server confirms.
/// `wait_for_peer` = also wait until the other side is bound (client side).
async fn relay_bind(
    sock: &UdpSocket,
    server: SocketAddr,
    session: SessionId,
    role: Role,
    wait_for_peer: bool,
) -> Result<(), NetError> {
    let msg = signal::encode_udp(&Udp::RelayBind { session, role });
    let mut buf = [0u8; 256];
    tokio::time::timeout(PUNCH_TIMEOUT, async {
        loop {
            sock.send_to(&msg, server).await?;
            if let Ok(Ok((n, from))) =
                tokio::time::timeout(Duration::from_millis(200), sock.recv_from(&mut buf)).await
                && from == server
            {
                match signal::decode_udp(&buf[..n]) {
                    Some(Udp::RelayReady) => return Ok::<_, NetError>(()),
                    // Host binds first: the server's acknowledgement is enough.
                    Some(Udp::RelayBound) if !wait_for_peer => return Ok(()),
                    _ => {}
                }
            }
        }
    })
    .await
    .map_err(|_| NetError::Protocol("relay not available".into()))?
}

/// Server side helper: hash of a host secret (what the server stores).
pub fn secret_hash(secret: &[u8; 32]) -> [u8; 32] {
    sha2::Sha256::digest(secret).into()
}

/// For the server binary: a QUIC server config with our transport settings.
pub fn server_quic_config() -> Result<quinn::ServerConfig, NetError> {
    endpoint::server_config_with_transport(crate::SIGNAL_ALPN)
}

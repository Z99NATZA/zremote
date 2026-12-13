//! Rendezvous server. It knows which host has which ID and introduces clients; it never sees
//! session content (peers run TLS + PIN PAKE end to end, relay traffic is forwarded blindly).
//!
//! - QUIC signaling (`ToServer` / `FromServer`).
//! - One UDP socket for rendezvous (`Punch` → `Peer`) and relay (`RelayBind`, then any
//!   non-rendezvous packet from a bound address is forwarded to its partner).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use zremote_net::{Connection, FramedRecv, FramedSend, NetError};
use zremote_proto::signal::{self, FromServer, Role, SessionId, ToServer, Udp};

const SESSION_TTL: Duration = Duration::from_secs(60);
/// An offline host's ID stays reserved for its secret this long (no hijack during reconnects).
const ID_RESERVATION: Duration = Duration::from_secs(24 * 3600);
/// Register requests per IP per minute.
const REGISTERS_PER_MINUTE: usize = 10;
const RELAY_IDLE: Duration = Duration::from_secs(60);
/// Connect requests per client IP per minute (stops ID scanning).
const CONNECTS_PER_MINUTE: usize = 20;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub signal: SocketAddr,
    pub relay: SocketAddr,
}

pub struct Running {
    pub signal: SocketAddr,
    pub relay: SocketAddr,
    pub task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct State {
    hosts: HashMap<u64, HostEntry>,
    sessions: HashMap<SessionId, Session>,
    relay: HashMap<SocketAddr, (SocketAddr, Instant)>,
    connects: HashMap<IpAddr, Vec<Instant>>,
    registers: HashMap<IpAddr, Vec<Instant>>,
}

struct HostEntry {
    secret_hash: [u8; 32],
    tx: mpsc::UnboundedSender<FromServer>,
    /// Set when the host disconnects; the ID stays reserved until ID_RESERVATION passes.
    offline_since: Option<Instant>,
}

impl HostEntry {
    fn online(&self) -> bool {
        self.offline_since.is_none() && !self.tx.is_closed()
    }
}

/// Sliding one-minute window rate limit.
fn over_limit(
    map: &mut HashMap<IpAddr, Vec<Instant>>,
    ip: IpAddr,
    max: usize,
    now: Instant,
) -> bool {
    let recent = map.entry(ip).or_default();
    recent.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
    if recent.len() >= max {
        return true;
    }
    recent.push(now);
    false
}

struct Session {
    created: Instant,
    host: Option<SocketAddr>,
    client: Option<SocketAddr>,
    host_local: Option<signal::Addr>,
    client_local: Option<signal::Addr>,
    relay_host: Option<SocketAddr>,
    relay_client: Option<SocketAddr>,
}

type Shared = Arc<Mutex<State>>;

fn lock(s: &Shared) -> std::sync::MutexGuard<'_, State> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bind and run in the background (ports may be 0 in tests).
pub async fn start(cfg: Config) -> anyhow::Result<Running> {
    let endpoint =
        quinn::Endpoint::server(zremote_net::rendezvous::server_quic_config()?, cfg.signal)?;
    let udp = Arc::new(UdpSocket::bind(cfg.relay).await?);
    let (signal, relay) = (endpoint.local_addr()?, udp.local_addr()?);
    let state: Shared = Arc::default();
    tracing::info!(%signal, %relay, "rendezvous server listening");

    let task = tokio::spawn(async move {
        let s = state.clone();
        let accept = async move {
            while let Some(inc) = endpoint.accept().await {
                let s = s.clone();
                tokio::spawn(async move {
                    if let Ok(conn) = inc.await
                        && let Err(e) = serve_signal(conn, s).await
                    {
                        tracing::debug!("signal connection: {e}");
                    }
                });
            }
        };
        let udp_loop = serve_udp(udp, state.clone());
        let gc = async {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                collect_garbage(&state);
            }
        };
        tokio::join!(accept, udp_loop, gc);
    });
    Ok(Running {
        signal,
        relay,
        task,
    })
}

async fn serve_signal(conn: Connection, state: Shared) -> Result<(), NetError> {
    let peer_ip = conn.remote_address().ip();
    let (s, r) = conn.accept_bi().await?;
    let (mut tx, mut rx) = (
        FramedSend::<FromServer>::new(s),
        FramedRecv::<ToServer>::new(r),
    );
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<FromServer>();
    let mut registered: Option<u64> = None;

    let result = loop {
        tokio::select! {
            msg = rx.recv() => {
                let msg = match msg { Ok(m) => m, Err(e) => break Err(e) };
                let reply = handle(&state, msg, peer_ip, &out_tx, &mut registered);
                if let Some(r) = reply && let Err(e) = tx.send(&r).await { break Err(e) }
            }
            Some(push) = out_rx.recv() => {
                if let Err(e) = tx.send(&push).await { break Err(e) }
            }
        }
    };
    if let Some(id) = registered {
        let mut st = lock(&state);
        if let Some(h) = st.hosts.get_mut(&id)
            && h.tx.same_channel(&out_tx)
        {
            h.offline_since = Some(Instant::now());
            tracing::info!(id, "host offline (ID reserved)");
        }
    }
    match result {
        Err(NetError::Closed | NetError::Connection(_)) => Ok(()),
        r => r,
    }
}

fn handle(
    state: &Shared,
    msg: ToServer,
    peer_ip: IpAddr,
    out_tx: &mpsc::UnboundedSender<FromServer>,
    registered: &mut Option<u64>,
) -> Option<FromServer> {
    let mut st = lock(state);
    let now = Instant::now();
    match msg {
        ToServer::Register { id, secret } => {
            if over_limit(&mut st.registers, peer_ip, REGISTERS_PER_MINUTE, now) {
                return Some(FromServer::SlowDown { retry_after_s: 60 });
            }
            let hash = zremote_net::rendezvous::secret_hash(&secret);
            // Reserved for another secret, whether that host is online or not.
            let taken = st.hosts.get(&id).is_some_and(|h| h.secret_hash != hash);
            if taken || !(100_000_000..1_000_000_000).contains(&id) {
                return Some(FromServer::IdTaken);
            }
            // One ID per connection: registering a new ID releases the previous one.
            if let Some(old) = registered.take()
                && old != id
                && st
                    .hosts
                    .get(&old)
                    .is_some_and(|h| h.tx.same_channel(out_tx))
            {
                st.hosts.remove(&old);
            }
            st.hosts.insert(
                id,
                HostEntry {
                    secret_hash: hash,
                    tx: out_tx.clone(),
                    offline_since: None,
                },
            );
            *registered = Some(id);
            tracing::info!(id, "host online");
            Some(FromServer::Registered { id })
        }
        ToServer::Connect { id, session } => {
            if over_limit(&mut st.connects, peer_ip, CONNECTS_PER_MINUTE, now) {
                return Some(FromServer::SlowDown { retry_after_s: 60 });
            }
            let Some(host) = st.hosts.get(&id).filter(|h| h.online()) else {
                return Some(FromServer::Offline);
            };
            if host.tx.send(FromServer::Incoming { session }).is_err() {
                return Some(FromServer::Offline);
            }
            st.sessions.insert(
                session,
                Session {
                    created: now,
                    host: None,
                    client: None,
                    host_local: None,
                    client_local: None,
                    relay_host: None,
                    relay_client: None,
                },
            );
            Some(FromServer::Introduced)
        }
    }
}

async fn serve_udp(sock: Arc<UdpSocket>, state: Shared) {
    let mut buf = vec![0u8; 65_536];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            continue;
        };
        let packet = &buf[..n];
        let replies = match signal::decode_udp(packet) {
            Some(msg) => rendezvous(&state, msg, from),
            None => {
                // Relay: forward blindly to the bound partner.
                let to = {
                    let mut st = lock(&state);
                    st.relay.get_mut(&from).map(|(to, last)| {
                        *last = Instant::now();
                        *to
                    })
                };
                if let Some(to) = to {
                    let _ = sock.send_to(packet, to).await;
                }
                continue;
            }
        };
        for (to, msg) in replies {
            let _ = sock.send_to(&signal::encode_udp(&msg), to).await;
        }
    }
}

fn rendezvous(state: &Shared, msg: Udp, from: SocketAddr) -> Vec<(SocketAddr, Udp)> {
    let mut st = lock(state);
    match msg {
        Udp::Punch {
            session,
            role,
            local,
        } => {
            let Some(s) = st.sessions.get_mut(&session) else {
                return vec![];
            };
            match role {
                Role::Host => (s.host, s.host_local) = (Some(from), local),
                Role::Client => (s.client, s.client_local) = (Some(from), local),
            }
            let (Some(h), Some(c)) = (s.host, s.client) else {
                return vec![];
            };
            // Local addresses only mean something to a peer on the same network.
            let same_network = h.ip() == c.ip();
            let local_of = |a: Option<signal::Addr>| a.filter(|_| same_network);
            vec![
                (
                    h,
                    Udp::Peer {
                        addr: c.into(),
                        local: local_of(s.client_local),
                    },
                ),
                (
                    c,
                    Udp::Peer {
                        addr: h.into(),
                        local: local_of(s.host_local),
                    },
                ),
            ]
        }
        Udp::RelayBind { session, role } => {
            let Some(s) = st.sessions.get_mut(&session) else {
                return vec![];
            };
            match role {
                Role::Host => s.relay_host = Some(from),
                Role::Client => s.relay_client = Some(from),
            }
            let (Some(h), Some(c)) = (s.relay_host, s.relay_client) else {
                return vec![(from, Udp::RelayBound)];
            };
            let now = Instant::now();
            st.relay.insert(h, (c, now));
            st.relay.insert(c, (h, now));
            vec![(h, Udp::RelayReady), (c, Udp::RelayReady)]
        }
        Udp::Probe | Udp::Peer { .. } | Udp::RelayReady | Udp::RelayBound => vec![],
    }
}

fn collect_garbage(state: &Shared) {
    let now = Instant::now();
    let mut st = lock(state);
    st.sessions
        .retain(|_, s| now.duration_since(s.created) < SESSION_TTL);
    st.relay
        .retain(|_, (_, last)| now.duration_since(*last) < RELAY_IDLE);
    let st = &mut *st;
    for limits in [&mut st.connects, &mut st.registers] {
        limits.retain(|_, v| {
            v.iter()
                .any(|t| now.duration_since(*t) < Duration::from_secs(60))
        });
    }
    // Offline IDs stay reserved for their owner for a while, then are freed.
    st.hosts.retain(|_, h| {
        if h.tx.is_closed() && h.offline_since.is_none() {
            h.offline_since = Some(now);
        }
        h.offline_since
            .is_none_or(|t| now.duration_since(t) < ID_RESERVATION)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn punch(state: &Shared, role: Role, from: &str, local: &str) -> Vec<(SocketAddr, Udp)> {
        let local: SocketAddr = local.parse().unwrap();
        rendezvous(
            state,
            Udp::Punch {
                session: [1; 16],
                role,
                local: Some(local.into()),
            },
            from.parse().unwrap(),
        )
    }

    fn state_with_session() -> Shared {
        let state = Shared::default();
        lock(&state).sessions.insert(
            [1; 16],
            Session {
                created: Instant::now(),
                host: None,
                client: None,
                host_local: None,
                client_local: None,
                relay_host: None,
                relay_client: None,
            },
        );
        state
    }

    fn peer_locals(replies: &[(SocketAddr, Udp)]) -> Vec<Option<SocketAddr>> {
        replies
            .iter()
            .map(|(_, m)| match m {
                Udp::Peer { local, .. } => local.map(Into::into),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[test]
    fn local_addresses_only_shared_behind_the_same_public_ip() {
        let same = state_with_session();
        punch(&same, Role::Host, "203.0.113.7:4000", "10.0.0.2:4000");
        let r = punch(&same, Role::Client, "203.0.113.7:5000", "10.0.0.3:5000");
        assert_eq!(
            peer_locals(&r),
            [
                Some("10.0.0.3:5000".parse().unwrap()),
                Some("10.0.0.2:4000".parse().unwrap())
            ]
        );

        let different = state_with_session();
        punch(&different, Role::Host, "203.0.113.7:4000", "10.0.0.2:4000");
        let r = punch(
            &different,
            Role::Client,
            "198.51.100.9:5000",
            "10.0.0.3:5000",
        );
        assert_eq!(peer_locals(&r), [None, None]);
    }
}

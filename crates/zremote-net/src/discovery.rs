//! Find devices by ID on the LAN with UDP broadcast (see `zremote_proto::discovery`).

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;
use zremote_proto::discovery::{self, Discovery, MAX_IDS};

const RESEND: Duration = Duration::from_millis(200);

/// Host side: answer queries for our ID. `me()` gives the current (ID, listen port).
/// Runs forever: receive errors (e.g. Windows reports an ICMP "port unreachable" from an
/// earlier reply as WSAECONNRESET) are skipped, never fatal.
pub async fn respond(sock: UdpSocket, me: impl Fn() -> (u64, u16)) -> std::io::Result<()> {
    let mut buf = [0u8; 1500];
    loop {
        let (n, from) = match sock.recv_from(&mut buf).await {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("discovery receive: {e}");
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        if let Some(Discovery::Query { ids }) = discovery::decode(&buf[..n]) {
            let (id, port) = me();
            if ids.contains(&id) {
                let _ = sock
                    .send_to(&discovery::encode(&Discovery::Here { id, port }), from)
                    .await;
            }
        }
    }
}

/// Bind the host's discovery socket (all interfaces, broadcast allowed).
pub async fn bind(port: u16) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).await
}

/// Where queries go: the limited broadcast, the /24 broadcast of our LAN address (some
/// systems send 255.255.255.255 out of one interface only), and this machine.
fn targets(port: u16) -> Vec<SocketAddr> {
    let mut out = vec![
        SocketAddr::from((Ipv4Addr::BROADCAST, port)),
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
    ];
    if let Some(ip) = lan_ipv4() {
        let [a, b, c, _] = ip.octets();
        out.push(SocketAddr::from((Ipv4Addr::new(a, b, c, 255), port)));
    }
    out
}

/// The LAN address other machines would use (no packet is sent).
pub fn lan_ipv4() -> Option<Ipv4Addr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    match s.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

/// After the first answer, keep listening this long for the same host on other paths.
const GRACE: Duration = Duration::from_millis(80);

/// Ask the LAN for `ids` for up to `wait`. With `first_only`, return shortly after the first
/// answer. Result: ID → addresses of its host side (one per path it answered on, loopback
/// first: a host on this machine is always reachable there).
pub async fn find(
    ids: &[u64],
    port: u16,
    wait: Duration,
    first_only: bool,
) -> HashMap<u64, Vec<SocketAddr>> {
    let mut found = HashMap::new();
    if ids.is_empty() {
        return found;
    }
    let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await else {
        return found;
    };
    let _ = sock.set_broadcast(true);
    let queries: Vec<Vec<u8>> = ids
        .chunks(MAX_IDS)
        .map(|c| discovery::encode(&Discovery::Query { ids: c.to_vec() }))
        .collect();
    let targets = targets(port);
    let mut deadline = Instant::now() + wait;
    let mut next_send = Instant::now();
    let mut buf = [0u8; 1500];
    while Instant::now() < deadline {
        if Instant::now() >= next_send {
            for q in &queries {
                for t in &targets {
                    let _ = sock.send_to(q, t).await;
                }
            }
            next_send = Instant::now() + RESEND;
        }
        let until = next_send.min(deadline);
        let Ok(Ok((n, from))) =
            tokio::time::timeout_at(until.into(), sock.recv_from(&mut buf)).await
        else {
            continue;
        };
        if let Some(Discovery::Here { id, port }) = discovery::decode(&buf[..n])
            && ids.contains(&id)
        {
            let addrs: &mut Vec<SocketAddr> = found.entry(id).or_default();
            let addr = SocketAddr::new(from.ip(), port);
            if !addrs.contains(&addr) {
                addrs.push(addr);
            }
            if first_only || found.len() == ids.len() {
                deadline = deadline.min(Instant::now() + GRACE);
            }
        }
    }
    for addrs in found.values_mut() {
        addrs.sort_by_key(|a| !a.ip().is_loopback());
    }
    found
}

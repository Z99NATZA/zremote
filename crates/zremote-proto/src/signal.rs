//! Rendezvous server protocol (internet connections by ID). See `docs/server.md`.
//!
//! - Signaling: QUIC stream to the server, framed like control messages ([`ToServer`],
//!   [`FromServer`]).
//! - Rendezvous / relay: small UDP packets starting with [`UDP_MAGIC`]. QUIC packets always
//!   have the 0x40 bit set in their first byte, so the server can tell them apart: anything
//!   without the magic is relay traffic.
//!
//! The server never sees session content: peers run their own TLS + PIN PAKE end to end.

use serde::{Deserialize, Serialize};

/// First bytes of every rendezvous UDP packet (first byte 0x00 is never valid QUIC).
/// The last byte is the rendezvous version: 2 added local addresses to `Punch` / `Peer`.
pub const UDP_MAGIC: [u8; 4] = *b"\x00ZR2";

pub const DEFAULT_SIGNAL_PORT: u16 = 21116;
pub const DEFAULT_RELAY_PORT: u16 = 21117;

/// One connection attempt, chosen by the client.
pub type SessionId = [u8; 16];

/// IPv4 or IPv6 address without depending on serde's std support.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Addr {
    /// IPv6, or IPv4-mapped IPv6.
    pub ip: [u8; 16],
    pub port: u16,
}

impl From<std::net::SocketAddr> for Addr {
    fn from(a: std::net::SocketAddr) -> Self {
        let ip = match a.ip() {
            std::net::IpAddr::V4(v4) => v4.to_ipv6_mapped(),
            std::net::IpAddr::V6(v6) => v6,
        };
        Self {
            ip: ip.octets(),
            port: a.port(),
        }
    }
}

impl From<Addr> for std::net::SocketAddr {
    fn from(a: Addr) -> Self {
        let v6 = std::net::Ipv6Addr::from(a.ip);
        let ip = match v6.to_ipv4_mapped() {
            Some(v4) => std::net::IpAddr::V4(v4),
            None => std::net::IpAddr::V6(v6),
        };
        std::net::SocketAddr::new(ip, a.port)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Client,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToServer {
    /// Host: claim `id`. `secret` proves it is the same host as last time.
    Register { id: u64, secret: [u8; 32] },
    /// Client: please introduce me to host `id`.
    Connect { id: u64, session: SessionId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FromServer {
    Registered {
        id: u64,
    },
    /// Another host owns this ID: pick a new one.
    IdTaken,
    /// To a host: a client wants to connect using this session.
    Incoming {
        session: SessionId,
    },
    /// To a client: the host was told; start rendezvous now.
    Introduced,
    /// To a client: no such ID, or the host is offline.
    Offline,
    /// To a client: too many requests from your address.
    SlowDown {
        retry_after_s: u32,
    },
}

/// UDP rendezvous packets (after [`UDP_MAGIC`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Udp {
    /// "This socket belongs to `role` of `session`" — the server notes the public address.
    /// `local` = this socket's address on its own network (e.g. the Wi-Fi IP).
    Punch {
        session: SessionId,
        role: Role,
        local: Option<Addr>,
    },
    /// Server → peer: the other side's public address, and its local address when both
    /// sides share a public IP (same network: connect over the LAN, not out and back).
    Peer { addr: Addr, local: Option<Addr> },
    /// Peer → peer through the NAT hole (ignored by QUIC).
    Probe,
    /// Ask the server to forward packets between the two peers of `session`.
    RelayBind { session: SessionId, role: Role },
    /// Server → peer: both sides are bound; send QUIC packets to the server now.
    RelayReady,
    /// Server → peer: your RelayBind arrived (the other side may not be bound yet).
    RelayBound,
}

/// Encode a rendezvous UDP packet.
pub fn encode_udp(msg: &Udp) -> Vec<u8> {
    let mut out = UDP_MAGIC.to_vec();
    out.extend(postcard::to_allocvec(msg).unwrap_or_default());
    out
}

/// `None` for anything that is not ours (e.g. relayed QUIC packets).
pub fn decode_udp(packet: &[u8]) -> Option<Udp> {
    let body = packet.strip_prefix(&UDP_MAGIC)?;
    postcard::from_bytes(body).ok()
}

/// IDs are shown as `123 456 789`; accept any spacing when typed.
pub fn parse_id(text: &str) -> Option<u64> {
    let digits: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    (digits.len() == 9 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

pub fn format_id(id: u64) -> String {
    let s = format!("{id:09}");
    format!("{} {} {}", &s[0..3], &s[3..6], &s[6..9])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_roundtrip_and_quic_is_not_ours() {
        let m = Udp::Punch {
            session: [7; 16],
            role: Role::Host,
            local: Some(
                "192.168.1.5:4000"
                    .parse::<std::net::SocketAddr>()
                    .unwrap()
                    .into(),
            ),
        };
        assert_eq!(decode_udp(&encode_udp(&m)), Some(m));
        // A QUIC long-header Initial packet: first byte 0b11xx_xxxx.
        assert_eq!(decode_udp(&[0xC3, 0, 0, 0, 1]), None);
    }

    #[test]
    fn addr_roundtrip_v4_and_v6() {
        for a in ["203.0.113.5:4000", "[2001:db8::1]:5000"] {
            let sa: std::net::SocketAddr = a.parse().unwrap();
            assert_eq!(std::net::SocketAddr::from(Addr::from(sa)), sa);
        }
    }

    #[test]
    fn ids() {
        assert_eq!(parse_id("123 456 789"), Some(123_456_789));
        assert_eq!(parse_id("123-456-789"), Some(123_456_789));
        assert_eq!(parse_id("12345678"), None);
        assert_eq!(parse_id("192.168.1.2"), None);
        assert_eq!(format_id(1_002_003), "001 002 003");
    }
}

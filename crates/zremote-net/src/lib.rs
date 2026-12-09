//! QUIC transport, authentication and session channels. See `docs/protocol.md`.
//!
//! One QUIC connection per session, with separate streams so video can never delay input:
//! - Control: bidirectional stream opened by the client (Hello, auth, Ping/Pong, ...).
//! - Input: unidirectional client → host, opened after auth.
//! - Video: unidirectional host → client, opened after auth.

mod auth;
mod cc;
pub mod device;
pub mod discovery;
mod endpoint;
mod framed;
mod limiter;
pub mod rendezvous;
mod tls;

pub use auth::{Authenticated, ClientAuth, Me, client_handshake, host_handshake};
pub use device::{Identity, NoTrust, Trust};
pub use endpoint::{client_endpoint, connect, server_endpoint};
pub use framed::{FramedRecv, FramedSend, VideoRecv, VideoSend};
pub use limiter::AuthLimiter;
pub use quinn::{Connection, Endpoint};
use zremote_proto::message::AuthError;

/// QUIC ALPN, includes the protocol version so mismatched peers fail at the handshake.
pub const ALPN: &[u8] = b"zremote/2";

const _: () = assert!(
    zremote_proto::PROTOCOL_VERSION == 2,
    "update ALPN with the version"
);

/// Stream priorities (higher is sent first).
pub mod priority {
    pub const INPUT: i32 = 2;
    pub const CONTROL: i32 = 1;
    pub const VIDEO: i32 = 0;
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("connect: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("connection: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("write: {0}")]
    Write(#[from] quinn::WriteError),
    #[error("read: {0}")]
    Read(#[from] quinn::ReadExactError),
    #[error("stream closed")]
    Closed,
    #[error("wire: {0}")]
    Wire(#[from] zremote_proto::WireError),
    #[error("tls: {0}")]
    Tls(#[from] rustls::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("authentication failed: {0:?}")]
    Auth(AuthError),
    /// The host proved it does not know the PIN, or someone is in the middle.
    #[error("host failed to prove the PIN — possible man-in-the-middle")]
    HostNotAuthentic,
    /// Reached a zremote host, but not the device we asked for (other ID or other key).
    #[error("this address belongs to another device")]
    WrongDevice,
    #[error("protocol: {0}")]
    Protocol(String),
}

/// A short random PIN for the host to show on screen (6 digits).
pub fn generate_pin() -> String {
    let n = getrandom::u32().unwrap_or_else(|_| {
        // Extremely unlikely; still never fall back to a fixed PIN.
        zremote_proto::clock::wall_us() as u32 ^ std::process::id().rotate_left(13)
    });
    format!("{:06}", n % 1_000_000)
}

/// Name shown to the other side (hostname if we can find it).
pub fn local_name() -> String {
    ["HOSTNAME", "COMPUTERNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "zremote".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn pin_is_six_digits() {
        for _ in 0..100 {
            let p = super::generate_pin();
            assert_eq!(p.len(), 6);
            assert!(p.bytes().all(|b| b.is_ascii_digit()));
        }
    }
}

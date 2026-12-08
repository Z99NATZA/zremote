//! QUIC transport (Phase 1).
//!
//! One QUIC connection per session, with separate channels so video can never delay input:
//! see [`Channel`] and `docs/protocol.md`.

/// QUIC ALPN, includes the protocol version so mismatched peers fail at the handshake.
pub const ALPN: &[u8] = b"zremote/1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Reliable, ordered: Hello, auth, Ping/Pong, RequestKeyframe.
    Control,
    /// Reliable, ordered, highest priority: mouse/keyboard.
    Input,
    /// Lossy-tolerant: encoded frames; a lost frame triggers RequestKeyframe instead of a resend.
    Video,
}

const _: () = assert!(
    zremote_proto::PROTOCOL_VERSION == 1,
    "update ALPN with the version"
);

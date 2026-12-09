//! Control-channel messages (everything except video and input).

use serde::{Deserialize, Serialize};

use crate::media::Codec;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    /// First message from each side.
    Hello {
        version: u16,
        peer_name: String,
        device: DeviceInfo,
        /// Client: how it wants to authenticate (the host echoes it).
        auth: AuthMode,
    },
    /// Opaque step of the password-authenticated key exchange; see `docs/protocol.md`.
    AuthStep(Vec<u8>),
    AuthResult(Result<(), AuthError>),
    /// Host → client after auth: what the video stream will look like.
    SessionStart {
        width: u32,
        height: u32,
        codec: Codec,
    },
    /// Client → host: decoding broke or a frame was lost, send a keyframe now.
    RequestKeyframe,
    /// Client → host: every video frame up to `seq` has arrived. The host keeps only a few
    /// frames unacknowledged, so a slow network lowers the frame rate instead of building a
    /// queue (latency stays bounded).
    FrameAck {
        seq: u64,
    },
    /// Client → host, to measure RTT and the host clock offset.
    Ping {
        client_us: u64,
    },
    Pong {
        client_us: u64,
        host_us: u64,
    },
    Bye(ByeReason),
}

/// Who a peer is: its permanent ID and device key (Ed25519 public key).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: u64,
    pub key: [u8; 32],
    /// Port its host side listens on (to connect back).
    pub port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMode {
    /// First contact: SPAKE2 with the host's PIN.
    Pin,
    /// A remembered device: both sides sign with their device keys.
    Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthError {
    WrongPassword,
    /// Key auth from a device this host does not (or no longer) trust: use the PIN.
    NotTrusted,
    /// Too many failed attempts; retry after this many seconds.
    RateLimited {
        retry_after_s: u32,
    },
    VersionMismatch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ByeReason {
    UserClosed,
    HostStopped,
    Error,
}

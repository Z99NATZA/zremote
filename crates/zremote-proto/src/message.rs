//! Control-channel messages (everything except video and input).

use serde::{Deserialize, Serialize};

use crate::media::Codec;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    /// First message from each side.
    Hello {
        version: u16,
        peer_name: String,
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
    /// Host → client: whether keyboard / mouse input reaches the host's desktop. Sent once
    /// input is set up, and again on every change.
    InputStatus(InputStatus),
    /// Client → host: the frame rate the controller wants. Sent right after auth; the host
    /// clamps it to `1..=MAX_FPS` and keeps its own setting until this arrives.
    SetFps(u32),
}

/// What happens to the client's keyboard / mouse input on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputStatus {
    pub desktop: DesktopInput,
    /// The host user's switches: input of a switched-off kind is dropped.
    pub keyboard: bool,
    pub mouse: bool,
}

impl Default for InputStatus {
    fn default() -> Self {
        Self {
            desktop: DesktopInput::Starting,
            keyboard: true,
            mouse: true,
        }
    }
}

/// Whether the host's desktop lets this program inject input at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopInput {
    /// Being set up (e.g. the host's permission dialog is open).
    Starting,
    Ready,
    /// The desktop shares the screen only (Wayland: "Allow remote interaction" was off).
    NotGranted,
    /// Input could not be started on the host.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthError {
    WrongPassword,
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

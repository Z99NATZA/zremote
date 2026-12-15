//! Wire protocol and shared types for zremote.
//!
//! Rules (see `docs/protocol.md`):
//! - No OS-specific code in this crate.
//! - Keys travel as physical positions ([`KeyCode`] = USB HID usage), never as characters.
//! - Mouse positions travel as [`NormPos`] (fraction of the screen), never as pixels.
//! - Timestamps are microseconds of the host's monotonic clock.

pub mod clock;
pub mod input;
pub mod keys;
pub mod media;
pub mod message;
pub mod signal;
pub mod slot;
pub mod wire;

pub use input::{InputEvent, MouseButton, NormPos, WHEEL_DELTA};
pub use keys::KeyCode;
pub use media::{Codec, PixelFormat, RawFrame, VideoHeader};
pub use message::{ByeReason, Control, DesktopInput, InputStatus};
pub use wire::WireError;

/// Bumped on any incompatible change to the wire format.
pub const PROTOCOL_VERSION: u16 = 3;

/// Highest frame rate a controller can ask for (`Control::SetFps`).
pub const MAX_FPS: u32 = 60;

/// Default port for direct (LAN) connections.
pub const DEFAULT_PORT: u16 = 21118;

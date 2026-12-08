//! Controlled side (Phase 1).
//!
//! Pipeline, one thread per stage, each handing over only the latest item (no queues):
//! `capture → color convert → encode → send` and `receive → Held filter → inject`.
//!
//! Must not depend on `zremote-client`.

pub use zremote_capture as capture;
pub use zremote_codec as codec;
pub use zremote_input as input;

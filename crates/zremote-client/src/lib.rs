//! Controlling side (Phase 1). Knows nothing about the UI toolkit, so a future iOS app can
//! reuse it as-is.
//!
//! Must not depend on `zremote-host`, `zremote-capture` or `zremote-input`.

pub use zremote_codec as codec;

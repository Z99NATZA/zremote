//! Screen capture behind one trait. Each OS backend lives in its own module.

use std::time::Duration;

use zremote_proto::RawFrame;

#[cfg(windows)]
mod dxgi;
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub mod wayland;
#[cfg(target_os = "linux")]
mod x11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Windows DXGI Desktop Duplication.
    Dxgi,
    X11,
    /// xdg-desktop-portal ScreenCast + PipeWire.
    Wayland,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("capture backend {0:?} is not implemented yet")]
    Unsupported(Backend),
    #[error("no display found (no DISPLAY / WAYLAND_DISPLAY)")]
    NoDisplay,
    /// Resolution changed, display lost, etc. Re-open the capturer.
    #[error("capture lost: {0}")]
    Lost(String),
    #[error("user denied screen capture permission")]
    PermissionDenied,
    #[error("{0}")]
    Other(String),
}

pub trait Capturer: Send {
    fn backend(&self) -> Backend;

    /// Current screen size in pixels.
    fn size(&self) -> (u32, u32);

    /// Wait up to `timeout` for the screen to change.
    /// `Ok(None)` means nothing changed: send nothing (static screen ≈ 0 bandwidth).
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<RawFrame>, CaptureError>;

    /// Give a frame's buffer back so the next capture can reuse it (buffer pool).
    fn recycle(&mut self, _frame: RawFrame) {}
}

/// Which backend fits the current session.
pub fn detect() -> Result<Backend, CaptureError> {
    #[cfg(windows)]
    {
        Ok(Backend::Dxgi)
    }
    #[cfg(not(windows))]
    {
        let var = |k| std::env::var(k).ok().filter(|v: &String| !v.is_empty());
        detect_unix(
            var("XDG_SESSION_TYPE").as_deref(),
            var("WAYLAND_DISPLAY").is_some(),
            var("DISPLAY").is_some(),
        )
    }
}

/// Wayland wins when present: on a Wayland session `DISPLAY` only reaches XWayland,
/// which cannot see native Wayland windows.
#[cfg_attr(windows, allow(dead_code))]
fn detect_unix(
    session_type: Option<&str>,
    wayland_display: bool,
    x_display: bool,
) -> Result<Backend, CaptureError> {
    match session_type {
        Some("wayland") => return Ok(Backend::Wayland),
        Some("x11") => return Ok(Backend::X11),
        _ => {}
    }
    if wayland_display {
        Ok(Backend::Wayland)
    } else if x_display {
        Ok(Backend::X11)
    } else {
        Err(CaptureError::NoDisplay)
    }
}

pub fn open(backend: Backend) -> Result<Box<dyn Capturer>, CaptureError> {
    match backend {
        #[cfg(windows)]
        Backend::Dxgi => dxgi::open(),
        #[cfg(target_os = "linux")]
        Backend::X11 => x11::open(),
        #[cfg(target_os = "linux")]
        Backend::Wayland => wayland::open(),
        other => Err(CaptureError::Unsupported(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_prefers_session_type() {
        assert_eq!(detect_unix(Some("x11"), true, true).unwrap(), Backend::X11);
        assert_eq!(
            detect_unix(Some("wayland"), false, true).unwrap(),
            Backend::Wayland
        );
    }

    #[test]
    fn detect_falls_back_to_display_vars() {
        // Xvfb in tests: no session type, only DISPLAY.
        assert_eq!(detect_unix(None, false, true).unwrap(), Backend::X11);
        assert_eq!(
            detect_unix(Some("tty"), true, true).unwrap(),
            Backend::Wayland
        );
        assert!(matches!(
            detect_unix(None, false, false),
            Err(CaptureError::NoDisplay)
        ));
    }
}

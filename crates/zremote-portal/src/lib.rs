//! Wayland: one xdg-desktop-portal *RemoteDesktop + ScreenCast* session, shared by capture and
//! input.
//!
//! - The first [`shared()`] call starts the session: the desktop asks the user once
//!   ("Allow remote control?"). We keep the portal's restore token on disk, so later sessions
//!   start without asking again (until the user revokes it).
//! - Capture reads the PipeWire node; input goes through `Notify*` calls on the same session.
//! - Both hold an `Arc<Portal>`; the session closes when the last one is dropped.
//!
//! The portal is async (zbus); it runs on its own single-worker tokio runtime and the blocking
//! API here hands work to it, so callers can be plain threads.

#![cfg(target_os = "linux")]

use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use ashpd::desktop::PersistMode;
use ashpd::desktop::Session;
use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};

#[derive(Debug, thiserror::Error)]
pub enum PortalError {
    #[error("the user did not allow remote control")]
    Denied,
    #[error("no screen was shared")]
    NoStream,
    #[error("portal: {0}")]
    Portal(String),
}

impl From<ashpd::Error> for PortalError {
    fn from(e: ashpd::Error) -> Self {
        match e {
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => Self::Denied,
            other => Self::Portal(other.to_string()),
        }
    }
}

/// The shared screen stream.
#[derive(Clone, Copy, Debug)]
pub struct StreamInfo {
    pub node_id: u32,
    /// Logical size (input coordinates are in this space).
    pub width: u32,
    pub height: u32,
}

pub struct Portal {
    /// Option only so Drop can shut it down without blocking (it may run in async context).
    rt: Option<tokio::runtime::Runtime>,
    rd: RemoteDesktop,
    sc: Screencast,
    session: Session<RemoteDesktop>,
    pub stream: StreamInfo,
    /// The user allowed keyboard and mouse control (not just viewing the screen).
    pub input: bool,
}

struct Opened {
    rd: RemoteDesktop,
    sc: Screencast,
    session: Session<RemoteDesktop>,
    stream: StreamInfo,
    input: bool,
    token: Option<String>,
}

static SHARED: Mutex<Weak<Portal>> = Mutex::new(Weak::new());

/// The running session, or start one (may show the permission dialog and block until answered).
pub fn shared() -> Result<Arc<Portal>, PortalError> {
    let mut slot = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = slot.upgrade() {
        return Ok(p);
    }
    let p = Arc::new(Portal::start()?);
    *slot = Arc::downgrade(&p);
    Ok(p)
}

fn token_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("zremote").join("portal-restore-token"))
}

impl Portal {
    fn start() -> Result<Self, PortalError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("zremote-portal")
            .enable_all()
            .build()
            .map_err(|e| PortalError::Portal(e.to_string()))?;
        let token = token_path().and_then(|p| std::fs::read_to_string(p).ok());
        let had_token = token.is_some();
        let mut started = Self::open_session(&rt, token)?;
        if had_token && !started.input {
            // A remembered grant without keyboard / mouse (e.g. "Allow remote interaction"
            // was off once): it would stay view-only forever. Forget it and ask again.
            tracing::warn!("saved portal permission has no keyboard / mouse access, asking again");
            if let Some(path) = token_path() {
                let _ = std::fs::remove_file(path);
            }
            let old = started.session;
            let _ = run(
                &rt,
                async move { old.close().await.map_err(PortalError::from) },
            );
            started = Self::open_session(&rt, None)?;
        }
        let Opened {
            rd,
            sc,
            session,
            stream,
            input,
            token: new_token,
        } = started;
        if !input {
            tracing::warn!(
                "the desktop did not allow remote control of keyboard / mouse: view only \
                 (turn on \"Allow remote interaction\" in the sharing dialog)"
            );
        }

        // Only remember a grant that includes input, so a view-only answer is asked again.
        if let (Some(path), Some(t), true) = (token_path(), new_token, input) {
            let _ = std::fs::create_dir_all(path.parent().expect("has parent"));
            if let Err(e) = std::fs::write(&path, t) {
                tracing::warn!("cannot save portal restore token: {e}");
            }
        }
        tracing::info!(?stream, input, "portal session started");
        Ok(Self {
            rt: Some(rt),
            rd,
            sc,
            session,
            stream,
            input,
        })
    }

    /// One RemoteDesktop + ScreenCast session; may show the permission dialog.
    fn open_session(
        rt: &tokio::runtime::Runtime,
        token: Option<String>,
    ) -> Result<Opened, PortalError> {
        run(rt, async move {
            let rd = RemoteDesktop::new().await?;
            let sc = Screencast::new().await?;
            let session = rd.create_session(Default::default()).await?;
            rd.select_devices(
                &session,
                SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref()),
            )
            .await?
            .response()?;
            // The client draws its own pointer, so leave it out of the video.
            sc.select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::HIDDEN)
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false),
            )
            .await?
            .response()?;
            let started = rd
                .start(&session, None, Default::default())
                .await?
                .response()?;
            let s = started.streams().first().ok_or(PortalError::NoStream)?;
            let (w, h) = s.size().unwrap_or((0, 0));
            let stream = StreamInfo {
                node_id: s.pipe_wire_node_id(),
                width: w as u32,
                height: h as u32,
            };
            let granted = started.devices();
            tracing::debug!(?granted, "portal devices");
            Ok(Opened {
                input: granted.contains(DeviceType::KEYBOARD | DeviceType::POINTER),
                token: started.restore_token().map(str::to_owned),
                rd,
                sc,
                session,
                stream,
            })
        })
    }

    /// A new PipeWire connection fd for this session's stream. Call again after the
    /// capturer is re-opened (e.g. resolution change): each fd is consumed by one connection.
    pub fn open_pipewire(&self) -> Result<OwnedFd, PortalError> {
        let (sc, session) = (&self.sc, &self.session);
        run(self.rt(), async move {
            sc.open_pipe_wire_remote(session, Default::default())
                .await
                .map_err(PortalError::from)
        })
    }

    /// Absolute pointer position in the stream's logical coordinates.
    pub fn pointer_to(&self, x: f64, y: f64) -> Result<(), PortalError> {
        let (rd, s, node) = (&self.rd, &self.session, self.stream.node_id);
        self.block(rd.notify_pointer_motion_absolute(s, node, x, y, Default::default()))
    }

    /// `button`: evdev code (BTN_LEFT = 0x110, ...).
    pub fn button(&self, button: i32, pressed: bool) -> Result<(), PortalError> {
        let (rd, s) = (&self.rd, &self.session);
        self.block(rd.notify_pointer_button(s, button, key_state(pressed), Default::default()))
    }

    /// Wheel notches; positive `dy` = up, positive `dx` = right.
    pub fn scroll(&self, dx: i32, dy: i32) -> Result<(), PortalError> {
        let (rd, s) = (&self.rd, &self.session);
        // Portal convention: positive steps scroll down / right.
        if dy != 0 {
            self.block(rd.notify_pointer_axis_discrete(
                s,
                Axis::Vertical,
                -dy,
                Default::default(),
            ))?;
        }
        if dx != 0 {
            self.block(rd.notify_pointer_axis_discrete(
                s,
                Axis::Horizontal,
                dx,
                Default::default(),
            ))?;
        }
        Ok(())
    }

    /// `keycode`: evdev code.
    pub fn key(&self, keycode: i32, pressed: bool) -> Result<(), PortalError> {
        let (rd, s) = (&self.rd, &self.session);
        self.block(rd.notify_keyboard_keycode(s, keycode, key_state(pressed), Default::default()))
    }

    /// Wait for a short D-Bus call on the portal runtime. Input is injected from a plain
    /// thread, where `block_on` is allowed; from async code fall back to a helper thread.
    fn block(
        &self,
        fut: impl Future<Output = Result<(), ashpd::Error>> + Send,
    ) -> Result<(), PortalError> {
        if tokio::runtime::Handle::try_current().is_err() {
            return self.rt().block_on(fut).map_err(Into::into);
        }
        run(self.rt(), async { fut.await.map_err(PortalError::from) })
    }
}

impl Portal {
    fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().expect("runtime lives until drop")
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        let session = &self.session;
        let _ = run(self.rt(), async {
            session.close().await.map_err(PortalError::from)
        });
        // Dropping a Runtime inside another runtime's async context panics; this does not.
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

fn key_state(pressed: bool) -> KeyState {
    if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

/// Run a future on the portal runtime and wait for it, from any non-async thread.
fn run<T: Send, F>(rt: &tokio::runtime::Runtime, fut: F) -> Result<T, PortalError>
where
    F: Future<Output = Result<T, PortalError>> + Send,
{
    std::thread::scope(|scope| {
        scope
            .spawn(|| rt.block_on(fut))
            .join()
            .unwrap_or_else(|_| Err(PortalError::Portal("portal thread panicked".into())))
    })
}

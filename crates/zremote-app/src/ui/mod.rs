//! Desktop UI: winit + glutin + egui_glow.
//!
//! We drive winit ourselves (not eframe) so that, during a session, raw keyboard events go to
//! the remote machine first — eframe/egui swallow Ctrl+C/X/V and never report modifier keys,
//! CapsLock or the Win key on their own.

mod gl;
mod home;
mod keys;
mod remote;
mod theme;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use egui_glow::EguiGlow;
use glow::HasContext as _;
use home::{Home, HomeAction, ThisMachine};
use remote::{Remote, RemoteAction};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};
use zremote_client::{ClientConfig, Session, SessionState, Target};
use zremote_host::{Host, HostConfig};
use zremote_net::rendezvous::{Identity, ServerAddrs};

const HOME_SIZE: winit::dpi::LogicalSize<f64> = winit::dpi::LogicalSize::new(600.0, 380.0);

#[derive(Debug)]
enum UserEvent {
    /// Something in host/client changed: redraw now.
    Wake,
    /// egui wants a repaint after this delay.
    RepaintAfter(Duration),
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// `auto_connect`: connect to this address with this PIN as soon as the window is up.
pub fn run(auto_connect: Option<(Target, String)>) -> Result<()> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = Arc::new(Mutex::new(event_loop.create_proxy()));
    let mut app = App::new(proxy);
    if let Some((target, pin)) = auto_connect {
        app.connect(target, pin);
    }
    event_loop.run_app(&mut app)?;
    Ok(())
}

struct Gfx {
    // Field order = drop order: egui and GL before the window.
    egui: EguiGlow,
    gl: Arc<glow::Context>,
    win: gl::GlWindow,
}

struct App {
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
    gfx: Option<Gfx>,
    host: Host,
    pin: String,
    home: Home,
    remote: Option<Remote>,
    repaint_at: Option<Instant>,
    server: Option<ServerAddrs>,
    saved_identity: Option<Identity>,
    /// Home window size and state from before the session view took over the window;
    /// put back when the session ends. `None` while no session view is shown.
    home_window: Option<HomeWindow>,
}

#[derive(Clone, Copy)]
struct HomeWindow {
    size: winit::dpi::PhysicalSize<u32>,
    maximized: bool,
}

impl App {
    fn new(proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>) -> Self {
        let pin = zremote_net::generate_pin();
        let wake = waker(&proxy);
        let server = crate::config::server(None).unwrap_or_else(|e| {
            tracing::warn!("rendezvous server setting ignored: {e:#}");
            None
        });
        let mut cfg = HostConfig::new(pin.clone());
        // Testing: run a second app next to the real one.
        if let Some(listen) = std::env::var("ZREMOTE_LISTEN")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            cfg.listen = listen;
        }
        cfg.allow = crate::config::allow();
        let saved_identity = server.map(|_| crate::config::identity());
        cfg.rendezvous = server.zip(saved_identity.clone());
        let host = Host::start(cfg, move || wake());
        Self {
            proxy,
            gfx: None,
            host,
            pin,
            home: Home::new(),
            remote: None,
            repaint_at: None,
            server,
            saved_identity,
            home_window: None,
        }
    }

    fn connect(&mut self, target: Target, pin: String) {
        let wake = waker(&self.proxy);
        let session = Session::connect(
            ClientConfig {
                target,
                pin,
                name: zremote_net::local_name(),
                fps: Some(self.home.fps),
            },
            move || wake(),
        );
        self.remote = Some(Remote::new(session));
    }

    fn window(&self) -> Option<&Window> {
        self.gfx.as_ref().map(|g| &g.win.window)
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(gfx) = self.gfx.as_mut() else { return };

        // Leave the session view when the session ended.
        if let Some(r) = &self.remote
            && let SessionState::Closed { reason } = r.session.state()
        {
            self.home.error = reason;
            let mut r = self.remote.take().expect("checked");
            r.destroy(&mut gfx.egui.painter);
            // Only the session view resizes the window: a connect that never got there
            // (wrong PIN, offline, ...) leaves the user's window as it is.
            if let Some(home) = self.home_window.take() {
                gfx.win.window.set_maximized(home.maximized);
                if !home.maximized {
                    let _ = gfx.win.window.request_inner_size(home.size);
                }
            }
        }

        let peer = match self.remote.as_ref().map(|r| r.session.state()) {
            Some(SessionState::Connected { peer_name }) => Some(peer_name),
            _ => None,
        };
        if let (Some(r), Some(_)) = (self.remote.as_mut(), &peer) {
            r.upload(&gfx.gl, &mut gfx.egui.painter);
            if !r.maximized {
                r.maximized = true;
                let window = &gfx.win.window;
                self.home_window = Some(HomeWindow {
                    size: window.inner_size(),
                    maximized: window.is_maximized(),
                });
                window.set_maximized(true);
            }
        }

        let host_state = self.host.state();
        let my_id = self.host.id();
        // The server may hand us a new ID (old one taken): keep what it registered.
        if let Some(identity) = self.host.identity()
            && self.saved_identity.as_ref() != Some(&identity)
        {
            let _ = crate::config::save_identity(&identity);
            self.saved_identity = Some(identity);
        }
        let server = self.server;
        let connecting = self.remote.is_some() && peer.is_none();
        let me = ThisMachine {
            host: &host_state,
            id: my_id,
            pin: &self.pin,
            input: self.host.input_status(),
        };
        let mut home_action = None;
        let mut remote_action = None;
        gfx.egui
            .run(&gfx.win.window, |ui| match (&mut self.remote, &peer) {
                (Some(r), Some(name)) => remote_action = r.ui(ui, name),
                _ => {
                    home_action = self.home.ui(ui, &me, server, connecting);
                }
            });

        // SAFETY: GL context is current on this thread.
        unsafe {
            let c = if peer.is_some() {
                [0.0, 0.0, 0.0]
            } else {
                [1.0, 1.0, 1.0]
            };
            gfx.gl.clear_color(c[0], c[1], c[2], 1.0);
            gfx.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        gfx.egui.paint(&gfx.win.window);
        gfx.win.swap_buffers();
        #[cfg(not(windows))]
        gfx.win.window.set_visible(true);

        match home_action {
            Some(HomeAction::Connect { target, pin }) => self.connect(target, pin),
            Some(HomeAction::KickController) => self.host.disconnect(),
            Some(HomeAction::SetAllow(a)) => {
                if self.host.set_input_allow(a) {
                    self.home.allow_note = None;
                    if let Err(e) = crate::config::save_allow(a) {
                        tracing::warn!("cannot save keyboard / mouse switches: {e:#}");
                    }
                } else {
                    self.home.allow_note = Some("อีกฝั่งกำลังใช้งานอยู่ เปิดกลับได้เมื่ออีกฝั่งหยุดขยับสักครู่".into());
                }
            }
            Some(HomeAction::SetFps(f)) => {
                if let Err(e) = crate::config::save_fps(f) {
                    tracing::warn!("cannot save fps: {e:#}");
                }
            }
            None => {}
        }
        if let Some(RemoteAction::Disconnect) = remote_action
            && let Some(r) = &self.remote
        {
            r.session.disconnect();
        }

        event_loop.set_control_flow(match self.repaint_at {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

fn waker(proxy: &Arc<Mutex<EventLoopProxy<UserEvent>>>) -> Waker {
    let proxy = proxy.clone();
    Arc::new(move || {
        if let Ok(p) = proxy.lock() {
            let _ = p.send_event(UserEvent::Wake);
        }
    })
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title("zremote")
            .with_inner_size(HOME_SIZE)
            .with_min_inner_size(winit::dpi::LogicalSize::new(480.0, 320.0))
            .with_visible(false);
        let win = match gl::GlWindow::new(event_loop, attrs) {
            Ok(w) => w,
            Err(e) => {
                tracing::error!("cannot open window: {e:#}");
                event_loop.exit();
                return;
            }
        };
        let gl = Arc::new(win.glow());
        let egui = EguiGlow::new(event_loop, gl.clone(), None, None, true);
        theme::apply(&egui.egui_ctx);
        theme::load_thai_font(&egui.egui_ctx);
        let proxy = self.proxy.clone();
        egui.egui_ctx.set_request_repaint_callback(move |info| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::RepaintAfter(info.delay));
            }
        });
        // Windows only sends paint events after the window is visible.
        #[cfg(windows)]
        win.window.set_visible(true);
        win.window.request_redraw();
        self.gfx = Some(Gfx { egui, gl, win });
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::RedrawRequested => {
                self.repaint_at = None;
                self.redraw(event_loop);
                return;
            }
            WindowEvent::Resized(size) => {
                if let Some(g) = &self.gfx {
                    g.win.resize(*size);
                }
            }
            _ => {}
        }
        let Some(gfx) = self.gfx.as_mut() else { return };
        if let Some(r) = self.remote.as_mut()
            && r.is_live()
            && r.on_window_event(&event, gfx.win.window.scale_factor())
        {
            return;
        }
        let resp = gfx.egui.on_window_event(&gfx.win.window, &event);
        if resp.repaint {
            gfx.win.window.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(w) = self.window() else { return };
        match event {
            UserEvent::Wake => w.request_redraw(),
            UserEvent::RepaintAfter(d) if d.is_zero() => w.request_redraw(),
            UserEvent::RepaintAfter(d) => {
                if let Some(t) = Instant::now().checked_add(d) {
                    self.repaint_at = Some(self.repaint_at.map_or(t, |old| old.min(t)));
                }
            }
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        if let winit::event::StartCause::ResumeTimeReached { .. } = cause
            && let Some(w) = self.window()
        {
            w.request_redraw();
        }
        if let Some(t) = self.repaint_at {
            event_loop.set_control_flow(ControlFlow::WaitUntil(t));
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(mut g) = self.gfx.take() {
            if let Some(r) = self.remote.as_mut() {
                r.destroy(&mut g.egui.painter);
            }
            g.egui.destroy();
        }
    }
}

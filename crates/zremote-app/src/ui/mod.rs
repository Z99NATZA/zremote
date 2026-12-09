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
use home::{Home, HomeAction};
use remote::{Remote, RemoteAction};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};
use zremote_client::presence::Presence;
use zremote_client::{ClientAuth, Session, SessionState, Target};
use zremote_host::{Host, HostConfig};
use zremote_net::Identity;
use zremote_net::rendezvous::ServerAddrs;

use crate::peers::{Peer, PeerStore};

const HOME_SIZE: winit::dpi::LogicalSize<f64> = winit::dpi::LogicalSize::new(620.0, 520.0);

#[derive(Debug)]
enum UserEvent {
    /// Something in host/client changed: redraw now.
    Wake,
    /// egui wants a repaint after this delay.
    RepaintAfter(Duration),
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// `auto_connect`: connect here as soon as the window is up.
pub fn run(auto_connect: Option<(Target, ClientAuth)>, peers: PeerStore) -> Result<()> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = Arc::new(Mutex::new(event_loop.create_proxy()));
    let mut app = App::new(proxy, Arc::new(peers));
    if let Some((target, auth)) = auto_connect {
        app.connect(target, auth, false);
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
    saved_identity: Identity,
    peers: Arc<PeerStore>,
    /// `peers.list()` as of `peers_version`.
    peer_list: Vec<Peer>,
    peers_version: u64,
    presence: Presence,
    /// The session being opened: target ID (if by ID), "allow back" choice, remembered yet.
    pending: Pending,
}

#[derive(Default)]
struct Pending {
    id: Option<u64>,
    allow_back: bool,
    remembered: bool,
}

impl App {
    fn new(proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>, peers: Arc<PeerStore>) -> Self {
        let pin = zremote_net::generate_pin();
        let wake = waker(&proxy);
        let server = crate::config::server(None).unwrap_or_else(|e| {
            tracing::warn!("rendezvous server setting ignored: {e:#}");
            None
        });
        let identity = crate::config::identity();
        let mut cfg = HostConfig::new(pin.clone());
        cfg.identity = identity.clone();
        cfg.server = server;
        cfg.discovery_port = Some(crate::config::discovery_port());
        cfg.trust = peers.clone();
        let host = Host::start(cfg, move || wake());
        let wake = waker(&proxy);
        let presence = Presence::start(server, crate::config::discovery_port(), move || wake());
        Self {
            proxy,
            gfx: None,
            host,
            pin,
            home: Home::new(),
            remote: None,
            repaint_at: None,
            server,
            saved_identity: identity,
            peer_list: Vec::new(),
            peers_version: u64::MAX,
            peers,
            presence,
            pending: Pending::default(),
        }
    }

    fn connect(&mut self, target: Target, auth: ClientAuth, allow_back: bool) {
        let wake = waker(&self.proxy);
        self.pending = Pending {
            id: match target {
                Target::Id { id, .. } => Some(id),
                Target::Direct(_) => None,
            },
            allow_back,
            remembered: false,
        };
        let config = crate::cli::client_config(target, auth, self.host.identity());
        let session = Session::connect(config, move || wake());
        self.remote = Some(Remote::new(session));
    }

    /// Keep the remembered-device list and the presence watcher in step with the store.
    fn refresh_peers(&mut self) {
        let v = self.peers.version();
        if v != self.peers_version {
            self.peers_version = v;
            self.peer_list = self.peers.list();
            self.presence
                .set_ids(self.peer_list.iter().map(|p| p.id).collect());
        }
    }

    fn window(&self) -> Option<&Window> {
        self.gfx.as_ref().map(|g| &g.win.window)
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        self.presence.set_paused(self.remote.is_some());
        self.refresh_peers();
        let Some(gfx) = self.gfx.as_mut() else { return };

        // Leave the session view when the session ended.
        if let Some(r) = &self.remote
            && let SessionState::Closed { reason, need_pin } = r.session.state()
        {
            self.home.error = reason;
            if need_pin && let Some(id) = self.pending.id {
                self.home.ask_pin(id);
            }
            let mut r = self.remote.take().expect("checked");
            r.destroy(&mut gfx.egui.painter);
            gfx.win.window.set_maximized(false);
            let _ = gfx.win.window.request_inner_size(HOME_SIZE);
        }

        let peer = match self.remote.as_ref().map(|r| r.session.state()) {
            Some(SessionState::Connected { peer_name }) => Some(peer_name),
            _ => None,
        };
        if let (Some(r), Some(_)) = (self.remote.as_mut(), &peer) {
            if !self.pending.remembered {
                self.pending.remembered = true;
                crate::cli::remember(&self.peers, &r.session, self.pending.allow_back);
            }
            r.upload(&gfx.gl, &mut gfx.egui.painter);
            if !r.maximized {
                r.maximized = true;
                gfx.win.window.set_maximized(true);
            }
        }

        let host_state = self.host.state();
        // The server may hand us a new ID (old one taken): keep what it registered.
        let identity = self.host.identity();
        if self.saved_identity != identity {
            let _ = crate::config::save_identity(&identity);
            self.saved_identity = identity;
        }
        let connecting = self.remote.is_some() && peer.is_none();
        let mut home_action = None;
        let mut remote_action = None;
        let presence = &self.presence;
        let view = home::View {
            host: &host_state,
            my_id: self.saved_identity.id,
            my_pin: &self.pin,
            server: self.server,
            peers: &self.peer_list,
            online: &|id| presence.is_online(id),
            connecting,
        };
        gfx.egui
            .run(&gfx.win.window, |ui| match (&mut self.remote, &peer) {
                (Some(r), Some(name)) => remote_action = r.ui(ui, name),
                _ => home_action = self.home.ui(ui, &view),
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
        gfx.win.window.set_visible(true);

        if home_action.is_some()
            && let Some(w) = self.window()
        {
            w.request_redraw();
        }
        match home_action {
            Some(HomeAction::Connect {
                target,
                auth,
                allow_back,
            }) => self.connect(target, auth, allow_back),
            Some(HomeAction::Forget(id)) => self.peers.forget(id),
            Some(HomeAction::KickController) => self.host.disconnect(),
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

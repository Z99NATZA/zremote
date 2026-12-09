//! Controlling side. Knows nothing about the UI toolkit, so a future iOS app can reuse it.
//!
//! ```text
//! ─QUIC─► [video task] ─std mpsc─► [decode thread: H.264 → RGBA] ─Latest─► UI
//! UI ─► send_input ─► [input task: coalesce mouse moves] ─QUIC─►
//! [control task]: Ping every second → RTT + host clock offset
//! ```
//!
//! Must not depend on `zremote-host`, `zremote-capture` or `zremote-input`.

pub mod marker;
pub mod presence;
mod stats;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

pub use stats::Stats;
use tokio::sync::mpsc as tmpsc;
pub use zremote_codec as codec;
pub use zremote_net::ClientAuth;
use zremote_net::rendezvous::ServerAddrs;
use zremote_net::{
    Authenticated, Connection, Endpoint, FramedSend, Identity, Me, NetError, VideoRecv,
};
use zremote_proto::message::AuthError;
use zremote_proto::slot::Latest;
use zremote_proto::{Control, DeviceInfo, InputEvent, VideoHeader, clock};

/// How long to wait for LAN answers when connecting by ID.
const LAN_WAIT: Duration = Duration::from_millis(500);
/// At most this many LAN / last-known addresses are tried before the server.
const MAX_LAN_CANDIDATES: usize = 4;
/// Handshake time limit at a LAN address (a real host answers in milliseconds).
const LAN_HANDSHAKE: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub target: Target,
    pub auth: ClientAuth,
    pub name: String,
    pub identity: Identity,
    /// Port our own host side listens on (told to the peer so it can connect back).
    pub listen_port: u16,
    /// LAN discovery port (normally [`zremote_proto::DISCOVERY_PORT`]).
    pub discovery_port: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// LAN / VPN / public IP.
    Direct(SocketAddr),
    /// By ID: LAN discovery first, then `last_addr`, then the rendezvous server (hole
    /// punching, relay fallback).
    Id {
        id: u64,
        server: Option<ServerAddrs>,
        last_addr: Option<SocketAddr>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Connected {
        peer_name: String,
    },
    Closed {
        reason: Option<String>,
        /// The peer does not trust our device key: ask the user for its PIN.
        need_pin: bool,
    },
}

/// Who we are connected to, for the app's list of remembered devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub device: DeviceInfo,
    pub name: String,
    /// Where its host side listens, if we reached it directly (not through the server).
    pub direct_addr: Option<SocketAddr>,
    pub by_pin: bool,
}

/// A decoded picture ready to draw.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA, alpha = 255.
    pub rgba: Vec<u8>,
    pub header: VideoHeader,
}

struct Shared {
    state: Mutex<SessionState>,
    peer: Mutex<Option<Peer>>,
    frame: Latest<Frame>,
    /// RGBA buffers the UI is done with.
    spare: Latest<Vec<u8>>,
    stats: Stats,
    closing: AtomicBool,
    close_now: tokio::sync::Notify,
    /// A frame was dropped before decoding: skip until the next keyframe.
    skip_to_key: AtomicBool,
    /// Newest video frame consumed (decoded or skipped); acknowledged to the host. Acking
    /// after decode makes a slow decoder slow the host down too, instead of queueing.
    received_seq: std::sync::atomic::AtomicU64,
    ack_now: tokio::sync::Notify,
    want_keyframe: AtomicBool,
}

/// A running connection. Dropping it disconnects.
pub struct Session {
    shared: Arc<Shared>,
    input: tmpsc::UnboundedSender<InputEvent>,
}

impl Session {
    /// Connect in the background. `on_update` is called on every new frame and state change
    /// (e.g. to request a UI repaint); keep it cheap.
    pub fn connect(config: ClientConfig, on_update: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(SessionState::Connecting),
            peer: Mutex::new(None),
            frame: Latest::new(),
            spare: Latest::new(),
            stats: Stats::default(),
            closing: AtomicBool::new(false),
            close_now: tokio::sync::Notify::new(),
            skip_to_key: AtomicBool::new(false),
            received_seq: std::sync::atomic::AtomicU64::new(0),
            ack_now: tokio::sync::Notify::new(),
            want_keyframe: AtomicBool::new(false),
        });
        let (input_tx, input_rx) = tmpsc::unbounded_channel();
        let s = shared.clone();
        let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(on_update);
        std::thread::Builder::new()
            .name("zremote-client".into())
            .spawn(move || {
                let reason = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(run(config, s.clone(), input_rx, on_update.clone())),
                    Err(e) => Err(NetError::Io(e)),
                };
                let need_pin = matches!(reason, Err(NetError::Auth(AuthError::NotTrusted)));
                let reason = match reason {
                    Ok(()) => None,
                    Err(e) => Some(describe(&e)),
                };
                *s.state.lock().unwrap_or_else(|e| e.into_inner()) =
                    SessionState::Closed { reason, need_pin };
                on_update();
            })
            .expect("spawn client thread");
        Self {
            shared,
            input: input_tx,
        }
    }

    pub fn state(&self) -> SessionState {
        self.shared
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The authenticated peer (set once connected).
    pub fn peer(&self) -> Option<Peer> {
        self.shared
            .peer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Newest decoded frame since the last call, if any.
    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.frame.try_take()
    }

    /// Give a frame's buffer back for reuse (optional, avoids allocations).
    pub fn recycle(&self, rgba: Vec<u8>) {
        self.shared.spare.put(rgba);
    }

    pub fn send_input(&self, event: InputEvent) {
        let _ = self.input.send(event);
    }

    pub fn stats(&self) -> &Stats {
        &self.shared.stats
    }

    pub fn disconnect(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.close_now.notify_one();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn describe(e: &NetError) -> String {
    match e {
        NetError::Auth(AuthError::WrongPassword) => "PIN ไม่ถูกต้อง".into(),
        NetError::Auth(AuthError::NotTrusted) => "เครื่องนั้นยังไม่อนุญาตเครื่องนี้ ใส่ PIN".into(),
        NetError::WrongDevice => "ไม่พบเครื่องนี้".into(),
        NetError::Auth(AuthError::RateLimited { retry_after_s }) => {
            format!("ลองผิดหลายครั้ง รอ {retry_after_s} วินาที")
        }
        NetError::Auth(AuthError::VersionMismatch) => "เวอร์ชันไม่ตรงกัน".into(),
        NetError::HostNotAuthentic => "ปลายทางยืนยันตัวตนไม่ผ่าน".into(),
        NetError::Connection(c)
        | NetError::Read(quinn::ReadExactError::ReadError(quinn::ReadError::ConnectionLost(c))) => {
            match c {
                quinn::ConnectionError::ApplicationClosed(a) if a.error_code == 2u32.into() => {
                    "ปลายทางกำลังถูกใช้งานอยู่".into()
                }
                quinn::ConnectionError::TimedOut => "การเชื่อมต่อหลุด (หมดเวลา)".into(),
                other => format!("การเชื่อมต่อหลุด ({other})"),
            }
        }
        NetError::Connect(_) => "ที่อยู่ไม่ถูกต้อง".into(),
        // Our own messages are already written for the user.
        NetError::Protocol(m) => m.clone(),
        other => other.to_string(),
    }
}

async fn run(
    config: ClientConfig,
    shared: Arc<Shared>,
    mut input_rx: tmpsc::UnboundedReceiver<InputEvent>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), NetError> {
    let (endpoint, conn, auth, direct_addr) = open(&config, &shared).await?;
    *shared.peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Peer {
        device: auth.peer,
        name: auth.peer_name.clone(),
        direct_addr,
        by_pin: auth.by_pin,
    });
    let (mut ctrl_send, mut ctrl_recv) = (auth.send, auth.recv);

    match ctrl_recv.recv().await? {
        Control::SessionStart { .. } => {}
        other => {
            return Err(NetError::Protocol(format!(
                "expected SessionStart, got {other:?}"
            )));
        }
    }
    *shared.state.lock().unwrap_or_else(|e| e.into_inner()) = SessionState::Connected {
        peer_name: auth.peer_name,
    };
    on_update();

    // Decode on its own thread: every frame must be decoded in order, the UI only ever sees
    // the newest result.
    let (enc_tx, enc_rx) = mpsc::sync_channel::<(VideoHeader, Vec<u8>)>(8);
    let (used_tx, used_rx) = mpsc::channel::<Vec<u8>>();
    let decoder = {
        let shared = shared.clone();
        let on_update = on_update.clone();
        std::thread::Builder::new()
            .name("zremote-decode".into())
            .spawn(move || decode_loop(&shared, enc_rx, used_tx, &*on_update))
            .expect("spawn decode thread")
    };

    let video = async {
        let mut rx = VideoRecv::new(conn.accept_uni().await?);
        loop {
            let mut payload = used_rx.try_recv().unwrap_or_default();
            let header = rx.recv(&mut payload).await?;
            shared.stats.on_received(&header, payload.len());
            let seq = header.seq;
            // Never block here: this future shares a thread with input and control.
            match enc_tx.try_send((header, payload)) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => {
                    // Decoder is behind: drop this frame; later P-frames need a keyframe.
                    shared.skip_to_key.store(true, Ordering::SeqCst);
                    shared.want_keyframe.store(true, Ordering::SeqCst);
                    ack(&shared, seq);
                }
                Err(mpsc::TrySendError::Disconnected(_)) => return Ok::<_, NetError>(()),
            }
        }
    };

    let input = async {
        let mut tx = FramedSend::<InputEvent>::new(conn.open_uni().await?);
        let _ = tx.stream().set_priority(zremote_net::priority::INPUT);
        let mut batch = Vec::new();
        while let Some(ev) = input_rx.recv().await {
            batch.push(ev);
            while let Ok(ev) = input_rx.try_recv() {
                batch.push(ev);
            }
            coalesce_moves(&mut batch);
            tx.send_all(&batch).await?;
            batch.clear();
        }
        Ok::<_, NetError>(())
    };

    let control = async {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        let mut last_ping = 0u64;
        let mut acked = 0u64;
        loop {
            tokio::select! {
                () = shared.ack_now.notified() => {
                    let seq = shared.received_seq.load(Ordering::SeqCst);
                    if seq > acked {
                        acked = seq;
                        ctrl_send.send(&Control::FrameAck { seq }).await?;
                    }
                }
                () = shared.close_now.notified() => {
                    let _ = ctrl_send.send(&Control::Bye(zremote_proto::ByeReason::UserClosed)).await;
                    return Ok::<_, NetError>(());
                }
                _ = tick.tick() => {
                    if shared.closing.load(Ordering::SeqCst) {
                        let _ = ctrl_send.send(&Control::Bye(zremote_proto::ByeReason::UserClosed)).await;
                        return Ok::<_, NetError>(());
                    }
                    if shared.want_keyframe.swap(false, Ordering::SeqCst) {
                        ctrl_send.send(&Control::RequestKeyframe).await?;
                    }
                    let now = clock::now_us();
                    if now.saturating_sub(last_ping) >= 1_000_000 {
                        last_ping = now;
                        ctrl_send.send(&Control::Ping { client_us: now }).await?;
                    }
                }
                msg = ctrl_recv.recv() => match msg? {
                    Control::Pong { client_us, host_us } => {
                        shared.stats.on_pong(client_us, host_us, clock::now_us());
                    }
                    Control::Bye(_) => return Ok(()),
                    _ => {}
                }
            }
        }
    };

    let result = tokio::select! {
        r = video => r,
        r = input => r,
        r = control => r,
    };
    conn.close(0u32.into(), b"bye");
    // The video future only borrowed the sender: drop it so the decoder's recv() ends.
    drop(enc_tx);
    let _ = decoder.join();
    endpoint.wait_idle().await;
    match result {
        Err(NetError::Closed) => Ok(()),
        Err(NetError::Connection(quinn::ConnectionError::ApplicationClosed(_))) => Ok(()),
        r => r,
    }
}

/// Tell the control task to acknowledge everything up to `seq`.
fn ack(shared: &Shared, seq: u64) {
    shared.received_seq.fetch_max(seq, Ordering::SeqCst);
    shared.ack_now.notify_one();
}

/// Only the last of consecutive mouse moves matters.
type Opened = (Endpoint, Connection, Authenticated, Option<SocketAddr>);

/// Reach the target and authenticate. Returns the peer's host address if reached directly.
async fn open(config: &ClientConfig, shared: &Shared) -> Result<Opened, NetError> {
    let me = Me {
        name: &config.name,
        identity: &config.identity,
        port: config.listen_port,
    };
    match config.target {
        Target::Direct(addr) => {
            let (ep, conn) = connect_direct(addr, Duration::from_secs(10)).await?;
            let auth = zremote_net::client_handshake(&conn, me, &config.auth, None).await?;
            let back = SocketAddr::new(addr.ip(), auth.peer.port);
            Ok((ep, conn, auth, Some(back)))
        }
        Target::Id {
            id,
            server,
            last_addr,
        } => {
            let found =
                zremote_net::discovery::find(&[id], config.discovery_port, LAN_WAIT, true).await;
            let mut candidates: Vec<SocketAddr> = found.get(&id).cloned().unwrap_or_default();
            candidates.extend(last_addr.filter(|a| !candidates.contains(a)));
            // LAN answers are unauthenticated: anyone can answer for any ID. Any failure at
            // one of these addresses just moves on, so a fake answer cannot block the server
            // path; and only a few are tried, each briefly.
            candidates.truncate(MAX_LAN_CANDIDATES);
            // A device that answered and refused (or failed auth) explains more than a
            // network error at another address.
            let mut refusal = None;
            for addr in candidates {
                match try_candidate(addr, me, &config.auth, id).await {
                    Ok((ep, conn, auth)) => return Ok((ep, conn, auth, Some(addr))),
                    Err(e) => {
                        tracing::debug!(%addr, "not usable: {e}");
                        if refusal.is_none()
                            && matches!(e, NetError::Auth(_) | NetError::HostNotAuthentic)
                        {
                            refusal = Some(e);
                        }
                    }
                }
            }
            let Some(server) = server else {
                return Err(refusal.unwrap_or_else(|| {
                    NetError::Protocol(
                        "ไม่พบเครื่องนี้ในวง LAN และยังไม่ได้ตั้งค่า server สำหรับต่อผ่าน internet".into(),
                    )
                }));
            };
            let try_direct = std::env::var_os("ZREMOTE_FORCE_RELAY").is_none();
            let (ep, conn, relayed) =
                zremote_net::rendezvous::client_connect(server, id, try_direct).await?;
            shared.stats.set_relayed(relayed);
            let auth = zremote_net::client_handshake(&conn, me, &config.auth, Some(id)).await?;
            Ok((ep, conn, auth, None))
        }
    }
}

/// Connect + authenticate at one LAN / last-known address, with short timeouts.
async fn try_candidate(
    addr: SocketAddr,
    me: Me<'_>,
    auth: &ClientAuth,
    id: u64,
) -> Result<(Endpoint, Connection, Authenticated), NetError> {
    let (ep, conn) = connect_direct(addr, Duration::from_secs(2)).await?;
    let result = tokio::time::timeout(
        LAN_HANDSHAKE,
        zremote_net::client_handshake(&conn, me, auth, Some(id)),
    )
    .await
    .unwrap_or_else(|_| Err(NetError::Protocol("handshake timed out".into())));
    match result {
        Ok(a) => Ok((ep, conn, a)),
        Err(e) => {
            conn.close(0u32.into(), b"not this one");
            Err(e)
        }
    }
}

async fn connect_direct(
    addr: SocketAddr,
    wait: Duration,
) -> Result<(Endpoint, Connection), NetError> {
    let endpoint = zremote_net::client_endpoint()?;
    let conn = tokio::time::timeout(wait, zremote_net::connect(&endpoint, addr))
        .await
        .map_err(|_| NetError::Protocol("เชื่อมต่อไม่ได้ (หมดเวลา)".into()))??;
    Ok((endpoint, conn))
}

fn coalesce_moves(batch: &mut Vec<InputEvent>) {
    let mut out: Vec<InputEvent> = Vec::with_capacity(batch.len());
    for ev in batch.drain(..) {
        if let (InputEvent::MouseMove(_), Some(InputEvent::MouseMove(_))) = (ev, out.last()) {
            *out.last_mut().expect("checked") = ev;
        } else {
            out.push(ev);
        }
    }
    *batch = out;
}

fn decode_loop(
    shared: &Shared,
    rx: mpsc::Receiver<(VideoHeader, Vec<u8>)>,
    used: mpsc::Sender<Vec<u8>>,
    on_update: &(dyn Fn() + Send + Sync),
) {
    let mut decoder = match codec::open_decoder() {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("decoder: {e}");
            return;
        }
    };
    let mut yuv = codec::YuvFrame::default();
    let mut waiting_for_key = false;
    while let Ok((header, data)) = rx.recv() {
        let seq = header.seq;
        decode_one(
            shared,
            &mut *decoder,
            &mut yuv,
            &mut waiting_for_key,
            header,
            &data,
        );
        let _ = used.send(data);
        // Ack after decoding, so a slow decoder slows the host instead of queueing frames.
        ack(shared, seq);
        on_update();
    }
}

fn decode_one(
    shared: &Shared,
    decoder: &mut dyn codec::VideoDecoder,
    yuv: &mut codec::YuvFrame,
    waiting_for_key: &mut bool,
    header: VideoHeader,
    data: &[u8],
) {
    if header.keyframe {
        shared.skip_to_key.store(false, Ordering::SeqCst);
    }
    if (*waiting_for_key || shared.skip_to_key.load(Ordering::SeqCst)) && !header.keyframe {
        return;
    }
    match decoder.decode(data, yuv) {
        Ok(true) => *waiting_for_key = false,
        Ok(false) => return,
        Err(e) => {
            tracing::warn!("decode error, requesting keyframe: {e}");
            *waiting_for_key = true;
            shared.want_keyframe.store(true, Ordering::SeqCst);
            return;
        }
    }
    let mut rgba = shared.spare.try_take().unwrap_or_default();
    if codec::color::i420_to_rgba(yuv, &mut rgba).is_err() {
        return;
    }
    shared.stats.on_decoded(&header);
    let frame = Frame {
        width: yuv.width,
        height: yuv.height,
        rgba,
        header,
    };
    if let Some(old) = shared.frame.put(frame) {
        shared.spare.put(old.rgba); // UI skipped it: reuse
    }
}

#[cfg(test)]
mod tests {
    use zremote_proto::{KeyCode, NormPos};

    use super::*;

    #[test]
    fn coalesces_only_consecutive_moves() {
        let m = |x| InputEvent::MouseMove(NormPos { x, y: 0 });
        let k = InputEvent::Key {
            code: KeyCode::A,
            pressed: true,
        };
        let mut b = vec![m(1), m(2), k, m(3), m(4), m(5)];
        coalesce_moves(&mut b);
        assert_eq!(b, vec![m(2), k, m(5)]);
    }
}

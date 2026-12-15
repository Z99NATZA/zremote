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
mod stats;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

pub use stats::Stats;
use tokio::sync::mpsc as tmpsc;
pub use zremote_codec as codec;
use zremote_net::rendezvous::ServerAddrs;
use zremote_net::{FramedSend, NetError, VideoRecv};
use zremote_proto::slot::Latest;
use zremote_proto::{Control, InputEvent, VideoHeader, clock};
pub use zremote_proto::{DesktopInput, InputStatus};

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub target: Target,
    pub pin: String,
    pub name: String,
    /// Frame rate to ask the host for; `None` leaves it to the host.
    pub fps: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// LAN / VPN / public IP.
    Direct(SocketAddr),
    /// By ID through a rendezvous server (hole punching, relay fallback).
    Id { server: ServerAddrs, id: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Connecting,
    Connected { peer_name: String },
    Closed { reason: Option<String> },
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
    /// What the host does with our keyboard / mouse; `None` until it says (older hosts never do).
    input_status: Mutex<Option<InputStatus>>,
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
            input_status: Mutex::new(None),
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
                let reason = match reason {
                    Ok(()) => None,
                    Err(e) => Some(describe(&e)),
                };
                *s.state.lock().unwrap_or_else(|e| e.into_inner()) =
                    SessionState::Closed { reason };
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

    /// Whether our keyboard / mouse reach the host, as the host last reported.
    pub fn input_status(&self) -> Option<InputStatus> {
        *self
            .shared
            .input_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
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
    use zremote_proto::message::AuthError;
    match e {
        NetError::Auth(AuthError::WrongPassword) => "PIN ไม่ถูกต้อง".into(),
        NetError::Auth(AuthError::RateLimited { retry_after_s }) => {
            format!("ลองผิดหลายครั้ง รอ {retry_after_s} วินาที")
        }
        NetError::Auth(AuthError::VersionMismatch) => {
            "เวอร์ชันไม่ตรงกัน: อัปเดต zremote ทั้งสองเครื่องให้เป็นรุ่นเดียวกัน".into()
        }
        NetError::HostNotAuthentic => "ปลายทางยืนยันตัวตนไม่ผ่าน".into(),
        NetError::Connection(c)
        | NetError::Read(quinn::ReadExactError::ReadError(quinn::ReadError::ConnectionLost(c))) => {
            match c {
                quinn::ConnectionError::ApplicationClosed(a) if a.error_code == 2u32.into() => {
                    "ปลายทางกำลังถูกใช้งานอยู่".into()
                }
                quinn::ConnectionError::TimedOut => "การเชื่อมต่อหลุด (หมดเวลา)".into(),
                // TLS alert no_application_protocol: the ALPN carries the protocol version.
                quinn::ConnectionError::ConnectionClosed(close)
                    if close.error_code == quinn::TransportErrorCode::crypto(120) =>
                {
                    "เวอร์ชันไม่ตรงกัน: อัปเดต zremote ทั้งสองเครื่องให้เป็นรุ่นเดียวกัน".into()
                }
                other => format!("การเชื่อมต่อหลุด ({other})"),
            }
        }
        NetError::Connect(_) => "ที่อยู่ไม่ถูกต้อง".into(),
        other => other.to_string(),
    }
}

async fn run(
    config: ClientConfig,
    shared: Arc<Shared>,
    mut input_rx: tmpsc::UnboundedReceiver<InputEvent>,
    on_update: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), NetError> {
    let (endpoint, conn) = match config.target {
        Target::Direct(addr) => {
            let endpoint = zremote_net::client_endpoint()?;
            let conn = tokio::time::timeout(
                Duration::from_secs(10),
                zremote_net::connect(&endpoint, addr),
            )
            .await
            .map_err(|_| NetError::Protocol("เชื่อมต่อไม่ได้ (หมดเวลา)".into()))??;
            (endpoint, conn)
        }
        Target::Id { server, id } => {
            let try_direct = std::env::var_os("ZREMOTE_FORCE_RELAY").is_none();
            let (endpoint, conn, relayed) =
                zremote_net::rendezvous::client_connect(server, id, try_direct).await?;
            shared.stats.set_relayed(relayed);
            (endpoint, conn)
        }
    };
    let auth = zremote_net::client_handshake(&conn, &config.pin, &config.name).await?;
    let (mut ctrl_send, mut ctrl_recv) = (auth.send, auth.recv);
    if let Some(fps) = config.fps {
        ctrl_send.send(&Control::SetFps(fps)).await?;
    }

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
                    Control::InputStatus(st) => {
                        *shared.input_status.lock().unwrap_or_else(|e| e.into_inner()) = Some(st);
                        on_update();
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

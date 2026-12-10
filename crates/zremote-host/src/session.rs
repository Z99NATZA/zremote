//! One authenticated session: pipeline threads + network tasks.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tokio::sync::mpsc as tmpsc;
use zremote_capture::{Backend, CaptureError, Capturer};

use crate::rate::RateController;
use zremote_codec::{EncodedFrame, EncoderConfig};
use zremote_input::{Allow, Held, InputInjector};
use zremote_net::{Authenticated, Connection, FramedRecv, NetError, VideoSend};
use zremote_proto::slot::Latest;
use zremote_proto::{Codec, Control, InputEvent, RawFrame, VideoHeader, clock};

/// Frames allowed between encoder and network. Small = low latency; 2 keeps the pipe busy.
const VIDEO_QUEUE: usize = 2;
/// Unacknowledged frames allowed on the wire: enough to cover one RTT, never a backlog.
const MIN_INFLIGHT: u64 = 2;
const MAX_INFLIGHT: u64 = 8;

/// The host user's keyboard / mouse switches, shared with the UI.
pub(crate) struct AllowFlags {
    keyboard: AtomicBool,
    mouse: AtomicBool,
}

impl Default for AllowFlags {
    fn default() -> Self {
        let a = Allow::default();
        Self {
            keyboard: AtomicBool::new(a.keyboard),
            mouse: AtomicBool::new(a.mouse),
        }
    }
}

impl AllowFlags {
    pub(crate) fn get(&self) -> Allow {
        Allow {
            keyboard: self.keyboard.load(Ordering::Relaxed),
            mouse: self.mouse.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn set(&self, a: Allow) {
        self.keyboard.store(a.keyboard, Ordering::Relaxed);
        self.mouse.store(a.mouse, Ordering::Relaxed);
    }
}

struct Pipeline {
    stop: AtomicBool,
    allow: Arc<AllowFlags>,
    force_keyframe: AtomicBool,
    /// Frames handed to the network / acknowledged by the client / allowed in flight.
    sent: AtomicU64,
    acked: AtomicU64,
    inflight_limit: AtomicU64,
    rtt_ms: AtomicU64,
    /// Lowest RTT seen this session: the path without any queue.
    min_rtt_ms: AtomicU64,
    /// Current screen size, packed `w << 32 | h`, for the injector.
    size: AtomicU64,
    /// Capture → encoder (newest frame only).
    frames: Latest<RawFrame>,
    /// Encoder → capture: a used frame whose buffer the capturer can reuse.
    recycled: Latest<RawFrame>,
}

struct StopOnDrop(Arc<Pipeline>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::SeqCst);
    }
}

fn pack(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

fn unpack(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

pub async fn run(
    conn: Connection,
    auth: Authenticated,
    fps: u32,
    allow: Arc<AllowFlags>,
) -> Result<(), NetError> {
    let Authenticated {
        send: mut ctrl_send,
        recv: mut ctrl_recv,
        ..
    } = auth;

    // Open capture first: we need the screen size for SessionStart.
    let backend = zremote_capture::detect().map_err(|e| NetError::Protocol(e.to_string()))?;
    let capturer = tokio::task::spawn_blocking(move || zremote_capture::open(backend))
        .await
        .map_err(|e| NetError::Protocol(e.to_string()))?
        .map_err(|e| NetError::Protocol(format!("capture: {e}")))?;
    let (w, h) = capturer.size();
    let (ew, eh) = zremote_codec::color::even_size(w, h);
    ctrl_send
        .send(&Control::SessionStart {
            width: ew,
            height: eh,
            codec: Codec::H264,
        })
        .await?;

    let pipe = Arc::new(Pipeline {
        stop: AtomicBool::new(false),
        allow,
        force_keyframe: AtomicBool::new(false),
        sent: AtomicU64::new(0),
        acked: AtomicU64::new(0),
        inflight_limit: AtomicU64::new(MIN_INFLIGHT),
        rtt_ms: AtomicU64::new(50),
        min_rtt_ms: AtomicU64::new(conn.rtt().as_millis().max(1) as u64),
        size: AtomicU64::new(pack(w, h)),
        frames: Latest::new(),
        recycled: Latest::new(),
    });
    // However this future ends (error, kick, host stopped → dropped mid-await), the pipeline
    // threads must stop and release the screen / portal session.
    let _stop = StopOnDrop(pipe.clone());
    let (video_tx, mut video_rx) = tmpsc::channel::<EncodedFrame>(VIDEO_QUEUE);
    let (input_tx, input_rx) = mpsc::channel::<InputEvent>();

    let threads = [
        spawn("capture", {
            let p = pipe.clone();
            move || capture_loop(capturer, backend, &p, fps)
        }),
        spawn("encode", {
            let p = pipe.clone();
            move || encode_loop(&p, &video_tx, fps)
        }),
        spawn("inject", {
            let p = pipe.clone();
            move || inject_loop(backend, &p, input_rx)
        }),
    ];

    let video = async {
        let mut out = VideoSend::new(conn.open_uni().await?);
        let mut seq = 0u64;
        while let Some(f) = video_rx.recv().await {
            let (w, h) = unpack(pipe.size.load(Ordering::Relaxed));
            let (w, h) = zremote_codec::color::even_size(w, h);
            seq += 1;
            let header = VideoHeader {
                seq,
                capture_us: f.capture_us,
                encoded_us: clock::now_us(),
                width: w,
                height: h,
                keyframe: f.keyframe,
            };
            out.send(&header, &f.data).await?;
        }
        Ok::<_, NetError>(())
    };

    let input = async {
        let mut rx = FramedRecv::<InputEvent>::new(conn.accept_uni().await?);
        loop {
            let ev = rx.recv().await?;
            if input_tx.send(ev).is_err() {
                return Ok::<_, NetError>(());
            }
        }
    };

    let control = async {
        loop {
            match ctrl_recv.recv().await? {
                Control::Ping { client_us } => {
                    ctrl_send
                        .send(&Control::Pong {
                            client_us,
                            host_us: clock::now_us(),
                        })
                        .await?;
                }
                Control::RequestKeyframe => pipe.force_keyframe.store(true, Ordering::SeqCst),
                Control::FrameAck { seq } => {
                    pipe.acked.fetch_max(seq, Ordering::SeqCst);
                    // Cover one *uncongested* round trip at the target frame rate, plus slack.
                    // Using the current RTT would let a growing queue allow more frames in
                    // flight, which grows the queue further.
                    let frame_ms = 1000 / u64::from(fps.max(1));
                    let rtt_ms = conn.rtt().as_millis().max(1) as u64;
                    pipe.rtt_ms.store(rtt_ms, Ordering::Relaxed);
                    let base = pipe
                        .min_rtt_ms
                        .fetch_min(rtt_ms, Ordering::Relaxed)
                        .min(rtt_ms);
                    let limit = (base.div_ceil(frame_ms.max(1)) + MIN_INFLIGHT)
                        .clamp(MIN_INFLIGHT, MAX_INFLIGHT);
                    pipe.inflight_limit.store(limit, Ordering::Relaxed);
                }
                Control::Bye(_) => return Ok::<_, NetError>(()),
                other => tracing::debug!(?other, "ignored control message"),
            }
        }
    };

    let result = tokio::select! {
        r = video => r,
        r = input => r,
        r = control => r,
    };

    pipe.stop.store(true, Ordering::SeqCst);
    for t in threads {
        let _ = tokio::task::spawn_blocking(move || t.join()).await;
    }
    match result {
        Err(NetError::Closed) | Err(NetError::Connection(_)) => Ok(()),
        r => r,
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("zremote-{name}"))
        .spawn(f)
        .expect("spawn pipeline thread")
}

fn capture_loop(mut cap: Box<dyn Capturer>, backend: Backend, p: &Pipeline, fps: u32) {
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let mut next = Instant::now();
    while !p.stop.load(Ordering::Relaxed) {
        // Pace to `fps`: never capture faster than we could possibly send.
        let now = Instant::now();
        if now < next {
            std::thread::sleep(next - now);
        }
        next = Instant::now() + interval;

        if let Some(old) = p.recycled.try_take() {
            cap.recycle(old);
        }
        match cap.next_frame(Duration::from_millis(100)) {
            Ok(Some(frame)) => {
                if let Some(old) = p.frames.put(frame) {
                    cap.recycle(old); // encoder was busy: drop the stale frame, reuse its buffer
                }
            }
            Ok(None) => {}
            Err(CaptureError::Lost(why)) => {
                tracing::info!("capture lost ({why}), reopening");
                match reopen(backend, p) {
                    Some(c) => cap = c,
                    None => return,
                }
            }
            Err(e) => {
                tracing::error!("capture failed: {e}");
                p.stop.store(true, Ordering::SeqCst);
                return;
            }
        }
    }
}

fn reopen(backend: Backend, p: &Pipeline) -> Option<Box<dyn Capturer>> {
    for _ in 0..50 {
        if p.stop.load(Ordering::Relaxed) {
            return None;
        }
        match zremote_capture::open(backend) {
            Ok(c) => {
                let (w, h) = c.size();
                p.size.store(pack(w, h), Ordering::SeqCst);
                p.force_keyframe.store(true, Ordering::SeqCst);
                return Some(c);
            }
            Err(e) => {
                tracing::debug!("reopen capture: {e}");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    p.stop.store(true, Ordering::SeqCst);
    None
}

fn encode_loop(p: &Pipeline, tx: &tmpsc::Sender<EncodedFrame>, fps: u32) {
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let mut encoder: Option<Box<dyn zremote_codec::VideoEncoder>> = None;
    let mut rate: Option<RateController> = None;
    let mut enc_size = (0, 0);
    // After the encoder skips a frame (rate control), don't retry before the next frame slot.
    let mut retry_at: Option<Instant> = None;
    while !p.stop.load(Ordering::Relaxed) {
        // Backpressure: wait for network room *before* taking a frame, so we always
        // encode the newest screen and never drop the final state.
        let in_flight = p
            .sent
            .load(Ordering::SeqCst)
            .saturating_sub(p.acked.load(Ordering::SeqCst));
        let gate_full = in_flight >= p.inflight_limit.load(Ordering::Relaxed);
        if let Some(r) = rate.as_mut() {
            let (rtt, base) = (
                p.rtt_ms.load(Ordering::Relaxed),
                p.min_rtt_ms.load(Ordering::Relaxed),
            );
            if let Some(bps) = r.tick(Instant::now(), rtt, base)
                && let Some(enc) = encoder.as_mut()
            {
                enc.set_bitrate(bps);
                tracing::debug!(kbps = bps / 1000, "bitrate");
            }
        }
        if tx.capacity() == 0 || gate_full || retry_at.is_some_and(|t| Instant::now() < t) {
            if gate_full && let Some(r) = rate.as_mut() {
                r.record_blocked(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        retry_at = None;
        let Some(frame) = p.frames.take_timeout(Duration::from_millis(100)) else {
            continue;
        };
        if encoder.is_none() || enc_size != (frame.width, frame.height) {
            let cfg = EncoderConfig::for_screen(frame.width, frame.height, fps);
            match zremote_codec::open_encoder(cfg) {
                Ok(e) => {
                    tracing::info!(encoder = e.name(), ?cfg, "encoder ready");
                    encoder = Some(e);
                    rate = Some(RateController::new(cfg.bitrate_bps, Instant::now()));
                    enc_size = (frame.width, frame.height);
                }
                Err(e) => {
                    tracing::error!("encoder: {e}");
                    p.stop.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
        let enc = encoder.as_mut().expect("set above");
        let key = p.force_keyframe.swap(false, Ordering::SeqCst);
        match enc.encode(&frame, key) {
            Ok(Some(f)) => {
                p.recycled.put(frame);
                p.sent.fetch_add(1, Ordering::SeqCst);
                if tx.blocking_send(f).is_err() {
                    return;
                }
            }
            Ok(None) => {
                // Skipped to stay within the bitrate: offer this frame again unless a newer
                // one has arrived, so the last screen state is never lost.
                if key {
                    p.force_keyframe.store(true, Ordering::SeqCst);
                }
                if let Some(stale) = p.frames.put_if_empty(frame) {
                    p.recycled.put(stale);
                }
                retry_at = Some(Instant::now() + frame_interval);
            }
            Err(e) => {
                tracing::warn!("encode: {e}");
                p.recycled.put(frame);
            }
        }
    }
}

fn inject_loop(backend: Backend, p: &Pipeline, rx: mpsc::Receiver<InputEvent>) {
    let input_backend = match backend {
        Backend::Dxgi => zremote_input::Backend::SendInput,
        Backend::X11 => zremote_input::Backend::XTest,
        Backend::Wayland => zremote_input::Backend::WaylandPortal,
    };
    let mut injector: Box<dyn InputInjector> = match zremote_input::open(input_backend) {
        Ok(i) => i,
        Err(e) => {
            tracing::error!("input disabled: {e}");
            // Keep draining so the network side doesn't error; view-only session.
            while rx.recv().is_ok() {}
            return;
        }
    };
    tracing::info!(backend = ?input_backend, "input ready");
    let mut held = Held::new();
    let mut batch = Vec::new();
    let mut size = 0u64;
    let mut failures = 0u64;
    let mut flush = |inj: &mut Box<dyn InputInjector>, batch: &mut Vec<InputEvent>| {
        for ev in batch.drain(..) {
            if let Err(e) = inj.inject(&ev) {
                // Visible, but not one line per mouse move.
                failures += 1;
                if failures.is_power_of_two() {
                    tracing::warn!(failures, "inject {ev:?}: {e}");
                }
            }
        }
    };
    loop {
        let event = rx.recv_timeout(Duration::from_millis(100));
        // Switched off (here or while waiting): let go of anything the controller holds.
        let allow = p.allow.get();
        held.restrict(allow, &mut batch);
        match event {
            Ok(ev) => {
                let s = p.size.load(Ordering::Relaxed);
                if s != size {
                    size = s;
                    let (w, h) = unpack(s);
                    injector.set_screen_size(w, h);
                }
                if allow.permits(&ev) {
                    held.filter(ev, &mut batch);
                }
                flush(&mut injector, &mut batch);
            }
            Err(mpsc::RecvTimeoutError::Timeout) if !p.stop.load(Ordering::Relaxed) => {
                flush(&mut injector, &mut batch);
            }
            Err(_) => break,
        }
    }
    // Session over: never leave keys or buttons stuck on this machine.
    held.release_all(&mut batch);
    flush(&mut injector, &mut batch);
}

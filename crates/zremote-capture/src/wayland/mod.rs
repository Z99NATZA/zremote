//! Wayland: xdg-desktop-portal ScreenCast stream read through PipeWire.
//!
//! libpipewire is loaded at runtime (dlopen): no build-time headers, and the binary still
//! starts on machines without PipeWire (Wayland capture just reports itself unavailable).
//! Struct layouts and constants follow the PipeWire 0.3 / SPA 0.2 headers.

mod pod;

use std::ffi::{CStr, c_char, c_int, c_void};
use std::os::fd::IntoRawFd;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use libloading::Library;
use zremote_proto::{PixelFormat, RawFrame, clock};

use crate::{Backend, CaptureError, Capturer};

pub fn open() -> Result<Box<dyn Capturer>, CaptureError> {
    let portal = zremote_portal::shared().map_err(|e| match e {
        zremote_portal::PortalError::Denied => CaptureError::PermissionDenied,
        other => err(other),
    })?;
    let fd = portal.open_pipewire().map_err(err)?;
    let info = portal.stream;
    Ok(Box::new(PipeWireCapturer::new(
        Some(fd),
        info.node_id,
        (info.width, info.height),
        Some(portal),
    )?))
}

/// Capture any PipeWire video node from the user's default PipeWire daemon (no portal).
/// For tests with a `videotestsrc` node.
#[doc(hidden)]
pub fn open_node(node_id: u32) -> Result<Box<dyn Capturer>, CaptureError> {
    Ok(Box::new(PipeWireCapturer::new(
        None,
        node_id,
        (0, 0),
        None,
    )?))
}

fn err(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Other(format!("pipewire: {e}"))
}

// ---------------------------------------------------------------- FFI (pipewire 0.3 ABI)

#[repr(C)]
struct SpaHook {
    _link: [*mut c_void; 2],
    _cb: [*const c_void; 2],
    _removed: *const c_void,
    _priv: *mut c_void,
}

#[repr(C)]
struct PwStreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut c_void)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
    command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    _user_data: *mut c_void,
    _size: u64,
    _requested: u64,
}

#[repr(C)]
struct SpaBuffer {
    _n_metas: u32,
    n_datas: u32,
    _metas: *mut c_void,
    datas: *mut SpaData,
}

#[repr(C)]
struct SpaData {
    _type: u32,
    _flags: u32,
    _fd: i64,
    _mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    _flags: i32,
}

const PW_VERSION_STREAM_EVENTS: u32 = 2;
const PW_DIRECTION_INPUT: u32 = 0;
const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
const PW_STREAM_STATE_ERROR: c_int = -1;

/// Function pointers resolved from libpipewire-0.3.so.0.
struct Pw {
    _lib: Library,
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    context_new: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
    context_connect_fd: unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize) -> *mut c_void,
    context_connect: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
    context_destroy: unsafe extern "C" fn(*mut c_void),
    core_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    stream_new: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void,
    stream_add_listener:
        unsafe extern "C" fn(*mut c_void, *mut SpaHook, *const PwStreamEvents, *mut c_void),
    stream_connect:
        unsafe extern "C" fn(*mut c_void, u32, u32, u32, *mut *const c_void, u32) -> c_int,
    stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    stream_destroy: unsafe extern "C" fn(*mut c_void),
    stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
}

impl Pw {
    fn load() -> Result<Self, CaptureError> {
        // SAFETY: loading the system PipeWire client library; it has no unsafe init side effects.
        let lib = unsafe { Library::new("libpipewire-0.3.so.0") }
            .map_err(|e| err(format!("libpipewire not available: {e}")))?;
        macro_rules! sym {
            ($name:literal) => {
                // SAFETY: the symbol's C signature matches the field type (pipewire 0.3 ABI).
                *unsafe { lib.get(concat!($name, "\0").as_bytes()) }.map_err(err)?
            };
        }
        let init: unsafe extern "C" fn(*mut c_int, *mut c_void) = sym!("pw_init");
        // SAFETY: pw_init accepts NULL argc/argv and may be called more than once.
        unsafe { init(ptr::null_mut(), ptr::null_mut()) };
        Ok(Self {
            thread_loop_new: sym!("pw_thread_loop_new"),
            thread_loop_get_loop: sym!("pw_thread_loop_get_loop"),
            thread_loop_start: sym!("pw_thread_loop_start"),
            thread_loop_stop: sym!("pw_thread_loop_stop"),
            thread_loop_destroy: sym!("pw_thread_loop_destroy"),
            thread_loop_lock: sym!("pw_thread_loop_lock"),
            thread_loop_unlock: sym!("pw_thread_loop_unlock"),
            context_new: sym!("pw_context_new"),
            context_connect_fd: sym!("pw_context_connect_fd"),
            context_connect: sym!("pw_context_connect"),
            context_destroy: sym!("pw_context_destroy"),
            core_disconnect: sym!("pw_core_disconnect"),
            stream_new: sym!("pw_stream_new"),
            stream_add_listener: sym!("pw_stream_add_listener"),
            stream_connect: sym!("pw_stream_connect"),
            stream_disconnect: sym!("pw_stream_disconnect"),
            stream_destroy: sym!("pw_stream_destroy"),
            stream_dequeue_buffer: sym!("pw_stream_dequeue_buffer"),
            stream_queue_buffer: sym!("pw_stream_queue_buffer"),
            _lib: lib,
        })
    }
}

// ---------------------------------------------------------------- shared with callbacks

#[derive(Default)]
struct Shared {
    format: Mutex<Option<pod::Negotiated>>,
    frame: Mutex<Option<Pending>>,
    ready: Condvar,
    pool: Mutex<Vec<Vec<u8>>>,
    error: Mutex<Option<String>>,
}

/// Pixels exactly as PipeWire delivered them (rows packed), converted later off the PipeWire
/// thread: callbacks run with the loop locked, so they must only copy.
struct Pending {
    data: Vec<u8>,
    fmt: pod::Negotiated,
    capture_us: u64,
}

struct CallbackData {
    pw: Arc<Pw>,
    stream: *mut c_void,
    shared: Arc<Shared>,
}

unsafe extern "C" fn on_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    // SAFETY: `data` is the CallbackData we registered; it outlives the stream.
    let cb = unsafe { &*(data as *const CallbackData) };
    if state == PW_STREAM_STATE_ERROR {
        let msg = if error.is_null() {
            "stream error".to_owned()
        } else {
            // SAFETY: PipeWire passes a valid NUL-terminated string.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        *cb.shared.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(msg);
        cb.shared.ready.notify_all();
    }
}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if id != pod::PARAM_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: as above; `param` points at a complete pod (header says its body size).
    let cb = unsafe { &*(data as *const CallbackData) };
    let size = unsafe { *(param as *const u32) } as usize;
    let bytes = unsafe { std::slice::from_raw_parts(param as *const u8, 8 + size) };
    let parsed = pod::parse_format(bytes);
    tracing::info!(?parsed, "pipewire format");
    *cb.shared.format.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    // SAFETY: as above. Runs on the PipeWire thread with the loop locked.
    let cb = unsafe { &*(data as *const CallbackData) };
    let pw_buf = unsafe { (cb.pw.stream_dequeue_buffer)(cb.stream) };
    if pw_buf.is_null() {
        return;
    }
    // SAFETY: a dequeued pw_buffer and its spa_buffer stay valid until queued back.
    unsafe {
        if let Some(frame) = copy_frame(cb, &*(*pw_buf).buffer) {
            *cb.shared.frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
            cb.shared.ready.notify_all();
        }
        (cb.pw.stream_queue_buffer)(cb.stream, pw_buf);
    }
}

/// Copy the buffer's rows (reusing a pooled Vec). No conversion here: see [`Pending`].
unsafe fn copy_frame(cb: &CallbackData, buf: &SpaBuffer) -> Option<Pending> {
    let fmt = (*cb.shared.format.lock().unwrap_or_else(|e| e.into_inner()))?;
    if buf.n_datas == 0 || buf.datas.is_null() {
        return None;
    }
    // SAFETY: n_datas > 0, so datas[0] exists.
    let d = unsafe { &*buf.datas };
    if d.data.is_null() || d.chunk.is_null() {
        return None; // e.g. DmaBuf without mapping; we never ask for modifiers, so rare.
    }
    // SAFETY: chunk belongs to this data block.
    let chunk = unsafe { &*d.chunk };
    if chunk.size == 0 {
        return None; // compositor sent no new content (cursor-only update)
    }
    let (w, h) = (fmt.width as usize, fmt.height as usize);
    let bpp = fmt.format.bytes_per_pixel();
    let stride = if chunk.stride > 0 {
        chunk.stride as usize
    } else {
        w * bpp
    };
    let offset = (chunk.offset % d.maxsize.max(1)) as usize;
    if h == 0 || offset + stride * (h - 1) + w * bpp > d.maxsize as usize {
        return None;
    }
    // SAFETY: bounds checked against maxsize just above; MAP_BUFFERS mapped `data`.
    let len = stride * (h - 1) + w * bpp; // the last row has no padding after it
    let src = unsafe { std::slice::from_raw_parts((d.data as *const u8).add(offset), len) };

    let mut out = cb
        .shared
        .pool
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pop()
        .unwrap_or_default();
    out.clear();
    out.reserve(w * h * bpp);
    for y in 0..h {
        out.extend_from_slice(&src[y * stride..y * stride + w * bpp]);
    }
    Some(Pending {
        data: out,
        fmt,
        capture_us: clock::now_us(),
    })
}

/// Pending pixels → BGRA frame. 32-bit BGR-ordered formats need no work at all.
fn to_bgra(p: Pending, pool: &Mutex<Vec<Vec<u8>>>) -> RawFrame {
    let f = p.fmt;
    let data = if f.format.bytes_per_pixel() == 4 {
        let mut d = p.data;
        if f.format.is_rgb_order() {
            for px in d.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        d
    } else {
        let mut out = pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop()
            .unwrap_or_default();
        out.clear();
        out.reserve(f.width as usize * f.height as usize * 4);
        for px in p.data.chunks_exact(3) {
            // RGB → BGRA
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        let mut pool = pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < 3 {
            pool.push(p.data);
        }
        out
    };
    RawFrame {
        width: f.width,
        height: f.height,
        stride: f.width as usize * 4,
        format: PixelFormat::Bgra8,
        data,
        capture_us: p.capture_us,
    }
}

// ---------------------------------------------------------------- capturer

struct PipeWireCapturer {
    pw: Arc<Pw>,
    _portal: Option<Arc<zremote_portal::Portal>>,
    thread_loop: *mut c_void,
    context: *mut c_void,
    core: *mut c_void,
    stream: *mut c_void,
    _hook: Box<SpaHook>,
    _events: Box<PwStreamEvents>,
    _cb: Box<CallbackData>,
    shared: Arc<Shared>,
    fallback_size: (u32, u32),
}

// SAFETY: the raw PipeWire pointers are only touched with the thread loop locked (or on its
// own thread in callbacks); the capturer itself is used from one thread at a time.
unsafe impl Send for PipeWireCapturer {}

impl PipeWireCapturer {
    fn new(
        fd: Option<std::os::fd::OwnedFd>,
        node_id: u32,
        size: (u32, u32),
        portal: Option<Arc<zremote_portal::Portal>>,
    ) -> Result<Self, CaptureError> {
        let pw = Arc::new(Pw::load()?);
        let shared = Arc::new(Shared::default());

        // SAFETY: standard pw_thread_loop setup; every call below matches the 0.3 ABI and is
        // made with the loop locked once the loop thread is running.
        unsafe {
            let thread_loop = (pw.thread_loop_new)(c"zremote-pw".as_ptr(), ptr::null());
            if thread_loop.is_null() {
                return Err(err("pw_thread_loop_new failed"));
            }
            let context =
                (pw.context_new)((pw.thread_loop_get_loop)(thread_loop), ptr::null_mut(), 0);
            if context.is_null() {
                (pw.thread_loop_destroy)(thread_loop);
                return Err(err("pw_context_new failed"));
            }
            if (pw.thread_loop_start)(thread_loop) < 0 {
                (pw.context_destroy)(context);
                (pw.thread_loop_destroy)(thread_loop);
                return Err(err("pw_thread_loop_start failed"));
            }
            (pw.thread_loop_lock)(thread_loop);
            let core = match fd {
                // Takes ownership of the fd.
                Some(fd) => (pw.context_connect_fd)(context, fd.into_raw_fd(), ptr::null_mut(), 0),
                None => (pw.context_connect)(context, ptr::null_mut(), 0),
            };
            let stream = if core.is_null() {
                ptr::null_mut()
            } else {
                (pw.stream_new)(core, c"zremote".as_ptr(), ptr::null_mut())
            };
            if stream.is_null() {
                (pw.thread_loop_unlock)(thread_loop);
                (pw.thread_loop_stop)(thread_loop);
                if !core.is_null() {
                    (pw.core_disconnect)(core);
                }
                (pw.context_destroy)(context);
                (pw.thread_loop_destroy)(thread_loop);
                return Err(err("cannot connect to the screen stream"));
            }

            let mut hook = Box::new(std::mem::zeroed::<SpaHook>());
            let events = Box::new(PwStreamEvents {
                version: PW_VERSION_STREAM_EVENTS,
                destroy: None,
                state_changed: Some(on_state_changed),
                control_info: None,
                io_changed: None,
                param_changed: Some(on_param_changed),
                add_buffer: None,
                remove_buffer: None,
                process: Some(on_process),
                drained: None,
                command: None,
                trigger_done: None,
            });
            let cb = Box::new(CallbackData {
                pw: pw.clone(),
                stream,
                shared: shared.clone(),
            });
            (pw.stream_add_listener)(
                stream,
                &mut *hook,
                &*events,
                &*cb as *const CallbackData as *mut c_void,
            );

            let params = pod::enum_format(size.0, size.1);
            let mut param_ptrs = [params.as_ptr() as *const c_void];
            let rc = (pw.stream_connect)(
                stream,
                PW_DIRECTION_INPUT,
                node_id,
                PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                param_ptrs.as_mut_ptr(),
                1,
            );
            (pw.thread_loop_unlock)(thread_loop);

            let capturer = Self {
                pw,
                _portal: portal,
                thread_loop,
                context,
                core,
                stream,
                _hook: hook,
                _events: events,
                _cb: cb,
                shared,
                fallback_size: size,
            };
            if rc < 0 {
                return Err(err(format!("pw_stream_connect failed ({rc})")));
            }
            Ok(capturer)
        }
    }
}

impl Capturer for PipeWireCapturer {
    fn backend(&self) -> Backend {
        Backend::Wayland
    }

    fn size(&self) -> (u32, u32) {
        match *self.shared.format.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(f) => (f.width, f.height),
            None => self.fallback_size,
        }
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<RawFrame>, CaptureError> {
        let guard = self.shared.frame.lock().unwrap_or_else(|e| e.into_inner());
        let (mut guard, _) = self
            .shared
            .ready
            .wait_timeout_while(guard, timeout, |f| {
                f.is_none()
                    && self
                        .shared
                        .error
                        .lock()
                        .map(|e| e.is_none())
                        .unwrap_or(true)
            })
            .unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self
            .shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            return Err(CaptureError::Lost(e));
        }
        let pending = guard.take();
        drop(guard);
        Ok(pending.map(|p| to_bgra(p, &self.shared.pool)))
    }

    fn recycle(&mut self, frame: RawFrame) {
        let mut pool = self.shared.pool.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < 3 {
            pool.push(frame.data);
        }
    }
}

impl Drop for PipeWireCapturer {
    fn drop(&mut self) {
        // SAFETY: tear down in reverse order of creation; the loop is stopped before the
        // stream/context it drives are destroyed, so no callback runs concurrently.
        unsafe {
            (self.pw.thread_loop_lock)(self.thread_loop);
            (self.pw.stream_disconnect)(self.stream);
            (self.pw.thread_loop_unlock)(self.thread_loop);
            (self.pw.thread_loop_stop)(self.thread_loop);
            (self.pw.stream_destroy)(self.stream);
            (self.pw.core_disconnect)(self.core);
            (self.pw.context_destroy)(self.context);
            (self.pw.thread_loop_destroy)(self.thread_loop);
        }
    }
}

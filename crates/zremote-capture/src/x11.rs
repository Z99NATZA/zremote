//! X11: MIT-SHM GetImage + DAMAGE.
//!
//! - DAMAGE tells us when the screen changed → a static screen costs no capture work.
//! - MIT-SHM (fd passing, SHM ≥ 1.2) lets the server write pixels straight into our memory.
//!   Falls back to plain GetImage when SHM is unavailable (e.g. remote X).

use std::os::fd::AsFd;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::mm::{MapFlags, ProtFlags};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{
    self, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageFormat,
};
use x11rb::rust_connection::RustConnection;
use zremote_proto::{PixelFormat, RawFrame, clock};

use crate::{Backend, CaptureError, Capturer};

const POOL_MAX: usize = 3;

pub fn open() -> Result<Box<dyn Capturer>, CaptureError> {
    Ok(Box::new(X11Capturer::new()?))
}

struct X11Capturer {
    conn: RustConnection,
    root: xproto::Window,
    width: u16,
    height: u16,
    damage: damage::Damage,
    /// Something changed since the last capture (starts true so the first call returns a frame).
    dirty: bool,
    shm: Option<ShmSegment>,
    pool: Vec<Vec<u8>>,
}

struct ShmSegment {
    seg: shm::Seg,
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping is owned exclusively by this capturer and only accessed through
// `&mut self`, so moving it to another thread is fine.
unsafe impl Send for ShmSegment {}

impl Drop for ShmSegment {
    fn drop(&mut self) {
        // SAFETY: ptr/len come from a successful mmap and are unmapped exactly once.
        let _ = unsafe { rustix::mm::munmap(self.ptr.as_ptr().cast(), self.len) };
    }
}

fn err(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Other(format!("x11: {e}"))
}

impl X11Capturer {
    fn new() -> Result<Self, CaptureError> {
        let (conn, screen_num) = RustConnection::connect(None).map_err(|e| {
            if std::env::var_os("DISPLAY").is_none() {
                CaptureError::NoDisplay
            } else {
                err(e)
            }
        })?;
        let screen = &conn.setup().roots[screen_num];
        let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);

        let bpp = conn
            .setup()
            .pixmap_formats
            .iter()
            .find(|f| f.depth == screen.root_depth)
            .map(|f| f.bits_per_pixel);
        if bpp != Some(32) {
            return Err(err(format!(
                "unsupported root depth {} ({bpp:?} bpp); need 32 bpp",
                screen.root_depth
            )));
        }

        // DAMAGE needs XFIXES initialised first.
        conn.xfixes_query_version(5, 0)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        conn.damage_query_version(1, 1)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let damage = conn.generate_id().map_err(err)?;
        conn.damage_create(damage, root, damage::ReportLevel::NON_EMPTY)
            .map_err(err)?;

        // Resolution changes arrive as ConfigureNotify on the root window.
        conn.change_window_attributes(
            root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .map_err(err)?;

        let shm = match ShmSegment::new(&conn, usize::from(width) * usize::from(height) * 4) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::warn!("MIT-SHM unavailable, using slow GetImage: {e}");
                None
            }
        };
        conn.flush().map_err(err)?;

        Ok(Self {
            conn,
            root,
            width,
            height,
            damage,
            dirty: true,
            shm,
            pool: Vec::new(),
        })
    }

    /// Drain pending events. Returns Err if the screen size changed.
    fn drain_events(&mut self) -> Result<(), CaptureError> {
        while let Some(ev) = self.conn.poll_for_event().map_err(err)? {
            match ev {
                Event::DamageNotify(_) => self.dirty = true,
                Event::ConfigureNotify(c)
                    if c.window == self.root
                        && (c.width, c.height) != (self.width, self.height) =>
                {
                    return Err(CaptureError::Lost(format!(
                        "resolution changed to {}x{}",
                        c.width, c.height
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn wait_readable(&self, timeout: Duration) -> Result<(), CaptureError> {
        let fd = self.conn.stream().as_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let ts = Timespec::try_from(timeout).map_err(err)?;
        match rustix::event::poll(&mut fds, Some(&ts)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(err(e)),
        }
    }

    fn grab(&mut self) -> Result<RawFrame, CaptureError> {
        let len = usize::from(self.width) * usize::from(self.height) * 4;
        let mut buf = self.pool.pop().unwrap_or_default();
        buf.clear();

        // Clear damage *before* reading pixels: changes during the read re-mark us dirty.
        self.conn
            .damage_subtract(self.damage, x11rb::NONE, x11rb::NONE)
            .map_err(err)?;
        self.dirty = false;

        let format = ImageFormat::Z_PIXMAP.into();
        if let Some(shm) = &self.shm {
            self.conn
                .shm_get_image(
                    self.root,
                    0,
                    0,
                    self.width,
                    self.height,
                    !0,
                    format,
                    shm.seg,
                    0,
                )
                .map_err(err)?
                .reply()
                .map_err(err)?;
            // SAFETY: the server finished writing (we have its reply); mapping is `len` bytes.
            let pixels = unsafe { std::slice::from_raw_parts(shm.ptr.as_ptr(), len) };
            buf.extend_from_slice(pixels);
        } else {
            let reply = xproto::get_image(
                &self.conn,
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                self.width,
                self.height,
                !0,
            )
            .map_err(err)?
            .reply()
            .map_err(err)?;
            buf.extend_from_slice(&reply.data[..len]);
        }

        Ok(RawFrame {
            width: u32::from(self.width),
            height: u32::from(self.height),
            stride: usize::from(self.width) * 4,
            format: PixelFormat::Bgra8,
            data: buf,
            capture_us: clock::now_us(),
        })
    }
}

impl ShmSegment {
    fn new(conn: &RustConnection, len: usize) -> Result<Self, String> {
        if conn
            .extension_information(shm::X11_EXTENSION_NAME)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err("extension missing".into());
        }
        let v = conn
            .shm_query_version()
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if (v.major_version, v.minor_version) < (1, 2) {
            return Err(format!(
                "SHM {}.{} has no fd passing",
                v.major_version, v.minor_version
            ));
        }

        let fd = rustix::fs::memfd_create("zremote-x11-shm", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(|e| e.to_string())?;
        rustix::fs::ftruncate(&fd, len as u64).map_err(|e| e.to_string())?;
        // SAFETY: fresh shared mapping of a memfd we own; length matches ftruncate.
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                len,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::SHARED,
                &fd,
                0,
            )
        }
        .map_err(|e| e.to_string())?;
        let ptr = NonNull::new(ptr.cast::<u8>()).ok_or("mmap returned null")?;

        let seg = conn.generate_id().map_err(|e| e.to_string())?;
        // check(): make attach errors surface now instead of on the first frame.
        conn.shm_attach_fd(seg, fd, false)
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        Ok(Self { seg, ptr, len })
    }
}

impl Capturer for X11Capturer {
    fn backend(&self) -> Backend {
        Backend::X11
    }

    fn size(&self) -> (u32, u32) {
        (u32::from(self.width), u32::from(self.height))
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<RawFrame>, CaptureError> {
        let deadline = Instant::now() + timeout;
        loop {
            self.drain_events()?;
            if self.dirty {
                return self.grab().map(Some);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            self.wait_readable(left)?;
        }
    }

    fn recycle(&mut self, frame: RawFrame) {
        if self.pool.len() < POOL_MAX {
            self.pool.push(frame.data);
        }
    }
}

impl Drop for X11Capturer {
    fn drop(&mut self) {
        if let Some(shm) = &self.shm {
            let _ = self.conn.shm_detach(shm.seg);
        }
        let _ = self.conn.damage_destroy(self.damage);
        let _ = self.conn.flush();
    }
}

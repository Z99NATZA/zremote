//! Windows: DXGI Desktop Duplication of the primary output.
//!
//! Flow per frame: `AcquireNextFrame` → `CopyResource` into a reused CPU-readable staging
//! texture → `Map` → copy rows into a pooled `Vec<u8>` → `Unmap` → `ReleaseFrame`.
//! When the driver already keeps the desktop image in system memory (e.g. Basic Display
//! Adapter in a VM), `MapDesktopSurface` is used instead and the GPU copy is skipped.

use std::time::Duration;

use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_NOT_FOUND,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface;
use zremote_proto::{PixelFormat, RawFrame};

use crate::{Backend, CaptureError, Capturer};

/// Buffers kept for reuse by [`Capturer::recycle`] (see docs/scope.md: pool of 3 frames).
const POOL_MAX: usize = 3;
const BYTES_PER_PIXEL: usize = 4;

pub fn open() -> Result<Box<dyn Capturer>, CaptureError> {
    Ok(Box::new(DxgiCapturer::new()?))
}

struct DxgiCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    /// CPU-readable copy target, reused across frames. `None` when the desktop image is
    /// already in system memory (no GPU copy needed).
    staging: Option<ID3D11Texture2D>,
    /// Desktop image is in system memory: read it with `MapDesktopSurface`.
    sys_mem: bool,
    width: u32,
    height: u32,
    pool: Vec<Vec<u8>>,
}

// SAFETY: the COM interfaces are only reachable through `&mut self` (no clones escape), so the
// capturer is used from exactly one thread at a time. Moving it to another thread is fine:
// D3D11 devices and DXGI objects are free-threaded, and the immediate context is only unsafe
// under *concurrent* use, which `&mut self` rules out.
unsafe impl Send for DxgiCapturer {}

impl DxgiCapturer {
    fn new() -> Result<Self, CaptureError> {
        // SAFETY: plain DXGI/D3D11 calls with valid arguments; out-pointers point to locals.
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| other("CreateDXGIFactory1", &e))?;
            let (adapter, output) = primary_output(&factory)?;

            let mut device = None;
            let mut context = None;
            // A device on the adapter that owns the output; DuplicateOutput fails otherwise
            // (hybrid-GPU laptops).
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| other("D3D11CreateDevice", &e))?;
            let device: ID3D11Device =
                device.ok_or_else(|| CaptureError::Other("D3D11CreateDevice: no device".into()))?;
            let context: ID3D11DeviceContext = context
                .ok_or_else(|| CaptureError::Other("D3D11CreateDevice: no context".into()))?;

            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| other("IDXGIOutput1 (needs Windows 8+)", &e))?;
            let dup = output1
                .DuplicateOutput(&device)
                .map_err(|e| map_err("DuplicateOutput", &e))?;

            let desc = dup.GetDesc();
            let (width, height) = (desc.ModeDesc.Width, desc.ModeDesc.Height);
            let sys_mem = desc.DesktopImageInSystemMemory.as_bool();
            let staging = if sys_mem {
                None
            } else {
                Some(create_staging(
                    &device,
                    width,
                    height,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                )?)
            };

            Ok(Self {
                device,
                context,
                dup,
                staging,
                sys_mem,
                width,
                height,
                pool: Vec::with_capacity(POOL_MAX),
            })
        }
    }

    /// Reads the acquired frame. The caller releases it afterwards.
    fn read_frame(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        resource: Option<IDXGIResource>,
    ) -> Result<Option<RawFrame>, CaptureError> {
        // Only the pointer moved (or nothing was presented): the image is unchanged.
        if info.LastPresentTime == 0 || info.AccumulatedFrames == 0 {
            return Ok(None);
        }

        let mut data = self.pool.pop().unwrap_or_default();

        if self.sys_mem {
            // SAFETY: a frame is acquired; the mapped rect stays valid until UnMapDesktopSurface.
            unsafe {
                let rect = self
                    .dup
                    .MapDesktopSurface()
                    .map_err(|e| map_err("MapDesktopSurface", &e))?;
                let pitch = usize::try_from(rect.Pitch).unwrap_or(0);
                let copied = copy_rows(&mut data, rect.pBits, pitch, self.width, self.height);
                // Unmap errors (access lost) surface again on the next AcquireNextFrame.
                let _ = self.dup.UnMapDesktopSurface();
                copied?;
            }
        } else {
            let resource = resource
                .ok_or_else(|| CaptureError::Other("AcquireNextFrame: no resource".into()))?;
            let texture: ID3D11Texture2D = resource
                .cast()
                .map_err(|e| other("desktop resource → ID3D11Texture2D", &e))?;

            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: `desc` is a valid out-pointer.
            unsafe { texture.GetDesc(&mut desc) };
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                return Err(CaptureError::Other(format!(
                    "unexpected desktop format {:?}",
                    desc.Format
                )));
            }
            if (desc.Width, desc.Height) != (self.width, self.height) {
                self.staging = None;
                self.width = desc.Width;
                self.height = desc.Height;
            }
            let staging = match self.staging.take() {
                Some(s) => s,
                None => create_staging(&self.device, desc.Width, desc.Height, desc.Format)?,
            };

            // SAFETY: both textures belong to `self.device`, have the same size and format;
            // `mapped` is a valid out-pointer and the mapping is read before Unmap.
            let copied = unsafe {
                self.context.CopyResource(&staging, &texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                match self
                    .context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                {
                    Ok(()) => {
                        let copied = copy_rows(
                            &mut data,
                            mapped.pData.cast::<u8>(),
                            mapped.RowPitch as usize,
                            self.width,
                            self.height,
                        );
                        self.context.Unmap(&staging, 0);
                        copied
                    }
                    Err(e) => Err(map_err("Map staging texture", &e)),
                }
            };
            self.staging = Some(staging);
            copied?;
        }

        Ok(Some(RawFrame {
            width: self.width,
            height: self.height,
            stride: self.width as usize * BYTES_PER_PIXEL,
            format: PixelFormat::Bgra8,
            data,
            // TODO: zremote_proto has no monotonic clock helper yet (`clock::now_us`); the host
            // pipeline should stamp frames until it exists.
            capture_us: 0,
        }))
    }
}

impl Capturer for DxgiCapturer {
    fn backend(&self) -> Backend {
        Backend::Dxgi
    }

    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<RawFrame>, CaptureError> {
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        // SAFETY: out-pointers point to locals; the previous frame was always released.
        match unsafe {
            self.dup
                .AcquireNextFrame(timeout_ms, &mut info, &mut resource)
        } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
            Err(e) => return Err(map_err("AcquireNextFrame", &e)),
        }

        // `resource` is consumed (released) inside, before ReleaseFrame.
        let frame = self.read_frame(&info, resource);
        // SAFETY: a frame is held. A failure here (access lost) shows up on the next
        // AcquireNextFrame, so the frame we already copied is still worth returning.
        let _ = unsafe { self.dup.ReleaseFrame() };
        frame
    }

    fn recycle(&mut self, frame: RawFrame) {
        if self.pool.len() < POOL_MAX {
            self.pool.push(frame.data);
        }
    }
}

/// Adapter + output showing the desktop primary.
///
/// DXGI enumerates the adapter with the primary display first, and that adapter's output 0 is
/// the primary. On hybrid-GPU laptops adapter 0 can be a render-only GPU without outputs, so
/// fall back to the first adapter that has one.
fn primary_output(factory: &IDXGIFactory1) -> Result<(IDXGIAdapter1, IDXGIOutput), CaptureError> {
    for i in 0.. {
        // SAFETY: plain enumeration calls.
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Ok(a) => a,
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(e) => return Err(other("EnumAdapters1", &e)),
        };
        // SAFETY: as above.
        if let Ok(output) = unsafe { adapter.EnumOutputs(0) } {
            return Ok((adapter, output));
        }
    }
    Err(CaptureError::Other(
        "no display output attached to the desktop".into(),
    ))
}

fn create_staging(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: `desc` is valid for the call; `texture` is a valid out-pointer.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|e| map_err("CreateTexture2D (staging)", &e))?;
    texture.ok_or_else(|| CaptureError::Other("CreateTexture2D: no texture".into()))
}

/// Copies `height` rows of `width` BGRA pixels from `src` (rows `pitch` bytes apart) into `dst`,
/// tightly packed. Reuses `dst`'s capacity, so a recycled buffer means no allocation.
///
/// # Safety
/// `src` must be valid for reads of `pitch * (height - 1) + width * 4` bytes.
unsafe fn copy_rows(
    dst: &mut Vec<u8>,
    src: *const u8,
    pitch: usize,
    width: u32,
    height: u32,
) -> Result<(), CaptureError> {
    let row = width as usize * BYTES_PER_PIXEL;
    if src.is_null() || pitch < row {
        return Err(CaptureError::Other(format!(
            "bad mapping: pitch {pitch} for row of {row} bytes"
        )));
    }
    dst.clear();
    dst.reserve(row * height as usize);
    for y in 0..height as usize {
        // SAFETY: guaranteed by the caller.
        let line = unsafe { std::slice::from_raw_parts(src.add(y * pitch), row) };
        dst.extend_from_slice(line);
    }
    Ok(())
}

/// Errors that mean "the duplication is gone, re-open": desktop switch (UAC, lock screen,
/// Ctrl+Alt+Del), resolution/mode change, session disconnect, GPU reset.
fn map_err(what: &str, e: &windows::core::Error) -> CaptureError {
    const LOST: [windows::core::HRESULT; 6] = [
        DXGI_ERROR_ACCESS_LOST,
        DXGI_ERROR_ACCESS_DENIED,
        E_ACCESSDENIED,
        DXGI_ERROR_SESSION_DISCONNECTED,
        DXGI_ERROR_DEVICE_REMOVED,
        DXGI_ERROR_DEVICE_RESET,
    ];
    if LOST.contains(&e.code()) {
        CaptureError::Lost(format!("{what}: {e}"))
    } else {
        other(what, e)
    }
}

fn other(what: &str, e: &windows::core::Error) -> CaptureError {
    CaptureError::Other(format!("{what}: {e}"))
}

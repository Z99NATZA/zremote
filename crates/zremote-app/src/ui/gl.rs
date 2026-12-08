//! Window + OpenGL context (glutin). Adapted from egui_glow's `pure_glow` example.

use std::num::NonZeroU32;

use anyhow::{Context, Result};
use glutin::context::{ContextApi, ContextAttributesBuilder, NotCurrentGlContext as _};
use glutin::display::{GetGlDisplay as _, GlDisplay as _};
use glutin::prelude::GlSurface as _;
use glutin::surface::{SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::HasWindowHandle as _;
use winit::window::{Window, WindowAttributes};

pub struct GlWindow {
    pub window: Window,
    context: glutin::context::PossiblyCurrentContext,
    display: glutin::display::Display,
    surface: glutin::surface::Surface<WindowSurface>,
}

impl GlWindow {
    pub fn new(event_loop: &ActiveEventLoop, attrs: WindowAttributes) -> Result<Self> {
        let template = glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);
        let (window, config) = glutin_winit::DisplayBuilder::new()
            .with_preference(glutin_winit::ApiPreference::FallbackEgl)
            .with_window_attributes(Some(attrs.clone()))
            .build(event_loop, template, |mut configs| {
                configs.next().expect("at least one GL config")
            })
            .map_err(|e| anyhow::anyhow!("OpenGL config: {e}"))?;
        let display = config.display();
        let raw = window
            .as_ref()
            .and_then(|w| w.window_handle().ok())
            .map(|h| h.as_raw());

        let attrs_core = ContextAttributesBuilder::new().build(raw);
        let attrs_gles = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(None))
            .build(raw);
        // SAFETY: `raw` belongs to a live window (or is None); config came from this display.
        let not_current = unsafe {
            display
                .create_context(&config, &attrs_core)
                .or_else(|_| display.create_context(&config, &attrs_gles))
                .context("create OpenGL context")?
        };

        let window = match window {
            Some(w) => w,
            None => glutin_winit::finalize_window(event_loop, attrs, &config)
                .context("create window")?,
        };
        let (w, h): (u32, u32) = window.inner_size().into();
        let surface_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            window.window_handle().context("window handle")?.as_raw(),
            NonZeroU32::new(w).unwrap_or(NonZeroU32::MIN),
            NonZeroU32::new(h).unwrap_or(NonZeroU32::MIN),
        );
        // SAFETY: the window outlives the surface (both owned by `Self`, surface dropped first).
        let surface = unsafe { display.create_window_surface(&config, &surface_attrs)? };
        let context = not_current.make_current(&surface)?;
        // No vsync wait: a frame from the network is shown as soon as it is decoded.
        let _ = surface.set_swap_interval(&context, SwapInterval::DontWait);
        Ok(Self {
            window,
            context,
            display,
            surface,
        })
    }

    pub fn resize(&self, size: winit::dpi::PhysicalSize<u32>) {
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            self.surface.resize(&self.context, w, h);
        }
    }

    pub fn swap_buffers(&self) {
        if let Err(e) = self.surface.swap_buffers(&self.context) {
            tracing::warn!("swap_buffers: {e}");
        }
    }

    pub fn glow(&self) -> glow::Context {
        // SAFETY: the context is current on this thread for the lifetime of the app.
        unsafe {
            glow::Context::from_loader_function(|s| {
                let s = std::ffi::CString::new(s).expect("GL symbol has no NUL");
                self.display.get_proc_address(&s)
            })
        }
    }
}

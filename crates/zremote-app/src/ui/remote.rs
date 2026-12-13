//! Session view: the remote screen, full window; toolbar appears at the top edge.

use std::sync::Arc;

use egui::{Align2, Pos2, Rect, RichText};
use glow::HasContext as _;
use winit::event::{ElementState, MouseButton as WButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::PhysicalKey;
use zremote_client::{DesktopInput, InputStatus, Session, SessionState};
use zremote_proto::{InputEvent, MouseButton, NormPos};

use super::{keys, theme};

pub enum RemoteAction {
    Disconnect,
}

struct Texture {
    gl: glow::Texture,
    id: egui::TextureId,
    size: [u32; 2],
}

pub struct Remote {
    pub session: Session,
    tex: Option<Texture>,
    image_rect: Option<Rect>,
    toolbar_rect: Option<Rect>,
    pointer: Option<Pos2>,
    buttons_down: Vec<MouseButton>,
    show_stats: bool,
    pub maximized: bool,
}

impl Remote {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            tex: None,
            image_rect: None,
            toolbar_rect: None,
            pointer: None,
            buttons_down: Vec::new(),
            show_stats: false,
            maximized: false,
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self.session.state(), SessionState::Connected { .. })
    }

    /// Upload the newest decoded frame straight into our GL texture (no egui copy).
    pub fn upload(&mut self, gl: &Arc<glow::Context>, painter: &mut egui_glow::Painter) {
        let Some(frame) = self.session.take_frame() else {
            return;
        };
        let size = [frame.width, frame.height];
        let data = glow::PixelUnpackData::Slice(Some(&frame.rgba));
        // SAFETY: GL context is current on this thread; `rgba` holds width*height*4 bytes.
        unsafe {
            match &self.tex {
                Some(t) if t.size == size => {
                    gl.bind_texture(glow::TEXTURE_2D, Some(t.gl));
                    gl.tex_sub_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        0,
                        0,
                        size[0] as i32,
                        size[1] as i32,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        data,
                    );
                }
                _ => {
                    if let Some(old) = self.tex.take() {
                        painter.free_texture(old.id);
                    }
                    let Ok(t) = gl.create_texture() else { return };
                    gl.bind_texture(glow::TEXTURE_2D, Some(t));
                    for (k, v) in [
                        (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                        (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                    ] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                    }
                    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                    // Plain RGBA8, not SRGB8_ALPHA8: egui_glow samples in gamma space with
                    // FRAMEBUFFER_SRGB off, so an sRGB texture would darken mid-tones (~gamma 2.2).
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        size[0] as i32,
                        size[1] as i32,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        data,
                    );
                    let id = painter.register_native_texture(t);
                    self.tex = Some(Texture { gl: t, id, size });
                }
            }
        }
        self.session.recycle(frame.rgba);
    }

    pub fn destroy(&mut self, painter: &mut egui_glow::Painter) {
        if let Some(t) = self.tex.take() {
            painter.free_texture(t.id);
        }
    }

    /// Returns true if the event went to the remote machine (egui must not see it).
    pub fn on_window_event(&mut self, event: &WindowEvent, scale: f64) -> bool {
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                if !is_synthetic
                    && let PhysicalKey::Code(code) = event.physical_key
                    && let Some(hid) = keys::to_hid(code)
                {
                    self.send(InputEvent::Key {
                        code: hid,
                        pressed: event.state == ElementState::Pressed,
                    });
                }
                true
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(scale);
                let pos = Pos2::new(p.x, p.y);
                self.pointer = Some(pos);
                if let Some(n) = self.norm(pos)
                    && (!self.over_toolbar(pos) || !self.buttons_down.is_empty())
                {
                    self.send(InputEvent::MouseMove(n));
                }
                false
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointer = None;
                false
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let Some(b) = map_button(*button) else {
                    return false;
                };
                let pressed = *state == ElementState::Pressed;
                if pressed {
                    let on_image = self
                        .pointer
                        .is_some_and(|p| self.norm(p).is_some() && !self.over_toolbar(p));
                    if !on_image {
                        return false;
                    }
                    self.buttons_down.push(b);
                } else if let Some(i) = self.buttons_down.iter().position(|x| *x == b) {
                    // Release goes remote even if the pointer left the image while dragging.
                    self.buttons_down.remove(i);
                } else {
                    return false;
                }
                self.send(InputEvent::MouseButton { button: b, pressed });
                true
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.pointer.and_then(|p| self.norm(p)).is_none() {
                    return false;
                }
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x * 120.0, y * 120.0),
                    // Touchpads: ~40 px per notch.
                    MouseScrollDelta::PixelDelta(p) => (-p.x as f32 * 3.0, p.y as f32 * 3.0),
                };
                let clamp =
                    |v: f32| v.round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
                self.send(InputEvent::Wheel {
                    dx: clamp(dx),
                    dy: clamp(dy),
                });
                true
            }
            WindowEvent::Focused(false) => {
                self.buttons_down.clear();
                self.send(InputEvent::ReleaseAll);
                false
            }
            _ => false,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, peer: &str) -> Option<RemoteAction> {
        let mut action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(egui::Color32::BLACK))
            .show(ui, |ui| {
                let avail = ui.max_rect();
                match &self.tex {
                    Some(t) => {
                        let rect = fit(avail, t.size);
                        ui.painter().image(
                            t.id,
                            rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                        self.image_rect = Some(rect);
                    }
                    None => {
                        ui.centered_and_justified(|ui| {
                            ui.label(RichText::new("กำลังรอภาพ…").color(theme::TEXT_MUTED));
                        });
                    }
                }
            });

        let ctx = ui.ctx().clone();
        let near_top = self.pointer.is_some_and(|p| p.y < 6.0);
        let on_toolbar = self.pointer.is_some_and(|p| self.over_toolbar(p));
        if near_top || on_toolbar {
            let r = egui::Area::new(egui::Id::unique("toolbar"))
                .anchor(Align2::CENTER_TOP, [0.0, 8.0])
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(theme::BG)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(peer).strong());
                                ui.toggle_value(&mut self.show_stats, "สถิติ");
                                if ui.add(theme::danger_button("ตัดการเชื่อมต่อ")).clicked()
                                {
                                    action = Some(RemoteAction::Disconnect);
                                }
                            });
                        });
                });
            self.toolbar_rect = Some(r.response.rect);
        } else {
            self.toolbar_rect = None;
        }

        if let Some(text) = self.session.input_status().and_then(input_notice) {
            // Above the stats corner, clear of the toolbar; clicks pass through to the screen.
            egui::Area::new(egui::Id::unique("input-notice"))
                .anchor(Align2::CENTER_BOTTOM, [0.0, -12.0])
                .interactable(false)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(theme::BG)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.label(RichText::new(text).color(theme::DANGER));
                        });
                });
        }

        if self.show_stats {
            let s = self.session.stats().snapshot();
            let ms = |v: Option<f32>| v.map_or_else(|| "–".into(), |v| format!("{v:.0} ms"));
            let text = format!(
                "{}  ·  {:.0} fps  ·  {:.1} Mbps  ·  rtt {}",
                ms(s.latency_ms),
                s.fps,
                s.kbps / 1000.0,
                ms(s.rtt_ms)
            );
            egui::Area::new(egui::Id::unique("stats"))
                .anchor(Align2::RIGHT_BOTTOM, [-8.0, -8.0])
                .interactable(false)
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style())
                        .fill(theme::BG)
                        .show(ui, |ui| {
                            ui.label(RichText::new(text).small().color(theme::TEXT));
                        });
                });
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
        }
        action
    }

    fn send(&self, ev: InputEvent) {
        self.session.send_input(ev);
    }

    fn over_toolbar(&self, p: Pos2) -> bool {
        self.toolbar_rect
            .is_some_and(|r| r.expand(24.0).contains(p))
    }

    /// Pointer position (points) → remote NormPos, if it is over the image.
    fn norm(&self, p: Pos2) -> Option<NormPos> {
        let (rect, t) = (self.image_rect?, self.tex.as_ref()?);
        if !rect.contains(p) {
            return None;
        }
        let fx = f64::from((p.x - rect.min.x) / rect.width());
        let fy = f64::from((p.y - rect.min.y) / rect.height());
        let (w, h) = (t.size[0], t.size[1]);
        Some(NormPos::from_pixels(
            fx * f64::from(w),
            fy * f64::from(h),
            w,
            h,
        ))
    }
}

/// What to tell the controlling user when their keyboard / mouse do not reach the host.
fn input_notice(s: InputStatus) -> Option<&'static str> {
    Some(match (s.desktop, s.keyboard, s.mouse) {
        (DesktopInput::Starting, ..) | (DesktopInput::Ready, true, true) => return None,
        (DesktopInput::NotGranted, ..) => "คีย์บอร์ด / เมาส์ไปไม่ถึงปลายทาง: ปลายทางแชร์จอแบบดูอย่างเดียว",
        (DesktopInput::Failed, ..) => "คีย์บอร์ด / เมาส์ไปไม่ถึงปลายทาง",
        (DesktopInput::Ready, false, false) => "เจ้าของเครื่องปลายทางปิดคีย์บอร์ดและเมาส์",
        (DesktopInput::Ready, false, true) => "เจ้าของเครื่องปลายทางปิดคีย์บอร์ด",
        (DesktopInput::Ready, true, false) => "เจ้าของเครื่องปลายทางปิดเมาส์",
    })
}

/// Largest rect with the frame's aspect ratio that fits in `avail`, centered.
fn fit(avail: Rect, size: [u32; 2]) -> Rect {
    let (w, h) = (size[0] as f32, size[1] as f32);
    let scale = (avail.width() / w).min(avail.height() / h);
    Rect::from_center_size(avail.center(), egui::vec2(w * scale, h * scale))
}

fn map_button(b: WButton) -> Option<MouseButton> {
    Some(match b {
        WButton::Left => MouseButton::Left,
        WButton::Right => MouseButton::Right,
        WButton::Middle => MouseButton::Middle,
        WButton::Back => MouseButton::Back,
        WButton::Forward => MouseButton::Forward,
        WButton::Other(_) => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_keeps_aspect_and_centers() {
        let r = fit(
            Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 1000.0)),
            [1920, 1080],
        );
        assert!((r.width() / r.height() - 1920.0 / 1080.0).abs() < 1e-3);
        assert_eq!(r.width(), 1000.0);
        assert!((r.center().y - 500.0).abs() < 1e-3);
    }

    #[test]
    fn input_notice_only_when_input_is_blocked() {
        let st = |desktop, keyboard, mouse| InputStatus {
            desktop,
            keyboard,
            mouse,
        };
        assert_eq!(input_notice(st(DesktopInput::Ready, true, true)), None);
        assert_eq!(input_notice(st(DesktopInput::Starting, false, false)), None);
        assert!(input_notice(st(DesktopInput::NotGranted, true, true)).is_some());
        assert!(input_notice(st(DesktopInput::Failed, true, true)).is_some());
        assert_eq!(
            input_notice(st(DesktopInput::Ready, true, false)),
            Some("เจ้าของเครื่องปลายทางปิดเมาส์")
        );
    }
}

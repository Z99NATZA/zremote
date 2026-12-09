//! Home screen: this machine's ID + PIN, a form to connect elsewhere, remembered devices.

use egui::{Align, Layout, RichText};
use zremote_client::{ClientAuth, Target};
use zremote_host::HostState;
use zremote_net::rendezvous::ServerAddrs;
use zremote_proto::signal;

use super::theme;
use crate::peers::Peer;

pub enum HomeAction {
    Connect {
        target: Target,
        auth: ClientAuth,
        /// The peer may connect back without a PIN.
        allow_back: bool,
    },
    Forget(u64),
    KickController,
}

/// What the home screen shows (read-only).
pub struct View<'a> {
    pub host: &'a HostState,
    pub my_id: u64,
    pub my_pin: &'a str,
    pub server: Option<ServerAddrs>,
    pub peers: &'a [Peer],
    pub online: &'a dyn Fn(u64) -> bool,
    pub connecting: bool,
}

#[derive(Default)]
pub struct Home {
    addr: String,
    pin: String,
    allow_back: bool,
    pub error: Option<String>,
    local_ip: Option<String>,
    /// Move keyboard focus to the PIN field on the next frame.
    focus_pin: bool,
}

impl Home {
    pub fn new() -> Self {
        Self {
            local_ip: zremote_net::discovery::lan_ipv4().map(|ip| ip.to_string()),
            ..Self::default()
        }
    }

    /// The remembered device `id` wants a PIN: prefill its ID and ask for one.
    pub fn ask_pin(&mut self, id: u64) {
        self.addr = signal::format_id(id);
        self.pin.clear();
        self.focus_pin = true;
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, v: &View<'_>) -> Option<HomeAction> {
        let mut action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(28))
            .show(ui, |ui| {
                self.this_machine(ui, v, &mut action);
                ui.add_space(14.0);
                ui.separator();
                ui.add_space(6.0);
                self.connect_form(ui, v, &mut action);
                if !v.peers.is_empty() {
                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(6.0);
                    peer_list(ui, v, &mut action);
                }
            });
        action
    }

    fn this_machine(&self, ui: &mut egui::Ui, v: &View<'_>, action: &mut Option<HomeAction>) {
        ui.label(RichText::new("เครื่องนี้").color(theme::TEXT_MUTED));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 40.0;
            big_value(ui, "ID", &signal::format_id(v.my_id));
            big_value(ui, "PIN", v.my_pin);
        });
        if let Some(ip) = &self.local_ip {
            ui.label(
                RichText::new(format!("IP {ip}"))
                    .small()
                    .color(theme::TEXT_MUTED),
            );
        }
        match v.host {
            HostState::Connected { peer_name, .. } => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("กำลังถูกควบคุมโดย {peer_name}")).color(theme::PRIMARY),
                    );
                    if ui.add(theme::danger_button("ตัดการเชื่อมต่อ")).clicked()
                    {
                        *action = Some(HomeAction::KickController);
                    }
                });
            }
            HostState::Failed(e) => {
                ui.label(RichText::new(e).color(theme::DANGER).small());
            }
            _ => {}
        }
    }

    fn connect_form(&mut self, ui: &mut egui::Ui, v: &View<'_>, action: &mut Option<HomeAction>) {
        ui.label(RichText::new("เชื่อมต่อไปยัง").color(theme::TEXT_MUTED));
        let mut submit = false;
        ui.horizontal(|ui| {
            let a = ui.add_sized(
                [220.0, 34.0],
                egui::TextEdit::singleline(&mut self.addr).hint_text("ID หรือ IP"),
            );
            let p = ui.add_sized(
                [110.0, 34.0],
                egui::TextEdit::singleline(&mut self.pin).hint_text("PIN"),
            );
            if std::mem::take(&mut self.focus_pin) {
                p.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            submit |= (a.lost_focus() || p.lost_focus()) && enter;
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let label = if v.connecting {
                    "กำลังเชื่อมต่อ…"
                } else {
                    "เชื่อมต่อ"
                };
                submit |= ui
                    .add_enabled(!v.connecting, theme::primary_button(label))
                    .clicked();
            });
        });
        ui.checkbox(&mut self.allow_back, "ให้ปลายทางต่อกลับมาได้");
        if let Some(e) = &self.error {
            ui.label(RichText::new(e).color(theme::DANGER));
        }
        if submit && !v.connecting {
            match self.form_target(v) {
                Ok((target, auth)) => {
                    self.error = None;
                    *action = Some(HomeAction::Connect {
                        target,
                        auth,
                        allow_back: self.allow_back,
                    });
                }
                Err(e) => self.error = Some(e.into()),
            }
        }
    }

    fn form_target(&self, v: &View<'_>) -> Result<(Target, ClientAuth), &'static str> {
        let pin = self.pin.trim();
        if let Some(id) = signal::parse_id(&self.addr) {
            let known = v.peers.iter().find(|p| p.id == id);
            let auth = match (pin.is_empty(), known) {
                (false, _) => ClientAuth::Pin(pin.to_owned()),
                (true, Some(p)) => ClientAuth::Key(p.key),
                (true, None) => return Err("ใส่ PIN"),
            };
            let target = Target::Id {
                id,
                server: v.server,
                last_addr: known.and_then(|p| p.addr),
            };
            return Ok((target, auth));
        }
        let addr = crate::cli::resolve(&self.addr).map_err(|_| "ID หรือ IP ไม่ถูกต้อง")?;
        if pin.is_empty() {
            return Err("ใส่ PIN");
        }
        Ok((Target::Direct(addr), ClientAuth::Pin(pin.to_owned())))
    }
}

fn peer_list(ui: &mut egui::Ui, v: &View<'_>, action: &mut Option<HomeAction>) {
    ui.label(RichText::new("เครื่องที่เคยต่อ").color(theme::TEXT_MUTED));
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for p in v.peers {
                ui.horizontal(|ui| {
                    status_dot(ui, (v.online)(p.id));
                    ui.label(RichText::new(&p.name).strong());
                    ui.label(
                        RichText::new(signal::format_id(p.id))
                            .small()
                            .color(theme::TEXT_MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("ลบ").clicked() {
                            *action = Some(HomeAction::Forget(p.id));
                        }
                        let connect = ui.add_enabled(!v.connecting, egui::Button::new("เชื่อมต่อ"));
                        if connect.clicked() {
                            *action = Some(HomeAction::Connect {
                                target: Target::Id {
                                    id: p.id,
                                    server: v.server,
                                    last_addr: p.addr,
                                },
                                auth: ClientAuth::Key(p.key),
                                allow_back: false,
                            });
                        }
                    });
                });
            }
        });
}

/// Filled blue = reachable now, hollow grey = not seen.
fn status_dot(ui: &mut egui::Ui, online: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    let c = rect.center();
    if online {
        ui.painter().circle_filled(c, 4.5, theme::PRIMARY);
    } else {
        ui.painter()
            .circle_stroke(c, 4.0, egui::Stroke::new(1.5, theme::TEXT_MUTED));
    }
}

fn big_value(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(label).small().color(theme::TEXT_MUTED));
        ui.label(
            RichText::new(value)
                .heading()
                .color(theme::PRIMARY)
                .strong(),
        );
    });
}

//! Home screen: this machine's address + PIN, and a form to connect elsewhere.

use egui::{Align, Layout, RichText};
use zremote_client::Target;
use zremote_host::{Allow, DesktopInput, HostState, InputStatus};
use zremote_net::rendezvous::ServerAddrs;
use zremote_proto::signal;

use super::theme;

pub enum HomeAction {
    Connect {
        target: Target,
        pin: String,
    },
    KickController,
    /// The keyboard / mouse switches changed.
    SetAllow(Allow),
    /// Ask the desktop for keyboard / mouse permission again.
    RequestInputAgain,
}

/// What the home screen shows about this machine.
pub struct ThisMachine<'a> {
    pub host: &'a HostState,
    pub id: Option<u64>,
    pub pin: &'a str,
    pub input: InputStatus,
}

#[derive(Default)]
pub struct Home {
    addr: String,
    pin: String,
    pub error: Option<String>,
    local_ip: Option<String>,
}

impl Home {
    pub fn new() -> Self {
        Self {
            local_ip: local_ip(),
            ..Self::default()
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        me: &ThisMachine,
        server: Option<ServerAddrs>,
        connecting: bool,
    ) -> Option<HomeAction> {
        let ThisMachine {
            host,
            id: my_id,
            pin: my_pin,
            input,
        } = *me;
        let mut action = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(28))
            .show(ui, |ui| {
                ui.label(RichText::new("เครื่องนี้").color(theme::TEXT_MUTED));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 40.0;
                    match my_id {
                        Some(id) => big_value(ui, "ID", &signal::format_id(id)),
                        None => big_value(ui, "ที่อยู่", &self.my_address(host)),
                    }
                    big_value(ui, "PIN", my_pin);
                });

                match host {
                    HostState::Connected { peer_name, .. } => {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("กำลังถูกควบคุมโดย {peer_name}"))
                                    .color(theme::PRIMARY),
                            );
                            if ui.add(theme::danger_button("ตัดการเชื่อมต่อ")).clicked()
                            {
                                action = Some(HomeAction::KickController);
                            }
                        });
                        match input.desktop {
                            DesktopInput::Ready => {
                                let allow = Allow {
                                    keyboard: input.keyboard,
                                    mouse: input.mouse,
                                };
                                let mut a = allow;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 20.0;
                                    ui.checkbox(&mut a.keyboard, "keyboard");
                                    ui.checkbox(&mut a.mouse, "mouse");
                                });
                                if a != allow {
                                    action = Some(HomeAction::SetAllow(a));
                                }
                            }
                            DesktopInput::Starting => {
                                ui.label(
                                    RichText::new("กำลังรอการอนุญาตคีย์บอร์ดและเมาส์…")
                                        .color(theme::TEXT_MUTED)
                                        .small(),
                                );
                            }
                            DesktopInput::NotGranted => {
                                ui.label(
                                    RichText::new(
                                        "ดูได้อย่างเดียว: ตอนแชร์หน้าจอไม่ได้เปิด \
                                         \"Allow Remote Interaction\"",
                                    )
                                    .color(theme::DANGER)
                                    .small(),
                                );
                                if ui.add(theme::primary_button("ขอสิทธิ์ใหม่")).clicked()
                                {
                                    action = Some(HomeAction::RequestInputAgain);
                                }
                            }
                            DesktopInput::Failed => {
                                ui.label(
                                    RichText::new(
                                        "ดูได้อย่างเดียว: เครื่องนี้เปิดการควบคุมคีย์บอร์ดและเมาส์ไม่ได้",
                                    )
                                    .color(theme::DANGER)
                                    .small(),
                                );
                            }
                        }
                    }
                    HostState::Failed(e) => {
                        ui.label(RichText::new(e).color(theme::DANGER).small());
                    }
                    _ => {}
                }

                ui.add_space(18.0);
                ui.separator();
                ui.add_space(10.0);

                ui.label(RichText::new("เชื่อมต่อไปยัง").color(theme::TEXT_MUTED));
                let mut submit = false;
                ui.horizontal(|ui| {
                    let a = ui.add_sized(
                        [220.0, 34.0],
                        egui::TextEdit::singleline(&mut self.addr).hint_text(if server.is_some() {
                            "ID หรือ IP"
                        } else {
                            "IP"
                        }),
                    );
                    let p = ui.add_sized(
                        [110.0, 34.0],
                        egui::TextEdit::singleline(&mut self.pin).hint_text("PIN"),
                    );
                    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    submit |= (a.lost_focus() || p.lost_focus()) && enter;
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let label = if connecting {
                            "กำลังเชื่อมต่อ…"
                        } else {
                            "เชื่อมต่อ"
                        };
                        let b = ui.add_enabled(!connecting, theme::primary_button(label));
                        submit |= b.clicked();
                    });
                });
                if let Some(e) = &self.error {
                    ui.label(RichText::new(e).color(theme::DANGER));
                }

                if submit && !connecting {
                    let target = match (signal::parse_id(&self.addr), server) {
                        (Some(id), Some(server)) => Ok(Target::Id { server, id }),
                        (Some(_), None) => Err("ยังไม่ได้ตั้งค่า server สำหรับเชื่อมต่อด้วย ID"),
                        (None, _) => crate::cli::resolve(&self.addr)
                            .map(Target::Direct)
                            .map_err(|_| "ที่อยู่ไม่ถูกต้อง"),
                    };
                    match target {
                        Ok(_) if self.pin.trim().is_empty() => self.error = Some("ใส่ PIN".into()),
                        Ok(target) => {
                            self.error = None;
                            action = Some(HomeAction::Connect {
                                target,
                                pin: self.pin.trim().to_owned(),
                            });
                        }
                        Err(e) => self.error = Some(e.into()),
                    }
                }
            });
        action
    }

    fn my_address(&self, host: &HostState) -> String {
        let port = match host {
            HostState::Listening { addr }
            | HostState::Connected {
                peer_addr: addr, ..
            } => Some(addr.port()),
            _ => None,
        };
        let ip = self.local_ip.clone().unwrap_or_else(|| "—".into());
        match port {
            Some(p)
                if p != zremote_proto::DEFAULT_PORT
                    && !matches!(host, HostState::Connected { .. }) =>
            {
                format!("{ip}:{p}")
            }
            _ => ip,
        }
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

/// The LAN address other machines would use (no packet is sent).
fn local_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

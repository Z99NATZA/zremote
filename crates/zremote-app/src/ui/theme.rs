//! Colors and style — the only place colors are defined (docs/ui.md).

use egui::{Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle, Visuals};

pub const BG: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const SURFACE: Color32 = Color32::from_rgb(0xF3, 0xF7, 0xFC);
pub const BORDER: Color32 = Color32::from_rgb(0xDC, 0xE6, 0xF2);
pub const PRIMARY: Color32 = Color32::from_rgb(0x1E, 0x6F, 0xD9);
pub const PRIMARY_SOFT: Color32 = Color32::from_rgb(0xE6, 0xF0, 0xFC);
pub const TEXT: Color32 = Color32::from_rgb(0x16, 0x26, 0x3A);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x5B, 0x6B, 0x80);
pub const DANGER: Color32 = Color32::from_rgb(0xD9, 0x3A, 0x3A);

pub fn apply(ctx: &egui::Context) {
    let mut v = Visuals::light();
    v.panel_fill = BG;
    v.window_fill = BG;
    v.extreme_bg_color = SURFACE; // text edit background
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = PRIMARY_SOFT;
    v.selection.stroke = Stroke::new(1.0, PRIMARY);
    v.hyperlink_color = PRIMARY;
    let r = CornerRadius::same(6);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.bg_fill = SURFACE;
    v.widgets.inactive.weak_bg_fill = SURFACE;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.bg_fill = PRIMARY_SOFT;
    v.widgets.hovered.weak_bg_fill = PRIMARY_SOFT;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, PRIMARY);
    v.widgets.active.bg_fill = PRIMARY_SOFT;
    v.widgets.active.weak_bg_fill = PRIMARY_SOFT;
    v.widgets.active.bg_stroke = Stroke::new(1.0, PRIMARY);

    // Pin the light theme and style both theme slots: `set_visuals` / `global_style_mut`
    // only touch the current one, and egui-winit switches to the OS theme after the
    // first frame (Windows reports Light, X11 reports none), so Windows got egui's
    // stock visuals with borderless text fields.
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.all_styles_mut(|s| {
        s.visuals = v.clone();
        s.text_styles = [
            (
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(15.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Heading,
                FontId::new(28.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(14.0, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        s.spacing.item_spacing = egui::vec2(10.0, 10.0);
        s.spacing.interact_size.y = 34.0;
    });
}

/// A filled primary button (the one main action of a screen).
pub fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(PRIMARY)
}

pub fn danger_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(DANGER)
}

/// Thai glyphs: egui's built-in fonts have none, so use a system font (keeps the binary small).
pub fn load_thai_font(ctx: &egui::Context) {
    const CANDIDATES: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/truetype/tlwg/Loma.ttf",
        "/usr/share/fonts/truetype/tlwg/Garuda.ttf",
        "C:\\Windows\\Fonts\\LeelawUI.ttf",
        "C:\\Windows\\Fonts\\leelawad.ttf",
        "C:\\Windows\\Fonts\\tahoma.ttf",
    ];
    let Some(data) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        tracing::warn!("no Thai font found; Thai text will not render");
        return;
    };
    ctx.add_font(egui::epaint::text::FontInsert::new(
        "thai",
        egui::FontData::from_owned(data),
        vec![
            egui::epaint::text::InsertFontFamily {
                family: FontFamily::Proportional,
                priority: egui::epaint::text::FontPriority::Lowest,
            },
            egui::epaint::text::InsertFontFamily {
                family: FontFamily::Monospace,
                priority: egui::epaint::text::FontPriority::Lowest,
            },
        ],
    ));
}

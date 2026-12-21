//! Colours, type and icons.
//!
//! The look combines three references: floating glass chrome over the photo (macOS), a quiet
//! dark inspector built from cards (Photomator), and bar sliders that carry their own label and
//! value (Photos).

use eframe::egui::{self, Color32, FontFamily, FontId};

pub const VIEW_BG: Color32 = Color32::from_rgb(12, 12, 14);
pub const PANEL: Color32 = Color32::from_rgb(27, 27, 29);
pub const STRIP: Color32 = Color32::from_rgb(21, 21, 23);
pub const CARD: Color32 = Color32::from_rgb(36, 36, 38);
pub const TRACK: Color32 = Color32::from_rgb(48, 48, 51);
pub const TRACK_FILL: Color32 = Color32::from_rgb(78, 78, 83);
pub const HAIRLINE: Color32 = Color32::from_rgb(58, 58, 61);
pub const CONTROL: Color32 = Color32::from_rgb(58, 58, 62);
pub const CONTROL_HOVER: Color32 = Color32::from_rgb(72, 72, 77);

pub const TEXT: Color32 = Color32::from_rgb(242, 242, 247);
pub const TEXT2: Color32 = Color32::from_rgb(176, 176, 182);
pub const TEXT3: Color32 = Color32::from_rgb(142, 142, 147);

pub const ACCENT: Color32 = Color32::from_rgb(10, 132, 255);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(64, 156, 255);
pub const GOOD: Color32 = Color32::from_rgb(50, 215, 75);
pub const WARN: Color32 = Color32::from_rgb(255, 159, 10);
pub const BAD: Color32 = Color32::from_rgb(255, 105, 97);

pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}
pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Icons (Lucide, ISC licence).
pub mod icon {
    pub const CHEVRON_DOWN: char = '\u{e06d}';
    pub const CHEVRON_RIGHT: char = '\u{e06f}';
    pub const CHECK: char = '\u{e06c}';
    pub const PLUS: char = '\u{e13d}';
    pub const SPARKLES: char = '\u{e412}';
    pub const SUN_DIM: char = '\u{e299}';
    pub const FINGERPRINT: char = '\u{e2cb}';
    pub const CONTRAST: char = '\u{e09d}';
    pub const APERTURE: char = '\u{e040}';
    pub const BLEND: char = '\u{e59c}';
    pub const UNDO: char = '\u{e2a1}';
    pub const REDO: char = '\u{e2a0}';
    pub const ELLIPSIS: char = '\u{e0b6}';
    pub const STAR: char = '\u{e176}';
    pub const FOLDER: char = '\u{e247}';
    pub const SHARE: char = '\u{e155}';
    pub const IMAGES: char = '\u{e5c4}';
    pub const ALERT: char = '\u{e077}';
    pub const SCAN_FACE: char = '\u{e371}';
    pub const WAND: char = '\u{e357}';
    pub const CIRCLE_CHECK: char = '\u{e226}';
    pub const INFO: char = '\u{e0f9}';
    pub const COPY: char = '\u{e09e}';
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let add = |fonts: &mut egui::FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_static(bytes)));
    };
    add(&mut fonts, "inter", include_bytes!("../../assets/fonts/Inter-Regular.ttf"));
    add(&mut fonts, "inter-medium", include_bytes!("../../assets/fonts/Inter-Medium.ttf"));
    add(&mut fonts, "inter-semibold", include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"));
    add(&mut fonts, "lucide", include_bytes!("../../assets/fonts/lucide.ttf"));
    let fallback: Vec<String> = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let with = |first: &str| -> Vec<String> {
        let mut v = vec![first.to_owned()];
        if first != "inter" {
            v.push("inter".to_owned());
        }
        v.extend(fallback.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, with("inter"));
    fonts.families.insert(FontFamily::Name("medium".into()), with("inter-medium"));
    fonts.families.insert(FontFamily::Name("semibold".into()), with("inter-semibold"));
    fonts.families.insert(FontFamily::Name("icons".into()), vec!["lucide".to_owned()]);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = Color32::from_rgb(38, 38, 41);
    v.window_stroke = egui::Stroke::new(1.0, Color32::from_rgb(70, 70, 74));
    v.window_corner_radius = 14.0.into();
    v.menu_corner_radius = 10.0.into();
    v.window_shadow = egui::Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(120) };
    v.popup_shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(110) };
    v.extreme_bg_color = Color32::from_rgb(20, 20, 22);
    v.faint_bg_color = CARD;
    v.selection.bg_fill = Color32::from_rgb(10, 92, 190);
    v.selection.stroke = egui::Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT_HOVER;
    v.override_text_color = Some(TEXT);
    let r: egui::CornerRadius = 7.0.into();
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, HAIRLINE);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.bg_fill = CONTROL;
    v.widgets.inactive.weak_bg_fill = CONTROL;
    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    v.widgets.inactive.corner_radius = r;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, TEXT);
    v.widgets.hovered.bg_fill = CONTROL_HOVER;
    v.widgets.hovered.weak_bg_fill = CONTROL_HOVER;
    v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.expansion = 0.0;
    v.widgets.active.bg_fill = Color32::from_rgb(88, 88, 94);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(88, 88, 94);
    v.widgets.active.bg_stroke = egui::Stroke::NONE;
    v.widgets.active.corner_radius = r;
    v.widgets.active.expansion = 0.0;
    v.widgets.open.bg_fill = CONTROL_HOVER;
    v.widgets.open.weak_bg_fill = CONTROL_HOVER;
    v.widgets.open.corner_radius = r;
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(11.0, 5.0);
        s.spacing.menu_margin = egui::Margin::same(6);
        s.spacing.window_margin = egui::Margin::same(20);
        s.spacing.scroll.bar_width = 7.0;
        s.spacing.scroll.floating = true;
        s.spacing.interact_size.y = 26.0;
        s.interaction.tooltip_delay = 0.6;
        for (style, font) in s.text_styles.iter_mut() {
            font.size = match style {
                egui::TextStyle::Small => 11.5,
                egui::TextStyle::Body | egui::TextStyle::Button => 13.0,
                egui::TextStyle::Monospace => 12.0,
                egui::TextStyle::Heading => 17.0,
                _ => font.size,
            };
        }
    });
}

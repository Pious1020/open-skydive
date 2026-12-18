//! Colours, fonts and egui visuals. Light and dark palettes follow the
//! system appearance: neutral surfaces, soft blue accents, black pill
//! tooltips and round black/white primary buttons.

use egui::{Color32, CornerRadius, FontFamily, FontId, Shadow, Stroke, Visuals};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub surface: Color32,
    pub surface_stroke: Color32,
    pub raised: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub navy: Color32,
    /// Primary round buttons (send/stop): black in light mode, white in dark.
    pub primary: Color32,
    pub on_primary: Color32,
    pub disabled: Color32,
    pub user_bubble: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub hover: Color32,
}

pub const ACCENT: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
pub const SKY: Color32 = Color32::from_rgb(0x60, 0xA5, 0xFA);
pub const NAVY: Color32 = Color32::from_rgb(0x0B, 0x2A, 0x5B);

impl Palette {
    pub fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                surface: Color32::from_rgb(0x21, 0x21, 0x21),
                surface_stroke: Color32::from_white_alpha(24),
                raised: Color32::from_rgb(0x2F, 0x2F, 0x2F),
                text: Color32::from_rgb(0xEC, 0xEC, 0xEC),
                muted: Color32::from_rgb(0x9B, 0x9B, 0x9B),
                faint: Color32::from_rgb(0x6B, 0x6B, 0x6B),
                accent: SKY,
                accent_soft: Color32::from_rgba_unmultiplied(0x3B, 0x82, 0xF6, 46),
                accent_text: Color32::from_rgb(0x93, 0xC5, 0xFD),
                navy: Color32::from_rgb(0x1E, 0x3A, 0x8A),
                primary: Color32::WHITE,
                on_primary: Color32::BLACK,
                disabled: Color32::from_rgb(0x4A, 0x4A, 0x4A),
                user_bubble: Color32::from_rgb(0x30, 0x30, 0x30),
                warn: Color32::from_rgb(0xFB, 0xBF, 0x24),
                warn_soft: Color32::from_rgba_unmultiplied(0xFB, 0xBF, 0x24, 36),
                danger: Color32::from_rgb(0xF8, 0x71, 0x71),
                danger_soft: Color32::from_rgba_unmultiplied(0xF8, 0x71, 0x71, 34),
                hover: Color32::from_white_alpha(18),
            }
        } else {
            Self {
                dark,
                surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                surface_stroke: Color32::from_black_alpha(20),
                raised: Color32::from_rgb(0xF7, 0xF7, 0xF8),
                text: Color32::from_rgb(0x0D, 0x0D, 0x0D),
                muted: Color32::from_rgb(0x6B, 0x6B, 0x6B),
                faint: Color32::from_rgb(0xA3, 0xA3, 0xA3),
                accent: ACCENT,
                accent_soft: Color32::from_rgb(0xE8, 0xF1, 0xFE),
                accent_text: Color32::from_rgb(0x1D, 0x4E, 0xD8),
                navy: NAVY,
                primary: Color32::BLACK,
                on_primary: Color32::WHITE,
                disabled: Color32::from_rgb(0xD7, 0xD7, 0xD7),
                user_bubble: Color32::from_rgb(0xF2, 0xF2, 0xF2),
                warn: Color32::from_rgb(0xD9, 0x77, 0x06),
                warn_soft: Color32::from_rgb(0xFE, 0xF3, 0xC7),
                danger: Color32::from_rgb(0xDC, 0x26, 0x26),
                danger_soft: Color32::from_rgb(0xFE, 0xE2, 0xE2),
                hover: Color32::from_black_alpha(12),
            }
        }
    }

    pub fn shadow(&self) -> Shadow {
        Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_black_alpha(if self.dark { 120 } else { 38 }),
        }
    }
}

pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Use the platform UI font when it can be found, so the app looks native.
pub fn install_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = &[
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/SFNSText.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let data = egui::FontData::from_owned(bytes);
            ctx.add_font(egui::epaint::text::FontInsert::new(
                "system-ui",
                data,
                vec![egui::epaint::text::InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: egui::epaint::text::FontPriority::Highest,
                }],
            ));
            log::info!("using UI font {path}");
            break;
        }
    }
    install_fallback_fonts(ctx);
}

/// Fonts for scripts the UI font lacks (Devanagari, Bengali, Tamil, Arabic,
/// Hebrew, Thai, Chinese, Japanese, Korean…), so a transcript in another
/// language shows as text instead of boxes. Loaded in the background (they
/// are large) and used only for characters the UI font has no glyph for.
fn install_fallback_fonts(ctx: &egui::Context) {
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("fonts".into()).spawn(move || {
        let candidates: &[&str] = &[
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial Unicode.ttf",
            "C:\\Windows\\Fonts\\Nirmala.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        ];
        for path in candidates {
            if let Ok(bytes) = std::fs::read(path) {
                for family in [FontFamily::Proportional, FontFamily::Monospace] {
                    ctx.add_font(egui::epaint::text::FontInsert::new(
                        &format!("fallback-{family:?}"),
                        egui::FontData::from_owned(bytes.clone()),
                        vec![egui::epaint::text::InsertFontFamily {
                            family,
                            priority: egui::epaint::text::FontPriority::Lowest,
                        }],
                    ));
                }
                log::info!("fallback font {path}");
                ctx.request_repaint();
                return;
            }
        }
    });
}

pub fn apply_visuals(ctx: &egui::Context) {
    for dark in [false, true] {
        let p = Palette::for_mode(dark);
        let mut v = if dark { Visuals::dark() } else { Visuals::light() };
        v.window_fill = p.surface;
        v.panel_fill = Color32::TRANSPARENT;
        v.extreme_bg_color = p.raised;
        v.override_text_color = Some(p.text);
        v.selection.bg_fill = p.accent.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, p.accent);
        v.hyperlink_color = p.accent_text;
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(12);
        v.popup_shadow = p.shadow();
        v.text_cursor.stroke = Stroke::new(2.0, p.accent);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
            &mut v.widgets.noninteractive,
        ] {
            w.corner_radius = CornerRadius::same(10);
        }
        v.widgets.inactive.weak_bg_fill = p.raised;
        v.widgets.inactive.bg_fill = p.raised;
        v.widgets.hovered.weak_bg_fill = p.hover;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.surface_stroke);
        let theme = if dark { egui::Theme::Dark } else { egui::Theme::Light };
        ctx.set_visuals_of(theme, v);
        ctx.style_mut_of(theme, |s| {
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
            s.text_styles.insert(egui::TextStyle::Body, body(14.0));
            s.text_styles.insert(egui::TextStyle::Button, body(13.5));
            s.text_styles.insert(egui::TextStyle::Small, body(12.0));
            s.text_styles.insert(egui::TextStyle::Heading, body(17.0));
        });
    }
}

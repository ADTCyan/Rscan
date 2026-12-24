use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Margin, Shadow, Stroke,
    Visuals,
};

#[derive(Debug, Clone, Copy)]
pub struct FluentPalette {
    pub is_dark: bool,
    pub sidebar_bg: Color32,
    pub canvas_bg: Color32,
    pub toolbar_bg: Color32,
    pub card_bg: Color32,
    pub input_bg: Color32,
    pub input_hover_bg: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub danger: Color32,
}

impl FluentPalette {
    pub fn light() -> Self {
        Self {
            is_dark: false,
            sidebar_bg: Color32::from_rgb(243, 243, 243),   // Windows 11 Mica light #F3F3F3
            canvas_bg: Color32::from_rgb(249, 249, 249),    // Right preview surface #F9F9F9
            toolbar_bg: Color32::from_rgb(252, 252, 252),   // Top bar #FCFCFC
            card_bg: Color32::from_rgb(255, 255, 255),      // Pure white control/card
            input_bg: Color32::from_rgb(251, 251, 251),     // Fluent combo/button rest
            input_hover_bg: Color32::from_rgb(245, 245, 245),
            border: Color32::from_rgb(218, 218, 218),       // Crisp 1px control border
            divider: Color32::from_rgb(229, 229, 229),
            text_primary: Color32::from_rgb(26, 26, 26),
            text_secondary: Color32::from_rgb(96, 96, 96),
            accent: Color32::from_rgb(0, 103, 192),         // Windows 11 Accent Blue #0067C0
            accent_text: Color32::WHITE,
            danger: Color32::from_rgb(196, 43, 28),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            sidebar_bg: Color32::from_rgb(32, 32, 32),      // Windows 11 Mica dark #202020
            canvas_bg: Color32::from_rgb(25, 25, 25),       // Right preview surface #191919
            toolbar_bg: Color32::from_rgb(39, 39, 39),      // Top bar #272727
            card_bg: Color32::from_rgb(45, 45, 45),         // Dark card #2D2D2D
            input_bg: Color32::from_rgb(45, 45, 45),        // Fluent dark control rest
            input_hover_bg: Color32::from_rgb(54, 54, 54),
            border: Color32::from_rgb(68, 68, 68),
            divider: Color32::from_rgb(52, 52, 52),
            text_primary: Color32::from_rgb(245, 245, 245),
            text_secondary: Color32::from_rgb(168, 168, 168),
            accent: Color32::from_rgb(76, 194, 255),        // Windows 11 Dark Accent #4CC2FF
            accent_text: Color32::from_rgb(12, 20, 28),
            danger: Color32::from_rgb(255, 153, 164),
        }
    }
}

/// Loads native Windows Segoe UI Variable / Segoe UI font plus Segoe UI Symbol fallback
/// so icons and symbols render crisply without missing-glyph squares.
pub fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_any = false;

    for path in [
        r"C:\Windows\Fonts\SegUIVar.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("segoe_ui".to_owned(), FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "segoe_ui".to_owned());
            loaded_any = true;
            break;
        }
    }

    if let Ok(sym_bytes) = std::fs::read(r"C:\Windows\Fonts\seguisym.ttf") {
        fonts.font_data.insert(
            "segoe_ui_symbol".to_owned(),
            FontData::from_owned(sym_bytes).into(),
        );
        let prop = fonts.families.entry(FontFamily::Proportional).or_default();
        let insert_pos = if loaded_any { 1 } else { 0 };
        prop.insert(insert_pos, "segoe_ui_symbol".to_owned());
        loaded_any = true;
    }

    if loaded_any {
        ctx.set_fonts(fonts);
    }
}

pub fn apply_fluent_theme(ctx: &egui::Context, dark: bool) -> FluentPalette {
    let pal = if dark {
        FluentPalette::dark()
    } else {
        FluentPalette::light()
    };

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.combo_height = 240.0;
    style.spacing.window_margin = Margin::same(12);

    let mut visuals = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    let radius = CornerRadius::same(5);
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.panel_fill = pal.sidebar_bg;
    visuals.window_fill = pal.card_bg;
    visuals.extreme_bg_color = pal.input_bg;
    visuals.faint_bg_color = pal.canvas_bg;
    visuals.override_text_color = Some(pal.text_primary);
    visuals.hyperlink_color = pal.accent;

    visuals.selection.bg_fill = pal.accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.accent_text);

    // Non-interactive widgets
    visuals.widgets.noninteractive.bg_fill = pal.card_bg;
    visuals.widgets.noninteractive.weak_bg_fill = pal.card_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.divider);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.noninteractive.corner_radius = radius;

    // Inactive controls (Dropdowns, Secondary Buttons, Sliders)
    visuals.widgets.inactive.bg_fill = pal.input_bg;
    visuals.widgets.inactive.weak_bg_fill = pal.input_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.corner_radius = radius;

    // Hovered controls
    visuals.widgets.hovered.bg_fill = pal.input_hover_bg;
    visuals.widgets.hovered.weak_bg_fill = pal.input_hover_bg;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.hovered.corner_radius = radius;

    // Active / pressed controls
    visuals.widgets.active.bg_fill = pal.input_hover_bg;
    visuals.widgets.active.weak_bg_fill = pal.input_hover_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, pal.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.active.corner_radius = radius;

    // Open menu / combo
    visuals.widgets.open.bg_fill = pal.input_hover_bg;
    visuals.widgets.open.weak_bg_fill = pal.input_hover_bg;
    visuals.widgets.open.bg_stroke = Stroke::new(1.2_f32, pal.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.open.corner_radius = radius;

    visuals.popup_shadow = Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 110 } else { 38 }),
    };

    style.visuals = visuals;
    ctx.set_style(style);

    pal
}

/// Generates a crisp 32x32 RGBA application icon representing a document scanner.
pub fn build_scanner_icon() -> egui::IconData {
    let w = 32usize;
    let h = 32usize;
    let mut rgba = vec![0u8; w * h * 4];

    let mut set_px = |x: usize, y: usize, r: u8, g: u8, b: u8, a: u8| {
        if x < w && y < h {
            let idx = (y * w + x) * 4;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = a;
        }
    };

    // Rounded blue scanner base + white document sheet + glowing cyan scan beam
    for y in 3..29 {
        for x in 3..29 {
            // Rounded corners check
            let dx = if x < 6 { 6 - x } else if x > 25 { x - 25 } else { 0 };
            let dy = if y < 6 { 6 - y } else if y > 25 { y - 25 } else { 0 };
            if dx * dx + dy * dy > 10 {
                continue;
            }
            // Windows Fluent blue body
            set_px(x, y, 0, 103, 192, 255);
        }
    }

    // Document paper inside scanner glass
    for y in 6..24 {
        for x in 8..24 {
            set_px(x, y, 248, 250, 252, 255);
        }
    }

    // Document text lines
    for row in [9usize, 12, 18, 21] {
        for x in 10..22 {
            set_px(x, row, 165, 180, 198, 255);
        }
    }

    // Bright cyan scanner light bar across middle
    for y in 14..16 {
        for x in 5..27 {
            set_px(x, y, 76, 212, 255, 255);
        }
    }

    egui::IconData {
        rgba,
        width: w as u32,
        height: h as u32,
    }
}

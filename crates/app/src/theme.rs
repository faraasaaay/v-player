use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, SharedString, px, rgb};

pub const DEFAULT_ACCENT_HEX: &str = "#D37918";

/// Curated accent swatches inspired by the VLC Redesign Figma palette.
pub const ACCENT_SWATCHES: [(&str, &str); 9] = [
    ("Orange", "#D37918"),
    ("Coral", "#C44D36"),
    ("Amber", "#B89B2D"),
    ("Green", "#2F8F46"),
    ("Teal", "#1F8FA6"),
    ("Blue", "#2B69C9"),
    ("Purple", "#7C4BD1"),
    ("Pink", "#C44A8E"),
    ("Silver", "#A3A3A3"),
];

/// Warm charcoal dark palette with a customizable accent color.
#[derive(Clone, Copy)]
pub struct PlayerPalette {
    pub video_surround: Hsla,
    pub window_deep: Hsla,
    pub window_bg: Hsla,
    pub title_bar: Hsla,
    pub sidebar_bg: Hsla,
    pub panel: Hsla,
    pub popover: Hsla,
    pub panel_border: Hsla,
    pub border_bright: Hsla,
    pub raised: Hsla,
    pub track: Hsla,
    pub text: Hsla,
    pub body_text: Hsla,
    pub secondary_text: Hsla,
    pub tertiary_text: Hsla,
    pub accent: Hsla,
    pub accent_dim: Hsla,
    pub accent_bg: Hsla,
    pub accent_fg: Hsla,
    pub downloaded: Hsla,
    pub warning: Hsla,
    pub played: Hsla,
}

impl Default for PlayerPalette {
    fn default() -> Self {
        Self::from_accent(DEFAULT_ACCENT_HEX)
    }
}

impl PlayerPalette {
    /// Builds the full dark palette deriving accent shades from `accent_hex`.
    pub fn from_accent(accent_hex: &str) -> Self {
        let base_rgb = parse_hex_rgb(accent_hex).unwrap_or(0xD37918);
        let dim_rgb = scale_rgb(base_rgb, 0.80);
        let tint_rgb = blend_rgb(0x0E0E0E, base_rgb, 0.22);
        let accent_fg = if relative_luminance(base_rgb) > 0.36 {
            rgb(0x0A0A0A).into()
        } else {
            rgb(0xFFFFFF).into()
        };

        Self {
            video_surround: rgb(0x000000).into(),
            window_deep: rgb(0x090909).into(),
            window_bg: rgb(0x0E0E0E).into(),
            title_bar: rgb(0x111111).into(),
            sidebar_bg: rgb(0x151515).into(),
            panel: rgb(0x191919).into(),
            popover: rgb(0x1B1B1B).into(),
            panel_border: rgb(0x262626).into(),
            border_bright: rgb(0x373737).into(),
            raised: rgb(0x222222).into(),
            track: rgb(0x2A2A2A).into(),
            text: rgb(0xEAEAEA).into(),
            body_text: rgb(0xC6C6C6).into(),
            secondary_text: rgb(0x969696).into(),
            tertiary_text: rgb(0x6B6B6B).into(),
            accent: rgb(base_rgb).into(),
            accent_dim: rgb(dim_rgb).into(),
            accent_bg: rgb(tint_rgb).into(),
            accent_fg,
            downloaded: rgb(0x4F93C4).into(),
            warning: rgb(0xD9A23D).into(),
            played: rgb(0xFFFFFF).into(),
        }
    }
}

/// Parses `#RGB`, `RGB`, `#RRGGBB`, or `RRGGBB` into a 24-bit `0xRRGGBB` integer.
pub fn parse_hex_rgb(input: &str) -> Option<u32> {
    let trimmed = input.trim().trim_start_matches('#');
    match trimmed.len() {
        3 => {
            let mut full = String::with_capacity(6);
            for ch in trimmed.chars() {
                if !ch.is_ascii_hexdigit() {
                    return None;
                }
                full.push(ch);
                full.push(ch);
            }
            u32::from_str_radix(&full, 16).ok()
        }
        6 => {
            if !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(trimmed, 16).ok()
        }
        _ => None,
    }
}

/// Formats a 24-bit RGB integer as uppercase `#RRGGBB`.
pub fn format_hex_rgb(rgb_val: u32) -> String {
    format!("#{:06X}", rgb_val & 0xFF_FFFF)
}

fn scale_rgb(rgb_val: u32, factor: f32) -> u32 {
    let r = (((rgb_val >> 16) & 0xFF) as f32 * factor).clamp(0.0, 255.0) as u32;
    let g = (((rgb_val >> 8) & 0xFF) as f32 * factor).clamp(0.0, 255.0) as u32;
    let b = ((rgb_val & 0xFF) as f32 * factor).clamp(0.0, 255.0) as u32;
    (r << 16) | (g << 8) | b
}

fn blend_rgb(bg: u32, fg: u32, alpha: f32) -> u32 {
    let mix = |a: u32, b: u32| -> u32 {
        (a as f32 * (1.0 - alpha) + b as f32 * alpha).clamp(0.0, 255.0) as u32
    };
    let r = mix((bg >> 16) & 0xFF, (fg >> 16) & 0xFF);
    let g = mix((bg >> 8) & 0xFF, (fg >> 8) & 0xFF);
    let b = mix(bg & 0xFF, fg & 0xFF);
    (r << 16) | (g << 8) | b
}

fn relative_luminance(rgb_val: u32) -> f32 {
    let ch = |shift: u32| -> f32 {
        let s = ((rgb_val >> shift) & 0xFF) as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

/// Applies the warm dark theme with the chosen accent so all `gpui-kit` widgets match.
pub fn apply_player_theme(accent_hex: &str, cx: &mut App) {
    let palette = PlayerPalette::from_accent(accent_hex);
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.mode = ThemeMode::Dark;
        theme.font_family = SharedString::from("Segoe UI Variable");
        theme.font_size = px(14.);
        theme.radius = px(6.);
        theme.radius_lg = px(10.);
        theme.shadow = false;

        // Core surfaces & text
        theme.colors.background = palette.window_bg;
        theme.colors.foreground = palette.text;
        theme.colors.muted = palette.panel;
        theme.colors.muted_foreground = palette.secondary_text;
        theme.colors.secondary = palette.panel;
        theme.colors.secondary_foreground = palette.text;
        theme.colors.accent = palette.raised;
        theme.colors.accent_foreground = palette.text;
        theme.colors.border = palette.panel_border;
        theme.colors.input = palette.border_bright;
        theme.colors.ring = palette.accent;
        theme.colors.popover = palette.popover;
        theme.colors.popover_foreground = palette.text;
        theme.colors.primary = palette.accent;
        theme.colors.primary_foreground = palette.accent_fg;
        theme.colors.warning = palette.warning;

        // Chrome & interactive tokens
        theme.colors.title_bar = palette.title_bar;
        theme.colors.title_bar_border = palette.panel_border;
        theme.colors.button_foreground = palette.text;
        theme.colors.slider_bar = palette.accent;
        theme.colors.slider_thumb = palette.accent;
    });
}

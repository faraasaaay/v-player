use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, SharedString, px, rgb};

/// Domain palette matching the quiet neutral design spec in `plan.md` Section 9.
#[derive(Clone, Copy)]
pub struct PlayerPalette {
    pub video_surround: Hsla,
    pub window_bg: Hsla,
    pub title_bar: Hsla,
    pub panel: Hsla,
    pub panel_border: Hsla,
    pub raised: Hsla,
    pub track: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub downloaded: Hsla,
    pub warning: Hsla,
    pub played: Hsla,
    pub play_button_fg: Hsla,
}

impl Default for PlayerPalette {
    fn default() -> Self {
        Self {
            video_surround: rgb(0x000000).into(),
            window_bg: rgb(0x0E0E0E).into(),
            title_bar: rgb(0x141414).into(),
            panel: rgb(0x1B1B1B).into(),
            panel_border: rgb(0x2F2F2F).into(),
            raised: rgb(0x2C2C2C).into(),
            track: rgb(0x454545).into(),
            text: rgb(0xF0F0F0).into(),
            secondary_text: rgb(0xA6A6A6).into(),
            downloaded: rgb(0x4F93C4).into(),
            warning: rgb(0xD9A23D).into(),
            played: rgb(0xFFFFFF).into(),
            play_button_fg: rgb(0x0A0A0A).into(),
        }
    }
}

/// Applies the neutral dark theme so every `gpui-kit` control has crisp contrast.
pub fn apply_player_theme(cx: &mut App) {
    let palette = PlayerPalette::default();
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
        theme.colors.input = palette.panel_border;
        theme.colors.ring = palette.downloaded;
        theme.colors.popover = palette.panel;
        theme.colors.popover_foreground = palette.text;
        theme.colors.primary = palette.downloaded;
        theme.colors.primary_foreground = palette.text;
        theme.colors.warning = palette.warning;

        // Chrome & interactive tokens (keeps TitleBar, Button, and Slider legible)
        theme.colors.title_bar = palette.title_bar;
        theme.colors.title_bar_border = palette.panel_border;
        theme.colors.button_foreground = palette.text;
        theme.colors.slider_bar = palette.played;
        theme.colors.slider_thumb = palette.played;
    });
}

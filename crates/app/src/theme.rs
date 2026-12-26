use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, SharedString, px, rgb};

/// Domain palette matching the quiet neutral design spec in `plan.md` Section 9.
#[derive(Clone, Copy)]
pub struct PlayerPalette {
    pub video_surround: Hsla,
    pub panel: Hsla,
    pub raised: Hsla,
    pub text: Hsla,
    pub secondary_text: Hsla,
    pub downloaded: Hsla,
    pub warning: Hsla,
    pub played: Hsla,
}

impl Default for PlayerPalette {
    fn default() -> Self {
        Self {
            video_surround: rgb(0x000000).into(),
            panel: rgb(0x1C1C1C).into(),
            raised: rgb(0x2A2A2A).into(),
            text: rgb(0xEEEEEE).into(),
            secondary_text: rgb(0xA3A3A3).into(),
            downloaded: rgb(0x4F93C4).into(),
            warning: rgb(0xD9A23D).into(),
            played: rgb(0xFFFFFF).into(),
        }
    }
}

/// Applies the neutral dark theme so gpui-kit controls stay quiet around the picture.
pub fn apply_player_theme(cx: &mut App) {
    let palette = PlayerPalette::default();
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.mode = ThemeMode::Dark;
        theme.font_family = SharedString::from("Segoe UI Variable");
        theme.font_size = px(14.);
        theme.radius = px(4.);
        theme.radius_lg = px(6.);
        theme.shadow = false;
        theme.colors.background = palette.video_surround;
        theme.colors.foreground = palette.text;
        theme.colors.muted = palette.panel;
        theme.colors.muted_foreground = palette.secondary_text;
        theme.colors.secondary = palette.panel;
        theme.colors.secondary_foreground = palette.text;
        theme.colors.accent = palette.raised;
        theme.colors.accent_foreground = palette.text;
        theme.colors.border = palette.raised;
        theme.colors.popover = palette.panel;
        theme.colors.popover_foreground = palette.text;
        theme.colors.primary = palette.downloaded;
        theme.colors.primary_foreground = palette.text;
        theme.colors.warning = palette.warning;
    });
}

// Hide the console window on Windows release builds; keep it in debug builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod player_view;
mod sleep_guard;
mod theme;
mod updater;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    AppContext, Bounds, TaskExt, WindowBounds, WindowOptions, application, assets, init,
    open_window, px, size,
};
use player_view::{PlayerView, bind_shortcuts};
use theme::apply_player_theme;

fn main() {
    // Velopack must run before anything else so install/update hooks exit cleanly.
    #[cfg(target_os = "windows")]
    velopack::VelopackApp::build().run();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let initial_source = std::env::args().nth(1);

    // Embed the complete Lucide SVG catalog (`AllAssets`) so all media icons render.
    application().with_assets(assets::AllAssets).run(move |cx| {
        init(cx);
        let initial_accent = v_player_store::Store::load()
            .settings()
            .accent_color
            .clone();
        apply_player_theme(&initial_accent, cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(1280.), px(760.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(640.), px(420.))),
            titlebar: Some(TitleBar::title_bar_options()),
            ..Default::default()
        };

        open_window(options, cx, move |window, cx| {
            cx.new(|cx| PlayerView::new(initial_source, window, cx))
        })
        .detach_and_log_err(cx);
    });
}

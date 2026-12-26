mod player_view;
mod theme;

use gpui_kit::{
    AppContext, Bounds, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, application, assets,
    init, open_window, px, size,
};
use player_view::{PlayerView, bind_shortcuts};
use theme::apply_player_theme;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let initial_source = std::env::args().nth(1);

    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        apply_player_theme(cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(1280.), px(760.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("v-player".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let source = initial_source.clone();
        open_window(options, cx, move |window, cx| {
            cx.new(|cx| PlayerView::new(source.clone(), window, cx))
        })
        .detach_and_log_err(cx);
    });
}

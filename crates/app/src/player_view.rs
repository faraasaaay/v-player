use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, IconName, Sizable, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Bounds, Context, ElementId, Entity, FocusHandle, Focusable, ImageSource,
    InteractiveElement, IntoElement, KeyBinding, ObjectFit, ParentElement, PathPromptOptions,
    Pixels, Render, RenderImage, SharedString, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, Window, actions, div, img, px, relative,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use v_player_core::{MpvPlayer, Player, PlayerEvent};
use v_player_store::RecentItem;
use v_player_surface::{CpuFrame, SurfaceBackend};

use crate::theme::PlayerPalette;

actions!(
    v_player,
    [
        TogglePause,
        SeekBack,
        SeekForward,
        ToggleMute,
        OpenFile,
        FocusUrl,
    ]
);

/// Registers global keyboard shortcuts for playback control.
pub fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePause, Some("PlayerView")),
        KeyBinding::new("left", SeekBack, Some("PlayerView")),
        KeyBinding::new("right", SeekForward, Some("PlayerView")),
        KeyBinding::new("m", ToggleMute, Some("PlayerView")),
        KeyBinding::new("ctrl-o", OpenFile, Some("PlayerView")),
        KeyBinding::new("ctrl-l", FocusUrl, Some("PlayerView")),
    ]);
}

pub struct PlayerView {
    player: Option<MpvPlayer>,
    backend: Option<SurfaceBackend>,
    hwdec_active: Option<String>,
    api_version: Option<(u16, u16)>,
    error_message: Option<SharedString>,

    title: Option<SharedString>,
    has_media: bool,
    paused: bool,
    position_secs: f64,
    duration_secs: f64,
    volume: f64,
    muted: bool,
    video_size: Option<(u32, u32)>,

    current_frame: Option<Arc<RenderImage>>,
    retired_frames: Vec<Arc<RenderImage>>,
    last_pointer_move: Instant,
    controls_visible: bool,
    last_surface_size: (u32, u32),

    url_input: Entity<InputState>,
    volume_slider: Entity<SliderState>,
    focus_handle: FocusHandle,
    recent_items: Vec<RecentItem>,

    _subscriptions: Vec<Subscription>,
    _poll_task: Task<()>,
}

impl PlayerView {
    pub fn new(
        initial_source: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste a stream URL or local path and press Enter")
        });
        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(150.0)
                .step(1.0)
                .default_value(100.0)
        });
        let focus_handle = cx.focus_handle();

        let (player, backend, error_message) = match MpvPlayer::spawn(1280, 720) {
            Ok(p) => {
                let b = p.backend();
                (Some(p), Some(b), None)
            }
            Err(err) => (
                None,
                None,
                Some(SharedString::from(format!(
                    "Playback engine could not start. {err}"
                ))),
            ),
        };

        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe(&url_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let value = input.read(cx).value().trim().to_string();
                    if !value.is_empty() {
                        this.open_source(value, cx);
                    }
                }
            }),
        );
        subscriptions.push(
            cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
                let (SliderEvent::Change(val) | SliderEvent::Release(val)) = event;
                let next = f64::from(val.start());
                this.volume = next;
                if let Some(player) = &this.player {
                    let _ = player.set_volume(next);
                }
                cx.notify();
            }),
        );

        let poll_task = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let should_continue = weak
                    .update(cx, |this, cx| {
                        this.tick(cx);
                    })
                    .is_ok();
                if !should_continue {
                    break;
                }
            }
        });

        let mut view = Self {
            player,
            backend,
            hwdec_active: None,
            api_version: None,
            error_message,
            title: None,
            has_media: false,
            paused: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 100.0,
            muted: false,
            video_size: None,
            current_frame: None,
            retired_frames: Vec::new(),
            last_pointer_move: Instant::now(),
            controls_visible: true,
            last_surface_size: (1280, 720),
            url_input,
            volume_slider,
            focus_handle,
            recent_items: Vec::new(),
            _subscriptions: subscriptions,
            _poll_task: poll_task,
        };

        if let Some(src) = initial_source {
            view.open_source(src, cx);
        }

        view
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;

        if let Some(player) = &self.player {
            for event in player.poll_events() {
                dirty = true;
                match event {
                    PlayerEvent::BackendReady {
                        backend,
                        api_version,
                    } => {
                        self.backend = Some(backend);
                        self.api_version = Some(api_version);
                    }
                    PlayerEvent::FileLoaded { title } => {
                        self.has_media = true;
                        self.error_message = None;
                        if !title.is_empty() {
                            self.title = Some(SharedString::from(title));
                        }
                    }
                    PlayerEvent::Ended { error } => {
                        if let Some(err) = error {
                            self.error_message = Some(SharedString::from(format!(
                                "Playback stopped: {err}. Check the file or link and try again."
                            )));
                        }
                    }
                    PlayerEvent::Position(pos) => self.position_secs = pos,
                    PlayerEvent::Duration(dur) => self.duration_secs = dur,
                    PlayerEvent::Paused(paused) => self.paused = paused,
                    PlayerEvent::Volume(vol) => self.volume = vol,
                    PlayerEvent::Muted(muted) => self.muted = muted,
                    PlayerEvent::VideoSize { width, height } => {
                        self.video_size = Some((width, height));
                    }
                    PlayerEvent::HwdecActive(hw) => self.hwdec_active = hw,
                    PlayerEvent::Error(err) => {
                        self.error_message = Some(SharedString::from(err));
                    }
                }
            }

            if let Some(frame) = player.take_latest_frame() {
                if let Some(next_img) = frame_to_render_image(frame) {
                    if let Some(prev) = self.current_frame.replace(next_img) {
                        self.retired_frames.push(prev);
                    }
                    dirty = true;
                }
            }
        }

        // Auto-hide controls after 2 seconds of pointer inactivity during active playback.
        let should_show = !self.has_media
            || self.paused
            || self.last_pointer_move.elapsed() < Duration::from_secs(2);
        if should_show != self.controls_visible {
            self.controls_visible = should_show;
            dirty = true;
        }

        if dirty {
            cx.notify();
        }
    }

    fn open_source(&mut self, source: String, cx: &mut Context<Self>) {
        let Some(player) = &self.player else {
            self.error_message = Some(SharedString::from(
                "libmpv-2.dll is not loaded. Run scripts/fetch-libmpv.ps1 or place libmpv-2.dll next to v-player.exe.",
            ));
            cx.notify();
            return;
        };

        let label = std::path::Path::new(&source)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| source.clone());
        self.title = Some(SharedString::from(label.clone()));
        self.error_message = None;
        self.has_media = true;
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;

        self.recent_items.retain(|item| item.source != source);
        self.recent_items.insert(
            0,
            RecentItem {
                source: source.clone(),
                title: label,
                position_secs: 0.0,
                duration_secs: 0.0,
            },
        );
        self.recent_items.truncate(10);

        if let Err(err) = player.load(source) {
            self.error_message = Some(SharedString::from(format!("Could not open media: {err}")));
        }
        cx.notify();
    }

    fn prompt_open_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open video".into()),
        });
        cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let source = path.to_string_lossy().into_owned();
            let _ = weak.update(cx, |this, cx| {
                this.open_source(source, cx);
            });
        })
        .detach();
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            let _ = player.toggle_pause();
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_seek_back(&mut self, _: &SeekBack, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            let _ = player.seek_relative(-5.0);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_seek_forward(&mut self, _: &SeekForward, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            let _ = player.seek_relative(5.0);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_toggle_mute(&mut self, _: &ToggleMute, _: &mut Window, cx: &mut Context<Self>) {
        let next = !self.muted;
        self.muted = next;
        if let Some(player) = &self.player {
            let _ = player.set_muted(next);
        }
        cx.notify();
    }

    fn on_open_file(&mut self, _: &OpenFile, _: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open_file(cx);
    }

    fn on_focus_url(&mut self, _: &FocusUrl, window: &mut Window, cx: &mut Context<Self>) {
        self.url_input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
    }

    fn sync_surface_size(&mut self, bounds: Bounds<Pixels>) {
        let w = f32::from(bounds.size.width).round().max(16.0) as u32;
        let h = f32::from(bounds.size.height).round().max(16.0) as u32;
        if (w, h) != self.last_surface_size {
            self.last_surface_size = (w, h);
            if let Some(player) = &self.player {
                player.resize_surface(w, h);
            }
        }
    }

    fn render_start_screen(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .px_8()
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .w(px(560.))
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(palette.text)
                            .child("Open a video or stream"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.url_input)))
                            .child(
                                Button::new("open-file-start")
                                    .icon(IconName::FolderOpen)
                                    .label("Open file")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.prompt_open_file(cx);
                                    })),
                            ),
                    )
                    .when(!self.recent_items.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .mt_4()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.secondary_text)
                                        .child("Recent"),
                                )
                                .children(self.recent_items.iter().cloned().map(|item| {
                                    let id = ElementId::Name(SharedString::from(format!(
                                        "recent-{}",
                                        item.source
                                    )));
                                    let source = item.source.clone();
                                    h_flex()
                                        .id(id)
                                        .px_2()
                                        .py_1()
                                        .rounded(px(4.))
                                        .justify_between()
                                        .hover(|s| s.bg(palette.raised))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_source(source.clone(), cx);
                                        }))
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .text_color(palette.text)
                                                .truncate()
                                                .child(item.title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(palette.secondary_text)
                                                .child(format_time(item.position_secs)),
                                        )
                                })),
                        )
                    }),
            )
    }

    fn render_controls(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        let ratio = if self.duration_secs > 0.0 {
            (self.position_secs / self.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let duration = self.duration_secs;
        let play_icon = if self.paused {
            IconName::Play
        } else {
            IconName::Pause
        };
        let backend_label = match (&self.backend, &self.hwdec_active) {
            (Some(SurfaceBackend::D3d11), Some(hw)) => format!("D3D11 / {hw}"),
            (Some(SurfaceBackend::D3d11), None) => "D3D11 / sw".to_string(),
            (Some(SurfaceBackend::Software), _) => "SW".to_string(),
            (None, _) => "No engine".to_string(),
        };

        v_flex()
            .w_full()
            .bg(palette.panel)
            .px_4()
            .py_2()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(52.))
                            .text_size(px(12.))
                            .text_color(palette.text)
                            .child(format_time(self.position_secs)),
                    )
                    .child(
                        div()
                            .id("seek-bar")
                            .flex_1()
                            .h(px(16.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_mouse_down(
                                gpui_kit::MouseButton::Left,
                                cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                                    if duration <= 0.0 {
                                        return;
                                    }
                                    let width =
                                        this.last_surface_size.0.saturating_sub(136).max(1) as f32;
                                    let x = (f32::from(ev.position.x) - 68.0).clamp(0.0, width);
                                    let target = f64::from(x / width) * duration;
                                    if let Some(player) = &this.player {
                                        let _ = player.seek_absolute(target);
                                    }
                                    this.position_secs = target;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.))
                                    .bg(palette.raised)
                                    .relative()
                                    .child(div().h_full().w(relative(ratio)).bg(palette.played)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(52.))
                            .text_size(px(12.))
                            .text_color(palette.secondary_text)
                            .child(format_time(self.duration_secs)),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("play-pause")
                                    .ghost()
                                    .small()
                                    .icon(play_icon)
                                    .tooltip("Play / Pause (Space)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(player) = &this.player {
                                            let _ = player.toggle_pause();
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("open-file-bar")
                                    .ghost()
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .tooltip("Open file (Ctrl+O)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.prompt_open_file(cx);
                                    })),
                            )
                            .child(div().w(px(110.)).child(Slider::new(&self.volume_slider)))
                            .child(
                                div()
                                    .w(px(38.))
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .child(if self.muted {
                                        "Mute".to_string()
                                    } else {
                                        format!("{}%", self.volume.round() as i32)
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .child(match self.video_size {
                                        Some((w, h)) => format!("{w}x{h}"),
                                        None => String::new(),
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .child(backend_label),
                            ),
                    ),
            )
    }
}

impl Focusable for PlayerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.retired_frames.drain(..) {
            cx.drop_image(old, Some(window));
        }
        self.sync_surface_size(window.bounds());
        let palette = PlayerPalette::default();
        let title = self
            .title
            .clone()
            .unwrap_or_else(|| SharedString::from("v-player"));

        v_flex()
            .id("player-root")
            .key_context("PlayerView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_seek_back))
            .on_action(cx.listener(Self::on_seek_forward))
            .on_action(cx.listener(Self::on_toggle_mute))
            .on_action(cx.listener(Self::on_open_file))
            .on_action(cx.listener(Self::on_focus_url))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                this.last_pointer_move = Instant::now();
                if !this.controls_visible {
                    this.controls_visible = true;
                    cx.notify();
                }
            }))
            .size_full()
            .bg(palette.video_surround)
            .child(
                TitleBar::new().bg(palette.panel).child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .truncate()
                        .child(title),
                ),
            )
            .when_some(self.error_message.clone(), |el, msg| {
                el.child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_2()
                        .bg(palette.panel)
                        .border_b_1()
                        .border_color(palette.warning)
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(palette.warning)
                                .child(msg),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .relative()
                    .bg(palette.video_surround)
                    .child(if !self.has_media {
                        self.render_start_screen(cx).into_any_element()
                    } else if let Some(frame) = self.current_frame.clone() {
                        div()
                            .id("video-stage")
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(player) = &this.player {
                                    let _ = player.toggle_pause();
                                }
                                this.last_pointer_move = Instant::now();
                                this.controls_visible = true;
                                cx.notify();
                            }))
                            .child(
                                img(ImageSource::Render(frame))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.))
                            .text_color(palette.secondary_text)
                            .child("Loading video...")
                            .into_any_element()
                    }),
            )
            .when(self.has_media && self.controls_visible, |el| {
                el.child(self.render_controls(cx))
            })
    }
}

fn frame_to_render_image(frame: CpuFrame) -> Option<Arc<RenderImage>> {
    let rgba = RgbaImage::from_raw(frame.width, frame.height, frame.pixels)?;
    Some(Arc::new(RenderImage::new(SmallVec::from_buf([
        Frame::new(rgba),
    ]))))
}

fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_string();
    }
    let total = seconds.floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

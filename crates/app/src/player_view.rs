use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Bounds, Context, ElementId, Entity, ExternalPaths, FocusHandle, Focusable,
    FontWeight, ImageSource, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement, PathPromptOptions, Pixels, Render,
    RenderImage, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, Task, Window, actions, canvas, div, img, px, relative,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use v_player_core::{MpvPlayer, Player, PlayerEvent, TrackInfo, TrackKind};
use v_player_store::RecentItem;
use v_player_surface::{CpuFrame, SurfaceBackend};

use crate::theme::PlayerPalette;
use crate::updater::{UpdateState, Updater};

actions!(
    v_player,
    [
        TogglePause,
        SeekBack,
        SeekForward,
        SeekBackLarge,
        SeekForwardLarge,
        VolumeUp,
        VolumeDown,
        SpeedDown,
        SpeedUp,
        ToggleMute,
        ToggleFullscreen,
        ExitFullscreen,
        OpenFile,
        FocusUrl,
        ToggleAudioPanel,
        ToggleSubtitlesPanel,
        ToggleInfoPanel,
    ]
);

/// Registers keyboard shortcuts for playback and window control.
pub fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("space", TogglePause, Some("PlayerView")),
        KeyBinding::new("left", SeekBack, Some("PlayerView")),
        KeyBinding::new("right", SeekForward, Some("PlayerView")),
        KeyBinding::new("shift-left", SeekBackLarge, Some("PlayerView")),
        KeyBinding::new("shift-right", SeekForwardLarge, Some("PlayerView")),
        KeyBinding::new("up", VolumeUp, Some("PlayerView")),
        KeyBinding::new("down", VolumeDown, Some("PlayerView")),
        KeyBinding::new("[", SpeedDown, Some("PlayerView")),
        KeyBinding::new("]", SpeedUp, Some("PlayerView")),
        KeyBinding::new("m", ToggleMute, Some("PlayerView")),
        KeyBinding::new("f", ToggleFullscreen, Some("PlayerView")),
        KeyBinding::new("escape", ExitFullscreen, Some("PlayerView")),
        KeyBinding::new("ctrl-o", OpenFile, Some("PlayerView")),
        KeyBinding::new("ctrl-l", FocusUrl, Some("PlayerView")),
        KeyBinding::new("a", ToggleAudioPanel, Some("PlayerView")),
        KeyBinding::new("s", ToggleSubtitlesPanel, Some("PlayerView")),
        KeyBinding::new("c", ToggleSubtitlesPanel, Some("PlayerView")),
        KeyBinding::new("i", ToggleInfoPanel, Some("PlayerView")),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidePanel {
    Audio,
    Subtitles,
    Info,
}

const SPEED_PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

pub struct PlayerView {
    player: Option<MpvPlayer>,
    backend: Option<SurfaceBackend>,
    hwdec_active: Option<String>,
    api_version: Option<(u16, u16)>,
    error_message: Option<SharedString>,

    title: Option<SharedString>,
    has_media: bool,
    paused: bool,
    eof_reached: bool,
    position_secs: f64,
    duration_secs: f64,
    volume: f64,
    muted: bool,
    speed: f64,
    audio_delay_secs: f64,
    sub_delay_secs: f64,
    tracks: Vec<TrackInfo>,
    active_panel: Option<SidePanel>,
    hud_message: Option<(String, Instant)>,
    video_size: Option<(u32, u32)>,

    current_frame: Option<Arc<RenderImage>>,
    retired_frames: Vec<Arc<RenderImage>>,
    last_pointer_move: Instant,
    controls_visible: bool,
    last_surface_size: (u32, u32),
    seek_bar_bounds: Rc<Cell<Bounds<Pixels>>>,
    seek_hovered: bool,
    seek_dragging: bool,
    seek_hover_ratio: Option<f32>,

    updater: Updater,
    update_state: UpdateState,
    auto_update_checked: bool,
    started_at: Instant,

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
                .placeholder("Paste a stream URL or local file path and press Enter")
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
                if next > 0.0 && this.muted {
                    this.muted = false;
                    if let Some(player) = &this.player {
                        let _ = player.set_muted(false);
                    }
                }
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
            eof_reached: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            audio_delay_secs: 0.0,
            sub_delay_secs: 0.0,
            tracks: Vec::new(),
            active_panel: None,
            hud_message: None,
            video_size: None,
            current_frame: None,
            retired_frames: Vec::new(),
            last_pointer_move: Instant::now(),
            controls_visible: true,
            last_surface_size: (1280, 720),
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_hovered: false,
            seek_dragging: false,
            seek_hover_ratio: None,
            updater: Updater::spawn(),
            update_state: UpdateState::Idle,
            auto_update_checked: false,
            started_at: Instant::now(),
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

        // Defer automatic update check by 2 seconds so launch stays instant.
        if !self.auto_update_checked && self.started_at.elapsed() >= Duration::from_secs(2) {
            self.auto_update_checked = true;
            self.updater.check_now();
        }

        for state in self.updater.poll_states() {
            self.update_state = state;
            dirty = true;
        }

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
                    PlayerEvent::EofReached(eof) => self.eof_reached = eof,
                    PlayerEvent::Position(pos) if !self.seek_dragging => self.position_secs = pos,
                    PlayerEvent::Position(_) => {}
                    PlayerEvent::Duration(dur) => self.duration_secs = dur,
                    PlayerEvent::Paused(paused) => self.paused = paused,
                    PlayerEvent::Volume(vol) => self.volume = vol,
                    PlayerEvent::Muted(muted) => self.muted = muted,
                    PlayerEvent::Speed(speed) => self.speed = speed,
                    PlayerEvent::AudioDelay(delay) => self.audio_delay_secs = delay,
                    PlayerEvent::SubDelay(delay) => self.sub_delay_secs = delay,
                    PlayerEvent::TracksChanged(tracks) => self.tracks = tracks,
                    PlayerEvent::VideoSize { width, height } => {
                        self.video_size = Some((width, height));
                    }
                    PlayerEvent::HwdecActive(hw) => self.hwdec_active = hw,
                    PlayerEvent::Error(err) => {
                        self.error_message = Some(SharedString::from(err));
                    }
                }
            }

            if let Some(frame) = player.take_latest_frame()
                && let Some(next_img) = frame_to_render_image(frame)
            {
                if let Some(prev) = self.current_frame.replace(next_img) {
                    self.retired_frames.push(prev);
                }
                dirty = true;
            }
        }

        if let Some((_, shown_at)) = &self.hud_message
            && shown_at.elapsed() >= Duration::from_millis(1200)
        {
            self.hud_message = None;
            dirty = true;
        }

        let should_show = !self.has_media
            || self.paused
            || self.seek_dragging
            || self.seek_hovered
            || self.active_panel.is_some()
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
                "libmpv-2.dll is not loaded. Place libmpv-2.dll next to v-player.exe.",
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
        self.paused = false;
        self.eof_reached = false;
        self.position_secs = 0.0;
        self.duration_secs = 0.0;
        self.tracks.clear();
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

    fn adjust_volume(&mut self, delta: f64, window: &mut Window, cx: &mut Context<Self>) {
        let next = (self.volume + delta).clamp(0.0, 150.0);
        self.volume = next;
        if next > 0.0 && self.muted {
            self.muted = false;
            if let Some(player) = &self.player {
                let _ = player.set_muted(false);
            }
        }
        if let Some(player) = &self.player {
            let _ = player.set_volume(next);
        }
        self.volume_slider.update(cx, |slider, cx| {
            slider.set_value(next as f32, window, cx);
        });
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn seek_from_x(&mut self, x: Pixels, commit: bool, cx: &mut Context<Self>) {
        if self.duration_secs <= 0.0 {
            return;
        }
        let bounds = self.seek_bar_bounds.get();
        let width = f32::from(bounds.size.width);
        if width <= 1.0 {
            return;
        }
        let ratio = ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0);
        self.seek_hover_ratio = Some(ratio);
        if commit {
            let target = f64::from(ratio) * self.duration_secs;
            self.position_secs = target;
            if let Some(player) = &self.player {
                let _ = player.seek_absolute(target);
            }
            cx.notify();
        }
    }

    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if !self.has_media {
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        if self.eof_reached && self.paused {
            let _ = player.seek_absolute(0.0);
            self.position_secs = 0.0;
            self.eof_reached = false;
            self.paused = false;
            let _ = player.set_paused(false);
        } else {
            let next = !self.paused;
            self.paused = next;
            let _ = player.set_paused(next);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn show_hud(&mut self, message: impl Into<String>) {
        self.hud_message = Some((message.into(), Instant::now()));
    }

    fn toggle_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        if self.active_panel == Some(panel) {
            self.active_panel = None;
        } else {
            self.active_panel = Some(panel);
            if let Some(player) = &self.player {
                let _ = player.refresh_tracks();
            }
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn return_to_start(&mut self, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            let _ = player.stop();
        }
        self.has_media = false;
        self.paused = false;
        self.eof_reached = false;
        self.title = None;
        self.tracks.clear();
        self.active_panel = None;
        self.position_secs = 0.0;
        self.duration_secs = 0.0;
        if let Some(prev) = self.current_frame.take() {
            self.retired_frames.push(prev);
        }
        self.controls_visible = true;
        cx.notify();
    }

    fn step_speed(&mut self, direction: i32, cx: &mut Context<Self>) {
        if !self.has_media {
            return;
        }
        let idx = SPEED_PRESETS
            .iter()
            .position(|p| (*p - self.speed).abs() < 0.01)
            .unwrap_or(2) as i32;
        let next_idx = (idx + direction).clamp(0, SPEED_PRESETS.len() as i32 - 1) as usize;
        let next = SPEED_PRESETS[next_idx];
        self.speed = next;
        if let Some(player) = &self.player {
            let _ = player.set_speed(next);
        }
        self.show_hud(format!("Speed {}", format_speed(next)));
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_speed_down(&mut self, _: &SpeedDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step_speed(-1, cx);
    }

    fn on_speed_up(&mut self, _: &SpeedUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step_speed(1, cx);
    }

    fn on_toggle_audio_panel(
        &mut self,
        _: &ToggleAudioPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_media {
            self.toggle_panel(SidePanel::Audio, cx);
        }
    }

    fn on_toggle_subtitles_panel(
        &mut self,
        _: &ToggleSubtitlesPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_media {
            self.toggle_panel(SidePanel::Subtitles, cx);
        }
    }

    fn on_toggle_info_panel(
        &mut self,
        _: &ToggleInfoPanel,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_media {
            self.toggle_panel(SidePanel::Info, cx);
        }
    }

    fn prompt_open_subtitle(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Load subtitle file".into()),
        });
        cx.spawn(async move |weak, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let sub_path = path.to_string_lossy().into_owned();
            let _ = weak.update(cx, |this, cx| {
                if let Some(player) = &this.player {
                    let _ = player.load_subtitle_file(sub_path);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_pause(cx);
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

    fn on_seek_back_large(&mut self, _: &SeekBackLarge, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(player) = &self.player {
            let _ = player.seek_relative(-10.0);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_seek_forward_large(
        &mut self,
        _: &SeekForwardLarge,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(player) = &self.player {
            let _ = player.seek_relative(10.0);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_volume_up(&mut self, _: &VolumeUp, window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_volume(5.0, window, cx);
    }

    fn on_volume_down(&mut self, _: &VolumeDown, window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_volume(-5.0, window, cx);
    }

    fn on_toggle_mute(&mut self, _: &ToggleMute, _: &mut Window, cx: &mut Context<Self>) {
        let next = !self.muted;
        self.muted = next;
        if let Some(player) = &self.player {
            let _ = player.set_muted(next);
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn on_toggle_fullscreen(
        &mut self,
        _: &ToggleFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.toggle_fullscreen();
        cx.notify();
    }

    fn on_exit_fullscreen(
        &mut self,
        _: &ExitFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_panel.is_some() {
            self.active_panel = None;
            cx.notify();
        } else if window.is_fullscreen() {
            window.toggle_fullscreen();
            cx.notify();
        }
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

    fn icon_button(
        &self,
        id: &'static str,
        icon: LucideIcon,
        tooltip_text: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = PlayerPalette::default();
        div()
            .id(id)
            .size(px(34.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(active, |s| s.bg(palette.downloaded.opacity(0.24)))
            .text_color(if active {
                palette.downloaded
            } else {
                palette.text.opacity(0.88)
            })
            .hover(|s| s.bg(palette.raised).text_color(palette.played))
            .active(|s| s.bg(palette.track))
            .tooltip(move |window, cx| Tooltip::new(tooltip_text).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(Icon::new(icon).size(px(18.)).text_color(if active {
                palette.downloaded
            } else {
                palette.text.opacity(0.92)
            }))
    }

    fn render_side_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        let is_audio = panel == SidePanel::Audio;
        let is_subs = panel == SidePanel::Subtitles;
        let is_info = panel == SidePanel::Info;
        let audio_tracks: Vec<TrackInfo> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Audio)
            .cloned()
            .collect();
        let sub_tracks: Vec<TrackInfo> = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Subtitle)
            .cloned()
            .collect();
        let audio_count = audio_tracks.len();
        let sub_count = sub_tracks.len();
        let any_sub_selected = sub_tracks.iter().any(|t| t.selected);
        let speed = self.speed;
        let audio_delay = self.audio_delay_secs;
        let sub_delay = self.sub_delay_secs;
        let resolution = match self.video_size {
            Some((w, h)) => format!("{w}×{h}"),
            None => "Unknown".to_string(),
        };
        let backend_name = match self.backend {
            Some(SurfaceBackend::D3d11) => "Direct3D 11",
            Some(SurfaceBackend::Software) => "Software (CPU)",
            None => "Not loaded",
        };
        let hwdec_name = self
            .hwdec_active
            .clone()
            .unwrap_or_else(|| "Software".to_string());
        let mpv_ver = match self.api_version {
            Some((maj, min)) => format!("{maj}.{min}"),
            None => "—".to_string(),
        };
        let app_ver = format!("v{}", env!("CARGO_PKG_VERSION"));

        v_flex()
            .id("side-panel")
            .w(px(308.))
            .h_full()
            .flex_shrink_0()
            .bg(palette.panel)
            .border_l_1()
            .border_color(palette.panel_border)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2p5()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(palette.panel_border)
                    .child(
                        h_flex()
                            .gap_1()
                            .child(panel_tab(
                                "tab-audio",
                                "Audio",
                                is_audio,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.active_panel = Some(SidePanel::Audio);
                                    if let Some(player) = &this.player {
                                        let _ = player.refresh_tracks();
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_tab(
                                "tab-subtitles",
                                "Subtitles",
                                is_subs,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.active_panel = Some(SidePanel::Subtitles);
                                    if let Some(player) = &this.player {
                                        let _ = player.refresh_tracks();
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(panel_tab(
                                "tab-info",
                                "Info",
                                is_info,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.active_panel = Some(SidePanel::Info);
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        div()
                            .id("close-side-panel")
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.raised))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_panel = None;
                                cx.notify();
                            }))
                            .child(
                                Icon::new(LucideIcon::X)
                                    .size(px(14.))
                                    .text_color(palette.secondary_text),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("side-panel-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_4()
                    .when(is_audio, |el| {
                        el.child(
                            v_flex()
                                .gap_2()
                                .child(section_label("Playback speed", palette))
                                .child(h_flex().flex_wrap().gap_1p5().children(
                                    SPEED_PRESETS.into_iter().map(|preset| {
                                        let selected = (speed - preset).abs() < 0.01;
                                        let id = ElementId::Name(SharedString::from(format!(
                                            "speed-{preset}"
                                        )));
                                        div()
                                            .id(id)
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .text_size(px(12.))
                                            .bg(if selected {
                                                palette.downloaded.opacity(0.28)
                                            } else {
                                                palette.raised
                                            })
                                            .text_color(if selected {
                                                palette.played
                                            } else {
                                                palette.text
                                            })
                                            .hover(|s| s.bg(palette.track))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.speed = preset;
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_speed(preset);
                                                }
                                                this.show_hud(format!(
                                                    "Speed {}",
                                                    format_speed(preset)
                                                ));
                                                cx.notify();
                                            }))
                                            .child(format_speed(preset))
                                    }),
                                )),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(section_label("Audio tracks", palette))
                                        .child(
                                            div()
                                                .id("refresh-audio-tracks")
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .text_size(px(11.))
                                                .text_color(palette.secondary_text)
                                                .hover(|s| s.bg(palette.raised).text_color(palette.text))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(player) = &this.player {
                                                        let _ = player.refresh_tracks();
                                                    }
                                                    cx.notify();
                                                }))
                                                .child("Refresh"),
                                        ),
                                )
                                .when(audio_tracks.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.secondary_text)
                                            .px_2()
                                            .py_1()
                                            .child("No audio tracks detected yet. Try Refresh once playback starts."),
                                    )
                                })
                                .children(audio_tracks.into_iter().map(|track| {
                                    let id = track.id;
                                    let label = format_track_label(&track, "Audio");
                                    let detail = format_track_detail(&track);
                                    let selected = track.selected;
                                    let hud_label = label.clone();
                                    track_row(
                                        ElementId::Name(SharedString::from(format!("aid-{id}"))),
                                        label,
                                        detail,
                                        selected,
                                        palette,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(player) = &this.player {
                                                let _ = player.set_audio_track(Some(id));
                                            }
                                            this.show_hud(format!("Audio: {hud_label}"));
                                            cx.notify();
                                        }),
                                    )
                                })),
                        )
                        .child(delay_controls(
                            "Audio delay",
                            audio_delay,
                            palette,
                            cx.listener(|this, _, _, cx| {
                                let next = ((this.audio_delay_secs - 0.1) * 100.0).round() / 100.0;
                                this.audio_delay_secs = next;
                                if let Some(player) = &this.player {
                                    let _ = player.set_audio_delay(next);
                                }
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                this.audio_delay_secs = 0.0;
                                if let Some(player) = &this.player {
                                    let _ = player.set_audio_delay(0.0);
                                }
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                let next = ((this.audio_delay_secs + 0.1) * 100.0).round() / 100.0;
                                this.audio_delay_secs = next;
                                if let Some(player) = &this.player {
                                    let _ = player.set_audio_delay(next);
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .when(is_subs, |el| {
                        el.child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .justify_between()
                                        .child(section_label("Subtitle tracks", palette))
                                        .child(
                                            div()
                                                .id("refresh-sub-tracks")
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded(px(4.))
                                                .cursor_pointer()
                                                .text_size(px(11.))
                                                .text_color(palette.secondary_text)
                                                .hover(|s| s.bg(palette.raised).text_color(palette.text))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(player) = &this.player {
                                                        let _ = player.refresh_tracks();
                                                    }
                                                    cx.notify();
                                                }))
                                                .child("Refresh"),
                                        ),
                                )
                                .child(track_row(
                                    ElementId::Name("sid-off".into()),
                                    "Off".to_string(),
                                    String::new(),
                                    !any_sub_selected,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(player) = &this.player {
                                            let _ = player.set_subtitle_track(None);
                                        }
                                        this.show_hud("Subtitles: Off");
                                        cx.notify();
                                    }),
                                ))
                                .when(sub_tracks.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.secondary_text)
                                            .px_2()
                                            .py_1()
                                            .child("No embedded subtitles detected. Load a .srt, .ass, or .vtt file below."),
                                    )
                                })
                                .children(sub_tracks.into_iter().map(|track| {
                                    let id = track.id;
                                    let label = format_track_label(&track, "Subtitle");
                                    let detail = format_track_detail(&track);
                                    let selected = track.selected;
                                    let hud_label = label.clone();
                                    track_row(
                                        ElementId::Name(SharedString::from(format!("sid-{id}"))),
                                        label,
                                        detail,
                                        selected,
                                        palette,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(player) = &this.player {
                                                let _ = player.set_subtitle_track(Some(id));
                                            }
                                            this.show_hud(format!("Subtitles: {hud_label}"));
                                            cx.notify();
                                        }),
                                    )
                                })),
                        )
                        .child(
                            Button::new("load-sub-file")
                                .label("Load subtitle file…")
                                .icon(
                                    Icon::new(LucideIcon::FolderOpen)
                                        .size(px(14.))
                                        .text_color(palette.text),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.prompt_open_subtitle(cx);
                                })),
                        )
                        .child(delay_controls(
                            "Subtitle delay",
                            sub_delay,
                            palette,
                            cx.listener(|this, _, _, cx| {
                                let next = ((this.sub_delay_secs - 0.1) * 100.0).round() / 100.0;
                                this.sub_delay_secs = next;
                                if let Some(player) = &this.player {
                                    let _ = player.set_subtitle_delay(next);
                                }
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                this.sub_delay_secs = 0.0;
                                if let Some(player) = &this.player {
                                    let _ = player.set_subtitle_delay(0.0);
                                }
                                cx.notify();
                            }),
                            cx.listener(|this, _, _, cx| {
                                let next = ((this.sub_delay_secs + 0.1) * 100.0).round() / 100.0;
                                this.sub_delay_secs = next;
                                if let Some(player) = &this.player {
                                    let _ = player.set_subtitle_delay(next);
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .when(is_info, |el| {
                        el.child(
                            v_flex()
                                .gap_2()
                                .child(section_label("Stream & engine", palette))
                                .child(info_row("Resolution", resolution, palette))
                                .child(info_row("Renderer", backend_name.to_string(), palette))
                                .child(info_row("Decoder", hwdec_name, palette))
                                .child(info_row(
                                    "Audio tracks",
                                    audio_count.to_string(),
                                    palette,
                                ))
                                .child(info_row(
                                    "Subtitle tracks",
                                    sub_count.to_string(),
                                    palette,
                                ))
                                .child(info_row("libmpv API", mpv_ver, palette))
                                .child(info_row("v-player", app_ver, palette)),
                        )
                    }),
            )
    }

    fn render_update_pill(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = PlayerPalette::default();
        match &self.update_state {
            UpdateState::Available { version } => {
                let label = format!("Update v{version}");
                Some(
                    h_flex()
                        .id("update-available")
                        .h(px(22.))
                        .px_2()
                        .gap_1p5()
                        .items_center()
                        .rounded(px(6.))
                        .bg(palette.downloaded.opacity(0.22))
                        .border_1()
                        .border_color(palette.downloaded)
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .hover(|s| s.bg(palette.downloaded.opacity(0.35)))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.updater.download_and_restart();
                            cx.notify();
                        }))
                        .child(
                            Icon::new(LucideIcon::Download)
                                .size(px(12.))
                                .text_color(palette.downloaded),
                        )
                        .child(label),
                )
            }
            UpdateState::Downloading { version, progress } => Some(
                h_flex()
                    .id("update-downloading")
                    .h(px(22.))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(6.))
                    .bg(palette.raised)
                    .text_size(px(12.))
                    .text_color(palette.secondary_text)
                    .child(
                        Icon::new(LucideIcon::LoaderCircle)
                            .size(px(12.))
                            .text_color(palette.downloaded),
                    )
                    .child(format!("Downloading v{version} ({progress}%)")),
            ),
            UpdateState::ReadyToRestart { version } => Some(
                h_flex()
                    .id("update-restart")
                    .h(px(22.))
                    .px_2()
                    .gap_1p5()
                    .items_center()
                    .rounded(px(6.))
                    .bg(palette.downloaded)
                    .text_size(px(12.))
                    .text_color(palette.played)
                    .child(format!("Restarting for v{version}…")),
            ),
            _ => None,
        }
    }

    fn render_start_screen(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        let version = env!("CARGO_PKG_VERSION");
        let update_label = match &self.update_state {
            UpdateState::Idle => format!("v{version} · Check for updates"),
            UpdateState::Checking => format!("v{version} · Checking for updates…"),
            UpdateState::UpToDate => format!("v{version} · Up to date"),
            UpdateState::Available { version: next } => {
                format!("Update available: v{next} (click to install)")
            }
            UpdateState::Downloading {
                version: next,
                progress,
            } => format!("Downloading v{next} ({progress}%)…"),
            UpdateState::ReadyToRestart { version: next } => format!("Installing v{next}…"),
            UpdateState::Portable => format!("v{version} · Portable build"),
            UpdateState::Error(msg) => format!("v{version} · Update error: {msg} (retry)"),
        };

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(palette.window_bg)
            .px_8()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(600.))
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .size(px(40.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(10.))
                                            .bg(palette.panel)
                                            .border_1()
                                            .border_color(palette.panel_border)
                                            .child(
                                                Icon::new(LucideIcon::Film)
                                                    .size(px(20.))
                                                    .text_color(palette.text),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(24.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child("v-player"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(palette.secondary_text)
                                    .child("Drop a video anywhere, open a local file, or paste a stream URL."),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(div().flex_1().child(Input::new(&self.url_input)))
                            .child(
                                Button::new("open-file-start")
                                    .primary()
                                    .label("Open file")
                                    .icon(
                                        Icon::new(LucideIcon::FolderOpen)
                                            .size(px(16.))
                                            .text_color(palette.played),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.prompt_open_file(cx);
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_4()
                            .flex_wrap()
                            .child(shortcut_hint("Space", "Play / Pause", palette))
                            .child(shortcut_hint("← / →", "Seek 5s", palette))
                            .child(shortcut_hint("F", "Fullscreen", palette))
                            .child(shortcut_hint("M", "Mute", palette))
                            .child(shortcut_hint("Scroll", "Volume", palette)),
                    )
                    .when(!self.recent_items.is_empty(), |el| {
                        el.child(
                            v_flex()
                                .mt_2()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(FontWeight::MEDIUM)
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
                                        .px_3()
                                        .py_2()
                                        .gap_3()
                                        .rounded(px(6.))
                                        .items_center()
                                        .justify_between()
                                        .bg(palette.panel)
                                        .border_1()
                                        .border_color(palette.panel_border)
                                        .hover(|s| s.bg(palette.raised))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_source(source.clone(), cx);
                                        }))
                                        .child(
                                            h_flex()
                                                .gap_2p5()
                                                .items_center()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    Icon::new(LucideIcon::Play)
                                                        .size(px(14.))
                                                        .text_color(palette.secondary_text),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(14.))
                                                        .text_color(palette.text)
                                                        .truncate()
                                                        .child(item.title),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(palette.secondary_text)
                                                .child(format_time(item.position_secs)),
                                        )
                                })),
                        )
                    })
                    .child(
                        h_flex()
                            .mt_2()
                            .pt_3()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .id("update-footer-btn")
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .hover(|s| s.bg(palette.panel).text_color(palette.text))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if matches!(this.update_state, UpdateState::Available { .. })
                                        {
                                            this.updater.download_and_restart();
                                        } else {
                                            this.updater.check_now();
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::RefreshCw)
                                            .size(px(12.))
                                            .text_color(palette.secondary_text),
                                    )
                                    .child(update_label),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .child(match self.backend {
                                        Some(SurfaceBackend::D3d11) => "Engine: libmpv (D3D11)",
                                        Some(SurfaceBackend::Software) => "Engine: libmpv (SW)",
                                        None => "Engine: libmpv missing",
                                    }),
                            ),
                    ),
            )
    }

    fn render_controls(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        let ratio = if self.duration_secs > 0.0 {
            (self.position_secs / self.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let is_expanded = self.seek_hovered || self.seek_dragging;
        let track_height = if is_expanded { px(6.) } else { px(4.) };
        let play_icon = if self.paused || self.eof_reached {
            LucideIcon::Play
        } else {
            LucideIcon::Pause
        };
        let vol_icon = if self.muted || self.volume <= 0.1 {
            LucideIcon::VolumeX
        } else if self.volume < 50.0 {
            LucideIcon::Volume1
        } else {
            LucideIcon::Volume2
        };
        let fs_icon = if window.is_fullscreen() {
            LucideIcon::Minimize2
        } else {
            LucideIcon::Maximize2
        };
        let hover_preview = if self.seek_hovered && self.duration_secs > 0.0 {
            self.seek_hover_ratio
                .map(|r| (r, format_time(f64::from(r) * self.duration_secs)))
        } else {
            None
        };
        let bounds_cell = self.seek_bar_bounds.clone();

        // Floating rounded capsule inspired by IINA / mpv OSC, keeping the picture unobstructed.
        div().w_full().flex().justify_center().px_6().pb_5().child(
            v_flex()
                .id("controls-capsule")
                .w_full()
                .max_w(px(960.))
                .px_4()
                .py_3()
                .gap_2p5()
                .rounded(px(14.))
                .bg(palette.panel.opacity(0.92))
                .border_1()
                .border_color(palette.panel_border)
                // Block pointer hits from leaking through the overlay capsule
                // to the sibling `video-stage` painted behind it.
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .w(px(52.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text)
                                .child(format_time(self.position_secs)),
                        )
                        .child(
                            div()
                                .id("seek-bar")
                                .flex_1()
                                .h(px(22.))
                                .relative()
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    this.seek_hovered = *hovered;
                                    if !*hovered && !this.seek_dragging {
                                        this.seek_hover_ratio = None;
                                    }
                                    cx.notify();
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                        this.seek_dragging = true;
                                        this.last_pointer_move = Instant::now();
                                        this.seek_from_x(ev.position.x, true, cx);
                                    }),
                                )
                                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                                    this.last_pointer_move = Instant::now();
                                    let commit = this.seek_dragging;
                                    this.seek_from_x(ev.position.x, commit, cx);
                                    if !commit {
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.seek_dragging = false;
                                        cx.notify();
                                    }),
                                )
                                .child(
                                    canvas(
                                        move |bounds, _, _| {
                                            bounds_cell.set(bounds);
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                                .when_some(hover_preview, |el, (r, label)| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .bottom(px(24.))
                                            .left(relative((r - 0.04).clamp(0.0, 0.9)))
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(4.))
                                            .bg(palette.video_surround.opacity(0.92))
                                            .border_1()
                                            .border_color(palette.panel_border)
                                            .text_size(px(11.))
                                            .text_color(palette.text)
                                            .child(label),
                                    )
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .h(track_height)
                                        .rounded_full()
                                        .bg(palette.track)
                                        .relative()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(relative(ratio))
                                                .rounded_full()
                                                .bg(palette.played),
                                        )
                                        .when(is_expanded, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .top(px(-4.))
                                                    .left(relative((ratio - 0.008).max(0.0)))
                                                    .size(px(14.))
                                                    .rounded_full()
                                                    .bg(palette.played),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .w(px(52.))
                                .text_size(px(12.))
                                .text_color(palette.secondary_text)
                                .flex()
                                .justify_end()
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
                                .flex_1()
                                .items_center()
                                .gap_2()
                                .child(self.icon_button(
                                    "mute-btn",
                                    vol_icon,
                                    "Mute / Unmute (M)",
                                    self.muted,
                                    |this, _, cx| {
                                        let next = !this.muted;
                                        this.muted = next;
                                        if let Some(player) = &this.player {
                                            let _ = player.set_muted(next);
                                        }
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .child(div().w(px(96.)).child(Slider::new(&self.volume_slider)))
                                .child(
                                    div()
                                        .w(px(40.))
                                        .text_size(px(12.))
                                        .text_color(palette.secondary_text)
                                        .child(if self.muted {
                                            "0%".to_string()
                                        } else {
                                            format!("{}%", self.volume.round() as i32)
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(self.icon_button(
                                    "skip-back-btn",
                                    LucideIcon::SkipBack,
                                    "Back 10s (Shift+←)",
                                    false,
                                    |this, _, cx| {
                                        if let Some(player) = &this.player {
                                            let _ = player.seek_relative(-10.0);
                                        }
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .child(
                                    div()
                                        .id("play-pause-btn")
                                        .size(px(42.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .bg(palette.played)
                                        .hover(|s| s.opacity(0.9))
                                        .active(|s| s.opacity(0.75))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Play / Pause (Space)").build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_pause(cx);
                                        }))
                                        .child(
                                            Icon::new(play_icon)
                                                .size(px(19.))
                                                .text_color(palette.play_button_fg),
                                        ),
                                )
                                .child(self.icon_button(
                                    "skip-forward-btn",
                                    LucideIcon::SkipForward,
                                    "Forward 10s (Shift+→)",
                                    false,
                                    |this, _, cx| {
                                        if let Some(player) = &this.player {
                                            let _ = player.seek_relative(10.0);
                                        }
                                        cx.notify();
                                    },
                                    cx,
                                )),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .items_center()
                                .justify_end()
                                .gap_1p5()
                                .child(
                                    div()
                                        .id("speed-cycle-btn")
                                        .h(px(30.))
                                        .px_2()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(7.))
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .text_color(palette.text.opacity(0.9))
                                        .hover(|s| s.bg(palette.raised))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Playback speed ([ / ])").build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.step_speed(1, cx);
                                        }))
                                        .child(format_speed(self.speed)),
                                )
                                .child(pill_button(
                                    "audio-panel-btn",
                                    LucideIcon::Languages,
                                    "Audio",
                                    "Audio & Speed (A)",
                                    self.active_panel == Some(SidePanel::Audio),
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_panel(SidePanel::Audio, cx);
                                    }),
                                ))
                                .child(pill_button(
                                    "subtitles-panel-btn",
                                    LucideIcon::Captions,
                                    "Subs",
                                    "Subtitles (S / C)",
                                    self.active_panel == Some(SidePanel::Subtitles),
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_panel(SidePanel::Subtitles, cx);
                                    }),
                                ))
                                .child(self.icon_button(
                                    "info-panel-btn",
                                    LucideIcon::Info,
                                    "Stream info (I)",
                                    self.active_panel == Some(SidePanel::Info),
                                    |this, _, cx| {
                                        this.toggle_panel(SidePanel::Info, cx);
                                    },
                                    cx,
                                ))
                                .child(self.icon_button(
                                    "fullscreen-btn",
                                    fs_icon,
                                    "Fullscreen (F)",
                                    window.is_fullscreen(),
                                    |_, window, cx| {
                                        window.toggle_fullscreen();
                                        cx.notify();
                                    },
                                    cx,
                                )),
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
        let update_pill = self.render_update_pill(cx);

        v_flex()
            .id("player-root")
            .key_context("PlayerView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_seek_back))
            .on_action(cx.listener(Self::on_seek_forward))
            .on_action(cx.listener(Self::on_seek_back_large))
            .on_action(cx.listener(Self::on_seek_forward_large))
            .on_action(cx.listener(Self::on_volume_up))
            .on_action(cx.listener(Self::on_volume_down))
            .on_action(cx.listener(Self::on_speed_down))
            .on_action(cx.listener(Self::on_speed_up))
            .on_action(cx.listener(Self::on_toggle_mute))
            .on_action(cx.listener(Self::on_toggle_fullscreen))
            .on_action(cx.listener(Self::on_exit_fullscreen))
            .on_action(cx.listener(Self::on_open_file))
            .on_action(cx.listener(Self::on_focus_url))
            .on_action(cx.listener(Self::on_toggle_audio_panel))
            .on_action(cx.listener(Self::on_toggle_subtitles_panel))
            .on_action(cx.listener(Self::on_toggle_info_panel))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first() {
                    this.open_source(first.to_string_lossy().into_owned(), cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                this.last_pointer_move = Instant::now();
                if !this.controls_visible {
                    this.controls_visible = true;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.seek_dragging {
                        this.seek_dragging = false;
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .bg(palette.video_surround)
            .when(!window.is_fullscreen(), |el| {
                el.child(
                    TitleBar::new().bg(palette.title_bar).child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pr_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .when(self.has_media, |row| {
                                        row.child(
                                            div()
                                                .id("back-to-start")
                                                .size(px(24.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .hover(|s| s.bg(palette.raised))
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Back to library")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.return_to_start(cx);
                                                }))
                                                .child(
                                                    Icon::new(LucideIcon::ArrowLeft)
                                                        .size(px(14.))
                                                        .text_color(palette.text),
                                                ),
                                        )
                                    })
                                    .child(
                                        Icon::new(LucideIcon::Film)
                                            .size(px(14.))
                                            .text_color(palette.secondary_text),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.text)
                                            .truncate()
                                            .child(title),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .when(self.has_media, |row| {
                                        row.child(
                                            div()
                                                .id("open-file-titlebar")
                                                .h(px(22.))
                                                .px_2()
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .text_size(px(11.))
                                                .text_color(palette.secondary_text)
                                                .hover(|s| {
                                                    s.bg(palette.raised).text_color(palette.text)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.prompt_open_file(cx);
                                                }))
                                                .child(
                                                    Icon::new(LucideIcon::FolderOpen)
                                                        .size(px(12.))
                                                        .text_color(palette.secondary_text),
                                                )
                                                .child("Open"),
                                        )
                                    })
                                    .when_some(update_pill, |bar, pill| bar.child(pill)),
                            ),
                    ),
                )
            })
            .when_some(self.error_message.clone(), |el, msg| {
                el.child(
                    h_flex()
                        .w_full()
                        .px_4()
                        .py_2()
                        .gap_3()
                        .items_center()
                        .justify_between()
                        .bg(palette.panel)
                        .border_b_1()
                        .border_color(palette.warning)
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    Icon::new(LucideIcon::CircleAlert)
                                        .size(px(14.))
                                        .text_color(palette.warning),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.warning)
                                        .truncate()
                                        .child(msg),
                                ),
                        )
                        .child(
                            div()
                                .id("dismiss-error")
                                .size(px(22.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .hover(|s| s.bg(palette.raised))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error_message = None;
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(LucideIcon::X)
                                        .size(px(12.))
                                        .text_color(palette.secondary_text),
                                ),
                        ),
                )
            })
            .child(
                // `min_h_0().overflow_hidden()` keeps the flex video slot from
                // pushing controls below the bottom edge of the window. The side
                // panel sits beside the video so nothing hides the picture.
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .bg(palette.video_surround)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .overflow_hidden()
                            .bg(palette.video_surround)
                            .child(if !self.has_media {
                                self.render_start_screen(cx).into_any_element()
                            } else if let Some(frame) = self.current_frame.clone() {
                                div()
                                    .id("video-stage")
                                    .size_full()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                                            if ev.click_count >= 2 {
                                                window.toggle_fullscreen();
                                                this.last_pointer_move = Instant::now();
                                                this.controls_visible = true;
                                                cx.notify();
                                            } else {
                                                this.toggle_pause(cx);
                                            }
                                        }),
                                    )
                                    .on_scroll(cx.listener(|this, ev: &ScrollEvent, window, cx| {
                                        let delta_y = match ev.delta {
                                            ScrollDelta::Lines(p) => p.y,
                                            ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
                                        };
                                        if delta_y.abs() > 0.01 {
                                            let step = if delta_y > 0.0 { 5.0 } else { -5.0 };
                                            this.adjust_volume(step, window, cx);
                                        }
                                    }))
                                    .child(
                                        img(ImageSource::Render(frame))
                                            .size_full()
                                            .object_fit(ObjectFit::Contain),
                                    )
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(LucideIcon::LoaderCircle)
                                            .size(px(22.))
                                            .text_color(palette.secondary_text),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .text_color(palette.secondary_text)
                                            .child("Loading video…"),
                                    )
                                    .into_any_element()
                            })
                            .when_some(
                                self.hud_message.as_ref().map(|(m, _)| m.clone()),
                                |el, msg| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top_4()
                                            .left_0()
                                            .right_0()
                                            .flex()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .px_3()
                                                    .py_1p5()
                                                    .rounded(px(8.))
                                                    .bg(palette.panel.opacity(0.9))
                                                    .border_1()
                                                    .border_color(palette.panel_border)
                                                    .text_size(px(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(palette.text)
                                                    .child(msg),
                                            ),
                                    )
                                },
                            )
                            .when(self.has_media && self.controls_visible, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .child(self.render_controls(window, cx)),
                                )
                            }),
                    )
                    .when_some(
                        self.active_panel.filter(|_| self.has_media),
                        |row, panel| row.child(self.render_side_panel(panel, cx)),
                    ),
            )
    }
}

fn pill_button(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    tooltip_text: &'static str,
    active: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fg = if active {
        palette.downloaded
    } else {
        palette.text.opacity(0.92)
    };
    h_flex()
        .id(id)
        .h(px(30.))
        .px_2()
        .gap_1p5()
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .flex_shrink_0()
        .when(active, |s| s.bg(palette.downloaded.opacity(0.22)))
        .hover(|s| s.bg(palette.raised))
        .tooltip(move |window, cx| Tooltip::new(tooltip_text).build(window, cx))
        .on_click(on_click)
        .child(Icon::new(icon).size(px(15.)).text_color(fg))
        .child(div().text_size(px(12.)).text_color(fg).child(label))
}

fn info_row(label: &'static str, value: String, palette: PlayerPalette) -> impl IntoElement {
    h_flex()
        .w_full()
        .py_1()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(palette.panel_border.opacity(0.5))
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette.secondary_text)
                .child(label),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette.text)
                .child(value),
        )
}

fn panel_tab(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2p5()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            palette.raised
        } else {
            gpui_kit::transparent_black()
        })
        .text_color(if active {
            palette.played
        } else {
            palette.secondary_text
        })
        .hover(|s| s.text_color(palette.text))
        .on_click(on_click)
        .child(label)
}

fn section_label(text: &'static str, palette: PlayerPalette) -> impl IntoElement {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.secondary_text)
        .child(text)
}

fn track_row(
    id: ElementId,
    label: String,
    detail: String,
    selected: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w_full()
        .px_2p5()
        .py_2()
        .gap_2()
        .rounded(px(6.))
        .cursor_pointer()
        .items_center()
        .justify_between()
        .bg(if selected {
            palette.downloaded.opacity(0.2)
        } else {
            gpui_kit::transparent_black()
        })
        .hover(|s| s.bg(palette.raised))
        .on_click(on_click)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(if selected {
                            palette.played
                        } else {
                            palette.text
                        })
                        .truncate()
                        .child(label),
                )
                .when(!detail.is_empty(), |col| {
                    col.child(
                        div()
                            .text_size(px(11.))
                            .text_color(palette.secondary_text)
                            .truncate()
                            .child(detail),
                    )
                }),
        )
        .when(selected, |row| {
            row.child(
                Icon::new(LucideIcon::Check)
                    .size(px(14.))
                    .text_color(palette.downloaded),
            )
        })
}

fn delay_controls(
    label: &'static str,
    delay_secs: f64,
    palette: PlayerPalette,
    on_minus: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_reset: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_plus: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let ms = (delay_secs * 1000.0).round() as i64;
    let ms_text = if ms == 0 {
        "0 ms".to_string()
    } else if ms > 0 {
        format!("+{ms} ms")
    } else {
        format!("{ms} ms")
    };
    let id_prefix = label.replace(' ', "-").to_ascii_lowercase();

    v_flex()
        .gap_1p5()
        .child(section_label(label, palette))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "{id_prefix}-minus"
                        ))))
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.))
                        .bg(palette.raised)
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .hover(|s| s.bg(palette.track))
                        .on_click(on_minus)
                        .child("-100"),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "{id_prefix}-reset"
                        ))))
                        .flex_1()
                        .py_1()
                        .rounded(px(6.))
                        .bg(palette.window_bg)
                        .cursor_pointer()
                        .flex()
                        .justify_center()
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .hover(|s| s.bg(palette.raised))
                        .on_click(on_reset)
                        .child(ms_text),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "{id_prefix}-plus"
                        ))))
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.))
                        .bg(palette.raised)
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .hover(|s| s.bg(palette.track))
                        .on_click(on_plus)
                        .child("+100"),
                ),
        )
}

fn format_track_label(track: &TrackInfo, fallback: &str) -> String {
    if let Some(title) = &track.title {
        title.clone()
    } else if let Some(lang) = &track.lang {
        format!("{fallback} ({lang})")
    } else {
        format!("{fallback} {}", track.id)
    }
}

fn format_track_detail(track: &TrackInfo) -> String {
    let mut parts = Vec::new();
    if let Some(lang) = &track.lang
        && track.title.is_some()
    {
        parts.push(lang.clone());
    }
    if let Some(codec) = &track.codec {
        parts.push(codec.to_ascii_uppercase());
    }
    if track.external {
        parts.push("External".to_string());
    }
    parts.join(" · ")
}

fn format_speed(speed: f64) -> String {
    if (speed.fract()).abs() < 0.01 {
        format!("{}×", speed.round() as i32)
    } else {
        format!("{speed:.2}×").replace(".50×", ".5×")
    }
}

fn shortcut_hint(
    key: &'static str,
    label: &'static str,
    palette: PlayerPalette,
) -> impl IntoElement {
    h_flex()
        .gap_1p5()
        .items_center()
        .child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded(px(4.))
                .bg(palette.panel)
                .border_1()
                .border_color(palette.panel_border)
                .text_size(px(11.))
                .text_color(palette.text)
                .child(key),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette.secondary_text)
                .child(label),
        )
}

fn frame_to_render_image(frame: CpuFrame) -> Option<Arc<RenderImage>> {
    let bgra = RgbaImage::from_raw(frame.width, frame.height, frame.pixels)?;
    Some(Arc::new(RenderImage::new(SmallVec::from_buf([
        Frame::new(bgra),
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

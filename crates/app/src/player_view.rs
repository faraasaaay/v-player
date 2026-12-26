use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Icon, Sizable, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Bounds, ClickEvent, Context, ElementId, Entity, ExternalPaths, FocusHandle,
    Focusable, FontWeight, ImageSource, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement, PathPromptOptions, Pixels, Render,
    RenderImage, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, Task, Window, actions, canvas, div, img, px, relative,
};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use v_player_core::{MpvPlayer, Player, PlayerEvent, TrackInfo, TrackKind};
use v_player_store::{AppSettings, RecentItem, Store, is_stream_url, now_unix_secs};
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
        SpeedReset,
        ToggleMute,
        ToggleFullscreen,
        HandleEscape,
        OpenFile,
        FocusUrl,
        OpenSettings,
        ToggleAudioMenu,
        ToggleSubtitlesMenu,
        ToggleInfoMenu,
    ]
);

/// Registers keyboard shortcuts for playback, menus, and window control.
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
        KeyBinding::new("backspace", SpeedReset, Some("PlayerView")),
        KeyBinding::new("1", SpeedReset, Some("PlayerView")),
        KeyBinding::new("m", ToggleMute, Some("PlayerView")),
        KeyBinding::new("f", ToggleFullscreen, Some("PlayerView")),
        KeyBinding::new("escape", HandleEscape, Some("PlayerView")),
        KeyBinding::new("ctrl-o", OpenFile, Some("PlayerView")),
        KeyBinding::new("ctrl-l", FocusUrl, Some("PlayerView")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("PlayerView")),
        KeyBinding::new("a", ToggleAudioMenu, Some("PlayerView")),
        KeyBinding::new("s", ToggleSubtitlesMenu, Some("PlayerView")),
        KeyBinding::new("c", ToggleSubtitlesMenu, Some("PlayerView")),
        KeyBinding::new("i", ToggleInfoMenu, Some("PlayerView")),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppScreen {
    Home,
    Player,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveMenu {
    Speed,
    Audio,
    Subtitles,
    More,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecentFilter {
    All,
    Files,
    Streams,
}

struct HudOverlay {
    icon: LucideIcon,
    label: String,
    shown_at: Instant,
}

const SPEED_PRESETS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
const DEFAULT_SPEED_PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const SEEK_STEP_PRESETS: [f64; 4] = [5.0, 10.0, 15.0, 30.0];
const MAX_STREAM_RETRIES: u32 = 3;

pub struct PlayerView {
    store: Store,
    screen: AppScreen,
    settings_return_screen: AppScreen,
    recent_filter: RecentFilter,
    confirm_clear_history: bool,

    player: Option<MpvPlayer>,
    backend: Option<SurfaceBackend>,
    hwdec_active: Option<String>,
    api_version: Option<(u16, u16)>,
    error_message: Option<SharedString>,
    error_retryable: bool,

    current_source: Option<String>,
    is_stream: bool,
    title: Option<SharedString>,
    pending_resume_hud_secs: Option<f64>,
    loading: bool,
    buffering: bool,
    buffer_percent: u8,
    cached_until_secs: f64,
    cache_duration_secs: f64,
    cache_speed_bps: u64,
    seeking: bool,
    last_log_error: Option<String>,
    retry_attempt: u32,
    retry_at: Option<Instant>,
    resume_after_retry_secs: Option<f64>,
    stable_playback_since: Option<Instant>,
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
    active_menu: Option<ActiveMenu>,
    hud: Option<HudOverlay>,
    video_size: Option<(u32, u32)>,

    current_frame: Option<Arc<RenderImage>>,
    retired_frames: Vec<Arc<RenderImage>>,
    last_pointer_move: Instant,
    last_progress_save: Instant,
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

    _subscriptions: Vec<Subscription>,
    _poll_task: Task<()>,
}

impl PlayerView {
    pub fn new(
        initial_source: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = Store::load();
        let settings = store.settings().clone();
        let initial_volume = settings.volume.clamp(0.0, 150.0);
        let initial_muted = settings.muted;
        let initial_speed = settings.default_speed.clamp(0.25, 4.0);

        let url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste a stream URL or local file path and press Enter")
        });
        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(150.0)
                .step(1.0)
                .default_value(initial_volume as f32)
        });
        let focus_handle = cx.focus_handle();

        let (player, backend, error_message) = match MpvPlayer::spawn_with_options(
            1280,
            720,
            settings.hwdec_enabled,
            settings.auto_load_subtitles,
        ) {
            Ok(p) => {
                let _ = p.set_volume(initial_volume);
                let _ = p.set_muted(initial_muted);
                let _ = p.set_speed(initial_speed);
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
                this.store.settings_mut().volume = next;
                this.store.settings_mut().muted = this.muted;
                if matches!(event, SliderEvent::Release(_)) {
                    let _ = this.store.save();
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
            store,
            screen: AppScreen::Home,
            settings_return_screen: AppScreen::Home,
            recent_filter: RecentFilter::All,
            confirm_clear_history: false,
            player,
            backend,
            hwdec_active: None,
            api_version: None,
            error_message,
            error_retryable: false,
            current_source: None,
            is_stream: false,
            title: None,
            pending_resume_hud_secs: None,
            loading: false,
            buffering: false,
            buffer_percent: 0,
            cached_until_secs: 0.0,
            cache_duration_secs: 0.0,
            cache_speed_bps: 0,
            seeking: false,
            last_log_error: None,
            retry_attempt: 0,
            retry_at: None,
            resume_after_retry_secs: None,
            stable_playback_since: None,
            paused: false,
            eof_reached: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            volume: initial_volume,
            muted: initial_muted,
            speed: initial_speed,
            audio_delay_secs: 0.0,
            sub_delay_secs: 0.0,
            tracks: Vec::new(),
            active_menu: None,
            hud: None,
            video_size: None,
            current_frame: None,
            retired_frames: Vec::new(),
            last_pointer_move: Instant::now(),
            last_progress_save: Instant::now(),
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
        if !self.auto_update_checked
            && self.store.settings().auto_check_updates
            && self.started_at.elapsed() >= Duration::from_secs(2)
        {
            self.auto_update_checked = true;
            self.updater.check_now();
        }

        for state in self.updater.poll_states() {
            self.update_state = state;
            dirty = true;
        }

        let mut resumed_hud: Option<f64> = None;
        let mut reconnected_hud = false;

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
                        // Only update title if we are actively playing a source;
                        // never let a late event drag the user back from Home/Settings.
                        if self.current_source.is_some() {
                            self.loading = false;
                            self.error_message = None;
                            self.error_retryable = false;
                            self.retry_at = None;
                            if self.retry_attempt > 0 {
                                reconnected_hud = true;
                            }
                            self.stable_playback_since = Some(Instant::now());
                            if !title.is_empty() {
                                self.title = Some(SharedString::from(title.clone()));
                                if let Some(src) = &self.current_source {
                                    self.store.update_progress(
                                        src,
                                        Some(&title),
                                        self.position_secs,
                                        self.duration_secs,
                                    );
                                }
                            }
                            if let Some(resume_at) = self.pending_resume_hud_secs.take() {
                                resumed_hud = Some(resume_at);
                            }
                        }
                    }
                    PlayerEvent::Ended { error } => {
                        if self.current_source.is_some()
                            && let Some(err) = error
                        {
                            self.loading = false;
                            self.buffering = false;
                            self.seeking = false;
                            self.stable_playback_since = None;
                            let detail = self.last_log_error.as_deref().unwrap_or(err.as_str());
                            let (friendly, retryable) =
                                classify_stream_error(detail, self.is_stream);
                            self.error_retryable = retryable;
                            if self.is_stream
                                && retryable
                                && self.retry_attempt < MAX_STREAM_RETRIES
                            {
                                self.retry_attempt += 1;
                                let delay_secs = match self.retry_attempt {
                                    1 => 1.5,
                                    2 => 3.0,
                                    _ => 6.0,
                                };
                                self.retry_at =
                                    Some(Instant::now() + Duration::from_secs_f64(delay_secs));
                                self.resume_after_retry_secs =
                                    (self.position_secs > 2.0).then_some(self.position_secs);
                                self.error_message = Some(SharedString::from(format!(
                                    "{friendly} Retrying ({}/{MAX_STREAM_RETRIES})…",
                                    self.retry_attempt
                                )));
                            } else {
                                self.retry_at = None;
                                self.error_message = Some(SharedString::from(friendly));
                            }
                        }
                    }
                    PlayerEvent::EofReached(eof) => self.eof_reached = eof,
                    PlayerEvent::Buffering(buffering) => {
                        self.buffering = buffering;
                        if !buffering {
                            self.buffer_percent = 100;
                        }
                    }
                    PlayerEvent::BufferProgress(pct) => self.buffer_percent = pct,
                    PlayerEvent::CachedUntil(ts) => self.cached_until_secs = ts,
                    PlayerEvent::CacheDuration(dur) => self.cache_duration_secs = dur,
                    PlayerEvent::CacheSpeed(bps) => self.cache_speed_bps = bps,
                    PlayerEvent::Seeking(seeking) => self.seeking = seeking,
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
                    PlayerEvent::LogMessage {
                        level,
                        prefix,
                        text,
                    } => {
                        if matches!(level.as_str(), "error" | "fatal" | "warn")
                            && (prefix.contains("stream")
                                || prefix.contains("ffmpeg")
                                || prefix.contains("demux")
                                || prefix.contains("lavf")
                                || prefix.contains("http")
                                || prefix.contains("tls")
                                || text.contains("HTTP error")
                                || text.contains("403")
                                || text.contains("404")
                                || text.contains("timed out")
                                || text.contains("refused"))
                        {
                            self.last_log_error = Some(text);
                        }
                    }
                    PlayerEvent::Error(err) => {
                        self.error_message = Some(SharedString::from(err));
                        self.error_retryable = self.is_stream;
                    }
                }
            }

            if self.screen == AppScreen::Player
                && let Some(frame) = player.take_latest_frame()
                && let Some(next_img) = frame_to_render_image(frame)
            {
                if let Some(prev) = self.current_frame.replace(next_img) {
                    self.retired_frames.push(prev);
                }
                self.loading = false;
                dirty = true;
            }
        }

        if reconnected_hud {
            self.show_hud(LucideIcon::RefreshCw, "Reconnected");
        } else if let Some(target) = resumed_hud {
            self.show_hud(
                LucideIcon::RotateCcw,
                format!("Resumed at {}", format_time(target)),
            );
        }

        // Reset retry counter after 8 seconds of stable playback.
        if let Some(since) = self.stable_playback_since
            && !self.buffering
            && !self.loading
            && !self.paused
            && since.elapsed() >= Duration::from_secs(8)
        {
            self.retry_attempt = 0;
            self.stable_playback_since = None;
        }

        // Drive automatic stream retry countdown.
        if let Some(deadline) = self.retry_at {
            dirty = true;
            if Instant::now() >= deadline {
                self.retry_at = None;
                self.retry_current_source(false, cx);
            }
        }

        // Keep redrawing smoothly while buffering/loading/seeking indicators are visible.
        if self.screen == AppScreen::Player && (self.loading || self.buffering || self.seeking) {
            dirty = true;
        }

        // Persist playback progress periodically so crash/exit keeps resume position.
        if self.screen == AppScreen::Player
            && self.current_source.is_some()
            && self.last_progress_save.elapsed() >= Duration::from_secs(5)
        {
            self.persist_current_progress();
        }

        if let Some(hud) = &self.hud
            && hud.shown_at.elapsed() >= Duration::from_millis(1200)
        {
            self.hud = None;
            dirty = true;
        }

        let should_show = self.screen != AppScreen::Player
            || self.seek_dragging
            || self.seek_hovered
            || self.active_menu.is_some()
            || self.loading
            || self.buffering
            || self.retry_at.is_some()
            || self.last_pointer_move.elapsed() < Duration::from_secs(2);
        if should_show != self.controls_visible {
            self.controls_visible = should_show;
            dirty = true;
        }

        if dirty {
            cx.notify();
        }
    }

    fn persist_current_progress(&mut self) {
        self.last_progress_save = Instant::now();
        let Some(src) = self.current_source.clone() else {
            return;
        };
        let title = self.title.as_ref().map(|s| s.to_string());
        // If playback finished within 5 seconds of the end, clear resume position.
        let pos = if self.duration_secs > 10.0 && self.position_secs >= self.duration_secs - 5.0 {
            0.0
        } else {
            self.position_secs
        };
        self.store
            .update_progress(&src, title.as_deref(), pos, self.duration_secs);
        let _ = self.store.save();
    }

    fn open_source(&mut self, source: String, cx: &mut Context<Self>) {
        if self.current_source.is_some() {
            self.persist_current_progress();
        }

        let Some(player) = &self.player else {
            self.error_message = Some(SharedString::from(
                "libmpv-2.dll is not loaded. Place libmpv-2.dll next to v-player.exe.",
            ));
            cx.notify();
            return;
        };

        let trimmed = source.trim().to_string();
        if trimmed.is_empty() {
            return;
        }

        let label = display_title_for_source(&trimmed);
        let saved_item = self.store.find_recent(&trimmed).cloned();
        let resume_at = if self.store.settings().remember_position {
            saved_item.and_then(|item| {
                let near_end =
                    item.duration_secs > 10.0 && item.position_secs >= item.duration_secs - 5.0;
                if item.position_secs > 5.0 && !near_end {
                    Some(item.position_secs)
                } else {
                    None
                }
            })
        } else {
            None
        };

        self.store.record_recent(&trimmed, &label);
        self.current_source = Some(trimmed.clone());
        self.is_stream = is_stream_url(&trimmed);
        self.title = Some(SharedString::from(label));
        self.pending_resume_hud_secs = resume_at;
        self.loading = true;
        self.buffering = false;
        self.buffer_percent = 0;
        self.cached_until_secs = 0.0;
        self.cache_duration_secs = 0.0;
        self.cache_speed_bps = 0;
        self.seeking = false;
        self.last_log_error = None;
        self.retry_attempt = 0;
        self.retry_at = None;
        self.resume_after_retry_secs = None;
        self.stable_playback_since = None;
        self.error_message = None;
        self.error_retryable = false;
        self.screen = AppScreen::Player;
        self.paused = false;
        self.eof_reached = false;
        self.position_secs = resume_at.unwrap_or(0.0);
        self.duration_secs = 0.0;
        self.tracks.clear();
        self.active_menu = None;
        self.last_pointer_move = Instant::now();
        self.last_progress_save = Instant::now();
        self.controls_visible = true;

        let default_speed = self.store.settings().default_speed.clamp(0.25, 4.0);
        self.speed = default_speed;
        let _ = player.set_speed(default_speed);
        if let Err(err) = player.load_at(trimmed, resume_at) {
            self.loading = false;
            self.error_message = Some(SharedString::from(format!("Could not open media: {err}")));
            self.error_retryable = self.is_stream;
        }
        cx.notify();
    }

    fn retry_current_source(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(src) = self.current_source.clone() else {
            return;
        };
        let Some(player) = &self.player else {
            return;
        };
        if manual {
            self.retry_attempt = 0;
            self.error_message = None;
            self.error_retryable = false;
        }
        let resume_at = self
            .resume_after_retry_secs
            .take()
            .or_else(|| (self.position_secs > 2.0).then_some(self.position_secs));
        self.retry_at = None;
        self.loading = true;
        self.buffering = false;
        self.buffer_percent = 0;
        self.seeking = false;
        self.last_log_error = None;
        self.eof_reached = false;
        self.paused = false;
        self.controls_visible = true;
        self.last_pointer_move = Instant::now();
        if let Err(err) = player.load_at(src, resume_at) {
            self.loading = false;
            self.error_message = Some(SharedString::from(format!("Retry failed: {err}")));
            self.error_retryable = true;
        }
        cx.notify();
    }

    fn return_to_home(&mut self, cx: &mut Context<Self>) {
        self.persist_current_progress();
        if let Some(player) = &self.player {
            let _ = player.stop();
        }
        self.screen = AppScreen::Home;
        self.current_source = None;
        self.is_stream = false;
        self.pending_resume_hud_secs = None;
        self.loading = false;
        self.buffering = false;
        self.buffer_percent = 0;
        self.cached_until_secs = 0.0;
        self.cache_duration_secs = 0.0;
        self.cache_speed_bps = 0;
        self.seeking = false;
        self.last_log_error = None;
        self.retry_attempt = 0;
        self.retry_at = None;
        self.resume_after_retry_secs = None;
        self.stable_playback_since = None;
        self.error_message = None;
        self.error_retryable = false;
        self.paused = false;
        self.eof_reached = false;
        self.title = None;
        self.tracks.clear();
        self.active_menu = None;
        self.hud = None;
        self.position_secs = 0.0;
        self.duration_secs = 0.0;
        self.video_size = None;
        if let Some(prev) = self.current_frame.take() {
            self.retired_frames.push(prev);
        }
        self.controls_visible = true;
        cx.notify();
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Settings {
            self.settings_return_screen = self.screen;
            self.screen = AppScreen::Settings;
            self.active_menu = None;
            self.confirm_clear_history = false;
            cx.notify();
        }
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.confirm_clear_history = false;
        self.screen = match self.settings_return_screen {
            AppScreen::Player if self.current_source.is_some() => AppScreen::Player,
            _ => AppScreen::Home,
        };
        cx.notify();
    }

    fn update_settings(&mut self, f: impl FnOnce(&mut AppSettings), cx: &mut Context<Self>) {
        f(self.store.settings_mut());
        let _ = self.store.save();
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
                this.active_menu = None;
                this.show_hud(LucideIcon::Captions, "Subtitle loaded");
                cx.notify();
            });
        })
        .detach();
    }

    fn adjust_volume(&mut self, delta: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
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
        self.store.settings_mut().volume = next;
        self.store.settings_mut().muted = self.muted;
        let _ = self.store.save();
        self.volume_slider.update(cx, |slider, cx| {
            slider.set_value(next as f32, window, cx);
        });
        let icon = if self.muted || next <= 0.1 {
            LucideIcon::VolumeX
        } else if next < 50.0 {
            LucideIcon::Volume1
        } else {
            LucideIcon::Volume2
        };
        self.show_hud(icon, format!("Volume {}%", next.round() as i32));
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

    fn toggle_pause(&mut self, reveal_controls: bool, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        let next_paused = if self.eof_reached && self.paused {
            let _ = player.seek_absolute(0.0);
            self.position_secs = 0.0;
            self.eof_reached = false;
            self.paused = false;
            let _ = player.set_paused(false);
            false
        } else {
            let next = !self.paused;
            self.paused = next;
            let _ = player.set_paused(next);
            next
        };
        if reveal_controls {
            self.last_pointer_move = Instant::now();
            self.controls_visible = true;
        } else if next_paused {
            self.show_hud(LucideIcon::Pause, "Paused");
        } else {
            self.show_hud(LucideIcon::Play, "Playing");
        }
        cx.notify();
    }

    fn show_hud(&mut self, icon: LucideIcon, message: impl Into<String>) {
        self.hud = Some(HudOverlay {
            icon,
            label: message.into(),
            shown_at: Instant::now(),
        });
    }

    fn toggle_menu(&mut self, menu: ActiveMenu, cx: &mut Context<Self>) {
        if self.active_menu == Some(menu) {
            self.active_menu = None;
        } else {
            self.active_menu = Some(menu);
            if matches!(
                menu,
                ActiveMenu::Audio | ActiveMenu::Subtitles | ActiveMenu::Info
            ) && let Some(player) = &self.player
            {
                let _ = player.refresh_tracks();
            }
        }
        self.last_pointer_move = Instant::now();
        self.controls_visible = true;
        cx.notify();
    }

    fn set_speed_value(&mut self, next: f64, reveal_controls: bool, cx: &mut Context<Self>) {
        let clamped = next.clamp(0.25, 4.0);
        self.speed = clamped;
        if let Some(player) = &self.player {
            let _ = player.set_speed(clamped);
        }
        let icon = if (clamped - 1.0).abs() < 0.01 {
            LucideIcon::RotateCcw
        } else if clamped < 1.0 {
            LucideIcon::Rewind
        } else {
            LucideIcon::FastForward
        };
        self.show_hud(icon, format!("Speed {}", format_speed(clamped)));
        if reveal_controls {
            self.last_pointer_move = Instant::now();
            self.controls_visible = true;
        }
        cx.notify();
    }

    fn step_speed(&mut self, direction: i32, reveal_controls: bool, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let idx = SPEED_PRESETS
            .iter()
            .position(|p| (*p - self.speed).abs() < 0.01)
            .unwrap_or_else(|| {
                // Find the closest preset when speed was set to a custom value.
                SPEED_PRESETS
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        (**a - self.speed)
                            .abs()
                            .total_cmp(&(**b - self.speed).abs())
                    })
                    .map(|(i, _)| i)
                    .unwrap_or(3)
            }) as i32;
        let next_idx = (idx + direction).clamp(0, SPEED_PRESETS.len() as i32 - 1) as usize;
        self.set_speed_value(SPEED_PRESETS[next_idx], reveal_controls, cx);
    }

    fn seek_by(&mut self, delta: f64, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let target = if self.duration_secs > 0.0 {
            (self.position_secs + delta).clamp(0.0, self.duration_secs)
        } else {
            (self.position_secs + delta).max(0.0)
        };
        self.position_secs = target;
        if let Some(player) = &self.player {
            let _ = player.seek_relative(delta);
        }
        let (icon, sign) = if delta < 0.0 {
            (LucideIcon::Rewind, "-")
        } else {
            (LucideIcon::FastForward, "+")
        };
        let amount = delta.abs().round() as i64;
        self.show_hud(icon, format!("{sign}{amount}s · {}", format_time(target)));
        cx.notify();
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_pause(false, cx);
    }

    fn on_seek_back(&mut self, _: &SeekBack, _: &mut Window, cx: &mut Context<Self>) {
        let step = self.store.settings().seek_step_secs;
        self.seek_by(-step, cx);
    }

    fn on_seek_forward(&mut self, _: &SeekForward, _: &mut Window, cx: &mut Context<Self>) {
        let step = self.store.settings().seek_step_secs;
        self.seek_by(step, cx);
    }

    fn on_seek_back_large(&mut self, _: &SeekBackLarge, _: &mut Window, cx: &mut Context<Self>) {
        self.seek_by(-10.0, cx);
    }

    fn on_seek_forward_large(
        &mut self,
        _: &SeekForwardLarge,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.seek_by(10.0, cx);
    }

    fn on_volume_up(&mut self, _: &VolumeUp, window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_volume(5.0, window, cx);
    }

    fn on_volume_down(&mut self, _: &VolumeDown, window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_volume(-5.0, window, cx);
    }

    fn on_speed_down(&mut self, _: &SpeedDown, _: &mut Window, cx: &mut Context<Self>) {
        self.step_speed(-1, false, cx);
    }

    fn on_speed_up(&mut self, _: &SpeedUp, _: &mut Window, cx: &mut Context<Self>) {
        self.step_speed(1, false, cx);
    }

    fn on_speed_reset(&mut self, _: &SpeedReset, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Player {
            self.set_speed_value(1.0, false, cx);
        }
    }

    fn on_toggle_mute(&mut self, _: &ToggleMute, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let next = !self.muted;
        self.muted = next;
        if let Some(player) = &self.player {
            let _ = player.set_muted(next);
        }
        self.store.settings_mut().muted = next;
        let _ = self.store.save();
        if next {
            self.show_hud(LucideIcon::VolumeX, "Muted");
        } else {
            let icon = if self.volume < 50.0 {
                LucideIcon::Volume1
            } else {
                LucideIcon::Volume2
            };
            self.show_hud(icon, format!("Volume {}%", self.volume.round() as i32));
        }
        cx.notify();
    }

    fn on_toggle_fullscreen(
        &mut self,
        _: &ToggleFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player {
            window.toggle_fullscreen();
            cx.notify();
        }
    }

    fn on_handle_escape(&mut self, _: &HandleEscape, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_menu.is_some() {
            self.active_menu = None;
            cx.notify();
        } else if window.is_fullscreen() {
            window.toggle_fullscreen();
            cx.notify();
        } else if self.screen == AppScreen::Settings {
            self.close_settings(cx);
        }
    }

    fn on_open_file(&mut self, _: &OpenFile, _: &mut Window, cx: &mut Context<Self>) {
        self.prompt_open_file(cx);
    }

    fn on_focus_url(&mut self, _: &FocusUrl, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Home {
            self.return_to_home(cx);
        }
        self.url_input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Settings {
            self.close_settings(cx);
        } else {
            self.open_settings(cx);
        }
    }

    fn on_toggle_audio_menu(
        &mut self,
        _: &ToggleAudioMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player {
            self.toggle_menu(ActiveMenu::Audio, cx);
        }
    }

    fn on_toggle_subtitles_menu(
        &mut self,
        _: &ToggleSubtitlesMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player {
            self.toggle_menu(ActiveMenu::Subtitles, cx);
        }
    }

    fn on_toggle_info_menu(&mut self, _: &ToggleInfoMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Player {
            self.toggle_menu(ActiveMenu::Info, cx);
        }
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
            .hover(|s| s.bg(palette.raised))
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

    fn render_popover_menu(
        &mut self,
        menu: ActiveMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = PlayerPalette::default();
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
        let source_display = self
            .current_source
            .clone()
            .unwrap_or_else(|| "—".to_string());
        let app_ver = format!("v{}", env!("CARGO_PKG_VERSION"));

        let (title, width) = match menu {
            ActiveMenu::Speed => ("Playback speed", px(252.)),
            ActiveMenu::Audio => ("Audio", px(280.)),
            ActiveMenu::Subtitles => ("Subtitles", px(288.)),
            ActiveMenu::More => ("Menu", px(220.)),
            ActiveMenu::Info => ("Media info", px(300.)),
        };

        v_flex()
            .id("active-popover")
            .w(width)
            .max_h(px(400.))
            .rounded(px(12.))
            .bg(palette.panel.opacity(0.97))
            .border_1()
            .border_color(palette.panel_border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(palette.panel_border)
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text)
                            .child(title),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .when(
                                matches!(menu, ActiveMenu::Audio | ActiveMenu::Subtitles),
                                |row| {
                                    row.child(
                                        div()
                                            .id("popover-refresh")
                                            .size(px(22.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(5.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(palette.raised))
                                            .tooltip(|window, cx| {
                                                Tooltip::new("Refresh tracks").build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(player) = &this.player {
                                                    let _ = player.refresh_tracks();
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                Icon::new(LucideIcon::RefreshCw)
                                                    .size(px(12.))
                                                    .text_color(palette.secondary_text),
                                            ),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .id("popover-close")
                                    .size(px(22.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(5.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.raised))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_menu = None;
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::X)
                                            .size(px(12.))
                                            .text_color(palette.secondary_text),
                                    ),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("popover-scroll")
                    .overflow_y_scroll()
                    .p_2p5()
                    .gap_2p5()
                    .when(menu == ActiveMenu::Speed, |el| {
                        el.child(h_flex().flex_wrap().gap_1p5().children(
                            SPEED_PRESETS.into_iter().map(|preset| {
                                let selected = (speed - preset).abs() < 0.01;
                                let is_normal = (preset - 1.0).abs() < 0.01;
                                let label = if is_normal {
                                    "1×".to_string()
                                } else {
                                    format_speed(preset)
                                };
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "spd-{preset}"
                                    ))))
                                    .w(px(68.))
                                    .py_1p5()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.))
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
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
                                        this.set_speed_value(preset, false, cx);
                                    }))
                                    .child(label)
                            }),
                        ))
                        .child(
                            h_flex()
                                .pt_1()
                                .border_t_1()
                                .border_color(palette.panel_border)
                                .gap_1p5()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .id("speed-step-minus")
                                        .px_2p5()
                                        .py_1()
                                        .rounded(px(6.))
                                        .bg(palette.raised)
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .text_color(palette.text)
                                        .hover(|s| s.bg(palette.track))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.step_speed(-1, false, cx);
                                        }))
                                        .child("-"),
                                )
                                .child(
                                    div()
                                        .id("speed-reset-normal")
                                        .flex_1()
                                        .py_1()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap_1p5()
                                        .text_size(px(12.))
                                        .bg(if (speed - 1.0).abs() < 0.01 {
                                            palette.window_bg
                                        } else {
                                            palette.downloaded.opacity(0.22)
                                        })
                                        .text_color(if (speed - 1.0).abs() < 0.01 {
                                            palette.secondary_text
                                        } else {
                                            palette.played
                                        })
                                        .hover(|s| s.bg(palette.track))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_speed_value(1.0, false, cx);
                                        }))
                                        .child("Normal (1×)"),
                                )
                                .child(
                                    div()
                                        .id("speed-step-plus")
                                        .px_2p5()
                                        .py_1()
                                        .rounded(px(6.))
                                        .bg(palette.raised)
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .text_color(palette.text)
                                        .hover(|s| s.bg(palette.track))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.step_speed(1, false, cx);
                                        }))
                                        .child("+"),
                                ),
                        )
                    })
                    .when(menu == ActiveMenu::Audio, |el| {
                        el.child(
                            v_flex()
                                .gap_1()
                                .when(audio_tracks.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.secondary_text)
                                            .px_2()
                                            .py_1()
                                            .child("No audio tracks detected yet."),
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
                                            this.active_menu = None;
                                            this.show_hud(
                                                LucideIcon::Languages,
                                                format!("Audio: {hud_label}"),
                                            );
                                            cx.notify();
                                        }),
                                    )
                                })),
                        )
                        .child(
                            div()
                                .pt_2()
                                .border_t_1()
                                .border_color(palette.panel_border)
                                .child(delay_controls(
                                    "Audio delay",
                                    audio_delay,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        let next =
                                            ((this.audio_delay_secs - 0.1) * 100.0).round() / 100.0;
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
                                        let next =
                                            ((this.audio_delay_secs + 0.1) * 100.0).round() / 100.0;
                                        this.audio_delay_secs = next;
                                        if let Some(player) = &this.player {
                                            let _ = player.set_audio_delay(next);
                                        }
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .when(menu == ActiveMenu::Subtitles, |el| {
                        el.child(
                            v_flex()
                                .gap_1()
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
                                        this.active_menu = None;
                                        this.show_hud(LucideIcon::Captions, "Subtitles: Off");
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
                                            .child("No embedded subtitles detected."),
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
                                            this.active_menu = None;
                                            this.show_hud(
                                                LucideIcon::Captions,
                                                format!("Subtitles: {hud_label}"),
                                            );
                                            cx.notify();
                                        }),
                                    )
                                })),
                        )
                        .child(
                            Button::new("load-sub-file")
                                .small()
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
                        .child(
                            div()
                                .pt_2()
                                .border_t_1()
                                .border_color(palette.panel_border)
                                .child(delay_controls(
                                    "Subtitle delay",
                                    sub_delay,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        let next =
                                            ((this.sub_delay_secs - 0.1) * 100.0).round() / 100.0;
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
                                        let next =
                                            ((this.sub_delay_secs + 0.1) * 100.0).round() / 100.0;
                                        this.sub_delay_secs = next;
                                        if let Some(player) = &this.player {
                                            let _ = player.set_subtitle_delay(next);
                                        }
                                        cx.notify();
                                    }),
                                )),
                        )
                    })
                    .when(menu == ActiveMenu::More, |el| {
                        el.child(
                            v_flex()
                                .gap_0p5()
                                .child(menu_row(
                                    "menu-info",
                                    LucideIcon::Info,
                                    "Media info",
                                    "I",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = Some(ActiveMenu::Info);
                                        if let Some(player) = &this.player {
                                            let _ = player.refresh_tracks();
                                        }
                                        cx.notify();
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-open-file",
                                    LucideIcon::FolderOpen,
                                    "Open file…",
                                    "Ctrl+O",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = None;
                                        this.prompt_open_file(cx);
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-settings",
                                    LucideIcon::Settings,
                                    "Settings",
                                    "Ctrl+,",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.open_settings(cx);
                                    }),
                                ))
                                .child(div().my_1().h(px(1.)).bg(palette.panel_border))
                                .child(menu_row(
                                    "menu-home",
                                    LucideIcon::ArrowLeft,
                                    "Back to home",
                                    "",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.return_to_home(cx);
                                    }),
                                )),
                        )
                    })
                    .when(menu == ActiveMenu::Info, |el| {
                        let state_label = if self.retry_at.is_some() {
                            format!("Retrying ({}/{MAX_STREAM_RETRIES})", self.retry_attempt)
                        } else if self.loading {
                            "Loading".to_string()
                        } else if self.buffering {
                            format!("Buffering {}%", self.buffer_percent)
                        } else if self.seeking {
                            "Seeking".to_string()
                        } else if self.paused {
                            "Paused".to_string()
                        } else {
                            "Playing".to_string()
                        };
                        let buffered_label = if self.cache_duration_secs > 0.05 {
                            format!("{:.1}s", self.cache_duration_secs)
                        } else {
                            "—".to_string()
                        };
                        let dl_speed_label = if self.cache_speed_bps > 0 {
                            format_bitrate(self.cache_speed_bps)
                        } else {
                            "—".to_string()
                        };
                        el.child(
                            v_flex()
                                .gap_1()
                                .child(info_row("State", state_label, palette))
                                .child(info_row("Buffered", buffered_label, palette))
                                .child(info_row("Download speed", dl_speed_label, palette))
                                .child(info_row("Resolution", resolution, palette))
                                .child(info_row("Renderer", backend_name.to_string(), palette))
                                .child(info_row("Decoder", hwdec_name, palette))
                                .child(info_row("Audio tracks", audio_count.to_string(), palette))
                                .child(info_row("Subtitle tracks", sub_count.to_string(), palette))
                                .child(info_row("libmpv API", mpv_ver, palette))
                                .child(info_row("v-player", app_ver, palette))
                                .child(
                                    v_flex()
                                        .pt_1p5()
                                        .gap_0p5()
                                        .child(section_label("Source", palette))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(palette.secondary_text)
                                                .child(source_display),
                                        ),
                                ),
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
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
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
        let all_recent = self.store.recent().to_vec();
        let has_files = all_recent.iter().any(|r| !r.is_stream);
        let has_streams = all_recent.iter().any(|r| r.is_stream);
        let show_filters = has_files && has_streams;
        let filter = self.recent_filter;
        let filtered_recent: Vec<RecentItem> = all_recent
            .into_iter()
            .filter(|r| match filter {
                RecentFilter::All => true,
                RecentFilter::Files => !r.is_stream,
                RecentFilter::Streams => r.is_stream,
            })
            .collect();
        let version = env!("CARGO_PKG_VERSION");
        let now = now_unix_secs();

        v_flex()
            .id("home-scroll")
            .size_full()
            .overflow_y_scroll()
            .bg(palette.window_bg)
            .px_8()
            .py_10()
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(680.))
                    .gap_6()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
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
                                    .when(self.current_source.is_some(), |row| {
                                        row.child(
                                            Button::new("resume-current")
                                                .small()
                                                .label("Back to playback")
                                                .icon(
                                                    Icon::new(LucideIcon::Play)
                                                        .size(px(12.))
                                                        .text_color(palette.text),
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.screen = AppScreen::Player;
                                                    cx.notify();
                                                })),
                                        )
                                    }),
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
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(palette.text)
                                                    .child("Recent"),
                                            )
                                            .when(show_filters, |row| {
                                                row.child(filter_chip(
                                                    "filter-all",
                                                    "All",
                                                    filter == RecentFilter::All,
                                                    palette,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.recent_filter = RecentFilter::All;
                                                        cx.notify();
                                                    }),
                                                ))
                                                .child(filter_chip(
                                                    "filter-files",
                                                    "Files",
                                                    filter == RecentFilter::Files,
                                                    palette,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.recent_filter = RecentFilter::Files;
                                                        cx.notify();
                                                    }),
                                                ))
                                                .child(filter_chip(
                                                    "filter-streams",
                                                    "Streams",
                                                    filter == RecentFilter::Streams,
                                                    palette,
                                                    cx.listener(|this, _, _, cx| {
                                                        this.recent_filter = RecentFilter::Streams;
                                                        cx.notify();
                                                    }),
                                                ))
                                            }),
                                    )
                                    .when(!self.store.recent().is_empty(), |row| {
                                        row.child(
                                            div()
                                                .id("clear-recent-home")
                                                .px_2()
                                                .py_0p5()
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .text_size(px(12.))
                                                .text_color(palette.secondary_text)
                                                .hover(|s| {
                                                    s.bg(palette.raised).text_color(palette.text)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.store.clear_recent();
                                                    cx.notify();
                                                }))
                                                .child("Clear"),
                                        )
                                    }),
                            )
                            .when(filtered_recent.is_empty(), |col| {
                                col.child(
                                    div()
                                        .w_full()
                                        .px_4()
                                        .py_6()
                                        .rounded(px(8.))
                                        .bg(palette.panel.opacity(0.6))
                                        .border_1()
                                        .border_color(palette.panel_border)
                                        .text_size(px(13.))
                                        .text_color(palette.secondary_text)
                                        .child("Recently played files and streams will appear here."),
                                )
                            })
                            .children(filtered_recent.into_iter().map(|item| {
                                let id = ElementId::Name(SharedString::from(format!(
                                    "recent-{}",
                                    item.source
                                )));
                                let rm_id = ElementId::Name(SharedString::from(format!(
                                    "recent-rm-{}",
                                    item.source
                                )));
                                let source_open = item.source.clone();
                                let source_remove = item.source.clone();
                                let subtitle = recent_subtitle(&item.source, item.is_stream);
                                let progress_ratio = if item.duration_secs > 0.0 {
                                    (item.position_secs / item.duration_secs).clamp(0.0, 1.0) as f32
                                } else {
                                    0.0
                                };
                                let time_label = if item.duration_secs > 0.0 {
                                    format!(
                                        "{} / {}",
                                        format_time(item.position_secs),
                                        format_time(item.duration_secs)
                                    )
                                } else if item.position_secs > 1.0 {
                                    format_time(item.position_secs)
                                } else if item.is_stream {
                                    "Stream".to_string()
                                } else {
                                    "Ready".to_string()
                                };
                                let age_label = format_relative_time(now, item.last_played_unix);
                                let icon = if item.is_stream {
                                    LucideIcon::Globe
                                } else {
                                    LucideIcon::Film
                                };

                                h_flex()
                                    .id(id)
                                    .w_full()
                                    .px_3()
                                    .py_2p5()
                                    .gap_3()
                                    .rounded(px(8.))
                                    .items_center()
                                    .justify_between()
                                    .bg(palette.panel)
                                    .border_1()
                                    .border_color(palette.panel_border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.raised))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_source(source_open.clone(), cx);
                                    }))
                                    .child(
                                        div()
                                            .size(px(32.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(6.))
                                            .bg(palette.window_bg)
                                            .child(Icon::new(icon).size(px(15.)).text_color(
                                                if item.is_stream {
                                                    palette.downloaded
                                                } else {
                                                    palette.secondary_text
                                                },
                                            )),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_size(px(14.))
                                                    .text_color(palette.text)
                                                    .truncate()
                                                    .child(item.title),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .items_center()
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(palette.secondary_text)
                                                            .truncate()
                                                            .child(subtitle),
                                                    )
                                                    .when(!age_label.is_empty(), |r| {
                                                        r.child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(palette.secondary_text)
                                                                .flex_shrink_0()
                                                                .child(format!("· {age_label}")),
                                                        )
                                                    }),
                                            )
                                            .when(progress_ratio > 0.01, |col| {
                                                col.child(
                                                    div()
                                                        .w_full()
                                                        .h(px(3.))
                                                        .rounded_full()
                                                        .bg(palette.track)
                                                        .child(
                                                            div()
                                                                .h_full()
                                                                .w(relative(progress_ratio))
                                                                .rounded_full()
                                                                .bg(palette.played),
                                                        ),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(palette.secondary_text)
                                                    .child(time_label),
                                            )
                                            .child(
                                                div()
                                                    .id(rm_id)
                                                    .size(px(24.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(5.))
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(palette.track))
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("Remove from recent")
                                                            .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.store
                                                                .remove_recent(&source_remove);
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(
                                                        Icon::new(LucideIcon::X)
                                                            .size(px(13.))
                                                            .text_color(palette.secondary_text),
                                                    ),
                                            ),
                                    )
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_4()
                            .flex_wrap()
                            .child(shortcut_hint("Space", "Play / Pause", palette))
                            .child(shortcut_hint("← / →", "Seek", palette))
                            .child(shortcut_hint("1", "1× speed", palette))
                            .child(shortcut_hint("F", "Fullscreen", palette))
                            .child(shortcut_hint("Ctrl+,", "Settings", palette)),
                    )
                    .child(
                        h_flex()
                            .pt_3()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(palette.secondary_text)
                                    .child(format!("v-player v{version}")),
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

    fn render_settings_page(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = PlayerPalette::default();
        let settings = self.store.settings().clone();
        let recent_count = self.store.recent().len();
        let store_path = self.store.path().display().to_string();
        let version = env!("CARGO_PKG_VERSION");
        let confirm_clear = self.confirm_clear_history;

        let update_status = match &self.update_state {
            UpdateState::Idle => "Not checked yet".to_string(),
            UpdateState::Checking => "Checking for updates…".to_string(),
            UpdateState::UpToDate => "You are on the latest version.".to_string(),
            UpdateState::Available { version: next } => format!("Update v{next} is available."),
            UpdateState::Downloading {
                version: next,
                progress,
            } => format!("Downloading v{next} ({progress}%)…"),
            UpdateState::ReadyToRestart { version: next } => {
                format!("Restarting to install v{next}…")
            }
            UpdateState::Portable => "Portable build (auto-update unavailable).".to_string(),
            UpdateState::Error(msg) => format!("Update check failed: {msg}"),
        };
        let update_btn_label = if matches!(self.update_state, UpdateState::Available { .. }) {
            "Install & restart"
        } else {
            "Check for updates"
        };
        let backend_label = match self.backend {
            Some(SurfaceBackend::D3d11) => "Direct3D 11",
            Some(SurfaceBackend::Software) => "Software (CPU)",
            None => "Not loaded",
        };
        let api_label = match self.api_version {
            Some((maj, min)) => format!("libmpv API {maj}.{min}"),
            None => "libmpv missing".to_string(),
        };

        v_flex()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .bg(palette.window_bg)
            .px_8()
            .py_8()
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(640.))
                    .gap_6()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text)
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(palette.secondary_text)
                                    .child("Preferences are saved automatically."),
                            ),
                    )
                    // Playback
                    .child(
                        v_flex()
                            .gap_2()
                            .child(settings_section_title("Playback", palette))
                            .child(settings_row(
                                "Resume where you left off",
                                "Continue videos and streams from the last saved position.",
                                palette,
                                Switch::new("opt-remember-pos")
                                    .checked(settings.remember_position)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        let next = *checked;
                                        this.update_settings(|s| s.remember_position = next, cx);
                                    })),
                            ))
                            .child(settings_row(
                                "Hardware decoding",
                                "Use safe GPU acceleration (auto-safe) with software fallback.",
                                palette,
                                Switch::new("opt-hwdec")
                                    .checked(settings.hwdec_enabled)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        let next = *checked;
                                        if let Some(player) = &this.player {
                                            let _ = player.set_hwdec(next);
                                        }
                                        this.update_settings(|s| s.hwdec_enabled = next, cx);
                                    })),
                            ))
                            .child(settings_row(
                                "Default playback speed",
                                "Speed applied when opening a new file or stream.",
                                palette,
                                h_flex().gap_1().flex_wrap().children(
                                    DEFAULT_SPEED_PRESETS.into_iter().map(|preset| {
                                        let active = (settings.default_speed - preset).abs() < 0.01;
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "def-speed-{preset}"
                                            ))))
                                            .px_2()
                                            .py_1()
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .text_size(px(12.))
                                            .bg(if active {
                                                palette.downloaded.opacity(0.28)
                                            } else {
                                                palette.raised
                                            })
                                            .text_color(if active {
                                                palette.played
                                            } else {
                                                palette.text
                                            })
                                            .hover(|s| s.bg(palette.track))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.update_settings(
                                                    |s| s.default_speed = preset,
                                                    cx,
                                                );
                                            }))
                                            .child(format_speed(preset))
                                    }),
                                ),
                            ))
                            .child(settings_row(
                                "Keyboard seek step",
                                "Seconds jumped when pressing Left or Right arrow.",
                                palette,
                                h_flex().gap_1().children(SEEK_STEP_PRESETS.into_iter().map(
                                    |step| {
                                        let active = (settings.seek_step_secs - step).abs() < 0.1;
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "seek-step-{step}"
                                            ))))
                                            .px_2p5()
                                            .py_1()
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .text_size(px(12.))
                                            .bg(if active {
                                                palette.downloaded.opacity(0.28)
                                            } else {
                                                palette.raised
                                            })
                                            .text_color(if active {
                                                palette.played
                                            } else {
                                                palette.text
                                            })
                                            .hover(|s| s.bg(palette.track))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.update_settings(
                                                    |s| s.seek_step_secs = step,
                                                    cx,
                                                );
                                            }))
                                            .child(format!("{}s", step.round() as i32))
                                    },
                                )),
                            )),
                    )
                    // Subtitles
                    .child(
                        v_flex()
                            .gap_2()
                            .pt_4()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .child(settings_section_title("Subtitles", palette))
                            .child(settings_row(
                                "Auto-load matching subtitles",
                                "Automatically load .srt, .ass, or .vtt files beside local videos.",
                                palette,
                                Switch::new("opt-auto-subs")
                                    .checked(settings.auto_load_subtitles)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        let next = *checked;
                                        if let Some(player) = &this.player {
                                            let _ = player.set_auto_load_subtitles(next);
                                        }
                                        this.update_settings(|s| s.auto_load_subtitles = next, cx);
                                    })),
                            )),
                    )
                    // History & Storage
                    .child(
                        v_flex()
                            .gap_2()
                            .pt_4()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .child(settings_section_title("History & storage", palette))
                            .child(settings_row(
                                "Recent files & streams",
                                format!("{recent_count} saved item(s) · {store_path}"),
                                palette,
                                if confirm_clear {
                                    h_flex()
                                        .gap_1p5()
                                        .child(
                                            Button::new("cancel-clear-history")
                                                .small()
                                                .label("Cancel")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.confirm_clear_history = false;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("confirm-clear-history")
                                                .small()
                                                .danger()
                                                .label("Clear all")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.store.clear_recent();
                                                    this.confirm_clear_history = false;
                                                    cx.notify();
                                                })),
                                        )
                                        .into_any_element()
                                } else {
                                    Button::new("ask-clear-history")
                                        .small()
                                        .disabled(recent_count == 0)
                                        .label("Clear history")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_clear_history = true;
                                            cx.notify();
                                        }))
                                        .into_any_element()
                                },
                            )),
                    )
                    // Updates & About
                    .child(
                        v_flex()
                            .gap_2()
                            .pt_4()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .child(settings_section_title("Updates & about", palette))
                            .child(settings_row(
                                "Check for updates automatically",
                                "Silently check GitHub Releases 2 seconds after launch.",
                                palette,
                                Switch::new("opt-auto-updates")
                                    .checked(settings.auto_check_updates)
                                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                        let next = *checked;
                                        this.update_settings(|s| s.auto_check_updates = next, cx);
                                    })),
                            ))
                            .child(settings_row(
                                format!("v-player v{version}"),
                                update_status,
                                palette,
                                Button::new("settings-check-update")
                                    .small()
                                    .disabled(matches!(
                                        self.update_state,
                                        UpdateState::Checking
                                            | UpdateState::Downloading { .. }
                                            | UpdateState::ReadyToRestart { .. }
                                    ))
                                    .label(update_btn_label)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if matches!(
                                            this.update_state,
                                            UpdateState::Available { .. }
                                        ) {
                                            this.updater.download_and_restart();
                                        } else {
                                            this.updater.check_now();
                                        }
                                        cx.notify();
                                    })),
                            ))
                            .child(info_row("Renderer", backend_label.to_string(), palette))
                            .child(info_row("Engine", api_label, palette)),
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
        let buffered_ratio = if self.duration_secs > 0.0 && self.cached_until_secs > 0.0 {
            (self.cached_until_secs / self.duration_secs).clamp(ratio as f64, 1.0) as f32
        } else {
            0.0
        };
        let status_text: Option<String> = if let Some(deadline) = self.retry_at {
            let secs = deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil() as u32;
            Some(format!(
                "Retrying ({}/{MAX_STREAM_RETRIES}) in {secs}s…",
                self.retry_attempt
            ))
        } else if self.loading {
            Some(if self.is_stream {
                "Loading stream…".to_string()
            } else {
                "Loading…".to_string()
            })
        } else if self.buffering {
            let mut s = if self.buffer_percent > 0 && self.buffer_percent < 100 {
                format!("Buffering {}%", self.buffer_percent)
            } else {
                "Buffering…".to_string()
            };
            if self.cache_speed_bps > 0 {
                s.push_str(&format!(" · {}", format_bitrate(self.cache_speed_bps)));
            }
            Some(s)
        } else if self.seeking {
            Some("Seeking…".to_string())
        } else {
            None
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
        let sub_active = self
            .tracks
            .iter()
            .any(|t| t.kind == TrackKind::Subtitle && t.selected);
        let speed_modified = (self.speed - 1.0).abs() >= 0.01;
        let bounds_cell = self.seek_bar_bounds.clone();

        // VLC-inspired floating capsule: crisp seek bar on top, uncluttered transport below.
        div().w_full().flex().justify_center().px_6().pb_5().child(
            v_flex()
                .id("controls-capsule")
                .w_full()
                .max_w(px(900.))
                .px_4()
                .py_2p5()
                .gap_2()
                .rounded(px(14.))
                .bg(palette.panel.opacity(0.92))
                .border_1()
                .border_color(palette.panel_border)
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
                                .w(px(48.))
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
                                        // Downloaded/cached range in blue (matches design spec).
                                        .when(buffered_ratio > ratio + 0.002, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .left_0()
                                                    .top_0()
                                                    .h_full()
                                                    .w(relative(buffered_ratio))
                                                    .rounded_full()
                                                    .bg(palette.downloaded.opacity(0.65)),
                                            )
                                        })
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
                                .w(px(48.))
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
                        // Left: transport + volume (VLC order)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .id("play-pause-btn")
                                        .size(px(38.))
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
                                            this.toggle_pause(true, cx);
                                        }))
                                        .child(
                                            Icon::new(play_icon)
                                                .size(px(17.))
                                                .text_color(palette.play_button_fg),
                                        ),
                                )
                                .child(self.icon_button(
                                    "skip-back-btn",
                                    LucideIcon::SkipBack,
                                    "Back 10s (Shift+←)",
                                    false,
                                    |this, _, cx| {
                                        this.seek_by(-10.0, cx);
                                    },
                                    cx,
                                ))
                                .child(self.icon_button(
                                    "skip-forward-btn",
                                    LucideIcon::SkipForward,
                                    "Forward 10s (Shift+→)",
                                    false,
                                    |this, _, cx| {
                                        this.seek_by(10.0, cx);
                                    },
                                    cx,
                                ))
                                .child(div().w(px(1.)).h(px(18.)).mx_1().bg(palette.panel_border))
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
                                        this.store.settings_mut().muted = next;
                                        let _ = this.store.save();
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .child(div().w(px(88.)).child(Slider::new(&self.volume_slider))),
                        )
                        // Center: live buffering / loading / seeking / retry indicator
                        .when_some(status_text, |row, text| {
                            let is_retry = self.retry_at.is_some();
                            let icon = if is_retry {
                                LucideIcon::CircleAlert
                            } else {
                                LucideIcon::LoaderCircle
                            };
                            let color = if is_retry {
                                palette.warning
                            } else {
                                palette.downloaded
                            };
                            row.child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(palette.window_bg.opacity(0.85))
                                    .border_1()
                                    .border_color(color.opacity(0.45))
                                    .child(Icon::new(icon).size(px(12.)).text_color(color))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_retry {
                                                palette.warning
                                            } else {
                                                palette.text
                                            })
                                            .child(text),
                                    ),
                            )
                        })
                        // Right: speed popover, subtitles popover, audio popover, more, fullscreen
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .id("speed-menu-btn")
                                        .h(px(30.))
                                        .px_2()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(7.))
                                        .cursor_pointer()
                                        .text_size(px(12.))
                                        .font_weight(if speed_modified {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .when(
                                            self.active_menu == Some(ActiveMenu::Speed)
                                                || speed_modified,
                                            |s| s.bg(palette.downloaded.opacity(0.22)),
                                        )
                                        .text_color(if speed_modified {
                                            palette.downloaded
                                        } else {
                                            palette.text.opacity(0.92)
                                        })
                                        .hover(|s| s.bg(palette.raised))
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Playback speed (1 resets to 1×)")
                                                .build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_menu(ActiveMenu::Speed, cx);
                                        }))
                                        .child(format_speed(self.speed)),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .child(self.icon_button(
                                            "subtitles-menu-btn",
                                            LucideIcon::Captions,
                                            "Subtitles (S / C)",
                                            self.active_menu == Some(ActiveMenu::Subtitles),
                                            |this, _, cx| {
                                                this.toggle_menu(ActiveMenu::Subtitles, cx);
                                            },
                                            cx,
                                        ))
                                        .when(sub_active, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .bottom(px(4.))
                                                    .left(px(15.))
                                                    .size(px(4.))
                                                    .rounded_full()
                                                    .bg(palette.downloaded),
                                            )
                                        }),
                                )
                                .child(self.icon_button(
                                    "audio-menu-btn",
                                    LucideIcon::Languages,
                                    "Audio tracks (A)",
                                    self.active_menu == Some(ActiveMenu::Audio),
                                    |this, _, cx| {
                                        this.toggle_menu(ActiveMenu::Audio, cx);
                                    },
                                    cx,
                                ))
                                .child(self.icon_button(
                                    "more-menu-btn",
                                    LucideIcon::Ellipsis,
                                    "More options",
                                    matches!(
                                        self.active_menu,
                                        Some(ActiveMenu::More | ActiveMenu::Info)
                                    ),
                                    |this, _, cx| {
                                        this.toggle_menu(ActiveMenu::More, cx);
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

impl Drop for PlayerView {
    fn drop(&mut self) {
        if self.current_source.is_some() {
            self.persist_current_progress();
        }
    }
}

impl Render for PlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.retired_frames.drain(..) {
            cx.drop_image(old, Some(window));
        }
        self.sync_surface_size(window.bounds());
        let palette = PlayerPalette::default();
        let screen = self.screen;
        let title = match screen {
            AppScreen::Settings => SharedString::from("Settings"),
            AppScreen::Player => self
                .title
                .clone()
                .unwrap_or_else(|| SharedString::from("v-player")),
            AppScreen::Home => SharedString::from("v-player"),
        };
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
            .on_action(cx.listener(Self::on_speed_reset))
            .on_action(cx.listener(Self::on_toggle_mute))
            .on_action(cx.listener(Self::on_toggle_fullscreen))
            .on_action(cx.listener(Self::on_handle_escape))
            .on_action(cx.listener(Self::on_open_file))
            .on_action(cx.listener(Self::on_focus_url))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_toggle_audio_menu))
            .on_action(cx.listener(Self::on_toggle_subtitles_menu))
            .on_action(cx.listener(Self::on_toggle_info_menu))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first() {
                    this.open_source(first.to_string_lossy().into_owned(), cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                this.last_pointer_move = Instant::now();
                if this.screen == AppScreen::Player && !this.controls_visible {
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
            .when(
                !window.is_fullscreen() || screen != AppScreen::Player,
                |el| {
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
                                        .when(screen == AppScreen::Player, |row| {
                                            row.child(titlebar_icon_button(
                                                "back-to-home",
                                                LucideIcon::ArrowLeft,
                                                "Back to home",
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    this.return_to_home(cx);
                                                }),
                                            ))
                                        })
                                        .when(screen == AppScreen::Settings, |row| {
                                            row.child(titlebar_icon_button(
                                                "settings-back",
                                                LucideIcon::ArrowLeft,
                                                "Back",
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    this.close_settings(cx);
                                                }),
                                            ))
                                        })
                                        .child(
                                            Icon::new(if screen == AppScreen::Settings {
                                                LucideIcon::Settings
                                            } else {
                                                LucideIcon::Film
                                            })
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
                                        .gap_1p5()
                                        .items_center()
                                        .when_some(update_pill, |bar, pill| bar.child(pill))
                                        .when(screen != AppScreen::Settings, |bar| {
                                            bar.child(titlebar_icon_button(
                                                "open-settings-titlebar",
                                                LucideIcon::Settings,
                                                "Settings (Ctrl+,)",
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_settings(cx);
                                                }),
                                            ))
                                        }),
                                ),
                        ),
                    )
                },
            )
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
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_shrink_0()
                                .when(self.retry_at.is_some(), |row| {
                                    row.child(
                                        Button::new("cancel-retry-error")
                                            .small()
                                            .label("Cancel")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                            this.retry_at = None;
                                            this.error_message = Some(SharedString::from(
                                                "Auto-retry cancelled. Click Retry to try again.",
                                            ));
                                            this.error_retryable = true;
                                            cx.notify();
                                        })),
                                    )
                                })
                                .when(
                                    self.current_source.is_some()
                                        && (self.error_retryable || self.is_stream),
                                    |row| {
                                        row.child(
                                            Button::new("retry-error-btn")
                                                .small()
                                                .label(if self.retry_at.is_some() {
                                                    "Retry now"
                                                } else {
                                                    "Retry"
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.retry_current_source(true, cx);
                                                })),
                                        )
                                    },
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
                                            this.retry_at = None;
                                            cx.notify();
                                        }))
                                        .child(
                                            Icon::new(LucideIcon::X)
                                                .size(px(12.))
                                                .text_color(palette.secondary_text),
                                        ),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .overflow_hidden()
                    .bg(palette.video_surround)
                    .child(match screen {
                        AppScreen::Home => self.render_start_screen(cx).into_any_element(),
                        AppScreen::Settings => self.render_settings_page(cx).into_any_element(),
                        AppScreen::Player => {
                            if let Some(frame) = self.current_frame.clone() {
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
                                            if this.active_menu.is_some() {
                                                this.active_menu = None;
                                                cx.notify();
                                            } else if ev.click_count >= 2 {
                                                window.toggle_fullscreen();
                                                this.last_pointer_move = Instant::now();
                                                this.controls_visible = true;
                                                cx.notify();
                                            } else {
                                                this.toggle_pause(false, cx);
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
                            }
                        }
                    })
                    .when(screen == AppScreen::Player, |el| {
                        el.when_some(
                            self.hud.as_ref().map(|h| (h.icon, h.label.clone())),
                            |el, (icon, msg)| {
                                // VLC-style top-right OSD overlay so keyboard feedback
                                // never pops open the control bar or covers subtitles.
                                el.child(
                                    div()
                                        .absolute()
                                        .top_5()
                                        .right_6()
                                        .px_3p5()
                                        .py_2()
                                        .rounded(px(10.))
                                        .bg(palette.video_surround.opacity(0.78))
                                        .border_1()
                                        .border_color(palette.panel_border.opacity(0.8))
                                        .flex()
                                        .items_center()
                                        .gap_2p5()
                                        .child(
                                            Icon::new(icon)
                                                .size(px(18.))
                                                .text_color(palette.played),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(palette.played)
                                                .child(msg),
                                        ),
                                )
                            },
                        )
                        .when_some(self.active_menu, |el, menu| {
                            el.child(
                                div()
                                    .absolute()
                                    .right_6()
                                    .bottom(px(108.))
                                    .child(self.render_popover_menu(menu, cx)),
                            )
                        })
                        .when(self.controls_visible, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .child(self.render_controls(window, cx)),
                            )
                        })
                    }),
            )
    }
}

/// Title-bar button that prevents `TitleBar`'s window-move drag from swallowing clicks.
fn titlebar_icon_button(
    id: &'static str,
    icon: LucideIcon,
    tooltip_text: &'static str,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|s| s.bg(palette.raised))
        .active(|s| s.bg(palette.track))
        .tooltip(move |window, cx| Tooltip::new(tooltip_text).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
        .child(Icon::new(icon).size(px(14.)).text_color(palette.text))
}

fn filter_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(11.))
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

fn menu_row(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    shortcut: &'static str,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w_full()
        .px_2p5()
        .py_1p5()
        .rounded(px(6.))
        .cursor_pointer()
        .items_center()
        .justify_between()
        .hover(|s| s.bg(palette.raised))
        .on_click(on_click)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(Icon::new(icon).size(px(14.)).text_color(palette.text))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(palette.text)
                        .child(label),
                ),
        )
        .when(!shortcut.is_empty(), |row| {
            row.child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.secondary_text)
                    .child(shortcut),
            )
        })
}

fn settings_section_title(text: &'static str, palette: PlayerPalette) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.secondary_text)
        .child(text)
}

fn settings_row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    palette: PlayerPalette,
    control: impl IntoElement,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .py_2()
        .gap_4()
        .items_center()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(palette.text)
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette.secondary_text)
                        .child(description.into()),
                ),
        )
        .child(control)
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
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w_full()
        .px_2p5()
        .py_1p5()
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
    on_minus: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_reset: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_plus: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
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

fn display_title_for_source(source: &str) -> String {
    if is_stream_url(source) {
        let stripped = source
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(source);
        let without_query = stripped.split('?').next().unwrap_or(stripped);
        let last_seg = without_query.rsplit('/').next().unwrap_or(without_query);
        if !last_seg.is_empty() && !last_seg.contains(':') && last_seg.len() <= 80 {
            return last_seg.to_string();
        }
        return source.to_string();
    }
    std::path::Path::new(source)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| source.to_string())
}

fn recent_subtitle(source: &str, is_stream: bool) -> String {
    if is_stream {
        let rest = source.split_once("://").map(|(_, r)| r).unwrap_or(source);
        let host = rest.split('/').next().unwrap_or(rest);
        host.to_string()
    } else {
        std::path::Path::new(source)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }
}

fn format_relative_time(now_unix: u64, then_unix: u64) -> String {
    if then_unix == 0 || now_unix < then_unix {
        return String::new();
    }
    let delta = now_unix - then_unix;
    if delta < 60 {
        "Just now".to_string()
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else if delta < 172_800 {
        "Yesterday".to_string()
    } else {
        format!("{}d ago", delta / 86_400)
    }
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
        let s = format!("{speed:.2}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}×")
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

fn format_bitrate(bytes_per_sec: u64) -> String {
    let bps = bytes_per_sec as f64;
    if bps >= 1_048_576.0 {
        format!("{:.1} MB/s", bps / 1_048_576.0)
    } else if bps >= 1024.0 {
        format!("{:.0} KB/s", bps / 1024.0)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

/// Maps raw libmpv/FFmpeg errors into plain-English alerts and reports whether
/// automatic retry makes sense.
fn classify_stream_error(raw: &str, is_stream: bool) -> (String, bool) {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("403") || lower.contains("forbidden") {
        (
            "The server refused the link (403). It may have expired — paste it again.".to_string(),
            false,
        )
    } else if lower.contains("401") || lower.contains("unauthorized") {
        (
            "The server requires authorization (401) for this link.".to_string(),
            false,
        )
    } else if lower.contains("404") || lower.contains("not found") {
        (
            "Stream or file not found (404). Check the link and try again.".to_string(),
            false,
        )
    } else if lower.contains("410") || lower.contains("gone") {
        (
            "This link is no longer available (410). Paste a fresh link.".to_string(),
            false,
        )
    } else if lower.contains("429") || lower.contains("too many requests") {
        (
            "The server rate-limited requests (429).".to_string(),
            is_stream,
        )
    } else if lower.contains("503")
        || lower.contains("502")
        || lower.contains("504")
        || lower.contains("500")
    {
        (
            "The streaming server returned a temporary error.".to_string(),
            is_stream,
        )
    } else if lower.contains("tls") || lower.contains("ssl") || lower.contains("certificate") {
        (
            "Secure connection failed (TLS/certificate error).".to_string(),
            false,
        )
    } else if lower.contains("timed out") || lower.contains("timeout") {
        ("Connection timed out.".to_string(), is_stream)
    } else if lower.contains("failed to resolve")
        || lower.contains("name or service")
        || lower.contains("could not resolve")
        || lower.contains("no such host")
    {
        (
            "Could not reach the server. Check the URL and internet connection.".to_string(),
            is_stream,
        )
    } else if lower.contains("connection reset")
        || lower.contains("connection refused")
        || lower.contains("broken pipe")
        || lower.contains("end of file")
        || lower.contains("network")
    {
        ("Connection to the stream dropped.".to_string(), is_stream)
    } else if !is_stream {
        (
            format!("Could not play local file: {raw}. Check that it still exists."),
            false,
        )
    } else if lower.contains("unrecognized")
        || lower.contains("invalid data")
        || lower.contains("unsupported")
        || lower.contains("unknown format")
    {
        (
            "This stream format or codec could not be played.".to_string(),
            false,
        )
    } else {
        (format!("Stream error: {raw}."), true)
    }
}

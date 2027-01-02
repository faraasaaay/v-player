use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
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
use v_player_core::{CacheConfig, MpvPlayer, Player, PlayerEvent, TrackInfo, TrackKind};
use v_player_store::{
    AppSettings, CachePreset, DEFAULT_ACCENT_COLOR, RecentItem, RecentViewMode, SeekPrecision,
    SleepMode, Store, is_stream_url, now_unix_secs,
};
use v_player_surface::{CpuFrame, SurfaceBackend};

use crate::sleep_guard::{SleepGuard, system_animations_enabled};
use crate::theme::{
    ACCENT_SWATCHES, PlayerPalette, apply_player_theme, format_hex_rgb, parse_hex_rgb,
};
use crate::updater::{UpdateState, Updater};

actions!(
    v_player,
    [
        TogglePause,
        SeekBack,
        SeekForward,
        SeekBackLarge,
        SeekForwardLarge,
        FrameStepForward,
        FrameStepBack,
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
        ToggleVideoMenu,
        ToggleShortcutsMenu,
        CycleAbLoop,
        TakeScreenshot,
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
        KeyBinding::new(".", FrameStepForward, Some("PlayerView")),
        KeyBinding::new(",", FrameStepBack, Some("PlayerView")),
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
        KeyBinding::new("v", ToggleVideoMenu, Some("PlayerView")),
        KeyBinding::new("shift-/", ToggleShortcutsMenu, Some("PlayerView")),
        KeyBinding::new("l", CycleAbLoop, Some("PlayerView")),
        KeyBinding::new("ctrl-shift-s", TakeScreenshot, Some("PlayerView")),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppScreen {
    Home,
    Player,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Playback,
    Subtitles,
    Cache,
    Shortcuts,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeSection {
    Home,
    Files,
    Streams,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveMenu {
    Speed,
    Audio,
    Subtitles,
    More,
    Video,
    Info,
    Shortcuts,
}

struct HudOverlay {
    icon: LucideIcon,
    label: String,
    shown_at: Instant,
}

const SPEED_PRESETS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
const DEFAULT_SPEED_PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const SEEK_STEP_PRESETS: [f64; 4] = [5.0, 10.0, 15.0, 30.0];
const AUTO_HIDE_PRESETS: [u32; 5] = [1, 2, 3, 5, 0];
const VOLUME_STEP_PRESETS: [f64; 3] = [2.0, 5.0, 10.0];
const SUB_SCALE_PRESETS: [f64; 4] = [0.75, 1.0, 1.25, 1.5];
const SUB_POS_PRESETS: [(u32, &str); 3] = [(80, "Higher"), (96, "Default"), (105, "Lower")];
const CACHE_MB_PRESETS: [u32; 5] = [50, 100, 200, 500, 1024];
const CACHE_BACK_MB_PRESETS: [u32; 4] = [25, 50, 100, 250];
const READAHEAD_PRESETS: [u32; 6] = [2, 5, 10, 20, 60, 120];
const PAUSE_WAIT_PRESETS: [f64; 4] = [0.5, 1.0, 2.0, 4.0];
const TIMEOUT_PRESETS: [u32; 4] = [5, 10, 15, 30];
const RETRY_PRESETS: [u32; 4] = [0, 2, 3, 5];
const ASPECT_PRESETS: [(&str, Option<&str>); 6] = [
    ("Auto", None),
    ("16:9", Some("16:9")),
    ("16:10", Some("16:10")),
    ("4:3", Some("4:3")),
    ("21:9", Some("21:9")),
    ("2.35:1", Some("2.35:1")),
];

pub struct PlayerView {
    store: Store,
    sleep_guard: SleepGuard,
    reduce_motion: bool,
    screen: AppScreen,
    home_section: HomeSection,
    stream_modal_open: bool,
    settings_tab: SettingsTab,
    settings_return_screen: AppScreen,
    settings_query: String,
    shortcuts_query: String,
    recent_query: String,
    accent_hex_error: Option<&'static str>,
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
    aspect_override: Option<String>,
    zoom: f64,
    rotation: i32,
    loop_a: Option<f64>,
    loop_b: Option<f64>,
    tracks: Vec<TrackInfo>,
    active_menu: Option<ActiveMenu>,
    menu_opened_at: Instant,
    hud: Option<HudOverlay>,
    video_size: Option<(u32, u32)>,

    current_frame: Option<Arc<RenderImage>>,
    retired_frames: Vec<Arc<RenderImage>>,
    last_pointer_move: Instant,
    last_progress_save: Instant,
    last_tick_at: Instant,
    controls_target_visible: bool,
    controls_opacity: f32,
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
    recent_search_input: Entity<InputState>,
    settings_search_input: Entity<InputState>,
    shortcuts_search_input: Entity<InputState>,
    accent_hex_input: Entity<InputState>,
    user_agent_input: Entity<InputState>,
    referrer_input: Entity<InputState>,
    volume_slider: Entity<SliderState>,
    _volume_slider_sub: Subscription,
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
        let initial_volume = settings
            .volume
            .clamp(0.0, settings.volume_max.clamp(100.0, 200.0));
        let initial_muted = settings.muted;
        let initial_speed = settings.default_speed.clamp(0.25, 4.0);
        let reduce_motion = !system_animations_enabled();

        let url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g., https://example.com/stream.m3u8 or C:\\path\\video.mp4")
        });
        let recent_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search recent…"));
        let settings_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search settings…"));
        let shortcuts_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search shortcuts…"));
        let accent_hex_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("#D37918");
            st.set_value(settings.accent_color.clone(), window, cx);
            st
        });
        let user_agent_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Default libmpv User-Agent");
            if !settings.user_agent.is_empty() {
                st.set_value(settings.user_agent.clone(), window, cx);
            }
            st
        });
        let referrer_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Optional HTTP Referrer URL");
            if !settings.referrer.is_empty() {
                st.set_value(settings.referrer.clone(), window, cx);
            }
            st
        });
        let volume_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(settings.volume_max.clamp(100.0, 200.0) as f32)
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
                let _ = p.set_volume_max(settings.volume_max);
                let _ = p.set_volume(initial_volume);
                let _ = p.set_muted(initial_muted);
                let _ = p.set_speed(initial_speed);
                let _ = p.set_sub_scale(settings.sub_scale);
                let _ = p.set_sub_pos(settings.sub_pos);
                let _ = p.apply_cache_config(cache_config_from(&settings));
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
        subscriptions.push(cx.subscribe(
            &recent_search_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.recent_query = input.read(cx).value().trim().to_string();
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &settings_search_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.settings_query = input.read(cx).value().trim().to_string();
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &shortcuts_search_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    this.shortcuts_query = input.read(cx).value().trim().to_string();
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &accent_hex_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let raw = input.read(cx).value().trim().to_string();
                    if let Some(parsed) = parse_hex_rgb(&raw) {
                        let normalized = format_hex_rgb(parsed);
                        this.accent_hex_error = None;
                        this.store.settings_mut().accent_color = normalized.clone();
                        let _ = this.store.save();
                        apply_player_theme(&normalized, cx);
                        cx.notify();
                    } else if !raw.is_empty() {
                        this.accent_hex_error = Some("Enter a 3- or 6-digit hex color (#RRGGBB).");
                        cx.notify();
                    }
                } else if matches!(event, InputEvent::Change) {
                    let raw = input.read(cx).value().trim().to_string();
                    if let Some(parsed) = parse_hex_rgb(&raw) {
                        let normalized = format_hex_rgb(parsed);
                        this.accent_hex_error = None;
                        this.store.settings_mut().accent_color = normalized.clone();
                        let _ = this.store.save();
                        apply_player_theme(&normalized, cx);
                        cx.notify();
                    }
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &user_agent_input,
            |this, input, event: &InputEvent, cx| {
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::Blur | InputEvent::PressEnter { .. }
                ) {
                    let value = input.read(cx).value().trim().to_string();
                    this.store.settings_mut().user_agent = value;
                    this.apply_and_save_cache(cx);
                }
            },
        ));
        subscriptions.push(
            cx.subscribe(&referrer_input, |this, input, event: &InputEvent, cx| {
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::Blur | InputEvent::PressEnter { .. }
                ) {
                    let value = input.read(cx).value().trim().to_string();
                    this.store.settings_mut().referrer = value;
                    this.apply_and_save_cache(cx);
                }
            }),
        );
        let volume_slider_sub = cx.subscribe(&volume_slider, |this, _, event: &SliderEvent, cx| {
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
        });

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

        let now = Instant::now();
        let mut view = Self {
            store,
            sleep_guard: SleepGuard::new(),
            reduce_motion,
            screen: AppScreen::Home,
            home_section: HomeSection::Home,
            stream_modal_open: false,
            settings_tab: SettingsTab::General,
            settings_return_screen: AppScreen::Home,
            settings_query: String::new(),
            shortcuts_query: String::new(),
            recent_query: String::new(),
            accent_hex_error: None,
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
            aspect_override: None,
            zoom: 0.0,
            rotation: 0,
            loop_a: None,
            loop_b: None,
            tracks: Vec::new(),
            active_menu: None,
            menu_opened_at: now,
            hud: None,
            video_size: None,
            current_frame: None,
            retired_frames: Vec::new(),
            last_pointer_move: now,
            last_progress_save: now,
            last_tick_at: now,
            controls_target_visible: true,
            controls_opacity: 1.0,
            last_surface_size: (1280, 720),
            seek_bar_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_hovered: false,
            seek_dragging: false,
            seek_hover_ratio: None,
            updater: Updater::spawn(),
            update_state: UpdateState::Idle,
            auto_update_checked: false,
            started_at: now,
            url_input,
            recent_search_input,
            settings_search_input,
            shortcuts_search_input,
            accent_hex_input,
            user_agent_input,
            referrer_input,
            volume_slider,
            _volume_slider_sub: volume_slider_sub,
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
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick_at)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.last_tick_at = now;
        let mut dirty = false;

        // Keep display awake according to user's SleepMode preference.
        let keep_awake = match self.store.settings().sleep_mode {
            SleepMode::AlwaysOpen => true,
            SleepMode::WhilePlaying => {
                self.screen == AppScreen::Player
                    && self.current_source.is_some()
                    && !self.paused
                    && !self.eof_reached
            }
            SleepMode::Off => false,
        };
        self.sleep_guard.set_keep_awake(keep_awake);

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

        let max_retries = self.store.settings().max_stream_retries;
        let auto_reconnect = self.store.settings().auto_reconnect;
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
                        if self.current_source.is_some() {
                            self.loading = false;
                            self.error_message = None;
                            self.error_retryable = false;
                            self.retry_at = None;
                            if self.retry_attempt > 0 {
                                reconnected_hud = true;
                            }
                            self.stable_playback_since = Some(now);
                            if !title.is_empty() {
                                let clean = clean_media_title(&title, self.is_stream);
                                self.title = Some(SharedString::from(clean.clone()));
                                if let Some(src) = &self.current_source {
                                    self.store.update_progress(
                                        src,
                                        Some(&clean),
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
                                && auto_reconnect
                                && retryable
                                && self.retry_attempt < max_retries
                            {
                                self.retry_attempt += 1;
                                let delay_secs = match self.retry_attempt {
                                    1 => 1.5,
                                    2 => 3.0,
                                    3 => 5.0,
                                    _ => 8.0,
                                };
                                self.retry_at = Some(now + Duration::from_secs_f64(delay_secs));
                                self.resume_after_retry_secs =
                                    (self.position_secs > 2.0).then_some(self.position_secs);
                                self.error_message = Some(SharedString::from(format!(
                                    "{friendly} Retrying ({}/{max_retries})…",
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
            if now >= deadline {
                self.retry_at = None;
                self.retry_current_source(false, cx);
            }
        }

        if self.screen == AppScreen::Player && (self.loading || self.buffering || self.seeking) {
            dirty = true;
        }

        // Drive smooth popover entrance animation (~150ms).
        if self.active_menu.is_some()
            && !self.reduce_motion
            && self.menu_opened_at.elapsed() < Duration::from_millis(180)
        {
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

        let auto_hide_secs = self.store.settings().controls_auto_hide_secs;
        let idle_visible = auto_hide_secs == 0
            || self.last_pointer_move.elapsed() < Duration::from_secs(u64::from(auto_hide_secs));
        let should_show = self.screen != AppScreen::Player
            || self.seek_dragging
            || self.seek_hovered
            || self.active_menu.is_some()
            || self.loading
            || self.buffering
            || self.retry_at.is_some()
            || idle_visible;
        self.controls_target_visible = should_show;

        // Asymmetric fade/slide: fast show (150ms), gentle hide (260ms).
        let target = if should_show { 1.0_f32 } else { 0.0_f32 };
        if (self.controls_opacity - target).abs() > 0.005 {
            if self.reduce_motion {
                self.controls_opacity = target;
            } else if target > self.controls_opacity {
                self.controls_opacity = (self.controls_opacity + dt / 0.15).min(1.0);
            } else {
                self.controls_opacity = (self.controls_opacity - dt / 0.26).max(0.0);
            }
            dirty = true;
        } else if self.controls_opacity != target {
            self.controls_opacity = target;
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
        let pos = if self.duration_secs > 10.0 && self.position_secs >= self.duration_secs - 5.0 {
            0.0
        } else {
            self.position_secs
        };
        self.store
            .update_progress(&src, title.as_deref(), pos, self.duration_secs);
        let _ = self.store.save();
    }

    fn apply_and_save_cache(&mut self, cx: &mut Context<Self>) {
        let cfg = cache_config_from(self.store.settings());
        if let Some(player) = &self.player {
            let _ = player.apply_cache_config(cfg);
        }
        let _ = self.store.save();
        cx.notify();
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

        let is_stream = is_stream_url(&trimmed);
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
        self.stream_modal_open = false;
        self.current_source = Some(trimmed.clone());
        self.is_stream = is_stream;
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
        self.loop_a = None;
        self.loop_b = None;
        self.screen = AppScreen::Player;
        self.paused = false;
        self.eof_reached = false;
        self.position_secs = resume_at.unwrap_or(0.0);
        self.duration_secs = 0.0;
        self.tracks.clear();
        self.active_menu = None;
        self.last_pointer_move = Instant::now();
        self.last_progress_save = Instant::now();
        self.controls_target_visible = true;
        self.controls_opacity = 1.0;

        let target_speed = if self.store.settings().remember_speed {
            self.speed.clamp(0.25, 4.0)
        } else {
            self.store.settings().default_speed.clamp(0.25, 4.0)
        };
        self.speed = target_speed;
        let _ = player.set_speed(target_speed);
        let _ = player.set_ab_loop(None, None);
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
        self.controls_target_visible = true;
        self.controls_opacity = 1.0;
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
        self.loop_a = None;
        self.loop_b = None;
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
        self.controls_target_visible = true;
        self.controls_opacity = 1.0;
        cx.notify();
    }

    fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Settings {
            self.settings_return_screen = self.screen;
            self.screen = AppScreen::Settings;
            self.active_menu = None;
            self.confirm_clear_history = false;
        }
        self.settings_tab = tab;
        cx.notify();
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

    fn paste_and_play(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            self.error_message = Some(SharedString::from("Clipboard is empty."));
            cx.notify();
            return;
        };
        self.open_source(text, cx);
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

    fn capture_screenshot(&mut self, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        let dir = screenshot_dir();
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("v-player-{}.png", now_unix_secs()));
        match player.screenshot(path.to_string_lossy().into_owned()) {
            Ok(()) => self.show_hud(LucideIcon::Camera, "Screenshot saved"),
            Err(err) => {
                self.error_message = Some(SharedString::from(format!("Screenshot failed: {err}")))
            }
        }
        cx.notify();
    }

    fn cycle_ab_loop(&mut self, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let Some(player) = &self.player else {
            return;
        };
        match (self.loop_a, self.loop_b) {
            (None, _) => {
                let a = self.position_secs.max(0.0);
                self.loop_a = Some(a);
                self.loop_b = None;
                let _ = player.set_ab_loop(Some(a), None);
                self.show_hud(LucideIcon::Repeat, format!("Loop A: {}", format_time(a)));
            }
            (Some(a), None) => {
                let b = self.position_secs.max(a + 0.5);
                self.loop_b = Some(b);
                let _ = player.set_ab_loop(Some(a), Some(b));
                self.show_hud(
                    LucideIcon::Repeat,
                    format!("Loop: {}–{}", format_time(a), format_time(b)),
                );
            }
            (Some(_), Some(_)) => {
                self.loop_a = None;
                self.loop_b = None;
                let _ = player.set_ab_loop(None, None);
                self.show_hud(LucideIcon::Repeat, "Loop cleared");
            }
        }
        cx.notify();
    }

    fn adjust_volume(&mut self, delta: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != AppScreen::Player {
            return;
        }
        let max_vol = self.store.settings().volume_max.clamp(100.0, 200.0);
        let next = (self.volume + delta).clamp(0.0, max_vol);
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
            self.controls_target_visible = true;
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
            self.menu_opened_at = Instant::now();
            if matches!(
                menu,
                ActiveMenu::Audio | ActiveMenu::Subtitles | ActiveMenu::Info
            ) && let Some(player) = &self.player
            {
                let _ = player.refresh_tracks();
            }
        }
        self.last_pointer_move = Instant::now();
        self.controls_target_visible = true;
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
            self.controls_target_visible = true;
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

    fn on_frame_step_forward(
        &mut self,
        _: &FrameStepForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player
            && let Some(player) = &self.player
        {
            let _ = player.frame_step(true);
            self.paused = true;
            self.show_hud(LucideIcon::SkipForward, "Next frame");
            cx.notify();
        }
    }

    fn on_frame_step_back(&mut self, _: &FrameStepBack, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Player
            && let Some(player) = &self.player
        {
            let _ = player.frame_step(false);
            self.paused = true;
            self.show_hud(LucideIcon::SkipBack, "Previous frame");
            cx.notify();
        }
    }

    fn on_volume_up(&mut self, _: &VolumeUp, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.store.settings().volume_step;
        self.adjust_volume(step, window, cx);
    }

    fn on_volume_down(&mut self, _: &VolumeDown, window: &mut Window, cx: &mut Context<Self>) {
        let step = self.store.settings().volume_step;
        self.adjust_volume(-step, window, cx);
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
        if self.stream_modal_open {
            self.close_stream_modal(window, cx);
        } else if self.active_menu.is_some() {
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
        self.open_stream_modal(window, cx);
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == AppScreen::Settings {
            self.close_settings(cx);
        } else {
            self.open_settings(SettingsTab::General, cx);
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

    fn on_toggle_video_menu(
        &mut self,
        _: &ToggleVideoMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player {
            self.toggle_menu(ActiveMenu::Video, cx);
        }
    }

    fn on_toggle_shortcuts_menu(
        &mut self,
        _: &ToggleShortcutsMenu,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen == AppScreen::Player {
            self.toggle_menu(ActiveMenu::Shortcuts, cx);
        } else {
            self.open_settings(SettingsTab::About, cx);
        }
    }

    fn on_cycle_ab_loop(&mut self, _: &CycleAbLoop, _: &mut Window, cx: &mut Context<Self>) {
        self.cycle_ab_loop(cx);
    }

    fn on_take_screenshot(&mut self, _: &TakeScreenshot, _: &mut Window, cx: &mut Context<Self>) {
        self.capture_screenshot(cx);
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

    fn palette(&self) -> PlayerPalette {
        PlayerPalette::from_accent(&self.store.settings().accent_color)
    }

    fn set_accent_color(&mut self, hex: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parsed) = parse_hex_rgb(hex) else {
            return;
        };
        let normalized = format_hex_rgb(parsed);
        self.accent_hex_error = None;
        self.store.settings_mut().accent_color = normalized.clone();
        let _ = self.store.save();
        self.accent_hex_input.update(cx, |inp, cx| {
            inp.set_value(normalized.clone(), window, cx);
        });
        apply_player_theme(&normalized, cx);
        cx.notify();
    }

    fn rebuild_volume_slider(&mut self, max_v: f64, cx: &mut Context<Self>) {
        let clamped_max = max_v.clamp(100.0, 200.0);
        let clamped_vol = self.volume.clamp(0.0, clamped_max);
        self.volume = clamped_vol;
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(clamped_max as f32)
                .step(1.0)
                .default_value(clamped_vol as f32)
        });
        let sub = cx.subscribe(&slider, |this, _, event: &SliderEvent, cx| {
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
        });
        self.volume_slider = slider;
        self._volume_slider_sub = sub;
    }

    fn open_stream_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_menu = None;
        self.stream_modal_open = true;
        self.url_input.update(cx, |inp, cx| {
            inp.focus(window, cx);
        });
        cx.notify();
    }

    fn close_stream_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stream_modal_open = false;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn popover_anim(&self) -> (f32, Pixels) {
        if self.reduce_motion {
            return (1.0, px(0.));
        }
        let t = (self.menu_opened_at.elapsed().as_secs_f32() / 0.15).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        (eased, px((1.0 - eased) * 6.0))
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
        let palette = self.palette();
        div()
            .id(id)
            .size(px(34.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .when(active, |s| s.bg(palette.accent_bg))
            .hover(|s| s.bg(palette.raised))
            .active(|s| s.bg(palette.track))
            .tooltip(move |window, cx| Tooltip::new(tooltip_text).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(Icon::new(icon).size(px(18.)).text_color(if active {
                palette.accent
            } else {
                palette.body_text
            }))
    }

    fn render_popover_menu(
        &mut self,
        menu: ActiveMenu,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette();
        let (opacity, slide_y) = self.popover_anim();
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
        let sub_scale = self.store.settings().sub_scale;
        let sub_pos = self.store.settings().sub_pos;
        let aspect_override = self.aspect_override.clone();
        let zoom = self.zoom;
        let rotation = self.rotation;
        let loop_label = match (self.loop_a, self.loop_b) {
            (None, _) => "Set A–B loop".to_string(),
            (Some(a), None) => format!("Loop B (A: {})", format_time(a)),
            (Some(_), Some(_)) => "Clear A–B loop".to_string(),
        };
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
            .as_deref()
            .map(|s| clean_media_title(s, self.is_stream))
            .unwrap_or_else(|| "—".to_string());
        let app_ver = format!("v{}", env!("CARGO_PKG_VERSION"));
        let cache_preset_name = cache_preset_label(self.store.settings().cache_preset);

        let (title, width) = match menu {
            ActiveMenu::Speed => ("Playback speed", px(252.)),
            ActiveMenu::Audio => ("Audio", px(280.)),
            ActiveMenu::Subtitles => ("Subtitles", px(296.)),
            ActiveMenu::More => ("Menu", px(236.)),
            ActiveMenu::Video => ("Video adjustments", px(280.)),
            ActiveMenu::Info => ("Media & cache info", px(304.)),
            ActiveMenu::Shortcuts => ("Keyboard shortcuts", px(288.)),
        };

        v_flex()
            .id("active-popover")
            .w(width)
            .max_h(px(420.))
            .mt(slide_y)
            .opacity(opacity)
            .rounded(px(10.))
            .bg(palette.popover.opacity(0.97))
            .border_1()
            .border_color(palette.border_bright)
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
                                        palette.accent_bg
                                    } else {
                                        palette.raised
                                    })
                                    .text_color(if selected {
                                        palette.accent
                                    } else {
                                        palette.body_text
                                    })
                                    .hover(|s| s.bg(palette.track))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_speed_value(preset, false, cx);
                                    }))
                                    .child(format_speed(preset))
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
                                        .text_size(px(12.))
                                        .bg(if (speed - 1.0).abs() < 0.01 {
                                            palette.window_deep
                                        } else {
                                            palette.accent_bg
                                        })
                                        .text_color(if (speed - 1.0).abs() < 0.01 {
                                            palette.secondary_text
                                        } else {
                                            palette.accent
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
                            v_flex()
                                .pt_2()
                                .gap_1p5()
                                .border_t_1()
                                .border_color(palette.panel_border)
                                .child(section_label("Subtitle size", palette))
                                .child(h_flex().gap_1().children(
                                    SUB_SCALE_PRESETS.into_iter().map(|scale| {
                                        let active = (sub_scale - scale).abs() < 0.05;
                                        choice_chip(
                                            ElementId::Name(SharedString::from(format!(
                                                "pop-sub-scale-{scale}"
                                            ))),
                                            format!("{}%", (scale * 100.0).round() as i32),
                                            active,
                                            palette,
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_sub_scale(scale);
                                                }
                                                this.update_settings(|s| s.sub_scale = scale, cx);
                                            }),
                                        )
                                    }),
                                ))
                                .child(h_flex().gap_1().children(SUB_POS_PRESETS.into_iter().map(
                                    |(pos, lbl)| {
                                        let active = sub_pos == pos;
                                        choice_chip(
                                            ElementId::Name(SharedString::from(format!(
                                                "pop-sub-pos-{pos}"
                                            ))),
                                            lbl.to_string(),
                                            active,
                                            palette,
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_sub_pos(pos);
                                                }
                                                this.update_settings(|s| s.sub_pos = pos, cx);
                                            }),
                                        )
                                    },
                                ))),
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
                                    "menu-video",
                                    LucideIcon::SlidersHorizontal,
                                    "Video adjustments",
                                    "V",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = Some(ActiveMenu::Video);
                                        this.menu_opened_at = Instant::now();
                                        cx.notify();
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-loop",
                                    LucideIcon::Repeat,
                                    loop_label,
                                    "L",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = None;
                                        this.cycle_ab_loop(cx);
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-screenshot",
                                    LucideIcon::Camera,
                                    "Screenshot",
                                    "Ctrl+Shift+S",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = None;
                                        this.capture_screenshot(cx);
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-info",
                                    LucideIcon::Info,
                                    "Media & cache info",
                                    "I",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = Some(ActiveMenu::Info);
                                        this.menu_opened_at = Instant::now();
                                        if let Some(player) = &this.player {
                                            let _ = player.refresh_tracks();
                                        }
                                        cx.notify();
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-shortcuts",
                                    LucideIcon::Keyboard,
                                    "Keyboard shortcuts",
                                    "?",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.active_menu = Some(ActiveMenu::Shortcuts);
                                        this.menu_opened_at = Instant::now();
                                        cx.notify();
                                    }),
                                ))
                                .child(div().my_1().h(px(1.)).bg(palette.panel_border))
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
                                    "menu-open-stream",
                                    LucideIcon::Globe,
                                    "Open network stream…",
                                    "Ctrl+L",
                                    palette,
                                    cx.listener(|this, _, window, cx| {
                                        this.open_stream_modal(window, cx);
                                    }),
                                ))
                                .child(menu_row(
                                    "menu-settings",
                                    LucideIcon::Settings,
                                    "Settings",
                                    "Ctrl+,",
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.open_settings(SettingsTab::General, cx);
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
                    .when(menu == ActiveMenu::Video, |el| {
                        let zoom_pct = (2.0_f64.powf(zoom) * 100.0).round() as i32;
                        el.child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label("Aspect ratio", palette))
                                .child(h_flex().flex_wrap().gap_1().children(
                                    ASPECT_PRESETS.into_iter().map(|(label, val)| {
                                        let active = aspect_override.as_deref() == val;
                                        choice_chip(
                                            ElementId::Name(SharedString::from(format!(
                                                "aspect-{label}"
                                            ))),
                                            label.to_string(),
                                            active,
                                            palette,
                                            cx.listener(move |this, _, _, cx| {
                                                this.aspect_override = val.map(str::to_string);
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_aspect_ratio(val);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                    }),
                                )),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label("Zoom", palette))
                                .child(
                                    h_flex()
                                        .gap_1p5()
                                        .items_center()
                                        .child(choice_chip(
                                            ElementId::Name("zoom-out".into()),
                                            "-".to_string(),
                                            false,
                                            palette,
                                            cx.listener(|this, _, _, cx| {
                                                let next = (this.zoom - 0.1).clamp(-1.0, 1.5);
                                                this.zoom = next;
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_zoom(next);
                                                }
                                                cx.notify();
                                            }),
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .flex()
                                                .justify_center()
                                                .text_size(px(12.))
                                                .text_color(palette.text)
                                                .child(format!("{zoom_pct}%")),
                                        )
                                        .child(choice_chip(
                                            ElementId::Name("zoom-in".into()),
                                            "+".to_string(),
                                            false,
                                            palette,
                                            cx.listener(|this, _, _, cx| {
                                                let next = (this.zoom + 0.1).clamp(-1.0, 1.5);
                                                this.zoom = next;
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_zoom(next);
                                                }
                                                cx.notify();
                                            }),
                                        )),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(section_label("Rotation", palette))
                                .child(h_flex().gap_1().children(
                                    [0_i32, 90, 180, 270].into_iter().map(|deg| {
                                        choice_chip(
                                            ElementId::Name(SharedString::from(format!(
                                                "rot-{deg}"
                                            ))),
                                            format!("{deg}°"),
                                            rotation == deg,
                                            palette,
                                            cx.listener(move |this, _, _, cx| {
                                                this.rotation = deg;
                                                if let Some(player) = &this.player {
                                                    let _ = player.set_rotation(deg);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                    }),
                                )),
                        )
                        .child(
                            Button::new("video-reset-btn")
                                .small()
                                .label("Reset adjustments")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.aspect_override = None;
                                    this.zoom = 0.0;
                                    this.rotation = 0;
                                    if let Some(player) = &this.player {
                                        let _ = player.set_aspect_ratio(None);
                                        let _ = player.set_zoom(0.0);
                                        let _ = player.set_rotation(0);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(menu == ActiveMenu::Info, |el| {
                        let state_label = if self.retry_at.is_some() {
                            format!(
                                "Retrying ({}/{})",
                                self.retry_attempt,
                                self.store.settings().max_stream_retries
                            )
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
                                .child(info_row(
                                    "Cache preset",
                                    cache_preset_name.to_string(),
                                    palette,
                                ))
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
                                                .truncate()
                                                .child(source_display),
                                        ),
                                ),
                        )
                    })
                    .when(menu == ActiveMenu::Shortcuts, |el| {
                        el.child(shortcuts_list(palette, ""))
                    }),
            )
    }

    fn render_update_pill(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = self.palette();
        match &self.update_state {
            UpdateState::Available { version } => {
                let label = format!("Update v{version}");
                Some(
                    h_flex()
                        .id("update-available")
                        .h(px(22.))
                        .px_2()
                        .gap_1p5()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(6.))
                        .bg(palette.accent_bg)
                        .border_1()
                        .border_color(palette.accent.opacity(0.6))
                        .text_size(px(12.))
                        .text_color(palette.text)
                        .hover(|s| s.bg(palette.accent.opacity(0.28)))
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
                                .text_color(palette.accent),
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
                    .flex_shrink_0()
                    .items_center()
                    .rounded(px(6.))
                    .bg(palette.raised)
                    .text_size(px(12.))
                    .text_color(palette.secondary_text)
                    .child(
                        Icon::new(LucideIcon::LoaderCircle)
                            .size(px(12.))
                            .text_color(palette.accent),
                    )
                    .child(format!("Downloading v{version} ({progress}%)")),
            ),
            UpdateState::ReadyToRestart { version } => Some(
                h_flex()
                    .id("update-restart")
                    .h(px(22.))
                    .px_2()
                    .gap_1p5()
                    .flex_shrink_0()
                    .items_center()
                    .rounded(px(6.))
                    .bg(palette.accent)
                    .text_size(px(12.))
                    .text_color(palette.accent_fg)
                    .child(format!("Restarting for v{version}…")),
            ),
            _ => None,
        }
    }

    fn render_stream_modal(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        div()
            .id("stream-modal-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(palette.video_surround.opacity(0.68))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_stream_modal(window, cx);
                }),
            )
            .child(
                v_flex()
                    .id("stream-modal-dialog")
                    .w_full()
                    .max_w(px(560.))
                    .mx_6()
                    .rounded(px(12.))
                    .bg(palette.popover)
                    .border_1()
                    .border_color(palette.border_bright)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .px_5()
                            .py_3p5()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(palette.panel_border)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Icon::new(LucideIcon::Globe)
                                            .size(px(15.))
                                            .text_color(palette.accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child("Open Network Stream"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("close-stream-modal")
                                    .size(px(26.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.raised))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_stream_modal(window, cx);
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
                            .p_5()
                            .gap_3()
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(palette.text)
                                            .child("Network URL"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.secondary_text)
                                            .child("Paste an HTTP(S), HLS (.m3u8), RTSP, or local file path and press Enter."),
                                    ),
                            )
                            .child(
                                div()
                                    .p_2()
                                    .rounded(px(8.))
                                    .bg(palette.window_deep)
                                    .border_1()
                                    .border_color(palette.panel_border)
                                    .child(Input::new(&self.url_input)),
                            )
                            .child(
                                h_flex().gap_2().items_center().child(
                                    Button::new("modal-paste-play")
                                        .small()
                                        .label("Paste & play")
                                        .icon(
                                            Icon::new(LucideIcon::ClipboardPaste)
                                                .size(px(13.))
                                                .text_color(palette.text),
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.paste_and_play(cx);
                                        })),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px_5()
                            .py_3p5()
                            .items_center()
                            .justify_between()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .child(
                                Button::new("cancel-stream-modal")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_stream_modal(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("play-stream-modal")
                                    .small()
                                    .primary()
                                    .label("Play stream")
                                    .icon(
                                        Icon::new(LucideIcon::Play)
                                            .size(px(13.))
                                            .text_color(palette.accent_fg),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let value =
                                            this.url_input.read(cx).value().trim().to_string();
                                        if !value.is_empty() {
                                            this.open_source(value, cx);
                                        }
                                    })),
                            ),
                    ),
            )
    }

    fn render_start_screen(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let section = self.home_section;
        let view_mode = self.store.settings().recent_view_mode;
        let all_recent = self.store.recent().to_vec();
        let query = self.recent_query.to_ascii_lowercase();

        let continue_items: Vec<RecentItem> = if section == HomeSection::Home && query.is_empty() {
            all_recent
                .iter()
                .filter(|item| {
                    let near_end =
                        item.duration_secs > 10.0 && item.position_secs >= item.duration_secs - 5.0;
                    item.position_secs > 5.0 && !near_end
                })
                .take(4)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        let filtered_recent: Vec<RecentItem> = all_recent
            .into_iter()
            .filter(|r| match section {
                HomeSection::Home => true,
                HomeSection::Files => !r.is_stream,
                HomeSection::Streams => r.is_stream,
            })
            .filter(|r| {
                if query.is_empty() {
                    true
                } else {
                    r.title.to_ascii_lowercase().contains(&query)
                        || r.source.to_ascii_lowercase().contains(&query)
                }
            })
            .collect();

        let section_title = match section {
            HomeSection::Home => "Home",
            HomeSection::Files => "Local Files",
            HomeSection::Streams => "Network Streams",
        };
        let item_count = filtered_recent.len();
        let version = env!("CARGO_PKG_VERSION");
        let now = now_unix_secs();
        let update_hint = match &self.update_state {
            UpdateState::Available { version: next } => format!(" · Update v{next}"),
            _ => String::new(),
        };

        h_flex()
            .size_full()
            .bg(palette.window_bg)
            // Figma-style left navigation rail
            .child(
                v_flex()
                    .w(px(208.))
                    .h_full()
                    .flex_shrink_0()
                    .bg(palette.sidebar_bg)
                    .border_r_1()
                    .border_color(palette.panel_border)
                    .p_3()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                h_flex()
                                    .px_2p5()
                                    .py_2()
                                    .mb_1()
                                    .gap_2p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(px(26.))
                                            .rounded(px(7.))
                                            .bg(palette.accent_bg)
                                            .border_1()
                                            .border_color(palette.accent.opacity(0.45))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(LucideIcon::Film)
                                                    .size(px(14.))
                                                    .text_color(palette.accent),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.text)
                                            .child("v-player"),
                                    ),
                            )
                            .child(sidebar_nav_item(
                                "nav-home",
                                LucideIcon::House,
                                "Home",
                                section == HomeSection::Home,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.home_section = HomeSection::Home;
                                    cx.notify();
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "nav-files",
                                LucideIcon::Folder,
                                "Files",
                                section == HomeSection::Files,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.home_section = HomeSection::Files;
                                    cx.notify();
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "nav-streams",
                                LucideIcon::Globe,
                                "Network",
                                section == HomeSection::Streams,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.home_section = HomeSection::Streams;
                                    cx.notify();
                                }),
                            ))
                            .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                            .child(sidebar_nav_item(
                                "nav-open-file",
                                LucideIcon::FolderPlus,
                                "Open file…",
                                false,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.prompt_open_file(cx);
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "nav-open-stream",
                                LucideIcon::Link,
                                "Open stream…",
                                false,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.open_stream_modal(window, cx);
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "nav-paste-play",
                                LucideIcon::ClipboardPaste,
                                "Paste & play",
                                false,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.paste_and_play(cx);
                                }),
                            )),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .pt_2()
                            .border_t_1()
                            .border_color(palette.panel_border)
                            .when(self.current_source.is_some(), |col| {
                                col.child(sidebar_nav_item(
                                    "resume-current",
                                    LucideIcon::Play,
                                    "Back to playback",
                                    false,
                                    palette,
                                    cx.listener(|this, _, _, cx| {
                                        this.screen = AppScreen::Player;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .child(sidebar_nav_item(
                                "nav-settings",
                                LucideIcon::Settings,
                                "Settings",
                                false,
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.open_settings(SettingsTab::General, cx);
                                }),
                            ))
                            .child(
                                div()
                                    .id("footer-version-link")
                                    .px_2p5()
                                    .pt_1p5()
                                    .cursor_pointer()
                                    .text_size(px(11.))
                                    .text_color(palette.tertiary_text)
                                    .hover(|s| s.text_color(palette.secondary_text))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_settings(SettingsTab::About, cx);
                                    }))
                                    .child(format!("v{version}{update_hint}")),
                            ),
                    ),
            )
            // Main content area
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    // Top action bar matching Figma's Home / Folder header
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(52.))
                            .flex_shrink_0()
                            .px_6()
                            .gap_3()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(palette.panel_border)
                            .child(
                                h_flex()
                                    .gap_2p5()
                                    .items_center()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(palette.text)
                                            .child(section_title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(palette.tertiary_text)
                                            .child(format!(
                                                "{item_count} {}",
                                                if item_count == 1 { "item" } else { "items" }
                                            )),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .w(px(210.))
                                            .child(Input::new(&self.recent_search_input)),
                                    )
                                    .child(
                                        h_flex()
                                            .p_0p5()
                                            .rounded(px(6.))
                                            .bg(palette.window_deep)
                                            .border_1()
                                            .border_color(palette.panel_border)
                                            .child(
                                                div()
                                                    .id("view-mode-grid")
                                                    .size(px(26.))
                                                    .rounded(px(4.))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .bg(if view_mode == RecentViewMode::Grid {
                                                        palette.raised
                                                    } else {
                                                        gpui_kit::transparent_black()
                                                    })
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("Grid view").build(window, cx)
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.update_settings(
                                                            |s| {
                                                                s.recent_view_mode =
                                                                    RecentViewMode::Grid
                                                            },
                                                            cx,
                                                        );
                                                    }))
                                                    .child(
                                                        Icon::new(LucideIcon::LayoutGrid)
                                                            .size(px(14.))
                                                            .text_color(
                                                                if view_mode == RecentViewMode::Grid
                                                                {
                                                                    palette.accent
                                                                } else {
                                                                    palette.secondary_text
                                                                },
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("view-mode-list")
                                                    .size(px(26.))
                                                    .rounded(px(4.))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .bg(if view_mode == RecentViewMode::List {
                                                        palette.raised
                                                    } else {
                                                        gpui_kit::transparent_black()
                                                    })
                                                    .tooltip(|window, cx| {
                                                        Tooltip::new("List view").build(window, cx)
                                                    })
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.update_settings(
                                                            |s| {
                                                                s.recent_view_mode =
                                                                    RecentViewMode::List
                                                            },
                                                            cx,
                                                        );
                                                    }))
                                                    .child(
                                                        Icon::new(LucideIcon::List)
                                                            .size(px(14.))
                                                            .text_color(
                                                                if view_mode == RecentViewMode::List
                                                                {
                                                                    palette.accent
                                                                } else {
                                                                    palette.secondary_text
                                                                },
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        Button::new("open-file-start")
                                            .small()
                                            .primary()
                                            .label("Open file")
                                            .icon(
                                                Icon::new(LucideIcon::Plus)
                                                    .size(px(14.))
                                                    .text_color(palette.accent_fg),
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.prompt_open_file(cx);
                                            })),
                                    ),
                            ),
                    )
                    // Scrollable body
                    .child(
                        v_flex()
                            .id("home-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .px_6()
                            .py_5()
                            .gap_6()
                            // Continue watching shelf
                            .when(!continue_items.is_empty(), |col| {
                                col.child(
                                    v_flex()
                                        .gap_3()
                                        .child(
                                            div()
                                                .text_size(px(15.))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(palette.text)
                                                .child("Continue Watching"),
                                        )
                                        .child(h_flex().w_full().gap_3().flex_wrap().children(
                                            continue_items.into_iter().map(|item| {
                                                let id = ElementId::Name(SharedString::from(
                                                    format!("continue-{}", item.source),
                                                ));
                                                let source_open = item.source.clone();
                                                let ratio = if item.duration_secs > 0.0 {
                                                    (item.position_secs / item.duration_secs)
                                                        .clamp(0.0, 1.0)
                                                        as f32
                                                } else {
                                                    0.0
                                                };
                                                let meta = if item.duration_secs > item.position_secs
                                                {
                                                    format!(
                                                        "{} left",
                                                        format_time(
                                                            item.duration_secs - item.position_secs
                                                        )
                                                    )
                                                } else {
                                                    format!("At {}", format_time(item.position_secs))
                                                };
                                                v_flex()
                                                    .id(id)
                                                    .w(px(220.))
                                                    .gap_2()
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.open_source(source_open.clone(), cx);
                                                    }))
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .h(px(118.))
                                                            .rounded(px(10.))
                                                            .overflow_hidden()
                                                            .relative()
                                                            .bg(palette.window_deep)
                                                            .border_1()
                                                            .border_color(palette.panel_border)
                                                            .hover(|s| {
                                                                s.border_color(
                                                                    palette.border_bright,
                                                                )
                                                            })
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                Icon::new(if item.is_stream {
                                                                    LucideIcon::Globe
                                                                } else {
                                                                    LucideIcon::Play
                                                                })
                                                                .size(px(24.))
                                                                .text_color(if item.is_stream {
                                                                    palette.downloaded.opacity(0.8)
                                                                } else {
                                                                    palette.tertiary_text
                                                                }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .absolute()
                                                                    .top_2()
                                                                    .right_2()
                                                                    .px_1p5()
                                                                    .py_0p5()
                                                                    .rounded(px(4.))
                                                                    .bg(palette
                                                                        .video_surround
                                                                        .opacity(0.78))
                                                                    .text_size(px(10.))
                                                                    .text_color(
                                                                        palette.secondary_text,
                                                                    )
                                                                    .child(meta),
                                                            )
                                                            .child(
                                                                div()
                                                                    .absolute()
                                                                    .left_0()
                                                                    .right_0()
                                                                    .bottom_0()
                                                                    .h(px(3.))
                                                                    .bg(palette.track)
                                                                    .child(
                                                                        div()
                                                                            .h_full()
                                                                            .w(relative(ratio))
                                                                            .bg(palette.accent),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .text_color(palette.body_text)
                                                            .truncate()
                                                            .child(item.title),
                                                    )
                                            }),
                                        )),
                                )
                            })
                            // Recent section
                            .child(
                                v_flex()
                                    .gap_3()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(15.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(palette.text)
                                                    .child(match section {
                                                        HomeSection::Home => "Recent",
                                                        HomeSection::Files => "Recent Files",
                                                        HomeSection::Streams => "Recent Streams",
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
                                                            s.bg(palette.raised)
                                                                .text_color(palette.text)
                                                        })
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.store.clear_recent();
                                                            cx.notify();
                                                        }))
                                                        .child("Clear unpinned"),
                                                )
                                            }),
                                    )
                                    .when(filtered_recent.is_empty(), |col| {
                                        col.child(
                                            v_flex()
                                                .w_full()
                                                .px_6()
                                                .py_10()
                                                .gap_3()
                                                .items_center()
                                                .rounded(px(10.))
                                                .bg(palette.panel.opacity(0.6))
                                                .border_1()
                                                .border_color(palette.panel_border)
                                                .child(
                                                    Icon::new(LucideIcon::Film)
                                                        .size(px(26.))
                                                        .text_color(palette.tertiary_text),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(13.))
                                                        .text_color(palette.secondary_text)
                                                        .child(if query.is_empty() {
                                                            "Drop a video file anywhere, or open a file or stream URL to begin."
                                                        } else {
                                                            "No items match your search."
                                                        }),
                                                )
                                                .when(query.is_empty(), |empty| {
                                                    empty.child(
                                                        h_flex()
                                                            .gap_2()
                                                            .child(
                                                                Button::new("empty-open-stream")
                                                                    .small()
                                                                    .label("Open stream…")
                                                                    .on_click(cx.listener(
                                                                        |this, _, window, cx| {
                                                                            this.open_stream_modal(
                                                                                window, cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            )
                                                            .child(
                                                                Button::new("empty-open-file")
                                                                    .small()
                                                                    .primary()
                                                                    .label("Open file…")
                                                                    .on_click(cx.listener(
                                                                        |this, _, _, cx| {
                                                                            this.prompt_open_file(
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            ),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(
                                        !filtered_recent.is_empty()
                                            && view_mode == RecentViewMode::Grid,
                                        |col| {
                                            col.child(h_flex().w_full().gap_3().flex_wrap().children(
                                                filtered_recent.iter().cloned().map(|item| {
                                                    let id = ElementId::Name(SharedString::from(
                                                        format!("grid-{}", item.source),
                                                    ));
                                                    let pin_id = ElementId::Name(SharedString::from(
                                                        format!("grid-pin-{}", item.source),
                                                    ));
                                                    let rm_id = ElementId::Name(SharedString::from(
                                                        format!("grid-rm-{}", item.source),
                                                    ));
                                                    let source_open = item.source.clone();
                                                    let source_pin = item.source.clone();
                                                    let source_rm = item.source.clone();
                                                    let missing_local = !item.is_stream
                                                        && !std::path::Path::new(&item.source)
                                                            .exists();
                                                    let ratio = if item.duration_secs > 0.0 {
                                                        (item.position_secs / item.duration_secs)
                                                            .clamp(0.0, 1.0)
                                                            as f32
                                                    } else {
                                                        0.0
                                                    };
                                                    let age = format_relative_time(
                                                        now,
                                                        item.last_played_unix,
                                                    );
                                                    let badge = if missing_local {
                                                        Some(("Missing", palette.warning))
                                                    } else if item.is_stream {
                                                        Some(("Stream", palette.downloaded))
                                                    } else {
                                                        None
                                                    };

                                                    v_flex()
                                                        .id(id)
                                                        .w(px(212.))
                                                        .gap_1p5()
                                                        .cursor_pointer()
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.open_source(
                                                                    source_open.clone(),
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(
                                                            div()
                                                                .w_full()
                                                                .h(px(116.))
                                                                .rounded(px(9.))
                                                                .overflow_hidden()
                                                                .relative()
                                                                .bg(palette.window_deep)
                                                                .border_1()
                                                                .border_color(palette.panel_border)
                                                                .hover(|s| {
                                                                    s.border_color(
                                                                        palette.border_bright,
                                                                    )
                                                                })
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .child(
                                                                    Icon::new(if item.is_stream {
                                                                        LucideIcon::Globe
                                                                    } else {
                                                                        LucideIcon::Film
                                                                    })
                                                                    .size(px(22.))
                                                                    .text_color(if missing_local {
                                                                        palette.warning
                                                                    } else if item.is_stream {
                                                                        palette
                                                                            .downloaded
                                                                            .opacity(0.8)
                                                                    } else {
                                                                        palette.tertiary_text
                                                                    }),
                                                                )
                                                                .when_some(badge, |tile, (b, c)| {
                                                                    tile.child(
                                                                        div()
                                                                            .absolute()
                                                                            .top_2()
                                                                            .left_2()
                                                                            .px_1p5()
                                                                            .py_0p5()
                                                                            .rounded(px(4.))
                                                                            .bg(palette
                                                                                .video_surround
                                                                                .opacity(0.8))
                                                                            .text_size(px(10.))
                                                                            .text_color(c)
                                                                            .child(b),
                                                                    )
                                                                })
                                                                .child(
                                                                    h_flex()
                                                                        .absolute()
                                                                        .top_1p5()
                                                                        .right_1p5()
                                                                        .gap_1()
                                                                        .child(
                                                                            div()
                                                                                .id(pin_id)
                                                                                .size(px(22.))
                                                                                .rounded(px(4.))
                                                                                .bg(palette
                                                                                    .video_surround
                                                                                    .opacity(0.72))
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .hover(|s| {
                                                                                    s.bg(palette
                                                                                        .raised)
                                                                                })
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this,
                                                                                              _,
                                                                                              _,
                                                                                              cx| {
                                                                                            cx.stop_propagation();
                                                                                            this.store.toggle_pin_recent(&source_pin);
                                                                                            cx.notify();
                                                                                        },
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    Icon::new(
                                                                                        LucideIcon::Pin,
                                                                                    )
                                                                                    .size(px(11.))
                                                                                    .text_color(
                                                                                        if item
                                                                                            .pinned
                                                                                        {
                                                                                            palette
                                                                                                .accent
                                                                                        } else {
                                                                                            palette
                                                                                                .tertiary_text
                                                                                        },
                                                                                    ),
                                                                                ),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .id(rm_id)
                                                                                .size(px(22.))
                                                                                .rounded(px(4.))
                                                                                .bg(palette
                                                                                    .video_surround
                                                                                    .opacity(0.72))
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .hover(|s| {
                                                                                    s.bg(palette
                                                                                        .raised)
                                                                                })
                                                                                .on_click(
                                                                                    cx.listener(
                                                                                        move |this,
                                                                                              _,
                                                                                              _,
                                                                                              cx| {
                                                                                            cx.stop_propagation();
                                                                                            this.store.remove_recent(&source_rm);
                                                                                            cx.notify();
                                                                                        },
                                                                                    ),
                                                                                )
                                                                                .child(
                                                                                    Icon::new(
                                                                                        LucideIcon::X,
                                                                                    )
                                                                                    .size(px(11.))
                                                                                    .text_color(
                                                                                        palette
                                                                                            .secondary_text,
                                                                                    ),
                                                                                ),
                                                                        ),
                                                                )
                                                                .when(ratio > 0.01, |tile| {
                                                                    tile.child(
                                                                        div()
                                                                            .absolute()
                                                                            .left_0()
                                                                            .right_0()
                                                                            .bottom_0()
                                                                            .h(px(3.))
                                                                            .bg(palette.track)
                                                                            .child(
                                                                                div()
                                                                                    .h_full()
                                                                                    .w(relative(
                                                                                        ratio,
                                                                                    ))
                                                                                    .bg(palette
                                                                                        .accent),
                                                                            ),
                                                                    )
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(13.))
                                                                .text_color(if missing_local {
                                                                    palette.secondary_text
                                                                } else {
                                                                    palette.body_text
                                                                })
                                                                .truncate()
                                                                .child(item.title),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(palette.tertiary_text)
                                                                .truncate()
                                                                .child(if item.duration_secs > 0.0 {
                                                                    format!(
                                                                        "{} / {}",
                                                                        format_time(
                                                                            item.position_secs
                                                                        ),
                                                                        format_time(
                                                                            item.duration_secs
                                                                        )
                                                                    )
                                                                } else {
                                                                    age
                                                                }),
                                                        )
                                                }),
                                            ))
                                        },
                                    )
                                    .when(
                                        !filtered_recent.is_empty()
                                            && view_mode == RecentViewMode::List,
                                        |col| {
                                            col.children(filtered_recent.into_iter().map(|item| {
                                                let id = ElementId::Name(SharedString::from(
                                                    format!("recent-{}", item.source),
                                                ));
                                                let pin_id = ElementId::Name(SharedString::from(
                                                    format!("recent-pin-{}", item.source),
                                                ));
                                                let rm_id = ElementId::Name(SharedString::from(
                                                    format!("recent-rm-{}", item.source),
                                                ));
                                                let source_open = item.source.clone();
                                                let source_pin = item.source.clone();
                                                let source_remove = item.source.clone();
                                                let missing_local = !item.is_stream
                                                    && !std::path::Path::new(&item.source).exists();
                                                let subtitle =
                                                    recent_subtitle(&item.source, item.is_stream);
                                                let progress_ratio = if item.duration_secs > 0.0 {
                                                    (item.position_secs / item.duration_secs)
                                                        .clamp(0.0, 1.0)
                                                        as f32
                                                } else {
                                                    0.0
                                                };
                                                let time_label = if missing_local {
                                                    "Missing".to_string()
                                                } else if item.duration_secs > 0.0 {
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
                                                let age_label = format_relative_time(
                                                    now,
                                                    item.last_played_unix,
                                                );
                                                let icon = if item.is_stream {
                                                    LucideIcon::Globe
                                                } else {
                                                    LucideIcon::Film
                                                };

                                                h_flex()
                                                    .id(id)
                                                    .w_full()
                                                    .px_3()
                                                    .py_2()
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
                                                            .bg(palette.window_deep)
                                                            .child(
                                                                Icon::new(icon)
                                                                    .size(px(15.))
                                                                    .text_color(
                                                                        if missing_local {
                                                                            palette.warning
                                                                        } else if item.is_stream {
                                                                            palette.downloaded
                                                                        } else {
                                                                            palette.secondary_text
                                                                        },
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        v_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .text_color(if missing_local {
                                                                        palette.secondary_text
                                                                    } else {
                                                                        palette.text
                                                                    })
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
                                                                            .text_color(
                                                                                palette
                                                                                    .tertiary_text,
                                                                            )
                                                                            .truncate()
                                                                            .child(subtitle),
                                                                    )
                                                                    .when(
                                                                        !age_label.is_empty(),
                                                                        |r| {
                                                                            r.child(
                                                                                div()
                                                                                    .text_size(px(
                                                                                        11.,
                                                                                    ))
                                                                                    .text_color(
                                                                                        palette
                                                                                            .tertiary_text,
                                                                                    )
                                                                                    .flex_shrink_0()
                                                                                    .child(format!(
                                                                                        "· {age_label}"
                                                                                    )),
                                                                            )
                                                                        },
                                                                    ),
                                                            )
                                                            .when(progress_ratio > 0.01, |c| {
                                                                c.child(
                                                                    div()
                                                                        .w_full()
                                                                        .h(px(3.))
                                                                        .rounded_full()
                                                                        .bg(palette.track)
                                                                        .child(
                                                                            div()
                                                                                .h_full()
                                                                                .w(relative(
                                                                                    progress_ratio,
                                                                                ))
                                                                                .rounded_full()
                                                                                .bg(palette.accent),
                                                                        ),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .gap_1p5()
                                                            .items_center()
                                                            .flex_shrink_0()
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.))
                                                                    .text_color(if missing_local {
                                                                        palette.warning
                                                                    } else {
                                                                        palette.secondary_text
                                                                    })
                                                                    .mr_1()
                                                                    .child(time_label),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(pin_id)
                                                                    .size(px(24.))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .rounded(px(5.))
                                                                    .cursor_pointer()
                                                                    .hover(|s| {
                                                                        s.bg(palette.track)
                                                                    })
                                                                    .tooltip(|window, cx| {
                                                                        Tooltip::new("Pin / unpin")
                                                                            .build(window, cx)
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.store
                                                                                .toggle_pin_recent(
                                                                                    &source_pin,
                                                                                );
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(LucideIcon::Pin)
                                                                            .size(px(13.))
                                                                            .text_color(
                                                                                if item.pinned {
                                                                                    palette.accent
                                                                                } else {
                                                                                    palette
                                                                                        .tertiary_text
                                                                                },
                                                                            ),
                                                                    ),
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
                                                                    .hover(|s| {
                                                                        s.bg(palette.track)
                                                                    })
                                                                    .tooltip(|window, cx| {
                                                                        Tooltip::new(
                                                                            "Remove from recent",
                                                                        )
                                                                        .build(window, cx)
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.store
                                                                                .remove_recent(
                                                                                    &source_remove,
                                                                                );
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(LucideIcon::X)
                                                                            .size(px(13.))
                                                                            .text_color(
                                                                                palette
                                                                                    .secondary_text,
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                            }))
                                        },
                                    ),
                            )
                            // Quiet shortcut footer
                            .child(
                                h_flex()
                                    .pt_3()
                                    .border_t_1()
                                    .border_color(palette.panel_border)
                                    .gap_4()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .gap_4()
                                            .flex_wrap()
                                            .child(shortcut_hint("Space", "Play / Pause", palette))
                                            .child(shortcut_hint("← / →", "Seek", palette))
                                            .child(shortcut_hint("Ctrl+L", "Open stream", palette))
                                            .child(shortcut_hint("F", "Fullscreen", palette))
                                            .child(shortcut_hint("?", "Shortcuts", palette)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(palette.tertiary_text)
                                            .child(match self.backend {
                                                Some(SurfaceBackend::D3d11) => "libmpv · D3D11",
                                                Some(SurfaceBackend::Software) => "libmpv · SW",
                                                None => "libmpv missing",
                                            }),
                                    ),
                            ),
                    ),
            )
    }

    fn render_settings_page(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = self.palette();
        let settings = self.store.settings().clone();
        let tab = self.settings_tab;
        let query = self.settings_query.to_ascii_lowercase();
        let searching = !query.is_empty();
        let recent_count = self.store.recent().len();
        let pinned_count = self.store.recent().iter().filter(|r| r.pinned).count();
        let store_path = self.store.path().display().to_string();
        let version = env!("CARGO_PKG_VERSION");
        let confirm_clear = self.confirm_clear_history;
        let current_accent_rgb = parse_hex_rgb(&settings.accent_color).unwrap_or(0xD37918);
        let accent_error = self.accent_hex_error;

        let show_tab = |t: SettingsTab, keywords: &str| -> bool {
            if searching {
                keywords.contains(&query)
            } else {
                tab == t
            }
        };

        let show_general = show_tab(
            SettingsTab::General,
            "appearance theme accent color orange custom hex awake sleep screen auto hide controls updates history clear",
        );
        let show_playback = show_tab(
            SettingsTab::Playback,
            "resume position hardware decoding hwdec speed remember seek step volume boost limit scroll",
        );
        let show_subtitles = show_tab(
            SettingsTab::Subtitles,
            "subtitles auto load srt ass vtt size scale position",
        );
        let show_cache = show_tab(
            SettingsTab::Cache,
            "network cache buffer preset low latency balanced aggressive forward backward readahead pause timeout reconnect retry seek precision user agent referrer",
        );
        let show_shortcuts = !searching && tab == SettingsTab::Shortcuts;
        let show_about = show_tab(
            SettingsTab::About,
            "updates about version renderer engine libmpv check",
        );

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
        let page_title = if searching {
            format!("Search results for \"{}\"", self.settings_query)
        } else {
            match tab {
                SettingsTab::General => "Global Settings".to_string(),
                SettingsTab::Playback => "Playback Preferences".to_string(),
                SettingsTab::Subtitles => "Subtitle Defaults".to_string(),
                SettingsTab::Cache => "Network & Cache".to_string(),
                SettingsTab::Shortcuts => "Keyboard Shortcuts".to_string(),
                SettingsTab::About => "Updates & About".to_string(),
            }
        };
        let _ = window;

        h_flex()
            .size_full()
            .bg(palette.window_bg)
            // Figma-style grouped left settings sidebar
            .child(
                v_flex()
                    .w(px(226.))
                    .h_full()
                    .flex_shrink_0()
                    .bg(palette.sidebar_bg)
                    .border_r_1()
                    .border_color(palette.panel_border)
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .rounded(px(7.))
                            .bg(palette.window_deep)
                            .border_1()
                            .border_color(palette.panel_border)
                            .child(Input::new(&self.settings_search_input)),
                    )
                    .child(
                        v_flex()
                            .id("settings-nav-scroll")
                            .flex_1()
                            .overflow_y_scroll()
                            .gap_0p5()
                            .child(settings_group_label("App", palette))
                            .child(sidebar_nav_item(
                                "stab-general",
                                LucideIcon::SlidersHorizontal,
                                "General",
                                !searching && tab == SettingsTab::General,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::General;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    this.confirm_clear_history = false;
                                    cx.notify();
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "stab-shortcuts",
                                LucideIcon::Keyboard,
                                "Shortcuts",
                                !searching && tab == SettingsTab::Shortcuts,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::Shortcuts;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }),
                            ))
                            .child(div().h(px(10.)))
                            .child(settings_group_label("Media", palette))
                            .child(sidebar_nav_item(
                                "stab-playback",
                                LucideIcon::Play,
                                "Playback",
                                !searching && tab == SettingsTab::Playback,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::Playback;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "stab-subtitles",
                                LucideIcon::Captions,
                                "Subtitles",
                                !searching && tab == SettingsTab::Subtitles,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::Subtitles;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }),
                            ))
                            .child(div().h(px(10.)))
                            .child(settings_group_label("System", palette))
                            .child(sidebar_nav_item(
                                "stab-cache",
                                LucideIcon::Globe,
                                "Network & Cache",
                                !searching && tab == SettingsTab::Cache,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::Cache;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }),
                            ))
                            .child(sidebar_nav_item(
                                "stab-about",
                                LucideIcon::Info,
                                "About & Updates",
                                !searching && tab == SettingsTab::About,
                                palette,
                                cx.listener(|this, _, window, cx| {
                                    this.settings_tab = SettingsTab::About;
                                    this.settings_query.clear();
                                    this.settings_search_input.update(cx, |i, cx| {
                                        i.set_value("", window, cx);
                                    });
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            // Right pane
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(52.))
                            .flex_shrink_0()
                            .px_7()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(palette.panel_border)
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text)
                                    .child(page_title),
                            )
                            .child(
                                div()
                                    .id("settings-close-btn")
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(palette.raised))
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Close settings (Esc)").build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_settings(cx);
                                    }))
                                    .child(
                                        Icon::new(LucideIcon::X)
                                            .size(px(15.))
                                            .text_color(palette.secondary_text),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("settings-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_7()
                            .py_5()
                            .gap_6()
                            // General section
                            .when(show_general, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_2()
                                        .child(settings_section_title("Appearance", palette))
                                        .child(settings_row(
                                            "Accent color",
                                            "Choose a preset swatch or enter any custom #RRGGBB hex.",
                                            palette,
                                            v_flex()
                                                .items_end()
                                                .gap_2()
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .p_1()
                                                        .rounded(px(7.))
                                                        .bg(palette.window_deep)
                                                        .border_1()
                                                        .border_color(palette.panel_border)
                                                        .children(
                                                            ACCENT_SWATCHES.into_iter().map(
                                                                |(name, hex)| {
                                                                    let sw_rgb =
                                                                        parse_hex_rgb(hex)
                                                                            .unwrap_or(0xD37918);
                                                                    let selected =
                                                                        sw_rgb == current_accent_rgb;
                                                                    div()
                                                                        .id(ElementId::Name(
                                                                            SharedString::from(
                                                                                format!(
                                                                                    "swatch-{name}"
                                                                                ),
                                                                            ),
                                                                        ))
                                                                        .size(px(22.))
                                                                        .rounded(px(5.))
                                                                        .cursor_pointer()
                                                                        .p_0p5()
                                                                        .border_1()
                                                                        .border_color(if selected {
                                                                            palette.text
                                                                        } else {
                                                                            gpui_kit::transparent_black()
                                                                        })
                                                                        .tooltip(move |window, cx| {
                                                                            Tooltip::new(name)
                                                                                .build(window, cx)
                                                                        })
                                                                        .on_click(cx.listener(
                                                                            move |this,
                                                                                  _,
                                                                                  window,
                                                                                  cx| {
                                                                                this.set_accent_color(
                                                                                    hex, window, cx,
                                                                                );
                                                                            },
                                                                        ))
                                                                        .child(
                                                                            div()
                                                                                .size_full()
                                                                                .rounded(px(3.))
                                                                                .bg(gpui_kit::rgb(
                                                                                    sw_rgb,
                                                                                )),
                                                                        )
                                                                },
                                                            ),
                                                        ),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1p5()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .size(px(18.))
                                                                .rounded(px(4.))
                                                                .border_1()
                                                                .border_color(palette.border_bright)
                                                                .bg(palette.accent),
                                                        )
                                                        .child(
                                                            div()
                                                                .w(px(108.))
                                                                .child(Input::new(
                                                                    &self.accent_hex_input,
                                                                )),
                                                        )
                                                        .when(
                                                            current_accent_rgb != 0xD37918,
                                                            |row| {
                                                                row.child(
                                                                    Button::new("reset-accent-btn")
                                                                        .small()
                                                                        .label("Reset")
                                                                        .on_click(cx.listener(
                                                                            |this,
                                                                             _,
                                                                             window,
                                                                             cx| {
                                                                                this.set_accent_color(
                                                                                    DEFAULT_ACCENT_COLOR,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .when_some(accent_error, |col, msg| {
                                                    col.child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(palette.warning)
                                                            .child(msg),
                                                    )
                                                }),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Behavior & Updates", palette))
                                        .child(settings_row(
                                            "Keep screen awake",
                                            "Prevent Windows display and system sleep.",
                                            palette,
                                            h_flex().gap_1().children(
                                                [
                                                    (SleepMode::WhilePlaying, "While playing"),
                                                    (SleepMode::AlwaysOpen, "Always open"),
                                                    (SleepMode::Off, "Off"),
                                                ]
                                                .into_iter()
                                                .map(|(mode, label)| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("sleep-{label}"),
                                                        )),
                                                        label.to_string(),
                                                        settings.sleep_mode == mode,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| s.sleep_mode = mode,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Controls auto-hide",
                                            "Delay before hiding the playback bar when the pointer stops.",
                                            palette,
                                            h_flex().gap_1().children(
                                                AUTO_HIDE_PRESETS.into_iter().map(|secs| {
                                                    let label = if secs == 0 {
                                                        "Never".to_string()
                                                    } else {
                                                        format!("{secs}s")
                                                    };
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("autohide-{secs}"),
                                                        )),
                                                        label,
                                                        settings.controls_auto_hide_secs == secs,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| {
                                                                    s.controls_auto_hide_secs = secs
                                                                },
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Check for updates automatically",
                                            "Silently check GitHub Releases 2 seconds after launch.",
                                            palette,
                                            on_off_toggle(
                                                "opt-auto-updates",
                                                settings.auto_check_updates,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().auto_check_updates;
                                                    this.update_settings(
                                                        |s| s.auto_check_updates = next,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Privacy & History", palette))
                                        .child(settings_row(
                                            "Recent history",
                                            format!("{recent_count} item(s) ({pinned_count} pinned) · {store_path}"),
                                            palette,
                                            if confirm_clear {
                                                h_flex()
                                                    .gap_1p5()
                                                    .child(
                                                        Button::new("cancel-clear-history")
                                                            .small()
                                                            .label("Cancel")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.confirm_clear_history =
                                                                        false;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        Button::new("confirm-clear-history")
                                                            .small()
                                                            .danger()
                                                            .label("Clear all")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.store.clear_all_recent();
                                                                    this.confirm_clear_history =
                                                                        false;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                    )
                                                    .into_any_element()
                                            } else {
                                                Button::new("ask-clear-history")
                                                    .small()
                                                    .disabled(recent_count == 0)
                                                    .label("Clear all")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.confirm_clear_history = true;
                                                        cx.notify();
                                                    }))
                                                    .into_any_element()
                                            },
                                        )),
                                )
                            })
                            // Playback section
                            .when(show_playback, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_2()
                                        .child(settings_section_title("Startup & Decoding", palette))
                                        .child(settings_row(
                                            "Resume where you left off",
                                            "Continue videos and streams from the last saved position.",
                                            palette,
                                            on_off_toggle(
                                                "opt-remember-pos",
                                                settings.remember_position,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().remember_position;
                                                    this.update_settings(
                                                        |s| s.remember_position = next,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Hardware decoding",
                                            "Use safe GPU acceleration (auto-safe) with software fallback.",
                                            palette,
                                            on_off_toggle(
                                                "opt-hwdec",
                                                settings.hwdec_enabled,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next = !this.store.settings().hwdec_enabled;
                                                    if let Some(player) = &this.player {
                                                        let _ = player.set_hwdec(next);
                                                    }
                                                    this.update_settings(
                                                        |s| s.hwdec_enabled = next,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Speed & Seeking", palette))
                                        .child(settings_row(
                                            "Default playback speed",
                                            "Applied when opening a new file or stream.",
                                            palette,
                                            h_flex().gap_1().flex_wrap().children(
                                                DEFAULT_SPEED_PRESETS.into_iter().map(|preset| {
                                                    let active = (settings.default_speed - preset)
                                                        .abs()
                                                        < 0.01;
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("def-speed-{preset}"),
                                                        )),
                                                        format_speed(preset),
                                                        active,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| s.default_speed = preset,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Remember speed across files",
                                            "Keep your current playback speed when switching videos.",
                                            palette,
                                            on_off_toggle(
                                                "opt-remember-speed",
                                                settings.remember_speed,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().remember_speed;
                                                    this.update_settings(
                                                        |s| s.remember_speed = next,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Keyboard seek step",
                                            "Seconds jumped when pressing Left or Right arrow.",
                                            palette,
                                            h_flex().gap_1().children(
                                                SEEK_STEP_PRESETS.into_iter().map(|step| {
                                                    let active =
                                                        (settings.seek_step_secs - step).abs()
                                                            < 0.1;
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("seek-step-{step}"),
                                                        )),
                                                        format!("{}s", step.round() as i32),
                                                        active,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| s.seek_step_secs = step,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Audio", palette))
                                        .child(settings_row(
                                            "Volume boost limit",
                                            "Maximum volume allowed by the slider and shortcuts.",
                                            palette,
                                            h_flex().gap_1().children(
                                                [100.0_f64, 150.0, 200.0].into_iter().map(
                                                    |max_v| {
                                                        let active =
                                                            (settings.volume_max - max_v).abs()
                                                                < 1.0;
                                                        choice_chip(
                                                            ElementId::Name(SharedString::from(
                                                                format!("vol-max-{max_v}"),
                                                            )),
                                                            format!("{}%", max_v.round() as i32),
                                                            active,
                                                            palette,
                                                            cx.listener(move |this, _, _, cx| {
                                                                if let Some(player) = &this.player {
                                                                    let _ =
                                                                        player.set_volume_max(max_v);
                                                                }
                                                                this.rebuild_volume_slider(
                                                                    max_v, cx,
                                                                );
                                                                this.update_settings(
                                                                    |s| s.volume_max = max_v,
                                                                    cx,
                                                                );
                                                            }),
                                                        )
                                                    },
                                                ),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Volume key / scroll step",
                                            "Amount changed per Up/Down press or scroll tick.",
                                            palette,
                                            h_flex().gap_1().children(
                                                VOLUME_STEP_PRESETS.into_iter().map(|step| {
                                                    let active =
                                                        (settings.volume_step - step).abs() < 0.1;
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("vol-step-{step}"),
                                                        )),
                                                        format!("{}%", step.round() as i32),
                                                        active,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| s.volume_step = step,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        )),
                                )
                            })
                            // Subtitles section
                            .when(show_subtitles, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_2()
                                        .child(settings_section_title("Loading", palette))
                                        .child(settings_row(
                                            "Auto-load matching subtitles",
                                            "Automatically load .srt, .ass, or .vtt files beside local videos.",
                                            palette,
                                            on_off_toggle(
                                                "opt-auto-subs",
                                                settings.auto_load_subtitles,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().auto_load_subtitles;
                                                    if let Some(player) = &this.player {
                                                        let _ =
                                                            player.set_auto_load_subtitles(next);
                                                    }
                                                    this.update_settings(
                                                        |s| s.auto_load_subtitles = next,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Appearance", palette))
                                        .child(settings_row(
                                            "Subtitle size",
                                            "Scale factor for text subtitles.",
                                            palette,
                                            h_flex().gap_1().children(
                                                SUB_SCALE_PRESETS.into_iter().map(|scale| {
                                                    let active =
                                                        (settings.sub_scale - scale).abs() < 0.05;
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("set-sub-scale-{scale}"),
                                                        )),
                                                        format!(
                                                            "{}%",
                                                            (scale * 100.0).round() as i32
                                                        ),
                                                        active,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            if let Some(player) = &this.player {
                                                                let _ = player.set_sub_scale(scale);
                                                            }
                                                            this.update_settings(
                                                                |s| s.sub_scale = scale,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Subtitle position",
                                            "Vertical placement near the bottom edge.",
                                            palette,
                                            h_flex().gap_1().children(
                                                SUB_POS_PRESETS.into_iter().map(|(pos, label)| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("set-sub-pos-{pos}"),
                                                        )),
                                                        label.to_string(),
                                                        settings.sub_pos == pos,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            if let Some(player) = &this.player {
                                                                let _ = player.set_sub_pos(pos);
                                                            }
                                                            this.update_settings(
                                                                |s| s.sub_pos = pos,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        )),
                                )
                            })
                            // Network & Cache section
                            .when(show_cache, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_2()
                                        .child(settings_section_title("Buffering", palette))
                                        .child(settings_row(
                                            "Cache profile",
                                            "Choose a tuned preset or customize individual buffer options.",
                                            palette,
                                            h_flex().gap_1().flex_wrap().children(
                                                [
                                                    (CachePreset::LowLatency, "Low latency"),
                                                    (CachePreset::Balanced, "Balanced"),
                                                    (CachePreset::Aggressive, "Aggressive"),
                                                ]
                                                .into_iter()
                                                .map(|(preset, label)| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("cache-preset-{label}"),
                                                        )),
                                                        label.to_string(),
                                                        settings.cache_preset == preset,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .apply_cache_preset(preset);
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Enable demuxer cache",
                                            "Buffer network streams in memory for smoother seeking.",
                                            palette,
                                            on_off_toggle(
                                                "opt-cache-enabled",
                                                settings.cache_enabled,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next = !this.store.settings().cache_enabled;
                                                    this.store.settings_mut().cache_enabled = next;
                                                    this.store.settings_mut().cache_preset =
                                                        CachePreset::Custom;
                                                    this.apply_and_save_cache(cx);
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Max forward cache",
                                            "Memory reserved for buffering ahead of playback.",
                                            palette,
                                            h_flex().gap_1().flex_wrap().children(
                                                CACHE_MB_PRESETS.into_iter().map(|mb| {
                                                    let label = if mb >= 1024 {
                                                        format!("{} GB", mb / 1024)
                                                    } else {
                                                        format!("{mb} MB")
                                                    };
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("cache-fwd-{mb}"),
                                                        )),
                                                        label,
                                                        settings.cache_max_mb == mb,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store.settings_mut().cache_max_mb =
                                                                mb;
                                                            this.store.settings_mut().cache_preset =
                                                                CachePreset::Custom;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Max backward cache",
                                            "Memory reserved for instant backward scrubbing.",
                                            palette,
                                            h_flex().gap_1().children(
                                                CACHE_BACK_MB_PRESETS.into_iter().map(|mb| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("cache-back-{mb}"),
                                                        )),
                                                        format!("{mb} MB"),
                                                        settings.cache_back_mb == mb,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .cache_back_mb = mb;
                                                            this.store.settings_mut().cache_preset =
                                                                CachePreset::Custom;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Readahead duration",
                                            "Target seconds to buffer ahead of playhead.",
                                            palette,
                                            h_flex().gap_1().flex_wrap().children(
                                                READAHEAD_PRESETS.into_iter().map(|secs| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("readahead-{secs}"),
                                                        )),
                                                        format!("{secs}s"),
                                                        settings.readahead_secs == secs,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .readahead_secs = secs;
                                                            this.store.settings_mut().cache_preset =
                                                                CachePreset::Custom;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Pause when buffer empties",
                                            "Turn off for ultra-low-latency live streams.",
                                            palette,
                                            on_off_toggle(
                                                "opt-cache-pause",
                                                settings.cache_pause,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next = !this.store.settings().cache_pause;
                                                    this.store.settings_mut().cache_pause = next;
                                                    this.store.settings_mut().cache_preset =
                                                        CachePreset::Custom;
                                                    this.apply_and_save_cache(cx);
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Initial prebuffer before start",
                                            "Wait for buffer fill before showing the first frame.",
                                            palette,
                                            on_off_toggle(
                                                "opt-cache-init",
                                                settings.cache_pause_initial,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().cache_pause_initial;
                                                    this.store.settings_mut().cache_pause_initial =
                                                        next;
                                                    this.store.settings_mut().cache_preset =
                                                        CachePreset::Custom;
                                                    this.apply_and_save_cache(cx);
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Resume wait after stall",
                                            "Seconds of data buffered before resuming after underrun.",
                                            palette,
                                            h_flex().gap_1().children(
                                                PAUSE_WAIT_PRESETS.into_iter().map(|secs| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("pause-wait-{secs}"),
                                                        )),
                                                        format!("{secs}s"),
                                                        (settings.cache_pause_wait_secs - secs)
                                                            .abs()
                                                            < 0.05,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .cache_pause_wait_secs = secs;
                                                            this.store.settings_mut().cache_preset =
                                                                CachePreset::Custom;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(div().my_2().h(px(1.)).bg(palette.panel_border))
                                        .child(settings_section_title("Connections", palette))
                                        .child(settings_row(
                                            "Network timeout",
                                            "Abort unresponsive connections after this many seconds.",
                                            palette,
                                            h_flex().gap_1().children(
                                                TIMEOUT_PRESETS.into_iter().map(|secs| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("timeout-{secs}"),
                                                        )),
                                                        format!("{secs}s"),
                                                        settings.network_timeout_secs == secs,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .network_timeout_secs = secs;
                                                            this.store.settings_mut().cache_preset =
                                                                CachePreset::Custom;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Auto-reconnect dropped streams",
                                            "Reconnect automatically on network drops or 5xx errors.",
                                            palette,
                                            on_off_toggle(
                                                "opt-auto-reconnect",
                                                settings.auto_reconnect,
                                                palette,
                                                cx.listener(|this, _, _, cx| {
                                                    let next =
                                                        !this.store.settings().auto_reconnect;
                                                    this.store.settings_mut().auto_reconnect = next;
                                                    this.apply_and_save_cache(cx);
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Max retry attempts",
                                            "Automatic retries with backoff before showing an error.",
                                            palette,
                                            h_flex().gap_1().children(
                                                RETRY_PRESETS.into_iter().map(|n| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("retries-{n}"),
                                                        )),
                                                        n.to_string(),
                                                        settings.max_stream_retries == n,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.update_settings(
                                                                |s| s.max_stream_retries = n,
                                                                cx,
                                                            );
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(settings_row(
                                            "Seek precision",
                                            "Fast seeks to keyframes; Exact decodes to the exact frame.",
                                            palette,
                                            h_flex().gap_1().children(
                                                [
                                                    (SeekPrecision::Fast, "Fast"),
                                                    (SeekPrecision::Balanced, "Balanced"),
                                                    (SeekPrecision::Exact, "Exact"),
                                                ]
                                                .into_iter()
                                                .map(|(mode, label)| {
                                                    choice_chip(
                                                        ElementId::Name(SharedString::from(
                                                            format!("seek-prec-{label}"),
                                                        )),
                                                        label.to_string(),
                                                        settings.seek_precision == mode,
                                                        palette,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.store
                                                                .settings_mut()
                                                                .seek_precision = mode;
                                                            this.apply_and_save_cache(cx);
                                                        }),
                                                    )
                                                }),
                                            ),
                                        ))
                                        .child(
                                            v_flex()
                                                .pt_3()
                                                .mt_1()
                                                .gap_2p5()
                                                .border_t_1()
                                                .border_color(palette.panel_border)
                                                .child(
                                                    v_flex()
                                                        .gap_1()
                                                        .child(section_label(
                                                            "Custom HTTP User-Agent (applies on next stream)",
                                                            palette,
                                                        ))
                                                        .child(
                                                            div()
                                                                .rounded(px(7.))
                                                                .bg(palette.window_deep)
                                                                .child(Input::new(
                                                                    &self.user_agent_input,
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    v_flex()
                                                        .gap_1()
                                                        .child(section_label(
                                                            "Custom HTTP Referrer (applies on next stream)",
                                                            palette,
                                                        ))
                                                        .child(
                                                            div()
                                                                .rounded(px(7.))
                                                                .bg(palette.window_deep)
                                                                .child(Input::new(
                                                                    &self.referrer_input,
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            h_flex().pt_2().justify_end().child(
                                                Button::new("reset-cache-defaults")
                                                    .small()
                                                    .label("Reset cache defaults")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.store
                                                            .settings_mut()
                                                            .reset_cache_defaults();
                                                        this.user_agent_input.update(
                                                            cx,
                                                            |inp, cx| {
                                                                inp.set_value("", window, cx);
                                                            },
                                                        );
                                                        this.referrer_input.update(
                                                            cx,
                                                            |inp, cx| {
                                                                inp.set_value("", window, cx);
                                                            },
                                                        );
                                                        this.apply_and_save_cache(cx);
                                                    })),
                                            ),
                                        ),
                                )
                            })
                            // Dedicated searchable Keyboard Shortcuts page (Figma layout)
                            .when(show_shortcuts, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_4()
                                        .child(
                                            div()
                                                .rounded(px(7.))
                                                .bg(palette.window_deep)
                                                .border_1()
                                                .border_color(palette.panel_border)
                                                .child(Input::new(&self.shortcuts_search_input)),
                                        )
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .pb_2()
                                                .border_b_1()
                                                .border_color(palette.panel_border)
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(palette.tertiary_text)
                                                        .child("Action"),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(12.))
                                                        .text_color(palette.tertiary_text)
                                                        .child("Hotkey"),
                                                ),
                                        )
                                        .child(shortcuts_list(palette, &self.shortcuts_query)),
                                )
                            })
                            // Updates & About section
                            .when(show_about, |el| {
                                el.child(
                                    v_flex()
                                        .w_full()
                                        .max_w(px(740.))
                                        .gap_2()
                                        .child(settings_section_title("Updates & About", palette))
                                        .child(settings_row(
                                            format!("v-player v{version}"),
                                            update_status,
                                            palette,
                                            Button::new("settings-check-update")
                                                .small()
                                                .primary()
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
                                        .child(info_row(
                                            "Renderer",
                                            backend_label.to_string(),
                                            palette,
                                        ))
                                        .child(info_row("Engine", api_label, palette))
                                        .child(info_row(
                                            "Accent color",
                                            settings.accent_color,
                                            palette,
                                        )),
                                )
                            })
                            .when(
                                searching
                                    && !show_general
                                    && !show_playback
                                    && !show_subtitles
                                    && !show_cache
                                    && !show_about,
                                |el| {
                                    el.child(
                                        div()
                                            .py_8()
                                            .text_size(px(13.))
                                            .text_color(palette.secondary_text)
                                            .child("No settings match your search."),
                                    )
                                },
                            ),
                    ),
            )
    }

    fn render_controls(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        let eased = if self.reduce_motion {
            self.controls_opacity
        } else {
            1.0 - (1.0 - self.controls_opacity).powi(3)
        };
        let slide_offset = px(-((1.0 - eased) * 8.0));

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
        let loop_a_ratio = self.loop_a.and_then(|a| {
            (self.duration_secs > 0.0).then(|| (a / self.duration_secs).clamp(0.0, 1.0) as f32)
        });
        let loop_b_ratio = self.loop_b.and_then(|b| {
            (self.duration_secs > 0.0).then(|| (b / self.duration_secs).clamp(0.0, 1.0) as f32)
        });

        let status_text: Option<String> = if let Some(deadline) = self.retry_at {
            let secs = deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f32()
                .ceil() as u32;
            Some(format!(
                "Retrying ({}/{}) in {secs}s…",
                self.retry_attempt,
                self.store.settings().max_stream_retries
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
        let active_menu = self.active_menu;
        let bounds_cell = self.seek_bar_bounds.clone();

        let render_anchored_popover =
            |this: &mut Self, menu: ActiveMenu, cx: &mut Context<Self>| {
                div()
                    .absolute()
                    .bottom(px(48.))
                    .right_0()
                    .child(this.render_popover_menu(menu, cx))
            };

        // Figma-style slim docked bottom control bar with anchored popovers.
        h_flex()
            .id("controls-capsule")
            .w_full()
            .h(px(54.))
            .px_4()
            .gap_3()
            .mb(slide_offset)
            .opacity(eased)
            .items_center()
            .bg(palette.panel.opacity(0.95))
            .border_t_1()
            .border_color(palette.panel_border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            // Left transport cluster
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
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
                    .child(
                        div()
                            .id("play-pause-btn")
                            .w(px(42.))
                            .h(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .cursor_pointer()
                            .bg(palette.accent)
                            .hover(|s| s.bg(palette.accent_dim))
                            .active(|s| s.opacity(0.85))
                            .tooltip(|window, cx| {
                                Tooltip::new("Play / Pause (Space)").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_pause(true, cx);
                            }))
                            .child(
                                Icon::new(play_icon)
                                    .size(px(16.))
                                    .text_color(palette.accent_fg),
                            ),
                    )
                    .child(self.icon_button(
                        "skip-forward-btn",
                        LucideIcon::SkipForward,
                        "Forward 10s (Shift+→)",
                        false,
                        |this, _, cx| {
                            this.seek_by(10.0, cx);
                        },
                        cx,
                    )),
            )
            // Current time
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(palette.body_text)
                    .flex()
                    .justify_end()
                    .child(format_time(self.position_secs)),
            )
            // Center: Figma-style rounded seek bar well with blue buffer & vertical pill thumb
            .child(
                div()
                    .id("seek-bar")
                    .flex_1()
                    .min_w(px(80.))
                    .h(px(26.))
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
                                .bottom(px(30.))
                                .left(relative((r - 0.04).clamp(0.0, 0.9)))
                                .px_2()
                                .py_0p5()
                                .rounded(px(5.))
                                .bg(palette.popover)
                                .border_1()
                                .border_color(palette.border_bright)
                                .text_size(px(11.))
                                .text_color(palette.text)
                                .child(label),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .h(if is_expanded { px(16.) } else { px(14.) })
                            .rounded(px(4.))
                            .bg(palette.window_deep)
                            .relative()
                            .overflow_hidden()
                            .when(buffered_ratio > ratio + 0.002, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .h_full()
                                        .w(relative(buffered_ratio))
                                        .bg(palette.downloaded.opacity(0.35)),
                                )
                            })
                            .when_some(loop_a_ratio, |el, a| {
                                let end = loop_b_ratio.unwrap_or(a);
                                let seg_w = (end - a).max(0.006);
                                el.child(
                                    div()
                                        .absolute()
                                        .left(relative(a))
                                        .top_0()
                                        .h_full()
                                        .w(relative(seg_w))
                                        .bg(palette.warning.opacity(0.35)),
                                )
                            })
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top_0()
                                    .h_full()
                                    .w(relative(ratio))
                                    .bg(palette.accent_bg)
                                    .border_r_2()
                                    .border_color(palette.accent),
                            )
                            .when(is_expanded, |el| {
                                el.child(
                                    div()
                                        .absolute()
                                        .top(px(-1.))
                                        .left(relative((ratio - 0.003).max(0.0)))
                                        .w(px(5.))
                                        .h(px(18.))
                                        .rounded(px(2.))
                                        .bg(palette.accent),
                                )
                            }),
                    ),
            )
            // Duration
            .child(
                div()
                    .w(px(48.))
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .text_color(palette.secondary_text)
                    .child(format_time(self.duration_secs)),
            )
            // Optional live buffering / retry pill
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
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
                        .px_2p5()
                        .py_1()
                        .rounded(px(6.))
                        .bg(palette.window_deep)
                        .border_1()
                        .border_color(color.opacity(0.5))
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
            // Right cluster: Volume + anchored popovers + Fullscreen
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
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
                    .child(
                        div()
                            .w(px(82.))
                            .pr_1()
                            .child(Slider::new(&self.volume_slider)),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx_0p5().bg(palette.panel_border))
                    .child(
                        div()
                            .relative()
                            .when(active_menu == Some(ActiveMenu::Speed), |el| {
                                el.child(render_anchored_popover(self, ActiveMenu::Speed, cx))
                            })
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
                                        active_menu == Some(ActiveMenu::Speed) || speed_modified,
                                        |s| s.bg(palette.accent_bg),
                                    )
                                    .text_color(if speed_modified {
                                        palette.accent
                                    } else {
                                        palette.body_text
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
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .when(active_menu == Some(ActiveMenu::Subtitles), |el| {
                                el.child(render_anchored_popover(self, ActiveMenu::Subtitles, cx))
                            })
                            .child(self.icon_button(
                                "subtitles-menu-btn",
                                LucideIcon::Captions,
                                "Subtitles (S / C)",
                                active_menu == Some(ActiveMenu::Subtitles),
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
                                        .bg(palette.accent),
                                )
                            }),
                    )
                    .child(
                        div()
                            .relative()
                            .when(active_menu == Some(ActiveMenu::Audio), |el| {
                                el.child(render_anchored_popover(self, ActiveMenu::Audio, cx))
                            })
                            .child(self.icon_button(
                                "audio-menu-btn",
                                LucideIcon::Languages,
                                "Audio tracks (A)",
                                active_menu == Some(ActiveMenu::Audio),
                                |this, _, cx| {
                                    this.toggle_menu(ActiveMenu::Audio, cx);
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .relative()
                            .when_some(
                                active_menu.filter(|m| {
                                    matches!(
                                        m,
                                        ActiveMenu::More
                                            | ActiveMenu::Video
                                            | ActiveMenu::Info
                                            | ActiveMenu::Shortcuts
                                    )
                                }),
                                |el, menu| el.child(render_anchored_popover(self, menu, cx)),
                            )
                            .child(self.icon_button(
                                "more-menu-btn",
                                LucideIcon::Ellipsis,
                                "More options",
                                matches!(
                                    active_menu,
                                    Some(
                                        ActiveMenu::More
                                            | ActiveMenu::Video
                                            | ActiveMenu::Info
                                            | ActiveMenu::Shortcuts
                                    )
                                ),
                                |this, _, cx| {
                                    this.toggle_menu(ActiveMenu::More, cx);
                                },
                                cx,
                            )),
                    )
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
        let palette = self.palette();
        let screen = self.screen;
        let is_fs = window.is_fullscreen();
        let title = match screen {
            AppScreen::Settings => SharedString::from("Settings"),
            AppScreen::Player => self
                .title
                .clone()
                .unwrap_or_else(|| SharedString::from("v-player")),
            AppScreen::Home => SharedString::from("v-player"),
        };
        let update_pill = self.render_update_pill(cx);
        let controls_visible_now = self.controls_opacity > 0.01;
        let top_bar_opacity = if self.reduce_motion {
            self.controls_opacity
        } else {
            1.0 - (1.0 - self.controls_opacity).powi(3)
        };

        v_flex()
            .id("player-root")
            .key_context("PlayerView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_seek_back))
            .on_action(cx.listener(Self::on_seek_forward))
            .on_action(cx.listener(Self::on_seek_back_large))
            .on_action(cx.listener(Self::on_seek_forward_large))
            .on_action(cx.listener(Self::on_frame_step_forward))
            .on_action(cx.listener(Self::on_frame_step_back))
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
            .on_action(cx.listener(Self::on_toggle_video_menu))
            .on_action(cx.listener(Self::on_toggle_shortcuts_menu))
            .on_action(cx.listener(Self::on_cycle_ab_loop))
            .on_action(cx.listener(Self::on_take_screenshot))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first() {
                    this.open_source(first.to_string_lossy().into_owned(), cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| {
                this.last_pointer_move = Instant::now();
                if this.screen == AppScreen::Player && !this.controls_target_visible {
                    this.controls_target_visible = true;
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
            .when(!is_fs || screen != AppScreen::Player, |el| {
                el.child(
                    TitleBar::new().bg(palette.title_bar).child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pr_2()
                            .child(
                                // `flex_1().min_w_0().overflow_hidden()` guarantees long
                                // stream URLs truncate cleanly without pushing window buttons off.
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .gap_2()
                                    .items_center()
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
                                        .flex_shrink_0()
                                        .text_color(palette.secondary_text),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(12.))
                                            .text_color(palette.text)
                                            .truncate()
                                            .child(title.clone()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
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
                                                this.open_settings(SettingsTab::General, cx);
                                            }),
                                        ))
                                    }),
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
                                        .flex_shrink_0()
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
                        AppScreen::Settings => {
                            self.render_settings_page(window, cx).into_any_element()
                        }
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
                                                this.controls_target_visible = true;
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
                                            let unit = this.store.settings().volume_step;
                                            let step = if delta_y > 0.0 { unit } else { -unit };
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
                                            .child(if self.is_stream {
                                                "Connecting to stream…"
                                            } else {
                                                "Loading video…"
                                            }),
                                    )
                                    .into_any_element()
                            }
                        }
                    })
                    .when(screen == AppScreen::Player, |el| {
                        // Slim fullscreen hover top bar synced to the same smooth fade
                        el.when(is_fs && controls_visible_now, |el| {
                            el.child(
                                h_flex()
                                    .id("fs-top-bar")
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(40.))
                                    .px_4()
                                    .gap_2()
                                    .items_center()
                                    .justify_between()
                                    .bg(palette.video_surround.opacity(0.65))
                                    .opacity(top_bar_opacity)
                                    .occlude()
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_2()
                                            .items_center()
                                            .child(titlebar_icon_button(
                                                "fs-back-home",
                                                LucideIcon::ArrowLeft,
                                                "Back to home",
                                                palette,
                                                cx.listener(|this, _, window, cx| {
                                                    if window.is_fullscreen() {
                                                        window.toggle_fullscreen();
                                                    }
                                                    this.return_to_home(cx);
                                                }),
                                            ))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(13.))
                                                    .text_color(palette.text)
                                                    .truncate()
                                                    .child(title),
                                            ),
                                    )
                                    .child(titlebar_icon_button(
                                        "fs-exit-top",
                                        LucideIcon::Minimize2,
                                        "Exit fullscreen (F / Esc)",
                                        palette,
                                        cx.listener(|_, _, window, cx| {
                                            window.toggle_fullscreen();
                                            cx.notify();
                                        }),
                                    )),
                            )
                        })
                        .when_some(
                            self.hud.as_ref().map(|h| (h.icon, h.label.clone())),
                            |el, (icon, msg)| {
                                // Instant VLC-style top-right OSD overlay (no animation on
                                // high-frequency keyboard actions).
                                el.child(
                                    div()
                                        .absolute()
                                        .top(if is_fs && controls_visible_now {
                                            px(48.)
                                        } else {
                                            px(20.)
                                        })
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
                        .when(controls_visible_now, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .child(self.render_controls(window, cx)),
                            )
                        })
                    })
                    .when(self.stream_modal_open, |el| {
                        el.child(self.render_stream_modal(cx))
                    }),
            )
    }
}

fn cache_config_from(settings: &AppSettings) -> CacheConfig {
    CacheConfig {
        enabled: settings.cache_enabled,
        max_bytes_mb: settings.cache_max_mb,
        back_bytes_mb: settings.cache_back_mb,
        readahead_secs: settings.readahead_secs,
        pause_on_underrun: settings.cache_pause,
        pause_initial: settings.cache_pause_initial,
        pause_wait_secs: settings.cache_pause_wait_secs,
        network_timeout_secs: settings.network_timeout_secs,
        auto_reconnect: settings.auto_reconnect,
        hr_seek: settings.seek_precision.as_mpv().to_string(),
        user_agent: settings.user_agent.clone(),
        referrer: settings.referrer.clone(),
    }
}

fn cache_preset_label(preset: CachePreset) -> &'static str {
    match preset {
        CachePreset::LowLatency => "Low latency",
        CachePreset::Balanced => "Balanced",
        CachePreset::Aggressive => "Aggressive",
        CachePreset::Custom => "Custom",
    }
}

fn screenshot_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Pictures").join("v-player");
    }
    std::env::temp_dir().join("v-player-screenshots")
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
        .flex_shrink_0()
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

fn sidebar_nav_item(
    id: &'static str,
    icon: LucideIcon,
    label: &'static str,
    active: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w_full()
        .h(px(34.))
        .px_2p5()
        .gap_2p5()
        .rounded(px(7.))
        .cursor_pointer()
        .items_center()
        .bg(if active {
            palette.raised
        } else {
            gpui_kit::transparent_black()
        })
        .hover(|s| {
            s.bg(if active {
                palette.raised
            } else {
                palette.raised.opacity(0.6)
            })
        })
        .on_click(on_click)
        .child(Icon::new(icon).size(px(15.)).text_color(if active {
            palette.accent
        } else {
            palette.secondary_text
        }))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    palette.text
                } else {
                    palette.body_text
                })
                .child(label),
        )
}

fn settings_group_label(text: &'static str, palette: PlayerPalette) -> impl IntoElement {
    div()
        .px_2p5()
        .pt_1()
        .pb_1()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.tertiary_text)
        .child(text)
}

/// Figma-inspired ON/OFF pill toggle using the customizable accent color.
fn on_off_toggle(
    id: &'static str,
    checked: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .w(px(54.))
        .h(px(24.))
        .p_0p5()
        .rounded(px(5.))
        .cursor_pointer()
        .items_center()
        .justify_between()
        .bg(if checked {
            palette.accent_bg
        } else {
            palette.raised
        })
        .border_1()
        .border_color(if checked {
            palette.accent.opacity(0.55)
        } else {
            palette.border_bright
        })
        .on_click(on_click)
        .when(checked, |row| {
            row.child(
                div()
                    .pl_1()
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.accent)
                    .child("ON"),
            )
            .child(div().size(px(18.)).rounded(px(3.)).bg(palette.accent))
        })
        .when(!checked, |row| {
            row.child(
                div()
                    .size(px(18.))
                    .rounded(px(3.))
                    .bg(palette.tertiary_text),
            )
            .child(
                div()
                    .pr_1()
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.secondary_text)
                    .child("OFF"),
            )
        })
}

fn choice_chip(
    id: ElementId,
    label: String,
    active: bool,
    palette: PlayerPalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px_2p5()
        .py_1()
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(12.))
        .bg(if active {
            palette.accent_bg
        } else {
            palette.raised
        })
        .border_1()
        .border_color(if active {
            palette.accent.opacity(0.55)
        } else {
            gpui_kit::transparent_black()
        })
        .text_color(if active {
            palette.accent
        } else {
            palette.body_text
        })
        .hover(|s| {
            if active {
                s
            } else {
                s.bg(palette.track).text_color(palette.text)
            }
        })
        .on_click(on_click)
        .child(label)
}

fn menu_row(
    id: &'static str,
    icon: LucideIcon,
    label: impl Into<SharedString>,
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
                        .child(label.into()),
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

fn shortcuts_list(palette: PlayerPalette, query: &str) -> impl IntoElement {
    let q = query.trim().to_ascii_lowercase();
    let items: [(&str, &str); 15] = [
        ("Space", "Play / Pause"),
        ("← / →", "Seek by step"),
        ("Shift + ← / →", "Seek ±10s"),
        (", / .", "Previous / Next frame"),
        ("↑ / ↓ / Scroll", "Volume"),
        ("M", "Mute / Unmute"),
        ("[ / ]", "Speed down / up"),
        ("1 / Backspace", "Reset speed to 1×"),
        ("L", "A–B loop (A → B → Clear)"),
        ("A / S", "Audio / Subtitles"),
        ("V", "Video adjustments"),
        ("I", "Media & cache info"),
        ("Ctrl+Shift+S", "Save screenshot"),
        ("F / Double-click", "Fullscreen"),
        (
            "Ctrl+O / Ctrl+L / Ctrl+,",
            "Open file / Open stream / Settings",
        ),
    ];
    let filtered: Vec<(&str, &str)> = items
        .into_iter()
        .filter(|(k, v)| {
            q.is_empty()
                || k.to_ascii_lowercase().contains(&q)
                || v.to_ascii_lowercase().contains(&q)
        })
        .collect();
    v_flex()
        .gap_1()
        .when(filtered.is_empty(), |col| {
            col.child(
                div()
                    .py_4()
                    .text_size(px(12.))
                    .text_color(palette.secondary_text)
                    .child("No shortcuts match your search."),
            )
        })
        .children(filtered.into_iter().map(|(k, v)| {
            h_flex()
                .w_full()
                .py_1p5()
                .border_b_1()
                .border_color(palette.panel_border.opacity(0.45))
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(palette.body_text)
                        .child(v),
                )
                .child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(px(5.))
                        .bg(palette.window_deep)
                        .border_1()
                        .border_color(palette.panel_border)
                        .text_size(px(11.))
                        .text_color(palette.text)
                        .child(k),
                )
        }))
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
            palette.accent_bg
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
                            palette.text
                        } else {
                            palette.body_text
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
                    .text_color(palette.accent),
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

fn clean_media_title(raw: &str, is_stream: bool) -> String {
    if is_stream || is_stream_url(raw) {
        display_title_for_source(raw)
    } else {
        raw.to_string()
    }
}

fn display_title_for_source(source: &str) -> String {
    if is_stream_url(source) {
        let stripped = source
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(source);
        let without_query = stripped.split('?').next().unwrap_or(stripped);
        let host = without_query.split('/').next().unwrap_or(without_query);
        let last_seg = without_query.rsplit('/').next().unwrap_or(without_query);
        if !last_seg.is_empty() && last_seg != host && last_seg.len() <= 72 {
            return last_seg.to_string();
        }
        return host.chars().take(64).collect();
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

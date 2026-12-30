mod ffi;

use std::ffi::{CStr, CString, c_double, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use thiserror::Error;
use v_player_surface::{CpuFrame, D3d11Surface, SurfaceBackend};

use ffi::{
    MPV_END_FILE_REASON_ERROR, MPV_EVENT_AUDIO_RECONFIG, MPV_EVENT_END_FILE, MPV_EVENT_FILE_LOADED,
    MPV_EVENT_LOG_MESSAGE, MPV_EVENT_NONE, MPV_EVENT_PLAYBACK_RESTART, MPV_EVENT_PROPERTY_CHANGE,
    MPV_EVENT_SHUTDOWN, MPV_EVENT_VIDEO_RECONFIG, MPV_FORMAT_DOUBLE, MPV_FORMAT_FLAG,
    MPV_FORMAT_INT64, MPV_FORMAT_NONE, MPV_FORMAT_STRING, MPV_RENDER_API_TYPE_D3D11,
    MPV_RENDER_API_TYPE_SW, MPV_RENDER_PARAM_ADVANCED_CONTROL, MPV_RENDER_PARAM_API_TYPE,
    MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, MPV_RENDER_PARAM_D3D11_FBO,
    MPV_RENDER_PARAM_D3D11_INIT_PARAMS, MPV_RENDER_PARAM_INVALID, MPV_RENDER_PARAM_RENDERER,
    MPV_RENDER_PARAM_SW_FORMAT, MPV_RENDER_PARAM_SW_POINTER, MPV_RENDER_PARAM_SW_SIZE,
    MPV_RENDER_PARAM_SW_STRIDE, MPV_RENDER_RENDERER_GPU_NEXT, MPV_RENDER_UPDATE_FRAME,
    MPV_SW_FORMAT_BGR0, MpvApi, mpv_d3d11_fbo, mpv_d3d11_init_params, mpv_event_end_file,
    mpv_event_log_message, mpv_event_property, mpv_handle, mpv_render_context, mpv_render_param,
};

#[derive(Debug, Error)]
pub enum PlayerError {
    #[error("libmpv DLL not found: {detail}")]
    LibraryNotFound { detail: String },
    #[error("failed to create mpv instance")]
    CreateFailed,
    #[error("mpv error: {0}")]
    Mpv(String),
    #[error("failed to initialize render context: {0}")]
    RenderInit(String),
    #[error("player command channel closed")]
    ChannelClosed,
}

/// Stream kind for audio and subtitle tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

/// Metadata for a single audio or subtitle track reported by libmpv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInfo {
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    pub external: bool,
}

/// Playback lifecycle and observed property updates sent from the mpv worker
/// thread to the UI thread.
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    BackendReady {
        backend: SurfaceBackend,
        api_version: (u16, u16),
    },
    FileLoaded {
        title: String,
    },
    Ended {
        error: Option<String>,
    },
    EofReached(bool),
    Buffering(bool),
    BufferProgress(u8),
    CachedUntil(f64),
    CacheDuration(f64),
    CacheSpeed(u64),
    Seeking(bool),
    Position(f64),
    Duration(f64),
    Paused(bool),
    Volume(f64),
    Muted(bool),
    Speed(f64),
    AudioDelay(f64),
    SubDelay(f64),
    TracksChanged(Vec<TrackInfo>),
    VideoSize {
        width: u32,
        height: u32,
    },
    HwdecActive(Option<String>),
    LogMessage {
        level: String,
        prefix: String,
        text: String,
    },
    Error(String),
}

/// Demuxer cache and network tuning passed to `libmpv`.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    pub enabled: bool,
    pub max_bytes_mb: u32,
    pub back_bytes_mb: u32,
    pub readahead_secs: u32,
    pub pause_on_underrun: bool,
    pub pause_initial: bool,
    pub pause_wait_secs: f64,
    pub network_timeout_secs: u32,
    pub auto_reconnect: bool,
    pub hr_seek: String,
    pub user_agent: String,
    pub referrer: String,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bytes_mb: 200,
            back_bytes_mb: 100,
            readahead_secs: 20,
            pause_on_underrun: true,
            pause_initial: false,
            pause_wait_secs: 1.0,
            network_timeout_secs: 15,
            auto_reconnect: true,
            hr_seek: "default".to_string(),
            user_agent: String::new(),
            referrer: String::new(),
        }
    }
}

/// Commands posted asynchronously from the UI thread to the mpv worker thread.
#[derive(Debug)]
enum PlayerCommand {
    Load {
        source: String,
        start_secs: Option<f64>,
    },
    SetPaused(bool),
    TogglePause,
    SeekAbsolute(f64),
    SeekRelative(f64),
    FrameStep(bool),
    SetVolume(f64),
    SetVolumeMax(f64),
    SetMuted(bool),
    SetSpeed(f64),
    SetAudioTrack(Option<i64>),
    SetSubtitleTrack(Option<i64>),
    LoadSubtitleFile(String),
    SetAudioDelay(f64),
    SetSubtitleDelay(f64),
    SetSubScale(f64),
    SetSubPos(u32),
    SetAspectRatio(Option<String>),
    SetZoom(f64),
    SetRotation(i32),
    SetAbLoop {
        a: Option<f64>,
        b: Option<f64>,
    },
    Screenshot(String),
    ApplyCache(CacheConfig),
    SetHwdec(bool),
    SetAutoLoadSubtitles(bool),
    RefreshTracks,
    Stop,
    Shutdown,
}

/// Stable backend-agnostic interface used by the GPUI app crate.
pub trait Player: Send {
    fn load(&self, source: impl Into<String>) -> Result<(), PlayerError>;
    fn load_at(
        &self,
        source: impl Into<String>,
        start_secs: Option<f64>,
    ) -> Result<(), PlayerError>;
    fn set_paused(&self, paused: bool) -> Result<(), PlayerError>;
    fn toggle_pause(&self) -> Result<(), PlayerError>;
    fn seek_absolute(&self, seconds: f64) -> Result<(), PlayerError>;
    fn seek_relative(&self, seconds: f64) -> Result<(), PlayerError>;
    fn frame_step(&self, forward: bool) -> Result<(), PlayerError>;
    fn set_volume(&self, volume: f64) -> Result<(), PlayerError>;
    fn set_volume_max(&self, max_volume: f64) -> Result<(), PlayerError>;
    fn set_muted(&self, muted: bool) -> Result<(), PlayerError>;
    fn set_speed(&self, speed: f64) -> Result<(), PlayerError>;
    fn set_audio_track(&self, id: Option<i64>) -> Result<(), PlayerError>;
    fn set_subtitle_track(&self, id: Option<i64>) -> Result<(), PlayerError>;
    fn load_subtitle_file(&self, path: impl Into<String>) -> Result<(), PlayerError>;
    fn set_audio_delay(&self, seconds: f64) -> Result<(), PlayerError>;
    fn set_subtitle_delay(&self, seconds: f64) -> Result<(), PlayerError>;
    fn set_sub_scale(&self, scale: f64) -> Result<(), PlayerError>;
    fn set_sub_pos(&self, pos: u32) -> Result<(), PlayerError>;
    fn set_aspect_ratio(&self, ratio: Option<&str>) -> Result<(), PlayerError>;
    fn set_zoom(&self, zoom: f64) -> Result<(), PlayerError>;
    fn set_rotation(&self, degrees: i32) -> Result<(), PlayerError>;
    fn set_ab_loop(&self, a: Option<f64>, b: Option<f64>) -> Result<(), PlayerError>;
    fn screenshot(&self, path: impl Into<String>) -> Result<(), PlayerError>;
    fn apply_cache_config(&self, config: CacheConfig) -> Result<(), PlayerError>;
    fn set_hwdec(&self, enabled: bool) -> Result<(), PlayerError>;
    fn set_auto_load_subtitles(&self, enabled: bool) -> Result<(), PlayerError>;
    fn refresh_tracks(&self) -> Result<(), PlayerError>;
    fn stop(&self) -> Result<(), PlayerError>;
    fn resize_surface(&self, width: u32, height: u32);
    fn poll_events(&self) -> Vec<PlayerEvent>;
    fn take_latest_frame(&self) -> Option<CpuFrame>;
    fn backend(&self) -> SurfaceBackend;
}

const OBS_TIME_POS: u64 = 1;
const OBS_DURATION: u64 = 2;
const OBS_PAUSE: u64 = 3;
const OBS_VOLUME: u64 = 4;
const OBS_MUTE: u64 = 5;
const OBS_HWDEC_CURRENT: u64 = 6;
const OBS_MEDIA_TITLE: u64 = 7;
const OBS_SPEED: u64 = 8;
const OBS_AUDIO_DELAY: u64 = 9;
const OBS_SUB_DELAY: u64 = 10;
const OBS_TRACK_LIST: u64 = 11;
const OBS_AID: u64 = 12;
const OBS_SID: u64 = 13;
const OBS_EOF_REACHED: u64 = 14;
const OBS_PAUSED_FOR_CACHE: u64 = 15;
const OBS_CACHE_BUFFERING_STATE: u64 = 16;
const OBS_DEMUXER_CACHE_TIME: u64 = 17;
const OBS_DEMUXER_CACHE_DURATION: u64 = 18;
const OBS_CACHE_SPEED: u64 = 19;
const OBS_SEEKING: u64 = 20;

struct RenderSignal {
    dirty: AtomicBool,
    stop: AtomicBool,
    lock: Mutex<()>,
    cvar: Condvar,
}

impl RenderSignal {
    fn new() -> Self {
        Self {
            dirty: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            lock: Mutex::new(()),
            cvar: Condvar::new(),
        }
    }

    fn notify_frame(&self) {
        let _guard = self.lock.lock();
        self.dirty.store(true, Ordering::Release);
        self.cvar.notify_one();
    }

    fn request_stop(&self) {
        let _guard = self.lock.lock();
        self.stop.store(true, Ordering::Release);
        self.cvar.notify_all();
    }
}

unsafe extern "C" fn on_render_update(cb_ctx: *mut c_void) {
    if cb_ctx.is_null() {
        return;
    }
    // Never call libmpv APIs inside this callback; only wake the render thread.
    let signal = unsafe { &*(cb_ctx as *const RenderSignal) };
    signal.notify_frame();
}

struct SendMpvHandle(*mut mpv_handle);
unsafe impl Send for SendMpvHandle {}

struct SendRenderCtx(*mut mpv_render_context);
unsafe impl Send for SendRenderCtx {}

/// Live libmpv player running event and render loops on dedicated background threads.
pub struct MpvPlayer {
    cmd_tx: Sender<PlayerCommand>,
    event_rx: Receiver<PlayerEvent>,
    target_size: Arc<Mutex<(u32, u32)>>,
    latest_frame: Arc<Mutex<Option<CpuFrame>>>,
    signal: Arc<RenderSignal>,
    backend: SurfaceBackend,
    render_thread: Option<JoinHandle<()>>,
    event_thread: Option<JoinHandle<()>>,
    api: Arc<MpvApi>,
    mpv_raw: usize,
}

impl MpvPlayer {
    /// Attempts to load `libmpv-2.dll`, initialize mpv with hardware-safe
    /// defaults, and prefer the D3D11 render API with software fallback.
    pub fn spawn(initial_width: u32, initial_height: u32) -> Result<Self, PlayerError> {
        Self::spawn_with_options(initial_width, initial_height, true, true)
    }

    /// Spawns libmpv with user-configured hardware decoding and subtitle auto-loading.
    pub fn spawn_with_options(
        initial_width: u32,
        initial_height: u32,
        hwdec_enabled: bool,
        auto_load_subtitles: bool,
    ) -> Result<Self, PlayerError> {
        let api = Arc::new(MpvApi::load()?);
        let packed_ver = unsafe { (api.client_api_version)() };
        let api_version = ((packed_ver >> 16) as u16, (packed_ver & 0xffff) as u16);
        tracing::info!(
            major = api_version.0,
            minor = api_version.1,
            "libmpv client API version"
        );

        let mpv = unsafe { (api.create)() };
        if mpv.is_null() {
            return Err(PlayerError::CreateFailed);
        }

        // Configure options suitable for embedded playback on Windows 11 iGPUs.
        set_opt(&api, mpv, "vo", "libmpv")?;
        set_opt(
            &api,
            mpv,
            "hwdec",
            if hwdec_enabled { "auto-safe" } else { "no" },
        )?;
        set_opt(&api, mpv, "keep-open", "yes")?;
        set_opt(&api, mpv, "osd-level", "0")?;
        set_opt(&api, mpv, "ytdl", "no")?;
        set_opt(&api, mpv, "cache", "yes")?;
        set_opt(&api, mpv, "demuxer-max-bytes", "200MiB")?;
        set_opt(&api, mpv, "demuxer-max-back-bytes", "100MiB")?;
        set_opt(&api, mpv, "tone-mapping", "auto")?;
        set_opt(&api, mpv, "hr-seek", "default")?;
        set_opt(&api, mpv, "volume-max", "150")?;
        set_opt(
            &api,
            mpv,
            "sub-auto",
            if auto_load_subtitles { "fuzzy" } else { "no" },
        )?;

        // Fast startup, buffering telemetry, and resilient network reconnection
        // (best-effort so differing libmpv/FFmpeg builds never fail to start).
        set_opt_best_effort(&api, mpv, "cache-pause-initial", "no");
        set_opt_best_effort(&api, mpv, "cache-pause-wait", "1");
        set_opt_best_effort(&api, mpv, "demuxer-readahead-secs", "20");
        set_opt_best_effort(&api, mpv, "network-timeout", "15");
        set_opt_best_effort(
            &api,
            mpv,
            "stream-lavf-o",
            "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5,reconnect_on_network_error=1,reconnect_on_http_error=5xx",
        );

        let init_rc = unsafe { (api.initialize)(mpv) };
        if init_rc < 0 {
            unsafe { (api.terminate_destroy)(mpv) };
            return Err(PlayerError::Mpv(api.format_error(init_rc)));
        }

        if let Ok(level) = CString::new("warn") {
            let rc = unsafe { (api.request_log_messages)(mpv, level.as_ptr()) };
            if rc < 0 {
                tracing::warn!(error = %api.format_error(rc), "request_log_messages failed");
            }
        }

        // Register property observers before starting the event thread.
        observe(&api, mpv, OBS_TIME_POS, "time-pos", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_DURATION, "duration", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_PAUSE, "pause", MPV_FORMAT_FLAG);
        observe(&api, mpv, OBS_VOLUME, "volume", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_MUTE, "mute", MPV_FORMAT_FLAG);
        observe(
            &api,
            mpv,
            OBS_HWDEC_CURRENT,
            "hwdec-current",
            MPV_FORMAT_STRING,
        );
        observe(&api, mpv, OBS_MEDIA_TITLE, "media-title", MPV_FORMAT_STRING);
        observe(&api, mpv, OBS_SPEED, "speed", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_AUDIO_DELAY, "audio-delay", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_SUB_DELAY, "sub-delay", MPV_FORMAT_DOUBLE);
        observe(&api, mpv, OBS_TRACK_LIST, "track-list", MPV_FORMAT_NONE);
        observe(&api, mpv, OBS_AID, "aid", MPV_FORMAT_NONE);
        observe(&api, mpv, OBS_SID, "sid", MPV_FORMAT_NONE);
        observe(&api, mpv, OBS_EOF_REACHED, "eof-reached", MPV_FORMAT_FLAG);
        observe(
            &api,
            mpv,
            OBS_PAUSED_FOR_CACHE,
            "paused-for-cache",
            MPV_FORMAT_FLAG,
        );
        observe(
            &api,
            mpv,
            OBS_CACHE_BUFFERING_STATE,
            "cache-buffering-state",
            MPV_FORMAT_INT64,
        );
        observe(
            &api,
            mpv,
            OBS_DEMUXER_CACHE_TIME,
            "demuxer-cache-time",
            MPV_FORMAT_DOUBLE,
        );
        observe(
            &api,
            mpv,
            OBS_DEMUXER_CACHE_DURATION,
            "demuxer-cache-duration",
            MPV_FORMAT_DOUBLE,
        );
        observe(&api, mpv, OBS_CACHE_SPEED, "cache-speed", MPV_FORMAT_INT64);
        observe(&api, mpv, OBS_SEEKING, "seeking", MPV_FORMAT_FLAG);

        let (render_ctx, d3d11_surface, backend) = match try_init_d3d11(&api, mpv) {
            Ok((ctx, surface)) => {
                tracing::info!(
                    warp = surface.is_warp(),
                    "using D3D11 libmpv render backend"
                );
                (ctx, Some(surface), SurfaceBackend::D3d11)
            }
            Err(d3d_err) => {
                tracing::warn!(
                    error = %d3d_err,
                    "D3D11 render backend unavailable; falling back to software renderer"
                );
                let ctx = init_software(&api, mpv).inspect_err(|_| {
                    unsafe { (api.terminate_destroy)(mpv) };
                })?;
                (ctx, None, SurfaceBackend::Software)
            }
        };

        let signal = Arc::new(RenderSignal::new());
        unsafe {
            (api.render_context_set_update_callback)(
                render_ctx,
                Some(on_render_update),
                Arc::as_ptr(&signal) as *mut c_void,
            );
        }

        let (cmd_tx, cmd_rx) = unbounded::<PlayerCommand>();
        let (event_tx, event_rx) = unbounded::<PlayerEvent>();
        let _ = event_tx.send(PlayerEvent::BackendReady {
            backend,
            api_version,
        });

        let target_size = Arc::new(Mutex::new((initial_width.max(16), initial_height.max(16))));
        let latest_frame = Arc::new(Mutex::new(None));

        let render_thread = {
            let api = Arc::clone(&api);
            let signal = Arc::clone(&signal);
            let target_size = Arc::clone(&target_size);
            let latest_frame = Arc::clone(&latest_frame);
            let ctx = SendRenderCtx(render_ctx);
            thread::Builder::new()
                .name("mpv-render".into())
                .spawn(move || {
                    run_render_loop(api, ctx, d3d11_surface, signal, target_size, latest_frame);
                })
                .map_err(|e| PlayerError::RenderInit(e.to_string()))?
        };

        let event_thread = {
            let api = Arc::clone(&api);
            let handle = SendMpvHandle(mpv);
            thread::Builder::new()
                .name("mpv-events".into())
                .spawn(move || {
                    run_event_loop(api, handle, cmd_rx, event_tx);
                })
                .map_err(|e| PlayerError::Mpv(e.to_string()))?
        };

        Ok(Self {
            cmd_tx,
            event_rx,
            target_size,
            latest_frame,
            signal,
            backend,
            render_thread: Some(render_thread),
            event_thread: Some(event_thread),
            api,
            mpv_raw: mpv as usize,
        })
    }

    fn send(&self, cmd: PlayerCommand) -> Result<(), PlayerError> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| PlayerError::ChannelClosed)?;
        unsafe {
            (self.api.wakeup)(self.mpv_raw as *mut mpv_handle);
        }
        Ok(())
    }
}

impl Player for MpvPlayer {
    fn load(&self, source: impl Into<String>) -> Result<(), PlayerError> {
        self.load_at(source, None)
    }

    fn load_at(
        &self,
        source: impl Into<String>,
        start_secs: Option<f64>,
    ) -> Result<(), PlayerError> {
        self.send(PlayerCommand::Load {
            source: source.into(),
            start_secs: start_secs.filter(|s| s.is_finite() && *s > 0.5),
        })
    }

    fn set_paused(&self, paused: bool) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetPaused(paused))
    }

    fn toggle_pause(&self) -> Result<(), PlayerError> {
        self.send(PlayerCommand::TogglePause)
    }

    fn seek_absolute(&self, seconds: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SeekAbsolute(seconds.max(0.0)))
    }

    fn seek_relative(&self, seconds: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SeekRelative(seconds))
    }

    fn frame_step(&self, forward: bool) -> Result<(), PlayerError> {
        self.send(PlayerCommand::FrameStep(forward))
    }

    fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetVolume(volume.clamp(0.0, 200.0)))
    }

    fn set_volume_max(&self, max_volume: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetVolumeMax(max_volume.clamp(100.0, 200.0)))
    }

    fn set_muted(&self, muted: bool) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetMuted(muted))
    }

    fn set_speed(&self, speed: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetSpeed(speed.clamp(0.25, 4.0)))
    }

    fn set_audio_track(&self, id: Option<i64>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetAudioTrack(id))
    }

    fn set_subtitle_track(&self, id: Option<i64>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetSubtitleTrack(id))
    }

    fn load_subtitle_file(&self, path: impl Into<String>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::LoadSubtitleFile(path.into()))
    }

    fn set_audio_delay(&self, seconds: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetAudioDelay(seconds))
    }

    fn set_subtitle_delay(&self, seconds: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetSubtitleDelay(seconds))
    }

    fn set_sub_scale(&self, scale: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetSubScale(scale.clamp(0.5, 2.5)))
    }

    fn set_sub_pos(&self, pos: u32) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetSubPos(pos.clamp(10, 150)))
    }

    fn set_aspect_ratio(&self, ratio: Option<&str>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetAspectRatio(ratio.map(str::to_string)))
    }

    fn set_zoom(&self, zoom: f64) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetZoom(zoom.clamp(-2.0, 2.0)))
    }

    fn set_rotation(&self, degrees: i32) -> Result<(), PlayerError> {
        let normalized = degrees.rem_euclid(360);
        self.send(PlayerCommand::SetRotation(normalized))
    }

    fn set_ab_loop(&self, a: Option<f64>, b: Option<f64>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetAbLoop { a, b })
    }

    fn screenshot(&self, path: impl Into<String>) -> Result<(), PlayerError> {
        self.send(PlayerCommand::Screenshot(path.into()))
    }

    fn apply_cache_config(&self, config: CacheConfig) -> Result<(), PlayerError> {
        self.send(PlayerCommand::ApplyCache(config))
    }

    fn set_hwdec(&self, enabled: bool) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetHwdec(enabled))
    }

    fn set_auto_load_subtitles(&self, enabled: bool) -> Result<(), PlayerError> {
        self.send(PlayerCommand::SetAutoLoadSubtitles(enabled))
    }

    fn refresh_tracks(&self) -> Result<(), PlayerError> {
        self.send(PlayerCommand::RefreshTracks)
    }

    fn stop(&self) -> Result<(), PlayerError> {
        self.send(PlayerCommand::Stop)
    }

    fn resize_surface(&self, width: u32, height: u32) {
        let width = width.max(16);
        let height = height.max(16);
        if let Ok(mut guard) = self.target_size.lock()
            && *guard != (width, height)
        {
            *guard = (width, height);
            self.signal.notify_frame();
        }
    }

    fn poll_events(&self) -> Vec<PlayerEvent> {
        let mut events = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            events.push(ev);
        }
        events
    }

    fn take_latest_frame(&self) -> Option<CpuFrame> {
        self.latest_frame.lock().ok().and_then(|mut g| g.take())
    }

    fn backend(&self) -> SurfaceBackend {
        self.backend
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        // 1. Stop render thread and free mpv_render_context BEFORE mpv core.
        self.signal.request_stop();
        if let Some(handle) = self.render_thread.take() {
            let _ = handle.join();
        }

        // 2. Ask event loop to quit and wake it from mpv_wait_event.
        let _ = self.send(PlayerCommand::Shutdown);
        if let Some(handle) = self.event_thread.take() {
            let _ = handle.join();
        }

        // 3. Destroy mpv core after both threads have stopped.
        unsafe {
            (self.api.terminate_destroy)(self.mpv_raw as *mut mpv_handle);
        }
    }
}

fn set_opt(api: &MpvApi, mpv: *mut mpv_handle, key: &str, value: &str) -> Result<(), PlayerError> {
    let k = CString::new(key).map_err(|e| PlayerError::Mpv(e.to_string()))?;
    let v = CString::new(value).map_err(|e| PlayerError::Mpv(e.to_string()))?;
    let rc = unsafe { (api.set_option_string)(mpv, k.as_ptr(), v.as_ptr()) };
    if rc < 0 {
        return Err(PlayerError::Mpv(format!(
            "option {key}={value}: {}",
            api.format_error(rc)
        )));
    }
    Ok(())
}

fn set_opt_best_effort(api: &MpvApi, mpv: *mut mpv_handle, key: &str, value: &str) {
    if let Err(err) = set_opt(api, mpv, key, value) {
        tracing::warn!(option = key, %err, "optional mpv setting unsupported");
    }
}

fn observe(api: &MpvApi, mpv: *mut mpv_handle, id: u64, name: &str, format: c_int) {
    if let Ok(c_name) = CString::new(name) {
        let rc = unsafe { (api.observe_property)(mpv, id, c_name.as_ptr(), format) };
        if rc < 0 {
            tracing::warn!(property = name, error = %api.format_error(rc), "observe_property failed");
        }
    }
}

fn try_init_d3d11(
    api: &MpvApi,
    mpv: *mut mpv_handle,
) -> Result<(*mut mpv_render_context, D3d11Surface), PlayerError> {
    let surface = D3d11Surface::new().map_err(|e| PlayerError::RenderInit(e.to_string()))?;
    let mut init_params = mpv_d3d11_init_params {
        device: surface.raw_device(),
    };
    let mut advanced: c_int = 0;

    // Prefer gpu-next (mpv 0.43+); retry without MPV_RENDER_PARAM_RENDERER for 0.42.
    let mut params_next = [
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_API_TYPE,
            data: MPV_RENDER_API_TYPE_D3D11.as_ptr() as *mut c_void,
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_D3D11_INIT_PARAMS,
            data: (&mut init_params as *mut mpv_d3d11_init_params).cast(),
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_RENDERER,
            data: MPV_RENDER_RENDERER_GPU_NEXT.as_ptr() as *mut c_void,
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_ADVANCED_CONTROL,
            data: (&mut advanced as *mut c_int).cast(),
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        },
    ];

    let mut ctx: *mut mpv_render_context = ptr::null_mut();
    let rc = unsafe { (api.render_context_create)(&mut ctx, mpv, params_next.as_mut_ptr()) };
    if rc >= 0 && !ctx.is_null() {
        return Ok((ctx, surface));
    }

    let mut params_default = [
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_API_TYPE,
            data: MPV_RENDER_API_TYPE_D3D11.as_ptr() as *mut c_void,
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_D3D11_INIT_PARAMS,
            data: (&mut init_params as *mut mpv_d3d11_init_params).cast(),
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_ADVANCED_CONTROL,
            data: (&mut advanced as *mut c_int).cast(),
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        },
    ];
    let rc = unsafe { (api.render_context_create)(&mut ctx, mpv, params_default.as_mut_ptr()) };
    if rc < 0 || ctx.is_null() {
        return Err(PlayerError::RenderInit(api.format_error(rc)));
    }
    Ok((ctx, surface))
}

fn init_software(
    api: &MpvApi,
    mpv: *mut mpv_handle,
) -> Result<*mut mpv_render_context, PlayerError> {
    let mut ctx: *mut mpv_render_context = ptr::null_mut();
    let mut params = [
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_API_TYPE,
            data: MPV_RENDER_API_TYPE_SW.as_ptr() as *mut c_void,
        },
        mpv_render_param {
            param_type: MPV_RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        },
    ];
    let rc = unsafe { (api.render_context_create)(&mut ctx, mpv, params.as_mut_ptr()) };
    if rc < 0 || ctx.is_null() {
        return Err(PlayerError::RenderInit(api.format_error(rc)));
    }
    Ok(ctx)
}

fn run_render_loop(
    api: Arc<MpvApi>,
    ctx: SendRenderCtx,
    mut d3d11_surface: Option<D3d11Surface>,
    signal: Arc<RenderSignal>,
    target_size: Arc<Mutex<(u32, u32)>>,
    latest_frame: Arc<Mutex<Option<CpuFrame>>>,
) {
    let mut sw_buf: Vec<u8> = Vec::new();
    let render_ctx = ctx.0;

    loop {
        {
            let guard = match signal.lock.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            drop(signal.cvar.wait_while(guard, |_| {
                !signal.dirty.load(Ordering::Acquire) && !signal.stop.load(Ordering::Acquire)
            }));
        }

        if signal.stop.load(Ordering::Acquire) {
            break;
        }
        signal.dirty.store(false, Ordering::Release);

        let flags = unsafe { (api.render_context_update)(render_ctx) };
        if (flags & MPV_RENDER_UPDATE_FRAME) == 0 {
            continue;
        }

        let (width, height) = target_size.lock().map(|g| *g).unwrap_or((1280, 720));
        let mut block_for_target: c_int = 0;

        let frame = if let Some(surface) = d3d11_surface.as_mut() {
            if let Err(err) = surface.ensure_size(width, height) {
                tracing::warn!(error = %err, "failed to resize D3D11 surface");
                continue;
            }
            let Some(tex) = surface.raw_render_texture() else {
                continue;
            };
            let mut fbo = mpv_d3d11_fbo { tex };
            let mut params = [
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_D3D11_FBO,
                    data: (&mut fbo as *mut mpv_d3d11_fbo).cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                    data: (&mut block_for_target as *mut c_int).cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_INVALID,
                    data: ptr::null_mut(),
                },
            ];
            let rc = unsafe { (api.render_context_render)(render_ctx, params.as_mut_ptr()) };
            if rc < 0 {
                tracing::warn!(error = %api.format_error(rc), "D3D11 render failed");
                continue;
            }
            surface.readback_bgra().ok()
        } else {
            let stride = (width as usize * 4 + 63) & !63;
            let required = stride * height as usize;
            if sw_buf.len() < required {
                sw_buf.resize(required, 0);
            }
            let mut size = [width as c_int, height as c_int];
            let mut stride_c = stride;
            let mut params = [
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_SW_SIZE,
                    data: size.as_mut_ptr().cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_SW_FORMAT,
                    data: MPV_SW_FORMAT_BGR0.as_ptr() as *mut c_void,
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_SW_STRIDE,
                    data: (&mut stride_c as *mut usize).cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_SW_POINTER,
                    data: sw_buf.as_mut_ptr().cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                    data: (&mut block_for_target as *mut c_int).cast(),
                },
                mpv_render_param {
                    param_type: MPV_RENDER_PARAM_INVALID,
                    data: ptr::null_mut(),
                },
            ];
            let rc = unsafe { (api.render_context_render)(render_ctx, params.as_mut_ptr()) };
            if rc < 0 {
                tracing::warn!(error = %api.format_error(rc), "SW render failed");
                continue;
            }
            let dst_stride = width as usize * 4;
            let mut pixels = vec![0u8; dst_stride * height as usize];
            for y in 0..height as usize {
                let src_row = &sw_buf[y * stride..y * stride + dst_stride];
                let dst_row = &mut pixels[y * dst_stride..(y + 1) * dst_stride];
                dst_row.copy_from_slice(src_row);
                for px in dst_row.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
            Some(CpuFrame {
                width,
                height,
                pixels,
            })
        };

        if let Some(frame) = frame
            && let Ok(mut guard) = latest_frame.lock()
        {
            *guard = Some(frame);
        }
    }

    unsafe {
        (api.render_context_set_update_callback)(render_ctx, None, ptr::null_mut());
        (api.render_context_free)(render_ctx);
    }
}

fn run_event_loop(
    api: Arc<MpvApi>,
    handle: SendMpvHandle,
    cmd_rx: Receiver<PlayerCommand>,
    event_tx: Sender<PlayerEvent>,
) {
    let mpv = handle.0;
    let mut should_exit = false;

    while !should_exit {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                PlayerCommand::Load { source, start_secs } => {
                    // Use per-file start option so mpv seeks during demux open
                    // instead of downloading/decoding from 0:00 first.
                    let start_opt = match start_secs {
                        Some(secs) => format!("start={secs:.3}"),
                        None => "start=none".to_string(),
                    };
                    send_command(
                        &api,
                        mpv,
                        &["loadfile", &source, "replace", "-1", &start_opt],
                    );
                    set_flag(&api, mpv, "pause", false);
                }
                PlayerCommand::SetPaused(paused) => set_flag(&api, mpv, "pause", paused),
                PlayerCommand::TogglePause => {
                    send_command(&api, mpv, &["cycle", "pause"]);
                }
                PlayerCommand::SeekAbsolute(secs) => {
                    let s = format!("{secs:.3}");
                    send_command(&api, mpv, &["seek", &s, "absolute"]);
                }
                PlayerCommand::SeekRelative(secs) => {
                    let s = format!("{secs:.3}");
                    send_command(&api, mpv, &["seek", &s, "relative"]);
                }
                PlayerCommand::FrameStep(forward) => {
                    let cmd = if forward {
                        "frame-step"
                    } else {
                        "frame-back-step"
                    };
                    send_command(&api, mpv, &[cmd]);
                }
                PlayerCommand::SetVolume(vol) => set_double(&api, mpv, "volume", vol),
                PlayerCommand::SetVolumeMax(max_vol) => {
                    set_double(&api, mpv, "volume-max", max_vol);
                }
                PlayerCommand::SetMuted(muted) => set_flag(&api, mpv, "mute", muted),
                PlayerCommand::SetSpeed(speed) => set_double(&api, mpv, "speed", speed),
                PlayerCommand::SetAudioTrack(id) => match id {
                    Some(id) => set_int64(&api, mpv, "aid", id),
                    None => set_string(&api, mpv, "aid", "no"),
                },
                PlayerCommand::SetSubtitleTrack(id) => match id {
                    Some(id) => set_int64(&api, mpv, "sid", id),
                    None => set_string(&api, mpv, "sid", "no"),
                },
                PlayerCommand::LoadSubtitleFile(path) => {
                    send_command(&api, mpv, &["sub-add", &path, "select"]);
                }
                PlayerCommand::SetAudioDelay(secs) => set_double(&api, mpv, "audio-delay", secs),
                PlayerCommand::SetSubtitleDelay(secs) => set_double(&api, mpv, "sub-delay", secs),
                PlayerCommand::SetSubScale(scale) => set_double(&api, mpv, "sub-scale", scale),
                PlayerCommand::SetSubPos(pos) => set_int64(&api, mpv, "sub-pos", i64::from(pos)),
                PlayerCommand::SetAspectRatio(ratio) => match ratio {
                    Some(r) => set_string(&api, mpv, "video-aspect-override", &r),
                    None => set_string(&api, mpv, "video-aspect-override", "-1"),
                },
                PlayerCommand::SetZoom(zoom) => set_double(&api, mpv, "video-zoom", zoom),
                PlayerCommand::SetRotation(deg) => {
                    set_int64(&api, mpv, "video-rotate", i64::from(deg));
                }
                PlayerCommand::SetAbLoop { a, b } => {
                    match a {
                        Some(secs) => set_double(&api, mpv, "ab-loop-a", secs),
                        None => set_string(&api, mpv, "ab-loop-a", "no"),
                    }
                    match b {
                        Some(secs) => set_double(&api, mpv, "ab-loop-b", secs),
                        None => set_string(&api, mpv, "ab-loop-b", "no"),
                    }
                }
                PlayerCommand::Screenshot(path) => {
                    send_command(&api, mpv, &["screenshot-to-file", &path, "video"]);
                }
                PlayerCommand::ApplyCache(cfg) => {
                    set_string(&api, mpv, "cache", if cfg.enabled { "yes" } else { "no" });
                    set_string(
                        &api,
                        mpv,
                        "demuxer-max-bytes",
                        &format!("{}MiB", cfg.max_bytes_mb.clamp(16, 2048)),
                    );
                    set_string(
                        &api,
                        mpv,
                        "demuxer-max-back-bytes",
                        &format!("{}MiB", cfg.back_bytes_mb.clamp(8, 1024)),
                    );
                    set_string(
                        &api,
                        mpv,
                        "demuxer-readahead-secs",
                        &cfg.readahead_secs.clamp(1, 300).to_string(),
                    );
                    set_flag(&api, mpv, "cache-pause", cfg.pause_on_underrun);
                    set_flag(&api, mpv, "cache-pause-initial", cfg.pause_initial);
                    set_double(
                        &api,
                        mpv,
                        "cache-pause-wait",
                        cfg.pause_wait_secs.clamp(0.1, 10.0),
                    );
                    set_int64(
                        &api,
                        mpv,
                        "network-timeout",
                        i64::from(cfg.network_timeout_secs.clamp(3, 120)),
                    );
                    set_string(&api, mpv, "hr-seek", &cfg.hr_seek);
                    let lavf = if cfg.auto_reconnect {
                        "reconnect=1,reconnect_streamed=1,reconnect_delay_max=5,reconnect_on_network_error=1,reconnect_on_http_error=5xx"
                    } else {
                        ""
                    };
                    set_string(&api, mpv, "stream-lavf-o", lavf);
                    set_string(&api, mpv, "user-agent", cfg.user_agent.trim());
                    set_string(&api, mpv, "referrer", cfg.referrer.trim());
                }
                PlayerCommand::SetHwdec(enabled) => {
                    set_string(&api, mpv, "hwdec", if enabled { "auto-safe" } else { "no" });
                }
                PlayerCommand::SetAutoLoadSubtitles(enabled) => {
                    set_string(&api, mpv, "sub-auto", if enabled { "fuzzy" } else { "no" });
                }
                PlayerCommand::RefreshTracks => {
                    let _ = event_tx.send(PlayerEvent::TracksChanged(read_tracks(&api, mpv)));
                }
                PlayerCommand::Stop => {
                    send_command(&api, mpv, &["stop"]);
                }
                PlayerCommand::Shutdown => {
                    should_exit = true;
                }
            }
        }

        if should_exit {
            break;
        }

        let ev_ptr = unsafe { (api.wait_event)(mpv, 0.25) };
        if ev_ptr.is_null() {
            continue;
        }
        let ev = unsafe { &*ev_ptr };
        match ev.event_id {
            MPV_EVENT_NONE => {}
            MPV_EVENT_SHUTDOWN => {
                should_exit = true;
            }
            MPV_EVENT_LOG_MESSAGE if !ev.data.is_null() => {
                let msg = unsafe { &*(ev.data as *const mpv_event_log_message) };
                let level = if msg.level.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(msg.level) }
                        .to_string_lossy()
                        .into_owned()
                };
                let prefix = if msg.prefix.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(msg.prefix) }
                        .to_string_lossy()
                        .into_owned()
                };
                let text = if msg.text.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(msg.text) }
                        .to_string_lossy()
                        .trim()
                        .to_string()
                };
                if !text.is_empty() {
                    let _ = event_tx.send(PlayerEvent::LogMessage {
                        level,
                        prefix,
                        text,
                    });
                }
            }
            MPV_EVENT_FILE_LOADED => {
                let title = get_string(&api, mpv, "media-title").unwrap_or_default();
                let _ = event_tx.send(PlayerEvent::FileLoaded { title });
                let _ = event_tx.send(PlayerEvent::TracksChanged(read_tracks(&api, mpv)));
            }
            MPV_EVENT_END_FILE => {
                let error = if !ev.data.is_null() {
                    let end = unsafe { &*(ev.data as *const mpv_event_end_file) };
                    if end.reason == MPV_END_FILE_REASON_ERROR {
                        Some(api.format_error(end.error))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let _ = event_tx.send(PlayerEvent::Ended { error });
            }
            MPV_EVENT_VIDEO_RECONFIG => {
                if let (Some(w), Some(h)) = (
                    get_double(&api, mpv, "width"),
                    get_double(&api, mpv, "height"),
                ) && w > 0.0
                    && h > 0.0
                {
                    let _ = event_tx.send(PlayerEvent::VideoSize {
                        width: w as u32,
                        height: h as u32,
                    });
                }
                let _ = event_tx.send(PlayerEvent::TracksChanged(read_tracks(&api, mpv)));
            }
            MPV_EVENT_AUDIO_RECONFIG | MPV_EVENT_PLAYBACK_RESTART => {
                let _ = event_tx.send(PlayerEvent::TracksChanged(read_tracks(&api, mpv)));
            }
            MPV_EVENT_PROPERTY_CHANGE if !ev.data.is_null() => {
                let prop = unsafe { &*(ev.data as *const mpv_event_property) };
                match ev.reply_userdata {
                    OBS_TIME_POS if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::Position(v));
                    }
                    OBS_DURATION if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::Duration(v));
                    }
                    OBS_PAUSE if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_int) != 0 };
                        let _ = event_tx.send(PlayerEvent::Paused(v));
                    }
                    OBS_VOLUME if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::Volume(v));
                    }
                    OBS_MUTE if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_int) != 0 };
                        let _ = event_tx.send(PlayerEvent::Muted(v));
                    }
                    OBS_HWDEC_CURRENT
                        if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() =>
                    {
                        let c_ptr = unsafe { *(prop.data as *const *const std::ffi::c_char) };
                        let val = if c_ptr.is_null() {
                            None
                        } else {
                            let s = unsafe { CStr::from_ptr(c_ptr) }
                                .to_string_lossy()
                                .into_owned();
                            if s.is_empty() || s == "no" {
                                None
                            } else {
                                Some(s)
                            }
                        };
                        let _ = event_tx.send(PlayerEvent::HwdecActive(val));
                    }
                    OBS_MEDIA_TITLE if prop.format == MPV_FORMAT_STRING && !prop.data.is_null() => {
                        let c_ptr = unsafe { *(prop.data as *const *const std::ffi::c_char) };
                        if !c_ptr.is_null() {
                            let title = unsafe { CStr::from_ptr(c_ptr) }
                                .to_string_lossy()
                                .into_owned();
                            if !title.is_empty() {
                                let _ = event_tx.send(PlayerEvent::FileLoaded { title });
                            }
                        }
                    }
                    OBS_SPEED if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::Speed(v));
                    }
                    OBS_AUDIO_DELAY if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::AudioDelay(v));
                    }
                    OBS_SUB_DELAY if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_double) };
                        let _ = event_tx.send(PlayerEvent::SubDelay(v));
                    }
                    OBS_TRACK_LIST | OBS_AID | OBS_SID => {
                        let _ = event_tx.send(PlayerEvent::TracksChanged(read_tracks(&api, mpv)));
                    }
                    OBS_EOF_REACHED if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_int) != 0 };
                        let _ = event_tx.send(PlayerEvent::EofReached(v));
                    }
                    OBS_PAUSED_FOR_CACHE
                        if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() =>
                    {
                        let v = unsafe { *(prop.data as *const c_int) != 0 };
                        let _ = event_tx.send(PlayerEvent::Buffering(v));
                    }
                    OBS_CACHE_BUFFERING_STATE
                        if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() =>
                    {
                        let v = unsafe { *(prop.data as *const i64) }.clamp(0, 100) as u8;
                        let _ = event_tx.send(PlayerEvent::BufferProgress(v));
                    }
                    OBS_DEMUXER_CACHE_TIME
                        if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() =>
                    {
                        let v = unsafe { *(prop.data as *const c_double) }.max(0.0);
                        let _ = event_tx.send(PlayerEvent::CachedUntil(v));
                    }
                    OBS_DEMUXER_CACHE_DURATION
                        if prop.format == MPV_FORMAT_DOUBLE && !prop.data.is_null() =>
                    {
                        let v = unsafe { *(prop.data as *const c_double) }.max(0.0);
                        let _ = event_tx.send(PlayerEvent::CacheDuration(v));
                    }
                    OBS_CACHE_SPEED if prop.format == MPV_FORMAT_INT64 && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const i64) }.max(0) as u64;
                        let _ = event_tx.send(PlayerEvent::CacheSpeed(v));
                    }
                    OBS_SEEKING if prop.format == MPV_FORMAT_FLAG && !prop.data.is_null() => {
                        let v = unsafe { *(prop.data as *const c_int) != 0 };
                        let _ = event_tx.send(PlayerEvent::Seeking(v));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

fn send_command(api: &MpvApi, mpv: *mut mpv_handle, args: &[&str]) {
    let c_args: Result<Vec<CString>, _> = args.iter().map(|s| CString::new(*s)).collect();
    let Ok(c_args) = c_args else { return };
    let mut ptrs: Vec<*const std::ffi::c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
    ptrs.push(ptr::null());
    let rc = unsafe { (api.command_async)(mpv, 0, ptrs.as_ptr()) };
    if rc < 0 {
        tracing::warn!(error = %api.format_error(rc), ?args, "mpv_command_async failed");
    }
}

fn set_flag(api: &MpvApi, mpv: *mut mpv_handle, name: &str, value: bool) {
    let mut flag: c_int = if value { 1 } else { 0 };
    if let Ok(c_name) = CString::new(name) {
        let rc = unsafe {
            (api.set_property)(
                mpv,
                c_name.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut flag as *mut c_int).cast(),
            )
        };
        if rc < 0 {
            tracing::warn!(property = name, error = %api.format_error(rc), "set_flag failed");
        }
    }
}

fn set_double(api: &MpvApi, mpv: *mut mpv_handle, name: &str, value: f64) {
    let mut v: c_double = value;
    if let Ok(c_name) = CString::new(name) {
        let rc = unsafe {
            (api.set_property)(
                mpv,
                c_name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut v as *mut c_double).cast(),
            )
        };
        if rc < 0 {
            tracing::warn!(property = name, error = %api.format_error(rc), "set_double failed");
        }
    }
}

fn set_int64(api: &MpvApi, mpv: *mut mpv_handle, name: &str, value: i64) {
    let mut v: i64 = value;
    if let Ok(c_name) = CString::new(name) {
        let rc = unsafe {
            (api.set_property)(
                mpv,
                c_name.as_ptr(),
                MPV_FORMAT_INT64,
                (&mut v as *mut i64).cast(),
            )
        };
        if rc < 0 {
            tracing::warn!(property = name, error = %api.format_error(rc), "set_int64 failed");
        }
    }
}

fn set_string(api: &MpvApi, mpv: *mut mpv_handle, name: &str, value: &str) {
    if let (Ok(c_name), Ok(c_val)) = (CString::new(name), CString::new(value)) {
        let rc = unsafe { (api.set_property_string)(mpv, c_name.as_ptr(), c_val.as_ptr()) };
        if rc < 0 {
            tracing::warn!(property = name, error = %api.format_error(rc), "set_string failed");
        }
    }
}

fn get_flag(api: &MpvApi, mpv: *mut mpv_handle, name: &str) -> Option<bool> {
    let c_name = CString::new(name).ok()?;
    let mut val: c_int = 0;
    let rc = unsafe {
        (api.get_property)(
            mpv,
            c_name.as_ptr(),
            MPV_FORMAT_FLAG,
            (&mut val as *mut c_int).cast(),
        )
    };
    if rc < 0 { None } else { Some(val != 0) }
}

fn get_int64(api: &MpvApi, mpv: *mut mpv_handle, name: &str) -> Option<i64> {
    let c_name = CString::new(name).ok()?;
    let mut val: i64 = 0;
    let rc = unsafe {
        (api.get_property)(
            mpv,
            c_name.as_ptr(),
            MPV_FORMAT_INT64,
            (&mut val as *mut i64).cast(),
        )
    };
    if rc < 0 { None } else { Some(val) }
}

fn read_tracks(api: &MpvApi, mpv: *mut mpv_handle) -> Vec<TrackInfo> {
    let count = get_int64(api, mpv, "track-list/count").unwrap_or(0).max(0);
    let mut tracks = Vec::new();
    for i in 0..count {
        let Some(kind_str) = get_string(api, mpv, &format!("track-list/{i}/type")) else {
            continue;
        };
        let kind = match kind_str.as_str() {
            "audio" => TrackKind::Audio,
            "sub" => TrackKind::Subtitle,
            _ => continue,
        };
        let Some(id) = get_int64(api, mpv, &format!("track-list/{i}/id")) else {
            continue;
        };
        let title =
            get_string(api, mpv, &format!("track-list/{i}/title")).filter(|s| !s.is_empty());
        let lang = get_string(api, mpv, &format!("track-list/{i}/lang")).filter(|s| !s.is_empty());
        let codec =
            get_string(api, mpv, &format!("track-list/{i}/codec")).filter(|s| !s.is_empty());
        let selected = get_flag(api, mpv, &format!("track-list/{i}/selected")).unwrap_or(false);
        let external = get_flag(api, mpv, &format!("track-list/{i}/external")).unwrap_or(false);

        tracks.push(TrackInfo {
            id,
            kind,
            title,
            lang,
            codec,
            selected,
            external,
        });
    }
    tracks
}

fn get_double(api: &MpvApi, mpv: *mut mpv_handle, name: &str) -> Option<f64> {
    let c_name = CString::new(name).ok()?;
    let mut val: c_double = 0.0;
    let rc = unsafe {
        (api.get_property)(
            mpv,
            c_name.as_ptr(),
            MPV_FORMAT_DOUBLE,
            (&mut val as *mut c_double).cast(),
        )
    };
    if rc < 0 { None } else { Some(val) }
}

fn get_string(api: &MpvApi, mpv: *mut mpv_handle, name: &str) -> Option<String> {
    let c_name = CString::new(name).ok()?;
    let mut ptr: *mut std::ffi::c_char = ptr::null_mut();
    let rc = unsafe {
        (api.get_property)(
            mpv,
            c_name.as_ptr(),
            MPV_FORMAT_STRING,
            (&mut ptr as *mut *mut std::ffi::c_char).cast(),
        )
    };
    if rc < 0 || ptr.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe { (api.free)(ptr.cast()) };
    Some(s)
}

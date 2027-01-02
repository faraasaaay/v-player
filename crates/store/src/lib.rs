use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_RECENT_ITEMS: usize = 40;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("storage error: {0}")]
    Io(String),
}

/// Controls when the OS display sleep lock is held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SleepMode {
    /// Prevent display/system sleep while a video or stream is actively playing.
    #[default]
    WhilePlaying,
    /// Prevent display/system sleep whenever v-player is open.
    AlwaysOpen,
    /// Never block display/system sleep.
    Off,
}

/// High-level presets for demuxer caching and network latency.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CachePreset {
    /// Minimal buffering for live streams / IPTV.
    LowLatency,
    /// Balanced startup speed and smooth seeking.
    #[default]
    Balanced,
    /// Larger buffer for slower or unstable connections.
    Aggressive,
    /// User-customized cache parameters.
    Custom,
}

/// Controls `libmpv`'s `hr-seek` mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SeekPrecision {
    /// Fastest keyframe-aligned seeking.
    Fast,
    /// mpv default (exact on deliberate seeks, fast otherwise).
    #[default]
    Balanced,
    /// Always frame-exact seeking.
    Exact,
}

impl SeekPrecision {
    pub fn as_mpv(self) -> &'static str {
        match self {
            Self::Fast => "no",
            Self::Balanced => "default",
            Self::Exact => "yes",
        }
    }
}

pub const DEFAULT_ACCENT_COLOR: &str = "#D37918";

/// Controls the home screen recent media layout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecentViewMode {
    #[default]
    Grid,
    List,
}

/// Persisted application settings stored under `%APPDATA%\v-player\state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    // Appearance
    pub accent_color: String,
    pub recent_view_mode: RecentViewMode,

    // Playback
    pub volume: f64,
    pub muted: bool,
    pub volume_max: f64,
    pub volume_step: f64,
    pub default_speed: f64,
    pub remember_speed: bool,
    pub remember_position: bool,
    pub hwdec_enabled: bool,
    pub seek_step_secs: f64,
    pub controls_auto_hide_secs: u32,
    pub sleep_mode: SleepMode,

    // Subtitles
    pub auto_load_subtitles: bool,
    pub sub_scale: f64,
    pub sub_pos: u32,

    // Network & caching
    pub cache_preset: CachePreset,
    pub cache_enabled: bool,
    pub cache_max_mb: u32,
    pub cache_back_mb: u32,
    pub readahead_secs: u32,
    pub cache_pause: bool,
    pub cache_pause_initial: bool,
    pub cache_pause_wait_secs: f64,
    pub network_timeout_secs: u32,
    pub auto_reconnect: bool,
    pub max_stream_retries: u32,
    pub seek_precision: SeekPrecision,
    pub user_agent: String,
    pub referrer: String,

    // Updates & legacy placeholders
    pub auto_check_updates: bool,
    pub direct_connection: bool,
    pub max_cache_gb: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            accent_color: DEFAULT_ACCENT_COLOR.to_string(),
            recent_view_mode: RecentViewMode::Grid,

            volume: 100.0,
            muted: false,
            volume_max: 150.0,
            volume_step: 5.0,
            default_speed: 1.0,
            remember_speed: false,
            remember_position: true,
            hwdec_enabled: true,
            seek_step_secs: 5.0,
            controls_auto_hide_secs: 2,
            sleep_mode: SleepMode::WhilePlaying,

            auto_load_subtitles: true,
            sub_scale: 1.0,
            sub_pos: 96,

            cache_preset: CachePreset::Balanced,
            cache_enabled: true,
            cache_max_mb: 200,
            cache_back_mb: 100,
            readahead_secs: 20,
            cache_pause: true,
            cache_pause_initial: false,
            cache_pause_wait_secs: 1.0,
            network_timeout_secs: 15,
            auto_reconnect: true,
            max_stream_retries: 3,
            seek_precision: SeekPrecision::Balanced,
            user_agent: String::new(),
            referrer: String::new(),

            auto_check_updates: true,
            direct_connection: false,
            max_cache_gb: 5,
        }
    }
}

impl AppSettings {
    /// Applies one of the curated cache presets to the individual cache fields.
    pub fn apply_cache_preset(&mut self, preset: CachePreset) {
        self.cache_preset = preset;
        match preset {
            CachePreset::LowLatency => {
                self.cache_enabled = true;
                self.cache_max_mb = 50;
                self.cache_back_mb = 25;
                self.readahead_secs = 2;
                self.cache_pause = false;
                self.cache_pause_initial = false;
                self.cache_pause_wait_secs = 0.5;
                self.network_timeout_secs = 10;
                self.seek_precision = SeekPrecision::Fast;
            }
            CachePreset::Balanced => {
                self.cache_enabled = true;
                self.cache_max_mb = 200;
                self.cache_back_mb = 100;
                self.readahead_secs = 20;
                self.cache_pause = true;
                self.cache_pause_initial = false;
                self.cache_pause_wait_secs = 1.0;
                self.network_timeout_secs = 15;
                self.seek_precision = SeekPrecision::Balanced;
            }
            CachePreset::Aggressive => {
                self.cache_enabled = true;
                self.cache_max_mb = 500;
                self.cache_back_mb = 250;
                self.readahead_secs = 60;
                self.cache_pause = true;
                self.cache_pause_initial = true;
                self.cache_pause_wait_secs = 2.0;
                self.network_timeout_secs = 30;
                self.seek_precision = SeekPrecision::Balanced;
            }
            CachePreset::Custom => {}
        }
    }

    pub fn reset_cache_defaults(&mut self) {
        self.apply_cache_preset(CachePreset::Balanced);
        self.auto_reconnect = true;
        self.max_stream_retries = 3;
        self.user_agent.clear();
        self.referrer.clear();
    }
}

/// A recently opened local file or network stream with resume position.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentItem {
    pub source: String,
    pub title: String,
    pub is_stream: bool,
    pub pinned: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub last_played_unix: u64,
}

impl Default for RecentItem {
    fn default() -> Self {
        Self {
            source: String::new(),
            title: String::new(),
            is_stream: false,
            pinned: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            last_played_unix: 0,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreData {
    pub settings: AppSettings,
    pub recent: Vec<RecentItem>,
}

/// Lightweight local persistence backing settings and recent media/streams.
pub struct Store {
    path: PathBuf,
    data: StoreData,
}

impl Store {
    /// Loads existing state from `%APPDATA%\v-player\state.json`, falling back
    /// to sensible defaults if the file is missing or unreadable.
    pub fn load() -> Self {
        let path = default_store_path();
        let data = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<StoreData>(&raw).unwrap_or_default(),
            Err(_) => StoreData::default(),
        };
        Self { path, data }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn settings(&self) -> &AppSettings {
        &self.data.settings
    }

    pub fn settings_mut(&mut self) -> &mut AppSettings {
        &mut self.data.settings
    }

    pub fn recent(&self) -> &[RecentItem] {
        &self.data.recent
    }

    pub fn find_recent(&self, source: &str) -> Option<&RecentItem> {
        self.data.recent.iter().find(|item| item.source == source)
    }

    /// Inserts or moves `source` to the top of its pin group, keeping any
    /// previously saved resume position and pin state.
    pub fn record_recent(&mut self, source: &str, title: &str) -> Option<f64> {
        let prev = self
            .data
            .recent
            .iter()
            .find(|item| item.source == source)
            .map(|item| (item.position_secs, item.duration_secs, item.pinned));

        self.data.recent.retain(|item| item.source != source);
        let (position_secs, duration_secs, pinned) = prev.unwrap_or((0.0, 0.0, false));
        let entry = RecentItem {
            source: source.to_string(),
            title: title.to_string(),
            is_stream: is_stream_url(source),
            pinned,
            position_secs,
            duration_secs,
            last_played_unix: now_unix_secs(),
        };
        self.data.recent.insert(0, entry);
        self.sort_recent();
        self.data.recent.truncate(MAX_RECENT_ITEMS);
        let _ = self.save();
        prev.map(|(p, _, _)| p)
    }

    pub fn toggle_pin_recent(&mut self, source: &str) -> bool {
        let mut now_pinned = false;
        if let Some(item) = self.data.recent.iter_mut().find(|i| i.source == source) {
            item.pinned = !item.pinned;
            now_pinned = item.pinned;
        }
        self.sort_recent();
        let _ = self.save();
        now_pinned
    }

    pub fn update_progress(
        &mut self,
        source: &str,
        title: Option<&str>,
        position_secs: f64,
        duration_secs: f64,
    ) {
        if let Some(item) = self.data.recent.iter_mut().find(|i| i.source == source) {
            if let Some(t) = title
                && !t.is_empty()
            {
                item.title = t.to_string();
            }
            if position_secs.is_finite() && position_secs >= 0.0 {
                item.position_secs = position_secs;
            }
            if duration_secs.is_finite() && duration_secs > 0.0 {
                item.duration_secs = duration_secs;
            }
            item.last_played_unix = now_unix_secs();
        }
    }

    pub fn remove_recent(&mut self, source: &str) {
        self.data.recent.retain(|item| item.source != source);
        let _ = self.save();
    }

    pub fn clear_recent(&mut self) {
        self.data.recent.retain(|item| item.pinned);
        let _ = self.save();
    }

    pub fn clear_all_recent(&mut self) {
        self.data.recent.clear();
        let _ = self.save();
    }

    fn sort_recent(&mut self) {
        self.data.recent.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_played_unix.cmp(&a.last_played_unix))
        });
    }

    pub fn save(&self) -> Result<(), StoreError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| StoreError::Io(e.to_string()))?;
        }
        let json =
            serde_json::to_string_pretty(&self.data).map_err(|e| StoreError::Io(e.to_string()))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| StoreError::Io(e.to_string()))?;
        if let Err(err) = fs::rename(&tmp, &self.path) {
            // Windows rename fails if the destination exists in some edge cases;
            // fall back to direct write and clean up the temp file.
            let _ = fs::remove_file(&self.path);
            fs::rename(&tmp, &self.path).map_err(|_| StoreError::Io(err.to_string()))?;
        }
        Ok(())
    }
}

/// Returns `true` when `source` looks like a network stream rather than a local file path.
pub fn is_stream_url(source: &str) -> bool {
    let lower = source.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
        || lower.starts_with("rtmps://")
        || lower.starts_with("srt://")
        || lower.starts_with("mms://")
        || lower.starts_with("ftp://")
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_store_path() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("v-player").join("state.json");
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(home)
            .join(".config")
            .join("v-player")
            .join("state.json");
    }
    std::env::temp_dir().join("v-player-state.json")
}

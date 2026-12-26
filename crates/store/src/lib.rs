use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const MAX_RECENT_ITEMS: usize = 30;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("storage error: {0}")]
    Io(String),
}

/// Persisted application settings stored under `%APPDATA%\v-player\state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub volume: f64,
    pub muted: bool,
    pub default_speed: f64,
    pub remember_position: bool,
    pub auto_load_subtitles: bool,
    pub auto_check_updates: bool,
    pub hwdec_enabled: bool,
    pub seek_step_secs: f64,
    pub direct_connection: bool,
    pub max_cache_gb: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            volume: 100.0,
            muted: false,
            default_speed: 1.0,
            remember_position: true,
            auto_load_subtitles: true,
            auto_check_updates: true,
            hwdec_enabled: true,
            seek_step_secs: 5.0,
            direct_connection: false,
            max_cache_gb: 5,
        }
    }
}

/// A recently opened local file or network stream with resume position.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecentItem {
    pub source: String,
    pub title: String,
    pub is_stream: bool,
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

    /// Inserts or moves `source` to the top of the recent list, keeping any
    /// previously saved resume position when reopening the same item.
    pub fn record_recent(&mut self, source: &str, title: &str) -> Option<f64> {
        let prev_pos = self
            .data
            .recent
            .iter()
            .find(|item| item.source == source)
            .map(|item| (item.position_secs, item.duration_secs));

        self.data.recent.retain(|item| item.source != source);
        let (position_secs, duration_secs) = prev_pos.unwrap_or((0.0, 0.0));
        self.data.recent.insert(
            0,
            RecentItem {
                source: source.to_string(),
                title: title.to_string(),
                is_stream: is_stream_url(source),
                position_secs,
                duration_secs,
                last_played_unix: now_unix_secs(),
            },
        );
        self.data.recent.truncate(MAX_RECENT_ITEMS);
        let _ = self.save();
        prev_pos.map(|(p, _)| p)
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
        self.data.recent.clear();
        let _ = self.save();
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

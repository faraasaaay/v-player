use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("storage error: {0}")]
    Io(String),
}

/// Persisted application settings (backed by SQLite in Phase 1+).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub volume: f64,
    pub muted: bool,
    pub direct_connection: bool,
    pub max_cache_gb: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            volume: 100.0,
            muted: false,
            direct_connection: false,
            max_cache_gb: 5,
        }
    }
}

/// A recently opened file or URL with resume position.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentItem {
    pub source: String,
    pub title: String,
    pub position_secs: f64,
    pub duration_secs: f64,
}

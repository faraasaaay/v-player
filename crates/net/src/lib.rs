use thiserror::Error;

/// Errors raised by the local streaming proxy (Phase 3+).
#[derive(Debug, Error)]
pub enum NetError {
    #[error("proxy is not enabled in this build phase")]
    NotImplemented,
}

/// Configuration for the loopback range-request proxy.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub enabled: bool,
    pub max_connections: u8,
    pub max_cache_bytes: u64,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_connections: 6,
            max_cache_bytes: 5 * 1024 * 1024 * 1024,
        }
    }
}

/// A downloaded byte range normalized to `[0.0, 1.0]` for the seek bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CachedRange {
    pub start: f32,
    pub end: f32,
}

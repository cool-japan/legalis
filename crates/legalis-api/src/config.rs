//! Configuration management for the API server.

use std::env;

/// Response compression settings; see [`crate::compression`].
pub use crate::compression::{CompressionConfig, CompressionConfigError};

/// API server configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Host address to bind to
    pub host: String,
    /// Port to bind to
    pub port: u16,
    /// Enable structured logging
    pub structured_logging: bool,
    /// Log level (trace, debug, info, warn, error)
    pub log_level: String,
    /// CORS allowed origins (comma-separated)
    pub cors_origins: Option<String>,
    /// Maximum request body size in bytes
    pub max_body_size: usize,
    /// Request timeout in seconds
    pub request_timeout_secs: u64,
    /// Cache backend type (memory, redis)
    pub cache_backend: CacheBackend,
    /// Redis URL for cache (when using redis backend)
    pub redis_url: Option<String>,
    /// Default cache TTL in seconds
    pub cache_default_ttl: u64,
    /// Enable cache compression
    pub cache_compression: bool,
}

/// Cache backend type.
#[derive(Debug, Clone, PartialEq)]
pub enum CacheBackend {
    /// In-memory cache (default)
    Memory,
    /// Redis cache (requires redis-cache feature)
    Redis,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port: 3000,
            structured_logging: false,
            log_level: "info".to_string(),
            cors_origins: None,
            max_body_size: 10 * 1024 * 1024, // 10 MB
            request_timeout_secs: 30,
            cache_backend: CacheBackend::Memory,
            redis_url: None,
            cache_default_ttl: 300, // 5 minutes
            cache_compression: false,
        }
    }
}

impl Config {
    /// Load configuration from environment variables.
    ///
    /// Reads `LEGALIS_API_HOST`, `LEGALIS_API_PORT` and the other
    /// `LEGALIS_API_*` variables listed at [`Config::from_lookup`].
    pub fn from_env() -> Self {
        Self::from_lookup(|name| env::var(name).ok())
    }

    /// Returns the bind address.
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

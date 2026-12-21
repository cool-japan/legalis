//! [`Config::from_lookup`]: configuration from an injected variable lookup.

use crate::config::{CacheBackend, Config};

impl Config {
    /// Like [`Config::from_env`], but reads each variable through `lookup`
    /// instead of the process environment.
    ///
    /// Variables, in the order they are read: `LEGALIS_API_HOST`,
    /// `LEGALIS_API_PORT`, `LEGALIS_API_STRUCTURED_LOGGING`,
    /// `LEGALIS_API_LOG_LEVEL`, `LEGALIS_API_CORS_ORIGINS`,
    /// `LEGALIS_API_MAX_BODY_SIZE`, `LEGALIS_API_REQUEST_TIMEOUT`,
    /// `LEGALIS_API_CACHE_BACKEND`, `LEGALIS_API_REDIS_URL` (falling back to
    /// `REDIS_URL`), `LEGALIS_API_CACHE_TTL` and
    /// `LEGALIS_API_CACHE_COMPRESSION`. Unset variables, and numbers that do
    /// not parse, keep their defaults.
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut config = Self::default();

        if let Some(host) = lookup("LEGALIS_API_HOST") {
            config.host = host;
        }

        if let Some(port) = lookup("LEGALIS_API_PORT")
            && let Ok(p) = port.parse::<u16>()
        {
            config.port = p;
        }

        if let Some(structured) = lookup("LEGALIS_API_STRUCTURED_LOGGING") {
            config.structured_logging = structured.to_lowercase() == "true" || structured == "1";
        }

        if let Some(level) = lookup("LEGALIS_API_LOG_LEVEL") {
            config.log_level = level;
        }

        if let Some(origins) = lookup("LEGALIS_API_CORS_ORIGINS") {
            config.cors_origins = Some(origins);
        }

        if let Some(size) = lookup("LEGALIS_API_MAX_BODY_SIZE")
            && let Ok(s) = size.parse::<usize>()
        {
            config.max_body_size = s;
        }

        if let Some(timeout) = lookup("LEGALIS_API_REQUEST_TIMEOUT")
            && let Ok(t) = timeout.parse::<u64>()
        {
            config.request_timeout_secs = t;
        }

        // Cache configuration
        if let Some(backend) = lookup("LEGALIS_API_CACHE_BACKEND") {
            config.cache_backend = match backend.to_lowercase().as_str() {
                "redis" => CacheBackend::Redis,
                "memory" => CacheBackend::Memory,
                _ => CacheBackend::Memory,
            };
        }

        if let Some(url) = lookup("LEGALIS_API_REDIS_URL") {
            config.redis_url = Some(url);
        } else if let Some(url) = lookup("REDIS_URL") {
            // Also check standard REDIS_URL env var
            config.redis_url = Some(url);
        }

        if let Some(ttl) = lookup("LEGALIS_API_CACHE_TTL")
            && let Ok(t) = ttl.parse::<u64>()
        {
            config.cache_default_ttl = t;
        }

        if let Some(compression) = lookup("LEGALIS_API_CACHE_COMPRESSION") {
            config.cache_compression = compression.to_lowercase() == "true" || compression == "1";
        }

        config
    }
}

//! [`CompressionConfig`]: response compression settings and their environment
//! variables.

use std::fmt;

/// Environment variable that turns response compression on or off
/// (`true`/`1`/`yes`/`on` or `false`/`0`/`no`/`off`).
pub const ENV_ENABLED: &str = "LEGALIS_API_COMPRESSION";
/// Environment variable holding the DEFLATE-family compression level, `0..=9`.
pub const ENV_LEVEL: &str = "LEGALIS_API_COMPRESSION_LEVEL";
/// Environment variable holding the minimum body size, in bytes, that is
/// worth compressing.
pub const ENV_MIN_SIZE: &str = "LEGALIS_API_COMPRESSION_MIN_SIZE";

/// Highest accepted compression level (gzip / deflate).
pub const MAX_LEVEL: u8 = 9;

/// Settings for the response compression middleware
/// ([`ResponseCompressionLayer`](super::ResponseCompressionLayer)).
///
/// Build it with [`CompressionConfig::new`] (or [`Default`]) and the `with_*`
/// methods, or read it from the environment with
/// [`CompressionConfig::from_env`]:
///
/// | Variable | Default | Meaning |
/// |----------|---------|---------|
/// | `LEGALIS_API_COMPRESSION` | `true` | Compress responses at all |
/// | `LEGALIS_API_COMPRESSION_LEVEL` | `6` | gzip / deflate level, `0..=9` |
/// | `LEGALIS_API_COMPRESSION_MIN_SIZE` | `1024` | Bodies of known size below this many bytes are sent uncompressed |
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompressionConfig {
    /// Whether responses are compressed at all. When `false` the middleware
    /// passes every response through untouched (and adds no `Vary`).
    pub enabled: bool,
    /// gzip / deflate compression level, `0..=9` (default `6`).
    pub level: u8,
    /// Bodies whose exact size is known and smaller than this many bytes are
    /// sent uncompressed (default `1024`). Bodies of unknown size (streams)
    /// are always compressed when the client accepts it.
    pub min_size: u64,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            level: 6,
            min_size: 1024,
        }
    }
}

/// A compression setting in the environment could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompressionConfigError {
    /// The environment variable that holds the bad value.
    pub variable: &'static str,
    /// The value found.
    pub value: String,
    /// What was expected instead.
    pub expected: &'static str,
}

impl fmt::Display for CompressionConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid value {:?} for {}: expected {}",
            self.value, self.variable, self.expected
        )
    }
}

impl std::error::Error for CompressionConfigError {}

impl CompressionConfig {
    /// The default settings: enabled, level 6, minimum size 1024 bytes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Settings that turn compression off.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// Turn compression on or off.
    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Set the gzip / deflate level. Values above 9 are clamped to 9.
    #[must_use]
    pub fn with_level(mut self, level: u8) -> Self {
        self.level = level.min(MAX_LEVEL);
        self
    }

    /// Set the minimum body size, in bytes, worth compressing.
    #[must_use]
    pub fn with_min_size(mut self, min_size: u64) -> Self {
        self.min_size = min_size;
        self
    }

    /// Read the settings from the process environment (see the table in the
    /// type documentation). Unset variables keep their defaults; a variable
    /// that is set but cannot be parsed is an error rather than silently
    /// ignored.
    pub fn from_env() -> Result<Self, CompressionConfigError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Like [`from_env`](Self::from_env), but reads each variable through
    /// `lookup` instead of the process environment.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, CompressionConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut config = Self::default();
        if let Some(raw) = lookup(ENV_ENABLED) {
            config.enabled = parse_bool(&raw).ok_or_else(|| CompressionConfigError {
                variable: ENV_ENABLED,
                value: raw.clone(),
                expected: "true, false, 1, 0, yes, no, on or off",
            })?;
        }
        if let Some(raw) = lookup(ENV_LEVEL) {
            config.level = raw
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|level| *level <= MAX_LEVEL)
                .ok_or_else(|| CompressionConfigError {
                    variable: ENV_LEVEL,
                    value: raw.clone(),
                    expected: "an integer from 0 to 9",
                })?;
        }
        if let Some(raw) = lookup(ENV_MIN_SIZE) {
            config.min_size = raw
                .trim()
                .parse::<u64>()
                .map_err(|_| CompressionConfigError {
                    variable: ENV_MIN_SIZE,
                    value: raw.clone(),
                    expected: "a non-negative integer number of bytes",
                })?;
        }
        Ok(config)
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn defaults_when_nothing_is_set() {
        let config = CompressionConfig::from_lookup(|_| None);
        assert_eq!(config, Ok(CompressionConfig::default()));
        let config = CompressionConfig::default();
        assert!(config.enabled);
        assert_eq!(config.level, 6);
        assert_eq!(config.min_size, 1024);
    }

    #[test]
    fn reads_every_variable() {
        let config = CompressionConfig::from_lookup(lookup_from(&[
            (ENV_ENABLED, "off"),
            (ENV_LEVEL, " 9 "),
            (ENV_MIN_SIZE, "0"),
        ]));
        assert_eq!(
            config,
            Ok(CompressionConfig::new()
                .with_enabled(false)
                .with_level(9)
                .with_min_size(0))
        );
    }

    #[test]
    fn rejects_bad_values() {
        for (name, value) in [
            (ENV_ENABLED, "maybe"),
            (ENV_LEVEL, "10"),
            (ENV_LEVEL, "-1"),
            (ENV_LEVEL, "fast"),
            (ENV_MIN_SIZE, "1k"),
        ] {
            let err = CompressionConfig::from_lookup(lookup_from(&[(name, value)]));
            match err {
                Err(e) => {
                    assert_eq!(e.variable, name);
                    assert_eq!(e.value, value);
                    assert!(e.to_string().contains(name));
                }
                Ok(c) => panic!("{name}={value} should be rejected, got {c:?}"),
            }
        }
    }

    #[test]
    fn level_is_clamped_by_builder() {
        assert_eq!(CompressionConfig::new().with_level(42).level, MAX_LEVEL);
        assert!(!CompressionConfig::disabled().enabled);
    }
}

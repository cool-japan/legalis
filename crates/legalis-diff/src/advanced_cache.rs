//! A cache of diffs with one or two levels: in memory, in Redis, in memcached.
//!
//! [`CacheManager`] looks a diff up in the first level, then in the second one,
//! and writes to both. Which backend a level is, the configuration says; a
//! level whose server is not configured is an error, never replaced by memory.
//! [`RedisCache`] and [`MemcachedCache`] can be used on their own.
//!
//! Keys are the caller's. The key has to change with the content: use
//! [`crate::digests::pair_digest`] of the two statutes, not the id of a statute.
//!
//! # Servers
//!
//! What a cache server returns is not checked for who wrote it: anybody who
//! can write to the server can plant a diff. Connections without TLS to other
//! machines are refused unless they are allowed explicitly
//! ([`RedisCache::allow_plaintext`], [`MemcachedCache::allow_plaintext`]).
//! Operations on servers block the calling thread.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Effect, Statute};
//! use legalis_diff::advanced_cache::{CacheConfig, CacheManager};
//! use legalis_diff::{diff, digests::pair_digest};
//!
//! let old = Statute::new("law", "Old", Effect::grant("Benefit"));
//! let new = Statute::new("law", "New", Effect::grant("Benefit"));
//! let cache = CacheManager::new(CacheConfig::default());
//! let key = pair_digest(&old, &new)?;
//! assert!(cache.try_get(&key)?.is_none());
//! cache.try_put(&key, diff(&old, &new)?)?;
//! assert!(cache.try_get(&key)?.is_some());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod entry;
mod memcached;
mod memory;
mod redis;
#[cfg(test)]
mod tests;

pub use memcached::MemcachedCache;
pub use redis::RedisCache;

use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffResult, StatuteDiff};
use entry::Entry;
use legalis_core::clock::{Clock, SystemClock};
use memory::MemoryLevel;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Cache backend types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheBackend {
    /// In the memory of this process (default)
    InMemory,
    /// A Redis server ([`RedisCache`])
    Redis,
    /// Memcached servers ([`MemcachedCache`])
    Memcached,
}

/// Which entries a cache gives up, and when.
///
/// The size limit applies to levels in memory. A server evicts by its own
/// policy (`maxmemory-policy` of Redis); only [`Self::Ttl`] sends it a time to
/// live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvalidationStrategy {
    /// An entry is gone after the time to live. A full level gives up expired
    /// entries first, then the oldest one.
    Ttl,
    /// A full level gives up the entry that was not used for longest.
    Lru,
    /// A full level gives up the entry that was used least often.
    Lfu,
    /// Entries stay until they are invalidated; a full level gives up the
    /// oldest one.
    Manual,
    /// As [`Self::Manual`]. (Writes always go through to every level.)
    WriteThrough,
}

/// Configuration for the cache.
#[derive(Clone, Serialize, Deserialize)]
pub struct CacheConfig {
    /// Primary cache backend
    pub primary_backend: CacheBackend,
    /// Secondary cache backend (for multi-level caching)
    pub secondary_backend: Option<CacheBackend>,
    /// Invalidation strategy
    pub invalidation_strategy: InvalidationStrategy,
    /// Time-to-live in seconds (for TTL strategy); 0 keeps nothing
    pub ttl_seconds: u64,
    /// Maximum number of entries of a level in memory; 0 keeps nothing
    pub max_size: usize,
    /// Whether the cache keeps a list of wanted keys, for
    /// [`CacheManager::preload_with`]
    pub enable_preloading: bool,
    /// Address of the Redis server, `redis://` or `rediss://` (see
    /// [`RedisCache::new`])
    pub redis_url: Option<String>,
    /// Memcached servers, `host` or `host:port` (see [`MemcachedCache::new`])
    pub memcached_servers: Vec<String>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            primary_backend: CacheBackend::InMemory,
            secondary_backend: None,
            invalidation_strategy: InvalidationStrategy::Lru,
            ttl_seconds: 3600, // 1 hour
            max_size: 1000,
            enable_preloading: false,
            redis_url: None,
            memcached_servers: Vec::new(),
        }
    }
}

impl std::fmt::Debug for CacheConfig {
    /// The address of the Redis server is shown without its credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redis_url = self.redis_url.as_deref();
        f.debug_struct("CacheConfig")
            .field("primary_backend", &self.primary_backend)
            .field("secondary_backend", &self.secondary_backend)
            .field("invalidation_strategy", &self.invalidation_strategy)
            .field("ttl_seconds", &self.ttl_seconds)
            .field("max_size", &self.max_size)
            .field("enable_preloading", &self.enable_preloading)
            .field("redis_url", &redis_url.map(legalis_net::redact::redact_url))
            .field("memcached_servers", &self.memcached_servers)
            .finish()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every update leaves the data complete, so a panic elsewhere spoils none.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One level of a cache.
trait Level: Send + Sync + UnwindSafe + RefUnwindSafe {
    fn get(&self, key: &str) -> ServiceResult<Option<Entry>>;
    /// `ttl` is the time the entry has left, in seconds; `None` is no limit.
    fn put(&self, entry: &Entry, ttl: Option<u64>) -> ServiceResult<()>;
    fn delete(&self, key: &str) -> ServiceResult<()>;
    fn clear(&self) -> ServiceResult<()>;
    /// The number of entries; `None` where it is not known.
    fn len(&self) -> Option<usize>;
}

/// How often a key was asked for while it was not in the cache.
#[derive(Default)]
struct Wanted {
    misses: u64,
    /// Whether [`CacheManager::preload`] asked for it.
    asked: bool,
}

/// What [`CacheManager::preload_with`] did.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PreloadReport {
    /// The keys that are in the cache now.
    pub loaded: Vec<String>,
    /// The keys that could not be computed or stored, and why. They stay
    /// wanted.
    pub failed: Vec<(String, ServiceError)>,
}

/// A cache with one or two levels.
///
/// Clones share their entries.
///
/// # Examples
///
/// ```
/// use legalis_diff::advanced_cache::{CacheBackend, CacheConfig, CacheManager};
///
/// let manager = CacheManager::new(CacheConfig {
///     secondary_backend: Some(CacheBackend::Redis),
///     ..CacheConfig::default()
/// });
/// // A second level in Redis, and no address of a Redis server.
/// assert!(manager.try_get("key").is_err_and(|err| err.is_not_configured()));
/// ```
#[derive(Clone)]
pub struct CacheManager {
    config: CacheConfig,
    clock: Arc<dyn Clock>,
    primary: Arc<dyn Level>,
    secondary: Option<Arc<dyn Level>>,
    wanted: Arc<Mutex<HashMap<String, Wanted>>>,
    last_failure: Arc<Mutex<Option<String>>>,
}

impl CacheManager {
    /// Creates a cache as configured. No server is contacted before the first
    /// operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::advanced_cache::{CacheManager, CacheConfig, CacheBackend};
    ///
    /// let mut config = CacheConfig::default();
    /// config.primary_backend = CacheBackend::InMemory;
    /// config.max_size = 500;
    ///
    /// let manager = CacheManager::new(config);
    /// ```
    pub fn new(config: CacheConfig) -> Self {
        let level = |backend| -> Arc<dyn Level> {
            match backend {
                CacheBackend::InMemory => Arc::new(MemoryLevel::new(&config)),
                CacheBackend::Redis => Arc::new(RedisCache::new(
                    config.redis_url.as_deref().unwrap_or_default(),
                )),
                CacheBackend::Memcached => {
                    Arc::new(MemcachedCache::new(config.memcached_servers.clone()))
                }
            }
        };
        Self {
            clock: Arc::new(SystemClock),
            primary: level(config.primary_backend),
            secondary: config.secondary_backend.map(level),
            wanted: Arc::default(),
            last_failure: Arc::default(),
            config,
        }
    }

    /// Reads the time, for the time to live, from `clock`.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Uses `cache` for the levels that are in Redis, instead of one made from
    /// the address in the configuration.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when no level is configured to be in
    /// Redis.
    pub fn with_redis(self, cache: RedisCache) -> ServiceResult<Self> {
        self.with_level(CacheBackend::Redis, Arc::new(cache))
    }

    /// Uses `cache` for the levels that are in memcached, instead of one made
    /// from the servers in the configuration.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when no level is configured to be in
    /// memcached.
    pub fn with_memcached(self, cache: MemcachedCache) -> ServiceResult<Self> {
        self.with_level(CacheBackend::Memcached, Arc::new(cache))
    }

    fn with_level(mut self, backend: CacheBackend, level: Arc<dyn Level>) -> ServiceResult<Self> {
        let first = self.config.primary_backend == backend;
        let second = self.config.secondary_backend == Some(backend);
        if !first && !second {
            return Err(ServiceError::invalid(format!(
                "no level of the cache is configured to be {backend:?}"
            )));
        }
        if first {
            self.primary = level.clone();
        }
        if second {
            self.secondary = Some(level);
        }
        Ok(self)
    }

    fn levels(&self) -> impl Iterator<Item = &Arc<dyn Level>> {
        [&self.primary].into_iter().chain(&self.secondary)
    }

    /// How long an entry may still be used; `Some(0)` is not at all.
    fn time_left(&self, stored_at: i64) -> Option<u64> {
        (self.config.invalidation_strategy == InvalidationStrategy::Ttl).then(|| {
            let age = self.clock.unix_seconds().saturating_sub(stored_at);
            // The clocks of two machines may differ: an entry from the future
            // is new.
            let age = u64::try_from(age).unwrap_or(0);
            self.config.ttl_seconds.saturating_sub(age)
        })
    }

    fn note<T>(&self, result: ServiceResult<T>) -> ServiceResult<T> {
        if let Err(err) = &result {
            *lock(&self.last_failure) = Some(err.to_string());
        }
        result
    }

    /// The last failure of a level, including those that did not fail the
    /// operation as a whole (a diff was found in the other level, or could not
    /// be copied to the first one). It is kept until the next one.
    #[must_use]
    pub fn last_failure(&self) -> Option<String> {
        lock(&self.last_failure).clone()
    }

    /// Looks a diff up. One that is found in the second level is copied to the
    /// first one.
    ///
    /// # Errors
    ///
    /// When a level fails and the other one does not have the diff:
    /// [`ServiceError::NotConfigured`] for a level without a server,
    /// [`ServiceError::Integrity`] for an entry that cannot be read, network
    /// failures.
    pub fn try_get(&self, key: &str) -> ServiceResult<Option<StatuteDiff>> {
        let found = self.find(key)?;
        if found.is_none() {
            self.want(key, false);
        }
        Ok(found)
    }

    fn find(&self, key: &str) -> ServiceResult<Option<StatuteDiff>> {
        let mut failure = None;
        for (at, level) in self.levels().enumerate() {
            let entry = match self.note(level.get(key)) {
                Ok(Some(entry)) => entry,
                Ok(None) => continue,
                Err(err) => {
                    failure = Some(failure.unwrap_or(err));
                    continue;
                }
            };
            let left = self.time_left(entry.stored_at);
            if left == Some(0) {
                // Noted; an entry that is too old is not used in any case.
                let _ = self.note(level.delete(key));
                continue;
            }
            if at > 0 {
                let _ = self.note(self.primary.put(&entry, left));
            }
            return Ok(Some(entry.diff));
        }
        failure.map_or(Ok(None), Err)
    }

    /// Stores a diff in every level.
    ///
    /// # Errors
    ///
    /// The first failure; the other level has the diff then, and the one that
    /// failed may still have an older one for this key. As
    /// [`Self::try_get`], and what the server refuses (memcached: values over
    /// 1 MiB).
    pub fn try_put(&self, key: &str, diff: StatuteDiff) -> ServiceResult<()> {
        let entry = Entry::new(key, self.clock.unix_seconds(), diff);
        let left = self.time_left(entry.stored_at);
        let result = if left == Some(0) {
            Ok(())
        } else {
            self.on_every_level(|level| level.put(&entry, left))
        };
        if result.is_ok() {
            lock(&self.wanted).remove(key);
        }
        result
    }

    /// Removes a diff from every level.
    ///
    /// # Errors
    ///
    /// The first failure. The diff may still be in the level that failed, and
    /// be found there again.
    pub fn try_invalidate(&self, key: &str) -> ServiceResult<()> {
        self.on_every_level(|level| level.delete(key))
    }

    /// Removes all diffs of this cache from every level. What other
    /// applications keep on the same servers is left alone.
    ///
    /// # Errors
    ///
    /// As [`Self::try_invalidate`].
    pub fn try_invalidate_all(&self) -> ServiceResult<()> {
        self.on_every_level(|level| level.clear())
    }

    /// Every level gets its turn, whatever happened to the one before.
    fn on_every_level(
        &self,
        operation: impl Fn(&dyn Level) -> ServiceResult<()>,
    ) -> ServiceResult<()> {
        let mut result = Ok(());
        for level in self.levels() {
            let outcome = self.note(operation(level.as_ref()));
            result = result.and(outcome);
        }
        result
    }

    /// Notes that a key is wanted.
    fn want(&self, key: &str, asked: bool) {
        if !self.config.enable_preloading {
            return;
        }
        let mut wanted = lock(&self.wanted);
        let limit = self.config.max_size.saturating_mul(4).max(64);
        if wanted.len() >= limit && !wanted.contains_key(key) {
            // The list has to end somewhere: forget what was wanted least.
            let least = wanted
                .iter()
                .min_by(|a, b| (a.1.asked, a.1.misses, a.0).cmp(&(b.1.asked, b.1.misses, b.0)))
                .map(|(key, _)| key.clone());
            if let Some(least) = least {
                wanted.remove(&least);
            }
        }
        let entry = wanted.entry(key.to_string()).or_default();
        entry.asked |= asked;
        entry.misses += u64::from(!asked);
    }

    /// Copies diffs from the second level to the first one, so that they are at
    /// hand when they are needed. Keys that no level has are noted as wanted:
    /// [`Self::preload_with`] computes them.
    ///
    /// Does nothing unless preloading is enabled in the configuration. Failures
    /// are in [`Self::last_failure`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::advanced_cache::{CacheManager, CacheConfig};
    ///
    /// let mut config = CacheConfig::default();
    /// config.enable_preloading = true;
    /// let manager = CacheManager::new(config);
    ///
    /// manager.preload(vec!["statute-1".to_string(), "statute-2".to_string()]);
    /// assert_eq!(manager.wanted(), ["statute-1", "statute-2"]);
    /// ```
    pub fn preload(&self, keys: Vec<String>) {
        if !self.config.enable_preloading {
            return;
        }
        for key in keys {
            if !matches!(self.find(&key), Ok(Some(_))) {
                self.want(&key, true);
            }
        }
    }

    /// The keys that were asked for and are not in the cache: those of
    /// [`Self::preload`] first, then by how often [`Self::try_get`] missed them.
    /// Empty unless preloading is enabled.
    #[must_use]
    pub fn wanted(&self) -> Vec<String> {
        let wanted = lock(&self.wanted);
        let mut list: Vec<_> = wanted.iter().collect();
        list.sort_by(|a, b| {
            (b.1.asked, b.1.misses)
                .cmp(&(a.1.asked, a.1.misses))
                .then_with(|| a.0.cmp(b.0))
        });
        list.into_iter().map(|(key, _)| key.clone()).collect()
    }

    /// Computes the diffs of the [wanted](Self::wanted) keys, several at a
    /// time, and stores them: the most wanted ones, as many as the cache holds
    /// in memory.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] unless preloading is enabled in the
    /// configuration. A key that fails does not stop the others; it is in the
    /// report.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Effect, Statute};
    /// use legalis_diff::advanced_cache::{CacheConfig, CacheManager};
    ///
    /// let cache = CacheManager::new(CacheConfig {
    ///     enable_preloading: true,
    ///     ..CacheConfig::default()
    /// });
    /// let version = |title: &str| Statute::new("law", title, Effect::grant("Benefit"));
    /// cache.preload(vec!["2024".to_string()]);
    /// let report = cache.preload_with(|key| {
    ///     legalis_diff::diff(&version("first"), &version(key))
    /// })?;
    /// assert_eq!(report.loaded, ["2024"]);
    /// assert!(cache.try_get("2024")?.is_some());
    /// # Ok::<(), legalis_diff::service_error::ServiceError>(())
    /// ```
    pub fn preload_with<F>(&self, load: F) -> ServiceResult<PreloadReport>
    where
        F: Fn(&str) -> DiffResult<StatuteDiff> + Sync,
    {
        if !self.config.enable_preloading {
            return Err(ServiceError::not_configured(
                "preloading (`enable_preloading` of the cache)",
            ));
        }
        let mut keys = self.wanted();
        keys.truncate(self.config.max_size);
        let loaded: Vec<_> = keys
            .into_par_iter()
            .map(|key| {
                let diff = load(&key);
                (key, diff)
            })
            .collect();
        let mut report = PreloadReport::default();
        for (key, diff) in loaded {
            match diff
                .map_err(ServiceError::from)
                .and_then(|diff| self.try_put(&key, diff))
            {
                Ok(()) => report.loaded.push(key),
                Err(err) => report.failed.push((key, err)),
            }
        }
        Ok(report)
    }

    /// Gets a diff from the cache. A failure looks like a miss.
    #[deprecated(
        since = "0.1.7",
        note = "does not tell a failure from a miss; use `try_get`"
    )]
    pub fn get(&self, key: &str) -> Option<StatuteDiff> {
        self.try_get(key).ok().flatten()
    }

    /// Puts a diff into the cache. A failure is only in
    /// [`Self::last_failure`].
    #[deprecated(since = "0.1.7", note = "does not report failures; use `try_put`")]
    pub fn put(&self, key: &str, diff: StatuteDiff) {
        let _ = self.try_put(key, diff);
    }

    /// Invalidates a cache entry. A failure, after which the entry may still
    /// be found, is only in [`Self::last_failure`].
    #[deprecated(
        since = "0.1.7",
        note = "does not report failures; use `try_invalidate`"
    )]
    pub fn invalidate(&self, key: &str) {
        let _ = self.try_invalidate(key);
    }

    /// Invalidates all cache entries. A failure, after which entries may still
    /// be found, is only in [`Self::last_failure`].
    #[deprecated(
        since = "0.1.7",
        note = "does not report failures; use `try_invalidate_all`"
    )]
    pub fn invalidate_all(&self) {
        let _ = self.try_invalidate_all();
    }

    /// Gets cache statistics. The entries on a server are not counted: the size
    /// of such a level is given as 0.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::advanced_cache::{CacheManager, CacheConfig};
    ///
    /// let manager = CacheManager::new(CacheConfig::default());
    /// let stats = manager.stats();
    /// assert_eq!(stats.primary_size, 0);
    /// ```
    pub fn stats(&self) -> CacheStats {
        let secondary = self.secondary.as_ref().and_then(|level| level.len());
        CacheStats {
            primary_size: self.primary.len().unwrap_or(0),
            secondary_size: secondary.unwrap_or(0),
            max_size: self.config.max_size,
            backend: self.config.primary_backend,
            invalidation_strategy: self.config.invalidation_strategy,
        }
    }
}

/// Cache statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    /// Number of entries in the first level, if it is in memory
    pub primary_size: usize,
    /// Number of entries in the second level, if it is in memory
    pub secondary_size: usize,
    /// Maximum cache size
    pub max_size: usize,
    /// Backend of the first level
    pub backend: CacheBackend,
    /// Invalidation strategy
    pub invalidation_strategy: InvalidationStrategy,
}

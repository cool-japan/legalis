//! Diffs in a Redis server.

use super::Level;
use super::entry::Entry;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffResult, StatuteDiff};
use legalis_core::clock::{Clock, SystemClock};
#[cfg(feature = "redis-cache")]
use {
    crate::endpoint::is_loopback,
    crate::runtime::Connected,
    legalis_net::TlsOptions,
    legalis_net::redis::{RedisClient, ScanOptions, SetOptions, glob_escape},
    std::panic::AssertUnwindSafe,
    std::time::Duration,
};

/// A cache of diffs in a Redis server (cargo feature `redis-cache`; without
/// it every operation is [`ServiceError::Unsupported`]).
///
/// A diff is stored under `{namespace}:{key}`. The connection is made by the
/// first operation and kept. Operations block the calling thread, for 5
/// seconds at most for each command.
///
/// # Examples
///
/// ```no_run
/// use legalis_diff::advanced_cache::RedisCache;
/// # let diff: legalis_diff::StatuteDiff = todo!();
///
/// let cache = RedisCache::new("rediss://:password@redis.example:6380/0")
///     .with_namespace("my_app");
/// cache.put("key", diff, 3600)?;
/// assert!(cache.get("key")?.is_some());
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
pub struct RedisCache {
    url: String,
    namespace: String,
    allow_plaintext: bool,
    #[cfg(feature = "redis-cache")]
    tls: Option<AssertUnwindSafe<TlsOptions>>,
    #[cfg(feature = "redis-cache")]
    connected: Connected<RedisClient>,
}

impl std::fmt::Debug for RedisCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisCache")
            .field("url", &legalis_net::redact::redact_url(&self.url))
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}

impl RedisCache {
    /// A cache in the server at
    /// `redis://[[user]:password@]host[:port][/database]`; `rediss://` is a
    /// connection with TLS.
    ///
    /// The address is checked by the first operation. An empty one is
    /// [`ServiceError::NotConfigured`].
    pub fn new(connection_string: &str) -> Self {
        Self {
            url: connection_string.to_string(),
            namespace: "legalis_diff".to_string(),
            allow_plaintext: false,
            #[cfg(feature = "redis-cache")]
            tls: None,
            #[cfg(feature = "redis-cache")]
            connected: Connected::default(),
        }
    }

    /// Sets a custom namespace for keys.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::advanced_cache::RedisCache;
    ///
    /// let cache = RedisCache::new("redis://localhost:6379")
    ///     .with_namespace("my_app");
    /// ```
    pub fn with_namespace(mut self, namespace: &str) -> Self {
        self.namespace = namespace.to_string();
        self
    }

    /// Allows connections without TLS (`redis://`) to other machines. Diffs,
    /// and the password, then cross the network as they are, and can be
    /// changed on the way: only for a network that is protected by other means.
    #[must_use]
    pub fn allow_plaintext(mut self, allow: bool) -> Self {
        self.allow_plaintext = allow;
        self
    }

    /// TLS settings for a `rediss://` address, for example a private
    /// certificate authority.
    #[cfg(feature = "redis-cache")]
    #[must_use]
    pub fn with_tls_options(mut self, options: TlsOptions) -> Self {
        self.tls = Some(AssertUnwindSafe(options));
        self
    }

    /// Gets a diff.
    ///
    /// # Errors
    ///
    /// Not configured ([`crate::DiffError::is_not_configured`]) without an
    /// address; [`crate::DiffError::ChainIntegrity`] for an entry that is not
    /// one of this cache; network failures and refusals of the server.
    pub fn get(&self, key: &str) -> DiffResult<Option<StatuteDiff>> {
        Ok(Level::get(self, key)?.map(|entry| entry.diff))
    }

    /// Puts a diff, for `ttl` seconds; 0 is no limit. It returns when the
    /// server has confirmed it.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn put(&self, key: &str, value: StatuteDiff, ttl: u64) -> DiffResult<()> {
        let entry = Entry::new(key, SystemClock.unix_seconds(), value);
        Ok(Level::put(self, &entry, (ttl > 0).then_some(ttl))?)
    }

    /// Deletes a diff. One that is not there is no error.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn delete(&self, key: &str) -> DiffResult<()> {
        Ok(Level::delete(self, key)?)
    }

    /// Deletes all diffs of this namespace.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn clear(&self) -> DiffResult<()> {
        Ok(Level::clear(self)?)
    }
}

#[cfg(feature = "redis-cache")]
impl RedisCache {
    fn connect(&self) -> ServiceResult<RedisClient> {
        if self.url.trim().is_empty() {
            return Err(ServiceError::not_configured("address of the Redis server"));
        }
        // Checks the address, and that TLS goes with `rediss`.
        let mut builder = RedisClient::builder_from_url(&self.url)?;
        let encrypted = self
            .url
            .get(..9)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("rediss://"));
        if encrypted {
            if let Some(options) = &self.tls {
                builder = builder.tls(options.0.clone());
            }
        } else {
            if self.tls.is_some() {
                return Err(ServiceError::invalid(
                    "TLS settings for a Redis address that is not rediss://",
                ));
            }
            builder = builder.allow_auth_without_tls(true);
        }
        let client = builder.build()?;
        // The address as the client understands it, without credentials.
        if !encrypted && !self.allow_plaintext && !is_loopback(client.target()) {
            return Err(ServiceError::invalid(
                "the Redis server is another machine and the address is not rediss://; \
                 see `RedisCache::allow_plaintext`",
            ));
        }
        Ok(client)
    }

    /// The namespace never contains the separator, so that no key of another
    /// one begins with it.
    fn prefix(&self) -> String {
        let namespace = self.namespace.replace('%', "%25").replace(':', "%3A");
        format!("{namespace}:")
    }
}

#[cfg(feature = "redis-cache")]
impl Level for RedisCache {
    fn get(&self, key: &str) -> ServiceResult<Option<Entry>> {
        let name = self.prefix() + key;
        let value = self.connected.run(
            || self.connect(),
            |redis| async move { Ok(redis.get(name).await?) },
        )?;
        value.map(|bytes| Entry::decode(key, &bytes)).transpose()
    }

    fn put(&self, entry: &Entry, ttl: Option<u64>) -> ServiceResult<()> {
        let name = self.prefix() + entry.key.as_str();
        let value = entry.encode()?;
        let options = match ttl {
            Some(seconds) => SetOptions::new().ex(Duration::from_secs(seconds)),
            None => SetOptions::new(),
        };
        let stored = self.connected.run(
            || self.connect(),
            |redis| async move { Ok(redis.set(name, value, options).await?) },
        )?;
        if stored {
            Ok(())
        } else {
            Err(ServiceError::Unavailable(
                "the Redis server did not store the diff".to_string(),
            ))
        }
    }

    fn delete(&self, key: &str) -> ServiceResult<()> {
        let name = self.prefix() + key;
        self.connected.run(
            || self.connect(),
            |redis| async move {
                redis.del(&[name]).await?;
                Ok(())
            },
        )
    }

    fn clear(&self) -> ServiceResult<()> {
        let pattern = glob_escape(&self.prefix()) + "*";
        self.connected.run(
            || self.connect(),
            |redis| async move {
                let options = ScanOptions::new().pattern(pattern).count(500);
                let mut cursor = 0;
                loop {
                    let page = redis.scan(cursor, &options).await?;
                    if !page.keys().is_empty() {
                        redis.del(page.keys()).await?;
                    }
                    if page.is_last() {
                        return Ok(());
                    }
                    cursor = page.cursor();
                }
            },
        )
    }

    fn len(&self) -> Option<usize> {
        None
    }
}

#[cfg(not(feature = "redis-cache"))]
impl RedisCache {
    fn unsupported<T>(&self) -> ServiceResult<T> {
        let _ = self.allow_plaintext;
        Err(ServiceError::unsupported(
            "Redis (cargo feature `redis-cache` of legalis-diff)",
        ))
    }
}

#[cfg(not(feature = "redis-cache"))]
impl Level for RedisCache {
    fn get(&self, _key: &str) -> ServiceResult<Option<Entry>> {
        self.unsupported()
    }

    fn put(&self, _entry: &Entry, _ttl: Option<u64>) -> ServiceResult<()> {
        self.unsupported()
    }

    fn delete(&self, _key: &str) -> ServiceResult<()> {
        self.unsupported()
    }

    fn clear(&self) -> ServiceResult<()> {
        self.unsupported()
    }

    fn len(&self) -> Option<usize> {
        None
    }
}

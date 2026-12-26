//! Diffs in memcached servers.

use super::Level;
use super::entry::Entry;
use crate::endpoint::is_loopback_host;
use crate::hashing::{sha256_parts, sha256_words};
use crate::runtime::Connected;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffResult, StatuteDiff};
use legalis_core::clock::{Clock, SystemClock};
use legalis_net::TlsOptions;
use legalis_net::memcached::{DEFAULT_PORT, Expiry, MemcachedClient, StoreOptions};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// First part of everything that is hashed here.
const NAMES: &[u8] = b"legalis/diff/memcached/v1";

/// A cache of diffs in memcached servers.
///
/// # Keys
///
/// memcached takes keys of up to 250 bytes without blanks, so a diff is stored
/// under a hash of its namespace and key. The key itself is in the value and
/// checked when it is read.
///
/// memcached cannot list its keys either. So a namespace has a generation, a
/// random number under a key of its own, that is part of every hash.
/// [`Self::clear`] replaces it, and nothing stored before is found any more. If
/// the server evicts it, the namespace is empty.
///
/// # Several servers
///
/// Every key belongs to one server, the one with the highest hash of server
/// and key (rendezvous hashing, Thaler and Ravishankar 1998): when a server is
/// added or removed, only its own keys move. A server that does not answer is
/// an error for its keys; they are not sent elsewhere. All users of a namespace
/// have to list the same servers, written in the same way.
///
/// # Examples
///
/// ```no_run
/// use legalis_diff::advanced_cache::MemcachedCache;
/// # let diff: legalis_diff::StatuteDiff = todo!();
///
/// let cache = MemcachedCache::new(vec!["localhost:11211".to_string()]);
/// cache.put("key", diff, 3600)?;
/// assert!(cache.get("key")?.is_some());
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
pub struct MemcachedCache {
    servers: Vec<String>,
    namespace: String,
    allow_plaintext: bool,
    tls: Option<AssertUnwindSafe<TlsOptions>>,
    connected: Connected<Arc<Servers>>,
}

impl std::fmt::Debug for MemcachedCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemcachedCache")
            .field("servers", &self.servers)
            .field("namespace", &self.namespace)
            .finish_non_exhaustive()
    }
}

impl MemcachedCache {
    /// A cache in the given servers: `host`, `host:port` or `[address]:port`.
    ///
    /// The names are checked by the first operation. An empty list is
    /// [`ServiceError::NotConfigured`].
    pub fn new(servers: Vec<String>) -> Self {
        Self {
            servers,
            namespace: "legalis_diff".to_string(),
            allow_plaintext: false,
            tls: None,
            connected: Connected::default(),
        }
    }

    /// Sets a custom namespace for keys.
    #[must_use]
    pub fn with_namespace(mut self, namespace: &str) -> Self {
        self.namespace = namespace.to_string();
        self
    }

    /// Allows connections without TLS to other machines. Diffs then cross the
    /// network as they are, and can be changed on the way: only for a network
    /// that is protected by other means.
    #[must_use]
    pub fn allow_plaintext(mut self, allow: bool) -> Self {
        self.allow_plaintext = allow;
        self
    }

    /// Connects to all servers with TLS.
    #[must_use]
    pub fn with_tls_options(mut self, options: TlsOptions) -> Self {
        self.tls = Some(AssertUnwindSafe(options));
        self
    }

    /// Gets a diff.
    ///
    /// # Errors
    ///
    /// Not configured ([`crate::DiffError::is_not_configured`]) without a
    /// server; [`crate::DiffError::ChainIntegrity`] for an entry that is not
    /// one of this cache; network failures and refusals of the server.
    pub fn get(&self, key: &str) -> DiffResult<Option<StatuteDiff>> {
        Ok(Level::get(self, key)?.map(|entry| entry.diff))
    }

    /// Puts a diff, for `ttl` seconds; 0 is no limit. It returns when the
    /// server has confirmed it.
    ///
    /// # Errors
    ///
    /// As [`Self::get`], and for a diff of more than 1 MiB.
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

    /// Makes all diffs of this namespace unreachable. The servers evict them in
    /// time.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub fn clear(&self) -> DiffResult<()> {
        Ok(Level::clear(self)?)
    }

    fn connect(&self) -> ServiceResult<Arc<Servers>> {
        let mut servers: Vec<(String, MemcachedClient)> = Vec::new();
        for name in &self.servers {
            let (host, port) = address(name)?;
            if self.tls.is_none() && !self.allow_plaintext && !is_loopback_host(&host) {
                return Err(ServiceError::invalid(format!(
                    "the memcached server {name:?} is another machine and there is no TLS; \
                     see `MemcachedCache::allow_plaintext`"
                )));
            }
            let mut builder = MemcachedClient::builder(host, port);
            if let Some(options) = &self.tls {
                builder = builder.tls(options.0.clone());
            }
            if !servers.iter().any(|(known, _)| known == name) {
                servers.push((name.clone(), builder.build()?));
            }
        }
        if servers.is_empty() {
            return Err(ServiceError::not_configured("memcached servers"));
        }
        Ok(Arc::new(Servers {
            servers,
            namespace: self.namespace.clone(),
        }))
    }
}

/// Host and port of a server.
fn address(server: &str) -> ServiceResult<(String, u16)> {
    let malformed = || {
        ServiceError::invalid(format!(
            "{server:?} is not the address of a memcached server"
        ))
    };
    let (host, port) = match server.strip_prefix('[') {
        Some(rest) => {
            let (host, port) = rest.split_once(']').ok_or_else(malformed)?;
            let port = match port {
                "" => None,
                port => Some(port.strip_prefix(':').ok_or_else(malformed)?),
            };
            (host, port)
        }
        None => match server.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (server, None),
        },
    };
    let port = match port {
        Some(port) => port.parse().map_err(|_| malformed())?,
        None => DEFAULT_PORT,
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || "/@[]".contains(c)) {
        return Err(malformed());
    }
    Ok((host.to_string(), port))
}

struct Servers {
    /// At least one.
    servers: Vec<(String, MemcachedClient)>,
    namespace: String,
}

impl Servers {
    fn server(&self, key: &str) -> ServiceResult<&MemcachedClient> {
        self.servers
            .iter()
            .max_by_key(|(name, _)| sha256_words(&[NAMES, name.as_bytes(), key.as_bytes()]))
            .map(|(_, client)| client)
            .ok_or_else(|| ServiceError::not_configured("memcached servers"))
    }

    fn generation_key(&self) -> String {
        let hash = sha256_parts(&[NAMES, b"generation", self.namespace.as_bytes()]);
        format!("legalis-diff:generation:{hash}")
    }

    fn entry_key(&self, generation: &[u8], key: &str) -> String {
        let namespace = self.namespace.as_bytes();
        let hash = sha256_parts(&[NAMES, b"entry", namespace, generation, key.as_bytes()]);
        format!("legalis-diff:{hash}")
    }

    async fn generation(&self) -> ServiceResult<Option<Vec<u8>>> {
        let key = self.generation_key();
        let found = self.server(&key)?.get(&key).await?;
        Ok(found.map(|item| item.into_value()))
    }

    async fn generation_or_new(&self) -> ServiceResult<Vec<u8>> {
        if let Some(generation) = self.generation().await? {
            return Ok(generation);
        }
        let key = self.generation_key();
        let new = Uuid::new_v4().to_string().into_bytes();
        if self
            .server(&key)?
            .add(&key, &new, StoreOptions::new())
            .await?
        {
            return Ok(new);
        }
        // Somebody else was faster.
        self.generation().await?.ok_or_else(|| {
            ServiceError::Unavailable("the memcached server does not keep its keys".to_string())
        })
    }
}

impl Level for MemcachedCache {
    fn get(&self, key: &str) -> ServiceResult<Option<Entry>> {
        let name = key.to_string();
        let value = self.connected.run(
            || self.connect(),
            |servers| async move {
                let Some(generation) = servers.generation().await? else {
                    return Ok(None);
                };
                let name = servers.entry_key(&generation, &name);
                Ok(servers.server(&name)?.get(&name).await?)
            },
        )?;
        value
            .map(|item| Entry::decode(key, item.value()))
            .transpose()
    }

    fn put(&self, entry: &Entry, ttl: Option<u64>) -> ServiceResult<()> {
        let name = entry.key.clone();
        let value = entry.encode()?;
        let expiry = ttl.map_or(Expiry::Never, |s| Expiry::After(Duration::from_secs(s)));
        self.connected.run(
            || self.connect(),
            |servers| async move {
                let generation = servers.generation_or_new().await?;
                let name = servers.entry_key(&generation, &name);
                let options = StoreOptions::new().expiry(expiry);
                Ok(servers.server(&name)?.set(&name, &value, options).await?)
            },
        )
    }

    fn delete(&self, key: &str) -> ServiceResult<()> {
        let name = key.to_string();
        self.connected.run(
            || self.connect(),
            |servers| async move {
                if let Some(generation) = servers.generation().await? {
                    let name = servers.entry_key(&generation, &name);
                    servers.server(&name)?.delete(&name).await?;
                }
                Ok(())
            },
        )
    }

    fn clear(&self) -> ServiceResult<()> {
        self.connected.run(
            || self.connect(),
            |servers| async move {
                let key = servers.generation_key();
                let new = Uuid::new_v4().to_string();
                let options = StoreOptions::new();
                Ok(servers
                    .server(&key)?
                    .set(&key, new.as_bytes(), options)
                    .await?)
            },
        )
    }

    fn len(&self) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_named_by_host_and_port() {
        let read = |server| address(server).ok();
        let is = |host: &str, port| Some((host.to_string(), port));
        assert_eq!(read("localhost"), is("localhost", 11211));
        assert_eq!(read("10.0.0.7:11300"), is("10.0.0.7", 11300));
        assert_eq!(read("[::1]:7"), is("::1", 7));
        assert_eq!(read("[::1]"), is("::1", 11211));
        for bad in [
            "", ":1", "h:", "h:x", "h:70000", "::1", "[::1", "[::1]7", "u@h:1", "a b", "http://h",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_the_keys_of_a_removed_server_move() {
        let of = |names: &[&str]| -> Vec<String> {
            let servers = MemcachedCache::new(names.iter().map(ToString::to_string).collect())
                .allow_plaintext(true)
                .connect()
                .unwrap();
            (0..300)
                .map(|i| {
                    let client = servers.server(&format!("key {i}")).unwrap();
                    format!("{client:?}")
                })
                .collect()
        };
        let three = of(&["a", "b", "c", "b"]);
        let two = of(&["c", "a"]);
        let on = |list: &[String], host: &str| {
            let target = format!("//{host}:");
            list.iter().filter(|c| c.contains(&target)).count()
        };
        for host in ["a", "b", "c"] {
            // 100 expected; four standard deviations are 33.
            assert!((67..=133).contains(&on(&three, host)), "{host}");
        }
        for (before, after) in three.iter().zip(&two) {
            assert!(before == after || before.contains("//b:"));
        }
    }
}

//! Typed helpers for the commands the Legalis-RS caches use.

use std::time::Duration;

use super::client::RedisClient;
use super::command::Command;
use super::error::RedisError;
use super::value::Value;
use crate::error::NetError;

/// How `SET` sets an expiry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expiry {
    Seconds(u64),
    Millis(u64),
    KeepTtl,
}

/// How `SET` is conditioned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Condition {
    IfAbsent,
    IfPresent,
}

/// Options of [`RedisClient::set`]: expiry (`EX` / `PX` / `KEEPTTL`) and
/// condition (`NX` / `XX`).
///
/// ```
/// use std::time::Duration;
/// use legalis_net::redis::SetOptions;
///
/// let opts = SetOptions::new().ex(Duration::from_secs(300)).nx();
/// assert!(!opts.is_idempotent(), "NX answers differently the second time");
/// assert!(SetOptions::new().px(Duration::from_millis(1500)).is_idempotent());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SetOptions {
    expiry: Option<Expiry>,
    condition: Option<Condition>,
    invalid: bool,
}

impl SetOptions {
    /// No expiry (an existing one is removed), no condition.
    pub fn new() -> Self {
        Self::default()
    }

    /// Expire after `ttl`, in whole seconds rounded up (`EX`). A zero
    /// duration is refused when the command is sent.
    pub fn ex(mut self, ttl: Duration) -> Self {
        let secs = ttl.as_secs() + u64::from(ttl.subsec_nanos() > 0);
        self.invalid |= secs == 0;
        self.expiry = Some(Expiry::Seconds(secs));
        self
    }

    /// Expire after `ttl`, in milliseconds rounded up (`PX`). A zero
    /// duration is refused when the command is sent.
    pub fn px(mut self, ttl: Duration) -> Self {
        let millis = u64::try_from(ttl.as_millis())
            .unwrap_or(u64::MAX)
            .saturating_add(u64::from(!ttl.subsec_nanos().is_multiple_of(1_000_000)));
        self.invalid |= millis == 0;
        self.expiry = Some(Expiry::Millis(millis));
        self
    }

    /// Keep the key's current expiry (`KEEPTTL`, Redis 6+).
    pub fn keep_ttl(mut self) -> Self {
        self.expiry = Some(Expiry::KeepTtl);
        self
    }

    /// Only set when the key does not exist (`NX`).
    pub fn nx(mut self) -> Self {
        self.condition = Some(Condition::IfAbsent);
        self
    }

    /// Only set when the key exists (`XX`).
    pub fn xx(mut self) -> Self {
        self.condition = Some(Condition::IfPresent);
        self
    }

    /// Whether sending the `SET` twice gives the same reply (true without
    /// a condition).
    pub fn is_idempotent(&self) -> bool {
        self.condition.is_none()
    }
}

/// The remaining time to live of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ttl {
    /// The key does not exist.
    Missing,
    /// The key exists without an expiry.
    Persistent,
    /// The key expires after this long (millisecond precision).
    Remaining(Duration),
}

/// Options of [`RedisClient::scan`]: `MATCH`, `COUNT` and `TYPE`.
///
/// ```
/// use legalis_net::redis::{ScanOptions, glob_escape};
///
/// let opts = ScanOptions::new().pattern(format!("{}*", glob_escape("cache:[v1]:"))).count(500);
/// assert_eq!(opts.pattern_value(), Some(&b"cache:\\[v1\\]:*"[..]));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ScanOptions {
    pattern: Option<Vec<u8>>,
    count: Option<u64>,
    kind: Option<String>,
}

impl ScanOptions {
    /// Every key, the server's default batch size.
    pub fn new() -> Self {
        Self::default()
    }

    /// Only keys matching this glob pattern (`MATCH`). Escape literal
    /// parts with [`glob_escape`].
    pub fn pattern(mut self, pattern: impl AsRef<[u8]>) -> Self {
        self.pattern = Some(pattern.as_ref().to_vec());
        self
    }

    /// A hint for how many keys to examine per call (`COUNT`).
    pub fn count(mut self, count: u64) -> Self {
        self.count = Some(count.max(1));
        self
    }

    /// Only keys of this type (`TYPE string`, `hash`, ...; Redis 6+).
    pub fn kind(mut self, kind: impl Into<String>) -> Self {
        self.kind = Some(kind.into());
        self
    }

    /// The `MATCH` pattern.
    pub fn pattern_value(&self) -> Option<&[u8]> {
        self.pattern.as_deref()
    }
}

/// One page of a `SCAN` iteration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanPage {
    cursor: u64,
    keys: Vec<Vec<u8>>,
}

impl ScanPage {
    /// The cursor for the next call; 0 when the iteration is complete.
    pub fn cursor(&self) -> u64 {
        self.cursor
    }

    /// Whether the iteration is complete.
    pub fn is_last(&self) -> bool {
        self.cursor == 0
    }

    /// The keys of this page (a key may appear on more than one page).
    pub fn keys(&self) -> &[Vec<u8>] {
        &self.keys
    }

    /// Consume the page into its keys.
    pub fn into_keys(self) -> Vec<Vec<u8>> {
        self.keys
    }
}

/// Escape the glob characters `*`, `?`, `[`, `]` and `\` so that `literal`
/// matches only itself in a `MATCH` / `PSUBSCRIBE` pattern.
///
/// ```
/// assert_eq!(legalis_net::redis::glob_escape("a*b?[c]\\"), "a\\*b\\?\\[c\\]\\\\");
/// ```
pub fn glob_escape(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len());
    for c in literal.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn as_count(command: &str, value: &Value) -> Result<u64, NetError> {
    value
        .as_i64()
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| RedisError::unexpected(command, value).into())
}

fn optional_bytes(command: &str, value: Value) -> Result<Option<Vec<u8>>, NetError> {
    match value {
        Value::Nil => Ok(None),
        other => match other.into_bytes() {
            Some(bytes) => Ok(Some(bytes)),
            None => Err(RedisError::UnexpectedReply {
                command: command.to_string(),
                got: "a value that is not a string".to_string(),
            }
            .into()),
        },
    }
}

fn require_keys<T>(command: &str, keys: &[T]) -> Result<(), NetError> {
    if keys.is_empty() {
        return Err(RedisError::invalid(format!("{command} without keys")).into());
    }
    Ok(())
}

fn as_bool(command: &str, value: &Value) -> Result<bool, NetError> {
    match value {
        Value::Integer(0) | Value::Boolean(false) => Ok(false),
        Value::Integer(1) | Value::Boolean(true) => Ok(true),
        other => Err(RedisError::unexpected(command, other).into()),
    }
}

impl RedisClient {
    /// `PING`: check that the server answers.
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn ping(&self) -> Result<(), NetError> {
        match self.call(Command::new("PING")).await? {
            Value::Simple(s) if s == "PONG" => Ok(()),
            other => Err(RedisError::unexpected("PING", &other).into()),
        }
    }

    /// `GET key`: the value, or `None` when the key does not exist.
    ///
    /// # Errors
    ///
    /// [`RedisError::Server`] (`WRONGTYPE`) when the key holds a hash or
    /// another non-string type; otherwise as [`RedisClient::call`].
    pub async fn get(&self, key: impl AsRef<[u8]>) -> Result<Option<Vec<u8>>, NetError> {
        let reply = self.call(Command::new("GET").arg(key)).await?;
        optional_bytes("GET", reply)
    }

    /// `SET key value [EX|PX|KEEPTTL] [NX|XX]`: `true` when the value was
    /// stored, `false` when the `NX` / `XX` condition prevented it.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for a zero expiry; otherwise as
    /// [`RedisClient::call`]. A conditional `SET` is not idempotent, so it
    /// fails with [`RedisError::OutcomeUnknown`] rather than being sent
    /// twice.
    pub async fn set(
        &self,
        key: impl AsRef<[u8]>,
        value: impl AsRef<[u8]>,
        options: SetOptions,
    ) -> Result<bool, NetError> {
        if options.invalid {
            return Err(RedisError::invalid("SET with a zero expiry").into());
        }
        let mut cmd = Command::new("SET").arg(key).arg(value);
        cmd = match options.expiry {
            Some(Expiry::Seconds(s)) => cmd.arg("EX").arg_uint(s),
            Some(Expiry::Millis(ms)) => cmd.arg("PX").arg_uint(ms),
            Some(Expiry::KeepTtl) => cmd.arg("KEEPTTL"),
            None => cmd,
        };
        cmd = match options.condition {
            Some(Condition::IfAbsent) => cmd.arg("NX"),
            Some(Condition::IfPresent) => cmd.arg("XX"),
            None => cmd.idempotent(),
        };
        match self.call(cmd).await? {
            Value::Simple(s) if s == "OK" => Ok(true),
            Value::Nil => Ok(false),
            other => Err(RedisError::unexpected("SET", &other).into()),
        }
    }

    /// `DEL key...`: how many of the keys existed.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for no keys; otherwise as
    /// [`RedisClient::call`] (not idempotent: the count would differ).
    pub async fn del<K: AsRef<[u8]>>(&self, keys: &[K]) -> Result<u64, NetError> {
        require_keys("DEL", keys)?;
        let reply = self.call(Command::new("DEL").args(keys)).await?;
        as_count("DEL", &reply)
    }

    /// `EXISTS key...`: how many of the keys exist (a key named twice
    /// counts twice).
    ///
    /// # Errors
    ///
    /// As [`Self::del`].
    pub async fn exists<K: AsRef<[u8]>>(&self, keys: &[K]) -> Result<u64, NetError> {
        require_keys("EXISTS", keys)?;
        let reply = self.call(Command::new("EXISTS").args(keys)).await?;
        as_count("EXISTS", &reply)
    }

    /// `PEXPIRE key ms`: set a time to live; `false` when the key does not
    /// exist. A zero `ttl` deletes the key.
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn expire(&self, key: impl AsRef<[u8]>, ttl: Duration) -> Result<bool, NetError> {
        let millis = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        let reply = self
            .call(
                Command::new("PEXPIRE")
                    .arg(key)
                    .arg_uint(millis)
                    .idempotent(),
            )
            .await?;
        as_bool("PEXPIRE", &reply)
    }

    /// `PTTL key`: the remaining time to live.
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn ttl(&self, key: impl AsRef<[u8]>) -> Result<Ttl, NetError> {
        let reply = self.call(Command::new("PTTL").arg(key)).await?;
        match reply.as_i64() {
            Some(-2) => Ok(Ttl::Missing),
            Some(-1) => Ok(Ttl::Persistent),
            Some(ms) if ms >= 0 => Ok(Ttl::Remaining(Duration::from_millis(ms.unsigned_abs()))),
            _ => Err(RedisError::unexpected("PTTL", &reply).into()),
        }
    }

    /// `INCRBY key delta`: the new value (a missing key counts as 0).
    ///
    /// # Errors
    ///
    /// [`RedisError::Server`] when the value is not an integer or would
    /// overflow; otherwise as [`RedisClient::call`] (never sent twice).
    pub async fn incr_by(&self, key: impl AsRef<[u8]>, delta: i64) -> Result<i64, NetError> {
        let reply = self
            .call(Command::new("INCRBY").arg(key).arg_int(delta))
            .await?;
        match reply {
            Value::Integer(n) => Ok(n),
            other => Err(RedisError::unexpected("INCRBY", &other).into()),
        }
    }

    /// `INCR key`.
    ///
    /// # Errors
    ///
    /// As [`Self::incr_by`].
    pub async fn incr(&self, key: impl AsRef<[u8]>) -> Result<i64, NetError> {
        self.incr_by(key, 1).await
    }

    /// `MGET key...`: one entry per key, `None` for missing keys and keys
    /// of another type.
    ///
    /// # Errors
    ///
    /// As [`Self::del`].
    pub async fn mget<K: AsRef<[u8]>>(&self, keys: &[K]) -> Result<Vec<Option<Vec<u8>>>, NetError> {
        require_keys("MGET", keys)?;
        let reply = self.call(Command::new("MGET").args(keys)).await?;
        let items = match reply {
            Value::Array(items) if items.len() == keys.len() => items,
            other => return Err(RedisError::unexpected("MGET", &other).into()),
        };
        items
            .into_iter()
            .map(|v| optional_bytes("MGET", v))
            .collect()
    }

    /// `MSET key value ...`: store several values at once (no expiry).
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for no pairs; otherwise as
    /// [`RedisClient::call`].
    pub async fn mset<K: AsRef<[u8]>, V: AsRef<[u8]>>(
        &self,
        pairs: &[(K, V)],
    ) -> Result<(), NetError> {
        require_keys("MSET", pairs)?;
        let mut cmd = Command::new("MSET").idempotent();
        for (k, v) in pairs {
            cmd = cmd.arg(k).arg(v);
        }
        match self.call(cmd).await? {
            Value::Simple(s) if s == "OK" => Ok(()),
            other => Err(RedisError::unexpected("MSET", &other).into()),
        }
    }

    /// One `SCAN` step from `cursor` (0 to start).
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn scan(&self, cursor: u64, options: &ScanOptions) -> Result<ScanPage, NetError> {
        let mut cmd = Command::new("SCAN").arg_uint(cursor);
        if let Some(pattern) = &options.pattern {
            cmd = cmd.arg("MATCH").arg(pattern);
        }
        if let Some(count) = options.count {
            cmd = cmd.arg("COUNT").arg_uint(count);
        }
        if let Some(kind) = &options.kind {
            cmd = cmd.arg("TYPE").arg(kind);
        }
        let reply = self.call(cmd).await?;
        let unexpected = |v: &Value| -> NetError { RedisError::unexpected("SCAN", v).into() };
        let Value::Array(mut parts) = reply else {
            return Err(unexpected(&reply));
        };
        if parts.len() != 2 {
            return Err(unexpected(&Value::Array(parts)));
        }
        let keys = parts.pop().unwrap_or(Value::Nil);
        let next = parts.pop().unwrap_or(Value::Nil);
        let cursor = next
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| unexpected(&next))?;
        let keys = keys
            .into_vec()
            .ok_or_else(|| RedisError::invalid("SCAN keys are not an array"))?
            .into_iter()
            .map(|k| k.into_bytes())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| RedisError::invalid("a SCAN key is not a string"))?;
        Ok(ScanPage { cursor, keys })
    }

    /// Iterate `SCAN` to the end and return the distinct keys, failing
    /// rather than returning more than `max_keys`.
    ///
    /// # Errors
    ///
    /// [`RedisError::LimitExceeded`] when more than `max_keys` distinct
    /// keys match; otherwise as [`Self::scan`].
    pub async fn scan_all(
        &self,
        options: &ScanOptions,
        max_keys: usize,
    ) -> Result<Vec<Vec<u8>>, NetError> {
        let mut seen = std::collections::HashSet::new();
        let mut keys = Vec::new();
        let mut cursor = 0;
        loop {
            let page = self.scan(cursor, options).await?;
            cursor = page.cursor;
            for key in page.keys {
                if seen.insert(key.clone()) {
                    if keys.len() >= max_keys {
                        return Err(RedisError::LimitExceeded {
                            what: "keys matched by SCAN".to_string(),
                            limit: u64::try_from(max_keys).unwrap_or(u64::MAX),
                        }
                        .into());
                    }
                    keys.push(key);
                }
            }
            if cursor == 0 {
                return Ok(keys);
            }
        }
    }

    /// `HSET key field value ...`: how many fields were new.
    ///
    /// # Errors
    ///
    /// [`RedisError::InvalidRequest`] for no fields; otherwise as
    /// [`RedisClient::call`].
    pub async fn hset<F: AsRef<[u8]>, V: AsRef<[u8]>>(
        &self,
        key: impl AsRef<[u8]>,
        fields: &[(F, V)],
    ) -> Result<u64, NetError> {
        require_keys("HSET", fields)?;
        let mut cmd = Command::new("HSET").arg(key);
        for (f, v) in fields {
            cmd = cmd.arg(f).arg(v);
        }
        let reply = self.call(cmd).await?;
        as_count("HSET", &reply)
    }

    /// `HGET key field`.
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn hget(
        &self,
        key: impl AsRef<[u8]>,
        field: impl AsRef<[u8]>,
    ) -> Result<Option<Vec<u8>>, NetError> {
        let reply = self.call(Command::new("HGET").arg(key).arg(field)).await?;
        optional_bytes("HGET", reply)
    }

    /// `HGETALL key`: the fields and values (empty for a missing key).
    ///
    /// # Errors
    ///
    /// As [`Self::get`].
    pub async fn hgetall(
        &self,
        key: impl AsRef<[u8]>,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>, NetError> {
        let reply = self.call(Command::new("HGETALL").arg(key)).await?;
        let kind = reply.kind_name();
        let pairs = reply
            .into_pairs()
            .ok_or_else(|| RedisError::UnexpectedReply {
                command: "HGETALL".to_string(),
                got: kind.to_string(),
            })?;
        pairs
            .into_iter()
            .map(|(f, v)| match (f.into_bytes(), v.into_bytes()) {
                (Some(f), Some(v)) => Ok((f, v)),
                _ => Err(RedisError::invalid("an HGETALL entry is not a string").into()),
            })
            .collect()
    }

    /// `HDEL key field...`: how many fields existed.
    ///
    /// # Errors
    ///
    /// As [`Self::del`].
    pub async fn hdel<F: AsRef<[u8]>>(
        &self,
        key: impl AsRef<[u8]>,
        fields: &[F],
    ) -> Result<u64, NetError> {
        require_keys("HDEL", fields)?;
        let reply = self
            .call(Command::new("HDEL").arg(key).args(fields))
            .await?;
        as_count("HDEL", &reply)
    }

    /// `HEXISTS key field`.
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn hexists(
        &self,
        key: impl AsRef<[u8]>,
        field: impl AsRef<[u8]>,
    ) -> Result<bool, NetError> {
        let reply = self
            .call(Command::new("HEXISTS").arg(key).arg(field))
            .await?;
        as_bool("HEXISTS", &reply)
    }

    /// `HINCRBY key field delta`: the new value.
    ///
    /// # Errors
    ///
    /// As [`Self::incr_by`].
    pub async fn hincr_by(
        &self,
        key: impl AsRef<[u8]>,
        field: impl AsRef<[u8]>,
        delta: i64,
    ) -> Result<i64, NetError> {
        let reply = self
            .call(Command::new("HINCRBY").arg(key).arg(field).arg_int(delta))
            .await?;
        match reply {
            Value::Integer(n) => Ok(n),
            other => Err(RedisError::unexpected("HINCRBY", &other).into()),
        }
    }

    /// `PUBLISH channel message`: how many subscribers received it (on a
    /// cluster, those connected to this node). Not idempotent: a lost
    /// reply is [`RedisError::OutcomeUnknown`], never a second message.
    ///
    /// # Errors
    ///
    /// As [`RedisClient::call`].
    pub async fn publish(
        &self,
        channel: impl AsRef<[u8]>,
        message: impl AsRef<[u8]>,
    ) -> Result<u64, NetError> {
        let reply = self
            .call(Command::new("PUBLISH").arg(channel).arg(message))
            .await?;
        as_count("PUBLISH", &reply)
    }
}

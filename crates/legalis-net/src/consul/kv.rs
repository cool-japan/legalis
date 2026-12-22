//! The Consul KV store: get, list, keys, put and delete with check-and-set.

use super::client::{ConsulClient, Retry, blocking, encode_path};
use super::error::ConsulError;
use super::types::{
    KvPair, MAX_KV_VALUE, MAX_NAME_LEN, QueryOptions, QueryResult, parse_bool, parse_keys, parse_kv,
};
use crate::error::NetError;
use crate::http::Method;

/// Options of a KV write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct KvWrite {
    pub(crate) cas: Option<u64>,
    pub(crate) flags: Option<u64>,
}

impl KvWrite {
    /// An unconditional write.
    pub fn new() -> Self {
        Self::default()
    }

    /// Write only if the key's modify index is still `index` (0: only if
    /// the key does not exist). A CAS write is never retried: a lost answer
    /// is a transport error, and the caller re-reads the key.
    pub fn cas(mut self, index: u64) -> Self {
        self.cas = Some(index);
        self
    }

    /// Opaque flags stored with the value.
    pub fn flags(mut self, flags: u64) -> Self {
        self.flags = Some(flags);
        self
    }
}

/// Keys are 1 to [`MAX_NAME_LEN`] bytes without control characters, do not
/// start with `/` and have no `.` or `..` segment.
pub(crate) fn check_key(key: &str, allow_empty: bool) -> Result<(), NetError> {
    if key.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err(ConsulError::invalid("a KV key must not be empty"))
        };
    }
    if key.len() > MAX_NAME_LEN
        || key.starts_with('/')
        || key.chars().any(char::is_control)
        || key.split('/').any(|s| s == ".." || s == ".")
    {
        return Err(ConsulError::invalid(format!(
            "a KV key has at most {MAX_NAME_LEN} bytes, no control characters, no leading '/' and no '.' or '..' segment"
        )));
    }
    Ok(())
}

impl ConsulClient {
    /// The entry at `key`, `None` if it does not exist. With
    /// [`QueryOptions::blocking`] the call waits for a change.
    ///
    /// # Errors
    ///
    /// [`ConsulError::AccessDenied`] without `key:read`; malformed answers.
    pub async fn kv_get(
        &self,
        key: &str,
        options: &QueryOptions,
    ) -> Result<QueryResult<Option<KvPair>>, NetError> {
        check_key(key, false)?;
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(key, true),
            self.query(Some(options), &[])
        );
        match self
            .request(
                Method::Get,
                &path,
                None,
                Retry::Safe,
                blocking(options),
                "key",
            )
            .await
        {
            Ok(response) => {
                let meta = Self::meta(&response)?;
                let mut pairs = parse_kv(response.body()).map_err(ConsulError::malformed)?;
                if pairs.len() != 1 || pairs[0].key != key {
                    return Err(ConsulError::malformed("the answer names another key"));
                }
                Ok(QueryResult {
                    value: pairs.pop(),
                    meta,
                })
            }
            Err(NetError::Consul(e)) if matches!(*e, ConsulError::NotFound { .. }) => {
                Ok(QueryResult {
                    value: None,
                    meta: super::types::QueryMeta::default(),
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Every entry under `prefix` (empty for all).
    ///
    /// # Errors
    ///
    /// As for [`Self::kv_get`].
    pub async fn kv_list(
        &self,
        prefix: &str,
        options: &QueryOptions,
    ) -> Result<QueryResult<Vec<KvPair>>, NetError> {
        check_key(prefix, true)?;
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(prefix, true),
            self.query(Some(options), &[("recurse", String::new())])
        );
        match self
            .request(
                Method::Get,
                &path,
                None,
                Retry::Safe,
                blocking(options),
                "prefix",
            )
            .await
        {
            Ok(response) => {
                let meta = Self::meta(&response)?;
                let pairs = parse_kv(response.body()).map_err(ConsulError::malformed)?;
                if pairs.iter().any(|p| !p.key.starts_with(prefix)) {
                    return Err(ConsulError::malformed("an entry outside the prefix"));
                }
                Ok(QueryResult { value: pairs, meta })
            }
            Err(NetError::Consul(e)) if matches!(*e, ConsulError::NotFound { .. }) => {
                Ok(QueryResult {
                    value: Vec::new(),
                    meta: super::types::QueryMeta::default(),
                })
            }
            Err(e) => Err(e),
        }
    }

    /// The keys under `prefix`, up to `separator` when one is given
    /// (folders end with it).
    ///
    /// # Errors
    ///
    /// As for [`Self::kv_get`].
    pub async fn kv_keys(
        &self,
        prefix: &str,
        separator: Option<char>,
    ) -> Result<Vec<String>, NetError> {
        check_key(prefix, true)?;
        let mut extra = vec![("keys", String::new())];
        if let Some(separator) = separator {
            extra.push(("separator", separator.to_string()));
        }
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(prefix, true),
            self.query(None, &extra)
        );
        match self
            .request(Method::Get, &path, None, Retry::Safe, None, "prefix")
            .await
        {
            Ok(response) => {
                let keys = parse_keys(response.body()).map_err(ConsulError::malformed)?;
                if keys.iter().any(|k| !k.starts_with(prefix)) {
                    return Err(ConsulError::malformed("a key outside the prefix"));
                }
                Ok(keys)
            }
            Err(NetError::Consul(e)) if matches!(*e, ConsulError::NotFound { .. }) => {
                Ok(Vec::new())
            }
            Err(e) => Err(e),
        }
    }

    /// Store `value` at `key`. Returns `false` when a check-and-set
    /// condition failed (nothing was written).
    ///
    /// # Errors
    ///
    /// [`ConsulError::InvalidRequest`] for a bad key or a value above
    /// [`MAX_KV_VALUE`]; [`ConsulError::AccessDenied`] without `key:write`.
    pub async fn kv_put(&self, key: &str, value: &[u8], write: &KvWrite) -> Result<bool, NetError> {
        check_key(key, false)?;
        if value.len() > MAX_KV_VALUE {
            return Err(ConsulError::invalid(format!(
                "a KV value has at most {MAX_KV_VALUE} bytes"
            )));
        }
        let mut extra = Vec::new();
        if let Some(cas) = write.cas {
            extra.push(("cas", cas.to_string()));
        }
        if let Some(flags) = write.flags {
            extra.push(("flags", flags.to_string()));
        }
        let retry = if write.cas.is_some() {
            Retry::Never
        } else {
            Retry::Safe
        };
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(key, true),
            self.query(None, &extra)
        );
        let response = self
            .request(Method::Put, &path, Some(value.to_vec()), retry, None, "key")
            .await?;
        parse_bool(response.body()).map_err(ConsulError::malformed)
    }

    /// Delete `key` (with `cas`, only if its modify index is still that).
    /// Returns `false` when the check-and-set condition failed.
    ///
    /// # Errors
    ///
    /// As for [`Self::kv_put`].
    pub async fn kv_delete(&self, key: &str, cas: Option<u64>) -> Result<bool, NetError> {
        check_key(key, false)?;
        let extra: Vec<(&str, String)> = cas.map(|c| ("cas", c.to_string())).into_iter().collect();
        let retry = if cas.is_some() {
            Retry::Never
        } else {
            Retry::Safe
        };
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(key, true),
            self.query(None, &extra)
        );
        let response = self
            .request(Method::Delete, &path, None, retry, None, "key")
            .await?;
        parse_bool(response.body()).map_err(ConsulError::malformed)
    }

    /// Delete every key under `prefix` (which must not be empty).
    ///
    /// # Errors
    ///
    /// As for [`Self::kv_put`].
    pub async fn kv_delete_tree(&self, prefix: &str) -> Result<(), NetError> {
        check_key(prefix, false)?;
        let path = format!(
            "/v1/kv/{}{}",
            encode_path(prefix, true),
            self.query(None, &[("recurse", String::new())])
        );
        let response = self
            .request(Method::Delete, &path, None, Retry::Safe, None, "prefix")
            .await?;
        if parse_bool(response.body()).map_err(ConsulError::malformed)? {
            Ok(())
        } else {
            Err(ConsulError::Status {
                status: response.status(),
                message: "the agent did not delete the tree".into(),
            }
            .into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn keys_are_validated() {
        for bad in ["", "/abs", "a/../b", "a/./b", "a\nb"] {
            assert!(check_key(bad, false).is_err(), "{bad:?}");
        }
        assert!(check_key("", true).is_ok());
        assert!(check_key("config/service/web", false).is_ok());
        assert!(check_key(&"k".repeat(MAX_NAME_LEN + 1), false).is_err());
    }

    proptest! {
        #[test]
        fn key_checks_never_panic(key in ".{0,80}") {
            let _ = check_key(&key, false);
        }
    }
}

//! The nonces a server of a signed exchange has seen, for refusing replays
//! ([`crate::distributed::dc_sync`], [`crate::federation::search`]).
//!
//! A nonce is remembered for as long as its request could still be accepted
//! and never forgotten earlier: when the cache is full of nonces that are
//! still valid, new requests are refused instead of old ones forgotten
//! (which would let an attacker who can send many requests replay one).

use std::collections::{BTreeSet, HashSet};

use crate::error::{ServiceError, ServiceResult};

/// Longest nonce accepted, in bytes (this crate sends 64 hex digits).
pub(crate) const MAX_NONCE_BYTES: usize = 128;

#[derive(Debug)]
pub(crate) struct NonceCache {
    capacity: usize,
    /// (request time, sender/nonce), oldest request first.
    by_time: BTreeSet<(i64, String)>,
    seen: HashSet<String>,
}

impl NonceCache {
    /// A cache for at most `capacity` nonces.
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            by_time: BTreeSet::new(),
            seen: HashSet::new(),
        }
    }

    /// Accepts the request of `sender` with `nonce`, made at `issued_at`.
    /// Requests made before `oldest_valid` are refused by the caller's time
    /// check, so their nonces are dropped.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty or oversized nonce;
    /// [`ServiceError::Refused`] for a nonce seen before, and when the cache
    /// is full of nonces that are still valid.
    pub(crate) fn accept(
        &mut self,
        sender: &str,
        nonce: &str,
        issued_at: i64,
        oldest_valid: i64,
    ) -> ServiceResult<()> {
        if nonce.is_empty() || nonce.len() > MAX_NONCE_BYTES {
            return Err(ServiceError::invalid(format!(
                "a nonce has 1 to {MAX_NONCE_BYTES} bytes, not {}",
                nonce.len()
            )));
        }
        while self
            .by_time
            .first()
            .is_some_and(|(time, _)| *time < oldest_valid)
        {
            if let Some((_, key)) = self.by_time.pop_first() {
                self.seen.remove(&key);
            }
        }
        let key = format!("{sender}/{nonce}");
        if self.seen.contains(&key) {
            return Err(ServiceError::Refused("replayed request".into()));
        }
        if self.seen.len() >= self.capacity {
            return Err(ServiceError::Refused(format!(
                "too many requests: {} nonces are still valid",
                self.seen.len()
            )));
        }
        self.seen.insert(key.clone());
        self.by_time.insert((issued_at, key));
        Ok(())
    }
}

/// Whether `issued_at` is within `tolerance` seconds of `now`, for any
/// values of either.
pub(crate) fn within_skew(now: i64, issued_at: i64, tolerance: u64) -> bool {
    now.abs_diff(issued_at) <= tolerance
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_cache_refuses_new_requests_and_forgets_no_valid_nonce() {
        let mut cache = NonceCache::with_capacity(3);
        for nonce in ["a", "b", "c"] {
            assert!(cache.accept("dc", nonce, 100, 50).is_ok());
        }
        // A flood does not push the first nonce out.
        for i in 0..10 {
            assert!(matches!(
                cache.accept("dc", &format!("flood-{i}"), 100, 50),
                Err(ServiceError::Refused(_))
            ));
        }
        assert!(cache.accept("dc", "a", 100, 50).is_err(), "replay");
        // Expired nonces make room.
        assert!(cache.accept("dc", "d", 200, 150).is_ok());
        assert!(cache.accept("dc", "d", 200, 150).is_err());
        assert_eq!(cache.seen.len(), cache.by_time.len());
    }

    #[test]
    fn expired_nonces_are_dropped_whatever_the_order_they_came_in() {
        let mut cache = NonceCache::with_capacity(2);
        // The newer request came first.
        assert!(cache.accept("dc", "new", 200, 0).is_ok());
        assert!(cache.accept("dc", "old", 100, 0).is_ok());
        assert!(cache.accept("dc", "next", 200, 150).is_ok());
        assert!(cache.accept("dc", "new", 200, 150).is_err());
    }

    #[test]
    fn nonces_have_a_bounded_length() {
        let mut cache = NonceCache::with_capacity(2);
        assert!(cache.accept("dc", "", 1, 0).is_err());
        assert!(
            cache
                .accept("dc", &"n".repeat(MAX_NONCE_BYTES + 1), 1, 0)
                .is_err()
        );
        assert!(
            cache
                .accept("dc", &"n".repeat(MAX_NONCE_BYTES), 1, 0)
                .is_ok()
        );
    }

    #[test]
    fn the_time_check_holds_at_the_ends_of_the_range() {
        assert!(within_skew(100, 95, 5) && within_skew(95, 100, 5));
        assert!(!within_skew(100, 94, 5));
        for issued_at in [i64::MIN, i64::MAX] {
            assert!(!within_skew(0, issued_at, 300));
        }
        assert!(within_skew(i64::MIN, i64::MAX, u64::MAX));
    }
}

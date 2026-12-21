//! Receiver-side de-duplication of webhook events inside the replay window.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use super::{Verified, VerifyError, unix_seconds};

/// Default number of unexpired events a [`ReplayGuard`] remembers.
pub const DEFAULT_REPLAY_CAPACITY: usize = 100_000;

/// Remembers the ids of accepted events for as long as their signatures
/// stay valid, and rejects a second delivery of the same id.
///
/// It only takes a [`Verified`] value, so the id it records is the one the
/// signature authenticates: a captured delivery cannot be replayed under a
/// fresh id, and an attacker without the secret cannot fill the guard.
///
/// Use it after [`super::verify`] with the same tolerance: an event older
/// than the tolerance is already rejected by the signature check, so ids
/// only need to be kept that long.
///
/// ```
/// use std::time::{Duration, SystemTime, UNIX_EPOCH};
/// use legalis_net::webhook::{self, ReplayGuard, VerifyError, WebhookSecret};
///
/// let secret = WebhookSecret::new(vec![9_u8; 32])?;
/// let tolerance = Duration::from_secs(300);
/// let guard = ReplayGuard::new(tolerance);
/// let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
/// let header = webhook::sign(&secret, 1_700_000_000, "evt_1", b"{}")?;
///
/// let verified = webhook::verify(&header, "evt_1", b"{}", &secret, tolerance, now)?;
/// guard.check_and_record(&verified, now)?;
/// assert!(matches!(
///     guard.check_and_record(&verified, now),
///     Err(VerifyError::Replayed { .. })
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct ReplayGuard {
    window: Duration,
    capacity: usize,
    seen: Mutex<HashMap<String, u64>>,
}

impl ReplayGuard {
    /// A guard keeping ids for `window` (use the verification tolerance),
    /// holding at most [`DEFAULT_REPLAY_CAPACITY`] ids.
    pub fn new(window: Duration) -> Self {
        Self::with_capacity(window, DEFAULT_REPLAY_CAPACITY)
    }

    /// A guard holding at most `capacity` unexpired ids. When it is full,
    /// new events are rejected with [`VerifyError::ReplayCacheFull`] rather
    /// than forgetting ids that are still inside the window.
    pub fn with_capacity(window: Duration, capacity: usize) -> Self {
        Self {
            window,
            capacity: capacity.max(1),
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// Accept the verified event once: record its authenticated id, or
    /// report that it was already accepted inside the window.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Replayed`], [`VerifyError::ReplayCacheFull`] or
    /// [`VerifyError::ClockBeforeEpoch`].
    pub fn check_and_record(
        &self,
        verified: &Verified,
        now: SystemTime,
    ) -> Result<(), VerifyError> {
        let event_id = verified.event_id();
        let now_secs = unix_seconds(now).ok_or(VerifyError::ClockBeforeEpoch)?;
        // Entries signed more than `2 * window` ago can no longer verify
        // (the signature check allows `window` in either direction).
        let horizon = now_secs.saturating_sub(self.window.as_secs().saturating_mul(2));
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.contains_key(event_id) {
            return Err(VerifyError::Replayed {
                event_id: event_id.to_string(),
            });
        }
        if seen.len() >= self.capacity {
            seen.retain(|_, timestamp| *timestamp >= horizon);
            if seen.len() >= self.capacity {
                return Err(VerifyError::ReplayCacheFull {
                    capacity: self.capacity,
                });
            }
        }
        seen.insert(event_id.to_string(), verified.timestamp());
        Ok(())
    }

    /// Number of ids currently remembered.
    pub fn len(&self) -> usize {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Whether no id is remembered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn expired_entries_make_room_but_live_ones_do_not() {
        let guard = ReplayGuard::with_capacity(Duration::from_secs(10), 2);
        let v = |id: &str, t| Verified {
            timestamp: t,
            event_id: id.to_string(),
        };
        assert!(guard.check_and_record(&v("a", 100), at(100)).is_ok());
        assert!(guard.check_and_record(&v("b", 100), at(100)).is_ok());
        assert_eq!(
            guard.check_and_record(&v("c", 105), at(105)),
            Err(VerifyError::ReplayCacheFull { capacity: 2 })
        );
        // At 121 the entries from 100 are past 2 * window and are dropped.
        assert!(guard.check_and_record(&v("c", 121), at(121)).is_ok());
        assert_eq!(guard.len(), 1);
        assert_eq!(
            guard.check_and_record(&v("c", 121), at(121)),
            Err(VerifyError::Replayed {
                event_id: "c".to_string()
            })
        );
    }
}

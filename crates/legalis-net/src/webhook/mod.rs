//! Signed outbound webhooks and their verification on the receiving side.
//!
//! # Wire format
//!
//! A delivery is an HTTP `POST` of the event body to the subscriber's URL
//! with these headers:
//!
//! | Header | Value |
//! |---|---|
//! | `Legalis-Event-Id` | The event id, unique per event (`evt_` + 32 hex digits when generated): 1-200 printable ASCII characters, without spaces and without `.`. It is covered by the signature, and a retried delivery carries the same id, so receivers de-duplicate on it. |
//! | `Idempotency-Key` | The event id again, for receivers with generic idempotency support. Not covered by the signature: use `Legalis-Event-Id`. |
//! | `Legalis-Signature` | `t=<unix seconds>,v1=<hex HMAC>` |
//! | `Content-Type` | The event's content type (`application/json` for [`WebhookEvent::json`]). |
//!
//! The signature is `HMAC-SHA256(secret, "<t>.<event id>.<body>")`: the
//! decimal timestamp from `t`, one `.` (0x2E), the event id, one `.`, then
//! the body bytes exactly as sent, hex encoded in lower case. Event ids
//! never contain `.`, so the three fields cannot be shifted against each
//! other. Each attempt is signed afresh with the time it is sent. A header
//! may carry up to [`MAX_SIGNATURES`] `v1=` entries (one per secret while
//! secrets are rotated); unknown keys are ignored so that new schemes can
//! be added alongside `v1`.
//!
//! A receiver accepts a delivery when the timestamp is within the tolerance
//! of its own clock (in both directions), one `v1` signature matches under
//! one of its secrets (constant-time comparison), and, with a
//! [`ReplayGuard`], the authenticated event id has not been seen inside the
//! tolerance window. Because the id is signed, a captured delivery cannot
//! be replayed under a fresh id.
//!
//! ```
//! use std::time::{Duration, SystemTime, UNIX_EPOCH};
//! use legalis_net::webhook::{self, WebhookSecret};
//!
//! let secret = WebhookSecret::new(b"0123456789abcdef0123456789abcdef".to_vec())?;
//! let body = br#"{"type":"statute.updated"}"#;
//! let header = webhook::sign(&secret, 1_700_000_000, "evt_1", body)?;
//! assert!(header.starts_with("t=1700000000,v1="));
//!
//! let now = UNIX_EPOCH + Duration::from_secs(1_700_000_030);
//! let tolerance = Duration::from_secs(300);
//! let verified = webhook::verify(&header, "evt_1", body, &secret, tolerance, now)?;
//! assert_eq!(verified.timestamp(), 1_700_000_000);
//! assert_eq!(verified.event_id(), "evt_1");
//!
//! // A changed body or a changed event id does not verify.
//! assert!(webhook::verify(&header, "evt_1", b"{}", &secret, tolerance, now).is_err());
//! assert!(webhook::verify(&header, "evt_2", body, &secret, tolerance, now).is_err());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod replay;
mod sender;

pub use replay::{DEFAULT_REPLAY_CAPACITY, ReplayGuard};
pub use sender::{DeliveryReport, WebhookEvent, WebhookSender, WebhookSigner, generate_event_id};

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::digest::{hmac_sha256, hmac_sha256_verify};
use crate::error::NetError;

/// Header carrying the timestamp and signatures.
pub const SIGNATURE_HEADER: &str = "legalis-signature";
/// Header carrying the event id.
pub const EVENT_ID_HEADER: &str = "legalis-event-id";
/// Default accepted clock difference between sender and receiver.
pub const DEFAULT_TOLERANCE: Duration = Duration::from_secs(300);
/// Shortest accepted secret, in bytes.
pub const MIN_SECRET_LEN: usize = 16;
/// Most `v1` entries accepted in one signature header; more is
/// [`VerifyError::Malformed`] (each entry costs the receiver one HMAC per
/// configured secret).
pub const MAX_SIGNATURES: usize = 8;
/// Longest event id, in bytes.
pub const MAX_EVENT_ID_LEN: usize = 200;

/// Whether `id` is a valid event id: 1-[`MAX_EVENT_ID_LEN`] printable ASCII
/// characters, no space, no `.` (the field separator of the signed
/// payload).
pub fn is_valid_event_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_EVENT_ID_LEN
        && id.bytes().all(|b| b.is_ascii_graphic() && b != b'.')
}

/// A shared webhook secret. Its bytes never appear in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookSecret {
    bytes: Vec<u8>,
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSecret")
            .field("len", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl WebhookSecret {
    /// Wrap `bytes` as a secret.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] if shorter than [`MIN_SECRET_LEN`].
    pub fn new(bytes: impl Into<Vec<u8>>) -> Result<Self, NetError> {
        let bytes = bytes.into();
        if bytes.len() < MIN_SECRET_LEN {
            return Err(NetError::invalid_request(format!(
                "webhook secrets must be at least {MIN_SECRET_LEN} bytes"
            )));
        }
        Ok(Self { bytes })
    }

    /// A fresh 32-byte secret from the operating system's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate() -> Result<Self, NetError> {
        let bytes = legalis_crypto::rand::random_bytes(32).map_err(|e| NetError::Crypto {
            reason: format!("random source: {e}"),
        })?;
        Ok(Self { bytes })
    }

    /// The secret bytes, for storing it in the subscriber's configuration.
    pub fn expose_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Why a webhook delivery was rejected by [`verify`] or [`ReplayGuard`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The signature header could not be parsed.
    #[error("malformed signature header: {reason}")]
    #[non_exhaustive]
    Malformed {
        /// What was wrong.
        reason: String,
    },
    /// The event id is empty, too long, or contains a space, a `.` or a
    /// non-printable character.
    #[error("invalid event id")]
    InvalidEventId,
    /// The header carries no `v1` signature.
    #[error("the signature header carries no v1 signature")]
    NoSignature,
    /// The timestamp is further from the receiver's clock than allowed.
    #[error("timestamp {timestamp} is outside the tolerance around {now}")]
    #[non_exhaustive]
    OutsideTolerance {
        /// The signed timestamp (unix seconds).
        timestamp: u64,
        /// The receiver's time (unix seconds).
        now: u64,
    },
    /// No signature matches the body under any configured secret.
    #[error("no signature matches")]
    Mismatch,
    /// The event id was already accepted inside the replay window.
    #[error("event {event_id:?} was already delivered")]
    #[non_exhaustive]
    Replayed {
        /// The repeated event id.
        event_id: String,
    },
    /// The replay guard is full of unexpired entries.
    #[error("the replay guard holds {capacity} unexpired events and cannot accept more")]
    #[non_exhaustive]
    ReplayCacheFull {
        /// The configured capacity.
        capacity: usize,
    },
    /// The receiver's clock is before the Unix epoch.
    #[error("the receiver clock is before 1970")]
    ClockBeforeEpoch,
}

/// A successfully verified signature: the signed timestamp and the
/// authenticated event id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    timestamp: u64,
    event_id: String,
}

impl Verified {
    /// The signed timestamp (unix seconds).
    pub fn timestamp(&self) -> u64 {
        self.timestamp
    }

    /// The event id, authenticated by the signature.
    pub fn event_id(&self) -> &str {
        &self.event_id
    }
}

/// A parsed `Legalis-Signature` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureHeader {
    timestamp: u64,
    signatures: Vec<Vec<u8>>,
}

impl SignatureHeader {
    /// Parse `t=<unix seconds>,v1=<hex>[,v1=<hex>...]`; unknown keys are
    /// ignored.
    ///
    /// # Errors
    ///
    /// [`VerifyError::Malformed`] (also for more than [`MAX_SIGNATURES`]
    /// `v1` entries) or [`VerifyError::NoSignature`].
    pub fn parse(header: &str) -> Result<Self, VerifyError> {
        let malformed = |reason: &str| VerifyError::Malformed {
            reason: reason.to_string(),
        };
        let mut timestamp = None;
        let mut signatures = Vec::new();
        for part in header.split(',') {
            let (key, value) = part
                .trim()
                .split_once('=')
                .ok_or_else(|| malformed("an element is not key=value"))?;
            match key.trim() {
                "t" => {
                    if timestamp.is_some() {
                        return Err(malformed("more than one timestamp"));
                    }
                    let value = value.trim();
                    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(malformed("the timestamp is not a decimal number"));
                    }
                    timestamp = Some(
                        value
                            .parse::<u64>()
                            .map_err(|_| malformed("the timestamp is out of range"))?,
                    );
                }
                "v1" => {
                    if signatures.len() >= MAX_SIGNATURES {
                        return Err(malformed("too many v1 signatures"));
                    }
                    let bytes = hex::decode(value.trim())
                        .map_err(|_| malformed("a v1 signature is not hex"))?;
                    if bytes.len() != 32 {
                        return Err(malformed("a v1 signature is not 32 bytes"));
                    }
                    signatures.push(bytes);
                }
                _ => {}
            }
        }
        let timestamp = timestamp.ok_or_else(|| malformed("no timestamp"))?;
        if signatures.is_empty() {
            return Err(VerifyError::NoSignature);
        }
        Ok(Self {
            timestamp,
            signatures,
        })
    }

    /// The signed timestamp (unix seconds).
    pub fn timestamp(&self) -> u64 {
        self.timestamp
    }

    /// Number of `v1` signatures.
    pub fn signature_count(&self) -> usize {
        self.signatures.len()
    }
}

/// The bytes that are signed: `"<timestamp>.<event id>.<body>"`.
///
/// # Errors
///
/// [`VerifyError::InvalidEventId`] unless [`is_valid_event_id`].
pub fn signed_payload(timestamp: u64, event_id: &str, body: &[u8]) -> Result<Vec<u8>, VerifyError> {
    if !is_valid_event_id(event_id) {
        return Err(VerifyError::InvalidEventId);
    }
    let prefix = format!("{timestamp}.{event_id}.");
    let mut payload = Vec::with_capacity(prefix.len() + body.len());
    payload.extend_from_slice(prefix.as_bytes());
    payload.extend_from_slice(body);
    Ok(payload)
}

/// The `Legalis-Signature` header value for the event `event_id` with
/// `body`, signed at `timestamp` (unix seconds).
///
/// # Errors
///
/// [`NetError::InvalidRequest`] for an invalid event id;
/// [`NetError::Crypto`] if the MAC cannot be computed.
pub fn sign(
    secret: &WebhookSecret,
    timestamp: u64,
    event_id: &str,
    body: &[u8],
) -> Result<String, NetError> {
    let payload = signed_payload(timestamp, event_id, body)
        .map_err(|_| NetError::invalid_request(INVALID_EVENT_ID))?;
    let tag = hmac_sha256(&secret.bytes, &payload)?;
    Ok(format!("t={timestamp},v1={}", hex::encode(tag)))
}

pub(crate) const INVALID_EVENT_ID: &str =
    "webhook event ids must be 1-200 printable ASCII characters without spaces or '.'";

/// Verify a delivery: `header` is the `Legalis-Signature` value,
/// `event_id` the `Legalis-Event-Id` value, `body` the raw request body,
/// `now` the receiver's clock.
///
/// # Errors
///
/// See [`VerifyError`].
pub fn verify(
    header: &str,
    event_id: &str,
    body: &[u8],
    secret: &WebhookSecret,
    tolerance: Duration,
    now: SystemTime,
) -> Result<Verified, VerifyError> {
    verify_with_any(
        header,
        event_id,
        body,
        std::slice::from_ref(secret),
        tolerance,
        now,
    )
}

/// Like [`verify`], accepting a signature made with any of `secrets` (for
/// secret rotation).
///
/// # Errors
///
/// See [`VerifyError`]; [`VerifyError::Mismatch`] also when `secrets` is
/// empty.
pub fn verify_with_any(
    header: &str,
    event_id: &str,
    body: &[u8],
    secrets: &[WebhookSecret],
    tolerance: Duration,
    now: SystemTime,
) -> Result<Verified, VerifyError> {
    let parsed = SignatureHeader::parse(header)?;
    let now_secs = unix_seconds(now).ok_or(VerifyError::ClockBeforeEpoch)?;
    let difference = now_secs.abs_diff(parsed.timestamp);
    if difference > tolerance.as_secs() {
        return Err(VerifyError::OutsideTolerance {
            timestamp: parsed.timestamp,
            now: now_secs,
        });
    }
    let payload = signed_payload(parsed.timestamp, event_id, body)?;
    // Check every combination without stopping early on a match, so the
    // time taken does not reveal which secret or signature matched.
    let mut matched = false;
    for secret in secrets {
        for signature in &parsed.signatures {
            matched |= hmac_sha256_verify(&secret.bytes, &payload, signature);
        }
    }
    if matched {
        Ok(Verified {
            timestamp: parsed.timestamp,
            event_id: event_id.to_string(),
        })
    } else {
        Err(VerifyError::Mismatch)
    }
}

pub(crate) fn unix_seconds(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "evt_unit";

    fn secret(byte: u8) -> WebhookSecret {
        WebhookSecret {
            bytes: vec![byte; 32],
        }
    }

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn signature_is_hmac_over_timestamp_dot_body() -> Result<(), NetError> {
        // Independent computation of the documented construction.
        let key = vec![7_u8; 32];
        let expected = hmac_sha256(&key, b"1700000000.evt_1.hello")?;
        let header = sign(&WebhookSecret::new(key)?, 1_700_000_000, "evt_1", b"hello")?;
        assert_eq!(header, format!("t=1700000000,v1={}", hex::encode(expected)));
        Ok(())
    }

    #[test]
    fn short_secrets_are_rejected() {
        assert!(WebhookSecret::new(vec![0_u8; 15]).is_err());
        assert!(!format!("{:?}", secret(0x41)).contains("AAAA"));
    }

    #[test]
    fn tolerance_applies_in_both_directions() -> Result<(), NetError> {
        let s = secret(1);
        let header = sign(&s, 1_000, ID, b"b")?;
        let tol = Duration::from_secs(60);
        assert!(verify(&header, ID, b"b", &s, tol, at(1_060)).is_ok());
        assert!(verify(&header, ID, b"b", &s, tol, at(940)).is_ok());
        assert_eq!(
            verify(&header, ID, b"b", &s, tol, at(1_061)),
            Err(VerifyError::OutsideTolerance {
                timestamp: 1_000,
                now: 1_061
            })
        );
        assert!(matches!(
            verify(&header, ID, b"b", &s, tol, at(939)),
            Err(VerifyError::OutsideTolerance { .. })
        ));
        Ok(())
    }

    #[test]
    fn tampering_is_detected() -> Result<(), NetError> {
        let s = secret(2);
        let header = sign(&s, 500, ID, b"amount=10")?;
        let tol = Duration::from_secs(10);
        assert_eq!(
            verify(&header, ID, b"amount=99", &s, tol, at(500)),
            Err(VerifyError::Mismatch)
        );
        // Re-dating the header invalidates the signature.
        let redated = header.replacen("t=500", "t=505", 1);
        assert_eq!(
            verify(&redated, ID, b"amount=10", &s, tol, at(505)),
            Err(VerifyError::Mismatch)
        );
        assert_eq!(
            verify(&header, ID, b"amount=10", &secret(3), tol, at(500)),
            Err(VerifyError::Mismatch)
        );
        Ok(())
    }

    #[test]
    fn rotation_and_unknown_schemes() -> Result<(), NetError> {
        let old = secret(4);
        let new = secret(5);
        let header = sign(&old, 10, ID, b"x")?;
        let tol = Duration::from_secs(5);
        assert!(
            verify_with_any(&header, ID, b"x", &[new.clone(), old.clone()], tol, at(10)).is_ok()
        );
        assert_eq!(
            verify_with_any(&header, ID, b"x", &[], tol, at(10)),
            Err(VerifyError::Mismatch)
        );
        let both = format!(
            "{},v1={},v9=future",
            sign(&new, 10, ID, b"x")?,
            &header[header.len() - 64..]
        );
        assert!(verify(&both, ID, b"x", &old, tol, at(10)).is_ok());
        assert!(verify(&both, ID, b"x", &new, tol, at(10)).is_ok());
        Ok(())
    }

    #[test]
    fn malformed_headers() {
        for bad in [
            "",
            "v1=00",
            "t=abc,v1=00",
            "t=1,t=2,v1=00",
            "t=1,v1=zz",
            "t=-5,v1=00",
            "garbage",
        ] {
            assert!(
                matches!(
                    SignatureHeader::parse(bad),
                    Err(VerifyError::Malformed { .. })
                ),
                "{bad:?}"
            );
        }
        assert_eq!(SignatureHeader::parse("t=1"), Err(VerifyError::NoSignature));
        assert_eq!(
            SignatureHeader::parse("t=1,v0=ab"),
            Err(VerifyError::NoSignature)
        );
    }

    #[test]
    fn too_many_signatures_are_malformed() {
        let entry = format!(",v1={}", "00".repeat(32));
        let at_cap = format!("t=1{}", entry.repeat(MAX_SIGNATURES));
        assert_eq!(
            SignatureHeader::parse(&at_cap).map(|h| h.signature_count()),
            Ok(MAX_SIGNATURES)
        );
        let above = format!("t=1{}", entry.repeat(MAX_SIGNATURES + 1));
        assert!(matches!(
            SignatureHeader::parse(&above),
            Err(VerifyError::Malformed { .. })
        ));
    }

    #[test]
    fn event_id_and_body_cannot_be_shifted() -> Result<(), NetError> {
        // With '.' allowed, ("a", "b.c") and ("a.b", "c") would sign the
        // same bytes; ids containing '.' are refused on both sides.
        let s = secret(6);
        let header = sign(&s, 10, "a", b"b.c")?;
        assert!(verify(&header, "a", b"b.c", &s, Duration::from_secs(5), at(10)).is_ok());
        assert_eq!(
            verify(&header, "a.b", b"c", &s, Duration::from_secs(5), at(10)),
            Err(VerifyError::InvalidEventId)
        );
        assert!(sign(&s, 10, "a.b", b"c").is_err());
        for bad in ["", "has space", "dot.ted", "tab\t"] {
            assert!(!is_valid_event_id(bad), "{bad:?}");
        }
        assert!(!is_valid_event_id(&"x".repeat(MAX_EVENT_ID_LEN + 1)));
        assert!(is_valid_event_id(&"x".repeat(MAX_EVENT_ID_LEN)));
        Ok(())
    }

    #[test]
    fn the_event_id_is_authenticated() -> Result<(), NetError> {
        let s = secret(7);
        let header = sign(&s, 10, "evt_a", b"x")?;
        let verified = verify(&header, "evt_a", b"x", &s, Duration::from_secs(5), at(10));
        assert_eq!(
            verified.map(|v| v.event_id().to_string()),
            Ok("evt_a".to_string())
        );
        assert_eq!(
            verify(&header, "evt_b", b"x", &s, Duration::from_secs(5), at(10)),
            Err(VerifyError::Mismatch)
        );
        Ok(())
    }
}

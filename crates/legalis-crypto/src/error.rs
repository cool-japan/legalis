//! The single error type of `legalis-crypto`.
//!
//! Every fallible function in this crate returns [`CryptoError`]. The error
//! never carries secret material: messages are built only from lengths,
//! algorithm names, key identifiers (which are public labels), indices and
//! static descriptions.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::{encoding, CryptoError};
//!
//! let err = encoding::hex_decode("zz").unwrap_err();
//! assert!(matches!(err, CryptoError::Malformed { .. }));
//! assert!(err.is_malformed());
//! ```

use std::borrow::Cow;
use std::fmt;
use std::ops::Deref;

/// Errors returned by `legalis-crypto`.
///
/// The enum is `#[non_exhaustive]`: match it with a wildcard arm, or use the
/// `is_*` helpers, so that new variants can be added without breaking callers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CryptoError {
    /// The input is structurally invalid: wrong length, bad encoding,
    /// truncated envelope, out-of-range parameter, non-canonical form.
    #[error("malformed {what}: {reason}")]
    Malformed {
        /// What was being parsed or checked (for example `"AEAD envelope"`).
        what: &'static str,
        /// Why it was rejected. Never contains secret bytes.
        reason: Cow<'static, str>,
    },

    /// A cryptographic check failed: MAC or AEAD tag mismatch, password
    /// mismatch, Merkle proof that does not reproduce the root, signature
    /// that does not verify.
    #[error("verification failed: {what}")]
    VerificationFailed {
        /// What failed to verify (for example `"HMAC-SHA256 tag"`).
        what: &'static str,
    },

    /// The algorithm named by the input is not supported by this build.
    #[error("unsupported algorithm: {algorithm}")]
    UnsupportedAlgorithm {
        /// The algorithm identifier as found in the input.
        algorithm: Cow<'static, str>,
    },

    /// The format version named by the input is not supported.
    #[error("unsupported {what} version {version}")]
    UnsupportedVersion {
        /// The format whose version was read.
        what: &'static str,
        /// The version number found.
        version: u32,
    },

    /// No key with the requested identifier is available.
    #[error("key not found: {key_id}")]
    KeyNotFound {
        /// The key identifier that was looked up (a public label).
        key_id: String,
    },

    /// A backend or setting required by the operation has not been
    /// configured. Returned instead of a silent no-op.
    #[error("not configured: {what}")]
    NotConfigured {
        /// What is missing.
        what: Cow<'static, str>,
    },

    /// A documented safety limit would be exceeded (maximum message size,
    /// maximum tree size, maximum cost parameter).
    #[error("limit exceeded: {what}")]
    LimitExceeded {
        /// Which limit.
        what: Cow<'static, str>,
    },

    /// A hash chain did not verify. `index` is the zero-based position of
    /// the first link that is broken.
    #[error("hash chain broken at index {index}: {reason}")]
    ChainBroken {
        /// Zero-based index of the first broken link.
        index: u64,
        /// Why that link is broken.
        reason: Cow<'static, str>,
    },

    /// The key exists but may not be used for this operation: it is revoked,
    /// outside its validity window, or retired.
    #[error("key {key_id} unusable: {reason}")]
    KeyUnusable {
        /// The key identifier (a public label).
        key_id: String,
        /// Why the key may not be used.
        reason: Cow<'static, str>,
    },

    /// A token's claim failed validation (expired, not yet valid, wrong
    /// issuer or audience, missing required claim). The signature itself may
    /// have been valid.
    #[error("claim {claim} rejected: {reason}")]
    ClaimRejected {
        /// The claim name (for example `"exp"`).
        claim: &'static str,
        /// Why it was rejected.
        reason: Cow<'static, str>,
    },

    /// A file-system operation of a key store failed.
    #[error("I/O error ({context}): {kind}")]
    Io {
        /// A static description of the operation.
        context: &'static str,
        /// The kind of the underlying I/O error.
        kind: std::io::ErrorKind,
    },

    /// The operation is well-formed but outside what this crate implements
    /// (for example a zero-knowledge predicate that needs a general
    /// circuit). Returned instead of an approximation.
    ///
    /// `what` reads as text (it dereferences to `str`) and carries a
    /// machine-readable [`UnsupportedKind`] ([`CryptoError::unsupported_kind`]):
    /// tell an unsupported multihash (the data cannot be verified) from an
    /// unsupported multibase prefix (the text is malformed) by the kind,
    /// never by the wording.
    #[error("unsupported: {what}")]
    Unsupported {
        /// The construct that is not supported: text and kind.
        what: UnsupportedDetail,
    },

    /// A remote key service (cloud KMS, HSM over the network) failed. The
    /// text a service sends back never appears here (it is not trusted and
    /// may be long); log it where the transport is handled.
    #[error("remote key service {service}: {kind}")]
    Remote {
        /// The backend name (for example `"aws-kms"`), at most 64 bytes.
        service: Cow<'static, str>,
        /// What happened.
        kind: RemoteFailure,
    },

    /// A proof was requested for a statement that the supplied secret
    /// inputs do not satisfy (the predicate is false for the witness, or an
    /// opening does not match its commitment). No proof is produced. The
    /// message never contains the secret inputs.
    #[error("statement not satisfied: {what}")]
    NotSatisfied {
        /// What is not satisfied, in words.
        what: &'static str,
    },

    /// A differential-privacy accountant refused a release: charging
    /// `requested` would exceed the budget. Nothing was charged and nothing
    /// was released. Both amounts are public privacy parameters.
    #[error("privacy budget exhausted: requested {requested}, remaining {remaining}")]
    BudgetExhausted {
        /// The cost of the refused release.
        requested: Box<crate::dp::PrivacyCost>,
        /// What the budget still allows, in the budget's own terms.
        remaining: Box<crate::dp::PrivacyCost>,
    },

    /// A threshold protocol cannot go on: fewer participants than its
    /// threshold remain (for example a secure-aggregation round in which
    /// too many clients dropped out). No partial result is produced.
    #[error("{what}: {available} participants, at least {required} required")]
    QuorumNotReached {
        /// Which step could not reach its threshold.
        what: &'static str,
        /// The threshold.
        required: usize,
        /// How many participants were available.
        available: usize,
    },

    /// The operating system's randomness source failed.
    #[error("randomness source unavailable")]
    RandomnessUnavailable,

    /// An internal invariant of a backend failed. This indicates a bug, not
    /// bad input.
    #[error("internal cryptography error: {context}")]
    Internal {
        /// A static description of where the failure happened.
        context: &'static str,
    },
}

/// What kind of construct a [`CryptoError::Unsupported`] refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnsupportedKind {
    /// Anything not listed below.
    Other,
    /// A multibase prefix (the text cannot be decoded: malformed for the
    /// caller).
    MultibasePrefix,
    /// A multihash function (the data cannot be verified).
    Multihash,
    /// A multicodec code or name.
    Multicodec,
    /// A CID version or a CIDv0 restriction.
    CidVersion,
    /// A `did:key` key type.
    DidKeyType,
}

/// The description of an unsupported construct: text plus an
/// [`UnsupportedKind`]. It dereferences to the text, and converts from
/// `&'static str`, `String` and `Cow<'static, str>` (kind
/// [`UnsupportedKind::Other`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedDetail {
    text: Cow<'static, str>,
    kind: UnsupportedKind,
}

impl UnsupportedDetail {
    /// A description of `kind`.
    #[must_use]
    pub fn new(kind: UnsupportedKind, text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            text: text.into(),
            kind,
        }
    }

    /// The kind.
    #[must_use]
    pub fn kind(&self) -> UnsupportedKind {
        self.kind
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl Deref for UnsupportedDetail {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for UnsupportedDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<&'static str> for UnsupportedDetail {
    fn from(text: &'static str) -> Self {
        Self::new(UnsupportedKind::Other, text)
    }
}

impl From<String> for UnsupportedDetail {
    fn from(text: String) -> Self {
        Self::new(UnsupportedKind::Other, text)
    }
}

impl From<Cow<'static, str>> for UnsupportedDetail {
    fn from(text: Cow<'static, str>) -> Self {
        Self::new(UnsupportedKind::Other, text)
    }
}

/// What went wrong with a remote key service ([`CryptoError::Remote`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RemoteFailure {
    /// The service could not be reached or answered with a server error;
    /// nothing was done. Retrying later may succeed.
    Unavailable,
    /// The service refused the caller's credentials or permissions.
    AccessDenied,
    /// The service is rate-limiting the caller; retry after a delay.
    Throttled,
    /// The request may or may not have taken effect (a time-out or a lost
    /// connection after the request was sent). Do not assume either: check
    /// the service's state before repeating a non-idempotent operation.
    OutcomeUnknown,
}

impl fmt::Display for RemoteFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RemoteFailure::Unavailable => "unavailable",
            RemoteFailure::AccessDenied => "access denied",
            RemoteFailure::Throttled => "throttled",
            RemoteFailure::OutcomeUnknown => "outcome unknown",
        })
    }
}

/// Longest backend name kept in [`CryptoError::Remote`].
const MAX_SERVICE_NAME_LEN: usize = 64;

impl CryptoError {
    /// A [`CryptoError::Remote`] for a key-service backend outside this
    /// crate (an implementation of [`crate::keystore::KeyBackend`]).
    /// `service` is the backend's own name, cut to 64 bytes at a character
    /// boundary; never pass the service's response text.
    #[must_use]
    pub fn remote(kind: RemoteFailure, service: impl Into<Cow<'static, str>>) -> Self {
        let mut service = service.into();
        if service.len() > MAX_SERVICE_NAME_LEN {
            let cut = (0..=MAX_SERVICE_NAME_LEN)
                .rev()
                .find(|&i| service.is_char_boundary(i))
                .unwrap_or(0);
            service = Cow::Owned(service.get(..cut).unwrap_or_default().to_owned());
        }
        Self::Remote { service, kind }
    }

    /// A [`CryptoError::Unsupported`] of a given kind.
    #[must_use]
    pub fn unsupported_of(kind: UnsupportedKind, what: impl Into<Cow<'static, str>>) -> Self {
        Self::Unsupported {
            what: UnsupportedDetail::new(kind, what),
        }
    }

    /// The kind of a [`CryptoError::Unsupported`] (`None` for every other
    /// variant).
    #[must_use]
    pub fn unsupported_kind(&self) -> Option<UnsupportedKind> {
        match self {
            Self::Unsupported { what } => Some(what.kind()),
            _ => None,
        }
    }

    /// The failure of a [`CryptoError::Remote`].
    #[must_use]
    pub fn remote_failure(&self) -> Option<RemoteFailure> {
        match self {
            Self::Remote { kind, .. } => Some(*kind),
            _ => None,
        }
    }

    /// `true` for [`CryptoError::Remote`].
    #[must_use]
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    /// `true` for a remote service that is unavailable.
    #[must_use]
    pub fn is_remote_unavailable(&self) -> bool {
        self.remote_failure() == Some(RemoteFailure::Unavailable)
    }

    /// `true` for a remote service that denied access.
    #[must_use]
    pub fn is_access_denied(&self) -> bool {
        self.remote_failure() == Some(RemoteFailure::AccessDenied)
    }

    /// `true` for a remote service that throttled the caller.
    #[must_use]
    pub fn is_throttled(&self) -> bool {
        self.remote_failure() == Some(RemoteFailure::Throttled)
    }

    /// `true` when a remote operation may or may not have taken effect.
    #[must_use]
    pub fn is_outcome_unknown(&self) -> bool {
        self.remote_failure() == Some(RemoteFailure::OutcomeUnknown)
    }

    /// Builds a [`CryptoError::Malformed`].
    pub(crate) fn malformed(what: &'static str, reason: impl Into<Cow<'static, str>>) -> Self {
        Self::Malformed {
            what,
            reason: reason.into(),
        }
    }

    /// Builds a [`CryptoError::VerificationFailed`].
    pub(crate) fn verification(what: &'static str) -> Self {
        Self::VerificationFailed { what }
    }

    /// Builds a [`CryptoError::Unsupported`] of kind
    /// [`UnsupportedKind::Other`].
    pub(crate) fn unsupported(what: impl Into<Cow<'static, str>>) -> Self {
        Self::unsupported_of(UnsupportedKind::Other, what)
    }

    /// Builds a [`CryptoError::NotSatisfied`].
    pub(crate) fn not_satisfied(what: &'static str) -> Self {
        Self::NotSatisfied { what }
    }

    /// Builds a [`CryptoError::LimitExceeded`].
    pub(crate) fn limit(what: impl Into<Cow<'static, str>>) -> Self {
        Self::LimitExceeded { what: what.into() }
    }

    /// Builds a [`CryptoError::Io`] from an I/O error.
    pub(crate) fn io(context: &'static str, err: &std::io::Error) -> Self {
        Self::Io {
            context,
            kind: err.kind(),
        }
    }

    /// Maps a backend (OxiCrypto) error to this crate's error.
    ///
    /// Deliberately not a public `From` impl: the backend's error type is not
    /// part of this crate's public API.
    pub(crate) fn from_backend(what: &'static str, err: oxicrypto_core::CryptoError) -> Self {
        use oxicrypto_core::CryptoError as B;
        match err {
            B::InvalidTag | B::Sign => Self::VerificationFailed { what },
            B::InvalidKey => Self::malformed(what, "invalid key length"),
            B::InvalidNonce => Self::malformed(what, "invalid nonce length"),
            B::BufferTooSmall => Self::malformed(what, "buffer too small"),
            B::BadInput => Self::malformed(what, "input rejected by the primitive"),
            B::Encoding => Self::malformed(what, "encoding rejected by the primitive"),
            B::UnsupportedAlgorithm => Self::UnsupportedAlgorithm {
                algorithm: Cow::Borrowed(what),
            },
            B::Rng => Self::RandomnessUnavailable,
            B::Kex | B::Internal(_) => Self::Internal { context: what },
        }
    }

    /// `true` for [`CryptoError::Malformed`].
    #[must_use]
    pub fn is_malformed(&self) -> bool {
        matches!(self, Self::Malformed { .. })
    }

    /// `true` for [`CryptoError::VerificationFailed`].
    #[must_use]
    pub fn is_verification_failure(&self) -> bool {
        matches!(self, Self::VerificationFailed { .. })
    }

    /// `true` for [`CryptoError::NotConfigured`].
    #[must_use]
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::NotConfigured { .. })
    }

    /// `true` for [`CryptoError::KeyNotFound`].
    #[must_use]
    pub fn is_key_not_found(&self) -> bool {
        matches!(self, Self::KeyNotFound { .. })
    }

    /// `true` for [`CryptoError::KeyUnusable`].
    #[must_use]
    pub fn is_key_unusable(&self) -> bool {
        matches!(self, Self::KeyUnusable { .. })
    }

    /// `true` for [`CryptoError::ClaimRejected`].
    #[must_use]
    pub fn is_claim_rejected(&self) -> bool {
        matches!(self, Self::ClaimRejected { .. })
    }

    /// `true` for [`CryptoError::Io`].
    #[must_use]
    pub fn is_io(&self) -> bool {
        matches!(self, Self::Io { .. })
    }

    /// `true` for [`CryptoError::UnsupportedAlgorithm`],
    /// [`CryptoError::UnsupportedVersion`] and [`CryptoError::Unsupported`].
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedAlgorithm { .. }
                | Self::UnsupportedVersion { .. }
                | Self::Unsupported { .. }
        )
    }

    /// `true` for [`CryptoError::NotSatisfied`].
    #[must_use]
    pub fn is_not_satisfied(&self) -> bool {
        matches!(self, Self::NotSatisfied { .. })
    }

    /// `true` for [`CryptoError::LimitExceeded`].
    #[must_use]
    pub fn is_limit_exceeded(&self) -> bool {
        matches!(self, Self::LimitExceeded { .. })
    }

    /// `true` for [`CryptoError::QuorumNotReached`].
    #[must_use]
    pub fn is_quorum_not_reached(&self) -> bool {
        matches!(self, Self::QuorumNotReached { .. })
    }

    /// `true` for [`CryptoError::BudgetExhausted`].
    #[must_use]
    pub fn is_budget_exhausted(&self) -> bool {
        matches!(self, Self::BudgetExhausted { .. })
    }
}

/// Shorthand for `Result<T, CryptoError>`.
pub type Result<T> = std::result::Result<T, CryptoError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_errors_map_to_typed_variants() {
        use oxicrypto_core::CryptoError as B;
        assert!(CryptoError::from_backend("x", B::InvalidTag).is_verification_failure());
        assert!(CryptoError::from_backend("x", B::BadInput).is_malformed());
        assert_eq!(
            CryptoError::from_backend("x", B::Rng),
            CryptoError::RandomnessUnavailable
        );
        assert!(matches!(
            CryptoError::from_backend("x", B::Internal("boom")),
            CryptoError::Internal { context: "x" }
        ));
    }

    #[test]
    fn zero_knowledge_variants_classify() {
        let e = CryptoError::unsupported("regular-expression match");
        assert!(e.is_unsupported());
        assert_eq!(e.to_string(), "unsupported: regular-expression match");
        let e = CryptoError::not_satisfied("the witness does not satisfy the predicate");
        assert!(e.is_not_satisfied() && !e.is_verification_failure());
        assert!(CryptoError::limit("x").is_limit_exceeded());
    }

    #[test]
    fn unsupported_detail_reads_as_text_and_keeps_its_kind() {
        let e = CryptoError::unsupported_of(UnsupportedKind::Multihash, "multihash code 0x1");
        assert_eq!(e.unsupported_kind(), Some(UnsupportedKind::Multihash));
        assert_eq!(e.to_string(), "unsupported: multihash code 0x1");
        let CryptoError::Unsupported { what } = &e else {
            panic!("variant");
        };
        assert!(what.contains("multihash"));
        let literal = CryptoError::Unsupported { what: "x".into() };
        assert_eq!(literal.unsupported_kind(), Some(UnsupportedKind::Other));
        assert_eq!(CryptoError::RandomnessUnavailable.unsupported_kind(), None);
    }

    #[test]
    fn remote_failures_classify_and_bound_the_service_name() {
        let e = CryptoError::remote(RemoteFailure::Throttled, "aws-kms");
        assert!(e.is_remote() && e.is_throttled() && !e.is_access_denied());
        assert_eq!(e.to_string(), "remote key service aws-kms: throttled");
        for (kind, check) in [
            (
                RemoteFailure::Unavailable,
                CryptoError::is_remote_unavailable as fn(&CryptoError) -> bool,
            ),
            (RemoteFailure::AccessDenied, CryptoError::is_access_denied),
            (
                RemoteFailure::OutcomeUnknown,
                CryptoError::is_outcome_unknown,
            ),
        ] {
            assert!(check(&CryptoError::remote(kind, "x")));
        }
        // A multi-byte character straddling the 64-byte limit is not split.
        let long = format!("{}é{}", "a".repeat(63), "b".repeat(100));
        let CryptoError::Remote { service, .. } =
            CryptoError::remote(RemoteFailure::Unavailable, long)
        else {
            panic!("variant");
        };
        assert_eq!(service.len(), 63);
    }

    #[test]
    fn display_is_informative() {
        let e = CryptoError::ChainBroken {
            index: 7,
            reason: "digest mismatch".into(),
        };
        assert_eq!(
            e.to_string(),
            "hash chain broken at index 7: digest mismatch"
        );
    }
}

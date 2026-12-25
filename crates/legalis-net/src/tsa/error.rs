//! Typed failures of the time-stamp client and verifier.

use std::fmt;
use std::time::{Duration, SystemTime};

/// `PKIStatus` of a time-stamp response (RFC 3161 section 2.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PkiStatus {
    /// 0: a token is present, as requested.
    Granted,
    /// 1: a token is present, with modifications.
    GrantedWithMods,
    /// 2: the request was rejected.
    Rejection,
    /// 3: not yet processed.
    Waiting,
    /// 4: a revocation is imminent.
    RevocationWarning,
    /// 5: a revocation has occurred.
    RevocationNotification,
    /// Any other value.
    Unknown(i64),
}

impl PkiStatus {
    pub(crate) fn from_i64(value: i64) -> Self {
        match value {
            0 => Self::Granted,
            1 => Self::GrantedWithMods,
            2 => Self::Rejection,
            3 => Self::Waiting,
            4 => Self::RevocationWarning,
            5 => Self::RevocationNotification,
            other => Self::Unknown(other),
        }
    }

    /// The numeric value.
    pub fn code(self) -> i64 {
        match self {
            Self::Granted => 0,
            Self::GrantedWithMods => 1,
            Self::Rejection => 2,
            Self::Waiting => 3,
            Self::RevocationWarning => 4,
            Self::RevocationNotification => 5,
            Self::Unknown(other) => other,
        }
    }

    /// Whether a token accompanies the status (granted, with or without
    /// modifications).
    pub fn is_granted(self) -> bool {
        matches!(self, Self::Granted | Self::GrantedWithMods)
    }
}

impl fmt::Display for PkiStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Granted => "granted",
            Self::GrantedWithMods => "grantedWithMods",
            Self::Rejection => "rejection",
            Self::Waiting => "waiting",
            Self::RevocationWarning => "revocationWarning",
            Self::RevocationNotification => "revocationNotification",
            Self::Unknown(_) => "unknown",
        };
        write!(f, "{name} ({})", self.code())
    }
}

/// A bit of `PKIFailureInfo` (RFC 3161 section 2.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailureInfo {
    /// 0: unrecognized or unsupported algorithm.
    BadAlg,
    /// 2: transaction not permitted or supported.
    BadRequest,
    /// 5: the data submitted has the wrong format.
    BadDataFormat,
    /// 14: the TSA's time source is not available.
    TimeNotAvailable,
    /// 15: the requested policy is not supported.
    UnacceptedPolicy,
    /// 16: the requested extension is not supported.
    UnacceptedExtension,
    /// 17: the additional information is not available.
    AddInfoNotAvailable,
    /// 25: the request cannot be handled due to system failure.
    SystemFailure,
    /// Any other bit.
    Other(u32),
}

impl FailureInfo {
    pub(crate) fn from_bit(bit: u32) -> Self {
        match bit {
            0 => Self::BadAlg,
            2 => Self::BadRequest,
            5 => Self::BadDataFormat,
            14 => Self::TimeNotAvailable,
            15 => Self::UnacceptedPolicy,
            16 => Self::UnacceptedExtension,
            17 => Self::AddInfoNotAvailable,
            25 => Self::SystemFailure,
            other => Self::Other(other),
        }
    }

    /// The bit number.
    pub fn bit(self) -> u32 {
        match self {
            Self::BadAlg => 0,
            Self::BadRequest => 2,
            Self::BadDataFormat => 5,
            Self::TimeNotAvailable => 14,
            Self::UnacceptedPolicy => 15,
            Self::UnacceptedExtension => 16,
            Self::AddInfoNotAvailable => 17,
            Self::SystemFailure => 25,
            Self::Other(bit) => bit,
        }
    }
}

/// Why a time stamp was not obtained or did not verify. Boxed inside
/// [`crate::NetError::Tsa`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TsaError {
    /// The TSA answered with a status other than granted.
    #[error("the time-stamp authority answered {status}{}{}",
        failure_suffix(.fail_info), text_suffix(.text))]
    #[non_exhaustive]
    Rejected {
        /// The status.
        status: PkiStatus,
        /// The failure bits, if any.
        fail_info: Vec<FailureInfo>,
        /// The status text, if any.
        text: Vec<String>,
    },

    /// The response or token is not valid DER of the expected structure.
    #[error("malformed time-stamp data: {reason}")]
    #[non_exhaustive]
    Malformed {
        /// What was wrong.
        reason: String,
    },

    /// The message imprint in the token differs from the expected one:
    /// the token is for other data, or for another hash algorithm.
    #[error("the time-stamp token is for different data (message imprint mismatch)")]
    ImprintMismatch,

    /// The token's nonce differs from the request's: a replayed or
    /// substituted response.
    #[error("the time-stamp token's nonce does not match the request")]
    NonceMismatch,

    /// The request carried a nonce but the token has none.
    #[error("the time-stamp token has no nonce although the request had one")]
    NonceMissing,

    /// The token was issued under another policy than the one requested.
    #[error("the time-stamp token has policy {granted}, but {requested} was requested")]
    #[non_exhaustive]
    PolicyMismatch {
        /// The requested policy OID.
        requested: String,
        /// The policy OID in the token.
        granted: String,
    },

    /// An algorithm in the token is not supported by the verifier.
    #[error("unsupported {what} algorithm {oid}")]
    #[non_exhaustive]
    UnsupportedAlgorithm {
        /// Which algorithm: `"digest"`, `"signature"`, `"public key"`.
        what: &'static str,
        /// Its OID.
        oid: String,
    },

    /// The signed attributes are missing, duplicated or wrong
    /// (content-type, message-digest).
    #[error("invalid signed attributes: {reason}")]
    #[non_exhaustive]
    SignedAttributes {
        /// What was wrong.
        reason: String,
    },

    /// The ESS signing-certificate attribute does not identify the
    /// certificate that signed the token.
    #[error("the signing-certificate attribute does not match the signer: {reason}")]
    #[non_exhaustive]
    SigningCertificateMismatch {
        /// What was wrong.
        reason: String,
    },

    /// No certificate matching the signer identifier was found, neither in
    /// the token nor among the configured certificates.
    #[error("the time-stamp signer certificate was not found")]
    SignerNotFound,

    /// The signature over the signed attributes does not verify.
    #[error("the time-stamp token's signature is invalid")]
    SignatureInvalid,

    /// The signer certificate does not chain to a trust anchor, or a
    /// certificate of the chain was not valid at `genTime`.
    #[error("the time-stamp signer certificate is not trusted: {reason}")]
    #[non_exhaustive]
    CertificateChain {
        /// The path-validation failure.
        reason: String,
    },

    /// A certificate of the signer's path is revoked: at or before
    /// `genTime`, or at any time for a key compromise or without a reason
    /// code (RFC 3161 section 4: such tokens can no longer be trusted).
    /// Reported only under a
    /// [`super::TimeStampVerifierBuilder::revocation`] policy that checks.
    #[error("the time-stamp signer certificate is revoked: {reason}")]
    #[non_exhaustive]
    CertificateRevoked {
        /// The certificate and the revocation.
        reason: String,
    },

    /// The revocation policy requires a status and no usable CRL gave one.
    #[error("the revocation status of the time-stamp signer is not established: {reason}")]
    #[non_exhaustive]
    RevocationUnavailable {
        /// Why no CRL could be used.
        reason: String,
    },

    /// The signer certificate is not a time-stamping certificate
    /// (RFC 3161 section 2.3: a critical extended key usage containing
    /// only `id-kp-timeStamping`).
    #[error("the signer certificate is not a time-stamping certificate: {reason}")]
    #[non_exhaustive]
    CertificatePurpose {
        /// What was wrong.
        reason: String,
    },

    /// `genTime` is further from the verifier's clock than allowed.
    #[error("the time-stamp genTime is {} from the local clock (tolerance {tolerance:?})",
        skew_text(*.gen_time, *.now))]
    #[non_exhaustive]
    GenTimeOutOfTolerance {
        /// The time in the token.
        gen_time: SystemTime,
        /// The verifier's clock.
        now: SystemTime,
        /// The allowed difference.
        tolerance: Duration,
    },
}

fn failure_suffix(info: &[FailureInfo]) -> String {
    if info.is_empty() {
        String::new()
    } else {
        let bits: Vec<String> = info.iter().map(|i| format!("{i:?}")).collect();
        format!(" [{}]", bits.join(", "))
    }
}

fn text_suffix(text: &[String]) -> String {
    if text.is_empty() {
        String::new()
    } else {
        format!(": {}", text.join("; "))
    }
}

fn skew_text(gen_time: SystemTime, now: SystemTime) -> String {
    match gen_time.duration_since(now) {
        Ok(ahead) => format!("{ahead:?} ahead"),
        Err(e) => format!("{:?} behind", e.duration()),
    }
}

impl TsaError {
    pub(crate) fn malformed(reason: impl Into<String>) -> Self {
        Self::Malformed {
            reason: reason.into(),
        }
    }
}

impl From<TsaError> for crate::NetError {
    fn from(error: TsaError) -> Self {
        Self::Tsa(Box::new(error))
    }
}

impl From<crate::asn1::Asn1Error> for TsaError {
    fn from(error: crate::asn1::Asn1Error) -> Self {
        Self::malformed(error.to_string())
    }
}

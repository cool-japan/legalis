//! Errors of the key-management clients.

use std::fmt;

use legalis_crypto::CryptoError;

use crate::error::{NetError, TimeoutScope, TransportKind};

/// Which service produced a [`KmsError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KmsProvider {
    /// AWS Key Management Service.
    AwsKms,
    /// Azure Key Vault (keys API).
    AzureKeyVault,
    /// The Microsoft Entra ID token endpoint.
    EntraId,
}

impl fmt::Display for KmsProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AwsKms => "AWS KMS",
            Self::AzureKeyVault => "Azure Key Vault",
            Self::EntraId => "Entra ID",
        })
    }
}

/// A failure of a key-management service or of a local check of its answer.
///
/// Messages never contain key material, plaintext, tokens or secrets: only
/// the service's error code and message, key identifiers and lengths.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KmsError {
    /// The service refused the request (any error not covered by a more
    /// specific variant).
    #[error("{provider} refused the request with HTTP {status} {code}: {message}")]
    Service {
        /// The service.
        provider: KmsProvider,
        /// The HTTP status.
        status: u16,
        /// The service's error code (`ValidationException`, `BadParameter`,
        /// ...).
        code: String,
        /// The service's message.
        message: String,
    },
    /// The credentials were refused or lack the permission. Never retried.
    #[error("{provider} denied access ({code}): {message}")]
    AccessDenied {
        /// The service.
        provider: KmsProvider,
        /// The service's error code.
        code: String,
        /// The service's message.
        message: String,
    },
    /// The key (or key version) does not exist.
    #[error("{provider}: key {key} not found")]
    NotFound {
        /// The service.
        provider: KmsProvider,
        /// The key identifier that was used.
        key: String,
    },
    /// The key exists but cannot do this: disabled, pending deletion, a key
    /// usage or operation that excludes it, or retired by this crate.
    #[error("{provider}: key {key} cannot be used: {reason}")]
    KeyUnusable {
        /// The service.
        provider: KmsProvider,
        /// The key identifier.
        key: String,
        /// Why.
        reason: String,
    },
    /// The service kept refusing for throttling after every retry the
    /// retry policy allows.
    #[error("{provider} throttled the request ({code}) after {attempts} attempts")]
    Throttled {
        /// The service.
        provider: KmsProvider,
        /// The throttling error code.
        code: String,
        /// Attempts made.
        attempts: u32,
    },
    /// A request that is not safe to repeat (creating a key, rotating) may
    /// or may not have been applied: the connection broke after it was
    /// sent, or the service answered with an internal error.
    #[error("the outcome of {operation} at {provider} is unknown: {reason}")]
    OutcomeUnknown {
        /// The service.
        provider: KmsProvider,
        /// The operation.
        operation: String,
        /// What happened.
        reason: String,
    },
    /// The service returned a signature that does not verify against the
    /// key's public half (a faulty service, or an impersonated one when
    /// the public key is pinned or was cached before). The signature
    /// is not handed out.
    #[error("{provider} returned a signature that does not verify under key {key}")]
    SignatureMismatch {
        /// The service.
        provider: KmsProvider,
        /// The key identifier.
        key: String,
    },
    /// The service's answer could not be understood, or contradicts the
    /// request (another key id, another algorithm, a wrong length).
    #[error("malformed {provider} response: {reason}")]
    MalformedResponse {
        /// The service.
        provider: KmsProvider,
        /// Why.
        reason: String,
    },
    /// The request is invalid and was not sent.
    #[error("invalid key-management request: {reason}")]
    InvalidRequest {
        /// Why.
        reason: String,
    },
    /// The operation is not provided by the service or by this crate (an
    /// algorithm the service lacks, or one whose signatures this crate
    /// cannot verify locally).
    #[error("not supported: {what}")]
    Unsupported {
        /// What, in words.
        what: String,
    },
}

impl KmsError {
    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }

    pub(crate) fn malformed(provider: KmsProvider, reason: impl Into<String>) -> Self {
        Self::MalformedResponse {
            provider,
            reason: reason.into(),
        }
    }

    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    /// The service's error code, when there is one.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Service { code, .. }
            | Self::AccessDenied { code, .. }
            | Self::Throttled { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The service that produced the error, when one did.
    pub fn provider(&self) -> Option<KmsProvider> {
        match self {
            Self::Service { provider, .. }
            | Self::AccessDenied { provider, .. }
            | Self::NotFound { provider, .. }
            | Self::KeyUnusable { provider, .. }
            | Self::Throttled { provider, .. }
            | Self::OutcomeUnknown { provider, .. }
            | Self::SignatureMismatch { provider, .. }
            | Self::MalformedResponse { provider, .. } => Some(*provider),
            Self::InvalidRequest { .. } | Self::Unsupported { .. } => None,
        }
    }
}

impl From<KmsError> for NetError {
    fn from(error: KmsError) -> Self {
        NetError::Kms(Box::new(error))
    }
}

/// Maps a client error to the [`CryptoError`] the `KeyBackend` trait
/// returns. Only the service's code and message travel (as a static
/// context and an error kind); details are logged at `debug` without
/// secrets.
pub(crate) fn to_crypto(error: NetError, key: &str) -> CryptoError {
    use std::io::ErrorKind;
    tracing::debug!(error = %error, key, "key-management request failed");
    let io = |context: &'static str, kind: ErrorKind| CryptoError::Io { context, kind };
    match &error {
        NetError::Kms(kms) => match kms.as_ref() {
            KmsError::NotFound { .. } => CryptoError::KeyNotFound {
                key_id: key.to_string(),
            },
            KmsError::KeyUnusable { reason, .. } => CryptoError::KeyUnusable {
                key_id: key.to_string(),
                reason: reason.clone().into(),
            },
            KmsError::AccessDenied { .. } => io(
                "key-management service denied access",
                ErrorKind::PermissionDenied,
            ),
            KmsError::Throttled { .. } => io(
                "key-management service throttled the request",
                ErrorKind::ResourceBusy,
            ),
            KmsError::OutcomeUnknown { .. } => io(
                "outcome of the key-management request is unknown",
                ErrorKind::Interrupted,
            ),
            KmsError::SignatureMismatch { .. } => CryptoError::VerificationFailed {
                what: "signature returned by the key-management service",
            },
            KmsError::MalformedResponse { reason, .. } => CryptoError::Malformed {
                what: "key-management service response",
                reason: reason.clone().into(),
            },
            KmsError::InvalidRequest { reason } => CryptoError::Malformed {
                what: "key-management request",
                reason: reason.clone().into(),
            },
            KmsError::Unsupported { what } => CryptoError::Unsupported {
                what: what.clone().into(),
            },
            KmsError::Service { code, .. }
                if matches!(
                    code.as_str(),
                    "InvalidCiphertextException"
                        | "KMSInvalidSignatureException"
                        | "IncorrectKeyException"
                ) =>
            {
                CryptoError::VerificationFailed {
                    what: "ciphertext or signature checked by the key-management service",
                }
            }
            KmsError::Service { .. } => io(
                "key-management service refused the request",
                ErrorKind::Other,
            ),
        },
        NetError::NotConfigured { what, .. } => CryptoError::NotConfigured {
            what: what.clone().into(),
        },
        NetError::Crypto { reason, .. } => CryptoError::Malformed {
            what: "key-management operation",
            reason: reason.clone().into(),
        },
        NetError::Timeout {
            scope: TimeoutScope::Attempt | TimeoutScope::Total | TimeoutScope::Operation,
            ..
        } => io("key-management request timed out", ErrorKind::TimedOut),
        NetError::Transport { kind, .. } => match kind {
            TransportKind::Connect => io(
                "cannot connect to the key-management service",
                ErrorKind::ConnectionRefused,
            ),
            _ => io(
                "connection to the key-management service failed",
                ErrorKind::ConnectionAborted,
            ),
        },
        NetError::RetryExhausted { last, .. } => {
            let inner = match last.as_ref() {
                NetError::Kms(k) => NetError::Kms(k.clone()),
                other => NetError::protocol(other.to_string()),
            };
            to_crypto(inner, key)
        }
        _ => io("key-management request failed", ErrorKind::Other),
    }
}

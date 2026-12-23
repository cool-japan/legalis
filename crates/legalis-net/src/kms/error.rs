//! Errors of the key-management clients.

use std::fmt;

use legalis_crypto::{CryptoError, RemoteFailure};

use crate::error::{NetError, TransportKind};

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
/// returns. Only typed facts travel: the key id, a static context, and for
/// failures of the service itself a [`CryptoError::Remote`] naming
/// `service` (the backend's own name, never the service's text) with the
/// [`RemoteFailure`] kind. Details are logged at `debug` without secrets.
///
/// * access refused: [`RemoteFailure::AccessDenied`];
/// * throttling after every retry: [`RemoteFailure::Throttled`];
/// * a connection that could not be made, or an HTTP 5xx answer to a
///   request that is safe to repeat: [`RemoteFailure::Unavailable`];
/// * a time-out, a connection lost after the request was sent, or the
///   client's own [`KmsError::OutcomeUnknown`]:
///   [`RemoteFailure::OutcomeUnknown`];
/// * a refused request (HTTP 4xx other than the above):
///   [`CryptoError::Malformed`] naming the service's error code.
pub(crate) fn to_crypto(error: NetError, key: &str, service: &'static str) -> CryptoError {
    tracing::debug!(error = %error, key, service, "key-management request failed");
    classify(&error, key, service)
}

fn classify(error: &NetError, key: &str, service: &'static str) -> CryptoError {
    let remote = |kind: RemoteFailure| CryptoError::remote(kind, service);
    match error {
        NetError::Kms(kms) => match kms.as_ref() {
            KmsError::NotFound { .. } => CryptoError::KeyNotFound {
                key_id: key.to_string(),
            },
            KmsError::KeyUnusable { reason, .. } => CryptoError::KeyUnusable {
                key_id: key.to_string(),
                reason: reason.clone().into(),
            },
            KmsError::AccessDenied { .. } => remote(RemoteFailure::AccessDenied),
            KmsError::Throttled { .. } => remote(RemoteFailure::Throttled),
            KmsError::OutcomeUnknown { .. } => remote(RemoteFailure::OutcomeUnknown),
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
            KmsError::Service { status, .. } if *status >= 500 => {
                remote(RemoteFailure::Unavailable)
            }
            KmsError::Service { code, .. } => CryptoError::Malformed {
                what: "key-management request refused by the service",
                reason: crate::kms::error::bounded_code(code).into(),
            },
        },
        NetError::NotConfigured { what, .. } => CryptoError::NotConfigured {
            what: what.clone().into(),
        },
        NetError::Crypto { reason, .. } => CryptoError::Malformed {
            what: "key-management operation",
            reason: reason.clone().into(),
        },
        NetError::Timeout { .. } => remote(RemoteFailure::OutcomeUnknown),
        NetError::Transport { kind, .. } => match kind {
            TransportKind::Connect => remote(RemoteFailure::Unavailable),
            _ => remote(RemoteFailure::OutcomeUnknown),
        },
        NetError::Status { status, .. } if *status >= 500 => remote(RemoteFailure::Unavailable),
        NetError::RetryExhausted { last, .. } => classify(last, key, service),
        _ => CryptoError::Io {
            context: "key-management request failed",
            kind: std::io::ErrorKind::Other,
        },
    }
}

/// A service error code cut to 64 bytes at a character boundary (codes
/// are short identifiers; a longer one is not one).
pub(crate) fn bounded_code(code: &str) -> String {
    let cut = (0..=code.len().min(64))
        .rev()
        .find(|&i| code.is_char_boundary(i))
        .unwrap_or(0);
    code.get(..cut).unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kms(error: KmsError) -> NetError {
        NetError::Kms(Box::new(error))
    }

    #[test]
    fn service_failures_become_typed_remote_failures() {
        let p = KmsProvider::AwsKms;
        let cases = [
            (
                kms(KmsError::AccessDenied {
                    provider: p,
                    code: "AccessDeniedException".into(),
                    message: "no".into(),
                }),
                RemoteFailure::AccessDenied,
            ),
            (
                kms(KmsError::Throttled {
                    provider: p,
                    code: "ThrottlingException".into(),
                    attempts: 3,
                }),
                RemoteFailure::Throttled,
            ),
            (
                kms(KmsError::OutcomeUnknown {
                    provider: p,
                    operation: "CreateKey".into(),
                    reason: "reset".into(),
                }),
                RemoteFailure::OutcomeUnknown,
            ),
            (
                kms(KmsError::Service {
                    provider: p,
                    status: 503,
                    code: "KMSInternalException".into(),
                    message: "secret-looking text".into(),
                }),
                RemoteFailure::Unavailable,
            ),
            (
                NetError::Transport {
                    url: "https://kms.invalid/".into(),
                    kind: TransportKind::Connect,
                    source: "refused".into(),
                },
                RemoteFailure::Unavailable,
            ),
        ];
        for (error, kind) in cases {
            let mapped = to_crypto(error, "key-1", "aws-kms");
            assert_eq!(mapped.remote_failure(), Some(kind), "{mapped:?}");
            let text = mapped.to_string();
            assert!(text.contains("aws-kms"), "{text}");
            assert!(!text.contains("secret-looking"), "{text}");
        }
        let refused = to_crypto(
            kms(KmsError::Service {
                provider: p,
                status: 400,
                code: "ValidationException".into(),
                message: "secret-looking text".into(),
            }),
            "key-1",
            "aws-kms",
        );
        assert!(matches!(refused, CryptoError::Malformed { .. }));
        assert!(!refused.to_string().contains("secret-looking"));
        assert!(matches!(
            to_crypto(
                kms(KmsError::NotFound {
                    provider: p,
                    key: "k".into()
                }),
                "key-1",
                "aws-kms"
            ),
            CryptoError::KeyNotFound { .. }
        ));
        assert_eq!(bounded_code(&"é".repeat(40)).len(), 64);
    }
}

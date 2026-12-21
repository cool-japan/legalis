//! Errors of the Kubernetes client.

use serde_json::Value;

use crate::error::NetError;

/// A Kubernetes `Status` object returned with a failed request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeStatus {
    code: u16,
    reason: String,
    message: String,
}

impl KubeStatus {
    /// A status from its parts.
    pub fn new(code: u16, reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
            message: message.into(),
        }
    }

    /// Parse the body of a failed response; a body that is not a `Status`
    /// gives a status with the HTTP code, an empty reason and a short
    /// excerpt of the body as message.
    pub(crate) fn from_response(http_status: u16, body: &[u8]) -> Self {
        let parsed: Option<Value> = serde_json::from_slice(body).ok();
        let field = |name: &str| {
            parsed
                .as_ref()
                .filter(|v| v.get("kind").and_then(Value::as_str) == Some("Status"))
                .and_then(|v| v.get(name))
                .and_then(Value::as_str)
                .map(|s| s.chars().take(512).collect::<String>())
        };
        let code = parsed
            .as_ref()
            .and_then(|v| v.get("code"))
            .and_then(Value::as_u64)
            .and_then(|c| u16::try_from(c).ok())
            .filter(|c| *c == http_status)
            .unwrap_or(http_status);
        let message = field("message")
            .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());
        Self {
            code,
            reason: field("reason").unwrap_or_default(),
            message,
        }
    }

    /// The HTTP status code.
    pub fn code(&self) -> u16 {
        self.code
    }

    /// The machine-readable reason (`NotFound`, `Unauthorized`,
    /// `Forbidden`, `Conflict`, `Invalid`, ...), empty when the server sent
    /// none.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// The server's human-readable message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// `404 NotFound`.
    pub fn is_not_found(&self) -> bool {
        self.code == 404
    }

    /// `401 Unauthorized` (bad or expired token).
    pub fn is_unauthorized(&self) -> bool {
        self.code == 401
    }

    /// `403 Forbidden` (RBAC denies the request).
    pub fn is_forbidden(&self) -> bool {
        self.code == 403
    }

    /// `409 Conflict`.
    pub fn is_conflict(&self) -> bool {
        self.code == 409
    }
}

impl std::fmt::Display for KubeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.code)?;
        if !self.reason.is_empty() {
            write!(f, " {}", self.reason)?;
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

/// Why a Kubernetes request failed (carried by [`NetError::Kube`]).
/// Transport errors and timeouts stay the generic [`NetError`] variants.
/// No variant carries the bearer token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KubeError {
    /// The API server answered with a failure `Status`.
    #[error("Kubernetes API error: {0}")]
    Api(KubeStatus),

    /// A namespace or object name is not a valid DNS-1123 name (checked
    /// before anything is sent).
    #[error("invalid Kubernetes {what} {name:?}")]
    #[non_exhaustive]
    InvalidName {
        /// `namespace` or `name`.
        what: &'static str,
        /// The rejected value (names are not secret).
        name: String,
    },

    /// A resource quantity could not be parsed exactly.
    #[error("invalid quantity {quantity:?}: {reason}")]
    #[non_exhaustive]
    InvalidQuantity {
        /// The quantity text (truncated).
        quantity: String,
        /// What was wrong.
        reason: String,
    },

    /// A successful response did not have the expected shape.
    #[error("invalid Kubernetes response: {reason}")]
    #[non_exhaustive]
    InvalidResponse {
        /// What was wrong.
        reason: String,
    },

    /// The configuration is unusable (empty token file, bad server URL).
    #[error("invalid Kubernetes configuration: {reason}")]
    #[non_exhaustive]
    InvalidConfig {
        /// What was wrong.
        reason: String,
    },
}

impl From<KubeError> for NetError {
    fn from(error: KubeError) -> Self {
        NetError::Kube(Box::new(error))
    }
}

pub(crate) fn invalid_response(reason: impl Into<String>) -> NetError {
    KubeError::InvalidResponse {
        reason: reason.into(),
    }
    .into()
}

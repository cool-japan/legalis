//! LDAP result codes (RFC 4511 section 4.1.9 and appendix A) and the typed
//! errors of the client.

use std::fmt;

/// An LDAP `resultCode`.
///
/// The named variants are the codes defined by RFC 4511; any other value
/// is kept in [`ResultCode::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResultCode {
    /// 0
    Success,
    /// 1
    OperationsError,
    /// 2
    ProtocolError,
    /// 3
    TimeLimitExceeded,
    /// 4
    SizeLimitExceeded,
    /// 5
    CompareFalse,
    /// 6
    CompareTrue,
    /// 7
    AuthMethodNotSupported,
    /// 8
    StrongerAuthRequired,
    /// 10
    Referral,
    /// 11
    AdminLimitExceeded,
    /// 12
    UnavailableCriticalExtension,
    /// 13
    ConfidentialityRequired,
    /// 14
    SaslBindInProgress,
    /// 16
    NoSuchAttribute,
    /// 17
    UndefinedAttributeType,
    /// 18
    InappropriateMatching,
    /// 19
    ConstraintViolation,
    /// 20
    AttributeOrValueExists,
    /// 21
    InvalidAttributeSyntax,
    /// 32
    NoSuchObject,
    /// 33
    AliasProblem,
    /// 34
    InvalidDnSyntax,
    /// 36
    AliasDereferencingProblem,
    /// 48
    InappropriateAuthentication,
    /// 49
    InvalidCredentials,
    /// 50
    InsufficientAccessRights,
    /// 51
    Busy,
    /// 52
    Unavailable,
    /// 53
    UnwillingToPerform,
    /// 54
    LoopDetect,
    /// 64
    NamingViolation,
    /// 65
    ObjectClassViolation,
    /// 66
    NotAllowedOnNonLeaf,
    /// 67
    NotAllowedOnRdn,
    /// 68
    EntryAlreadyExists,
    /// 69
    ObjectClassModsProhibited,
    /// 71
    AffectsMultipleDsas,
    /// 80
    Other,
    /// Any code not listed above.
    Unknown(u32),
}

const TABLE: &[(u32, ResultCode, &str)] = &[
    (0, ResultCode::Success, "success"),
    (1, ResultCode::OperationsError, "operationsError"),
    (2, ResultCode::ProtocolError, "protocolError"),
    (3, ResultCode::TimeLimitExceeded, "timeLimitExceeded"),
    (4, ResultCode::SizeLimitExceeded, "sizeLimitExceeded"),
    (5, ResultCode::CompareFalse, "compareFalse"),
    (6, ResultCode::CompareTrue, "compareTrue"),
    (
        7,
        ResultCode::AuthMethodNotSupported,
        "authMethodNotSupported",
    ),
    (8, ResultCode::StrongerAuthRequired, "strongerAuthRequired"),
    (10, ResultCode::Referral, "referral"),
    (11, ResultCode::AdminLimitExceeded, "adminLimitExceeded"),
    (
        12,
        ResultCode::UnavailableCriticalExtension,
        "unavailableCriticalExtension",
    ),
    (
        13,
        ResultCode::ConfidentialityRequired,
        "confidentialityRequired",
    ),
    (14, ResultCode::SaslBindInProgress, "saslBindInProgress"),
    (16, ResultCode::NoSuchAttribute, "noSuchAttribute"),
    (
        17,
        ResultCode::UndefinedAttributeType,
        "undefinedAttributeType",
    ),
    (
        18,
        ResultCode::InappropriateMatching,
        "inappropriateMatching",
    ),
    (19, ResultCode::ConstraintViolation, "constraintViolation"),
    (
        20,
        ResultCode::AttributeOrValueExists,
        "attributeOrValueExists",
    ),
    (
        21,
        ResultCode::InvalidAttributeSyntax,
        "invalidAttributeSyntax",
    ),
    (32, ResultCode::NoSuchObject, "noSuchObject"),
    (33, ResultCode::AliasProblem, "aliasProblem"),
    (34, ResultCode::InvalidDnSyntax, "invalidDNSyntax"),
    (
        36,
        ResultCode::AliasDereferencingProblem,
        "aliasDereferencingProblem",
    ),
    (
        48,
        ResultCode::InappropriateAuthentication,
        "inappropriateAuthentication",
    ),
    (49, ResultCode::InvalidCredentials, "invalidCredentials"),
    (
        50,
        ResultCode::InsufficientAccessRights,
        "insufficientAccessRights",
    ),
    (51, ResultCode::Busy, "busy"),
    (52, ResultCode::Unavailable, "unavailable"),
    (53, ResultCode::UnwillingToPerform, "unwillingToPerform"),
    (54, ResultCode::LoopDetect, "loopDetect"),
    (64, ResultCode::NamingViolation, "namingViolation"),
    (65, ResultCode::ObjectClassViolation, "objectClassViolation"),
    (66, ResultCode::NotAllowedOnNonLeaf, "notAllowedOnNonLeaf"),
    (67, ResultCode::NotAllowedOnRdn, "notAllowedOnRDN"),
    (68, ResultCode::EntryAlreadyExists, "entryAlreadyExists"),
    (
        69,
        ResultCode::ObjectClassModsProhibited,
        "objectClassModsProhibited",
    ),
    (71, ResultCode::AffectsMultipleDsas, "affectsMultipleDSAs"),
    (80, ResultCode::Other, "other"),
];

impl ResultCode {
    /// The code for `value`.
    ///
    /// ```
    /// use legalis_net::ldap::ResultCode;
    ///
    /// assert_eq!(ResultCode::from_u32(49), ResultCode::InvalidCredentials);
    /// assert_eq!(ResultCode::from_u32(4711), ResultCode::Unknown(4711));
    /// assert_eq!(ResultCode::InvalidCredentials.code(), 49);
    /// ```
    pub fn from_u32(value: u32) -> Self {
        TABLE
            .iter()
            .find(|(code, _, _)| *code == value)
            .map_or(Self::Unknown(value), |(_, rc, _)| *rc)
    }

    /// The numeric value.
    pub fn code(self) -> u32 {
        match self {
            Self::Unknown(value) => value,
            known => TABLE
                .iter()
                .find(|(_, rc, _)| *rc == known)
                .map_or(80, |(code, _, _)| *code),
        }
    }

    /// The RFC 4511 name (`"invalidCredentials"`, ...), or `"unknown"`.
    pub fn name(self) -> &'static str {
        TABLE
            .iter()
            .find(|(_, rc, _)| *rc == self)
            .map_or("unknown", |(_, _, name)| *name)
    }

    /// Whether the operation may succeed if repeated later (busy,
    /// unavailable, time limit).
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            Self::Busy | Self::Unavailable | Self::TimeLimitExceeded | Self::AdminLimitExceeded
        )
    }
}

impl fmt::Display for ResultCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.code())
    }
}

/// The LDAP operation an error refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LdapOperation {
    /// A bind request.
    Bind,
    /// A search request.
    Search,
    /// The StartTLS extended operation.
    StartTls,
    /// Another extended operation.
    Extended,
}

impl fmt::Display for LdapOperation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bind => "bind",
            Self::Search => "search",
            Self::StartTls => "StartTLS",
            Self::Extended => "extended operation",
        })
    }
}

/// An LDAP failure that is not a transport problem. Boxed inside
/// [`crate::NetError::Ldap`].
///
/// No variant ever carries a password: diagnostics come from the server,
/// and bind failures name only the DN.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LdapError {
    /// The server answered with a result code other than success.
    #[error("LDAP {operation} failed: {code}{}", diagnostic_suffix(.message))]
    #[non_exhaustive]
    Operation {
        /// The operation that failed.
        operation: LdapOperation,
        /// The result code.
        code: ResultCode,
        /// The `matchedDN` field (may be empty).
        matched_dn: String,
        /// The `diagnosticMessage` field (may be empty).
        message: String,
    },

    /// The server answered with a referral (result code 10). Referrals are
    /// reported, never followed.
    #[error("LDAP {operation} was referred to {}", .uris.join(", "))]
    #[non_exhaustive]
    Referral {
        /// The operation that was referred.
        operation: LdapOperation,
        /// The referral URIs.
        uris: Vec<String>,
    },

    /// A simple bind with an empty password was refused before anything
    /// was sent: RFC 4513 section 5.1.2 makes it an *unauthenticated* bind
    /// that many servers answer with success, so it must never count as a
    /// login.
    #[error("refusing a simple bind with an empty password (it would be an unauthenticated bind)")]
    EmptyPassword,

    /// A simple bind with an empty DN was refused before anything was sent
    /// (an anonymous bind is not an authentication).
    #[error("refusing a simple bind with an empty DN")]
    EmptyBindDn,

    /// A simple bind over a connection without TLS was refused before the
    /// password was sent. Use StartTLS or LDAPS, or allow clear-text binds
    /// explicitly.
    #[error("refusing to send a password over a connection without TLS")]
    CleartextBindRefused,

    /// The server does not support StartTLS (or refused it); the
    /// connection was not used further.
    #[error("the LDAP server refused StartTLS: {code}")]
    #[non_exhaustive]
    StartTlsUnavailable {
        /// The result code of the StartTLS response.
        code: ResultCode,
    },

    /// A search filter could not be parsed (RFC 4515).
    #[error("invalid LDAP filter at byte {position}: {reason}")]
    #[non_exhaustive]
    InvalidFilter {
        /// Byte offset of the problem in the filter text.
        position: usize,
        /// What was wrong.
        reason: String,
    },

    /// [`super::LdapAuthenticator::authenticate`] could not bind as its
    /// service account: a configuration problem, not a failed user login.
    #[error("the LDAP service account bind failed: {code}{}", diagnostic_suffix(.message))]
    #[non_exhaustive]
    ServiceBindFailed {
        /// The result code of the service bind.
        code: ResultCode,
        /// The diagnostic message.
        message: String,
    },

    /// [`super::LdapAuthenticator::authenticate`] found no entry for the
    /// user name.
    #[error("no directory entry matches the user")]
    UserNotFound,

    /// [`super::LdapAuthenticator::authenticate`] found more than one
    /// entry for the user name, so it cannot tell which one to bind as.
    #[error("the user name matches more than one directory entry")]
    AmbiguousUser,

    /// The search returned more entries, references or bytes than the
    /// client accepts.
    #[error("the search result exceeds the client limit of {limit} {what}")]
    #[non_exhaustive]
    ResultTooLarge {
        /// `"entries"`, `"references"`, `"bytes"` (one message) or
        /// `"result bytes"` (all entries and references of one search).
        what: &'static str,
        /// The limit.
        limit: usize,
    },

    /// The server sent a Notice of Disconnection (RFC 4511 section 4.4.1)
    /// and closed the connection.
    #[error("the LDAP server disconnected: {code}{}", diagnostic_suffix(.message))]
    #[non_exhaustive]
    Disconnected {
        /// The result code of the notice.
        code: ResultCode,
        /// The diagnostic message of the notice.
        message: String,
    },
}

fn diagnostic_suffix(message: &str) -> String {
    if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    }
}

impl LdapError {
    /// The server result code, if this error carries one.
    pub fn result_code(&self) -> Option<ResultCode> {
        match self {
            Self::Operation { code, .. }
            | Self::StartTlsUnavailable { code }
            | Self::ServiceBindFailed { code, .. }
            | Self::Disconnected { code, .. } => Some(*code),
            Self::Referral { .. } => Some(ResultCode::Referral),
            _ => None,
        }
    }

    /// Whether the server rejected the credentials of a bind (result code
    /// 49). A rejected service account ([`LdapError::ServiceBindFailed`])
    /// does not count: it is a configuration problem.
    pub fn is_invalid_credentials(&self) -> bool {
        matches!(
            self,
            Self::Operation {
                operation: LdapOperation::Bind,
                code: ResultCode::InvalidCredentials,
                ..
            }
        )
    }
}

impl From<LdapError> for crate::NetError {
    fn from(error: LdapError) -> Self {
        Self::Ldap(Box::new(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for (value, code, _) in TABLE {
            assert_eq!(ResultCode::from_u32(*value), *code);
            assert_eq!(code.code(), *value);
        }
        assert_eq!(ResultCode::Unknown(9).code(), 9);
        assert_eq!(
            ResultCode::InvalidCredentials.to_string(),
            "invalidCredentials (49)"
        );
    }
}

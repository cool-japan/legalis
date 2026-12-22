//! Typed failures of the SAML module.

use crate::error::NetError;

/// Why a SAML message, signature or metadata document was refused.
///
/// Carried by [`NetError::Saml`]. No variant carries a private key, a
/// decrypted key, an assertion's subject or attribute values; identifiers
/// and URLs that appear are truncated to 64 characters.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SamlError {
    /// The XML is malformed or not namespace-well-formed.
    #[error("malformed XML: {reason}")]
    #[non_exhaustive]
    Xml {
        /// What was wrong.
        reason: String,
    },

    /// The document contains a document type declaration. None is ever
    /// accepted (entity expansion, external entities).
    #[error("document type declarations are refused")]
    DoctypeRefused,

    /// The document references an entity other than the five predefined
    /// ones.
    #[error("entity reference &{name}; refused")]
    #[non_exhaustive]
    EntityRefused {
        /// The entity name (truncated).
        name: String,
    },

    /// A size or count limit was exceeded.
    #[error("{what} exceeds the limit of {limit}")]
    #[non_exhaustive]
    LimitExceeded {
        /// What was too large.
        what: String,
        /// The limit.
        limit: usize,
    },

    /// A feature of the standards that this module does not provide.
    /// Nothing was accepted.
    #[error("not supported: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What is not provided.
        what: String,
    },

    /// Two elements carry the same identifier.
    #[error("duplicate identifier {id:?}")]
    #[non_exhaustive]
    DuplicateId {
        /// The identifier (truncated).
        id: String,
    },

    /// A signature's `Reference` is not the single same-document reference
    /// to the element that contains the signature.
    #[error("signature reference refused: {reason}")]
    #[non_exhaustive]
    Reference {
        /// What was wrong.
        reason: String,
    },

    /// A transform, canonicalization, digest or signature algorithm is not
    /// one this module accepts (XSLT, XPath, base64 transforms, inclusive
    /// canonicalization, HMAC, DSA, ...).
    #[error("algorithm refused: {algorithm} ({reason})")]
    #[non_exhaustive]
    AlgorithmRefused {
        /// The algorithm URI (truncated).
        algorithm: String,
        /// Why.
        reason: String,
    },

    /// A required signature is missing.
    #[error("the {element} is not signed")]
    #[non_exhaustive]
    SignatureMissing {
        /// Which element (`Response`, `Assertion`, `EntityDescriptor`).
        element: String,
    },

    /// The `Signature` element is malformed or misplaced.
    #[error("invalid signature element: {reason}")]
    #[non_exhaustive]
    SignatureStructure {
        /// What was wrong.
        reason: String,
    },

    /// The digest of the referenced element does not match.
    #[error("the digest of the signed element does not match")]
    DigestMismatch,

    /// The signature value does not verify with any trusted key.
    #[error("the signature does not verify with a trusted key")]
    SignatureInvalid,

    /// The `KeyInfo` of a signature names a certificate that is not one of
    /// the configured identity-provider certificates.
    #[error("the signing certificate is not trusted")]
    KeyNotTrusted,

    /// The configured signing certificate failed X.509 path validation.
    #[error("the signing certificate failed validation: {reason}")]
    #[non_exhaustive]
    Certificate {
        /// Why.
        reason: String,
    },

    /// The message's structure is not what the profile allows (several
    /// assertions, an assertion out of place, a wrong root element,
    /// missing required elements).
    #[error("invalid SAML message: {reason}")]
    #[non_exhaustive]
    Structure {
        /// What was wrong.
        reason: String,
    },

    /// The identity provider answered with a status other than `Success`.
    #[error("the identity provider reported {code}{}", second_level.as_ref().map(|s| format!(" / {s}")).unwrap_or_default())]
    #[non_exhaustive]
    Status {
        /// The top-level status code URI.
        code: String,
        /// The second-level status code URI, if any.
        second_level: Option<String>,
        /// The status message, if any (truncated).
        message: Option<String>,
    },

    /// An `Issuer` is missing or names another entity.
    #[error("issuer mismatch: expected {expected:?}, found {found:?}")]
    #[non_exhaustive]
    IssuerMismatch {
        /// The configured identity provider.
        expected: String,
        /// What the message says (truncated), empty when missing.
        found: String,
    },

    /// The `Destination` of the response is not this service provider's
    /// assertion consumer service URL.
    #[error("destination mismatch")]
    DestinationMismatch,

    /// No bearer subject confirmation matches (recipient, validity,
    /// `InResponseTo`).
    #[error("no valid bearer subject confirmation: {reason}")]
    #[non_exhaustive]
    SubjectConfirmation {
        /// Why the confirmations failed.
        reason: String,
    },

    /// The assertion's audience restrictions do not include this service
    /// provider.
    #[error("audience mismatch")]
    AudienceMismatch,

    /// `InResponseTo` does not belong to a pending request of this service
    /// provider, or the response is unsolicited and unsolicited responses
    /// are not allowed.
    #[error("InResponseTo refused: {reason}")]
    #[non_exhaustive]
    InResponseTo {
        /// Why.
        reason: String,
    },

    /// The `RelayState` does not match the one sent with the request.
    #[error("RelayState does not match the request")]
    RelayStateMismatch,

    /// A validity window has not started yet.
    #[error("{what} is not yet valid")]
    #[non_exhaustive]
    NotYetValid {
        /// What (`assertion conditions`, `response`, ...).
        what: String,
    },

    /// A validity window has ended.
    #[error("{what} has expired")]
    #[non_exhaustive]
    Expired {
        /// What (`assertion conditions`, `subject confirmation`, ...).
        what: String,
    },

    /// The assertion was already consumed.
    #[error("assertion {assertion_id:?} was already used")]
    #[non_exhaustive]
    Replayed {
        /// The assertion identifier (truncated).
        assertion_id: String,
    },

    /// The request / replay store is full of entries that have not expired;
    /// nothing is evicted early, because that would reopen replay.
    #[error("the SAML state store is full ({capacity} entries)")]
    #[non_exhaustive]
    StoreFull {
        /// The store's capacity.
        capacity: usize,
    },

    /// An encrypted assertion could not be decrypted. Every decryption
    /// failure is reported the same way.
    #[error("the encrypted assertion could not be decrypted")]
    DecryptionFailed,

    /// Identity-provider metadata is unusable.
    #[error("invalid metadata: {reason}")]
    #[non_exhaustive]
    Metadata {
        /// What was wrong.
        reason: String,
    },

    /// A binding-level encoding (base64, DEFLATE, query string) is invalid,
    /// or an outgoing value does not fit the binding.
    #[error("binding error: {reason}")]
    #[non_exhaustive]
    Binding {
        /// What was wrong.
        reason: String,
    },
}

impl SamlError {
    pub(crate) fn xml(reason: impl Into<String>) -> Self {
        Self::Xml {
            reason: reason.into(),
        }
    }

    pub(crate) fn limit(what: impl Into<String>, limit: usize) -> Self {
        Self::LimitExceeded {
            what: what.into(),
            limit,
        }
    }

    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }

    pub(crate) fn structure(reason: impl Into<String>) -> Self {
        Self::Structure {
            reason: reason.into(),
        }
    }

    pub(crate) fn signature_structure(reason: impl Into<String>) -> Self {
        Self::SignatureStructure {
            reason: reason.into(),
        }
    }

    pub(crate) fn reference(reason: impl Into<String>) -> Self {
        Self::Reference {
            reason: reason.into(),
        }
    }

    pub(crate) fn algorithm(algorithm: &str, reason: impl Into<String>) -> Self {
        Self::AlgorithmRefused {
            algorithm: truncate(algorithm),
            reason: reason.into(),
        }
    }

    pub(crate) fn binding(reason: impl Into<String>) -> Self {
        Self::Binding {
            reason: reason.into(),
        }
    }

    pub(crate) fn metadata(reason: impl Into<String>) -> Self {
        Self::Metadata {
            reason: reason.into(),
        }
    }
}

/// At most 64 characters of untrusted text.
pub(crate) fn truncate(text: &str) -> String {
    text.chars().take(64).collect()
}

impl From<SamlError> for NetError {
    fn from(error: SamlError) -> Self {
        NetError::Saml(Box::new(error))
    }
}

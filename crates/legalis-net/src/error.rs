//! Error type of `legalis-net`.
//!
//! Every message produced here is safe to log: URLs are stored in redacted
//! form (see [`crate::redact`]), header values are never included, and
//! response bodies appear only as a bounded excerpt.

use std::time::Duration;

/// Boxed error used as the source of transport and decoding failures, so
/// that no third-party error type is part of the public API.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Errors raised by `legalis-net`.
///
/// The enum is `#[non_exhaustive]`: new failure modes may be added in minor
/// releases, so match it with a wildcard arm.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NetError {
    /// rustls rejected the TLS configuration (for example the crypto
    /// provider does not support the requested protocol versions).
    #[error("TLS configuration failed: {0}")]
    Tls(#[source] rustls::Error),

    /// PEM input could not be decoded.
    #[error("invalid PEM input: {0}")]
    Pem(#[source] rustls::pki_types::pem::Error),

    /// PEM input was well-formed but contained no `CERTIFICATE` section.
    #[error("the PEM input contains no certificate")]
    NoCertificatesInPem,

    /// An additional root certificate could not be turned into a trust
    /// anchor (malformed DER, unsupported key, ...).
    #[error("invalid root certificate: {0}")]
    InvalidRootCertificate(#[source] rustls::Error),

    /// The public roots were disabled and no additional root was supplied,
    /// so no server certificate could ever be verified.
    #[error("no trust anchors configured: enable the public roots or add a root certificate")]
    NoTrustAnchors,

    /// A client certificate and key could not be used: no key, an
    /// unsupported or malformed key, or a key that does not belong to the
    /// certificate. The key itself is never shown.
    #[error("invalid client identity: {reason}")]
    #[non_exhaustive]
    InvalidClientIdentity {
        /// What is wrong.
        reason: String,
    },

    /// The certificate and key of a server
    /// (`legalis_net::tls::TlsServerOptions`) could not be used: no key, an
    /// unsupported or malformed key, or a key that does not belong to the
    /// certificate. The key itself is never shown.
    #[error("invalid server identity: {reason}")]
    #[non_exhaustive]
    InvalidServerIdentity {
        /// What is wrong.
        reason: String,
    },

    /// The configured user agent is not a valid HTTP header value.
    #[error("invalid user agent {0:?}: not a valid HTTP header value")]
    InvalidUserAgent(String),

    /// reqwest failed to build the client. Only client construction is
    /// reported through this variant; request failures are reported as
    /// [`NetError::Transport`], [`NetError::Timeout`], [`NetError::Status`]
    /// and friends.
    #[error("HTTP client construction failed: {0}")]
    Http(#[source] reqwest::Error),

    /// A backend or integration was asked to do work but has not been
    /// configured (no endpoint, no credentials, feature switched off, ...).
    /// Nothing was sent.
    #[error("{what} is not configured")]
    #[non_exhaustive]
    NotConfigured {
        /// What is missing, e.g. `"webhook endpoint"`.
        what: String,
    },

    /// A URL could not be parsed or uses an unsupported scheme.
    #[error("invalid URL {url}: {reason}")]
    #[non_exhaustive]
    InvalidUrl {
        /// The URL, redacted.
        url: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A header name or value is not valid HTTP. The value is never shown.
    #[error("invalid header {name:?}: {reason}")]
    #[non_exhaustive]
    InvalidHeader {
        /// The header name as given.
        name: String,
        /// Why it was rejected.
        reason: String,
    },

    /// A request could not be built (unserializable body, malformed
    /// parameters, ...).
    #[error("invalid request: {reason}")]
    #[non_exhaustive]
    InvalidRequest {
        /// Why the request was rejected.
        reason: String,
    },

    /// The request failed below HTTP: connecting, TLS, sending or receiving.
    #[error("{kind} error for {url}")]
    #[non_exhaustive]
    Transport {
        /// The URL, redacted.
        url: String,
        /// Which phase failed.
        kind: TransportKind,
        /// The underlying error, with any URL stripped.
        #[source]
        source: BoxError,
    },

    /// A deadline passed.
    #[error("{scope} timeout after {after:?} for {target}")]
    #[non_exhaustive]
    Timeout {
        /// The URL (redacted) or other resource that was being waited on.
        target: String,
        /// Which deadline passed.
        scope: TimeoutScope,
        /// The configured limit that was exceeded.
        after: Duration,
    },

    /// The server answered with a status outside `200..=299`.
    #[error("HTTP {status} from {url}: {body_excerpt}")]
    #[non_exhaustive]
    Status {
        /// The HTTP status code.
        status: u16,
        /// The URL, redacted.
        url: String,
        /// The start of the response body (at most
        /// [`crate::http::BODY_EXCERPT_LIMIT`] bytes, lossily decoded).
        body_excerpt: String,
    },

    /// The response body exceeded the configured size limit; reading
    /// stopped at the limit.
    #[error("response from {url} exceeds the limit of {limit} bytes")]
    #[non_exhaustive]
    TooLarge {
        /// The URL, redacted.
        url: String,
        /// The configured limit in bytes.
        limit: u64,
    },

    /// The peer violated the protocol (malformed JSON-RPC envelope,
    /// unexpected framing, ...).
    #[error("protocol error: {reason}")]
    #[non_exhaustive]
    Protocol {
        /// What was wrong.
        reason: String,
    },

    /// A response body could not be decoded into the requested type.
    #[error("could not decode {what}: {source}")]
    #[non_exhaustive]
    Decode {
        /// What was being decoded, e.g. `"JSON response body"`.
        what: String,
        /// The decoder's error.
        #[source]
        source: BoxError,
    },

    /// Every allowed attempt failed; `last` is the failure of the final one.
    #[error("giving up after {attempts} attempts: {last}")]
    #[non_exhaustive]
    RetryExhausted {
        /// Attempts made.
        attempts: u32,
        /// The error of the last attempt.
        #[source]
        last: Box<NetError>,
    },

    /// A JSON-RPC server answered with an error object.
    #[error("JSON-RPC error {code}: {message}")]
    #[non_exhaustive]
    Rpc {
        /// The JSON-RPC error code.
        code: i64,
        /// The error message.
        message: String,
        /// The optional `data` member, as JSON text.
        data: Option<String>,
    },

    /// A cryptographic primitive failed (MAC computation, random source).
    #[error("cryptographic operation failed: {reason}")]
    #[non_exhaustive]
    Crypto {
        /// What failed.
        reason: String,
    },

    /// An SMTP server refused the submission, or the session could not be
    /// carried out safely (TLS or authentication unavailable, every
    /// recipient rejected, message too large). See
    /// [`crate::smtp::SmtpError`].
    #[error(transparent)]
    Smtp(Box<crate::smtp::SmtpError>),

    /// A memcached server answered with an error, or a key or value was
    /// rejected before anything was sent. See
    /// [`crate::memcached::MemcachedError`].
    #[error(transparent)]
    Memcached(Box<crate::memcached::MemcachedError>),

    /// A syslog message could not be built or does not fit the transport.
    /// See [`crate::syslog::SyslogError`].
    #[error(transparent)]
    Syslog(Box<crate::syslog::SyslogError>),

    /// An LDAP server answered with an error result, or an operation was
    /// refused before anything was sent (empty password, clear-text bind,
    /// invalid filter, ...). See [`crate::ldap::LdapError`].
    #[error(transparent)]
    Ldap(Box<crate::ldap::LdapError>),

    /// A time-stamp authority refused the request, or a time-stamp token
    /// failed verification. See [`crate::tsa::TsaError`].
    #[error(transparent)]
    Tsa(Box<crate::tsa::TsaError>),

    /// A certificate, CRL or CMS message was malformed, refused by the
    /// algorithm policy, or failed path validation or signature
    /// verification. See [`crate::x509::X509Error`].
    #[error(transparent)]
    X509(Box<crate::x509::X509Error>),

    /// An Ethereum transaction or reply was invalid, or the node
    /// contradicted what was sent. See [`crate::ethereum::EthereumError`].
    #[error(transparent)]
    Ethereum(Box<crate::ethereum::EthereumError>),

    /// An OpenID Connect step was refused. See [`crate::oidc::OidcError`].
    #[error(transparent)]
    Oidc(Box<crate::oidc::OidcError>),

    /// A Kubernetes request failed. See [`crate::k8s::KubeError`].
    #[error(transparent)]
    Kube(Box<crate::k8s::KubeError>),

    /// A Neo4j request failed. See [`crate::neo4j::Neo4jError`].
    #[error(transparent)]
    Neo4j(Box<crate::neo4j::Neo4jError>),

    /// An object-storage operation failed. See [`crate::blob::BlobError`].
    #[error(transparent)]
    Blob(Box<crate::blob::BlobError>),

    /// A Redis server answered with an error, refused the handshake, or a
    /// command's outcome is unknown. See [`crate::redis::RedisError`].
    #[cfg(feature = "redis")]
    #[error(transparent)]
    Redis(Box<crate::redis::RedisError>),

    /// A NATS server refused the connection or an operation, or a
    /// JetStream request failed. See [`crate::nats::NatsError`].
    #[cfg(feature = "nats")]
    #[error(transparent)]
    Nats(Box<crate::nats::NatsError>),

    /// An MQTT broker refused the connection or an operation. See
    /// [`crate::mqtt::MqttError`].
    #[cfg(feature = "mqtt")]
    #[error(transparent)]
    Mqtt(Box<crate::mqtt::MqttError>),

    /// A Kafka broker refused a request, or a request or record batch was
    /// refused before anything was sent. See [`crate::kafka::KafkaError`].
    #[cfg(feature = "kafka")]
    #[error(transparent)]
    Kafka(Box<crate::kafka::KafkaError>),

    /// Amazon Kinesis refused a request or some of its records. See
    /// [`crate::kinesis::KinesisError`].
    #[cfg(feature = "kinesis")]
    #[error(transparent)]
    Kinesis(Box<crate::kinesis::KinesisError>),

    /// A SAML message, XML signature or metadata document was refused. See
    /// [`crate::saml::SamlError`].
    #[cfg(feature = "saml")]
    #[error(transparent)]
    Saml(Box<crate::saml::SamlError>),

    /// A cloud key-management service (AWS KMS, Azure Key Vault, Entra ID
    /// token endpoint) refused a request, or its answer failed a local
    /// check. See [`crate::kms::KmsError`].
    #[cfg(any(feature = "kms-aws", feature = "kms-azure"))]
    #[error(transparent)]
    Kms(Box<crate::kms::KmsError>),

    /// A Consul agent refused a request or answered malformed data. See
    /// [`crate::consul::ConsulError`].
    #[cfg(feature = "consul")]
    #[error(transparent)]
    Consul(Box<crate::consul::ConsulError>),

    /// An OpenTimestamps proof was malformed, a calendar refused a request,
    /// or a block-header source misbehaved. See
    /// [`crate::opentimestamps::OtsError`].
    #[cfg(feature = "opentimestamps")]
    #[error(transparent)]
    OpenTimestamps(Box<crate::opentimestamps::OtsError>),

    /// An IPFS node or gateway refused a request, or returned data that
    /// does not match the requested CID. See [`crate::ipfs::IpfsError`].
    #[cfg(feature = "ipfs")]
    #[error(transparent)]
    Ipfs(Box<crate::ipfs::IpfsError>),

    /// A local I/O operation failed (binding a test server, reading a
    /// socket, ...).
    #[error("{context}: {source}")]
    #[non_exhaustive]
    Io {
        /// What was being done.
        context: String,
        /// The I/O error.
        #[source]
        source: std::io::Error,
    },
}

impl NetError {
    /// The HTTP status carried by this error, looking through
    /// [`NetError::RetryExhausted`].
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            Self::RetryExhausted { last, .. } => last.status(),
            _ => None,
        }
    }

    /// Whether this error (or the last attempt of a
    /// [`NetError::RetryExhausted`]) is a timeout.
    pub fn is_timeout(&self) -> bool {
        match self {
            Self::Timeout { .. } => true,
            Self::RetryExhausted { last, .. } => last.is_timeout(),
            _ => false,
        }
    }

    /// Whether the request may have been processed although it failed: the
    /// connection broke after the request started, a deadline passed, the
    /// server failed while handling it (any 5xx status but 501, 503 and
    /// 505), its answer could not be read (too large, malformed), or a
    /// broker or key-management client reported an unknown outcome of its
    /// own.
    ///
    /// For a request that is not safe to repeat, `true` means: find out
    /// what happened before sending it again. A refused connection, a
    /// failed TLS handshake, any other status (503 and 429 included: the
    /// server says it did not take the request), a refusal in the server's
    /// own words and errors raised before sending are definite.
    ///
    /// Of a [`NetError::RetryExhausted`] the last attempt decides. The
    /// clients repeat a request only when it is idempotent or when the
    /// earlier attempt is known not to have been processed.
    ///
    /// ```
    /// use legalis_net::NetError;
    ///
    /// assert!(!NetError::not_configured("webhook endpoint").is_outcome_unknown());
    /// ```
    pub fn is_outcome_unknown(&self) -> bool {
        // No wildcard: a new failure mode has to be sorted here.
        match self {
            Self::Status { status, .. } => status_leaves_outcome_unknown(*status),
            Self::Transport { kind, .. } => {
                matches!(kind, TransportKind::Io | TransportKind::Other)
            }
            // The peer answered, so it had the request; what it did with it
            // is in the answer that could not be read.
            Self::Timeout { .. }
            | Self::TooLarge { .. }
            | Self::Protocol { .. }
            | Self::Decode { .. } => true,
            Self::RetryExhausted { last, .. } => last.is_outcome_unknown(),
            Self::Ethereum(e) => matches!(
                **e,
                crate::ethereum::EthereumError::InvalidValue { .. }
                    | crate::ethereum::EthereumError::HashMismatch { .. }
            ),
            Self::Oidc(e) => {
                matches!(**e, crate::oidc::OidcError::InvalidTokenResponse { .. })
            }
            Self::Kube(e) => match &**e {
                crate::k8s::KubeError::Api(status) => status_leaves_outcome_unknown(status.code()),
                crate::k8s::KubeError::InvalidResponse { .. } => true,
                _ => false,
            },
            Self::Neo4j(e) => matches!(**e, crate::neo4j::Neo4jError::InvalidResponse { .. }),
            Self::Blob(e) => matches!(**e, crate::blob::BlobError::InvalidResponse { .. }),
            #[cfg(feature = "redis")]
            Self::Redis(e) => matches!(
                **e,
                crate::redis::RedisError::OutcomeUnknown { .. }
                    | crate::redis::RedisError::UnexpectedReply { .. }
            ),
            #[cfg(feature = "nats")]
            Self::Nats(e) => matches!(
                **e,
                crate::nats::NatsError::PublishOutcomeUnknown { .. }
                    | crate::nats::NatsError::UnexpectedReply { .. }
                    | crate::nats::NatsError::Disconnected { .. }
            ),
            #[cfg(feature = "mqtt")]
            Self::Mqtt(e) => matches!(
                **e,
                crate::mqtt::MqttError::SessionLost
                    | crate::mqtt::MqttError::SendFailed { .. }
                    | crate::mqtt::MqttError::Disconnected { .. }
                    | crate::mqtt::MqttError::ServerDisconnected { .. }
            ),
            #[cfg(feature = "kafka")]
            Self::Kafka(e) => matches!(**e, crate::kafka::KafkaError::OutcomeUnknown { .. }),
            #[cfg(feature = "kinesis")]
            Self::Kinesis(e) => {
                matches!(**e, crate::kinesis::KinesisError::OutcomeUnknown { .. })
            }
            #[cfg(any(feature = "kms-aws", feature = "kms-azure"))]
            Self::Kms(e) => matches!(**e, crate::kms::KmsError::OutcomeUnknown { .. }),
            #[cfg(feature = "consul")]
            Self::Consul(e) => match &**e {
                crate::consul::ConsulError::Status { status, .. } => {
                    status_leaves_outcome_unknown(*status)
                }
                crate::consul::ConsulError::MalformedResponse { .. } => true,
                _ => false,
            },
            #[cfg(feature = "ipfs")]
            Self::Ipfs(e) => match &**e {
                crate::ipfs::IpfsError::Api { status, .. } => {
                    status_leaves_outcome_unknown(*status)
                }
                crate::ipfs::IpfsError::Malformed { .. } => true,
                _ => false,
            },
            // Raised before anything was sent, or the server's own refusal.
            Self::Tls(_)
            | Self::Pem(_)
            | Self::NoCertificatesInPem
            | Self::InvalidRootCertificate(_)
            | Self::NoTrustAnchors
            | Self::InvalidClientIdentity { .. }
            | Self::InvalidServerIdentity { .. }
            | Self::InvalidUserAgent(_)
            | Self::Http(_)
            | Self::NotConfigured { .. }
            | Self::InvalidUrl { .. }
            | Self::InvalidHeader { .. }
            | Self::InvalidRequest { .. }
            | Self::Rpc { .. }
            | Self::Crypto { .. }
            | Self::Smtp(_)
            | Self::Memcached(_)
            | Self::Syslog(_)
            | Self::Ldap(_)
            // Local I/O; that of a connection is `Transport`.
            | Self::Io { .. }
            // Reading and verifying change nothing at the peer.
            | Self::Tsa(_)
            | Self::X509(_) => false,
            #[cfg(feature = "saml")]
            Self::Saml(_) => false,
            #[cfg(feature = "opentimestamps")]
            Self::OpenTimestamps(_) => false,
        }
    }

    /// Whether this error reports a missing configuration.
    pub fn is_not_configured(&self) -> bool {
        matches!(self, Self::NotConfigured { .. })
    }

    /// The LDAP error inside [`NetError::Ldap`].
    pub fn as_ldap(&self) -> Option<&crate::ldap::LdapError> {
        match self {
            Self::Ldap(error) => Some(error),
            _ => None,
        }
    }

    /// The time-stamp error inside [`NetError::Tsa`].
    pub fn as_tsa(&self) -> Option<&crate::tsa::TsaError> {
        match self {
            Self::Tsa(error) => Some(error),
            _ => None,
        }
    }

    /// The X.509 / CMS error inside [`NetError::X509`].
    pub fn as_x509(&self) -> Option<&crate::x509::X509Error> {
        match self {
            Self::X509(error) => Some(error),
            _ => None,
        }
    }

    /// The Ethereum error inside [`NetError::Ethereum`].
    pub fn as_ethereum(&self) -> Option<&crate::ethereum::EthereumError> {
        match self {
            Self::Ethereum(error) => Some(error),
            _ => None,
        }
    }

    /// The OpenID Connect error inside [`NetError::Oidc`].
    pub fn as_oidc(&self) -> Option<&crate::oidc::OidcError> {
        match self {
            Self::Oidc(error) => Some(error),
            _ => None,
        }
    }

    /// The Kubernetes error inside [`NetError::Kube`].
    pub fn as_kube(&self) -> Option<&crate::k8s::KubeError> {
        match self {
            Self::Kube(error) => Some(error),
            _ => None,
        }
    }

    /// The Neo4j error inside [`NetError::Neo4j`].
    pub fn as_neo4j(&self) -> Option<&crate::neo4j::Neo4jError> {
        match self {
            Self::Neo4j(error) => Some(error),
            _ => None,
        }
    }

    /// The object-storage error inside [`NetError::Blob`].
    pub fn as_blob(&self) -> Option<&crate::blob::BlobError> {
        match self {
            Self::Blob(error) => Some(error),
            _ => None,
        }
    }

    /// The Redis error inside [`NetError::Redis`].
    #[cfg(feature = "redis")]
    pub fn as_redis(&self) -> Option<&crate::redis::RedisError> {
        match self {
            Self::Redis(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_redis(),
            _ => None,
        }
    }

    /// The NATS error inside [`NetError::Nats`].
    #[cfg(feature = "nats")]
    pub fn as_nats(&self) -> Option<&crate::nats::NatsError> {
        match self {
            Self::Nats(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_nats(),
            _ => None,
        }
    }

    /// The MQTT error inside [`NetError::Mqtt`].
    #[cfg(feature = "mqtt")]
    pub fn as_mqtt(&self) -> Option<&crate::mqtt::MqttError> {
        match self {
            Self::Mqtt(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_mqtt(),
            _ => None,
        }
    }

    /// The Kafka error inside [`NetError::Kafka`].
    #[cfg(feature = "kafka")]
    pub fn as_kafka(&self) -> Option<&crate::kafka::KafkaError> {
        match self {
            Self::Kafka(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_kafka(),
            _ => None,
        }
    }

    /// The Kinesis error inside [`NetError::Kinesis`].
    #[cfg(feature = "kinesis")]
    pub fn as_kinesis(&self) -> Option<&crate::kinesis::KinesisError> {
        match self {
            Self::Kinesis(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_kinesis(),
            _ => None,
        }
    }

    /// The SAML error inside [`NetError::Saml`].
    #[cfg(feature = "saml")]
    pub fn as_saml(&self) -> Option<&crate::saml::SamlError> {
        match self {
            Self::Saml(error) => Some(error),
            _ => None,
        }
    }

    /// The key-management error inside [`NetError::Kms`], looking through
    /// [`NetError::RetryExhausted`].
    #[cfg(any(feature = "kms-aws", feature = "kms-azure"))]
    pub fn as_kms(&self) -> Option<&crate::kms::KmsError> {
        match self {
            Self::Kms(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_kms(),
            _ => None,
        }
    }

    /// The Consul error inside [`NetError::Consul`], looking through
    /// [`NetError::RetryExhausted`].
    #[cfg(feature = "consul")]
    pub fn as_consul(&self) -> Option<&crate::consul::ConsulError> {
        match self {
            Self::Consul(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_consul(),
            _ => None,
        }
    }

    /// The OpenTimestamps error inside [`NetError::OpenTimestamps`],
    /// looking through [`NetError::RetryExhausted`].
    #[cfg(feature = "opentimestamps")]
    pub fn as_opentimestamps(&self) -> Option<&crate::opentimestamps::OtsError> {
        match self {
            Self::OpenTimestamps(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_opentimestamps(),
            _ => None,
        }
    }

    /// The IPFS error inside [`NetError::Ipfs`], looking through
    /// [`NetError::RetryExhausted`].
    #[cfg(feature = "ipfs")]
    pub fn as_ipfs(&self) -> Option<&crate::ipfs::IpfsError> {
        match self {
            Self::Ipfs(error) => Some(error),
            Self::RetryExhausted { last, .. } => last.as_ipfs(),
            _ => None,
        }
    }

    /// Shorthand for [`NetError::NotConfigured`].
    pub fn not_configured(what: impl Into<String>) -> Self {
        Self::NotConfigured { what: what.into() }
    }

    /// Shorthand for [`NetError::Io`]: `source` while doing `context`.
    ///
    /// ```
    /// use legalis_net::NetError;
    ///
    /// let err = NetError::io("reading the CA bundle", std::io::ErrorKind::NotFound.into());
    /// assert!(err.to_string().contains("reading the CA bundle"));
    /// ```
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub(crate) fn protocol(reason: impl Into<String>) -> Self {
        Self::Protocol {
            reason: reason.into(),
        }
    }

    pub(crate) fn invalid_request(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }
}

/// Whether a server answering `status` may have carried out the request.
fn status_leaves_outcome_unknown(status: u16) -> bool {
    status >= 500 && !matches!(status, 501 | 503 | 505)
}

/// The phase in which a request failed below HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransportKind {
    /// Establishing the TCP connection (refused, unreachable, DNS, ...).
    Connect,
    /// The TLS handshake failed, including certificate verification.
    Tls,
    /// The connection broke while sending the request or reading the
    /// response (reset, closed early, malformed response).
    Io,
    /// Too many redirects, or a redirect to an unusable location.
    Redirect,
    /// The peers found no key-exchange group in common. With
    /// [`crate::tls::KeyExchangePolicy::RequirePostQuantum`] this is how a
    /// peer without post-quantum key exchange shows up: the client offered
    /// only X25519MLKEM768 and the server refused the handshake
    /// (`handshake_failure` / `insufficient_security`, which a server could
    /// in principle also send for another incompatibility) or chose a
    /// group that was not offered.
    KeyExchange,
    /// Anything else reported by the HTTP stack.
    Other,
}

impl TransportKind {
    /// Whether a failure of this kind may succeed when retried.
    pub fn is_transient(self) -> bool {
        matches!(self, Self::Connect | Self::Io)
    }
}

impl std::fmt::Display for TransportKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Connect => "connect",
            Self::Tls => "TLS",
            Self::Io => "connection",
            Self::Redirect => "redirect",
            Self::KeyExchange => "TLS key exchange",
            Self::Other => "HTTP",
        })
    }
}

/// Which deadline a [`NetError::Timeout`] refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TimeoutScope {
    /// The limit of a single attempt.
    Attempt,
    /// The limit for the whole operation, all attempts and pauses included.
    Total,
    /// A wait for an event (a test server waiting for requests, ...).
    Wait,
    /// One step of a line protocol: connecting, a TLS handshake, or one
    /// command and its reply (SMTP, memcached, syslog, ...).
    Operation,
}

impl std::fmt::Display for TimeoutScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Attempt => "attempt",
            Self::Total => "total",
            Self::Wait => "wait",
            Self::Operation => "operation",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(status: u16) -> NetError {
        NetError::Status {
            status,
            url: "https://example.test/".into(),
            body_excerpt: String::new(),
        }
    }

    fn transport(kind: TransportKind) -> NetError {
        NetError::Transport {
            url: "https://example.test/".into(),
            kind,
            source: "test".into(),
        }
    }

    fn exhausted(last: NetError) -> NetError {
        NetError::RetryExhausted {
            attempts: 3,
            last: Box::new(last),
        }
    }

    #[test]
    fn outcome_is_unknown_only_after_the_request_may_have_been_taken() {
        let timeout = || NetError::Timeout {
            target: "t".into(),
            scope: TimeoutScope::Attempt,
            after: Duration::from_secs(1),
        };
        for unknown in [
            status(500),
            status(502),
            status(504),
            status(520),
            status(524),
            NetError::TooLarge {
                url: "https://example.test/".into(),
                limit: 1,
            },
            NetError::protocol("the reply has neither result nor error"),
            NetError::Decode {
                what: "JSON response body".into(),
                source: "test".into(),
            },
            NetError::from(crate::k8s::KubeError::Api(crate::k8s::KubeStatus::new(
                500,
                "InternalError",
                "",
            ))),
            NetError::from(crate::blob::BlobError::InvalidResponse {
                reason: "test".into(),
            }),
            transport(TransportKind::Io),
            transport(TransportKind::Other),
            timeout(),
            exhausted(timeout()),
            exhausted(status(502)),
        ] {
            assert!(unknown.is_outcome_unknown(), "{unknown}");
        }
        for definite in [
            status(400),
            status(429),
            status(501),
            status(503),
            NetError::io("reading a key file", std::io::ErrorKind::NotFound.into()),
            NetError::from(crate::k8s::KubeError::Api(crate::k8s::KubeStatus::new(
                409, "Conflict", "",
            ))),
            transport(TransportKind::Connect),
            transport(TransportKind::Tls),
            transport(TransportKind::KeyExchange),
            transport(TransportKind::Redirect),
            exhausted(transport(TransportKind::Connect)),
            NetError::not_configured("x"),
            NetError::invalid_request("x"),
        ] {
            assert!(!definite.is_outcome_unknown(), "{definite}");
        }
    }

    #[cfg(feature = "mqtt")]
    #[test]
    fn a_lost_mqtt_session_is_an_unknown_outcome() {
        for error in [
            crate::mqtt::MqttError::SessionLost,
            crate::mqtt::MqttError::SendFailed { attempts: 3 },
        ] {
            assert!(NetError::from(error).is_outcome_unknown());
        }
        assert!(!NetError::from(crate::mqtt::MqttError::AuthRequiresTls).is_outcome_unknown());
    }

    #[cfg(feature = "kinesis")]
    #[test]
    fn a_broker_clients_own_unknown_outcome_counts() {
        let err = NetError::Kinesis(Box::new(crate::kinesis::KinesisError::OutcomeUnknown {
            stream: "s".into(),
            reason: "r".into(),
        }));
        assert!(err.is_outcome_unknown());
        assert!(exhausted(err).is_outcome_unknown());
    }
}

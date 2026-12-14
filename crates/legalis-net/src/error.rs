//! Error type of `legalis-net`.

/// Errors raised while building TLS configurations and HTTP clients.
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

    /// The configured user agent is not a valid HTTP header value.
    #[error("invalid user agent {0:?}: not a valid HTTP header value")]
    InvalidUserAgent(String),

    /// reqwest failed to build the client. Only client construction is
    /// reported through this variant; there is deliberately no
    /// `From<reqwest::Error>` conversion, so request failures cannot be
    /// mislabelled as construction failures with `?`.
    #[error("HTTP client construction failed: {0}")]
    Http(#[source] reqwest::Error),
}

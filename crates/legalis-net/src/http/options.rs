//! Configurable HTTP client construction.

use std::time::Duration;

use super::{DEFAULT_CONNECT_TIMEOUT, DEFAULT_MAX_REDIRECTS, DEFAULT_TIMEOUT, USER_AGENT};
use crate::error::NetError;
use crate::tls::TlsOptions;

/// Options for building an HTTP client.
///
/// Trust settings are held in a [`TlsOptions`]; the TLS configuration of
/// the client is `TlsOptions::client_config` with the HTTP ALPN identifiers
/// from [`super::alpn_protocols`].
///
/// Proxies: like reqwest, the client honours the proxy environment
/// variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY` and their
/// lower-case forms) by default. Call [`Self::no_proxy`] to always connect
/// directly.
///
/// ```
/// use std::time::Duration;
///
/// let client = legalis_net::HttpClientOptions::new()
///     .timeout(Duration::from_secs(30))
///     .max_redirects(3)
///     .build()?;
/// # drop(client);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone)]
pub struct HttpClientOptions {
    user_agent: String,
    connect_timeout: Duration,
    timeout: Option<Duration>,
    max_redirects: usize,
    environment_proxies: bool,
    tls: TlsOptions,
}

impl Default for HttpClientOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpClientOptions {
    /// Defaults: user agent [`USER_AGENT`], connect timeout
    /// [`DEFAULT_CONNECT_TIMEOUT`], total timeout [`DEFAULT_TIMEOUT`], at most
    /// [`DEFAULT_MAX_REDIRECTS`] redirects, Mozilla public roots trusted,
    /// proxy environment variables honoured.
    pub fn new() -> Self {
        Self {
            user_agent: USER_AGENT.to_string(),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            timeout: Some(DEFAULT_TIMEOUT),
            max_redirects: DEFAULT_MAX_REDIRECTS,
            environment_proxies: true,
            tls: TlsOptions::new(),
        }
    }

    /// Replace the `User-Agent` header value.
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// Limit for establishing a connection (TCP and TLS handshake).
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Limit for a whole request, including reading the body.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Remove the total request limit (for long-lived streaming responses);
    /// the connect timeout still applies.
    pub fn no_timeout(mut self) -> Self {
        self.timeout = None;
        self
    }

    /// Follow at most `max` redirects; the request fails with a redirect
    /// error on the next one. `0` disables following: the 3xx response is
    /// returned to the caller.
    pub fn max_redirects(mut self, max: usize) -> Self {
        self.max_redirects = max;
        self
    }

    /// Ignore the proxy environment variables and always connect directly.
    pub fn no_proxy(mut self) -> Self {
        self.environment_proxies = false;
        self
    }

    /// Do not trust the Mozilla public roots; only roots added with
    /// [`Self::add_root_certificates_pem`] or
    /// [`Self::add_root_certificate_der`] are trusted.
    pub fn without_public_roots(mut self) -> Self {
        self.tls = self.tls.without_public_roots();
        self
    }

    /// Trust every certificate in `pem` (one or more `CERTIFICATE`
    /// sections) as an additional root, for servers behind a private CA.
    ///
    /// # Errors
    ///
    /// [`NetError::Pem`] for malformed PEM, [`NetError::NoCertificatesInPem`]
    /// when `pem` contains no certificate. Certificates that are not usable
    /// as trust anchors are reported by [`Self::build`] as
    /// [`NetError::InvalidRootCertificate`].
    pub fn add_root_certificates_pem(mut self, pem: &[u8]) -> Result<Self, NetError> {
        self.tls = self.tls.add_root_certificates_pem(pem)?;
        Ok(self)
    }

    /// Trust a DER-encoded certificate as an additional root. It is parsed
    /// when the client is built.
    pub fn add_root_certificate_der(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.tls = self.tls.add_root_certificate_der(der);
        self
    }

    /// Choose which TLS key-exchange groups are offered (default:
    /// post-quantum X25519MLKEM768 first, classical groups after it). See
    /// [`TlsOptions::key_exchange`].
    pub fn key_exchange(mut self, policy: crate::tls::KeyExchangePolicy) -> Self {
        self.tls = self.tls.key_exchange(policy);
        self
    }

    /// Connect only with post-quantum key exchange (X25519MLKEM768 over
    /// TLS 1.3); a server without it fails with
    /// [`crate::TransportKind::KeyExchange`]. This gives post-quantum
    /// confidentiality, not post-quantum authentication: the server is
    /// still authenticated by classical signatures. See
    /// [`TlsOptions::require_post_quantum`].
    pub fn require_post_quantum(mut self) -> Self {
        self.tls = self.tls.require_post_quantum();
        self
    }

    /// Present `identity` to servers that request a client certificate
    /// (mutual TLS). See [`TlsOptions::client_identity`].
    pub fn client_identity(mut self, identity: crate::tls::ClientIdentity) -> Self {
        self.tls = self.tls.client_identity(identity);
        self
    }

    /// Replace the trust settings, for example with a [`TlsOptions`] shared
    /// with non-HTTP clients.
    pub fn tls_options(mut self, tls: TlsOptions) -> Self {
        self.tls = tls;
        self
    }

    /// The trust settings.
    pub fn tls_options_value(&self) -> &TlsOptions {
        &self.tls
    }

    /// Whether the proxy environment variables are honoured.
    pub fn uses_environment_proxies(&self) -> bool {
        self.environment_proxies
    }

    /// The configured connect timeout.
    pub fn connect_timeout_value(&self) -> Duration {
        self.connect_timeout
    }

    /// The configured total timeout, `None` when disabled.
    pub fn timeout_value(&self) -> Option<Duration> {
        self.timeout
    }

    /// The configured redirect limit.
    pub fn max_redirects_value(&self) -> usize {
        self.max_redirects
    }

    /// The configured user agent.
    pub fn user_agent_value(&self) -> &str {
        &self.user_agent
    }

    /// The rustls client configuration these options describe: the trust
    /// settings with the HTTP ALPN identifiers from
    /// [`super::alpn_protocols`].
    ///
    /// # Errors
    ///
    /// See [`TlsOptions::client_config`].
    pub fn rustls_config(&self) -> Result<rustls::ClientConfig, NetError> {
        let alpn = super::alpn_protocols();
        let alpn: Vec<&[u8]> = alpn.iter().map(Vec::as_slice).collect();
        self.tls.client_config(&alpn)
    }

    /// A [`reqwest::ClientBuilder`] with these options applied. See
    /// [`crate::client_builder`] for which reqwest settings must not be
    /// changed afterwards.
    ///
    /// # Errors
    ///
    /// Everything [`Self::rustls_config`] reports, and
    /// [`NetError::InvalidUserAgent`].
    pub fn client_builder(&self) -> Result<reqwest::ClientBuilder, NetError> {
        let tls = self.rustls_config()?;
        let user_agent = reqwest::header::HeaderValue::from_str(&self.user_agent)
            .map_err(|_| NetError::InvalidUserAgent(self.user_agent.clone()))?;
        let redirect = if self.max_redirects == 0 {
            reqwest::redirect::Policy::none()
        } else {
            reqwest::redirect::Policy::limited(self.max_redirects)
        };
        let mut builder = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .user_agent(user_agent)
            .connect_timeout(self.connect_timeout)
            .redirect(redirect);
        if let Some(timeout) = self.timeout {
            builder = builder.timeout(timeout);
        }
        if !self.environment_proxies {
            builder = builder.no_proxy();
        }
        Ok(builder)
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// Everything [`Self::client_builder`] reports, and [`NetError::Http`]
    /// if reqwest cannot build the client.
    pub fn build(&self) -> Result<reqwest::Client, NetError> {
        self.client_builder()?.build().map_err(NetError::Http)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_user_agent_is_a_typed_error() {
        let result = HttpClientOptions::new().user_agent("bad\nagent").build();
        assert!(matches!(result, Err(NetError::InvalidUserAgent(_))));
    }

    #[test]
    fn zero_redirects_builds() {
        assert!(HttpClientOptions::new().max_redirects(0).build().is_ok());
    }

    #[test]
    fn default_config_trusts_public_roots() {
        let config = HttpClientOptions::new().rustls_config();
        assert!(config.is_ok());
    }
}

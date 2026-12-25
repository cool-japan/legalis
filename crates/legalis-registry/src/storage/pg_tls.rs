//! Connection options of the PostgreSQL back end and its TLS connection
//! pool.
//!
//! `oxisql-pool` builds its PostgreSQL pool with `tokio_postgres::NoTls`
//! only, so encrypted connections are opened through `oxisql-postgres`
//! directly (TLS through rustls with the configuration of
//! [`legalis_net::TlsOptions`]: Pure Rust provider, certificate and host-name
//! verification, post-quantum key exchange preferred) and pooled here.

use std::sync::{Arc, Mutex};

use oxisql_postgres::{PgConnection, TlsMode};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::codec::db_error;
use crate::{RegistryError, RegistryResult};

const BACKEND: &str = "postgres";

/// Default number of pooled connections.
pub const DEFAULT_MAX_CONNECTIONS: usize = 16;

/// How a PostgreSQL connection is protected.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum PostgresTls {
    /// TLS is required (`sslmode=require`: the server must accept TLS, and
    /// there is no clear-text fall-back). The server certificate and host
    /// name are verified against the roots of these options.
    Required(legalis_net::TlsOptions),
    /// Clear text, explicitly allowed by the caller: for a local socket, a
    /// private network or a TLS-terminating proxy. Passwords and data cross
    /// the network unencrypted.
    AllowClearText,
}

/// Options of [`super::PostgresBackend::connect`].
#[derive(Clone)]
pub struct PostgresOptions {
    url: String,
    tls: PostgresTls,
    max_connections: usize,
}

impl std::fmt::Debug for PostgresOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresOptions")
            .field("url", &legalis_net::redact::redact_url(&self.url))
            .field("tls", &self.tls)
            .field("max_connections", &self.max_connections)
            .finish()
    }
}

impl PostgresOptions {
    /// Options for `url` (`postgres://user:password@host:port/dbname`) with
    /// TLS required and the Mozilla public roots trusted.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            tls: PostgresTls::Required(legalis_net::TlsOptions::new()),
            max_connections: DEFAULT_MAX_CONNECTIONS,
        }
    }

    /// Requires TLS with these trust and key-exchange settings (for a
    /// server behind a private CA, add its root to `options`).
    pub fn tls(mut self, options: legalis_net::TlsOptions) -> Self {
        self.tls = PostgresTls::Required(options);
        self
    }

    /// Allows a clear-text connection. Without this call a connection is
    /// encrypted or not made at all.
    pub fn allow_clear_text(mut self) -> Self {
        self.tls = PostgresTls::AllowClearText;
        self
    }

    /// Maximum number of pooled connections (at least 1).
    pub fn max_connections(mut self, max: usize) -> Self {
        self.max_connections = max.max(1);
        self
    }

    /// The protection chosen for the connection.
    pub fn tls_mode(&self) -> &PostgresTls {
        &self.tls
    }

    pub(super) fn url(&self) -> &str {
        &self.url
    }

    pub(super) fn max_connection_count(&self) -> usize {
        self.max_connections
    }

    /// The options [`super::PostgresBackend::new`] uses for `url`: TLS
    /// required, unless the URL itself says `sslmode=disable`, which is
    /// taken as the caller's explicit choice of clear text.
    pub(super) fn from_url(url: &str) -> RegistryResult<Self> {
        let options = Self::new(url);
        match sslmode(url)?.as_deref() {
            Some("disable") => Ok(options.allow_clear_text()),
            _ => Ok(options),
        }
    }
}

/// The `sslmode` parameter of a `postgres://` URL, if present.
fn sslmode(url: &str) -> RegistryResult<Option<String>> {
    if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
        return Err(RegistryError::InvalidOperation(format!(
            "{BACKEND}: expected a postgres:// or postgresql:// URL"
        )));
    }
    let Some((_, query)) = url.split_once('?') else {
        return Ok(None);
    };
    let mut found = None;
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("sslmode=") {
            if found.is_some() {
                return Err(RegistryError::InvalidOperation(format!(
                    "{BACKEND}: the URL names sslmode twice"
                )));
            }
            found = Some(value.to_ascii_lowercase());
        }
    }
    Ok(found)
}

/// The URL to connect with when TLS is required: `sslmode=require` added,
/// or the URL refused when it asks for a mode that would allow clear text.
pub(super) fn require_tls_url(url: &str) -> RegistryResult<String> {
    match sslmode(url)?.as_deref() {
        None => {
            let separator = if url.contains('?') { '&' } else { '?' };
            Ok(format!("{url}{separator}sslmode=require"))
        }
        Some("require") => Ok(url.to_string()),
        // The rustls configuration always verifies the certificate chain and
        // the host name, so the verifying modes are what `require` does
        // here; tokio-postgres itself only knows `require`.
        Some("verify-ca" | "verify-full") => Ok(replace_sslmode(url, "require")),
        Some(other) => Err(RegistryError::InvalidOperation(format!(
            "{BACKEND}: TLS is required but the URL asks for sslmode={other}, which allows \
             an unencrypted connection; use sslmode=require (or verify-full)"
        ))),
    }
}

/// `url` with the value of its (single) `sslmode` parameter replaced.
fn replace_sslmode(url: &str, mode: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let query: Vec<String> = query
        .split('&')
        .map(|pair| {
            if pair.starts_with("sslmode=") {
                format!("sslmode={mode}")
            } else {
                pair.to_string()
            }
        })
        .collect();
    format!("{base}?{}", query.join("&"))
}

/// A pool of TLS connections opened through `oxisql-postgres`.
pub(super) struct TlsPool {
    url: String,
    tls: TlsMode,
    idle: Mutex<Vec<Arc<PgConnection>>>,
    permits: Arc<Semaphore>,
    max: usize,
}

impl TlsPool {
    pub(super) fn new(
        options: &PostgresOptions,
        tls: &legalis_net::TlsOptions,
    ) -> RegistryResult<Self> {
        let url = require_tls_url(options.url())?;
        let config = tls
            .client_config(&[])
            .map_err(|e| db_error(BACKEND, "building the TLS configuration", e))?;
        let max = options.max_connection_count();
        Ok(Self {
            url,
            tls: TlsMode::Rustls(Arc::new(config)),
            idle: Mutex::new(Vec::new()),
            permits: Arc::new(Semaphore::new(max)),
            max,
        })
    }

    pub(super) fn max_size(&self) -> usize {
        self.max
    }

    /// A connection and the permit that counts it against the limit.
    pub(super) async fn get(&self) -> RegistryResult<(Arc<PgConnection>, OwnedSemaphorePermit)> {
        let permit = Arc::clone(&self.permits)
            .acquire_owned()
            .await
            .map_err(|e| db_error(BACKEND, "acquiring connection", e))?;
        let idle = crate::sync_util::lock(&self.idle).pop();
        let connection = match idle {
            Some(connection) => connection,
            None => Arc::new(
                PgConnection::connect(&self.url, self.tls.clone())
                    .await
                    .map_err(|e| db_error(BACKEND, "connecting over TLS", e))?,
            ),
        };
        Ok((connection, permit))
    }

    /// Returns a connection after an operation that succeeded. A connection
    /// whose operation failed is dropped instead (it may hold a broken
    /// session).
    pub(super) fn put_back(&self, connection: Arc<PgConnection>) {
        if Arc::strong_count(&connection) == 1 {
            crate::sync_util::lock(&self.idle).push(connection);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tls_urls_get_sslmode_require_and_refuse_fallback_modes() {
        assert_eq!(
            require_tls_url("postgres://u@h/db").ok().as_deref(),
            Some("postgres://u@h/db?sslmode=require")
        );
        assert_eq!(
            require_tls_url("postgres://u@h/db?application_name=x")
                .ok()
                .as_deref(),
            Some("postgres://u@h/db?application_name=x&sslmode=require")
        );
        assert!(require_tls_url("postgres://u@h/db?sslmode=require").is_ok());
        for mode in ["verify-full", "verify-ca"] {
            assert_eq!(
                require_tls_url(&format!("postgres://u@h/db?a=1&sslmode={mode}"))
                    .ok()
                    .as_deref(),
                Some("postgres://u@h/db?a=1&sslmode=require"),
                "{mode}"
            );
        }
        for mode in ["prefer", "disable", "allow", "PREFER"] {
            assert!(
                require_tls_url(&format!("postgres://u@h/db?sslmode={mode}")).is_err(),
                "{mode}"
            );
        }
        assert!(require_tls_url("postgres://u@h/db?sslmode=require&sslmode=disable").is_err());
        assert!(require_tls_url("host=h user=u").is_err());
    }

    #[test]
    fn only_an_explicit_sslmode_disable_selects_clear_text() {
        let tls = PostgresOptions::from_url("postgres://u@h/db").ok();
        assert!(matches!(
            tls.as_ref().map(PostgresOptions::tls_mode),
            Some(PostgresTls::Required(_))
        ));
        let plain = PostgresOptions::from_url("postgres://u@h/db?sslmode=disable").ok();
        assert!(matches!(
            plain.as_ref().map(PostgresOptions::tls_mode),
            Some(PostgresTls::AllowClearText)
        ));
        let debug = format!("{:?}", PostgresOptions::new("postgres://u:secret@h/db"));
        assert!(!debug.contains("secret"), "{debug}");
    }

    /// A server that refuses TLS (`N` to the SSLRequest) must not get the
    /// start-up message (user name, database) in clear text, and the
    /// connection must fail.
    #[tokio::test]
    async fn a_server_refusing_tls_gets_no_clear_text_fallback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = [0u8; 8];
            socket.read_exact(&mut request).await.expect("ssl request");
            socket.write_all(b"N").await.expect("refuse tls");
            let mut rest = Vec::new();
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(500),
                socket.read_to_end(&mut rest),
            )
            .await;
            (request, rest)
        });
        let url = format!("postgres://alice:pw@127.0.0.1:{port}/registry");
        let result = super::super::PostgresBackend::connect(
            PostgresOptions::new(url).tls(legalis_net::TlsOptions::new()),
        )
        .await;
        assert!(result.is_err(), "connected without TLS");
        let (request, rest) = server.await.expect("server");
        // SSLRequest: length 8, code 80877103.
        assert_eq!(request, [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]);
        assert!(
            !rest.windows(5).any(|w| w == b"alice"),
            "the start-up message went out in clear text"
        );
    }

    /// A server that accepts TLS but cannot complete a verified handshake
    /// is refused too.
    #[tokio::test]
    async fn a_failed_handshake_is_an_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = [0u8; 8];
            socket.read_exact(&mut request).await.expect("ssl request");
            socket.write_all(b"S").await.expect("accept tls");
            // Not a TLS server: answer the ClientHello with garbage.
            let mut hello = [0u8; 5];
            let _ = socket.read_exact(&mut hello).await;
            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        });
        let url = format!("postgres://alice:pw@127.0.0.1:{port}/registry");
        let result = super::super::PostgresBackend::connect(PostgresOptions::new(url)).await;
        assert!(result.is_err());
        let _ = server.await;
    }
}

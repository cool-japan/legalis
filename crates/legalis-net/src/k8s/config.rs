//! Where the API server is, how to trust it and how to authenticate.

use std::fmt;
use std::path::{Path, PathBuf};

use super::error::KubeError;
use crate::error::NetError;
use crate::redact::REDACTED;

/// The service-account directory Kubernetes mounts into every pod (a
/// fixed location defined by Kubernetes, not a local path).
pub const SERVICE_ACCOUNT_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

/// Files of the in-cluster service account. Injectable so tests and
/// unusual mounts can point elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InClusterPaths {
    token: PathBuf,
    ca_cert: PathBuf,
    namespace: PathBuf,
}

impl Default for InClusterPaths {
    fn default() -> Self {
        Self::in_dir(Path::new(SERVICE_ACCOUNT_DIR))
    }
}

impl InClusterPaths {
    /// `token`, `ca.crt` and `namespace` inside `dir`.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            token: dir.join("token"),
            ca_cert: dir.join("ca.crt"),
            namespace: dir.join("namespace"),
        }
    }

    /// Explicit file paths.
    pub fn new(token: PathBuf, ca_cert: PathBuf, namespace: PathBuf) -> Self {
        Self {
            token,
            ca_cert,
            namespace,
        }
    }

    /// The token file.
    pub fn token(&self) -> &Path {
        &self.token
    }

    /// The CA bundle.
    pub fn ca_cert(&self) -> &Path {
        &self.ca_cert
    }

    /// The namespace file.
    pub fn namespace(&self) -> &Path {
        &self.namespace
    }
}

/// Where the bearer token comes from.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum TokenSource {
    /// A fixed token.
    Static(String),
    /// A file re-read when it may have rotated.
    File(PathBuf),
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static(_) => write!(f, "Static({REDACTED})"),
            Self::File(path) => f.debug_tuple("File").field(path).finish(),
        }
    }
}

/// Connection settings for [`super::KubeClient`]. `Debug` output never
/// shows the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeConfig {
    server: String,
    pub(crate) token: TokenSource,
    ca_pem: Vec<u8>,
    namespace: String,
}

fn config_error(reason: impl Into<String>) -> NetError {
    KubeError::InvalidConfig {
        reason: reason.into(),
    }
    .into()
}

fn check_server(server: &str) -> Result<String, NetError> {
    let url = reqwest::Url::parse(server)
        .map_err(|e| config_error(format!("server is not a URL: {e}")))?;
    if url.scheme() != "https" {
        return Err(config_error("the API server must be reached over https"));
    }
    Ok(server.trim_end_matches('/').to_string())
}

fn read_file(path: &Path, what: &str) -> Result<Vec<u8>, NetError> {
    std::fs::read(path).map_err(|e| NetError::Io {
        context: format!("reading the service-account {what}"),
        source: e,
    })
}

impl KubeConfig {
    /// An explicit API server (`https://...`), bearer token and PEM CA
    /// bundle, which becomes the only trust anchor. Namespace `default`.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty token or CA bundle;
    /// [`NetError::Kube`] for a server that is not an `https` URL.
    pub fn explicit(server: &str, token: &str, ca_pem: &[u8]) -> Result<Self, NetError> {
        if token.trim().is_empty() {
            return Err(NetError::not_configured("Kubernetes bearer token"));
        }
        if ca_pem.is_empty() {
            return Err(NetError::not_configured("Kubernetes CA bundle"));
        }
        Ok(Self {
            server: check_server(server)?,
            token: TokenSource::Static(token.trim().to_string()),
            ca_pem: ca_pem.to_vec(),
            namespace: "default".to_string(),
        })
    }

    /// The in-cluster configuration from the standard service-account
    /// mount and the `KUBERNETES_SERVICE_HOST` / `KUBERNETES_SERVICE_PORT`
    /// environment variables.
    ///
    /// # Errors
    ///
    /// As [`Self::in_cluster_with`].
    pub fn in_cluster() -> Result<Self, NetError> {
        Self::in_cluster_with(&InClusterPaths::default(), |name| std::env::var(name).ok())
    }

    /// The in-cluster configuration from `paths` and the environment
    /// lookup `env`. The token file is re-read by the client when it may
    /// have rotated.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when the service environment variables
    /// are absent; [`NetError::Io`] when the CA, namespace or token file
    /// cannot be read; [`NetError::Kube`] for an empty token.
    pub fn in_cluster_with(
        paths: &InClusterPaths,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, NetError> {
        let host = env("KUBERNETES_SERVICE_HOST")
            .filter(|h| !h.is_empty())
            .ok_or_else(|| NetError::not_configured("KUBERNETES_SERVICE_HOST"))?;
        let port = env("KUBERNETES_SERVICE_PORT")
            .filter(|p| !p.is_empty())
            .ok_or_else(|| NetError::not_configured("KUBERNETES_SERVICE_PORT"))?;
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        let ca_pem = read_file(paths.ca_cert(), "CA bundle")?;
        let namespace = String::from_utf8_lossy(&read_file(paths.namespace(), "namespace")?)
            .trim()
            .to_string();
        let token = read_file(paths.token(), "token")?;
        if String::from_utf8_lossy(&token).trim().is_empty() {
            return Err(config_error("the service-account token file is empty"));
        }
        Ok(Self {
            server: check_server(&format!("https://{host}:{port}"))?,
            token: TokenSource::File(paths.token().to_path_buf()),
            ca_pem,
            namespace: if namespace.is_empty() {
                "default".to_string()
            } else {
                namespace
            },
        })
    }

    /// Use `namespace` as the default namespace.
    pub fn with_namespace(mut self, namespace: &str) -> Self {
        self.namespace = namespace.to_string();
        self
    }

    /// The API server base URL.
    pub fn server(&self) -> &str {
        &self.server
    }

    /// The default namespace (from the service account, or `default`).
    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    /// The PEM CA bundle.
    pub fn ca_pem(&self) -> &[u8] {
        &self.ca_pem
    }
}

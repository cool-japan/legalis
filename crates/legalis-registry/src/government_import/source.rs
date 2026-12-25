//! Reading the bytes of an [`ImportSource`]: a file, or a GET over https.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use legalis_net::http::{HttpClient, HttpClientOptions, Request};

use super::ImportSource;
use crate::error::{ServiceError, ServiceResult};

/// The most bytes a [`SourceReader`] takes from one source by default.
pub const DEFAULT_MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Reads import sources.
///
/// * `https://…` - one GET, with [`ImportSource::credentials`] as a bearer
///   token. Redirects are not followed (they could carry the token or the
///   request elsewhere): name the final address. `http://` is taken only on
///   a loopback address, or without credentials after
///   [`SourceReader::allow_plaintext`].
/// * a path or `file://…` - a regular file; credentials are not used. With
///   [`SourceReader::with_base_dir`] only files below that directory.
///
/// Both are limited to [`DEFAULT_MAX_SOURCE_BYTES`] unless
/// [`SourceReader::with_max_bytes`] says otherwise; a longer source is an
/// error, never cut off.
#[derive(Clone)]
pub struct SourceReader {
    http: HttpClient,
    max_bytes: u64,
    allow_plaintext: bool,
    base_dir: Option<PathBuf>,
}

impl fmt::Debug for SourceReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceReader")
            .field("max_bytes", &self.max_bytes)
            .field("allow_plaintext", &self.allow_plaintext)
            .field("base_dir", &self.base_dir)
            .finish_non_exhaustive()
    }
}

impl SourceReader {
    /// A reader with legalis-net's default HTTPS client.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the client cannot be built.
    pub fn new() -> ServiceResult<Self> {
        Self::with_http(&HttpClient::new(&HttpClientOptions::new())?)
    }

    /// A reader with the options of `http` (proxy, trusted roots, client
    /// certificate, retries), without its redirects.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the client cannot be built.
    pub fn with_http(http: &HttpClient) -> ServiceResult<Self> {
        Ok(Self {
            http: http.without_redirects()?,
            max_bytes: DEFAULT_MAX_SOURCE_BYTES,
            allow_plaintext: false,
            base_dir: None,
        })
    }

    /// Sets the most bytes taken from one source.
    #[must_use]
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Accepts `http://` sources without credentials (off by default).
    /// Whoever is on the network path can change what they deliver.
    #[must_use]
    pub fn allow_plaintext(mut self, allow: bool) -> Self {
        self.allow_plaintext = allow;
        self
    }

    /// Reads files only below `dir`, following symbolic links before the
    /// check. Relative locations are taken from there. Set it whenever
    /// locations do not come from the operator.
    #[must_use]
    pub fn with_base_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.base_dir = Some(dir.into());
        self
    }

    /// Reads the source, blocking the calling thread.
    ///
    /// # Errors
    ///
    /// As [`SourceReader::read_async`].
    pub fn read(&self, source: &ImportSource) -> ServiceResult<Vec<u8>> {
        crate::runtime::block_on_scoped(self.read_async(source))?
    }

    /// Reads the source.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a location this reader does not
    /// take, or a source over the size limit; [`ServiceError::Refused`] for a
    /// file outside the base directory; [`ServiceError::Network`] for any
    /// answer but 2xx; [`ServiceError::Persistence`] for an unreadable file.
    pub async fn read_async(&self, source: &ImportSource) -> ServiceResult<Vec<u8>> {
        let location = source.location.as_str();
        match location.split_once("://") {
            Some((scheme, path)) if scheme.eq_ignore_ascii_case("file") => {
                if path.contains('%') {
                    return Err(ServiceError::invalid(
                        "percent-encoded file URLs are not read; give the path",
                    ));
                }
                self.read_file(Path::new(path))
            }
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => self.get(source).await,
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("http") => {
                let loopback = is_loopback(location);
                if source.credentials.is_some() && !loopback {
                    return Err(ServiceError::invalid(
                        "credentials are not sent over plain http; use https",
                    ));
                }
                if !loopback && !self.allow_plaintext {
                    return Err(ServiceError::invalid(
                        "import source is plain http; use https or allow_plaintext",
                    ));
                }
                self.get(source).await
            }
            Some((scheme, _)) => Err(ServiceError::invalid(format!(
                "import source scheme '{scheme}' is not read (https, http, file or a path)"
            ))),
            None => self.read_file(Path::new(location)),
        }
    }

    async fn get(&self, source: &ImportSource) -> ServiceResult<Vec<u8>> {
        let mut request = Request::get(&source.location)?.max_response_bytes(self.max_bytes);
        if let Some(token) = &source.credentials {
            request = request.bearer_auth(token)?;
        }
        Ok(self.http.send(request).await?.into_body())
    }

    fn read_file(&self, path: &Path) -> ServiceResult<Vec<u8>> {
        let failed = |err: std::io::Error| {
            ServiceError::Persistence(format!("import file '{}': {err}", path.display()))
        };
        let path = match &self.base_dir {
            None => path.to_path_buf(),
            Some(base) => {
                let base = base.canonicalize().map_err(failed)?;
                let resolved = base.join(path).canonicalize().map_err(failed)?;
                if !resolved.starts_with(&base) {
                    return Err(ServiceError::Refused(format!(
                        "import file '{}' is outside the import directory",
                        path.display()
                    )));
                }
                resolved
            }
        };
        // Checked before opening: opening a pipe would block.
        if !std::fs::metadata(&path).map_err(failed)?.is_file() {
            return Err(ServiceError::invalid(format!(
                "import source '{}' is not a regular file",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&path)
            .and_then(|file| {
                file.take(self.max_bytes.saturating_add(1))
                    .read_to_end(&mut bytes)
            })
            .map_err(failed)?;
        if bytes.len() as u64 > self.max_bytes {
            return Err(ServiceError::invalid(format!(
                "import file '{}' is larger than {} bytes",
                path.display(),
                self.max_bytes
            )));
        }
        Ok(bytes)
    }
}

/// Whether an http URL names a loopback host. The delimiter after the host
/// is required, so `http://localhost.example` and `http://127.0.0.1@host` do
/// not pass.
fn is_loopback(url: &str) -> bool {
    ["http://127.0.0.1", "http://[::1]", "http://localhost"]
        .iter()
        .filter_map(|p| {
            url.get(..p.len())
                .filter(|head| head.eq_ignore_ascii_case(p))
                .and_then(|_| url.get(p.len()..))
        })
        .any(|rest| {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            authority.is_empty()
                || authority
                    .strip_prefix(':')
                    .is_some_and(|port| port.bytes().all(|b| b.is_ascii_digit()))
        })
}
